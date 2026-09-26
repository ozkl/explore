//! The search field in the toolbar. Typing filters after a short pause (so a fast typist
//! doesn't start a search per keystroke); Enter searches at once; Esc clears.

use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Button, Frame, Id, Key, Layout, Rect, Sense, Spinner, TextEdit, UiBuilder, pos2,
    vec2,
};
use explore_platform::Platform;

use crate::bar::{BAR_HEIGHT, paint_frame};
use crate::browser::SearchMode;
use crate::text_menu;

const DEBOUNCE: Duration = Duration::from_millis(220);

/// How wide the toolbar makes the field; the address bar gets everything else.
pub const WIDTH: f32 = 240.0;

/// Room kept at the right end for the spinner while a search runs.
const SPINNER_ROOM: f32 = 24.0;

/// Room kept at the right end for the file/content toggle, always — wide enough for
/// "Content", the longer of the two labels.
const MODE_ROOM: f32 = 52.0;

fn mode_label(mode: SearchMode) -> &'static str {
    match mode {
        SearchMode::Name => "File",
        SearchMode::Contents => "Content",
    }
}

fn other_mode(mode: SearchMode) -> SearchMode {
    match mode {
        SearchMode::Name => SearchMode::Contents,
        SearchMode::Contents => SearchMode::Name,
    }
}

#[derive(Default)]
pub struct SearchBox {
    pub text: String,
    /// The query the browser was last told about.
    pub applied: String,
    /// Search by file name, or by what's inside text files. No keyboard shortcut for this yet
    /// — only the toolbar toggle.
    pub mode: SearchMode,
    /// The mode `applied` was searched in, so toggling alone (without retyping) still
    /// re-triggers a search.
    applied_mode: SearchMode,
    /// Take keyboard focus on the next frame (⌘F).
    pub focus: bool,
    edited_at: Option<Instant>,
}

pub fn id() -> Id {
    Id::new("search-box")
}

/// The whole framed field, so a click on its padding also focuses the text.
fn frame_id() -> Id {
    Id::new("search-frame")
}

impl SearchBox {
    /// Draw the field: framed like the address bar, filling the width it is given. Returns
    /// true if it has keyboard focus.
    pub fn show(&mut self, ui: &mut egui::Ui, searching: bool, platform: &dyn Platform) -> bool {
        let (rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), BAR_HEIGHT), Sense::hover());
        let frame = ui.interact(rect, frame_id(), Sense::click());
        paint_frame(ui, rect);

        let room = MODE_ROOM + if searching { SPINNER_ROOM } else { 0.0 };
        let mut inner = ui.new_child(
            UiBuilder::new()
                .max_rect(Rect::from_min_max(
                    rect.min + vec2(6.0, 2.0),
                    rect.max - vec2(6.0 + room, 2.0),
                ))
                .layout(Layout::left_to_right(Align::Center)),
        );
        inner.set_clip_rect(rect.shrink(1.0));
        let response = inner.add(
            TextEdit::singleline(&mut self.text)
                .id(id())
                .hint_text("Search")
                .frame(Frame::NONE)
                .desired_width(f32::INFINITY)
                .vertical_align(Align::Center),
        );
        if frame.clicked() {
            response.request_focus();
        }
        let menu = text_menu::attach(
            ui.ctx(),
            &response,
            id(),
            &mut self.text,
            text_menu::Field {
                editable: true,
                single_line: true,
            },
            platform,
        );
        if std::mem::take(&mut self.focus) {
            response.request_focus();
        }
        if response.changed() || menu.changed {
            self.edited_at = Some(Instant::now());
        }
        if response.has_focus() {
            if ui.input(|i| i.key_pressed(Key::Enter)) {
                self.edited_at = Some(Instant::now() - DEBOUNCE);
            }
            if ui.input(|i| i.key_pressed(Key::Escape)) {
                self.text.clear();
                self.edited_at = Some(Instant::now() - DEBOUNCE);
                response.surrender_focus();
            }
        }
        let mode_rect = Rect::from_min_size(
            pos2(rect.right() - room + 2.0, rect.top() + 3.0),
            vec2(MODE_ROOM - 6.0, rect.height() - 6.0),
        );
        let mode_clicked = ui
            .put(
                mode_rect,
                Button::new(egui::RichText::new(mode_label(self.mode)).small()).frame(false),
            )
            .on_hover_text(match self.mode {
                SearchMode::Name => "Searching by file name — click to search file contents",
                SearchMode::Contents => "Searching file contents — click to search by file name",
            })
            .clicked();
        if mode_clicked {
            self.mode = other_mode(self.mode);
            self.edited_at = Some(Instant::now() - DEBOUNCE); // re-run now, in the new mode
        }
        if searching {
            let at = pos2(rect.right() - 6.0 - SPINNER_ROOM / 2.0, rect.center().y);
            Spinner::new().paint_at(ui, Rect::from_center_size(at, vec2(14.0, 14.0)));
        }
        response.has_focus()
    }

    /// The query to start searching for, once typing has paused. `Some("")` means "end the
    /// search". Call once per frame; schedules its own repaint while waiting.
    pub fn due(&mut self, ctx: &egui::Context, now: Instant) -> Option<(String, SearchMode)> {
        let edited = self.edited_at?;
        if now.duration_since(edited) < DEBOUNCE {
            ctx.request_repaint_after(DEBOUNCE - now.duration_since(edited));
            return None;
        }
        self.edited_at = None;
        if self.text == self.applied && self.mode == self.applied_mode {
            return None;
        }
        self.applied = self.text.clone();
        self.applied_mode = self.mode;
        Some((self.text.clone(), self.mode))
    }

    /// The browser ended the search by itself (navigation): empty the field to match.
    pub fn reset(&mut self) {
        self.text.clear();
        self.applied.clear();
        self.edited_at = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_is_released_only_after_typing_pauses() {
        let ctx = egui::Context::default();
        let t0 = Instant::now();
        let mut b = SearchBox {
            text: "ab".into(),
            edited_at: Some(t0),
            ..SearchBox::default()
        };
        assert_eq!(b.due(&ctx, t0 + Duration::from_millis(50)), None);
        assert_eq!(
            b.due(&ctx, t0 + DEBOUNCE),
            Some(("ab".into(), SearchMode::Name))
        );
        assert_eq!(b.due(&ctx, t0 + DEBOUNCE * 2), None, "reported once");
    }

    #[test]
    fn toggling_the_mode_alone_reports_again_without_retyping() {
        let ctx = egui::Context::default();
        let mut b = SearchBox {
            text: "ab".into(),
            edited_at: Some(Instant::now() - DEBOUNCE),
            ..SearchBox::default()
        };
        assert_eq!(
            b.due(&ctx, Instant::now()),
            Some(("ab".into(), SearchMode::Name))
        );
        assert_eq!(b.due(&ctx, Instant::now()), None, "nothing changed yet");

        b.mode = SearchMode::Contents;
        b.edited_at = Some(Instant::now() - DEBOUNCE); // `show` would set this on click
        assert_eq!(
            b.due(&ctx, Instant::now()),
            Some(("ab".into(), SearchMode::Contents)),
            "same text, but the mode changed"
        );
    }

    #[test]
    fn clearing_the_text_reports_an_empty_query() {
        let ctx = egui::Context::default();
        let mut b = SearchBox {
            text: "x".into(),
            edited_at: Some(Instant::now() - DEBOUNCE),
            ..SearchBox::default()
        };
        assert_eq!(
            b.due(&ctx, Instant::now()),
            Some(("x".into(), SearchMode::Name))
        );
        b.text.clear();
        b.edited_at = Some(Instant::now() - DEBOUNCE);
        assert_eq!(
            b.due(&ctx, Instant::now()),
            Some((String::new(), SearchMode::Name))
        );
    }

    #[test]
    fn reset_forgets_everything() {
        let mut b = SearchBox {
            text: "x".into(),
            applied: "x".into(),
            ..SearchBox::default()
        };
        b.reset();
        assert!(b.text.is_empty() && b.applied.is_empty());
    }
}
