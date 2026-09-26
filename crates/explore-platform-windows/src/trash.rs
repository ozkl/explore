//! Moving items to the Recycle Bin, recoverably (Explorer's own "Restore" handles
//! bringing them back — unlike the freedesktop trash spec, Windows doesn't expose a
//! plain filesystem path for where an item landed, so `Trashed::trashed` is left empty).

use std::path::PathBuf;

use explore_platform::{TrashResult, Trashed};

pub(crate) fn trash(paths: &[PathBuf]) -> TrashResult {
    let mut result = TrashResult::default();
    for path in paths {
        match trash::delete(path) {
            Ok(()) => result.trashed.push(Trashed {
                original: path.clone(),
                trashed: PathBuf::new(),
            }),
            Err(e) => result.failed.push((path.clone(), e.to_string())),
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trashes_a_file_and_reports_failures_separately() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("explore-trash-test.txt");
        std::fs::write(&file, "bye").unwrap();
        let missing = dir.path().join("does-not-exist.txt");

        let result = trash(&[file.clone(), missing.clone()]);

        assert!(!file.exists(), "original must be gone");
        assert_eq!(result.trashed.len(), 1);
        assert_eq!(result.trashed[0].original, file);
        assert_eq!(result.failed.len(), 1);
        assert_eq!(result.failed[0].0, missing);
    }
}
