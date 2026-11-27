//! Windows OLE drag, in and out, with Explorer's modifier keys.
//!
//! Drag-out calls `DoDragDrop` and offers copy, move, and link together.
//! Explorer then picks from the keys. Drag-in replaces the drop target winit
//! already registered, reads `CF_HDROP`, and keeps the key bits. The operation
//! is chosen later, with the destination's volume. The cursor during the drag
//! assumes the same volume, because the folder is not known until the drop
//! lands in the window.

use crate::file_clipboard::{decode_hdrop, encode_hdrop};
use crate::file_drag::{self, Effect, Mods};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::core::Interface;
use windows::Win32::Foundation::{
    BOOL, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC,
    E_NOINTERFACE, E_NOTIMPL, E_POINTER, HWND, OLE_E_ADVISENOTSUPPORTED, POINTL, S_OK,
};
use windows::Win32::System::Com::{
    CoInitializeEx, IDataObject, IDataObject_Vtbl, COINIT_APARTMENTTHREADED, FORMATETC, STGMEDIUM,
    STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::System::Ole::{
    DoDragDrop, IDropSource, IDropSource_Vtbl, IDropTarget, IDropTarget_Vtbl, RegisterDragDrop,
    ReleaseStgMedium, RevokeDragDrop, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK,
    DROPEFFECT_MOVE, DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;

struct Incoming {
    paths: Vec<PathBuf>,
    mods: Mods,
}

fn queue() -> &'static Mutex<Vec<Incoming>> {
    static QUEUE: OnceLock<Mutex<Vec<Incoming>>> = OnceLock::new();
    QUEUE.get_or_init(|| Mutex::new(Vec::new()))
}

/// Files an OLE drop delivered, with the keys that were down.
pub fn take_incoming() -> Option<(Vec<PathBuf>, Mods)> {
    let mut queue = queue().lock().unwrap_or_else(|err| err.into_inner());
    queue.pop().map(|row| (row.paths, row.mods))
}

/// Register this process as the window's drop target. A second call does nothing.
pub fn install_from_frame(frame: &eframe::Frame) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = frame.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(window) = handle.as_raw() else {
        return;
    };
    install(window.hwnd.get() as isize);
}

fn install(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    static INSTALLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if INSTALLED.load(Ordering::Relaxed) {
        return;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let window = HWND(hwnd as *mut core::ffi::c_void);
        let target = drop_target();
        if RegisterDragDrop(window, &target).is_ok() {
            INSTALLED.store(true, Ordering::Relaxed);
            return;
        }
        let _ = RevokeDragDrop(window);
        let target = drop_target();
        if RegisterDragDrop(window, &target).is_ok() {
            INSTALLED.store(true, Ordering::Relaxed);
        }
    }
}

/// Offer `paths` to Explorer. Copy, move, and link are all allowed.
pub fn start(paths: &[PathBuf]) {
    if paths.is_empty() {
        return;
    }
    static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let data = file_data(encode_hdrop(paths));
        let source = drop_source();
        let allowed = DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0 | DROPEFFECT_LINK.0);
        let mut chosen = DROPEFFECT_NONE;
        let _ = DoDragDrop(&data, &source, allowed, &mut chosen);
    }
    BUSY.store(false, Ordering::SeqCst);
}

#[repr(C)]
struct FileData {
    vtbl: *const IDataObject_Vtbl,
    refs: AtomicU32,
    hdrop: Vec<u8>,
}

fn file_data(hdrop: Vec<u8>) -> IDataObject {
    let boxed = Box::new(FileData {
        vtbl: &DATA_VTBL,
        refs: AtomicU32::new(1),
        hdrop,
    });
    unsafe { IDataObject::from_raw(Box::into_raw(boxed) as *mut core::ffi::c_void) }
}

static DATA_VTBL: IDataObject_Vtbl = IDataObject_Vtbl {
    base__: windows::core::IUnknown_Vtbl {
        QueryInterface: data_query,
        AddRef: data_add,
        Release: data_release,
    },
    GetData: data_get,
    GetDataHere: data_here,
    QueryGetData: data_query_get,
    GetCanonicalFormatEtc: data_canonical,
    SetData: data_set,
    EnumFormatEtc: data_enum,
    DAdvise: data_advise,
    DUnadvise: data_unadvise,
    EnumDAdvise: data_enum_advise,
};

unsafe extern "system" fn data_query(
    this: *mut core::ffi::c_void,
    iid: *const windows::core::GUID,
    out: *mut *mut core::ffi::c_void,
) -> windows::core::HRESULT {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    let iid = unsafe { *iid };
    if iid == <IDataObject as Interface>::IID || iid == <windows::core::IUnknown as Interface>::IID
    {
        data_add(this);
        unsafe {
            *out = this;
        }
        S_OK
    } else {
        unsafe {
            *out = std::ptr::null_mut();
        }
        E_NOINTERFACE
    }
}

unsafe extern "system" fn data_add(this: *mut core::ffi::c_void) -> u32 {
    unsafe { &*(this as *const FileData) }
        .refs
        .fetch_add(1, Ordering::Relaxed)
        + 1
}

unsafe extern "system" fn data_release(this: *mut core::ffi::c_void) -> u32 {
    let left = unsafe { &*(this as *const FileData) }
        .refs
        .fetch_sub(1, Ordering::Release)
        - 1;
    if left == 0 {
        std::sync::atomic::fence(Ordering::Acquire);
        let _ = unsafe { Box::from_raw(this as *mut FileData) };
    }
    left
}

unsafe extern "system" fn data_get(
    this: *mut core::ffi::c_void,
    format: *const FORMATETC,
    medium: *mut STGMEDIUM,
) -> windows::core::HRESULT {
    if medium.is_null() || !hdrop_format(format) {
        return DV_E_FORMATETC;
    }
    let bytes = &unsafe { &*(this as *const FileData) }.hdrop;
    let Ok(handle) = (unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) }) else {
        return E_NOTIMPL;
    };
    unsafe {
        let ptr = GlobalLock(handle);
        if ptr.is_null() {
            return E_NOTIMPL;
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
        let _ = GlobalUnlock(handle);
        medium.write(STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: handle },
            pUnkForRelease: core::mem::ManuallyDrop::new(None),
        });
    }
    S_OK
}

unsafe extern "system" fn data_here(
    _: *mut core::ffi::c_void,
    _: *const FORMATETC,
    _: *mut STGMEDIUM,
) -> windows::core::HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn data_query_get(
    _: *mut core::ffi::c_void,
    format: *const FORMATETC,
) -> windows::core::HRESULT {
    if hdrop_format(format) {
        S_OK
    } else {
        DV_E_FORMATETC
    }
}

unsafe extern "system" fn data_canonical(
    _: *mut core::ffi::c_void,
    _: *const FORMATETC,
    _: *mut FORMATETC,
) -> windows::core::HRESULT {
    DV_E_FORMATETC
}

unsafe extern "system" fn data_set(
    _: *mut core::ffi::c_void,
    _: *const FORMATETC,
    _: *const STGMEDIUM,
    _: BOOL,
) -> windows::core::HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn data_enum(
    _: *mut core::ffi::c_void,
    _: u32,
    out: *mut *mut core::ffi::c_void,
) -> windows::core::HRESULT {
    if !out.is_null() {
        unsafe {
            *out = std::ptr::null_mut();
        }
    }
    E_NOTIMPL
}

unsafe extern "system" fn data_advise(
    _: *mut core::ffi::c_void,
    _: *const FORMATETC,
    _: u32,
    _: *mut core::ffi::c_void,
    connection: *mut u32,
) -> windows::core::HRESULT {
    if !connection.is_null() {
        unsafe {
            *connection = 0;
        }
    }
    OLE_E_ADVISENOTSUPPORTED
}

unsafe extern "system" fn data_unadvise(
    _: *mut core::ffi::c_void,
    _: u32,
) -> windows::core::HRESULT {
    OLE_E_ADVISENOTSUPPORTED
}

unsafe extern "system" fn data_enum_advise(
    _: *mut core::ffi::c_void,
    out: *mut *mut core::ffi::c_void,
) -> windows::core::HRESULT {
    if !out.is_null() {
        unsafe {
            *out = std::ptr::null_mut();
        }
    }
    OLE_E_ADVISENOTSUPPORTED
}

fn hdrop_format(format: *const FORMATETC) -> bool {
    if format.is_null() {
        return false;
    }
    let format = unsafe { &*format };
    format.cfFormat == 15 && format.tymed & (TYMED_HGLOBAL.0 as u32) != 0
}

#[repr(C)]
struct DropSource {
    vtbl: *const IDropSource_Vtbl,
    refs: AtomicU32,
}

fn drop_source() -> IDropSource {
    let boxed = Box::new(DropSource {
        vtbl: &SOURCE_VTBL,
        refs: AtomicU32::new(1),
    });
    unsafe { IDropSource::from_raw(Box::into_raw(boxed) as *mut core::ffi::c_void) }
}

static SOURCE_VTBL: IDropSource_Vtbl = IDropSource_Vtbl {
    base__: windows::core::IUnknown_Vtbl {
        QueryInterface: source_query,
        AddRef: source_add,
        Release: source_release,
    },
    QueryContinueDrag: source_continue,
    GiveFeedback: source_feedback,
};

unsafe extern "system" fn source_query(
    this: *mut core::ffi::c_void,
    iid: *const windows::core::GUID,
    out: *mut *mut core::ffi::c_void,
) -> windows::core::HRESULT {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    let iid = unsafe { *iid };
    if iid == <IDropSource as Interface>::IID || iid == <windows::core::IUnknown as Interface>::IID
    {
        source_add(this);
        unsafe {
            *out = this;
        }
        S_OK
    } else {
        unsafe {
            *out = std::ptr::null_mut();
        }
        E_NOINTERFACE
    }
}

unsafe extern "system" fn source_add(this: *mut core::ffi::c_void) -> u32 {
    unsafe { &*(this as *const DropSource) }
        .refs
        .fetch_add(1, Ordering::Relaxed)
        + 1
}

unsafe extern "system" fn source_release(this: *mut core::ffi::c_void) -> u32 {
    let left = unsafe { &*(this as *const DropSource) }
        .refs
        .fetch_sub(1, Ordering::Release)
        - 1;
    if left == 0 {
        std::sync::atomic::fence(Ordering::Acquire);
        let _ = unsafe { Box::from_raw(this as *mut DropSource) };
    }
    left
}

unsafe extern "system" fn source_continue(
    _: *mut core::ffi::c_void,
    escape: BOOL,
    keys: MODIFIERKEYS_FLAGS,
) -> windows::core::HRESULT {
    if escape.0 != 0 {
        return DRAGDROP_S_CANCEL;
    }
    if keys.0 & 1 == 0 {
        return DRAGDROP_S_DROP;
    }
    S_OK
}

unsafe extern "system" fn source_feedback(
    _: *mut core::ffi::c_void,
    _: DROPEFFECT,
) -> windows::core::HRESULT {
    DRAGDROP_S_USEDEFAULTCURSORS
}

#[repr(C)]
struct DropTarget {
    vtbl: *const IDropTarget_Vtbl,
    refs: AtomicU32,
}

fn drop_target() -> IDropTarget {
    let boxed = Box::new(DropTarget {
        vtbl: &TARGET_VTBL,
        refs: AtomicU32::new(1),
    });
    unsafe { IDropTarget::from_raw(Box::into_raw(boxed) as *mut core::ffi::c_void) }
}

static TARGET_VTBL: IDropTarget_Vtbl = IDropTarget_Vtbl {
    base__: windows::core::IUnknown_Vtbl {
        QueryInterface: target_query,
        AddRef: target_add,
        Release: target_release,
    },
    DragEnter: target_enter,
    DragOver: target_over,
    DragLeave: target_leave,
    Drop: target_drop,
};

unsafe extern "system" fn target_query(
    this: *mut core::ffi::c_void,
    iid: *const windows::core::GUID,
    out: *mut *mut core::ffi::c_void,
) -> windows::core::HRESULT {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    let iid = unsafe { *iid };
    if iid == <IDropTarget as Interface>::IID || iid == <windows::core::IUnknown as Interface>::IID
    {
        target_add(this);
        unsafe {
            *out = this;
        }
        S_OK
    } else {
        unsafe {
            *out = std::ptr::null_mut();
        }
        E_NOINTERFACE
    }
}

unsafe extern "system" fn target_add(this: *mut core::ffi::c_void) -> u32 {
    unsafe { &*(this as *const DropTarget) }
        .refs
        .fetch_add(1, Ordering::Relaxed)
        + 1
}

unsafe extern "system" fn target_release(this: *mut core::ffi::c_void) -> u32 {
    let left = unsafe { &*(this as *const DropTarget) }
        .refs
        .fetch_sub(1, Ordering::Release)
        - 1;
    if left == 0 {
        std::sync::atomic::fence(Ordering::Acquire);
        let _ = unsafe { Box::from_raw(this as *mut DropTarget) };
    }
    left
}

unsafe extern "system" fn target_enter(
    _: *mut core::ffi::c_void,
    _: *mut core::ffi::c_void,
    keys: MODIFIERKEYS_FLAGS,
    _: POINTL,
    effect: *mut DROPEFFECT,
) -> windows::core::HRESULT {
    write_effect(effect, keys);
    S_OK
}

unsafe extern "system" fn target_over(
    _: *mut core::ffi::c_void,
    keys: MODIFIERKEYS_FLAGS,
    _: POINTL,
    effect: *mut DROPEFFECT,
) -> windows::core::HRESULT {
    write_effect(effect, keys);
    S_OK
}

unsafe extern "system" fn target_leave(_: *mut core::ffi::c_void) -> windows::core::HRESULT {
    S_OK
}

unsafe extern "system" fn target_drop(
    _: *mut core::ffi::c_void,
    data: *mut core::ffi::c_void,
    keys: MODIFIERKEYS_FLAGS,
    _: POINTL,
    effect: *mut DROPEFFECT,
) -> windows::core::HRESULT {
    write_effect(effect, keys);
    if data.is_null() {
        return S_OK;
    }
    let data = unsafe { IDataObject::from_raw(data) };
    let paths = paths_of(&data);
    // `from_raw` took a reference the caller still owns.
    std::mem::forget(data);
    if paths.is_empty() {
        return S_OK;
    }
    let mods = Mods {
        ctrl: keys.0 & 0x0008 != 0,
        shift: keys.0 & 0x0004 != 0,
        alt: keys.0 & 0x0020 != 0,
    };
    if let Ok(mut queue) = queue().lock() {
        queue.push(Incoming { paths, mods });
    }
    S_OK
}

fn write_effect(slot: *mut DROPEFFECT, keys: MODIFIERKEYS_FLAGS) {
    if slot.is_null() {
        return;
    }
    let effect = match file_drag::effect_from_ole_keys(keys.0, true) {
        Effect::Copy => DROPEFFECT_COPY,
        Effect::Move => DROPEFFECT_MOVE,
        Effect::Link => DROPEFFECT_LINK,
    };
    unsafe {
        *slot = effect;
    }
}

fn paths_of(data: &IDataObject) -> Vec<PathBuf> {
    let format = FORMATETC {
        cfFormat: 15,
        ptd: std::ptr::null_mut(),
        dwAspect: 1,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    let mut medium = match unsafe { data.GetData(&format) } {
        Ok(medium) => medium,
        Err(_) => return Vec::new(),
    };
    let bytes = unsafe {
        let global = std::ptr::read(&medium.u.hGlobal);
        let size = GlobalSize(global);
        let ptr = GlobalLock(global);
        if ptr.is_null() || size == 0 {
            ReleaseStgMedium(&mut medium);
            return Vec::new();
        }
        let slice = std::slice::from_raw_parts(ptr as *const u8, size);
        let owned = slice.to_vec();
        let _ = GlobalUnlock(global);
        owned
    };
    unsafe {
        ReleaseStgMedium(&mut medium);
    }
    decode_hdrop(&bytes).unwrap_or_default()
}
