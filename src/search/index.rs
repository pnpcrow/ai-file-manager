//! The search index of one folder: what is known about each file (JSON, written
//! safely), its words (tantivy) and, when a meaning-search model is picked, its
//! vectors (own file per model).
//!
//! Stored under `<data folder>/search/<hash of the folder path>/`. Limits (PR 11):
//! [`MAX_FILES`] files per folder, [`TEXT_BUDGET`] bytes of text read per folder
//! (files past it are found by name only), and the per-file limits in
//! [`super::extract`] and [`super::models`].

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::extract;
use super::fulltext::{FullText, TextQuery};
use super::fuse;

#[cfg(all(test, unix))]
thread_local! {
    /// Makes opening a file fail with this OS error code on this thread.
    static OPEN_FAILS: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
}
use super::models::{chunks, EmbedModel, MODEL_CHANGING};
use super::query::{local_date, SearchIntent, SortKey};
use super::tokenize::Morph;
use super::vectors::{self, LoadError, VectorFile};

/// Files indexed per folder at most; the rest are not searched.
pub const MAX_FILES: usize = 50_000;
/// Bytes of text read per folder at most (UTF-8); later files are found by name.
pub const TEXT_BUDGET: u64 = 512 * 1024 * 1024;
/// Chunks sent to the model in one request.
pub const EMBED_BATCH: usize = 8;
/// Candidates taken from each list before fusing.
const CANDIDATES: usize = 200;
/// How many scored hits one index may hand to a global merge. The merged list
/// is cut afterwards, so an index is not trimmed to one page before scores
/// from the other indexes are known.
pub const MERGE_POOL: usize = CANDIDATES * 2;
/// Meaning hits are kept only within this cosine distance of the best one (and above
/// zero): far below the best they are noise, since every text is a little similar.
pub const MEANING_BAND: f32 = 0.10;
const STATE_FILE: &str = "files.json";
const STATE_VERSION: u32 = 1;
/// The folder this index was built for. Missing on an index from before the path
/// was stored. A broken file is ignored: the word index and `files.json` stay.
const ROOT_META: &str = "root.json";
/// Version 2 stores a directory id and, on Windows, the path as UTF-16.
/// Version 1 (path bytes only, no id) is still read.
const ROOT_META_VERSION: u32 = 2;
/// A note earlier versions left while reading a PDF or docx; now they are read in a
/// child process (see [`super::worker`]), so a file that crashes it ends only that.
const OLD_READING_FILE: &str = "reading.json";
/// Folders never indexed, besides names starting with a dot.
const SKIPPED_DIRS: &[&str] = &["node_modules", "$RECYCLE.BIN", "System Volume Information"];

/// Turns texts into vectors, one per text.
pub type Embed<'a> = dyn FnMut(&[String]) -> Result<Vec<Vec<f32>>, String> + 'a;

/// Windows `FILE_ATTRIBUTE_REPARSE_POINT`.
pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;

/// A directory reparse point is left out of a search walk, whatever its tag.
///
/// `attributes` is the Windows file-attribute mask and `tag` is the reparse
/// tag. OneDrive (`IO_REPARSE_TAG_CLOUD`) and dedup are not name surrogates,
/// and a directory with the reparse attribute is still excluded. A file
/// reparse point is not a directory, so this is false for it.
pub fn directory_reparse_excluded(is_dir: bool, attributes: u32, tag: u32) -> bool {
    let _ = tag;
    is_dir && attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// A directory the search walk does not enter: a directory symlink, or on
/// Windows any directory reparse point (junction, OneDrive, dedup, and the
/// rest). A link to a file is not one of these, so that link stays as it was.
///
/// [`FolderIndex::scan`], [`FolderIndex::start_update`], [`FolderIndex::embed_file`],
/// and [`super::engine`] `Cmd::Changed` all use this.
pub fn linked_dir(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // The tag is not read. `directory_reparse_excluded` ignores it, so
        // every directory reparse point is skipped.
        if directory_reparse_excluded(meta.is_dir(), meta.file_attributes(), 0) {
            return true;
        }
    }
    if !meta.file_type().is_symlink() {
        return false;
    }
    // Stat the target once to tell a directory link from a file link.
    // A loop, or a target that cannot be stated, is not entered.
    match fs::metadata(path) {
        Ok(target) => target.is_dir(),
        Err(_) => true,
    }
}

/// The directory name of `root`'s index: 24 hex characters of the path's SHA-256.
fn index_name(root: &Path) -> String {
    // The path's own bytes: two names that differ only in bytes that are not UTF-8
    // must not share an index.
    let digest = Sha256::digest(root.as_os_str().as_encoded_bytes());
    hex::encode(digest)[..24].to_string()
}

/// Where the index of `root` lives inside `search_root` (`<data folder>/search`).
pub fn folder_dir(search_root: &Path, root: &Path) -> PathBuf {
    search_root.join(index_name(root))
}

/// Identity of the directory at a path: Unix device and inode, or the Windows
/// volume serial and file index. A folder deleted and created again at the
/// same path does not keep this.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirId {
    pub dev: u64,
    pub ino: u64,
}

/// A path stored beside an index, plus the directory id when one was recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexRoot {
    pub path: PathBuf,
    pub id: Option<DirId>,
}

#[derive(Serialize, Deserialize)]
struct RootMeta {
    version: u32,
    /// Hex of the path. Version 1 is `OsStr::as_encoded_bytes`. Version 2 is
    /// the same on Unix, and little-endian UTF-16 (`encode_wide`) on Windows,
    /// so an unpaired surrogate round-trips.
    encoded: String,
    /// Absent on a version 1 file. Filled in the next time that folder is opened
    /// for writing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<DirId>,
}

/// The last path component is a symlink, or on Windows any reparse point.
/// `root.json` replaced by a link is one of these. A missing path is not.
pub fn final_is_link(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

/// The folder recorded in `dir`, when the file is a real file and its path
/// hashes to `dir`'s name. A link named `root.json` is not followed. Anything
/// else (missing, truncated, the wrong version, a path that belongs to another
/// index) is `None`. This does not write or delete.
pub fn read_index_root(dir: &Path) -> Option<IndexRoot> {
    let meta_path = dir.join(ROOT_META);
    if final_is_link(&meta_path) {
        return None;
    }
    let bytes = fs::read(&meta_path).ok()?;
    let meta: RootMeta = serde_json::from_slice(&bytes).ok()?;
    let path = decode_root(meta.version, &meta.encoded)?;
    let name = dir.file_name().and_then(|n| n.to_str())?;
    if index_name(&path) != name {
        return None;
    }
    let id = if meta.version >= 2 { meta.id } else { None };
    Some(IndexRoot { path, id })
}

/// Writes `root` into `dir` when `dir` is the index directory of that path.
/// A path that does not hash to `dir` is left unwritten, so a meta file cannot
/// point an index at some other folder. A `dir` that is itself a directory
/// link is not written through, and a `root.json` that is a link is not
/// replaced. The same path and directory id already stored are left as they
/// are. A failure here does not touch `files.json` or the word index.
pub fn note_index_root(dir: &Path, root: &Path) -> Result<(), String> {
    if linked_dir(dir) {
        return Ok(());
    }
    let meta_path = dir.join(ROOT_META);
    if final_is_link(&meta_path) {
        return Ok(());
    }
    let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
        return Ok(());
    };
    if name != index_name(root) {
        return Ok(());
    }
    let id = dir_id(root);
    if read_index_root(dir).is_some_and(|r| r.path == root && r.id == id) {
        return Ok(());
    }
    let meta = RootMeta {
        version: ROOT_META_VERSION,
        encoded: encode_root(root),
        id,
    };
    let bytes = serde_json::to_vec(&meta).map_err(|e| e.to_string())?;
    write_atomic(&meta_path, &bytes)
}

fn decode_root(version: u32, encoded: &str) -> Option<PathBuf> {
    let raw = hex::decode(encoded).ok()?;
    match version {
        1 => path_from_v1(&raw),
        2 => path_from_v2(&raw),
        _ => None,
    }
}

/// Version 1 stored `OsStr::as_encoded_bytes`.
fn path_from_v1(bytes: &[u8]) -> Option<PathBuf> {
    if bytes.is_empty() || bytes.contains(&0) {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Some(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
    }
    #[cfg(not(unix))]
    {
        let wide = wtf8_to_wide(bytes)?;
        path_from_wide(&wide)
    }
}

/// Version 2 stores the same bytes on Unix, and UTF-16 code units on Windows.
fn path_from_v2(bytes: &[u8]) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        path_from_v1(bytes)
    }
    #[cfg(not(unix))]
    {
        if !bytes.len().is_multiple_of(2) {
            return None;
        }
        let wide: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        path_from_wide(&wide)
    }
}

#[cfg(not(unix))]
fn path_from_wide(wide: &[u16]) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    if wide.is_empty() || wide.contains(&0) {
        return None;
    }
    Some(PathBuf::from(std::ffi::OsString::from_wide(wide)))
}

fn encode_root(path: &Path) -> String {
    #[cfg(unix)]
    {
        hex::encode(path.as_os_str().as_encoded_bytes())
    }
    #[cfg(not(unix))]
    {
        use std::os::windows::ffi::OsStrExt;
        let mut bytes = Vec::new();
        for unit in path.as_os_str().encode_wide() {
            bytes.extend(unit.to_le_bytes());
        }
        hex::encode(bytes)
    }
}

/// WTF-8 to UTF-16, including an unpaired surrogate. UTF-8 is a subset.
/// `None` when the bytes are not WTF-8.
#[cfg(any(not(unix), test))]
fn wtf8_to_wide(bytes: &[u8]) -> Option<Vec<u16>> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        let (cp, len) = if b < 0x80 {
            (b as u32, 1)
        } else if b & 0xE0 == 0xC0 {
            let b1 = *bytes.get(i + 1)?;
            if b1 & 0xC0 != 0x80 {
                return None;
            }
            let cp = ((b as u32 & 0x1F) << 6) | (b1 as u32 & 0x3F);
            if cp < 0x80 {
                return None;
            }
            (cp, 2)
        } else if b & 0xF0 == 0xE0 {
            let b1 = *bytes.get(i + 1)?;
            let b2 = *bytes.get(i + 2)?;
            if b1 & 0xC0 != 0x80 || b2 & 0xC0 != 0x80 {
                return None;
            }
            let cp = ((b as u32 & 0x0F) << 12) | ((b1 as u32 & 0x3F) << 6) | (b2 as u32 & 0x3F);
            if !(0x800..=0xFFFF).contains(&cp) {
                return None;
            }
            (cp, 3)
        } else if b & 0xF8 == 0xF0 {
            let b1 = *bytes.get(i + 1)?;
            let b2 = *bytes.get(i + 2)?;
            let b3 = *bytes.get(i + 3)?;
            if b1 & 0xC0 != 0x80 || b2 & 0xC0 != 0x80 || b3 & 0xC0 != 0x80 {
                return None;
            }
            let cp = ((b as u32 & 0x07) << 18)
                | ((b1 as u32 & 0x3F) << 12)
                | ((b2 as u32 & 0x3F) << 6)
                | (b3 as u32 & 0x3F);
            if !(0x1_0000..=0x10_FFFF).contains(&cp) {
                return None;
            }
            (cp, 4)
        } else {
            return None;
        };
        i += len;
        if cp <= 0xFFFF {
            out.push(cp as u16);
        } else {
            let u = cp - 0x1_0000;
            out.push(0xD800 + (u >> 10) as u16);
            out.push(0xDC00 + (u & 0x3FF) as u16);
        }
    }
    Some(out)
}

/// Device and inode, or volume serial and file index. `None` when the
/// platform cannot say, or the path cannot be stated without following a link.
pub fn dir_id(path: &Path) -> Option<DirId> {
    dir_id_of(path)
}

#[cfg(unix)]
fn dir_id_of(path: &Path) -> Option<DirId> {
    use std::os::unix::fs::MetadataExt;
    let meta = fs::symlink_metadata(path).ok()?;
    Some(DirId {
        dev: meta.dev(),
        ino: meta.ino(),
    })
}

/// Volume serial and file index of the final component. `CreateFileW` is
/// opened with the reparse flag so a link is not followed. Stable
/// `MetadataExt` does not expose these fields on Rust 1.88.
#[cfg(windows)]
fn dir_id_of(path: &Path) -> Option<DirId> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    // SAFETY: `wide` is NUL-terminated and lives until the call returns.
    // `FILE_FLAG_OPEN_REPARSE_POINT` names this path, not a link target.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return None;
    }
    // SAFETY: the struct is plain integers. The handle is open and is closed
    // before this function returns.
    let mut info = unsafe { std::mem::zeroed::<BY_HANDLE_FILE_INFORMATION>() };
    let ok = unsafe { GetFileInformationByHandle(handle, &mut info) };
    unsafe {
        CloseHandle(handle);
    }
    if ok == 0 {
        return None;
    }
    let ino = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Some(DirId {
        dev: u64::from(info.dwVolumeSerialNumber),
        ino,
    })
}

#[cfg(not(any(unix, windows)))]
fn dir_id_of(path: &Path) -> Option<DirId> {
    let _ = path;
    None
}

/// Whether `stored` names a different directory than the one at `path` now.
/// An old meta file with no id is not a mismatch: only the link check applies
/// until the next write open fills the id in.
pub fn dir_replaced(path: &Path, stored: Option<DirId>) -> bool {
    match (stored, dir_id(path)) {
        (Some(saved), Some(now)) => saved != now,
        _ => false,
    }
}

/// A directory link, or any directory link above it, is left out of global
/// search. 「이 폴더」 does not use this: a folder the user opened is still
/// searched in that scope, even when the folder itself is a link.
///
/// This is the only place that decides a root is out of 「색인한 모든 폴더」
/// because of a link. A root that was a link from the start and a root that
/// became one later are the same.
pub fn global_root_excluded(root: &Path) -> bool {
    let mut cur = root.to_path_buf();
    loop {
        if linked_dir(&cur) {
            return true;
        }
        if !cur.pop() {
            return false;
        }
    }
}

/// Whether `path` is reached through a directory this search does not enter.
///
/// The folder `root` itself may be a link the user opened, and 「이 폴더」
/// still searches it. A directory link under it, or a folder on the way that
/// is no longer there, is the same skip as [`linked_dir`] on a scan. A path
/// outside `root` is not one of these. Global search also rejects `root`
/// itself via [`global_root_excluded`].
pub fn reaches_through_link(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    rel_through_link(root, &parts.join("/"))
}

/// A hit global search must drop: the source folder is a link or sits under
/// one, the path leaves that folder, or a directory link lies under it.
pub fn global_hit_excluded(root: &Path, path: &Path) -> bool {
    global_root_excluded(root) || !path_stays_under(root, path) || reaches_through_link(root, path)
}

/// `rel` stays inside `root`: no `.`, `..`, or a root or prefix component,
/// and the joined path is still under `root`.
pub fn contained_path(root: &Path, rel: &str) -> Option<PathBuf> {
    if !rel_is_inside(rel) {
        return None;
    }
    let full = rel
        .split('/')
        .fold(root.to_path_buf(), |p, part| p.join(part));
    path_stays_under(root, &full).then_some(full)
}

fn rel_is_inside(rel: &str) -> bool {
    if rel.is_empty() {
        return false;
    }
    if rel
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return false;
    }
    Path::new(rel)
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
}

/// `path` is strictly inside `root`. A `..` left after joining, or a path
/// [`Path::strip_prefix`] cannot place under `root`, is outside.
pub fn path_stays_under(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    let mut any = false;
    for c in rel.components() {
        if !matches!(c, Component::Normal(_)) {
            return false;
        }
        any = true;
    }
    any
}

/// `rel` uses `/` between parts, as the index stores it. The last part is the
/// file. Each folder before it must be a real directory.
fn rel_through_link(root: &Path, rel: &str) -> bool {
    let mut p = root.to_path_buf();
    let mut parts: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
    if parts.is_empty() {
        return false;
    }
    parts.pop();
    parts.into_iter().any(|part| {
        p.push(part);
        linked_dir(&p) || !fs::symlink_metadata(&p).is_ok_and(|m| m.is_dir())
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Text {
    /// Not a kind whose text is read.
    None,
    /// Characters of text indexed.
    Read(u64),
    /// Found by name only, and why.
    Skipped(String),
    /// Found by name only for now, and why: reading failed for a reason that may
    /// not hold next time (the reader could not be started, or took too long on a
    /// busy machine), so the next scan reads it again. `timeouts` counts the
    /// readings of this same file that took too long; at [`MAX_TIMEOUTS`] it is
    /// skipped until it changes.
    Later { why: String, timeouts: u32 },
}

/// Readings of one unchanged file that may take too long before it is skipped.
pub const MAX_TIMEOUTS: u32 = 3;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub size: u64,
    /// Modification time: seconds and nanoseconds since 1970 (0 when unknown).
    pub mtime: (i64, u32),
    /// What else tells a changed file from the one read when size and time are
    /// kept (`touch -r`, `cp -p`, a file renamed over it): see [`stamp_of`].
    #[serde(default)]
    pub stamp: [i64; 3],
    pub text: Text,
    /// Bytes of text counted against [`TEXT_BUDGET`].
    pub text_bytes: u64,
}

impl FileEntry {
    pub fn modified(&self) -> SystemTime {
        let (s, n) = self.mtime;
        if s >= 0 {
            UNIX_EPOCH + Duration::new(s as u64, n)
        } else {
            UNIX_EPOCH - Duration::new(s.unsigned_abs(), 0) + Duration::new(0, n)
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct State {
    version: u32,
    extractor: u32,
    /// Whether words were indexed with the dictionary.
    morph: bool,
    /// Keyed by the path inside the folder, with `/` between parts.
    files: BTreeMap<String, FileEntry>,
    /// Files changed while no vectors were loaded (no model): vectors on disk may be
    /// out of date, so the next model loaded starts over.
    #[serde(default)]
    vectors_stale: bool,
}

fn mtime_of(m: &fs::Metadata) -> (i64, u32) {
    match m.modified().ok().map(|t| t.duration_since(UNIX_EPOCH)) {
        Some(Ok(d)) => (d.as_secs() as i64, d.subsec_nanos()),
        Some(Err(e)) => (-(e.duration().as_secs() as i64), 0),
        None => (0, 0),
    }
}

/// Status change time and inode on unix, which writing or replacing a file sets and
/// nothing sets back; creation time on Windows. Zero where unknown, and the inode
/// zero when `inodes` is false (see [`inodes_last`]).
fn stamp_of(m: &fs::Metadata, inodes: bool) -> [i64; 3] {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let ino = if inodes { m.ino() as i64 } else { 0 };
        [m.ctime(), m.ctime_nsec(), ino]
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        let _ = inodes;
        [m.creation_time() as i64, 0, 0]
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (m, inodes);
        [0; 3]
    }
}

/// Whether the file system `root` is on keeps a file's inode number from one mount
/// to the next. Network shares and FUSE file systems may make the numbers up when
/// mounted (SMB with `noserverino`, sshfs and others): comparing them would read
/// every file again after each mount, so there only size and times count. Linux
/// only; elsewhere inodes count (a known limit for macOS network shares). Only the
/// file system of `root` itself is looked at, not one mounted inside it.
fn inodes_last(root: &Path) -> bool {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use std::os::unix::ffi::OsStrExt;
        let Ok(path) = std::ffi::CString::new(root.as_os_str().as_bytes()) else {
            return true;
        };
        // SAFETY: all-zero is a valid `statfs`; `path` is a C string that outlives
        // the call, and `fs` is written only on success.
        let mut fs: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statfs(path.as_ptr(), &mut fs) } != 0 {
            return true;
        }
        // The type's width differs between targets.
        #[allow(clippy::unnecessary_cast)]
        inodes_last_on(fs.f_type as i64)
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        let _ = root;
        true
    }
}

/// Whether inodes last on a Linux file system of this `statfs` type.
#[cfg_attr(
    not(any(target_os = "linux", target_os = "android", test)),
    allow(dead_code)
)]
fn inodes_last_on(f_type: i64) -> bool {
    const FUSE: i64 = 0x6573_5546;
    const CIFS: i64 = 0xFF53_4D42;
    const SMB2: i64 = 0xFE53_4D42;
    const SMB: i64 = 0x517B;
    // These make inode numbers up at mount time (iunique) too.
    const VFAT: i64 = 0x4d44;
    const EXFAT: i64 = 0x2011_BAB0;
    const VBOXSF: i64 = 0x786F_4256;
    // statfs gives the type as a signed word on some targets.
    let t = f_type & 0xFFFF_FFFF;
    ![FUSE, CIFS, SMB2, SMB, VFAT, EXFAT, VBOXSF].contains(&t)
}

/// What [`FolderIndex::start_update`] left to do.
pub enum Update {
    Done,
    /// Run the child read, then give its text to [`FolderIndex::finish_update`].
    InChild(PendingRead, extract::ChildRead),
}

/// A file whose text a child process is reading, as it was when reading started.
pub struct PendingRead {
    rel: String,
    size: u64,
    mtime: (i64, u32),
    stamp: [i64; 3],
    timeouts: u32,
}

impl PendingRead {
    /// The path inside the folder.
    pub fn rel(&self) -> &str {
        &self.rel
    }
}

/// What a scan found to do.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Changes {
    /// New or changed (size or time differs) files.
    pub changed: Vec<String>,
    /// Files gone since last time.
    pub removed: Vec<String>,
    /// More than [`MAX_FILES`] files: the rest were left out.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    /// Full path.
    pub path: PathBuf,
    /// Found by its words.
    pub by_words: bool,
    /// Found by meaning.
    pub by_meaning: bool,
    /// Higher is a better match. Global search merges on this, then cuts.
    pub score: f64,
}

pub struct FolderIndex {
    root: PathBuf,
    dir: PathBuf,
    state: State,
    text: FullText,
    /// The picked model's key and vectors.
    vectors: Option<(String, VectorFile)>,
    /// The model's vectors, unused while the model is unavailable (a model file gone
    /// for a moment, say): kept, and changes still remove from them, so the same
    /// model coming back does not embed everything again.
    parked: Option<(String, VectorFile)>,
    vectors_dirty: bool,
    /// Files the model failed on this session, not tried again until they change.
    embed_failed: BTreeSet<String>,
    /// Files the model gave an error for once: tried once more (the request may have
    /// been cut off by a server reload) before they go to `embed_failed`.
    embed_retry: BTreeSet<String>,
    /// [`MAX_FILES`], smaller in tests.
    max_files: usize,
    /// Whether inode numbers tell files apart here: see [`inodes_last`].
    inodes: bool,
}

impl FolderIndex {
    /// Opens (or makes) the index of `root` in `dir`. With a different dictionary
    /// state or reader version than last time, every file is read again.
    pub fn open(root: &Path, dir: &Path, morph: Option<Morph>) -> Result<FolderIndex, String> {
        // A hash-named symlink would make create and the meta write follow it.
        if linked_dir(dir) {
            return Err("index folder is a link".into());
        }
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        let has_morph = morph.is_some();
        let text = FullText::open(&dir.join("fulltext"), morph)?;
        let mut state: State = fs::read(dir.join(STATE_FILE))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .filter(|s: &State| s.version == STATE_VERSION)
            .unwrap_or_default();
        let stale = state.extractor != extract::EXTRACTOR_VERSION || state.morph != has_morph;
        if stale || (text.doc_count() == 0 && !state.files.is_empty()) {
            text.clear()?;
            state.files.clear();
        }
        state.version = STATE_VERSION;
        state.extractor = extract::EXTRACTOR_VERSION;
        state.morph = has_morph;
        let ix = FolderIndex {
            root: root.to_path_buf(),
            dir: dir.to_path_buf(),
            state,
            text,
            vectors: None,
            parked: None,
            vectors_dirty: false,
            embed_failed: BTreeSet::new(),
            embed_retry: BTreeSet::new(),
            max_files: MAX_FILES,
            inodes: inodes_last(root),
        };
        let _ = fs::remove_file(dir.join(OLD_READING_FILE));
        // The hash matches by construction of `dir`. A failure leaves the index
        // usable; the folder is filled in the next time this open succeeds.
        let _ = note_index_root(dir, root);
        Ok(ix)
    }

    /// Opens the index of `root` in `dir` to search it, then drop it.
    ///
    /// Does not create the directory, rebuild the word index, record the path,
    /// or take the writer lock. A missing or unreadable word index is an error
    /// so the caller can skip this folder. `model_key` and `dim` load that
    /// model's vectors when the file is there; a missing or other file leaves
    /// meaning search off for this folder and does not delete it.
    pub fn open_read(
        root: &Path,
        dir: &Path,
        morph: Option<Morph>,
        model_key: Option<&str>,
        dim: usize,
    ) -> Result<FolderIndex, String> {
        // `is_dir` follows a symlink. A linked index directory is not opened.
        if linked_dir(dir) || !fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
            return Err("no index".into());
        }
        let text = FullText::open_read(&dir.join("fulltext"), morph)?;
        let state: State = fs::read(dir.join(STATE_FILE))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .filter(|s: &State| s.version == STATE_VERSION)
            .unwrap_or_default();
        let vectors = model_key.and_then(|key| {
            if dim == 0 {
                return None;
            }
            let path = dir.join("vectors").join(vectors::file_name(key));
            VectorFile::load(&path, key, dim)
                .ok()
                .map(|v| (key.to_string(), v))
        });
        Ok(FolderIndex {
            root: root.to_path_buf(),
            dir: dir.to_path_buf(),
            state,
            text,
            vectors,
            parked: None,
            vectors_dirty: false,
            embed_failed: BTreeSet::new(),
            embed_retry: BTreeSet::new(),
            max_files: MAX_FILES,
            inodes: false,
        })
    }

    /// Starts reading the text of `rel`; None for a kind of file whose text is not
    /// read.
    fn start_text(&self, rel: &str) -> Option<extract::Reading> {
        let path = self.full(rel);
        extract::kind_of(&path)?;
        Some(match self.open_inside(rel) {
            Ok(file) => extract::start_file(file, &path)?,
            Err(e) => extract::Reading::Done(Err(e)),
        })
    }

    /// Opens `rel` for reading only when it is a plain file inside the folder. On Unix
    /// the path is walked one part at a time from the folder, each folder opened
    /// relative to the one before without following a link, and the file itself
    /// opened without following a link and without waiting on a pipe: a folder on
    /// the way swapped for a link at any moment cannot lead the open elsewhere. On
    /// Windows [`crate::nofollow::open_read`] refuses a name-surrogate link, and
    /// [`Self::through_link`] refuses a parent that [`linked_dir`] would skip.
    #[cfg(unix)]
    fn open_inside(&self, rel: &str) -> Result<fs::File, extract::ExtractError> {
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        use std::os::unix::ffi::OsStrExt;
        let fail = |e: &str| extract::ExtractError::Io(e.to_string());
        let at = |dir: Option<&OwnedFd>, name: &[u8], flags| {
            let name = std::ffi::CString::new(name).map_err(|e| fail(&e.to_string()))?;
            let dir = dir.map_or(libc::AT_FDCWD, |d| d.as_raw_fd());
            // SAFETY: `name` is a C string that outlives the call; `dir` is open.
            let fd = unsafe { libc::openat(dir, name.as_ptr(), flags | libc::O_CLOEXEC) };
            let error = std::io::Error::last_os_error();
            #[cfg(test)]
            let (fd, error) = match OPEN_FAILS.get() {
                Some(code) => {
                    // SAFETY: `fd` was just opened here, or is -1 (an error, ignored).
                    unsafe { libc::close(fd) };
                    (-1, std::io::Error::from_raw_os_error(code))
                }
                None => (fd, error),
            };
            if fd < 0 {
                return Err(extract::io_error(&error));
            }
            // SAFETY: `fd` was just opened and nothing else owns it.
            Ok(unsafe { OwnedFd::from_raw_fd(fd) })
        };
        // Folders only need to be walked through, not listed. Elsewhere there is no
        // O_PATH (macOS's O_SEARCH is not in every libc), so a folder that may be
        // walked through but not listed (`chmod 711`) cannot be opened, and the files
        // in it are found by name only.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        const FOLDER: libc::c_int = libc::O_PATH | libc::O_DIRECTORY;
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        const FOLDER: libc::c_int = libc::O_RDONLY | libc::O_DIRECTORY;
        let parts: Vec<&str> = rel.split('/').collect();
        let Some((name, folders)) = parts.split_last() else {
            return Err(fail("no file name"));
        };
        if parts.iter().any(|p| matches!(*p, "" | "." | "..")) {
            return Err(fail("not a path inside the folder"));
        }
        let mut dir = at(None, self.root.as_os_str().as_bytes(), FOLDER)?;
        for folder in folders {
            dir = at(Some(&dir), folder.as_bytes(), FOLDER | libc::O_NOFOLLOW)?;
        }
        let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK;
        let file = fs::File::from(at(Some(&dir), name.as_bytes(), flags)?);
        if !file
            .metadata()
            .map_err(|e| extract::io_error(&e))?
            .is_file()
        {
            return Err(fail("not a plain file"));
        }
        Ok(file)
    }

    #[cfg(not(unix))]
    fn open_inside(&self, rel: &str) -> Result<fs::File, extract::ExtractError> {
        if self.through_link(rel) {
            return Err(extract::ExtractError::Io("refused a link".into()));
        }
        let file = match crate::nofollow::open_read(&self.full(rel)) {
            Ok(file) => file,
            Err(crate::nofollow::OpenError::Link(_)) => {
                return Err(extract::ExtractError::Io("refused a link".into()));
            }
            Err(crate::nofollow::OpenError::Io(e)) => return Err(extract::io_error(&e)),
            Err(err) => return Err(extract::ExtractError::Io(err.to_string())),
        };
        if !file
            .metadata()
            .map_err(|e| extract::io_error(&e))?
            .is_file()
        {
            return Err(extract::ExtractError::Io("not a plain file".into()));
        }
        Ok(file)
    }

    /// The file cap, smaller for tests.
    #[cfg(test)]
    pub(crate) fn set_max_files(&mut self, n: usize) {
        self.max_files = n;
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn file_count(&self) -> usize {
        self.state.files.len()
    }
    pub fn has_morph(&self) -> bool {
        self.text.has_morph()
    }
    pub fn entry(&self, rel: &str) -> Option<&FileEntry> {
        self.state.files.get(rel)
    }
    /// The files to read again later ([`Text::Later`]).
    pub fn later(&self) -> Vec<String> {
        let later = |f: &&FileEntry| matches!(f.text, Text::Later { .. });
        let files = self.state.files.iter();
        files
            .filter(|(_, f)| later(f))
            .map(|(r, _)| r.clone())
            .collect()
    }
    pub fn text_bytes(&self) -> u64 {
        self.state.files.values().map(|f| f.text_bytes).sum()
    }

    /// The path inside the folder, with `/`, when `path` is in it. None for a name
    /// that is not valid Unicode: it could not be found again from its text, so such
    /// files (and folders) are left out of search.
    pub fn rel(&self, path: &Path) -> Option<String> {
        let rel = path.strip_prefix(&self.root).ok()?;
        let parts: Vec<&str> = rel
            .components()
            .map(|c| c.as_os_str().to_str())
            .collect::<Option<_>>()?;
        (!parts.is_empty()).then(|| parts.join("/"))
    }

    pub fn full(&self, rel: &str) -> PathBuf {
        rel.split('/')
            .fold(self.root.clone(), |p, part| p.join(part))
    }

    /// Whether a path inside the folder is one search skips (hidden or a known heavy
    /// or system folder, or the index itself).
    pub fn skipped(&self, rel: &str) -> bool {
        rel.split('/')
            .any(|part| part.starts_with('.') || SKIPPED_DIRS.contains(&part))
            || self.full(rel).starts_with(&self.dir)
    }

    /// Whether `rel` is reached through a directory reparse point, or through a
    /// folder that is no longer there. [`linked_dir`] is the same check a full
    /// scan and a changed-path walk use, so an update cannot index a file the
    /// scan would skip.
    pub fn through_link(&self, rel: &str) -> bool {
        rel_through_link(&self.root, rel)
    }

    /// Compares the folder with what was indexed: size and time, at app start.
    ///
    /// The file cap counts as in [`Self::update`]: files already indexed stay, and
    /// new ones (by name) fill what is left, so a full folder is not read again.
    pub fn scan(&self) -> Changes {
        let mut seen = BTreeSet::new();
        let mut new = Vec::new();
        let mut out = Changes::default();
        let walk = walkdir::WalkDir::new(&self.root)
            .follow_links(false)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|e| {
                if e.depth() > 0 && linked_dir(e.path()) {
                    return false;
                }
                e.depth() == 0 || self.rel(e.path()).is_some_and(|r| !self.skipped(&r))
            });
        for e in walk.flatten() {
            if !e.file_type().is_file() {
                continue;
            }
            let Some(rel) = self.rel(e.path()) else {
                continue;
            };
            let Some(known) = self.state.files.get(&rel) else {
                if new.len() < self.max_files {
                    new.push(rel);
                } else {
                    out.truncated = true;
                }
                continue;
            };
            let Ok(meta) = e.metadata() else {
                continue;
            };
            if !self.same_file(known, &meta) || matches!(known.text, Text::Later { .. }) {
                out.changed.push(rel.clone());
            }
            seen.insert(rel);
        }
        let room = self.max_files.saturating_sub(seen.len());
        if new.len() > room {
            out.truncated = true;
            new.truncate(room);
        }
        out.changed.extend(new);
        out.changed.sort();
        out.removed = self
            .state
            .files
            .keys()
            .filter(|k| !seen.contains(*k))
            .cloned()
            .collect();
        out
    }

    /// Reads one file again (or forgets it when it is gone). Call [`Self::commit`]
    /// after a batch.
    pub fn update(&mut self, rel: &str) -> Result<(), String> {
        match self.start_update(rel)? {
            Update::Done => Ok(()),
            Update::InChild(pending, child) => {
                let read = child.run();
                self.finish_update(pending, read)
            }
        }
    }

    /// [`Self::update`] in two steps, for a caller that waits for a child process
    /// elsewhere: either done, or a [`extract::ChildRead`] to run and give to
    /// [`Self::finish_update`] with its [`PendingRead`].
    pub fn start_update(&mut self, rel: &str) -> Result<Update, String> {
        let path = self.full(rel);
        let meta = fs::symlink_metadata(&path).ok().filter(|m| m.is_file());
        let Some(meta) = meta.filter(|_| !self.skipped(rel) && !self.through_link(rel)) else {
            self.forget(rel);
            return Ok(Update::Done);
        };
        if self.full_without(rel) {
            return Ok(Update::Done);
        }
        // Counted on while the contents look the same: a change of only the inode or
        // ctime (chmod, a hard link) does not start the count again.
        let timeouts = match self.state.files.get(rel) {
            Some(k) if k.size == meta.len() && k.mtime == mtime_of(&meta) => match k.text {
                Text::Later { timeouts, .. } => timeouts,
                _ => 0,
            },
            _ => 0,
        };
        let pending = PendingRead {
            rel: rel.to_string(),
            size: meta.len(),
            mtime: mtime_of(&meta),
            stamp: stamp_of(&meta, self.inodes),
            timeouts,
        };
        match self.start_text(rel) {
            None => self.record(pending, None)?,
            Some(extract::Reading::Done(read)) => self.record(pending, Some(read))?,
            Some(extract::Reading::InChild(child)) => {
                return Ok(Update::InChild(pending, child));
            }
        }
        Ok(Update::Done)
    }

    /// Records what the child process read for `pending`. The file's size and times
    /// are those from before reading: a file changed meanwhile is read again.
    pub fn finish_update(
        &mut self,
        pending: PendingRead,
        read: Result<String, extract::ExtractError>,
    ) -> Result<(), String> {
        if fs::symlink_metadata(self.full(&pending.rel)).is_err() {
            self.forget(&pending.rel);
            return Ok(());
        }
        self.record(pending, Some(read))
    }

    /// Whether `known` is the file `meta` describes, as far as size and times tell.
    fn same_file(&self, known: &FileEntry, meta: &fs::Metadata) -> bool {
        known.size == meta.len()
            && known.mtime == mtime_of(meta)
            && known.stamp == stamp_of(meta, self.inodes)
    }

    /// Whether the file cap leaves no room for `rel`, a file not indexed yet.
    fn full_without(&self, rel: &str) -> bool {
        !self.state.files.contains_key(rel) && self.state.files.len() >= self.max_files
    }

    fn record(
        &mut self,
        pending: PendingRead,
        read: Option<Result<String, extract::ExtractError>>,
    ) -> Result<(), String> {
        let PendingRead {
            rel,
            size,
            mtime,
            stamp,
            timeouts,
        } = pending;
        let rel = rel.as_str();
        if self.full_without(rel) {
            return Ok(());
        }
        let old_bytes = self.state.files.get(rel).map_or(0, |f| f.text_bytes);
        let left = TEXT_BUDGET.saturating_sub(self.text_bytes() - old_bytes);
        let name = rel.rsplit('/').next().unwrap_or(rel).to_string();
        let (text, body) = match read {
            None => (Text::None, String::new()),
            Some(Err(
                e @ (extract::ExtractError::NoReader(_) | extract::ExtractError::NoHandles(_)),
            )) => {
                let why = e.to_string();
                (Text::Later { why, timeouts }, String::new())
            }
            Some(Err(e @ extract::ExtractError::TimedOut)) if timeouts + 1 < MAX_TIMEOUTS => {
                let why = e.to_string();
                let timeouts = timeouts + 1;
                (Text::Later { why, timeouts }, String::new())
            }
            Some(Err(e)) => (Text::Skipped(e.to_string()), String::new()),
            Some(Ok(t)) if t.len() as u64 > left => (
                Text::Skipped("over the folder's text limit".into()),
                String::new(),
            ),
            Some(Ok(t)) => (Text::Read(t.chars().count() as u64), t),
        };
        self.text.upsert(rel, &name, &body)?;
        self.drop_vectors(rel);
        self.embed_failed.remove(rel);
        self.embed_retry.remove(rel);
        self.state.files.insert(
            rel.to_string(),
            FileEntry {
                size,
                mtime,
                stamp,
                text,
                text_bytes: body.len() as u64,
            },
        );
        Ok(())
    }

    /// Whether the index already has `rel` as it is on disk (same size and time), so
    /// reading it again would change nothing.
    pub fn is_current(&self, rel: &str) -> bool {
        let Some(known) = self.state.files.get(rel) else {
            return false;
        };
        fs::symlink_metadata(self.full(rel)).is_ok_and(|m| m.is_file() && self.same_file(known, &m))
    }

    pub fn forget(&mut self, rel: &str) {
        // A folder's files go with it.
        let inside = format!("{rel}/");
        let gone: Vec<String> = self
            .state
            .files
            .keys()
            .filter(|k| *k == rel || k.starts_with(&inside))
            .cloned()
            .collect();
        for k in gone {
            self.text.remove(&k);
            self.drop_vectors(&k);
            self.state.files.remove(&k);
        }
    }

    /// Removes `rel`'s vectors, in use or parked; with none loaded, marks those on
    /// disk out of date.
    fn drop_vectors(&mut self, rel: &str) {
        match (&mut self.vectors, &mut self.parked) {
            (Some((_, v)), _) | (None, Some((_, v))) => {
                v.remove(rel);
                self.vectors_dirty = true;
            }
            (None, None) => self.state.vectors_stale = true,
        }
    }

    /// Makes changes searchable and writes what is known to disk.
    pub fn commit(&mut self) -> Result<(), String> {
        self.text.commit()?;
        // Vectors first: a changed file's old vectors are gone from disk before the
        // file list says it was read, so a stop in between reads it again.
        if self.vectors_dirty {
            if let Some((key, v)) = self.vectors.as_ref().or(self.parked.as_ref()) {
                v.save(&self.vectors_path(key))?;
            }
            self.vectors_dirty = false;
        }
        write_atomic(
            &self.dir.join(STATE_FILE),
            &serde_json::to_vec(&self.state).map_err(|e| e.to_string())?,
        )
    }

    fn vectors_dir(&self) -> PathBuf {
        self.dir.join("vectors")
    }

    fn vectors_path(&self, key: &str) -> PathBuf {
        self.vectors_dir().join(vectors::file_name(key))
    }

    /// Uses `model`'s vectors. None (meaning search off, or the model unavailable)
    /// parks the vectors in use: kept on disk and up to date, and used again when the
    /// same model comes back. Vectors of any other model or settings are deleted:
    /// changing the model makes the index again. The key is read here; pass one
    /// already read to [`Self::set_model_with_key`] so the file is not read twice.
    pub fn set_model(&mut self, model: Option<&EmbedModel>) -> Result<(), String> {
        let key = model.and_then(|m| m.index_key());
        self.set_model_with_key(model, key.as_deref())
    }

    /// [`set_model`](Self::set_model) with `key` already computed
    /// ([`EmbedModel::index_key`]). `None` leaves the key already in use: an empty
    /// read is not a new model, and not the empty key.
    pub fn set_model_with_key(
        &mut self,
        model: Option<&EmbedModel>,
        key: Option<&str>,
    ) -> Result<(), String> {
        let Some(model) = model else {
            if let Some(v) = self.vectors.take() {
                self.parked = Some(v);
            }
            return Ok(());
        };
        // Unreadable: leave the key already in use. An empty read is not a new model.
        let Some(key) = key else {
            return Ok(());
        };
        let key = key.to_string();
        if self.vectors.as_ref().is_some_and(|(k, _)| *k == key) {
            return Ok(());
        }
        if let Some(v) = self.parked.take_if(|(k, _)| *k == key) {
            self.vectors = Some(v);
            return Ok(());
        }
        let key = Some(key);
        let model = Some(model);
        self.vectors = None;
        self.parked = None;
        self.vectors_dirty = false;
        self.embed_failed.clear();
        self.embed_retry.clear();
        let keep = key.as_ref().map(|k| vectors::file_name(k));
        if let Ok(entries) = fs::read_dir(self.vectors_dir()) {
            for e in entries.flatten() {
                if Some(e.file_name().to_string_lossy().into_owned()) != keep {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
        let (Some(key), Some(model)) = (key, model) else {
            return Ok(());
        };
        let dim = model.dim as usize;
        let loaded = match self.state.vectors_stale {
            true => Err(LoadError::Missing),
            false => VectorFile::load(&self.vectors_path(&key), &key, dim),
        };
        let mut v = match loaded {
            Ok(v) => v,
            Err(LoadError::Missing | LoadError::OtherModel | LoadError::Damaged(_)) => {
                // Written over at the next commit.
                self.vectors_dirty = self.state.vectors_stale;
                VectorFile::new(&key, dim)?
            }
        };
        self.state.vectors_stale = false;
        // Files changed while another model was in use are embedded again.
        let current: BTreeSet<&str> = self.state.files.keys().map(String::as_str).collect();
        v.retain_paths(|p| current.contains(p));
        self.vectors = Some((key, v));
        Ok(())
    }

    /// Files with text but no vectors yet.
    pub fn pending_embeddings(&self) -> Vec<String> {
        let Some((_, v)) = &self.vectors else {
            return Vec::new();
        };
        let done = v.paths();
        self.state
            .files
            .iter()
            .filter(|(k, f)| {
                matches!(f.text, Text::Read(n) if n > 0)
                    && !done.contains(k.as_str())
                    && !self.embed_failed.contains(*k)
            })
            .map(|(k, _)| k.clone())
            .collect()
    }

    pub fn vectors_full(&self) -> bool {
        self.vectors
            .as_ref()
            .is_some_and(|(_, v)| v.len() >= vectors::MAX_VECTORS)
    }

    /// The key of the vectors in use ([`EmbedModel::index_key`]), when any are.
    pub fn model_key(&self) -> Option<&str> {
        self.vectors.as_ref().map(|(k, _)| k.as_str())
    }

    pub fn vector_count(&self) -> usize {
        self.vectors.as_ref().map_or(0, |(_, v)| v.len())
    }

    /// Embeds one file's text with `embed` (one vector per input). The text is read
    /// again rather than kept. Call [`Self::commit`] after a batch.
    pub fn embed_file(
        &mut self,
        rel: &str,
        model: &EmbedModel,
        embed: &mut Embed<'_>,
    ) -> Result<usize, String> {
        if self.vectors.is_none() {
            return Ok(0);
        }
        if self.through_link(rel) {
            self.embed_failed.insert(rel.to_string());
            return Ok(0);
        }
        // Read again in a child process, here on the search worker (a file read
        // before reads quickly).
        let text = match self.start_text(rel).map(extract::Reading::finish) {
            Some(Ok(t)) => t,
            _ => {
                self.embed_failed.insert(rel.to_string());
                return Ok(0);
            }
        };
        let pieces: Vec<String> = chunks(&text)
            .iter()
            .map(|c| model.document_text(c))
            .collect();
        let mut out = Vec::with_capacity(pieces.len());
        for batch in pieces.chunks(EMBED_BATCH) {
            match embed(batch) {
                Ok(v) if v.len() == batch.len() => out.extend(v),
                Ok(v) => {
                    self.embed_failed.insert(rel.to_string());
                    return Err(format!("{} vectors for {} pieces", v.len(), batch.len()));
                }
                // The model is being changed: not a try of this file.
                Err(e) if e == MODEL_CHANGING => return Err(e),
                Err(e) => {
                    // Kept for a second try (after the engine's wait) the first time.
                    if !self.embed_retry.insert(rel.to_string()) {
                        self.embed_failed.insert(rel.to_string());
                    }
                    return Err(e);
                }
            }
        }
        // Another length than the model's: the settings are wrong, not this file.
        if let Some(bad) = out.iter().find(|x| x.len() != model.dim as usize) {
            self.embed_failed.insert(rel.to_string());
            return Err(format!(
                "the model gave vectors of {} numbers, not {}",
                bad.len(),
                model.dim
            ));
        }
        let Some((_, v)) = &mut self.vectors else {
            return Ok(0);
        };
        let kept = v.replace(rel, out);
        if kept == 0 {
            self.embed_failed.insert(rel.to_string());
        }
        self.vectors_dirty = true;
        Ok(kept)
    }

    fn passes(&self, rel: &str, intent: &SearchIntent) -> bool {
        let Some(f) = self.state.files.get(rel) else {
            return false;
        };
        let ext = rel.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
        if !intent.extensions.is_empty()
            && !ext.as_ref().is_some_and(|e| intent.extensions.contains(e))
        {
            return false;
        }
        if ext.is_some_and(|e| intent.exclude_extensions.contains(&e)) {
            return false;
        }
        if let Some(r) = &intent.size {
            if !r.contains(f.size) {
                return false;
            }
        }
        if let Some(r) = &intent.modified {
            if !local_date(f.modified()).is_some_and(|d| r.contains(d)) {
                return false;
            }
        }
        true
    }

    /// Files matching `intent`, best first, at most `limit`. `query_vector` is the
    /// question's vector from the picked model, for meaning search. Word and meaning
    /// results are fused with RRF (k = 60); an asked-for order then sorts them.
    /// A relative path that leaves the folder is not a hit.
    pub fn search(
        &self,
        intent: &SearchIntent,
        query_vector: Option<&[f32]>,
        limit: usize,
    ) -> Result<Vec<Hit>, String> {
        Ok(self
            .search_stopping(intent, query_vector, limit, &AtomicBool::new(false))?
            .unwrap_or_default())
    }

    /// [`Self::search`], but `Ok(None)` when `cancel` is set. Checked before the
    /// word query, between that and the meaning query, and while the hits are
    /// built. One tantivy call itself is not interrupted.
    pub(crate) fn search_stopping(
        &self,
        intent: &SearchIntent,
        query_vector: Option<&[f32]>,
        limit: usize,
        cancel: &AtomicBool,
    ) -> Result<Option<Vec<Hit>>, String> {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let tq = TextQuery {
            terms: intent.keywords.clone(),
            phrases: intent.phrases.clone(),
            exclude: intent.exclude.clone(),
        };
        let by_words: Vec<String> = if tq.is_empty() {
            Vec::new()
        } else {
            self.text
                .search(&tq, CANDIDATES * 4)?
                .into_iter()
                .map(|(p, _)| p)
                .filter(|p| self.passes(p, intent))
                .take(CANDIDATES)
                .collect()
        };
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let by_meaning: Vec<String> = match (&self.vectors, query_vector) {
            (Some((_, v)), Some(q)) => {
                let excluded = self.excluded(intent)?;
                let found: Vec<(String, f32)> = v
                    .search(q, CANDIDATES * 4)
                    .into_iter()
                    .filter(|(p, _)| self.passes(p, intent) && !excluded.contains(p))
                    .collect();
                let floor = found.first().map_or(0.0, |b| (b.1 - MEANING_BAND).max(0.0));
                found
                    .into_iter()
                    .filter(|(_, s)| *s > floor)
                    .map(|(p, _)| p)
                    .take(CANDIDATES)
                    .collect()
            }
            _ => Vec::new(),
        };
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let file_key = |p: &str| {
            self.state
                .files
                .get(p)
                .map(|f| (f.mtime, f.size))
                .unwrap_or_default()
        };
        let mut order: Vec<(String, f64)> = if by_words.is_empty() && by_meaning.is_empty() {
            if intent.has_text()
                || query_vector.is_some()
                || (!intent.has_filters() && intent.sort.is_none())
            {
                Vec::new()
            } else {
                // Only filters ("지난주 PDF"): every file that passes.
                self.state
                    .files
                    .keys()
                    .filter(|k| self.passes(k, intent))
                    .cloned()
                    .map(|p| {
                        let score = file_key(&p).0 .0 as f64;
                        (p, score)
                    })
                    .collect()
            }
        } else {
            // Meaning first: it wins ties. The score is the RRF score.
            fuse::rrf(&[by_meaning.clone(), by_words.clone()])
        };
        if let Some(sort) = intent.sort {
            match sort {
                SortKey::Newest => {
                    order.sort_by_key(|item| std::cmp::Reverse(file_key(&item.0).0));
                }
                SortKey::Oldest => order.sort_by_key(|item| file_key(&item.0).0),
                SortKey::Largest => {
                    order.sort_by_key(|item| std::cmp::Reverse(file_key(&item.0).1));
                }
            }
            let n = order.len() as f64;
            for (i, (_, score)) in order.iter_mut().enumerate() {
                *score = n - i as f64;
            }
        } else if by_words.is_empty() && by_meaning.is_empty() {
            order.sort_by_key(|item| std::cmp::Reverse(file_key(&item.0).0));
        }
        let mut hits = Vec::new();
        for (n, (p, score)) in order.iter().enumerate() {
            if n.is_multiple_of(32) && cancel.load(Ordering::Relaxed) {
                return Ok(None);
            }
            if self.through_link(p) {
                continue;
            }
            let Some(path) = contained_path(&self.root, p) else {
                continue;
            };
            hits.push(Hit {
                path,
                by_words: by_words.iter().any(|w| w == p),
                by_meaning: by_meaning.iter().any(|w| w == p),
                score: *score,
            });
            if hits.len() == limit {
                break;
            }
        }
        Ok(Some(hits))
    }

    /// Files containing a word the question excludes ("…빼고").
    fn excluded(&self, intent: &SearchIntent) -> Result<BTreeSet<String>, String> {
        if intent.exclude.is_empty() {
            return Ok(BTreeSet::new());
        }
        let q = TextQuery {
            terms: intent.exclude.clone(),
            ..TextQuery::default()
        };
        Ok(self
            .text
            .search(&q, MAX_FILES)?
            .into_iter()
            .map(|(p, _)| p)
            .collect())
    }
}

/// Writes `bytes` to `path` safely: temporary file, flush to disk, rename over.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = path.parent().ok_or("no folder")?;
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".state-")
        .tempfile_in(dir)
        .map_err(|e| e.to_string())?;
    tmp.write_all(bytes).map_err(|e| e.to_string())?;
    tmp.as_file().sync_all().map_err(|e| e.to_string())?;
    tmp.persist(path).map_err(|e| e.error.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::{wtf8_to_wide, State, STATE_FILE};
    use crate::search::query::{parse, DateRange};
    use jiff::civil::Date;

    fn today() -> Date {
        Date::new(2026, 11, 1).unwrap()
    }

    struct T {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        dir: PathBuf,
    }

    fn setup(files: &[(&str, &str)]) -> T {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("folder");
        for (rel, body) in files {
            let p = root.join(rel);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        }
        let dir = folder_dir(&tmp.path().join("search"), &root);
        T {
            root,
            dir,
            _tmp: tmp,
        }
    }

    fn index_all(ix: &mut FolderIndex) -> Changes {
        let c = ix.scan();
        for r in c.removed.iter().chain(&c.changed) {
            ix.update(r).unwrap();
        }
        ix.commit().unwrap();
        c
    }

    fn names(hits: &[Hit]) -> Vec<String> {
        hits.iter()
            .map(|h| h.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect()
    }

    fn find(ix: &FolderIndex, q: &str) -> Vec<String> {
        names(&ix.search(&parse(q, today()), None, 50).unwrap())
    }

    #[test]
    fn files_are_found_by_name_and_text_and_changes_are_seen() {
        let t = setup(&[
            ("견적서.txt", "3분기 견적 금액"),
            ("docs/회의록.md", "다음 주 출장 일정 논의"),
            ("photo.jpg", "binary"),
            (".git/config", "견적"),
            ("node_modules/x/견적.txt", "견적"),
        ]);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        let c = index_all(&mut ix);
        assert_eq!(c.changed, ["docs/회의록.md", "photo.jpg", "견적서.txt"]);
        assert_eq!(ix.file_count(), 3, "hidden and node_modules are skipped");
        assert_eq!(find(&ix, "견적"), ["견적서.txt"]);
        assert_eq!(find(&ix, "출장 일정"), ["회의록.md"]);
        assert_eq!(find(&ix, "photo"), ["photo.jpg"]);
        assert_eq!(ix.entry("photo.jpg").unwrap().text, Text::None);
        assert_eq!(ix.entry("견적서.txt").unwrap().text, Text::Read(9));

        // Opening again: nothing to do.
        drop(ix);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        assert_eq!(ix.scan(), Changes::default());
        assert_eq!(find(&ix, "견적"), ["견적서.txt"]);

        // A change in size, a removal and a removed folder.
        fs::write(t.root.join("견적서.txt"), "계약 해지 통보").unwrap();
        fs::remove_dir_all(t.root.join("docs")).unwrap();
        let c = index_all(&mut ix);
        assert_eq!(c.changed, ["견적서.txt"]);
        assert_eq!(c.removed, ["docs/회의록.md"]);
        assert!(find(&ix, "출장").is_empty());
        assert_eq!(find(&ix, "해지"), ["견적서.txt"]);
        assert!(find(&ix, "금액").is_empty());
        // The watcher reports a folder gone: its files are forgotten.
        fs::create_dir_all(t.root.join("a/b")).unwrap();
        fs::write(t.root.join("a/b/c.txt"), "깊은 파일").unwrap();
        index_all(&mut ix);
        fs::remove_dir_all(t.root.join("a")).unwrap();
        ix.update("a").unwrap();
        ix.commit().unwrap();
        assert!(ix.entry("a/b/c.txt").is_none());
    }

    #[test]
    fn a_file_is_current_until_it_changes() {
        let t = setup(&[("a.txt", "four")]);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        assert!(ix.is_current("a.txt"));
        assert!(!ix.is_current("missing.txt"));
        let p = t.root.join("a.txt");
        let then = fs::metadata(&p).unwrap().modified().unwrap();
        let set_time = |time| {
            let f = fs::OpenOptions::new().write(true).open(&p).unwrap();
            f.set_modified(time).unwrap();
        };
        // Same time, other size.
        fs::write(&p, "five!").unwrap();
        set_time(then);
        assert!(!ix.is_current("a.txt"));
        // Same size, other time.
        fs::write(&p, "four").unwrap();
        set_time(then + std::time::Duration::from_secs(5));
        assert!(!ix.is_current("a.txt"));
        // Written, then size and time put back (`touch -r`).
        set_time(then);
        #[cfg(unix)]
        {
            assert!(!ix.is_current("a.txt"));
            assert_eq!(ix.scan().changed, ["a.txt"]);
        }
        index_all(&mut ix);
        assert!(ix.is_current("a.txt"));
        // Another file with the same size and time renamed over it (`cp -p`).
        let other = t.root.join("other");
        fs::write(&other, "FOUR").unwrap();
        fs::File::options()
            .write(true)
            .open(&other)
            .unwrap()
            .set_modified(fs::metadata(&p).unwrap().modified().unwrap())
            .unwrap();
        fs::rename(&other, &p).unwrap();
        #[cfg(unix)]
        assert!(!ix.is_current("a.txt"));
    }

    #[test]
    fn inodes_count_except_on_shares_and_fuse() {
        let t = setup(&[("b.txt", "x")]);
        assert!(inodes_last(&t.root), "a local folder");
        let made_up = [0x4d44, 0x2011_BAB0, 0x786F_4256];
        for share in [0x6573_5546, 0xFF53_4D42, 0xFE53_4D42, 0x517B, -0xACB2BE]
            .into_iter()
            .chain(made_up)
        {
            assert!(!inodes_last_on(share), "{share:#x}");
        }
        for local in [0xEF53, 0x0102_1994, 0x5846_5342, 0x9123_683E] {
            assert!(inodes_last_on(local), "{local:#x}");
        }
        // Where they do not last, a file renamed over with the same size and times
        // is taken as the same: better than reading everything after each mount.
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        ix.inodes = false;
        fs::write(t.root.join("a.txt"), "four").unwrap();
        ix.update("a.txt").unwrap();
        assert_eq!(ix.entry("a.txt").unwrap().stamp[2], 0);
        assert!(ix.is_current("a.txt"));
    }

    /// A file renamed over another right after it was written, with the same size
    /// and time: the change time is often the same too (it ticks only every few
    /// milliseconds), and only the inode tells them apart.
    #[cfg(unix)]
    #[test]
    fn a_file_renamed_over_at_once_is_not_current() {
        use std::os::unix::fs::MetadataExt;
        let t = setup(&[("a.txt", "four")]);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        let (p, other) = (t.root.join("a.txt"), t.root.join("other"));
        let mut same_ctime = 0;
        for _ in 0..200 {
            fs::write(&other, "FOUR").unwrap();
            fs::write(&p, "four").unwrap();
            let then = fs::metadata(&p).unwrap().modified().unwrap();
            let f = fs::File::options().write(true).open(&other).unwrap();
            f.set_modified(then).unwrap();
            drop(f);
            ix.update("a.txt").unwrap();
            fs::rename(&other, &p).unwrap();
            let (known, now) = (ix.entry("a.txt").unwrap().stamp, fs::metadata(&p).unwrap());
            if known[..2] == [now.ctime(), now.ctime_nsec()] {
                same_ctime += 1;
                assert!(!ix.is_current("a.txt"), "renamed over");
                if same_ctime == 5 {
                    break;
                }
            }
        }
        // A file system whose change time never repeats has nothing to check here.
        println!("{same_ctime} renames kept the change time");
    }

    #[test]
    fn a_kind_left_out_drops_its_files_not_the_word() {
        let t = setup(&[
            ("a.pdf", "report"),
            ("b.txt", "report pdf"),
            ("c.PDF", "report"),
        ]);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        let mut no_pdf = parse("report pdf 말고", today());
        assert_eq!(no_pdf.exclude_extensions, ["pdf"]);
        assert_eq!(names(&ix.search(&no_pdf, None, 10).unwrap()), ["b.txt"]);
        // Only that: every other file.
        no_pdf.keywords.clear();
        assert_eq!(names(&ix.search(&no_pdf, None, 10).unwrap()), ["b.txt"]);
    }

    /// A kind named, then left out later: the later phrase wins, so the search
    /// finds the other files, not nothing (히나타, PR #35).
    #[test]
    fn a_kind_named_then_left_out_finds_the_other_files() {
        // Found by name, so the PDF (not a real one here) counts too.
        let t = setup(&[
            ("분기 보고서.pdf", "x"),
            ("분기 보고서.txt", "x"),
            ("분기 보고서.md", "x"),
            ("분기 보고서.csv", "x"),
            ("회의록.csv", "x"),
            ("잊지말고.mp3", "x"),
        ]);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        let found = |q: &str| names(&ix.search(&parse(q, today()), None, 10).unwrap());
        // A word ending in 말고 is still a word (히나타, PR #36).
        assert_eq!(found("잊지말고"), ["잊지말고.mp3"]);
        let mut got = found("pdf 보고서 pdf 말고");
        got.sort();
        assert_eq!(
            got,
            ["분기 보고서.csv", "분기 보고서.md", "분기 보고서.txt"]
        );
        let mut got = found(".md 보고서 메모 말고");
        got.sort();
        assert_eq!(got, ["분기 보고서.csv", "분기 보고서.pdf"]);
        // Written on, or after a particle (히나타, PR #35).
        for q in ["보고서 pdf말고", "보고서 pdf는 빼고"] {
            let mut got = found(q);
            got.sort();
            assert_eq!(
                got,
                ["분기 보고서.csv", "분기 보고서.md", "분기 보고서.txt"],
                "{q}"
            );
        }
    }

    #[test]
    fn filters_alone_list_matching_files_newest_first() {
        let t = setup(&[("a.pdf", "x"), ("b.txt", "y"), ("c.txt", "zz")]);
        let set = |name: &str, day: u64| {
            let f = fs::File::options()
                .write(true)
                .open(t.root.join(name))
                .unwrap();
            f.set_modified(UNIX_EPOCH + Duration::from_secs(day * 86_400 + 43_200))
                .unwrap();
        };
        // 2026-10-30 is day 20_756 since 1970 (noon, so any time zone keeps the date).
        set("a.pdf", 20_756);
        set("b.txt", 20_755);
        set("c.txt", 20_100);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        let mut intent = SearchIntent {
            extensions: vec!["txt".into()],
            ..SearchIntent::default()
        };
        assert_eq!(
            names(&ix.search(&intent, None, 10).unwrap()),
            ["b.txt", "c.txt"]
        );
        intent.modified = Some(DateRange {
            start: Some(Date::new(2026, 10, 1).unwrap()),
            end: None,
        });
        assert_eq!(names(&ix.search(&intent, None, 10).unwrap()), ["b.txt"]);
        intent.extensions.clear();
        assert_eq!(
            names(&ix.search(&intent, None, 10).unwrap()),
            ["a.pdf", "b.txt"]
        );
        let largest = SearchIntent {
            sort: Some(SortKey::Largest),
            extensions: vec!["txt".into()],
            ..SearchIntent::default()
        };
        assert_eq!(
            names(&ix.search(&largest, None, 10).unwrap()),
            ["c.txt", "b.txt"]
        );
        // An order alone ("가장 큰 파일") lists the whole folder in that order.
        let oldest = SearchIntent {
            sort: Some(SortKey::Oldest),
            ..SearchIntent::default()
        };
        assert_eq!(
            names(&ix.search(&oldest, None, 10).unwrap()),
            ["c.txt", "b.txt", "a.pdf"]
        );
        // No text and no filters: nothing, rather than the whole folder.
        assert!(ix
            .search(&SearchIntent::default(), None, 10)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn new_files_past_the_file_cap_are_not_added() {
        let t = setup(&[("a.txt", "사과")]);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        // Pretend the folder already holds the most files it may.
        let entry = ix.entry("a.txt").unwrap().clone();
        for i in ix.state.files.len()..MAX_FILES {
            ix.state
                .files
                .insert(format!("fake/{i}.txt"), entry.clone());
        }
        fs::write(t.root.join("b.txt"), "바나나").unwrap();
        ix.update("b.txt").unwrap();
        assert!(ix.entry("b.txt").is_none());
        // A file it already knows is still updated.
        fs::write(t.root.join("a.txt"), "포도").unwrap();
        ix.update("a.txt").unwrap();
        ix.commit().unwrap();
        assert!(!find(&ix, "포도").is_empty());
    }

    #[test]
    fn a_full_folder_is_not_read_again_on_every_scan() {
        // As many files as the cap allows, then one more made while running.
        let t = setup(&[]);
        fs::create_dir_all(&t.root).unwrap();
        for i in 0..10 {
            fs::write(t.root.join(format!("f{i:05}.txt")), "").unwrap();
        }
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        ix.max_files = 10;
        let c = index_all(&mut ix);
        assert_eq!((c.changed.len(), c.truncated), (10, false));
        fs::write(t.root.join("a-new.txt"), "").unwrap();
        ix.update("a-new.txt").unwrap();
        assert!(ix.entry("a-new.txt").is_none(), "no room");
        let c = ix.scan();
        assert_eq!(
            (c.changed.len(), c.removed.len(), c.truncated),
            (0, 0, true)
        );
        // A file goes: the new one takes its place, once.
        fs::remove_file(t.root.join("f00007.txt")).unwrap();
        let c = index_all(&mut ix);
        assert_eq!(
            (c.changed, c.removed),
            (
                vec!["a-new.txt".to_string()],
                vec!["f00007.txt".to_string()]
            )
        );
        assert!(ix.entry("a-new.txt").is_some());
        let c = ix.scan();
        assert_eq!(
            (c.changed.len(), c.removed.len(), c.truncated),
            (0, 0, false)
        );
        // A file the watcher added past the scan's order stays.
        fs::write(t.root.join("a-new.txt"), "x").unwrap();
        fs::write(t.root.join("0-first.txt"), "").unwrap();
        let c = index_all(&mut ix);
        assert_eq!(
            c.changed,
            ["a-new.txt"],
            "known files stay; no room for 0-first"
        );
        assert!(c.truncated && c.removed.is_empty());
        assert_eq!(
            ix.scan(),
            Changes {
                truncated: true,
                ..Changes::default()
            }
        );
    }

    #[test]
    fn text_past_the_folder_budget_is_found_by_name_only() {
        let t = setup(&[("a.txt", "사과")]);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        // Pretend the folder already used the whole budget.
        ix.state.files.get_mut("a.txt").unwrap().text_bytes = TEXT_BUDGET - 3;
        fs::write(t.root.join("b.txt"), "바나나").unwrap();
        ix.update("b.txt").unwrap();
        ix.commit().unwrap();
        assert!(matches!(ix.entry("b.txt").unwrap().text, Text::Skipped(_)));
        assert!(find(&ix, "바나나").is_empty());
        // Replacing a file's own text does not count it twice.
        fs::write(t.root.join("a.txt"), "포도").unwrap();
        ix.update("a.txt").unwrap();
        ix.commit().unwrap();
        assert_eq!(ix.entry("a.txt").unwrap().text, Text::Read(2));
    }

    #[test]
    fn a_dictionary_change_reads_everything_again() {
        let t = setup(&[("a.txt", "사과")]);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        drop(ix);
        let mut state: State =
            serde_json::from_slice(&fs::read(t.dir.join(STATE_FILE)).unwrap()).unwrap();
        state.morph = true;
        fs::write(t.dir.join(STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
        let ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        assert_eq!(ix.file_count(), 0);
        assert_eq!(ix.scan().changed, ["a.txt"]);
        // A damaged state file also starts over.
        fs::write(t.dir.join(STATE_FILE), b"{oops").unwrap();
        drop(ix);
        let ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        assert_eq!(ix.scan().changed, ["a.txt"]);
    }

    /// A stand-in model: counts of letters by code point mod 16.
    fn fake(input: &[String]) -> Result<Vec<Vec<f32>>, String> {
        Ok(input
            .iter()
            .map(|s| {
                let mut v = vec![0.0f32; 16];
                for c in s.chars().filter(|c| c.is_alphanumeric()) {
                    v[c as usize % 16] += 1.0;
                }
                v
            })
            .collect())
    }

    /// An unreadable file is not a new key, and not the empty key (히나타, PR #36).
    #[cfg(unix)]
    #[test]
    fn an_unreadable_model_keeps_the_key_it_had() {
        use std::os::unix::fs::PermissionsExt;
        let t = setup(&[("a.txt", "aaaa aaaa")]);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        let file = t.dir.join("m.gguf");
        std::fs::write(&file, b"model-bytes").unwrap();
        let mut m = model(16);
        m.file = Some(file.clone());
        ix.set_model(Some(&m)).unwrap();
        let key = ix.model_key().unwrap().to_string();
        assert_ne!(key, "");
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        if crate::test_perm::skip_unless_unreadable(
            &file,
            "an_unreadable_model_keeps_the_key_it_had",
        ) {
            assert!(m.index_key().is_none());
            ix.set_model(Some(&m)).unwrap();
            ix.set_model_with_key(Some(&m), None).unwrap();
            assert_eq!(ix.model_key(), Some(key.as_str()));
        }
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    }

    fn model(dim: u32) -> EmbedModel {
        EmbedModel {
            id: "fake".into(),
            file: Some(std::env::temp_dir().join("fake.gguf")),
            dim,
            ..EmbedModel::default()
        }
    }

    fn embed_all(ix: &mut FolderIndex, m: &EmbedModel) {
        for r in ix.pending_embeddings() {
            ix.embed_file(&r, m, &mut fake).unwrap();
        }
        ix.commit().unwrap();
    }

    #[test]
    fn meaning_search_uses_the_picked_models_vectors() {
        let t = setup(&[
            ("a.txt", "aaaa aaaa"),
            ("b.txt", "bbbb bbbb"),
            ("e.txt", ""),
        ]);
        let m = model(16);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        assert!(
            ix.pending_embeddings().is_empty(),
            "no model, nothing to embed"
        );
        ix.set_model(Some(&m)).unwrap();
        assert_eq!(
            ix.pending_embeddings(),
            ["a.txt", "b.txt"],
            "empty files have no vectors"
        );
        embed_all(&mut ix, &m);
        assert!(ix.pending_embeddings().is_empty());
        let q = fake(&["abbb".into()]).unwrap().remove(0);
        // a.txt is a little similar, far below the best: left out.
        let hits = ix.search(&SearchIntent::default(), Some(&q), 5).unwrap();
        assert_eq!(names(&hits), ["b.txt"]);
        assert!(hits[0].by_meaning && !hits[0].by_words);
        // A word the question excludes drops meaning hits too; the next best is kept.
        let no_b = SearchIntent {
            exclude: vec!["bbbb".into()],
            ..SearchIntent::default()
        };
        assert_eq!(names(&ix.search(&no_b, Some(&q), 5).unwrap()), ["a.txt"]);
        // Both lists: fused, and marked. Each file tops one list; the meaning hit
        // wins the tie (the benchmark's questions are said in other words).
        let both = parse("aaaa", today());
        let hits = ix.search(&both, Some(&q), 5).unwrap();
        assert_eq!(names(&hits), ["b.txt", "a.txt"]);
        assert!(hits[0].by_meaning && hits[1].by_words);

        // Vectors outlive the session.
        drop(ix);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        ix.set_model(Some(&m)).unwrap();
        assert!(ix.pending_embeddings().is_empty());
        assert_eq!(ix.vector_count(), 2);
        // A changed file is embedded again.
        fs::write(t.root.join("a.txt"), "cccc").unwrap();
        index_all(&mut ix);
        assert_eq!(ix.pending_embeddings(), ["a.txt"]);
        embed_all(&mut ix, &m);

        // Another model (here: other settings) starts over and deletes the old file.
        let other = model(8);
        ix.set_model(Some(&other)).unwrap();
        assert_eq!(ix.pending_embeddings().len(), 2);
        let files = fs::read_dir(t.dir.join("vectors")).unwrap().count();
        assert_eq!(files, 0);
        // Meaning search off, or the model file gone for a moment: the vectors are
        // kept, and the same model coming back embeds only what changed meanwhile.
        ix.set_model(Some(&m)).unwrap();
        embed_all(&mut ix, &m);
        ix.set_model(None).unwrap();
        assert!(ix.pending_embeddings().is_empty());
        assert_eq!(ix.vector_count(), 0);
        assert_eq!(fs::read_dir(t.dir.join("vectors")).unwrap().count(), 1);
        // Another length each time: a write in the same clock tick keeps the time.
        fs::write(t.root.join("b.txt"), "dddd").unwrap();
        index_all(&mut ix);
        ix.set_model(Some(&m)).unwrap();
        assert_eq!(ix.pending_embeddings(), ["b.txt"]);
        assert_eq!(ix.vector_count(), 1);
        embed_all(&mut ix, &m);
        // Parked changes reach the disk.
        ix.set_model(None).unwrap();
        fs::write(t.root.join("b.txt"), "ffffff").unwrap();
        index_all(&mut ix);
        drop(ix);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        ix.set_model(Some(&m)).unwrap();
        assert_eq!(ix.vector_count(), 1);
        assert_eq!(ix.pending_embeddings(), ["b.txt"]);
        embed_all(&mut ix, &m);
        // A restart with no model and no change keeps them too.
        drop(ix);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        ix.set_model(None).unwrap();
        index_all(&mut ix);
        ix.set_model(Some(&m)).unwrap();
        assert_eq!(ix.vector_count(), 2);
        // Parked vectors are not taken for another model.
        ix.set_model(None).unwrap();
        ix.set_model(Some(&other)).unwrap();
        assert_eq!(ix.vector_count(), 0);
        assert_eq!(ix.pending_embeddings().len(), 2);
        ix.set_model(Some(&m)).unwrap();
        embed_all(&mut ix, &m);
        // A file changed while no vectors were loaded at all: those on disk may be
        // out of date, so the model starts over (and says so on disk).
        drop(ix);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        ix.set_model(None).unwrap();
        fs::write(t.root.join("a.txt"), "eeeeeeeee").unwrap();
        index_all(&mut ix);
        drop(ix);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        ix.set_model(Some(&m)).unwrap();
        assert_eq!(ix.vector_count(), 0);
        assert_eq!(ix.pending_embeddings(), ["a.txt", "b.txt"]);
        ix.commit().unwrap();
        drop(ix);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        ix.set_model(Some(&m)).unwrap();
        assert_eq!(ix.vector_count(), 0);
        embed_all(&mut ix, &m);
        drop(ix);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        ix.set_model(Some(&m)).unwrap();
        assert_eq!(ix.vector_count(), 2);
    }

    /// A request cut off once (the server reloading after an install) is not left as
    /// failed: the next try embeds the file, and a later cut-off gets its retry too.
    #[test]
    fn a_request_cut_off_once_is_tried_again() {
        let t = setup(&[("a.txt", "aaaa")]);
        let m = model(16);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        ix.set_model(Some(&m)).unwrap();
        let mut cut = |_: &[String]| -> Result<Vec<Vec<f32>>, String> { Err("reset".into()) };
        assert!(ix.embed_file("a.txt", &m, &mut cut).is_err());
        embed_all(&mut ix, &m);
        assert!(ix.vector_count() > 0);
        fs::write(t.root.join("a.txt"), "bbbb").unwrap();
        index_all(&mut ix);
        assert!(ix.embed_file("a.txt", &m, &mut cut).is_err());
        assert_eq!(ix.pending_embeddings(), ["a.txt"]);
        embed_all(&mut ix, &m);
        assert!(ix.pending_embeddings().is_empty());
        assert!(ix.vector_count() > 0);
    }

    /// While the model is being changed (its file replaced, say), a file is not
    /// tried, so it is not left out for the session (히나타, PR #35).
    #[test]
    fn a_model_being_changed_does_not_count_against_a_file() {
        let t = setup(&[("a.txt", "aaaa")]);
        let m = model(16);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        ix.set_model(Some(&m)).unwrap();
        let mut changing =
            |_: &[String]| -> Result<Vec<Vec<f32>>, String> { Err(MODEL_CHANGING.into()) };
        for _ in 0..3 {
            let e = ix.embed_file("a.txt", &m, &mut changing).unwrap_err();
            assert_eq!(e, MODEL_CHANGING);
            assert_eq!(ix.pending_embeddings(), ["a.txt"]);
        }
        // Its own retry is still there: one cut-off later, it is still tried.
        let mut cut = |_: &[String]| -> Result<Vec<Vec<f32>>, String> { Err("reset".into()) };
        assert!(ix.embed_file("a.txt", &m, &mut cut).is_err());
        assert_eq!(ix.pending_embeddings(), ["a.txt"]);
        embed_all(&mut ix, &m);
        assert!(ix.vector_count() > 0);
    }

    #[test]
    fn a_file_the_model_fails_on_is_not_retried_until_it_changes() {
        let t = setup(&[("a.txt", "aaaa")]);
        let m = model(16);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        ix.set_model(Some(&m)).unwrap();
        let mut broken = |_: &[String]| -> Result<Vec<Vec<f32>>, String> { Err("down".into()) };
        // An error from the model (a request cut off by a reload, say) gets one more
        // try; a second one leaves the file until it changes.
        assert!(ix.embed_file("a.txt", &m, &mut broken).is_err());
        assert_eq!(ix.pending_embeddings(), ["a.txt"]);
        assert!(ix.embed_file("a.txt", &m, &mut broken).is_err());
        assert!(ix.pending_embeddings().is_empty());
        let mut short = |_: &[String]| -> Result<Vec<Vec<f32>>, String> { Ok(vec![]) };
        fs::write(t.root.join("a.txt"), "bbbb").unwrap();
        index_all(&mut ix);
        assert_eq!(ix.pending_embeddings(), ["a.txt"]);
        assert!(ix.embed_file("a.txt", &m, &mut short).is_err());
        assert!(ix.pending_embeddings().is_empty());
        // Vectors of the wrong length: an error, nothing kept, not retried either.
        let mut wrong =
            |i: &[String]| -> Result<Vec<Vec<f32>>, String> { Ok(vec![vec![1.0; 3]; i.len()]) };
        fs::write(t.root.join("a.txt"), "cccc").unwrap();
        index_all(&mut ix);
        let e = ix.embed_file("a.txt", &m, &mut wrong).unwrap_err();
        assert!(e.contains("3 numbers, not 16"), "{e}");
        assert!(ix.pending_embeddings().is_empty());
        assert_eq!(ix.vector_count(), 0);
    }

    #[test]
    fn a_stop_while_saving_leaves_no_old_vectors_for_a_changed_file() {
        let t = setup(&[("a.txt", "aaaa")]);
        let m = model(16);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        ix.set_model(Some(&m)).unwrap();
        embed_all(&mut ix, &m);
        let vf = t
            .dir
            .join("vectors")
            .join(vectors::file_name(&m.index_key().unwrap()));
        let old = fs::read(&vf).unwrap();
        // The file changes; saving its vectors fails (as if the app stopped there).
        fs::write(t.root.join("a.txt"), "bbbb bbbb").unwrap();
        ix.update("a.txt").unwrap();
        fs::remove_file(&vf).unwrap();
        fs::create_dir(&vf).unwrap();
        assert!(ix.commit().is_err());
        drop(ix);
        fs::remove_dir(&vf).unwrap();
        fs::write(&vf, &old).unwrap();
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        ix.set_model(Some(&m)).unwrap();
        let c = ix.scan();
        for r in &c.changed {
            ix.update(r).unwrap();
        }
        assert_eq!(ix.pending_embeddings(), ["a.txt"], "embedded again");
    }

    #[test]
    fn damaged_vectors_are_made_again() {
        let t = setup(&[("a.txt", "aaaa")]);
        let m = model(16);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        ix.set_model(Some(&m)).unwrap();
        embed_all(&mut ix, &m);
        drop(ix);
        let vf = t
            .dir
            .join("vectors")
            .join(vectors::file_name(&m.index_key().unwrap()));
        let mut bytes = fs::read(&vf).unwrap();
        let n = bytes.len();
        bytes[n - 40] ^= 1;
        fs::write(&vf, bytes).unwrap();
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        ix.set_model(Some(&m)).unwrap();
        assert_eq!(ix.pending_embeddings(), ["a.txt"]);
    }

    /// A PDF or docx that crashes the reader, runs it out of memory or stack, or
    /// hangs it, ends only the child process reading it: the file is found by name
    /// only, the other files are read, and it is not read again until it changes
    /// (one that hangs only after MAX_TIMEOUTS scans).
    #[test]
    fn a_file_that_breaks_the_reader_is_found_by_name_only() {
        use crate::search::extract::tests::tiny_pdf;
        let t = setup(&[("a.txt", "zebratext")]);
        fs::write(t.root.join("b.pdf"), tiny_pdf("zebrabudget")).unwrap();
        let bad = [
            ("c.pdf", "%TEST-ABORT"),
            ("d.pdf", "%TEST-OOM"),
            ("e.docx", "%TEST-STACK"),
            ("f.pdf", "%TEST-HANG"),
        ];
        let bad: Vec<_> = bad
            .into_iter()
            .filter(|(_, how)| *how != "%TEST-OOM" || cfg!(target_os = "linux"))
            .collect();
        for (name, how) in &bad {
            fs::write(t.root.join(name), how).unwrap();
        }
        // What earlier versions left behind goes.
        fs::create_dir_all(&t.dir).unwrap();
        fs::write(t.dir.join(OLD_READING_FILE), b"{}").unwrap();
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        assert!(!t.dir.join(OLD_READING_FILE).exists());
        index_all(&mut ix);
        assert_eq!(find(&ix, "zebratext"), ["a.txt"]);
        assert_eq!(find(&ix, "zebrabudget"), ["b.pdf"]);
        // One that took too long is tried again at the next scans (a busy machine
        // can be the cause), up to MAX_TIMEOUTS times.
        for n in 1..MAX_TIMEOUTS {
            let e = ix.entry("f.pdf").unwrap().clone();
            let later = Text::Later {
                why: "reading the text took too long".into(),
                timeouts: n,
            };
            assert_eq!(e.text, later);
            assert_eq!(find(&ix, "f.pdf"), ["f.pdf"], "found by name meanwhile");
            assert_eq!(index_all(&mut ix).changed, ["f.pdf"]);
        }
        for (name, _) in &bad {
            let e = ix.entry(name).unwrap().clone();
            assert!(matches!(e.text, Text::Skipped(_)), "{name}: {e:?}");
            assert_eq!(find(&ix, name), [*name], "still found by name");
        }
        assert_eq!(ix.scan(), Changes::default(), "not read again");
        // Once it changes, it is read again.
        fs::write(t.root.join("c.pdf"), tiny_pdf("quokka")).unwrap();
        // A changed file starts its count again.
        fs::write(t.root.join("f.pdf"), "%TEST-HANG again").unwrap();
        index_all(&mut ix);
        assert_eq!(find(&ix, "quokka"), ["c.pdf"]);
        let e = ix.entry("f.pdf").unwrap().clone();
        assert!(matches!(e.text, Text::Later { timeouts: 1, .. }), "{e:?}");
    }

    /// A file whose reading times out is given three tries: two leave it for later,
    /// the third gives up. Changing its contents starts the count again; changing
    /// only its ctime (chmod) or inode does not, so that cannot retry it forever.
    #[test]
    fn a_hanging_file_gets_three_tries_while_its_contents_stay() {
        let t = setup(&[("f.pdf", "%TEST-HANG")]);
        let f = t.root.join("f.pdf");
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        let timeouts = |ix: &FolderIndex| match &ix.entry("f.pdf").unwrap().text {
            Text::Later { timeouts, .. } => Some(*timeouts),
            Text::Skipped(_) => None,
            other => panic!("{other:?}"),
        };
        index_all(&mut ix);
        assert_eq!(timeouts(&ix), Some(1));
        // New contents: counted from one again.
        fs::write(&f, "%TEST-HANG, changed").unwrap();
        index_all(&mut ix);
        assert_eq!(timeouts(&ix), Some(1));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&f, fs::Permissions::from_mode(0o600)).unwrap();
        }
        ix.update("f.pdf").unwrap();
        assert_eq!(timeouts(&ix), Some(2));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&f, fs::Permissions::from_mode(0o644)).unwrap();
        }
        ix.update("f.pdf").unwrap();
        assert_eq!(timeouts(&ix), None, "given up after three");
    }

    /// A file that cannot be opened because too many files are open is read again
    /// later, not marked unreadable (#32 Q2).
    #[cfg(unix)]
    #[test]
    fn too_many_open_files_leaves_the_file_for_later() {
        let t = setup(&[("a.txt", "zebratext")]);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        for code in [libc::EMFILE, libc::ENFILE] {
            OPEN_FAILS.set(Some(code));
            index_all(&mut ix);
            OPEN_FAILS.set(None);
            let e = ix.entry("a.txt").unwrap().clone();
            assert!(matches!(e.text, Text::Later { .. }), "{e:?}");
        }
        OPEN_FAILS.set(Some(libc::EACCES));
        ix.update("a.txt").unwrap();
        OPEN_FAILS.set(None);
        let e = ix.entry("a.txt").unwrap().clone();
        assert!(matches!(e.text, Text::Skipped(_)), "{e:?}");
        drop(ix);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        OPEN_FAILS.set(Some(libc::EMFILE));
        ix.update("a.txt").unwrap();
        OPEN_FAILS.set(None);
        ix.commit().unwrap();
        drop(ix);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        assert_eq!(ix.scan().changed, ["a.txt"], "read again");
        index_all(&mut ix);
        assert_eq!(find(&ix, "zebratext"), ["a.txt"]);
    }

    /// The text of a file deleted while a child read it is not kept.
    #[test]
    fn a_file_deleted_while_it_is_read_is_forgotten() {
        let t = setup(&[("f.pdf", "%TEST-HANG")]);
        let f = t.root.join("f.pdf");
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        let Ok(Update::InChild(pending, _child)) = ix.start_update("f.pdf") else {
            panic!("not read in a child");
        };
        fs::remove_file(&f).unwrap();
        ix.finish_update(pending, Ok("zebragone".into())).unwrap();
        ix.commit().unwrap();
        assert!(ix.entry("f.pdf").is_none());
        assert!(find(&ix, "zebragone").is_empty());
    }

    /// A reader that cannot be started (the app's file gone and no other way to
    /// start it) says nothing about the file: it is found by name and read again at
    /// the next scan, once a reader starts.
    #[test]
    fn a_reader_that_cannot_start_leaves_the_file_for_later() {
        use crate::search::extract::tests::tiny_pdf;
        use crate::search::worker::tests::PROGRAM;
        let t = setup(&[("a.txt", "zebratext")]);
        fs::write(t.root.join("b.pdf"), tiny_pdf("zebrabudget")).unwrap();
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        PROGRAM.set(Some(t._tmp.path().join("gone")));
        index_all(&mut ix);
        PROGRAM.set(None);
        assert_eq!(find(&ix, "zebratext"), ["a.txt"]);
        assert!(find(&ix, "zebrabudget").is_empty());
        let e = ix.entry("b.pdf").unwrap().clone();
        assert!(matches!(e.text, Text::Later { .. }), "{e:?}");
        assert_eq!(find(&ix, "b.pdf"), ["b.pdf"], "found by name");
        drop(ix);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        assert_eq!(ix.scan().changed, ["b.pdf"], "read again");
        index_all(&mut ix);
        assert_eq!(find(&ix, "zebrabudget"), ["b.pdf"]);
        assert_eq!(ix.scan(), Changes::default());
    }

    /// A directory symlink on Unix. On Windows, a directory symlink or a
    /// junction. Creating one must succeed: a failure is a failure, not a pass.
    /// The tests that call this are ignored on Windows, where the privilege
    /// may be missing, so that ignore is not counted as a pass either.
    fn dir_link(target: &Path, link: &Path) {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).expect("directory symlink in tempdir");
        }
        #[cfg(windows)]
        {
            let made = std::os::windows::fs::symlink_dir(target, link).is_ok()
                && fs::symlink_metadata(link).is_ok();
            if !made {
                let _ = fs::remove_file(link);
                let script = format!("mklink /J \"{}\" \"{}\"", link.display(), target.display());
                let status = std::process::Command::new("cmd")
                    .args(["/C", &script])
                    .status();
                assert!(
                    status.is_ok_and(|s| s.success()) && fs::symlink_metadata(link).is_ok(),
                    "cannot create a directory symlink or junction at {}",
                    link.display()
                );
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (target, link);
            panic!("this platform has no directory symlink or junction");
        }
    }

    /// A link to a parent finishes the walk. The files are found once, not
    /// again through the link.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "creating a directory symlink or junction needs a privilege this environment may not have"
    )]
    fn a_symlink_to_a_parent_finishes_and_does_not_duplicate() {
        let t = setup(&[("a.txt", "zebramarker"), ("sub/b.txt", "quokkafile")]);
        let link = t.root.join("sub/up");
        dir_link(&t.root, &link);
        assert!(
            linked_dir(&link),
            "the parent link was not a directory link"
        );
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        assert_eq!(find(&ix, "zebramarker"), ["a.txt"]);
        assert_eq!(find(&ix, "quokkafile"), ["b.txt"]);
        assert!(ix.entry("sub/up/a.txt").is_none(), "the link was followed");
        assert!(ix.entry("sub/up/sub/b.txt").is_none(), "the link looped");
        assert_eq!(ix.state.files.len(), 2);
        assert_eq!(ix.scan(), Changes::default());
    }

    /// A file that exists only in the link's target is not a search result.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "creating a directory symlink or junction needs a privilege this environment may not have"
    )]
    fn a_file_only_in_the_link_target_is_not_a_result() {
        let t = setup(&[("a.txt", "keptmarker")]);
        let outside = t._tmp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("only.txt"), "zebrasecret").unwrap();
        let link = t.root.join("link");
        dir_link(&outside, &link);
        assert!(linked_dir(&link));
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        assert!(
            find(&ix, "zebrasecret").is_empty(),
            "a file only behind the link was a result"
        );
        assert_eq!(find(&ix, "keptmarker"), ["a.txt"]);
        assert!(ix.entry("link/only.txt").is_none());
        assert_eq!(ix.scan(), Changes::default());
    }

    /// An individual update of a file under a link directory does not enter
    /// the index, the same as a full scan.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "creating a directory symlink or junction needs a privilege this environment may not have"
    )]
    fn an_update_of_a_file_under_a_link_is_not_indexed() {
        let t = setup(&[("a.txt", "keptmarker")]);
        let outside = t._tmp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("only.txt"), "zebrasecret").unwrap();
        let link = t.root.join("link");
        dir_link(&outside, &link);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        assert!(
            ix.entry("link/only.txt").is_none(),
            "scan indexed a file under the link"
        );
        ix.update("link/only.txt").unwrap();
        ix.commit().unwrap();
        assert!(
            ix.entry("link/only.txt").is_none(),
            "an update indexed a file under the link"
        );
        assert!(find(&ix, "zebrasecret").is_empty());
        assert_eq!(ix.scan(), Changes::default());
        let m = model(16);
        ix.set_model(Some(&m)).unwrap();
        assert_eq!(ix.embed_file("link/only.txt", &m, &mut fake), Ok(0));
        assert_eq!(ix.vector_count(), 0);
    }

    /// The Windows attribute check: a directory with the reparse attribute is
    /// excluded for every tag, including tags that are not name surrogates.
    /// A real reparse point is not created; the pure function takes the
    /// attribute and the tag.
    #[test]
    fn a_directory_reparse_point_is_excluded_whatever_the_tag() {
        const SYMLINK: u32 = 0xA000_000C;
        const MOUNT_POINT: u32 = 0xA000_0003;
        const CLOUD: u32 = 0x9000_001A;
        const DEDUP: u32 = 0x8000_0013;
        for tag in [SYMLINK, MOUNT_POINT, CLOUD, DEDUP, 0] {
            assert!(
                directory_reparse_excluded(true, FILE_ATTRIBUTE_REPARSE_POINT, tag),
                "tag {tag:#x} was kept"
            );
            assert!(
                !directory_reparse_excluded(false, FILE_ATTRIBUTE_REPARSE_POINT, tag),
                "a file reparse point was treated as a directory"
            );
            assert!(
                !directory_reparse_excluded(true, 0, tag),
                "a directory without the reparse attribute was excluded"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn files_behind_a_linked_folder_are_not_read() {
        let t = setup(&[("a.txt", "x")]);
        let outside = t._tmp.path().join("outside");
        fs::create_dir_all(outside.join("deep")).unwrap();
        fs::write(outside.join("deep/secret.txt"), "zebrasecret").unwrap();
        std::os::unix::fs::symlink(&outside, t.root.join("link")).unwrap();
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        assert!(ix.through_link("link/deep/secret.txt"));
        assert!(ix.through_link("gone/b.txt"), "a folder no longer there");
        assert!(!ix.through_link("a.txt"));
        // As the watcher reports it, and as a rescan finds it gone.
        for _ in 0..2 {
            ix.update("link/deep/secret.txt").unwrap();
            ix.commit().unwrap();
            assert!(ix.entry("link/deep/secret.txt").is_none());
            assert!(find(&ix, "zebrasecret").is_empty());
            assert_eq!(ix.scan(), Changes::default());
        }
        // Nor embedded, should it be in the list from an older version.
        let m = model(16);
        ix.set_model(Some(&m)).unwrap();
        assert_eq!(ix.embed_file("link/deep/secret.txt", &m, &mut fake), Ok(0));
        assert_eq!(ix.vector_count(), 0);
    }

    /// A folder swapped for a link between the check and the open: the open does not
    /// go through it. A link or a pipe at the last part is not opened at all: a pipe
    /// elsewhere reached through a link is not even touched (opening it would wake
    /// whoever writes to it).
    #[cfg(unix)]
    #[test]
    fn a_file_swapped_while_it_is_opened_is_not_read() {
        let t = setup(&[("d/e/a.txt", "inside"), ("b.txt", "x")]);
        let outside = t._tmp.path().join("outside");
        fs::create_dir_all(outside.join("e")).unwrap();
        fs::write(outside.join("e/a.txt"), "zebrasecret").unwrap();
        let ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        assert!(ix.open_inside("d/e/a.txt").is_ok());
        // A folder on the way is a link, at either depth.
        fs::rename(t.root.join("d"), t.root.join("d_real")).unwrap();
        std::os::unix::fs::symlink(&outside, t.root.join("d")).unwrap();
        assert!(ix.open_inside("d/e/a.txt").is_err());
        fs::remove_file(t.root.join("d")).unwrap();
        fs::rename(t.root.join("d_real"), t.root.join("d")).unwrap();
        fs::rename(t.root.join("d/e"), t.root.join("d/e_real")).unwrap();
        std::os::unix::fs::symlink(outside.join("e"), t.root.join("d/e")).unwrap();
        assert!(ix.open_inside("d/e/a.txt").is_err());
        fs::remove_file(t.root.join("d/e")).unwrap();
        fs::rename(t.root.join("d/e_real"), t.root.join("d/e")).unwrap();
        let mut file = ix.open_inside("d/e/a.txt").unwrap();
        let mut text = String::new();
        std::io::Read::read_to_string(&mut file, &mut text).unwrap();
        assert_eq!(text, "inside");
        // Not paths inside the folder.
        for rel in [
            "../outside/e/a.txt",
            "d/../b.txt",
            "./b.txt",
            "d//e/a.txt",
            "",
        ] {
            assert!(ix.open_inside(rel).is_err(), "{rel}");
        }
        // A link or a pipe as the file itself.
        std::os::unix::fs::symlink(outside.join("e/a.txt"), t.root.join("l.txt")).unwrap();
        assert!(ix.open_inside("l.txt").is_err());
        let mkfifo = |p: &Path| {
            let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        };
        mkfifo(&t.root.join("p.txt"));
        assert!(ix.open_inside("p.txt").is_err());
        // A pipe outside, through a link: its writer, waiting for a reader, stays waiting.
        let pipe = outside.join("pipe");
        mkfifo(&pipe);
        std::os::unix::fs::symlink(&pipe, t.root.join("q.txt")).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let writer = {
            let pipe = pipe.clone();
            std::thread::spawn(move || {
                let w = fs::OpenOptions::new().write(true).open(&pipe);
                tx.send(()).unwrap();
                drop(w);
            })
        };
        // Opened again and again while the writer gets to waiting.
        let until = std::time::Instant::now() + std::time::Duration::from_millis(300);
        while std::time::Instant::now() < until {
            assert!(ix.open_inside("q.txt").is_err());
        }
        let woken = rx
            .recv_timeout(std::time::Duration::from_millis(100))
            .is_ok();
        // Let the writer go.
        let r = {
            use std::os::unix::fs::OpenOptionsExt;
            fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK)
                .open(&pipe)
                .unwrap()
        };
        rx.recv().ok();
        writer.join().unwrap();
        drop(r);
        assert!(!woken, "the pipe outside was opened");
    }

    #[cfg(unix)]
    #[test]
    fn names_that_are_not_unicode_are_left_out_and_not_read_again() {
        use std::os::unix::ffi::OsStrExt;
        let t = setup(&[("a.txt", "x")]);
        let odd = |b: &[u8]| t.root.join(std::ffi::OsStr::from_bytes(b));
        fs::write(odd(b"\xff.txt"), "y").unwrap();
        fs::create_dir(odd(b"d\xfe")).unwrap();
        fs::write(odd(b"d\xfe/in.txt"), "z").unwrap();
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        assert_eq!(ix.rel(&odd(b"\xff.txt")), None);
        assert_eq!(index_all(&mut ix).changed, ["a.txt"]);
        assert_eq!(ix.scan(), Changes::default());
        assert_ne!(
            folder_dir(
                Path::new("/s"),
                &PathBuf::from(std::ffi::OsStr::from_bytes(b"/x/\xff"))
            ),
            folder_dir(
                Path::new("/s"),
                &PathBuf::from(std::ffi::OsStr::from_bytes(b"/x/\xfe"))
            )
        );
    }

    #[test]
    fn paths_outside_the_folder_and_the_index_itself_are_ignored() {
        let t = setup(&[("a.txt", "x")]);
        // The index stored inside the folder it indexes.
        let inner = t.root.join("search-data");
        let ix = FolderIndex::open(&t.root, &inner, None).unwrap();
        assert_eq!(ix.rel(Path::new("/elsewhere/a.txt")), None);
        assert_eq!(ix.rel(&t.root), None);
        assert!(ix.skipped("search-data/files.json"));
        assert!(ix.skipped("a/.hidden/b.txt"));
        assert!(!ix.skipped("a.txt"));
        assert_eq!(ix.scan().changed, ["a.txt"]);
        assert_ne!(
            folder_dir(Path::new("/s"), Path::new("/a")),
            folder_dir(Path::new("/s"), Path::new("/b"))
        );
    }

    /// Opening the folder writes its path. A broken meta file is not a broken
    /// index: the file list stays, a read-only open still searches, and the next
    /// open of this folder fills the path in again.
    #[test]
    fn opening_records_the_root_and_a_broken_meta_file_does_not_wipe_the_index() {
        let t = setup(&[("a.txt", "zebramarker")]);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        assert_eq!(
            read_index_root(&t.dir).as_ref().map(|r| r.path.as_path()),
            Some(t.root.as_path())
        );
        let files = fs::read(t.dir.join(STATE_FILE)).unwrap();
        fs::write(t.dir.join("root.json"), b"{not-json").unwrap();
        assert_eq!(read_index_root(&t.dir), None, "broken meta was trusted");
        let read = FolderIndex::open_read(&t.root, &t.dir, None, None, 0).unwrap();
        assert_eq!(find(&read, "zebramarker"), ["a.txt"]);
        assert_eq!(fs::read(t.dir.join("root.json")).unwrap(), b"{not-json");
        assert_eq!(fs::read(t.dir.join(STATE_FILE)).unwrap(), files);
        // The first open still holds the writer. Drop it before opening again.
        drop(ix);
        drop(read);
        let ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        assert_eq!(
            read_index_root(&t.dir).as_ref().map(|r| r.path.as_path()),
            Some(t.root.as_path())
        );
        assert_eq!(
            fs::read(t.dir.join(STATE_FILE)).unwrap(),
            files,
            "repairing the path rewrote the file list"
        );
        assert_eq!(find(&ix, "zebramarker"), ["a.txt"]);
    }

    /// An index from before the path was stored gets it when that folder is opened.
    #[test]
    fn an_old_index_without_a_root_file_is_filled_in_when_opened() {
        let t = setup(&[("a.txt", "zebramarker")]);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        drop(ix);
        fs::remove_file(t.dir.join("root.json")).unwrap();
        assert_eq!(read_index_root(&t.dir), None);
        let _ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        assert_eq!(
            read_index_root(&t.dir).as_ref().map(|r| r.path.as_path()),
            Some(t.root.as_path())
        );
    }

    /// A meta file whose path does not hash to this directory is not this folder.
    #[test]
    fn a_root_file_for_another_folder_is_not_trusted() {
        let t = setup(&[("a.txt", "zebramarker")]);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        let other = t._tmp.path().join("other");
        fs::create_dir(&other).unwrap();
        let meta = serde_json::json!({
            "version": 1,
            "encoded": hex::encode(other.as_os_str().as_encoded_bytes()),
        });
        fs::write(t.dir.join("root.json"), serde_json::to_vec(&meta).unwrap()).unwrap();
        assert_eq!(read_index_root(&t.dir), None);
        assert_eq!(find(&ix, "zebramarker"), ["a.txt"]);
    }

    /// Searching another view of an index the engine already holds must not take
    /// the writer lock (that wait is several seconds, then an error).
    #[test]
    fn a_read_only_open_does_not_wait_on_the_writer_lock() {
        let t = setup(&[("a.txt", "zebramarker")]);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        let started = std::time::Instant::now();
        let read = FolderIndex::open_read(&t.root, &t.dir, None, None, 0).unwrap();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "read-only open waited on the writer lock"
        );
        assert_eq!(find(&read, "zebramarker"), ["a.txt"]);
        assert_eq!(find(&ix, "zebramarker"), ["a.txt"]);
    }

    /// Indexed under a real folder, then that folder became a directory link.
    /// The file list still has the entry. Search leaves it out.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "creating a directory symlink or junction needs a privilege this environment may not have"
    )]
    fn a_hit_whose_parent_became_a_link_is_not_a_result() {
        let t = setup(&[
            ("keep.txt", "keptmarker"),
            ("sub/hidden.txt", "zebrasecret"),
        ]);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        assert_eq!(find(&ix, "zebrasecret"), ["hidden.txt"]);
        fs::remove_dir_all(t.root.join("sub")).unwrap();
        let outside = t._tmp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("hidden.txt"), "zebrasecret").unwrap();
        dir_link(&outside, &t.root.join("sub"));
        assert!(linked_dir(&t.root.join("sub")));
        assert!(
            find(&ix, "zebrasecret").is_empty(),
            "a file under the link was a result"
        );
        assert_eq!(find(&ix, "keptmarker"), ["keep.txt"]);
        assert!(
            ix.entry("sub/hidden.txt").is_some(),
            "search rewrote the file list"
        );
    }

    /// A `files.json` key that leaves the folder is not a hit. 「이 폴더」 and a
    /// later global merge both drop it.
    #[test]
    fn a_relative_path_that_leaves_the_folder_is_not_a_hit() {
        use crate::search::query::{SearchIntent, SizeRange};
        let t = setup(&[("a.txt", "zebramarker")]);
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        drop(ix);
        let mut state: State =
            serde_json::from_slice(&fs::read(t.dir.join(STATE_FILE)).unwrap()).unwrap();
        let entry = state.files.values().next().unwrap().clone();
        for key in [
            "../outside.txt",
            "foo/../../outside.txt",
            "./inside.txt",
            "/etc/passwd",
            "a/../a.txt",
        ] {
            state.files.insert(key.to_string(), entry.clone());
        }
        fs::write(t.dir.join(STATE_FILE), serde_json::to_vec(&state).unwrap()).unwrap();
        let read = FolderIndex::open_read(&t.root, &t.dir, None, None, 0).unwrap();
        let intent = SearchIntent {
            size: Some(SizeRange {
                min: None,
                max: None,
            }),
            ..SearchIntent::default()
        };
        let hits = read.search(&intent, None, 50).unwrap();
        assert!(
            hits.iter().all(|h| path_stays_under(&t.root, &h.path)),
            "a path outside the folder was a hit: {hits:?}"
        );
        assert!(
            hits.iter().any(|h| h.path.ends_with("a.txt")),
            "the real file was dropped"
        );
        assert!(contained_path(&t.root, "../outside.txt").is_none());
        assert!(contained_path(&t.root, "a/../a.txt").is_none());
        assert!(!path_stays_under(
            &t.root,
            &t.root.join("..").join("outside.txt")
        ));
    }

    /// Version 1 has no directory id. Opening the folder writes version 2 and the id.
    #[test]
    fn an_old_root_file_without_an_id_is_filled_in_on_open() {
        let t = setup(&[("a.txt", "zebramarker")]);
        let ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        drop(ix);
        let v1 = serde_json::json!({
            "version": 1,
            "encoded": hex::encode(t.root.as_os_str().as_encoded_bytes()),
        });
        fs::write(t.dir.join("root.json"), serde_json::to_vec(&v1).unwrap()).unwrap();
        let rec = read_index_root(&t.dir).unwrap();
        assert_eq!(rec.path, t.root);
        assert!(rec.id.is_none());
        assert!(!dir_replaced(&t.root, None));
        let _ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        let rec = read_index_root(&t.dir).unwrap();
        assert_eq!(rec.path, t.root);
        assert_eq!(rec.id, dir_id(&t.root));
        let raw: serde_json::Value =
            serde_json::from_slice(&fs::read(t.dir.join("root.json")).unwrap()).unwrap();
        assert_eq!(raw["version"], 2);
    }

    /// The same path after the directory is created again is a different id.
    #[test]
    fn a_recreated_folder_does_not_keep_the_old_directory_id() {
        let t = setup(&[("a.txt", "zebramarker")]);
        let ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        drop(ix);
        let saved = read_index_root(&t.dir)
            .unwrap()
            .id
            .expect("an id was stored");
        fs::remove_dir_all(&t.root).unwrap();
        fs::create_dir(&t.root).unwrap();
        let now = dir_id(&t.root).expect("the new folder has an id");
        // Some filesystems hand the same inode back at once. The skip is on
        // the stored id, so a reused inode is recorded as a different one.
        let previous = if now == saved {
            let previous = DirId {
                ino: saved.ino.wrapping_add(1),
                ..saved
            };
            let mut meta: serde_json::Value =
                serde_json::from_slice(&fs::read(t.dir.join("root.json")).unwrap()).unwrap();
            meta["id"]["ino"] = serde_json::json!(previous.ino);
            fs::write(t.dir.join("root.json"), serde_json::to_vec(&meta).unwrap()).unwrap();
            previous
        } else {
            saved
        };
        assert!(dir_replaced(&t.root, Some(previous)));
        assert!(!dir_replaced(&t.root, None));
        let _ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        assert_eq!(read_index_root(&t.dir).unwrap().id, Some(now));
    }

    #[test]
    fn wtf8_keeps_an_unpaired_surrogate() {
        assert_eq!(wtf8_to_wide(&[0xED, 0xA0, 0x80]).unwrap(), vec![0xD800]);
        assert_eq!(wtf8_to_wide(b"a").unwrap(), vec![u16::from(b'a')]);
        assert!(wtf8_to_wide(&[0xED, 0xA0]).is_none());
    }

    /// The hash directory is a symlink. It is not opened, and root.json is not
    /// created in the link target.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "creating a directory symlink or junction needs a privilege this environment may not have"
    )]
    fn a_symlinked_index_directory_is_not_opened_or_written() {
        let t = setup(&[("a.txt", "zebramarker")]);
        let outside = t._tmp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::create_dir_all(t.dir.parent().unwrap()).unwrap();
        dir_link(&outside, &t.dir);
        assert!(FolderIndex::open(&t.root, &t.dir, None).is_err());
        assert!(!outside.join("root.json").exists());
        assert!(!outside.join(STATE_FILE).exists());
        fs::remove_file(&t.dir).unwrap();
        let mut ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        index_all(&mut ix);
        drop(ix);
        let moved = t._tmp.path().join("moved-index");
        fs::rename(&t.dir, &moved).unwrap();
        dir_link(&moved, &t.dir);
        let before = fs::read(moved.join("root.json")).unwrap();
        assert!(FolderIndex::open_read(&t.root, &t.dir, None, None, 0).is_err());
        assert!(FolderIndex::open(&t.root, &t.dir, None).is_err());
        assert_eq!(fs::read(moved.join("root.json")).unwrap(), before);
        assert!(fs::symlink_metadata(&t.dir)
            .unwrap()
            .file_type()
            .is_symlink());
    }

    /// root.json itself is a symlink. It is not read and not replaced.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "creating a directory symlink or junction needs a privilege this environment may not have"
    )]
    fn a_linked_root_meta_file_is_not_read_or_replaced() {
        let t = setup(&[("a.txt", "zebramarker")]);
        let ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        drop(ix);
        let meta = t.dir.join("root.json");
        let parked = t.dir.join("root-real.json");
        fs::rename(&meta, &parked).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&parked, &meta).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(&parked, &meta).expect("file symlink in tempdir");
        assert!(final_is_link(&meta));
        assert_eq!(read_index_root(&t.dir), None, "the link was followed");
        let before = fs::read(&parked).unwrap();
        let _ix = FolderIndex::open(&t.root, &t.dir, None).unwrap();
        assert!(fs::symlink_metadata(&meta)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read(&parked).unwrap(), before);
        assert_eq!(read_index_root(&t.dir), None);
    }

    /// 「이 폴더」 still searches a folder the user opened when that folder is a
    /// directory link. Global search is what excludes it.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "creating a directory symlink or junction needs a privilege this environment may not have"
    )]
    fn searching_this_folder_still_includes_a_directory_link_that_was_opened() {
        let t = setup(&[("sub/a.txt", "zebramarker")]);
        let link = t._tmp.path().join("link");
        dir_link(&t.root, &link);
        let dir = folder_dir(&t._tmp.path().join("search-link"), &link);
        let mut ix = FolderIndex::open(&link, &dir, None).unwrap();
        index_all(&mut ix);
        assert_eq!(
            find(&ix, "zebramarker"),
            ["a.txt"],
            "this folder dropped a link the user opened"
        );
        assert!(global_root_excluded(&link));
        assert!(global_root_excluded(&link.join("sub")));
        assert!(!global_root_excluded(&t.root));
    }
}
