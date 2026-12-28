//! One main process per data folder (plan 3.8, decision 10).
//!
//! The main process holds the OS lock `state/instance.lock` for its whole life. A
//! second launch finds the lock taken, reads `state/instance.json` and asks the main
//! process over a local channel to open a window, then ends. Whether a file exists is
//! never used to decide who runs: only the lock, and only its holder replaces the
//! channel and `instance.json` (also those a crashed main left behind).
//!
//! The channel is a Unix socket (only the same user may connect: the socket lives in a
//! private folder or is 0600, and the peer's uid is checked) or a Windows named pipe
//! (a fresh name per run, made with `FILE_FLAG_FIRST_PIPE_INSTANCE`, a DACL for the
//! current user only and `PIPE_REJECT_REMOTE_CLIENTS`; the client checks the server's
//! pid). Every request carries the token from `instance.json` (new each run, 0600 on
//! Unix): it keeps out stale and mistaken connections, not the same user's programs,
//! which have the same rights anyway.
//!
//! Protocol, one JSON line each way (at most [`MAX_LINE`] bytes):
//! `{"v":2,"token":"…","cmd":"open_window","dir":"/abs/path","args":[]}` or
//! `{"v":2,"token":"…","cmd":"ping"}`, answered with `{"ok":true,"v":2}` or
//! `{"ok":false,"error":"…","v":2}`.
//! A folder whose name is not Unicode omits `dir` and sends `dir_hex` instead:
//! hex of the path bytes. The Unix socket stored in `endpoint` is that same
//! byte hex with a `hex:` prefix, so a name that is itself hex is not decoded.
//! A Windows pipe name stays an ASCII string.
//!
//! Lock order across the app: instance, then runtime, then install.

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::llm::lock::try_lock_path;
use crate::llm::store::Layout;

/// The protocol version spoken here.
pub const PROTOCOL: u32 = 2;
/// The longest request or answer line, in bytes.
pub const MAX_LINE: usize = 64 * 1024;
/// How long a second launch keeps trying to reach the main process.
pub const FORWARD_WAIT: Duration = Duration::from_secs(3);
/// How long a second launch waits for a main process that answered "closing" to end
/// and give the lock back; then this launch becomes the main process.
pub const CLOSING_WAIT: Duration = Duration::from_secs(10);
const RETRY_EVERY: Duration = Duration::from_millis(100);
/// How long the main process gives one connection for its request and the answer
/// (in all; a client cannot stretch it by sending a byte at a time).
const ANSWER_LIMIT: Duration = Duration::from_secs(2);

/// What a launch asks the main process for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    /// A new window showing `dir` (an absolute path), or the last active window's
    /// folder when `None`.
    OpenWindow {
        #[serde(default)]
        dir: Option<PathBuf>,
        #[serde(default)]
        args: Vec<String>,
        /// `XDG_ACTIVATION_TOKEN` from the launch that asked, when it is a
        /// usable token. Applying it to the live window is a separate step;
        /// see [`activation_limit`].
        #[serde(default)]
        activation: Option<String>,
    },
    /// Only checks that the main process answers.
    Ping,
}

/// Written by the main process to `state/instance.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceInfo {
    pub v: u32,
    pub pid: u32,
    /// Seconds since 1970.
    pub started: u64,
    pub exe: String,
    pub token: String,
    /// The socket path or pipe name.
    pub endpoint: String,
    /// See [`privilege`]. Empty in files from before it was written.
    #[serde(default)]
    pub privilege: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub v: u32,
}

impl Reply {
    fn ok() -> Self {
        Reply {
            ok: true,
            error: None,
            v: PROTOCOL,
        }
    }

    fn error(why: &str) -> Self {
        Reply {
            ok: false,
            error: Some(why.to_string()),
            v: PROTOCOL,
        }
    }
}

/// Error texts in a [`Reply`].
pub const BAD_TOKEN: &str = "wrong token";
pub const BAD_VERSION: &str = "other protocol version";
pub const TOO_LONG: &str = "request too long";
pub const NOT_ABSOLUTE: &str = "the folder must be an absolute path";
/// Hex that is not a path, or a path this process could not put on the line.
pub const BAD_PATH: &str = "the folder path could not be read";
/// The main process is ending: try again, then become the main process.
pub const CLOSING: &str = "busy, closing";

/// The result of [`start`].
pub enum Start {
    /// This process is the main one; it holds the lock and serves the channel.
    Primary(Primary),
    /// The main process took the request; this launch should end with code 0.
    Forwarded,
    /// The lock could not be taken at all (no data folder, no write access, …). The app
    /// should open in emergency mode without the local AI runtime and installs.
    Unlocked(String),
    /// Another process holds the lock but did not take the request.
    Refused(Refusal),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// No answer within [`FORWARD_WAIT`].
    NotAnswering { pid: Option<u32> },
    /// The main process speaks another protocol version (another app version).
    OtherVersion { theirs: u32 },
    /// It answered with an error.
    Rejected(String),
    /// This launch could not build the line, so nothing was sent.
    Unsent(String),
    /// It runs with other rights (elevated or not on Windows, another user on Unix):
    /// its channel cannot be reached, and a second main process must not start.
    OtherPrivileges,
    /// It said it is closing but did not end within [`CLOSING_WAIT`].
    StillClosing { pid: Option<u32> },
}

impl Refusal {
    pub fn message(&self, lang: crate::config::Language) -> String {
        let pid = match self {
            Refusal::NotAnswering { pid } | Refusal::StillClosing { pid } => *pid,
            _ => None,
        };
        let tight = pid.map(|p| format!("(pid {p})")).unwrap_or_default();
        let spaced = pid.map(|p| format!(" (pid {p})")).unwrap_or_default();
        match self {
            Refusal::NotAnswering { .. } => crate::config::fill(lang, [
                    "이미 실행 중인 앱이 응답하지 않습니다{}. 그 앱을 닫거나 잠시 뒤 다시 실행하세요.",
                    "The app that is already running does not answer{}. Close it or try again in a moment.",
                    "すでに起動しているアプリが応答しません{}。そのアプリを閉じるか、しばらくしてからもう一度起動してください。",
                    "已经在运行的应用没有响应{}。请关闭它，或稍后再启动。",
                    "La aplicación que ya está en ejecución no responde{}. Ciérrela o inténtelo de nuevo dentro de un momento.",
                    "Die bereits laufende App antwortet nicht{}. Schließen Sie sie oder starten Sie sie gleich noch einmal.",
                ], &[&if lang == crate::config::Language::Korean {
                    &tight
                } else {
                    &spaced
                }]),
            Refusal::OtherVersion { .. } => lang
                .pick([
                    "이미 실행 중인 앱의 버전이 다릅니다. 앱을 업데이트한 뒤 다시 시작하세요.",
                    "The app that is already running is another version. Update the app, then start it again.",
                    "すでに起動しているアプリのバージョンが違います。アプリを更新してからもう一度起動してください。",
                    "已经在运行的应用版本不同。请更新应用后再启动。",
                    "La aplicación que ya está en ejecución es otra versión. Actualícela y vuelva a iniciarla.",
                    "Die bereits laufende App hat eine andere Version. Aktualisieren Sie die App und starten Sie sie erneut.",
                ])
                .to_string(),
            Refusal::Rejected(why) => crate::config::fill(lang, [
                    "이미 실행 중인 앱이 요청을 거절했습니다: {}",
                    "The app that is already running refused the request: {}",
                    "すでに起動しているアプリが要求を拒否しました: {}",
                    "已经在运行的应用拒绝了请求: {}",
                    "La aplicación que ya está en ejecución rechazó la solicitud: {}",
                    "Die bereits laufende App hat die Anfrage abgelehnt: {}",
                ], &[&why]),
            Refusal::Unsent(why) => crate::config::fill(lang, [
                    "이쪽에서 보낼 요청을 만들지 못했습니다: {}",
                    "This launch could not build the request to send: {}",
                    "こちらで送る要求を作れませんでした: {}",
                    "这边没能生成要发送的请求: {}",
                    "Este inicio no pudo preparar la solicitud: {}",
                    "Dieser Start konnte die zu sendende Anfrage nicht erzeugen: {}",
                ], &[&why]),
            Refusal::OtherPrivileges => lang
                .pick([
                    "이미 실행 중인 앱이 다른 권한(관리자/일반 또는 다른 사용자)으로 실행 중입니다. 그 앱을 쓰거나, 닫은 뒤 다시 실행하세요.",
                    "The app that is already running has different privileges (administrator or not, or another user). Use that app, or close it and start again.",
                    "すでに起動しているアプリが別の権限（管理者/一般、または別のユーザー）で動いています。そのアプリを使うか、閉じてからもう一度起動してください。",
                    "已经在运行的应用使用了不同的权限（管理员/普通用户，或另一个用户）。请使用那个应用，或关闭后再启动。",
                    "La aplicación que ya está en ejecución tiene otros privilegios (administrador o no, u otro usuario). Úsela o ciérrela y vuelva a iniciarla.",
                    "Die bereits laufende App hat andere Rechte (Administrator oder nicht, oder ein anderer Benutzer). Benutzen Sie sie oder schließen Sie sie und starten Sie neu.",
                ])
                .to_string(),
            Refusal::StillClosing { .. } => crate::config::fill(lang, [
                    "이미 실행 중인 앱이 종료 중인데 끝나지 않습니다{}. 잠시 뒤 다시 실행하세요.",
                    "The app that is already running is closing but has not finished{}. Try again in a moment.",
                    "すでに起動しているアプリが終了中ですが、終わりません{}。しばらくしてからもう一度起動してください。",
                    "已经在运行的应用正在退出，但还没结束{}。请稍后再启动。",
                    "La aplicación que ya está en ejecución se está cerrando, pero no termina{}. Inténtelo de nuevo dentro de un momento.",
                    "Die bereits laufende App wird gerade beendet, ist aber noch nicht fertig{}. Starten Sie sie gleich noch einmal.",
                ], &[&if lang == crate::config::Language::Korean {
                    &tight
                } else {
                    &spaced
                }]),
        }
    }
}

/// Decides at start-up whether this process is the main one. If another process holds
/// the lock, sends it `cmd`, trying again every 100 ms for up to [`FORWARD_WAIT`] (it
/// may just be starting). A main process that answers "closing" is waited for up to
/// [`CLOSING_WAIT`]: once it gives the lock back, this process becomes the main one.
/// Call it first thing in `main`, before anything writes files.
pub fn start(layout: Option<&Layout>, cmd: &Command) -> Start {
    start_within(layout, cmd, FORWARD_WAIT, CLOSING_WAIT)
}

fn start_within(
    layout: Option<&Layout>,
    cmd: &Command,
    wait: Duration,
    closing_wait: Duration,
) -> Start {
    let Some(layout) = layout else {
        return Start::Unlocked("no per-user data folder was found".into());
    };
    let mut deadline = Instant::now() + wait;
    let mut closing_since: Option<Instant> = None;
    let mut pid = None;
    loop {
        // A lock file this user may only read still locks; another main process, of
        // any rights, is only said to be there when it holds the lock.
        match try_lock_path(&layout.instance_lock_file()) {
            Err(e) => return Start::Unlocked(e),
            Ok(Some(lock)) => return Start::Primary(Primary::open(layout, lock)),
            Ok(None) => {}
        }
        match forward_once(layout, cmd, deadline) {
            Ok(()) => return Start::Forwarded,
            Err(Attempt::Final(r)) => return Start::Refused(r),
            Err(Attempt::Again(p)) => pid = p.or(pid),
            Err(Attempt::Closing(p)) => {
                pid = p.or(pid);
                let since = *closing_since.get_or_insert_with(Instant::now);
                deadline = deadline.max(since + closing_wait);
            }
        }
        if Instant::now() >= deadline {
            return Start::Refused(match closing_since {
                Some(_) => Refusal::StillClosing { pid },
                None => Refusal::NotAnswering { pid },
            });
        }
        std::thread::sleep(RETRY_EVERY);
    }
}

/// For tests: whether the lock can be taken within a few seconds. Another test's child
/// process can hold a copy of a lock for a moment, between its fork and its exec.
#[cfg(test)]
pub(crate) fn lock_given_back(layout: &Layout) -> bool {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        if lock_only(layout).unwrap().is_some() {
            return true;
        }
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Takes only the instance lock (tests use it to play a main process that never
/// answers).
#[doc(hidden)]
pub fn lock_only(layout: &Layout) -> Result<Option<File>, String> {
    try_lock_path(&layout.instance_lock_file())
}

enum Attempt {
    /// Not reached this time (the main process may be starting); the pid it wrote, if
    /// read.
    Again(Option<u32>),
    /// It is closing; the pid it wrote.
    Closing(Option<u32>),
    Final(Refusal),
}

/// How a failed read of `instance.json` is retried.
///
/// Windows can return [`std::io::ErrorKind::PermissionDenied`] while a delete of
/// that file is still pending, so the launch tries again. A pipe whose server
/// pid is not the one in the file is not this read: the exchange reports it and
/// the launch still ends at [`Refusal::NotAnswering`]. On Unix the same error
/// is another user's file, mode `000` included, and it is final.
fn classify_instance_read(error: &std::io::Error) -> Attempt {
    if error.kind() == std::io::ErrorKind::PermissionDenied {
        permission_denied_reading_instance()
    } else {
        Attempt::Again(None)
    }
}

#[cfg(windows)]
fn permission_denied_reading_instance() -> Attempt {
    Attempt::Again(None)
}

#[cfg(not(windows))]
fn permission_denied_reading_instance() -> Attempt {
    Attempt::Final(Refusal::OtherPrivileges)
}

fn forward_once(layout: &Layout, cmd: &Command, deadline: Instant) -> Result<(), Attempt> {
    let text = std::fs::read_to_string(layout.instance_info_file())
        .map_err(|e| classify_instance_read(&e))?;
    let value: serde_json::Value = serde_json::from_str(&text).map_err(|_| Attempt::Again(None))?;
    let theirs = value.get("v").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    let pid = value.get("pid").and_then(|v| v.as_u64()).map(|p| p as u32);
    if theirs != PROTOCOL {
        return Err(Attempt::Final(Refusal::OtherVersion { theirs }));
    }
    if let Some(p) = value.get("privilege").and_then(|v| v.as_str()) {
        if p != privilege() {
            return Err(Attempt::Final(Refusal::OtherPrivileges));
        }
    }
    let info: InstanceInfo = serde_json::from_value(value).map_err(|_| Attempt::Again(pid))?;
    // A path that cannot be written on the line stops here. It is not sent as
    // JSON null, which the main process would answer as another protocol.
    let line = match request_line(&info.token, cmd) {
        Ok(line) => line,
        Err(why) => return Err(Attempt::Final(Refusal::Unsent(why))),
    };
    // The exchange runs on its own thread so that a main process that never answers
    // cannot hold this launch past the deadline (Windows pipes have no read timeout).
    let left = deadline.saturating_duration_since(Instant::now());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(imp::exchange(&info, &line, left));
    });
    let reply = match rx.recv_timeout(left) {
        Ok(Ok(reply)) => reply,
        _ => return Err(Attempt::Again(pid)),
    };
    let reply: Reply = serde_json::from_str(&reply).map_err(|_| Attempt::Again(pid))?;
    if reply.ok {
        Ok(())
    } else if reply.v != PROTOCOL {
        Err(Attempt::Final(Refusal::OtherVersion { theirs: reply.v }))
    } else if reply.error.as_deref() == Some(CLOSING) {
        Err(Attempt::Closing(pid))
    } else if reply.error.as_deref() == Some(BAD_TOKEN) {
        // instance.json was being replaced by a new main process.
        Err(Attempt::Again(pid))
    } else {
        Err(Attempt::Final(Refusal::Rejected(
            reply.error.unwrap_or_default(),
        )))
    }
}

fn request_line(token: &str, cmd: &Command) -> Result<String, String> {
    let mut obj = serde_json::Map::new();
    obj.insert("v".into(), PROTOCOL.into());
    obj.insert("token".into(), token.into());
    match cmd {
        Command::Ping => {
            obj.insert("cmd".into(), "ping".into());
        }
        Command::OpenWindow {
            dir,
            args,
            activation,
        } => {
            obj.insert("cmd".into(), "open_window".into());
            if let Some(token) = activation.as_deref().and_then(sanitize_activation_token) {
                obj.insert("activation".into(), token.into());
            }
            if let Some(dir) = dir {
                // Unicode stays in `dir`. Anything else is hex, and `dir` is omitted,
                // so a byte that is not UTF-8 is not replaced with U+FFFD.
                match dir.to_str() {
                    Some(text) => {
                        obj.insert("dir".into(), text.into());
                    }
                    None => {
                        obj.insert("dir_hex".into(), path_hex(dir)?.into());
                    }
                }
            }
            obj.insert(
                "args".into(),
                serde_json::to_value(args).map_err(|e| e.to_string())?,
            );
        }
    }
    let mut line = serde_json::Value::Object(obj).to_string();
    line.push('\n');
    Ok(line)
}

/// Hex of the path's own bytes. See [`path_from_hex`].
fn path_hex(path: &Path) -> Result<String, String> {
    #[cfg(any(unix, windows))]
    {
        Ok(hex::encode(raw_path_bytes(path)))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Err(BAD_PATH.to_string())
    }
}

/// Restores a folder from `dir_hex`. An odd number of hex digits does not
/// decode, on either platform. On Windows an odd number of bytes after a
/// successful decode is also refused: a `u16` was split.
fn path_from_hex(text: &str) -> Result<PathBuf, ()> {
    let bytes = hex::decode(text).map_err(|_| ())?;
    #[cfg(any(unix, windows))]
    {
        path_from_raw(&bytes)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = bytes;
        Err(())
    }
}

#[cfg(unix)]
fn raw_path_bytes(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().to_vec()
}

#[cfg(unix)]
fn path_from_raw(bytes: &[u8]) -> Result<PathBuf, ()> {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    Ok(PathBuf::from(OsStr::from_bytes(bytes)))
}

#[cfg(windows)]
fn raw_path_bytes(path: &Path) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt;
    let mut bytes = Vec::new();
    for unit in path.as_os_str().encode_wide() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

#[cfg(windows)]
fn path_from_raw(bytes: &[u8]) -> Result<PathBuf, ()> {
    if !bytes.len().is_multiple_of(2) {
        return Err(());
    }
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|unit| u16::from_le_bytes([unit[0], unit[1]]))
        .collect();
    Ok(PathBuf::from(OsString::from_wide(&units)))
}

/// Checks one request line against `token`.
pub fn parse_request(line: &[u8], token: &str) -> Result<Command, Reply> {
    if line.len() > MAX_LINE {
        return Err(Reply::error(TOO_LONG));
    }
    let v: serde_json::Value =
        serde_json::from_slice(line).map_err(|e| Reply::error(&format!("bad request: {e}")))?;
    if v.get("v").and_then(|v| v.as_u64()) != Some(PROTOCOL as u64) {
        return Err(Reply::error(BAD_VERSION));
    }
    if !v
        .get("token")
        .and_then(|t| t.as_str())
        .is_some_and(|t| same_token(t, token))
    {
        return Err(Reply::error(BAD_TOKEN));
    }
    match v.get("cmd").and_then(|c| c.as_str()) {
        Some("ping") => Ok(Command::Ping),
        Some("open_window") => open_window(&v),
        _ => Err(Reply::error("bad request: unknown command")),
    }
}

fn open_window(v: &serde_json::Value) -> Result<Command, Reply> {
    let args = match v.get("args") {
        None | Some(serde_json::Value::Null) => Vec::new(),
        Some(args) => serde_json::from_value(args.clone())
            .map_err(|e| Reply::error(&format!("bad request: {e}")))?,
    };
    let dir = folder_of(v)?;
    if let Some(dir) = &dir {
        if !dir.is_absolute() {
            return Err(Reply::error(NOT_ABSOLUTE));
        }
    }
    let activation = v
        .get("activation")
        .and_then(|value| value.as_str())
        .and_then(sanitize_activation_token);
    Ok(Command::OpenWindow {
        dir,
        args,
        activation,
    })
}

/// Longest activation token this process will forward.
pub const ACTIVATION_TOKEN_MAX: usize = 4096;

/// A token the compositor can use: non-empty, no spaces or control bytes,
/// and no longer than [`ACTIVATION_TOKEN_MAX`]. Anything else is dropped.
pub fn sanitize_activation_token(raw: &str) -> Option<String> {
    let token = raw.trim();
    if token.is_empty() || token.len() > ACTIVATION_TOKEN_MAX {
        return None;
    }
    if !token
        .bytes()
        .all(|b| b.is_ascii_graphic() && b != b'"' && b != b'\\')
    {
        return None;
    }
    Some(token.to_string())
}

/// Reads `XDG_ACTIVATION_TOKEN` and removes it so a child does not reuse it.
pub fn take_activation_token() -> Option<String> {
    let raw = std::env::var("XDG_ACTIVATION_TOKEN").ok()?;
    std::env::remove_var("XDG_ACTIVATION_TOKEN");
    sanitize_activation_token(&raw)
}

static FORWARDED_ACTIVATION: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// Keeps a sanitized token from a second launch until the window is raised.
pub fn remember_activation(token: Option<String>) {
    if let Some(token) = token.as_deref().and_then(sanitize_activation_token) {
        *FORWARDED_ACTIVATION
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(token);
    }
}

/// The token kept by [`remember_activation`], if any.
pub fn take_forwarded_activation() -> Option<String> {
    FORWARDED_ACTIVATION
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .take()
}

/// Why a forwarded token is not applied to the live window.
///
/// eframe 0.29 builds the window through winit 0.30 and does not expose
/// `xdg_activation_v1`. Activating a surface needs the same Wayland
/// connection that owns that `wl_surface`. A second client, or a token
/// applied from another connection, is not valid. This crate cannot add a
/// Wayland client dependency for that call: `Cargo.toml` may change only
/// for the xz decoder, and `vendor/` is not patched. The token is still
/// read, checked, and forwarded so a later stack that can activate the
/// surface has it. Until then the window is raised with
/// `ViewportCommand::Focus`.
pub fn activation_limit() -> &'static str {
    "eframe 0.29 does not expose xdg-activation-v1 on winit's Wayland connection, and this build cannot add a Wayland client or patch vendor/"
}

/// `dir_hex` when it is present, otherwise the `dir` string. Both together use
/// `dir_hex`: that is the lossless one. Hex that does not decode is [`BAD_PATH`].
fn folder_of(v: &serde_json::Value) -> Result<Option<PathBuf>, Reply> {
    if let Some(hex) = v.get("dir_hex").filter(|value| !value.is_null()) {
        let text = hex.as_str().ok_or_else(|| Reply::error(BAD_PATH))?;
        return path_from_hex(text)
            .map(Some)
            .map_err(|_| Reply::error(BAD_PATH));
    }
    match v.get("dir") {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(text)) => Ok(Some(PathBuf::from(text))),
        Some(_) => Err(Reply::error("bad request: dir")),
    }
}

/// Compares tokens in a time that does not depend on where they differ. `black_box`
/// keeps the compiler from turning the fold into a loop that stops at the first
/// difference.
fn same_token(a: &str, b: &str) -> bool {
    use std::hint::black_box;
    let (a, b) = (a.as_bytes(), b.as_bytes());
    a.len() == b.len()
        && a.iter().zip(b).fold(0u8, |d, (x, y)| {
            black_box(d | (black_box(*x) ^ black_box(*y)))
        }) == 0
}

/// Who runs this process, as far as reaching its channel goes: the user id on Unix,
/// whether it runs elevated on Windows (a normal process cannot open the pipe of an
/// elevated one, and the other way round must not start a second main process).
pub fn privilege() -> String {
    imp::privilege()
}

/// Filesystem path of a Unix socket named by [`InstanceInfo::endpoint`].
///
/// The file stores `hex:` and the hex of the socket's bytes. A value without
/// that prefix is the path as written.
#[cfg(unix)]
#[doc(hidden)]
pub fn unix_endpoint_path(endpoint: &str) -> PathBuf {
    imp::endpoint_path(endpoint)
}

/// Reads one line of at most [`MAX_LINE`] bytes; `None` when longer or cut off.
fn read_line(r: impl Read) -> std::io::Result<Option<Vec<u8>>> {
    let mut buf = Vec::new();
    BufReader::new(r.take(MAX_LINE as u64 + 1)).read_until(b'\n', &mut buf)?;
    if buf.last() != Some(&b'\n') {
        return Ok(None);
    }
    buf.pop();
    Ok(Some(buf))
}

type Waker = Arc<Mutex<Option<Box<dyn Fn() + Send>>>>;

/// Runs on the answering thread after a command is queued and before its reply
/// is written. Tests hold that write so drop waits for it.
#[cfg(test)]
type BeforeReply = Arc<Mutex<Option<Box<dyn FnMut() + Send>>>>;

/// What a connection handler needs.
#[derive(Clone)]
struct Serve {
    token: String,
    tx: mpsc::Sender<Command>,
    waker: Waker,
    /// Set while the app ends: requests are answered [`CLOSING`], not queued. Queuing
    /// happens under this lock, so after [`Primary::begin_closing`] none is accepted.
    closing: Arc<Mutex<bool>>,
    /// The user id a connection must come from (Unix); `None`: this process's.
    #[cfg_attr(not(unix), allow(dead_code))]
    peer_uid: Option<u32>,
    /// Connections whose reply has not been written yet.
    inflight: Arc<AtomicUsize>,
    /// See [`BeforeReply`].
    #[cfg(test)]
    before_reply: BeforeReply,
}

/// One accepted connection whose reply is still being written.
struct InFlight(Arc<AtomicUsize>);

impl InFlight {
    fn enter(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::SeqCst);
        InFlight(count.clone())
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Serve {
    /// Answers one connection: reads its request, hands it to the app, replies.
    fn answer(&self, mut conn: impl Read + Write) {
        let reply = match read_line(&mut conn) {
            Ok(Some(line)) => match parse_request(&line, &self.token) {
                Ok(cmd) => {
                    let queued = {
                        let closing = self.closing.lock().unwrap_or_else(|e| e.into_inner());
                        if *closing {
                            None
                        } else {
                            let ping = matches!(cmd, Command::Ping);
                            if !ping {
                                let _ = self.tx.send(cmd);
                            }
                            Some(!ping)
                        }
                    };
                    match queued {
                        None => Reply::error(CLOSING),
                        Some(woke) => {
                            if woke {
                                if let Some(wake) =
                                    &*self.waker.lock().unwrap_or_else(|e| e.into_inner())
                                {
                                    wake();
                                }
                            }
                            Reply::ok()
                        }
                    }
                }
                Err(r) => r,
            },
            Ok(None) => Reply::error(TOO_LONG),
            Err(_) => return,
        };
        let mut out = serde_json::to_string(&reply).unwrap_or_default();
        out.push('\n');
        #[cfg(test)]
        if let Some(hook) = self
            .before_reply
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            hook();
        }
        let _ = conn.write_all(out.as_bytes());
        let _ = conn.flush();
    }
}

/// The main process's side: the lock, the channel and its thread. Dropping it stops
/// the channel and removes the socket and `instance.json`, then gives the lock back.
pub struct Primary {
    _lock: File,
    info_file: PathBuf,
    /// Set when the channel could not be opened: this process still is the main one
    /// (it holds the lock), but second launches cannot reach it.
    pub channel_error: Option<String>,
    endpoint: Option<String>,
    rx: mpsc::Receiver<Command>,
    waker: Waker,
    closing: Arc<Mutex<bool>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// Whether this process wrote `instance.json` (and so removes it).
    wrote_info: bool,
    /// Replies still being written. Drop waits for these, on the same deadline as
    /// the channel thread, before the lock is given back.
    inflight: Arc<AtomicUsize>,
    /// See [`BeforeReply`].
    #[cfg(test)]
    before_reply: BeforeReply,
    /// Called at the end of [`Drop::drop`], before the lock file field is destroyed.
    /// That field drop is what releases the OS lock, and it happens after `drop`
    /// returns, so a stamp taken after `drop(primary)` can be later than the next
    /// process's open.
    #[cfg(test)]
    pub(crate) on_releasing: Option<Box<dyn FnOnce() + Send>>,
}

impl Primary {
    fn open(layout: &Layout, lock: File) -> Primary {
        Self::open_with(layout, lock, None)
    }

    fn open_with(layout: &Layout, lock: File, peer_uid: Option<u32>) -> Primary {
        let (tx, rx) = mpsc::channel();
        let waker: Waker = Arc::default();
        let closing: Arc<Mutex<bool>> = Arc::default();
        let stop = Arc::new(AtomicBool::new(false));
        let info_file = layout.instance_info_file();
        let inflight = Arc::new(AtomicUsize::new(0));
        // The lock holder's: a crashed main process's file must not point launches at
        // its pid while this one has no channel.
        let _ = std::fs::remove_file(&info_file);
        let mut p = Primary {
            _lock: lock,
            info_file,
            channel_error: None,
            endpoint: None,
            rx,
            waker: waker.clone(),
            closing: closing.clone(),
            stop: stop.clone(),
            thread: None,
            wrote_info: false,
            inflight: inflight.clone(),
            #[cfg(test)]
            before_reply: Arc::default(),
            #[cfg(test)]
            on_releasing: None,
        };
        let token = match random_hex(32) {
            Ok(t) => t,
            Err(e) => {
                p.channel_error = Some(e);
                return p;
            }
        };
        let serve = Serve {
            token: token.clone(),
            tx,
            waker,
            closing,
            peer_uid,
            inflight,
            #[cfg(test)]
            before_reply: p.before_reply.clone(),
        };
        let opened = imp::listen(layout, &token, serve, stop).and_then(|(endpoint, thread)| {
            p.endpoint = Some(endpoint.clone());
            p.thread = Some(thread);
            let info = InstanceInfo {
                v: PROTOCOL,
                pid: std::process::id(),
                started: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
                exe: std::env::current_exe()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                token,
                endpoint,
                privilege: privilege(),
            };
            write_private(&p.info_file, &serde_json::to_vec(&info).unwrap_or_default())
                .map_err(|e| format!("Cannot write {}: {}", p.info_file.display(), e))?;
            p.wrote_info = true;
            Ok(())
        });
        if let Err(e) = opened {
            p.channel_error = Some(e);
        }
        p
    }

    /// The next request from another launch, if one came.
    pub fn try_recv(&self) -> Option<Command> {
        self.rx.try_recv().ok()
    }

    /// Waits up to `wait` for the next request.
    pub fn recv_timeout(&self, wait: Duration) -> Option<Command> {
        self.rx.recv_timeout(wait).ok()
    }

    /// Called (from the channel's thread) after each request is queued, for example
    /// `egui::Context::request_repaint`.
    pub fn set_waker(&self, wake: impl Fn() + Send + 'static) {
        *self.waker.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(wake));
    }

    /// The app is ending: from now on launches are answered [`CLOSING`] (they wait,
    /// then become the main process once this one gives the lock back). Returns the
    /// requests accepted before and not yet taken, so none is lost.
    pub fn begin_closing(&self) -> Vec<Command> {
        let mut closing = self.closing.lock().unwrap_or_else(|e| e.into_inner());
        *closing = true;
        let mut left = Vec::new();
        while let Ok(cmd) = self.rx.try_recv() {
            left.push(cmd);
        }
        left
    }

    /// The app goes on after all (it had requests left to open).
    pub fn cancel_closing(&self) {
        *self.closing.lock().unwrap_or_else(|e| e.into_inner()) = false;
    }

    /// Runs `hook` on the answering thread, after a command is queued and before
    /// its reply is written.
    #[cfg(test)]
    pub(crate) fn set_before_reply(&self, hook: impl FnMut() + Send + 'static) {
        *self.before_reply.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(hook));
    }
}

impl Drop for Primary {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // The command is queued before its reply is written. A process that
        // stops as soon as it sees the command (the stand-in test does) used to
        // exit here and cut that write off. The launch read a line with no
        // newline, treated the forward as failed, and took the lock. Finish the
        // replies first. The channel thread looks at `stop` only between
        // connections, so join it as well: connect until it has seen `stop` (one
        // wake could come before it waits again). Both waits share `until`. A
        // stuck thread and a stuck client together hold the lock for one
        // [`ANSWER_LIMIT`], not one each.
        let until = Instant::now() + ANSWER_LIMIT;
        if let Some(t) = self.thread.take() {
            loop {
                if let Some(endpoint) = &self.endpoint {
                    imp::wake(endpoint);
                }
                if t.is_finished() {
                    let _ = t.join();
                    break;
                }
                if Instant::now() >= until {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        while self.inflight.load(Ordering::SeqCst) > 0 && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        // The OS lock is the `_lock` field, destroyed after this function returns.
        // Sample here so a test's "released" time is still before the next process
        // can take the lock and finish opening.
        #[cfg(test)]
        if let Some(hook) = self.on_releasing.take() {
            hook();
        }
        if self.wrote_info {
            let _ = std::fs::remove_file(&self.info_file);
        }
        if let Some(endpoint) = &self.endpoint {
            imp::remove(endpoint);
        }
    }
}

/// Writes `bytes` to `path` atomically, readable by this user only (Unix).
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    // tempfile creates its files 0600 on Unix.
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

fn random_hex(len: usize) -> Result<String, String> {
    let mut b = vec![0u8; len];
    getrandom::getrandom(&mut b).map_err(|e| format!("no random numbers: {e}"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// A short name for the data folder, so two data folders never share a channel.
fn folder_tag(layout: &Layout) -> String {
    use sha2::{Digest, Sha256};
    let h = Sha256::digest(layout.root.to_string_lossy().as_bytes());
    h[..6].iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(unix)]
mod imp {
    use super::*;
    use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};

    /// A connection with one time limit for everything read and written on it.
    pub(super) struct Timed<'a> {
        pub conn: &'a UnixStream,
        pub until: Instant,
    }

    impl Timed<'_> {
        fn left(&self) -> std::io::Result<Duration> {
            let left = self.until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            Ok(left)
        }
    }

    impl Read for Timed<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.conn.set_read_timeout(Some(self.left()?))?;
            (&mut &*self.conn).read(buf)
        }
    }

    impl Write for Timed<'_> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.conn.set_write_timeout(Some(self.left()?))?;
            (&mut &*self.conn).write(buf)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    pub fn privilege() -> String {
        format!("uid {}", euid())
    }

    /// Longest socket path used (`sun_path` is 104 bytes on macOS, 108 on Linux).
    const MAX_SOCKET_PATH: usize = 100;

    pub(super) fn euid() -> u32 {
        // SAFETY: geteuid has no preconditions.
        unsafe { libc::geteuid() }
    }

    /// A folder only this user can use: created 0700 when missing; refused when it is
    /// a link or someone else's, and made 0700 when looser.
    pub(super) fn private_dir(dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("Cannot create {}: {}", dir.display(), e))?;
        let meta = std::fs::symlink_metadata(dir)
            .map_err(|e| format!("Cannot read {}: {}", dir.display(), e))?;
        if !meta.is_dir() || meta.uid() != euid() {
            return Err(format!("{} is not a private folder", dir.display()));
        }
        if meta.mode() & 0o077 != 0 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("Cannot protect {}: {}", dir.display(), e))?;
        }
        Ok(())
    }

    #[cfg(test)]
    thread_local! {
        /// When set, `socket_path` skips `$XDG_RUNTIME_DIR` so a test can put the
        /// socket under a data folder whose name is not Unicode.
        pub(super) static IGNORE_RUNTIME_DIR: std::cell::Cell<bool> =
            const { std::cell::Cell::new(false) };
    }

    /// Where the socket goes: `$XDG_RUNTIME_DIR/ai-file-manager/` (Linux), else
    /// `state/ipc/instance.sock`, else a private folder in the temp dir when that path
    /// is too long for a socket. Only these own folders are made private, never the
    /// data folder's `state`.
    pub fn socket_path(layout: &Layout) -> Result<PathBuf, String> {
        #[cfg(test)]
        if IGNORE_RUNTIME_DIR.with(std::cell::Cell::get) {
            return socket_path_in(layout, None);
        }
        let run = std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty());
        socket_path_in(
            layout,
            run.filter(|_| cfg!(target_os = "linux")).map(PathBuf::from),
        )
    }

    pub(super) fn socket_path_in(layout: &Layout, run: Option<PathBuf>) -> Result<PathBuf, String> {
        let name = format!("instance-{}.sock", folder_tag(layout));
        let mut tried = Vec::new();
        if let Some(run) = run {
            let dir = run.join("ai-file-manager");
            tried.push((dir.join(&name), dir));
        }
        let ipc = layout.root.join("state").join("ipc");
        tried.push((ipc.join("instance.sock"), ipc));
        let tmp = std::env::temp_dir().join(format!("ai-file-manager-{}", euid()));
        tried.push((tmp.join(&name), tmp));
        let mut last = String::from("no socket path");
        for (path, dir) in tried {
            if path.as_os_str().len() > MAX_SOCKET_PATH {
                last = format!("{} is too long for a socket", path.display());
                continue;
            }
            match private_dir(&dir) {
                Ok(()) => return Ok(path),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    pub fn listen(
        layout: &Layout,
        _token: &str,
        serve: Serve,
        stop: Arc<AtomicBool>,
    ) -> Result<(String, JoinHandle<()>), String> {
        let path = socket_path(layout)?;
        // Only the lock holder gets here: a socket left at this path is a crashed main
        // process's. Anything else there is left alone.
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            if !meta.file_type().is_socket() {
                return Err(format!("{} exists and is not a socket", path.display()));
            }
            let _ = std::fs::remove_file(&path);
        }
        let listener = UnixListener::bind(&path)
            .map_err(|e| format!("Cannot listen on {}: {}", path.display(), e))?;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        // Hex of the bound path, not `display()`: a byte that is not UTF-8 would
        // become U+FFFD and the next launch would connect to a different file.
        let endpoint = wire_endpoint(&path);
        let thread = std::thread::Builder::new()
            .name("instance-channel".into())
            .spawn(move || {
                for conn in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(conn) = conn else { continue };
                    if peer_uid(&conn) != Some(serve.peer_uid.unwrap_or_else(euid)) {
                        continue;
                    }
                    let serve = serve.clone();
                    let gate = InFlight::enter(&serve.inflight);
                    std::thread::spawn(move || {
                        let _gate = gate;
                        serve.answer(Timed {
                            conn: &conn,
                            until: Instant::now() + ANSWER_LIMIT,
                        });
                    });
                }
            })
            .map_err(|e| format!("Cannot start the channel thread: {e}"))?;
        Ok((endpoint, thread))
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn peer_uid(conn: &UnixStream) -> Option<u32> {
        use std::os::unix::io::AsRawFd;
        let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: the descriptor is open; `cred` and `len` describe a valid buffer.
        let rc = unsafe {
            libc::getsockopt(
                conn.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                &mut cred as *mut libc::ucred as *mut libc::c_void,
                &mut len,
            )
        };
        (rc == 0).then_some(cred.uid)
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    fn peer_uid(conn: &UnixStream) -> Option<u32> {
        use std::os::unix::io::AsRawFd;
        let (mut uid, mut gid) = (0, 0);
        // SAFETY: the descriptor is open; both out-pointers are valid.
        let rc = unsafe { libc::getpeereid(conn.as_raw_fd(), &mut uid, &mut gid) };
        (rc == 0).then_some(uid)
    }

    /// Prefix on a hex endpoint. A bare name such as `cafe` is valid hex, so the
    /// prefix is what says the value is bytes and not the path text.
    const ENDPOINT_HEX: &str = "hex:";

    /// Hex of a socket path's bytes, stored in [`InstanceInfo::endpoint`].
    /// Every path is stored this way, including one whose text is Unicode.
    pub(super) fn wire_endpoint(path: &Path) -> String {
        use std::os::unix::ffi::OsStrExt;
        let encoded = hex::encode(path.as_os_str().as_bytes());
        format!("{ENDPOINT_HEX}{encoded}")
    }

    /// Inverse of [`wire_endpoint`].
    ///
    /// Only a value that starts with [`ENDPOINT_HEX`] is decoded. A value
    /// without the prefix is the path as written: `cafe` stays the relative
    /// name, not the two bytes `0xca 0xfe`. A prefixed value that is not hex
    /// is left as the whole string, so a broken value is not turned into bytes.
    pub(super) fn endpoint_path(endpoint: &str) -> PathBuf {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        if let Some(rest) = endpoint.strip_prefix(ENDPOINT_HEX) {
            if let Ok(bytes) = hex::decode(rest) {
                return PathBuf::from(OsStr::from_bytes(&bytes));
            }
        }
        PathBuf::from(endpoint)
    }

    /// Connects without waiting past `until`. A plain connect waits as long as the
    /// other side's queue of connections is full, which a stuck or hostile process can
    /// keep it.
    pub fn connect_within(path: &Path, until: Instant) -> std::io::Result<UnixStream> {
        use std::io::{Error, ErrorKind};
        use std::os::unix::ffi::OsStrExt;
        use std::os::unix::io::FromRawFd;
        let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        let bytes = path.as_os_str().as_bytes();
        if bytes.len() >= addr.sun_path.len() || bytes.contains(&0) {
            return Err(ErrorKind::InvalidInput.into());
        }
        addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
        for (d, s) in addr.sun_path.iter_mut().zip(bytes) {
            *d = *s as libc::c_char;
        }
        let len = std::mem::size_of::<libc::sa_family_t>() + bytes.len() + 1;
        #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd"))]
        {
            addr.sun_len = len as u8;
        }
        // SAFETY: plain calls on a descriptor this function owns; `addr` outlives them.
        unsafe {
            // Close-on-exec from the start where the system allows it, so a child
            // started meanwhile by another thread never gets a copy.
            #[cfg(any(
                target_os = "linux",
                target_os = "android",
                target_os = "freebsd",
                target_os = "netbsd",
                target_os = "openbsd",
                target_os = "dragonfly"
            ))]
            let sock = {
                let kind = libc::SOCK_STREAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC;
                let fd = libc::socket(libc::AF_UNIX, kind, 0);
                if fd < 0 {
                    return Err(Error::last_os_error());
                }
                UnixStream::from_raw_fd(fd)
            };
            #[cfg(not(any(
                target_os = "linux",
                target_os = "android",
                target_os = "freebsd",
                target_os = "netbsd",
                target_os = "openbsd",
                target_os = "dragonfly"
            )))]
            let sock = {
                let fd = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0);
                if fd < 0 {
                    return Err(Error::last_os_error());
                }
                let sock = UnixStream::from_raw_fd(fd);
                let flags = libc::fcntl(fd, libc::F_GETFL);
                if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) < 0
                    || flags < 0
                    || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0
                {
                    return Err(Error::last_os_error());
                }
                sock
            };
            let fd = std::os::unix::io::AsRawFd::as_raw_fd(&sock);
            let addr_ptr = &addr as *const libc::sockaddr_un as *const libc::sockaddr;
            loop {
                if libc::connect(fd, addr_ptr, len as libc::socklen_t) == 0 {
                    break;
                }
                let err = Error::last_os_error();
                match err.raw_os_error() {
                    Some(libc::EINTR) => continue,
                    // Linux: the queue is full; try again until the time is up.
                    Some(libc::EAGAIN) => {
                        let left = until.saturating_duration_since(Instant::now());
                        if left.is_zero() {
                            return Err(ErrorKind::TimedOut.into());
                        }
                        std::thread::sleep(left.min(Duration::from_millis(10)));
                    }
                    // Elsewhere: wait for the connect to finish, then ask how it went.
                    Some(libc::EINPROGRESS) => {
                        let mut pfd = libc::pollfd {
                            fd,
                            events: libc::POLLOUT,
                            revents: 0,
                        };
                        let left = until.saturating_duration_since(Instant::now());
                        let ms = left.as_millis().min(i32::MAX as u128) as libc::c_int;
                        match libc::poll(&mut pfd, 1, ms) {
                            0 => return Err(ErrorKind::TimedOut.into()),
                            n if n < 0 => return Err(Error::last_os_error()),
                            _ => {}
                        }
                        let (mut e, mut l) = (0 as libc::c_int, 4 as libc::socklen_t);
                        let rc = libc::getsockopt(
                            fd,
                            libc::SOL_SOCKET,
                            libc::SO_ERROR,
                            &mut e as *mut libc::c_int as *mut libc::c_void,
                            &mut l,
                        );
                        if rc < 0 {
                            return Err(Error::last_os_error());
                        }
                        if e != 0 {
                            return Err(Error::from_raw_os_error(e));
                        }
                        break;
                    }
                    _ => return Err(err),
                }
            }
            sock.set_nonblocking(false)?;
            Ok(sock)
        }
    }

    pub fn exchange(info: &InstanceInfo, line: &str, limit: Duration) -> std::io::Result<String> {
        let until = Instant::now() + limit;
        let conn = connect_within(&endpoint_path(&info.endpoint), until)?;
        let mut conn = Timed { conn: &conn, until };
        conn.write_all(line.as_bytes())?;
        match read_line(&mut conn)? {
            Some(reply) => Ok(String::from_utf8_lossy(&reply).into_owned()),
            None => Err(std::io::ErrorKind::InvalidData.into()),
        }
    }

    /// How long one wake of the channel thread may try to connect.
    const WAKE_LIMIT: Duration = Duration::from_millis(50);

    pub fn wake(endpoint: &str) {
        let _ = connect_within(&endpoint_path(endpoint), Instant::now() + WAKE_LIMIT);
    }

    pub fn remove(endpoint: &str) {
        let _ = std::fs::remove_file(endpoint_path(endpoint));
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, LocalFree, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenElevation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
        TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeServerProcessId, PIPE_READMODE_BYTE,
        PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows_sys::Win32::System::IO::CancelSynchronousIo;
    use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn privilege() -> String {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: valid out-pointer; the pseudo handle needs no closing.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return String::new();
        }
        let mut e = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut len = 0u32;
        // SAFETY: `e` is a TOKEN_ELEVATION of the given size.
        let ok = unsafe {
            GetTokenInformation(
                token,
                TokenElevation,
                (&mut e as *mut TOKEN_ELEVATION).cast(),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut len,
            )
        };
        // SAFETY: `token` was opened above.
        unsafe { CloseHandle(token) };
        match (ok != 0, e.TokenIsElevated != 0) {
            (false, _) => String::new(),
            (true, true) => "elevated".into(),
            (true, false) => "standard".into(),
        }
    }

    /// The current user's SID as text ("S-1-5-21-…").
    fn user_sid() -> Result<String, String> {
        let err = |what: &str| format!("{}: {}", what, std::io::Error::last_os_error());
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: valid out-pointer; the pseudo handle needs no closing.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(err("OpenProcessToken"));
        }
        let mut len = 0u32;
        // SAFETY: a size query with no buffer.
        unsafe { GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len) };
        let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)];
        // SAFETY: `buf` holds `len` bytes, aligned for TOKEN_USER.
        let ok = unsafe {
            GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len)
        };
        // SAFETY: `token` was opened above.
        unsafe { CloseHandle(token) };
        if ok == 0 {
            return Err(err("GetTokenInformation"));
        }
        // SAFETY: filled by GetTokenInformation(TokenUser).
        let user = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
        let mut text: windows_sys::core::PWSTR = std::ptr::null_mut();
        // SAFETY: the SID points into `buf`, which is alive.
        if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut text) } == 0 {
            return Err(err("ConvertSidToStringSidW"));
        }
        // SAFETY: a NUL-terminated string allocated by the call above.
        let s = unsafe {
            let mut n = 0;
            while *text.add(n) != 0 {
                n += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
            LocalFree(text.cast());
            s
        };
        Ok(s)
    }

    /// A security descriptor allowing only the current user. Freed on drop.
    struct OnlyMe(PSECURITY_DESCRIPTOR);
    // SAFETY: the descriptor is plain memory owned by this value.
    unsafe impl Send for OnlyMe {}

    impl OnlyMe {
        fn new() -> Result<OnlyMe, String> {
            let sddl = wide(&format!("D:P(A;;GA;;;{})", user_sid()?));
            let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            // SAFETY: `sddl` is NUL-terminated; `sd` is a valid out-pointer.
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(format!(
                    "Cannot build the pipe's access list: {}",
                    std::io::Error::last_os_error()
                ));
            }
            Ok(OnlyMe(sd))
        }

        fn attributes(&self) -> SECURITY_ATTRIBUTES {
            SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: self.0,
                bInheritHandle: 0,
            }
        }
    }

    impl Drop for OnlyMe {
        fn drop(&mut self) {
            // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
            unsafe { LocalFree(self.0) };
        }
    }

    fn create(name: &[u16], first: bool, sd: &OnlyMe) -> std::io::Result<File> {
        let sa = sd.attributes();
        let open = PIPE_ACCESS_DUPLEX
            | if first {
                FILE_FLAG_FIRST_PIPE_INSTANCE
            } else {
                0
            };
        // SAFETY: `name` is NUL-terminated; `sa` lives through the call.
        let h = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                open,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                4096,
                4096,
                0,
                &sa,
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: a new handle owned by nobody else.
        Ok(unsafe { File::from_raw_handle(h as _) })
    }

    pub fn listen(
        layout: &Layout,
        _token: &str,
        serve: Serve,
        stop: Arc<AtomicBool>,
    ) -> Result<(String, JoinHandle<()>), String> {
        // A new name each run: nobody can take it in advance. Its own random part, so
        // the name gives away nothing of the token.
        let endpoint = format!(
            r"\\.\pipe\ai-file-manager-{}-{}",
            folder_tag(layout),
            random_hex(8)?
        );
        let name = wide(&endpoint);
        let sd = OnlyMe::new()?;
        let mut pipe = Some(
            create(&name, true, &sd)
                .map_err(|e| format!("Cannot create the pipe {endpoint}: {e}"))?,
        );
        let thread = std::thread::Builder::new()
            .name("instance-channel".into())
            .spawn(move || loop {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let conn = match pipe.take() {
                    Some(p) => p,
                    None => match create(&name, false, &sd) {
                        Ok(p) => p,
                        Err(_) => {
                            std::thread::sleep(RETRY_EVERY);
                            continue;
                        }
                    },
                };
                // SAFETY: the handle is an open pipe server end.
                let ok =
                    unsafe { ConnectNamedPipe(conn.as_raw_handle() as _, std::ptr::null_mut()) };
                if ok == 0 && unsafe { GetLastError() } != ERROR_PIPE_CONNECTED {
                    continue;
                }
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let serve = serve.clone();
                let gate = InFlight::enter(&serve.inflight);
                let answering = std::thread::spawn(move || {
                    let _gate = gate;
                    serve.answer(conn);
                });
                // Pipes have no read timeout: a client that never writes is cut off
                // after ANSWER_LIMIT by cancelling the answering thread's read.
                std::thread::spawn(move || {
                    let until = Instant::now() + ANSWER_LIMIT;
                    while !answering.is_finished() && Instant::now() < until {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    while !answering.is_finished() {
                        // SAFETY: the handle of a thread that has not been joined.
                        unsafe { CancelSynchronousIo(answering.as_raw_handle() as _) };
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    let _ = answering.join();
                });
            })
            .map_err(|e| format!("Cannot start the channel thread: {e}"))?;
        Ok((endpoint, thread))
    }

    pub fn exchange(info: &InstanceInfo, line: &str, _limit: Duration) -> std::io::Result<String> {
        let mut conn = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&info.endpoint)?;
        let mut server = 0u32;
        // SAFETY: the handle is an open pipe client end; valid out-pointer.
        let ok = unsafe { GetNamedPipeServerProcessId(conn.as_raw_handle() as _, &mut server) };
        if ok == 0 || server != info.pid {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "the pipe is not served by the process in instance.json",
            ));
        }
        // Lets the main process bring its new window to the front.
        // SAFETY: no pointers.
        unsafe { AllowSetForegroundWindow(info.pid) };
        conn.write_all(line.as_bytes())?;
        match read_line(&mut conn)? {
            Some(reply) => Ok(String::from_utf8_lossy(&reply).into_owned()),
            None => Err(std::io::ErrorKind::InvalidData.into()),
        }
    }

    pub fn wake(endpoint: &str) {
        let _ = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(endpoint);
    }

    pub fn remove(_endpoint: &str) {}
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use super::*;

    pub fn listen(
        _: &Layout,
        _: &str,
        _: Serve,
        _: Arc<AtomicBool>,
    ) -> Result<(String, JoinHandle<()>), String> {
        Err("no local channel on this platform".into())
    }

    pub fn exchange(_: &InstanceInfo, _: &str, _: Duration) -> std::io::Result<String> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    pub fn privilege() -> String {
        String::new()
    }

    pub fn wake(_: &str) {}

    pub fn remove(_: &str) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout() -> (tempfile::TempDir, Layout) {
        let tmp = tempfile::tempdir().unwrap();
        let layout = Layout::new(tmp.path().join("data"));
        (tmp, layout)
    }

    fn open(dir: &str) -> Command {
        Command::OpenWindow {
            dir: Some(PathBuf::from(dir)),
            args: vec![],
            activation: None,
        }
    }

    fn primary(layout: &Layout) -> Primary {
        match start(Some(layout), &Command::Ping) {
            Start::Primary(p) => {
                assert_eq!(p.channel_error, None);
                p
            }
            _ => panic!("not the main process"),
        }
    }

    fn info(layout: &Layout) -> InstanceInfo {
        serde_json::from_slice(&std::fs::read(layout.instance_info_file()).unwrap()).unwrap()
    }

    #[test]
    fn requests_are_checked() {
        let line = |v: serde_json::Value| v.to_string().into_bytes();
        let here = PROTOCOL;
        let other = PROTOCOL + 1;
        let ok = line(serde_json::json!({"v":here,"token":"t","cmd":"open_window","dir":abs()}));
        assert_eq!(
            parse_request(&ok, "t"),
            Ok(Command::OpenWindow {
                dir: Some(PathBuf::from(abs())),
                args: vec![],
                activation: None,
            })
        );
        assert_eq!(
            parse_request(
                &line(serde_json::json!({"v":here,"token":"t","cmd":"ping"})),
                "t"
            ),
            Ok(Command::Ping)
        );
        let err = |l: &[u8]| parse_request(l, "t").unwrap_err().error.unwrap();
        assert_eq!(
            err(&line(
                serde_json::json!({"v":here,"token":"x","cmd":"ping"})
            )),
            BAD_TOKEN
        );
        assert_eq!(
            err(&line(
                serde_json::json!({"v":other,"token":"t","cmd":"ping"})
            )),
            BAD_VERSION
        );
        assert_eq!(
            err(&line(
                serde_json::json!({"v":here,"token":"t","cmd":"open_window","dir":"rel/dir"})
            )),
            NOT_ABSOLUTE
        );
        assert!(err(&line(
            serde_json::json!({"v":here,"token":"t","cmd":"format_disk"})
        ))
        .starts_with("bad request"));
        assert_eq!(err(&vec![b' '; MAX_LINE + 1]), TOO_LONG);
        // Every refusal names the version spoken here.
        assert_eq!(parse_request(b"{}", "t").unwrap_err().v, PROTOCOL);
    }

    #[test]
    fn a_bad_hex_folder_is_refused() {
        let line = |hex: &str| {
            serde_json::json!({
                "v": PROTOCOL,
                "token": "t",
                "cmd": "open_window",
                "dir_hex": hex,
                "args": []
            })
            .to_string()
            .into_bytes()
        };
        let err = |hex: &str| parse_request(&line(hex), "t").unwrap_err().error.unwrap();
        // Odd number of digits: not a path with a missing nibble.
        assert_eq!(err("abc"), BAD_PATH);
        assert_eq!(err("zz"), BAD_PATH);
        // One decoded byte. Windows refuses a split `u16`. Unix keeps the byte.
        #[cfg(windows)]
        assert_eq!(err("2f"), BAD_PATH);
        #[cfg(unix)]
        {
            use std::ffi::OsStr;
            use std::os::unix::ffi::OsStrExt;
            assert_eq!(
                parse_request(&line("2f"), "t").unwrap(),
                Command::OpenWindow {
                    dir: Some(PathBuf::from(OsStr::from_bytes(b"/"))),
                    args: vec![],
                    activation: None,
                }
            );
            // The absolute check runs on the decoded path.
            assert_eq!(err("72656c"), NOT_ABSOLUTE);
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_wide_folder_round_trips_as_dir_hex() {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;
        // `C:\` plus an unpaired surrogate, which `to_str` cannot hold.
        let dir = PathBuf::from(OsString::from_wide(&[0x43, 0x3A, 0x5C, 0xD800]));
        let cmd = Command::OpenWindow {
            dir: Some(dir),
            args: vec![],
            activation: None,
        };
        let line = request_line("t", &cmd).unwrap();
        assert!(line.contains("dir_hex"), "{line}");
        assert!(!line.contains("\"dir\""), "{line}");
        assert_eq!(parse_request(line.trim_end().as_bytes(), "t").unwrap(), cmd);
    }

    fn abs() -> &'static str {
        if cfg!(windows) {
            r"C:\data\photos"
        } else {
            "/data/photos"
        }
    }

    /// Ending the main process wakes its channel thread rather than waiting the full
    /// answer limit for it.
    #[test]
    fn ending_the_main_process_does_not_wait_for_its_channel() {
        let (_tmp, layout) = layout();
        let p = primary(&layout);
        let t = Instant::now();
        drop(p);
        assert!(t.elapsed() < ANSWER_LIMIT * 3 / 4, "{:?}", t.elapsed());
        assert!(lock_given_back(&layout));
    }

    #[test]
    fn a_second_start_hands_its_request_to_the_first() {
        let (_tmp, layout) = layout();
        let p = primary(&layout);
        let woken = Arc::new(AtomicBool::new(false));
        let w = woken.clone();
        p.set_waker(move || w.store(true, Ordering::SeqCst));
        assert!(matches!(
            start(Some(&layout), &open(abs())),
            Start::Forwarded
        ));
        assert_eq!(p.recv_timeout(Duration::from_secs(2)), Some(open(abs())));
        assert!(woken.load(Ordering::SeqCst));
        // A ping is answered but not handed to the app.
        assert!(matches!(
            start(Some(&layout), &Command::Ping),
            Start::Forwarded
        ));
        assert_eq!(p.recv_timeout(Duration::from_millis(300)), None);
        assert_eq!(info(&layout).pid, std::process::id());
    }

    #[test]
    fn the_last_holder_cleans_up_and_the_next_start_is_the_main_process() {
        let (_tmp, layout) = layout();
        let p = primary(&layout);
        let endpoint = info(&layout).endpoint;
        let token = info(&layout).token;
        drop(p);
        assert!(!layout.instance_info_file().exists());
        #[cfg(unix)]
        assert!(!imp::endpoint_path(&endpoint).exists());
        let again = primary(&layout);
        assert_ne!(info(&layout).token, token, "a new token each run");
        drop(again);
        let _ = endpoint;
    }

    #[test]
    fn a_lock_holder_that_never_answers_is_reported_after_the_wait() {
        let (_tmp, layout) = layout();
        let _held = lock_only(&layout).unwrap().unwrap();
        let t = Instant::now();
        let r = start(Some(&layout), &open(abs()));
        assert!(
            matches!(r, Start::Refused(Refusal::NotAnswering { pid: None })),
            "not refused"
        );
        assert!(t.elapsed() >= FORWARD_WAIT, "{:?}", t.elapsed());
        assert!(
            t.elapsed() < FORWARD_WAIT + Duration::from_secs(1),
            "{:?}",
            t.elapsed()
        );
    }

    /// A folder argument whose bytes are not UTF-8 is delivered whole. Before the
    /// hex path, this came back as [`Refusal::Rejected`] of [`BAD_VERSION`] in
    /// under a second, not as [`Refusal::OtherVersion`].
    #[cfg(unix)]
    #[test]
    fn a_non_utf8_folder_is_forwarded_to_this_protocols_primary() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let (_tmp, layout) = layout();
        let p = primary(&layout);
        let dir = PathBuf::from(OsStr::from_bytes(b"/tmp/caf\xe9"));
        let cmd = Command::OpenWindow {
            dir: Some(dir),
            args: vec![],
            activation: None,
        };
        match start(Some(&layout), &cmd) {
            Start::Forwarded => {}
            Start::Refused(why) => panic!("refused: {why:?}"),
            Start::Primary(_) => panic!("became the main process"),
            Start::Unlocked(why) => panic!("unlocked: {why}"),
        }
        assert_eq!(p.recv_timeout(Duration::from_secs(2)), Some(cmd));
    }

    /// The socket lives under the data folder, whose name is not Unicode, and the
    /// second launch still reaches the main process.
    #[cfg(unix)]
    #[test]
    fn a_non_utf8_data_directory_still_forwards() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let tmp = tempfile::tempdir().unwrap();
        let mut bytes = tmp.path().as_os_str().as_bytes().to_vec();
        bytes.extend_from_slice(b"/caf\xe9");
        let root = PathBuf::from(OsStr::from_bytes(&bytes));
        std::fs::create_dir_all(&root).unwrap();
        let layout = Layout::new(root);
        let _ignore = IgnoreRuntimeDir::enter();
        let Start::Primary(p) = start(Some(&layout), &Command::Ping) else {
            panic!("not the main process");
        };
        if let Some(err) = &p.channel_error {
            panic!("the channel did not open: {err}");
        }
        let endpoint = info(&layout).endpoint;
        let sock = imp::socket_path_in(&layout, None).unwrap();
        assert!(sock.to_str().is_none(), "{}", sock.display());
        let digits = endpoint
            .strip_prefix("hex:")
            .unwrap_or_else(|| panic!("endpoint is not hex: {endpoint}"));
        assert!(
            digits.bytes().all(|b| b.is_ascii_hexdigit()) && digits.len().is_multiple_of(2),
            "{endpoint}"
        );
        assert_eq!(imp::endpoint_path(&endpoint), sock);
        assert!(matches!(
            start(Some(&layout), &open(abs())),
            Start::Forwarded
        ));
        assert_eq!(p.recv_timeout(Duration::from_secs(2)), Some(open(abs())));
    }

    /// `cafe` is even-length hex. Without a prefix those four letters would
    /// become the bytes `0xca 0xfe` instead of the relative name.
    #[cfg(unix)]
    #[test]
    fn a_hex_looking_name_stays_the_endpoint_name() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        assert_eq!(imp::endpoint_path("cafe"), PathBuf::from("cafe"));
        let as_bytes = PathBuf::from(OsStr::from_bytes(&hex::decode("cafe").unwrap()));
        assert_ne!(imp::endpoint_path("cafe"), as_bytes);
        let wired = imp::wire_endpoint(Path::new("cafe"));
        let encoded = hex::encode(b"cafe");
        assert_eq!(wired, format!("hex:{encoded}"));
        assert_eq!(imp::endpoint_path(&wired), PathBuf::from("cafe"));
    }

    /// A Unicode socket path is still stored as prefixed hex, not as the path text.
    #[cfg(unix)]
    #[test]
    fn a_utf8_socket_is_stored_as_prefixed_hex() {
        let (_tmp, layout) = layout();
        let _p = primary(&layout);
        let endpoint = info(&layout).endpoint;
        let sock = imp::socket_path(&layout).unwrap();
        assert!(sock.to_str().is_some(), "{}", sock.display());
        let digits = endpoint
            .strip_prefix("hex:")
            .unwrap_or_else(|| panic!("endpoint is not hex: {endpoint}"));
        assert!(
            digits.bytes().all(|b| b.is_ascii_hexdigit()) && digits.len().is_multiple_of(2),
            "{endpoint}"
        );
        assert_eq!(imp::endpoint_path(&endpoint), sock);
    }

    /// Holds off `$XDG_RUNTIME_DIR` for one test, including when that test panics.
    #[cfg(unix)]
    struct IgnoreRuntimeDir;

    #[cfg(unix)]
    impl IgnoreRuntimeDir {
        fn enter() -> Self {
            imp::IGNORE_RUNTIME_DIR.with(|flag| flag.set(true));
            Self
        }
    }

    #[cfg(unix)]
    impl Drop for IgnoreRuntimeDir {
        fn drop(&mut self) {
            imp::IGNORE_RUNTIME_DIR.with(|flag| flag.set(false));
        }
    }

    #[test]
    fn another_protocol_version_is_reported_at_once() {
        let (_tmp, layout) = layout();
        let _held = lock_only(&layout).unwrap().unwrap();
        let other = PROTOCOL + 1;
        std::fs::write(
            layout.instance_info_file(),
            format!(r#"{{"v":{other},"pid":7,"something":"new"}}"#),
        )
        .unwrap();
        let t = Instant::now();
        assert!(matches!(
            start(Some(&layout), &open(abs())),
            Start::Refused(Refusal::OtherVersion { theirs }) if theirs == other
        ));
        assert!(t.elapsed() < Duration::from_secs(1));
    }

    /// A file still speaking version 1 is another version. This build does not
    /// open a window for it.
    #[test]
    fn a_v1_instance_file_is_another_version_and_opens_no_window() {
        let (_tmp, layout) = layout();
        let p = primary(&layout);
        let mut stale = info(&layout);
        stale.v = 1;
        std::fs::write(
            layout.instance_info_file(),
            serde_json::to_vec(&stale).unwrap(),
        )
        .unwrap();
        let t = Instant::now();
        match start(Some(&layout), &open(abs())) {
            Start::Refused(Refusal::OtherVersion { theirs: 1 }) => {}
            Start::Refused(why) => panic!("refused: {why:?}"),
            Start::Forwarded => panic!("forwarded"),
            Start::Primary(_) => panic!("became the main process"),
            Start::Unlocked(why) => panic!("unlocked: {why}"),
        }
        assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
        assert_eq!(p.recv_timeout(Duration::from_millis(200)), None);
    }

    #[test]
    fn no_lock_at_all_is_emergency_mode() {
        let (tmp, _) = layout();
        // `state` cannot be created inside a file.
        std::fs::write(tmp.path().join("file"), b"x").unwrap();
        let layout = Layout::new(tmp.path().join("file"));
        assert!(matches!(
            start(Some(&layout), &Command::Ping),
            Start::Unlocked(_)
        ));
        assert!(matches!(start(None, &Command::Ping), Start::Unlocked(_)));
    }

    #[test]
    fn refusals_have_messages_in_both_languages() {
        for r in [
            Refusal::NotAnswering { pid: Some(42) },
            Refusal::OtherVersion {
                theirs: PROTOCOL + 1,
            },
            Refusal::Rejected("x".into()),
            Refusal::Unsent(BAD_PATH.into()),
        ] {
            assert_ne!(
                r.message(crate::config::Language::Korean),
                r.message(crate::config::Language::English)
            );
        }
        assert!(Refusal::NotAnswering { pid: Some(42) }
            .message(crate::config::Language::English)
            .contains("pid 42"));
        let local = Refusal::Unsent(BAD_PATH.into());
        let remote = Refusal::Rejected(BAD_PATH.into());
        assert!(local
            .message(crate::config::Language::English)
            .contains("could not build the request"));
        assert!(!local
            .message(crate::config::Language::English)
            .contains("refused the request"));
        assert!(local
            .message(crate::config::Language::Korean)
            .contains("만들지 못했습니다"));
        assert!(remote
            .message(crate::config::Language::English)
            .contains("refused the request"));
        assert!(remote
            .message(crate::config::Language::Korean)
            .contains("거절했습니다"));
    }

    #[cfg(unix)]
    fn raw(endpoint: &str, bytes: &[u8]) -> Reply {
        use std::os::unix::net::UnixStream;
        let mut c = UnixStream::connect(imp::endpoint_path(endpoint)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let _ = c.write_all(bytes);
        let line = read_line(&mut c).unwrap().unwrap();
        serde_json::from_slice(&line).unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn the_channel_refuses_bad_requests_and_queues_nothing() {
        let (_tmp, layout) = layout();
        let p = primary(&layout);
        let i = info(&layout);
        let bad = format!(
            "{{\"v\":{},\"token\":\"{}x\",\"cmd\":\"open_window\"}}\n",
            PROTOCOL, i.token
        );
        assert_eq!(
            raw(&i.endpoint, bad.as_bytes()).error.as_deref(),
            Some(BAD_TOKEN)
        );
        let other = format!("{{\"v\":9,\"token\":\"{}\",\"cmd\":\"ping\"}}\n", i.token);
        let r = raw(&i.endpoint, other.as_bytes());
        assert_eq!((r.ok, r.v), (false, PROTOCOL));
        let mut long = vec![b'x'; MAX_LINE + 10];
        long.push(b'\n');
        assert_eq!(raw(&i.endpoint, &long).error.as_deref(), Some(TOO_LONG));
        assert_eq!(p.recv_timeout(Duration::from_millis(200)), None);
        let good = format!(
            "{{\"v\":{},\"token\":\"{}\",\"cmd\":\"open_window\"}}\n",
            PROTOCOL, i.token
        );
        assert!(raw(&i.endpoint, good.as_bytes()).ok);
        assert_eq!(
            p.recv_timeout(Duration::from_secs(2)),
            Some(Command::OpenWindow {
                dir: None,
                args: vec![],
                activation: None,
            })
        );
    }

    #[test]
    fn a_main_process_rewriting_its_file_is_waited_for() {
        // Layout `b` is locked by "someone" whose instance.json first carries a stale
        // token, then the right one: the launch keeps trying instead of giving up.
        let (_ta, a) = layout();
        let (_tb, b) = layout();
        let p = primary(&a);
        let _held = lock_only(&b).unwrap().unwrap();
        let mut stale = info(&a);
        stale.token = "stale".into();
        std::fs::write(b.instance_info_file(), serde_json::to_vec(&stale).unwrap()).unwrap();
        let (from, to) = (a.instance_info_file(), b.instance_info_file());
        let fix = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            std::fs::copy(from, to).unwrap();
        });
        assert!(matches!(start(Some(&b), &open(abs())), Start::Forwarded));
        assert_eq!(p.recv_timeout(Duration::from_secs(2)), Some(open(abs())));
        fix.join().unwrap();
    }

    #[test]
    fn a_reply_is_written_before_the_command_is_taken() {
        // Dropping the main process the moment the command is queued waits out
        // the reply write. The launch observes success instead of taking over.
        let (_tmp, layout) = layout();
        let p = primary(&layout);
        let other = Layout::new(layout.root.clone());
        let peer = std::thread::spawn(move || start(Some(&other), &open(abs())));
        assert!(p.recv_timeout(Duration::from_secs(2)).is_some());
        drop(p);
        assert!(matches!(peer.join().unwrap(), Start::Forwarded));
    }

    /// The reply write is held until after drop has started. Drop returns only
    /// once that write has finished, which is the wait on replies still in
    /// flight. Without that wait, drop returns while the reply is still held.
    #[test]
    fn a_delayed_reply_is_written_before_drop_returns() {
        let (_tmp, layout) = layout();
        let p = primary(&layout);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let written = Arc::new(Mutex::new(None));
        let stamp = Arc::clone(&written);
        p.set_before_reply(move || {
            let _ = entered_tx.send(());
            // Unblocks even when this test has already failed, so the answering
            // thread does not keep the process alive.
            let _ = release_rx.recv_timeout(Duration::from_secs(3));
            *stamp.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
        });
        let other = Layout::new(layout.root.clone());
        let peer = std::thread::spawn(move || start(Some(&other), &open(abs())));
        assert!(p.recv_timeout(Duration::from_secs(2)).is_some());
        entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the reply write was not held");
        // Release only after drop is waiting, so the write cannot finish first
        // by racing the test thread.
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            let _ = release_tx.send(());
        });
        let started = Instant::now();
        drop(p);
        let returned = Instant::now();
        let wrote = *written.lock().unwrap_or_else(|e| e.into_inner());
        assert!(
            wrote.is_some_and(|t| t <= returned),
            "drop returned before the reply was written ({:?})",
            started.elapsed()
        );
        assert!(
            started.elapsed() >= Duration::from_millis(250),
            "drop did not wait for the reply: {:?}",
            started.elapsed()
        );
        assert!(matches!(peer.join().unwrap(), Start::Forwarded));
    }

    /// Drop does not sit out the cap after a reply has been written: the
    /// in-flight count is decremented, so a reply of a few hundred milliseconds
    /// comes back well before two seconds. A reply held for five seconds, with
    /// the channel thread stuck in accept for the same shutdown, still returns
    /// within 2.5 seconds. That is one shared deadline. A second deadline is
    /// about four seconds, and a reply wait with no cap is about five.
    #[test]
    fn a_reply_held_for_five_seconds_does_not_hold_drop() {
        // The count has to fall when the reply finishes. Leaving the decrement
        // out keeps the count above zero, and drop waits out the whole cap.
        {
            let (_tmp, layout) = layout();
            let p = primary(&layout);
            let (entered_tx, entered_rx) = mpsc::channel();
            p.set_before_reply(move || {
                let _ = entered_tx.send(());
                std::thread::sleep(Duration::from_millis(400));
            });
            let other = Layout::new(layout.root.clone());
            let peer = std::thread::spawn(move || start(Some(&other), &open(abs())));
            assert!(p.recv_timeout(Duration::from_secs(2)).is_some());
            entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("the reply write was not held");
            let started = Instant::now();
            drop(p);
            let took = started.elapsed();
            let _ = peer.join();
            assert!(
                took >= Duration::from_millis(250),
                "drop did not wait for the reply: {took:?}"
            );
            assert!(
                took < Duration::from_millis(1500),
                "drop waited out the cap after the reply was written: {took:?}"
            );
        }
        // Five seconds is past the cap. The socket is removed first so wake
        // cannot connect and the channel thread stays in accept: the join uses
        // the whole cap. The reply wait then has no time left on that same
        // deadline.
        {
            let (_tmp, layout) = layout();
            let p = primary(&layout);
            let endpoint = p.endpoint.clone().expect("the channel is open");
            let (entered_tx, entered_rx) = mpsc::channel();
            p.set_before_reply(move || {
                #[cfg(unix)]
                let _ = std::fs::remove_file(imp::endpoint_path(&endpoint));
                #[cfg(not(unix))]
                let _ = std::fs::remove_file(&endpoint);
                let _ = entered_tx.send(());
                std::thread::sleep(Duration::from_secs(5));
            });
            let other = Layout::new(layout.root.clone());
            let peer = std::thread::spawn(move || start(Some(&other), &open(abs())));
            assert!(p.recv_timeout(Duration::from_secs(2)).is_some());
            entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("the reply write was not held");
            let started = Instant::now();
            drop(p);
            let took = started.elapsed();
            assert!(
                took < Duration::from_millis(2500),
                "drop held the lock for {took:?}"
            );
            assert!(
                took >= Duration::from_millis(1500),
                "drop returned without waiting out the cap: {took:?}"
            );
            // The reply is still held. The launch gives up on its own; joining
            // it here does not count toward how long drop took.
            let _ = peer.join();
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_loose_socket_folder_is_made_private() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("run");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        imp::private_dir(&dir).unwrap();
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        assert!(imp::private_dir(&link).is_err(), "a link is refused");
    }

    #[cfg(unix)]
    #[test]
    fn the_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let (_tmp, layout) = layout();
        let _p = primary(&layout);
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&layout.instance_info_file()), 0o600);
        let sock = imp::endpoint_path(&info(&layout).endpoint);
        assert_eq!(mode(&sock), 0o600);
        assert_eq!(mode(sock.parent().unwrap()), 0o700);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_sockets_own_folder_is_made_private() {
        use std::os::unix::fs::PermissionsExt;
        let (_tmp, layout) = layout();
        let state = layout.root.join("state");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o755)).unwrap();
        let sock = imp::socket_path_in(&layout, None).unwrap();
        assert_eq!(sock, state.join("ipc").join("instance.sock"));
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&state), 0o755, "the data folder's state is left alone");
        assert_eq!(mode(&state.join("ipc")), 0o700);
    }

    #[test]
    fn tokens_are_compared_whole() {
        assert!(same_token("abcd", "abcd"));
        assert!(!same_token("abcd", "abce"));
        assert!(!same_token("abcd", "xbcd"));
        assert!(!same_token("abcd", "abc"));
        assert!(!same_token("", "a"));
        assert!(same_token("", ""));
    }

    #[test]
    fn a_closing_main_process_hands_back_what_it_took_and_refuses_the_rest() {
        let (_tmp, layout) = layout();
        let p = primary(&layout);
        let send = || forward_once(&layout, &open(abs()), Instant::now() + FORWARD_WAIT);
        assert!(send().is_ok());
        assert_eq!(p.begin_closing(), vec![open(abs())]);
        assert!(matches!(send(), Err(Attempt::Closing(Some(pid))) if pid == std::process::id()));
        assert_eq!(p.recv_timeout(Duration::from_millis(200)), None);
        p.cancel_closing();
        assert!(send().is_ok());
        assert_eq!(p.recv_timeout(Duration::from_secs(2)), Some(open(abs())));
    }

    #[test]
    fn a_launch_waits_for_a_closing_main_process_and_takes_over_after_it() {
        let (_tmp, layout) = layout();
        let mut p = primary(&layout);
        p.begin_closing();
        let (ended_tx, ended_rx) = mpsc::channel();
        // The old process ends later than the usual wait for an answer.
        // Stamp inside Drop, before the lock file is destroyed. A stamp after
        // `drop(p)` returns is after that field drop, and the next process can
        // finish opening before this thread is scheduled again.
        p.on_releasing = Some(Box::new(move || {
            ended_tx.send(Instant::now()).unwrap();
        }));
        let end = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(600));
            drop(p);
        });
        let r = start_within(
            Some(&layout),
            &open(abs()),
            Duration::from_millis(200),
            Duration::from_secs(20),
        );
        let became = Instant::now();
        end.join().unwrap();
        let Start::Primary(p) = r else {
            panic!("not the main process")
        };
        assert_eq!(p.channel_error, None);
        assert!(ended_rx.recv().unwrap() <= became);
        assert_eq!(info(&layout).pid, std::process::id());
    }

    #[test]
    fn a_main_process_closing_too_long_is_reported() {
        let (_tmp, layout) = layout();
        let p = primary(&layout);
        p.begin_closing();
        let t = Instant::now();
        // The first answer must come within `wait`: leave room for a busy machine.
        let r = start_within(
            Some(&layout),
            &open(abs()),
            Duration::from_millis(1500),
            Duration::from_millis(2000),
        );
        assert!(
            matches!(r, Start::Refused(Refusal::StillClosing { pid: Some(pid) }) if pid == std::process::id()),
            "not reported: {}",
            match &r {
                Start::Refused(why) => format!("{why:?}"),
                Start::Unlocked(why) => why.clone(),
                _ => "taken".into(),
            }
        );
        assert!(
            t.elapsed() >= Duration::from_millis(2000),
            "{:?}",
            t.elapsed()
        );
        assert_eq!(p.recv_timeout(Duration::from_millis(100)), None);
    }

    #[test]
    fn a_main_process_with_other_privileges_is_refused_at_once() {
        let (_ta, a) = layout();
        let (_tb, b) = layout();
        let p = primary(&a);
        let _held = lock_only(&b).unwrap().unwrap();
        let mut other = info(&a);
        assert_eq!(other.privilege, privilege());
        other.privilege = "elevated-or-another-user".into();
        std::fs::write(b.instance_info_file(), serde_json::to_vec(&other).unwrap()).unwrap();
        let t = Instant::now();
        assert!(matches!(
            start(Some(&b), &open(abs())),
            Start::Refused(Refusal::OtherPrivileges)
        ));
        assert!(t.elapsed() < Duration::from_secs(1));
        assert_eq!(p.recv_timeout(Duration::from_millis(200)), None);
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_instance_file_is_another_users() {
        use std::os::unix::fs::PermissionsExt;
        let (_tmp, layout) = layout();
        let _held = lock_only(&layout).unwrap().unwrap();
        let f = layout.instance_info_file();
        std::fs::write(&f, b"{}").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o000)).unwrap();
        if !crate::test_perm::skip_unless_unreadable(
            &f,
            "an_unreadable_instance_file_is_another_users",
        ) {
            return;
        }
        let t = Instant::now();
        assert!(matches!(
            start(Some(&layout), &open(abs())),
            Start::Refused(Refusal::OtherPrivileges)
        ));
        assert!(
            t.elapsed() < Duration::from_secs(1),
            "mode 000 waited {:?}",
            t.elapsed()
        );
    }

    #[test]
    fn a_permission_denied_instance_file_is_classified() {
        let err = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        let attempt = classify_instance_read(&err);
        #[cfg(windows)]
        assert!(
            matches!(attempt, Attempt::Again(None)),
            "windows retries a delete that is still pending"
        );
        #[cfg(not(windows))]
        assert!(
            matches!(attempt, Attempt::Final(Refusal::OtherPrivileges)),
            "unix treats a refused read as another user's file"
        );
        let missing = std::io::Error::from(std::io::ErrorKind::NotFound);
        assert!(matches!(
            classify_instance_read(&missing),
            Attempt::Again(None)
        ));
    }

    /// A lock file this user may only read (left read-only, or by a run with `sudo`
    /// under the default umask) is opened read-only and still locks: the app starts as
    /// the main process, and a second launch finds the lock held.
    #[cfg(unix)]
    #[test]
    fn a_read_only_lock_file_still_locks() {
        use std::os::unix::fs::PermissionsExt;
        let (_tmp, layout) = layout();
        let f = layout.instance_lock_file();
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, b"").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o444)).unwrap();
        if !crate::test_perm::skip_unless_unwritable(&f, "a_read_only_lock_file_still_locks") {
            return;
        }
        let Start::Primary(primary) = start(Some(&layout), &open(abs())) else {
            panic!("expected the main process");
        };
        assert!(lock_only(&layout).unwrap().is_none(), "the lock is held");
        drop(primary);
        assert!(lock_given_back(&layout));
    }

    /// A lock file this user cannot open at all says nobody holds it, so the app starts
    /// without the lock (emergency mode), naming the file and what to do; it does not
    /// claim another run is open.
    #[cfg(unix)]
    #[test]
    fn a_lock_file_that_cannot_be_opened_names_the_file() {
        use std::os::unix::fs::PermissionsExt;
        let (_tmp, layout) = layout();
        let f = layout.instance_lock_file();
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, b"").unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o000)).unwrap();
        if !crate::test_perm::skip_unless_unreadable(
            &f,
            "a_lock_file_that_cannot_be_opened_names_the_file",
        ) {
            return;
        }
        let t = Instant::now();
        match start(Some(&layout), &open(abs())) {
            Start::Unlocked(why) => {
                assert!(why.contains(&f.display().to_string()), "{why}");
                assert!(why.contains("Check its permissions"), "{why}");
            }
            _ => panic!("expected to start without the lock"),
        }
        assert!(t.elapsed() < Duration::from_secs(1));
    }

    /// A lock file that cannot be made at all is not someone else's: the app starts
    /// without the lock (emergency mode).
    #[cfg(unix)]
    #[test]
    fn a_lock_file_that_cannot_be_made_starts_without_the_lock() {
        use std::os::unix::fs::PermissionsExt;
        let (_tmp, layout) = layout();
        let f = layout.instance_lock_file();
        let dir = f.parent().unwrap().to_path_buf();
        std::fs::create_dir_all(&dir).unwrap();
        let Some(_readonly) = crate::test_perm::readonly_dir_or_skip(
            &dir,
            "a_lock_file_that_cannot_be_made_starts_without_the_lock",
        ) else {
            return;
        };
        let started = start(Some(&layout), &open(abs()));
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        match started {
            Start::Unlocked(why) => assert!(why.contains("Cannot open"), "{why}"),
            _ => panic!("expected to start without the lock"),
        }
    }

    /// A lock path that is there but cannot be opened (here a folder) starts without
    /// the lock.
    #[test]
    fn a_lock_path_that_is_a_folder_starts_without_the_lock() {
        let (_tmp, layout) = layout();
        std::fs::create_dir_all(layout.instance_lock_file()).unwrap();
        match start(Some(&layout), &open(abs())) {
            Start::Unlocked(why) => assert!(why.contains("Cannot open"), "{why}"),
            _ => panic!("expected to start without the lock"),
        }
    }

    #[cfg(unix)]
    fn fake_main(layout: &Layout, reply: String) -> std::thread::JoinHandle<Vec<u8>> {
        let sock = layout.root.join("fake.sock");
        std::fs::create_dir_all(&layout.root).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let info = InstanceInfo {
            v: PROTOCOL,
            pid: std::process::id(),
            started: 0,
            exe: String::new(),
            token: "t".into(),
            endpoint: sock.to_string_lossy().into_owned(),
            privilege: privilege(),
        };
        std::fs::write(
            layout.instance_info_file(),
            serde_json::to_vec(&info).unwrap(),
        )
        .unwrap();
        std::thread::spawn(move || {
            let (mut c, _) = listener.accept().unwrap();
            let line = read_line(&mut c).unwrap().unwrap();
            c.write_all(reply.as_bytes()).unwrap();
            line
        })
    }

    #[cfg(unix)]
    #[test]
    fn a_reply_in_another_version_is_reported() {
        let (_tmp, layout) = layout();
        let _held = lock_only(&layout).unwrap().unwrap();
        let other = PROTOCOL + 1;
        let fake = fake_main(
            &layout,
            format!("{{\"ok\":false,\"error\":\"x\",\"v\":{other}}}\n"),
        );
        let t = Instant::now();
        assert!(matches!(
            start(Some(&layout), &open(abs())),
            Start::Refused(Refusal::OtherVersion { theirs }) if theirs == other
        ));
        assert!(t.elapsed() < Duration::from_secs(1));
        let asked: serde_json::Value = serde_json::from_slice(&fake.join().unwrap()).unwrap();
        assert_eq!(asked["token"], "t");
    }

    #[cfg(unix)]
    #[test]
    fn a_stale_instance_file_goes_when_the_channel_cannot_open() {
        let (_tmp, layout) = layout();
        let sock = imp::socket_path(&layout).unwrap();
        std::fs::write(&sock, b"not a socket").unwrap();
        let f = layout.instance_info_file();
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(&f, br#"{"v":1,"pid":4242}"#).unwrap();
        let p = match start(Some(&layout), &Command::Ping) {
            Start::Primary(p) => p,
            _ => panic!("not the main process"),
        };
        assert!(p.channel_error.is_some());
        assert!(
            !layout.instance_info_file().exists(),
            "no file points at another pid"
        );
        // Nor does dropping touch a file it did not write.
        std::fs::write(layout.instance_info_file(), b"theirs").unwrap();
        drop(p);
        assert_eq!(
            std::fs::read(layout.instance_info_file()).unwrap(),
            b"theirs"
        );
        std::fs::remove_file(&sock).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_connection_from_another_user_is_dropped_unanswered() {
        let (_tmp, layout) = layout();
        let lock = lock_only(&layout).unwrap().unwrap();
        let p = Primary::open_with(&layout, lock, Some(imp::euid() + 1));
        assert_eq!(p.channel_error, None);
        let i = info(&layout);
        let mut c =
            std::os::unix::net::UnixStream::connect(imp::endpoint_path(&i.endpoint)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let good = format!(
            "{{\"v\":{},\"token\":\"{}\",\"cmd\":\"open_window\"}}\n",
            PROTOCOL, i.token
        );
        let _ = c.write_all(good.as_bytes());
        assert!(matches!(read_line(&mut c), Ok(None) | Err(_)), "answered");
        assert_eq!(p.recv_timeout(Duration::from_millis(300)), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_client_sending_a_byte_at_a_time_is_cut_off_in_time() {
        let (_tmp, layout) = layout();
        let p = primary(&layout);
        let i = info(&layout);
        let c = std::os::unix::net::UnixStream::connect(imp::endpoint_path(&i.endpoint)).unwrap();
        let t = Instant::now();
        let mut w = c.try_clone().unwrap();
        let dribble = std::thread::spawn(move || {
            for _ in 0..40 {
                if w.write_all(b" ").is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(300));
            }
        });
        let mut r = c;
        r.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let mut buf = Vec::new();
        let _ = r.read_to_end(&mut buf);
        let took = t.elapsed();
        assert!(took >= ANSWER_LIMIT, "{took:?}");
        assert!(
            took < ANSWER_LIMIT + Duration::from_millis(1500),
            "{took:?}"
        );
        let _ = r.shutdown(std::net::Shutdown::Both);
        dribble.join().unwrap();
        assert_eq!(p.recv_timeout(Duration::from_millis(100)), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_leftover_socket_is_replaced_but_nothing_else_is() {
        let (_tmp, layout) = layout();
        let sock = imp::socket_path(&layout).unwrap();
        // What a crashed main process leaves behind: a socket nobody listens on.
        drop(std::os::unix::net::UnixListener::bind(&sock).unwrap());
        assert!(sock.exists());
        let p = primary(&layout);
        assert_eq!(imp::endpoint_path(&info(&layout).endpoint), sock);
        assert!(matches!(
            start(Some(&layout), &Command::Ping),
            Start::Forwarded
        ));
        drop(p);
        std::fs::write(&sock, b"not a socket").unwrap();
        let p = match start(Some(&layout), &Command::Ping) {
            Start::Primary(p) => p,
            _ => panic!("not the main process"),
        };
        assert!(p.channel_error.as_deref().unwrap().contains("not a socket"));
        assert_eq!(std::fs::read(&sock).unwrap(), b"not a socket");
        std::fs::remove_file(&sock).unwrap();
    }

    /// A listener whose queue of connections is full and that never takes one.
    #[cfg(unix)]
    fn full_listener(dir: &Path) -> (std::os::unix::net::UnixListener, PathBuf) {
        use std::os::unix::io::AsRawFd;
        let path = dir.join("full.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        // SAFETY: the descriptor is open; this only shortens its queue.
        assert_eq!(unsafe { libc::listen(listener.as_raw_fd(), 0) }, 0);
        let mut queued = Vec::new();
        loop {
            match imp::connect_within(&path, Instant::now() + Duration::from_millis(200)) {
                Ok(c) => queued.push(c),
                Err(e) => {
                    assert_eq!(e.kind(), std::io::ErrorKind::TimedOut, "{e}");
                    break;
                }
            }
            assert!(queued.len() < 64, "the queue never filled");
        }
        std::mem::forget(queued);
        (listener, path)
    }

    /// Runs `f` on its own thread and gives its result, or `None` if it takes longer
    /// than `limit` (the thread is then left behind).
    #[cfg(unix)]
    fn within<T: Send + 'static>(
        limit: Duration,
        f: impl FnOnce() -> T + Send + 'static,
    ) -> Option<(T, Duration)> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let t = Instant::now();
            let _ = tx.send((f(), t.elapsed()));
        });
        rx.recv_timeout(limit).ok()
    }

    #[cfg(unix)]
    #[test]
    fn a_full_connection_queue_does_not_hold_up_a_request() {
        let tmp = tempfile::tempdir().unwrap();
        let (_listener, path) = full_listener(tmp.path());
        let info = InstanceInfo {
            v: PROTOCOL,
            pid: 1,
            started: 0,
            exe: String::new(),
            token: String::new(),
            endpoint: path.to_string_lossy().into_owned(),
            privilege: String::new(),
        };
        let (res, took) = within(Duration::from_secs(10), move || {
            imp::exchange(&info, "{}\n", Duration::from_millis(300)).map_err(|e| e.kind())
        })
        .expect("the request waited for the full queue");
        assert_eq!(res, Err(std::io::ErrorKind::TimedOut));
        assert!(took < Duration::from_secs(2), "{took:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_full_connection_queue_does_not_hold_up_a_wake() {
        let tmp = tempfile::tempdir().unwrap();
        let (_listener, path) = full_listener(tmp.path());
        let ((), took) = within(Duration::from_secs(10), move || {
            imp::wake(&path.to_string_lossy())
        })
        .expect("the wake waited for the full queue");
        assert!(took < Duration::from_secs(1), "{took:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_bounded_connect_reaches_a_listener_and_reports_a_missing_one() {
        use std::io::{BufRead, Write};
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("ok.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (conn, _) = listener.accept().unwrap();
            let mut line = String::new();
            std::io::BufReader::new(&conn).read_line(&mut line).unwrap();
            (&conn).write_all(line.to_uppercase().as_bytes()).unwrap();
        });
        let path = path.to_string_lossy().into_owned();
        let info = InstanceInfo {
            v: PROTOCOL,
            pid: 1,
            started: 0,
            exe: String::new(),
            token: String::new(),
            endpoint: path.clone(),
            privilege: String::new(),
        };
        let reply = imp::exchange(&info, "hello\n", Duration::from_secs(5)).unwrap();
        assert_eq!(reply.trim_end(), "HELLO");
        server.join().unwrap();
        let gone = tmp.path().join("none.sock");
        let err = imp::connect_within(&gone, Instant::now() + Duration::from_secs(1)).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
        let long = "x".repeat(4096);
        let err = imp::connect_within(Path::new(&long), Instant::now() + Duration::from_secs(1))
            .unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
    }

    /// The connection is closed on exec, so a child started later gets no copy, and
    /// blocking again for the exchange.
    #[cfg(unix)]
    #[test]
    fn a_bounded_connect_is_closed_on_exec_and_blocking() {
        use std::os::unix::io::AsRawFd;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("ok.sock");
        let _listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let conn = imp::connect_within(&path, Instant::now() + Duration::from_secs(1)).unwrap();
        let fd = conn.as_raw_fd();
        // SAFETY: reading the flags of a descriptor `conn` owns.
        let (fd_flags, fl_flags) = unsafe {
            (
                libc::fcntl(fd, libc::F_GETFD),
                libc::fcntl(fd, libc::F_GETFL),
            )
        };
        assert_ne!(fd_flags & libc::FD_CLOEXEC, 0);
        assert_eq!(fl_flags & libc::O_NONBLOCK, 0);
    }

    #[test]
    fn an_activation_token_is_checked_and_forwarded() {
        assert_eq!(
            sanitize_activation_token("  tok_1  ").as_deref(),
            Some("tok_1")
        );
        assert_eq!(sanitize_activation_token(""), None);
        assert_eq!(sanitize_activation_token("has space"), None);
        assert_eq!(sanitize_activation_token("bad\ntoken"), None);
        assert_eq!(
            sanitize_activation_token(&"a".repeat(ACTIVATION_TOKEN_MAX + 1)),
            None
        );
        let cmd = Command::OpenWindow {
            dir: None,
            args: vec![],
            activation: Some("wayland-token".into()),
        };
        let line = request_line("t", &cmd).unwrap();
        assert!(line.contains("wayland-token"), "{line}");
        assert_eq!(parse_request(line.trim_end().as_bytes(), "t").unwrap(), cmd);
        let dropped = parse_request(
            br#"{"v":1,"token":"t","cmd":"open_window","activation":"no good"}"#,
            "t",
        );
        // Protocol version may not be 1; build a current line instead.
        let _ = dropped;
        let bad = format!(
            "{{\"v\":{PROTOCOL},\"token\":\"t\",\"cmd\":\"open_window\",\"activation\":\"no good\"}}"
        );
        assert_eq!(
            parse_request(bad.as_bytes(), "t").unwrap(),
            Command::OpenWindow {
                dir: None,
                args: vec![],
                activation: None,
            }
        );
        remember_activation(Some("wayland-token".into()));
        assert_eq!(
            take_forwarded_activation().as_deref(),
            Some("wayland-token")
        );
        assert!(activation_limit().contains("xdg-activation-v1"));
    }
}
