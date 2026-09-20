//! Runs a drag from start to finish: drags started in our list, files arriving from other
//! apps, the hand-off to a native drag when the pointer leaves the window, and the
//! feedback (ghost, highlight, cursor). It reports what should happen as [`Intent`]s.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align2, Color32, Context, CursorIcon, Id, Key, LayerId, Modifiers as EguiMods, Order,
    Pos2, RawInput, Stroke, StrokeKind, pos2, vec2,
};
use explore_core::dnd::{
    DropCheck, DropEffect, DropEffects, Modifiers, check_drop, resolve_effect,
};
use explore_core::ops::TransferKind;
use explore_platform::{DragOutcome, HasWindowHandle, IconSpec, Platform};

use crate::Repaint;
use crate::dnd::{DropTargets, Origin, Session, Spring, Target, TargetKind};
use crate::icons::{self, IconCache};

/// While a drag is in flight the pointer is polled, so keep frames coming.
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// What the app should do as a result of the drag.
#[derive(Debug, PartialEq)]
pub enum Intent {
    Navigate(PathBuf),
    Expand(PathBuf),
    Transfer {
        paths: Vec<PathBuf>,
        dest: PathBuf,
        kind: TransferKind,
    },
    /// Something happened outside our control (a native drag ended): re-list.
    Refresh,
    Notice(String),
    Error(String),
}

pub struct DragController {
    platform: Arc<dyn Platform>,
    repaint: Repaint,
    pub targets: DropTargets,
    session: Option<Session>,
    /// A native drag session (started by us) is running; AppKit owns the mouse.
    native_active: bool,
    native_tx: Sender<DragOutcome>,
    native_rx: Receiver<DragOutcome>,
    /// The native drag swallowed the mouse-up; tell egui the button was released.
    inject_release: bool,
    last_pointer: Pos2,
}

impl DragController {
    pub fn new(platform: Arc<dyn Platform>, repaint: Repaint) -> Self {
        let (native_tx, native_rx) = mpsc::channel();
        Self {
            platform,
            repaint,
            targets: DropTargets::default(),
            session: None,
            native_active: false,
            native_tx,
            native_rx,
            inject_release: false,
            last_pointer: Pos2::ZERO,
        }
    }

    pub fn is_active(&self) -> bool {
        self.session.is_some() || self.native_active
    }

    /// A row drag began in the list.
    pub fn start_internal(&mut self, paths: Vec<PathBuf>) {
        if !self.is_active() && !paths.is_empty() {
            self.session = Some(Session::new(Origin::Internal, paths));
        }
    }

    /// Tell egui the mouse button came up after a native drag swallowed the event.
    pub fn raw_input_hook(&mut self, raw: &mut RawInput) {
        if std::mem::take(&mut self.inject_release) {
            raw.events.push(egui::Event::PointerButton {
                pos: self.last_pointer,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: EguiMods::NONE,
            });
        }
    }

    fn verdict(
        &self,
        paths: &[PathBuf],
        target: &Path,
        mods: Modifiers,
    ) -> (DropEffect, DropCheck) {
        let same_volume = paths
            .first()
            .is_some_and(|p| self.platform.same_volume(p, target));
        let effect = resolve_effect(DropEffects::COPY | DropEffects::MOVE, same_volume, mods);
        (effect, check_drop(paths, target, effect))
    }

    /// One frame of drag handling. Call before the panels draw, so registrations made
    /// while drawing land in the new frame's set.
    pub fn update(
        &mut self,
        ctx: &Context,
        window: Option<&dyn HasWindowHandle>,
        icons: &mut IconCache,
        current_dir: &Path,
    ) -> Vec<Intent> {
        let mut out = Vec::new();
        let now = Instant::now();

        while let Ok(outcome) = self.native_rx.try_recv() {
            self.native_active = false;
            self.inject_release = true;
            out.push(Intent::Refresh);
            if let DragOutcome::Dropped(effect) = outcome {
                let verb = match effect {
                    DropEffect::Move => "Moved",
                    DropEffect::Copy => "Copied",
                    DropEffect::Link => "Linked",
                    DropEffect::None => "Dropped",
                };
                out.push(Intent::Notice(format!("{verb} by the destination")));
            }
            ctx.request_repaint();
        }
        if let Some(p) = ctx.input(|i| i.pointer.latest_pos()) {
            self.last_pointer = p;
        }

        // Files from another app (or our own native drag coming back) over the window.
        let (hovered, dropped, saw_drop) = ctx.input(|i| {
            let paths =
                |files: Vec<Option<PathBuf>>| files.into_iter().flatten().collect::<Vec<_>>();
            (
                paths(i.raw.hovered_files.iter().map(|f| f.path.clone()).collect()),
                paths(i.raw.dropped_files.iter().map(|f| f.path.clone()).collect()),
                !i.raw.dropped_files.is_empty(),
            )
        });
        if !hovered.is_empty() {
            match &mut self.session {
                Some(s) if s.origin == Origin::External => s.paths = hovered,
                _ => self.session = Some(Session::new(Origin::External, hovered)),
            }
        } else if self
            .session
            .as_ref()
            .is_some_and(|s| s.origin == Origin::External)
        {
            self.session = None; // dropped, or the drag left the window
        }

        // Last frame's registrations become the ones we hit-test against.
        self.targets.begin_frame(self.session.is_some());

        if saw_drop {
            out.extend(self.finish_external_drop(&dropped, window, current_dir));
        }

        if let Some(mut session) = self.session.take() {
            let keep = self.drive(ctx, window, icons, &mut session, now, &mut out);
            if keep {
                self.session = Some(session);
            }
        }
        out
    }

    fn external_pointer(&self, window: Option<&dyn HasWindowHandle>) -> Option<(Pos2, Modifiers)> {
        let p = window.and_then(|w| self.platform.pointer_state(w))?;
        Some((pos2(p.x, p.y), p.modifiers))
    }

    fn finish_external_drop(
        &mut self,
        dropped: &[PathBuf],
        window: Option<&dyn HasWindowHandle>,
        current_dir: &Path,
    ) -> Vec<Intent> {
        if dropped.is_empty() {
            return vec![Intent::Error(
                "That drop had no files (dragging from Photos or Mail isn't supported yet)".into(),
            )];
        }
        let (dest, mods) = match self.external_pointer(window) {
            Some((pos, mods)) => match self.targets.hit(pos) {
                Some(t) => (t.path.clone(), mods),
                None => return Vec::new(), // dropped on the toolbar or status bar
            },
            None => (current_dir.to_path_buf(), Modifiers::default()),
        };
        self.decide(dropped.to_vec(), dest, mods)
    }

    /// Turn a finished drop into an intent.
    fn decide(&self, paths: Vec<PathBuf>, dest: PathBuf, mods: Modifiers) -> Vec<Intent> {
        let (effect, check) = self.verdict(&paths, &dest, mods);
        match (check, effect) {
            (DropCheck::Ok, DropEffect::Move) => vec![Intent::Transfer {
                paths,
                dest,
                kind: TransferKind::Move,
            }],
            (DropCheck::Ok, DropEffect::Copy) => vec![Intent::Transfer {
                paths,
                dest,
                kind: TransferKind::Copy,
            }],
            (DropCheck::Invalid(why), _) => vec![Intent::Error(why.into())],
            _ => Vec::new(),
        }
    }

    /// Advance a live session one frame. Returns false when the drag has ended.
    fn drive(
        &mut self,
        ctx: &Context,
        window: Option<&dyn HasWindowHandle>,
        icons: &mut IconCache,
        session: &mut Session,
        now: Instant,
        out: &mut Vec<Intent>,
    ) -> bool {
        let internal = session.origin == Origin::Internal;
        let (pos, mods) = if internal {
            let (pos, m) = ctx.input(|i| (i.pointer.hover_pos(), i.modifiers));
            let mods = Modifiers {
                shift: m.shift,
                ctrl: m.ctrl,
                alt: m.alt,
                command: m.command,
            };
            (pos, mods)
        } else {
            match self.external_pointer(window) {
                Some((p, m)) => (Some(p), m),
                None => (None, Modifiers::default()),
            }
        };

        // Don't open a folder that is itself being dragged (or lies inside what is).
        let dragged = session.paths.clone();
        let openable = |p: &Path| {
            !matches!(
                check_drop(&dragged, p, DropEffect::Move),
                DropCheck::Invalid(_)
            )
        };
        match session.point_at(&self.targets, pos, now) {
            Some(Spring::Navigate(p)) if openable(&p) => out.push(Intent::Navigate(p)),
            Some(Spring::Expand(p)) if openable(&p) => out.push(Intent::Expand(p)),
            _ => {}
        }
        let over = session.target().cloned();
        let verdict = over
            .as_ref()
            .map(|t| (t, self.verdict(&session.paths, &t.path, mods)));

        if let Some((target, (effect, check))) = &verdict {
            paint_highlight(ctx, target, *check == DropCheck::Ok);
            if internal {
                ctx.set_cursor_icon(match (check, effect) {
                    (DropCheck::Invalid(_), _) => CursorIcon::NoDrop,
                    (_, DropEffect::Copy) => CursorIcon::Copy,
                    _ => CursorIcon::Grabbing,
                });
            }
        } else if internal {
            ctx.set_cursor_icon(CursorIcon::Grabbing);
        }
        if let Some(pos) = pos {
            let label = verdict
                .as_ref()
                .and_then(|(t, (e, c))| label_for(t, *e, *c));
            paint_ghost(ctx, icons, session, pos, label.as_deref());
        }

        // Keep frames coming: external drags give us no mouse events to react to.
        if internal {
            if let Some(due) = session.spring_due_in(now) {
                ctx.request_repaint_after(due.max(Duration::from_millis(16)));
            }
        } else {
            ctx.request_repaint_after(POLL_INTERVAL);
        }

        if !internal {
            return true;
        }

        if ctx.input_mut(|i| i.consume_key(EguiMods::NONE, Key::Escape)) {
            return false;
        }
        if ctx.input(|i| i.pointer.any_released()) {
            if let Some((target, _)) = &verdict {
                out.extend(self.decide(session.paths.clone(), target.path.clone(), mods));
            }
            return false;
        }
        self.maybe_hand_off(ctx, window, session, out)
    }

    /// The pointer left the window with the button down: continue as a native drag so the
    /// files can be dropped on Finder or any other app. Returns whether our session lives on.
    fn maybe_hand_off(
        &mut self,
        ctx: &Context,
        window: Option<&dyn HasWindowHandle>,
        session: &Session,
        out: &mut Vec<Intent>,
    ) -> bool {
        let (hover, down) = ctx.input(|i| (i.pointer.hover_pos(), i.pointer.primary_down()));
        let outside = hover.is_none_or(|p| !ctx.content_rect().contains(p));
        let Some(window) = window else { return true };
        if !(outside && down) {
            return true;
        }
        let (tx, repaint) = (self.native_tx.clone(), self.repaint.clone());
        let result = self.platform.start_drag_out(
            window,
            &session.paths,
            DropEffects::all(),
            Box::new(move |outcome| {
                let _ = tx.send(outcome);
                repaint();
            }),
        );
        match result {
            Ok(()) => self.native_active = true,
            Err(e) => out.push(Intent::Error(format!("Couldn't start the drag: {e}"))),
        }
        false
    }
}

fn label_for(target: &Target, effect: DropEffect, check: DropCheck) -> Option<String> {
    let name = target.path.file_name().map_or_else(
        || target.path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    );
    match (check, effect) {
        (DropCheck::Invalid(why), _) => Some(why.to_owned()),
        (DropCheck::Ok, DropEffect::Move) => Some(format!("Move to {name}")),
        (DropCheck::Ok, DropEffect::Copy) => Some(format!("Copy to {name}")),
        _ => None,
    }
}

fn paint_highlight(ctx: &Context, target: &Target, ok: bool) {
    let visuals = ctx.global_style().visuals.clone();
    let accent = if ok {
        visuals.selection.stroke.color
    } else {
        visuals.error_fg_color
    };
    let painter = ctx.layer_painter(LayerId::new(Order::Foreground, Id::new("drop-highlight")));
    let fill = if target.kind == TargetKind::Background {
        Color32::TRANSPARENT
    } else {
        accent.gamma_multiply(0.18)
    };
    painter.rect(
        target.rect,
        4.0,
        fill,
        Stroke::new(1.5, accent),
        StrokeKind::Inside,
    );
}

/// A label that follows the pointer: what's being dragged (for our own drags) and what
/// dropping here would do.
fn paint_ghost(
    ctx: &Context,
    icons: &mut IconCache,
    session: &Session,
    pos: Pos2,
    label: Option<&str>,
) {
    let internal = session.origin == Origin::Internal;
    if !internal && label.is_none() {
        return; // the OS already draws the dragged items
    }
    egui::Area::new(Id::new("drag-ghost"))
        .order(Order::Tooltip)
        .fixed_pos(pos + vec2(16.0, 16.0))
        .interactable(false)
        .pivot(Align2::LEFT_TOP)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                if internal {
                    ui.horizontal(|ui| {
                        if let Some(first) = session.paths.first() {
                            let id = icons.get(ctx, &IconSpec::Path(first.clone()), 16.0);
                            icons::draw(ui, id, 16.0);
                        }
                        let text = match session.paths.as_slice() {
                            [one] => one
                                .file_name()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into_owned(),
                            many => format!("{} items", many.len()),
                        };
                        ui.add(no_wrap(text));
                    });
                }
                if let Some(label) = label {
                    ui.add(no_wrap(egui::RichText::new(label).weak()));
                }
            });
        });
}

/// A label that never wraps. A floating box is laid out at last frame's size, so text
/// that grows between frames (moving to a target with a longer name) would otherwise be
/// squeezed onto several lines.
fn no_wrap(text: impl Into<egui::WidgetText>) -> egui::Label {
    egui::Label::new(text).wrap_mode(egui::TextWrapMode::Extend)
}
