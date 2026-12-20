//! The address bar: clickable breadcrumbs with sibling dropdowns, or an editable path.

use std::path::{Path, PathBuf};

use eframe::egui::{self, Align, Button, Id, Key, Layout, Sense, TextEdit, UiBuilder, vec2};
use explore_core::nav::{Crumb, breadcrumbs};
use explore_platform::{Places, Platform};

use crate::bar::{BAR_HEIGHT, paint_frame};
use crate::dnd::{DropTargets, TargetKind};
use crate::subdirs::{SubState, SubdirCache};
use crate::text_menu;

pub const BAR_ID: &str = "address-bar";

pub enum AddressAction {
    /// A crumb or dropdown entry was clicked.
    Go(PathBuf),
    /// The user typed a path and pressed Enter.
    Submit(String),
    /// Right-click: on a crumb (that folder) or the empty bar (the folder being viewed).
    Menu { path: PathBuf, pos: egui::Pos2 },
}

/// What the address bar reads and updates while drawing.
pub struct AddressCtx<'a> {
    pub places: &'a Places,
    pub cache: &'a mut SubdirCache,
    pub show_hidden: bool,
    pub targets: &'a mut DropTargets,
    pub platform: &'a dyn Platform,
}

#[derive(Default)]
pub struct AddressBar {
    editing: bool,
    text: String,
    focus_next: bool,
}

impl AddressBar {
    #[cfg(test)]
    pub fn is_editing(&self) -> bool {
        self.editing
    }

    #[cfg(test)]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Replace the text being edited, as typing would (tests).
    #[cfg(test)]
    pub fn set_text(&mut self, text: &str) {
        self.text = text.to_owned();
    }

    pub fn start_editing(&mut self, dir: &Path) {
        self.editing = true;
        self.focus_next = true;
        self.text = dir.display().to_string();
    }

    /// Back to breadcrumbs, dropping whatever was typed. The bar is shared by every tab, so
    /// text left over from another folder would otherwise stay on screen.
    pub fn stop_editing(&mut self) {
        self.editing = false;
        self.focus_next = false;
        self.text.clear();
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        dir: &Path,
        ctx: AddressCtx<'_>,
    ) -> Option<AddressAction> {
        let AddressCtx {
            places,
            cache,
            show_hidden,
            targets,
            platform,
        } = ctx;
        let (rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), BAR_HEIGHT), Sense::hover());
        // A fixed id so tests can find the bar.
        let bar = ui.interact(rect, Id::new(BAR_ID), Sense::click());
        paint_frame(ui, rect);

        // Left-aligned like Explorer; only when the path is too long do we right-align it
        // (and clip the left end) so the current folder stays visible.
        let overflow = !self.editing && crumbs_width(ui, dir, places) > rect.width() - 8.0;
        let layout = if overflow {
            Layout::right_to_left(Align::Center)
        } else {
            Layout::left_to_right(Align::Center)
        };
        let mut child = ui.new_child(
            UiBuilder::new()
                .max_rect(rect.shrink2(vec2(4.0, 2.0)))
                .layout(layout),
        );
        child.set_clip_rect(rect.shrink(1.0));

        if self.editing {
            self.edit(&mut child, platform)
        } else {
            let mut action = crumbs(
                &mut child,
                dir,
                places,
                cache,
                show_hidden,
                overflow,
                targets,
            );
            if action.is_none() && bar.clicked() {
                self.start_editing(dir);
            }
            if action.is_none() && bar.secondary_clicked() {
                action = bar.interact_pointer_pos().map(|pos| AddressAction::Menu {
                    path: dir.to_path_buf(),
                    pos,
                });
            }
            action
        }
    }

    fn edit(&mut self, ui: &mut egui::Ui, platform: &dyn Platform) -> Option<AddressAction> {
        let id = Id::new("address-edit");
        let response = ui.add(
            TextEdit::singleline(&mut self.text)
                .id(id)
                .frame(egui::Frame::NONE)
                .desired_width(f32::INFINITY)
                .vertical_align(Align::Center),
        );
        let menu = text_menu::attach(
            ui.ctx(),
            &response,
            id,
            &mut self.text,
            text_menu::Field {
                editable: true,
                single_line: true,
            },
            platform,
        );
        if self.focus_next {
            self.focus_next = false;
            response.request_focus();
            if let Some(mut state) = TextEdit::load_state(ui.ctx(), id) {
                let end = egui::text::CCursor::new(self.text.chars().count());
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        end,
                    )));
                state.store(ui.ctx(), id);
            }
        }
        // Clicking a menu entry hands focus to it; that isn't the user leaving the field.
        if response.lost_focus() && !menu.menu_open {
            self.editing = false;
            if ui.input(|i| i.key_pressed(Key::Enter)) {
                return Some(AddressAction::Submit(std::mem::take(&mut self.text)));
            }
        }
        None
    }
}

fn crumb_name<'a>(places: &'a Places, crumb: &'a Crumb) -> &'a str {
    places
        .locations
        .iter()
        .find(|l| l.path == crumb.path)
        .map_or(crumb.name.as_str(), |l| l.name.as_str())
}

/// Roughly how wide the breadcrumb row is, to decide whether it fits.
fn crumbs_width(ui: &egui::Ui, dir: &Path, places: &Places) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let spacing = ui.spacing();
    breadcrumbs(dir)
        .iter()
        .map(|c| {
            let text = ui
                .painter()
                .layout_no_wrap(
                    crumb_name(places, c).to_owned(),
                    font.clone(),
                    egui::Color32::WHITE,
                )
                .size()
                .x;
            let name_button = text + 2.0 * spacing.button_padding.x;
            let arrow_button = 22.0;
            name_button + arrow_button + 2.0 * spacing.item_spacing.x
        })
        .sum()
}

/// Draw each crumb followed by a `›` listing that folder's sub-folders. With `reverse`
/// the row is laid out right-to-left, so the order of the pieces is flipped.
fn crumbs(
    ui: &mut egui::Ui,
    dir: &Path,
    places: &Places,
    cache: &mut SubdirCache,
    show_hidden: bool,
    reverse: bool,
    targets: &mut DropTargets,
) -> Option<AddressAction> {
    let mut action = None;
    let chain = breadcrumbs(dir);
    let order: Vec<usize> = if reverse {
        (0..chain.len()).rev().collect()
    } else {
        (0..chain.len()).collect()
    };
    for i in order {
        let crumb = &chain[i];
        let name = crumb_name(places, crumb);
        if reverse {
            dropdown(ui, &crumb.path, cache, show_hidden, &mut action);
        }
        let name_button = ui.add(Button::new(name).frame_when_inactive(false));
        targets.add(name_button.rect, &crumb.path, TargetKind::Crumb);
        if name_button.clicked() {
            action = Some(AddressAction::Go(crumb.path.clone()));
        }
        if let Some(pos) = name_button
            .secondary_clicked()
            .then(|| name_button.interact_pointer_pos())
            .flatten()
        {
            action = Some(AddressAction::Menu {
                path: crumb.path.clone(),
                pos,
            });
        }
        if !reverse {
            dropdown(ui, &crumb.path, cache, show_hidden, &mut action);
        }
    }
    action
}

/// The `›` after a crumb: lists that folder's sub-folders.
fn dropdown(
    ui: &mut egui::Ui,
    parent: &Path,
    cache: &mut SubdirCache,
    show_hidden: bool,
    action: &mut Option<AddressAction>,
) {
    let button = ui.add(Button::new("›").frame_when_inactive(false).small());
    if button.clicked() {
        cache.refresh(parent);
    }
    egui::Popup::menu(&button).show(|ui| {
        ui.set_min_width(180.0);
        egui::ScrollArea::vertical()
            .max_height(320.0)
            .show(ui, |ui| match cache.get(parent) {
                Some(SubState::Ready(subs)) => {
                    let mut any = false;
                    for sub in subs.iter().filter(|s| show_hidden || !s.hidden) {
                        any = true;
                        if ui.button(&sub.name).clicked() {
                            *action = Some(AddressAction::Go(sub.path.clone()));
                        }
                    }
                    if !any {
                        ui.weak("No folders");
                    }
                }
                Some(SubState::Failed(_)) => {
                    ui.weak("Can't be opened");
                }
                _ => {
                    ui.weak("Loading…");
                }
            });
    });
}
