//! The details view: a virtualized, sortable, resizable table of the folder's contents.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use chrono::{DateTime, Local};
use eframe::egui::{
    self, Align, Id, Key, Label, Layout, RichText, Sense, Shape, TextEdit, WidgetInfo, WidgetType,
    pos2, vec2,
};
use egui_extras::{Column, TableBuilder};
use explore_core::entry::FileEntry;
use explore_core::listing::SortKey;
use explore_core::naming::stem_len;
use explore_core::nav::format_size;
use explore_platform::Platform;

use crate::browser::Browser;
use crate::dnd::{DropTargets, TargetKind};
use crate::icons::{self, IconCache};
use crate::text_menu;

const ROW_HEIGHT: f32 = 24.0;
const ICON_SIZE: f32 = 16.0;
/// How faded a cut item is drawn.
const CUT_OPACITY: f32 = 0.45;

/// An item being renamed in place.
pub struct RenameEdit {
    pub path: PathBuf,
    pub text: String,
    pub is_dir: bool,
    /// Grab keyboard focus (and select the name) the next time the box is drawn.
    pub focus: bool,
}

pub enum RenameOutcome {
    Commit(String),
    Cancel,
}

/// A right-click: on a row (`row` is its view index) or on the empty area.
pub struct ContextRequest {
    pub row: Option<usize>,
    pub pos: egui::Pos2,
}

pub struct DetailsOutput {
    pub rename: Option<RenameOutcome>,
    /// A row drag began on the row at this view index.
    pub drag_started: Option<usize>,
    pub context: Option<ContextRequest>,
    /// A row was middle-clicked (open in a new tab).
    pub middle_clicked: Option<usize>,
}

pub struct DetailsInput<'a> {
    /// Where drops can land; the list registers its folder rows and its background.
    pub targets: &'a mut DropTargets,
    /// Whether an item was cut and should be drawn faded.
    pub is_cut: &'a dyn Fn(&Path) -> bool,
    pub rename: Option<&'a mut RenameEdit>,
    pub platform: &'a dyn Platform,
    /// While searching: the folder searched, so results can show where they live.
    pub search_root: Option<&'a Path>,
}

pub fn show(
    ui: &mut egui::Ui,
    browser: &mut Browser,
    icons: &mut IconCache,
    mut input: DetailsInput<'_>,
) -> DetailsOutput {
    let ctx = ui.ctx().clone();
    input.targets.add(
        ui.available_rect_before_wrap(),
        browser.dir(),
        TargetKind::Background,
    );
    let sort = browser.sort();
    let scroll_to = browser.take_scroll_request();
    let scroll_fraction = browser.take_scroll_fraction();
    let view_height = browser.view_height();
    let ui_row_spacing = ui.spacing().item_spacing.y;

    let mut clicked = None;
    let mut opened = None;
    let mut drag_started = None;
    let mut context = None;
    let mut middle_clicked = None;
    let mut new_sort = None;
    let mut rename_outcome = None;
    let mut any_row_hovered = false;

    // Start the columns at widths that fit, so the table doesn't overflow a narrow panel.
    let avail = ui.available_width();
    let mut table = TableBuilder::new(ui)
        .resizable(true)
        .sense(Sense::click_and_drag())
        .cell_layout(Layout::left_to_right(Align::Center))
        .column(
            Column::initial((avail * 0.42).clamp(160.0, 340.0))
                .at_least(120.0)
                .clip(true),
        )
        .column(
            Column::initial((avail * 0.22).clamp(90.0, 150.0))
                .at_least(90.0)
                .clip(true),
        )
        .column(
            Column::initial((avail * 0.16).clamp(60.0, 130.0))
                .at_least(60.0)
                .clip(true),
        )
        .column(Column::remainder().at_least(60.0).clip(true));
    if let Some(row) = scroll_to {
        table = table.scroll_to_row(row, None);
    } else if let Some(fraction) = scroll_fraction {
        // Restore a remembered position: the fraction of the scrollable distance.
        let pitch = ROW_HEIGHT + ui_row_spacing;
        let viewport = if view_height > 0.0 {
            view_height
        } else {
            300.0
        };
        let max = (browser.len() as f32 * pitch - viewport).max(0.0);
        table = table.vertical_scroll_offset(fraction * max);
    }

    let output = table
        .header(26.0, |mut header| {
            for (label, key, right) in [
                ("Name", SortKey::Name, false),
                ("Date modified", SortKey::Modified, false),
                ("Type", SortKey::Type, false),
                ("Size", SortKey::Size, true),
            ] {
                header.col(|ui| {
                    // The whole cell is the button, not just its text. Half the gap between
                    // cells is included so no strip between two headers is dead; the resize
                    // handle on the border is created later, so it still wins there.
                    let cell = ui
                        .max_rect()
                        .expand2(vec2(ui.spacing().item_spacing.x / 2.0, 0.0));
                    let response = ui.interact(cell, header_id(label), Sense::click());
                    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
                    if response.clicked() {
                        new_sort = Some(sort.toggled(key));
                    }
                    let widgets = &ui.visuals().widgets;
                    let fill = if response.is_pointer_button_down_on() {
                        Some(widgets.active.weak_bg_fill)
                    } else if response.hovered() {
                        Some(widgets.hovered.weak_bg_fill)
                    } else {
                        None
                    };
                    if let Some(fill) = fill {
                        ui.painter().rect_filled(cell, 2.0, fill);
                    }

                    let layout = if right {
                        Layout::right_to_left(Align::Center)
                    } else {
                        Layout::left_to_right(Align::Center)
                    };
                    ui.with_layout(layout, |ui| {
                        ui.add_space(ui.spacing().button_padding.x);
                        // Not selectable, so it doesn't take the click meant for the cell.
                        ui.add(Label::new(RichText::new(label).strong()).selectable(false));
                        if sort.key == key {
                            sort_arrow(ui, sort.ascending);
                        }
                    });
                });
            }
        })
        .body(|body| {
            body.rows(ROW_HEIGHT, browser.len(), |mut row| {
                let i = row.index();
                let Some(entry) = browser.entry(i) else {
                    return;
                };
                let dim = (input.is_cut)(&entry.path);
                let renaming = input.rename.as_ref().is_some_and(|r| r.path == entry.path);
                row.set_selected(browser.is_selected(&entry.path));

                row.col(|ui| {
                    if dim {
                        ui.set_opacity(CUT_OPACITY);
                    }
                    match input.rename.as_deref_mut().filter(|r| r.path == entry.path) {
                        Some(edit) => {
                            let id = icons.get(&ctx, &icons::spec_for(entry), ICON_SIZE);
                            icons::draw(ui, id, ICON_SIZE);
                            ui.add_space(4.0);
                            rename_outcome = rename_box(ui, edit, input.platform);
                        }
                        None => name_cell(ui, &ctx, icons, entry, input.search_root),
                    }
                });
                row.col(|ui| {
                    if dim {
                        ui.set_opacity(CUT_OPACITY);
                    }
                    ui.add(Label::new(modified_text(entry.modified)).selectable(false));
                });
                row.col(|ui| {
                    if dim {
                        ui.set_opacity(CUT_OPACITY);
                    }
                    ui.add(Label::new(entry.type_label()).selectable(false).truncate());
                });
                row.col(|ui| {
                    if dim {
                        ui.set_opacity(CUT_OPACITY);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if !entry.is_folder() && !entry.is_package {
                            ui.add(Label::new(format_size(entry.size)).selectable(false));
                        }
                    });
                });

                let response = row.response();
                any_row_hovered |= response.hovered();
                if entry.is_folder() {
                    input
                        .targets
                        .add(response.rect, &entry.path, TargetKind::Row);
                }
                if response.secondary_clicked() {
                    context = Some(ContextRequest {
                        row: Some(i),
                        pos: response
                            .interact_pointer_pos()
                            .unwrap_or(response.rect.center()),
                    });
                }
                if response.middle_clicked() && entry.is_folder() {
                    middle_clicked = Some(i);
                }
                if !renaming {
                    if response.drag_started() {
                        drag_started = Some(i);
                    }
                    if response.clicked() {
                        clicked = Some(i);
                    }
                    if response.double_clicked() {
                        opened = Some(i);
                    }
                }
            });
        });

    let scrollable = (output.content_size.y - output.inner_rect.height()).max(0.0);
    let fraction = if scrollable > 0.0 {
        output.state.offset.y / scrollable
    } else {
        0.0
    };
    browser.report_scroll(fraction, output.inner_rect.height());

    // A click that lands on something drawn over the list (a menu, a dialog) is not a click
    // on the list's own empty space.
    let list_layer = ui.layer_id();
    // The table can be wider than its panel (fixed column widths), so its own rectangle may
    // extend under a neighbouring pane. Only the part actually on screen counts.
    let visible_body = output.inner_rect.intersect(ui.clip_rect());
    let over_body = ctx
        .input(|i| i.pointer.interact_pos())
        .is_some_and(|p| visible_body.contains(p) && ctx.layer_id_at(p) == Some(list_layer));
    let (command, shift, blank_click, blank_context) = ctx.input(|i| {
        (
            i.modifiers.command,
            i.modifiers.shift,
            i.pointer.primary_clicked() && over_body,
            i.pointer
                .secondary_clicked()
                .then(|| i.pointer.interact_pos())
                .flatten()
                .filter(|_| over_body),
        )
    });
    if let Some(pos) = blank_context
        && !any_row_hovered
        && context.is_none()
    {
        context = Some(ContextRequest { row: None, pos });
    }
    if let Some(spec) = new_sort {
        browser.set_sort(spec);
    }
    if let Some(i) = clicked {
        browser.click(i, command, shift);
    } else if blank_click && !any_row_hovered && rename_outcome.is_none() {
        browser.clear_selection();
    }
    if let Some(i) = opened {
        browser.open(i);
    }
    DetailsOutput {
        rename: rename_outcome,
        drag_started,
        context,
        middle_clicked,
    }
}

fn name_cell(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    icons: &mut IconCache,
    entry: &FileEntry,
    search_root: Option<&Path>,
) {
    let id = icons.get(ctx, &icons::spec_for(entry), ICON_SIZE);
    icons::draw(ui, id, ICON_SIZE);
    ui.add_space(4.0);
    let mut text = RichText::new(&entry.name);
    if entry.hidden {
        text = text.color(ui.visuals().weak_text_color());
    }
    ui.add(Label::new(text).selectable(false).truncate());
    if let Some(root) = search_root {
        let parent = entry.path.parent().unwrap_or(&entry.path);
        let shown = parent.strip_prefix(root).unwrap_or(parent);
        if !shown.as_os_str().is_empty() {
            ui.add(
                Label::new(RichText::new(shown.display().to_string()).small().weak())
                    .selectable(false)
                    .truncate(),
            );
        }
    }
}

/// The in-place rename box. Enter or clicking away commits, Escape cancels.
pub(crate) fn rename_box(
    ui: &mut egui::Ui,
    edit: &mut RenameEdit,
    platform: &dyn Platform,
) -> Option<RenameOutcome> {
    let id = Id::new("rename-edit");
    let response = ui.add(
        TextEdit::singleline(&mut edit.text)
            .id(id)
            .desired_width(f32::INFINITY),
    );
    let menu = text_menu::attach(
        ui.ctx(),
        &response,
        id,
        &mut edit.text,
        text_menu::Field {
            editable: true,
            single_line: true,
        },
        platform,
    );
    if edit.focus {
        edit.focus = false;
        response.request_focus();
        // Select the name but not the extension, like Explorer.
        if let Some(mut state) = TextEdit::load_state(ui.ctx(), id) {
            let end = stem_len(&edit.text, edit.is_dir);
            state
                .cursor
                .set_char_range(Some(egui::text::CCursorRange::two(
                    egui::text::CCursor::new(0),
                    egui::text::CCursor::new(end),
                )));
            state.store(ui.ctx(), id);
        }
    }
    // Clicking a menu entry hands focus to it; that isn't the user leaving the box.
    if response.lost_focus() && !menu.menu_open {
        return Some(if ui.input(|i| i.key_pressed(Key::Escape)) {
            RenameOutcome::Cancel
        } else {
            RenameOutcome::Commit(edit.text.clone())
        });
    }
    None
}

/// `2026-09-19 22:41`, in local time.
pub fn modified_text(t: Option<SystemTime>) -> String {
    t.map(|t| {
        DateTime::<Local>::from(t)
            .format("%Y-%m-%d %H:%M")
            .to_string()
    })
    .unwrap_or_default()
}

/// The id of a column header's clickable cell (fixed, so tests can find it).
pub(crate) fn header_id(label: &str) -> Id {
    Id::new(("details-header", label))
}

fn sort_arrow(ui: &mut egui::Ui, ascending: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
    let c = rect.center();
    let points = if ascending {
        vec![
            pos2(c.x - 4.0, c.y + 2.0),
            pos2(c.x + 4.0, c.y + 2.0),
            pos2(c.x, c.y - 3.0),
        ]
    } else {
        vec![
            pos2(c.x - 4.0, c.y - 2.0),
            pos2(c.x + 4.0, c.y - 2.0),
            pos2(c.x, c.y + 3.0),
        ]
    };
    ui.painter().add(Shape::convex_polygon(
        points,
        ui.visuals().weak_text_color(),
        egui::Stroke::NONE,
    ));
}
