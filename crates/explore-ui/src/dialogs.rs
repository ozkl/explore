//! Modal questions and the progress window for long operations.

use std::time::Duration;

use eframe::egui::{self, Align2, Id, Modal, ProgressBar};
use explore_core::nav::format_size;
use explore_core::ops::Resolution;

use crate::actions::Actions;
use crate::details::modified_text;

/// Operations faster than this never flash a progress window.
const PROGRESS_DELAY: Duration = Duration::from_millis(400);

pub fn show(ctx: &egui::Context, actions: &mut Actions) {
    show_after(ctx, actions, PROGRESS_DELAY);
}

/// [`show`] with a chosen delay before the progress window appears (tests use zero).
pub(crate) fn show_after(ctx: &egui::Context, actions: &mut Actions, progress_delay: Duration) {
    progress(ctx, actions, progress_delay);
    conflict(ctx, actions);
    confirm_delete(ctx, actions);
}

fn progress(ctx: &egui::Context, actions: &mut Actions, delay: Duration) {
    let Some(active) = actions.jobs.active() else {
        return;
    };
    if active.conflict.is_some() {
        return;
    }
    let waited = active.started.elapsed();
    if waited < delay {
        ctx.request_repaint_after(delay - waited);
        return;
    }
    let p = &active.progress;
    let fraction = if p.bytes_total > 0 {
        p.bytes_done as f32 / p.bytes_total as f32
    } else if p.items_total > 0 {
        p.items_done as f32 / p.items_total as f32
    } else {
        0.0
    };
    let detail = format!(
        "{} of {} items  ·  {} of {}",
        p.items_done.min(p.items_total),
        p.items_total,
        format_size(p.bytes_done),
        format_size(p.bytes_total),
    );
    let (title, current) = (active.title.clone(), p.current.clone());
    let mut cancel = false;
    egui::Window::new(title)
        .id(Id::new("job-progress"))
        .collapsible(false)
        .resizable(false)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.set_min_width(340.0);
            ui.add(ProgressBar::new(fraction).show_percentage());
            ui.add_space(4.0);
            ui.add(egui::Label::new(current).truncate());
            ui.weak(detail);
            ui.add_space(6.0);
            cancel = ui.button("Cancel").clicked();
        });
    if cancel {
        actions.jobs.cancel();
    }
}

fn conflict(ctx: &egui::Context, actions: &mut Actions) {
    let Some(active) = actions.jobs.active_mut() else {
        return;
    };
    let Some(pending) = active.conflict.as_mut() else {
        return;
    };

    let c = pending.conflict.clone();
    let name = c
        .dest
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let mut answer = None;
    Modal::new(Id::new("conflict")).show(ctx, |ui| {
        ui.set_width(380.0);
        ui.heading("An item with this name already exists");
        ui.add_space(6.0);
        ui.label(format!("\"{name}\" is already in the destination folder."));
        ui.add_space(8.0);
        egui::Grid::new("conflict-grid")
            .num_columns(3)
            .spacing([16.0, 4.0])
            .show(ui, |ui| {
                ui.label("");
                ui.strong("Size");
                ui.strong("Modified");
                ui.end_row();
                ui.label("Existing");
                ui.label(format_size(c.dest_size));
                ui.label(modified_text(c.dest_modified));
                ui.end_row();
                ui.label("Incoming");
                ui.label(format_size(c.src_size));
                ui.label(modified_text(c.src_modified));
                ui.end_row();
            });
        ui.add_space(8.0);
        ui.checkbox(
            &mut pending.apply_to_all,
            "Do this for all remaining conflicts",
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui
                .add_enabled(c.replaceable, egui::Button::new("Replace"))
                .clicked()
            {
                answer = Some(Resolution::Replace);
            }
            if ui.button("Keep both").clicked() {
                answer = Some(Resolution::KeepBoth);
            }
            if ui.button("Skip").clicked() {
                answer = Some(Resolution::Skip);
            }
            if ui.button("Cancel").clicked() {
                answer = Some(Resolution::Cancel);
            }
        });
    });
    if let Some(resolution) = answer {
        actions.jobs.answer_conflict(resolution);
    }
}

fn confirm_delete(ctx: &egui::Context, actions: &mut Actions) {
    let Some(paths) = actions.confirm_delete.as_ref() else {
        return;
    };
    let what = match paths.as_slice() {
        [one] => format!(
            "\"{}\"",
            one.file_name().unwrap_or_default().to_string_lossy()
        ),
        many => format!("these {} items", many.len()),
    };
    let (mut delete, mut cancel) = (false, false);
    Modal::new(Id::new("confirm-delete")).show(ctx, |ui| {
        ui.set_width(360.0);
        ui.heading("Delete permanently?");
        ui.add_space(6.0);
        ui.label(format!(
            "{what} will be deleted immediately. This can't be undone."
        ));
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            delete = ui.button("Delete").clicked();
            cancel = ui.button("Cancel").clicked();
        });
    });
    if delete {
        actions.confirm_permanent_delete();
    } else if cancel || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        actions.confirm_delete = None;
    }
}
