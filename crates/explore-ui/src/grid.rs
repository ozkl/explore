//! The icon view: a wrapping grid of large icons (thumbnails for pictures) with names.

use eframe::egui::{
    self, Color32, FontId, Rect, ScrollArea, Sense, UiBuilder, pos2, text::LayoutJob, vec2,
};
use explore_core::entry::FileEntry;
use explore_platform::Platform;

use crate::browser::Browser;
use crate::details::{
    ContextRequest, DetailsInput, DetailsOutput, RenameEdit, RenameOutcome, rename_box,
};
use crate::dnd::TargetKind;
use crate::icons::{IconCache, ThumbCache, spec_for};

const CELL_W: f32 = 104.0;
const CELL_H: f32 = 116.0;
const ICON: f32 = 52.0;
const THUMB: f32 = 72.0;
const CUT_OPACITY: f32 = 0.45;

struct Cell {
    response: egui::Response,
    rename: Option<RenameOutcome>,
}

pub fn show(
    ui: &mut egui::Ui,
    browser: &mut Browser,
    icons: &mut IconCache,
    thumbs: &mut ThumbCache,
    mut input: DetailsInput<'_>,
) -> DetailsOutput {
    let ctx = ui.ctx().clone();
    input.targets.add(
        ui.available_rect_before_wrap(),
        browser.dir(),
        TargetKind::Background,
    );
    let width = ui.available_width();
    let cols = (((width - 12.0) / CELL_W).floor() as usize).max(1);
    browser.set_grid_cols(cols);
    let count = browser.len();
    let scroll_to = browser.take_scroll_request();
    let scroll_fraction = browser.take_scroll_fraction();
    let view_height = browser.view_height();

    let (mut clicked, mut opened, mut drag_started, mut middle) = (None, None, None, None);
    let mut context = None;
    let mut rename_outcome = None;
    let mut any_hovered = false;

    // Rows are laid out by the scroll area using *this* ui's spacing, so it must be zero here
    // (not only inside the closure) or the virtual and drawn row positions drift apart.
    ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
    let mut scroll_area = ScrollArea::vertical().auto_shrink(false);
    if scroll_to.is_none()
        && let Some(fraction) = scroll_fraction
    {
        // Restore a remembered position: the fraction of the scrollable distance.
        let viewport = if view_height > 0.0 {
            view_height
        } else {
            300.0
        };
        let max = (count.div_ceil(cols) as f32 * CELL_H - viewport).max(0.0);
        scroll_area = scroll_area.vertical_scroll_offset(fraction * max);
    }
    let area = scroll_area.show_rows(ui, CELL_H, count.div_ceil(cols), |ui, range| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        if let Some(index) = scroll_to {
            // The cell may not be drawn (rows are virtualized), so scroll by computed position.
            let top =
                ui.cursor().top() - range.start as f32 * CELL_H + (index / cols) as f32 * CELL_H;
            ui.scroll_to_rect(
                Rect::from_min_size(pos2(ui.min_rect().left(), top), vec2(width, CELL_H)),
                None,
            );
        }
        for row in range {
            ui.horizontal(|ui| {
                for col in 0..cols {
                    let i = row * cols + col;
                    let Some(entry) = browser.entry(i) else { break };
                    let renaming = input.rename.as_ref().is_some_and(|r| r.path == entry.path);
                    let cell = draw_cell(
                        ui,
                        &ctx,
                        entry,
                        browser.is_selected(&entry.path),
                        (input.is_cut)(&entry.path),
                        icons,
                        thumbs,
                        input.rename.as_deref_mut().filter(|r| r.path == entry.path),
                        input.platform,
                    );
                    if cell.rename.is_some() {
                        rename_outcome = cell.rename;
                    }
                    let r = &cell.response;
                    any_hovered |= r.hovered();
                    if entry.is_folder() {
                        input.targets.add(r.rect, &entry.path, TargetKind::Row);
                    }
                    if r.secondary_clicked() {
                        context = Some(ContextRequest {
                            row: Some(i),
                            pos: r.interact_pointer_pos().unwrap_or(r.rect.center()),
                        });
                    }
                    if r.middle_clicked() && entry.is_folder() {
                        middle = Some(i);
                    }
                    if !renaming {
                        if r.drag_started() {
                            drag_started = Some(i);
                        }
                        if r.clicked() {
                            clicked = Some(i);
                        }
                        if r.double_clicked() {
                            opened = Some(i);
                        }
                    }
                }
            });
        }
    });

    let scrollable = (area.content_size.y - area.inner_rect.height()).max(0.0);
    let fraction = if scrollable > 0.0 {
        area.state.offset.y / scrollable
    } else {
        0.0
    };
    browser.report_scroll(fraction, area.inner_rect.height());

    // A click on something drawn over the grid (a menu, a dialog) isn't a click on its
    // empty space.
    let list_layer = ui.layer_id();
    let visible_area = area.inner_rect.intersect(ui.clip_rect());
    let over = ctx
        .input(|i| i.pointer.interact_pos())
        .is_some_and(|p| visible_area.contains(p) && ctx.layer_id_at(p) == Some(list_layer));
    let (command, shift, blank_click, blank_context) = ctx.input(|i| {
        (
            i.modifiers.command,
            i.modifiers.shift,
            i.pointer.primary_clicked() && over,
            i.pointer
                .secondary_clicked()
                .then(|| i.pointer.interact_pos())
                .flatten()
                .filter(|_| over),
        )
    });
    if let Some(pos) = blank_context
        && !any_hovered
        && context.is_none()
    {
        context = Some(ContextRequest { row: None, pos });
    }
    if let Some(i) = clicked {
        browser.click(i, command, shift);
    } else if blank_click && !any_hovered && rename_outcome.is_none() {
        browser.clear_selection();
    }
    if let Some(i) = opened {
        browser.open(i);
    }
    DetailsOutput {
        rename: rename_outcome,
        drag_started,
        context,
        middle_clicked: middle,
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_cell(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    entry: &FileEntry,
    selected: bool,
    dim: bool,
    icons: &mut IconCache,
    thumbs: &mut ThumbCache,
    rename: Option<&mut RenameEdit>,
    platform: &dyn Platform,
) -> Cell {
    let (rect, response) = ui.allocate_exact_size(vec2(CELL_W, CELL_H), Sense::click_and_drag());
    let visuals = ui.visuals().clone();
    let painter = ui.painter_at(rect);
    if selected {
        painter.rect_filled(rect.shrink(3.0), 6.0, visuals.selection.bg_fill);
    } else if response.hovered() {
        painter.rect_filled(rect.shrink(3.0), 6.0, visuals.widgets.hovered.weak_bg_fill);
    }
    let tint = if dim {
        Color32::WHITE.gamma_multiply(CUT_OPACITY)
    } else {
        Color32::WHITE
    };

    // The picture: a thumbnail if there is one, else the file-type icon.
    let top = rect.top() + 10.0;
    let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
    if let Some((id, size)) = thumbs.get(ctx, entry, THUMB) {
        let scale = (THUMB / size.x.max(size.y)).min(1.0);
        let shown = size * scale;
        let at = Rect::from_center_size(pos2(rect.center().x, top + THUMB / 2.0), shown);
        painter.image(id, at, uv, tint);
    } else if let Some(id) = icons.get(ctx, &spec_for(entry), ICON) {
        let at = Rect::from_center_size(pos2(rect.center().x, top + THUMB / 2.0), vec2(ICON, ICON));
        painter.image(id, at, uv, tint);
    }

    // The name: up to two lines, ellipsized.
    let mut outcome = None;
    let name_top = top + THUMB + 6.0;
    match rename {
        Some(edit) => {
            let name_rect =
                Rect::from_min_size(pos2(rect.left() + 4.0, name_top), vec2(CELL_W - 8.0, 24.0));
            let mut child = ui.new_child(UiBuilder::new().max_rect(name_rect));
            outcome = rename_box(&mut child, edit, platform);
        }
        None => {
            let mut color = if entry.hidden {
                visuals.weak_text_color()
            } else {
                visuals.text_color()
            };
            if dim {
                color = color.gamma_multiply(CUT_OPACITY);
            }
            let mut job = LayoutJob::simple(
                entry.name.clone(),
                FontId::proportional(12.5),
                color,
                CELL_W - 12.0,
            );
            job.wrap.max_rows = 2;
            job.wrap.break_anywhere = true;
            let galley = painter.layout_job(job);
            let x = rect.center().x - galley.size().x / 2.0;
            painter.galley(pos2(x, name_top), galley, color);
        }
    }
    Cell {
        response,
        rename: outcome,
    }
}
