//! One file-safety layer for opening, creating, replacing, unpacking, and deleting.
//!
//! Callers that used to decide link policy, overwrite, and path checks on their
//! own come here. The open itself still uses [`crate::nofollow`] (one component
//! at a time, no follow). A replace writes a temporary file in the same
//! directory, `fsync`s it, checks the file id again, and only then renames.
//! The original bytes stay in place until that rename.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use crate::model_download::normalize_file_name;
use crate::nofollow::{self, OpenError};

/// Preview text is cut here. The rest of the file is not read.
pub const PREVIEW_TEXT_LIMIT: u64 = 256 * 1024;
/// Images, archives, and media previews stop here.
pub const PREVIEW_BINARY_LIMIT: u64 = 32 * 1024 * 1024;
/// Hex preview page. The only 4 KiB cap: preview reads and the hex dump share it.
pub const HEX_PREVIEW_LIMIT: u64 = 4096;
/// Unpacked entries, files and directories together.
pub const UNPACK_MAX_FILES: u64 = 100_000;
/// Uncompressed bytes of one unpack.
pub const UNPACK_MAX_BYTES: u64 = 1024 * 1024 * 1024;
/// Folders inside one archive entry name.
const UNPACK_MAX_DEPTH: usize = 32;
/// Uncompressed size over compressed size, for one entry and for the archive.
const UNPACK_MAX_RATIO: u64 = 100;

/// What a verified delete did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removed {
    /// The confirmed file or directory is gone.
    Gone,
    /// It was already absent.
    Missing,
    /// The path now names a different file. Nothing was removed.
    NotTheSame,
}

/// A new file, and whether the typed name was already taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    pub path: PathBuf,
    pub renamed: bool,
}

/// What the caller chose when a name is already taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlaceChoice {
    /// Write nothing and report the clash.
    Ask,
    /// Replace a regular file through the safety layer.
    Overwrite,
    /// Leave the existing name untouched.
    Skip,
    /// Write `stem_N` beside the existing name.
    NewName,
}

/// Result of creating or unpacking when the name might already exist.
#[derive(Debug)]
pub enum Placed {
    Written(Written),
    /// The name exists. Nothing was written.
    Clash {
        path: PathBuf,
    },
    Skipped {
        path: PathBuf,
    },
    /// The file has two or more names. Nothing was written.
    HardLink {
        path: PathBuf,
        hold: nofollow::HardLinkHold,
    },
}

/// Where an unpack landed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnpackReport {
    pub files: usize,
    pub dest: PathBuf,
    pub renamed: bool,
}

/// Bytes read for a preview, never more than the limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capped {
    pub bytes: Vec<u8>,
    pub len: u64,
    pub truncated: bool,
}

/// Why a link or birth-time test did not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipClass {
    /// Symlink, junction, or hard link could not be created.
    Link,
    /// The machine cannot satisfy the test (permissions, birth time).
    Environment,
}

impl SkipClass {
    fn as_str(self) -> &'static str {
        match self {
            Self::Link => "link",
            Self::Environment => "env",
        }
    }
}

static SKIP_LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Whether a recorded link skip fails the test.
///
/// The default records the line and returns, so a runner that cannot create
/// links stays green. `AIFM_REQUIRE_LINKS=1` uses [`SkipPolicy::Require`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum SkipPolicy {
    /// Write the skip line and continue.
    Record,
    /// Write the skip line, then panic.
    Require,
}

/// Records a skipped link test.
///
/// The line is `AIFM_SKIP\tlink\t<test>\t<reason>` on stderr and, when the
/// log can be opened, appended to `AIFM_SKIP_LOG` or `target/aifm-skips.log`.
/// The count of those lines is separate from the pass count. Set
/// `AIFM_REQUIRE_LINKS=1` to panic after recording. Environment skips stay
/// log-only either way.
pub fn skip_link(reason: &str) {
    let policy = if std::env::var_os("AIFM_REQUIRE_LINKS").is_some_and(|value| value == "1") {
        SkipPolicy::Require
    } else {
        SkipPolicy::Record
    };
    apply_skip(SkipClass::Link, reason, policy);
}

/// Record `reason` and panic only when `policy` is [`SkipPolicy::Require`].
/// Tests call this directly so they do not depend on the process environment.
pub(crate) fn apply_skip(class: SkipClass, reason: &str, policy: SkipPolicy) {
    record_skip(class, reason);
    if class == SkipClass::Link && policy == SkipPolicy::Require {
        panic!("link test skipped: {reason}");
    }
}

/// Records a skip that is not a missing link. It is not a failure under
/// `AIFM_REQUIRE_LINKS`.
pub fn skip_environment(reason: &str) {
    record_skip(SkipClass::Environment, reason);
}

/// Lines recorded in this process, in order.
pub fn skip_lines() -> Vec<String> {
    match SKIP_LINES.lock() {
        Ok(lines) => lines.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    }
}

fn record_skip(class: SkipClass, reason: &str) {
    let current = std::thread::current();
    let test = current.name().unwrap_or("-");
    let line = format!("AIFM_SKIP\t{}\t{test}\t{reason}", class.as_str());
    eprintln!("{line}");
    match SKIP_LINES.lock() {
        Ok(mut lines) => lines.push(line.clone()),
        Err(poisoned) => poisoned.into_inner().push(line.clone()),
    }
    if let Err(err) = append_skip_log(&line) {
        eprintln!("AIFM_SKIP_LOG\t{err}");
    }
    let _ = class;
}

fn skip_log_path() -> PathBuf {
    std::env::var_os("AIFM_SKIP_LOG")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/aifm-skips.log"))
}

fn append_skip_log(line: &str) -> io::Result<()> {
    let path = skip_log_path();
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(file, "{line}")?;
    Ok(())
}

/// Directory to store as the current folder.
///
/// A path that contains a symlink or a junction is kept as the user named it.
/// `canonicalize` is used only when no component is a link, so a link is not
/// rewritten to its target and later writes do not lose the link check.
pub fn stored_directory(path: &Path) -> PathBuf {
    let lexical = nofollow::lexical(path);
    match nofollow::walk(&lexical) {
        nofollow::Walk::Link | nofollow::Walk::Io(_) => return lexical,
        nofollow::Walk::Clear => {}
    }
    fs::canonicalize(&lexical).unwrap_or(lexical)
}

/// `name` is one safe file name: no separators, `..`, drive, UNC, or reserved device.
pub fn leaf_name(name: &str) -> Result<String, String> {
    normalize_file_name(name)
}

/// `dest`, or `stem_N.ext` when that directory entry already exists.
///
/// A dangling symlink counts as taken. The shape matches
/// [`crate::ai_needle3::ensure_unique_destination`].
pub fn unused_copy_name(dest: &Path) -> Result<PathBuf, String> {
    if fs::symlink_metadata(dest).is_err() {
        return Ok(dest.to_path_buf());
    }
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let file_name = dest
        .file_name()
        .unwrap_or_else(|| std::ffi::OsStr::new("file"));
    let (stem, ext) = split_copy_suffix(file_name);
    for i in 1..10_000 {
        let name = fit_leaf_name(&stem, &format!("_{i}"), &ext);
        let candidate = parent.join(&name);
        if fs::symlink_metadata(&candidate).is_err() {
            return Ok(candidate);
        }
    }
    Err(format!("No free name beside {}", dest.display()))
}

/// `file.tar.gz` keeps `.tar.gz`. A single extension stays the last component.
fn split_copy_suffix(file_name: &std::ffi::OsStr) -> (std::ffi::OsString, String) {
    let text = file_name.to_string_lossy();
    const MULTI: &[&str] = &[
        ".tar.gz",
        ".tar.bz2",
        ".tar.xz",
        ".tar.zst",
        ".tar.lz",
        ".tar.lzma",
        ".tar.z",
    ];
    for ext in MULTI {
        if let Some(stem) = text.strip_suffix(ext) {
            if !stem.is_empty() {
                return (std::ffi::OsString::from(stem), (*ext).to_string());
            }
        }
    }
    let path = Path::new(file_name);
    let stem = path.file_stem().unwrap_or(file_name).to_os_string();
    let ext = path
        .extension()
        .map(|ext| format!(".{}", ext.to_string_lossy()))
        .unwrap_or_default();
    (stem, ext)
}

/// Leaf names are at most 255 bytes. The cut stays on a UTF-8 boundary.
fn fit_leaf_name(stem: &std::ffi::OsStr, suffix: &str, ext: &str) -> std::ffi::OsString {
    let extra = suffix.len() + ext.len();
    let room = 255usize.saturating_sub(extra.max(1));
    let bytes = os_bytes(stem);
    let mut end = room.min(bytes.len());
    while end > 0 && (bytes[end - 1] & 0b1100_0000) == 0b1000_0000 {
        end -= 1;
    }
    if end == 0 {
        end = room.min(bytes.len()).min(1);
    }
    let mut name = os_from_bytes(&bytes[..end]);
    name.push(suffix);
    name.push(ext);
    name
}

#[cfg(unix)]
fn os_bytes(name: &std::ffi::OsStr) -> &[u8] {
    use std::os::unix::ffi::OsStrExt;
    name.as_bytes()
}

#[cfg(not(unix))]
fn os_bytes(name: &std::ffi::OsStr) -> Vec<u8> {
    name.to_string_lossy().into_owned().into_bytes()
}

#[cfg(unix)]
fn os_from_bytes(bytes: &[u8]) -> std::ffi::OsString {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::OsStr::from_bytes(bytes).to_os_string()
}

#[cfg(not(unix))]
fn os_from_bytes(bytes: &[u8]) -> std::ffi::OsString {
    String::from_utf8_lossy(bytes).into_owned().into()
}

/// Creates `name` inside `dir`. An existing name is a clash and is not written.
///
/// `name` is not joined if it contains a separator, `..`, or an absolute form.
/// Intermediate directories are not created.
pub fn create_named(dir: &Path, name: &str, bytes: &[u8]) -> Result<Placed, String> {
    create_named_choice(dir, name, bytes, PlaceChoice::Ask)
}

/// [`create_named`], applying `choice` when the name already exists.
pub fn create_named_choice(
    dir: &Path,
    name: &str,
    bytes: &[u8],
    choice: PlaceChoice,
) -> Result<Placed, String> {
    if !dir.is_absolute() {
        return Err("destination is not an absolute path".into());
    }
    let name = leaf_name(name)?;
    let requested = dir.join(&name);
    if requested.parent() != Some(dir) {
        return Err("name escapes the folder".into());
    }
    if fs::symlink_metadata(&requested).is_err() {
        write_exclusive(&requested, bytes)?;
        return Ok(Placed::Written(Written {
            path: requested,
            renamed: false,
        }));
    }
    match choice {
        PlaceChoice::Ask => Ok(Placed::Clash { path: requested }),
        PlaceChoice::Skip => Ok(Placed::Skipped { path: requested }),
        PlaceChoice::NewName => {
            let path = unused_copy_name(&requested)?;
            write_exclusive(&path, bytes)?;
            Ok(Placed::Written(Written {
                path,
                renamed: true,
            }))
        }
        PlaceChoice::Overwrite => overwrite_place(&requested, bytes),
    }
}

fn overwrite_place(path: &Path, bytes: &[u8]) -> Result<Placed, String> {
    match nofollow::overwrite(path, bytes) {
        Ok(()) => Ok(Placed::Written(Written {
            path: path.to_path_buf(),
            renamed: false,
        })),
        Err(OpenError::HardLink { hold, path }) => Ok(Placed::HardLink { path, hold: *hold }),
        Err(OpenError::Io(err)) if err.kind() == io::ErrorKind::NotFound => {
            write_exclusive(path, bytes)?;
            Ok(Placed::Written(Written {
                path: path.to_path_buf(),
                renamed: false,
            }))
        }
        Err(err) => Err(err.to_string()),
    }
}

/// Replaces one hard-link name after the user chose that. Other names keep
/// the old bytes. A changed id writes nothing.
pub fn detach_name(path: &Path, bytes: &[u8], hold: &nofollow::HardLinkHold) -> Result<(), String> {
    nofollow::overwrite_detached(path, bytes, hold).map_err(|err| err.to_string())
}

/// Creates `file_path` when its final component is a safe leaf and the path
/// does not contain `..`. An existing name is not overwritten.
pub fn create_at(file_path: &Path, bytes: &[u8]) -> Result<Placed, String> {
    if file_path
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err("name escapes the folder".into());
    }
    let parent = file_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| "no folder".to_string())?;
    let name = file_path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "file name is empty".to_string())?;
    let placed = create_named(parent, name, bytes)?;
    if let Placed::Written(ref written) = placed {
        if written.path.parent() != Some(parent) {
            let remove = fs::remove_file(&written.path);
            return Err(match remove {
                Ok(()) => "name escapes the folder".into(),
                Err(err) => format!("name escapes the folder; {err}"),
            });
        }
    }
    Ok(placed)
}

fn write_exclusive(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if nofollow::is_pipe_path(path) {
        return Err(format!("refused a special file: {}", path.display()));
    }
    let mut file = match nofollow::create_new(path) {
        Ok(file) => file,
        Err(err) => return Err(err.to_string()),
    };
    if let Err(err) = file.write_all(bytes).and_then(|_| file.sync_all()) {
        drop(file);
        return Err(discard_partial(path, err.to_string()));
    }
    Ok(())
}

fn discard_partial(path: &Path, err: String) -> String {
    match fs::remove_file(path) {
        Ok(()) => err,
        Err(remove) if remove.kind() == io::ErrorKind::NotFound => err,
        Err(remove) => format!("{err}; {remove}"),
    }
}

/// Replaces a regular file, or creates it when it is absent.
///
/// The existing bytes are not truncated. See [`nofollow::overwrite`].
pub fn replace_or_create(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if file_path_has_parent_dir(path) {
        return Err("name escapes the folder".into());
    }
    match nofollow::overwrite(path, bytes) {
        Ok(()) => Ok(()),
        Err(OpenError::Io(err)) if err.kind() == io::ErrorKind::NotFound => {
            write_exclusive(path, bytes)
        }
        Err(err) => Err(err.to_string()),
    }
}

fn file_path_has_parent_dir(path: &Path) -> bool {
    path.components()
        .any(|component| matches!(component, Component::ParentDir))
}

/// Reads at most `limit` bytes.
///
/// `follow_link` is for a preview the product allows to read through a symlink.
/// The follow uses a non-blocking open and then `fstat`, so a FIFO is refused
/// instead of waited on. Any other open error is returned; it is not hidden
/// behind a second open.
/// Why a capped read stopped. A link is not the same as any other open error.
#[derive(Debug)]
pub enum ReadError {
    Link { path: PathBuf },
    Other(String),
}

impl std::fmt::Display for ReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Link { path } => write!(f, "refused a link: {}", path.display()),
            Self::Other(err) => write!(f, "{err}"),
        }
    }
}

impl From<ReadError> for String {
    fn from(err: ReadError) -> Self {
        err.to_string()
    }
}

pub fn read_capped(path: &Path, limit: u64, follow_link: bool) -> Result<Capped, ReadError> {
    if nofollow::is_pipe_path(path) {
        return Err(ReadError::Other(format!(
            "refused a special file: {}",
            path.display()
        )));
    }
    let file = match nofollow::open_read(path) {
        Ok(file) => file,
        Err(OpenError::Link(_)) if follow_link => open_followed(path)?,
        Err(OpenError::Link(path)) => return Err(ReadError::Link { path }),
        Err(err) => return Err(ReadError::Other(err.to_string())),
    };
    read_limit(file, limit)
}

fn open_followed(path: &Path) -> Result<File, ReadError> {
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)
            .map_err(|err| ReadError::Other(err.to_string()))?
    };
    #[cfg(not(unix))]
    let file = {
        if crate::nofollow::is_pipe_path(path) {
            return Err(ReadError::Other(format!(
                "refused a special file: {}",
                path.display()
            )));
        }
        // A link was followed to get here. Read that target and refuse a
        // pipe before `File::open`, which would block on it.
        if let Ok(target) = fs::read_link(path) {
            if crate::nofollow::is_pipe_path(&target) {
                return Err(ReadError::Other(format!(
                    "refused a special file: {}",
                    target.display()
                )));
            }
        }
        fs::File::open(path).map_err(|err| ReadError::Other(err.to_string()))?
    };
    ensure_regular_file(&file, path)?;
    Ok(file)
}

fn ensure_regular_file(file: &File, path: &Path) -> Result<(), ReadError> {
    let meta = file
        .metadata()
        .map_err(|err| ReadError::Other(err.to_string()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        let kind = meta.file_type();
        if kind.is_fifo() || kind.is_char_device() || kind.is_block_device() || kind.is_socket() {
            return Err(ReadError::Other(format!(
                "refused a special file: {}",
                path.display()
            )));
        }
    }
    #[cfg(windows)]
    refuse_non_disk(file, path)?;
    if !meta.is_file() {
        return Err(ReadError::Other(format!("not a file: {}", path.display())));
    }
    Ok(())
}

#[cfg(windows)]
fn refuse_non_disk(file: &File, path: &Path) -> Result<(), ReadError> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::GetFileType;
    // SAFETY: the handle is the file just opened. The call only classifies it.
    let kind = unsafe { GetFileType(file.as_raw_handle()) };
    let base = kind & !0x8000;
    if base != 0x0001 {
        return Err(ReadError::Other(format!(
            "refused a special file: {}",
            path.display()
        )));
    }
    Ok(())
}

fn read_limit(file: File, limit: u64) -> Result<Capped, ReadError> {
    ensure_regular_fd(&file)?;
    let len = file
        .metadata()
        .map_err(|err| ReadError::Other(err.to_string()))?
        .len();
    let mut bytes = Vec::new();
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|err| ReadError::Other(err.to_string()))?;
    Ok(Capped {
        bytes,
        len,
        truncated: len > limit,
    })
}

fn ensure_regular_fd(file: &File) -> Result<(), ReadError> {
    let meta = file
        .metadata()
        .map_err(|err| ReadError::Other(err.to_string()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        let kind = meta.file_type();
        if kind.is_fifo() || kind.is_char_device() || kind.is_block_device() || kind.is_socket() {
            return Err(ReadError::Other("refused a special file".into()));
        }
    }
    #[cfg(windows)]
    refuse_non_disk(file, Path::new("."))?;
    if !meta.is_file() {
        return Err(ReadError::Other("not a file".into()));
    }
    Ok(())
}

/// Opens a regular file for a streaming read. A FIFO or a device is refused.
pub fn open_regular(path: &Path, follow_link: bool) -> Result<File, String> {
    if nofollow::is_pipe_path(path) {
        return Err(format!("refused a special file: {}", path.display()));
    }
    let file = match nofollow::open_read(path) {
        Ok(file) => file,
        Err(OpenError::Link(_)) if follow_link => open_followed(path)?,
        Err(err) => return Err(err.to_string()),
    };
    ensure_regular_fd(&file)?;
    Ok(file)
}

/// Unpacks `zip_path` into a new directory at `dest_dir`.
///
/// The archive is extracted into a temporary directory beside `dest_dir` and
/// renamed into place only after every file has been `fsync`ed. An existing
/// `dest_dir` is left untouched and the result uses [`unused_copy_name`].
/// A symlink inside the destination is not a place files are written: the
/// temporary directory starts empty. Entry names that leave the directory,
/// and archives over the size or count limit, fail and the temporary directory
/// is removed.
pub fn unpack_zip(zip_path: &Path, dest_dir: &Path) -> Result<UnpackOutcome, String> {
    unpack_choosing(zip_path, dest_dir, PlaceChoice::Ask)
}

/// [`unpack_zip`], applying `choice` when `dest_dir` already exists.
/// Unpack over a hard-linked file after the user chose to detach that name.
/// The other names keep the old bytes. A changed id writes nothing.
pub fn unpack_detach(
    zip_path: &Path,
    dest_dir: &Path,
    hold: &nofollow::HardLinkHold,
) -> Result<UnpackOutcome, String> {
    unpack_replacing(
        zip_path,
        dest_dir,
        UNPACK_MAX_FILES,
        UNPACK_MAX_BYTES,
        Some(hold),
    )
}

pub fn unpack_choosing(
    zip_path: &Path,
    dest_dir: &Path,
    choice: PlaceChoice,
) -> Result<UnpackOutcome, String> {
    unpack_choosing_capped(
        zip_path,
        dest_dir,
        UNPACK_MAX_FILES,
        UNPACK_MAX_BYTES,
        choice,
        false,
        None,
    )
}

fn unpack_replacing(
    zip_path: &Path,
    dest_dir: &Path,
    max_files: u64,
    max_bytes: u64,
    hold: Option<&nofollow::HardLinkHold>,
) -> Result<UnpackOutcome, String> {
    unpack_choosing_capped(
        zip_path,
        dest_dir,
        max_files,
        max_bytes,
        PlaceChoice::Overwrite,
        true,
        hold,
    )
}

/// Where an unpack landed, or why it stopped before writing.
#[derive(Debug)]
pub enum UnpackOutcome {
    Done(UnpackReport),
    Clash {
        dest: PathBuf,
    },
    Skipped {
        dest: PathBuf,
    },
    HardLink {
        dest: PathBuf,
        hold: nofollow::HardLinkHold,
    },
}

fn unpack_choosing_capped(
    zip_path: &Path,
    dest_dir: &Path,
    max_files: u64,
    max_bytes: u64,
    choice: PlaceChoice,
    detach: bool,
    hold: Option<&nofollow::HardLinkHold>,
) -> Result<UnpackOutcome, String> {
    let parent = dest_dir
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| "no folder".to_string())?;
    nofollow::open_read(parent).map_err(|err| err.to_string())?;
    let exists = fs::symlink_metadata(dest_dir).is_ok();
    let dest = if exists {
        match choice {
            PlaceChoice::Ask => {
                return Ok(UnpackOutcome::Clash {
                    dest: dest_dir.to_path_buf(),
                });
            }
            PlaceChoice::Skip => {
                return Ok(UnpackOutcome::Skipped {
                    dest: dest_dir.to_path_buf(),
                });
            }
            PlaceChoice::NewName => unused_copy_name(dest_dir)?,
            PlaceChoice::Overwrite => dest_dir.to_path_buf(),
        }
    } else {
        dest_dir.to_path_buf()
    };
    if exists && choice == PlaceChoice::Overwrite && !detach {
        if let Some(outcome) = refuse_overwrite_target(&dest)? {
            return Ok(outcome);
        }
    }
    let tmp = make_temp_dir(parent, ".aifm-unpack-")?;
    let extracted = match extract_zip(zip_path, &tmp, max_files, max_bytes) {
        Ok(count) => count,
        Err(err) => return Err(remove_our_tree(&tmp, err)),
    };
    if let Err(err) = sync_dir(&tmp) {
        return Err(remove_our_tree(&tmp, err));
    }
    let landed = if exists && choice == PlaceChoice::Overwrite {
        replace_tree(&tmp, &dest, if detach { hold } else { None })
            .map_err(|err| remove_our_tree(&tmp, err))?;
        dest
    } else {
        match crate::action_plan::rename_new(&tmp, &dest) {
            Ok(()) => dest,
            Err(err) => return Err(remove_our_tree(&tmp, err.to_string())),
        }
    };
    // The directory entry is already the new tree. A failed parent fsync
    // does not undo that.
    if let Err(err) = sync_dir(parent) {
        eprintln!("parent fsync after unpack failed: {err}");
    }
    Ok(UnpackOutcome::Done(UnpackReport {
        files: extracted,
        dest: landed,
        renamed: exists && choice == PlaceChoice::NewName,
    }))
}

/// A symlink or a read-only file is not replaced. A hard-linked file asks.
/// Nothing is written.
fn refuse_overwrite_target(dest: &Path) -> Result<Option<UnpackOutcome>, String> {
    let meta = fs::symlink_metadata(dest).map_err(|err| err.to_string())?;
    if meta.file_type().is_symlink() || nofollow::is_name_surrogate(dest) {
        return Err(format!("refused a link: {}", dest.display()));
    }
    if meta.is_dir() {
        if directory_is_readonly(&meta) {
            return Err(format!("read-only file: {}", dest.display()));
        }
        return Ok(None);
    }
    match nofollow::classify_replace(dest).map_err(|err| err.to_string())? {
        nofollow::ReplaceKind::ReadOnly => Err(format!("read-only file: {}", dest.display())),
        nofollow::ReplaceKind::HardLink(hold) => Ok(Some(UnpackOutcome::HardLink {
            dest: dest.to_path_buf(),
            hold,
        })),
        nofollow::ReplaceKind::Link => Err(format!("refused a link: {}", dest.display())),
        nofollow::ReplaceKind::Special => {
            Err(format!("refused a special file: {}", dest.display()))
        }
        nofollow::ReplaceKind::Missing | nofollow::ReplaceKind::Ready => Ok(None),
    }
}

fn directory_is_readonly(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o222 == 0
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x0000_0001 != 0
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = meta;
        false
    }
}

#[cfg(test)]
std::thread_local! {
    static BEFORE_TREE: std::cell::Cell<Option<fn()>> = const { std::cell::Cell::new(None) };
    static AFTER_ASIDE: std::cell::Cell<Option<fn()>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub(crate) fn arm_before_tree_replace(hook: fn()) {
    BEFORE_TREE.with(|slot| slot.set(Some(hook)));
}

#[cfg(test)]
pub(crate) fn arm_after_aside(hook: fn()) {
    AFTER_ASIDE.with(|slot| slot.set(Some(hook)));
}

fn note_before_tree_replace() {
    #[cfg(test)]
    if let Some(hook) = BEFORE_TREE.with(|slot| slot.take()) {
        hook();
    }
}

fn note_after_aside() {
    #[cfg(test)]
    if let Some(hook) = AFTER_ASIDE.with(|slot| slot.take()) {
        hook();
    }
}

/// Move `dest` aside, put `tmp` in its place, then delete the aside copy.
///
/// When `hold` is set, the link count, length, and modification time are
/// read again immediately before the first rename. A difference leaves both
/// trees where they are.
fn replace_tree(
    tmp: &Path,
    dest: &Path,
    hold: Option<&nofollow::HardLinkHold>,
) -> Result<(), String> {
    note_before_tree_replace();
    if let Some(hold) = hold {
        let same = nofollow::snapshot_matches(dest, hold).map_err(|err| err.to_string())?;
        if !same {
            return Err(format!("the file changed: {}", dest.display()));
        }
    }
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let aside = parent.join(format!(
        ".aifm-aside-{}-{}",
        std::process::id(),
        dest.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("old")
    ));
    nofollow::rename_replacing(dest, &aside).map_err(|err| err.to_string())?;
    note_after_aside();
    if let Err(err) = nofollow::rename_replacing(tmp, dest) {
        return match nofollow::rename_replacing(&aside, dest) {
            Ok(()) => Err(err.to_string()),
            Err(back) => Err(format!(
                "{err}; the previous tree is at {}: {back}",
                aside.display()
            )),
        };
    }
    delete_verified(&aside, None)
        .map(|_| ())
        .map_err(|err| err.to_string())
}

fn remove_our_tree(path: &Path, err: String) -> String {
    match delete_verified(path, None) {
        Ok(_) => err,
        Err(remove) => format!("{err}; {remove}"),
    }
}

fn make_temp_dir(parent: &Path, prefix: &str) -> Result<PathBuf, String> {
    for n in 0..1000u32 {
        let path = parent.join(format!("{prefix}{}-{n}", std::process::id()));
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err.to_string()),
        }
    }
    Err("no temporary directory".into())
}

fn extract_zip(
    zip_path: &Path,
    dest: &Path,
    max_files: u64,
    max_bytes: u64,
) -> Result<usize, String> {
    let file = open_regular(zip_path, true)?;
    let mut archive = zip::ZipArchive::new(file).map_err(|err| err.to_string())?;
    let count = archive.len() as u64;
    if count > max_files {
        return Err(format!(
            "archive has {count} entries, above the limit of {max_files}"
        ));
    }
    let mut total = 0u64;
    let mut budget_declared = 0u64;
    let mut budget_compressed = 0u64;
    let mut files = 0usize;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|err| format!("archive entry {index}: {err}"))?;
        let Some(rel) = entry.enclosed_name().map(|path| path.to_path_buf()) else {
            return Err(format!("archive entry {} escapes the folder", entry.name()));
        };
        if rel.components().count() > UNPACK_MAX_DEPTH {
            return Err(format!(
                "archive entry {} is nested past {UNPACK_MAX_DEPTH} folders",
                entry.name()
            ));
        }
        if !entry.is_dir() {
            let compressed = entry.compressed_size().max(1);
            let declared = entry.size();
            if declared / compressed > UNPACK_MAX_RATIO {
                return Err(format!(
                    "archive entry {} expands more than {UNPACK_MAX_RATIO}:1",
                    entry.name()
                ));
            }
            budget_declared = budget_declared.saturating_add(declared);
            budget_compressed = budget_compressed.saturating_add(compressed);
            if budget_declared / budget_compressed.max(1) > UNPACK_MAX_RATIO {
                return Err(format!("archive expands more than {UNPACK_MAX_RATIO}:1"));
            }
        }
        let out = place_entry(dest, &rel, entry.is_dir())?;
        if entry.is_dir() {
            continue;
        }
        let mut out_file = nofollow::create_new(&out).map_err(|err| err.to_string())?;
        let compressed = entry.compressed_size().max(1);
        let mut entry_written = 0u64;
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = entry.read(&mut buf).map_err(|err| err.to_string())?;
            if n == 0 {
                break;
            }
            total += n as u64;
            entry_written += n as u64;
            if total > max_bytes {
                return Err(format!("archive expands past {max_bytes} bytes"));
            }
            if entry_written / compressed > UNPACK_MAX_RATIO {
                return Err(format!(
                    "archive entry {} expands more than {UNPACK_MAX_RATIO}:1",
                    entry.name()
                ));
            }
            out_file
                .write_all(&buf[..n])
                .map_err(|err| err.to_string())?;
        }
        out_file.sync_all().map_err(|err| err.to_string())?;
        files += 1;
    }
    Ok(files)
}

fn place_entry(root: &Path, rel: &Path, is_dir: bool) -> Result<PathBuf, String> {
    if rel.is_absolute()
        || rel
            .components()
            .any(|component| matches!(component, Component::ParentDir | Component::Prefix(_)))
    {
        return Err(format!(
            "archive entry {} escapes the folder",
            rel.display()
        ));
    }
    let mut out = root.to_path_buf();
    let parts: Vec<_> = rel.components().collect();
    if parts.is_empty() {
        return Err("archive entry has an empty name".into());
    }
    for (index, component) in parts.iter().enumerate() {
        let Component::Normal(name) = component else {
            return Err(format!(
                "archive entry {} escapes the folder",
                rel.display()
            ));
        };
        let name = name
            .to_str()
            .ok_or_else(|| format!("archive entry {} is not text", rel.display()))?;
        let name = leaf_name(name)?;
        out.push(&name);
        let last = index + 1 == parts.len();
        if !last || is_dir {
            ensure_real_dir(&out)?;
        } else if let Some(parent) = out.parent() {
            ensure_real_dir(parent)?;
        }
    }
    match nofollow::walk(&out) {
        nofollow::Walk::Link => return Err(format!("refused a link: {}", out.display())),
        nofollow::Walk::Io(err) => {
            return Err(format!("could not open {}: {err}", out.display()));
        }
        nofollow::Walk::Clear => {}
    }
    Ok(out)
}

fn ensure_real_dir(path: &Path) -> Result<(), String> {
    if nofollow::is_name_surrogate(path) {
        return Err(format!("refused a link: {}", path.display()));
    }
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            Err(format!("refused a link: {}", path.display()))
        }
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(format!("not a directory: {}", path.display())),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            fs::create_dir(path).map_err(|err| err.to_string())
        }
        Err(err) => Err(err.to_string()),
    }
}

fn sync_dir(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        let file = nofollow::open_read(path).map_err(|err| err.to_string())?;
        file.sync_all().map_err(|err| err.to_string())?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

/// Deletes `path` without following a symlink.
///
/// When `expect` is set, the open handle's id is compared to it and a different
/// file is left in place (`Removed::NotTheSame`). A directory is walked from
/// the directory handle on Unix. A symlink is removed as the link.
#[cfg(test)]
static DELETE_SAW_STAMP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(test)]
pub(crate) fn reset_delete_stamp_seen() {
    DELETE_SAW_STAMP.store(false, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(test)]
pub(crate) fn delete_saw_stamp() -> bool {
    DELETE_SAW_STAMP.load(std::sync::atomic::Ordering::SeqCst)
}

#[cfg(all(windows, test))]
static FAIL_DELETE_OPEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(all(windows, test))]
pub(crate) fn fail_next_delete_open() {
    FAIL_DELETE_OPEN.store(true, std::sync::atomic::Ordering::SeqCst);
}

#[cfg(windows)]
fn delete_open_failed() -> bool {
    #[cfg(test)]
    {
        FAIL_DELETE_OPEN.swap(false, std::sync::atomic::Ordering::SeqCst)
    }
    #[cfg(not(test))]
    {
        false
    }
}

pub fn delete_verified(
    path: &Path,
    expect: Option<&crate::fs_engine::EntryStamp>,
) -> Result<Removed, String> {
    #[cfg(test)]
    if expect.is_some_and(|stamp| stamp.has_identity()) {
        DELETE_SAW_STAMP.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    if nofollow::is_pipe_path(path) {
        return Err(format!("refused a special file: {}", path.display()));
    }
    #[cfg(unix)]
    {
        delete_unix(path, expect)
    }
    #[cfg(windows)]
    {
        delete_windows(path, expect)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (path, expect);
        Err("delete is not implemented on this platform".into())
    }
}

#[cfg(unix)]
fn delete_unix(
    path: &Path,
    expect: Option<&crate::fs_engine::EntryStamp>,
) -> Result<Removed, String> {
    use std::os::unix::io::AsRawFd;
    let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    else {
        return Err(format!("cannot delete {}", path.display()));
    };
    let Some(name) = path.file_name() else {
        return Err(format!("cannot delete {}", path.display()));
    };
    let dir = nofollow::open_read(parent).map_err(|err| err.to_string())?;
    delete_name_at(dir.as_raw_fd(), name, expect)
}

#[cfg(unix)]
fn delete_name_at(
    dir_fd: std::os::unix::io::RawFd,
    name: &std::ffi::OsStr,
    expect: Option<&crate::fs_engine::EntryStamp>,
) -> Result<Removed, String> {
    use std::os::unix::ffi::OsStrExt;
    let c_name =
        std::ffi::CString::new(name.as_bytes()).map_err(|_| "path contains a NUL".to_string())?;
    let info = fstatat_nofollow(dir_fd, &c_name)?;
    let Some(info) = info else {
        return Ok(Removed::Missing);
    };
    if let Some(expect) = expect {
        if !expect.matches_dev_ino(dev_as_u64(info.st_dev), ino_as_u64(info.st_ino)) {
            return Ok(Removed::NotTheSame);
        }
    }
    let kind = info.st_mode & libc::S_IFMT;
    if kind == libc::S_IFDIR {
        let child = open_dir_at(dir_fd, &c_name)?;
        let stated = fstat_fd(child)?;
        if stated.st_dev != info.st_dev || stated.st_ino != info.st_ino {
            return Ok(Removed::NotTheSame);
        }
        let cleared = clear_dir_fd(child);
        // SAFETY: the directory fd is closed by libc. This process does not
        // use it again, including when clearing the children failed.
        unsafe { libc::close(child) };
        cleared?;
        let again = fstatat_nofollow(dir_fd, &c_name)?;
        return match again {
            Some(again) if again.st_dev == stated.st_dev && again.st_ino == stated.st_ino => {
                unlink_at(dir_fd, &c_name, true)?;
                Ok(Removed::Gone)
            }
            None => Ok(Removed::Gone),
            Some(_) => Ok(Removed::NotTheSame),
        };
    }
    unlink_at(dir_fd, &c_name, false)?;
    Ok(Removed::Gone)
}

#[cfg(unix)]
fn clear_dir_fd(dir_fd: std::os::unix::io::RawFd) -> Result<(), String> {
    for name in list_dir_fd(dir_fd)? {
        delete_name_at(dir_fd, &name, None)?;
    }
    Ok(())
}

#[cfg(unix)]
fn list_dir_fd(dir_fd: std::os::unix::io::RawFd) -> Result<Vec<std::ffi::OsString>, String> {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: `dup` copies a live directory fd. `fdopendir` takes ownership of
    // that copy. `readdir` uses the stream `fdopendir` returned.
    let dup = unsafe { libc::dup(dir_fd) };
    if dup < 0 {
        return Err(io::Error::last_os_error().to_string());
    }
    let stream = unsafe { libc::fdopendir(dup) };
    if stream.is_null() {
        let err = io::Error::last_os_error();
        unsafe { libc::close(dup) };
        return Err(err.to_string());
    }
    let mut names = Vec::new();
    loop {
        errno_clear();
        let entry = unsafe { libc::readdir(stream) };
        if entry.is_null() {
            let err = io::Error::last_os_error();
            unsafe { libc::closedir(stream) };
            if err.raw_os_error().unwrap_or(0) != 0 && err.kind() != io::ErrorKind::NotFound {
                // `readdir` reports end of stream with NULL and unchanged errno.
                // A real error sets errno. `last_os_error` after a clear is 0
                // at the end of the stream on Linux when errno stays 0.
                if err.raw_os_error() != Some(0) {
                    return Err(err.to_string());
                }
            }
            break;
        }
        let name = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) };
        let bytes = name.to_bytes();
        if bytes == b"." || bytes == b".." {
            continue;
        }
        names.push(std::ffi::OsStr::from_bytes(bytes).to_os_string());
    }
    Ok(names)
}

#[cfg(unix)]
fn errno_clear() {
    // SAFETY: errno is thread-local. Clearing it distinguishes end-of-stream
    // from a `readdir` failure.
    unsafe { *libc::__errno_location() = 0 };
}

#[cfg(unix)]
fn fstatat_nofollow(
    dir_fd: std::os::unix::io::RawFd,
    name: &std::ffi::CStr,
) -> Result<Option<libc::stat>, String> {
    let mut info = unsafe { std::mem::zeroed() };
    // SAFETY: `name` is one component of `dir_fd`. `AT_SYMLINK_NOFOLLOW` stats
    // the name itself.
    let rc = unsafe { libc::fstatat(dir_fd, name.as_ptr(), &mut info, libc::AT_SYMLINK_NOFOLLOW) };
    if rc == 0 {
        return Ok(Some(info));
    }
    let err = io::Error::last_os_error();
    if err.kind() == io::ErrorKind::NotFound {
        return Ok(None);
    }
    Err(err.to_string())
}

#[cfg(unix)]
fn fstat_fd(fd: std::os::unix::io::RawFd) -> Result<libc::stat, String> {
    let mut info = unsafe { std::mem::zeroed() };
    // SAFETY: `fd` is an open directory this function owns.
    let rc = unsafe { libc::fstat(fd, &mut info) };
    if rc == 0 {
        Ok(info)
    } else {
        Err(io::Error::last_os_error().to_string())
    }
}

#[cfg(unix)]
fn open_dir_at(
    dir_fd: std::os::unix::io::RawFd,
    name: &std::ffi::CStr,
) -> Result<std::os::unix::io::RawFd, String> {
    // SAFETY: `name` is one component. `O_NOFOLLOW` refuses a symlink.
    // `O_DIRECTORY` refuses a file. The fd is owned by the caller.
    let fd = unsafe {
        libc::openat(
            dir_fd,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        Err(io::Error::last_os_error().to_string())
    } else {
        Ok(fd)
    }
}

#[cfg(unix)]
fn unlink_at(
    dir_fd: std::os::unix::io::RawFd,
    name: &std::ffi::CStr,
    directory: bool,
) -> Result<(), String> {
    let flags = if directory { libc::AT_REMOVEDIR } else { 0 };
    // SAFETY: `name` is one component of `dir_fd`. A symlink is unlinked as
    // the link because the flag does not follow.
    let rc = unsafe { libc::unlinkat(dir_fd, name.as_ptr(), flags) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error().to_string())
    }
}

#[cfg(unix)]
fn dev_as_u64(dev: libc::dev_t) -> u64 {
    dev
}

#[cfg(unix)]
fn ino_as_u64(ino: libc::ino_t) -> u64 {
    ino
}

#[cfg(windows)]
fn delete_windows(
    path: &Path,
    expect: Option<&crate::fs_engine::EntryStamp>,
) -> Result<Removed, String> {
    use std::os::windows::fs::{FileTypeExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfo, SetFileInformationByHandle, DELETE, FILE_DISPOSITION_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_LIST_DIRECTORY,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Removed::Missing),
        Err(err) => return Err(format!("failed to remove {}: {err}", path.display())),
    };
    let kind = meta.file_type();
    let link = kind.is_symlink() || kind.is_symlink_file() || kind.is_symlink_dir();
    let directory = meta.is_dir() && !link;
    let access = if directory {
        DELETE | FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES
    } else {
        DELETE | FILE_READ_ATTRIBUTES
    };
    let opened = if delete_open_failed() {
        Err(io::Error::other("injected open failure"))
    } else {
        fs::OpenOptions::new()
            .access_mode(access)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    };
    let file = match opened {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Removed::Missing),
        Err(_) if expect.is_some() => return Ok(Removed::NotTheSame),
        Err(err) => {
            return Err(format!(
                "could not open {} to check it: {err}",
                path.display()
            ));
        }
    };
    {
        if let Some(expect) = expect {
            if !expect.same_open_file(&file) {
                return Ok(Removed::NotTheSame);
            }
        }
        if directory {
            if let Some(expect) = expect {
                if !expect.same_file(path) {
                    return Ok(Removed::NotTheSame);
                }
            }
        }
        let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        // SAFETY: `file` was opened with DELETE and `FILE_FLAG_OPEN_REPARSE_POINT`,
        // so a symlink or junction is the link itself. The struct matches the class.
        let _ok = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                &info as *const FILE_DISPOSITION_INFO as *const _,
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
        // Drop before the path remove. Wine often leaves the name after
        // `FileDispositionInfo`, including when that call itself fails.
        drop(file);
    }
    // List children after the check handle is closed. Wine returns a sharing
    // violation if `read_dir` runs while that handle is still open.
    if directory && !link {
        let mut children = Vec::new();
        for entry in fs::read_dir(path).map_err(|err| err.to_string())? {
            let entry = entry.map_err(|err| err.to_string())?;
            children.push(entry.path());
        }
        for child in children {
            delete_windows(&child, None)?;
        }
    }
    finish_windows_remove(path, directory && !link)
}

/// Remove a name that is already known not to be a junction or symlink
/// directory we would follow. `NotFound` is success.
#[cfg(windows)]
fn finish_windows_remove(path: &Path, directory: bool) -> Result<Removed, String> {
    use std::os::windows::fs::FileTypeExt;
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Removed::Gone),
        Err(err) => return Err(format!("failed to remove {}: {err}", path.display())),
        Ok(meta) => {
            let kind = meta.file_type();
            if kind.is_symlink() || kind.is_symlink_file() || kind.is_symlink_dir() {
                return match fs::remove_file(path) {
                    Ok(()) => Ok(Removed::Gone),
                    Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Removed::Gone),
                    Err(err) => Err(format!("failed to remove {}: {err}", path.display())),
                };
            }
        }
    }
    let removed = if directory {
        fs::remove_dir(path)
    } else {
        fs::remove_file(path)
    };
    match removed {
        Ok(()) => Ok(Removed::Gone),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Removed::Gone),
        Err(err) => Err(format!("failed to remove {}: {err}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn create_named_refuses_an_empty_or_relative_directory() {
        let name = format!("aifm-named-{}", std::process::id());
        for dir in [Path::new(""), Path::new("."), Path::new("right")] {
            let err = create_named(dir, &name, b"new").unwrap_err();
            assert!(err.contains("absolute"), "{dir:?} {err}");
        }
        assert!(!std::env::current_dir().unwrap().join(&name).exists());
    }

    #[test]
    fn a_parent_name_and_an_absolute_name_are_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside.txt");
        fs::write(&outside, b"keep").unwrap();
        for name in [
            "../outside.txt",
            "..",
            "/etc/passwd",
            "C:\\Windows\\x",
            "a/b",
            "CON",
            "",
        ] {
            let err = create_named(tmp.path(), name, b"new").unwrap_err();
            assert!(!err.is_empty(), "{name}");
        }
        assert_eq!(fs::read(&outside).unwrap(), b"keep");
        assert!(!tmp.path().join("outside.txt").exists() || outside.starts_with(tmp.path()));
        let nested = tmp.path().join("sub");
        assert!(!nested.exists());
    }

    #[test]
    fn an_existing_file_is_not_overwritten_by_create() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("notes.txt");
        fs::write(&path, b"old").unwrap();
        let placed = create_named(tmp.path(), "notes.txt", b"new").unwrap();
        assert!(matches!(placed, Placed::Clash { .. }));
        assert_eq!(fs::read(&path).unwrap(), b"old");
        let placed =
            create_named_choice(tmp.path(), "notes.txt", b"new", PlaceChoice::NewName).unwrap();
        let Placed::Written(written) = placed else {
            panic!("expected a new name");
        };
        assert!(written.renamed);
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(fs::read(&written.path).unwrap(), b"new");
        assert_ne!(written.path, path);
        let archive = tmp.path().join("file.tar.gz");
        fs::write(&archive, b"tar").unwrap();
        let next = unused_copy_name(&archive).unwrap();
        assert_eq!(
            next.file_name().unwrap(),
            "file_1.tar.gz",
            "a compound suffix was split"
        );
        let long = "a".repeat(250);
        let long_path = tmp.path().join(format!("{long}.txt"));
        fs::write(&long_path, b"x").unwrap();
        let fitted = unused_copy_name(&long_path).unwrap();
        let name = fitted.file_name().unwrap();
        let bytes = {
            #[cfg(unix)]
            {
                use std::os::unix::ffi::OsStrExt;
                name.as_bytes().len()
            }
            #[cfg(not(unix))]
            {
                name.to_string_lossy().len()
            }
        };
        assert!(bytes <= 255, "the leaf name is {bytes} bytes");
        assert!(name.to_string_lossy().ends_with(".txt"));
    }

    #[test]
    fn replace_keeps_the_other_hard_link_and_a_failed_path_keeps_the_original() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("notes.txt");
        fs::write(&path, b"original-bytes").unwrap();
        replace_or_create(&path, b"replaced").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"replaced");
        #[cfg(unix)]
        {
            let other = tmp.path().join("other.txt");
            std::fs::hard_link(&path, &other).unwrap();
            let err = replace_or_create(&path, b"only-this-name").unwrap_err();
            assert!(err.contains("hard link"), "{err}");
            assert_eq!(fs::read(&path).unwrap(), b"replaced");
            assert_eq!(fs::read(&other).unwrap(), b"replaced");
            let hold = match nofollow::overwrite(&path, b"only-this-name") {
                Err(OpenError::HardLink { hold, .. }) => hold,
                other => panic!("expected a hard-link question, got {other:?}"),
            };
            detach_name(&path, b"only-this-name", &hold).unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"only-this-name");
            assert_eq!(
                fs::read(&other).unwrap(),
                b"replaced",
                "the other hard link was truncated"
            );
        }
    }

    #[test]
    fn replace_does_not_follow_a_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real.txt");
        fs::write(&real, b"secret").unwrap();
        #[cfg(unix)]
        {
            let link = tmp.path().join("link.txt");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            let err = replace_or_create(&link, b"pwned").unwrap_err();
            assert!(err.contains("link"), "{err}");
            assert_eq!(fs::read(&real).unwrap(), b"secret");
            assert!(fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink());
        }
    }

    #[test]
    fn a_fifo_read_returns_without_blocking() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("pipe");
            use std::os::unix::ffi::OsStrExt;
            let c = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
            // SAFETY: `c` is a NUL-terminated path in the temp directory.
            let rc = unsafe { libc::mkfifo(c.as_ptr(), 0o644) };
            assert_eq!(rc, 0, "{}", io::Error::last_os_error());
            let started = std::time::Instant::now();
            let err = read_capped(&path, 64, false).unwrap_err();
            assert!(
                started.elapsed() < std::time::Duration::from_secs(2),
                "reading a fifo blocked"
            );
            assert!(
                err.to_string().contains("special")
                    || err.to_string().contains("fifo")
                    || err.to_string().contains("Special"),
                "{err}"
            );
        }
    }

    #[test]
    fn read_capped_stops_at_the_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("big.bin");
        fs::write(&path, vec![7u8; 1000]).unwrap();
        let got = read_capped(&path, 100, false).unwrap();
        assert_eq!(got.bytes.len(), 100);
        assert!(got.truncated);
        assert_eq!(got.len, 1000);
        assert!(got.bytes.iter().all(|byte| *byte == 7));
    }

    #[test]
    fn unpack_does_not_write_through_an_existing_name_or_outside_the_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let zip_path = tmp.path().join("a.zip");
        let mut writer = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        writer.start_file("keep.txt", opts).unwrap();
        writer.write_all(b"from-zip").unwrap();
        writer.start_file("../outside.txt", opts).unwrap();
        writer.write_all(b"escaped").unwrap();
        writer.finish().unwrap();

        let dest = tmp.path().join("out");
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join("keep.txt"), b"already").unwrap();
        let outside = tmp.path().join("outside.txt");
        fs::write(&outside, b"safe").unwrap();
        let placed = unpack_zip(&zip_path, &dest).unwrap();
        assert!(matches!(placed, UnpackOutcome::Clash { .. }));
        assert_eq!(fs::read(dest.join("keep.txt")).unwrap(), b"already");
        assert_eq!(fs::read(&outside).unwrap(), b"safe");
        let fresh = tmp.path().join("fresh");
        let err = unpack_zip(&zip_path, &fresh).unwrap_err();
        assert!(err.contains("escapes"), "{err}");
        assert!(
            fs::read_dir(tmp.path())
                .unwrap()
                .flatten()
                .all(|entry| !entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".aifm-unpack-")),
            "a failed unpack left its temporary directory: {}",
            fs::read_dir(tmp.path())
                .unwrap()
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    #[test]
    fn unpack_lands_in_a_new_name_when_the_folder_exists() {
        let tmp = tempfile::tempdir().unwrap();
        let zip_path = tmp.path().join("ok.zip");
        let mut writer = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        writer.add_directory("sub/", opts).unwrap();
        writer.start_file("sub/a.txt", opts).unwrap();
        writer.write_all(b"alpha").unwrap();
        writer.finish().unwrap();
        let dest = tmp.path().join("ok");
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join("mine.txt"), b"mine").unwrap();
        let placed = unpack_zip(&zip_path, &dest).unwrap();
        assert!(matches!(placed, UnpackOutcome::Clash { .. }));
        assert_eq!(fs::read(dest.join("mine.txt")).unwrap(), b"mine");
        let placed = unpack_choosing(&zip_path, &dest, PlaceChoice::NewName).unwrap();
        let UnpackOutcome::Done(report) = placed else {
            panic!("expected the new folder");
        };
        assert!(report.renamed);
        assert_ne!(report.dest, dest);
        assert_eq!(fs::read(report.dest.join("sub/a.txt")).unwrap(), b"alpha");
        assert_eq!(fs::read(dest.join("mine.txt")).unwrap(), b"mine");
        assert_eq!(report.files, 1);
    }

    #[test]
    fn unpack_refuses_an_archive_past_the_byte_limit_and_leaves_no_temporary_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let zip_path = tmp.path().join("big.zip");
        let mut writer = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        writer.start_file("a.txt", opts).unwrap();
        writer.write_all(b"abcdef").unwrap();
        writer.finish().unwrap();
        let dest = tmp.path().join("out");
        let err = unpack_choosing_capped(&zip_path, &dest, 10, 3, PlaceChoice::Ask, false, None)
            .unwrap_err();
        assert!(err.contains("past"), "{err}");
        assert!(!dest.exists());
        assert!(
            fs::read_dir(tmp.path()).unwrap().flatten().all(|entry| {
                !entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".aifm-unpack-")
            }),
            "a limited unpack left its temporary directory: {} ({err})",
            fs::read_dir(tmp.path())
                .unwrap()
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    #[test]
    fn delete_leaves_a_directory_that_was_replaced_and_removes_a_symlink_as_itself() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("folder");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("a.txt"), b"a").unwrap();
        let stamp = crate::fs_engine::EntryStamp::capture(&dir).unwrap();
        let replacement = tmp.path().join("other");
        fs::create_dir(&replacement).unwrap();
        fs::write(replacement.join("b.txt"), b"b").unwrap();
        fs::rename(&dir, tmp.path().join("old-folder")).unwrap();
        fs::rename(&replacement, &dir).unwrap();
        let outcome = delete_verified(&dir, Some(&stamp)).unwrap();
        assert_eq!(outcome, Removed::NotTheSame);
        assert_eq!(fs::read(dir.join("b.txt")).unwrap(), b"b");

        #[cfg(unix)]
        {
            let target = tmp.path().join("target.txt");
            fs::write(&target, b"target").unwrap();
            let link = tmp.path().join("link.txt");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            assert_eq!(delete_verified(&link, None).unwrap(), Removed::Gone);
            assert!(!link.exists() && fs::symlink_metadata(&link).is_err());
            assert_eq!(fs::read(&target).unwrap(), b"target");
        }
    }

    #[test]
    fn a_link_skip_is_recorded_and_is_not_a_success_marker() {
        let before = skip_lines().len();
        record_skip(SkipClass::Link, "unit-test cannot create a symlink");
        let lines = skip_lines();
        assert!(lines.len() > before);
        let recorded = &lines[before..];
        assert!(
            recorded
                .iter()
                .any(|line| line.starts_with("AIFM_SKIP\tlink\t")
                    && line.contains("unit-test cannot create a symlink")),
            "{recorded:?}"
        );
        let log = fs::read_to_string(skip_log_path()).unwrap_or_default();
        assert!(
            log.contains("unit-test cannot create a symlink"),
            "skip log missing the line: {log}"
        );
    }

    #[test]
    fn a_link_skip_fails_only_when_the_policy_requires_it() {
        apply_skip(
            SkipClass::Link,
            "recorded without failing",
            SkipPolicy::Record,
        );
        let panicked = std::panic::catch_unwind(|| {
            apply_skip(SkipClass::Link, "required link skip", SkipPolicy::Require);
        });
        assert!(
            panicked.is_err(),
            "a required link skip was counted as a pass"
        );
    }

    #[test]
    fn a_stored_directory_keeps_a_symlink_component() {
        #[cfg(unix)]
        {
            let tmp = tempfile::tempdir().unwrap();
            let real = tmp.path().join("real");
            fs::create_dir(&real).unwrap();
            let link = tmp.path().join("link");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            let stored = stored_directory(&link);
            assert_eq!(stored, link);
            assert!(nofollow::contains_link(&stored.join("file.txt")));
            let canonical = fs::canonicalize(&link).unwrap();
            assert_ne!(stored, canonical);
        }
    }

    std::thread_local! {
        static ASIDE_DEST: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
        static TREE_OTHER: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    }

    fn recreate_dest_as_a_directory() {
        ASIDE_DEST.with(|slot| {
            let dest = slot.borrow().clone().expect("dest");
            fs::create_dir(&dest).unwrap();
            fs::write(dest.join("blocker.txt"), b"x").unwrap();
        });
    }

    fn unlink_the_other_tree_name() {
        TREE_OTHER.with(|slot| {
            if let Some(path) = slot.borrow_mut().take() {
                fs::remove_file(path).unwrap();
            }
        });
    }

    fn tiny_zip(path: &Path, name: &str, bytes: &[u8]) {
        let mut writer = zip::ZipWriter::new(fs::File::create(path).unwrap());
        let opts = zip::write::SimpleFileOptions::default();
        writer.start_file(name, opts).unwrap();
        writer.write_all(bytes).unwrap();
        writer.finish().unwrap();
    }

    #[test]
    fn a_read_only_directory_is_refused_before_it_is_moved_aside() {
        let tmp = tempfile::tempdir().unwrap();
        let zip_path = tmp.path().join("a.zip");
        tiny_zip(&zip_path, "keep.txt", b"from-zip");
        let dest = tmp.path().join("out");
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join("keep.txt"), b"old").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dest, fs::Permissions::from_mode(0o555)).unwrap();
        }
        #[cfg(windows)]
        {
            let mut perms = fs::metadata(&dest).unwrap().permissions();
            perms.set_readonly(true);
            fs::set_permissions(&dest, perms).unwrap();
            if !directory_is_readonly(&fs::metadata(&dest).unwrap()) {
                skip_environment("the directory read-only attribute did not stick");
                return;
            }
        }
        let err = unpack_choosing(&zip_path, &dest, PlaceChoice::Overwrite).unwrap_err();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dest, fs::Permissions::from_mode(0o755)).unwrap();
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::Storage::FileSystem::{
                SetFileAttributesW, FILE_ATTRIBUTE_DIRECTORY,
            };
            let wide: Vec<u16> = dest.as_os_str().encode_wide().chain(Some(0)).collect();
            assert_ne!(
                unsafe { SetFileAttributesW(wide.as_ptr(), FILE_ATTRIBUTE_DIRECTORY) },
                0
            );
        }
        assert!(err.contains("read-only"), "{err}");
        assert_eq!(fs::read(dest.join("keep.txt")).unwrap(), b"old");
        assert!(
            fs::read_dir(tmp.path()).unwrap().flatten().all(|entry| {
                !entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".aifm-aside-")
            }),
            "a refused directory was moved aside"
        );
    }

    #[test]
    fn a_failed_rollback_names_the_aside_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let zip_path = tmp.path().join("a.zip");
        tiny_zip(&zip_path, "keep.txt", b"from-zip");
        let dest = tmp.path().join("out");
        fs::create_dir(&dest).unwrap();
        fs::write(dest.join("keep.txt"), b"old").unwrap();
        ASIDE_DEST.with(|slot| *slot.borrow_mut() = Some(dest.clone()));
        arm_after_aside(recreate_dest_as_a_directory);
        let err = unpack_choosing(&zip_path, &dest, PlaceChoice::Overwrite).unwrap_err();
        assert!(
            err.contains(".aifm-aside-"),
            "the aside path was not in the error: {err}"
        );
        let aside = tmp
            .path()
            .read_dir()
            .unwrap()
            .flatten()
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".aifm-aside-")
            })
            .expect("aside directory");
        assert_eq!(fs::read(aside.path().join("keep.txt")).unwrap(), b"old");
    }

    #[test]
    fn unlinking_the_other_name_before_the_tree_replace_writes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let zip_path = tmp.path().join("a.zip");
        tiny_zip(&zip_path, "keep.txt", b"from-zip");
        let dest = tmp.path().join("notes.txt");
        fs::write(&dest, b"original").unwrap();
        let other = tmp.path().join("other.txt");
        if fs::hard_link(&dest, &other).is_err() {
            skip_link("hard link");
            return;
        }
        let hold = match unpack_choosing(&zip_path, &dest, PlaceChoice::Overwrite).unwrap() {
            UnpackOutcome::HardLink { hold, .. } => hold,
            other => panic!("expected a hard-link question, got {other:?}"),
        };
        TREE_OTHER.with(|slot| *slot.borrow_mut() = Some(other.clone()));
        arm_before_tree_replace(unlink_the_other_tree_name);
        let err = unpack_detach(&zip_path, &dest, &hold).unwrap_err();
        assert!(err.contains("changed"), "{err}");
        assert_eq!(fs::read(&dest).unwrap(), b"original");
        assert!(fs::symlink_metadata(&other).is_err());
    }

    #[test]
    fn a_zip_symlink_entry_is_extracted_as_a_regular_file() {
        let tmp = tempfile::tempdir().unwrap();
        let zip_path = tmp.path().join("a.zip");
        let mut writer = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
        let opts = zip::write::SimpleFileOptions::default().unix_permissions(0o120777);
        writer.start_file("link", opts).unwrap();
        writer.write_all(b"target").unwrap();
        writer.finish().unwrap();
        let dest = tmp.path().join("out");
        unpack_zip(&zip_path, &dest).unwrap();
        let extracted = dest.join("link");
        assert!(fs::metadata(&extracted).unwrap().is_file());
        assert!(!fs::symlink_metadata(&extracted)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read(&extracted).unwrap(), b"target");
    }

    #[test]
    fn a_small_highly_compressible_entry_is_still_over_the_ratio() {
        let tmp = tempfile::tempdir().unwrap();
        let zip_path = tmp.path().join("a.zip");
        let mut writer = zip::ZipWriter::new(fs::File::create(&zip_path).unwrap());
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        writer.start_file("zeros.bin", opts).unwrap();
        writer.write_all(&vec![0u8; 64 * 1024]).unwrap();
        writer.finish().unwrap();
        let dest = tmp.path().join("out");
        let err = unpack_zip(&zip_path, &dest).unwrap_err();
        assert!(
            err.contains("expands more than"),
            "a small entry bypassed the ratio: {err}"
        );
        assert!(fs::symlink_metadata(&dest).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_checksum_does_not_wait_for_a_writer() {
        use std::os::unix::fs::FileTypeExt;
        let tmp = tempfile::tempdir().unwrap();
        let fifo = tmp.path().join("pipe");
        let c = std::ffi::CString::new(fifo.to_str().unwrap()).unwrap();
        let rc = unsafe { libc::mkfifo(c.as_ptr(), 0o644) };
        assert_eq!(rc, 0);
        assert!(fs::metadata(&fifo).unwrap().file_type().is_fifo());
        let (tx, rx) = std::sync::mpsc::channel();
        let path = fifo.clone();
        std::thread::spawn(move || {
            let result = crate::fs_engine::compute_checksums(&path);
            let _ = tx.send(result);
        });
        let result = rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("checksum blocked on the fifo");
        assert!(result.is_err(), "a fifo was hashed: {result:?}");
    }

    #[cfg(windows)]
    #[test]
    fn a_failed_delete_open_does_not_remove_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("keep.txt");
        fs::write(&path, b"stay").unwrap();
        let stamp = crate::fs_engine::EntryStamp::capture(&path).unwrap();
        fail_next_delete_open();
        let removed = delete_verified(&path, Some(&stamp)).unwrap();
        assert!(matches!(removed, Removed::NotTheSame));
        assert_eq!(fs::read(&path).unwrap(), b"stay");
    }
}
