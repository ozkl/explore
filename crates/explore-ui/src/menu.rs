//! The right-click menu.

use std::path::PathBuf;

use eframe::egui::containers::menu::menu_style;
use eframe::egui::{self, Align, Button, Context, Id, LayerId, Layout, Popup, PopupKind, Pos2};
use explore_core::context_menu::ExtraItem;
use explore_platform::{AppInfo, Platform};

use crate::shortcut_label::sc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// Right-click on the selected item(s).
    Items,
    /// Right-click on the empty area: the folder itself.
    Background,
    /// Right-click on a folder in the sidebar.
    Sidebar,
    /// Right-click on the address bar: a breadcrumb's folder, or the current folder.
    Address,
}

/// Whether the folder can be pinned to, or unpinned from, the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinChoice {
    /// Not offered (already a built-in favorite, or not a folder).
    None,
    Pin,
    Unpin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MenuAction {
    Open,
    OpenInNewTab,
    /// Show the folder in another window (another copy of the app).
    OpenInNewWindow,
    /// Browse inside a package (an `.app`, say) as if it were a folder.
    ShowPackageContents,
    OpenWith(PathBuf),
    /// A user-defined entry from `context-menu.json`.
    OpenExtra(ExtraItem),
    Cut,
    Copy,
    CopyPath,
    Paste,
    Rename,
    Trash,
    Delete,
    NewFolder,
    TogglePin,
    Reveal,
    /// Scroll to and highlight the folder in the sidebar's disk tree.
    ShowInSidebar,
    Terminal,
    QuickLook,
    Properties,
    Refresh,
    MoveFavoriteUp,
    MoveFavoriteDown,
}

/// What the menu needs to know to offer the right entries.
pub struct MenuInput<'a> {
    pub items: &'a [PathBuf],
    /// Exactly one item is selected and it's a folder.
    pub folder: bool,
    pub can_paste: bool,
    /// Exactly one item is selected and it is a package: a folder that opens as a file.
    pub package: bool,
    pub pin: PinChoice,
    /// The user's own entries for the single item selected (see `context-menu.json`).
    pub extras: &'a [ExtraItem],
    /// For a sidebar favorite: its position and how many favorites there are, so the menu
    /// can offer Move up / Move down.
    pub favorite: Option<(usize, usize)>,
}

pub struct MenuState {
    anchor: Pos2,
    target: Target,
    /// What the menu was opened on. Actions use these, not whatever is selected by the time
    /// an entry is clicked.
    paths: Vec<PathBuf>,
    /// Exactly one item, and it is a folder.
    folder: bool,
    /// Exactly one item, and it is a package.
    package: bool,
    /// Loaded the first time "Open with" is expanded.
    apps: Option<Vec<AppInfo>>,
}

impl MenuState {
    pub fn target(&self) -> Target {
        self.target
    }

    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    pub fn folder(&self) -> bool {
        self.folder
    }

    pub fn package(&self) -> bool {
        self.package
    }
}

/// The submenu of user-defined entries, shown below "Open with".
const EXTRA_LABEL: &str = "Extra";

fn id() -> Id {
    Id::new("context-menu")
}

impl MenuState {
    /// A menu to open at `anchor`; see [`start`].
    pub fn new(anchor: Pos2, target: Target, paths: Vec<PathBuf>, folder: bool) -> Self {
        Self {
            anchor,
            target,
            paths,
            folder,
            package: false,
            apps: None,
        }
    }

    /// Mark the menu as being for a single package.
    pub fn with_package(mut self, package: bool) -> Self {
        self.package = package;
        self
    }
}

/// Start showing the menu (from the next [`show`]).
pub fn start(ctx: &Context) {
    Popup::open_id(ctx, id());
}

/// Stop showing the menu.
pub fn close(ctx: &Context) {
    Popup::close_id(ctx, id());
}

/// Draw the menu. Returns the chosen action (if any) and whether it is still open.
pub fn show(
    ctx: &Context,
    state: &mut MenuState,
    input: &MenuInput<'_>,
    platform: &dyn Platform,
) -> (Option<MenuAction>, bool) {
    let mut action = None;
    let target = state.target;
    let shown = Popup::new(id(), ctx.clone(), state.anchor, LayerId::background())
        .kind(PopupKind::Menu)
        .layout(Layout::top_down_justified(Align::Min))
        // The standard menu look: no resting background or border on entries, including
        // ones with a submenu (otherwise those alone get a background, and shift by the
        // border's width while their submenu is open).
        .style(menu_style)
        .gap(0.0)
        .open_memory(None)
        .show(|ui| {
            ui.set_min_width(230.0);
            match target {
                Target::Items => items(ui, state, input, platform, &mut action),
                Target::Background => background(ui, input, &mut action),
                Target::Sidebar => sidebar(ui, input, &mut action),
                Target::Address => address(ui, input, &mut action),
            }
        });
    (action, shown.is_some())
}

/// Record `a` as the chosen action if its entry was clicked.
fn pick(action: &mut Option<MenuAction>, a: MenuAction, hit: bool) {
    if hit {
        *action = Some(a);
    }
}

/// The OS's own name for revealing an item in its file manager.
fn reveal_label() -> &'static str {
    if cfg!(target_os = "windows") {
        "Open in Explorer"
    } else if cfg!(target_os = "linux") {
        "Show in File Manager"
    } else {
        "Show in Finder"
    }
}

fn entry(ui: &mut egui::Ui, label: &str, shortcut: &str, enabled: bool) -> bool {
    ui.add_enabled(
        enabled,
        Button::new(label)
            .shortcut_text(shortcut)
            .frame_when_inactive(false),
    )
    .clicked()
}

fn items(
    ui: &mut egui::Ui,
    state: &mut MenuState,
    input: &MenuInput<'_>,
    platform: &dyn Platform,
    action: &mut Option<MenuAction>,
) {
    let single = input.items.len() == 1;

    pick(
        action,
        MenuAction::Open,
        entry(ui, "Open", sc("↩", "Enter"), true),
    );
    if input.package {
        pick(
            action,
            MenuAction::ShowPackageContents,
            entry(ui, "Show Package Contents", "", true),
        );
    }
    if input.folder {
        pick(
            action,
            MenuAction::OpenInNewTab,
            entry(ui, "Open in new tab", "", true),
        );
        pick(
            action,
            MenuAction::OpenInNewWindow,
            entry(ui, "Open in new window", "", true),
        );
    } else if single {
        let file = input.items[0].clone();
        ui.menu_button("Open with", |ui| {
            let apps = state
                .apps
                .get_or_insert_with(|| platform.open_with_apps(&file));
            if apps.is_empty() {
                ui.weak("No applications");
            }
            for app in apps.iter() {
                let label = if app.is_default {
                    format!("{} (default)", app.name)
                } else {
                    app.name.clone()
                };
                if ui.button(label).clicked() {
                    *action = Some(MenuAction::OpenWith(app.path.clone()));
                }
            }
        });
    }
    if !input.extras.is_empty() {
        let subject = &input.items[0];
        ui.menu_button(EXTRA_LABEL, |ui| {
            for item in input.extras {
                if ui.button(item.display_name(subject)).clicked() {
                    *action = Some(MenuAction::OpenExtra(item.clone()));
                }
            }
        });
    }
    ui.separator();
    pick(
        action,
        MenuAction::Cut,
        entry(ui, "Cut", sc("⌘X", "Ctrl+X"), true),
    );
    pick(
        action,
        MenuAction::Copy,
        entry(ui, "Copy", sc("⌘C", "Ctrl+C"), true),
    );
    pick(
        action,
        MenuAction::CopyPath,
        entry(ui, "Copy path", "", true),
    );
    pick(
        action,
        MenuAction::Paste,
        entry(ui, "Paste", sc("⌘V", "Ctrl+V"), input.can_paste),
    );
    ui.separator();
    pick(
        action,
        MenuAction::Rename,
        entry(ui, "Rename", "F2", single),
    );
    pick(
        action,
        MenuAction::Trash,
        entry(ui, "Move to Trash", sc("⌘⌫", "Del"), true),
    );
    pick(
        action,
        MenuAction::Delete,
        entry(ui, "Delete permanently…", sc("⇧⌦", "Shift+Del"), true),
    );
    ui.separator();
    if input.folder {
        pin_entry(ui, input.pin, action);
        pick(
            action,
            MenuAction::Terminal,
            entry(ui, "Open terminal here", "", true),
        );
        pick(
            action,
            MenuAction::ShowInSidebar,
            entry(ui, "Show in Sidebar", "", true),
        );
    }
    pick(
        action,
        MenuAction::Reveal,
        entry(ui, reveal_label(), "", true),
    );
    if platform.supports_quick_look() {
        pick(
            action,
            MenuAction::QuickLook,
            entry(ui, "Quick Look", "Space", true),
        );
    }
    pick(
        action,
        MenuAction::Properties,
        entry(ui, "Properties", sc("⌥↩", "Alt+Enter"), single),
    );
}

fn pin_entry(ui: &mut egui::Ui, pin: PinChoice, action: &mut Option<MenuAction>) {
    let label = match pin {
        PinChoice::None => return,
        PinChoice::Pin => "Pin to sidebar",
        PinChoice::Unpin => "Unpin from sidebar",
    };
    pick(action, MenuAction::TogglePin, entry(ui, label, "", true));
}

fn sidebar(ui: &mut egui::Ui, input: &MenuInput<'_>, action: &mut Option<MenuAction>) {
    pick(action, MenuAction::Open, entry(ui, "Open", "", true));
    pick(
        action,
        MenuAction::OpenInNewTab,
        entry(ui, "Open in new tab", "", true),
    );
    pick(
        action,
        MenuAction::OpenInNewWindow,
        entry(ui, "Open in new window", "", true),
    );
    ui.separator();
    if let Some((index, count)) = input.favorite {
        pick(
            action,
            MenuAction::MoveFavoriteUp,
            entry(ui, "Move up", "", index > 0),
        );
        pick(
            action,
            MenuAction::MoveFavoriteDown,
            entry(ui, "Move down", "", index + 1 < count),
        );
        ui.separator();
    }
    pin_entry(ui, input.pin, action);
    pick(
        action,
        MenuAction::Terminal,
        entry(ui, "Open terminal here", "", true),
    );
    pick(
        action,
        MenuAction::Reveal,
        entry(ui, reveal_label(), "", true),
    );
    ui.separator();
    pick(
        action,
        MenuAction::Properties,
        entry(ui, "Properties", sc("⌥↩", "Alt+Enter"), true),
    );
}

fn address(ui: &mut egui::Ui, input: &MenuInput<'_>, action: &mut Option<MenuAction>) {
    pick(action, MenuAction::Open, entry(ui, "Open", "", true));
    pick(
        action,
        MenuAction::OpenInNewTab,
        entry(ui, "Open in new tab", "", true),
    );
    pick(
        action,
        MenuAction::OpenInNewWindow,
        entry(ui, "Open in new window", "", true),
    );
    ui.separator();
    pick(
        action,
        MenuAction::CopyPath,
        entry(ui, "Copy path", "", true),
    );
    pin_entry(ui, input.pin, action);
    pick(
        action,
        MenuAction::Terminal,
        entry(ui, "Open terminal here", sc("⌘⌥T", "Ctrl+Alt+T"), true),
    );
    pick(
        action,
        MenuAction::Reveal,
        entry(ui, reveal_label(), "", true),
    );
}

fn background(ui: &mut egui::Ui, input: &MenuInput<'_>, action: &mut Option<MenuAction>) {
    pick(
        action,
        MenuAction::NewFolder,
        entry(ui, "New folder", sc("⌘⇧N", "Ctrl+Shift+N"), true),
    );
    pick(
        action,
        MenuAction::Paste,
        entry(ui, "Paste", sc("⌘V", "Ctrl+V"), input.can_paste),
    );
    if !input.extras.is_empty() {
        let subject = &input.items[0];
        ui.menu_button(EXTRA_LABEL, |ui| {
            for item in input.extras {
                if ui.button(item.display_name(subject)).clicked() {
                    *action = Some(MenuAction::OpenExtra(item.clone()));
                }
            }
        });
    }
    ui.separator();
    pick(
        action,
        MenuAction::Refresh,
        entry(ui, "Refresh", sc("⌘R", "F5"), true),
    );
    pin_entry(ui, input.pin, action);
    pick(
        action,
        MenuAction::Terminal,
        entry(ui, "Open terminal here", sc("⌘⌥T", "Ctrl+Alt+T"), true),
    );
    pick(
        action,
        MenuAction::ShowInSidebar,
        entry(ui, "Show in Sidebar", "", true),
    );
    pick(
        action,
        MenuAction::Reveal,
        entry(ui, reveal_label(), "", true),
    );
    ui.separator();
    pick(
        action,
        MenuAction::Properties,
        entry(ui, "Properties", sc("⌥↩", "Alt+Enter"), true),
    );
}
