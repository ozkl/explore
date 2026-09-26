//! Moving items to the freedesktop Trash (`$XDG_DATA_HOME/Trash`), recoverably.
//!
//! The `trash` crate's `delete`/`delete_all` don't hand back where an item ended up, so
//! we snapshot `os_limited::list()` before and after and match the newly-appeared items
//! back to the paths we just trashed by (parent, name) — the pairing this crate itself
//! uses to describe an item's original location.

use std::collections::HashSet;
use std::path::PathBuf;

use explore_platform::{TrashResult, Trashed};
use trash::TrashItem;

/// Where the freedesktop spec keeps the trashed copy of `item`: `<Trash>/files/<stem>`,
/// where `<Trash>` is `item.id`'s grandparent (`item.id` is the path to the `.trashinfo`
/// file in `<Trash>/info/`) and `<stem>` drops only the `.trashinfo` suffix, leaving the
/// original name (dots and all) intact.
fn files_path_for(item: &TrashItem) -> Option<PathBuf> {
    let info_path = PathBuf::from(&item.id);
    let trash_root = info_path.parent()?.parent()?;
    let stem = info_path.file_stem()?;
    Some(trash_root.join("files").join(stem))
}

pub(crate) fn trash(paths: &[PathBuf]) -> TrashResult {
    let mut result = TrashResult::default();
    if paths.is_empty() {
        return result;
    }

    let before: HashSet<std::ffi::OsString> = trash::os_limited::list()
        .map(|items| items.into_iter().map(|i| i.id).collect())
        .unwrap_or_default();

    let mut deleted = Vec::new();
    for path in paths {
        match trash::delete(path) {
            Ok(()) => deleted.push(path.clone()),
            Err(e) => result.failed.push((path.clone(), e.to_string())),
        }
    }
    if deleted.is_empty() {
        return result;
    }

    let mut new_items: Vec<TrashItem> = trash::os_limited::list()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !before.contains(&i.id))
        .collect();

    for path in deleted {
        let name = path.file_name();
        let parent = path.parent();
        let pos = new_items.iter().position(|i| {
            Some(i.name.as_os_str()) == name && Some(i.original_parent.as_path()) == parent
        });
        let trashed = pos
            .map(|i| new_items.remove(i))
            .and_then(|item| files_path_for(&item))
            .unwrap_or_default();
        result.trashed.push(Trashed {
            original: path,
            trashed,
        });
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::Mutex;

    /// `trash`'s freedesktop backend reads `$XDG_DATA_HOME` at call time; serialize tests
    /// that override it so they don't race each other's env var.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    /// Point the freedesktop trash at a scratch dir for the duration of `f`, restoring
    /// the previous value (if any) afterwards.
    fn with_scratch_trash<T>(f: impl FnOnce(&Path) -> T) -> T {
        let _guard = ENV_LOCK.lock().unwrap();
        let data_home = tempfile::tempdir().unwrap();
        let previous = std::env::var_os("XDG_DATA_HOME");
        unsafe { std::env::set_var("XDG_DATA_HOME", data_home.path()) };
        let result = f(data_home.path());
        match previous {
            Some(v) => unsafe { std::env::set_var("XDG_DATA_HOME", v) },
            None => unsafe { std::env::remove_var("XDG_DATA_HOME") },
        }
        result
    }

    #[test]
    fn trashes_a_file_and_reports_where_it_went() {
        with_scratch_trash(|_data_home| {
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
            assert!(item.trashed.to_string_lossy().contains("Trash"));
            assert_eq!(result.failed.len(), 1);
            assert_eq!(result.failed[0].0, missing);
        });
    }

    #[test]
    fn an_empty_batch_does_nothing() {
        let result = trash(&[]);
        assert!(result.trashed.is_empty() && result.failed.is_empty());
    }
}
