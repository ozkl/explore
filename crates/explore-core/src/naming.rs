//! Validating names typed for rename / new items.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameError {
    Empty,
    InvalidChar(char),
    Reserved,
    TooLong,
    Exists,
}

impl fmt::Display for NameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "A name can't be empty."),
            Self::InvalidChar(c) => write!(f, "A name can't contain \"{c}\"."),
            Self::Reserved => write!(f, "\".\" and \"..\" aren't valid names."),
            Self::TooLong => write!(f, "That name is too long."),
            Self::Exists => write!(f, "An item with that name already exists here."),
        }
    }
}

impl std::error::Error for NameError {}

/// Check `new` as a name in a folder holding `siblings`. `current` is the item's own
/// present name when renaming: keeping it or changing only its case is allowed.
pub fn validate_name<'a>(
    new: &str,
    current: Option<&str>,
    mut siblings: impl Iterator<Item = &'a str>,
) -> Result<(), NameError> {
    if new.trim().is_empty() {
        return Err(NameError::Empty);
    }
    if let Some(c) = new.chars().find(|c| matches!(c, '/' | ':' | '\0')) {
        return Err(NameError::InvalidChar(c));
    }
    if new == "." || new == ".." {
        return Err(NameError::Reserved);
    }
    if new.len() > 255 {
        return Err(NameError::TooLong);
    }
    let lower = new.to_lowercase();
    let is_self = |name: &str| current.is_some_and(|c| c.to_lowercase() == name.to_lowercase());
    if siblings.any(|s| s.to_lowercase() == lower && !is_self(s)) {
        return Err(NameError::Exists);
    }
    Ok(())
}

/// The part of `name` before its extension, for pre-selecting in the rename box.
/// Folders and dotfiles have no extension to protect, so they select entirely.
pub fn stem_len(name: &str, is_dir: bool) -> usize {
    if is_dir {
        return name.chars().count();
    }
    match name.rfind('.') {
        Some(0) | None => name.chars().count(),
        Some(i) => name[..i].chars().count(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIBLINGS: [&str; 3] = ["a.txt", "Notes", "b"];

    fn check(new: &str, current: Option<&str>) -> Result<(), NameError> {
        validate_name(new, current, SIBLINGS.into_iter())
    }

    #[test]
    fn rejects_bad_names() {
        assert_eq!(check("  ", None), Err(NameError::Empty));
        assert_eq!(check("a/b", None), Err(NameError::InvalidChar('/')));
        assert_eq!(check("a:b", None), Err(NameError::InvalidChar(':')));
        assert_eq!(check("..", None), Err(NameError::Reserved));
        assert_eq!(check(&"x".repeat(256), None), Err(NameError::TooLong));
    }

    #[test]
    fn detects_clashes_case_insensitively() {
        assert_eq!(check("A.TXT", None), Err(NameError::Exists));
        assert_eq!(check("fresh", None), Ok(()));
    }

    #[test]
    fn renaming_to_itself_or_changing_case_is_fine() {
        assert_eq!(check("a.txt", Some("a.txt")), Ok(()));
        assert_eq!(check("NOTES", Some("Notes")), Ok(()));
        assert_eq!(check("b", Some("a.txt")), Err(NameError::Exists));
    }

    #[test]
    fn stem_selection() {
        assert_eq!(stem_len("report.final.pdf", false), 12);
        assert_eq!(stem_len("archive.tar.gz", false), 11);
        assert_eq!(stem_len(".gitignore", false), 10);
        assert_eq!(stem_len("Makefile", false), 8);
        assert_eq!(stem_len("v1.2", true), 4);
    }
}
