//! Open and create files without following a symlink or a reparse point.
//!
//! `symlink_metadata` on a full path still walks through a link that replaced
//! an ancestor. This module opens one component at a time and stops when that
//! component is a link. `.` and `..` are folded in the text of the path first,
//! so the walk never opens `..`.

use std::fs::File;
use std::io;
use std::path::{Component, Path, PathBuf};

/// A path could not be opened without following a link.
#[derive(Debug)]
pub enum OpenError {
    /// Some component is a symlink or another reparse point.
    Link(PathBuf),
    Io(io::Error),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Link(path) => write!(f, "refused a link: {}", path.display()),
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

/// Fold `.` and `..` without looking at the filesystem.
pub fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// True when any existing component of `path` is a link. A missing final name
/// is not a link. An ancestor that is a link is.
pub fn contains_link(path: &Path) -> bool {
    matches!(probe(path), Probe::Link)
}

/// Refuse a write that would replace a file through a link, and say so on stderr.
pub fn refuse_link_overwrite(path: &Path) -> bool {
    if contains_link(path) {
        eprintln!(
            "ai-file-manager: refused overwrite through a link: {}",
            path.display()
        );
        true
    } else {
        false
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

    let lexical = lexical(path);
    let mut names = Vec::new();
    let mut absolute = false;
    for component in lexical.components() {
        match component {
            Component::RootDir => absolute = true,
            Component::Normal(name) => names.push(name.to_os_string()),
            Component::Prefix(_) | Component::CurDir | Component::ParentDir => {}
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
            WalkEnd::Stat => {
                let Some(info) = info else {
                    return Ok(Walked {
                        probe: Probe::Missing,
                        file: None,
                        device: None,
                    });
                };
                if is_link_mode(info.st_mode) {
                    return Err(OpenError::Link(lexical));
                }
                let len = info.st_size as u64;
                let probe = if is_dir_mode(info.st_mode) {
                    Probe::Dir { len }
                } else {
                    Probe::File { len }
                };
                return Ok(Walked {
                    probe,
                    file: None,
                    device: Some(dev_id(info.st_dev)),
                });
            }
            WalkEnd::Read => {
                let Some(info) = info else {
                    return Err(OpenError::Io(io::Error::new(
                        io::ErrorKind::NotFound,
                        "not found",
                    )));
                };
                if is_link_mode(info.st_mode) {
                    return Err(OpenError::Link(lexical));
                }
                let file = openat(
                    dir.as_raw_fd(),
                    &c_name,
                    libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    0,
                )?;
                return Ok(Walked {
                    probe: Probe::File {
                        len: info.st_size as u64,
                    },
                    file: Some(file),
                    device: Some(dev_id(info.st_dev)),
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
    // `dev_t` is `u64` on this host and a narrower integer on others.
    #[allow(clippy::unnecessary_cast)]
    {
        dev as u64
    }
}

#[cfg(unix)]
fn fstat_dev(fd: libc::c_int) -> Option<u64> {
    let mut info = unsafe { std::mem::zeroed() };
    // SAFETY: `fd` is an open directory. The stat buffer is writable.
    let rc = unsafe { libc::fstat(fd, &mut info) };
    (rc == 0).then_some(dev_id(info.st_dev))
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

#[cfg(windows)]
fn describe(path: &Path) -> Result<Probe, OpenError> {
    windows_probe(path)
}

#[cfg(windows)]
fn open_kind(path: &Path, kind: OpenKind) -> Result<File, OpenError> {
    match kind {
        OpenKind::Read => windows_open(path, false),
        OpenKind::Create => windows_open(path, true),
    }
}

#[cfg(windows)]
fn device_of(path: &Path) -> Option<u64> {
    windows_volume_key(path)
}

#[cfg(windows)]
fn windows_volume_key(path: &Path) -> Option<u64> {
    let text = path.to_string_lossy();
    let text = text
        .strip_prefix(r"\\?\")
        .unwrap_or(text.as_ref())
        .to_string();
    if let Some(rest) = text.strip_prefix(r"\\") {
        let mut parts = rest.split('\\').filter(|part| !part.is_empty());
        let server = parts.next()?;
        let share = parts.next()?;
        return Some(hash_key(&format!(r"\\{server}\{share}")));
    }
    let bytes = text.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' {
        return Some(hash_key(&text[..2].to_ascii_uppercase()));
    }
    None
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
    let lexical = lexical(path);
    if windows_has_link(&lexical)? {
        return Err(OpenError::Link(lexical));
    }
    match windows_open_handle(&lexical, OpenMode::Existing) {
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

#[cfg(windows)]
fn windows_open(path: &Path, create: bool) -> Result<File, OpenError> {
    let lexical = lexical(path);
    if windows_has_link(&lexical)? {
        return Err(OpenError::Link(lexical));
    }
    if create {
        if let Some(parent) = lexical.parent() {
            if parent.as_os_str().is_empty() {
                return Err(OpenError::Io(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the file has no parent",
                )));
            }
            if windows_has_link(parent)? {
                return Err(OpenError::Link(lexical));
            }
        }
        windows_open_handle(&lexical, OpenMode::Create)
    } else {
        windows_open_handle(&lexical, OpenMode::Existing)
    }
}

/// Every existing component, opened on its own so an ancestor link is visible.
/// `CreateFileW` with `FILE_FLAG_OPEN_REPARSE_POINT` still follows earlier
/// components, so each ancestor is opened before the child.
#[cfg(windows)]
fn windows_has_link(path: &Path) -> Result<bool, OpenError> {
    let mut acc = PathBuf::new();
    let parts: Vec<_> = path.components().collect();
    for (index, component) in parts.iter().enumerate() {
        acc.push(component);
        if matches!(
            component,
            Component::Prefix(_) | Component::RootDir | Component::CurDir
        ) {
            continue;
        }
        let last = index + 1 == parts.len();
        match windows_open_handle(&acc, OpenMode::Existing) {
            Err(OpenError::Link(_)) => return Ok(true),
            Err(OpenError::Io(err)) if err.kind() == io::ErrorKind::NotFound && last => {
                return Ok(false);
            }
            Err(err) => return Err(err),
            Ok(file) => {
                if is_reparse(&file)? {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

#[cfg(windows)]
enum OpenMode {
    Existing,
    Create,
}

#[cfg(windows)]
fn windows_open_handle(path: &Path, mode: OpenMode) -> Result<File, OpenError> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };

    let create = match mode {
        OpenMode::Existing => OPEN_EXISTING,
        OpenMode::Create => 1, // CREATE_NEW
    };
    let access = match mode {
        OpenMode::Existing => GENERIC_READ,
        OpenMode::Create => GENERIC_WRITE,
    };
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    // SAFETY: `wide` is NUL-terminated and outlives the call. The reparse flag
    // returns a link handle instead of its target. The handle is owned below.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            create,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return Err(OpenError::Io(io::Error::last_os_error()));
    }
    let mut info = unsafe { std::mem::zeroed::<BY_HANDLE_FILE_INFORMATION>() };
    // SAFETY: `handle` is open and `info` is writable.
    let ok = unsafe { GetFileInformationByHandle(handle, &mut info) };
    if ok == 0 {
        unsafe {
            CloseHandle(handle);
        }
        return Err(OpenError::Io(io::Error::last_os_error()));
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        unsafe {
            CloseHandle(handle);
        }
        return Err(OpenError::Link(path.to_path_buf()));
    }
    Ok(unsafe { File::from_raw_handle(handle as _) })
}

#[cfg(windows)]
fn is_reparse(file: &File) -> Result<bool, OpenError> {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    let meta = file.metadata()?;
    Ok(meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::io::Write;

    #[cfg(unix)]
    use std::os::unix::fs::symlink;

    #[test]
    fn lexical_folds_dot_and_dotdot_without_touching_the_disk() {
        let path = lexical(Path::new("/tmp/a/../b/./c"));
        assert_eq!(path, PathBuf::from("/tmp/b/c"));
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
    }

    #[cfg(unix)]
    fn secret_was_replaced(real: &Path) -> bool {
        std::fs::read(real.join("secret.txt")).unwrap() != b"secret"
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
}
