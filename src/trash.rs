//! Move a file into the system trash, and put it back on undo.
//!
//! Windows calls `SHFileOperationW` with `FO_DELETE` and `FOF_ALLOWUNDO`, then
//! finds the new `$I` / `$R` pair and moves `$R` back. A path with no new
//! `$I` is a failure, including when the shell reports an error after moving
//! some of the other paths. Linux writes the
//! FreeDesktop trash directly: the home trash for the home filesystem, and
//! that volume's own trash otherwise. It does not copy another volume into
//! the home trash. macOS asks `NSFileManager` `trashItemAtURL` and restores
//! from the `resultingItemURL` that call returns. A volume with no trash
//! returns [`TrashError::NoBin`] and leaves the file where it was, so the
//! caller can ask before a permanent delete. A trash directory that is not
//! safe to use is [`TrashError::Refused`]: the file stays and that is a
//! failure, not a permanent-delete question. `renameat2` missing on the
//! filesystem is [`TrashError::Unsupported`], which is the only place
//! failure that asks.
//!
//! Tests do not touch the real trash. They move into a directory unless a
//! test asks for the system trash.

use std::collections::HashMap;
#[cfg(windows)]
use std::collections::HashSet;
use std::ffi::OsStr;
#[cfg(any(test, target_os = "macos"))]
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// What `info` contains. A Windows `$I` file is not a FreeDesktop `.trashinfo`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrashRecord {
    /// No sidecar. Undo moves `stored` back to `original`.
    Plain,
    /// FreeDesktop `.trashinfo`. Undo reads `Path` and it must match `original`.
    TrashInfo,
    /// Windows `$I`. Undo moves `$R` (`stored`) back to `original`.
    RecycleInfo,
}

/// One file or folder that went to the trash. Undo moves `stored` back to
/// `original` and removes `info` when that sidecar exists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trashed {
    pub original: PathBuf,
    pub stored: PathBuf,
    pub info: Option<PathBuf>,
    pub record: TrashRecord,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrashError {
    /// Already not on disk. Nothing was moved.
    Gone,
    /// This volume has no trash. The file is still at the original path.
    /// The app may ask, then delete it for good. A trash that exists but is
    /// not safe to use is [`Self::Refused`], not this.
    NoBin,
    /// `renameat2` is not implemented on this filesystem. The file is still
    /// at the original path. This is the only place failure that asks before
    /// a permanent delete.
    Unsupported,
    /// The trash directory is not safe to use (a link, another user's
    /// directory, a permission error, or a check that failed). The file stays.
    /// This is a failure. It must not be offered as a permanent delete.
    Refused,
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
    let mut cache = BinCache::new();
    cache.has_bin(path, None)
}

/// Bin answers for `paths`, in the same order. Files that share a parent
/// folder share one volume lookup. The answer for each path is the same as
/// [`has_bin`].
pub fn has_bin_each(paths: &[PathBuf]) -> Vec<bool> {
    let mut cache = BinCache::new();
    paths.iter().map(|path| cache.has_bin(path, None)).collect()
}

/// Same answers as [`has_bin_each`], using metadata the caller already read.
/// `metas` is aligned with `paths`. `None` means that path was missing.
pub(crate) fn has_bin_each_known(paths: &[PathBuf], metas: &[Option<fs::Metadata>]) -> Vec<bool> {
    let mut cache = BinCache::new();
    paths
        .iter()
        .enumerate()
        .map(|(index, path)| cache.has_bin(path, metas.get(index).map(|meta| meta.as_ref())))
        .collect()
}

/// Parent folder whose volume decides the bin. A mount folder, a junction,
/// another drive, and a UNC share can differ from the folder beside them, so
/// the cache key is the parent and not the volume guessed from the spelling.
fn bin_parent(path: &Path) -> PathBuf {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| path.to_path_buf())
}

/// Path passed to `volume_root`. A regular file sits on its parent's volume,
/// so files in one folder share one lookup. A directory, a link, or a missing
/// path is queried as itself: the directory may be the mount point, and
/// `GetVolumePathNameW` was called on that path before.
fn volume_query_path(path: &Path, meta: Option<&fs::Metadata>) -> PathBuf {
    match meta {
        Some(meta) if meta.file_type().is_file() => bin_parent(path),
        _ => path.to_path_buf(),
    }
}

struct BinCache {
    roots: HashMap<PathBuf, Option<PathBuf>>,
    #[cfg(windows)]
    volumes: HashMap<PathBuf, Option<VolumeBin>>,
}

#[cfg(windows)]
struct VolumeBin {
    kind: u32,
    recycle: bool,
    nuke: bool,
    max: Option<u64>,
    used: Option<u64>,
}

impl BinCache {
    fn new() -> Self {
        Self {
            roots: HashMap::new(),
            #[cfg(windows)]
            volumes: HashMap::new(),
        }
    }

    fn has_bin(&mut self, path: &Path, known: Option<Option<&fs::Metadata>>) -> bool {
        let owned;
        let meta = match known {
            Some(meta) => meta,
            None => {
                owned = fs::symlink_metadata(path).ok();
                owned.as_ref()
            }
        };
        let query = volume_query_path(path, meta);
        let root = self.volume_root(&query);
        #[cfg(test)]
        if let Some(available) = test_has_bin(path) {
            let _ = root;
            return available;
        }
        self.os_has_bin(path, root.as_deref(), meta)
    }

    #[cfg(windows)]
    fn volume_root_for(&mut self, path: &Path) -> Option<PathBuf> {
        let meta = fs::symlink_metadata(path).ok();
        let query = volume_query_path(path, meta.as_ref());
        self.volume_root(&query)
    }

    fn volume_root(&mut self, parent: &Path) -> Option<PathBuf> {
        if let Some(root) = self.roots.get(parent) {
            return root.clone();
        }
        let root = volume_root(parent);
        self.roots.insert(parent.to_path_buf(), root.clone());
        root
    }

    fn os_has_bin(
        &mut self,
        path: &Path,
        root: Option<&Path>,
        meta: Option<&fs::Metadata>,
    ) -> bool {
        #[cfg(windows)]
        {
            let _ = path;
            self.windows_has_bin(root, meta)
        }
        #[cfg(not(windows))]
        {
            let _ = (root, meta);
            os_has_bin(path)
        }
    }

    #[cfg(windows)]
    fn windows_has_bin(&mut self, root: Option<&Path>, meta: Option<&fs::Metadata>) -> bool {
        let Some(root) = root else {
            return false;
        };
        let facts = self.volume_bin(root);
        let Some(facts) = facts else {
            return false;
        };
        if !volume_has_recycle_bin(facts.kind, facts.recycle) {
            return false;
        }
        let file_bytes = meta.map(|meta| meta.len()).unwrap_or(0);
        !recycle_query_refuses(facts.used, facts.nuke, facts.max, file_bytes)
    }

    #[cfg(windows)]
    fn volume_bin(&mut self, root: &Path) -> Option<&VolumeBin> {
        if !self.volumes.contains_key(root) {
            let facts = read_volume_bin(root);
            self.volumes.insert(root.to_path_buf(), facts);
        }
        self.volumes.get(root).and_then(|facts| facts.as_ref())
    }
}

#[cfg(windows)]
fn read_volume_bin(root: &Path) -> Option<VolumeBin> {
    let kind = drive_type(root);
    let recycle = crate::fs_engine::path_present(&root.join("$Recycle.Bin"));
    let (nuke, max) = read_recycle_policy_at(root);
    let used = query_recycle_bytes_at(root);
    Some(VolumeBin {
        kind,
        recycle,
        nuke,
        max,
        used,
    })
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
///
/// A `.trashinfo` file is read before the move. `..` and a parent that is a
/// link are refused, and the copy stays. A relative `Path` is resolved from
/// the directory that contains `.Trash` or `.Trash-$uid`, and it must match
/// `original`. A Windows `$I` record is not read as trashinfo.
pub fn restore(item: &Trashed) -> Result<(), TrashError> {
    if !crate::fs_engine::path_present(&item.stored) {
        return Err(TrashError::Gone);
    }
    let destination = match item.record {
        TrashRecord::TrashInfo => {
            let info = item.info.as_deref().ok_or_else(|| {
                TrashError::Failed("the trash record has no trashinfo".to_string())
            })?;
            let destination = destination_from_trashinfo(info)?;
            if destination != item.original {
                return Err(TrashError::Failed(
                    "the trashinfo path does not match the recorded name".to_string(),
                ));
            }
            destination
        }
        TrashRecord::RecycleInfo | TrashRecord::Plain => item.original.clone(),
    };
    if crate::fs_engine::path_present(&destination) {
        return Err(TrashError::Conflict);
    }
    if parent_is_link(&destination) {
        return Err(TrashError::Failed(format!(
            "the folder for {} is a link",
            destination.display()
        )));
    }
    if let Some(parent) = destination.parent() {
        if !parent.as_os_str().is_empty() && !crate::fs_engine::path_present(parent) {
            return Err(TrashError::Failed(format!(
                "the folder for {} is gone",
                destination.display()
            )));
        }
    }
    put_back(&item.stored, &destination)?;
    if let Some(info) = &item.info {
        let _ = fs::remove_file(info);
    }
    Ok(())
}

/// The restore path named by a FreeDesktop `.trashinfo` file.
///
/// The first line must be `[Trash Info]`. A volume trash refuses an absolute
/// `Path`. A relative `Path` is from the directory that contains `.Trash` or
/// `.Trash-$uid`, or from the directory that contains the home `Trash`.
fn destination_from_trashinfo(info: &Path) -> Result<PathBuf, TrashError> {
    let text = fs::read_to_string(info)
        .map_err(|err| TrashError::Failed(format!("could not read {}: {err}", info.display())))?;
    let encoded = trashinfo_path_value(&text)
        .ok_or_else(|| TrashError::Failed(format!("{} is not a trashinfo file", info.display())))?;
    let decoded = percent_decode_path(encoded)
        .ok_or_else(|| TrashError::Failed(format!("{} has a bad Path", info.display())))?;
    if path_escapes(&decoded) {
        return Err(TrashError::Failed(format!(
            "the trashinfo path for {} leaves its folder",
            info.display()
        )));
    }
    let anchor = trash_anchor_of_info(info).ok_or_else(|| {
        TrashError::Failed(format!(
            "the trashinfo path for {} has no folder",
            info.display()
        ))
    })?;
    if decoded.is_absolute() {
        if anchor.absolute_ok {
            return Ok(decoded);
        }
        return Err(TrashError::Failed(format!(
            "the trashinfo path for {} is absolute",
            info.display()
        )));
    }
    let root = anchor.root.canonicalize().unwrap_or(anchor.root);
    Ok(root.join(decoded))
}

/// Where a relative `Path` starts, and whether an absolute `Path` is allowed.
struct TrashAnchor {
    root: PathBuf,
    /// Home trash on this device uses an absolute path. A volume trash does not.
    absolute_ok: bool,
}

/// `$top/.Trash/$uid` and `$top/.Trash-$uid` are relative to `$top`.
/// The home `Trash` directory is relative to its parent. An absolute path is
/// only accepted for that home directory.
fn trash_anchor_of_info(info: &Path) -> Option<TrashAnchor> {
    let trash = info.parent()?.parent()?;
    let parent = trash.parent()?;
    if parent.file_name() == Some(OsStr::new(".Trash")) {
        return Some(TrashAnchor {
            root: parent.parent()?.to_path_buf(),
            absolute_ok: false,
        });
    }
    let name = trash.file_name()?;
    if name.to_string_lossy().starts_with(".Trash-") {
        return Some(TrashAnchor {
            root: parent.to_path_buf(),
            absolute_ok: false,
        });
    }
    if name == OsStr::new("Trash") {
        return Some(TrashAnchor {
            root: parent.to_path_buf(),
            absolute_ok: true,
        });
    }
    None
}

fn trashinfo_path_value(text: &str) -> Option<&str> {
    let mut lines = text.lines();
    let header = lines.next()?.trim_end_matches('\r');
    if header != "[Trash Info]" {
        return None;
    }
    lines.find_map(|line| line.trim_end_matches('\r').strip_prefix("Path="))
}

fn path_escapes(path: &Path) -> bool {
    path.components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
}

fn percent_decode_path(text: &str) -> Option<PathBuf> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            if index + 2 >= bytes.len() {
                return None;
            }
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Some(PathBuf::from(std::ffi::OsStr::from_bytes(&out)))
    }
    #[cfg(not(unix))]
    {
        Some(PathBuf::from(String::from_utf8(out).ok()?))
    }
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
        .as_chunks::<2>()
        .0
        .iter()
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
    let name = path
        .file_name()
        .ok_or_else(|| TrashError::Failed(format!("no file name for {}", path.display())))?;
    let stored = unique_name(dir, name, 10_000)?;
    put_back(path, &stored)?;
    Ok(Trashed {
        original: path.to_path_buf(),
        stored,
        info: None,
        record: TrashRecord::Plain,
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
/// `$topdir/.Trash/$uid` or an existing writable `.Trash-$uid`. A mount that
/// is only writable is not enough: the `trash` crate would create
/// `.Trash-$uid` and, on `PermissionDenied`, copy the file into the home
/// trash. This does not create anything.
#[cfg(any(test, target_os = "linux"))]
pub(crate) fn linux_trash_available(
    same_fs_as_home: bool,
    sticky_admin_with_user: bool,
    alt_writable: bool,
) -> bool {
    same_fs_as_home || sticky_admin_with_user || alt_writable
}

/// What a Windows shell delete may be called. No new `$I` is a failure.
/// That path does not use the sentence that says the file went to the trash.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellTrashClass {
    Recorded,
    Failed,
}

/// `new_info` is a new `$I` whose header names the file. The shell can
/// return a failure after moving some of the paths; those `$I` files are
/// still records. A call that leaves no `$I` is a failure either way.
pub fn classify_shell_trash(shell_ok: bool, new_info: bool) -> ShellTrashClass {
    if new_info {
        ShellTrashClass::Recorded
    } else {
        // A shell success without a new `$I` is still a failure.
        let _ = shell_ok;
        ShellTrashClass::Failed
    }
}

/// Finder `trashItemAtURL`. A returned location that is still on disk is a
/// record, including when the call reports an error after the original is
/// already gone. An error while the original is still there is a failure.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MacTrashOutcome {
    Recorded,
    Untracked,
    Failed,
}

pub fn classify_macos_trash(
    call_ok: bool,
    original_present: bool,
    url_returned: bool,
    stored_present: bool,
) -> MacTrashOutcome {
    if stored_present && (call_ok || !original_present) {
        MacTrashOutcome::Recorded
    } else if call_ok && url_returned && !stored_present {
        MacTrashOutcome::Untracked
    } else if original_present {
        MacTrashOutcome::Failed
    } else {
        MacTrashOutcome::Untracked
    }
}

/// `None` used-bytes means the bin size could not be read. That refuses the
/// move, the same as a bin that would permanently delete the file.
pub fn recycle_query_refuses(
    used_bytes: Option<u64>,
    nuke_on_delete: bool,
    max_capacity_mb: Option<u64>,
    file_bytes: u64,
) -> bool {
    match used_bytes {
        None => true,
        Some(used) => recycle_would_nuke(nuke_on_delete, max_capacity_mb, used, file_bytes),
    }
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
    let (sticky, alt) = match top.as_deref() {
        Some(top) => (sticky_user_trash(top), alt_trash_writable(top)),
        None => (false, false),
    };
    linux_trash_available(same, sticky, alt)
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
    while let Some(parent) = cur.parent() {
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

/// A real directory owned by `uid`. A symlink is not a directory here:
/// `symlink_metadata` does not follow it.
#[cfg(target_os = "linux")]
fn metadata_is_our_dir(meta: &fs::Metadata, uid: u32) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.is_dir() && !crate::conflict_resolve::metadata_is_link(meta) && meta.uid() == uid
}

#[cfg(target_os = "linux")]
fn current_uid() -> u32 {
    // SAFETY: `getuid` takes no pointer and only returns the process user id.
    unsafe { libc::getuid() }
}

/// The directory is not a link and this process owns it.
#[cfg(target_os = "linux")]
fn owned_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| metadata_is_our_dir(&meta, current_uid()))
}

#[cfg(target_os = "linux")]
fn dir_writable(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    if !owned_real_dir(path) {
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
fn same_fs_as_home(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    dirs::home_dir()
        .and_then(|home| fs::metadata(home).ok())
        .is_some_and(|home| home.dev() == meta.dev())
}

/// The volume trash this file can use. A missing directory is [`None`]:
/// the caller reports [`TrashError::NoBin`] and does not copy the file home.
#[cfg(target_os = "linux")]
fn volume_trash_dir(top: &Path) -> Option<PathBuf> {
    // SAFETY: `getuid` takes no pointer and only returns the process user id.
    let uid = unsafe { libc::getuid() };
    if sticky_user_trash(top) {
        return Some(top.join(".Trash").join(uid.to_string()));
    }
    let alt = top.join(format!(".Trash-{uid}"));
    alt_trash_writable(top).then_some(alt)
}

#[cfg(target_os = "linux")]
fn place_on_volume(path: &Path) -> Result<Trashed, TrashError> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(path).map_err(|err| map_place_err(err, path))?;
    let Some(top) = mount_top(path, meta.dev()) else {
        return Err(TrashError::NoBin);
    };
    let Some(dir) = volume_trash_dir(&top) else {
        return Err(TrashError::NoBin);
    };
    // Relative `Path` values start where `.Trash` or `.Trash-$uid` lives,
    // which is `$top`, not the `$uid` directory inside `.Trash`.
    let Some(anchor) = trash_dir_anchor(&dir) else {
        return Err(TrashError::NoBin);
    };
    place_in_trash_dir(path, &dir, Some(&anchor))
}

/// Parent of `.Trash` for `$top/.Trash/$uid`, otherwise the parent of the
/// trash directory (`.Trash-$uid` or the home `Trash`).
#[cfg(target_os = "linux")]
fn trash_dir_anchor(trash_dir: &Path) -> Option<PathBuf> {
    let parent = trash_dir.parent()?;
    if parent.file_name() == Some(OsStr::new(".Trash")) {
        return parent.parent().map(Path::to_path_buf);
    }
    Some(parent.to_path_buf())
}

/// `files/` and `info/` are real directories this process owns.
#[cfg(target_os = "linux")]
fn trash_place_ready(trash_dir: &Path) -> bool {
    owned_real_dir(trash_dir)
        && owned_real_dir(&trash_dir.join("files"))
        && owned_real_dir(&trash_dir.join("info"))
}

/// Create `path` only when nothing is there. An existing file, link, or
/// directory owned by someone else stays untouched.
#[cfg(target_os = "linux")]
fn create_owned_dir(path: &Path, src: &Path) -> Result<(), TrashError> {
    if owned_real_dir(path) {
        return Ok(());
    }
    if fs::symlink_metadata(path).is_ok() {
        return Err(TrashError::Refused);
    }
    fs::create_dir_all(path).map_err(|err| map_place_err(err, src))?;
    if owned_real_dir(path) {
        Ok(())
    } else {
        Err(TrashError::Refused)
    }
}

/// The `Path` key. Home trash keeps the absolute path. A volume trash stores
/// the path relative to `$top` (the directory that contains `.Trash` or
/// `.Trash-$uid`), with no `..` component.
#[cfg(target_os = "linux")]
fn trashinfo_original(src: &Path, volume_top: Option<&Path>) -> Result<PathBuf, TrashError> {
    let absolute = canonical_original(src);
    let Some(top) = volume_top else {
        return Ok(absolute);
    };
    let top = top.canonicalize().unwrap_or_else(|_| top.to_path_buf());
    let relative = absolute.strip_prefix(&top).map_err(|_| {
        TrashError::Failed(format!("could not move {} to the trash", src.display()))
    })?;
    if relative.as_os_str().is_empty() || path_escapes(relative) {
        return Err(TrashError::Failed(format!(
            "could not move {} to the trash",
            src.display()
        )));
    }
    Ok(relative.to_path_buf())
}

#[cfg(all(test, target_os = "linux"))]
thread_local! {
    static INJECT_RENAME_ERR: std::cell::Cell<i32> = const { std::cell::Cell::new(0) };
    static BEFORE_PLACE_RENAME: std::cell::Cell<Option<fn(&Path)>> =
        const { std::cell::Cell::new(None) };
    static AFTER_PLACE_READY: std::cell::Cell<Option<fn(&Path)>> =
        const { std::cell::Cell::new(None) };
    static FORCE_FOREIGN_DIR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) struct PlaceHookGuard;

#[cfg(all(test, target_os = "linux"))]
impl Drop for PlaceHookGuard {
    fn drop(&mut self) {
        INJECT_RENAME_ERR.with(|slot| slot.set(0));
        BEFORE_PLACE_RENAME.with(|slot| slot.set(None));
        AFTER_PLACE_READY.with(|slot| slot.set(None));
        FORCE_FOREIGN_DIR.with(|slot| slot.set(false));
    }
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn inject_rename_error(code: i32) -> PlaceHookGuard {
    INJECT_RENAME_ERR.with(|slot| slot.set(code));
    PlaceHookGuard
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn before_place_rename(hook: fn(&Path)) -> PlaceHookGuard {
    BEFORE_PLACE_RENAME.with(|slot| slot.set(Some(hook)));
    PlaceHookGuard
}

/// Runs after the pre-rename directory check and before `files/` is opened.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn after_place_ready(hook: fn(&Path)) -> PlaceHookGuard {
    AFTER_PLACE_READY.with(|slot| slot.set(Some(hook)));
    PlaceHookGuard
}

/// Later `fd_is_our_dir` calls refuse the directory, as if another user owned it.
/// The flag stays until the place-hook guard drops.
#[cfg(all(test, target_os = "linux"))]
fn mark_dir_foreign() {
    FORCE_FOREIGN_DIR.with(|slot| slot.set(true));
}

/// `sync_dir` and the `files/` fd check both see another user's directory
/// until the guard drops.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn force_foreign_dir() -> PlaceHookGuard {
    mark_dir_foreign();
    PlaceHookGuard
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) fn mark_files_foreign(_: &Path) {
    mark_dir_foreign();
}

/// A filesystem that does not implement `renameat2` reports one of these.
/// That is not a reason to fall back to a rename that replaces a file.
#[cfg(target_os = "linux")]
fn rename_unsupported(err: &io::Error) -> bool {
    matches!(
        err.raw_os_error(),
        Some(code) if code == libc::EINVAL || code == libc::ENOSYS || code == libc::EOPNOTSUPP
    )
}

/// Open `path` only when it is a real directory. A symlink is refused.
#[cfg(target_os = "linux")]
fn open_dir_nofollow(path: &Path) -> io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::{FromRawFd, OwnedFd};
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes())
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
    // SAFETY: `name` is NUL-terminated and lives across the call.
    // `O_NOFOLLOW` refuses a symlink. `O_DIRECTORY` refuses a file.
    let fd = unsafe {
        libc::open(
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        // SAFETY: `fd` is open and not owned by anyone else.
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }
}

#[cfg(target_os = "linux")]
fn fd_is_our_dir(fd: &std::os::fd::OwnedFd) -> bool {
    use std::os::fd::AsRawFd;
    #[cfg(test)]
    if FORCE_FOREIGN_DIR.with(|slot| slot.get()) {
        return false;
    }
    // SAFETY: the struct is written by `fstat` before any field is read.
    let mut info: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: `fd` is open. The call only reads attributes into `info`.
    let rc = unsafe { libc::fstat(fd.as_raw_fd(), &mut info) };
    rc == 0 && (info.st_mode & libc::S_IFMT) == libc::S_IFDIR && info.st_uid == current_uid()
}

/// Move `src` into `dir` under `name`. `rename` would replace an existing
/// file. This refuses that destination, and the directory fd keeps a later
/// change of the `files/` path from redirecting the move.
#[cfg(target_os = "linux")]
fn rename_noreplace_into(src: &Path, dir: &std::os::fd::OwnedFd, name: &OsStr) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    #[cfg(test)]
    {
        let code = INJECT_RENAME_ERR.with(|slot| slot.replace(0));
        if code != 0 {
            return Err(io::Error::from_raw_os_error(code));
        }
    }
    let from = std::ffi::CString::new(src.as_os_str().as_bytes())
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
    let to = std::ffi::CString::new(name.as_bytes())
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidInput, err))?;
    // SAFETY: both strings are NUL-terminated and live across the call.
    // `dir` is a directory fd. `RENAME_NOREPLACE` leaves an existing name.
    let rc = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            dir.as_raw_fd(),
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Flush the directory entry. `open` would follow a symlink and sync whatever
/// directory it names. This opens with `O_NOFOLLOW` and `O_DIRECTORY`, then
/// checks the fd is a directory this user owns.
#[cfg(target_os = "linux")]
fn sync_dir(path: &Path) -> io::Result<()> {
    let fd = open_dir_nofollow(path)?;
    if !fd_is_our_dir(&fd) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "the trash info directory is not ours",
        ));
    }
    fs::File::from(fd).sync_all()
}

#[cfg(target_os = "linux")]
fn destination_taken(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::AlreadyExists
        || matches!(
            err.raw_os_error(),
            Some(code) if code == libc::EEXIST || code == libc::ENOTEMPTY
        )
}

/// Move `src` into a FreeDesktop trash directory. `volume_top` is set when
/// the directory is that volume's own trash, so the `Path` key is relative.
/// A link, another user's directory, or a permission failure leaves `src`
/// in place and is [`TrashError::Refused`]. `renameat2` missing is
/// [`TrashError::Unsupported`].
#[cfg(target_os = "linux")]
fn place_in_trash_dir(
    src: &Path,
    trash_dir: &Path,
    volume_top: Option<&Path>,
) -> Result<Trashed, TrashError> {
    create_owned_dir(trash_dir, src)?;
    create_owned_dir(&trash_dir.join("files"), src)?;
    create_owned_dir(&trash_dir.join("info"), src)?;
    if !trash_place_ready(trash_dir) {
        return Err(TrashError::Refused);
    }
    let Some(filename) = src.file_name() else {
        return Err(TrashError::Failed(format!(
            "could not move {} to the trash",
            src.display()
        )));
    };
    let recorded = trashinfo_original(src, volume_top)?;
    let original = canonical_original(src);
    for n in 1..10_000 {
        let in_trash = if n == 1 {
            PathBuf::from(filename)
        } else {
            let mut name = filename.to_os_string();
            name.push(format!(".{n}"));
            PathBuf::from(name)
        };
        let mut info_name = in_trash.clone().into_os_string();
        info_name.push(".trashinfo");
        let info_path = trash_dir.join("info").join(&info_name);
        let file_path = trash_dir.join("files").join(&in_trash);
        let mut created = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&info_path)
        {
            Ok(file) => file,
            Err(err) if destination_taken(&err) => continue,
            Err(err) => return Err(map_place_err(err, src)),
        };
        if let Err(err) = writeln_trashinfo(&mut created, &recorded) {
            drop(created);
            let _ = fs::remove_file(&info_path);
            return Err(map_place_err(err, src));
        }
        if let Err(err) = created.sync_all() {
            drop(created);
            let _ = fs::remove_file(&info_path);
            return Err(map_place_err(err, src));
        }
        if let Err(err) = sync_dir(&trash_dir.join("info")) {
            drop(created);
            let _ = fs::remove_file(&info_path);
            return Err(map_place_err(err, src));
        }
        drop(created);
        #[cfg(test)]
        if let Some(hook) = BEFORE_PLACE_RENAME.with(|slot| slot.take()) {
            hook(trash_dir);
        }
        if !trash_place_ready(trash_dir) {
            let _ = fs::remove_file(&info_path);
            return Err(TrashError::Refused);
        }
        #[cfg(test)]
        if let Some(hook) = AFTER_PLACE_READY.with(|slot| slot.take()) {
            hook(trash_dir);
        }
        let files_fd = match open_dir_nofollow(&trash_dir.join("files")) {
            Ok(fd) if fd_is_our_dir(&fd) => fd,
            _ => {
                let _ = fs::remove_file(&info_path);
                return Err(TrashError::Refused);
            }
        };
        match rename_noreplace_into(src, &files_fd, in_trash.as_os_str()) {
            Ok(()) => {
                return Ok(Trashed {
                    original,
                    stored: file_path,
                    info: Some(info_path),
                    record: TrashRecord::TrashInfo,
                });
            }
            Err(err) if rename_unsupported(&err) => {
                let _ = fs::remove_file(&info_path);
                return Err(TrashError::Unsupported);
            }
            Err(err) if destination_taken(&err) => {
                let _ = fs::remove_file(&info_path);
                continue;
            }
            Err(err) => {
                let _ = fs::remove_file(&info_path);
                return Err(map_place_err(err, src));
            }
        }
    }
    Err(TrashError::Failed(format!(
        "could not move {} to the trash",
        src.display()
    )))
}

#[cfg(target_os = "linux")]
fn writeln_trashinfo(file: &mut fs::File, original: &Path) -> io::Result<()> {
    use std::io::Write;
    let when = jiff::Zoned::now().strftime("%Y-%m-%dT%H:%M:%S").to_string();
    writeln!(file, "[Trash Info]")?;
    writeln!(file, "Path={}", percent_encode_path(original))?;
    writeln!(file, "DeletionDate={when}")?;
    Ok(())
}

#[cfg(target_os = "linux")]
fn percent_encode_path(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;
    let mut out = String::new();
    for &byte in path.as_os_str().as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char);
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn map_place_err(err: io::Error, src: &Path) -> TrashError {
    if crate::fs_engine::path_present(src) && err.kind() == io::ErrorKind::PermissionDenied {
        return TrashError::Refused;
    }
    TrashError::Failed(format!(
        "could not move {} to the trash: {err}",
        src.display()
    ))
}

#[cfg(target_os = "linux")]
fn home_trash_dir() -> Option<PathBuf> {
    if let Some(data) = std::env::var_os("XDG_DATA_HOME") {
        if !data.is_empty() {
            return Some(PathBuf::from(data).join("Trash"));
        }
    }
    dirs::home_dir().map(|home| home.join(".local/share/Trash"))
}

#[cfg(target_os = "linux")]
fn linux_trash_many(paths: &[PathBuf]) -> TrashBatch {
    let mut batch = TrashBatch::default();
    for path in paths {
        if !crate::fs_engine::path_present(path) {
            continue;
        }
        if !linux_has_bin(path) {
            batch.failed.push((path.clone(), TrashError::NoBin));
            continue;
        }
        // The `trash` crate copies another volume into the home trash when
        // that volume returns PermissionDenied. This writes the file into
        // the directory it belongs in and does not call that crate.
        let placed = if same_fs_as_home(path) {
            match home_trash_dir() {
                Some(dir) => place_in_trash_dir(path, &dir, None),
                None => Err(TrashError::NoBin),
            }
        } else {
            place_on_volume(path)
        };
        match placed {
            Ok(item) => batch.recorded.push(item),
            Err(err) => batch.failed.push((path.clone(), err)),
        }
    }
    batch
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

/// Move every path. Linux writes each file into its own trash directory.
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

#[cfg(target_os = "linux")]
fn canonical_original(path: &Path) -> PathBuf {
    let mut parents = HashMap::new();
    canonical_original_cached(path, &mut parents)
}

#[cfg(any(windows, target_os = "linux"))]
fn canonical_original_cached(path: &Path, parents: &mut HashMap<PathBuf, PathBuf>) -> PathBuf {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => {
            let canonical = parents
                .entry(parent.to_path_buf())
                .or_insert_with(|| {
                    parent
                        .canonicalize()
                        .unwrap_or_else(|_| parent.to_path_buf())
                })
                .clone();
            match path.file_name() {
                Some(name) => canonical.join(name),
                None => canonical,
            }
        }
        _ => path.to_path_buf(),
    }
}

/// `\\?\C:\...` and `C:\...` name the same file. `\\?\UNC\server\share` is
/// `\\server\share`. Other verbatim paths, including `\\?\Volume{GUID}\...`
/// and `\\.\...`, stay as they are. The recycle `$I` record stores the
/// spelling without the drive or UNC verbatim prefix, while `canonicalize`
/// adds it.
#[cfg(any(windows, test))]
fn strip_original_prefix<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let prefix = prefix.as_bytes();
    let bytes = text.as_bytes();
    if bytes.len() >= prefix.len() && bytes[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&text[prefix.len()..])
    } else {
        None
    }
}

/// `\\?\` followed by a drive path `X:\`. `\\?\C:` and `\\?\Volume{...}` do not match.
#[cfg(any(windows, test))]
fn verbatim_drive_rest(text: &str) -> Option<&str> {
    let rest = strip_original_prefix(text, r"\\?\")?;
    let bytes = rest.as_bytes();
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\' {
        Some(rest)
    } else {
        None
    }
}

/// Components of a recycle original path. A trailing separator and repeated
/// separators do not change the components, which is what `Path` equality did.
/// `/` is a separator only on Windows, and not inside a verbatim path.
#[cfg(any(windows, test))]
fn original_components(path: &Path) -> Vec<String> {
    let raw = path.to_string_lossy();
    let verbatim = strip_original_prefix(&raw, r"\\?\").is_some();
    #[cfg(windows)]
    let owned;
    #[cfg(windows)]
    let text = if verbatim {
        raw.as_ref()
    } else {
        owned = raw.replace('/', "\\");
        owned.as_str()
    };
    #[cfg(not(windows))]
    let text = raw.as_ref();
    let slash_is_separator = cfg!(windows) && !verbatim;
    let stripped;
    let text = if let Some(rest) = strip_original_prefix(text, r"\\?\UNC\") {
        stripped = format!(r"\\{rest}");
        stripped.as_str()
    } else if let Some(rest) = verbatim_drive_rest(text) {
        rest
    } else {
        text
    };
    split_original_components(text, slash_is_separator)
}

#[cfg(any(windows, test))]
fn split_original_components(text: &str, slash_is_separator: bool) -> Vec<String> {
    let is_sep = |ch: char| ch == '\\' || (slash_is_separator && ch == '/');
    let mut parts = Vec::new();
    // The leading separator run is the prefix form. Dropping those empty
    // pieces made `\\server\share` and `\\\server\share` the same key, and
    // `\\.\C:` and `\.\C:` the same key. Separators after that run still
    // collapse, which is what `Path` equality did for a repeated separator.
    let lead = text
        .chars()
        .take_while(|ch| is_sep(*ch))
        .collect::<String>();
    if !lead.is_empty() {
        parts.push(lead.clone());
    }
    let rest = &text[lead.len()..];
    for piece in rest.split(is_sep) {
        if !piece.is_empty() {
            parts.push(piece.to_string());
        }
    }
    // `C:\` is the drive root. `C:` is not that root, so the separator stays.
    if parts.len() == 1
        && parts[0].len() == 2
        && parts[0].as_bytes()[0].is_ascii_alphabetic()
        && parts[0].as_bytes()[1] == b':'
        && text
            .as_bytes()
            .get(2)
            .is_some_and(|sep| *sep == b'\\' || (slash_is_separator && *sep == b'/'))
    {
        parts.push("\\".to_string());
    }
    parts
}

#[cfg(test)]
fn same_original(left: &Path, right: &Path) -> bool {
    original_match_key(left) == original_match_key(right)
}

#[cfg(any(windows, test))]
fn original_match_key(path: &Path) -> String {
    original_components(path)
        .into_iter()
        .map(|part| part.to_ascii_lowercase())
        .collect::<Vec<_>>()
        .join("\\")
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
    macos_trash_item(path)
}

/// Finder's trash. The stored path is the `resultingItemURL` from
/// `trashItemAtURL`, which is what undo moves back.
#[cfg(target_os = "macos")]
fn macos_trash_item(path: &Path) -> Result<TrashMove, TrashError> {
    use objc2::rc::Retained;
    use objc2_foundation::{NSFileManager, NSURL};
    use std::ffi::{CStr, CString, OsStr};
    use std::os::unix::ffi::OsStrExt;
    let manager = NSFileManager::defaultManager();
    let bytes = path.as_os_str().as_bytes();
    let c_path = CString::new(bytes).map_err(|_| {
        TrashError::Failed(format!("could not move {} to the trash", path.display()))
    })?;
    let pointer =
        std::ptr::NonNull::new(c_path.as_ptr() as *mut std::ffi::c_char).ok_or_else(|| {
            TrashError::Failed(format!("could not move {} to the trash", path.display()))
        })?;
    let is_dir = fs::symlink_metadata(path)
        .map(|meta| meta.is_dir())
        .unwrap_or(false);
    // SAFETY: `pointer` is a NUL-terminated path owned by `c_path` for this call.
    let url = unsafe {
        NSURL::fileURLWithFileSystemRepresentation_isDirectory_relativeToURL(pointer, is_dir, None)
    };
    let mut resulting: Option<Retained<NSURL>> = None;
    let call = manager.trashItemAtURL_resultingItemURL_error(&url, Some(&mut resulting));
    let stored = resulting.as_ref().and_then(|url| {
        // SAFETY: the representation lives as long as `url`, and is copied below.
        let bytes = unsafe { CStr::from_ptr(url.fileSystemRepresentation().as_ptr()) };
        let stored = PathBuf::from(OsStr::from_bytes(bytes.to_bytes()));
        crate::fs_engine::path_present(&stored).then_some(stored)
    });
    match classify_macos_trash(
        call.is_ok(),
        crate::fs_engine::path_present(path),
        resulting.is_some(),
        stored.is_some(),
    ) {
        MacTrashOutcome::Recorded => {
            let Some(stored) = stored else {
                return Err(TrashError::Failed(
                    "trashItemAtURL did not return a location".to_string(),
                ));
            };
            Ok(TrashMove::Recorded(Trashed {
                original: path.to_path_buf(),
                stored,
                info: None,
                record: TrashRecord::Plain,
            }))
        }
        MacTrashOutcome::Untracked => Ok(TrashMove::Untracked),
        MacTrashOutcome::Failed => Err(TrashError::Failed(match call {
            Err(err) => err.localizedDescription().to_string(),
            Ok(()) => "trashItemAtURL did not return a location".to_string(),
        })),
    }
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
fn os_trash(path: &Path) -> Result<TrashMove, TrashError> {
    let mut batch = windows_trash_many(std::slice::from_ref(&path.to_path_buf()));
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
        .unwrap_or(TrashError::NoBin))
}

#[cfg(windows)]
fn windows_trash_many(paths: &[PathBuf]) -> TrashBatch {
    let mut batch = TrashBatch::default();
    let mut cache = BinCache::new();
    let mut todo = Vec::new();
    for path in paths {
        if !crate::fs_engine::path_present(path) {
            continue;
        }
        let meta = fs::symlink_metadata(path).ok();
        let query = volume_query_path(path, meta.as_ref());
        let root = cache.volume_root(&query);
        if !cache.windows_has_bin(root.as_deref(), meta.as_ref()) {
            batch.failed.push((path.clone(), TrashError::NoBin));
            continue;
        }
        todo.push(path.clone());
    }
    if todo.is_empty() {
        return batch;
    }
    let before_dirs = sid_dirs_of(&todo, &mut cache);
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
    let shell_ok = shell_delete_allow_undo(&todo);
    // The shell can return an error after moving some of the paths. List `$I`
    // either way: a new record is still a record, and a missing one is a failure.
    // The shell call can create a SID folder. List again afterwards.
    let after_dirs = sid_dirs_of(&todo, &mut cache);
    let after = match list_recycle_info(&after_dirs) {
        Ok(list) => list,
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
    let found = newest_recycle_items(&after, &before);
    let mut parents = HashMap::new();
    for path in &todo {
        let wanted = canonical_original_cached(path, &mut parents);
        let item = found.get(&original_match_key(&wanted)).cloned();
        match classify_shell_trash(shell_ok, item.is_some()) {
            ShellTrashClass::Recorded => {
                if let Some(mut item) = item {
                    item.original = wanted;
                    batch.recorded.push(item);
                }
            }
            ShellTrashClass::Failed => batch.failed.push((
                path.clone(),
                TrashError::Failed(format!(
                    "could not move {} to the recycle bin",
                    path.display()
                )),
            )),
        }
    }
    batch
}

#[cfg(windows)]
fn sid_dirs_of(paths: &[PathBuf], cache: &mut BinCache) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut seen_roots = HashSet::new();
    for path in paths {
        let Some(root) = cache.volume_root_for(path) else {
            continue;
        };
        if !seen_roots.insert(root.clone()) {
            continue;
        }
        for dir in recycle_sid_dirs_at(&root) {
            if !dirs.iter().any(|have| have == &dir) {
                dirs.push(dir);
            }
        }
    }
    dirs
}

#[cfg(test)]
thread_local! {
    static VOLUME_ROOT_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn note_volume_root_call() {
    VOLUME_ROOT_CALLS.with(|calls| calls.set(calls.get() + 1));
}

#[cfg(not(test))]
fn note_volume_root_call() {}

#[cfg(test)]
pub(crate) fn reset_volume_root_calls() {
    VOLUME_ROOT_CALLS.with(|calls| calls.set(0));
}

#[cfg(test)]
pub(crate) fn volume_root_calls() -> u64 {
    VOLUME_ROOT_CALLS.with(|calls| calls.get())
}

fn volume_root(path: &Path) -> Option<PathBuf> {
    note_volume_root_call();
    volume_root_lookup(path)
}

#[cfg(not(windows))]
fn volume_root_lookup(path: &Path) -> Option<PathBuf> {
    // Off Windows the bin answer does not use this path. The parent folder is
    // enough for the cache test to see one lookup per folder.
    Some(path.to_path_buf())
}

#[cfg(windows)]
fn volume_root_lookup(path: &Path) -> Option<PathBuf> {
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
fn recycle_sid_dirs_at(root: &Path) -> Vec<PathBuf> {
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

/// Newest `$I` for each original path that was not in `before`.
/// FILETIME at offset 16 picks the winner. A later record with the same time
/// replaces the earlier one, which is the order the old per-path scan used.
/// Each `$I` is read once.
#[cfg(windows)]
fn newest_recycle_items(after: &[PathBuf], before: &HashSet<PathBuf>) -> HashMap<String, Trashed> {
    let mut best: HashMap<String, (u64, Trashed)> = HashMap::new();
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
        let stored = match recycle_data_path(info) {
            Some(stored) if crate::fs_engine::path_present(&stored) => stored,
            _ => continue,
        };
        let when = recycle_deleted_at(&bytes).unwrap_or(0);
        let key = original_match_key(Path::new(&parsed));
        let replace = best.get(&key).is_none_or(|(old, _)| when >= *old);
        if replace {
            best.insert(
                key,
                (
                    when,
                    Trashed {
                        original: PathBuf::from(parsed),
                        stored,
                        info: Some(info.clone()),
                        record: TrashRecord::RecycleInfo,
                    },
                ),
            );
        }
    }
    best.into_iter()
        .map(|(key, (_, item))| (key, item))
        .collect()
}

#[cfg(windows)]
fn query_recycle_bytes_at(root: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{SHQueryRecycleBinW, SHQUERYRBINFO};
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
        return None;
    }
    Some(u64::try_from(info.i64Size).unwrap_or(0))
}

#[cfg(windows)]
fn read_recycle_policy_at(root: &Path) -> (bool, Option<u64>) {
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
    if let Some(guid) = volume_guid_at(root) {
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
fn volume_guid_at(root: &Path) -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetVolumeNameForVolumeMountPointW;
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
        SHFileOperationW, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOCONFIRMMKDIR, FOF_NOERRORUI,
        FOF_SILENT, FOF_WANTNUKEWARNING, FO_DELETE, SHFILEOPSTRUCTW,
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
    /// The file is removed and the result is [`TrashError::Failed`].
    fail_gone: bool,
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
            fail_gone: false,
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
            fail_gone: false,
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
            fail_gone: false,
        })
    });
    BinGuard { previous }
}

/// Remove the file and report a failure. Restore must not continue.
#[cfg(test)]
#[must_use]
pub(crate) fn override_fail_gone() -> BinGuard {
    let previous = TEST_BIN.with(|slot| {
        slot.borrow_mut().replace(TestOverride {
            root: PathBuf::new(),
            available: true,
            no_bin_under: None,
            untracked: false,
            fail_gone: true,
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
        Some(bin) if bin.untracked || bin.fail_gone => true,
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
        Some(bin) if bin.fail_gone => {
            if path.is_dir() {
                let _ = fs::remove_dir_all(path);
            } else {
                let _ = fs::remove_file(path);
            }
            Some(Err(TrashError::Failed(
                "could not move to the trash".to_string(),
            )))
        }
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
        Some(bin) if bin.fail_gone => Some(true),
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
            fail_gone: false,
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
        assert!(
            parse_recycle_info(&bad).is_none(),
            "a truncated path length"
        );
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
        assert!(linux_trash_available(true, false, false));
        assert!(linux_trash_available(false, true, false));
        assert!(linux_trash_available(false, false, true));
        assert!(!linux_trash_available(false, false, false));
    }

    #[test]
    fn same_original_ignores_a_verbatim_prefix() {
        assert!(same_original(
            Path::new(r"\\?\C:\files\f00001.txt"),
            Path::new(r"C:\files\f00001.txt"),
        ));
        assert!(same_original(
            Path::new(r"C:\files\f00016.txt"),
            Path::new(r"\\?\C:\files\f00016.txt"),
        ));
        assert!(!same_original(
            Path::new(r"\\?\C:\files\f00001.txt"),
            Path::new(r"C:\files\f00002.txt"),
        ));
    }

    #[test]
    fn same_original_ignores_a_verbatim_unc_prefix() {
        assert!(same_original(
            Path::new(r"\\?\UNC\server\share\dir\a.txt"),
            Path::new(r"\\server\share\dir\a.txt"),
        ));
        assert!(same_original(
            Path::new(r"\\server\share\dir\a.txt"),
            Path::new(r"\\?\unc\server\share\dir\a.txt"),
        ));
        assert!(!same_original(
            Path::new(r"\\?\UNC\server\share\dir\a.txt"),
            Path::new(r"\\server\other\dir\a.txt"),
        ));
    }

    #[test]
    fn same_original_ignores_ascii_case_after_the_prefix() {
        assert!(same_original(
            Path::new(r"\\?\C:\Files\A.txt"),
            Path::new(r"c:\files\a.txt"),
        ));
        assert!(same_original(
            Path::new(r"\\?\UNC\Server\Share\A.txt"),
            Path::new(r"\\server\share\a.txt"),
        ));
    }

    #[test]
    fn same_original_does_not_equate_a_volume_guid_with_a_relative_path() {
        let verbatim = r"\\?\Volume{01234567-89ab-cdef-0123-456789abcdef}\dir\a.txt";
        let relative = r"Volume{01234567-89ab-cdef-0123-456789abcdef}\dir\a.txt";
        assert!(!same_original(Path::new(verbatim), Path::new(relative)));
        assert!(same_original(Path::new(verbatim), Path::new(verbatim)));
        assert!(!same_original(
            Path::new(r"\\.\C:\dir\a.txt"),
            Path::new(r"C:\dir\a.txt"),
        ));
    }

    #[test]
    fn same_original_ignores_a_trailing_separator() {
        assert!(same_original(Path::new(r"C:\a\b"), Path::new(r"C:\a\b\"),));
        assert!(same_original(
            Path::new(r"\\?\C:\a\b\"),
            Path::new(r"C:\a\b"),
        ));
        assert!(same_original(
            Path::new(r"\\server\share\dir\a.txt\"),
            Path::new(r"\\server\share\dir\a.txt"),
        ));
        assert!(!same_original(Path::new(r"C:\"), Path::new(r"C:")));
    }

    #[test]
    fn same_original_ignores_a_repeated_separator() {
        assert!(same_original(Path::new(r"C:\a\\b"), Path::new(r"C:\a\b"),));
        assert!(same_original(
            Path::new(r"\\?\C:\a\\b"),
            Path::new(r"C:\a\b"),
        ));
        assert!(same_original(
            Path::new(r"\\server\share\\dir\a.txt"),
            Path::new(r"\\server\share\dir\a.txt"),
        ));
    }

    #[test]
    fn same_original_keeps_the_leading_separator_count() {
        assert!(!same_original(
            Path::new(r"\\server\share\a.txt"),
            Path::new(r"\\\server\share\a.txt"),
        ));
        assert!(!same_original(Path::new(r"\\.\C:"), Path::new(r"\.\C:"),));
        assert!(same_original(
            Path::new(r"\\server\share\a.txt"),
            Path::new(r"\\server\share\a.txt"),
        ));
        assert!(same_original(Path::new(r"\\?\C:\x"), Path::new(r"C:\x"),));
        assert!(same_original(
            Path::new(r"\\?\UNC\s\sh"),
            Path::new(r"\\s\sh"),
        ));
    }

    #[test]
    fn same_original_treats_slash_as_separator_only_on_windows() {
        #[cfg(windows)]
        assert!(same_original(
            Path::new(r"C:/files/a.txt"),
            Path::new(r"C:\files\a.txt"),
        ));
        #[cfg(not(windows))]
        assert!(!same_original(
            Path::new(r"C:/files/a.txt"),
            Path::new(r"C:\files\a.txt"),
        ));
        assert!(!same_original(
            Path::new(r"\\?\C:\files/a.txt"),
            Path::new(r"\\?\C:\files\a.txt"),
        ));
    }

    #[test]
    fn two_thousand_files_in_one_folder_resolve_the_volume_once() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("files");
        fs::create_dir(&dir).unwrap();
        let paths: Vec<PathBuf> = (0..2000)
            .map(|index| {
                let path = dir.join(format!("f{index:04}.txt"));
                fs::write(&path, b"x").unwrap();
                path
            })
            .collect();
        reset_volume_root_calls();
        let answers = has_bin_each(&paths);
        assert_eq!(answers.len(), paths.len());
        assert!(answers.iter().all(|answer| *answer == answers[0]));
        assert_eq!(
            volume_root_calls(),
            1,
            "volume_root ran {} times for {} files in one folder",
            volume_root_calls(),
            paths.len()
        );
        for path in &paths {
            assert_eq!(has_bin(path), answers[0]);
        }
    }

    #[test]
    fn each_parent_folder_keeps_its_own_bin_answer() {
        let tmp = tempfile::tempdir().unwrap();
        let with_bin = tmp.path().join("with-bin");
        let without = tmp.path().join("without-bin");
        fs::create_dir(&with_bin).unwrap();
        fs::create_dir(&without).unwrap();
        let kept = with_bin.join("a.txt");
        let blocked = without.join("b.txt");
        fs::write(&kept, b"a").unwrap();
        fs::write(&blocked, b"b").unwrap();
        let _guard = override_no_bin_under(without.clone());
        reset_volume_root_calls();
        let answers = has_bin_each(&[kept.clone(), blocked.clone(), kept.clone()]);
        assert_eq!(answers, vec![true, false, true]);
        assert_eq!(
            volume_root_calls(),
            2,
            "each parent folder should resolve its volume once, got {}",
            volume_root_calls()
        );
        assert_eq!(has_bin(&kept), answers[0]);
        assert_eq!(has_bin(&blocked), answers[1]);
    }

    #[test]
    fn a_shell_failure_or_a_missing_record_is_not_a_trash_success() {
        assert_eq!(classify_shell_trash(true, true), ShellTrashClass::Recorded);
        assert_eq!(
            classify_shell_trash(false, true),
            ShellTrashClass::Recorded,
            "a new $I after a shell error is still a record"
        );
        assert_eq!(classify_shell_trash(true, false), ShellTrashClass::Failed);
        assert_eq!(classify_shell_trash(false, false), ShellTrashClass::Failed);
    }

    #[test]
    fn an_unread_recycle_size_refuses_the_move() {
        assert!(recycle_query_refuses(None, false, None, 1));
        assert!(!recycle_query_refuses(Some(0), false, None, 1));
        assert!(recycle_query_refuses(Some(0), true, None, 1));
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

    /// A parent component that is a symlink is not a place to restore into.
    /// The trash copy stays where it is.
    #[cfg(unix)]
    #[test]
    fn restore_refuses_a_parent_that_is_a_link() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        fs::create_dir(&real).unwrap();
        let via = tmp.path().join("via");
        std::os::unix::fs::symlink(&real, &via).unwrap();
        let stored = tmp.path().join("stored.txt");
        fs::write(&stored, b"back").unwrap();
        let item = Trashed {
            original: via.join("note.txt"),
            stored: stored.clone(),
            info: None,
            record: TrashRecord::Plain,
        };
        let err = restore(&item).unwrap_err();
        assert!(
            matches!(err, TrashError::Failed(ref text) if text.contains("link")),
            "{err:?}"
        );
        assert_eq!(fs::read(&stored).unwrap(), b"back");
        assert!(!real.join("note.txt").exists());
    }

    /// Another volume is written into the directory we chose. The file is not
    /// copied anywhere else, and a permission error leaves it in place.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_volume_file_lands_in_the_directory_we_chose() {
        let tmp = tempfile::tempdir().unwrap();
        let trash = tmp.path().join("volume-trash");
        fs::create_dir(&trash).unwrap();
        let file = tmp.path().join("note.txt");
        fs::write(&file, b"hi").unwrap();
        let item = place_in_trash_dir(&file, &trash, None).unwrap();
        assert!(!file.exists());
        assert!(item.stored.starts_with(&trash));
        assert_eq!(fs::read(&item.stored).unwrap(), b"hi");
        let info = fs::read_to_string(item.info.unwrap()).unwrap();
        assert!(info.contains("Path="), "{info}");
        assert!(info.contains("note.txt"), "{info}");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_volume_trash_that_cannot_be_written_leaves_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("note.txt");
        fs::write(&file, b"stay").unwrap();
        let blocker = tmp.path().join("not-a-dir");
        fs::write(&blocker, b"x").unwrap();
        let err = place_in_trash_dir(&file, &blocker, None).unwrap_err();
        assert!(matches!(err, TrashError::Refused), "{err:?}");
        assert_eq!(fs::read(&file).unwrap(), b"stay");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_existing_files_copy_is_not_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        let trash = tmp.path().join("trash");
        fs::create_dir_all(trash.join("files")).unwrap();
        fs::create_dir_all(trash.join("info")).unwrap();
        let kept = trash.join("files").join("note.txt");
        fs::write(&kept, b"already").unwrap();
        let file = tmp.path().join("note.txt");
        fs::write(&file, b"new").unwrap();
        let item = place_in_trash_dir(&file, &trash, None).unwrap();
        assert_eq!(fs::read(&kept).unwrap(), b"already");
        assert_eq!(fs::read(&item.stored).unwrap(), b"new");
        assert_eq!(
            item.stored.file_name().and_then(|name| name.to_str()),
            Some("note.txt.2")
        );
        assert!(!trash.join("info").join("note.txt.trashinfo").exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_non_empty_files_directory_gets_the_next_name() {
        let tmp = tempfile::tempdir().unwrap();
        let trash = tmp.path().join("trash");
        let occupied = trash.join("files").join("note.txt");
        fs::create_dir_all(&occupied).unwrap();
        fs::create_dir_all(trash.join("info")).unwrap();
        fs::write(occupied.join("child"), b"child").unwrap();
        let file = tmp.path().join("note.txt");
        fs::write(&file, b"new").unwrap();
        let item = place_in_trash_dir(&file, &trash, None).unwrap();
        assert_eq!(fs::read(occupied.join("child")).unwrap(), b"child");
        assert_eq!(
            item.stored.file_name().and_then(|name| name.to_str()),
            Some("note.txt.2")
        );
        assert_eq!(fs::read(&item.stored).unwrap(), b"new");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_trash_directory_is_used_only_when_we_own_it() {
        let uid = current_uid();
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("trash");
        fs::create_dir(&dir).unwrap();
        let meta = fs::symlink_metadata(&dir).unwrap();
        assert!(metadata_is_our_dir(&meta, uid));
        assert!(!metadata_is_our_dir(&meta, uid.wrapping_add(1)));
        let file = tmp.path().join("note.txt");
        fs::write(&file, b"keep").unwrap();
        assert!(!metadata_is_our_dir(
            &fs::symlink_metadata(&file).unwrap(),
            uid
        ));
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&dir, &link).unwrap();
        assert!(!metadata_is_our_dir(
            &fs::symlink_metadata(&link).unwrap(),
            uid
        ));
        assert!(dir_writable(&dir));
        assert!(!dir_writable(&link));
        assert!(!dir_writable(&file));
        let err = place_in_trash_dir(&file, &link, None).unwrap_err();
        assert!(matches!(err, TrashError::Refused), "{err:?}");
        assert_eq!(fs::read(&file).unwrap(), b"keep");
        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, dir.join("files")).unwrap();
        fs::create_dir(dir.join("info")).unwrap();
        let err = place_in_trash_dir(&file, &dir, None).unwrap_err();
        assert!(matches!(err, TrashError::Refused), "{err:?}");
        assert!(std::fs::read_dir(&elsewhere).unwrap().next().is_none());
        assert_eq!(fs::read(&file).unwrap(), b"keep");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_volume_trashinfo_path_is_relative_and_restores_there() {
        let uid = current_uid();
        let tmp = tempfile::tempdir().unwrap();
        let vol = tmp.path().join("vol");
        let trash = vol.join(format!(".Trash-{uid}"));
        fs::create_dir_all(vol.join("docs")).unwrap();
        let file = vol.join("docs").join("note.txt");
        fs::write(&file, b"body").unwrap();
        let item = place_in_trash_dir(&file, &trash, Some(&vol)).unwrap();
        let info = fs::read_to_string(item.info.as_ref().unwrap()).unwrap();
        assert!(info.contains("Path=docs/note.txt"), "{info}");
        assert!(!info.contains("Path=/"), "{info}");
        restore(&item).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"body");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn trashinfo_dotdot_and_a_parent_link_are_refused() {
        let uid = current_uid();
        let tmp = tempfile::tempdir().unwrap();
        let vol = tmp.path().join("vol");
        let trash = vol.join(format!(".Trash-{uid}"));
        fs::create_dir_all(vol.join("docs")).unwrap();
        let file = vol.join("docs").join("note.txt");
        fs::write(&file, b"body").unwrap();
        let item = place_in_trash_dir(&file, &trash, Some(&vol)).unwrap();
        let info = item.info.clone().unwrap();
        let text = fs::read_to_string(&info).unwrap();
        let escaped = text.replace("Path=docs/note.txt", "Path=../escaped");
        fs::write(&info, &escaped).unwrap();
        let err = restore(&item).unwrap_err();
        assert!(matches!(err, TrashError::Failed(_)), "{err:?}");
        assert_eq!(fs::read(&item.stored).unwrap(), b"body");
        assert!(!vol.join("escaped").exists());
        let encoded = text.replace("Path=docs/note.txt", "Path=%2E%2E/escaped");
        fs::write(&info, &encoded).unwrap();
        let err = restore(&item).unwrap_err();
        assert!(matches!(err, TrashError::Failed(_)), "{err:?}");
        assert_eq!(fs::read(&item.stored).unwrap(), b"body");
        std::os::unix::fs::symlink(vol.join("docs"), vol.join("linked")).unwrap();
        let via_link = text.replace("Path=docs/note.txt", "Path=linked/note.txt");
        fs::write(&info, via_link).unwrap();
        let via = vol.join("linked").join("note.txt");
        let linked = Trashed {
            original: via.clone(),
            stored: item.stored.clone(),
            info: item.info.clone(),
            record: TrashRecord::TrashInfo,
        };
        let err = restore(&linked).unwrap_err();
        assert!(
            matches!(err, TrashError::Failed(ref text) if text.contains("link")),
            "{err:?}"
        );
        assert_eq!(fs::read(&item.stored).unwrap(), b"body");
        assert!(!file.exists());
    }

    #[test]
    fn a_finder_error_after_the_move_is_still_a_record() {
        assert_eq!(
            classify_macos_trash(false, false, true, true),
            MacTrashOutcome::Recorded
        );
        assert_eq!(
            classify_macos_trash(false, true, true, true),
            MacTrashOutcome::Failed
        );
        assert_eq!(
            classify_macos_trash(false, false, false, false),
            MacTrashOutcome::Untracked
        );
        assert_eq!(
            classify_macos_trash(true, false, true, true),
            MacTrashOutcome::Recorded
        );
        assert_eq!(
            classify_macos_trash(true, true, false, false),
            MacTrashOutcome::Failed
        );
        assert_eq!(
            classify_macos_trash(true, false, false, false),
            MacTrashOutcome::Untracked
        );
    }

    #[test]
    fn a_recycle_info_record_restores_the_original_name() {
        let tmp = tempfile::tempdir().unwrap();
        let original = tmp.path().join("note.txt");
        let stored = tmp.path().join("$RABC.txt");
        let info = tmp.path().join("$IABC.txt");
        fs::write(&stored, b"body").unwrap();
        fs::write(&info, [0xff, 0xfe, 0x00, 0x01]).unwrap();
        let item = Trashed {
            original: original.clone(),
            stored: stored.clone(),
            info: Some(info.clone()),
            record: TrashRecord::RecycleInfo,
        };
        restore(&item).unwrap();
        assert_eq!(fs::read(&original).unwrap(), b"body");
        assert!(!stored.exists());
        assert!(!info.exists());
        fs::remove_file(&original).unwrap();
        fs::write(&stored, b"body").unwrap();
        fs::write(&info, [0xff, 0xfe, 0x00, 0x01]).unwrap();
        let as_text = Trashed {
            original,
            stored: stored.clone(),
            info: Some(info),
            record: TrashRecord::TrashInfo,
        };
        assert!(restore(&as_text).is_err());
        assert_eq!(fs::read(&stored).unwrap(), b"body");
        assert!(!as_text.original.exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_dot_trash_uid_path_is_relative_to_the_parent_of_dot_trash() {
        let uid = current_uid();
        let tmp = tempfile::tempdir().unwrap();
        let vol = tmp.path().join("vol");
        let trash = vol.join(".Trash").join(uid.to_string());
        fs::create_dir_all(vol.join("docs")).unwrap();
        let file = vol.join("docs").join("note.txt");
        fs::write(&file, b"body").unwrap();
        let item = place_in_trash_dir(&file, &trash, Some(&vol)).unwrap();
        let info = fs::read_to_string(item.info.as_ref().unwrap()).unwrap();
        assert!(info.starts_with("[Trash Info]\n"), "{info}");
        assert!(info.contains("Path=docs/note.txt"), "{info}");
        assert!(!info.contains("Path=.Trash"), "{info}");
        restore(&item).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"body");
        assert!(!vol.join(".Trash").join("docs").exists());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_home_trash_relative_path_restores_and_a_mismatch_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let share = tmp.path().join("share");
        let trash = share.join("Trash");
        fs::create_dir_all(trash.join("files")).unwrap();
        fs::create_dir_all(trash.join("info")).unwrap();
        fs::create_dir_all(share.join("docs")).unwrap();
        let file = share.join("docs").join("note.txt");
        let stored = trash.join("files").join("note.txt");
        let info = trash.join("info").join("note.txt.trashinfo");
        fs::write(&stored, b"body").unwrap();
        fs::write(
            &info,
            "[Trash Info]\nPath=docs/note.txt\nDeletionDate=2026-11-21T00:00:00\n",
        )
        .unwrap();
        let item = Trashed {
            original: file.clone(),
            stored: stored.clone(),
            info: Some(info.clone()),
            record: TrashRecord::TrashInfo,
        };
        restore(&item).unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"body");
        fs::write(&stored, b"body").unwrap();
        fs::write(
            &info,
            "[Trash Info]\nPath=docs/other.txt\nDeletionDate=2026-11-21T00:00:00\n",
        )
        .unwrap();
        let other = Trashed {
            original: file.clone(),
            stored: stored.clone(),
            info: Some(info.clone()),
            record: TrashRecord::TrashInfo,
        };
        assert!(restore(&other).is_err());
        assert_eq!(fs::read(&stored).unwrap(), b"body");
        assert!(!share.join("docs").join("other.txt").exists());
        let custom = tmp.path().join("custom");
        fs::create_dir_all(custom.join("files")).unwrap();
        fs::create_dir_all(custom.join("info")).unwrap();
        let custom_info = custom.join("info").join("note.txt.trashinfo");
        fs::write(
            &custom_info,
            "[Trash Info]\nPath=docs/note.txt\nDeletionDate=2026-11-21T00:00:00\n",
        )
        .unwrap();
        let unknown = Trashed {
            original: file,
            stored,
            info: Some(custom_info),
            record: TrashRecord::TrashInfo,
        };
        let err = restore(&unknown).unwrap_err();
        assert!(
            matches!(err, TrashError::Failed(ref text) if text.contains("no folder")),
            "{err:?}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_volume_trashinfo_refuses_an_absolute_path_and_a_missing_header() {
        let uid = current_uid();
        let tmp = tempfile::tempdir().unwrap();
        let vol = tmp.path().join("vol");
        let trash = vol.join(format!(".Trash-{uid}"));
        fs::create_dir_all(vol.join("docs")).unwrap();
        let file = vol.join("docs").join("note.txt");
        fs::write(&file, b"body").unwrap();
        let item = place_in_trash_dir(&file, &trash, Some(&vol)).unwrap();
        let info = item.info.clone().unwrap();
        let text = fs::read_to_string(&info).unwrap();
        let absolute = text.replace("Path=docs/note.txt", &format!("Path={}", file.display()));
        fs::write(&info, &absolute).unwrap();
        assert!(restore(&item).is_err());
        assert_eq!(fs::read(&item.stored).unwrap(), b"body");
        let bare = text.replacen("[Trash Info]\n", "", 1);
        fs::write(&info, bare).unwrap();
        assert!(restore(&item).is_err());
        assert_eq!(fs::read(&item.stored).unwrap(), b"body");
    }

    #[cfg(target_os = "linux")]
    fn swap_info_for_a_link(trash: &Path) {
        let info = trash.join("info");
        fs::rename(&info, trash.join("info-held")).unwrap();
        let elsewhere = trash.join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &info).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_recheck_refuses_a_link_that_appears_after_the_info_file() {
        let tmp = tempfile::tempdir().unwrap();
        let trash = tmp.path().join("trash");
        fs::create_dir_all(trash.join("files")).unwrap();
        fs::create_dir_all(trash.join("info")).unwrap();
        let file = tmp.path().join("note.txt");
        fs::write(&file, b"keep").unwrap();
        let _hook = before_place_rename(swap_info_for_a_link);
        let err = place_in_trash_dir(&file, &trash, None).unwrap_err();
        assert!(matches!(err, TrashError::Refused), "{err:?}");
        assert_eq!(fs::read(&file).unwrap(), b"keep");
        assert!(
            !trash.join("files").join("note.txt").exists(),
            "the recheck still moved the file"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_unsupported_rename_is_no_bin_and_does_not_replace() {
        assert!(rename_unsupported(&io::Error::from_raw_os_error(
            libc::EINVAL
        )));
        assert!(rename_unsupported(&io::Error::from_raw_os_error(
            libc::ENOSYS
        )));
        assert!(rename_unsupported(&io::Error::from_raw_os_error(
            libc::EOPNOTSUPP
        )));
        let tmp = tempfile::tempdir().unwrap();
        let trash = tmp.path().join("trash");
        fs::create_dir_all(trash.join("files")).unwrap();
        fs::create_dir_all(trash.join("info")).unwrap();
        let kept = trash.join("files").join("note.txt");
        fs::write(&kept, b"already").unwrap();
        let file = tmp.path().join("note.txt");
        fs::write(&file, b"new").unwrap();
        let _inject = inject_rename_error(libc::EINVAL);
        let err = place_in_trash_dir(&file, &trash, None).unwrap_err();
        assert!(matches!(err, TrashError::Unsupported), "{err:?}");
        assert_eq!(fs::read(&kept).unwrap(), b"already");
        assert_eq!(fs::read(&file).unwrap(), b"new");
    }

    #[cfg(target_os = "linux")]
    fn swap_files_for_a_link(trash: &Path) {
        let files = trash.join("files");
        fs::rename(&files, trash.join("files-held")).unwrap();
        let elsewhere = trash.join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &files).unwrap();
    }

    /// `trash_place_ready` has already returned. Replacing `files/` with a
    /// symlink must not rename the source into the link target.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_files_link_after_the_recheck_is_not_renamed_into() {
        let tmp = tempfile::tempdir().unwrap();
        let trash = tmp.path().join("trash");
        fs::create_dir_all(trash.join("files")).unwrap();
        fs::create_dir_all(trash.join("info")).unwrap();
        let file = tmp.path().join("note.txt");
        fs::write(&file, b"keep").unwrap();
        let _hook = after_place_ready(swap_files_for_a_link);
        let err = place_in_trash_dir(&file, &trash, None).unwrap_err();
        assert!(matches!(err, TrashError::Refused), "{err:?}");
        assert_eq!(fs::read(&file).unwrap(), b"keep");
        assert!(
            !trash.join("elsewhere").join("note.txt").exists(),
            "the rename followed files/"
        );
        assert!(!trash.join("files-held").join("note.txt").exists());

        // `O_NOFOLLOW` already refuses the symlink, so fstat never sees it.
        // This second move is what `fd_is_our_dir` has to stop: `files/` is a
        // real directory and the fd is reported as another user's. The flag
        // is set after `sync_dir`, which has its own owner check.
        fs::remove_file(trash.join("files")).unwrap();
        fs::rename(trash.join("files-held"), trash.join("files")).unwrap();
        let _foreign = after_place_ready(mark_files_foreign);
        let err = place_in_trash_dir(&file, &trash, None).unwrap_err();
        assert!(matches!(err, TrashError::Refused), "{err:?}");
        assert_eq!(fs::read(&file).unwrap(), b"keep");
        assert!(!trash.join("files").join("note.txt").exists());
    }

    /// `sync_dir` must not follow `info/` onto another directory.
    #[cfg(target_os = "linux")]
    #[test]
    fn sync_dir_does_not_follow_an_info_link() {
        let tmp = tempfile::tempdir().unwrap();
        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        fs::write(elsewhere.join("marker"), b"foreign").unwrap();
        let info = tmp.path().join("info");
        std::os::unix::fs::symlink(&elsewhere, &info).unwrap();
        assert!(sync_dir(&info).is_err(), "sync_dir followed the info link");
        assert_eq!(fs::read(elsewhere.join("marker")).unwrap(), b"foreign");
        mark_dir_foreign();
        assert!(
            sync_dir(&elsewhere).is_err(),
            "sync_dir flushed a directory it does not own"
        );
        FORCE_FOREIGN_DIR.with(|slot| slot.set(false));
        assert!(sync_dir(&elsewhere).is_ok());
    }

    /// The record kind is chosen inside `newest_recycle_items`, not by the test.
    #[cfg(windows)]
    #[test]
    fn newest_recycle_item_marks_the_record_recycle_info() {
        let tmp = tempfile::tempdir().unwrap();
        let original = tmp.path().join("from.txt");
        fs::write(&original, b"body").unwrap();
        let bin = tmp.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let info = bin.join("$IABC.txt");
        let stored = bin.join("$RABC.txt");
        fs::write(&stored, b"body").unwrap();
        fs::write(&info, recycle_v2(&original.to_string_lossy(), 11)).unwrap();
        let found = newest_recycle_items(
            std::slice::from_ref(&info),
            &std::collections::HashSet::new(),
        );
        let found = found
            .get(&original_match_key(&original))
            .expect("a parsed $I is a recycle record");
        assert_eq!(found.record, TrashRecord::RecycleInfo);
        assert_eq!(found.stored, stored);
        assert_eq!(found.info.as_deref(), Some(info.as_path()));
        assert_eq!(found.original, original);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn permission_denied_while_the_file_remains_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("note.txt");
        fs::write(&file, b"stay").unwrap();
        let err = map_place_err(io::Error::from(io::ErrorKind::PermissionDenied), &file);
        assert_eq!(err, TrashError::Refused);
        assert_eq!(fs::read(&file).unwrap(), b"stay");
    }
}
