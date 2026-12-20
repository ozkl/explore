//! The egui front end. Depends on `explore-core` and the `Platform` trait only; it
//! must never reference an OS-specific crate.

use std::sync::Arc;

mod actions;
mod address;
mod app;
mod background_load;
mod bar;
mod browser;
mod commands;
mod details;
mod dialogs;
mod dnd;
mod drag;
mod fonts;
mod grid;
mod icons;
mod jobs;
mod keys;
mod menu;
mod navtree;
mod preview;
mod properties;
mod search_box;
mod settings_window;
mod shortcut_label;
mod subdirs;
mod tabs;
#[cfg(test)]
mod testing;
mod text_menu;

pub use app::ExploreApp;

/// Wakes the UI from a worker thread.
pub type Repaint = Arc<dyn Fn() + Send + Sync>;
