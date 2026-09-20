//! The search field in the toolbar. Typing filters after a short pause (so a fast typist
//! doesn't start a search per keystroke); Enter searches at once; Esc clears.

use std::time::{Duration, Instant};

use eframe::egui::{self, Id, Key, TextEdit};
use explore_platform::Platform;

use crate::text_menu;

const DEBOUNCE: Duration = Duration::from_millis(220);

#[derive(Default)]
pub struct SearchBox {
    pub text: String,
    /// The query the browser was last told about.
    pub applied: String,
    /// Take keyboard focus on the next frame (⌘F).
    pub focus: bool,
    edited_at: Option<Instant>,
}

pub fn id() -> Id {
    Id::new("search-box")
}

impl SearchBox {
    /// Draw the field. Returns true if it has keyboard focus.
    pub fn show(&mut self, ui: &mut egui::Ui, searching: bool, platform: &dyn Platform) -> bool {
        let response = ui.add(
            TextEdit::singleline(&mut self.text)
                .id(id())
                .hint_text("Search")
                .desired_width(170.0),
        );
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
        if searching {
            ui.spinner();
        }
        response.has_focus()
    }

    /// The query to start searching for, once typing has paused. `Some("")` means "end the
    /// search". Call once per frame; schedules its own repaint while waiting.
    pub fn due(&mut self, ctx: &egui::Context, now: Instant) -> Option<String> {
        let edited = self.edited_at?;
        if now.duration_since(edited) < DEBOUNCE {
            ctx.request_repaint_after(DEBOUNCE - now.duration_since(edited));
            return None;
        }
        self.edited_at = None;
        if self.text == self.applied {
            return None;
        }
        self.applied = self.text.clone();
        Some(self.text.clone())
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
        assert_eq!(b.due(&ctx, t0 + DEBOUNCE), Some("ab".into()));
        assert_eq!(b.due(&ctx, t0 + DEBOUNCE * 2), None, "reported once");
    }

    #[test]
    fn clearing_the_text_reports_an_empty_query() {
        let ctx = egui::Context::default();
        let mut b = SearchBox {
            text: "x".into(),
            edited_at: Some(Instant::now() - DEBOUNCE),
            ..SearchBox::default()
        };
        assert_eq!(b.due(&ctx, Instant::now()), Some("x".into()));
        b.text.clear();
        b.edited_at = Some(Instant::now() - DEBOUNCE);
        assert_eq!(b.due(&ctx, Instant::now()), Some(String::new()));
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
