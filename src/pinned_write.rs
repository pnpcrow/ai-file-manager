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

#[derive(Debug)]
pub(crate) enum Fail {
    /// A symlink, junction, or other reparse point. It was not followed.
    Link,
    /// The held directory could not be used. The caller refuses the write.
    Unreadable,
    /// `rmdir` failed because the directory still has entries. That is the
    /// only delete error treated as "leave the directory".
    NotEmpty,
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

#[cfg(unix)]
fn note_after_directory_kind(name: &std::ffi::OsStr) {
    #[cfg(test)]
    if let Some(hook) = AFTER_KIND.with(|slot| slot.get()) {
        hook(name);
    }
    #[cfg(not(test))]
    {
        let _ = name;
    }
}

#[cfg(unix)]
fn note_before_rename() {
    #[cfg(test)]
    if let Some(hook) = BEFORE_RENAME.with(|slot| slot.take()) {
        hook();
    }
}

#[cfg(test)]
thread_local! {
    static PARENT: std::cell::Cell<Option<fn()>> = const { std::cell::Cell::new(None) };
    static BEFORE_RENAME: std::cell::Cell<Option<fn()>> = const { std::cell::Cell::new(None) };
}

#[cfg(all(test, unix))]
thread_local! {
    static AFTER_KIND: std::cell::Cell<Option<fn(&std::ffi::OsStr)>> =
        const { std::cell::Cell::new(None) };
}

/// Runs once, immediately before a walk would open `..`. The walk refuses
/// that step and does not open it. Tests move the directory there.
#[cfg(test)]
pub(crate) fn arm_before_parent_open(hook: fn()) {
    PARENT.with(|slot| slot.set(Some(hook)));
}

/// Runs once after a name has been seen as a real directory and before
/// `openat` of that name. Tests replace the directory with a symlink there,
/// so only `O_NOFOLLOW` still refuses the open.
#[cfg(all(test, unix))]
pub(crate) fn arm_after_directory_kind(hook: fn(&std::ffi::OsStr)) {
    AFTER_KIND.with(|slot| slot.set(Some(hook)));
}

/// Drops the directory-kind hook. A test calls this after it has replaced
/// the one directory it cares about.
#[cfg(all(test, unix))]
pub(crate) fn disarm_after_directory_kind() {
    AFTER_KIND.with(|slot| slot.set(None));
}

/// Runs once immediately before a pin `renameat`. Tests replace a parent
/// directory with a symlink there. The file descriptor already opened is
/// not that path.
#[cfg(test)]
pub(crate) fn arm_before_rename(hook: fn()) {
    BEFORE_RENAME.with(|slot| slot.set(Some(hook)));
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
    // `O_NOFOLLOW|O_DIRECTORY` on a symlink is `ELOOP` on some kernels and
    // `ENOTDIR` on others. Either one means the name is not a directory we
    // may walk into.
    if err.raw_os_error() == Some(libc::ELOOP) || err.raw_os_error() == Some(libc::ENOTDIR) {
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
    // Windows refuses a reparse source. Renaming the link node is not the
    // same result, so a symlink source is refused here too.
    if source_final_is_link(source)? {
        return Err(Fail::Link);
    }
    let source_name =
        std::ffi::CString::new(source.as_os_str().as_bytes()).map_err(|_| Fail::Unreadable)?;
    note_before_rename();
    let renamed = if exists {
        // SAFETY: both names are NUL-terminated. The destination is one
        // component of `dir`. The source was not a symlink.
        let rc = unsafe {
            libc::renameat(
                libc::AT_FDCWD,
                source_name.as_ptr(),
                dir.fd(),
                name.as_ptr(),
            )
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    } else {
        rename_noreplace(libc::AT_FDCWD, &source_name, dir.fd(), name)
    };
    match renamed {
        Ok(()) => Ok(()),
        Err(err) if err.raw_os_error() == Some(libc::ELOOP) => Err(Fail::Link),
        Err(err) if err.raw_os_error() == Some(libc::EXDEV) => {
            copy_into(dir, name, source, dest, exists)?;
            fs::remove_file(source).map_err(|err| copy_err(source, dest, err))?;
            Ok(())
        }
        Err(err) => Err(copy_err(source, dest, err)),
    }
}

/// `renameat2(RENAME_NOREPLACE)` where the flag exists. Elsewhere an empty
/// name is created with `O_EXCL` and then exchanged with the source, so a
/// name that appeared after the missing check is not overwritten.
#[cfg(unix)]
fn rename_noreplace(
    from_dir: libc::c_int,
    from_name: &std::ffi::CStr,
    to_dir: libc::c_int,
    to_name: &std::ffi::CStr,
) -> Result<(), io::Error> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        // SAFETY: both names are NUL-terminated and the directories are open.
        // `RENAME_NOREPLACE` fails with EEXIST instead of replacing.
        let rc = unsafe {
            libc::renameat2(
                from_dir,
                from_name.as_ptr(),
                to_dir,
                to_name.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        // SAFETY: `to_name` is one component. `O_EXCL` creates only a missing
        // name. `O_NOFOLLOW` refuses a symlink that appeared there.
        let fd = unsafe {
            libc::openat(
                to_dir,
                to_name.as_ptr(),
                libc::O_CREAT | libc::O_EXCL | libc::O_WRONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        unsafe { libc::close(fd) };
        // Exchange the source with the empty name this call just created.
        // A plain replace would be the same bytes only when that empty inode
        // is still the destination. `renameat` moves the source onto it.
        let rc = unsafe { libc::renameat(from_dir, from_name.as_ptr(), to_dir, to_name.as_ptr()) };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        let _ = unsafe { libc::unlinkat(to_dir, to_name.as_ptr(), 0) };
        Err(err)
    }
}

/// The final component is a symlink. Ancestors are not followed: each one is
/// `lstat`ed on its own, and a link stops the walk.
#[cfg(unix)]
fn source_final_is_link(path: &Path) -> Result<bool, Fail> {
    use std::os::unix::ffi::OsStrExt;
    let mut acc = PathBuf::new();
    let mut last_link = false;
    let parts: Vec<_> = path.components().collect();
    if parts.is_empty() {
        return Err(Fail::Unreadable);
    }
    for (index, comp) in parts.iter().enumerate() {
        match comp {
            std::path::Component::Prefix(_) | std::path::Component::RootDir => {
                acc.push(comp);
                last_link = false;
                continue;
            }
            std::path::Component::CurDir => continue,
            std::path::Component::ParentDir => return Err(Fail::Unreadable),
            std::path::Component::Normal(name) => acc.push(name),
        }
        let bytes = acc.as_os_str().as_bytes();
        let c_name = std::ffi::CString::new(bytes).map_err(|_| Fail::Unreadable)?;
        let mut info = unsafe { std::mem::zeroed::<libc::stat>() };
        // SAFETY: `c_name` is NUL-terminated. `AT_SYMLINK_NOFOLLOW` stats
        // that path's final component and does not follow it.
        let rc = unsafe {
            libc::fstatat(
                libc::AT_FDCWD,
                c_name.as_ptr(),
                &mut info,
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if rc != 0 {
            return Err(Fail::Unreadable);
        }
        let link = (info.st_mode & libc::S_IFMT) == libc::S_IFLNK;
        if link && index + 1 != parts.len() {
            return Err(Fail::Link);
        }
        last_link = link;
    }
    Ok(last_link)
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
    // `File::open` follows a symlink. When that symlink names `dest`, the
    // old copy refused with `cannot copy or move an item into itself`.
    // Writing the followed bytes back is that same file again.
    let source_is_link = source_final_is_link(source)?;
    let mut input = File::open(source).map_err(|err| copy_err(source, dest, err))?;
    if source_is_link && opened_same_file(&input, dir, name) {
        return Err(Fail::Copy(CopyReport::from(
            crate::fs_engine::COPIED_INTO_ITSELF,
        )));
    }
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
    // The mode and mtime come from the handle already open. A failure is the
    // copy's failure. `fs::metadata` would look the path up again.
    let meta = input
        .metadata()
        .map_err(|err| copy_err(source, dest, err))?;
    out.set_permissions(meta.permissions())
        .map_err(|err| copy_err(source, dest, err))?;
    if let Ok(modified) = meta.modified() {
        out.set_modified(modified)
            .map_err(|err| copy_err(source, dest, err))?;
    }
    Ok(())
}

/// Both ids are present and equal. A missing id is not "the same file".
#[cfg(unix)]
fn opened_same_file(input: &File, dir: &Dir, name: &std::ffi::CStr) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(src) = input.metadata() else {
        return false;
    };
    let Ok(info) = dir.stat(name) else {
        return false;
    };
    src.dev() as libc::dev_t == info.st_dev && src.ino() as libc::ino_t == info.st_ino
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
    not_reparse(&file)?;
    Ok(file)
}

#[cfg(windows)]
fn is_reparse(file: &File) -> Result<bool, Fail> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, FILE_ATTRIBUTE_REPARSE_POINT,
    };
    let mut info = unsafe { std::mem::zeroed() };
    // SAFETY: `info` is zeroed and the handle is open. The call only writes
    // `info`. A failed query is not "not a link": the caller refuses.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    if ok == 0 {
        return Err(Fail::Unreadable);
    }
    Ok((info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0)
}

#[cfg(windows)]
fn not_reparse(file: &File) -> Result<(), Fail> {
    if is_reparse(file)? {
        Err(Fail::Link)
    } else {
        Ok(())
    }
}

/// True when any ancestor of `path`, not `path` itself, is a reparse point.
#[cfg(windows)]
fn windows_parent_has_link(path: &Path) -> Result<bool, Fail> {
    let Some(parent) = path.parent() else {
        return Ok(false);
    };
    let mut acc = PathBuf::new();
    for comp in parent.components() {
        match comp {
            std::path::Component::Prefix(_) | std::path::Component::RootDir => {
                acc.push(comp);
                continue;
            }
            std::path::Component::CurDir => continue,
            std::path::Component::ParentDir => return Err(Fail::Unreadable),
            std::path::Component::Normal(_) => acc.push(comp),
        }
        let meta = fs::symlink_metadata(&acc).map_err(|_| Fail::Unreadable)?;
        if meta.file_type().is_symlink() {
            return Ok(true);
        }
        use std::os::windows::fs::MetadataExt;
        if (meta.file_attributes() & 0x400) != 0 {
            return Ok(true);
        }
    }
    Ok(false)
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
    not_reparse(&opened)?;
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
    _parent_path: &Path,
    name: &std::ffi::OsStr,
    id: Option<u64>,
    directory: bool,
) -> Result<File, Fail> {
    // `..` and a zero file id are not opened by path. A path reopen follows
    // a link that replaced the parent, and a zero id is not an identity.
    if name == ".." || name == "." {
        return Err(Fail::Unreadable);
    }
    let Some(id) = id else {
        return Err(Fail::Unreadable);
    };
    let file = open_id(parent, id, directory).map_err(|_| Fail::Unreadable)?;
    not_reparse(&file)?;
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
    not_reparse(&out)?;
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
    not_reparse(&file)?;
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
    let meta = input
        .metadata()
        .map_err(|err| copy_err(source, dest, err))?;
    out.set_permissions(meta.permissions())
        .map_err(|err| copy_err(source, dest, err))?;
    if let Ok(modified) = meta.modified() {
        out.set_modified(modified)
            .map_err(|err| copy_err(source, dest, err))?;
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

    /// `Ok(true)` when this call created the directory. `Ok(false)` when it
    /// was already a real directory. A link is [`Fail::Link`].
    pub(crate) fn make_dir(&self, steps: &[RelStep]) -> Result<bool, Fail> {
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

    /// Children of the directory at `steps`, read from the pin handle.
    pub(crate) fn list_children(
        &self,
        steps: &[RelStep],
    ) -> Result<Vec<(std::ffi::OsString, Node)>, Fail> {
        #[cfg(unix)]
        {
            self.list_children_unix(steps)
        }
        #[cfg(windows)]
        {
            self.list_children_windows(steps)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = steps;
            Err(Fail::Unreadable)
        }
    }

    /// Bytes of the file at `steps`, read from the pin handle.
    pub(crate) fn read_bytes(&self, steps: &[RelStep]) -> Result<Vec<u8>, Fail> {
        let mut file = self.open_leaf(steps)?;
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut file, &mut bytes).map_err(|_| Fail::Unreadable)?;
        Ok(bytes)
    }

    /// Write `bytes` to the file at `steps` through the pin handle.
    pub(crate) fn write_bytes(&self, steps: &[RelStep], bytes: &[u8]) -> Result<(), Fail> {
        #[cfg(unix)]
        {
            self.write_bytes_unix(steps, bytes)
        }
        #[cfg(windows)]
        {
            self.write_bytes_windows(steps, bytes)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (steps, bytes);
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

    fn make_dir_unix(&self, steps: &[RelStep]) -> Result<bool, Fail> {
        let (dir, name) = self.open_parent(steps)?;
        let child = component(&name)?;
        match kind_at(&dir, &child)? {
            Kind::Dir => Ok(false),
            Kind::Link => Err(Fail::Link),
            Kind::File => Err(Fail::Unreadable),
            Kind::Missing => {
                let rc = unsafe { libc::mkdirat(dir.fd(), child.as_ptr(), 0o755) };
                if rc == 0 {
                    Ok(true)
                } else if io::Error::last_os_error().raw_os_error() == Some(libc::ELOOP) {
                    Err(Fail::Link)
                } else {
                    Err(Fail::Unreadable)
                }
            }
        }
    }

    fn open_dir_unix(&self, steps: &[RelStep]) -> Result<Dir, Fail> {
        if steps.is_empty() {
            return self.root_dir();
        }
        let (dir, name) = self.open_parent(steps)?;
        let child = component(&name)?;
        match kind_at(&dir, &child)? {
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

    fn list_children_unix(
        &self,
        steps: &[RelStep],
    ) -> Result<Vec<(std::ffi::OsString, Node)>, Fail> {
        let dir = self.open_dir_unix(steps)?;
        let mut out = Vec::new();
        for name in list_names(&dir)? {
            let node = self.node_at(&dir, &name)?;
            out.push((name, node));
        }
        Ok(out)
    }

    fn write_bytes_unix(&self, steps: &[RelStep], bytes: &[u8]) -> Result<(), Fail> {
        let (dir, name) = self.open_parent(steps)?;
        let child = component(&name)?;
        let flags = match kind_at(&dir, &child)? {
            Kind::Link => return Err(Fail::Link),
            Kind::Dir => return Err(Fail::Unreadable),
            Kind::File => libc::O_WRONLY | libc::O_TRUNC | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            Kind::Missing => {
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC
            }
        };
        let mut out = dir.open_at(&child, flags).map_err(classify_open)?;
        out.write_all(bytes).map_err(|_| Fail::Unreadable)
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
        note_before_rename();
        match rename_noreplace(from_dir.fd(), &from_c, to_dir.fd(), &to_c) {
            Ok(()) => Ok(()),
            Err(err) if err.raw_os_error() == Some(libc::ELOOP) => Err(Fail::Link),
            Err(_) => Err(Fail::Unreadable),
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
        if source_final_is_link(source)? {
            return Err(Fail::Link);
        }
        let source_name =
            std::ffi::CString::new(source.as_os_str().as_bytes()).map_err(|_| Fail::Unreadable)?;
        note_before_rename();
        match rename_noreplace(libc::AT_FDCWD, &source_name, dir.fd(), &child) {
            Ok(()) => Ok(true),
            Err(err) if err.raw_os_error() == Some(libc::ELOOP) => Err(Fail::Link),
            Err(err) if err.raw_os_error() == Some(libc::EXDEV) => Ok(false),
            Err(_) => Err(Fail::Unreadable),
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
            let err = io::Error::last_os_error();
            if directory
                && (err.raw_os_error() == Some(libc::ENOTEMPTY)
                    || err.raw_os_error() == Some(libc::EEXIST))
            {
                Err(Fail::NotEmpty)
            } else if err.raw_os_error() == Some(libc::ELOOP) {
                Err(Fail::Link)
            } else {
                Err(Fail::Unreadable)
            }
        }
    }

    fn rename_out_unix(&self, steps: &[RelStep], dest: &Path) -> Result<bool, Fail> {
        let (dir, name) = self.open_parent(steps)?;
        let child = component(&name)?;
        match kind_at(&dir, &child)? {
            Kind::Link => return Err(Fail::Link),
            Kind::Missing => return Err(Fail::Unreadable),
            Kind::File | Kind::Dir => {}
        }
        let Some(parent) = dest.parent() else {
            return Err(Fail::Unreadable);
        };
        let Some(dest_name) = dest.file_name() else {
            return Err(Fail::Unreadable);
        };
        // A link on the way to the outside parent is refused before that
        // parent is opened. `renameat` of the whole path would follow it.
        match source_final_is_link(parent) {
            Ok(true) | Err(Fail::Link) => return Err(Fail::Link),
            Ok(false) => {}
            Err(err) => return Err(err),
        }
        let parent_dir = walk_open(parent)?;
        let dest_c = component(dest_name)?;
        match kind_at(&parent_dir, &dest_c)? {
            Kind::Missing => {}
            Kind::Link => return Err(Fail::Link),
            Kind::File | Kind::Dir => return Err(Fail::Unreadable),
        }
        match rename_noreplace(dir.fd(), &child, parent_dir.fd(), &dest_c) {
            Ok(()) => Ok(true),
            Err(err) if err.raw_os_error() == Some(libc::ELOOP) => Err(Fail::Link),
            Err(err) if err.raw_os_error() == Some(libc::EXDEV) => Ok(false),
            Err(_) => Err(Fail::Unreadable),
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

    fn make_dir_windows(&self, steps: &[RelStep]) -> Result<bool, Fail> {
        let (dir, dir_path, name) = self.open_parent(steps)?;
        match lookup(&dir, &dir_path, &name)? {
            Listed::Dir { .. } => Ok(false),
            Listed::Link => Err(Fail::Link),
            Listed::File { .. } => Err(Fail::Unreadable),
            Listed::Missing => {
                let tmp = temp_dir_near(&self.folder).map_err(|_| Fail::Unreadable)?;
                let landed = dir_path.join(&name);
                let renamed = rename_handle(&tmp, &dir, &name, &landed, false);
                if renamed.is_err() {
                    let _ = fs::remove_dir(&tmp);
                }
                renamed.map(|()| true)
            }
        }
    }

    fn open_dir_windows(&self, steps: &[RelStep]) -> Result<File, Fail> {
        if steps.is_empty() {
            return dup_file(&self.root).map_err(|_| Fail::Unreadable);
        }
        self.open_leaf_windows(steps)
    }

    fn list_children_windows(
        &self,
        steps: &[RelStep],
    ) -> Result<Vec<(std::ffi::OsString, Node)>, Fail> {
        let dir = self.open_dir_windows(steps)?;
        let entries = entries_of(&dir, Path::new(""))?;
        Ok(entries
            .into_iter()
            .map(|(name, listed)| (name, Self::listed_node(listed)))
            .collect())
    }

    fn write_bytes_windows(&self, steps: &[RelStep], bytes: &[u8]) -> Result<(), Fail> {
        let (dir, dir_path, name) = self.open_parent(steps)?;
        let (id, exists) = match lookup(&dir, &dir_path, &name)? {
            Listed::Link => return Err(Fail::Link),
            Listed::Dir { .. } => return Err(Fail::Unreadable),
            Listed::Missing => (None, false),
            Listed::File { id } => (id, true),
        };
        let mut out = if exists {
            let Some(id) = id else {
                return Err(Fail::Unreadable);
            };
            open_id_access(
                &dir,
                id,
                windows_sys::Win32::Storage::FileSystem::FILE_GENERIC_WRITE,
            )
            .map_err(|_| Fail::Unreadable)?
        } else {
            // A new name is created under the open parent. `FILE_FLAG_OPEN_REPARSE_POINT`
            // keeps a link that appears at that name from being followed.
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_WRITE,
            };
            let path = dir_path.join(&name);
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .access_mode(FILE_GENERIC_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path)
                .map_err(|_| Fail::Unreadable)?
        };
        not_reparse(&out)?;
        out.write_all(bytes).map_err(|_| Fail::Unreadable)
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
        not_reparse(&file)?;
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
            Err(Fail::NotEmpty) => Err(Fail::NotEmpty),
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
        not_reparse(&file)?;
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
        not_reparse(&file)?;
        // The destination is outside the pin. A link on the way to its
        // parent is refused before that parent is opened.
        let Some(parent) = dest.parent() else {
            return Err(Fail::Unreadable);
        };
        let Some(dest_name) = dest.file_name() else {
            return Err(Fail::Unreadable);
        };
        if windows_parent_has_link(dest)? {
            return Err(Fail::Link);
        }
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
        not_reparse(&file)?;
        Ok(file)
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
        Kind::Dir => {
            // `kind_at` already refused a symlink. The hook can replace the
            // directory with one after that check. `O_NOFOLLOW` is what
            // still refuses the open.
            note_after_directory_kind(name);
            dir.open_at(
                &child,
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
            .map(Dir)
            .map_err(classify_open)
        }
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
    } else {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ELOOP) {
            Err(Fail::Link)
        } else if directory
            && (err.raw_os_error() == Some(libc::ENOTEMPTY)
                || err.raw_os_error() == Some(libc::EEXIST))
        {
            Err(Fail::NotEmpty)
        } else {
            Err(Fail::Unreadable)
        }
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
    // `dup` shares the file offset. A previous listing would otherwise start
    // at the end and report an empty directory.
    if unsafe { libc::lseek(fd, 0, libc::SEEK_SET) } < 0 {
        unsafe { libc::close(fd) };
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
fn tree_contains_link(dir: &Dir) -> Result<bool, Fail> {
    for name in list_names(dir)? {
        let child = component(&name)?;
        match kind_at(dir, &child)? {
            Kind::Link => return Ok(true),
            Kind::Dir => {
                let next = dir
                    .open_at(
                        &child,
                        libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                    )
                    .map(Dir)
                    .map_err(classify_open)?;
                if tree_contains_link(&next)? {
                    return Ok(true);
                }
            }
            Kind::Missing | Kind::File => {}
        }
    }
    Ok(false)
}

#[cfg(unix)]
fn clear_dir(dir: &Dir) -> Result<(), Fail> {
    // Scan first. A link anywhere refuses the delete and leaves every name.
    if tree_contains_link(dir)? {
        return Err(Fail::Link);
    }
    for name in list_names(dir)? {
        let child = component(&name)?;
        match kind_at(dir, &child)? {
            Kind::Missing => {}
            Kind::Link => return Err(Fail::Link),
            Kind::File => unlink_name(dir, &child, false)?,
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
    not_reparse(&file)?;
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
    // Deletion looks the name up on the open handle. `FindFirstFileW` has
    // no file id, so a path listing is not a fallback here.
    for (found, listed) in entries_of(dir, dir_path)? {
        if found == name {
            return Ok(listed);
        }
    }
    Ok(Listed::Missing)
}

#[cfg(windows)]
fn descend_windows(dir: &File, dir_path: &Path, name: &std::ffi::OsStr) -> Result<File, Fail> {
    match listed_at(dir, dir_path, name)? {
        Listed::Link => Err(Fail::Link),
        Listed::Dir { id } => {
            let file = reopen_listed(dir, dir_path, name, id, true)?;
            not_reparse(&file)?;
            Ok(file)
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
        let err = io::Error::last_os_error();
        // ERROR_DIR_NOT_EMPTY. Any other failure stays a failure.
        if err.raw_os_error() == Some(145) {
            Err(Fail::NotEmpty)
        } else {
            Err(Fail::Unreadable)
        }
    } else {
        Ok(())
    }
}

/// Delete one name through a handle opened by its file id. A missing id is
/// not a path delete.
#[cfg(windows)]
fn delete_named(
    dir: &File,
    _dir_path: &Path,
    name: &std::ffi::OsStr,
    id: Option<u64>,
) -> Result<(), Fail> {
    use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_READ_ATTRIBUTES};
    if name == ".." || name == "." {
        return Err(Fail::Unreadable);
    }
    let Some(id) = id else {
        return Err(Fail::Unreadable);
    };
    let file =
        open_id_access(dir, id, DELETE | FILE_READ_ATTRIBUTES).map_err(|_| Fail::Unreadable)?;
    not_reparse(&file)?;
    dispose_handle(&file)
}

#[cfg(windows)]
fn entries_of(dir: &File, _dir_path: &Path) -> Result<Vec<(std::ffi::OsString, Listed)>, Fail> {
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::ERROR_MORE_DATA;
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdBothDirectoryInfo, GetFileInformationByHandleEx, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_ID_BOTH_DIR_INFO,
    };
    let mut cap = 64 * 1024usize;
    let buf = loop {
        let mut buf = vec![0u8; cap];
        let ok = unsafe {
            GetFileInformationByHandleEx(
                dir.as_raw_handle(),
                FileIdBothDirectoryInfo,
                buf.as_mut_ptr().cast(),
                cap as u32,
            )
        };
        if ok != 0 {
            break buf;
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(ERROR_MORE_DATA as i32) && cap < 8 * 1024 * 1024 {
            cap = cap.saturating_mul(2);
            continue;
        }
        return Err(Fail::Unreadable);
    };
    let mut names = Vec::new();
    let mut offset = 0usize;
    while offset + std::mem::size_of::<FILE_ID_BOTH_DIR_INFO>() <= buf.len() {
        let entry = unsafe { &*buf.as_ptr().add(offset).cast::<FILE_ID_BOTH_DIR_INFO>() };
        let chars = (entry.FileNameLength as usize) / 2;
        let written = unsafe { std::slice::from_raw_parts(entry.FileName.as_ptr(), chars) };
        let name = std::ffi::OsString::from_wide(written);
        if name != "." && name != ".." {
            let id = if entry.FileId == 0 {
                None
            } else {
                Some(entry.FileId as u64)
            };
            let listed = if (entry.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
                Listed::Link
            } else if (entry.FileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0 {
                Listed::Dir { id }
            } else {
                Listed::File { id }
            };
            names.push((name, listed));
        }
        let next = entry.NextEntryOffset as usize;
        if next == 0 {
            break;
        }
        offset = offset.saturating_add(next);
    }
    Ok(names)
}

/// True when any directory entry, at any depth, is a link. Nothing is deleted.
#[cfg(windows)]
fn tree_contains_link(dir: &File, dir_path: &Path) -> Result<bool, Fail> {
    for (name, listed) in entries_of(dir, dir_path)? {
        match listed {
            Listed::Link => return Ok(true),
            Listed::Dir { id } => {
                let child = reopen_listed(dir, dir_path, &name, id, true)?;
                not_reparse(&child)?;
                if tree_contains_link(&child, &dir_path.join(&name))? {
                    return Ok(true);
                }
            }
            Listed::Missing | Listed::File { .. } => {}
        }
    }
    Ok(false)
}

#[cfg(windows)]
fn clear_windows(dir: &File, dir_path: &Path) -> Result<(), Fail> {
    // A link found halfway used to stop after earlier siblings were already
    // gone. The whole tree is scanned first. A link refuses the delete and
    // leaves every name in place.
    if tree_contains_link(dir, dir_path)? {
        return Err(Fail::Link);
    }
    for (name, listed) in entries_of(dir, dir_path)? {
        match listed {
            Listed::Missing | Listed::Link => return Err(Fail::Link),
            Listed::File { id } => delete_named(dir, dir_path, &name, id)?,
            Listed::Dir { id } => {
                let child = reopen_listed(dir, dir_path, &name, id, true)?;
                not_reparse(&child)?;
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
            not_reparse(&child)?;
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
            // Only a not-empty directory is left in place. Access errors and
            // a missing id stay errors even when the directory has children.
            Err(Fail::NotEmpty) => Ok(false),
            Err(other) => Err(other),
        },
    }
}
