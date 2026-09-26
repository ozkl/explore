//! What the toolbar's two fields, the address bar and the search box, share: their height and
//! their framed look.

use eframe::egui::{self, Rect, Stroke, StrokeKind};

pub const BAR_HEIGHT: f32 = 28.0;

/// Paint the field's background and border into `rect`.
pub fn paint_frame(ui: &egui::Ui, rect: Rect) {
    let visuals = ui.visuals();
    ui.painter().rect(
        rect,
        4.0,
        visuals.extreme_bg_color,
        Stroke::new(1.0, visuals.widgets.noninteractive.bg_stroke.color),
        StrokeKind::Inside,
    );
}
