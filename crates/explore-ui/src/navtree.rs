//! The left pane: favorites, and a lazily expanding tree of the disks.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align, Align2, Color32, CursorIcon, FontId, Rect, Sense, Shape, Stroke, StrokeKind, pos2,
    vec2,
};
use explore_platform::{IconSpec, Places};

use crate::dnd::{DropTargets, TargetKind};
use crate::icons::IconCache;
use crate::subdirs::{SubState, SubdirCache};

const ROW_HEIGHT: f32 = 24.0;
const INDENT: f32 = 14.0;
const ICON_SIZE: f32 = 16.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Chevron {
    None,
    Collapsed,
    Expanded,
}

/// How to draw one row.
struct RowStyle {
    depth: usize,
    selected: bool,
    /// "Show in Sidebar" pointed at this row: outlined, distinct from `selected` (which means
    /// "this is the open folder").
    highlighted: bool,
    chevron: Chevron,
    /// The row can be dragged (a favorite being reordered).
    draggable: bool,
    /// Draw it faded (it is the row being dragged).
    dim: bool,
}

struct RowResult {
    rect: Rect,
    clicked: bool,
    chevron_clicked: bool,
    /// Where the row was right-clicked.
    secondary: Option<egui::Pos2>,
    middle: bool,
    drag_started: bool,
}

/// What the user did in the sidebar this frame.
#[derive(Default)]
pub struct NavOutput {
    /// A folder to open here.
    pub go: Option<PathBuf>,
    /// A folder to open in a new tab (middle-click).
    pub new_tab: Option<PathBuf>,
    /// A folder that was right-clicked, and where.
    pub context: Option<(PathBuf, egui::Pos2)>,
    /// A favorite was dragged to a new place: `(its index, the slot it was dropped into)`,
    /// where slot 0 is above the first favorite and slot `len` is below the last.
    pub reorder: Option<(usize, usize)>,
}

impl NavOutput {
    fn record(&mut self, row: &RowResult, path: &Path) {
        if row.clicked {
            self.go = Some(path.to_path_buf());
        }
        if row.middle {
            self.new_tab = Some(path.to_path_buf());
        }
        if let Some(pos) = row.secondary {
            self.context = Some((path.to_path_buf(), pos));
        }
    }
}

#[derive(Default)]
pub struct NavTree {
    expanded: HashSet<PathBuf>,
    /// The favorite currently being dragged to a new place.
    dragging: Option<PathBuf>,
    /// Set by "Show in Sidebar"; outlined until the user clicks a row in the tree.
    highlighted: Option<PathBuf>,
    /// Set alongside `highlighted`: scrolled into view the next time its row is drawn, then
    /// cleared. Kept pending across frames (not one-shot) because an ancestor's subfolder
    /// listing may still be loading, so the row may not exist yet on the frame this is set.
    scroll_to: Option<PathBuf>,
    /// Where each favorite row was drawn last frame (tests aim their mouse with this).
    #[cfg(test)]
    pub(crate) favorite_rows: Vec<(PathBuf, Rect)>,
}

/// Everything the tree reads or updates while drawing.
pub struct NavCtx<'a> {
    pub places: &'a Places,
    pub cache: &'a mut SubdirCache,
    pub icons: &'a mut IconCache,
    pub current: &'a Path,
    pub show_hidden: bool,
    pub targets: &'a mut DropTargets,
}

impl NavTree {
    /// Expand every ancestor of `dir` so the current folder is visible in the tree.
    pub fn reveal(&mut self, dir: &Path, cache: &mut SubdirCache) {
        for ancestor in dir.ancestors().skip(1) {
            self.expanded.insert(ancestor.to_path_buf());
            cache.request(ancestor);
        }
    }

    /// "Show in Sidebar": expand `path`'s ancestors, then scroll to and outline its own row
    /// once drawn (possibly a few frames from now, if a listing is still loading).
    pub fn reveal_and_highlight(&mut self, path: &Path, cache: &mut SubdirCache) {
        self.reveal(path, cache);
        self.highlighted = Some(path.to_path_buf());
        self.scroll_to = Some(path.to_path_buf());
    }

    /// Drop a "Show in Sidebar" highlight, if any (navigating anywhere releases it, not just
    /// clicking a row in the tree itself).
    pub fn dismiss_highlight(&mut self) {
        self.highlighted = None;
    }

    /// Open `path` in the tree (spring-loaded folders).
    pub fn expand(&mut self, path: &Path, cache: &mut SubdirCache) {
        self.expanded.insert(path.to_path_buf());
        cache.refresh(path);
    }

    /// Draw the pane. Returns the folder the user clicked, if any.
    pub fn show(&mut self, ui: &mut egui::Ui, n: &mut NavCtx<'_>) -> NavOutput {
        let mut out = NavOutput::default();
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                section_header(ui, "Favorites");
                let mut rows: Vec<(PathBuf, Rect)> = Vec::new();
                for place in &n.places.favorites {
                    let icon =
                        n.icons
                            .get(ui.ctx(), &IconSpec::Path(place.path.clone()), ICON_SIZE);
                    let selected = place.path == n.current;
                    let highlighted = self.highlighted.as_deref() == Some(&place.path);
                    let dim = self.dragging.as_ref() == Some(&place.path);
                    let style = RowStyle {
                        depth: 0,
                        selected,
                        highlighted,
                        chevron: Chevron::None,
                        draggable: true,
                        dim,
                    };
                    let row = draw_row(ui, &place.name, icon, style);
                    // Files can be dropped on a favorite too.
                    n.targets.add(row.rect, &place.path, TargetKind::Tree);
                    out.record(&row, &place.path);
                    self.after_draw(ui, &place.path, &row);
                    if row.drag_started {
                        self.dragging = Some(place.path.clone());
                    }
                    rows.push((place.path.clone(), row.rect));
                }
                self.reorder(ui, &rows, &mut out);
                #[cfg(test)]
                {
                    self.favorite_rows = rows;
                }

                ui.add_space(10.0);
                section_header(ui, "Locations");
                for place in &n.places.locations {
                    self.node(ui, n, 0, &place.name, &place.path, true, &mut out);
                }
            });
        out
    }

    /// Whether a favorite is being dragged to a new place.
    pub fn is_dragging(&self) -> bool {
        self.dragging.is_some()
    }

    /// Abandon a favorite drag (Escape): nothing moves.
    pub fn cancel_drag(&mut self) {
        self.dragging = None;
    }

    /// The folder "Show in Sidebar" last pointed at, if its highlight hasn't been dismissed
    /// yet by the user clicking a row.
    #[cfg(test)]
    pub(crate) fn highlighted(&self) -> Option<&PathBuf> {
        self.highlighted.as_ref()
    }

    /// Whether a "Show in Sidebar" scroll is still waiting for its row to be drawn (e.g. an
    /// ancestor's listing hasn't loaded yet).
    #[cfg(test)]
    pub(crate) fn scroll_pending(&self) -> Option<&PathBuf> {
        self.scroll_to.as_ref()
    }

    /// Whether `path` is expanded — i.e. its children are shown (and, for a folder further
    /// down, on their way to being reachable). Independent of anything actually having
    /// loaded yet.
    #[cfg(test)]
    pub(crate) fn is_expanded(&self, path: &Path) -> bool {
        self.expanded.contains(path)
    }

    /// Scrolls to `path`'s row if it's the pending "Show in Sidebar" target, and drops the
    /// highlight once the user clicks a row (any row) in the tree normally again.
    fn after_draw(&mut self, ui: &egui::Ui, path: &Path, row: &RowResult) {
        if self.scroll_to.as_deref() == Some(path) {
            ui.scroll_to_rect(row.rect, Some(Align::Center));
            self.scroll_to = None;
        }
        if row.clicked {
            self.highlighted = None;
        }
    }

    /// While a favorite is being dragged: show where it would land, and report the move
    /// when the mouse is released.
    fn reorder(&mut self, ui: &egui::Ui, rows: &[(PathBuf, Rect)], out: &mut NavOutput) {
        let Some(dragging) = self.dragging.clone() else {
            return;
        };
        let Some(from) = rows.iter().position(|(p, _)| *p == dragging) else {
            self.dragging = None; // it was unpinned or removed mid-drag
            return;
        };
        let (pos, released) = ui.input(|i| (i.pointer.interact_pos(), i.pointer.any_released()));
        if released && pos.is_none() {
            self.dragging = None;
            return;
        }
        let Some(pos) = pos else { return };
        // The slot is the gap the pointer is in: how many rows lie wholly above it.
        let slot = rows.iter().filter(|(_, r)| r.center().y < pos.y).count();
        let y = if slot == 0 {
            rows[0].1.top()
        } else {
            rows[slot - 1].1.bottom()
        };
        let (left, right) = (rows[0].1.left() + 4.0, rows[0].1.right() - 4.0);
        let accent = ui.visuals().selection.stroke.color;
        ui.painter()
            .line_segment([pos2(left, y), pos2(right, y)], Stroke::new(2.0, accent));
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
        if released {
            out.reorder = Some((from, slot));
            self.dragging = None;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn node(
        &mut self,
        ui: &mut egui::Ui,
        n: &mut NavCtx<'_>,
        depth: usize,
        name: &str,
        path: &Path,
        is_root: bool,
        out: &mut NavOutput,
    ) {
        let expanded = self.expanded.contains(path);
        if expanded {
            n.cache.request(path); // no-op when already loaded or loading
        }
        let state = if expanded {
            n.cache.get(path).cloned()
        } else {
            None
        };
        let known_empty = matches!(n.cache.get(path), Some(SubState::Ready(v)) if v.is_empty());
        let chevron = match (known_empty, expanded) {
            (true, _) => Chevron::None,
            (false, true) => Chevron::Expanded,
            (false, false) => Chevron::Collapsed,
        };

        let spec = if is_root {
            IconSpec::Path(path.to_path_buf())
        } else {
            IconSpec::Folder
        };
        let icon = n.icons.get(ui.ctx(), &spec, ICON_SIZE);
        let style = RowStyle {
            depth,
            selected: path == n.current,
            highlighted: self.highlighted.as_deref() == Some(path),
            chevron,
            draggable: false,
            dim: false,
        };
        let row = draw_row(ui, name, icon, style);
        n.targets.add(row.rect, path, TargetKind::Tree);
        self.after_draw(ui, path, &row);
        if row.chevron_clicked {
            if expanded {
                self.expanded.remove(path);
            } else {
                self.expanded.insert(path.to_path_buf());
                // Re-list on every expand so new folders show up.
                n.cache.refresh(path);
            }
        }
        out.record(&row, path);

        match state {
            Some(SubState::Ready(subs)) => {
                for sub in subs {
                    if n.show_hidden || !sub.hidden {
                        self.node(ui, n, depth + 1, &sub.name, &sub.path, false, out);
                    }
                }
            }
            Some(SubState::Loading) => note(ui, depth + 1, "Loading…"),
            Some(SubState::Failed(_)) => note(ui, depth + 1, "Can't be opened"),
            None => {}
        }
    }
}

fn section_header(ui: &mut egui::Ui, text: &str) {
    ui.add_space(4.0);
    ui.label(egui::RichText::new(text).small().weak());
    ui.add_space(2.0);
}

fn note(ui: &mut egui::Ui, depth: usize, text: &str) {
    ui.horizontal(|ui| {
        ui.add_space(6.0 + (depth as f32 + 1.0) * INDENT + ICON_SIZE);
        ui.label(egui::RichText::new(text).small().weak());
    });
}

fn draw_row(
    ui: &mut egui::Ui,
    label: &str,
    icon: Option<egui::TextureId>,
    style: RowStyle,
) -> RowResult {
    let RowStyle {
        depth,
        selected,
        highlighted,
        chevron,
        draggable,
        dim,
    } = style;
    let sense = if draggable {
        Sense::click_and_drag()
    } else {
        Sense::click()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), sense);
    let base_x = rect.left() + 6.0 + depth as f32 * INDENT;
    let chevron_rect =
        Rect::from_center_size(pos2(base_x + 6.0, rect.center().y), vec2(16.0, 20.0));
    let chevron_clicked = chevron != Chevron::None
        && ui
            .interact(chevron_rect, response.id.with("chevron"), Sense::click())
            .clicked();

    if ui.is_rect_visible(rect) {
        let visuals = ui.visuals();
        let mut painter = ui.painter_at(rect);
        if dim {
            painter.set_opacity(0.4); // the row being dragged
        }
        if selected {
            painter.rect_filled(rect, 4.0, visuals.selection.bg_fill);
        } else if response.hovered() {
            painter.rect_filled(rect, 4.0, visuals.widgets.hovered.weak_bg_fill);
        }
        if highlighted && !selected {
            // Outlined, not filled: distinct from `selected` ("this is the open folder") —
            // this one is just where "Show in Sidebar" pointed.
            painter.rect(
                rect,
                4.0,
                Color32::TRANSPARENT,
                Stroke::new(1.5, visuals.selection.stroke.color),
                StrokeKind::Inside,
            );
        }
        if chevron != Chevron::None {
            let c = chevron_rect.center();
            let color = visuals.weak_text_color();
            let points = if chevron == Chevron::Expanded {
                vec![
                    pos2(c.x - 4.0, c.y - 2.0),
                    pos2(c.x + 4.0, c.y - 2.0),
                    pos2(c.x, c.y + 3.0),
                ]
            } else {
                vec![
                    pos2(c.x - 2.0, c.y - 4.0),
                    pos2(c.x - 2.0, c.y + 4.0),
                    pos2(c.x + 3.0, c.y),
                ]
            };
            painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
        }
        let icon_left = base_x + 18.0;
        if let Some(id) = icon {
            let icon_rect = Rect::from_min_size(
                pos2(icon_left, rect.center().y - ICON_SIZE / 2.0),
                vec2(ICON_SIZE, ICON_SIZE),
            );
            painter.image(
                id,
                icon_rect,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                egui::Color32::WHITE,
            );
        }
        painter.text(
            pos2(icon_left + ICON_SIZE + 6.0, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            FontId::proportional(13.5),
            visuals.text_color(),
        );
    }
    RowResult {
        rect,
        clicked: response.clicked() && !chevron_clicked,
        chevron_clicked,
        secondary: response
            .secondary_clicked()
            .then(|| response.interact_pointer_pos().unwrap_or(rect.center())),
        middle: response.middle_clicked() && !chevron_clicked,
        drag_started: response.drag_started(),
    }
}
