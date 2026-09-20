//! Directory listing with macOS's notion of hidden files and packages.

use std::fs::Metadata;
use std::io;
use std::os::macos::fs::MetadataExt;
use std::path::Path;

use explore_core::entry::{EntryFlags, FileEntry, read_dir_with};

/// `UF_HIDDEN` from `<sys/stat.h>`: set by `chflags hidden` and the Finder.
const UF_HIDDEN: u32 = 0x8000;

/// Folders Finder shows as a single item. Matching on the extension keeps listing
/// fast and thread-safe (asking Launch Services per entry is neither).
const PACKAGE_EXTENSIONS: &[&str] = &[
    "app",
    "appex",
    "bundle",
    "framework",
    "kext",
    "mdimporter",
    "photoslibrary",
    "plugin",
    "prefpane",
    "qlgenerator",
    "rtfd",
    "saver",
    "xcodeproj",
    "xcworkspace",
    "xpc",
];

pub(crate) fn is_package(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| PACKAGE_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

pub(crate) fn read_dir(dir: &Path) -> io::Result<Vec<FileEntry>> {
    read_dir_with(dir, &|path: &Path, meta: &Metadata| EntryFlags {
        hidden: meta.st_flags() & UF_HIDDEN != 0,
        package: is_package(path),
    })
}

pub(crate) fn same_volume(a: &Path, b: &Path) -> bool {
    match (a.metadata(), b.metadata()) {
        (Ok(a), Ok(b)) => a.st_dev() == b.st_dev(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_by_extension() {
        assert!(is_package(Path::new("/Applications/Safari.app")));
        assert!(is_package(Path::new("x.XCODEPROJ")));
        assert!(!is_package(Path::new("/Users/alp/git")));
        assert!(!is_package(Path::new("notes.txt")));
    }

    #[test]
    fn lists_with_hidden_flag_and_packages() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir(t.path().join("Thing.app")).unwrap();
        std::fs::write(t.path().join("plain.txt"), "x").unwrap();
        let flagged = t.path().join("flagged.txt");
        std::fs::write(&flagged, "x").unwrap();
        assert!(
            std::process::Command::new("chflags")
                .arg("hidden")
                .arg(&flagged)
                .status()
                .unwrap()
                .success()
        );

        let got = read_dir(t.path()).unwrap();
        let by = |n: &str| got.iter().find(|e| e.name == n).unwrap();
        assert!(by("Thing.app").is_package);
        assert!(!by("plain.txt").hidden);
        assert!(by("flagged.txt").hidden, "UF_HIDDEN must count as hidden");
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
