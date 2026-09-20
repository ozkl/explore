//! User-defined "Extra" entries for the right-click menu.
//!
//! They come from `context-menu.json`, next to `settings.json`:
//!
//! ```json
//! {
//!   "extensions": {
//!     "png": [{ "name": "Edit in Pixelmator", "command": "open", "args": ["-a", "Pixelmator Pro", "{path}"] }],
//!     "md":  [{ "name": "Open in Zed", "command": "zed" }]
//!   },
//!   "folders": [{ "name": "Open in VS Code", "command": "code", "args": ["{path}"] }]
//! }
//! ```
//!
//! Extension keys ignore case and a leading dot. In `args`, `{path}` becomes the item's full
//! path; when no argument mentions it, the path is appended as the last argument.
//!
//! A hand-edited file must never take the menu down with it: a bad entry is skipped and
//! reported, and the rest still work.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

const PATH_PLACEHOLDER: &str = "{path}";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtraItem {
    /// What the menu shows.
    pub name: String,
    /// A program name (looked up on the user's login-shell PATH) or a path.
    pub command: String,
    pub args: Vec<String>,
}

impl ExtraItem {
    /// The arguments to run this item on `path`.
    pub fn expand_args(&self, path: &Path) -> Vec<String> {
        let path = path.to_string_lossy();
        let mut used = false;
        let mut args: Vec<String> = self
            .args
            .iter()
            .map(|a| {
                used |= a.contains(PATH_PLACEHOLDER);
                a.replace(PATH_PLACEHOLDER, &path)
            })
            .collect();
        if !used {
            args.push(path.into_owned());
        }
        args
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextMenu {
    /// Keyed by lower-case extension without the dot.
    extensions: HashMap<String, Vec<ExtraItem>>,
    folders: Vec<ExtraItem>,
}

impl ContextMenu {
    /// Read the JSON in `text`. Returns what could be understood plus a description of
    /// everything that was skipped.
    pub fn parse(text: &str) -> (Self, Vec<String>) {
        let mut menu = Self::default();
        let mut problems = Vec::new();
        let root: Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => return (menu, vec![format!("not valid JSON ({e})")]),
        };
        let Some(root) = root.as_object() else {
            return (menu, vec!["expected a JSON object at the top".into()]);
        };

        match root.get("extensions") {
            None => {}
            Some(Value::Object(map)) => {
                for (ext, items) in map {
                    let key = ext.trim().trim_start_matches('.').to_lowercase();
                    if key.is_empty() {
                        problems.push("an empty extension name".into());
                        continue;
                    }
                    let list = items_of(items, &format!("extensions.{ext}"), &mut problems);
                    if !list.is_empty() {
                        menu.extensions.entry(key).or_default().extend(list);
                    }
                }
            }
            Some(_) => problems.push("\"extensions\" must be an object".into()),
        }
        if let Some(folders) = root.get("folders") {
            menu.folders = items_of(folders, "folders", &mut problems);
        }
        (menu, problems)
    }

    /// The entries for one item: a folder's, or those registered for a file's extension.
    pub fn items_for(&self, path: &Path, is_folder: bool) -> &[ExtraItem] {
        if is_folder {
            return &self.folders;
        }
        path.extension()
            .and_then(|e| self.extensions.get(&e.to_string_lossy().to_lowercase()))
            .map_or(&[], Vec::as_slice)
    }
}

/// The valid items of the JSON array `value`; each bad one adds a line to `problems`.
fn items_of(value: &Value, place: &str, problems: &mut Vec<String>) -> Vec<ExtraItem> {
    let Some(array) = value.as_array() else {
        problems.push(format!("\"{place}\" must be a list"));
        return Vec::new();
    };
    let mut items = Vec::new();
    for (i, raw) in array.iter().enumerate() {
        match item_of(raw) {
            Ok(item) => items.push(item),
            Err(why) => problems.push(format!("\"{place}\" entry {}: {why}", i + 1)),
        }
    }
    items
}

fn item_of(raw: &Value) -> Result<ExtraItem, &'static str> {
    let text = |key: &str| {
        raw.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let name = text("name").ok_or("needs a \"name\"")?;
    let command = text("command").ok_or("needs a \"command\"")?;
    let args = match raw.get("args") {
        None => Vec::new(),
        Some(Value::Array(list)) => list
            .iter()
            .map(|a| a.as_str().map(str::to_owned))
            .collect::<Option<_>>()
            .ok_or("\"args\" must be a list of strings")?,
        Some(_) => return Err("\"args\" must be a list of strings"),
    };
    Ok(ExtraItem {
        name: name.to_owned(),
        command: command.to_owned(),
        args,
    })
}

/// `context-menu.json` and the menu read from it. The file is re-read when it changes on
/// disk, so an edit shows up on the next right-click without restarting.
#[derive(Debug, Default)]
pub struct ContextMenuFile {
    path: Option<PathBuf>,
    /// Modified time and length when last read; `None` for a missing file.
    stamp: Option<(SystemTime, u64)>,
    menu: ContextMenu,
}

impl ContextMenuFile {
    /// A menu that isn't backed by a file (tests, embedding).
    pub fn in_memory(menu: ContextMenu) -> Self {
        Self {
            path: None,
            stamp: None,
            menu,
        }
    }

    /// Read `path`. A missing file is normal (no entries); the second value describes
    /// anything wrong with one that exists.
    pub fn load(path: PathBuf) -> (Self, Option<String>) {
        let mut file = Self {
            path: Some(path),
            stamp: None,
            menu: ContextMenu::default(),
        };
        let warning = file.reload();
        (file, warning)
    }

    pub fn menu(&self) -> &ContextMenu {
        &self.menu
    }

    /// Re-read the file if it changed since it was last read. Returns a warning when the
    /// new contents have problems.
    pub fn refresh(&mut self) -> Option<String> {
        let path = self.path.as_ref()?;
        if stamp_of(path) == self.stamp {
            return None;
        }
        self.reload()
    }

    fn reload(&mut self) -> Option<String> {
        let path = self.path.as_ref()?;
        self.stamp = stamp_of(path);
        let name = path.file_name()?.to_string_lossy().into_owned();
        let text = match fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                self.menu = ContextMenu::default();
                return None;
            }
            Err(e) => {
                self.menu = ContextMenu::default();
                return Some(format!("{name}: can't be read ({e})"));
            }
        };
        let (menu, problems) = ContextMenu::parse(&text);
        self.menu = menu;
        let first = problems.first()?;
        let more = match problems.len() {
            1 => String::new(),
            n => format!(" (and {} more problems)", n - 1),
        };
        Some(format!("{name}: {first}{more}"))
    }
}

fn stamp_of(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, command: &str, args: &[&str]) -> ExtraItem {
        ExtraItem {
            name: name.into(),
            command: command.into(),
            args: args.iter().map(|a| (*a).into()).collect(),
        }
    }

    #[test]
    fn entries_are_found_by_extension_ignoring_case_and_dots() {
        let (menu, problems) = ContextMenu::parse(
            r#"{"extensions": {".PNG": [{"name": "Edit", "command": "open"}],
                              "md": [{"name": "Zed", "command": "zed", "args": ["-n"]}]},
                "folders": [{"name": "Code", "command": "code"}]}"#,
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            menu.items_for(Path::new("/a/Photo.Png"), false),
            [item("Edit", "open", &[])]
        );
        assert_eq!(
            menu.items_for(Path::new("/a/notes.md"), false),
            [item("Zed", "zed", &["-n"])]
        );
        assert!(menu.items_for(Path::new("/a/x.txt"), false).is_empty());
        assert!(menu.items_for(Path::new("/a/README"), false).is_empty());
    }

    #[test]
    fn folders_use_the_folder_list_whatever_their_name_looks_like() {
        let (menu, _) = ContextMenu::parse(
            r#"{"extensions": {"png": [{"name": "Edit", "command": "open"}]},
                "folders": [{"name": "Code", "command": "code"}]}"#,
        );
        assert_eq!(
            menu.items_for(Path::new("/a/pics.png"), true),
            [item("Code", "code", &[])],
            "a folder called pics.png is still a folder"
        );
        assert!(
            menu.items_for(Path::new("/a/plain.txt"), false).is_empty(),
            "a file never gets the folder entries"
        );
    }

    #[test]
    fn the_path_goes_where_the_placeholder_is_or_at_the_end() {
        let p = Path::new("/tmp/my file.txt");
        assert_eq!(
            item("x", "open", &["-a", "Zed", "{path}"]).expand_args(p),
            ["-a", "Zed", "/tmp/my file.txt"]
        );
        assert_eq!(
            item("x", "cmd", &["--file={path}", "-v"]).expand_args(p),
            ["--file=/tmp/my file.txt", "-v"]
        );
        assert_eq!(
            item("x", "zed", &["-n"]).expand_args(p),
            ["-n", "/tmp/my file.txt"],
            "no placeholder: the path is appended"
        );
        assert_eq!(item("x", "zed", &[]).expand_args(p), ["/tmp/my file.txt"]);
    }

    #[test]
    fn bad_entries_are_skipped_and_reported_and_good_ones_survive() {
        let (menu, problems) = ContextMenu::parse(
            r#"{"extensions": {"txt": [{"name": "Ok", "command": "x"},
                                       {"command": "no-name"},
                                       {"name": "no command"},
                                       {"name": "bad args", "command": "y", "args": [1]}],
                              "": [],
                              "md": "not a list"},
                "folders": {"oops": true}}"#,
        );
        assert_eq!(
            menu.items_for(Path::new("a.txt"), false),
            [item("Ok", "x", &[])]
        );
        assert_eq!(problems.len(), 6, "{problems:#?}");
        assert!(problems.iter().any(|p| p.contains("entry 2")));
    }

    #[test]
    fn unreadable_json_gives_an_empty_menu_and_a_problem() {
        let (menu, problems) = ContextMenu::parse("{ nope");
        assert_eq!(menu, ContextMenu::default());
        assert_eq!(problems.len(), 1);
        let (menu, problems) = ContextMenu::parse("[1, 2]");
        assert_eq!(menu, ContextMenu::default());
        assert_eq!(problems.len(), 1);
        // Keys it doesn't know are ignored, not errors.
        let (_, problems) = ContextMenu::parse(r#"{"from_the_future": 1}"#);
        assert!(problems.is_empty());
    }

    #[test]
    fn the_file_is_reread_when_it_changes_and_a_missing_file_is_fine() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("context-menu.json");

        let (mut file, warning) = ContextMenuFile::load(path.clone());
        assert_eq!(warning, None, "no file is normal");
        assert!(file.menu().items_for(Path::new("a.txt"), false).is_empty());
        assert_eq!(file.refresh(), None);

        fs::write(
            &path,
            r#"{"extensions": {"txt": [{"name": "A", "command": "a"}]}}"#,
        )
        .unwrap();
        assert_eq!(file.refresh(), None);
        assert_eq!(file.menu().items_for(Path::new("x.txt"), false).len(), 1);

        // A different length, so the change is seen even within the clock's resolution.
        fs::write(
            &path,
            r#"{"extensions": {"txt": [{"name": "A", "command": "a"}, {"name": "B", "command": "b"}]}}"#,
        )
        .unwrap();
        file.refresh();
        assert_eq!(file.menu().items_for(Path::new("x.txt"), false).len(), 2);

        fs::write(&path, "{ broken").unwrap();
        let warning = file.refresh().expect("a broken file is reported once");
        assert!(warning.starts_with("context-menu.json: "), "{warning}");
        assert_eq!(file.refresh(), None, "and not again until it changes");
        assert!(file.menu().items_for(Path::new("x.txt"), false).is_empty());

        fs::remove_file(&path).unwrap();
        assert_eq!(file.refresh(), None);
        assert!(file.menu().items_for(Path::new("x.txt"), false).is_empty());
    }

    #[test]
    fn several_problems_are_summarised_in_one_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("context-menu.json");
        fs::write(
            &path,
            r#"{"folders": [{"name": "a"}, {"name": "b"}, {"name": "c"}]}"#,
        )
        .unwrap();
        let (_, warning) = ContextMenuFile::load(path);
        let warning = warning.unwrap();
        assert!(warning.contains("(and 2 more problems)"), "{warning}");
    }
}
