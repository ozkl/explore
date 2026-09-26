//! Native drag sessions out of our window (to Explorer, Outlook, editors, ...).
//!
//! winit/egui cannot start a drag, so this calls `DoDragDrop` directly, backed by a
//! minimal `IDataObject` that only ever hands back one thing — a `CF_HDROP` file list —
//! and an `IDropSource` that just watches for the mouse button coming up or Escape.
//!
//! Unlike macOS's `NSDraggingSession` (which starts the drag and returns immediately,
//! reporting completion later through a delegate callback), `DoDragDrop` is a blocking
//! call: it runs its own message loop and only returns once the drag ends. So `on_end`
//! is simply called right after it returns, from inside `start_drag_out` itself, rather
//! than asynchronously — the trait's "fires once when the session finishes" contract
//! holds either way.

use std::cell::Cell;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

use explore_core::dnd::{DropEffect, DropEffects};
use explore_platform::{DragEndCallback, DragOutcome, HasWindowHandle, PlatformError, Result};
use raw_window_handle::RawWindowHandle;
use windows::Win32::Foundation::{HGLOBAL, POINT};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, DVASPECT_CONTENT, FORMATETC, IAdviseSink,
    IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumFORMATETC_Impl, IEnumSTATDATA, STGMEDIUM,
    STGMEDIUM_0,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{
    CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE,
    DoDragDrop, IDropSource, IDropSource_Impl,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::DROPFILES;
use windows::core::{BOOL, Error, HRESULT, Ref, Result as WinResult, implement};

/// Not part of the Win32 metadata (they're documented `oleidl.h` success codes, not API
/// calls), so declared by hand. Values from the Windows SDK headers.
const DRAGDROP_S_DROP: HRESULT = HRESULT(0x0004_0100u32 as i32);
const DRAGDROP_S_CANCEL: HRESULT = HRESULT(0x0004_0101u32 as i32);
const DRAGDROP_S_USEDEFAULTCURSORS: HRESULT = HRESULT(0x0004_0102u32 as i32);
const MK_LBUTTON: u32 = 0x0001;

fn outcome_of(effect: DROPEFFECT) -> DragOutcome {
    match effect {
        DROPEFFECT_MOVE => DragOutcome::Dropped(DropEffect::Move),
        DROPEFFECT_COPY => DragOutcome::Dropped(DropEffect::Copy),
        DROPEFFECT_LINK => DragOutcome::Dropped(DropEffect::Link),
        _ => DragOutcome::Cancelled,
    }
}

fn effects_of(allowed: DropEffects) -> DROPEFFECT {
    let mut effect = DROPEFFECT_NONE;
    if allowed.contains(DropEffects::COPY) {
        effect |= DROPEFFECT_COPY;
    }
    if allowed.contains(DropEffects::MOVE) {
        effect |= DROPEFFECT_MOVE;
    }
    if allowed.contains(DropEffects::LINK) {
        effect |= DROPEFFECT_LINK;
    }
    effect
}

/// A `CF_HDROP`-shaped `HGLOBAL`: a `DROPFILES` header followed by the paths as
/// back-to-back null-terminated UTF-16 strings, ending in an extra null.
fn dropfiles_hglobal(paths: &[PathBuf]) -> WinResult<HGLOBAL> {
    let mut wide: Vec<u16> = Vec::new();
    for path in paths {
        wide.extend(path.as_os_str().encode_wide());
        wide.push(0);
    }
    wide.push(0);

    let header_size = size_of::<DROPFILES>();
    let total = header_size + wide.len() * size_of::<u16>();
    let hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE, total)? };
    let ptr = unsafe { GlobalLock(hglobal) };
    if ptr.is_null() {
        return Err(Error::from_thread());
    }
    unsafe {
        (ptr as *mut DROPFILES).write(DROPFILES {
            pFiles: header_size as u32,
            pt: POINT::default(),
            fNC: BOOL(0),
            fWide: BOOL(1),
        });
        let data = ptr.byte_add(header_size).cast::<u16>();
        std::ptr::copy_nonoverlapping(wide.as_ptr(), data, wide.len());
        let _ = GlobalUnlock(hglobal);
    }
    Ok(hglobal)
}

/// The one and only drop source: doesn't care about feedback beyond ending the drag
/// when the button comes up (or Escape is pressed), and always uses the OS's own cursor.
#[implement(IDropSource)]
struct DropSource;

impl IDropSource_Impl for DropSource_Impl {
    fn QueryContinueDrag(&self, escape_pressed: BOOL, key_state: MODIFIERKEYS_FLAGS) -> HRESULT {
        if escape_pressed.as_bool() {
            DRAGDROP_S_CANCEL
        } else if key_state.0 & MK_LBUTTON == 0 {
            DRAGDROP_S_DROP
        } else {
            HRESULT(0)
        }
    }

    fn GiveFeedback(&self, _effect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// A minimal `IDataObject`: it only ever offers one thing, `CF_HDROP` as a global-memory
/// medium, which is all Explorer (or any other drop target) needs to accept a file drop.
#[implement(IDataObject)]
struct FileDataObject {
    paths: Vec<PathBuf>,
}

fn is_hdrop(format: &FORMATETC) -> bool {
    format.cfFormat == CF_HDROP.0 && format.dwAspect == DVASPECT_CONTENT.0 && format.tymed & 1 != 0
}

fn hdrop_format() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: 1, // TYMED_HGLOBAL
    }
}

/// `IEnumFORMATETC` over the one format we ever offer. Real Explorer's own drop target
/// calls this to discover what's available rather than just probing `QueryGetData` —
/// without it, a drag that works fine into another Explore window (whose drop handling,
/// via winit, doesn't bother enumerating first) silently fails to drop onto Explorer.
#[implement(IEnumFORMATETC)]
struct FormatEnumerator {
    /// 0 = the one format hasn't been yielded yet; 1 = it has.
    position: Cell<u32>,
}

impl FormatEnumerator {
    fn new() -> Self {
        Self {
            position: Cell::new(0),
        }
    }
}

impl IEnumFORMATETC_Impl for FormatEnumerator_Impl {
    fn Next(&self, celt: u32, rgelt: *mut FORMATETC, pceltfetched: *mut u32) -> HRESULT {
        let remaining = 1 - self.position.get().min(1);
        let fetched = remaining.min(celt);
        if fetched > 0 {
            // SAFETY: the caller provides a buffer for at least `celt` entries.
            unsafe { rgelt.write(hdrop_format()) };
            self.position.set(1);
        }
        if !pceltfetched.is_null() {
            // SAFETY: as above, a valid pointer when non-null (COM allows a null one
            // only when `celt == 1`).
            unsafe { pceltfetched.write(fetched) };
        }
        if fetched == celt {
            HRESULT(0)
        } else {
            HRESULT(1)
        } // S_OK / S_FALSE
    }

    fn Skip(&self, celt: u32) -> WinResult<()> {
        self.position.set((self.position.get() + celt).min(1));
        Ok(())
    }

    fn Reset(&self) -> WinResult<()> {
        self.position.set(0);
        Ok(())
    }

    fn Clone(&self) -> WinResult<IEnumFORMATETC> {
        Ok(FormatEnumerator {
            position: Cell::new(self.position.get()),
        }
        .into())
    }
}

impl IDataObject_Impl for FileDataObject_Impl {
    fn GetData(&self, format: *const FORMATETC) -> WinResult<STGMEDIUM> {
        // SAFETY: the caller (the drop target, via `DoDragDrop`) provides a valid pointer
        // for the duration of this call.
        if !is_hdrop(unsafe { &*format }) {
            return Err(Error::from(windows::Win32::Foundation::DV_E_FORMATETC));
        }
        let hglobal = dropfiles_hglobal(&self.paths)?;
        Ok(STGMEDIUM {
            tymed: 1, // TYMED_HGLOBAL
            u: STGMEDIUM_0 { hGlobal: hglobal },
            pUnkForRelease: std::mem::ManuallyDrop::new(None),
        })
    }

    fn GetDataHere(&self, _format: *const FORMATETC, _medium: *mut STGMEDIUM) -> WinResult<()> {
        Err(Error::from(windows::Win32::Foundation::E_NOTIMPL))
    }

    fn QueryGetData(&self, format: *const FORMATETC) -> HRESULT {
        // SAFETY: as above.
        if is_hdrop(unsafe { &*format }) {
            HRESULT(0)
        } else {
            windows::Win32::Foundation::DV_E_FORMATETC
        }
    }

    fn GetCanonicalFormatEtc(
        &self,
        _format_in: *const FORMATETC,
        _format_out: *mut FORMATETC,
    ) -> HRESULT {
        windows::Win32::Foundation::E_NOTIMPL
    }

    fn SetData(
        &self,
        _format: *const FORMATETC,
        _medium: *const STGMEDIUM,
        _release: BOOL,
    ) -> WinResult<()> {
        Err(Error::from(windows::Win32::Foundation::E_NOTIMPL))
    }

    fn EnumFormatEtc(&self, direction: u32) -> WinResult<IEnumFORMATETC> {
        const DATADIR_GET: u32 = 1; // from objidl.h; stable across every Windows SDK
        if direction == DATADIR_GET {
            Ok(FormatEnumerator::new().into())
        } else {
            Err(Error::from(windows::Win32::Foundation::E_NOTIMPL))
        }
    }

    fn DAdvise(
        &self,
        _format: *const FORMATETC,
        _flags: u32,
        _sink: Ref<IAdviseSink>,
    ) -> WinResult<u32> {
        Err(Error::from(
            windows::Win32::Foundation::OLE_E_ADVISENOTSUPPORTED,
        ))
    }

    fn DUnadvise(&self, _connection: u32) -> WinResult<()> {
        Err(Error::from(
            windows::Win32::Foundation::OLE_E_ADVISENOTSUPPORTED,
        ))
    }

    fn EnumDAdvise(&self) -> WinResult<IEnumSTATDATA> {
        Err(Error::from(
            windows::Win32::Foundation::OLE_E_ADVISENOTSUPPORTED,
        ))
    }
}

pub(crate) fn start_drag_out(
    window: &dyn HasWindowHandle,
    paths: &[PathBuf],
    allowed: DropEffects,
    on_end: DragEndCallback,
) -> Result<()> {
    if paths.is_empty() {
        return Err(PlatformError::Drag("nothing to drag".into()));
    }
    if !matches!(
        window.window_handle().map(|h| h.as_raw()),
        Ok(RawWindowHandle::Win32(_))
    ) {
        return Err(PlatformError::UnsupportedWindow);
    }

    // Ignoring the result: a thread that's already COM-initialized (apartment or not)
    // returns S_FALSE/RPC_E_CHANGED_MODE here, neither of which is fatal.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }

    let data_object: IDataObject = FileDataObject {
        paths: paths.to_vec(),
    }
    .into();
    let drop_source: IDropSource = DropSource.into();
    let mut result_effect = DROPEFFECT_NONE;

    // Blocks until the drag ends; see the module doc for why `on_end` is called after,
    // not from a callback.
    let hr = unsafe {
        DoDragDrop(
            &data_object,
            &drop_source,
            effects_of(allowed),
            &mut result_effect,
        )
    };
    on_end(if hr == DRAGDROP_S_DROP {
        outcome_of(result_effect)
    } else {
        DragOutcome::Cancelled
    });
    Ok(())
}
