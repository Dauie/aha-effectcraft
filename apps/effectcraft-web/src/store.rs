//! What the browser keeps between visits: the in-memory side of the persistent store.
//!
//! The engine's storage traits are synchronous ([`ConfigStore`], [`FileOps`],
//! [`effectcraft_engine::Services`]); the browser's storage (the Origin Private File System, or
//! IndexedDB where OPFS can't write) is asynchronous. So the app works on a [`Mirror`]: every
//! stored entry is loaded into memory before the app starts, reads and writes hit the mirror
//! synchronously, and writes queue up as pending operations that the web host flushes to the
//! browser in the background (coalesced per key, in order).
//!
//! Keys are namespaced:
//!
//! | Key | What |
//! |---|---|
//! | `config/<name>` | settings (`prefs.json`), shortcut presets, the recovery sentinel, the session snapshot |
//! | `files<path>` | the virtual file table: imported media, saved projects, auto-saves (`/Aha Parallax Auto-Save/…`) |
//!
//! Render outputs go into the file table unpersisted (they download instead).
//!
//! This module is plain Rust (no browser APIs) so it is unit-tested natively.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use effectcraft_engine::BrowserScriptDestination;
use effectcraft_engine::config::{ConfigStore, FileOps};

/// Prefix of configuration entries.
pub const CONFIG: &str = "config/";
/// Prefix of file-table entries (followed by the absolute path, `files/clip.mp4`).
pub const FILES: &str = "files";
/// The session snapshot (project + editor state), written while the app runs and restored
/// on the next visit.
pub const SNAPSHOT: &str = "session.ecproj";
/// Its metadata ([`SnapshotMeta`]).
pub const SNAPSHOT_META: &str = "session.json";

/// One stored blob.
#[derive(Clone, Debug)]
pub struct Entry {
    pub data: Arc<[u8]>,
    /// Milliseconds since the Unix epoch.
    pub modified: f64,
    /// Written to the browser's storage (render outputs are not).
    pub persist: bool,
    /// Which write this is: new with every write of the key, so a file replaced by another of
    /// the same size still reads as changed (workers are sent it again, #218).
    pub version: u64,
    /// FNV-1a of `data`, filled the first time a disk-cache key asks for it.
    hash: Option<u64>,
}

/// A queued write for the browser storage: `data` = `None` deletes the key.
#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub key: String,
    pub data: Option<Arc<[u8]>>,
    pub modified: f64,
    /// A script write that began gets its own exact receipt. Waiting script copies may merge.
    pub script_version: Option<u64>,
}

/// The in-memory copy of the store plus the writes not yet flushed.
#[derive(Default)]
pub struct Mirror {
    entries: BTreeMap<String, Entry>,
    /// Colliding render output: original file key → renamed live copy and its receipt.
    render_copies: BTreeMap<String, (String, u64)>,
    /// Keys changed since the last write was claimed, in first-change order.
    dirty: VecDeque<String>,
    ordered: VecDeque<Pending>,
    script_waiting: usize,
    // (staged version, project epoch); a different project may not take its unconfirmed copy.
    unconfirmed_scripts: BTreeMap<String, (u64, u64)>,
    /// Script-requested full path → this tab's actual file and the exact entry it wrote.
    script_targets: BTreeMap<String, (String, u64)>,
    /// The last [`Entry::version`] given.
    version: u64,
}

impl Mirror {
    /// An entry read from the browser's storage at startup (nothing to flush).
    pub fn load(&mut self, key: &str, data: Arc<[u8]>, modified: f64) {
        self.unconfirmed_scripts.remove(key);
        let version = self.next_version();
        self.entries.insert(key.to_string(), Entry { data, modified, persist: true, version, hash: None });
    }

    pub fn put(&mut self, key: &str, data: Arc<[u8]>, modified: f64, persist: bool) {
        let was_persisted = self.entries.get(key).is_some_and(|e| e.persist);
        self.unconfirmed_scripts.remove(key);
        let version = self.next_version();
        self.entries.insert(key.to_string(), Entry { data, modified, persist, version, hash: None });
        if persist || was_persisted {
            self.touch(key);
        }
    }

    pub fn remove(&mut self, key: &str) -> bool {
        self.unconfirmed_scripts.remove(key);
        match self.entries.remove(key) {
            Some(e) => {
                if let Some(path) = key_path(key) {
                    self.script_targets.retain(|_, (target, _)| target != path);
                }
                if e.persist {
                    self.touch(key);
                }
                true
            }
            None => false,
        }
    }

    fn next_version(&mut self) -> u64 {
        self.version = self.version.wrapping_add(1);
        self.version
    }

    /// A write of `key` that failed: the next flush writes the key's latest state again (#215).
    pub fn retry(&mut self, key: &str) {
        self.touch(key);
    }

    fn touch(&mut self, key: &str) {
        if !self.dirty.iter().any(|k| k == key) {
            self.dirty.push_back(key.to_string());
        }
    }

    pub fn get(&self, key: &str) -> Option<&Entry> {
        self.entries.get(key)
    }

    /// Entries under `prefix`: (key, size, modified, persisted).
    pub fn list(&self, prefix: &str) -> Vec<(String, usize, f64, bool)> {
        self.entries
            .range(prefix.to_string()..)
            .take_while(|(k, _)| k.starts_with(prefix))
            .map(|(k, e)| (k.clone(), e.data.len(), e.modified, e.persist))
            .collect()
    }

    /// Claim just the next write, immediately before starting it. Taking a whole batch would
    /// keep later same-path script versions alive even though they have not begun writing.
    pub fn next_pending(&mut self) -> Option<Pending> {
        if let Some(pending) = self.ordered.pop_front() {
            if pending.script_version.is_some() {
                self.script_waiting -= pending.data.as_ref().map_or(0, |data| data.len());
            }
            Some(pending)
        } else {
            self.next_regular()
        }
    }

    #[cfg(test)]
    pub fn take_pending(&mut self) -> Vec<Pending> {
        std::iter::from_fn(|| self.next_pending()).collect()
    }

    fn next_regular(&mut self) -> Option<Pending> {
        let key = self.dirty.pop_front()?;
        Some(match self.entries.get(&key) {
            Some(e) if e.persist => Pending { data: Some(e.data.clone()), modified: e.modified, key, script_version: None },
            _ => Pending { key, data: None, modified: 0.0, script_version: None },
        })
    }

    pub fn has_pending(&self) -> bool {
        !self.ordered.is_empty() || !self.dirty.is_empty()
    }

    fn saved_script_target(&self, request: BrowserScriptDestination<'_>, asked: &str) -> Option<(String, u64)> {
        if request.invented {
            return None;
        }
        let (path, ticket) = if let Some((path, ticket)) = current_script_path(request, asked) {
            (path, ticket?)
        } else if request.stored {
            return None;
        } else {
            let (path, ticket) = self.script_targets.get(asked)?;
            (path.as_str(), *ticket)
        };
        let key = file_key(path);
        self.get(&key).filter(|entry| entry.persist && entry.version == ticket)?;
        let owns_version = request.current == Some((path, Some(ticket)));
        if !owns_version && self.unconfirmed_scripts.get(&key).is_some_and(|&(_, epoch)| epoch != request.epoch) {
            return None;
        }
        Some((path.to_owned(), ticket))
    }

    fn replaceable_script_write(&self, target: Option<&(String, u64)>) -> Option<usize> {
        let (path, version) = target?;
        let key = file_key(path);
        self.ordered.iter().position(|write| write.key == key && write.script_version == Some(*version))
    }

    fn script_bytes_after_replacement(&self, replace: Option<usize>) -> usize {
        self.script_waiting - replace.and_then(|i| self.ordered[i].data.as_ref()).map_or(0, |data| data.len())
    }

    fn script_binding(&self, request: BrowserScriptDestination<'_>, asked: String, reusing: bool) -> Option<String> {
        if request.invented {
            return None;
        }
        if let Some((current, _)) = current_script_path(request, &asked) {
            // Only an explicit name can move an existing alias off a different stored file.
            if reusing {
                return (!request.stored && self.script_targets.contains_key(&asked)).then_some(asked);
            }
            if let Some(original) = request.opened_as {
                // If another write retargeted the old name in the meantime, don't take it back.
                let still_ours = self.script_targets.get(original).map_or(original == asked, |(target, _)| target == current);
                return still_ours.then(|| original.to_owned());
            }
        }
        (!request.stored).then_some(asked)
    }
}

fn current_script_path<'a>(request: BrowserScriptDestination<'a>, asked: &str) -> Option<(&'a str, Option<u64>)> {
    request.current.filter(|(path, _)| script_project_path(path) == asked)
}

/// The key of a file-table path (`/a/b.mov` → `files/a/b.mov`).
pub fn file_key(path: &str) -> String {
    if path.starts_with('/') { format!("{FILES}{path}") } else { format!("{FILES}/{path}") }
}

/// The path of a file-table key.
pub fn key_path(key: &str) -> Option<&str> {
    key.strip_prefix(FILES).filter(|p| p.starts_with('/'))
}

/// Normalize the script's virtual path lexically without resolving it on the host filesystem.
pub fn script_project_path(path: &str) -> String {
    let path = path.replace('\\', "/");
    let (root, rest) = if path.as_bytes().get(..3).is_some_and(|head| head[0].is_ascii_alphabetic() && head[1..] == *b":/") {
        path.split_at(3)
    } else if let Some(rest) = path.strip_prefix("//") {
        ("//", rest)
    } else if let Some(rest) = path.strip_prefix('/') {
        ("/", rest)
    } else {
        ("", path.as_str())
    };
    let mut parts = Vec::new();
    for part in rest.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|part| *part != "..") => {
                parts.pop();
            }
            ".." if !root.is_empty() => {}
            _ => parts.push(part),
        }
    }
    format!("{root}{}", parts.join("/"))
}

pub struct StagedScript {
    pub path: String,
    pub version: u64,
    pub replaced: Option<u64>,
}

pub fn script_backlog_full() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::WouldBlock, "Earlier script saves are kept and are being written now; wait for them before saving again.")
}

/// The project file name typed in the web's Save As prompt (#2788): `None` when it was cancelled or
/// left empty; folders are dropped (the file table is flat) and a name without the default's
/// extension gets it (`Intro copy` → `Intro copy.ecproj`, `Intro.v2` → `Intro.v2.ecproj`), so the
/// browser still opens and keeps it as a project.
pub fn typed_save_name(default: &str, typed: Option<String>) -> Option<String> {
    let typed = typed?;
    let name = typed.trim().rsplit(['/', '\\']).next().unwrap_or("").trim();
    if name.is_empty() {
        return None;
    }
    let ext = Path::new(default).extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
    if ext.is_empty() || Path::new(name).extension().is_some_and(|e| e.eq_ignore_ascii_case(&ext)) {
        Some(name.to_string())
    } else {
        Some(format!("{name}.{ext}"))
    }
}

/// Render outputs waiting for their download. A worker sends an image sequence file by file, over
/// many frames of the page, so nothing leaves before the render has ended: otherwise the first
/// pictures went out on their own and the `.zip` lacked them.
#[derive(Debug, Default)]
pub struct Outputs {
    // Keep the rendered bytes themselves: the file table at this path can change before download.
    files: BTreeMap<String, Arc<[u8]>>,
}

impl Outputs {
    pub const fn new() -> Self {
        Self { files: BTreeMap::new() }
    }

    pub fn add(&mut self, path: &str, bytes: Arc<[u8]>) {
        self.files.insert(path.to_string(), bytes);
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The outputs to download now, as (file name, bytes) in name order; none while `rendering`.
    /// The last render to a path wins; distinct paths of the same name both stay (`a.png`, `a (2).png`).
    pub fn take(&mut self, rendering: bool) -> Vec<(String, Arc<[u8]>)> {
        if rendering {
            return Vec::new();
        }
        let files = std::mem::take(&mut self.files);
        let mut out = Vec::with_capacity(files.len());
        let mut used = std::collections::BTreeSet::new();
        for (path, bytes) in files {
            let name = path.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or("aha-parallax-output");
            let (stem, ext) = name.rsplit_once('.').map_or((name, String::new()), |(s, e)| (s, format!(".{e}")));
            let mut free = name.to_string();
            let mut n = 2;
            while !used.insert(free.clone()) {
                free = format!("{stem} ({n}){ext}");
                n += 1;
            }
            out.push((free, bytes));
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }
}

/// FNV-1a 64. Computed when a disk-cache key first needs the file, not on every write.
fn content_hash(data: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// The persistent store: a [`Mirror`] and a hook that wakes the flusher after changes.
pub struct Store {
    pub mirror: Mutex<Mirror>,
    /// Called after every change that needs flushing (the web host schedules a flush).
    pub on_change: OnceLock<fn()>,
    /// Clock in milliseconds since the Unix epoch (tests pin it).
    pub clock: OnceLock<fn() -> f64>,
}

impl Default for Store {
    /// An empty store with no mirror contents, change callback or clock.
    fn default() -> Self {
        Self { mirror: Mutex::default(), on_change: OnceLock::new(), clock: OnceLock::new() }
    }
}

impl Store {
    pub fn lock(&self) -> std::sync::MutexGuard<'_, Mirror> {
        self.mirror.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn now(&self) -> f64 {
        self.clock.get().map_or(0.0, |f| f())
    }

    fn changed(&self) {
        if let Some(f) = self.on_change.get() {
            f();
        }
    }

    // ---- file table

    /// Store a file under `path` (persisted unless `persist` is false: render outputs).
    pub fn put_file(&self, path: &str, data: Arc<[u8]>, persist: bool) {
        let now = self.now();
        let key = file_key(path);
        self.lock().put(&key, data, now, persist);
        if persist {
            self.changed();
        }
    }

    /// Keep the render available for the post-render action, without demoting a stored file
    /// to a transient entry. Downloads still use the render's requested name.
    pub fn put_render_output(&self, path: &str, data: Arc<[u8]>) {
        let key = file_key(path);
        let mut mirror = self.lock();
        if mirror.get(&key).is_some_and(|entry| entry.persist) {
            let copy = unused_file_path(&mirror, path);
            mirror.put(&file_key(&copy), data, self.now(), false);
            let version = mirror.version;
            mirror.render_copies.insert(key, (copy, version));
        } else {
            mirror.render_copies.remove(&key);
            mirror.put(&key, data, self.now(), false);
        }
    }

    /// Resolve the output actually rendered, never substitute the older contents of a stored
    /// file. A sequence with a name collision still downloads, but importing it from mixed
    /// table paths could bring in old frames and must be skipped.
    pub fn post_render_source(&self, path: &str, sequence: bool) -> Result<String, String> {
        let key = file_key(path);
        let mirror = self.lock();
        if sequence && same_render_sequence_has_stored_file(&mirror, &key) {
            return Err(format!("{path}: the render was offered for download, but the sequence can't be imported over stored frames."));
        }
        if let Some((copy, version)) = mirror.render_copies.get(&key)
            && mirror.get(&file_key(copy)).is_some_and(|entry| !entry.persist && entry.version == *version)
        {
            return Ok(copy.clone());
        }
        if mirror.render_copies.contains_key(&key) || mirror.get(&key).is_some_and(|entry| entry.persist) {
            return Err(format!("{path}: the render was offered for download, but its browser copy is unavailable for import."));
        }
        Ok(path.to_string())
    }

    /// Mirror a confirmed disk write without replacing a different browser-stored project.
    /// Ownership is a receipt for a specific entry in this live Store, never a persisted epoch.
    pub fn put_project_copy(&self, suggested: &str, owned: Option<(&str, u64)>, data: Arc<[u8]>) -> (String, u64) {
        let now = self.now();
        let mut mirror = self.lock();
        let path = if let Some((path, version)) = owned
            && mirror.get(&file_key(path)).is_some_and(|entry| entry.persist && entry.version == version)
        {
            path.to_string()
        } else {
            unused_file_path(&mirror, suggested)
        };
        mirror.put(&file_key(&path), data, now, true);
        let version = mirror.version;
        drop(mirror);
        self.changed();
        (path, version)
    }

    /// Resolve a script's request only in this tab. An open may still read a newer version at
    /// that destination; the old ticket does not confer permission to overwrite that version.
    pub fn script_project_target(&self, asked: &str) -> Option<(String, u64)> {
        let mirror = self.lock();
        let (path, version) = mirror.script_targets.get(&script_project_path(asked))?;
        mirror.get(&file_key(path)).map(|_| (path.clone(), *version))
    }

    /// A literal File write takes precedence over the previous alias of that same name only.
    pub fn note_script_file_write(&self, path: &str) {
        let mut mirror = self.lock();
        if let Some(version) = mirror.get(&file_key(path)).map(|entry| entry.version)
            && let Some(target) = mirror.script_targets.get_mut(&script_project_path(path))
        {
            *target = (path.to_owned(), version);
        }
    }

    pub fn check_script_waiting(&self, request: BrowserScriptDestination<'_>, limit: usize) -> std::io::Result<()> {
        let mirror = self.lock();
        let previous = mirror.saved_script_target(request, &script_project_path(request.asked));
        let waiting = mirror.script_bytes_after_replacement(mirror.replaceable_script_write(previous.as_ref()));
        if waiting != 0 && waiting >= limit { Err(script_backlog_full()) } else { Ok(()) }
    }

    #[cfg(test)]
    pub fn script_waiting_bytes(&self) -> usize {
        self.lock().script_waiting
    }

    /// Keep the latest table bytes readable. Replace only an unstarted save of this project
    /// at its own destination, keeping the exact receipts of other projects and started writes.
    pub fn stage_script_project(&self, request: BrowserScriptDestination<'_>, data: Arc<[u8]>, limit: usize) -> std::io::Result<StagedScript> {
        let asked = script_project_path(request.asked);
        let modified = self.now();
        let mut mirror = self.lock();
        let previous = mirror.saved_script_target(request, &asked);
        let replace = mirror.replaceable_script_write(previous.as_ref());
        let waiting = mirror.script_bytes_after_replacement(replace);
        if waiting != 0 && waiting.saturating_add(data.len()) > limit {
            return Err(script_backlog_full());
        }
        let binding = mirror.script_binding(request, asked.clone(), previous.is_some());
        let prior_version = previous.as_ref().map(|(_, version)| *version);
        let path = previous.map_or_else(|| unused_file_path(&mirror, &format!("/{}", asked.rsplit('/').next().unwrap_or_default())), |(path, _)| path);
        let key = file_key(&path);
        let replaced = replace.and_then(|i| mirror.ordered.remove(i)).and_then(|write| write.script_version);
        while let Some(earlier) = mirror.next_regular() {
            mirror.ordered.push_back(earlier);
        }
        mirror.load(&key, data.clone(), modified);
        let version = mirror.version;
        mirror.unconfirmed_scripts.insert(key.clone(), (version, request.epoch));
        for (target, ticket) in mirror.script_targets.values_mut() {
            if target == &path && Some(*ticket) == prior_version {
                *ticket = version;
            }
        }
        if let Some(binding) = binding {
            mirror.script_targets.insert(binding, (path.clone(), version));
        }
        mirror.script_waiting = waiting.saturating_add(data.len());
        mirror.ordered.push_back(Pending { key, data: Some(data), modified, script_version: Some(version) });
        drop(mirror);
        self.changed();
        Ok(StagedScript { path, version, replaced })
    }

    pub fn has_unconfirmed_script_files(&self) -> bool {
        !self.lock().unconfirmed_scripts.is_empty()
    }

    pub fn unconfirmed_script_paths(&self) -> Vec<String> {
        self.lock().unconfirmed_scripts.keys().filter_map(|key| key_path(key).map(str::to_owned)).collect()
    }

    pub fn project_entry(&self, path: &str) -> Option<(u64, bool)> {
        let mirror = self.lock();
        let key = file_key(path);
        let entry = mirror.get(&key)?;
        Some((entry.version, mirror.unconfirmed_scripts.contains_key(&key)))
    }

    /// A receipt for an older entry must not confirm its newer replacement in the table.
    pub fn confirm_script_project(&self, key: &str, version: u64) {
        let mut mirror = self.lock();
        if mirror.unconfirmed_scripts.get(key).is_some_and(|&(ticket, _)| ticket == version) {
            mirror.unconfirmed_scripts.remove(key);
        }
    }

    /// Store a collision copy's original name without altering its project bytes. Lookup will
    /// ignore separately written metadata if the file is missing or holds different bytes.
    pub fn remember_project_name(&self, path: &str, name: &str, bytes: &[u8]) {
        let key = project_name_key(path);
        if path.rsplit('/').next() == Some(name) {
            if self.lock().remove(&key) {
                self.changed();
            }
        } else if let Ok(data) = serde_json::to_vec(&(path, name, snapshot_identity(bytes))) {
            self.lock().put(&key, data.into(), self.now(), true);
            self.changed();
        }
    }

    pub fn project_name(&self, path: &str) -> Option<String> {
        let mirror = self.lock();
        let (bound_path, name, expected): (String, String, SnapshotIdentity) = serde_json::from_slice(&mirror.get(&project_name_key(path))?.data).ok()?;
        let bytes = &mirror.get(&file_key(path))?.data;
        (bound_path == path && !name.contains(['/', '\\']) && snapshot_identity(bytes) == expected).then_some(name)
    }

    /// Receipt for the exact revision of a browser file entry opened by this tab.
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn file_version(&self, path: &str) -> Option<u64> {
        self.lock().get(&file_key(path)).map(|entry| entry.version)
    }

    /// Size and content hash of the file under `path`. The hash is stored on the entry so a
    /// later key does not walk the bytes again.
    pub fn file_identity(&self, path: &str) -> Option<(u64, u64)> {
        let key = file_key(path);
        let mut mirror = self.lock();
        let entry = mirror.entries.get(&key)?;
        if let Some(hash) = entry.hash {
            return Some((entry.data.len() as u64, hash));
        }
        let hash = content_hash(&entry.data);
        let len = entry.data.len() as u64;
        if let Some(entry) = mirror.entries.get_mut(&key) {
            entry.hash = Some(hash);
        }
        Some((len, hash))
    }

    pub fn file(&self, path: &str) -> Option<Arc<[u8]>> {
        self.lock().get(&file_key(path)).map(|e| e.data.clone())
    }

    /// The file under `path` with its [`Entry::version`].
    pub fn file_versioned(&self, path: &str) -> Option<(Arc<[u8]>, u64)> {
        self.lock().get(&file_key(path)).map(|e| (e.data.clone(), e.version))
    }

    /// The folder for a batch of picked or dropped files: `""`, or `/2`, `/3`… when one of them has
    /// the name of a stored file with other bytes. Projects find their footage by path, so storing
    /// the new file under the old path would replace the footage of the open project and of every
    /// saved one. The batch stays together, because an image sequence is found by its folder.
    pub fn free_folder(&self, files: &[(String, Arc<[u8]>)]) -> String {
        let mirror = self.lock();
        let taken = |folder: &str| files.iter().any(|(name, data)| mirror.get(&file_key(&format!("{folder}/{name}"))).is_some_and(|e| e.data[..] != data[..]));
        let mut folder = String::new();
        let mut n = 2;
        while taken(&folder) {
            folder = format!("/{n}");
            n += 1;
        }
        folder
    }

    pub fn remove_file(&self, path: &str) -> bool {
        let r = self.lock().remove(&file_key(path));
        self.changed();
        r
    }

    /// Every file: (path, size, modified ms, persisted).
    pub fn files(&self) -> Vec<(String, usize, f64, bool)> {
        self.lock().list(FILES).into_iter().filter_map(|(k, n, m, p)| Some((key_path(&k)?.to_string(), n, m, p))).collect()
    }

    /// Stored (persisted) files by kind: `{projects, media, autoSaves}`, each `{count, bytes}`
    /// (the storage manager, `storage.info`).
    pub fn usage(&self) -> serde_json::Value {
        let mut out = serde_json::Map::new();
        for k in [FileKind::Project, FileKind::Media, FileKind::AutoSave] {
            let (mut count, mut bytes) = (0u64, 0u64);
            for (path, n, _, persisted) in self.files() {
                if persisted && FileKind::of(&path) == k {
                    count += 1;
                    bytes += n as u64;
                }
            }
            out.insert(k.name().into(), serde_json::json!({"count": count, "bytes": bytes}));
        }
        out.into()
    }

    /// Delete every stored file of a kind; returns (files, bytes) removed.
    pub fn clear_kind(&self, kind: FileKind) -> (u64, u64) {
        let (mut count, mut bytes) = (0u64, 0u64);
        for (path, n, _, persisted) in self.files() {
            if persisted && FileKind::of(&path) == kind {
                self.lock().remove(&file_key(&path));
                count += 1;
                bytes += n as u64;
            }
        }
        if count > 0 {
            self.changed();
        }
        (count, bytes)
    }
}

fn unused_file_path(mirror: &Mirror, suggested: &str) -> String {
    let (stem, ext) = suggested.rfind('.').map_or((suggested, ""), |dot| suggested.split_at(dot));
    let mut path = suggested.to_string();
    let mut n = 2;
    while mirror.get(&file_key(&path)).is_some() {
        path = format!("{stem} ({n}){ext}");
        n += 1;
    }
    path
}

fn sequence_parts(key: &str) -> Option<(&str, &str)> {
    let (stem, ext) = key.rsplit_once('.')?;
    let (prefix, _) = effectcraft_engine::project::sequence::split_frame_number(stem)?;
    Some((prefix, ext))
}

fn same_render_sequence_has_stored_file(mirror: &Mirror, key: &str) -> bool {
    let Some((prefix, ext)) = sequence_parts(key) else { return mirror.render_copies.contains_key(key) };
    let same_run = |candidate: &str| sequence_parts(candidate).is_some_and(|(p, e)| p == prefix && ext.eq_ignore_ascii_case(e));
    mirror.entries.range(prefix.to_string()..).take_while(|(key, _)| key.starts_with(prefix)).any(|(key, entry)| entry.persist && same_run(key))
        || mirror.render_copies.keys().any(|key| same_run(key))
}

/// What a stored file is (Settings ▸ Disk ▸ Browser Storage).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    /// A saved project (`.ecproj` outside the auto-save folder).
    Project,
    /// Imported footage and everything else.
    Media,
    /// Auto-saves (`/Aha Parallax Auto-Save/…`, or `… auto-save N.ecproj`).
    AutoSave,
}

/// Both native project encodings are protected from media cleanup and imported as projects.
pub fn is_project_file(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("ecproj") || ext.eq_ignore_ascii_case("ecprojx"))
}

impl FileKind {
    pub fn of(path: &str) -> FileKind {
        let lower = path.to_ascii_lowercase();
        if !is_project_file(&lower) {
            return FileKind::Media;
        }
        let name = lower.rsplit('/').next().unwrap_or(&lower);
        if lower.contains("/aha parallax auto-save/") || name.contains(" auto-save ") { FileKind::AutoSave } else { FileKind::Project }
    }

    /// `storage.clear` / `storage.info` name.
    pub fn name(self) -> &'static str {
        match self {
            FileKind::Project => "projects",
            FileKind::Media => "media",
            FileKind::AutoSave => "autoSaves",
        }
    }

    pub fn from_name(n: &str) -> Option<FileKind> {
        [FileKind::Project, FileKind::Media, FileKind::AutoSave].into_iter().find(|k| k.name() == n)
    }
}

/// Settings and friends ([`ConfigStore`]) in the store; auto-saves ([`FileOps`]) in its file
/// table, under `/` (untitled projects auto-save to `/Aha Parallax Auto-Save/`).
pub struct WebConfig {
    store: Arc<Store>,
    files: WebFiles,
}

impl WebConfig {
    pub fn new(store: Arc<Store>) -> WebConfig {
        WebConfig { files: WebFiles(store.clone()), store }
    }
}

/// [`FileOps`] on the store's file table.
pub struct WebFiles(pub Arc<Store>);

impl ConfigStore for WebConfig {
    fn read(&self, name: &str) -> Option<String> {
        let m = self.store.lock();
        m.get(&format!("{CONFIG}{name}")).map(|e| String::from_utf8_lossy(&e.data).into_owned())
    }
    fn write(&self, name: &str, data: &str) -> std::io::Result<()> {
        let now = self.store.now();
        self.store.lock().put(&format!("{CONFIG}{name}"), data.as_bytes().into(), now, true);
        self.store.changed();
        Ok(())
    }
    fn remove(&self, name: &str) -> std::io::Result<()> {
        self.store.lock().remove(&format!("{CONFIG}{name}"));
        self.store.changed();
        Ok(())
    }
    fn list(&self, dir: &str) -> Vec<String> {
        let pre = format!("{CONFIG}{}/", dir.trim_end_matches('/'));
        let mut v: Vec<String> = self
            .store
            .lock()
            .list(&pre)
            .into_iter()
            .filter_map(|(k, ..)| k.strip_prefix(&pre).filter(|n| !n.is_empty() && !n.contains('/')).map(str::to_string))
            .collect();
        v.sort();
        v
    }
    /// The first name part of the keys under `dir/`.
    fn list_dirs(&self, dir: &str) -> Vec<String> {
        let pre = format!("{CONFIG}{}/", dir.trim_end_matches('/'));
        let mut v: Vec<String> = self
            .store
            .lock()
            .list(&pre)
            .into_iter()
            .filter_map(|(k, ..)| k.strip_prefix(&pre)?.split_once('/').map(|(d, _)| d.to_string()))
            .filter(|d| !d.is_empty())
            .collect();
        v.sort();
        v.dedup();
        v
    }
    fn dir(&self) -> Option<PathBuf> {
        Some(PathBuf::from("/"))
    }
    fn files(&self) -> &dyn FileOps {
        &self.files
    }
}

fn path_str(p: &Path) -> String {
    p.to_string_lossy().replace('\\', "/")
}

impl FileOps for WebFiles {
    fn list(&self, dir: &Path) -> Vec<(String, std::time::SystemTime)> {
        let dir = path_str(dir);
        let dir = dir.trim_end_matches('/');
        self.0
            .files()
            .into_iter()
            .filter_map(|(p, _, m, _)| {
                let (parent, name) = p.rsplit_once('/')?;
                (parent == dir).then(|| (name.to_string(), std::time::UNIX_EPOCH + std::time::Duration::from_secs_f64(m.max(0.0) / 1000.0)))
            })
            .collect()
    }
    fn write(&self, path: &Path, data: &[u8]) -> std::io::Result<()> {
        self.0.put_file(&path_str(path), data.into(), true);
        Ok(())
    }
    fn remove(&self, path: &Path) -> std::io::Result<()> {
        if self.0.remove_file(&path_str(path)) { Ok(()) } else { Err(std::io::Error::new(std::io::ErrorKind::NotFound, path_str(path))) }
    }
    fn is_file(&self, path: &Path) -> bool {
        self.0.file(&path_str(path)).is_some()
    }
}

fn project_name_key(path: &str) -> String {
    format!("{CONFIG}project-name-{:016x}.json", content_hash(path.as_bytes()))
}

type SnapshotIdentity = (u64, u64);

/// Pair metadata with the exact serialized snapshot, not the latest open project's revision.
pub fn snapshot_identity(bytes: &[u8]) -> SnapshotIdentity {
    (bytes.len() as u64, content_hash(bytes))
}

/// What the session snapshot records besides the project.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SnapshotMeta {
    /// A legacy snapshot has no identity. Its work can be recovered, but not its Save path.
    pub snapshot: Option<SnapshotIdentity>,
    /// The project's file (None = untitled).
    pub path: Option<String>,
    /// Unsaved changes when the snapshot was taken.
    pub dirty: bool,
    /// Viewer, timeline and selection state.
    pub state: Option<serde_json::Value>,
    /// Milliseconds since the Unix epoch.
    pub saved: f64,
}

impl SnapshotMeta {
    /// Old, missing or mismatched details never discard the actual project bytes.
    pub fn matching(snapshot: &[u8], details: Option<&str>) -> Self {
        details
            .and_then(|data| serde_json::from_str::<Self>(data).ok())
            .filter(|meta| meta.snapshot == Some(snapshot_identity(snapshot)))
            .unwrap_or_else(|| Self { dirty: true, ..Self::default() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn named(asked: &str) -> BrowserScriptDestination<'_> {
        BrowserScriptDestination { asked, invented: false, stored: false, current: None, opened_as: None, epoch: 1 }
    }

    #[test]
    fn unnamed_projects_get_separate_files() {
        let name = "/Untitled Project.ecproj";
        for explicit_first in [true, false] {
            let store = Store::default();
            let scope = if explicit_first { [false, true, true] } else { [true, true, false] };
            let saves = scope
                .into_iter()
                .enumerate()
                .map(|(i, invented)| {
                    let request = BrowserScriptDestination { invented, epoch: i as u64, ..named(name) };
                    store.stage_script_project(request, Arc::from([i as u8]), 8).unwrap()
                })
                .collect::<Vec<_>>();
            let [a, b, c] = saves.as_slice() else { panic!("expected three saves") };
            assert!(a.path != b.path && a.path != c.path && b.path != c.path);
            for (i, save) in saves.iter().enumerate() {
                assert_eq!(store.file(&save.path).as_deref(), Some([i as u8].as_slice()));
                assert_eq!(save.replaced, None);
            }
            let explicit = if explicit_first { a } else { c };
            assert_eq!(store.script_project_target(name), Some((explicit.path.clone(), explicit.version)));
            assert_eq!(store.lock().take_pending().len(), 3);
        }
    }

    #[test]
    fn an_unconfirmed_alias_cannot_replace_another_projects_copy() {
        let store = Store::default();
        let request = named("/a/Linden.ecproj");
        let a = store.stage_script_project(request, Arc::from([1]), 5).unwrap();
        let other = BrowserScriptDestination { epoch: 2, ..request };
        let b = store.stage_script_project(other, Arc::from([2]), 5).unwrap();
        assert_ne!(a.path, b.path);
        assert_eq!(b.replaced, None);
        assert_eq!(store.file(&a.path).as_deref(), Some([1].as_slice()));
        assert_eq!(store.lock().take_pending().len(), 2);
    }

    #[test]
    fn explicit_own_path_uses_its_exact_receipt() {
        let store = Store::default();
        let name = "/Linden.ecproj";
        store.put_file(name, Arc::from([1]), true);
        let (version, _) = store.project_entry(name).unwrap();
        let own = BrowserScriptDestination { current: Some((name, Some(version))), ..named("/a/../Linden.ecproj") };
        let saved = store.stage_script_project(own, Arc::from([2]), 8).unwrap();
        assert_eq!(saved.path, name);
        assert!(store.script_project_target(name).is_none());
        let other = store.stage_script_project(named(name), Arc::from([3]), 8).unwrap();
        assert_ne!(other.path, name);
        store.put_file(name, Arc::from([4]), true);
        let stale = BrowserScriptDestination { current: Some((name, Some(saved.version))), ..own };
        let fork = store.stage_script_project(stale, Arc::from([5]), 8).unwrap();
        assert_ne!(fork.path, name);
        assert_ne!(fork.path, other.path);
        assert_eq!(store.file(name).as_deref(), Some([4].as_slice()));
    }

    #[test]
    fn in_place_explicit_save_stops_the_name_from_opening_a_different_project() {
        let store = Store::default();
        let name = "/Linden.ecproj";
        store.put_file(name, Arc::from([1]), true);
        let (version, _) = store.project_entry(name).unwrap();
        let b = store.stage_script_project(named(name), Arc::from([2]), 8).unwrap();
        assert_ne!(b.path, name);
        assert_eq!(store.script_project_target(name), Some((b.path.clone(), b.version)));

        let reopened = BrowserScriptDestination { current: Some((name, Some(version))), epoch: 2, ..named(name) };
        let literal = store.stage_script_project(BrowserScriptDestination { stored: true, ..reopened }, Arc::from([3]), 8).unwrap();
        assert_eq!(literal.path, name);
        assert_eq!(store.script_project_target(name), Some((b.path.clone(), b.version)), "a literal or plain save does not retarget the name");

        let named = BrowserScriptDestination { current: Some((name, Some(literal.version))), ..reopened };
        let saved = store.stage_script_project(named, Arc::from([4]), 8).unwrap();
        assert_eq!(saved.path, name);
        assert_eq!(store.script_project_target(name), Some((saved.path.clone(), saved.version)));
        assert_eq!(store.file(&saved.path).as_deref(), Some([4].as_slice()));
        assert_eq!(store.file(&b.path).as_deref(), Some([2].as_slice()));
    }

    #[test]
    fn only_the_alias_used_to_open_moves_to_a_fork() {
        let store = Store::default();
        let name = "/a/Linden.ecproj";
        let other = "/b/Linden.ecproj";
        let a = store.stage_script_project(named(name), Arc::from([1]), 8).unwrap();
        store.lock().script_targets.insert(other.to_owned(), (a.path.clone(), a.version));
        store.put_file(&a.path, Arc::from([2]), true);
        let request = BrowserScriptDestination { stored: true, current: Some((&a.path, None)), opened_as: Some(name), ..named(&a.path) };
        let fork = store.stage_script_project(request, Arc::from([3]), 8).unwrap();
        assert_eq!(store.script_project_target(name), Some((fork.path.clone(), fork.version)));
        assert_eq!(store.script_project_target(other), Some((a.path.clone(), a.version)));
        assert_eq!(store.file(&a.path).as_deref(), Some([2].as_slice()));
    }

    #[test]
    fn literal_file_write_changes_only_its_named_alias() {
        let store = Store::default();
        let name = "/a/Linden.ecproj";
        let other = "/b/Linden.ecproj";
        let a = store.stage_script_project(named(name), Arc::from([1]), 8).unwrap();
        let b = store.stage_script_project(named(other), Arc::from([2]), 8).unwrap();
        store.put_file(name, Arc::from([3]), true);
        assert_eq!(store.script_project_target(name), Some((a.path.clone(), a.version)));
        store.note_script_file_write(name);
        let (new_version, _) = store.project_entry(name).unwrap();
        assert_eq!(store.script_project_target(name), Some((name.to_owned(), new_version)));
        assert_eq!(store.script_project_target(other), Some((b.path, b.version)));
        assert_eq!(store.file(&a.path).as_deref(), Some([1].as_slice()));
    }

    #[test]
    fn only_a_started_script_write_survives_many_same_path_replacements() {
        let store = Store::default();
        store.put_file("/Field Map.ecproj", Arc::from([0]), true);
        let stage = |byte| store.stage_script_project(named("/Field Map.ecproj"), Arc::from([byte]), 8).unwrap();
        let first = stage(1);
        let running = {
            let mut mirror = store.lock();
            assert!(mirror.next_pending().unwrap().script_version.is_none());
            mirror.next_pending().unwrap()
        };
        assert_eq!(running.script_version, Some(first.version));
        let mut previous = first.version;
        for byte in 2..=50 {
            let now = stage(byte);
            assert_eq!(now.path, first.path);
            assert_eq!(now.replaced, (byte != 2).then_some(previous));
            assert_eq!(store.script_waiting_bytes(), 1);
            previous = now.version;
        }
        let pending = store.lock().take_pending();
        assert_eq!(pending.iter().filter_map(|w| w.script_version.zip(w.data.as_deref())).collect::<Vec<_>>(), [(previous, [50].as_slice())]);
        assert_eq!(running.data.as_deref(), Some([1].as_slice()));
        assert_eq!(store.file("/Field Map.ecproj").as_deref(), Some([0].as_slice()));
        store.confirm_script_project(&file_key(&first.path), first.version);
        assert_eq!(store.project_entry(&first.path), Some((previous, true)));
        store.confirm_script_project(&file_key(&first.path), previous);
        assert_eq!(store.project_entry(&first.path), Some((previous, false)));
    }

    #[test]
    fn script_backlog_refuses_without_registering_the_file_and_one_large_copy_alone_is_allowed() {
        let store = Store::default();
        let stage = |name, data: &[u8]| store.stage_script_project(named(name), Arc::from(data), 5);
        let a = stage("/a.ecproj", &[1, 2]).unwrap();
        let b = stage("/b.ecproj", &[3, 4]).unwrap();
        assert!(stage("/refused.ecproj", &[5, 6]).is_err());
        assert!(store.file("/refused.ecproj").is_none());
        assert!(store.script_project_target("/refused.ecproj").is_none());
        assert_eq!(store.script_waiting_bytes(), 4);
        let pending = store.lock().take_pending();
        assert_eq!(pending.iter().map(|p| p.script_version).collect::<Vec<_>>(), [Some(a.version), Some(b.version)]);
        let large = stage("/large.ecproj", &[0; 10]).unwrap();
        assert!(stage("/refused.ecproj", &[7]).is_err());
        let only = store.lock().next_pending().unwrap();
        assert_eq!(only.script_version, Some(large.version));
        assert_eq!(only.data.as_deref(), Some([0; 10].as_slice()));
        assert_eq!(store.script_waiting_bytes(), 0);
        assert!(stage("/later.ecproj", &[8]).is_ok(), "refusal does not jam the queue");
    }

    #[test]
    fn full_queue_preflight_subtracts_only_the_owned_waiting_copy() {
        let store = Store::default();
        let a = named("/a.ecproj");
        let b = named("/b.ecproj");
        let old = store.stage_script_project(a, Arc::from([1; 2]), 5).unwrap();
        store.stage_script_project(b, Arc::from([2; 3]), 5).unwrap();
        let foreign = BrowserScriptDestination { epoch: 2, ..a };
        assert_eq!(store.check_script_waiting(foreign, 5).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
        assert!(store.check_script_waiting(a, 5).is_ok());
        assert!(store.stage_script_project(a, Arc::from([3; 3]), 5).is_err());
        let same = store.stage_script_project(a, Arc::from([4; 2]), 5).unwrap();
        assert_eq!((same.path, same.replaced), (old.path, Some(old.version)));
        assert_eq!(store.script_waiting_bytes(), 5);
        store.lock().take_pending();
        let oversized = store.stage_script_project(a, Arc::from([5; 8]), 5).unwrap();
        assert!(store.check_script_waiting(a, 5).is_ok());
        let newest = store.stage_script_project(a, Arc::from([6; 9]), 5).unwrap();
        assert_eq!((newest.path, newest.replaced), (oversized.path, Some(oversized.version)));
        assert_eq!(store.script_waiting_bytes(), 9);
    }

    #[test]
    fn script_paths_remember_a_live_copy_but_do_not_overwrite_someone_elses_write() {
        let store = Store::default();
        store.put_file("/Field.ecproj", Arc::from([0]), true);
        let first = store.stage_script_project(named(r"/a\scratch\..\Field.ecproj"), Arc::from([1]), 8).unwrap();
        let other = store.stage_script_project(named("/backup/Field.ecproj"), Arc::from([2]), 8).unwrap();
        assert_ne!(first.path, other.path);
        assert_eq!(store.script_project_target("/a/Field.ecproj"), Some((first.path.clone(), first.version)));
        let exact = BrowserScriptDestination { stored: true, current: Some((&first.path, Some(first.version))), ..named(&first.path) };
        let second = store.stage_script_project(exact, Arc::from([3]), 8).unwrap();
        assert_eq!(second.path, first.path);
        assert_eq!(store.script_project_target("/a/Field.ecproj"), Some((second.path.clone(), second.version)));
        store.put_file(&second.path, Arc::from([9]), true);
        let third = store.stage_script_project(named("/a/Field.ecproj"), Arc::from([4]), 8).unwrap();
        assert_ne!(third.path, second.path);
        assert_eq!(store.file(&second.path).as_deref(), Some([9].as_slice()));
        assert_eq!(store.file("/Field.ecproj").as_deref(), Some([0].as_slice()));
        store.remove_file(&third.path);
        assert_eq!(store.script_project_target("/a/Field.ecproj"), None);
    }

    #[test]
    fn mismatched_snapshot_details_never_supply_a_save_path() {
        let a = b"Project A";
        let b = b"Project B";
        let named =
            |bytes: &[u8], name: &str| SnapshotMeta { snapshot: Some(snapshot_identity(bytes)), path: Some(format!("/{name}.ecproj")), ..Default::default() };
        let (old, new) = (named(a, "Old"), named(b, "New"));
        let (old_json, new_json) = (serde_json::to_string(&old).unwrap(), serde_json::to_string(&new).unwrap());
        assert_eq!(SnapshotMeta::matching(a, Some(&old_json)), old);
        assert_eq!(SnapshotMeta::matching(b, Some(&new_json)), new);
        for (snapshot, details) in [
            (a.as_slice(), Some(new_json.as_str())),
            (b.as_slice(), Some(old_json.as_str())),
            (a.as_slice(), None),
            (b.as_slice(), Some(r#"{"path":"/Legacy.ecproj"}"#)),
        ] {
            assert_eq!(SnapshotMeta::matching(snapshot, details), SnapshotMeta { dirty: true, ..Default::default() });
        }
    }

    #[test]
    fn typed_save_names() {
        let t = |s: &str| Some(s.to_string());
        assert_eq!(typed_save_name("Intro.ecproj", t("Intro copy")).as_deref(), Some("Intro copy.ecproj"));
        assert_eq!(typed_save_name("Intro.ecproj", t("  Other.ecproj ")).as_deref(), Some("Other.ecproj"));
        assert_eq!(typed_save_name("Intro.ecproj", t("a/b\\Shot.ecproj")).as_deref(), Some("Shot.ecproj"));
        assert_eq!(typed_save_name("Intro.ecproj", t("Intro.v2")).as_deref(), Some("Intro.v2.ecproj"));
        assert_eq!(typed_save_name("Intro.ecproj", t("Intro.ECPROJ")).as_deref(), Some("Intro.ECPROJ"));
        assert_eq!(typed_save_name("Intro.ecprojx", t("Intro")).as_deref(), Some("Intro.ecprojx"));
        assert_eq!(typed_save_name("Intro.ecproj", t("   ")), None);
        assert_eq!(typed_save_name("Intro.ecproj", t("folder/")), None);
        assert_eq!(typed_save_name("Intro.ecproj", None), None);
    }

    fn store() -> Arc<Store> {
        let s = Arc::new(Store::default());
        let _ = s.clock.set(|| 1_000.0);
        s
    }

    #[test]
    fn a_disk_project_save_never_replaces_an_unowned_browser_project() {
        let s = store();
        s.put_file("/Intro.ecproj", Arc::from([1]), true);
        let (path, version) = s.put_project_copy("/Intro.ecproj", None, Arc::from([2]));
        assert_eq!(path, "/Intro (2).ecproj");
        assert_eq!(&*s.file("/Intro.ecproj").unwrap(), &[1]);
        let (same, next) = s.put_project_copy("/Intro.ecproj", Some((&path, version)), Arc::from([3]));
        assert_eq!(same, path);
        assert_ne!(next, version);
        assert_eq!(&*s.file(&path).unwrap(), &[3]);
        s.put_file(&path, Arc::from([4]), true);
        let (new, _) = s.put_project_copy("/Intro.ecproj", Some((&path, next)), Arc::from([5]));
        assert_eq!(new, "/Intro (3).ecproj");
        assert_eq!(&*s.file(&path).unwrap(), &[4]);
        assert_eq!(&*s.file("/Intro.ecproj").unwrap(), &[1]);
    }

    #[test]
    fn a_sequence_downloads_whole_after_the_render() {
        let mut o = Outputs::new();
        o.add("/matte_0000.png", Arc::from([0]));
        assert!(o.take(true).is_empty(), "nothing leaves while the worker still sends pictures");
        o.add("/matte_0002.png", Arc::from([2]));
        o.add("/matte_0001.png", Arc::from([9]));
        o.add("/matte_0001.png", Arc::from([1]));
        let out: Vec<_> = o.take(false).into_iter().map(|(name, bytes)| (name, bytes[0])).collect();
        assert_eq!(out, [("matte_0000.png".to_owned(), 0), ("matte_0001.png".to_owned(), 1), ("matte_0002.png".to_owned(), 2)]);
        assert!(o.is_empty() && o.take(false).is_empty());
    }

    #[test]
    fn outputs_of_the_same_name_are_all_kept() {
        let mut o = Outputs::new();
        o.add("/a/shot.mov", Arc::from([1]));
        o.add("/b/shot.mov", Arc::from([2]));
        let out: Vec<_> = o.take(false).into_iter().map(|(name, bytes)| (name, bytes[0])).collect();
        assert_eq!(out, [("shot (2).mov".to_owned(), 2), ("shot.mov".to_owned(), 1)]);
    }

    #[test]
    fn pending_render_keeps_its_bytes_when_the_file_table_changes() {
        let s = store();
        let mut o = Outputs::new();
        let path = "/shot.png";
        let rendered = Arc::<[u8]>::from(&b"rendered frame"[..]);
        s.put_file(path, rendered.clone(), false);
        o.add(path, rendered.clone());
        assert!(o.take(true).is_empty());
        s.put_file(path, Arc::from(&b"unrelated image"[..]), true);
        assert_eq!(&*s.file(path).unwrap(), b"unrelated image");
        let out = o.take(false);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, "shot.png");
        assert!(Arc::ptr_eq(&out[0].1, &rendered), "the download keeps the rendered bytes without copying them");
    }

    #[test]
    fn a_render_collision_never_deletes_storage_or_imports_the_older_file() {
        let s = store();
        s.put_file("/Clip.wav", Arc::from(&b"stored"[..]), true);
        s.put_file("/Clip (2).wav", Arc::from(&b"another"[..]), true);
        s.lock().take_pending();
        s.put_render_output("Clip.wav", Arc::from(&b"render"[..]));
        let actual = s.post_render_source("/Clip.wav", false).unwrap();
        assert_eq!(actual, "Clip (3).wav");
        assert_eq!(&*s.file(&actual).unwrap(), b"render");
        assert_eq!(&*s.file("/Clip.wav").unwrap(), b"stored");
        assert!(s.lock().take_pending().is_empty(), "a transient output must not queue a delete");
        s.put_file(&actual, Arc::from(&b"imported later"[..]), true);
        assert!(s.post_render_source("/Clip.wav", false).is_err(), "the render's copy receipt can't authorize different bytes");

        s.put_file("/Frames_0002.png", Arc::from(&b"old frame"[..]), true);
        s.put_render_output("/Frames_0001.png", Arc::from(&b"first frame"[..]));
        s.put_render_output("/Frames_0002.png", Arc::from(&b"next frame"[..]));
        assert!(s.post_render_source("/Frames_0001.png", true).is_err(), "don't import a sequence containing a stored frame");
        assert_eq!(&*s.file("/Frames_0002.png").unwrap(), b"old frame");
    }

    #[test]
    fn other_footage_of_the_same_name_does_not_replace_the_stored_one() {
        let s = store();
        let one = |b: &'static [u8]| vec![("clip.mp4".to_string(), Arc::from(b))];
        assert_eq!(s.free_folder(&one(b"first")), "");
        s.put_file("/clip.mp4", Arc::from(&b"first"[..]), true);
        assert_eq!(s.free_folder(&one(b"first")), "", "the same file again");
        assert_eq!(s.free_folder(&one(b"other")), "/2");
        s.put_file("/2/clip.mp4", Arc::from(&b"other"[..]), true);
        assert_eq!(s.free_folder(&one(b"other")), "/2");
        assert_eq!(s.free_folder(&one(b"third")), "/3");
        let mut batch = one(b"other");
        batch.push(("new.png".to_string(), Arc::from(&b"px"[..])));
        assert_eq!(s.free_folder(&batch), "/2", "the batch stays in one folder");
    }

    #[test]
    fn usage_by_kind_and_clearing() {
        let s = store();
        s.put_file("/a.ecproj", Arc::from(&b"proj"[..]), true);
        s.put_file("/clip.mp4", Arc::from(&b"0123456789"[..]), true);
        s.put_file("/still.png", Arc::from(&b"px"[..]), true);
        s.put_file("/Aha Parallax Auto-Save/a auto-save 1.ecproj", Arc::from(&b"auto"[..]), true);
        s.put_file("/render.gif", Arc::from(&b"out"[..]), false);
        let u = s.usage();
        assert_eq!(u["projects"], serde_json::json!({"count": 1, "bytes": 4}));
        assert_eq!(u["media"], serde_json::json!({"count": 2, "bytes": 12}), "render outputs are not stored");
        assert_eq!(u["autoSaves"], serde_json::json!({"count": 1, "bytes": 4}));
        assert_eq!(FileKind::from_name("autoSaves"), Some(FileKind::AutoSave));
        assert_eq!(FileKind::of("/x/My auto-save 3.ecproj"), FileKind::AutoSave);
        s.lock().take_pending();
        assert_eq!(s.clear_kind(FileKind::Media), (2, 12));
        assert!(s.file("/clip.mp4").is_none() && s.file("/a.ecproj").is_some() && s.file("/render.gif").is_some());
        let deleted: Vec<String> = s.lock().take_pending().into_iter().filter(|p| p.data.is_none()).map(|p| p.key).collect();
        assert_eq!(deleted.len(), 2, "the deletions are flushed to browser storage");
        assert_eq!(s.usage()["media"]["count"], 0);
    }

    #[test]
    fn clear_imported_media_preserves_native_xml_projects_and_their_autosaves() {
        let s = store();
        for path in ["/Edit.ECPROJX", "/Aha Parallax Auto-Save/Edit auto-save 1.ecprojx", "/clip.mp4"] {
            s.put_file(path, Arc::from([1_u8]), true);
        }
        assert_eq!(s.clear_kind(FileKind::Media), (1, 1));
        assert!(s.file("/Edit.ECPROJX").is_some());
        assert!(s.file("/Aha Parallax Auto-Save/Edit auto-save 1.ecprojx").is_some());
        assert!(s.file("/clip.mp4").is_none());
    }

    #[test]
    fn writes_coalesce_per_key_in_order() {
        let mut m = Mirror::default();
        m.put("config/a", Arc::from(&b"1"[..]), 1.0, true);
        m.put("files/x.png", Arc::from(&b"px"[..]), 2.0, true);
        m.put("config/a", Arc::from(&b"2"[..]), 3.0, true);
        let p = m.take_pending();
        assert_eq!(p.len(), 2);
        assert_eq!((p[0].key.as_str(), p[0].data.as_deref()), ("config/a", Some(&b"2"[..])));
        assert_eq!(p[0].modified, 3.0);
        assert_eq!(p[1].key, "files/x.png");
        assert!(!m.has_pending() && m.take_pending().is_empty());
        // Delete after put: one delete.
        m.put("files/y", Arc::from(&b"y"[..]), 4.0, true);
        m.remove("files/y");
        assert_eq!(m.take_pending(), vec![Pending { key: "files/y".into(), data: None, modified: 0.0, script_version: None }]);
    }

    #[test]
    fn unpersisted_entries_never_flush_and_loaded_ones_are_clean() {
        let mut m = Mirror::default();
        m.load("files/old.mov", Arc::from(&b"m"[..]), 5.0);
        m.put("files/render.gif", Arc::from(&b"g"[..]), 6.0, false);
        assert!(!m.has_pending());
        assert!(!m.remove("files/none"));
        m.remove("files/render.gif");
        assert!(!m.has_pending());
        // Overwriting a persisted file with an unpersisted one deletes the stored copy.
        m.put("files/old.mov", Arc::from(&b"n"[..]), 7.0, false);
        assert_eq!(m.take_pending()[0].data, None);
        assert_eq!(m.list("files").len(), 1);
    }

    /// A file replaced by different bytes of the same size gets a new version, so workers are
    /// sent it again (#218).
    #[test]
    fn versions_change_with_every_write() {
        let s = store();
        s.put_file("/collision.png", Arc::from(&b"red!"[..]), true);
        let (_, a) = s.file_versioned("/collision.png").unwrap();
        s.put_file("/collision.png", Arc::from(&b"blue"[..]), true);
        let (data, b) = s.file_versioned("/collision.png").unwrap();
        assert_ne!(a, b);
        assert_eq!(&data[..], b"blue");
        assert_eq!(s.file_versioned("/collision.png").map(|f| f.1), Some(b), "reading doesn't change it");
        let id = s.file_identity("/collision.png").expect("identity");
        assert_eq!(id, (4, content_hash(b"blue")));
        assert_eq!(s.file_identity("/collision.png"), Some(id), "the hash is kept on the entry");
    }

    /// A write that failed is flushed again with the key's latest state (#215).
    #[test]
    fn failed_writes_retry() {
        let s = store();
        s.put_file("/collision.png", Arc::from(&b"blue"[..]), true);
        let mut m = s.lock();
        let p = m.take_pending();
        assert_eq!(p.len(), 1);
        assert!(!m.has_pending());
        m.retry(&p[0].key);
        assert_eq!(m.take_pending(), p, "the same write again");
        // A newer change wins over the failed one.
        m.retry("files/collision.png");
        m.put("files/collision.png", Arc::from(&b"gold"[..]), 2.0, true);
        let again = m.take_pending();
        assert_eq!((again.len(), again[0].data.as_deref()), (1, Some(&b"gold"[..])));
    }

    #[test]
    fn keys_and_paths_round_trip() {
        assert_eq!(file_key("/a b/c.mov"), "files/a b/c.mov");
        assert_eq!(file_key("c.mov"), "files/c.mov");
        assert_eq!(key_path("files/a b/c.mov"), Some("/a b/c.mov"));
        assert_eq!(key_path("config/prefs.json"), None);
        let s = store();
        s.put_file("/clip.mp4", Arc::from(&b"abc"[..]), true);
        s.put_file("/out.gif", Arc::from(&b"g"[..]), false);
        let f = s.files();
        assert_eq!(f, vec![("/clip.mp4".to_string(), 3, 1000.0, true), ("/out.gif".to_string(), 1, 1000.0, false)]);
        assert_eq!(s.file("/clip.mp4").as_deref(), Some(&b"abc"[..]));
    }

    /// Scripts in a subfolder of the Scripts folder (`Tools/Hello.jsx`) are listed, as on the desktop.
    #[test]
    fn config_store_lists_folders() {
        let c = WebConfig::new(store());
        for name in ["Scripts/Top.jsx", "Scripts/Tools/Hello.jsx", "Scripts/Tools/More.jsx", "Scripts/ScriptUI Panels/Kit/A.jsx"] {
            c.write(name, "x").unwrap();
        }
        assert_eq!(c.list("Scripts"), ["Top.jsx"]);
        assert_eq!(c.list_dirs("Scripts"), ["ScriptUI Panels", "Tools"]);
        assert_eq!(c.list_dirs("Scripts/ScriptUI Panels"), ["Kit"]);
        let mut s = effectcraft_engine::Session { config: Some(Arc::new(c)), ..Default::default() };
        let list = s.execute("file.scripts.list", serde_json::json!({})).unwrap();
        let installed: Vec<&str> = list.as_array().unwrap().iter().filter(|e| e["source"] == "installed").filter_map(|e| e["name"].as_str()).collect();
        assert_eq!(installed, ["Tools/Hello.jsx", "Tools/More.jsx", "Top.jsx", "Kit/A.jsx"]);
    }

    #[test]
    fn config_store_and_file_ops() {
        let s = store();
        let c = WebConfig::new(s.clone());
        assert_eq!(c.read("prefs.json"), None);
        c.write("prefs.json", "{\"a\":1}").unwrap();
        assert_eq!(c.read("prefs.json").as_deref(), Some("{\"a\":1}"));
        c.remove("prefs.json").unwrap();
        assert_eq!(c.read("prefs.json"), None);
        // Config entries are not files.
        c.write("session.lock", "{}").unwrap();
        assert!(s.files().is_empty());
        let fs = c.files();
        fs.write(Path::new("/Aha Parallax Auto-Save/P auto-save 1.ecproj"), b"{}").unwrap();
        fs.write(Path::new("/Aha Parallax Auto-Save/P auto-save 2.ecproj"), b"{}").unwrap();
        fs.write(Path::new("/other.ecproj"), b"{}").unwrap();
        let mut names: Vec<String> = fs.list(Path::new("/Aha Parallax Auto-Save")).into_iter().map(|e| e.0).collect();
        names.sort();
        assert_eq!(names, ["P auto-save 1.ecproj", "P auto-save 2.ecproj"]);
        assert!(fs.is_file(Path::new("/other.ecproj")));
        fs.remove(Path::new("/other.ecproj")).unwrap();
        assert!(!fs.is_file(Path::new("/other.ecproj")));
        assert!(fs.remove(Path::new("/other.ecproj")).is_err());
        let pending = s.lock().take_pending();
        let keys: Vec<&str> = pending.iter().map(|p| p.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "config/prefs.json",
                "config/session.lock",
                "files/Aha Parallax Auto-Save/P auto-save 1.ecproj",
                "files/Aha Parallax Auto-Save/P auto-save 2.ecproj",
                "files/other.ecproj"
            ]
        );
        assert_eq!(pending[0].data, None, "removed");
        assert_eq!(pending[4].data, None, "removed");
    }

    #[test]
    fn autosave_and_recovery_run_in_the_browser_store() {
        use effectcraft_engine::Session;
        use serde_json::json;
        let s = store();
        let mut a = Session { config: Some(Arc::new(WebConfig::new(s.clone()))), ..Default::default() };
        a.load_settings();
        assert!(a.begin_recovery().is_none());
        a.execute("file.newProject", json!({})).unwrap();
        a.execute("comp.new", json!({"name": "C"})).unwrap();
        // Untitled: the auto-save lands in the store's file table.
        let p = a.autosave_now().unwrap();
        assert_eq!(Path::new(&p), Path::new("/Aha Parallax Auto-Save/Untitled Project auto-save 1.ecproj"));
        assert!(s.file(&path_str(Path::new(&p))).is_some());
        // The tab closes without a clean exit: the next visit offers the auto-save.
        let mut b = Session { config: Some(Arc::new(WebConfig::new(s.clone()))), ..Default::default() };
        b.load_settings();
        let r = b.begin_recovery().expect("recovery");
        assert!(r.autosave.is_some());
        // Increment and Save sees the store's files.
        let fs = WebConfig::new(s.clone());
        fs.files().write(Path::new("/A.ecproj"), b"{}").unwrap();
        let next = effectcraft_engine::autosave::increment_path("/A.ecproj", |p| fs.files().is_file(Path::new(p)));
        assert_eq!(next, "/A 2.ecproj");
    }

    #[test]
    fn an_older_snapshot_without_fields_loads_as_the_default() {
        assert_eq!(serde_json::from_str::<SnapshotMeta>("{}").unwrap(), SnapshotMeta::default());
    }
}
