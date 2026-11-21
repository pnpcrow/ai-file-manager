//! Move a file into the system trash, and put it back on undo.
//!
//! Windows calls `SHFileOperationW` with `FO_DELETE` and `FOF_ALLOWUNDO`, then
//! finds the new `$I` / `$R` pair and moves `$R` back. Linux uses the
//! FreeDesktop trash (`trash` crate). macOS moves into the Finder trash
//! folder on that volume. A volume with no trash returns [`TrashError::NoBin`]
//! and leaves the file where it was, so the caller can ask before a permanent
//! delete.
//!
//! Tests do not touch the real trash. They move into a directory unless a
//! test asks for the system trash.

#[cfg(any(windows, target_os = "linux"))]
use std::collections::HashSet;
use std::ffi::OsStr;
#[cfg(any(test, target_os = "macos"))]
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// One file or folder that went to the trash. Undo moves `stored` back to
/// `original` and removes `info` when that sidecar exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trashed {
    pub original: PathBuf,
    pub stored: PathBuf,
    pub info: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrashError {
    /// Already not on disk. Nothing was moved.
    Gone,
    /// This volume has no trash. The file is still at the original path.
    NoBin,
    /// The original name is taken. Nothing was moved.
    Conflict,
    Failed(String),
}

/// The file left its folder. `Recorded` can be undone. `Untracked` reached
/// the trash, but the entry that names it could not be read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrashMove {
    Recorded(Trashed),
    Untracked,
}

/// Whether `path` can go to a trash. A missing path is not a bin question.
pub fn has_bin(path: &Path) -> bool {
    #[cfg(test)]
    if let Some(available) = test_has_bin(path) {
        return available;
    }
    os_has_bin(path)
}

/// Move `path` into the trash. A symlink is the link, not the file it names.
pub fn trash_path(path: &Path) -> Result<TrashMove, TrashError> {
    if !crate::fs_engine::path_present(path) {
        return Err(TrashError::Gone);
    }
    #[cfg(test)]
    if let Some(outcome) = test_trash(path) {
        return outcome;
    }
    os_trash(path)
}

/// Put `item` back. An occupied original name is [`TrashError::Conflict`]
/// and the trash copy stays put, so the caller can open the conflict list.
pub fn restore(item: &Trashed) -> Result<(), TrashError> {
    if !crate::fs_engine::path_present(&item.stored) {
        return Err(TrashError::Gone);
    }
    if crate::fs_engine::path_present(&item.original) {
        return Err(TrashError::Conflict);
    }
    if parent_is_link(&item.original) {
        return Err(TrashError::Failed(format!(
            "the folder for {} is a link",
            item.original.display()
        )));
    }
    if let Some(parent) = item.original.parent() {
        if !parent.as_os_str().is_empty() && !crate::fs_engine::path_present(parent) {
            return Err(TrashError::Failed(format!(
                "the folder for {} is gone",
                item.original.display()
            )));
        }
    }
    put_back(&item.stored, &item.original)?;
    if let Some(info) = &item.info {
        let _ = fs::remove_file(info);
    }
    Ok(())
}

/// `DRIVE_*` from `GetDriveTypeW`. A fixed disk has a recycle bin. A
/// removable disk has one only when `$Recycle.Bin` is on that volume.
/// Network, optical, and ram disks do not.
pub fn volume_has_recycle_bin(drive_type: u32, recycle_dir_exists: bool) -> bool {
    match drive_type {
        3 => true,
        2 => recycle_dir_exists,
        _ => false,
    }
}

/// `$Ixxxxxx` beside `$Rxxxxxx` with the same suffix.
pub fn recycle_data_path(info: &Path) -> Option<PathBuf> {
    // `$I` / `$R` names use Windows separators. `Path` on another system would
    // treat the backslashes as part of one name, so the split is on the text.
    let text = info.to_string_lossy();
    let (dir, name) = match text.rfind(['\\', '/']) {
        Some(index) => (&text[..=index], &text[index + 1..]),
        None => ("", text.as_ref()),
    };
    let rest = name.strip_prefix("$I")?;
    Some(PathBuf::from(format!("{dir}$R{rest}")))
}

/// The original path stored in a Windows `$I` file (Vista and Windows 10).
pub fn parse_recycle_info(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 24 {
        return None;
    }
    let version = i64::from_le_bytes(bytes[0..8].try_into().ok()?);
    match version {
        1 => utf16_path(&bytes[24..]),
        2 => {
            if bytes.len() < 28 {
                return None;
            }
            let chars = u32::from_le_bytes(bytes[24..28].try_into().ok()?) as usize;
            let end = 28 + chars.saturating_mul(2);
            if chars == 0 || end > bytes.len() {
                return None;
            }
            utf16_path(&bytes[28..end])
        }
        _ => None,
    }
}

/// `…/info/name.trashinfo` keeps its bytes at `…/files/name`.
pub fn freedesktop_files_path(info: &Path) -> Option<PathBuf> {
    let stem = info.file_stem()?.to_os_string();
    let info_dir = info.parent()?;
    if info_dir.file_name()? != OsStr::new("info") {
        return None;
    }
    let root = info_dir.parent()?;
    if !info
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("trashinfo"))
    {
        return None;
    }
    Some(root.join("files").join(stem))
}

fn utf16_path(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 2 {
        return None;
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|unit| *unit != 0)
        .collect();
    if units.is_empty() {
        return None;
    }
    Some(String::from_utf16_lossy(&units))
}

#[cfg(any(test, target_os = "macos"))]
fn move_into_dir(path: &Path, dir: &Path) -> Result<Trashed, TrashError> {
    fs::create_dir_all(dir).map_err(|err| TrashError::Failed(err.to_string()))?;
    let name = path.file_name().ok_or_else(|| {
        TrashError::Failed(format!("no file name for {}", path.display()))
    })?;
    let stored = unique_name(dir, name, 10_000)?;
    put_back(path, &stored)?;
    Ok(Trashed {
        original: path.to_path_buf(),
        stored,
        info: None,
    })
}

/// A free name under `dir`. Past `limit` is an error, not the original name.
#[cfg(any(test, target_os = "macos"))]
fn unique_name(dir: &Path, name: &OsStr, limit: u32) -> Result<PathBuf, TrashError> {
    let first = dir.join(name);
    if !crate::fs_engine::path_present(&first) {
        return Ok(first);
    }
    let file = Path::new(name);
    let stem = file
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let ext = file.extension().map(|ext| {
        let mut dotted = OsString::from(".");
        dotted.push(ext);
        dotted
    });
    for n in 2..limit {
        let mut candidate = OsString::from(format!("{stem} {n}"));
        if let Some(ext) = &ext {
            candidate.push(ext);
        }
        let path = dir.join(candidate);
        if !crate::fs_engine::path_present(&path) {
            return Ok(path);
        }
    }
    Err(TrashError::Failed(format!(
        "no free name in {}",
        dir.display()
    )))
}

/// Rename when that stays on one volume. Across volumes, copy and then
/// remove the source, and only when the destination is still free.
fn put_back(from: &Path, to: &Path) -> Result<(), TrashError> {
    match crate::action_plan::rename_new(from, to) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Err(TrashError::Conflict),
        Err(err) if crosses_devices(&err) => copy_across(from, to),
        Err(err) => Err(TrashError::Failed(err.to_string())),
    }
}

fn crosses_devices(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::CrossesDevices || err.raw_os_error() == Some(18)
}

fn copy_across(from: &Path, to: &Path) -> Result<(), TrashError> {
    // `transfer_no_replace` is `create_new` / `rename_new`. A symlink is
    // recreated as a link. An existing name is left alone.
    match crate::conflict_resolve::transfer_no_replace(from, to, true) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Err(TrashError::Conflict),
        Err(err) => Err(TrashError::Failed(err.to_string())),
    }
}

/// A symlink, junction, or other reparse point on the way to `path`.
fn parent_is_link(path: &Path) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    let mut acc = PathBuf::new();
    for comp in parent.components() {
        match comp {
            std::path::Component::Prefix(_) | std::path::Component::RootDir => {
                acc.push(comp);
                continue;
            }
            std::path::Component::CurDir => continue,
            _ => acc.push(comp),
        }
        if fs::symlink_metadata(&acc)
            .is_ok_and(|meta| crate::conflict_resolve::metadata_is_link(&meta))
        {
            return true;
        }
    }
    false
}

/// Whether a Linux file can be trashed without copying it into the home trash.
///
/// The home filesystem uses the home trash. Another volume needs a sticky
/// `$topdir/.Trash/$uid`, an existing `.Trash-$uid`, or a writable top
/// directory where that folder can be created. This does not create anything.
#[cfg(any(test, target_os = "linux"))]
pub(crate) fn linux_trash_available(
    same_fs_as_home: bool,
    sticky_admin_with_user: bool,
    alt_writable: bool,
    top_writable: bool,
) -> bool {
    if same_fs_as_home {
        return true;
    }
    sticky_admin_with_user || alt_writable || top_writable
}

/// Recycle bin would permanently destroy the file: it is switched off, or the
/// file would not fit. `None` max means the cap was not read, so size alone
/// does not refuse.
pub fn recycle_would_nuke(
    nuke_on_delete: bool,
    max_capacity_mb: Option<u64>,
    used_bytes: u64,
    file_bytes: u64,
) -> bool {
    if nuke_on_delete {
        return true;
    }
    let Some(max_mb) = max_capacity_mb else {
        return false;
    };
    if max_mb == 0 {
        return true;
    }
    let cap = max_mb.saturating_mul(1024 * 1024);
    used_bytes.saturating_add(file_bytes) > cap
}

/// Deletion FILETIME at offset 16 of a Windows `$I` header, as a little-endian
/// 64-bit count of 100-nanosecond intervals.
pub fn recycle_deleted_at(bytes: &[u8]) -> Option<u64> {
    if bytes.len() < 24 {
        return None;
    }
    Some(u64::from_le_bytes(bytes[16..24].try_into().ok()?))
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn os_has_bin(_path: &Path) -> bool {
    false
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn os_trash(path: &Path) -> Result<TrashMove, TrashError> {
    let _ = path;
    Err(TrashError::NoBin)
}

#[cfg(target_os = "linux")]
fn os_has_bin(path: &Path) -> bool {
    linux_has_bin(path)
}

#[cfg(target_os = "linux")]
fn os_trash(path: &Path) -> Result<TrashMove, TrashError> {
    let mut batch = trash_many_os(std::slice::from_ref(&path.to_path_buf()));
    if let Some(item) = batch.recorded.pop() {
        return Ok(TrashMove::Recorded(item));
    }
    if batch.untracked.pop().is_some() {
        return Ok(TrashMove::Untracked);
    }
    Err(batch
        .failed
        .pop()
        .map(|err| err.1)
        .unwrap_or(TrashError::Failed(format!(
            "could not move {} to the trash",
            path.display()
        ))))
}

#[cfg(target_os = "linux")]
fn linux_has_bin(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    let dev = meta.dev();
    let same = dirs::home_dir()
        .and_then(|home| fs::metadata(home).ok())
        .is_some_and(|home| home.dev() == dev);
    let top = mount_top(path, dev);
    let (sticky, alt, top_writable) = match top.as_deref() {
        Some(top) => (
            sticky_user_trash(top),
            alt_trash_writable(top),
            dir_writable(top),
        ),
        None => (false, false, false),
    };
    linux_trash_available(same, sticky, alt, top_writable)
}

#[cfg(target_os = "linux")]
fn mount_top(path: &Path, dev: u64) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let start = if fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()) {
        path.to_path_buf()
    } else {
        path.parent()?.to_path_buf()
    };
    let mut cur = start;
    loop {
        let Some(parent) = cur.parent() else {
            break;
        };
        if parent.as_os_str().is_empty() || parent == cur {
            break;
        }
        match fs::metadata(parent) {
            Ok(meta) if meta.dev() == dev => cur = parent.to_path_buf(),
            _ => break,
        }
    }
    Some(cur)
}

#[cfg(target_os = "linux")]
fn dir_writable(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.is_dir() || crate::conflict_resolve::metadata_is_link(&meta) {
        return false;
    }
    let Ok(text) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `text` is NUL-terminated and lives across the call. `access`
    // only checks the directory's write bit. It does not create a file.
    unsafe { libc::access(text.as_ptr(), libc::W_OK) == 0 }
}

#[cfg(target_os = "linux")]
fn sticky_user_trash(top: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let admin = top.join(".Trash");
    let Ok(meta) = fs::symlink_metadata(&admin) else {
        return false;
    };
    if !meta.is_dir() || crate::conflict_resolve::metadata_is_link(&meta) {
        return false;
    }
    if meta.mode() & libc::S_ISVTX == 0 {
        return false;
    }
    // SAFETY: `getuid` takes no pointer and only returns the process user id.
    let uid = unsafe { libc::getuid() };
    dir_writable(&admin.join(uid.to_string()))
}

#[cfg(target_os = "linux")]
fn alt_trash_writable(top: &Path) -> bool {
    // SAFETY: `getuid` takes no pointer and only returns the process user id.
    let uid = unsafe { libc::getuid() };
    dir_writable(&top.join(format!(".Trash-{uid}")))
}

#[cfg(target_os = "linux")]
fn linux_trash_many(paths: &[PathBuf]) -> TrashBatch {
    let mut batch = TrashBatch::default();
    let mut todo = Vec::new();
    for path in paths {
        if !crate::fs_engine::path_present(path) {
            continue;
        }
        if !linux_has_bin(path) {
            batch.failed.push((path.clone(), TrashError::NoBin));
            continue;
        }
        todo.push(path.clone());
    }
    if todo.is_empty() {
        return batch;
    }
    let before = match trash::os_limited::list() {
        Ok(items) => items.into_iter().map(|item| item.id).collect::<HashSet<_>>(),
        Err(err) => {
            let err = TrashError::Failed(err.to_string());
            for path in todo {
                batch.failed.push((path, err.clone()));
            }
            return batch;
        }
    };
    for path in &todo {
        if let Err(err) = trash::delete(path) {
            batch.failed.push((path.clone(), map_trash_error(err, path)));
        }
    }
    let after = match trash::os_limited::list() {
        Ok(items) => items,
        Err(_) => {
            for path in &todo {
                if batch.failed.iter().any(|(got, _)| got == path) {
                    continue;
                }
                if crate::fs_engine::path_present(path) {
                    batch.failed.push((
                        path.clone(),
                        TrashError::Failed("could not read the trash".to_string()),
                    ));
                } else {
                    batch.untracked.push(path.clone());
                }
            }
            return batch;
        }
    };
    for path in &todo {
        if batch.failed.iter().any(|(got, _)| got == path) {
            continue;
        }
        let wanted = canonical_original(path);
        let mut matches: Vec<_> = after
            .iter()
            .filter(|item| {
                !before.contains(&item.id) && same_original(&item.original_path(), &wanted)
            })
            .collect();
        matches.sort_by_key(|item| item.time_deleted);
        let recorded = matches.into_iter().next_back().and_then(|item| {
            let info = PathBuf::from(&item.id);
            let stored = freedesktop_files_path(&info)?;
            crate::fs_engine::path_present(&stored).then_some(Trashed {
                original: wanted.clone(),
                stored,
                info: Some(info),
            })
        });
        if let Some(item) = recorded {
            batch.recorded.push(item);
        } else if crate::fs_engine::path_present(path) {
            batch.failed.push((
                path.clone(),
                TrashError::Failed(format!("could not move {} to the trash", path.display())),
            ));
        } else {
            batch.untracked.push(path.clone());
        }
    }
    batch
}

#[cfg(target_os = "linux")]
fn map_trash_error(err: trash::Error, path: &Path) -> TrashError {
    // The file is gone and the crate still failed: the copy-then-delete
    // path did not finish. That is a failure, not a successful trash.
    if !crate::fs_engine::path_present(path) {
        return TrashError::Failed(format!(
            "could not move {} to the trash: {err}",
            path.display()
        ));
    }
    match err {
        trash::Error::TargetedRoot | trash::Error::FileSystem { .. } => TrashError::NoBin,
        other => TrashError::Failed(other.to_string()),
    }
}

/// One trash batch. `recorded` can be undone. `untracked` reached the trash
/// without a record and is not a success. `failed` stayed put or failed
/// after the name disappeared.
#[derive(Debug, Default)]
pub struct TrashBatch {
    pub recorded: Vec<Trashed>,
    pub untracked: Vec<PathBuf>,
    pub failed: Vec<(PathBuf, TrashError)>,
}

/// Move every path. Linux lists the trash once before and once after.
/// Windows uses one shell call, then lists `$I` files once.
pub fn trash_many(paths: &[PathBuf]) -> TrashBatch {
    #[cfg(test)]
    if paths.iter().all(|path| test_owns_trash(path)) {
        return trash_many_test(paths);
    }
    trash_many_os(paths)
}

#[cfg(test)]
fn trash_many_test(paths: &[PathBuf]) -> TrashBatch {
    let mut batch = TrashBatch::default();
    for path in paths {
        match test_trash(path).unwrap_or(Err(TrashError::NoBin)) {
            Ok(TrashMove::Recorded(item)) => batch.recorded.push(item),
            Ok(TrashMove::Untracked) => batch.untracked.push(path.clone()),
            Err(TrashError::Gone) => {}
            Err(err) => batch.failed.push((path.clone(), err)),
        }
    }
    batch
}

#[cfg(not(test))]
fn trash_many_os(paths: &[PathBuf]) -> TrashBatch {
    trash_many_os_inner(paths)
}

#[cfg(test)]
fn trash_many_os(paths: &[PathBuf]) -> TrashBatch {
    trash_many_os_inner(paths)
}

fn trash_many_os_inner(paths: &[PathBuf]) -> TrashBatch {
    #[cfg(target_os = "linux")]
    {
        linux_trash_many(paths)
    }
    #[cfg(windows)]
    {
        windows_trash_many(paths)
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        let mut batch = TrashBatch::default();
        for path in paths {
            match os_trash(path) {
                Ok(TrashMove::Recorded(item)) => batch.recorded.push(item),
                Ok(TrashMove::Untracked) => batch.untracked.push(path.clone()),
                Err(TrashError::Gone) => {}
                Err(err) => batch.failed.push((path.clone(), err)),
            }
        }
        batch
    }
}

#[cfg(any(windows, target_os = "linux"))]
fn canonical_original(path: &Path) -> PathBuf {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => {
            let parent = parent.canonicalize().unwrap_or_else(|_| parent.to_path_buf());
            match path.file_name() {
                Some(name) => parent.join(name),
                None => parent,
            }
        }
        _ => path.to_path_buf(),
    }
}

#[cfg(any(windows, target_os = "linux"))]
fn same_original(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    #[cfg(windows)]
    {
        return left
            .to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy());
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(target_os = "macos")]
fn os_has_bin(path: &Path) -> bool {
    // Do not create the trash directory just to answer the question.
    match macos_trash_dir(path) {
        Ok(dir) => {
            let home = dirs::home_dir();
            let on_home = home
                .as_ref()
                .and_then(|home| {
                    use std::os::unix::fs::MetadataExt;
                    let file = fs::symlink_metadata(path).ok()?;
                    let home = fs::metadata(home).ok()?;
                    Some(file.dev() == home.dev())
                })
                .unwrap_or(false);
            on_home || crate::fs_engine::path_present(&dir)
        }
        Err(_) => false,
    }
}

#[cfg(target_os = "macos")]
fn os_trash(path: &Path) -> Result<TrashMove, TrashError> {
    if !os_has_bin(path) {
        return Err(TrashError::NoBin);
    }
    let dir = macos_trash_dir(path).map_err(|_| TrashError::NoBin)?;
    fs::create_dir_all(&dir).map_err(|err| TrashError::Failed(err.to_string()))?;
    Ok(TrashMove::Recorded(move_into_dir(path, &dir)?))
}

#[cfg(target_os = "macos")]
fn macos_trash_dir(path: &Path) -> io::Result<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let home = dirs::home_dir().ok_or_else(|| io::Error::other("no home directory"))?;
    let file_dev = fs::symlink_metadata(path)?.dev();
    let home_dev = fs::metadata(&home)?.dev();
    if file_dev == home_dev {
        return Ok(home.join(".Trash"));
    }
    // SAFETY: `getuid` takes no pointer and only returns the process user id.
    let uid = unsafe { libc::getuid() };
    let volume = macos_volume(path).unwrap_or(home);
    Ok(volume.join(".Trashes").join(uid.to_string()))
}

#[cfg(target_os = "macos")]
fn macos_volume(path: &Path) -> Option<PathBuf> {
    let text = path.to_string_lossy();
    let rest = text.strip_prefix("/Volumes/")?;
    let name = rest.split('/').next()?;
    if name.is_empty() {
        return None;
    }
    Some(PathBuf::from("/Volumes").join(name))
}

#[cfg(windows)]
fn os_has_bin(path: &Path) -> bool {
    let Some(root) = volume_root(path) else {
        return false;
    };
    let kind = drive_type(&root);
    let recycle = crate::fs_engine::path_present(&root.join("$Recycle.Bin"));
    volume_has_recycle_bin(kind, recycle) && !recycle_policy_blocks(path)
}

#[cfg(windows)]
fn os_trash(path: &Path) -> Result<TrashMove, TrashError> {
    let mut batch = windows_trash_many(std::slice::from_ref(&path.to_path_buf()));
    if let Some(item) = batch.recorded.pop() {
        return Ok(TrashMove::Recorded(item));
    }
    if batch.untracked.pop().is_some() {
        return Ok(TrashMove::Untracked);
    }
    Err(batch.failed.pop().map(|err| err.1).unwrap_or(TrashError::NoBin))
}

#[cfg(windows)]
fn windows_trash_many(paths: &[PathBuf]) -> TrashBatch {
    let mut batch = TrashBatch::default();
    let mut todo = Vec::new();
    for path in paths {
        if !crate::fs_engine::path_present(path) {
            continue;
        }
        if !os_has_bin(path) {
            batch.failed.push((path.clone(), TrashError::NoBin));
            continue;
        }
        todo.push(path.clone());
    }
    if todo.is_empty() {
        return batch;
    }
    let before_dirs = sid_dirs_of(&todo);
    let before = match list_recycle_info(&before_dirs) {
        Ok(list) => list.into_iter().collect::<HashSet<_>>(),
        Err(()) => {
            for path in todo {
                batch.failed.push((
                    path,
                    TrashError::Failed("could not read the recycle bin".to_string()),
                ));
            }
            return batch;
        }
    };
    let _deleted = shell_delete_allow_undo(&todo);
    // The shell call can create a SID folder. List again afterwards.
    let after_dirs = sid_dirs_of(&todo);
    let after = match list_recycle_info(&after_dirs) {
        Ok(list) => list,
        Err(()) => {
            for path in &todo {
                if crate::fs_engine::path_present(path) {
                    batch.failed.push((
                        path.clone(),
                        TrashError::Failed("could not read the recycle bin".to_string()),
                    ));
                } else {
                    batch.untracked.push(path.clone());
                }
            }
            return batch;
        }
    };
    for path in &todo {
        let wanted = canonical_original(path);
        match newest_recycle_item(&after, &before, &wanted) {
            Some(item) => batch.recorded.push(item),
            None if crate::fs_engine::path_present(path) => batch.failed.push((
                path.clone(),
                TrashError::Failed(format!(
                    "could not move {} to the recycle bin",
                    path.display()
                )),
            )),
            None => batch.untracked.push(path.clone()),
        }
    }
    batch
}

#[cfg(windows)]
fn sid_dirs_of(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for path in paths {
        for dir in recycle_sid_dirs(path) {
            if !dirs.iter().any(|have| have == &dir) {
                dirs.push(dir);
            }
        }
    }
    dirs
}

#[cfg(windows)]
fn volume_root(path: &Path) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let mut out = vec![0u16; 512];
    // SAFETY: `wide` is NUL-terminated and lives across the call. `out` is a
    // writable buffer of 512 wide characters, which is the size passed in.
    let ok = unsafe { GetVolumePathNameW(wide.as_ptr(), out.as_mut_ptr(), out.len() as u32) };
    if ok == 0 {
        return None;
    }
    let end = out.iter().position(|unit| *unit == 0).unwrap_or(out.len());
    Some(PathBuf::from(String::from_utf16_lossy(&out[..end])))
}

#[cfg(windows)]
fn drive_type(root: &Path) -> u32 {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    let wide: Vec<u16> = root.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: `wide` is a NUL-terminated path and lives across the call.
    unsafe { GetDriveTypeW(wide.as_ptr()) }
}

#[cfg(windows)]
fn recycle_sid_dirs(path: &Path) -> Vec<PathBuf> {
    let Some(root) = volume_root(path) else {
        return Vec::new();
    };
    let bin = root.join("$Recycle.Bin");
    let Ok(entries) = fs::read_dir(&bin) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| entry.ok())
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect()
}

#[cfg(windows)]
fn list_recycle_info(dirs: &[PathBuf]) -> Result<Vec<PathBuf>, ()> {
    let mut names = Vec::new();
    for dir in dirs {
        let entries = fs::read_dir(dir).map_err(|_| ())?;
        for entry in entries {
            let entry = entry.map_err(|_| ())?;
            let text = entry.file_name();
            let text = text.to_string_lossy();
            if text.starts_with("$I") {
                names.push(entry.path());
            }
        }
    }
    Ok(names)
}

/// Newest `$I` whose header path is `original` and that was not in `before`.
/// FILETIME at offset 16 picks the winner. Hash order does not.
#[cfg(windows)]
fn newest_recycle_item(
    after: &[PathBuf],
    before: &HashSet<PathBuf>,
    original: &Path,
) -> Option<Trashed> {
    let mut best: Option<(u64, PathBuf, PathBuf)> = None;
    for info in after {
        if before.contains(info) {
            continue;
        }
        let Ok(bytes) = fs::read(info) else {
            continue;
        };
        let Some(parsed) = parse_recycle_info(&bytes) else {
            continue;
        };
        if !same_original(Path::new(&parsed), original) {
            continue;
        }
        let stored = recycle_data_path(info)?;
        if !crate::fs_engine::path_present(&stored) {
            continue;
        }
        let when = recycle_deleted_at(&bytes).unwrap_or(0);
        let replace = best.as_ref().is_none_or(|(old, _, _)| when >= *old);
        if replace {
            best = Some((when, stored, info.clone()));
        }
    }
    let (_, stored, info) = best?;
    Some(Trashed {
        original: original.to_path_buf(),
        stored,
        info: Some(info),
    })
}

#[cfg(windows)]
fn recycle_policy_blocks(path: &Path) -> bool {
    let (nuke, max) = read_recycle_policy(path);
    let used = query_recycle_bytes(path);
    let file_bytes = fs::symlink_metadata(path).map(|meta| meta.len()).unwrap_or(0);
    recycle_would_nuke(nuke, max, used, file_bytes)
}

#[cfg(windows)]
fn query_recycle_bytes(path: &Path) -> u64 {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{SHQUERYRBINFO, SHQueryRecycleBinW};
    let Some(root) = volume_root(path) else {
        return 0;
    };
    let wide: Vec<u16> = root.as_os_str().encode_wide().chain([0]).collect();
    let mut info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        i64Size: 0,
        i64NumItems: 0,
    };
    // SAFETY: `wide` is NUL-terminated and lives across the call. `info` is
    // a SHQUERYRBINFO with `cbSize` set. The call only reads the bin size.
    let hr = unsafe { SHQueryRecycleBinW(wide.as_ptr(), &mut info) };
    if hr < 0 {
        return 0;
    }
    u64::try_from(info.i64Size).unwrap_or(0)
}

#[cfg(windows)]
fn read_recycle_policy(path: &Path) -> (bool, Option<u64>) {
    let global = reg_dword(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\BitBucket",
        "NukeOnDelete",
    );
    let policy = reg_dword(
        "Software\\Microsoft\\Windows\\CurrentVersion\\Policies\\Explorer",
        "NoRecycleFiles",
    );
    let mut nuke = global == Some(1) || policy == Some(1);
    let mut max = None;
    if let Some(guid) = volume_guid(path) {
        let key = format!(
            "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\BitBucket\\Volume\\{guid}"
        );
        if reg_dword(&key, "NukeOnDelete") == Some(1) {
            nuke = true;
        }
        max = reg_dword(&key, "MaxCapacity").map(u64::from);
    }
    (nuke, max)
}

#[cfg(windows)]
fn volume_guid(path: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetVolumeNameForVolumeMountPointW;
    let root = volume_root(path)?;
    let wide: Vec<u16> = root.as_os_str().encode_wide().chain([0]).collect();
    let mut out = vec![0u16; 64];
    // SAFETY: `wide` and `out` live across the call. `out` holds 64 wide
    // characters, which is the length passed in.
    let ok = unsafe {
        GetVolumeNameForVolumeMountPointW(wide.as_ptr(), out.as_mut_ptr(), out.len() as u32)
    };
    if ok == 0 {
        return None;
    }
    let end = out.iter().position(|unit| *unit == 0).unwrap_or(out.len());
    let text = String::from_utf16_lossy(&out[..end]);
    let start = text.find('{')?;
    let stop = text.find('}')?;
    Some(text[start..=stop].to_string())
}

#[cfg(windows)]
fn reg_dword(subkey: &str, value: &str) -> Option<u32> {
    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(
            hkey: isize,
            subkey: *const u16,
            value: *const u16,
            flags: u32,
            ty: *mut u32,
            data: *mut core::ffi::c_void,
            len: *mut u32,
        ) -> i32;
    }
    const HKEY_CURRENT_USER: isize = 0x8000_0001_u32 as isize;
    const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
    let wide = |text: &str| text.encode_utf16().chain([0]).collect::<Vec<_>>();
    let sub = wide(subkey);
    let name = wide(value);
    let mut data = 0u32;
    let mut len = 4u32;
    let mut ty = 0u32;
    // SAFETY: both strings are NUL-terminated and live across the call.
    // `data` is a DWORD and `len` is 4. The key is HKCU, which this process
    // may read. A missing value returns a non-zero code and is ignored.
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            sub.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            &mut ty,
            &mut data as *mut u32 as *mut core::ffi::c_void,
            &mut len,
        )
    };
    (rc == 0).then_some(data)
}

#[cfg(windows)]
fn shell_delete_allow_undo(paths: &[PathBuf]) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{
        FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOCONFIRMMKDIR, FOF_NOERRORUI, FOF_SILENT,
        FOF_WANTNUKEWARNING, FO_DELETE, SHFILEOPSTRUCTW, SHFileOperationW,
    };
    let mut from: Vec<u16> = Vec::new();
    for path in paths {
        from.extend(path.as_os_str().encode_wide());
        from.push(0);
    }
    from.push(0);
    let mut op = SHFILEOPSTRUCTW {
        hwnd: std::ptr::null_mut(),
        wFunc: FO_DELETE,
        pFrom: from.as_ptr(),
        pTo: std::ptr::null(),
        // `FILEOPERATION_FLAGS` is a `u32`. The struct stores the same bits in a `u16`.
        fFlags: (FOF_ALLOWUNDO
            | FOF_NOCONFIRMATION
            | FOF_SILENT
            | FOF_NOERRORUI
            | FOF_NOCONFIRMMKDIR
            | FOF_WANTNUKEWARNING) as u16,
        fAnyOperationsAborted: 0,
        hNameMappings: std::ptr::null_mut(),
        lpszProgressTitle: std::ptr::null(),
    };
    // SAFETY: `op` is a fully initialised `SHFILEOPSTRUCTW`. `pFrom` points at
    // `from`, a double-NUL-terminated wide path that lives across the call.
    // `FO_DELETE` with `FOF_ALLOWUNDO` moves that path to the recycle bin and
    // does not follow a link into the file it names. No progress title is read.
    let code = unsafe { SHFileOperationW(&mut op) };
    code == 0 && op.fAnyOperationsAborted == 0
}

/// An empty `root` means the real system trash. Anything else is a directory
/// this test uses instead, and `available` false refuses the move.
#[cfg(test)]
#[derive(Clone)]
struct TestOverride {
    root: PathBuf,
    available: bool,
    /// Paths under this directory report no trash. Other paths still move.
    no_bin_under: Option<PathBuf>,
    /// The move returns [`TrashMove::Untracked`] and is not a recorded success.
    untracked: bool,
}

#[cfg(test)]
std::thread_local! {
    static TEST_BIN: std::cell::RefCell<Option<TestOverride>> = const { std::cell::RefCell::new(None) };
    static ISOLATED: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Use `root` as the trash until the guard drops. `available` false is a
/// volume with no trash: the file stays put.
#[cfg(test)]
#[must_use]
pub(crate) fn override_bin(root: PathBuf, available: bool) -> BinGuard {
    let previous = TEST_BIN.with(|slot| {
        slot.borrow_mut().replace(TestOverride {
            root,
            available,
            no_bin_under: None,
            untracked: false,
        })
    });
    BinGuard { previous }
}

/// The real system trash, until the guard drops.
#[cfg(test)]
#[must_use]
pub(crate) fn use_system_trash() -> BinGuard {
    let previous = TEST_BIN.with(|slot| {
        slot.borrow_mut().replace(TestOverride {
            root: PathBuf::new(),
            available: true,
            no_bin_under: None,
            untracked: false,
        })
    });
    BinGuard { previous }
}

/// The operating-system call is replaced by [`TrashMove::Untracked`].
/// The file is moved aside, and nothing is recorded for undo.
#[cfg(test)]
#[must_use]
pub(crate) fn override_untracked() -> BinGuard {
    let previous = TEST_BIN.with(|slot| {
        slot.borrow_mut().replace(TestOverride {
            root: PathBuf::new(),
            available: true,
            no_bin_under: None,
            untracked: true,
        })
    });
    BinGuard { previous }
}

/// True when this test moves the file itself. Asking must not move it:
/// [`trash_many`] checks every path before it moves any of them.
#[cfg(test)]
fn test_owns_trash(path: &Path) -> bool {
    let mode = TEST_BIN.with(|slot| slot.borrow().clone());
    match mode {
        Some(bin) if under_no_bin(path, &bin) => true,
        Some(bin) if bin.untracked => true,
        Some(bin) if bin.root.as_os_str().is_empty() && bin.no_bin_under.is_none() => false,
        Some(_) | None => true,
    }
}

/// `None` means call the operating system. `Some` is the test outcome.
#[cfg(test)]
fn test_trash(path: &Path) -> Option<Result<TrashMove, TrashError>> {
    let mode = TEST_BIN.with(|slot| slot.borrow().clone());
    match mode {
        Some(bin) if under_no_bin(path, &bin) => Some(Err(TrashError::NoBin)),
        Some(bin) if bin.untracked => {
            let dir = if bin.root.as_os_str().is_empty() {
                isolated_root()
            } else {
                bin.root.clone()
            };
            let _ = move_into_dir(path, &dir);
            Some(Ok(TrashMove::Untracked))
        }
        Some(bin) if bin.root.as_os_str().is_empty() && bin.no_bin_under.is_none() => None,
        Some(bin) if !bin.available => Some(Err(TrashError::NoBin)),
        Some(bin) if bin.root.as_os_str().is_empty() => {
            Some(move_into_dir(path, &isolated_root()).map(TrashMove::Recorded))
        }
        Some(bin) => Some(move_into_dir(path, &bin.root).map(TrashMove::Recorded)),
        None => Some(move_into_dir(path, &isolated_root()).map(TrashMove::Recorded)),
    }
}

#[cfg(test)]
fn under_no_bin(path: &Path, bin: &TestOverride) -> bool {
    bin.no_bin_under
        .as_ref()
        .is_some_and(|prefix| path.starts_with(prefix))
}

/// `None` means ask the operating system.
#[cfg(test)]
fn test_has_bin(path: &Path) -> Option<bool> {
    let mode = TEST_BIN.with(|slot| slot.borrow().clone());
    match mode {
        Some(bin) if under_no_bin(path, &bin) => Some(false),
        Some(bin) if bin.root.as_os_str().is_empty() && bin.no_bin_under.is_none() => None,
        Some(bin) => Some(bin.available),
        None => Some(true),
    }
}

/// Paths under `prefix` have no trash. Everything else still uses the
/// isolated bin, so one selection can mix the two.
#[cfg(test)]
#[must_use]
pub(crate) fn override_no_bin_under(prefix: PathBuf) -> BinGuard {
    let previous = TEST_BIN.with(|slot| {
        slot.borrow_mut().replace(TestOverride {
            root: PathBuf::new(),
            available: true,
            no_bin_under: Some(prefix),
            untracked: false,
        })
    });
    BinGuard { previous }
}

#[cfg(test)]
fn isolated_root() -> PathBuf {
    ISOLATED.with(|slot| {
        if let Some(path) = slot.borrow().clone() {
            return path;
        }
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("aifm-trash-{}-{n}", std::process::id()));
        let _ = fs::create_dir_all(&path);
        *slot.borrow_mut() = Some(path.clone());
        path
    })
}

#[cfg(test)]
pub(crate) struct BinGuard {
    previous: Option<TestOverride>,
}

#[cfg(test)]
impl Drop for BinGuard {
    fn drop(&mut self) {
        TEST_BIN.with(|slot| *slot.borrow_mut() = self.previous.take());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fixed_disk_has_a_recycle_bin_and_a_network_disk_does_not() {
        assert!(volume_has_recycle_bin(3, false));
        assert!(volume_has_recycle_bin(3, true));
        assert!(!volume_has_recycle_bin(4, true));
        assert!(!volume_has_recycle_bin(5, true));
        assert!(!volume_has_recycle_bin(6, true));
        assert!(!volume_has_recycle_bin(0, true));
        assert!(!volume_has_recycle_bin(1, true));
    }

    #[test]
    fn a_removable_disk_needs_a_recycle_directory() {
        assert!(volume_has_recycle_bin(2, true));
        assert!(!volume_has_recycle_bin(2, false));
    }

    #[test]
    fn a_windows_10_recycle_record_keeps_the_original_path() {
        let path = "C:\\files\\a.txt";
        let units: Vec<u16> = path.encode_utf16().chain([0]).collect();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&2i64.to_le_bytes());
        bytes.extend_from_slice(&4i64.to_le_bytes());
        bytes.extend_from_slice(&0i64.to_le_bytes());
        bytes.extend_from_slice(&(units.len() as u32).to_le_bytes());
        for unit in units {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        assert_eq!(parse_recycle_info(&bytes).as_deref(), Some(path));
        assert_eq!(
            recycle_data_path(Path::new("C:\\$Recycle.Bin\\S-1\\$IABCDEF.txt")).as_deref(),
            Some(Path::new("C:\\$Recycle.Bin\\S-1\\$RABCDEF.txt"))
        );
    }

    #[test]
    fn a_vista_recycle_record_stops_at_the_first_nul() {
        let mut bytes = vec![0u8; 24 + 8];
        bytes[0] = 1;
        bytes[24] = b'C';
        bytes[26] = b':';
        bytes[28] = b'\\';
        bytes[30] = b'a';
        assert_eq!(parse_recycle_info(&bytes).as_deref(), Some("C:\\a"));
    }

    /// Formats from libyal's "Windows Recycle.Bin file formats":
    /// <https://github.com/libyal/dtformats/blob/main/documentation/Windows%20Recycle.Bin%20file%20formats.asciidoc>
    /// Version 1 is the Vista header (path at offset 24). Version 2 is the
    /// Windows 10 header (character count at offset 24, path at 28). The
    /// deletion FILETIME is the little-endian u64 at offset 16 in both.
    #[test]
    fn recycle_info_fixtures_cover_both_versions_and_reject_bad_bytes() {
        let long = format!("C:\\files\\{}", "n".repeat(300));
        let v1 = recycle_v1(&long, 0x0102_0304_0506_0708);
        assert_eq!(parse_recycle_info(&v1).as_deref(), Some(long.as_str()));
        assert_eq!(recycle_deleted_at(&v1), Some(0x0102_0304_0506_0708));
        let v2 = recycle_v2("D:\\b.txt", 9);
        assert_eq!(parse_recycle_info(&v2).as_deref(), Some("D:\\b.txt"));
        assert_eq!(recycle_deleted_at(&v2), Some(9));
        assert!(parse_recycle_info(&3i64.to_le_bytes()).is_none());
        let mut bad = recycle_v2("D:\\b.txt", 1);
        bad[24..28].copy_from_slice(&50u32.to_le_bytes());
        assert!(parse_recycle_info(&bad).is_none(), "a truncated path length");
        assert!(parse_recycle_info(&v2[..20]).is_none());
        assert!(recycle_deleted_at(&v2[..20]).is_none());
    }

    fn recycle_v1(path: &str, when: u64) -> Vec<u8> {
        let units: Vec<u16> = path.encode_utf16().chain([0]).collect();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&1i64.to_le_bytes());
        bytes.extend_from_slice(&0i64.to_le_bytes());
        bytes.extend_from_slice(&when.to_le_bytes());
        for unit in units {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes
    }

    fn recycle_v2(path: &str, when: u64) -> Vec<u8> {
        let units: Vec<u16> = path.encode_utf16().chain([0]).collect();
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&2i64.to_le_bytes());
        bytes.extend_from_slice(&0i64.to_le_bytes());
        bytes.extend_from_slice(&when.to_le_bytes());
        bytes.extend_from_slice(&(units.len() as u32).to_le_bytes());
        for unit in units {
            bytes.extend_from_slice(&unit.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn another_volume_without_a_writable_trash_is_not_a_bin() {
        assert!(linux_trash_available(true, false, false, false));
        assert!(linux_trash_available(false, true, false, false));
        assert!(linux_trash_available(false, false, true, false));
        assert!(linux_trash_available(false, false, false, true));
        assert!(!linux_trash_available(false, false, false, false));
    }

    #[test]
    fn a_disabled_or_full_recycle_bin_is_a_nuke() {
        assert!(recycle_would_nuke(true, Some(100), 0, 1));
        assert!(recycle_would_nuke(false, Some(0), 0, 1));
        assert!(recycle_would_nuke(false, Some(1), 1024 * 1024, 1));
        assert!(!recycle_would_nuke(false, Some(1), 0, 1));
        assert!(!recycle_would_nuke(false, None, u64::MAX, u64::MAX));
    }

    #[test]
    fn unique_names_stop_instead_of_reusing_the_original() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.txt"), b"1").unwrap();
        fs::write(dir.path().join("a 2.txt"), b"2").unwrap();
        let err = unique_name(dir.path(), OsStr::new("a.txt"), 3).unwrap_err();
        assert!(matches!(err, TrashError::Failed(_)));
        assert_eq!(fs::read(dir.path().join("a.txt")).unwrap(), b"1");
    }

    #[test]
    fn a_trashinfo_file_names_the_bytes_beside_it() {
        let info = Path::new("/home/me/.local/share/Trash/info/note.trashinfo");
        assert_eq!(
            freedesktop_files_path(info).as_deref(),
            Some(Path::new("/home/me/.local/share/Trash/files/note"))
        );
        assert!(freedesktop_files_path(Path::new("/tmp/note.trashinfo")).is_none());
    }

    #[test]
    fn the_isolated_bin_moves_a_file_and_puts_it_back() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.txt");
        fs::write(&file, b"hello").unwrap();
        let moved = trash_path(&file).unwrap();
        let TrashMove::Recorded(item) = moved else {
            panic!("the test bin did not record the file");
        };
        assert!(!file.exists());
        assert_eq!(fs::read(&item.stored).unwrap(), b"hello");
        restore(&item).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"hello");
        assert!(!item.stored.exists());
    }

    #[test]
    fn a_folder_and_a_second_file_both_come_back() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("dir");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("in.txt"), b"in").unwrap();
        let other = tmp.path().join("b.txt");
        fs::write(&other, b"b").unwrap();
        let first = match trash_path(&folder).unwrap() {
            TrashMove::Recorded(item) => item,
            TrashMove::Untracked => panic!("untracked"),
        };
        let second = match trash_path(&other).unwrap() {
            TrashMove::Recorded(item) => item,
            TrashMove::Untracked => panic!("untracked"),
        };
        assert!(!folder.exists() && !other.exists());
        restore(&second).unwrap();
        restore(&first).unwrap();
        assert_eq!(fs::read(folder.join("in.txt")).unwrap(), b"in");
        assert_eq!(fs::read(&other).unwrap(), b"b");
    }

    #[test]
    fn restore_does_not_overwrite_a_name_that_came_back() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.txt");
        fs::write(&file, b"old").unwrap();
        let item = match trash_path(&file).unwrap() {
            TrashMove::Recorded(item) => item,
            TrashMove::Untracked => panic!("untracked"),
        };
        fs::write(&file, b"new").unwrap();
        assert_eq!(restore(&item), Err(TrashError::Conflict));
        assert_eq!(fs::read(&file).unwrap(), b"new");
        assert_eq!(fs::read(&item.stored).unwrap(), b"old");
    }

    #[test]
    fn a_volume_without_a_bin_leaves_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("bin");
        fs::create_dir(&root).unwrap();
        let _guard = override_bin(root, false);
        let file = tmp.path().join("a.txt");
        fs::write(&file, b"stay").unwrap();
        assert!(!has_bin(&file));
        assert_eq!(trash_path(&file), Err(TrashError::NoBin));
        assert_eq!(fs::read(&file).unwrap(), b"stay");
    }

    #[test]
    fn the_system_trash_hook_asks_the_operating_system() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("a.txt");
        fs::write(&file, b"x").unwrap();
        let _guard = use_system_trash();
        assert!(has_bin(&file));
        drop(_guard);
        assert!(file.exists(), "asking about the bin moved the file");
    }

    #[test]
    fn an_override_bin_is_where_the_file_goes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("bin");
        fs::create_dir(&root).unwrap();
        let _guard = override_bin(root.clone(), true);
        let file = tmp.path().join("a.txt");
        fs::write(&file, b"x").unwrap();
        assert!(has_bin(&file));
        let TrashMove::Recorded(item) = trash_path(&file).unwrap() else {
            panic!("untracked");
        };
        assert!(item.stored.starts_with(&root));
        assert!(!file.exists());
    }
}
