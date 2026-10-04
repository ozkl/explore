//! The OS boundary. Everything that touches the operating system goes through
//! [`Platform`]; the UI and core crates never call OS APIs directly. Each OS gets
//! its own implementing crate (`explore-platform-macos`, later `-windows`, `-linux`).

pub mod builtin_icons;

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use explore_core::dnd::{DropEffect, DropEffects, Modifiers};
use explore_core::entry::FileEntry;
pub use raw_window_handle::HasWindowHandle;

#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    #[error("must be called on the main thread")]
    NotMainThread,
    #[error("unsupported window handle")]
    UnsupportedWindow,
    #[error("failed to start drag: {0}")]
    Drag(String),
    #[error("failed to watch directory: {0}")]
    Watch(String),
    #[error("failed to open {path}: {reason}")]
    Open { path: PathBuf, reason: String },
    #[error("clipboard: {0}")]
    Clipboard(String),
    #[error("{command}: {reason}")]
    Command { command: String, reason: String },
}

pub type Result<T> = std::result::Result<T, PlatformError>;

/// How a native drag that started in our window ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragOutcome {
    Dropped(DropEffect),
    Cancelled,
}

/// Called on the UI thread when a native drag session finishes.
pub type DragEndCallback = Box<dyn Fn(DragOutcome) + Send>;

/// Cursor position inside a window, in logical points with a top-left origin
/// (the same space egui uses), plus the modifier keys currently held.
///
/// Unlike egui's own pointer state this stays live while files are being dragged
/// in from another application, when the windowing layer reports no positions.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PointerState {
    pub x: f32,
    pub y: f32,
    pub modifiers: Modifiers,
}

/// A sidebar shortcut: a named folder or volume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub name: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Default)]
pub struct Places {
    /// Well-known folders: home, Desktop, Documents, ...
    pub favorites: Vec<Place>,
    /// Disks and mounted volumes.
    pub locations: Vec<Place>,
    pub home: PathBuf,
}

/// Which icon to fetch. Generic kinds let the platform return the shared
/// folder/file-type icons instead of one per path.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum IconSpec {
    /// This exact item (apps, volumes, special folders and anything with a custom icon).
    Path(PathBuf),
    /// The plain folder icon.
    Folder,
    /// The icon for files with this extension (no dot, e.g. `"pdf"`).
    Extension(String),
    /// A file with no recognisable type.
    File,
}

/// A rasterized icon: `rgba` holds `width * height` premultiplied RGBA pixels.
#[derive(Debug, Clone)]
pub struct IconImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// An item moved to the trash: where it was, and where it is now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trashed {
    pub original: PathBuf,
    pub trashed: PathBuf,
}

/// Trashing can partly succeed, so both halves are reported.
#[derive(Debug, Default)]
pub struct TrashResult {
    pub trashed: Vec<Trashed>,
    /// Items that could not be trashed, with the reason.
    pub failed: Vec<(PathBuf, String)>,
}

/// A program to run for a user-defined menu entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    /// A program name, looked up the way the user's own shell would, or a path.
    pub program: String,
    pub args: Vec<String>,
    /// Where it runs.
    pub cwd: PathBuf,
}

/// Called once, from any thread, when a command has finished (or failed to start).
pub type CommandDone = Box<dyn FnOnce(Result<()>) + Send>;

/// How a copy of the app is started: the command line that opens a new window, written by
/// [`Platform::open_new_window`] and read back by the binary, so both agree on the format.
///
/// Every window is its own process. A `secondary` one uses the saved settings but never writes
/// them, so windows don't overwrite each other's session.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WindowArgs {
    /// The folder to show. `None`: whatever the saved session says.
    pub start: Option<PathBuf>,
    /// Where to put the window's top-left corner, in points. `None`: the system decides.
    pub position: Option<[f32; 2]>,
    pub secondary: bool,
}

impl WindowArgs {
    /// The arguments (after the program name) that [`parse`](Self::parse) reads back.
    pub fn to_args(&self) -> Vec<OsString> {
        let mut args = Vec::new();
        if self.secondary {
            args.push("--secondary".into());
        }
        if let Some([x, y]) = self.position {
            args.push(format!("--position={x},{y}").into());
        }
        if let Some(start) = &self.start {
            // After `--`, so a folder whose name starts with a dash isn't taken for a flag.
            args.push("--".into());
            args.push(start.clone().into_os_string());
        }
        args
    }

    /// Read the arguments after the program name. Anything unrecognised that looks like a
    /// flag is ignored (macOS used to pass `-psn_…`), so a stray one never stops the app.
    pub fn parse(args: impl IntoIterator<Item = OsString>) -> Self {
        let mut parsed = Self::default();
        let mut args = args.into_iter();
        while let Some(arg) = args.next() {
            let text = arg.to_string_lossy();
            if text == "--" {
                parsed.start = args.next().map(PathBuf::from);
                break;
            } else if text == "--secondary" {
                parsed.secondary = true;
            } else if let Some(pair) = text.strip_prefix("--position=") {
                parsed.position = pair.split_once(',').and_then(|(x, y)| {
                    Some([x.parse().ok()?, y.parse().ok()?])
                        .filter(|p: &[f32; 2]| p.iter().all(|v| v.is_finite()))
                });
            } else if !text.starts_with('-') && parsed.start.is_none() {
                parsed.start = Some(PathBuf::from(arg));
            }
        }
        parsed
    }
}

/// An application that can open a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    pub name: String,
    pub path: PathBuf,
    /// The app the system would use for a plain double-click.
    pub is_default: bool,
}

/// A font file offered by the OS, for the UI to prefer over its built-in one.
pub struct FontFile {
    pub name: String,
    pub data: Vec<u8>,
}

/// What the Properties window shows.
#[derive(Debug, Clone)]
pub struct Properties {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_package: bool,
    pub is_symlink: bool,
    pub symlink_target: Option<PathBuf>,
    pub hidden: bool,
    /// Size of the item itself (for a folder, the folder entry, not its contents).
    pub size: u64,
    pub created: Option<SystemTime>,
    pub modified: Option<SystemTime>,
    pub accessed: Option<SystemTime>,
    /// e.g. `rwxr-xr-x`, or empty where the OS has no such notion.
    pub permissions: String,
}

/// The OS side of an open Quick Look window.
pub trait QuickLookSession: Send {
    /// False once the user has closed the window themselves.
    fn is_open(&mut self) -> bool {
        true
    }
}

impl QuickLookSession for () {}

/// An open Quick Look preview; dropping it closes the preview.
pub struct QuickLookHandle(Box<dyn QuickLookSession>);

impl QuickLookHandle {
    pub fn new(session: impl QuickLookSession + 'static) -> Self {
        Self(Box::new(session))
    }

    /// Whether the preview window is still showing.
    pub fn is_open(&mut self) -> bool {
        self.0.is_open()
    }
}

/// Keeps a directory watch alive; dropping it stops the watch.
pub struct WatchHandle(#[allow(dead_code)] Box<dyn Send>);

impl WatchHandle {
    pub fn new(inner: impl Send + 'static) -> Self {
        Self(Box::new(inner))
    }
}

pub trait Platform: Send + Sync {
    /// List `dir`. May be slow on big or remote folders, so call it off the UI thread.
    fn read_dir(&self, dir: &Path) -> io::Result<Vec<FileEntry>>;

    /// Sidebar shortcuts for this machine.
    fn places(&self) -> Places;

    /// Open `path` with its default application (launches it, for apps).
    fn open(&self, path: &Path) -> Result<()>;

    /// The system icon for `spec`, rasterized at `px` x `px` pixels. Call on the UI
    /// thread unless [`icons_may_load_in_background`](Self::icons_may_load_in_background)
    /// says otherwise.
    fn icon(&self, spec: &IconSpec, px: u32) -> Option<IconImage>;

    /// Move `paths` to the trash, so they can be recovered.
    fn trash(&self, paths: &[PathBuf]) -> TrashResult;

    /// Put `paths` on the system clipboard as files (other apps can paste them). An
    /// empty slice clears the clipboard.
    fn clipboard_set_files(&self, paths: &[PathBuf]) -> Result<()>;

    /// Files currently on the clipboard; empty if it holds something else.
    fn clipboard_files(&self) -> Vec<PathBuf>;

    /// Plain text on the clipboard, if any (for pasting into a text field).
    fn clipboard_text(&self) -> Option<String>;

    /// Changes whenever anything is written to the clipboard, so "the clipboard is
    /// still what I put there" can be checked cheaply.
    fn clipboard_change_count(&self) -> i64;

    /// Where this app keeps its settings.
    fn config_dir(&self) -> PathBuf;

    /// System UI fonts to use in preference to the UI toolkit's built-in one, most
    /// important first. Empty when the built-in font should be used.
    fn system_fonts(&self) -> Vec<FontFile>;

    /// A picture of the file's contents fitted inside `px` x `px` (an image's thumbnail),
    /// or `None` if it isn't something the OS can render. Call on the UI thread unless
    /// [`icons_may_load_in_background`](Self::icons_may_load_in_background) says otherwise.
    fn thumbnail(&self, path: &Path, px: u32) -> Option<IconImage>;

    /// Whether `icon`/`thumbnail` are safe to call from a worker thread. macOS's AppKit
    /// calls require the UI (== main) thread and silently return nothing off it, so this
    /// is `false` there; Windows' and Linux's icon/thumbnail APIs don't care which thread
    /// calls them, so the UI can load them on a background thread instead of throttling
    /// everything to a few loads per frame on the UI thread.
    fn icons_may_load_in_background(&self) -> bool;

    /// Show `path` in the OS file manager (Finder), selected.
    fn reveal(&self, path: &Path) -> Result<()>;

    /// Applications that can open `path`, default first.
    fn open_with_apps(&self, path: &Path) -> Vec<AppInfo>;

    /// Open `path` with a specific application (its path, or its name).
    fn open_with(&self, path: &Path, app: &Path) -> Result<()>;

    /// Open a terminal in `dir`. `app` is the user's preferred terminal app
    /// (`Settings::terminal_app`, hand-set in `settings.json`); `None` uses the platform's own
    /// default, and `args` is then ignored. Otherwise `args` are `app`'s arguments, already
    /// resolved (`Settings::terminal_argv`, `{dir}` already filled in) — passed to `app`
    /// exactly as given, in that order.
    fn open_terminal(&self, dir: &Path, app: Option<&str>, args: &[String]) -> Result<()>;

    /// Start another copy of the app as a new window. Returns once it has been launched, not
    /// when the window is up.
    fn open_new_window(&self, args: &WindowArgs) -> Result<()>;

    /// Run `spec` in the background without waiting for it. `done` is told whether it
    /// started and exited successfully, with the reason (e.g. the program's own error
    /// message) when not.
    fn run_command(&self, spec: CommandSpec, done: CommandDone);

    /// Preview `paths` in a floating window until the handle is dropped.
    fn quick_look(&self, paths: &[PathBuf]) -> Result<QuickLookHandle>;

    /// Whether `quick_look` does anything on this platform. There's no Quick-Look
    /// equivalent outside macOS, so the UI uses this to hide the menu entry and shortcut
    /// entirely rather than let them fail every time.
    fn supports_quick_look(&self) -> bool;

    fn properties(&self, path: &Path) -> io::Result<Properties>;

    /// Whether `a` and `b` live on the same volume (a move between them is a rename,
    /// not a copy). Unknown or missing paths count as different volumes.
    fn same_volume(&self, a: &Path, b: &Path) -> bool;

    /// Call `on_change` (from any thread) whenever the contents of `dir` may have
    /// changed, e.g. after a file was moved in or out by another app. Calls can be
    /// bursty and arrive for unrelated activity, so callers should coalesce and
    /// simply re-list the directory.
    fn watch(&self, dir: &Path, on_change: Arc<dyn Fn() + Send + Sync>) -> Result<WatchHandle>;

    /// Start a native drag of `paths` out of `window`, to be picked up by Finder or
    /// any other app. Must be called while the mouse button is held, from the UI
    /// thread. `on_end` fires once when the session finishes.
    fn start_drag_out(
        &self,
        window: &dyn HasWindowHandle,
        paths: &[PathBuf],
        allowed: DropEffects,
        on_end: DragEndCallback,
    ) -> Result<()>;

    /// Current cursor position and modifiers relative to `window`, or `None` if
    /// unavailable.
    fn pointer_state(&self, window: &dyn HasWindowHandle) -> Option<PointerState>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> WindowArgs {
        WindowArgs::parse(args.iter().map(OsString::from))
    }

    #[test]
    fn window_args_round_trip() {
        for args in [
            WindowArgs::default(),
            WindowArgs {
                start: Some("/Users/alp/My Files".into()),
                position: Some([120.5, 80.0]),
                secondary: true,
            },
            WindowArgs {
                start: Some("-dash/dir".into()),
                secondary: true,
                ..WindowArgs::default()
            },
            WindowArgs {
                position: Some([-30.0, 0.0]),
                ..WindowArgs::default()
            },
        ] {
            assert_eq!(WindowArgs::parse(args.to_args()), args, "{args:?}");
        }
    }

    #[test]
    fn a_plain_folder_argument_still_works_as_before() {
        assert_eq!(
            parse(&["/tmp/x"]),
            WindowArgs {
                start: Some("/tmp/x".into()),
                ..WindowArgs::default()
            }
        );
        assert_eq!(parse(&[]), WindowArgs::default());
    }

    #[test]
    fn stray_flags_and_bad_positions_are_ignored() {
        let parsed = parse(&["-psn_0_12345", "--nonsense", "--position=oops", "/tmp/x"]);
        assert_eq!(parsed.start, Some("/tmp/x".into()));
        assert_eq!(parsed.position, None);
        assert!(!parsed.secondary);
        assert_eq!(parse(&["--position=nan,1"]).position, None);
        assert_eq!(parse(&["--position=1,2,3"]).position, None);
    }
}
