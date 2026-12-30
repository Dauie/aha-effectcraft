//! Standalone browser writes. Only a closed writable stream confirms a file or displaces its
//! owner. Keep this module and its tests identical in editors that use a browser file picker.
use std::{
    collections::{HashMap, VecDeque},
    path::Path,
};

/// Keep requests in gesture order. The app starts the next one only after applying the previous
/// receipt, so an ordinary Save can use the file a preceding Save As just picked.
pub struct PendingRequests<T>(VecDeque<T>);

impl<T> Default for PendingRequests<T> {
    fn default() -> Self {
        Self(VecDeque::new())
    }
}

impl<T> PendingRequests<T> {
    pub fn push(&mut self, request: T) {
        self.0.push_back(request);
    }
    /// Merge a new request with the last *waiting* request, never across another intent.
    pub fn push_or_merge(&mut self, request: T, merge: impl FnOnce(&mut T, &T) -> bool) {
        if self.0.back_mut().is_some_and(|last| merge(last, &request)) {
            return;
        }
        self.push(request);
    }
    pub fn retain(&mut self, keep: impl FnMut(&T) -> bool) {
        self.0.retain(keep);
    }
    pub fn next(&mut self, writing: bool) -> Option<T> {
        if writing { None } else { self.0.pop_front() }
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[derive(Clone, Copy)]
pub struct ProjectRules {
    pub suffix: &'static str,
    /// The encoded limit of apps that already enforce one in Open.
    pub max_bytes: Option<u64>,
}

impl ProjectRules {
    /// Use the same rule on both sides of Open/Save, including the *actual* picker name.
    pub fn check(self, name: &str, size: u64) -> Result<(), Error> {
        if !Path::new(name).extension().and_then(|s| s.to_str()).is_some_and(|s| s.eq_ignore_ascii_case(self.suffix)) {
            return Err(Error::ProjectSuffix(self.suffix));
        }
        check_size(self.max_bytes, size)
    }
}

fn check_size(limit: Option<u64>, size: u64) -> Result<(), Error> {
    if let Some(limit) = limit
        && size > limit
    {
        return Err(Error::ProjectTooLarge(limit));
    }
    Ok(())
}

/// This browser's file metadata, taken from the File Open actually read, or after stream close.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileVersion {
    size: u64,
    modified_ms: i64,
}

#[derive(Clone, Copy)]
enum HandleOrigin {
    Reuse(u64),
    Picker,
}

/// The outer option distinguishes an untracked target from a tracked but unreadable version.
fn needs_overwrite_confirmation(origin: HandleOrigin, expected: Option<Option<FileVersion>>, observed: Option<FileVersion>) -> bool {
    // A save picker can truncate the target before returning it; the user has already accepted
    // this replacement. A zero-byte file seen on reuse does not have that consent.
    if matches!(origin, HandleOrigin::Picker) && observed.is_some_and(|file| file.size == 0) {
        return false;
    }
    match (expected, observed) {
        (Some(Some(expected)), Some(observed)) => expected != observed,
        _ => true,
    }
}

fn written_baseline(bytes_written: u64, observed: Option<FileVersion>) -> Option<FileVersion> {
    observed.filter(|file| file.size == bytes_written)
}

#[derive(Clone, Copy)]
pub enum SaveMode {
    Save,
    SaveAs,
}

#[derive(Clone, Copy)]
pub enum DownloadBaseline {
    /// A download handoff is unconfirmed; keep tracking the previous physical file.
    KeepLastFile,
    /// The editor counts a download handoff as its saved baseline, not as a retained file.
    Handoff,
}

#[derive(Clone, Copy)]
pub enum Intent {
    Save { document: u64, mode: SaveMode, download_baseline: DownloadBaseline },
    Copy,
}

impl Intent {
    fn document(self) -> Option<u64> {
        match self {
            Self::Save { document, .. } => Some(document),
            Self::Copy => None,
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub enum Destination {
    Pick,
    Download,
}

#[cfg(target_arch = "wasm32")]
pub struct Request<T> {
    pub ticket: T,
    pub intent: Intent,
    pub destination: Destination,
    pub name: String,
    pub kind: String,
    pub bytes: std::rc::Rc<Vec<u8>>,
    pub rules: Option<ProjectRules>,
    pub prepared: Option<PreparedWrite>,
    /// A delayed picker may need a fresh user gesture instead of falling back to a download.
    pub deferred: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Error {
    IdentityUnknown,
    FileChanged,
    #[cfg(target_arch = "wasm32")]
    WritePermissionDenied,
    ProjectSuffix(&'static str),
    ProjectTooLarge(u64),
    #[cfg(target_arch = "wasm32")]
    Browser(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::IdentityUnknown => f.write_str("The browser could not tell which file this is."),
            Self::FileChanged => f.write_str("The file changed while you were saving; try again or choose a different file."),
            #[cfg(target_arch = "wasm32")]
            Self::WritePermissionDenied => f.write_str("The browser didn't give permission to write this file. Nothing was written."),
            Self::ProjectSuffix(suffix) => write!(f, "The project file name must end in .{suffix}."),
            Self::ProjectTooLarge(limit) => write!(f, "The project is too large to open in the browser (limit: {} MiB).", limit >> 20),
            #[cfg(target_arch = "wasm32")]
            Self::Browser(text) => f.write_str(text),
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub enum Outcome {
    /// `name` is the file actually written. `suggested_name` is only for a future picker.
    File {
        name: String,
        suggested_name: Option<String>,
        displaced: Option<u64>,
    },
    Downloaded(String),
    Cancelled,
    PickerCancelled,
    /// A picker returned a handle but no stream confirmed a write. The picker itself may have emptied it.
    PickerUnwritten {
        affected: Vec<u64>,
    },
    NeedsGesture,
    Failed(Error),
}

struct Owner {
    document: u64,
    reusable_name: Option<String>,
}

struct Write<W> {
    number: u64,
    document: Option<u64>,
    finished: W,
}

struct File<H, W> {
    /// Never changes while any registered write can refer to this file.
    key: H,
    /// Use the latest successful handle for new comparisons and ordinary Save.
    handle: H,
    owner: Option<Owner>,
    writes: Vec<Write<W>>,
    baseline: Option<FileVersion>,
}

struct Ledger<H, W> {
    next: u64,
    files: Vec<File<H, W>>,
    documents: HashMap<u64, (u64, W)>,
}

struct Linked<H, W> {
    number: u64,
    target: Option<H>,
    prior: Vec<W>,
}

// True means a matching handle, false a different file, and None unknown identity.
type Compared<H> = Vec<(H, Option<bool>)>;

enum Finish<H> {
    File { handle: H, reusable_name: Option<String>, baseline: Option<FileVersion> },
    Download,
    Failed,
    Unchanged,
}

impl<H: PartialEq, W> File<H, W> {
    fn owns(&self, document: u64, name: &str) -> bool {
        self.owner.as_ref().is_some_and(|o| o.document == document && o.reusable_name.as_deref() == Some(name))
    }
}

impl<H: Clone + PartialEq, W: Clone> Ledger<H, W> {
    fn new() -> Self {
        Self { next: 0, files: Vec::new(), documents: HashMap::new() }
    }

    fn reusable(&self, document: u64, name: &str) -> Option<H> {
        self.files.iter().find(|file| file.owns(document, name) && file.writes.iter().all(|w| w.document == Some(document))).map(|file| file.handle.clone())
    }

    fn baseline(&self, key: Option<&H>) -> Option<Option<FileVersion>> {
        self.files.iter().find(|file| Some(&file.key) == key && file.owner.is_some()).map(|file| file.baseline)
    }

    fn same_file(file: &File<H, W>, handle: &H, compared: &Compared<H>) -> Option<bool> {
        if &file.key == handle || &file.handle == handle { Some(true) } else { compared.iter().find(|(key, _)| *key == file.key).and_then(|(_, same)| *same) }
    }

    fn wait_for_possible_picker_targets(&self, handle: &H, compared: &Compared<H>, prior: &mut Vec<W>) {
        for file in &self.files {
            if Self::same_file(file, handle, compared) != Some(false)
                && let Some(write) = file.writes.last()
            {
                prior.push(write.finished.clone());
            }
        }
    }

    /// Without confirmed identity, retain only owners that the picker definitely did not touch.
    /// The document asked for another file, so its next Save asks again: never back to the old one.
    fn invalidate_picker(&mut self, intent: Intent, handle: &H, compared: &Compared<H>) -> Vec<u64> {
        let mut affected = Vec::new();
        for file in &mut self.files {
            if Self::same_file(file, handle, compared) != Some(false) {
                file.baseline = None;
                if let Some(owner) = file.owner.take() {
                    affected.push(owner.document);
                }
            } else if let Some(owner) = &mut file.owner
                && Some(owner.document) == intent.document()
            {
                owner.reusable_name = None;
            }
        }
        affected
    }

    fn revalidate(&self, key: Option<&H>, handle: &H, document: u64, name: &str) -> Result<(), Error> {
        if self.files.iter().any(|file| Some(&file.key) == key && &file.handle == handle && file.owns(document, name)) {
            Ok(())
        } else {
            Err(Error::FileChanged)
        }
    }

    fn link_document(&mut self, intent: Intent, finished: W) -> Linked<H, W> {
        let mut prior = Vec::new();
        let document = intent.document();
        if let Some((_, before)) = document.and_then(|d| self.documents.get(&d)) {
            prior.push(before.clone());
        }
        let number = self.next;
        self.next += 1;
        if let Some(document) = document {
            self.documents.insert(document, (number, finished));
        }
        Linked { number, target: None, prior }
    }

    /// Called in registration order. Later writes depend only on already registered writes.
    fn link(&mut self, intent: Intent, picked: Option<(H, Compared<H>)>, finished: W) -> Result<Linked<H, W>, Error> {
        self.files.retain(|file| file.owner.is_some() || !file.writes.is_empty());
        let Some((handle, compared)) = picked else {
            return Ok(self.link_document(intent, finished));
        };
        let mut matching = None;
        for (i, file) in self.files.iter().enumerate() {
            match Self::same_file(file, &handle, &compared) {
                None => return Err(Error::IdentityUnknown),
                Some(true) => matching = Some(i),
                Some(false) => {}
            }
        }
        let at = matching.unwrap_or_else(|| {
            self.files.push(File { key: handle.clone(), handle, owner: None, writes: Vec::new(), baseline: None });
            self.files.len() - 1
        });
        let mut linked = self.link_document(intent, finished.clone());
        let file = &mut self.files[at];
        if let Some(write) = file.writes.last() {
            linked.prior.push(write.finished.clone());
        }
        file.writes.push(Write { number: linked.number, document: intent.document(), finished });
        linked.target = Some(file.key.clone());
        Ok(linked)
    }

    fn finish(&mut self, linked: &Linked<H, W>, intent: Intent, result: Finish<H>) -> Option<u64> {
        let document = intent.document();
        if let Some(d) = document
            && self.documents.get(&d).is_some_and(|(number, _)| *number == linked.number)
        {
            self.documents.remove(&d);
        }
        if matches!(result, Finish::Download) {
            if let Intent::Save { document, mode, download_baseline } = intent {
                for file in &mut self.files {
                    if file.owner.as_ref().is_some_and(|o| o.document == document) {
                        match (mode, download_baseline) {
                            (_, DownloadBaseline::Handoff) => file.owner = None,
                            (SaveMode::SaveAs, DownloadBaseline::KeepLastFile) => {
                                if let Some(owner) = &mut file.owner {
                                    owner.reusable_name = None;
                                }
                            }
                            (SaveMode::Save, DownloadBaseline::KeepLastFile) => {}
                        }
                    }
                }
            }
            return None;
        }
        let at = self.files.iter().position(|file| Some(&file.key) == linked.target.as_ref())?;
        self.files[at].writes.retain(|w| w.number != linked.number);
        match result {
            Finish::File { handle, reusable_name, baseline } => {
                self.files[at].handle = handle;
                self.files[at].baseline = baseline;
                let previous = self.files[at].owner.take();
                if let Some(d) = document {
                    for file in &mut self.files {
                        if file.owner.as_ref().is_some_and(|o| o.document == d) {
                            file.owner = None;
                        }
                    }
                    self.files[at].owner = Some(Owner { document: d, reusable_name });
                }
                previous.and_then(|owner| (Some(owner.document) != document).then_some(owner.document))
            }
            Finish::Failed => {
                if let Some(owner) = &mut self.files[at].owner
                    && Some(owner.document) == document
                {
                    owner.reusable_name = None;
                }
                None
            }
            _ => None,
        }
    }
}

fn extension(name: &str) -> Option<String> {
    Some(Path::new(name).extension()?.to_str()?.to_ascii_lowercase())
}

/// Keep a safe next-save suggestion separate from the path we actually committed.
fn written_names(intent: Intent, requested: String, chosen: String) -> (String, Option<String>, Option<String>) {
    if intent.document().is_none() {
        (chosen, None, None)
    } else if extension(&chosen) == extension(&requested) {
        (chosen.clone(), None, Some(chosen))
    } else {
        (chosen, Some(requested), None)
    }
}

#[cfg(target_arch = "wasm32")]
mod browser {
    use super::{
        Destination, Error, FileVersion, Finish, HandleOrigin, Intent, Ledger, Outcome, Request, SaveMode, check_size, extension, needs_overwrite_confirmation,
        written_baseline, written_names,
    };
    use js_sys::{Array, Function, Object, Promise, Reflect, Uint8Array};
    use std::{cell::RefCell, rc::Rc};
    use wasm_bindgen::{JsCast, JsValue};
    use wasm_bindgen_futures::{JsFuture, future_to_promise};

    thread_local! {
        static LEDGER: RefCell<Ledger<JsValue, Promise>> = RefCell::new(Ledger::new());
        static REGISTERED: RefCell<Promise> = RefCell::new(Promise::resolve(&JsValue::UNDEFINED));
    }

    pub struct PreparedWrite {
        handle: JsValue,
        document: u64,
        permission: Result<JsFuture, JsValue>,
        queried: bool,
    }

    enum Choice {
        Reuse(PreparedWrite),
        Picker(JsFuture),
        Download,
        Cancel,
        NeedsGesture,
        Failed(Error),
    }

    /// Submit at the user gesture, retaining the caller's exact ticket in the completion. The
    /// download callback reports handoff, not a confirmed filesystem write.
    pub fn submit<T: 'static>(req: Request<T>, download: impl FnOnce(&str, &[u8]) -> Result<(), String> + 'static, done: impl FnOnce(T, Outcome) + 'static) {
        if let Some(rules) = req.rules
            && let Err(error) = rules.check(&req.name, req.bytes.len() as u64)
        {
            done(req.ticket, Outcome::Failed(error));
            return;
        }
        let choice = Rc::new(RefCell::new(Choice::Cancel));
        let later = choice.clone();
        let before = REGISTERED.with_borrow(Promise::clone);
        let mut req = req;
        let prepared = req.prepared.take();
        let pick_request = (matches!(req.destination, Destination::Pick), req.name.clone(), req.kind.clone(), req.deferred);
        let registered = future_to_promise(async move {
            let _ = JsFuture::from(before).await;
            let (target, early) = match later.replace(Choice::Cancel) {
                Choice::Reuse(PreparedWrite { handle, document, permission, queried }) => {
                    let answer = match permission {
                        Ok(answer) => answer.await,
                        Err(error) => Err(error),
                    };
                    match answer.ok().and_then(|answer| answer.as_string()).as_deref() {
                        Some("granted") => (Some((handle, HandleOrigin::Reuse(document))), None),
                        Some("prompt") if queried => (None, Some(Outcome::NeedsGesture)),
                        _ => (None, Some(Outcome::Failed(Error::WritePermissionDenied))),
                    }
                }
                Choice::Picker(answer) => match answer.await {
                    Ok(handle) => (Some((handle, HandleOrigin::Picker)), None),
                    Err(error) if aborted(&error) => (None, Some(Outcome::PickerCancelled)),
                    Err(error) if req.deferred && security_error(&error) => (None, Some(Outcome::NeedsGesture)),
                    Err(error) if security_error(&error) => (None, None),
                    Err(error) => (None, Some(Outcome::Failed(browser_error(error)))),
                },
                Choice::Download => (None, None),
                Choice::Cancel => (None, Some(Outcome::PickerCancelled)),
                Choice::NeedsGesture => (None, Some(Outcome::NeedsGesture)),
                Choice::Failed(error) => (None, Some(Outcome::Failed(error))),
            };
            let picked = if let Some((handle, _)) = &target {
                let others = LEDGER.with_borrow(|l| {
                    l.files
                        .iter()
                        .filter(|f| &f.handle != handle && &f.key != handle && (f.owner.is_some() || !f.writes.is_empty()))
                        .map(|f| (f.key.clone(), f.handle.clone()))
                        .collect::<Vec<_>>()
                });
                let mut compared = Vec::new();
                for (key, other) in others {
                    let same = call(&other, "isSameEntry", Some(handle)).await.ok().and_then(|v| v.as_bool());
                    compared.push((key, same));
                }
                Some((handle.clone(), compared))
            } else {
                None
            };
            // Remember that this request selected a file even if linking fails. Failed writes may
            // not leave its prior owner looking clean: Chromium can truncate before returning.
            let picker = if matches!(target, Some((_, HandleOrigin::Picker))) { picked.clone() } else { None };
            // A promise whose resolver is used after recording the terminal state and outcome.
            let mut settle = None;
            let finished = Promise::new(&mut |resolve, _| settle = Some(resolve));
            let (mut linked, identity_error) = LEDGER.with_borrow_mut(|l| match l.link(req.intent, picked, finished.clone()) {
                Ok(linked) => (linked, None),
                Err(error) => (l.link_document(req.intent, finished), Some(error)),
            });
            if identity_error.is_some()
                && let Some((handle, compared)) = &picker
            {
                // Wait before invalidating, so an earlier write cannot subsequently restore a
                // baseline for an entry the picker may have affected.
                LEDGER.with_borrow(|l| l.wait_for_possible_picker_targets(handle, compared, &mut linked.prior));
            }
            // Registration ends here. The detached task waits for the dependencies it just linked.
            wasm_bindgen_futures::spawn_local(async move {
                let before = Array::new();
                for write in &linked.prior {
                    before.push(write);
                }
                let _ = JsFuture::from(Promise::all(&before)).await;
                let (result, report) = if let Some(error) = identity_error {
                    (Finish::Unchanged, Outcome::Failed(error))
                } else if let Some(outcome) = early {
                    (Finish::Unchanged, outcome)
                } else if let Some((handle, origin)) = target {
                    if let HandleOrigin::Reuse(document) = origin
                        && let Err(error) = LEDGER.with_borrow(|l| l.revalidate(linked.target.as_ref(), &handle, document, &req.name))
                    {
                        (Finish::Unchanged, Outcome::Failed(error))
                    } else {
                        let name = text(&handle, "name");
                        let expected = LEDGER.with_borrow(|l| l.baseline(linked.target.as_ref()));
                        let result = if let Some(rules) = req.rules {
                            match name.as_deref().ok_or(Error::IdentityUnknown).and_then(|n| rules.check(n, req.bytes.len() as u64)) {
                                Err(error) => Err(error),
                                Ok(()) => checked_write(&handle, &req.bytes, origin, expected).await,
                            }
                        } else {
                            write_file(&handle, &req.bytes).await.map(|()| Some(None)).map_err(browser_error)
                        };
                        match result {
                            Err(error @ Error::Browser(_)) => (Finish::Failed, Outcome::Failed(error)),
                            Err(error) => (Finish::Unchanged, Outcome::Failed(error)),
                            Ok(None) => (Finish::Unchanged, Outcome::Cancelled),
                            Ok(Some(baseline)) => {
                                let (name, suggested_name, reusable_name) =
                                    written_names(req.intent, req.name.clone(), name.unwrap_or_else(|| req.name.clone()));
                                (Finish::File { handle, reusable_name, baseline }, Outcome::File { name, suggested_name, displaced: None })
                            }
                        }
                    }
                } else {
                    match download(&req.name, &req.bytes) {
                        Ok(()) => (Finish::Download, Outcome::Downloaded(req.name.clone())),
                        Err(error) => (Finish::Unchanged, Outcome::Failed(Error::Browser(error))),
                    }
                };
                let outcome = LEDGER.with_borrow_mut(|l| {
                    let previous = l.finish(&linked, req.intent, result);
                    match report {
                        Outcome::File { name, suggested_name, .. } => Outcome::File { name, suggested_name, displaced: previous },
                        rest => match picker {
                            Some((handle, compared)) => Outcome::PickerUnwritten { affected: l.invalidate_picker(req.intent, &handle, &compared) },
                            None => rest,
                        },
                    }
                });
                done(req.ticket, outcome);
                if let Some(resolve) = settle {
                    let _ = resolve.call0(&JsValue::UNDEFINED);
                }
            });
            Ok(JsValue::UNDEFINED)
        });
        REGISTERED.with_borrow_mut(|last| *last = registered);
        // future_to_promise polls on a later microtask. Open now, after reserving the request's
        // place and while transient user activation still lasts. Observe rejections immediately.
        let (pick, name, kind, deferred) = pick_request;
        choice.replace(if let Some(prepared) = prepared {
            Choice::Reuse(prepared)
        } else if !pick {
            Choice::Download
        } else {
            match open_dialog(&name, &kind) {
                Ok(Some(dialog)) => Choice::Picker(JsFuture::from(dialog)),
                Ok(None) => Choice::Download,
                Err(error) if aborted(&error) => Choice::Cancel,
                Err(error) if deferred && security_error(&error) => Choice::NeedsGesture,
                Err(error) if security_error(&error) => Choice::Download,
                Err(error) => Choice::Failed(browser_error(error)),
            }
        });
    }

    /// At the key press or click, before encoding. A live gesture must call requestPermission
    /// synchronously: awaiting a query while the app encodes can spend the whole activation.
    /// Without activation a query can still establish an existing grant, or ask for Continue.
    pub fn prepare_write(intent: Intent, name: &str) -> Option<PreparedWrite> {
        let Intent::Save { document, mode: SaveMode::Save, .. } = intent else { return None };
        let handle = LEDGER.with_borrow(|l| l.reusable(document, name))?;
        let active = web_sys::window()
            .and_then(|window| Reflect::get(&window.navigator(), &"userActivation".into()).ok())
            .and_then(|activation| Reflect::get(&activation, &"isActive".into()).ok())
            .and_then(|active| active.as_bool())
            == Some(true);
        let method = if active { "requestPermission" } else { "queryPermission" };
        let mode = Object::new();
        let permission = Reflect::set(&mode, &"mode".into(), &"readwrite".into())
            .and_then(|_| invoke(&handle, method, Some(&mode)))
            .map(|answer| JsFuture::from(Promise::resolve(&answer)));
        Some(PreparedWrite { handle, document, permission, queried: !active })
    }

    /// A picker handle can get a *new* File after Save; a File from an input or drop cannot.
    #[derive(Clone, Debug, PartialEq)]
    pub struct OpenFile(JsValue, String);

    impl OpenFile {
        pub fn name(&self) -> &str {
            &self.1
        }
    }

    pub struct ReadFile {
        pub file: OpenFile,
        pub bytes: Vec<u8>,
        version: Option<FileVersion>,
    }

    /// Start the native browser picker on the gesture. `None` means use the input-file fallback.
    pub fn pick_open(kind: &str, extensions: &[&str]) -> Result<Option<impl std::future::Future<Output = Result<Option<OpenFile>, Error>> + use<>>, String> {
        let window = web_sys::window().ok_or("There is no browser window.")?;
        let Ok(picker) = Reflect::get(&window, &"showOpenFilePicker".into()).and_then(|value| value.dyn_into::<Function>()) else { return Ok(None) };
        let options = Object::new();
        let allowed: Array = extensions.iter().map(|ext| JsValue::from_str(&format!(".{ext}"))).collect();
        let accept = Object::new();
        let file_type = Object::new();
        Reflect::set(&accept, &"application/octet-stream".into(), &allowed).map_err(|e| reason(&e))?;
        Reflect::set(&file_type, &"description".into(), &kind.into()).map_err(|e| reason(&e))?;
        Reflect::set(&file_type, &"accept".into(), &accept).map_err(|e| reason(&e))?;
        Reflect::set(&options, &"types".into(), &Array::of1(&file_type)).map_err(|e| reason(&e))?;
        let pending = match picker.call1(&window, &options) {
            Ok(promise) => JsFuture::from(Promise::resolve(&promise)),
            // In an iframe or without activation the input-file picker is still usable.
            Err(error) if security_error(&error) => return Ok(None),
            Err(error) => return Err(reason(&error)),
        };
        Ok(Some(async move {
            match pending.await {
                Ok(answer) => {
                    let handle = Array::from(&answer).get(0);
                    let name = text(&handle, "name").ok_or(Error::IdentityUnknown)?;
                    Ok(Some(OpenFile(handle, name)))
                }
                Err(error) if aborted(&error) => Ok(None),
                Err(error) => Err(browser_error(error)),
            }
        }))
    }

    pub async fn read_open(file: OpenFile, max_bytes: Option<u64>) -> Result<ReadFile, Error> {
        let snapshot = call(&file.0, "getFile", None).await.map_err(browser_error)?;
        if max_bytes.is_some() {
            check_size(max_bytes, file_size(&snapshot).ok_or(Error::IdentityUnknown)?)?;
        }
        let buffer = call(&snapshot, "arrayBuffer", None).await.map_err(browser_error)?;
        let view = Uint8Array::new(&buffer);
        check_size(max_bytes, u64::from(view.length()))?;
        Ok(ReadFile { file, bytes: view.to_vec(), version: metadata(&snapshot) })
    }

    /// After a successful Open in a single-document tab, remember exactly the file and contents
    /// Open read. Never replace the baseline on a rejected/cancelled Open.
    pub fn remember_open(previous: u64, document: u64, opened: ReadFile) {
        LEDGER.with_borrow_mut(|l| {
            l.files.retain(|f| !f.writes.is_empty() || f.owner.as_ref().is_some_and(|o| o.document != previous));
            let OpenFile(handle, name) = opened.file;
            l.files.push(super::File {
                key: handle.clone(),
                handle,
                owner: Some(super::Owner { document, reusable_name: Some(name) }),
                writes: Vec::new(),
                baseline: opened.version,
            });
        });
    }

    fn number(object: &JsValue, property: &str) -> Option<f64> {
        Reflect::get(object, &property.into()).ok()?.as_f64().filter(|n| n.is_finite())
    }

    fn file_size(file: &JsValue) -> Option<u64> {
        number(file, "size").filter(|n| *n >= 0.0 && n.fract() == 0.0).map(|n| n as u64)
    }

    fn metadata(file: &JsValue) -> Option<FileVersion> {
        let size = file_size(file)?;
        let modified_ms = number(file, "lastModified").filter(|n| n.fract() == 0.0)? as i64;
        Some(FileVersion { size, modified_ms })
    }

    async fn current(handle: &JsValue) -> Option<FileVersion> {
        metadata(&call(handle, "getFile", None).await.ok()?)
    }

    // `None` = declined; `Some` = closed stream and metadata from a fresh File. Take an exclusive
    // writable stream and recheck under that lock, including after the person confirms.
    async fn checked_write(
        handle: &JsValue,
        bytes: &[u8],
        origin: HandleOrigin,
        expected: Option<Option<FileVersion>>,
    ) -> Result<Option<Option<FileVersion>>, Error> {
        let observed = current(handle).await;
        if matches!(origin, HandleOrigin::Picker) && observed.is_none() {
            return Err(Error::IdentityUnknown);
        }
        if needs_overwrite_confirmation(origin, expected, observed) {
            let prompt = match (expected, observed) {
                (_, None) | (Some(None), _) => "This tab couldn't check whether this file changed. Replace it with this project?",
                (Some(Some(_)), _) => "This file changed since this tab last opened or saved it. Replace it with this project?",
                (None, _) => "This tab hasn't opened or saved this file. Replace it with this project?",
            };
            if !web_sys::window().ok_or(Error::IdentityUnknown)?.confirm_with_message(prompt).map_err(browser_error)? {
                return Ok(None);
            }
        }
        let stream = create_stream(handle).await.map_err(browser_error)?;
        if current(handle).await != observed {
            let _ = call(&stream, "abort", None).await;
            return Err(Error::FileChanged);
        }
        write_stream(&stream, &Uint8Array::from(bytes)).await.map_err(browser_error)?;
        Ok(Some(written_baseline(bytes.len() as u64, current(handle).await)))
    }

    async fn write_file(handle: &JsValue, bytes: &[u8]) -> Result<(), JsValue> {
        let stream = create_stream(handle).await?;
        write_stream(&stream, &Uint8Array::from(bytes)).await
    }

    async fn create_stream(handle: &JsValue) -> Result<JsValue, JsValue> {
        let options = Object::new();
        Reflect::set(&options, &"mode".into(), &"exclusive".into())?;
        call(handle, "createWritable", Some(&options)).await
    }

    async fn write_stream(stream: &JsValue, bytes: &Uint8Array) -> Result<(), JsValue> {
        let result = async {
            call(stream, "write", Some(bytes)).await?;
            call(stream, "close", None).await?;
            Ok(())
        }
        .await;
        if result.is_err() {
            let _ = call(stream, "abort", None).await;
        }
        result
    }

    fn invoke(target: &JsValue, method: &str, argument: Option<&JsValue>) -> Result<JsValue, JsValue> {
        let function: Function = Reflect::get(target, &method.into())?.dyn_into()?;
        match argument {
            Some(argument) => function.call1(target, argument),
            None => function.call0(target),
        }
    }

    async fn call(target: &JsValue, method: &str, argument: Option<&JsValue>) -> Result<JsValue, JsValue> {
        JsFuture::from(Promise::resolve(&invoke(target, method, argument)?)).await
    }

    fn open_dialog(name: &str, kind: &str) -> Result<Option<Promise>, JsValue> {
        let window = web_sys::window().ok_or(JsValue::UNDEFINED)?;
        let Ok(picker) = Reflect::get(&window, &"showSaveFilePicker".into())?.dyn_into::<Function>() else { return Ok(None) };
        let options = Object::new();
        Reflect::set(&options, &"suggestedName".into(), &name.into())?;
        if let Some(extension) = extension(name) {
            let accept = Object::new();
            Reflect::set(&accept, &"application/octet-stream".into(), &Array::of1(&format!(".{extension}").into()))?;
            let file_type = Object::new();
            Reflect::set(&file_type, &"description".into(), &kind.into())?;
            Reflect::set(&file_type, &"accept".into(), &accept)?;
            Reflect::set(&options, &"types".into(), &Array::of1(&file_type))?;
            Reflect::set(&options, &"excludeAcceptAllOption".into(), &JsValue::TRUE)?;
        }
        picker.call1(&window, &options)?.dyn_into::<Promise>().map(Some)
    }

    fn text(value: &JsValue, key: &str) -> Option<String> {
        Reflect::get(value, &key.into()).ok()?.as_string()
    }

    fn aborted(error: &JsValue) -> bool {
        text(error, "name").as_deref() == Some("AbortError")
    }

    fn security_error(error: &JsValue) -> bool {
        text(error, "name").as_deref() == Some("SecurityError")
    }

    fn reason(error: &JsValue) -> String {
        text(error, "message").filter(|message| !message.is_empty()).unwrap_or_else(|| format!("{error:?}"))
    }

    fn browser_error(error: JsValue) -> Error {
        Error::Browser(reason(&error))
    }
}

#[cfg(target_arch = "wasm32")]
pub use browser::{OpenFile, PreparedWrite, ReadFile, pick_open, prepare_write, read_open, remember_open, submit};

#[cfg(test)]
#[path = "browser_write_queue_tests.rs"]
mod tests;
