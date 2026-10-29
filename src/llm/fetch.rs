//! Resumable, verified download of one pinned file into `blobs/sha256/<hash>`.
//!
//! A download writes `downloads/<hash>.part` and remembers what it is for in
//! `<hash>.part.json`. Each attempt starts again at the pinned URL, because the CDN
//! address a redirect points to is signed and expires. Hugging Face reports the
//! revision, size and `x-linked-etag` of the file in the redirect headers; any of them
//! that differs from the manifest stops the download before a byte is written. An
//! unfinished `.part` is continued with `Range`; a server that answers `200` instead
//! of `206` gets the file written from the start again. The file is moved into
//! `blobs/` only when its size and SHA-256 match.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::manifest::Artifact;
use super::store::{is_sha256_hex, Layout};

const BUF_SIZE: usize = 256 * 1024;
const MAX_REDIRECTS: usize = 10;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Also bounds how late a pause or cancel is noticed on a stalled connection: the stop
/// flag is checked between reads.
const READ_TIMEOUT: Duration = Duration::from_secs(15);

/// Shared between a download thread and the UI.
#[derive(Debug, Default)]
pub struct Control {
    /// [`RUN`], [`PAUSE`] or [`CANCEL`].
    pub stop: AtomicU8,
    /// Bytes of the current file on disk so far.
    pub downloaded: AtomicU64,
    /// Size of the current file.
    pub total: AtomicU64,
}

pub const RUN: u8 = 0;
pub const PAUSE: u8 = 1;
pub const CANCEL: u8 = 2;

impl Control {
    pub fn stop_requested(&self) -> bool {
        self.stop.load(Ordering::Relaxed) != RUN
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchError {
    /// Pause or cancel was asked for. The `.part` is kept.
    Stopped,
    /// Gave up for now (repeated network errors, a full disk). The `.part` is kept and
    /// the user can resume.
    Paused(String),
    /// Will not succeed by retrying (wrong hash, changed source, refused address).
    Failed(String),
}

impl FetchError {
    pub fn message(&self) -> String {
        match self {
            FetchError::Stopped => "Stopped".to_string(),
            FetchError::Paused(m) | FetchError::Failed(m) => m.clone(),
        }
    }
}

/// What a `.part` file is for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartMeta {
    /// [`super::manifest::Feature::id`] of the install that started it.
    pub feature: String,
    pub name: String,
    pub size: u64,
    pub sha256: String,
    #[serde(default)]
    pub revision: Option<String>,
    /// `ETag` of the last answer that sent bytes, for `If-Range`.
    #[serde(default)]
    pub etag: Option<String>,
}

impl PartMeta {
    fn matches(&self, art: &Artifact) -> bool {
        self.size == art.size
            && self.sha256 == art.sha256
            && self.revision == art.hf.as_ref().map(|h| h.revision.clone())
    }
}

/// One attempt's outcome, before retries are counted.
enum Attempt {
    Done(PathBuf),
    /// Worth another try. `progressed` resets the failure count.
    Retry {
        why: String,
        progressed: bool,
    },
    Fatal(FetchError),
}

pub struct Fetcher {
    agent: ureq::Agent,
    https_only: bool,
    /// First wait after a network error; doubles up to `retry_max`.
    pub retry_first: Duration,
    pub retry_max: Duration,
    /// Consecutive failed attempts before the download pauses.
    pub max_failures: u32,
}

impl Default for Fetcher {
    fn default() -> Self {
        Self::new()
    }
}

impl Fetcher {
    /// The production fetcher: `https://` only, also for every redirect.
    pub fn new() -> Self {
        Self::build(true)
    }

    /// Allows `http://` so tests can use a local server.
    #[cfg(any(test, feature = "test-support"))]
    #[doc(hidden)]
    pub fn allowing_plain_http_for_tests() -> Self {
        let mut f = Self::build(false);
        f.retry_first = Duration::from_millis(1);
        f.retry_max = Duration::from_millis(4);
        f
    }

    fn build(https_only: bool) -> Self {
        Fetcher {
            agent: ureq::AgentBuilder::new()
                .timeout_connect(CONNECT_TIMEOUT)
                .timeout_read(READ_TIMEOUT)
                .redirects(0)
                .https_only(https_only)
                .build(),
            https_only,
            retry_first: Duration::from_secs(2),
            retry_max: Duration::from_secs(60),
            max_failures: 5,
        }
    }

    /// Downloads `art` into `blobs/sha256/<hash>` and returns that path. An existing
    /// blob of the right size is taken as is (blobs are only ever created verified).
    pub fn fetch(
        &self,
        layout: &Layout,
        art: &Artifact,
        feature_id: &str,
        ctl: &Control,
    ) -> Result<PathBuf, FetchError> {
        if !is_sha256_hex(&art.sha256) {
            return Err(FetchError::Failed(format!(
                "{}: the pinned SHA-256 is not 64 lower-case hex digits",
                art.name
            )));
        }
        ctl.total.store(art.size, Ordering::Relaxed);
        let blob = layout.blob(&art.sha256);
        if fs::symlink_metadata(&blob).is_ok_and(|m| m.is_file() && m.len() == art.size) {
            ctl.downloaded.store(art.size, Ordering::Relaxed);
            return Ok(blob);
        }
        for dir in [layout.downloads_dir(), layout.blobs_dir()] {
            fs::create_dir_all(&dir).map_err(|e| {
                FetchError::Failed(format!("Cannot create {}: {}", dir.display(), e))
            })?;
        }
        let mut failures = 0u32;
        let mut wait = self.retry_first;
        loop {
            if ctl.stop_requested() {
                return Err(FetchError::Stopped);
            }
            match self.attempt(layout, art, feature_id, ctl) {
                Attempt::Done(p) => return Ok(p),
                Attempt::Fatal(e) => return Err(e),
                Attempt::Retry { why, progressed } => {
                    if progressed {
                        failures = 0;
                        wait = self.retry_first;
                    }
                    failures += 1;
                    if failures >= self.max_failures {
                        return Err(FetchError::Paused(format!(
                            "{}: paused after {} failed attempts: {}",
                            art.name, failures, why
                        )));
                    }
                    if !sleep_unless_stopped(wait, ctl) {
                        return Err(FetchError::Stopped);
                    }
                    wait = (wait * 2).min(self.retry_max);
                }
            }
        }
    }

    fn attempt(&self, layout: &Layout, art: &Artifact, feature_id: &str, ctl: &Control) -> Attempt {
        let part = layout.part(&art.sha256);
        let meta_path = layout.part_meta(&art.sha256);
        let mut meta = read_meta(&meta_path).filter(|m| m.matches(art));
        if meta.is_none() {
            // Unknown or for another version of the file: start over.
            remove_part(layout, &art.sha256);
        }
        let mut have = match fs::symlink_metadata(&part) {
            Ok(m) if m.is_file() && is_single_link(&part) => m.len(),
            Ok(_) => {
                remove_part(layout, &art.sha256);
                0
            }
            Err(_) => 0,
        };
        if have > art.size {
            remove_part(layout, &art.sha256);
            meta = None;
            have = 0;
        }
        ctl.downloaded.store(have, Ordering::Relaxed);
        if have == art.size {
            return finish(layout, art, None);
        }

        let resp = match self.open(art, have, meta.as_ref().and_then(|m| m.etag.as_deref())) {
            Ok(r) => r,
            Err(a) => return a,
        };
        let status = resp.status();
        let start = match status {
            206 => match parse_content_range(resp.header("Content-Range")) {
                Some((s, total)) if s == have && total == art.size => have,
                _ => {
                    remove_part(layout, &art.sha256);
                    return Attempt::Retry {
                        why: "the server resumed at the wrong place".to_string(),
                        progressed: false,
                    };
                }
            },
            200 => {
                if let Some(len) = resp
                    .header("Content-Length")
                    .and_then(|v| v.trim().parse::<u64>().ok())
                {
                    if len != art.size {
                        remove_part(layout, &art.sha256);
                        return Attempt::Fatal(FetchError::Failed(format!(
                            "{}: the server reports {} bytes, expected {}",
                            art.name, len, art.size
                        )));
                    }
                }
                0
            }
            416 => {
                // The server will not resume from here: start the file over.
                remove_part(layout, &art.sha256);
                return Attempt::Retry {
                    why: "the server refused the resume range".to_string(),
                    progressed: false,
                };
            }
            other => {
                return Attempt::Fatal(FetchError::Failed(format!(
                    "{}: unexpected HTTP status {}",
                    art.name, other
                )))
            }
        };

        let new_meta = PartMeta {
            feature: feature_id.to_string(),
            name: art.name.clone(),
            size: art.size,
            sha256: art.sha256.clone(),
            revision: art.hf.as_ref().map(|h| h.revision.clone()),
            etag: resp
                .header("ETag")
                .filter(|e| !e.starts_with("W/"))
                .map(str::to_string),
        };
        if let Err(e) = write_meta(&meta_path, &new_meta) {
            return Attempt::Fatal(FetchError::Failed(e));
        }

        let mut hasher = Sha256::new();
        let mut file = match open_part(&part, start, &mut hasher) {
            Ok(f) => f,
            Err(e) => return io_failure(art, e),
        };
        ctl.downloaded.store(start, Ordering::Relaxed);
        let mut received = start;
        let mut reader = resp.into_reader();
        let mut buf = vec![0u8; BUF_SIZE];
        loop {
            if ctl.stop_requested() {
                let _ = file.sync_all();
                return Attempt::Fatal(FetchError::Stopped);
            }
            let n = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    let _ = file.sync_all();
                    return Attempt::Retry {
                        why: format!("connection lost: {}", e),
                        progressed: received > start,
                    };
                }
            };
            if received + n as u64 > art.size {
                drop(file);
                remove_part(layout, &art.sha256);
                return Attempt::Fatal(FetchError::Failed(format!(
                    "{}: the server sent more than the expected {} bytes",
                    art.name, art.size
                )));
            }
            if let Err(e) = file.write_all(&buf[..n]) {
                return io_failure(art, e);
            }
            hasher.update(&buf[..n]);
            received += n as u64;
            ctl.downloaded.store(received, Ordering::Relaxed);
        }
        if let Err(e) = file.sync_all() {
            return io_failure(art, e);
        }
        drop(file);
        if received < art.size {
            return Attempt::Retry {
                why: format!("connection closed at {} of {} bytes", received, art.size),
                progressed: received > start,
            };
        }
        finish(layout, art, Some(hasher))
    }

    /// Requests the pinned URL, following redirects by hand so every hop can be checked.
    fn open(
        &self,
        art: &Artifact,
        have: u64,
        etag: Option<&str>,
    ) -> Result<ureq::Response, Attempt> {
        let mut url = art.url.clone();
        for _ in 0..=MAX_REDIRECTS {
            if self.https_only && !url.to_ascii_lowercase().starts_with("https://") {
                return Err(Attempt::Fatal(FetchError::Failed(format!(
                    "{}: refused a non-https address",
                    art.name
                ))));
            }
            let mut req = self.agent.get(&url);
            if have > 0 {
                req = req.set("Range", &format!("bytes={}-", have));
                if let Some(tag) = etag {
                    req = req.set("If-Range", tag);
                }
            }
            let resp = match req.call() {
                Ok(r) => r,
                Err(ureq::Error::Status(code, r)) => {
                    if code == 416 {
                        return Ok(r);
                    }
                    let why = format!("HTTP {}", code);
                    return Err(if code == 408 || code == 429 || code >= 500 {
                        Attempt::Retry {
                            why,
                            progressed: false,
                        }
                    } else {
                        Attempt::Fatal(FetchError::Failed(format!("{}: {}", art.name, why)))
                    });
                }
                Err(ureq::Error::Transport(t)) => {
                    return Err(Attempt::Retry {
                        why: t.to_string(),
                        progressed: false,
                    })
                }
            };
            check_hf_headers(art, &resp).map_err(Attempt::Fatal)?;
            if !(300..400).contains(&resp.status()) {
                return Ok(resp);
            }
            let Some(loc) = resp.header("Location") else {
                return Err(Attempt::Fatal(FetchError::Failed(format!(
                    "{}: redirect without a Location",
                    art.name
                ))));
            };
            url = url::Url::parse(&url)
                .and_then(|base| base.join(loc))
                .map_err(|e| {
                    Attempt::Fatal(FetchError::Failed(format!(
                        "{}: bad redirect: {}",
                        art.name, e
                    )))
                })?
                .to_string();
        }
        Err(Attempt::Fatal(FetchError::Failed(format!(
            "{}: too many redirects",
            art.name
        ))))
    }
}

/// Compares the Hugging Face headers of one answer with the pins. A header that is
/// missing is not an error (the final SHA-256 still decides); one that differs is.
fn check_hf_headers(art: &Artifact, resp: &ureq::Response) -> Result<(), FetchError> {
    let Some(pin) = &art.hf else {
        return Ok(());
    };
    let changed = |what: &str, got: &str| {
        FetchError::Failed(format!(
            "{}: the source changed ({} is {}); the app expects a different file",
            art.name, what, got
        ))
    };
    if let Some(c) = resp.header("x-repo-commit") {
        if c.trim() != pin.revision {
            return Err(changed("x-repo-commit", c));
        }
    }
    if let Some(s) = resp.header("x-linked-size") {
        if s.trim().parse::<u64>().ok() != Some(art.size) {
            return Err(changed("x-linked-size", s));
        }
    }
    if let Some(e) = resp.header("x-linked-etag") {
        let e = e.trim();
        let e = e.strip_prefix("W/").unwrap_or(e).trim_matches('"');
        if !e.eq_ignore_ascii_case(&pin.linked_etag) {
            return Err(changed("x-linked-etag", e));
        }
    }
    Ok(())
}

/// Checks size and SHA-256 of the finished `.part`, then moves it into `blobs/`. On a
/// mismatch the `.part` is deleted, so a retry starts from scratch.
fn finish(layout: &Layout, art: &Artifact, hasher: Option<Sha256>) -> Attempt {
    let part = layout.part(&art.sha256);
    let digest = match hasher {
        Some(h) => hex::encode(h.finalize()),
        None => match crate::model_download::sha256_file(&part) {
            Ok(d) => d,
            Err(e) => return io_failure(art, e),
        },
    };
    let len = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    if len != art.size || digest != art.sha256 {
        remove_part(layout, &art.sha256);
        return Attempt::Fatal(FetchError::Failed(format!(
            "{}: SHA-256 mismatch (expected {}, got {}); the partial file was deleted",
            art.name, art.sha256, digest
        )));
    }
    let blob = layout.blob(&art.sha256);
    if let Err(e) = fs::rename(&part, &blob) {
        return io_failure(art, e);
    }
    let _ = fs::remove_file(layout.part_meta(&art.sha256));
    Attempt::Done(blob)
}

/// Opens the `.part` for writing at `start`, feeding the bytes already there into
/// `hasher`. `start == 0` replaces whatever is at the path with a new file. A `.part`
/// that is not a plain file with one name (a link to another file) is refused, so no
/// write lands outside `downloads/`.
fn open_part(path: &Path, start: u64, hasher: &mut Sha256) -> io::Result<File> {
    if start == 0 {
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        return OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(path);
    }
    if !fs::symlink_metadata(path)?.is_file() {
        return Err(not_plain());
    }
    let mut file = open_plain(path, true)?;
    let mut buf = vec![0u8; BUF_SIZE];
    let mut left = start;
    file.seek(SeekFrom::Start(0))?;
    while left > 0 {
        let want = (buf.len() as u64).min(left) as usize;
        let n = file.read(&mut buf[..want])?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "partial file shrank",
            ));
        }
        hasher.update(&buf[..n]);
        left -= n as u64;
    }
    file.set_len(start)?;
    file.seek(SeekFrom::Start(start))?;
    Ok(file)
}

fn is_single_link(path: &Path) -> bool {
    open_plain(path, false).is_ok()
}

fn not_plain() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "the partial file is not a plain file",
    )
}

/// Opens `path` if it is a plain file with no other name, so writing to it changes
/// nothing else. A link, folder or file with a second name gives [`not_plain`]. The
/// link itself is looked at, never what it points to.
#[cfg(unix)]
fn open_plain(path: &Path, write: bool) -> io::Result<File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = OpenOptions::new()
        .read(true)
        .write(write)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let meta = file.metadata()?;
    if meta.is_file() && meta.nlink() == 1 {
        Ok(file)
    } else {
        Err(not_plain())
    }
}

/// On Windows a reparse point that stands for another name (a symbolic link or
/// junction) is refused. Other reparse points mark plain files kept in a special way,
/// such as OneDrive files, deduplicated or compressed (WOF) files; those are allowed
/// and opened normally, so their data is read through the file system filter.
#[cfg(windows)]
fn open_plain(path: &Path, write: bool) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    let itself = OpenOptions::new()
        .read(true)
        .write(write)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let info = win::file_info(&itself)?;
    if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 || info.nNumberOfLinks != 1 {
        return Err(not_plain());
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        return Ok(itself);
    }
    if is_name_surrogate(win::reparse_tag(&itself)?) {
        return Err(not_plain());
    }
    let file = OpenOptions::new().read(true).write(write).open(path)?;
    let again = win::file_info(&file)?;
    let same = again.dwVolumeSerialNumber == info.dwVolumeSerialNumber
        && again.nFileIndexHigh == info.nFileIndexHigh
        && again.nFileIndexLow == info.nFileIndexLow;
    if same && again.nNumberOfLinks == 1 && again.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
        Ok(file)
    } else {
        Err(not_plain())
    }
}

#[cfg(not(any(unix, windows)))]
fn open_plain(path: &Path, write: bool) -> io::Result<File> {
    let file = OpenOptions::new().read(true).write(write).open(path)?;
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        Err(not_plain())
    }
}

/// Whether a Windows reparse tag makes the file stand for another name
/// (`IsReparseTagNameSurrogate`): symbolic links and junctions do, OneDrive,
/// deduplication and WOF compression do not.
#[cfg_attr(not(windows), allow(dead_code))]
fn is_name_surrogate(tag: u32) -> bool {
    tag & 0x2000_0000 != 0
}

#[cfg(windows)]
mod win {
    use std::fs::File;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileAttributeTagInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_TAG_INFO,
    };

    pub fn file_info(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
        // SAFETY: an all-zero BY_HANDLE_FILE_INFORMATION is valid plain data.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: the handle is owned by `file` and open; `info` is writable.
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info)
    }

    pub fn reparse_tag(file: &File) -> io::Result<u32> {
        // SAFETY: an all-zero FILE_ATTRIBUTE_TAG_INFO is valid plain data.
        let mut info: FILE_ATTRIBUTE_TAG_INFO = unsafe { std::mem::zeroed() };
        // SAFETY: the handle is owned by `file` and open; `info` is writable and the
        // size passed is its size.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle() as _,
                FileAttributeTagInfo,
                &mut info as *mut _ as *mut _,
                std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info.ReparseTag)
    }
}

fn io_failure(art: &Artifact, e: io::Error) -> Attempt {
    if e.kind() == io::ErrorKind::StorageFull {
        Attempt::Fatal(FetchError::Paused(format!(
            "{}: the disk is full; the partial file was kept",
            art.name
        )))
    } else {
        Attempt::Fatal(FetchError::Failed(format!("{}: {}", art.name, e)))
    }
}

/// Deletes the `.part` and its `.part.json`.
pub fn remove_part(layout: &Layout, sha256: &str) {
    let _ = fs::remove_file(layout.part(sha256));
    let _ = fs::remove_file(layout.part_meta(sha256));
}

pub fn read_meta(path: &Path) -> Option<PartMeta> {
    let text = fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_meta(path: &Path, meta: &PartMeta) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(meta).map_err(|e| e.to_string())?;
    crate::model_download::write_bytes_via_temp(path, &json).map(|_| ())
}

/// `bytes <start>-<end>/<total>` → `(start, total)`.
fn parse_content_range(v: Option<&str>) -> Option<(u64, u64)> {
    let rest = v?.trim().strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let (start, _end) = range.split_once('-')?;
    Some((start.trim().parse().ok()?, total.trim().parse().ok()?))
}

/// Sleeps `d` in short steps; `false` if a stop was asked for meanwhile.
fn sleep_unless_stopped(d: Duration, ctl: &Control) -> bool {
    let step = Duration::from_millis(100);
    let mut left = d;
    while !left.is_zero() {
        if ctl.stop_requested() {
            return false;
        }
        let s = left.min(step);
        std::thread::sleep(s);
        left -= s;
    }
    !ctl.stop_requested()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::llm::manifest::ArtifactKind;

    #[test]
    fn a_full_disk_pauses_and_other_write_errors_fail() {
        let art = Artifact {
            name: "m.gguf".to_string(),
            url: "https://example.invalid/m.gguf".to_string(),
            size: 1,
            sha256: "0".repeat(64),
            hf: None,
            kind: ArtifactKind::Model,
        };
        let full = io_failure(&art, io::Error::from(io::ErrorKind::StorageFull));
        assert!(
            matches!(&full, Attempt::Fatal(FetchError::Paused(m)) if m.contains("disk is full")),
            "a full disk keeps the partial file for later"
        );
        let other = io_failure(&art, io::Error::from(io::ErrorKind::PermissionDenied));
        assert!(matches!(other, Attempt::Fatal(FetchError::Failed(_))));
    }

    fn read(path: &Path) -> Vec<u8> {
        fs::read(path).unwrap()
    }

    #[test]
    fn resuming_hashes_the_kept_bytes_and_continues_after_them() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("a.part");
        fs::write(&part, b"0123456789").unwrap();
        let mut hasher = Sha256::new();
        let mut file = open_part(&part, 6, &mut hasher).unwrap();
        assert_eq!(hasher.finalize(), Sha256::digest(b"012345"));
        file.write_all(b"ab").unwrap();
        drop(file);
        assert_eq!(read(&part), b"012345ab");

        let err = open_part(&part, 100, &mut Sha256::new()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn starting_over_makes_a_new_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        let part = dir.path().join("a.part");
        let mut file = open_part(&part, 0, &mut Sha256::new()).unwrap();
        file.write_all(b"new").unwrap();
        drop(file);
        assert_eq!(read(&part), b"new");
        let file = open_part(&part, 0, &mut Sha256::new()).unwrap();
        assert_eq!(file.metadata().unwrap().len(), 0);
    }

    /// A `.part` that is a link to another file, by symbolic link or by a second
    /// name: starting over replaces the link, resuming refuses, and the other file is
    /// never written.
    #[cfg(unix)]
    #[test]
    fn a_linked_partial_file_is_replaced_or_refused_never_written_through() {
        for symbolic in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            let other = dir.path().join("other.txt");
            let part = dir.path().join("a.part");
            let link = || {
                let _ = fs::remove_file(&part);
                if symbolic {
                    std::os::unix::fs::symlink(&other, &part).unwrap();
                } else {
                    fs::hard_link(&other, &part).unwrap();
                }
            };
            fs::write(&other, b"keep me").unwrap();

            link();
            let err = open_part(&part, 3, &mut Sha256::new()).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "{symbolic}: {err}");
            assert_eq!(read(&other), b"keep me");

            let mut file = open_part(&part, 0, &mut Sha256::new()).unwrap();
            file.write_all(b"download").unwrap();
            drop(file);
            assert_eq!(read(&other), b"keep me", "symbolic: {symbolic}");
            assert_eq!(read(&part), b"download");
            assert!(fs::symlink_metadata(&part).unwrap().is_file());
            assert!(is_single_link(&part));

            if !symbolic {
                link();
                assert!(!is_single_link(&part), "a second name is seen");
            }
        }
    }

    #[test]
    fn only_link_reparse_tags_are_refused() {
        // IO_REPARSE_TAG_SYMLINK and IO_REPARSE_TAG_MOUNT_POINT (junction).
        assert!(is_name_surrogate(0xA000_000C));
        assert!(is_name_surrogate(0xA000_0003));
        // OneDrive (IO_REPARSE_TAG_CLOUD_6), deduplication and WOF compression.
        assert!(!is_name_surrogate(0x9000_601A));
        assert!(!is_name_surrogate(0x8000_0013));
        assert!(!is_name_surrogate(0x8000_0017));
    }
}
