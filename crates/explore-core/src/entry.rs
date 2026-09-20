//! What a directory listing is made of.

use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
}

/// Per-entry facts only the OS can answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EntryFlags {
    pub hidden: bool,
    /// A folder the OS treats as a single item (e.g. a macOS `.app` bundle).
    pub package: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    pub name: String,
    pub path: PathBuf,
    /// Symlinks are resolved: a link to a folder is a `Dir`.
    pub kind: EntryKind,
    pub is_symlink: bool,
    pub is_package: bool,
    pub hidden: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

impl FileEntry {
    /// True for folders you can navigate into (packages open as files instead).
    pub fn is_folder(&self) -> bool {
        self.kind == EntryKind::Dir && !self.is_package
    }

    pub fn extension(&self) -> Option<String> {
        Path::new(&self.name)
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .filter(|_| !self.name.starts_with('.') || self.name[1..].contains('.'))
    }

    /// A picture the OS can usually render a thumbnail for.
    pub fn is_image(&self) -> bool {
        self.kind == EntryKind::File
            && self.extension().is_some_and(|e| {
                matches!(
                    e.as_str(),
                    "png"
                        | "jpg"
                        | "jpeg"
                        | "gif"
                        | "bmp"
                        | "tif"
                        | "tiff"
                        | "webp"
                        | "heic"
                        | "heif"
                        | "ico"
                )
            })
    }

    /// Human-readable kind for the Type column.
    pub fn type_label(&self) -> String {
        type_label(&self.name, self.kind, self.is_package)
    }
}

/// The Type column text for an item with this name and nature.
pub fn type_label(name: &str, kind: EntryKind, is_package: bool) -> String {
    let ext = Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .filter(|_| !name.starts_with('.') || name[1..].contains('.'));
    match (kind, is_package, ext) {
        (EntryKind::Dir, true, Some(ext)) if ext == "app" => "Application".into(),
        (EntryKind::Dir, true, _) => "Package".into(),
        (EntryKind::Dir, false, _) => "Folder".into(),
        (EntryKind::File, _, Some(ext)) => format!("{} file", ext.to_uppercase()),
        (EntryKind::File, _, None) => "File".into(),
    }
}

/// List `dir`, asking `flags` (the platform) for hidden/package status. Entries whose
/// metadata can't be read are still listed, with defaults, rather than dropped.
pub fn read_dir_with(
    dir: &Path,
    flags: &dyn Fn(&Path, &Metadata) -> EntryFlags,
) -> io::Result<Vec<FileEntry>> {
    let mut out = Vec::new();
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_symlink = entry.file_type().is_ok_and(|t| t.is_symlink());
        // Follow links; a dangling link falls back to describing the link itself.
        let meta = fs::metadata(&path).or_else(|_| fs::symlink_metadata(&path));
        out.push(match meta {
            Ok(m) => {
                let f = flags(&path, &m);
                FileEntry {
                    kind: if m.is_dir() {
                        EntryKind::Dir
                    } else {
                        EntryKind::File
                    },
                    is_symlink,
                    is_package: f.package && m.is_dir(),
                    hidden: f.hidden || name.starts_with('.'),
                    size: if m.is_dir() { 0 } else { m.len() },
                    modified: m.modified().ok(),
                    name,
                    path,
                }
            }
            Err(_) => FileEntry {
                hidden: name.starts_with('.'),
                kind: EntryKind::File,
                is_symlink,
                is_package: false,
                size: 0,
                modified: None,
                name,
                path,
            },
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, kind: EntryKind, package: bool) -> FileEntry {
        FileEntry {
            name: name.into(),
            path: PathBuf::from(name),
            kind,
            is_symlink: false,
            is_package: package,
            hidden: false,
            size: 0,
            modified: None,
        }
    }

    #[test]
    fn type_labels() {
        assert_eq!(entry("a", EntryKind::Dir, false).type_label(), "Folder");
        assert_eq!(
            entry("Safari.app", EntryKind::Dir, true).type_label(),
            "Application"
        );
        assert_eq!(
            entry("x.PDF", EntryKind::File, false).type_label(),
            "PDF file"
        );
        assert_eq!(
            entry("Makefile", EntryKind::File, false).type_label(),
            "File"
        );
        assert_eq!(
            entry(".gitignore", EntryKind::File, false).type_label(),
            "File"
        );
    }

    #[test]
    fn images_are_recognised_by_extension() {
        assert!(entry("Photo.JPG", EntryKind::File, false).is_image());
        assert!(entry("x.heic", EntryKind::File, false).is_image());
        assert!(!entry("notes.txt", EntryKind::File, false).is_image());
        assert!(
            !entry("pics.png", EntryKind::Dir, false).is_image(),
            "a folder named like an image"
        );
    }

    #[test]
    fn lists_files_and_folders_with_flags() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("a.txt"), "12345").unwrap();
        fs::write(t.path().join(".secret"), "").unwrap();
        fs::create_dir(t.path().join("Thing.app")).unwrap();
        fs::create_dir(t.path().join("docs")).unwrap();

        let flags = |p: &Path, _: &Metadata| EntryFlags {
            hidden: false,
            package: p.extension().is_some_and(|e| e == "app"),
        };
        let mut got = read_dir_with(t.path(), &flags).unwrap();
        got.sort_by(|a, b| a.name.cmp(&b.name));
        let names: Vec<_> = got.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, [".secret", "Thing.app", "a.txt", "docs"]);

        let by = |n: &str| got.iter().find(|e| e.name == n).unwrap();
        assert!(by(".secret").hidden, "dotfiles are hidden");
        assert!(by("Thing.app").is_package && !by("Thing.app").is_folder());
        assert!(by("docs").is_folder());
        assert_eq!(by("a.txt").size, 5);
        assert!(by("a.txt").modified.is_some());
    }

    #[test]
    fn missing_dir_is_an_error() {
        let t = tempfile::tempdir().unwrap();
        assert!(read_dir_with(&t.path().join("nope"), &|_, _| EntryFlags::default()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn dangling_symlink_is_still_listed() {
        let t = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(t.path().join("gone"), t.path().join("link")).unwrap();
        let got = read_dir_with(t.path(), &|_, _| EntryFlags::default()).unwrap();
        assert_eq!(got.len(), 1);
        assert!(got[0].is_symlink);
    }
}
