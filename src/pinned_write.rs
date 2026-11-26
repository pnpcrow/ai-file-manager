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
#[derive(Clone)]
pub(crate) enum RelStep {
    Dot,
    Up,
    Name(OsString),
}

pub(crate) struct PinnedWrite {
    root: File,
    /// The pin path. Windows lists this path only after the open handle still
    /// names it. Unix walks from `root` and does not read the path again.
    #[cfg(windows)]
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
            #[cfg(windows)]
            folder: folder.to_path_buf(),
            dest: dest.to_path_buf(),
            steps,
        })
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
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdType, OpenFileById, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_ID_DESCRIPTOR, FILE_LIST_DIRECTORY,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let mut desc: FILE_ID_DESCRIPTOR = unsafe { std::mem::zeroed() };
    desc.dwSize = std::mem::size_of::<FILE_ID_DESCRIPTOR>() as u32;
    desc.Type = FileIdType;
    desc.Anonymous.FileId = id as i64;
    let access = if directory {
        FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES
    } else {
        FILE_GENERIC_READ | FILE_GENERIC_WRITE
    };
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
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileRenameInfo, SetFileInformationByHandle, DELETE, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_RENAME_INFO, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE,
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
            return Err(copy_err(source, dest, io::Error::last_os_error()));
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
