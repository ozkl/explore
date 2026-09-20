//! Lazily loaded, cached lists of sub-folders. Shared by the sidebar tree and the
//! address bar's sibling dropdowns.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};

use explore_core::listing::natural_cmp;
use explore_platform::Platform;

use crate::Repaint;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sub {
    pub name: String,
    pub path: PathBuf,
    pub hidden: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubState {
    Loading,
    Ready(Vec<Sub>),
    Failed(String),
}

pub struct SubdirCache {
    platform: Arc<dyn Platform>,
    repaint: Repaint,
    map: HashMap<PathBuf, SubState>,
    tx: Sender<(PathBuf, SubState)>,
    rx: Receiver<(PathBuf, SubState)>,
}

impl SubdirCache {
    pub fn new(platform: Arc<dyn Platform>, repaint: Repaint) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            platform,
            repaint,
            map: HashMap::new(),
            tx,
            rx,
        }
    }

    pub fn get(&self, path: &Path) -> Option<&SubState> {
        self.map.get(path)
    }

    /// Start loading `path` unless it is already loaded or loading.
    pub fn request(&mut self, path: &Path) {
        if !self.map.contains_key(path) {
            self.map.insert(path.to_path_buf(), SubState::Loading);
            self.spawn(path);
        }
    }

    /// Load `path` if it was never loaded, otherwise re-list it in the background.
    pub fn refresh(&mut self, path: &Path) {
        if self.map.contains_key(path) {
            self.reload(path);
        } else {
            self.request(path);
        }
    }

    /// Re-list `path` in the background, keeping what is shown until the new list
    /// arrives. Does nothing for paths nobody has asked for.
    pub fn reload(&mut self, path: &Path) {
        if self.map.contains_key(path) {
            self.spawn(path);
        }
    }

    /// Apply finished loads. Returns true if anything changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok((path, state)) = self.rx.try_recv() {
            self.map.insert(path, state);
            changed = true;
        }
        changed
    }

    fn spawn(&self, path: &Path) {
        let (platform, tx, repaint, path) = (
            self.platform.clone(),
            self.tx.clone(),
            self.repaint.clone(),
            path.to_path_buf(),
        );
        std::thread::spawn(move || {
            let state = match platform.read_dir(&path) {
                Ok(entries) => {
                    let mut subs: Vec<Sub> = entries
                        .into_iter()
                        .filter(|e| e.is_folder())
                        .map(|e| Sub {
                            name: e.name,
                            path: e.path,
                            hidden: e.hidden,
                        })
                        .collect();
                    subs.sort_by(|a, b| natural_cmp(&a.name, &b.name));
                    SubState::Ready(subs)
                }
                Err(e) => SubState::Failed(e.to_string()),
            };
            let _ = tx.send((path, state));
            repaint();
        });
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::testing::FakePlatform;

    fn wait_ready(cache: &mut SubdirCache, path: &Path) -> SubState {
        let start = Instant::now();
        loop {
            cache.poll();
            match cache.get(path) {
                Some(SubState::Loading) | None => {}
                Some(state) => return state.clone(),
            }
            assert!(start.elapsed() < Duration::from_secs(5), "timed out");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn lists_only_folders_sorted_and_flags_hidden() {
        let t = tempfile::tempdir().unwrap();
        for d in ["b10", "b2", ".hid"] {
            std::fs::create_dir(t.path().join(d)).unwrap();
        }
        std::fs::write(t.path().join("file.txt"), "").unwrap();

        let mut cache = SubdirCache::new(Arc::new(FakePlatform::default()), Arc::new(|| {}));
        cache.request(t.path());
        assert_eq!(cache.get(t.path()), Some(&SubState::Loading));
        let SubState::Ready(subs) = wait_ready(&mut cache, t.path()) else {
            panic!("expected Ready");
        };
        let names: Vec<_> = subs.iter().map(|s| (s.name.as_str(), s.hidden)).collect();
        assert_eq!(names, [(".hid", true), ("b2", false), ("b10", false)]);
    }

    #[test]
    fn unreadable_dir_fails() {
        let t = tempfile::tempdir().unwrap();
        let missing = t.path().join("missing");
        let mut cache = SubdirCache::new(Arc::new(FakePlatform::default()), Arc::new(|| {}));
        cache.request(&missing);
        assert!(matches!(
            wait_ready(&mut cache, &missing),
            SubState::Failed(_)
        ));
    }

    #[test]
    fn reload_ignores_paths_never_requested() {
        let t = tempfile::tempdir().unwrap();
        let mut cache = SubdirCache::new(Arc::new(FakePlatform::default()), Arc::new(|| {}));
        cache.reload(t.path());
        assert!(cache.get(t.path()).is_none());
    }
}
