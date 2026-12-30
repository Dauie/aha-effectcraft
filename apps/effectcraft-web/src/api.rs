//! `window.effectcraft`: the desktop control channel (`docs/control-protocol.md`) as promises,
//! for agents and browser tests. `web/index.html` wraps the exported [`request`] as
//! `effectcraft.request(method, params)`, `effectcraft.execute(command, params)` and friends.

use std::cell::RefCell;
use std::sync::mpsc::{Receiver, Sender};

use effectcraft_ui_egui::ControlRequest;
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;

type Pending = (Receiver<Value>, js_sys::Function, js_sys::Function);

thread_local! {
    static TX: RefCell<Option<Sender<ControlRequest>>> = const { RefCell::new(None) };
    static PENDING: RefCell<Vec<Pending>> = const { RefCell::new(Vec::new()) };
    static INFO: RefCell<Value> = const { RefCell::new(Value::Null) };
}

pub(crate) fn set_sender(tx: Sender<ControlRequest>) {
    TX.with(|t| *t.borrow_mut() = Some(tx));
}

/// Environment facts reported by `effectcraft.info()`.
pub fn set_info(key: &str, v: Value) {
    INFO.with(|i| {
        let mut i = i.borrow_mut();
        if !i.is_object() {
            *i = json!({});
        }
        i[key] = v;
    });
}

fn to_js(v: &Value) -> JsValue {
    js_sys::JSON::parse(&v.to_string()).unwrap_or(JsValue::NULL)
}

fn from_js(v: &JsValue) -> Value {
    if v.is_undefined() || v.is_null() {
        return json!({});
    }
    js_sys::JSON::stringify(v).ok().and_then(|s| s.as_string()).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or(json!({}))
}

/// Send a control request to the app; the promise resolves with its `result` or rejects with its
/// `error`.
#[wasm_bindgen]
pub fn request(method: String, params: JsValue) -> js_sys::Promise {
    let params = from_js(&params);
    let command = params.get("command").and_then(Value::as_str).or_else(|| params.get("id").and_then(Value::as_str));
    if method == "engine.execute"
        && let Some(command @ ("file.save" | "file.saveAs" | "file.incrementAndSave")) = command
    {
        let command = command.to_owned();
        let save_params = params.get("params").filter(|p| !p.is_null()).cloned().unwrap_or_else(|| json!({}));
        return js_sys::Promise::new(&mut |resolve, reject| {
            let command = command.clone();
            let save_params = save_params.clone();
            crate::post(move |app| {
                let failed_to_start = reject.clone();
                let reply = move |result: Result<Value, String>| match result {
                    Ok(value) => {
                        let _ = resolve.call1(&JsValue::NULL, &to_js(&value));
                    }
                    Err(error) => {
                        let _ = reject.call1(&JsValue::NULL, &JsValue::from_str(&error));
                    }
                };
                let result = (|| {
                    let spec = effectcraft_engine::find_command(&command).ok_or("Unknown project save command")?;
                    effectcraft_engine::cmd::check_params(spec, &save_params).map_err(|e| e.to_string())?;
                    app.session.check_gate(&command, &save_params)?;
                    crate::project_save::submit(app, &command, save_params.get("path").and_then(Value::as_str), reply)
                })();
                if let Err(error) = result {
                    let _ = failed_to_start.call1(&JsValue::NULL, &JsValue::from_str(&error));
                }
            });
        });
    }
    js_sys::Promise::new(&mut |resolve, reject| {
        let (req, rx) = ControlRequest::new(method.clone(), params.clone());
        let sent = TX.with(|t| t.borrow().as_ref().is_some_and(|tx| tx.send(req).is_ok()));
        if !sent {
            let _ = reject.call1(&JsValue::NULL, &JsValue::from_str("Aha Parallax is not running yet"));
            return;
        }
        PENDING.with(|p| p.borrow_mut().push((rx, resolve, reject)));
        crate::repaint();
    })
}

/// Files in the in-memory file table: `[{path, size}]` (picked, dropped, saved and rendered files).
#[wasm_bindgen]
pub fn files() -> JsValue {
    to_js(&Value::Array(crate::files::list().into_iter().map(|(path, size)| json!({"path": path, "size": size})).collect()))
}

/// A file's bytes from the table (e.g. a render), or `undefined`.
#[wasm_bindgen(js_name = readFile)]
pub fn read_file(path: String) -> JsValue {
    crate::files::get(&path).map(|d| js_sys::Uint8Array::from(&d[..]).into()).unwrap_or(JsValue::UNDEFINED)
}

/// The unsaved-work prompt owns this reply. If it drops the request, settle the page promise
/// without opening or persisting anything.
struct IntakeReply(Option<js_sys::Function>);

impl Drop for IntakeReply {
    fn drop(&mut self) {
        if let Some(reject) = self.0.take() {
            let _ = reject.call1(&JsValue::NULL, &JsValue::from_str("Open cancelled."));
        }
    }
}

/// Open a project or import media using the same path as a file selected in the editor.
/// Resolves with the actual table path, including any collision suffix.
#[wasm_bindgen(js_name = addFile)]
pub fn add_file(name: String, read: js_sys::Function) -> js_sys::Promise {
    use wasm_bindgen::JsCast as _;

    let name = crate::files::path_for(&name).trim_start_matches('/').to_owned();
    js_sys::Promise::new(&mut |resolve, reject| {
        let name = name.clone();
        let read = read.clone();
        let mut settled = IntakeReply(Some(reject));
        // Enqueue before starting the read, so a replacement requested in the same JS turn
        // cannot become the target of these bytes.
        crate::post(move |app| {
            let epoch = app.session.script_ui.project_epoch;
            wasm_bindgen_futures::spawn_local(async move {
                let result = async {
                    let pending = read.call0(&JsValue::NULL)?;
                    let result = wasm_bindgen_futures::JsFuture::from(js_sys::Promise::resolve(&pending)).await?;
                    let bytes = result.dyn_into::<js_sys::Uint8Array>()?.to_vec().into();
                    Ok(vec![(name, bytes)])
                }
                .await
                .map_err(crate::persist::js_err);
                crate::app::post_after_tick(move |app| {
                    crate::app::ingest(app, epoch, result, move |result| {
                        let reject = settled.0.take();
                        match result {
                            Ok(path) => {
                                let _ = resolve.call1(&JsValue::NULL, &JsValue::from_str(&path));
                            }
                            Err(error) => {
                                if let Some(reject) = reject {
                                    let _ = reject.call1(&JsValue::NULL, &JsValue::from_str(&error));
                                }
                            }
                        }
                    });
                });
            });
        });
    })
}

/// Backend and build facts.
#[wasm_bindgen]
pub fn info() -> JsValue {
    let mut v = INFO.with(|i| i.borrow().clone());
    if !v.is_object() {
        v = json!({});
    }
    v["version"] = json!(env!("CARGO_PKG_VERSION"));
    v["threads"] = json!(false);
    v["workers"] = from_js(&crate::worker::stats());
    v["audio"] = from_js(&crate::audio::state());
    if let Some(e) = crate::persist::last_error() {
        v["storage"]["error"] = json!(e);
    }
    to_js(&v)
}

/// Save the project to browser storage without downloading it: `path` (default: its current
/// path, or `/<project name>.ecproj`). Resolves with `{path, bytes}`; a memory-only tab
/// must use a download, and this call rejects without changing the project.
#[wasm_bindgen(js_name = saveToBrowser)]
pub fn save_to_browser(path: Option<String>) -> js_sys::Promise {
    js_sys::Promise::new(&mut |resolve, reject| {
        let path = path.clone();
        crate::post(move |app| {
            if app.hooks.browser_project_save_pending || crate::project_save::scripts_writing() {
                let _ = reject.call1(&JsValue::NULL, &JsValue::from_str(effectcraft_ui_egui::panels::unsaved::SAVE_IN_PROGRESS));
                return;
            }
            if !crate::persist::durable() {
                let _ = reject.call1(&JsValue::NULL, &JsValue::from_str("This tab can't save to browser storage. Download the project instead."));
                return;
            }
            let p = path.or_else(|| app.session.path.clone()).unwrap_or_else(|| format!("/{}.ecproj", app.session.project_name()));
            let p = if p.starts_with('/') { p } else { format!("/{p}") };
            let session = &app.session;
            if session.script_ui.render_host.is_some() && !effectcraft_engine::scriptui::allowed_during_render("file.saveAs") {
                let _ = reject.call1(&JsValue::NULL, &JsValue::from_str(effectcraft_engine::scriptui::RENDER_WAIT_MESSAGE));
                return;
            }
            if let Err(error) = crate::project_save::rules(&p) {
                let _ = reject.call1(&JsValue::NULL, &JsValue::from_str(&error));
                return;
            }
            let choice = crate::project_save::begin_destination();
            let original = (session.path.as_deref() == Some(p.as_str())).then(|| crate::files::STORE.project_name(&p)).flatten();
            let delivered: std::sync::Arc<[u8]> = match session.browser_project_text(&p) {
                Ok(text) => text.into_bytes().into(),
                Err(error) => {
                    let _ = reject.call1(&JsValue::NULL, &JsValue::from_str(&error.to_string()));
                    return;
                }
            };
            let epoch = session.script_ui.project_epoch;
            let revision = session.revision;
            let project = std::sync::Arc::clone(&session.project);
            // Keep both the leave and replacement guards armed until storage commits the bytes.
            app.hooks.browser_storage_save_pending = true;
            app.hooks.browser_project_save_pending = true;
            crate::app::hold_for_project_save();
            crate::files::put(&p, delivered.clone());
            if let Some(original) = original {
                crate::files::STORE.remember_project_name(&p, &original, &delivered);
            }
            let receipt = crate::persist::flushed();
            wasm_bindgen_futures::spawn_local(async move {
                let written = wasm_bindgen_futures::JsFuture::from(receipt).await;
                crate::post(move |app| {
                    app.hooks.browser_storage_save_pending = false;
                    if let Err(error) = written {
                        let _ = reject.call1(&JsValue::NULL, &JsValue::from_str(&crate::persist::js_err(error)));
                        return;
                    }
                    if app.session.script_ui.project_epoch != epoch
                        || !crate::files::get(&p).is_some_and(|current| std::sync::Arc::ptr_eq(&current, &delivered))
                    {
                        let _ = reject.call1(&JsValue::NULL, &JsValue::from_str("The project or its browser file changed during the write."));
                        return;
                    }
                    let bytes = delivered.len();
                    if !crate::project_save::current_destination(choice) {
                        let message = effectcraft_ui_egui::i18n::tr_args("{} was written and holds an earlier version.", &[&p]);
                        app.ui.status = message.clone();
                        app.session.toast(message);
                        let _ = resolve.call1(&JsValue::NULL, &to_js(&json!({"path": p, "bytes": bytes, "earlierVersion": true})));
                        return;
                    }
                    app.session.browser_file_written(p.clone(), revision, project);
                    let earlier = app.session.is_dirty();
                    app.session.toast(if earlier {
                        "The file contains an earlier version; newer changes aren't saved yet.".to_owned()
                    } else {
                        format!("Saved {p}")
                    });
                    let _ = resolve.call1(&JsValue::NULL, &to_js(&json!({"path": p, "bytes": bytes, "earlierVersion": earlier})));
                });
            });
        });
    })
}

/// What browser storage holds: `{backend, usage, quota, persisted, files: [{path, size,
/// modified}], config: [name]}` (render outputs, which are not stored, are left out).
#[wasm_bindgen(js_name = listStored)]
pub async fn list_stored() -> JsValue {
    let est = wasm_bindgen_futures::JsFuture::from(crate::persist::store_estimate()).await.map(|v| from_js(&v)).unwrap_or(json!({}));
    let files: Vec<Value> = crate::files::STORE
        .files()
        .into_iter()
        .filter(|f| f.3)
        .map(|(path, size, modified, _)| json!({"path": path, "size": size, "modified": modified}))
        .collect();
    let config: Vec<Value> =
        crate::files::STORE.lock().list(crate::store::CONFIG).into_iter().map(|(k, ..)| json!(k.trim_start_matches(crate::store::CONFIG))).collect();
    let mut v = est;
    v["files"] = json!(files);
    v["config"] = json!(config);
    v["pending"] = json!(crate::files::STORE.lock().has_pending());
    to_js(&v)
}

/// Remove a stored file (media, project, auto-save). Resolves with whether it existed.
#[wasm_bindgen(js_name = removeStored)]
pub fn remove_stored(path: String) -> bool {
    crate::files::STORE.remove_file(&path)
}

/// Resolves once every change is written to browser storage; rejects when a write failed (it is
/// tried again).
#[wasm_bindgen]
pub fn flush() -> js_sys::Promise {
    crate::persist::flushed()
}

/// Force a current recovery snapshot before the graphics-loss screen permits a reload without
/// the browser's leave warning. A normal flush only drains writes already queued.
#[wasm_bindgen(js_name = prepareReload)]
pub fn prepare_reload() -> js_sys::Promise {
    js_sys::Promise::new(&mut |resolve, reject| crate::app::post_after_tick(move |app| backup_for_reload(app, resolve, reject)))
}

fn reload_blocked(app: &effectcraft_ui_egui::EffectcraftApp) -> Option<String> {
    if crate::files::STORE.has_unconfirmed_script_files() {
        crate::app::hold_for_project_save();
        let names = crate::files::STORE.unconfirmed_script_paths().join(", ");
        return Some(effectcraft_ui_egui::i18n::tr_args("These script saves are only in this tab: {}. Keep copies before reloading.", &[&names]));
    }
    (!crate::persist::durable() || app.hooks.browser_project_save_pending).then(|| "The project cannot be backed up right now.".into())
}

fn backup_for_reload(app: &effectcraft_ui_egui::EffectcraftApp, resolve: js_sys::Function, reject: js_sys::Function) {
    if let Some(reason) = reload_blocked(app) {
        let _ = reject.call1(&JsValue::NULL, &JsValue::from_str(&reason));
        return;
    }
    let key = |s: &effectcraft_engine::Session| (s.script_ui.project_epoch, s.revision, s.path.clone(), s.is_dirty());
    let backing_up = key(&app.session);
    crate::persist::snapshot(&app.session, app.now(), 0.0);
    let flushed = crate::persist::flushed();
    wasm_bindgen_futures::spawn_local(async move {
        if let Err(error) = wasm_bindgen_futures::JsFuture::from(flushed).await {
            let _ = reject.call1(&JsValue::NULL, &error);
            return;
        }
        crate::app::post_after_tick(move |app| {
            if let Some(reason) = reload_blocked(app) {
                let _ = reject.call1(&JsValue::NULL, &JsValue::from_str(&reason));
            } else if backing_up != key(&app.session) {
                backup_for_reload(app, resolve, reject);
            } else {
                let _ = resolve.call0(&JsValue::NULL);
            }
        });
    });
}

/// Settle the promises whose replies arrived (called every frame).
pub(crate) fn poll_replies() {
    PENDING.with(|p| {
        p.borrow_mut().retain(|(rx, resolve, reject)| match rx.try_recv() {
            Ok(v) => {
                if v["ok"].as_bool() == Some(true) {
                    let _ = resolve.call1(&JsValue::NULL, &to_js(&v["result"]));
                } else {
                    let msg = v["error"].as_str().map(str::to_string).unwrap_or_else(|| v.to_string());
                    let _ = reject.call1(&JsValue::NULL, &JsValue::from_str(&msg));
                }
                false
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => true,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                let _ = reject.call1(&JsValue::NULL, &JsValue::from_str("request dropped"));
                false
            }
        });
    });
}
