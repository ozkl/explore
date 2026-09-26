//! Files on the system clipboard, in the form Explorer understands.
//!
//! Unlike X11/Wayland, Windows lets one clipboard-open session hold several formats at
//! once, so — exactly like the macOS pasteboard-item approach — a files copy sets both
//! `CF_HDROP` (so Explorer can paste the actual files) and `CF_UNICODETEXT` (the file
//! names, so egui sees the clipboard as holding text and turns Ctrl+V into
//! `Event::Paste`; see the macOS clipboard module for why that matters).

use std::path::PathBuf;

use clipboard_win::{
    Clipboard, formats::FileList, get_clipboard, get_clipboard_string, options, raw,
};
use explore_platform::{PlatformError, Result};

fn fail(e: impl std::fmt::Display) -> PlatformError {
    PlatformError::Clipboard(e.to_string())
}

pub(crate) fn set_files(paths: &[PathBuf]) -> Result<()> {
    let _clip = Clipboard::new_attempts(10).map_err(fail)?;
    raw::empty().map_err(fail)?;
    if paths.is_empty() {
        return Ok(());
    }
    let names = paths
        .iter()
        .filter_map(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("\r\n");
    raw::set_string_with(&names, options::NoClear).map_err(fail)?;
    let path_strings = paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    raw::set_file_list_with(&path_strings, options::NoClear).map_err(fail)?;
    Ok(())
}

pub(crate) fn files() -> Vec<PathBuf> {
    get_clipboard::<Vec<PathBuf>, _>(FileList).unwrap_or_default()
}

pub(crate) fn text() -> Option<String> {
    get_clipboard_string().ok()
}

/// `GetClipboardSequenceNumber`: increments on every write to the clipboard by any
/// process, the exact analog of macOS's `NSPasteboard.changeCount`.
pub(crate) fn change_count() -> i64 {
    raw::seq_num().map_or(0, |n| n.get() as i64)
}
