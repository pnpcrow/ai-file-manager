//! Windows in-window Copy and Alias cursors.
//!
//! winit maps [`egui::CursorIcon::Copy`] and [`egui::CursorIcon::Alias`] to
//! `IDC_ARROW`. After `App::update` returns, egui-winit calls
//! `window.set_cursor`, and winit's Windows `set_cursor` calls `SetCursor`
//! directly, without `WM_SETCURSOR`. Each app window is subclassed with
//! `SetWindowLongPtrW`. While this window's drag cursor is Copy or Alias,
//! `WM_SETCURSOR` sets the matching cursor, and a posted `WM_APP` message
//! sets it again after that direct `SetCursor` has run.
//!
//! The cursors are 32×32 images built here. `CreateIconIndirect` needs the
//! GDI feature, which this crate does not enable, so the image is passed to
//! `CreateIconFromResourceEx`. A failed create leaves the previous procedure
//! in charge and does not panic.
//!
//! Other platforms keep the same calls as no-ops.

/// Remember the windows that should receive the Copy and Alias override.
/// Call after the menu-key subclass so this procedure stays outside it.
pub fn sync(frame: &eframe::Frame, windows: &[(usize, &str)]) {
    #[cfg(windows)]
    imp::sync(frame, windows);
    #[cfg(not(windows))]
    {
        let _ = (frame, windows);
    }
}

/// The in-window drag cursor for `window_id`. `None`, and any icon other
/// than Copy or Alias, drops the override.
pub fn set_for_window(window_id: usize, icon: Option<egui::CursorIcon>) {
    #[cfg(windows)]
    imp::set_for_window(window_id, icon);
    #[cfg(not(windows))]
    {
        let _ = (window_id, icon);
    }
}

/// 32×32 straight-alpha pixels, top row first. `0xAARRGGBB`.
#[cfg(test)]
pub(crate) fn cursor_pixels(alias: bool) -> [u32; 32 * 32] {
    draw_cursor(alias)
}

#[cfg(any(windows, test))]
const SIZE: i32 = 32;

#[cfg(any(windows, test))]
fn draw_cursor(alias: bool) -> [u32; 32 * 32] {
    let mut pixels = [0u32; 32 * 32];
    draw_arrow(&mut pixels);
    if alias {
        draw_alias_badge(&mut pixels);
    } else {
        draw_copy_badge(&mut pixels);
    }
    pixels
}

#[cfg(any(windows, test))]
fn put(pixels: &mut [u32; 32 * 32], x: i32, y: i32, color: u32) {
    if (0..SIZE).contains(&x) && (0..SIZE).contains(&y) {
        pixels[(y * SIZE + x) as usize] = color;
    }
}

#[cfg(any(windows, test))]
fn get(pixels: &[u32; 32 * 32], x: i32, y: i32) -> u32 {
    if (0..SIZE).contains(&x) && (0..SIZE).contains(&y) {
        pixels[(y * SIZE + x) as usize]
    } else {
        0
    }
}

#[cfg(any(windows, test))]
const BLACK: u32 = 0xFF00_0000;
#[cfg(any(windows, test))]
const WHITE: u32 = 0xFFFF_FFFF;

/// Classic arrow, hotspot at the tip. White fill, black outline.
#[cfg(any(windows, test))]
fn draw_arrow(pixels: &mut [u32; 32 * 32]) {
    // Outline and fill of a left-pointing arrow that matches the usual
    // Windows pointer: tip at (1, 1), shaft down the left, tail to the right.
    const ROWS: &[(i32, i32, i32)] = &[
        (1, 1, 1),
        (2, 1, 2),
        (3, 1, 3),
        (4, 1, 4),
        (5, 1, 5),
        (6, 1, 6),
        (7, 1, 7),
        (8, 1, 8),
        (9, 1, 9),
        (10, 1, 10),
        (11, 1, 11),
        (12, 1, 12),
        (13, 1, 7),
        (14, 1, 6),
        (15, 1, 5),
        (16, 1, 4),
        (17, 1, 5),
        (18, 1, 6),
        (19, 4, 7),
        (20, 5, 8),
        (21, 6, 9),
    ];
    for &(y, left, right) in ROWS {
        for x in left..=right {
            let edge = x == left || x == right || y == 1 || y == 21;
            put(pixels, x, y, if edge { BLACK } else { WHITE });
        }
    }
    // Tail outline so the shaft reads as an arrow on a light background.
    for y in 16..=21 {
        put(pixels, 4, y, BLACK);
        put(pixels, 8, y, BLACK);
    }
    for x in 4..=8 {
        put(pixels, x, 21, BLACK);
        if (5..=7).contains(&x) {
            put(pixels, x, 20, WHITE);
        }
    }
}

#[cfg(any(windows, test))]
fn badge_origin() -> (i32, i32) {
    (16, 16)
}

#[cfg(any(windows, test))]
fn draw_badge_back(pixels: &mut [u32; 32 * 32]) {
    let (ox, oy) = badge_origin();
    for y in 0..15 {
        for x in 0..15 {
            let edge = x == 0 || y == 0 || x == 14 || y == 14;
            put(pixels, ox + x, oy + y, if edge { BLACK } else { WHITE });
        }
    }
}

/// Arrow plus a `+` badge.
#[cfg(any(windows, test))]
fn draw_copy_badge(pixels: &mut [u32; 32 * 32]) {
    draw_badge_back(pixels);
    let (ox, oy) = badge_origin();
    let cx = ox + 7;
    let cy = oy + 7;
    for d in -4..=4 {
        put(pixels, cx + d, cy, BLACK);
        put(pixels, cx, cy + d, BLACK);
    }
    // Thicken the plus so it stays visible at 32×32.
    for d in -3..=3 {
        put(pixels, cx + d, cy - 1, BLACK);
        put(pixels, cx + d, cy + 1, BLACK);
        put(pixels, cx - 1, cy + d, BLACK);
        put(pixels, cx + 1, cy + d, BLACK);
    }
}

/// Arrow plus a curved shortcut arrow. The curve is not a plus.
#[cfg(any(windows, test))]
fn draw_alias_badge(pixels: &mut [u32; 32 * 32]) {
    draw_badge_back(pixels);
    let (ox, oy) = badge_origin();
    // A hook that leaves the lower left, bends up, and ends in a head
    // pointing right. No horizontal bar crosses the vertical stroke.
    const CURVE: &[(i32, i32)] = &[
        (3, 11),
        (3, 10),
        (3, 9),
        (4, 8),
        (4, 7),
        (5, 6),
        (6, 5),
        (7, 4),
        (8, 4),
        (9, 4),
        (10, 4),
        (11, 5),
        (11, 6),
        (10, 7),
        (9, 7),
        (12, 4),
        (12, 5),
        (12, 3),
        (11, 3),
        (10, 3),
        (4, 11),
        (5, 11),
        (5, 10),
    ];
    for &(x, y) in CURVE {
        put(pixels, ox + x, oy + y, BLACK);
    }
}

/// `.cur` resource: hotspot, BITMAPINFOHEADER, 32-bit XOR, 1-bit AND.
#[cfg(any(windows, test))]
fn cursor_resource(pixels: &[u32; 32 * 32]) -> Vec<u8> {
    let xor_len = (SIZE * SIZE * 4) as usize;
    let and_stride = 4usize;
    let and_len = and_stride * SIZE as usize;
    let mut out = Vec::with_capacity(4 + 40 + xor_len + and_len);
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&SIZE.to_le_bytes());
    out.extend_from_slice(&(SIZE * 2).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&((xor_len + and_len) as u32).to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    // XOR bitmap is bottom-up, BGRA.
    for y in (0..SIZE).rev() {
        for x in 0..SIZE {
            let color = get(pixels, x, y);
            let alpha = (color >> 24) as u8;
            let red = (color >> 16) as u8;
            let green = (color >> 8) as u8;
            let blue = color as u8;
            out.push(blue);
            out.push(green);
            out.push(red);
            out.push(alpha);
        }
    }
    // AND mask is bottom-up. A set bit means transparent.
    for y in (0..SIZE).rev() {
        let mut row = [0u8; 4];
        for x in 0..SIZE {
            let alpha = (get(pixels, x, y) >> 24) as u8;
            if alpha == 0 {
                row[(x / 8) as usize] |= 0x80 >> (x % 8);
            }
        }
        out.extend_from_slice(&row);
    }
    out
}

#[cfg(windows)]
mod imp {
    use super::{cursor_resource, draw_cursor};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, CreateIconFromResourceEx, DestroyCursor, EnumThreadWindows, GetClassNameW,
        GetClientRect, GetCursorPos, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW,
        PostMessageW, SendMessageW, SetCursor, SetWindowLongPtrW, GWLP_WNDPROC, HCURSOR, HTCLIENT,
        LR_DEFAULTCOLOR, WM_APP, WM_MOUSEMOVE, WM_NCDESTROY, WM_SETCURSOR, WNDPROC,
    };

    const WINIT_CLASS: &str = "Window Class";

    /// Queued so the cursor is set again after egui-winit's `set_cursor`.
    const WM_REAPPLY_CURSOR: u32 = WM_APP + 0x41;

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Kind {
        Copy,
        Alias,
    }

    struct Slot {
        prev: isize,
        window_id: usize,
        kind: Option<Kind>,
        /// A `WM_REAPPLY_CURSOR` is already in the queue for this window.
        reapply_posted: bool,
    }

    struct Cursors {
        copy: isize,
        alias: isize,
    }

    static SLOTS: LazyLock<Mutex<HashMap<isize, Slot>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    static BY_WINDOW: LazyLock<Mutex<HashMap<usize, isize>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    static CURSORS: Mutex<Cursors> = Mutex::new(Cursors { copy: 0, alias: 0 });
    static CURSORS_LOGGED: Mutex<bool> = Mutex::new(false);

    pub fn sync(frame: &eframe::Frame, windows: &[(usize, &str)]) {
        let root = root_hwnd(frame);
        let mut hwnds = thread_windows();
        if let (Some(root), Some((id, _))) = (root, windows.first()) {
            attach(root, *id);
            hwnds.retain(|hwnd| *hwnd != root);
        }
        for (id, title) in windows.iter().skip(1) {
            if title.is_empty() {
                continue;
            }
            let matched = {
                let mut hits = hwnds
                    .iter()
                    .copied()
                    .filter(|hwnd| window_title(*hwnd).as_deref() == Some(*title));
                let Some(hwnd) = hits.next() else {
                    continue;
                };
                if hits.next().is_some() {
                    continue;
                }
                hwnd
            };
            hwnds.retain(|item| *item != matched);
            attach(matched, *id);
        }
    }

    pub fn set_for_window(window_id: usize, icon: Option<egui::CursorIcon>) {
        let kind = match icon {
            Some(egui::CursorIcon::Copy) => Some(Kind::Copy),
            Some(egui::CursorIcon::Alias) => Some(Kind::Alias),
            _ => None,
        };
        let hwnd = {
            let map = BY_WINDOW.lock().unwrap_or_else(|err| err.into_inner());
            map.get(&window_id).copied()
        };
        let Some(hwnd) = hwnd else {
            return;
        };
        let (changed, post) = {
            let mut slots = SLOTS.lock().unwrap_or_else(|err| err.into_inner());
            let Some(slot) = slots.get_mut(&hwnd) else {
                return;
            };
            let changed = if slot.kind == kind {
                false
            } else {
                slot.kind = kind;
                true
            };
            // winit writes IDC_ARROW after this frame returns, and only when
            // the egui icon changes. Post again whenever Copy or Alias is
            // still the drag cursor and no reapply is already queued.
            let post = kind.is_some() && !slot.reapply_posted;
            if post {
                slot.reapply_posted = true;
            }
            if kind.is_none() {
                slot.reapply_posted = false;
            }
            (changed, post)
        };
        if changed {
            apply_now(hwnd as HWND, kind);
        }
        if post {
            // Safety: `hwnd` is a window of this thread. The message is
            // handled by `cursor_proc` after the current frame returns.
            let queued = unsafe { PostMessageW(hwnd as HWND, WM_REAPPLY_CURSOR, 0, 0) };
            if queued == 0 {
                if let Some(slot) = SLOTS
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .get_mut(&hwnd)
                {
                    slot.reapply_posted = false;
                }
            }
        }
    }

    fn root_hwnd(frame: &eframe::Frame) -> Option<HWND> {
        let handle = frame.window_handle().ok()?;
        match handle.as_raw() {
            RawWindowHandle::Win32(window) => Some(window.hwnd.get() as HWND),
            _ => None,
        }
    }

    fn attach(hwnd: HWND, window_id: usize) {
        if hwnd.is_null() {
            return;
        }
        let key = hwnd as isize;
        let ours = cursor_proc as *const () as isize;
        // Safety: `hwnd` is a window of this thread. Reading the procedure
        // does not change it.
        let current = unsafe { GetWindowLongPtrW(hwnd, GWLP_WNDPROC) };
        {
            let mut slots = SLOTS.lock().unwrap_or_else(|err| err.into_inner());
            if let Some(slot) = slots.get_mut(&key) {
                slot.window_id = window_id;
                if current == ours {
                    BY_WINDOW
                        .lock()
                        .unwrap_or_else(|err| err.into_inner())
                        .insert(window_id, key);
                    return;
                }
            }
        }
        // Safety: replacing the procedure with ours. The previous value is
        // the procedure this one calls. A zero result means the replace failed.
        let prev = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, ours) };
        if prev == 0 {
            return;
        }
        SLOTS.lock().unwrap_or_else(|err| err.into_inner()).insert(
            key,
            Slot {
                prev,
                window_id,
                kind: None,
                reapply_posted: false,
            },
        );
        BY_WINDOW
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .insert(window_id, key);
    }

    fn apply_now(hwnd: HWND, kind: Option<Kind>) {
        if !pointer_in_client(hwnd) {
            return;
        }
        if let Some(kind) = kind {
            if let Some(cursor) = cursor_handle(kind) {
                // Safety: `cursor` was created by this process and is still alive.
                unsafe {
                    SetCursor(cursor);
                }
                return;
            }
        }
        // Leaving Copy or Alias, or the cursor image is missing. Ask the
        // previous procedure to set the cursor winit already chose.
        let lparam = (HTCLIENT as isize) | ((WM_MOUSEMOVE as isize) << 16);
        // Safety: `hwnd` is one of this thread's windows.
        unsafe {
            SendMessageW(hwnd, WM_SETCURSOR, hwnd as WPARAM, lparam as LPARAM);
        }
    }

    fn pointer_in_client(hwnd: HWND) -> bool {
        let mut point = POINT { x: 0, y: 0 };
        // Safety: `point` is a valid out-parameter.
        if unsafe { GetCursorPos(&mut point) } == 0 {
            return false;
        }
        // Safety: `hwnd` is a window and `point` is writable. ScreenToClient
        // lives in the GDI module, which this crate does not enable.
        if unsafe { ScreenToClient(hwnd, &mut point) } == 0 {
            return false;
        }
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        // Safety: `rect` is a valid out-parameter.
        if unsafe { GetClientRect(hwnd, &mut rect) } == 0 {
            return false;
        }
        point.x >= rect.left && point.y >= rect.top && point.x < rect.right && point.y < rect.bottom
    }

    fn cursor_handle(kind: Kind) -> Option<HCURSOR> {
        ensure_cursors();
        let cursors = CURSORS.lock().unwrap_or_else(|err| err.into_inner());
        let handle = match kind {
            Kind::Copy => cursors.copy,
            Kind::Alias => cursors.alias,
        };
        if handle == 0 {
            None
        } else {
            Some(handle as HCURSOR)
        }
    }

    /// Create both cursors on the first use and, when the diagnostic log is
    /// on, record the handles once. A failed create is recorded as 0.
    fn ensure_cursors() {
        let (copy, alias, first) = {
            let mut cursors = CURSORS.lock().unwrap_or_else(|err| err.into_inner());
            let mut logged = CURSORS_LOGGED.lock().unwrap_or_else(|err| err.into_inner());
            let first = !*logged;
            if cursors.copy == 0 {
                cursors.copy = create_cursor(false) as isize;
            }
            if cursors.alias == 0 {
                cursors.alias = create_cursor(true) as isize;
            }
            if first {
                *logged = true;
            }
            (cursors.copy, cursors.alias, first)
        };
        if first && crate::diag::enabled() {
            crate::diag::record(move || {
                format!("win_drag_cursor create copy=0x{copy:x} alias=0x{alias:x}")
            });
        }
    }

    fn create_cursor(alias: bool) -> HCURSOR {
        let pixels = draw_cursor(alias);
        let resource = cursor_resource(&pixels);
        let Ok(size) = u32::try_from(resource.len()) else {
            return std::ptr::null_mut();
        };
        // Safety: `resource` stays alive for the call. fIcon is false, so the
        // result is a cursor. A null result is handled by the caller.
        unsafe {
            CreateIconFromResourceEx(
                resource.as_ptr(),
                size,
                0,
                0x0003_0000,
                32,
                32,
                LR_DEFAULTCOLOR,
            ) as HCURSOR
        }
    }

    fn destroy_cursors_if_idle() {
        let idle = SLOTS
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .is_empty();
        if !idle {
            return;
        }
        let mut cursors = CURSORS.lock().unwrap_or_else(|err| err.into_inner());
        destroy_handle(&mut cursors.copy);
        destroy_handle(&mut cursors.alias);
    }

    fn destroy_handle(handle: &mut isize) {
        if *handle == 0 {
            return;
        }
        // Safety: the handle was created by CreateIconFromResourceEx and is
        // not used after this destroy.
        unsafe {
            DestroyCursor(*handle as HCURSOR);
        }
        *handle = 0;
    }

    fn thread_windows() -> Vec<HWND> {
        let mut found = Vec::new();
        // Safety: EnumThreadWindows calls `enum_proc` before returning, and
        // `found` lives until then.
        unsafe {
            EnumThreadWindows(
                GetCurrentThreadId(),
                Some(enum_proc),
                &mut found as *mut Vec<HWND> as LPARAM,
            );
        }
        found
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
        if lparam != 0 && is_winit_class(hwnd) {
            // Safety: `lparam` is the `Vec` passed to EnumThreadWindows.
            let list = unsafe { &mut *(lparam as *mut Vec<HWND>) };
            list.push(hwnd);
        }
        1
    }

    fn is_winit_class(hwnd: HWND) -> bool {
        let mut buf = [0u16; 64];
        // Safety: `buf` can hold that many UTF-16 units.
        let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if len <= 0 {
            return false;
        }
        String::from_utf16_lossy(&buf[..len as usize]) == WINIT_CLASS
    }

    fn window_title(hwnd: HWND) -> Option<String> {
        // Safety: the length call only reads the title size.
        let reported = unsafe { GetWindowTextLengthW(hwnd) };
        let cap = (reported.max(0) as usize).saturating_add(1).max(1);
        let mut buf = vec![0u16; cap];
        // Safety: `buf` is a valid buffer of that length.
        let len = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if len <= 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }

    fn previous_proc(raw: isize) -> WNDPROC {
        if raw == 0 {
            None
        } else {
            // Safety: `raw` is the procedure pointer saved from
            // SetWindowLongPtrW for this window.
            Some(unsafe {
                std::mem::transmute::<
                    isize,
                    unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT,
                >(raw)
            })
        }
    }

    fn call_prev(prev: isize, hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        // Safety: `prev` is the procedure that was installed before ours.
        unsafe { CallWindowProcW(previous_proc(prev), hwnd, msg, wparam, lparam) }
    }

    unsafe extern "system" fn cursor_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let key = hwnd as isize;
        if msg == WM_NCDESTROY {
            let slot = SLOTS
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .remove(&key);
            if let Some(slot) = slot {
                BY_WINDOW
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .retain(|_, mapped| *mapped != key);
                if slot.prev != 0 {
                    // Safety: restore the procedure this subclass replaced
                    // before that procedure sees the destroy.
                    unsafe {
                        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, slot.prev);
                    }
                }
                destroy_cursors_if_idle();
                return call_prev(slot.prev, hwnd, msg, wparam, lparam);
            }
        }
        if msg == WM_REAPPLY_CURSOR {
            let kind = {
                let mut slots = SLOTS.lock().unwrap_or_else(|err| err.into_inner());
                match slots.get_mut(&key) {
                    Some(slot) => {
                        slot.reapply_posted = false;
                        slot.kind
                    }
                    None => None,
                }
            };
            if let Some(kind) = kind {
                if pointer_in_client(hwnd) {
                    if let Some(cursor) = cursor_handle(kind) {
                        // Safety: `cursor` is a live cursor created by this process.
                        unsafe {
                            SetCursor(cursor);
                        }
                    }
                }
            }
            return 0;
        }
        let (prev, kind) = {
            let slots = SLOTS.lock().unwrap_or_else(|err| err.into_inner());
            match slots.get(&key) {
                Some(slot) => (slot.prev, slot.kind),
                None => (0, None),
            }
        };
        if msg == WM_SETCURSOR && (lparam as u32) & 0xffff == HTCLIENT {
            if let Some(kind) = kind {
                if let Some(cursor) = cursor_handle(kind) {
                    // Safety: `cursor` is a live cursor created by this process.
                    unsafe {
                        SetCursor(cursor);
                    }
                    return 1;
                }
            }
        }
        if prev == 0 {
            return 0;
        }
        call_prev(prev, hwnd, msg, wparam, lparam)
    }

    #[link(name = "user32")]
    extern "system" {
        fn ScreenToClient(hwnd: HWND, point: *mut POINT) -> i32;
    }

    #[cfg(test)]
    pub(super) fn handles_differ_from_arrow() -> bool {
        let Some(copy) = cursor_handle(Kind::Copy) else {
            return false;
        };
        let Some(alias) = cursor_handle(Kind::Alias) else {
            return false;
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{LoadCursorW, IDC_ARROW};
        // Safety: LoadCursorW with a null instance loads a shared cursor.
        let arrow = unsafe { LoadCursorW(std::ptr::null_mut(), IDC_ARROW) };
        !arrow.is_null() && copy != arrow && alias != arrow && copy != alias
    }
}

#[cfg(test)]
mod tests {
    use super::{cursor_pixels, cursor_resource};

    fn black(pixels: &[u32; 32 * 32], x: usize, y: usize) -> bool {
        pixels[y * 32 + x] == 0xFF00_0000
    }

    #[test]
    fn copy_and_alias_cursors_are_distinct_badges() {
        let copy = cursor_pixels(false);
        let alias = cursor_pixels(true);
        assert_ne!(copy, alias);
        // The plus sits in the badge. The alias curve does not fill that cross.
        assert!(black(&copy, 23, 23), "copy plus center");
        assert!(black(&copy, 19, 23), "copy plus left");
        assert!(black(&copy, 27, 23), "copy plus right");
        assert!(black(&copy, 23, 19), "copy plus up");
        assert!(black(&copy, 23, 27), "copy plus down");
        let alias_plus = black(&alias, 19, 23)
            && black(&alias, 27, 23)
            && black(&alias, 23, 19)
            && black(&alias, 23, 27);
        assert!(!alias_plus, "alias badge drew a plus");
        assert!(
            (16..31).any(|y| (16..31).any(|x| black(&alias, x, y))),
            "alias badge has no dark curve"
        );
    }

    #[test]
    fn cursor_resource_is_a_32_by_32_cursor() {
        let bytes = cursor_resource(&cursor_pixels(false));
        assert_eq!(&bytes[0..4], &[1, 0, 1, 0]);
        // GetIconInfo reports the hotspot stored in the cursor resource.
        let hot_x = u16::from_le_bytes(bytes[0..2].try_into().unwrap());
        let hot_y = u16::from_le_bytes(bytes[2..4].try_into().unwrap());
        assert_eq!((hot_x, hot_y), (1, 1));
        let width = i32::from_le_bytes(bytes[8..12].try_into().unwrap());
        let height = i32::from_le_bytes(bytes[12..16].try_into().unwrap());
        assert_eq!(width, 32);
        assert_eq!(height, 64);
        assert_eq!(bytes.len(), 4 + 40 + 32 * 32 * 4 + 4 * 32);
    }

    #[cfg(windows)]
    #[test]
    fn created_cursors_are_not_the_arrow() {
        assert!(
            super::imp::handles_differ_from_arrow(),
            "Copy or Alias cursor matched IDC_ARROW or each other"
        );
    }
}
