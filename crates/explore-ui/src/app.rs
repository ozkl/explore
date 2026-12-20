//! The application shell: lays out the panes, owns the tabs, and routes commands.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Layout, RichText, Sense, Stroke, pos2, vec2};
use explore_core::context_menu::{ContextMenuFile, ExtraItem};
use explore_core::listing::{SortKey, SortSpec};
use explore_core::nav::{expand_tilde, format_size};
use explore_core::settings::{Settings, ViewMode};
use explore_platform::{HasWindowHandle, Place, Places, Platform, QuickLookHandle, WindowArgs};

use crate::Repaint;
use crate::actions::Actions;
use crate::address::{AddressAction, AddressBar, AddressCtx};
use crate::browser::Browser;
use crate::commands::CommandRunner;
use crate::details::{
    self, ContextRequest, DetailsInput, DetailsOutput, RenameEdit, RenameOutcome,
};
use crate::dialogs;
use crate::drag::{DragController, Intent};
use crate::icons::{IconCache, ThumbCache};
use crate::keys::{self, Keys};
use crate::menu::{self, MenuAction, MenuInput, MenuState, PinChoice, Target};
use crate::navtree::{NavCtx, NavOutput, NavTree};
use crate::preview::PreviewPane;
use crate::properties::PropertiesWindow;
use crate::search_box::SearchBox;
use crate::settings_window::{self, SettingsWindow};
use crate::shortcut_label::sc;
use crate::subdirs::SubdirCache;
use crate::tabs::{self, Tab, TabAction, TabSlot};
use crate::{fonts, grid};

/// Settings are written this long after the last change, so dragging a window edge or the
/// sidebar divider doesn't write a file per frame.
const SAVE_DELAY: Duration = Duration::from_millis(600);

pub struct ExploreApp {
    platform: Arc<dyn Platform>,
    repaint: Repaint,

    // The active tab's state lives here directly; parked tabs are in `tabs`.
    browser: Browser,
    rename: Option<RenameEdit>,
    /// Why the last rename attempt was refused; shown until the next attempt.
    rename_error: Option<String>,
    /// The folder the sidebar tree was last synced to.
    synced_dir: PathBuf,
    search: SearchBox,
    tabs: Vec<TabSlot>,
    active: usize,

    actions: Actions,
    drag: DragController,
    /// The platform's places plus the folders the user pinned.
    places: Places,
    base_places: Places,
    /// The sidebar's favorites, in order: the single source of truth for that section.
    favorites: Vec<PathBuf>,
    subdirs: SubdirCache,
    icons: IconCache,
    thumbs: ThumbCache,
    tree: NavTree,
    address: AddressBar,
    menu: Option<MenuState>,
    /// A menu waiting for the next frame, because another one was open (see `replace_menu`).
    next_menu: Option<MenuState>,
    /// The user's own right-click entries (`context-menu.json`), and what runs them.
    context_menu: ContextMenuFile,
    /// Where `context-menu.json` is, for the Settings window to edit. `None` when the app
    /// has no config folder (tests, embedding).
    context_menu_path: Option<PathBuf>,
    commands: CommandRunner,
    properties: Vec<PropertiesWindow>,
    settings: Option<SettingsWindow>,
    quick_look: Option<QuickLookHandle>,
    preview: PreviewPane,
    view: ViewMode,
    preview_open: bool,
    sidebar_width: f32,

    /// The custom "Open terminal here" command; `None` is the platform's own terminal.
    /// Changed from the Settings window, and saved with the rest.
    terminal: Option<explore_core::settings::TerminalConfig>,

    settings_path: Option<PathBuf>,
    saved: Settings,
    changed_at: Option<Instant>,
}

fn folder_name(path: &Path) -> String {
    path.file_name().map_or_else(
        || path.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// The favorites to start with when the user hasn't customised them: the platform's own,
/// plus anything an older version had pinned, in the order that version saved.
fn default_favorites(base: &Places, pinned: &[PathBuf], order: &[PathBuf]) -> Vec<PathBuf> {
    let mut list: Vec<PathBuf> = base.favorites.iter().map(|f| f.path.clone()).collect();
    for path in pinned {
        if !list.contains(path) {
            list.push(path.clone());
        }
    }
    // A stable sort, so folders the old order doesn't mention keep their relative order.
    list.sort_by_key(|p| order.iter().position(|o| o == p).unwrap_or(usize::MAX));
    list
}

/// The sidebar rows for `favorites`, in that order. Places the platform names (your home
/// folder is shown by your user name) keep its name; others are named after the folder.
fn favorite_places(base: &Places, favorites: &[PathBuf]) -> Vec<Place> {
    favorites
        .iter()
        .map(|path| Place {
            name: base
                .favorites
                .iter()
                .find(|f| &f.path == path)
                .map_or_else(|| folder_name(path), |f| f.name.clone()),
            path: path.clone(),
        })
        .collect()
}

impl ExploreApp {
    /// An app with default settings that are never saved (tests, embedding).
    pub fn new(platform: Arc<dyn Platform>, ctx: egui::Context, start: Option<PathBuf>) -> Self {
        Self::build(platform, ctx, start, Settings::default(), None)
    }

    /// The real app: settings are restored from the platform's config folder, and saved back
    /// there when `persist` is set. Extra windows don't persist, so they can't overwrite the
    /// first window's session.
    pub fn open(
        platform: Arc<dyn Platform>,
        ctx: egui::Context,
        start: Option<PathBuf>,
        settings: Settings,
        persist: bool,
    ) -> Self {
        let dir = platform.config_dir();
        let context_menu_path = dir.join("context-menu.json");
        let (context_menu, warning) = ContextMenuFile::load(context_menu_path.clone());
        let mut app = Self::build(
            platform,
            ctx,
            start,
            settings,
            persist.then(|| dir.join("settings.json")),
        );
        app.context_menu = context_menu;
        // Every window may edit the right-click entries, extra ones too: unlike the session
        // in settings.json, that file is only written when the user presses Save.
        app.context_menu_path = Some(context_menu_path);
        if let Some(warning) = warning {
            app.actions.fail(warning);
        }
        app
    }

    fn build(
        platform: Arc<dyn Platform>,
        ctx: egui::Context,
        start: Option<PathBuf>,
        settings: Settings,
        settings_path: Option<PathBuf>,
    ) -> Self {
        fonts::install(&ctx, platform.system_fonts());
        let repaint: Repaint = {
            let ctx = ctx.clone();
            Arc::new(move || ctx.request_repaint())
        };
        let base_places = platform.places();
        // Older settings files kept pinned folders and their order separately; fold them in.
        let legacy_pinned: Vec<PathBuf> = settings
            .pinned
            .iter()
            .filter(|p| p.is_dir())
            .cloned()
            .collect();
        let favorites = settings.favorites.clone().unwrap_or_else(|| {
            default_favorites(&base_places, &legacy_pinned, &settings.favorite_order)
        });

        // An explicit start folder wins; otherwise reopen the tabs from last time.
        let mut dirs: Vec<PathBuf> = match start.filter(|p| p.is_dir()) {
            Some(dir) => vec![dir],
            None => settings
                .tabs
                .iter()
                .filter(|p| p.is_dir())
                .cloned()
                .collect(),
        };
        if dirs.is_empty() {
            dirs.push(base_places.home.clone());
        }
        let active = settings.active_tab.min(dirs.len() - 1);

        let make_browser = |dir: PathBuf| {
            let mut b = Browser::new(platform.clone(), repaint.clone(), dir);
            b.set_sort(settings.sort);
            b.set_show_hidden(settings.show_hidden);
            b
        };
        let mut live = None;
        let mut tabs = Vec::new();
        for (i, dir) in dirs.into_iter().enumerate() {
            let browser = make_browser(dir);
            if i == active {
                live = Some(browser);
                tabs.push(TabSlot::Active);
            } else {
                tabs.push(TabSlot::Parked(Box::new(Tab {
                    browser,
                    rename: None,
                    rename_error: None,
                    synced_dir: PathBuf::new(),
                    search: SearchBox::default(),
                })));
            }
        }

        Self {
            browser: live.expect("the active tab exists"),
            rename: None,
            rename_error: None,
            synced_dir: PathBuf::new(),
            search: SearchBox::default(),
            tabs,
            active,
            actions: Actions::new(platform.clone(), repaint.clone()),
            drag: DragController::new(platform.clone(), repaint.clone()),
            places: Places {
                favorites: favorite_places(&base_places, &favorites),
                ..base_places.clone()
            },
            base_places,
            favorites,
            subdirs: SubdirCache::new(platform.clone(), repaint.clone()),
            icons: IconCache::new(platform.clone(), repaint.clone()),
            thumbs: ThumbCache::new(platform.clone(), repaint.clone()),
            tree: NavTree::default(),
            address: AddressBar::default(),
            menu: None,
            next_menu: None,
            context_menu: ContextMenuFile::default(),
            context_menu_path: None,
            commands: CommandRunner::new(platform.clone(), repaint.clone()),
            properties: Vec::new(),
            settings: None,
            quick_look: None,
            preview: PreviewPane::default(),
            view: settings.view,
            preview_open: settings.preview_pane,
            sidebar_width: settings.sidebar_width,
            terminal: settings.terminal.clone(),
            saved: Settings {
                pinned: Vec::new(),
                favorite_order: Vec::new(),
                ..settings.clone()
            },
            changed_at: None,
            settings_path,
            platform,
            repaint,
        }
    }

    // ----- settings -----------------------------------------------------------------

    /// The app and args for "Open terminal here" in `dir`, from `self.terminal`
    /// (`None` when the platform's own default terminal should be used instead).
    fn terminal_command(&self, dir: &Path) -> (Option<&str>, Vec<String>) {
        match &self.terminal {
            Some(t) => (Some(t.command.as_str()), t.argv(dir)),
            None => (None, Vec::new()),
        }
    }

    fn current_settings(&self, ctx: &egui::Context) -> Settings {
        Settings {
            show_hidden: self.browser.show_hidden(),
            sort: self.browser.sort(),
            view: self.view,
            preview_pane: self.preview_open,
            sidebar_width: self.sidebar_width,
            window_size: ctx
                .input(|i| i.viewport().inner_rect)
                .map(|r| [r.width(), r.height()])
                .or(self.saved.window_size),
            tabs: self
                .tabs
                .iter()
                .map(|slot| match slot {
                    TabSlot::Active => self.browser.dir().to_path_buf(),
                    TabSlot::Parked(t) => t.browser.dir().to_path_buf(),
                })
                .collect(),
            active_tab: self.active,
            favorites: Some(self.favorites.clone()),
            terminal: self.terminal.clone(),
            pinned: Vec::new(),
            favorite_order: Vec::new(),
        }
    }

    /// Save settings shortly after they change.
    fn persist(&mut self, ctx: &egui::Context) {
        if self.settings_path.is_none() {
            return;
        }
        let now = self.current_settings(ctx);
        if now == self.saved {
            self.changed_at = None;
            return;
        }
        match self.changed_at {
            None => {
                self.changed_at = Some(Instant::now());
                ctx.request_repaint_after(SAVE_DELAY);
            }
            Some(t) if t.elapsed() >= SAVE_DELAY => self.write_settings(now),
            Some(t) => ctx.request_repaint_after(SAVE_DELAY - t.elapsed()),
        }
    }

    fn write_settings(&mut self, settings: Settings) {
        if let Some(path) = &self.settings_path {
            // Not being able to save is annoying but never worth interrupting the user.
            let _ = settings.save(path);
        }
        self.saved = settings;
        self.changed_at = None;
    }

    // ----- per-frame housekeeping ---------------------------------------------------

    fn sync(&mut self, ctx: &egui::Context) {
        // A menu that replaced an open one (see `replace_menu`): the old one has been gone for
        // a whole frame, so this one starts fresh.
        if let Some(next) = self.next_menu.take() {
            menu::start(ctx);
            self.menu = Some(next);
        }
        self.icons.begin_frame(ctx);
        self.thumbs.begin_frame(ctx);
        self.actions.begin_frame();
        let listing_changed = self.browser.poll();
        if let Some(notice) = self.browser.take_reveal_notice() {
            self.actions.say(notice);
        }
        self.actions.poll(&mut self.browser);
        for failure in self.commands.poll() {
            self.actions.fail(failure);
        }
        self.subdirs.poll();

        if let Some((query, mode)) = self.search.due(ctx, Instant::now()) {
            self.browser.set_search(&query, mode);
        }
        if self.browser.search_query().is_none() && !self.search.applied.is_empty() {
            self.search.reset(); // the browser left the search (navigation): empty the box
        }
        if self.quick_look.as_mut().is_some_and(|q| !q.is_open()) {
            self.quick_look = None; // the user closed it with Space or Esc
        }

        let dir = self.browser.dir();
        if dir != self.synced_dir {
            self.synced_dir = dir.to_path_buf();
            self.rename = None;
            // A path being typed belonged to the folder (or tab) we just left.
            self.address.stop_editing();
            self.tree.reveal(&self.synced_dir, &mut self.subdirs);
            self.tree.dismiss_highlight();
        } else if listing_changed {
            // The folder's contents changed on disk; keep the tree's view of it fresh.
            self.subdirs.reload(&self.synced_dir);
        }
        if self.actions.notice().is_some() {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }

    // ----- tabs ---------------------------------------------------------------------

    fn make_tab(&self, dir: PathBuf) -> Tab {
        let mut browser = Browser::new(self.platform.clone(), self.repaint.clone(), dir);
        browser.set_sort(self.browser.sort());
        browser.set_show_hidden(self.browser.show_hidden());
        Tab {
            browser,
            rename: None,
            rename_error: None,
            synced_dir: PathBuf::new(),
            search: SearchBox::default(),
        }
    }

    /// Exchange the live per-tab state with `tab`'s.
    fn swap_live(&mut self, tab: &mut Tab) {
        std::mem::swap(&mut self.browser, &mut tab.browser);
        std::mem::swap(&mut self.rename, &mut tab.rename);
        std::mem::swap(&mut self.rename_error, &mut tab.rename_error);
        std::mem::swap(&mut self.synced_dir, &mut tab.synced_dir);
        std::mem::swap(&mut self.search, &mut tab.search);
    }

    fn new_tab(&mut self, dir: PathBuf) {
        let tab = self.make_tab(dir);
        self.tabs.push(TabSlot::Parked(Box::new(tab)));
        self.select_tab(self.tabs.len() - 1);
    }

    fn select_tab(&mut self, index: usize) {
        if index == self.active || index >= self.tabs.len() {
            return;
        }
        let TabSlot::Parked(mut tab) = std::mem::replace(&mut self.tabs[index], TabSlot::Active)
        else {
            return;
        };
        self.swap_live(&mut tab); // `tab` now holds what was live
        self.tabs[self.active] = TabSlot::Parked(tab);
        self.active = index;
        self.synced_dir = PathBuf::new(); // makes the next sync refresh the title and tree
        self.menu = None;
        self.next_menu = None;
    }

    fn close_tab(&mut self, ctx: &egui::Context, index: usize) {
        if self.tabs.len() == 1 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if index == self.active {
            let neighbour = if index + 1 < self.tabs.len() {
                index + 1
            } else {
                index - 1
            };
            self.select_tab(neighbour);
            self.tabs.remove(index);
            if neighbour > index {
                self.active -= 1;
            }
        } else {
            self.tabs.remove(index);
            if index < self.active {
                self.active -= 1;
            }
        }
    }

    fn cycle_tab(&mut self, delta: isize) {
        let n = self.tabs.len() as isize;
        self.select_tab((self.active as isize + delta).rem_euclid(n) as usize);
    }

    fn tab_titles(&self) -> Vec<(String, bool)> {
        self.tabs
            .iter()
            .enumerate()
            .map(|(i, slot)| {
                let dir = match slot {
                    TabSlot::Active => self.browser.dir(),
                    TabSlot::Parked(t) => t.browser.dir(),
                };
                (folder_name(dir), i == self.active)
            })
            .collect()
    }

    // ----- keyboard -----------------------------------------------------------------

    fn read_keys(&mut self, ctx: &egui::Context) -> Keys {
        let blocked = self.actions.is_blocking();
        // While the Settings window is the one being used, keys like Delete aren't for the
        // file list behind it.
        let in_settings = self.settings.as_ref().is_some_and(|s| s.has_keyboard());
        let list =
            !ctx.egui_wants_keyboard_input() && self.rename.is_none() && !blocked && !in_settings;
        keys::read(
            ctx,
            &keys::Context {
                list,
                blocked,
                view: self.view,
                cols: self.browser.grid_cols(),
                typing: self.browser.typing(Instant::now()),
            },
        )
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let k = self.read_keys(ctx);
        if k.new_tab {
            self.new_tab(self.browser.dir().to_path_buf());
        }
        if k.settings {
            self.toggle_settings();
        }
        if k.close_tab {
            // ⌘W closes the Settings window when that is what's being used.
            if self.settings.as_ref().is_some_and(|s| s.has_keyboard()) {
                self.close_settings();
            } else {
                self.close_tab(ctx, self.active);
            }
        }
        if k.cycle_tab != 0 {
            self.cycle_tab(k.cycle_tab);
        }
        if let Some(n) = k.goto_tab {
            self.select_tab(n);
        }
        if k.find {
            self.search.focus = true;
        }
        if k.new_window {
            self.open_new_window(ctx, self.browser.dir().to_path_buf());
        }
        if k.terminal {
            let dir = self.browser.dir();
            let (app, args) = self.terminal_command(dir);
            let r = self.platform.open_terminal(dir, app, &args);
            if let Err(e) = r {
                self.actions.fail(e.to_string());
            }
        }
        if let Some(view) = k.set_view {
            self.view = view;
        }
        if k.toggle_preview {
            self.preview_open = !self.preview_open;
        }
        if k.back {
            self.browser.back();
        }
        if k.forward {
            self.browser.forward();
        }
        if k.up {
            self.browser.up();
        }
        if k.refresh {
            self.browser.refresh();
        }
        if k.locate {
            self.address.start_editing(self.browser.dir());
        }
        if k.hidden {
            self.browser.toggle_hidden();
        }
        if k.open {
            self.browser.open_selected();
        }
        if k.clear {
            if self.browser.search_query().is_some() {
                self.search.reset();
                self.browser.clear_search();
            } else {
                self.browser.clear_selection();
            }
        }
        if k.select_all {
            self.browser.select_all();
        }
        if k.step != 0 {
            self.browser.move_focus(k.step, k.extend);
        }
        if k.home {
            self.browser.focus_row(0, k.extend);
        }
        if k.end && !self.browser.is_empty() {
            self.browser.focus_row(self.browser.len() - 1, k.extend);
        }
        if !k.typed.is_empty() {
            self.browser.type_to_select(&k.typed, Instant::now());
        }
        if k.new_folder {
            self.new_folder();
        }
        if k.undo {
            self.actions.undo(&mut self.browser);
        }
        if k.rename {
            self.start_rename();
        }
        if k.copy {
            self.actions.copy(self.browser.selected_paths());
        }
        if k.cut {
            self.actions.cut(self.browser.selected_paths());
        }
        if k.paste {
            self.actions.paste(self.browser.dir());
        }
        if k.trash {
            let paths = self.browser.selected_paths();
            self.actions.trash(&mut self.browser, paths);
        }
        if k.delete {
            self.actions
                .request_permanent_delete(self.browser.selected_paths());
        }
        if k.quick_look {
            self.toggle_quick_look();
        }
        if k.properties {
            self.open_properties_for_selection();
        }
    }

    // ----- commands -----------------------------------------------------------------

    fn new_folder(&mut self) {
        if let Some(path) = self.actions.new_folder(&mut self.browser) {
            self.rename_error = None;
            self.rename = Some(RenameEdit {
                text: folder_name(&path),
                path,
                is_dir: true,
                focus: true,
            });
        }
    }

    fn start_rename(&mut self) {
        if let [only] = self.browser.selected_paths().as_slice() {
            self.start_rename_path(&only.clone());
        }
    }

    fn start_rename_path(&mut self, path: &Path) {
        if let Some(entry) = self.browser.entry_by_path(path) {
            self.rename = Some(RenameEdit {
                path: entry.path.clone(),
                text: entry.name.clone(),
                is_dir: entry.is_folder(),
                focus: true,
            });
            self.rename_error = None;
        }
    }

    fn finish_rename(&mut self, outcome: RenameOutcome) {
        let Some(edit) = self.rename.as_mut() else {
            return;
        };
        match outcome {
            RenameOutcome::Cancel => self.rename = None,
            RenameOutcome::Commit(text) => {
                match self
                    .actions
                    .rename(&mut self.browser, &edit.path.clone(), &text)
                {
                    Ok(_) => {
                        self.rename = None;
                        self.rename_error = None;
                    }
                    Err(message) => {
                        // Keep the box open so the name can be fixed.
                        edit.text = text;
                        edit.focus = true;
                        self.rename_error = Some(message);
                    }
                }
            }
        }
    }

    fn toggle_quick_look(&mut self) {
        if self.quick_look.as_mut().is_some_and(|q| q.is_open()) {
            self.quick_look = None; // dropping the handle closes the preview
            return;
        }
        if !self.platform.supports_quick_look() {
            return;
        }
        let paths = self.browser.selected_paths();
        if paths.is_empty() {
            return;
        }
        match self.platform.quick_look(&paths) {
            Ok(handle) => self.quick_look = Some(handle),
            Err(e) => self.actions.fail(e.to_string()),
        }
    }

    fn open_properties(&mut self, path: &Path) {
        if self.properties.iter().any(|w| w.path() == path) {
            return;
        }
        match PropertiesWindow::new(&*self.platform, path, self.repaint.clone()) {
            Ok(w) => self.properties.push(w),
            Err(e) => self.actions.fail(format!("Couldn't read properties: {e}")),
        }
    }

    fn toggle_settings(&mut self) {
        if self.settings.is_some() {
            self.close_settings();
        } else {
            self.settings = Some(SettingsWindow::new(
                self.context_menu_path.clone(),
                self.terminal.clone(),
                self.settings_path.is_some(),
            ));
        }
    }

    /// Close the Settings window, unless it has unsaved changes (then it asks).
    fn close_settings(&mut self) {
        if self.settings.as_mut().is_some_and(|s| s.request_close()) {
            self.settings = None;
        }
    }

    fn open_properties_for_selection(&mut self) {
        if let [only] = self.browser.selected_paths().as_slice() {
            self.open_properties(&only.clone());
        }
    }

    /// Move the favorite at `from` so it lands in slot `slot` (0 = first; `len` = last), as
    /// a drag reports it: the slot counts the gaps between rows, including around `from`.
    fn move_favorite(&mut self, from: usize, slot: usize) {
        if from >= self.favorites.len() {
            return;
        }
        let item = self.favorites.remove(from);
        let to = if slot > from { slot - 1 } else { slot };
        self.favorites.insert(to.min(self.favorites.len()), item);
        self.refresh_favorites();
    }

    /// Rebuild the sidebar rows after `favorites` changed.
    fn refresh_favorites(&mut self) {
        self.places.favorites = favorite_places(&self.base_places, &self.favorites);
    }

    /// Nudge a favorite one place up (`-1`) or down (`1`).
    fn shift_favorite(&mut self, path: &Path, delta: isize) {
        let Some(from) = self.places.favorites.iter().position(|f| f.path == path) else {
            return;
        };
        let to = from as isize + delta;
        if (0..self.places.favorites.len() as isize).contains(&to) {
            // A slot is a gap between rows: moving down one place means past the next row.
            self.move_favorite(
                from,
                if delta > 0 {
                    to as usize + 1
                } else {
                    to as usize
                },
            );
        }
    }

    fn toggle_pin(&mut self, path: &Path) {
        match self.favorites.iter().position(|p| p == path) {
            Some(i) => {
                self.favorites.remove(i);
            }
            None => self.favorites.push(path.to_path_buf()),
        }
        self.refresh_favorites();
    }

    // ----- context menu -------------------------------------------------------------

    fn open_menu(&mut self, ctx: &egui::Context, req: ContextRequest) {
        // Pick up edits to the user's own entries without needing a restart.
        if let Some(warning) = self.context_menu.refresh() {
            self.actions.fail(warning);
        }
        let target = match req.row {
            Some(i) => {
                let selected = self
                    .browser
                    .entry(i)
                    .is_some_and(|e| self.browser.is_selected(&e.path));
                if !selected {
                    self.browser.click(i, false, false);
                }
                Target::Items
            }
            None => {
                self.browser.clear_selection();
                Target::Background
            }
        };
        // Remember what was right-clicked: the menu acts on this, not on a later selection.
        // The background is a click on the folder itself, so it acts like a single
        // selected folder (lets it offer Pin to sidebar and folder `Extra` entries).
        let paths = if target == Target::Items {
            self.browser.selected_paths()
        } else {
            vec![self.browser.dir().to_path_buf()]
        };
        let folder = target == Target::Background
            || matches!(self.browser.selected_entries().as_slice(), [e] if e.is_folder());
        let package = matches!(self.browser.selected_entries().as_slice(), [e] if e.is_package)
            && target == Target::Items;
        self.replace_menu(
            ctx,
            MenuState::new(req.pos, target, paths, folder).with_package(package),
        );
    }

    /// Right-click on a folder in the sidebar.
    fn open_sidebar_menu(&mut self, ctx: &egui::Context, path: PathBuf, pos: egui::Pos2) {
        self.replace_menu(ctx, MenuState::new(pos, Target::Sidebar, vec![path], true));
    }

    /// Right-click on the address bar: always reachable, however full the folder is.
    fn open_address_menu(&mut self, ctx: &egui::Context, path: PathBuf, pos: egui::Pos2) {
        self.replace_menu(ctx, MenuState::new(pos, Target::Address, vec![path], true));
    }

    /// Show `dir` in a new window: another copy of the app, offset from this window so it
    /// doesn't land exactly on top of it. The copy reads the saved settings but never writes
    /// them, so the windows can't overwrite each other's session.
    fn open_new_window(&mut self, ctx: &egui::Context, dir: PathBuf) {
        const CASCADE: f32 = 30.0;
        let position = ctx
            .input(|i| i.viewport().outer_rect)
            .map(|r| [r.min.x + CASCADE, r.min.y + CASCADE]);
        let args = WindowArgs {
            start: Some(dir),
            position,
            secondary: true,
        };
        if let Err(e) = self.platform.open_new_window(&args) {
            self.actions.fail(e.to_string());
        }
    }

    /// Show `new`. If a menu is already open, close it now and open `new` on the next frame:
    /// egui closes any popup that was open the frame before when a click arrives, so opening
    /// the new menu in the same frame as the right-click would close it again at once.
    fn replace_menu(&mut self, ctx: &egui::Context, new: MenuState) {
        if self.menu.take().is_some() {
            menu::close(ctx);
            self.next_menu = Some(new);
            ctx.request_repaint();
        } else {
            menu::start(ctx);
            self.menu = Some(new);
        }
    }

    fn show_menu(&mut self, ctx: &egui::Context) {
        let Some(state) = self.menu.as_mut() else {
            return;
        };
        let paths = state.paths().to_vec();
        let folder = state.folder();
        let package = state.package();
        let target = state.target();
        let pin = match paths.first() {
            Some(p) if folder && self.favorites.contains(p) => PinChoice::Unpin,
            Some(_) if folder => PinChoice::Pin,
            _ => PinChoice::None,
        };
        let favorite = paths
            .first()
            .filter(|_| target == Target::Sidebar)
            .and_then(|p| self.places.favorites.iter().position(|f| &f.path == p))
            .map(|i| (i, self.places.favorites.len()));
        let extras: &[ExtraItem] = match (target, paths.as_slice()) {
            (Target::Items, [one]) => self.context_menu.menu().items_for(one, folder),
            (Target::Background, _) => self.context_menu.menu().folder_background_items(),
            _ => &[],
        };
        let input = MenuInput {
            folder,
            favorite,
            pin,
            extras,
            package,
            can_paste: self.actions.can_paste(),
            items: &paths,
        };
        let (action, open) = menu::show(ctx, state, &input, &*self.platform);
        if !open {
            self.menu = None;
        }
        if let Some(action) = action {
            self.run_menu_action(ctx, action, target, paths);
        }
    }

    fn run_menu_action(
        &mut self,
        ctx: &egui::Context,
        action: MenuAction,
        target: Target,
        paths: Vec<PathBuf>,
    ) {
        // "The thing this menu was opened on": the item right-clicked, or the folder itself.
        let subject: Option<PathBuf> = match (target, paths.as_slice()) {
            (Target::Items, [one]) => Some(one.clone()),
            (Target::Background, _) => Some(self.browser.dir().to_path_buf()),
            (Target::Sidebar | Target::Address, [one]) => Some(one.clone()),
            _ => None,
        };
        let fail = |this: &mut Self, r: Result<(), explore_platform::PlatformError>| {
            if let Err(e) = r {
                this.actions.fail(e.to_string());
            }
        };
        match action {
            MenuAction::Open => match (target, subject.clone()) {
                (Target::Sidebar | Target::Address, Some(dir)) => self.browser.navigate(dir),
                _ => self.browser.open_paths(&paths),
            },
            MenuAction::ShowPackageContents => {
                if let Some(package) = subject {
                    self.browser.navigate(package);
                }
            }
            MenuAction::OpenInNewWindow => {
                if let Some(dir) = subject {
                    self.open_new_window(ctx, dir);
                }
            }
            MenuAction::OpenInNewTab => {
                if let Some(dir) = subject {
                    self.new_tab(dir);
                }
            }
            MenuAction::OpenExtra(item) => {
                if let Some(path) = subject {
                    self.commands.run(&item, &path);
                }
            }
            MenuAction::OpenWith(app) => {
                if let Some(path) = subject {
                    let r = self.platform.open_with(&path, &app);
                    fail(self, r);
                }
            }
            MenuAction::Cut => self.actions.cut(paths),
            MenuAction::Copy => self.actions.copy(paths),
            MenuAction::CopyPath => {
                let text: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
                ctx.copy_text(text.join("\n"));
                self.actions.say("Copied the path".into());
            }
            MenuAction::Paste => self.actions.paste(self.browser.dir()),
            MenuAction::Rename => {
                if let [only] = paths.as_slice() {
                    self.start_rename_path(only);
                }
            }
            MenuAction::Trash => self.actions.trash(&mut self.browser, paths),
            MenuAction::Delete => self.actions.request_permanent_delete(paths),
            MenuAction::NewFolder => self.new_folder(),
            MenuAction::TogglePin => {
                if let Some(path) = subject {
                    self.toggle_pin(&path);
                }
            }
            MenuAction::Reveal => {
                let path = subject.unwrap_or_else(|| self.browser.dir().to_path_buf());
                let r = self.platform.reveal(&path);
                fail(self, r);
            }
            MenuAction::ShowInSidebar => {
                let path = subject.unwrap_or_else(|| self.browser.dir().to_path_buf());
                self.tree.reveal_and_highlight(&path, &mut self.subdirs);
            }
            MenuAction::Terminal => {
                let dir = subject
                    .filter(|p| p.is_dir())
                    .unwrap_or_else(|| self.browser.dir().to_path_buf());
                let (app, args) = self.terminal_command(&dir);
                let r = self.platform.open_terminal(&dir, app, &args);
                fail(self, r);
            }
            MenuAction::QuickLook => self.toggle_quick_look(),
            MenuAction::Properties => {
                if let Some(path) = subject {
                    self.open_properties(&path);
                }
            }
            MenuAction::Refresh => self.browser.refresh(),
            MenuAction::MoveFavoriteUp | MenuAction::MoveFavoriteDown => {
                if let Some(path) = subject {
                    let delta = if action == MenuAction::MoveFavoriteUp {
                        -1
                    } else {
                        1
                    };
                    self.shift_favorite(&path, delta);
                }
            }
        }
    }

    // ----- drag & drop --------------------------------------------------------------

    /// A drag began on row `i`: drag the whole selection if the row is part of it,
    /// otherwise just that row (which becomes the selection).
    fn begin_row_drag(&mut self, i: usize) {
        if self.rename.is_some() {
            return;
        }
        let Some(path) = self.browser.entry(i).map(|e| e.path.clone()) else {
            return;
        };
        if !self.browser.is_selected(&path) {
            self.browser.click(i, false, false);
        }
        self.drag.start_internal(self.browser.selected_paths());
    }

    fn apply_intents(&mut self, intents: Vec<Intent>) {
        for intent in intents {
            match intent {
                Intent::Navigate(path) => self.browser.navigate(path),
                Intent::Expand(path) => self.tree.expand(&path, &mut self.subdirs),
                Intent::Transfer { paths, dest, kind } => self.actions.transfer(paths, dest, kind),
                Intent::Refresh => self.browser.refresh(),
                Intent::Notice(text) => self.actions.say(text),
                Intent::Error(text) => self.actions.fail(text),
            }
        }
    }

    // ----- panes --------------------------------------------------------------------

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let b = &mut self.browser;
            if nav_button(ui, Arrow::Left, b.can_back(), "Back (⌘[)") {
                b.back();
            }
            if nav_button(ui, Arrow::Right, b.can_forward(), "Forward (⌘])") {
                b.forward();
            }
            if nav_button(ui, Arrow::Up, b.can_up(), "Up (⌘↑)") {
                b.up();
            }
            if ui.button("⟳").on_hover_text("Refresh (⌘R)").clicked() {
                b.refresh();
            }

            // The search box fills whatever the address bar leaves, out to the right edge.
            let bar_width =
                (ui.available_width() - crate::search_box::WIDTH - ui.spacing().item_spacing.x)
                    .max(200.0);
            let action = ui
                .allocate_ui_with_layout(
                    vec2(bar_width, 28.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        self.address.show(
                            ui,
                            self.browser.dir(),
                            AddressCtx {
                                places: &self.places,
                                cache: &mut self.subdirs,
                                show_hidden: self.browser.show_hidden(),
                                targets: &mut self.drag.targets,
                                platform: &*self.platform,
                            },
                        )
                    },
                )
                .inner;
            match action {
                Some(AddressAction::Go(path)) => self.browser.navigate(path),
                Some(AddressAction::Submit(text)) => {
                    // A typed path may be a folder or a file (which is revealed in its folder).
                    self.browser.go_to(expand_tilde(&text, &self.places.home));
                }
                Some(AddressAction::Menu { path, pos }) => {
                    self.open_address_menu(&ui.ctx().clone(), path, pos)
                }
                None => {}
            }
            self.search
                .show(ui, self.browser.search_running(), &*self.platform);
        });
    }

    fn command_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let has_selection = self.browser.selection_len() > 0;
            let one_selected = self.browser.selection_len() == 1;
            let can_paste = self.actions.can_paste();

            if ui
                .button("New folder")
                .on_hover_text(sc("⌘⇧N", "Ctrl+Shift+N"))
                .clicked()
            {
                self.new_folder();
            }
            ui.separator();
            if ui
                .add_enabled(has_selection, egui::Button::new("Cut"))
                .on_hover_text(sc("⌘X", "Ctrl+X"))
                .clicked()
            {
                self.actions.cut(self.browser.selected_paths());
            }
            if ui
                .add_enabled(has_selection, egui::Button::new("Copy"))
                .on_hover_text(sc("⌘C", "Ctrl+C"))
                .clicked()
            {
                self.actions.copy(self.browser.selected_paths());
            }
            if ui
                .add_enabled(can_paste, egui::Button::new("Paste"))
                .on_hover_text(sc("⌘V", "Ctrl+V"))
                .clicked()
            {
                self.actions.paste(self.browser.dir());
            }
            if ui
                .add_enabled(one_selected, egui::Button::new("Rename"))
                .on_hover_text("F2")
                .clicked()
            {
                self.start_rename();
            }
            if ui
                .add_enabled(has_selection, egui::Button::new("Delete"))
                .on_hover_text(format!(
                    "Move to Trash ({}). Add Shift to delete permanently.",
                    sc("⌘⌫ or Fn-Delete", "Delete")
                ))
                .clicked()
            {
                let paths = self.browser.selected_paths();
                self.actions.trash(&mut self.browser, paths);
            }
            let undo_label = self.actions.undo_label();
            let undo = ui.add_enabled(undo_label.is_some(), egui::Button::new("Undo"));
            if let Some(label) = &undo_label
                && undo
                    .on_hover_text(format!("Undo {label} ({})", sc("⌘Z", "Ctrl+Z")))
                    .clicked()
            {
                self.actions.undo(&mut self.browser);
            }
            ui.separator();

            let sort = self.browser.sort();
            ui.menu_button("Sort", |ui| {
                for (label, key) in [
                    ("Name", SortKey::Name),
                    ("Date modified", SortKey::Modified),
                    ("Type", SortKey::Type),
                    ("Size", SortKey::Size),
                ] {
                    if ui.radio(sort.key == key, label).clicked() {
                        self.browser.set_sort(SortSpec { key, ..sort });
                        ui.close();
                    }
                }
                ui.separator();
                if ui.radio(sort.ascending, "Ascending").clicked() {
                    self.browser.set_sort(SortSpec {
                        ascending: true,
                        ..sort
                    });
                    ui.close();
                }
                if ui.radio(!sort.ascending, "Descending").clicked() {
                    self.browser.set_sort(SortSpec {
                        ascending: false,
                        ..sort
                    });
                    ui.close();
                }
                ui.separator();
                // Off: files and folders are ordered together, as the sort key says.
                let mut folders_first = sort.folders_first;
                if ui.checkbox(&mut folders_first, "Folders first").clicked() {
                    self.browser.set_sort(SortSpec {
                        folders_first,
                        ..sort
                    });
                    ui.close();
                }
            });
            ui.menu_button("View", |ui| {
                for (label, mode) in [
                    (
                        format!("Details  {}", sc("⌘⌥1", "Ctrl+Alt+1")),
                        ViewMode::Details,
                    ),
                    (
                        format!("Icons  {}", sc("⌘⌥2", "Ctrl+Alt+2")),
                        ViewMode::Icons,
                    ),
                ] {
                    if ui.radio(self.view == mode, label).clicked() {
                        self.view = mode;
                        ui.close();
                    }
                }
            });
            let mut show_hidden = self.browser.show_hidden();
            if ui
                .checkbox(&mut show_hidden, "Show hidden")
                .on_hover_text(sc("⌘⇧.", "Ctrl+Shift+."))
                .changed()
            {
                self.browser.toggle_hidden();
            }
            ui.checkbox(&mut self.preview_open, "Preview")
                .on_hover_text(sc("⌥P", "Alt+P"));
            ui.separator();
            if ui
                .add(egui::Button::new("Settings").selected(self.settings.is_some()))
                .on_hover_text(settings_window::shortcut())
                .clicked()
            {
                self.toggle_settings();
            }
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            let n = self.browser.len();
            match self.browser.search_query() {
                Some(q) => {
                    ui.label(format!(
                        "{n} result{} for “{q}”",
                        if n == 1 { "" } else { "s" }
                    ));
                }
                None => {
                    ui.label(format!("{n} item{}", if n == 1 { "" } else { "s" }));
                }
            }
            let picked = self.browser.selected_entries();
            if !picked.is_empty() {
                ui.separator();
                let bytes: u64 = picked
                    .iter()
                    .filter(|e| !e.is_folder())
                    .map(|e| e.size)
                    .sum();
                match picked.as_slice() {
                    [one] => {
                        ui.label(&one.name);
                        if !one.is_folder() {
                            ui.weak(format_size(one.size));
                        }
                    }
                    many => {
                        ui.label(format!("{} selected", many.len()));
                        if bytes > 0 {
                            ui.weak(format_size(bytes));
                        }
                    }
                }
            }
            if self.actions.jobs.is_busy() {
                ui.separator();
                ui.spinner();
            }
            let error_color = ui.visuals().error_fg_color;
            if let Some(notice) = self.actions.notice() {
                ui.separator();
                if notice.is_error {
                    ui.label(RichText::new(&notice.text).color(error_color));
                } else {
                    ui.weak(&notice.text);
                }
            }
            let problem = self
                .rename_error
                .clone()
                .or_else(|| self.browser.error().map(str::to_owned));
            if let Some(err) = problem {
                ui.separator();
                ui.label(RichText::new(err).color(error_color));
                if ui.small_button("✕").clicked() {
                    self.rename_error = None;
                    self.browser.clear_error();
                }
            }
        });
    }

    fn file_list(&mut self, ui: &mut egui::Ui) -> DetailsOutput {
        let search_root = self.browser.dir().to_path_buf();
        let searching = self.browser.search_query().is_some();
        let actions = &self.actions;
        let input = DetailsInput {
            targets: &mut self.drag.targets,
            is_cut: &|p| actions.is_cut(p),
            rename: self.rename.as_mut(),
            platform: &*self.platform,
            search_root: searching.then_some(search_root.as_path()),
        };
        let shown = match self.view {
            ViewMode::Details => details::show(ui, &mut self.browser, &mut self.icons, input),
            ViewMode::Icons => grid::show(
                ui,
                &mut self.browser,
                &mut self.icons,
                &mut self.thumbs,
                input,
            ),
        };
        if self.browser.is_empty() && !self.browser.is_loading() {
            ui.add_space(24.0);
            let text = match (searching, self.browser.search_running()) {
                (true, true) => "Searching…",
                (true, false) => "No matches",
                (false, _) => "This folder is empty",
            };
            ui.vertical_centered(|ui| ui.weak(text));
        }
        shown
    }
}

impl eframe::App for ExploreApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.draw(ui, Some(&*frame));
    }

    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        self.drag.raw_input_hook(raw_input);
    }

    fn on_exit(&mut self) {
        if self.settings_path.is_some() {
            let now = self.saved.clone();
            // Window size and the like were saved as they changed; this catches the tail.
            let last = Settings {
                tabs: self.current_tab_dirs(),
                active_tab: self.active,
                favorites: Some(self.favorites.clone()),
                view: self.view,
                preview_pane: self.preview_open,
                show_hidden: self.browser.show_hidden(),
                sort: self.browser.sort(),
                sidebar_width: self.sidebar_width,
                terminal: self.terminal.clone(),
                ..now
            };
            self.write_settings(last);
        }
    }
}

impl ExploreApp {
    fn current_tab_dirs(&self) -> Vec<PathBuf> {
        self.tabs
            .iter()
            .map(|slot| match slot {
                TabSlot::Active => self.browser.dir().to_path_buf(),
                TabSlot::Parked(t) => t.browser.dir().to_path_buf(),
            })
            .collect()
    }

    /// One frame of the whole window. Separate from `App::ui` so tests can run it without
    /// an `eframe::Frame`.
    fn draw(&mut self, ui: &mut egui::Ui, window: Option<&dyn HasWindowHandle>) {
        let ctx = ui.ctx().clone();
        self.sync(&ctx);
        let intents = self
            .drag
            .update(&ctx, window, &mut self.icons, self.browser.dir());
        self.apply_intents(intents);
        // Escape belongs to a favorite drag in progress before it belongs to anything else.
        if self.tree.is_dragging()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.tree.cancel_drag();
        }
        self.shortcuts(&ctx);
        self.persist(&ctx);

        let mut tab_action = None;
        egui::Panel::top("tabs").show(ui, |ui| {
            ui.add_space(3.0);
            tab_action = tabs::bar(ui, &self.tab_titles());
            ui.add_space(2.0);
        });
        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(4.0);
            self.toolbar(ui);
            ui.add_space(2.0);
            self.command_bar(ui);
            ui.add_space(2.0);
        });
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        let mut sidebar_output = NavOutput::default();
        let sidebar = egui::Panel::left("sidebar")
            .resizable(true)
            .default_size(self.sidebar_width)
            .size_range(140.0..=420.0)
            .show(ui, |ui| {
                let mut nav = NavCtx {
                    places: &self.places,
                    cache: &mut self.subdirs,
                    icons: &mut self.icons,
                    current: self.browser.dir(),
                    show_hidden: self.browser.show_hidden(),
                    targets: &mut self.drag.targets,
                };
                sidebar_output = self.tree.show(ui, &mut nav);
            });
        self.sidebar_width = sidebar.response.rect.width();
        if let Some(path) = sidebar_output.go {
            self.browser.navigate(path);
        }
        if let Some(path) = sidebar_output.new_tab {
            self.new_tab(path);
        }
        if let Some((from, slot)) = sidebar_output.reorder {
            self.move_favorite(from, slot);
        }
        if let Some((path, pos)) = sidebar_output.context {
            self.open_sidebar_menu(&ctx, path, pos);
        }
        if self.preview_open {
            egui::Panel::right("preview")
                .resizable(true)
                .default_size(300.0)
                .size_range(200.0..=600.0)
                .show(ui, |ui| {
                    self.preview.show(
                        ui,
                        &self.browser,
                        &mut self.icons,
                        &mut self.thumbs,
                        &*self.platform,
                    );
                });
        }
        let mut shown = None;
        egui::CentralPanel::default().show(ui, |ui| shown = Some(self.file_list(ui)));

        if let Some(action) = tab_action {
            match action {
                TabAction::Select(i) => self.select_tab(i),
                TabAction::Close(i) => self.close_tab(&ctx, i),
                TabAction::New => self.new_tab(self.browser.dir().to_path_buf()),
            }
        }
        if let Some(shown) = shown {
            if let Some(outcome) = shown.rename {
                self.finish_rename(outcome);
            }
            if let Some(i) = shown.drag_started {
                self.begin_row_drag(i);
            }
            if let Some(req) = shown.context {
                self.open_menu(&ctx, req);
            }
            if let Some(path) = shown
                .middle_clicked
                .and_then(|i| self.browser.entry(i))
                .map(|e| e.path.clone())
            {
                self.new_tab(path);
            }
        }
        self.show_menu(&ctx);
        self.properties
            .retain_mut(|w| w.show(&ctx, &mut self.icons));
        if let Some(settings) = &mut self.settings {
            let shown = settings.show(&ctx, &*self.platform, &self.places.home);
            if let Some(terminal) = shown.terminal {
                self.terminal = terminal; // `persist` writes it, in the window that saves
            }
            if !shown.open {
                self.settings = None;
            }
        }
        dialogs::show(&ctx, &mut self.actions);
    }
}

#[derive(Clone, Copy)]
enum Arrow {
    Left,
    Right,
    Up,
}

/// A toolbar arrow button. The arrows are painted rather than typed so they look the same
/// whichever font is in use.
fn nav_button(ui: &mut egui::Ui, arrow: Arrow, enabled: bool, tooltip: &str) -> bool {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(30.0, 26.0), sense);
    let visuals = if enabled {
        ui.style().interact(&response)
    } else {
        ui.style().noninteractive()
    };
    if enabled && (response.hovered() || response.has_focus()) {
        ui.painter().rect_filled(rect, 4.0, visuals.weak_bg_fill);
    }
    let color = if enabled {
        ui.visuals().text_color()
    } else {
        ui.visuals().weak_text_color().gamma_multiply(0.5)
    };
    let stroke = Stroke::new(1.6, color);
    let c = rect.center();
    let (tail, tip, wing_a, wing_b) = match arrow {
        Arrow::Left => (
            pos2(c.x + 6.0, c.y),
            pos2(c.x - 6.0, c.y),
            vec2(5.0, -5.0),
            vec2(5.0, 5.0),
        ),
        Arrow::Right => (
            pos2(c.x - 6.0, c.y),
            pos2(c.x + 6.0, c.y),
            vec2(-5.0, -5.0),
            vec2(-5.0, 5.0),
        ),
        Arrow::Up => (
            pos2(c.x, c.y + 6.0),
            pos2(c.x, c.y - 6.0),
            vec2(-5.0, 5.0),
            vec2(5.0, 5.0),
        ),
    };
    let painter = ui.painter();
    painter.line_segment([tail, tip], stroke);
    painter.line_segment([tip, tip + wing_a], stroke);
    painter.line_segment([tip, tip + wing_b], stroke);
    enabled && response.on_hover_text(tooltip).clicked()
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Event, Key, Modifiers, RawInput};
    use explore_core::settings::TerminalConfig;

    use crate::browser::SearchMode;

    use super::*;
    use crate::testing::FakePlatform;
    use explore_core::context_menu::ContextMenu;
    use explore_platform::CommandSpec;

    fn app() -> (ExploreApp, egui::Context) {
        let ctx = egui::Context::default();
        let app = ExploreApp::new(Arc::new(FakePlatform::default()), ctx.clone(), None);
        (app, ctx)
    }

    fn key(key: Key, modifiers: Modifiers) -> Event {
        Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    /// Feed `events` through one frame and return what the app read from them.
    fn keys_for(events: Vec<Event>, modifiers: Modifiers) -> Keys {
        let (mut app, ctx) = app();
        let mut keys = None;
        let input = RawInput {
            events,
            modifiers,
            ..RawInput::default()
        };
        let _ = ctx.run_ui(input, |ui| keys = Some(app.read_keys(ui.ctx())));
        keys.unwrap()
    }

    const CMD: Modifiers = Modifiers::COMMAND;

    #[test]
    fn plain_backspace_goes_up_but_command_backspace_trashes() {
        let k = keys_for(vec![key(Key::Backspace, Modifiers::NONE)], Modifiers::NONE);
        assert!(k.up && !k.trash);
        let k = keys_for(vec![key(Key::Backspace, CMD)], CMD);
        assert!(k.trash && !k.up, "⌘⌫ must not also navigate up");
    }

    #[test]
    fn shift_delete_is_permanent_and_plain_delete_is_the_trash() {
        let k = keys_for(vec![key(Key::Delete, Modifiers::NONE)], Modifiers::NONE);
        assert!(k.trash && !k.delete);
        let k = keys_for(vec![key(Key::Delete, Modifiers::SHIFT)], Modifiers::SHIFT);
        assert!(k.delete && !k.trash);
        let k = keys_for(
            vec![key(Key::Backspace, CMD | Modifiers::ALT)],
            CMD | Modifiers::ALT,
        );
        assert!(k.delete && !k.trash && !k.up);
    }

    #[test]
    fn arrows_move_and_shift_extends() {
        let k = keys_for(vec![key(Key::ArrowDown, Modifiers::NONE)], Modifiers::NONE);
        assert_eq!((k.step, k.extend), (1, false));
        let k = keys_for(vec![key(Key::ArrowUp, Modifiers::SHIFT)], Modifiers::SHIFT);
        assert_eq!((k.step, k.extend), (-1, true));
        let k = keys_for(vec![key(Key::ArrowUp, CMD)], CMD);
        assert!(
            k.up && k.step == 0,
            "⌘↑ goes to the parent folder, not up a row"
        );
        let k = keys_for(vec![key(Key::End, Modifiers::SHIFT)], Modifiers::SHIFT);
        assert!(k.end && k.extend);
    }

    #[test]
    fn command_shortcuts() {
        assert!(keys_for(vec![key(Key::A, CMD)], CMD).select_all);
        assert!(keys_for(vec![key(Key::Z, CMD)], CMD).undo);
        assert!(
            keys_for(
                vec![key(Key::N, CMD | Modifiers::SHIFT)],
                CMD | Modifiers::SHIFT
            )
            .new_folder
        );
        assert!(keys_for(vec![key(Key::F2, Modifiers::NONE)], Modifiers::NONE).rename);
        assert!(keys_for(vec![key(Key::Enter, Modifiers::NONE)], Modifiers::NONE).open);
    }

    #[test]
    fn clipboard_events_map_to_copy_cut_paste() {
        assert!(keys_for(vec![Event::Copy], CMD).copy);
        assert!(keys_for(vec![Event::Cut], CMD).cut);
        assert!(keys_for(vec![Event::Paste("note.txt".into())], CMD).paste);
    }

    #[test]
    fn typed_text_feeds_type_to_select_but_not_with_command_held() {
        let k = keys_for(vec![Event::Text("d".into())], Modifiers::NONE);
        assert_eq!(k.typed, "d");
        let k = keys_for(vec![Event::Text("d".into())], CMD);
        assert!(k.typed.is_empty());
    }

    #[test]
    fn list_shortcuts_are_ignored_while_a_text_field_has_focus() {
        let (mut app, ctx) = app();
        // Frame 1: a text field takes focus.
        let mut text = String::new();
        let _ = ctx.run_ui(RawInput::default(), |ui| {
            let r = ui.text_edit_singleline(&mut text);
            r.request_focus();
        });
        // Frame 2: keys typed into it must not trigger file operations.
        let mut keys = None;
        let input = RawInput {
            events: vec![
                key(Key::Backspace, Modifiers::NONE),
                key(Key::Delete, Modifiers::NONE),
            ],
            ..RawInput::default()
        };
        let _ = ctx.run_ui(input, |ui| {
            let _ = ui.text_edit_singleline(&mut text);
            keys = Some(app.read_keys(ui.ctx()));
        });
        let k = keys.unwrap();
        assert!(!k.up && !k.trash);
    }

    #[test]
    fn navigation_shortcuts_still_work_with_command_held() {
        let k = keys_for(vec![key(Key::OpenBracket, CMD)], CMD);
        assert!(k.back);
        let k = keys_for(vec![key(Key::L, CMD)], CMD);
        assert!(k.locate);
    }

    // ----- full-frame smoke tests: run the real layout and dialogs headlessly -------

    use std::time::Duration;

    use eframe::egui::Rect;

    /// A stand-in window handle: the fake platform ignores it, but the app only asks the
    /// platform for the pointer or a native drag when it has a window.
    struct FakeWindow;

    impl HasWindowHandle for FakeWindow {
        fn window_handle(
            &self,
        ) -> Result<raw_window_handle::WindowHandle<'_>, raw_window_handle::HandleError> {
            let raw =
                raw_window_handle::RawWindowHandle::Web(raw_window_handle::WebWindowHandle::new(1));
            // SAFETY: a web handle refers to no real resource, so it can't dangle.
            Ok(unsafe { raw_window_handle::WindowHandle::borrow_raw(raw) })
        }
    }

    fn frame(app: &mut ExploreApp, ctx: &egui::Context) {
        frame_with(app, ctx, RawInput::default());
    }

    fn frame_with(app: &mut ExploreApp, ctx: &egui::Context, mut input: RawInput) {
        input.screen_rect = Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1100.0, 700.0)));
        let _ = ctx.run_ui(input, |ui| app.draw(ui, Some(&FakeWindow)));
    }

    fn settle(app: &mut ExploreApp, ctx: &egui::Context) {
        let start = Instant::now();
        loop {
            frame(app, ctx);
            if !app.browser.is_loading() && !app.actions.jobs.is_busy() {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "timed out");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// An app showing a temp folder holding `a.txt`, `b.txt` and `d/`.
    fn app_on_files() -> (ExploreApp, egui::Context, tempfile::TempDir) {
        let (app, ctx, dir, _platform) = app_on_files_with_platform();
        (app, ctx, dir)
    }

    fn app_on_files_with_platform() -> (
        ExploreApp,
        egui::Context,
        tempfile::TempDir,
        Arc<FakePlatform>,
    ) {
        app_on_files_in(tempfile::tempdir().unwrap())
    }

    /// A folder with a very short path. A temp dir under `/var/folders` has a long path with a
    /// random name, whose breadcrumbs sometimes overflow the address bar (and are then laid
    /// out right to left); tests that click at fixed places along the bar need this instead.
    fn short_temp_dir() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("x")
            .tempdir_in("/tmp")
            .unwrap()
    }

    fn app_on_files_in(
        dir: tempfile::TempDir,
    ) -> (
        ExploreApp,
        egui::Context,
        tempfile::TempDir,
        Arc<FakePlatform>,
    ) {
        std::fs::write(dir.path().join("a.txt"), "a").unwrap();
        std::fs::write(dir.path().join("b.txt"), "b").unwrap();
        std::fs::create_dir(dir.path().join("d")).unwrap();
        let ctx = egui::Context::default();
        let platform = Arc::new(FakePlatform::default());
        let mut app = ExploreApp::new(
            platform.clone(),
            ctx.clone(),
            Some(dir.path().to_path_buf()),
        );
        settle(&mut app, &ctx);
        (app, ctx, dir, platform)
    }

    #[test]
    fn a_folder_renders_with_and_without_a_selection() {
        let (mut app, ctx, _dir) = app_on_files();
        assert_eq!(app.browser.len(), 3);
        frame(&mut app, &ctx);
        app.browser.select_all();
        frame(&mut app, &ctx);
        app.browser.clear_selection();
        frame(&mut app, &ctx);
    }

    #[test]
    fn the_rename_box_takes_focus_and_commits() {
        let (mut app, ctx, dir) = app_on_files();
        app.browser.click(1, false, false); // a.txt (folders first: d, a.txt, b.txt)
        app.start_rename();
        frame(&mut app, &ctx);
        assert!(
            app.rename.as_ref().is_some_and(|r| !r.focus),
            "focus was granted"
        );
        // Type a new name and press Enter.
        app.rename.as_mut().unwrap().text = "renamed.txt".into();
        let input = RawInput {
            events: vec![key(Key::Enter, Modifiers::NONE)],
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1100.0, 700.0))),
            ..RawInput::default()
        };
        let _ = ctx.run_ui(input, |ui| app.draw(ui, Some(&FakeWindow)));
        settle(&mut app, &ctx);
        assert!(dir.path().join("renamed.txt").exists());
        assert!(!dir.path().join("a.txt").exists());
        assert!(app.rename.is_none());
    }

    #[test]
    fn a_refused_rename_keeps_the_box_open_with_a_message() {
        let (mut app, ctx, dir) = app_on_files();
        app.browser.click(1, false, false); // a.txt
        app.start_rename();
        frame(&mut app, &ctx);
        app.finish_rename(RenameOutcome::Commit("b.txt".into()));
        assert!(app.rename.is_some(), "still editing");
        assert!(
            app.rename_error
                .as_deref()
                .is_some_and(|m| m.contains("already exists"))
        );
        assert!(dir.path().join("a.txt").exists());
        frame(&mut app, &ctx);
        app.finish_rename(RenameOutcome::Cancel);
        assert!(app.rename.is_none());
    }

    #[test]
    fn the_delete_confirmation_and_the_progress_window_render() {
        let (mut app, ctx, dir) = app_on_files();
        app.actions
            .request_permanent_delete(vec![dir.path().join("a.txt")]);
        frame(&mut app, &ctx);
        assert!(app.actions.is_blocking());
        app.actions.confirm_delete = None;

        // A job that is running (started, not yet collected) shows the progress window.
        app.actions.jobs.submit(crate::jobs::JobSpec::Delete {
            paths: vec![dir.path().join("b.txt")],
        });
        let _ = app.actions.jobs.poll(); // starts it
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1100.0, 700.0))),
            ..RawInput::default()
        };
        let _ = ctx.run_ui(input, |ui| {
            crate::dialogs::show_after(ui.ctx(), &mut app.actions, Duration::ZERO);
        });
        settle(&mut app, &ctx);
    }

    #[test]
    fn a_name_clash_shows_the_dialog_and_the_answer_resumes_the_job() {
        let (mut app, ctx, dir) = app_on_files();
        std::fs::create_dir(dir.path().join("d/x")).unwrap();
        std::fs::write(dir.path().join("d/a.txt"), "old").unwrap();
        app.actions.jobs.submit(crate::jobs::JobSpec::Transfer {
            kind: explore_core::ops::TransferKind::Copy,
            sources: vec![dir.path().join("a.txt")],
            dest_dir: dir.path().join("d"),
        });
        let start = Instant::now();
        while !app.actions.is_blocking() {
            frame(&mut app, &ctx);
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "no clash question appeared"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        frame(&mut app, &ctx); // the modal is drawn
        app.actions
            .jobs
            .answer_conflict(explore_core::ops::Resolution::KeepBoth);
        settle(&mut app, &ctx);
        assert!(dir.path().join("d/a copy.txt").exists());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("d/a.txt")).unwrap(),
            "old"
        );
    }

    #[test]
    fn cut_items_render_faded_and_new_folder_starts_a_rename() {
        let (mut app, ctx, _dir) = app_on_files();
        app.browser.click(1, false, false);
        app.actions.cut(app.browser.selected_paths());
        frame(&mut app, &ctx);
        app.new_folder();
        settle(&mut app, &ctx);
        assert!(
            app.rename
                .as_ref()
                .is_some_and(|r| r.is_dir && r.text == "New folder")
        );
        frame(&mut app, &ctx);
    }

    // ----- drag & drop, end to end --------------------------------------------------

    fn pointer_at(app: &mut ExploreApp, ctx: &egui::Context, pos: egui::Pos2) {
        let input = RawInput {
            events: vec![Event::PointerMoved(pos)],
            ..RawInput::default()
        };
        frame_with(app, ctx, input);
    }

    fn release_at(
        app: &mut ExploreApp,
        ctx: &egui::Context,
        pos: egui::Pos2,
        modifiers: Modifiers,
    ) {
        let events = vec![Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers,
        }];
        frame_with(
            app,
            ctx,
            RawInput {
                events,
                modifiers,
                ..RawInput::default()
            },
        );
    }

    /// Start dragging `name` and let the drop targets register.
    fn drag_row(app: &mut ExploreApp, ctx: &egui::Context, index: usize) {
        app.browser.click(index, false, false);
        app.drag.start_internal(app.browser.selected_paths());
        frame(app, ctx);
        frame(app, ctx);
    }

    fn center_of(app: &ExploreApp, path: &std::path::Path) -> egui::Pos2 {
        app.drag
            .targets
            .rect_of(path)
            .unwrap_or_else(|| panic!("{path:?} is not a drop target"))
            .center()
    }

    #[test]
    fn dragging_a_file_onto_a_folder_row_moves_it() {
        let (mut app, ctx, dir) = app_on_files();
        drag_row(&mut app, &ctx, 1); // a.txt (folders first: d, a.txt, b.txt)
        let d = dir.path().join("d");
        let at = center_of(&app, &d);
        pointer_at(&mut app, &ctx, at);
        release_at(&mut app, &ctx, at, Modifiers::NONE);
        settle(&mut app, &ctx);
        assert!(dir.path().join("d/a.txt").exists());
        assert!(!dir.path().join("a.txt").exists());
        assert!(!app.drag.is_active(), "the drag is over");
        assert_eq!(app.actions.undo_label().as_deref(), Some("move of 1 item"));
    }

    #[test]
    fn holding_option_copies_instead() {
        let (mut app, ctx, dir) = app_on_files();
        drag_row(&mut app, &ctx, 1);
        let at = center_of(&app, &dir.path().join("d"));
        let input = RawInput {
            events: vec![Event::PointerMoved(at)],
            modifiers: Modifiers::ALT,
            ..RawInput::default()
        };
        frame_with(&mut app, &ctx, input);
        release_at(&mut app, &ctx, at, Modifiers::ALT);
        settle(&mut app, &ctx);
        assert!(dir.path().join("d/a.txt").exists() && dir.path().join("a.txt").exists());
    }

    #[test]
    fn a_multi_selection_drags_together() {
        let (mut app, ctx, dir) = app_on_files();
        app.browser.click(1, false, false);
        app.browser.click(2, true, false); // a.txt + b.txt
        app.drag.start_internal(app.browser.selected_paths());
        frame(&mut app, &ctx);
        frame(&mut app, &ctx);
        let at = center_of(&app, &dir.path().join("d"));
        pointer_at(&mut app, &ctx, at);
        release_at(&mut app, &ctx, at, Modifiers::NONE);
        settle(&mut app, &ctx);
        assert!(dir.path().join("d/a.txt").exists() && dir.path().join("d/b.txt").exists());
    }

    #[test]
    fn a_folder_dropped_onto_itself_is_refused_and_nothing_moves() {
        let (mut app, ctx, dir) = app_on_files();
        drag_row(&mut app, &ctx, 0); // d/
        let d = dir.path().join("d");
        let at = center_of(&app, &d);
        pointer_at(&mut app, &ctx, at);
        release_at(&mut app, &ctx, at, Modifiers::NONE);
        settle(&mut app, &ctx);
        let notice = app.actions.notice().expect("the refusal is reported");
        assert!(notice.is_error && notice.text.contains("into itself"));
        assert!(d.is_dir());
    }

    #[test]
    fn dropping_on_the_folder_you_are_in_does_nothing() {
        let (mut app, ctx, dir) = app_on_files();
        drag_row(&mut app, &ctx, 1);
        let empty_area = pos2(700.0, 500.0); // the list's background, below the rows
        pointer_at(&mut app, &ctx, empty_area);
        release_at(&mut app, &ctx, empty_area, Modifiers::NONE);
        settle(&mut app, &ctx);
        assert!(
            dir.path().join("a.txt").exists(),
            "an in-place move is a no-op"
        );
        assert!(app.actions.notice().is_none_or(|n| !n.is_error));
        assert!(!app.drag.is_active());
    }

    #[test]
    fn escape_cancels_a_drag() {
        let (mut app, ctx, dir) = app_on_files();
        drag_row(&mut app, &ctx, 1);
        let at = center_of(&app, &dir.path().join("d"));
        pointer_at(&mut app, &ctx, at);
        frame_with(
            &mut app,
            &ctx,
            RawInput {
                events: vec![key(Key::Escape, Modifiers::NONE)],
                ..RawInput::default()
            },
        );
        assert!(!app.drag.is_active());
        release_at(&mut app, &ctx, at, Modifiers::NONE);
        settle(&mut app, &ctx);
        assert!(dir.path().join("a.txt").exists(), "nothing was dropped");
    }

    #[test]
    fn hovering_a_folder_opens_it() {
        let (mut app, ctx, dir) = app_on_files();
        drag_row(&mut app, &ctx, 1);
        let d = dir.path().join("d");
        let at = center_of(&app, &d);
        pointer_at(&mut app, &ctx, at);
        std::thread::sleep(crate::dnd::SPRING_DELAY + Duration::from_millis(100));
        frame(&mut app, &ctx);
        settle(&mut app, &ctx);
        assert_eq!(
            app.browser.dir(),
            d,
            "the folder opened while the drag continues"
        );
        assert!(app.drag.is_active());
    }

    #[test]
    fn hovering_the_folder_being_dragged_does_not_open_it() {
        let (mut app, ctx, dir) = app_on_files();
        drag_row(&mut app, &ctx, 0); // d/
        let d = dir.path().join("d");
        let at = center_of(&app, &d);
        pointer_at(&mut app, &ctx, at);
        std::thread::sleep(crate::dnd::SPRING_DELAY + Duration::from_millis(100));
        frame(&mut app, &ctx);
        settle(&mut app, &ctx);
        assert_eq!(
            app.browser.dir(),
            dir.path(),
            "still in the original folder"
        );
    }

    fn hover_files(app: &mut ExploreApp, ctx: &egui::Context, files: &[&std::path::Path]) {
        let hovered = files
            .iter()
            .map(|p| egui::HoveredFile {
                path: Some(p.to_path_buf()),
                mime: String::new(),
            })
            .collect();
        frame_with(
            app,
            ctx,
            RawInput {
                hovered_files: hovered,
                ..RawInput::default()
            },
        );
    }

    fn drop_files(app: &mut ExploreApp, ctx: &egui::Context, files: &[&std::path::Path]) {
        let dropped = files
            .iter()
            .map(|p| egui::DroppedFile {
                path: Some(p.to_path_buf()),
                ..egui::DroppedFile::default()
            })
            .collect();
        frame_with(
            app,
            ctx,
            RawInput {
                dropped_files: dropped,
                ..RawInput::default()
            },
        );
    }

    fn cursor(platform: &FakePlatform, pos: egui::Pos2, modifiers: explore_core::dnd::Modifiers) {
        *platform.pointer.lock().unwrap() = Some(explore_platform::PointerState {
            x: pos.x,
            y: pos.y,
            modifiers,
        });
    }

    #[test]
    fn files_dragged_in_from_another_app_land_on_the_folder_under_the_cursor() {
        let (mut app, ctx, dir, platform) = app_on_files_with_platform();
        // A file living elsewhere, as if dragged from Finder.
        let elsewhere = tempfile::tempdir().unwrap();
        let incoming = elsewhere.path().join("incoming.txt");
        std::fs::write(&incoming, "hi").unwrap();

        hover_files(&mut app, &ctx, &[&incoming]);
        hover_files(&mut app, &ctx, &[&incoming]);
        assert!(app.drag.is_active(), "an external drag is a session");
        let at = center_of(&app, &dir.path().join("d"));
        cursor(&platform, at, explore_core::dnd::Modifiers::default());
        hover_files(&mut app, &ctx, &[&incoming]);
        drop_files(&mut app, &ctx, &[&incoming]);
        settle(&mut app, &ctx);

        assert!(
            dir.path().join("d/incoming.txt").exists(),
            "dropped into the folder row"
        );
        assert!(!app.drag.is_active());
    }

    #[test]
    fn dropping_in_the_list_background_uses_the_current_folder_and_option_copies() {
        let (mut app, ctx, dir, platform) = app_on_files_with_platform();
        let elsewhere = tempfile::tempdir().unwrap();
        let incoming = elsewhere.path().join("incoming.txt");
        std::fs::write(&incoming, "hi").unwrap();

        hover_files(&mut app, &ctx, &[&incoming]);
        hover_files(&mut app, &ctx, &[&incoming]);
        let alt = explore_core::dnd::Modifiers {
            alt: true,
            ..Default::default()
        };
        cursor(&platform, pos2(700.0, 500.0), alt);
        drop_files(&mut app, &ctx, &[&incoming]);
        settle(&mut app, &ctx);

        assert!(dir.path().join("incoming.txt").exists());
        assert!(incoming.exists(), "Option means copy: the original stays");
    }

    #[test]
    fn a_drop_with_no_files_says_so() {
        let (mut app, ctx, _dir, _platform) = app_on_files_with_platform();
        let dropped = vec![egui::DroppedFile::default()]; // e.g. a Photos drag: no path
        frame_with(
            &mut app,
            &ctx,
            RawInput {
                dropped_files: dropped,
                ..RawInput::default()
            },
        );
        assert!(app.actions.notice().unwrap().is_error);
    }

    #[test]
    fn leaving_the_window_hands_the_drag_to_the_system() {
        let (mut app, ctx, dir, platform) = app_on_files_with_platform();
        drag_row(&mut app, &ctx, 1);
        let at = center_of(&app, &dir.path().join("d"));
        // Press inside, then the pointer leaves the window with the button still down.
        frame_with(
            &mut app,
            &ctx,
            RawInput {
                events: vec![
                    Event::PointerMoved(at),
                    Event::PointerButton {
                        pos: at,
                        button: egui::PointerButton::Primary,
                        pressed: true,
                        modifiers: Modifiers::NONE,
                    },
                ],
                ..RawInput::default()
            },
        );
        frame_with(
            &mut app,
            &ctx,
            RawInput {
                events: vec![Event::PointerGone],
                ..RawInput::default()
            },
        );

        let started = platform.drag_outs.lock().unwrap().clone();
        assert_eq!(started, [vec![dir.path().join("a.txt")]]);
        assert!(app.drag.is_active(), "a native drag is running");

        // The other app takes the drop; our side is told and cleans up.
        let on_end = platform.drag_end.lock().unwrap().take().unwrap();
        on_end(explore_platform::DragOutcome::Dropped(
            explore_core::dnd::DropEffect::Move,
        ));
        frame(&mut app, &ctx);
        assert!(!app.drag.is_active());
        assert!(app.actions.notice().unwrap().text.contains("Moved"));

        // egui never saw the mouse-up (the system swallowed it); we synthesize one.
        let mut raw = RawInput::default();
        app.drag.raw_input_hook(&mut raw);
        assert!(
            raw.events
                .iter()
                .any(|e| matches!(e, Event::PointerButton { pressed: false, .. }))
        );
        let mut again = RawInput::default();
        app.drag.raw_input_hook(&mut again);
        assert!(again.events.is_empty(), "only once");
    }

    /// The floating "Move to X" label must stay on one line, however narrow the room.
    #[test]
    fn the_drag_label_does_not_wrap() {
        let (mut app, ctx, _dir, platform) = app_on_files_with_platform();
        let elsewhere = tempfile::tempdir().unwrap();
        let incoming = elsewhere.path().join("incoming.txt");
        std::fs::write(&incoming, "hi").unwrap();
        hover_files(&mut app, &ctx, &[&incoming]);
        hover_files(&mut app, &ctx, &[&incoming]);
        // Near the right edge of the window, where a floating label has the least room.
        let at = pos2(1060.0, 500.0);
        cursor(&platform, at, explore_core::dnd::Modifiers::default());
        for _ in 0..3 {
            hover_files(&mut app, &ctx, &[&incoming]); // a few frames so the area settles
        }
        let rect = ctx
            .memory(|m| m.area_rect(egui::Id::new("drag-ghost")))
            .expect("the ghost was shown");
        eprintln!("ghost area: {rect:?}");
        let line = ctx.global_style().text_styles[&egui::TextStyle::Body].size;
        assert!(
            rect.height() < line * 2.5,
            "label wrapped onto several lines: {rect:?}"
        );
    }

    /// Moving from a target with a short name to one with a long name changes the label
    /// text; it must not be squeezed into the previous label's width.
    #[test]
    fn the_drag_label_does_not_wrap_when_its_text_grows() {
        let (mut app, ctx, dir, platform) = app_on_files_with_platform();
        let elsewhere = tempfile::tempdir().unwrap();
        let incoming = elsewhere.path().join("incoming.txt");
        std::fs::write(&incoming, "hi").unwrap();
        hover_files(&mut app, &ctx, &[&incoming]);
        hover_files(&mut app, &ctx, &[&incoming]);

        let short = center_of(&app, &dir.path().join("d")); // "Move to d"
        cursor(&platform, short, explore_core::dnd::Modifiers::default());
        for _ in 0..3 {
            hover_files(&mut app, &ctx, &[&incoming]);
        }
        let narrow = ctx
            .memory(|m| m.area_rect(egui::Id::new("drag-ghost")))
            .unwrap();

        // Now the long-named current folder (the list background).
        cursor(
            &platform,
            pos2(500.0, 500.0),
            explore_core::dnd::Modifiers::default(),
        );
        hover_files(&mut app, &ctx, &[&incoming]); // ONE frame: no time to settle
        let after = ctx
            .memory(|m| m.area_rect(egui::Id::new("drag-ghost")))
            .unwrap();
        eprintln!("short label: {narrow:?}\nfirst frame after growing: {after:?}");
        let line = ctx.global_style().text_styles[&egui::TextStyle::Body].size;
        assert!(
            after.height() < line * 2.5,
            "wrapped when the text grew: {after:?}"
        );
    }

    /// The same for a drag that starts in our own list (name row plus label row).
    #[test]
    fn the_internal_drag_ghost_does_not_wrap_when_its_label_grows() {
        let (mut app, ctx, dir) = app_on_files();
        drag_row(&mut app, &ctx, 1); // a.txt
        let at = center_of(&app, &dir.path().join("d"));
        pointer_at(&mut app, &ctx, at); // "Move to d"
        pointer_at(&mut app, &ctx, at);
        pointer_at(&mut app, &ctx, pos2(500.0, 500.0)); // the long-named current folder: "Copy to …" / no-op
        let alt = RawInput {
            events: vec![Event::PointerMoved(pos2(510.0, 500.0))],
            modifiers: Modifiers::ALT,
            ..RawInput::default()
        };
        frame_with(&mut app, &ctx, alt); // Option: "Copy to <long temp folder name>"
        let rect = ctx
            .memory(|m| m.area_rect(egui::Id::new("drag-ghost")))
            .unwrap();
        let line = ctx.global_style().text_styles[&egui::TextStyle::Body].size;
        assert!(rect.height() < line * 4.0, "the ghost wrapped: {rect:?}");
    }

    // ----- M4: tabs, search, menu, properties, quick look, views, settings -----------

    fn names(app: &ExploreApp) -> Vec<String> {
        (0..app.browser.len())
            .map(|i| app.browser.entry(i).unwrap().name.clone())
            .collect()
    }

    #[test]
    fn a_new_tab_opens_the_same_folder_and_each_tab_keeps_its_own_state() {
        let (mut app, ctx, dir) = app_on_files();
        app.browser.click(1, false, false); // a.txt selected in tab 0
        app.new_tab(dir.path().to_path_buf());
        settle(&mut app, &ctx);
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.active, 1);
        assert_eq!(app.browser.selection_len(), 0, "the new tab starts fresh");

        // Move the new tab into d/, then flip back: tab 0 must be exactly as we left it.
        app.browser.navigate(dir.path().join("d"));
        settle(&mut app, &ctx);
        app.select_tab(0);
        settle(&mut app, &ctx);
        assert_eq!(app.browser.dir(), dir.path());
        assert_eq!(app.browser.selected_paths(), [dir.path().join("a.txt")]);

        app.select_tab(1);
        settle(&mut app, &ctx);
        assert_eq!(app.browser.dir(), dir.path().join("d"));
        let titles = app.tab_titles();
        assert_eq!(titles.len(), 2);
        assert!(
            titles[1].1 && !titles[0].1,
            "the active flag follows the selected tab"
        );
        assert_eq!(titles[1].0, "d");
    }

    #[test]
    fn switching_tabs_while_the_address_is_being_edited_shows_the_new_tabs_address() {
        let (mut app, ctx, dir) = app_on_files();
        app.new_tab(dir.path().join("d"));
        settle(&mut app, &ctx);
        app.address.start_editing(&dir.path().join("d"));
        frames(&mut app, &ctx, 3);
        assert!(app.address.is_editing());

        app.select_tab(0);
        frames(&mut app, &ctx, 3);
        assert_eq!(app.browser.dir(), dir.path());
        assert!(
            !app.address.is_editing(),
            "the bar still shows the other tab's path: {:?}",
            app.address.text()
        );
    }

    #[test]
    fn closing_tabs_keeps_the_right_one_active() {
        let (mut app, ctx, dir) = app_on_files();
        let root = dir.path().to_path_buf();
        app.new_tab(root.join("d")); // tab 1 (active)
        app.new_tab(root.clone()); // tab 2 (active)
        settle(&mut app, &ctx);
        assert_eq!((app.tabs.len(), app.active), (3, 2));

        app.close_tab(&ctx, 0); // an earlier tab: the active one is unchanged
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.browser.dir(), root);
        assert_eq!(app.active, 1);

        app.close_tab(&ctx, 1); // the active tab: its neighbour takes over
        settle(&mut app, &ctx);
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.active, 0);
        assert_eq!(app.browser.dir(), root.join("d"));
    }

    #[test]
    fn cycling_wraps_around() {
        let (mut app, ctx, dir) = app_on_files();
        app.new_tab(dir.path().to_path_buf());
        app.new_tab(dir.path().to_path_buf());
        settle(&mut app, &ctx);
        assert_eq!(app.active, 2);
        app.cycle_tab(1);
        assert_eq!(app.active, 0);
        app.cycle_tab(-1);
        assert_eq!(app.active, 2);
    }

    #[test]
    fn the_last_tab_closing_closes_the_window() {
        let (mut app, ctx, _dir) = app_on_files();
        let mut closed = false;
        let input = RawInput::default();
        let _ = ctx.run_ui(input, |ui| {
            app.close_tab(ui.ctx(), 0);
            closed = ui.ctx().viewport(|v| {
                v.commands
                    .iter()
                    .any(|c| matches!(c, egui::ViewportCommand::Close))
            });
        });
        assert!(closed);
        assert_eq!(
            app.tabs.len(),
            1,
            "the tab list is untouched; the window is closing"
        );
    }

    #[test]
    fn typing_in_the_search_box_searches_and_navigating_clears_it() {
        let (mut app, ctx, dir) = app_on_files();
        std::fs::write(dir.path().join("d/needle.txt"), "").unwrap();
        app.search.text = "needle".into();
        app.search.applied = "needle".into();
        app.browser.set_search("needle", SearchMode::Name);
        let start = Instant::now();
        while app.browser.search_running() {
            frame(&mut app, &ctx);
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(2));
        }
        frame(&mut app, &ctx);
        assert_eq!(names(&app), ["needle.txt"]);
        assert_eq!(app.search.text, "needle");

        // Leaving the folder ends the search, and the box empties to match.
        app.browser.navigate(dir.path().join("d"));
        settle(&mut app, &ctx);
        frame(&mut app, &ctx);
        assert!(app.browser.search_query().is_none());
        assert!(
            app.search.text.is_empty(),
            "the search box followed the browser"
        );
    }

    #[test]
    fn toggling_search_mode_switches_between_name_and_content_results() {
        let (mut app, ctx, dir) = app_on_files();
        std::fs::write(dir.path().join("d").join("secret.log"), "needle").unwrap();

        fn wait_for_search(app: &mut ExploreApp, ctx: &egui::Context) {
            let start = Instant::now();
            while app.browser.search_running() {
                frame(app, ctx);
                assert!(start.elapsed() < Duration::from_secs(5));
                std::thread::sleep(Duration::from_millis(2));
            }
            frame(app, ctx);
        }

        app.search.text = "needle".into();
        app.search.applied = "needle".into();
        app.browser.set_search("needle", SearchMode::Name);
        wait_for_search(&mut app, &ctx);
        assert!(names(&app).is_empty(), "no file is named needle");

        // The same query, now matched against file contents instead.
        app.search.mode = SearchMode::Contents;
        app.browser.set_search("needle", SearchMode::Contents);
        wait_for_search(&mut app, &ctx);
        assert_eq!(names(&app), ["secret.log"]);
    }

    #[test]
    fn clicking_the_mode_button_toggles_between_name_and_content_search() {
        let (mut app, ctx, _dir) = app_on_files();
        frames(&mut app, &ctx, 3);
        assert_eq!(app.search.mode, SearchMode::Name);

        let search = search_frame_rect(&ctx);
        let mode_button = pos2(search.right() - 20.0, search.center().y);
        click_at(&mut app, &ctx, mode_button);
        assert_eq!(app.search.mode, SearchMode::Contents);

        click_at(&mut app, &ctx, mode_button);
        assert_eq!(app.search.mode, SearchMode::Name);
    }

    #[test]
    fn escape_clears_a_search_before_it_clears_the_selection() {
        let (mut app, ctx, _dir) = app_on_files();
        app.search.text = "a".into();
        app.search.applied = "a".into();
        app.browser.set_search("a", SearchMode::Name);
        frame(&mut app, &ctx);
        app.browser.click(0, false, false);
        frame_with(
            &mut app,
            &ctx,
            RawInput {
                events: vec![key(Key::Escape, Modifiers::NONE)],
                ..RawInput::default()
            },
        );
        assert!(
            app.browser.search_query().is_none(),
            "first Esc ends the search"
        );
        assert!(app.search.text.is_empty());
    }

    #[test]
    fn find_shortcut_focuses_the_search_box() {
        let k = keys_for(vec![key(Key::F, Modifiers::COMMAND)], Modifiers::COMMAND);
        assert!(k.find);
    }

    fn row_of(app: &ExploreApp, name: &str) -> usize {
        (0..app.browser.len())
            .find(|&i| app.browser.entry(i).unwrap().name == name)
            .unwrap()
    }

    #[test]
    fn right_clicking_an_unselected_row_selects_it_then_the_menu_draws() {
        let (mut app, ctx, dir) = app_on_files();
        app.browser.click(row_of(&app, "b.txt"), false, false);
        let a = row_of(&app, "a.txt");
        app.open_menu(
            &ctx,
            ContextRequest {
                row: Some(a),
                pos: pos2(300.0, 200.0),
            },
        );
        assert_eq!(
            app.browser.selected_paths(),
            [dir.path().join("a.txt")],
            "Explorer selects what you right-click"
        );
        frame(&mut app, &ctx);
        frame(&mut app, &ctx);
        assert!(
            app.menu.is_some(),
            "the menu stays open while nothing dismisses it"
        );
    }

    #[test]
    fn right_clicking_a_selected_row_keeps_the_multi_selection() {
        let (mut app, ctx, _dir) = app_on_files();
        app.browser.select_all();
        app.open_menu(
            &ctx,
            ContextRequest {
                row: Some(1),
                pos: pos2(300.0, 200.0),
            },
        );
        assert_eq!(app.browser.selection_len(), 3);
    }

    #[test]
    fn right_clicking_the_background_clears_the_selection() {
        let (mut app, ctx, _dir) = app_on_files();
        app.browser.select_all();
        app.open_menu(
            &ctx,
            ContextRequest {
                row: None,
                pos: pos2(700.0, 500.0),
            },
        );
        assert_eq!(app.browser.selection_len(), 0);
        frame(&mut app, &ctx);
    }

    #[test]
    fn menu_actions_reach_the_operating_system() {
        let (mut app, ctx, dir, platform) = app_on_files_with_platform();
        let a = dir.path().join("a.txt");
        app.browser.click(row_of(&app, "a.txt"), false, false);

        app.run_menu_action(
            &ctx,
            MenuAction::Reveal,
            Target::Items,
            app.browser.selected_paths(),
        );
        assert_eq!(*platform.revealed.lock().unwrap(), std::slice::from_ref(&a));

        app.run_menu_action(
            &ctx,
            MenuAction::OpenWith("/Applications/TextEdit.app".into()),
            Target::Items,
            app.browser.selected_paths(),
        );
        assert_eq!(
            *platform.opened_with.lock().unwrap(),
            [(a.clone(), "/Applications/TextEdit.app".into())]
        );

        // On the background the subject is the folder being viewed.
        app.run_menu_action(&ctx, MenuAction::Terminal, Target::Background, Vec::new());
        assert_eq!(
            *platform.terminals.lock().unwrap(),
            [(dir.path().to_path_buf(), None, Vec::<String>::new())]
        );

        // "Terminal here" on a selected folder opens that folder.
        app.browser.click(row_of(&app, "d"), false, false);
        app.run_menu_action(
            &ctx,
            MenuAction::Terminal,
            Target::Items,
            app.browser.selected_paths(),
        );
        assert_eq!(
            platform
                .terminals
                .lock()
                .unwrap()
                .last()
                .map(|(p, _, _)| p.clone()),
            Some(dir.path().join("d"))
        );
    }

    #[test]
    fn a_configured_terminal_apps_args_are_passed_through_exactly_as_written() {
        let dir = tempfile::tempdir().unwrap();
        let platform = Arc::new(FakePlatform::default());
        let settings = Settings {
            terminal: Some(TerminalConfig {
                command: "kitty".into(),
                args: vec!["--working-directory".into(), "{path}".into()],
            }),
            ..Settings::default()
        };
        let ctx = egui::Context::default();
        let mut app = ExploreApp::build(
            platform.clone(),
            ctx.clone(),
            Some(dir.path().to_path_buf()),
            settings,
            None,
        );
        app.run_menu_action(&ctx, MenuAction::Terminal, Target::Background, Vec::new());
        assert_eq!(
            platform.terminals.lock().unwrap().last(),
            Some(&(
                dir.path().to_path_buf(),
                Some("kitty".into()),
                vec![
                    "--working-directory".to_string(),
                    dir.path().display().to_string()
                ]
            ))
        );
    }

    #[test]
    fn a_configured_terminal_app_with_no_args_gets_none_not_a_default() {
        // No implicit "--working-directory" injected: this is the config author's job, the
        // same as context-menu.json entries never having placeholders added for them.
        let dir = tempfile::tempdir().unwrap();
        let platform = Arc::new(FakePlatform::default());
        let settings = Settings {
            terminal: Some(TerminalConfig {
                command: "kitty".into(),
                args: Vec::new(),
            }),
            ..Settings::default()
        };
        let ctx = egui::Context::default();
        let mut app = ExploreApp::build(
            platform.clone(),
            ctx.clone(),
            Some(dir.path().to_path_buf()),
            settings,
            None,
        );
        app.run_menu_action(&ctx, MenuAction::Terminal, Target::Background, Vec::new());
        assert_eq!(
            platform.terminals.lock().unwrap().last(),
            Some(&(dir.path().to_path_buf(), Some("kitty".into()), Vec::new()))
        );
    }

    #[test]
    fn configured_terminal_args_override_the_default_flag_and_order() {
        // Some terminals want a different flag, or {path} somewhere other than last.
        let dir = tempfile::tempdir().unwrap();
        let platform = Arc::new(FakePlatform::default());
        let settings = Settings {
            terminal: Some(TerminalConfig {
                command: "kitty".into(),
                args: vec!["-d".into(), "{path}".into(), "--hold".into()],
            }),
            ..Settings::default()
        };
        let ctx = egui::Context::default();
        let mut app = ExploreApp::build(
            platform.clone(),
            ctx.clone(),
            Some(dir.path().to_path_buf()),
            settings,
            None,
        );
        app.run_menu_action(&ctx, MenuAction::Terminal, Target::Background, Vec::new());
        assert_eq!(
            platform.terminals.lock().unwrap().last(),
            Some(&(
                dir.path().to_path_buf(),
                Some("kitty".into()),
                vec![
                    "-d".to_string(),
                    dir.path().display().to_string(),
                    "--hold".to_string()
                ]
            ))
        );
    }

    #[test]
    fn menu_edit_actions_use_the_selection() {
        let (mut app, ctx, dir, platform) = app_on_files_with_platform();
        app.browser.click(row_of(&app, "a.txt"), false, false);
        app.run_menu_action(
            &ctx,
            MenuAction::Copy,
            Target::Items,
            app.browser.selected_paths(),
        );
        assert_eq!(platform.clipboard_files(), [dir.path().join("a.txt")]);
        app.run_menu_action(
            &ctx,
            MenuAction::CopyPath,
            Target::Items,
            app.browser.selected_paths(),
        );
        assert!(app.actions.notice().unwrap().text.contains("path"));
        app.run_menu_action(
            &ctx,
            MenuAction::Delete,
            Target::Items,
            app.browser.selected_paths(),
        );
        assert!(
            app.actions.confirm_delete.is_some(),
            "permanent delete still asks first"
        );
    }

    #[test]
    fn open_in_new_tab_uses_the_selected_folder() {
        let (mut app, ctx, dir) = app_on_files();
        app.browser.click(row_of(&app, "d"), false, false);
        app.run_menu_action(
            &ctx,
            MenuAction::OpenInNewTab,
            Target::Items,
            app.browser.selected_paths(),
        );
        settle(&mut app, &ctx);
        assert_eq!(app.tabs.len(), 2);
        assert_eq!(app.browser.dir(), dir.path().join("d"));
    }

    #[test]
    fn pinning_adds_a_sidebar_favorite_and_unpinning_removes_it() {
        let (mut app, ctx, dir) = app_on_files();
        let d = dir.path().join("d");
        app.browser.click(row_of(&app, "d"), false, false);
        app.run_menu_action(
            &ctx,
            MenuAction::TogglePin,
            Target::Items,
            app.browser.selected_paths(),
        );
        assert!(app.favorites.contains(&d));
        assert!(
            app.places
                .favorites
                .iter()
                .any(|f| f.path == d && f.name == "d")
        );
        frame(&mut app, &ctx);
        app.run_menu_action(
            &ctx,
            MenuAction::TogglePin,
            Target::Items,
            app.browser.selected_paths(),
        );
        assert!(!app.favorites.contains(&d));
        assert!(!app.places.favorites.iter().any(|f| f.path == d));
    }

    #[test]
    fn merging_places_never_duplicates_a_folder() {
        let base = Places {
            favorites: vec![Place {
                name: "Home".into(),
                path: "/h".into(),
            }],
            locations: vec![],
            home: "/h".into(),
        };
        let list = default_favorites(&base, &["/h".into(), "/x".into(), "/x".into()], &[]);
        assert_eq!(list, [PathBuf::from("/h"), PathBuf::from("/x")]);
    }

    #[test]
    fn quick_look_toggles_and_needs_a_selection() {
        let (mut app, ctx, dir, platform) = app_on_files_with_platform();
        app.toggle_quick_look();
        assert!(
            platform.quick_looks.lock().unwrap().is_empty(),
            "nothing selected: nothing to show"
        );

        app.browser.click(row_of(&app, "a.txt"), false, false);
        app.toggle_quick_look();
        assert_eq!(
            *platform.quick_looks.lock().unwrap(),
            [vec![dir.path().join("a.txt")]]
        );
        assert!(app.quick_look.is_some());
        frame(&mut app, &ctx);

        app.toggle_quick_look(); // Space again closes it
        assert!(app.quick_look.is_none());
        assert_eq!(
            platform.quick_looks.lock().unwrap().len(),
            1,
            "closing must not start another"
        );
    }

    #[test]
    fn quick_look_is_hidden_and_inert_when_the_platform_does_not_support_it() {
        let (mut app, ctx, _dir, platform) = app_on_files_with_platform();
        *platform.quick_look_unsupported.lock().unwrap() = true;

        let labels = menu_labels_for(&mut app, &ctx, "a.txt");
        assert!(!labels.contains(&"Quick Look".into()), "{labels:?}");

        app.browser.click(row_of(&app, "a.txt"), false, false);
        app.toggle_quick_look();
        assert!(
            platform.quick_looks.lock().unwrap().is_empty(),
            "Space must do nothing, not fail with a notice"
        );
        assert!(app.quick_look.is_none());
    }

    #[test]
    fn a_properties_window_opens_once_per_item_and_renders() {
        let (mut app, ctx, dir) = app_on_files();
        app.browser.click(row_of(&app, "a.txt"), false, false);
        app.open_properties_for_selection();
        app.open_properties_for_selection();
        assert_eq!(app.properties.len(), 1);
        frame(&mut app, &ctx);
        app.open_properties(&dir.path().join("d"));
        assert_eq!(app.properties.len(), 2);
        frame(&mut app, &ctx);
        app.open_properties(&dir.path().join("missing"));
        assert!(
            app.actions.notice().unwrap().is_error,
            "an unreadable item is reported"
        );
    }

    #[test]
    fn the_icon_view_renders_and_keeps_the_same_selection() {
        let (mut app, ctx, _dir) = app_on_files();
        app.view = ViewMode::Icons;
        app.browser.click(1, false, false);
        frame(&mut app, &ctx);
        frame(&mut app, &ctx);
        assert!(app.browser.grid_cols() >= 1);
        assert_eq!(app.browser.selection_len(), 1);
        app.browser.select_all();
        app.rename = None;
        app.start_rename(); // several selected: nothing to rename
        frame(&mut app, &ctx);
    }

    #[test]
    fn the_icon_view_can_rename_in_place() {
        let (mut app, ctx, dir) = app_on_files();
        app.view = ViewMode::Icons;
        app.browser.click(row_of(&app, "a.txt"), false, false);
        app.start_rename();
        frame(&mut app, &ctx);
        assert!(
            app.rename.as_ref().is_some_and(|r| !r.focus),
            "the box took focus in the grid"
        );
        app.finish_rename(RenameOutcome::Commit("grid.txt".into()));
        settle(&mut app, &ctx);
        assert!(dir.path().join("grid.txt").exists());
    }

    #[test]
    fn the_preview_pane_shows_the_start_of_a_text_file() {
        let (mut app, ctx, dir) = app_on_files();
        std::fs::write(dir.path().join("readme.md"), "# hello preview").unwrap();
        app.browser.refresh();
        settle(&mut app, &ctx);
        app.preview_open = true;
        app.browser.click(row_of(&app, "readme.md"), false, false);
        frame(&mut app, &ctx);
        assert_eq!(app.preview.loaded_text(), Some("# hello preview"));

        app.browser.click(row_of(&app, "d"), false, false); // a folder has no text preview
        frame(&mut app, &ctx);
        assert_eq!(app.preview.loaded_text(), None);

        app.browser.select_all(); // several items
        frame(&mut app, &ctx);
        app.browser.clear_selection(); // none
        frame(&mut app, &ctx);
    }

    #[test]
    fn a_folder_with_an_image_renders_in_the_icon_view() {
        let (mut app, ctx, dir) = app_on_files();
        std::fs::write(dir.path().join("pic.png"), b"not really a png").unwrap();
        app.browser.refresh();
        settle(&mut app, &ctx);
        app.view = ViewMode::Icons;
        frame(&mut app, &ctx); // the fake platform can't make a thumbnail: falls back to the icon
        frame(&mut app, &ctx);
    }

    // ----- settings -----------------------------------------------------------------

    fn app_with_settings(settings: Settings, path: Option<PathBuf>) -> (ExploreApp, egui::Context) {
        let ctx = egui::Context::default();
        let app = ExploreApp::build(
            Arc::new(FakePlatform::default()),
            ctx.clone(),
            None,
            settings,
            path,
        );
        (app, ctx)
    }

    #[test]
    fn saved_settings_are_restored() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let settings = Settings {
            show_hidden: true,
            sort: SortSpec {
                key: SortKey::Size,
                ascending: false,
                folders_first: false,
            },
            view: ViewMode::Icons,
            preview_pane: true,
            tabs: vec![a.clone(), b.clone(), dir.path().join("gone")],
            active_tab: 1,
            pinned: vec![a.clone()],
            ..Settings::default()
        };
        let (mut app, ctx) = app_with_settings(settings, None);
        settle(&mut app, &ctx);
        assert_eq!(app.view, ViewMode::Icons);
        assert!(app.preview_open && app.browser.show_hidden());
        assert_eq!(app.browser.sort().key, SortKey::Size);
        assert!(
            !app.browser.sort().folders_first,
            "the folders-first choice is restored too"
        );
        assert_eq!(
            app.tabs.len(),
            2,
            "a folder that no longer exists is dropped"
        );
        assert_eq!(app.browser.dir(), b);
        assert!(
            app.places.favorites.iter().any(|f| f.path == a),
            "pinned folders are restored"
        );
    }

    #[test]
    fn an_explicit_start_folder_beats_the_saved_tabs() {
        let dir = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let settings = Settings {
            tabs: vec![other.path().to_path_buf()],
            ..Settings::default()
        };
        let ctx = egui::Context::default();
        let app = ExploreApp::build(
            Arc::new(FakePlatform::default()),
            ctx,
            Some(dir.path().to_path_buf()),
            settings,
            None,
        );
        assert_eq!(app.tabs.len(), 1);
        assert_eq!(app.browser.dir(), dir.path());
    }

    #[test]
    fn changes_are_saved_after_a_short_delay_and_on_exit() {
        let cfg = tempfile::tempdir().unwrap();
        let path = cfg.path().join("settings.json");
        let (mut app, ctx) = app_with_settings(Settings::default(), Some(path.clone()));
        settle(&mut app, &ctx);

        app.preview_open = true;
        app.view = ViewMode::Icons;
        let start = Instant::now();
        while Settings::load(&path).view != ViewMode::Icons {
            frame(&mut app, &ctx);
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "settings were never saved"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let saved = Settings::load(&path);
        assert!(saved.preview_pane);
        assert_eq!(saved.tabs.len(), 1);

        // A change made just before quitting is written by on_exit, without waiting.
        app.view = ViewMode::Details;
        eframe::App::on_exit(&mut app);
        assert_eq!(Settings::load(&path).view, ViewMode::Details);
    }

    #[test]
    fn without_a_settings_path_nothing_is_written() {
        let (mut app, ctx) = app_with_settings(Settings::default(), None);
        app.view = ViewMode::Icons;
        frame(&mut app, &ctx);
        eframe::App::on_exit(&mut app); // must simply do nothing
    }

    #[test]
    fn the_tab_bar_and_toolbar_render_with_several_tabs() {
        let (mut app, ctx, dir) = app_on_files();
        for _ in 0..3 {
            app.new_tab(dir.path().to_path_buf());
        }
        settle(&mut app, &ctx);
        frame(&mut app, &ctx);
        assert_eq!(app.tab_titles().len(), 4);
    }

    // ----- the context menu must act on the item it was opened on -------------------

    /// Press and release the primary button at `pos`.
    fn click_at(app: &mut ExploreApp, ctx: &egui::Context, pos: egui::Pos2) {
        pointer_at(app, ctx, pos);
        for pressed in [true, false] {
            let events = vec![Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }];
            frame_with(
                app,
                ctx,
                RawInput {
                    events,
                    ..RawInput::default()
                },
            );
        }
    }

    /// Where the first entry ("Open") of the open menu is.
    fn first_menu_entry(app: &mut ExploreApp, ctx: &egui::Context) -> egui::Pos2 {
        frame(app, ctx);
        frame(app, ctx);
        let rect = ctx
            .memory(|m| m.area_rect(egui::Id::new("context-menu")))
            .expect("the menu is showing");
        rect.min + vec2(30.0, 16.0)
    }

    #[test]
    fn clicking_a_menu_entry_that_overlaps_the_list_acts_on_the_right_click_target() {
        let (mut app, ctx, dir, platform) = app_on_files_with_platform();
        let a = row_of(&app, "a.txt");
        // Open the menu right over the list rows, as a real right-click does.
        app.open_menu(
            &ctx,
            ContextRequest {
                row: Some(a),
                pos: pos2(300.0, 200.0),
            },
        );
        let open = first_menu_entry(&mut app, &ctx);
        click_at(&mut app, &ctx, open);
        settle(&mut app, &ctx);
        assert_eq!(
            *platform.opened.lock().unwrap(),
            [dir.path().join("a.txt")],
            "\"Open\" from the menu must open the file it was opened on"
        );
        // Clicking a menu entry is not a click on the list underneath it.
        assert_eq!(
            app.browser.selected_paths(),
            [dir.path().join("a.txt")],
            "the click on the menu must not deselect the file"
        );
    }

    #[test]
    fn clicking_a_menu_entry_in_the_icon_view_acts_on_the_right_click_target() {
        let (mut app, ctx, dir, platform) = app_on_files_with_platform();
        app.view = ViewMode::Icons;
        frame(&mut app, &ctx);
        let a = row_of(&app, "a.txt");
        app.open_menu(
            &ctx,
            ContextRequest {
                row: Some(a),
                pos: pos2(300.0, 250.0),
            },
        );
        let open = first_menu_entry(&mut app, &ctx);
        click_at(&mut app, &ctx, open);
        settle(&mut app, &ctx);
        assert_eq!(*platform.opened.lock().unwrap(), [dir.path().join("a.txt")]);
        assert_eq!(
            app.browser.selected_paths(),
            [dir.path().join("a.txt")],
            "the click on the menu must not deselect the file"
        );
    }

    #[test]
    fn a_menu_acts_on_what_it_was_opened_on_even_if_the_selection_changes_meanwhile() {
        let (mut app, ctx, dir, platform) = app_on_files_with_platform();
        let a = row_of(&app, "a.txt");
        app.open_menu(
            &ctx,
            ContextRequest {
                row: Some(a),
                pos: pos2(300.0, 200.0),
            },
        );
        app.browser.clear_selection(); // e.g. a stray click elsewhere
        app.browser.click(row_of(&app, "b.txt"), false, false);
        let paths = app.menu.as_ref().unwrap().paths().to_vec();
        app.run_menu_action(&ctx, MenuAction::Copy, Target::Items, paths);
        assert_eq!(platform.clipboard_files(), [dir.path().join("a.txt")]);
    }

    #[test]
    fn clicking_the_empty_list_area_still_clears_the_selection() {
        let (mut app, ctx, _dir) = app_on_files();
        app.browser.click(1, false, false);
        frame(&mut app, &ctx);
        click_at(&mut app, &ctx, pos2(700.0, 500.0));
        assert_eq!(app.browser.selection_len(), 0);
    }

    // ----- scroll position is remembered through the real views ---------------------

    /// A folder holding 300 files and a small sub-folder `d`, opened in an app.
    fn app_on_a_long_folder() -> (ExploreApp, egui::Context, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        for n in 0..300 {
            std::fs::write(dir.path().join(format!("f{n:03}.txt")), "").unwrap();
        }
        std::fs::create_dir(dir.path().join("d")).unwrap();
        std::fs::write(dir.path().join("d/only.txt"), "").unwrap();
        let ctx = egui::Context::default();
        let mut app = ExploreApp::new(
            Arc::new(FakePlatform::default()),
            ctx.clone(),
            Some(dir.path().to_path_buf()),
        );
        settle(&mut app, &ctx);
        for _ in 0..3 {
            frame(&mut app, &ctx);
        }
        (app, ctx, dir)
    }

    fn frames(app: &mut ExploreApp, ctx: &egui::Context, n: usize) {
        for _ in 0..n {
            frame(app, ctx);
        }
    }

    fn assert_near(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 0.03,
            "scrolled to {actual}, expected about {expected}"
        );
    }

    fn back_restores_the_scroll_position(view: ViewMode) {
        let (mut app, ctx, dir) = app_on_a_long_folder();
        app.view = view;
        frames(&mut app, &ctx, 3);

        app.browser.scroll_to_fraction(0.66);
        frames(&mut app, &ctx, 3);
        assert_near(app.browser.scroll_fraction(), 0.66);

        // Into a small folder: it starts at the top (there is nothing to scroll anyway).
        app.browser.navigate(dir.path().join("d"));
        settle(&mut app, &ctx);
        frames(&mut app, &ctx, 3);
        assert_near(app.browser.scroll_fraction(), 0.0);

        // Back: the long list returns to about two thirds of the way down.
        app.browser.back();
        settle(&mut app, &ctx);
        frames(&mut app, &ctx, 3);
        assert_near(app.browser.scroll_fraction(), 0.66);
    }

    #[test]
    fn back_restores_the_scroll_position_in_the_details_view() {
        back_restores_the_scroll_position(ViewMode::Details);
    }

    #[test]
    fn back_restores_the_scroll_position_in_the_icon_view() {
        back_restores_the_scroll_position(ViewMode::Icons);
    }

    #[test]
    fn up_restores_the_parents_scroll_position() {
        let (mut app, ctx, dir) = app_on_a_long_folder();
        app.browser.scroll_to_fraction(0.4);
        frames(&mut app, &ctx, 3);
        app.browser.navigate(dir.path().join("d"));
        settle(&mut app, &ctx);
        frames(&mut app, &ctx, 3);
        app.browser.up();
        settle(&mut app, &ctx);
        frames(&mut app, &ctx, 3);
        assert_eq!(app.browser.dir(), dir.path());
        assert_near(app.browser.scroll_fraction(), 0.4);
    }

    #[test]
    fn a_folder_with_a_few_more_files_still_lands_near_the_same_place() {
        let (mut app, ctx, dir) = app_on_a_long_folder();
        app.browser.scroll_to_fraction(0.66);
        frames(&mut app, &ctx, 3);
        app.browser.navigate(dir.path().join("d"));
        settle(&mut app, &ctx);
        frames(&mut app, &ctx, 2);
        // The folder gains files while we're away.
        for n in 300..315 {
            std::fs::write(dir.path().join(format!("f{n:03}.txt")), "").unwrap();
        }
        app.browser.back();
        settle(&mut app, &ctx);
        frames(&mut app, &ctx, 3);
        assert_near(app.browser.scroll_fraction(), 0.66);
    }

    // ----- clicking outside the list must not disturb its selection ------------------

    /// One frame in a window of the given size.
    fn frame_sized(
        app: &mut ExploreApp,
        ctx: &egui::Context,
        size: egui::Vec2,
        events: Vec<Event>,
    ) {
        let input = RawInput {
            screen_rect: Some(egui::Rect::from_min_size(pos2(0.0, 0.0), size)),
            events,
            ..RawInput::default()
        };
        let _ = ctx.run_ui(input, |ui| app.draw(ui, Some(&FakeWindow)));
    }

    /// Click every few points across the right-hand preview pane and check the selection
    /// survives each click. The table used to overflow its panel and swallow those clicks.
    fn preview_pane_clicks_keep_selection(size: egui::Vec2, view: ViewMode) {
        let (mut app, ctx, dir) = app_on_files();
        app.view = view;
        app.preview_open = true;
        for _ in 0..3 {
            frame_sized(&mut app, &ctx, size, vec![]);
        }
        // The pane is the right-hand 300 points (its default width).
        for x in (0..14).map(|n| size.x - 290.0 + n as f32 * 20.0) {
            for y in [60.0, 200.0, 320.0, size.y - 80.0] {
                app.browser.click(row_of(&app, "a.txt"), false, false);
                frame_sized(&mut app, &ctx, size, vec![]);
                let pos = pos2(x, y);
                frame_sized(&mut app, &ctx, size, vec![Event::PointerMoved(pos)]);
                for pressed in [true, false] {
                    let e = Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Modifiers::NONE,
                    };
                    frame_sized(&mut app, &ctx, size, vec![e]);
                }
                if app.browser.dir() != dir.path() {
                    // The click hit something with its own action (e.g. a toolbar button).
                    app.browser.navigate(dir.path().to_path_buf());
                    settle(&mut app, &ctx);
                    continue;
                }
                assert_eq!(
                    app.browser.selected_paths(),
                    [dir.path().join("a.txt")],
                    "a click at ({x}, {y}) in the preview pane cleared the selection ({view:?}, {size:?})"
                );
            }
        }
    }

    #[test]
    fn clicking_the_preview_pane_keeps_the_selection_in_the_details_view() {
        preview_pane_clicks_keep_selection(vec2(1100.0, 700.0), ViewMode::Details);
    }

    #[test]
    fn clicking_the_preview_pane_keeps_the_selection_in_a_narrow_window() {
        // Narrow enough that the table used to overflow well under the pane.
        preview_pane_clicks_keep_selection(vec2(800.0, 600.0), ViewMode::Details);
    }

    #[test]
    fn clicking_the_preview_pane_keeps_the_selection_in_the_icon_view() {
        preview_pane_clicks_keep_selection(vec2(1100.0, 700.0), ViewMode::Icons);
    }

    #[test]
    fn clicking_the_list_background_still_clears_the_selection_with_the_pane_open() {
        let (mut app, ctx, _dir) = app_on_files();
        app.preview_open = true;
        app.browser.click(1, false, false);
        frames(&mut app, &ctx, 3);
        click_at(&mut app, &ctx, pos2(500.0, 500.0)); // list area, below the rows
        assert_eq!(app.browser.selection_len(), 0);
    }

    // ----- context menu: the whole row lights up, and the sidebar can unpin --------------

    /// Every filled rectangle in one frame's output, flattened.
    fn filled_rects(output: &egui::FullOutput) -> Vec<(egui::Rect, egui::Color32)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(egui::Rect, egui::Color32)>) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Rect(r) if r.fill.a() > 0 => out.push((r.rect, r.fill)),
                _ => {}
            }
        }
        let mut rects = Vec::new();
        output
            .shapes
            .iter()
            .for_each(|c| walk(&c.shape, &mut rects));
        rects
    }

    #[test]
    fn hovering_a_menu_entry_highlights_the_whole_row() {
        let (mut app, ctx, _dir) = app_on_files();
        let a = row_of(&app, "a.txt");
        app.open_menu(
            &ctx,
            ContextRequest {
                row: Some(a),
                pos: pos2(300.0, 200.0),
            },
        );
        let entry = first_menu_entry(&mut app, &ctx);
        let menu = ctx
            .memory(|m| m.area_rect(egui::Id::new("context-menu")))
            .unwrap();

        let mut hover = |events: Vec<Event>| {
            let input = RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    pos2(0.0, 0.0),
                    vec2(1100.0, 700.0),
                )),
                events,
                ..RawInput::default()
            };
            ctx.run_ui(input, |ui| app.draw(ui, Some(&FakeWindow)))
        };
        hover(vec![Event::PointerMoved(entry)]);
        let output = hover(vec![Event::PointerMoved(entry + vec2(1.0, 0.0))]);

        // A fill spanning most of the menu's width, on the hovered line.
        let row = filled_rects(&output).into_iter().find(|(r, _)| {
            r.contains(entry) && r.height() < 40.0 && r.width() > menu.width() * 0.8
        });
        assert!(
            row.is_some(),
            "no full-width highlight under the pointer; menu is {} wide, fills near it: {:?}",
            menu.width(),
            filled_rects(&output)
                .into_iter()
                .filter(|(r, _)| r.contains(entry))
                .collect::<Vec<_>>()
        );
    }

    /// Right-click somewhere in the left sidebar and see which folder's menu opens.
    fn right_click_sidebar_for(app: &mut ExploreApp, ctx: &egui::Context, folder: &Path) -> bool {
        for y in (120..420).step_by(3) {
            let pos = pos2(80.0, y as f32);
            pointer_at(app, ctx, pos);
            let e = |pressed| Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            frame_with(
                app,
                ctx,
                RawInput {
                    events: vec![e(true)],
                    ..RawInput::default()
                },
            );
            frame_with(
                app,
                ctx,
                RawInput {
                    events: vec![e(false)],
                    ..RawInput::default()
                },
            );
            if app
                .menu
                .as_ref()
                .is_some_and(|m| m.target() == Target::Sidebar && m.paths() == [folder])
            {
                return true;
            }
            app.menu = None;
        }
        false
    }

    #[test]
    fn a_pinned_folder_can_be_unpinned_from_the_sidebar() {
        let (mut app, ctx, dir) = app_on_files();
        let d = dir.path().join("d");
        app.toggle_pin(&d);
        frames(&mut app, &ctx, 2);
        assert!(app.places.favorites.iter().any(|f| f.path == d));

        assert!(
            right_click_sidebar_for(&mut app, &ctx, &d),
            "right-clicking the pinned favorite opens its menu"
        );
        // The menu offers Unpin for it, and choosing it removes the favorite.
        let paths = app.menu.as_ref().unwrap().paths().to_vec();
        app.run_menu_action(&ctx, MenuAction::TogglePin, Target::Sidebar, paths);
        assert!(!app.favorites.contains(&d));
        assert!(
            !app.places.favorites.iter().any(|f| f.path == d),
            "it left the sidebar"
        );
    }

    #[test]
    fn sidebar_menu_actions_use_the_folder_that_was_clicked() {
        let (mut app, ctx, dir, platform) = app_on_files_with_platform();
        let d = dir.path().join("d");
        app.open_sidebar_menu(&ctx, d.clone(), pos2(80.0, 200.0));
        frames(&mut app, &ctx, 2);
        assert!(app.menu.is_some());
        app.run_menu_action(&ctx, MenuAction::Open, Target::Sidebar, vec![d.clone()]);
        settle(&mut app, &ctx);
        assert_eq!(
            app.browser.dir(),
            d,
            "Open navigates to the sidebar folder, not the selection"
        );

        app.run_menu_action(&ctx, MenuAction::Terminal, Target::Sidebar, vec![d.clone()]);
        assert_eq!(
            platform
                .terminals
                .lock()
                .unwrap()
                .last()
                .map(|(p, _, _)| p.clone()),
            Some(d.clone())
        );
        app.run_menu_action(
            &ctx,
            MenuAction::OpenInNewTab,
            Target::Sidebar,
            vec![d.clone()],
        );
        settle(&mut app, &ctx);
        assert_eq!(app.tabs.len(), 2);
    }

    fn address_bar_rect(ctx: &egui::Context) -> egui::Rect {
        ctx.read_response(egui::Id::new(crate::address::BAR_ID))
            .expect("the address bar was drawn")
            .rect
    }

    #[test]
    fn right_clicking_the_empty_address_bar_offers_terminal_for_the_current_folder() {
        let (mut app, ctx, dir, platform) = app_on_files_in(short_temp_dir());
        frames(&mut app, &ctx, 3);
        let bar = address_bar_rect(&ctx);
        // The far right of the bar is past the last crumb.
        secondary_click(&mut app, &ctx, pos2(bar.right() - 6.0, bar.center().y));
        frames(&mut app, &ctx, 2);
        let menu = app.menu.as_ref().expect("the address menu opened");
        assert_eq!(menu.target(), Target::Address);
        assert_eq!(menu.paths(), [dir.path().to_path_buf()]);
        assert!(!app.address.is_editing(), "a right-click isn't a click");

        let (paths, target) = (menu.paths().to_vec(), menu.target());
        app.run_menu_action(&ctx, MenuAction::Terminal, target, paths);
        assert_eq!(
            *platform.terminals.lock().unwrap(),
            [(dir.path().to_path_buf(), None, Vec::<String>::new())]
        );
    }

    #[test]
    fn right_clicking_a_crumb_acts_on_that_folder_not_the_current_one() {
        let (mut app, ctx, dir, platform) = app_on_files_in(short_temp_dir());
        frames(&mut app, &ctx, 3);
        let bar = address_bar_rect(&ctx);
        let first = explore_core::nav::breadcrumbs(dir.path())[0].path.clone();
        assert_ne!(first, dir.path(), "the test folder is below the root");
        secondary_click(&mut app, &ctx, pos2(bar.left() + 12.0, bar.center().y));
        frames(&mut app, &ctx, 2);
        let menu = app.menu.as_ref().expect("the address menu opened");
        assert_eq!(menu.paths(), std::slice::from_ref(&first));

        let (paths, target) = (menu.paths().to_vec(), menu.target());
        app.run_menu_action(&ctx, MenuAction::Terminal, target, paths.clone());
        assert_eq!(
            platform
                .terminals
                .lock()
                .unwrap()
                .last()
                .map(|(p, _, _)| p.clone()),
            Some(first.clone())
        );
        app.run_menu_action(&ctx, MenuAction::Open, target, paths);
        settle(&mut app, &ctx);
        assert_eq!(app.browser.dir(), first, "Open goes to the crumb's folder");
    }

    #[test]
    fn the_terminal_shortcut_opens_the_current_folder_without_a_new_tab() {
        let (mut app, ctx, dir, platform) = app_on_files_with_platform();
        // Even with a file selected: this is the folder, not the selection.
        app.browser.click(row_of(&app, "d"), false, false);
        let mods = CMD | Modifiers::ALT;
        frame_with(
            &mut app,
            &ctx,
            RawInput {
                events: vec![key(Key::T, mods)],
                modifiers: mods,
                ..RawInput::default()
            },
        );
        assert_eq!(
            *platform.terminals.lock().unwrap(),
            [(dir.path().to_path_buf(), None, Vec::<String>::new())]
        );
        assert_eq!(app.tabs.len(), 1, "⌘⌥T is not ⌘T");
    }

    // ----- user-defined "Extra" entries -----------------------------------------

    const EXTRAS_JSON: &str = r#"{
        "extensions": {
            "TXT": [
                {"name": "Edit in Zed", "command": "zed", "args": ["-n", "{path}"]},
                {"name": "Word count", "command": "wc", "args": ["{path}"]}
            ]
        },
        "folder": [{"name": "Open in VS Code", "command": "code", "args": ["{path}"]}]
    }"#;

    fn with_extras(app: &mut ExploreApp, json: &str) {
        let (menu, problems) = ContextMenu::parse(json);
        assert!(problems.is_empty(), "{problems:?}");
        app.context_menu = ContextMenuFile::in_memory(menu);
    }

    /// The text in the open menu, top to bottom.
    fn open_menu_texts(app: &mut ExploreApp, ctx: &egui::Context) -> Vec<String> {
        frame(app, ctx);
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1100.0, 700.0))),
            ..RawInput::default()
        };
        let out = ctx.run_ui(input, |ui| app.draw(ui, Some(&FakeWindow)));
        let menu = ctx
            .memory(|m| m.area_rect(egui::Id::new("context-menu")))
            .expect("the menu is showing");
        let mut inside: Vec<_> = painted_text(&out)
            .into_iter()
            .filter(|(_, at)| menu.contains(*at))
            .collect();
        inside.sort_by(|a, b| a.1.y.total_cmp(&b.1.y));
        inside.into_iter().map(|(text, _)| text).collect()
    }

    /// Right-click the row named `name` and return the menu's labels, top to bottom.
    fn menu_labels_for(app: &mut ExploreApp, ctx: &egui::Context, name: &str) -> Vec<String> {
        let row = row_of(app, name);
        app.open_menu(
            ctx,
            ContextRequest {
                row: Some(row),
                pos: pos2(300.0, 200.0),
            },
        );
        open_menu_texts(app, ctx)
    }

    /// Right-click empty space (the folder itself) and return the menu's labels, top to
    /// bottom.
    fn background_menu_labels(app: &mut ExploreApp, ctx: &egui::Context) -> Vec<String> {
        app.open_menu(
            ctx,
            ContextRequest {
                row: None,
                pos: pos2(300.0, 200.0),
            },
        );
        open_menu_texts(app, ctx)
    }

    fn position_of(labels: &[String], label: &str) -> usize {
        labels
            .iter()
            .position(|l| l == label)
            .unwrap_or_else(|| panic!("{label:?} is not in {labels:?}"))
    }

    #[test]
    fn show_in_sidebar_is_offered_for_a_folder_row_and_the_background_but_not_a_file() {
        let (mut app, ctx, _dir) = app_on_files();
        let folder_labels = menu_labels_for(&mut app, &ctx, "d");
        assert!(
            folder_labels.contains(&"Show in Sidebar".into()),
            "{folder_labels:?}"
        );
        let file_labels = menu_labels_for(&mut app, &ctx, "a.txt");
        assert!(
            !file_labels.contains(&"Show in Sidebar".into()),
            "a file has no place in the folder tree: {file_labels:?}"
        );
        let background_labels = background_menu_labels(&mut app, &ctx);
        assert!(
            background_labels.contains(&"Show in Sidebar".into()),
            "{background_labels:?}"
        );
    }

    #[test]
    fn show_in_sidebar_expands_every_ancestor_and_highlights_the_folder() {
        // FakePlatform has no disk-tree "Locations" of its own (see `places()`), so this
        // checks the tree's internal expanded-set directly rather than a drawn row: ancestor
        // expansion itself is synchronous and doesn't depend on any listing having loaded.
        let (mut app, ctx, dir) = app_on_files();
        let d = dir.path().join("d");
        std::fs::create_dir(d.join("inner")).unwrap();
        let inner = d.join("inner");

        app.run_menu_action(
            &ctx,
            MenuAction::ShowInSidebar,
            Target::Items,
            vec![inner.clone()],
        );
        assert_eq!(app.tree.highlighted(), Some(&inner));
        assert!(app.tree.is_expanded(&d), "inner's parent");
        assert!(app.tree.is_expanded(dir.path()), "inner's grandparent");
        assert!(
            !app.tree.is_expanded(&inner),
            "inner itself needs no expanding, only its ancestors"
        );
    }

    #[test]
    fn show_in_sidebar_scrolls_to_and_highlights_a_pinned_favorite() {
        let (mut app, ctx, dir) = app_on_files();
        let d = dir.path().join("d");
        app.toggle_pin(&d);
        frame(&mut app, &ctx); // the favorite row exists to scroll to

        app.run_menu_action(
            &ctx,
            MenuAction::ShowInSidebar,
            Target::Items,
            vec![d.clone()],
        );
        assert_eq!(app.tree.highlighted(), Some(&d));
        frame(&mut app, &ctx); // the row is drawn, so the pending scroll resolves
        assert_eq!(
            app.tree.scroll_pending(),
            None,
            "the favorite row was found and scrolled to"
        );
    }

    #[test]
    fn clicking_a_tree_row_dismisses_the_show_in_sidebar_highlight() {
        let (mut app, ctx, dir) = app_on_files();
        let d = dir.path().join("d");
        app.toggle_pin(&d);
        frame(&mut app, &ctx);

        app.run_menu_action(
            &ctx,
            MenuAction::ShowInSidebar,
            Target::Items,
            vec![d.clone()],
        );
        frame(&mut app, &ctx);
        assert_eq!(app.tree.highlighted(), Some(&d));

        // Any tree click, not just navigating into the highlighted folder itself, dismisses
        // it: the Home favorite is the simplest to click.
        let home_row = app.tree.favorite_rows[0].1.center();
        click_at(&mut app, &ctx, home_row);
        assert_eq!(app.tree.highlighted(), None);
    }

    #[test]
    fn navigating_by_any_means_dismisses_the_show_in_sidebar_highlight() {
        // Not just a tree click: opening a folder from the file list, a breadcrumb, Back — any
        // navigation at all — should also release a highlight left over from elsewhere.
        let (mut app, ctx, dir) = app_on_files();
        let d = dir.path().join("d");
        app.run_menu_action(
            &ctx,
            MenuAction::ShowInSidebar,
            Target::Items,
            vec![d.clone()],
        );
        frame(&mut app, &ctx);
        assert_eq!(app.tree.highlighted(), Some(&d));

        app.browser.navigate(d);
        settle(&mut app, &ctx);
        assert_eq!(app.tree.highlighted(), None);
    }

    #[test]
    fn extra_sits_below_open_with_for_an_extension_that_has_entries() {
        let (mut app, ctx, _dir) = app_on_files();
        with_extras(&mut app, EXTRAS_JSON);
        let labels = menu_labels_for(&mut app, &ctx, "a.txt");
        let (with, extra, cut) = (
            position_of(&labels, "Open with"),
            position_of(&labels, "Extra"),
            position_of(&labels, "Cut"),
        );
        assert!(
            position_of(&labels, "Open") < with && with < extra && extra < cut,
            "Open, Open with, Extra, then the edit entries: {labels:?}"
        );
    }

    #[test]
    fn extra_is_left_out_when_nothing_is_configured_for_the_item() {
        let (mut app, ctx, _dir) = app_on_files();
        // Entries exist, but only for other extensions and no folders.
        with_extras(
            &mut app,
            r#"{"extensions": {"png": [{"name": "Edit", "command": "x", "args": ["{path}"]}]}}"#,
        );
        for name in ["a.txt", "d"] {
            let labels = menu_labels_for(&mut app, &ctx, name);
            assert!(!labels.contains(&"Extra".into()), "{name}: {labels:?}");
            assert!(
                labels.contains(&"Cut".into()),
                "the menu itself still draws"
            );
        }
        // And with no configuration at all.
        app.context_menu = ContextMenuFile::default();
        let labels = menu_labels_for(&mut app, &ctx, "a.txt");
        assert!(!labels.contains(&"Extra".into()), "{labels:?}");
    }

    #[test]
    fn folders_get_their_own_entries_and_files_do_not() {
        let (mut app, ctx, _dir) = app_on_files();
        with_extras(&mut app, EXTRAS_JSON);
        let labels = menu_labels_for(&mut app, &ctx, "d");
        assert!(
            position_of(&labels, "Open in new tab") < position_of(&labels, "Extra"),
            "{labels:?}"
        );

        with_extras(
            &mut app,
            r#"{"folder": [{"name": "Open in VS Code", "command": "code", "args": ["{path}"]}]}"#,
        );
        let labels = menu_labels_for(&mut app, &ctx, "a.txt");
        assert!(
            !labels.contains(&"Extra".into()),
            "a file never gets the folder entries: {labels:?}"
        );
    }

    #[test]
    fn the_background_menu_offers_pin_to_sidebar_for_the_folder_being_viewed() {
        let (mut app, ctx, dir) = app_on_files();
        let labels = background_menu_labels(&mut app, &ctx);
        assert!(labels.contains(&"Pin to sidebar".into()), "{labels:?}");

        app.toggle_pin(dir.path());
        assert!(app.favorites.contains(&dir.path().to_path_buf()));
        frame(&mut app, &ctx);
        let labels = background_menu_labels(&mut app, &ctx);
        assert!(
            labels.contains(&"Unpin from sidebar".into()),
            "already pinned: {labels:?}"
        );
    }

    #[test]
    fn pinning_from_the_background_menu_pins_the_folder_being_viewed_not_a_selection() {
        let (mut app, ctx, dir) = app_on_files();
        // A selection existing beforehand must not leak into what the background click pins.
        app.browser.click(row_of(&app, "d"), false, false);
        app.open_menu(
            &ctx,
            ContextRequest {
                row: None,
                pos: pos2(300.0, 200.0),
            },
        );
        let action = app.menu.as_ref().unwrap();
        assert_eq!(action.target(), Target::Background);
        app.run_menu_action(&ctx, MenuAction::TogglePin, Target::Background, Vec::new());
        assert!(app.favorites.contains(&dir.path().to_path_buf()));
        assert!(!app.favorites.contains(&dir.path().join("d")));
    }

    const FOLDER_BACKGROUND_EXTRAS_JSON: &str = r#"{
        "folder": [{"name": "Zip folder", "command": "zip", "args": ["{path}"]}],
        "folderBackground": [{"name": "Open in VS Code", "command": "code", "args": ["{path}"]}]
    }"#;

    #[test]
    fn the_background_menu_offers_the_folder_background_extra_entries() {
        let (mut app, ctx, dir, platform) = app_on_files_with_platform();
        let labels = background_menu_labels(&mut app, &ctx);
        assert!(
            !labels.contains(&"Extra".into()),
            "nothing configured yet: {labels:?}"
        );

        with_extras(&mut app, FOLDER_BACKGROUND_EXTRAS_JSON);
        let labels = background_menu_labels(&mut app, &ctx);
        assert!(
            position_of(&labels, "Paste") < position_of(&labels, "Extra"),
            "{labels:?}"
        );

        app.run_menu_action(
            &ctx,
            MenuAction::OpenExtra(ExtraItem {
                name: "Open in VS Code".into(),
                command: "code".into(),
                args: vec!["{path}".into()],
            }),
            Target::Background,
            Vec::new(),
        );
        assert_eq!(
            *platform.commands.lock().unwrap(),
            [CommandSpec {
                program: "code".into(),
                args: vec![dir.path().display().to_string()],
                cwd: dir.path().to_path_buf(),
            }],
            "the folder being viewed is the {{path}}, run from inside itself"
        );
    }

    #[test]
    fn folder_only_entries_do_not_leak_into_the_background_menu_and_vice_versa() {
        let (mut app, ctx, _dir) = app_on_files();

        // Only a "folder" entry configured (e.g. a zip made outside the folder, next to
        // it) makes no sense as a background action while already inside that folder.
        with_extras(
            &mut app,
            r#"{"folder": [{"name": "Zip folder", "command": "zip", "args": ["{path}"]}]}"#,
        );
        let labels = background_menu_labels(&mut app, &ctx);
        assert!(
            !labels.contains(&"Extra".into()),
            "a folder-only entry isn't offered on its own background: {labels:?}"
        );
        let labels = menu_labels_for(&mut app, &ctx, "d");
        assert!(labels.contains(&"Extra".into()), "{labels:?}");

        // And the other way around: a folderBackground-only entry isn't offered on the folder row.
        with_extras(
            &mut app,
            r#"{"folderBackground": [{"name": "Open in VS Code", "command": "code", "args": ["{path}"]}]}"#,
        );
        let labels = background_menu_labels(&mut app, &ctx);
        assert!(labels.contains(&"Extra".into()), "{labels:?}");
        let labels = menu_labels_for(&mut app, &ctx, "d");
        assert!(
            !labels.contains(&"Extra".into()),
            "a background-only entry isn't offered when right-clicking the folder itself: \
             {labels:?}"
        );
    }

    #[test]
    fn an_entry_that_forgot_the_path_is_reported_on_the_next_right_click() {
        let (mut app, ctx, _dir) = app_on_files();
        let config = tempfile::tempdir().unwrap();
        let path = config.path().join("context-menu.json");
        let (file, _) = ContextMenuFile::load(path.clone());
        app.context_menu = file;
        std::fs::write(
            &path,
            r#"{"extensions": {"txt": [{"name": "Open in Zed", "command": "zed"}]}}"#,
        )
        .unwrap();
        let labels = menu_labels_for(&mut app, &ctx, "a.txt");
        assert!(
            labels.contains(&"Extra".into()),
            "the entry still works: {labels:?}"
        );
        let notice = app.actions.notice().expect("the mistake is reported");
        assert!(
            notice.is_error
                && notice.text.contains("{path}")
                && notice.text.contains("Open in Zed"),
            "{}",
            notice.text
        );
    }

    #[test]
    fn a_star_entry_puts_extra_on_every_file_but_not_on_folders() {
        let (mut app, ctx, _dir) = app_on_files();
        with_extras(
            &mut app,
            r#"{"extensions": {"*": [{"name": "Open in Zed", "command": "zed", "args": ["{path}"]}]}}"#,
        );
        for file in ["a.txt", "b.txt"] {
            let labels = menu_labels_for(&mut app, &ctx, file);
            assert!(labels.contains(&"Extra".into()), "{file}: {labels:?}");
        }
        let labels = menu_labels_for(&mut app, &ctx, "d");
        assert!(
            !labels.contains(&"Extra".into()),
            "folders have their own list: {labels:?}"
        );
    }

    #[test]
    fn extra_is_not_offered_for_a_multiple_selection() {
        let (mut app, ctx, _dir) = app_on_files();
        with_extras(&mut app, EXTRAS_JSON);
        app.browser.click(row_of(&app, "a.txt"), false, false);
        app.browser.click(row_of(&app, "b.txt"), false, true);
        let labels = menu_labels_for(&mut app, &ctx, "a.txt");
        assert!(
            !labels.contains(&"Extra".into()),
            "which file would it run on? {labels:?}"
        );
    }

    #[test]
    fn clicking_an_extra_entry_runs_its_command_on_that_file() {
        let (mut app, ctx, dir, platform) = app_on_files_with_platform();
        with_extras(&mut app, EXTRAS_JSON);
        let labels = menu_labels_for(&mut app, &ctx, "a.txt");
        assert!(labels.contains(&"Extra".into()), "{labels:?}");
        let first = first_menu_entry(&mut app, &ctx);
        let style = ctx.global_style();
        let pitch = style.spacing.interact_size.y + style.spacing.item_spacing.y;
        // The rows are Open, Open with, Extra: the trigger is the third, before any
        // separator.
        let trigger = first + vec2(0.0, 2.0 * pitch);

        // Hovering the trigger opens its submenu; find an entry by where it was painted.
        pointer_at(&mut app, &ctx, trigger);
        frames_over(&mut app, &ctx, 0.6);
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1100.0, 700.0))),
            ..RawInput::default()
        };
        let out = ctx.run_ui(input, |ui| app.draw(ui, Some(&FakeWindow)));
        let (_, at) = painted_text(&out)
            .into_iter()
            .find(|(t, _)| t == "Word count")
            .expect("the submenu lists the configured entries");
        click_at(&mut app, &ctx, at + vec2(10.0, 6.0));

        let a = dir.path().join("a.txt");
        assert_eq!(
            *platform.commands.lock().unwrap(),
            [CommandSpec {
                program: "wc".into(),
                args: vec![a.display().to_string()],
                cwd: dir.path().to_path_buf(),
            }]
        );
    }

    #[test]
    fn extra_commands_get_the_path_and_the_folder_they_belong_in() {
        let (mut app, ctx, dir, platform) = app_on_files_with_platform();
        let zed = ExtraItem {
            name: "Edit in Zed".into(),
            command: "zed".into(),
            args: vec!["-n".into(), "{path}".into()],
        };
        let a = dir.path().join("a.txt");
        app.run_menu_action(
            &ctx,
            MenuAction::OpenExtra(zed.clone()),
            Target::Items,
            vec![a.clone()],
        );
        // A folder runs inside itself, not in its parent.
        let d = dir.path().join("d");
        app.run_menu_action(
            &ctx,
            MenuAction::OpenExtra(zed),
            Target::Items,
            vec![d.clone()],
        );
        assert_eq!(
            *platform.commands.lock().unwrap(),
            [
                CommandSpec {
                    program: "zed".into(),
                    args: vec!["-n".into(), a.display().to_string()],
                    cwd: dir.path().to_path_buf(),
                },
                CommandSpec {
                    program: "zed".into(),
                    args: vec!["-n".into(), d.display().to_string()],
                    cwd: d,
                },
            ]
        );
    }

    #[test]
    fn a_failing_extra_command_is_reported_in_the_status_bar() {
        let (mut app, ctx, dir, platform) = app_on_files_with_platform();
        *platform.command_error.lock().unwrap() = Some("command not found: zed".into());
        let item = ExtraItem {
            name: "Edit in Zed".into(),
            command: "zed".into(),
            args: vec![],
        };
        app.run_menu_action(
            &ctx,
            MenuAction::OpenExtra(item),
            Target::Items,
            vec![dir.path().join("a.txt")],
        );
        frame(&mut app, &ctx);
        let notice = app.actions.notice().expect("the failure is reported");
        assert!(notice.is_error);
        assert!(
            notice.text.contains("Edit in Zed") && notice.text.contains("command not found: zed"),
            "{}",
            notice.text
        );
    }

    #[test]
    fn edits_to_the_file_show_up_on_the_next_right_click_and_mistakes_are_reported() {
        let (mut app, ctx, _dir) = app_on_files();
        let config = tempfile::tempdir().unwrap();
        let path = config.path().join("context-menu.json");
        let (file, warning) = ContextMenuFile::load(path.clone());
        assert_eq!(warning, None, "no file yet is normal");
        app.context_menu = file;
        let labels = menu_labels_for(&mut app, &ctx, "a.txt");
        assert!(!labels.contains(&"Extra".into()));

        std::fs::write(&path, EXTRAS_JSON).unwrap();
        let labels = menu_labels_for(&mut app, &ctx, "a.txt");
        assert!(
            labels.contains(&"Extra".into()),
            "no restart needed: {labels:?}"
        );
        assert!(app.actions.notice().is_none_or(|n| !n.is_error));

        std::fs::write(&path, "{ this is not json").unwrap();
        let _ = menu_labels_for(&mut app, &ctx, "a.txt");
        let notice = app.actions.notice().expect("the mistake is reported");
        assert!(notice.is_error && notice.text.contains("context-menu.json"));
    }

    /// Where the text `label` was painted in the next frame.
    fn text_pos(app: &mut ExploreApp, ctx: &egui::Context, label: &str) -> egui::Pos2 {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1100.0, 700.0))),
            ..RawInput::default()
        };
        let out = ctx.run_ui(input, |ui| app.draw(ui, Some(&FakeWindow)));
        painted_text(&out)
            .into_iter()
            .find(|(t, _)| t == label)
            .unwrap_or_else(|| panic!("{label:?} was not painted"))
            .1
    }

    #[test]
    fn right_clicking_another_row_moves_the_open_menu_there() {
        let (mut app, ctx, dir) = app_on_files();
        frames(&mut app, &ctx, 2);
        let a = text_pos(&mut app, &ctx, "a.txt");
        let b = text_pos(&mut app, &ctx, "b.txt");

        secondary_click(&mut app, &ctx, a + vec2(10.0, 6.0));
        frames(&mut app, &ctx, 2);
        let first = app.menu.as_ref().expect("the first menu opened");
        assert_eq!(first.paths(), [dir.path().join("a.txt")]);

        // Left of the open menu, so this is a right-click on the list, not on the menu.
        let elsewhere = pos2(a.x - 15.0, b.y + 6.0);
        secondary_click(&mut app, &ctx, elsewhere);
        frames(&mut app, &ctx, 2);
        let second = app
            .menu
            .as_ref()
            .expect("right-clicking another row shows its menu");
        assert_eq!(second.paths(), [dir.path().join("b.txt")]);
        assert!(egui::Popup::is_id_open(&ctx, egui::Id::new("context-menu")));
        let menu = ctx
            .memory(|m| m.area_rect(egui::Id::new("context-menu")))
            .unwrap();
        assert!(
            (menu.min - elsewhere).abs().max_elem() < 1.0,
            "the new menu opens where the click was, not at {:?}",
            menu.min
        );
    }

    /// Every piece of text painted in the next frame.
    fn all_text(app: &mut ExploreApp, ctx: &egui::Context) -> Vec<String> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1100.0, 700.0))),
            ..RawInput::default()
        };
        let out = ctx.run_ui(input, |ui| app.draw(ui, Some(&FakeWindow)));
        painted_text(&out).into_iter().map(|(t, _)| t).collect()
    }

    #[test]
    fn a_replacement_menu_starts_without_the_old_ones_open_submenu() {
        let (mut app, ctx, _dir) = app_on_files();
        frames(&mut app, &ctx, 2);
        let a = text_pos(&mut app, &ctx, "a.txt");
        let b = text_pos(&mut app, &ctx, "b.txt");
        secondary_click(&mut app, &ctx, a + vec2(10.0, 6.0));
        let first = first_menu_entry(&mut app, &ctx);
        let style = ctx.global_style();
        let pitch = style.spacing.interact_size.y + style.spacing.item_spacing.y;
        pointer_at(&mut app, &ctx, first + vec2(0.0, pitch)); // "Open with"
        frames_over(&mut app, &ctx, 0.6);
        assert!(
            all_text(&mut app, &ctx)
                .iter()
                .any(|t| t.starts_with("TextEdit")),
            "the first menu's Open with submenu is showing"
        );

        secondary_click(&mut app, &ctx, pos2(a.x - 15.0, b.y + 6.0));
        frames(&mut app, &ctx, 3);
        assert!(app.menu.is_some(), "the second menu is showing");
        assert!(
            !all_text(&mut app, &ctx)
                .iter()
                .any(|t| t.starts_with("TextEdit")),
            "the new menu must not inherit the old one's open submenu"
        );
    }

    #[test]
    fn right_clicking_the_empty_list_while_a_menu_is_open_shows_the_folder_menu() {
        let (mut app, ctx, _dir) = app_on_files();
        frames(&mut app, &ctx, 2);
        let a = text_pos(&mut app, &ctx, "a.txt");
        secondary_click(&mut app, &ctx, a + vec2(10.0, 6.0));
        frames(&mut app, &ctx, 2);
        assert_eq!(
            app.menu.as_ref().map(MenuState::target),
            Some(Target::Items)
        );

        secondary_click(&mut app, &ctx, pos2(900.0, 600.0));
        frames(&mut app, &ctx, 3);
        assert_eq!(
            app.menu.as_ref().map(MenuState::target),
            Some(Target::Background),
            "the empty-space menu replaces the item menu"
        );
    }

    #[test]
    fn a_left_click_elsewhere_still_just_closes_the_menu() {
        let (mut app, ctx, _dir) = app_on_files();
        frames(&mut app, &ctx, 2);
        let a = text_pos(&mut app, &ctx, "a.txt");
        secondary_click(&mut app, &ctx, a + vec2(10.0, 6.0));
        frames(&mut app, &ctx, 2);
        assert!(app.menu.is_some());
        click_at(&mut app, &ctx, pos2(900.0, 600.0));
        frames(&mut app, &ctx, 3);
        assert!(app.menu.is_none());
        assert!(!egui::Popup::is_id_open(
            &ctx,
            egui::Id::new("context-menu")
        ));
    }

    // ----- Show Package Contents ---------------------------------------------------

    /// The usual test folder plus `Thing.app/Contents/Info.plist`.
    fn app_with_a_package() -> (
        ExploreApp,
        egui::Context,
        tempfile::TempDir,
        Arc<FakePlatform>,
    ) {
        let (mut app, ctx, dir, platform) = app_on_files_with_platform();
        let contents = dir.path().join("Thing.app/Contents");
        std::fs::create_dir_all(&contents).unwrap();
        std::fs::write(contents.join("Info.plist"), "plist").unwrap();
        app.browser.refresh();
        settle(&mut app, &ctx);
        (app, ctx, dir, platform)
    }

    #[test]
    fn a_package_offers_show_package_contents_right_below_open() {
        let (mut app, ctx, _dir, _platform) = app_with_a_package();
        let labels = menu_labels_for(&mut app, &ctx, "Thing.app");
        assert!(
            position_of(&labels, "Open") < position_of(&labels, "Show Package Contents")
                && position_of(&labels, "Show Package Contents") < position_of(&labels, "Cut"),
            "{labels:?}"
        );
    }

    #[test]
    fn only_a_single_package_offers_show_package_contents() {
        let (mut app, ctx, _dir, _platform) = app_with_a_package();
        for plain in ["a.txt", "d"] {
            let labels = menu_labels_for(&mut app, &ctx, plain);
            assert!(
                !labels.contains(&"Show Package Contents".into()),
                "{plain}: {labels:?}"
            );
        }
        // A package selected together with something else: which one would it enter?
        app.browser.click(row_of(&app, "Thing.app"), false, false);
        app.browser.click(row_of(&app, "a.txt"), false, true);
        let labels = menu_labels_for(&mut app, &ctx, "a.txt");
        assert!(
            !labels.contains(&"Show Package Contents".into()),
            "{labels:?}"
        );
    }

    #[test]
    fn clicking_show_package_contents_browses_inside_the_package() {
        let (mut app, ctx, dir, _platform) = app_with_a_package();
        let row = row_of(&app, "Thing.app");
        app.open_menu(
            &ctx,
            ContextRequest {
                row: Some(row),
                pos: pos2(300.0, 200.0),
            },
        );
        frames(&mut app, &ctx, 2);
        let out = {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1100.0, 700.0))),
                ..RawInput::default()
            };
            ctx.run_ui(input, |ui| app.draw(ui, Some(&FakeWindow)))
        };
        let (_, at) = painted_text(&out)
            .into_iter()
            .find(|(t, _)| t == "Show Package Contents")
            .expect("the entry is in the menu");
        click_at(&mut app, &ctx, at + vec2(10.0, 6.0));
        settle(&mut app, &ctx);

        let package = dir.path().join("Thing.app");
        assert_eq!(
            app.browser.dir(),
            package,
            "entered the package, not launched it"
        );
        assert!(
            (0..app.browser.len()).any(|i| app.browser.entry(i).unwrap().name == "Contents"),
            "its contents are listed"
        );
        assert!(
            app.actions.notice().is_none_or(|n| !n.is_error),
            "no error was reported"
        );
    }

    #[test]
    fn opening_a_package_still_launches_it_and_does_not_enter_it() {
        let (mut app, ctx, dir, platform) = app_with_a_package();
        let package = dir.path().join("Thing.app");
        app.browser.click(row_of(&app, "Thing.app"), false, false);
        app.run_menu_action(&ctx, MenuAction::Open, Target::Items, vec![package.clone()]);
        settle(&mut app, &ctx);
        assert_eq!(*platform.opened.lock().unwrap(), [package]);
        assert_eq!(
            app.browser.dir(),
            dir.path(),
            "Open leaves the folder as it was"
        );
    }

    // ----- more than one window ----------------------------------------------------

    #[test]
    fn folders_offer_open_in_new_window_and_files_do_not() {
        let (mut app, ctx, dir) = app_on_files();
        let labels = menu_labels_for(&mut app, &ctx, "d");
        assert!(
            position_of(&labels, "Open in new tab") < position_of(&labels, "Open in new window"),
            "{labels:?}"
        );
        let labels = menu_labels_for(&mut app, &ctx, "a.txt");
        assert!(!labels.contains(&"Open in new window".into()), "{labels:?}");

        // The sidebar and the address bar list folders too.
        app.open_sidebar_menu(&ctx, dir.path().join("d"), pos2(80.0, 200.0));
        assert!(open_menu_texts(&mut app, &ctx).contains(&"Open in new window".into()));
        app.open_address_menu(&ctx, dir.path().to_path_buf(), pos2(400.0, 60.0));
        frames(&mut app, &ctx, 3);
        assert!(open_menu_texts(&mut app, &ctx).contains(&"Open in new window".into()));
    }

    #[test]
    fn open_in_new_window_starts_another_copy_showing_that_folder() {
        let (mut app, ctx, dir, platform) = app_on_files_with_platform();
        let d = dir.path().join("d");
        app.run_menu_action(
            &ctx,
            MenuAction::OpenInNewWindow,
            Target::Items,
            vec![d.clone()],
        );
        assert_eq!(
            *platform.new_windows.lock().unwrap(),
            [WindowArgs {
                start: Some(d),
                position: None,
                secondary: true,
            }],
            "a secondary window, so it never overwrites this window's saved session"
        );
        assert_eq!(
            app.browser.dir(),
            dir.path(),
            "this window stays where it was"
        );
    }

    #[test]
    fn cmd_n_opens_the_current_folder_in_a_new_window_offset_from_this_one() {
        let (mut app, ctx, dir, platform) = app_on_files_with_platform();
        let mut input = RawInput {
            events: vec![key(Key::N, CMD)],
            modifiers: CMD,
            ..RawInput::default()
        };
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .outer_rect = Some(Rect::from_min_size(pos2(200.0, 120.0), vec2(1100.0, 700.0)));
        frame_with(&mut app, &ctx, input);
        assert_eq!(
            *platform.new_windows.lock().unwrap(),
            [WindowArgs {
                start: Some(dir.path().to_path_buf()),
                position: Some([230.0, 150.0]),
                secondary: true,
            }],
            "cascaded 30 points down and right so it doesn't hide this window"
        );
        assert_eq!(app.tabs.len(), 1, "not a new tab");
        assert!(app.actions.notice().is_none());
    }

    #[test]
    fn cmd_shift_n_still_makes_a_folder_and_opens_no_window() {
        let (mut app, ctx, _dir, platform) = app_on_files_with_platform();
        let mods = CMD | Modifiers::SHIFT;
        frame_with(
            &mut app,
            &ctx,
            RawInput {
                events: vec![key(Key::N, mods)],
                modifiers: mods,
                ..RawInput::default()
            },
        );
        assert!(platform.new_windows.lock().unwrap().is_empty());
        assert!(
            app.rename.is_some(),
            "the new folder is waiting to be named"
        );
    }

    #[test]
    fn a_window_that_cannot_be_started_is_reported() {
        let (mut app, ctx, dir, platform) = app_on_files_with_platform();
        *platform.new_window_error.lock().unwrap() = Some("no such executable".into());
        app.run_menu_action(
            &ctx,
            MenuAction::OpenInNewWindow,
            Target::Items,
            vec![dir.path().join("d")],
        );
        let notice = app.actions.notice().expect("the failure is reported");
        assert!(notice.is_error && notice.text.contains("no such executable"));
    }

    #[test]
    fn an_extra_window_shows_its_folder_but_never_saves_settings() {
        let dir = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let settings = Settings {
            tabs: vec![elsewhere.path().to_path_buf(), dir.path().to_path_buf()],
            ..Settings::default()
        };
        let ctx = egui::Context::default();
        let platform = Arc::new(FakePlatform::default());

        let extra = ExploreApp::open(
            platform.clone(),
            ctx.clone(),
            Some(dir.path().to_path_buf()),
            settings.clone(),
            false,
        );
        assert!(
            extra.settings_path.is_none(),
            "an extra window writes nothing"
        );
        assert_eq!(
            extra.browser.dir(),
            dir.path(),
            "it shows the folder it was asked for"
        );
        assert_eq!(extra.tabs.len(), 1, "not the saved tabs as well");

        let first = ExploreApp::open(platform, ctx, None, settings, true);
        assert!(
            first.settings_path.is_some(),
            "the first window keeps the session"
        );
    }

    #[test]
    fn built_in_favorites_can_be_removed_and_added_back_like_any_other() {
        let (mut app, ctx, _dir) = app_on_files();
        let home = PathBuf::from("/home"); // the fake platform's only built-in favorite
        assert!(app.favorites.contains(&home));
        app.open_sidebar_menu(&ctx, home.clone(), pos2(80.0, 200.0));
        frames(&mut app, &ctx, 2);
        app.run_menu_action(
            &ctx,
            MenuAction::TogglePin,
            Target::Sidebar,
            vec![home.clone()],
        );
        assert!(!app.favorites.contains(&home), "removed from the sidebar");
        assert!(app.places.favorites.iter().all(|f| f.path != home));
        app.toggle_pin(&home);
        assert_eq!(
            app.favorites.last(),
            Some(&home),
            "pinned again: added at the end"
        );
    }

    // ----- the text-field menu, used on real fields --------------------------------

    fn popup_id(field: egui::Id) -> egui::Id {
        field.with("popup")
    }

    fn secondary_click(app: &mut ExploreApp, ctx: &egui::Context, pos: egui::Pos2) {
        pointer_at(app, ctx, pos);
        for pressed in [true, false] {
            let e = Event::PointerButton {
                pos,
                button: egui::PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            frame_with(
                app,
                ctx,
                RawInput {
                    events: vec![e],
                    ..RawInput::default()
                },
            );
        }
    }

    /// Right-click in the middle of the text field `field` (found by its real rectangle) and
    /// report whether its menu opened.
    fn open_field_menu(app: &mut ExploreApp, ctx: &egui::Context, field: egui::Id) -> bool {
        let Some(rect) = ctx.read_response(field).map(|r| r.rect) else {
            return false;
        };
        secondary_click(app, ctx, rect.center());
        frames(app, ctx, 1);
        egui::Popup::is_id_open(ctx, popup_id(field))
    }

    /// Click the `index`-th (zero-based) entry of the field's menu; `after_separator` when a
    /// separator line sits above it.
    fn click_field_menu_entry(
        app: &mut ExploreApp,
        ctx: &egui::Context,
        field: egui::Id,
        index: usize,
        after_separator: bool,
    ) -> egui::FullOutput {
        let rect = ctx
            .memory(|m| m.area_rect(popup_id(field)))
            .expect("the menu is showing");
        let style = ctx.global_style();
        let pitch = style.spacing.interact_size.y + style.spacing.item_spacing.y;
        let separator = if after_separator {
            style.spacing.item_spacing.y * 2.0 + 1.0
        } else {
            0.0
        };
        let pos = pos2(
            rect.min.x + 30.0,
            rect.min.y + 6.0 + index as f32 * pitch + pitch / 2.0 + separator,
        );
        pointer_at(app, ctx, pos);
        let mut output = None;
        for pressed in [true, false] {
            let e = Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            let input = RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    pos2(0.0, 0.0),
                    vec2(1100.0, 700.0),
                )),
                events: vec![e],
                ..RawInput::default()
            };
            output = Some(ctx.run_ui(input, |ui| app.draw(ui, Some(&FakeWindow))));
        }
        frames(app, ctx, 2);
        output.unwrap()
    }

    fn copied_text(output: &egui::FullOutput) -> Option<String> {
        output
            .platform_output
            .commands
            .iter()
            .find_map(|c| match c {
                egui::OutputCommand::CopyText(t) => Some(t.clone()),
                _ => None,
            })
    }

    #[test]
    fn pasting_from_the_address_bar_menu_replaces_the_text_and_keeps_editing() {
        let (mut app, ctx, dir, platform) = app_on_files_with_platform();
        *platform.text.lock().unwrap() = Some("/pasted/place".into());
        app.address.start_editing(dir.path());
        frames(&mut app, &ctx, 3); // the whole path starts selected
        assert!(app.address.is_editing());

        let field = egui::Id::new("address-edit");
        assert!(
            open_field_menu(&mut app, &ctx, field),
            "right-clicking the address text opens a menu"
        );
        click_field_menu_entry(&mut app, &ctx, field, 2, false); // Cut, Copy, [Paste]
        assert_eq!(
            app.address.text(),
            "/pasted/place",
            "the selected path was replaced"
        );
        assert!(
            app.address.is_editing(),
            "clicking a menu entry must not end editing"
        );
    }

    #[test]
    fn copying_from_the_address_bar_menu_copies_the_selected_path() {
        let (mut app, ctx, dir) = app_on_files();
        app.address.start_editing(dir.path());
        frames(&mut app, &ctx, 3);
        let field = egui::Id::new("address-edit");
        assert!(open_field_menu(&mut app, &ctx, field));
        let out = click_field_menu_entry(&mut app, &ctx, field, 1, false); // [Copy]
        assert_eq!(
            copied_text(&out).as_deref(),
            Some(dir.path().to_str().unwrap())
        );
        assert!(app.address.is_editing());
    }

    #[test]
    fn a_rename_box_menu_does_not_commit_the_rename() {
        let (mut app, ctx, dir) = app_on_files();
        app.browser.click(row_of(&app, "a.txt"), false, false);
        app.start_rename();
        frames(&mut app, &ctx, 3);
        let field = egui::Id::new("rename-edit");
        assert!(
            open_field_menu(&mut app, &ctx, field),
            "right-clicking the rename box opens a menu"
        );
        assert!(
            app.menu.is_none(),
            "the list's own context menu must not open over the rename box"
        );
        click_field_menu_entry(&mut app, &ctx, field, 3, true); // Cut, Copy, Paste, --, [Select all]
        assert!(
            app.rename.is_some(),
            "clicking a menu entry must not commit or cancel the rename"
        );
        assert!(dir.path().join("a.txt").exists());
    }

    // ----- the search box looks like the address bar --------------------------------

    /// The frame rectangles painted this frame (fill, border, corners), for a given screen size.
    fn painted_frames(
        app: &mut ExploreApp,
        ctx: &egui::Context,
        screen: egui::Vec2,
    ) -> Vec<egui::epaint::RectShape> {
        fn walk(shape: &egui::Shape, out: &mut Vec<egui::epaint::RectShape>) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Rect(r) => out.push(r.clone()),
                _ => {}
            }
        }
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), screen)),
            ..RawInput::default()
        };
        let out = ctx.run_ui(input, |ui| app.draw(ui, Some(&FakeWindow)));
        let mut shapes = Vec::new();
        out.shapes.iter().for_each(|c| walk(&c.shape, &mut shapes));
        shapes
    }

    fn search_frame_rect(ctx: &egui::Context) -> Rect {
        ctx.read_response(egui::Id::new("search-frame"))
            .expect("the search box was drawn")
            .rect
    }

    #[test]
    fn the_search_box_has_the_address_bars_frame_and_height_and_fills_to_the_right() {
        let (mut app, ctx, _dir) = app_on_files();
        frames(&mut app, &ctx, 3);
        let bar = address_bar_rect(&ctx);
        let search = search_frame_rect(&ctx);

        assert_eq!(search.height(), bar.height(), "as tall as the address bar");
        assert_eq!(search.top(), bar.top(), "on the same line");
        assert!(
            search.width() >= 200.0,
            "roomy enough to type in: {search:?}"
        );

        let gap = search.left() - bar.right();
        let spacing = ctx.global_style().spacing.item_spacing.x;
        assert!(
            (gap - spacing).abs() < 0.5,
            "one normal gap between the two fields, got {gap}"
        );
        // Out to the toolbar's right edge (the window is 1100 wide; the panel has a small margin).
        let right_gap = 1100.0 - search.right();
        assert!(
            (0.0..=16.0).contains(&right_gap),
            "the search box should reach the right edge, but stops {right_gap} short"
        );

        // The same painted frame: fill, border and corners.
        let shapes = painted_frames(&mut app, &ctx, vec2(1100.0, 700.0));
        let frame_at = |r: Rect| {
            shapes
                .iter()
                .find(|s| s.rect == r)
                .unwrap_or_else(|| panic!("nothing was painted at {r:?}"))
        };
        let (a, s) = (frame_at(bar), frame_at(search));
        assert_eq!(s.fill, a.fill, "same background");
        assert_eq!(s.stroke, a.stroke, "same border");
        assert_eq!(s.corner_radius, a.corner_radius, "same corners");
        assert!(s.stroke.width > 0.0, "it has a border at all");
    }

    #[test]
    fn clicking_the_search_boxs_padding_focuses_the_text() {
        let (mut app, ctx, _dir) = app_on_files();
        frames(&mut app, &ctx, 3);
        let search = search_frame_rect(&ctx);
        // The very left of the frame, before the text starts.
        click_at(&mut app, &ctx, pos2(search.left() + 2.5, search.center().y));
        frames(&mut app, &ctx, 2);
        assert!(
            ctx.memory(|m| m.has_focus(crate::search_box::id())),
            "the click landed on the frame, so the text should have the keyboard"
        );
    }

    #[test]
    fn at_the_narrowest_window_both_fields_still_fit() {
        let (mut app, ctx, _dir) = app_on_files();
        let narrow = vec2(600.0, 400.0);
        for _ in 0..3 {
            painted_frames(&mut app, &ctx, narrow);
        }
        let bar = address_bar_rect(&ctx);
        let search = search_frame_rect(&ctx);
        assert!(bar.width() >= 190.0, "the address bar keeps room: {bar:?}");
        assert!(
            search.width() >= 150.0,
            "so does the search box: {search:?}"
        );
        assert!(search.left() >= bar.right(), "they don't overlap");
        assert!(search.right() <= narrow.x, "and neither leaves the window");
    }

    // ----- column headers: the whole cell is the button ------------------------------

    fn header_rect(ctx: &egui::Context, label: &str) -> Rect {
        ctx.read_response(crate::details::header_id(label))
            .unwrap_or_else(|| panic!("the {label:?} header was drawn"))
            .rect
    }

    #[test]
    fn clicking_anywhere_in_a_column_header_sorts_by_that_column() {
        let (mut app, ctx, _dir) = app_on_files();
        frames(&mut app, &ctx, 3);
        assert_eq!(app.browser.sort().key, SortKey::Name);

        // Far from each label: its cell's right end (for the right-aligned Size, its left end).
        let date = header_rect(&ctx, "Date modified");
        click_at(&mut app, &ctx, pos2(date.right() - 4.0, date.center().y));
        frames(&mut app, &ctx, 2);
        assert_eq!(
            app.browser.sort().key,
            SortKey::Modified,
            "the empty part of the cell"
        );

        let kind = header_rect(&ctx, "Type");
        click_at(&mut app, &ctx, pos2(kind.right() - 4.0, kind.center().y));
        frames(&mut app, &ctx, 2);
        assert_eq!(app.browser.sort().key, SortKey::Type);

        let size = header_rect(&ctx, "Size");
        click_at(&mut app, &ctx, pos2(size.left() + 4.0, size.center().y));
        frames(&mut app, &ctx, 2);
        assert_eq!(
            app.browser.sort().key,
            SortKey::Size,
            "the Size label is at the far right"
        );

        // Clicking the same column again flips its direction.
        let before = app.browser.sort().ascending;
        click_at(&mut app, &ctx, pos2(size.left() + 4.0, size.center().y));
        frames(&mut app, &ctx, 2);
        assert_eq!(app.browser.sort().ascending, !before);
    }

    #[test]
    fn a_header_still_sorts_when_its_label_is_clicked() {
        let (mut app, ctx, _dir) = app_on_files();
        frames(&mut app, &ctx, 3);
        let label = text_pos(&mut app, &ctx, "Date modified");
        click_at(&mut app, &ctx, label + vec2(6.0, 6.0));
        frames(&mut app, &ctx, 2);
        assert_eq!(app.browser.sort().key, SortKey::Modified);
    }

    #[test]
    fn the_whole_header_cell_lights_up_on_hover() {
        let (mut app, ctx, _dir) = app_on_files();
        frames(&mut app, &ctx, 3);
        let cell = header_rect(&ctx, "Type");
        // Hover the empty right end of the cell, well away from the label.
        pointer_at(&mut app, &ctx, pos2(cell.right() - 4.0, cell.center().y));
        let shapes = painted_frames(&mut app, &ctx, vec2(1100.0, 700.0));
        let hover_fill = ctx.global_style().visuals.widgets.hovered.weak_bg_fill;
        assert!(
            shapes
                .iter()
                .any(|s| s.rect == cell && s.fill == hover_fill),
            "the highlight should cover the whole cell {cell:?}"
        );
        // And nothing is highlighted when the pointer is elsewhere.
        pointer_at(&mut app, &ctx, pos2(5.0, 5.0));
        let shapes = painted_frames(&mut app, &ctx, vec2(1100.0, 700.0));
        assert!(
            !shapes
                .iter()
                .any(|s| s.rect == cell && s.fill == hover_fill)
        );
    }

    #[test]
    fn dragging_a_column_border_still_resizes_the_column() {
        let (mut app, ctx, _dir) = app_on_files();
        frames(&mut app, &ctx, 3);
        let name = header_rect(&ctx, "Name");
        let date = header_rect(&ctx, "Date modified");
        // The resize handle sits on the next cell's left edge, 3pt to either side. Only its
        // left half is reachable (from the cell's own left edge the cell takes the drag, as it
        // always has), so press just inside the gap. Each header rect reaches half the gap
        // beyond its cell, so this point is inside a header cell's clickable area as well:
        // the handle has to win over it.
        let gap = ctx.global_style().spacing.item_spacing.x;
        let border = pos2(date.left() + gap / 2.0 - 2.0, name.center().y);
        assert!(
            date.contains(border),
            "the press lands inside a header cell's clickable area"
        );

        let before = name.width();
        pointer_at(&mut app, &ctx, border);
        let button = |pos, pressed| Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame_with(
            &mut app,
            &ctx,
            RawInput {
                events: vec![button(border, true)],
                ..RawInput::default()
            },
        );
        for dx in [10.0, 25.0, 40.0] {
            let to = border + vec2(dx, 0.0);
            frame_with(
                &mut app,
                &ctx,
                RawInput {
                    events: vec![Event::PointerMoved(to)],
                    ..RawInput::default()
                },
            );
        }
        frame_with(
            &mut app,
            &ctx,
            RawInput {
                events: vec![button(border + vec2(40.0, 0.0), false)],
                ..RawInput::default()
            },
        );
        frames(&mut app, &ctx, 3);
        let grown = header_rect(&ctx, "Name").width() - before;
        // The column's new right edge follows the pointer, measured from where it was.
        let expected = border.x + 40.0 - name.right();
        assert!(
            (grown - expected).abs() < 1.5,
            "dragging the border should widen Name by {expected}pt, got {grown}"
        );
        assert_eq!(
            app.browser.sort().key,
            SortKey::Name,
            "and a drag on the border is not a click on a header"
        );
    }

    // ----- "Folders first" in the Sort menu -----------------------------------------

    fn listing(app: &ExploreApp) -> Vec<String> {
        (0..app.browser.len())
            .map(|i| app.browser.entry(i).unwrap().name.clone())
            .collect()
    }

    /// Click the text `label` (found where it is painted) and let the frames settle.
    fn click_text(app: &mut ExploreApp, ctx: &egui::Context, label: &str) {
        let at = text_pos(app, ctx, label);
        click_at(app, ctx, at + vec2(6.0, 6.0));
        frames(app, ctx, 2);
    }

    #[test]
    fn the_sort_menu_can_mix_folders_in_with_the_files_and_put_them_back() {
        let (mut app, ctx, _dir) = app_on_files();
        frames(&mut app, &ctx, 3);
        assert_eq!(
            listing(&app),
            ["d", "a.txt", "b.txt"],
            "folders are first to begin with"
        );
        assert!(app.browser.sort().folders_first);

        click_text(&mut app, &ctx, "Sort");
        click_text(&mut app, &ctx, "Folders first");
        assert!(!app.browser.sort().folders_first);
        assert_eq!(
            listing(&app),
            ["a.txt", "b.txt", "d"],
            "d is now sorted in by name"
        );

        click_text(&mut app, &ctx, "Sort");
        click_text(&mut app, &ctx, "Folders first");
        assert!(app.browser.sort().folders_first);
        assert_eq!(listing(&app), ["d", "a.txt", "b.txt"]);
    }

    /// How many line paths (a checkbox's tick is one) were painted in the next frame.
    fn painted_paths(app: &mut ExploreApp, ctx: &egui::Context) -> usize {
        fn count(shape: &egui::Shape) -> usize {
            match shape {
                egui::Shape::Vec(v) => v.iter().map(count).sum(),
                egui::Shape::Path(_) => 1,
                _ => 0,
            }
        }
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1100.0, 700.0))),
            ..RawInput::default()
        };
        let out = ctx.run_ui(input, |ui| app.draw(ui, Some(&FakeWindow)));
        out.shapes.iter().map(|c| count(&c.shape)).sum()
    }

    #[test]
    fn the_folders_first_checkbox_is_ticked_only_while_the_option_is_on() {
        let (mut app, ctx, _dir) = app_on_files();
        frames(&mut app, &ctx, 3);
        let closed = painted_paths(&mut app, &ctx);

        click_text(&mut app, &ctx, "Sort");
        assert!(app.browser.sort().folders_first);
        let ticked = painted_paths(&mut app, &ctx);
        assert!(
            ticked > closed,
            "an open menu with the option on draws its tick"
        );

        click_text(&mut app, &ctx, "Folders first"); // turn it off (this closes the menu)
        click_text(&mut app, &ctx, "Sort");
        assert!(!app.browser.sort().folders_first);
        assert_eq!(
            painted_paths(&mut app, &ctx),
            ticked - 1,
            "with the option off the same menu has one tick fewer"
        );
    }

    #[test]
    fn clicking_a_column_header_keeps_folders_mixed_in() {
        let (mut app, ctx, _dir) = app_on_files();
        frames(&mut app, &ctx, 3);
        click_text(&mut app, &ctx, "Sort");
        click_text(&mut app, &ctx, "Folders first");
        assert!(!app.browser.sort().folders_first);

        let date = header_rect(&ctx, "Date modified");
        click_at(&mut app, &ctx, pos2(date.right() - 4.0, date.center().y));
        frames(&mut app, &ctx, 2);
        assert_eq!(app.browser.sort().key, SortKey::Modified);
        assert!(
            !app.browser.sort().folders_first,
            "sorting by another column must not switch the choice back"
        );
    }

    #[test]
    fn the_folders_first_choice_is_part_of_the_saved_settings() {
        let (mut app, ctx, _dir) = app_on_files();
        frames(&mut app, &ctx, 3);
        assert!(app.current_settings(&ctx).sort.folders_first);
        click_text(&mut app, &ctx, "Sort");
        click_text(&mut app, &ctx, "Folders first");
        assert!(!app.current_settings(&ctx).sort.folders_first);
    }

    #[test]
    fn pasting_into_the_search_box_starts_a_search() {
        let (mut app, ctx, dir, platform) = app_on_files_with_platform();
        std::fs::write(dir.path().join("d/needle.txt"), "").unwrap();
        *platform.text.lock().unwrap() = Some("needle".into());
        let field = crate::search_box::id();
        assert!(
            open_field_menu(&mut app, &ctx, field),
            "right-clicking the search box opens a menu"
        );
        click_field_menu_entry(&mut app, &ctx, field, 2, false); // [Paste]
        assert_eq!(app.search.text, "needle");
        let start = Instant::now();
        while app.browser.search_query().is_none() {
            frames(&mut app, &ctx, 1);
            assert!(
                start.elapsed() < Duration::from_secs(3),
                "pasting never started a search"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(app.browser.search_query(), Some("needle"));
    }

    #[test]
    fn the_preview_text_offers_select_all_and_copy() {
        let (mut app, ctx, dir) = app_on_files();
        std::fs::write(dir.path().join("readme.md"), "hello preview").unwrap();
        app.browser.refresh();
        settle(&mut app, &ctx);
        app.preview_open = true;
        app.browser.click(row_of(&app, "readme.md"), false, false);
        frames(&mut app, &ctx, 3);
        assert_eq!(app.preview.loaded_text(), Some("hello preview"));

        let field = egui::Id::new("preview-text");
        assert!(
            open_field_menu(&mut app, &ctx, field),
            "right-clicking the preview text opens a menu"
        );
        click_field_menu_entry(&mut app, &ctx, field, 1, true); // Copy, --, [Select all]

        assert!(open_field_menu(&mut app, &ctx, field));
        let out = click_field_menu_entry(&mut app, &ctx, field, 0, false); // [Copy]
        assert_eq!(copied_text(&out).as_deref(), Some("hello preview"));
    }

    // ----- reordering the sidebar's favorites ---------------------------------------

    fn favorite_paths(app: &ExploreApp) -> Vec<PathBuf> {
        app.places
            .favorites
            .iter()
            .map(|f| f.path.clone())
            .collect()
    }

    /// An app whose sidebar favorites are `[/home, one, two]` (the last two pinned folders
    /// living outside the folder being viewed).
    fn app_with_two_pinned() -> (ExploreApp, egui::Context, tempfile::TempDir, [PathBuf; 2]) {
        let (mut app, ctx, dir) = app_on_files();
        let one = dir.path().join("one");
        let two = dir.path().join("two");
        std::fs::create_dir(&one).unwrap();
        std::fs::create_dir(&two).unwrap();
        app.toggle_pin(&one);
        app.toggle_pin(&two);
        frames(&mut app, &ctx, 3);
        (app, ctx, dir, [one, two])
    }

    #[test]
    fn migrating_an_old_order_puts_listed_folders_first_and_keeps_the_rest_in_place() {
        let base = Places {
            favorites: ["/a", "/b", "/c"]
                .map(|p| Place {
                    name: p.into(),
                    path: p.into(),
                })
                .to_vec(),
            locations: vec![],
            home: "/a".into(),
        };
        let list = |v: &[&str]| v.iter().map(PathBuf::from).collect::<Vec<_>>();
        let pick =
            |pinned: &[&str], order: &[&str]| default_favorites(&base, &list(pinned), &list(order));
        assert_eq!(pick(&[], &["/c", "/a"]), list(&["/c", "/a", "/b"]));
        // A pinned folder lands last unless the old order already places it.
        assert_eq!(pick(&["/d"], &["/c"]), list(&["/c", "/a", "/b", "/d"]));
        assert_eq!(
            pick(&["/d"], &["/d", "/a"]),
            list(&["/d", "/a", "/b", "/c"])
        );
        assert_eq!(
            pick(&[], &[]),
            list(&["/a", "/b", "/c"]),
            "no order: the default"
        );
    }

    #[test]
    fn sidebar_rows_use_the_platforms_names_where_it_has_them() {
        let base = Places {
            favorites: vec![Place {
                name: "alp".into(),
                path: "/Users/alp".into(),
            }],
            locations: vec![],
            home: "/Users/alp".into(),
        };
        let rows = favorite_places(&base, &["/Users/alp".into(), "/Users/alp/git".into()]);
        let shown: Vec<_> = rows
            .iter()
            .map(|r| (r.name.as_str(), r.path.to_str().unwrap()))
            .collect();
        assert_eq!(shown, [("alp", "/Users/alp"), ("git", "/Users/alp/git")]);
    }

    #[test]
    fn moving_a_favorite_to_a_slot() {
        let (mut app, ctx, _dir, [one, two]) = app_with_two_pinned();
        let home = PathBuf::from("/home");
        assert_eq!(
            favorite_paths(&app),
            [home.clone(), one.clone(), two.clone()]
        );

        app.move_favorite(2, 0); // the last one to the very top
        assert_eq!(
            favorite_paths(&app),
            [two.clone(), home.clone(), one.clone()]
        );
        app.move_favorite(0, 3); // the first one to the very bottom
        assert_eq!(
            favorite_paths(&app),
            [home.clone(), one.clone(), two.clone()]
        );
        app.move_favorite(1, 1); // dropped where it already is
        app.move_favorite(1, 2); // ...or just below itself
        assert_eq!(favorite_paths(&app), [home, one, two]);
        frames(&mut app, &ctx, 2);
    }

    #[test]
    fn dragging_a_favorite_in_the_sidebar_reorders_it() {
        let (mut app, ctx, _dir, [one, two]) = app_with_two_pinned();
        let rows = app.tree.favorite_rows.clone();
        assert_eq!(rows.len(), 3);
        let (grab, above_first) = (
            rows[2].1.center(),
            pos2(rows[0].1.center().x, rows[0].1.top() + 2.0),
        );

        pointer_at(&mut app, &ctx, grab);
        let press = |pressed| Event::PointerButton {
            pos: grab,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame_with(
            &mut app,
            &ctx,
            RawInput {
                events: vec![press(true)],
                ..RawInput::default()
            },
        );
        for step in 1..=6 {
            let t = step as f32 / 6.0;
            let at = grab + (above_first - grab) * t;
            frame_with(
                &mut app,
                &ctx,
                RawInput {
                    events: vec![Event::PointerMoved(at)],
                    ..RawInput::default()
                },
            );
        }
        let release = Event::PointerButton {
            pos: above_first,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        };
        frame_with(
            &mut app,
            &ctx,
            RawInput {
                events: vec![release],
                ..RawInput::default()
            },
        );
        frames(&mut app, &ctx, 2);

        assert_eq!(
            favorite_paths(&app),
            [two.clone(), PathBuf::from("/home"), one]
        );
        assert_eq!(
            app.browser.dir(),
            app.browser.dir(),
            "still viewing the same folder: a drag is not a click"
        );
        assert!(!app.drag.is_active(), "a favorite drag is not a file drag");
    }

    #[test]
    fn a_simple_click_on_a_favorite_still_opens_it() {
        let (mut app, ctx, _dir, [one, _two]) = app_with_two_pinned();
        let at = app.tree.favorite_rows[1].1.center();
        click_at(&mut app, &ctx, at);
        settle(&mut app, &ctx);
        assert_eq!(app.browser.dir(), one);
    }

    #[test]
    fn escape_cancels_a_favorite_drag() {
        let (mut app, ctx, _dir, [one, two]) = app_with_two_pinned();
        let rows = app.tree.favorite_rows.clone();
        let grab = rows[2].1.center();
        let target = pos2(grab.x, rows[0].1.top() + 2.0);
        pointer_at(&mut app, &ctx, grab);
        let press = Event::PointerButton {
            pos: grab,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        };
        frame_with(
            &mut app,
            &ctx,
            RawInput {
                events: vec![press],
                ..RawInput::default()
            },
        );
        for step in 1..=5 {
            let at = grab + (target - grab) * (step as f32 / 5.0);
            frame_with(
                &mut app,
                &ctx,
                RawInput {
                    events: vec![Event::PointerMoved(at)],
                    ..RawInput::default()
                },
            );
        }
        frame_with(
            &mut app,
            &ctx,
            RawInput {
                events: vec![key(Key::Escape, Modifiers::NONE)],
                ..RawInput::default()
            },
        );
        let release = Event::PointerButton {
            pos: target,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        };
        frame_with(
            &mut app,
            &ctx,
            RawInput {
                events: vec![release],
                ..RawInput::default()
            },
        );
        frames(&mut app, &ctx, 2);
        assert_eq!(
            favorite_paths(&app),
            [PathBuf::from("/home"), one, two],
            "nothing moved"
        );
    }

    #[test]
    fn move_up_and_down_in_the_sidebar_menu() {
        let (mut app, ctx, _dir, [one, two]) = app_with_two_pinned();
        app.run_menu_action(
            &ctx,
            MenuAction::MoveFavoriteUp,
            Target::Sidebar,
            vec![two.clone()],
        );
        assert_eq!(
            favorite_paths(&app),
            [PathBuf::from("/home"), two.clone(), one.clone()]
        );
        app.run_menu_action(
            &ctx,
            MenuAction::MoveFavoriteDown,
            Target::Sidebar,
            vec![two.clone()],
        );
        assert_eq!(
            favorite_paths(&app),
            [PathBuf::from("/home"), one.clone(), two.clone()]
        );
        // At the ends there is nowhere to go.
        app.run_menu_action(
            &ctx,
            MenuAction::MoveFavoriteDown,
            Target::Sidebar,
            vec![two.clone()],
        );
        app.run_menu_action(
            &ctx,
            MenuAction::MoveFavoriteUp,
            Target::Sidebar,
            vec![PathBuf::from("/home")],
        );
        assert_eq!(favorite_paths(&app), [PathBuf::from("/home"), one, two]);
    }

    #[test]
    fn the_sidebar_menu_for_a_favorite_draws_with_move_entries() {
        let (mut app, ctx, _dir, [_one, two]) = app_with_two_pinned();
        app.open_sidebar_menu(&ctx, two, pos2(80.0, 200.0));
        frames(&mut app, &ctx, 2);
        assert!(app.menu.is_some());
    }

    #[test]
    fn the_favorites_list_is_saved_as_one_key_and_restored() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = tempfile::tempdir().unwrap();
        let path = cfg.path().join("settings.json");
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let ctx = egui::Context::default();
        let mut app = ExploreApp::build(
            Arc::new(FakePlatform::default()),
            ctx.clone(),
            Some(dir.path().to_path_buf()),
            Settings::default(),
            Some(path.clone()),
        );
        settle(&mut app, &ctx);
        app.toggle_pin(&a);
        app.toggle_pin(&b);
        app.move_favorite(2, 0); // b to the top
        eframe::App::on_exit(&mut app);

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"favorites\""), "{text}");
        assert!(
            !text.contains("pinned") && !text.contains("favorite_order"),
            "{text}"
        );
        let saved = Settings::load(&path);
        assert_eq!(saved.favorites.as_deref().and_then(|f| f.first()), Some(&b));

        let ctx = egui::Context::default();
        let restored = ExploreApp::build(
            Arc::new(FakePlatform::default()),
            ctx,
            Some(dir.path().to_path_buf()),
            saved,
            None,
        );
        assert_eq!(favorite_paths(&restored), [b, PathBuf::from("/home"), a]);
    }

    #[test]
    fn a_saved_favorites_list_is_used_exactly_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let x = dir.path().join("x");
        std::fs::create_dir(&x).unwrap();
        // The user removed the built-in favorite entirely and kept just one folder.
        let settings = Settings {
            favorites: Some(vec![x.clone()]),
            ..Settings::default()
        };
        let ctx = egui::Context::default();
        let app = ExploreApp::build(
            Arc::new(FakePlatform::default()),
            ctx,
            Some(dir.path().to_path_buf()),
            settings,
            None,
        );
        assert_eq!(
            favorite_paths(&app),
            [x],
            "the platform's favorites are not added back"
        );
    }

    #[test]
    fn a_first_run_starts_from_the_platforms_favorites() {
        let (app, _ctx) = app_with_settings(Settings::default(), None);
        assert_eq!(favorite_paths(&app), [PathBuf::from("/home")]);
    }

    #[test]
    fn an_old_settings_file_is_migrated_and_rewritten_in_the_new_form() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = tempfile::tempdir().unwrap();
        let path = cfg.path().join("settings.json");
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        // The old format: pinned folders, and a separate order (b above Home above a).
        let old =
            format!(r#"{{"pinned": [{a:?}, {b:?}], "favorite_order": [{b:?}, "/home", {a:?}]}}"#);
        std::fs::write(&path, old).unwrap();

        let ctx = egui::Context::default();
        let mut app = ExploreApp::build(
            Arc::new(FakePlatform::default()),
            ctx.clone(),
            Some(dir.path().to_path_buf()),
            Settings::load(&path),
            Some(path.clone()),
        );
        settle(&mut app, &ctx);
        assert_eq!(
            favorite_paths(&app),
            [b.clone(), PathBuf::from("/home"), a.clone()],
            "the old order survives"
        );

        // It is rewritten in the new form shortly afterwards.
        let start = Instant::now();
        while std::fs::read_to_string(&path)
            .unwrap()
            .contains("favorite_order")
        {
            frame(&mut app, &ctx);
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "the file was never rewritten"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("\"favorites\"") && !text.contains("pinned"),
            "{text}"
        );
        assert_eq!(
            Settings::load(&path).favorites,
            Some(vec![b, PathBuf::from("/home"), a])
        );
    }

    #[test]
    fn files_can_be_dropped_onto_a_sidebar_favorite() {
        let (mut app, ctx, dir, [one, _two]) = app_with_two_pinned();
        let a = row_of(&app, "a.txt");
        drag_row(&mut app, &ctx, a);
        let at = center_of(&app, &one); // the favorite in the sidebar (it isn't in the list)
        pointer_at(&mut app, &ctx, at);
        release_at(&mut app, &ctx, at, Modifiers::NONE);
        settle(&mut app, &ctx);
        assert!(
            one.join("a.txt").exists(),
            "the file landed in the favorite"
        );
        assert!(!dir.path().join("a.txt").exists());
    }

    #[test]
    fn the_window_title_is_never_changed_by_navigating() {
        let (mut app, ctx, dir) = app_on_files();
        let mut titles = Vec::new();
        let mut run = |app: &mut ExploreApp| {
            let input = RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    pos2(0.0, 0.0),
                    vec2(1100.0, 700.0),
                )),
                ..RawInput::default()
            };
            let output = ctx.run_ui(input, |ui| app.draw(ui, Some(&FakeWindow)));
            for viewport in output.viewport_output.values() {
                for command in &viewport.commands {
                    if let egui::ViewportCommand::Title(t) = command {
                        titles.push(t.clone());
                    }
                }
            }
        };
        run(&mut app);
        app.browser.navigate(dir.path().join("d"));
        for _ in 0..20 {
            run(&mut app);
            std::thread::sleep(Duration::from_millis(5));
        }
        app.new_tab(dir.path().to_path_buf());
        for _ in 0..5 {
            run(&mut app);
        }
        assert!(
            titles.is_empty(),
            "the title was set to {titles:?}; it should stay \"Explore\""
        );
    }

    // ----- typing a file path in the address bar ------------------------------------

    /// Run frames for `seconds` of simulated time (60 fps), so animations such as egui's smooth
    /// scrolling can finish; back-to-back frames with no time between them barely move them.
    fn frames_over(app: &mut ExploreApp, ctx: &egui::Context, seconds: f64) {
        let start = ctx.input(|i| i.time);
        let mut t = start;
        while t < start + seconds {
            t += 1.0 / 60.0;
            let input = RawInput {
                time: Some(t),
                screen_rect: Some(egui::Rect::from_min_size(
                    pos2(0.0, 0.0),
                    vec2(1100.0, 700.0),
                )),
                ..RawInput::default()
            };
            let _ = ctx.run_ui(input, |ui| app.draw(ui, Some(&FakeWindow)));
        }
    }

    /// Type `text` into the address bar and press Enter.
    fn submit_address(app: &mut ExploreApp, ctx: &egui::Context, text: &str) {
        let here = app.browser.dir().to_path_buf();
        app.address.start_editing(&here);
        frames(app, ctx, 3);
        app.address.set_text(text);
        frame_with(
            app,
            ctx,
            RawInput {
                events: vec![key(Key::Enter, Modifiers::NONE)],
                ..RawInput::default()
            },
        );
        settle(app, ctx);
        frames(app, ctx, 3);
    }

    #[test]
    fn typing_a_file_path_opens_its_folder_and_selects_the_file() {
        let (mut app, ctx, dir) = app_on_files();
        std::fs::write(dir.path().join("d/inner.txt"), "").unwrap();
        let target = dir.path().join("d/inner.txt");
        submit_address(&mut app, &ctx, target.to_str().unwrap());
        assert_eq!(app.browser.dir(), dir.path().join("d"));
        assert_eq!(app.browser.selected_paths(), [target]);
        assert!(app.browser.error().is_none());
        assert!(!app.address.is_editing(), "the bar leaves edit mode");
    }

    #[test]
    fn typing_a_folder_path_still_just_goes_there() {
        let (mut app, ctx, dir) = app_on_files();
        submit_address(&mut app, &ctx, dir.path().join("d").to_str().unwrap());
        assert_eq!(app.browser.dir(), dir.path().join("d"));
        assert_eq!(app.browser.selection_len(), 0);
    }

    #[test]
    fn typing_a_missing_path_shows_the_not_found_message() {
        let (mut app, ctx, dir) = app_on_files();
        submit_address(
            &mut app,
            &ctx,
            dir.path().join("ghost.txt").to_str().unwrap(),
        );
        assert!(app.browser.error().unwrap().contains("ghost.txt"));
    }

    #[test]
    fn typing_a_hidden_files_path_reveals_it_and_says_so() {
        let (mut app, ctx, dir) = app_on_files();
        std::fs::write(dir.path().join("d/.secret"), "").unwrap();
        let target = dir.path().join("d/.secret");
        submit_address(&mut app, &ctx, target.to_str().unwrap());
        assert!(app.browser.show_hidden());
        assert_eq!(app.browser.selected_paths(), [target]);
        assert!(app.actions.notice().unwrap().text.contains("hidden"));
    }

    #[test]
    fn a_file_far_down_a_long_folder_is_scrolled_into_view() {
        for view in [ViewMode::Details, ViewMode::Icons] {
            let (mut app, ctx, dir) = app_on_a_long_folder();
            app.view = view;
            app.browser.navigate(dir.path().join("d")); // start somewhere else
            settle(&mut app, &ctx);
            frames(&mut app, &ctx, 3);
            let target = dir.path().join("f250.txt");
            submit_address(&mut app, &ctx, target.to_str().unwrap());
            frames_over(&mut app, &ctx, 2.0); // let the smooth scroll finish
            assert_eq!(app.browser.dir(), dir.path());
            assert_eq!(app.browser.selected_paths(), [target]);
            assert!(
                app.browser.scroll_fraction() > 0.6,
                "f250 is near the end of 300 files, but the list is only {:.0}% down ({view:?})",
                app.browser.scroll_fraction() * 100.0
            );
        }
    }

    /// Move the pointer to `pos`, let hover animations finish, and return the filled
    /// rectangles of a final frame.
    fn fills_with_pointer_at(
        app: &mut ExploreApp,
        ctx: &egui::Context,
        pos: egui::Pos2,
    ) -> Vec<egui::Rect> {
        pointer_at(app, ctx, pos);
        frames_over(app, ctx, 0.6);
        let input = RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                pos2(0.0, 0.0),
                vec2(1100.0, 700.0),
            )),
            ..RawInput::default()
        };
        let out = ctx.run_ui(input, |ui| app.draw(ui, Some(&FakeWindow)));
        filled_rects(&out).into_iter().map(|(r, _)| r).collect()
    }

    /// Fills that are a menu row: a strip inside the menu, not the menu's own background.
    fn row_fills(rects: &[egui::Rect], menu: egui::Rect) -> Vec<egui::Rect> {
        rects
            .iter()
            .copied()
            .filter(|r| menu.contains_rect(*r) && r.height() < 40.0 && r.width() > 40.0)
            .collect()
    }

    #[test]
    fn only_the_hovered_menu_row_has_a_background_and_open_with_is_no_exception() {
        let (mut app, ctx, _dir) = app_on_files();
        let a = row_of(&app, "a.txt");
        app.open_menu(
            &ctx,
            ContextRequest {
                row: Some(a),
                pos: pos2(300.0, 200.0),
            },
        );
        let first = first_menu_entry(&mut app, &ctx); // the "Open" row
        let menu = ctx
            .memory(|m| m.area_rect(egui::Id::new("context-menu")))
            .unwrap();
        let style = ctx.global_style();
        let pitch = style.spacing.interact_size.y + style.spacing.item_spacing.y;
        let open_with = first + vec2(0.0, pitch);
        let cut = first + vec2(0.0, 2.5 * pitch); // after "Open with" and a separator
        let away = pos2(5.0, 5.0);

        let idle = row_fills(&fills_with_pointer_at(&mut app, &ctx, away), menu);
        assert!(
            idle.is_empty(),
            "no row is highlighted with the pointer away, but got {idle:?}"
        );

        let on_open_with = row_fills(&fills_with_pointer_at(&mut app, &ctx, open_with), menu);
        assert_eq!(
            on_open_with.len(),
            1,
            "hovering Open with highlights just that row: {on_open_with:?}"
        );
        assert!(on_open_with[0].contains(open_with));

        let on_cut = row_fills(&fills_with_pointer_at(&mut app, &ctx, cut), menu);
        assert_eq!(
            on_cut.len(),
            1,
            "with the pointer on Cut only Cut is highlighted, not Open with: {on_cut:?}"
        );
        assert!(on_cut[0].contains(cut));

        let idle_again = row_fills(&fills_with_pointer_at(&mut app, &ctx, away), menu);
        assert!(
            idle_again.is_empty(),
            "Open with must not stay highlighted afterwards: {idle_again:?}"
        );
    }

    #[test]
    fn the_open_with_submenu_entries_have_no_resting_background_either() {
        let (mut app, ctx, _dir) = app_on_files();
        let a = row_of(&app, "a.txt");
        app.open_menu(
            &ctx,
            ContextRequest {
                row: Some(a),
                pos: pos2(300.0, 200.0),
            },
        );
        let first = first_menu_entry(&mut app, &ctx);
        let menu = ctx
            .memory(|m| m.area_rect(egui::Id::new("context-menu")))
            .unwrap();
        let style = ctx.global_style();
        let pitch = style.spacing.interact_size.y + style.spacing.item_spacing.y;

        // Hover "Open with": its submenu opens to the right. The pointer stays on the trigger,
        // so none of the submenu's entries is hovered.
        let trigger = first + vec2(0.0, pitch);
        let all = fills_with_pointer_at(&mut app, &ctx, trigger);
        // The submenu's own panel: a tall fill just right of the menu, level with the trigger.
        let panel = all
            .iter()
            .copied()
            .find(|r| {
                r.left() >= menu.right() - 4.0
                    && r.height() >= 40.0
                    && (r.top() - trigger.y).abs() < 30.0
            })
            .expect("the submenu opened (its own panel is painted)");
        let entry_fills = row_fills(&all, panel);
        assert!(
            entry_fills.is_empty(),
            "submenu entries must not have a resting background: {entry_fills:?}"
        );
    }

    /// Where each piece of text was painted this frame: `(text, top-left)`.
    fn painted_text(output: &egui::FullOutput) -> Vec<(String, egui::Pos2)> {
        fn walk(shape: &egui::Shape, out: &mut Vec<(String, egui::Pos2)>) {
            match shape {
                egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                egui::Shape::Text(t) => out.push((t.galley.text().to_string(), t.pos)),
                _ => {}
            }
        }
        let mut texts = Vec::new();
        output
            .shapes
            .iter()
            .for_each(|c| walk(&c.shape, &mut texts));
        texts
    }

    #[test]
    fn menu_text_does_not_move_when_a_row_is_hovered_or_left() {
        let (mut app, ctx, _dir) = app_on_files();
        let a = row_of(&app, "a.txt");
        app.open_menu(
            &ctx,
            ContextRequest {
                row: Some(a),
                pos: pos2(300.0, 200.0),
            },
        );
        let first = first_menu_entry(&mut app, &ctx);
        let menu = ctx
            .memory(|m| m.area_rect(egui::Id::new("context-menu")))
            .unwrap();
        let style = ctx.global_style();
        let pitch = style.spacing.interact_size.y + style.spacing.item_spacing.y;

        let positions = |app: &mut ExploreApp, pointer: egui::Pos2| {
            pointer_at(app, &ctx, pointer);
            frames_over(app, &ctx, 0.6);
            let input = RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    pos2(0.0, 0.0),
                    vec2(1100.0, 700.0),
                )),
                ..RawInput::default()
            };
            let out = ctx.run_ui(input, |ui| app.draw(ui, Some(&FakeWindow)));
            let texts = painted_text(&out);
            ["Open", "Open with", "Cut", "Copy"].map(|label| {
                texts
                    .iter()
                    // Only text inside the menu (the toolbar has buttons with the same names).
                    .find(|(t, p)| t == label && menu.contains(*p))
                    .map(|(_, p)| *p)
                    .unwrap_or_else(|| panic!("{label:?} was not painted"))
            })
        };

        let away = pos2(5.0, 5.0);
        let idle = positions(&mut app, away);
        let states = [
            ("hovering Open with", first + vec2(0.0, pitch)),
            ("away, with its submenu still open", away),
            ("hovering Cut", first + vec2(0.0, 2.5 * pitch)),
            ("away again", away),
        ];
        for (what, pointer) in states {
            let now = positions(&mut app, pointer);
            for (label, (before, after)) in ["Open", "Open with", "Cut", "Copy"]
                .iter()
                .zip(idle.iter().zip(now.iter()))
            {
                assert!(
                    (before.x - after.x).abs() < 0.01 && (before.y - after.y).abs() < 0.01,
                    "the text \"{label}\" moved from {before:?} to {after:?} while {what}"
                );
            }
        }
        // And every entry's text starts at the same left edge.
        assert!(
            (idle[0].x - idle[1].x).abs() < 0.01 && (idle[0].x - idle[2].x).abs() < 0.01,
            "entries are not aligned: {idle:?}"
        );
    }

    // ----- the Settings window ------------------------------------------------------

    use crate::settings_window::FieldKey;
    use explore_core::context_menu_edit::{Row, Target as EntryTarget};

    /// An app on `a.txt`, `b.txt` and `d/` whose config folder is a temp dir of its own, so
    /// `context-menu.json` can be read and written. `persist` is whether it is the first window.
    fn app_with_config(
        persist: bool,
    ) -> (
        ExploreApp,
        egui::Context,
        tempfile::TempDir,
        tempfile::TempDir,
    ) {
        app_with_config_and(Settings::default(), persist)
    }

    /// [`app_with_config`], starting from `settings`.
    fn app_with_config_and(
        settings: Settings,
        persist: bool,
    ) -> (
        ExploreApp,
        egui::Context,
        tempfile::TempDir,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let config = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "a").unwrap();
        std::fs::write(dir.path().join("b.txt"), "b").unwrap();
        std::fs::create_dir(dir.path().join("d")).unwrap();
        let platform = Arc::new(FakePlatform::default());
        *platform.config.lock().unwrap() = Some(config.path().to_path_buf());
        let ctx = egui::Context::default();
        let mut app = ExploreApp::open(
            platform,
            ctx.clone(),
            Some(dir.path().to_path_buf()),
            settings,
            persist,
        );
        settle(&mut app, &ctx);
        (app, ctx, dir, config)
    }

    fn texts_in(shape: &egui::Shape, label: &str, found: &mut Vec<egui::Pos2>) {
        match shape {
            egui::Shape::Vec(list) => list.iter().for_each(|s| texts_in(s, label, found)),
            egui::Shape::Text(text) if text.galley.text() == label => {
                found.push(text.pos + text.galley.size() / 2.0);
            }
            _ => {}
        }
    }

    /// Where `label` is painted this frame (the centre of each piece of text that is exactly
    /// `label`), in paint order: what is underneath comes first.
    fn find_text(app: &mut ExploreApp, ctx: &egui::Context, label: &str) -> Vec<egui::Pos2> {
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1100.0, 700.0))),
            ..RawInput::default()
        };
        let output = ctx.run_ui(input, |ui| app.draw(ui, Some(&FakeWindow)));
        let mut found = Vec::new();
        for clipped in &output.shapes {
            texts_in(&clipped.shape, label, &mut found);
        }
        found
    }

    /// Click the first thing labelled `label`.
    fn click_label(app: &mut ExploreApp, ctx: &egui::Context, label: &str) {
        let pos = *find_text(app, ctx, label)
            .first()
            .unwrap_or_else(|| panic!("nothing on screen says {label:?}"));
        click_at(app, ctx, pos);
        frame(app, ctx);
    }

    fn type_text(app: &mut ExploreApp, ctx: &egui::Context, text: &str) {
        frame_with(
            app,
            ctx,
            RawInput {
                events: vec![Event::Text(text.into())],
                ..RawInput::default()
            },
        );
    }

    /// Click into one of the entry's text fields (found by its real rectangle).
    fn click_field(app: &mut ExploreApp, ctx: &egui::Context, key: FieldKey) {
        let id = app.settings.as_mut().unwrap().editor().field_id(key);
        let rect = ctx.read_response(id).expect("the field is drawn").rect;
        click_at(app, ctx, rect.center());
        frame(app, ctx);
    }

    fn open_settings(app: &mut ExploreApp, ctx: &egui::Context) {
        frame_with(
            app,
            ctx,
            RawInput {
                events: vec![key(Key::Comma, CMD)],
                modifiers: CMD,
                ..RawInput::default()
            },
        );
        frames(app, ctx, 2);
        assert!(app.settings.is_some(), "⌘, opens the Settings window");
    }

    fn entry_rows(app: &mut ExploreApp) -> Vec<explore_core::context_menu_edit::Entry> {
        let rows = app.settings.as_mut().unwrap().editor().rows().to_vec();
        rows.into_iter()
            .filter_map(|r| match r {
                Row::Entry(e) => Some(e),
                Row::Unreadable(_) => None,
            })
            .collect()
    }

    #[test]
    fn settings_open_from_the_shortcut_and_the_button_and_close_again() {
        let (mut app, ctx, _dir, _config) = app_with_config(true);
        assert!(app.settings.is_none());
        open_settings(&mut app, &ctx);
        assert!(
            !find_text(&mut app, &ctx, "Add entry").is_empty(),
            "the window shows the right-click menu section"
        );
        // ⌘, again closes it: nothing is unsaved.
        frame_with(
            &mut app,
            &ctx,
            RawInput {
                events: vec![key(Key::Comma, CMD)],
                modifiers: CMD,
                ..RawInput::default()
            },
        );
        assert!(app.settings.is_none());

        // The command bar's button does the same.
        click_label(&mut app, &ctx, "Settings");
        assert!(app.settings.is_some());
    }

    #[test]
    fn an_entry_added_from_an_example_is_saved_and_offered_on_the_next_right_click() {
        let (mut app, ctx, dir, config) = app_with_config(true);
        let file = config.path().join("context-menu.json");
        open_settings(&mut app, &ctx);
        click_label(&mut app, &ctx, "Add entry");
        click_label(&mut app, &ctx, "Zip folder");
        let rows = entry_rows(&mut app);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (rows[0].name.as_str(), &rows[0].target),
            ("Zip folder", &EntryTarget::Folder)
        );
        assert!(!file.exists(), "nothing is written until Save");
        assert!(!find_text(&mut app, &ctx, "Unsaved changes").is_empty());

        click_label(&mut app, &ctx, "Save");
        let (menu, problems) = ContextMenu::parse(&std::fs::read_to_string(&file).unwrap());
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(menu.items_for(&dir.path().join("d"), true).len(), 1);
        assert!(find_text(&mut app, &ctx, "Unsaved changes").is_empty());

        // The running app picks it up on the next right-click, with no restart.
        let d = row_of(&app, "d");
        app.open_menu(
            &ctx,
            ContextRequest {
                row: Some(d),
                pos: pos2(300.0, 200.0),
            },
        );
        let offered = app
            .context_menu
            .menu()
            .items_for(&dir.path().join("d"), true);
        assert_eq!(offered.len(), 1);
        assert_eq!(offered[0].args, ["-r", "{parent}/{name}.zip", "."]);
    }

    #[test]
    fn an_entry_is_filled_in_by_typing_and_the_placeholder_buttons() {
        let (mut app, ctx, _dir, config) = app_with_config(true);
        open_settings(&mut app, &ctx);
        click_label(&mut app, &ctx, "Add entry");
        click_label(&mut app, &ctx, "Empty entry");
        frames(&mut app, &ctx, 2);
        // A new entry starts with the cursor in its name.
        type_text(&mut app, &ctx, "Look at ");
        // The placeholder goes where the cursor was, though the click took the focus away.
        let button = find_text(&mut app, &ctx, "{baseName}")[0];
        click_at(&mut app, &ctx, button);
        frames(&mut app, &ctx, 2);
        type_text(&mut app, &ctx, "!");
        click_field(&mut app, &ctx, FieldKey::Command);
        type_text(&mut app, &ctx, "open");

        let rows = entry_rows(&mut app);
        assert_eq!(rows[0].name, "Look at {baseName}!");
        assert_eq!(rows[0].command, "open");
        assert_eq!(rows[0].args, ["{path}"], "a new entry starts with {{path}}");
        assert_eq!(rows[0].target, EntryTarget::AnyFile);
        // The preview resolves the label for a sample file.
        assert!(!find_text(&mut app, &ctx, "Look at notes!").is_empty());

        // Offer it on png and jpg only.
        click_label(&mut app, &ctx, "Files with extension");
        click_field(&mut app, &ctx, FieldKey::Extensions);
        type_text(&mut app, &ctx, ".PNG, jpg");
        assert_eq!(
            entry_rows(&mut app)[0].target,
            EntryTarget::Extensions(vec!["png".into(), "jpg".into()])
        );

        click_label(&mut app, &ctx, "Save");
        let text = std::fs::read_to_string(config.path().join("context-menu.json")).unwrap();
        let (menu, problems) = ContextMenu::parse(&text);
        assert!(problems.is_empty(), "{problems:?}");
        for name in ["x.png", "x.jpg"] {
            let items = menu.items_for(Path::new(name), false);
            assert_eq!(items.len(), 1, "{name}");
            assert_eq!(items[0].command, "open");
        }
        assert!(menu.items_for(Path::new("x.txt"), false).is_empty());
    }

    #[test]
    fn an_unfinished_entry_is_flagged() {
        let (mut app, ctx, _dir, _config) = app_with_config(true);
        open_settings(&mut app, &ctx);
        click_label(&mut app, &ctx, "Add entry");
        click_label(&mut app, &ctx, "Empty entry");
        frames(&mut app, &ctx, 2);
        let warning = "Give it a name: it isn't shown in the menu without one.";
        assert!(!find_text(&mut app, &ctx, warning).is_empty());
        type_text(&mut app, &ctx, "Named");
        assert!(find_text(&mut app, &ctx, warning).is_empty());
    }

    #[test]
    fn deleting_and_reordering_entries_rewrites_the_file_and_keeps_what_it_does_not_know() {
        let (mut app, ctx, _dir, config) = app_with_config(true);
        let file = config.path().join("context-menu.json");
        std::fs::write(
            &file,
            r#"{"from_the_future": 7,
                "folder": [{"name": "First", "command": "one", "args": ["{path}"]},
                           {"name": "Second", "command": "two", "args": ["{path}"], "icon": "x"},
                           {"name": "Third", "command": "three", "args": [3]}]}"#,
        )
        .unwrap();
        open_settings(&mut app, &ctx);
        assert_eq!(entry_rows(&mut app).len(), 2, "the third can't be edited");

        // Move "First" below "Second", then delete it.
        click_label(&mut app, &ctx, "First");
        click_label(&mut app, &ctx, "Move down");
        let names: Vec<String> = entry_rows(&mut app).into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["Second", "First"]);
        assert_eq!(app.settings.as_mut().unwrap().editor().selected(), Some(1));
        click_label(&mut app, &ctx, "Delete entry");
        let names: Vec<String> = entry_rows(&mut app).into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["Second"]);

        // And a copy of "Second".
        click_label(&mut app, &ctx, "Second");
        click_label(&mut app, &ctx, "Duplicate");
        click_label(&mut app, &ctx, "Save");

        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(value["from_the_future"], 7, "an unknown key survives");
        let folder = value["folder"].as_array().unwrap();
        let names: Vec<&str> = folder.iter().map(|e| e["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["Second", "Second copy", "Third"]);
        assert_eq!(folder[0]["icon"], "x", "so does one inside an entry");
        assert_eq!(
            folder[2]["args"][0], 3,
            "and the entry the editor couldn't show"
        );
        assert!(!config.path().join("context-menu.json.bak").exists());
    }

    #[test]
    fn closing_with_unsaved_changes_asks_first() {
        let (mut app, ctx, _dir, config) = app_with_config(true);
        open_settings(&mut app, &ctx);
        click_label(&mut app, &ctx, "Add entry");
        click_label(&mut app, &ctx, "Open in VS Code");
        app.toggle_settings();
        frames(&mut app, &ctx, 2);
        assert!(app.settings.is_some(), "still open");
        click_label(&mut app, &ctx, "Keep editing");
        assert!(app.settings.is_some());

        app.toggle_settings();
        frames(&mut app, &ctx, 2);
        click_label(&mut app, &ctx, "Save and close");
        assert!(app.settings.is_none());
        assert!(config.path().join("context-menu.json").exists());

        // Discarding leaves the file as it was.
        let before = std::fs::read_to_string(config.path().join("context-menu.json")).unwrap();
        open_settings(&mut app, &ctx);
        click_label(&mut app, &ctx, "Delete entry");
        app.toggle_settings();
        frames(&mut app, &ctx, 2);
        click_label(&mut app, &ctx, "Discard changes");
        assert!(app.settings.is_none());
        assert_eq!(
            std::fs::read_to_string(config.path().join("context-menu.json")).unwrap(),
            before
        );
    }

    #[test]
    fn an_extra_window_can_save_entries_though_it_never_saves_the_session() {
        let (mut app, ctx, _dir, config) = app_with_config(false);
        assert!(app.settings_path.is_none());
        open_settings(&mut app, &ctx);
        click_label(&mut app, &ctx, "Add entry");
        click_label(&mut app, &ctx, "Open in VS Code");
        click_label(&mut app, &ctx, "Save");
        assert!(config.path().join("context-menu.json").exists());
        assert!(!config.path().join("settings.json").exists());
    }

    #[test]
    fn a_save_over_a_change_made_elsewhere_asks_before_overwriting() {
        let (mut app, ctx, _dir, config) = app_with_config(true);
        let file = config.path().join("context-menu.json");
        open_settings(&mut app, &ctx);
        click_label(&mut app, &ctx, "Add entry");
        click_label(&mut app, &ctx, "Open in VS Code");
        // Meanwhile another window (or a hand edit) writes the file.
        let other = r#"{"folder": [{"name": "Theirs", "command": "t", "args": ["{path}"]}]}"#;
        std::fs::write(&file, other).unwrap();

        click_label(&mut app, &ctx, "Save");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            other,
            "not overwritten"
        );
        click_label(&mut app, &ctx, "Reload it");
        let names: Vec<String> = entry_rows(&mut app).into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["Theirs"], "the other change is shown, ours is gone");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), other);
    }

    #[test]
    fn keys_pressed_in_the_settings_window_do_not_reach_the_file_list() {
        let (mut app, ctx, dir, _config) = app_with_config(true);
        let a = row_of(&app, "a.txt");
        app.browser.click(a, false, false);
        open_settings(&mut app, &ctx);
        for (k, modifiers) in [
            (Key::Delete, Modifiers::NONE),
            (Key::Delete, Modifiers::SHIFT),
        ] {
            frame_with(
                &mut app,
                &ctx,
                RawInput {
                    events: vec![key(k, modifiers)],
                    modifiers,
                    ..RawInput::default()
                },
            );
        }
        settle(&mut app, &ctx);
        assert!(dir.path().join("a.txt").exists(), "not trashed");
        assert!(!app.actions.is_blocking(), "and no delete question");

        // ⌘W closes the Settings window, not the tab (which here would close the app).
        frame_with(
            &mut app,
            &ctx,
            RawInput {
                events: vec![key(Key::W, CMD)],
                modifiers: CMD,
                ..RawInput::default()
            },
        );
        assert!(app.settings.is_none());
        assert_eq!(app.tabs.len(), 1);

        // A click outside the window gives the keyboard back to the list.
        open_settings(&mut app, &ctx);
        click_at(&mut app, &ctx, pos2(8.0, 694.0));
        assert!(!app.settings.as_ref().unwrap().has_keyboard());
    }

    #[test]
    fn the_settings_fields_have_the_cut_copy_paste_menu() {
        let (mut app, ctx, _dir, _config) = app_with_config(true);
        open_settings(&mut app, &ctx);
        click_label(&mut app, &ctx, "Add entry");
        click_label(&mut app, &ctx, "Open in VS Code");
        frames(&mut app, &ctx, 2);
        let name = app
            .settings
            .as_mut()
            .unwrap()
            .editor()
            .field_id(FieldKey::Name);
        assert!(open_field_menu(&mut app, &ctx, name));
    }

    // ----- the Settings window's Terminal page --------------------------------------

    fn kitty() -> TerminalConfig {
        explore_core::settings::terminal_presets()
            .into_iter()
            .find(|p| p.title == "kitty")
            .unwrap()
            .config
    }

    #[test]
    fn a_terminal_chosen_in_settings_is_used_at_once_and_saved() {
        let (mut app, ctx, dir, config) = app_with_config(true);
        open_settings(&mut app, &ctx);
        click_label(&mut app, &ctx, "Terminal");
        assert_eq!(app.terminal, None);
        click_label(&mut app, &ctx, "Another terminal");
        click_label(&mut app, &ctx, "kitty");
        assert_eq!(app.terminal, None, "nothing changes until Apply");
        assert!(!find_text(&mut app, &ctx, "Not applied yet").is_empty());
        // The preview shows the command for a sample folder, quoted as a shell would need.
        let sample = format!(
            "{} --directory '/home/Projects/My Project'",
            kitty().command
        );
        assert!(!find_text(&mut app, &ctx, &sample).is_empty(), "{sample}");

        click_label(&mut app, &ctx, "Apply");
        assert_eq!(app.terminal, Some(kitty()));
        let dir_path = dir.path().to_path_buf();
        assert_eq!(
            app.terminal_command(&dir_path),
            (
                Some(kitty().command.as_str()),
                vec!["--directory".to_owned(), dir_path.display().to_string()]
            )
        );

        // It is written with the rest of the settings.
        eframe::App::on_exit(&mut app);
        let saved = Settings::load(&config.path().join("settings.json"));
        assert_eq!(saved.terminal, Some(kitty()));
    }

    #[test]
    fn the_terminal_shortcut_runs_the_command_typed_in_settings() {
        let dir = tempfile::tempdir().unwrap();
        let platform = Arc::new(FakePlatform::default());
        let ctx = egui::Context::default();
        let mut app = ExploreApp::new(
            platform.clone(),
            ctx.clone(),
            Some(dir.path().to_path_buf()),
        );
        settle(&mut app, &ctx);
        open_settings(&mut app, &ctx);
        click_label(&mut app, &ctx, "Terminal");
        click_label(&mut app, &ctx, "Another terminal");
        frames(&mut app, &ctx, 2);
        // Choosing it puts the cursor in the command.
        type_text(&mut app, &ctx, "myterm");
        click_label(&mut app, &ctx, "Apply");
        app.toggle_settings();
        assert!(app.settings.is_none());

        let modifiers = CMD | Modifiers::ALT;
        frame_with(
            &mut app,
            &ctx,
            RawInput {
                events: vec![key(Key::T, modifiers)],
                modifiers,
                ..RawInput::default()
            },
        );
        let calls = platform.terminals.lock().unwrap().clone();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].1.as_deref(), Some("myterm"));
        assert_eq!(
            calls[0].2,
            [
                "--working-directory".to_owned(),
                dir.path().display().to_string()
            ],
            "the arguments a new custom terminal starts with"
        );
    }

    #[test]
    fn a_custom_terminal_without_a_command_cannot_be_applied() {
        let (mut app, ctx, _dir, _config) = app_with_config(true);
        open_settings(&mut app, &ctx);
        click_label(&mut app, &ctx, "Terminal");
        click_label(&mut app, &ctx, "Another terminal");
        frames(&mut app, &ctx, 2);
        let no_command = "Add a command, or choose the system's terminal.";
        assert!(!find_text(&mut app, &ctx, no_command).is_empty());
        click_label(&mut app, &ctx, "Apply");
        assert_eq!(app.terminal, None, "Apply is disabled");

        // Taking {path} out of the arguments is flagged too, but allowed.
        let command = app
            .settings
            .as_mut()
            .unwrap()
            .terminal_editor()
            .field_id(FieldKey::Command);
        let rect = ctx.read_response(command).expect("the field is drawn").rect;
        click_at(&mut app, &ctx, rect.center());
        frame(&mut app, &ctx);
        type_text(&mut app, &ctx, "t");
        assert!(find_text(&mut app, &ctx, no_command).is_empty());
        let warning =
            "No argument uses {path}, so the terminal isn't told which folder to open in.";
        assert!(find_text(&mut app, &ctx, warning).is_empty());
        let id = app
            .settings
            .as_mut()
            .unwrap()
            .terminal_editor()
            .field_id(FieldKey::Arg(1));
        let rect = ctx.read_response(id).expect("the field is drawn").rect;
        // The × at the end of that argument's row.
        let remove = find_text(&mut app, &ctx, "×")
            .into_iter()
            .find(|p| rect.y_range().contains(p.y) && p.x > rect.right())
            .expect("a remove button beside the argument");
        click_at(&mut app, &ctx, remove);
        frame(&mut app, &ctx);
        assert!(!find_text(&mut app, &ctx, warning).is_empty());
        click_label(&mut app, &ctx, "Apply");
        assert_eq!(
            app.terminal,
            Some(TerminalConfig {
                command: "t".into(),
                args: vec!["--working-directory".into()],
            })
        );
    }

    #[test]
    fn going_back_to_the_systems_terminal_removes_the_setting() {
        let settings = Settings {
            terminal: Some(kitty()),
            ..Settings::default()
        };
        let (mut app, ctx, _dir, config) = app_with_config_and(settings, true);
        open_settings(&mut app, &ctx);
        click_label(&mut app, &ctx, "Terminal");
        // The page opens on what is in use.
        assert!(!find_text(&mut app, &ctx, &kitty().command).is_empty());
        click_label(&mut app, &ctx, "The system's terminal");
        assert!(find_text(&mut app, &ctx, &kitty().command).is_empty());
        click_label(&mut app, &ctx, "Revert");
        assert!(
            !find_text(&mut app, &ctx, &kitty().command).is_empty(),
            "Revert brings the command back"
        );
        click_label(&mut app, &ctx, "The system's terminal");
        click_label(&mut app, &ctx, "Apply");
        assert_eq!(app.terminal, None);
        eframe::App::on_exit(&mut app);
        let text = std::fs::read_to_string(config.path().join("settings.json")).unwrap();
        assert!(!text.contains("terminal"), "{text}");
    }

    #[test]
    fn an_extra_window_applies_a_terminal_to_itself_without_saving_it() {
        let (mut app, ctx, _dir, config) = app_with_config(false);
        open_settings(&mut app, &ctx);
        click_label(&mut app, &ctx, "Terminal");
        click_label(&mut app, &ctx, "Another terminal");
        click_label(&mut app, &ctx, "Alacritty");
        click_label(&mut app, &ctx, "Apply");
        assert!(app.terminal.is_some(), "it works in this window");
        eframe::App::on_exit(&mut app);
        assert!(!config.path().join("settings.json").exists());
    }

    #[test]
    fn closing_with_an_unapplied_terminal_asks_and_can_apply_it() {
        let (mut app, ctx, _dir, _config) = app_with_config(true);
        open_settings(&mut app, &ctx);
        click_label(&mut app, &ctx, "Terminal");
        click_label(&mut app, &ctx, "Another terminal");
        click_label(&mut app, &ctx, "kitty");
        app.toggle_settings();
        frames(&mut app, &ctx, 2);
        assert!(app.settings.is_some(), "still open");
        click_label(&mut app, &ctx, "Save and close");
        assert!(app.settings.is_none());
        assert_eq!(app.terminal, Some(kitty()));
    }
}
