//! Tabs: each holds its own folder view. The active tab's state lives directly in the app
//! (so the rest of the code doesn't care about tabs); parked tabs hold theirs here.

use std::path::PathBuf;

use eframe::egui::{self, Align2, FontId, Rect, Sense, Stroke, pos2, vec2};

use crate::browser::Browser;
use crate::details::RenameEdit;
use crate::search_box::SearchBox;
use crate::shortcut_label::sc;

/// Everything one tab remembers.
pub struct Tab {
    pub browser: Browser,
    pub rename: Option<RenameEdit>,
    pub rename_error: Option<String>,
    /// The folder the sidebar tree was last synced to.
    pub synced_dir: PathBuf,
    pub search: SearchBox,
}

pub enum TabSlot {
    /// This is the tab whose state is live in the app.
    Active,
    Parked(Box<Tab>),
}

pub enum TabAction {
    Select(usize),
    Close(usize),
    New,
}

const TAB_HEIGHT: f32 = 28.0;
const TAB_MAX_WIDTH: f32 = 180.0;

/// Draw the tab strip. `titles` are `(text, is_active)`.
pub fn bar(ui: &mut egui::Ui, titles: &[(String, bool)]) -> Option<TabAction> {
    let mut action = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for (i, (title, active)) in titles.iter().enumerate() {
            let font = FontId::proportional(13.0);
            let galley =
                ui.painter()
                    .layout_no_wrap(title.clone(), font.clone(), ui.visuals().text_color());
            let width = (galley.size().x + 44.0).clamp(90.0, TAB_MAX_WIDTH);
            let (rect, response) = ui.allocate_exact_size(vec2(width, TAB_HEIGHT), Sense::click());
            let visuals = ui.visuals();
            let fill = if *active {
                visuals.selection.bg_fill
            } else if response.hovered() {
                visuals.widgets.hovered.weak_bg_fill
            } else {
                visuals.faint_bg_color
            };
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, 5.0, fill);
            painter.text(
                pos2(rect.left() + 10.0, rect.center().y),
                Align2::LEFT_CENTER,
                truncate(title, width - 40.0, &font, ui),
                font,
                visuals.text_color(),
            );

            // The close button.
            let close = Rect::from_center_size(
                pos2(rect.right() - 14.0, rect.center().y),
                vec2(16.0, 16.0),
            );
            let close_response = ui.interact(close, response.id.with("close"), Sense::click());
            if close_response.hovered() {
                painter.rect_filled(close, 3.0, visuals.widgets.hovered.bg_fill);
            }
            let c = close.center();
            let stroke = Stroke::new(1.3, visuals.text_color());
            painter.line_segment([c + vec2(-3.5, -3.5), c + vec2(3.5, 3.5)], stroke);
            painter.line_segment([c + vec2(-3.5, 3.5), c + vec2(3.5, -3.5)], stroke);

            if close_response.clicked() || response.middle_clicked() {
                action = Some(TabAction::Close(i));
            } else if response.clicked() {
                action = Some(TabAction::Select(i));
            }
        }
        let (rect, response) = ui.allocate_exact_size(vec2(TAB_HEIGHT, TAB_HEIGHT), Sense::click());
        if response.hovered() {
            ui.painter()
                .rect_filled(rect, 5.0, ui.visuals().widgets.hovered.weak_bg_fill);
        }
        let c = rect.center();
        let stroke = Stroke::new(1.5, ui.visuals().text_color());
        ui.painter()
            .line_segment([c + vec2(-5.0, 0.0), c + vec2(5.0, 0.0)], stroke);
        ui.painter()
            .line_segment([c + vec2(0.0, -5.0), c + vec2(0.0, 5.0)], stroke);
        if response
            .on_hover_text(format!("New tab ({})", sc("⌘T", "Ctrl+T")))
            .clicked()
        {
            action = Some(TabAction::New);
        }
    });
    action
}

/// Shorten `text` with an ellipsis so it fits in `max` points.
fn truncate(text: &str, max: f32, font: &FontId, ui: &egui::Ui) -> String {
    let fits = |s: &str| {
        ui.painter()
            .layout_no_wrap(s.to_owned(), font.clone(), egui::Color32::WHITE)
            .size()
            .x
            <= max
    };
    if fits(text) {
        return text.to_owned();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let candidate: String = chars.iter().collect::<String>() + "…";
        if fits(&candidate) {
            return candidate;
        }
    }
    "…".into()
}
