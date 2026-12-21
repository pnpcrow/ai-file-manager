//! Open and create files without following a symlink or a reparse point.
//!
//! `symlink_metadata` on a full path still walks through a link that replaced
//! an ancestor. This module opens one component at a time and stops when that
//! component is a link. `.` is skipped. `..` is opened in order, the way the
//! kernel walks, so `link/../file` is not rewritten to the link's sibling
//! before the link is seen.

use std::fs::File;
use std::io;
use std::path::{Component, Path, PathBuf};

/// A path could not be opened without following a link.
#[derive(Debug)]
pub enum OpenError {
    /// Some component is a symlink or another reparse point.
    Link(PathBuf),
    /// A FIFO, device node, socket, or Windows pipe path. It was not read or written.
    Special(PathBuf),
    /// A reparse point that does not redirect the name (cloud placeholder, dedup).
    /// A write must not truncate it.
    Reparse(PathBuf),
    /// The file's id changed between the check and the replace.
    Changed(PathBuf),
    /// The file mode has no write bit, or the Windows read-only attribute is set.
    /// The bytes were not changed.
    ReadOnly(PathBuf),
    /// Several names share this file. Nothing was written. `hold` is the
    /// identity a later detach must still see.
    HardLink {
        path: PathBuf,
        hold: Box<HardLinkHold>,
    },
    Io(io::Error),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Link(path) => write!(f, "refused a link: {}", path.display()),
            Self::Special(path) => write!(f, "refused a special file: {}", path.display()),
            Self::Reparse(path) => {
                write!(f, "refused a reparse point: {}", path.display())
            }
            Self::Changed(path) => write!(f, "the file changed: {}", path.display()),
            Self::ReadOnly(path) => write!(f, "read-only file: {}", path.display()),
            Self::HardLink { path, hold } => {
                write!(f, "hard link: {} names: {}", hold.nlink, path.display())
            }
            Self::Io(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for OpenError {}

impl From<io::Error> for OpenError {
    fn from(err: io::Error) -> Self {
        Self::Io(err)
    }
}

/// Drop `.` and keep `..`. Folding `..` first would look at a different file
/// than the kernel when an earlier component is a link.
pub fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// `IsReparseTagNameSurrogate`. A symlink and a mount-point (junction) set
/// this bit. A cloud placeholder, which does not redirect the name, does not.
pub fn reparse_tag_is_name_surrogate(tag: u32) -> bool {
    tag & 0x2000_0000 != 0
}

/// `FILE_GENERIC_READ` from `winnt.h`: `READ_CONTROL | FILE_READ_DATA |
/// FILE_READ_ATTRIBUTES | FILE_READ_EA | SYNCHRONIZE`. This is the mask
/// `CreateFileW` passes to `NtCreateFile` after it maps `GENERIC_READ`.
///
/// `GENERIC_READ` itself is `0x80000000`. It does not contain `SYNCHRONIZE`
/// (`0x00100000`) until that map runs. `NtCreateFile` with
/// `FILE_SYNCHRONOUS_IO_NONALERT` requires `SYNCHRONIZE` in `DesiredAccess`
/// ([NtCreateFile](https://learn.microsoft.com/en-us/windows-hardware/drivers/ddi/ntifs/nf-ntifs-ntcreatefile)).
/// Passing the unmapped generic bit makes Windows return
/// `STATUS_INVALID_PARAMETER` (`0xC000000D`) for a file, a directory, and a
/// junction alike. Wine maps the generic bit inside its own `NtCreateFile`,
/// so the same call succeeds there.
pub const NT_FILE_READ_ACCESS: u32 = 0x0012_0089;
/// `FILE_GENERIC_WRITE` plus `FILE_READ_ATTRIBUTES`: `READ_CONTROL |
/// FILE_WRITE_DATA | FILE_WRITE_ATTRIBUTES | FILE_WRITE_EA | FILE_APPEND_DATA |
/// FILE_READ_ATTRIBUTES | SYNCHRONIZE`.
///
/// `FILE_GENERIC_WRITE` is `0x0012_0116` and does not include
/// `FILE_READ_ATTRIBUTES` (`0x80`). After `NtCreateFile` this module calls
/// `GetFileInformationByHandleEx(FileAttributeTagInfo)`, and Windows refuses
/// that query without the read-attributes right (`ERROR_ACCESS_DENIED`, 5).
/// Wine does not check the right, so the same create succeeds there. The bit
/// is only enough to read the reparse tag. It is not `DELETE`, and it does
/// not add write data rights the generic write mask already lacks.
pub const NT_FILE_WRITE_ACCESS: u32 = 0x0012_0196;

/// Access mask for a direct `NtCreateFile`. `create` selects the write mask.
pub fn nt_desired_access(create: bool) -> u32 {
    if create {
        NT_FILE_WRITE_ACCESS
    } else {
        NT_FILE_READ_ACCESS
    }
}

#[cfg(windows)]
thread_local! {
    static NT_TRACE: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// The last Windows open this thread attempted. `na` off Windows.
///
/// A child open records `stage=child` plus the `NtCreateFile` arguments and
/// the Win32 code from `RtlNtStatusToDosError`. The drive root records
/// `stage=root` from `CreateFileW`.
pub fn last_nt_trace() -> String {
    #[cfg(windows)]
    {
        NT_TRACE.with(|trace| {
            let text = trace.borrow().clone();
            if text.is_empty() {
                "none".into()
            } else {
                text
            }
        })
    }
    #[cfg(not(windows))]
    {
        "na".into()
    }
}

#[cfg(windows)]
fn clear_nt_trace() {
    NT_TRACE.with(|trace| trace.borrow_mut().clear());
}

#[cfg(windows)]
fn note_nt_call(
    stage: &str,
    name: &std::ffi::OsStr,
    access: u32,
    options: u32,
    disposition: u32,
    attributes: u32,
    status: i32,
) {
    let name = name
        .to_string_lossy()
        .replace(|ch: char| ch.is_whitespace(), "_");
    let name = if name.is_empty() { "-".into() } else { name };
    let line = format!(
        "stage={stage},name={name},access=0x{access:08X},options=0x{options:08X},disp={disposition},attr=0x{attributes:02X},status=0x{:08X}",
        status as u32
    );
    NT_TRACE.with(|trace| *trace.borrow_mut() = line);
}

/// What a walk found. A link and an open error are different: a write refuses
/// both, and the sentence names which one it was.
#[derive(Debug)]
pub enum Walk {
    /// No component is a link, and every existing component could be stated.
    Clear,
    /// A symlink, a junction, or another name-surrogate reparse point.
    Link,
    /// An ancestor could not be stated. This is not evidence of a link.
    Io(io::Error),
}

/// Walk `path` without following a link. A missing final name is [`Walk::Clear`].
pub fn walk(path: &Path) -> Walk {
    match probe(path) {
        Probe::Link => Walk::Link,
        Probe::Io(err) => Walk::Io(err),
        Probe::Missing | Probe::File { .. } | Probe::Dir { .. } => Walk::Clear,
    }
}

/// True only when a component is a symlink or a name-surrogate reparse point.
/// An open error is [`Walk::Io`], not a link.
pub fn contains_link(path: &Path) -> bool {
    matches!(walk(path), Walk::Link)
}

/// `true` only when a component is a symlink or a name-surrogate reparse
/// point (a junction or a mount point). An open error is not a link.
pub fn is_name_surrogate(path: &Path) -> bool {
    matches!(probe(path), Probe::Link)
}

/// What [`probe`] and [`open_read`] say about `path`. Read-only. The preview
/// diagnostic prints this beside the body [`crate::preview::QuickLookPreview::load_entry`]
/// actually chose. It does not decide that body.
#[derive(Debug)]
pub struct OpenFacts {
    /// `File`, `Dir`, `Link`, `Missing`, or `Io`.
    pub probe: &'static str,
    pub len: Option<u64>,
    /// [`contains_link`]: a link only. An open error is not a link.
    pub contains_link: bool,
    /// [`is_name_surrogate`]: a symlink or a junction only.
    pub name_surrogate: bool,
    /// `ok`, `link`, or `io` from [`open_read`].
    pub open: &'static str,
    /// `io::Error::raw_os_error` from the probe, or from the open when the
    /// probe had none. On Windows a failed child `NtCreateFile` stores the
    /// Win32 code from `RtlNtStatusToDosError`.
    pub raw_os_error: Option<i32>,
    pub message: String,
    /// Arguments of the last Windows open on this thread. See [`last_nt_trace`].
    pub nt: String,
}

/// Probe `path` and open it for reading, without following a link.
pub fn open_facts(path: &Path) -> OpenFacts {
    let probed = probe(path);
    let (probe_name, len, probe_raw, probe_message) = match &probed {
        Probe::Missing => ("Missing", None, None, String::new()),
        Probe::Link => ("Link", None, None, String::new()),
        Probe::File { len } => ("File", Some(*len), None, String::new()),
        Probe::Dir { len } => ("Dir", Some(*len), None, String::new()),
        Probe::Io(err) => ("Io", None, err.raw_os_error(), err.to_string()),
    };
    let (open_name, open_raw, open_message) = match open_read(path) {
        Ok(_) => ("ok", None, String::new()),
        Err(OpenError::Link(_)) => ("link", None, String::from("link")),
        Err(OpenError::Special(_)) => ("special", None, String::from("special")),
        Err(OpenError::Reparse(_)) => ("reparse", None, String::from("reparse")),
        Err(OpenError::Changed(_)) => ("changed", None, String::from("changed")),
        Err(OpenError::ReadOnly(_)) => ("readonly", None, String::from("readonly")),
        Err(OpenError::HardLink { .. }) => ("hardlink", None, String::from("hardlink")),
        Err(OpenError::Io(err)) => ("io", err.raw_os_error(), err.to_string()),
    };
    let raw_os_error = probe_raw.or(open_raw);
    let message = if probe_message.is_empty() {
        open_message
    } else {
        probe_message
    };
    OpenFacts {
        probe: probe_name,
        len,
        contains_link: matches!(probed, Probe::Link),
        name_surrogate: matches!(probed, Probe::Link),
        open: open_name,
        raw_os_error,
        message,
        nt: last_nt_trace(),
    }
}

/// Refuse a write that would replace a file through a link, and say so on stderr.
pub fn refuse_link_overwrite(path: &Path) -> bool {
    match walk(path) {
        Walk::Link => {
            eprintln!(
                "ai-file-manager: refused overwrite through a link: {}",
                path.display()
            );
            true
        }
        Walk::Io(err) => {
            eprintln!(
                "ai-file-manager: refused overwrite because the path could not be opened: {} ({err})",
                path.display()
            );
            true
        }
        Walk::Clear => false,
    }
}

/// Byte length of the final component, without following a link to get it.
pub fn file_len(path: &Path) -> Result<u64, OpenError> {
    match probe(path) {
        Probe::File { len } | Probe::Dir { len } => Ok(len),
        Probe::Link => Err(OpenError::Link(lexical(path))),
        Probe::Missing => Err(OpenError::Io(io::Error::new(
            io::ErrorKind::NotFound,
            "not found",
        ))),
        Probe::Io(err) => Err(OpenError::Io(err)),
    }
}

/// Read the whole file. A symlink, including one used as an ancestor, is an error.
pub fn read(path: &Path) -> Result<Vec<u8>, OpenError> {
    let mut file = open_read(path)?;
    let mut buf = Vec::new();
    io::Read::read_to_end(&mut file, &mut buf)?;
    Ok(buf)
}

/// Open the final component for reading. Does not follow a link.
pub fn open_read(path: &Path) -> Result<File, OpenError> {
    open_kind(path, OpenKind::Read)
}

/// Create a new file. Fails if the name exists or any component is a link.
pub fn create_new(path: &Path) -> Result<File, OpenError> {
    open_kind(path, OpenKind::Create)
}

/// Replace the bytes of an existing file without truncating it first.
///
/// The new bytes go to a temporary file in the same directory, and that file
/// is renamed over the original only after `fsync` and a second check of the
/// file id. The original inode is left intact until that rename, including
/// when this call fails. A symlink, a junction, a link in any earlier
/// component, a FIFO, a device node, or a non-surrogate reparse point is an
/// error and nothing is written. Another name of a hard link keeps the old
/// bytes, because the rename replaces this directory entry only.
///
/// A file with two or more names is not replaced until
/// [`overwrite_detached`] is called with the same device and inode.
pub fn overwrite(path: &Path, bytes: &[u8]) -> Result<(), OpenError> {
    replace_contents(path, bytes, HardLinkChoice::Ask)
}

/// Replace one directory entry of a hard-linked file. Other names keep the
/// old bytes. Refuses when `hold` is no longer the file at `path`.
pub fn overwrite_detached(path: &Path, bytes: &[u8], hold: &HardLinkHold) -> Result<(), OpenError> {
    replace_contents(path, bytes, HardLinkChoice::Detach(hold.clone()))
}

#[cfg(test)]
std::thread_local! {
    static BEFORE_RECHECK: std::cell::Cell<Option<fn()>> = const { std::cell::Cell::new(None) };
}

/// Runs once, after the new bytes are durable and before the last id check.
#[cfg(test)]
pub(crate) fn arm_before_replace_recheck(hook: fn()) {
    BEFORE_RECHECK.with(|slot| slot.set(Some(hook)));
}

fn note_before_replace_recheck() {
    #[cfg(test)]
    BEFORE_RECHECK.with(|slot| {
        if let Some(hook) = slot.take() {
            hook();
        }
    });
}

/// What a replace would do. Nothing is written.
#[derive(Debug)]
pub enum ReplaceKind {
    Missing,
    Ready,
    ReadOnly,
    Link,
    Special,
    HardLink(HardLinkHold),
}

/// Stat the final file without creating a temporary or renaming.
pub fn classify_replace(path: &Path) -> Result<ReplaceKind, OpenError> {
    if is_pipe_path(path) {
        return Ok(ReplaceKind::Special);
    }
    #[cfg(unix)]
    {
        unix_classify(path)
    }
    #[cfg(windows)]
    {
        windows_classify(path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Err(OpenError::Io(io::Error::other(
            "atomic replace is not implemented on this platform",
        )))
    }
}

/// Identity captured while asking about a hard link. The replace checks it
/// again on the same kind of open, and writes nothing when it differs.
///
/// `nlink`, `len`, and the modification time are part of the check. Dropping
/// the other name makes `nlink` 1 while the device and inode stay the same,
/// and that would otherwise overwrite the only remaining copy of the old bytes.
#[derive(Clone, Debug)]
pub struct HardLinkHold {
    pub nlink: u64,
    pub dev: u64,
    pub ino: u64,
    pub len: u64,
    /// Unix `st_mtime` as bits, or the Windows last-write file time.
    pub modified: u64,
    /// Unix `st_mtime_nsec`. Zero on Windows, where `modified` is the whole time.
    pub modified_nsec: u64,
    #[cfg(windows)]
    stamp: crate::fs_engine::EntryStamp,
}

impl HardLinkHold {
    /// The same file the question was asked about.
    pub fn same_file(&self, other: &Self) -> bool {
        #[cfg(unix)]
        {
            self.dev == other.dev && self.ino == other.ino
        }
        #[cfg(windows)]
        {
            self.stamp.same_identity(&other.stamp)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = other;
            false
        }
    }

    /// Same file, and the same link count, length, and modification time.
    pub fn unchanged(&self, other: &Self) -> bool {
        self.same_file(other)
            && self.nlink == other.nlink
            && self.len == other.len
            && self.modified == other.modified
            && self.modified_nsec == other.modified_nsec
    }
}

/// `hold` still describes the file at `path`. A missing file, a link, or a
/// changed link count, length, or modification time is `Ok(false)`.
pub fn snapshot_matches(path: &Path, hold: &HardLinkHold) -> Result<bool, OpenError> {
    #[cfg(unix)]
    {
        unix_snapshot_matches(path, hold)
    }
    #[cfg(windows)]
    {
        windows_snapshot_matches(path, hold)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (path, hold);
        Ok(false)
    }
}

/// How many names a regular file has, when that number is at least 2.
/// A directory is not a hard link just because `.` and `..` raise its count.
pub fn hard_link_count(path: &Path) -> Option<u64> {
    match classify_replace(path) {
        Ok(ReplaceKind::HardLink(hold)) => Some(hold.nlink),
        _ => None,
    }
}

/// What to do when the open file has more than one name.
#[derive(Clone)]
enum HardLinkChoice {
    /// Return [`OpenError::HardLink`] and write nothing.
    Ask,
    /// Replace this directory entry after the id still matches.
    Detach(HardLinkHold),
}

fn replace_contents(path: &Path, bytes: &[u8], choice: HardLinkChoice) -> Result<(), OpenError> {
    if is_pipe_path(path) {
        return Err(OpenError::Special(lexical(path)));
    }
    #[cfg(unix)]
    {
        unix_overwrite_atomic(path, bytes, choice)
    }
    #[cfg(windows)]
    {
        windows_overwrite_atomic(path, bytes, choice)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (bytes, choice);
        Err(OpenError::Io(io::Error::other(
            "atomic replace is not implemented on this platform",
        )))
    }
}

/// `NUL`, `CON`, and the other DOS device names, including `\\.\NUL`.
/// Opening those is not opening a disk file. A normal file named `notes.txt`
/// is not a device.
#[cfg(windows)]
fn is_dos_device_path(path: &Path) -> bool {
    let raw = path.to_string_lossy();
    let folded = raw.replace('/', "\\");
    let leaf = folded
        .rsplit('\\')
        .find(|part| !part.is_empty())
        .unwrap_or("");
    let stem = leaf.split('.').next().unwrap_or(leaf).trim_end();
    let stem = stem.to_ascii_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit())
}

/// A named pipe or a mailslot, after the path is folded into one shape.
///
/// `\\?\`, `\\.\`, `\\?\UNC\`, and a local UNC server (`localhost`,
/// `127.0.0.1`) are peeled off. `GLOBALROOT\Device\NamedPipe` and
/// `GLOBALROOT\Device\Mailslot` become `pipe` and `mailslot`. Slashes and
/// case do not matter. A normal file whose name is `pipe` is not a device.
pub fn is_pipe_path(path: &Path) -> bool {
    !matches!(device_kind(&path.to_string_lossy()), DeviceKind::Other)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DeviceKind {
    Other,
    Pipe,
    Mailslot,
}

fn local_unc(rest: &str) -> String {
    if let Some(server) = rest.strip_prefix(r"unc\") {
        format!(r"\\{server}")
    } else {
        rest.to_string()
    }
}

fn device_kind(raw: &str) -> DeviceKind {
    let folded = raw.replace('/', "\\");
    if !folded.starts_with(r"\\") {
        return DeviceKind::Other;
    }
    let mut text = folded.to_ascii_lowercase();
    for _ in 0..8 {
        if let Some(rest) = text.strip_prefix(r"\\?\unc\") {
            text = format!(r"\\{rest}");
            continue;
        }
        if let Some(rest) = text.strip_prefix(r"\\?\") {
            text = local_unc(rest);
            continue;
        }
        if let Some(rest) = text.strip_prefix(r"\\.\") {
            text = local_unc(rest);
            continue;
        }
        if let Some(rest) = text.strip_prefix(r"\\localhost\") {
            text = rest.to_string();
            continue;
        }
        if let Some(rest) = text.strip_prefix(r"\\127.0.0.1\") {
            text = rest.to_string();
            continue;
        }
        if let Some(rest) = text.strip_prefix(r"globalroot\device\namedpipe\") {
            text = format!(r"pipe\{rest}");
            continue;
        }
        if let Some(rest) = text.strip_prefix(r"globalroot\device\mailslot\") {
            text = format!(r"mailslot\{rest}");
            continue;
        }
        break;
    }
    if text == "pipe" || text.starts_with(r"pipe\") {
        DeviceKind::Pipe
    } else if text == "mailslot" || text.starts_with(r"mailslot\") {
        DeviceKind::Mailslot
    } else {
        DeviceKind::Other
    }
}

/// Device id of the final component (Unix `st_dev`), or the Windows volume key
/// as a number when the path names a drive. `None` when the path is a link or
/// cannot be stated without following one.
pub fn device_id(path: &Path) -> Option<u64> {
    device_of(path)
}

enum OpenKind {
    Read,
    Create,
}

enum Probe {
    Missing,
    Link,
    File { len: u64 },
    Dir { len: u64 },
    Io(io::Error),
}

fn probe(path: &Path) -> Probe {
    match describe(path) {
        Ok(probe) => probe,
        Err(OpenError::Link(_)) => Probe::Link,
        Err(OpenError::Special(path)) => {
            Probe::Io(io::Error::other(format!("special file {}", path.display())))
        }
        Err(OpenError::Reparse(path)) => Probe::Io(io::Error::other(format!(
            "reparse point {}",
            path.display()
        ))),
        Err(OpenError::Changed(path)) => {
            Probe::Io(io::Error::other(format!("file changed {}", path.display())))
        }
        Err(OpenError::ReadOnly(path)) => Probe::Io(io::Error::other(format!(
            "read-only file {}",
            path.display()
        ))),
        Err(OpenError::HardLink { path, hold }) => Probe::Io(io::Error::other(format!(
            "hard link {} {}",
            hold.nlink,
            path.display()
        ))),
        Err(OpenError::Io(err)) if err.kind() == io::ErrorKind::NotFound => Probe::Missing,
        Err(OpenError::Io(err)) => Probe::Io(err),
    }
}

#[cfg(unix)]
fn describe(path: &Path) -> Result<Probe, OpenError> {
    unix_describe(path)
}

#[cfg(unix)]
fn open_kind(path: &Path, kind: OpenKind) -> Result<File, OpenError> {
    unix_open(path, kind)
}

#[cfg(unix)]
fn device_of(path: &Path) -> Option<u64> {
    unix_device(path)
}

#[cfg(unix)]
fn unix_describe(path: &Path) -> Result<Probe, OpenError> {
    let walked = unix_walk(path, WalkEnd::Stat)?;
    Ok(walked.probe)
}

#[cfg(unix)]
fn unix_open(path: &Path, kind: OpenKind) -> Result<File, OpenError> {
    let end = match kind {
        OpenKind::Read => WalkEnd::Read,
        OpenKind::Create => WalkEnd::Create,
    };
    let walked = unix_walk(path, end)?;
    walked.file.ok_or_else(|| {
        OpenError::Io(io::Error::new(
            io::ErrorKind::NotFound,
            "the path has no file",
        ))
    })
}

#[cfg(unix)]
fn unix_device(path: &Path) -> Option<u64> {
    // A link in the middle stops the walk. Following it would name a device
    // the path does not state on its own, so the id stays empty.
    unix_walk(path, WalkEnd::Stat).ok()?.device
}

#[cfg(unix)]
enum WalkEnd {
    Stat,
    Read,
    Create,
}

#[cfg(unix)]
struct Walked {
    probe: Probe,
    file: Option<File>,
    device: Option<u64>,
}

#[cfg(unix)]
fn unix_walk(path: &Path, end: WalkEnd) -> Result<Walked, OpenError> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::io::{AsRawFd, FromRawFd};

    if is_pipe_path(path) {
        return Err(OpenError::Special(lexical(path)));
    }
    let lexical = lexical(path);
    let mut names = Vec::new();
    let mut absolute = false;
    for component in lexical.components() {
        match component {
            Component::RootDir => absolute = true,
            Component::Normal(name) => names.push(name.to_os_string()),
            Component::ParentDir => names.push(std::ffi::OsString::from("..")),
            Component::Prefix(_) | Component::CurDir => {}
        }
    }
    let start = if absolute { "/" } else { "." };
    let start_name = CString::new(start).map_err(|_| {
        OpenError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains a NUL",
        ))
    })?;
    // SAFETY: `start_name` is NUL-terminated. `/` and `.` are directories.
    // The fd is owned by `File`.
    let root_fd = unsafe {
        libc::open(
            start_name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if root_fd < 0 {
        return Err(OpenError::Io(io::Error::last_os_error()));
    }
    let mut dir = unsafe { File::from_raw_fd(root_fd) };
    if names.is_empty() {
        return Ok(Walked {
            probe: Probe::Dir { len: 0 },
            file: None,
            device: fstat_dev(dir.as_raw_fd()),
        });
    }
    let last = names.len() - 1;
    for (index, name) in names.iter().enumerate() {
        let c_name = CString::new(name.as_bytes()).map_err(|_| {
            OpenError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "path contains a NUL",
            ))
        })?;
        let info = fstatat(dir.as_raw_fd(), &c_name)?;
        let is_last = index == last;
        if !is_last {
            if info.is_none() {
                return Err(OpenError::Io(io::Error::new(
                    io::ErrorKind::NotFound,
                    "not found",
                )));
            }
            let info = info.unwrap();
            if is_link_mode(info.st_mode) {
                return Err(OpenError::Link(lexical.clone()));
            }
            if !is_dir_mode(info.st_mode) {
                return Err(OpenError::Io(io::Error::other("not a directory")));
            }
            dir = openat(
                dir.as_raw_fd(),
                &c_name,
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0,
            )?;
            continue;
        }
        match end {
            WalkEnd::Stat | WalkEnd::Read => {
                let Some(info) = info else {
                    if matches!(end, WalkEnd::Stat) {
                        return Ok(Walked {
                            probe: Probe::Missing,
                            file: None,
                            device: None,
                        });
                    }
                    return Err(OpenError::Io(io::Error::new(
                        io::ErrorKind::NotFound,
                        "not found",
                    )));
                };
                if is_link_mode(info.st_mode) {
                    return Err(OpenError::Link(lexical));
                }
                if is_special_mode(info.st_mode) {
                    return Err(OpenError::Special(lexical));
                }
                let flags = if is_dir_mode(info.st_mode) {
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC
                } else {
                    libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC
                };
                let file = openat(dir.as_raw_fd(), &c_name, flags, 0)?;
                let stated = fstat_buf(file.as_raw_fd())?;
                if is_special_mode(stated.st_mode) || is_link_mode(stated.st_mode) {
                    return Err(if is_link_mode(stated.st_mode) {
                        OpenError::Link(lexical)
                    } else {
                        OpenError::Special(lexical)
                    });
                }
                let len = stated.st_size.max(0) as u64;
                let probe = if is_dir_mode(stated.st_mode) {
                    Probe::Dir { len }
                } else {
                    Probe::File { len }
                };
                return Ok(Walked {
                    probe,
                    file: if matches!(end, WalkEnd::Read) {
                        Some(file)
                    } else {
                        None
                    },
                    device: Some(dev_id(stated.st_dev)),
                });
            }
            WalkEnd::Create => {
                if info.is_some_and(|info| is_link_mode(info.st_mode)) {
                    return Err(OpenError::Link(lexical));
                }
                if info.is_some() {
                    return Err(OpenError::Io(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "the name exists",
                    )));
                }
                let file = openat(
                    dir.as_raw_fd(),
                    &c_name,
                    libc::O_CREAT
                        | libc::O_EXCL
                        | libc::O_WRONLY
                        | libc::O_NOFOLLOW
                        | libc::O_CLOEXEC,
                    0o644,
                )?;
                return Ok(Walked {
                    probe: Probe::File { len: 0 },
                    file: Some(file),
                    device: None,
                });
            }
        }
    }
    Err(OpenError::Io(io::Error::new(
        io::ErrorKind::NotFound,
        "empty path",
    )))
}

#[cfg(unix)]
fn is_link_mode(mode: libc::mode_t) -> bool {
    mode & libc::S_IFMT == libc::S_IFLNK
}

/// FIFO, device, or socket. Opening one for write can block forever.
#[cfg(unix)]
fn is_special_mode(mode: libc::mode_t) -> bool {
    matches!(
        mode & libc::S_IFMT,
        libc::S_IFIFO | libc::S_IFCHR | libc::S_IFBLK | libc::S_IFSOCK
    )
}

#[cfg(unix)]
fn is_dir_mode(mode: libc::mode_t) -> bool {
    mode & libc::S_IFMT == libc::S_IFDIR
}

#[cfg(unix)]
fn fstatat(dir: libc::c_int, name: &std::ffi::CStr) -> Result<Option<libc::stat>, OpenError> {
    let mut info = unsafe { std::mem::zeroed() };
    // SAFETY: `name` is one component of `dir`. `AT_SYMLINK_NOFOLLOW` stats the
    // name itself. A link is `S_IFLNK`, not an error.
    let rc = unsafe { libc::fstatat(dir, name.as_ptr(), &mut info, libc::AT_SYMLINK_NOFOLLOW) };
    if rc == 0 {
        return Ok(Some(info));
    }
    let err = io::Error::last_os_error();
    if err.kind() == io::ErrorKind::NotFound {
        return Ok(None);
    }
    if err.raw_os_error() == Some(libc::ELOOP) {
        return Err(OpenError::Link(PathBuf::new()));
    }
    Err(OpenError::Io(err))
}

#[cfg(unix)]
fn dev_id(dev: libc::dev_t) -> u64 {
    dev
}

#[cfg(unix)]
fn fstat_dev(fd: libc::c_int) -> Option<u64> {
    fstat_buf(fd).ok().map(|info| dev_id(info.st_dev))
}

#[cfg(unix)]
fn fstat_buf(fd: libc::c_int) -> Result<libc::stat, OpenError> {
    let mut info = unsafe { std::mem::zeroed() };
    // SAFETY: `fd` is open and was not followed from a symlink. The stat
    // buffer is writable. The size and device come from this fd, not from a
    // `fstatat` on the parent.
    let rc = unsafe { libc::fstat(fd, &mut info) };
    if rc == 0 {
        Ok(info)
    } else {
        Err(OpenError::Io(io::Error::last_os_error()))
    }
}

#[cfg(unix)]
fn openat(
    dir: libc::c_int,
    name: &std::ffi::CStr,
    flags: libc::c_int,
    mode: libc::c_int,
) -> Result<File, OpenError> {
    use std::os::unix::io::FromRawFd;
    // SAFETY: `dir` is open and `name` is one component. `O_NOFOLLOW` refuses a
    // symlink at this name. The new fd is owned by `File`.
    let fd = unsafe { libc::openat(dir, name.as_ptr(), flags, mode) };
    if fd < 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ELOOP) || err.raw_os_error() == Some(libc::ENOTDIR) {
            return Err(OpenError::Link(PathBuf::new()));
        }
        return Err(OpenError::Io(err));
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// Removes the temporary name. A failed removal is part of the error, so a
/// leftover `.partial` file is not hidden behind the original failure.
#[cfg(unix)]
fn fail_after_temp(
    dir_fd: std::os::unix::io::RawFd,
    name: &std::ffi::CStr,
    err: OpenError,
) -> OpenError {
    // SAFETY: `name` is the temporary file this call created in `dir_fd`.
    let rc = unsafe { libc::unlinkat(dir_fd, name.as_ptr(), 0) };
    if rc == 0 {
        return err;
    }
    let unlink_err = io::Error::last_os_error();
    OpenError::Io(io::Error::other(format!(
        "{err} (the temporary file is still there: {unlink_err})"
    )))
}

#[cfg(unix)]
fn file_len_of(size: impl Into<i128>) -> u64 {
    let size = size.into();
    if size < 0 {
        0
    } else {
        u64::try_from(size).unwrap_or(u64::MAX)
    }
}

#[cfg(unix)]
fn unix_modified(info: &libc::stat) -> (u64, u64) {
    (
        u64::from_ne_bytes(info.st_mtime.to_ne_bytes()),
        u64::from_ne_bytes(info.st_mtime_nsec.to_ne_bytes()),
    )
}

#[cfg(unix)]
fn unix_snapshot_matches(path: &Path, hold: &HardLinkHold) -> Result<bool, OpenError> {
    use std::os::unix::io::AsRawFd;
    let (dir, leaf) = unix_parent(path)?;
    let Some(info) = fstatat(dir.as_raw_fd(), &leaf)? else {
        return Ok(false);
    };
    if is_link_mode(info.st_mode) || is_special_mode(info.st_mode) || is_dir_mode(info.st_mode) {
        return Ok(false);
    }
    let (modified, modified_nsec) = unix_modified(&info);
    let now = HardLinkHold {
        nlink: info.st_nlink,
        dev: info.st_dev,
        ino: info.st_ino,
        len: file_len_of(info.st_size),
        modified,
        modified_nsec,
    };
    Ok(hold.unchanged(&now))
}

#[cfg(unix)]
fn unix_overwrite_atomic(
    path: &Path,
    bytes: &[u8],
    choice: HardLinkChoice,
) -> Result<(), OpenError> {
    use std::ffi::CString;
    use std::io::Write;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::io::{AsRawFd, FromRawFd};
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    let lexical = lexical(path);
    let mut names = Vec::new();
    let mut absolute = false;
    for component in lexical.components() {
        match component {
            Component::RootDir => absolute = true,
            Component::Normal(name) => names.push(name.to_os_string()),
            Component::ParentDir => names.push(std::ffi::OsString::from("..")),
            Component::Prefix(_) | Component::CurDir => {}
        }
    }
    if names.is_empty() {
        return Err(OpenError::Io(io::Error::other("not a file")));
    }
    let leaf = names.pop().unwrap();
    let start = if absolute { "/" } else { "." };
    let start_name = CString::new(start).map_err(|_| {
        OpenError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains a NUL",
        ))
    })?;
    // SAFETY: `start_name` is NUL-terminated. The fd is owned by `File`.
    let root_fd = unsafe {
        libc::open(
            start_name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if root_fd < 0 {
        return Err(OpenError::Io(io::Error::last_os_error()));
    }
    let mut dir = unsafe { File::from_raw_fd(root_fd) };
    for name in &names {
        let c_name = CString::new(name.as_bytes()).map_err(|_| {
            OpenError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "path contains a NUL",
            ))
        })?;
        let info = fstatat(dir.as_raw_fd(), &c_name)?
            .ok_or_else(|| OpenError::Io(io::Error::new(io::ErrorKind::NotFound, "not found")))?;
        if is_link_mode(info.st_mode) {
            return Err(OpenError::Link(lexical.clone()));
        }
        if !is_dir_mode(info.st_mode) {
            return Err(OpenError::Io(io::Error::other("not a directory")));
        }
        dir = openat(
            dir.as_raw_fd(),
            &c_name,
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0,
        )?;
    }
    let leaf_c = CString::new(leaf.as_bytes()).map_err(|_| {
        OpenError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains a NUL",
        ))
    })?;
    let Some(info) = fstatat(dir.as_raw_fd(), &leaf_c)? else {
        return Err(OpenError::Io(io::Error::new(
            io::ErrorKind::NotFound,
            "not found",
        )));
    };
    if is_link_mode(info.st_mode) {
        return Err(OpenError::Link(lexical));
    }
    if is_special_mode(info.st_mode) {
        return Err(OpenError::Special(lexical));
    }
    if is_dir_mode(info.st_mode) || info.st_mode & libc::S_IFMT != libc::S_IFREG {
        return Err(OpenError::Io(io::Error::other("not a file")));
    }
    // No owner, group, or other write bit. Root could still write; we refuse
    // so a read-only file is not replaced.
    if info.st_mode & 0o222 == 0 {
        return Err(OpenError::ReadOnly(lexical));
    }
    let dev = info.st_dev;
    let ino = info.st_ino;
    let nlink = info.st_nlink;
    let len = file_len_of(info.st_size);
    let (modified, modified_nsec) = unix_modified(&info);
    let dev_id = dev;
    let ino_id = ino;
    match &choice {
        HardLinkChoice::Detach(hold) => {
            if hold.dev != dev_id
                || hold.ino != ino_id
                || hold.nlink != nlink
                || hold.len != len
                || hold.modified != modified
                || hold.modified_nsec != modified_nsec
            {
                return Err(OpenError::Changed(lexical));
            }
        }
        HardLinkChoice::Ask if nlink >= 2 => {
            return Err(OpenError::HardLink {
                path: lexical,
                hold: Box::new(HardLinkHold {
                    nlink,
                    dev: dev_id,
                    ino: ino_id,
                    len,
                    modified,
                    modified_nsec,
                }),
            });
        }
        HardLinkChoice::Ask => {}
    }
    let file_mode = info.st_mode & 0o777;
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".aifm-{}-{seq}.partial", std::process::id());
    let tmp_c = CString::new(tmp_name).map_err(|_| {
        OpenError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains a NUL",
        ))
    })?;
    let mut tmp = openat(
        dir.as_raw_fd(),
        &tmp_c,
        libc::O_CREAT | libc::O_EXCL | libc::O_WRONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        file_mode as libc::c_int,
    )?;
    // `open` applies the process umask, so 0600 can land as 0644. Put the
    // original permission bits back before the rename.
    let chmod = unsafe { libc::fchmod(tmp.as_raw_fd(), file_mode as libc::mode_t) };
    if chmod != 0 {
        let err = io::Error::last_os_error();
        return Err(fail_after_temp(dir.as_raw_fd(), &tmp_c, OpenError::Io(err)));
    }
    let written = tmp.write_all(bytes).and_then(|_| tmp.sync_all());
    if let Err(err) = written {
        return Err(fail_after_temp(dir.as_raw_fd(), &tmp_c, OpenError::Io(err)));
    }
    drop(tmp);
    note_before_replace_recheck();
    let Some(again) = fstatat(dir.as_raw_fd(), &leaf_c)? else {
        return Err(fail_after_temp(
            dir.as_raw_fd(),
            &tmp_c,
            OpenError::Changed(lexical),
        ));
    };
    let again_len = file_len_of(again.st_size);
    let (again_modified, again_nsec) = unix_modified(&again);
    if again.st_dev != dev
        || again.st_ino != ino
        || again.st_nlink != nlink
        || again_len != len
        || again_modified != modified
        || again_nsec != modified_nsec
        || is_link_mode(again.st_mode)
    {
        return Err(fail_after_temp(
            dir.as_raw_fd(),
            &tmp_c,
            if is_link_mode(again.st_mode) {
                OpenError::Link(lexical)
            } else {
                OpenError::Changed(lexical)
            },
        ));
    }
    // SAFETY: both names are one component of `dir`. This replaces the
    // directory entry. It does not write the old inode, so another hard
    // link keeps the previous bytes.
    let rc = unsafe {
        libc::renameat(
            dir.as_raw_fd(),
            tmp_c.as_ptr(),
            dir.as_raw_fd(),
            leaf_c.as_ptr(),
        )
    };
    if rc != 0 {
        let err = io::Error::last_os_error();
        return Err(fail_after_temp(dir.as_raw_fd(), &tmp_c, OpenError::Io(err)));
    }
    // The directory entry is already the new file. A failed directory fsync
    // does not undo that, so it is logged and the replace still succeeds.
    let synced = unsafe { libc::fsync(dir.as_raw_fd()) };
    if synced != 0 {
        let err = io::Error::last_os_error();
        eprintln!("directory fsync after replace failed: {err}");
    }
    Ok(())
}

#[cfg(unix)]
fn unix_classify(path: &Path) -> Result<ReplaceKind, OpenError> {
    use std::os::unix::io::AsRawFd;
    let (dir, leaf) = unix_parent(path)?;
    let Some(info) = fstatat(dir.as_raw_fd(), &leaf)? else {
        return Ok(ReplaceKind::Missing);
    };
    if is_link_mode(info.st_mode) {
        return Ok(ReplaceKind::Link);
    }
    if is_special_mode(info.st_mode) {
        return Ok(ReplaceKind::Special);
    }
    if is_dir_mode(info.st_mode) || info.st_mode & libc::S_IFMT != libc::S_IFREG {
        return Err(OpenError::Io(io::Error::other("not a file")));
    }
    if info.st_mode & 0o222 == 0 {
        return Ok(ReplaceKind::ReadOnly);
    }
    let nlink = info.st_nlink;
    if nlink >= 2 {
        let (modified, modified_nsec) = unix_modified(&info);
        return Ok(ReplaceKind::HardLink(HardLinkHold {
            nlink,
            dev: info.st_dev,
            ino: info.st_ino,
            len: file_len_of(info.st_size),
            modified,
            modified_nsec,
        }));
    }
    Ok(ReplaceKind::Ready)
}

/// Rename `src` onto `dst` without following a link in either path.
///
/// The last component may be a symlink: that directory entry is renamed, not
/// its target. A link in an earlier component is an error. `EXDEV` is
/// returned as [`OpenError::Io`] so the caller can copy across devices.
#[cfg(unix)]
pub fn rename_replacing(src: &Path, dst: &Path) -> Result<(), OpenError> {
    use std::os::unix::io::AsRawFd;
    let (src_dir, src_name) = unix_parent(src)?;
    let (dst_dir, dst_name) = unix_parent(dst)?;
    // SAFETY: both names are one component of the directories opened above.
    let rc = unsafe {
        libc::renameat(
            src_dir.as_raw_fd(),
            src_name.as_ptr(),
            dst_dir.as_raw_fd(),
            dst_name.as_ptr(),
        )
    };
    if rc != 0 {
        Err(OpenError::Io(io::Error::last_os_error()))
    } else {
        Ok(())
    }
}

/// Open every component except the last with `O_NOFOLLOW`.
#[cfg(unix)]
fn unix_parent(path: &Path) -> Result<(File, std::ffi::CString), OpenError> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::io::{AsRawFd, FromRawFd};
    let lexical = lexical(path);
    let mut names = Vec::new();
    let mut absolute = false;
    for component in lexical.components() {
        match component {
            Component::RootDir => absolute = true,
            Component::Normal(name) => names.push(name.to_os_string()),
            Component::ParentDir => names.push(std::ffi::OsString::from("..")),
            Component::Prefix(_) | Component::CurDir => {}
        }
    }
    if names.is_empty() {
        return Err(OpenError::Io(io::Error::other("not a file")));
    }
    let leaf = names.pop().unwrap();
    let start = if absolute { "/" } else { "." };
    let start_name = CString::new(start).map_err(|_| {
        OpenError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains a NUL",
        ))
    })?;
    // SAFETY: `start_name` is NUL-terminated. The fd is owned by `File`.
    let root_fd = unsafe {
        libc::open(
            start_name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if root_fd < 0 {
        return Err(OpenError::Io(io::Error::last_os_error()));
    }
    let mut dir = unsafe { File::from_raw_fd(root_fd) };
    for name in &names {
        let c_name = CString::new(name.as_bytes()).map_err(|_| {
            OpenError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "path contains a NUL",
            ))
        })?;
        let info = fstatat(dir.as_raw_fd(), &c_name)?
            .ok_or_else(|| OpenError::Io(io::Error::new(io::ErrorKind::NotFound, "not found")))?;
        if is_link_mode(info.st_mode) {
            return Err(OpenError::Link(lexical));
        }
        if !is_dir_mode(info.st_mode) {
            return Err(OpenError::Io(io::Error::other("not a directory")));
        }
        dir = openat(
            dir.as_raw_fd(),
            &c_name,
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0,
        )?;
    }
    let leaf_c = CString::new(leaf.as_bytes()).map_err(|_| {
        OpenError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path contains a NUL",
        ))
    })?;
    Ok((dir, leaf_c))
}

#[cfg(windows)]
pub fn rename_replacing(src: &Path, dst: &Path) -> Result<(), OpenError> {
    // Opening both parents with the no-follow walk refuses a junction or a
    // symlink directory before `MoveFileExW`. The rename itself still names
    // the two paths; the opens are what stop an intermediate link.
    let src_parent = parent_or_dot(src);
    let dst_parent = parent_or_dot(dst);
    let _src_dir = open_read(src_parent)?;
    let _dst_dir = open_read(dst_parent)?;
    replace_move(src, dst).map_err(OpenError::Io)
}

/// Path rename used by [`rename_replacing`] after both parents were opened
/// without following a link. Overwrite of a checked file does not call this.
#[cfg(windows)]
fn replace_move(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };
    let from_w: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
    let to_w: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: both buffers are NUL-terminated and live across the call.
    let ok = unsafe {
        MoveFileExW(
            from_w.as_ptr(),
            to_w.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(windows)]
fn parent_or_dot(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

#[cfg(windows)]
fn describe(path: &Path) -> Result<Probe, OpenError> {
    windows_probe(path)
}

#[cfg(windows)]
fn open_kind(path: &Path, kind: OpenKind) -> Result<File, OpenError> {
    let mode = match kind {
        OpenKind::Read => WinOpen::Read,
        OpenKind::Create => WinOpen::Create,
    };
    windows_open(path, mode)
}

#[cfg(windows)]
fn device_of(path: &Path) -> Option<u64> {
    windows_volume_key(path)
}

/// Drive letter, or `\\server\share` with the server and share lowercased.
/// `\\?\UNC\` and `\\.\UNC\` name the same share as `\\server\share`.
#[cfg(any(windows, test))]
pub(crate) fn volume_key_text(path: &str) -> Option<String> {
    let mut text = path.replace('/', "\\");
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        text = format!(r"\\{rest}");
    } else if let Some(rest) = text.strip_prefix(r"\\.\UNC\") {
        text = format!(r"\\{rest}");
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        text = rest.to_string();
    }
    if let Some(rest) = text.strip_prefix(r"\\") {
        let mut parts = rest.split('\\').filter(|part| !part.is_empty());
        let server = parts.next()?.to_ascii_lowercase();
        let share = parts.next()?.to_ascii_lowercase();
        if server == "." || server == "?" {
            return None;
        }
        return Some(format!(r"\\{server}\{share}"));
    }
    let bytes = text.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' {
        return Some(text[..2].to_ascii_uppercase());
    }
    None
}

#[cfg(windows)]
fn windows_volume_key(path: &Path) -> Option<u64> {
    volume_key_text(&path.to_string_lossy()).map(|text| hash_key(&text))
}

#[cfg(windows)]
fn hash_key(text: &str) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

#[cfg(windows)]
fn windows_probe(path: &Path) -> Result<Probe, OpenError> {
    match windows_walk(path, WinOpen::Read) {
        Ok(file) => {
            let meta = file.metadata()?;
            let len = meta.len();
            if meta.is_dir() {
                Ok(Probe::Dir { len })
            } else {
                Ok(Probe::File { len })
            }
        }
        Err(OpenError::Io(err)) if err.kind() == io::ErrorKind::NotFound => Ok(Probe::Missing),
        Err(err) => Err(err),
    }
}

/// How the final component is opened. Ancestors are always [`WinOpen::Read`].
#[cfg(windows)]
#[derive(Clone, Copy)]
enum WinOpen {
    Read,
    /// `FILE_CREATE`. Fails when the name already exists.
    Create,
    /// `FILE_OPEN` with write access. Does not create and does not truncate
    /// until the caller has seen that the handle is not a reparse point.
    Overwrite,
}

#[cfg(windows)]
fn windows_open(path: &Path, mode: WinOpen) -> Result<File, OpenError> {
    windows_walk(path, mode)
}

/// Open `path` one component at a time from the parent handle. The final name
/// is not opened again by its absolute path, so a link swapped in after the
/// ancestor check is not followed.
#[cfg(windows)]
fn windows_walk(path: &Path, end: WinOpen) -> Result<File, OpenError> {
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Storage::FileSystem::GetFileType;

    if is_pipe_path(path) || is_dos_device_path(path) {
        return Err(OpenError::Special(lexical(path)));
    }
    clear_nt_trace();
    let path = lexical(path);
    let (root, names) = windows_root(&path);
    let mut current = open_root(&root)?;
    if names.is_empty() {
        return Ok(unsafe { File::from_raw_handle(current as _) });
    }
    for (index, name) in names.iter().enumerate() {
        let last = index + 1 == names.len();
        let mode = if last { end } else { WinOpen::Read };
        let child = match nt_open_child(current, name, mode) {
            Ok(child) => child,
            Err(err) => {
                unsafe {
                    CloseHandle(current);
                }
                return Err(err);
            }
        };
        unsafe {
            CloseHandle(current);
        }
        current = child;
    }
    if matches!(end, WinOpen::Read | WinOpen::Overwrite) {
        // SAFETY: `current` is the handle just opened for this path. The call
        // only classifies it. A pipe or a character device is closed here.
        let kind = unsafe { GetFileType(current) };
        // `FILE_TYPE_REMOTE` is a flag or-ed onto the type. A disk file stays
        // a disk file. A pipe, a mailslot, or a character device does not.
        let base = kind & !0x8000;
        if base != 0x0001 {
            unsafe { CloseHandle(current) };
            return Err(OpenError::Special(path));
        }
    }
    Ok(unsafe { File::from_raw_handle(current as _) })
}

#[cfg(windows)]
fn windows_root(path: &Path) -> (PathBuf, Vec<std::ffi::OsString>) {
    let mut root = PathBuf::new();
    let mut names = Vec::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => root.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => names.push(std::ffi::OsString::from("..")),
            Component::Normal(name) => names.push(name.to_os_string()),
        }
    }
    if root.as_os_str().is_empty() {
        root.push(".");
    }
    (root, names)
}

#[cfg(windows)]
fn open_root(path: &Path) -> Result<windows_sys::Win32::Foundation::HANDLE, OpenError> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{GENERIC_READ, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    // SAFETY: `wide` is the drive or `.`, NUL-terminated. The reparse flag
    // reports a link at this exact path. Children are opened from the handle.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        let err = io::Error::last_os_error();
        let status = err.raw_os_error().unwrap_or(i32::MIN);
        note_nt_call("root", path.as_os_str(), GENERIC_READ, 0, 0, 0, status);
        return Err(OpenError::Io(err));
    }
    keep_or_refuse(handle, path)
}

/// NT `FILE_CREATE`. Win32 [`CREATE_NEW`](windows_sys::Win32::Storage::FileSystem::CREATE_NEW)
/// is 1 and would reopen the absolute path; a child is created on the parent handle instead.
#[cfg(windows)]
const FILE_CREATE: u32 = 2;
#[cfg(windows)]
const FILE_OPEN: u32 = 1;
#[cfg(windows)]
const FILE_OPEN_REPARSE_POINT_NT: u32 = 0x0020_0000;
#[cfg(windows)]
const FILE_SYNCHRONOUS_IO_NONALERT: u32 = 0x0000_0020;

#[cfg(windows)]
fn nt_open_child(
    parent: windows_sys::Win32::Foundation::HANDLE,
    name: &std::ffi::OsStr,
    mode: WinOpen,
) -> Result<windows_sys::Win32::Foundation::HANDLE, OpenError> {
    use windows_sys::Win32::Foundation::CloseHandle;
    let handle = nt_create(parent, name, mode, true)?;
    let kind = match reparse_kind(handle) {
        Ok(kind) => kind,
        Err(err) => {
            // The query failed after the open. Close the handle. A `FILE_CREATE`
            // that already succeeded leaves the zero-byte file it just made:
            // this mask has no `DELETE`, and removing the path could delete a
            // different file that replaced the name. A file this call did not
            // create is not removed either.
            unsafe {
                CloseHandle(handle);
            }
            return Err(err);
        }
    };
    match kind {
        ReparseKind::Surrogate => {
            unsafe {
                CloseHandle(handle);
            }
            Err(OpenError::Link(PathBuf::from(name)))
        }
        ReparseKind::Other => {
            // A write must not truncate a cloud placeholder or a dedup file.
            // A read opens it again without the reparse flag so the bytes
            // (not the reparse buffer) come back.
            if matches!(mode, WinOpen::Overwrite) {
                unsafe {
                    CloseHandle(handle);
                }
                return Err(OpenError::Reparse(PathBuf::from(name)));
            }
            unsafe {
                CloseHandle(handle);
            }
            nt_create(parent, name, mode, false)
        }
        ReparseKind::None => Ok(handle),
    }
}

#[cfg(windows)]
enum ReparseKind {
    None,
    Surrogate,
    Other,
}

#[cfg(windows)]
fn reparse_kind(handle: windows_sys::Win32::Foundation::HANDLE) -> Result<ReparseKind, OpenError> {
    use windows_sys::Win32::Storage::FileSystem::{
        FileAttributeTagInfo, GetFileInformationByHandleEx, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_ATTRIBUTE_TAG_INFO,
    };
    let mut info = FILE_ATTRIBUTE_TAG_INFO {
        FileAttributes: 0,
        ReparseTag: 0,
    };
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileAttributeTagInfo,
            &mut info as *mut FILE_ATTRIBUTE_TAG_INFO as *mut _,
            std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(OpenError::Io(io::Error::last_os_error()));
    }
    if info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        return Ok(ReparseKind::None);
    }
    if reparse_tag_is_name_surrogate(info.ReparseTag) {
        Ok(ReparseKind::Surrogate)
    } else {
        Ok(ReparseKind::Other)
    }
}

#[cfg(windows)]
fn keep_or_refuse(
    handle: windows_sys::Win32::Foundation::HANDLE,
    name: &Path,
) -> Result<windows_sys::Win32::Foundation::HANDLE, OpenError> {
    use windows_sys::Win32::Foundation::CloseHandle;
    match reparse_kind(handle) {
        Ok(ReparseKind::Surrogate) => {
            unsafe {
                CloseHandle(handle);
            }
            Err(OpenError::Link(name.to_path_buf()))
        }
        Ok(_) => Ok(handle),
        Err(err) => {
            unsafe {
                CloseHandle(handle);
            }
            Err(err)
        }
    }
}

#[cfg(windows)]
fn nt_create(
    parent: windows_sys::Win32::Foundation::HANDLE,
    name: &std::ffi::OsStr,
    mode: WinOpen,
    reparse: bool,
) -> Result<windows_sys::Win32::Foundation::HANDLE, OpenError> {
    use std::mem::ManuallyDrop;
    use std::os::windows::io::{FromRawHandle, IntoRawHandle};
    // The parent handle stays open. `File` would close it on drop.
    let parent_file = ManuallyDrop::new(unsafe { File::from_raw_handle(parent as _) });
    // `FILE_GENERIC_*`, not `GENERIC_*`. See [`nt_desired_access`].
    // Overwrite uses the write mask with `FILE_OPEN`, not `FILE_OVERWRITE`:
    // the latter truncates before the reparse tag can be refused.
    let write = matches!(mode, WinOpen::Create | WinOpen::Overwrite);
    let access = nt_desired_access(write);
    // NT `FILE_CREATE` is 2. Win32 `CREATE_NEW` is 1 and is not passed to
    // `CreateFileW` on the absolute path.
    let disposition = match mode {
        WinOpen::Create => FILE_CREATE,
        WinOpen::Read | WinOpen::Overwrite => FILE_OPEN,
    };
    let mut options = FILE_SYNCHRONOUS_IO_NONALERT | 0x4000; // backup intent, so a directory opens
    if reparse {
        options |= FILE_OPEN_REPARSE_POINT_NT;
    }
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
    let opened = crate::pinned_write::nt_open_relative(
        &parent_file,
        name,
        access,
        disposition,
        FILE_ATTRIBUTE_NORMAL,
        options,
    );
    let status = match &opened {
        Ok(_) => 0,
        Err(err) => err.raw_os_error().unwrap_or(i32::MIN),
    };
    note_nt_call(
        "child",
        name,
        access,
        options,
        disposition,
        FILE_ATTRIBUTE_NORMAL,
        status,
    );
    let file = opened.map_err(nt_io)?;
    Ok(file.into_raw_handle() as _)
}

#[cfg(windows)]
fn nt_io(err: io::Error) -> OpenError {
    use windows_sys::Win32::Foundation::{
        ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND,
    };
    // `nt_open_relative` already mapped the NTSTATUS to these Win32 codes.
    match err.raw_os_error() {
        Some(code)
            if code == ERROR_FILE_NOT_FOUND as i32 || code == ERROR_PATH_NOT_FOUND as i32 =>
        {
            OpenError::Io(io::Error::new(io::ErrorKind::NotFound, "not found"))
        }
        Some(code) if code == ERROR_ALREADY_EXISTS as i32 => OpenError::Io(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "the name exists",
        )),
        _ => OpenError::Io(err),
    }
}

#[cfg(windows)]
fn windows_size_and_time(
    info: &windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION,
) -> (u64, u64) {
    let len = (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow);
    let modified = (u64::from(info.ftLastWriteTime.dwHighDateTime) << 32)
        | u64::from(info.ftLastWriteTime.dwLowDateTime);
    (len, modified)
}

#[cfg(windows)]
fn windows_snapshot_matches(path: &Path, hold: &HardLinkHold) -> Result<bool, OpenError> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY,
    };
    let file = match windows_open(path, WinOpen::Read) {
        Ok(file) => file,
        Err(OpenError::Io(err)) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(OpenError::Link(_)) | Err(OpenError::Special(_)) | Err(OpenError::Reparse(_)) => {
            return Ok(false);
        }
        Err(err) => return Err(err),
    };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let got = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    if got == 0 {
        return Err(OpenError::Io(io::Error::last_os_error()));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        return Ok(false);
    }
    let stamp = match crate::fs_engine::EntryStamp::from_open_file(&file) {
        Some(stamp) => stamp,
        None => return Ok(false),
    };
    let (len, modified) = windows_size_and_time(&info);
    let now = HardLinkHold {
        nlink: u64::from(info.nNumberOfLinks),
        dev: u64::from(info.dwVolumeSerialNumber),
        ino: u64::from(info.nFileIndexLow) | (u64::from(info.nFileIndexHigh) << 32),
        len,
        modified,
        modified_nsec: 0,
        stamp,
    };
    Ok(hold.unchanged(&now))
}

#[cfg(windows)]
fn windows_classify(path: &Path) -> Result<ReplaceKind, OpenError> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_READONLY,
    };
    let file = match windows_open(path, WinOpen::Read) {
        Ok(file) => file,
        Err(OpenError::Link(_)) => return Ok(ReplaceKind::Link),
        Err(OpenError::Special(_)) => return Ok(ReplaceKind::Special),
        Err(OpenError::Io(err)) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(ReplaceKind::Missing);
        }
        Err(err) => return Err(err),
    };
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let got = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    if got == 0 {
        return Err(OpenError::Io(io::Error::last_os_error()));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        return Err(OpenError::Io(io::Error::other("not a file")));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_READONLY != 0 {
        return Ok(ReplaceKind::ReadOnly);
    }
    let nlink = u64::from(info.nNumberOfLinks);
    if nlink >= 2 {
        let stamp = crate::fs_engine::EntryStamp::from_open_file(&file).ok_or_else(|| {
            OpenError::Io(io::Error::other(
                "the file has no id, so it was not replaced",
            ))
        })?;
        let (len, modified) = windows_size_and_time(&info);
        return Ok(ReplaceKind::HardLink(HardLinkHold {
            nlink,
            dev: u64::from(info.dwVolumeSerialNumber),
            ino: u64::from(info.nFileIndexLow) | (u64::from(info.nFileIndexHigh) << 32),
            len,
            modified,
            modified_nsec: 0,
            stamp,
        }));
    }
    Ok(ReplaceKind::Ready)
}

#[cfg(windows)]
fn windows_overwrite_atomic(
    path: &Path,
    bytes: &[u8],
    choice: HardLinkChoice,
) -> Result<(), OpenError> {
    use std::io::Write;
    use std::os::windows::io::AsRawHandle;
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, SetFileAttributesW, BY_HANDLE_FILE_INFORMATION,
        FILE_ATTRIBUTE_READONLY,
    };

    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

    let file = windows_open(path, WinOpen::Overwrite)?;
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is zeroed and the handle is the file we are about to replace.
    let got = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    if got == 0 {
        return Err(OpenError::Io(io::Error::last_os_error()));
    }
    let before = crate::fs_engine::EntryStamp::from_open_file(&file).ok_or_else(|| {
        OpenError::Io(io::Error::other(
            "the file has no id, so it was not replaced",
        ))
    })?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_READONLY != 0 {
        return Err(OpenError::ReadOnly(lexical(path)));
    }
    let nlink = u64::from(info.nNumberOfLinks);
    let attributes = info.dwFileAttributes;
    let (len, modified) = windows_size_and_time(&info);
    match &choice {
        HardLinkChoice::Detach(hold) => {
            if !hold.stamp.same_identity(&before)
                || hold.nlink != nlink
                || hold.len != len
                || hold.modified != modified
            {
                return Err(OpenError::Changed(lexical(path)));
            }
        }
        HardLinkChoice::Ask if nlink >= 2 => {
            return Err(OpenError::HardLink {
                path: lexical(path),
                hold: Box::new(HardLinkHold {
                    nlink,
                    dev: u64::from(info.dwVolumeSerialNumber),
                    ino: u64::from(info.nFileIndexLow) | (u64::from(info.nFileIndexHigh) << 32),
                    len,
                    modified,
                    modified_nsec: 0,
                    stamp: before.clone(),
                }),
            });
        }
        HardLinkChoice::Ask => {}
    }
    drop(file);
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".aifm-{}-{seq}.partial", std::process::id()));
    let mut out = create_new(&tmp)?;
    if let Err(err) = out.write_all(bytes).and_then(|_| out.sync_all()) {
        drop(out);
        return Err(discard_temp(&tmp, OpenError::Io(err)));
    }
    drop(out);
    // The new file keeps the original attributes (archive, hidden, and so on).
    {
        use std::os::windows::ffi::OsStrExt;
        let wide: Vec<u16> = tmp.as_os_str().encode_wide().chain(Some(0)).collect();
        let copied = unsafe { SetFileAttributesW(wide.as_ptr(), attributes) };
        if copied == 0 {
            let err = io::Error::last_os_error();
            return Err(discard_temp(&tmp, OpenError::Io(err)));
        }
    }
    note_before_replace_recheck();
    let again = match windows_open(path, WinOpen::Overwrite) {
        Ok(file) => file,
        Err(err) => return Err(discard_temp(&tmp, err)),
    };
    let mut again_info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let again_got = unsafe { GetFileInformationByHandle(again.as_raw_handle(), &mut again_info) };
    let (again_len, again_modified) = windows_size_and_time(&again_info);
    let same = again_got != 0
        && crate::fs_engine::EntryStamp::from_open_file(&again)
            .is_some_and(|stamp| before.same_identity(&stamp))
        && u64::from(again_info.nNumberOfLinks) == nlink
        && again_len == len
        && again_modified == modified;
    if !same {
        return Err(discard_temp(&tmp, OpenError::Changed(lexical(path))));
    }
    let Some(parent_path) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    else {
        return Err(discard_temp(
            &tmp,
            OpenError::Io(io::Error::other("the file has no parent directory")),
        ));
    };
    let Some(leaf) = path.file_name() else {
        return Err(discard_temp(
            &tmp,
            OpenError::Io(io::Error::other("the file has no name")),
        ));
    };
    // `again` stays open until the rename returns. The parent is opened
    // without following a link and is the rename root.
    let parent = match crate::pinned_write::open_rename_directory(parent_path) {
        Ok(dir) => dir,
        Err(crate::pinned_write::Fail::Link) => {
            return Err(discard_temp(&tmp, OpenError::Link(lexical(path))));
        }
        Err(err) => {
            return Err(discard_temp(
                &tmp,
                OpenError::Io(io::Error::other(format!(
                    "the parent directory could not be opened: {err:?}"
                ))),
            ));
        }
    };
    let replaced = crate::pinned_write::replace_checked_name(&tmp, &parent, leaf, &again);
    drop(again);
    drop(parent);
    match replaced {
        Ok(()) => Ok(()),
        Err(crate::pinned_write::ReplaceDeny::Changed) => {
            Err(discard_temp(&tmp, OpenError::Changed(lexical(path))))
        }
        Err(crate::pinned_write::ReplaceDeny::Link) => {
            Err(discard_temp(&tmp, OpenError::Link(lexical(path))))
        }
        Err(crate::pinned_write::ReplaceDeny::Io(err)) => {
            Err(discard_temp(&tmp, OpenError::Io(err)))
        }
    }
}

#[cfg(windows)]
fn discard_temp(tmp: &Path, err: OpenError) -> OpenError {
    match std::fs::remove_file(tmp) {
        Ok(()) => err,
        Err(remove) if remove.kind() == io::ErrorKind::NotFound => err,
        Err(remove) => OpenError::Io(io::Error::other(format!("{err}; {remove}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::io::Write;

    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    #[test]
    fn lexical_keeps_parent_dir_so_a_link_is_not_folded_away() {
        let path = lexical(Path::new("/tmp/a/../b/./c"));
        assert_eq!(path, PathBuf::from("/tmp/a/../b/c"));
    }

    #[test]
    fn nt_create_file_access_includes_synchronize_and_not_the_generic_bit() {
        // `GENERIC_READ` is 0x80000000. `SYNCHRONIZE` is 0x00100000.
        assert_eq!(nt_desired_access(false), 0x0012_0089);
        assert_eq!(nt_desired_access(true), 0x0012_0196);
        assert_eq!(nt_desired_access(true) & 0x80, 0x80);
        assert_eq!(nt_desired_access(false) & 0x0010_0000, 0x0010_0000);
        assert_eq!(nt_desired_access(true) & 0x0010_0000, 0x0010_0000);
        assert_eq!(nt_desired_access(false) & 0x8000_0000, 0);
        assert_eq!(nt_desired_access(true) & 0x4000_0000, 0);
    }

    #[cfg(windows)]
    #[test]
    fn the_nt_access_mask_matches_file_generic_read_and_write() {
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES,
        };
        assert_eq!(NT_FILE_READ_ACCESS, FILE_GENERIC_READ);
        assert_eq!(
            NT_FILE_WRITE_ACCESS,
            FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES
        );
        assert_eq!(NT_FILE_WRITE_ACCESS, 0x0012_0196);
    }

    #[test]
    fn a_name_surrogate_reparse_tag_is_a_link_and_a_cloud_tag_is_not() {
        // Windows reparse tags. The name-surrogate bit is not a Linux symlink.
        assert!(reparse_tag_is_name_surrogate(0xA000_000C)); // IO_REPARSE_TAG_SYMLINK
        assert!(reparse_tag_is_name_surrogate(0xA000_0003)); // IO_REPARSE_TAG_MOUNT_POINT
        assert!(reparse_tag_is_name_surrogate(0xA000_001D)); // IO_REPARSE_TAG_LX_SYMLINK
        assert!(!reparse_tag_is_name_surrogate(0x9000_001A)); // IO_REPARSE_TAG_CLOUD
        assert!(!reparse_tag_is_name_surrogate(0x8000_0013)); // IO_REPARSE_TAG_DEDUP
        assert!(!reparse_tag_is_name_surrogate(0x8000_0014)); // IO_REPARSE_TAG_NFS
        assert!(!reparse_tag_is_name_surrogate(0x8000_001B)); // IO_REPARSE_TAG_APPEXECLINK
        assert!(!reparse_tag_is_name_surrogate(0));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_is_not_read_and_not_written_through() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let secret = real.join("secret.txt");
        std::fs::write(&secret, b"secret").unwrap();
        let link = tmp.path().join("link");
        symlink(&real, &link).unwrap();
        let file_link = tmp.path().join("file-link");
        symlink(&secret, &file_link).unwrap();

        assert!(is_name_surrogate(&link));
        assert!(is_name_surrogate(&file_link));
        assert!(contains_link(&link));
        assert!(contains_link(&file_link));
        assert!(contains_link(&link.join("secret.txt")));
        assert!(matches!(read(&file_link), Err(OpenError::Link(_))));
        assert!(matches!(
            read(&link.join("secret.txt")),
            Err(OpenError::Link(_))
        ));
        let dest = link.join("out.txt");
        assert!(refuse_link_overwrite(&dest));
        assert!(matches!(create_new(&dest), Err(OpenError::Link(_))));
        assert!(!secret_was_replaced(&real));
        assert!(!real.join("out.txt").exists());

        let original = std::fs::read(&secret).unwrap();
        assert!(matches!(
            overwrite(&file_link, b"clobber"),
            Err(OpenError::Link(_))
        ));
        assert_eq!(std::fs::read(&secret).unwrap(), original);
        assert!(std::fs::symlink_metadata(&file_link)
            .unwrap()
            .file_type()
            .is_symlink());
        let broken = tmp.path().join("broken");
        symlink("missing-target", &broken).unwrap();
        assert!(matches!(overwrite(&broken, b"x"), Err(OpenError::Link(_))));
        assert!(!tmp.path().join("missing-target").exists());
    }

    #[cfg(unix)]
    #[test]
    fn overwrite_replaces_a_plain_file_and_refuses_a_symlink_component() {
        let tmp = tempfile::tempdir().unwrap();
        let plain = tmp.path().join("plain.txt");
        std::fs::write(&plain, b"old-contents").unwrap();
        overwrite(&plain, b"new").unwrap();
        assert_eq!(std::fs::read(&plain).unwrap(), b"new");

        let real = tmp.path().join("real.txt");
        let original = b"do-not-clobber";
        std::fs::write(&real, original).unwrap();
        let via = tmp.path().join("via");
        symlink(tmp.path(), &via).unwrap();
        let through = via.join("real.txt");
        assert!(matches!(
            overwrite(&through, b"pwned"),
            Err(OpenError::Link(_))
        ));
        assert_eq!(std::fs::read(&real).unwrap(), original);
    }

    #[cfg(unix)]
    #[test]
    fn a_plain_file_is_read_and_a_new_file_is_created_beside_it() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("note.txt");
        std::fs::write(&path, b"hello").unwrap();
        assert_eq!(read(&path).unwrap(), b"hello");
        assert_eq!(file_len(&path).unwrap(), 5);
        let created = tmp.path().join("fresh.txt");
        {
            let mut file = create_new(&created).unwrap();
            file.write_all(b"new").unwrap();
        }
        assert_eq!(std::fs::read(&created).unwrap(), b"new");
        assert!(!contains_link(&created));
        let again = create_new(&created);
        assert!(again.is_err());
        assert_eq!(
            device_id(&path),
            device_id(&created),
            "two files in one directory share a device id from the open fd"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_not_folded_out_by_dotdot() {
        let tmp = tempfile::tempdir().unwrap();
        let public = tmp.path().join("public");
        std::fs::create_dir(&public).unwrap();
        std::fs::write(public.join("safe.txt"), b"public").unwrap();
        let elsewhere = tmp.path().join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("safe.txt"), b"elsewhere").unwrap();
        symlink(&elsewhere, public.join("via")).unwrap();
        let crossed = public.join("via").join("..").join("safe.txt");
        assert!(
            contains_link(&crossed),
            "folding .. first would miss the link and read public/safe.txt"
        );
        assert!(matches!(read(&crossed), Err(OpenError::Link(_))));
        assert_eq!(std::fs::read(public.join("safe.txt")).unwrap(), b"public");

        let sub = public.join("sub");
        std::fs::create_dir(&sub).unwrap();
        let plain = public.join("sub").join("..").join("safe.txt");
        assert!(!contains_link(&plain));
        assert_eq!(read(&plain).unwrap(), b"public");
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_ancestor_is_refused() {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let locked = tmp.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        let file = locked.join("file.txt");
        std::fs::write(&file, b"x").unwrap();
        let mut perms = std::fs::metadata(&locked).unwrap().permissions();
        perms.set_mode(0o0);
        std::fs::set_permissions(&locked, perms).unwrap();
        assert!(
            !contains_link(&file),
            "permission denied on an ancestor is not a link"
        );
        assert!(
            !is_name_surrogate(&file),
            "permission denied on an ancestor is not a symlink"
        );
        assert!(
            matches!(read(&file), Err(OpenError::Io(_))),
            "an open error must stay an I/O error"
        );
        assert!(refuse_link_overwrite(&file));
        assert!(create_new(&locked.join("new.txt")).is_err());
        let mut perms = std::fs::metadata(&locked).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&locked, perms).unwrap();
    }

    #[cfg(unix)]
    fn secret_was_replaced(real: &Path) -> bool {
        std::fs::read(real.join("secret.txt")).unwrap() != b"secret"
    }

    #[cfg(windows)]
    #[test]
    fn create_new_writes_a_new_file_and_does_not_follow_a_link_or_junction() {
        use std::io::Write;
        let tmp = tempfile::tempdir().unwrap();
        let created = tmp.path().join("fresh.txt");
        {
            let mut file = create_new(&created).unwrap();
            file.write_all(b"new").unwrap();
        }
        assert_eq!(std::fs::read(&created).unwrap(), b"new");
        match create_new(&created) {
            Err(OpenError::Io(err)) => {
                assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
            }
            other => panic!("an existing name was not AlreadyExists: {other:?}"),
        }
        assert_eq!(std::fs::read(&created).unwrap(), b"new");
        overwrite(&created, b"replaced").unwrap();
        assert_eq!(std::fs::read(&created).unwrap(), b"replaced");

        let target = tmp.path().join("target");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("secret.txt"), b"secret").unwrap();
        let junction = tmp.path().join("junction");
        // Wine returns error 50 for the mount-point ioctl. A directory
        // symlink is the fallback, and the link checks run only when one
        // of those names was actually created. A normal Windows volume
        // creates the junction.
        let linked = match create_junction(&junction, &target) {
            Ok(()) => true,
            Err(err) if err.raw_os_error() == Some(50) => {
                let _ = std::fs::remove_dir(&junction);
                std::os::windows::fs::symlink_dir(&target, &junction).is_ok()
            }
            Err(err) => panic!("junction: {err}"),
        };
        if linked && is_name_surrogate(&junction) {
            match create_new(&junction.join("spawned.txt")) {
                Err(OpenError::Link(_)) => {}
                other => panic!("a junction was followed or created through: {other:?}"),
            }
            assert!(
                !target.join("spawned.txt").exists(),
                "create_new wrote through the junction"
            );
            assert_eq!(std::fs::read(target.join("secret.txt")).unwrap(), b"secret");
            let through = junction.join("secret.txt");
            assert!(
                matches!(overwrite(&through, b"pwned"), Err(OpenError::Link(_))),
                "overwrite followed a junction"
            );
            assert_eq!(std::fs::read(target.join("secret.txt")).unwrap(), b"secret");
        } else {
            crate::fs_safe::skip_link("skipped: this environment cannot create a junction");
        }

        let real = tmp.path().join("real.txt");
        std::fs::write(&real, b"real").unwrap();
        let link = tmp.path().join("real.link");
        if std::os::windows::fs::symlink_file(&real, &link).is_ok() && is_name_surrogate(&link) {
            assert!(create_new(&link).is_err(), "create_new replaced a symlink");
            assert_eq!(std::fs::read(&real).unwrap(), b"real");
            assert!(
                matches!(overwrite(&link, b"pwned"), Err(OpenError::Link(_))),
                "overwrite followed a file symlink"
            );
            assert_eq!(std::fs::read(&real).unwrap(), b"real");
            assert!(std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink());
        }
    }

    #[test]
    fn a_0600_file_keeps_its_mode_and_a_0444_file_is_refused() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let tmp = tempfile::tempdir().unwrap();
            let secret = tmp.path().join("secret.txt");
            std::fs::write(&secret, b"hidden").unwrap();
            std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600)).unwrap();
            overwrite(&secret, b"still-hidden").unwrap();
            assert_eq!(std::fs::read(&secret).unwrap(), b"still-hidden");
            let mode = std::fs::symlink_metadata(&secret)
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "the replace widened 0600");
            let frozen = tmp.path().join("frozen.txt");
            std::fs::write(&frozen, b"do-not-touch").unwrap();
            std::fs::set_permissions(&frozen, std::fs::Permissions::from_mode(0o444)).unwrap();
            let err = overwrite(&frozen, b"overwritten").unwrap_err();
            assert!(
                matches!(err, OpenError::ReadOnly(_)),
                "a read-only file was replaced: {err}"
            );
            assert_eq!(std::fs::read(&frozen).unwrap(), b"do-not-touch");
        }
    }

    #[test]
    fn a_hard_link_is_not_replaced_until_that_name_is_detached() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("notes.txt");
            std::fs::write(&path, b"original").unwrap();
            let other = tmp.path().join("other.txt");
            std::fs::hard_link(&path, &other).unwrap();
            let err = overwrite(&path, b"detached").unwrap_err();
            assert_eq!(std::fs::read(&path).unwrap(), b"original");
            assert_eq!(std::fs::read(&other).unwrap(), b"original");
            let hold = match err {
                OpenError::HardLink { hold, .. } => *hold,
                other => panic!("expected a hard-link question, got {other}"),
            };
            assert!(hold.nlink >= 2);
            overwrite_detached(&path, b"detached", &hold).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), b"detached");
            assert_eq!(
                std::fs::read(&other).unwrap(),
                b"original",
                "the other name was rewritten in place"
            );
        }
    }

    #[test]
    fn a_hard_link_that_changes_after_the_question_is_not_written() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("notes.txt");
            std::fs::write(&path, b"original").unwrap();
            let other = tmp.path().join("other.txt");
            std::fs::hard_link(&path, &other).unwrap();
            let err = overwrite(&path, b"detached").unwrap_err();
            let hold = match err {
                OpenError::HardLink { hold, .. } => *hold,
                other => panic!("expected a hard-link question, got {other}"),
            };
            std::fs::remove_file(&path).unwrap();
            std::fs::write(&path, b"swapped").unwrap();
            let err = overwrite_detached(&path, b"detached", &hold).unwrap_err();
            assert!(
                matches!(err, OpenError::Changed(_)),
                "the swapped file was replaced: {err}"
            );
            assert_eq!(std::fs::read(&path).unwrap(), b"swapped");
            assert_eq!(std::fs::read(&other).unwrap(), b"original");
        }
    }

    std::thread_local! {
        static RECHECK_PATH: std::cell::RefCell<Option<std::path::PathBuf>> =
            const { std::cell::RefCell::new(None) };
    }

    fn unlink_other_name() {
        RECHECK_PATH.with(|slot| {
            if let Some(path) = slot.borrow_mut().take() {
                std::fs::remove_file(path).unwrap();
            }
        });
    }

    fn append_one_byte() {
        RECHECK_PATH.with(|slot| {
            if let Some(path) = slot.borrow_mut().take() {
                use std::io::Write;
                let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
                file.write_all(b"!").unwrap();
            }
        });
    }

    #[test]
    fn dropping_the_other_name_before_the_rename_does_not_rewrite_the_last_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("notes.txt");
        std::fs::write(&path, b"original").unwrap();
        let other = tmp.path().join("other.txt");
        if std::fs::hard_link(&path, &other).is_err() {
            crate::fs_safe::skip_link("hard link");
            return;
        }
        let err = overwrite(&path, b"detached").unwrap_err();
        let hold = match err {
            OpenError::HardLink { hold, .. } => *hold,
            other => panic!("expected a hard-link question, got {other}"),
        };
        RECHECK_PATH.with(|slot| *slot.borrow_mut() = Some(other));
        arm_before_replace_recheck(unlink_other_name);
        let err = overwrite_detached(&path, b"detached", &hold).unwrap_err();
        assert!(
            matches!(err, OpenError::Changed(_)),
            "the last name was rewritten: {err}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"original");
    }

    #[test]
    fn a_length_change_before_the_rename_does_not_replace_the_name() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("notes.txt");
        std::fs::write(&path, b"original").unwrap();
        let other = tmp.path().join("other.txt");
        if std::fs::hard_link(&path, &other).is_err() {
            crate::fs_safe::skip_link("hard link");
            return;
        }
        let err = overwrite(&path, b"detached").unwrap_err();
        let hold = match err {
            OpenError::HardLink { hold, .. } => *hold,
            other => panic!("expected a hard-link question, got {other}"),
        };
        RECHECK_PATH.with(|slot| *slot.borrow_mut() = Some(other.clone()));
        arm_before_replace_recheck(append_one_byte);
        let err = overwrite_detached(&path, b"detached", &hold).unwrap_err();
        assert!(
            matches!(err, OpenError::Changed(_)),
            "a longer file was replaced: {err}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"original!");
        assert_eq!(std::fs::read(&other).unwrap(), b"original!");
    }

    #[test]
    fn a_directory_is_not_a_hard_link_just_because_it_has_two_names() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("folder");
        std::fs::create_dir(&dir).unwrap();
        let kind = classify_replace(&dir);
        assert!(
            !matches!(kind, Ok(ReplaceKind::HardLink(_))),
            "a directory was treated as a hard link: {kind:?}"
        );
    }

    #[test]
    fn a_pipe_path_is_one_shape_after_the_prefix_is_peeled() {
        let pipes = [
            r"\\.\pipe\name",
            r"\\?\pipe\name",
            r"\\localhost\pipe\name",
            r"\\?\UNC\localhost\pipe\name",
            r"\\?\UNC\127.0.0.1\pipe\name",
            r"\\.\UNC\localhost\pipe\name",
            r"\\127.0.0.1\pipe\name",
            r"\\.\GLOBALROOT\Device\NamedPipe\name",
            r"\\?\GLOBALROOT\Device\NamedPipe\name",
            r"//./pipe/name",
            r"\\.\PIPE\Name",
            r"\\.\mailslot\name",
            r"\\?\mailslot\name",
            r"\\localhost\mailslot\name",
            r"\\.\GLOBALROOT\Device\Mailslot\name",
        ];
        for path in pipes {
            assert!(is_pipe_path(Path::new(path)), "{path} was not a device");
        }
        for path in ["pipe", r"C:\pipe\x", r"\\other\pipe\x", "notes.txt"] {
            assert!(
                !is_pipe_path(Path::new(path)),
                "{path} was treated as a device"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn nul_is_not_a_disk_file() {
        match open_read(Path::new(r"\\.\NUL")) {
            Err(err) => assert!(
                matches!(err, OpenError::Special(_)),
                "NUL was opened as a disk file: {err}"
            ),
            Ok(_) => crate::fs_safe::skip_environment(
                "this runtime reports NUL as a disk file, so GetFileType cannot see it",
            ),
        }
    }

    /// A directory mount point. `mklink /J` is not used: Wine can report
    /// success and leave the name missing. The reparse buffer is written on
    /// the directory handle.
    #[cfg(windows)]
    fn create_junction(link: &Path, target: &Path) -> std::io::Result<()> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_WRITE, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        };
        use windows_sys::Win32::System::IO::DeviceIoControl;

        std::fs::create_dir(link)?;
        let absolute = std::fs::canonicalize(target)?;
        let text = absolute.to_string_lossy();
        let bare = text.strip_prefix(r"\\?\").unwrap_or(text.as_ref());
        let substitute: Vec<u16> = format!(r"\??\{bare}").encode_utf16().collect();
        let print: Vec<u16> = bare.encode_utf16().collect();
        let mut path_buf = substitute.clone();
        path_buf.push(0);
        let print_offset = u16::try_from(path_buf.len() * 2).unwrap();
        path_buf.extend_from_slice(&print);
        path_buf.push(0);
        let sub_len = u16::try_from(substitute.len() * 2).unwrap();
        let print_len = u16::try_from(print.len() * 2).unwrap();
        let path_bytes = u16::try_from(path_buf.len() * 2).unwrap();
        let data_len = 8u16 + path_bytes;
        let mut buf = Vec::with_capacity(8 + path_buf.len() * 2);
        buf.extend_from_slice(&0xA000_0003u32.to_le_bytes());
        buf.extend_from_slice(&data_len.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&sub_len.to_le_bytes());
        buf.extend_from_slice(&print_offset.to_le_bytes());
        buf.extend_from_slice(&print_len.to_le_bytes());
        for unit in &path_buf {
            buf.extend_from_slice(&unit.to_le_bytes());
        }

        let mut link_w: Vec<u16> = link.as_os_str().encode_wide().collect();
        link_w.push(0);
        let handle = unsafe {
            CreateFileW(
                link_w.as_ptr(),
                GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                589988,
                buf.as_ptr().cast(),
                u32::try_from(buf.len()).unwrap(),
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        unsafe { CloseHandle(handle) };
        if ok == 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    #[cfg(windows)]
    std::thread_local! {
        static OVERWRITE_SWAP: std::cell::RefCell<
            Option<(std::path::PathBuf, std::path::PathBuf, std::path::PathBuf)>,
        > = const { std::cell::RefCell::new(None) };
    }

    #[cfg(windows)]
    fn swap_overwrite_name() {
        OVERWRITE_SWAP.with(|slot| {
            let (dest, planted, parked) = slot.borrow_mut().take().expect("swap paths");
            std::fs::rename(&dest, &parked).expect("park the checked file");
            std::fs::rename(&planted, &dest).expect("plant the other file");
        });
    }

    #[cfg(windows)]
    #[test]
    fn swapping_the_name_before_windows_overwrite_atomic_keeps_the_planted_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("note.txt");
        let planted = tmp.path().join("planted.txt");
        let parked = tmp.path().join("note.parked");
        std::fs::write(&dest, b"original").unwrap();
        std::fs::write(&planted, b"PLANTED").unwrap();
        OVERWRITE_SWAP.with(|slot| {
            *slot.borrow_mut() = Some((dest.clone(), planted.clone(), parked.clone()));
        });
        crate::pinned_write::arm_before_overwrite_rename(swap_overwrite_name);
        let err = overwrite(&dest, b"NEW-BYTES").unwrap_err();
        assert!(
            matches!(err, OpenError::Changed(_)),
            "the planted file was not refused: {err}"
        );
        assert_eq!(std::fs::read(&dest).unwrap(), b"PLANTED");
        assert_eq!(std::fs::read(&parked).unwrap(), b"original");
    }

    /// The leaf is swapped after the id recheck. Success is not accepted.
    /// The error names the aside file, that file still holds `original`,
    /// and the `.partial` staging file is gone.
    #[cfg(windows)]
    #[test]
    fn swapping_after_recheck_before_windows_overwrite_atomic_keeps_the_planted_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("note.txt");
        let planted = tmp.path().join("planted.txt");
        let parked = tmp.path().join("note.parked");
        std::fs::write(&dest, b"original").unwrap();
        std::fs::write(&planted, b"PLANTED").unwrap();
        OVERWRITE_SWAP.with(|slot| {
            *slot.borrow_mut() = Some((dest.clone(), planted.clone(), parked.clone()));
        });
        crate::pinned_write::arm_after_recheck_before_rename(swap_overwrite_name);
        let err = overwrite(&dest, b"NEW-BYTES");
        assert_eq!(std::fs::read(&dest).unwrap(), b"PLANTED");
        let err = err.expect_err("a swap after the recheck was treated as success");
        let text = err.to_string();
        let aside = std::fs::read_dir(tmp.path()).unwrap().any(|entry| {
            let path = entry.unwrap().path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                return false;
            };
            name.starts_with(".aifm-aside-")
                && text.contains(name)
                && std::fs::read(&path).ok().as_deref() == Some(b"original")
        });
        assert!(
            aside,
            "the error did not name an aside file that still holds the original bytes: {text}"
        );
        let staging = std::fs::read_dir(tmp.path()).unwrap().any(|entry| {
            let name = entry.unwrap().file_name();
            let name = name.to_string_lossy();
            name.starts_with(".aifm-pin-")
                || (name.starts_with(".aifm-") && name.ends_with(".partial"))
        });
        assert!(!staging, "a staging file was left in the directory");
    }

    #[cfg(windows)]
    #[test]
    fn volume_keys_match_explorer_drives_without_resolving_the_path() {
        assert_eq!(device_of(Path::new(r"C:\a")), device_of(Path::new(r"c:\b")));
        assert_ne!(device_of(Path::new(r"C:\a")), device_of(Path::new(r"D:\a")));
        assert_eq!(
            device_of(Path::new(r"\\server\share\a")),
            device_of(Path::new(r"\\server\share\b"))
        );
        assert_ne!(
            device_of(Path::new(r"\\server\share\a")),
            device_of(Path::new(r"\\server\other\a"))
        );
    }

    #[test]
    fn unc_prefixes_and_letter_case_name_the_same_share() {
        let plain = volume_key_text(r"\\Server\Share\a");
        assert_eq!(plain.as_deref(), Some(r"\\server\share"));
        assert_eq!(volume_key_text(r"\\?\UNC\Server\Share\a"), plain);
        assert_eq!(volume_key_text(r"\\.\UNC\server\SHARE\b"), plain);
        assert_eq!(volume_key_text(r"\\?\C:\folder"), Some("C:".into()));
        assert_eq!(volume_key_text(r"c:\folder"), Some("C:".into()));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_the_middle_leaves_the_device_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::fs::write(real.join("note.txt"), b"x").unwrap();
        let link = tmp.path().join("via");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(device_id(&real.join("note.txt")).is_some());
        assert_eq!(device_id(&link.join("note.txt")), None);
    }
}
