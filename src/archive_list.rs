//! List the files inside an archive for the preview.
//!
//! Zip was already listed. tar, tar.gz, tgz, and a single gzip member are
//! listed with the crates already linked. 7z, rar, xz, bz2, zst, cab, and iso
//! need a decoder this binary does not link, so the preview says so instead of
//! pretending the archive is empty.

use std::io::Read;
use std::path::Path;

/// One item in an archive preview. Directories end with `/` only when the
/// archive itself stored them that way; `is_dir` is what the preview shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

/// Why a format is not listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListError {
    /// The bytes are not an archive this preview can read.
    Unsupported(&'static str),
    /// The archive is a link, or it could not be read without following one.
    Read(String),
    Broken(String),
}

impl std::fmt::Display for ListError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported(kind) => write!(f, "{kind} needs a decoder that is not linked"),
            Self::Read(err) | Self::Broken(err) => write!(f, "{err}"),
        }
    }
}

/// List `path` for the preview. The extension may be `gz` for both `.gz` and
/// `.tar.gz`; the file name decides.
pub fn list_path(path: &Path) -> Result<Vec<Listed>, ListError> {
    let bytes = crate::nofollow::read(path).map_err(|err| ListError::Read(err.to_string()))?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    list_named(&name, &bytes)
}

pub fn list_named(name: &str, bytes: &[u8]) -> Result<Vec<Listed>, ListError> {
    let name = name.to_ascii_lowercase();
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        return list_tar_gz(bytes);
    }
    if name.ends_with(".tar") {
        return list_tar(bytes);
    }
    if name.ends_with(".gz") {
        return list_gzip(bytes);
    }
    if name.ends_with(".zip") {
        return list_zip(bytes);
    }
    if name.ends_with(".7z") {
        return Err(ListError::Unsupported("7z"));
    }
    if name.ends_with(".rar") {
        return Err(ListError::Unsupported("rar"));
    }
    if name.ends_with(".xz") || name.ends_with(".txz") {
        return Err(ListError::Unsupported("xz"));
    }
    if name.ends_with(".bz2") || name.ends_with(".tbz2") {
        return Err(ListError::Unsupported("bz2"));
    }
    if name.ends_with(".zst") || name.ends_with(".tzst") {
        return Err(ListError::Unsupported("zst"));
    }
    if name.ends_with(".cab") {
        return Err(ListError::Unsupported("cab"));
    }
    if name.ends_with(".iso") {
        return Err(ListError::Unsupported("iso"));
    }
    Err(ListError::Unsupported("archive"))
}

fn list_zip(bytes: &[u8]) -> Result<Vec<Listed>, ListError> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))
        .map_err(|err| ListError::Broken(err.to_string()))?;
    let mut listed = Vec::new();
    for index in 0..archive.len().min(500) {
        let entry = archive
            .by_index(index)
            .map_err(|err| ListError::Broken(err.to_string()))?;
        listed.push(Listed {
            name: entry.name().to_string(),
            is_dir: entry.is_dir(),
            size: entry.size(),
        });
    }
    Ok(listed)
}

fn list_tar(bytes: &[u8]) -> Result<Vec<Listed>, ListError> {
    let mut archive = tar::Archive::new(std::io::Cursor::new(bytes));
    let mut listed = Vec::new();
    let entries = archive
        .entries()
        .map_err(|err| ListError::Broken(err.to_string()))?;
    for entry in entries.take(500) {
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
            name,
        });
    }
    Ok(listed)
}

fn list_tar_gz(bytes: &[u8]) -> Result<Vec<Listed>, ListError> {
    let decoder = flate2::read::GzDecoder::new(bytes);
    let mut plain = Vec::new();
    let mut decoder = decoder;
    decoder
        .read_to_end(&mut plain)
        .map_err(|err| ListError::Broken(err.to_string()))?;
    list_tar(&plain)
}

fn list_gzip(bytes: &[u8]) -> Result<Vec<Listed>, ListError> {
    let name = gzip_name(bytes).unwrap_or_else(|| "content".to_string());
    let mut decoder = flate2::read::GzDecoder::new(bytes);
    let mut plain = Vec::new();
    decoder
        .read_to_end(&mut plain)
        .map_err(|err| ListError::Broken(err.to_string()))?;
    Ok(vec![Listed {
        name,
        is_dir: false,
        size: plain.len() as u64,
    }])
}

/// Original file name from a gzip header, when the header stored one.
fn gzip_name(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 10 || bytes[0] != 0x1f || bytes[1] != 0x8b {
        return None;
    }
    let flags = bytes[3];
    if flags & 0x08 == 0 {
        return None;
    }
    let mut offset = 10;
    if flags & 0x04 != 0 {
        if offset + 2 > bytes.len() {
            return None;
        }
        let extra = u16::from_le_bytes([bytes[offset], bytes[offset + 1]]) as usize;
        offset += 2 + extra;
    }
    let end = bytes[offset..].iter().position(|byte| *byte == 0)?;
    let name = std::str::from_utf8(&bytes[offset..offset + end]).ok()?;
    Some(name.to_string())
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
        for (name, kind) in [
            ("a.7z", "7z"),
            ("a.rar", "rar"),
            ("a.xz", "xz"),
            ("a.bz2", "bz2"),
            ("a.zst", "zst"),
            ("a.cab", "cab"),
            ("a.iso", "iso"),
        ] {
            let err = list_named(name, b"not really").unwrap_err();
            assert_eq!(err, ListError::Unsupported(kind), "{name}");
        }
    }

    #[test]
    fn a_symlink_archive_is_not_opened() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real.tar");
        std::fs::write(&real, sample_tar()).unwrap();
        let link = tmp.path().join("link.tar");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&real, &link).unwrap();
            let err = list_path(&link).unwrap_err();
            assert!(matches!(err, ListError::Read(_)), "{err}");
        }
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

    fn sample_gzip() -> Vec<u8> {
        let mut encoder = flate2::GzBuilder::new()
            .filename("notes.txt")
            .write(Vec::new(), flate2::Compression::fast());
        encoder.write_all(b"abc").unwrap();
        encoder.finish().unwrap()
    }
}
