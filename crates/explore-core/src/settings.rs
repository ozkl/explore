//! What the app remembers between runs.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::listing::SortSpec;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewMode {
    #[default]
    Details,
    Icons,
}

/// Every field has a default, so a settings file from an older or newer version (or a
/// hand-edited one) still loads, keeping whatever it can.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub show_hidden: bool,
    pub sort: SortSpec,
    pub view: ViewMode,
    pub preview_pane: bool,
    pub sidebar_width: f32,
    /// Window size in points.
    pub window_size: Option<[f32; 2]>,
    /// Folders open in each tab when the app last ran.
    pub tabs: Vec<PathBuf>,
    pub active_tab: usize,
    /// The sidebar's favorites, in the order they're shown. `None` means the user has never
    /// changed them, so the platform's own favorites are used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub favorites: Option<Vec<PathBuf>>,
    /// Older versions kept pinned folders and their order in these two keys. They are still
    /// read, so an old settings file keeps its favorites, but are never written back.
    #[serde(skip_serializing)]
    pub pinned: Vec<PathBuf>,
    #[serde(skip_serializing)]
    pub favorite_order: Vec<PathBuf>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            show_hidden: false,
            sort: SortSpec::default(),
            view: ViewMode::default(),
            preview_pane: false,
            sidebar_width: 220.0,
            window_size: None,
            tabs: Vec::new(),
            active_tab: 0,
            favorites: None,
            pinned: Vec::new(),
            favorite_order: Vec::new(),
        }
    }
}

impl Settings {
    /// Read `path`. A missing or unreadable file gives the defaults: settings must never
    /// stop the app from starting.
    pub fn load(path: &Path) -> Self {
        fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Write `path` atomically (a crash mid-write can't leave half a file).
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let partial = path.with_extension("json.partial");
        let json = serde_json::to_string_pretty(self).map_err(io::Error::other)?;
        fs::write(&partial, json)?;
        fs::rename(&partial, path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listing::SortKey;

    #[test]
    fn round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/settings.json");
        let saved = Settings {
            show_hidden: true,
            sort: SortSpec {
                key: SortKey::Size,
                ascending: false,
            },
            view: ViewMode::Icons,
            preview_pane: true,
            window_size: Some([900.0, 600.0]),
            tabs: vec!["/a".into(), "/b".into()],
            active_tab: 1,
            favorites: Some(vec!["/p".into(), "/h".into()]),
            ..Settings::default()
        };
        saved.save(&path).unwrap();
        assert_eq!(Settings::load(&path), saved);
        assert!(!path.with_extension("json.partial").exists());
    }

    #[test]
    fn favorites_are_one_key_and_the_old_keys_are_read_but_never_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.json");
        // A file from before `favorites` existed.
        fs::write(
            &path,
            r#"{"pinned": ["/p"], "favorite_order": ["/p", "/h"]}"#,
        )
        .unwrap();
        let old = Settings::load(&path);
        assert_eq!(old.pinned, [PathBuf::from("/p")]);
        assert_eq!(
            old.favorite_order,
            [PathBuf::from("/p"), PathBuf::from("/h")]
        );
        assert_eq!(old.favorites, None);

        // Saving writes only the new key, and leaves it out entirely when never customised.
        old.save(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("pinned") && !text.contains("favorite_order"),
            "{text}"
        );
        assert!(
            !text.contains("favorites"),
            "an unset list isn't written: {text}"
        );

        let custom = Settings {
            favorites: Some(vec!["/a".into(), "/b".into()]),
            ..Settings::default()
        };
        custom.save(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"favorites\""), "{text}");
        assert_eq!(Settings::load(&path).favorites, custom.favorites);
    }

    #[test]
    fn a_missing_or_corrupt_file_gives_defaults() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            Settings::load(&dir.path().join("nope.json")),
            Settings::default()
        );
        let bad = dir.path().join("bad.json");
        fs::write(&bad, "{ this is not json").unwrap();
        assert_eq!(Settings::load(&bad), Settings::default());
    }

    #[test]
    fn unknown_and_missing_fields_are_tolerated() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.json");
        fs::write(&path, r#"{"show_hidden": true, "from_the_future": 42}"#).unwrap();
        let s = Settings::load(&path);
        assert!(s.show_hidden);
        assert_eq!(s.sidebar_width, 220.0, "missing fields keep their defaults");
    }
}
