//! Bounded, read-only access for executable metadata.
//!
//! Offsets are checked against the file length before a seek. The running
//! total stops at [`TOTAL_READ`], and every read fails once `deadline` has
//! passed. Nothing here executes the file or opens a network connection.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::{Duration, Instant};

/// Bytes one preview may copy into memory, across every range it asks for.
pub const TOTAL_READ: u64 = 16 * 1024 * 1024;

/// Header, program, and section tables stop here.
pub const TABLE_CAP: usize = 1024 * 1024;

/// PE resources, Authenticode, and a Mach-O code signature stop here.
pub const BLOB_CAP: usize = 4 * 1024 * 1024;

/// `Info.plist` and an AppImage `.desktop` or metainfo file stop here.
pub const TEXT_CAP: usize = 1024 * 1024;

/// A `.desktop` file is only read from the front.
pub const DESKTOP_CAP: usize = 256 * 1024;

/// How long one parse may run. The UI thread is not the one that waits.
pub const TIME_LIMIT_SECS: u64 = 3;

/// `WinVerifyTrust` has no timeout of its own. Call it only when at least
/// this much of the parse budget is still left.
const TRUST_MIN_LEFT: Duration = Duration::from_secs(1);

/// Skip the trust API when the file is over the parse cap or the remaining
/// budget is under [`TRUST_MIN_LEFT`].
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) fn trust_call_allowed(len: u64, deadline: Instant, now: Instant) -> bool {
    len <= TOTAL_READ && deadline.saturating_duration_since(now) >= TRUST_MIN_LEFT
}

/// Displayed text is cut here so a hostile string cannot fill the window.
pub const VALUE_CHARS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fail {
    Time,
    Limit,
    Format,
    Truncated,
    Unsupported,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MetaError {
    pub fail: Fail,
}

impl MetaError {
    pub fn time() -> Self {
        Self { fail: Fail::Time }
    }
    pub fn limit() -> Self {
        Self { fail: Fail::Limit }
    }
    pub fn format() -> Self {
        Self { fail: Fail::Format }
    }
    pub fn truncated() -> Self {
        Self {
            fail: Fail::Truncated,
        }
    }
    pub fn unsupported() -> Self {
        Self {
            fail: Fail::Unsupported,
        }
    }
}

pub struct Reader {
    file: File,
    len: u64,
    used: u64,
    deadline: Instant,
}

impl Reader {
    /// `follow` matches the other preview reads: a selected symlink is opened
    /// through to its target. Bundle members pass `false` so a link inside
    /// the bundle is not followed out of it.
    pub fn open(path: &Path, follow: bool, deadline: Instant) -> Result<Self, MetaError> {
        let file = open_file(path, follow)?;
        let len = file.metadata().map_err(|_| MetaError::format())?.len();
        Ok(Self {
            file,
            len,
            used: 0,
            deadline,
        })
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn check(&self) -> Result<(), MetaError> {
        if Instant::now() >= self.deadline {
            Err(MetaError::time())
        } else {
            Ok(())
        }
    }

    #[cfg(windows)]
    pub(crate) fn allows_trust_call(&self) -> bool {
        trust_call_allowed(self.len, self.deadline, Instant::now())
    }

    /// The descriptor `WinVerifyTrust` should use, so the trust call sees the
    /// same follow decision as the parse.
    #[cfg(windows)]
    pub(crate) fn raw_handle(&self) -> std::os::windows::io::RawHandle {
        use std::os::windows::io::AsRawHandle;
        self.file.as_raw_handle()
    }

    pub fn read_at(&mut self, at: u64, n: usize, cap: usize) -> Result<Vec<u8>, MetaError> {
        self.check()?;
        if n > cap {
            return Err(MetaError::limit());
        }
        if n == 0 {
            return Ok(Vec::new());
        }
        let end = at.checked_add(n as u64).ok_or_else(MetaError::limit)?;
        if end > self.len {
            return Err(MetaError::truncated());
        }
        self.used = self
            .used
            .checked_add(n as u64)
            .ok_or_else(MetaError::limit)?;
        if self.used > TOTAL_READ {
            return Err(MetaError::limit());
        }
        self.file
            .seek(SeekFrom::Start(at))
            .map_err(|_| MetaError::format())?;
        let mut buf = vec![0u8; n];
        self.file
            .read_exact(&mut buf)
            .map_err(|_| MetaError::truncated())?;
        Ok(buf)
    }

    /// The leading bytes, or the whole file when it is shorter than `n`.
    pub fn prefix(&mut self, n: usize, cap: usize) -> Result<Vec<u8>, MetaError> {
        let want = n.min(cap).min(self.len.min(u64::from(u32::MAX)) as usize);
        if want == 0 {
            return Ok(Vec::new());
        }
        self.read_at(0, want, cap)
    }
}

fn open_file(path: &Path, follow: bool) -> Result<File, MetaError> {
    // A FIFO blocks in `open` until another process writes to it. A Windows
    // named pipe (`\\.\pipe\` or `\\?\pipe\`) can do the same inside
    // `File::open`. Reject both before opening, then check the descriptor so
    // a swap between stat and open cannot leave the worker parked.
    if is_named_pipe_path(path) || !is_regular_file(path, follow) {
        return Err(MetaError::format());
    }
    let file = open_regular(path, follow)?;
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return Err(MetaError::format());
    }
    #[cfg(unix)]
    clear_nonblock(&file)?;
    Ok(file)
}

/// Win32 named-pipe paths. `File::open` on one of these can wait for a peer.
/// Other spellings, such as `\Device\NamedPipe\`, are not recognized here.
fn is_named_pipe_path(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    let mut folded = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let ch = if ch == '/' { '\\' } else { ch };
        folded.push(ch.to_ascii_lowercase());
    }
    const HEADS: [&str; 2] = [r"\\.\pipe", r"\\?\pipe"];
    HEADS.iter().any(|head| {
        folded
            .strip_prefix(head)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'))
    })
}

fn is_regular_file(path: &Path, follow: bool) -> bool {
    let meta = if follow {
        std::fs::metadata(path)
    } else {
        std::fs::symlink_metadata(path)
    };
    meta.is_ok_and(|meta| meta.file_type().is_file())
}

#[cfg(unix)]
fn open_regular(path: &Path, follow: bool) -> Result<File, MetaError> {
    use std::os::unix::fs::OpenOptionsExt;
    // `O_NOFOLLOW` keeps the bundle rule. `O_NONBLOCK` makes a raced FIFO
    // return instead of waiting for a writer. `O_CLOEXEC` matches the
    // existing nofollow open.
    let mut flags = libc::O_CLOEXEC | libc::O_NONBLOCK;
    if !follow {
        flags |= libc::O_NOFOLLOW;
    }
    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(flags)
        .open(path)
        .map_err(|_| MetaError::format())
}

#[cfg(not(unix))]
fn open_regular(path: &Path, follow: bool) -> Result<File, MetaError> {
    if follow {
        File::open(path).map_err(|_| MetaError::format())
    } else {
        crate::nofollow::open_read(path).map_err(|_| MetaError::format())
    }
}

#[cfg(unix)]
fn clear_nonblock(file: &File) -> Result<(), MetaError> {
    use std::os::fd::AsRawFd;
    let fd = file.as_raw_fd();
    // SAFETY: `fd` belongs to `file`, which stays open across this call.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(MetaError::format());
    }
    let updated = flags & !libc::O_NONBLOCK;
    if updated == flags {
        return Ok(());
    }
    // SAFETY: same descriptor. The new flags are the previous status flags
    // with `O_NONBLOCK` cleared, so later reads wait for ordinary file data.
    let rc = unsafe { libc::fcntl(fd, libc::F_SETFL, updated) };
    if rc < 0 {
        Err(MetaError::format())
    } else {
        Ok(())
    }
}

pub fn ru16(buf: &[u8], off: usize, be: bool) -> Result<u16, MetaError> {
    let b = slice_at(buf, off, 2)?;
    Ok(if be {
        u16::from_be_bytes([b[0], b[1]])
    } else {
        u16::from_le_bytes([b[0], b[1]])
    })
}

pub fn ru32(buf: &[u8], off: usize, be: bool) -> Result<u32, MetaError> {
    let b = slice_at(buf, off, 4)?;
    Ok(if be {
        u32::from_be_bytes([b[0], b[1], b[2], b[3]])
    } else {
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    })
}

pub fn ru64(buf: &[u8], off: usize, be: bool) -> Result<u64, MetaError> {
    let b = slice_at(buf, off, 8)?;
    Ok(if be {
        u64::from_be_bytes(b.try_into().map_err(|_| MetaError::truncated())?)
    } else {
        u64::from_le_bytes(b.try_into().map_err(|_| MetaError::truncated())?)
    })
}

pub fn slice_at(buf: &[u8], off: usize, n: usize) -> Result<&[u8], MetaError> {
    let end = off.checked_add(n).ok_or_else(MetaError::limit)?;
    buf.get(off..end).ok_or_else(MetaError::truncated)
}

/// Drop control characters and bidi overrides, then cut the string.
pub fn clean(input: &str) -> String {
    let mut out = String::new();
    let mut count = 0usize;
    for ch in input.chars() {
        if ch.is_control() || is_bidi(ch) {
            continue;
        }
        out.push(ch);
        count += 1;
        if count >= VALUE_CHARS {
            break;
        }
    }
    out.trim().to_string()
}

fn is_bidi(ch: char) -> bool {
    matches!(
        ch,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

pub fn clean_bytes(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    clean(&text)
}

/// A C string inside `bytes`, stopping at the first NUL.
pub fn c_string(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    clean_bytes(&bytes[..end])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, SeekFrom, Write};
    use std::time::{Duration, Instant};

    #[test]
    fn clean_drops_controls_and_cuts_length() {
        let messy = format!(
            "A\u{0001}B\u{202E}C\u{200E}\u{200F}\u{061C}{}",
            "가".repeat(300)
        );
        let cleaned = clean(&messy);
        assert!(cleaned.starts_with("ABC가"));
        assert_eq!(cleaned.chars().count(), VALUE_CHARS);
        assert!(!cleaned.chars().any(|ch| ch.is_control() || is_bidi(ch)));
    }

    #[cfg(unix)]
    #[test]
    fn a_nofollow_open_rejects_a_symlink_and_a_follow_open_reads_the_target() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real.bin");
        std::fs::write(&real, b"MZ").unwrap();
        let link = tmp.path().join("link.bin");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        assert!(Reader::open(&link, false, deadline).is_err());
        let mut reader = Reader::open(&link, true, deadline).unwrap();
        assert_eq!(reader.prefix(2, 2).unwrap(), b"MZ");
    }

    #[test]
    fn trust_call_waits_for_a_second_and_stays_within_the_parse_cap() {
        let now = Instant::now();
        assert!(trust_call_allowed(
            TOTAL_READ,
            now + Duration::from_secs(1),
            now
        ));
        assert!(trust_call_allowed(0, now + Duration::from_secs(3), now));
        assert!(!trust_call_allowed(
            TOTAL_READ + 1,
            now + Duration::from_secs(3),
            now
        ));
        assert!(!trust_call_allowed(
            1,
            now + Duration::from_millis(999),
            now
        ));
        assert!(!trust_call_allowed(1, now, now));
        assert!(!trust_call_allowed(1, now - Duration::from_secs(1), now));
    }

    #[test]
    fn a_named_pipe_path_is_rejected_before_open() {
        let pipe = std::path::Path::new;
        assert!(super::is_named_pipe_path(pipe(r"\\.\pipe\blocked")));
        assert!(super::is_named_pipe_path(pipe(r"\\?\PIPE\blocked")));
        assert!(super::is_named_pipe_path(pipe("//./pipe/blocked")));
        assert!(super::is_named_pipe_path(pipe(r"\\.\pipe")));
        assert!(!super::is_named_pipe_path(pipe(r"\\.\piper\no")));
        assert!(!super::is_named_pipe_path(pipe(r"C:\Windows\notepad.exe")));
        assert!(!super::is_named_pipe_path(pipe(
            r"\\?\UNC\server\share.exe"
        )));
        let started = Instant::now();
        let deadline = started + Duration::from_secs(3);
        assert!(Reader::open(pipe(r"\\.\pipe\exe-meta-absent"), true, deadline).is_err());
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_is_rejected_without_waiting_for_a_writer() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("block.exe");
        make_fifo(&path);
        let started = Instant::now();
        let deadline = started + Duration::from_secs(3);
        assert!(Reader::open(&path, true, deadline).is_err());
        assert!(Reader::open(&path, false, deadline).is_err());
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[cfg(unix)]
    fn make_fifo(path: &std::path::Path) {
        use std::os::unix::ffi::OsStrExt;
        let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
        // SAFETY: `name` is a NUL-terminated path in this temp directory.
        // `mkfifo` only creates the node; it does not open it.
        let rc = unsafe { libc::mkfifo(name.as_ptr(), 0o644) };
        assert_eq!(rc, 0, "{}", std::io::Error::last_os_error());
    }

    #[test]
    fn the_read_budget_stops_before_the_file_is_consumed() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("wide.bin");
        let mut file = std::fs::File::create(&path).unwrap();
        file.seek(SeekFrom::Start(20 * 1024 * 1024)).unwrap();
        file.write_all(&[1]).unwrap();
        drop(file);
        let deadline = Instant::now() + Duration::from_secs(3);
        let mut reader = Reader::open(&path, true, deadline).unwrap();
        let chunk = 1024 * 1024;
        for _ in 0..16 {
            reader.read_at(0, chunk, chunk).unwrap();
        }
        let err = reader.read_at(0, chunk, chunk).unwrap_err();
        assert_eq!(err.fail, Fail::Limit);
        let err = reader.read_at(u64::MAX - 8, 32, TABLE_CAP).unwrap_err();
        assert_eq!(err.fail, Fail::Limit);
    }

    #[test]
    fn a_past_deadline_stops_on_the_first_read() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("small.bin");
        std::fs::write(&path, b"hello").unwrap();
        let past = Instant::now()
            .checked_sub(Duration::from_secs(30))
            .expect("clock");
        let mut reader = Reader::open(&path, true, past).unwrap();
        let err = reader.prefix(4, 4).unwrap_err();
        assert_eq!(err.fail, Fail::Time);
    }
}
