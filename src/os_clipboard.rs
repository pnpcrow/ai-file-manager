//! Linux clipboard: `text/uri-list` and `x-special/gnome-copied-files`.
//!
//! Nautilus and the other GTK file managers read those two types for a copy
//! and a cut. X11 serves them on a second connection (`x11rb` is already
//! linked). Wayland serves them on its own socket; the compositor does not
//! share winit's objects, so this is a separate client. A session with
//! `WAYLAND_DISPLAY` uses Wayland. Otherwise `DISPLAY` uses X11.

use crate::file_clipboard::{ClipboardBackend, ClipboardError, ClipboardFiles, ClipboardOp};
use std::io::Write;
use std::os::unix::io::{FromRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

/// `"wayland"`, `"x11"`, or `"memory"` when neither display is set.
pub fn backend_name() -> &'static str {
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        "wayland"
    } else if std::env::var_os("DISPLAY").is_some() {
        "x11"
    } else {
        "memory"
    }
}

pub fn session_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|err| err.into_inner())
}

pub fn with_backend<R>(f: impl FnOnce(&mut dyn ClipboardBackend) -> R) -> R {
    match backend_name() {
        "wayland" => f(&mut WaylandProduction),
        _ => f(&mut X11Production),
    }
}

/// `copy\n` or `cut\n`, then one `file://` URI per line.
pub fn encode_gnome(files: &ClipboardFiles) -> Vec<u8> {
    let mut out = match files.op {
        ClipboardOp::Copy => b"copy\n".to_vec(),
        ClipboardOp::Cut => b"cut\n".to_vec(),
    };
    for path in &files.paths {
        out.extend(file_uri(path).into_bytes());
        out.push(b'\n');
    }
    out
}

/// RFC 2483 `text/uri-list`: URIs separated by CRLF.
pub fn encode_uri_list(paths: &[PathBuf]) -> Vec<u8> {
    let mut out = Vec::new();
    for path in paths {
        out.extend(file_uri(path).into_bytes());
        out.extend(b"\r\n");
    }
    out
}

pub fn decode_gnome(bytes: &[u8]) -> Option<ClipboardFiles> {
    let text = String::from_utf8(bytes.to_vec()).ok()?;
    let mut lines = text.lines();
    let op = match lines.next()?.trim() {
        "copy" => ClipboardOp::Copy,
        "cut" => ClipboardOp::Cut,
        _ => return None,
    };
    let paths = lines.filter_map(uri_to_path).collect::<Vec<_>>();
    if paths.is_empty() {
        None
    } else {
        Some(ClipboardFiles { paths, op })
    }
}

pub fn decode_uri_list(bytes: &[u8]) -> Option<Vec<PathBuf>> {
    let text = String::from_utf8(bytes.to_vec()).ok()?;
    let paths = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(uri_to_path)
        .collect::<Vec<_>>();
    if paths.is_empty() {
        None
    } else {
        Some(paths)
    }
}

/// Bytes for one selection target. `None` when this clipboard does not offer it.
pub fn answer_target(target: &str, files: &ClipboardFiles) -> Option<Vec<u8>> {
    match target {
        "x-special/gnome-copied-files" => Some(encode_gnome(files)),
        "text/uri-list" | "UTF8_STRING" | "text/plain" => Some(encode_uri_list(&files.paths)),
        _ => None,
    }
}

fn file_uri(path: &Path) -> String {
    crate::reveal_os::file_uri(path)
}

fn uri_to_path(text: &str) -> Option<PathBuf> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let url = url::Url::parse(text).ok()?;
    url.to_file_path().ok()
}

fn clip_err(message: impl Into<String>) -> ClipboardError {
    ClipboardError::new(message)
}

struct WaylandProduction;

impl ClipboardBackend for WaylandProduction {
    fn set_files(&mut self, paths: &[PathBuf], op: ClipboardOp) -> Result<(), ClipboardError> {
        wayland_thread()
            .call(WlCmd::Set(ClipboardFiles {
                paths: paths.to_vec(),
                op,
            }))
            .map(|_| ())
    }

    fn files(&mut self) -> Result<Option<ClipboardFiles>, ClipboardError> {
        wayland_thread().call(WlCmd::Get)
    }

    fn clear(&mut self) -> Result<(), ClipboardError> {
        wayland_thread().call(WlCmd::Clear).map(|_| ())
    }
}

struct X11Production;

impl ClipboardBackend for X11Production {
    fn set_files(&mut self, paths: &[PathBuf], op: ClipboardOp) -> Result<(), ClipboardError> {
        x11_thread()
            .call(XCmd::Set(ClipboardFiles {
                paths: paths.to_vec(),
                op,
            }))
            .map(|_| ())
    }

    fn files(&mut self) -> Result<Option<ClipboardFiles>, ClipboardError> {
        x11_thread().call(XCmd::Get)
    }

    fn clear(&mut self) -> Result<(), ClipboardError> {
        x11_thread().call(XCmd::Clear).map(|_| ())
    }
}

enum WlCmd {
    Set(ClipboardFiles),
    Get,
    Clear,
}

enum XCmd {
    Set(ClipboardFiles),
    Get,
    Clear,
}

type ClipReply = Sender<Result<Option<ClipboardFiles>, ClipboardError>>;

struct Worker<C> {
    tx: Sender<(C, ClipReply)>,
}

impl<C> Worker<C> {
    fn call(&self, cmd: C) -> Result<Option<ClipboardFiles>, ClipboardError> {
        let (tx, rx) = mpsc::channel();
        self.tx
            .send((cmd, tx))
            .map_err(|_| clip_err("clipboard thread stopped"))?;
        rx.recv_timeout(Duration::from_secs(3))
            .map_err(|_| clip_err("clipboard timed out"))?
    }
}

fn wayland_thread() -> &'static Worker<WlCmd> {
    static SLOT: std::sync::OnceLock<Worker<WlCmd>> = std::sync::OnceLock::new();
    SLOT.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || wayland_loop(rx));
        Worker { tx }
    })
}

fn x11_thread() -> &'static Worker<XCmd> {
    static SLOT: std::sync::OnceLock<Worker<XCmd>> = std::sync::OnceLock::new();
    SLOT.get_or_init(|| {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || x11_loop(rx));
        Worker { tx }
    })
}

fn wayland_loop(rx: Receiver<(WlCmd, ClipReply)>) {
    let mut held: Option<ClipboardFiles> = None;
    let mut socket: Option<UnixStream> = None;
    while let Ok((cmd, reply)) = rx.recv() {
        let result = match cmd {
            WlCmd::Clear => {
                held = None;
                socket = None;
                Ok(None)
            }
            WlCmd::Get => Ok(held.clone()),
            WlCmd::Set(files) => match wayland_socket() {
                None => Err(clip_err("WAYLAND_DISPLAY is unset")),
                Some(path) => match offer_on(&path, &files, &mut socket) {
                    Ok(()) => {
                        held = Some(files);
                        Ok(None)
                    }
                    Err(err) => Err(clip_err(err)),
                },
            },
        };
        let _ = reply.send(result);
        if let Some(stream) = socket.as_mut() {
            let _ = pump_wayland(stream, held.as_ref());
        }
    }
}

fn wayland_socket() -> Option<PathBuf> {
    let display = std::env::var_os("WAYLAND_DISPLAY")?;
    let display = PathBuf::from(display);
    if display.is_absolute() {
        return Some(display);
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    Some(PathBuf::from(runtime).join(display))
}

/// Offer `files` and leave the socket open. A compositor asks for the bytes
/// later, when something pastes; [`pump_wayland`] answers that.
fn offer_on(
    path: &Path,
    files: &ClipboardFiles,
    socket: &mut Option<UnixStream>,
) -> Result<(), String> {
    if socket.is_none() {
        let stream = UnixStream::connect(path).map_err(|err| err.to_string())?;
        stream
            .set_nonblocking(false)
            .map_err(|err| err.to_string())?;
        *socket = Some(stream);
    }
    let stream = socket.as_mut().unwrap();
    publish(stream, files).map(|_| ())
}

/// Connect, offer both types, and answer the compositor's `send`.
pub fn offer_once(path: &Path, files: &ClipboardFiles) -> Result<(), String> {
    let mut stream = UnixStream::connect(path).map_err(|err| err.to_string())?;
    stream
        .set_nonblocking(false)
        .map_err(|err| err.to_string())?;
    let source = publish(&mut stream, files)?;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        for message in recv_msgs(&mut stream)? {
            if message.object == source && message.opcode == 1 && !message.fds.is_empty() {
                answer_send(&mut stream, &message, Some(files))?;
                return Ok(());
            }
        }
    }
    Err("wayland did not ask for the clipboard bytes".into())
}

fn pump_wayland(stream: &mut UnixStream, files: Option<&ClipboardFiles>) -> Result<(), String> {
    stream
        .set_nonblocking(true)
        .map_err(|err| err.to_string())?;
    let messages = recv_msgs(stream).unwrap_or_default();
    stream
        .set_nonblocking(false)
        .map_err(|err| err.to_string())?;
    for message in messages {
        answer_send(stream, &message, files)?;
    }
    Ok(())
}

fn answer_send(
    _stream: &mut UnixStream,
    message: &WlMsg,
    files: Option<&ClipboardFiles>,
) -> Result<(), String> {
    // wl_data_source.send is opcode 1: mime string, fd.
    if message.opcode != 1 || message.fds.is_empty() {
        return Ok(());
    }
    let Some(files) = files else {
        return Ok(());
    };
    let mut args = &message.args[..];
    let mime = take_string(&mut args).unwrap_or_default();
    let Some(bytes) = answer_target(&mime, files) else {
        return Ok(());
    };
    let mut file = unsafe { std::fs::File::from_raw_fd(message.fds[0]) };
    file.write_all(&bytes).map_err(|err| err.to_string())?;
    Ok(())
}

/// Bind the seat and the data device, offer both mime types, and claim the
/// selection. Returns the data-source id the compositor will send events to.
fn publish(stream: &mut UnixStream, _files: &ClipboardFiles) -> Result<u32, String> {
    let registry = 2u32;
    send_msg(stream, 1, 1, &u32_bytes(registry), &[])?;
    let mut seat_global = None;
    let mut manager_global = None;
    let deadline = Instant::now() + Duration::from_secs(2);
    while seat_global.is_none() || manager_global.is_none() {
        if Instant::now() > deadline {
            return Err("wayland registry timed out".into());
        }
        for message in recv_msgs(stream)? {
            if message.object == registry && message.opcode == 0 {
                let mut args = &message.args[..];
                let name = take_u32(&mut args).ok_or("global name")?;
                let interface = take_string(&mut args).unwrap_or_default();
                if interface == "wl_seat" {
                    seat_global = Some(name);
                } else if interface == "wl_data_device_manager" {
                    manager_global = Some(name);
                }
            }
        }
    }
    let seat_id = 3u32;
    let manager_id = 4u32;
    let source_id = 5u32;
    let device_id = 6u32;
    bind(
        stream,
        registry,
        seat_global.unwrap(),
        "wl_seat",
        7,
        seat_id,
    )?;
    bind(
        stream,
        registry,
        manager_global.unwrap(),
        "wl_data_device_manager",
        3,
        manager_id,
    )?;
    send_msg(stream, manager_id, 0, &u32_bytes(source_id), &[])?;
    send_msg(
        stream,
        manager_id,
        1,
        &[u32_bytes(device_id), u32_bytes(seat_id)].concat(),
        &[],
    )?;
    for mime in ["text/uri-list", "x-special/gnome-copied-files"] {
        send_msg(stream, source_id, 0, &string_bytes(mime), &[])?;
    }
    // set_selection(source, serial). Serial 0: this client has no keyboard focus
    // of its own. Compositors that require a real serial will ignore the offer.
    send_msg(
        stream,
        device_id,
        1,
        &[u32_bytes(source_id), u32_bytes(0)].concat(),
        &[],
    )?;
    Ok(source_id)
}

fn bind(
    stream: &mut UnixStream,
    registry: u32,
    name: u32,
    interface: &str,
    version: u32,
    id: u32,
) -> Result<(), String> {
    let mut args = u32_bytes(name);
    args.extend(string_bytes(interface));
    args.extend(u32_bytes(version));
    args.extend(u32_bytes(id));
    send_msg(stream, registry, 0, &args, &[])
}

struct WlMsg {
    object: u32,
    opcode: u16,
    args: Vec<u8>,
    fds: Vec<RawFd>,
}

fn send_msg(
    stream: &mut UnixStream,
    object: u32,
    opcode: u16,
    args: &[u8],
    fds: &[RawFd],
) -> Result<(), String> {
    let size = (8 + args.len()) as u32;
    let mut bytes = Vec::with_capacity(size as usize);
    bytes.extend_from_slice(&object.to_ne_bytes());
    bytes.extend_from_slice(&(u32::from(opcode) | (size << 16)).to_ne_bytes());
    bytes.extend_from_slice(args);
    send_with_fds(stream, &bytes, fds)
}

fn u32_bytes(value: u32) -> Vec<u8> {
    value.to_ne_bytes().to_vec()
}

fn string_bytes(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let len = text.len() + 1;
    out.extend_from_slice(&(len as u32).to_ne_bytes());
    out.extend_from_slice(text.as_bytes());
    out.push(0);
    while out.len() % 4 != 0 {
        out.push(0);
    }
    out
}

fn take_u32(args: &mut &[u8]) -> Option<u32> {
    if args.len() < 4 {
        return None;
    }
    let value = u32::from_ne_bytes(args[..4].try_into().ok()?);
    *args = &args[4..];
    Some(value)
}

fn take_string(args: &mut &[u8]) -> Option<String> {
    let len = take_u32(args)? as usize;
    if args.len() < len {
        return None;
    }
    let text = std::str::from_utf8(&args[..len.saturating_sub(1)])
        .ok()?
        .to_string();
    let padded = (len + 3) & !3;
    if args.len() < padded {
        return None;
    }
    *args = &args[padded..];
    Some(text)
}

fn send_with_fds(stream: &mut UnixStream, bytes: &[u8], fds: &[RawFd]) -> Result<(), String> {
    use std::os::unix::io::AsRawFd;
    if fds.is_empty() {
        stream.write_all(bytes).map_err(|err| err.to_string())?;
        return Ok(());
    }
    sendmsg(stream.as_raw_fd(), bytes, fds).map_err(|err| err.to_string())
}

fn recv_msgs(stream: &mut UnixStream) -> Result<Vec<WlMsg>, String> {
    use std::os::unix::io::AsRawFd;
    let (bytes, fds) = recvmsg(stream.as_raw_fd()).map_err(|err| err.to_string())?;
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let mut rest = &bytes[..];
    let mut messages = Vec::new();
    let mut fd_at = 0;
    while rest.len() >= 8 {
        let object = u32::from_ne_bytes(rest[0..4].try_into().unwrap());
        let word = u32::from_ne_bytes(rest[4..8].try_into().unwrap());
        let size = (word >> 16) as usize;
        let opcode = (word & 0xffff) as u16;
        if size < 8 || rest.len() < size {
            break;
        }
        let args = rest[8..size].to_vec();
        rest = &rest[size..];
        // A `send` event carries one fd. Other messages do not.
        let msg_fds = if opcode == 1 && fd_at < fds.len() {
            fd_at += 1;
            vec![fds[fd_at - 1]]
        } else {
            Vec::new()
        };
        messages.push(WlMsg {
            object,
            opcode,
            args,
            fds: msg_fds,
        });
    }
    Ok(messages)
}

fn sendmsg(fd: RawFd, bytes: &[u8], fds: &[RawFd]) -> std::io::Result<()> {
    let mut iov = libc::iovec {
        iov_base: bytes.as_ptr() as *mut libc::c_void,
        iov_len: bytes.len(),
    };
    let cmsg_space = unsafe { libc::CMSG_SPACE(std::mem::size_of_val(fds) as _) };
    let mut control = vec![0u8; cmsg_space as usize];
    let msg = libc::msghdr {
        msg_name: std::ptr::null_mut(),
        msg_namelen: 0,
        msg_iov: &mut iov,
        msg_iovlen: 1,
        msg_control: control.as_mut_ptr() as *mut libc::c_void,
        msg_controllen: control.len() as _,
        msg_flags: 0,
    };
    let header = unsafe { libc::CMSG_FIRSTHDR(&msg) };
    if header.is_null() {
        return Err(std::io::Error::other("cmsg"));
    }
    unsafe {
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        (*header).cmsg_len = libc::CMSG_LEN(std::mem::size_of_val(fds) as _) as _;
        let data = libc::CMSG_DATA(header);
        std::ptr::copy_nonoverlapping(fds.as_ptr(), data as *mut RawFd, fds.len());
    }
    let sent = unsafe { libc::sendmsg(fd, &msg, 0) };
    if sent < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn recvmsg(fd: RawFd) -> std::io::Result<(Vec<u8>, Vec<RawFd>)> {
    let mut buf = vec![0u8; 8192];
    let mut iov = libc::iovec {
        iov_base: buf.as_mut_ptr() as *mut libc::c_void,
        iov_len: buf.len(),
    };
    let mut control = vec![0u8; 256];
    let mut msg = libc::msghdr {
        msg_name: std::ptr::null_mut(),
        msg_namelen: 0,
        msg_iov: &mut iov,
        msg_iovlen: 1,
        msg_control: control.as_mut_ptr() as *mut libc::c_void,
        msg_controllen: control.len() as _,
        msg_flags: 0,
    };
    let n = unsafe { libc::recvmsg(fd, &mut msg, 0) };
    if n < 0 {
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::WouldBlock {
            return Ok((Vec::new(), Vec::new()));
        }
        return Err(err);
    }
    buf.truncate(n as usize);
    let mut fds = Vec::new();
    let mut header = unsafe { libc::CMSG_FIRSTHDR(&msg) };
    while !header.is_null() {
        unsafe {
            if (*header).cmsg_level == libc::SOL_SOCKET && (*header).cmsg_type == libc::SCM_RIGHTS {
                let data = libc::CMSG_DATA(header) as *const RawFd;
                let bytes = (*header).cmsg_len as usize - libc::CMSG_LEN(0) as usize;
                let count = bytes / std::mem::size_of::<RawFd>();
                for index in 0..count {
                    fds.push(*data.add(index));
                }
            }
            header = libc::CMSG_NXTHDR(&msg, header);
        }
    }
    Ok((buf, fds))
}

fn x11_loop(rx: Receiver<(XCmd, ClipReply)>) {
    let mut session = match X11Session::open() {
        Ok(session) => session,
        Err(err) => {
            while let Ok((_, reply)) = rx.recv() {
                let _ = reply.send(Err(clip_err(err.clone())));
            }
            return;
        }
    };
    loop {
        while let Ok((cmd, reply)) = rx.try_recv() {
            let result = session.command(cmd);
            let _ = reply.send(result);
        }
        if let Err(err) = session.poll() {
            eprintln!("ai-file-manager: x11 clipboard: {err}");
        }
        std::thread::sleep(Duration::from_millis(20));
        if session.closed {
            break;
        }
    }
}

struct X11Session {
    conn: x11rb::rust_connection::RustConnection,
    window: u32,
    clipboard: u32,
    gnome: u32,
    uri_list: u32,
    targets: u32,
    utf8: u32,
    plain: u32,
    files: Option<ClipboardFiles>,
    closed: bool,
}

impl X11Session {
    fn open() -> Result<Self, String> {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::{ConnectionExt, CreateWindowAux, EventMask, WindowClass};
        let (conn, screen) =
            x11rb::rust_connection::RustConnection::connect(None).map_err(|err| err.to_string())?;
        let window = conn.generate_id().map_err(|err| err.to_string())?;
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
        .map_err(|err| err.to_string())?
        .check()
        .map_err(|err| err.to_string())?;
        let atom = |name: &[u8]| -> Result<u32, String> {
            Ok(conn
                .intern_atom(false, name)
                .map_err(|err| err.to_string())?
                .reply()
                .map_err(|err| err.to_string())?
                .atom)
        };
        Ok(Self {
            clipboard: atom(b"CLIPBOARD")?,
            gnome: atom(b"x-special/gnome-copied-files")?,
            uri_list: atom(b"text/uri-list")?,
            targets: atom(b"TARGETS")?,
            utf8: atom(b"UTF8_STRING")?,
            plain: atom(b"text/plain")?,
            conn,
            window,
            files: None,
            closed: false,
        })
    }

    fn command(&mut self, cmd: XCmd) -> Result<Option<ClipboardFiles>, ClipboardError> {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::ConnectionExt;
        match cmd {
            XCmd::Clear => {
                self.files = None;
                self.conn
                    .set_selection_owner(0u32, self.clipboard, x11rb::CURRENT_TIME)
                    .map_err(|err| clip_err(err.to_string()))?;
                self.conn.flush().map_err(|err| clip_err(err.to_string()))?;
                Ok(None)
            }
            XCmd::Get => Ok(self.files.clone()),
            XCmd::Set(files) => {
                self.files = Some(files);
                self.conn
                    .set_selection_owner(self.window, self.clipboard, x11rb::CURRENT_TIME)
                    .map_err(|err| clip_err(err.to_string()))?;
                self.conn.flush().map_err(|err| clip_err(err.to_string()))?;
                Ok(None)
            }
        }
    }

    fn poll(&mut self) -> Result<(), String> {
        use x11rb::connection::Connection;
        use x11rb::protocol::Event;
        while let Some(event) = self.conn.poll_for_event().map_err(|err| err.to_string())? {
            if let Event::SelectionRequest(request) = event {
                self.answer(request)?;
            }
        }
        Ok(())
    }

    fn answer(
        &mut self,
        request: x11rb::protocol::xproto::SelectionRequestEvent,
    ) -> Result<(), String> {
        use x11rb::connection::Connection;
        use x11rb::protocol::xproto::{ConnectionExt, PropMode, SelectionNotifyEvent};
        use x11rb::wrapper::ConnectionExt as _;
        let property = if request.property == 0 {
            request.target
        } else {
            request.property
        };
        let mut offered = false;
        if let Some(files) = self.files.clone() {
            if request.target == self.targets {
                let atoms = [
                    self.targets,
                    self.gnome,
                    self.uri_list,
                    self.utf8,
                    self.plain,
                ];
                self.conn
                    .change_property(
                        PropMode::REPLACE,
                        request.requestor,
                        property,
                        x11rb::protocol::xproto::AtomEnum::ATOM,
                        32,
                        5,
                        &bytemuck_atoms(&atoms),
                    )
                    .map_err(|err| err.to_string())?;
                offered = true;
            } else if let Some(name) = self.target_name(request.target) {
                if let Some(bytes) = answer_target(name, &files) {
                    self.conn
                        .change_property8(
                            PropMode::REPLACE,
                            request.requestor,
                            property,
                            request.target,
                            &bytes,
                        )
                        .map_err(|err| err.to_string())?;
                    offered = true;
                }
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
        self.conn
            .send_event(
                false,
                request.requestor,
                x11rb::protocol::xproto::EventMask::NO_EVENT,
                notify,
            )
            .map_err(|err| err.to_string())?;
        self.conn.flush().map_err(|err| err.to_string())?;
        Ok(())
    }

    fn target_name(&self, atom: u32) -> Option<&'static str> {
        if atom == self.gnome {
            Some("x-special/gnome-copied-files")
        } else if atom == self.uri_list {
            Some("text/uri-list")
        } else if atom == self.utf8 {
            Some("UTF8_STRING")
        } else if atom == self.plain {
            Some("text/plain")
        } else {
            None
        }
    }
}

fn bytemuck_atoms(atoms: &[u32; 5]) -> Vec<u8> {
    let mut out = Vec::with_capacity(20);
    for atom in atoms {
        out.extend_from_slice(&atom.to_ne_bytes());
    }
    out
}

/// Read `target` off the X CLIPBOARD with a fresh connection. The owner is the
/// running app, not this connection.
pub fn x11_read_target(target_name: &str) -> Result<Vec<u8>, String> {
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt, EventMask, WindowClass};
    use x11rb::protocol::Event;
    let (conn, screen) =
        x11rb::rust_connection::RustConnection::connect(None).map_err(|err| err.to_string())?;
    let window = conn.generate_id().map_err(|err| err.to_string())?;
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
        &x11rb::protocol::xproto::CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )
    .map_err(|err| err.to_string())?
    .check()
    .map_err(|err| err.to_string())?;
    let atom = |name: &[u8]| -> Result<u32, String> {
        Ok(conn
            .intern_atom(false, name)
            .map_err(|err| err.to_string())?
            .reply()
            .map_err(|err| err.to_string())?
            .atom)
    };
    let clipboard = atom(b"CLIPBOARD")?;
    let target = atom(target_name.as_bytes())?;
    let property = atom(b"AIFM_READ")?;
    conn.convert_selection(window, clipboard, target, property, x11rb::CURRENT_TIME)
        .map_err(|err| err.to_string())?;
    conn.flush().map_err(|err| err.to_string())?;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if let Some(Event::SelectionNotify(_)) =
            conn.poll_for_event().map_err(|err| err.to_string())?
        {
            let reply = conn
                .get_property(
                    false,
                    window,
                    property,
                    x11rb::protocol::xproto::AtomEnum::ANY,
                    0,
                    1_000_000,
                )
                .map_err(|err| err.to_string())?
                .reply()
                .map_err(|err| err.to_string())?;
            return Ok(reply.value);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Err("x11 selection was not delivered".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn gnome_and_uri_list_round_trip_a_cut() {
        let path = std::env::temp_dir().join("aifm-clip-note.txt");
        let files = ClipboardFiles {
            paths: vec![path.clone()],
            op: ClipboardOp::Cut,
        };
        let gnome = encode_gnome(&files);
        let back = decode_gnome(&gnome).unwrap();
        assert_eq!(back.op, ClipboardOp::Cut);
        assert_eq!(back.paths, vec![path.clone()]);
        let uris = encode_uri_list(&files.paths);
        assert!(uris.windows(2).any(|pair| pair == b"\r\n"));
        assert_eq!(decode_uri_list(&uris).unwrap(), vec![path.clone()]);
        let offered = answer_target("x-special/gnome-copied-files", &files).unwrap();
        assert!(offered.starts_with(b"cut\n"));
        assert!(answer_target("text/uri-list", &files)
            .unwrap()
            .starts_with(b"file://"));
        assert!(answer_target("TARGETS", &files).is_none());
    }

    #[test]
    fn a_wayland_client_serves_both_types_for_a_cut() {
        let tmp = tempfile::tempdir().unwrap();
        let sock_path = tmp.path().join("wayland-test");
        let listener = std::os::unix::net::UnixListener::bind(&sock_path).unwrap();
        let path = tmp.path().join("note.txt");
        std::fs::write(&path, b"x").unwrap();
        let files = ClipboardFiles {
            paths: vec![path.clone()],
            op: ClipboardOp::Cut,
        };
        let server = std::thread::spawn(move || fake_compositor(listener));
        offer_once(&sock_path, &files).expect("offer");
        let got = server.join().unwrap();
        assert!(
            got.mimes.iter().any(|mime| mime == "text/uri-list"),
            "{:?}",
            got.mimes
        );
        assert!(
            got.mimes
                .iter()
                .any(|mime| mime == "x-special/gnome-copied-files"),
            "{:?}",
            got.mimes
        );
        let text = String::from_utf8(got.payload).unwrap();
        assert!(text.starts_with("cut\n"), "{text}");
        assert!(text.contains("note.txt"), "{text}");
    }

    #[test]
    fn the_x11_clipboard_serves_a_cut_to_another_client() {
        if std::env::var_os("DISPLAY").is_none() {
            return;
        }
        let _session = session_lock();
        let path = std::env::temp_dir().join("aifm-x11-clip.txt");
        let mut backend = X11Production;
        backend
            .set_files(std::slice::from_ref(&path), ClipboardOp::Cut)
            .unwrap();
        let bytes = x11_read_target("x-special/gnome-copied-files").unwrap();
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.starts_with("cut\n"), "{text}");
        assert!(text.contains("aifm-x11-clip.txt"), "{text}");
        let uris = x11_read_target("text/uri-list").unwrap();
        assert!(uris.starts_with(b"file://"), "{uris:?}");
        backend.clear().unwrap();
    }

    struct Got {
        mimes: Vec<String>,
        payload: Vec<u8>,
    }

    fn fake_compositor(listener: std::os::unix::net::UnixListener) -> Got {
        let (stream, _) = listener.accept().unwrap();
        stream.set_nonblocking(false).unwrap();
        let mut stream = stream;
        let mut mimes = Vec::new();
        // Wait for get_registry, then advertise the two globals.
        let start = recv_msgs(&mut stream).unwrap();
        assert!(!start.is_empty(), "client did not bind a registry");
        let registry = start[0].args_u32().expect("registry id");
        send_global(&mut stream, registry, 1, "wl_seat", 7).unwrap();
        send_global(&mut stream, registry, 2, "wl_data_device_manager", 3).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut asked = false;
        let mut source_id = None;
        let mut payload = Vec::new();
        while Instant::now() < deadline && payload.is_empty() {
            for message in recv_msgs(&mut stream).unwrap_or_default() {
                if let Some(mime) = mime_in(&message) {
                    source_id = Some(message.object);
                    mimes.push(mime);
                }
                if !asked && mimes.len() >= 2 {
                    if let Some(source) = source_id {
                        asked = true;
                        let (read, write) = os_pipe();
                        send_send(&mut stream, source, "x-special/gnome-copied-files", write)
                            .unwrap();
                        drop_fd(write);
                        let mut file = unsafe { std::fs::File::from_raw_fd(read) };
                        file.read_to_end(&mut payload).unwrap();
                    }
                }
            }
        }
        Got { mimes, payload }
    }

    impl WlMsg {
        fn args_u32(&self) -> Option<u32> {
            if self.args.len() < 4 {
                None
            } else {
                Some(u32::from_ne_bytes(
                    self.args[self.args.len() - 4..].try_into().unwrap(),
                ))
            }
        }
    }

    fn mime_in(message: &WlMsg) -> Option<String> {
        let mut args = &message.args[..];
        let text = take_string(&mut args)?;
        if text.contains('/') {
            Some(text)
        } else {
            None
        }
    }

    fn send_global(
        stream: &mut UnixStream,
        registry: u32,
        name: u32,
        interface: &str,
        version: u32,
    ) -> Result<(), String> {
        let mut args = u32_bytes(name);
        args.extend(string_bytes(interface));
        args.extend(u32_bytes(version));
        send_msg(stream, registry, 0, &args, &[])
    }

    fn send_send(
        stream: &mut UnixStream,
        source: u32,
        mime: &str,
        fd: RawFd,
    ) -> Result<(), String> {
        send_msg(stream, source, 1, &string_bytes(mime), &[fd])
    }

    fn os_pipe() -> (RawFd, RawFd) {
        let mut fds = [0; 2];
        let rc = unsafe { libc::pipe(fds.as_mut_ptr()) };
        assert_eq!(rc, 0);
        (fds[0], fds[1])
    }

    fn drop_fd(fd: RawFd) {
        unsafe {
            libc::close(fd);
        }
    }
}
