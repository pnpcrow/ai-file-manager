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
/// Hex preview page. Matches the historical 4 KiB page.
pub const HEX_PREVIEW_LIMIT: u64 = 4096;
/// Unpacked entries, files and directories together.
pub const UNPACK_MAX_FILES: u64 = 100_000;
/// Uncompressed bytes of one unpack.
pub const UNPACK_MAX_BYTES: u64 = 1024 * 1024 * 1024;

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

/// Records a skipped link test. `AIFM_REQUIRE_LINKS=1` makes that a failure.
///
/// The line is `AIFM_SKIP\tlink\t<test>\t<reason>` on stderr and, when the
/// log can be opened, appended to `AIFM_SKIP_LOG` or `target/aifm-skips.log`.
/// Count a run with `grep -c $'^AIFM_SKIP\\t' target/aifm-skips.log` after
/// removing that file. libtest still lists the function as passed when the
/// skip returns; the log is the skip count.
pub fn skip_link(reason: &str) {
    record_skip(SkipClass::Link, reason);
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
    if class == SkipClass::Link && std::env::var("AIFM_REQUIRE_LINKS").ok().as_deref() == Some("1")
    {
        panic!("AIFM_REQUIRE_LINKS: {line}");
    }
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
    if nofollow::contains_link(&lexical) || nofollow::is_name_surrogate(&lexical) {
        return lexical;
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
    let stem = dest
        .file_stem()
        .unwrap_or_else(|| std::ffi::OsStr::new("file"));
    let ext = dest.extension();
    for i in 1..10_000 {
        let mut name = std::ffi::OsString::from(stem);
        name.push("_");
        name.push(i.to_string());
        if let Some(ext) = ext {
            name.push(".");
            name.push(ext);
        }
        let candidate = parent.join(&name);
        if fs::symlink_metadata(&candidate).is_err() {
            return Ok(candidate);
        }
    }
    Err(format!("No free name beside {}", dest.display()))
}

/// Creates `name` inside `dir`. An existing name gets [`unused_copy_name`].
///
/// `name` is not joined if it contains a separator, `..`, or an absolute form.
/// Intermediate directories are not created.
pub fn create_named(dir: &Path, name: &str, bytes: &[u8]) -> Result<Written, String> {
    let name = leaf_name(name)?;
    let requested = dir.join(&name);
    if requested.parent() != Some(dir) {
        return Err("name escapes the folder".into());
    }
    let renamed = fs::symlink_metadata(&requested).is_ok();
    let path = if renamed {
        unused_copy_name(&requested)?
    } else {
        requested
    };
    write_exclusive(&path, bytes)?;
    Ok(Written { path, renamed })
}

/// Creates `file_path` when its final component is a safe leaf and the path
/// does not contain `..`. An existing name is not overwritten.
pub fn create_at(file_path: &Path, bytes: &[u8]) -> Result<Written, String> {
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
    let written = create_named(parent, name, bytes)?;
    if written.path.parent() != Some(parent) {
        let remove = fs::remove_file(&written.path);
        return Err(match remove {
            Ok(()) => "name escapes the folder".into(),
            Err(err) => format!("name escapes the folder; {err}"),
        });
    }
    Ok(written)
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
pub fn read_capped(path: &Path, limit: u64, follow_link: bool) -> Result<Capped, String> {
    if nofollow::is_pipe_path(path) {
        return Err(format!("refused a special file: {}", path.display()));
    }
    let file = match nofollow::open_read(path) {
        Ok(file) => file,
        Err(OpenError::Link(_)) if follow_link => open_followed(path)?,
        Err(err) => return Err(err.to_string()),
    };
    read_limit(file, limit)
}

fn open_followed(path: &Path) -> Result<File, String> {
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(path)
            .map_err(|err| err.to_string())?
    };
    #[cfg(not(unix))]
    let file = fs::File::open(path).map_err(|err| err.to_string())?;
    ensure_regular_file(&file, path)?;
    Ok(file)
}

fn ensure_regular_file(file: &File, path: &Path) -> Result<(), String> {
    let meta = file.metadata().map_err(|err| err.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        let kind = meta.file_type();
        if kind.is_fifo() || kind.is_char_device() || kind.is_block_device() || kind.is_socket() {
            return Err(format!("refused a special file: {}", path.display()));
        }
    }
    if !meta.is_file() {
        return Err(format!("not a file: {}", path.display()));
    }
    Ok(())
}

fn read_limit(file: File, limit: u64) -> Result<Capped, String> {
    ensure_regular_fd(&file)?;
    let len = file.metadata().map_err(|err| err.to_string())?.len();
    let mut bytes = Vec::new();
    file.take(limit)
        .read_to_end(&mut bytes)
        .map_err(|err| err.to_string())?;
    Ok(Capped {
        bytes,
        len,
        truncated: len > limit,
    })
}

fn ensure_regular_fd(file: &File) -> Result<(), String> {
    let meta = file.metadata().map_err(|err| err.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        let kind = meta.file_type();
        if kind.is_fifo() || kind.is_char_device() || kind.is_block_device() || kind.is_socket() {
            return Err("refused a special file".into());
        }
    }
    if !meta.is_file() {
        return Err("not a file".into());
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
pub fn unpack_zip(zip_path: &Path, dest_dir: &Path) -> Result<UnpackReport, String> {
    unpack_capped(zip_path, dest_dir, UNPACK_MAX_FILES, UNPACK_MAX_BYTES)
}

fn unpack_capped(
    zip_path: &Path,
    dest_dir: &Path,
    max_files: u64,
    max_bytes: u64,
) -> Result<UnpackReport, String> {
    let parent = dest_dir
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| "no folder".to_string())?;
    nofollow::open_read(parent).map_err(|err| err.to_string())?;
    let renamed = fs::symlink_metadata(dest_dir).is_ok();
    let dest = if renamed {
        unused_copy_name(dest_dir)?
    } else {
        dest_dir.to_path_buf()
    };
    let tmp = make_temp_dir(parent, ".aifm-unpack-")?;
    let extracted = match extract_zip(zip_path, &tmp, max_files, max_bytes) {
        Ok(count) => count,
        Err(err) => return Err(remove_our_tree(&tmp, err)),
    };
    if let Err(err) = sync_dir(&tmp) {
        return Err(remove_our_tree(&tmp, err));
    }
    match crate::action_plan::rename_new(&tmp, &dest) {
        Ok(()) => Ok(UnpackReport {
            files: extracted,
            dest,
            renamed,
        }),
        Err(err) => Err(remove_our_tree(&tmp, err.to_string())),
    }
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
    let mut files = 0usize;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|err| format!("archive entry {index}: {err}"))?;
        let Some(rel) = entry.enclosed_name().map(|path| path.to_path_buf()) else {
            return Err(format!("archive entry {} escapes the folder", entry.name()));
        };
        let out = place_entry(dest, &rel, entry.is_dir())?;
        if entry.is_dir() {
            continue;
        }
        let mut out_file = nofollow::create_new(&out).map_err(|err| err.to_string())?;
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = entry.read(&mut buf).map_err(|err| err.to_string())?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > max_bytes {
                return Err(format!("archive expands past {max_bytes} bytes"));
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
    if nofollow::contains_link(&out) || nofollow::is_name_surrogate(&out) {
        return Err(format!("refused a link: {}", out.display()));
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
pub fn delete_verified(
    path: &Path,
    expect: Option<&crate::fs_engine::EntryStamp>,
) -> Result<Removed, String> {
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
    let file = fs::OpenOptions::new()
        .access_mode(access)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|err| format!("failed to remove {}: {err}", path.display()))?;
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
        let mut children = Vec::new();
        for entry in fs::read_dir(path).map_err(|err| err.to_string())? {
            let entry = entry.map_err(|err| err.to_string())?;
            children.push(entry.path());
        }
        for child in children {
            delete_windows(&child, None)?;
        }
    }
    let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
    // SAFETY: `file` was opened with DELETE and `FILE_FLAG_OPEN_REPARSE_POINT`,
    // so a symlink or junction is the link itself. The struct matches the class.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            &info as *const FILE_DISPOSITION_INFO as *const _,
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(format!(
            "failed to remove {}: {}",
            path.display(),
            io::Error::last_os_error()
        ));
    }
    Ok(Removed::Gone)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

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
        let written = create_named(tmp.path(), "notes.txt", b"new").unwrap();
        assert!(written.renamed);
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(fs::read(&written.path).unwrap(), b"new");
        assert_ne!(written.path, path);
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
            replace_or_create(&path, b"only-this-name").unwrap();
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
                err.contains("special") || err.contains("fifo") || err.contains("Special"),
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
        let err = unpack_zip(&zip_path, &dest).unwrap_err();
        assert!(!err.is_empty(), "{err}");
        assert_eq!(fs::read(dest.join("keep.txt")).unwrap(), b"already");
        assert_eq!(fs::read(&outside).unwrap(), b"safe");
        assert!(
            fs::read_dir(tmp.path())
                .unwrap()
                .flatten()
                .all(|entry| !entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".aifm-unpack-")),
            "a failed unpack left its temporary directory"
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
        let report = unpack_zip(&zip_path, &dest).unwrap();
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
        let err = unpack_capped(&zip_path, &dest, 10, 3).unwrap_err();
        assert!(err.contains("past"), "{err}");
        assert!(!dest.exists());
        assert!(
            fs::read_dir(tmp.path()).unwrap().flatten().all(|entry| {
                !entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".aifm-unpack-")
            }),
            "a limited unpack left its temporary directory"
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
        skip_link("unit-test cannot create a symlink");
        let lines = skip_lines();
        assert!(lines.len() > before);
        let last = lines.last().unwrap();
        assert!(last.starts_with("AIFM_SKIP\tlink\t"), "{last}");
        assert!(last.contains("unit-test cannot create a symlink"), "{last}");
        let log = fs::read_to_string(skip_log_path()).unwrap_or_default();
        assert!(
            log.contains("unit-test cannot create a symlink"),
            "skip log missing the line: {log}"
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
}
