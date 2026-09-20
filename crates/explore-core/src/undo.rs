//! Undo history for file operations.

use std::io;
use std::path::PathBuf;

use crate::ops::move_exact;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UndoEntry {
    /// `(from, to)` pairs: undo moves each back.
    Moved(Vec<(PathBuf, PathBuf)>),
    /// Items created by a copy: undo trashes them.
    Copied(Vec<PathBuf>),
    Renamed {
        from: PathBuf,
        to: PathBuf,
    },
    /// A folder we created: undo trashes it.
    CreatedFolder(PathBuf),
    /// `(original, trashed)` pairs: undo puts each back.
    Trashed(Vec<(PathBuf, PathBuf)>),
}

impl UndoEntry {
    pub fn label(&self) -> String {
        fn items(n: usize) -> String {
            format!("{n} item{}", if n == 1 { "" } else { "s" })
        }
        match self {
            Self::Moved(v) => format!("move of {}", items(v.len())),
            Self::Copied(v) => format!("copy of {}", items(v.len())),
            Self::Renamed { .. } => "rename".into(),
            Self::CreatedFolder(_) => "new folder".into(),
            Self::Trashed(v) => format!("delete of {}", items(v.len())),
        }
    }
}

#[derive(Debug, Default)]
pub struct UndoStack {
    entries: Vec<UndoEntry>,
}

impl UndoStack {
    const LIMIT: usize = 50;

    pub fn push(&mut self, entry: UndoEntry) {
        self.entries.push(entry);
        if self.entries.len() > Self::LIMIT {
            self.entries.remove(0);
        }
    }

    pub fn peek(&self) -> Option<&UndoEntry> {
        self.entries.last()
    }

    pub fn pop(&mut self) -> Option<UndoEntry> {
        self.entries.pop()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// Reverse `entry`. `trash` moves items to the OS trash (the platform's job).
pub fn undo(
    entry: &UndoEntry,
    trash: &mut dyn FnMut(&[PathBuf]) -> io::Result<()>,
) -> io::Result<()> {
    match entry {
        UndoEntry::Moved(pairs) => {
            for (from, to) in pairs.iter().rev() {
                move_exact(to, from)?;
            }
            Ok(())
        }
        UndoEntry::Copied(paths) => trash(paths),
        UndoEntry::Renamed { from, to } => move_exact(to, from),
        UndoEntry::CreatedFolder(path) => trash(std::slice::from_ref(path)),
        UndoEntry::Trashed(pairs) => {
            for (original, trashed) in pairs {
                move_exact(trashed, original)?;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::ops::{self, Quiet, TransferKind, transfer};

    /// A stand-in trash: moves items into `bin`.
    fn fake_trash(bin: PathBuf) -> impl FnMut(&[PathBuf]) -> io::Result<()> {
        move |paths| {
            for p in paths {
                fs::rename(p, bin.join(p.file_name().unwrap()))?;
            }
            Ok(())
        }
    }

    fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let t = tempfile::tempdir().unwrap();
        let (a, b) = (t.path().join("a"), t.path().join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::create_dir(t.path().join("bin")).unwrap();
        (t, a, b)
    }

    #[test]
    fn undo_a_move() {
        let (t, a, b) = setup();
        fs::write(a.join("f.txt"), "x").unwrap();
        let (out, _) = transfer(TransferKind::Move, &[a.join("f.txt")], &b, &mut Quiet);
        undo(
            &UndoEntry::Moved(out.moved),
            &mut fake_trash(t.path().join("bin")),
        )
        .unwrap();
        assert!(a.join("f.txt").exists() && !b.join("f.txt").exists());
    }

    #[test]
    fn undo_a_copy_trashes_the_copy_only() {
        let (t, a, b) = setup();
        fs::write(a.join("f.txt"), "x").unwrap();
        let (out, _) = transfer(TransferKind::Copy, &[a.join("f.txt")], &b, &mut Quiet);
        undo(
            &UndoEntry::Copied(out.copied),
            &mut fake_trash(t.path().join("bin")),
        )
        .unwrap();
        assert!(a.join("f.txt").exists() && !b.join("f.txt").exists());
        assert!(t.path().join("bin/f.txt").exists());
    }

    #[test]
    fn undo_a_rename_and_a_new_folder() {
        let (t, a, _) = setup();
        fs::write(a.join("f.txt"), "x").unwrap();
        let to = ops::rename(&a.join("f.txt"), "g.txt").unwrap();
        undo(
            &UndoEntry::Renamed {
                from: a.join("f.txt"),
                to,
            },
            &mut fake_trash(t.path().join("bin")),
        )
        .unwrap();
        assert!(a.join("f.txt").exists());

        let folder = ops::new_folder(&a).unwrap();
        undo(
            &UndoEntry::CreatedFolder(folder.clone()),
            &mut fake_trash(t.path().join("bin")),
        )
        .unwrap();
        assert!(!folder.exists());
    }

    #[test]
    fn undo_a_trash_puts_the_item_back() {
        let (t, a, _) = setup();
        fs::write(a.join("f.txt"), "x").unwrap();
        let trashed = t.path().join("bin/f.txt");
        fs::rename(a.join("f.txt"), &trashed).unwrap();
        undo(
            &UndoEntry::Trashed(vec![(a.join("f.txt"), trashed)]),
            &mut fake_trash(t.path().join("bin")),
        )
        .unwrap();
        assert!(a.join("f.txt").exists());
    }

    #[test]
    fn undo_refuses_when_the_original_spot_is_taken() {
        let (t, a, b) = setup();
        fs::write(a.join("f.txt"), "x").unwrap();
        let (out, _) = transfer(TransferKind::Move, &[a.join("f.txt")], &b, &mut Quiet);
        fs::write(a.join("f.txt"), "someone else's").unwrap();
        let err = undo(
            &UndoEntry::Moved(out.moved),
            &mut fake_trash(t.path().join("bin")),
        )
        .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(
            fs::read_to_string(a.join("f.txt")).unwrap(),
            "someone else's"
        );
    }

    #[test]
    fn stack_is_last_in_first_out_and_bounded() {
        let mut s = UndoStack::default();
        assert!(s.is_empty());
        for i in 0..60 {
            s.push(UndoEntry::CreatedFolder(PathBuf::from(format!("/f{i}"))));
        }
        assert_eq!(s.pop(), Some(UndoEntry::CreatedFolder("/f59".into())));
        let mut n = 1;
        while s.pop().is_some() {
            n += 1;
        }
        assert_eq!(n, 50);
    }
}
