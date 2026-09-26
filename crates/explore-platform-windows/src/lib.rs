//! Windows implementation of [`explore_platform::Platform`].
//!
//! The crate is empty on other targets so the workspace still builds everywhere.
#![cfg(target_os = "windows")]

mod apps;
mod clipboard;
mod dnd_in;
mod dnd_out;
mod fs;
mod icons;
mod places;
mod system;
mod trash;
mod watch;

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use explore_core::dnd::DropEffects;
use explore_core::entry::FileEntry;
use explore_platform::{
    AppInfo, CommandDone, CommandSpec, DragEndCallback, FontFile, HasWindowHandle, IconImage,
    IconSpec, Places, Platform, PointerState, Properties, QuickLookHandle, Result, TrashResult,
    WatchHandle, WindowArgs,
};

#[derive(Debug, Default)]
pub struct WindowsPlatform;

impl WindowsPlatform {
    pub fn new() -> Self {
        Self
    }
}

impl Platform for WindowsPlatform {
    fn read_dir(&self, dir: &Path) -> io::Result<Vec<FileEntry>> {
        fs::read_dir(dir)
    }

    fn places(&self) -> Places {
        places::places()
    }

    fn open(&self, path: &Path) -> Result<()> {
        system::open(path)
    }

    fn icon(&self, spec: &IconSpec, px: u32) -> Option<IconImage> {
        icons::icon(spec, px)
    }

    fn trash(&self, paths: &[PathBuf]) -> TrashResult {
        trash::trash(paths)
    }

    fn clipboard_set_files(&self, paths: &[PathBuf]) -> Result<()> {
        clipboard::set_files(paths)
    }

    fn clipboard_files(&self) -> Vec<PathBuf> {
        clipboard::files()
    }

    fn clipboard_text(&self) -> Option<String> {
        clipboard::text()
    }

    fn clipboard_change_count(&self) -> i64 {
        clipboard::change_count()
    }

    fn config_dir(&self) -> PathBuf {
        system::config_dir()
    }

    fn system_fonts(&self) -> Vec<FontFile> {
        system::system_fonts()
    }

    fn thumbnail(&self, path: &Path, px: u32) -> Option<IconImage> {
        icons::thumbnail(path, px)
    }

    fn icons_may_load_in_background(&self) -> bool {
        true
    }

    fn reveal(&self, path: &Path) -> Result<()> {
        system::reveal(path)
    }

    fn open_with_apps(&self, path: &Path) -> Vec<AppInfo> {
        system::open_with_apps(path)
    }

    fn open_with(&self, path: &Path, app: &Path) -> Result<()> {
        system::open_with(path, app)
    }

    fn open_terminal(&self, dir: &Path, app: Option<&str>, args: &[String]) -> Result<()> {
        system::open_terminal(dir, app, args)
    }

    fn open_new_window(&self, args: &WindowArgs) -> Result<()> {
        system::open_new_window(args)
    }

    fn run_command(&self, spec: CommandSpec, done: CommandDone) {
        system::run_command(spec, done);
    }

    fn quick_look(&self, paths: &[PathBuf]) -> Result<QuickLookHandle> {
        system::quick_look(paths)
    }

    fn supports_quick_look(&self) -> bool {
        false
    }

    fn properties(&self, path: &Path) -> io::Result<Properties> {
        system::properties(path)
    }

    fn same_volume(&self, a: &Path, b: &Path) -> bool {
        fs::same_volume(a, b)
    }

    fn watch(&self, dir: &Path, on_change: Arc<dyn Fn() + Send + Sync>) -> Result<WatchHandle> {
        watch::watch(dir, on_change)
    }

    fn start_drag_out(
        &self,
        window: &dyn HasWindowHandle,
        paths: &[PathBuf],
        allowed: DropEffects,
        on_end: DragEndCallback,
    ) -> Result<()> {
        dnd_out::start_drag_out(window, paths, allowed, on_end)
    }

    fn pointer_state(&self, window: &dyn HasWindowHandle) -> Option<PointerState> {
        dnd_in::pointer_state(window)
    }
}
