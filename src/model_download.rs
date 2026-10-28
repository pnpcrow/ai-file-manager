//! Verified model downloads.
//!
//! Every catalog download is pinned to an expected byte size and SHA-256 digest.
//! Bytes are hashed while they stream to a freshly created temporary file with a random
//! name in the target directory; the temporary file is only renamed onto the target when
//! both the size and the digest match. Because the temporary file is created exclusively
//! (`O_EXCL`) and the final step is a rename, pre-planted symlinks or hard links are never
//! written through, and the target always ends up as a new regular file.
//!
//! File names that come from a catalog (or, later, from a model) must pass
//! [`safe_child_path`] before they are joined onto a directory.

use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;
use unicode_general_category::{get_general_category, GeneralCategory};
use unicode_normalization::UnicodeNormalization;

/// Buffer size for hashing files that are already on disk.
const HASH_BUF_SIZE: usize = 1024 * 1024;
/// Buffer size for streaming a download to disk.
const DOWNLOAD_BUF_SIZE: usize = 64 * 1024;
/// Longest file name accepted, in bytes (NTFS/ext4 limit).
const MAX_FILE_NAME_BYTES: usize = 255;
/// Prefix and suffix of the temporary files downloads are written to.
pub const TEMP_PREFIX: &str = ".aifm-dl-";
pub const TEMP_SUFFIX: &str = ".part";

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// Applies to each read, not to the whole transfer, so slow links can finish large files.
const READ_TIMEOUT: Duration = Duration::from_secs(60);

/// The size and digest a downloaded file must have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExpectedFile<'a> {
    pub size: u64,
    /// Lowercase or uppercase hex SHA-256 digest (64 characters).
    pub sha256_hex: &'a str,
}

/// Shared progress counters and the cancel flag of a running download.
pub struct DownloadProgress<'a> {
    pub downloaded_bytes: &'a AtomicU64,
    pub total_bytes: &'a AtomicU64,
    pub cancel_flag: &'a AtomicBool,
    /// Called after every chunk, e.g. to request a UI repaint.
    pub on_chunk: &'a (dyn Fn() + Sync),
}

/// Device names Windows reserves regardless of extension (`NUL.txt` is still `NUL`).
const WINDOWS_RESERVED_NAMES: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];

/// `COM0`–`COM9`, `LPT0`–`LPT9`, including the superscript digits `¹ ² ³` Windows also maps.
fn is_reserved_port_name(stem_upper: &str) -> bool {
    let rest = stem_upper
        .strip_prefix("COM")
        .or_else(|| stem_upper.strip_prefix("LPT"));
    let Some(rest) = rest else {
        return false;
    };
    let mut chars = rest.chars();
    matches!(
        (chars.next(), chars.next()),
        (Some('0'..='9' | '¹' | '²' | '³'), None)
    )
}

/// True for an 8.3 short-name alias such as `PROGRA~1` or `MODEL~12.GGU`, which Windows
/// may resolve to a different, existing long name.
fn looks_like_short_name(name: &str) -> bool {
    let chars: Vec<char> = name.chars().collect();
    chars
        .windows(2)
        .any(|w| w[0] == '~' && w[1].is_ascii_digit())
}

/// Returns the NFC form of `name` if it is a single plain file name that is safe on
/// Windows, macOS and Linux.
///
/// The name is NFC-normalized first and every check runs on the normalized form. Rejects
/// empty names, `.`/`..`, path separators (`/`, `\`), drive or stream colons (`C:`, `a:b`),
/// absolute and UNC paths, control characters, Unicode format characters (`U+202E`,
/// `U+200B`, ...), characters Windows forbids (`<>"|?*`), trailing dots or spaces, Windows
/// device names with any extension (`CON`, `NUL.txt`, `COM¹`, `CONIN$`, ...), 8.3
/// short-name aliases (`~1`) and names longer than 255 bytes.
pub fn normalize_file_name(name: &str) -> Result<String, String> {
    let name: String = name.nfc().collect();
    if name.is_empty() {
        return Err("File name is empty".to_string());
    }
    if name.len() > MAX_FILE_NAME_BYTES {
        return Err(format!(
            "File name is longer than {} bytes",
            MAX_FILE_NAME_BYTES
        ));
    }
    if let Some(c) = name.chars().find(|&c| {
        matches!(c, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')
            || c.is_control()
            || get_general_category(c) == GeneralCategory::Format
    }) {
        return Err(format!(
            "File name contains a forbidden character U+{:04X}",
            c as u32
        ));
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err("File name must not end with a dot or a space".to_string());
    }
    let mut components = Path::new(&name).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(only)), None) if only == name.as_str() => {}
        _ => return Err("File name must be a single path component".to_string()),
    }
    let stem = name.split('.').next().unwrap_or("").trim_end();
    let stem_upper = stem.to_uppercase();
    if WINDOWS_RESERVED_NAMES.contains(&stem_upper.as_str()) || is_reserved_port_name(&stem_upper) {
        return Err(format!("File name uses a reserved device name ({})", stem));
    }
    if looks_like_short_name(&name) {
        return Err("File name looks like an 8.3 short name (~digit)".to_string());
    }
    Ok(name)
}

/// Checks a file name; see [`normalize_file_name`].
pub fn validate_file_name(name: &str) -> Result<(), String> {
    normalize_file_name(name).map(|_| ())
}

/// Joins the NFC form of `name` onto `base` only if the result stays directly inside `base`.
///
/// `base` must exist. Besides [`normalize_file_name`], this canonicalizes `base` and refuses
/// an existing symlink at the target. The returned path is absolute and, on Windows, free
/// of the `\\?\` prefix (via `dunce`), so it can be shown to users and stored in config.
pub fn safe_child_path(base: &Path, name: &str) -> Result<PathBuf, String> {
    let name = normalize_file_name(name)?;
    let canonical_base = dunce::canonicalize(base)
        .map_err(|e| format!("Cannot resolve {}: {}", base.display(), e))?;
    let joined = canonical_base.join(&name);
    let parent = joined
        .parent()
        .ok_or_else(|| "Joined path has no parent".to_string())?;
    if parent != canonical_base.as_path() {
        return Err("Path escapes the target directory".to_string());
    }
    if let Ok(meta) = fs::symlink_metadata(&joined) {
        if meta.file_type().is_symlink() {
            return Err("Target path is a symbolic link".to_string());
        }
    }
    Ok(joined)
}

/// Hashes a file with a fixed 1 MiB buffer; memory use does not depend on file size.
pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    sha256_reader(&mut file)
}

fn sha256_reader<R: Read>(reader: &mut R) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; HASH_BUF_SIZE];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Checks an on-disk file against the expected size, then its streamed SHA-256.
pub fn verify_file(path: &Path, expected: ExpectedFile<'_>) -> Result<(), String> {
    let size = fs::metadata(path)
        .map_err(|e| format!("Cannot stat {}: {}", path.display(), e))?
        .len();
    if size != expected.size {
        return Err(format!(
            "Size mismatch: expected {} bytes, found {}",
            expected.size, size
        ));
    }
    let actual = sha256_file(path).map_err(|e| format!("Cannot hash {}: {}", path.display(), e))?;
    check_digest(&actual, expected.sha256_hex)
}

fn check_digest(actual_hex: &str, expected_hex: &str) -> Result<(), String> {
    if actual_hex.eq_ignore_ascii_case(expected_hex) {
        Ok(())
    } else {
        Err(format!(
            "SHA-256 mismatch: expected {}, got {}",
            expected_hex, actual_hex
        ))
    }
}

/// Only `https://` URLs may be downloaded.
pub fn require_https(url: &str) -> Result<(), String> {
    let scheme_ok = url
        .get(..8)
        .map(|s| s.eq_ignore_ascii_case("https://"))
        .unwrap_or(false);
    if scheme_ok {
        Ok(())
    } else {
        Err("Only https:// downloads are allowed".to_string())
    }
}

/// Writes a new file at `target` through a temporary file in the same directory.
///
/// The temporary file gets a random name and is created exclusively, so it never follows a
/// pre-planted symlink or hard link, and two writers never share it. `write` fills it; then
/// it is flushed with `sync_all` and renamed onto `target`, which replaces whatever entry
/// was there (including a symlink or hard link) instead of writing through it. On any error
/// or panic the temporary file is deleted and `target` is left untouched.
pub fn write_file_via_temp<F>(target: &Path, write: F) -> Result<PathBuf, String>
where
    F: FnOnce(&mut File) -> Result<(), String>,
{
    let dir = target
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::Builder::new()
        .prefix(TEMP_PREFIX)
        .suffix(TEMP_SUFFIX)
        .tempfile_in(dir)
        .map_err(|e| format!("Cannot create a temporary file in {}: {}", dir.display(), e))?;
    write(temp.as_file_mut())?;
    temp.as_file()
        .sync_all()
        .map_err(|e| format!("Cannot flush download to disk: {}", e))?;
    temp.persist(target)
        .map_err(|e| format!("Cannot move download into place: {}", e.error))?;
    Ok(target.to_path_buf())
}

/// [`write_file_via_temp`] for an in-memory buffer (e.g. a generated built-in pack).
pub fn write_bytes_via_temp(target: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    write_file_via_temp(target, |f| {
        f.write_all(bytes)
            .map_err(|e| format!("Write error: {}", e))
    })
}

/// Downloads `url` to `target`, accepting it only if its size and SHA-256 match `expected`.
///
/// Redirects to non-https URLs are refused. On any failure (HTTP error, wrong
/// `Content-Length`, too many bytes, cancel, size or hash mismatch) the temporary file is
/// removed and `target` is left untouched.
pub fn download_verified(
    url: &str,
    target: &Path,
    expected: ExpectedFile<'_>,
    progress: &DownloadProgress<'_>,
) -> Result<PathBuf, String> {
    require_https(url)?;
    fetch_verified(url, target, expected, progress, true)
}

/// [`download_verified`] with the https requirement as a parameter, so tests can use a
/// local plain-HTTP server.
fn fetch_verified(
    url: &str,
    target: &Path,
    expected: ExpectedFile<'_>,
    progress: &DownloadProgress<'_>,
    https_only: bool,
) -> Result<PathBuf, String> {
    if expected.sha256_hex.len() != 64
        || !expected.sha256_hex.chars().all(|c| c.is_ascii_hexdigit())
    {
        return Err("Expected SHA-256 is not a 64-character hex digest".to_string());
    }
    let agent = ureq::AgentBuilder::new()
        .https_only(https_only)
        .timeout_connect(CONNECT_TIMEOUT)
        .timeout_read(READ_TIMEOUT)
        .build();
    let resp = agent
        .get(url)
        .call()
        .map_err(|e| format!("HTTP error: {}", e))?;

    if let Some(len) = resp
        .header("Content-Length")
        .and_then(|v| v.trim().parse::<u64>().ok())
    {
        if len != expected.size {
            return Err(format!(
                "Size mismatch: server reports {} bytes, expected {}",
                len, expected.size
            ));
        }
    }
    progress.total_bytes.store(expected.size, Ordering::Relaxed);

    let mut reader = resp.into_reader();
    write_verified(&mut reader, target, expected, progress)
}

/// Streams `reader` into a temporary file, hashing as it goes, then renames it onto `target`.
fn write_verified<R: Read>(
    reader: &mut R,
    target: &Path,
    expected: ExpectedFile<'_>,
    progress: &DownloadProgress<'_>,
) -> Result<PathBuf, String> {
    write_file_via_temp(target, |out| {
        stream_verified(reader, out, expected, progress)
    })
}

fn stream_verified<R: Read>(
    reader: &mut R,
    out: &mut File,
    expected: ExpectedFile<'_>,
    progress: &DownloadProgress<'_>,
) -> Result<(), String> {
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; DOWNLOAD_BUF_SIZE];
    let mut received = 0u64;

    loop {
        if progress.cancel_flag.load(Ordering::Relaxed) {
            return Err("Cancelled by user".to_string());
        }
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("Read error: {}", e)),
        };
        received += n as u64;
        if received > expected.size {
            return Err(format!(
                "Server sent more than the expected {} bytes",
                expected.size
            ));
        }
        out.write_all(&buf[..n])
            .map_err(|e| format!("Write error: {}", e))?;
        hasher.update(&buf[..n]);
        progress.downloaded_bytes.store(received, Ordering::Relaxed);
        (progress.on_chunk)();
    }

    if received != expected.size {
        return Err(format!(
            "Size mismatch: expected {} bytes, received {}",
            expected.size, received
        ));
    }
    check_digest(&hex::encode(hasher.finalize()), expected.sha256_hex)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::Arc;
    use std::thread;

    fn digest(bytes: &[u8]) -> String {
        hex::encode(Sha256::digest(bytes))
    }

    struct Counters {
        downloaded: AtomicU64,
        total: AtomicU64,
        cancel: AtomicBool,
    }

    impl Counters {
        fn new() -> Self {
            Self {
                downloaded: AtomicU64::new(0),
                total: AtomicU64::new(0),
                cancel: AtomicBool::new(false),
            }
        }
    }

    fn noop() {}

    fn progress(c: &Counters) -> DownloadProgress<'_> {
        DownloadProgress {
            downloaded_bytes: &c.downloaded,
            total_bytes: &c.total,
            cancel_flag: &c.cancel,
            on_chunk: &noop,
        }
    }

    /// Serves one HTTP response with `body` and the given `Content-Length` header (if any).
    fn serve_once(body: Vec<u8>, content_length: Option<usize>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                if line == "\r\n" {
                    break;
                }
                line.clear();
            }
            let mut head = "HTTP/1.1 200 OK\r\nConnection: close\r\n".to_string();
            if let Some(len) = content_length {
                head.push_str(&format!("Content-Length: {}\r\n", len));
            }
            head.push_str("\r\n");
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
        });
        format!("http://{}/model.gguf", addr)
    }

    /// Fails if `dir` still contains a download temporary file.
    fn assert_no_temp_files(dir: &Path) {
        let leftovers: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(TEMP_PREFIX) || n.ends_with(TEMP_SUFFIX))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temporary files left: {:?}",
            leftovers
        );
    }

    // ---- file name validation -------------------------------------------------------

    #[test]
    fn accepts_plain_file_names() {
        for name in [
            "model.gguf",
            "SmolLM2-135M-Instruct-Q4_K_M.gguf",
            "needle3-pro-v3.5.n3m",
            "한국어 모델.gguf",
            "CONSOLE.txt",
            "a..b",
        ] {
            assert!(
                validate_file_name(name).is_ok(),
                "{} should be accepted",
                name
            );
        }
    }

    #[test]
    fn rejects_traversal_and_path_like_names() {
        for name in [
            "",
            ".",
            "..",
            "../x",
            "..\\x",
            "a/b",
            "a\\b",
            "/etc/passwd",
            "\\\\server\\share\\x",
            "C:\\x",
            "C:x",
            "x:y",
            "model.gguf:stream",
            "bad\0name",
            "tab\tname",
            "trailing.",
            "trailing ",
            "a<b",
            "a|b",
            "a?b",
            "a*b",
            "a\"b",
        ] {
            assert!(
                validate_file_name(name).is_err(),
                "{:?} should be rejected",
                name
            );
        }
    }

    #[test]
    fn rejects_windows_device_names_with_or_without_extension() {
        for name in [
            "CON",
            "con",
            "CON.txt",
            "nul.gguf",
            "Aux",
            "PRN.tar.gz",
            "COM1",
            "lpt9.bin",
        ] {
            assert!(
                validate_file_name(name).is_err(),
                "{} should be rejected",
                name
            );
        }
    }

    #[test]
    fn rejects_overlong_names() {
        let name = format!("{}.gguf", "a".repeat(251));
        assert_eq!(name.len(), 256);
        assert!(validate_file_name(&name).is_err());
        let ok = format!("{}.gguf", "a".repeat(250));
        assert!(validate_file_name(&ok).is_ok());
    }

    #[test]
    fn safe_child_path_stays_inside_base() {
        let tmp = tempfile::tempdir().unwrap();
        let p = safe_child_path(tmp.path(), "model.gguf").unwrap();
        assert_eq!(p.parent().unwrap(), tmp.path().canonicalize().unwrap());
        assert!(safe_child_path(tmp.path(), "../model.gguf").is_err());
        assert!(safe_child_path(tmp.path(), "..\\model.gguf").is_err());
        assert!(safe_child_path(tmp.path(), "/tmp/model.gguf").is_err());
        assert!(safe_child_path(tmp.path(), "C:\\model.gguf").is_err());
    }

    #[test]
    fn safe_child_path_requires_existing_base() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(safe_child_path(&tmp.path().join("missing"), "model.gguf").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn safe_child_path_rejects_symlink_target() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path().join("x"), tmp.path().join("model.gguf"))
            .unwrap();
        assert!(safe_child_path(tmp.path(), "model.gguf").is_err());
    }

    #[test]
    fn require_https_only() {
        assert!(require_https("https://huggingface.co/x").is_ok());
        assert!(require_https("HTTPS://huggingface.co/x").is_ok());
        assert!(require_https("http://huggingface.co/x").is_err());
        assert!(require_https("file:///etc/passwd").is_err());
        assert!(require_https("builtin://x").is_err());
        assert!(require_https("").is_err());
    }

    // ---- streaming hash ---------------------------------------------------------------

    #[test]
    fn streaming_hash_matches_one_shot_hash_across_buffer_boundaries() {
        let tmp = tempfile::tempdir().unwrap();
        for len in [
            0usize,
            1,
            HASH_BUF_SIZE - 1,
            HASH_BUF_SIZE,
            HASH_BUF_SIZE + 1,
            3 * HASH_BUF_SIZE + 17,
        ] {
            let data: Vec<u8> = (0..len).map(|i| (i * 31 % 251) as u8).collect();
            let path = tmp.path().join(format!("f{}", len));
            fs::write(&path, &data).unwrap();
            assert_eq!(sha256_file(&path).unwrap(), digest(&data), "len {}", len);
        }
    }

    #[test]
    fn streaming_hash_known_vector() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("abc");
        fs::write(&path, b"abc").unwrap();
        assert_eq!(
            sha256_file(&path).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    /// A reader that yields `len` bytes in small chunks without holding them all in memory.
    struct Synthetic {
        remaining: u64,
        reads: u64,
    }

    impl Read for Synthetic {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = (buf.len() as u64).min(self.remaining).min(7_919) as usize;
            buf[..n].fill(0x5a);
            self.remaining -= n as u64;
            self.reads += 1;
            Ok(n)
        }
    }

    #[test]
    fn streaming_hash_reads_in_bounded_chunks() {
        let total = 64 * 1024 * 1024u64;
        let mut r = Synthetic {
            remaining: total,
            reads: 0,
        };
        let got = sha256_reader(&mut r).unwrap();
        let mut h = Sha256::new();
        let chunk = vec![0x5au8; 1024 * 1024];
        for _ in 0..64 {
            h.update(&chunk);
        }
        assert_eq!(got, hex::encode(h.finalize()));
        assert!(r.reads > 1);
    }

    #[test]
    fn verify_file_checks_size_then_hash() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("m.gguf");
        fs::write(&path, b"GGUF-data").unwrap();
        let good = digest(b"GGUF-data");
        assert!(verify_file(
            &path,
            ExpectedFile {
                size: 9,
                sha256_hex: &good
            }
        )
        .is_ok());
        assert!(verify_file(
            &path,
            ExpectedFile {
                size: 9,
                sha256_hex: &good.to_uppercase()
            }
        )
        .is_ok());
        let err = verify_file(
            &path,
            ExpectedFile {
                size: 10,
                sha256_hex: &good,
            },
        )
        .unwrap_err();
        assert!(err.contains("Size mismatch"), "{}", err);
        let wrong = digest(b"other");
        let err = verify_file(
            &path,
            ExpectedFile {
                size: 9,
                sha256_hex: &wrong,
            },
        )
        .unwrap_err();
        assert!(err.contains("SHA-256 mismatch"), "{}", err);
    }

    // ---- downloads over a local HTTP server --------------------------------------------

    fn run_download(
        body: Vec<u8>,
        content_length: Option<usize>,
        expected_size: u64,
        sha: &str,
    ) -> (tempfile::TempDir, PathBuf, Result<PathBuf, String>) {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("model.gguf");
        let url = serve_once(body, content_length);
        let c = Counters::new();
        let res = fetch_verified(
            &url,
            &target,
            ExpectedFile {
                size: expected_size,
                sha256_hex: sha,
            },
            &progress(&c),
            false,
        );
        (tmp, target, res)
    }

    #[test]
    fn download_succeeds_when_size_and_hash_match() {
        let body = b"GGUF verified payload".to_vec();
        let sha = digest(&body);
        let (_tmp, target, res) =
            run_download(body.clone(), Some(body.len()), body.len() as u64, &sha);
        assert_eq!(res.unwrap(), target);
        assert_eq!(fs::read(&target).unwrap(), body);
        assert_no_temp_files(target.parent().unwrap());
    }

    #[test]
    fn download_rejects_content_length_mismatch() {
        // Header and body both larger than expected: must fail on the header, before any
        // byte is written.
        let body = vec![3u8; 200];
        let sha = digest(&body[..100]);
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("model.gguf");
        let url = serve_once(body.clone(), Some(body.len()));
        let c = Counters::new();
        let err = fetch_verified(
            &url,
            &target,
            ExpectedFile {
                size: 100,
                sha256_hex: &sha,
            },
            &progress(&c),
            false,
        )
        .unwrap_err();
        assert!(err.contains("server reports 200 bytes"), "{}", err);
        assert_eq!(c.downloaded.load(Ordering::Relaxed), 0);
        assert_eq!(c.total.load(Ordering::Relaxed), 0);
        assert!(!target.exists());
        assert_no_temp_files(tmp.path());
    }

    #[test]
    fn download_rejects_short_body_without_content_length() {
        let body = b"short".to_vec();
        let sha = digest(&body);
        let (_tmp, target, res) = run_download(body, None, 99, &sha);
        assert!(res.unwrap_err().contains("Size mismatch"));
        assert!(!target.exists());
        assert_no_temp_files(target.parent().unwrap());
    }

    #[test]
    fn download_rejects_body_larger_than_expected() {
        let body = vec![7u8; 200_000];
        let sha = digest(&body[..1000]);
        let (_tmp, target, res) = run_download(body, None, 1000, &sha);
        assert!(res.unwrap_err().contains("more than the expected"));
        assert!(!target.exists());
        assert_no_temp_files(target.parent().unwrap());
    }

    #[test]
    fn download_rejects_hash_mismatch_and_keeps_existing_target() {
        let body = b"tampered payload!".to_vec();
        let wrong = digest(b"original payload!");
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("model.gguf");
        fs::write(&target, b"previous good file").unwrap();
        let url = serve_once(body.clone(), Some(body.len()));
        let c = Counters::new();
        let res = fetch_verified(
            &url,
            &target,
            ExpectedFile {
                size: body.len() as u64,
                sha256_hex: &wrong,
            },
            &progress(&c),
            false,
        );
        assert!(res.unwrap_err().contains("SHA-256 mismatch"));
        assert_eq!(fs::read(&target).unwrap(), b"previous good file");
        assert_no_temp_files(target.parent().unwrap());
    }

    #[test]
    fn download_rejects_malformed_expected_digest() {
        let body = b"x".to_vec();
        let (_tmp, _target, res) = run_download(body, Some(1), 1, "not-a-digest");
        assert!(res.unwrap_err().contains("64-character"));
    }

    #[test]
    fn download_refuses_plain_http() {
        let tmp = tempfile::tempdir().unwrap();
        let c = Counters::new();
        let sha = digest(b"x");
        let res = download_verified(
            "http://127.0.0.1:9/model.gguf",
            &tmp.path().join("m.gguf"),
            ExpectedFile {
                size: 1,
                sha256_hex: &sha,
            },
            &progress(&c),
        );
        assert!(res.unwrap_err().contains("https"));
    }

    #[test]
    fn cancel_removes_temp_file() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("model.gguf");
        let c = Arc::new(Counters::new());
        let c2 = Arc::clone(&c);
        let cancel_after_first_chunk = move || c2.cancel.store(true, Ordering::Relaxed);
        let mut reader = Synthetic {
            remaining: 10 * 1024 * 1024,
            reads: 0,
        };
        let sha = digest(b"unused");
        let p = DownloadProgress {
            downloaded_bytes: &c.downloaded,
            total_bytes: &c.total,
            cancel_flag: &c.cancel,
            on_chunk: &cancel_after_first_chunk,
        };
        let res = write_verified(
            &mut reader,
            &target,
            ExpectedFile {
                size: 10 * 1024 * 1024,
                sha256_hex: &sha,
            },
            &p,
        );
        assert_eq!(res.unwrap_err(), "Cancelled by user");
        assert!(c.downloaded.load(Ordering::Relaxed) > 0);
        assert!(!target.exists());
        assert_no_temp_files(target.parent().unwrap());
    }

    #[test]
    fn progress_counters_track_bytes() {
        let body = vec![1u8; 300_000];
        let sha = digest(&body);
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("model.gguf");
        let url = serve_once(body.clone(), Some(body.len()));
        let c = Counters::new();
        fetch_verified(
            &url,
            &target,
            ExpectedFile {
                size: body.len() as u64,
                sha256_hex: &sha,
            },
            &progress(&c),
            false,
        )
        .unwrap();
        assert_eq!(c.downloaded.load(Ordering::Relaxed), 300_000);
        assert_eq!(c.total.load(Ordering::Relaxed), 300_000);
    }

    // ---- extended name rules ------------------------------------------------------------

    #[test]
    fn normalizes_names_to_nfc() {
        // "모델" typed as decomposed jamo (NFD) and "é" as e + combining acute.
        let nfd_ko = "\u{1106}\u{1169}\u{1103}\u{1166}\u{11AF}.gguf";
        assert_eq!(normalize_file_name(nfd_ko).unwrap(), "모델.gguf");
        assert_eq!(
            normalize_file_name("cafe\u{301}.gguf").unwrap(),
            "café.gguf"
        );
        let tmp = tempfile::tempdir().unwrap();
        let p = safe_child_path(tmp.path(), "cafe\u{301}.gguf").unwrap();
        assert_eq!(p.file_name().unwrap(), "café.gguf");
    }

    #[test]
    fn rejects_extended_windows_device_names() {
        for name in [
            "COM0",
            "com0.gguf",
            "LPT0.txt",
            "COM¹",
            "com².gguf",
            "LPT³.bin",
            "CONIN$",
            "conin$.txt",
            "CONOUT$.log.gz",
            "NUL .txt",
        ] {
            assert!(
                validate_file_name(name).is_err(),
                "{} should be rejected",
                name
            );
        }
        for name in ["COM10.gguf", "LPT.txt", "COMx", "CONINX.txt", "COM¹0"] {
            assert!(
                validate_file_name(name).is_ok(),
                "{} should be accepted",
                name
            );
        }
    }

    #[test]
    fn rejects_unicode_format_characters() {
        for name in [
            "model\u{202E}fuggg.exe",
            "mo\u{200B}del.gguf",
            "\u{FEFF}model.gguf",
            "model\u{2066}.gguf",
            "soft\u{AD}hyphen.gguf",
            "tag\u{E0041}.gguf",
        ] {
            assert!(
                validate_file_name(name).is_err(),
                "{:?} should be rejected",
                name
            );
        }
    }

    #[test]
    fn rejects_8_3_short_name_aliases() {
        for name in ["PROGRA~1", "MODEL~12.GGU", "smollm~1.gguf", "a.b~3"] {
            assert!(
                validate_file_name(name).is_err(),
                "{} should be rejected",
                name
            );
        }
        for name in ["model~x.gguf", "~model.gguf", "model~.gguf"] {
            assert!(
                validate_file_name(name).is_ok(),
                "{} should be accepted",
                name
            );
        }
    }

    // ---- https-only agent ----------------------------------------------------------------

    #[test]
    fn https_only_agent_refuses_plain_http() {
        // The production agent is built with https_only(true); ureq applies it to every
        // hop, including redirect targets. A plain-http URL must be refused before any
        // connection is made, so no server is needed here.
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("model.gguf");
        let c = Counters::new();
        let sha = digest(b"x");
        let err = fetch_verified(
            "http://127.0.0.1:9/model.gguf",
            &target,
            ExpectedFile {
                size: 1,
                sha256_hex: &sha,
            },
            &progress(&c),
            true,
        )
        .unwrap_err();
        assert!(err.to_lowercase().contains("https"), "{}", err);
        assert!(!target.exists());
    }

    /// Serves a 302 redirect to `location`.
    fn serve_redirect(location: String) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                if line == "\r\n" {
                    break;
                }
                line.clear();
            }
            let head = format!(
                "HTTP/1.1 302 Found\r\nLocation: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                location
            );
            let _ = stream.write_all(head.as_bytes());
        });
        format!("http://{}/model.gguf", addr)
    }

    #[test]
    fn redirects_are_followed_by_the_download_agent() {
        // Sanity check that the redirect path is exercised by the same agent settings.
        let body = b"redirected payload".to_vec();
        let sha = digest(&body);
        let final_url = serve_once(body.clone(), Some(body.len()));
        let first = serve_redirect(final_url);
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("model.gguf");
        let c = Counters::new();
        fetch_verified(
            &first,
            &target,
            ExpectedFile {
                size: body.len() as u64,
                sha256_hex: &sha,
            },
            &progress(&c),
            false,
        )
        .unwrap();
        assert_eq!(fs::read(&target).unwrap(), body);
    }

    // ---- temporary file safety -------------------------------------------------------------

    fn good_body() -> (Vec<u8>, String) {
        let body = b"GGUF genuine model bytes".to_vec();
        let sha = digest(&body);
        (body, sha)
    }

    fn download_into(dir: &Path, body: &[u8], sha: &str) -> Result<PathBuf, String> {
        let target = dir.join("model.gguf");
        let url = serve_once(body.to_vec(), Some(body.len()));
        let c = Counters::new();
        fetch_verified(
            &url,
            &target,
            ExpectedFile {
                size: body.len() as u64,
                sha256_hex: sha,
            },
            &progress(&c),
            false,
        )
    }

    #[test]
    fn download_replaces_an_existing_target_file() {
        let base = tempfile::tempdir().unwrap();
        fs::write(base.path().join("model.gguf"), b"old corrupted file").unwrap();
        let (body, sha) = good_body();
        let target = download_into(base.path(), &body, &sha).unwrap();
        assert_eq!(fs::read(&target).unwrap(), body);
        assert_no_temp_files(base.path());
    }

    #[cfg(unix)]
    fn assert_regular_single_link(path: &Path, body: &[u8]) {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::symlink_metadata(path).unwrap();
        assert!(
            meta.file_type().is_file(),
            "{} is not a regular file",
            path.display()
        );
        assert_eq!(meta.nlink(), 1, "{} is still hard-linked", path.display());
        assert_eq!(fs::read(path).unwrap(), body);
    }

    #[cfg(unix)]
    #[test]
    fn preplanted_part_symlink_is_not_followed() {
        let base = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let victim = outside.path().join("victim.txt");
        fs::write(&victim, b"do not touch").unwrap();
        let planted = base.path().join("model.gguf.part");
        std::os::unix::fs::symlink(&victim, &planted).unwrap();

        let (body, sha) = good_body();
        let target = download_into(base.path(), &body, &sha).unwrap();
        assert_eq!(fs::read(&victim).unwrap(), b"do not touch");
        assert_regular_single_link(&target, &body);
        // The planted link is not ours; it is left as it was.
        assert!(fs::symlink_metadata(&planted)
            .unwrap()
            .file_type()
            .is_symlink());
    }

    #[cfg(unix)]
    #[test]
    fn preplanted_part_hardlink_is_not_written_through() {
        let base = tempfile::tempdir().unwrap();
        let victim = base.path().join("victim.txt");
        fs::write(&victim, b"do not touch").unwrap();
        fs::hard_link(&victim, base.path().join("model.gguf.part")).unwrap();

        let (body, sha) = good_body();
        let target = download_into(base.path(), &body, &sha).unwrap();
        assert_eq!(fs::read(&victim).unwrap(), b"do not touch");
        assert_regular_single_link(&target, &body);
    }

    #[cfg(unix)]
    #[test]
    fn preplanted_target_symlink_is_replaced_not_followed() {
        let base = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let victim = outside.path().join("victim.txt");
        fs::write(&victim, b"do not touch").unwrap();
        std::os::unix::fs::symlink(&victim, base.path().join("model.gguf")).unwrap();
        // Also a dangling link: following it would create a file outside the base.
        let dangling = outside.path().join("created-outside.txt");
        std::os::unix::fs::symlink(&dangling, base.path().join("pack.n3m")).unwrap();

        let (body, sha) = good_body();
        let target = download_into(base.path(), &body, &sha).unwrap();
        assert_eq!(fs::read(&victim).unwrap(), b"do not touch");
        assert_regular_single_link(&target, &body);

        let pack = write_bytes_via_temp(&base.path().join("pack.n3m"), b"N3M1 pack").unwrap();
        assert!(!dangling.exists());
        assert_regular_single_link(&pack, b"N3M1 pack");
        assert_no_temp_files(base.path());
    }

    #[cfg(unix)]
    #[test]
    fn preplanted_target_hardlink_is_replaced_not_written_through() {
        let base = tempfile::tempdir().unwrap();
        let victim = base.path().join("victim.txt");
        fs::write(&victim, b"do not touch").unwrap();
        fs::hard_link(&victim, base.path().join("model.gguf")).unwrap();
        fs::hard_link(&victim, base.path().join("pack.n3m")).unwrap();

        let (body, sha) = good_body();
        let target = download_into(base.path(), &body, &sha).unwrap();
        let pack = write_bytes_via_temp(&base.path().join("pack.n3m"), b"N3M1 pack").unwrap();
        assert_eq!(fs::read(&victim).unwrap(), b"do not touch");
        assert_regular_single_link(&target, &body);
        assert_regular_single_link(&pack, b"N3M1 pack");
    }

    #[test]
    fn concurrent_writers_use_distinct_temp_files() {
        let base = tempfile::tempdir().unwrap();
        let target = base.path().join("model.gguf");
        let a = tempfile::Builder::new()
            .prefix(TEMP_PREFIX)
            .suffix(TEMP_SUFFIX)
            .tempfile_in(base.path())
            .unwrap();
        // A second writer while the first temp file is still open must not clash with it.
        write_bytes_via_temp(&target, b"second").unwrap();
        assert!(a.path().exists());
        assert_ne!(a.path(), target.as_path());
        drop(a);
        assert_eq!(fs::read(&target).unwrap(), b"second");
        assert_no_temp_files(base.path());
    }

    #[test]
    fn panic_while_streaming_removes_temp_file() {
        let base = tempfile::tempdir().unwrap();
        let target = base.path().join("model.gguf");
        let c = Counters::new();
        let boom = || panic!("simulated failure in the download thread");
        let sha = digest(b"unused");
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let mut reader = Synthetic {
                remaining: 1024 * 1024,
                reads: 0,
            };
            let _ = write_verified(
                &mut reader,
                &target,
                ExpectedFile {
                    size: 1024 * 1024,
                    sha256_hex: &sha,
                },
                &DownloadProgress {
                    downloaded_bytes: &c.downloaded,
                    total_bytes: &c.total,
                    cancel_flag: &c.cancel,
                    on_chunk: &boom,
                },
            );
        }));
        assert!(res.is_err());
        assert!(!target.exists());
        assert_no_temp_files(base.path());
    }
}
