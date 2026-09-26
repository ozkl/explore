//! Talking to the rest of Windows: Explorer, a terminal, other apps, the config folder,
//! and file properties.

use std::io;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use explore_platform::{
    AppInfo, CommandDone, CommandSpec, FontFile, PlatformError, Properties, QuickLookHandle,
    Result, WindowArgs,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::PCWSTR;

use crate::apps;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub(crate) fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_else(|| PathBuf::from("C:\\")))
        .join("Explore")
}

/// Segoe UI, read straight from the system font folder, the same "read the raw file
/// bytes" approach as macOS's `system_fonts`.
pub(crate) fn system_fonts() -> Vec<FontFile> {
    let fonts_dir = std::env::var("SystemRoot")
        .map(|root| PathBuf::from(root).join("Fonts"))
        .unwrap_or_else(|_| PathBuf::from("C:\\Windows\\Fonts"));
    [("system-ui", "segoeui.ttf")]
        .into_iter()
        .filter_map(|(name, file)| {
            Some(FontFile {
                name: name.into(),
                data: std::fs::read(fonts_dir.join(file)).ok()?,
            })
        })
        .collect()
}

pub(crate) fn open(path: &Path) -> Result<()> {
    let fail = |reason: String| PlatformError::Open {
        path: path.to_path_buf(),
        reason,
    };
    let wide_path = wide(&path.to_string_lossy());
    let wide_verb = wide("open");
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(wide_verb.as_ptr()),
            PCWSTR(wide_path.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // Per `ShellExecuteW`'s docs: a return value greater than 32 means success; anything
    // else is an error code from the `SE_ERR_*` family.
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err(fail(format!(
            "ShellExecute failed (code {})",
            result.0 as isize
        )))
    }
}

pub(crate) fn reveal(path: &Path) -> Result<()> {
    let fail = |reason: String| PlatformError::Open {
        path: path.to_path_buf(),
        reason,
    };
    Command::new("explorer")
        .arg(format!("/select,{}", path.display()))
        .spawn()
        .map(|_| ())
        // Explorer's exit code is unreliable even on success, so a failure to spawn is
        // the only thing worth reporting.
        .map_err(|e| fail(e.to_string()))
}

pub(crate) fn open_with_apps(path: &Path) -> Vec<AppInfo> {
    apps::open_with_apps(path)
}

pub(crate) fn open_with(path: &Path, app: &Path) -> Result<()> {
    apps::open_with(path, app)
}

pub(crate) fn open_terminal(dir: &Path, app: Option<&str>, args: &[String]) -> Result<()> {
    let fail = || PlatformError::Open {
        path: dir.to_path_buf(),
        reason: "could not start a terminal".into(),
    };
    // A user-chosen app gets its own (already `{dir}`-resolved) args, plus `dir` as its cwd
    // as a fallback for one that opens at its own cwd when given no directory argument.
    if let Some(app) = app
        && Command::new(app)
            .args(args)
            .current_dir(dir)
            .spawn()
            .is_ok()
    {
        return Ok(());
    }
    // Windows Terminal if it's installed (ships by default on current Windows, but not
    // on older installs); `cmd.exe` always exists as the universal fallback.
    if Command::new("wt")
        .args(["-d", &dir.to_string_lossy()])
        .spawn()
        .is_ok()
    {
        return Ok(());
    }
    Command::new("cmd")
        .args(["/c", "start", "cmd"])
        .current_dir(dir)
        .spawn()
        .map(|_| ())
        .map_err(|_| fail())
}

pub(crate) fn open_new_window(args: &WindowArgs) -> Result<()> {
    let fail = |reason: String| PlatformError::Open {
        path: args.start.clone().unwrap_or_default(),
        reason,
    };
    let exe = std::env::current_exe().map_err(|e| fail(e.to_string()))?;
    spawn_detached(&exe, &args.to_args()).map_err(|e| fail(e.to_string()))
}

fn spawn_detached(program: &Path, args: &[std::ffi::OsString]) -> io::Result<()> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Unlike macOS, a process started here already inherits the interactive user's normal
/// `PATH` — there's no "GUI apps get a stripped-down environment" quirk to work around —
/// so this runs the program directly rather than through a shell.
pub(crate) fn run_command(spec: CommandSpec, done: CommandDone) {
    let program = spec.program.clone();
    let fail = move |reason: String| PlatformError::Command {
        command: program,
        reason,
    };
    let mut command = Command::new(&spec.program);
    command
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .stdin(Stdio::null());
    std::thread::spawn(move || {
        let result = match command.output() {
            Err(e) => Err(fail(e.to_string())),
            Ok(out) if out.status.success() => Ok(()),
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr);
                let reason = stderr
                    .lines()
                    .rev()
                    .find(|l| !l.trim().is_empty())
                    .map_or_else(|| format!("exited with {}", out.status), str::to_owned);
                Err(fail(reason))
            }
        };
        done(result);
    });
}

pub(crate) fn quick_look(paths: &[PathBuf]) -> Result<QuickLookHandle> {
    Err(PlatformError::Open {
        path: paths.first().cloned().unwrap_or_default(),
        reason: "Quick Look has no equivalent on Windows".into(),
    })
}

pub(crate) fn properties(path: &Path) -> io::Result<Properties> {
    let link_meta = path.symlink_metadata()?;
    let is_symlink = link_meta.file_type().is_symlink();
    let meta = std::fs::metadata(path).unwrap_or_else(|_| link_meta.clone());
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    Ok(Properties {
        name: path.file_name().map_or_else(
            || path.display().to_string(),
            |n| n.to_string_lossy().into_owned(),
        ),
        path: path.to_path_buf(),
        is_dir: meta.is_dir(),
        is_package: false,
        is_symlink,
        symlink_target: is_symlink.then(|| std::fs::read_link(path).ok()).flatten(),
        hidden: meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0,
        size: meta.len(),
        created: meta.created().ok(),
        modified: meta.modified().ok(),
        accessed: meta.accessed().ok(),
        // Windows has no POSIX permission bits; the trait allows an empty string here.
        permissions: String::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn properties_of_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("f.txt");
        std::fs::write(&file, "12345").unwrap();
        let p = properties(&file).unwrap();
        assert_eq!((p.size, p.is_dir, p.is_symlink), (5, false, false));
        assert!(p.modified.is_some() && p.created.is_some());
        assert_eq!(p.permissions, "");
        assert!(properties(&dir.path().join("missing")).is_err());
    }

    #[test]
    fn config_dir_ends_in_explore() {
        assert!(config_dir().ends_with("Explore"));
    }

    #[test]
    fn quick_look_is_reported_as_unsupported_not_a_panic() {
        assert!(quick_look(&[PathBuf::from("C:\\x")]).is_err());
    }

    /// Run `program args` in `cwd` and wait for its result.
    fn run(program: &str, args: &[&str], cwd: &Path) -> Result<()> {
        let (tx, rx) = std::sync::mpsc::channel();
        run_command(
            CommandSpec {
                program: program.into(),
                args: args.iter().map(|a| (*a).into()).collect(),
                cwd: cwd.to_path_buf(),
            },
            Box::new(move |r| tx.send(r).unwrap()),
        );
        rx.recv_timeout(std::time::Duration::from_secs(20))
            .expect("the command reports back")
    }

    #[test]
    fn a_command_that_succeeds_reports_ok() {
        run("cmd", &["/c", "exit 0"], &std::env::temp_dir()).unwrap();
    }

    #[test]
    fn a_failing_command_is_reported_as_an_error() {
        let err = run("explore-no-such-program", &[], &std::env::temp_dir()).unwrap_err();
        assert!(matches!(err, PlatformError::Command { .. }), "{err}");
    }

    #[test]
    fn a_new_window_process_is_started_and_not_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        let started = std::time::Instant::now();
        // `cmd /c` returns immediately; `spawn_detached` must not block on it either way.
        spawn_detached(Path::new("cmd"), &["/c".into(), "exit 0".into()]).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_millis(500));
        let _ = dir;
    }
}
