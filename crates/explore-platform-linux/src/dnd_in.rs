//! Cursor position and modifiers while another app drags files over our window.
//!
//! Only meaningful under X11: `QueryPointer` returns a window-relative position with no
//! participation from our own event loop needed. Wayland has no such global query by
//! design, so a Wayland window handle (a native Wayland client, which is what winit
//! normally is on a Wayland session even though XWayland exists for legacy X11 apps)
//! always reports `None` here — matching how the UI already treats a missing position
//! as "stay inert" rather than an error.

use std::sync::OnceLock;

use explore_core::dnd::Modifiers;
use explore_platform::{HasWindowHandle, PointerState};
use raw_window_handle::RawWindowHandle;
use x11rb::protocol::xproto::{ConnectionExt, KeyButMask};
use x11rb::rust_connection::RustConnection;

/// Opened once and reused: connecting to the X server on every poll during a drag
/// (called roughly every frame, see `drag.rs`'s `POLL_INTERVAL`) would be wasteful.
/// `None` once means "no X11 to query" (e.g. a Wayland session) and isn't retried.
fn connection() -> Option<&'static RustConnection> {
    static CONN: OnceLock<Option<RustConnection>> = OnceLock::new();
    CONN.get_or_init(|| x11rb::connect(None).ok().map(|(conn, _screen)| conn))
        .as_ref()
}

pub(crate) fn pointer_state(window: &dyn HasWindowHandle) -> Option<PointerState> {
    let window_id = match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Xlib(h) => h.window as u32,
        RawWindowHandle::Xcb(h) => h.window.get(),
        _ => return None,
    };
    let conn = connection()?;
    let reply = conn.query_pointer(window_id).ok()?.reply().ok()?;
    let bits: u16 = reply.mask.into();
    let held = |bit: KeyButMask| bits & u16::from(bit) != 0;
    Some(PointerState {
        x: reply.win_x as f32,
        y: reply.win_y as f32,
        modifiers: Modifiers {
            shift: held(KeyButMask::SHIFT),
            ctrl: held(KeyButMask::CONTROL),
            alt: held(KeyButMask::MOD1),
            // No separate "command" key on Linux; Ctrl doubles as the primary modifier
            // here too (see `explore-ui/src/keys.rs`'s use of `Modifiers::COMMAND`).
            command: held(KeyButMask::CONTROL),
        },
    })
}
