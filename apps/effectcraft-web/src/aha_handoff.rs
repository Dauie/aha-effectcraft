//! Announce input only after WebRunner::start and paint only from the renderer.
use eframe::{egui_wgpu, wgpu};
use std::cell::Cell;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Starting,
    Listening,
    Painted,
    Failed,
}

thread_local! {
    static PHASE: Cell<Phase> = const { Cell::new(Phase::Starting) };
}

fn signal(value: &str) -> bool {
    web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.get_element_by_id("aha-startup"))
        .is_some_and(|panel| panel.set_attribute("data-editor-phase", value).is_ok())
}

pub(super) fn started(ok: bool) {
    if PHASE.get() != Phase::Starting {
        return; // graphics recovery is not another startup
    }
    if ok && signal("listening") {
        PHASE.set(Phase::Listening);
    } else {
        PHASE.set(Phase::Failed);
        signal("failed");
    }
}

struct EditorPaint;

impl egui_wgpu::CallbackTrait for EditorPaint {
    fn paint(
        &self,
        _info: egui::epaint::PaintCallbackInfo,
        _pass: &mut wgpu::RenderPass<'static>,
        _resources: &egui_wgpu::CallbackResources,
    ) {
        if PHASE.get() == Phase::Listening && signal("painted") {
            PHASE.set(Phase::Painted);
        }
    }
}

pub(super) fn after_editor(ui: &egui::Ui) {
    let ctx = ui.ctx();
    match PHASE.get() {
        Phase::Starting => ctx.request_repaint(),
        Phase::Listening => {
            let rect = ctx.content_rect();
            if rect.is_positive() && !ctx.will_discard() {
                let layer = egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("aha-first-frame"));
                ctx.layer_painter(layer).add(egui_wgpu::Callback::new_paint_callback(rect, EditorPaint));
            }
            ctx.request_repaint();
        }
        Phase::Painted | Phase::Failed => {}
    }
}

pub(super) fn accepts_page() -> bool {
    web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.document_element())
        .and_then(|root| root.get_attribute("data-aha-id"))
        .as_deref() == Some(env!("AHA_STUDIO_ID"))
}
