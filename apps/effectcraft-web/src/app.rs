//! The app: startup (storage, session restore, hooks), the eframe app and the page glue.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use effectcraft_engine::Session;

use crate::startup::Startup;
use crate::{api, audio, browse, config_file, diskcache, files, frames, persist, storage, worker};
use effectcraft_ui_egui::EffectcraftApp;
use serde_json::json;
use wasm_bindgen::prelude::*;

#[wasm_bindgen(module = "/js/host.js")]
extern "C" {
    #[wasm_bindgen(js_name = showDeviceLost)]
    fn show_device_lost(message: &str, kept: bool);
    #[wasm_bindgen(js_name = installCanvasShortcuts)]
    fn install_canvas_shortcuts(canvas: &web_sys::HtmlCanvasElement);
    #[wasm_bindgen(js_name = holdLeave)]
    fn hold_leave(unsaved: bool);
}

pub(crate) fn hold_for_project_save() {
    hold_leave(true);
}

/// Work for the UI thread with access to the app (posted by async tasks: picked files…).
type Action = Box<dyn FnOnce(&mut EffectcraftApp)>;

static WORKER: AtomicBool = AtomicBool::new(false);

/// Running inside a Web Worker (no page, no downloads).
pub fn is_worker() -> bool {
    WORKER.load(Ordering::Relaxed)
}

pub(crate) fn set_worker() {
    WORKER.store(true, Ordering::Relaxed);
}

/// `rel` resolved against the page's URL (`worker.js`, `audio-worklet.js`); `""` = the page's
/// folder.
pub fn page_url(rel: &str) -> String {
    let href = web_sys::window().and_then(|w| w.location().href().ok()).unwrap_or_default();
    web_sys::Url::new_with_base(if rel.is_empty() { "./" } else { rel }, &href).map(|u| u.href()).unwrap_or_else(|_| rel.to_string())
}

thread_local! {
    static ACTIONS: RefCell<Vec<Action>> = const { RefCell::new(Vec::new()) };
    static AFTER_TICK: RefCell<Vec<Action>> = const { RefCell::new(Vec::new()) };
    static CTX: RefCell<Option<egui::Context>> = const { RefCell::new(None) };
}

/// Run `f` on the UI thread at the next frame.
pub fn post(f: impl FnOnce(&mut EffectcraftApp) + 'static) {
    ACTIONS.with(|a| a.borrow_mut().push(Box::new(f)));
    repaint();
}

/// Run after queued input and commands have updated the project, even during a logic-only frame.
pub(crate) fn post_after_tick(f: impl FnOnce(&mut EffectcraftApp) + 'static) {
    AFTER_TICK.with(|a| a.borrow_mut().push(Box::new(f)));
    repaint();
}

/// Ask for a UI frame.
pub fn repaint() {
    CTX.with(|c| {
        if let Some(c) = c.borrow().as_ref() {
            c.request_repaint();
        }
    });
}

fn import_paths(app: &mut EffectcraftApp, media: Vec<String>) {
    if !media.is_empty() {
        match app.session.execute("file.import", json!({"paths": media})) {
            Ok(r) => {
                if let Some(errs) = r["errors"].as_array().filter(|e| !e.is_empty()) {
                    app.ui.status = errs.iter().filter_map(|e| e.as_str()).collect::<Vec<_>>().join("; ");
                }
            }
            Err(e) => app.ui.status = e.to_string(),
        }
    }
}

struct DropIntake<'a>(&'a mut EffectcraftApp);

impl crate::browser_drop::Intake for DropIntake<'_> {
    type Bytes = Arc<[u8]>;
    type Media = files::PickedBytes;
    type Opened = String;
    type Error = effectcraft_engine::EngineError;

    fn occupied(&self, path: &str) -> bool {
        self.0.session.path.as_deref() == Some(path) || files::get(path).is_some()
    }
    fn stage(&mut self, path: &str, bytes: &Self::Bytes) {
        files::STORE.put_file(path, bytes.clone(), false);
    }
    fn open(&mut self, path: &str) -> Result<Self::Opened, Self::Error> {
        self.0.session.execute("file.open", json!({"path": path})).map(|_| path.to_owned())
    }
    fn discard_stage(&mut self, path: &str) {
        files::STORE.remove_file(path);
    }
    fn opened(&mut self, path: &str, bytes: &Self::Bytes, media: Vec<Self::Media>) {
        files::put(path, bytes.clone());
        self.0.ui.start_screen = false;
        import_paths(self.0, files::keep_footage(media));
        crate::storage::request_after_edit();
    }
}

pub(crate) fn open_project_bytes(app: &mut EffectcraftApp, name: &str, bytes: &Arc<[u8]>, media: Vec<files::PickedBytes>) -> Result<String, String> {
    let path = crate::browser_drop::open(&mut DropIntake(app), "", name, bytes, media).map_err(|error| error.to_string())?;
    // File-table collision suffixes are internal. Suggest what the person actually opened.
    let original = files::path_for(name).trim_start_matches('/').to_owned();
    let epoch = app.session.script_ui.project_epoch;
    app.hooks.browser_project_save_name = Some((epoch, original.clone()));
    app.session.browser_project_opened(&path);
    app.hooks.browser_project_save_mirror = files::STORE.file_version(&path).map(|receipt| (path.clone(), receipt));
    files::STORE.remember_project_name(&path, &original, bytes);
    Ok(path)
}

/// A project from a picker, drop or page request stays outside durable storage until the
/// unsaved-work decision and a successful engine Open. A name collision opens a new copy.
pub(crate) fn ingest(
    app: &mut EffectcraftApp,
    epoch: u64,
    read: Result<Vec<files::PickedBytes>, String>,
    reply: impl FnOnce(Result<String, String>) + 'static,
) {
    use crate::browser_drop::{self, Batch};

    if app.session.script_ui.project_epoch != epoch {
        let message = effectcraft_ui_egui::i18n::tr("Nothing was opened or imported because the project changed while reading the files.").to_string();
        app.ui.status = message.clone();
        reply(Err(message));
        return;
    }
    let batch = read.and_then(|files| browser_drop::split(files, |(name, _)| crate::store::is_project_file(name)).map_err(str::to_owned));
    match batch {
        Ok(Batch::Media(media)) => {
            let paths = files::keep_footage(media);
            let first = paths.first().cloned().unwrap_or_default();
            import_paths(app, paths);
            reply(Ok(first));
        }
        Ok(Batch::Open { project: (name, bytes), media }) => {
            effectcraft_ui_egui::panels::unsaved::open_after_consent(app, None, move |app, saved| {
                let result = crate::project_open::reject_stale_snapshot(app, &name, saved).and_then(|()| open_project_bytes(app, &name, &bytes, media));
                if let Err(error) = &result {
                    app.ui.status = error.clone();
                }
                reply(result);
            });
        }
        Err(error) => {
            app.ui.status = error.clone();
            reply(Err(error));
        }
    }
}

fn post_intake(epoch: u64, read: Result<Vec<files::PickedBytes>, String>) {
    post_after_tick(move |app| ingest(app, epoch, read, |_| {}));
}

/// The eframe app: the shared UI plus the browser host's per-frame duties.
pub struct WebApp {
    pub app: EffectcraftApp,
    /// Keep the session snapshot (off with `?empty`; off with an explicit `"demo"` startup until
    /// the user's own work begins, see `demo_start`).
    pub persist: bool,
    /// Started on the demo by the config: the snapshot stays off, so the demo never replaces the
    /// last visit's project, until the user opens a project from a file or edits the demo.
    pub demo_start: bool,
    /// The last title written to `document.title`.
    pub document_title: String,
}

impl WebApp {
    fn publish_leave_guard(&self) {
        hold_leave(
            self.app.session.is_dirty()
                || self.app.hooks.browser_project_save_pending
                || files::STORE.has_unconfirmed_script_files()
                || self.app.session.is_rendering()
                || files::outputs_waiting()
                || persist::writing(),
        );
    }
}

impl eframe::App for WebApp {
    /// Take dropped files out of `raw_input` before eframe can replay them on a hidden tab, read them asynchronously
    /// through the shared intake, then run the shared app's input hook.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        // Files dropped on the page are input: read them here, where the browser's drop event is
        // still the current pass's, not from a later (possibly logic-only) tick.
        //
        // The list is *taken* out of the raw input: a hidden tab runs `logic` and eframe appends
        // the same prepared raw input back for the next pass, so leaving the files there would
        // import them again on every hidden logic tick.
        let dropped_files = std::mem::take(&mut raw_input.dropped_files);
        let dropped: Vec<web_sys::File> = dropped_files.iter().filter_map(|f| f.web_file().cloned()).collect();
        if !dropped.is_empty() {
            let epoch = self.app.session.script_ui.project_epoch;
            files::read_picked(dropped, move |read| post_intake(epoch, read));
        }
        self.app.raw_input_hook(ctx, raw_input);
    }

    /// The browser host's logic tick: run queued UI actions, tick the shared app, poll API replies, flush Render
    /// Queue downloads, persist the session snapshot when enabled, publish GPU/frame-worker/disk-cache info, close
    /// the IME pass and run the root window's close path.
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let actions = ACTIONS.with(|a| std::mem::take(&mut *a.borrow_mut()));
        for f in actions {
            f(&mut self.app);
        }
        self.app.tick(ctx, frame);
        crate::project_save::poll(&mut self.app, ctx);
        let actions = AFTER_TICK.with(|a| std::mem::take(&mut *a.borrow_mut()));
        for f in actions {
            f(&mut self.app);
        }
        // eframe on the web ignores `ViewportCommand::Title`: the tab title follows the open document here.
        if self.app.window_title() != self.document_title {
            self.document_title = self.app.window_title().to_owned();
            set_document_title(&self.document_title);
        }
        api::poll_replies();
        // Render Queue outputs written this frame (here or by a worker) → downloads.
        let rendering = self.app.session.is_rendering();
        files::flush_downloads(rendering);
        // Also publish from logic: a hidden tab may run without drawing.
        self.publish_leave_guard();
        // The user's own work after a demo start is worth keeping too: turn the snapshot on.
        if self.demo_start && (self.app.session.path.is_some() || self.app.session.is_dirty()) {
            self.demo_start = false;
            self.persist = true;
        }
        // What a reload comes back to.
        if self.persist {
            // The app's monotonic clock: `ctx.input(|i| i.time)` is stale in a logic-only tick.
            persist::snapshot(&self.app.session, self.app.now(), 1.0);
        }
        api::set_info("gpu", json!({"compositor": self.app.gpu_adapter(), "viewerOnGpu": self.app.viewer_on_gpu()}));
        api::set_info("frameWorkers", frames::stats());
        // Settings ▸ Disk ▸ Disk Cache (frames in the Origin Private File System).
        let d = &self.app.session.prefs.disk;
        diskcache::configure(d.disk_cache_enabled, d.disk_cache_max_gb, storage::quota());
        api::set_info("diskCache", diskcache::stats());
        self.app.finish_ime_logic(ctx);
        self.app.close_path(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.ui(ui, frame);
        crate::project_save::show_continue(&mut self.app, ui.ctx());
        crate::project_open::show_continue(&mut self.app, ui.ctx());
        self.publish_leave_guard();
        crate::aha_handoff::after_editor(ui);
    }
}

/// The browser tab's title.
fn set_document_title(title: &str) {
    if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
        doc.set_title(title);
    }
}

fn query() -> Option<web_sys::UrlSearchParams> {
    web_sys::window().and_then(|w| w.location().search().ok()).and_then(|s| web_sys::UrlSearchParams::new_with_str(&s).ok())
}

fn query_flag(name: &str) -> bool {
    query().is_some_and(|p| p.has(name))
}

fn query_value(name: &str) -> Option<String> {
    query().and_then(|p| p.get(name))
}

/// A session wired for the browser: media decoding from memory, expressions, scripting, Render
/// Queue export to downloads, settings in browser storage, renders and analyses in workers.
pub fn session() -> Session {
    let pool = Arc::new(effectcraft_media::MediaPool::new());
    persist::register_media(&pool);
    Session {
        services: Arc::new(files::WebServices),
        footage: pool.clone(),
        importer: Some(Arc::new(files::WebImporter { pool })),
        expr: Some(Arc::new(effectcraft_expr::Expressions)),
        expr_check: Some(effectcraft_expr::check_syntax),
        script: Some(effectcraft_host::script::runner),
        exporter: Some(Arc::new(effectcraft_host::FileExporter { sink: Some(files::export_sink()) })),
        config: Some(Arc::new(persist::config())),
        offload: (!query_flag("noworkers")).then(|| {
            // Job workers render on a WebGPU device of their own (`?nogpuworkers`: their CPU).
            worker::set_job_worker_gpu(!query_flag("nogpuworkers"));
            Arc::new(worker::WorkerOffload) as Arc<dyn effectcraft_engine::offload::Offload>
        }),
        browser: Some(Arc::new(browse::WebBrowser)),
        storage: Some(Arc::new(storage::WebStorage)),
        ..Default::default()
    }
}

/// Browser file pickers in place of the desktop's file dialogs.
fn install_hooks(app: &mut EffectcraftApp) {
    app.hooks.browser_pick_files = Some(|epoch, exts| {
        let accept = exts.iter().map(|e| format!(".{e}")).collect::<Vec<_>>().join(",");
        if let Err(e) = files::pick(&accept, true, move |read| post_intake(epoch, read)) {
            log::warn!("file picker: {e:?}");
        }
    });
    app.hooks.browser_open_project = Some(crate::project_open::begin);
    // Saving downloads the file: the chosen name is all a "save dialog" needs. A project (Save As,
    // Save a Copy) asks for the name, starting from the open project's (#2788): without asking,
    // Save As would replace the open project's file; Cancel cancels. A name that is already in
    // browser storage asks before replacing it, as the desktop's save dialogs do.
    app.hooks.browser_project_save = Some(crate::project_save::start);
    app.hooks.pick_save = Some(Box::new(|name: &str| {
        let name = if name.is_empty() { "Untitled Project.ecproj" } else { name };
        if !std::path::Path::new(name).extension().is_some_and(|e| e.eq_ignore_ascii_case("ecproj") || e.eq_ignore_ascii_case("ecprojx")) {
            return Some(files::path_for(name));
        }
        let window = web_sys::window()?;
        let typed = window.prompt_with_message_and_default("Save project as:", name).ok().flatten();
        let typed = crate::store::typed_save_name(name, typed)?;
        let path = files::path_for(&typed);
        if files::get(&path).is_some() && !window.confirm_with_message(&format!("{typed} already exists. Replace it?")).unwrap_or(false) {
            return None;
        }
        Some(path)
    }));
    app.hooks.audio_device = Some(Box::new(audio::open));
    app.hooks.audio_devices = Some(Box::new(|| vec!["Browser default output".into()]));
}

/// Entry point (called by the page's bootstrap script once the wasm module is instantiated).
#[wasm_bindgen]
pub async fn start(canvas_id: String) -> Result<(), JsValue> {
    if !crate::aha_handoff::accepts_page() {
        crate::aha_handoff::started(false);
        return Err("this page is not Aha Parallax".into());
    }
    let result = run(canvas_id).await;
    crate::aha_handoff::started(result.is_ok());
    result
}

async fn run(canvas_id: String) -> Result<(), JsValue> {
    eframe::WebLogger::init(log::LevelFilter::Info).ok();
    // Match System follows `?lang=` in the address, then the browser's languages; a language
    // chosen in Settings still wins.
    let navigator = web_sys::window().map(|w| w.navigator());
    let browser = navigator.iter().flat_map(|n| n.languages().iter().filter_map(|v| v.as_string()).collect::<Vec<_>>());
    effectcraft_ui_egui::i18n::set_system_locales(query_value("lang"), browser.collect());
    let doc = web_sys::window().and_then(|w| w.document()).ok_or("no document")?;
    let canvas: web_sys::HtmlCanvasElement = doc.get_element_by_id(&canvas_id).ok_or("no canvas")?.dyn_into()?;
    install_canvas_shortcuts(&canvas);
    let empty = query_flag("empty");
    let home = query_flag("home");
    // Browser storage: settings, recent projects, imported media, saved projects, auto-saves and
    // the last session come back.
    // Monotonic (performance.now) rather than the wall clock: a system-time jump must not turn
    // the storage-load report negative or huge.
    let t0 = web_time::Instant::now();
    let only_tab = persist::hold_session().await;
    let storage = if only_tab { query_value("storage").unwrap_or_default() } else { "memory".to_string() };
    let stored = match persist::load(&storage).await {
        Ok(n) => n,
        Err(e) => {
            log::warn!("browser storage unavailable: {e}");
            0
        }
    };
    api::set_info("storage", json!({"backend": persist::backend(), "entries": stored, "loadMs": t0.elapsed().as_secs_f64() * 1000.0}));
    audio::install_unlock();
    // `./effectcraft-config.json`: what to open on load.
    // `?empty` and `?demo` decide by themselves, so they skip the request.
    let startup = if empty || query_flag("demo") { Startup::default() } else { config_file::startup().await };
    // An explicit `"demo"` start leaves the saved session alone until the user opens or edits something.
    let keep_session = !empty && startup.keeps_session();
    browse::restore();
    if persist::durable() {
        diskcache::init();
    }
    storage::refresh();
    let runner = eframe::WebRunner::new();
    runner
        .start(
            canvas,
            eframe::WebOptions::default(),
            Box::new(move |cc| {
                effectcraft_ui_egui::framework::install_headless(&cc.egui_ctx);
                EffectcraftApp::install_ime_reset_hooks(&cc.egui_ctx);
                CTX.with(|c| *c.borrow_mut() = Some(cc.egui_ctx.clone()));
                // The page owns this shared presentation device; worker devices retain their
                // separate owned-device handlers. No browser error-scope future is blocked on.
                let gpu_failures = effectcraft_ui_egui::gpu_failure::GpuFailureBridge::new(&cc.egui_ctx);
                if let Some(rs) = &cc.wgpu_render_state {
                    let errors = gpu_failures.clone();
                    rs.device.on_uncaptured_error(Arc::new(move |error| {
                        let message = format!("uncaptured GPU error: {error}");
                        if errors.report(&message, false) {
                            log::error!("{message}");
                        }
                    }));
                    // The canvas can't present any more (#225): the page says so over it and
                    // offers a reload, which brings the session back when browser storage keeps it.
                    let lost = gpu_failures.clone();
                    let kept = keep_session && persist::durable();
                    rs.device.set_device_lost_callback(move |reason, message| {
                        let message = format!("GPU device lost ({reason:?}): {message}");
                        lost.report(&message, true);
                        show_device_lost(&message, kept);
                    });
                }
                let mut session = session();
                session.load_settings();
                // Scripts in Scripts/Startup run before a project opens.
                let _ = session.execute("file.runStartupScripts", json!({}));
                let recovery = session.begin_recovery();
                // `?empty`: a blank project; `?demo`: the demo project; otherwise what the config's
                // `startup` says (default: the last visit's project, the demo on a first visit).
                let demo = query_flag("demo");
                let restored = !empty && !demo && startup.restores() && persist::restore(&mut session);
                if !restored && !empty && (demo || startup.demo_when_nothing_restored()) {
                    let _ = session.execute("file.openDemoProject", json!({}));
                }
                api::set_info("restored", json!(restored));
                // The ScriptUI panels open on the last visit open again.
                let _ = session.execute("window.restoreScriptPanels", json!({}));
                if !persist::durable() {
                    session.toast("This tab can't keep work in browser storage. Download your Aha Parallax project before closing.");
                }
                let mut app = EffectcraftApp::new(session);
                app.set_gpu_failure_bridge(gpu_failures);
                app.ui.start_screen = home;
                if let Some(r) = recovery.filter(|r| !restored && r.autosave.is_some()) {
                    app.offer_recovery(r);
                }
                install_hooks(&mut app);
                // Viewer frames render in frame workers (`?frameworkers=N`, 0 or `?noworkers`:
                // on the page's thread), each on its own WebGPU device where the browser has
                // WebGPU in workers (`?nogpuworkers`: their CPU).
                let n = if query_flag("noworkers") { 0 } else { query_value("frameworkers").and_then(|v| v.parse().ok()).unwrap_or(2usize).min(8) };
                if n > 0 {
                    app.frames.set_remote(Some(Arc::new(frames::WebFrames::start(n, !query_flag("nogpuworkers")))));
                }
                app.frames.set_virtual_id(Arc::new(|path| files::STORE.file_identity(path)));
                let (tx, rx) = std::sync::mpsc::channel();
                api::set_sender(tx);
                app = app.with_control(rx);
                let backend = cc.wgpu_render_state.as_ref().map(|rs| format!("{:?}", rs.adapter.get_info().backend));
                api::set_info("backend", json!(backend));
                Ok(Box::new(WebApp { app, persist: keep_session, demo_start: !empty && !keep_session, document_title: String::new() }))
            }),
        )
        .await?;
    // Hide the loading message once the app runs.
    if let Some(el) = doc.get_element_by_id("loading") {
        el.remove();
    }
    Ok(())
}
