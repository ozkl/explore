//! File actions the user triggers: copy/cut/paste, trash, delete, new folder, rename and
//! undo. Ties the clipboard, the job runner, the undo history and the browser together.
//! No egui in here.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use explore_core::naming::validate_name;
use explore_core::ops::{self, TransferKind};
use explore_core::undo::{UndoEntry, UndoStack, undo};
use explore_platform::Platform;

use crate::Repaint;
use crate::browser::Browser;
use crate::jobs::{Finished, JobManager, JobSpec};

const NOTICE_LIFETIME: Duration = Duration::from_secs(6);

pub struct Notice {
    pub text: String,
    pub is_error: bool,
    at: Instant,
}

/// Items waiting to be moved: valid only while the clipboard is still what we wrote.
struct Cut {
    paths: HashSet<PathBuf>,
    change_count: i64,
}

pub struct Actions {
    platform: Arc<dyn Platform>,
    pub jobs: JobManager,
    undo: UndoStack,
    cut: Option<Cut>,
    cut_live: bool,
    notice: Option<Notice>,
    /// Items the user asked to delete permanently, awaiting confirmation.
    pub confirm_delete: Option<Vec<PathBuf>>,
    /// `(change count, has files)` so we don't read the pasteboard every frame.
    paste_cache: Option<(i64, bool)>,
}

fn items(n: usize) -> String {
    format!("{n} item{}", if n == 1 { "" } else { "s" })
}

impl Actions {
    pub fn new(platform: Arc<dyn Platform>, repaint: Repaint) -> Self {
        Self {
            platform,
            jobs: JobManager::new(repaint),
            undo: UndoStack::default(),
            cut: None,
            cut_live: false,
            notice: None,
            confirm_delete: None,
            paste_cache: None,
        }
    }

    /// Housekeeping once per frame.
    pub fn begin_frame(&mut self) {
        let count = self.platform.clipboard_change_count();
        self.cut_live = self.cut.as_ref().is_some_and(|c| c.change_count == count);
        if self
            .notice
            .as_ref()
            .is_some_and(|n| n.at.elapsed() > NOTICE_LIFETIME)
        {
            self.notice = None;
        }
    }

    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    pub fn say(&mut self, text: String) {
        self.notice = Some(Notice {
            text,
            is_error: false,
            at: Instant::now(),
        });
    }

    pub fn fail(&mut self, text: String) {
        self.notice = Some(Notice {
            text,
            is_error: true,
            at: Instant::now(),
        });
    }

    /// True while a modal question is on screen, so the file list ignores the keyboard.
    pub fn is_blocking(&self) -> bool {
        self.confirm_delete.is_some() || self.jobs.active().is_some_and(|a| a.conflict.is_some())
    }

    // ----- clipboard ----------------------------------------------------------------

    pub fn copy(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        match self.platform.clipboard_set_files(&paths) {
            Ok(()) => {
                self.cut = None;
                self.say(format!("Copied {} to the clipboard", items(paths.len())));
            }
            Err(e) => self.fail(e.to_string()),
        }
    }

    pub fn cut(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        match self.platform.clipboard_set_files(&paths) {
            Ok(()) => {
                self.cut = Some(Cut {
                    paths: paths.iter().cloned().collect(),
                    change_count: self.platform.clipboard_change_count(),
                });
                self.say(format!("Cut {} — paste to move", items(paths.len())));
            }
            Err(e) => self.fail(e.to_string()),
        }
    }

    /// Whether `path` was cut and should be drawn faded.
    pub fn is_cut(&self, path: &Path) -> bool {
        self.cut_live && self.cut.as_ref().is_some_and(|c| c.paths.contains(path))
    }

    pub fn can_paste(&mut self) -> bool {
        let count = self.platform.clipboard_change_count();
        match self.paste_cache {
            Some((c, has)) if c == count => has,
            _ => {
                let has = !self.platform.clipboard_files().is_empty();
                self.paste_cache = Some((count, has));
                has
            }
        }
    }

    /// Paste the clipboard's files into `dest_dir`: a move if they were cut here and the
    /// clipboard is untouched since, otherwise a copy.
    pub fn paste(&mut self, dest_dir: &Path) {
        let files = self.platform.clipboard_files();
        if files.is_empty() {
            return;
        }
        let is_our_cut = self.cut_live
            && self
                .cut
                .as_ref()
                .is_some_and(|c| files.iter().all(|f| c.paths.contains(f)));
        let kind = if is_our_cut {
            TransferKind::Move
        } else {
            TransferKind::Copy
        };
        self.transfer(files, dest_dir.to_path_buf(), kind);
    }

    /// Copy or move `sources` into `dest_dir` as a background job (paste, or a drop).
    pub fn transfer(&mut self, sources: Vec<PathBuf>, dest_dir: PathBuf, kind: TransferKind) {
        self.jobs.submit(JobSpec::Transfer {
            kind,
            sources,
            dest_dir,
        });
    }

    // ----- delete -------------------------------------------------------------------

    /// Move to the Trash (recoverable, undoable).
    pub fn trash(&mut self, browser: &mut Browser, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let result = self.platform.trash(&paths);
        if !result.trashed.is_empty() {
            let pairs = result
                .trashed
                .iter()
                .map(|t| (t.original.clone(), t.trashed.clone()))
                .collect::<Vec<_>>();
            let n = pairs.len();
            self.undo.push(UndoEntry::Trashed(pairs));
            self.say(format!("Moved {} to the Trash", items(n)));
        }
        if let Some((path, why)) = result.failed.first() {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            self.fail(format!("Couldn't trash \"{name}\": {why}"));
        }
        browser.refresh();
    }

    pub fn request_permanent_delete(&mut self, paths: Vec<PathBuf>) {
        if !paths.is_empty() {
            self.confirm_delete = Some(paths);
        }
    }

    pub fn confirm_permanent_delete(&mut self) {
        if let Some(paths) = self.confirm_delete.take() {
            self.jobs.submit(JobSpec::Delete { paths });
        }
    }

    // ----- create / rename ----------------------------------------------------------

    /// Create a folder in the current directory. Returns its path so the UI can start
    /// renaming it.
    pub fn new_folder(&mut self, browser: &mut Browser) -> Option<PathBuf> {
        match ops::new_folder(browser.dir()) {
            Ok(path) => {
                self.undo.push(UndoEntry::CreatedFolder(path.clone()));
                browser.select_after_load(vec![path.clone()]);
                browser.refresh();
                Some(path)
            }
            Err(e) => {
                self.fail(format!("Couldn't create a folder: {e}"));
                None
            }
        }
    }

    /// Rename `path`. The error is ready to show to the user.
    pub fn rename(
        &mut self,
        browser: &mut Browser,
        path: &Path,
        new_name: &str,
    ) -> Result<PathBuf, String> {
        let current = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        if new_name == current {
            return Ok(path.to_path_buf());
        }
        validate_name(new_name, Some(&current), browser.all_names()).map_err(|e| e.to_string())?;
        let to = ops::rename(path, new_name).map_err(|e| format!("Couldn't rename: {e}"))?;
        self.undo.push(UndoEntry::Renamed {
            from: path.to_path_buf(),
            to: to.clone(),
        });
        browser.select_after_load(vec![to.clone()]);
        browser.refresh();
        Ok(to)
    }

    // ----- undo ---------------------------------------------------------------------

    pub fn undo_label(&self) -> Option<String> {
        self.undo.peek().map(UndoEntry::label)
    }

    pub fn undo(&mut self, browser: &mut Browser) {
        let Some(entry) = self.undo.pop() else { return };
        let platform = self.platform.clone();
        let mut trash = |paths: &[PathBuf]| {
            let result = platform.trash(paths);
            match result.failed.first() {
                None => Ok(()),
                Some((p, why)) => Err(io::Error::other(format!("{}: {why}", p.display()))),
            }
        };
        match undo(&entry, &mut trash) {
            Ok(()) => {
                let restored: Vec<PathBuf> = match &entry {
                    UndoEntry::Moved(pairs) => pairs.iter().map(|(from, _)| from.clone()).collect(),
                    UndoEntry::Renamed { from, .. } => vec![from.clone()],
                    UndoEntry::Trashed(pairs) => {
                        pairs.iter().map(|(orig, _)| orig.clone()).collect()
                    }
                    UndoEntry::Copied(_) | UndoEntry::CreatedFolder(_) => Vec::new(),
                };
                browser.select_after_load(restored);
                self.say(format!("Undid {}", entry.label()));
            }
            Err(e) => self.fail(format!("Couldn't undo {}: {e}", entry.label())),
        }
        browser.refresh();
    }

    // ----- jobs ---------------------------------------------------------------------

    /// Collect finished jobs: record undo, select the results, refresh the listing.
    pub fn poll(&mut self, browser: &mut Browser) {
        for done in self.jobs.poll() {
            self.finish(browser, done);
        }
    }

    fn finish(&mut self, browser: &mut Browser, done: Finished) {
        let Finished {
            spec,
            outcome,
            deleted,
            error,
        } = done;
        match &spec {
            JobSpec::Transfer { kind, dest_dir, .. } => {
                let (verb, n) = match kind {
                    TransferKind::Copy => ("Copied", outcome.copied.len()),
                    TransferKind::Move => ("Moved", outcome.moved.len()),
                };
                if outcome.undoable() {
                    match kind {
                        TransferKind::Copy if !outcome.copied.is_empty() => {
                            self.undo.push(UndoEntry::Copied(outcome.copied.clone()));
                        }
                        TransferKind::Move if !outcome.moved.is_empty() => {
                            self.undo.push(UndoEntry::Moved(outcome.moved.clone()));
                        }
                        _ => {}
                    }
                }
                if *kind == TransferKind::Move && error.is_none() && !outcome.cancelled {
                    // The cut items are where they belong now; nothing left to paste.
                    self.cut = None;
                    let _ = self.platform.clipboard_set_files(&[]);
                }
                if dest_dir == browser.dir() {
                    browser.select_after_load(outcome.destinations());
                }
                let mut text = format!("{verb} {}", items(n));
                if outcome.skipped > 0 {
                    text.push_str(&format!(", skipped {}", outcome.skipped));
                }
                if outcome.cancelled {
                    text.push_str(" (cancelled)");
                }
                match error {
                    Some(e) => self.fail(format!("{text}. Stopped: {e}")),
                    None => self.say(text),
                }
            }
            JobSpec::Delete { .. } => match error {
                Some(e) => self.fail(format!("Deleted {}. Stopped: {e}", items(deleted))),
                None => self.say(format!("Deleted {}", items(deleted))),
            },
        }
        browser.refresh();
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Duration;

    use super::*;
    use crate::testing::FakePlatform;

    struct Fixture {
        /// Canonical path of the temp dir (the OS may report `/private/var` for `/var`).
        base: PathBuf,
        _dir: tempfile::TempDir,
        platform: Arc<FakePlatform>,
        browser: Browser,
        actions: Actions,
    }

    impl Fixture {
        fn root(&self) -> PathBuf {
            self.base.join("root")
        }

        /// Run frames until nothing is loading or running.
        fn settle(&mut self) {
            let start = Instant::now();
            loop {
                self.actions.begin_frame();
                self.browser.poll();
                self.actions.poll(&mut self.browser);
                if !self.browser.is_loading() && !self.actions.jobs.is_busy() {
                    return;
                }
                assert!(start.elapsed() < Duration::from_secs(5), "timed out");
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        fn names(&self) -> Vec<String> {
            (0..self.browser.len())
                .map(|i| self.browser.entry(i).unwrap().name.clone())
                .collect()
        }
    }

    /// `root/{a.txt, b.txt, sub/}` plus an empty `bin/` standing in for the Trash.
    fn fixture() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let root = base.join("root");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("a.txt"), "a").unwrap();
        fs::write(root.join("b.txt"), "b").unwrap();
        fs::create_dir(base.join("bin")).unwrap();
        let platform = Arc::new(FakePlatform::default());
        *platform.bin.lock().unwrap() = Some(base.join("bin"));
        let repaint: Repaint = Arc::new(|| {});
        let browser = Browser::new(platform.clone(), repaint.clone(), root);
        let actions = Actions::new(platform.clone(), repaint);
        let mut f = Fixture {
            base,
            _dir: dir,
            platform,
            browser,
            actions,
        };
        f.settle();
        f
    }

    fn path(f: &Fixture, name: &str) -> PathBuf {
        f.root().join(name)
    }

    #[test]
    fn copy_then_paste_into_another_folder_copies() {
        let mut f = fixture();
        f.actions.copy(vec![path(&f, "a.txt")]);
        f.actions.paste(&path(&f, "sub"));
        f.settle();
        assert!(path(&f, "sub/a.txt").exists() && path(&f, "a.txt").exists());
        assert_eq!(f.actions.undo_label().as_deref(), Some("copy of 1 item"));
    }

    #[test]
    fn cut_then_paste_moves_and_clears_the_clipboard() {
        let mut f = fixture();
        f.actions.cut(vec![path(&f, "a.txt")]);
        f.actions.begin_frame();
        assert!(f.actions.is_cut(&path(&f, "a.txt")));
        f.actions.paste(&path(&f, "sub"));
        f.settle();
        assert!(path(&f, "sub/a.txt").exists() && !path(&f, "a.txt").exists());
        assert!(f.platform.clipboard_files().is_empty(), "cut is one-shot");
        assert!(!f.actions.can_paste());
    }

    #[test]
    fn cut_is_forgotten_when_something_else_is_copied() {
        let mut f = fixture();
        f.actions.cut(vec![path(&f, "a.txt")]);
        f.actions.copy(vec![path(&f, "b.txt")]);
        f.actions.begin_frame();
        assert!(!f.actions.is_cut(&path(&f, "a.txt")));
        f.actions.paste(&path(&f, "sub"));
        f.settle();
        assert!(path(&f, "a.txt").exists(), "a.txt must not have been moved");
        assert!(path(&f, "sub/b.txt").exists());
    }

    #[test]
    fn a_clipboard_changed_by_another_app_turns_a_cut_into_a_copy() {
        let mut f = fixture();
        f.actions.cut(vec![path(&f, "a.txt")]);
        // Another app writes the same files later: change count moves on.
        f.platform
            .clipboard_set_files(&[path(&f, "a.txt")])
            .unwrap();
        f.actions.begin_frame();
        f.actions.paste(&path(&f, "sub"));
        f.settle();
        assert!(path(&f, "a.txt").exists(), "copied, not moved");
        assert!(path(&f, "sub/a.txt").exists());
    }

    #[test]
    fn paste_selects_the_new_items_when_pasted_here() {
        let mut f = fixture();
        f.actions.copy(vec![path(&f, "a.txt")]);
        f.actions.paste(&f.root()); // same folder: makes "a copy.txt"
        f.settle();
        let names: Vec<_> = f
            .browser
            .selected_entries()
            .iter()
            .map(|e| e.name.clone())
            .collect();
        assert_eq!(names, ["a copy.txt"]);
    }

    #[test]
    fn trash_then_undo_restores_the_file() {
        let mut f = fixture();
        let a = path(&f, "a.txt");
        f.actions.trash(&mut f.browser, vec![a]);
        f.settle();
        assert!(!f.names().contains(&"a.txt".to_string()));
        assert_eq!(f.actions.undo_label().as_deref(), Some("delete of 1 item"));

        f.actions.undo(&mut f.browser);
        f.settle();
        assert!(f.names().contains(&"a.txt".to_string()));
        let selected: Vec<_> = f
            .browser
            .selected_entries()
            .iter()
            .map(|e| e.name.clone())
            .collect();
        assert_eq!(selected, ["a.txt"]);
        assert!(f.actions.undo_label().is_none());
    }

    #[test]
    fn trash_failure_is_reported_and_not_undoable() {
        let mut f = fixture();
        *f.platform.bin.lock().unwrap() = None;
        let a = path(&f, "a.txt");
        f.actions.trash(&mut f.browser, vec![a]);
        assert!(f.actions.notice().unwrap().is_error);
        assert!(f.actions.undo_label().is_none());
        assert!(path(&f, "a.txt").exists());
    }

    #[test]
    fn permanent_delete_needs_confirmation_then_runs_as_a_job() {
        let mut f = fixture();
        f.actions.request_permanent_delete(vec![path(&f, "a.txt")]);
        assert!(f.actions.is_blocking());
        assert!(
            path(&f, "a.txt").exists(),
            "nothing happens before confirming"
        );
        f.actions.confirm_permanent_delete();
        f.settle();
        assert!(!path(&f, "a.txt").exists());
        assert!(
            f.actions.undo_label().is_none(),
            "permanent delete can't be undone"
        );
    }

    #[test]
    fn new_folder_is_selected_and_undoable() {
        let mut f = fixture();
        let made = f.actions.new_folder(&mut f.browser).unwrap();
        f.settle();
        assert_eq!(made, path(&f, "New folder"));
        assert_eq!(f.browser.selected_paths(), std::slice::from_ref(&made));
        f.actions.undo(&mut f.browser);
        f.settle();
        assert!(!made.exists());
    }

    #[test]
    fn rename_validates_applies_and_undoes() {
        let mut f = fixture();
        let a = path(&f, "a.txt");
        assert!(
            f.actions
                .rename(&mut f.browser, &a, "b.txt")
                .unwrap_err()
                .contains("already exists")
        );
        assert!(f.actions.rename(&mut f.browser, &a, "").is_err());
        assert!(f.actions.rename(&mut f.browser, &a, "x/y").is_err());
        assert!(a.exists(), "failed renames change nothing");

        let to = f.actions.rename(&mut f.browser, &a, "renamed.txt").unwrap();
        f.settle();
        assert_eq!(f.browser.selected_paths(), std::slice::from_ref(&to));
        assert!(!a.exists() && to.exists());

        f.actions.undo(&mut f.browser);
        f.settle();
        assert!(a.exists() && !to.exists());
    }

    #[test]
    fn renaming_to_the_same_name_is_a_quiet_noop() {
        let mut f = fixture();
        let a = path(&f, "a.txt");
        assert_eq!(f.actions.rename(&mut f.browser, &a, "a.txt").unwrap(), a);
        assert!(f.actions.undo_label().is_none());
    }

    #[test]
    fn undoing_a_move_puts_files_back() {
        let mut f = fixture();
        f.actions.cut(vec![path(&f, "a.txt")]);
        f.actions.begin_frame();
        f.actions.paste(&path(&f, "sub"));
        f.settle();
        f.actions.undo(&mut f.browser);
        f.settle();
        assert!(path(&f, "a.txt").exists() && !path(&f, "sub/a.txt").exists());
    }
}
