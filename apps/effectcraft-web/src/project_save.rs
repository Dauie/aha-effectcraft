//! Project-specific adapter for the reviewed browser write queue. A download handoff is not a saved baseline.
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use effectcraft_ui_egui::EffectcraftApp;
use serde_json::{Value, json};

use crate::browser_write_queue::{self, Destination, DownloadBaseline, Intent, Outcome, PendingRequests, PreparedWrite, ProjectRules, Request, SaveMode};

const UNCONFIRMED: &str = "The download has started. Aha Parallax can't check whether it was kept.";
const EARLIER: &str = "The file contains an earlier version; newer changes aren't saved yet.";
const UNWRITTEN: &str = "The file was not saved. The file you picked may now be empty.";
const CANCELLED: &str = "Save cancelled.";

struct Reply(Option<Box<dyn FnOnce(Result<Value, String>)>>);

impl Drop for Reply {
    fn drop(&mut self) {
        if let Some(callback) = self.0.take() {
            crate::post(move |_| callback(Err(CANCELLED.into())));
        }
    }
}

type After = Box<dyn FnOnce(&mut EffectcraftApp)>;

struct Save {
    epoch: u64,
    command: String,
    requested: Option<String>,
    deferred: bool,
    replies: RefCell<Vec<Reply>>,
}

impl Save {
    fn plain(&self) -> bool {
        self.command == "file.save" && self.requested.is_none()
    }

    fn reply(self, result: Result<Value, String>) {
        for mut reply in self.replies.into_inner() {
            if let Some(callback) = reply.0.take() {
                callback(result.clone());
            }
        }
    }
}

struct Snapshot {
    save: Save,
    revision: u64,
    project: Arc<effectcraft_engine::project::Project>,
    name: String,
    mirror: Option<(String, u64)>,
    intent: Intent,
    bytes: Rc<Vec<u8>>,
    rules: ProjectRules,
}

#[derive(Default)]
struct State {
    queue: PendingRequests<Save>,
    writing: bool,
    continue_with: Option<(Snapshot, Option<effectcraft_ui_egui::Dialog>)>,
    after: Option<(u64, u64, After)>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

pub(crate) const OPEN_EXTS: &[&str] = &["ecproj", "ecprojx"];

/// Save must encode the variant that matches its offered suffix (JSON or XML).
/// The two project formats accepted in Open do not impose an encoded byte limit.
pub(crate) fn rules(name: &str) -> Result<ProjectRules, String> {
    let ext = std::path::Path::new(name).extension().and_then(|s| s.to_str()).unwrap_or_default();
    let suffix =
        OPEN_EXTS.iter().copied().find(|suffix| ext.eq_ignore_ascii_case(suffix)).ok_or("Aha Parallax project files must end in .ecproj or .ecprojx.")?;
    Ok(ProjectRules { suffix, max_bytes: None })
}

pub fn start(app: &mut EffectcraftApp, command: &str, requested: Option<&str>) -> Result<(), String> {
    submit(app, command, requested, |_| {})
}

pub fn submit(app: &mut EffectcraftApp, command: &str, requested: Option<&str>, reply: impl FnOnce(Result<Value, String>) + 'static) -> Result<(), String> {
    if app.session.script_ui.render_host.is_some() && !effectcraft_engine::scriptui::allowed_during_render(command) {
        return Err(effectcraft_engine::scriptui::RENDER_WAIT_MESSAGE.into());
    }
    let save = Save {
        epoch: app.session.script_ui.project_epoch,
        command: command.to_owned(),
        requested: requested.map(str::to_owned),
        deferred: app.hooks.browser_project_save_pending,
        replies: RefCell::new(vec![Reply(Some(Box::new(reply)))]),
    };
    STATE.with_borrow_mut(|s| {
        // Merge only the waiting tail, carrying every API reply along with it.
        s.queue.push_or_merge(save, |last, next| {
            if !last.plain() || !next.plain() || last.epoch != next.epoch {
                return false;
            }
            last.replies.get_mut().extend(next.replies.take());
            true
        });
    });
    refresh(app);
    drive(app);
    Ok(())
}

fn refresh(app: &mut EffectcraftApp) {
    app.hooks.browser_project_save_pending = app.session.browser_script_save.is_some()
        || app.hooks.browser_storage_save_pending
        || STATE.with_borrow(|s| s.writing || s.continue_with.is_some() || !s.queue.is_empty());
    if app.hooks.browser_project_save_pending {
        crate::app::hold_for_project_save();
    }
}

fn drive(app: &mut EffectcraftApp) {
    let pending = STATE.with_borrow_mut(|s| {
        s.queue.next(s.writing || s.continue_with.is_some() || app.hooks.browser_storage_save_pending || app.session.browser_script_save.is_some())
    });
    let Some(save) = pending else { return };
    let after_prompt = app.hooks.after_browser_project_save.is_some();
    match prepare(app, save) {
        Ok((snapshot, permission)) => send(app, snapshot, permission),
        Err((save, message)) => {
            if after_prompt {
                app.hooks.after_browser_project_save = None;
            }
            app.ui.status = message.clone();
            save.reply(Err(message));
            refresh(app);
            crate::repaint();
        }
    }
}

fn prepare(app: &EffectcraftApp, save: Save) -> Result<(Snapshot, Option<PreparedWrite>), (Save, String)> {
    let session = &app.session;
    let prepared = (|| {
        if session.script_ui.project_epoch != save.epoch {
            return Err("The project changed before saving.".to_owned());
        }
        let retained = app.hooks.browser_project_save_name.as_ref().filter(|(project, _)| *project == save.epoch);
        let name = if save.plain()
            && let Some((_, name)) = retained
        {
            name.clone()
        } else {
            let suggestion = match save.command.as_str() {
                "file.incrementAndSave" => {
                    let current = session.path.as_deref().ok_or("Save the project first.")?;
                    effectcraft_engine::autosave::increment_path(current, |path| crate::files::get(path).is_some())
                }
                "file.save" => {
                    save.requested.as_deref().or(session.path.as_deref()).map(str::to_owned).unwrap_or_else(|| format!("{}.ecproj", session.project_name()))
                }
                _ => save.requested.clone().or_else(|| retained.map(|(_, name)| name.clone())).unwrap_or_else(|| format!("{}.ecproj", session.project_name())),
            };
            crate::files::path_for(&suggestion).trim_start_matches('/').to_owned()
        };
        let reuse = save.plain() && retained.is_some();
        let intent = Intent::Save {
            document: save.epoch,
            mode: if reuse { SaveMode::Save } else { SaveMode::SaveAs },
            download_baseline: DownloadBaseline::KeepLastFile,
        };
        let rules = rules(&name)?;
        // Permission must be requested from the original gesture, before the encoder runs.
        let permission = browser_write_queue::prepare_write(intent, &name);
        let bytes = session.browser_project_text(&name).map_err(|e| e.to_string())?.into_bytes();
        rules.check(&name, bytes.len() as u64).map_err(|e| e.to_string())?;
        Ok((name, reuse, intent, rules, bytes, permission))
    })();
    match prepared {
        Ok((name, reuse, intent, rules, bytes, permission)) => Ok((
            Snapshot {
                save,
                revision: session.revision,
                project: Arc::clone(&session.project),
                name,
                mirror: if reuse { app.hooks.browser_project_save_mirror.clone() } else { None },
                intent,
                bytes: Rc::new(bytes),
                rules,
            },
            permission,
        )),
        Err(error) => Err((save, error)),
    }
}

fn send(app: &mut EffectcraftApp, mut snapshot: Snapshot, prepared: Option<PreparedWrite>) {
    // Even an identically named ticket from a new picker may be a different physical file.
    if prepared.is_none() {
        snapshot.mirror = None;
    }
    STATE.with_borrow_mut(|s| s.writing = true);
    refresh(app);
    browser_write_queue::submit(
        Request {
            intent: snapshot.intent,
            destination: Destination::Pick,
            name: snapshot.name.clone(),
            kind: "Aha Parallax project".into(),
            bytes: Rc::clone(&snapshot.bytes),
            rules: Some(snapshot.rules),
            prepared,
            deferred: snapshot.save.deferred,
            ticket: snapshot,
        },
        |name, bytes| crate::files::download(name, bytes).map_err(|error| format!("{error:?}")),
        move |snapshot, outcome| crate::post(move |app| settle(app, snapshot, outcome)),
    );
}

fn cancel(app: &mut EffectcraftApp, snapshot: Snapshot, picker: bool) {
    if picker {
        // Cancel any waiting repeat Save for this project, but not different intents.
        // The dropped requests' reply guards reject their promises.
        STATE.with_borrow_mut(|s| s.queue.retain(|other| !(other.plain() && other.epoch == snapshot.save.epoch)));
    }
    app.hooks.after_browser_project_save = None;
    app.ui.status = CANCELLED.into();
    snapshot.save.reply(Err(CANCELLED.into()));
    refresh(app);
    crate::repaint();
}

fn settle(app: &mut EffectcraftApp, snapshot: Snapshot, outcome: Outcome) {
    STATE.with_borrow_mut(|s| s.writing = false);
    if matches!(outcome, Outcome::NeedsGesture) {
        STATE.with_borrow_mut(|s| s.continue_with = Some((snapshot, app.dialog)));
        refresh(app);
        return;
    }
    if matches!(outcome, Outcome::PickerCancelled | Outcome::Cancelled) {
        cancel(app, snapshot, matches!(outcome, Outcome::PickerCancelled));
        return;
    }
    let after = app.hooks.after_browser_project_save.take();
    let epoch = app.session.script_ui.project_epoch;
    let current = epoch == snapshot.save.epoch;
    let result = match outcome {
        Outcome::File { name, suggested_name, displaced } => {
            if !current {
                if displaced == Some(epoch) {
                    forget_file(app);
                }
                Ok(json!({"name": name, "bytes": snapshot.bytes.len(), "earlierVersion": true}))
            } else {
                let suggested = crate::files::path_for(&name);
                let own = snapshot.mirror.as_ref().map(|(path, version)| (path.as_str(), *version));
                let (path, mirror_version) = crate::files::STORE.put_project_copy(&suggested, own, Arc::from(snapshot.bytes.as_slice()));
                app.session.browser_file_written(path.clone(), snapshot.revision, snapshot.project);
                app.hooks.browser_project_save_name = Some((epoch, suggested_name.unwrap_or_else(|| name.clone())));
                app.hooks.browser_project_save_mirror = Some((path.clone(), mirror_version));
                let earlier = app.session.is_dirty();
                if earlier {
                    app.session.toast(EARLIER);
                } else {
                    app.session.toast(format!("Saved {name}"));
                    if let Some(after) = after {
                        STATE.with_borrow_mut(|s| s.after = Some((epoch, snapshot.revision, after)));
                    }
                }
                crate::storage::request_after_edit();
                Ok(json!({"path": path, "name": name, "bytes": snapshot.bytes.len(), "earlierVersion": earlier}))
            }
        }
        Outcome::Downloaded(name) => {
            app.session.toast(UNCONFIRMED);
            Ok(json!({"downloaded": name}))
        }
        Outcome::PickerUnwritten { affected } => {
            if current || affected.contains(&epoch) {
                forget_file(app);
            }
            Err(UNWRITTEN.into())
        }
        Outcome::Failed(error) => Err(format!("Couldn't save: {error}")),
        Outcome::Cancelled | Outcome::PickerCancelled | Outcome::NeedsGesture => Err(CANCELLED.into()),
    };
    if let Err(error) = &result {
        app.ui.status = error.clone();
        app.session.toast(error.clone());
    }
    snapshot.save.reply(result);
    refresh(app);
}

fn forget_file(app: &mut EffectcraftApp) {
    app.hooks.browser_project_save_name = None;
    app.hooks.browser_project_save_mirror = None;
    app.session.mark_unsaved();
}

pub(crate) fn poll(app: &mut EffectcraftApp, ctx: &egui::Context) {
    effectcraft_ui_egui::panels::unsaved::dismiss_replaced_question(app);
    cancel_replaced_continue(app);
    drive_script_save(app);
    refresh(app);
    drive(app);
    if !app.hooks.browser_project_save_pending {
        let epoch = app.session.script_ui.project_epoch;
        if let Some((saved, revision, after)) = STATE.with_borrow_mut(|s| s.after.take())
            && saved == epoch
            && revision == app.session.revision
            && !app.session.is_dirty()
        {
            after(app);
        }
        if app.hooks.browser_close_after_save.take() == Some(epoch)
            && app.session.script_ui.project_epoch == epoch
            && let Err(error) = effectcraft_ui_egui::menus::invoke(app, ctx, "file.closeProject", json!({}))
        {
            app.ui.status = error;
        }
    }
}

/// The legacy script engine cannot await a browser transaction. Keep its Save and any
/// following replacement together until the exact browser-storage copy is confirmed.
fn drive_script_save(app: &mut EffectcraftApp) {
    if app.hooks.browser_storage_save_pending || STATE.with_borrow(|s| s.writing || s.continue_with.is_some()) {
        return;
    }
    let Some(save) = &mut app.session.browser_script_save else { return };
    let Some(bytes) = save.bytes.take() else { return };
    if save.epoch != app.session.script_ui.project_epoch {
        script_save_failed(app, "The project changed before the script save.".into());
        return;
    }
    let name = crate::files::path_for(&save.name);
    let download_name = name.trim_start_matches('/').to_owned();
    if !crate::persist::durable() {
        // Keep the download in a memory-only tab, but never treat it as a receipt or
        // carry out the script's pending New or Close.
        match crate::files::download(&download_name, &bytes) {
            Ok(()) => {
                app.session.browser_script_save = None;
                app.session.mark_unsaved();
                app.ui.status = UNCONFIRMED.into();
                app.session.toast(UNCONFIRMED);
            }
            Err(error) => script_save_failed(app, crate::persist::js_err(error)),
        }
        return;
    }
    let owned = app
        .hooks
        .browser_project_save_mirror
        .as_ref()
        .filter(|(path, _)| app.session.path.as_ref() == Some(path) && path == &name)
        .map(|(path, version)| (path.as_str(), *version));
    let bytes: Arc<[u8]> = bytes.into();
    let (path, version) = crate::files::STORE.put_project_copy(&name, owned, bytes.clone());
    let receipt = crate::persist::flushed();
    wasm_bindgen_futures::spawn_local(async move {
        let result = wasm_bindgen_futures::JsFuture::from(receipt).await.map_err(crate::persist::js_err);
        crate::post(move |app| {
            let Some(save) = app.session.browser_script_save.take() else { return };
            if let Err(error) = result {
                script_save_failed(app, error);
                return;
            }
            if save.epoch != app.session.script_ui.project_epoch || !crate::files::get(&path).is_some_and(|data| Arc::ptr_eq(&data, &bytes)) {
                script_save_failed(app, "The project or its browser file changed during the script save.".into());
                return;
            }
            if let Err(error) = crate::files::download(&download_name, &bytes) {
                script_save_failed(app, format!("The browser storage copy was written, but the download could not start: {}", crate::persist::js_err(error)));
                return;
            }
            app.hooks.browser_project_save_name = None;
            app.hooks.browser_project_save_mirror = Some((path.clone(), version));
            app.session.browser_file_written(path, save.revision, save.project);
            crate::storage::request_after_edit();
            if app.session.revision != save.revision || app.session.is_dirty() {
                app.session.toast(EARLIER);
            } else if let Some(command) = save.after {
                if let Err(error) = app.session.execute_for_script(command, json!({})) {
                    app.ui.status = error.to_string();
                }
            } else {
                app.session.toast("Saved to Browser Storage. The download has started.");
            }
        });
    });
}

fn script_save_failed(app: &mut EffectcraftApp, error: String) {
    app.session.browser_script_save = None;
    let message = format!("Script save failed. The project is still open: {error}");
    app.ui.status = message.clone();
    app.session.events.push(effectcraft_engine::Event::Toast { message, error: true });
}

fn cancel_replaced_continue(app: &mut EffectcraftApp) {
    let replaced =
        STATE.with_borrow_mut(|s| if s.continue_with.as_ref().is_some_and(|(_, source)| *source != app.dialog) { s.continue_with.take() } else { None });
    if let Some((snapshot, _)) = replaced {
        cancel(app, snapshot, true);
    }
}

pub(crate) fn show_continue(app: &mut EffectcraftApp, ctx: &egui::Context) {
    cancel_replaced_continue(app);
    if !STATE.with_borrow(|s| s.continue_with.is_some()) {
        return;
    }
    if let Some(proceed) = continue_dialog(app, ctx, false)
        && let Some((mut snapshot, _)) = STATE.with_borrow_mut(|s| s.continue_with.take())
    {
        if proceed && snapshot.save.epoch == app.session.script_ui.project_epoch {
            snapshot.save.deferred = false;
            let permission = browser_write_queue::prepare_write(snapshot.intent, &snapshot.name);
            send(app, snapshot, permission);
        } else {
            cancel(app, snapshot, true);
        }
    }
}

/// Save and Open both need a new click after a deferred browser operation.
pub(crate) fn continue_dialog(app: &mut EffectcraftApp, ctx: &egui::Context, opening: bool) -> Option<bool> {
    let (title, message, yes, no) = if opening {
        ("Continue opening", "The browser needs a click to open the file picker.", "dialog.browserOpen.continue", "dialog.browserOpen.cancel")
    } else {
        ("Continue saving", "The browser needs a click to continue this save.", "dialog.browserSave.continue", "dialog.browserSave.cancel")
    };
    let response = egui::Modal::new(egui::Id::unique(title)).show(ctx, |ui| {
        ui.heading(title);
        ui.label(message);
        ui.horizontal(|ui| {
            let proceed = ui.button("Continue");
            app.auto.add(yes, proceed.rect, "Continue");
            let cancel = ui.button("Cancel");
            app.auto.add(no, cancel.rect, "Cancel");
            (proceed.clicked(), cancel.clicked())
        })
        .inner
    });
    let (proceed, cancel) = response.inner;
    (proceed || cancel || response.should_close()).then_some(proceed)
}
