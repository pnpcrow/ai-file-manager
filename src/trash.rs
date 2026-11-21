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
#[cfg(any(test, target_os = "linux", target_os = "macos"))]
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
    let stored = unique_name(dir, name);
    put_back(path, &stored)?;
    Ok(Trashed {
        original: path.to_path_buf(),
        stored,
        info: None,
    })
}

#[cfg(any(test, target_os = "macos"))]
fn unique_name(dir: &Path, name: &OsStr) -> PathBuf {
    let first = dir.join(name);
    if !crate::fs_engine::path_present(&first) {
        return first;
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
    for n in 2..10_000u32 {
        let mut candidate = OsString::from(format!("{stem} {n}"));
        if let Some(ext) = &ext {
            candidate.push(ext);
        }
        let path = dir.join(candidate);
        if !crate::fs_engine::path_present(&path) {
            return path;
        }
    }
    dir.join(name)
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
    if crate::fs_engine::path_present(to) {
        return Err(TrashError::Conflict);
    }
    crate::fs_engine::copy_path_recursive(from, to)
        .map_err(|err| TrashError::Failed(err.to_string()))?;
    if let Err(err) = crate::fs_engine::delete_path(from) {
        return Err(TrashError::Failed(err));
    }
    Ok(())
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
fn os_has_bin(_path: &Path) -> bool {
    // The FreeDesktop home trash accepts a file from another volume. A
    // refusal from the crate, with the file still in place, is `NoBin`.
    true
}

#[cfg(target_os = "linux")]
fn os_trash(path: &Path) -> Result<TrashMove, TrashError> {
    let wanted = canonical_original(path);
    let before = trash_ids();
    if let Err(err) = trash::delete(path) {
        return Err(map_trash_error(err, path));
    }
    let Some(found) = find_new_linux_item(&wanted, &before) else {
        return Ok(TrashMove::Untracked);
    };
    Ok(TrashMove::Recorded(found))
}

#[cfg(target_os = "linux")]
fn trash_ids() -> HashSet<OsString> {
    trash::os_limited::list()
        .map(|items| items.into_iter().map(|item| item.id).collect())
        .unwrap_or_default()
}

#[cfg(target_os = "linux")]
fn find_new_linux_item(original: &Path, before: &HashSet<OsString>) -> Option<Trashed> {
    let items = trash::os_limited::list().ok()?;
    let mut matches: Vec<_> = items
        .into_iter()
        .filter(|item| !before.contains(&item.id) && same_original(&item.original_path(), original))
        .collect();
    matches.sort_by_key(|item| item.time_deleted);
    let item = matches.into_iter().next_back()?;
    let info = PathBuf::from(&item.id);
    let stored = freedesktop_files_path(&info)?;
    crate::fs_engine::path_present(&stored).then_some(Trashed {
        original: original.to_path_buf(),
        stored,
        info: Some(info),
    })
}

#[cfg(target_os = "linux")]
fn map_trash_error(err: trash::Error, path: &Path) -> TrashError {
    if !crate::fs_engine::path_present(path) {
        return TrashError::Gone;
    }
    match err {
        trash::Error::TargetedRoot | trash::Error::FileSystem { .. } => TrashError::NoBin,
        other => TrashError::Failed(other.to_string()),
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
    macos_trash_dir(path).is_ok()
}

#[cfg(target_os = "macos")]
fn os_trash(path: &Path) -> Result<TrashMove, TrashError> {
    let dir = macos_trash_dir(path).map_err(|_| TrashError::NoBin)?;
    Ok(TrashMove::Recorded(move_into_dir(path, &dir)?))
}

#[cfg(target_os = "macos")]
fn macos_trash_dir(path: &Path) -> io::Result<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let home = dirs::home_dir().ok_or_else(|| io::Error::other("no home directory"))?;
    let file_dev = fs::symlink_metadata(path)?.dev();
    let home_dev = fs::metadata(&home)?.dev();
    if file_dev == home_dev {
        let dir = home.join(".Trash");
        fs::create_dir_all(&dir)?;
        return Ok(dir);
    }
    // SAFETY: `getuid` takes no pointer and only returns the process user id.
    let uid = unsafe { libc::getuid() };
    let volume = macos_volume(path).unwrap_or(home);
    let dir = volume.join(".Trashes").join(uid.to_string());
    fs::create_dir_all(&dir)?;
    Ok(dir)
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
    volume_has_recycle_bin(kind, recycle)
}

#[cfg(windows)]
fn os_trash(path: &Path) -> Result<TrashMove, TrashError> {
    if !os_has_bin(path) {
        return Err(TrashError::NoBin);
    }
    let dirs = recycle_sid_dirs(path);
    let before = list_recycle_info(&dirs);
    let deleted = shell_delete_allow_undo(path);
    if !deleted && crate::fs_engine::path_present(path) {
        return Err(TrashError::NoBin);
    }
    let wanted = canonical_original(path);
    if let Some(found) = find_new_recycle_item(&dirs, &before, &wanted) {
        return Ok(TrashMove::Recorded(found));
    }
    if crate::fs_engine::path_present(path) {
        return Err(TrashError::Failed(format!(
            "could not move {} to the recycle bin",
            path.display()
        )));
    }
    Ok(TrashMove::Untracked)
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
fn list_recycle_info(dirs: &[PathBuf]) -> HashSet<PathBuf> {
    let mut names = HashSet::new();
    for dir in dirs {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.filter_map(|entry| entry.ok()) {
            let name = entry.file_name();
            let text = name.to_string_lossy();
            if text.starts_with("$I") {
                names.insert(entry.path());
            }
        }
    }
    names
}

#[cfg(windows)]
fn find_new_recycle_item(
    dirs: &[PathBuf],
    before: &HashSet<PathBuf>,
    original: &Path,
) -> Option<Trashed> {
    let after = list_recycle_info(dirs);
    for info in after {
        if before.contains(&info) {
            continue;
        }
        let Ok(bytes) = fs::read(&info) else {
            continue;
        };
        let Some(parsed) = parse_recycle_info(&bytes) else {
            continue;
        };
        if !same_original(Path::new(&parsed), original) {
            continue;
        }
        let stored = recycle_data_path(&info)?;
        if !crate::fs_engine::path_present(&stored) {
            continue;
        }
        return Some(Trashed {
            original: original.to_path_buf(),
            stored,
            info: Some(info),
        });
    }
    None
}

#[cfg(windows)]
fn shell_delete_allow_undo(path: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{
        FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOCONFIRMMKDIR, FOF_NOERRORUI, FOF_SILENT,
        FO_DELETE, SHFILEOPSTRUCTW, SHFileOperationW,
    };
    let mut from: Vec<u16> = path.as_os_str().encode_wide().collect();
    from.push(0);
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
            | FOF_NOCONFIRMMKDIR) as u16,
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
        })
    });
    BinGuard { previous }
}

/// `None` means call the operating system. `Some` is the test outcome.
#[cfg(test)]
fn test_trash(path: &Path) -> Option<Result<TrashMove, TrashError>> {
    let mode = TEST_BIN.with(|slot| slot.borrow().clone());
    match mode {
        Some(bin) if under_no_bin(path, &bin) => Some(Err(TrashError::NoBin)),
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
