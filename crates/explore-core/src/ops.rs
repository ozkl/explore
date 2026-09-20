//! File operations (std only): copy/move with progress, conflict prompts and
//! cancellation, plus rename, new folder and permanent delete.
//!
//! Nothing here overwrites without being told to: on a name clash the [`Observer`]
//! decides. Every operation reports what it actually did so it can be undone.

use std::ffi::OsStr;
use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// First free path in `dir` for `name`: `name`, then `stem copy.ext`, `stem copy 2.ext`, ...
pub fn unique_dest(dir: &Path, name: &OsStr) -> PathBuf {
    let first = dir.join(name);
    if first.symlink_metadata().is_err() {
        return first;
    }
    let as_path = Path::new(name);
    let stem = as_path.file_stem().unwrap_or(name).to_string_lossy();
    let ext = as_path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (1u32..)
        .map(|n| match n {
            1 => format!("{stem} copy{ext}"),
            n => format!("{stem} copy {n}{ext}"),
        })
        .map(|candidate| dir.join(candidate))
        .find(|p| p.symlink_metadata().is_err())
        .expect("u32 range exhausted")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferKind {
    Copy,
    Move,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    Replace,
    Skip,
    KeepBoth,
    Cancel,
}

/// Two items want the same name in the destination.
#[derive(Debug, Clone)]
pub struct Conflict {
    pub src: PathBuf,
    pub dest: PathBuf,
    /// Replacing is only offered when both sides are plain files.
    pub replaceable: bool,
    pub src_size: u64,
    pub dest_size: u64,
    pub src_modified: Option<SystemTime>,
    pub dest_modified: Option<SystemTime>,
}

#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub items_done: usize,
    pub items_total: usize,
    pub bytes_done: u64,
    pub bytes_total: u64,
    /// Name of the top-level item being worked on.
    pub current: String,
}

/// Receives progress and decides conflicts; implemented by the UI (or [`Quiet`]).
pub trait Observer {
    fn progress(&mut self, _progress: &Progress) {}
    fn conflict(&mut self, _conflict: &Conflict) -> Resolution {
        Resolution::KeepBoth
    }
    fn cancelled(&self) -> bool {
        false
    }
}

/// No progress, never cancelled, keeps both on any clash.
pub struct Quiet;
impl Observer for Quiet {}

/// What a transfer actually did, for the status line and for undo.
#[derive(Debug, Default)]
pub struct Outcome {
    /// New items created by copying (a created folder stands for its contents).
    pub copied: Vec<PathBuf>,
    /// `(from, to)` for every move performed.
    pub moved: Vec<(PathBuf, PathBuf)>,
    pub skipped: usize,
    pub replaced: usize,
    pub cancelled: bool,
}

impl Outcome {
    /// Overwritten files can't be brought back, so such a job isn't undoable.
    pub fn undoable(&self) -> bool {
        self.replaced == 0
    }

    /// Where the items ended up, for selecting them afterwards.
    pub fn destinations(&self) -> Vec<PathBuf> {
        self.copied
            .iter()
            .cloned()
            .chain(self.moved.iter().map(|(_, to)| to.clone()))
            .collect()
    }

    pub fn is_empty(&self) -> bool {
        self.copied.is_empty() && self.moved.is_empty()
    }
}

/// Copy or move `sources` into `dest_dir`. Stops at the first error and returns what
/// was done up to then.
pub fn transfer(
    kind: TransferKind,
    sources: &[PathBuf],
    dest_dir: &Path,
    observer: &mut dyn Observer,
) -> (Outcome, Option<io::Error>) {
    let sizes: Vec<u64> = sources.iter().map(|s| tree_size(s)).collect();
    let mut run = Run {
        kind,
        observer,
        out: Outcome::default(),
        progress: Progress {
            items_total: sources.len(),
            bytes_total: sizes.iter().sum(),
            ..Progress::default()
        },
    };
    let result = run.run(sources, dest_dir, &sizes);
    (run.out, result.err())
}

struct Run<'a> {
    kind: TransferKind,
    observer: &'a mut dyn Observer,
    out: Outcome,
    progress: Progress,
}

impl Run<'_> {
    fn run(&mut self, sources: &[PathBuf], dest_dir: &Path, sizes: &[u64]) -> io::Result<()> {
        self.observer.progress(&self.progress);
        for (src, size) in sources.iter().zip(sizes) {
            if self.observer.cancelled() {
                self.out.cancelled = true;
                return Ok(());
            }
            ensure_not_into_itself(src, dest_dir)?;
            let name = file_name(src)?;
            self.progress.current = name.to_string_lossy().into_owned();
            self.observer.progress(&self.progress);

            let bytes_before = self.progress.bytes_done;
            let dest = dest_dir.join(name);
            match self.kind {
                TransferKind::Copy => self.copy_item(src, dest, true)?,
                TransferKind::Move => self.move_item(src, dest)?,
            }
            if self.out.cancelled {
                return Ok(());
            }
            // A rename moves a whole tree at once; make the byte count catch up.
            self.progress.bytes_done = bytes_before + size;
            self.progress.items_done += 1;
            self.observer.progress(&self.progress);
        }
        Ok(())
    }

    /// Settle a name clash. Returns the path to write to, or `None` to skip the item.
    fn resolve(
        &mut self,
        src: &Path,
        dest: PathBuf,
        src_meta: &Metadata,
        dest_meta: &Metadata,
    ) -> Option<PathBuf> {
        let replaceable = src_meta.is_file() && dest_meta.is_file();
        let conflict = Conflict {
            src: src.to_path_buf(),
            dest: dest.clone(),
            replaceable,
            src_size: src_meta.len(),
            dest_size: dest_meta.len(),
            src_modified: src_meta.modified().ok(),
            dest_modified: dest_meta.modified().ok(),
        };
        match self.observer.conflict(&conflict) {
            Resolution::Replace if replaceable => {
                self.out.replaced += 1;
                Some(dest)
            }
            Resolution::Replace | Resolution::KeepBoth => Some(unique_dest(
                dest.parent().unwrap_or(Path::new("")),
                dest.file_name().unwrap_or_default(),
            )),
            Resolution::Skip => {
                self.out.skipped += 1;
                None
            }
            Resolution::Cancel => {
                self.out.cancelled = true;
                None
            }
        }
    }

    /// `record` is false for items inside a folder we just created: the folder itself
    /// is what undo needs to know about.
    fn copy_item(&mut self, src: &Path, mut dest: PathBuf, record: bool) -> io::Result<()> {
        if self.observer.cancelled() {
            self.out.cancelled = true;
            return Ok(());
        }
        let meta = src.symlink_metadata()?;
        if dest == src {
            // Pasting a copy into its own folder: make a "copy" beside it.
            dest = unique_dest(dest.parent().unwrap_or(Path::new("")), file_name(src)?);
        } else if let Ok(dest_meta) = dest.symlink_metadata() {
            if meta.is_dir() && dest_meta.is_dir() {
                for child in fs::read_dir(src)? {
                    let child = child?;
                    self.copy_item(&child.path(), dest.join(child.file_name()), record)?;
                    if self.out.cancelled {
                        break;
                    }
                }
                return Ok(());
            }
            match self.resolve(src, dest, &meta, &dest_meta) {
                Some(chosen) => dest = chosen,
                None => return Ok(()),
            }
        }
        self.copy_new(src, &dest, &meta, record)
    }

    fn copy_new(
        &mut self,
        src: &Path,
        dest: &Path,
        meta: &Metadata,
        record: bool,
    ) -> io::Result<()> {
        if meta.is_symlink() {
            copy_symlink(src, dest)?;
        } else if meta.is_dir() {
            fs::create_dir(dest)?;
            if record {
                self.out.copied.push(dest.to_path_buf());
            }
            for child in fs::read_dir(src)? {
                let child = child?;
                self.copy_item(&child.path(), dest.join(child.file_name()), false)?;
                if self.out.cancelled {
                    break;
                }
            }
            fs::set_permissions(dest, meta.permissions())?;
            return Ok(());
        } else {
            // Write beside the destination and rename into place, so a crash or
            // cancel never leaves a half-written file under the real name.
            let name = file_name(dest)?.to_string_lossy();
            let partial = dest.with_file_name(format!(".{name}.explore-part"));
            if let Err(e) = fs::copy(src, &partial).and_then(|_| fs::rename(&partial, dest)) {
                let _ = fs::remove_file(&partial);
                return Err(e);
            }
            self.progress.bytes_done += meta.len();
            self.observer.progress(&self.progress);
        }
        if record {
            self.out.copied.push(dest.to_path_buf());
        }
        Ok(())
    }

    fn move_item(&mut self, src: &Path, mut dest: PathBuf) -> io::Result<()> {
        if self.observer.cancelled() {
            self.out.cancelled = true;
            return Ok(());
        }
        if dest == src {
            return Ok(());
        }
        let meta = src.symlink_metadata()?;
        if let Ok(dest_meta) = dest.symlink_metadata() {
            if meta.is_dir() && dest_meta.is_dir() {
                // Merge: move the children across, then drop the emptied source folder.
                for child in fs::read_dir(src)? {
                    let child = child?;
                    self.move_item(&child.path(), dest.join(child.file_name()))?;
                    if self.out.cancelled {
                        return Ok(());
                    }
                }
                let _ = fs::remove_dir(src); // stays if something was skipped
                return Ok(());
            }
            match self.resolve(src, dest, &meta, &dest_meta) {
                Some(chosen) => dest = chosen,
                None => return Ok(()),
            }
        }
        match fs::rename(src, &dest) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
                self.copy_new(src, &dest, &meta, false)?;
                remove_tree(src)?;
            }
            Err(e) => return Err(e),
        }
        self.out.moved.push((src.to_path_buf(), dest));
        Ok(())
    }
}

fn file_name(path: &Path) -> io::Result<&OsStr> {
    path.file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))
}

fn ensure_not_into_itself(src: &Path, dest_dir: &Path) -> io::Result<()> {
    if src.symlink_metadata()?.is_dir() && dest_dir.canonicalize()?.starts_with(src.canonicalize()?)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "cannot put a folder inside itself",
        ));
    }
    Ok(())
}

/// Total bytes of all files under `path` (links count as zero). Errors count as zero.
fn tree_size(path: &Path) -> u64 {
    match path.symlink_metadata() {
        Ok(m) if m.is_dir() => fs::read_dir(path)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| tree_size(&e.path()))
            .sum(),
        Ok(m) if m.is_file() => m.len(),
        _ => 0,
    }
}

#[cfg(unix)]
fn copy_symlink(src: &Path, dest: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(fs::read_link(src)?, dest)
}

#[cfg(not(unix))]
fn copy_symlink(src: &Path, _dest: &Path) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        format!("symlinks are not supported here: {}", src.display()),
    ))
}

fn remove_tree(path: &Path) -> io::Result<()> {
    if path.symlink_metadata()?.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TreeStats {
    pub files: u64,
    pub folders: u64,
    pub bytes: u64,
}

/// Count what is inside `path` (the item itself included when it's a file). Doesn't follow
/// symlinks and skips what it can't read. Stops early, returning what it has so far, when
/// `cancel` is set.
pub fn tree_stats(path: &Path, cancel: &std::sync::atomic::AtomicBool) -> TreeStats {
    let mut stats = TreeStats::default();
    let mut stack = vec![path.to_path_buf()];
    while let Some(p) = stack.pop() {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            break;
        }
        let Ok(meta) = p.symlink_metadata() else {
            continue;
        };
        if meta.is_dir() {
            if p != path {
                stats.folders += 1;
            }
            if let Ok(read) = fs::read_dir(&p) {
                stack.extend(read.flatten().map(|e| e.path()));
            }
        } else {
            stats.files += 1;
            stats.bytes += meta.len();
        }
    }
    stats
}

/// Copy `src` into `dest_dir`, keeping both on a clash. Returns the new path.
pub fn copy_into(src: &Path, dest_dir: &Path) -> io::Result<PathBuf> {
    let (out, err) = transfer(
        TransferKind::Copy,
        &[src.to_path_buf()],
        dest_dir,
        &mut Quiet,
    );
    match err {
        Some(e) => Err(e),
        None => out
            .copied
            .into_iter()
            .next()
            .ok_or_else(|| io::Error::other("nothing was copied")),
    }
}

/// Move `src` into `dest_dir`, keeping both on a clash. Returns the new path; moving an
/// item into the folder it is already in does nothing.
pub fn move_into(src: &Path, dest_dir: &Path) -> io::Result<PathBuf> {
    if src.parent() == Some(dest_dir) {
        return Ok(src.to_path_buf());
    }
    let (out, err) = transfer(
        TransferKind::Move,
        &[src.to_path_buf()],
        dest_dir,
        &mut Quiet,
    );
    match err {
        Some(e) => Err(e),
        None => out
            .moved
            .into_iter()
            .next()
            .map(|(_, to)| to)
            .ok_or_else(|| io::Error::other("nothing was moved")),
    }
}

/// Move `from` to exactly `to` (renaming, or copy+delete across volumes). Fails if `to`
/// exists. Used to reverse earlier operations.
pub fn move_exact(from: &Path, to: &Path) -> io::Result<()> {
    if to.symlink_metadata().is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} exists", to.display()),
        ));
    }
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    match fs::rename(from, to) {
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => {
            let meta = from.symlink_metadata()?;
            let mut run = Run {
                kind: TransferKind::Copy,
                observer: &mut Quiet,
                out: Outcome::default(),
                progress: Progress::default(),
            };
            run.copy_new(from, to, &meta, false)?;
            remove_tree(from)
        }
        other => other,
    }
}

/// Rename `path` to `new_name` within its folder. Returns the new path.
pub fn rename(path: &Path, new_name: &str) -> io::Result<PathBuf> {
    let dest = path.with_file_name(new_name);
    let only_case_differs =
        file_name(path)?.to_string_lossy().to_lowercase() == new_name.to_lowercase();
    if dest.symlink_metadata().is_ok() && !only_case_differs {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("\"{new_name}\" already exists"),
        ));
    }
    fs::rename(path, &dest)?;
    Ok(dest)
}

/// Create "New folder" (or "New folder 2", ...) in `dir`.
pub fn new_folder(dir: &Path) -> io::Result<PathBuf> {
    for n in 1u32.. {
        let name = if n == 1 {
            "New folder".to_string()
        } else {
            format!("New folder {n}")
        };
        let path = dir.join(name);
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!("u32 range exhausted")
}

/// Delete `paths` for good. Returns how many were deleted and the first error, if any.
pub fn delete_permanently(
    paths: &[PathBuf],
    observer: &mut dyn Observer,
) -> (usize, Option<io::Error>) {
    let mut progress = Progress {
        items_total: paths.len(),
        ..Progress::default()
    };
    for path in paths {
        if observer.cancelled() {
            break;
        }
        progress.current = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        observer.progress(&progress);
        if let Err(e) = remove_tree(path) {
            return (progress.items_done, Some(e));
        }
        progress.items_done += 1;
    }
    observer.progress(&progress);
    (progress.items_done, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir_all(t.path().join("src/sub")).unwrap();
        fs::write(t.path().join("src/a.txt"), "a").unwrap();
        fs::write(t.path().join("src/sub/b.txt"), "b").unwrap();
        fs::create_dir(t.path().join("dst")).unwrap();
        t
    }

    /// Answers every clash the same way and counts how often it was asked.
    struct Always(Resolution, usize);
    impl Observer for Always {
        fn conflict(&mut self, _: &Conflict) -> Resolution {
            self.1 += 1;
            self.0
        }
    }

    struct CancelAfter(usize);
    impl Observer for CancelAfter {
        fn progress(&mut self, p: &Progress) {
            if p.items_done >= self.0 {
                self.0 = 0;
            }
        }
        fn cancelled(&self) -> bool {
            self.0 == 0
        }
    }

    fn read(p: PathBuf) -> String {
        fs::read_to_string(p).unwrap()
    }

    #[test]
    fn unique_dest_adds_copy_suffixes() {
        let t = tempfile::tempdir().unwrap();
        let name = OsStr::new("a.txt");
        assert_eq!(unique_dest(t.path(), name), t.path().join("a.txt"));
        fs::write(t.path().join("a.txt"), "").unwrap();
        assert_eq!(unique_dest(t.path(), name), t.path().join("a copy.txt"));
        fs::write(t.path().join("a copy.txt"), "").unwrap();
        assert_eq!(unique_dest(t.path(), name), t.path().join("a copy 2.txt"));
    }

    #[test]
    fn copies_a_folder_tree() {
        let t = tree();
        let dest = copy_into(&t.path().join("src"), &t.path().join("dst")).unwrap();
        assert_eq!(dest, t.path().join("dst/src"));
        assert_eq!(read(dest.join("sub/b.txt")), "b");
        assert!(t.path().join("src/a.txt").exists(), "source must remain");
    }

    #[test]
    fn copy_records_only_the_created_top_level_folder() {
        let t = tree();
        let (out, err) = transfer(
            TransferKind::Copy,
            &[t.path().join("src")],
            &t.path().join("dst"),
            &mut Quiet,
        );
        assert!(err.is_none());
        assert_eq!(out.copied, [t.path().join("dst/src")]);
    }

    #[test]
    fn move_removes_the_source() {
        let t = tree();
        let dest = move_into(&t.path().join("src/a.txt"), &t.path().join("dst")).unwrap();
        assert_eq!(read(dest), "a");
        assert!(!t.path().join("src/a.txt").exists());
    }

    #[test]
    fn move_never_overwrites_by_default() {
        let t = tree();
        fs::write(t.path().join("dst/a.txt"), "existing").unwrap();
        let dest = move_into(&t.path().join("src/a.txt"), &t.path().join("dst")).unwrap();
        assert_eq!(dest, t.path().join("dst/a copy.txt"));
        assert_eq!(read(t.path().join("dst/a.txt")), "existing");
    }

    #[test]
    fn move_into_current_folder_is_a_noop() {
        let t = tree();
        let file = t.path().join("src/a.txt");
        assert_eq!(move_into(&file, &t.path().join("src")).unwrap(), file);
        assert!(file.exists());
    }

    #[test]
    fn folder_cannot_go_inside_itself() {
        let t = tree();
        let src = t.path().join("src");
        for result in [
            copy_into(&src, &src.join("sub")),
            move_into(&src, &src.join("sub")),
        ] {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        }
        assert!(src.join("a.txt").exists());
    }

    #[test]
    fn conflict_replace_overwrites_and_marks_job_not_undoable() {
        let t = tree();
        fs::write(t.path().join("dst/a.txt"), "old").unwrap();
        let mut obs = Always(Resolution::Replace, 0);
        let (out, err) = transfer(
            TransferKind::Copy,
            &[t.path().join("src/a.txt")],
            &t.path().join("dst"),
            &mut obs,
        );
        assert!(err.is_none());
        assert_eq!(read(t.path().join("dst/a.txt")), "a");
        assert_eq!((obs.1, out.replaced, out.undoable()), (1, 1, false));
    }

    #[test]
    fn conflict_skip_leaves_both_untouched() {
        let t = tree();
        fs::write(t.path().join("dst/a.txt"), "old").unwrap();
        let mut obs = Always(Resolution::Skip, 0);
        let (out, _) = transfer(
            TransferKind::Move,
            &[t.path().join("src/a.txt")],
            &t.path().join("dst"),
            &mut obs,
        );
        assert_eq!(out.skipped, 1);
        assert!(out.is_empty());
        assert_eq!(read(t.path().join("dst/a.txt")), "old");
        assert!(t.path().join("src/a.txt").exists());
    }

    #[test]
    fn conflict_cancel_stops_the_whole_job() {
        let t = tree();
        fs::write(t.path().join("dst/a.txt"), "old").unwrap();
        fs::write(t.path().join("src/z.txt"), "z").unwrap();
        let srcs = [t.path().join("src/a.txt"), t.path().join("src/z.txt")];
        let (out, _) = transfer(
            TransferKind::Copy,
            &srcs,
            &t.path().join("dst"),
            &mut Always(Resolution::Cancel, 0),
        );
        assert!(out.cancelled);
        assert!(
            !t.path().join("dst/z.txt").exists(),
            "nothing after the cancel is processed"
        );
    }

    #[test]
    fn same_named_folders_merge_and_only_clashing_files_ask() {
        let t = tree();
        fs::create_dir_all(t.path().join("dst/src/sub")).unwrap();
        fs::write(t.path().join("dst/src/a.txt"), "old").unwrap();
        let mut obs = Always(Resolution::KeepBoth, 0);
        let (out, err) = transfer(
            TransferKind::Copy,
            &[t.path().join("src")],
            &t.path().join("dst"),
            &mut obs,
        );
        assert!(err.is_none());
        assert_eq!(obs.1, 1, "only a.txt clashes; the folders merge silently");
        assert_eq!(read(t.path().join("dst/src/a.txt")), "old");
        assert_eq!(read(t.path().join("dst/src/a copy.txt")), "a");
        assert_eq!(read(t.path().join("dst/src/sub/b.txt")), "b");
        assert!(out.undoable());
    }

    #[test]
    fn merging_a_move_empties_the_source_folder() {
        let t = tree();
        fs::create_dir_all(t.path().join("dst/src")).unwrap();
        let (out, err) = transfer(
            TransferKind::Move,
            &[t.path().join("src")],
            &t.path().join("dst"),
            &mut Quiet,
        );
        assert!(err.is_none());
        assert!(!t.path().join("src").exists());
        assert_eq!(read(t.path().join("dst/src/sub/b.txt")), "b");
        assert!(!out.moved.is_empty());
    }

    #[test]
    fn pasting_a_copy_into_its_own_folder_makes_a_copy_beside_it() {
        let t = tree();
        let (out, _) = transfer(
            TransferKind::Copy,
            &[t.path().join("src/a.txt")],
            &t.path().join("src"),
            &mut Quiet,
        );
        assert_eq!(out.copied, [t.path().join("src/a copy.txt")]);
    }

    #[test]
    fn cancel_between_items_keeps_finished_ones() {
        let t = tree();
        fs::write(t.path().join("src/z.txt"), "z").unwrap();
        let srcs = [t.path().join("src/a.txt"), t.path().join("src/z.txt")];
        let (out, err) = transfer(
            TransferKind::Copy,
            &srcs,
            &t.path().join("dst"),
            &mut CancelAfter(1),
        );
        assert!(err.is_none() && out.cancelled);
        assert_eq!(out.copied, [t.path().join("dst/a.txt")]);
        assert!(!t.path().join("dst/z.txt").exists());
    }

    #[test]
    fn progress_reaches_the_totals() {
        struct Last(Progress);
        impl Observer for Last {
            fn progress(&mut self, p: &Progress) {
                self.0 = p.clone();
            }
        }
        let t = tree();
        let mut obs = Last(Progress::default());
        transfer(
            TransferKind::Copy,
            &[t.path().join("src")],
            &t.path().join("dst"),
            &mut obs,
        );
        assert_eq!((obs.0.items_done, obs.0.items_total), (1, 1));
        assert_eq!((obs.0.bytes_done, obs.0.bytes_total), (2, 2));
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_copied_as_links() {
        let t = tree();
        std::os::unix::fs::symlink("a.txt", t.path().join("src/link")).unwrap();
        copy_into(&t.path().join("src/link"), &t.path().join("dst")).unwrap();
        let copy = t.path().join("dst/link");
        assert!(copy.symlink_metadata().unwrap().is_symlink());
        assert_eq!(fs::read_link(copy).unwrap(), Path::new("a.txt"));
    }

    #[test]
    fn rename_and_its_refusals() {
        let t = tree();
        let a = t.path().join("src/a.txt");
        let renamed = rename(&a, "renamed.txt").unwrap();
        assert_eq!(read(renamed.clone()), "a");
        assert!(!a.exists());
        fs::write(t.path().join("src/other.txt"), "").unwrap();
        assert_eq!(
            rename(&renamed, "other.txt").unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert!(
            rename(&renamed, "RENAMED.txt").is_ok(),
            "changing only the case is allowed"
        );
    }

    #[test]
    fn new_folder_picks_free_names() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(new_folder(t.path()).unwrap(), t.path().join("New folder"));
        assert_eq!(new_folder(t.path()).unwrap(), t.path().join("New folder 2"));
    }

    #[test]
    fn move_exact_refuses_to_overwrite() {
        let t = tree();
        assert!(move_exact(&t.path().join("src/a.txt"), &t.path().join("dst/a.txt")).is_ok());
        fs::write(t.path().join("src/a.txt"), "again").unwrap();
        assert_eq!(
            move_exact(&t.path().join("src/a.txt"), &t.path().join("dst/a.txt"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
    }

    #[test]
    fn tree_stats_counts_files_folders_and_bytes() {
        let t = tree();
        let stats = tree_stats(
            &t.path().join("src"),
            &std::sync::atomic::AtomicBool::new(false),
        );
        assert_eq!(
            stats,
            TreeStats {
                files: 2,
                folders: 1,
                bytes: 2
            }
        );
        let one = tree_stats(
            &t.path().join("src/a.txt"),
            &std::sync::atomic::AtomicBool::new(false),
        );
        assert_eq!(
            one,
            TreeStats {
                files: 1,
                folders: 0,
                bytes: 1
            }
        );
    }

    #[test]
    fn permanent_delete_removes_files_and_trees() {
        let t = tree();
        let (n, err) = delete_permanently(&[t.path().join("src")], &mut Quiet);
        assert_eq!((n, err.is_none()), (1, true));
        assert!(!t.path().join("src").exists());
    }
}
