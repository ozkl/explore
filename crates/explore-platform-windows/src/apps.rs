//! Applications that can open a file, via the registry (`HKEY_CLASSES_ROOT` and the
//! per-user `FileExts` "Open With" list Explorer itself maintains).
//!
//! Scope: this covers apps registered as a `ProgID` (the vast majority — anything that's
//! ever appeared in Explorer's own "Open with" picker gets one), not the older bare-`.exe`
//! entries some legacy installers still write straight into `OpenWithList`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use explore_platform::{AppInfo, PlatformError, Result};
use winreg::{HKCR, HKCU};

fn extension_of(path: &Path) -> Option<String> {
    path.extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
}

/// The user's own choice (Explorer's "Open with" > "Always use this app"), if any.
fn user_choice_prog_id(ext: &str) -> Option<String> {
    HKCU.open_subkey(format!(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\{ext}\\UserChoice"
    ))
    .ok()?
    .get_value("ProgId")
    .ok()
}

/// The file type's own default handler: `HKEY_CLASSES_ROOT\.<ext>`'s default value.
fn class_default_prog_id(ext: &str) -> Option<String> {
    let value: String = HKCR.open_subkey(ext).ok()?.get_value("").ok()?;
    (!value.is_empty()).then_some(value)
}

/// Every other app that's registered itself as able to open this extension.
fn open_with_prog_ids(ext: &str) -> Vec<String> {
    let mut ids = Vec::new();
    if let Ok(key) = HKCR.open_subkey(format!("{ext}\\OpenWithProgids")) {
        ids.extend(
            key.enum_values()
                .filter_map(|v| v.ok())
                .map(|(name, _)| name),
        );
    }
    if let Ok(key) = HKCU.open_subkey(format!(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\{ext}\\OpenWithProgids"
    )) {
        ids.extend(
            key.enum_values()
                .filter_map(|v| v.ok())
                .map(|(name, _)| name),
        );
    }
    ids
}

/// A `FriendlyTypeName` that's an indirect string reference (`@shell32.dll,-123`) needs a
/// resource-DLL lookup this crate doesn't do; falling back to the ProgID's default value
/// (usually a readable name already, e.g. "Notepad") covers the common case instead.
fn prog_id_name(prog_id: &str) -> Option<String> {
    let key = HKCR.open_subkey(prog_id).ok()?;
    if let Ok(name) = key.get_value::<String, _>("FriendlyTypeName")
        && !name.starts_with('@')
        && !name.is_empty()
    {
        return Some(name);
    }
    let default: String = key.get_value("").ok()?;
    (!default.is_empty()).then_some(default)
}

fn prog_id_command(prog_id: &str) -> Option<String> {
    let command: String = HKCR
        .open_subkey(format!("{prog_id}\\shell\\open\\command"))
        .ok()?
        .get_value("")
        .ok()?;
    (!command.is_empty()).then_some(command)
}

/// Quote-aware whitespace split, matching how a registry `command` string is authored
/// (`"C:\Program Files\App\app.exe" "%1"` or a bare unquoted path).
fn split_command_line(s: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut had_content = false;
    for c in s.chars() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
                had_content = true;
            }
            ' ' if !in_quotes => {
                if had_content {
                    args.push(std::mem::take(&mut current));
                    had_content = false;
                }
            }
            c => {
                current.push(c);
                had_content = true;
            }
        }
    }
    if had_content {
        args.push(current);
    }
    args
}

/// Substitute `%1`/`%L` (the file being opened) into a registry command template, or
/// append the path if the template doesn't mention either.
fn expand_command(template: &str, path: &Path) -> Option<(String, Vec<String>)> {
    let quoted_path = format!("\"{}\"", path.to_string_lossy());
    let substituted = if template.contains("%1") {
        template.replace("%1", &quoted_path)
    } else if template.contains("%L") {
        template.replace("%L", &quoted_path)
    } else {
        format!("{template} {quoted_path}")
    };
    let mut parts = split_command_line(&substituted);
    if parts.is_empty() {
        return None;
    }
    let program = parts.remove(0);
    Some((program, parts))
}

pub(crate) fn open_with_apps(path: &Path) -> Vec<AppInfo> {
    let Some(ext) = extension_of(path) else {
        return Vec::new();
    };
    let default_id = user_choice_prog_id(&ext).or_else(|| class_default_prog_id(&ext));

    let mut ids = open_with_prog_ids(&ext);
    if let Some(class_default) = class_default_prog_id(&ext)
        && !ids.contains(&class_default)
    {
        ids.push(class_default);
    }

    let mut seen = HashSet::new();
    let mut apps: Vec<AppInfo> = ids
        .into_iter()
        .filter(|id| seen.insert(id.clone()))
        .filter(|id| prog_id_command(id).is_some())
        .filter_map(|id| {
            let name = prog_id_name(&id)?;
            let is_default = default_id.as_deref() == Some(id.as_str());
            // `path` here is the ProgID itself, an opaque handle round-tripped back
            // through `open_with` — not a real filesystem path.
            Some(AppInfo {
                name,
                path: PathBuf::from(id),
                is_default,
            })
        })
        .collect();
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
    let prog_id = app.to_string_lossy();
    let template = prog_id_command(&prog_id)
        .ok_or_else(|| fail(format!("no command registered for {prog_id}")))?;
    let (program, args) =
        expand_command(&template, path).ok_or_else(|| fail("empty command".into()))?;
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
    fn splits_a_quoted_command_with_a_placeholder() {
        assert_eq!(
            split_command_line("\"C:\\Program Files\\App\\app.exe\" \"%1\""),
            vec!["C:\\Program Files\\App\\app.exe", "%1"]
        );
        assert_eq!(
            split_command_line("C:\\Windows\\notepad.exe %1"),
            vec!["C:\\Windows\\notepad.exe", "%1"]
        );
    }

    #[test]
    fn expand_command_substitutes_the_placeholder_and_quotes_the_path() {
        let path = Path::new("C:\\Users\\me\\a file.txt");
        let (program, args) = expand_command("\"C:\\App\\app.exe\" \"%1\"", path).unwrap();
        assert_eq!(program, "C:\\App\\app.exe");
        assert_eq!(args, vec!["C:\\Users\\me\\a file.txt"]);
    }

    #[test]
    fn expand_command_appends_the_path_when_theres_no_placeholder() {
        let (program, args) = expand_command("C:\\App\\app.exe", Path::new("C:\\f.txt")).unwrap();
        assert_eq!(program, "C:\\App\\app.exe");
        assert_eq!(args, vec!["C:\\f.txt"]);
    }

    #[test]
    fn no_extension_means_no_apps() {
        assert!(open_with_apps(Path::new("C:\\Users\\me\\noext")).is_empty());
    }
}
