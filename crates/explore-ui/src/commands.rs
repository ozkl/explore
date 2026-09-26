//! Runs the user's "Extra" commands and collects their failures. No egui.

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};

use explore_core::context_menu::ExtraItem;
use explore_platform::{CommandSpec, Platform};

use crate::Repaint;

pub struct CommandRunner {
    platform: Arc<dyn Platform>,
    repaint: Repaint,
    tx: Sender<String>,
    rx: Receiver<String>,
}

impl CommandRunner {
    pub fn new(platform: Arc<dyn Platform>, repaint: Repaint) -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            platform,
            repaint,
            tx,
            rx,
        }
    }

    /// Start `item` on `path`. It runs in the item's folder (or, for a file, the folder
    /// holding it); a failure shows up later in [`poll`](Self::poll).
    pub fn run(&self, item: &ExtraItem, path: &Path) {
        let cwd = if path.is_dir() {
            path.to_path_buf()
        } else {
            path.parent().unwrap_or(Path::new("/")).to_path_buf()
        };
        let spec = CommandSpec {
            program: item.command.clone(),
            args: item.expand_args(path),
            cwd,
        };
        let (tx, repaint, name) = (
            self.tx.clone(),
            self.repaint.clone(),
            item.display_name(path),
        );
        self.platform.run_command(
            spec,
            Box::new(move |result| {
                if let Err(e) = result {
                    let _ = tx.send(format!("“{name}” failed: {e}"));
                    repaint();
                }
            }),
        );
    }

    /// Failures reported since the last call, worded for the status bar.
    pub fn poll(&self) -> Vec<String> {
        self.rx.try_iter().collect()
    }
}
