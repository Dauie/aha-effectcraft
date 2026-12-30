//! The menu picker owns its one-shot consent and only reads an accepted handle after that decision.
use std::cell::Cell;

use effectcraft_ui_egui::{
    Dialog, EffectcraftApp,
    panels::unsaved::{OpenVersion, open_after_consent},
};

use crate::browser_write_queue::{self, OpenFile};
use crate::{app, files, project_save};

const CHANGED: &str = "The project changed while opening the file. Open it again when you're ready.";
const REPICK: &str = "Open the file again to read the version just saved.";

thread_local! {
    static CONTINUE_OPEN: Cell<Option<(OpenVersion, Option<Dialog>)>> = const { Cell::new(None) };
}

pub(crate) fn begin(app: &mut EffectcraftApp, consent: Option<OpenVersion>, after_save: bool) {
    if after_save {
        // A storage/picker write can outlast the original Save click. Never try this Open's
        // picker from the receipt; wait for a fresh click tied to this one decision.
        CONTINUE_OPEN.with(|held| held.set(Some((OpenVersion::of(app), app.dialog))));
        crate::repaint();
    } else {
        CONTINUE_OPEN.with(|held| held.set(None));
        pick(app, consent);
    }
}

pub(crate) fn show_continue(app: &mut EffectcraftApp, ctx: &egui::Context) {
    let Some((version, dialog)) = CONTINUE_OPEN.with(Cell::get) else { return };
    if dialog != app.dialog || !still_current(app, version) {
        CONTINUE_OPEN.with(|held| held.set(None));
        app.ui.status = CHANGED.into();
        return;
    }
    if let Some(proceed) = project_save::continue_dialog(app, ctx, true) {
        CONTINUE_OPEN.with(|held| held.set(None));
        if proceed {
            pick(app, Some(version));
        } else {
            app.ui.status = "Open cancelled.".into();
        }
    }
}

fn pick(app: &mut EffectcraftApp, consent: Option<OpenVersion>) {
    let from = OpenVersion::of(app);
    match browser_write_queue::pick_open("Aha Parallax projects", project_save::OPEN_EXTS) {
        Ok(Some(pending)) => wasm_bindgen_futures::spawn_local(async move {
            match pending.await {
                Ok(Some(file)) => app::post(move |app| accept(app, from, consent, move |app, _| read_handle(app, file))),
                Ok(None) => {}
                Err(error) => app::post(move |app| app.ui.status = error.to_string()),
            }
        }),
        Ok(None) => {
            let accept_types = project_save::OPEN_EXTS.iter().map(|ext| format!(".{ext}")).collect::<Vec<_>>().join(",");
            if let Err(error) = files::choose(&accept_types, false, move |selected| {
                let Some(file) = selected.into_iter().next() else { return };
                app::post(move |app| accept(app, from, consent, move |app, saved| read_snapshot(app, file, saved)));
            }) {
                app.ui.status = format!("Couldn't open the file picker: {error:?}");
            }
        }
        Err(error) => app.ui.status = error,
    }
}

fn accept(app: &mut EffectcraftApp, from: OpenVersion, consent: Option<OpenVersion>, open: impl FnOnce(&mut EffectcraftApp, bool) + 'static) {
    if from.epoch != OpenVersion::of(app).epoch {
        app.ui.status = CHANGED.into();
        return;
    }
    open_after_consent(app, consent, open);
}

fn may_have_been_replaced(app: &EffectcraftApp, name: &str) -> bool {
    app.hooks.browser_project_save_name.as_ref().is_some_and(|(epoch, written)| *epoch == OpenVersion::of(app).epoch && written.eq_ignore_ascii_case(name))
}

/// Input and drop File objects cannot be refreshed. In the ambiguous same-name case, keep the
/// confirmed project open and require another selection rather than replay stale bytes as clean.
pub(crate) fn reject_stale_snapshot(app: &mut EffectcraftApp, name: &str, saved: bool) -> Result<(), String> {
    if saved && may_have_been_replaced(app, name) { Err(REPICK.into()) } else { Ok(()) }
}

fn still_current(app: &EffectcraftApp, version: OpenVersion) -> bool {
    version == OpenVersion::of(app) && !app.hooks.browser_project_save_pending
}

fn read_snapshot(app: &mut EffectcraftApp, file: web_sys::File, saved: bool) {
    if let Err(error) = reject_stale_snapshot(app, &file.name(), saved) {
        app.ui.status = error;
        return;
    }
    let version = OpenVersion::of(app);
    files::read_picked(vec![file], move |read| {
        app::post_after_tick(move |app| {
            if !still_current(app, version) {
                app.ui.status = CHANGED.into();
                return;
            }
            let result = read.and_then(|mut selected| selected.pop().ok_or_else(|| "No project was selected.".into())).and_then(|(name, bytes)| {
                project_save::rules(&name)?.check(&name, bytes.len() as u64).map_err(|e| e.to_string())?;
                app::open_project_bytes(app, &name, &bytes, vec![]).map(|_| ())
            });
            if let Err(error) = result {
                app.ui.status = error;
            }
        })
    });
}

fn read_handle(app: &mut EffectcraftApp, file: OpenFile) {
    let version = OpenVersion::of(app);
    let rules = match project_save::rules(file.name()) {
        Ok(rules) => rules,
        Err(error) => {
            app.ui.status = error;
            return;
        }
    };
    wasm_bindgen_futures::spawn_local(async move {
        let read = browser_write_queue::read_open(file, rules.max_bytes).await;
        app::post_after_tick(move |app| {
            if !still_current(app, version) {
                app.ui.status = CHANGED.into();
                return;
            }
            let result = read.map_err(|error| error.to_string()).and_then(|mut read| {
                let name = read.file.name().to_owned();
                rules.check(&name, read.bytes.len() as u64).map_err(|e| e.to_string())?;
                let bytes = std::mem::take(&mut read.bytes).into();
                app::open_project_bytes(app, &name, &bytes, vec![])?;
                let epoch = OpenVersion::of(app).epoch;
                browser_write_queue::remember_open(version.epoch, epoch, read);
                Ok(())
            });
            if let Err(error) = result {
                app.ui.status = error;
            }
        });
    });
}
