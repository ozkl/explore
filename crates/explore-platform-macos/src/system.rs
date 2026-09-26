//! Talking to the rest of macOS: Finder, Terminal, Quick Look, other apps, fonts, the
//! config folder, and file properties.

use std::io;
use std::os::macos::fs::MetadataExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use explore_platform::{
    AppInfo, CommandDone, CommandSpec, FontFile, PlatformError, Properties, QuickLookHandle,
    Result, WindowArgs,
};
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

pub(crate) fn open_terminal(dir: &Path, app: Option<&str>, args: &[String]) -> Result<()> {
    match app {
        Some(app) => open_terminal_app(dir, app, args),
        None => run_open(
            dir,
            &[
                "-a".as_ref(),
                "Terminal".as_ref(),
                "--".as_ref(),
                dir.as_os_str(),
            ],
        ),
    }
}

/// A user-chosen terminal (`Settings::terminal_app`/`terminal_args`) is launched directly
/// through the login shell (so a Homebrew-installed one is found), with `args` (already
/// resolved: `{dir}` filled in) passed exactly as given. This is deliberately not
/// `open -a <app> -- <dir>` (what the default "Terminal" case above uses): that only works for
/// an app that registers itself as able to open a folder as a *document*, and most third-party
/// terminals don't — confirmed on real hardware with Alacritty, which fails outright with
/// "cannot open files in the 'folder' format" rather than starting in `dir`.
fn open_terminal_app(dir: &Path, app: &str, args: &[String]) -> Result<()> {
    let fail = |reason: String| PlatformError::Open {
        path: dir.to_path_buf(),
        reason,
    };
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    Command::new(shell)
        .args(["-l", "-c", "exec \"$0\" \"$@\"", app])
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| fail(e.to_string()))
}

/// Another window is another copy of this program. The running executable is started
/// directly (inside a bundle that is `Explore.app/Contents/MacOS/Explore`), and winit brings
/// its window to the front like any freshly started app.
pub(crate) fn open_new_window(args: &WindowArgs) -> Result<()> {
    let fail = |reason: String| PlatformError::Open {
        path: args.start.clone().unwrap_or_default(),
        reason,
    };
    let exe = std::env::current_exe().map_err(|e| fail(e.to_string()))?;
    spawn_detached(&exe, &args.to_args()).map_err(|e| fail(e.to_string()))
}

/// Start `program` without waiting for it and without sharing our terminal.
fn spawn_detached(program: &Path, args: &[std::ffi::OsString]) -> io::Result<()> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    // Reap it when it exits, so a closed window doesn't linger as a zombie of ours.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Run a user-defined command on a background thread. It goes through the user's login
/// shell: an app launched from Finder has only the bare system PATH, so `code`, `zed` or
/// anything from Homebrew wouldn't be found otherwise. `exec "$0" "$@"` hands the program
/// and arguments over untouched, so file names with spaces or quotes are safe.
pub(crate) fn run_command(spec: CommandSpec, done: CommandDone) {
    let program = spec.program.clone();
    let fail = move |reason: String| PlatformError::Command {
        command: program,
        reason,
    };
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let mut command = Command::new(shell);
    command
        .args(["-l", "-c", "exec \"$0\" \"$@\"", &spec.program])
        .args(&spec.args)
        .current_dir(&spec.cwd)
        .stdin(Stdio::null());
    // The wait happens off the UI thread: the program may run for a long time.
    std::thread::spawn(move || {
        let result = match command.output() {
            Err(e) => Err(fail(e.to_string())),
            Ok(out) if out.status.success() => Ok(()),
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr);
                // The last line is usually the error itself; shell start-up chatter is above.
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
    fn a_command_runs_in_its_folder_and_gets_the_arguments_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out.txt");
        // A name with a space, a quote and a dollar sign must reach the program as-is.
        let tricky = "my file's $HOME.txt";
        run(
            "sh",
            &[
                "-c",
                "pwd > \"$1\"; printf %s \"$2\" >> \"$1\"",
                "sh",
                out.to_str().unwrap(),
                tricky,
            ],
            dir.path(),
        )
        .unwrap();
        let text = std::fs::read_to_string(&out).unwrap();
        let (cwd, arg) = text.split_once('\n').unwrap();
        assert_eq!(
            std::fs::canonicalize(cwd).unwrap(),
            std::fs::canonicalize(dir.path()).unwrap()
        );
        assert_eq!(arg, tricky);
    }

    #[test]
    fn a_failing_command_reports_why() {
        let dir = tempfile::tempdir().unwrap();
        let err = run("sh", &["-c", "echo it broke >&2; exit 3"], dir.path()).unwrap_err();
        assert_eq!(err.to_string(), "sh: it broke");

        let err = run("explore-no-such-program", &[], dir.path()).unwrap_err();
        assert!(
            err.to_string().starts_with("explore-no-such-program: "),
            "{err}"
        );

        let err = run("true", &[], &dir.path().join("missing")).unwrap_err();
        assert!(matches!(err, PlatformError::Command { .. }), "{err}");
    }

    /// A fake terminal executable that records its own argv to `dir/args.txt`.
    fn fake_terminal(dir: &Path) -> (PathBuf, PathBuf) {
        let out = dir.join("args.txt");
        let script = dir.join("fake-terminal.sh");
        std::fs::write(
            &script,
            format!("#!/bin/sh\nprintf '%s|' \"$@\" > '{}'\n", out.display()),
        )
        .unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();
        (script, out)
    }

    fn wait_for(out: &Path) -> String {
        for _ in 0..200 {
            if out.exists() && std::fs::metadata(out).unwrap().len() > 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        std::fs::read_to_string(out).unwrap()
    }

    #[test]
    fn a_configured_terminal_app_is_launched_with_its_args_not_opened_as_a_document() {
        let dir = tempfile::tempdir().unwrap();
        let (script, out) = fake_terminal(dir.path());
        let target = tempfile::tempdir().unwrap();

        open_terminal(
            target.path(),
            Some(&script.to_string_lossy()),
            &[
                "--working-directory".into(),
                target.path().display().to_string(),
            ],
        )
        .unwrap();

        assert_eq!(
            wait_for(&out),
            format!("--working-directory|{}|", target.path().display()),
            "not `open -a`'s document mechanism, which fails for apps like Alacritty that \
             don't register as able to open a folder"
        );
    }

    #[test]
    fn a_configured_terminal_apps_args_can_use_a_different_flag_and_order() {
        // Some terminals want a different flag, or {dir} somewhere other than last —
        // `Settings::terminal_argv` resolves that before this ever sees it.
        let dir = tempfile::tempdir().unwrap();
        let (script, out) = fake_terminal(dir.path());
        let target = tempfile::tempdir().unwrap();

        open_terminal(
            target.path(),
            Some(&script.to_string_lossy()),
            &[
                "-e".into(),
                "cd".into(),
                target.path().display().to_string(),
            ],
        )
        .unwrap();

        assert_eq!(
            wait_for(&out),
            format!("-e|cd|{}|", target.path().display())
        );
    }

    #[test]
    fn a_new_window_process_is_started_with_the_arguments_and_not_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("args.txt");
        let script = format!("printf '%s|' \"$@\" > '{}'", out.display());
        let args = WindowArgs {
            start: Some("/tmp/My Folder".into()),
            position: Some([10.0, 20.0]),
            secondary: true,
        }
        .to_args();
        let mut all: Vec<std::ffi::OsString> = vec!["-c".into(), script.into(), "sh".into()];
        all.extend(args);
        let started = std::time::Instant::now();
        spawn_detached(Path::new("/bin/sh"), &all).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_millis(500));

        for _ in 0..200 {
            if out.exists() && std::fs::metadata(&out).unwrap().len() > 0 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
        assert_eq!(
            std::fs::read_to_string(&out).unwrap(),
            "--secondary|--position=10,20|--|/tmp/My Folder|"
        );
        assert!(spawn_detached(Path::new("/no/such/program"), &[]).is_err());
    }

    #[test]
    fn a_slow_command_does_not_block_the_caller() {
        let (tx, rx) = std::sync::mpsc::channel();
        let started = std::time::Instant::now();
        run_command(
            CommandSpec {
                program: "sleep".into(),
                args: vec!["0.5".into()],
                cwd: PathBuf::from("/"),
            },
            Box::new(move |r| tx.send(r).unwrap()),
        );
        // `run_command` is called on the UI thread: it must hand the work off and return.
        assert!(
            started.elapsed() < std::time::Duration::from_millis(250),
            "returned after {:?}",
            started.elapsed()
        );
        assert!(rx.try_recv().is_err(), "the command was still running");
        rx.recv_timeout(std::time::Duration::from_secs(20))
            .expect("it reports back when it finishes")
            .unwrap();
    }

    #[test]
    fn a_command_that_succeeds_reports_ok() {
        run("true", &[], Path::new("/")).unwrap();
    }

    #[test]
    fn config_dir_is_inside_application_support() {
        assert!(config_dir().ends_with("Library/Application Support/Explore"));
    }
}
