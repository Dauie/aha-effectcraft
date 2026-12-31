//! Project-specific adapter for the reviewed browser write queue. A download handoff is not a saved baseline.
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;

use effectcraft_ui_egui::EffectcraftApp;
use serde_json::{Value, json};

use crate::browser_write_queue::{self, Destination, DownloadBaseline, Intent, Outcome, PendingRequests, PreparedWrite, ProjectRules, Request, SaveMode};

const UNCONFIRMED: &str = "The download has started. Aha Parallax can't check whether it was kept.";
const EARLIER: &str = "The file contains an earlier version; newer changes aren't saved yet.";
const UNWRITTEN: &str = "The file was not saved. The file you picked may now be empty.";
const CANCELLED: &str = "Save cancelled.";
const SCRIPT_WAITING_LIMIT: usize = 512 * 1024 * 1024;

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
    choice: u64,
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
    choice: u64,
    script_writes: BTreeMap<u64, ScriptWrite>,
    /// Only the newest save choice can set the baseline. Older writes need bytes, not projects.
    script_baseline: Option<(u64, Arc<effectcraft_engine::project::Project>)>,
}

struct ScriptWrite {
    path: String,
    choice: u64,
    epoch: u64,
    revision: u64,
    bytes: Arc<[u8]>,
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

pub(crate) fn begin_destination() -> u64 {
    STATE.with_borrow_mut(|state| {
        state.choice = state.choice.wrapping_add(1);
        state.script_baseline = None;
        state.choice
    })
}

pub(crate) fn current_destination(choice: u64) -> bool {
    STATE.with_borrow(|state| state.choice == choice)
}

pub(crate) fn scripts_writing() -> bool {
    STATE.with_borrow(|s| !s.script_writes.is_empty())
}

fn refresh(app: &mut EffectcraftApp) {
    app.hooks.browser_project_save_pending = app.hooks.browser_storage_save_pending
        || STATE.with_borrow(|s| s.writing || s.continue_with.is_some() || !s.queue.is_empty() || !s.script_writes.is_empty());
    if app.hooks.browser_project_save_pending {
        crate::app::hold_for_project_save();
    }
}

fn drive(app: &mut EffectcraftApp) {
    let pending = STATE
        .with_borrow_mut(|s| s.queue.next(s.writing || s.continue_with.is_some() || app.hooks.browser_storage_save_pending || !s.script_writes.is_empty()));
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
        let retained = app.hooks.browser_project_save_name.as_ref().filter(|(project, _)| {
            *project == save.epoch
                && app
                    .hooks
                    .browser_project_save_mirror
                    .as_ref()
                    .is_some_and(|(path, version)| session.path.as_ref() == Some(path) && session.browser_project_entry == Some(*version))
        });
        let original = session.path.as_deref().and_then(|path| crate::files::STORE.project_name(path));
        let name = if save.plain()
            && let Some(name) = retained.map(|(_, name)| name).or(original.as_ref())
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
                _ => save
                    .requested
                    .clone()
                    .or_else(|| retained.map(|(_, name)| name.clone()))
                    .or(original)
                    .unwrap_or_else(|| format!("{}.ecproj", session.project_name())),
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
        Ok((name, reuse, intent, rules, bytes, permission, begin_destination()))
    })();
    match prepared {
        Ok((name, reuse, intent, rules, bytes, permission, choice)) => Ok((
            Snapshot {
                save,
                choice,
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
    let same_project = epoch == snapshot.save.epoch;
    let latest_choice = current_destination(snapshot.choice);
    let current = same_project && latest_choice;
    let result = match outcome {
        Outcome::File { name, suggested_name, displaced } => {
            if !current {
                if latest_choice && !same_project && displaced == Some(epoch) {
                    forget_file(app);
                }
                let message = effectcraft_ui_egui::i18n::tr_args("{} was written and holds an earlier version.", &[&name]);
                app.ui.status = message.clone();
                app.session.toast(message);
                Ok(json!({"name": name, "bytes": snapshot.bytes.len(), "earlierVersion": true}))
            } else {
                let suggested = crate::files::path_for(&name);
                let own = snapshot.mirror.as_ref().map(|(path, version)| (path.as_str(), *version));
                let (path, mirror_version) = crate::files::STORE.put_project_copy(&suggested, own, Arc::from(snapshot.bytes.as_slice()));
                let original = suggested_name.unwrap_or_else(|| name.clone());
                crate::files::STORE.remember_project_name(&path, &name, &snapshot.bytes);
                app.session.browser_file_written(path.clone(), snapshot.revision, snapshot.project);
                app.hooks.browser_project_save_name = Some((epoch, original));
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
            if latest_choice && (same_project || affected.contains(&epoch)) {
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

/// Refuse a full queue before encoding unless this save would free its own waiting copy.
/// If it might fit, allow one temporary encoded copy; staging checks its exact length.
pub(crate) fn begin_script_save(destination: effectcraft_engine::BrowserScriptDestination<'_>) -> std::io::Result<()> {
    if crate::is_worker() {
        return Err(std::io::Error::other("This worker has no browser file table"));
    }
    rules(destination.asked).map_err(std::io::Error::other)?;
    crate::files::STORE.check_script_waiting(destination, SCRIPT_WAITING_LIMIT)
}

/// The script can only run past Save once its bytes are reachable from the app's file table.
pub(crate) fn stage_script(save: effectcraft_engine::BrowserScriptSave<'_>) -> std::io::Result<(String, u64)> {
    let effectcraft_engine::BrowserScriptSave { destination, revision, project, bytes } = save;
    let store = &crate::files::STORE;
    let asked = destination.asked;
    let epoch = destination.epoch;
    let size = bytes.len() as u64;
    rules(asked).and_then(|rules| rules.check(asked, size).map_err(|error| error.to_string())).map_err(std::io::Error::other)?;
    let basename = asked.rsplit('/').next().unwrap_or(asked);
    // Preserve the typed name when a script re-saves its exact collision copy.
    let own_path = destination.current.is_some_and(|(path, _)| crate::store::script_project_path(path) == asked);
    let original = (destination.stored || own_path).then(|| store.project_name(asked)).flatten();
    let staged = store.stage_script_project(destination, bytes.clone(), SCRIPT_WAITING_LIMIT)?;
    let choice = begin_destination();
    store.remember_project_name(&staged.path, original.as_deref().unwrap_or(basename), &bytes);
    STATE.with_borrow_mut(|state| {
        if let Some(replaced) = staged.replaced {
            state.script_writes.remove(&replaced);
        }
        state.script_writes.insert(staged.version, ScriptWrite { path: staged.path.clone(), choice, epoch, revision, bytes });
        state.script_baseline = Some((staged.version, project));
    });
    crate::app::hold_for_project_save();
    crate::storage::request_after_edit();
    Ok((staged.path, staged.version))
}

pub(crate) fn script_write_finished(version: u64, result: Result<(), String>, durable: bool) {
    crate::post(move |app| {
        use effectcraft_ui_egui::i18n::{tr, tr_args};

        let (write, baseline) = STATE.with_borrow_mut(|state| {
            let baseline = if state.script_baseline.as_ref().is_some_and(|(entry, _)| *entry == version) {
                state.script_baseline.take().map(|(_, project)| project)
            } else {
                None
            };
            (state.script_writes.remove(&version), baseline)
        });
        let Some(ScriptWrite { path, choice, epoch, revision, bytes }) = write else { return };
        let name = path.rsplit('/').next().unwrap_or(&path);
        if let Err(reason) = result {
            // This exact version is still worth offering even though the write was refused.
            // Starting the download does not confirm it or disarm the leave warning.
            let mut message = tr_args("Could not store this version of {} in Browser Storage: {}.", &[&name, &reason]);
            let download = match crate::files::download(name, &bytes) {
                Ok(()) => tr(UNCONFIRMED).to_owned(),
                Err(error) => tr_args("The download could not start: {}.", &[&crate::persist::js_err(error)]),
            };
            message.push(' ');
            message.push_str(&download);
            if crate::files::STORE.project_entry(&path) == Some((version, true)) {
                message.push(' ');
                message.push_str(tr("The copy remains in this tab."));
            }
            script_notice(app, message, true);
            return;
        }
        let mut earlier = false;
        let session = &mut app.session;
        if durable && session.path.as_ref() == Some(&path) && crate::files::STORE.project_entry(&path) == Some((version, false)) {
            let baseline = if session.browser_provisional_open == Some((version, session.revision)) {
                Some((session.revision, Arc::clone(&session.project)))
            } else if session.script_ui.project_epoch == epoch && session.browser_project_entry == Some(version) && current_destination(choice) {
                baseline.map(|project| (revision, project))
            } else {
                None
            };
            if let Some((revision, project)) = baseline {
                session.browser_file_written(path.clone(), revision, project);
                earlier = session.is_dirty();
                app.hooks.browser_project_save_name = None; // a script copy did not pick a physical file
                app.hooks.browser_project_save_mirror = Some((path.clone(), version));
            }
        }
        let download = crate::files::download(name, &bytes);
        let (message, error) = match (durable, download) {
            (true, Ok(())) => (tr_args("Saved {} to Browser Storage. The download has started.", &[&name]), false),
            (false, Ok(())) => (format!("{}: {}", name, tr(UNCONFIRMED)), false),
            (true, Err(error)) => {
                (tr_args("Saved {} to Browser Storage, but the download could not start: {}", &[&name, &crate::persist::js_err(error)]), true)
            }
            (false, Err(error)) => (tr_args("{} is only in this tab; the download could not start: {}", &[&name, &crate::persist::js_err(error)]), true),
        };
        let message = if earlier { format!("{message} {}", tr(EARLIER)) } else { message };
        script_notice(app, message, error);
    });
}

fn script_notice(app: &mut EffectcraftApp, message: String, error: bool) {
    app.ui.status = message.clone();
    app.session.events.push(effectcraft_engine::Event::Toast { message, error });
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
