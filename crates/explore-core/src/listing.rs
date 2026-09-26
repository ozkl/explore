//! Sorting a directory listing.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::entry::FileEntry;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortKey {
    Name,
    Modified,
    Type,
    Size,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortSpec {
    pub key: SortKey,
    pub ascending: bool,
    /// Keep folders above files, whatever the sort. When off, folders and files are ordered
    /// together by the sort key. Settings saved before this existed have no such key, and
    /// folders were always first then, so a missing one means on.
    #[serde(default = "folders_first_by_default")]
    pub folders_first: bool,
}

fn folders_first_by_default() -> bool {
    true
}

impl Default for SortSpec {
    fn default() -> Self {
        Self {
            key: SortKey::Name,
            ascending: true,
            folders_first: true,
        }
    }
}

impl SortSpec {
    /// Explorer's header click: same column flips direction, a new column starts
    /// ascending (newest/largest first would be surprising for names).
    pub fn toggled(self, key: SortKey) -> Self {
        if self.key == key {
            Self {
                key,
                ascending: !self.ascending,
                ..self
            }
        } else {
            Self {
                key,
                ascending: true,
                ..self
            }
        }
    }
}

/// Sort in place. With `folders_first`, folders come first and the direction only applies
/// within each group; without it, everything is ordered together.
pub fn sort_entries(entries: &mut [FileEntry], spec: SortSpec) {
    entries.sort_by(|a, b| {
        let groups = if spec.folders_first {
            (!a.is_folder()).cmp(&!b.is_folder())
        } else {
            Ordering::Equal
        };
        groups.then_with(|| {
            let ord = match spec.key {
                SortKey::Name => natural_cmp(&a.name, &b.name),
                SortKey::Modified => a
                    .modified
                    .cmp(&b.modified)
                    .then_with(|| natural_cmp(&a.name, &b.name)),
                SortKey::Type => natural_cmp(&a.type_label(), &b.type_label())
                    .then_with(|| natural_cmp(&a.name, &b.name)),
                SortKey::Size => a
                    .size
                    .cmp(&b.size)
                    .then_with(|| natural_cmp(&a.name, &b.name)),
            };
            if spec.ascending { ord } else { ord.reverse() }
        })
    });
}

/// Case-insensitive comparison that orders digit runs by value, so `file2` < `file10`.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut ai, mut bi) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return a.cmp(b), // equal ignoring case: keep the order stable
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let da = take_digits(&mut ai);
                let db = take_digits(&mut bi);
                let (ta, tb) = (da.trim_start_matches('0'), db.trim_start_matches('0'));
                let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(x), Some(y)) => {
                ai.next();
                bi.next();
                let ord = x.to_lowercase().cmp(y.to_lowercase());
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

fn take_digits(it: &mut std::iter::Peekable<std::str::Chars<'_>>) -> String {
    let mut s = String::new();
    while let Some(c) = it.next_if(char::is_ascii_digit) {
        s.push(c);
    }
    s
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{Duration, UNIX_EPOCH};

    use super::*;
    use crate::entry::EntryKind;

    fn file(name: &str, size: u64, secs: u64) -> FileEntry {
        FileEntry {
            name: name.into(),
            path: PathBuf::from(name),
            kind: EntryKind::File,
            is_symlink: false,
            is_package: false,
            hidden: false,
            size,
            modified: Some(UNIX_EPOCH + Duration::from_secs(secs)),
        }
    }

    fn dir(name: &str) -> FileEntry {
        FileEntry {
            kind: EntryKind::Dir,
            ..file(name, 0, 0)
        }
    }

    fn names(v: &[FileEntry]) -> Vec<&str> {
        v.iter().map(|e| e.name.as_str()).collect()
    }

    #[test]
    fn natural_order() {
        let mut v = ["file10", "File2", "file1", "file02", "Zed", "apple"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["apple", "file1", "File2", "file02", "file10", "Zed"]);
    }

    #[test]
    fn huge_numbers_do_not_overflow() {
        let a = "x99999999999999999999999999";
        let b = "x100000000000000000000000000";
        assert_eq!(natural_cmp(a, b), Ordering::Less);
    }

    #[test]
    fn folders_first_in_both_directions() {
        let mut v = vec![file("b", 1, 1), dir("z"), file("a", 2, 2), dir("m")];
        sort_entries(&mut v, SortSpec::default());
        assert_eq!(names(&v), ["m", "z", "a", "b"]);
        sort_entries(
            &mut v,
            SortSpec {
                key: SortKey::Name,
                ascending: false,
                ..SortSpec::default()
            },
        );
        assert_eq!(names(&v), ["z", "m", "b", "a"]);
    }

    #[test]
    fn without_folders_first_files_and_folders_are_ordered_together() {
        let mixed = |ascending| SortSpec {
            ascending,
            folders_first: false,
            ..SortSpec::default()
        };
        let mut v = vec![file("b", 1, 1), dir("z"), file("a", 2, 2), dir("m")];
        sort_entries(&mut v, mixed(true));
        assert_eq!(
            names(&v),
            ["a", "b", "m", "z"],
            "by name, folders among the files"
        );
        sort_entries(&mut v, mixed(false));
        assert_eq!(names(&v), ["z", "m", "b", "a"]);

        // Other keys mix them too: a folder's date is compared like a file's.
        let mut v = vec![file("f-old", 1, 10), dir("d-mid"), file("f-new", 1, 30)];
        v[1].modified = Some(UNIX_EPOCH + Duration::from_secs(20));
        sort_entries(
            &mut v,
            SortSpec {
                key: SortKey::Modified,
                ..mixed(true)
            },
        );
        assert_eq!(names(&v), ["f-old", "d-mid", "f-new"]);
        sort_entries(&mut v, SortSpec::default());
        assert_eq!(
            names(&v),
            ["d-mid", "f-new", "f-old"],
            "and folders first puts it back"
        );
    }

    #[test]
    fn a_header_click_keeps_the_folders_first_choice() {
        let mixed = SortSpec {
            folders_first: false,
            ..SortSpec::default()
        };
        assert!(!mixed.toggled(SortKey::Name).folders_first, "same column");
        assert!(
            !mixed.toggled(SortKey::Size).folders_first,
            "another column"
        );
    }

    #[test]
    fn a_saved_sort_without_the_key_means_folders_first() {
        let old: SortSpec = serde_json::from_str(r#"{"key": "Size", "ascending": false}"#).unwrap();
        assert_eq!(
            old,
            SortSpec {
                key: SortKey::Size,
                ascending: false,
                folders_first: true,
            }
        );
        let off = SortSpec {
            folders_first: false,
            ..SortSpec::default()
        };
        let round: SortSpec = serde_json::from_str(&serde_json::to_string(&off).unwrap()).unwrap();
        assert_eq!(round, off);
    }

    #[test]
    fn sorts_by_size_and_date() {
        let mut v = vec![file("a", 30, 1), file("b", 10, 3), file("c", 20, 2)];
        let spec = |key| SortSpec {
            key,
            ..SortSpec::default()
        };
        sort_entries(&mut v, spec(SortKey::Size));
        assert_eq!(names(&v), ["b", "c", "a"]);
        sort_entries(&mut v, spec(SortKey::Modified));
        assert_eq!(names(&v), ["a", "c", "b"]);
    }

    #[test]
    fn header_click_toggles_or_resets() {
        let s = SortSpec::default().toggled(SortKey::Name);
        assert!(!s.ascending);
        let s = s.toggled(SortKey::Size);
        assert_eq!((s.key, s.ascending), (SortKey::Size, true));
    }
}
