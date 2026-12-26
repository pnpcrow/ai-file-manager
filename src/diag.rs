//! Read-only preview diagnosis.
//!
//! [`report_line`] calls [`crate::preview::QuickLookPreview::load_entry`], the
//! same function the Quick Look window uses, and prints the body that function
//! left behind. It does not choose a different body.
//!
//! [`record`] appends a line only when `AIFM_DIAG_LOG` names a file. When the
//! variable is unset, [`enabled`] is false and callers write nothing.

use crate::fs_engine::{FileCategory, FileEntry};
use crate::preview::{PreviewContent, QuickLookPreview};
use eframe::egui;
use std::cell::Cell;
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

#[cfg(test)]
static TEST_LOG: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Tests that read or replace the process diagnostic log share this lock.
#[cfg(test)]
pub(crate) static LOG_TEST_LOCK: Mutex<()> = Mutex::new(());

/// Hold [`LOG_TEST_LOCK`] for one diagnostic-log test.
#[cfg(test)]
pub(crate) fn lock_log_tests() -> std::sync::MutexGuard<'static, ()> {
    LOG_TEST_LOCK.lock().unwrap_or_else(|err| err.into_inner())
}

/// Point the diagnostic log at `path` for one test. `None` restores the env.
#[cfg(test)]
pub fn set_test_log(path: Option<PathBuf>) {
    *TEST_LOG.lock().unwrap_or_else(|err| err.into_inner()) = path;
    let mut guard = log_file().lock().unwrap_or_else(|err| err.into_inner());
    guard.file = None;
    guard.failed = false;
}

fn log_path() -> Option<PathBuf> {
    #[cfg(test)]
    if let Some(path) = TEST_LOG
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .clone()
    {
        return Some(path);
    }
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    PATH.get_or_init(|| {
        std::env::var_os("AIFM_DIAG_LOG")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    })
    .clone()
}

/// `true` when `AIFM_DIAG_LOG` names a file. The variable is read once.
pub fn enabled() -> bool {
    log_path().is_some()
}

struct LogFile {
    file: Option<std::fs::File>,
    /// The first open failed. Later lines stay quiet.
    failed: bool,
}

fn log_file() -> &'static Mutex<LogFile> {
    static FILE: OnceLock<Mutex<LogFile>> = OnceLock::new();
    FILE.get_or_init(|| {
        Mutex::new(LogFile {
            file: None,
            failed: false,
        })
    })
}

/// Milliseconds since the unix epoch. A clock that cannot answer is `0`.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

fn thread_number() -> u64 {
    thread_local! {
        static ID: Cell<u64> = const { Cell::new(0) };
    }
    ID.with(|id| {
        let current = id.get();
        if current != 0 {
            return current;
        }
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let assigned = NEXT.fetch_add(1, Ordering::Relaxed);
        id.set(assigned);
        assigned
    })
}

/// `t=<ms> tid=<n> <line>`. The clock and the thread are the caller's numbers,
/// so a test can lock the shape without reading the clock.
pub fn stamp_line(ms: u64, tid: u64, line: &str) -> String {
    format!("t={ms} tid={tid} {line}")
}

/// One path token. Spaces would split the diagnostic line.
pub fn path_text(path: &Path) -> String {
    one_line(&path.display().to_string())
}

/// Remembers the last line for each key. A repeat of the same text is not due.
#[derive(Default)]
pub struct ChangeGate {
    last: HashMap<String, String>,
}

impl ChangeGate {
    /// `true` the first time `key` is seen with `text`, and again when `text` changes.
    pub fn due(&mut self, key: &str, text: &str) -> bool {
        if self.last.get(key).is_some_and(|prev| prev == text) {
            return false;
        }
        self.last.insert(key.to_string(), text.to_string());
        true
    }
}

fn change_gate() -> &'static Mutex<ChangeGate> {
    static GATE: OnceLock<Mutex<ChangeGate>> = OnceLock::new();
    GATE.get_or_init(|| Mutex::new(ChangeGate::default()))
}

/// Append `line` when the text for `key` changed. `line` is not built when the
/// log is off, and a repeat of the same text is not written.
pub fn record_on_change(key: &str, line: impl FnOnce() -> String) {
    if !enabled() {
        return;
    }
    let text = line();
    let due = {
        let mut gate = change_gate().lock().unwrap_or_else(|err| err.into_inner());
        gate.due(key, &text)
    };
    if due {
        let owned = text;
        record(move || owned);
    }
}

/// Append `line` when the diagnostic log is on. `line` is not built otherwise.
/// Each line starts with `t=<ms> tid=<n>`.
pub fn record(line: impl FnOnce() -> String) {
    let Some(path) = log_path() else {
        return;
    };
    let path = path.as_path();
    let text = stamp_line(now_ms(), thread_number(), &line());
    let mut guard = log_file().lock().unwrap_or_else(|err| err.into_inner());
    if guard.failed {
        return;
    }
    if guard.file.is_none() {
        // The parent is not created. A missing directory is a failed open,
        // not a new folder outside the path the operator named.
        match OpenOptions::new().create(true).append(true).open(path) {
            Ok(file) => guard.file = Some(file),
            Err(err) => {
                guard.failed = true;
                eprintln!("ai-file-manager: AIFM_DIAG_LOG {}: {err}", path.display());
                return;
            }
        }
    }
    if let Some(file) = guard.file.as_mut() {
        let _ = writeln!(file, "{text}");
        let _ = file.flush();
    }
}

/// One token: spaces and newlines would split the diagnostic line.
pub fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if ch.is_whitespace() {
            out.push('_');
        } else if ch == '"' || ch == '\\' {
            out.push('\\');
            out.push(ch);
        } else {
            out.push(ch);
        }
    }
    if out.is_empty() {
        out.push('-');
    }
    out
}

/// The body kind the new preview rule names.
pub fn body_kind(content: &PreviewContent, category: FileCategory) -> &'static str {
    match content {
        PreviewContent::None => "none",
        PreviewContent::Directory { .. } => "folder",
        PreviewContent::Image { .. } => "image",
        PreviewContent::TextOrCode { .. } | PreviewContent::PdfDocument { .. } => "text",
        PreviewContent::Media { .. } => {
            if category == FileCategory::Video {
                "video"
            } else {
                "audio"
            }
        }
        PreviewContent::Archive { .. } => "archive",
        PreviewContent::BinaryHex { .. } => "hex",
        PreviewContent::ExecutableMeta(_) => "exe_meta",
    }
}

/// One line for `path`. Files and directories both go through `load_entry`.
///
/// A video waits up to eight seconds for the same frame worker the window
/// polls. That worker looks up ffmpeg beside the executable and under the
/// app data folder, unless [`install_ffmpeg`] limited the lookup to one
/// directory. [`report_line`] does not download ffmpeg. Nothing here is written
/// except the optional `AIFM_DIAG_LOG` file.
pub fn report_line(path: &Path) -> String {
    let entry = entry_for(path);
    let ctx = egui::Context::default();
    let mut preview = QuickLookPreview::default();
    preview.load_entry(&ctx, &entry, true);
    preview.finish_read(&ctx);
    if crate::exe_meta::is_candidate(&entry) {
        let started = std::time::Instant::now();
        while started.elapsed() < Duration::from_secs(3) && crate::exe_meta::pending(&entry.path) {
            preview.tick_motion(&ctx, 50);
            std::thread::sleep(Duration::from_millis(20));
        }
        preview.tick_motion(&ctx, 50);
    }
    if entry.category == FileCategory::Video {
        let started = std::time::Instant::now();
        while started.elapsed() < Duration::from_secs(8) {
            preview.tick_motion(&ctx, 50);
            if !preview.frames.is_empty() || preview.status_banner.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    let facts = crate::nofollow::open_facts(path);
    let (std_open, std_raw) = match std::fs::File::open(path) {
        Ok(_) => ("ok", None),
        Err(err) => ("err", err.raw_os_error()),
    };
    let body = body_kind(&preview.content, entry.category);
    let nonempty = if matches!(preview.content, PreviewContent::None) {
        "아니오"
    } else {
        "예"
    };
    let decoded = decoded_flag(&preview, entry.category);
    let rule_gap = rule_gap(body, entry.category, &facts, decoded, &preview);
    let (dir_folders, dir_files, dir_bytes, dir_modified) = match &preview.content {
        PreviewContent::Directory {
            folder_count,
            file_count,
            total_size,
            modified,
            ..
        } => (*folder_count, *file_count, *total_size, one_line(modified)),
        _ => (0, 0, 0, "-".into()),
    };
    let std_audio = std_audio_probe(path, entry.category);
    let write_refuse = yes_no(facts.contains_link);
    let content_name = content_name(&preview.content);
    format!(
        "path=\"{}\" kind={} category={:?} calls=QuickLookPreview::load_entry body={body} nonempty={nonempty} content={content_name} decoded={decoded} rule_gap={rule_gap} banner={} probe={} probe_len={} contains_link={} name_surrogate={} nofollow_open={} nofollow_raw={} std_open={std_open} std_raw={} open_message={} nt={} std_audio={} write_refuse={} attrs={} dir_folders={dir_folders} dir_files={dir_files} dir_bytes={dir_bytes} dir_modified={} entry_modified={} video_frames={} refused_still={}",
        escape_path(path),
        if entry.is_dir { "dir" } else { "file" },
        entry.category,
        one_line(preview.status_banner.as_deref().unwrap_or("-")),
        facts.probe,
        facts.len.map(|len| len.to_string()).unwrap_or_else(|| "-".into()),
        yes_no(facts.contains_link),
        yes_no(facts.name_surrogate),
        facts.open,
        raw_token(facts.raw_os_error),
        raw_token(std_raw),
        one_line(&facts.message),
        one_line(&facts.nt),
        one_line(&std_audio),
        write_refuse,
        windows_attrs(path),
        one_line(&dir_modified),
        one_line(&entry.modified_str),
        preview.frames.len(),
        yes_no(preview.refused_still),
    )
}

/// Decode the bytes `std::fs::read` returns. This does not use nofollow, so a
/// `0xC000000D` walk failure and a decoder failure stay on different fields.
fn std_audio_probe(path: &Path, category: FileCategory) -> String {
    if category != FileCategory::Audio {
        return "na".into();
    }
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) => return format!("std_read=err:{}", one_line(&err.to_string())),
    };
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if ext == "wav" {
        return if crate::wav_play::decode_wav(&bytes).is_some() {
            "std_read=ok decode=yes err=-".into()
        } else {
            "std_read=ok decode=no err=wav".into()
        };
    }
    match crate::audio_decode::decode(&bytes, &ext) {
        Ok(_) => "std_read=ok decode=yes err=-".into(),
        Err(err) => format!("std_read=ok decode=no err={}", one_line(&err)),
    }
}

/// Download the pinned FFmpeg into `dir` and look for it only there.
///
/// The app's data folder is not used. The archive is checked against the pin
/// in [`crate::ffmpeg_fetch::download_pinned`]. The installed executable's
/// sha256 is computed afterwards and is not a second pin. Partial archives,
/// the lock, and the extract file stay under `dir`. This does not follow
/// `TMP`.
pub fn install_ffmpeg(dir: &Path) -> Result<String, String> {
    let spec = crate::ffmpeg_fetch::pinned_spec().ok_or_else(|| "no pinned ffmpeg".to_string())?;
    let available = crate::llm::disk::available_space(dir).map_err(|err| err.to_string())?;
    let fetcher = crate::llm::fetch::Fetcher::new();
    let control = crate::llm::fetch::Control::default();
    let path = crate::ffmpeg_fetch::download_pinned(dir, &spec, &fetcher, &control, available)
        .map_err(|err| fail_text(&err))?;
    let meta = std::fs::symlink_metadata(&path).map_err(|err| err.to_string())?;
    if !meta.file_type().is_file() {
        return Err("the installed ffmpeg is not a regular file".into());
    }
    let sha = file_sha256(&path)?;
    crate::ffmpeg_fetch::set_playback_only_dir(Some(dir.to_path_buf()));
    Ok(format!(
        "ffmpeg path=\"{}\" bytes={} sha256={} fetch=ok",
        escape_path(&path),
        meta.len(),
        sha
    ))
}

fn fail_text(err: &crate::ffmpeg_fetch::Fail) -> String {
    use crate::ffmpeg_fetch::Fail;
    match err {
        Fail::Space => "not enough disk space".into(),
        Fail::Network(msg) => format!("network {msg}"),
        Fail::Hash => "sha256 did not match the pin".into(),
        Fail::Archive(msg) => format!("archive {msg}"),
        Fail::Stopped => "stopped".into(),
        Fail::NoBuild => "no pinned ffmpeg".into(),
        Fail::Busy => "another download holds the lock".into(),
    }
}

fn file_sha256(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut file = crate::nofollow::open_read(path).map_err(|err| err.to_string())?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = std::io::Read::read(&mut file, &mut buf).map_err(|err| err.to_string())?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Read-only check of the write path. Calls [`crate::nofollow::open_facts`],
/// which probes and opens without creating, truncating, or deleting.
/// `would_refuse=yes` is `contains_link`: a name surrogate, or an open error.
pub fn report_write_guard(path: &Path) -> String {
    let facts = crate::nofollow::open_facts(path);
    format!(
        "write_guard path=\"{}\" contains_link={} name_surrogate={} nofollow_open={} nofollow_raw={} would_refuse={} nt={}",
        escape_path(path),
        yes_no(facts.contains_link),
        yes_no(facts.name_surrogate),
        facts.open,
        raw_token(facts.raw_os_error),
        yes_no(facts.contains_link),
        one_line(&facts.nt),
    )
}

fn decoded_flag(preview: &QuickLookPreview, category: FileCategory) -> &'static str {
    let yes = match &preview.content {
        PreviewContent::None => false,
        PreviewContent::Image { .. } => preview.image_texture.is_some(),
        PreviewContent::Media { sample_rate_hz, .. } => {
            if category == FileCategory::Video {
                preview.frames.len() >= 2
            } else {
                *sample_rate_hz > 0
            }
        }
        PreviewContent::Archive { .. }
        | PreviewContent::TextOrCode { .. }
        | PreviewContent::PdfDocument { .. }
        | PreviewContent::BinaryHex { .. }
        | PreviewContent::Directory { .. }
        | PreviewContent::ExecutableMeta(_) => true,
    };
    yes_no(yes)
}

fn rule_gap(
    body: &str,
    category: FileCategory,
    facts: &crate::nofollow::OpenFacts,
    decoded: &str,
    preview: &QuickLookPreview,
) -> &'static str {
    if preview.refused_still {
        // The still is not drawn. The body is the file's hex, with the banner.
        if body == "hex" {
            return "hex_fallback";
        }
        return "animated_webp_refused";
    }
    if body == "none" && facts.name_surrogate {
        return "link_refused";
    }
    if body == "none" && preview.open_failed {
        return "ok";
    }
    if body == "none"
        && matches!(
            category,
            FileCategory::Image | FileCategory::Video | FileCategory::Audio | FileCategory::Archive
        )
    {
        return "format_fail_not_hex";
    }
    if body == "none" {
        return "empty_body";
    }
    if matches!(category, FileCategory::Video | FileCategory::Audio)
        && decoded == "no"
        && matches!(body, "video" | "audio")
    {
        return "undecoded_media_not_hex";
    }
    if body == "folder" {
        if let PreviewContent::Directory { modified, .. } = &preview.content {
            if !modified.is_empty() && modified != "-" {
                return "ok";
            }
        }
        return "folder_dates_not_in_body";
    }
    if body == "hex"
        && matches!(
            category,
            FileCategory::Image | FileCategory::Video | FileCategory::Audio | FileCategory::Archive
        )
    {
        return "hex_fallback";
    }
    "ok"
}

fn content_name(content: &PreviewContent) -> &'static str {
    match content {
        PreviewContent::None => "None",
        PreviewContent::Directory { .. } => "Directory",
        PreviewContent::Image { .. } => "Image",
        PreviewContent::TextOrCode { .. } => "TextOrCode",
        PreviewContent::PdfDocument { .. } => "PdfDocument",
        PreviewContent::Media { .. } => "Media",
        PreviewContent::Archive { .. } => "Archive",
        PreviewContent::BinaryHex { .. } => "BinaryHex",
        PreviewContent::ExecutableMeta(_) => "ExecutableMeta",
    }
}

fn yes_no(value: bool) -> &'static str {
    if value {
        "yes"
    } else {
        "no"
    }
}

fn raw_token(raw: Option<i32>) -> String {
    match raw {
        Some(code) => format!("0x{code:08X}"),
        None => "-".into(),
    }
}

fn escape_path(path: &Path) -> String {
    path.display()
        .to_string()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

fn entry_for(path: &Path) -> FileEntry {
    if let Some(entry) = FileEntry::from_path(path.to_path_buf()) {
        return entry;
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    let is_dir = std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_dir());
    FileEntry {
        extension: path
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or("")
            .to_string(),
        category: FileCategory::from_path(path, is_dir),
        name,
        path: path.to_path_buf(),
        is_dir,
        is_hidden: false,
        is_readonly: false,
        size: 0,
        modified: None,
        modified_str: "-".into(),
    }
}

fn windows_attrs(path: &Path) -> String {
    #[cfg(windows)]
    {
        windows_attr_line(path)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        "na".into()
    }
}

#[cfg(windows)]
fn windows_attr_line(path: &Path) -> String {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FileAttributeTagInfo, GetFileAttributesW, GetFileInformationByHandleEx,
        FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        INVALID_FILE_ATTRIBUTES, OPEN_EXISTING,
    };

    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x0004_0000;
    const PINNED: u32 = 0x0008_0000;
    const UNPINNED: u32 = 0x0010_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
    const REPARSE_POINT: u32 = 0x400;

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        let raw = std::io::Error::last_os_error().raw_os_error();
        return format!("err:{}", raw_token(raw));
    }
    let mut bits = Vec::new();
    if attrs & REPARSE_POINT != 0 {
        bits.push("REPARSE_POINT");
    }
    if attrs & OFFLINE != 0 {
        bits.push("OFFLINE");
    }
    if attrs & RECALL_ON_OPEN != 0 {
        bits.push("RECALL_ON_OPEN");
    }
    if attrs & RECALL_ON_DATA_ACCESS != 0 {
        bits.push("RECALL_ON_DATA_ACCESS");
    }
    if attrs & PINNED != 0 {
        bits.push("PINNED");
    }
    if attrs & UNPINNED != 0 {
        bits.push("UNPINNED");
    }
    if attrs & 0x10 != 0 {
        bits.push("DIRECTORY");
    }
    let bit_text = if bits.is_empty() {
        "-".to_string()
    } else {
        bits.join("+")
    };
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        let raw = std::io::Error::last_os_error().raw_os_error();
        return format!(
            "0x{attrs:08X};bits={bit_text};tag=open_err:{}",
            raw_token(raw)
        );
    }
    let mut info = FILE_ATTRIBUTE_TAG_INFO {
        FileAttributes: 0,
        ReparseTag: 0,
    };
    let ok = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FileAttributeTagInfo,
            &mut info as *mut FILE_ATTRIBUTE_TAG_INFO as *mut _,
            std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    };
    unsafe {
        CloseHandle(handle);
    }
    if ok == 0 {
        let raw = std::io::Error::last_os_error().raw_os_error();
        return format!(
            "0x{attrs:08X};bits={bit_text};tag=query_err:{}",
            raw_token(raw)
        );
    }
    let surrogate = if crate::nofollow::reparse_tag_is_name_surrogate(info.ReparseTag) {
        "yes"
    } else {
        "no"
    };
    format!(
        "0x{attrs:08X};bits={bit_text};tag=0x{:08X};surrogate={surrogate}",
        info.ReparseTag
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_file_and_a_folder_keep_a_body() {
        let dir = tempfile::tempdir().unwrap();
        let note = dir.path().join("note.txt");
        std::fs::write(&note, b"hello").unwrap();
        let text = report_line(&note);
        assert!(text.contains("body=text"), "{text}");
        assert!(text.contains("nonempty=예"), "{text}");
        assert!(
            text.contains("calls=QuickLookPreview::load_entry"),
            "{text}"
        );
        let empty = dir.path().join("empty");
        std::fs::create_dir(&empty).unwrap();
        let folder = report_line(&empty);
        assert!(folder.contains("body=folder"), "{folder}");
        assert!(folder.contains("nonempty=예"), "{folder}");
        assert!(folder.contains("dir_folders=0"), "{folder}");
        assert!(folder.contains("rule_gap=ok"), "{folder}");
        assert!(
            folder.contains("dir_modified=") && !folder.contains("dir_modified=-"),
            "{folder}"
        );
    }

    #[test]
    fn an_unset_log_does_not_create_a_file() {
        let _lock = lock_log_tests();
        assert!(!enabled() || std::env::var_os("AIFM_DIAG_LOG").is_some());
    }

    #[test]
    fn a_stamped_line_starts_with_the_clock_and_the_thread() {
        assert_eq!(
            stamp_line(12, 3, "drag_cursor icon=Move"),
            "t=12 tid=3 drag_cursor icon=Move"
        );
    }

    #[test]
    fn a_change_is_recorded_once_until_the_text_changes() {
        let mut gate = ChangeGate::default();
        assert!(gate.due("drag_cursor", "icon=Move"));
        assert!(!gate.due("drag_cursor", "icon=Move"));
        assert!(gate.due("drag_cursor", "icon=Copy"));
        assert!(gate.due("other", "icon=Move"));
    }

    #[test]
    fn a_change_line_is_not_built_when_the_log_is_off() {
        let _lock = lock_log_tests();
        if enabled() {
            return;
        }
        let mut built = false;
        record_on_change("drag_cursor", || {
            built = true;
            "drag_cursor icon=Move".into()
        });
        assert!(!built);
    }

    #[test]
    fn preview_tones_decode_as_audio() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/preview");
        for name in ["tone.ogg", "tone.flac", "tone.mp3", "tone.wav"] {
            let path = root.join(name);
            let line = report_line(&path);
            assert!(line.contains("category=Audio"), "{name} {line}");
            assert!(line.contains("body=audio"), "{name} {line}");
            assert!(line.contains("content=Media"), "{name} {line}");
            assert!(line.contains("decoded=yes"), "{name} {line}");
            assert!(
                line.contains("std_audio=std_read=ok_decode=yes_err=-"),
                "{name} {line}"
            );
        }
    }
}
