//! Applications that can open a file, via freedesktop `.desktop` entries.
//!
//! There's no single portable "list every app for this file" command, so this is done by
//! hand: ask `xdg-mime`/`file` for the mimetype, then scan the standard application
//! directories for `.desktop` entries whose `MimeType=` list mentions it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use explore_platform::{AppInfo, PlatformError, Result};

/// The directories `.desktop` files live in, most specific (user) first — a name found
/// in an earlier directory shadows the same name later on, matching the XDG spec.
fn application_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(data_home) = dirs::data_dir() {
        dirs.push(data_home.join("applications"));
    }
    let data_dirs = std::env::var("XDG_DATA_DIRS")
        .unwrap_or_else(|_| "/usr/local/share:/usr/share".to_string());
    dirs.extend(std::env::split_paths(&data_dirs).map(|d| d.join("applications")));
    dirs
}

fn run(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

/// The MIME type of `path`, best-effort: `xdg-mime` first (it matches what `xdg-mime
/// query default` was told about), falling back to the `file` utility.
fn mime_type_of(path: &Path) -> Option<String> {
    run("xdg-mime", &["query", "filetype", &path.to_string_lossy()])
        .or_else(|| run("file", &["--brief", "--mime-type", &path.to_string_lossy()]))
}

fn default_desktop_id(mime_type: &str) -> Option<String> {
    run("xdg-mime", &["query", "default", mime_type])
}

/// A `.desktop` entry's `[Desktop Entry]` fields we care about.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DesktopEntry {
    name: String,
    exec: String,
    mime_types: Vec<String>,
    no_display: bool,
}

fn parse_desktop_entry(contents: &str) -> Option<DesktopEntry> {
    let mut in_main_group = false;
    let mut name = None;
    let mut exec = None;
    let mut mime_types = Vec::new();
    let mut no_display = false;
    for line in contents.lines() {
        let line = line.trim();
        if let Some(group) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            in_main_group = group == "Desktop Entry";
            continue;
        }
        if !in_main_group || line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "Name" if name.is_none() => name = Some(value.trim().to_string()),
            "Exec" => exec = Some(value.trim().to_string()),
            "MimeType" => {
                mime_types = value
                    .split(';')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect();
            }
            "NoDisplay" => no_display = value.trim().eq_ignore_ascii_case("true"),
            _ => {}
        }
    }
    Some(DesktopEntry {
        name: name?,
        exec: exec?,
        mime_types,
        no_display,
    })
}

/// Expand a `.desktop` `Exec=` line for opening a single file: substitutes the `%f`/`%F`/
/// `%u`/`%U` field codes with `path`, drops the rest (`%i`, `%c`, `%k`), and turns `%%`
/// into a literal `%`. Arguments may be single-quoted per the desktop-entry spec.
fn expand_exec(exec: &str, path: &Path) -> Vec<String> {
    let path_str = path.to_string_lossy();
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut chars = exec.chars().peekable();
    let mut had_content = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => in_quotes = !in_quotes,
            ' ' if !in_quotes => {
                if had_content {
                    args.push(std::mem::take(&mut current));
                    had_content = false;
                }
            }
            // %i, %c, %k, ... contribute nothing — unlike a plain character or a
            // substituted path, a dropped field code must not turn an otherwise-empty
            // token into a spurious empty argument.
            '%' => match chars.next() {
                Some('f') | Some('F') | Some('u') | Some('U') => {
                    current.push_str(&path_str);
                    had_content = true;
                }
                Some('%') => {
                    current.push('%');
                    had_content = true;
                }
                Some(_) => {}
                None => {
                    current.push('%');
                    had_content = true;
                }
            },
            c => {
                had_content = true;
                current.push(c);
            }
        }
    }
    if had_content {
        args.push(current);
    }
    args
}

pub(crate) fn open_with_apps(path: &Path) -> Vec<AppInfo> {
    let Some(mime_type) = mime_type_of(path) else {
        return Vec::new();
    };
    let default_id = default_desktop_id(&mime_type);

    let mut seen_ids = HashSet::new();
    let mut apps = Vec::new();
    for dir in application_dirs() {
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            let file_path = entry.path();
            if file_path.extension().and_then(|e| e.to_str()) != Some("desktop") {
                continue;
            }
            let Some(id) = file_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
            else {
                continue;
            };
            if !seen_ids.insert(id.clone()) {
                continue; // shadowed by a higher-precedence directory
            }
            let Ok(contents) = std::fs::read_to_string(&file_path) else {
                continue;
            };
            let Some(entry) = parse_desktop_entry(&contents) else {
                continue;
            };
            if entry.no_display || !entry.mime_types.iter().any(|m| m == &mime_type) {
                continue;
            }
            apps.push(AppInfo {
                name: entry.name,
                path: file_path,
                is_default: default_id.as_deref() == Some(id.as_str()),
            });
        }
    }
    apps.sort_by(|a, b| {
        b.is_default
            .cmp(&a.is_default)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    apps
}

pub(crate) fn open_with(path: &Path, app: &Path) -> Result<()> {
    let fail = |reason: String| PlatformError::Open {
        path: path.to_path_buf(),
        reason,
    };
    let (program, args) = if app.extension().and_then(|e| e.to_str()) == Some("desktop") {
        let contents = std::fs::read_to_string(app).map_err(|e| fail(e.to_string()))?;
        let entry = parse_desktop_entry(&contents)
            .ok_or_else(|| fail("not a valid .desktop file".into()))?;
        let mut args = expand_exec(&entry.exec, path);
        if args.is_empty() {
            return Err(fail("the application has no Exec= command".into()));
        }
        let program = args.remove(0);
        (program, args)
    } else {
        (
            app.to_string_lossy().into_owned(),
            vec![path.to_string_lossy().into_owned()],
        )
    };
    Command::new(&program)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| fail(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_the_fields_we_care_about() {
        let contents = "\
[Desktop Entry]
Type=Application
Name=Text Editor
Exec=gnome-text-editor %U
MimeType=text/plain;text/markdown;
NoDisplay=false

[Desktop Action new-window]
Name=New Window
";
        let entry = parse_desktop_entry(contents).unwrap();
        assert_eq!(entry.name, "Text Editor");
        assert_eq!(entry.exec, "gnome-text-editor %U");
        assert_eq!(entry.mime_types, ["text/plain", "text/markdown"]);
        assert!(!entry.no_display);
    }

    #[test]
    fn no_display_entries_are_flagged() {
        let entry = parse_desktop_entry(
            "[Desktop Entry]\nName=Hidden\nExec=x\nMimeType=text/plain;\nNoDisplay=true\n",
        )
        .unwrap();
        assert!(entry.no_display);
    }

    #[test]
    fn entries_without_a_name_or_exec_are_rejected() {
        assert!(parse_desktop_entry("[Desktop Entry]\nExec=x\n").is_none());
        assert!(parse_desktop_entry("[Desktop Entry]\nName=x\n").is_none());
    }

    #[test]
    fn exec_field_codes_are_substituted_and_others_dropped() {
        let path = Path::new("/tmp/my file.txt");
        assert_eq!(expand_exec("app %U", path), vec!["app", "/tmp/my file.txt"]);
        assert_eq!(
            expand_exec("app --flag %f %i gimp %c", path),
            vec!["app", "--flag", "/tmp/my file.txt", "gimp"]
        );
        assert_eq!(expand_exec("app 100%%", path), vec!["app", "100%"]);
    }

    #[test]
    fn exec_respects_double_quoted_arguments() {
        assert_eq!(
            expand_exec("app \"an arg\" plain", Path::new("/x")),
            vec!["app", "an arg", "plain"]
        );
    }

    #[test]
    fn open_with_apps_is_empty_when_the_mime_type_cannot_be_determined() {
        // A container/CI environment typically has neither `xdg-mime` nor `file`
        // available; `open_with_apps` must degrade to an empty list, not panic or hang.
        if mime_type_of(Path::new("/definitely/does/not/exist")).is_none() {
            assert!(open_with_apps(Path::new("/definitely/does/not/exist")).is_empty());
        }
    }
}
