//! Directory listing. Linux has no package-folder convention like macOS's `.app`
//! bundles, so `EntryFlags::package` is always `false`; "hidden" is the plain
//! freedesktop convention of a leading dot.

use std::fs::Metadata;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use explore_core::entry::{EntryFlags, FileEntry, read_dir_with};

pub(crate) fn read_dir(dir: &Path) -> io::Result<Vec<FileEntry>> {
    read_dir_with(dir, &|path: &Path, _meta: &Metadata| EntryFlags {
        hidden: path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with('.')),
        package: false,
    })
}

pub(crate) fn same_volume(a: &Path, b: &Path) -> bool {
    match (a.metadata(), b.metadata()) {
        (Ok(a), Ok(b)) => a.dev() == b.dev(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dotfiles_are_hidden_and_nothing_is_a_package() {
        let t = tempfile::tempdir().unwrap();
        std::fs::write(t.path().join("plain.txt"), "x").unwrap();
        std::fs::write(t.path().join(".hidden"), "x").unwrap();
        std::fs::create_dir(t.path().join("Thing.app")).unwrap();

        let got = read_dir(t.path()).unwrap();
        let by = |n: &str| got.iter().find(|e| e.name == n).unwrap();
        assert!(!by("plain.txt").hidden);
        assert!(by(".hidden").hidden);
        assert!(
            !by("Thing.app").is_package,
            "no package convention on Linux"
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
