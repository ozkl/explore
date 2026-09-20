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
cargo test --workspace          # ~313 tests: core 87, platform-macos 20, ui 206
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
| `explore-platform` | The OS boundary: `trait Platform` + shared types. |
| `explore-platform-macos` | The only `Platform` implementation (objc2, `notify`/FSEvents). Empty on other targets. |
| `explore-ui` | The egui front end. Talks to the OS only through `Arc<dyn Platform>`. |
| `explore-app` | Binary `explore`: picks the platform, loads settings, runs eframe. |

### explore-core (`crates/explore-core/src`)
`entry` (FileEntry, listing via injected flags fn) · `listing` (natural sort, folders first) ·
`nav` (History, breadcrumbs, `format_size`, tilde expansion) · `selection` (anchor/focus
multi-select, by path) · `typeahead` · `naming` (rename validation) · `ops` (**transfer engine**:
copy/move with progress, conflict callbacks, cancel; never overwrites by default; rename,
new folder, permanent delete, `tree_stats`) · `undo` (`UndoEntry`, `undo()`) · `search` (matching
+ cancellable BFS walk) · `preview` (text peek) · `dnd` (`resolve_effect`, `check_drop`) ·
`settings` (serde JSON, tolerant of unknown/missing keys) · `context_menu` (the user's
"Extra" entries: lenient parser, lookup by extension/folder, `ContextMenuFile` re-reads the
file when it changes).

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
  properties windows → dialogs. **~1,300 lines of code, then a `#[cfg(test)] mod tests` of ~2,500
  lines from line ~1320** holding the shared test helpers.
- `browser.rs`: per-folder state: listing (loaded on a worker thread; a generation counter
  drops stale results), sort, hidden filter, multi-selection, history, watcher-driven reload,
  search (results replace the listing while active), scroll memory (fractions per folder,
  restored on Back/Forward/Up). **No egui in it.**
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
- `navtree.rs` (sidebar: favorites + lazy disk tree; drag to reorder favorites), `address.rs`
  (breadcrumbs, editable path), `menu.rs` (context menus; a package row like `.app` also gets "Show Package Contents", which just
  navigates into it), `text_menu.rs` (Cut/Copy/Paste for
  text fields), `properties.rs`, `preview.rs`, `dialogs.rs`, `tabs.rs`, `search_box.rs`,
  `keys.rs` (all shortcuts), `icons.rs` (icon + thumbnail texture caches), `fonts.rs`,
  `subdirs.rs` (cached sub-folder lists), `testing.rs` (`FakePlatform`).

**Tabs:** the *active* tab's state (`browser`, `rename`, `search`, ...) lives directly on
`ExploreApp`; other tabs are parked in `tabs: Vec<TabSlot>`. `select_tab` swaps them
(`swap_live`). Code elsewhere never needs to know about tabs.

### Custom right-click entries (`context-menu.json`)
Next to `settings.json`. Adds an **Extra** submenu (below *Open with*, or below *Open in new
tab* for folders) when the single selected item has entries; nothing is shown otherwise. Re-read
on the next right-click after the file changes; a bad entry is skipped and reported as a notice.
```json
{
  "extensions": { "png": [{ "name": "Edit in Pixelmator", "command": "open",
                            "args": ["-a", "Pixelmator Pro", "{path}"] }],
                  "md":  [{ "name": "Open in Zed", "command": "zed" }] },
  "folders": [{ "name": "Open in VS Code", "command": "code" }]
}
```
Extension keys ignore case and a leading dot. `{path}` in `args` is the item's full path; with no
`{path}` the path is appended. Runs in the folder (or the file's folder) through the login shell,
so Homebrew tools are found. Only the Items menu has it (not the sidebar/address-bar menus).

### Settings
`~/Library/Application Support/Explore/settings.json` (path from `Platform::config_dir`).
Keys: `show_hidden`, `sort`, `view`, `preview_pane`, `sidebar_width`, `window_size`, `tabs`,
`active_tab`, `favorites` (the sidebar's ordered list, the single source of truth; `None`
= use the platform's). The old `pinned` / `favorite_order` keys are still **read** (migration)
but never written. Saved ~0.6 s after a change and on exit, atomically.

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

- Windows and Linux ports (M5): new platform crates + a CI matrix; nothing exists yet.
- No in-app settings screen and no key remapping (the keymap is in `keys.rs`).
- No redo; no rubber-band selection; no file-promise drops (Photos/Mail); no "select the folder
  you came from" after Up/Back.
- Middle-click opens new tabs from list rows and the sidebar, not from breadcrumbs.
- Quick Look uses `qlmanage` (doesn't follow the selection); big-image thumbnails decode on the
  UI thread; the app is ad-hoc signed (sharing needs Developer ID + notarization).
- Shipping binaries requires keeping dependency license notices (`cargo-about` could generate them).
