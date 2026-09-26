//! Directory listing. Windows has no package-folder convention like macOS's `.app`
//! bundles, so `EntryFlags::package` is always `false`; "hidden" is the real
//! `FILE_ATTRIBUTE_HIDDEN` bit, matching Explorer.

use std::fs::Metadata;
use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::Path;

use explore_core::entry::{EntryFlags, FileEntry, read_dir_with};

/// `FILE_ATTRIBUTE_HIDDEN` from `winnt.h`.
const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;

pub(crate) fn read_dir(dir: &Path) -> io::Result<Vec<FileEntry>> {
    read_dir_with(dir, &|_path: &Path, meta: &Metadata| EntryFlags {
        hidden: meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0,
        package: false,
    })
}

/// Same volume iff the two paths' drive/volume root matches. `canonicalize` resolves
/// symlinks/junctions and normalizes to a `\\?\C:\...` path, so comparing the drive
/// letter this way survives both.
pub(crate) fn same_volume(a: &Path, b: &Path) -> bool {
    fn root(path: &Path) -> Option<std::path::PathBuf> {
        let full = path.canonicalize().ok()?;
        full.components()
            .next()
            .map(|c| Path::new(&c).to_path_buf())
    }
    match (root(a), root(b)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_a_package_and_plain_files_are_not_hidden() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("plain.txt"), "x").unwrap();
        std::fs::create_dir(t.path().join("Thing.app")).unwrap();

        let got = read_dir(t.path()).unwrap();
        let by = |n: &str| got.iter().find(|e| e.name == n).unwrap();
        assert!(!by("plain.txt").hidden);
        assert!(
            !by("Thing.app").is_package,
            "no package convention on Windows"
        );
    }

    #[test]
    fn same_volume_of_a_dir_and_its_child() {
        let t = tempfile::tempdir().unwrap();
        let child = t.path().join("c");
        std::fs::write(&child, "").unwrap();
        assert!(same_volume(t.path(), &child));
        assert!(!same_volume(t.path(), &t.path().join("missing")));
    }
}
