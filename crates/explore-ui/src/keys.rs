//! Reading the keyboard: turns this frame's key presses into a [`Keys`] of intents.

use eframe::egui::{self, Event, Key, Modifiers};
use explore_core::settings::ViewMode;

/// What the keyboard asked for this frame.
#[derive(Default)]
pub struct Keys {
    pub back: bool,
    pub forward: bool,
    pub up: bool,
    pub refresh: bool,
    pub locate: bool,
    pub hidden: bool,
    pub open: bool,
    pub clear: bool,
    pub select_all: bool,
    pub new_folder: bool,
    pub undo: bool,
    pub rename: bool,
    pub trash: bool,
    pub delete: bool,
    pub copy: bool,
    pub cut: bool,
    pub paste: bool,
    pub home: bool,
    pub end: bool,
    /// Rows to move the cursor (negative = up).
    pub step: isize,
    /// Whether the move extends the selection (Shift held).
    pub extend: bool,
    pub typed: String,
    pub new_tab: bool,
    /// Open the folder being viewed in a new window.
    pub new_window: bool,
    pub close_tab: bool,
    /// +1 next tab, -1 previous.
    pub cycle_tab: isize,
    /// A specific tab, from ⌘1…⌘9 (zero-based).
    pub goto_tab: Option<usize>,
    pub find: bool,
    /// Open a terminal in the folder being viewed.
    pub terminal: bool,
    pub quick_look: bool,
    pub toggle_preview: bool,
    pub properties: bool,
    /// Open (or close) the Settings window.
    pub settings: bool,
    pub set_view: Option<ViewMode>,
}

/// Where the keyboard is allowed to act.
pub struct Context {
    /// The file list has the keyboard (no text box focused, no dialog open).
    pub list: bool,
    /// A modal question is open: nothing but text entry should react.
    pub blocked: bool,
    pub view: ViewMode,
    /// Columns in the icon view, for ↑/↓.
    pub cols: usize,
    /// The user is in the middle of typing a name to jump to (so Space is a letter).
    pub typing: bool,
}

pub fn read(ctx: &egui::Context, c: &Context) -> Keys {
    let cmd = Modifiers::COMMAND;
    let shift = Modifiers::SHIFT;
    let alt = Modifiers::ALT;
    let mut k = Keys::default();
    ctx.input_mut(|i| {
        if c.blocked {
            return;
        }
        // Tabs and window-level commands work even while a text box has focus.
        // ⌘⌥T before ⌘T, which would also match it.
        k.terminal = i.consume_key(cmd | alt, Key::T);
        k.new_tab = !k.terminal && i.consume_key(cmd, Key::T);
        // ⌘N only: consume_key would also match ⌘⇧N, which is "New folder".
        if !i.modifiers.shift && !i.modifiers.alt {
            k.new_window = i.consume_key(cmd, Key::N);
        }
        k.close_tab = i.consume_key(cmd, Key::W);
        k.find = i.consume_key(cmd, Key::F);
        k.settings = i.consume_key(cmd, Key::Comma);
        // Most specific combinations first: egui lets extra modifiers through, so ⌘1 would
        // also match ⌘⌥1 and Ctrl+Tab would also match Ctrl+Shift+Tab.
        k.set_view = if i.consume_key(cmd | alt, Key::Num1) {
            Some(ViewMode::Details)
        } else if i.consume_key(cmd | alt, Key::Num2) {
            Some(ViewMode::Icons)
        } else {
            None
        };
        if i.consume_key(cmd | alt, Key::ArrowLeft)
            || i.consume_key(Modifiers::CTRL | shift, Key::Tab)
        {
            k.cycle_tab = -1;
        } else if i.consume_key(cmd | alt, Key::ArrowRight)
            || i.consume_key(Modifiers::CTRL, Key::Tab)
        {
            k.cycle_tab = 1;
        }
        for (n, key) in [
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
            Key::Num7,
            Key::Num8,
            Key::Num9,
        ]
        .into_iter()
        .enumerate()
        {
            if i.consume_key(cmd, key) {
                k.goto_tab = Some(n);
            }
        }
        k.toggle_preview = i.consume_key(alt, Key::P);

        k.back = i.consume_key(alt, Key::ArrowLeft) || i.consume_key(cmd, Key::OpenBracket);
        k.forward = i.consume_key(alt, Key::ArrowRight) || i.consume_key(cmd, Key::CloseBracket);
        k.up = i.consume_key(alt, Key::ArrowUp) || i.consume_key(cmd, Key::ArrowUp);
        k.refresh = i.consume_key(Modifiers::NONE, Key::F5) || i.consume_key(cmd, Key::R);
        k.locate = i.consume_key(cmd, Key::L) || i.consume_key(alt, Key::D);
        k.hidden = i.consume_key(cmd | shift, Key::Period);
        if !c.list {
            return;
        }
        k.properties = i.consume_key(alt, Key::Enter) || i.consume_key(cmd, Key::I);
        k.open = i.consume_key(cmd, Key::ArrowDown) || i.consume_key(Modifiers::NONE, Key::Enter);
        k.clear = i.consume_key(Modifiers::NONE, Key::Escape);
        k.select_all = i.consume_key(cmd, Key::A);
        k.new_folder = i.consume_key(cmd | shift, Key::N);
        k.undo = i.consume_key(cmd, Key::Z);
        k.rename = i.consume_key(Modifiers::NONE, Key::F2);
        k.delete = i.consume_key(shift, Key::Delete) || i.consume_key(cmd | alt, Key::Backspace);
        k.trash = i.consume_key(cmd, Key::Backspace) || i.consume_key(Modifiers::NONE, Key::Delete);
        k.up |= i.consume_key(Modifiers::NONE, Key::Backspace);
        if !c.typing {
            k.quick_look = i.consume_key(Modifiers::NONE, Key::Space);
        }

        // In the icon view ←/→ move one item and ↑/↓ move a whole row.
        let (up, down) = match c.view {
            ViewMode::Details => (-1, 1),
            ViewMode::Icons => (-(c.cols.max(1) as isize), c.cols.max(1) as isize),
        };
        for (mods, extend) in [(shift, true), (Modifiers::NONE, false)] {
            if i.consume_key(mods, Key::ArrowDown) {
                (k.step, k.extend) = (down, extend);
            }
            if i.consume_key(mods, Key::ArrowUp) {
                (k.step, k.extend) = (up, extend);
            }
            if c.view == ViewMode::Icons {
                if i.consume_key(mods, Key::ArrowRight) {
                    (k.step, k.extend) = (1, extend);
                }
                if i.consume_key(mods, Key::ArrowLeft) {
                    (k.step, k.extend) = (-1, extend);
                }
            }
            if i.consume_key(mods, Key::Home) {
                (k.home, k.extend) = (true, extend);
            }
            if i.consume_key(mods, Key::End) {
                (k.end, k.extend) = (true, extend);
            }
        }
        // egui reports ⌘C/⌘X/⌘V as events rather than key presses. Paste only arrives when
        // the clipboard holds text, which our copies always include.
        i.events.retain(|e| match e {
            Event::Copy => {
                k.copy = true;
                false
            }
            Event::Cut => {
                k.cut = true;
                false
            }
            Event::Paste(_) => {
                k.paste = true;
                false
            }
            _ => true,
        });
        if !i.modifiers.command && !i.modifiers.ctrl && !i.modifiers.alt {
            for e in &i.events {
                if let Event::Text(t) = e {
                    k.typed.push_str(t);
                }
            }
        }
    });
    k
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(key: Key, modifiers: Modifiers, view: ViewMode, typing: bool) -> Keys {
        let ctx = egui::Context::default();
        let mut out = None;
        let input = egui::RawInput {
            events: vec![Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            modifiers,
            ..Default::default()
        };
        let c = Context {
            list: true,
            blocked: false,
            view,
            cols: 5,
            typing,
        };
        let _ = ctx.run_ui(input, |ui| out = Some(read(ui.ctx(), &c)));
        out.unwrap()
    }

    const CMD: Modifiers = Modifiers::COMMAND;

    fn details(key: Key, m: Modifiers) -> Keys {
        press(key, m, ViewMode::Details, false)
    }

    #[test]
    fn cmd_alt_t_opens_a_terminal_and_not_a_tab() {
        let k = details(Key::T, CMD | Modifiers::ALT);
        assert!(k.terminal);
        assert!(!k.new_tab);
        let k = details(Key::T, CMD);
        assert!(k.new_tab);
        assert!(!k.terminal);
    }

    #[test]
    fn cmd_n_opens_a_window_and_cmd_shift_n_is_still_new_folder() {
        let k = details(Key::N, CMD);
        assert!(k.new_window && !k.new_folder);
        let k = details(Key::N, CMD | Modifiers::SHIFT);
        assert!(k.new_folder, "⌘⇧N creates a folder");
        assert!(!k.new_window, "and doesn't also open a window");
    }

    #[test]
    fn tab_shortcuts() {
        assert!(details(Key::T, CMD).new_tab);
        assert!(details(Key::W, CMD).close_tab);
        assert_eq!(details(Key::Num3, CMD).goto_tab, Some(2));
        assert_eq!(details(Key::Tab, Modifiers::CTRL).cycle_tab, 1);
        assert_eq!(
            details(Key::Tab, Modifiers::CTRL | Modifiers::SHIFT).cycle_tab,
            -1
        );
        assert_eq!(details(Key::ArrowRight, CMD | Modifiers::ALT).cycle_tab, 1);
    }

    #[test]
    fn a_tab_shortcut_does_not_also_navigate_history() {
        let k = details(Key::ArrowLeft, CMD | Modifiers::ALT);
        assert_eq!(k.cycle_tab, -1);
        assert!(
            !k.back,
            "⌘⌥← switches tabs, it isn't the ⌥← history shortcut"
        );
    }

    #[test]
    fn view_and_pane_shortcuts() {
        assert_eq!(
            details(Key::Num1, CMD | Modifiers::ALT).set_view,
            Some(ViewMode::Details)
        );
        assert_eq!(
            details(Key::Num2, CMD | Modifiers::ALT).set_view,
            Some(ViewMode::Icons)
        );
        assert!(details(Key::P, Modifiers::ALT).toggle_preview);
        assert!(details(Key::F, CMD).find);
        assert!(details(Key::Comma, CMD).settings);
        // ⌘⌥1 is a view shortcut, not "go to tab 1".
        assert_eq!(details(Key::Num1, CMD | Modifiers::ALT).goto_tab, None);
    }

    #[test]
    fn space_is_quick_look_unless_you_are_typing_a_name() {
        assert!(details(Key::Space, Modifiers::NONE).quick_look);
        assert!(!press(Key::Space, Modifiers::NONE, ViewMode::Details, true).quick_look);
    }

    #[test]
    fn properties_shortcuts() {
        assert!(details(Key::Enter, Modifiers::ALT).properties);
        assert!(details(Key::I, CMD).properties);
        assert!(
            !details(Key::Enter, Modifiers::ALT).open,
            "⌥↩ is Properties, not Open"
        );
    }

    #[test]
    fn the_icon_view_moves_a_row_with_up_down_and_one_item_with_left_right() {
        let k = press(Key::ArrowDown, Modifiers::NONE, ViewMode::Icons, false);
        assert_eq!(k.step, 5);
        let k = press(Key::ArrowUp, Modifiers::NONE, ViewMode::Icons, false);
        assert_eq!(k.step, -5);
        let k = press(Key::ArrowRight, Modifiers::NONE, ViewMode::Icons, false);
        assert_eq!(k.step, 1);
        let k = press(Key::ArrowLeft, Modifiers::SHIFT, ViewMode::Icons, false);
        assert_eq!((k.step, k.extend), (-1, true));
    }

    #[test]
    fn in_the_details_view_left_right_do_nothing() {
        assert_eq!(details(Key::ArrowRight, Modifiers::NONE).step, 0);
        assert_eq!(details(Key::ArrowDown, Modifiers::NONE).step, 1);
    }

    #[test]
    fn nothing_but_text_entry_reacts_while_a_dialog_is_open() {
        let ctx = egui::Context::default();
        let mut out = None;
        let input = egui::RawInput {
            events: vec![Event::Key {
                key: Key::T,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: CMD,
            }],
            modifiers: CMD,
            ..Default::default()
        };
        let c = Context {
            list: true,
            blocked: true,
            view: ViewMode::Details,
            cols: 1,
            typing: false,
        };
        let _ = ctx.run_ui(input, |ui| out = Some(read(ui.ctx(), &c)));
        assert!(!out.unwrap().new_tab);
    }
}
