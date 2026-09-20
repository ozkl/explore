//! The Properties window: details about one item, with a folder's contents counted in the
//! background so a big folder never freezes the window.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};

use eframe::egui::{self, Grid, Id, RichText};
use explore_core::entry::{EntryKind, type_label};
use explore_core::nav::format_size;
use explore_core::ops::{TreeStats, tree_stats};
use explore_platform::{IconSpec, Platform, Properties};

use crate::Repaint;
use crate::details::modified_text;
use crate::icons::{self, IconCache};

pub struct PropertiesWindow {
    id: Id,
    props: Properties,
    kind: String,
    /// What a folder contains, once counted.
    stats: Option<TreeStats>,
    counting: Option<Receiver<TreeStats>>,
    cancel: Arc<AtomicBool>,
}

impl PropertiesWindow {
    pub fn new(platform: &dyn Platform, path: &Path, repaint: Repaint) -> io::Result<Self> {
        let props = platform.properties(path)?;
        let kind = type_label(
            &props.name,
            if props.is_dir {
                EntryKind::Dir
            } else {
                EntryKind::File
            },
            props.is_package,
        );
        let cancel = Arc::new(AtomicBool::new(false));
        let counting = props.is_dir.then(|| {
            let (tx, rx) = mpsc::channel();
            let (path, cancel) = (path.to_path_buf(), cancel.clone());
            std::thread::spawn(move || {
                let _ = tx.send(tree_stats(&path, &cancel));
                repaint();
            });
            rx
        });
        Ok(Self {
            id: Id::new(("properties", path.to_path_buf())),
            props,
            kind,
            stats: None,
            counting,
            cancel,
        })
    }

    pub fn path(&self) -> &Path {
        &self.props.path
    }

    /// Draw the window; returns false once the user closes it.
    pub fn show(&mut self, ctx: &egui::Context, icons: &mut IconCache) -> bool {
        if let Some(rx) = &self.counting
            && let Ok(stats) = rx.try_recv()
        {
            self.stats = Some(stats);
            self.counting = None;
        }
        let mut open = true;
        let p = &self.props;
        egui::Window::new(format!("{} Properties", p.name))
            .id(self.id)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(360.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let icon = icons.get(ctx, &IconSpec::Path(p.path.clone()), 40.0);
                    icons::draw(ui, icon, 40.0);
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&p.name).strong().size(16.0));
                        ui.weak(&self.kind);
                    });
                });
                ui.separator();
                Grid::new("properties-grid")
                    .num_columns(2)
                    .spacing([16.0, 6.0])
                    .show(ui, |ui| {
                        row(
                            ui,
                            "Location",
                            &p.path
                                .parent()
                                .map_or(String::new(), |d| d.display().to_string()),
                        );
                        if p.is_dir {
                            let size = match (&self.stats, &self.counting) {
                                (Some(s), _) => format!(
                                    "{} ({} bytes)",
                                    format_size(s.bytes),
                                    thousands(s.bytes)
                                ),
                                (None, Some(_)) => "Calculating…".to_owned(),
                                (None, None) => String::new(),
                            };
                            row(ui, "Size", &size);
                            if let Some(s) = &self.stats {
                                row(
                                    ui,
                                    "Contains",
                                    &format!(
                                        "{} files, {} folders",
                                        thousands(s.files),
                                        thousands(s.folders)
                                    ),
                                );
                            }
                        } else {
                            row(
                                ui,
                                "Size",
                                &format!("{} ({} bytes)", format_size(p.size), thousands(p.size)),
                            );
                        }
                        row(ui, "Created", &modified_text(p.created));
                        row(ui, "Modified", &modified_text(p.modified));
                        row(ui, "Accessed", &modified_text(p.accessed));
                        if !p.permissions.is_empty() {
                            row(ui, "Permissions", &p.permissions);
                        }
                        if let Some(target) = &p.symlink_target {
                            row(ui, "Link to", &target.display().to_string());
                        }
                        if p.hidden {
                            row(ui, "Hidden", "Yes");
                        }
                    });
            });
        open
    }
}

impl Drop for PropertiesWindow {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

fn row(ui: &mut egui::Ui, label: &str, value: &str) {
    ui.label(RichText::new(label).weak());
    ui.add(egui::Label::new(value).wrap());
    ui.end_row();
}

/// `1234567` -> `1,234,567`.
fn thousands(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakePlatform;

    #[test]
    fn thousands_separators() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(999), "999");
        assert_eq!(thousands(1000), "1,000");
        assert_eq!(thousands(1_234_567), "1,234,567");
    }

    #[test]
    fn a_folder_is_counted_in_the_background() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("a.txt"), "abc").unwrap();
        std::fs::write(dir.path().join("sub/b.txt"), "de").unwrap();
        let mut w =
            PropertiesWindow::new(&FakePlatform::default(), dir.path(), Arc::new(|| {})).unwrap();
        let start = std::time::Instant::now();
        while w.stats.is_none() {
            if let Some(rx) = &w.counting
                && let Ok(s) = rx.try_recv()
            {
                w.stats = Some(s);
            }
            assert!(start.elapsed().as_secs() < 5, "timed out");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let s = w.stats.unwrap();
        assert_eq!((s.files, s.folders, s.bytes), (2, 1, 5));
    }

    #[test]
    fn a_missing_item_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(
            PropertiesWindow::new(
                &FakePlatform::default(),
                &dir.path().join("nope"),
                Arc::new(|| {})
            )
            .is_err()
        );
    }
}
