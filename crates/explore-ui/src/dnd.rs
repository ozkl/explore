//! Drag & drop state: where things can be dropped, and what is being dragged. Widgets
//! register their rectangles as they draw; the drag session hit-tests the pointer against
//! last frame's rectangles. Works the same for drags started in the list and for files
//! dragged in from other apps.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use eframe::egui::{Pos2, Rect};

/// Hovering a folder this long while dragging opens it.
pub const SPRING_DELAY: Duration = Duration::from_millis(800);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetKind {
    /// The empty area of the file list: drops into the folder being viewed.
    Background,
    /// A folder row in the file list.
    Row,
    /// A sidebar favorite or tree node.
    Tree,
    /// A breadcrumb in the address bar.
    Crumb,
}

#[derive(Debug, Clone)]
pub struct Target {
    pub rect: Rect,
    pub path: PathBuf,
    pub kind: TargetKind,
}

/// Rectangles that accept drops. Widgets `add` while drawing (only while a drag is
/// active, so an idle app pays nothing); lookups use the previous frame's set.
#[derive(Default)]
pub struct DropTargets {
    enabled: bool,
    current: Vec<Target>,
    previous: Vec<Target>,
}

impl DropTargets {
    /// Start a frame. `enabled` says whether registrations are wanted this frame.
    pub fn begin_frame(&mut self, enabled: bool) {
        self.previous = std::mem::take(&mut self.current);
        self.enabled = enabled;
    }

    pub fn add(&mut self, rect: Rect, path: &Path, kind: TargetKind) {
        if self.enabled {
            self.current.push(Target {
                rect,
                path: path.to_path_buf(),
                kind,
            });
        }
    }

    /// The rectangle a path registered last frame (tests find rows this way).
    #[cfg(test)]
    pub fn rect_of(&self, path: &Path) -> Option<Rect> {
        self.previous
            .iter()
            .rev()
            .find(|t| t.path == path)
            .map(|t| t.rect)
    }

    /// The target under `pos`. Later registrations sit on top of earlier ones, so the
    /// list background (registered first) loses to a folder row drawn over it.
    pub fn hit(&self, pos: Pos2) -> Option<&Target> {
        self.previous.iter().rev().find(|t| t.rect.contains(pos))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Started from a row in our own list.
    Internal,
    /// Files being dragged in from another app (or our own drag coming back).
    External,
}

/// What hovering long enough should do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Spring {
    /// Open this folder in the list.
    Navigate(PathBuf),
    /// Expand this folder in the sidebar tree.
    Expand(PathBuf),
}

struct Hover {
    target: Target,
    since: Instant,
    sprung: bool,
}

pub struct Session {
    pub origin: Origin,
    pub paths: Vec<PathBuf>,
    hover: Option<Hover>,
}

impl Session {
    pub fn new(origin: Origin, paths: Vec<PathBuf>) -> Self {
        Self {
            origin,
            paths,
            hover: None,
        }
    }

    /// The target currently under the pointer.
    pub fn target(&self) -> Option<&Target> {
        self.hover.as_ref().map(|h| &h.target)
    }

    /// Update what the pointer is over. Returns a spring-load action when it has been
    /// over the same folder for [`SPRING_DELAY`] (once per hover).
    pub fn point_at(
        &mut self,
        targets: &DropTargets,
        pos: Option<Pos2>,
        now: Instant,
    ) -> Option<Spring> {
        let hit = pos.and_then(|p| targets.hit(p)).cloned();
        let Some(hit) = hit else {
            self.hover = None;
            return None;
        };
        match &mut self.hover {
            Some(h) if h.target.path == hit.path => h.target = hit, // same folder; rect may have moved
            _ => {
                self.hover = Some(Hover {
                    target: hit,
                    since: now,
                    sprung: false,
                });
            }
        }
        let h = self.hover.as_mut()?;
        if h.sprung
            || h.target.kind == TargetKind::Background
            || now.duration_since(h.since) < SPRING_DELAY
        {
            return None;
        }
        h.sprung = true;
        let path = h.target.path.clone();
        Some(match h.target.kind {
            TargetKind::Tree => Spring::Expand(path),
            _ => Spring::Navigate(path),
        })
    }

    /// How long until the pending spring-load fires, to schedule a repaint.
    pub fn spring_due_in(&self, now: Instant) -> Option<Duration> {
        let h = self.hover.as_ref()?;
        (!h.sprung && h.target.kind != TargetKind::Background)
            .then(|| SPRING_DELAY.saturating_sub(now.duration_since(h.since)))
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::{pos2, vec2};

    use super::*;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(pos2(x, y), vec2(w, h))
    }

    /// A frame's worth of registrations, then a new frame so they become "previous".
    fn frame(regs: &[(Rect, &str, TargetKind)]) -> DropTargets {
        let mut t = DropTargets::default();
        t.begin_frame(true);
        for (r, p, k) in regs {
            t.add(*r, Path::new(p), *k);
        }
        t.begin_frame(true);
        t
    }

    #[test]
    fn the_topmost_registration_wins() {
        let t = frame(&[
            (rect(0.0, 0.0, 100.0, 100.0), "/bg", TargetKind::Background),
            (rect(10.0, 10.0, 50.0, 20.0), "/bg/row", TargetKind::Row),
        ]);
        assert_eq!(t.hit(pos2(20.0, 15.0)).unwrap().path, Path::new("/bg/row"));
        assert_eq!(t.hit(pos2(80.0, 80.0)).unwrap().path, Path::new("/bg"));
        assert!(t.hit(pos2(200.0, 200.0)).is_none());
    }

    #[test]
    fn nothing_is_registered_while_no_drag_is_active() {
        let mut t = DropTargets::default();
        t.begin_frame(false);
        t.add(rect(0.0, 0.0, 10.0, 10.0), Path::new("/x"), TargetKind::Row);
        t.begin_frame(false);
        assert!(t.hit(pos2(5.0, 5.0)).is_none());
    }

    #[test]
    fn lookups_use_the_previous_frame() {
        let mut t = DropTargets::default();
        t.begin_frame(true);
        t.add(rect(0.0, 0.0, 10.0, 10.0), Path::new("/x"), TargetKind::Row);
        assert!(
            t.hit(pos2(5.0, 5.0)).is_none(),
            "this frame's rects aren't visible yet"
        );
        t.begin_frame(true);
        assert!(t.hit(pos2(5.0, 5.0)).is_some());
    }

    fn session() -> Session {
        Session::new(Origin::Internal, vec![PathBuf::from("/src/f")])
    }

    #[test]
    fn hovering_a_folder_long_enough_springs_once() {
        let t = frame(&[(rect(0.0, 0.0, 50.0, 20.0), "/a/dir", TargetKind::Row)]);
        let mut s = session();
        let t0 = Instant::now();
        let p = Some(pos2(5.0, 5.0));
        assert_eq!(s.point_at(&t, p, t0), None);
        assert_eq!(s.point_at(&t, p, t0 + SPRING_DELAY / 2), None);
        assert_eq!(
            s.point_at(&t, p, t0 + SPRING_DELAY),
            Some(Spring::Navigate("/a/dir".into()))
        );
        assert_eq!(
            s.point_at(&t, p, t0 + SPRING_DELAY * 3),
            None,
            "fires once per hover"
        );
    }

    #[test]
    fn moving_to_another_target_restarts_the_timer() {
        let t = frame(&[
            (rect(0.0, 0.0, 50.0, 20.0), "/a", TargetKind::Row),
            (rect(0.0, 30.0, 50.0, 20.0), "/b", TargetKind::Row),
        ]);
        let mut s = session();
        let t0 = Instant::now();
        s.point_at(&t, Some(pos2(5.0, 5.0)), t0);
        s.point_at(
            &t,
            Some(pos2(5.0, 35.0)),
            t0 + SPRING_DELAY - Duration::from_millis(10),
        );
        assert_eq!(
            s.point_at(
                &t,
                Some(pos2(5.0, 35.0)),
                t0 + SPRING_DELAY + Duration::from_millis(10)
            ),
            None,
            "the timer restarted when the pointer moved to /b"
        );
        assert_eq!(s.target().unwrap().path, Path::new("/b"));
    }

    #[test]
    fn tree_nodes_expand_and_the_background_never_springs() {
        let t = frame(&[
            (rect(0.0, 0.0, 50.0, 20.0), "/tree", TargetKind::Tree),
            (
                rect(100.0, 0.0, 50.0, 50.0),
                "/here",
                TargetKind::Background,
            ),
        ]);
        let mut s = session();
        let t0 = Instant::now();
        s.point_at(&t, Some(pos2(5.0, 5.0)), t0);
        assert_eq!(
            s.point_at(&t, Some(pos2(5.0, 5.0)), t0 + SPRING_DELAY),
            Some(Spring::Expand("/tree".into()))
        );
        s.point_at(&t, Some(pos2(105.0, 5.0)), t0);
        assert_eq!(
            s.point_at(&t, Some(pos2(105.0, 5.0)), t0 + SPRING_DELAY * 5),
            None
        );
        assert_eq!(s.spring_due_in(t0), None);
    }

    #[test]
    fn leaving_every_target_clears_the_hover() {
        let t = frame(&[(rect(0.0, 0.0, 50.0, 20.0), "/a", TargetKind::Row)]);
        let mut s = session();
        s.point_at(&t, Some(pos2(5.0, 5.0)), Instant::now());
        assert!(s.target().is_some());
        s.point_at(&t, None, Instant::now());
        assert!(s.target().is_none());
    }
}
