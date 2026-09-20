//! Multi-selection with an anchor (where a range starts) and a focus (the keyboard cursor).
//! Items are identified by path, so the selection survives re-sorting and reloads.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct Selection {
    set: HashSet<PathBuf>,
    anchor: Option<PathBuf>,
    focus: Option<PathBuf>,
}

impl Selection {
    pub fn is_empty(&self) -> bool {
        self.set.is_empty()
    }

    pub fn len(&self) -> usize {
        self.set.len()
    }

    pub fn contains(&self, path: &Path) -> bool {
        self.set.contains(path)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Path> {
        self.set.iter().map(PathBuf::as_path)
    }

    /// The keyboard cursor: where arrow keys continue from.
    pub fn focus(&self) -> Option<&Path> {
        self.focus.as_deref()
    }

    pub fn clear(&mut self) {
        self.set.clear();
        self.anchor = None;
        self.focus = None;
    }

    /// A plain click: just this item.
    pub fn select_only(&mut self, path: &Path) {
        self.set.clear();
        self.set.insert(path.to_path_buf());
        self.anchor = Some(path.to_path_buf());
        self.focus = Some(path.to_path_buf());
    }

    /// Ctrl/Cmd-click: flip one item, leaving the rest.
    pub fn toggle(&mut self, path: &Path) {
        if !self.set.remove(path) {
            self.set.insert(path.to_path_buf());
        }
        self.anchor = Some(path.to_path_buf());
        self.focus = Some(path.to_path_buf());
    }

    /// Shift-click / Shift-arrow: select from the anchor to `target`, in `order`. With
    /// `additive` the range is added to the current selection instead of replacing it.
    pub fn extend_to<'a>(
        &mut self,
        order: impl Iterator<Item = &'a Path>,
        target: &Path,
        additive: bool,
    ) {
        let anchor = self
            .anchor
            .clone()
            .or_else(|| self.focus.clone())
            .unwrap_or_else(|| target.to_path_buf());
        let mut range = HashSet::new();
        let mut inside = false;
        for path in order {
            let (is_anchor, is_target) = (path == anchor, path == target);
            if !inside && (is_anchor || is_target) {
                range.insert(path.to_path_buf());
                if is_anchor && is_target {
                    break;
                }
                inside = true;
            } else if inside {
                range.insert(path.to_path_buf());
                if is_anchor || is_target {
                    break;
                }
            }
        }
        if additive {
            self.set.extend(range);
        } else {
            self.set = range;
        }
        self.anchor = Some(anchor);
        self.focus = Some(target.to_path_buf());
    }

    pub fn select_all<'a>(&mut self, order: impl Iterator<Item = &'a Path>) {
        self.set = order.map(Path::to_path_buf).collect();
        if self.focus.is_none() {
            self.focus = self.set.iter().next().cloned();
        }
        if self.anchor.is_none() {
            self.anchor = self.focus.clone();
        }
    }

    /// Drop everything `keep` rejects (e.g. files that disappeared).
    pub fn retain(&mut self, keep: impl Fn(&Path) -> bool) {
        self.set.retain(|p| keep(p));
        if self.anchor.as_deref().is_some_and(|p| !keep(p)) {
            self.anchor = None;
        }
        if self.focus.as_deref().is_some_and(|p| !keep(p)) {
            self.focus = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    fn order(v: &[PathBuf]) -> impl Iterator<Item = &Path> {
        v.iter().map(PathBuf::as_path)
    }

    fn sorted(s: &Selection) -> Vec<&str> {
        let mut v: Vec<_> = s.iter().map(|p| p.to_str().unwrap()).collect();
        v.sort();
        v
    }

    #[test]
    fn click_replaces_and_toggle_adds() {
        let mut s = Selection::default();
        s.select_only(Path::new("a"));
        s.toggle(Path::new("c"));
        assert_eq!(sorted(&s), ["a", "c"]);
        s.toggle(Path::new("a"));
        assert_eq!(sorted(&s), ["c"]);
        s.select_only(Path::new("b"));
        assert_eq!(sorted(&s), ["b"]);
        assert_eq!(s.focus(), Some(Path::new("b")));
    }

    #[test]
    fn range_from_anchor_in_either_direction() {
        let v = paths(&["a", "b", "c", "d", "e"]);
        let mut s = Selection::default();
        s.select_only(Path::new("b"));
        s.extend_to(order(&v), Path::new("d"), false);
        assert_eq!(sorted(&s), ["b", "c", "d"]);
        // The anchor stays put, so shrinking and flipping work like Explorer.
        s.extend_to(order(&v), Path::new("a"), false);
        assert_eq!(sorted(&s), ["a", "b"]);
        assert_eq!(s.focus(), Some(Path::new("a")));
    }

    #[test]
    fn additive_range_keeps_existing_items() {
        let v = paths(&["a", "b", "c", "d", "e"]);
        let mut s = Selection::default();
        s.select_only(Path::new("a"));
        s.toggle(Path::new("d"));
        s.extend_to(order(&v), Path::new("e"), true);
        assert_eq!(sorted(&s), ["a", "d", "e"]);
    }

    #[test]
    fn range_without_anchor_selects_just_the_target() {
        let v = paths(&["a", "b"]);
        let mut s = Selection::default();
        s.extend_to(order(&v), Path::new("b"), false);
        assert_eq!(sorted(&s), ["b"]);
    }

    #[test]
    fn select_all_and_retain() {
        let v = paths(&["a", "b", "c"]);
        let mut s = Selection::default();
        s.select_only(Path::new("b"));
        s.select_all(order(&v));
        assert_eq!(s.len(), 3);
        s.retain(|p| p != Path::new("b"));
        assert_eq!(sorted(&s), ["a", "c"]);
        assert_eq!(s.focus(), None, "focus on a removed item is dropped");
    }
}
