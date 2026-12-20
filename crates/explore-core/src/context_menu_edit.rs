//! Editing `context-menu.json` from the settings window: the file as a flat list of rows the
//! user can add to, change, reorder and save back.
//!
//! [`context_menu`](crate::context_menu) reads the file leniently, for the menu. This reads it
//! for editing, which has one extra duty: **what it doesn't understand must survive a save**.
//! Top-level keys it doesn't know, unknown keys inside an entry, and entries it can't show
//! (say, `args` that aren't strings) are all kept and written back as they were. Where saving
//! really can't keep something (a file that isn't JSON, a `"folder"` that isn't a list and now
//! has entries), the old file is first copied to `context-menu.json.bak`.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value};

use crate::context_menu::ExtraItem;

/// The extension key that stands for every file.
const WILDCARD: &str = "*";

/// The placeholders an entry may use, each with what it stands for.
pub const PLACEHOLDERS: [(&str, &str); 4] = [
    ("{path}", "the item's full path"),
    ("{parent}", "the folder that contains it"),
    ("{name}", "its name, with any extension"),
    ("{baseName}", "its name without the extension"),
];

/// What an entry is offered on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// Files with one of these extensions (lower case, no dot). Empty while the user hasn't
    /// typed one yet.
    Extensions(Vec<String>),
    /// Every file, whatever its extension (`"*"` in the file).
    AnyFile,
    /// A folder that is right-clicked.
    Folder,
    /// Empty space inside the folder being viewed.
    FolderBackground,
}

/// The sections the editor lists entries under, in the order shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Group {
    Extensions,
    AnyFile,
    Folder,
    FolderBackground,
}

impl Group {
    pub const ALL: [Group; 4] = [
        Group::Extensions,
        Group::AnyFile,
        Group::Folder,
        Group::FolderBackground,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Group::Extensions => "Files by extension",
            Group::AnyFile => "Every file",
            Group::Folder => "Folders",
            Group::FolderBackground => "Inside a folder (empty space)",
        }
    }
}

impl Target {
    pub fn group(&self) -> Group {
        match self {
            Target::Extensions(_) => Group::Extensions,
            Target::AnyFile => Group::AnyFile,
            Target::Folder => Group::Folder,
            Target::FolderBackground => Group::FolderBackground,
        }
    }

    /// A few words for the list: "png, jpg", "every file", ...
    pub fn summary(&self) -> String {
        match self {
            Target::Extensions(exts) if exts.is_empty() => "no extension yet".into(),
            Target::Extensions(exts) => format_extensions(exts),
            Target::AnyFile => "every file".into(),
            Target::Folder => "folders".into(),
            Target::FolderBackground => "inside a folder".into(),
        }
    }
}

/// The extensions in what the user typed: separated by commas or spaces, any case, with or
/// without the dot. Duplicates are dropped.
pub fn parse_extensions(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in text.split(|c: char| c == ',' || c == ';' || c.is_whitespace()) {
        let ext = normalize_extension(part);
        if !ext.is_empty() && !out.contains(&ext) {
            out.push(ext);
        }
    }
    out
}

pub fn format_extensions(exts: &[String]) -> String {
    exts.join(", ")
}

/// The same normalisation the menu's parser applies to an extension key.
fn normalize_extension(key: &str) -> String {
    key.trim().trim_start_matches('.').to_lowercase()
}

/// One menu entry, as edited.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub target: Target,
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    /// Keys of the JSON entry this editor doesn't know. Written back untouched.
    extra: Map<String, Value>,
}

impl Entry {
    /// A blank entry. It starts with a `{path}` argument, which nearly every command needs.
    pub fn new(target: Target) -> Self {
        Self {
            target,
            name: String::new(),
            command: String::new(),
            args: vec!["{path}".into()],
            extra: Map::new(),
        }
    }

    fn item(&self) -> ExtraItem {
        ExtraItem {
            name: self.name.clone(),
            command: self.command.clone(),
            args: self.args.clone(),
        }
    }

    /// What's wrong or suspicious about this entry, worded for the user. None of it stops a
    /// save: an unfinished entry is kept in the file, it just isn't offered in the menu.
    pub fn issues(&self) -> Vec<String> {
        let mut issues = Vec::new();
        if self.name.trim().is_empty() {
            issues.push("Give it a name: it isn't shown in the menu without one.".to_owned());
        }
        if self.command.trim().is_empty() {
            issues.push("Add a command: it isn't shown in the menu without one.".to_owned());
        }
        if self.target == Target::Extensions(Vec::new()) {
            issues.push(
                "Type at least one extension (like png), or choose \"Every file\".".to_owned(),
            );
        }
        if !self.item().references_item() {
            issues.push(
                "No argument uses {path}, {parent}, {name} or {baseName}, so the command isn't \
                 told which item you clicked."
                    .to_owned(),
            );
        }
        for (i, arg) in self.args.iter().enumerate() {
            if arg.is_empty() {
                issues.push(format!(
                    "Argument {} is blank: it is passed as an empty argument. Remove it unless \
                     you mean that.",
                    i + 1
                ));
            }
        }
        issues
    }

    /// What this entry would show and run for a made-up item under `home`.
    pub fn preview(&self, home: &Path) -> Preview {
        let sample = match &self.target {
            Target::Extensions(exts) => home.join("Documents").join(format!(
                "example.{}",
                exts.first().map_or("txt", String::as_str)
            )),
            Target::AnyFile => home.join("Documents/notes.txt"),
            Target::Folder | Target::FolderBackground => home.join("Projects/My Project"),
        };
        let is_folder = matches!(self.target, Target::Folder | Target::FolderBackground);
        let item = self.item();
        Preview {
            label: item.display_name(&sample),
            command_line: command_line(&self.command, &item.expand_args(&sample)),
            // A command runs in the item's own folder: a folder itself, a file's parent.
            cwd: if is_folder {
                sample.clone()
            } else {
                sample.parent().unwrap_or(&sample).to_path_buf()
            },
            sample,
        }
    }

    fn to_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("name".into(), Value::String(self.name.clone()));
        map.insert("command".into(), Value::String(self.command.clone()));
        if !self.args.is_empty() {
            map.insert(
                "args".into(),
                Value::Array(self.args.iter().cloned().map(Value::String).collect()),
            );
        }
        for (key, value) in &self.extra {
            map.insert(key.clone(), value.clone());
        }
        Value::Object(map)
    }
}

/// See [`Entry::preview`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    /// The made-up item.
    pub sample: PathBuf,
    /// The menu label for it.
    pub label: String,
    /// The command and its arguments, quoted the way you'd type them in a shell.
    pub command_line: String,
    /// The folder the command runs in.
    pub cwd: PathBuf,
}

/// `command` and its arguments as you would type them in a shell, for display only.
pub fn command_line(command: &str, args: &[String]) -> String {
    let mut words = vec![shell_quote(command.trim())];
    words.extend(args.iter().map(|a| shell_quote(a)));
    words.join(" ")
}

/// `text` as one shell word, for display only.
fn shell_quote(text: &str) -> String {
    let plain = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || "-_./=:{}+,@%~".contains(c));
    if plain {
        text.to_owned()
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

/// An entry the editor can't show (it isn't an object, or a field has the wrong type). It is
/// listed, can be deleted, and is otherwise written back exactly as it was.
#[derive(Debug, Clone, PartialEq)]
pub struct Unreadable {
    pub target: Target,
    pub why: String,
    value: Value,
}

impl Unreadable {
    /// The entry as it is in the file, for showing.
    pub fn json(&self) -> String {
        serde_json::to_string_pretty(&self.value).unwrap_or_default()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Entry(Entry),
    Unreadable(Unreadable),
}

impl Row {
    pub fn target(&self) -> &Target {
        match self {
            Row::Entry(e) => &e.target,
            Row::Unreadable(u) => &u.target,
        }
    }

    fn to_value(&self) -> Value {
        match self {
            Row::Entry(e) => e.to_value(),
            Row::Unreadable(u) => u.value.clone(),
        }
    }
}

/// A ready-made entry to start from.
pub struct Template {
    pub title: &'static str,
    pub hint: &'static str,
    pub entry: Entry,
}

pub fn templates() -> Vec<Template> {
    let entry = |target, name: &str, command: &str, args: &[&str]| Entry {
        target,
        name: name.into(),
        command: command.into(),
        args: args.iter().map(|a| (*a).into()).collect(),
        extra: Map::new(),
    };
    let mut list = Vec::new();
    // `open -a` is macOS's way to open a file in a named app.
    if cfg!(target_os = "macos") {
        list.push(Template {
            title: "Open in an app",
            hint: "Opens the file in an app you name (change TextEdit to yours).",
            entry: entry(
                Target::AnyFile,
                "Open in TextEdit",
                "open",
                &["-a", "TextEdit", "{path}"],
            ),
        });
    }
    list.push(Template {
        title: "Unzip to a folder",
        hint: "Extracts a zip into a folder named after it, next to it.",
        entry: entry(
            Target::Extensions(vec!["zip".into()]),
            "Unzip to {baseName}",
            "unzip",
            &["{path}", "-d", "{baseName}"],
        ),
    });
    list.push(Template {
        title: "Zip folder",
        hint: "Makes a zip of the folder, next to it.",
        // "." and not {path}: the command runs inside the folder, and zip stores paths
        // relative to that, so the archive holds just the folder's contents.
        entry: entry(
            Target::Folder,
            "Zip folder",
            "zip",
            &["-r", "{parent}/{name}.zip", "."],
        ),
    });
    list.push(Template {
        title: "Open in VS Code",
        hint: "Opens the folder you are in with the `code` command.",
        entry: entry(
            Target::FolderBackground,
            "Open in VS Code",
            "code",
            &["{path}"],
        ),
    });
    list
}

/// `context-menu.json`, open for editing.
#[derive(Debug, Clone, Default)]
pub struct Document {
    /// Every entry, in file order. Rows of one group keep their order relative to each other,
    /// which is the order the menu shows them in.
    pub rows: Vec<Row>,
    /// Things about the file the user should know (parts that can't be edited, and what a
    /// save would do to them).
    pub notes: Vec<String>,
    /// The file's top-level object as read, so keys this editor doesn't know survive a save.
    root: Map<String, Value>,
    /// Extension keys whose value isn't a list: kept as they are.
    odd_extensions: Vec<(String, Value)>,
    /// The file held something that isn't a JSON object, so a save replaces all of it.
    unreadable: bool,
    /// The file's text when it was read; `None` if there was no file.
    loaded: Option<String>,
}

/// What [`Document::save`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    /// Where the previous file was copied to, when saving had to drop something from it.
    pub backup: Option<PathBuf>,
}

impl Document {
    /// Read `path`; a missing file is an empty document.
    pub fn load(path: &Path) -> io::Result<Self> {
        Ok(Self::parse(read(path)?.as_deref()))
    }

    /// `text` is the file's contents, or `None` when there is no file.
    pub fn parse(text: Option<&str>) -> Self {
        let mut doc = Self {
            loaded: text.map(str::to_owned),
            ..Self::default()
        };
        let Some(text) = text.filter(|t| !t.trim().is_empty()) else {
            return doc;
        };
        let replaced = "Saving here replaces it; the old file is kept as context-menu.json.bak.";
        doc.root = match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(root)) => root,
            Ok(_) => {
                doc.unreadable = true;
                doc.notes.push(format!(
                    "The file doesn't hold a JSON object, so it can't be edited. {replaced}"
                ));
                return doc;
            }
            Err(e) => {
                doc.unreadable = true;
                doc.notes.push(format!(
                    "The file isn't valid JSON ({e}), so it can't be edited. {replaced}"
                ));
                return doc;
            }
        };

        let mut rows = Vec::new();
        match doc.root.get("extensions") {
            None => {}
            Some(Value::Object(map)) => {
                for (key, value) in map {
                    let Some(list) = value.as_array() else {
                        doc.notes.push(format!(
                            "\"extensions\" → \"{key}\" isn't a list. It is left as it is."
                        ));
                        doc.odd_extensions.push((key.clone(), value.clone()));
                        continue;
                    };
                    let ext = normalize_extension(key);
                    let target = if ext == WILDCARD {
                        Target::AnyFile
                    } else if ext.is_empty() {
                        Target::Extensions(Vec::new())
                    } else {
                        Target::Extensions(vec![ext])
                    };
                    rows.extend(list.iter().map(|raw| row_of(raw, target.clone())));
                }
            }
            Some(_) => doc.notes.push(
                "\"extensions\" isn't an object. It is left as it is unless you add an entry \
                 for files, which replaces it (the old file is then kept as \
                 context-menu.json.bak)."
                    .into(),
            ),
        }
        for (key, target) in [
            ("folder", Target::Folder),
            ("folderBackground", Target::FolderBackground),
        ] {
            match doc.root.get(key) {
                None => {}
                Some(Value::Array(list)) => {
                    rows.extend(list.iter().map(|raw| row_of(raw, target.clone())));
                }
                Some(_) => doc.notes.push(format!(
                    "\"{key}\" isn't a list. It is left as it is unless you add an entry there, \
                     which replaces it (the old file is then kept as context-menu.json.bak)."
                )),
            }
        }
        doc.rows = merge_extensions(rows);
        doc
    }

    /// Whether the file is no longer what was read (edited by hand, or saved from another
    /// window), so that saving would overwrite someone else's change.
    pub fn changed_on_disk(&self, path: &Path) -> bool {
        read(path).map_or(true, |now| now != self.loaded)
    }

    /// The file's new contents, and whether writing them loses something the old file held.
    pub fn to_json(&self) -> (String, bool) {
        let (root, dropped) = self.to_root();
        let mut text = serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_default();
        text.push('\n');
        (text, dropped)
    }

    fn to_root(&self) -> (Map<String, Value>, bool) {
        let mut root = self.root.clone();
        let mut dropped = self.unreadable;

        let lists = extension_lists(&self.rows);
        let was_object = matches!(root.get("extensions"), None | Some(Value::Object(_)));
        if lists.is_empty() && self.odd_extensions.is_empty() {
            if was_object {
                root.shift_remove("extensions");
            }
        } else if !lists.is_empty() || was_object {
            dropped |= !was_object;
            let mut object = Map::new();
            for (key, list) in lists {
                object.insert(key, Value::Array(list));
            }
            for (key, value) in &self.odd_extensions {
                if object.contains_key(key) {
                    dropped = true; // the user's entries for that key win
                } else {
                    object.insert(key.clone(), value.clone());
                }
            }
            root.insert("extensions".into(), Value::Object(object));
        }

        for (key, group) in [
            ("folder", Group::Folder),
            ("folderBackground", Group::FolderBackground),
        ] {
            let list: Vec<Value> = self
                .rows
                .iter()
                .filter(|r| r.target().group() == group)
                .map(Row::to_value)
                .collect();
            let was_list = matches!(root.get(key), None | Some(Value::Array(_)));
            if !list.is_empty() {
                dropped |= !was_list;
                root.insert(key.into(), Value::Array(list));
            } else if was_list {
                root.shift_remove(key);
            }
        }
        (root, dropped)
    }

    /// Write the document to `path`, atomically (a crash mid-write can't leave half a file).
    /// If that drops something the old file held, the old file is first copied beside it as
    /// `context-menu.json.bak`.
    pub fn save(&mut self, path: &Path) -> io::Result<Saved> {
        let (text, dropped) = self.to_json();
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let backup = if dropped && path.exists() {
            let backup = path.with_extension("json.bak");
            fs::copy(path, &backup)?;
            Some(backup)
        } else {
            None
        };
        let partial = path.with_extension("json.partial");
        fs::write(&partial, &text)?;
        fs::rename(&partial, path)?;

        // What's on disk is now exactly this document.
        let (root, _) = self.to_root();
        self.odd_extensions.retain(|(key, _)| {
            root.get("extensions")
                .and_then(|e| e.get(key))
                .is_some_and(|v| !v.is_array())
        });
        self.root = root;
        self.unreadable = false;
        self.notes.clear();
        self.loaded = Some(text);
        Ok(Saved { backup })
    }

    /// Indices into `rows` of the rows in `group`, in order.
    pub fn indices_in(&self, group: Group) -> Vec<usize> {
        (0..self.rows.len())
            .filter(|&i| self.rows[i].target().group() == group)
            .collect()
    }

    /// Add `entry` at the end; returns its index.
    pub fn add(&mut self, entry: Entry) -> usize {
        self.rows.push(Row::Entry(entry));
        self.rows.len() - 1
    }

    /// Copy row `index` to just below itself; returns the copy's index.
    pub fn duplicate(&mut self, index: usize) -> Option<usize> {
        let mut copy = self.rows.get(index)?.clone();
        if let Row::Entry(entry) = &mut copy
            && !entry.name.is_empty()
        {
            entry.name.push_str(" copy");
        }
        self.rows.insert(index + 1, copy);
        Some(index + 1)
    }

    /// Whether row `index` has a neighbour in its own group in direction `delta` (-1 up, 1 down).
    pub fn can_move(&self, index: usize, delta: isize) -> bool {
        self.neighbour(index, delta).is_some()
    }

    /// Swap row `index` with its neighbour in the same group; returns where it ended up.
    pub fn move_row(&mut self, index: usize, delta: isize) -> usize {
        match self.neighbour(index, delta) {
            Some(other) => {
                self.rows.swap(index, other);
                other
            }
            None => index,
        }
    }

    fn neighbour(&self, index: usize, delta: isize) -> Option<usize> {
        let group = self.rows.get(index)?.target().group();
        let same = self.indices_in(group);
        let at = same.iter().position(|&i| i == index)?;
        same.get(at.checked_add_signed(delta)?).copied()
    }
}

fn read(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// One entry of a list in the file, to be offered on `target`.
fn row_of(raw: &Value, target: Target) -> Row {
    let unreadable = |why: &str| {
        Row::Unreadable(Unreadable {
            target: target.clone(),
            why: why.to_owned(),
            value: raw.clone(),
        })
    };
    let Some(object) = raw.as_object() else {
        return unreadable("it isn't a JSON object");
    };
    // A missing name or command is just an unfinished entry: editable, and flagged.
    let text = |key: &str| match object.get(key) {
        None => Some(String::new()),
        Some(Value::String(s)) => Some(s.trim().to_owned()),
        Some(_) => None,
    };
    let Some(name) = text("name") else {
        return unreadable("its \"name\" isn't text");
    };
    let Some(command) = text("command") else {
        return unreadable("its \"command\" isn't text");
    };
    let args = match object.get("args") {
        None => Some(Vec::new()),
        Some(Value::Array(list)) => list
            .iter()
            .map(|a| a.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>(),
        Some(_) => None,
    };
    let Some(args) = args else {
        return unreadable("its \"args\" isn't a list of text");
    };
    let mut extra = object.clone();
    for known in ["name", "command", "args"] {
        extra.shift_remove(known);
    }
    Row::Entry(Entry {
        target,
        name,
        command,
        args,
        extra,
    })
}

/// The `"extensions"` object's lists: one per extension (and `"*"`), in order of first use.
fn extension_lists(rows: &[Row]) -> Vec<(String, Vec<Value>)> {
    let mut lists: Vec<(String, Vec<Value>)> = Vec::new();
    let mut push = |key: &str, value: Value| match lists.iter_mut().find(|(k, _)| k == key) {
        Some((_, list)) => list.push(value),
        None => lists.push((key.to_owned(), vec![value])),
    };
    for row in rows {
        match row.target() {
            Target::AnyFile => push(WILDCARD, row.to_value()),
            // An entry with no extension yet is parked under "", where it is kept (and not
            // offered) until it gets one.
            Target::Extensions(exts) if exts.is_empty() => push("", row.to_value()),
            Target::Extensions(exts) => {
                for ext in exts {
                    push(ext, row.to_value());
                }
            }
            Target::Folder | Target::FolderBackground => {}
        }
    }
    lists
}

/// Show an entry that the file repeats under several extensions as one row with all of them.
/// Only done when writing the merged rows back gives every extension the same list, in the
/// same order, as before.
fn merge_extensions(rows: Vec<Row>) -> Vec<Row> {
    let same_action = |a: &Entry, b: &Entry| {
        a.name == b.name && a.command == b.command && a.args == b.args && a.extra == b.extra
    };
    let mut merged: Vec<Row> = Vec::new();
    for row in &rows {
        if let Row::Entry(entry) = row
            && let Target::Extensions(exts) = &entry.target
            && let [ext] = exts.as_slice()
        {
            let twin = merged.iter_mut().find_map(|r| match r {
                Row::Entry(e) if same_action(e, entry) => match &mut e.target {
                    Target::Extensions(list) if !list.is_empty() && !list.contains(ext) => {
                        Some(list)
                    }
                    _ => None,
                },
                _ => None,
            });
            if let Some(list) = twin {
                list.push(ext.clone());
                continue;
            }
        }
        merged.push(row.clone());
    }
    let by_key = |rows: &[Row]| -> HashMap<String, Vec<Value>> {
        extension_lists(rows).into_iter().collect()
    };
    if by_key(&merged) == by_key(&rows) {
        merged
    } else {
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context_menu::ContextMenu;

    fn entries(doc: &Document) -> Vec<&Entry> {
        doc.rows
            .iter()
            .filter_map(|r| match r {
                Row::Entry(e) => Some(e),
                Row::Unreadable(_) => None,
            })
            .collect()
    }

    fn entry_mut(doc: &mut Document, index: usize) -> &mut Entry {
        match &mut doc.rows[index] {
            Row::Entry(e) => e,
            Row::Unreadable(_) => panic!("row {index} is unreadable"),
        }
    }

    const SAMPLE: &str = r#"{
  "extensions": {
    "png": [{ "name": "Edit in Pixelmator", "command": "open", "args": ["-a", "Pixelmator Pro", "{path}"] }],
    "*": [{ "name": "Zed", "command": "zed", "args": ["{path}"] }]
  },
  "folder": [{ "name": "Zip folder", "command": "zip", "args": ["-r", "{parent}/{name}.zip", "."] }],
  "folderBackground": [{ "name": "Open in VS Code", "command": "code", "args": ["{path}"] }]
}"#;

    #[test]
    fn a_file_is_read_into_rows_by_target() {
        let doc = Document::parse(Some(SAMPLE));
        assert!(doc.notes.is_empty(), "{:?}", doc.notes);
        let summary: Vec<(String, String)> = entries(&doc)
            .iter()
            .map(|e| (e.target.summary(), e.name.clone()))
            .collect();
        assert_eq!(
            summary,
            [
                ("png".to_owned(), "Edit in Pixelmator".to_owned()),
                ("every file".to_owned(), "Zed".to_owned()),
                ("folders".to_owned(), "Zip folder".to_owned()),
                ("inside a folder".to_owned(), "Open in VS Code".to_owned()),
            ]
        );
    }

    #[test]
    fn saving_an_untouched_document_means_the_same_menu() {
        let doc = Document::parse(Some(SAMPLE));
        let (text, dropped) = doc.to_json();
        assert!(!dropped);
        assert_eq!(ContextMenu::parse(&text), ContextMenu::parse(SAMPLE));
        // And reading it back gives the same rows.
        assert_eq!(Document::parse(Some(&text)).rows, doc.rows);
    }

    #[test]
    fn keys_the_editor_does_not_know_survive_a_save() {
        let text = r#"{
            "from_the_future": {"a": 1},
            "folder": [{"name": "Code", "command": "code", "args": ["{path}"], "icon": "code.png"}],
            "zzz": true
        }"#;
        let mut doc = Document::parse(Some(text));
        entry_mut(&mut doc, 0).name = "VS Code".into();
        let (out, dropped) = doc.to_json();
        assert!(!dropped);
        let value: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(value["from_the_future"]["a"], 1);
        assert_eq!(value["zzz"], true);
        assert_eq!(value["folder"][0]["name"], "VS Code");
        assert_eq!(
            value["folder"][0]["icon"], "code.png",
            "an unknown key inside an entry"
        );
        let keys: Vec<&String> = value.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            ["from_the_future", "folder", "zzz"],
            "top-level order kept"
        );
    }

    #[test]
    fn entries_the_menu_skips_are_kept_in_place() {
        let text = r#"{"folder": [
            {"name": "bad args", "command": "y", "args": [1]},
            "just a string",
            {"name": "Ok", "command": "x", "args": ["{path}"]},
            {"command": "no-name"}
        ]}"#;
        let mut doc = Document::parse(Some(text));
        assert!(matches!(&doc.rows[0], Row::Unreadable(u) if u.why.contains("args")));
        assert!(matches!(&doc.rows[1], Row::Unreadable(_)));
        // A missing name is just an unfinished entry: it can be edited.
        assert!(
            matches!(&doc.rows[3], Row::Entry(e) if e.name.is_empty() && e.command == "no-name")
        );

        entry_mut(&mut doc, 2).name = "Fine".into();
        let (out, dropped) = doc.to_json();
        assert!(!dropped);
        let value: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(
            value["folder"][0],
            serde_json::json!({"name": "bad args", "command": "y", "args": [1]})
        );
        assert_eq!(value["folder"][1], "just a string");
        assert_eq!(value["folder"][2]["name"], "Fine");
        assert_eq!(value["folder"][3]["command"], "no-name");
    }

    #[test]
    fn an_entry_repeated_under_several_extensions_is_one_row() {
        let text = r#"{"extensions": {
            "png": [{"name": "Edit", "command": "open", "args": ["{path}"]}],
            "JPG": [{"name": "Edit", "command": "open", "args": ["{path}"]},
                    {"name": "Other", "command": "o", "args": ["{path}"]}]
        }}"#;
        let doc = Document::parse(Some(text));
        assert_eq!(doc.rows.len(), 2);
        assert_eq!(
            entries(&doc)[0].target,
            Target::Extensions(vec!["png".into(), "jpg".into()])
        );
        let (out, _) = doc.to_json();
        assert_eq!(ContextMenu::parse(&out), ContextMenu::parse(text));
    }

    #[test]
    fn rows_are_not_merged_when_that_would_change_an_extensions_order() {
        let text = r#"{"extensions": {
            "png": [{"name": "A", "command": "a", "args": ["{path}"]},
                    {"name": "B", "command": "b", "args": ["{path}"]}],
            "jpg": [{"name": "B", "command": "b", "args": ["{path}"]},
                    {"name": "A", "command": "a", "args": ["{path}"]}]
        }}"#;
        let doc = Document::parse(Some(text));
        assert_eq!(doc.rows.len(), 4, "kept apart");
        let (out, _) = doc.to_json();
        let menu = ContextMenu::parse(&out).0;
        let names = |p: &str| -> Vec<String> {
            menu.items_for(Path::new(p), false)
                .iter()
                .map(|i| i.name.clone())
                .collect()
        };
        assert_eq!(names("x.png"), ["A", "B"]);
        assert_eq!(names("x.jpg"), ["B", "A"]);
    }

    #[test]
    fn an_entry_for_several_extensions_is_written_under_each() {
        let mut doc = Document::default();
        let mut entry = Entry::new(Target::Extensions(parse_extensions(".PNG, jpg  png")));
        entry.name = "Edit".into();
        entry.command = "open".into();
        doc.add(entry);
        let (out, dropped) = doc.to_json();
        assert!(!dropped);
        let (menu, problems) = ContextMenu::parse(&out);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(menu.items_for(Path::new("a.png"), false).len(), 1);
        assert_eq!(menu.items_for(Path::new("a.JPG"), false).len(), 1);
        assert!(menu.items_for(Path::new("a.txt"), false).is_empty());
    }

    #[test]
    fn an_unfinished_entry_is_kept_in_the_file_rather_than_lost() {
        let mut doc = Document::default();
        doc.add(Entry::new(Target::Extensions(Vec::new())));
        let (out, _) = doc.to_json();
        let again = Document::parse(Some(&out));
        assert_eq!(again.rows, doc.rows);
        assert!(ContextMenu::parse(&out).0 == ContextMenu::default());
    }

    #[test]
    fn emptied_groups_are_removed_from_the_file() {
        let mut doc = Document::parse(Some(SAMPLE));
        doc.rows.clear();
        let (out, dropped) = doc.to_json();
        assert!(!dropped);
        assert_eq!(out.trim(), "{}");
    }

    #[test]
    fn a_file_that_is_not_json_is_replaced_only_with_a_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("context-menu.json");
        fs::write(&path, "{ broken").unwrap();
        let mut doc = Document::load(&path).unwrap();
        assert!(doc.rows.is_empty());
        assert_eq!(doc.notes.len(), 1, "{:?}", doc.notes);

        doc.add(templates().pop().unwrap().entry);
        let saved = doc.save(&path).unwrap();
        let backup = saved.backup.expect("the old file is kept");
        assert_eq!(backup, dir.path().join("context-menu.json.bak"));
        assert_eq!(fs::read_to_string(backup).unwrap(), "{ broken");
        assert!(doc.notes.is_empty(), "the file is fine now");
        assert_eq!(
            ContextMenu::parse(&fs::read_to_string(&path).unwrap())
                .0
                .folder_background_items()
                .len(),
            1
        );
        // A second save has nothing left to lose.
        assert_eq!(doc.save(&path).unwrap().backup, None);
    }

    #[test]
    fn a_group_of_the_wrong_shape_is_left_alone_until_it_gets_an_entry() {
        let text = r#"{"folder": {"oops": true}, "extensions": {"md": "not a list"}}"#;
        let mut doc = Document::parse(Some(text));
        assert_eq!(doc.notes.len(), 2, "{:?}", doc.notes);
        let (out, dropped) = doc.to_json();
        assert!(!dropped);
        let value: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(value["folder"]["oops"], true);
        assert_eq!(value["extensions"]["md"], "not a list");

        doc.add(Entry::new(Target::Folder));
        let (out, dropped) = doc.to_json();
        assert!(dropped, "the odd \"folder\" had to go");
        let value: Value = serde_json::from_str(&out).unwrap();
        assert!(value["folder"].is_array());
        assert_eq!(value["extensions"]["md"], "not a list");
    }

    #[test]
    fn saving_is_atomic_and_creates_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested/context-menu.json");
        let mut doc = Document::load(&path).unwrap();
        assert!(!doc.changed_on_disk(&path), "no file then, no file now");
        doc.add(templates().pop().unwrap().entry);
        assert_eq!(doc.save(&path).unwrap(), Saved { backup: None });
        assert!(!path.with_extension("json.partial").exists());
        assert!(!path.with_extension("json.bak").exists());
        assert!(!doc.changed_on_disk(&path));

        fs::write(&path, "{}").unwrap();
        assert!(doc.changed_on_disk(&path), "someone else wrote it");
    }

    #[test]
    fn issues_name_what_is_missing() {
        let mut entry = Entry::new(Target::Extensions(Vec::new()));
        entry.args.clear();
        let issues = entry.issues();
        assert_eq!(issues.len(), 4, "{issues:#?}");
        assert!(issues[0].contains("name") && issues[1].contains("command"));
        assert!(issues[2].contains("extension") && issues[3].contains("{path}"));

        let fine = templates().pop().unwrap().entry;
        assert!(fine.issues().is_empty(), "{:?}", fine.issues());
        let mut blank_arg = fine.clone();
        blank_arg.args.push(String::new());
        assert!(blank_arg.issues()[0].contains("Argument 2"));
    }

    #[test]
    fn every_template_is_a_complete_entry() {
        for template in templates() {
            assert!(
                template.entry.issues().is_empty(),
                "{}: {:?}",
                template.title,
                template.entry.issues()
            );
        }
    }

    #[test]
    fn the_preview_fills_in_a_sample_item() {
        let unzip = templates()
            .into_iter()
            .find(|t| t.title == "Unzip to a folder")
            .unwrap()
            .entry;
        let preview = unzip.preview(Path::new("/Users/you"));
        assert_eq!(
            preview.sample,
            Path::new("/Users/you/Documents/example.zip")
        );
        assert_eq!(preview.label, "Unzip to example");
        assert_eq!(
            preview.command_line,
            "unzip /Users/you/Documents/example.zip -d example"
        );
        assert_eq!(preview.cwd, Path::new("/Users/you/Documents"));

        let mut folder = Entry::new(Target::Folder);
        folder.command = "code".into();
        let preview = folder.preview(Path::new("/Users/you"));
        assert_eq!(
            preview.command_line, "code '/Users/you/Projects/My Project'",
            "a path with a space is quoted"
        );
        assert_eq!(preview.cwd, preview.sample, "a folder's command runs in it");
    }

    #[test]
    fn extensions_are_read_from_loose_typing() {
        assert_eq!(
            parse_extensions(" .PNG, jpg;gif  png "),
            ["png", "jpg", "gif"]
        );
        assert!(parse_extensions(" , ").is_empty());
    }

    #[test]
    fn rows_move_and_duplicate_within_their_own_group() {
        let mut doc = Document::parse(Some(
            r#"{"folder": [{"name": "A", "command": "a"}, {"name": "B", "command": "b"}],
                "folderBackground": [{"name": "C", "command": "c"}]}"#,
        ));
        assert!(!doc.can_move(0, -1) && doc.can_move(0, 1));
        assert!(!doc.can_move(1, 1), "C is in another group");
        assert!(!doc.can_move(2, -1) && !doc.can_move(2, 1));
        assert_eq!(doc.move_row(0, 1), 1);
        let names: Vec<&str> = entries(&doc).iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["B", "A", "C"]);

        assert_eq!(doc.duplicate(1), Some(2));
        let names: Vec<&str> = entries(&doc).iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["B", "A", "A copy", "C"]);
        assert_eq!(doc.indices_in(Group::Folder), [0, 1, 2]);
    }
}
