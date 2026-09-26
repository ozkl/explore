//! Files on the system clipboard, via `arboard` (X11 directly, Wayland through
//! `wl-clipboard-rs`, whichever the session actually has).
//!
//! `arboard`'s own `file_list()` only ever serves the single `text/uri-list` clipboard
//! target, with no plain-text fallback — so another app can read the files, but *we*
//! wouldn't see the clipboard as holding text, and egui only turns Ctrl+V into
//! `Event::Paste` when it does (see the macOS clipboard module for the same rule). Explore's
//! own Cut/Copy/Paste of files is the feature that must never break, so the file list is
//! instead carried *as* the clipboard text, formatted the standard `text/uri-list` way
//! (`file://<percent-encoded path>`, CRLF-separated). That keeps our own round-trip and
//! plain-text interop (copying a URL from a browser, say) both fully working.
//!
//! Trade-off, to be upfront about: this does not (yet) interoperate with another app's
//! Cut/Copy/Paste of files (Nautilus, Dolphin, ...), since that needs the real
//! `text/uri-list` *target*, not clipboard text that merely looks like one. Doing that
//! without breaking our own paste needs serving multiple clipboard targets at once, which
//! `arboard`'s public API doesn't expose — a genuine follow-up, not attempted here.

use std::path::PathBuf;
use std::sync::atomic::{AtomicI64, Ordering};

use arboard::Clipboard;
use explore_platform::{PlatformError, Result};

/// Bumped on every write we make. There's no portable way to also notice a *foreign*
/// clipboard write on Linux (no `GetClipboardSequenceNumber` equivalent), so a cut can be
/// treated as still valid after another app quietly touches the clipboard too — harmless
/// in practice, since a paste always re-reads the clipboard's current content rather than
/// trusting what was cut, so an unrelated change just yields nothing to paste.
static CHANGE_COUNT: AtomicI64 = AtomicI64::new(0);

fn open() -> Option<Clipboard> {
    Clipboard::new().ok()
}

fn percent_encode(path: &str) -> String {
    path.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(byte) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn to_uri_list(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|p| format!("file://{}\r\n", percent_encode(&p.to_string_lossy())))
        .collect()
}

fn from_uri_list(text: &str) -> Vec<PathBuf> {
    text.lines()
        .filter_map(|line| line.strip_prefix("file://"))
        .map(|encoded| PathBuf::from(percent_decode(encoded)))
        .collect()
}

pub(crate) fn set_files(paths: &[PathBuf]) -> Result<()> {
    // Bumped up front: whether or not the write below actually succeeds, whatever a
    // caller recorded as "the clipboard's state when I cut these files" is no longer
    // current once this function has been called again.
    CHANGE_COUNT.fetch_add(1, Ordering::SeqCst);
    let mut clipboard = open().ok_or_else(|| {
        PlatformError::Clipboard("no clipboard available (no display server?)".into())
    })?;
    let result = if paths.is_empty() {
        clipboard.clear()
    } else {
        clipboard.set_text(to_uri_list(paths))
    };
    result.map_err(|e| PlatformError::Clipboard(e.to_string()))
}

pub(crate) fn files() -> Vec<PathBuf> {
    text().map(|t| from_uri_list(&t)).unwrap_or_default()
}

pub(crate) fn text() -> Option<String> {
    open()?.get_text().ok()
}

pub(crate) fn change_count() -> i64 {
    CHANGE_COUNT.load(Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_round_trip_handles_spaces_and_unicode() {
        let original = "a file's name / héllo.txt";
        assert_eq!(percent_decode(&percent_encode(original)), original);
        assert!(
            !percent_encode(original).contains(' '),
            "spaces are escaped"
        );
    }

    #[test]
    fn uri_list_round_trips_a_list_of_paths() {
        let paths = vec![PathBuf::from("/tmp/a file.txt"), PathBuf::from("/tmp/b")];
        let text = to_uri_list(&paths);
        assert!(text.ends_with("\r\n"));
        assert_eq!(from_uri_list(&text), paths);
    }

    #[test]
    fn text_that_is_not_a_uri_list_yields_no_files() {
        assert!(from_uri_list("just some plain text").is_empty());
    }

    #[test]
    fn change_count_advances_on_every_set() {
        // No live clipboard is required: `set_files` bumps the counter even if opening the
        // system clipboard fails (there is none in a headless test environment), since the
        // counter's job is only to distinguish "we wrote since you last checked".
        let before = change_count();
        let _ = set_files(&[PathBuf::from("/tmp/x")]);
        assert!(change_count() > before);
    }
}
