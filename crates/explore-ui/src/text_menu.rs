//! A right-click menu (Cut / Copy / Paste / Select all) for text fields. egui lets you
//! select text but has no menu of its own.

use eframe::egui::{
    self, Context, Id, Popup, Response, TextEdit,
    text::{CCursor, CCursorRange},
};
use explore_platform::Platform;

/// One edit the menu can make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit {
    Cut,
    Copy,
    Paste(String),
    SelectAll,
}

/// The outcome of an [`Edit`] on some text.
#[derive(Debug, PartialEq, Eq)]
pub struct Applied {
    pub changed: bool,
    /// Text that should go on the clipboard.
    pub copied: Option<String>,
    /// The selection afterwards, as `(start, end)` in characters (equal = just a cursor).
    pub selection: (usize, usize),
}

fn byte_index(text: &str, chars: usize) -> usize {
    text.char_indices()
        .nth(chars)
        .map_or(text.len(), |(i, _)| i)
}

/// Apply `edit` to `text` given the current selection `(a, b)` in characters (either
/// order). With `single_line`, pasted line breaks become spaces.
pub fn apply(
    text: &mut String,
    selection: (usize, usize),
    edit: &Edit,
    single_line: bool,
) -> Applied {
    let len = text.chars().count();
    let (a, b) = (selection.0.min(len), selection.1.min(len));
    let (start, end) = (a.min(b), a.max(b));
    let (from, to) = (byte_index(text, start), byte_index(text, end));
    match edit {
        Edit::SelectAll => Applied {
            changed: false,
            copied: None,
            selection: (0, len),
        },
        Edit::Copy => Applied {
            changed: false,
            copied: (start < end).then(|| text[from..to].to_owned()),
            selection: (start, end),
        },
        Edit::Cut => {
            let copied = (start < end).then(|| text[from..to].to_owned());
            text.replace_range(from..to, "");
            Applied {
                changed: copied.is_some(),
                copied,
                selection: (start, start),
            }
        }
        Edit::Paste(pasted) => {
            let pasted = if single_line {
                pasted.replace(['\r', '\n'], " ")
            } else {
                pasted.clone()
            };
            let inserted = pasted.chars().count();
            text.replace_range(from..to, &pasted);
            Applied {
                changed: start < end || inserted > 0,
                copied: None,
                selection: (start + inserted, start + inserted),
            }
        }
    }
}

/// What [`attach`] tells the field.
#[derive(Debug, Default, Clone, Copy)]
pub struct Outcome {
    /// The menu changed the text.
    pub changed: bool,
    /// The menu is open (or was until this frame). While it is, the field has handed focus
    /// to a menu entry, and must not treat that as the user leaving it.
    pub menu_open: bool,
}

pub struct Field {
    /// Cut and Paste are offered.
    pub editable: bool,
    /// Pasted line breaks become spaces.
    pub single_line: bool,
}

/// Give the text field behind `response` (whose text is `text`, with egui id `id`) its menu.
/// Call right after adding the field, before checking whether it lost focus.
pub fn attach(
    ctx: &Context,
    response: &Response,
    id: Id,
    text: &mut String,
    field: Field,
    platform: &dyn Platform,
) -> Outcome {
    let popup_id = Popup::default_response_id(response);
    let was_open = Popup::is_id_open(ctx, popup_id);

    let mut state = TextEdit::load_state(ctx, id);
    let current = state
        .as_ref()
        .and_then(|s| s.cursor.char_range())
        .map(|r| (usize::from(r.primary.index), usize::from(r.secondary.index)));

    // A right-click also moves the cursor, which would collapse the very selection the user
    // wants the menu to act on. So the selection is remembered from before the click (frames
    // while the right button is down are not recorded) and put back when the click completes.
    let remembered = id.with("menu-selection");
    let secondary_down = ctx.input(|i| i.pointer.button_down(egui::PointerButton::Secondary));
    let selection = if response.secondary_clicked() {
        let before: Option<(usize, usize)> = ctx.data(|d| d.get_temp(remembered));
        if let Some((a, b)) = before {
            let mut st = state.take().unwrap_or_default();
            st.cursor
                .set_char_range(Some(CCursorRange::two(CCursor::new(a), CCursor::new(b))));
            st.store(ctx, id);
            state = TextEdit::load_state(ctx, id);
        }
        before.or(current).unwrap_or((0, 0))
    } else {
        if !secondary_down && !was_open {
            ctx.data_mut(|d| d.insert_temp(remembered, current.unwrap_or((0, 0))));
        }
        if !was_open {
            return Outcome::default(); // no menu to show this frame
        }
        current.unwrap_or((0, 0))
    };
    let has_selection = selection.0 != selection.1;
    let clipboard = if field.editable {
        platform.clipboard_text().filter(|t| !t.is_empty())
    } else {
        None
    };

    let mut chosen = None;
    Popup::context_menu(response).show(|ui| {
        ui.set_min_width(170.0);
        let entry = |ui: &mut egui::Ui, label: &str, shortcut: &str, enabled: bool| {
            ui.add_enabled(
                enabled,
                egui::Button::new(label)
                    .shortcut_text(shortcut)
                    .frame_when_inactive(false),
            )
            .clicked()
        };
        if field.editable && entry(ui, "Cut", "⌘X", has_selection) {
            chosen = Some(Edit::Cut);
        }
        if entry(ui, "Copy", "⌘C", has_selection) {
            chosen = Some(Edit::Copy);
        }
        if field.editable && entry(ui, "Paste", "⌘V", clipboard.is_some()) {
            chosen = clipboard.clone().map(Edit::Paste);
        }
        ui.separator();
        if entry(ui, "Select all", "⌘A", !text.is_empty()) {
            chosen = Some(Edit::SelectAll);
        }
    });

    let mut changed = false;
    if let Some(edit) = chosen {
        // A read-only field's text is never modified: Copy and Select all leave it alone.
        let applied = apply(text, selection, &edit, field.single_line);
        changed = applied.changed && field.editable;
        if let Some(copied) = applied.copied {
            ctx.copy_text(copied);
        }
        let mut state = state.unwrap_or_default();
        state.cursor.set_char_range(Some(CCursorRange::two(
            CCursor::new(applied.selection.0),
            CCursor::new(applied.selection.1),
        )));
        state.store(ctx, id);
        ctx.memory_mut(|m| m.request_focus(id)); // the click gave focus to the menu entry
    }
    Outcome {
        changed,
        menu_open: was_open || Popup::is_id_open(ctx, popup_id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(text: &str, sel: (usize, usize), edit: Edit) -> (String, Applied) {
        let mut t = text.to_owned();
        let a = apply(&mut t, sel, &edit, true);
        (t, a)
    }

    #[test]
    fn copy_takes_the_selection_and_leaves_the_text() {
        let (t, a) = run("hello world", (6, 11), Edit::Copy);
        assert_eq!(
            (t.as_str(), a.copied.as_deref(), a.changed),
            ("hello world", Some("world"), false)
        );
        let (_, none) = run("hello", (2, 2), Edit::Copy);
        assert_eq!(none.copied, None, "a bare cursor copies nothing");
    }

    #[test]
    fn selections_may_be_given_backwards() {
        let (_, a) = run("hello world", (11, 6), Edit::Copy);
        assert_eq!(a.copied.as_deref(), Some("world"));
    }

    #[test]
    fn cut_removes_the_selection_and_puts_the_cursor_there() {
        let (t, a) = run("hello world", (5, 11), Edit::Cut);
        assert_eq!(
            (t.as_str(), a.copied.as_deref(), a.selection, a.changed),
            ("hello", Some(" world"), (5, 5), true)
        );
    }

    #[test]
    fn paste_replaces_the_selection_and_moves_the_cursor_past_it() {
        let (t, a) = run("hello world", (6, 11), Edit::Paste("there".into()));
        assert_eq!(
            (t.as_str(), a.selection, a.changed),
            ("hello there", (11, 11), true)
        );
        let (t, a) = run("ab", (1, 1), Edit::Paste("XY".into()));
        assert_eq!(
            (t.as_str(), a.selection),
            ("aXYb", (3, 3)),
            "inserted at the cursor"
        );
    }

    #[test]
    fn pasting_into_a_single_line_field_flattens_line_breaks() {
        let (t, _) = run("", (0, 0), Edit::Paste("a\nb\r\nc".into()));
        assert_eq!(t, "a b  c");
        let mut multi = String::new();
        apply(&mut multi, (0, 0), &Edit::Paste("a\nb".into()), false);
        assert_eq!(multi, "a\nb", "a multi-line field keeps them");
    }

    #[test]
    fn select_all_selects_everything_without_changing_it() {
        let (t, a) = run("héllo", (1, 1), Edit::SelectAll);
        assert_eq!(
            (t.as_str(), a.selection, a.changed),
            ("héllo", (0, 5), false)
        );
    }

    #[test]
    fn positions_count_characters_not_bytes() {
        // "é" is two bytes but one character.
        let (t, a) = run("aéb", (1, 2), Edit::Cut);
        assert_eq!((t.as_str(), a.copied.as_deref()), ("ab", Some("é")));
        let (t, _) = run("aéb", (2, 2), Edit::Paste("X".into()));
        assert_eq!(t, "aéXb");
    }

    #[test]
    fn an_out_of_range_selection_is_clamped() {
        let (t, a) = run("abc", (2, 99), Edit::Cut);
        assert_eq!((t.as_str(), a.copied.as_deref()), ("ab", Some("c")));
    }

    #[test]
    fn pasting_nothing_into_a_bare_cursor_changes_nothing() {
        let (t, a) = run("abc", (1, 1), Edit::Paste(String::new()));
        assert_eq!((t.as_str(), a.changed), ("abc", false));
    }
}
