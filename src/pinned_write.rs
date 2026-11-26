//! A scan overwrite that already passed the pin check writes through the pin
//! directory handle opened at that check.
//!
//! The copy does not look the destination path up from the root again.
//! On Unix each component is `openat`/`fstatat`/`renameat` with `O_NOFOLLOW`.
//! On Windows the pin handle is listed and reopened by file id
//! (`FileIdBothDirectoryInfo`, `OpenFileById`). A directory the id call cannot
//! list is read with `FindFirstFileW` only after `OPEN_REPARSE_POINT` shows
//! that path is still the same handle and is not a reparse point. Nothing
//! here calls `canonicalize`, `read_link`, or `GetFinalPathNameByHandle`.

use crate::fs_engine::CopyReport;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// One component of the destination after the pinned folder.
#[derive(Clone, Debug)]
pub(crate) enum RelStep {
    Dot,
    Up,
    Name(OsString),
}

pub(crate) struct PinnedWrite {
    root: File,
    /// The pin path. Windows lists this path only after the open handle still
    /// names it. Unix walks from `root` and does not read the path again.
    folder: PathBuf,
    dest: PathBuf,
    steps: Vec<RelStep>,
}

pub(crate) enum Fail {
    /// A symlink, junction, or other reparse point. It was not followed.
    Link,
    /// The held directory could not be used. The caller refuses the write.
    Unreadable,
    Copy(CopyReport),
}

impl PinnedWrite {
    /// Opens `folder` itself. Children are opened later, in [`Self::commit`],
    /// so a link planted after this open is still visible.
    pub(crate) fn open(folder: &Path, dest: &Path, steps: Vec<RelStep>) -> Result<Self, Fail> {
        if !matches!(steps.last(), Some(RelStep::Name(_))) {
            return Err(Fail::Unreadable);
        }
        let root = open_directory(folder)?;
        Ok(Self {
            root,
            folder: folder.to_path_buf(),
            dest: dest.to_path_buf(),
            steps,
        })
    }

    /// The open pin and the folded steps. Auto-resolve keeps this handle for
    /// every later write under the pin, including the undo record.
    pub(crate) fn into_session(self) -> (PinSession, Vec<RelStep>) {
        (
            PinSession {
                root: self.root,
                folder: self.folder,
            },
            self.steps,
        )
    }

    /// Copies or moves `source` onto the destination. A link on any component
    /// under the pin refuses the write.
    pub(crate) fn commit(self, source: &Path, is_move: bool) -> Result<(), Fail> {
        take_planted_link();
        #[cfg(unix)]
        {
            unix_commit(self, source, is_move)
        }
        #[cfg(windows)]
        {
            windows_commit(self, source, is_move)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (self, source, is_move);
            Err(Fail::Unreadable)
        }
    }
}

fn copy_err(source: &Path, dest: &Path, err: impl std::fmt::Display) -> Fail {
    Fail::Copy(CopyReport::from(format!(
        "Failed to copy {} to {}: {err}",
        source.display(),
        dest.display()
    )))
}

fn take_planted_link() {
    #[cfg(test)]
    if let Some(hook) = PLANT.with(|slot| slot.take()) {
        hook();
    }
}

/// Runs the one-shot gap hook. Auto-resolve calls this after the pin is open
/// and before it walks a destination name.
pub(crate) fn take_pinned_gap() {
    take_planted_link();
}

#[cfg(test)]
thread_local! {
    static PLANT: std::cell::Cell<Option<fn()>> = const { std::cell::Cell::new(None) };
}

/// Runs once on the next pinned copy or move, after the recheck and before
/// the no-follow walk. Tests plant a link there.
#[cfg(test)]
pub(crate) fn arm_pinned_write_gap(hook: fn()) {
    PLANT.with(|slot| slot.set(Some(hook)));
}

fn note_parent_open() {
    #[cfg(test)]
    if let Some(hook) = PARENT.with(|slot| slot.take()) {
        hook();
    }
}

#[cfg(test)]
thread_local! {
    static PARENT: std::cell::Cell<Option<fn()>> = const { std::cell::Cell::new(None) };
}

/// Runs once, immediately before a walk would open `..`. The walk refuses
/// that step and does not open it. Tests move the directory there.
#[cfg(test)]
pub(crate) fn arm_before_parent_open(hook: fn()) {
    PARENT.with(|slot| slot.set(Some(hook)));
}

#[cfg(unix)]
fn open_directory(path: &Path) -> Result<File, Fail> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::io::FromRawFd;
    let bytes = path.as_os_str().as_bytes();
    let name = std::ffi::CString::new(bytes).map_err(|_| Fail::Unreadable)?;
    // SAFETY: `name` is a NUL-terminated path. `O_NOFOLLOW` refuses a symlink
    // at the final component. `O_DIRECTORY` refuses a file. The fd is owned
    // by the `File` below.
    let fd = unsafe {
        libc::open(
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(classify_open(io::Error::last_os_error()));
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

#[cfg(unix)]
fn classify_open(err: io::Error) -> Fail {
    if err.raw_os_error() == Some(libc::ELOOP) {
        Fail::Link
    } else {
        Fail::Unreadable
    }
}

#[cfg(unix)]
struct Dir(File);

#[cfg(unix)]
impl Dir {
    fn fd(&self) -> libc::c_int {
        use std::os::unix::io::AsRawFd;
        self.0.as_raw_fd()
    }

    fn open_at(&self, name: &std::ffi::CStr, flags: libc::c_int) -> io::Result<File> {
        use std::os::unix::io::FromRawFd;
        // SAFETY: `self.fd` is the open parent and `name` is one component.
        // The mode is used only with `O_CREAT`. The new fd is owned below.
        let fd = unsafe { libc::openat(self.fd(), name.as_ptr(), flags, 0o666) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    fn stat(&self, name: &std::ffi::CStr) -> io::Result<libc::stat> {
        let mut info = unsafe { std::mem::zeroed() };
        // SAFETY: `name` is one component of this directory. `AT_SYMLINK_NOFOLLOW`
        // stats the name, not a link target.
        let rc = unsafe {
            libc::fstatat(
                self.fd(),
                name.as_ptr(),
                &mut info,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info)
    }
}

#[cfg(unix)]
fn component(name: &std::ffi::OsStr) -> Result<std::ffi::CString, Fail> {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(name.as_bytes()).map_err(|_| Fail::Unreadable)
}

#[cfg(unix)]
fn file_kind(mode: libc::mode_t) -> Kind {
    match mode & libc::S_IFMT {
        libc::S_IFLNK => Kind::Link,
        libc::S_IFDIR => Kind::Dir,
        _ => Kind::File,
    }
}

#[cfg(unix)]
enum Kind {
    Missing,
    Link,
    Dir,
    File,
}

#[cfg(unix)]
fn kind_at(dir: &Dir, name: &std::ffi::CStr) -> Result<Kind, Fail> {
    match dir.stat(name) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Kind::Missing),
        Err(err) if err.raw_os_error() == Some(libc::ELOOP) => Ok(Kind::Link),
        Err(_) => Err(Fail::Unreadable),
        Ok(info) => Ok(file_kind(info.st_mode)),
    }
}

#[cfg(unix)]
fn unix_commit(held: PinnedWrite, source: &Path, is_move: bool) -> Result<(), Fail> {
    let mut steps = held.steps;
    let RelStep::Name(final_name) = steps.pop().ok_or(Fail::Unreadable)? else {
        return Err(Fail::Unreadable);
    };
    let mut dir = Dir(held.root);
    for step in steps {
        dir = match step {
            RelStep::Dot => dir,
            // `..` is folded before the walk. A leftover parent step is
            // refused here and is never opened: `openat("..")` would follow
            // the directory's real parent after a rename.
            RelStep::Up => {
                note_parent_open();
                return Err(Fail::Unreadable);
            }
            RelStep::Name(name) => {
                let child = component(&name)?;
                match kind_at(&dir, &child)? {
                    Kind::Link => return Err(Fail::Link),
                    Kind::Dir => dir
                        .open_at(
                            &child,
                            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                        )
                        .map(Dir)
                        .map_err(classify_open)?,
                    Kind::Missing | Kind::File => return Err(Fail::Unreadable),
                }
            }
        };
    }
    let name = component(&final_name)?;
    let kind = kind_at(&dir, &name)?;
    if matches!(kind, Kind::Link) {
        return Err(Fail::Link);
    }
    if matches!(kind, Kind::Dir) {
        return Err(Fail::Unreadable);
    }
    if is_move {
        move_into(&dir, &name, source, &held.dest, matches!(kind, Kind::File))
    } else {
        copy_into(&dir, &name, source, &held.dest, matches!(kind, Kind::File))
    }
}

#[cfg(unix)]
fn move_into(
    dir: &Dir,
    name: &std::ffi::CStr,
    source: &Path,
    dest: &Path,
    exists: bool,
) -> Result<(), Fail> {
    use std::os::unix::ffi::OsStrExt;
    let source_name =
        std::ffi::CString::new(source.as_os_str().as_bytes()).map_err(|_| Fail::Unreadable)?;
    // SAFETY: both names are NUL-terminated. The destination is one component
    // of `dir`, so earlier components are not looked up again. `renameat`
    // replaces a final symlink; the caller already refused that name.
    let rc = unsafe {
        libc::renameat(
            libc::AT_FDCWD,
            source_name.as_ptr(),
            dir.fd(),
            name.as_ptr(),
        )
    };
    if rc == 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::ELOOP) {
        return Err(Fail::Link);
    }
    if err.raw_os_error() == Some(libc::EXDEV) {
        copy_into(dir, name, source, dest, exists)?;
        fs::remove_file(source).map_err(|err| copy_err(source, dest, err))?;
        return Ok(());
    }
    Err(copy_err(source, dest, err))
}

#[cfg(unix)]
fn copy_into(
    dir: &Dir,
    name: &std::ffi::CStr,
    source: &Path,
    dest: &Path,
    exists: bool,
) -> Result<(), Fail> {
    // Open the source before truncating. A hard link of that file shares the
    // inode, and an id that cannot be read is not proof they differ.
    let mut input = File::open(source).map_err(|err| copy_err(source, dest, err))?;
    let buffered = if exists && same_or_unknown(&input, dir, name) {
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut input, &mut bytes)
            .map_err(|err| copy_err(source, dest, err))?;
        Some(bytes)
    } else {
        None
    };
    let flags = if exists {
        libc::O_WRONLY | libc::O_TRUNC | libc::O_NOFOLLOW | libc::O_CLOEXEC
    } else {
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC
    };
    let mut out = dir.open_at(name, flags).map_err(|err| {
        if err.raw_os_error() == Some(libc::ELOOP) {
            Fail::Link
        } else {
            copy_err(source, dest, err)
        }
    })?;
    if let Some(bytes) = buffered {
        out.write_all(&bytes)
            .map_err(|err| copy_err(source, dest, err))?;
    } else {
        io::copy(&mut input, &mut out).map_err(|err| copy_err(source, dest, err))?;
    }
    if let Ok(meta) = fs::metadata(source) {
        let _ = out.set_permissions(meta.permissions());
        if let Ok(modified) = meta.modified() {
            let _ = out.set_modified(modified);
        }
    }
    Ok(())
}

/// True when the open source and `name` are one file, or when either id
/// cannot be read. The caller keeps the bytes before `O_TRUNC` in both cases.
#[cfg(unix)]
fn same_or_unknown(input: &File, dir: &Dir, name: &std::ffi::CStr) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(src) = input.metadata() else {
        return true;
    };
    let Ok(info) = dir.stat(name) else {
        return true;
    };
    src.dev() as libc::dev_t == info.st_dev && src.ino() as libc::ino_t == info.st_ino
}

#[cfg(windows)]
fn open_directory(path: &Path) -> Result<File, Fail> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_DELETE_CHILD, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
    };
    let file = fs::OpenOptions::new()
        .access_mode(
            FILE_LIST_DIRECTORY
                | FILE_READ_ATTRIBUTES
                | FILE_ADD_FILE
                | FILE_ADD_SUBDIRECTORY
                | FILE_TRAVERSE
                | FILE_DELETE_CHILD,
        )
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| Fail::Unreadable)?;
    if is_reparse(&file) {
        return Err(Fail::Link);
    }
    Ok(file)
}

#[cfg(windows)]
fn is_reparse(file: &File) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, FILE_ATTRIBUTE_REPARSE_POINT,
    };
    let mut info = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is zeroed and the handle is open. The call only writes
    // `info`.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    ok != 0 && (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(windows)]
fn file_index(file: &File) -> io::Result<u64> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandle;
    let mut info = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64)
}

#[cfg(windows)]
enum Listed {
    Missing,
    Link,
    File { id: Option<u64> },
    Dir { id: Option<u64> },
}

#[cfg(windows)]
fn windows_commit(held: PinnedWrite, source: &Path, is_move: bool) -> Result<(), Fail> {
    let mut steps = held.steps;
    let RelStep::Name(final_name) = steps.pop().ok_or(Fail::Unreadable)? else {
        return Err(Fail::Unreadable);
    };
    let mut dir = held.root;
    let mut dir_path = held.folder;
    for step in steps {
        match step {
            RelStep::Dot => {}
            RelStep::Up => {
                note_parent_open();
                return Err(Fail::Unreadable);
            }
            RelStep::Name(name) => match lookup(&dir, &dir_path, &name)? {
                Listed::Link => return Err(Fail::Link),
                Listed::Dir { id } => {
                    let next = dir_path.join(&name);
                    dir = reopen_listed(&dir, &dir_path, &name, id, true)?;
                    dir_path = next;
                }
                Listed::Missing | Listed::File { .. } => return Err(Fail::Unreadable),
            },
        }
    }
    match lookup(&dir, &dir_path, &final_name)? {
        Listed::Link => Err(Fail::Link),
        Listed::Dir { .. } => Err(Fail::Unreadable),
        Listed::Missing => {
            if is_move {
                rename_into(&dir, &final_name, source, &held.dest, false)
            } else {
                copy_created(&dir, &final_name, source, &held.dest)
            }
        }
        Listed::File { id } => {
            if is_move {
                rename_into(&dir, &final_name, source, &held.dest, true)
            } else {
                copy_over(&dir, &dir_path, &final_name, id, source, &held.dest)
            }
        }
    }
}

#[cfg(windows)]
fn lookup(dir: &File, dir_path: &Path, name: &std::ffi::OsStr) -> Result<Listed, Fail> {
    match list_handle(dir, name) {
        Ok(found) => Ok(found),
        Err(ListErr::Again) => list_find(dir, dir_path, name),
    }
}

#[cfg(windows)]
enum ListErr {
    /// The handle query is not usable. The caller lists the same directory
    /// by name only after the no-follow open still matches this handle.
    Again,
}

#[cfg(windows)]
fn list_handle(dir: &File, name: &std::ffi::OsStr) -> Result<Listed, ListErr> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::ERROR_MORE_DATA;
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdBothDirectoryInfo, GetFileInformationByHandleEx,
    };
    let mut cap = 64 * 1024usize;
    for _ in 0..8 {
        let mut buf = vec![0u8; cap];
        // SAFETY: `buf` is writable for `cap` bytes. On success it holds
        // `FILE_ID_BOTH_DIR_INFO` records. On failure it is discarded.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                dir.as_raw_handle(),
                FileIdBothDirectoryInfo,
                buf.as_mut_ptr().cast(),
                cap as u32,
            )
        };
        if ok == 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(ERROR_MORE_DATA as i32) {
                cap = cap.saturating_mul(2);
                continue;
            }
            return Err(ListErr::Again);
        }
        return Ok(find_id_both(&buf, name));
    }
    Err(ListErr::Again)
}

#[cfg(windows)]
fn find_id_both(buf: &[u8], name: &std::ffi::OsStr) -> Listed {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ID_BOTH_DIR_INFO,
    };
    let mut offset = 0usize;
    while offset + std::mem::size_of::<FILE_ID_BOTH_DIR_INFO>() <= buf.len() {
        // SAFETY: `offset` starts at 0 and then follows `NextEntryOffset`
        // while the header still fits in the buffer the call filled.
        let entry = unsafe { &*buf.as_ptr().add(offset).cast::<FILE_ID_BOTH_DIR_INFO>() };
        let chars = (entry.FileNameLength as usize) / 2;
        // SAFETY: `FileName` is that many UTF-16 units inside the same buffer.
        let written = unsafe { std::slice::from_raw_parts(entry.FileName.as_ptr(), chars) };
        if names_eq(written, name) {
            if (entry.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                return Listed::Link;
            }
            let id = if entry.FileId == 0 {
                None
            } else {
                Some(entry.FileId as u64)
            };
            return if (entry.FileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0 {
                Listed::Dir { id }
            } else {
                Listed::File { id }
            };
        }
        let next = entry.NextEntryOffset as usize;
        if next == 0 {
            break;
        }
        offset = offset.saturating_add(next);
    }
    Listed::Missing
}

#[cfg(windows)]
fn names_eq(written: &[u16], name: &std::ffi::OsStr) -> bool {
    use std::os::windows::ffi::OsStrExt;
    let want: Vec<u16> = name.encode_wide().collect();
    if written.len() != want.len() {
        return false;
    }
    written
        .iter()
        .zip(want)
        .all(|(left, right)| fold(*left) == fold(right))
}

#[cfg(windows)]
fn fold(unit: u16) -> u16 {
    if (b'A' as u16..=b'Z' as u16).contains(&unit) {
        unit + 32
    } else {
        unit
    }
}

#[cfg(windows)]
fn list_find(dir: &File, dir_path: &Path, name: &std::ffi::OsStr) -> Result<Listed, Fail> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FindClose, FindFirstFileW, FindNextFileW, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT, WIN32_FIND_DATAW,
    };
    let opened = open_directory(dir_path)?;
    if is_reparse(&opened) {
        return Err(Fail::Link);
    }
    match (file_index(dir), file_index(&opened)) {
        (Ok(held), Ok(now)) if held == now => {}
        _ => return Err(Fail::Unreadable),
    }
    let mut pattern: Vec<u16> = dir_path.as_os_str().encode_wide().collect();
    if !matches!(pattern.last().copied(), Some(0x5c) | Some(0x2f)) {
        pattern.push(b'\\' as u16);
    }
    pattern.push(b'*' as u16);
    pattern.push(0);
    let mut data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    // SAFETY: `pattern` is NUL-terminated UTF-16. `data` is zeroed and
    // written by the call. `FindClose` runs on every handle this returns.
    let found = unsafe { FindFirstFileW(pattern.as_ptr(), &mut data) };
    if found == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
        return Err(Fail::Unreadable);
    }
    let mut matched = Listed::Missing;
    loop {
        let end = data
            .cFileName
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(data.cFileName.len());
        if names_eq(&data.cFileName[..end], name) {
            if (data.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                matched = Listed::Link;
            } else if (data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0 {
                matched = Listed::Dir { id: None };
            } else {
                matched = Listed::File { id: None };
            }
            break;
        }
        // SAFETY: `found` is the search handle from `FindFirstFileW`.
        let more = unsafe { FindNextFileW(found, &mut data) };
        if more == 0 {
            break;
        }
    }
    unsafe { FindClose(found) };
    Ok(matched)
}

#[cfg(windows)]
fn reopen_listed(
    parent: &File,
    parent_path: &Path,
    name: &std::ffi::OsStr,
    id: Option<u64>,
    directory: bool,
) -> Result<File, Fail> {
    if let Some(id) = id {
        if let Ok(file) = open_id(parent, id, directory) {
            if is_reparse(&file) {
                return Err(Fail::Link);
            }
            return Ok(file);
        }
    }
    let path = if name == ".." {
        parent_path.parent().unwrap_or(parent_path).to_path_buf()
    } else if name == "." {
        parent_path.to_path_buf()
    } else {
        parent_path.join(name)
    };
    let file = if directory {
        open_directory(&path)?
    } else {
        open_file_nofollow(&path, true)?
    };
    if is_reparse(&file) {
        return Err(Fail::Link);
    }
    if let Some(id) = id {
        if file_index(&file).ok() != Some(id) {
            return Err(Fail::Link);
        }
    }
    Ok(file)
}

#[cfg(windows)]
fn open_id(hint: &File, id: u64, directory: bool) -> io::Result<File> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_DELETE_CHILD, FILE_GENERIC_READ,
        FILE_GENERIC_WRITE, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_TRAVERSE,
    };
    // A directory handle is also a rename parent, so it needs the same
    // add and delete rights as the pin root. List-only handles make
    // `FileRenameInfo` fail with an invalid parameter.
    let access = if directory {
        FILE_LIST_DIRECTORY
            | FILE_READ_ATTRIBUTES
            | FILE_ADD_FILE
            | FILE_ADD_SUBDIRECTORY
            | FILE_TRAVERSE
            | FILE_DELETE_CHILD
    } else {
        FILE_GENERIC_READ | FILE_GENERIC_WRITE
    };
    open_id_access(hint, id, access)
}

#[cfg(windows)]
fn open_id_access(hint: &File, id: u64, access: u32) -> io::Result<File> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdType, OpenFileById, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_ID_DESCRIPTOR, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let mut desc: FILE_ID_DESCRIPTOR = unsafe { std::mem::zeroed() };
    desc.dwSize = std::mem::size_of::<FILE_ID_DESCRIPTOR>() as u32;
    desc.Type = FileIdType;
    desc.Anonymous.FileId = id as i64;
    // SAFETY: `desc` is initialized and `hint` is an open file on the volume.
    // A valid handle is owned by the `File` below.
    let handle = unsafe {
        OpenFileById(
            hint.as_raw_handle(),
            &desc,
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
        )
    };
    if handle == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_handle(handle) })
}

#[cfg(windows)]
fn open_file_nofollow(path: &Path, write: bool) -> Result<File, Fail> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let mut options = fs::OpenOptions::new();
    options
        .read(true)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
    if write {
        // Truncating here would empty a hard link of `source` before
        // `write_source` can read it. That function truncates only after
        // the two handles are known to be different files.
        options.write(true);
    }
    options.open(path).map_err(|err| copy_err(path, path, err))
}

#[cfg(windows)]
fn copy_over(
    parent: &File,
    parent_path: &Path,
    name: &std::ffi::OsStr,
    id: Option<u64>,
    source: &Path,
    dest: &Path,
) -> Result<(), Fail> {
    let mut out = if let Some(id) = id {
        open_id(parent, id, false).map_err(|err| copy_err(source, dest, err))?
    } else {
        reopen_listed(parent, parent_path, name, None, false)?
    };
    if is_reparse(&out) {
        return Err(Fail::Link);
    }
    write_source(source, dest, &mut out)
}

#[cfg(windows)]
fn copy_created(
    parent: &File,
    name: &std::ffi::OsStr,
    source: &Path,
    dest: &Path,
) -> Result<(), Fail> {
    let tmp = temp_beside(source).map_err(|err| copy_err(source, dest, err))?;
    let file = fs::File::create(&tmp).map_err(|err| copy_err(source, dest, err))?;
    if let Err(err) = (|| -> Result<(), Fail> {
        let mut out = file;
        write_source(source, dest, &mut out)?;
        drop(out);
        rename_handle(&tmp, parent, name, dest, false)
    })() {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

#[cfg(windows)]
fn rename_into(
    parent: &File,
    name: &std::ffi::OsStr,
    source: &Path,
    dest: &Path,
    replace: bool,
) -> Result<(), Fail> {
    rename_handle(source, parent, name, dest, replace)
}

#[cfg(windows)]
fn rename_handle(
    source: &Path,
    parent: &File,
    name: &std::ffi::OsStr,
    dest: &Path,
    replace: bool,
) -> Result<(), Fail> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let file = fs::OpenOptions::new()
        .access_mode(DELETE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(source)
        .map_err(|err| copy_err(source, dest, err))?;
    if is_reparse(&file) {
        return Err(Fail::Link);
    }
    rename_opened(&file, parent, name, dest, replace)
}

/// `file` is already open. Its new name is one component of `parent`.
#[cfg(windows)]
fn rename_opened(
    file: &File,
    parent: &File,
    name: &std::ffi::OsStr,
    dest: &Path,
    replace: bool,
) -> Result<(), Fail> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileRenameInfo, SetFileInformationByHandle, FILE_RENAME_INFO,
    };
    let wide: Vec<u16> = name.encode_wide().collect();
    let bytes = std::mem::size_of::<FILE_RENAME_INFO>() + wide.len().saturating_mul(2);
    let mut buf = vec![0u8; bytes];
    // SAFETY: `buf` is large enough for the header plus the UTF-16 name.
    // `FileName` is the flexible array at the end of that header.
    unsafe {
        let info = buf.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        (*info).Anonymous.ReplaceIfExists = u8::from(replace);
        (*info).RootDirectory = parent.as_raw_handle();
        (*info).FileNameLength = (wide.len() * 2) as u32;
        std::ptr::copy_nonoverlapping(wide.as_ptr(), (*info).FileName.as_mut_ptr(), wide.len());
        let ok = SetFileInformationByHandle(
            file.as_raw_handle(),
            FileRenameInfo,
            buf.as_ptr().cast(),
            buf.len() as u32,
        );
        if ok == 0 {
            return Err(copy_err(dest, dest, io::Error::last_os_error()));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn temp_beside(source: &Path) -> io::Result<PathBuf> {
    let parent = source.parent().unwrap_or_else(|| Path::new("."));
    for n in 0..1000u32 {
        let path = parent.join(format!(".aifm-pin-{}-{n}", std::process::id()));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => {
                drop(file);
                return Ok(path);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::other("no temporary name"))
}

#[cfg(windows)]
fn write_source(source: &Path, dest: &Path, out: &mut File) -> Result<(), Fail> {
    let mut input = File::open(source).map_err(|err| copy_err(source, dest, err))?;
    // Same volume serial and file index, or an id that did not come back.
    // Truncating first would copy the emptied bytes back.
    let buffered = if same_or_unknown_id(&input, out) {
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut input, &mut bytes)
            .map_err(|err| copy_err(source, dest, err))?;
        Some(bytes)
    } else {
        None
    };
    out.set_len(0).map_err(|err| copy_err(source, dest, err))?;
    if let Some(bytes) = buffered {
        out.write_all(&bytes)
            .map_err(|err| copy_err(source, dest, err))?;
    } else {
        io::copy(&mut input, out).map_err(|err| copy_err(source, dest, err))?;
    }
    if let Ok(meta) = fs::metadata(source) {
        let _ = out.set_permissions(meta.permissions());
        if let Ok(modified) = meta.modified() {
            let _ = out.set_modified(modified);
        }
    }
    Ok(())
}

/// True when both handles name one file, or when either id cannot be read.
/// The id is the volume serial plus the 64-bit file index. A zero index is
/// not an id. The caller reads the bytes before `set_len(0)` in both cases.
#[cfg(windows)]
fn same_or_unknown_id(input: &File, out: &File) -> bool {
    match (windows_file_id(input), windows_file_id(out)) {
        (Some(src), Some(dst)) => src == dst,
        _ => true,
    }
}

#[cfg(windows)]
fn windows_file_id(file: &File) -> Option<(u32, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandle;
    let mut info = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    if ok == 0 {
        return None;
    }
    let index = ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64;
    if index == 0 {
        return None;
    }
    Some((info.dwVolumeSerialNumber, index))
}

/// What one name under the pin is, without following a link.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Node {
    Missing,
    File,
    Dir,
    Link,
}

/// The pin directory opened at recheck. Later writes use this handle.
pub(crate) struct PinSession {
    root: File,
    folder: PathBuf,
}

impl PinSession {
    pub(crate) fn open(folder: &Path) -> Result<Self, Fail> {
        Ok(Self {
            root: open_directory(folder)?,
            folder: folder.to_path_buf(),
        })
    }

    pub(crate) fn folder(&self) -> &Path {
        &self.folder
    }

    pub(crate) fn classify(&self, steps: &[RelStep]) -> Result<Node, Fail> {
        #[cfg(unix)]
        {
            self.classify_unix(steps)
        }
        #[cfg(windows)]
        {
            self.classify_windows(steps)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = steps;
            Err(Fail::Unreadable)
        }
    }

    pub(crate) fn make_dir(&self, steps: &[RelStep]) -> Result<(), Fail> {
        #[cfg(unix)]
        {
            self.make_dir_unix(steps)
        }
        #[cfg(windows)]
        {
            self.make_dir_windows(steps)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = steps;
            Err(Fail::Unreadable)
        }
    }

    /// Copy or move one file onto `steps`. A directory or a link at that name
    /// is refused. The source path is the file being read, not a pin lookup.
    pub(crate) fn place_file(
        &self,
        source: &Path,
        steps: &[RelStep],
        is_move: bool,
    ) -> Result<(), Fail> {
        #[cfg(unix)]
        {
            self.place_file_unix(source, steps, is_move)
        }
        #[cfg(windows)]
        {
            self.place_file_windows(source, steps, is_move)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (source, steps, is_move);
            Err(Fail::Unreadable)
        }
    }

    /// Rename one pin name onto another pin name. Neither side is looked up
    /// from the root path.
    pub(crate) fn move_name(&self, from: &[RelStep], to: &[RelStep]) -> Result<(), Fail> {
        #[cfg(unix)]
        {
            self.move_name_unix(from, to)
        }
        #[cfg(windows)]
        {
            self.move_name_windows(from, to)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (from, to);
            Err(Fail::Unreadable)
        }
    }

    /// Move `source` (a path, possibly outside the pin) onto a pin name.
    /// `Ok(false)` means the rename crossed devices and nothing was moved.
    pub(crate) fn rename_in(&self, source: &Path, steps: &[RelStep]) -> Result<bool, Fail> {
        #[cfg(unix)]
        {
            self.rename_in_unix(source, steps)
        }
        #[cfg(windows)]
        {
            self.rename_in_windows(source, steps)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (source, steps);
            Err(Fail::Unreadable)
        }
    }

    pub(crate) fn remove_file(&self, steps: &[RelStep]) -> Result<(), Fail> {
        #[cfg(unix)]
        {
            self.remove_unix(steps, false)
        }
        #[cfg(windows)]
        {
            self.remove_windows(steps, false)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = steps;
            Err(Fail::Unreadable)
        }
    }

    pub(crate) fn remove_empty_dir(&self, steps: &[RelStep]) -> Result<(), Fail> {
        #[cfg(unix)]
        {
            self.remove_unix(steps, true)
        }
        #[cfg(windows)]
        {
            self.remove_windows(steps, true)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = steps;
            Err(Fail::Unreadable)
        }
    }

    /// Move a pin name out to `dest`. `Ok(false)` means the rename crossed
    /// devices and the name is still in the pin.
    pub(crate) fn rename_out(&self, steps: &[RelStep], dest: &Path) -> Result<bool, Fail> {
        #[cfg(unix)]
        {
            self.rename_out_unix(steps, dest)
        }
        #[cfg(windows)]
        {
            self.rename_out_windows(steps, dest)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (steps, dest);
            Err(Fail::Unreadable)
        }
    }

    /// Open the final name without following it, so a stamp can be taken
    /// from the handle.
    pub(crate) fn open_leaf(&self, steps: &[RelStep]) -> Result<File, Fail> {
        #[cfg(unix)]
        {
            self.open_leaf_unix(steps)
        }
        #[cfg(windows)]
        {
            self.open_leaf_windows(steps)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = steps;
            Err(Fail::Unreadable)
        }
    }
}

#[cfg(unix)]
impl PinSession {
    fn root_dir(&self) -> Result<Dir, Fail> {
        use std::os::unix::io::{AsRawFd, FromRawFd};
        let fd = unsafe { libc::dup(self.root.as_raw_fd()) };
        if fd < 0 {
            return Err(Fail::Unreadable);
        }
        Ok(Dir(unsafe { File::from_raw_fd(fd) }))
    }

    fn open_parent(&self, steps: &[RelStep]) -> Result<(Dir, OsString), Fail> {
        let RelStep::Name(final_name) = steps.last().ok_or(Fail::Unreadable)? else {
            return Err(Fail::Unreadable);
        };
        let mut dir = self.root_dir()?;
        for step in &steps[..steps.len() - 1] {
            dir = match step {
                RelStep::Dot => dir,
                RelStep::Up => {
                    note_parent_open();
                    return Err(Fail::Unreadable);
                }
                RelStep::Name(name) => {
                    let child = component(name)?;
                    match kind_at(&dir, &child)? {
                        Kind::Link => return Err(Fail::Link),
                        Kind::Dir => dir
                            .open_at(
                                &child,
                                libc::O_RDONLY
                                    | libc::O_DIRECTORY
                                    | libc::O_NOFOLLOW
                                    | libc::O_CLOEXEC,
                            )
                            .map(Dir)
                            .map_err(classify_open)?,
                        Kind::Missing | Kind::File => return Err(Fail::Unreadable),
                    }
                }
            };
        }
        Ok((dir, final_name.clone()))
    }

    fn node_at(&self, dir: &Dir, name: &OsString) -> Result<Node, Fail> {
        let child = component(name)?;
        Ok(match kind_at(dir, &child)? {
            Kind::Missing => Node::Missing,
            Kind::File => Node::File,
            Kind::Dir => Node::Dir,
            Kind::Link => Node::Link,
        })
    }

    fn classify_unix(&self, steps: &[RelStep]) -> Result<Node, Fail> {
        if steps.is_empty() {
            return Ok(Node::Dir);
        }
        let (dir, name) = self.open_parent(steps)?;
        self.node_at(&dir, &name)
    }

    fn make_dir_unix(&self, steps: &[RelStep]) -> Result<(), Fail> {
        let (dir, name) = self.open_parent(steps)?;
        let child = component(&name)?;
        match kind_at(&dir, &child)? {
            Kind::Dir => Ok(()),
            Kind::Link => Err(Fail::Link),
            Kind::File => Err(Fail::Unreadable),
            Kind::Missing => {
                let rc = unsafe { libc::mkdirat(dir.fd(), child.as_ptr(), 0o755) };
                if rc == 0 {
                    Ok(())
                } else if io::Error::last_os_error().raw_os_error() == Some(libc::ELOOP) {
                    Err(Fail::Link)
                } else {
                    Err(Fail::Unreadable)
                }
            }
        }
    }

    fn place_file_unix(&self, source: &Path, steps: &[RelStep], is_move: bool) -> Result<(), Fail> {
        let (dir, name) = self.open_parent(steps)?;
        let child = component(&name)?;
        let exists = match kind_at(&dir, &child)? {
            Kind::Link => return Err(Fail::Link),
            Kind::Dir => return Err(Fail::Unreadable),
            Kind::File => true,
            Kind::Missing => false,
        };
        if is_move {
            move_into(&dir, &child, source, source, exists)
        } else {
            copy_into(&dir, &child, source, source, exists)
        }
    }

    fn move_name_unix(&self, from: &[RelStep], to: &[RelStep]) -> Result<(), Fail> {
        let (from_dir, from_name) = self.open_parent(from)?;
        let (to_dir, to_name) = self.open_parent(to)?;
        let from_c = component(&from_name)?;
        let to_c = component(&to_name)?;
        match kind_at(&from_dir, &from_c)? {
            Kind::Link => return Err(Fail::Link),
            Kind::Missing => return Err(Fail::Unreadable),
            Kind::File | Kind::Dir => {}
        }
        match kind_at(&to_dir, &to_c)? {
            Kind::Missing => {}
            Kind::Link => return Err(Fail::Link),
            Kind::File | Kind::Dir => return Err(Fail::Unreadable),
        }
        let rc =
            unsafe { libc::renameat(from_dir.fd(), from_c.as_ptr(), to_dir.fd(), to_c.as_ptr()) };
        if rc == 0 {
            Ok(())
        } else if io::Error::last_os_error().raw_os_error() == Some(libc::ELOOP) {
            Err(Fail::Link)
        } else {
            Err(Fail::Unreadable)
        }
    }

    fn rename_in_unix(&self, source: &Path, steps: &[RelStep]) -> Result<bool, Fail> {
        use std::os::unix::ffi::OsStrExt;
        let (dir, name) = self.open_parent(steps)?;
        let child = component(&name)?;
        match kind_at(&dir, &child)? {
            Kind::Missing => {}
            Kind::Link => return Err(Fail::Link),
            Kind::File | Kind::Dir => return Err(Fail::Unreadable),
        }
        let source_name =
            std::ffi::CString::new(source.as_os_str().as_bytes()).map_err(|_| Fail::Unreadable)?;
        let rc = unsafe {
            libc::renameat(
                libc::AT_FDCWD,
                source_name.as_ptr(),
                dir.fd(),
                child.as_ptr(),
            )
        };
        if rc == 0 {
            return Ok(true);
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ELOOP) {
            Err(Fail::Link)
        } else if err.raw_os_error() == Some(libc::EXDEV) {
            Ok(false)
        } else {
            Err(Fail::Unreadable)
        }
    }

    fn remove_unix(&self, steps: &[RelStep], directory: bool) -> Result<(), Fail> {
        let (dir, name) = self.open_parent(steps)?;
        let child = component(&name)?;
        match kind_at(&dir, &child)? {
            Kind::Link => return Err(Fail::Link),
            Kind::Dir if directory => {}
            Kind::File if !directory => {}
            _ => return Err(Fail::Unreadable),
        }
        let flags = if directory { libc::AT_REMOVEDIR } else { 0 };
        let rc = unsafe { libc::unlinkat(dir.fd(), child.as_ptr(), flags) };
        if rc == 0 {
            Ok(())
        } else {
            Err(Fail::Unreadable)
        }
    }

    fn rename_out_unix(&self, steps: &[RelStep], dest: &Path) -> Result<bool, Fail> {
        use std::os::unix::ffi::OsStrExt;
        let (dir, name) = self.open_parent(steps)?;
        let child = component(&name)?;
        match kind_at(&dir, &child)? {
            Kind::Link => return Err(Fail::Link),
            Kind::Missing => return Err(Fail::Unreadable),
            Kind::File | Kind::Dir => {}
        }
        let dest_name =
            std::ffi::CString::new(dest.as_os_str().as_bytes()).map_err(|_| Fail::Unreadable)?;
        let rc =
            unsafe { libc::renameat(dir.fd(), child.as_ptr(), libc::AT_FDCWD, dest_name.as_ptr()) };
        if rc == 0 {
            return Ok(true);
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ELOOP) {
            Err(Fail::Link)
        } else if err.raw_os_error() == Some(libc::EXDEV) {
            Ok(false)
        } else {
            Err(Fail::Unreadable)
        }
    }

    fn open_leaf_unix(&self, steps: &[RelStep]) -> Result<File, Fail> {
        let (dir, name) = self.open_parent(steps)?;
        let child = component(&name)?;
        let flags = match kind_at(&dir, &child)? {
            Kind::Link => return Err(Fail::Link),
            Kind::Missing => return Err(Fail::Unreadable),
            Kind::Dir => libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            Kind::File => libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        };
        dir.open_at(&child, flags).map_err(classify_open)
    }
}

#[cfg(windows)]
fn dup_file(file: &File) -> io::Result<File> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use windows_sys::Win32::Foundation::{DuplicateHandle, DUPLICATE_SAME_ACCESS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut copied = std::ptr::null_mut();
    let ok = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            file.as_raw_handle(),
            GetCurrentProcess(),
            &mut copied,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_handle(copied) })
}

#[cfg(windows)]
impl PinSession {
    fn open_parent(&self, steps: &[RelStep]) -> Result<(File, PathBuf, OsString), Fail> {
        let RelStep::Name(final_name) = steps.last().ok_or(Fail::Unreadable)? else {
            return Err(Fail::Unreadable);
        };
        let mut dir = dup_file(&self.root).map_err(|_| Fail::Unreadable)?;
        let mut dir_path = self.folder.clone();
        for step in &steps[..steps.len() - 1] {
            match step {
                RelStep::Dot => {}
                RelStep::Up => {
                    note_parent_open();
                    return Err(Fail::Unreadable);
                }
                RelStep::Name(name) => match lookup(&dir, &dir_path, name)? {
                    Listed::Link => return Err(Fail::Link),
                    Listed::Dir { id } => {
                        let next = dir_path.join(name);
                        dir = reopen_listed(&dir, &dir_path, name, id, true)?;
                        dir_path = next;
                    }
                    Listed::Missing | Listed::File { .. } => return Err(Fail::Unreadable),
                },
            }
        }
        Ok((dir, dir_path, final_name.clone()))
    }

    fn listed_node(listed: Listed) -> Node {
        match listed {
            Listed::Missing => Node::Missing,
            Listed::Link => Node::Link,
            Listed::File { .. } => Node::File,
            Listed::Dir { .. } => Node::Dir,
        }
    }

    fn classify_windows(&self, steps: &[RelStep]) -> Result<Node, Fail> {
        if steps.is_empty() {
            return Ok(Node::Dir);
        }
        let (dir, dir_path, name) = self.open_parent(steps)?;
        Ok(Self::listed_node(lookup(&dir, &dir_path, &name)?))
    }

    fn make_dir_windows(&self, steps: &[RelStep]) -> Result<(), Fail> {
        let (dir, dir_path, name) = self.open_parent(steps)?;
        match lookup(&dir, &dir_path, &name)? {
            Listed::Dir { .. } => Ok(()),
            Listed::Link => Err(Fail::Link),
            Listed::File { .. } => Err(Fail::Unreadable),
            Listed::Missing => {
                let tmp = temp_dir_near(&self.folder).map_err(|_| Fail::Unreadable)?;
                let landed = dir_path.join(&name);
                let renamed = rename_handle(&tmp, &dir, &name, &landed, false);
                if renamed.is_err() {
                    let _ = fs::remove_dir(&tmp);
                }
                renamed
            }
        }
    }

    fn place_file_windows(
        &self,
        source: &Path,
        steps: &[RelStep],
        is_move: bool,
    ) -> Result<(), Fail> {
        let (dir, dir_path, name) = self.open_parent(steps)?;
        let display = dir_path.join(&name);
        match lookup(&dir, &dir_path, &name)? {
            Listed::Link => Err(Fail::Link),
            Listed::Dir { .. } => Err(Fail::Unreadable),
            Listed::Missing => {
                if is_move {
                    rename_into(&dir, &name, source, &display, false)
                } else {
                    copy_created(&dir, &name, source, &display)
                }
            }
            Listed::File { id } => {
                if is_move {
                    rename_into(&dir, &name, source, &display, true)
                } else {
                    copy_over(&dir, &dir_path, &name, id, source, &display)
                }
            }
        }
    }

    fn move_name_windows(&self, from: &[RelStep], to: &[RelStep]) -> Result<(), Fail> {
        use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_READ_ATTRIBUTES};
        let (from_dir, from_path, from_name) = self.open_parent(from)?;
        let (to_dir, to_path, to_name) = self.open_parent(to)?;
        let id = match lookup(&from_dir, &from_path, &from_name)? {
            Listed::Link => return Err(Fail::Link),
            Listed::Missing => return Err(Fail::Unreadable),
            Listed::File { id } | Listed::Dir { id } => id,
        };
        match lookup(&to_dir, &to_path, &to_name)? {
            Listed::Missing => {}
            Listed::Link => return Err(Fail::Link),
            Listed::File { .. } | Listed::Dir { .. } => return Err(Fail::Unreadable),
        }
        let Some(id) = id else {
            return Err(Fail::Unreadable);
        };
        let file = open_id_access(&from_dir, id, DELETE | FILE_READ_ATTRIBUTES)
            .map_err(|_| Fail::Unreadable)?;
        if is_reparse(&file) {
            return Err(Fail::Link);
        }
        rename_opened(&file, &to_dir, &to_name, &to_path.join(&to_name), false)
    }

    fn rename_in_windows(&self, source: &Path, steps: &[RelStep]) -> Result<bool, Fail> {
        let (dir, dir_path, name) = self.open_parent(steps)?;
        match lookup(&dir, &dir_path, &name)? {
            Listed::Missing => {}
            Listed::Link => return Err(Fail::Link),
            Listed::File { .. } | Listed::Dir { .. } => return Err(Fail::Unreadable),
        }
        match rename_handle(source, &dir, &name, &dir_path.join(&name), false) {
            Ok(()) => Ok(true),
            Err(Fail::Link) => Err(Fail::Link),
            Err(Fail::Unreadable) => Err(Fail::Unreadable),
            Err(Fail::Copy(err)) if err.to_string().contains("cross") => Ok(false),
            Err(Fail::Copy(_)) => {
                // A different volume comes back as a copy error from SetFileInformation.
                // Try the caller’s copy path when the source is still in place.
                if fs::symlink_metadata(source).is_ok() {
                    Ok(false)
                } else {
                    Err(Fail::Unreadable)
                }
            }
        }
    }

    fn remove_windows(&self, steps: &[RelStep], directory: bool) -> Result<(), Fail> {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            FileDispositionInfo, SetFileInformationByHandle, DELETE, FILE_DISPOSITION_INFO,
            FILE_READ_ATTRIBUTES,
        };
        let (dir, dir_path, name) = self.open_parent(steps)?;
        let id = match lookup(&dir, &dir_path, &name)? {
            Listed::Link => return Err(Fail::Link),
            Listed::Missing => return Err(Fail::Unreadable),
            Listed::Dir { id } if directory => id,
            Listed::File { id } if !directory => id,
            Listed::Dir { .. } | Listed::File { .. } => return Err(Fail::Unreadable),
        };
        let Some(id) = id else {
            return Err(Fail::Unreadable);
        };
        let file = open_id_access(&dir, id, DELETE | FILE_READ_ATTRIBUTES)
            .map_err(|_| Fail::Unreadable)?;
        if is_reparse(&file) {
            return Err(Fail::Link);
        }
        let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        let ok = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                &info as *const FILE_DISPOSITION_INFO as *const _,
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
        if ok == 0 {
            Err(Fail::Unreadable)
        } else {
            Ok(())
        }
    }

    fn rename_out_windows(&self, steps: &[RelStep], dest: &Path) -> Result<bool, Fail> {
        use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_READ_ATTRIBUTES};
        let (dir, dir_path, name) = self.open_parent(steps)?;
        let id = match lookup(&dir, &dir_path, &name)? {
            Listed::Link => return Err(Fail::Link),
            Listed::Missing => return Err(Fail::Unreadable),
            Listed::File { id } | Listed::Dir { id } => id,
        };
        let Some(id) = id else {
            return Err(Fail::Unreadable);
        };
        let file = open_id_access(&dir, id, DELETE | FILE_READ_ATTRIBUTES)
            .map_err(|_| Fail::Unreadable)?;
        if is_reparse(&file) {
            return Err(Fail::Link);
        }
        // The destination is outside the pin. Its parent is opened by path
        // only after the pin walk has already accepted this name.
        let Some(parent) = dest.parent() else {
            return Err(Fail::Unreadable);
        };
        let Some(dest_name) = dest.file_name() else {
            return Err(Fail::Unreadable);
        };
        let parent_file = open_directory(parent)?;
        match rename_opened(&file, &parent_file, dest_name, dest, false) {
            Ok(()) => Ok(true),
            Err(Fail::Copy(_)) if fs::symlink_metadata(dest).is_err() => Ok(false),
            Err(other) => Err(other),
        }
    }

    fn open_leaf_windows(&self, steps: &[RelStep]) -> Result<File, Fail> {
        let (dir, dir_path, name) = self.open_parent(steps)?;
        let (id, directory) = match lookup(&dir, &dir_path, &name)? {
            Listed::Link => return Err(Fail::Link),
            Listed::Missing => return Err(Fail::Unreadable),
            Listed::Dir { id } => (id, true),
            Listed::File { id } => (id, false),
        };
        let Some(id) = id else {
            return Err(Fail::Unreadable);
        };
        let file = open_id(&dir, id, directory).map_err(|_| Fail::Unreadable)?;
        if is_reparse(&file) {
            Err(Fail::Link)
        } else {
            Ok(file)
        }
    }
}

#[cfg(windows)]
fn temp_dir_near(near: &Path) -> io::Result<PathBuf> {
    let parent = near.parent().unwrap_or(near);
    for n in 0..1000u32 {
        let path = parent.join(format!(".aifm-pindir-{}-{n}", std::process::id()));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::other("no temporary directory"))
}

/// Delete `path` without following a symlink at any component.
///
/// Unix opens each component with `O_NOFOLLOW` and deletes with `unlinkat`.
/// Windows checks each component for a reparse point, then deletes with
/// `FILE_DISPOSITION_INFO` on a handle opened by file id or with
/// `FILE_FLAG_OPEN_REPARSE_POINT`. `remove_dir_all` is not used. A link on
/// the way, including an ancestor, is [`Fail::Link`] and nothing past it is
/// removed.
pub(crate) fn remove_tree_nofollow(path: &Path) -> Result<(), Fail> {
    #[cfg(unix)]
    {
        remove_tree_unix(path)
    }
    #[cfg(windows)]
    {
        remove_tree_windows(path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Err(Fail::Unreadable)
    }
}

/// Remove `path` when it is an empty directory, without following a link.
///
/// `Ok(true)` means the empty directory was removed. `Ok(false)` means it
/// is still a directory with something in it, so it stays. A link is
/// [`Fail::Link`].
pub(crate) fn remove_empty_nofollow(path: &Path) -> Result<bool, Fail> {
    #[cfg(unix)]
    {
        remove_empty_unix(path)
    }
    #[cfg(windows)]
    {
        remove_empty_windows(path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Err(Fail::Unreadable)
    }
}

#[cfg(unix)]
fn open_root_dir() -> Result<Dir, Fail> {
    use std::os::unix::io::FromRawFd;
    let fd = unsafe {
        libc::open(
            c"/".as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(Fail::Unreadable);
    }
    Ok(Dir(unsafe { File::from_raw_fd(fd) }))
}

#[cfg(unix)]
fn open_cwd() -> Result<Dir, Fail> {
    use std::os::unix::io::FromRawFd;
    let fd = unsafe {
        libc::open(
            c".".as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(Fail::Unreadable);
    }
    Ok(Dir(unsafe { File::from_raw_fd(fd) }))
}

#[cfg(unix)]
fn descend(dir: &Dir, name: &std::ffi::OsStr) -> Result<Dir, Fail> {
    let child = component(name)?;
    match kind_at(dir, &child)? {
        Kind::Link => Err(Fail::Link),
        Kind::Dir => dir
            .open_at(
                &child,
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
            .map(Dir)
            .map_err(classify_open),
        Kind::Missing | Kind::File => Err(Fail::Unreadable),
    }
}

/// Open `path` by walking each component from the root or the working
/// directory. `..` is refused. A symlink is [`Fail::Link`] and is not opened.
#[cfg(unix)]
fn walk_open(path: &Path) -> Result<Dir, Fail> {
    use std::path::Component;
    if path.as_os_str().is_empty() {
        return open_cwd();
    }
    let mut parts = path.components();
    let mut dir = match parts.next() {
        Some(Component::RootDir) => open_root_dir()?,
        Some(Component::CurDir) => open_cwd()?,
        Some(Component::Normal(name)) => descend(&open_cwd()?, name)?,
        Some(Component::ParentDir | Component::Prefix(_)) | None => return Err(Fail::Unreadable),
    };
    for part in parts {
        dir = match part {
            Component::Normal(name) => descend(&dir, name)?,
            Component::CurDir => dir,
            Component::RootDir | Component::Prefix(_) | Component::ParentDir => {
                return Err(Fail::Unreadable);
            }
        };
    }
    Ok(dir)
}

#[cfg(unix)]
fn unlink_name(dir: &Dir, name: &std::ffi::CStr, directory: bool) -> Result<(), Fail> {
    let flags = if directory { libc::AT_REMOVEDIR } else { 0 };
    let rc = unsafe { libc::unlinkat(dir.fd(), name.as_ptr(), flags) };
    if rc == 0 {
        Ok(())
    } else if io::Error::last_os_error().raw_os_error() == Some(libc::ELOOP) {
        Err(Fail::Link)
    } else {
        Err(Fail::Unreadable)
    }
}

#[cfg(unix)]
fn errno_value() -> i32 {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    unsafe {
        *libc::__errno_location()
    }
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    unsafe {
        *libc::__error()
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    )))]
    {
        0
    }
}

#[cfg(unix)]
fn set_errno(value: i32) {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    unsafe {
        *libc::__errno_location() = value;
    }
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    unsafe {
        *libc::__error() = value;
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    )))]
    {
        let _ = value;
    }
}

#[cfg(unix)]
fn list_names(dir: &Dir) -> Result<Vec<std::ffi::OsString>, Fail> {
    use std::os::unix::ffi::OsStrExt;
    let fd = unsafe { libc::dup(dir.fd()) };
    if fd < 0 {
        return Err(Fail::Unreadable);
    }
    let dirp = unsafe { libc::fdopendir(fd) };
    if dirp.is_null() {
        unsafe { libc::close(fd) };
        return Err(Fail::Unreadable);
    }
    let mut names = Vec::new();
    loop {
        set_errno(0);
        let entry = unsafe { libc::readdir(dirp) };
        if entry.is_null() {
            if errno_value() != 0 {
                unsafe { libc::closedir(dirp) };
                return Err(Fail::Unreadable);
            }
            break;
        }
        let bytes = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) }.to_bytes();
        if bytes == b"." || bytes == b".." {
            continue;
        }
        names.push(std::ffi::OsStr::from_bytes(bytes).to_os_string());
    }
    unsafe { libc::closedir(dirp) };
    Ok(names)
}

#[cfg(unix)]
fn clear_dir(dir: &Dir) -> Result<(), Fail> {
    for name in list_names(dir)? {
        let child = component(&name)?;
        match kind_at(dir, &child)? {
            Kind::Missing => {}
            // `unlinkat` removes the link itself. It does not follow it.
            Kind::Link | Kind::File => unlink_name(dir, &child, false)?,
            Kind::Dir => {
                let next = dir
                    .open_at(
                        &child,
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    )
                    .map(Dir)
                    .map_err(classify_open)?;
                clear_dir(&next)?;
                unlink_name(dir, &child, true)?;
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
fn remove_tree_unix(path: &Path) -> Result<(), Fail> {
    let Some(parent) = path.parent() else {
        return Err(Fail::Unreadable);
    };
    let Some(name) = path.file_name() else {
        return Err(Fail::Unreadable);
    };
    let dir = walk_open(parent)?;
    let child = component(name)?;
    match kind_at(&dir, &child)? {
        Kind::Link => Err(Fail::Link),
        Kind::Missing => Ok(()),
        Kind::File => unlink_name(&dir, &child, false),
        Kind::Dir => {
            let next = dir
                .open_at(
                    &child,
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
                .map(Dir)
                .map_err(classify_open)?;
            clear_dir(&next)?;
            unlink_name(&dir, &child, true)
        }
    }
}

#[cfg(unix)]
fn remove_empty_unix(path: &Path) -> Result<bool, Fail> {
    let Some(parent) = path.parent() else {
        return Err(Fail::Unreadable);
    };
    let Some(name) = path.file_name() else {
        return Err(Fail::Unreadable);
    };
    let dir = walk_open(parent)?;
    let child = component(name)?;
    match kind_at(&dir, &child)? {
        Kind::Link => Err(Fail::Link),
        Kind::Missing => Ok(false),
        Kind::File => Err(Fail::Unreadable),
        Kind::Dir => {
            let rc = unsafe { libc::unlinkat(dir.fd(), child.as_ptr(), libc::AT_REMOVEDIR) };
            if rc == 0 {
                return Ok(true);
            }
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ELOOP) {
                Err(Fail::Link)
            } else if err.raw_os_error() == Some(libc::ENOTEMPTY)
                || err.raw_os_error() == Some(libc::EEXIST)
            {
                Ok(false)
            } else {
                Err(Fail::Unreadable)
            }
        }
    }
}

#[cfg(windows)]
fn open_start(path: &Path) -> Result<File, Fail> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
    };
    let file = fs::OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | FILE_TRAVERSE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| Fail::Unreadable)?;
    if is_reparse(&file) {
        return Err(Fail::Link);
    }
    Ok(file)
}

#[cfg(windows)]
fn split_root(path: &Path) -> Result<(PathBuf, Vec<std::ffi::OsString>), Fail> {
    use std::path::Component;
    let mut root = PathBuf::new();
    let mut names = Vec::new();
    for part in path.components() {
        match part {
            Component::Prefix(_) | Component::RootDir => root.push(part.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => return Err(Fail::Unreadable),
            Component::Normal(name) => names.push(name.to_os_string()),
        }
    }
    if root.as_os_str().is_empty() || names.is_empty() {
        return Err(Fail::Unreadable);
    }
    Ok((root, names))
}

#[cfg(windows)]
fn listed_at(dir: &File, dir_path: &Path, name: &std::ffi::OsStr) -> Result<Listed, Fail> {
    match list_handle(dir, name) {
        // A short directory listing can report success and still omit the
        // name. The path listing runs only after it still names this handle.
        Ok(Listed::Missing) | Err(ListErr::Again) => list_find(dir, dir_path, name),
        Ok(found) => Ok(found),
    }
}

#[cfg(windows)]
fn descend_windows(dir: &File, dir_path: &Path, name: &std::ffi::OsStr) -> Result<File, Fail> {
    match listed_at(dir, dir_path, name)? {
        Listed::Link => Err(Fail::Link),
        Listed::Dir { id } => {
            let file = reopen_listed(dir, dir_path, name, id, true)?;
            if is_reparse(&file) {
                Err(Fail::Link)
            } else {
                Ok(file)
            }
        }
        Listed::Missing | Listed::File { .. } => Err(Fail::Unreadable),
    }
}

#[cfg(windows)]
fn dispose_handle(file: &File) -> Result<(), Fail> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
    };
    let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            &info as *const FILE_DISPOSITION_INFO as *const _,
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if ok == 0 {
        Err(Fail::Unreadable)
    } else {
        Ok(())
    }
}

#[cfg(windows)]
fn open_for_delete(path: &Path) -> Result<File, Fail> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    fs::OpenOptions::new()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| Fail::Unreadable)
}

/// Delete one name. The file id is preferred. If that open fails, the path is
/// opened with `FILE_FLAG_OPEN_REPARSE_POINT` and accepted only when it is
/// still the same file and not a reparse point.
#[cfg(windows)]
fn delete_named(
    dir: &File,
    dir_path: &Path,
    name: &std::ffi::OsStr,
    id: Option<u64>,
) -> Result<(), Fail> {
    use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_READ_ATTRIBUTES};
    if let Some(id) = id {
        if let Ok(file) = open_id_access(dir, id, DELETE | FILE_READ_ATTRIBUTES) {
            if is_reparse(&file) {
                return Err(Fail::Link);
            }
            return dispose_handle(&file);
        }
    }
    let path = dir_path.join(name);
    let file = open_for_delete(&path)?;
    if is_reparse(&file) {
        return Err(Fail::Link);
    }
    if let Some(id) = id {
        if file_index(&file).ok() != Some(id) {
            return Err(Fail::Link);
        }
    }
    dispose_handle(&file)
}

#[cfg(windows)]
fn entries_by_find(dir_path: &Path) -> Result<Vec<(std::ffi::OsString, Listed)>, Fail> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use windows_sys::Win32::Storage::FileSystem::{
        FindClose, FindFirstFileW, FindNextFileW, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT, WIN32_FIND_DATAW,
    };
    let mut pattern: Vec<u16> = dir_path.as_os_str().encode_wide().collect();
    if !matches!(pattern.last().copied(), Some(0x5c) | Some(0x2f)) {
        pattern.push(b'\\' as u16);
    }
    pattern.push(b'*' as u16);
    pattern.push(0);
    let mut data: WIN32_FIND_DATAW = unsafe { std::mem::zeroed() };
    let found = unsafe { FindFirstFileW(pattern.as_ptr(), &mut data) };
    if found == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
        return Err(Fail::Unreadable);
    }
    let mut names = Vec::new();
    loop {
        let end = data
            .cFileName
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(data.cFileName.len());
        let name = std::ffi::OsString::from_wide(&data.cFileName[..end]);
        if name != "." && name != ".." {
            let listed = if (data.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                Listed::Link
            } else if (data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0 {
                Listed::Dir { id: None }
            } else {
                Listed::File { id: None }
            };
            names.push((name, listed));
        }
        let more = unsafe { FindNextFileW(found, &mut data) };
        if more == 0 {
            break;
        }
    }
    unsafe { FindClose(found) };
    Ok(names)
}

/// Names in `dir`. The path is listed only after it still names this handle
/// and is not a reparse point.
#[cfg(windows)]
fn entries_of(dir: &File, dir_path: &Path) -> Result<Vec<(std::ffi::OsString, Listed)>, Fail> {
    let opened = open_directory(dir_path)?;
    if is_reparse(&opened) {
        return Err(Fail::Link);
    }
    match (file_index(dir), file_index(&opened)) {
        (Ok(held), Ok(now)) if held == now => {}
        _ => return Err(Fail::Unreadable),
    }
    entries_by_find(dir_path)
}

#[cfg(windows)]
fn clear_windows(dir: &File, dir_path: &Path) -> Result<(), Fail> {
    for (name, listed) in entries_of(dir, dir_path)? {
        match listed {
            Listed::Missing => {}
            Listed::Link => return Err(Fail::Link),
            Listed::File { id } => delete_named(dir, dir_path, &name, id)?,
            Listed::Dir { id } => {
                let child = reopen_listed(dir, dir_path, &name, id, true)?;
                if is_reparse(&child) {
                    return Err(Fail::Link);
                }
                let child_path = dir_path.join(&name);
                clear_windows(&child, &child_path)?;
                delete_named(dir, dir_path, &name, id)?;
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
fn walk_parent_windows(path: &Path) -> Result<(File, PathBuf, std::ffi::OsString), Fail> {
    let (root, names) = split_root(path)?;
    let Some((final_name, parents)) = names.split_last() else {
        return Err(Fail::Unreadable);
    };
    let mut dir = open_start(&root)?;
    let mut dir_path = root;
    for name in parents {
        dir = descend_windows(&dir, &dir_path, name)?;
        dir_path.push(name);
    }
    Ok((dir, dir_path, final_name.clone()))
}

#[cfg(windows)]
fn remove_tree_windows(path: &Path) -> Result<(), Fail> {
    let (dir, dir_path, name) = walk_parent_windows(path)?;
    match listed_at(&dir, &dir_path, &name)? {
        Listed::Link => Err(Fail::Link),
        Listed::Missing => Ok(()),
        Listed::File { id } => delete_named(&dir, &dir_path, &name, id),
        Listed::Dir { id } => {
            let child = reopen_listed(&dir, &dir_path, &name, id, true)?;
            if is_reparse(&child) {
                return Err(Fail::Link);
            }
            let child_path = dir_path.join(&name);
            clear_windows(&child, &child_path)?;
            delete_named(&dir, &dir_path, &name, id)
        }
    }
}

#[cfg(windows)]
fn remove_empty_windows(path: &Path) -> Result<bool, Fail> {
    let (dir, dir_path, name) = walk_parent_windows(path)?;
    match listed_at(&dir, &dir_path, &name)? {
        Listed::Link => Err(Fail::Link),
        Listed::Missing => Ok(false),
        Listed::File { .. } => Err(Fail::Unreadable),
        Listed::Dir { id } => match delete_named(&dir, &dir_path, &name, id) {
            Ok(()) => Ok(true),
            Err(Fail::Link) => Err(Fail::Link),
            Err(Fail::Copy(err)) => Err(Fail::Copy(err)),
            Err(Fail::Unreadable) => {
                let child_path = dir_path.join(&name);
                match listed_at(&dir, &dir_path, &name)? {
                    Listed::Missing => Ok(true),
                    Listed::Link => Err(Fail::Link),
                    Listed::Dir { id } => {
                        let child = reopen_listed(&dir, &dir_path, &name, id, true)?;
                        if is_reparse(&child) {
                            return Err(Fail::Link);
                        }
                        if entries_of(&child, &child_path)?.is_empty() {
                            Err(Fail::Unreadable)
                        } else {
                            Ok(false)
                        }
                    }
                    Listed::File { .. } => Err(Fail::Unreadable),
                }
            }
        },
    }
}
