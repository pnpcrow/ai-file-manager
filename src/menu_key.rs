//! The keyboard Menu (Apps) key.
//!
//! egui 0.29 does not report that key. The operating system does, and the file
//! pane handles the signal on the same path as Shift+F10. Wayland is left off:
//! the app keeps running and the key does nothing.

/// X11 `XK_Menu`.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
pub const XK_MENU: u32 = 0x0000_ff67;
/// Win32 `VK_APPS`. The windows listener and the tests read it. Linux release
/// builds do not, and that is not a warning there.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub const VK_APPS: u16 = 0x5d;
/// Both coordinates of a keyboard `WM_CONTEXTMENU`.
#[cfg_attr(not(test), allow(dead_code))]
pub const CONTEXT_MENU_KEYBOARD_COORD: i32 = -1;

/// A Win32 message this listener cares about, already decoded.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowsMessage {
    /// `WM_KEYDOWN`. `repeat` is the previous-state bit (bit 30 of lParam).
    KeyDown { vk: u16, repeat: bool },
    /// `WM_CONTEXTMENU`. Keyboard origin is (-1, -1), which is also Shift+F10.
    #[cfg_attr(not(test), allow(dead_code))]
    ContextMenu { x: i32, y: i32 },
}

/// `WM_KEYDOWN` for the Menu key, and not a key repeat.
///
/// A keyboard `WM_CONTEXTMENU` is not included. Shift+F10 generates that
/// message too, and egui already opens the menu for Shift+F10.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub fn windows_message_is_menu_key(message: WindowsMessage) -> bool {
    matches!(
        message,
        WindowsMessage::KeyDown {
            vk: VK_APPS,
            repeat: false
        }
    )
}

/// Decode `WM_KEYDOWN`. `wparam` is the virtual key. Bit 30 of `lparam` means
/// the key was already down.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub fn windows_keydown(wparam: usize, lparam: isize) -> WindowsMessage {
    WindowsMessage::KeyDown {
        vk: (wparam & 0xffff) as u16,
        repeat: lparam & (1 << 30) != 0,
    }
}

/// Decode `WM_CONTEXTMENU`. Each coordinate is a signed 16-bit value.
#[cfg_attr(not(test), allow(dead_code))]
pub fn windows_context_menu(lparam: isize) -> WindowsMessage {
    WindowsMessage::ContextMenu {
        x: lparam as i16 as i32,
        y: (lparam >> 16) as i16 as i32,
    }
}

/// Keyboard `WM_CONTEXTMENU` uses (-1, -1). A real click has a screen point.
#[cfg_attr(not(test), allow(dead_code))]
pub fn context_menu_from_keyboard(x: i32, y: i32) -> bool {
    x == CONTEXT_MENU_KEYBOARD_COORD && y == CONTEXT_MENU_KEYBOARD_COORD
}

/// X11 Menu keysym (`XK_Menu`).
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
pub fn x11_keysym_is_menu(keysym: u32) -> bool {
    keysym == XK_MENU
}

/// `keysyms` is a `GetKeyboardMapping` reply: `keysyms_per_keycode` entries per
/// keycode, the first group belonging to `min_keycode`.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
pub fn x11_keycode_is_menu(
    keycode: u8,
    min_keycode: u8,
    keysyms_per_keycode: u8,
    keysyms: &[u32],
) -> bool {
    if keysyms_per_keycode == 0 {
        return false;
    }
    let Some(index) = keycode.checked_sub(min_keycode) else {
        return false;
    };
    let start = index as usize * keysyms_per_keycode as usize;
    let end = start + keysyms_per_keycode as usize;
    keysyms
        .get(start..end)
        .is_some_and(|group| group.iter().copied().any(x11_keysym_is_menu))
}

/// X11 auto-repeat delivers a KeyRelease and a KeyPress with one timestamp.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
pub fn x11_autorepeat(
    release_code: u8,
    release_time: u32,
    press_code: u8,
    press_time: u32,
) -> bool {
    release_code == press_code && release_time == press_time
}

/// One Menu-key transition on X11.
///
/// A KeyPress on its own is a press, even if an earlier release was missed.
/// A KeyRelease immediately followed by a KeyPress at the same time is
/// auto-repeat, and it is also how XTest (xdotool) delivers the first press.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum X11MenuEvent {
    Press,
    /// KeyRelease then KeyPress, same key, same timestamp.
    RepeatPair,
    Release,
}

/// `(key_is_down, open_the_menu)`.
///
/// A repeat pair opens the menu only when the key was up. That is the XTest
/// press. The same pair while the key is down is auto-repeat and opens nothing.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
pub fn x11_menu_transition(was_down: bool, event: X11MenuEvent) -> (bool, bool) {
    match event {
        X11MenuEvent::Press => (true, true),
        X11MenuEvent::RepeatPair => (true, !was_down),
        X11MenuEvent::Release => (false, false),
    }
}

/// One X window and the windows reparented under it. A frame's children are
/// the real clients. The frame itself has no `_NET_WM_PID`.
#[cfg_attr(not(any(test, all(unix, not(target_os = "macos")))), allow(dead_code))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct X11WindowNode {
    pub id: u32,
    pub children: Vec<X11WindowNode>,
}

/// `_NET_CLIENT_LIST` names real clients. A frame is not on that list.
/// An empty list, a list that is only the root, or no list at all is not a
/// client list: the tree has to be walked instead.
#[cfg_attr(not(any(test, all(unix, not(target_os = "macos")))), allow(dead_code))]
pub fn x11_client_list_is_usable(root_xid: u32, client_list: Option<&[u32]>) -> bool {
    client_list.is_some_and(|ids| ids.iter().any(|id| *id != root_xid))
}

/// Windows worth matching to an app window.
///
/// The usable client list is the window manager's list of real windows, so a
/// frame between the root and the client is not what gets bound. Without that
/// list, every window under `tree` is a candidate. The root is never one.
#[cfg_attr(not(any(test, all(unix, not(target_os = "macos")))), allow(dead_code))]
pub fn x11_client_candidates(
    root_xid: u32,
    client_list: Option<&[u32]>,
    tree: &[X11WindowNode],
) -> Vec<u32> {
    if x11_client_list_is_usable(root_xid, client_list) {
        return client_list
            .into_iter()
            .flatten()
            .copied()
            .filter(|id| *id != root_xid)
            .collect();
    }
    let mut out = Vec::new();
    fn walk(nodes: &[X11WindowNode], root_xid: u32, out: &mut Vec<u32>) {
        for node in nodes {
            if node.id != root_xid {
                out.push(node.id);
            }
            walk(&node.children, root_xid, out);
        }
    }
    walk(tree, root_xid, &mut out);
    out
}

/// A window stays selected only after `change_window_attributes` succeeds.
/// A failure leaves it clear, so the next scan tries again.
#[cfg_attr(not(any(test, all(unix, not(target_os = "macos")))), allow(dead_code))]
pub fn x11_selection_sticks(already_selected: bool, attributes_ok: bool) -> bool {
    already_selected || attributes_ok
}

/// What the listener does after the X socket dies.
///
/// One reconnect. A new socket covers a server that came back. A failed
/// connect stays off, so a dead display is not dialed on every frame, and
/// nothing panics.
#[cfg_attr(not(any(test, all(unix, not(target_os = "macos")))), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum X11Link {
    Live,
    Off,
}

/// `reconnected` is whether a fresh `connect` returned a listener.
#[cfg_attr(not(any(test, all(unix, not(target_os = "macos")))), allow(dead_code))]
pub fn x11_link_after_error(reconnected: bool) -> X11Link {
    if reconnected {
        X11Link::Live
    } else {
        X11Link::Off
    }
}

/// Read a menu-key press for one of `windows`. The first entry is the root
/// viewport. Returns that window's id, once.
pub fn poll(frame: &eframe::Frame, windows: &[(usize, &str)]) -> Option<usize> {
    #[cfg(windows)]
    {
        windows_os::poll(frame, windows)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        x11::poll(frame, windows)
    }
    #[cfg(not(any(windows, all(unix, not(target_os = "macos")))))]
    {
        let _ = (frame, windows);
        None
    }
}

#[cfg(windows)]
mod windows_os {
    use super::{windows_keydown, windows_message_is_menu_key};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::collections::HashMap;
    use std::sync::{LazyLock, Mutex};
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumThreadWindows, GetClassNameW, GetWindowTextW, WM_KEYDOWN, WM_NCDESTROY,
    };

    /// Subclass id for this process. Removing the subclass uses the same value.
    const SUBCLASS_ID: usize = 0x4149_464d;

    /// winit's default window class. eframe does not set another.
    const WINIT_CLASS: &str = "Window Class";

    static ATTACHED: LazyLock<Mutex<HashMap<isize, usize>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    static PENDING: Mutex<Option<usize>> = Mutex::new(None);

    pub fn poll(frame: &eframe::Frame, windows: &[(usize, &str)]) -> Option<usize> {
        sync(root_hwnd(frame), windows);
        PENDING.lock().unwrap_or_else(|err| err.into_inner()).take()
    }

    fn root_hwnd(frame: &eframe::Frame) -> Option<HWND> {
        let handle = frame.window_handle().ok()?;
        match handle.as_raw() {
            RawWindowHandle::Win32(window) => Some(window.hwnd.get() as HWND),
            _ => None,
        }
    }

    fn sync(root: Option<HWND>, windows: &[(usize, &str)]) {
        let mut hwnds = thread_windows();
        if let (Some(root), Some((id, _))) = (root, windows.first()) {
            attach(root, *id);
            hwnds.retain(|hwnd| *hwnd != root);
        }
        // eframe 0.29's immediate-viewport callback does not receive a window
        // handle. Child windows are the other winit windows on this thread,
        // matched by the title the app set. Two windows with one title are
        // left unmatched rather than opened on the wrong window.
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

    fn attach(hwnd: HWND, window_id: usize) {
        let key = hwnd as isize;
        {
            let map = ATTACHED.lock().unwrap_or_else(|err| err.into_inner());
            if map.get(&key) == Some(&window_id) {
                return;
            }
        }
        // Safety: `hwnd` is a window of this thread. The subclass calls
        // DefSubclassProc, so winit's procedure still sees every message.
        // The id is the app window id and is only read on the UI thread.
        let ok = unsafe { SetWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID, window_id) };
        if ok != 0 {
            ATTACHED
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .insert(key, window_id);
        }
    }

    fn thread_windows() -> Vec<HWND> {
        let mut found = Vec::new();
        // Safety: EnumThreadWindows calls `enum_proc` synchronously, and
        // `found` lives until it returns. The callback only pushes winit windows.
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
            // Safety: `lparam` is the `Vec` pointer passed to EnumThreadWindows.
            let list = unsafe { &mut *(lparam as *mut Vec<HWND>) };
            list.push(hwnd);
        }
        1
    }

    fn is_winit_class(hwnd: HWND) -> bool {
        let mut buf = [0u16; 64];
        // Safety: `buf` is a valid buffer of that length, including the null.
        let len = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if len <= 0 {
            return false;
        }
        String::from_utf16_lossy(&buf[..len as usize]) == WINIT_CLASS
    }

    fn window_title(hwnd: HWND) -> Option<String> {
        let mut buf = [0u16; 512];
        // Safety: `buf` is a valid buffer of that length, including the null.
        let len = unsafe { GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
        if len <= 0 {
            return None;
        }
        let text = String::from_utf16_lossy(&buf[..len as usize]);
        if text.is_empty() {
            None
        } else {
            Some(text)
        }
    }

    /// `WM_KEYDOWN` for the Menu key records the window. `WM_NCDESTROY` removes
    /// the subclass. `WM_CONTEXTMENU` is forwarded: (-1, -1) is also Shift+F10.
    unsafe extern "system" fn subclass_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        id: usize,
        data: usize,
    ) -> LRESULT {
        if msg == WM_KEYDOWN {
            let parsed = windows_keydown(wparam, lparam);
            if windows_message_is_menu_key(parsed) {
                let mut pending = PENDING.lock().unwrap_or_else(|err| err.into_inner());
                if pending.is_none() {
                    *pending = Some(data);
                }
            }
        } else if msg == WM_NCDESTROY {
            // Safety: this is the subclass installed above, on this window.
            unsafe {
                RemoveWindowSubclass(hwnd, Some(subclass_proc), id);
            }
            ATTACHED
                .lock()
                .unwrap_or_else(|err| err.into_inner())
                .remove(&(hwnd as isize));
        }
        // Safety: required chain. winit's window procedure runs after this.
        unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod x11 {
    use super::{
        x11_autorepeat, x11_client_candidates, x11_client_list_is_usable, x11_keycode_is_menu,
        x11_link_after_error, x11_menu_transition, x11_selection_sticks, X11Link, X11MenuEvent,
        X11WindowNode,
    };
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use std::collections::{HashMap, HashSet};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    use x11rb::connection::Connection;
    use x11rb::errors::{ConnectionError, ReplyError};
    use x11rb::protocol::xproto::{
        AtomEnum, ChangeWindowAttributesAux, ConnectionExt, EventMask, Window,
    };
    use x11rb::protocol::Event;
    use x11rb::rust_connection::RustConnection;

    static STATE: Mutex<Option<Mode>> = Mutex::new(None);

    enum Mode {
        Off,
        // The connection and the keysym table are large. Keep them off the
        // stack of the small `Off` variant.
        Live(Box<Listener>),
    }

    struct Listener {
        conn: RustConnection,
        screen_root: Window,
        pid_atom: u32,
        net_client_list: u32,
        net_wm_name: u32,
        utf8: u32,
        min_keycode: u8,
        keysyms_per: u8,
        keysyms: Vec<u32>,
        /// The Menu key is down. A same-time release+press while this is set
        /// is auto-repeat. The same pair while it is clear is an XTest press.
        held: bool,
        bound: HashMap<Window, usize>,
        selected: HashSet<Window>,
        last_scan: Option<Instant>,
        last_ids: Vec<usize>,
    }

    enum Surface {
        Wayland,
        X(Window),
        Unknown,
    }

    pub fn poll(frame: &eframe::Frame, windows: &[(usize, &str)]) -> Option<usize> {
        let mut state = STATE.lock().unwrap_or_else(|err| err.into_inner());
        if state.is_none() {
            match surface(frame) {
                // The handle is not ready yet. Try again next frame.
                Surface::Unknown => return None,
                // Wayland has no X window for us. Stay off, including when
                // DISPLAY is also set: the handle is a Wayland surface.
                Surface::Wayland => *state = Some(Mode::Off),
                Surface::X(_) => *state = Some(connect().unwrap_or(Mode::Off)),
            }
        }
        let outcome = live_poll(state.as_mut()?, frame, windows);
        match outcome {
            Ok(found) => found,
            // The socket died. One new connection, then off if that fails.
            Err(_) => {
                let fresh = connect();
                *state = Some(match (x11_link_after_error(fresh.is_some()), fresh) {
                    (X11Link::Live, Some(mode)) => mode,
                    _ => Mode::Off,
                });
                None
            }
        }
    }

    fn live_poll(
        mode: &mut Mode,
        frame: &eframe::Frame,
        windows: &[(usize, &str)],
    ) -> Result<Option<usize>, ConnectionError> {
        let Mode::Live(listener) = mode else {
            return Ok(None);
        };
        if let Surface::X(xid) = surface(frame) {
            if let Some((id, _)) = windows.first() {
                listener.bind(xid, *id)?;
            }
            listener.maybe_scan(xid, windows)?;
        }
        listener.drain()
    }

    fn surface(frame: &eframe::Frame) -> Surface {
        let Ok(handle) = frame.window_handle() else {
            return Surface::Unknown;
        };
        match handle.as_raw() {
            RawWindowHandle::Wayland(_) => Surface::Wayland,
            RawWindowHandle::Xlib(window) => match u32::try_from(window.window) {
                Ok(id) => Surface::X(id),
                Err(_) => Surface::Unknown,
            },
            RawWindowHandle::Xcb(window) => Surface::X(window.window.get()),
            _ => Surface::Unknown,
        }
    }

    /// A second X client. Its event mask is OR'd with winit's, so reading this
    /// socket does not take KeyPress away from winit. Sharing winit's connection
    /// would: that socket has one reader.
    fn connect() -> Option<Mode> {
        let (conn, screen) = RustConnection::connect(None).ok()?;
        let screen_root = conn.setup().roots.get(screen)?.root;
        let (min_keycode, keysyms_per, keysyms) = load_keysyms(&conn)?;
        let pid_atom = intern(&conn, b"_NET_WM_PID")?;
        let net_client_list = intern(&conn, b"_NET_CLIENT_LIST")?;
        let net_wm_name = intern(&conn, b"_NET_WM_NAME")?;
        let utf8 = intern(&conn, b"UTF8_STRING")?;
        Some(Mode::Live(Box::new(Listener {
            conn,
            screen_root,
            pid_atom,
            net_client_list,
            net_wm_name,
            utf8,
            min_keycode,
            keysyms_per,
            keysyms,
            held: false,
            bound: HashMap::new(),
            selected: HashSet::new(),
            last_scan: None,
            last_ids: Vec::new(),
        })))
    }

    fn load_keysyms(conn: &RustConnection) -> Option<(u8, u8, Vec<u32>)> {
        let (min, max) = {
            let setup = conn.setup();
            (setup.min_keycode, setup.max_keycode)
        };
        let count = max.saturating_sub(min).saturating_add(1);
        let reply = conn.get_keyboard_mapping(min, count).ok()?.reply().ok()?;
        Some((min, reply.keysyms_per_keycode, reply.keysyms))
    }

    fn intern(conn: &RustConnection, name: &[u8]) -> Option<u32> {
        conn.intern_atom(false, name)
            .ok()?
            .reply()
            .ok()
            .map(|reply| reply.atom)
    }

    impl Listener {
        fn bind(&mut self, window: Window, app_id: usize) -> Result<(), ConnectionError> {
            self.bound.insert(window, app_id);
            if self.selected.contains(&window) {
                return Ok(());
            }
            let mut aux = ChangeWindowAttributesAux::new();
            aux.event_mask =
                Some(EventMask::KEY_PRESS | EventMask::KEY_RELEASE | EventMask::STRUCTURE_NOTIFY);
            let cookie = self.conn.change_window_attributes(window, &aux)?;
            // Remember the window only after the server accepts the mask.
            // A refused request stays out of `selected`, so the next scan
            // sends it again.
            let attributes_ok = match cookie.check() {
                Ok(()) => true,
                Err(ReplyError::X11Error(_)) => false,
                Err(ReplyError::ConnectionError(err)) => return Err(err),
            };
            if x11_selection_sticks(false, attributes_ok) {
                self.selected.insert(window);
            }
            Ok(())
        }

        fn maybe_scan(
            &mut self,
            root_xid: Window,
            windows: &[(usize, &str)],
        ) -> Result<(), ConnectionError> {
            if windows.len() < 2 {
                return Ok(());
            }
            let ids: Vec<usize> = windows.iter().map(|(id, _)| *id).collect();
            let due = self
                .last_scan
                .is_none_or(|at| at.elapsed() >= Duration::from_secs(1));
            if ids == self.last_ids && !due {
                return Ok(());
            }
            self.last_ids = ids;
            self.last_scan = Some(Instant::now());
            self.scan(root_xid, windows)
        }

        fn scan(
            &mut self,
            root_xid: Window,
            windows: &[(usize, &str)],
        ) -> Result<(), ConnectionError> {
            let candidates = self.candidate_windows(root_xid)?;
            let mine = self.our_windows(root_xid, &candidates);
            for (id, title) in windows.iter().skip(1) {
                if title.is_empty() {
                    continue;
                }
                let mut hits = mine
                    .iter()
                    .filter(|(_, name)| name == *title)
                    .map(|(window, _)| *window);
                let Some(window) = hits.next() else {
                    continue;
                };
                if hits.next().is_some() {
                    continue;
                }
                self.bind(window, *id)?;
            }
            Ok(())
        }

        /// `_NET_CLIENT_LIST` first: those are the real clients, not the
        /// frame the window manager put under the root. No usable list means
        /// walk every descendant, so the client under that frame is still found.
        fn candidate_windows(&self, root_xid: Window) -> Result<Vec<Window>, ConnectionError> {
            let listed = self.read_client_list()?;
            if x11_client_list_is_usable(root_xid, listed.as_deref()) {
                return Ok(x11_client_candidates(root_xid, listed.as_deref(), &[]));
            }
            let mut seen = HashSet::new();
            let tree = self.read_descendants(self.screen_root, &mut seen)?;
            Ok(x11_client_candidates(root_xid, None, &tree))
        }

        /// `None` when the root has no client list. `Some` is the raw ids,
        /// which may be empty.
        fn read_client_list(&self) -> Result<Option<Vec<Window>>, ConnectionError> {
            let reply = match self.conn.get_property(
                false,
                self.screen_root,
                self.net_client_list,
                0u32,
                0,
                4096,
            ) {
                Ok(cookie) => match cookie.reply() {
                    Ok(reply) => reply,
                    Err(ReplyError::ConnectionError(err)) => return Err(err),
                    Err(ReplyError::X11Error(_)) => return Ok(None),
                },
                Err(err) => return Err(err),
            };
            if reply.format != 32 || reply.value.is_empty() {
                return Ok(None);
            }
            let ids = reply
                .value
                .chunks_exact(4)
                .filter_map(|bytes| bytes.try_into().ok())
                .map(u32::from_ne_bytes)
                .collect();
            Ok(Some(ids))
        }

        fn read_descendants(
            &self,
            window: Window,
            seen: &mut HashSet<Window>,
        ) -> Result<Vec<X11WindowNode>, ConnectionError> {
            if !seen.insert(window) {
                return Ok(Vec::new());
            }
            let reply = match self.conn.query_tree(window) {
                Ok(cookie) => match cookie.reply() {
                    Ok(reply) => reply,
                    Err(ReplyError::ConnectionError(err)) => return Err(err),
                    Err(ReplyError::X11Error(_)) => return Ok(Vec::new()),
                },
                Err(err) => return Err(err),
            };
            let mut nodes = Vec::with_capacity(reply.children.len());
            for child in reply.children {
                let children = self.read_descendants(child, seen)?;
                nodes.push(X11WindowNode {
                    id: child,
                    children,
                });
            }
            Ok(nodes)
        }

        fn our_windows(&self, root_xid: Window, children: &[Window]) -> Vec<(Window, String)> {
            let pid = std::process::id();
            children
                .iter()
                .filter_map(|window| {
                    if *window == root_xid || self.pid_of(*window) != Some(pid) {
                        return None;
                    }
                    self.title_of(*window).map(|title| (*window, title))
                })
                .collect()
        }

        fn pid_of(&self, window: Window) -> Option<u32> {
            let reply = self
                .conn
                .get_property(false, window, self.pid_atom, AtomEnum::CARDINAL, 0, 1)
                .ok()?
                .reply()
                .ok()?;
            if reply.format != 32 || reply.value.len() < 4 {
                return None;
            }
            let bytes = reply.value[..4].try_into().ok()?;
            Some(u32::from_ne_bytes(bytes))
        }

        fn title_of(&self, window: Window) -> Option<String> {
            self.prop_string(window, self.net_wm_name, self.utf8)
                .or_else(|| {
                    self.prop_string(window, AtomEnum::WM_NAME.into(), AtomEnum::STRING.into())
                })
        }

        fn prop_string(&self, window: Window, property: u32, type_: u32) -> Option<String> {
            let reply = self
                .conn
                .get_property(false, window, property, type_, 0, 1024)
                .ok()?
                .reply()
                .ok()?;
            if reply.value.is_empty() {
                return None;
            }
            let end = reply
                .value
                .iter()
                .position(|byte| *byte == 0)
                .unwrap_or(reply.value.len());
            let text = String::from_utf8_lossy(&reply.value[..end])
                .trim()
                .to_string();
            if text.is_empty() {
                None
            } else {
                Some(text)
            }
        }

        fn drain(&mut self) -> Result<Option<usize>, ConnectionError> {
            let mut found = None;
            loop {
                match self.conn.poll_for_event() {
                    Ok(Some(event)) => {
                        if let Some(id) = self.handle(event)? {
                            found.get_or_insert(id);
                        }
                    }
                    Ok(None) => return Ok(found),
                    Err(err) => return Err(err),
                }
            }
        }

        fn handle(&mut self, event: Event) -> Result<Option<usize>, ConnectionError> {
            match event {
                Event::KeyPress(press) => Ok(self.press(press.detail, press.event)),
                Event::KeyRelease(release) if self.is_menu_code(release.detail) => {
                    self.release(release.detail, release.time)
                }
                Event::MappingNotify(_) => {
                    if let Some((min, per, syms)) = load_keysyms(&self.conn) {
                        self.min_keycode = min;
                        self.keysyms_per = per;
                        self.keysyms = syms;
                    }
                    Ok(None)
                }
                Event::DestroyNotify(gone) => {
                    self.bound.remove(&gone.window);
                    self.selected.remove(&gone.window);
                    Ok(None)
                }
                _ => Ok(None),
            }
        }

        /// A KeyRelease of the Menu key. A same-time KeyPress after it is
        /// either auto-repeat or the XTest form of the first press.
        fn release(&mut self, code: u8, time: u32) -> Result<Option<usize>, ConnectionError> {
            match self.conn.poll_for_event() {
                Ok(Some(Event::KeyPress(press)))
                    if x11_autorepeat(code, time, press.detail, press.time) =>
                {
                    Ok(self.transition(X11MenuEvent::RepeatPair, press.event))
                }
                Ok(Some(next)) => {
                    let (held, _) = x11_menu_transition(self.held, X11MenuEvent::Release);
                    self.held = held;
                    self.handle(next)
                }
                Ok(None) => {
                    let (held, _) = x11_menu_transition(self.held, X11MenuEvent::Release);
                    self.held = held;
                    Ok(None)
                }
                Err(err) => Err(err),
            }
        }

        fn press(&mut self, code: u8, window: Window) -> Option<usize> {
            if !self.is_menu_code(code) {
                return None;
            }
            self.transition(X11MenuEvent::Press, window)
        }

        fn transition(&mut self, event: X11MenuEvent, window: Window) -> Option<usize> {
            let (held, open) = x11_menu_transition(self.held, event);
            self.held = held;
            if open {
                self.bound.get(&window).copied()
            } else {
                None
            }
        }

        fn is_menu_code(&self, code: u8) -> bool {
            x11_keycode_is_menu(code, self.min_keycode, self.keysyms_per, &self.keysyms)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        context_menu_from_keyboard, windows_context_menu, windows_keydown,
        windows_message_is_menu_key, x11_autorepeat, x11_client_candidates,
        x11_client_list_is_usable, x11_keycode_is_menu, x11_keysym_is_menu, x11_link_after_error,
        x11_menu_transition, x11_selection_sticks, WindowsMessage, X11Link, X11MenuEvent,
        X11WindowNode, CONTEXT_MENU_KEYBOARD_COORD, VK_APPS, XK_MENU,
    };

    #[test]
    fn the_apps_key_is_a_menu_key_and_a_repeat_is_not() {
        let press = windows_keydown(VK_APPS as usize, 0);
        assert!(windows_message_is_menu_key(press));
        let repeat = windows_keydown(VK_APPS as usize, 1 << 30);
        assert!(!windows_message_is_menu_key(repeat));
        // VK_MENU is Alt.
        let alt = windows_keydown(0x12, 0);
        assert!(!windows_message_is_menu_key(alt));
    }

    #[test]
    fn a_keyboard_context_menu_is_minus_one_and_is_not_a_second_menu_key() {
        assert!(context_menu_from_keyboard(
            CONTEXT_MENU_KEYBOARD_COORD,
            CONTEXT_MENU_KEYBOARD_COORD
        ));
        assert!(!context_menu_from_keyboard(10, 20));
        let keyboard = windows_context_menu(-1);
        assert_eq!(
            keyboard,
            WindowsMessage::ContextMenu {
                x: CONTEXT_MENU_KEYBOARD_COORD,
                y: CONTEXT_MENU_KEYBOARD_COORD
            }
        );
        assert!(
            !windows_message_is_menu_key(keyboard),
            "Shift+F10 also sends this message"
        );
        let click = windows_context_menu(10 | (20 << 16));
        assert_eq!(click, WindowsMessage::ContextMenu { x: 10, y: 20 });
        assert!(!windows_message_is_menu_key(click));
    }

    #[test]
    fn the_menu_keysym_matches_only_xk_menu() {
        assert!(x11_keysym_is_menu(XK_MENU));
        assert!(!x11_keysym_is_menu(0xff1b));
        // min 8, two keysyms per keycode. Keycode 10 is the third group.
        let keysyms = [0, 0, 0, 0, XK_MENU, 0];
        assert!(x11_keycode_is_menu(10, 8, 2, &keysyms));
        assert!(!x11_keycode_is_menu(8, 8, 2, &keysyms));
        assert!(!x11_keycode_is_menu(7, 8, 2, &keysyms));
        assert!(!x11_keycode_is_menu(10, 8, 0, &keysyms));
    }

    #[test]
    fn an_x11_repeat_is_the_same_keycode_at_the_same_time() {
        assert!(x11_autorepeat(38, 10, 38, 10));
        assert!(!x11_autorepeat(38, 10, 38, 11));
        assert!(!x11_autorepeat(38, 10, 39, 10));
    }

    #[test]
    fn an_xtest_press_is_a_repeat_pair_while_the_key_is_up() {
        let (down, open) = x11_menu_transition(false, X11MenuEvent::RepeatPair);
        assert!(down && open);
        let (down, open) = x11_menu_transition(true, X11MenuEvent::RepeatPair);
        assert!(down && !open);
        let (down, open) = x11_menu_transition(true, X11MenuEvent::Press);
        assert!(down && open);
        let (down, open) = x11_menu_transition(true, X11MenuEvent::Release);
        assert!(!down && !open);
    }

    /// A window manager puts a frame under the root and the real window under
    /// the frame. The frame has no pid. The root's children are only the frame.
    #[test]
    fn a_client_under_a_frame_is_a_menu_window() {
        let root = 1;
        let frame = 2;
        let client = 3;
        let tree = vec![X11WindowNode {
            id: frame,
            children: vec![X11WindowNode {
                id: client,
                children: vec![],
            }],
        }];
        let root_children: Vec<u32> = tree.iter().map(|node| node.id).collect();
        assert_eq!(root_children, vec![frame]);
        let walked = x11_client_candidates(root, None, &tree);
        assert!(
            walked.contains(&client),
            "the client under the frame was missed"
        );
        assert!(x11_client_list_is_usable(root, Some(&[client])));
        assert_eq!(
            x11_client_candidates(root, Some(&[client]), &tree),
            vec![client]
        );
        assert!(!x11_client_list_is_usable(root, Some(&[])));
        assert!(x11_client_candidates(root, Some(&[]), &tree).contains(&client));
    }

    #[test]
    fn a_failed_select_is_not_remembered() {
        assert!(!x11_selection_sticks(false, false));
        assert!(x11_selection_sticks(false, true));
        assert!(x11_selection_sticks(true, false));
    }

    #[test]
    fn a_dead_x_connection_reconnects_once_or_turns_off() {
        assert_eq!(x11_link_after_error(true), X11Link::Live);
        assert_eq!(x11_link_after_error(false), X11Link::Off);
    }
}
