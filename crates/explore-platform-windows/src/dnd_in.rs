//! Cursor position and modifiers while another app drags files over our window.
//!
//! Mirrors macOS's `dnd_in.rs`: winit 0.30 (which egui sits on) doesn't report the
//! cursor position during an external drag, so it's read straight from Win32.

use explore_core::dnd::Modifiers;
use explore_platform::{HasWindowHandle, PointerState};
use raw_window_handle::RawWindowHandle;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

/// The high bit of `GetKeyState`'s result is set when the key is currently held.
fn is_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { GetKeyState(i32::from(vk.0)) < 0 }
}

pub(crate) fn pointer_state(window: &dyn HasWindowHandle) -> Option<PointerState> {
    let RawWindowHandle::Win32(handle) = window.window_handle().ok()?.as_raw() else {
        return None;
    };
    // SAFETY: `hwnd` comes from a live window handle owned by the caller.
    let hwnd = HWND(handle.hwnd.get() as *mut core::ffi::c_void);

    let mut point = POINT::default();
    unsafe {
        GetCursorPos(&mut point).ok()?;
        // Non-zero on failure too, but there's nothing more useful to fall back to.
        let _ = ScreenToClient(hwnd, &mut point);
    }

    Some(PointerState {
        x: point.x as f32,
        y: point.y as f32,
        modifiers: Modifiers {
            shift: is_down(VK_SHIFT),
            ctrl: is_down(VK_CONTROL),
            alt: is_down(VK_MENU),
            // Windows has no separate "command" key; Ctrl doubles as the primary
            // modifier here too (see `explore-ui/src/keys.rs`'s use of `Modifiers::COMMAND`).
            command: is_down(VK_CONTROL),
        },
    })
}
