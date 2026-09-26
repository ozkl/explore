//! Linux implementation of [`explore_platform::Platform`].
//!
//! The crate is empty on other targets so the workspace still builds everywhere.
#![cfg(target_os = "linux")]

mod clipboard;
mod desktop;
mod dnd_in;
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
    IconSpec, Places, Platform, PlatformError, PointerState, Properties, QuickLookHandle, Result,
    TrashResult, WatchHandle, WindowArgs,
};

#[derive(Debug, Default)]
pub struct LinuxPlatform;

impl LinuxPlatform {
    pub fn new() -> Self {
        Self
    }
}

impl Platform for LinuxPlatform {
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

    /// Not implemented yet. Unlike Windows (`DoDragDrop` does the protocol work; a
    /// source only has to answer a couple of callbacks — see the Windows platform's
    /// `dnd_out.rs`), X11 has no equivalent: XDND is purely a client-side convention
    /// with no OS-provided state machine, and Wayland's `wl_data_device` is a different
    /// protocol again. Either is a standalone project, not attempted here. The UI
    /// degrades gracefully to a status-bar notice when this fails.
    fn start_drag_out(
        &self,
        _window: &dyn HasWindowHandle,
        _paths: &[PathBuf],
        _allowed: DropEffects,
        _on_end: DragEndCallback,
    ) -> Result<()> {
        Err(PlatformError::Drag(
            "native drag-out isn't implemented on Linux yet".into(),
        ))
    }

    fn pointer_state(&self, window: &dyn HasWindowHandle) -> Option<PointerState> {
        dnd_in::pointer_state(window)
    }
}
