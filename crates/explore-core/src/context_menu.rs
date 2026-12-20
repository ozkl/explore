//! User-defined "Extra" entries for the right-click menu.
//!
//! They come from `context-menu.json`, next to `settings.json`:
//!
//! ```json
//! {
//!   "extensions": {
//!     "png": [{ "name": "Edit in Pixelmator", "command": "open", "args": ["-a", "Pixelmator Pro", "{path}"] }],
//!     "md":  [{ "name": "Open in Zed", "command": "zed", "args": ["{path}"] }]
//!   },
//!   "folder": [{ "name": "Zip folder", "command": "zip",
//!                 "args": ["-r", "{parent}/{name}.zip", "{path}"] }],
//!   "folderBackground": [{ "name": "Open in VS Code", "command": "code", "args": ["{path}"] }]
//! }
//! ```
//!
//! Extension keys ignore case and a leading dot. `"*"` matches every file (folders have their
//! own list); its entries come after the ones for the file's own extension. `"folder"` is
//! offered when you right-click a folder itself; `"folderBackground"` when you right-click empty
//! space inside one (the folder being viewed) — separate lists, since not everything that makes
//! sense one way makes sense the other (a "Zip folder" entry belongs outside the folder, next to
//! it, not inside it looking at itself). List an entry in both if it applies either way.
//!
//! `{path}`, `{parent}`, `{name}` and `{baseName}` are filled in both in `args` and in the
//! menu's own `name` label: `{path}` is the item's full path, `{parent}` its containing folder,
//! `{name}` its own bare name (with any extension), `{baseName}` that name without its
//! extension — so a zip, say, can be written next to the folder and named after it
//! (`{parent}/{name}.zip`), and later extracted into a same-named folder beside it
//! (`-d {baseName}`) rather than landing inside it. Nothing is added for you: an entry whose
//! `args` mention none of them still runs (without them) but is reported when the file is read.
//!
//! A hand-edited file must never take the menu down with it: a bad entry is skipped and
//! reported, and the rest still work.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::Value;

const PATH_PLACEHOLDER: &str = "{path}";
const PARENT_PLACEHOLDER: &str = "{parent}";
const NAME_PLACEHOLDER: &str = "{name}";
const BASE_NAME_PLACEHOLDER: &str = "{baseName}";
/// The extension key that stands for every file.
const WILDCARD: &str = "*";

/// `{path}`, `{parent}`, `{name}` and `{baseName}` for `path`, ready to substitute into an
/// entry's `args` or its `name` label alike. Shared with `settings::TerminalConfig`, which
/// wants the exact same vocabulary for the same reason (`{path}` is the folder to open in).
pub(crate) struct Placeholders {
    path: String,
    parent: String,
    name: String,
    base_name: String,
}

impl Placeholders {
    pub(crate) fn for_path(path: &Path) -> Self {
        let path_str = path.to_string_lossy().into_owned();
        let parent = path.parent().unwrap_or(path).to_string_lossy().into_owned();
        let name = path
            .file_name()
            .map_or_else(|| path_str.clone(), |n| n.to_string_lossy().into_owned());
        let base_name = path
            .file_stem()
            .map_or_else(|| name.clone(), |s| s.to_string_lossy().into_owned());
        Self {
            path: path_str,
            parent,
            name,
            base_name,
        }
    }

    pub(crate) fn substitute(&self, text: &str) -> String {
        text.replace(PATH_PLACEHOLDER, &self.path)
            .replace(PARENT_PLACEHOLDER, &self.parent)
            .replace(NAME_PLACEHOLDER, &self.name)
            .replace(BASE_NAME_PLACEHOLDER, &self.base_name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtraItem {
    /// What the menu shows. May itself use `{path}`/`{parent}`/`{name}`/`{baseName}`.
    pub name: String,
    /// A program name (looked up on the user's login-shell PATH) or a path.
    pub command: String,
    pub args: Vec<String>,
}

impl ExtraItem {
    /// The arguments to run this item on `path`: `args` with `{path}`, `{parent}`, `{name}`
    /// and `{baseName}` filled in. Only what the entry spells out is passed.
    pub fn expand_args(&self, path: &Path) -> Vec<String> {
        let placeholders = Placeholders::for_path(path);
        self.args
            .iter()
            .map(|a| placeholders.substitute(a))
            .collect()
    }

    /// The menu label for `path`, with the same placeholders filled in as [`expand_args`](Self::expand_args).
    pub fn display_name(&self, path: &Path) -> String {
        Placeholders::for_path(path).substitute(&self.name)
    }

    /// Whether any argument mentions `{path}`, `{parent}`, `{name}` or `{baseName}`.
    pub(crate) fn references_item(&self) -> bool {
        self.args.iter().any(|a| {
            a.contains(PATH_PLACEHOLDER)
                || a.contains(PARENT_PLACEHOLDER)
                || a.contains(NAME_PLACEHOLDER)
                || a.contains(BASE_NAME_PLACEHOLDER)
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContextMenu {
    /// Keyed by lower-case extension without the dot. Each list already ends with the `"*"`
    /// entries, so a lookup is a single slice.
    extensions: HashMap<String, Vec<ExtraItem>>,
    /// The `"*"` entries: for every file, and all there is for one with no configured extension.
    any_file: Vec<ExtraItem>,
    /// Right-click on a folder itself.
    folder: Vec<ExtraItem>,
    /// Right-click on empty space inside a folder (the folder being viewed).
    folder_background: Vec<ExtraItem>,
}

impl ContextMenu {
    /// Read the JSON in `text`. Returns what could be understood plus a description of
    /// everything that was skipped or looks like a mistake.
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
                    if key == WILDCARD {
                        menu.any_file.extend(list);
                    } else if !list.is_empty() {
                        menu.extensions.entry(key).or_default().extend(list);
                    }
                }
                // The wildcard entries follow the specific ones for every extension.
                for list in menu.extensions.values_mut() {
                    list.extend(menu.any_file.iter().cloned());
                }
            }
            Some(_) => problems.push("\"extensions\" must be an object".into()),
        }
        if let Some(folder) = root.get("folder") {
            menu.folder = items_of(folder, "folder", &mut problems);
        }
        if let Some(background) = root.get("folderBackground") {
            menu.folder_background = items_of(background, "folderBackground", &mut problems);
        }
        (menu, problems)
    }

    /// The entries for one item: a folder's, or a file's: those for its extension followed by
    /// the `"*"` ones.
    pub fn items_for(&self, path: &Path, is_folder: bool) -> &[ExtraItem] {
        if is_folder {
            return &self.folder;
        }
        path.extension()
            .and_then(|e| self.extensions.get(&e.to_string_lossy().to_lowercase()))
            .map_or(self.any_file.as_slice(), Vec::as_slice)
    }

    /// The entries for right-clicking empty space inside a folder (the folder being viewed).
    pub fn folder_background_items(&self) -> &[ExtraItem] {
        &self.folder_background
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
            Ok(item) => {
                // Kept (it may be deliberate), but this is nearly always a forgotten `{path}`.
                if !item.references_item() {
                    problems.push(format!(
                        "\"{place}\" entry {} (\"{}\"): no {PATH_PLACEHOLDER}, {PARENT_PLACEHOLDER} or {NAME_PLACEHOLDER} in \"args\", so the item isn't passed to the command",
                        i + 1,
                        item.name
                    ));
                }
                items.push(item);
            }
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
            r#"{"extensions": {".PNG": [{"name": "Edit", "command": "open", "args": ["{path}"]}],
                              "md": [{"name": "Zed", "command": "zed", "args": ["-n", "{path}"]}]},
                "folder": [{"name": "Code", "command": "code", "args": ["{path}"]}]}"#,
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            menu.items_for(Path::new("/a/Photo.Png"), false),
            [item("Edit", "open", &["{path}"])]
        );
        assert_eq!(
            menu.items_for(Path::new("/a/notes.md"), false),
            [item("Zed", "zed", &["-n", "{path}"])]
        );
        assert!(menu.items_for(Path::new("/a/x.txt"), false).is_empty());
        assert!(menu.items_for(Path::new("/a/README"), false).is_empty());
    }

    #[test]
    fn folders_use_the_folder_list_whatever_their_name_looks_like() {
        let (menu, _) = ContextMenu::parse(
            r#"{"extensions": {"png": [{"name": "Edit", "command": "open", "args": ["{path}"]}]},
                "folder": [{"name": "Code", "command": "code", "args": ["{path}"]}]}"#,
        );
        assert_eq!(
            menu.items_for(Path::new("/a/pics.png"), true),
            [item("Code", "code", &["{path}"])],
            "a folder called pics.png is still a folder"
        );
        assert!(
            menu.items_for(Path::new("/a/plain.txt"), false).is_empty(),
            "a file never gets the folder entries"
        );
    }

    #[test]
    fn folder_background_entries_are_separate_from_folder_entries() {
        let (menu, problems) = ContextMenu::parse(
            r#"{"folder": [{"name": "Zip folder", "command": "zip", "args": ["{path}"]}],
                "folderBackground": [{"name": "Open in VS Code", "command": "code", "args": ["{path}"]}]}"#,
        );
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(
            menu.folder_background_items(),
            [item("Open in VS Code", "code", &["{path}"])],
            "folderBackground entries don't include the folder-only ones"
        );
        assert_eq!(
            menu.items_for(Path::new("/a/d"), true),
            [item("Zip folder", "zip", &["{path}"])],
            "and folder entries don't include the folderBackground-only ones"
        );
    }

    #[test]
    fn folder_background_is_empty_when_nothing_is_configured_for_it() {
        let (menu, _) = ContextMenu::parse(
            r#"{"folder": [{"name": "Zip folder", "command": "zip", "args": ["{path}"]}]}"#,
        );
        assert!(
            menu.folder_background_items().is_empty(),
            "a \"folder\" entry alone isn't offered inside the folder too"
        );
    }

    #[test]
    fn a_star_entry_applies_to_every_file_after_the_ones_for_its_own_extension() {
        let (menu, problems) = ContextMenu::parse(
            r#"{"extensions": {"*": [{"name": "Zed", "command": "zed", "args": ["{path}"]}],
                              "png": [{"name": "Edit", "command": "open", "args": ["{path}"]}]},
                "folder": [{"name": "Code", "command": "code", "args": ["{path}"]}]}"#,
        );
        assert!(problems.is_empty(), "{problems:?}");
        let zed = item("Zed", "zed", &["{path}"]);
        assert_eq!(
            menu.items_for(Path::new("/a/x.png"), false),
            [item("Edit", "open", &["{path}"]), zed.clone()],
            "the specific entry first"
        );
        assert_eq!(
            menu.items_for(Path::new("/a/x.txt"), false),
            std::slice::from_ref(&zed)
        );
        assert_eq!(
            menu.items_for(Path::new("/a/Makefile"), false),
            std::slice::from_ref(&zed)
        );
        assert_eq!(
            menu.items_for(Path::new("/a/.gitignore"), false),
            std::slice::from_ref(&zed)
        );
        assert_eq!(
            menu.items_for(Path::new("/a/pics"), true),
            [item("Code", "code", &["{path}"])],
            "a folder only gets the folder entries, never the file ones"
        );
    }

    #[test]
    fn star_entries_can_be_written_in_several_places_and_still_count_once_each() {
        // ".*" normalises to the same key as "*"; a file with a listed extension must not
        // get the wildcard entries twice.
        let (menu, _) = ContextMenu::parse(
            r#"{"extensions": {"*": [{"name": "A", "command": "a", "args": ["{path}"]}],
                              ".*": [{"name": "B", "command": "b", "args": ["{path}"]}],
                              "txt": [{"name": "T", "command": "t", "args": ["{path}"]}]}}"#,
        );
        let names = |p: &str| -> Vec<String> {
            menu.items_for(Path::new(p), false)
                .iter()
                .map(|i| i.name.clone())
                .collect()
        };
        assert_eq!(names("x.txt"), ["T", "A", "B"]);
        assert_eq!(names("x.rs"), ["A", "B"]);
    }

    #[test]
    fn a_star_with_bad_entries_is_reported_like_any_other_key() {
        let (menu, problems) =
            ContextMenu::parse(r#"{"extensions": {"*": [{"command": "no-name"}]}}"#);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("extensions.*"), "{problems:?}");
        assert!(menu.items_for(Path::new("x.txt"), false).is_empty());
    }

    #[test]
    fn the_path_goes_only_where_the_placeholder_is() {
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
            item("x", "diff", &["{path}", "{path}.bak"]).expand_args(p),
            ["/tmp/my file.txt", "/tmp/my file.txt.bak"],
            "every occurrence is replaced"
        );
        // Nothing is added for you.
        assert_eq!(item("x", "zed", &["-n"]).expand_args(p), ["-n"]);
        assert!(item("x", "zed", &[]).expand_args(p).is_empty());
    }

    #[test]
    fn parent_expands_to_the_containing_folder() {
        let p = Path::new("/tmp/stuff/my file.txt");
        assert_eq!(
            item("zip", "zip", &["-r", "{parent}/backup.zip", "{path}"]).expand_args(p),
            ["-r", "/tmp/stuff/backup.zip", "/tmp/stuff/my file.txt"]
        );
        // A path with no parent (the root) falls back to itself rather than panicking.
        assert_eq!(
            item("x", "y", &["{parent}"]).expand_args(Path::new("/")),
            ["/"]
        );
    }

    #[test]
    fn name_expands_to_the_items_own_bare_name() {
        let p = Path::new("/tmp/stuff/MyProject");
        assert_eq!(
            item("zip", "zip", &["-r", "{parent}/{name}.zip", "{path}"]).expand_args(p),
            ["-r", "/tmp/stuff/MyProject.zip", "/tmp/stuff/MyProject"]
        );
        // A path with no name component (the root) falls back to itself.
        assert_eq!(
            item("x", "y", &["{name}"]).expand_args(Path::new("/")),
            ["/"]
        );
    }

    #[test]
    fn base_name_expands_to_the_name_without_its_extension() {
        let p = Path::new("/tmp/stuff/archive.zip");
        assert_eq!(
            item("unzip", "unzip", &["{path}", "-d", "{baseName}"]).expand_args(p),
            ["/tmp/stuff/archive.zip", "-d", "archive"]
        );
        // No extension: falls back to the bare name, same as {name}.
        assert_eq!(
            item("x", "y", &["{baseName}"]).expand_args(Path::new("/tmp/MyProject")),
            ["MyProject"]
        );
        // A path with no name component (the root) falls back to itself.
        assert_eq!(
            item("x", "y", &["{baseName}"]).expand_args(Path::new("/")),
            ["/"]
        );
    }

    #[test]
    fn the_menu_label_is_substituted_the_same_way_as_args() {
        let p = Path::new("/tmp/stuff/archive.zip");
        assert_eq!(
            item("Unzip to {baseName}", "unzip", &["{path}"]).display_name(p),
            "Unzip to archive"
        );
        assert_eq!(
            item("Fixed label", "x", &["{path}"]).display_name(p),
            "Fixed label"
        );
    }

    #[test]
    fn an_entry_using_only_parent_is_not_reported_as_forgetting_the_item() {
        let (_, problems) = ContextMenu::parse(
            r#"{"folder": [{"name": "List siblings", "command": "ls", "args": ["{parent}"]}]}"#,
        );
        assert!(problems.is_empty(), "{problems:?}");
    }

    #[test]
    fn an_entry_that_never_uses_the_path_is_kept_but_reported() {
        let (menu, problems) = ContextMenu::parse(
            r#"{"folder": [{"name": "Code", "command": "code"},
                            {"name": "Zed", "command": "zed", "args": ["-n"]},
                            {"name": "Fine", "command": "f", "args": ["{path}"]}]}"#,
        );
        assert_eq!(
            menu.items_for(Path::new("/d"), true).len(),
            3,
            "still listed"
        );
        assert_eq!(problems.len(), 2, "{problems:#?}");
        assert!(problems[0].contains("entry 1") && problems[0].contains("\"Code\""));
        assert!(problems[0].contains("{path}"), "{}", problems[0]);
        assert!(problems[1].contains("entry 2"), "{}", problems[1]);
    }

    #[test]
    fn the_warning_for_a_forgotten_path_reaches_the_status_bar_text() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("context-menu.json");
        fs::write(
            &path,
            r#"{"extensions": {"*": [{"name": "Open in Zed", "command": "zed"}]}}"#,
        )
        .unwrap();
        let (file, warning) = ContextMenuFile::load(path);
        let warning = warning.expect("a missing {path} is reported");
        assert!(
            warning.starts_with("context-menu.json: ") && warning.contains("Open in Zed"),
            "{warning}"
        );
        assert_eq!(
            file.menu().items_for(Path::new("x.txt"), false).len(),
            1,
            "the entry still works, it just gets no file"
        );
    }

    #[test]
    fn bad_entries_are_skipped_and_reported_and_good_ones_survive() {
        let (menu, problems) = ContextMenu::parse(
            r#"{"extensions": {"txt": [{"name": "Ok", "command": "x", "args": ["{path}"]},
                                       {"command": "no-name"},
                                       {"name": "no command"},
                                       {"name": "bad args", "command": "y", "args": [1]}],
                              "": [],
                              "md": "not a list"},
                "folder": {"oops": true}}"#,
        );
        assert_eq!(
            menu.items_for(Path::new("a.txt"), false),
            [item("Ok", "x", &["{path}"])]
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
            r#"{"extensions": {"txt": [{"name": "A", "command": "a", "args": ["{path}"]}]}}"#,
        )
        .unwrap();
        assert_eq!(file.refresh(), None);
        assert_eq!(file.menu().items_for(Path::new("x.txt"), false).len(), 1);

        // A different length, so the change is seen even within the clock's resolution.
        fs::write(
            &path,
            r#"{"extensions": {"txt": [{"name": "A", "command": "a", "args": ["{path}"]}, {"name": "B", "command": "b", "args": ["{path}"]}]}}"#,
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
            r#"{"folder": [{"name": "a"}, {"name": "b"}, {"name": "c"}]}"#,
        )
        .unwrap();
        let (_, warning) = ContextMenuFile::load(path);
        let warning = warning.unwrap();
        assert!(warning.contains("(and 2 more problems)"), "{warning}");
    }
}
