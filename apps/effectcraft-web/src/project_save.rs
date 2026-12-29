//! Standalone project writes; handing the bytes to browser downloads is not a save.
use crate::browser_write_queue::{self, Destination, DownloadBaseline, Intent, Outcome, Request, SaveMode};
use effectcraft_ui_egui::EffectcraftApp;
use serde_json::{Value, json};
use std::sync::Arc;

pub fn start(app: &mut EffectcraftApp, command: &str, requested: Option<&str>) -> Result<(), String> {
    submit(app, command, requested, |_| {})
}

pub fn submit(app: &mut EffectcraftApp, command: &str, requested: Option<&str>, reply: impl FnOnce(Result<Value, String>) + 'static) -> Result<(), String> {
    if app.hooks.browser_project_save_pending {
        return Err(effectcraft_ui_egui::panels::unsaved::SAVE_IN_PROGRESS.into());
    }
    let session = &app.session;
    if session.script_ui.render_host.is_some() && !effectcraft_engine::scriptui::allowed_during_render(command) {
        return Err(effectcraft_engine::scriptui::RENDER_WAIT_MESSAGE.into());
    }
    let epoch = session.script_ui.project_epoch;
    let reusing = command == "file.save" && requested.is_none();
    let retained = app.hooks.browser_project_save_name.as_ref().filter(|(project, _)| *project == epoch);
    let mirror = if reusing && retained.is_some() { app.hooks.browser_project_save_mirror.clone() } else { None };
    let name = if reusing && let Some((_, name)) = retained {
        name.clone()
    } else {
        let suggestion = match command {
            "file.incrementAndSave" => {
                let current = session.path.as_deref().ok_or("Save the project first.")?;
                effectcraft_engine::autosave::increment_path(current, |path| crate::files::get(path).is_some())
            }
            "file.save" => requested.or(session.path.as_deref()).map(str::to_owned).unwrap_or_else(|| format!("{}.ecproj", session.project_name())),
            _ => requested.map(str::to_owned).unwrap_or_else(|| format!("{}.ecproj", session.project_name())),
        };
        crate::files::path_for(&suggestion).trim_start_matches('/').to_owned()
    };
    let bytes = session.browser_project_text(&name).map_err(|e| e.to_string())?.into_bytes();
    let snapshot = Arc::clone(&session.project);
    let revision = session.revision;
    let delivered: Arc<[u8]> = Arc::from(bytes.as_slice());
    let mode = if reusing { SaveMode::Save } else { SaveMode::SaveAs };
    app.hooks.browser_project_save_pending = true;
    crate::app::hold_for_project_save();
    browser_write_queue::submit(
        Request {
            ticket: epoch,
            intent: Intent::Save { document: epoch, mode, download_baseline: DownloadBaseline::KeepLastFile },
            destination: Destination::Pick,
            name,
            kind: "Aha Parallax project".into(),
            bytes,
        },
        |name, bytes| crate::files::download(name, bytes).map_err(|error| format!("{error:?}")),
        move |epoch, outcome| {
            crate::post(move |app| {
                app.hooks.browser_project_save_pending = false;
                let after = app.hooks.after_browser_project_save.take();
                let current = app.session.script_ui.project_epoch == epoch;
                match outcome {
                    Outcome::File { name, suggested_name, displaced } => {
                        if !current && displaced == Some(app.session.script_ui.project_epoch) {
                            app.hooks.browser_project_save_name = None;
                            app.hooks.browser_project_save_mirror = None;
                            app.session.mark_unsaved();
                        }
                        let bytes = delivered.len();
                        if !current {
                            reply(Ok(json!({"name": name, "bytes": bytes})));
                            return;
                        }
                        let suggested_path = crate::files::path_for(&name);
                        let own = mirror.as_ref().map(|(path, version)| (path.as_str(), *version));
                        let (path, mirror_version) = crate::files::STORE.put_project_copy(&suggested_path, own, delivered);
                        app.session.browser_file_written(path.clone(), revision, snapshot);
                        app.hooks.browser_project_save_name = Some((epoch, suggested_name.unwrap_or_else(|| name.clone())));
                        app.hooks.browser_project_save_mirror = Some((path.clone(), mirror_version));
                        app.session.toast(format!("Saved {name}"));
                        crate::storage::request_after_edit();
                        if !app.session.is_dirty()
                            && let Some(after) = after
                        {
                            after(app);
                        }
                        reply(Ok(json!({"path": path, "name": name, "bytes": bytes})));
                    }
                    Outcome::Downloaded(name) => {
                        if current {
                            app.session.toast(format!("Downloaded {name}"));
                        }
                        reply(Ok(json!({"downloaded": name})));
                    }
                    Outcome::Cancelled => {
                        if current {
                            app.ui.status = "Save cancelled.".into();
                        }
                        reply(Err("Save cancelled.".into()));
                    }
                    Outcome::Failed(error) => {
                        let message = format!("Couldn't save: {error:?}");
                        if current {
                            app.ui.status = message.clone();
                        }
                        reply(Err(message));
                    }
                }
            });
        },
    );
    Ok(())
}
