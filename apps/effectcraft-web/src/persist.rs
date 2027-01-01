//! Persistence: the [`crate::store::Store`] mirrored to the browser's storage (the Origin
//! Private File System, IndexedDB where OPFS can't write, memory as a last resort; `js/host.js`).
//!
//! - [`load`] (before the app starts) opens the storage and reads every entry into the mirror.
//! - Changes flush in the background ([`schedule_flush`], wired as the store's change hook):
//!   one write per changed key, in order, with nothing written twice concurrently. A write that
//!   fails (quota exceeded…) is kept and tried again, after 2 s, then longer, up to a minute.
//! - The session snapshot ([`snapshot`]) records the open project and editor state every second
//!   or so while it changes, so a reload (or a crash) comes back to where the user was
//!   ([`restore`]).

use std::cell::Cell;
use std::sync::Arc;

use effectcraft_engine::Session;
use effectcraft_engine::config::ConfigStore;
use effectcraft_engine::project::Project;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

use crate::files::STORE;
use crate::store::{SNAPSHOT, SNAPSHOT_META, SnapshotMeta, WebConfig, snapshot_identity};

#[wasm_bindgen(module = "/js/host.js")]
extern "C" {
    #[wasm_bindgen(js_name = holdSession)]
    fn hold_session_js() -> js_sys::Promise;
    #[wasm_bindgen(js_name = storeOpen)]
    fn store_open(prefer: &str) -> js_sys::Promise;
    #[wasm_bindgen(js_name = storeActivate)]
    fn store_activate() -> bool;
    #[wasm_bindgen(js_name = storeUseMemory)]
    fn store_use_memory();
    #[wasm_bindgen(js_name = storePut)]
    fn store_put(key: &str, data: js_sys::Uint8Array, modified: f64) -> js_sys::Promise;
    #[wasm_bindgen(js_name = storeDelete)]
    fn store_delete(key: &str) -> js_sys::Promise;
    #[wasm_bindgen(js_name = storeEstimate)]
    pub(crate) fn store_estimate() -> js_sys::Promise;
}

thread_local! {
    static FLUSHING: Cell<bool> = const { Cell::new(false) };
    static BACKEND: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    static LAST_ERROR: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    /// [`flushed`] promises waiting for the running flush: (resolve, reject).
    static FLUSH_WAITERS: std::cell::RefCell<Vec<(js_sys::Function, js_sys::Function)>> = const { std::cell::RefCell::new(Vec::new()) };
    /// Delay before retrying failed writes (ms; doubles while they keep failing).
    static RETRY_MS: Cell<i32> = const { Cell::new(RETRY_FIRST_MS) };
    static RETRY_PENDING: Cell<bool> = const { Cell::new(false) };
    static SNAP: Cell<(u64, f64)> = const { Cell::new((u64::MAX, 0.0)) };
    static SNAP_ID: Cell<Option<(u64, u64)>> = const { Cell::new(None) };
    static LAST_META: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

const RETRY_FIRST_MS: i32 = 2_000;
const RETRY_MAX_MS: i32 = 60_000;

/// The storage in use: `opfs`, `indexeddb` or `memory`.
pub fn backend() -> String {
    BACKEND.with(|b| b.borrow().clone())
}

/// Whether storage-only saves have a durable backend in this tab.
pub fn durable() -> bool {
    STORE.on_change.get().is_some() && BACKEND.with(|b| matches!(b.borrow().as_str(), "opfs" | "indexeddb"))
}

/// The last storage error (quota exceeded…), if any.
pub fn last_error() -> Option<String> {
    LAST_ERROR.with(|e| e.borrow().clone())
}

/// A JavaScript error (a rejected promise's reason) as text.
pub(crate) fn js_err(e: JsValue) -> String {
    e.as_string().or_else(|| js_sys::Reflect::get(&e, &"message".into()).ok().and_then(|m| m.as_string())).unwrap_or_else(|| format!("{e:?}"))
}

/// Whether this tab is the one that keeps its work in browser storage. Two tabs on one storage
/// would replace each other's session and files, so a second tab works from memory.
pub async fn hold_session() -> bool {
    JsFuture::from(hold_session_js()).await.ok().and_then(|v| v.as_bool()) == Some(true)
}

/// Whether a change has not reached browser storage yet.
pub fn writing() -> bool {
    FLUSHING.with(Cell::get) || STORE.lock().has_pending()
}

/// Open the browser storage and read everything into the store. `prefer` forces a backend
/// (`?storage=indexeddb` / `memory`; empty = OPFS, then IndexedDB). Returns the entry count.
pub async fn load(prefer: &str) -> Result<usize, String> {
    BACKEND.with(|b| *b.borrow_mut() = "memory".into());
    let prepared = prepare(prefer).await;
    STORE.on_change.get_or_init(|| schedule_flush);
    match prepared {
        Ok((name, entries)) => {
            let n = entries.len();
            {
                let mut mirror = STORE.lock();
                for (key, data, modified) in entries {
                    mirror.load(&key, data, modified);
                }
            }
            if !store_activate() {
                return unavailable("Could not activate prepared browser storage".into());
            }
            BACKEND.with(|b| *b.borrow_mut() = name);
            Ok(n)
        }
        Err(error) => unavailable(error),
    }
}

fn unavailable(error: String) -> Result<usize, String> {
    store_use_memory();
    BACKEND.with(|b| *b.borrow_mut() = "memory".into());
    LAST_ERROR.with(|l| *l.borrow_mut() = Some(error.clone()));
    Err(error)
}

type StoredEntry = (String, Arc<[u8]>, f64);

/// Validate the whole result before touching the mirror; never use a partial startup listing.
async fn prepare(prefer: &str) -> Result<(String, Vec<StoredEntry>), String> {
    let ready = JsFuture::from(store_open(prefer)).await.map_err(js_err)?;
    let get = |value: &JsValue, key: &str| js_sys::Reflect::get(value, &key.into()).map_err(js_err);
    let name = get(&ready, "name")?.as_string().ok_or("Missing browser storage name")?;
    if !matches!(name.as_str(), "opfs" | "indexeddb" | "memory") {
        return Err("Unknown browser storage backend".into());
    }
    let all: js_sys::Array = get(&ready, "entries")?.dyn_into().map_err(js_err)?;
    let mut entries = Vec::with_capacity(all.length() as usize);
    for e in all.iter() {
        let key = get(&e, "key")?.as_string().ok_or("Missing browser storage key")?;
        let data: js_sys::Uint8Array = get(&e, "data")?.dyn_into().map_err(js_err)?;
        let modified = get(&e, "modified")?.as_f64().unwrap_or(0.0);
        entries.push((key, data.to_vec().into(), modified));
    }
    Ok((name, entries))
}

/// Write pending changes to the browser storage (in the background; one flush at a time).
pub fn schedule_flush() {
    if FLUSHING.with(|f| f.replace(true)) {
        return; // the running flush picks the new changes up
    }
    wasm_bindgen_futures::spawn_local(async {
        // Keys whose write failed in this flush, and the last failure.
        let mut failed: Vec<String> = vec![];
        let mut error = None;
        let mut ordinary = false;
        loop {
            let next = STORE.lock().next_pending();
            let Some(p) = next else { break };
            if p.script_version.is_none() && failed.contains(&p.key) {
                continue;
            }
            ordinary |= p.script_version.is_none();
            let result = match &p.data {
                Some(d) => JsFuture::from(store_put(&p.key, js_sys::Uint8Array::from(&d[..]), p.modified)).await,
                None => JsFuture::from(store_delete(&p.key)).await,
            }
            .map(|_| ())
            .map_err(js_err);
            if let Some(version) = p.script_version {
                // The exact new write supersedes an older per-key retry, even if it
                // fails: a generic retry cannot settle a script's exact version.
                failed.retain(|key| key != &p.key);
                if result.is_ok() && durable() {
                    STORE.confirm_script_project(&p.key, version);
                }
                // Do not retry by key: that could write a later version as if this one
                // succeeded. The exact bytes remain in the file table if still current.
                crate::project_save::script_write_finished(version, result.clone(), durable());
            }
            if let Err(reason) = result {
                let msg = format!("saving {} to browser storage failed: {reason}", p.key);
                log::warn!("{msg}");
                LAST_ERROR.with(|l| *l.borrow_mut() = Some(msg.clone()));
                error = Some(msg);
                if p.script_version.is_none() {
                    failed.push(p.key);
                }
            }
        }
        // Failed writes stay pending (#215): flushed later, and the waiters hear of the failure
        // instead of being told the changes are stored.
        {
            let mut m = STORE.lock();
            for k in &failed {
                m.retry(k);
            }
        }
        FLUSHING.with(|f| f.set(false));
        // Ordinary writes have no project-save receipt to wake the editor. Publish the
        // leave guard in the next pass, with any failed writes already back in the queue.
        if ordinary {
            crate::repaint();
        }
        let waiters = FLUSH_WAITERS.with(|w| std::mem::take(&mut *w.borrow_mut()));
        match &error {
            None => {
                RETRY_MS.with(|r| r.set(RETRY_FIRST_MS));
                for (resolve, _) in waiters {
                    let _ = resolve.call0(&JsValue::NULL);
                }
            }
            Some(msg) => {
                let e: JsValue = js_sys::Error::new(msg).into();
                for (_, reject) in waiters {
                    let _ = reject.call1(&JsValue::NULL, &e);
                }
                if !failed.is_empty() {
                    retry_later();
                }
            }
        }
    });
}

/// Flush again after the retry delay (once; the delay doubles up to a minute while writes keep
/// failing).
fn retry_later() {
    if RETRY_PENDING.with(|r| r.replace(true)) {
        return;
    }
    let ms = RETRY_MS.with(|r| {
        let ms = r.get();
        r.set(ms.saturating_mul(2).min(RETRY_MAX_MS));
        ms
    });
    let again = Closure::once_into_js(|| {
        RETRY_PENDING.with(|r| r.set(false));
        schedule_flush();
    });
    if let Some(w) = web_sys::window() {
        let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(again.unchecked_ref(), ms);
    }
}

/// A promise that resolves once every change so far is in the browser storage, and rejects
/// when a write failed (the change stays pending and is tried again).
pub fn flushed() -> js_sys::Promise {
    js_sys::Promise::new(&mut |resolve, reject| {
        if !FLUSHING.with(|f| f.get()) && !STORE.lock().has_pending() {
            let _ = resolve.call0(&JsValue::NULL);
        } else {
            FLUSH_WAITERS.with(|w| w.borrow_mut().push((resolve, reject)));
            schedule_flush();
        }
    })
}

/// The config store for the session.
pub fn config() -> WebConfig {
    WebConfig::new(STORE.clone())
}

/// Record the open project and editor state when they changed (checked at most every
/// `min_secs`).
pub fn snapshot(s: &Session, now: f64, min_secs: f64) {
    let (rev, at) = SNAP.with(|c| c.get());
    if now - at < min_secs {
        return;
    }
    SNAP.with(|c| c.set((rev, now)));
    let c = config();
    if rev != s.revision || SNAP_ID.with(Cell::get).is_none() {
        let text = s.project.to_json();
        let _ = c.write(SNAPSHOT, &text);
        SNAP_ID.with(|id| id.set(Some(snapshot_identity(text.as_bytes()))));
    }
    let provisional = s.path.as_deref().and_then(|path| STORE.project_entry(path)).is_some_and(|(_, provisional)| provisional);
    let meta = SnapshotMeta {
        snapshot: SNAP_ID.with(Cell::get),
        path: if provisional { None } else { s.path.clone() },
        dirty: s.is_dirty() || provisional,
        state: serde_json::to_value(&s.state).ok(),
        saved: 0.0,
    };
    let key = serde_json::to_string(&meta).unwrap_or_default();
    if rev == s.revision && LAST_META.with(|m| *m.borrow() == key) {
        return;
    }
    let _ = c.write(SNAPSHOT_META, &serde_json::to_string(&SnapshotMeta { saved: js_sys::Date::now(), ..meta }).unwrap_or_default());
    SNAP.with(|c| c.set((s.revision, now)));
    LAST_META.with(|m| *m.borrow_mut() = key);
}

/// Reopen the last visit's project and editor state. Returns whether there was one.
pub fn restore(s: &mut Session) -> bool {
    let c = config();
    let Some(json) = c.read(SNAPSHOT) else { return false };
    let meta = SnapshotMeta::matching(json.as_bytes(), c.read(SNAPSHOT_META).as_deref());
    let p = match Project::from_json(&json) {
        Ok(p) => p,
        Err(e) => {
            log::warn!("restoring the last session: {e}");
            return false;
        }
    };
    s.replace_project(p, meta.path.clone());
    if let Some(path) = meta.path.as_deref() {
        s.browser_project_opened(path);
    }
    if let Some(st) = meta.state.and_then(|v| serde_json::from_value(v).ok()) {
        s.state = st;
    }
    if meta.dirty {
        // Unsaved changes stay unsaved.
        s.mark_unsaved();
    }
    SNAP_ID.with(|id| id.set(Some(snapshot_identity(json.as_bytes()))));
    SNAP.with(|c| c.set((s.revision, 0.0)));
    log::info!("restored the last session ({})", meta.path.as_deref().unwrap_or("untitled"));
    true
}

/// Register persisted media with the media pool (so restored projects find their footage).
pub fn register_media(pool: &effectcraft_media::MediaPool) -> usize {
    let mut n = 0;
    for (path, _, _, persisted) in STORE.files() {
        if persisted
            && !crate::store::is_project_file(&path)
            && let Some(d) = STORE.file(&path)
        {
            pool.add_bytes(&path, d);
            n += 1;
        }
    }
    n
}
