# Explore: notes for AI agents (and humans)

Explore is a **Windows-Explorer-style file manager for macOS**, written in Rust with egui. The
owner dislikes Finder and wants Explorer's model: breadcrumb address bar, navigation tree,
details view, tabs, Cut/Copy/Paste with move-on-paste, F2 rename. macOS is the only
implemented OS, but **every OS call sits behind a trait** so Windows and Linux can be added.
MIT licensed (`LICENSE`).

## Rules from the owner (follow these)

- **Never run `git add`, `git commit`, `git push`, or create branches/PRs.** The owner manages git.
  Editing files (including `.gitignore`) is fine.
- **Screenshots: capture only Explore's own window**, never the whole screen. The owner has
  other windows and two displays. Find the window id with JXA/CoreGraphics, then
  `screencapture -l <id> -x -o file.png`. Delete captures when done.
- **The real settings file is the owner's**: `~/Library/Application Support/Explore/settings.json`.
  Running the app writes to it. If you launch the app for a visual check, don't leave your
  test state behind (check whether the file exists first; remove only what you created).
- Shortcuts are Mac-native (Cmd) with Explorer-only keys kept (F2, Delete, Backspace = up,
  Alt+arrows). Prefer the owner's stated UX over general convention.
- Be honest about what was and wasn't verified. UI behaviour is verified with headless egui
  tests plus window captures; nobody can click the app from a tool.

## Commands

```bash
cargo run -p explore-app --release [-- /some/folder]   # binary is named `explore`
scripts/bundle.sh [--debug]     # builds target/bundle/Explore.app (icon + Info.plist + ad-hoc signature)
cargo test --workspace          # ~435 tests: core 130, platform 8, platform-macos 23, ui 270, app 4
```

**The quality gate before calling anything done** (all four):

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings   # check the EXIT CODE; do not pipe it through tail/head
scripts/check-deps.sh                                   # core/platform/ui must have no direct OS crates
cargo test --workspace
```

Environment gotchas: macOS has **no `timeout` command**; BSD `sed` needs `sed -i ''`; rustc is 1.93.

## Architecture

Cargo workspace. **Dependency rule (enforced by `scripts/check-deps.sh`): `explore-core`,
`explore-platform` and `explore-ui` must never depend directly on an OS-specific crate**
(`objc2*`, `windows*`, `gtk*`, ...). Transitive deps via eframe are fine.

| Crate | Role |
|---|---|
| `explore-core` | Pure logic, std only, fully unit-tested. No egui, no OS calls. |
| `explore-platform` | The OS boundary: `trait Platform` + shared types (incl. `WindowArgs`, the command line of a new window, and `builtin_icons`, Explore's own drawn folder/file icons for a platform with no system icon call). |
| `explore-platform-macos` | The macOS `Platform` implementation (objc2, `notify`/FSEvents). Empty on other targets. |
| `explore-platform-windows` | The Windows `Platform` implementation (`windows`-rs, `notify`/`ReadDirectoryChangesW`). Empty on other targets. |
| `explore-platform-linux` | The Linux `Platform` implementation (`notify`/inotify, freedesktop conventions). Empty on other targets. |
| `explore-ui` | The egui front end. Talks to the OS only through `Arc<dyn Platform>`. |
| `explore-app` | Binary `explore`: picks the platform, loads settings, runs eframe. Embeds `assets/icon.png` as the window/Dock icon. |

### explore-core (`crates/explore-core/src`)
`entry` (FileEntry, listing via injected flags fn) · `listing` (natural sort; folders first unless `SortSpec::folders_first` is off) ·
`nav` (History, breadcrumbs, `format_size`, tilde expansion) · `selection` (anchor/focus
multi-select, by path) · `typeahead` · `naming` (rename validation) · `ops` (**transfer engine**:
copy/move with progress, conflict callbacks, cancel; never overwrites by default; rename,
new folder, permanent delete, `tree_stats`) · `undo` (`UndoEntry`, `undo()`) · `search` (matching
+ cancellable BFS walk, by name (`search_tree`, glob-capable) or by file content
(`search_tree_contents`, plain substring, reusing `preview::text_preview` for the
binary/size-capped read — no separate content-sniffing logic to keep in sync)) ·
`preview` (text peek) · `dnd` (`resolve_effect`, `check_drop`) ·
`settings` (serde JSON, tolerant of unknown/missing keys) · `context_menu` (the user's
"Extra" entries: lenient parser, lookup by extension/folder, `ContextMenuFile` re-reads the
file when it changes) · `context_menu_edit` (the same file opened for *editing* by the Settings
window: `Document` is a flat list of `Row`s with a `Target`, plus templates, per-entry `issues()`,
a `preview()` for a sample item, and an atomic `save`. Its one extra duty over the parser: what it
doesn't understand survives a save — unknown top-level keys, unknown keys inside an entry, and
entries it can't show (`Row::Unreadable`, e.g. non-string `args`) are written back as they were;
where a save really can't keep something (a file that isn't JSON, a `"folder"` that isn't a list
and now has entries) the old file is first copied to `context-menu.json.bak`. This is why
`serde_json` has `preserve_order` on in the workspace: without it a save would re-sort the user's
keys alphabetically).

### Platform trait (`explore-platform/src/lib.rs`)
Directory listing (`read_dir` with hidden flag + package detection), places, open, icons
(`IconSpec`), trash (returns where items went, for undo), clipboard (files + text +
change count), watch (FSEvents), native drag-out, pointer position during external drags,
config dir, system fonts, thumbnails, reveal, open-with, terminal, `run_command` (background
process via the login shell, reports back through a callback), Quick Look, properties.
**To add an OS:** create `explore-platform-<os>` implementing `Platform`, select it by `cfg` in
`explore-app/src/main.rs` (currently a `compile_error!` on non-macOS).

### explore-ui (`crates/explore-ui/src`)
- `app.rs`: `ExploreApp`. `draw()` is one frame; order matters: sync → drag update → shortcuts →
  persist → panels (tabs, toolbar, status, sidebar, preview, central) → apply outputs → menu →
  properties windows → settings window → dialogs. **~1,300 lines of code, then a `#[cfg(test)] mod tests` of ~2,500
  lines from line ~1320** holding the shared test helpers.
- `browser.rs`: per-folder state: listing (loaded on a worker thread; a generation counter
  drops stale results), sort, hidden filter, multi-selection, history, watcher-driven reload,
  search (results replace the listing while active; `SearchMode::Name`/`Contents` picks
  `search_tree`/`search_tree_contents`, run on its own thread either way — content search reads
  real file bytes per candidate, so it's the heavier of the two, but still never touches the UI
  thread), scroll memory (fractions per folder, restored on Back/Forward/Up). **No egui in it.**
- `actions.rs`: copy/cut/paste, trash, delete, new folder, rename, undo, notices. **No egui.**
  A cut is a move only if the clipboard change count is unchanged since we wrote it.
- `commands.rs`: runs the user's "Extra" commands via `Platform::run_command`; failures come
  back over a channel as status-bar notices. **No egui.**
- `jobs.rs`: runs `ops::transfer`/delete on a worker, one job at a time; conflict prompts block
  the worker over a channel; "apply to all" lives in the worker. **No egui.**
- `drag.rs` + `dnd.rs`: `DragController` runs a drag (in-list, external from Finder, hand-off to
  a native drag when the pointer leaves the window) and returns `Intent`s; `DropTargets` is a
  per-frame registry of rectangles (widgets `add` while drawing; hit-tests use last frame's).
- `details.rs` (table) / `grid.rs` (icon view): both return a `DetailsOutput`
  (rename, drag start, context request, middle-click).
- `navtree.rs` (sidebar: favorites + lazy disk tree; drag to reorder favorites; "Show in
  Sidebar" on a folder — Items or Background menu — expands its ancestors, then scrolls to and
  outlines its row via `NavTree::reveal_and_highlight`; the outline (`highlighted`) is a
  separate concept from `selected` ("this is the open folder") and is dropped by
  `NavTree::dismiss_highlight`, called from `sync()` on any navigation at all (not just a tree
  click — the first cut only cleared it on a tree click, and the owner caught a stale outline
  left behind after navigating elsewhere through the file list). The scroll/highlight target is
  **not** one-shot: an ancestor's subfolder
  listing (`SubdirCache`) may still be loading, so the pending scroll is retried every frame
  until the row is actually drawn, rather than being dropped if it's missing the first time),
  `address.rs`
  (breadcrumbs, editable path), `menu.rs` (context menus; a package row like `.app` also gets "Show Package Contents", which just
  navigates into it), `text_menu.rs` (Cut/Copy/Paste for
  text fields), `settings_window.rs` (the Settings window, ⌘, or the command bar's "Settings"
  button; see "Settings window" below), `properties.rs`, `preview.rs`, `dialogs.rs`, `tabs.rs`, `search_box.rs` (framed like the address bar via `bar.rs`, which holds their shared height
  and frame; it takes all the width the toolbar leaves it, out to the right edge; a small
  "File"/"Content" toggle button, always reserved space at the right end regardless of which mode
  is active, switches `SearchMode` and re-runs the current query immediately — `applied_mode`
  exists purely so toggling alone, with the text unchanged, still counts as "changed" for the
  debounce logic to fire on),
  `keys.rs` (all shortcuts), `icons.rs` (icon + thumbnail texture caches — on macOS loads a
  few per frame on the UI thread, on Windows/Linux hands the work to `background_load.rs`'s
  worker thread instead; see `Platform::icons_may_load_in_background`), `fonts.rs`,
  `subdirs.rs` (cached sub-folder lists), `testing.rs` (`FakePlatform`).

**Tabs:** the *active* tab's state (`browser`, `rename`, `search`, ...) lives directly on
`ExploreApp`; other tabs are parked in `tabs: Vec<TabSlot>`. `select_tab` swaps them
(`swap_live`). Code elsewhere never needs to know about tabs.

### Multiple windows
**Every window is its own process** (⌘N, or "Open in new window" on a folder row, a sidebar folder or a
breadcrumb). `Platform::open_new_window(&WindowArgs)` re-launches the running executable with
`explore --secondary [--position=X,Y] [-- FOLDER]`; `WindowArgs::{to_args, parse}` (in `explore-platform`)
is the one definition of that format, used by the launcher and by `explore-app/src/main.rs`.
- A `--secondary` window reads `settings.json` but **never writes it** (`ExploreApp::open(.., persist)`),
  so windows can't overwrite each other. Only the first window saves tabs, size and favorites; a
  favorite pinned in an extra window is lost when it closes.
- The new window is placed 30pt down-right of the one that opened it (macOS moves a window that
  would run off-screen back onto it).
- Why not several egui viewports in one process: eframe shuts the whole app down when the *root*
  window closes, and only the root window has a native handle (needed for our drag-out and drop
  tracking). Separate processes avoid both.
- Not done: dragging a tab out into a window; windows don't share favorites/settings live.

### Settings window (`settings_window.rs`)
⌘, (`Keys::settings`) or the "Settings" button at the end of the command bar. One egui `Window`
with a column of sections on the left (`Section`; adding a page = a variant, a label, and an arm
in `SettingsWindow::show`; a dot after a section's name marks unsaved changes on it). Two so
far: "Right-click menu" and "Terminal".

**"Terminal"** (`TerminalEditor`) edits `settings.json`'s `terminal` key: "The system's
terminal" (= no key) or "Another terminal" with a command, argument boxes, a `{path}` insert
button, "Fill in for" presets (`settings::terminal_presets`: Alacritty, Ghostty, iTerm (Mac
only), kitty, WezTerm. On a Mac, Alacritty/kitty/WezTerm use the full path of the program inside
the app, since `open -a` can't open them in a folder; Ghostty and iTerm are the reverse — no
command starts them in a folder (Ghostty's `--help` says so itself), but both apps' `Info.plist`
declare they open folders, so their preset is `open -a <App> {path}`, which also reuses the
running app instead of starting a second copy as `open -na … --args` would. Checked here: the
Alacritty and kitty flags against their `--help`, and the Ghostty/iTerm folder declarations in
their `Info.plist`; none of the five was actually launched, and WezTerm isn't installed),
a preview of the command line for a sample folder, and warnings
(`TerminalConfig::issues`: no command — which also disables Apply — no `{path}`, a blank
argument). That warning is the notice `settings.json` never had for a forgotten `{path}`.
- The page never writes a file. On Apply, `SettingsWindow::show` hands the new value back
  (`Shown::terminal`) and `ExploreApp` puts it in its own `terminal` field, so it is used from
  the next "Open terminal here" on, with no restart. `current_settings()` includes that field, so
  the ordinary debounced `persist` saves it — **in the first window only**. An extra
  (`--secondary`) window still never writes `settings.json`: there the change lasts until that
  window closes, and the page's footer says so. Other windows already open keep the terminal
  they started with.

**"Right-click menu"** edits
`context-menu.json` through `explore_core::context_menu_edit` — the file stays the single source
of truth, the window is just a friendlier way to write it:
- Entries are listed under "Files by extension / Every file / Folders / Inside a folder (empty
  space)". An entry the file repeats under several extensions is shown as one row ("png, jpg")
  and written back under each (only merged when that keeps every extension's order).
- The form: a "Show for" choice, name, command, one box per argument (reorder/remove), buttons
  that insert `{path}`/`{parent}`/`{name}`/`{baseName}` where the cursor last was in the name or
  an argument (else as a new argument), a live preview (label, command line, working folder for a
  made-up item under the home folder) and inline warnings (no name/command/extension, no
  placeholder, blank argument). "Add entry" offers an empty entry or a ready-made example
  (`context_menu_edit::templates`). Warnings never block a save: an unfinished entry is kept in
  the file (and reported by the menu's own parser, as a hand-written one would be).
- **Nothing is written until Save.** Save is atomic and the menu picks it up on the next
  right-click (`ContextMenuFile::refresh`, as for a hand edit). Closing with unsaved changes asks.
- **Extra windows may save it too.** The "`--secondary` never writes" rule exists because
  `settings.json` is saved continuously, so two windows would overwrite each other's session;
  `context-menu.json` is only written on an explicit Save. What guards it instead: Save compares
  the file with what the window read, and if it changed meanwhile (another window's save, a hand
  edit) it asks "Overwrite it / Reload it" rather than silently clobbering.
- While the last click was inside the window it owns the keyboard (`has_keyboard`): list
  shortcuts are off (Delete must not trash the files behind it) and ⌘W closes the window, not
  the tab. Clicking outside gives the keyboard back.
- Text-field ids include a per-selection `serial`: egui keeps cursor and undo history per id, so
  reusing ids across entries would let ⌘Z in one entry bring back another entry's text.
- Tests (in `app.rs`'s test module, "the Settings window") drive it black-box: `click_label`
  finds a button by its painted text, `click_field`/`type_text` type into a field, and
  `app_with_config` gives the app a temp config folder (`FakePlatform::config`).
- Visual checks without touching the owner's files: the macOS config dir comes from `$HOME`, so
  `HOME=<scratch dir> target/debug/explore --secondary` reads and writes only there. Synthetic
  keystrokes are refused by macOS on this machine, so the window can't be opened from a tool.
- Not done: macOS's own app menu has no "Settings…" item (that needs an OS call; the shortcut and
  button are the only ways in), and no drag-to-reorder.

### Custom right-click entries (`context-menu.json`)
Next to `settings.json`. Edited by hand or from the Settings window (above). Adds an **Extra** submenu (below *Open with*, or below *Open in new
tab* for folders) when the single selected item has entries; nothing is shown otherwise. Re-read
on the next right-click after the file changes; a bad entry is skipped and reported as a notice.
```json
{
  "extensions": { "png": [{ "name": "Edit in Pixelmator", "command": "open",
                            "args": ["-a", "Pixelmator Pro", "{path}"] }],
                  "zip": [{ "name": "Unzip to {baseName}", "command": "unzip",
                            "args": ["{path}", "-d", "{baseName}"] }] },
  "folder": [{ "name": "Zip folder", "command": "zip", "args": ["-r", "{parent}/{name}.zip", "."] }],
  "folderBackground": [{ "name": "Open in VS Code", "command": "code", "args": ["{path}"] }]
}
```
Extension keys ignore case and a leading dot; `"*"` is every file (folders use `"folder"`), listed
after the entries for the file's own extension. `{path}`, `{parent}`, `{name}` and `{baseName}`
are filled in both in `args` and in the entry's own `name` label (so "Unzip to {baseName}" shows
the real name per file, not the literal placeholder): `{path}` is the item's full path, `{parent}`
its containing folder, `{name}` its bare name with any extension, `{baseName}` that name without
its extension (`archive.zip` → `archive`; falls back to `{name}` if there's no extension). None is
added for you, and an entry that mentions none of them still runs (without them) but is reported
as a notice.

Runs through the login shell (so Homebrew tools are found) with its **cwd set to the item's own
folder — for a folder entry, that's the folder itself, not its parent.** This is why the "Zip
folder" example above zips `"."` rather than `"{path}"`: passing the absolute `{path}` as zip's
source argument while already sitting inside that folder makes zip store every entry under its
full absolute path (`Users/you/projects/thing/...`), so extracting it recreates that whole path
tree instead of just `thing`'s contents — a real bug caught by actually running it, not a
hypothetical. `"."` avoids it: zip stores paths relative to cwd, so the archive holds exactly the
folder's own contents, which `unzip -d {baseName}` then extracts cleanly into a same-named
sibling folder.

**`"folder"` and `"folderBackground"` are two separate lists, not one shared by both**
(mirroring Windows Explorer's own `Directory` vs. `Directory\Background` registry split) —
`"folder"` is offered when you right-click a folder itself (Items menu), `"folderBackground"` when
you right-click empty space inside one (the folder being viewed, as if it were the selected
item). They're kept apart on purpose: an entry that makes sense from outside a folder (a zip,
created beside it) usually doesn't make sense from inside it looking at itself, and vice versa.
List an entry in both if it genuinely applies either way. Not offered on the sidebar/address-bar
menus.

### Settings
`~/Library/Application Support/Explore/settings.json` (path from `Platform::config_dir`).
Keys: `show_hidden`, `sort` (`key`, `ascending`, `folders_first`; a file without the last means on), `view`, `preview_pane`, `sidebar_width`, `window_size`, `tabs`,
`active_tab`, `favorites` (the sidebar's ordered list, the single source of truth; `None`
= use the platform's). The old `pinned` / `favorite_order` keys are still **read** (migration)
but never written. Saved ~0.6 s after a change and on exit, atomically.
`terminal` (`None` by default, `Settings::TerminalConfig { command, args }`) is what "Open
terminal here" launches. Set it on the Settings window's "Terminal" page, or by hand:
```json
"terminal": {
  "command": "/Applications/Alacritty.app/Contents/MacOS/alacritty",
  "args": ["-e", "cd", "{path}"]
}
```
`command` follows the same convention as `context-menu.json`'s `ExtraItem::command` (a program
name on the login shell's `PATH`, or a full path — a cask install like the Alacritty example
above typically isn't symlinked onto `PATH`, hence the full path). `args` uses the *same*
`{path}`/`{parent}`/`{name}`/`{baseName}` placeholder vocabulary as `context-menu.json` (shared
code: `context_menu::Placeholders`, made `pub(crate)` for exactly this reuse) — deliberately not
a separate `{dir}` of its own, since `{path}` already means "the thing this command runs on" and
a terminal is no different, it just always runs on a folder. `{parent}`/`{name}`/`{baseName}`
still resolve too (that folder's own parent/name/name-without-extension), for something like a
`--title {name}` flag. **No entries are added for you** — same as `context_menu::ExtraItem::args`
— left empty (or omitted), `command` is run with no arguments at all, not a default; a config
that leaves out `{path}` opens somewhere unexpected rather than erroring, exactly the class of
mistake `context-menu.json`'s "forgot `{path}`" notice already warns about for its own entries
(the Settings window's Terminal page shows that warning; a hand edit is still not reported at
startup — see the loose end noted in Known gaps).
Most CLI-driven terminals (Alacritty, kitty, ...) need `["--working-directory", "{path}"]`
spelled out explicitly to actually open in the given folder; some want a different flag or
`{path}` somewhere other than last (as above). `ExploreApp` holds the value
in its own `terminal` field (loaded from the file, replaced only by the Settings window's Apply)
and `current_settings()` writes that field back on every save, so a hand-edited value survives
and one set in the window is saved. A hand edit takes effect after a restart; one made in the
Settings window takes effect at once. Threaded through
`Platform::open_terminal(dir, app, args)` (`args` already resolved via `TerminalConfig::argv`,
ignored when `app` is `None`): Linux tries `app`+`args` before its auto-detected candidates
(which still use their own hardcoded `--working-directory=`), Windows runs `app` with `args` and
`dir` as its cwd (belt-and-suspenders, before falling back to Windows Terminal, then `cmd`).
**macOS is not `open -a <app> -- <dir>`** — that's what the *default* (no override) case uses,
and it only works because Terminal.app registers itself as able to open a folder as a document;
confirmed on real hardware that most third-party terminals don't and fail outright (Alacritty:
"cannot open files in the 'folder' format"). A configured `app` is instead launched directly
through the login shell with `args`, so `command` must be a program whose CLI actually accepts
whatever flag `args` gives it — the default `--working-directory` works for Alacritty and kitty,
not for iTerm2 (no plain CLI directory flag; it's AppleScript/URL-scheme driven) or Terminal.app
itself (hence the separate default path).

## Testing approach (important)

- Core and platform code have ordinary unit tests (`tempfile` dirs). macOS clipboard tests use
  a private pasteboard; the Trash test cleans up after itself.
- **UI is tested headlessly through the real app**: `app.draw(ui, Some(&FakeWindow))` inside
  `egui::Context::run_ui` with synthetic `RawInput` events (clicks, drags, keys, drops,
  right-clicks). Helpers in `app.rs` tests: `frame`, `frame_with`, `frames`, `settle`,
  `app_on_files[_with_platform]`, `click_at`, `pointer_at`, `drag_row`, `center_of`,
  `row_of`, `first_menu_entry`, `open_field_menu`. Find a field's rect with
  `ctx.read_response(id)`, a menu's with `ctx.memory(|m| m.area_rect(id))`, painted shapes via
  the `FullOutput` that `run_ui` returns.
- `FakePlatform` (`testing.rs`) does real directory listings and records OS-level calls
  (reveal, terminal, open-with, quick look, drag-out) so tests can assert them.
- **Temp dirs on macOS live under `/var/...` but canonicalize to `/private/var/...`**: compare
  like with like.
- **Bug workflow that has paid off:** reproduce with a failing test first; fix; then
  *temporarily undo the fix and confirm the test fails* (proves it guards). Several "obvious"
  diagnoses were wrong until tested this way.
- Visual checks: launch the bundle and capture its window. Trick: write a settings file
  (view, tabs, favorites, preview pane) so the app starts in the state you want to see, then
  clean up.

## egui / platform gotchas (each one cost time)

- **Two icons:** the bundle icon `Explore.icns` (built by `scripts/bundle.sh` from `scripts/make_icon.py`)
  is what macOS shows for the app when it isn't running. While running, eframe sets the Dock icon
  itself and uses *its own logo* unless the viewport has an icon, so `main.rs` embeds
  `crates/explore-app/assets/icon.png` (also drawn by `make_icon.py --png`; `bundle.sh` regenerates
  it). Both come from one drawing; after editing it, run `bundle.sh` so they stay the same.
- **macOS 26 "icon jail":** an icon that doesn't fill a rounded square (e.g. a bare shape on a
  transparent background) is wrapped in a gray tile by the system, but only in the Dock/Finder when
  the app isn't running (the runtime icon is drawn as-is). So the icon is a full opaque tile, padded
  like Apple's icon grid (`GRID_MARGIN`, tile = 80% of the canvas) so it is the same size as other
  apps' icons. Unfixable alternatives that were tried: opaque edge pixels or corners on a transparent
  icon (still jailed) and a Finder custom icon (works, but breaks the code signature). To check what
  the system draws without looking at the Dock, render `NSWorkspace.iconForFile(app)` (JXA) to a PNG
  (use a fresh path: icons are cached). `NSRunningApplication.icon` from another process does *not*
  show the runtime icon (it reports the file's generic one).
- **Table column headers:** each header cell is one clickable widget over the whole cell (`details::header_id`),
  not a `Button` around the label. egui_extras' column-resize handle is only 3pt wide on each side of
  the border and, because the header cells sense drag too, only its *left* half is reachable; that is
  how it already behaved. Tests that click at fixed places along the address bar must use
  `short_temp_dir()`: a long random temp path overflows the breadcrumbs (right-to-left layout).
- **eframe/egui are pinned to 0.35**: 0.36 needs rustc 1.95; this machine has 1.93. egui uses
  **winit 0.30**: no drag-out, no drop position, no accept/reject feedback. So native drag-out
  is our own `NSDraggingSession` (`dnd_out.rs`), external-drop position is polled from AppKit
  (`dnd_in.rs`), and the hover cursor during external drags is macOS's (always "copy"). Our
  label shows the real effect.
- ⌘C/⌘X arrive as `Event::Copy/Cut`, and **⌘V arrives as `Event::Paste` only if the clipboard
  holds text**. So copied files also put their *names* on the clipboard as text.
- **`consume_key(mods, key)` lets extra modifiers through**: consume the most specific
  combination first (⌘⌥1 before ⌘1, Ctrl+Shift+Tab before Ctrl+Tab). See `keys.rs` + its tests.
- "Click on empty list space" must check `ctx.layer_id_at(pos)` **and** the panel's clip rect:
  menus/dialogs are drawn over the list, and the table can overflow its panel.
- egui closes a popup on **any click (even a right-click) if it was open the frame before**, so a
  right-click that should open a new menu over an open one closes it again. `ExploreApp::replace_menu`
  closes the old menu and opens the new one on the next frame (in `sync`).
- `Popup` id is `response.id.with("popup")`; only one popup is open at a time. Clicking a
  menu entry steals focus from a text field (the field must ignore that loss and take focus
  back). A right-click collapses a text selection (`text_menu` remembers and restores it).
- `ScrollArea::show_rows` lays rows out using the **outer** ui's spacing: set it before the
  scroll area or long grids drift.
- egui text fields have no built-in context menu; egui's `TextEditState::store` consumes it.
- Editing scripts: **`cargo fmt` reflows code**, so text-replacement patches written against
  earlier formatting silently fail to apply. Re-read the file (or use regex) before patching,
  and confirm the change landed.
- Clipboard-changing, Trash and Finder-affecting actions are covered by tests that use
  private pasteboards / fakes; don't run them against the real clipboard in tests.

## Windows/Linux notes

This machine is a Mac with no Windows box, no Wine, and no Linux desktop session, so most of
this was verified by compiling/linking/testing for the targets rather than by running the app.
The owner *has* since run a build on real Windows hardware once — that surfaced two real bugs
(both since fixed, see below) that no amount of cross-compiling here would have caught, which is
worth remembering before trusting "it compiles" too far. What *has* been verified, and how, if
you need to re-check it without a Windows/Linux machine either:
- **Windows**: `cargo build --target x86_64-pc-windows-gnu -p explore-app` compiles and links
  the whole app for real, using the `mingw-w64` toolchain (`x86_64-w64-mingw32-gcc`) plus
  `rustup target add x86_64-pc-windows-gnu` — no Windows machine needed for that much. `cargo
  check`/`clippy --target x86_64-pc-windows-gnu` are much faster for iterating than a full build.
  Nothing has actually *run*.
- **Linux**: `cross build`/`cross test --target x86_64-unknown-linux-gnu` (needs Docker; `cross`
  runs the target in a real container) compiles *and executes* non-GUI unit tests for real —
  `explore-core`, `explore-platform` and most of `explore-platform-linux` were actually run this
  way, with a real filesystem and real inotify. `cargo check --target x86_64-unknown-linux-gnu`
  (no `cross`/Docker, using the host's own pinned toolchain) is a much faster compile-only check
  for the same target. The GUI itself never ran (no display in the container); clipboard tests
  degrade to "no clipboard available" there rather than failing.
- **QEMU emulation artifact**: this Mac is Apple Silicon, so `cross`'s Linux container runs under
  QEMU user-mode emulation. `std::process::Command::new(path).spawn()` was observed to return
  `Ok` even for a path that doesn't exist under that emulation — a real x86_64 Linux kernel
  returns `ENOENT` immediately. Don't trust a spawn-of-a-bogus-path test result from `cross`; see
  `explore-platform-linux/src/system.rs`'s window-spawn test for where this was hit.
- **`notify`'s backend is automatic**: unlike macOS (`macos_fsevent` vs `macos_kqueue`, chosen by
  a Cargo feature), the Linux (`inotify`) and Windows (`ReadDirectoryChangesWatcher`) backends are
  pulled in by `notify`'s own `Cargo.toml` via `target.cfg(...)` tables, not a feature flag —
  `notify.workspace = true` with no extra features is enough.
- **Linux clipboard is text-only for files, by design, for now**: `arboard`'s `file_list()` only
  ever serves the raw `text/uri-list` clipboard *target*, with no plain-text fallback, so if
  Explore used it directly, egui's own clipboard read (which is what turns Ctrl+V into
  `Event::Paste`, and which also happens to go through `arboard` internally) would think the
  clipboard held nothing and Explore's own file paste would silently stop working. Instead the
  file list is carried *as* the clipboard text, formatted the standard `text/uri-list` way. That
  keeps Explore's own Cut/Copy/Paste solid but means it doesn't (yet) interoperate with another
  app's file copy/paste (Nautilus, Dolphin, ...) — see `explore-platform-linux/src/clipboard.rs`.
  There's also no `GetClipboardSequenceNumber` equivalent on Linux, so `clipboard_change_count`
  is a local "did *we* write since you last checked" counter, not a true "did anything change"
  one — harmless in practice, since a paste always re-reads the clipboard's current content
  rather than trusting what was cut.
- **`reveal` on Linux is best-effort**: there's no cross-desktop "select this file in the file
  manager" API, so it tries `nautilus`/`dolphin`/`thunar`/`nemo --select` in turn and falls back
  to opening the parent folder with `xdg-open`.
- **Real bugs found by actually running it on Windows** (none of them would ever show up from
  cross-compiling here — there's no substitute for someone actually running it):
  - A console window flashed up before the actual GUI window — a Windows binary is a *console*
    subsystem app unless told otherwise. Fixed: `explore-app/src/main.rs` sets
    `#![windows_subsystem = "windows"]` (a no-op on every other target). Confirmed fixed.
  - Icons were invisible, **twice**. First attempt: assumed legacy shell icons (folder,
    generic file-type icons especially) have no real alpha channel, only an old-style AND mask,
    and that `GetDIBits`'s 32-bit conversion leaves alpha at 0 for those — so `icons.rs` fell
    back to reading the mask via `GetIconInfo`/a second `GetDIBits` call. Still invisible after
    that. Current approach, which doesn't depend on that diagnosis being right: render the icon
    with `DrawIconEx` over a solid black background and again over solid white, and recover
    per-pixel alpha from *how differently the two turned out* (`alpha = 255 -
    (on_white - on_black)`; the on-black render is already premultiplied color, exactly what
    `from_rgba_premultiplied` wants) — verified by unit test for the arithmetic itself
    (`icons.rs`'s `alpha_from_black_and_white` tests), but the surrounding GDI calls
    (`CreateCompatibleDC`/`CreateCompatibleBitmap`/`DrawIconEx`) are, like everything else here,
    unverified until it's actually run. If icons are *still* invisible after this, the bug is
    probably not in alpha handling at all (both diagnoses assumed that) — worth checking whether
    `SHGetFileInfoW` is returning a valid `HICON` in the first place before touching pixel math
    again. **Confirmed fixed** on real hardware.
  - `.exe` files showed the generic file icon in the listing, even though Explore's own
    Properties window (which looks up the real path, not a shared generic one) showed each one's
    actual icon correctly — a strong hint the bug was in *which* `IconSpec` the listing asked for,
    not in icon extraction itself. It was: `explore-ui/src/icons.rs`'s `spec_for()` treated `.exe`
    like any other extension (one shared `IconSpec::Extension("exe")` icon for all of them), but
    unlike `.txt` or `.png`, executables don't have one shared icon — each embeds its own, the
    same reason a macOS `.app` package gets `IconSpec::Path` instead of a shared type icon.
    `spec_for()` now does the same for `.exe`. Confirmed fixed.
- **Cmd vs. Ctrl needs no platform code**: `explore-ui/src/keys.rs` already builds every shortcut
  from `Modifiers::COMMAND`, egui's own cross-platform "primary modifier", not a raw Cmd/Ctrl
  check. Confirmed straight from `egui-winit`'s source
  (`modifiers.command = if cfg!(target_os = "macos") { super_ } else { ctrl }`): Ctrl+C, Ctrl+N,
  etc. already work on Windows/Linux with zero code changes. Don't re-litigate this — if a
  shortcut seems wrong on Windows/Linux, look for a stray `.ctrl`/`.mac_cmd` check bypassing
  `Modifiers::COMMAND`, not a missing translation layer. Confirmed working by the owner on
  real Windows hardware (Ctrl+C/Ctrl+V).
- **...but the displayed shortcut *labels* were still hardcoded mac symbols** (⌘⌥⇧⌦⌫↩) —
  a separate, purely-cosmetic bug from the above (the bindings were always fine; the menu text
  showing them wasn't). Fixed by `explore-ui/src/shortcut_label.rs`'s `sc(mac, other)` helper,
  used everywhere a shortcut hint or symbol-bearing label is drawn (`menu.rs`'s context menus,
  `app.rs`'s toolbar tooltips and View menu, `tabs.rs`'s new-tab tooltip) — spelled-out modifier
  names (`Ctrl+X`, `Alt+Enter`, `Shift+Del`, ...) off macOS. Same module/pattern also gives
  `menu.rs`'s `reveal_label()` its per-OS wording ("Open in Explorer" on Windows — the owner's
  own suggested wording — "Show in File Manager" on Linux, "Show in Finder" on macOS) for the
  `Reveal` menu entry, previously hardcoded to "Show in Finder" everywhere. If you add a new
  shortcut hint or an OS-specific label anywhere in `explore-ui`, route it through `sc`/a similar
  helper rather than writing a mac symbol or "Finder"/"Explorer" directly — this class of bug is
  easy to reintroduce one string literal at a time.
- **Native drag-out is real on Windows, confirmed working all directions on real hardware**
  (`dnd_out.rs`): `DoDragDrop` runs the whole drag protocol; a source only implements
  `IDropSource` (two callbacks) and a minimal `IDataObject` that hands back one `CF_HDROP`
  medium. It's a *blocking* call — unlike macOS's async `NSDraggingSession`, `on_end` is invoked
  right after `DoDragDrop` returns, from inside `start_drag_out` itself. First hardware test found
  Explore → Explore and Explorer → Explore working but Explore → real Explorer silently doing
  nothing; cause was `IDataObject::EnumFormatEtc` stubbed to `E_NOTIMPL` — real Explorer's drop
  target actually calls it to discover what's on offer, while another Explore window's own
  (winit-provided) drop handling apparently just probes `QueryGetData` directly, so it never
  noticed the gap. Fixed with a minimal `IEnumFORMATETC` enumerator (`FormatEnumerator`) over the
  one format offered, and **confirmed working in all three directions** on a second hardware
  pass. Linux/X11 still has no drag-out at all — that asymmetry is structural, not laziness: XDND
  is a client-side-only convention with no OS state machine to lean on the way `DoDragDrop` is,
  and Wayland's `wl_data_device` is a different protocol again — either is a standalone project
  on the scale of everything else in this file combined.
- **`pointer_state` (cursor position during an external drag-in) is implemented on Windows
  (`GetCursorPos`+`ScreenToClient`+`GetKeyState`) and on Linux under X11 (`QueryPointer` via a
  cached `x11rb` connection, opened lazily and reused rather than reconnecting every poll) — but
  stays `None` on a native Wayland session (a Wayland window handle, not X11), since Wayland
  deliberately has no global pointer query.
- **Quick Look's menu entry and Space shortcut are hidden, not just failing, off macOS**: added
  `Platform::supports_quick_look()` (mac: `true`, Windows/Linux: `false`) so
  `explore-ui/src/menu.rs` doesn't even show the entry and `app.rs`'s `toggle_quick_look` is a
  silent no-op — instead of showing something that would fail with a notice every single time.
- **Icons/thumbnails now load in the background on Windows/Linux** (`background_load.rs` +
  `icons.rs`), not throttled-per-frame-on-the-UI-thread like macOS. This was a real, measured
  concern, not premature optimization: the Windows icon extraction added this session
  (`DrawIconEx` rendered twice per icon, plus `.exe` files now each needing their own real-path
  lookup instead of one shared per-extension icon) is meaningfully heavier than macOS's original
  single `NSWorkspace` call the old "~1ms, throttle to 6/frame" design was sized around.
  **The one thing that made this non-trivial**: the `Platform::icon`/`thumbnail` trait doc has
  always said "call on the UI thread," and macOS's implementation *hard*-enforces it —
  `MainThreadMarker::new()?` returns `None` for every icon if called off the main thread, not an
  error, just silent permanent failure. A naive "always background it" change would have broken
  every icon on macOS without a single compile error. Fixed by adding
  `Platform::icons_may_load_in_background` (mac: `false`, Windows/Linux: `true` — Windows'
  GDI/shell calls and Linux's, whatever it ends up being, don't care which thread calls them) and
  branching on it once, at `IconCache`/`ThumbCache` construction: same public API either way, mac
  keeps its original throttled-synchronous path untouched (zero risk to something that already
  worked), Windows/Linux get a real worker thread via the generic `BackgroundLoader<Req, Res>`.
  Guarded by a real test that fails without the fix
  (`icons.rs`'s `an_icon_loads_in_the_background_instead_of_blocking_get`, plus
  `background_load.rs`'s own tests for the loader in isolation) — if you touch this again, the
  bug workflow in "Testing approach" (temporarily undo the fix, confirm the test fails) applies
  same as anywhere else.

## Conventions

- Keep OS calls out of `explore-ui`/`explore-core`. New OS capability = new `Platform` method
  (+ macOS impl + `FakePlatform` impl + a test).
- File operations never overwrite silently (`ops::unique_dest`, conflict prompts). Anything that
  can't be undone (replace, permanent delete) is not pushed on the undo stack.
- Long/blocking work goes on worker threads and wakes the UI with the `Repaint` callback;
  the UI thread never blocks on disk (small previews and thumbnails excepted).
- Errors reach the user as status-bar notices, not panics.
- Match the surrounding code's comment style: explain *why*, keep it short.

## Known gaps / ideas

- Windows and Linux ports (M5): `explore-platform-windows`/`-linux` implement the core of
  `Platform` (listing, places, open/open-with, trash, clipboard incl. files, watch, terminal,
  properties, icons on Windows) plus native drag-out and pointer tracking on Windows (confirmed
  working, all directions, on real hardware) and pointer tracking (X11 only) on Linux — see
  "Windows/Linux notes" below for what's real vs. best-effort vs. still unverified. Still missing:
  a CI matrix; native drag-out on Linux (XDND/`wl_data_device` have no `DoDragDrop`-style OS
  convenience API to lean on — a standalone project); real system
  icons on Linux (XDG icon-theme + rendering, also standalone — the owner chose bundled icons
  instead for now: `explore_platform::builtin_icons` draws a gold folder and a sheet of paper
  with a coloured band per broad file kind, at any size, with no assets or dependencies; it
  lives in `explore-platform` rather than the Linux crate so its tests run on every OS),
  no thumbnails on Linux (the icon view shows the icon instead) and no system UI font
  discovery there either; Quick Look has no equivalent on either OS (the menu entry and shortcut
  are hidden there via `Platform::supports_quick_look()` rather than shown and failing).
- The Settings window covers the right-click entries and the terminal: view/sort defaults and
  key remapping (the keymap is in `keys.rs`) have no UI. It has no entry in macOS's own app menu
  either.
- A hand-edited `settings.json` `terminal` whose `args` never mention `{path}` still isn't
  reported at startup (`Settings::load` is silent by design); it opens in the wrong folder. The
  Settings window's Terminal page does warn about it, for a value seen or set there.
- No redo; no rubber-band selection; no file-promise drops (Photos/Mail); no "select the folder
  you came from" after Up/Back.
- Middle-click opens new tabs from list rows and the sidebar, not from breadcrumbs.
- Quick Look uses `qlmanage` (doesn't follow the selection); big-image thumbnails decode on the
  UI thread **on macOS specifically** (deliberate — AppKit requires it there, and it's fast
  enough; Windows/Linux load in the background, see `icons.rs`/`background_load.rs`); the app
  is ad-hoc signed (sharing needs Developer ID + notarization).
- Shipping binaries requires keeping dependency license notices (`cargo-about` could generate them).
