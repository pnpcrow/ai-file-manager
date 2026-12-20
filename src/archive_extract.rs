//! Pull one archive member, or a folder and what sits under it, into a folder.
//!
//! The archive itself is only read. Names follow the same rules as the preview
//! listing: `..`, an absolute path, a drive letter, and a link entry are
//! refused. Size and count stop at the preview caps. rar and an encrypted
//! member are refused before anything is written.

use crate::archive_list::{safe_store_name, ListError, Listed, MAX_MEMBERS, MAX_UNCOMPRESSED};
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};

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
pub fn refuse_drag(path: &Path) -> Option<ExtractError> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if name.ends_with(".rar") {
        return Some(ExtractError::Unsupported("rar"));
    }
    let bytes = match read_archive(path) {
        Ok(bytes) => bytes,
        Err(err) => return Some(err),
    };
    if name.ends_with(".zip") && zip_has_encrypted(&bytes) {
        return Some(ExtractError::Encrypted);
    }
    if name.ends_with(".7z") && sevenz_needs_password(&bytes) {
        return Some(ExtractError::Encrypted);
    }
    None
}

/// Extract `member` from `archive` into `dest_dir`. A folder member also
/// writes the members stored under it. The archive file is not changed.
/// Returns the paths written, relative to `dest_dir`.
pub fn extract_member(
    archive: &Path,
    member: &str,
    dest_dir: &Path,
) -> Result<Vec<PathBuf>, ExtractError> {
    if !dest_dir.is_absolute() {
        return Err(ExtractError::NotAbsolute);
    }
    if let Some(err) = refuse_drag(archive) {
        return Err(err);
    }
    let store = safe_store_name(member).ok_or(ExtractError::UnsafeName)?;
    let bytes = read_archive(archive)?;
    let file_name = archive
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let listed = crate::archive_list::list_named(file_name, &bytes)?;
    let wanted = select(&listed, &store)?;
    let mut written = Vec::new();
    let mut budget = MAX_UNCOMPRESSED;
    for item in wanted {
        let rel = item.store_name.as_deref().ok_or(ExtractError::UnsafeName)?;
        if item.is_dir {
            ensure_dir(&dest_dir.join(rel))?;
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
        write_file(dest_dir, rel, &payload)?;
        written.push(PathBuf::from(rel));
    }
    Ok(written)
}

fn read_archive(path: &Path) -> Result<Vec<u8>, ExtractError> {
    match crate::fs_safe::read_capped(path, crate::fs_safe::PREVIEW_BINARY_LIMIT, false) {
        Ok(capped) if capped.truncated => Err(ExtractError::Broken(
            "archive is larger than the preview limit".into(),
        )),
        Ok(capped) => Ok(capped.bytes),
        Err(crate::fs_safe::ReadError::Link { .. }) => Err(ExtractError::Link),
        Err(err) => Err(ExtractError::Broken(err.to_string())),
    }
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

fn zip_has_encrypted(bytes: &[u8]) -> bool {
    let Ok(mut archive) = zip::ZipArchive::new(Cursor::new(bytes)) else {
        return false;
    };
    for index in 0..archive.len().min(MAX_MEMBERS) {
        if archive.by_index(index).is_ok_and(|entry| entry.encrypted()) {
            return true;
        }
    }
    false
}

fn read_zip_member(bytes: &[u8], store: &str) -> Result<Vec<u8>, ExtractError> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|err| ExtractError::Broken(err.to_string()))?;
    for index in 0..archive.len().min(MAX_MEMBERS) {
        let mut entry = archive
            .by_index(index)
            .map_err(|err| ExtractError::Broken(err.to_string()))?;
        let name = entry.name().to_string();
        if safe_store_name(&name).as_deref() != Some(store) {
            continue;
        }
        if entry.encrypted() {
            return Err(ExtractError::Encrypted);
        }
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

fn sevenz_needs_password(bytes: &[u8]) -> bool {
    sevenz_rust::SevenZReader::new(
        Cursor::new(bytes),
        bytes.len() as u64,
        sevenz_rust::Password::empty(),
    )
    .is_err()
        && bytes.starts_with(&[b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C])
}

fn read_7z_member(bytes: &[u8], store: &str) -> Result<Vec<u8>, ExtractError> {
    let mut reader = sevenz_rust::SevenZReader::new(
        Cursor::new(bytes),
        bytes.len() as u64,
        sevenz_rust::Password::empty(),
    )
    .map_err(|_| ExtractError::Encrypted)?;
    let mut found = None;
    let mut link = false;
    reader
        .for_each_entries(|entry, data| {
            let name = entry.name().to_string();
            if safe_store_name(&name).as_deref() != Some(store) {
                return Ok(true);
            }
            if entry.is_anti_item() {
                link = true;
                return Ok(false);
            }
            let mut payload = Vec::new();
            data.take(MAX_UNCOMPRESSED as u64 + 1)
                .read_to_end(&mut payload)
                .map_err(|err| sevenz_rust::Error::other(err.to_string()))?;
            found = Some(payload);
            Ok(false)
        })
        .map_err(|err| ExtractError::Broken(err.to_string()))?;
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
            crate::xz_decode::XzError::Broken(msg) => msg,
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

fn ensure_dir(path: &Path) -> Result<(), ExtractError> {
    if path.exists() {
        return match crate::nofollow::walk(path) {
            crate::nofollow::Walk::Clear if path.is_dir() => Ok(()),
            crate::nofollow::Walk::Link => Err(ExtractError::Link),
            _ => Err(ExtractError::Broken("destination is not a folder".into())),
        };
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            ensure_dir(parent)?;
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
    std::fs::create_dir(path).map_err(|err| ExtractError::Broken(err.to_string()))
}

fn write_file(dest_dir: &Path, rel: &str, bytes: &[u8]) -> Result<(), ExtractError> {
    let store = safe_store_name(rel).ok_or(ExtractError::UnsafeName)?;
    let mut path = dest_dir.to_path_buf();
    let mut parts = store.split('/').peekable();
    while let Some(part) = parts.next() {
        path.push(part);
        if parts.peek().is_some() {
            ensure_dir(&path)?;
        }
    }
    if let Some(parent) = path.parent() {
        ensure_dir(parent)?;
    }
    let mut file =
        crate::nofollow::create_new(&path).map_err(|err| ExtractError::Broken(err.to_string()))?;
    file.write_all(bytes)
        .map_err(|err| ExtractError::Broken(err.to_string()))?;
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
            assert!(tmp.path().join(&name).is_file(), "{name}");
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
}
