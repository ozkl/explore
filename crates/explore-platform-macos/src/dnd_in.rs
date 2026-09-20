//! Cursor position and modifiers while another app drags files over our window.
//!
//! winit 0.30 (which egui sits on) reports which files hover/drop but not where the
//! cursor is, so we read it from AppKit ourselves.

use explore_core::dnd::Modifiers;
use explore_platform::{HasWindowHandle, PointerState};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSView};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use raw_window_handle::RawWindowHandle;

pub(crate) fn pointer_state(window: &dyn HasWindowHandle) -> Option<PointerState> {
    MainThreadMarker::new()?;
    let RawWindowHandle::AppKit(handle) = window.window_handle().ok()?.as_raw() else {
        return None;
    };
    // SAFETY: the handle is a live NSView owned by the window, and we are on the main thread.
    let view: &NSView = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    let ns_window = view.window()?;

    let screen = NSEvent::mouseLocation();
    let in_window = ns_window.convertRectFromScreen(NSRect::new(screen, NSSize::new(0.0, 0.0)));
    let local: NSPoint = view.convertPoint_fromView(in_window.origin, None);
    let y = if view.isFlipped() {
        local.y
    } else {
        view.bounds().size.height - local.y
    };

    let flags = NSEvent::modifierFlags_class();
    Some(PointerState {
        x: local.x as f32,
        y: y as f32,
        modifiers: Modifiers {
            shift: flags.contains(NSEventModifierFlags::Shift),
            ctrl: flags.contains(NSEventModifierFlags::Control),
            alt: flags.contains(NSEventModifierFlags::Option),
            command: flags.contains(NSEventModifierFlags::Command),
        },
    })
}
