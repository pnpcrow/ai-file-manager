//! Pull one archive member, or a folder and what sits under it, into a folder.
//!
//! The archive itself is only read. Names follow the same rules as the preview
//! listing: `..`, an absolute path, a drive letter, a colon, a control
//! character, a Windows reserved name, and a link entry are refused. Size and
//! count stop at the preview caps. rar and an encrypted member are refused
//! before anything is written.

use crate::archive_list::{safe_store_name, ListError, Listed, MAX_MEMBERS, MAX_UNCOMPRESSED};
use std::cell::RefCell;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

thread_local! {
    static EXTRACT_CANCEL: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

#[cfg(test)]
pub(crate) static TEST_EXTRACT_DELAY_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

fn extract_cancelled() -> bool {
    EXTRACT_CANCEL.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
    })
}

fn check_extract_cancel() -> Result<(), ExtractError> {
    if extract_cancelled() {
        Err(ExtractError::Broken("archive extract cancelled".into()))
    } else {
        Ok(())
    }
}

fn with_extract_cancel<T>(cancel: Option<Arc<AtomicBool>>, body: impl FnOnce() -> T) -> T {
    EXTRACT_CANCEL.with(|slot| {
        *slot.borrow_mut() = cancel;
    });
    let result = body();
    EXTRACT_CANCEL.with(|slot| {
        *slot.borrow_mut() = None;
    });
    result
}

#[cfg(test)]
pub(crate) fn apply_test_extract_delay(cancel: &AtomicBool) {
    let delay = TEST_EXTRACT_DELAY_MS.load(Ordering::Relaxed);
    if delay == 0 {
        return;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(delay);
    while std::time::Instant::now() < deadline {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[cfg(test)]
pub(crate) static PREP_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

// When set, the next 7z target-member chunk asks the extract to stop.
#[cfg(test)]
thread_local! {
    static TEST_CANCEL_AFTER_7Z_READ: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

// When set, the next archive-file chunk asks the extract to stop.
#[cfg(test)]
thread_local! {
    static TEST_CANCEL_DURING_ARCHIVE_READ: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn cancel_archive_read_for_test() {
    if !TEST_CANCEL_DURING_ARCHIVE_READ.with(|flag| flag.get()) {
        return;
    }
    TEST_CANCEL_DURING_ARCHIVE_READ.with(|flag| flag.set(false));
    EXTRACT_CANCEL.with(|slot| {
        if let Some(flag) = slot.borrow().as_ref() {
            flag.store(true, Ordering::Relaxed);
        }
    });
}

#[cfg(test)]
fn cancel_7z_read_for_test() {
    if !TEST_CANCEL_AFTER_7Z_READ.with(|flag| flag.get()) {
        return;
    }
    TEST_CANCEL_AFTER_7Z_READ.with(|flag| flag.set(false));
    EXTRACT_CANCEL.with(|slot| {
        if let Some(flag) = slot.borrow().as_ref() {
            flag.store(true, Ordering::Relaxed);
        }
    });
}

/// Why a member was not written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractError {
    Unsupported(&'static str),
    Encrypted,
    Link,
    UnsafeName,
    Missing,
    NotAbsolute,
    Broken(String),
}

impl std::fmt::Display for ExtractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported(kind) => write!(f, "{kind} cannot be opened here"),
            Self::Encrypted => write!(f, "encrypted archive member"),
            Self::Link => write!(f, "refused a link"),
            Self::UnsafeName => write!(f, "refused an unsafe archive name"),
            Self::Missing => write!(f, "archive member is missing"),
            Self::NotAbsolute => write!(f, "destination is not an absolute path"),
            Self::Broken(err) => write!(f, "{err}"),
        }
    }
}

impl From<ListError> for ExtractError {
    fn from(err: ListError) -> Self {
        match err {
            ListError::Unsupported(kind) => Self::Unsupported(kind),
            ListError::Link => Self::Link,
            ListError::NoDecoder | ListError::Unreadable(_) | ListError::Broken(_) => {
                Self::Broken(err.to_string())
            }
        }
    }
}

/// Why a drag of this archive must not start. `None` when a drag may start.
///
/// An encrypted member is refused when that member is extracted. Other members
/// of the same archive can still be dragged.
pub fn refuse_drag(path: &Path) -> Option<ExtractError> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if name.ends_with(".rar") {
        return Some(ExtractError::Unsupported("rar"));
    }
    None
}

/// The refusal in the six interface languages.
pub fn refuse_text(err: &ExtractError, lang: crate::config::Language) -> String {
    let i18n = crate::i18n::I18n::new(lang);
    match err {
        ExtractError::Unsupported("rar") => i18n
            .pick([
                "rar 보관 파일은 여기서 끌 수 없습니다",
                "A rar archive cannot be dragged here",
                "rar 書庫はここではドラッグできません",
                "这里不能拖动 rar 压缩包",
                "Aquí no se puede arrastrar un archivo rar",
                "Ein rar-Archiv lässt sich hier nicht ziehen",
            ])
            .to_string(),
        ExtractError::Encrypted => i18n
            .pick([
                "암호화된 항목은 끌 수 없습니다",
                "An encrypted member cannot be dragged",
                "暗号化された項目はドラッグできません",
                "无法拖动已加密的项目",
                "No se puede arrastrar un elemento cifrado",
                "Ein verschlüsselter Eintrag lässt sich nicht ziehen",
            ])
            .to_string(),
        ExtractError::Broken(err) if broken_needs_plain_words(err) => i18n
            .pick([
                "압축 항목을 꺼내지 못했습니다",
                "The archive member could not be extracted",
                "書庫の項目を取り出せませんでした",
                "无法取出压缩包中的项目",
                "No se pudo extraer el elemento del archivo",
                "Der Archiveintrag ließ sich nicht entpacken",
            ])
            .to_string(),
        other => other.to_string(),
    }
}

/// Crate errors print as Debug (`ChecksumVerificationFailed`). Those words
/// are not a status line.
fn broken_needs_plain_words(err: &str) -> bool {
    err.contains("ChecksumVerificationFailed")
        || err.starts_with("Other(")
        || err == "7z member could not be read"
}

/// Extract `member` and return only the top path written under `dest_dir`.
/// A folder member's children stay inside that folder.
pub fn extract_top(archive: &Path, member: &str, dest_dir: &Path) -> Result<PathBuf, ExtractError> {
    extract_member(archive, member, dest_dir)?;
    extract_top_path(member, dest_dir)
}

/// Same as [`extract_top`], but stops when `cancel` is set and rolls back
/// what this call wrote.
pub fn extract_top_cancellable(
    archive: &Path,
    member: &str,
    dest_dir: &Path,
    cancel: Arc<AtomicBool>,
) -> Result<PathBuf, ExtractError> {
    extract_member_cancellable(archive, member, dest_dir, cancel)?;
    extract_top_path(member, dest_dir)
}

fn extract_top_path(member: &str, dest_dir: &Path) -> Result<PathBuf, ExtractError> {
    let store = safe_store_name(member).ok_or(ExtractError::UnsafeName)?;
    let top = store.split('/').next().unwrap_or(store.as_str());
    Ok(dest_dir.join(top))
}

/// Remove leftover `aifm-archive-*` folders that have sat for an hour.
/// A folder still in use by a drop is newer than that and stays.
pub fn sweep_stale_temps() {
    let root = std::env::temp_dir();
    let Ok(entries) = std::fs::read_dir(&root) else {
        return;
    };
    let cutoff = std::time::SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(60 * 60))
        .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !name.starts_with("aifm-archive-") {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .is_ok_and(|modified| modified <= cutoff);
        if old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Extract `member` from `archive` into `dest_dir`. A folder member also
/// writes the members stored under it. The archive file is not changed.
/// Returns the paths written, relative to `dest_dir`.
pub fn extract_member(
    archive: &Path,
    member: &str,
    dest_dir: &Path,
) -> Result<Vec<PathBuf>, ExtractError> {
    extract_member_inner(archive, member, dest_dir)
}

/// Same as [`extract_member`], but checks `cancel` before each member and
/// each written chunk. A set flag rolls back this call and returns an error.
pub fn extract_member_cancellable(
    archive: &Path,
    member: &str,
    dest_dir: &Path,
    cancel: Arc<AtomicBool>,
) -> Result<Vec<PathBuf>, ExtractError> {
    with_extract_cancel(Some(cancel), || {
        extract_member_inner(archive, member, dest_dir)
    })
}

fn extract_member_inner(
    archive: &Path,
    member: &str,
    dest_dir: &Path,
) -> Result<Vec<PathBuf>, ExtractError> {
    check_extract_cancel()?;
    if !dest_dir.is_absolute() {
        return Err(ExtractError::NotAbsolute);
    }
    if let Some(err) = refuse_drag(archive) {
        return Err(err);
    }
    let store = safe_store_name(member).ok_or(ExtractError::UnsafeName)?;
    if member_encrypted(archive, &store)? {
        return Err(ExtractError::Encrypted);
    }
    let bytes = read_archive(archive)?;
    let file_name = archive
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let listed = crate::archive_list::list_named(file_name, &bytes)?;
    let wanted = select(&listed, &store)?;
    let mut written = Vec::new();
    let mut created = Vec::new();
    let mut budget = MAX_UNCOMPRESSED;
    let outcome = (|| {
        for item in wanted {
            check_extract_cancel()?;
            let rel = item.store_name.as_deref().ok_or(ExtractError::UnsafeName)?;
            if rel_depth(rel) > UNPACK_MAX_DEPTH {
                return Err(ExtractError::Broken(
                    "archive path is nested too deeply".into(),
                ));
            }
            if item.is_dir {
                ensure_dir(&dest_dir.join(rel), rel_depth(rel), &mut created)?;
                written.push(PathBuf::from(rel));
                continue;
            }
            let payload = read_member(file_name, &bytes, item)?;
            if payload.len() > budget {
                return Err(ExtractError::Broken(
                    "uncompressed archive is over the preview limit".into(),
                ));
            }
            budget -= payload.len();
            write_file(dest_dir, rel, &payload, &mut created)?;
            written.push(PathBuf::from(rel));
        }
        Ok(written)
    })();
    if outcome.is_err() {
        rollback(&created);
    }
    outcome
}

/// Folders inside one extracted member path. A deeper name is refused.
const UNPACK_MAX_DEPTH: usize = 64;

fn rel_depth(rel: &str) -> usize {
    rel.split('/').filter(|part| !part.is_empty()).count()
}

fn rollback(created: &[PathBuf]) {
    for path in created.iter().rev() {
        if path.is_dir() {
            let _ = std::fs::remove_dir(path);
        } else {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn read_archive(path: &Path) -> Result<Vec<u8>, ExtractError> {
    check_extract_cancel()?;
    if crate::nofollow::is_pipe_path(path) {
        return Err(ExtractError::Broken(format!(
            "refused a special file: {}",
            path.display()
        )));
    }
    let mut file = match crate::fs_safe::open_regular(path, false) {
        Ok(file) => file,
        Err(err) if err.starts_with("refused a link:") => return Err(ExtractError::Link),
        Err(err) => return Err(ExtractError::Broken(err)),
    };
    let limit = crate::fs_safe::PREVIEW_BINARY_LIMIT;
    let mut bytes = Vec::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        check_extract_cancel()?;
        let read = file
            .read(&mut buf)
            .map_err(|err| ExtractError::Broken(err.to_string()))?;
        if read == 0 {
            break;
        }
        #[cfg(test)]
        cancel_archive_read_for_test();
        if bytes.len() as u64 + read as u64 > limit {
            return Err(ExtractError::Broken(
                "archive is larger than the preview limit".into(),
            ));
        }
        bytes.extend_from_slice(&buf[..read]);
    }
    Ok(bytes)
}

fn select<'a>(listed: &'a [Listed], store: &str) -> Result<Vec<&'a Listed>, ExtractError> {
    let mut out = Vec::new();
    let mut found = false;
    for item in listed.iter().take(MAX_MEMBERS) {
        let Some(name) = item.store_name.as_deref() else {
            // A hostile name that is the one asked for is refused. Other
            // hostile names are left in the archive and not written.
            if item.name.trim_end_matches(['/', '\\']) == store || item.name == store {
                return Err(ExtractError::UnsafeName);
            }
            continue;
        };
        if name == store || name.starts_with(&format!("{store}/")) {
            found = true;
            out.push(item);
        }
    }
    if !found {
        // The listing may show the stored text, including a trailing slash.
        let trimmed = store.trim_end_matches('/');
        for item in listed {
            if item.name.trim_end_matches(['/', '\\']) == trimmed && item.store_name.is_none() {
                return Err(ExtractError::UnsafeName);
            }
        }
        return Err(ExtractError::Missing);
    }
    Ok(out)
}

fn read_member(file_name: &str, bytes: &[u8], item: &Listed) -> Result<Vec<u8>, ExtractError> {
    let folded = file_name.to_ascii_lowercase();
    let store = item.store_name.as_deref().unwrap_or(item.name.as_str());
    if folded.ends_with(".zip") {
        return read_zip_member(bytes, store);
    }
    if folded.ends_with(".tar.gz") || folded.ends_with(".tgz") {
        let plain = gunzip(bytes)?;
        return read_tar_member(&plain, store);
    }
    if folded.ends_with(".tar.xz") || folded.ends_with(".txz") {
        let plain = unxz(bytes)?;
        return read_tar_member(&plain, store);
    }
    if folded.ends_with(".tar.bz2") || folded.ends_with(".tbz2") {
        let plain = bunzip(bytes)?;
        return read_tar_member(&plain, store);
    }
    if folded.ends_with(".tar.zst") || folded.ends_with(".tzst") {
        let plain = unzstd(bytes)?;
        return read_tar_member(&plain, store);
    }
    if folded.ends_with(".tar") {
        return read_tar_member(bytes, store);
    }
    if folded.ends_with(".7z") {
        return read_7z_member(bytes, store);
    }
    if folded.ends_with(".cab") {
        return read_cab_member(bytes, &item.name);
    }
    if folded.ends_with(".iso") {
        return read_iso_member(bytes, store);
    }
    if folded.ends_with(".gz") {
        return gunzip(bytes);
    }
    if folded.ends_with(".xz") {
        return unxz(bytes);
    }
    if folded.ends_with(".bz2") {
        return bunzip(bytes);
    }
    if folded.ends_with(".zst") {
        return unzstd(bytes);
    }
    if folded.ends_with(".rar") {
        return Err(ExtractError::Unsupported("rar"));
    }
    Err(ExtractError::Unsupported("archive"))
}

fn member_encrypted(archive: &Path, store: &str) -> Result<bool, ExtractError> {
    let name = archive
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !name.ends_with(".zip") && !name.ends_with(".7z") {
        return Ok(false);
    }
    let bytes = read_archive(archive)?;
    if name.ends_with(".7z") {
        return sevenz_needs_password(&bytes);
    }
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|err| ExtractError::Broken(err.to_string()))?;
    for index in 0..zip.len().min(MAX_MEMBERS) {
        let entry = zip
            .by_index_raw(index)
            .map_err(|err| ExtractError::Broken(err.to_string()))?;
        if safe_store_name(entry.name()).as_deref() == Some(store) {
            return Ok(entry.encrypted());
        }
    }
    Ok(false)
}

fn read_zip_member(bytes: &[u8], store: &str) -> Result<Vec<u8>, ExtractError> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|err| ExtractError::Broken(err.to_string()))?;
    for index in 0..archive.len().min(MAX_MEMBERS) {
        let encrypted = archive
            .by_index_raw(index)
            .map_err(|err| ExtractError::Broken(err.to_string()))?
            .encrypted();
        let name = archive
            .by_index_raw(index)
            .map_err(|err| ExtractError::Broken(err.to_string()))?
            .name()
            .to_string();
        if safe_store_name(&name).as_deref() != Some(store) {
            continue;
        }
        if encrypted {
            return Err(ExtractError::Encrypted);
        }
        let mut entry = archive
            .by_index(index)
            .map_err(|err| ExtractError::Broken(err.to_string()))?;
        if entry.is_symlink() {
            return Err(ExtractError::Link);
        }
        return read_limited(&mut entry, MAX_UNCOMPRESSED);
    }
    Err(ExtractError::Missing)
}

fn read_tar_member(bytes: &[u8], store: &str) -> Result<Vec<u8>, ExtractError> {
    let mut archive = tar::Archive::new(Cursor::new(bytes));
    let entries = archive
        .entries()
        .map_err(|err| ExtractError::Broken(err.to_string()))?;
    for entry in entries.take(MAX_MEMBERS) {
        let mut entry = entry.map_err(|err| ExtractError::Broken(err.to_string()))?;
        let name = entry
            .path()
            .map_err(|err| ExtractError::Broken(err.to_string()))?
            .to_string_lossy()
            .into_owned();
        if safe_store_name(&name).as_deref() != Some(store) {
            continue;
        }
        let kind = entry.header().entry_type();
        if kind.is_symlink() || kind.is_hard_link() {
            return Err(ExtractError::Link);
        }
        return read_limited(&mut entry, MAX_UNCOMPRESSED);
    }
    Err(ExtractError::Missing)
}

fn sevenz_open_error(err: sevenz_rust::Error) -> ExtractError {
    match err {
        sevenz_rust::Error::PasswordRequired | sevenz_rust::Error::MaybeBadPassword(_) => {
            ExtractError::Encrypted
        }
        other => ExtractError::Broken(format!("7z: {other}")),
    }
}

fn sevenz_needs_password(bytes: &[u8]) -> Result<bool, ExtractError> {
    crate::archive_more::admit_7z(bytes)?;
    match sevenz_rust::SevenZReader::new(
        Cursor::new(bytes),
        bytes.len() as u64,
        sevenz_rust::Password::empty(),
    ) {
        Ok(_) => Ok(false),
        Err(err) => match sevenz_open_error(err) {
            ExtractError::Encrypted => Ok(true),
            other => Err(other),
        },
    }
}

fn read_7z_member(bytes: &[u8], store: &str) -> Result<Vec<u8>, ExtractError> {
    crate::archive_more::admit_7z(bytes)?;
    let mut reader = sevenz_rust::SevenZReader::new(
        Cursor::new(bytes),
        bytes.len() as u64,
        sevenz_rust::Password::empty(),
    )
    .map_err(sevenz_open_error)?;
    let mut found = None;
    let mut link = false;
    let mut over_limit = false;
    let mut budget = MAX_UNCOMPRESSED;
    reader
        .for_each_entries(|entry, data| {
            let name = entry.name().to_string();
            let wanted = safe_store_name(&name).as_deref() == Some(store);
            if !wanted {
                // A solid block decodes from the start. Skipping the read leaves
                // the next member's checksum wrong, so earlier bytes are drained.
                if !drain_7z(data, &mut budget)? {
                    over_limit = true;
                    return Ok(false);
                }
                return Ok(true);
            }
            if entry.is_anti_item() {
                link = true;
                return Ok(false);
            }
            let mut payload = Vec::new();
            let mut limited = data.take(MAX_UNCOMPRESSED as u64 + 1);
            let mut buf = [0u8; 8192];
            loop {
                if extract_cancelled() {
                    return Err(sevenz_rust::Error::other("archive extract cancelled"));
                }
                let read = limited
                    .read(&mut buf)
                    .map_err(|err| sevenz_rust::Error::other(err.to_string()))?;
                if read == 0 {
                    break;
                }
                payload.extend_from_slice(&buf[..read]);
                #[cfg(test)]
                cancel_7z_read_for_test();
            }
            if extract_cancelled() {
                return Err(sevenz_rust::Error::other("archive extract cancelled"));
            }
            found = Some(payload);
            Ok(false)
        })
        .map_err(|err| {
            if extract_cancelled() || err.to_string().contains("archive extract cancelled") {
                ExtractError::Broken("archive extract cancelled".into())
            } else {
                ExtractError::Broken("7z member could not be read".into())
            }
        })?;
    if over_limit {
        return Err(ExtractError::Broken(
            "uncompressed archive is over the preview limit".into(),
        ));
    }
    if link {
        return Err(ExtractError::Link);
    }
    let payload = found.ok_or(ExtractError::Missing)?;
    if payload.len() > MAX_UNCOMPRESSED {
        return Err(ExtractError::Broken(
            "uncompressed archive is over the preview limit".into(),
        ));
    }
    Ok(payload)
}

/// Read and discard one 7z stream. `false` when the stream passes `budget`.
fn drain_7z(data: &mut dyn Read, budget: &mut usize) -> Result<bool, sevenz_rust::Error> {
    let mut buf = [0u8; 8192];
    loop {
        if extract_cancelled() {
            return Err(sevenz_rust::Error::other("archive extract cancelled"));
        }
        let read = data
            .read(&mut buf)
            .map_err(|err| sevenz_rust::Error::other(err.to_string()))?;
        if read == 0 {
            return Ok(true);
        }
        if read > *budget {
            *budget = 0;
            return Ok(false);
        }
        *budget -= read;
    }
}

fn read_cab_member(bytes: &[u8], stored: &str) -> Result<Vec<u8>, ExtractError> {
    let mut cabinet = cab::Cabinet::new(Cursor::new(bytes))
        .map_err(|err| ExtractError::Broken(err.to_string()))?;
    let mut reader = cabinet
        .read_file(stored)
        .map_err(|err| ExtractError::Broken(err.to_string()))?;
    read_limited(&mut reader, MAX_UNCOMPRESSED)
}

fn read_iso_member(bytes: &[u8], store: &str) -> Result<Vec<u8>, ExtractError> {
    let image = hadris_iso::IsoImage::open(Cursor::new(bytes.to_vec()))
        .map_err(|err| ExtractError::Broken(err.to_string()))?;
    let root = image.root_dir().iter(&image);
    find_iso(&image, &root, "", store)
}

fn find_iso<T: std::io::Read + std::io::Seek>(
    image: &hadris_iso::IsoImage<T>,
    dir: &hadris_iso::read::IsoDir<'_, T>,
    prefix: &str,
    store: &str,
) -> Result<Vec<u8>, ExtractError> {
    for entry in dir.entries() {
        let entry = entry.map_err(|err| ExtractError::Broken(err.to_string()))?;
        let display = entry.display_name();
        let display = display.trim_end_matches('\0');
        let display = display.split(';').next().unwrap_or(display);
        if display.is_empty() || display == "." || display == ".." || display == "\u{1}" {
            continue;
        }
        let name = if prefix.is_empty() {
            display.to_string()
        } else {
            format!("{prefix}/{display}")
        };
        if entry.is_directory() {
            let child = entry
                .as_dir_ref(image)
                .map_err(|err| ExtractError::Broken(err.to_string()))?;
            let nested = image.open_dir(child);
            if store == name || store.starts_with(&format!("{name}/")) {
                if let Ok(bytes) = find_iso(image, &nested, &name, store) {
                    return Ok(bytes);
                }
            }
            continue;
        }
        if safe_store_name(&name).as_deref() == Some(store) {
            if entry.total_size() > MAX_UNCOMPRESSED as u64 {
                return Err(ExtractError::Broken(
                    "uncompressed archive is over the preview limit".into(),
                ));
            }
            return image
                .read_file(&entry)
                .map_err(|err| ExtractError::Broken(err.to_string()));
        }
    }
    Err(ExtractError::Missing)
}

fn gunzip(bytes: &[u8]) -> Result<Vec<u8>, ExtractError> {
    let mut decoder = flate2::read::GzDecoder::new(bytes);
    read_limited(&mut decoder, MAX_UNCOMPRESSED)
}

fn unxz(bytes: &[u8]) -> Result<Vec<u8>, ExtractError> {
    let mut decoder = crate::xz_decode::XzDecoder::open(Cursor::new(bytes)).map_err(|err| {
        ExtractError::Broken(match err {
            crate::xz_decode::XzError::NoDecoder => "xz needs a decoder that is not linked".into(),
        })
    })?;
    read_limited(&mut decoder, MAX_UNCOMPRESSED)
}

fn bunzip(bytes: &[u8]) -> Result<Vec<u8>, ExtractError> {
    let mut decoder = bzip2::read::BzDecoder::new(Cursor::new(bytes));
    read_limited(&mut decoder, MAX_UNCOMPRESSED)
}

fn unzstd(bytes: &[u8]) -> Result<Vec<u8>, ExtractError> {
    let mut decoder = ruzstd::decoding::StreamingDecoder::new(Cursor::new(bytes))
        .map_err(|err| ExtractError::Broken(err.to_string()))?;
    read_limited(&mut decoder, MAX_UNCOMPRESSED)
}

fn read_limited(reader: &mut impl Read, max: usize) -> Result<Vec<u8>, ExtractError> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        check_extract_cancel()?;
        let n = reader
            .read(&mut buf)
            .map_err(|err| ExtractError::Broken(err.to_string()))?;
        if n == 0 {
            return Ok(out);
        }
        if out.len().saturating_add(n) > max {
            return Err(ExtractError::Broken(
                "uncompressed archive is over the preview limit".into(),
            ));
        }
        out.extend_from_slice(&buf[..n]);
    }
}

fn ensure_dir(path: &Path, depth: usize, created: &mut Vec<PathBuf>) -> Result<(), ExtractError> {
    check_extract_cancel()?;
    if depth > UNPACK_MAX_DEPTH {
        return Err(ExtractError::Broken(
            "archive path is nested too deeply".into(),
        ));
    }
    if path.exists() {
        return match crate::nofollow::walk(path) {
            crate::nofollow::Walk::Clear if path.is_dir() => Ok(()),
            crate::nofollow::Walk::Link => Err(ExtractError::Link),
            _ => Err(ExtractError::Broken("destination is not a folder".into())),
        };
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            ensure_dir(parent, depth.saturating_sub(1), created)?;
        }
        if let Some(parent) = path.parent() {
            match crate::nofollow::walk(parent) {
                crate::nofollow::Walk::Clear => {}
                crate::nofollow::Walk::Link => return Err(ExtractError::Link),
                crate::nofollow::Walk::Io(err) => {
                    return Err(ExtractError::Broken(err.to_string()));
                }
            }
        }
    }
    std::fs::create_dir(path).map_err(|err| ExtractError::Broken(err.to_string()))?;
    created.push(path.to_path_buf());
    Ok(())
}

fn write_file(
    dest_dir: &Path,
    rel: &str,
    bytes: &[u8],
    created: &mut Vec<PathBuf>,
) -> Result<(), ExtractError> {
    let store = safe_store_name(rel).ok_or(ExtractError::UnsafeName)?;
    if rel_depth(&store) > UNPACK_MAX_DEPTH {
        return Err(ExtractError::Broken(
            "archive path is nested too deeply".into(),
        ));
    }
    let mut path = dest_dir.to_path_buf();
    let mut depth = 0usize;
    let mut parts = store.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        depth += 1;
        if parts.peek().is_some() {
            ensure_dir(&path, depth, created)?;
        }
    }
    if let Some(parent) = path.parent() {
        ensure_dir(parent, depth.saturating_sub(1), created)?;
    }
    check_extract_cancel()?;
    let mut file =
        crate::nofollow::create_new(&path).map_err(|err| ExtractError::Broken(err.to_string()))?;
    created.push(path);
    for chunk in bytes.chunks(8192) {
        check_extract_cancel()?;
        file.write_all(chunk)
            .map_err(|err| ExtractError::Broken(err.to_string()))?;
    }
    file.sync_all()
        .map_err(|err| ExtractError::Broken(err.to_string()))?;
    Ok(())
}

/// A fresh folder under the process temp dir. The caller deletes it after the
/// drop target has finished reading.
pub fn fresh_temp_dir() -> Result<PathBuf, ExtractError> {
    let dir = std::env::temp_dir().join(format!(
        "aifm-archive-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir(&dir).map_err(|err| ExtractError::Broken(err.to_string()))?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn sample_tar(name: &str, body: &[u8]) -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_path(name).unwrap();
        header.set_size(body.len() as u64);
        header.set_cksum();
        builder.append(&header, body).unwrap();
        builder.into_inner().unwrap()
    }

    fn sample_tar_gz(tar_bytes: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(tar_bytes).unwrap();
        encoder.finish().unwrap()
    }

    fn sample_zip(name: &str, body: &[u8]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file(name, options).unwrap();
            zip.write_all(body).unwrap();
            zip.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn zip_tar_gz_and_the_listed_member_match() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("out");
        std::fs::create_dir(&dest).unwrap();

        let zip_path = tmp.path().join("pack.zip");
        std::fs::write(&zip_path, sample_zip("hello.txt", b"hello")).unwrap();
        extract_member(&zip_path, "hello.txt", &dest).unwrap();
        assert_eq!(std::fs::read(dest.join("hello.txt")).unwrap(), b"hello");
        assert_eq!(
            std::fs::read(&zip_path).unwrap(),
            sample_zip("hello.txt", b"hello")
        );

        let tar_path = tmp.path().join("notes.tar.gz");
        std::fs::write(&tar_path, sample_tar_gz(&sample_tar("hello.txt", b"hello"))).unwrap();
        let dest2 = tmp.path().join("out2");
        std::fs::create_dir(&dest2).unwrap();
        extract_member(&tar_path, "hello.txt", &dest2).unwrap();
        assert_eq!(std::fs::read(dest2.join("hello.txt")).unwrap(), b"hello");
    }

    #[test]
    fn sevenz_and_tar_xz_members_match_when_the_fixtures_are_there() {
        let seven = Path::new("tests/fixtures/hello.7z");
        if seven.exists() {
            let tmp = tempfile::tempdir().unwrap();
            let listed = crate::archive_list::list_path(seven).unwrap();
            let member = listed
                .iter()
                .find(|item| !item.is_dir)
                .expect("a file in hello.7z");
            let name = member.store_name.clone().unwrap();
            extract_member(seven, &name, tmp.path()).unwrap();
            let written = std::fs::read(tmp.path().join(&name)).unwrap();
            assert!(!written.is_empty(), "{name}");
            let again = tmp.path().join("again");
            std::fs::create_dir(&again).unwrap();
            extract_member(seven, &name, &again).unwrap();
            assert_eq!(std::fs::read(again.join(&name)).unwrap(), written);
        }

        let fixture = tempfile::tempdir().unwrap();
        let fixture_path = fixture.path().join("notes.tar.xz");
        std::fs::write(
            &fixture_path,
            include_bytes!("../tests/fixtures/hello-body.tar.xz"),
        )
        .unwrap();
        let fixture_dest = fixture.path().join("out");
        std::fs::create_dir(&fixture_dest).unwrap();
        extract_member(&fixture_path, "hello.txt", &fixture_dest).unwrap();
        assert_eq!(
            std::fs::read(fixture_dest.join("hello.txt")).unwrap(),
            b"xz-body"
        );

        let tmp = tempfile::tempdir().unwrap();
        let tar_path = tmp.path().join("notes.tar");
        std::fs::write(&tar_path, sample_tar("hello.txt", b"xz-body")).unwrap();
        let packed = std::process::Command::new("xz")
            .args(["-k", "-f"])
            .arg(&tar_path)
            .status();
        let path = tmp.path().join("notes.tar.xz");
        if packed.is_ok_and(|status| status.success()) && path.exists() {
            let dest = tmp.path().join("out");
            std::fs::create_dir(&dest).unwrap();
            extract_member(&path, "hello.txt", &dest).unwrap();
            assert_eq!(std::fs::read(dest.join("hello.txt")).unwrap(), b"xz-body");
        }
    }

    #[test]
    fn a_header_compressed_7z_lists_and_extracts_without_a_pack_crc() {
        let path = Path::new("tests/fixtures/solid-mhc-on.7z");
        let listed = crate::archive_list::list_path(path).unwrap();
        let names: Vec<_> = listed.iter().map(|item| item.name.as_str()).collect();
        assert!(names.contains(&"a.txt"), "{names:?}");
        assert!(names.contains(&"b.txt"), "{names:?}");
        let tmp = tempfile::tempdir().unwrap();
        let top = extract_top(path, "b.txt", tmp.path()).unwrap();
        assert_eq!(std::fs::read(top).unwrap(), b"bravo\n");
    }

    #[test]
    fn an_encoded_header_with_a_pack_crc_still_lists_and_extracts() {
        let path = Path::new("tests/fixtures/header-crc.7z");
        let listed = crate::archive_list::list_path(path).unwrap();
        assert!(listed.iter().any(|item| item.name == "a.txt"), "{listed:?}");
        let tmp = tempfile::tempdir().unwrap();
        let top = extract_top(path, "a.txt", tmp.path()).unwrap();
        assert_eq!(std::fs::read(top).unwrap(), b"alpha\n");
    }

    #[test]
    fn a_solid_7z_extracts_the_second_member() {
        let path = Path::new("tests/fixtures/solid-mhc-off.7z");
        let tmp = tempfile::tempdir().unwrap();
        let top = extract_top(path, "b.txt", tmp.path()).unwrap();
        assert_eq!(std::fs::read(&top).unwrap(), b"bravo\n");
        let third = tmp.path().join("third");
        std::fs::create_dir(&third).unwrap();
        let top = extract_top(path, "c.txt", &third).unwrap();
        assert_eq!(std::fs::read(top).unwrap(), b"charlie\n");
    }

    #[test]
    fn a_header_compressed_solid_7z_extracts_the_second_member() {
        let path = Path::new("tests/fixtures/solid-mhc-on.7z");
        let tmp = tempfile::tempdir().unwrap();
        let top = extract_top(path, "c.txt", tmp.path()).unwrap();
        assert_eq!(std::fs::read(top).unwrap(), b"charlie\n");
    }

    #[test]
    fn a_7z_read_failure_is_not_shown_as_debug_text() {
        let err = ExtractError::Broken("ChecksumVerificationFailed".into());
        let text = refuse_text(&err, crate::config::Language::Korean);
        assert!(!text.contains("ChecksumVerificationFailed"), "{text}");
        assert!(!text.contains("Other("), "{text}");
        assert!(text.contains("압축"), "{text}");
    }

    #[test]
    fn a_folder_drag_offers_only_the_top_path() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            let options = zip::write::SimpleFileOptions::default();
            zip.add_directory("docs/", options).unwrap();
            zip.start_file("docs/hello.txt", options).unwrap();
            zip.write_all(b"hello").unwrap();
            zip.finish().unwrap();
        }
        let zip_path = tmp.path().join("pack.zip");
        std::fs::write(&zip_path, cursor.into_inner()).unwrap();
        let dest = tmp.path().join("out");
        std::fs::create_dir(&dest).unwrap();
        let top = extract_top(&zip_path, "docs", &dest).unwrap();
        assert_eq!(top, dest.join("docs"));
        assert_eq!(
            std::fs::read(dest.join("docs/hello.txt")).unwrap(),
            b"hello"
        );
    }

    #[test]
    fn an_encrypted_member_is_refused_and_a_plain_member_is_not() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            let plain = zip::write::SimpleFileOptions::default();
            zip.start_file("open.txt", plain).unwrap();
            zip.write_all(b"open").unwrap();
            zip.start_file("secret.txt", plain).unwrap();
            zip.write_all(b"secret").unwrap();
            zip.finish().unwrap();
        }
        let mut bytes = cursor.into_inner();
        mark_zip_encrypted(&mut bytes, b"secret.txt");
        let zip_path = tmp.path().join("mixed.zip");
        std::fs::write(&zip_path, bytes).unwrap();
        assert_eq!(refuse_drag(&zip_path), None);
        let dest = tmp.path().join("out");
        std::fs::create_dir(&dest).unwrap();
        extract_member(&zip_path, "open.txt", &dest).unwrap();
        assert_eq!(std::fs::read(dest.join("open.txt")).unwrap(), b"open");
        let err = extract_member(&zip_path, "secret.txt", &dest).unwrap_err();
        assert_eq!(err, ExtractError::Encrypted);
    }

    #[test]
    fn stale_archive_temps_are_swept() {
        let dir = std::env::temp_dir().join(format!("aifm-archive-sweep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("left.txt"), b"x").unwrap();
        let folder = {
            let mut opts = std::fs::OpenOptions::new();
            // Windows needs a write-attributes handle, and a folder handle needs
            // FILE_FLAG_BACKUP_SEMANTICS. Linux can set the time on a read handle.
            #[cfg(windows)]
            {
                use std::os::windows::fs::OpenOptionsExt;
                opts.write(true);
                opts.custom_flags(0x0200_0000);
            }
            #[cfg(not(windows))]
            {
                opts.read(true);
            }
            opts.open(&dir).unwrap()
        };
        folder
            .set_modified(std::time::SystemTime::UNIX_EPOCH)
            .unwrap();
        sweep_stale_temps();
        assert!(!dir.exists());
    }

    /// Set the encryption bit on the local and central headers of `name`.
    fn mark_zip_encrypted(bytes: &mut [u8], name: &[u8]) {
        let mut at = 0;
        while at + 30 < bytes.len() {
            if bytes[at..].starts_with(&[0x50, 0x4b, 0x03, 0x04]) {
                let name_len = u16::from_le_bytes([bytes[at + 26], bytes[at + 27]]) as usize;
                let start = at + 30;
                if bytes.get(start..start + name_len) == Some(name) {
                    bytes[at + 6] |= 1;
                }
            }
            if bytes[at..].starts_with(&[0x50, 0x4b, 0x01, 0x02]) && at + 46 < bytes.len() {
                let name_len = u16::from_le_bytes([bytes[at + 28], bytes[at + 29]]) as usize;
                let start = at + 46;
                if bytes.get(start..start + name_len) == Some(name) {
                    bytes[at + 8] |= 1;
                }
            }
            at += 1;
        }
    }

    #[test]
    fn dotdot_absolute_and_link_members_are_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("out");
        std::fs::create_dir(&dest).unwrap();

        let zip_path = tmp.path().join("bad.zip");
        std::fs::write(&zip_path, sample_zip("../escape.txt", b"no")).unwrap();
        let err = extract_member(&zip_path, "../escape.txt", &dest).unwrap_err();
        assert_eq!(err, ExtractError::UnsafeName);
        assert!(!tmp.path().join("escape.txt").exists());

        let abs = tmp.path().join("abs.zip");
        std::fs::write(&abs, sample_zip("/tmp/escape.txt", b"no")).unwrap();
        let err = extract_member(&abs, "/tmp/escape.txt", &dest).unwrap_err();
        assert_eq!(err, ExtractError::UnsafeName);

        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Symlink);
        header.set_path("link.txt").unwrap();
        header.set_link_name("/etc/passwd").unwrap();
        header.set_size(0);
        header.set_cksum();
        builder.append(&header, std::io::empty()).unwrap();
        let tar_path = tmp.path().join("link.tar");
        std::fs::write(&tar_path, builder.into_inner().unwrap()).unwrap();
        let err = extract_member(&tar_path, "link.txt", &dest).unwrap_err();
        assert_eq!(err, ExtractError::Link);
        assert!(!dest.join("link.txt").exists());
    }

    #[test]
    fn rar_is_refused_before_a_drag_starts() {
        let tmp = tempfile::tempdir().unwrap();
        let rar = tmp.path().join("pack.rar");
        std::fs::write(&rar, b"not really").unwrap();
        assert_eq!(refuse_drag(&rar), Some(ExtractError::Unsupported("rar")));
    }

    #[test]
    fn a_relative_destination_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let zip_path = tmp.path().join("pack.zip");
        std::fs::write(&zip_path, sample_zip("hello.txt", b"hello")).unwrap();
        let err = extract_member(&zip_path, "hello.txt", Path::new("relative")).unwrap_err();
        assert_eq!(err, ExtractError::NotAbsolute);
    }

    #[test]
    fn a_broken_7z_is_not_classified_as_encrypted() {
        let src = Path::new("tests/fixtures/hello.7z");
        let mut bytes = std::fs::read(src).unwrap();
        bytes.truncate(bytes.len() / 2);
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("broken.7z");
        std::fs::write(&path, bytes).unwrap();
        let dest = tmp.path().join("out");
        std::fs::create_dir(&dest).unwrap();
        let err = extract_member(&path, "hello.txt", &dest).unwrap_err();
        assert!(
            matches!(err, ExtractError::Broken(_)),
            "broken 7z classified as {err:?}"
        );
        assert_ne!(err, ExtractError::Encrypted);
    }

    #[test]
    fn a_folder_extract_rolls_back_files_created_by_this_call() {
        let tmp = tempfile::tempdir().unwrap();
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            let options = zip::write::SimpleFileOptions::default();
            zip.add_directory("docs/", options).unwrap();
            zip.start_file("docs/a.txt", options).unwrap();
            zip.write_all(b"aaa").unwrap();
            zip.start_file("docs/b.txt", options).unwrap();
            zip.write_all(b"bbb").unwrap();
            zip.finish().unwrap();
        }
        let zip_path = tmp.path().join("pack.zip");
        std::fs::write(&zip_path, cursor.into_inner()).unwrap();
        let dest = tmp.path().join("out");
        std::fs::create_dir(&dest).unwrap();
        std::fs::create_dir(dest.join("docs")).unwrap();
        std::fs::write(dest.join("docs/b.txt"), b"keep").unwrap();
        let err = extract_member(&zip_path, "docs", &dest).unwrap_err();
        assert!(matches!(err, ExtractError::Broken(_)), "{err:?}");
        assert!(!dest.join("docs/a.txt").exists(), "earlier file was left");
        assert_eq!(std::fs::read(dest.join("docs/b.txt")).unwrap(), b"keep");
        assert!(
            dest.join("docs").is_dir(),
            "pre-existing folder was removed"
        );
    }

    #[test]
    fn a_path_deeper_than_the_unpack_cap_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let deep: String = (0..UNPACK_MAX_DEPTH + 1)
            .map(|i| format!("d{i}"))
            .collect::<Vec<_>>()
            .join("/");
        let member = format!("{deep}/leaf.txt");
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file(&member, options).unwrap();
            zip.write_all(b"deep").unwrap();
            zip.finish().unwrap();
        }
        let zip_path = tmp.path().join("deep.zip");
        std::fs::write(&zip_path, cursor.into_inner()).unwrap();
        let dest = tmp.path().join("out");
        std::fs::create_dir(&dest).unwrap();
        let err = extract_member(&zip_path, &member, &dest).unwrap_err();
        assert!(matches!(err, ExtractError::Broken(_)), "{err:?}");
        assert!(!dest.join("d0").exists());
    }

    fn crc32_7z(bytes: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xedb8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    fn seven_z_with_next_header_size(size: u64) -> Vec<u8> {
        let mut bytes = vec![b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C, 0, 2];
        bytes.extend_from_slice(&[0u8; 4]);
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.extend_from_slice(&size.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        let sum = crc32_7z(&bytes[12..32]);
        bytes[8..12].copy_from_slice(&sum.to_le_bytes());
        bytes
    }

    #[test]
    fn extract_refuses_a_7z_with_an_oversized_header_before_opening() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("bomb.7z");
        std::fs::write(&path, seven_z_with_next_header_size(256 * 1024 * 1024)).unwrap();
        let dest = tmp.path().join("out");
        std::fs::create_dir(&dest).unwrap();
        let err = extract_member(&path, "hello.txt", &dest).unwrap_err();
        assert!(
            matches!(err, ExtractError::Broken(ref text) if text.contains("limit")),
            "{err:?}"
        );
        assert!(std::fs::read_dir(&dest).unwrap().next().is_none());
    }

    #[test]
    fn password_probe_refuses_a_7z_with_an_oversized_header() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("bomb.7z");
        std::fs::write(&path, seven_z_with_next_header_size(256 * 1024 * 1024)).unwrap();
        let err = member_encrypted(&path, "hello.txt").unwrap_err();
        assert!(
            matches!(err, ExtractError::Broken(ref text) if text.contains("limit")),
            "{err:?}"
        );
    }

    #[test]
    fn a_7z_cancel_during_the_member_read_leaves_no_partial_file() {
        let path = Path::new("tests/fixtures/chunked.7z");
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("out");
        std::fs::create_dir(&dest).unwrap();
        let whole = tmp.path().join("whole");
        std::fs::create_dir(&whole).unwrap();
        extract_member(path, "chunked.bin", &whole).unwrap();
        assert_eq!(
            std::fs::metadata(whole.join("chunked.bin")).unwrap().len(),
            24_576
        );
        let cancel = Arc::new(AtomicBool::new(false));
        TEST_CANCEL_AFTER_7Z_READ.with(|flag| flag.set(true));
        let err = extract_member_cancellable(path, "chunked.bin", &dest, cancel).unwrap_err();
        TEST_CANCEL_AFTER_7Z_READ.with(|flag| flag.set(false));
        assert!(
            matches!(err, ExtractError::Broken(ref text) if text.contains("cancelled")),
            "{err:?}"
        );
        assert!(
            std::fs::read_dir(&dest).unwrap().next().is_none(),
            "a cancel during the 7z read left a partial file"
        );
        assert!(!dest.join("chunked.bin").exists());
    }

    #[test]
    fn a_cancel_during_the_archive_read_is_a_cancel_error() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("pack.zip");
        std::fs::write(&path, sample_zip("hello.txt", b"hello")).unwrap();
        let dest = tmp.path().join("out");
        std::fs::create_dir(&dest).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        TEST_CANCEL_DURING_ARCHIVE_READ.with(|flag| flag.set(true));
        let err = extract_member_cancellable(&path, "hello.txt", &dest, cancel).unwrap_err();
        TEST_CANCEL_DURING_ARCHIVE_READ.with(|flag| flag.set(false));
        assert!(
            matches!(err, ExtractError::Broken(ref text) if text.contains("cancelled")),
            "{err:?}"
        );
        assert!(std::fs::read_dir(&dest).unwrap().next().is_none());
    }

    #[test]
    fn colon_reserved_and_control_names_are_refused_on_extract() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("out");
        std::fs::create_dir(&dest).unwrap();
        for name in ["file:stream", "CON", "NUL.txt", "bad\u{0001}.txt"] {
            let zip_path = tmp.path().join("bad.zip");
            std::fs::write(&zip_path, sample_zip(name, b"no")).unwrap();
            let err = extract_member(&zip_path, name, &dest).unwrap_err();
            assert_eq!(err, ExtractError::UnsafeName, "{name:?} -> {err:?}");
        }
    }
}
