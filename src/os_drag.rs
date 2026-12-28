//! Drag files out of the window.
//!
//! X11 uses the Xdnd messages a file manager already understands. Windows
//! calls `DoDragDrop` and offers Copy, Move, and Link together, so Explorer
//! picks from the keys. A session with `WAYLAND_DISPLAY` set is treated as
//! Wayland: this process cannot see its own `wl_surface` from a second
//! client, so a drag that leaves the window stays inside the app.

use crate::file_drag::Effect;
use std::path::PathBuf;

/// Serializes the Xdnd tests. The exclusive lock is the same `flock` the
/// earlier tests already used; holding the file keeps it until the test ends.
#[cfg(all(test, unix, not(target_os = "macos")))]
pub(crate) fn xdnd_test_lock() -> std::fs::File {
    use std::os::unix::io::AsRawFd;
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open("/tmp/aifm-xdnd-test.lock")
        .unwrap();
    let rc = unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) };
    assert_eq!(rc, 0, "the xdnd test lock failed");
    lock
}

/// The Xdnd action atom for `effect`.
pub fn action_name(effect: Effect) -> &'static str {
    match effect {
        Effect::Copy => "XdndActionCopy",
        Effect::Move => "XdndActionMove",
        Effect::Link => "XdndActionLink",
    }
}

/// `XdndEnter` data. `types` are the first three target atoms, or 0.
pub fn enter_data(source: u32, types: [u32; 3]) -> [u32; 5] {
    let version = 5u32 << 24;
    [source, version, types[0], types[1], types[2]]
}

/// `XdndPosition` data. Coordinates are root-window pixels.
pub fn position_data(source: u32, x: i16, y: i16, time: u32, action: u32) -> [u32; 5] {
    let point = ((x as u32) << 16) | (y as u16 as u32);
    [source, 0, point, time, action]
}

/// `XdndDrop` data.
pub fn drop_data(source: u32, time: u32) -> [u32; 5] {
    [source, 0, time, 0, 0]
}

/// What the drag thread does after the button comes up.
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DragTail {
    /// `XdndDrop` was sent. Keep answering until the target has the list.
    WaitForDrop,
    /// No drop. Finish an INCR transfer that already started, then return.
    FinishIncr,
    /// Nothing to wait for.
    Done,
}

#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn drag_tail(dropped: bool, incr_busy: bool) -> DragTail {
    if dropped {
        DragTail::WaitForDrop
    } else if incr_busy {
        DragTail::FinishIncr
    } else {
        DragTail::Done
    }
}

/// Whether the post-gesture wait can end. Only the time limits end it.
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn drag_tail_finished(
    tail: DragTail,
    incr_busy: bool,
    elapsed: std::time::Duration,
    since_answer: Option<std::time::Duration>,
) -> bool {
    if matches!(tail, DragTail::Done) {
        return true;
    }
    if incr_busy {
        return elapsed > std::time::Duration::from_secs(30);
    }
    match tail {
        DragTail::WaitForDrop => {
            since_answer.is_some_and(|age| age > std::time::Duration::from_millis(250))
                || (since_answer.is_none() && elapsed > std::time::Duration::from_secs(5))
        }
        DragTail::FinishIncr | DragTail::Done => true,
    }
}

/// What [`offer`] did with the gesture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offered {
    /// `DoDragDrop` returned. The gesture is over, even if Explorer cancelled it.
    Finished,
    /// An X11 drag is running on another thread.
    Running,
    /// Nothing was started.
    Skipped,
}

#[cfg(test)]
thread_local! {
    static OFFER_OVERRIDE: std::cell::Cell<Option<Offered>> = const { std::cell::Cell::new(None) };
    static OFFER_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The next [`offer`] returns `next` and does not start a real drag.
/// `None` clears the override. Tests only.
#[cfg(test)]
pub fn force_next_offer(next: Option<Offered>) {
    OFFER_OVERRIDE.with(|slot| slot.set(next));
}

/// How many times [`offer`] was entered on this thread.
#[cfg(test)]
pub fn offer_calls() -> usize {
    OFFER_CALLS.with(|slot| slot.get())
}

/// Zero the per-thread offer count.
#[cfg(test)]
pub fn reset_offer_calls() {
    OFFER_CALLS.with(|slot| slot.set(0));
}

fn drag_generation() -> &'static std::sync::atomic::AtomicU64 {
    static GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    &GEN
}

fn log_offer(phase: &str, paths: &[PathBuf], effect: Effect, bump: bool) {
    if !crate::diag::enabled() {
        return;
    }
    let gen = if bump {
        drag_generation().fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
    } else {
        drag_generation().load(std::sync::atomic::Ordering::Relaxed)
    };
    let count = paths.len();
    let effect = format!("{effect:?}");
    let phase = phase.to_string();
    crate::diag::record_on_change(&format!("drag_offer {gen} {phase}"), move || {
        format!("drag_offer gen={gen} phase={phase} paths={count} effect={effect}")
    });
}

#[cfg(all(unix, not(target_os = "macos")))]
static OFFERED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The first XdndAware window from the leaf toward the root.
pub fn pick_xdnd_target(leaf_to_root: &[(u32, bool)]) -> Option<u32> {
    leaf_to_root
        .iter()
        .find(|(_, aware)| *aware)
        .map(|(id, _)| *id)
}

/// Wayland (`WAYLAND_DISPLAY` set) does not start an Xdnd offer. X11 needs
/// `DISPLAY`. Empty path lists are skipped on every unix session.
pub fn skip_unix_offer(
    wayland: Option<&std::ffi::OsStr>,
    display: Option<&std::ffi::OsStr>,
    paths_empty: bool,
) -> bool {
    paths_empty || wayland.is_some() || display.is_none()
}

/// Start one drag for `paths`. A second call while that drag is running
/// does nothing. The next drag can start after the session ends and the
/// running offer is released.
///
/// Windows returns [`Offered::Finished`] when `DoDragDrop` returns. The call
/// is synchronous, and Explorer keeps its own copy/move rule: the `effect`
/// hint is not advertised as a preferred drop effect. X11 returns
/// [`Offered::Running`] and uses `effect` as the action atom.
pub fn offer(paths: Vec<PathBuf>, effect: Effect) -> Offered {
    #[cfg(test)]
    {
        OFFER_CALLS.with(|slot| slot.set(slot.get() + 1));
        if let Some(forced) = OFFER_OVERRIDE.with(|slot| slot.take()) {
            return forced;
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if skip_unix_offer(
            std::env::var_os("WAYLAND_DISPLAY").as_deref(),
            std::env::var_os("DISPLAY").as_deref(),
            paths.is_empty(),
        ) {
            log_offer("skip", &paths, effect, false);
            return Offered::Skipped;
        }
        // Check the encoded length before the worker starts, so the status
        // line can read the notice on this frame. The worker must not take it.
        if crate::os_clipboard::encode_uri_list(&paths).len() > crate::x11_incr::SELECTION_CAP {
            crate::x11_incr::refuse_over_cap();
            log_offer("skip", &paths, effect, false);
            return Offered::Skipped;
        }
        if OFFERED.swap(true, std::sync::atomic::Ordering::SeqCst) {
            log_offer("skip", &paths, effect, false);
            return Offered::Skipped;
        }
        log_offer("begin", &paths, effect, true);
        std::thread::spawn(move || {
            if let Err(err) = session(&paths, effect) {
                eprintln!("ai-file-manager: x11 drag: {err}");
            }
            OFFERED.store(false, std::sync::atomic::Ordering::SeqCst);
        });
        Offered::Running
    }
    #[cfg(windows)]
    {
        if paths.is_empty() {
            log_offer("skip", &paths, effect, false);
            return Offered::Skipped;
        }
        log_offer("begin", &paths, effect, true);
        let finished = crate::ole_drag::start(&paths);
        log_offer("end", &paths, effect, false);
        if finished {
            Offered::Finished
        } else {
            Offered::Skipped
        }
    }
    #[cfg(not(any(windows, all(unix, not(target_os = "macos")))))]
    {
        let _ = effect;
        log_offer("skip", &paths, effect, false);
        Offered::Skipped
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
struct PointerSample {
    root_x: i16,
    root_y: i16,
    button_down: bool,
}

#[cfg(all(unix, not(target_os = "macos")))]
fn read_pointer(
    conn: &x11rb::rust_connection::RustConnection,
    root: u32,
) -> Result<PointerSample, String> {
    use x11rb::protocol::xproto::ConnectionExt;
    let pointer = conn
        .query_pointer(root)
        .map_err(|err| err.to_string())?
        .reply()
        .map_err(|err| err.to_string())?;
    Ok(PointerSample {
        root_x: pointer.root_x,
        root_y: pointer.root_y,
        button_down: pointer
            .mask
            .contains(x11rb::protocol::xproto::KeyButMask::BUTTON1),
    })
}

#[cfg(all(unix, not(target_os = "macos")))]
fn session(paths: &[PathBuf], effect: Effect) -> Result<(), String> {
    session_loop(paths, effect, read_pointer)
}

/// The Xdnd session. `pointer` is the live `query_pointer` in production.
/// Tests pass the same loop a point inside the target and a button bit,
/// because this client cannot press the real button or rely on the
/// desktop pointer.
#[cfg(all(unix, not(target_os = "macos")))]
fn session_loop(
    paths: &[PathBuf],
    effect: Effect,
    mut pointer: impl FnMut(
        &x11rb::rust_connection::RustConnection,
        u32,
    ) -> Result<PointerSample, String>,
) -> Result<(), String> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt, CreateWindowAux, WindowClass};
    let (conn, screen) =
        x11rb::rust_connection::RustConnection::connect(None).map_err(|err| err.to_string())?;
    let source = conn.generate_id().map_err(|err| err.to_string())?;
    let root = conn.setup().roots[screen].root;
    conn.create_window(
        x11rb::COPY_DEPTH_FROM_PARENT,
        source,
        root,
        0,
        0,
        1,
        1,
        0,
        WindowClass::INPUT_OUTPUT,
        x11rb::COPY_FROM_PARENT,
        &CreateWindowAux::new(),
    )
    .map_err(|err| err.to_string())?
    .check()
    .map_err(|err| err.to_string())?;
    let atom = |name: &str| -> Result<u32, String> {
        Ok(conn
            .intern_atom(false, name.as_bytes())
            .map_err(|err| err.to_string())?
            .reply()
            .map_err(|err| err.to_string())?
            .atom)
    };
    let enter = atom("XdndEnter")?;
    let position = atom("XdndPosition")?;
    let drop = atom("XdndDrop")?;
    let leave = atom("XdndLeave")?;
    let aware = atom("XdndAware")?;
    let selection = atom("XdndSelection")?;
    let action = atom(action_name(effect))?;
    let uri = atom("text/uri-list")?;
    let gnome = atom("x-special/gnome-copied-files")?;
    let targets = atom("TARGETS")?;
    let types = [uri, gnome, 0];
    let files = crate::file_clipboard::ClipboardFiles {
        paths: paths.to_vec(),
        op: if effect == Effect::Move {
            crate::file_clipboard::ClipboardOp::Cut
        } else {
            crate::file_clipboard::ClipboardOp::Copy
        },
        rejected: 0,
    };
    let listed = crate::os_clipboard::encode_uri_list(&files.paths);
    if listed.len() > crate::x11_incr::SELECTION_CAP {
        crate::x11_incr::refuse_over_cap();
        return Err("the file list is larger than 16 MiB".into());
    }
    conn.set_selection_owner(source, selection, x11rb::CURRENT_TIME)
        .map_err(|err| err.to_string())?;
    let mut incr = crate::x11_incr::IncrOut::default();
    let mut current: Option<u32> = None;
    let mut dropped = false;
    for _ in 0..200 {
        // The X server's button bit is the release. Another window can
        // report the egui button as up while this drag is still held, so
        // that report must not drop or leave.
        let sample = pointer(&conn, root)?;
        if !sample.button_down {
            if let Some(target) = current.take() {
                send_client(&conn, target, drop, drop_data(source, 0))?;
                dropped = true;
            }
            break;
        }
        let target = window_at(&conn, root, sample.root_x, sample.root_y, aware)?;
        if target != current {
            if let Some(old) = current.take() {
                send_client(&conn, old, leave, [source, 0, 0, 0, 0])?;
            }
            if let Some(target) = target {
                if target != source {
                    send_client(&conn, target, enter, enter_data(source, types))?;
                    current = Some(target);
                }
            }
        }
        if let Some(target) = current {
            send_client(
                &conn,
                target,
                position,
                position_data(source, sample.root_x, sample.root_y, 0, action),
            )?;
        }
        let _ = answer_selection(&conn, &files, targets, gnome, uri, &mut incr)?;
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    // Wait for the selection only after `XdndDrop` was sent. A release
    // with no target finishes any INCR already started and returns, so
    // the next drag is not left `Skipped`. The wait ends on its time
    // limit, not on a later frame that thinks the button is up.
    let tail = drag_tail(dropped, incr.busy());
    if !matches!(tail, DragTail::Done) {
        let began = std::time::Instant::now();
        let mut last_answer: Option<std::time::Instant> = None;
        loop {
            if answer_selection(&conn, &files, targets, gnome, uri, &mut incr)? {
                last_answer = Some(std::time::Instant::now());
            }
            let since_answer = last_answer.map(|at| at.elapsed());
            if drag_tail_finished(tail, incr.busy(), began.elapsed(), since_answer) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
    let _ = conn;
    Ok(())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn window_at(
    conn: &x11rb::rust_connection::RustConnection,
    root: u32,
    x: i16,
    y: i16,
    aware: u32,
) -> Result<Option<u32>, String> {
    use x11rb::protocol::xproto::ConnectionExt;
    let mut window = root;
    let mut child = conn
        .translate_coordinates(root, root, x, y)
        .map_err(|err| err.to_string())?
        .reply()
        .map_err(|err| err.to_string())?
        .child;
    while child != 0 {
        window = child;
        let next = conn
            .translate_coordinates(root, window, x, y)
            .map_err(|err| err.to_string())?
            .reply()
            .map_err(|err| err.to_string())?;
        if next.child == 0 || next.child == window {
            break;
        }
        child = next.child;
    }
    if window == root {
        return Ok(None);
    }
    let leaf = window;
    let mut chain = Vec::new();
    let mut cursor = leaf;
    while cursor != 0 && cursor != root {
        chain.push((cursor, property_present(conn, cursor, aware)?));
        let parent = conn
            .query_tree(cursor)
            .map_err(|err| err.to_string())?
            .reply()
            .map_err(|err| err.to_string())?
            .parent;
        if parent == cursor {
            break;
        }
        cursor = parent;
    }
    Ok(pick_xdnd_target(&chain))
}

#[cfg(all(unix, not(target_os = "macos")))]
fn property_present(
    conn: &x11rb::rust_connection::RustConnection,
    window: u32,
    aware: u32,
) -> Result<bool, String> {
    use x11rb::protocol::xproto::ConnectionExt;
    let reply = conn
        .get_property(
            false,
            window,
            aware,
            x11rb::protocol::xproto::AtomEnum::ANY,
            0,
            4,
        )
        .map_err(|err| err.to_string())?
        .reply()
        .map_err(|err| err.to_string())?;
    Ok(reply.value_len != 0)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn answer_selection(
    conn: &x11rb::rust_connection::RustConnection,
    files: &crate::file_clipboard::ClipboardFiles,
    targets: u32,
    gnome: u32,
    uri: u32,
    incr: &mut crate::x11_incr::IncrOut,
) -> Result<bool, String> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt, PropMode, SelectionNotifyEvent};
    use x11rb::protocol::Event;
    let events = crate::x11_incr::take_property_events(conn, incr)?;
    let mut answered = false;
    for event in events {
        let Event::SelectionRequest(request) = event else {
            continue;
        };
        answered = true;
        let property = if request.property == 0 {
            request.target
        } else {
            request.property
        };
        let mut offered = false;
        if request.target == targets {
            let atoms = [targets, gnome, uri];
            let mut bytes = Vec::new();
            for atom in atoms {
                bytes.extend_from_slice(&atom.to_ne_bytes());
            }
            conn.change_property(
                PropMode::REPLACE,
                request.requestor,
                property,
                x11rb::protocol::xproto::AtomEnum::ATOM,
                32,
                3,
                &bytes,
            )
            .map_err(|err| err.to_string())?;
            offered = true;
        } else if let Some(name) = selection_name(request.target, gnome, uri) {
            if let Some(payload) = crate::os_clipboard::answer_target(name, files) {
                offered = incr.put(
                    conn,
                    request.requestor,
                    property,
                    request.target,
                    &payload,
                    true,
                )?;
            }
        }
        let notify = SelectionNotifyEvent {
            response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: request.time,
            requestor: request.requestor,
            selection: request.selection,
            target: request.target,
            property: if offered { property } else { 0 },
        };
        conn.send_event(
            false,
            request.requestor,
            x11rb::protocol::xproto::EventMask::NO_EVENT,
            notify,
        )
        .map_err(|err| err.to_string())?;
        conn.flush().map_err(|err| err.to_string())?;
    }
    Ok(answered)
}

#[cfg(all(unix, not(target_os = "macos")))]
fn selection_name(atom: u32, gnome: u32, uri: u32) -> Option<&'static str> {
    if atom == gnome {
        Some("x-special/gnome-copied-files")
    } else if atom == uri {
        Some("text/uri-list")
    } else {
        None
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn send_client(
    conn: &x11rb::rust_connection::RustConnection,
    window: u32,
    kind: u32,
    data: [u32; 5],
) -> Result<(), String> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ClientMessageEvent, ConnectionExt};
    let event = ClientMessageEvent::new(32, window, kind, data);
    conn.send_event(
        false,
        window,
        x11rb::protocol::xproto::EventMask::NO_EVENT,
        event,
    )
    .map_err(|err| err.to_string())?;
    conn.flush().map_err(|err| err.to_string())?;
    Ok(())
}

/// Send `XdndPosition` to `window` and return the action atom it carries.
/// The test builds its own window and reads the message back.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn send_position_for_test(window: u32, effect: Effect) -> Result<u32, String> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::ConnectionExt;
    let (conn, _) =
        x11rb::rust_connection::RustConnection::connect(None).map_err(|err| err.to_string())?;
    let source = conn.generate_id().map_err(|err| err.to_string())?;
    let atom = |name: &str| -> Result<u32, String> {
        Ok(conn
            .intern_atom(false, name.as_bytes())
            .map_err(|err| err.to_string())?
            .reply()
            .map_err(|err| err.to_string())?
            .atom)
    };
    let position = atom("XdndPosition")?;
    let action = atom(action_name(effect))?;
    let event = x11rb::protocol::xproto::ClientMessageEvent::new(
        32,
        window,
        position,
        position_data(source, 1, 2, 0, action),
    );
    // Closing this connection right after a flush drops the send on Xvfb:
    // the position never arrives, and waiting on the receiver cannot
    // bring it back. The round trip returns only after the server has
    // delivered the event.
    conn.send_event(
        false,
        window,
        x11rb::protocol::xproto::EventMask::NO_EVENT,
        event,
    )
    .map_err(|err| err.to_string())?
    .check()
    .map_err(|err| err.to_string())?;
    Ok(action)
}

/// Read a selection, including an INCR transfer.
///
/// ICCCM INCR: the owner first stores a property of type `INCR` (format 32,
/// the byte length). The requestor deletes that property. The owner then
/// writes chunks, and an empty property ends the transfer. Each chunk is
/// deleted by the requestor, which is the signal for the next chunk.
///
/// This reads on a connection this process opened. The app window belongs to
/// winit, and a second X client does not receive that window's `ClientMessage`
/// events, so a drop onto the live window still arrives through winit.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn read_selection_bytes(
    conn: &x11rb::rust_connection::RustConnection,
    window: u32,
    selection: u32,
    target: u32,
    property: u32,
) -> Result<Vec<u8>, String> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt, Property};
    conn.convert_selection(window, selection, target, property, x11rb::CURRENT_TIME)
        .map_err(|err| err.to_string())?;
    conn.flush().map_err(|err| err.to_string())?;
    let incr = intern(conn, b"INCR")?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    let notify = wait_selection(conn, window, deadline)?;
    if notify.property == 0 {
        return Ok(Vec::new());
    }
    let first = read_property(conn, window, property, 1_000_000, SELECTION_CAP)?;
    if first.0 != incr {
        return Ok(first.1);
    }
    let mut out = Vec::new();
    for _ in 0..10_000 {
        let state = wait_property(conn, window, property, deadline)?;
        if state != Property::NEW_VALUE {
            continue;
        }
        let (_ty, chunk) = read_property(conn, window, property, 1_000_000, SELECTION_CAP)?;
        if chunk.is_empty() {
            return Ok(out);
        }
        extend_capped(&mut out, &chunk, SELECTION_CAP)?;
    }
    Err("INCR selection did not end".into())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn intern(conn: &x11rb::rust_connection::RustConnection, name: &[u8]) -> Result<u32, String> {
    use x11rb::protocol::xproto::ConnectionExt;
    conn.intern_atom(false, name)
        .map_err(|err| err.to_string())?
        .reply()
        .map(|reply| reply.atom)
        .map_err(|err| err.to_string())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn wait_selection(
    conn: &x11rb::rust_connection::RustConnection,
    window: u32,
    deadline: std::time::Instant,
) -> Result<x11rb::protocol::xproto::SelectionNotifyEvent, String> {
    use x11rb::connection::Connection;
    use x11rb::protocol::Event;
    while std::time::Instant::now() < deadline {
        match conn.poll_for_event().map_err(|err| err.to_string())? {
            Some(Event::SelectionNotify(notify)) if notify.requestor == window => {
                return Ok(notify)
            }
            Some(_) => {}
            None => std::thread::sleep(std::time::Duration::from_millis(5)),
        }
    }
    Err("selection was not delivered".into())
}

#[cfg(all(unix, not(target_os = "macos")))]
fn wait_property(
    conn: &x11rb::rust_connection::RustConnection,
    window: u32,
    property: u32,
    deadline: std::time::Instant,
) -> Result<x11rb::protocol::xproto::Property, String> {
    use x11rb::connection::Connection;
    use x11rb::protocol::Event;
    while std::time::Instant::now() < deadline {
        match conn.poll_for_event().map_err(|err| err.to_string())? {
            Some(Event::PropertyNotify(ev)) if ev.window == window && ev.atom == property => {
                return Ok(ev.state);
            }
            Some(_) => {}
            None => std::thread::sleep(std::time::Duration::from_millis(5)),
        }
    }
    Err("INCR chunk was not delivered".into())
}

/// How many 4-byte units a property read of `got` bytes moves `long_offset`.
/// X11 counts that offset in 32-bit units. A short fragment of 1–3 bytes still
/// occupies one unit; only a read of nothing stays put.
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn property_units(got: usize) -> u32 {
    u32::try_from(got.div_ceil(4)).unwrap_or(u32::MAX)
}

/// The next `long_offset`, or `None` when `bytes_after` says the property is
/// finished. `Err` when bytes remain and this read moved the window by nothing.
#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn next_property_offset(offset: u32, got: usize, bytes_after: u32) -> Result<Option<u32>, ()> {
    if bytes_after == 0 {
        return Ok(None);
    }
    let step = property_units(got);
    if step == 0 {
        return Err(());
    }
    Ok(Some(offset.saturating_add(step)))
}

/// URI lists are small. A selection past this is refused instead of kept short.
#[cfg(all(unix, not(target_os = "macos")))]
const SELECTION_CAP: usize = 16 * 1024 * 1024;

#[cfg(any(test, all(unix, not(target_os = "macos"))))]
fn extend_capped(out: &mut Vec<u8>, chunk: &[u8], cap: usize) -> Result<(), String> {
    if out.len().saturating_add(chunk.len()) > cap {
        return Err("selection is too large".into());
    }
    out.extend_from_slice(chunk);
    Ok(())
}

/// The whole property. `units` is one `GetProperty` window, in 4-byte units.
///
/// `delete` true drops the property even when `bytes_after` says bytes were
/// left unread, so this reads with `delete` false until `bytes_after` is 0
/// and only then deletes. Crossing `cap` is an error, not a short `Ok`.
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn read_property(
    conn: &x11rb::rust_connection::RustConnection,
    window: u32,
    property: u32,
    units: u32,
    cap: usize,
) -> Result<(u32, Vec<u8>), String> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::ConnectionExt;
    let units = units.max(1);
    let mut out = Vec::new();
    let mut offset = 0u32;
    let mut ty = 0u32;
    loop {
        let reply = conn
            .get_property(
                false,
                window,
                property,
                x11rb::protocol::xproto::AtomEnum::ANY,
                offset,
                units,
            )
            .map_err(|err| err.to_string())?
            .reply()
            .map_err(|err| err.to_string())?;
        if ty == 0 {
            ty = reply.type_;
        }
        if let Err(err) = extend_capped(&mut out, &reply.value, cap) {
            let _ = conn.delete_property(window, property);
            let _ = conn.flush();
            return Err(err);
        }
        match next_property_offset(offset, reply.value.len(), reply.bytes_after) {
            Ok(None) => break,
            Ok(Some(next)) => offset = next,
            Err(()) => {
                let _ = conn.delete_property(window, property);
                let _ = conn.flush();
                return Err("selection did not advance".into());
            }
        }
    }
    conn.delete_property(window, property)
        .map_err(|err| err.to_string())?;
    conn.flush().map_err(|err| err.to_string())?;
    Ok((ty, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cancelled_or_targetless_drag_does_not_wait_for_a_drop() {
        assert_eq!(drag_tail(false, false), DragTail::Done);
        assert!(drag_tail_finished(
            DragTail::Done,
            false,
            std::time::Duration::from_secs(0),
            None
        ));
        assert_eq!(drag_tail(false, true), DragTail::FinishIncr);
        assert!(!drag_tail_finished(
            DragTail::FinishIncr,
            true,
            std::time::Duration::from_secs(1),
            None
        ));
        assert!(drag_tail_finished(
            DragTail::FinishIncr,
            false,
            std::time::Duration::from_secs(1),
            None
        ));
    }

    #[test]
    fn a_drop_waits_for_the_selection_until_the_time_limit() {
        assert_eq!(drag_tail(true, false), DragTail::WaitForDrop);
        assert!(!drag_tail_finished(
            DragTail::WaitForDrop,
            false,
            std::time::Duration::from_secs(4),
            None
        ));
        assert!(drag_tail_finished(
            DragTail::WaitForDrop,
            false,
            std::time::Duration::from_secs(6),
            None
        ));
        assert!(!drag_tail_finished(
            DragTail::WaitForDrop,
            false,
            std::time::Duration::from_millis(10),
            None
        ));
        assert!(drag_tail_finished(
            DragTail::WaitForDrop,
            false,
            std::time::Duration::from_secs(1),
            Some(std::time::Duration::from_millis(300))
        ));
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn an_over_cap_offer_sets_the_notice_before_it_returns() {
        if skip_unix_offer(
            std::env::var_os("WAYLAND_DISPLAY").as_deref(),
            std::env::var_os("DISPLAY").as_deref(),
            false,
        ) {
            return;
        }
        let _lock = xdnd_test_lock();
        let _ = crate::x11_incr::take_notice();
        let path = PathBuf::from(format!(
            "/tmp/{}",
            "a".repeat(crate::x11_incr::SELECTION_CAP)
        ));
        let offered = offer(vec![path], Effect::Copy);
        assert_eq!(offered, Offered::Skipped);
        let note = crate::x11_incr::take_notice().expect("notice");
        assert!(note.contains("16 MiB"), "{note}");
        assert!(
            !OFFERED.load(std::sync::atomic::Ordering::SeqCst),
            "an over-cap list must not hold the drag slot"
        );
    }

    #[test]
    fn wayland_or_a_missing_display_skips_the_xdnd_offer() {
        use std::ffi::OsStr;
        assert!(skip_unix_offer(
            Some(OsStr::new("wayland-0")),
            Some(OsStr::new(":0")),
            false
        ));
        assert!(skip_unix_offer(None, None, false));
        assert!(skip_unix_offer(None, Some(OsStr::new(":0")), true));
        assert!(!skip_unix_offer(None, Some(OsStr::new(":0")), false));
    }

    #[test]
    fn a_short_property_fragment_still_advances_the_offset() {
        // `got / 4` is 0 for 1, 2 and 3 bytes, so the next read repeats the
        // same window and the transfer is reported as stalled.
        assert_eq!(next_property_offset(0, 1, 10), Ok(Some(1)));
        assert_eq!(next_property_offset(0, 2, 10), Ok(Some(1)));
        assert_eq!(next_property_offset(4, 3, 10), Ok(Some(5)));
        assert_eq!(next_property_offset(0, 4, 10), Ok(Some(1)));
        assert_eq!(next_property_offset(0, 5, 10), Ok(Some(2)));
        assert_eq!(next_property_offset(0, 0, 10), Err(()));
        assert_eq!(next_property_offset(3, 2, 0), Ok(None));
    }

    #[test]
    fn selection_chunks_stop_at_the_cap() {
        let mut out = vec![0u8; 10];
        let err = extend_capped(&mut out, &[0u8; 10], 16).unwrap_err();
        assert!(err.contains("too large"), "{err}");
        assert_eq!(out.len(), 10);
        extend_capped(&mut out, &[1, 2], 16).unwrap();
        assert_eq!(out.len(), 12);
    }

    #[test]
    fn an_unaware_leaf_uses_the_aware_ancestor() {
        assert_eq!(
            pick_xdnd_target(&[(9, false), (4, true), (1, true)]),
            Some(4)
        );
        assert_eq!(pick_xdnd_target(&[(9, true), (4, true)]), Some(9));
        assert_eq!(pick_xdnd_target(&[(9, false), (4, false)]), None);
    }

    #[test]
    fn the_action_names_match_explorer() {
        assert_eq!(action_name(Effect::Copy), "XdndActionCopy");
        assert_eq!(action_name(Effect::Move), "XdndActionMove");
        assert_eq!(action_name(Effect::Link), "XdndActionLink");
        let data = position_data(7, 3, 4, 9, 11);
        assert_eq!(data[0], 7);
        assert_eq!(data[2], (3u32 << 16) | 4);
        assert_eq!(data[4], 11);
        assert_eq!(drop_data(7, 9)[2], 9);
        assert_eq!(enter_data(7, [1, 2, 3])[0], 7);
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn an_xdnd_enter_reaches_another_window() {
        if std::env::var_os("DISPLAY").is_none() {
            return;
        }
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::{
            AtomEnum, ConnectionExt, CreateWindowAux, EventMask, PropMode, WindowClass,
        };
        use x11rb::protocol::Event;
        use x11rb::wrapper::ConnectionExt as _;
        let Ok((conn, screen)) = x11rb::rust_connection::RustConnection::connect(None) else {
            return;
        };
        let window = conn.generate_id().unwrap();
        let root = conn.setup().roots[screen].root;
        let _lock = xdnd_test_lock();
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
        )
        .unwrap()
        .check()
        .unwrap();
        conn.map_window(window).unwrap().check().unwrap();
        let aware = conn
            .intern_atom(false, b"XdndAware")
            .unwrap()
            .reply()
            .unwrap()
            .atom;
        conn.change_property32(PropMode::REPLACE, window, aware, AtomEnum::ATOM, &[5])
            .unwrap()
            .check()
            .unwrap();
        let stored = conn
            .get_property(false, window, aware, AtomEnum::ANY, 0, 1)
            .unwrap()
            .reply()
            .unwrap();
        assert!(stored.value_len > 0, "XdndAware was not stored");
        // MapNotify is the server's proof that the event mask from
        // create_window is in effect. Send only after it arrives.
        let ready = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            if std::time::Instant::now() >= ready {
                panic!("the window was not mapped");
            }
            match conn.poll_for_event().unwrap() {
                Some(Event::MapNotify(ev)) if ev.window == window => break,
                Some(_) => continue,
                None => std::thread::sleep(std::time::Duration::from_millis(5)),
            }
        }
        let action = send_position_for_test(window, Effect::Copy).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if let Some(Event::ClientMessage(message)) = conn.poll_for_event().unwrap() {
                if message.format != 32 {
                    continue;
                }
                let data = message.data.as_data32();
                if data[4] != action {
                    continue;
                }
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("XdndPosition was not delivered");
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn an_xdnd_selection_arrives_in_incr_chunks() {
        if std::env::var_os("DISPLAY").is_none() {
            return;
        }
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::{
            ChangeWindowAttributesAux, ConnectionExt, CreateWindowAux, EventMask, PropMode,
            Property, SelectionNotifyEvent, WindowClass,
        };
        use x11rb::protocol::Event;
        use x11rb::wrapper::ConnectionExt as _;
        let payload =
            b"file:///tmp/clip-one\nfile:///tmp/clip-two\nfile:///tmp/clip-three\n".to_vec();
        let _lock = xdnd_test_lock();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let owner_payload = payload.clone();
        let owner = std::thread::spawn(move || {
            let Ok((conn, screen)) = x11rb::rust_connection::RustConnection::connect(None) else {
                let _ = ready_tx.send(false);
                return;
            };
            let window = conn.generate_id().unwrap();
            let root = conn.setup().roots[screen].root;
            conn.create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                window,
                root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new(),
            )
            .unwrap()
            .check()
            .unwrap();
            let selection = intern_test(&conn, b"XdndSelection");
            let target = intern_test(&conn, b"text/uri-list");
            let incr = intern_test(&conn, b"INCR");
            conn.set_selection_owner(window, selection, x11rb::CURRENT_TIME)
                .unwrap()
                .check()
                .unwrap();
            conn.flush().unwrap();
            let _ = ready_tx.send(true);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            let mut requestor = 0u32;
            let mut property = 0u32;
            let mut offset = 0usize;
            while std::time::Instant::now() < deadline {
                let Some(event) = conn.poll_for_event().unwrap() else {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    continue;
                };
                match event {
                    Event::SelectionRequest(request) if request.target == target => {
                        requestor = request.requestor;
                        property = if request.property == 0 {
                            request.target
                        } else {
                            request.property
                        };
                        conn.change_window_attributes(
                            requestor,
                            &ChangeWindowAttributesAux::new()
                                .event_mask(EventMask::PROPERTY_CHANGE),
                        )
                        .unwrap()
                        .check()
                        .unwrap();
                        conn.change_property32(
                            PropMode::REPLACE,
                            requestor,
                            property,
                            incr,
                            &[owner_payload.len() as u32],
                        )
                        .unwrap()
                        .check()
                        .unwrap();
                        let notify = SelectionNotifyEvent {
                            response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
                            sequence: 0,
                            time: request.time,
                            requestor,
                            selection: request.selection,
                            target: request.target,
                            property,
                        };
                        conn.send_event(false, requestor, EventMask::NO_EVENT, notify)
                            .unwrap();
                        conn.flush().unwrap();
                    }
                    Event::PropertyNotify(ev)
                        if ev.window == requestor
                            && ev.atom == property
                            && ev.state == Property::DELETE =>
                    {
                        let end = (offset + 8).min(owner_payload.len());
                        let chunk: &[u8] = if offset >= owner_payload.len() {
                            &[]
                        } else {
                            &owner_payload[offset..end]
                        };
                        conn.change_property8(
                            PropMode::REPLACE,
                            requestor,
                            property,
                            target,
                            chunk,
                        )
                        .unwrap()
                        .check()
                        .unwrap();
                        conn.flush().unwrap();
                        if chunk.is_empty() {
                            return;
                        }
                        offset = end;
                    }
                    _ => {}
                }
            }
        });
        assert!(ready_rx.recv().unwrap(), "the INCR owner did not connect");
        let (conn, screen) = x11rb::rust_connection::RustConnection::connect(None).unwrap();
        let window = conn.generate_id().unwrap();
        let root = conn.setup().roots[screen].root;
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )
        .unwrap()
        .check()
        .unwrap();
        let selection = intern_test(&conn, b"XdndSelection");
        let target = intern_test(&conn, b"text/uri-list");
        let property = intern_test(&conn, b"AIFM_XDND");
        let bytes = read_selection_bytes(&conn, window, selection, target, property).unwrap();
        assert_eq!(bytes, payload);
        let (paths, rejected) = crate::os_clipboard::decode_uri_list(&bytes).unwrap();
        assert_eq!(paths.len(), 3, "{paths:?}");
        assert_eq!(rejected, 0);
        owner.join().unwrap();
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn a_property_longer_than_one_window_is_not_a_short_ok() {
        if std::env::var_os("DISPLAY").is_none() {
            return;
        }
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::{
            AtomEnum, ConnectionExt, CreateWindowAux, PropMode, WindowClass,
        };
        use x11rb::wrapper::ConnectionExt as _;
        let Ok((conn, screen)) = x11rb::rust_connection::RustConnection::connect(None) else {
            return;
        };
        let window = conn.generate_id().unwrap();
        let root = conn.setup().roots[screen].root;
        let _lock = xdnd_test_lock();
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new(),
        )
        .unwrap()
        .check()
        .unwrap();
        let property = intern_test(&conn, b"AIFM_LONG_PROP");
        let payload = vec![0x5Au8; 40];
        conn.change_property8(
            PropMode::REPLACE,
            window,
            property,
            AtomEnum::STRING,
            &payload,
        )
        .unwrap()
        .check()
        .unwrap();
        let (_ty, got) = read_property(&conn, window, property, 1, 1024).unwrap();
        assert_eq!(got, payload, "bytes_after was ignored");
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn a_property_over_the_cap_is_not_a_short_ok() {
        if std::env::var_os("DISPLAY").is_none() {
            return;
        }
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::{
            AtomEnum, ConnectionExt, CreateWindowAux, PropMode, WindowClass,
        };
        use x11rb::wrapper::ConnectionExt as _;
        let Ok((conn, screen)) = x11rb::rust_connection::RustConnection::connect(None) else {
            return;
        };
        let window = conn.generate_id().unwrap();
        let root = conn.setup().roots[screen].root;
        let _lock = xdnd_test_lock();
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new(),
        )
        .unwrap()
        .check()
        .unwrap();
        let property = intern_test(&conn, b"AIFM_CAP_PROP");
        let payload = vec![0x5Au8; 40];
        conn.change_property8(
            PropMode::REPLACE,
            window,
            property,
            AtomEnum::STRING,
            &payload,
        )
        .unwrap()
        .check()
        .unwrap();
        let err = read_property(&conn, window, property, 1, 8).unwrap_err();
        assert!(err.contains("too large"), "{err}");
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn an_incr_send_delivers_every_uri() {
        if std::env::var_os("DISPLAY").is_none() {
            return;
        }
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::{
            ConnectionExt, CreateWindowAux, EventMask, SelectionNotifyEvent, WindowClass,
        };
        use x11rb::protocol::Event;
        let _lock = xdnd_test_lock();
        let paths = vec![
            PathBuf::from("/tmp/incr-one"),
            PathBuf::from("/tmp/incr-two"),
            PathBuf::from("/tmp/incr-three"),
        ];
        let files = crate::file_clipboard::ClipboardFiles {
            paths: paths.clone(),
            op: crate::file_clipboard::ClipboardOp::Copy,
            rejected: 0,
        };
        let payload = crate::os_clipboard::encode_uri_list(&files.paths);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (incr_tx, incr_rx) = std::sync::mpsc::channel();
        let owner = std::thread::spawn(move || {
            let Ok((conn, screen)) = x11rb::rust_connection::RustConnection::connect(None) else {
                let _ = ready_tx.send(false);
                return;
            };
            let window = conn.generate_id().unwrap();
            let root = conn.setup().roots[screen].root;
            conn.create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                window,
                root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new(),
            )
            .unwrap()
            .check()
            .unwrap();
            let selection = intern_test(&conn, b"AIFM_INCR_SEND");
            let uri = intern_test(&conn, b"text/uri-list");
            conn.set_selection_owner(window, selection, x11rb::CURRENT_TIME)
                .unwrap();
            conn.flush().unwrap();
            let _ = ready_tx.send(true);
            let mut incr = crate::x11_incr::IncrOut::default();
            incr.force_incr();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
            while std::time::Instant::now() < deadline {
                let events = crate::x11_incr::take_property_events(&conn, &mut incr).unwrap();
                for event in events {
                    let Event::SelectionRequest(request) = event else {
                        continue;
                    };
                    let property = if request.property == 0 {
                        request.target
                    } else {
                        request.property
                    };
                    let offered = incr
                        .put(
                            &conn,
                            request.requestor,
                            property,
                            request.target,
                            &payload,
                            true,
                        )
                        .unwrap();
                    let _ = incr_tx.send(incr.busy());
                    let notify = SelectionNotifyEvent {
                        response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
                        sequence: 0,
                        time: request.time,
                        requestor: request.requestor,
                        selection: request.selection,
                        target: request.target,
                        property: if offered { property } else { 0 },
                    };
                    conn.send_event(
                        false,
                        request.requestor,
                        x11rb::protocol::xproto::EventMask::NO_EVENT,
                        notify,
                    )
                    .unwrap();
                    conn.flush().unwrap();
                }
                if !incr.busy() && std::time::Instant::now() > deadline {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let _ = uri;
        });
        assert!(ready_rx.recv().unwrap(), "the INCR sender did not connect");
        let (conn, screen) = x11rb::rust_connection::RustConnection::connect(None).unwrap();
        let window = conn.generate_id().unwrap();
        let root = conn.setup().roots[screen].root;
        conn.create_window(
            x11rb::COPY_DEPTH_FROM_PARENT,
            window,
            root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            x11rb::COPY_FROM_PARENT,
            &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        )
        .unwrap()
        .check()
        .unwrap();
        let selection = intern_test(&conn, b"AIFM_INCR_SEND");
        let uri = intern_test(&conn, b"text/uri-list");
        let property = intern_test(&conn, b"AIFM_INCR_READ");
        let bytes = read_selection_bytes(&conn, window, selection, uri, property).unwrap();
        let (got, rejected) = crate::os_clipboard::decode_uri_list(&bytes).unwrap();
        assert_eq!(rejected, 0);
        assert_eq!(got, paths);
        assert!(
            incr_rx.recv().unwrap(),
            "the send stayed a direct transfer instead of starting INCR"
        );
        let _ = owner.join();
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn intern_test(conn: &x11rb::rust_connection::RustConnection, name: &[u8]) -> u32 {
        use x11rb::protocol::xproto::ConnectionExt;
        conn.intern_atom(false, name).unwrap().reply().unwrap().atom
    }

    /// A mapped `XdndAware` window the window manager leaves alone.
    #[cfg(all(unix, not(target_os = "macos")))]
    struct DropTarget {
        conn: x11rb::rust_connection::RustConnection,
        window: u32,
        root_x: i16,
        root_y: i16,
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    impl DropTarget {
        fn open() -> Self {
            use x11rb::connection::Connection;
            use x11rb::protocol::xproto::{
                AtomEnum, ConfigureWindowAux, ConnectionExt, CreateWindowAux, EventMask, PropMode,
                StackMode, WindowClass,
            };
            use x11rb::protocol::Event;
            use x11rb::wrapper::ConnectionExt as _;
            let (conn, screen) = x11rb::rust_connection::RustConnection::connect(None)
                .expect("DISPLAY is set, so the X connection must open");
            let window = conn.generate_id().unwrap();
            let root = conn.setup().roots[screen].root;
            conn.create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                window,
                root,
                40,
                40,
                240,
                180,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new()
                    .override_redirect(1u32)
                    .event_mask(EventMask::STRUCTURE_NOTIFY),
            )
            .unwrap()
            .check()
            .unwrap();
            conn.map_window(window).unwrap().check().unwrap();
            conn.configure_window(
                window,
                &ConfigureWindowAux::new().stack_mode(StackMode::ABOVE),
            )
            .unwrap()
            .check()
            .unwrap();
            let aware = intern_test(&conn, b"XdndAware");
            conn.change_property32(PropMode::REPLACE, window, aware, AtomEnum::ATOM, &[5])
                .unwrap()
                .check()
                .unwrap();
            let ready = std::time::Instant::now() + std::time::Duration::from_secs(2);
            loop {
                if std::time::Instant::now() >= ready {
                    panic!("the drop target was not mapped");
                }
                match conn.poll_for_event().unwrap() {
                    Some(Event::MapNotify(ev)) if ev.window == window => break,
                    Some(_) => continue,
                    None => std::thread::sleep(std::time::Duration::from_millis(5)),
                }
            }
            let geometry = conn.get_geometry(window).unwrap().reply().unwrap();
            let origin = conn
                .translate_coordinates(window, root, 0, 0)
                .unwrap()
                .reply()
                .unwrap();
            let root_x = origin.dst_x + i16::try_from(geometry.width / 2).unwrap();
            let root_y = origin.dst_y + i16::try_from(geometry.height / 2).unwrap();
            let hit = window_at(&conn, root, root_x, root_y, aware).unwrap();
            assert_eq!(
                hit,
                Some(window),
                "window_at did not return the drop target at ({root_x}, {root_y})"
            );
            Self {
                conn,
                window,
                root_x,
                root_y,
            }
        }

        fn client_messages(&self) -> Vec<(u32, [u32; 5])> {
            use x11rb::connection::Connection;
            use x11rb::protocol::Event;
            let mut got = Vec::new();
            while let Some(event) = self.conn.poll_for_event().unwrap() {
                if let Event::ClientMessage(message) = event {
                    if message.window == self.window && message.format == 32 {
                        got.push((message.type_, message.data.as_data32()));
                    }
                }
            }
            got
        }

        fn wait_for(&self, kind: u32, seen: &mut Vec<(u32, [u32; 5])>) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while std::time::Instant::now() < deadline {
                seen.extend(self.client_messages());
                if seen.iter().any(|(atom, _)| *atom == kind) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            panic!("client message {kind} did not arrive: {seen:?}");
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    impl Drop for DropTarget {
        fn drop(&mut self) {
            use x11rb::connection::Connection;
            use x11rb::protocol::xproto::ConnectionExt;
            let _ = self.conn.destroy_window(self.window);
            let _ = self.conn.flush();
        }
    }

    /// Releases the test button and joins the session thread, including
    /// when the test panics.
    #[cfg(all(unix, not(target_os = "macos")))]
    struct SessionRun {
        button: std::sync::Arc<std::sync::atomic::AtomicBool>,
        thread: Option<std::thread::JoinHandle<Result<(), String>>>,
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    impl SessionRun {
        fn start(path: PathBuf, root_x: i16, root_y: i16) -> Self {
            let button = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
            let thread = drag_onto_target(button.clone(), path, root_x, root_y);
            Self {
                button,
                thread: Some(thread),
            }
        }

        fn release(&self) {
            self.button
                .store(false, std::sync::atomic::Ordering::SeqCst);
        }

        fn join(mut self) {
            self.release();
            self.thread
                .take()
                .expect("session thread")
                .join()
                .expect("session thread panicked")
                .expect("session failed");
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    impl Drop for SessionRun {
        fn drop(&mut self) {
            self.release();
            if let Some(thread) = self.thread.take() {
                let _ = thread.join();
            }
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn drag_onto_target(
        button: std::sync::Arc<std::sync::atomic::AtomicBool>,
        path: PathBuf,
        root_x: i16,
        root_y: i16,
    ) -> std::thread::JoinHandle<Result<(), String>> {
        std::thread::spawn(move || {
            session_loop(&[path], Effect::Copy, move |_conn, _root| {
                Ok(PointerSample {
                    root_x,
                    root_y,
                    button_down: button.load(std::sync::atomic::Ordering::SeqCst),
                })
            })
        })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn selection_paths(target: &DropTarget) -> Vec<PathBuf> {
        let selection = intern_test(&target.conn, b"XdndSelection");
        let uri = intern_test(&target.conn, b"text/uri-list");
        let property = intern_test(&target.conn, b"AIFM_DROP_READ");
        let bytes =
            read_selection_bytes(&target.conn, target.window, selection, uri, property).unwrap();
        let (paths, rejected) = crate::os_clipboard::decode_uri_list(&bytes)
            .unwrap_or_else(|| panic!("the drop selection was empty: {bytes:?}"));
        assert_eq!(rejected, 0, "{paths:?}");
        paths
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    fn skip_without_display() -> bool {
        std::env::var_os("DISPLAY").is_none()
    }

    /// Releasing the button after `XdndPosition` drops onto the target
    /// and hands over the file list.
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn a_release_after_xdnd_position_drops_and_delivers_the_file_list() {
        if skip_without_display() {
            return;
        }
        let _lock = xdnd_test_lock();
        let target = DropTarget::open();
        let enter = intern_test(&target.conn, b"XdndEnter");
        let position = intern_test(&target.conn, b"XdndPosition");
        let drop = intern_test(&target.conn, b"XdndDrop");
        let leave = intern_test(&target.conn, b"XdndLeave");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dropped.txt");
        std::fs::write(&path, b"drop").unwrap();
        let session = SessionRun::start(path.clone(), target.root_x, target.root_y);
        let mut seen = Vec::new();
        target.wait_for(enter, &mut seen);
        target.wait_for(position, &mut seen);
        assert!(
            !seen.iter().any(|(atom, _)| *atom == drop || *atom == leave),
            "the drag ended while the button was still down: {seen:?}"
        );
        session.release();
        target.wait_for(drop, &mut seen);
        assert!(
            !seen.iter().any(|(atom, _)| *atom == leave),
            "the release sent XdndLeave instead of staying on the drop: {seen:?}"
        );
        let paths = selection_paths(&target);
        assert_eq!(paths, vec![path]);
        session.join();
    }

    /// After `XdndDrop`, the target can ask for the list a moment later
    /// and still receive it.
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn a_selection_request_after_xdnd_drop_still_receives_the_file_list() {
        if skip_without_display() {
            return;
        }
        let _lock = xdnd_test_lock();
        let target = DropTarget::open();
        let enter = intern_test(&target.conn, b"XdndEnter");
        let position = intern_test(&target.conn, b"XdndPosition");
        let drop = intern_test(&target.conn, b"XdndDrop");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("late.txt");
        std::fs::write(&path, b"late").unwrap();
        let session = SessionRun::start(path.clone(), target.root_x, target.root_y);
        let mut seen = Vec::new();
        target.wait_for(enter, &mut seen);
        target.wait_for(position, &mut seen);
        session.release();
        target.wait_for(drop, &mut seen);
        std::thread::sleep(std::time::Duration::from_millis(40));
        let paths = selection_paths(&target);
        assert_eq!(paths, vec![path]);
        session.join();
    }
}
