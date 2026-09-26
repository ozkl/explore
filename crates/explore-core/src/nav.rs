//! Navigation state: history, breadcrumbs and path helpers.

use std::path::{Path, PathBuf};

/// Back/forward history, like a browser's.
#[derive(Debug, Clone, Default)]
pub struct History {
    entries: Vec<PathBuf>,
    index: usize,
}

impl History {
    pub fn new(start: PathBuf) -> Self {
        Self {
            entries: vec![start],
            index: 0,
        }
    }

    pub fn current(&self) -> &Path {
        &self.entries[self.index]
    }

    /// Visit a new location, discarding any forward history. Re-visiting the
    /// current location is not recorded twice.
    pub fn push(&mut self, path: PathBuf) {
        if self.current() == path {
            return;
        }
        self.entries.truncate(self.index + 1);
        self.entries.push(path);
        self.index += 1;
    }

    pub fn peek_back(&self) -> Option<&Path> {
        self.index.checked_sub(1).map(|i| self.entries[i].as_path())
    }

    pub fn peek_forward(&self) -> Option<&Path> {
        self.entries.get(self.index + 1).map(PathBuf::as_path)
    }

    /// Step back, returning the new current location.
    pub fn back(&mut self) -> Option<&Path> {
        self.peek_back()?;
        self.index -= 1;
        Some(self.current())
    }

    pub fn forward(&mut self) -> Option<&Path> {
        self.peek_forward()?;
        self.index += 1;
        Some(self.current())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Crumb {
    pub name: String,
    pub path: PathBuf,
}

/// The chain from the filesystem root down to `path`, one crumb per component.
pub fn breadcrumbs(path: &Path) -> Vec<Crumb> {
    let mut crumbs: Vec<Crumb> = path
        .ancestors()
        .map(|p| Crumb {
            name: p.file_name().map_or_else(
                || p.display().to_string(),
                |n| n.to_string_lossy().into_owned(),
            ),
            path: p.to_path_buf(),
        })
        .collect();
    crumbs.reverse();
    crumbs
}

/// Expand a leading `~` to `home`; other input is returned as typed.
pub fn expand_tilde(input: &str, home: &Path) -> PathBuf {
    let input = input.trim();
    if input == "~" {
        home.to_path_buf()
    } else if let Some(rest) = input
        .strip_prefix("~/")
        .or_else(|| input.strip_prefix("~\\"))
    {
        home.join(rest)
    } else {
        PathBuf::from(input)
    }
}

/// Human-friendly file size: `0 B`, `512 B`, `1.5 KB`, `12 MB`, `3.2 GB`.
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 || value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn history_back_forward() {
        let mut h = History::new(p("/a"));
        h.push(p("/b"));
        h.push(p("/c"));
        assert_eq!(h.back(), Some(Path::new("/b")));
        assert_eq!(h.back(), Some(Path::new("/a")));
        assert_eq!(h.back(), None);
        assert_eq!(h.forward(), Some(Path::new("/b")));
        assert_eq!(h.peek_forward(), Some(Path::new("/c")));
    }

    #[test]
    fn pushing_drops_forward_history_and_ignores_duplicates() {
        let mut h = History::new(p("/a"));
        h.push(p("/b"));
        h.push(p("/b"));
        h.back();
        h.push(p("/x"));
        assert_eq!(h.peek_forward(), None);
        assert_eq!(h.peek_back(), Some(Path::new("/a")));
    }

    #[test]
    fn breadcrumbs_from_root() {
        let names: Vec<_> = breadcrumbs(Path::new("/Users/alp/git"))
            .into_iter()
            .map(|c| (c.name, c.path))
            .collect();
        assert_eq!(
            names,
            [
                ("/".into(), p("/")),
                ("Users".into(), p("/Users")),
                ("alp".into(), p("/Users/alp")),
                ("git".into(), p("/Users/alp/git")),
            ]
        );
    }

    #[test]
    fn tilde_expansion() {
        let home = Path::new("/Users/alp");
        assert_eq!(expand_tilde("~", home), home);
        assert_eq!(expand_tilde(" ~/src ", home), p("/Users/alp/src"));
        assert_eq!(
            expand_tilde("~\\src", home),
            p("/Users/alp/src"),
            "typed with a Windows-style backslash"
        );
        assert_eq!(expand_tilde("/tmp", home), p("/tmp"));
        assert_eq!(expand_tilde("~bob", home), p("~bob"));
    }

    #[test]
    fn sizes() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1023), "1023 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(150 * 1024 * 1024), "150 MB");
        assert_eq!(
            format_size(3 * 1024 * 1024 * 1024 + 300 * 1024 * 1024),
            "3.3 GB"
        );
    }
}
