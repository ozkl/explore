//! Moving items to the Trash (recoverable, with Finder's "Put Back" information).

use std::path::{Path, PathBuf};

use explore_platform::{TrashResult, Trashed};
use objc2::rc::Retained;
use objc2_foundation::{NSFileManager, NSString, NSURL};

pub(crate) fn trash(paths: &[PathBuf]) -> TrashResult {
    let manager = NSFileManager::defaultManager();
    let mut result = TrashResult::default();
    for path in paths {
        let url = file_url(path);
        let mut resulting: Option<Retained<NSURL>> = None;
        match manager.trashItemAtURL_resultingItemURL_error(&url, Some(&mut resulting)) {
            Ok(()) => {
                let trashed = resulting
                    .and_then(|u| u.path())
                    .map(|p| PathBuf::from(p.to_string()))
                    .unwrap_or_default();
                result.trashed.push(Trashed {
                    original: path.clone(),
                    trashed,
                });
            }
            Err(e) => result
                .failed
                .push((path.clone(), e.localizedDescription().to_string())),
        }
    }
    result
}

fn file_url(path: &Path) -> Retained<NSURL> {
    NSURL::fileURLWithPath_isDirectory(&NSString::from_str(&path.to_string_lossy()), path.is_dir())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trashes_a_file_and_reports_where_it_went() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("explore-trash-test.txt");
        std::fs::write(&file, "bye").unwrap();
        let missing = dir.path().join("does-not-exist.txt");

        let result = trash(&[file.clone(), missing.clone()]);

        assert!(!file.exists(), "original must be gone");
        assert_eq!(result.trashed.len(), 1);
        let item = &result.trashed[0];
        assert_eq!(item.original, file);
        assert_eq!(std::fs::read_to_string(&item.trashed).unwrap(), "bye");
        assert!(item.trashed.to_string_lossy().contains(".Trash"));
        assert_eq!(result.failed.len(), 1);
        assert_eq!(result.failed[0].0, missing);

        // Leave the user's Trash as we found it.
        std::fs::remove_file(&item.trashed).unwrap();
    }
}
