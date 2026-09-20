//! The preview pane: a big picture or icon, the item's facts, and the start of a text file.

use std::path::PathBuf;
use std::time::SystemTime;

use eframe::egui::{self, RichText, ScrollArea};
use explore_core::nav::format_size;
use explore_core::preview::{TextPreview, text_preview};
use explore_platform::{IconSpec, Platform};

use crate::browser::Browser;
use crate::details::modified_text;
use crate::icons::{self, IconCache, ThumbCache, spec_for};
use crate::text_menu;

/// How much of a text file is shown.
const TEXT_BYTES: usize = 16 * 1024;

#[derive(Default)]
pub struct PreviewPane {
    /// What `text` was loaded for.
    loaded: Option<(PathBuf, Option<SystemTime>)>,
    text: Option<TextPreview>,
}

impl PreviewPane {
    /// The text being shown, for tests.
    #[cfg(test)]
    pub fn loaded_text(&self) -> Option<&str> {
        self.text.as_ref().map(|t| t.text.as_str())
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        browser: &Browser,
        icons: &mut IconCache,
        thumbs: &mut ThumbCache,
        platform: &dyn Platform,
    ) {
        let ctx = ui.ctx().clone();
        let picked = browser.selected_entries();
        match picked.as_slice() {
            [] => {
                self.loaded = None;
                ui.add_space(24.0);
                ui.vertical_centered(|ui| ui.weak("Select a file to preview"));
            }
            [one] => {
                let key = (one.path.clone(), one.modified);
                if self.loaded.as_ref() != Some(&key) {
                    // A small read on the UI thread, once per selected file.
                    self.text = (!one.is_folder() && !one.is_package && !one.is_image())
                        .then(|| text_preview(&one.path, TEXT_BYTES).ok().flatten())
                        .flatten();
                    self.loaded = Some(key);
                }
                ui.vertical_centered(|ui| {
                    ui.add_space(12.0);
                    match thumbs.get(&ctx, one, 240.0) {
                        Some((id, size)) => {
                            let scale = (240.0 / size.x.max(size.y)).min(1.0);
                            ui.add(egui::Image::new(egui::load::SizedTexture::new(
                                id,
                                size * scale,
                            )));
                        }
                        None => {
                            let id = icons.get(&ctx, &spec_for(one), 96.0);
                            icons::draw(ui, id, 96.0);
                        }
                    }
                    ui.add_space(8.0);
                    ui.label(RichText::new(&one.name).strong().size(15.0));
                    ui.weak(one.type_label());
                });
                ui.add_space(8.0);
                if !one.is_folder() {
                    ui.label(format!("Size: {}", format_size(one.size)));
                }
                ui.label(format!("Modified: {}", modified_text(one.modified)));
                if let Some(text) = &self.text {
                    ui.separator();
                    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                        // A read-only text box: selectable like any text, with the same menu.
                        let id = egui::Id::new("preview-text");
                        let mut shown: &str = &text.text;
                        let response = ui.add(
                            egui::TextEdit::multiline(&mut shown)
                                .id(id)
                                .font(egui::FontId::monospace(11.5))
                                .frame(egui::Frame::NONE)
                                .desired_width(f32::INFINITY),
                        );
                        let mut copy = text.text.clone(); // the menu never modifies it
                        text_menu::attach(
                            &ctx,
                            &response,
                            id,
                            &mut copy,
                            text_menu::Field {
                                editable: false,
                                single_line: false,
                            },
                            platform,
                        );
                        if text.truncated {
                            ui.weak("…");
                        }
                    });
                }
            }
            many => {
                self.loaded = None;
                let bytes: u64 = many.iter().filter(|e| !e.is_folder()).map(|e| e.size).sum();
                ui.add_space(24.0);
                ui.vertical_centered(|ui| {
                    let id = icons.get(&ctx, &IconSpec::Folder, 64.0);
                    icons::draw(ui, id, 64.0);
                    ui.label(format!("{} items selected", many.len()));
                    if bytes > 0 {
                        ui.weak(format_size(bytes));
                    }
                });
            }
        }
    }
}
