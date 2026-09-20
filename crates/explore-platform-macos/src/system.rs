//! Talking to the rest of macOS: Finder, Terminal, Quick Look, other apps, fonts, the
//! config folder, and file properties.

use std::io;
use std::os::macos::fs::MetadataExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use explore_platform::{AppInfo, FontFile, PlatformError, Properties, QuickLookHandle, Result};
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSFileManager, NSString, NSURL};

use crate::fs::is_package;

pub(crate) fn config_dir() -> PathBuf {
    std::env::home_dir()
        .unwrap_or_else(|| PathBuf::from("/"))
        .join("Library/Application Support/Explore")
}

/// The macOS UI font (San Francisco), then Apple Symbols to cover arrows and the like.
/// Read from the system at runtime; the fonts aren't ours to bundle.
pub(crate) fn system_fonts() -> Vec<FontFile> {
    [
        ("system-ui", "/System/Library/Fonts/SFNS.ttf"),
        ("symbols", "/System/Library/Fonts/Apple Symbols.ttf"),
    ]
    .into_iter()
    .filter_map(|(name, path)| {
        Some(FontFile {
            name: name.into(),
            data: std::fs::read(path).ok()?,
        })
    })
    .collect()
}

/// Run `open` with `args`, turning a failure into an error that says why.
fn run_open(path: &Path, args: &[&std::ffi::OsStr]) -> Result<()> {
    let fail = |reason: String| PlatformError::Open {
        path: path.to_path_buf(),
        reason,
    };
    let out = Command::new("open")
        .args(args)
        .output()
        .map_err(|e| fail(e.to_string()))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(fail(
            String::from_utf8_lossy(&out.stderr).trim().to_string(),
        ))
    }
}

pub(crate) fn reveal(path: &Path) -> Result<()> {
    run_open(path, &["-R".as_ref(), "--".as_ref(), path.as_os_str()])
}

pub(crate) fn open_with(path: &Path, app: &Path) -> Result<()> {
    run_open(
        path,
        &[
            "-a".as_ref(),
            app.as_os_str(),
            "--".as_ref(),
            path.as_os_str(),
        ],
    )
}

pub(crate) fn open_terminal(dir: &Path) -> Result<()> {
    run_open(
        dir,
        &[
            "-a".as_ref(),
            "Terminal".as_ref(),
            "--".as_ref(),
            dir.as_os_str(),
        ],
    )
}

/// Applications that can open `path`, the default one first.
pub(crate) fn open_with_apps(path: &Path) -> Vec<AppInfo> {
    let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
    let workspace = NSWorkspace::sharedWorkspace();
    let files = NSFileManager::defaultManager();
    let path_of = |u: &NSURL| u.path().map(|p| PathBuf::from(p.to_string()));
    let default = workspace
        .URLForApplicationToOpenURL(&url)
        .and_then(|u| path_of(&u));

    let mut apps: Vec<AppInfo> = workspace
        .URLsForApplicationsToOpenURL(&url)
        .iter()
        .filter_map(|u| path_of(&u))
        .map(|app_path| {
            let shown = files.displayNameAtPath(&NSString::from_str(&app_path.to_string_lossy()));
            let name = shown.to_string();
            AppInfo {
                name: name.strip_suffix(".app").unwrap_or(&name).to_owned(),
                is_default: default.as_ref() == Some(&app_path),
                path: app_path,
            }
        })
        .collect();
    apps.sort_by(|a, b| {
        b.is_default
            .cmp(&a.is_default)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    apps.dedup_by(|a, b| a.path == b.path);
    apps
}

/// `qlmanage -p` shows the standard Quick Look window; killing it closes the preview.
struct QuickLookProcess(Child);

impl explore_platform::QuickLookSession for QuickLookProcess {
    fn is_open(&mut self) -> bool {
        matches!(self.0.try_wait(), Ok(None))
    }
}

impl Drop for QuickLookProcess {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(crate) fn quick_look(paths: &[PathBuf]) -> Result<QuickLookHandle> {
    let child = Command::new("qlmanage")
        .arg("-p")
        .args(paths)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| PlatformError::Open {
            path: paths.first().cloned().unwrap_or_default(),
            reason: e.to_string(),
        })?;
    Ok(QuickLookHandle::new(QuickLookProcess(child)))
}

/// `rwxr-xr-x` from a Unix mode.
fn mode_string(mode: u32) -> String {
    "rwxrwxrwx"
        .chars()
        .enumerate()
        .map(|(i, c)| if mode & (1 << (8 - i)) != 0 { c } else { '-' })
        .collect()
}

pub(crate) fn properties(path: &Path) -> io::Result<Properties> {
    let link_meta = path.symlink_metadata()?;
    let is_symlink = link_meta.file_type().is_symlink();
    // Describe what a link points at, like the listing does; fall back to the link itself.
    let meta = std::fs::metadata(path).unwrap_or_else(|_| link_meta.clone());
    Ok(Properties {
        name: path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        ),
        path: path.to_path_buf(),
        is_dir: meta.is_dir(),
        is_package: meta.is_dir() && is_package(path),
        is_symlink,
        symlink_target: is_symlink.then(|| std::fs::read_link(path).ok()).flatten(),
        hidden: meta.st_flags() & 0x8000 != 0
            || path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with('.')),
        size: meta.len(),
        created: meta.created().ok(),
        modified: meta.modified().ok(),
        accessed: meta.accessed().ok(),
        permissions: mode_string(meta.permissions().mode()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_read_like_ls() {
        assert_eq!(mode_string(0o755), "rwxr-xr-x");
        assert_eq!(mode_string(0o644), "rw-r--r--");
        assert_eq!(mode_string(0o000), "---------");
    }

    #[test]
    fn properties_of_a_file_and_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f.txt");
        std::fs::write(&file, "12345").unwrap();
        let p = properties(&file).unwrap();
        assert_eq!((p.size, p.is_dir, p.is_symlink), (5, false, false));
        assert!(p.modified.is_some() && p.created.is_some());
        assert_eq!(p.permissions.len(), 9);

        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        let l = properties(&link).unwrap();
        assert!(l.is_symlink);
        assert_eq!(l.symlink_target.as_deref(), Some(file.as_path()));
        assert!(properties(&dir.path().join("missing")).is_err());
    }

    #[test]
    fn system_fonts_are_present_and_look_like_fonts() {
        let fonts = system_fonts();
        assert!(!fonts.is_empty(), "this Mac should have San Francisco");
        // TrueType/OpenType files start with one of these tags.
        assert!(
            fonts
                .iter()
                .all(|f| matches!(&f.data[..4], [0, 1, 0, 0] | b"OTTO" | b"true" | b"ttcf"))
        );
    }

    #[test]
    fn open_with_lists_real_apps_default_first() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("note.txt");
        std::fs::write(&file, "hi").unwrap();
        let apps = open_with_apps(&file);
        assert!(!apps.is_empty(), "some app can open a .txt file");
        assert!(
            apps.iter()
                .all(|a| a.path.extension().is_some_and(|e| e == "app") && !a.name.is_empty())
        );
        assert!(apps.iter().filter(|a| a.is_default).count() <= 1);
        if let Some(pos) = apps.iter().position(|a| a.is_default) {
            assert_eq!(pos, 0, "the default app is listed first");
        }
        assert!(
            !apps.iter().any(|a| a.name.ends_with(".app")),
            "names are shown without .app"
        );
    }

    #[test]
    fn config_dir_is_inside_application_support() {
        assert!(config_dir().ends_with("Library/Application Support/Explore"));
    }
}
