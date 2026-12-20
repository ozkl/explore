//! The Settings window (⌘,). It has sections down its left side: the user's own right-click
//! entries, which live in `context-menu.json`, and the terminal that "Open terminal here"
//! starts, which is the `terminal` key of `settings.json`.
//!
//! The terminal page only hands the app a new value on Apply; the app keeps it and, if it is
//! the window that saves settings, writes it with the rest. For the right-click entries the
//! file stays the single source of truth: the window reads it when opened and writes it
//! on Save (`explore_core::context_menu_edit` does both, and keeps whatever it doesn't
//! understand). The menu already re-reads the file when it changes, so a save shows up on the
//! next right-click. Unlike `settings.json`, which only the first window writes because it is
//! saved continuously, this file is written only when the user presses Save, so any window may
//! do it; a save that would overwrite a change made elsewhere since the window read the file
//! asks first.

use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align, Id, Layout, RichText, ScrollArea, TextEdit,
    text::{CCursor, CCursorRange},
    vec2,
};
use explore_core::context_menu_edit::{
    Document, Entry, Group, PLACEHOLDERS, Row, Target, format_extensions, parse_extensions,
    templates,
};
use explore_core::settings::{TerminalConfig, terminal_presets};
use explore_platform::Platform;

use crate::shortcut_label::sc;
use crate::text_menu;

const LIST_WIDTH: f32 = 230.0;
const SECTIONS_WIDTH: f32 = 130.0;
/// The entry form is never laid out narrower than this.
const DETAIL_MIN_WIDTH: f32 = 470.0;

/// The pages of the window. Add a variant, a label and an arm in `SettingsWindow::show` for
/// each new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    ContextMenu,
    Terminal,
}

impl Section {
    const ALL: [Section; 2] = [Section::ContextMenu, Section::Terminal];

    fn label(self) -> &'static str {
        match self {
            Section::ContextMenu => "Right-click menu",
            Section::Terminal => "Terminal",
        }
    }
}

/// What a frame of the window leaves for the app.
pub struct Shown {
    /// False once the window is closed.
    pub open: bool,
    /// The terminal setting, if the user just applied a new one (`Some(None)` = back to the
    /// system's own terminal).
    pub terminal: Option<Option<TerminalConfig>>,
}

pub struct SettingsWindow {
    section: Section,
    context_menu: ContextMenuEditor,
    terminal: TerminalEditor,
    /// The last click was inside the window, so the keyboard is the window's and not the
    /// file list's (Delete must not trash the selected files behind it).
    has_keyboard: bool,
    /// The user asked to close with unsaved changes and hasn't answered yet.
    closing: bool,
}

impl SettingsWindow {
    /// `context_menu_path` is where `context-menu.json` lives; `None` when this session has
    /// no config folder (then nothing can be saved). `terminal` is the setting in use, and
    /// `persists` whether this window is the one that saves `settings.json`.
    pub fn new(
        context_menu_path: Option<PathBuf>,
        terminal: Option<TerminalConfig>,
        persists: bool,
    ) -> Self {
        Self {
            section: Section::ContextMenu,
            context_menu: ContextMenuEditor::new(context_menu_path),
            terminal: TerminalEditor::new(terminal, persists),
            has_keyboard: true,
            closing: false,
        }
    }

    pub fn has_keyboard(&self) -> bool {
        self.has_keyboard
    }

    /// Ask to close: at once if nothing is unsaved, otherwise after the user answers.
    /// Returns true if the window should go away now.
    pub fn request_close(&mut self) -> bool {
        if self.context_menu.is_dirty() || self.terminal.is_dirty() {
            self.closing = true;
            self.has_keyboard = true;
            false
        } else {
            true
        }
    }

    /// Save what is unsaved on every page; false (and that page is shown) if one couldn't be.
    fn save_all(&mut self) -> bool {
        if self.context_menu.is_dirty() && !self.context_menu.save(false) {
            self.section = Section::ContextMenu;
            return false;
        }
        if self.terminal.is_dirty() && !self.terminal.apply() {
            self.section = Section::Terminal;
            return false;
        }
        true
    }

    /// Draw the window.
    pub fn show(&mut self, ctx: &egui::Context, platform: &dyn Platform, home: &Path) -> Shown {
        let screen = ctx.content_rect();
        let size = vec2(
            (screen.width() - 40.0).clamp(300.0, 900.0),
            (screen.height() - 150.0).clamp(200.0, 680.0),
        );
        let mut open = true;
        let mut close_now = false;
        let shown = egui::Window::new("Settings")
            .id(Id::new("settings-window"))
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_pos(screen.center() - size / 2.0)
            .show(ctx, |ui| {
                ui.set_width(size.x);
                ui.set_height(size.y);
                if self.closing {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("You have unsaved changes.")
                                .color(ui.visuals().warn_fg_color),
                        );
                        if ui.button("Save and close").clicked() {
                            close_now = self.save_all();
                            self.closing = false;
                        }
                        if ui.button("Discard changes").clicked() {
                            close_now = true;
                        }
                        if ui.button("Keep editing").clicked() {
                            self.closing = false;
                        }
                    });
                    ui.separator();
                }
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        vec2(SECTIONS_WIDTH, ui.available_height()),
                        Layout::top_down_justified(Align::Min),
                        |ui| {
                            for section in Section::ALL {
                                // A dot marks a page with something unsaved on it.
                                let unsaved = match section {
                                    Section::ContextMenu => self.context_menu.is_dirty(),
                                    Section::Terminal => self.terminal.is_dirty(),
                                };
                                let label = match unsaved {
                                    true => format!("{}  •", section.label()),
                                    false => section.label().to_owned(),
                                };
                                if ui
                                    .selectable_label(self.section == section, label)
                                    .clicked()
                                {
                                    self.section = section;
                                }
                            }
                        },
                    );
                    ui.separator();
                    ui.vertical(|ui| match self.section {
                        Section::ContextMenu => self.context_menu.show(ui, platform, home),
                        Section::Terminal => self.terminal.show(ui, platform, home),
                    });
                });
            });
        // Whoever was clicked last has the keyboard.
        if let Some(shown) = &shown
            && let Some(pos) =
                ctx.input(|i| i.pointer.press_origin().filter(|_| i.pointer.any_pressed()))
        {
            self.has_keyboard = shown.response.rect.contains(pos);
        }
        Shown {
            open: !close_now && (open || !self.request_close()),
            terminal: self.terminal.applied.take(),
        }
    }

    #[cfg(test)]
    pub(crate) fn terminal_editor(&mut self) -> &mut TerminalEditor {
        &mut self.terminal
    }

    #[cfg(test)]
    pub(crate) fn editor(&mut self) -> &mut ContextMenuEditor {
        &mut self.context_menu
    }
}

/// A text field of the entry being edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum FieldKey {
    Extensions,
    Name,
    Command,
    Arg(usize),
}

struct Status {
    text: String,
    is_error: bool,
}

/// Something to do to the selected row once the frame's drawing is over.
enum RowOp {
    Duplicate,
    Delete,
    Move(isize),
}

pub(crate) struct ContextMenuEditor {
    path: Option<PathBuf>,
    doc: Document,
    /// The rows as last read or saved, to tell whether anything is unsaved.
    saved_rows: Vec<Row>,
    selected: Option<usize>,
    /// Changes with every selection, and is part of the text fields' ids: egui keeps a cursor
    /// and an undo history per field id, which must not carry over to another entry.
    serial: u64,
    /// The extensions field as typed ("png, jpg"); the entry holds the parsed list.
    extensions: String,
    /// The field that last had the cursor and where, for the placeholder buttons.
    last_field: Option<(FieldKey, usize)>,
    /// A field to give the keyboard to when it is next drawn, and where to put the cursor.
    focus: Option<(FieldKey, usize)>,
    status: Option<Status>,
    /// Save found the file changed since it was read, and is waiting for an answer.
    conflict: bool,
}

impl ContextMenuEditor {
    fn new(path: Option<PathBuf>) -> Self {
        let mut editor = Self {
            path,
            doc: Document::default(),
            saved_rows: Vec::new(),
            selected: None,
            serial: 0,
            extensions: String::new(),
            last_field: None,
            focus: None,
            status: None,
            conflict: false,
        };
        editor.load();
        editor
    }

    /// (Re)read the file, dropping any edits.
    fn load(&mut self) {
        self.status = None;
        self.conflict = false;
        self.doc = match self.path.as_deref().map(Document::load) {
            Some(Ok(doc)) => doc,
            Some(Err(e)) => {
                self.status = Some(Status {
                    text: format!("The file can't be read ({e})."),
                    is_error: true,
                });
                Document::default()
            }
            None => Document::default(),
        };
        self.saved_rows = self.doc.rows.clone();
        self.select((!self.doc.rows.is_empty()).then_some(0));
    }

    pub(crate) fn is_dirty(&self) -> bool {
        self.doc.rows != self.saved_rows
    }

    fn select(&mut self, index: Option<usize>) {
        self.selected = index;
        self.serial += 1;
        self.last_field = None;
        self.focus = None;
        self.extensions = match index.and_then(|i| self.doc.rows.get(i)).map(Row::target) {
            Some(Target::Extensions(exts)) => format_extensions(exts),
            _ => String::new(),
        };
    }

    #[cfg(test)]
    pub(crate) fn field_id(&self, key: FieldKey) -> Id {
        field_id(ENTRY_FIELDS, self.serial, key)
    }

    /// Write the file. With `overwrite` unset, a file that changed since it was read isn't
    /// written: the user is asked instead. Returns whether it was saved.
    fn save(&mut self, overwrite: bool) -> bool {
        let Some(path) = self.path.clone() else {
            return false;
        };
        if !overwrite && self.doc.changed_on_disk(&path) {
            self.conflict = true;
            return false;
        }
        self.conflict = false;
        match self.doc.save(&path) {
            Ok(saved) => {
                self.saved_rows = self.doc.rows.clone();
                let mut text = "Saved. Right-click a file or folder to see the change.".to_owned();
                if let Some(backup) = saved.backup {
                    text.push_str(&format!(
                        " The previous file was kept as {}.",
                        backup.file_name().unwrap_or_default().to_string_lossy()
                    ));
                }
                self.status = Some(Status {
                    text,
                    is_error: false,
                });
                true
            }
            Err(e) => {
                self.status = Some(Status {
                    text: format!("Couldn't save: {e}"),
                    is_error: true,
                });
                false
            }
        }
    }

    fn add(&mut self, entry: Entry) {
        let index = self.doc.add(entry);
        self.select(Some(index));
        self.focus = Some((FieldKey::Name, usize::MAX));
        self.status = None;
    }

    fn show(&mut self, ui: &mut egui::Ui, platform: &dyn Platform, home: &Path) {
        ui.label(
            "Your own entries for the right-click menu. They appear in its Extra submenu and \
             run a command on the item you clicked.",
        );
        for note in &self.doc.notes {
            ui.label(RichText::new(note).color(ui.visuals().warn_fg_color));
        }
        ui.add_space(4.0);

        let footer = 34.0;
        let body = vec2(
            ui.available_width(),
            (ui.available_height() - footer).max(80.0),
        );
        ui.allocate_ui_with_layout(body, Layout::left_to_right(Align::Min), |ui| {
            ui.allocate_ui_with_layout(
                vec2(LIST_WIDTH, body.y),
                Layout::top_down(Align::Min),
                |ui| self.list(ui),
            );
            ui.separator();
            ui.vertical(|ui| {
                // In a small window the form scrolls sideways too rather than being cut off;
                // otherwise it is as wide as the room there is, so long text wraps.
                let width = ui.available_width().max(DETAIL_MIN_WIDTH);
                ScrollArea::both()
                    .id_salt("settings-entry")
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        ui.set_max_width(width);
                        self.detail(ui, platform, home);
                    });
            });
        });
        ui.separator();
        self.footer(ui);
    }

    fn list(&mut self, ui: &mut egui::Ui) {
        let mut clicked = None;
        let warn = ui.visuals().warn_fg_color;
        ScrollArea::vertical()
            .id_salt("settings-entries")
            .auto_shrink(false)
            .max_height(ui.available_height() - 30.0)
            .show(ui, |ui| {
                ui.set_width(LIST_WIDTH - 12.0);
                if self.doc.rows.is_empty() {
                    ui.weak("No entries yet. Add one below.");
                }
                for group in Group::ALL {
                    let indices = self.doc.indices_in(group);
                    if indices.is_empty() {
                        continue;
                    }
                    ui.add_space(4.0);
                    ui.label(RichText::new(group.title()).small().strong());
                    for i in indices {
                        let (text, flagged) = match &self.doc.rows[i] {
                            Row::Entry(e) => {
                                let name = match e.name.trim() {
                                    "" => "(no name)",
                                    name => name,
                                };
                                let text = match &e.target {
                                    Target::Extensions(_) => {
                                        format!("{name}  ·  {}", e.target.summary())
                                    }
                                    _ => name.to_owned(),
                                };
                                (text, !e.issues().is_empty())
                            }
                            Row::Unreadable(_) => ("(can't be edited here)".to_owned(), true),
                        };
                        let mut label = RichText::new(text);
                        if flagged {
                            label = label.color(warn);
                        }
                        let row = ui.add(
                            egui::Button::selectable(self.selected == Some(i), label).truncate(),
                        );
                        if row.clicked() {
                            clicked = Some(i);
                        }
                    }
                }
            });
        if let Some(i) = clicked {
            self.select(Some(i));
        }

        let mut added = None;
        ui.menu_button("Add entry", |ui| {
            ui.set_min_width(220.0);
            if ui.button("Empty entry").clicked() {
                // Start in the same section as the entry being looked at.
                let target = match self.selected.and_then(|i| self.doc.rows.get(i)) {
                    Some(row) => match row.target() {
                        Target::Extensions(_) => Target::Extensions(Vec::new()),
                        other => other.clone(),
                    },
                    None => Target::AnyFile,
                };
                added = Some(Entry::new(target));
                ui.close();
            }
            ui.separator();
            ui.weak("Start from an example");
            for template in templates() {
                if ui
                    .button(template.title)
                    .on_hover_text(template.hint)
                    .clicked()
                {
                    added = Some(template.entry);
                    ui.close();
                }
            }
        });
        if let Some(entry) = added {
            self.add(entry);
        }
    }

    fn detail(&mut self, ui: &mut egui::Ui, platform: &dyn Platform, home: &Path) {
        let Some(index) = self.selected.filter(|&i| i < self.doc.rows.len()) else {
            ui.add_space(20.0);
            ui.weak("Choose an entry on the left, or add one.");
            return;
        };
        let mut op = None;
        let (can_up, can_down) = (self.doc.can_move(index, -1), self.doc.can_move(index, 1));
        match &mut self.doc.rows[index] {
            Row::Unreadable(unreadable) => {
                ui.label(format!(
                    "This entry can't be edited here: {}. It stays in the file as it is.",
                    unreadable.why
                ));
                ui.add_space(4.0);
                ui.label(RichText::new(unreadable.json()).monospace());
            }
            Row::Entry(entry) => {
                let mut fields = Fields {
                    scope: ENTRY_FIELDS,
                    serial: self.serial,
                    focus: self.focus.take(),
                    last: self.last_field,
                    platform,
                };

                form_row(ui, "Show for", |ui| {
                    let by_extension = matches!(entry.target, Target::Extensions(_));
                    ui.horizontal(|ui| {
                        if ui.radio(by_extension, "Files with extension").clicked() && !by_extension
                        {
                            entry.target = Target::Extensions(parse_extensions(&self.extensions));
                        }
                        ui.add_enabled_ui(by_extension, |ui| {
                            if fields.show(
                                ui,
                                FieldKey::Extensions,
                                &mut self.extensions,
                                "png, jpg",
                                150.0,
                            ) {
                                entry.target =
                                    Target::Extensions(parse_extensions(&self.extensions));
                            }
                        });
                    });
                    for (target, label, hint) in [
                        (
                            Target::AnyFile,
                            "Every file",
                            "Any file, whatever its extension. Not folders.",
                        ),
                        (Target::Folder, "Folders", "When you right-click a folder."),
                        (
                            Target::FolderBackground,
                            "Empty space inside a folder",
                            "When you right-click the background of the folder you are \
                                     in. The entry runs on that folder.",
                        ),
                    ] {
                        if ui
                            .radio(entry.target == target, label)
                            .on_hover_text(hint)
                            .clicked()
                        {
                            entry.target = target;
                        }
                    }
                });

                form_row(ui, "Name", |ui| {
                    fields.show(
                        ui,
                        FieldKey::Name,
                        &mut entry.name,
                        "What the menu shows",
                        320.0,
                    );
                });

                form_row(ui, "Command", |ui| {
                    fields.show(ui, FieldKey::Command, &mut entry.command, "code", 320.0);
                    ui.weak("A program's name (code, zip, open) or its full path.");
                });

                form_row(ui, "Arguments", |ui| {
                    argument_rows(ui, &mut fields, &mut entry.args)
                });

                form_row(ui, "Insert", |ui| {
                    if let Some(token) =
                        placeholder_buttons(ui, "in the name or an argument", &PLACEHOLDERS)
                    {
                        let at = insert_placeholder(
                            Some(&mut entry.name),
                            &mut entry.args,
                            fields.last,
                            token,
                        );
                        fields.focus = Some(at);
                        fields.last = Some(at);
                    }
                });

                self.focus = fields.focus;
                self.last_field = fields.last;

                ui.add_space(6.0);
                preview(ui, entry, home);
                let warn = ui.visuals().warn_fg_color;
                for issue in entry.issues() {
                    ui.label(RichText::new(issue).color(warn));
                }
            }
        }

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.button("Duplicate").clicked() {
                op = Some(RowOp::Duplicate);
            }
            if ui
                .add_enabled(can_up, egui::Button::new("Move up"))
                .on_hover_text("Earlier in the menu")
                .clicked()
            {
                op = Some(RowOp::Move(-1));
            }
            if ui
                .add_enabled(can_down, egui::Button::new("Move down"))
                .on_hover_text("Later in the menu")
                .clicked()
            {
                op = Some(RowOp::Move(1));
            }
            if ui.button("Delete entry").clicked() {
                op = Some(RowOp::Delete);
            }
        });

        // A change of target can move the row to another section; nothing to do for that, the
        // list is drawn from the rows each frame.
        match op {
            Some(RowOp::Duplicate) => {
                let copy = self.doc.duplicate(index);
                self.select(copy);
            }
            Some(RowOp::Move(delta)) => {
                // Same entry, same fields: keep the selection's ids (cursor, undo).
                self.selected = Some(self.doc.move_row(index, delta));
            }
            Some(RowOp::Delete) => {
                let group = self.doc.rows[index].target().group();
                self.doc.rows.remove(index);
                // Stay in the section: the entry that took its place, else the one before.
                let same = self.doc.indices_in(group);
                let next = same
                    .iter()
                    .copied()
                    .find(|&i| i >= index)
                    .or(same.last().copied())
                    .or((!self.doc.rows.is_empty()).then(|| index.min(self.doc.rows.len() - 1)));
                self.select(next);
            }
            None => {}
        }
        if op.is_some() {
            self.status = None;
        }
    }

    fn footer(&mut self, ui: &mut egui::Ui) {
        let dirty = self.is_dirty();
        if dirty && self.status.as_ref().is_some_and(|s| !s.is_error) {
            self.status = None; // "Saved" is no longer true
        }
        ui.horizontal(|ui| {
            if self.conflict {
                ui.label(
                    RichText::new("The file was changed outside this window.")
                        .color(ui.visuals().warn_fg_color),
                );
                if ui
                    .button("Overwrite it")
                    .on_hover_text("Save what is shown here over the other change")
                    .clicked()
                {
                    self.save(true);
                }
                if ui
                    .button("Reload it")
                    .on_hover_text("Read the file again, losing the changes made here")
                    .clicked()
                {
                    self.load();
                }
                if ui.button("Cancel").clicked() {
                    self.conflict = false;
                }
                return;
            }
            if ui
                .add_enabled(dirty && self.path.is_some(), egui::Button::new("Save"))
                .clicked()
            {
                self.save(false);
            }
            if ui
                .add_enabled(dirty, egui::Button::new("Revert"))
                .on_hover_text("Throw away the changes since the last save")
                .clicked()
            {
                self.load();
            }
            match (&self.status, &self.path) {
                (Some(status), _) => {
                    let mut text = RichText::new(&status.text);
                    if status.is_error {
                        text = text.color(ui.visuals().error_fg_color);
                    }
                    ui.label(text);
                }
                (None, None) => {
                    ui.weak("This session has no settings folder, so entries can't be saved.");
                }
                (None, Some(_)) if dirty => {
                    ui.weak("Unsaved changes");
                }
                (None, Some(path)) => {
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("Stored in {}", path.display())).weak(),
                        )
                        .truncate(),
                    );
                }
            }
        });
    }

    #[cfg(test)]
    pub(crate) fn rows(&self) -> &[Row] {
        &self.doc.rows
    }

    #[cfg(test)]
    pub(crate) fn selected(&self) -> Option<usize> {
        self.selected
    }
}

/// The "Terminal" page: which terminal "Open terminal here" starts.
pub(crate) struct TerminalEditor {
    /// The setting in use.
    saved: Option<TerminalConfig>,
    /// The draft: use `command` and `args` rather than the system's terminal.
    custom: bool,
    command: String,
    args: Vec<String>,
    /// Whether this window saves `settings.json` (an extra window doesn't).
    persists: bool,
    /// As for the entry form: changes whenever the draft is replaced wholesale.
    serial: u64,
    last_field: Option<(FieldKey, usize)>,
    focus: Option<(FieldKey, usize)>,
    /// A newly applied setting, waiting for the app to take it.
    applied: Option<Option<TerminalConfig>>,
    /// Apply was pressed and nothing has changed since.
    just_applied: bool,
}

impl TerminalEditor {
    fn new(saved: Option<TerminalConfig>, persists: bool) -> Self {
        let mut editor = Self {
            saved,
            custom: false,
            command: String::new(),
            args: Vec::new(),
            persists,
            serial: 0,
            last_field: None,
            focus: None,
            applied: None,
            just_applied: false,
        };
        editor.revert();
        editor
    }

    /// Put the draft back to the setting in use.
    fn revert(&mut self) {
        match self.saved.clone() {
            Some(config) => self.fill(config),
            None => {
                // What most terminals need, ready for when "Another terminal" is chosen.
                self.fill(TerminalConfig {
                    command: String::new(),
                    args: vec!["--working-directory".into(), "{path}".into()],
                });
                self.custom = false;
            }
        }
    }

    fn fill(&mut self, config: TerminalConfig) {
        self.custom = true;
        self.command = config.command;
        self.args = config.args;
        self.serial += 1;
        self.last_field = None;
        self.focus = None;
    }

    /// The draft as a setting; `None` is the system's terminal.
    fn draft(&self) -> Option<TerminalConfig> {
        self.custom.then(|| TerminalConfig {
            command: self.command.trim().to_owned(),
            args: self.args.clone(),
        })
    }

    pub(crate) fn is_dirty(&self) -> bool {
        self.draft() != self.saved
    }

    /// A custom terminal needs a command; anything else is the user's call.
    fn can_apply(&self) -> bool {
        self.draft().is_none_or(|t| !t.command.is_empty())
    }

    /// Make the draft the setting in use. Returns false if it can't be (no command).
    fn apply(&mut self) -> bool {
        if !self.can_apply() {
            return false;
        }
        self.saved = self.draft();
        self.applied = Some(self.saved.clone());
        self.just_applied = true;
        true
    }

    #[cfg(test)]
    pub(crate) fn field_id(&self, key: FieldKey) -> Id {
        field_id(TERMINAL_FIELDS, self.serial, key)
    }

    fn show(&mut self, ui: &mut egui::Ui, platform: &dyn Platform, home: &Path) {
        ui.label(format!(
            "The terminal that \"Open terminal here\" starts ({}, and the right-click menu).",
            sc("⌘⌥T", "Ctrl+Alt+T")
        ));
        ui.add_space(4.0);
        let footer = 34.0;
        let body = vec2(
            ui.available_width(),
            (ui.available_height() - footer).max(80.0),
        );
        ui.allocate_ui_with_layout(body, Layout::top_down(Align::Min), |ui| {
            let width = ui.available_width().max(DETAIL_MIN_WIDTH);
            ScrollArea::both()
                .id_salt("settings-terminal")
                .auto_shrink(false)
                .show(ui, |ui| {
                    ui.set_max_width(width);
                    // Room on the left: a radio button grows a little when pointed at, and
                    // at the very edge of the scroll area that part is cut off.
                    egui::Frame::NONE
                        .inner_margin(egui::Margin::symmetric(4, 0))
                        .show(ui, |ui| self.form(ui, platform, home));
                });
        });
        ui.separator();
        self.footer(ui);
    }

    fn form(&mut self, ui: &mut egui::Ui, platform: &dyn Platform, home: &Path) {
        let before = self.draft();
        if ui
            .radio(!self.custom, "The system's terminal")
            .on_hover_text(sc(
                "Terminal, the one that comes with the Mac.",
                "The terminal your system uses by default.",
            ))
            .clicked()
        {
            self.custom = false;
        }
        if ui
            .radio(self.custom, "Another terminal")
            .on_hover_text("Start a terminal of your choice with a command.")
            .clicked()
        {
            self.custom = true;
            self.focus = Some((FieldKey::Command, usize::MAX));
        }
        if !self.custom {
            if before != self.draft() {
                self.just_applied = false;
            }
            return;
        }
        ui.add_space(6.0);

        let mut preset = None;
        form_row(ui, "Fill in for", |ui| {
            ui.horizontal(|ui| {
                for p in terminal_presets() {
                    if ui
                        .button(p.title)
                        .on_hover_text(format!(
                            "Fill in the command for {} (you can change it afterwards).",
                            p.title
                        ))
                        .clicked()
                    {
                        preset = Some(p.config);
                    }
                }
            });
        });
        if let Some(config) = preset {
            self.fill(config);
        }

        let mut fields = Fields {
            scope: TERMINAL_FIELDS,
            serial: self.serial,
            focus: self.focus.take(),
            last: self.last_field,
            platform,
        };
        form_row(ui, "Command", |ui| {
            fields.show(ui, FieldKey::Command, &mut self.command, "kitty", 380.0);
            ui.weak(sc(
                "A program: a name on your PATH, or its full path. For most terminal apps \
                 that is the program inside the app, like \
                 /Applications/kitty.app/Contents/MacOS/kitty; a few (Ghostty, iTerm) are \
                 opened with `open -a` instead, as their buttons above fill in.",
                "The terminal's program: a name on your PATH, or its full path.",
            ));
        });
        form_row(ui, "Arguments", |ui| {
            argument_rows(ui, &mut fields, &mut self.args)
        });
        form_row(ui, "Insert", |ui| {
            // Only the folder itself makes sense here.
            if let Some(token) = placeholder_buttons(
                ui,
                "in an argument",
                &[("{path}", "the folder to open the terminal in")],
            ) {
                let at = insert_placeholder(None, &mut self.args, fields.last, token);
                fields.focus = Some(at);
                fields.last = Some(at);
            }
        });
        self.focus = fields.focus;
        self.last_field = fields.last;

        let draft = TerminalConfig {
            command: self.command.trim().to_owned(),
            args: self.args.clone(),
        };
        let sample = home.join("Projects/My Project");
        ui.add_space(6.0);
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width() - 16.0);
            ui.label(RichText::new("Preview").small().strong());
            egui::Grid::new("settings-terminal-preview")
                .num_columns(2)
                .spacing([12.0, 4.0])
                .show(ui, |ui| {
                    ui.label(RichText::new("For the folder").weak());
                    ui.add(egui::Label::new(sample.display().to_string()).wrap());
                    ui.end_row();
                    ui.label(RichText::new("It runs").weak());
                    ui.add(
                        egui::Label::new(RichText::new(draft.command_line(&sample)).monospace())
                            .wrap(),
                    );
                    ui.end_row();
                });
        });
        let warn = ui.visuals().warn_fg_color;
        for issue in draft.issues() {
            ui.label(RichText::new(issue).color(warn));
        }
        if before != self.draft() {
            self.just_applied = false;
        }
    }

    fn footer(&mut self, ui: &mut egui::Ui) {
        let dirty = self.is_dirty();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(dirty && self.can_apply(), egui::Button::new("Apply"))
                .clicked()
            {
                self.apply();
            }
            if ui
                .add_enabled(dirty, egui::Button::new("Revert"))
                .on_hover_text("Go back to the terminal in use")
                .clicked()
            {
                self.revert();
            }
            // An extra window never writes settings.json (it would overwrite the first
            // window's session), so there the change lasts only as long as the window.
            let extra = "This is an extra window, which doesn't save settings: the change lasts \
                         until it closes. Make it in the first window to keep it.";
            let text = match (dirty, self.just_applied, self.persists) {
                (true, _, _) => "Not applied yet".to_owned(),
                (false, true, true) => "Applied, and saved with your other settings.".to_owned(),
                (false, true, false) => format!("Applied here. {extra}"),
                (false, false, true) => "Saved with your other settings.".to_owned(),
                (false, false, false) => extra.to_owned(),
            };
            ui.add(egui::Label::new(RichText::new(text).weak()).wrap());
        });
    }
}

/// One line of the entry form: its label on the left, the controls beside it.
fn form_row(ui: &mut egui::Ui, label: &str, content: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal_top(|ui| {
        ui.allocate_ui_with_layout(vec2(80.0, 20.0), Layout::top_down(Align::Min), |ui| {
            ui.set_min_width(80.0);
            ui.add_space(3.0); // level with the text in a field beside it
            ui.label(label);
        });
        ui.vertical(content);
    });
    ui.add_space(6.0);
}

/// One text box per argument, each with buttons to move or remove it, and one to add another.
fn argument_rows(ui: &mut egui::Ui, fields: &mut Fields<'_>, args: &mut Vec<String>) {
    let mut change = None;
    let count = args.len();
    for (i, arg) in args.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            fields.show(ui, FieldKey::Arg(i), arg, "", 240.0);
            if ui
                .add_enabled(i > 0, egui::Button::new("↑").small())
                .on_hover_text("Move this argument up")
                .clicked()
            {
                change = Some((i, ArgOp::Up));
            }
            if ui
                .add_enabled(i + 1 < count, egui::Button::new("↓").small())
                .on_hover_text("Move this argument down")
                .clicked()
            {
                change = Some((i, ArgOp::Down));
            }
            if ui
                .add(egui::Button::new("×").small())
                .on_hover_text("Remove this argument")
                .clicked()
            {
                change = Some((i, ArgOp::Remove));
            }
        });
    }
    if ui.button("Add argument").clicked() {
        args.push(String::new());
        fields.focus = Some((FieldKey::Arg(args.len() - 1), 0));
    }
    match change {
        Some((i, ArgOp::Up)) => args.swap(i, i - 1),
        Some((i, ArgOp::Down)) => args.swap(i, i + 1),
        Some((i, ArgOp::Remove)) => {
            args.remove(i);
        }
        None => {}
    }
    if change.is_some() {
        fields.last = None; // the remembered cursor was for another row
    }
    ui.weak("One box per argument: a path with spaces needs no quotes.");
}

/// A button per placeholder, with what each stands for underneath. Returns the one clicked.
/// `place` says where a click puts it ("in an argument").
fn placeholder_buttons(
    ui: &mut egui::Ui,
    place: &str,
    placeholders: &[(&'static str, &'static str)],
) -> Option<&'static str> {
    let mut clicked = None;
    ui.horizontal(|ui| {
        for (token, meaning) in placeholders {
            if ui
                .button(RichText::new(*token).monospace())
                .on_hover_text(format!(
                    "{token}: {meaning}. Click to put it where the cursor last was ({place})."
                ))
                .clicked()
            {
                clicked = Some(*token);
            }
        }
    });
    ui.spacing_mut().item_spacing.y = 1.0;
    for (token, meaning) in placeholders {
        ui.label(RichText::new(format!("{token}  {meaning}")).small().weak());
    }
    clicked
}

/// The entry's text fields, and what they report back while being drawn.
struct Fields<'a> {
    /// Which form the fields belong to: part of their ids.
    scope: &'static str,
    serial: u64,
    focus: Option<(FieldKey, usize)>,
    last: Option<(FieldKey, usize)>,
    platform: &'a dyn Platform,
}

impl Fields<'_> {
    /// Draw the field `key`; returns whether its text changed.
    fn show(
        &mut self,
        ui: &mut egui::Ui,
        key: FieldKey,
        text: &mut String,
        hint: &str,
        width: f32,
    ) -> bool {
        let wanted = self.focus.filter(|(k, _)| *k == key).map(|(_, at)| at);
        if wanted.is_some() {
            self.focus = None;
        }
        let id = field_id(self.scope, self.serial, key);
        let out = text_field(ui, id, text, hint, width, wanted, self.platform);
        if let Some(cursor) = out.cursor {
            self.last = Some((key, cursor));
        }
        out.changed
    }
}

enum ArgOp {
    Up,
    Down,
    Remove,
}

const ENTRY_FIELDS: &str = "settings-context-menu";
const TERMINAL_FIELDS: &str = "settings-terminal";

fn field_id(scope: &'static str, serial: u64, key: FieldKey) -> Id {
    Id::new((scope, serial, key))
}

struct FieldOutput {
    changed: bool,
    /// Where the cursor is, if the field has the keyboard.
    cursor: Option<usize>,
}

/// A one-line text field with the app's Cut/Copy/Paste menu. `focus` gives it the keyboard
/// with the cursor at that character (past the end = at the end).
fn text_field(
    ui: &mut egui::Ui,
    id: Id,
    text: &mut String,
    hint: &str,
    width: f32,
    focus: Option<usize>,
    platform: &dyn Platform,
) -> FieldOutput {
    let response = ui.add(
        TextEdit::singleline(text)
            .id(id)
            .hint_text(hint)
            .desired_width(width),
    );
    let menu = text_menu::attach(
        ui.ctx(),
        &response,
        id,
        text,
        text_menu::Field {
            editable: true,
            single_line: true,
        },
        platform,
    );
    let length = text.chars().count();
    if let Some(at) = focus {
        let at = CCursor::new(at.min(length));
        let mut state = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
        state.cursor.set_char_range(Some(CCursorRange::one(at)));
        state.store(ui.ctx(), id);
        response.request_focus();
    }
    let cursor = response.has_focus().then(|| {
        TextEdit::load_state(ui.ctx(), id)
            .and_then(|s| s.cursor.char_range())
            .map_or(length, |r| usize::from(r.primary.index).min(length))
    });
    FieldOutput {
        changed: response.changed() || menu.changed,
        cursor,
    }
}

/// Put `token` where the cursor last was, if that was in the name (when the form has one) or
/// an argument; otherwise as a new argument. Returns the field and the character position
/// just after it.
fn insert_placeholder(
    name: Option<&mut String>,
    args: &mut Vec<String>,
    last: Option<(FieldKey, usize)>,
    token: &str,
) -> (FieldKey, usize) {
    let (key, at, text) = match (last, name) {
        (Some((FieldKey::Name, at)), Some(name)) => (FieldKey::Name, at, name),
        (Some((FieldKey::Arg(i), at)), _) if i < args.len() => (FieldKey::Arg(i), at, &mut args[i]),
        _ => {
            args.push(String::new());
            let i = args.len() - 1;
            (FieldKey::Arg(i), 0, &mut args[i])
        }
    };
    let at = at.min(text.chars().count());
    let byte = text.char_indices().nth(at).map_or(text.len(), |(b, _)| b);
    text.insert_str(byte, token);
    (key, at + token.chars().count())
}

/// What the entry shows and runs for a made-up item, so a mistake is seen before it is run.
fn preview(ui: &mut egui::Ui, entry: &Entry, home: &Path) {
    let preview = entry.preview(home);
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width() - 16.0);
        ui.label(RichText::new("Preview").small().strong());
        egui::Grid::new("settings-preview")
            .num_columns(2)
            .spacing([12.0, 4.0])
            .show(ui, |ui| {
                let row = |ui: &mut egui::Ui, label: &str, value: String, mono: bool| {
                    ui.label(RichText::new(label).weak());
                    let mut text = RichText::new(value);
                    if mono {
                        text = text.monospace();
                    }
                    ui.add(egui::Label::new(text).wrap());
                    ui.end_row();
                };
                row(
                    ui,
                    "If you right-click",
                    preview.sample.display().to_string(),
                    false,
                );
                row(ui, "The menu shows", preview.label.clone(), false);
                row(ui, "It runs", preview.command_line.clone(), true);
                row(
                    ui,
                    "In the folder",
                    preview.cwd.display().to_string(),
                    false,
                );
            });
    });
}

/// The command-bar button's tooltip.
pub(crate) fn shortcut() -> &'static str {
    sc("⌘,", "Ctrl+,")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn insert_placeholder_in(
        e: &mut Entry,
        last: Option<(FieldKey, usize)>,
        token: &str,
    ) -> (FieldKey, usize) {
        insert_placeholder(Some(&mut e.name), &mut e.args, last, token)
    }

    fn entry(name: &str, args: &[&str]) -> Entry {
        let mut e = Entry::new(Target::AnyFile);
        e.name = name.into();
        e.args = args.iter().map(|a| (*a).into()).collect();
        e
    }

    #[test]
    fn a_placeholder_goes_where_the_cursor_was() {
        let mut e = entry("Unzip to ", &["-d", "x"]);
        let at = insert_placeholder_in(&mut e, Some((FieldKey::Name, 9)), "{baseName}");
        assert_eq!(e.name, "Unzip to {baseName}");
        assert_eq!(at, (FieldKey::Name, 19));

        // In the middle of an argument, counting characters and not bytes.
        let mut e = entry("x", &["é.zip"]);
        let at = insert_placeholder_in(&mut e, Some((FieldKey::Arg(0), 1)), "{name}");
        assert_eq!(e.args, ["é{name}.zip"]);
        assert_eq!(at, (FieldKey::Arg(0), 7));
    }

    #[test]
    fn with_no_cursor_to_go_to_a_placeholder_becomes_a_new_argument() {
        let mut e = entry("x", &["-n"]);
        let at = insert_placeholder_in(&mut e, None, "{path}");
        assert_eq!(e.args, ["-n", "{path}"]);
        assert_eq!(at, (FieldKey::Arg(1), 6));
        // The command is a program, not a place for the item: same there.
        insert_placeholder_in(&mut e, Some((FieldKey::Command, 2)), "{parent}");
        assert_eq!(e.args, ["-n", "{path}", "{parent}"]);
        // An argument row that has since been removed.
        insert_placeholder_in(&mut e, Some((FieldKey::Arg(9), 0)), "{name}");
        assert_eq!(e.args.len(), 4);
    }
}
