//! A platform double for tests: real directory listings, everything else inert.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use explore_core::dnd::DropEffects;
use explore_core::entry::{EntryFlags, FileEntry, read_dir_with};
use explore_platform::{
    CommandDone, CommandSpec, DragEndCallback, HasWindowHandle, IconImage, IconSpec, Place, Places,
    Platform, PointerState, Result, TrashResult, Trashed, WatchHandle, WindowArgs,
};

/// One recorded `open_terminal` call: the directory, the requested app (if any), and its args.
pub type TerminalCall = (PathBuf, Option<String>, Vec<String>);

#[derive(Default)]
pub struct FakePlatform {
    /// Where `trash` moves things; without one, trashing fails.
    pub bin: Mutex<Option<PathBuf>>,
    pub clipboard: Mutex<(Vec<PathBuf>, i64)>,
    /// What `clipboard_text` returns.
    pub text: Mutex<Option<String>>,
    /// What `pointer_state` reports (the cursor position during an external drag).
    pub pointer: Mutex<Option<PointerState>>,
    /// Paths of each native drag started, and the callback to end the latest one.
    pub drag_outs: Mutex<Vec<Vec<PathBuf>>>,
    pub drag_end: Mutex<Option<DragEndCallback>>,
    /// Records of the OS-level actions the UI asked for.
    pub revealed: Mutex<Vec<PathBuf>>,
    /// Each "Open terminal" call: the directory, the requested app (if any), and its args.
    pub terminals: Mutex<Vec<TerminalCall>>,
    /// New windows asked for (each would be another copy of the app).
    pub new_windows: Mutex<Vec<WindowArgs>>,
    /// When set, opening a new window "fails" with this reason.
    pub new_window_error: Mutex<Option<String>>,
    /// Commands started by user-defined menu entries.
    pub commands: Mutex<Vec<CommandSpec>>,
    /// When set, every command "fails" with this reason.
    pub command_error: Mutex<Option<String>>,
    pub opened_with: Mutex<Vec<(PathBuf, PathBuf)>>,
    pub quick_looks: Mutex<Vec<Vec<PathBuf>>>,
    /// Flips `supports_quick_look` to `false`, simulating a platform with no Quick Look
    /// equivalent (the default, `false`, keeps existing tests' assumption that it works).
    pub quick_look_unsupported: Mutex<bool>,
    /// Flips `icons_may_load_in_background` to `true`, simulating Windows/Linux (the
    /// default, `false`, matches macOS and keeps existing tests' assumption that
    /// `icon`/`thumbnail` resolve synchronously within the same frame).
    pub icons_may_load_in_background: Mutex<bool>,
    /// What `icon`/`thumbnail` return; `None` (the default) means "no icon".
    pub icon_image: Mutex<Option<IconImage>>,
    pub opened: Mutex<Vec<PathBuf>>,
    pub watchers: Mutex<Vec<Arc<dyn Fn() + Send + Sync>>>,
    /// What `config_dir` returns, for tests that read or write config files.
    pub config: Mutex<Option<PathBuf>>,
}

impl FakePlatform {
    /// Pretend the OS reported a change in the watched directory.
    pub fn fire_watchers(&self) {
        for w in self.watchers.lock().unwrap().iter() {
            w();
        }
    }
}

impl Platform for FakePlatform {
    fn read_dir(&self, dir: &Path) -> io::Result<Vec<FileEntry>> {
        // Like macOS: an `.app` is a package, a folder that opens as a single item.
        read_dir_with(dir, &|path, _| EntryFlags {
            package: path.extension().is_some_and(|e| e == "app"),
            ..EntryFlags::default()
        })
    }

    fn places(&self) -> Places {
        Places {
            favorites: vec![Place {
                name: "Home".into(),
                path: "/home".into(),
            }],
            locations: vec![],
            home: "/home".into(),
        }
    }

    fn open(&self, path: &Path) -> Result<()> {
        self.opened.lock().unwrap().push(path.to_path_buf());
        Ok(())
    }

    fn icon(&self, _: &IconSpec, _: u32) -> Option<IconImage> {
        self.icon_image.lock().unwrap().clone()
    }

    fn trash(&self, paths: &[PathBuf]) -> TrashResult {
        let mut result = TrashResult::default();
        let bin = self.bin.lock().unwrap().clone();
        for p in paths {
            let moved = bin.as_ref().ok_or("no trash").and_then(|b| {
                let to = explore_core::ops::unique_dest(b, p.file_name().unwrap());
                std::fs::rename(p, &to)
                    .map(|()| to)
                    .map_err(|_| "rename failed")
            });
            match moved {
                Ok(trashed) => result.trashed.push(Trashed {
                    original: p.clone(),
                    trashed,
                }),
                Err(why) => result.failed.push((p.clone(), why.to_string())),
            }
        }
        result
    }

    fn clipboard_set_files(&self, paths: &[PathBuf]) -> Result<()> {
        let mut c = self.clipboard.lock().unwrap();
        c.0 = paths.to_vec();
        c.1 += 1;
        Ok(())
    }

    fn clipboard_files(&self) -> Vec<PathBuf> {
        self.clipboard.lock().unwrap().0.clone()
    }

    fn clipboard_text(&self) -> Option<String> {
        self.text.lock().unwrap().clone()
    }

    fn clipboard_change_count(&self) -> i64 {
        self.clipboard.lock().unwrap().1
    }

    fn config_dir(&self) -> PathBuf {
        (self.config.lock().unwrap().clone())
            .unwrap_or_else(|| std::env::temp_dir().join("explore-fake-config"))
    }

    fn system_fonts(&self) -> Vec<explore_platform::FontFile> {
        Vec::new()
    }

    fn thumbnail(&self, _: &Path, _: u32) -> Option<IconImage> {
        self.icon_image.lock().unwrap().clone()
    }

    fn icons_may_load_in_background(&self) -> bool {
        *self.icons_may_load_in_background.lock().unwrap()
    }

    fn reveal(&self, path: &Path) -> Result<()> {
        self.revealed.lock().unwrap().push(path.to_path_buf());
        Ok(())
    }

    fn open_with_apps(&self, _: &Path) -> Vec<explore_platform::AppInfo> {
        vec![
            explore_platform::AppInfo {
                name: "TextEdit".into(),
                path: "/Applications/TextEdit.app".into(),
                is_default: true,
            },
            explore_platform::AppInfo {
                name: "Preview".into(),
                path: "/Applications/Preview.app".into(),
                is_default: false,
            },
        ]
    }

    fn open_with(&self, path: &Path, app: &Path) -> Result<()> {
        self.opened_with
            .lock()
            .unwrap()
            .push((path.to_path_buf(), app.to_path_buf()));
        Ok(())
    }

    fn open_terminal(&self, dir: &Path, app: Option<&str>, args: &[String]) -> Result<()> {
        self.terminals.lock().unwrap().push((
            dir.to_path_buf(),
            app.map(String::from),
            args.to_vec(),
        ));
        Ok(())
    }

    fn open_new_window(&self, args: &WindowArgs) -> Result<()> {
        if let Some(reason) = self.new_window_error.lock().unwrap().clone() {
            return Err(explore_platform::PlatformError::Open {
                path: args.start.clone().unwrap_or_default(),
                reason,
            });
        }
        self.new_windows.lock().unwrap().push(args.clone());
        Ok(())
    }

    fn run_command(&self, spec: CommandSpec, done: CommandDone) {
        let result = match self.command_error.lock().unwrap().clone() {
            Some(reason) => Err(explore_platform::PlatformError::Command {
                command: spec.program.clone(),
                reason,
            }),
            None => Ok(()),
        };
        self.commands.lock().unwrap().push(spec);
        done(result);
    }

    fn quick_look(&self, paths: &[PathBuf]) -> Result<explore_platform::QuickLookHandle> {
        self.quick_looks.lock().unwrap().push(paths.to_vec());
        Ok(explore_platform::QuickLookHandle::new(()))
    }

    fn supports_quick_look(&self) -> bool {
        !*self.quick_look_unsupported.lock().unwrap()
    }

    fn properties(&self, path: &Path) -> io::Result<explore_platform::Properties> {
        let meta = std::fs::metadata(path)?;
        Ok(explore_platform::Properties {
            name: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            path: path.to_path_buf(),
            is_dir: meta.is_dir(),
            is_package: false,
            is_symlink: false,
            symlink_target: None,
            hidden: false,
            size: meta.len(),
            created: meta.created().ok(),
            modified: meta.modified().ok(),
            accessed: None,
            permissions: "rw-r--r--".into(),
        })
    }

    fn same_volume(&self, _: &Path, _: &Path) -> bool {
        true
    }

    fn watch(&self, _: &Path, on_change: Arc<dyn Fn() + Send + Sync>) -> Result<WatchHandle> {
        self.watchers.lock().unwrap().push(on_change);
        Ok(WatchHandle::new(()))
    }

    fn start_drag_out(
        &self,
        _: &dyn HasWindowHandle,
        paths: &[PathBuf],
        _: DropEffects,
        on_end: DragEndCallback,
    ) -> Result<()> {
        self.drag_outs.lock().unwrap().push(paths.to_vec());
        *self.drag_end.lock().unwrap() = Some(on_end);
        Ok(())
    }

    fn pointer_state(&self, _: &dyn HasWindowHandle) -> Option<PointerState> {
        *self.pointer.lock().unwrap()
    }
}
