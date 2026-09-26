//! Finding files by name: the matching rule, and a cancellable walk over a folder tree.

use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::entry::FileEntry;
use crate::preview::text_preview;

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

/// How much of a file a content search reads before giving up on it: bounds the cost of one
/// huge log file, while comfortably covering real source/text files. The same trade-off the
/// preview pane already makes (`preview::text_preview`) — a search inside the truncated part
/// still finds a match; one further in is missed, not a crash or a hang.
const CONTENT_SEARCH_MAX_BYTES: usize = 1024 * 1024;

/// Breadth-first search below `root` for files whose *contents* contain `query`
/// (case-insensitive plain text — no `*`/`?` wildcards; most things people search file
/// contents for are prose or code, not glob-shaped names). Binary files, packages and
/// symlinks are skipped; the rest is exactly [`search_tree`]'s shape: same folder walk, same
/// batching, same cancellation, same limit.
pub fn search_tree_contents(
    root: &Path,
    query: &str,
    opts: &SearchOptions,
    list: &dyn Fn(&Path) -> io::Result<Vec<FileEntry>>,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(Vec<FileEntry>),
) -> usize {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return 0;
    }
    let mut found = 0;
    let mut queue = VecDeque::from([root.to_path_buf()]);
    while let Some(dir) = queue.pop_front() {
        if cancel.load(Ordering::Relaxed) || found >= opts.limit {
            break;
        }
        let Ok(entries) = list(&dir) else { continue };
        let mut batch = Vec::new();
        for entry in entries {
            if cancel.load(Ordering::Relaxed) || found + batch.len() >= opts.limit {
                break;
            }
            if entry.hidden && !opts.include_hidden {
                continue;
            }
            if entry.is_folder() {
                if !entry.is_symlink {
                    queue.push_back(entry.path.clone());
                }
                continue;
            }
            if entry.is_symlink || entry.is_package {
                continue; // not a plain file's own bytes
            }
            let Ok(Some(preview)) = text_preview(&entry.path, CONTENT_SEARCH_MAX_BYTES) else {
                continue; // unreadable, binary, or not valid UTF-8
            };
            if preview.text.to_lowercase().contains(&q) {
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

    fn content_fixture() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        for d in ["a", "a/deep", ".hid"] {
            fs::create_dir_all(t.path().join(d)).unwrap();
        }
        fs::write(t.path().join("a/one.txt"), "the quick brown fox").unwrap();
        fs::write(t.path().join("a/deep/two.txt"), "jumps over").unwrap();
        fs::write(t.path().join("three.txt"), "nothing here").unwrap();
        fs::write(t.path().join(".hid/hidden.txt"), "the lazy dog").unwrap();
        fs::write(t.path().join("a/binary.dat"), [0x00, b'f', b'o', b'x']).unwrap();
        t
    }

    fn run_contents(t: &Path, query: &str, hidden: bool, limit: usize) -> Vec<String> {
        let mut names = Vec::new();
        let opts = SearchOptions {
            include_hidden: hidden,
            limit,
        };
        search_tree_contents(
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
    fn finds_files_by_content_at_any_depth_case_insensitively() {
        let t = content_fixture();
        assert_eq!(
            run_contents(t.path(), "FOX", false, 100),
            ["a/one.txt"],
            "the binary file happens to contain the same bytes, but isn't text"
        );
        assert_eq!(
            run_contents(t.path(), "jumps", false, 100),
            ["a/deep/two.txt"]
        );
        assert!(run_contents(t.path(), "nowhere", false, 100).is_empty());
    }

    #[test]
    fn binary_files_are_never_matched() {
        let t = content_fixture();
        assert!(!run_contents(t.path(), "fox", false, 100).contains(&"a/binary.dat".into()));
    }

    #[test]
    fn an_empty_query_matches_nothing_unlike_name_search() {
        // Every file "contains" the empty string; that would mean reading the whole tree for
        // no reason the moment the field is cleared.
        let t = content_fixture();
        assert!(run_contents(t.path(), "", false, 100).is_empty());
        assert!(run_contents(t.path(), "   ", false, 100).is_empty());
    }

    #[test]
    fn hidden_folders_are_only_content_searched_on_request() {
        let t = content_fixture();
        assert!(!run_contents(t.path(), "lazy", false, 100).contains(&".hid/hidden.txt".into()));
        assert!(run_contents(t.path(), "lazy", true, 100).contains(&".hid/hidden.txt".into()));
    }

    #[test]
    fn content_search_respects_the_limit_and_can_be_cancelled() {
        let t = content_fixture();
        assert_eq!(run_contents(t.path(), "t", true, 1).len(), 1);

        let cancel = AtomicBool::new(true);
        let opts = SearchOptions {
            include_hidden: true,
            limit: 100,
        };
        let mut hits = 0;
        search_tree_contents(t.path(), "t", &opts, &list, &cancel, &mut |b| {
            hits += b.len()
        });
        assert_eq!(hits, 0);
    }

    #[test]
    fn a_match_past_the_byte_cap_is_missed_not_a_crash() {
        let t = tempfile::tempdir().unwrap();
        let mut content = "x".repeat(CONTENT_SEARCH_MAX_BYTES);
        content.push_str("needle");
        fs::write(t.path().join("big.txt"), &content).unwrap();
        assert!(
            run_contents(t.path(), "needle", false, 100).is_empty(),
            "past the cap: a bounded read, not a hang on a huge file"
        );
        assert_eq!(run_contents(t.path(), "xxxxx", false, 100), ["big.txt"]);
    }
}
