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
use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::core::Interface;
use windows::Win32::Foundation::GlobalFree;
use windows::Win32::Foundation::{
    BOOL, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, DV_E_FORMATETC,
    E_NOINTERFACE, E_NOTIMPL, E_POINTER, E_UNEXPECTED, HWND, OLE_E_ADVISENOTSUPPORTED, POINTL,
    S_FALSE, S_OK,
};
use windows::Win32::System::Com::{
    CoInitializeEx, IDataObject, IDataObject_Vtbl, IEnumFORMATETC, IEnumFORMATETC_Vtbl,
    COINIT_APARTMENTTHREADED, DVASPECT_CONTENT, FORMATETC, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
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

/// The newest drop that landed on `hwnd`. `None` takes any drop.
pub fn take_incoming_for(hwnd: Option<isize>) -> Option<crate::file_drag::QueuedDrop> {
    crate::file_drag::take_queued_drop_for(hwnd)
}

/// The HWND registered for `window_id`, when OLE has found it.
pub fn hwnd_for(window_id: usize) -> Option<isize> {
    window_hwnds()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .get(&window_id)
        .copied()
}

fn window_hwnds() -> &'static Mutex<std::collections::BTreeMap<usize, isize>> {
    static MAP: OnceLock<Mutex<std::collections::BTreeMap<usize, isize>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(std::collections::BTreeMap::new()))
}

fn remember_window_hwnd(window_id: usize, hwnd: isize) {
    window_hwnds()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(window_id, hwnd);
}

fn installed_hwnd() -> &'static std::sync::atomic::AtomicIsize {
    static HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
    &HWND
}

fn log_ole(call: &str, place: &str, hr: u32, hwnd: isize) {
    if !crate::diag::enabled() {
        return;
    }
    let call = call.to_string();
    let place = place.to_string();
    crate::diag::record(move || format!("ole call={call} place={place} hr=0x{hr:08X} hwnd={hwnd}"));
}

fn log_ole_result(call: &str, place: &str, result: &windows::core::Result<()>, hwnd: isize) {
    let hr = match result {
        Ok(()) => 0,
        Err(err) => err.code().0 as u32,
    };
    log_ole(call, place, hr, hwnd);
}

/// Register this process as the root window's drop target. A second call does nothing.
///
/// A secondary window keeps the target winit already registered. Drops there
/// arrive as `dropped_files` and are copies. The first `RegisterDragDrop` on
/// the root often returns `0x80040101` because winit registered first; that
/// target is revoked and ours is registered in its place.
/// Register every open window, and revoke a window that has closed.
pub fn sync(frame: &eframe::Frame, windows: &[(usize, &str)]) {
    install_from_frame(frame);
    if let Some((id, _)) = windows.first() {
        let hwnd = installed_hwnd().load(Ordering::Relaxed);
        if hwnd != 0 {
            remember_window_hwnd(*id, hwnd);
        }
    }
    for (id, title) in windows.iter().skip(1) {
        if let Some(hwnd) = hwnd_titled(title) {
            remember_window_hwnd(*id, hwnd);
        }
    }
    let live_ids: Vec<usize> = windows.iter().map(|(id, _)| *id).collect();
    window_hwnds()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .retain(|id, _| live_ids.contains(id));
    let live = child_hwnds(windows);
    let stale: Vec<isize> = {
        let installed = installed_windows()
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        installed
            .iter()
            .copied()
            .filter(|hwnd| {
                *hwnd != installed_hwnd().load(Ordering::Relaxed) && !live.contains(hwnd)
            })
            .collect()
    };
    for hwnd in stale {
        unsafe {
            let _ = RevokeDragDrop(HWND(hwnd as *mut core::ffi::c_void));
        }
        installed_windows()
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .remove(&hwnd);
    }
    for hwnd in live {
        install(hwnd);
    }
}

fn child_hwnds(windows: &[(usize, &str)]) -> Vec<isize> {
    let mut found = Vec::new();
    for (_, title) in windows.iter().skip(1) {
        if title.is_empty() {
            continue;
        }
        if let Some(hwnd) = hwnd_titled(title) {
            found.push(hwnd);
        }
    }
    found
}

fn hwnd_titled(title: &str) -> Option<isize> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowThreadProcessId};
    let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let hwnd = unsafe { FindWindowW(std::ptr::null(), wide.as_ptr()) };
    if hwnd.is_null() {
        return None;
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut pid);
    }
    if pid != std::process::id() {
        return None;
    }
    Some(hwnd as isize)
}

pub fn install_from_frame(frame: &eframe::Frame) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = frame.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(window) = handle.as_raw() else {
        return;
    };
    install(window.hwnd.get());
}

fn installed_windows() -> &'static Mutex<BTreeSet<isize>> {
    static INSTALLED: OnceLock<Mutex<BTreeSet<isize>>> = OnceLock::new();
    INSTALLED.get_or_init(|| Mutex::new(BTreeSet::new()))
}

fn install(hwnd: isize) {
    {
        let installed = installed_windows()
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if !file_drag::drop_target_pending(hwnd, &installed) {
            return;
        }
    }
    unsafe {
        let code = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        log_ole("CoInitializeEx", "install", code.0 as u32, hwnd);
        if !file_drag::com_init_ready(code.0 as u32) {
            return;
        }
        let window = HWND(hwnd as *mut core::ffi::c_void);
        let target = drop_target(hwnd);
        let first = RegisterDragDrop(window, &target);
        log_ole_result("RegisterDragDrop", "install", &first, hwnd);
        let ready = match &first {
            Ok(()) => true,
            Err(err) => {
                let hr = err.code().0 as u32;
                if hr == 0x8004_0101 && crate::diag::enabled() {
                    crate::diag::record(move || {
                        format!("ole install hwnd={hwnd} hr=0x{hr:08X} note=replacing-winit-target")
                    });
                }
                let _ = RevokeDragDrop(window);
                let target = drop_target(hwnd);
                let second = RegisterDragDrop(window, &target);
                log_ole_result("RegisterDragDrop", "install-retry", &second, hwnd);
                second.is_ok()
            }
        };
        if ready {
            installed_hwnd().store(hwnd, Ordering::Relaxed);
            let mut installed = installed_windows()
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            file_drag::remember_drop_hwnd(hwnd, &mut installed);
        }
    }
}

/// Offer `paths` to Explorer. Copy, move, and link are all allowed, and
/// Explorer picks from the keys. `true` when `DoDragDrop` returned.
pub fn start(paths: &[PathBuf]) -> bool {
    if paths.is_empty() {
        return false;
    }
    static BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if BUSY.swap(true, Ordering::SeqCst) {
        return false;
    }
    struct BusyGuard;
    impl Drop for BusyGuard {
        fn drop(&mut self) {
            BUSY.store(false, Ordering::SeqCst);
        }
    }
    let _busy = BusyGuard;
    unsafe {
        let code = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        log_ole("CoInitializeEx", "drag-out", code.0 as u32, 0);
        if !file_drag::com_init_ready(code.0 as u32) {
            return false;
        }
        let data = file_data(encode_hdrop(paths));
        let source = drop_source();
        let allowed = DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0 | DROPEFFECT_LINK.0);
        let mut chosen = DROPEFFECT_NONE;
        let dragged = DoDragDrop(&data, &source, allowed, &mut chosen);
        if crate::diag::enabled() {
            let effect = file_drag::ole_effect_text(chosen.0);
            let hr = dragged.0 as u32;
            crate::diag::record(move || format!("DoDragDrop end hr=0x{hr:08X} effect={effect}"));
        }
        log_ole(
            "DoDragDrop",
            &format!("drag-out effect={}", chosen.0),
            dragged.0 as u32,
            0,
        );
    }
    true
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
    match crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        if iid.is_null() || out.is_null() {
            return E_POINTER;
        }
        let iid = unsafe { *iid };
        if iid == <IDataObject as Interface>::IID
            || iid == <windows::core::IUnknown as Interface>::IID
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
    })) {
        Ok(value) => value,
        Err(()) => E_UNEXPECTED,
    }
}

unsafe extern "system" fn data_add(this: *mut core::ffi::c_void) -> u32 {
    crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        unsafe { &*(this as *const FileData) }
            .refs
            .fetch_add(1, Ordering::Relaxed)
            + 1
    }))
    .unwrap_or(1)
}

unsafe extern "system" fn data_release(this: *mut core::ffi::c_void) -> u32 {
    crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        let left = unsafe { &*(this as *const FileData) }
            .refs
            .fetch_sub(1, Ordering::Release)
            - 1;
        if left == 0 {
            std::sync::atomic::fence(Ordering::Acquire);
            let _ = unsafe { Box::from_raw(this as *mut FileData) };
        }
        left
    }))
    .unwrap_or(1)
}

unsafe extern "system" fn data_get(
    this: *mut core::ffi::c_void,
    format: *const FORMATETC,
    medium: *mut STGMEDIUM,
) -> windows::core::HRESULT {
    match crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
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
                let _ = GlobalFree(handle);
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
    })) {
        Ok(value) => value,
        Err(()) => E_UNEXPECTED,
    }
}

unsafe extern "system" fn data_here(
    _: *mut core::ffi::c_void,
    _: *const FORMATETC,
    _: *mut STGMEDIUM,
) -> windows::core::HRESULT {
    match crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| E_NOTIMPL)) {
        Ok(value) => value,
        Err(()) => E_UNEXPECTED,
    }
}

unsafe extern "system" fn data_query_get(
    _: *mut core::ffi::c_void,
    format: *const FORMATETC,
) -> windows::core::HRESULT {
    match crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        if hdrop_format(format) {
            S_OK
        } else {
            DV_E_FORMATETC
        }
    })) {
        Ok(value) => value,
        Err(()) => E_UNEXPECTED,
    }
}

unsafe extern "system" fn data_canonical(
    _: *mut core::ffi::c_void,
    _: *const FORMATETC,
    _: *mut FORMATETC,
) -> windows::core::HRESULT {
    match crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| DV_E_FORMATETC)) {
        Ok(value) => value,
        Err(()) => E_UNEXPECTED,
    }
}

unsafe extern "system" fn data_set(
    _: *mut core::ffi::c_void,
    _: *const FORMATETC,
    _: *const STGMEDIUM,
    _: BOOL,
) -> windows::core::HRESULT {
    match crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| E_NOTIMPL)) {
        Ok(value) => value,
        Err(()) => E_UNEXPECTED,
    }
}

unsafe extern "system" fn data_enum(
    _: *mut core::ffi::c_void,
    direction: u32,
    out: *mut *mut core::ffi::c_void,
) -> windows::core::HRESULT {
    match crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        if out.is_null() {
            return E_POINTER;
        }
        if crate::file_clipboard::enumerate_drag_formats(direction).is_none() {
            unsafe {
                *out = std::ptr::null_mut();
            }
            return E_NOTIMPL;
        }
        let enumerator = format_enum();
        unsafe {
            *out = enumerator.as_raw();
        }
        std::mem::forget(enumerator);
        S_OK
    })) {
        Ok(value) => value,
        Err(()) => E_UNEXPECTED,
    }
}

unsafe extern "system" fn data_advise(
    _: *mut core::ffi::c_void,
    _: *const FORMATETC,
    _: u32,
    _: *mut core::ffi::c_void,
    connection: *mut u32,
) -> windows::core::HRESULT {
    match crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        if !connection.is_null() {
            unsafe {
                *connection = 0;
            }
        }
        OLE_E_ADVISENOTSUPPORTED
    })) {
        Ok(value) => value,
        Err(()) => E_UNEXPECTED,
    }
}

unsafe extern "system" fn data_unadvise(
    _: *mut core::ffi::c_void,
    _: u32,
) -> windows::core::HRESULT {
    match crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| OLE_E_ADVISENOTSUPPORTED)) {
        Ok(value) => value,
        Err(()) => E_UNEXPECTED,
    }
}

unsafe extern "system" fn data_enum_advise(
    _: *mut core::ffi::c_void,
    out: *mut *mut core::ffi::c_void,
) -> windows::core::HRESULT {
    match crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        if !out.is_null() {
            unsafe {
                *out = std::ptr::null_mut();
            }
        }
        OLE_E_ADVISENOTSUPPORTED
    })) {
        Ok(value) => value,
        Err(()) => E_UNEXPECTED,
    }
}

#[repr(C)]
struct FormatEnum {
    vtbl: *const IEnumFORMATETC_Vtbl,
    refs: AtomicU32,
    index: AtomicU32,
    formats: Vec<FORMATETC>,
}

fn format_enum() -> IEnumFORMATETC {
    // CF_HDROP only. Advertising Preferred DropEffect without serving it makes
    // Explorer ask for a format we refuse, and serving a value would replace
    // Explorer's own rule (same drive, no key, moves). The keys still travel
    // with the drop.
    let row = |cf: u16| FORMATETC {
        cfFormat: cf,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    let formats = vec![row(crate::file_clipboard::CF_HDROP as u16)];
    let boxed = Box::new(FormatEnum {
        vtbl: &ENUM_VTBL,
        refs: AtomicU32::new(1),
        index: AtomicU32::new(0),
        formats,
    });
    unsafe { IEnumFORMATETC::from_raw(Box::into_raw(boxed) as *mut core::ffi::c_void) }
}

static ENUM_VTBL: IEnumFORMATETC_Vtbl = IEnumFORMATETC_Vtbl {
    base__: windows::core::IUnknown_Vtbl {
        QueryInterface: enum_query,
        AddRef: enum_add,
        Release: enum_release,
    },
    Next: enum_next,
    Skip: enum_skip,
    Reset: enum_reset,
    Clone: enum_clone,
};

unsafe extern "system" fn enum_query(
    this: *mut core::ffi::c_void,
    iid: *const windows::core::GUID,
    out: *mut *mut core::ffi::c_void,
) -> windows::core::HRESULT {
    match crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        if iid.is_null() || out.is_null() {
            return E_POINTER;
        }
        let iid = unsafe { *iid };
        if iid == <IEnumFORMATETC as Interface>::IID
            || iid == <windows::core::IUnknown as Interface>::IID
        {
            enum_add(this);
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
    })) {
        Ok(value) => value,
        Err(()) => E_UNEXPECTED,
    }
}

unsafe extern "system" fn enum_add(this: *mut core::ffi::c_void) -> u32 {
    crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        unsafe { &*(this as *const FormatEnum) }
            .refs
            .fetch_add(1, Ordering::Relaxed)
            + 1
    }))
    .unwrap_or(1)
}

unsafe extern "system" fn enum_release(this: *mut core::ffi::c_void) -> u32 {
    crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        let left = unsafe { &*(this as *const FormatEnum) }
            .refs
            .fetch_sub(1, Ordering::Release)
            - 1;
        if left == 0 {
            std::sync::atomic::fence(Ordering::Acquire);
            let _ = unsafe { Box::from_raw(this as *mut FormatEnum) };
        }
        left
    }))
    .unwrap_or(1)
}

unsafe extern "system" fn enum_next(
    this: *mut core::ffi::c_void,
    count: u32,
    out: *mut FORMATETC,
    fetched: *mut u32,
) -> windows::core::HRESULT {
    match crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        if out.is_null() {
            return E_POINTER;
        }
        let list = unsafe { &*(this as *const FormatEnum) };
        let index = list.index.load(Ordering::Relaxed) as usize;
        let available = list.formats.len().saturating_sub(index);
        let n = (count as usize).min(available);
        for (offset, format) in list.formats[index..index + n].iter().enumerate() {
            unsafe {
                out.add(offset).write(*format);
            }
        }
        list.index.store((index + n) as u32, Ordering::Relaxed);
        if !fetched.is_null() {
            unsafe {
                *fetched = n as u32;
            }
        }
        if n == count as usize {
            S_OK
        } else {
            S_FALSE
        }
    })) {
        Ok(value) => value,
        Err(()) => E_UNEXPECTED,
    }
}

unsafe extern "system" fn enum_skip(
    this: *mut core::ffi::c_void,
    count: u32,
) -> windows::core::HRESULT {
    match crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        let list = unsafe { &*(this as *const FormatEnum) };
        let index = list.index.load(Ordering::Relaxed) as usize;
        let next = index.saturating_add(count as usize);
        if next > list.formats.len() {
            list.index
                .store(list.formats.len() as u32, Ordering::Relaxed);
            return S_FALSE;
        }
        list.index.store(next as u32, Ordering::Relaxed);
        S_OK
    })) {
        Ok(value) => value,
        Err(()) => E_UNEXPECTED,
    }
}

unsafe extern "system" fn enum_reset(this: *mut core::ffi::c_void) -> windows::core::HRESULT {
    match crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        unsafe { &*(this as *const FormatEnum) }
            .index
            .store(0, Ordering::Relaxed);
        S_OK
    })) {
        Ok(value) => value,
        Err(()) => E_UNEXPECTED,
    }
}

unsafe extern "system" fn enum_clone(
    this: *mut core::ffi::c_void,
    out: *mut *mut core::ffi::c_void,
) -> windows::core::HRESULT {
    match crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        if out.is_null() {
            return E_POINTER;
        }
        let list = unsafe { &*(this as *const FormatEnum) };
        let boxed = Box::new(FormatEnum {
            vtbl: &ENUM_VTBL,
            refs: AtomicU32::new(1),
            index: AtomicU32::new(list.index.load(Ordering::Relaxed)),
            formats: list.formats.clone(),
        });
        unsafe {
            *out = Box::into_raw(boxed) as *mut core::ffi::c_void;
        }
        S_OK
    })) {
        Ok(value) => value,
        Err(()) => E_UNEXPECTED,
    }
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
    match crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        if iid.is_null() || out.is_null() {
            return E_POINTER;
        }
        let iid = unsafe { *iid };
        if iid == <IDropSource as Interface>::IID
            || iid == <windows::core::IUnknown as Interface>::IID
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
    })) {
        Ok(value) => value,
        Err(()) => E_UNEXPECTED,
    }
}

unsafe extern "system" fn source_add(this: *mut core::ffi::c_void) -> u32 {
    crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        unsafe { &*(this as *const DropSource) }
            .refs
            .fetch_add(1, Ordering::Relaxed)
            + 1
    }))
    .unwrap_or(1)
}

unsafe extern "system" fn source_release(this: *mut core::ffi::c_void) -> u32 {
    crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        let left = unsafe { &*(this as *const DropSource) }
            .refs
            .fetch_sub(1, Ordering::Release)
            - 1;
        if left == 0 {
            std::sync::atomic::fence(Ordering::Acquire);
            let _ = unsafe { Box::from_raw(this as *mut DropSource) };
        }
        left
    }))
    .unwrap_or(1)
}

unsafe extern "system" fn source_continue(
    _: *mut core::ffi::c_void,
    escape: BOOL,
    keys: MODIFIERKEYS_FLAGS,
) -> windows::core::HRESULT {
    match crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        if crate::diag::enabled() {
            let decision = if escape.0 != 0 {
                "cancel"
            } else if keys.0 & 1 == 0 {
                "drop"
            } else {
                "continue"
            };
            let bits = keys.0;
            let escape = escape.0;
            crate::diag::record_on_change("query-continue", move || {
                format!("QueryContinueDrag escape={escape} keys=0x{bits:x} decision={decision}")
            });
        }
        if escape.0 != 0 {
            return DRAGDROP_S_CANCEL;
        }
        if keys.0 & 1 == 0 {
            return DRAGDROP_S_DROP;
        }
        S_OK
    })) {
        Ok(value) => value,
        Err(()) => E_UNEXPECTED,
    }
}

unsafe extern "system" fn source_feedback(
    _: *mut core::ffi::c_void,
    effect: DROPEFFECT,
) -> windows::core::HRESULT {
    match crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        if crate::diag::enabled() {
            let text = file_drag::ole_effect_text(effect.0);
            crate::diag::record_on_change("give-feedback", move || {
                format!("GiveFeedback effect={text}")
            });
        }
        DRAGDROP_S_USEDEFAULTCURSORS
    })) {
        Ok(value) => value,
        Err(()) => E_UNEXPECTED,
    }
}

#[repr(C)]
struct DropTarget {
    vtbl: *const IDropTarget_Vtbl,
    refs: AtomicU32,
    hwnd: isize,
}

fn drop_target(hwnd: isize) -> IDropTarget {
    let boxed = Box::new(DropTarget {
        vtbl: &TARGET_VTBL,
        refs: AtomicU32::new(1),
        hwnd,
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
    match crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        if iid.is_null() || out.is_null() {
            return E_POINTER;
        }
        let iid = unsafe { *iid };
        if iid == <IDropTarget as Interface>::IID
            || iid == <windows::core::IUnknown as Interface>::IID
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
    })) {
        Ok(value) => value,
        Err(()) => E_UNEXPECTED,
    }
}

unsafe extern "system" fn target_add(this: *mut core::ffi::c_void) -> u32 {
    crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        unsafe { &*(this as *const DropTarget) }
            .refs
            .fetch_add(1, Ordering::Relaxed)
            + 1
    }))
    .unwrap_or(1)
}

unsafe extern "system" fn target_release(this: *mut core::ffi::c_void) -> u32 {
    crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        let left = unsafe { &*(this as *const DropTarget) }
            .refs
            .fetch_sub(1, Ordering::Release)
            - 1;
        if left == 0 {
            std::sync::atomic::fence(Ordering::Acquire);
            let _ = unsafe { Box::from_raw(this as *mut DropTarget) };
        }
        left
    }))
    .unwrap_or(1)
}

unsafe extern "system" fn target_enter(
    _: *mut core::ffi::c_void,
    _: *mut core::ffi::c_void,
    keys: MODIFIERKEYS_FLAGS,
    pt: POINTL,
    effect: *mut DROPEFFECT,
) -> windows::core::HRESULT {
    match crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        write_effect(effect, keys);
        if crate::diag::enabled() {
            let bits = keys.0;
            let x = pt.x;
            let y = pt.y;
            crate::diag::record(move || format!("DragEnter via=ole keys=0x{bits:x} pt={x},{y}"));
        }
        S_OK
    })) {
        Ok(value) => value,
        Err(()) => E_UNEXPECTED,
    }
}

unsafe extern "system" fn target_over(
    _: *mut core::ffi::c_void,
    keys: MODIFIERKEYS_FLAGS,
    _: POINTL,
    effect: *mut DROPEFFECT,
) -> windows::core::HRESULT {
    match crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        write_effect(effect, keys);
        if crate::diag::enabled() {
            let written = if effect.is_null() {
                0
            } else {
                unsafe { (*effect).0 }
            };
            let bits = keys.0;
            let text = file_drag::ole_effect_text(written);
            crate::diag::record_on_change("drag-over", move || {
                format!("DragOver via=ole keys=0x{bits:x} effect={text}")
            });
        }
        S_OK
    })) {
        Ok(value) => value,
        Err(()) => E_UNEXPECTED,
    }
}

unsafe extern "system" fn target_leave(_: *mut core::ffi::c_void) -> windows::core::HRESULT {
    match crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        if crate::diag::enabled() {
            crate::diag::record(|| "DragLeave via=ole".to_string());
        }
        S_OK
    })) {
        Ok(value) => value,
        Err(()) => E_UNEXPECTED,
    }
}

unsafe extern "system" fn target_drop(
    this: *mut core::ffi::c_void,
    data: *mut core::ffi::c_void,
    keys: MODIFIERKEYS_FLAGS,
    pt: POINTL,
    effect: *mut DROPEFFECT,
) -> windows::core::HRESULT {
    match crate::file_drag::catch_com(std::panic::AssertUnwindSafe(|| {
        if data.is_null() {
            finish_drop(effect, keys, pt, 0, None, false);
            return S_OK;
        }
        let data = unsafe { IDataObject::from_raw(data) };
        let (paths, copy_only) = paths_of(&data);
        // `from_raw` took a reference the caller still owns.
        std::mem::forget(data);
        if paths.is_empty() {
            finish_drop(effect, keys, pt, 0, None, false);
            return S_OK;
        }
        let mods = if copy_only {
            Mods {
                ctrl: true,
                shift: false,
                alt: false,
            }
        } else {
            Mods {
                ctrl: keys.0 & 0x0008 != 0,
                shift: keys.0 & 0x0004 != 0,
                alt: keys.0 & 0x0020 != 0,
            }
        };
        let count = paths.len();
        finish_drop(
            effect,
            keys,
            pt,
            count,
            paths.first().map(PathBuf::as_path),
            true,
        );
        let hwnd = if this.is_null() {
            None
        } else {
            Some(unsafe { (*(this as *const DropTarget)).hwnd })
        };
        file_drag::push_queued_drop(file_drag::QueuedDrop {
            paths,
            mods,
            screen_px: Some((pt.x, pt.y)),
            copy_only,
            hwnd,
        });
        file_drag::request_drop_repaint();
        S_OK
    })) {
        Ok(value) => value,
        Err(()) => E_UNEXPECTED,
    }
}

/// The cursor while the pointer is still over the window. The destination
/// folder is not known yet, so this assumes the same volume and may show
/// move. [`finish_drop`] does not use it: a finished drop never reports move.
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

/// Tells the source the drop is copy, or none when it will not be handled.
/// Never move: Explorer would delete the source before this app moves it.
fn finish_drop(
    slot: *mut DROPEFFECT,
    keys: MODIFIERKEYS_FLAGS,
    pt: POINTL,
    count: usize,
    first: Option<&std::path::Path>,
    accepted: bool,
) {
    if !slot.is_null() {
        let bits = file_drag::ole_drop_effect_out(keys.0, accepted);
        unsafe {
            *slot = DROPEFFECT(bits);
        }
    }
    if !crate::diag::enabled() {
        return;
    }
    let reported = file_drag::ole_drop_effect_out(keys.0, accepted);
    let text = file_drag::ole_effect_text(reported);
    let bits = keys.0;
    let x = pt.x;
    let y = pt.y;
    let hwnd = installed_hwnd().load(Ordering::Relaxed);
    let first = first
        .map(crate::diag::path_text)
        .unwrap_or_else(|| "-".to_string());
    crate::diag::record(move || {
        format!(
            "Drop via=ole hwnd={hwnd} keys=0x{bits:x} pt={x},{y} paths={count} first={first} effect_out={text}"
        )
    });
}

struct MediumGuard(STGMEDIUM);

impl Drop for MediumGuard {
    fn drop(&mut self) {
        unsafe {
            ReleaseStgMedium(&mut self.0);
        }
    }
}

/// Copy an `HGLOBAL` medium. `None` when `tymed` is not `TYMED_HGLOBAL`.
/// A successful `GlobalLock` is always paired with `GlobalUnlock`, including
/// when the block is empty.
fn hglobal_bytes(medium: &STGMEDIUM) -> Option<Vec<u8>> {
    hglobal_bytes_capped(medium, None)
}

/// Like [`hglobal_bytes`], but a `cap` refuses the block from `GlobalSize`
/// before `GlobalLock` or the copy. `None` for the cap keeps the old path.
fn hglobal_bytes_capped(medium: &STGMEDIUM, cap: Option<u64>) -> Option<Vec<u8>> {
    if medium.tymed != TYMED_HGLOBAL.0 as u32 {
        return None;
    }
    unsafe {
        let global = std::ptr::read(&medium.u.hGlobal);
        let size = GlobalSize(global);
        if cap.is_some_and(|limit| size as u64 > limit) {
            return None;
        }
        let ptr = GlobalLock(global);
        if ptr.is_null() {
            return None;
        }
        let owned = if size == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(ptr as *const u8, size).to_vec()
        };
        let _ = GlobalUnlock(global);
        Some(owned)
    }
}

fn paths_of(data: &IDataObject) -> (Vec<PathBuf>, bool) {
    let format = FORMATETC {
        cfFormat: 15,
        ptd: std::ptr::null_mut(),
        dwAspect: 1,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    if let Ok(medium) = unsafe { data.GetData(&format) } {
        let guard = MediumGuard(medium);
        if let Some(bytes) = hglobal_bytes(&guard.0) {
            let paths = decode_hdrop(&bytes).unwrap_or_default();
            if !paths.is_empty() {
                return (paths, false);
            }
        }
    }
    (virtual_paths(data), true)
}

/// `FILEDESCRIPTORW` is in the Shell API, which this crate does not enable.
/// The layout is the packed Windows one, so no Cargo feature is added.
#[repr(C, packed(1))]
#[derive(Clone, Copy)]
struct FileDescriptorW {
    dw_flags: u32,
    clsid: [u8; 16],
    sizel: [i32; 2],
    pointl: [i32; 2],
    dw_file_attributes: u32,
    times: [u32; 6],
    n_file_size_high: u32,
    n_file_size_low: u32,
    c_file_name: [u16; 260],
}

fn clipboard_format(name: &str) -> u16 {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        windows::Win32::System::DataExchange::RegisterClipboardFormatW(windows::core::PCWSTR(
            wide.as_ptr(),
        )) as u16
    }
}

fn virtual_paths(data: &IDataObject) -> Vec<PathBuf> {
    let descriptor = clipboard_format("FileGroupDescriptorW");
    let contents = clipboard_format("FileContents");
    if descriptor == 0 || contents == 0 {
        return Vec::new();
    }
    let format = FORMATETC {
        cfFormat: descriptor,
        ptd: std::ptr::null_mut(),
        dwAspect: 1,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    let Ok(medium) = (unsafe { data.GetData(&format) }) else {
        return Vec::new();
    };
    let guard = MediumGuard(medium);
    let Some(bytes) = hglobal_bytes(&guard.0) else {
        return Vec::new();
    };
    if bytes.len() < 4 {
        return Vec::new();
    }
    let count = u32::from_le_bytes(bytes[0..4].try_into().unwrap_or([0; 4])) as usize;
    let stride = std::mem::size_of::<FileDescriptorW>();
    let fit = bytes.len().saturating_sub(4) / stride;
    let mut names = Vec::new();
    for index in 0..count.min(500).min(fit) {
        let start = 4 + index * stride;
        let item =
            unsafe { std::ptr::read_unaligned(bytes[start..].as_ptr() as *const FileDescriptorW) };
        let c_file_name = item.c_file_name;
        let len = c_file_name
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(c_file_name.len());
        names.push(String::from_utf16_lossy(&c_file_name[..len]));
    }
    let Ok(dir) = crate::archive_extract::fresh_temp_dir() else {
        return Vec::new();
    };
    remember_virtual_dir(dir.clone());
    let mut written = Vec::new();
    let mut failed = Vec::new();
    let mut seen = BTreeSet::new();
    for (index, name) in names.iter().enumerate() {
        let Ok(leaf) = crate::virtual_files::safe_leaf(name) else {
            failed.push(name.clone());
            continue;
        };
        if !seen.insert(leaf.clone()) {
            failed.push(name.clone());
            continue;
        }
        let Some(bytes) = virtual_bytes(data, contents, index as i32) else {
            failed.push(name.clone());
            continue;
        };
        if !crate::virtual_files::within_cap(bytes.len() as u64) {
            failed.push(name.clone());
            continue;
        }
        let path = dir.join(&leaf);
        let wrote = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .and_then(|mut file| file.write_all(&bytes));
        if wrote.is_ok() {
            written.push(path);
        } else {
            failed.push(name.clone());
        }
    }
    if !failed.is_empty() {
        note_virtual_failures(failed);
    }
    if written.is_empty() {
        let _ = std::fs::remove_dir_all(&dir);
        forget_virtual_dir(&dir);
    }
    written
}

fn virtual_dirs() -> &'static Mutex<Vec<PathBuf>> {
    static DIRS: OnceLock<Mutex<Vec<PathBuf>>> = OnceLock::new();
    DIRS.get_or_init(|| Mutex::new(Vec::new()))
}

fn remember_virtual_dir(dir: PathBuf) {
    virtual_dirs()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .push(dir);
}

fn forget_virtual_dir(dir: &Path) {
    virtual_dirs()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .retain(|kept| kept != dir);
}

/// Delete virtual-file folders once the drop no longer needs the originals.
pub fn release_virtual_dirs() {
    let dirs: Vec<PathBuf> = virtual_dirs()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .drain(..)
        .collect();
    for dir in dirs {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// Delete only the remembered virtual folders that hold `paths`. A folder
/// still named by an earlier drop, such as one waiting on a conflict dialog,
/// stays.
pub fn release_virtual_dirs_for(paths: &[PathBuf]) {
    let mut dirs = virtual_dirs().lock().unwrap_or_else(|err| err.into_inner());
    dirs.retain(|dir| {
        let owned = paths
            .iter()
            .any(|path| path.parent() == Some(dir.as_path()) || path.starts_with(dir));
        if owned {
            let _ = std::fs::remove_dir_all(dir);
            false
        } else {
            true
        }
    });
}

#[cfg(test)]
pub fn remember_virtual_dir_for_tests(dir: PathBuf) {
    remember_virtual_dir(dir);
}

#[cfg(test)]
pub fn note_virtual_failures_for_tests(names: Vec<String>) {
    note_virtual_failures(names);
}

#[cfg(test)]
pub fn virtual_dirs_for_tests() -> Vec<PathBuf> {
    virtual_dirs()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .clone()
}

fn virtual_failures() -> &'static Mutex<Vec<String>> {
    static FAILED: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
    FAILED.get_or_init(|| Mutex::new(Vec::new()))
}

fn note_virtual_failures(names: Vec<String>) {
    virtual_failures()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .extend(names);
}

/// Names of virtual files that were refused or too large. Cleared by the caller.
pub fn take_virtual_failures() -> Vec<String> {
    std::mem::take(
        &mut *virtual_failures()
            .lock()
            .unwrap_or_else(|err| err.into_inner()),
    )
}

fn virtual_bytes(data: &IDataObject, format_id: u16, index: i32) -> Option<Vec<u8>> {
    use windows::Win32::System::Com::{TYMED_FILE, TYMED_ISTREAM};
    let tymed = (TYMED_ISTREAM.0 | TYMED_HGLOBAL.0 | TYMED_FILE.0) as u32;
    let format = FORMATETC {
        cfFormat: format_id,
        ptd: std::ptr::null_mut(),
        dwAspect: 1,
        lindex: index,
        tymed,
    };
    let medium = unsafe { data.GetData(&format) }.ok()?;
    let guard = MediumGuard(medium);
    let tymed = guard.0.tymed;
    if tymed == TYMED_HGLOBAL.0 as u32 {
        let owned = hglobal_bytes_capped(&guard.0, Some(crate::virtual_files::MAX_VIRTUAL_BYTES))?;
        if !crate::virtual_files::within_cap(owned.len() as u64) {
            return None;
        }
        return Some(owned);
    }
    if tymed == TYMED_ISTREAM.0 as u32 {
        // Union field read; borrowing through the place avoids a needless &* reborrow.
        let stream = unsafe { guard.0.u.pstm.as_ref() }?;
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let mut read = 0u32;
            let hr = unsafe {
                stream.Read(
                    buf.as_mut_ptr() as *mut _,
                    buf.len() as u32,
                    Some(&mut read),
                )
            };
            if hr.is_err() {
                return None;
            }
            if read == 0 {
                break;
            }
            if (read as usize) > buf.len() {
                return None;
            }
            if !crate::virtual_files::within_cap(out.len() as u64 + read as u64) {
                return None;
            }
            out.extend_from_slice(&buf[..read as usize]);
        }
        return Some(out);
    }
    if tymed == TYMED_FILE.0 as u32 {
        let wide = unsafe { std::ptr::read(&guard.0.u.lpszFileName) };
        let path = unsafe { wide.to_string().ok()? };
        return tymed_file_bytes(Path::new(&path));
    }
    None
}

/// Read a `TYMED_FILE` path from one no-follow handle. A link, a special
/// file, or more than [`crate::virtual_files::MAX_VIRTUAL_BYTES`] is refused.
/// One extra byte is requested so a file that grew after the open is still
/// caught.
fn tymed_file_bytes(path: &Path) -> Option<Vec<u8>> {
    let limit = crate::virtual_files::MAX_VIRTUAL_BYTES.saturating_add(1);
    let capped = crate::fs_safe::read_capped(path, limit, false).ok()?;
    if capped.truncated || !crate::virtual_files::within_cap(capped.bytes.len() as u64) {
        return None;
    }
    Some(capped.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enum_format_etc_lists_hdrop_and_the_drop_effect() {
        unsafe {
            let code = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            assert!(file_drag::com_init_ready(code.0 as u32), "{code:?}");
            let enumerator = format_enum();
            let mut buf = [FORMATETC::default(); 4];
            let mut fetched = 0u32;
            let hr = enumerator.Next(&mut buf, Some(&mut fetched as *mut u32));
            // The buffer has four slots and the enumerator lists only CF_HDROP.
            // Preferred DropEffect is not advertised, so Explorer keeps its own
            // rule. `Next` returns `S_FALSE` when it returns fewer items than asked.
            assert_eq!(hr, S_FALSE, "{hr:?}");
            assert_eq!(fetched, 1);
            assert_eq!(buf[0].cfFormat, 15);
            assert_eq!(buf[0].tymed, TYMED_HGLOBAL.0 as u32);
            assert_eq!(buf[0].lindex, -1);
            assert_eq!(buf[0].dwAspect, DVASPECT_CONTENT.0);
            let hr = enumerator.Next(&mut buf[..1], Some(&mut fetched as *mut u32));
            assert_eq!(hr, S_FALSE);
            assert_eq!(fetched, 0);
        }
    }

    #[test]
    fn a_medium_that_is_not_hglobal_is_not_read_as_hglobal() {
        let medium = STGMEDIUM {
            tymed: windows::Win32::System::Com::TYMED_ISTREAM.0 as u32,
            ..Default::default()
        };
        assert!(hglobal_bytes(&medium).is_none());
    }

    fn hglobal_medium(size: usize) -> STGMEDIUM {
        let handle = unsafe { GlobalAlloc(GMEM_MOVEABLE, size) }.expect("GlobalAlloc");
        STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: handle },
            pUnkForRelease: core::mem::ManuallyDrop::new(None),
        }
    }

    fn free_hglobal(medium: &STGMEDIUM) {
        let handle = unsafe { std::ptr::read(&medium.u.hGlobal) };
        unsafe {
            let _ = GlobalFree(handle);
        }
    }

    fn archive_temps() -> Vec<std::path::PathBuf> {
        let mut found = Vec::new();
        let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
            return found;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("aifm-archive-") {
                found.push(entry.path());
            }
        }
        found
    }

    #[test]
    fn an_hglobal_virtual_file_over_the_cap_is_refused_before_copy() {
        let before = archive_temps();
        let over = hglobal_medium(crate::virtual_files::MAX_VIRTUAL_BYTES as usize + 1);
        assert!(
            hglobal_bytes_capped(&over, Some(crate::virtual_files::MAX_VIRTUAL_BYTES)).is_none(),
            "an HGLOBAL past the cap was copied"
        );
        free_hglobal(&over);

        let exact = hglobal_medium(crate::virtual_files::MAX_VIRTUAL_BYTES as usize);
        let copied = hglobal_bytes_capped(&exact, Some(crate::virtual_files::MAX_VIRTUAL_BYTES))
            .expect("32 MiB HGLOBAL should copy");
        assert_eq!(
            copied.len(),
            crate::virtual_files::MAX_VIRTUAL_BYTES as usize
        );
        free_hglobal(&exact);

        let after = archive_temps();
        assert_eq!(before, after, "HGLOBAL cap check wrote a temp folder");
    }

    fn write_temp_file(dir: &Path, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[cfg(windows)]
    fn try_file_symlink(target: &Path, link: &Path) -> bool {
        std::os::windows::fs::symlink_file(target, link).is_ok()
            && std::fs::symlink_metadata(link)
                .map(|meta| meta.file_type().is_symlink())
                .unwrap_or(false)
    }

    #[cfg(windows)]
    fn try_dir_junction(target: &Path, link: &Path) -> bool {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status();
        status.is_ok_and(|code| code.success())
            && std::fs::symlink_metadata(link)
                .map(|meta| meta.file_type().is_symlink() || !meta.is_file())
                .unwrap_or(false)
    }

    #[test]
    fn a_tymed_file_symlink_is_refused_without_following() {
        let tmp = tempfile::tempdir().unwrap();
        let real = write_temp_file(tmp.path(), "secret.txt", b"do-not-copy");
        let link = tmp.path().join("alias.txt");
        let made = try_file_symlink(&real, &link) || {
            let folder = tmp.path().join("secret-dir");
            std::fs::create_dir(&folder).unwrap();
            std::fs::write(folder.join("secret.txt"), b"do-not-copy").unwrap();
            try_dir_junction(&folder, &link)
        };
        assert!(
            made,
            "could not create a file symlink or a directory junction for the TYMED_FILE test"
        );
        assert!(
            tymed_file_bytes(&link).is_none(),
            "a TYMED_FILE link was followed"
        );
        assert_eq!(std::fs::read(&real).unwrap(), b"do-not-copy");
    }

    #[test]
    fn a_tymed_file_over_the_cap_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("big.bin");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(crate::virtual_files::MAX_VIRTUAL_BYTES + 1)
            .unwrap();
        drop(file);
        assert!(tymed_file_bytes(&path).is_none());

        let ok = write_temp_file(tmp.path(), "ok.bin", b"hello");
        assert_eq!(tymed_file_bytes(&ok).as_deref(), Some(&b"hello"[..]));
    }
}
