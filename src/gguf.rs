//! Checks for a GGUF file the user added or pointed at.
//!
//! Pinned catalog downloads are checked by size and SHA-256. A file the user
//! chooses has no pin, so this reads the header before `llama-server` is asked
//! to load it. The pinned llama.cpp build (`b11945`) accepts GGUF versions 2
//! and 3 and rejects version 1, version 0, and anything newer than 3.

use std::io::Read;
use std::path::{Component, Path};

/// First four bytes of every GGUF file.
pub const MAGIC: &[u8; 4] = b"GGUF";
/// Magic, version, tensor count, and metadata count.
pub const MIN_HEADER: u64 = 24;
/// Versions this app will hand to the pinned `llama-server`.
pub const SUPPORTED_VERSIONS: [u32; 2] = [2, 3];

/// Why a user GGUF file was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GgufError {
    NotAbsolute,
    BadPath,
    NotRegular,
    Empty,
    Truncated,
    BadMagic,
    UnsupportedVersion(u32),
    Unreadable(String),
}

impl GgufError {
    pub fn message(&self) -> String {
        match self {
            Self::NotAbsolute => "the model must be a full path to a .gguf file".into(),
            Self::BadPath => "the model path is not a usable file path".into(),
            Self::NotRegular => {
                "the model must be a regular file, not a folder, link, or special file".into()
            }
            Self::Empty => "the model file is empty".into(),
            Self::Truncated => "the GGUF header is truncated".into(),
            Self::BadMagic => "the file is not a GGUF model".into(),
            Self::UnsupportedVersion(v) => {
                format!("GGUF version {v} is not supported (need version 2 or 3)")
            }
            Self::Unreadable(why) => why.clone(),
        }
    }
}

/// A 24-byte GGUF header with no tensors and no metadata. Tests use this so a
/// fixture is a real header without shipping a model.
pub fn minimal_header(version: u32) -> [u8; 24] {
    let mut out = [0u8; 24];
    out[..4].copy_from_slice(MAGIC);
    out[4..8].copy_from_slice(&version.to_le_bytes());
    out
}

/// A version 3 header followed by `payload`, so a test file stays a usable
/// GGUF while its size and bytes can still change.
pub fn with_payload(payload: &[u8]) -> Vec<u8> {
    let mut out = minimal_header(3).to_vec();
    out.extend_from_slice(payload);
    out
}

fn path_is_usable(path: &Path) -> bool {
    if path.as_os_str().is_empty() {
        return false;
    }
    let mut saw_name = false;
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => {}
            Component::CurDir | Component::ParentDir => return false,
            Component::Normal(name) => {
                if name.is_empty() {
                    return false;
                }
                saw_name = true;
            }
        }
    }
    saw_name
}

/// Opens `path` without following a link and checks the GGUF header.
pub fn check_user_file(path: &Path) -> Result<(), GgufError> {
    if !path.is_absolute() {
        return Err(GgufError::NotAbsolute);
    }
    if !path_is_usable(path) {
        return Err(GgufError::BadPath);
    }
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("gguf"))
    {
        return Err(GgufError::BadPath);
    }
    let mut file = crate::fs_safe::open_regular(path, false).map_err(|why| {
        if why.contains("refused a link")
            || why.contains("refused a special")
            || why.contains("not a file")
            || why.contains("reparse")
        {
            GgufError::NotRegular
        } else {
            GgufError::Unreadable(why)
        }
    })?;
    let len = file
        .metadata()
        .map_err(|err| GgufError::Unreadable(err.to_string()))?
        .len();
    if len == 0 {
        return Err(GgufError::Empty);
    }
    if len < MIN_HEADER {
        return Err(GgufError::Truncated);
    }
    let mut header = [0u8; 24];
    file.read_exact(&mut header)
        .map_err(|_| GgufError::Truncated)?;
    if &header[..4] != MAGIC {
        return Err(GgufError::BadMagic);
    }
    let version = u32::from_le_bytes(header[4..8].try_into().unwrap());
    if !SUPPORTED_VERSIONS.contains(&version) {
        return Err(GgufError::UnsupportedVersion(version));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn write_header(path: &Path, bytes: &[u8]) {
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn a_normal_gguf_header_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ok.gguf");
        write_header(&path, &minimal_header(3));
        check_user_file(&path).unwrap();
        write_header(&path, &minimal_header(2));
        check_user_file(&path).unwrap();
    }

    #[test]
    fn bad_user_gguf_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("folder.gguf");
        fs::create_dir(&folder).unwrap();
        assert_eq!(check_user_file(&folder), Err(GgufError::NotRegular));

        let empty = dir.path().join("empty.gguf");
        write_header(&empty, b"");
        assert_eq!(check_user_file(&empty), Err(GgufError::Empty));

        let magic = dir.path().join("magic.gguf");
        let mut bad = minimal_header(3);
        bad[..4].copy_from_slice(b"GGML");
        write_header(&magic, &bad);
        assert_eq!(check_user_file(&magic), Err(GgufError::BadMagic));

        let version = dir.path().join("version.gguf");
        write_header(&version, &minimal_header(1));
        assert_eq!(
            check_user_file(&version),
            Err(GgufError::UnsupportedVersion(1))
        );
        write_header(&version, &minimal_header(4));
        assert_eq!(
            check_user_file(&version),
            Err(GgufError::UnsupportedVersion(4))
        );

        let short = dir.path().join("short.gguf");
        write_header(&short, b"GGUF\x03\x00\x00\x00");
        assert_eq!(check_user_file(&short), Err(GgufError::Truncated));

        assert_eq!(
            check_user_file(Path::new("relative.gguf")),
            Err(GgufError::NotAbsolute)
        );
        let dotted = dir.path().join("sub").join("..").join("ok.gguf");
        assert_eq!(check_user_file(&dotted), Err(GgufError::BadPath));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_or_fifo_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real.gguf");
        write_header(&real, &minimal_header(3));
        let link = dir.path().join("link.gguf");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert_eq!(check_user_file(&link), Err(GgufError::NotRegular));

        let fifo = dir.path().join("pipe.gguf");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(status.success(), "mkfifo");
        assert_eq!(check_user_file(&fifo), Err(GgufError::NotRegular));
    }
}
