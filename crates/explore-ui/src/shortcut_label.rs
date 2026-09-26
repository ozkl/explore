//! Displaying a keyboard shortcut in the OS's own style. The bindings themselves
//! (`keys.rs`) are already cross-platform via egui's `Modifiers::COMMAND`; this is only
//! about how they're *shown* — symbols (⌘⌥⇧⌦↩) on macOS, spelled-out modifier names
//! elsewhere, since Windows/Linux have no "Command key" and users there don't read `⌘`
//! as `Ctrl`.

/// `mac` is shown on macOS, `other` everywhere else.
pub(crate) fn sc(mac: &'static str, other: &'static str) -> &'static str {
    if cfg!(target_os = "macos") {
        mac
    } else {
        other
    }
}
