//! The state behind one folder view: where we are, what's in it, how it's sorted,
//! what's selected, and the history. Loading happens on worker threads; the UI calls
//! [`Browser::poll`] once per frame to pick up results. No egui in here.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Instant;

use explore_core::entry::FileEntry;
use explore_core::listing::{SortSpec, sort_entries};
use explore_core::nav::History;
use explore_core::search::{SearchOptions, search_tree, search_tree_contents};
use explore_core::selection::Selection;
use explore_core::typeahead::TypeAhead;
use explore_platform::{Platform, WatchHandle};

use crate::Repaint;

/// How a finished load changes the history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Commit {
    Push,
    /// Going to the parent folder: recorded in history like `Push`, but the scroll position
    /// from the last visit is restored, as for Back.
    Up,
    Back,
    Forward,
    Reload,
}

/// Search by file name, or by what's inside text files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SearchMode {
    #[default]
    Name,
    Contents,
}

/// A running or finished search below the current folder.
struct SearchState {
    query: String,
    mode: SearchMode,
    results: Vec<FileEntry>,
    running: bool,
    cancel: Arc<AtomicBool>,
    /// One channel per search, so a superseded search can never leak results into a new one.
    rx: Receiver<SearchMsg>,
}

enum SearchMsg {
    Batch(Vec<FileEntry>),
    Done,
}

/// Search shows at most this many matches.
const SEARCH_LIMIT: usize = 5000;

/// What the list shows: search results while a search is active, else the folder listing.
fn source<'a>(all: &'a [FileEntry], search: &'a Option<SearchState>) -> &'a [FileEntry] {
    search.as_ref().map_or(all, |s| &s.results)
}

struct Loaded {
    generation: u64,
    dir: PathBuf,
    commit: Commit,
    result: io::Result<Vec<FileEntry>>,
}

pub struct Browser {
    platform: Arc<dyn Platform>,
    repaint: Repaint,
    history: History,
    dir: PathBuf,
    /// The full listing, kept sorted by `sort`.
    all: Vec<FileEntry>,
    /// Indices into `all` that are currently visible (hidden files filtered).
    view: Vec<usize>,
    sort: SortSpec,
    show_hidden: bool,
    search: Option<SearchState>,
    selection: Selection,
    /// Columns in the icon view, reported by the view so ↑/↓ can move a row at a time.
    grid_cols: usize,
    /// How far down the list is scrolled, 0.0 (top) to 1.0 (bottom), as last reported by the
    /// view. A fraction, so returning to a folder whose file count changed a little still
    /// lands about where you were.
    scroll_now: f32,
    /// Height of the list's visible area, as last reported by the view.
    view_height: f32,
    /// The scroll fraction each folder was left at.
    scroll_memory: HashMap<PathBuf, f32>,
    /// A scroll fraction for the view to apply on its next frame.
    pending_scroll: Option<f32>,
    /// Paths to select once the next load lands (e.g. the result of a paste).
    pending_select: Vec<PathBuf>,
    /// The pending selection came from typing a path: if it is a hidden file, show hidden
    /// files so it can actually be seen.
    reveal_hidden: bool,
    /// Set when hidden files were switched on to reveal a file; taken by the UI as a notice.
    reveal_notice: Option<String>,
    type_ahead: TypeAhead,
    scroll_to_selected: bool,
    error: Option<String>,
    /// Generation of the most recent load request; older results are dropped.
    generation: u64,
    loading: bool,
    tx: Sender<Loaded>,
    rx: Receiver<Loaded>,
    /// Set by the directory watcher from any thread.
    dirty: Arc<AtomicBool>,
    watch: Option<WatchHandle>,
    /// The folder `watch` is registered for.
    watched: Option<PathBuf>,
}

impl Browser {
    pub fn new(platform: Arc<dyn Platform>, repaint: Repaint, start: PathBuf) -> Self {
        let (tx, rx) = mpsc::channel();
        let mut browser = Self {
            platform,
            repaint,
            history: History::new(start.clone()),
            dir: start.clone(),
            all: Vec::new(),
            view: Vec::new(),
            sort: SortSpec::default(),
            show_hidden: false,
            search: None,
            selection: Selection::default(),
            grid_cols: 1,
            scroll_now: 0.0,
            view_height: 0.0,
            scroll_memory: HashMap::new(),
            pending_scroll: None,
            pending_select: Vec::new(),
            reveal_hidden: false,
            reveal_notice: None,
            type_ahead: TypeAhead::default(),
            scroll_to_selected: false,
            error: None,
            generation: 0,
            loading: false,
            tx,
            rx,
            dirty: Arc::new(AtomicBool::new(false)),
            watch: None,
            watched: None,
        };
        browser.request(start, Commit::Reload);
        browser
    }

    // ----- navigation ---------------------------------------------------------------

    pub fn navigate(&mut self, to: PathBuf) {
        self.request(to, Commit::Push);
    }

    /// Go to a path typed by the user. A folder is entered. Anything else that exists (a file)
    /// opens its folder with the item selected and scrolled into view. A path that doesn't
    /// exist is tried as a folder, so the usual "not found" message appears.
    pub fn go_to(&mut self, path: PathBuf) {
        if path.is_dir() {
            self.navigate(path);
            return;
        }
        match path.parent() {
            Some(parent) if path.symlink_metadata().is_ok() => {
                self.clear_search(); // the target may be in the folder we're already in
                self.select_after_load(vec![path.clone()]);
                self.reveal_hidden = true;
                self.navigate(parent.to_path_buf());
            }
            _ => self.navigate(path),
        }
    }

    /// A notice that hidden files were switched on to reveal a file, once.
    pub fn take_reveal_notice(&mut self) -> Option<String> {
        self.reveal_notice.take()
    }

    pub fn back(&mut self) {
        if let Some(p) = self.history.peek_back() {
            self.request(p.to_path_buf(), Commit::Back);
        }
    }

    pub fn forward(&mut self) {
        if let Some(p) = self.history.peek_forward() {
            self.request(p.to_path_buf(), Commit::Forward);
        }
    }

    pub fn up(&mut self) {
        if let Some(parent) = self.dir.parent() {
            self.request(parent.to_path_buf(), Commit::Up);
        }
    }

    pub fn refresh(&mut self) {
        self.request(self.dir.clone(), Commit::Reload);
    }

    pub fn can_back(&self) -> bool {
        self.history.peek_back().is_some()
    }

    pub fn can_forward(&self) -> bool {
        self.history.peek_forward().is_some()
    }

    pub fn can_up(&self) -> bool {
        self.dir.parent().is_some()
    }

    /// Open the entry at view index `i`: enter folders, hand everything else to the OS.
    pub fn open(&mut self, i: usize) {
        let Some(entry) = self.entry(i) else { return };
        let path = entry.path.clone();
        if entry.is_folder() {
            self.navigate(path);
        } else if let Err(e) = self.platform.open(&path) {
            self.error = Some(e.to_string());
        }
    }

    /// Enter: open the item, or with several selected open each non-folder one.
    pub fn open_selected(&mut self) {
        self.open_paths(&self.selected_paths());
    }

    /// Open these items (as Enter would): one item is opened whatever it is; with several,
    /// only the non-folders are (opening many folders at once makes no sense here).
    pub fn open_paths(&mut self, paths: &[PathBuf]) {
        let index_of = |this: &Self, p: &Path| {
            (0..this.len()).find(|&i| this.entry(i).is_some_and(|e| e.path == p))
        };
        match paths {
            [] => {}
            [only] => {
                if let Some(i) = index_of(self, only) {
                    self.open(i);
                }
            }
            many => {
                for path in many {
                    if let Some(i) = index_of(self, path)
                        && self.entry(i).is_some_and(|e| !e.is_folder())
                    {
                        self.open(i);
                    }
                }
            }
        }
    }

    /// The shown item at `path`, if any.
    pub fn entry_by_path(&self, path: &Path) -> Option<&FileEntry> {
        (0..self.len())
            .filter_map(|i| self.entry(i))
            .find(|e| e.path == path)
    }

    // ----- loading ------------------------------------------------------------------

    fn request(&mut self, dir: PathBuf, commit: Commit) {
        self.generation += 1;
        self.loading = true;
        let (platform, tx, repaint, generation) = (
            self.platform.clone(),
            self.tx.clone(),
            self.repaint.clone(),
            self.generation,
        );
        std::thread::spawn(move || {
            let result = platform.read_dir(&dir);
            let _ = tx.send(Loaded {
                generation,
                dir,
                commit,
                result,
            });
            repaint();
        });
    }

    /// Apply finished loads and watcher notifications. Returns true if the listing
    /// (or the current folder) changed and the UI should refresh dependent state.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(loaded) = self.rx.try_recv() {
            if loaded.generation != self.generation {
                continue; // superseded by a newer request
            }
            self.loading = false;
            match loaded.result {
                Ok(entries) => {
                    self.apply(loaded.dir, loaded.commit, entries);
                    changed = true;
                }
                Err(err) => self.load_failed(loaded.dir, loaded.commit, &err),
            }
        }
        if !self.loading && self.dirty.swap(false, Ordering::Relaxed) {
            self.refresh();
        }
        changed | self.poll_search()
    }

    /// Fold newly found matches into the results. Returns true if anything arrived.
    fn poll_search(&mut self) -> bool {
        let sort = self.sort;
        let Some(s) = self.search.as_mut() else {
            return false;
        };
        let mut got = false;
        while let Ok(msg) = s.rx.try_recv() {
            got = true;
            match msg {
                SearchMsg::Batch(found) => s.results.extend(found),
                SearchMsg::Done => s.running = false,
            }
        }
        if got {
            sort_entries(&mut s.results, sort);
            self.rebuild_view();
            let list = source(&self.all, &self.search);
            let present: std::collections::HashSet<&Path> =
                list.iter().map(|e| e.path.as_path()).collect();
            self.selection.retain(|p| present.contains(p));
        }
        got
    }

    // ----- search -------------------------------------------------------------------

    /// Search the current folder and everything below it, by name or by content depending on
    /// `mode`. An empty query ends the search.
    pub fn set_search(&mut self, query: &str, mode: SearchMode) {
        self.cancel_search();
        let query = query.trim().to_owned();
        if query.is_empty() {
            self.search = None;
            self.after_search_change();
            return;
        }
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let (platform, repaint, root, q, worker_cancel) = (
            self.platform.clone(),
            self.repaint.clone(),
            self.dir.clone(),
            query.clone(),
            cancel.clone(),
        );
        let include_hidden = self.show_hidden;
        std::thread::spawn(move || {
            let opts = SearchOptions {
                include_hidden,
                limit: SEARCH_LIMIT,
            };
            let list = |dir: &Path| platform.read_dir(dir);
            let mut emit = |batch| {
                let _ = tx.send(SearchMsg::Batch(batch));
                repaint();
            };
            match mode {
                SearchMode::Name => {
                    search_tree(&root, &q, &opts, &list, &worker_cancel, &mut emit);
                }
                SearchMode::Contents => {
                    search_tree_contents(&root, &q, &opts, &list, &worker_cancel, &mut emit);
                }
            }
            let _ = tx.send(SearchMsg::Done);
            repaint();
        });
        self.search = Some(SearchState {
            query,
            mode,
            results: Vec::new(),
            running: true,
            cancel,
            rx,
        });
        self.selection.clear();
        self.rebuild_view();
    }

    pub fn clear_search(&mut self) {
        if self.search.is_some() {
            self.cancel_search();
            self.search = None;
            self.after_search_change();
        }
    }

    fn cancel_search(&mut self) {
        if let Some(s) = &self.search {
            s.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// The list source changed back to the folder listing: rebuild and drop selections
    /// that were only in the results.
    fn after_search_change(&mut self) {
        self.rebuild_view();
        let existing: std::collections::HashSet<&Path> =
            self.all.iter().map(|e| e.path.as_path()).collect();
        self.selection.retain(|p| existing.contains(p));
    }

    pub fn search_query(&self) -> Option<&str> {
        self.search.as_ref().map(|s| s.query.as_str())
    }

    /// True while matches are still being looked for.
    pub fn search_running(&self) -> bool {
        self.search.as_ref().is_some_and(|s| s.running)
    }

    /// Whether the active search is matching by name or by content.
    #[cfg(test)]
    pub fn search_mode(&self) -> Option<SearchMode> {
        self.search.as_ref().map(|s| s.mode)
    }

    /// Whether the user is partway through typing a name to jump to.
    pub fn typing(&self, now: Instant) -> bool {
        self.type_ahead.is_active(now)
    }

    /// Called by the list view every frame with how far it is scrolled (0.0 to 1.0) and
    /// the height of its visible area. Ignored while showing search results, whose scroll
    /// position says nothing about the folder.
    pub fn report_scroll(&mut self, fraction: f32, view_height: f32) {
        self.view_height = view_height;
        if self.search.is_none() {
            self.scroll_now = fraction.clamp(0.0, 1.0);
        }
    }

    /// The scroll fraction the view should jump to, once, when the folder changed.
    pub fn take_scroll_fraction(&mut self) -> Option<f32> {
        self.pending_scroll.take()
    }

    /// Ask the view to scroll to `fraction` of the list (0.0 top, 1.0 bottom).
    #[cfg(test)]
    pub fn scroll_to_fraction(&mut self, fraction: f32) {
        self.pending_scroll = Some(fraction.clamp(0.0, 1.0));
    }

    #[cfg(test)]
    pub fn scroll_fraction(&self) -> f32 {
        self.scroll_now
    }

    /// Height of the list's visible area as last reported (0 before the first frame).
    pub fn view_height(&self) -> f32 {
        self.view_height
    }

    pub fn grid_cols(&self) -> usize {
        self.grid_cols
    }

    pub fn set_grid_cols(&mut self, cols: usize) {
        self.grid_cols = cols.max(1);
    }

    fn apply(&mut self, dir: PathBuf, commit: Commit, mut entries: Vec<FileEntry>) {
        match commit {
            Commit::Push | Commit::Up => self.history.push(dir.clone()),
            Commit::Back => {
                self.history.back();
            }
            Commit::Forward => {
                self.history.forward();
            }
            Commit::Reload => {}
        }
        let dir_changed = self.dir != dir;
        if dir_changed {
            // Remember where the folder we're leaving was scrolled to. Coming back to a
            // folder (Back, Forward, Up) returns there; anywhere else starts at the top, so
            // a new folder never inherits the previous one's offset.
            self.scroll_memory.insert(self.dir.clone(), self.scroll_now);
            let restore = matches!(commit, Commit::Back | Commit::Forward | Commit::Up);
            let target = restore
                .then(|| self.scroll_memory.get(&dir).copied())
                .flatten()
                .unwrap_or(0.0);
            self.pending_scroll = Some(target);
            // Adopt it as the current position straight away: if the user moves on again
            // before the view has drawn a frame, this folder must not inherit the previous
            // one's value.
            self.scroll_now = target;
        }
        sort_entries(&mut entries, self.sort);
        self.dir = dir;
        self.all = entries;
        self.rebuild_view();
        self.error = None;
        if self.watched.as_deref() != Some(self.dir.as_path()) {
            self.watch_dir();
        }
        // Keep the selection across a reload of the same folder, minus what disappeared.
        if dir_changed {
            self.clear_search();
            self.selection.clear();
        } else {
            let existing: std::collections::HashSet<&Path> =
                self.all.iter().map(|e| e.path.as_path()).collect();
            self.selection.retain(|p| existing.contains(p));
        }
        if !self.pending_select.is_empty() {
            let wanted = std::mem::take(&mut self.pending_select);
            let found: Vec<&PathBuf> = wanted
                .iter()
                .filter(|p| self.all.iter().any(|e| &e.path == *p))
                .collect();
            if let Some((first, rest)) = found.split_first() {
                self.selection.select_only(first);
                for p in rest {
                    self.selection.toggle(p);
                }
                self.scroll_to_selected = true;
                let hidden = found
                    .iter()
                    .find(|p| self.all.iter().any(|e| &e.path == **p && e.hidden));
                if let Some(hidden) = hidden
                    && self.reveal_hidden
                    && !self.show_hidden
                {
                    // Asked for by path, but invisible: switch hidden files on so it can be seen.
                    self.show_hidden = true;
                    self.rebuild_view();
                    let name = hidden.file_name().unwrap_or_default().to_string_lossy();
                    self.reveal_notice = Some(format!("Showing hidden files to reveal {name}"));
                }
            }
        }
        self.reveal_hidden = false;
    }

    fn load_failed(&mut self, dir: PathBuf, commit: Commit, err: &io::Error) {
        self.pending_select.clear(); // whatever we meant to select can't be shown now
        self.reveal_hidden = false;
        // The folder we're looking at was deleted or unmounted: step out to what exists.
        if commit == Commit::Reload
            && dir == self.dir
            && err.kind() == io::ErrorKind::NotFound
            && let Some(parent) = dir.parent()
        {
            self.request(parent.to_path_buf(), Commit::Push);
            return;
        }
        self.error = Some(match err.kind() {
            io::ErrorKind::PermissionDenied => {
                format!("You don't have permission to open \"{}\".", dir.display())
            }
            io::ErrorKind::NotFound => format!("\"{}\" was not found.", dir.display()),
            _ => format!("Can't open \"{}\": {err}", dir.display()),
        });
    }

    fn watch_dir(&mut self) {
        let (dirty, repaint) = (self.dirty.clone(), self.repaint.clone());
        let on_change = Arc::new(move || {
            dirty.store(true, Ordering::Relaxed);
            repaint();
        });
        self.watch = self.platform.watch(&self.dir, on_change).ok();
        self.watched = Some(self.dir.clone());
    }

    // ----- view ---------------------------------------------------------------------

    fn rebuild_view(&mut self) {
        let list = source(&self.all, &self.search);
        self.view = (0..list.len())
            .filter(|&i| self.show_hidden || !list[i].hidden)
            .collect();
    }

    pub fn set_sort(&mut self, sort: SortSpec) {
        self.sort = sort;
        sort_entries(&mut self.all, sort);
        if let Some(s) = &mut self.search {
            sort_entries(&mut s.results, sort);
        }
        self.rebuild_view();
        self.scroll_to_selected = !self.selection.is_empty();
    }

    pub fn toggle_hidden(&mut self) {
        self.set_show_hidden(!self.show_hidden);
    }

    pub fn set_show_hidden(&mut self, show: bool) {
        if show == self.show_hidden {
            return;
        }
        self.show_hidden = show;
        if let Some((query, mode)) = self.search.as_ref().map(|s| (s.query.clone(), s.mode)) {
            self.set_search(&query, mode); // hidden folders are searched (or not) as it walks
            return;
        }
        self.rebuild_view();
        // Files that just became hidden can't stay selected.
        let list = source(&self.all, &self.search);
        let visible: std::collections::HashSet<&Path> =
            self.view.iter().map(|&i| list[i].path.as_path()).collect();
        self.selection.retain(|p| visible.contains(p));
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn sort(&self) -> SortSpec {
        self.sort
    }

    pub fn show_hidden(&self) -> bool {
        self.show_hidden
    }

    pub fn len(&self) -> usize {
        self.view.len()
    }

    pub fn is_empty(&self) -> bool {
        self.view.is_empty()
    }

    /// Every name in the folder, hidden files included (for name clash checks).
    pub fn all_names(&self) -> impl Iterator<Item = &str> {
        self.all.iter().map(|e| e.name.as_str())
    }

    pub fn entry(&self, i: usize) -> Option<&FileEntry> {
        self.view
            .get(i)
            .map(|&j| &source(&self.all, &self.search)[j])
    }

    pub fn is_loading(&self) -> bool {
        self.loading
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn clear_error(&mut self) {
        self.error = None;
    }

    // ----- selection ----------------------------------------------------------------

    pub fn is_selected(&self, path: &Path) -> bool {
        self.selection.contains(path)
    }

    pub fn selection_len(&self) -> usize {
        self.selection.len()
    }

    /// Selected items in the order they're shown.
    pub fn selected_entries(&self) -> Vec<&FileEntry> {
        let list = source(&self.all, &self.search);
        self.view
            .iter()
            .map(|&i| &list[i])
            .filter(|e| self.selection.contains(&e.path))
            .collect()
    }

    pub fn selected_paths(&self) -> Vec<PathBuf> {
        self.selected_entries()
            .into_iter()
            .map(|e| e.path.clone())
            .collect()
    }

    /// The keyboard cursor row, if it is on screen.
    pub fn focus_index(&self) -> Option<usize> {
        let focus = self.selection.focus()?;
        (0..self.len()).find(|&i| self.entry(i).is_some_and(|e| e.path == focus))
    }

    /// A mouse click on row `i`, with the modifier keys held at the time.
    pub fn click(&mut self, i: usize, command: bool, shift: bool) {
        let Some(path) = self.entry(i).map(|e| e.path.clone()) else {
            return;
        };
        if shift {
            let list = source(&self.all, &self.search);
            let view = self.view.iter().map(|&j| list[j].path.as_path());
            self.selection.extend_to(view, &path, command);
        } else if command {
            self.selection.toggle(&path);
        } else {
            self.selection.select_only(&path);
        }
    }

    pub fn select_all(&mut self) {
        let list = source(&self.all, &self.search);
        self.selection
            .select_all(self.view.iter().map(|&j| list[j].path.as_path()));
    }

    pub fn clear_selection(&mut self) {
        self.selection.clear();
    }

    /// Select these once the next load lands (they may not exist yet).
    pub fn select_after_load(&mut self, paths: Vec<PathBuf>) {
        self.pending_select = paths;
    }

    /// Move the keyboard cursor `delta` rows; with `extend` the selection grows from
    /// its anchor (Shift+arrow). With nothing focused, start at the top or bottom edge.
    pub fn move_focus(&mut self, delta: isize, extend: bool) {
        if self.is_empty() {
            return;
        }
        let last = self.len() - 1;
        let target = match self.focus_index() {
            Some(i) => i.saturating_add_signed(delta).min(last),
            None if delta >= 0 => 0,
            None => last,
        };
        self.focus_row(target, extend);
    }

    /// Jump the keyboard cursor to row `i` (Home/End).
    pub fn focus_row(&mut self, i: usize, extend: bool) {
        let Some(path) = self.entry(i).map(|e| e.path.clone()) else {
            return;
        };
        if extend {
            let list = source(&self.all, &self.search);
            let view = self.view.iter().map(|&j| list[j].path.as_path());
            self.selection.extend_to(view, &path, false);
        } else {
            self.selection.select_only(&path);
        }
        self.scroll_to_selected = true;
    }

    /// Typed characters jump to the first item starting with them.
    pub fn type_to_select(&mut self, text: &str, now: Instant) {
        self.type_ahead.push(text, now);
        let list = source(&self.all, &self.search);
        let names = self.view.iter().map(|&j| list[j].name.as_str());
        if let Some(i) = self.type_ahead.find(names, self.focus_index()) {
            self.focus_row(i, false);
        }
    }

    /// The row to scroll into view, once, after keyboard navigation or a re-sort.
    pub fn take_scroll_request(&mut self) -> Option<usize> {
        if std::mem::take(&mut self.scroll_to_selected) {
            self.focus_index()
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::{Duration, Instant};

    use explore_core::listing::SortKey;

    use super::*;
    use crate::testing::FakePlatform;

    fn settle(b: &mut Browser) {
        let start = Instant::now();
        loop {
            b.poll();
            if !b.is_loading() {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "timed out");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn names(b: &Browser) -> Vec<String> {
        (0..b.len())
            .map(|i| b.entry(i).unwrap().name.clone())
            .collect()
    }

    /// root/{a/, b.txt (3 bytes), .hidden, big.bin (1000 bytes)}
    fn fixture() -> (tempfile::TempDir, Arc<FakePlatform>, Browser) {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        fs::create_dir(root.join("a")).unwrap();
        fs::write(root.join("b.txt"), "abc").unwrap();
        fs::write(root.join(".hidden"), "").unwrap();
        fs::write(root.join("big.bin"), vec![0; 1000]).unwrap();
        let platform = Arc::new(FakePlatform::default());
        let mut b = Browser::new(platform.clone(), Arc::new(|| {}), root);
        settle(&mut b);
        (t, platform, b)
    }

    #[test]
    fn initial_load_is_sorted_and_hides_dotfiles() {
        let (_t, _p, b) = fixture();
        assert_eq!(names(&b), ["a", "b.txt", "big.bin"]);
        assert!(b.error().is_none());
    }

    #[test]
    fn toggling_hidden_shows_dotfiles() {
        let (_t, _p, mut b) = fixture();
        b.toggle_hidden();
        assert_eq!(names(&b), ["a", ".hidden", "b.txt", "big.bin"]);
        b.toggle_hidden();
        assert_eq!(b.len(), 3);
    }

    #[test]
    fn navigate_back_forward_up() {
        let (_t, _p, mut b) = fixture();
        let root = b.dir().to_path_buf();
        assert!(!b.can_back());

        b.navigate(root.join("a"));
        settle(&mut b);
        assert_eq!(b.dir(), root.join("a"));
        assert!(b.can_back() && !b.can_forward());

        b.back();
        settle(&mut b);
        assert_eq!(b.dir(), root);
        assert!(b.can_forward());

        b.forward();
        settle(&mut b);
        assert_eq!(b.dir(), root.join("a"));

        b.up();
        settle(&mut b);
        assert_eq!(b.dir(), root);
    }

    #[test]
    fn failed_navigation_keeps_the_current_folder_and_reports() {
        let (_t, _p, mut b) = fixture();
        let root = b.dir().to_path_buf();
        b.navigate(root.join("nope"));
        settle(&mut b);
        assert_eq!(b.dir(), root);
        assert_eq!(b.len(), 3);
        assert!(b.error().unwrap().contains("nope"));
        assert!(!b.can_back(), "a failed navigation must not enter history");
    }

    #[test]
    fn rapid_navigation_ends_at_the_last_request() {
        let (_t, _p, mut b) = fixture();
        let root = b.dir().to_path_buf();
        b.navigate(root.join("a"));
        b.navigate(root.clone());
        settle(&mut b);
        assert_eq!(b.dir(), root);
    }

    #[test]
    fn sorting_by_size_descending() {
        let (_t, _p, mut b) = fixture();
        b.set_sort(SortSpec {
            key: SortKey::Size,
            ascending: false,
            ..SortSpec::default()
        });
        assert_eq!(names(&b), ["a", "big.bin", "b.txt"]);
    }

    #[test]
    fn folders_can_be_mixed_in_with_the_files() {
        let (_t, _p, mut b) = fixture();
        b.set_sort(SortSpec {
            key: SortKey::Size,
            ascending: false,
            folders_first: false,
        });
        // The folder a/ has size 0, so by size it sorts among the files, last.
        assert_eq!(names(&b), ["big.bin", "b.txt", "a"]);
        b.set_sort(SortSpec {
            folders_first: true,
            ..b.sort()
        });
        assert_eq!(names(&b), ["a", "big.bin", "b.txt"], "and back on top");
    }

    #[test]
    fn a_change_of_the_folders_first_choice_keeps_the_selection() {
        let (_t, _p, mut b) = fixture();
        b.click(2, false, false); // big.bin
        let picked = selected_names(&b).join(",");
        b.set_sort(SortSpec {
            folders_first: false,
            key: SortKey::Size,
            ascending: false,
        });
        assert_eq!(
            selected_names(&b).join(","),
            picked,
            "selection follows the item"
        );
    }

    fn selected_names(b: &Browser) -> Vec<&str> {
        b.selected_entries()
            .iter()
            .map(|e| e.name.as_str())
            .collect()
    }

    #[test]
    fn keyboard_selection_moves_and_clamps() {
        let (_t, _p, mut b) = fixture();
        b.move_focus(1, false);
        assert_eq!(selected_names(&b), ["a"]);
        for _ in 0..3 {
            b.move_focus(1, false);
        }
        assert_eq!(selected_names(&b), ["big.bin"]);
        assert_eq!(b.take_scroll_request(), Some(2));
        assert_eq!(b.take_scroll_request(), None);
        b.move_focus(-10, false);
        assert_eq!(selected_names(&b), ["a"]);
    }

    #[test]
    fn shift_arrows_extend_and_clicks_combine() {
        let (_t, _p, mut b) = fixture();
        b.click(0, false, false); // a
        b.move_focus(1, true);
        b.move_focus(1, true);
        assert_eq!(selected_names(&b), ["a", "b.txt", "big.bin"]);
        b.move_focus(-1, true);
        assert_eq!(selected_names(&b), ["a", "b.txt"]);

        b.click(2, true, false); // cmd-click adds
        assert_eq!(selected_names(&b), ["a", "b.txt", "big.bin"]);
        b.click(1, true, false); // cmd-click removes
        assert_eq!(selected_names(&b), ["a", "big.bin"]);
        b.click(0, false, true); // shift-click from the anchor (big.bin's neighbour click)
        assert_eq!(b.selection_len(), 2);
        b.select_all();
        assert_eq!(b.selection_len(), 3);
        b.clear_selection();
        assert_eq!(b.selection_len(), 0);
    }

    #[test]
    fn type_to_select_jumps_by_prefix() {
        let (_t, _p, mut b) = fixture();
        let now = Instant::now();
        b.type_to_select("b", now);
        assert_eq!(selected_names(&b), ["b.txt"]);
        b.type_to_select("i", now);
        assert_eq!(selected_names(&b), ["big.bin"]);
    }

    #[test]
    fn select_after_load_selects_new_items() {
        let (_t, _p, mut b) = fixture();
        let root = b.dir().to_path_buf();
        fs::write(root.join("new.txt"), "").unwrap();
        b.select_after_load(vec![root.join("new.txt"), root.join("gone")]);
        b.refresh();
        settle(&mut b);
        assert_eq!(selected_names(&b), ["new.txt"]);
        assert_eq!(b.take_scroll_request(), b.focus_index());
    }

    #[test]
    fn open_enters_folders_and_delegates_files() {
        let (_t, platform, mut b) = fixture();
        let root = b.dir().to_path_buf();
        b.open(1); // b.txt
        assert_eq!(*platform.opened.lock().unwrap(), [root.join("b.txt")]);
        b.open(0); // a/
        settle(&mut b);
        assert_eq!(b.dir(), root.join("a"));
    }

    #[test]
    fn watcher_change_reloads_and_keeps_selection() {
        let (_t, platform, mut b) = fixture();
        let root = b.dir().to_path_buf();
        b.click(1, false, false); // b.txt
        fs::write(root.join("new.txt"), "").unwrap();
        platform.fire_watchers();
        b.poll();
        settle(&mut b);
        assert!(names(&b).contains(&"new.txt".to_string()));
        assert_eq!(selected_names(&b), ["b.txt"]);
    }

    #[test]
    fn deleted_current_folder_falls_back_to_parent() {
        let (_t, platform, mut b) = fixture();
        let root = b.dir().to_path_buf();
        b.navigate(root.join("a"));
        settle(&mut b);
        fs::remove_dir(root.join("a")).unwrap();
        platform.fire_watchers();
        b.poll();
        settle(&mut b);
        assert_eq!(b.dir(), root);
        assert!(b.error().is_none());
    }

    #[test]
    fn selection_is_dropped_when_the_file_disappears() {
        let (_t, platform, mut b) = fixture();
        let root = b.dir().to_path_buf();
        b.click(0, false, false); // a
        fs::remove_dir(root.join("a")).unwrap();
        platform.fire_watchers();
        b.poll();
        settle(&mut b);
        assert_eq!(b.selection_len(), 0);
    }

    fn settle_search(b: &mut Browser) {
        let start = Instant::now();
        while b.search_running() {
            b.poll();
            assert!(start.elapsed() < Duration::from_secs(5), "search timed out");
            std::thread::sleep(Duration::from_millis(2));
        }
        b.poll();
    }

    #[test]
    fn search_replaces_the_listing_with_matches_from_subfolders() {
        let (_t, _p, mut b) = fixture();
        let root = b.dir().to_path_buf();
        fs::create_dir_all(root.join("a/deeper")).unwrap();
        fs::write(root.join("a/deeper/needle.txt"), "").unwrap();
        fs::write(root.join("needle-top.md"), "").unwrap();

        b.set_search("needle", SearchMode::Name);
        settle_search(&mut b);
        assert_eq!(names(&b), ["needle-top.md", "needle.txt"]);
        assert_eq!(b.search_query(), Some("needle"));
        // Results carry full paths, so the rest of the app works on them unchanged.
        assert_eq!(b.entry(1).unwrap().path, root.join("a/deeper/needle.txt"));

        b.clear_search();
        assert_eq!(
            names(&b),
            ["a", "b.txt", "big.bin"],
            "the folder listing is back"
        );
        assert!(b.search_query().is_none());
    }

    #[test]
    fn content_search_finds_files_by_what_is_inside_them() {
        let (_t, _p, mut b) = fixture();
        let root = b.dir().to_path_buf();
        fs::create_dir_all(root.join("a/deeper")).unwrap();
        fs::write(root.join("a/deeper/needle.log"), "a needle in a haystack").unwrap();

        b.set_search("needle", SearchMode::Contents);
        settle_search(&mut b);
        assert_eq!(names(&b), ["needle.log"], "found by content, not by name");
        assert_eq!(b.search_mode(), Some(SearchMode::Contents));

        // b.txt's own name doesn't match, but content search looks inside it too.
        b.set_search("abc", SearchMode::Contents);
        settle_search(&mut b);
        assert_eq!(names(&b), ["b.txt"]);
    }

    #[test]
    fn an_empty_query_ends_the_search() {
        let (_t, _p, mut b) = fixture();
        b.set_search("b.txt", SearchMode::Name);
        settle_search(&mut b);
        assert_eq!(names(&b), ["b.txt"]);
        b.set_search("   ", SearchMode::Name);
        assert!(b.search_query().is_none());
        assert_eq!(b.len(), 3);
    }

    #[test]
    fn a_new_search_does_not_mix_in_the_old_results() {
        let (_t, _p, mut b) = fixture();
        b.set_search("b", SearchMode::Name);
        b.set_search("big", SearchMode::Name); // immediately supersedes the first
        settle_search(&mut b);
        assert_eq!(names(&b), ["big.bin"]);
    }

    #[test]
    fn hidden_matches_appear_when_hidden_files_are_shown() {
        let (_t, _p, mut b) = fixture();
        let root = b.dir().to_path_buf();
        fs::create_dir(root.join(".vault")).unwrap();
        fs::write(root.join(".vault/secret.txt"), "").unwrap();

        b.set_search("secret", SearchMode::Name);
        settle_search(&mut b);
        assert!(names(&b).is_empty());

        b.set_show_hidden(true); // restarts the search including hidden folders
        settle_search(&mut b);
        assert_eq!(names(&b), ["secret.txt"]);
    }

    #[test]
    fn navigating_leaves_the_search() {
        let (_t, _p, mut b) = fixture();
        let root = b.dir().to_path_buf();
        b.set_search("txt", SearchMode::Name);
        settle_search(&mut b);
        b.navigate(root.join("a"));
        settle(&mut b);
        assert!(b.search_query().is_none());
    }

    #[test]
    fn selection_works_on_results_and_is_pruned_when_they_go_away() {
        let (_t, _p, mut b) = fixture();
        let root = b.dir().to_path_buf();
        fs::write(root.join("a/hit.txt"), "").unwrap();
        b.set_search("hit", SearchMode::Name);
        settle_search(&mut b);
        b.click(0, false, false);
        assert_eq!(b.selected_paths(), [root.join("a/hit.txt")]);
        b.clear_search();
        assert_eq!(
            b.selection_len(),
            0,
            "a result that isn't in this folder can't stay selected"
        );
    }

    #[test]
    fn results_follow_the_sort_order() {
        let (_t, _p, mut b) = fixture();
        b.set_search("b", SearchMode::Name);
        settle_search(&mut b);
        b.set_sort(SortSpec {
            key: SortKey::Size,
            ascending: false,
            ..SortSpec::default()
        });
        assert_eq!(names(&b), ["big.bin", "b.txt"]);
    }

    // ----- remembering the scroll position ------------------------------------------

    fn close(a: Option<f32>, b: f32) -> bool {
        a.is_some_and(|a| (a - b).abs() < 1e-6)
    }

    #[test]
    fn going_back_restores_the_scroll_fraction_of_the_folder() {
        let (_t, _p, mut b) = fixture();
        let root = b.dir().to_path_buf();
        b.report_scroll(0.66, 400.0);
        b.navigate(root.join("a"));
        settle(&mut b);
        assert!(
            close(b.take_scroll_fraction(), 0.0),
            "a new folder starts at the top"
        );
        b.report_scroll(0.2, 400.0);

        b.back();
        settle(&mut b);
        assert!(
            close(b.take_scroll_fraction(), 0.66),
            "back returns to where we were"
        );
        assert_eq!(
            b.take_scroll_fraction(),
            None,
            "the request is delivered once"
        );
    }

    #[test]
    fn going_up_restores_the_parents_position_and_forward_restores_the_child() {
        let (_t, _p, mut b) = fixture();
        let root = b.dir().to_path_buf();
        b.report_scroll(0.4, 400.0);
        b.navigate(root.join("a"));
        settle(&mut b);
        b.take_scroll_fraction();
        b.report_scroll(0.9, 400.0);

        b.up();
        settle(&mut b);
        assert!(
            close(b.take_scroll_fraction(), 0.4),
            "Up returns to the parent's position"
        );
        b.back(); // the history entry Up added: go back to the child
        settle(&mut b);
        assert!(close(b.take_scroll_fraction(), 0.9));
        b.forward();
        settle(&mut b);
        assert!(close(b.take_scroll_fraction(), 0.4), "Forward restores too");
    }

    #[test]
    fn opening_a_folder_afresh_starts_at_the_top_even_if_visited_before() {
        let (_t, _p, mut b) = fixture();
        let root = b.dir().to_path_buf();
        b.navigate(root.join("a"));
        settle(&mut b);
        b.take_scroll_fraction();
        b.report_scroll(0.7, 400.0);
        b.back();
        settle(&mut b);
        b.take_scroll_fraction();
        b.navigate(root.join("a")); // a fresh navigation, not Back/Forward/Up
        settle(&mut b);
        assert!(close(b.take_scroll_fraction(), 0.0));
    }

    #[test]
    fn a_reload_of_the_same_folder_does_not_move_the_scroll() {
        let (_t, _p, mut b) = fixture();
        b.report_scroll(0.5, 400.0);
        b.refresh();
        settle(&mut b);
        assert_eq!(b.take_scroll_fraction(), None);
        assert!((b.scroll_fraction() - 0.5).abs() < 1e-6);
    }

    #[test]
    fn search_results_do_not_overwrite_the_folders_position() {
        let (_t, _p, mut b) = fixture();
        b.report_scroll(0.5, 400.0);
        b.set_search("b", SearchMode::Name);
        settle_search(&mut b);
        b.report_scroll(0.0, 400.0); // the results list, scrolled to its top
        assert!((b.scroll_fraction() - 0.5).abs() < 1e-6);
        b.clear_search();
        b.report_scroll(0.5, 400.0);
    }

    #[test]
    fn scroll_fractions_are_kept_within_range() {
        let (_t, _p, mut b) = fixture();
        b.report_scroll(7.0, 400.0);
        assert_eq!(b.scroll_fraction(), 1.0);
        b.report_scroll(-3.0, 400.0);
        assert_eq!(b.scroll_fraction(), 0.0);
    }

    // ----- going to a typed path ----------------------------------------------------

    #[test]
    fn going_to_a_file_opens_its_folder_and_selects_it() {
        let (_t, _p, mut b) = fixture();
        let root = b.dir().to_path_buf();
        fs::write(root.join("a/inner.txt"), "").unwrap();
        b.go_to(root.join("a/inner.txt"));
        settle(&mut b);
        assert_eq!(b.dir(), root.join("a"));
        assert_eq!(b.selected_paths(), [root.join("a/inner.txt")]);
        assert_eq!(
            b.take_scroll_request(),
            b.focus_index(),
            "and it is scrolled into view"
        );
        assert!(b.focus_index().is_some());
    }

    #[test]
    fn going_to_a_file_in_the_current_folder_just_selects_and_scrolls_to_it() {
        let (_t, _p, mut b) = fixture();
        let root = b.dir().to_path_buf();
        b.go_to(root.join("big.bin"));
        settle(&mut b);
        assert_eq!(b.dir(), root, "still in the same folder");
        assert_eq!(b.selected_paths(), [root.join("big.bin")]);
        assert_eq!(b.take_scroll_request(), Some(2));
        assert!(!b.can_back(), "no pointless history entry");
    }

    #[test]
    fn going_to_a_folder_still_enters_it_and_selects_nothing() {
        let (_t, _p, mut b) = fixture();
        let root = b.dir().to_path_buf();
        b.click(1, false, false); // something selected in the old folder
        b.go_to(root.join("a"));
        settle(&mut b);
        assert_eq!(b.dir(), root.join("a"));
        assert_eq!(b.selection_len(), 0);
    }

    #[test]
    fn going_to_a_missing_path_reports_it_and_leaves_no_stale_selection() {
        let (_t, _p, mut b) = fixture();
        let root = b.dir().to_path_buf();
        b.go_to(root.join("nope.txt"));
        settle(&mut b);
        assert!(b.error().unwrap().contains("nope.txt"));
        assert_eq!(b.dir(), root);
        // If a file of that name shows up later, it must not be selected by a forgotten request.
        fs::write(root.join("nope.txt"), "").unwrap();
        b.refresh();
        settle(&mut b);
        assert_eq!(b.selection_len(), 0);
    }

    #[test]
    fn going_to_a_hidden_file_shows_hidden_files_so_it_can_be_seen() {
        let (_t, _p, mut b) = fixture();
        let root = b.dir().to_path_buf();
        assert!(!b.show_hidden());
        b.go_to(root.join(".hidden"));
        settle(&mut b);
        assert!(b.show_hidden(), "the file would otherwise be invisible");
        assert_eq!(b.selected_paths(), [root.join(".hidden")]);
        assert!(b.take_reveal_notice().unwrap().contains(".hidden"));
        assert_eq!(b.take_reveal_notice(), None, "the notice is delivered once");
    }

    #[test]
    fn an_ordinary_file_does_not_touch_the_hidden_setting() {
        let (_t, _p, mut b) = fixture();
        let root = b.dir().to_path_buf();
        b.go_to(root.join("b.txt"));
        settle(&mut b);
        assert!(!b.show_hidden());
        assert_eq!(b.take_reveal_notice(), None);
    }

    #[test]
    fn a_hidden_paste_result_does_not_change_the_hidden_setting() {
        // Only a typed path reveals hidden files; other "select these" requests never do.
        let (_t, _p, mut b) = fixture();
        let root = b.dir().to_path_buf();
        b.select_after_load(vec![root.join(".hidden")]);
        b.refresh();
        settle(&mut b);
        assert!(!b.show_hidden());
    }

    #[test]
    fn going_to_a_file_ends_a_search_so_the_file_is_visible() {
        let (_t, _p, mut b) = fixture();
        let root = b.dir().to_path_buf();
        b.set_search("big", SearchMode::Name);
        settle_search(&mut b);
        b.go_to(root.join("b.txt")); // not among the results, in the same folder
        settle(&mut b);
        assert!(b.search_query().is_none());
        assert_eq!(b.selected_paths(), [root.join("b.txt")]);
    }
}
