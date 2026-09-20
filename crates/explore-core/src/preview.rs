//! Peeking inside files for the preview pane.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

pub struct TextPreview {
    pub text: String,
    /// The file was longer than what is shown.
    pub truncated: bool,
}

/// The start of a text file, or `None` if it isn't text (binary data, or not UTF-8).
pub fn text_preview(path: &Path, max_bytes: usize) -> io::Result<Option<TextPreview>> {
    let mut buf = Vec::new();
    File::open(path)?
        .take(max_bytes as u64 + 1)
        .read_to_end(&mut buf)?;
    let truncated = buf.len() > max_bytes;
    buf.truncate(max_bytes);
    if buf.contains(&0) {
        return Ok(None);
    }
    let text = match String::from_utf8(buf) {
        Ok(text) => text,
        // A cut in the middle of a multi-byte character is fine; anything else is binary.
        Err(e) if truncated && e.utf8_error().valid_up_to() + 4 > e.as_bytes().len() => {
            let good = e.utf8_error().valid_up_to();
            String::from_utf8_lossy(&e.as_bytes()[..good]).into_owned()
        }
        Err(_) => return Ok(None),
    };
    Ok(Some(TextPreview { text, truncated }))
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn preview(bytes: &[u8], max: usize) -> Option<TextPreview> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        fs::write(&path, bytes).unwrap();
        text_preview(&path, max).unwrap()
    }

    #[test]
    fn short_text_is_returned_whole() {
        let p = preview("héllo\nworld".as_bytes(), 100).unwrap();
        assert_eq!((p.text.as_str(), p.truncated), ("héllo\nworld", false));
    }

    #[test]
    fn long_text_is_cut_and_flagged() {
        let p = preview(&[b'a'; 50], 10).unwrap();
        assert_eq!((p.text.len(), p.truncated), (10, true));
    }

    #[test]
    fn a_cut_inside_a_multibyte_character_is_not_binary() {
        // "é" is two bytes; cutting after the first must not reject the file.
        let p = preview("aaaaé".as_bytes(), 5).unwrap();
        assert_eq!(p.text, "aaaa");
        assert!(p.truncated);
    }

    #[test]
    fn binary_and_non_utf8_files_have_no_text_preview() {
        assert!(preview(&[0x89, b'P', b'N', b'G', 0, 1, 2], 100).is_none());
        assert!(preview(&[0xff, 0xfe, b'a', b'b'], 100).is_none());
    }

    #[test]
    fn a_missing_file_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(text_preview(&dir.path().join("nope"), 10).is_err());
    }
}
