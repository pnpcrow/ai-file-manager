//! A scan overwrite that already passed the pin check writes through the pin
//! directory handle opened at that check.
//!
//! The copy does not look the destination path up from the root again.
//! On Unix each component is `openat`/`fstatat`/`renameat` with `O_NOFOLLOW`.
//! On Windows the pin handle is listed (`FileIdExtdDirectoryInfo`). A rename
//! or a delete opens that name again with `NtCreateFile` relative to the
//! parent and refuses the call when the 128-bit file id changed.
//! `OpenFileById` is not used for those calls: rename and disposition
//! on that handle return `STATUS_INVALID_PARAMETER`. A directory the
//! id call cannot list is read with `FindFirstFileW` only after
//! `OPEN_REPARSE_POINT` shows that path is still the same handle and is not a
//! reparse point. Nothing here calls `canonicalize`, `read_link`, or
//! `GetFinalPathNameByHandle`.

use crate::fs_engine::CopyReport;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// `FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | FILE_TRAVERSE | SYNCHRONIZE`.
///
/// Ancestor directories are opened with this mask and nothing else. `C:\`
/// denies `FILE_ADD_FILE` and `FILE_DELETE_CHILD`. `C:\Users` also denies
/// `FILE_ADD_SUBDIRECTORY`. The pin is the share mode on the handle, not
/// these access bits, so dropping the write bits here does not share the
/// directory for delete.
#[cfg(any(windows, test))]
pub(crate) const ANCESTOR_DIR_ACCESS: u32 = 0x0010_00A1;

/// Ancestor rights plus `FILE_ADD_FILE`, `FILE_ADD_SUBDIRECTORY`, and
/// `FILE_DELETE_CHILD`. Only the pin folder is opened this way: that handle
/// is the parent of every kind of write directly in the folder.
#[cfg(any(windows, test))]
pub(crate) const PIN_DIR_ACCESS: u32 = ANCESTOR_DIR_ACCESS | 0x2 | 0x4 | 0x40;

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

fn note_before_rename() {
    #[cfg(test)]
    if let Some(hook) = BEFORE_RENAME.with(|slot| slot.take()) {
        hook();
    }
}

fn note_before_create() {
    #[cfg(test)]
    if let Some(hook) = BEFORE_CREATE.with(|slot| slot.take()) {
        hook();
    }
}

/// Runs once after the overwrite id is known and before the name is opened
/// again for the rename. Tests swap that name for a different file there.
#[cfg(windows)]
fn note_before_overwrite_rename() {
    #[cfg(test)]
    if let Some(hook) = BEFORE_OVERWRITE_RENAME.with(|slot| slot.take()) {
        hook();
    }
}

/// Runs once after that reopen matched the id and before the checked object
/// is renamed. Tests swap the leaf there. The rename that follows moves the
/// open object, not whatever file is now at the leaf.
#[cfg(windows)]
fn note_after_recheck_before_rename() {
    #[cfg(test)]
    if let Some(hook) = AFTER_RECHECK_BEFORE_RENAME.with(|slot| slot.take()) {
        hook();
    }
}

/// A test asks the next mode copy to fail before the destination is truncated.
fn mode_refused() -> bool {
    #[cfg(test)]
    {
        FAIL_NEXT_MODE.with(|slot| slot.replace(false))
    }
    #[cfg(not(test))]
    {
        false
    }
}

#[cfg(test)]
thread_local! {
    static PARENT: std::cell::Cell<Option<fn()>> = const { std::cell::Cell::new(None) };
    static BEFORE_RENAME: std::cell::Cell<Option<fn()>> = const { std::cell::Cell::new(None) };
    static BEFORE_CREATE: std::cell::Cell<Option<fn()>> = const { std::cell::Cell::new(None) };
    static FAIL_NEXT_MODE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(all(test, windows))]
thread_local! {
    static BEFORE_OVERWRITE_RENAME: std::cell::Cell<Option<fn()>> =
        const { std::cell::Cell::new(None) };
    static AFTER_RECHECK_BEFORE_RENAME: std::cell::Cell<Option<fn()>> =
        const { std::cell::Cell::new(None) };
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

/// Runs once immediately before a pin rename. Tests replace a parent
/// directory with a symlink there, or create the destination name. The
/// directory handle already opened is not that path.
#[cfg(test)]
pub(crate) fn arm_before_rename(hook: fn()) {
    BEFORE_RENAME.with(|slot| slot.set(Some(hook)));
}

/// Runs once after an overwrite has checked the file id and before that
/// name is opened again under the parent handle. Tests swap in a different
/// file there. The checked handle is still open.
#[cfg(all(test, windows))]
pub(crate) fn arm_before_overwrite_rename(hook: fn()) {
    BEFORE_OVERWRITE_RENAME.with(|slot| slot.set(Some(hook)));
}

/// Runs once after the reopened name matched the checked id and before that
/// object is moved aside. Tests swap the leaf for a different file there.
#[cfg(all(test, windows))]
pub(crate) fn arm_after_recheck_before_rename(hook: fn()) {
    AFTER_RECHECK_BEFORE_RENAME.with(|slot| slot.set(Some(hook)));
}

/// Runs once after the parent directory is open and before a new file is
/// created in it. Tests swap an ancestor for a link there.
#[cfg(test)]
pub(crate) fn arm_before_create(hook: fn()) {
    BEFORE_CREATE.with(|slot| slot.set(Some(hook)));
}

/// The next copy fails while applying the source mode, before `set_len(0)`.
#[cfg(all(test, unix))]
pub(crate) fn arm_fail_next_mode() {
    FAIL_NEXT_MODE.with(|slot| slot.set(true));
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
    // `ENOTDIR` on others. A directory that was replaced by a regular file
    // is also `ENOTDIR`. Both mean the name is no longer the directory the
    // walk decided to enter, so both are `Fail::Link`. A file standing where
    // a directory was is a substitution, and refusing it is safer than
    // walking on.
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
    if matches!(kind, Kind::File) {
        let info = dir.stat(&name).map_err(|_| Fail::Unreadable)?;
        if !is_regular(info.st_mode) {
            return Err(Fail::Unreadable);
        }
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
    // The id is taken from a handle that stays open across the test hook and
    // the last name lookup. `renameat` then uses that directory fd. A file
    // planted at the name after the id was read is not the held file.
    let held = if exists {
        use std::os::unix::io::AsRawFd;
        let held = dir
            .open_at(name, libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .map_err(|_| Fail::Unreadable)?;
        let mut info: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: `held` is the destination file opened without following a link.
        let rc = unsafe { libc::fstat(held.as_raw_fd(), &mut info) };
        if rc != 0 || !is_regular(info.st_mode) {
            return Err(Fail::Unreadable);
        }
        Some((held, info.st_dev, info.st_ino))
    } else {
        None
    };
    note_before_rename();
    if let Some((held, dev, ino)) = &held {
        use std::os::unix::io::AsRawFd;
        let again = dir.stat(name).map_err(|_| Fail::Unreadable)?;
        let mut now: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: `held` is still the file opened before the hook.
        let rc = unsafe { libc::fstat(held.as_raw_fd(), &mut now) };
        if rc != 0
            || again.st_dev != *dev
            || again.st_ino != *ino
            || now.st_dev != *dev
            || now.st_ino != *ino
            || !is_regular(again.st_mode)
        {
            return Err(Fail::Unreadable);
        }
    }
    drop(held);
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
/// name is created with `O_EXCL` and then replaced by the source, so a
/// name that appeared after the missing check is not overwritten. On Unix
/// other than Linux the empty file is visible until `renameat` replaces it.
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
        // Replace the empty file this call just created. This is not an
        // exchange: `renameat` unlinks that empty inode. A name that appears
        // after the missing check and before this `O_EXCL` makes `O_EXCL`
        // fail, so it is not overwritten. The empty file is visible only
        // after `O_EXCL` has succeeded and before `renameat`. A name that
        // shows up in that later window is not what `O_EXCL` rejects.
        // Linux uses `renameat2` above and does not open either window.
        let rc = unsafe { libc::renameat(from_dir, from_name.as_ptr(), to_dir, to_name.as_ptr()) };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        let _ = unsafe { libc::unlinkat(to_dir, to_name.as_ptr(), 0) };
        Err(err)
    }
}

/// `Ok(true)` when the final component is a symlink. A symlink in an
/// ancestor is `Err(Fail::Link)`: the walk does not follow it. Refusing
/// the ancestor is stricter than reporting only the final component.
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
    let mut input = open_source(source).map_err(|err| copy_err(source, dest, err))?;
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
    let meta = input
        .metadata()
        .map_err(|err| copy_err(source, dest, err))?;
    let mut write_body = |out: &mut File| -> Result<(), Fail> {
        apply_copied_mode(out, &meta, source, dest)?;
        if let Some(bytes) = &buffered {
            out.write_all(bytes)
                .map_err(|err| copy_err(source, dest, err))?;
        } else {
            io::copy(&mut input, out).map_err(|err| copy_err(source, dest, err))?;
        }
        if let Ok(modified) = meta.modified() {
            out.set_modified(modified)
                .map_err(|err| copy_err(source, dest, err))?;
        }
        out.sync_all().map_err(|err| copy_err(source, dest, err))
    };
    if exists {
        let before = dir.stat(name).map_err(|_| Fail::Unreadable)?;
        if !is_regular(before.st_mode) {
            return Err(Fail::Unreadable);
        }
        return replace_regular(dir, name, before.st_dev, before.st_ino, write_body);
    }
    let mut out = dir
        .open_at(
            name,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
        .map_err(|err| {
            if err.raw_os_error() == Some(libc::ELOOP) {
                Fail::Link
            } else {
                copy_err(source, dest, err)
            }
        })?;
    if let Err(err) = write_body(&mut out) {
        drop(out);
        return Err(unlink_temp(dir, name, err));
    }
    Ok(())
}

#[cfg(unix)]
fn is_regular(mode: libc::mode_t) -> bool {
    mode & libc::S_IFMT == libc::S_IFREG
}

#[cfg(unix)]
fn open_source(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)?;
    let kind = file.metadata()?.file_type();
    if kind.is_fifo() || kind.is_char_device() || kind.is_block_device() || kind.is_socket() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "refused a special file",
        ));
    }
    if !kind.is_file() {
        return Err(io::Error::other("not a file"));
    }
    Ok(file)
}

/// Writes a new file in `dir` and renames it over `name` only when that name
/// is still the regular file `dev`/`ino` named.
#[cfg(unix)]
fn replace_regular(
    dir: &Dir,
    name: &std::ffi::CStr,
    dev: libc::dev_t,
    ino: libc::ino_t,
    write: impl FnOnce(&mut File) -> Result<(), Fail>,
) -> Result<(), Fail> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".aifm-pin-{}-{seq}", std::process::id());
    let tmp = std::ffi::CString::new(tmp_name).map_err(|_| Fail::Unreadable)?;
    let mut out = dir
        .open_at(
            &tmp,
            libc::O_CREAT | libc::O_EXCL | libc::O_WRONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
        .map_err(|_| Fail::Unreadable)?;
    if let Err(err) = write(&mut out) {
        drop(out);
        return Err(unlink_temp(dir, &tmp, err));
    }
    drop(out);
    let again = match dir.stat(name) {
        Ok(info) => info,
        Err(err) => {
            return Err(unlink_temp(
                dir,
                &tmp,
                copy_err(Path::new("."), Path::new("."), err),
            ))
        }
    };
    if again.st_dev != dev || again.st_ino != ino || !is_regular(again.st_mode) {
        return Err(unlink_temp(dir, &tmp, Fail::Unreadable));
    }
    // SAFETY: both names are one component of `dir`. The rename replaces the
    // directory entry and does not write the previous inode.
    let rc = unsafe { libc::renameat(dir.fd(), tmp.as_ptr(), dir.fd(), name.as_ptr()) };
    if rc != 0 {
        return Err(unlink_temp(
            dir,
            &tmp,
            copy_err(Path::new("."), Path::new("."), io::Error::last_os_error()),
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn unlink_temp(dir: &Dir, name: &std::ffi::CStr, err: Fail) -> Fail {
    // SAFETY: `name` is the temporary component this call created.
    let rc = unsafe { libc::unlinkat(dir.fd(), name.as_ptr(), 0) };
    if rc == 0 {
        err
    } else {
        let remove = io::Error::last_os_error();
        copy_err(
            Path::new("."),
            Path::new("."),
            io::Error::other(format!("{err:?}; {remove}")),
        )
    }
}

/// The mode comes from the handle already open. A failure is the copy's
/// failure. `fs::metadata` would look the path up again.
#[cfg(unix)]
fn apply_copied_mode(
    out: &File,
    meta: &std::fs::Metadata,
    source: &Path,
    dest: &Path,
) -> Result<(), Fail> {
    if mode_refused() {
        return Err(copy_err(source, dest, io::Error::other("mode refused")));
    }
    out.set_permissions(meta.permissions())
        .map_err(|err| copy_err(source, dest, err))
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
    open_directory_with(path, PIN_DIR_ACCESS)
}

#[cfg(windows)]
fn open_directory_with(path: &Path, access: u32) -> Result<File, Fail> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let file = fs::OpenOptions::new()
        .access_mode(access)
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

/// Create `name` as a child of the open directory. The name is relative to
/// that handle, so a junction that replaced an ancestor of the path is not
/// followed. The mask includes `FILE_READ_ATTRIBUTES` because `not_reparse`
/// queries the new handle.
#[cfg(windows)]
fn create_under(parent: &File, name: &std::ffi::OsStr) -> io::Result<File> {
    nt_open_relative(
        parent,
        name,
        crate::nofollow::NT_FILE_WRITE_ACCESS,
        2, // FILE_CREATE
        0x80,
        64 | 0x0020_0000 | 32, // NON_DIRECTORY | OPEN_REPARSE_POINT | SYNCHRONOUS
    )
}

/// Open `parent` by walking each component from its drive root. A reparse
/// point on the way is [`Fail::Link`]. A path with no drive root is
/// [`Fail::Unreadable`] so the caller can use the path it already checked.
#[cfg(windows)]
fn open_parent_by_handle(parent: &Path, write: u32) -> Result<File, Fail> {
    let mut root = PathBuf::new();
    let mut names = Vec::new();
    for comp in parent.components() {
        match comp {
            std::path::Component::Prefix(_) | std::path::Component::RootDir => root.push(comp),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => return Err(Fail::Unreadable),
            std::path::Component::Normal(name) => names.push(name.to_os_string()),
        }
    }
    if root.as_os_str().is_empty() {
        return Err(Fail::Unreadable);
    }
    // The drive root and every directory above the last one are ancestors.
    // Write bits are requested only for the directory that will gain the name.
    if names.is_empty() {
        return open_directory_with(&root, ANCESTOR_DIR_ACCESS | write);
    }
    let mut dir = open_directory_with(&root, ANCESTOR_DIR_ACCESS)?;
    for (index, name) in names.iter().enumerate() {
        let last = index + 1 == names.len();
        let access = ANCESTOR_DIR_ACCESS | if last { write } else { 0 };
        dir = open_child_dir(&dir, name, access)?;
    }
    Ok(dir)
}

#[cfg(windows)]
fn open_child_dir(parent: &File, name: &std::ffi::OsStr, access: u32) -> Result<File, Fail> {
    let file = nt_open_relative(
        parent,
        name,
        access,
        1, // FILE_OPEN
        0,
        1 | 0x0020_0000 | 32, // DIRECTORY | OPEN_REPARSE_POINT | SYNCHRONOUS
    )
    .map_err(|_| Fail::Unreadable)?;
    not_reparse(&file)?;
    Ok(file)
}

#[cfg(windows)]
pub(crate) fn nt_open_relative(
    parent: &File,
    name: &std::ffi::OsStr,
    access: u32,
    disposition: u32,
    attributes: u32,
    options: u32,
) -> io::Result<File> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use windows_sys::Win32::Foundation::{HANDLE, UNICODE_STRING};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
    #[repr(C)]
    struct ObjectAttributes {
        length: u32,
        root: HANDLE,
        object_name: *const UNICODE_STRING,
        attributes: u32,
        security: *const core::ffi::c_void,
        qos: *const core::ffi::c_void,
    }
    #[link(name = "ntdll")]
    extern "system" {
        fn NtCreateFile(
            handle: *mut HANDLE,
            access: u32,
            attributes: *const ObjectAttributes,
            io: *mut IO_STATUS_BLOCK,
            allocation: *const i64,
            file_attributes: u32,
            share: u32,
            disposition: u32,
            options: u32,
            ea: *const core::ffi::c_void,
            ea_length: u32,
        ) -> i32;
    }
    let wide: Vec<u16> = name.encode_wide().collect();
    if wide.len() > (u16::MAX as usize) / 2 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "name"));
    }
    let unicode = UNICODE_STRING {
        Length: (wide.len() * 2) as u16,
        MaximumLength: (wide.len() * 2) as u16,
        Buffer: wide.as_ptr().cast_mut(),
    };
    let object = ObjectAttributes {
        length: std::mem::size_of::<ObjectAttributes>() as u32,
        root: parent.as_raw_handle(),
        object_name: &unicode,
        attributes: 0x40, // OBJ_CASE_INSENSITIVE
        security: std::ptr::null(),
        qos: std::ptr::null(),
    };
    let mut handle = std::ptr::null_mut();
    let mut io_status = IO_STATUS_BLOCK {
        Anonymous: unsafe { std::mem::zeroed() },
        Information: 0,
    };
    // SAFETY: `object` points at `unicode`, which points at `wide`. Both live
    // for this call. A non-negative status returns a handle this `File` owns.
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            access,
            &object,
            &mut io_status,
            std::ptr::null(),
            attributes,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            disposition,
            options,
            std::ptr::null(),
            0,
        )
    };
    if status < 0 || handle.is_null() {
        if !handle.is_null() {
            use windows_sys::Win32::Foundation::CloseHandle;
            unsafe {
                CloseHandle(handle);
            }
        }
        return Err(if status < 0 {
            ntstatus_error(status)
        } else {
            io::Error::from_raw_os_error(status)
        });
    }
    Ok(unsafe { File::from_raw_handle(handle) })
}

/// Win32 `io::Error` for an NTSTATUS. `from_raw_os_error` on the status
/// itself prints `FormatMessageW() returned error 317`.
#[cfg(windows)]
fn ntstatus_error(status: i32) -> io::Error {
    #[link(name = "ntdll")]
    extern "system" {
        fn RtlNtStatusToDosError(status: i32) -> u32;
    }
    // SAFETY: `status` is the NTSTATUS from the call that just failed.
    // The function returns the corresponding Win32 code.
    let code = unsafe { RtlNtStatusToDosError(status) } as i32;
    io::Error::from_raw_os_error(code)
}

/// 16-byte file id from `FILE_ID_128`.
///
/// MS-FSCC 2.1.10 reserves an all-zero id and an all-ones (`0xFF`) id.
/// A 64-bit id of all ones is the same sentinel when the high 8 bytes are
/// zero, which is how `FileIdBothDirectoryInfo` stores `u64::MAX`.
/// [`FileId::nonzero`] stores these as `None`. A raw sentinel can still reach
/// [`reopen_checked`], which refuses it before `NtCreateFile`.
#[cfg(windows)]
#[derive(Clone, Copy, PartialEq, Eq)]
struct FileId([u8; 16]);

#[cfg(windows)]
impl FileId {
    fn nonzero(bytes: [u8; 16]) -> Option<Self> {
        let id = Self(bytes);
        if id.is_sentinel() {
            None
        } else {
            Some(id)
        }
    }

    #[cfg(test)]
    fn raw(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    /// All-zero, all-ones, and a 64-bit all-ones id in the low 8 bytes.
    fn is_sentinel(self) -> bool {
        self.0 == [0; 16]
            || self.0 == [0xff; 16]
            || (self.0[..8] == [0xff; 8] && self.0[8..] == [0; 8])
    }

    fn bytes(self) -> [u8; 16] {
        self.0
    }
}

/// `FileIdInfo` for an open handle. `Ok(None)` is a sentinel id, which is
/// not an identity. A failed query is `Err` and the caller refuses.
#[cfg(windows)]
fn file_id(file: &File) -> io::Result<Option<FileId>> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdInfo, GetFileInformationByHandleEx, FILE_ID_INFO,
    };
    let mut info = FILE_ID_INFO {
        VolumeSerialNumber: 0,
        FileId: windows_sys::Win32::Storage::FileSystem::FILE_ID_128 {
            Identifier: [0; 16],
        },
    };
    // SAFETY: `info` is writable for its own size. The call only writes it.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&mut info as *mut FILE_ID_INFO).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(FileId::nonzero(info.FileId.Identifier))
}

#[cfg(windows)]
enum Listed {
    Missing,
    Link,
    File { id: Option<FileId> },
    Dir { id: Option<FileId> },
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
                let Some(id) = id else {
                    return Err(Fail::Unreadable);
                };
                // The check handle stays open across the rename. It was opened
                // with `FILE_SHARE_DELETE`, so the source can replace the name.
                // After the hook the name is listed again and compared with
                // this handle's id. A planted file is not the one we rename.
                let checked = reopen_for_rename(&dir, &final_name, false, id)?;
                note_before_rename();
                let still = file_id(&checked).map_err(|_| Fail::Unreadable)?;
                let named = lookup(&dir, &dir_path, &final_name)?;
                let same = matches!(named, Listed::File { id: Some(found) } if still == Some(found) && found == id);
                if !same {
                    drop(checked);
                    return Err(Fail::Unreadable);
                }
                let renamed = rename_into(&dir, &final_name, source, &held.dest, true);
                drop(checked);
                renamed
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
        Err(ListErr::Bad) => Err(Fail::Unreadable),
    }
}

#[cfg(windows)]
enum ListErr {
    /// The handle query is not usable. The caller lists the same directory
    /// by name only after the no-follow open still matches this handle.
    Again,
    /// A directory record's name ran past the buffer.
    Bad,
}

#[cfg(windows)]
fn list_handle(dir: &File, name: &std::ffi::OsStr) -> Result<Listed, ListErr> {
    let entries = query_id_extd(dir).map_err(|err| match err {
        QueryErr::Again | QueryErr::Unsupported => ListErr::Again,
        QueryErr::Bad => ListErr::Bad,
    })?;
    for (found, listed) in entries {
        if names_eq_os(&found, name) {
            return Ok(listed);
        }
    }
    Ok(Listed::Missing)
}

#[cfg(windows)]
fn names_eq_os(left: &std::ffi::OsStr, right: &std::ffi::OsStr) -> bool {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = left.encode_wide().collect();
    names_eq(&wide, right)
}

#[cfg(windows)]
enum QueryErr {
    Again,
    Bad,
    Unsupported,
}

#[cfg(windows)]
enum ScanErr {
    Grow,
    Bad,
    Os,
    /// The information class is not implemented. The 64-bit listing is safe
    /// only as a fallback: its id is the low 8 bytes, so it is not used once
    /// `FileIdExtdDirectoryInfo` has returned a record.
    Unsupported,
}

/// One full listing. Each call opens a new handle (or restarts the scan),
/// so a previous listing on `dir` does not leave the cursor at the end.
/// `ERROR_NO_MORE_FILES` ends the list. `ERROR_MORE_DATA` retries from the
/// start on a new handle with a larger buffer.
#[cfg(windows)]
fn query_id_extd(dir: &File) -> Result<Vec<(std::ffi::OsString, Listed)>, QueryErr> {
    match query_class(dir, true) {
        // Wine rejects `FileIdExtdDirectoryInfo` with error 87. Windows NTFS
        // and ReFS accept it. The 64-bit class is used only then, and its id
        // is stored in the low 8 bytes so it still matches `FileIdInfo`.
        Err(QueryErr::Unsupported) => match query_class(dir, false) {
            Err(QueryErr::Unsupported) => Err(QueryErr::Again),
            other => other,
        },
        other => other,
    }
}

#[cfg(windows)]
fn query_class(dir: &File, extended: bool) -> Result<Vec<(std::ffi::OsString, Listed)>, QueryErr> {
    let mut cap = 64 * 1024usize;
    for _ in 0..8 {
        let (scan, restart) = scan_handle(dir).map_err(|_| QueryErr::Again)?;
        match read_one_scan(&scan, cap, restart, extended) {
            Ok(names) => return Ok(names),
            Err(ScanErr::Grow) => {
                cap = cap.saturating_mul(2);
                if cap > 8 * 1024 * 1024 {
                    return Err(QueryErr::Again);
                }
            }
            Err(ScanErr::Bad) => return Err(QueryErr::Bad),
            Err(ScanErr::Unsupported) => return Err(QueryErr::Unsupported),
            Err(ScanErr::Os) => return Err(QueryErr::Again),
        }
    }
    Err(QueryErr::Again)
}

/// A new handle starts at the first name. When the directory has no id, the
/// duplicate shares the cursor, so the first call uses the restart class.
#[cfg(windows)]
fn scan_handle(dir: &File) -> io::Result<(File, bool)> {
    if let Some(id) = file_id(dir).ok().flatten() {
        if let Ok(fresh) = open_id(dir, id, true) {
            return Ok((fresh, false));
        }
    }
    Ok((dup_file(dir)?, true))
}

#[cfg(windows)]
fn read_one_scan(
    dir: &File,
    cap: usize,
    restart: bool,
    extended: bool,
) -> Result<Vec<(std::ffi::OsString, Listed)>, ScanErr> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{
        ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_NOT_SUPPORTED,
        ERROR_NO_MORE_FILES,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdBothDirectoryInfo, FileIdBothDirectoryRestartInfo, FileIdExtdDirectoryInfo,
        FileIdExtdDirectoryRestartInfo, GetFileInformationByHandleEx,
    };
    let mut names = Vec::new();
    let mut class = match (extended, restart) {
        (true, true) => FileIdExtdDirectoryRestartInfo,
        (true, false) => FileIdExtdDirectoryInfo,
        (false, true) => FileIdBothDirectoryRestartInfo,
        (false, false) => FileIdBothDirectoryInfo,
    };
    for _ in 0..1024 {
        let mut buf = vec![0u8; cap];
        // SAFETY: `buf` is writable for `cap` bytes. On success it holds
        // directory records for `class`. On failure it is discarded.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                dir.as_raw_handle(),
                class,
                buf.as_mut_ptr().cast(),
                cap as u32,
            )
        };
        if ok == 0 {
            let code = io::Error::last_os_error().raw_os_error();
            if code == Some(ERROR_NO_MORE_FILES as i32) {
                return Ok(names);
            }
            if code == Some(ERROR_MORE_DATA as i32) {
                return Err(ScanErr::Grow);
            }
            if names.is_empty()
                && matches!(
                    code,
                    Some(c)
                        if c == ERROR_INVALID_PARAMETER as i32
                            || c == ERROR_NOT_SUPPORTED as i32
                            || c == ERROR_INVALID_FUNCTION as i32
                )
            {
                return Err(ScanErr::Unsupported);
            }
            return Err(ScanErr::Os);
        }
        let count = if extended {
            parse_id_extd(&buf, &mut names)
        } else {
            parse_id_both(&buf, &mut names)
        }
        .map_err(|_| ScanErr::Bad)?;
        if count == 0 {
            return Err(ScanErr::Bad);
        }
        class = if extended {
            FileIdExtdDirectoryInfo
        } else {
            FileIdBothDirectoryInfo
        };
    }
    Err(ScanErr::Os)
}

/// Append every record in one buffer. The name must lie inside `buf`.
/// A sentinel `FILE_ID_128` (all zero or all `0xFF`) is stored as `None`.
#[cfg(windows)]
fn parse_id_extd(buf: &[u8], names: &mut Vec<(std::ffi::OsString, Listed)>) -> Result<usize, ()> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ID_EXTD_DIR_INFO,
    };
    let header = std::mem::size_of::<FILE_ID_EXTD_DIR_INFO>();
    let name_field = std::mem::offset_of!(FILE_ID_EXTD_DIR_INFO, FileName);
    let mut offset = 0usize;
    let mut count = 0usize;
    while offset
        .checked_add(header)
        .is_some_and(|end| end <= buf.len())
    {
        // SAFETY: `offset + header` is inside `buf`. The copy does not require
        // the buffer to be aligned.
        let entry = unsafe {
            buf.as_ptr()
                .add(offset)
                .cast::<FILE_ID_EXTD_DIR_INFO>()
                .read_unaligned()
        };
        let name_at = offset.checked_add(name_field).ok_or(())?;
        let name_len = entry.FileNameLength as usize;
        if name_len % 2 != 0 {
            return Err(());
        }
        let name_end = name_at.checked_add(name_len).ok_or(())?;
        if name_end > buf.len() {
            return Err(());
        }
        let ptr = unsafe { buf.as_ptr().add(name_at) };
        if ptr.align_offset(std::mem::align_of::<u16>()) != 0 {
            return Err(());
        }
        // SAFETY: `name_at..name_end` is inside `buf` and aligned for `u16`.
        let written = unsafe { std::slice::from_raw_parts(ptr.cast::<u16>(), name_len / 2) };
        let name = std::ffi::OsString::from_wide(written);
        let id = FileId::nonzero(entry.FileId.Identifier);
        let listed = if (entry.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            Listed::Link
        } else if (entry.FileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0 {
            Listed::Dir { id }
        } else {
            Listed::File { id }
        };
        names.push((name, listed));
        count += 1;
        let next = entry.NextEntryOffset as usize;
        if next == 0 {
            break;
        }
        if next < header {
            return Err(());
        }
        offset = offset.checked_add(next).ok_or(())?;
        if offset > buf.len() {
            return Err(());
        }
    }
    Ok(count)
}

/// `FileIdBothDirectoryInfo` only has a 64-bit id. It is stored in the low 8
/// bytes of a `FILE_ID_128`, which is how NTFS and `FileIdInfo` report it.
/// The high 8 bytes stay zero. An all-zero id, an all-ones 128-bit id,
/// and a 64-bit id of all ones in those low 8 bytes are `None`.
#[cfg(windows)]
fn parse_id_both(buf: &[u8], names: &mut Vec<(std::ffi::OsString, Listed)>) -> Result<usize, ()> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ID_BOTH_DIR_INFO,
    };
    let header = std::mem::size_of::<FILE_ID_BOTH_DIR_INFO>();
    let name_field = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
    let mut offset = 0usize;
    let mut count = 0usize;
    while offset
        .checked_add(header)
        .is_some_and(|end| end <= buf.len())
    {
        // SAFETY: `offset + header` is inside `buf`. The copy does not require
        // the buffer to be aligned.
        let entry = unsafe {
            buf.as_ptr()
                .add(offset)
                .cast::<FILE_ID_BOTH_DIR_INFO>()
                .read_unaligned()
        };
        let name_at = offset.checked_add(name_field).ok_or(())?;
        let name_len = entry.FileNameLength as usize;
        if name_len % 2 != 0 {
            return Err(());
        }
        let name_end = name_at.checked_add(name_len).ok_or(())?;
        if name_end > buf.len() {
            return Err(());
        }
        let ptr = unsafe { buf.as_ptr().add(name_at) };
        if ptr.align_offset(std::mem::align_of::<u16>()) != 0 {
            return Err(());
        }
        // SAFETY: `name_at..name_end` is inside `buf` and aligned for `u16`.
        let written = unsafe { std::slice::from_raw_parts(ptr.cast::<u16>(), name_len / 2) };
        let name = std::ffi::OsString::from_wide(written);
        let mut bytes = [0u8; 16];
        bytes[..8].copy_from_slice(&(entry.FileId as u64).to_le_bytes());
        let id = FileId::nonzero(bytes);
        let listed = if (entry.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            Listed::Link
        } else if (entry.FileAttributes & FILE_ATTRIBUTE_DIRECTORY) != 0 {
            Listed::Dir { id }
        } else {
            Listed::File { id }
        };
        names.push((name, listed));
        count += 1;
        let next = entry.NextEntryOffset as usize;
        if next == 0 {
            break;
        }
        if next < header {
            return Err(());
        }
        offset = offset.checked_add(next).ok_or(())?;
        if offset > buf.len() {
            return Err(());
        }
    }
    Ok(count)
}

#[cfg(all(test, windows))]
pub(crate) fn directory_record_past_the_buffer_is_rejected() -> bool {
    use windows_sys::Win32::Storage::FileSystem::FILE_ID_EXTD_DIR_INFO;
    let mut buf = vec![0u8; std::mem::size_of::<FILE_ID_EXTD_DIR_INFO>()];
    let at = std::mem::offset_of!(FILE_ID_EXTD_DIR_INFO, FileNameLength);
    buf[at..at + 4].copy_from_slice(&100u32.to_ne_bytes());
    let mut names = Vec::new();
    parse_id_extd(&buf, &mut names).is_err()
}

/// A directory record whose file id is zero is not opened or deleted by path.
/// Removing the zero-id refusal, or opening that name from `parent`, makes
/// this false.
#[cfg(all(test, windows))]
pub(crate) fn directory_without_a_file_id_is_not_opened_by_path() -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ID_EXTD_DIR_INFO,
    };
    let name = std::ffi::OsStr::new("box");
    let wide: Vec<u16> = name.encode_wide().collect();
    let name_field = std::mem::offset_of!(FILE_ID_EXTD_DIR_INFO, FileName);
    // `size_of` includes the trailing padding after `FileName: [u16; 1]`.
    // A buffer of exactly the name can be shorter than that padding, so the
    // parser would not enter the record. A real query buffer is the full
    // capacity and is zero past the name. The synthetic record has to be at
    // least as long as the struct the parser reads. A zeroed `FileId` is
    // sixteen zero bytes, which is not an id.
    let mut buf =
        vec![0u8; (name_field + wide.len() * 2).max(std::mem::size_of::<FILE_ID_EXTD_DIR_INFO>())];
    let attr_at = std::mem::offset_of!(FILE_ID_EXTD_DIR_INFO, FileAttributes);
    buf[attr_at..attr_at + 4].copy_from_slice(&FILE_ATTRIBUTE_DIRECTORY.to_ne_bytes());
    let len_at = std::mem::offset_of!(FILE_ID_EXTD_DIR_INFO, FileNameLength);
    buf[len_at..len_at + 4].copy_from_slice(&((wide.len() * 2) as u32).to_ne_bytes());
    for (index, unit) in wide.iter().enumerate() {
        let at = name_field + index * 2;
        buf[at..at + 2].copy_from_slice(&unit.to_ne_bytes());
    }
    let mut names = Vec::new();
    if parse_id_extd(&buf, &mut names).is_err() {
        return false;
    }
    if !matches!(
        names.iter().find(|(found, _)| found == name),
        Some((_, Listed::Dir { id: None }))
    ) {
        return false;
    }
    let Ok(tmp) = tempfile::tempdir() else {
        return false;
    };
    let parent = tmp.path().join("parent");
    let child = parent.join("box");
    if fs::create_dir_all(child.join("keep")).is_err() {
        return false;
    }
    if fs::write(child.join("keep.txt"), b"keep").is_err() {
        return false;
    }
    let Ok(dir) = open_directory(&parent) else {
        return false;
    };
    if reopen_listed(&dir, &parent, name, None, true).is_ok() {
        return false;
    }
    if delete_named(&dir, &parent, name, None, true).is_ok() {
        return false;
    }
    fs::read(child.join("keep.txt")).ok().as_deref() == Some(b"keep".as_slice())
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
    let opened = open_directory_with(dir_path, ANCESTOR_DIR_ACCESS)?;
    not_reparse(&opened)?;
    match (file_id(dir), file_id(&opened)) {
        (Ok(Some(held)), Ok(Some(now))) if held == now => {}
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
    id: Option<FileId>,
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
    let access = if directory {
        ANCESTOR_DIR_ACCESS
    } else {
        use windows_sys::Win32::Storage::FileSystem::{FILE_GENERIC_READ, FILE_GENERIC_WRITE};
        FILE_GENERIC_READ | FILE_GENERIC_WRITE
    };
    reopen_id(parent, name, id, access)
}

/// Open the listed id. `access` is the mask for this object. A directory
/// walk passes [`ANCESTOR_DIR_ACCESS`]. The directory that will gain a child
/// also passes the one write bit that operation needs.
#[cfg(windows)]
fn reopen_id(parent: &File, name: &std::ffi::OsStr, id: FileId, access: u32) -> Result<File, Fail> {
    if name == ".." || name == "." {
        return Err(Fail::Unreadable);
    }
    let file = open_id_access(parent, id, access).map_err(|_| Fail::Unreadable)?;
    not_reparse(&file)?;
    Ok(file)
}

#[cfg(windows)]
fn open_id(hint: &File, id: FileId, directory: bool) -> io::Result<File> {
    use windows_sys::Win32::Storage::FileSystem::{FILE_GENERIC_READ, FILE_GENERIC_WRITE};
    // Walking a directory does not ask for add or delete-child. Those bits
    // are refused on `C:\` and `C:\Users`. A rename does not use this handle.
    let access = if directory {
        ANCESTOR_DIR_ACCESS
    } else {
        FILE_GENERIC_READ | FILE_GENERIC_WRITE
    };
    open_id_access(hint, id, access)
}

#[cfg(windows)]
fn open_id_access(hint: &File, id: FileId, access: u32) -> io::Result<File> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        ExtendedFileIdType, OpenFileById, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_ID_128, FILE_ID_DESCRIPTOR, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    // The 64-bit `FileId` arm drops the high half. ReFS can reuse that half
    // across two files, so the open uses the 128-bit extended id.
    if id.is_sentinel() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "sentinel file id",
        ));
    }
    let mut desc: FILE_ID_DESCRIPTOR = unsafe { std::mem::zeroed() };
    desc.dwSize = std::mem::size_of::<FILE_ID_DESCRIPTOR>() as u32;
    desc.Type = ExtendedFileIdType;
    desc.Anonymous.ExtendedFileId = FILE_ID_128 {
        Identifier: id.bytes(),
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
fn copy_over(
    parent: &File,
    parent_path: &Path,
    name: &std::ffi::OsStr,
    id: Option<FileId>,
    source: &Path,
    dest: &Path,
) -> Result<(), Fail> {
    let out = if let Some(id) = id {
        // Rename and disposition on an `OpenFileById` handle return
        // `STATUS_INVALID_PARAMETER`. Length and attribute updates are
        // set-info on this handle too, so the overwrite is the same
        // relative open. A sentinel or a different id is `Unreadable`.
        // The open itself failing (access denied, sharing violation)
        // stays a copy error.
        match reopen_checked(
            parent,
            name,
            false,
            id,
            crate::nofollow::NT_FILE_WRITE_ACCESS,
        ) {
            Ok(file) => file,
            Err(ReopenError::Fail(fail)) => return Err(fail),
            Err(ReopenError::Io(err)) => return Err(copy_err(source, dest, err)),
        }
    } else {
        reopen_listed(parent, parent_path, name, None, false)?
    };
    not_reparse(&out)?;
    write_source(source, dest, out, true)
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
        let out = file;
        write_source(source, dest, out, false)?;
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

/// Open `name` under the pinned `parent` for a rename.
///
/// The name is one component of that handle, not a full path, so a directory
/// swapped in above the handle is not followed. `expect` is the 128-bit id
/// from the listing. A different id, a sentinel id, or a failed id query
/// refuses the call and the handle is dropped. `FILE_OPEN_BY_FILE_ID` is not
/// used: rename and disposition on that handle return `STATUS_INVALID_PARAMETER`.
#[cfg(windows)]
fn reopen_for_rename(
    parent: &File,
    name: &std::ffi::OsStr,
    directory: bool,
    expect: FileId,
) -> Result<File, Fail> {
    use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_READ_ATTRIBUTES};
    // `0x00110080`: DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE.
    // Delete and rename stay `Unreadable` when the open itself fails.
    // Overwrite maps that io error to `Fail::Copy`.
    match reopen_checked(
        parent,
        name,
        directory,
        expect,
        DELETE | FILE_READ_ATTRIBUTES | 0x0010_0000,
    ) {
        Ok(file) => Ok(file),
        Err(ReopenError::Fail(fail)) => Err(fail),
        Err(ReopenError::Io(_)) => Err(Fail::Unreadable),
    }
}

/// Why [`reopen_checked`] did not return a handle.
#[cfg(windows)]
enum ReopenError {
    /// A sentinel id, a different id, a failed id query, or a link.
    Fail(Fail),
    /// `NtCreateFile` failed. The name was not opened.
    Io(io::Error),
}

/// Open one component of `parent` and keep the handle only when its
/// `FileIdInfo` matches `expect`.
///
/// `FILE_OPEN` plus `FILE_OPEN_REPARSE_POINT`. A file also gets
/// `FILE_NON_DIRECTORY_FILE` and a directory `FILE_DIRECTORY_FILE`, so a
/// swapped kind is not opened. Share mode stays the one `nt_open_relative`
/// already uses. The path is not opened from the drive root.
#[cfg(windows)]
fn reopen_checked(
    parent: &File,
    name: &std::ffi::OsStr,
    directory: bool,
    expect: FileId,
    access: u32,
) -> Result<File, ReopenError> {
    // Sentinels are refused before `NtCreateFile`. The compare below would
    // also reject them after a successful open. This return is what
    // `a_zero_file_id_is_refused_before_the_name_is_opened` locks in:
    // a parent that cannot be a relative-open root still yields
    // `Unreadable`, not the io error that open would return.
    if expect.is_sentinel() {
        return Err(ReopenError::Fail(Fail::Unreadable));
    }
    let mut options = 0x0020_0000 | 0x20; // OPEN_REPARSE_POINT | SYNCHRONOUS_IO_NONALERT
    if directory {
        options |= 1; // FILE_DIRECTORY_FILE
    } else {
        options |= 0x40; // FILE_NON_DIRECTORY_FILE
    }
    let file = nt_open_relative(parent, name, access, 1, 0, options).map_err(ReopenError::Io)?;
    let same = match file_id(&file) {
        Ok(Some(id)) => id == expect,
        Ok(None) | Err(_) => false,
    };
    if !same {
        drop(file);
        return Err(ReopenError::Fail(Fail::Unreadable));
    }
    not_reparse(&file).map_err(ReopenError::Fail)?;
    Ok(file)
}

/// `file` is already open with `DELETE`. Its new name is the single component
/// `name` of `parent`, not a path. `parent` is the directory handle, and it
/// stays the `RootDirectory` of the rename. A path-based `MoveFileExW` is not
/// used when this returns an error.
#[cfg(windows)]
fn rename_opened(
    file: &File,
    parent: &File,
    name: &std::ffi::OsStr,
    dest: &Path,
    replace: bool,
) -> Result<(), Fail> {
    rename_relative(file, parent, name, replace).map_err(|err| copy_err(dest, dest, err))
}

/// Why a checked overwrite did not replace the name.
#[cfg(windows)]
pub(crate) enum ReplaceDeny {
    /// The name under the parent is not the checked file anymore.
    Changed,
    /// The name is a reparse point. It was not followed.
    Link,
    /// The handle rename failed. The destination bytes were not written.
    Io(io::Error),
}

/// Replace `name` under `parent` with `tmp` while `verified` is still open.
///
/// The id is read from `verified`, then the first test hook runs, then `name`
/// is opened under `parent` and kept only when that id matches. The second
/// hook runs after that match. The directory entry that still has that id is
/// opened and renamed to an aside name (`replace` is false). `tmp` is then
/// placed on the leaf only when that name is free. A path rename is not used.
/// `verified` is not closed here.
#[cfg(windows)]
pub(crate) fn replace_checked_name(
    tmp: &Path,
    parent: &File,
    name: &std::ffi::OsStr,
    verified: &File,
) -> Result<(), ReplaceDeny> {
    let expect = match file_id(verified) {
        Ok(Some(id)) => id,
        Ok(None) => return Err(ReplaceDeny::Changed),
        Err(err) => return Err(ReplaceDeny::Io(err)),
    };
    note_before_overwrite_rename();
    // Held open across the hook. The rename uses a handle opened after the
    // hook: Wine keeps the path from this open and would rename that path.
    let checked = open_same_name(parent, name, expect)?;
    note_after_recheck_before_rename();
    // Wine 9 `set_fd_name` does `rename(fd->unix_name, new)` and returns
    // status 0. `unix_name` is the path stored when the handle was opened, so
    // renaming `checked` after the hook moves whatever file is now at that
    // path (observed: the aside name then held `PLANTED`). Open the directory
    // entry that still has this id, and rename that handle.
    let object = open_checked_object(&checked, parent, name, tmp)?;
    move_checked_aside(&object, parent, name, tmp)
}

/// Open the directory entry under `parent` whose file id is `checked`.
///
/// The leaf is opened first. When that entry is a different file, the other
/// names beside `tmp` are opened under `parent` until one has this id. The
/// handle is new, so the path stored for it is the name it was opened by.
/// A missing object is [`ReplaceDeny::Changed`].
#[cfg(windows)]
fn open_checked_object(
    checked: &File,
    parent: &File,
    leaf: &std::ffi::OsStr,
    tmp: &Path,
) -> Result<File, ReplaceDeny> {
    use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_READ_ATTRIBUTES};
    const ACCESS: u32 = DELETE | FILE_READ_ATTRIBUTES | 0x0010_0000;
    let expect = match file_id(checked) {
        Ok(Some(id)) => id,
        Ok(None) => return Err(ReplaceDeny::Changed),
        Err(err) => return Err(ReplaceDeny::Io(err)),
    };
    if let Some(file) = reopen_matching(parent, leaf, expect, ACCESS)? {
        return Ok(file);
    }
    let Some(dir) = tmp.parent().filter(|path| !path.as_os_str().is_empty()) else {
        return Err(ReplaceDeny::Changed);
    };
    let entries = fs::read_dir(dir).map_err(ReplaceDeny::Io)?;
    for entry in entries {
        let name = entry.map_err(ReplaceDeny::Io)?.file_name();
        if name == leaf {
            continue;
        }
        // One unreadable sibling is not this object. Keep looking.
        if let Some(file) = reopen_matching(parent, &name, expect, ACCESS)
            .ok()
            .flatten()
        {
            return Ok(file);
        }
    }
    Err(ReplaceDeny::Changed)
}

/// `Ok(None)` is a different id or a missing name. A reparse point is
/// [`ReplaceDeny::Link`]. A sharing violation is opened once more.
#[cfg(windows)]
fn reopen_matching(
    parent: &File,
    name: &std::ffi::OsStr,
    expect: FileId,
    access: u32,
) -> Result<Option<File>, ReplaceDeny> {
    match reopen_checked(parent, name, false, expect, access) {
        Ok(file) => Ok(Some(file)),
        Err(ReopenError::Fail(Fail::Link)) => Err(ReplaceDeny::Link),
        Err(ReopenError::Fail(_)) => Ok(None),
        Err(ReopenError::Io(err)) if name_missing(&err) => Ok(None),
        Err(ReopenError::Io(err)) if err.raw_os_error() == Some(32) => {
            match reopen_checked(parent, name, false, expect, access) {
                Ok(file) => Ok(Some(file)),
                Err(ReopenError::Fail(Fail::Link)) => Err(ReplaceDeny::Link),
                Err(ReopenError::Fail(_)) => Ok(None),
                Err(ReopenError::Io(err)) if name_missing(&err) => Ok(None),
                Err(ReopenError::Io(err)) => Err(ReplaceDeny::Io(err)),
            }
        }
        Err(ReopenError::Io(err)) => Err(ReplaceDeny::Io(err)),
    }
}

/// `ERROR_FILE_NOT_FOUND` (2) and `ERROR_PATH_NOT_FOUND` (3).
#[cfg(windows)]
fn name_missing(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::NotFound || matches!(err.raw_os_error(), Some(2 | 3))
}

/// Open `name` under `parent` and keep the handle only when its id is `expect`.
#[cfg(windows)]
fn open_same_name(
    parent: &File,
    name: &std::ffi::OsStr,
    expect: FileId,
) -> Result<File, ReplaceDeny> {
    use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_READ_ATTRIBUTES};
    // `DELETE | FILE_READ_ATTRIBUTES | SYNCHRONIZE`. Share mode, including
    // `FILE_SHARE_DELETE`, is the one `nt_open_relative` already sets. The
    // handle that is renamed is opened with the same access after the hook.
    const ACCESS: u32 = DELETE | FILE_READ_ATTRIBUTES | 0x0010_0000;
    match reopen_checked(parent, name, false, expect, ACCESS) {
        Ok(file) => Ok(file),
        Err(ReopenError::Fail(Fail::Link)) => Err(ReplaceDeny::Link),
        Err(ReopenError::Fail(_)) => Err(ReplaceDeny::Changed),
        Err(ReopenError::Io(err)) if err.raw_os_error() == Some(32) => {
            // A sharing violation: open once more. The share mode still
            // includes `FILE_SHARE_DELETE`.
            match reopen_checked(parent, name, false, expect, ACCESS) {
                Ok(file) => Ok(file),
                Err(ReopenError::Fail(Fail::Link)) => Err(ReplaceDeny::Link),
                Err(ReopenError::Fail(_)) => Err(ReplaceDeny::Changed),
                Err(ReopenError::Io(err)) => Err(ReplaceDeny::Io(err)),
            }
        }
        Err(ReopenError::Io(err)) => Err(ReplaceDeny::Io(err)),
    }
}

/// Move the checked object aside, then place `tmp` on `leaf` if that name is free.
///
/// `checked` stays open through both renames. The aside rename and the place
/// both use `replace = false`, so a file that appeared at `leaf` is not
/// overwritten. When the place fails, the object is moved back onto `leaf`
/// the same way. A failed restore leaves the aside path in the error. There
/// is no path rename.
#[cfg(windows)]
fn move_checked_aside(
    checked: &File,
    parent: &File,
    leaf: &std::ffi::OsStr,
    tmp: &Path,
) -> Result<(), ReplaceDeny> {
    let aside = match move_object_aside(checked, parent) {
        Ok(name) => name,
        Err(err) => return Err(ReplaceDeny::Io(refuse_handle_rename(err))),
    };
    let aside_path = sibling_path(tmp, &aside);
    match rename_handle_io(tmp, parent, leaf, false) {
        Ok(()) => {
            if let Err(err) = mark_deleted(checked) {
                // The new bytes are already at `leaf`. The old bytes are still
                // at `aside_path`. That is not a lost overwrite.
                eprintln!(
                    "aifm: could not delete the replaced file at {}: {err}",
                    aside_path.display()
                );
            }
            Ok(())
        }
        Err(place) => match rename_relative(checked, parent, leaf, false) {
            Ok(()) => Err(ReplaceDeny::Io(refuse_handle_rename(place))),
            Err(restore) => Err(ReplaceDeny::Io(aside_left(&aside_path, place, restore))),
        },
    }
}

/// Rename `file` to a new leaf of `parent`. The name does not replace anything.
#[cfg(windows)]
fn move_object_aside(file: &File, parent: &File) -> io::Result<std::ffi::OsString> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    for _ in 0..1000u32 {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = std::ffi::OsString::from(format!(".aifm-aside-{}-{n}", std::process::id()));
        match rename_relative(file, parent, &name, false) {
            Ok(()) => return Ok(name),
            Err(err) if name_taken(&err) => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::other("no aside name"))
}

#[cfg(windows)]
fn name_taken(err: &io::Error) -> bool {
    // `ERROR_ALREADY_EXISTS` (183) and `ERROR_FILE_EXISTS` (80).
    matches!(err.raw_os_error(), Some(183 | 80))
}

#[cfg(windows)]
fn sibling_path(tmp: &Path, name: &std::ffi::OsStr) -> PathBuf {
    match tmp.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.join(name),
        _ => PathBuf::from(name),
    }
}

#[cfg(windows)]
fn aside_left(aside: &Path, place: io::Error, restore: io::Error) -> io::Error {
    io::Error::other(format!(
        "refused to replace the checked file; the previous bytes are at {}: {place}; restore failed: {restore}",
        aside.display()
    ))
}

/// Mark `file` deleted when its last handle closes.
///
/// `SetFileInformationByHandle(FileDispositionInfo)` is tried first. Wine 9
/// may reject that, so `NtSetInformationFile` class 13
/// (`FileDispositionInformation`) is tried with the same one-byte flag.
#[cfg(windows)]
fn mark_deleted(file: &File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfo, SetFileInformationByHandle, FILE_DISPOSITION_INFO,
    };
    let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
    // SAFETY: `info` outlives the call. The handle stays open.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            &info as *const FILE_DISPOSITION_INFO as *const _,
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if ok != 0 {
        return Ok(());
    }
    let win = io::Error::last_os_error();
    match nt_set_rename(file, 13, &[1]) {
        Ok(()) => Ok(()),
        Err(_) => Err(win),
    }
}

#[cfg(windows)]
fn refuse_handle_rename(err: io::Error) -> io::Error {
    // `err` already includes the Win32 code (`os error 5` for access denied).
    io::Error::other(format!(
        "refused to replace the checked file while its handle is open: {err}"
    ))
}

#[cfg(windows)]
fn rename_handle_io(
    source: &Path,
    parent: &File,
    name: &std::ffi::OsStr,
    replace: bool,
) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let file = fs::OpenOptions::new()
        .access_mode(DELETE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(source)?;
    rename_relative(&file, parent, name, replace)
}

/// `FILE_RENAME_FLAG_REPLACE_IF_EXISTS` and `FILE_RENAME_FLAG_POSIX_SEMANTICS`.
#[cfg(windows)]
const RENAME_REPLACE_POSIX: u32 = 0x1 | 0x2;

/// Rename `file` onto the leaf `name` of `parent`.
///
/// `SetFileInformationByHandle(FileRenameInfoEx)` is tried first, then
/// `FileRenameInfo`, both with `RootDirectory` set to `parent`. Wine 9
/// returns error 87 for a non-null root, so the same buffer is then passed
/// to `NtSetInformationFile` (`FileRenameInformationEx`, then
/// `FileRenameInformation`). A path rename is not attempted.
#[cfg(windows)]
fn rename_relative(
    file: &File,
    parent: &File,
    name: &std::ffi::OsStr,
    replace: bool,
) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileRenameInfo, FileRenameInfoEx, FILE_RENAME_INFO,
    };

    let wide: Vec<u16> = name.encode_wide().collect();
    if wide.is_empty() || wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the rename name is not one component",
        ));
    }
    let flags = if replace { RENAME_REPLACE_POSIX } else { 0 };
    let bytes = std::mem::size_of::<FILE_RENAME_INFO>() + wide.len().saturating_mul(2);
    let mut buf = vec![0u8; bytes];
    // SAFETY: `buf` covers the header, the UTF-16 leaf, and one extra NUL
    // wchar from the struct's `FileName[1]`. `FileNameLength` excludes that
    // NUL. `parent` and `file` stay open across every call below.
    unsafe {
        let info = buf.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        (*info).Anonymous.Flags = flags;
        (*info).RootDirectory = parent.as_raw_handle();
        (*info).FileNameLength = (wide.len() * 2) as u32;
        std::ptr::copy_nonoverlapping(wide.as_ptr(), (*info).FileName.as_mut_ptr(), wide.len());
    }
    if set_rename_info(file, FileRenameInfoEx, &buf).is_ok() {
        return Ok(());
    }
    // SAFETY: `ReplaceIfExists` is the boolean form `FileRenameInfo` reads
    // from the same union as `Flags`.
    unsafe {
        (*buf.as_mut_ptr().cast::<FILE_RENAME_INFO>())
            .Anonymous
            .ReplaceIfExists = u8::from(replace);
    }
    if set_rename_info(file, FileRenameInfo, &buf).is_ok() {
        return Ok(());
    }
    // SAFETY: restore `Flags` for `FileRenameInformationEx` (class 65).
    unsafe {
        (*buf.as_mut_ptr().cast::<FILE_RENAME_INFO>())
            .Anonymous
            .Flags = flags;
    }
    let ex = nt_set_rename(file, 65, &buf);
    if ex.is_ok() {
        return Ok(());
    }
    // `FileRenameInformation` is class 10. Prefer access denied from the
    // extended class when the classic class fails for a different reason.
    match nt_set_rename(file, 10, &buf) {
        Ok(()) => Ok(()),
        Err(err) => Err(match ex {
            Err(first) if first.raw_os_error() == Some(5) => first,
            _ => err,
        }),
    }
}

#[cfg(windows)]
fn set_rename_info(file: &File, class: i32, buf: &[u8]) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::SetFileInformationByHandle;
    // SAFETY: `buf` is a `FILE_RENAME_INFO` and outlives the call.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            class,
            buf.as_ptr().cast(),
            buf.len() as u32,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(windows)]
fn nt_set_rename(file: &File, class: i32, buf: &[u8]) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
    #[link(name = "ntdll")]
    extern "system" {
        fn NtSetInformationFile(
            handle: HANDLE,
            io: *mut IO_STATUS_BLOCK,
            info: *const core::ffi::c_void,
            length: u32,
            class: i32,
        ) -> i32;
    }
    // SAFETY: `buf` is the information for `class`. A negative status is an
    // NTSTATUS and is converted to the Win32 code.
    let mut io_status = unsafe { std::mem::zeroed() };
    let status = unsafe {
        NtSetInformationFile(
            file.as_raw_handle(),
            &mut io_status,
            buf.as_ptr().cast(),
            buf.len() as u32,
            class,
        )
    };
    if status < 0 {
        Err(ntstatus_error(status))
    } else {
        Ok(())
    }
}

/// Open `path` as a directory for a rename root. A reparse point on the way
/// is [`Fail::Link`]. The last directory is opened with add-file and
/// delete-child so a child name can be replaced.
#[cfg(windows)]
pub(crate) fn open_rename_directory(path: &Path) -> Result<File, Fail> {
    use windows_sys::Win32::Storage::FileSystem::{FILE_ADD_FILE, FILE_DELETE_CHILD};
    open_parent_by_handle(path, FILE_ADD_FILE | FILE_DELETE_CHILD)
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
fn write_source(source: &Path, dest: &Path, mut out: File, replace: bool) -> Result<(), Fail> {
    let mut input = File::open(source).map_err(|err| copy_err(source, dest, err))?;
    // Same volume serial and file index, or an id that did not come back.
    // Truncating first would copy the emptied bytes back.
    let buffered = if same_or_unknown_id(&input, &out) {
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut input, &mut bytes)
            .map_err(|err| copy_err(source, dest, err))?;
        Some(bytes)
    } else {
        None
    };
    let meta = input
        .metadata()
        .map_err(|err| copy_err(source, dest, err))?;
    if mode_refused() {
        return Err(copy_err(source, dest, io::Error::other("mode refused")));
    }
    if !replace {
        out.set_permissions(meta.permissions())
            .map_err(|err| copy_err(source, dest, err))?;
        if let Some(bytes) = &buffered {
            out.write_all(bytes)
                .map_err(|err| copy_err(source, dest, err))?;
        } else {
            io::copy(&mut input, &mut out).map_err(|err| copy_err(source, dest, err))?;
        }
        if let Ok(modified) = meta.modified() {
            out.set_modified(modified)
                .map_err(|err| copy_err(source, dest, err))?;
        }
        return out.sync_all().map_err(|err| copy_err(source, dest, err));
    }
    let before = windows_file_id(&out);
    let tmp = temp_beside(dest).map_err(|err| copy_err(source, dest, err))?;
    let staged = (|| -> Result<(), Fail> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .open(&tmp)
            .map_err(|err| copy_err(source, dest, err))?;
        file.set_permissions(meta.permissions())
            .map_err(|err| copy_err(source, dest, err))?;
        if let Some(bytes) = &buffered {
            file.write_all(bytes)
                .map_err(|err| copy_err(source, dest, err))?;
        } else {
            io::copy(&mut input, &mut file).map_err(|err| copy_err(source, dest, err))?;
        }
        if let Ok(modified) = meta.modified() {
            file.set_modified(modified)
                .map_err(|err| copy_err(source, dest, err))?;
        }
        file.sync_all().map_err(|err| copy_err(source, dest, err))
    })();
    if let Err(err) = staged {
        return Err(remove_staged(&tmp, err));
    }
    if windows_file_id(&out) != before {
        return Err(remove_staged(&tmp, Fail::Unreadable));
    }
    let Some(parent_path) = dest.parent().filter(|path| !path.as_os_str().is_empty()) else {
        return Err(remove_staged(&tmp, Fail::Unreadable));
    };
    let Some(leaf) = dest.file_name() else {
        return Err(remove_staged(&tmp, Fail::Unreadable));
    };
    // The source read is finished. `out` stays open across the rename. The
    // checked object is moved aside; the leaf is not replaced by path.
    drop(input);
    let parent = match open_rename_directory(parent_path) {
        Ok(dir) => dir,
        Err(err) => return Err(remove_staged(&tmp, err)),
    };
    let replaced = replace_checked_name(&tmp, &parent, leaf, &out);
    drop(out);
    drop(parent);
    match replaced {
        Ok(()) => Ok(()),
        Err(deny) => Err(remove_staged(&tmp, deny_fail(source, dest, deny))),
    }
}

#[cfg(windows)]
fn deny_fail(source: &Path, dest: &Path, deny: ReplaceDeny) -> Fail {
    match deny {
        ReplaceDeny::Changed => Fail::Copy(CopyReport::from(format!(
            "the file changed: {}",
            dest.display()
        ))),
        ReplaceDeny::Link => Fail::Link,
        ReplaceDeny::Io(err) => copy_err(source, dest, err),
    }
}

#[cfg(windows)]
fn remove_staged(tmp: &Path, err: Fail) -> Fail {
    match fs::remove_file(tmp) {
        Ok(()) => err,
        Err(remove) if remove.kind() == io::ErrorKind::NotFound => err,
        Err(remove) => copy_err(tmp, tmp, io::Error::other(format!("{err:?}; {remove}"))),
    }
}

/// True when both handles name one file, or when either id cannot be read.
/// The id is the volume serial plus the 128-bit file id. An all-zero id is
/// not an id. The caller reads the bytes before `set_len(0)` in both cases.
#[cfg(windows)]
fn same_or_unknown_id(input: &File, out: &File) -> bool {
    match (windows_file_id(input), windows_file_id(out)) {
        (Some(src), Some(dst)) => src == dst,
        _ => true,
    }
}

#[cfg(windows)]
fn windows_file_id(file: &File) -> Option<(u64, FileId)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdInfo, GetFileInformationByHandleEx, FILE_ID_INFO,
    };
    let mut info = FILE_ID_INFO {
        VolumeSerialNumber: 0,
        FileId: windows_sys::Win32::Storage::FileSystem::FILE_ID_128 {
            Identifier: [0; 16],
        },
    };
    // SAFETY: `info` is writable for its own size. The call only writes it.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            (&mut info as *mut FILE_ID_INFO).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if ok == 0 {
        return None;
    }
    Some((
        info.VolumeSerialNumber,
        FileId::nonzero(info.FileId.Identifier)?,
    ))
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
    /// Pin copies stream through [`Self::copy_between`]. This stays for a
    /// caller that already needs the bytes.
    #[allow(dead_code)]
    pub(crate) fn read_bytes(&self, steps: &[RelStep]) -> Result<Vec<u8>, Fail> {
        let mut file = self.open_leaf(steps)?;
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut file, &mut bytes).map_err(|_| Fail::Unreadable)?;
        Ok(bytes)
    }

    /// Copy the open pin file at `from` onto `to` without holding the whole
    /// file in memory. The same inode is still read before it is truncated.
    pub(crate) fn copy_between(&self, from: &[RelStep], to: &[RelStep]) -> Result<(), Fail> {
        #[cfg(unix)]
        let mut input = self.open_leaf(from)?;
        #[cfg(windows)]
        let input = self.open_leaf(from)?;
        #[cfg(not(any(unix, windows)))]
        let input = self.open_leaf(from)?;
        #[cfg(unix)]
        {
            self.write_from_unix(to, &mut input)
        }
        #[cfg(windows)]
        {
            let mut source = self.folder.clone();
            for step in from {
                if let RelStep::Name(name) = step {
                    source.push(name);
                }
            }
            self.write_from_windows(to, input, &source)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (to, input);
            Err(Fail::Unreadable)
        }
    }

    /// Write `bytes` to the file at `steps` through the pin handle.
    #[allow(dead_code)]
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

    #[allow(dead_code)]
    fn write_bytes_unix(&self, steps: &[RelStep], bytes: &[u8]) -> Result<(), Fail> {
        let (dir, name) = self.open_parent(steps)?;
        let child = component(&name)?;
        match kind_at(&dir, &child)? {
            Kind::Link => Err(Fail::Link),
            Kind::Dir => Err(Fail::Unreadable),
            Kind::File => {
                let before = dir.stat(&child).map_err(|_| Fail::Unreadable)?;
                if !is_regular(before.st_mode) {
                    return Err(Fail::Unreadable);
                }
                replace_regular(&dir, &child, before.st_dev, before.st_ino, |out| {
                    out.write_all(bytes).map_err(|_| Fail::Unreadable)?;
                    out.sync_all().map_err(|_| Fail::Unreadable)
                })
            }
            Kind::Missing => {
                note_before_create();
                let mut out = dir
                    .open_at(
                        &child,
                        libc::O_WRONLY
                            | libc::O_CREAT
                            | libc::O_EXCL
                            | libc::O_NOFOLLOW
                            | libc::O_CLOEXEC,
                    )
                    .map_err(classify_open)?;
                out.write_all(bytes).map_err(|_| Fail::Unreadable)?;
                out.sync_all().map_err(|_| Fail::Unreadable)
            }
        }
    }

    fn write_from_unix(&self, steps: &[RelStep], input: &mut File) -> Result<(), Fail> {
        let (dir, name) = self.open_parent(steps)?;
        let child = component(&name)?;
        let exists = match kind_at(&dir, &child)? {
            Kind::Link => return Err(Fail::Link),
            Kind::Dir => return Err(Fail::Unreadable),
            Kind::File => true,
            Kind::Missing => false,
        };
        let buffered = if exists && same_or_unknown(input, &dir, &child) {
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(input, &mut bytes).map_err(|_| Fail::Unreadable)?;
            Some(bytes)
        } else {
            None
        };
        let mut write_body = |out: &mut File| -> Result<(), Fail> {
            if let Some(bytes) = &buffered {
                out.write_all(bytes).map_err(|_| Fail::Unreadable)?;
            } else {
                std::io::copy(input, out).map_err(|_| Fail::Unreadable)?;
            }
            out.sync_all().map_err(|_| Fail::Unreadable)
        };
        if exists {
            let before = dir.stat(&child).map_err(|_| Fail::Unreadable)?;
            if !is_regular(before.st_mode) {
                return Err(Fail::Unreadable);
            }
            return replace_regular(&dir, &child, before.st_dev, before.st_ino, write_body);
        }
        note_before_create();
        let mut out = dir
            .open_at(
                &child,
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
            .map_err(classify_open)?;
        write_body(&mut out)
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
    /// `write` is OR-ed onto [`ANCESTOR_DIR_ACCESS`] for the last directory
    /// only. The pin root already has [`PIN_DIR_ACCESS`], so a write whose
    /// parent is the pin folder does not reopen it.
    fn open_parent(
        &self,
        steps: &[RelStep],
        write: u32,
    ) -> Result<(File, PathBuf, OsString), Fail> {
        let RelStep::Name(final_name) = steps.last().ok_or(Fail::Unreadable)? else {
            return Err(Fail::Unreadable);
        };
        let mut dir = dup_file(&self.root).map_err(|_| Fail::Unreadable)?;
        let mut dir_path = self.folder.clone();
        let middles = &steps[..steps.len() - 1];
        let last_name = middles
            .iter()
            .rposition(|step| matches!(step, RelStep::Name(_)));
        for (index, step) in middles.iter().enumerate() {
            let last = Some(index) == last_name;
            match step {
                RelStep::Dot => {}
                RelStep::Up => {
                    note_parent_open();
                    return Err(Fail::Unreadable);
                }
                RelStep::Name(name) => match lookup(&dir, &dir_path, name)? {
                    Listed::Link => return Err(Fail::Link),
                    Listed::Dir { id: None } => return Err(Fail::Unreadable),
                    Listed::Dir { id: Some(id) } => {
                        let next = dir_path.join(name);
                        let access = ANCESTOR_DIR_ACCESS | if last { write } else { 0 };
                        dir = reopen_id(&dir, name, id, access)?;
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
        let (dir, dir_path, name) = self.open_parent(steps, 0)?;
        Ok(Self::listed_node(lookup(&dir, &dir_path, &name)?))
    }

    fn make_dir_windows(&self, steps: &[RelStep]) -> Result<bool, Fail> {
        let (dir, dir_path, name) = self.open_parent(
            steps,
            windows_sys::Win32::Storage::FileSystem::FILE_ADD_SUBDIRECTORY,
        )?;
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

    #[allow(dead_code)]
    fn write_bytes_windows(&self, steps: &[RelStep], bytes: &[u8]) -> Result<(), Fail> {
        let (dir, dir_path, name) = self.open_parent(
            steps,
            windows_sys::Win32::Storage::FileSystem::FILE_ADD_FILE,
        )?;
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
            open_id_access(&dir, id, crate::nofollow::NT_FILE_WRITE_ACCESS)
                .map_err(|_| Fail::Unreadable)?
        } else {
            // The parent handle is already the real directory. Creating by
            // `dir_path` would follow a junction that replaced an ancestor
            // after that handle was opened.
            note_before_create();
            create_under(&dir, &name).map_err(|_| Fail::Unreadable)?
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
        let write = if is_move {
            windows_sys::Win32::Storage::FileSystem::FILE_ADD_FILE
                | windows_sys::Win32::Storage::FileSystem::FILE_DELETE_CHILD
        } else {
            windows_sys::Win32::Storage::FileSystem::FILE_ADD_FILE
        };
        let (dir, dir_path, name) = self.open_parent(steps, write)?;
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
                    let Some(id) = id else {
                        return Err(Fail::Unreadable);
                    };
                    let checked = reopen_for_rename(&dir, &name, false, id)?;
                    drop(checked);
                    note_before_rename();
                    let checked = reopen_for_rename(&dir, &name, false, id)?;
                    drop(checked);
                    rename_into(&dir, &name, source, &display, true)
                } else {
                    copy_over(&dir, &dir_path, &name, id, source, &display)
                }
            }
        }
    }

    fn move_name_windows(&self, from: &[RelStep], to: &[RelStep]) -> Result<(), Fail> {
        use windows_sys::Win32::Storage::FileSystem::{FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY};
        let (from_dir, from_path, from_name) = self.open_parent(from, 0)?;
        let (id, directory) = match lookup(&from_dir, &from_path, &from_name)? {
            Listed::Link => return Err(Fail::Link),
            Listed::Missing => return Err(Fail::Unreadable),
            Listed::File { id } => (id, false),
            Listed::Dir { id } => (id, true),
        };
        let Some(id) = id else {
            return Err(Fail::Unreadable);
        };
        let write = if directory {
            FILE_ADD_SUBDIRECTORY
        } else {
            FILE_ADD_FILE
        };
        let (to_dir, to_path, to_name) = self.open_parent(to, write)?;
        match lookup(&to_dir, &to_path, &to_name)? {
            Listed::Missing => {}
            Listed::Link => return Err(Fail::Link),
            Listed::File { .. } | Listed::Dir { .. } => return Err(Fail::Unreadable),
        }
        let file = reopen_for_rename(&from_dir, &from_name, directory, id)?;
        note_before_rename();
        rename_opened(&file, &to_dir, &to_name, &to_path.join(&to_name), false)
    }

    fn write_from_windows(
        &self,
        steps: &[RelStep],
        mut input: File,
        source: &Path,
    ) -> Result<(), Fail> {
        let (dir, dir_path, name) = self.open_parent(
            steps,
            windows_sys::Win32::Storage::FileSystem::FILE_ADD_FILE
                | windows_sys::Win32::Storage::FileSystem::FILE_DELETE_CHILD,
        )?;
        match lookup(&dir, &dir_path, &name)? {
            Listed::Link => Err(Fail::Link),
            Listed::Dir { .. } => Err(Fail::Unreadable),
            Listed::File { id: None } => Err(Fail::Unreadable),
            Listed::File { id: Some(id) } => {
                // Rename and disposition on an `OpenFileById` handle return
                // `STATUS_INVALID_PARAMETER`. The truncate is set-info on
                // this handle too, so the file is reopened by name. A
                // sentinel or a different id is `Unreadable`. The open
                // itself failing stays a copy error.
                let dest = dir_path.join(&name);
                let out = match reopen_checked(
                    &dir,
                    &name,
                    false,
                    id,
                    crate::nofollow::NT_FILE_WRITE_ACCESS,
                ) {
                    Ok(file) => file,
                    Err(ReopenError::Fail(fail)) => return Err(fail),
                    Err(ReopenError::Io(err)) => return Err(copy_err(source, &dest, err)),
                };
                let buffered = if same_or_unknown_id(&input, &out) {
                    let mut bytes = Vec::new();
                    std::io::Read::read_to_end(&mut input, &mut bytes)
                        .map_err(|_| Fail::Unreadable)?;
                    Some(bytes)
                } else {
                    None
                };
                let before = windows_file_id(&out);
                let tmp = temp_beside(&dest).map_err(|_| Fail::Unreadable)?;
                let staged = (|| -> Result<(), Fail> {
                    let mut file = fs::OpenOptions::new()
                        .write(true)
                        .open(&tmp)
                        .map_err(|_| Fail::Unreadable)?;
                    if let Some(bytes) = &buffered {
                        file.write_all(bytes).map_err(|_| Fail::Unreadable)?;
                    } else {
                        std::io::copy(&mut input, &mut file).map_err(|_| Fail::Unreadable)?;
                    }
                    file.sync_all().map_err(|_| Fail::Unreadable)
                })();
                if let Err(err) = staged {
                    return Err(remove_staged(&tmp, err));
                }
                if windows_file_id(&out) != before {
                    return Err(remove_staged(&tmp, Fail::Unreadable));
                }
                // `input` is the source read. `out` and `dir` stay open until
                // the checked object has been moved aside and the leaf placed.
                drop(input);
                let replaced = replace_checked_name(&tmp, &dir, &name, &out);
                drop(out);
                drop(dir);
                match replaced {
                    Ok(()) => Ok(()),
                    Err(deny) => Err(remove_staged(&tmp, deny_fail(source, &dest, deny))),
                }
            }
            Listed::Missing => {
                note_before_create();
                let mut out = create_under(&dir, &name).map_err(|_| Fail::Unreadable)?;
                not_reparse(&out)?;
                std::io::copy(&mut input, &mut out).map_err(|_| Fail::Unreadable)?;
                Ok(())
            }
        }
    }

    fn rename_in_windows(&self, source: &Path, steps: &[RelStep]) -> Result<bool, Fail> {
        use windows_sys::Win32::Storage::FileSystem::{FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY};
        let directory = fs::symlink_metadata(source).is_ok_and(|meta| meta.is_dir());
        let write = if directory {
            FILE_ADD_SUBDIRECTORY
        } else {
            FILE_ADD_FILE
        };
        let (dir, dir_path, name) = self.open_parent(steps, write)?;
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
        let (dir, dir_path, name) = self.open_parent(steps, 0)?;
        let id = match lookup(&dir, &dir_path, &name)? {
            Listed::Link => return Err(Fail::Link),
            Listed::Missing => return Err(Fail::Unreadable),
            Listed::Dir { id } if directory => id,
            Listed::File { id } if !directory => id,
            Listed::Dir { .. } | Listed::File { .. } => return Err(Fail::Unreadable),
        };
        // A directory that still has a skipped file is `NotEmpty`. Any other
        // failure, including access denied, stays `Unreadable`.
        delete_named(&dir, &dir_path, &name, id, directory)
    }

    fn rename_out_windows(&self, steps: &[RelStep], dest: &Path) -> Result<bool, Fail> {
        use windows_sys::Win32::Storage::FileSystem::{FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY};
        let (dir, dir_path, name) = self.open_parent(steps, 0)?;
        let (id, directory) = match lookup(&dir, &dir_path, &name)? {
            Listed::Link => return Err(Fail::Link),
            Listed::Missing => return Err(Fail::Unreadable),
            Listed::File { id } => (id, false),
            Listed::Dir { id } => (id, true),
        };
        let Some(id) = id else {
            return Err(Fail::Unreadable);
        };
        let file = reopen_for_rename(&dir, &name, directory, id)?;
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
        // Each component is opened from the previous handle, so a junction
        // that replaces an ancestor is the reparse point itself and is
        // refused. A handle that cannot be opened is not replaced by a path
        // open: that path open would follow a component the walk refused.
        let write = if directory {
            FILE_ADD_SUBDIRECTORY
        } else {
            FILE_ADD_FILE
        };
        let parent_file = open_parent_by_handle(parent, write)?;
        match rename_opened(&file, &parent_file, dest_name, dest, false) {
            Ok(()) => Ok(true),
            Err(Fail::Copy(_)) if fs::symlink_metadata(dest).is_err() => Ok(false),
            Err(other) => Err(other),
        }
    }

    fn open_leaf_windows(&self, steps: &[RelStep]) -> Result<File, Fail> {
        let (dir, dir_path, name) = self.open_parent(steps, 0)?;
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
/// Windows checks each component for a reparse point, reopens the name from
/// its parent, and deletes with `FILE_DISPOSITION_INFO` on that handle.
/// `remove_dir_all` is not used. A link on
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
            // directory with one after that check. With `O_NOFOLLOW` the open
            // fails (`ENOTDIR` or `ELOOP`, both `Fail::Link`). Measured
            // without `O_NOFOLLOW`, this kernel follows the link and the
            // delete returns `Ok(())`. `Unreadable` is what happens when the
            // `ENOTDIR` branch is removed, not when `O_NOFOLLOW` is removed.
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
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let file = fs::OpenOptions::new()
        .access_mode(ANCESTOR_DIR_ACCESS)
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

/// Delete one name by reopening it from `dir`. A missing or changed id is
/// not a path delete. `ERROR_DIR_NOT_EMPTY` (145) stays `NotEmpty`.
#[cfg(windows)]
fn delete_named(
    dir: &File,
    _dir_path: &Path,
    name: &std::ffi::OsStr,
    id: Option<FileId>,
    directory: bool,
) -> Result<(), Fail> {
    if name == ".." || name == "." {
        return Err(Fail::Unreadable);
    }
    let Some(id) = id else {
        return Err(Fail::Unreadable);
    };
    let file = reopen_for_rename(dir, name, directory, id)?;
    dispose_handle(&file)
}

#[cfg(windows)]
fn entries_of(dir: &File, _dir_path: &Path) -> Result<Vec<(std::ffi::OsString, Listed)>, Fail> {
    let entries = query_id_extd(dir).map_err(|_| Fail::Unreadable)?;
    Ok(entries
        .into_iter()
        .filter(|(name, _)| name != "." && name != "..")
        .collect())
}

/// True when any directory entry, at any depth, is a link. Nothing is deleted.
#[cfg(windows)]
fn tree_contains_link(dir: &File, dir_path: &Path) -> Result<bool, Fail> {
    for (name, listed) in entries_of(dir, dir_path)? {
        match listed {
            Listed::Link => return Ok(true),
            // A name with no file id cannot be deleted by id. Failing here,
            // before any sibling is removed, leaves the tree untouched.
            Listed::File { id: None } | Listed::Dir { id: None } => return Err(Fail::Unreadable),
            Listed::Dir { id } => {
                let child = reopen_listed(dir, dir_path, &name, id, true)?;
                not_reparse(&child)?;
                if tree_contains_link(&child, &dir_path.join(&name))? {
                    return Ok(true);
                }
            }
            Listed::Missing | Listed::File { id: Some(_) } => {}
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
    let entries = entries_of(dir, dir_path)?;
    for (_, listed) in &entries {
        match listed {
            Listed::File { id: None } | Listed::Dir { id: None } => return Err(Fail::Unreadable),
            Listed::Link => return Err(Fail::Link),
            Listed::Missing | Listed::File { id: Some(_) } | Listed::Dir { id: Some(_) } => {}
        }
    }
    for (name, listed) in entries {
        match listed {
            Listed::Missing | Listed::Link => return Err(Fail::Link),
            Listed::File { id } => delete_named(dir, dir_path, &name, id, false)?,
            Listed::Dir { id } => {
                let child = reopen_listed(dir, dir_path, &name, id, true)?;
                not_reparse(&child)?;
                let child_path = dir_path.join(&name);
                clear_windows(&child, &child_path)?;
                delete_named(dir, dir_path, &name, id, true)?;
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
        Listed::File { id } => delete_named(&dir, &dir_path, &name, id, false),
        Listed::Dir { id } => {
            let child = reopen_listed(&dir, &dir_path, &name, id, true)?;
            not_reparse(&child)?;
            let child_path = dir_path.join(&name);
            clear_windows(&child, &child_path)?;
            delete_named(&dir, &dir_path, &name, id, true)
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
        Listed::Dir { id } => match delete_named(&dir, &dir_path, &name, id, true) {
            Ok(()) => Ok(true),
            // Only a not-empty directory is left in place. Access errors and
            // a missing id stay errors even when the directory has children.
            Err(Fail::NotEmpty) => Ok(false),
            Err(other) => Err(other),
        },
    }
}

#[cfg(test)]
mod access_tests {
    use super::{ANCESTOR_DIR_ACCESS, PIN_DIR_ACCESS};

    #[test]
    fn ancestor_directories_are_opened_without_write_bits() {
        assert_eq!(ANCESTOR_DIR_ACCESS, 0x0010_00A1);
        assert_eq!(ANCESTOR_DIR_ACCESS & (0x2 | 0x4 | 0x40), 0);
        assert_eq!(PIN_DIR_ACCESS, 0x0010_00E7);
        assert_eq!(PIN_DIR_ACCESS & !ANCESTOR_DIR_ACCESS, 0x2 | 0x4 | 0x40);
    }
}

#[cfg(all(test, windows))]
mod rename_tests {
    use super::*;
    use std::ffi::OsStr;

    fn listed_file_id(dir: &File, dir_path: &Path, name: &OsStr) -> FileId {
        match lookup(dir, dir_path, name).unwrap() {
            Listed::File { id: Some(id) } => id,
            Listed::File { id: None } | Listed::Dir { .. } | Listed::Link | Listed::Missing => {
                panic!("not a file with an id")
            }
        }
    }

    #[test]
    fn a_listed_file_is_reopened_by_name_and_renamed() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("src");
        let dst_dir = tmp.path().join("dst");
        fs::create_dir(&src_dir).unwrap();
        fs::create_dir(&dst_dir).unwrap();
        let note = src_dir.join("note.txt");
        fs::write(&note, b"body").unwrap();
        let src = open_directory(&src_dir).unwrap();
        let id = listed_file_id(&src, &src_dir, OsStr::new("note.txt"));
        let file = reopen_for_rename(&src, OsStr::new("note.txt"), false, id).unwrap();
        let dst = open_directory(&dst_dir).unwrap();
        rename_opened(
            &file,
            &dst,
            OsStr::new("moved.txt"),
            &dst_dir.join("moved.txt"),
            false,
        )
        .unwrap();
        assert_eq!(fs::read(dst_dir.join("moved.txt")).unwrap(), b"body");
        assert!(!note.exists());
    }

    #[test]
    fn a_name_replaced_before_the_rename_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("src");
        fs::create_dir(&src_dir).unwrap();
        let note = src_dir.join("note.txt");
        let other = src_dir.join("other.txt");
        fs::write(&note, b"first").unwrap();
        fs::write(&other, b"second").unwrap();
        let src = open_directory(&src_dir).unwrap();
        let id = listed_file_id(&src, &src_dir, OsStr::new("note.txt"));
        let parked = src_dir.join("note.old");
        fs::rename(&note, &parked).unwrap();
        fs::rename(&other, &note).unwrap();
        let now = listed_file_id(&src, &src_dir, OsStr::new("note.txt"));
        // Flip one byte of the replacement id. Adding one to a 64-bit index
        // can land on that replacement, which would be a real match.
        let mut bogus_bytes = now.bytes();
        bogus_bytes[0] ^= 0xff;
        let mut bogus = FileId::raw(bogus_bytes);
        if bogus == id {
            bogus_bytes[1] ^= 0xff;
            bogus = FileId::raw(bogus_bytes);
        }
        assert!(reopen_for_rename(&src, OsStr::new("note.txt"), false, bogus).is_err());
        assert_eq!(fs::read(&note).unwrap(), b"second");
        if now == id {
            crate::fs_safe::skip_environment(
                "skipped: this environment reused the file index after the name was replaced",
            );
            return;
        }
        assert!(reopen_for_rename(&src, OsStr::new("note.txt"), false, id).is_err());
        assert_eq!(fs::read(&note).unwrap(), b"second");
    }

    #[test]
    fn a_zero_file_id_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("src");
        fs::create_dir(&src_dir).unwrap();
        let note = src_dir.join("note.txt");
        fs::write(&note, b"body").unwrap();
        let src = open_directory(&src_dir).unwrap();
        assert!(
            reopen_for_rename(&src, OsStr::new("note.txt"), false, FileId::raw([0; 16])).is_err()
        );
        assert_eq!(fs::read(&note).unwrap(), b"body");
    }

    #[test]
    fn an_id_that_differs_only_in_the_high_bytes_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("src");
        fs::create_dir(&src_dir).unwrap();
        let note = src_dir.join("note.txt");
        fs::write(&note, b"body").unwrap();
        let src = open_directory(&src_dir).unwrap();
        let id = listed_file_id(&src, &src_dir, OsStr::new("note.txt"));
        let mut bytes = id.bytes();
        bytes[15] ^= 0x01;
        let other = FileId::raw(bytes);
        assert_eq!(&other.bytes()[..8], &id.bytes()[..8]);
        assert_ne!(&other.bytes()[8..], &id.bytes()[8..]);
        assert!(reopen_for_rename(&src, OsStr::new("note.txt"), false, other).is_err());
        assert_eq!(fs::read(&note).unwrap(), b"body");
    }

    #[test]
    fn a_directory_is_not_reopened_as_a_file() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("src");
        let child = src_dir.join("box");
        fs::create_dir_all(&child).unwrap();
        let src = open_directory(&src_dir).unwrap();
        let id = match lookup(&src, &src_dir, OsStr::new("box")).unwrap() {
            Listed::Dir { id: Some(id) } => id,
            Listed::Dir { id: None } | Listed::File { .. } | Listed::Link | Listed::Missing => {
                panic!("not a directory with an id")
            }
        };
        assert!(reopen_for_rename(&src, OsStr::new("box"), false, id).is_err());
        assert!(child.is_dir());
    }

    #[test]
    fn a_file_reopened_from_its_parent_is_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("src");
        fs::create_dir(&src_dir).unwrap();
        let note = src_dir.join("note.txt");
        let keep = src_dir.join("keep.txt");
        fs::write(&note, b"body").unwrap();
        fs::write(&keep, b"stay").unwrap();
        let src = open_directory(&src_dir).unwrap();
        let id = listed_file_id(&src, &src_dir, OsStr::new("note.txt"));
        delete_named(&src, &src_dir, OsStr::new("note.txt"), Some(id), false).unwrap();
        assert!(!note.exists());
        assert_eq!(fs::read(&keep).unwrap(), b"stay");
    }

    #[test]
    fn an_empty_directory_reopened_from_its_parent_is_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("src");
        let child = src_dir.join("box");
        fs::create_dir_all(&child).unwrap();
        let src = open_directory(&src_dir).unwrap();
        let id = match lookup(&src, &src_dir, OsStr::new("box")).unwrap() {
            Listed::Dir { id: Some(id) } => id,
            Listed::Dir { id: None } | Listed::File { .. } | Listed::Link | Listed::Missing => {
                panic!("not a directory with an id")
            }
        };
        delete_named(&src, &src_dir, OsStr::new("box"), Some(id), true).unwrap();
        assert!(!child.exists());
        assert!(src_dir.is_dir());
    }

    #[test]
    fn a_name_replaced_before_the_delete_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("src");
        fs::create_dir(&src_dir).unwrap();
        let note = src_dir.join("note.txt");
        let other = src_dir.join("other.txt");
        fs::write(&note, b"first").unwrap();
        fs::write(&other, b"second").unwrap();
        let src = open_directory(&src_dir).unwrap();
        let id = listed_file_id(&src, &src_dir, OsStr::new("note.txt"));
        let parked = src_dir.join("note.old");
        fs::rename(&note, &parked).unwrap();
        fs::rename(&other, &note).unwrap();
        assert_replaced_name_is_not_deleted(&src, &src_dir, id);
    }

    /// The parent handle is `OpenFileById`, then used as `NtCreateFile`'s root.
    fn directory_opened_by_id(hint: &File, hint_path: &Path, name: &OsStr) -> File {
        let id = match lookup(hint, hint_path, name).unwrap() {
            Listed::Dir { id: Some(id) } => id,
            Listed::Dir { id: None } | Listed::File { .. } | Listed::Link | Listed::Missing => {
                panic!("not a directory with an id")
            }
        };
        let file = open_id(hint, id, true).expect("OpenFileById of the parent directory");
        not_reparse(&file).unwrap();
        file
    }

    /// A high byte that is not the live id is always refused. When the
    /// volume reused the file index, deleting with `previous` would remove
    /// the replacement, so that call is made only when the id changed.
    fn assert_replaced_name_is_not_deleted(parent: &File, dir: &Path, previous: FileId) {
        let now = listed_file_id(parent, dir, OsStr::new("note.txt"));
        let mut bogus_bytes = now.bytes();
        bogus_bytes[15] ^= 0x01;
        if FileId::raw(bogus_bytes) == previous {
            bogus_bytes[14] ^= 0x01;
        }
        let bogus = FileId::raw(bogus_bytes);
        assert_ne!(bogus.bytes(), now.bytes());
        assert!(delete_named(parent, dir, OsStr::new("note.txt"), Some(bogus), false).is_err());
        let note = dir.join("note.txt");
        let parked = dir.join("note.old");
        assert_eq!(fs::read(&note).unwrap(), b"second");
        assert_eq!(fs::read(&parked).unwrap(), b"first");
        if now != previous {
            assert!(
                delete_named(parent, dir, OsStr::new("note.txt"), Some(previous), false).is_err()
            );
            assert_eq!(fs::read(&note).unwrap(), b"second");
            assert_eq!(fs::read(&parked).unwrap(), b"first");
        }
    }

    #[test]
    fn an_all_ones_file_id_is_not_an_identity() {
        assert!(FileId::nonzero([0xff; 16]).is_none());
        assert!(FileId::nonzero([0; 16]).is_none());
        let mut low_ones = [0u8; 16];
        low_ones[..8].fill(0xff);
        assert!(FileId::nonzero(low_ones).is_none());
        let mut almost = [0xff; 16];
        almost[15] = 0;
        assert_eq!(FileId::nonzero(almost).map(|id| id.bytes()), Some(almost));
        let tmp = tempfile::tempdir().unwrap();
        let src_dir = tmp.path().join("src");
        fs::create_dir(&src_dir).unwrap();
        let note = src_dir.join("note.txt");
        fs::write(&note, b"body").unwrap();
        let src = open_directory(&src_dir).unwrap();
        assert!(
            reopen_for_rename(&src, OsStr::new("note.txt"), false, FileId::raw([0xff; 16]))
                .is_err()
        );
        assert_eq!(fs::read(&note).unwrap(), b"body");
    }

    #[test]
    fn a_zero_file_id_is_refused_before_the_name_is_opened() {
        let tmp = tempfile::tempdir().unwrap();
        let note = tmp.path().join("note.txt");
        fs::write(&note, b"body").unwrap();
        // A file is not a directory root. Opening a child of it fails as
        // an io error. A sentinel must come back as `Unreadable` instead,
        // which is the return that happens before `NtCreateFile`.
        let parent = File::open(&note).unwrap();
        for sentinel in [[0u8; 16], [0xff; 16]] {
            let err = copy_over(
                &parent,
                tmp.path(),
                OsStr::new("note.txt"),
                Some(FileId::raw(sentinel)),
                &note,
                &tmp.path().join("out.txt"),
            );
            assert!(
                matches!(err, Err(Fail::Unreadable)),
                "sentinel {sentinel:?} opened or was reported as a copy error: {err:?}"
            );
        }
        assert_eq!(fs::read(&note).unwrap(), b"body");
        assert!(!tmp.path().join("out.txt").exists());
    }

    #[test]
    fn a_file_is_deleted_through_a_parent_opened_by_file_id() {
        let tmp = tempfile::tempdir().unwrap();
        let hold = tmp.path().join("hold");
        fs::create_dir(&hold).unwrap();
        let note = hold.join("note.txt");
        let keep = hold.join("keep.txt");
        fs::write(&note, b"body").unwrap();
        fs::write(&keep, b"stay").unwrap();
        let hint = open_directory(tmp.path()).unwrap();
        let parent = directory_opened_by_id(&hint, tmp.path(), OsStr::new("hold"));
        let id = listed_file_id(&parent, &hold, OsStr::new("note.txt"));
        delete_named(&parent, &hold, OsStr::new("note.txt"), Some(id), false).unwrap();
        assert!(!note.exists());
        assert_eq!(fs::read(&keep).unwrap(), b"stay");
    }

    #[test]
    fn an_empty_directory_is_deleted_through_a_parent_opened_by_file_id() {
        let tmp = tempfile::tempdir().unwrap();
        let hold = tmp.path().join("hold");
        let child = hold.join("box");
        fs::create_dir_all(&child).unwrap();
        let hint = open_directory(tmp.path()).unwrap();
        let parent = directory_opened_by_id(&hint, tmp.path(), OsStr::new("hold"));
        let id = match lookup(&parent, &hold, OsStr::new("box")).unwrap() {
            Listed::Dir { id: Some(id) } => id,
            Listed::Dir { id: None } | Listed::File { .. } | Listed::Link | Listed::Missing => {
                panic!("not a directory with an id")
            }
        };
        delete_named(&parent, &hold, OsStr::new("box"), Some(id), true).unwrap();
        assert!(!child.exists());
        assert!(hold.is_dir());
    }

    #[test]
    fn a_replaced_name_is_refused_through_a_parent_opened_by_file_id() {
        let tmp = tempfile::tempdir().unwrap();
        let hold = tmp.path().join("hold");
        fs::create_dir(&hold).unwrap();
        let note = hold.join("note.txt");
        let other = hold.join("other.txt");
        fs::write(&note, b"first").unwrap();
        fs::write(&other, b"second").unwrap();
        let hint = open_directory(tmp.path()).unwrap();
        let parent = directory_opened_by_id(&hint, tmp.path(), OsStr::new("hold"));
        let id = listed_file_id(&parent, &hold, OsStr::new("note.txt"));
        let parked = hold.join("note.old");
        fs::rename(&note, &parked).unwrap();
        fs::rename(&other, &note).unwrap();
        assert_replaced_name_is_not_deleted(&parent, &hold, id);
    }

    #[test]
    fn a_sharing_violation_on_overwrite_is_a_copy_error() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("src");
        fs::create_dir(&dir).unwrap();
        let note = dir.join("note.txt");
        let incoming = dir.join("incoming.txt");
        fs::write(&note, b"old").unwrap();
        fs::write(&incoming, b"new").unwrap();
        let parent = open_directory(&dir).unwrap();
        let id = listed_file_id(&parent, &dir, OsStr::new("note.txt"));
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&note)
            .unwrap();
        let err = copy_over(
            &parent,
            &dir,
            OsStr::new("note.txt"),
            Some(id),
            &incoming,
            &note,
        )
        .unwrap_err();
        let Fail::Copy(report) = err else {
            panic!("expected a copy error");
        };
        assert!(report.contains("os error 32"), "{report}");
        match reopen_checked(
            &parent,
            OsStr::new("note.txt"),
            false,
            id,
            crate::nofollow::NT_FILE_WRITE_ACCESS,
        ) {
            Err(ReopenError::Io(err)) => assert_eq!(err.raw_os_error(), Some(32)),
            Ok(_) => panic!("the exclusive file opened"),
            Err(ReopenError::Fail(_)) => panic!("identity failure, not the open"),
        }
        drop(held);
        assert_eq!(fs::read(&note).unwrap(), b"old");
    }

    #[test]
    fn an_overwrite_of_a_different_id_is_unreadable() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("src");
        fs::create_dir(&dir).unwrap();
        let note = dir.join("note.txt");
        let incoming = dir.join("incoming.txt");
        fs::write(&note, b"old").unwrap();
        fs::write(&incoming, b"new").unwrap();
        let parent = open_directory(&dir).unwrap();
        let id = listed_file_id(&parent, &dir, OsStr::new("note.txt"));
        let mut bogus_bytes = id.bytes();
        bogus_bytes[15] ^= 0xff;
        if FileId::nonzero(bogus_bytes).is_none() {
            bogus_bytes[14] ^= 0x01;
        }
        assert!(FileId::nonzero(bogus_bytes).is_some());
        assert_ne!(bogus_bytes, id.bytes());
        let err = copy_over(
            &parent,
            &dir,
            OsStr::new("note.txt"),
            Some(FileId::raw(bogus_bytes)),
            &incoming,
            &note,
        )
        .unwrap_err();
        assert!(matches!(err, Fail::Unreadable), "{err:?}");
        assert_eq!(fs::read(&note).unwrap(), b"old");
    }

    std::thread_local! {
        static SWAP: std::cell::RefCell<Option<(PathBuf, PathBuf)>> =
            const { std::cell::RefCell::new(None) };
    }

    fn swap_destination() {
        SWAP.with(|slot| {
            let (dest, planted) = slot.borrow_mut().take().expect("swap paths");
            let parked = dest.with_file_name("note.parked");
            fs::rename(&dest, &parked).expect("park the checked file");
            fs::rename(&planted, &dest).expect("plant the other file");
        });
    }

    fn assert_planted_stays(err: Fail, dest: &Path) {
        match err {
            Fail::Copy(report) => assert!(
                report.contains("the file changed"),
                "the planted file was not refused as a changed file: {report}"
            ),
            other => panic!("the planted file was not refused: {other:?}"),
        }
        assert_eq!(fs::read(dest).unwrap(), b"PLANTED");
        assert_eq!(
            fs::read(dest.with_file_name("note.parked")).unwrap(),
            b"original"
        );
    }

    #[test]
    fn swapping_the_name_before_write_source_rename_keeps_the_planted_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        fs::create_dir(&pin).unwrap();
        let dest = pin.join("note.txt");
        let planted = pin.join("planted.txt");
        let source = pin.join("source.txt");
        fs::write(&dest, b"original").unwrap();
        fs::write(&planted, b"PLANTED").unwrap();
        fs::write(&source, b"NEW-BYTES").unwrap();
        SWAP.with(|slot| slot.replace(Some((dest.clone(), planted.clone()))));
        arm_before_overwrite_rename(swap_destination);
        let session = PinSession::open(&pin).unwrap();
        let err = session
            .place_file(&source, &[RelStep::Name("note.txt".into())], false)
            .unwrap_err();
        assert_planted_stays(err, &dest);
        assert_eq!(fs::read(&source).unwrap(), b"NEW-BYTES");
    }

    #[test]
    fn swapping_the_name_before_write_from_windows_rename_keeps_the_planted_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        fs::create_dir(&pin).unwrap();
        let dest = pin.join("note.txt");
        let planted = pin.join("planted.txt");
        let source = pin.join("source.txt");
        fs::write(&dest, b"original").unwrap();
        fs::write(&planted, b"PLANTED").unwrap();
        fs::write(&source, b"NEW-BYTES").unwrap();
        SWAP.with(|slot| slot.replace(Some((dest.clone(), planted.clone()))));
        arm_before_overwrite_rename(swap_destination);
        let session = PinSession::open(&pin).unwrap();
        let err = session
            .copy_between(
                &[RelStep::Name("source.txt".into())],
                &[RelStep::Name("note.txt".into())],
            )
            .unwrap_err();
        assert_planted_stays(err, &dest);
        assert_eq!(fs::read(&source).unwrap(), b"NEW-BYTES");
    }

    /// After the id matches, the leaf is swapped. The planted bytes stay.
    /// The checked file is either refused (its old bytes remain) or receives
    /// the new bytes itself. The planted name does not.
    fn assert_swap_after_recheck(pin: &Path, dest: &Path, source: &Path, err: Result<(), Fail>) {
        assert_eq!(fs::read(dest).unwrap(), b"PLANTED");
        assert_eq!(fs::read(source).unwrap(), b"NEW-BYTES");
        match err {
            Err(fail) => {
                let text = format!("{fail:?}");
                assert!(
                    text.contains(".aifm-aside-")
                        || text.contains("refused")
                        || text.contains("the file changed"),
                    "the planted file was not refused: {text}"
                );
                assert!(
                    kept_original(pin),
                    "the checked file's bytes were lost: {text}"
                );
            }
            Ok(()) => assert!(
                wrote_new_bytes_on_the_checked_file(pin, source, dest),
                "success wrote neither the checked file nor left the planted name"
            ),
        }
    }

    fn kept_original(pin: &Path) -> bool {
        fs::read_dir(pin).unwrap().any(|entry| {
            let path = entry.unwrap().path();
            path.is_file() && fs::read(&path).ok().as_deref() == Some(b"original".as_slice())
        })
    }

    fn wrote_new_bytes_on_the_checked_file(pin: &Path, source: &Path, dest: &Path) -> bool {
        fs::read_dir(pin).unwrap().any(|entry| {
            let path = entry.unwrap().path();
            path.is_file()
                && path != source
                && path != dest
                && fs::read(&path).ok().as_deref() == Some(b"NEW-BYTES".as_slice())
        })
    }

    fn arm_swap_after_recheck(dest: &Path, planted: &Path) {
        SWAP.with(|slot| slot.replace(Some((dest.to_path_buf(), planted.to_path_buf()))));
        arm_after_recheck_before_rename(swap_destination);
    }

    #[test]
    fn swapping_after_recheck_before_write_source_rename_keeps_the_planted_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        fs::create_dir(&pin).unwrap();
        let dest = pin.join("note.txt");
        let planted = pin.join("planted.txt");
        let source = pin.join("source.txt");
        fs::write(&dest, b"original").unwrap();
        fs::write(&planted, b"PLANTED").unwrap();
        fs::write(&source, b"NEW-BYTES").unwrap();
        arm_swap_after_recheck(&dest, &planted);
        let session = PinSession::open(&pin).unwrap();
        let err = session.place_file(&source, &[RelStep::Name("note.txt".into())], false);
        assert_swap_after_recheck(&pin, &dest, &source, err);
    }

    #[test]
    fn swapping_after_recheck_before_write_from_windows_rename_keeps_the_planted_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        fs::create_dir(&pin).unwrap();
        let dest = pin.join("note.txt");
        let planted = pin.join("planted.txt");
        let source = pin.join("source.txt");
        fs::write(&dest, b"original").unwrap();
        fs::write(&planted, b"PLANTED").unwrap();
        fs::write(&source, b"NEW-BYTES").unwrap();
        arm_swap_after_recheck(&dest, &planted);
        let session = PinSession::open(&pin).unwrap();
        let err = session.copy_between(
            &[RelStep::Name("source.txt".into())],
            &[RelStep::Name("note.txt".into())],
        );
        assert_swap_after_recheck(&pin, &dest, &source, err);
    }
}
