//! What the app remembers between runs.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::context_menu::Placeholders;
use crate::listing::SortSpec;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewMode {
    #[default]
    Details,
    Icons,
}

/// A custom command for "Open terminal here", overriding the platform's own default
/// (Terminal.app, Windows Terminal, or an auto-detected Linux one). Set from the Settings
/// window's "Terminal" page, or by hand in `settings.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalConfig {
    /// A program name (looked up on the login shell's `PATH`) or a path — same convention as
    /// `context_menu::ExtraItem::command`.
    pub command: String,
    /// Arguments for `command`, using the same `{path}`/`{parent}`/`{name}`/`{baseName}`
    /// placeholders as `context-menu.json`'s entries: `{path}` is the folder to open a
    /// terminal in (there's no separate selected item here, so `{parent}`/`{name}`/
    /// `{baseName}` are that folder's own parent/name/name-without-extension). Passed to
    /// `command` exactly as given — nothing is added for you, the same as
    /// `context_menu::ExtraItem::args`. Most CLI-driven terminals (Alacritty, kitty, ...) need
    /// `["--working-directory", "{path}"]` to actually open there; write that out rather than
    /// relying on a default, since a missing `{path}` fails silently (or opens somewhere
    /// unexpected) rather than with an error.
    #[serde(default)]
    pub args: Vec<String>,
}

impl TerminalConfig {
    /// `args` with the placeholders filled in for `dir`, exactly as written — no entries
    /// added or assumed.
    pub fn argv(&self, dir: &Path) -> Vec<String> {
        let placeholders = Placeholders::for_path(dir);
        self.args
            .iter()
            .map(|a| placeholders.substitute(a))
            .collect()
    }

    /// What's wrong or suspicious about this command, worded for the user.
    pub fn issues(&self) -> Vec<String> {
        let mut issues = Vec::new();
        if self.command.trim().is_empty() {
            issues.push("Add a command, or choose the system's terminal.".to_owned());
        }
        if !self.args.iter().any(|a| a.contains("{path}")) {
            issues.push(
                "No argument uses {path}, so the terminal isn't told which folder to open in."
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

    /// What would run to open a terminal in `dir`, as you would type it in a shell.
    pub fn command_line(&self, dir: &Path) -> String {
        crate::context_menu_edit::command_line(&self.command, &self.argv(dir))
    }
}

/// A terminal the Settings window can fill in for you.
pub struct TerminalPreset {
    pub title: &'static str,
    pub config: TerminalConfig,
}

/// Commands for some common terminals.
///
/// On a Mac, Alacritty, kitty and WezTerm are started by the full path of the program inside
/// the app: an app in /Applications isn't on the `PATH`, and `open -a` can't open them in a
/// given folder. Ghostty and iTerm are the other way round: they have no command that starts
/// them in a folder (Ghostty's own help says to use `open`), but both declare that they open
/// folders, so `open -a` with the folder works, in the running app rather than a second copy.
pub fn terminal_presets() -> Vec<TerminalPreset> {
    let mac = cfg!(target_os = "macos");
    let preset = |title, command: &str, args: &[&str]| TerminalPreset {
        title,
        config: TerminalConfig {
            command: command.to_owned(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
        },
    };
    // The program for a terminal that takes its folder as a flag: inside the app on a Mac.
    let program = |app: &str, name: &str| match mac {
        true => format!("/Applications/{app}.app/Contents/MacOS/{name}"),
        false => name.to_owned(),
    };
    let mut list = vec![
        preset(
            "Alacritty",
            &program("Alacritty", "alacritty"),
            &["--working-directory", "{path}"],
        ),
        match mac {
            true => preset("Ghostty", "open", &["-a", "Ghostty", "{path}"]),
            false => preset("Ghostty", "ghostty", &["--working-directory={path}"]),
        },
    ];
    if mac {
        list.push(preset("iTerm", "open", &["-a", "iTerm", "{path}"]));
    }
    list.push(preset(
        "kitty",
        &program("kitty", "kitty"),
        &["--directory", "{path}"],
    ));
    list.push(preset(
        "WezTerm",
        &program("WezTerm", "wezterm"),
        &["start", "--cwd", "{path}"],
    ));
    list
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
    /// A custom "Open terminal here" command. `None` uses the platform's own default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal: Option<TerminalConfig>,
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
            terminal: None,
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
                folders_first: false,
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
    fn terminal_round_trips_and_is_left_out_when_unset() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("s.json");
        Settings::default().save(&path).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("terminal"),
            "an unset terminal config isn't written: {text}"
        );

        let custom = Settings {
            terminal: Some(TerminalConfig {
                command: "kitty".into(),
                args: vec!["-d".into(), "{path}".into()],
            }),
            ..Settings::default()
        };
        custom.save(&path).unwrap();
        assert_eq!(Settings::load(&path).terminal, custom.terminal);
    }

    #[test]
    fn terminal_argv_with_no_args_configured_is_empty_not_defaulted() {
        // No implicit "--working-directory" injected: args are used exactly as written, the
        // same as context_menu::ExtraItem's args.
        let terminal = TerminalConfig {
            command: "kitty".into(),
            args: Vec::new(),
        };
        assert!(terminal.argv(Path::new("/tmp/stuff")).is_empty());
    }

    #[test]
    fn terminal_argv_fills_in_path_wherever_it_is_configured() {
        // Some terminals want a different flag, or {path} somewhere other than last.
        let terminal = TerminalConfig {
            command: "kitty".into(),
            args: vec!["-e".into(), "cd".into(), "{path}".into()],
        };
        assert_eq!(
            terminal.argv(Path::new("/tmp/stuff")),
            ["-e", "cd", "/tmp/stuff"]
        );
    }

    #[test]
    fn a_terminal_command_that_forgets_the_folder_is_flagged() {
        let mut terminal = TerminalConfig {
            command: " ".into(),
            args: vec!["-e".into(), String::new()],
        };
        let issues = terminal.issues();
        assert_eq!(issues.len(), 3, "{issues:#?}");
        assert!(issues[0].contains("command") && issues[1].contains("{path}"));
        assert!(issues[2].contains("Argument 2"));

        terminal.command = "kitty".into();
        terminal.args = vec!["--directory".into(), "{path}".into()];
        assert!(terminal.issues().is_empty());
        assert_eq!(
            terminal.command_line(Path::new("/tmp/My Project")),
            "kitty --directory '/tmp/My Project'"
        );
    }

    #[test]
    fn every_terminal_preset_is_a_complete_command() {
        for preset in terminal_presets() {
            assert!(
                preset.config.issues().is_empty(),
                "{}: {:?}",
                preset.title,
                preset.config.issues()
            );
        }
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
