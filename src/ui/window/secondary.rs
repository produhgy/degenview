//! A secondary window (Settings, Alerts, Financials, the Doji window, the script alert editor).
//! Natively each is its own deferred viewport. A browser tab has one canvas, so there each is a
//! movable egui window over the tabs with a close button; a click on it reaches the window's code
//! as the close request an OS window sends, so every close path stays the same.

use egui::{Context, Ui, ViewportBuilder, ViewportClass, ViewportId};

/// Shows `viewport` with `builder`, drawing it with `body` (which checks
/// `viewport().close_requested()` as it does for an OS window).
pub fn show(
    ctx: &Context,
    viewport: ViewportId,
    builder: ViewportBuilder,
    body: impl Fn(&mut Ui, ViewportClass) + Send + Sync + 'static,
) {
    #[cfg(not(target_arch = "wasm32"))]
    ctx.show_viewport_deferred(viewport, builder, body);
    #[cfg(target_arch = "wasm32")]
    show_embedded(ctx, viewport, builder, body);
}

#[cfg(target_arch = "wasm32")]
fn show_embedded(
    ctx: &Context,
    viewport: ViewportId,
    builder: ViewportBuilder,
    body: impl Fn(&mut Ui, ViewportClass),
) {
    // The windows lay themselves out over the whole viewport (`content_rect`), so each covers the
    // canvas, as a page over the tabs, with a close button in its top right corner.
    let _ = builder;
    let closing = egui::Id::new(("degenview-secondary-closing", viewport));
    let close = ctx.data(|data| data.get_temp::<bool>(closing).unwrap_or(false));
    let full = ctx.content_rect();
    egui::Area::new(egui::Id::new(("degenview-secondary", viewport)))
        .order(egui::Order::Middle)
        .fixed_pos(full.min)
        .movable(false)
        .show(ctx, |ui| {
            ui.set_min_size(full.size());
            ui.set_max_size(full.size());
            ui.painter().rect_filled(full, 0.0, ui.visuals().panel_fill);
            if close {
                // The window's code reads its close request from the viewport it is drawn in.
                ui.ctx().input_mut(|input| {
                    input.raw.viewports.entry(ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close)
                });
            }
            body(ui, ViewportClass::EmbeddedWindow);
            if close {
                ui.ctx().input_mut(|input| {
                    if let Some(info) = input.raw.viewports.get_mut(&ViewportId::ROOT) {
                        info.events.retain(|event| *event != egui::ViewportEvent::Close);
                    }
                });
            }
        });
    let mut clicked = false;
    egui::Area::new(egui::Id::new(("degenview-secondary-close", viewport)))
        .order(egui::Order::Middle)
        .fixed_pos(egui::pos2(full.right() - 40.0, full.top() + 6.0))
        .movable(false)
        .show(ctx, |ui| {
            let (rect, response) = ui.allocate_exact_size(egui::vec2(32.0, 28.0), egui::Sense::click());
            let color = if response.hovered() {
                ui.visuals().strong_text_color()
            } else {
                ui.visuals().weak_text_color()
            };
            let c = rect.center();
            let stroke = egui::Stroke::new(1.5, color);
            ui.painter().line_segment([c + egui::vec2(-6.0, -6.0), c + egui::vec2(6.0, 6.0)], stroke);
            ui.painter().line_segment([c + egui::vec2(-6.0, 6.0), c + egui::vec2(6.0, -6.0)], stroke);
            clicked = response.on_hover_text("Close").clicked();
        });
    ctx.data_mut(|data| data.insert_temp(closing, clicked));
    if clicked {
        ctx.request_repaint();
    }
}
