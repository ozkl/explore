//! Finding files by name: the matching rule, and a cancellable walk over a folder tree.

use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::entry::FileEntry;

/// Case-insensitive. Plain text matches anywhere in the name; a query with `*` or `?`
/// must match the whole name (`*.rs`, `report-??.pdf`).
pub fn matches(query: &str, name: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let n = name.to_lowercase();
    if q.contains(['*', '?']) {
        glob(q.as_bytes(), n.as_bytes())
    } else {
        n.contains(&q)
    }
}

/// `*` = any run of bytes, `?` = any one byte. Iterative, so hostile patterns can't blow
/// the stack or go exponential.
fn glob(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == b'?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == b'*' {
            star = Some(p);
            mark = t;
            p += 1;
        } else if let Some(s) = star {
            p = s + 1;
            mark += 1;
            t = mark;
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == b'*')
}

pub struct SearchOptions {
    pub include_hidden: bool,
    /// Stop after this many matches.
    pub limit: usize,
}

/// Breadth-first search below `root` for names matching `query`. `list` reads one
/// folder (the platform's `read_dir`, so hidden/package flags are right). Matches are
/// handed to `emit` a folder at a time. Returns how many were found. Stops promptly when
/// `cancel` is set. Symlinked folders are listed but not entered, so cycles can't loop.
pub fn search_tree(
    root: &Path,
    query: &str,
    opts: &SearchOptions,
    list: &dyn Fn(&Path) -> io::Result<Vec<FileEntry>>,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(Vec<FileEntry>),
) -> usize {
    let mut found = 0;
    let mut queue = VecDeque::from([root.to_path_buf()]);
    while let Some(dir) = queue.pop_front() {
        if cancel.load(Ordering::Relaxed) || found >= opts.limit {
            break;
        }
        let Ok(entries) = list(&dir) else { continue };
        let mut batch = Vec::new();
        for entry in entries {
            if entry.hidden && !opts.include_hidden {
                continue;
            }
            if entry.is_folder() && !entry.is_symlink {
                queue.push_back(entry.path.clone());
            }
            if matches(query, &entry.name) && found + batch.len() < opts.limit {
                batch.push(entry);
            }
        }
        found += batch.len();
        if !batch.is_empty() {
            emit(batch);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::entry::{EntryFlags, read_dir_with};

    #[test]
    fn plain_text_matches_anywhere_case_insensitively() {
        assert!(matches("port", "Report.PDF"));
        assert!(matches("  RePo ", "report.pdf"));
        assert!(!matches("xyz", "report.pdf"));
        assert!(matches("", "anything"), "an empty query matches everything");
    }

    #[test]
    fn wildcards_match_the_whole_name() {
        assert!(matches("*.rs", "main.rs"));
        assert!(!matches("*.rs", "main.rs.bak"));
        assert!(matches("report-??.pdf", "Report-01.pdf"));
        assert!(!matches("report-??.pdf", "report-1.pdf"));
        assert!(matches("a*b*c", "aXXbYYc"));
        assert!(!matches("a*b*c", "aXXbYY"));
        assert!(matches("*", "x"));
    }

    #[test]
    fn pathological_patterns_finish_quickly() {
        let text = "a".repeat(5000);
        assert!(!matches("a*a*a*a*a*a*a*a*a*b", &text));
    }

    fn list(dir: &Path) -> io::Result<Vec<FileEntry>> {
        read_dir_with(dir, &|_, _| EntryFlags::default())
    }

    fn fixture() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        for d in ["a", "a/deep", "b", ".hid"] {
            fs::create_dir_all(t.path().join(d)).unwrap();
        }
        for f in [
            "a/notes.txt",
            "a/deep/notes-old.txt",
            "b/other.md",
            ".hid/notes.txt",
            "notes.md",
        ] {
            fs::write(t.path().join(f), "").unwrap();
        }
        t
    }

    fn run(t: &Path, query: &str, hidden: bool, limit: usize) -> Vec<String> {
        let mut names = Vec::new();
        let opts = SearchOptions {
            include_hidden: hidden,
            limit,
        };
        search_tree(
            t,
            query,
            &opts,
            &list,
            &AtomicBool::new(false),
            &mut |batch| {
                names.extend(
                    batch
                        .into_iter()
                        .map(|e| e.path.strip_prefix(t).unwrap().display().to_string()),
                );
            },
        );
        names.sort();
        names
    }

    #[test]
    fn finds_matches_at_any_depth() {
        let t = fixture();
        assert_eq!(
            run(t.path(), "notes", false, 100),
            ["a/deep/notes-old.txt", "a/notes.txt", "notes.md"]
        );
    }

    #[test]
    fn hidden_folders_are_only_searched_on_request() {
        let t = fixture();
        assert!(
            !run(t.path(), "notes", false, 100)
                .iter()
                .any(|p| p.starts_with(".hid"))
        );
        assert!(
            run(t.path(), "notes", true, 100)
                .iter()
                .any(|p| p == ".hid/notes.txt")
        );
    }

    #[test]
    fn folders_match_too_and_the_limit_is_respected() {
        let t = fixture();
        assert!(run(t.path(), "deep", false, 100).contains(&"a/deep".to_string()));
        assert_eq!(run(t.path(), "notes", false, 2).len(), 2);
    }

    #[test]
    fn cancelling_stops_the_walk() {
        let t = fixture();
        let cancel = AtomicBool::new(true);
        let opts = SearchOptions {
            include_hidden: false,
            limit: 100,
        };
        let mut hits = 0;
        search_tree(t.path(), "notes", &opts, &list, &cancel, &mut |b| {
            hits += b.len()
        });
        assert_eq!(hits, 0);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_loop_does_not_hang() {
        let t = fixture();
        std::os::unix::fs::symlink(t.path(), t.path().join("a/loop")).unwrap();
        assert!(run(t.path(), "notes", false, 1000).len() < 100);
    }
}
