//! Download the pinned LGPL FFmpeg build and keep only its executable.
//!
//! The bytes travel through [`crate::llm::fetch::Fetcher`]: the same `.part`
//! file, `Range` resume, and SHA-256 check the model downloads use. The
//! archive stays in the model blob store. The executable is written beside
//! that store, under the app data folder. A link in the archive, or a path
//! that would leave the archive, is refused and nothing is installed.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::llm::fetch::{Control, FetchError, Fetcher};
use crate::llm::manifest::{Artifact, ArtifactKind};
use crate::llm::store::Layout;

/// FFmpeg revision inside the pinned archives.
pub const VERSION: &str = "n8.1.3-27-g8dca1586f4";

/// FFmpeg-Builds tag. The file name carries the revision, not the word `latest`.
pub const RELEASE_TAG: &str = "autobuild-2026-10-31-12-59";

const LINUX_URL: &str = "https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/autobuild-2026-10-31-12-59/ffmpeg-n8.1.3-27-g8dca1586f4-linux64-lgpl-8.1.tar.xz";
const LINUX_SHA256: &str = "a64f3171e6ad1f7d358d28890a907ee478c331d1177ec696a93418f79ac3f1f3";
const LINUX_SIZE: u64 = 135_188_284;
const LINUX_EXE: u64 = 140_046_536;

const WINDOWS_URL: &str = "https://github.com/FFmpeg-Builds/FFmpeg-Builds/releases/download/autobuild-2026-10-31-12-59/ffmpeg-n8.1.3-27-g8dca1586f4-win64-lgpl-8.1.zip";
const WINDOWS_SHA256: &str = "d4c2a42673917b4a97104a3e9f082729a9730796b98664e37c0b7eba6c6c613d";
const WINDOWS_SIZE: u64 = 167_778_744;
const WINDOWS_EXE: u64 = 131_782_656;

/// How the pinned file is packed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Packed {
    Zip,
    TarGz,
    TarXz,
}

/// One pinned FFmpeg archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    pub url: String,
    pub size: u64,
    pub sha256: String,
    pub packed: Packed,
    pub exe_name: String,
    pub exe_bytes: u64,
    pub version: String,
}

/// The Linux x86_64 LGPL static build.
pub fn linux_spec() -> Spec {
    Spec {
        url: LINUX_URL.into(),
        size: LINUX_SIZE,
        sha256: LINUX_SHA256.into(),
        packed: Packed::TarXz,
        exe_name: "ffmpeg".into(),
        exe_bytes: LINUX_EXE,
        version: VERSION.into(),
    }
}

/// The Windows x86_64 LGPL static build.
pub fn windows_spec() -> Spec {
    Spec {
        url: WINDOWS_URL.into(),
        size: WINDOWS_SIZE,
        sha256: WINDOWS_SHA256.into(),
        packed: Packed::Zip,
        exe_name: "ffmpeg.exe".into(),
        exe_bytes: WINDOWS_EXE,
        version: VERSION.into(),
    }
}

/// The build for this process, when one is pinned.
pub fn pinned_spec() -> Option<Spec> {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        Some(linux_spec())
    }
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        Some(windows_spec())
    }
    #[cfg(not(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "x86_64"),
    )))]
    {
        None
    }
}

/// Why a download stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fail {
    /// Not enough free space. The transfer was not started, or the disk filled
    /// while it was running. A partial file from the second case is kept.
    Space,
    Network(String),
    /// The SHA-256 did not match. The partial file was deleted and the
    /// executable was not written.
    Hash,
    Archive(String),
    Stopped,
    /// This platform has no pinned build.
    NoBuild,
    /// Another download already holds the app-data lock.
    Busy,
}

/// The app data folder models already use.
pub fn data_root() -> Option<PathBuf> {
    crate::llm::store::default_root()
}

/// Where the executable is installed.
pub fn installed_path(root: &Path, spec: &Spec) -> PathBuf {
    root.join(&spec.exe_name)
}

/// Bytes still to store: the rest of the archive, plus the executable.
pub fn bytes_needed(archive: u64, exe: u64, already: u64) -> u64 {
    archive.saturating_sub(already).saturating_add(exe)
}

/// `true` when `available` covers `need`. A download does not start otherwise.
pub fn may_start(available: u64, need: u64) -> bool {
    available >= need
}

/// Bytes of this pin already on disk (a finished blob, or a `.part`).
pub fn bytes_on_disk(root: &Path, spec: &Spec) -> u64 {
    let layout = Layout::new(root.to_path_buf());
    let blob = layout.blob(&spec.sha256);
    if fs::symlink_metadata(&blob)
        .is_ok_and(|meta| meta.file_type().is_file() && meta.len() == spec.size)
    {
        return spec.size;
    }
    let part = layout.part(&spec.sha256);
    fs::symlink_metadata(&part)
        .ok()
        .filter(|meta| meta.file_type().is_file())
        .map(|meta| meta.len().min(spec.size))
        .unwrap_or(0)
}

/// Beside the executable first, then the app data folder. There is no PATH
/// argument: a decoder that is only on PATH is not found.
pub fn resolve_decoder(beside: &Path, data_dir: Option<&Path>) -> Result<PathBuf, LocateError> {
    if let Some(path) = plain_file(beside)? {
        return Ok(path);
    }
    if let Some(dir) = data_dir {
        let name = beside
            .file_name()
            .unwrap_or_else(|| std::ffi::OsStr::new("ffmpeg"));
        if let Some(path) = plain_file(&dir.join(name))? {
            return Ok(path);
        }
    }
    Err(LocateError::Missing)
}

/// The decoder this process would run.
pub fn locate() -> Result<PathBuf, LocateError> {
    let beside = match ffmpeg_sidecar::paths::sidecar_path() {
        Ok(path) => path,
        Err(_) => return Err(LocateError::Missing),
    };
    resolve_decoder(&beside, data_root().as_deref())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocateError {
    Missing,
    Link(PathBuf),
}

fn plain_file(path: &Path) -> Result<Option<PathBuf>, LocateError> {
    match fs::symlink_metadata(path) {
        Err(_) => Ok(None),
        Ok(meta) if meta.file_type().is_symlink() => Err(LocateError::Link(path.to_path_buf())),
        Ok(meta) if meta.file_type().is_file() => Ok(Some(path.to_path_buf())),
        Ok(_) => Ok(None),
    }
}

/// Download `spec` into `root` and install its executable.
///
/// `available` is the free space the caller measured. When it is smaller than
/// the bytes still to store, this returns [`Fail::Space`] and does not open
/// the URL.
pub fn download_pinned(
    root: &Path,
    spec: &Spec,
    fetcher: &Fetcher,
    ctl: &Control,
    available: u64,
) -> Result<PathBuf, Fail> {
    ensure_dir(root)?;
    let _lock = hold_download_lock(root)?;
    let have = bytes_on_disk(root, spec);
    let need = bytes_needed(spec.size, spec.exe_bytes, have);
    if !may_start(available, need) {
        return Err(Fail::Space);
    }
    let layout = Layout::new(root.to_path_buf());
    let art = Artifact {
        name: "ffmpeg".into(),
        url: spec.url.clone(),
        size: spec.size,
        sha256: spec.sha256.clone(),
        hf: None,
        kind: ArtifactKind::RuntimeArchive,
    };
    let blob = fetcher
        .fetch(&layout, &art, "ffmpeg", ctl)
        .map_err(from_fetch)?;
    let digest = hash_nofollow(&blob)?;
    if digest != spec.sha256 {
        let _ = fs::remove_file(&blob);
        return Err(Fail::Hash);
    }
    let dest = installed_path(root, spec);
    extract_ffmpeg(&blob, spec, &dest)?;
    Ok(dest)
}

fn from_fetch(err: FetchError) -> Fail {
    match err {
        FetchError::Stopped => Fail::Stopped,
        FetchError::Paused(msg) | FetchError::Failed(msg) => {
            let lower = msg.to_ascii_lowercase();
            if lower.contains("sha-256") {
                Fail::Hash
            } else if lower.contains("disk is full") {
                Fail::Space
            } else {
                Fail::Network(msg)
            }
        }
    }
}

/// One download at a time. The second caller is told, and does not open the URL.
/// The guard is the open file, so a pause that returns from `download_pinned`
/// releases it.
fn hold_download_lock(root: &Path) -> Result<File, Fail> {
    let path = root.join("ffmpeg.lock");
    if crate::nofollow::contains_link(&path) {
        return Err(Fail::Archive("refused a link".into()));
    }
    match crate::llm::lock::try_lock_path(&path) {
        Ok(Some(file)) => Ok(file),
        Ok(None) => Err(Fail::Busy),
        Err(msg) => Err(Fail::Archive(msg)),
    }
}

fn ensure_dir(root: &Path) -> Result<(), Fail> {
    if crate::nofollow::contains_link(root) {
        return Err(Fail::Archive("refused a link".into()));
    }
    match fs::symlink_metadata(root) {
        Ok(meta) if meta.is_dir() => Ok(()),
        Ok(_) => Err(Fail::Archive("the data folder is not a directory".into())),
        Err(_) => fs::create_dir_all(root).map_err(|err| Fail::Archive(err.to_string())),
    }
}

fn hash_nofollow(path: &Path) -> Result<String, Fail> {
    if crate::nofollow::contains_link(path) {
        return Err(Fail::Archive("refused a link".into()));
    }
    let mut file =
        crate::nofollow::open_read(path).map_err(|err| Fail::Archive(err.to_string()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|err| Fail::Archive(err.to_string()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Unpack only the ffmpeg executable. A `..` component, an absolute name, or
/// any link entry rejects the whole archive. Nothing is written until the
/// scan finishes.
pub fn extract_ffmpeg(archive: &Path, spec: &Spec, dest: &Path) -> Result<(), Fail> {
    if crate::nofollow::contains_link(archive) {
        return Err(Fail::Archive("refused a link".into()));
    }
    let bytes = match spec.packed {
        Packed::Zip => extract_zip(archive, spec)?,
        Packed::TarGz => extract_tar(archive, spec, TarKind::Gz)?,
        Packed::TarXz => extract_tar(archive, spec, TarKind::Xz)?,
    };
    write_exe(dest, &bytes)
}

enum TarKind {
    Gz,
    Xz,
}

fn extract_zip(archive: &Path, spec: &Spec) -> Result<Vec<u8>, Fail> {
    let file = crate::nofollow::open_read(archive).map_err(|err| Fail::Archive(err.to_string()))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|err| Fail::Archive(err.to_string()))?;
    let mut found: Option<Vec<u8>> = None;
    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|err| Fail::Archive(err.to_string()))?;
        let name = entry.name().to_string();
        check_entry_path(&name)?;
        if entry.is_symlink() || zip_special(entry.unix_mode()) {
            return Err(Fail::Archive("archive entry is a link".into()));
        }
        if entry.is_dir() || !is_exe_name(&name, &spec.exe_name) {
            continue;
        }
        if found.is_some() {
            return Err(Fail::Archive("more than one ffmpeg".into()));
        }
        found = Some(read_limited(&mut entry, spec.exe_bytes)?);
    }
    found.ok_or_else(|| Fail::Archive("ffmpeg was not in the archive".into()))
}

fn zip_special(mode: Option<u32>) -> bool {
    let Some(mode) = mode else {
        return false;
    };
    let kind = mode & 0o170000;
    kind != 0 && kind != 0o100000 && kind != 0o040000
}

fn extract_tar(archive: &Path, spec: &Spec, kind: TarKind) -> Result<Vec<u8>, Fail> {
    let file = crate::nofollow::open_read(archive).map_err(|err| Fail::Archive(err.to_string()))?;
    match kind {
        TarKind::Gz => {
            let dec = flate2::read::GzDecoder::new(file);
            scan_tar(dec, spec)
        }
        TarKind::Xz => open_xz(file, spec),
    }
}

#[cfg(unix)]
fn open_xz(file: File, spec: &Spec) -> Result<Vec<u8>, Fail> {
    let dec = XzDecoder::open(file)?;
    scan_tar(dec, spec)
}

#[cfg(not(unix))]
fn open_xz(_file: File, _spec: &Spec) -> Result<Vec<u8>, Fail> {
    Err(Fail::Archive(
        "xz is decoded with liblzma, which this platform does not open".into(),
    ))
}

fn scan_tar<R: Read>(reader: R, spec: &Spec) -> Result<Vec<u8>, Fail> {
    let mut archive = tar::Archive::new(reader);
    let entries = archive
        .entries()
        .map_err(|err| Fail::Archive(err.to_string()))?;
    let mut found: Option<Vec<u8>> = None;
    for entry in entries {
        let mut entry = entry.map_err(|err| Fail::Archive(err.to_string()))?;
        let name = entry
            .path()
            .map_err(|err| Fail::Archive(err.to_string()))?
            .to_string_lossy()
            .into_owned();
        check_entry_path(&name)?;
        let kind = entry.header().entry_type();
        if !(kind.is_file() || kind.is_dir()) {
            return Err(Fail::Archive("archive entry is a link".into()));
        }
        if kind.is_dir() || !is_exe_name(&name, &spec.exe_name) {
            continue;
        }
        if found.is_some() {
            return Err(Fail::Archive("more than one ffmpeg".into()));
        }
        found = Some(read_limited(&mut entry, spec.exe_bytes)?);
    }
    found.ok_or_else(|| Fail::Archive("ffmpeg was not in the archive".into()))
}

fn is_exe_name(name: &str, exe: &str) -> bool {
    let slash = name.replace('\\', "/");
    slash == exe || slash.ends_with(&format!("/{exe}"))
}

fn check_entry_path(name: &str) -> Result<(), Fail> {
    if name.is_empty() || name.contains('\0') {
        return Err(Fail::Archive("empty archive path".into()));
    }
    let slash = name.replace('\\', "/");
    if slash.starts_with('/') || slash.contains(':') {
        return Err(Fail::Archive("absolute archive path".into()));
    }
    if slash.split('/').any(|part| part == "..") {
        return Err(Fail::Archive("archive path escapes".into()));
    }
    Ok(())
}

fn read_limited<R: Read>(reader: &mut R, limit: u64) -> Result<Vec<u8>, Fail> {
    let mut limited = reader.take(limit.saturating_add(1));
    let mut buf = Vec::new();
    limited
        .read_to_end(&mut buf)
        .map_err(|err| Fail::Archive(err.to_string()))?;
    if buf.len() as u64 > limit {
        return Err(Fail::Archive(
            "ffmpeg in the archive is larger than the pin".into(),
        ));
    }
    Ok(buf)
}

fn write_exe(dest: &Path, bytes: &[u8]) -> Result<(), Fail> {
    if crate::nofollow::contains_link(dest) {
        return Err(Fail::Archive("refused a link".into()));
    }
    let temp_name = format!(
        ".{}.extract",
        dest.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("ffmpeg")
    );
    let temp = dest.with_file_name(temp_name);
    if crate::nofollow::contains_link(&temp) {
        return Err(Fail::Archive("refused a link".into()));
    }
    if fs::symlink_metadata(&temp).is_ok() {
        fs::remove_file(&temp).map_err(|err| Fail::Archive(err.to_string()))?;
    }
    {
        let mut file =
            crate::nofollow::create_new(&temp).map_err(|err| Fail::Archive(err.to_string()))?;
        file.write_all(bytes)
            .map_err(|err| Fail::Archive(err.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o755))
                .map_err(|err| Fail::Archive(err.to_string()))?;
        }
        file.sync_all()
            .map_err(|err| Fail::Archive(err.to_string()))?;
    }
    match fs::symlink_metadata(dest) {
        Ok(meta) if meta.file_type().is_symlink() => {
            let _ = fs::remove_file(&temp);
            return Err(Fail::Archive("refused a link".into()));
        }
        Ok(_) => {}
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(Fail::Archive(err.to_string())),
    }
    // Unix `rename` replaces a regular file. Removing it first would lose the
    // installed ffmpeg if the rename then failed. Windows uses MoveFileEx.
    rename_over(&temp, dest).map_err(|err| Fail::Archive(err.to_string()))?;
    Ok(())
}

fn rename_over(temp: &Path, dest: &Path) -> io::Result<()> {
    #[cfg(test)]
    if replace_should_fail().load(std::sync::atomic::Ordering::Relaxed) {
        return Err(io::Error::other("replace refused"));
    }
    #[cfg(windows)]
    {
        move_file_replace(temp, dest)
    }
    #[cfg(not(windows))]
    {
        fs::rename(temp, dest)
    }
}

/// `MOVEFILE_REPLACE_EXISTING` swaps the name in one call. A failure leaves
/// the file that was already installed.
#[cfg(windows)]
fn move_file_replace(temp: &Path, dest: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };
    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }
    let from = wide(temp);
    let to = wide(dest);
    // SAFETY: both pointers are NUL-terminated wide paths and live for the
    // call. The flags replace an existing regular file without deleting it
    // first, and flush the directory entry before returning.
    let rc = unsafe {
        MoveFileExW(
            from.as_ptr(),
            to.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if rc == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(test)]
fn replace_should_fail() -> &'static std::sync::atomic::AtomicBool {
    static FLAG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    &FLAG
}

/// Decoder memory for the pinned archive. `xz -lvv` on that file reports
/// 9 MiB for its 8 MiB dictionary. 64 MiB is the headroom above that, and it
/// is far below the ~256 MiB a hostile dictionary would ask for.
#[cfg(unix)]
const XZ_MEM_LIMIT: u64 = 64 * 1024 * 1024;
#[cfg(unix)]
const XZ_INPUT: usize = 64 * 1024;

/// xz via `liblzma.so.5`. No xz crate is linked; the system library is opened
/// at runtime. A missing library is an archive error, not a new dependency.
#[cfg(unix)]
struct XzDecoder<R: Read> {
    inner: R,
    stream: LzmaStream,
    code: LzmaCode,
    end: LzmaEnd,
    library: *mut libc::c_void,
    input: Vec<u8>,
    in_pos: usize,
    in_len: usize,
    eof: bool,
    finished: bool,
}

#[cfg(unix)]
type LzmaCode = unsafe extern "C" fn(*mut LzmaStream, u32) -> u32;
#[cfg(unix)]
type LzmaEnd = unsafe extern "C" fn(*mut LzmaStream);
#[cfg(unix)]
type LzmaStreamDecoder = unsafe extern "C" fn(*mut LzmaStream, u64, u32) -> u32;
#[cfg(unix)]
#[repr(C)]
struct LzmaStream {
    next_in: *const u8,
    avail_in: usize,
    total_in: u64,
    next_out: *mut u8,
    avail_out: usize,
    total_out: u64,
    allocator: *mut libc::c_void,
    internal: *mut libc::c_void,
    reserved_ptr1: *mut libc::c_void,
    reserved_ptr2: *mut libc::c_void,
    reserved_ptr3: *mut libc::c_void,
    reserved_ptr4: *mut libc::c_void,
    reserved_int1: u64,
    reserved_int2: u64,
    reserved_int3: usize,
    reserved_int4: usize,
    reserved_enum1: u32,
    reserved_enum2: u32,
}

#[cfg(unix)]
impl<R: Read> XzDecoder<R> {
    fn open(inner: R) -> Result<Self, Fail> {
        if std::mem::size_of::<LzmaStream>() != 136 {
            return Err(Fail::Archive("liblzma ABI does not match".into()));
        }
        // Before the decoder, so a later panic cannot skip `lzma_end`.
        let input = vec![0u8; XZ_INPUT];
        unsafe {
            // SAFETY: `liblzma.so.5` is opened by SONAME. `RTLD_LAZY` resolves
            // symbols on use. A null handle means it is not installed, and
            // liblzma has not allocated a stream.
            let library = libc::dlopen(c"liblzma.so.5".as_ptr(), libc::RTLD_LAZY);
            if library.is_null() {
                return Err(Fail::Archive("liblzma.so.5 is not installed".into()));
            }
            // SAFETY: the C names are `lzma_stream_decoder`, `lzma_code`, and
            // `lzma_end`. A null result is a missing symbol. The handle is
            // closed on that path, and no stream exists yet.
            let decoder = libc::dlsym(library, c"lzma_stream_decoder".as_ptr());
            let code = libc::dlsym(library, c"lzma_code".as_ptr());
            let end = libc::dlsym(library, c"lzma_end".as_ptr());
            if decoder.is_null() || code.is_null() || end.is_null() {
                libc::dlclose(library);
                return Err(Fail::Archive("liblzma.so.5 is missing a symbol".into()));
            }
            // SAFETY: each symbol was non-null. The C types are
            // `lzma_ret lzma_stream_decoder(lzma_stream *, uint64_t, uint32_t)`,
            // `lzma_ret lzma_code(lzma_stream *, lzma_action)`, and
            // `void lzma_end(lzma_stream *)`. `LzmaStream` is 136 bytes, which
            // was checked above and is the x86_64 layout of `lzma_stream`.
            let decoder: LzmaStreamDecoder = std::mem::transmute(decoder);
            let code: LzmaCode = std::mem::transmute(code);
            let end: LzmaEnd = std::mem::transmute(end);
            // SAFETY: a zeroed `lzma_stream` is the documented `LZMA_STREAM_INIT`.
            // The flags word `0x08` is `LZMA_CONCATENATED`. On failure,
            // `lzma_end` frees anything the call allocated, then the library
            // is closed. The memory cap is `XZ_MEM_LIMIT`, not "unlimited".
            let mut stream = std::mem::zeroed::<LzmaStream>();
            let ret = decoder(&mut stream, XZ_MEM_LIMIT, 0x08);
            if ret != 0 {
                end(&mut stream);
                libc::dlclose(library);
                return Err(Fail::Archive(format!("liblzma refused the stream ({ret})")));
            }
            // The stream is live. `input` is already allocated, so this move
            // does not allocate between success and the `Drop` that calls
            // `lzma_end`.
            Ok(Self {
                inner,
                stream,
                code,
                end,
                library,
                input,
                in_pos: 0,
                in_len: 0,
                eof: false,
                finished: false,
            })
        }
    }
}

#[cfg(unix)]
impl<R: Read> Read for XzDecoder<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() || self.finished {
            return Ok(0);
        }
        loop {
            if self.in_pos >= self.in_len && !self.eof {
                let n = self.inner.read(&mut self.input)?;
                self.in_pos = 0;
                self.in_len = n;
                if n == 0 {
                    self.eof = true;
                }
            }
            let action = if self.eof { 3 } else { 0 }; // LZMA_FINISH or LZMA_RUN
            let produced = unsafe {
                // SAFETY: `code` is `lzma_code`. `next_in` points into `input`,
                // which this value owns and which outlives the call. `next_out`
                // points at the caller's `out` buffer, which is valid for the
                // call. `action` is `LZMA_RUN` (0) or `LZMA_FINISH` (3).
                self.stream.next_in = self.input[self.in_pos..self.in_len].as_ptr();
                self.stream.avail_in = self.in_len - self.in_pos;
                self.stream.next_out = out.as_mut_ptr();
                self.stream.avail_out = out.len();
                let before_in = self.stream.avail_in;
                let before_out = self.stream.avail_out;
                let ret = (self.code)(&mut self.stream, action);
                self.in_pos += before_in - self.stream.avail_in;
                let produced = before_out - self.stream.avail_out;
                match ret {
                    0 | 2 | 3 | 4 => produced,
                    1 => {
                        self.finished = true;
                        produced
                    }
                    // LZMA_MEMLIMIT_ERROR. The dictionary does not fit the cap.
                    6 => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "liblzma memory limit",
                        ));
                    }
                    other => {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            format!("liblzma failed ({other})"),
                        ));
                    }
                }
            };
            if produced > 0 || self.finished {
                return Ok(produced);
            }
            if self.eof && self.in_pos >= self.in_len {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "xz stream ended early",
                ));
            }
        }
    }
}

#[cfg(unix)]
impl<R: Read> Drop for XzDecoder<R> {
    fn drop(&mut self) {
        unsafe {
            // SAFETY: `end` is `lzma_end` for the stream `open` created, and
            // `library` is that `dlopen` handle. `Drop` runs once.
            (self.end)(&mut self.stream);
            libc::dlclose(self.library);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn sha256_hex(bytes: &[u8]) -> String {
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        hex::encode(hasher.finalize())
    }

    fn zip_bytes(files: &[(&str, &[u8])], link: Option<(&str, &str)>) -> Vec<u8> {
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut cursor);
            let opts = zip::write::SimpleFileOptions::default();
            for (name, bytes) in files {
                zip.start_file(*name, opts).unwrap();
                zip.write_all(bytes).unwrap();
            }
            if let Some((name, target)) = link {
                zip.add_symlink(name, target, opts).unwrap();
            }
            zip.finish().unwrap();
        }
        cursor.into_inner()
    }

    fn tar_gz(files: &[(&str, &[u8])], link: Option<(&str, &str)>) -> Vec<u8> {
        let mut raw = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut raw);
            for (name, bytes) in files {
                let mut header = tar::Header::new_gnu();
                header.set_path(*name).unwrap();
                header.set_size(bytes.len() as u64);
                header.set_mode(0o644);
                header.set_cksum();
                builder.append(&header, &bytes[..]).unwrap();
            }
            if let Some((name, target)) = link {
                let mut header = tar::Header::new_gnu();
                header.set_entry_type(tar::EntryType::Symlink);
                header.set_path(name).unwrap();
                header.set_link_name(target).unwrap();
                header.set_size(0);
                header.set_mode(0o777);
                header.set_cksum();
                builder.append(&header, std::io::empty()).unwrap();
            }
            builder.finish().unwrap();
        }
        let mut out = Vec::new();
        let mut enc = flate2::write::GzEncoder::new(&mut out, flate2::Compression::default());
        enc.write_all(&raw).unwrap();
        enc.finish().unwrap();
        out
    }

    fn spec_for(bytes: &[u8], packed: Packed) -> Spec {
        Spec {
            url: "http://127.0.0.1/ffmpeg".into(),
            size: bytes.len() as u64,
            sha256: sha256_hex(bytes),
            packed,
            exe_name: "ffmpeg".into(),
            exe_bytes: 64,
            version: "test".into(),
        }
    }

    #[test]
    fn the_decoder_beside_the_exe_wins_and_path_is_not_a_place_we_look() {
        let tmp = tempfile::tempdir().unwrap();
        let beside = tmp.path().join("beside").join("ffmpeg");
        let data = tmp.path().join("data");
        let elsewhere = tmp.path().join("path-dir");
        fs::create_dir_all(beside.parent().unwrap()).unwrap();
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(&beside, b"beside").unwrap();
        fs::write(data.join("ffmpeg"), b"data").unwrap();
        fs::write(elsewhere.join("ffmpeg"), b"path").unwrap();
        let found = resolve_decoder(&beside, Some(&data)).unwrap();
        assert_eq!(fs::read(&found).unwrap(), b"beside");
        fs::remove_file(&beside).unwrap();
        let found = resolve_decoder(&beside, Some(&data)).unwrap();
        assert_eq!(fs::read(&found).unwrap(), b"data");
        assert_ne!(found, elsewhere.join("ffmpeg"));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("somewhere", &beside).unwrap();
            let err = resolve_decoder(&beside, Some(&data)).unwrap_err();
            assert!(matches!(err, LocateError::Link(_)), "{err:?}");
        }
    }

    #[test]
    fn a_short_disk_refuses_before_any_request() {
        let tmp = tempfile::tempdir().unwrap();
        let spec = linux_spec();
        let seen = Arc::new(Mutex::new(0u32));
        let seen2 = Arc::clone(&seen);
        let server = crate::llm::fake_http::serve(move |_req, _n| {
            *seen2.lock().unwrap() += 1;
            crate::llm::fake_http::Reply::new(500, Vec::new())
        });
        let mut spec = spec;
        spec.url = format!("{}/ffmpeg", server.base);
        let fetcher = Fetcher::allowing_plain_http_for_tests();
        let err = download_pinned(
            tmp.path(),
            &spec,
            &fetcher,
            &Control::default(),
            spec.size.saturating_sub(1),
        )
        .unwrap_err();
        assert_eq!(err, Fail::Space);
        assert_eq!(*seen.lock().unwrap(), 0);
        assert!(!installed_path(tmp.path(), &spec).exists());
    }

    #[test]
    fn a_hash_mismatch_deletes_the_partial_and_does_not_touch_ffmpeg() {
        let tmp = tempfile::tempdir().unwrap();
        let body = zip_bytes(&[("bin/ffmpeg", b"real-ffmpeg")], None);
        let spec = spec_for(&body, Packed::Zip);
        let dest = installed_path(tmp.path(), &spec);
        fs::create_dir_all(tmp.path()).unwrap();
        fs::write(&dest, b"already-installed").unwrap();
        let wrong = vec![0u8; body.len()];
        let server = crate::llm::fake_http::serve(move |_req, _n| {
            crate::llm::fake_http::Reply::new(200, wrong.clone())
        });
        let mut spec = spec;
        spec.url = format!("{}/ffmpeg.zip", server.base);
        let fetcher = Fetcher::allowing_plain_http_for_tests();
        let err = download_pinned(tmp.path(), &spec, &fetcher, &Control::default(), u64::MAX)
            .unwrap_err();
        assert_eq!(err, Fail::Hash);
        assert_eq!(fs::read(&dest).unwrap(), b"already-installed");
        let layout = Layout::new(tmp.path().to_path_buf());
        assert!(!layout.part(&spec.sha256).exists());
        assert!(!layout.blob(&spec.sha256).exists());
    }

    #[test]
    fn a_partial_file_resumes_with_range() {
        let tmp = tempfile::tempdir().unwrap();
        let body = zip_bytes(
            &[("bin/ffmpeg", b"resumed-ffmpeg"), ("bin/ffprobe", b"no")],
            None,
        );
        let spec = spec_for(&body, Packed::Zip);
        let layout = Layout::new(tmp.path().to_path_buf());
        fs::create_dir_all(layout.downloads_dir()).unwrap();
        let half = body.len() / 2;
        fs::write(layout.part(&spec.sha256), &body[..half]).unwrap();
        let meta = crate::llm::fetch::PartMeta {
            feature: "ffmpeg".into(),
            name: "ffmpeg".into(),
            size: spec.size,
            sha256: spec.sha256.clone(),
            revision: None,
            etag: None,
        };
        fs::write(
            layout.part_meta(&spec.sha256),
            serde_json::to_vec(&meta).unwrap(),
        )
        .unwrap();
        let payload = body.clone();
        let server = crate::llm::fake_http::serve(move |req, _n| {
            let start = crate::llm::fake_http::range_start(req).expect("Range") as usize;
            let rest = payload[start..].to_vec();
            let total = payload.len();
            crate::llm::fake_http::Reply::new(206, rest).header(
                "Content-Range",
                &format!("bytes {start}-{}/{}", total - 1, total),
            )
        });
        let mut spec = spec;
        spec.url = format!("{}/ffmpeg.zip", server.base);
        spec.exe_bytes = b"resumed-ffmpeg".len() as u64;
        let fetcher = Fetcher::allowing_plain_http_for_tests();
        let dest =
            download_pinned(tmp.path(), &spec, &fetcher, &Control::default(), u64::MAX).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"resumed-ffmpeg");
        assert!(!tmp.path().join("ffprobe").exists());
        let seen = server.seen.lock().unwrap();
        assert!(
            seen.iter()
                .all(|req| crate::llm::fake_http::range_start(req) == Some(half as u64)),
            "{seen:?}"
        );
    }

    #[test]
    fn an_archive_path_that_escapes_or_is_a_link_is_not_written() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        let zip_path = tmp.path().join("bad.zip");
        fs::write(
            &zip_path,
            zip_bytes(&[("../ffmpeg", b"escaped"), ("bin/ffmpeg", b"ok")], None),
        )
        .unwrap();
        let spec = Spec {
            url: String::new(),
            size: 1,
            sha256: "ab".into(),
            packed: Packed::Zip,
            exe_name: "ffmpeg".into(),
            exe_bytes: 64,
            version: "test".into(),
        };
        let dest = outside.join("ffmpeg");
        let err = extract_ffmpeg(&zip_path, &spec, &dest).unwrap_err();
        assert!(
            matches!(err, Fail::Archive(ref msg) if msg.contains("escapes")),
            "{err:?}"
        );
        assert!(!dest.exists());
        assert!(!tmp.path().join("ffmpeg").exists());

        let link_zip = tmp.path().join("link.zip");
        fs::write(
            &link_zip,
            zip_bytes(
                &[("bin/ffprobe", b"no")],
                Some(("bin/ffmpeg", "/tmp/elsewhere")),
            ),
        )
        .unwrap();
        let err = extract_ffmpeg(&link_zip, &spec, &dest).unwrap_err();
        assert!(
            matches!(err, Fail::Archive(ref msg) if msg.contains("link")),
            "{err:?}"
        );
        assert!(!dest.exists());
        assert!(dest.symlink_metadata().is_err());

        let packed = tar_gz(&[("bin/ffmpeg", b"from-tar")], None);
        let tar_path = tmp.path().join("ok.tar.gz");
        fs::write(&tar_path, &packed).unwrap();
        let mut spec = spec;
        spec.packed = Packed::TarGz;
        spec.exe_bytes = b"from-tar".len() as u64;
        extract_ffmpeg(&tar_path, &spec, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"from-tar");

        let linked = tar_gz(&[], Some(("bin/ffmpeg", "elsewhere")));
        let link_tar = tmp.path().join("link.tar.gz");
        fs::write(&link_tar, linked).unwrap();
        let err = extract_ffmpeg(&link_tar, &spec, &dest).unwrap_err();
        assert!(
            matches!(err, Fail::Archive(ref msg) if msg.contains("link")),
            "{err:?}"
        );
        assert_eq!(fs::read(&dest).unwrap(), b"from-tar");
    }

    #[cfg(unix)]
    #[test]
    fn a_tar_xz_extracts_only_the_ffmpeg_binary() {
        let tmp = tempfile::tempdir().unwrap();
        let raw = {
            let mut raw = Vec::new();
            {
                let mut builder = tar::Builder::new(&mut raw);
                for (name, bytes) in [
                    ("bin/ffmpeg", &b"xz-ffmpeg"[..]),
                    ("bin/ffprobe", &b"no"[..]),
                ] {
                    let mut header = tar::Header::new_gnu();
                    header.set_path(name).unwrap();
                    header.set_size(bytes.len() as u64);
                    header.set_mode(0o755);
                    header.set_cksum();
                    builder.append(&header, bytes).unwrap();
                }
                builder.finish().unwrap();
            }
            raw
        };
        let tar_path = tmp.path().join("pack.tar");
        fs::write(&tar_path, &raw).unwrap();
        let xz_path = tmp.path().join("pack.tar.xz");
        let status = std::process::Command::new("xz")
            .args(["-c", "-k"])
            .arg(&tar_path)
            .stdout(std::process::Stdio::from(
                fs::File::create(&xz_path).unwrap(),
            ))
            .status()
            .expect("xz");
        assert!(status.success());
        let spec = Spec {
            url: String::new(),
            size: 1,
            sha256: "ab".into(),
            packed: Packed::TarXz,
            exe_name: "ffmpeg".into(),
            exe_bytes: b"xz-ffmpeg".len() as u64,
            version: "test".into(),
        };
        let dest = tmp.path().join("ffmpeg");
        extract_ffmpeg(&xz_path, &spec, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"xz-ffmpeg");
        assert!(!tmp.path().join("ffprobe").exists());
    }

    #[cfg(unix)]
    fn xz_dict(payload: &[u8], dict: &str) -> Vec<u8> {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("in.bin");
        fs::write(&src, payload).unwrap();
        let output = std::process::Command::new("xz")
            .args(["-c", &format!("--lzma2=dict={dict}"), "--check=crc64"])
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
    fn a_256mib_dictionary_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let xz = xz_dict(b"x", "256MiB");
        assert!(
            xz.len() < 256,
            "the bomb should stay tiny, got {}",
            xz.len()
        );
        let path = tmp.path().join("bomb.tar.xz");
        fs::write(&path, &xz).unwrap();
        let spec = Spec {
            url: String::new(),
            size: xz.len() as u64,
            sha256: "ab".into(),
            packed: Packed::TarXz,
            exe_name: "ffmpeg".into(),
            exe_bytes: 64,
            version: "test".into(),
        };
        let err = extract_ffmpeg(&path, &spec, &tmp.path().join("ffmpeg")).unwrap_err();
        assert!(
            matches!(err, Fail::Archive(ref msg) if msg.contains("memory")),
            "{err:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_eight_mib_dictionary_and_the_pinned_archive_fit() {
        assert_eq!(XZ_MEM_LIMIT, 64 * 1024 * 1024);
        let tmp = tempfile::tempdir().unwrap();
        let mut raw = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut raw);
            let bytes: &[u8] = b"fits";
            let mut header = tar::Header::new_gnu();
            header.set_path("bin/ffmpeg").unwrap();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder.append(&header, bytes).unwrap();
            builder.finish().unwrap();
        }
        let xz = xz_dict(&raw, "8MiB");
        let path = tmp.path().join("ok.tar.xz");
        fs::write(&path, &xz).unwrap();
        let spec = Spec {
            url: String::new(),
            size: xz.len() as u64,
            sha256: "ab".into(),
            packed: Packed::TarXz,
            exe_name: "ffmpeg".into(),
            exe_bytes: 4,
            version: "test".into(),
        };
        let dest = tmp.path().join("ffmpeg");
        extract_ffmpeg(&path, &spec, &dest).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), b"fits");

        let pin = Path::new("/tmp/ffmpeg-pin/linux.tar.xz");
        if pin.is_file() {
            let file = crate::nofollow::open_read(pin).unwrap();
            let mut dec = XzDecoder::open(file).unwrap();
            let mut buf = [0u8; 4096];
            let n = std::io::Read::read(&mut dec, &mut buf).unwrap();
            assert!(n > 0, "the pinned archive did not decode under the limit");
        }
    }

    #[test]
    fn a_second_download_does_not_start_while_one_is_running() {
        let tmp = tempfile::tempdir().unwrap();
        fs::create_dir_all(tmp.path()).unwrap();
        let lock_path = tmp.path().join("ffmpeg.lock");
        let held = crate::llm::lock::try_lock_path(&lock_path)
            .unwrap()
            .expect("lock");
        let body = zip_bytes(&[("bin/ffmpeg", b"second")], None);
        let spec = spec_for(&body, Packed::Zip);
        let seen = Arc::new(Mutex::new(0u32));
        let seen2 = Arc::clone(&seen);
        let server = crate::llm::fake_http::serve(move |_req, _n| {
            *seen2.lock().unwrap() += 1;
            crate::llm::fake_http::Reply::new(200, body.clone())
        });
        let mut spec = spec;
        spec.url = format!("{}/ffmpeg.zip", server.base);
        spec.exe_bytes = b"second".len() as u64;
        let err = download_pinned(
            tmp.path(),
            &spec,
            &Fetcher::allowing_plain_http_for_tests(),
            &Control::default(),
            u64::MAX,
        )
        .unwrap_err();
        assert_eq!(err, Fail::Busy);
        assert_eq!(*seen.lock().unwrap(), 0);
        drop(held);
    }

    #[test]
    fn a_failed_replace_keeps_the_installed_ffmpeg() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("ffmpeg");
        fs::write(&dest, b"old").unwrap();
        replace_should_fail().store(true, std::sync::atomic::Ordering::Relaxed);
        let err = write_exe(&dest, b"new").unwrap_err();
        replace_should_fail().store(false, std::sync::atomic::Ordering::Relaxed);
        assert!(matches!(err, Fail::Archive(_)), "{err:?}");
        assert_eq!(fs::read(&dest).unwrap(), b"old");
    }

    #[test]
    fn the_pin_is_a_fixed_lgpl_release() {
        let _ = (linux_spec(), windows_spec());
        let spec = pinned_spec().expect("this test runs on a pinned platform");
        assert!(spec.url.contains(RELEASE_TAG), "{}", spec.url);
        assert!(!spec.url.contains("latest"), "{}", spec.url);
        assert_eq!(spec.version, VERSION);
        assert_eq!(spec.sha256.len(), 64);
        assert!(spec.url.contains("lgpl"), "{}", spec.url);
    }
}
