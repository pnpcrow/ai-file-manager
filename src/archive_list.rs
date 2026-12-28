//! List the files inside an archive for the preview.
//!
//! Zip was already listed. tar, tar.gz, tgz, gzip, xz, tar.xz, txz, 7z,
//! bzip2, zstd, cabinet, and ISO 9660 are listed. rar stays unsupported.
//! xz is the pure-Rust decoder in [`crate::xz_decode`], on Linux and Windows.

use std::io::Read;
use std::path::Path;

/// Preview listings stop after this many members. A larger archive is not
/// walked to the end on the UI thread.
pub const MAX_MEMBERS: usize = 500;

/// Decompressed bytes a preview will hold. A gzip or zlib bomb past this is
/// [`ListError::Broken`], not a multi-megabyte allocation.
pub const MAX_UNCOMPRESSED: usize = 8 * 1024 * 1024;

/// One item in an archive preview. Directories end with `/` only when the
/// archive itself stored them that way; `is_dir` is what the preview shows.
/// `name` is the text stored in the archive, including a hostile `..`.
/// `store_name` is the relative name a later extract may write, or `None`
/// when that text is absolute or climbs out with `..`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub store_name: Option<String>,
}

/// Why a format is not listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListError {
    /// The bytes are not an archive this preview can read.
    Unsupported(&'static str),
    /// The xz decoder was not available.
    NoDecoder,
    /// A symlink, junction, or other name surrogate. The bytes were not read.
    Link,
    /// The file itself could not be opened. This is not a link.
    Unreadable(String),
    Broken(String),
}

impl std::fmt::Display for ListError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported(kind) => write!(f, "{kind} needs a decoder that is not linked"),
            Self::NoDecoder => write!(f, "xz needs a decoder that is not linked"),
            Self::Link => write!(f, "refused a link"),
            Self::Unreadable(err) | Self::Broken(err) => write!(f, "{err}"),
        }
    }
}

/// List `path` for the preview. The extension may be `gz` for both `.gz` and
/// `.tar.gz`; the file name decides.
pub fn list_path(path: &Path) -> Result<Vec<Listed>, ListError> {
    // A listing does not follow a link. The preview may follow one to show
    // bytes; this function is the gate that keeps a link archive unread.
    let bytes = match crate::fs_safe::read_capped(path, crate::fs_safe::PREVIEW_BINARY_LIMIT, false)
    {
        Ok(capped) if capped.truncated => {
            return Err(ListError::Unreadable(
                "archive is larger than the preview limit".into(),
            ))
        }
        Ok(capped) => capped.bytes,
        Err(crate::fs_safe::ReadError::Link { .. }) => return Err(ListError::Link),
        Err(err) => return Err(ListError::Unreadable(err.to_string())),
    };
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    list_named(name, &bytes)
}

pub fn list_named(name: &str, bytes: &[u8]) -> Result<Vec<Listed>, ListError> {
    // Extensions are compared without case. A single xz member keeps the
    // caller's spelling; only `.xz` is removed.
    let folded = name.to_ascii_lowercase();
    if folded.ends_with(".tar.gz") || folded.ends_with(".tgz") {
        return list_tar_gz(bytes);
    }
    if folded.ends_with(".tar") {
        return list_tar(bytes);
    }
    if folded.ends_with(".gz") {
        return list_gzip(bytes);
    }
    if folded.ends_with(".zip") {
        return list_zip(bytes);
    }
    if folded.ends_with(".7z") {
        return crate::archive_more::list_7z(bytes);
    }
    if folded.ends_with(".rar") {
        return Err(ListError::Unsupported("rar"));
    }
    if folded.ends_with(".tar.xz") || folded.ends_with(".txz") {
        return list_tar_xz(bytes);
    }
    if folded.ends_with(".xz") {
        return list_xz(name, bytes);
    }
    if folded.ends_with(".tar.bz2") || folded.ends_with(".tbz2") || folded.ends_with(".bz2") {
        return crate::archive_more::list_bzip2(&folded, bytes);
    }
    if folded.ends_with(".tar.zst") || folded.ends_with(".tzst") || folded.ends_with(".zst") {
        return crate::archive_more::list_zstd(&folded, bytes);
    }
    if folded.ends_with(".cab") {
        return crate::archive_more::list_cab(bytes);
    }
    if folded.ends_with(".iso") {
        return crate::archive_more::list_iso(bytes);
    }
    Err(ListError::Unsupported("archive"))
}

fn list_zip(bytes: &[u8]) -> Result<Vec<Listed>, ListError> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|err| ListError::Broken(err.to_string()))?;
    let mut listed = Vec::new();
    for index in 0..archive.len().min(MAX_MEMBERS) {
        let entry = archive
            .by_index_raw(index)
            .map_err(|err| ListError::Broken(err.to_string()))?;
        let name = entry.name().to_string();
        listed.push(Listed {
            store_name: safe_store_name(&name),
            name,
            is_dir: entry.is_dir(),
            size: entry.size(),
        });
    }
    Ok(listed)
}

pub(crate) fn list_tar_bytes(bytes: &[u8]) -> Result<Vec<Listed>, ListError> {
    list_tar(bytes)
}

fn list_tar(bytes: &[u8]) -> Result<Vec<Listed>, ListError> {
    let mut archive = tar::Archive::new(std::io::Cursor::new(bytes));
    let mut listed = Vec::new();
    let entries = archive
        .entries()
        .map_err(|err| ListError::Broken(err.to_string()))?;
    for entry in entries.take(MAX_MEMBERS) {
        let entry = entry.map_err(|err| ListError::Broken(err.to_string()))?;
        let name = entry
            .path()
            .map_err(|err| ListError::Broken(err.to_string()))?
            .to_string_lossy()
            .into_owned();
        let kind = entry.header().entry_type();
        listed.push(Listed {
            is_dir: kind.is_dir() || name.ends_with('/'),
            size: entry.size(),
            store_name: safe_store_name(&name),
            name,
        });
    }
    Ok(listed)
}

fn list_tar_gz(bytes: &[u8]) -> Result<Vec<Listed>, ListError> {
    let mut decoder = flate2::read::GzDecoder::new(bytes);
    let plain = read_limited(&mut decoder, MAX_UNCOMPRESSED)?;
    list_tar(&plain)
}

fn list_tar_xz(bytes: &[u8]) -> Result<Vec<Listed>, ListError> {
    let plain = decode_xz(bytes)?;
    list_tar(&plain)
}

fn xz_shown_name(name: &str) -> String {
    let end = name.len().saturating_sub(".xz".len());
    if name.is_char_boundary(end) && name[end..].eq_ignore_ascii_case(".xz") {
        name[..end].to_string()
    } else {
        "content".to_string()
    }
}

fn list_xz(name: &str, bytes: &[u8]) -> Result<Vec<Listed>, ListError> {
    let plain = decode_xz(bytes)?;
    let shown = xz_shown_name(name);
    Ok(vec![Listed {
        store_name: safe_store_name(&shown),
        name: shown,
        is_dir: false,
        size: plain.len() as u64,
    }])
}

fn decode_xz(bytes: &[u8]) -> Result<Vec<u8>, ListError> {
    let mut decoder = crate::xz_decode::XzDecoder::open(std::io::Cursor::new(bytes)).map_err(
        |err| match err {
            crate::xz_decode::XzError::NoDecoder => ListError::NoDecoder,
        },
    )?;
    read_limited(&mut decoder, MAX_UNCOMPRESSED)
}

fn list_gzip(bytes: &[u8]) -> Result<Vec<Listed>, ListError> {
    let name = gzip_name(bytes).unwrap_or_else(|| "content".to_string());
    let mut decoder = flate2::read::GzDecoder::new(bytes);
    let plain = read_limited(&mut decoder, MAX_UNCOMPRESSED)?;
    Ok(vec![Listed {
        store_name: safe_store_name(&name),
        name,
        is_dir: false,
        size: plain.len() as u64,
    }])
}

/// Read at most `max` bytes. One more byte is [`ListError::Broken`].
fn read_limited(reader: &mut impl Read, max: usize) -> Result<Vec<u8>, ListError> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|err| ListError::Broken(err.to_string()))?;
        if n == 0 {
            return Ok(out);
        }
        if out.len().saturating_add(n) > max {
            return Err(ListError::Broken(
                "uncompressed archive is over the preview limit".into(),
            ));
        }
        out.extend_from_slice(&buf[..n]);
    }
}

/// A relative archive member with no empty, `.`, or `..` component.
/// Each component also follows [`crate::fs_safe::leaf_name`]: `:`, control
/// characters, Windows reserved names, and a trailing space or dot are refused.
pub fn safe_store_name(name: &str) -> Option<String> {
    let name = name.trim_end_matches(['/', '\\']);
    if name.is_empty() || name.starts_with('/') || name.starts_with('\\') {
        return None;
    }
    if name.as_bytes().get(1) == Some(&b':') {
        return None;
    }
    let mut parts = Vec::new();
    for component in name.split(['/', '\\']) {
        if component == ".." || component.is_empty() {
            return None;
        }
        if component == "." {
            continue;
        }
        let leaf = crate::fs_safe::leaf_name(component).ok()?;
        parts.push(leaf);
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// Original file name from a gzip header, when the header stored one.
/// A short FEXTRA, FNAME, FCOMMENT, or FHCRC is `None`, not a panic.
fn gzip_name(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 10 || bytes[0] != 0x1f || bytes[1] != 0x8b {
        return None;
    }
    let flags = bytes[3];
    let mut offset = 10usize;
    if flags & 0x04 != 0 {
        if offset + 2 > bytes.len() {
            return None;
        }
        let extra = u16::from_le_bytes([bytes[offset], bytes[offset + 1]]) as usize;
        offset = offset.checked_add(2)?.checked_add(extra)?;
        if offset > bytes.len() {
            return None;
        }
    }
    let name = if flags & 0x08 != 0 {
        let (text, next) = c_string_field(bytes, offset)?;
        offset = next;
        Some(text)
    } else {
        None
    };
    if flags & 0x10 != 0 {
        let (_, next) = c_string_field(bytes, offset)?;
        offset = next;
    }
    if flags & 0x02 != 0 && offset + 2 > bytes.len() {
        return None;
    }
    name
}

/// A NUL-terminated field. `None` when the NUL is not inside `bytes`.
fn c_string_field(bytes: &[u8], offset: usize) -> Option<(String, usize)> {
    if offset >= bytes.len() {
        return None;
    }
    let end = bytes[offset..].iter().position(|byte| *byte == 0)?;
    let text = std::str::from_utf8(&bytes[offset..offset + end]).ok()?;
    Some((text.to_string(), offset + end + 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn a_tar_and_a_gzip_list_their_members() {
        let tar_bytes = sample_tar();
        let listed = list_named("notes.tar", &tar_bytes).unwrap();
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!(listed[0].name, "hello.txt");
        assert_eq!(listed[0].size, 5);
        assert!(!listed[0].is_dir);

        let gz = sample_tar_gz(&tar_bytes);
        let listed = list_named("notes.tar.gz", &gz).unwrap();
        assert_eq!(listed[0].name, "hello.txt");
        let listed = list_named("notes.tgz", &gz).unwrap();
        assert_eq!(listed[0].name, "hello.txt");

        let single = sample_gzip();
        let listed = list_named("notes.txt.gz", &single).unwrap();
        assert_eq!(listed[0].name, "notes.txt");
        assert_eq!(listed[0].size, 3);
    }

    #[test]
    fn other_archive_formats_are_not_pretended_to_be_empty() {
        let err = list_named("a.rar", b"not really").unwrap_err();
        assert_eq!(err, ListError::Unsupported("rar"));
    }

    #[cfg(unix)]
    fn xz_bytes(payload: &[u8]) -> Vec<u8> {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("in.bin");
        std::fs::write(&src, payload).unwrap();
        let output = std::process::Command::new("xz")
            .args(["-c", "-k"])
            .arg(&src)
            .output()
            .expect("xz");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    }

    #[cfg(unix)]
    #[test]
    fn an_xz_and_a_tar_xz_list_their_members() {
        let single = xz_bytes(b"hi");
        let listed = list_named("notes.txt.xz", &single).unwrap();
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!(listed[0].name, "notes.txt");
        assert_eq!(listed[0].size, 2);
        assert!(!listed[0].is_dir);

        let packed = xz_bytes(&sample_tar());
        let listed = list_named("notes.tar.xz", &packed).unwrap();
        assert_eq!(listed[0].name, "hello.txt");
        assert_eq!(listed[0].size, 5);
        let listed = list_named("notes.txz", &packed).unwrap();
        assert_eq!(listed[0].name, "hello.txt");
    }

    #[cfg(unix)]
    #[test]
    fn an_xz_name_keeps_its_letters_and_upper_extensions_list() {
        let single = xz_bytes(b"hi");
        let listed = list_named("Report.TXT.XZ", &single).unwrap();
        assert_eq!(listed[0].name, "Report.TXT");
        assert_eq!(listed[0].size, 2);

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("Report.TXT.XZ");
        std::fs::write(&path, &single).unwrap();
        let listed = list_path(&path).unwrap();
        assert_eq!(listed[0].name, "Report.TXT");

        let packed = xz_bytes(&sample_tar());
        let listed = list_named("Notes.TAR.XZ", &packed).unwrap();
        assert_eq!(listed[0].name, "hello.txt");
        let listed = list_named("Notes.TXZ", &packed).unwrap();
        assert_eq!(listed[0].name, "hello.txt");
    }

    #[cfg(unix)]
    #[test]
    fn an_xz_over_the_preview_limit_is_refused() {
        let payload = vec![0u8; MAX_UNCOMPRESSED + 1];
        let packed = xz_bytes(&payload);
        assert!(
            packed.len() < MAX_UNCOMPRESSED,
            "the compressed file should stay under the cap, got {}",
            packed.len()
        );
        let err = list_named("big.xz", &packed).unwrap_err();
        assert!(
            matches!(err, ListError::Broken(ref msg) if msg.contains("preview limit")),
            "{err}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_broken_xz_is_an_error() {
        let err = list_named("notes.xz", b"not really xz").unwrap_err();
        assert!(matches!(err, ListError::Broken(_)), "{err}");
    }

    #[test]
    fn a_missing_liblzma_says_there_is_no_decoder() {
        let _guard = crate::xz_decode::ForceNoDecoder::arm();
        for name in ["notes.xz", "notes.tar.xz", "notes.txz"] {
            let err = list_named(name, b"not really xz").unwrap_err();
            assert_eq!(err, ListError::NoDecoder, "{name}");
        }
        let texts: Vec<_> = crate::config::Language::all()
            .iter()
            .map(|lang| {
                crate::i18n::I18n::new(*lang)
                    .preview_xz_no_decoder()
                    .to_string()
            })
            .collect();
        assert_eq!(texts.len(), 6);
        for text in &texts {
            assert!(!text.trim().is_empty(), "{texts:?}");
        }
        for (i, text) in texts.iter().enumerate() {
            for other in &texts[i + 1..] {
                assert_ne!(text, other, "{texts:?}");
            }
        }
    }

    #[test]
    fn a_fixture_xz_and_tar_xz_list_on_every_platform() {
        let single = include_bytes!("../tests/fixtures/hi.xz");
        let listed = list_named("notes.txt.xz", single).unwrap();
        assert_eq!(listed.len(), 1, "{listed:?}");
        assert_eq!(listed[0].name, "notes.txt");
        assert_eq!(listed[0].size, 2);

        let packed = include_bytes!("../tests/fixtures/hello.tar.xz");
        let listed = list_named("notes.tar.xz", packed).unwrap();
        assert_eq!(listed[0].name, "hello.txt");
        assert_eq!(listed[0].size, 5);
        let listed = list_named("notes.txz", packed).unwrap();
        assert_eq!(listed[0].name, "hello.txt");
    }

    #[test]
    fn a_symlink_archive_is_not_opened() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real.tar");
        std::fs::write(&real, sample_tar()).unwrap();
        let link = tmp.path().join("link.tar");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::os::unix::fs::symlink(&real, &link).unwrap();
            let err = list_path(&link).unwrap_err();
            assert!(matches!(err, ListError::Link), "{err}");
            if unsafe { libc::geteuid() } != 0 {
                let locked = tmp.path().join("locked");
                std::fs::create_dir(&locked).unwrap();
                let plain = locked.join("plain.zip");
                std::fs::write(&plain, b"PK").unwrap();
                let mut perms = std::fs::metadata(&locked).unwrap().permissions();
                perms.set_mode(0o000);
                std::fs::set_permissions(&locked, perms).unwrap();
                let err = list_path(&plain);
                let mut perms = std::fs::metadata(&locked).unwrap().permissions();
                perms.set_mode(0o755);
                std::fs::set_permissions(&locked, perms).unwrap();
                let err = err.unwrap_err();
                assert!(
                    matches!(err, ListError::Unreadable(_)),
                    "an open error was stored as a link: {err}"
                );
            }
        }
        let missing = list_path(tmp.path().join("missing.zip").as_path()).unwrap_err();
        assert!(
            matches!(missing, ListError::Unreadable(_)),
            "a missing file was not an unreadable file: {missing}"
        );
        let _ = link;
    }

    fn sample_tar() -> Vec<u8> {
        let mut builder = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_path("hello.txt").unwrap();
        header.set_size(5);
        header.set_cksum();
        builder.append(&header, &b"hello"[..]).unwrap();
        builder.into_inner().unwrap()
    }

    fn sample_tar_gz(tar_bytes: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(tar_bytes).unwrap();
        encoder.finish().unwrap()
    }

    #[test]
    fn a_short_gzip_extra_field_does_not_panic() {
        let mut bytes = vec![0x1f, 0x8b, 8, 0x04 | 0x08, 0, 0, 0, 0, 0, 255];
        bytes.extend_from_slice(&1012u16.to_le_bytes());
        bytes.push(b'x');
        assert_eq!(bytes.len(), 13);
        assert!(gzip_name(&bytes).is_none());
        let err = list_named("notes.txt.gz", &bytes).unwrap_err();
        assert!(matches!(err, ListError::Broken(_)), "{err}");
    }

    #[test]
    fn a_truncated_name_comment_or_crc_is_not_a_name() {
        let mut name_only = vec![0x1f, 0x8b, 8, 0x08, 0, 0, 0, 0, 0, 0];
        assert!(gzip_name(&name_only).is_none(), "FNAME without a NUL");
        name_only.extend_from_slice(b"notes.txt\0");
        assert_eq!(gzip_name(&name_only).as_deref(), Some("notes.txt"));

        let mut comment = name_only.clone();
        comment[3] |= 0x10;
        assert!(gzip_name(&comment).is_none(), "FCOMMENT without a NUL");
        comment.extend_from_slice(b"hi\0");
        assert_eq!(gzip_name(&comment).as_deref(), Some("notes.txt"));

        let mut crc = name_only.clone();
        crc[3] |= 0x02;
        assert!(gzip_name(&crc).is_none(), "FHCRC shorter than two bytes");
        crc.extend_from_slice(&[0, 0]);
        assert_eq!(gzip_name(&crc).as_deref(), Some("notes.txt"));
    }

    #[test]
    fn a_gzip_bomb_is_refused_instead_of_expanded() {
        let bomb = gzip_zeros(MAX_UNCOMPRESSED + 1);
        assert!(
            bomb.len() < MAX_UNCOMPRESSED / 8,
            "the bomb was not compressed"
        );
        let err = list_named("bomb.gz", &bomb).unwrap_err();
        assert!(matches!(err, ListError::Broken(_)), "{err}");
        let err = list_named("bomb.tar.gz", &bomb).unwrap_err();
        assert!(matches!(err, ListError::Broken(_)), "{err}");
    }

    #[test]
    fn listing_stops_at_five_hundred_members() {
        let mut builder = tar::Builder::new(Vec::new());
        for index in 0..MAX_MEMBERS + 1 {
            let mut header = tar::Header::new_gnu();
            header.set_path(format!("f{index}")).unwrap();
            header.set_size(0);
            header.set_cksum();
            builder.append(&header, std::io::empty()).unwrap();
        }
        let bytes = builder.into_inner().unwrap();
        let listed = list_named("many.tar", &bytes).unwrap();
        assert_eq!(listed.len(), MAX_MEMBERS);
    }

    #[test]
    fn a_hostile_member_name_is_shown_and_not_stored() {
        let mut bytes = Vec::new();
        for path in ["../etc/passwd", "/tmp/x", "ok.txt"] {
            bytes.extend_from_slice(&tar_header(path));
        }
        bytes.extend_from_slice(&[0u8; 1024]);
        let listed = list_named("names.tar", &bytes).unwrap();
        assert_eq!(listed[0].name, "../etc/passwd");
        assert_eq!(listed[0].store_name, None);
        assert_eq!(listed[1].name, "/tmp/x");
        assert_eq!(listed[1].store_name, None);
        assert_eq!(listed[2].store_name.as_deref(), Some("ok.txt"));
        assert_eq!(safe_store_name("a/../../b"), None);
        assert_eq!(safe_store_name("a/./b").as_deref(), Some("a/b"));
        assert_eq!(safe_store_name("file:stream"), None);
        assert_eq!(safe_store_name("CON"), None);
        assert_eq!(safe_store_name("NUL.txt"), None);
        assert_eq!(safe_store_name("ok\u{0001}.txt"), None);
        assert_eq!(safe_store_name("ok\0bad.txt"), None);
        assert_eq!(safe_store_name("trail."), None);
        assert_eq!(safe_store_name("trail "), None);
    }

    #[test]
    fn a_nul_or_ads_name_is_listed_and_not_stored() {
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("file:stream", options).unwrap();
            zip.start_file("ok\0bad.txt", options).unwrap();
            zip.start_file("CON", options).unwrap();
            zip.start_file("NUL.txt", options).unwrap();
            zip.start_file("plain.txt", options).unwrap();
            zip.finish().unwrap();
        }
        let listed = list_named("names.zip", &cursor.into_inner()).unwrap();
        let stored: Vec<_> = listed
            .iter()
            .map(|item| (item.name.as_str(), item.store_name.as_deref()))
            .collect();
        assert!(
            stored
                .iter()
                .any(|(name, store)| *name == "file:stream" && store.is_none()),
            "{stored:?}"
        );
        assert!(
            stored
                .iter()
                .any(|(name, store)| name.contains('\0') && store.is_none()),
            "{stored:?}"
        );
        assert!(
            stored
                .iter()
                .any(|(name, store)| *name == "CON" && store.is_none()),
            "{stored:?}"
        );
        assert!(
            stored
                .iter()
                .any(|(name, store)| *name == "NUL.txt" && store.is_none()),
            "{stored:?}"
        );
        assert!(
            stored
                .iter()
                .any(|(name, store)| *name == "plain.txt" && *store == Some("plain.txt")),
            "{stored:?}"
        );
    }

    fn tar_header(name: &str) -> [u8; 512] {
        let mut block = [0u8; 512];
        let bytes = name.as_bytes();
        block[..bytes.len()].copy_from_slice(bytes);
        block[100..107].copy_from_slice(b"0000644");
        block[108..115].copy_from_slice(b"0000000");
        block[116..123].copy_from_slice(b"0000000");
        block[124..135].copy_from_slice(b"00000000000");
        block[136..147].copy_from_slice(b"00000000000");
        block[148..156].fill(b' ');
        block[156] = b'0';
        let sum: u32 = block.iter().map(|byte| u32::from(*byte)).sum();
        let text = format!("{sum:06o}\0 ");
        block[148..156].copy_from_slice(text.as_bytes());
        block
    }

    fn gzip_zeros(len: usize) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(&vec![0u8; len]).unwrap();
        encoder.finish().unwrap()
    }

    fn sample_gzip() -> Vec<u8> {
        let mut encoder = flate2::GzBuilder::new()
            .filename("notes.txt")
            .write(Vec::new(), flate2::Compression::fast());
        encoder.write_all(b"abc").unwrap();
        encoder.finish().unwrap()
    }
}
