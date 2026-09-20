//! Files on the system clipboard, in the form Finder and other apps understand.

use std::path::PathBuf;

use explore_platform::{PlatformError, Result};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{
    NSPasteboard, NSPasteboardItem, NSPasteboardTypeFileURL, NSPasteboardTypeString,
    NSPasteboardWriting,
};
use objc2_foundation::{NSArray, NSString, NSURL};

pub(crate) fn general() -> Retained<NSPasteboard> {
    NSPasteboard::generalPasteboard()
}

/// Replace the pasteboard contents with `paths` (none = just clear it).
///
/// Each file is one item holding its file URL, plus its name as plain text. The text
/// matters: egui only reports ⌘V when the clipboard holds text, so a files-only
/// clipboard would make paste invisible to us. Finder does the same.
pub(crate) fn set_files(pb: &NSPasteboard, paths: &[PathBuf]) -> Result<()> {
    pb.clearContents();
    if paths.is_empty() {
        return Ok(());
    }
    let items: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = paths
        .iter()
        .map(|path| {
            let item = NSPasteboardItem::new();
            let url = NSURL::fileURLWithPath_isDirectory(
                &NSString::from_str(&path.to_string_lossy()),
                path.is_dir(),
            );
            if let Some(url_string) = url.absoluteString() {
                // SAFETY: the type constants are AppKit statics, valid for the process lifetime.
                item.setString_forType(&url_string, unsafe { NSPasteboardTypeFileURL });
            }
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            item.setString_forType(&NSString::from_str(&name), unsafe {
                NSPasteboardTypeString
            });
            ProtocolObject::from_retained(item)
        })
        .collect();
    if pb.writeObjects(&NSArray::from_retained_slice(&items)) {
        Ok(())
    } else {
        Err(PlatformError::Clipboard("could not write files".into()))
    }
}

/// The plain text on the pasteboard, if any.
pub(crate) fn text(pb: &NSPasteboard) -> Option<String> {
    // SAFETY: the type constant is an AppKit static, valid for the process lifetime.
    let s = pb.stringForType(unsafe { NSPasteboardTypeString })?;
    Some(s.to_string())
}

/// The file paths on the pasteboard, in order.
pub(crate) fn files(pb: &NSPasteboard) -> Vec<PathBuf> {
    let Some(items) = pb.pasteboardItems() else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            // SAFETY: as above.
            let url_string = item.stringForType(unsafe { NSPasteboardTypeFileURL })?;
            let url = NSURL::URLWithString(&url_string)?;
            Some(PathBuf::from(url.path()?.to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A private pasteboard, so tests never touch the user's clipboard.
    fn scratch() -> Retained<NSPasteboard> {
        NSPasteboard::pasteboardWithUniqueName()
    }

    #[test]
    fn files_round_trip_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a file.txt"); // a space exercises URL escaping
        let b = dir.path().join("folder");
        std::fs::write(&a, "").unwrap();
        std::fs::create_dir(&b).unwrap();

        let pb = scratch();
        set_files(&pb, &[a.clone(), b.clone()]).unwrap();
        assert_eq!(files(&pb), [a, b]);
    }

    #[test]
    fn a_text_string_is_present_so_egui_sees_paste() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("note.txt");
        std::fs::write(&a, "").unwrap();
        let pb = scratch();
        set_files(&pb, &[a]).unwrap();
        let text = pb.stringForType(unsafe { NSPasteboardTypeString });
        assert_eq!(text.map(|t| t.to_string()), Some("note.txt".to_string()));
    }

    #[test]
    fn text_is_read_back_and_absent_when_the_clipboard_is_empty() {
        let pb = scratch();
        pb.clearContents();
        assert_eq!(text(&pb), None);
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("hello.txt");
        std::fs::write(&a, "").unwrap();
        set_files(&pb, &[a]).unwrap();
        assert_eq!(
            text(&pb).as_deref(),
            Some("hello.txt"),
            "copied files carry their name as text"
        );
    }

    #[test]
    fn empty_set_clears_and_plain_text_has_no_files() {
        let pb = scratch();
        pb.clearContents();
        assert!(files(&pb).is_empty());
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("x");
        std::fs::write(&a, "").unwrap();
        set_files(&pb, &[a]).unwrap();
        set_files(&pb, &[]).unwrap();
        assert!(files(&pb).is_empty());
    }
}
