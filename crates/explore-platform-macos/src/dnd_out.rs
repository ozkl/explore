//! Native drag sessions out of our window (to Finder, Mail, editors, ...).
//!
//! winit/egui cannot start a drag, so we call `beginDraggingSession…` on the window's
//! content view ourselves, with file-URL pasteboard items and system file icons.

use std::path::PathBuf;

use explore_core::dnd::{DropEffect, DropEffects};
use explore_platform::{DragEndCallback, DragOutcome, HasWindowHandle, PlatformError, Result};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSDragOperation, NSDraggingContext, NSDraggingItem, NSDraggingSession, NSDraggingSource,
    NSEvent, NSEventModifierFlags, NSEventType, NSView, NSWorkspace,
};
use objc2_foundation::{NSMutableArray, NSPoint, NSRect, NSSize, NSString, NSURL};
use raw_window_handle::RawWindowHandle;

/// Icons are stacked with a small offset so a multi-file drag looks like a pile.
const ICON_SIZE: f64 = 48.0;
const STACK_OFFSET: f64 = 6.0;
const MAX_STACKED: usize = 8;

struct SourceIvars {
    mask: NSDragOperation,
    on_end: DragEndCallback,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "ExploreDragSource"]
    #[ivars = SourceIvars]
    struct DragSource;

    unsafe impl NSObjectProtocol for DragSource {}

    unsafe impl NSDraggingSource for DragSource {
        #[unsafe(method(draggingSession:sourceOperationMaskForDraggingContext:))]
        unsafe fn source_operation_mask(
            &self,
            _session: &NSDraggingSession,
            _context: NSDraggingContext,
        ) -> NSDragOperation {
            self.ivars().mask
        }

        #[unsafe(method(draggingSession:endedAtPoint:operation:))]
        unsafe fn ended(
            &self,
            _session: &NSDraggingSession,
            _point: NSPoint,
            operation: NSDragOperation,
        ) {
            (self.ivars().on_end)(outcome_of(operation));
        }
    }
);

impl DragSource {
    fn new(mtm: MainThreadMarker, ivars: SourceIvars) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(ivars);
        unsafe { msg_send![super(this), init] }
    }
}

fn outcome_of(op: NSDragOperation) -> DragOutcome {
    if op.contains(NSDragOperation::Move) {
        DragOutcome::Dropped(DropEffect::Move)
    } else if op.contains(NSDragOperation::Copy) {
        DragOutcome::Dropped(DropEffect::Copy)
    } else if op.contains(NSDragOperation::Link) {
        DragOutcome::Dropped(DropEffect::Link)
    } else {
        DragOutcome::Cancelled
    }
}

fn mask_of(allowed: DropEffects) -> NSDragOperation {
    let mut mask = NSDragOperation::None;
    if allowed.contains(DropEffects::COPY) {
        mask |= NSDragOperation::Copy;
    }
    if allowed.contains(DropEffects::MOVE) {
        mask |= NSDragOperation::Move;
    }
    if allowed.contains(DropEffects::LINK) {
        mask |= NSDragOperation::Link;
    }
    mask
}

pub(crate) fn start_drag_out(
    window: &dyn HasWindowHandle,
    paths: &[PathBuf],
    allowed: DropEffects,
    on_end: DragEndCallback,
) -> Result<()> {
    let mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
    let RawWindowHandle::AppKit(handle) = window
        .window_handle()
        .map_err(|_| PlatformError::UnsupportedWindow)?
        .as_raw()
    else {
        return Err(PlatformError::UnsupportedWindow);
    };
    if paths.is_empty() {
        return Err(PlatformError::Drag("nothing to drag".into()));
    }

    // SAFETY: the handle is a live NSView owned by the window, and we are on the main thread.
    let view: &NSView = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
    let ns_window = view.window().ok_or(PlatformError::UnsupportedWindow)?;
    let cursor = ns_window.mouseLocationOutsideOfEventStream();

    let workspace = NSWorkspace::sharedWorkspace();
    let items = NSMutableArray::new();
    for (i, path) in paths.iter().enumerate() {
        let path_str = NSString::from_str(&path.to_string_lossy());
        let url = NSURL::fileURLWithPath_isDirectory(&path_str, path.is_dir());
        let item = NSDraggingItem::initWithPasteboardWriter(
            NSDraggingItem::alloc(),
            &ProtocolObject::from_retained(url),
        );

        let icon = workspace.iconForFile(&path_str);
        icon.setSize(NSSize::new(ICON_SIZE, ICON_SIZE));
        let shift = STACK_OFFSET * i.min(MAX_STACKED - 1) as f64;
        let frame = NSRect::new(
            NSPoint::new(
                cursor.x - ICON_SIZE / 2.0 + shift,
                cursor.y - ICON_SIZE / 2.0 - shift,
            ),
            NSSize::new(ICON_SIZE, ICON_SIZE),
        );
        // SAFETY: `icon` is a valid NSImage and outlives the call.
        unsafe { item.setDraggingFrame_contents(frame, Some(&icon)) };
        items.addObject(&*item);
    }

    // AppKit wants the mouse event that initiates the drag. The real one was already
    // consumed by winit, so synthesize a drag event at the current cursor position.
    let timestamp = objc2_app_kit::NSApp(mtm)
        .currentEvent()
        .map_or(0.0, |e| e.timestamp());
    let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        NSEventType::LeftMouseDragged,
        cursor,
        NSEventModifierFlags::empty(),
        timestamp,
        ns_window.windowNumber(),
        None,
        0,
        1,
        1.0,
    )
    .ok_or_else(|| PlatformError::Drag("could not create mouse event".into()))?;

    let source = DragSource::new(
        mtm,
        SourceIvars {
            mask: mask_of(allowed),
            on_end,
        },
    );
    view.beginDraggingSessionWithItems_event_source(
        &items,
        &event,
        &ProtocolObject::<dyn NSDraggingSource>::from_retained(source),
    );
    Ok(())
}
