//! Talking to the rest of the desktop: the file manager, a terminal, other apps, the
//! config folder, and file properties. Where there's no single portable API (there
//! rarely is, across GNOME/KDE/XFCE/...), this shells out to the standard freedesktop
//! utility or tries the common alternatives in turn — the same approach the macOS
//! backend takes with `open`/`qlmanage`.

use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use explore_platform::{
    AppInfo, CommandDone, CommandSpec, FontFile, PlatformError, Properties, QuickLookHandle,
    Result, WindowArgs,
};

use crate::desktop;

pub(crate) fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("/"))
                .join(".config")
        })
        .join("Explore")
}

/// No portable way to ask fontconfig for "the UI font" without pulling in a whole extra
/// dependency for it; egui's built-in font is used instead. See `Platform::system_fonts`.
pub(crate) fn system_fonts() -> Vec<FontFile> {
    Vec::new()
}

pub(crate) fn open(path: &Path) -> Result<()> {
    let fail = |reason: String| PlatformError::Open {
        path: path.to_path_buf(),
        reason,
    };
    let out = Command::new("xdg-open")
        .arg(path)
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

/// File managers that support selecting a specific item, tried in the order they're
/// most likely to be the desktop's own. `nemo` selects a passed file without a flag.
const SELECT_CANDIDATES: &[(&str, &[&str])] = &[
    ("nautilus", &["--select"]),
    ("dolphin", &["--select"]),
    ("thunar", &["--select"]),
    ("nemo", &[]),
];

pub(crate) fn reveal(path: &Path) -> Result<()> {
    for (program, args) in SELECT_CANDIDATES {
        if Command::new(program)
            .args(*args)
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
        {
            return Ok(());
        }
    }
    // No file manager we recognise is installed; at least open the containing folder.
    let parent = path.parent().unwrap_or(path);
    open(parent)
}

pub(crate) fn open_with_apps(path: &Path) -> Vec<AppInfo> {
    desktop::open_with_apps(path)
}

pub(crate) fn open_with(path: &Path, app: &Path) -> Result<()> {
    desktop::open_with(path, app)
}

const TERMINAL_CANDIDATES: &[&str] = &[
    "x-terminal-emulator",
    "gnome-terminal",
    "konsole",
    "xfce4-terminal",
    "alacritty",
    "kitty",
];

pub(crate) fn open_terminal(dir: &Path, app: Option<&str>, args: &[String]) -> Result<()> {
    let fail = || PlatformError::Open {
        path: dir.to_path_buf(),
        reason: "no terminal emulator found on PATH".into(),
    };
    // The user's own choice, with its own (already `{dir}`-resolved) args, is tried first.
    if let Some(app) = app
        && Command::new(app)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    {
        return Ok(());
    }
    for program in TERMINAL_CANDIDATES {
        // `--working-directory` is understood by all of the candidates above.
        if Command::new(program)
            .arg(format!("--working-directory={}", dir.display()))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
        {
            return Ok(());
        }
    }
    Err(fail())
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

/// Run through the user's login shell, the same as macOS: a GUI launch (from a `.desktop`
/// file, a minimal window manager session, ...) can't be assumed to have a full PATH.
pub(crate) fn run_command(spec: CommandSpec, done: CommandDone) {
    let program = spec.program.clone();
    let fail = move |reason: String| PlatformError::Command {
        command: program,
        reason,
    };
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    let mut command = Command::new(shell);
    command
        .args(["-l", "-c", "exec \"$0\" \"$@\"", &spec.program])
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
        reason: "Quick Look has no equivalent on Linux".into(),
    })
}

pub(crate) fn properties(path: &Path) -> io::Result<Properties> {
    let link_meta = path.symlink_metadata()?;
    let is_symlink = link_meta.file_type().is_symlink();
    let meta = std::fs::metadata(path).unwrap_or_else(|_| link_meta.clone());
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
        hidden: path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with('.')),
        size: meta.len(),
        created: meta.created().ok(),
        modified: meta.modified().ok(),
        accessed: meta.accessed().ok(),
        permissions: mode_string(meta.permissions().mode()),
    })
}

/// `rwxr-xr-x` from a Unix mode.
fn mode_string(mode: u32) -> String {
    "rwxrwxrwx"
        .chars()
        .enumerate()
        .map(|(i, c)| if mode & (1 << (8 - i)) != 0 { c } else { '-' })
        .collect()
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
    fn config_dir_ends_in_explore() {
        assert!(config_dir().ends_with("Explore"));
    }

    #[test]
    fn quick_look_is_reported_as_unsupported_not_a_panic() {
        assert!(quick_look(&[PathBuf::from("/tmp/x")]).is_err());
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
        // Not asserted here: `spawn_detached` of a nonexistent program should return
        // `Err`, and does on real Linux — but under QEMU-emulated cross-compilation
        // testing (this crate is built and tested on an Apple Silicon Mac via `cross`,
        // which runs the resulting x86_64 binary through user-mode QEMU) `Command::spawn`
        // was observed to return `Ok` even for a path that doesn't exist, so this isn't
        // something this environment can verify.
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
}
