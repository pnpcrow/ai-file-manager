use chrono::{DateTime, Local};
use md5::Md5;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use walkdir::WalkDir;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum FileCategory {
    ParentDir,
    Directory,
    Image,
    Video,
    Audio,
    Pdf,
    Document,
    Text,
    Code,
    Archive,
    Executable,
    Binary,
}

impl FileCategory {
    pub fn from_path(path: &Path, is_dir: bool) -> Self {
        if is_dir {
            return Self::Directory;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        match ext.as_str() {
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico" | "svg" | "tiff" | "tif" => {
                Self::Image
            }
            "mp4" | "mkv" | "avi" | "mov" | "webm" | "wmv" | "flv" | "m4v" | "mpeg" | "mpg" => {
                Self::Video
            }
            "mp3" | "wav" | "flac" | "ogg" | "aac" | "m4a" | "wma" | "opus" => Self::Audio,
            "pdf" => Self::Pdf,
            "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "hwp" | "hwpx" | "odt" | "ods"
            | "rtf" | "csv" => Self::Document,
            "txt" | "md" | "markdown" | "rst" | "log" | "ini" | "cfg" | "conf" | "env"
            | "license" => Self::Text,
            "rs" | "py" | "js" | "ts" | "tsx" | "jsx" | "c" | "cpp" | "cc" | "h" | "hpp" | "go"
            | "java" | "kt" | "cs" | "html" | "htm" | "css" | "scss" | "json" | "toml" | "yaml"
            | "yml" | "xml" | "sql" | "sh" | "bash" | "ps1" | "vue" | "svelte" | "rb" | "php"
            | "swift" | "dart" | "lua" => Self::Code,
            "zip" | "tar" | "gz" | "tgz" | "txz" | "tbz2" | "tzst" | "7z" | "rar" | "bz2"
            | "xz" | "zst" | "cab" | "iso" => Self::Archive,
            "exe" | "msi" | "bat" | "cmd" | "com" | "dll" | "sys" | "so" | "dylib" | "app"
            | "bin" => Self::Executable,
            _ => Self::Binary,
        }
    }

    pub fn icon_glyph(&self) -> &'static str {
        match self {
            Self::ParentDir => "⬆",
            Self::Directory => "📁",
            Self::Image => "🖼",
            Self::Video => "🎬",
            Self::Audio => "🎵",
            Self::Pdf => "📕",
            Self::Document => "📄",
            Self::Text => "📝",
            Self::Code => "💻",
            Self::Archive => "📦",
            Self::Executable => "⚙",
            Self::Binary => "🗎",
        }
    }

    pub fn badge_code(&self) -> &'static str {
        match self {
            Self::ParentDir => "UP",
            Self::Directory => "DIR",
            Self::Image => "IMG",
            Self::Video => "VID",
            Self::Audio => "AUD",
            Self::Pdf => "PDF",
            Self::Document => "DOC",
            Self::Text => "TXT",
            Self::Code => "SRC",
            Self::Archive => "ZIP",
            Self::Executable => "EXE",
            Self::Binary => "BIN",
        }
    }

    pub fn label(&self, lang: crate::config::Language) -> &'static str {
        lang.pick(match self {
            Self::ParentDir => [
                "상위 폴더",
                "Parent Dir",
                "親フォルダー",
                "上级文件夹",
                "Carpeta superior",
                "Übergeordneter Ordner",
            ],
            Self::Directory => [
                "폴더",
                "Folder",
                "フォルダー",
                "文件夹",
                "Carpeta",
                "Ordner",
            ],
            Self::Image => ["이미지", "Image", "画像", "图像", "Imagen", "Bild"],
            Self::Video => ["동영상", "Video", "動画", "视频", "Vídeo", "Video"],
            Self::Audio => ["오디오", "Audio", "オーディオ", "音频", "Audio", "Audio"],
            Self::Pdf => [
                "PDF 문서",
                "PDF Doc",
                "PDF 文書",
                "PDF 文档",
                "Documento PDF",
                "PDF-Dokument",
            ],
            Self::Document => [
                "오피스/문서",
                "Document",
                "オフィス/文書",
                "办公/文档",
                "Documento",
                "Dokument",
            ],
            Self::Text => ["텍스트", "Text", "テキスト", "文本", "Texto", "Text"],
            Self::Code => [
                "소스 코드",
                "Source Code",
                "ソースコード",
                "源代码",
                "Código fuente",
                "Quellcode",
            ],
            Self::Archive => [
                "압축 파일",
                "Archive",
                "アーカイブ",
                "压缩文件",
                "Archivo comprimido",
                "Archiv",
            ],
            Self::Executable => [
                "실행 파일",
                "Executable",
                "実行ファイル",
                "可执行文件",
                "Ejecutable",
                "Programmdatei",
            ],
            Self::Binary => [
                "일반/바이너리",
                "Binary",
                "バイナリ",
                "二进制",
                "Binario",
                "Binärdatei",
            ],
        })
    }

    /// The design's colour kind of this category, as the file list colours its icons.
    /// Video and audio have no colour of their own there, and executables share the
    /// archive colour.
    pub fn file_kind(&self) -> crate::ui_kit::FileKind {
        use crate::ui_kit::FileKind;
        match self {
            Self::Directory => FileKind::Folder,
            Self::Image => FileKind::Image,
            Self::Pdf => FileKind::Pdf,
            Self::Document | Self::Text => FileKind::Document,
            Self::Code => FileKind::Code,
            Self::Archive | Self::Executable => FileKind::Archive,
            Self::ParentDir | Self::Video | Self::Audio | Self::Binary => FileKind::Other,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub path: PathBuf,
    pub extension: String,
    pub category: FileCategory,
    pub is_dir: bool,
    pub is_hidden: bool,
    pub is_readonly: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub modified_str: String,
}

impl FileEntry {
    pub fn parent_entry(parent_path: PathBuf) -> Self {
        Self {
            name: "..".to_string(),
            path: parent_path,
            extension: String::new(),
            category: FileCategory::ParentDir,
            is_dir: true,
            is_hidden: false,
            is_readonly: false,
            size: 0,
            modified: None,
            modified_str: String::new(),
        }
    }

    pub fn from_path(path: PathBuf) -> Option<Self> {
        let metadata = fs::metadata(&path).ok()?;
        let is_dir = metadata.is_dir();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| path.to_string_lossy().to_string());
        let extension = if is_dir {
            String::new()
        } else {
            path.extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_string()
        };
        let category = FileCategory::from_path(&path, is_dir);
        let is_hidden = name.starts_with('.');
        let is_readonly = metadata.permissions().readonly();
        let size = if is_dir { 0 } else { metadata.len() };
        let modified = metadata.modified().ok();
        let modified_str = modified
            .map(|st| {
                let dt: DateTime<Local> = st.into();
                dt.format("%Y-%m-%d %H:%M").to_string()
            })
            .unwrap_or_else(|| "-".to_string());

        Some(Self {
            name,
            path,
            extension,
            category,
            is_dir,
            is_hidden,
            is_readonly,
            size,
            modified,
            modified_str,
        })
    }

    pub fn formatted_size(&self) -> String {
        if self.category == FileCategory::ParentDir {
            return "<UP-DIR>".to_string();
        }
        if self.is_dir {
            return "<DIR>".to_string();
        }
        format_bytes(self.size)
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;

    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortColumn {
    Name,
    Category,
    Size,
    Modified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortSpec {
    pub column: SortColumn,
    pub ascending: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        Self {
            column: SortColumn::Name,
            ascending: true,
        }
    }
}

pub fn read_directory_entries(
    dir: &Path,
    sort: SortSpec,
    filter: &str,
    show_hidden: bool,
) -> Result<Vec<FileEntry>, String> {
    let read_dir =
        fs::read_dir(dir).map_err(|e| format!("Failed to read {}: {}", dir.display(), e))?;
    let mut entries = Vec::new();

    let filter_lower = filter.trim().to_lowercase();

    for item in read_dir.flatten() {
        if let Some(entry) = FileEntry::from_path(item.path()) {
            if !show_hidden && entry.is_hidden {
                continue;
            }
            if !filter_lower.is_empty()
                && !entry.name.to_lowercase().contains(&filter_lower)
                && !entry.extension.to_lowercase().contains(&filter_lower)
            {
                continue;
            }
            entries.push(entry);
        }
    }

    entries.sort_by(|a, b| {
        // Keep directories before regular files (Commander standard)
        if a.is_dir != b.is_dir {
            return b.is_dir.cmp(&a.is_dir);
        }
        let ord = match sort.column {
            SortColumn::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
            SortColumn::Category => a
                .category
                .cmp(&b.category)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
            SortColumn::Size => a
                .size
                .cmp(&b.size)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
            SortColumn::Modified => a
                .modified
                .cmp(&b.modified)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
        };
        if sort.ascending {
            ord
        } else {
            ord.reverse()
        }
    });

    if let Some(parent) = dir.parent() {
        entries.insert(0, FileEntry::parent_entry(parent.to_path_buf()));
    }

    Ok(entries)
}

pub fn list_available_drives() -> Vec<PathBuf> {
    let mut drives = Vec::new();
    #[cfg(target_os = "windows")]
    {
        for letter in b'A'..=b'Z' {
            let root = format!("{}:\\", letter as char);
            let p = PathBuf::from(&root);
            if p.exists() {
                drives.push(p);
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        drives.push(PathBuf::from("/"));
        if let Some(home) = dirs::home_dir() {
            drives.push(home);
        }
    }
    drives
}

/// The copy or move was refused because the destination is the source,
/// or a folder inside the source.
pub const COPIED_INTO_ITSELF: &str = "cannot copy or move an item into itself";

/// `dst` is `src`, or a folder inside `src`, after each existing component is
/// canonicalized. A symlink or junction is followed before a later `..`, so
/// `link/../secret` is the link target's sibling, not the link's sibling.
/// A trailing separator does not make them different. On Windows the
/// comparison ignores letter case.
pub fn destination_is_inside_source(src: &Path, dst: &Path) -> bool {
    let src_norm = normalized_copy_path(src);
    let dst_norm = normalized_copy_path(dst);
    let src_parts = path_components(&src_norm);
    let dst_parts = path_components(&dst_norm);
    dst_parts.len() >= src_parts.len() && names_match(&src_parts, &dst_parts[..src_parts.len()])
}

/// `dst` is `src`, or a path under `src`, after folding `.` and `..` only.
/// A symlink is not followed. A `..` that would climb out of the path is
/// treated as inside, so the caller refuses the copy.
pub fn lexical_destination_inside_source(src: &Path, dst: &Path) -> bool {
    let Some(src_parts) = fold_lexical_parts(src) else {
        return true;
    };
    let Some(dst_parts) = fold_lexical_parts(dst) else {
        return true;
    };
    dst_parts.len() >= src_parts.len() && names_match(&src_parts, &dst_parts[..src_parts.len()])
}

fn fold_lexical_parts(path: &Path) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if out.last().is_some_and(|part| part != "/" && part != "\\") {
                    out.pop();
                } else {
                    return None;
                }
            }
            other => out.push(other.as_os_str().to_string_lossy().into_owned()),
        }
    }
    Some(out)
}

/// The two paths name the same place after [`normalized_copy_path`].
pub fn same_copy_place(left: &Path, right: &Path) -> bool {
    destination_is_inside_source(left, right) && destination_is_inside_source(right, left)
}

fn path_components(path: &Path) -> Vec<String> {
    path.components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect()
}

/// Windows compares with `CompareStringOrdinal` (ignore case). That is not the
/// volume's linguistic table: `ß` does not match `ss`, and `İ` follows the
/// ordinal table, which can still disagree with `LCMapString`.
fn names_match(left: &[String], right: &[String]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(left, right)| name_eq(left, right))
}

fn name_eq(left: &str, right: &str) -> bool {
    #[cfg(windows)]
    {
        ordinal_eq_ignore_case(left, right)
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

#[cfg(windows)]
fn ordinal_compare(left: &str, right: &str) -> i32 {
    use windows_sys::Win32::Globalization::CompareStringOrdinal;
    let left: Vec<u16> = left.encode_utf16().collect();
    let right: Vec<u16> = right.encode_utf16().collect();
    // SAFETY: both buffers are valid UTF-16 for the lengths passed. The call
    // does not write them. 2 is equal, 1 is less, 3 is greater, 0 is failure.
    unsafe {
        CompareStringOrdinal(
            left.as_ptr(),
            left.len() as i32,
            right.as_ptr(),
            right.len() as i32,
            1,
        )
    }
}

#[cfg(windows)]
fn ordinal_eq_ignore_case(left: &str, right: &str) -> bool {
    use windows_sys::Win32::Globalization::CSTR_EQUAL;
    ordinal_compare(left, right) == CSTR_EQUAL
}

fn normalized_copy_path(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|dir| dir.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    resolve_copy_path(&absolute)
}

/// Follows each existing component, including a symlink or a junction, and
/// only then applies `..`. A component that is not on disk yet is appended.
fn resolve_copy_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !out.pop() {
                    out.push(component);
                }
            }
            std::path::Component::Normal(name) => {
                let next = out.join(name);
                if fs::symlink_metadata(&next).is_ok() {
                    if let Ok(canon) = dunce::canonicalize(&next) {
                        out = canon;
                        continue;
                    }
                }
                out.push(name);
            }
            other => out.push(other),
        }
    }
    if out.as_os_str().is_empty() {
        path.to_path_buf()
    } else {
        out
    }
}

#[cfg(test)]
thread_local! {
    static COPY_DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static COPY_DEPTH_LIMIT: std::cell::Cell<u32> = const { std::cell::Cell::new(u32::MAX) };
}

/// Stops a recursive copy after `limit` entries so a missing self-copy check
/// cannot hang a test. Production leaves the limit unset.
#[cfg(test)]
pub(crate) struct CopyDepthLimit {
    previous: u32,
}

#[cfg(test)]
impl CopyDepthLimit {
    pub(crate) fn set(limit: u32) -> Self {
        let previous = COPY_DEPTH_LIMIT.with(|slot| slot.replace(limit));
        Self { previous }
    }
}

#[cfg(test)]
impl Drop for CopyDepthLimit {
    fn drop(&mut self) {
        COPY_DEPTH_LIMIT.with(|slot| slot.set(self.previous));
    }
}

struct CopyDepth;

impl CopyDepth {
    fn enter() -> Result<Self, String> {
        #[cfg(test)]
        {
            let depth = COPY_DEPTH.with(|slot| slot.get());
            let limit = COPY_DEPTH_LIMIT.with(|slot| slot.get());
            if depth >= limit {
                return Err("copy depth limit".to_string());
            }
            COPY_DEPTH.with(|slot| slot.set(depth + 1));
        }
        Ok(Self)
    }
}

#[cfg(test)]
impl Drop for CopyDepth {
    fn drop(&mut self) {
        COPY_DEPTH.with(|slot| slot.set(slot.get().saturating_sub(1)));
    }
}

// Directories this copy has already entered, by device and inode or by
// Windows volume serial and file id. A link back to one of them, or to a
// folder that contains one, is copied as a link. Production used to follow
// `self → .` and `up → ..` with no cap.
thread_local! {
    static COPY_DIR_STACK: std::cell::RefCell<Vec<(EntryKey, PathBuf)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

struct CopyDirFrame;

impl CopyDirFrame {
    fn push(id: EntryKey, path: PathBuf) -> Self {
        COPY_DIR_STACK.with(|stack| stack.borrow_mut().push((id, path)));
        Self
    }
}

impl Drop for CopyDirFrame {
    fn drop(&mut self) {
        COPY_DIR_STACK.with(|stack| {
            stack.borrow_mut().pop();
        });
    }
}

fn copy_dir_seen(id: &EntryKey) -> bool {
    COPY_DIR_STACK.with(|stack| stack.borrow().iter().any(|(saved, _)| saved == id))
}

/// The directory `path` names after a symlink or junction is followed.
/// A file, a broken link, and a missing path are `None`.
fn directory_identity(path: &Path) -> Option<EntryKey> {
    // A test can report one id for a second path. A bind mount is that
    // situation: the path text differs, and the device and inode do not.
    #[cfg(test)]
    if let Some(id) = forced_directory_id(path) {
        return Some(id);
    }
    #[cfg(unix)]
    {
        let meta = fs::metadata(path).ok()?;
        if !meta.is_dir() {
            return None;
        }
        entry_key(path, &meta)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        // No `FILE_FLAG_OPEN_REPARSE_POINT`: the id is the target directory,
        // so a link to a folder already on the stack matches that folder.
        let file = fs::OpenOptions::new()
            .access_mode(0)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_dir() {
            return None;
        }
        file_id_key(&file)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        None
    }
}

/// `path` is a link whose target is a directory this copy is already inside,
/// or a directory that contains one of those. Following it would nest forever.
fn link_reenters_copy(path: &Path) -> bool {
    if !path_is_link(path) {
        return false;
    }
    let Some(target) = dunce::canonicalize(path).ok() else {
        return false;
    };
    if directory_identity(path).is_some_and(|id| copy_dir_seen(&id)) {
        return true;
    }
    COPY_DIR_STACK.with(|stack| {
        stack
            .borrow()
            .iter()
            .any(|(_, stacked)| destination_is_inside_source(&target, stacked))
    })
}

/// A copy or move failure. `Failed to create` and a failed lock-time
/// refresh keep the path and the operating-system sentence apart. Joining
/// them with `: ` and splitting that text again cannot tell a colon in the
/// path from one in the sentence.
#[derive(Debug, Clone)]
pub struct CopyReport {
    text: String,
    create: Option<(String, String)>,
    refresh_lock: Option<(String, String)>,
}

impl CopyReport {
    fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            create: None,
            refresh_lock: None,
        }
    }

    fn create(path: &Path, err: &std::io::Error) -> Self {
        let path = path.display().to_string();
        let os = err.to_string();
        Self {
            text: format!("Failed to create {path}: {os}"),
            create: Some((path, os)),
            refresh_lock: None,
        }
    }

    /// The lock path and the operating-system sentence. The display text
    /// stays the English sentence the engine already returned, so a search
    /// for `lock time` still finds it. Neither field is cut out of `text`.
    fn refresh_lock(path: &Path, err: &std::io::Error) -> Self {
        let path = path.display().to_string();
        let os = err.to_string();
        Self {
            text: format!("Failed to refresh the link copy lock {path}: {os}"),
            create: None,
            refresh_lock: Some((path, os)),
        }
    }

    /// The parent path and the operating-system sentence, when this is a
    /// create failure. Neither field is cut out of `text`.
    pub fn failed_create(&self) -> Option<(&str, &str)> {
        self.create
            .as_ref()
            .map(|(path, os)| (path.as_str(), os.as_str()))
    }

    /// The lock path and the operating-system sentence, when a refresh of
    /// the link-copy lock failed. Neither field is cut out of `text`.
    pub fn failed_refresh_lock(&self) -> Option<(&str, &str)> {
        self.refresh_lock
            .as_ref()
            .map(|(path, os)| (path.as_str(), os.as_str()))
    }

    /// Replaces the display text. The stored path and sentence stay. A test
    /// uses this so a splitter of the display text cannot look correct.
    #[cfg(test)]
    pub(crate) fn set_text(&mut self, text: impl Into<String>) {
        self.text = text.into();
    }

    /// [`Self::create`] for tests in other modules.
    #[cfg(test)]
    pub(crate) fn create_for_test(path: &Path, err: &std::io::Error) -> Self {
        Self::create(path, err)
    }

    /// [`Self::refresh_lock`] for tests in other modules.
    #[cfg(test)]
    pub(crate) fn refresh_lock_for_test(path: &Path, err: &std::io::Error) -> Self {
        Self::refresh_lock(path, err)
    }
}

impl std::fmt::Display for CopyReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.text)
    }
}

impl std::ops::Deref for CopyReport {
    type Target = str;

    fn deref(&self) -> &str {
        &self.text
    }
}

impl AsRef<str> for CopyReport {
    fn as_ref(&self) -> &str {
        &self.text
    }
}

impl PartialEq<str> for CopyReport {
    fn eq(&self, other: &str) -> bool {
        self.text == other
    }
}

impl PartialEq<&str> for CopyReport {
    fn eq(&self, other: &&str) -> bool {
        self.text == *other
    }
}

impl From<String> for CopyReport {
    fn from(text: String) -> Self {
        Self::plain(text)
    }
}

impl From<&str> for CopyReport {
    fn from(text: &str) -> Self {
        Self::plain(text)
    }
}

fn ensure_parent(path: &Path) -> Result<(), CopyReport> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).map_err(|err| CopyReport::create(parent, &err))?;
        }
    }
    Ok(())
}

/// Copies the link, not the directory it points at. The stored target text
/// (`self → .`, `up → ..`) is left as it was.
fn copy_symlink_node(src: &Path, dst: &Path) -> Result<u64, CopyReport> {
    let target = fs::read_link(src).map_err(|e| {
        CopyReport::plain(format!(
            "Failed to copy link {} to {}: {e}",
            src.display(),
            dst.display()
        ))
    })?;
    ensure_parent(dst)?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&target, dst).map_err(|e| {
            CopyReport::plain(format!(
                "Failed to copy link {} to {}: {e}",
                src.display(),
                dst.display()
            ))
        })?;
    }
    #[cfg(windows)]
    {
        let dir = fs::metadata(src).is_ok_and(|meta| meta.is_dir());
        restore_symlink(dst, &target, dir).map_err(CopyReport::from)?;
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = target;
        return Err(CopyReport::plain(format!(
            "Failed to copy link {} to {}",
            src.display(),
            dst.display()
        )));
    }
    Ok(0)
}

/// Same device and inode, or the same Windows volume serial and file id.
fn same_file_identity(src: &Path, dst: &Path) -> bool {
    let (Ok(src_meta), Ok(dst_meta)) = (fs::symlink_metadata(src), fs::symlink_metadata(dst))
    else {
        return false;
    };
    match (entry_key(src, &src_meta), entry_key(dst, &dst_meta)) {
        (Some(src_id), Some(dst_id)) => src_id == dst_id,
        _ => false,
    }
}

/// A same-folder temporary name claimed with `create_new`. The handle stays
/// open until the bytes are written, so nothing looks the path up again.
/// Drop closes that handle and removes the name unless the copy has already
/// renamed it onto the destination, or the destination was removed and the
/// rename that should have put this file there failed. That second case
/// keeps the only remaining bytes.
struct ClaimedTemp {
    path: PathBuf,
    file: Option<fs::File>,
    /// Identity captured when Windows closes the handle before `ReplaceFileW`.
    /// Drop still refuses a different file at `path`.
    file_stamp: Option<EntryStamp>,
    lock_path: Option<PathBuf>,
    lock_file: Option<fs::File>,
    keep: bool,
}

impl Drop for ClaimedTemp {
    fn drop(&mut self) {
        if self.keep {
            self.file.take();
            return;
        }
        if let Some(file) = self.file.take() {
            release_open_file(&self.path, file);
        } else if let Some(stamp) = self.file_stamp.take() {
            let _ = remove_confirmed_name(&self.path, &stamp);
        }
        self.release_lock();
    }
}

impl ClaimedTemp {
    /// Removes the lock when the name is still the file this handle created.
    fn release_lock(&mut self) {
        if let (Some(path), Some(file)) = (self.lock_path.take(), self.lock_file.take()) {
            release_open_file(&path, file);
        }
    }
}

/// Deletes `path` only when it is still the file `file` has open. A different
/// file that has taken the name is left in place. An identity that cannot be
/// read is not deleted either: a path delete would be a guess.
fn release_open_file(path: &Path, file: fs::File) {
    #[cfg(test)]
    if let Some(hook) = RELEASE_SWAP.with(|slot| slot.take()) {
        hook(path);
    }
    if let Some(stamp) = identity_of_open_handle(&file) {
        let _ = unlink_claimed_lock(path, &file, &stamp);
    }
    drop(file);
}

fn file_copy_temp(dst: &Path) -> Result<ClaimedTemp, String> {
    let parent = dst
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let base = dst
        .file_name()
        .unwrap_or(std::ffi::OsStr::new("file"))
        .to_string_lossy();
    let pid = std::process::id();
    let secs = file_copy_secs();
    // Leftover locks from a volume that cannot give a file id are not
    // deleted when the copy drops. Seconds in the name keep those leftovers
    // out of this attempt's slots. A lock that is still ours and already
    // old is removed here, so a clock that repeats a second can reuse it.
    sweep_stale_file_copy_locks(parent);
    for n in 0..1000u32 {
        // `aifmv1` is this app's marker, the same token a link-copy name
        // carries. A file that only looks like `aifm-filecopy` is not reclaimed.
        // `{secs}` is the Unix second. Without it, one process keeps using
        // `0..1000` and abandoned locks fill that range for good.
        let path = parent.join(format!(".{base}.aifm-filecopy-aifmv1-{pid}-{secs}-{n}"));
        let lock = parent.join(format!(
            ".{base}.aifm-filecopy-aifmv1-{pid}-{secs}-{n}.lock"
        ));
        // `create_new` is the claim. A check then a later create can take a
        // name another copy just made, and would truncate that file.
        match exclusive_write_options().open(&path) {
            Ok(file) => match claim_file_copy_lock(&lock) {
                Ok(lock_file) => {
                    return Ok(ClaimedTemp {
                        path,
                        file: Some(file),
                        file_stamp: None,
                        lock_path: Some(lock),
                        lock_file: Some(lock_file),
                        keep: false,
                    });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    release_open_file(&path, file);
                    continue;
                }
                Err(err) => {
                    release_open_file(&path, file);
                    return Err(format!(
                        "No temporary name next to {}: {err}",
                        dst.display()
                    ));
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(format!(
                    "No temporary name next to {}: {err}",
                    dst.display()
                ));
            }
        }
    }
    Err(format!("No temporary name next to {}", dst.display()))
}

/// The lock beside a file-copy temp. Its body is [`link_lock_body`], so
/// reclaim can tell this computer from another machine that reused the shape.
/// `create_new` plus, on Windows, delete sharing. Drop still holds the
/// handle, so another file can take the name. The id check then leaves that
/// file in place.
fn exclusive_write_options() -> fs::OpenOptions {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE);
    }
    options
}

fn claim_file_copy_lock(lock: &Path) -> std::io::Result<fs::File> {
    let mut file = exclusive_write_options().open(lock)?;
    if let Err(err) = file.write_all(link_lock_body().as_bytes()) {
        release_open_file(lock, file);
        return Err(err);
    }
    Ok(file)
}

/// Writes `src` into the handle `file_copy_temp` is still holding. A second
/// open of that path can land on a different file if the name was replaced,
/// and a dead process would leave the name for [`reclaim_link_copies_in`].
fn write_claimed_copy(
    src: &Path,
    tmp: &Path,
    out: &mut fs::File,
    lock: &Path,
    lock_file: &fs::File,
) -> Result<u64, CopyReport> {
    #[cfg(test)]
    if COPY_BYTES_FAILS.with(|slot| slot.replace(false)) {
        return Err(CopyReport::plain(format!(
            "Failed to copy {} to {}: copy bytes",
            src.display(),
            tmp.display()
        )));
    }
    let failed = |err: std::io::Error| {
        format!(
            "Failed to copy {} to {}: {err}",
            src.display(),
            tmp.display()
        )
    };
    let mut input = fs::File::open(src).map_err(failed)?;
    let meta = input.metadata().map_err(failed)?;
    // The lock time moves on this handle, including when the source is empty
    // and the loop writes no chunk. A path reopen would stamp whatever file
    // now has the lock's name.
    let mut last_touch = SystemTime::UNIX_EPOCH;
    touch_link_lock(lock_file, lock, &mut last_touch, true)?;
    let mut buf = [0u8; 64 * 1024];
    let mut bytes = 0u64;
    loop {
        let n = input.read(&mut buf).map_err(failed)?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(failed)?;
        bytes += n as u64;
        touch_link_lock(lock_file, lock, &mut last_touch, false)?;
    }
    out.flush().map_err(failed)?;
    finish_open_copy(out, &meta, src, tmp)?;
    Ok(bytes)
}

/// `fs::copy` onto an existing file truncates it first. When that file is a
/// hard link of the source, the truncate wipes the source and the copy
/// reports `Ok(0)`. The bytes go to a new file in the same folder, and that
/// name then replaces `dst`.
fn copy_file_via_temp(src: &Path, dst: &Path) -> Result<u64, CopyReport> {
    let mut tmp = file_copy_temp(dst)?;
    let path = tmp.path.clone();
    let lock_path = tmp
        .lock_path
        .clone()
        .ok_or_else(|| format!("Failed to copy {} to {}", src.display(), dst.display()))?;
    let lock_file = tmp
        .lock_file
        .as_ref()
        .and_then(|file| file.try_clone().ok())
        .ok_or_else(|| format!("Failed to copy {} to {}", src.display(), dst.display()))?;
    let Some(out) = tmp.file.as_mut() else {
        return Err(CopyReport::plain(format!(
            "Failed to copy {} to {}",
            src.display(),
            dst.display()
        )));
    };
    let bytes = write_claimed_copy(src, &path, out, &lock_path, &lock_file)?;
    // Unix renames this open file. Closing first lets another name take the
    // path, and the rename then moves that other file onto `dst` or drops
    // the inode that holds these bytes. Windows `ReplaceFileW` cannot
    // replace a file whose handle is still open, so the handle closes only
    // on that platform, and only after the bytes are already in the file.
    // The identity is kept so a failed replace still deletes this file and
    // not a different one that took the name.
    #[cfg(windows)]
    {
        if let Some(file) = tmp.file.take() {
            tmp.file_stamp = identity_of_open_handle(&file);
        }
    }
    if let Err(err) = replace_copied_file(&path, dst) {
        // The destination is already gone. This file is the copy.
        if !path_present(dst) {
            tmp.keep = true;
        }
        return Err(err.into());
    }
    tmp.keep = true;
    tmp.release_lock();
    Ok(bytes)
}

fn rename_over(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    if REPLACE_RENAMES_LEFT.with(|slot| {
        let left = slot.get();
        if left == 0 {
            false
        } else {
            slot.set(left - 1);
            true
        }
    }) {
        return Err(std::io::Error::other("rename"));
    }
    #[cfg(test)]
    if let Some(hook) = BEFORE_RENAME.with(|slot| slot.take()) {
        hook(from);
    }
    fs::rename(from, to)
}

fn replace_kept_error(dst: &Path, tmp: &Path, err: impl std::fmt::Display) -> String {
    format!(
        "Failed to replace {} with {}. The copy remains at {}: {err}",
        dst.display(),
        tmp.display(),
        tmp.display()
    )
}

fn replace_copied_file(tmp: &Path, dst: &Path) -> Result<(), String> {
    // `ReplaceFileW` swaps the names without deleting `dst` first. A failed
    // call leaves both files. The rename fallback is what can remove `dst`
    // and then fail, and that path keeps `tmp`.
    #[cfg(windows)]
    if replace_file_win(tmp, dst) {
        return Ok(());
    }
    if rename_over(tmp, dst).is_ok() {
        return Ok(());
    }
    let meta = match fs::symlink_metadata(dst) {
        Ok(meta) => meta,
        Err(err) => return Err(replace_kept_error(dst, tmp, err)),
    };
    if meta.is_dir() || is_link(&meta) {
        return Err(format!(
            "Failed to replace {} with {}",
            dst.display(),
            tmp.display()
        ));
    }
    // Another computer can move the temp aside once the lock looks stale.
    // Deleting `dst` then leaves nothing: the rename has no file to put back.
    #[cfg(test)]
    if let Some(hook) = BEFORE_DEST_REMOVE.with(|slot| slot.take()) {
        hook(tmp);
    }
    if !path_present(tmp) {
        return Err(replace_kept_error(dst, tmp, "the temporary copy is gone"));
    }
    // Open the temp and read its id before `dst` is deleted. A file that
    // takes the temp's name in the gap after `path_present` is not this
    // copy. A missing id is the same refusal. The handle stays open across
    // the check so the id is the file that was opened, not a later lookup.
    let opened = match fs::File::open(tmp) {
        Ok(file) => file,
        Err(_) => return Err(replace_kept_error(dst, tmp, "the temporary copy is gone")),
    };
    let Some(stamp) = identity_of_open_handle(&opened) else {
        return Err(replace_kept_error(dst, tmp, "the temporary copy is gone"));
    };
    #[cfg(test)]
    if let Some(hook) = AFTER_TEMP_OPEN.with(|slot| slot.take()) {
        hook(tmp);
    }
    if !stamp.same_file(tmp) {
        return Err(replace_kept_error(dst, tmp, "the temporary copy is gone"));
    }
    drop(opened);
    // `rename` already tried to replace `dst` and failed, so this fallback
    // would delete `dst` and rename again. The delete is not that rename.
    // The id has to match immediately before the delete, and again if the
    // name comes back before the second rename. A missing id is not a match:
    // size and modified time would accept a different file.
    #[cfg(test)]
    if let Some(hook) = BEFORE_DEST_IDENTITY.with(|slot| slot.take()) {
        hook(dst);
    }
    let Some(dest_stamp) = EntryStamp::capture(dst).filter(|stamp| stamp.has_identity()) else {
        return Err(replace_kept_error(dst, tmp, "the destination changed"));
    };
    if !dest_stamp.same_file(dst) || !stamp.same_file(tmp) {
        return Err(replace_kept_error(dst, tmp, "the destination changed"));
    }
    #[cfg(test)]
    if let Some(hook) = BEFORE_DEST_UNLINK.with(|slot| slot.take()) {
        hook(dst);
    }
    if !dest_stamp.same_file(dst) || !stamp.same_file(tmp) {
        return Err(replace_kept_error(dst, tmp, "the destination changed"));
    }
    if !remove_named_file(dst, &dest_stamp) {
        return Err(replace_kept_error(dst, tmp, "the destination changed"));
    }
    // A file created after the delete is not the one this call removed.
    // Renaming onto it would replace that new file.
    if path_present(dst) || !stamp.same_file(tmp) {
        return Err(replace_kept_error(dst, tmp, "the destination changed"));
    }
    // `rename_new` does not replace a name that came back. The temp stays.
    rename_without_replace(tmp, dst).map_err(|err| replace_kept_error(dst, tmp, err))
}

/// The last replace step. A name that is there again is not overwritten.
fn rename_without_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    if REPLACE_RENAMES_LEFT.with(|slot| {
        let left = slot.get();
        if left == 0 {
            false
        } else {
            slot.set(left - 1);
            true
        }
    }) {
        return Err(std::io::Error::other("rename"));
    }
    crate::action_plan::rename_new(from, to)
}

/// Deletes `path` when it is still `stamp`. `false` leaves the name alone,
/// including when the parent cannot be opened.
fn remove_named_file(path: &Path, stamp: &EntryStamp) -> bool {
    #[cfg(unix)]
    {
        remove_confirmed_name(path, stamp).unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        remove_confirmed_name(path, stamp)
    }
}

/// Windows `ReplaceFileW`. False when it is not used, including while a test
/// is forcing the rename fallback to fail.
#[cfg(windows)]
fn replace_file_win(tmp: &Path, dst: &Path) -> bool {
    #[cfg(test)]
    if REPLACE_RENAMES_LEFT.with(|slot| slot.get()) > 0 {
        return false;
    }
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;
    let wide = |path: &Path| -> Vec<u16> {
        path.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    };
    let replaced = wide(dst);
    let replacement = wide(tmp);
    // SAFETY: both buffers are NUL-terminated wide paths. The backup,
    // exclude, and reserved pointers are null, and the call does not write
    // the two path buffers.
    unsafe {
        ReplaceFileW(
            replaced.as_ptr(),
            replacement.as_ptr(),
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        ) != 0
    }
}

fn copy_file(src: &Path, dst: &Path) -> Result<u64, CopyReport> {
    ensure_parent(dst)?;
    // Truncating a hard link of `src` empties the source. Reading that id
    // requires the destination path to exist, so `path_present(dst)` is
    // already true whenever `same_file_identity` is true. The id is what
    // chooses the temporary file. A Windows file whose id did not come back
    // is the same choice: the missing id is the only thing that would have
    // shown the hard link. A different file that is already at `dst` is
    // written in place: its other names keep this id, and the mode and
    // modified time follow `finish_open_copy`.
    if same_file_identity(src, dst) || existing_file_id_missing(dst) {
        return copy_file_via_temp(src, dst);
    }
    if path_present(dst) {
        return copy_file_in_place(src, dst);
    }
    fs::copy(src, dst).map_err(|err| {
        CopyReport::plain(format!(
            "Failed to copy {} to {}: {err}",
            src.display(),
            dst.display()
        ))
    })
}

/// An existing plain file whose id could not be read. A directory and a
/// symlink are not this: the copy does not truncate those in place.
fn existing_file_id_missing(dst: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(dst) else {
        return false;
    };
    if meta.is_dir() || is_link(&meta) {
        return false;
    }
    entry_key(dst, &meta).is_none()
}

/// Writes into the file `dst` already is, then applies the source mode and
/// modified time. Another name of that file sees the new bytes.
fn copy_file_in_place(src: &Path, dst: &Path) -> Result<u64, CopyReport> {
    let failed = |err: std::io::Error| {
        format!(
            "Failed to copy {} to {}: {err}",
            src.display(),
            dst.display()
        )
    };
    let mut input = fs::File::open(src).map_err(failed)?;
    // `File::open` follows a symlink. `same_file_identity` does not: it
    // reads the link with `symlink_metadata`, so the link's own id is not
    // the file this handle names. When that followed id is `dst`, or when
    // the handle's id did not come back, truncating `dst` can empty the
    // file the link points at and still return `Ok`. A missing id is not
    // proof the files differ. The bytes go through a temporary name instead.
    if opened_file_key(&input).is_none() || opened_file_matches(dst, &input) {
        drop(input);
        return copy_file_via_temp(src, dst);
    }
    let meta = input.metadata().map_err(failed)?;
    // `truncate` drops the old bytes before the copy finishes. A failure in
    // the middle leaves `dst` short. The write stays on this file so its
    // other hard links keep the id and see the new bytes. A temporary file
    // would leave those names on the old bytes. The short file is the cost
    // of keeping the id.
    let mut out = fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(dst)
        .map_err(failed)?;
    let bytes = std::io::copy(&mut input, &mut out).map_err(failed)?;
    finish_open_copy(&mut out, &meta, src, dst)?;
    Ok(bytes)
}

/// The id of the file `file` already opened. This is the followed file, not
/// the symlink's own id.
#[cfg(unix)]
fn opened_file_key(file: &fs::File) -> Option<EntryKey> {
    use std::os::unix::fs::MetadataExt;
    #[cfg(test)]
    if HIDE_OPENED_FILE_KEYS.with(|slot| slot.get()) {
        let _ = file;
        return None;
    }
    let meta = file.metadata().ok()?;
    Some(EntryKey::DevIno(meta.dev(), meta.ino()))
}

#[cfg(windows)]
fn opened_file_key(file: &fs::File) -> Option<EntryKey> {
    #[cfg(test)]
    if HIDE_OPENED_FILE_KEYS.with(|slot| slot.get()) {
        let _ = file;
        return None;
    }
    file_id_key(file)
}

#[cfg(not(any(unix, windows)))]
fn opened_file_key(file: &fs::File) -> Option<EntryKey> {
    let _ = file;
    None
}

fn opened_file_matches(dst: &Path, file: &fs::File) -> bool {
    // `None` is not "a different file". The caller sends that handle through
    // a temporary name. Returning false here only means the ids were not
    // both present and equal.
    let Some(opened) = opened_file_key(file) else {
        return false;
    };
    let Ok(meta) = fs::symlink_metadata(dst) else {
        return false;
    };
    entry_key(dst, &meta) == Some(opened)
}

fn copy_directory(src: &Path, dst: &Path) -> Result<u64, CopyReport> {
    if path_is_link(src) && link_reenters_copy(src) {
        return copy_symlink_node(src, dst);
    }
    if let Some(id) = directory_identity(src) {
        if copy_dir_seen(&id) {
            if path_is_link(src) {
                return copy_symlink_node(src, dst);
            }
            return Err(CopyReport::plain(COPIED_INTO_ITSELF));
        }
    }
    // The same-id refusal above runs before this create. A child that is
    // refused still leaves the directory this call just created, and that
    // directory is empty when nothing else was copied into it.
    let created_root = !path_present(dst);
    ensure_parent(dst)?;
    fs::create_dir_all(dst).map_err(|e| CopyReport::plain(e.to_string()))?;
    let result = (|| -> Result<u64, CopyReport> {
        let _frame = directory_identity(src).and_then(|id| {
            let path = dunce::canonicalize(src).ok()?;
            Some(CopyDirFrame::push(id, path))
        });
        let mut total_bytes = 0u64;
        for entry in fs::read_dir(src).map_err(|e| CopyReport::plain(e.to_string()))? {
            let entry = entry.map_err(|e| CopyReport::plain(e.to_string()))?;
            let child_src = entry.path();
            let child_dst = dst.join(entry.file_name());
            total_bytes += copy_path_recursive(&child_src, &child_dst)?;
        }
        Ok(total_bytes)
    })();
    if created_root
        && result
            .as_ref()
            .err()
            .is_some_and(|err| err == COPIED_INTO_ITSELF)
        && directory_is_empty(dst)
    {
        let _ = fs::remove_dir(dst);
    }
    result
}

fn directory_is_empty(path: &Path) -> bool {
    fs::read_dir(path)
        .ok()
        .is_some_and(|mut entries| entries.next().is_none())
}

// Core File Operations
pub fn copy_path_recursive(src: &Path, dst: &Path) -> Result<u64, CopyReport> {
    if !dst.is_absolute() {
        return Err(CopyReport::plain("destination is not an absolute path"));
    }
    if !src.exists() {
        return Err(CopyReport::plain(format!(
            "Source does not exist: {}",
            src.display()
        )));
    }
    // A link back to a directory already on this copy (`self → .`, `up → ..`)
    // is copied as the link. Following it first would treat `..` as the parent
    // and refuse, or nest without a bound.
    if path_is_link(src) && link_reenters_copy(src) {
        return copy_symlink_node(src, dst);
    }
    if destination_is_inside_source(src, dst) {
        return Err(CopyReport::plain(COPIED_INTO_ITSELF));
    }
    let _depth = CopyDepth::enter()?;
    // `fs::copy` follows a symlink and would overwrite the other file. Write
    // the copy beside the link first. `rename` then replaces the link itself
    // and does not follow it. A failed copy deletes only that temporary name,
    // unless the link was already removed and could not be restored.
    if path_is_link(dst) {
        return copy_over_symlink(src, dst);
    }
    copy_onto_plain(src, dst)
}

fn copy_onto_plain(src: &Path, dst: &Path) -> Result<u64, CopyReport> {
    // `create_dir_all` on the unresolved path walks a symlink before `..`,
    // so `link/gone/../../sibling` creates `gone` inside the link target.
    // Resolve first, then create that parent.
    let dst = resolve_copy_path(dst);
    if destination_is_inside_source(src, &dst) {
        return Err(CopyReport::plain(COPIED_INTO_ITSELF));
    }
    let meta = fs::symlink_metadata(src).map_err(|e| CopyReport::plain(e.to_string()))?;
    if is_link(&meta) && link_reenters_copy(src) {
        return copy_symlink_node(src, &dst);
    }
    let followed_dir = (!is_link(&meta) && meta.is_dir())
        || (is_link(&meta) && fs::metadata(src).is_ok_and(|inner| inner.is_dir()));
    if followed_dir {
        copy_directory(src, &dst)
    } else {
        copy_file(src, &dst)
    }
}

/// Copies onto a symlink without removing it until the new bytes are complete.
fn copy_over_symlink(src: &Path, dst: &Path) -> Result<u64, CopyReport> {
    let mut claim = link_copy_staging(dst, src.is_dir())?;
    match copy_into_claimed(src, dst, &mut claim) {
        Ok(copied) => match place_staged_over_link(dst, &claim.staging, &claim.stamp) {
            Ok(()) => Ok(copied),
            Err(err) => {
                // Both the rename and the restore failed. The copy stays.
                // A lost staging is not ours to delete.
                if kept_link_copy(&err).is_some() {
                    claim.keep_staging = true;
                }
                Err(err.into())
            }
        },
        Err(err) => Err(err),
    }
}

/// `.{name}.aifm-linkcopy-aifmv1-{pid}-{secs}-{n}` beside the link, plus a
/// lock file of the same name with `.lock`. The token `aifmv1` is this app's
/// marker, so a user file such as `.backup.aifm-linkcopy-2024` is not a temp.
/// The lock body names this computer. Another computer does not read the pid.
///
/// The lock is created with `create_new` before the staging name. That
/// handle stays open until the claim is dropped, so the inode or file id
/// cannot be reused while the copy runs. Drop unlinks the name only when it
/// is still that file. A failure after the id is known uses the same check.
/// While the copy runs, the lock's modified time is refreshed on this
/// handle. [`reclaim_link_copies_in`] leaves a temp whose lock still belongs
/// to a live process on this computer.
fn link_copy_staging(dst: &Path, as_dir: bool) -> Result<LinkCopyClaim, String> {
    let parent = dst
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let base = dst.file_name().unwrap_or(std::ffi::OsStr::new("item"));
    let pid = std::process::id();
    let secs = link_copy_secs();
    for n in 0..10_000u32 {
        let name = link_copy_file_name(base, pid, secs, n);
        let staging = parent.join(&name);
        let lock = parent.join(lock_name(&name));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
            };
            // Drop still holds this handle. Delete sharing lets the name be
            // replaced. The id check then leaves that replacement in place.
            options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE);
        }
        let mut lock_file = match options.open(&lock) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(format!(
                    "No temporary name next to {}: {err}",
                    dst.display()
                ));
            }
        };
        let written = {
            #[cfg(test)]
            if LOCK_BODY_FAILS.with(std::cell::Cell::get) {
                Err(std::io::Error::other("lock body"))
            } else {
                lock_file.write_all(link_lock_body().as_bytes())
            }
            #[cfg(not(test))]
            {
                lock_file.write_all(link_lock_body().as_bytes())
            }
        };
        if let Err(err) = written {
            return Err(lock_cleanup_error(
                dst,
                &err,
                discard_created_lock(&lock, lock_file),
            ));
        }
        let lock_stamp = match lock_stamp_of(&lock_file) {
            Ok(stamp) => stamp,
            Err(err) => {
                return Err(lock_cleanup_error(
                    dst,
                    &err,
                    discard_created_lock(&lock, lock_file),
                ));
            }
        };
        #[cfg(test)]
        if let Some(hook) = LOCK_BEFORE_STAGING.with(|slot| slot.take()) {
            hook(&lock);
        }
        let claimed = if as_dir {
            fs::create_dir(&staging).map(|()| None)
        } else {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&staging)
                .map(Some)
        };
        match claimed {
            Ok(file) => {
                let Some(stamp) = EntryStamp::capture(&staging) else {
                    drop(file);
                    let unlink = release_claimed_lock(&lock, lock_file, &lock_stamp);
                    discard_staging(&staging);
                    return Err(match unlink {
                        Ok(()) => format!("No temporary name next to {}", dst.display()),
                        Err(unlink) => {
                            format!("No temporary name next to {} ({unlink})", dst.display())
                        }
                    });
                };
                return Ok(LinkCopyClaim {
                    staging,
                    lock,
                    stamp,
                    keep_staging: false,
                    file,
                    lock_file,
                    lock_stamp,
                    last_touch: SystemTime::now(),
                });
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                if let Err(unlink) = release_claimed_lock(&lock, lock_file, &lock_stamp) {
                    eprintln!("unlinkat failed ({unlink})");
                }
                continue;
            }
            Err(err) => {
                return Err(lock_cleanup_error(
                    dst,
                    &err,
                    release_claimed_lock(&lock, lock_file, &lock_stamp),
                ));
            }
        }
    }
    Err(format!("No temporary name next to {}", dst.display()))
}

struct LinkCopyClaim {
    staging: PathBuf,
    lock: PathBuf,
    stamp: EntryStamp,
    /// The link could not be restored. Leave the finished copy for reclaim.
    keep_staging: bool,
    /// The file created for a file copy. Writes go here, so a path that
    /// disappears is not created again.
    file: Option<fs::File>,
    /// The lock opened with `create_new`. Held until this claim drops so its
    /// inode, or its Windows file id, is not reused. The heartbeat calls
    /// `set_modified` on this handle.
    lock_file: fs::File,
    /// Identity read from `lock_file` before the staging name is created.
    lock_stamp: EntryStamp,
    last_touch: SystemTime,
}

impl Drop for LinkCopyClaim {
    fn drop(&mut self) {
        if !self.keep_staging && self.stamp.same_file(&self.staging) {
            discard_staging(&self.staging);
        }
        // `lock_file` is still open here, so the inode or file id cannot be
        // given to a new file at this name. Unix then checks that name with
        // the parent fd, a second `fstatat`, and `unlinkat`. A gap remains
        // after that second stat on Unix, including macOS: POSIX has no
        // inode-conditional unlink.
        // Windows checks the file id from this handle and only then calls
        // `remove_file`. It has no parent fd to pin the name, so a different
        // file can take the name between that check and the delete.
        if let Err(err) = unlink_claimed_lock(&self.lock, &self.lock_file, &self.lock_stamp) {
            eprintln!("unlinkat failed ({err})");
        }
    }
}

/// Device and inode, or the Windows file id, of an open lock handle.
fn lock_stamp_of(file: &fs::File) -> std::io::Result<EntryStamp> {
    #[cfg(test)]
    {
        let left = LOCK_STAMP_FAILS_LEFT.with(|slot| slot.get());
        if left > 0 {
            LOCK_STAMP_FAILS_LEFT.with(|slot| slot.set(left - 1));
            return Err(std::io::Error::other("lock file id"));
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata()?;
        Ok(EntryStamp {
            key: Some(EntryKey::DevIno(meta.dev(), meta.ino())),
            size: 0,
            modified: None,
        })
    }
    #[cfg(windows)]
    {
        file_id_key(file)
            .map(|key| EntryStamp {
                key: Some(key),
                size: 0,
                modified: None,
            })
            .ok_or_else(|| std::io::Error::other("lock file id"))
    }
}

/// Unlinks `lock` when it is still `stamp`. `lock_file` stays open for the
/// call, so a file created at that name after an unlink is a new inode.
fn unlink_claimed_lock(
    lock: &Path,
    lock_file: &fs::File,
    stamp: &EntryStamp,
) -> std::io::Result<()> {
    // `lock_file` is borrowed, so this unlink runs before the caller closes
    // it. Closing first lets a new file reuse the inode on this filesystem.
    #[cfg(test)]
    {
        LOCK_UNLINK_SAW_OPEN_HANDLE.with(|slot| slot.set(lock_file.metadata().is_ok()));
    }
    #[cfg(not(test))]
    let _ = lock_file;
    #[cfg(unix)]
    {
        if let Some(EntryKey::DevIno(dev, ino)) = stamp.key {
            unlink_if_dev_ino(lock, dev, ino)?;
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        let _ = remove_confirmed_name(lock, stamp);
        Ok(())
    }
}

/// Same check as [`unlink_claimed_lock`], then closes the handle.
/// The unlink runs first. Closing the handle and then deleting by path can
/// remove a file that took the name.
fn release_claimed_lock(
    lock: &Path,
    lock_file: fs::File,
    stamp: &EntryStamp,
) -> std::io::Result<()> {
    let deleted = unlink_claimed_lock(lock, &lock_file, stamp);
    drop(lock_file);
    deleted
}

/// Removes the lock this handle just created, before the handle is closed.
/// The handle still names that file, so a different file that has taken the
/// name is left in place. Unix opens the parent, checks `(dev, ino)`, and
/// `unlinkat`. Windows checks the file id from this handle and only then
/// `remove_file`. When `lock_stamp_of` fails, the open handle is read again
/// without that test hook. A handle with no identity (metadata failed, or a
/// Windows file id that is missing or all zero) is not deleted by path:
/// the lock is created with share-delete, so the name can already be
/// another file. That file is left.
fn discard_created_lock(lock: &Path, lock_file: fs::File) -> std::io::Result<()> {
    #[cfg(test)]
    if let Some(hook) = LOCK_FAIL_SWAP.with(|slot| slot.take()) {
        hook(lock);
    }
    match lock_stamp_of(&lock_file) {
        Ok(stamp) => release_claimed_lock(lock, lock_file, &stamp),
        Err(_) => {
            #[cfg(test)]
            DISCARD_TOOK_UNSTAMPED.with(|slot| slot.set(true));
            match identity_of_open_handle(&lock_file) {
                Some(stamp) => release_claimed_lock(lock, lock_file, &stamp),
                None => {
                    drop(lock_file);
                    Ok(())
                }
            }
        }
    }
}

/// The caller's error, plus an unlink failure when cleanup could not remove
/// the lock this handle created.
fn lock_cleanup_error(dst: &Path, err: &std::io::Error, cleanup: std::io::Result<()>) -> String {
    match cleanup {
        Ok(()) => format!("No temporary name next to {}: {err}", dst.display()),
        Err(unlink) => format!(
            "No temporary name next to {}: {err} ({unlink})",
            dst.display()
        ),
    }
}

/// Identity of an open handle, without the test hook in [`lock_stamp_of`].
/// `None` is a handle whose metadata cannot be read, or a Windows file id
/// that is missing or all zero.
fn identity_of_open_handle(file: &fs::File) -> Option<EntryStamp> {
    // A test stands in for a handle whose id cannot be read. A Windows file
    // id of all zeros is already `None` from `file_id_key`. Network files
    // can report that. Deleting by path in that case is a guess.
    #[cfg(test)]
    if OPEN_HANDLE_ID_HIDDEN.with(|slot| slot.get()) {
        let _ = file;
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata().ok()?;
        Some(EntryStamp {
            key: Some(EntryKey::DevIno(meta.dev(), meta.ino())),
            size: 0,
            modified: None,
        })
    }
    #[cfg(windows)]
    {
        file_id_key(file).map(|key| EntryStamp {
            key: Some(key),
            size: 0,
            modified: None,
        })
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = file;
        None
    }
}

/// Lock text. The first line is `aifmv1`, which is the marker a leftover
/// lock must have before it is deleted. The host, machine id, boot id, and
/// on Linux the pid namespace all have to name this computer before the pid
/// is treated as local. One missing, or one that does not match, is judged
/// only by how long the mtime stays still. A copied machine id with another
/// host, another boot, or another pid namespace is not this computer.
/// Windows also stores the process start time, so a reused pid is not this
/// process.
pub(crate) fn link_lock_body() -> String {
    let mut body = String::from("aifmv1\n");
    if let Some(host) = local_link_host() {
        body.push_str(&format!("aifm-host:{host}\n"));
    }
    if let Some(id) = local_machine_id() {
        body.push_str(&format!("aifm-mid:{id}\n"));
    }
    if let Some(boot) = local_boot_token() {
        body.push_str(&format!("aifm-boot:{boot}\n"));
    }
    if let Some(pidns) = local_pid_namespace() {
        body.push_str(&format!("aifm-pidns:{pidns}\n"));
    }
    #[cfg(windows)]
    if let Some(start) = current_process_start() {
        body.push_str(&format!("aifm-start:{start}\n"));
    }
    body
}

/// This computer's name. Together with the machine id it decides whether a
/// pid is local.
fn local_link_host() -> Option<String> {
    #[cfg(test)]
    if let Some(host) = FORCED_HOST.with(|slot| slot.borrow().clone()) {
        return Some(host);
    }
    #[cfg(unix)]
    {
        unix_host_name()
    }
    #[cfg(windows)]
    {
        std::env::var("COMPUTERNAME")
            .ok()
            .and_then(clean_host_token)
    }
    #[cfg(not(any(unix, windows)))]
    {
        None
    }
}

fn clean_host_token(raw: String) -> Option<String> {
    let host = raw
        .split('\0')
        .next()
        .unwrap_or("")
        .trim()
        .replace(['\n', '\r'], "");
    if host.is_empty() {
        None
    } else {
        Some(host)
    }
}

/// Boot id, or nothing when it cannot be read. A cloned VM keeps the machine
/// id and the host name, and gets a new boot id. Without one, the pid is not
/// treated as local.
fn local_boot_token() -> Option<String> {
    #[cfg(test)]
    if let Some(token) = FORCED_BOOT.with(|slot| slot.borrow().clone()) {
        return Some(token);
    }
    #[cfg(target_os = "linux")]
    {
        read_id_line(Path::new("/proc/sys/kernel/random/boot_id"))
    }
    #[cfg(windows)]
    {
        windows_boot_token()
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        None
    }
}

/// Linux pid-namespace inode. Containers made from one image can share the
/// machine id, the host name, and the host's boot id, and still have
/// different pid namespaces. `ESRCH` in this namespace is not that container's
/// process. Other platforms have no such inode and do not write the line.
fn local_pid_namespace() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        let ino = fs::metadata("/proc/self/ns/pid").ok()?.ino();
        Some(ino.to_string())
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// This computer's id, or nothing when it cannot be read. macOS has no
/// machine-id file, and reading `IOPlatformUUID` needs IOKit, so a Mac is
/// judged like a remote lock: by age only, never by pid.
fn local_machine_id() -> Option<String> {
    #[cfg(test)]
    if let Some(id) = FORCED_MID.with(|slot| slot.borrow().clone()) {
        return Some(id);
    }
    #[cfg(target_os = "linux")]
    {
        linux_machine_id()
    }
    #[cfg(windows)]
    {
        windows_machine_guid()
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        None
    }
}

#[cfg(target_os = "linux")]
fn linux_machine_id() -> Option<String> {
    for path in ["/etc/machine-id", "/var/lib/dbus/machine-id"] {
        if let Some(id) = read_id_line(Path::new(path)) {
            return Some(id);
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn read_id_line(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let id = text.trim();
    if id.is_empty()
        || id.contains(['/', '\\', ' ', '\n', '\r'])
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
    {
        return None;
    }
    Some(id.to_string())
}

#[cfg(windows)]
fn windows_machine_guid() -> Option<String> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(
            key: isize,
            sub: *const u16,
            options: u32,
            sam: u32,
            result: *mut isize,
        ) -> i32;
        fn RegQueryValueExW(
            key: isize,
            name: *const u16,
            reserved: *mut u32,
            kind: *mut u32,
            data: *mut u8,
            len: *mut u32,
        ) -> i32;
        fn RegCloseKey(key: isize) -> i32;
    }
    // `HKEY_LOCAL_MACHINE` is `0x80000002`, sign-extended to a pointer width.
    const HKEY_LOCAL_MACHINE: isize = -2147483646;
    const KEY_QUERY_VALUE: u32 = 0x0001;
    const KEY_WOW64_64KEY: u32 = 0x0100;
    const REG_SZ: u32 = 1;
    let sub: Vec<u16> = std::ffi::OsStr::new(r"SOFTWARE\Microsoft\Cryptography")
        .encode_wide()
        .chain(Some(0))
        .collect();
    let value: Vec<u16> = std::ffi::OsStr::new("MachineGuid")
        .encode_wide()
        .chain(Some(0))
        .collect();
    let mut opened: isize = 0;
    // SAFETY: `sub` is NUL-terminated and lives across the call. `opened` is
    // written only on success and is closed before this function returns.
    let rc = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            sub.as_ptr(),
            0,
            KEY_QUERY_VALUE | KEY_WOW64_64KEY,
            &mut opened,
        )
    };
    if rc != 0 {
        return None;
    }
    let mut buf = [0u8; 128];
    let mut len = buf.len() as u32;
    let mut kind = 0u32;
    // SAFETY: `opened` is a key just opened above. `value` is NUL-terminated.
    // `buf` is writable for `len` bytes, which starts as the buffer length.
    let rc = unsafe {
        RegQueryValueExW(
            opened,
            value.as_ptr(),
            std::ptr::null_mut(),
            &mut kind,
            buf.as_mut_ptr(),
            &mut len,
        )
    };
    // SAFETY: `opened` was returned by RegOpenKeyExW and has not been closed.
    unsafe { RegCloseKey(opened) };
    if rc != 0 || kind != REG_SZ || len < 2 {
        return None;
    }
    let bytes = (len as usize).min(buf.len());
    let wide: Vec<u16> = buf[..bytes]
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .take_while(|unit| *unit != 0)
        .collect();
    String::from_utf16(&wide).ok().and_then(clean_host_token)
}

/// Seconds since the Unix epoch when this boot started, cached for the
/// process. Two reads in one boot agree. A cloned VM has a different boot.
#[cfg(windows)]
fn windows_boot_token() -> Option<String> {
    use std::sync::OnceLock;
    static BOOT: OnceLock<Option<String>> = OnceLock::new();
    BOOT.get_or_init(|| {
        #[link(name = "kernel32")]
        extern "system" {
            fn GetTickCount64() -> u64;
        }
        // SAFETY: `GetTickCount64` takes no pointers. It returns milliseconds
        // since boot and does not change the thread's last error.
        let uptime_ms = unsafe { GetTickCount64() };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?;
        Some(now.as_secs().saturating_sub(uptime_ms / 1000).to_string())
    })
    .clone()
}

#[cfg(unix)]
fn unix_host_name() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: `buf` is 256 bytes and is filled with zeros. It stays writable
    // for the whole call. POSIX allows `gethostname` to truncate a name that
    // does not fit and to leave the buffer without a trailing NUL. On error
    // the call does not ask the caller to read `buf`. The scan below stops at
    // the first zero byte, or at the end of the buffer when there is none.
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if rc != 0 {
        return None;
    }
    let end = buf.iter().position(|byte| *byte == 0).unwrap_or(buf.len());
    String::from_utf8(buf[..end].to_vec())
        .ok()
        .and_then(clean_host_token)
}

fn link_copy_file_name(base: &std::ffi::OsStr, pid: u32, secs: u64, n: u32) -> std::ffi::OsString {
    let mut name = std::ffi::OsString::from(".");
    name.push(base);
    name.push(format!(".aifm-linkcopy-aifmv1-{pid}-{secs}-{n}"));
    name
}

fn lock_name(staging_name: &std::ffi::OsStr) -> std::ffi::OsString {
    let mut name = std::ffi::OsString::from(staging_name);
    name.push(".lock");
    name
}

/// A leftover name with the app token and no lock, so reclaim may take it.
#[cfg(test)]
pub(crate) fn link_copy_leftover_name(intended: &str, n: u32) -> String {
    format!(".{intended}.aifm-linkcopy-aifmv1-1-1-{n}")
}

/// Seconds in a file-copy temporary name. `None` in tests is the real clock.
fn file_copy_secs() -> u64 {
    #[cfg(test)]
    if let Some(secs) = FILE_COPY_SECS.with(std::cell::Cell::get) {
        return secs;
    }
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|age| age.as_secs())
        .unwrap_or(0)
}

/// How long a file-copy lock has to sit still before a new copy may remove
/// it to reuse the name. A live copy refreshes the lock on the open handle,
/// so this does not apply to one that is still writing. The temporary file
/// itself is not removed: a failed replace can leave the only remaining
/// bytes there, and reclaim puts those back.
const FILE_COPY_LOCK_STALE_AFTER: u64 = 60;

/// Removes file-copy locks directly in `dir` that this computer wrote and
/// that have not been touched for [`FILE_COPY_LOCK_STALE_AFTER`]. Children
/// are not visited. A lock whose body is not ours, or whose id changed, stays.
fn sweep_stale_file_copy_locks(dir: &Path) {
    let Ok(read) = fs::read_dir(dir) else {
        return;
    };
    for entry in read.flatten() {
        let Some(text) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        let Some(bare) = text.strip_suffix(".lock") else {
            continue;
        };
        if parse_file_copy_name(bare).is_none() {
            continue;
        }
        let _ = delete_stale_ours_lock(&entry.path());
    }
}

fn delete_stale_ours_lock(lock: &Path) -> bool {
    if !stale_ours_file_copy_lock(lock) {
        return false;
    }
    let Some(stamp) = EntryStamp::capture(lock).filter(|stamp| stamp.has_identity()) else {
        // No id: do not delete. The name stays taken, and this copy uses another slot.
        return false;
    };
    #[cfg(test)]
    if let Some(hook) = STALE_LOCK_SWAP.with(|slot| slot.take()) {
        hook(lock);
    }
    if !stamp.same_file(lock) || !stale_ours_file_copy_lock(lock) {
        return false;
    }
    remove_named_file(lock, &stamp)
}

/// A monotonic order for trash, rename, and organize undo batches.
pub(crate) fn next_undo_seq() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn stale_ours_file_copy_lock(lock: &Path) -> bool {
    let Some(name) = lock.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    let Some(bare) = name.strip_suffix(".lock") else {
        return false;
    };
    if parse_file_copy_name(bare).is_none() {
        return false;
    }
    let Ok(meta) = fs::symlink_metadata(lock) else {
        return false;
    };
    if !meta.is_file() || is_link(&meta) {
        return false;
    }
    if !mtime_is_older_than(&meta, FILE_COPY_LOCK_STALE_AFTER) {
        return false;
    }
    let Some(body) = read_lock_body(lock) else {
        return false;
    };
    lock_body_is_ours(&body) && lock_names_this_machine(lock)
}

fn mtime_is_older_than(meta: &fs::Metadata, secs: u64) -> bool {
    let Ok(modified) = meta.modified() else {
        return false;
    };
    let Ok(age) = SystemTime::now().duration_since(modified) else {
        return false;
    };
    age.as_secs() >= secs
}

fn link_copy_secs() -> u64 {
    #[cfg(test)]
    if let Some(secs) = LINK_COPY_SECS.with(std::cell::Cell::get) {
        return secs;
    }
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
thread_local! {
    static LINK_COPY_SECS: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    static FILE_COPY_SECS: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    static HEARTBEAT_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static SET_TIMES_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static COPY_BYTES_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static HIDE_ENTRY_KEYS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static HIDE_OPENED_FILE_KEYS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static REPLACE_RENAMES_LEFT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static RELEASE_SWAP: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
    static BEFORE_DEST_REMOVE: std::cell::Cell<Option<fn(&Path)>> =
        const { std::cell::Cell::new(None) };
    // After the destination id matches and before that name is removed.
    static BEFORE_DEST_UNLINK: std::cell::Cell<Option<fn(&Path)>> =
        const { std::cell::Cell::new(None) };
    // After the temp id matches and before the destination id is read.
    static BEFORE_DEST_IDENTITY: std::cell::Cell<Option<fn(&Path)>> =
        const { std::cell::Cell::new(None) };
    // After a stale lock has been accepted and before the second check.
    static STALE_LOCK_SWAP: std::cell::Cell<Option<fn(&Path)>> =
        const { std::cell::Cell::new(None) };
    static BEFORE_RENAME: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
    static HEARTBEAT_SEEN: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
    static HEARTBEAT_EVERY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static HEARTBEAT_COUNT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    static OPEN_HANDLE_ID_HIDDEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static AFTER_TEMP_OPEN: std::cell::Cell<Option<fn(&Path)>> =
        const { std::cell::Cell::new(None) };
    static FORCED_DIR_IDS: std::cell::RefCell<Vec<(PathBuf, EntryKey)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static FORCED_BOOT: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    static FORCED_HOST: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    static FORCED_MID: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Path ids and open-handle ids both come back missing until this guard
/// drops. A Windows file id of all zeros is the same `None` in production.
#[cfg(test)]
pub(crate) struct HideFileIds {
    entry: bool,
    opened: bool,
    handle: bool,
}

#[cfg(test)]
impl HideFileIds {
    pub(crate) fn arm() -> Self {
        Self {
            entry: HIDE_ENTRY_KEYS.with(|slot| slot.replace(true)),
            opened: HIDE_OPENED_FILE_KEYS.with(|slot| slot.replace(true)),
            handle: OPEN_HANDLE_ID_HIDDEN.with(|slot| slot.replace(true)),
        }
    }
}

#[cfg(test)]
impl Drop for HideFileIds {
    fn drop(&mut self) {
        HIDE_ENTRY_KEYS.with(|slot| slot.set(self.entry));
        HIDE_OPENED_FILE_KEYS.with(|slot| slot.set(self.opened));
        OPEN_HANDLE_ID_HIDDEN.with(|slot| slot.set(self.handle));
    }
}

/// The boot token reclaim compares against. Tests pin a string or an integer
/// so every platform runs the same check.
#[cfg(test)]
fn force_local_boot_token(token: &str) {
    FORCED_BOOT.with(|slot| *slot.borrow_mut() = Some(token.to_string()));
}

#[cfg(test)]
fn force_local_host(host: &str) {
    FORCED_HOST.with(|slot| *slot.borrow_mut() = Some(host.to_string()));
}

#[cfg(test)]
fn force_local_machine_id(id: &str) {
    FORCED_MID.with(|slot| *slot.borrow_mut() = Some(id.to_string()));
}

#[cfg(test)]
fn clear_forced_identity() {
    FORCED_BOOT.with(|slot| *slot.borrow_mut() = None);
    FORCED_HOST.with(|slot| *slot.borrow_mut() = None);
    FORCED_MID.with(|slot| *slot.borrow_mut() = None);
}

/// Fixes the clock a link-copy name uses. `None` is the real time.
#[cfg(test)]
pub(crate) fn set_link_copy_secs(secs: Option<u64>) {
    LINK_COPY_SECS.with(|slot| slot.set(secs));
}

/// Fills a staging name that was already claimed. Does not create that name
/// again. If it was moved or replaced, the copy fails and the link stays.
fn copy_into_claimed(
    src: &Path,
    link: &Path,
    claim: &mut LinkCopyClaim,
) -> Result<u64, CopyReport> {
    #[cfg(all(test, unix))]
    if let Some(hook) = STAGING_FILL_HOOK.with(|slot| slot.take()) {
        hook(&claim.staging);
    }
    if !claim.stamp.same_file(&claim.staging) {
        return Err(lost_link_copy_error(link).into());
    }
    if src.is_dir() {
        // An empty directory still refreshes the lock. A failed refresh stops
        // the copy: continuing would leave a lock whose time can go stale
        // while the staging is still being written.
        touch_link_lock(&claim.lock_file, &claim.lock, &mut claim.last_touch, true)?;
        let mut total = 0u64;
        for entry in fs::read_dir(src).map_err(|err| err.to_string())? {
            let entry = entry.map_err(|err| err.to_string())?;
            if !claim.stamp.same_file(&claim.staging) {
                return Err(lost_link_copy_error(link).into());
            }
            touch_link_lock(&claim.lock_file, &claim.lock, &mut claim.last_touch, false)?;
            let child_dst = claim.staging.join(entry.file_name());
            total += copy_below_claimed(&entry.path(), &child_dst, link, claim)?;
        }
        if !claim.stamp.same_file(&claim.staging) {
            return Err(lost_link_copy_error(link).into());
        }
        Ok(total)
    } else {
        #[cfg(all(test, unix))]
        if let Some(hook) = FILE_COPY_HOOK.with(|slot| slot.take()) {
            hook(&claim.staging);
        }
        // An empty file writes no chunk, so the lock is refreshed here too.
        touch_link_lock(&claim.lock_file, &claim.lock, &mut claim.last_touch, true)?;
        // `claim.file` is borrowed for the write. A second handle of the same
        // open lock is what `set_modified` uses. The path is not opened again.
        let mut last_touch = claim.last_touch;
        let lock_file = claim.lock_file.try_clone().map_err(|err| {
            format!(
                "Failed to copy {} to {}: {err}",
                src.display(),
                claim.staging.display()
            )
        })?;
        let staging = claim.staging.clone();
        let lock = claim.lock.clone();
        let copied = match claim.file.as_mut() {
            Some(file) => write_open_file(src, &staging, &lock, &lock_file, file, &mut last_touch)?,
            None => {
                return Err(CopyReport::plain(format!(
                    "Failed to copy {} to {}",
                    src.display(),
                    claim.staging.display()
                )));
            }
        };
        claim.last_touch = last_touch;
        if !claim.stamp.same_file(&claim.staging) {
            return Err(lost_link_copy_error(link).into());
        }
        Ok(copied)
    }
}

/// Writes `src` into an already open file. A missing path is not created.
///
/// `create_new` applies the process mask, so a source mode such as `0o600`
/// would otherwise become `0o644`. The mode and the modified time are applied
/// to this handle after the bytes are written, the same end state `fs::copy`
/// leaves for the mode. The time uses [`fs::File::set_times`].
fn write_open_file(
    src: &Path,
    staging: &Path,
    lock: &Path,
    lock_file: &fs::File,
    out: &mut fs::File,
    last_touch: &mut SystemTime,
) -> Result<u64, CopyReport> {
    let mut input = fs::File::open(src).map_err(|err| {
        format!(
            "Failed to copy {} to {}: {err}",
            src.display(),
            staging.display()
        )
    })?;
    let meta = input.metadata().map_err(|err| {
        format!(
            "Failed to copy {} to {}: {err}",
            src.display(),
            staging.display()
        )
    })?;
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = input.read(&mut buf).map_err(|err| {
            format!(
                "Failed to copy {} to {}: {err}",
                src.display(),
                staging.display()
            )
        })?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(|err| {
            format!(
                "Failed to copy {} to {}: {err}",
                src.display(),
                staging.display()
            )
        })?;
        total += n as u64;
        touch_link_lock(lock_file, lock, last_touch, false)?;
    }
    finish_open_copy(out, &meta, src, staging)?;
    Ok(total)
}

/// Puts the source mode and modified time on the file that was just written.
fn finish_open_copy(
    out: &mut fs::File,
    meta: &fs::Metadata,
    src: &Path,
    staging: &Path,
) -> Result<(), String> {
    let failed = |err: std::io::Error| {
        format!(
            "Failed to copy {} to {}: {err}",
            src.display(),
            staging.display()
        )
    };
    // On Windows `permissions()` is the attribute word, including
    // FILE_ATTRIBUTE_READONLY, and `set_permissions` writes that word.
    // `fs::copy` keeps the same attribute through CopyFileExW. A read-only
    // attribute can reject a later time change, so Windows writes the time
    // first. Unix keeps the mode first and the time after.
    #[cfg(windows)]
    {
        let modified = meta.modified().map_err(failed)?;
        write_modified(out, modified).map_err(failed)?;
        out.set_permissions(meta.permissions()).map_err(failed)?;
    }
    #[cfg(not(windows))]
    {
        out.set_permissions(meta.permissions()).map_err(failed)?;
        let modified = meta.modified().map_err(failed)?;
        write_modified(out, modified).map_err(failed)?;
    }
    Ok(())
}

fn write_modified(out: &fs::File, modified: SystemTime) -> std::io::Result<()> {
    #[cfg(test)]
    if SET_TIMES_FAILS.with(|slot| slot.replace(false)) {
        return Err(std::io::Error::other("set times"));
    }
    out.set_times(fs::FileTimes::new().set_modified(modified))
}

/// Refreshes the lock time on the handle the claim is holding. A path reopen
/// would move the mtime of whatever file now has that name. A forced refresh
/// runs even when the last one was recent, so an empty file or an empty
/// directory still moves the time. Failure stops the copy. Ignoring it would
/// let another computer treat a live staging as abandoned while this copy is
/// still writing.
fn touch_link_lock(
    lock_file: &fs::File,
    lock: &Path,
    last_touch: &mut SystemTime,
    force: bool,
) -> Result<(), CopyReport> {
    let now = SystemTime::now();
    let recent = !force
        && now
            .duration_since(*last_touch)
            .is_ok_and(|age| age.as_secs() < 2);
    // A test that copies several chunks in well under two seconds still has
    // to see the refresh inside the write loop, not only the forced one
    // before the first byte.
    #[cfg(test)]
    let recent = recent && !HEARTBEAT_EVERY.with(|slot| slot.get());
    if recent {
        return Ok(());
    }
    let failed = |err: std::io::Error| CopyReport::refresh_lock(lock, &err);
    let refreshed = {
        #[cfg(test)]
        if HEARTBEAT_FAILS.with(|slot| slot.replace(false)) {
            Err(std::io::Error::other("lock time"))
        } else {
            lock_file.set_modified(now)
        }
        #[cfg(not(test))]
        {
            lock_file.set_modified(now)
        }
    };
    refreshed.map_err(failed)?;
    *last_touch = now;
    #[cfg(test)]
    if let Some(hook) = HEARTBEAT_SEEN.with(|slot| slot.take()) {
        hook(lock);
    }
    Ok(())
}

/// A child of a claimed staging directory. `create_dir` does not recreate a
/// missing parent, so a moved staging is not built again.
fn copy_below_claimed(
    src: &Path,
    dst: &Path,
    link: &Path,
    claim: &mut LinkCopyClaim,
) -> Result<u64, CopyReport> {
    if !claim.stamp.same_file(&claim.staging) {
        return Err(lost_link_copy_error(link).into());
    }
    if src.is_dir() {
        match fs::create_dir(dst) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(lost_link_copy_error(link).into());
            }
            Err(err) => return Err(err.to_string().into()),
        }
        let mut total = 0u64;
        for entry in fs::read_dir(src).map_err(|err| err.to_string())? {
            let entry = entry.map_err(|err| err.to_string())?;
            total += copy_below_claimed(&entry.path(), &dst.join(entry.file_name()), link, claim)?;
        }
        Ok(total)
    } else if dst.parent().is_some_and(|parent| !parent.exists()) {
        Err(lost_link_copy_error(link).into())
    } else {
        let mut created = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dst)
        {
            Ok(file) => file,
            Err(err) => {
                return Err(CopyReport::plain(format!(
                    "Failed to copy {} to {}: {err}",
                    src.display(),
                    dst.display()
                )));
            }
        };
        #[cfg(all(test, unix))]
        if let Some(hook) = CHILD_CREATED_HOOK.with(|slot| slot.take()) {
            hook(dst);
        }
        if !claim.stamp.same_file(&claim.staging) {
            release_open_file(dst, created);
            return Err(lost_link_copy_error(link).into());
        }
        let copied = write_open_file(
            src,
            dst,
            &claim.lock,
            &claim.lock_file,
            &mut created,
            &mut claim.last_touch,
        );
        #[cfg(all(test, unix))]
        if let Some(hook) = CHILD_AFTER_WRITE.with(|slot| slot.take()) {
            hook(dst);
        }
        if !claim.stamp.same_file(&claim.staging) {
            release_open_file(dst, created);
            return Err(lost_link_copy_error(link).into());
        }
        copied
    }
}

#[cfg(test)]
thread_local! {
    static LOCK_BODY_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static LOCK_STAMP_FAILS_LEFT: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    static LOCK_FAIL_SWAP: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
    static LOCK_BEFORE_STAGING: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
    static DISCARD_TOOK_UNSTAMPED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static LOCK_UNLINK_SAW_OPEN_HANDLE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(all(test, unix))]
thread_local! {
    static UNLINKAT_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static STAGING_FILL_HOOK: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
    static FILE_COPY_HOOK: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
    static CHILD_CREATED_HOOK: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
    static CHILD_AFTER_WRITE: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
}

/// The next copy into a claimed staging runs `hook` once, before any child
/// is written. Used to move the staging as another process would.
#[cfg(all(test, unix))]
pub(crate) fn move_staging_on_fill(hook: fn(&Path)) {
    STAGING_FILL_HOOK.with(|slot| slot.set(Some(hook)));
}

/// After the file identity check, `hook` runs once before the bytes are written.
#[cfg(all(test, unix))]
pub(crate) fn replace_claimed_file_on_copy(hook: fn(&Path)) {
    FILE_COPY_HOOK.with(|slot| slot.set(Some(hook)));
}

#[cfg(all(test, unix))]
pub(crate) fn clear_file_copy_hook() {
    FILE_COPY_HOOK.with(|slot| slot.set(None));
}

#[cfg(all(test, unix))]
pub(crate) fn clear_staging_fill_hook() {
    STAGING_FILL_HOOK.with(|slot| slot.set(None));
}

/// The next lock body write fails, and the lock file is removed.
#[cfg(all(test, unix))]
pub(crate) fn fail_next_lock_body() {
    LOCK_BODY_FAILS.with(|slot| slot.set(true));
}

#[cfg(all(test, unix))]
pub(crate) fn clear_lock_body_failure() {
    LOCK_BODY_FAILS.with(|slot| slot.set(false));
}

/// After the next lock refresh, `hook` runs once with the lock path.
#[cfg(test)]
pub(crate) fn watch_next_heartbeat(hook: fn(&Path)) {
    HEARTBEAT_SEEN.with(|slot| slot.set(Some(hook)));
}

#[cfg(test)]
pub(crate) fn clear_heartbeat_watch() {
    HEARTBEAT_SEEN.with(|slot| slot.set(None));
}

/// The next lock refresh fails with the same error `set_modified` would.
#[cfg(test)]
pub(crate) fn fail_next_heartbeat() {
    HEARTBEAT_FAILS.with(|slot| slot.set(true));
}

#[cfg(test)]
pub(crate) fn clear_heartbeat_failure() {
    HEARTBEAT_FAILS.with(|slot| slot.set(false));
}

/// Reports `id` for `path` until dropped. The path text stays different.
#[cfg(test)]
struct ForcedDirId {
    previous: Vec<(PathBuf, EntryKey)>,
}

#[cfg(test)]
impl ForcedDirId {
    fn alias(path: &Path, id: EntryKey) -> Self {
        let previous = FORCED_DIR_IDS.with(|slot| slot.borrow().clone());
        FORCED_DIR_IDS.with(|slot| slot.borrow_mut().push((path.to_path_buf(), id)));
        Self { previous }
    }
}

#[cfg(test)]
impl Drop for ForcedDirId {
    fn drop(&mut self) {
        let previous = std::mem::take(&mut self.previous);
        FORCED_DIR_IDS.with(|slot| *slot.borrow_mut() = previous);
    }
}

#[cfg(test)]
fn forced_directory_id(path: &Path) -> Option<EntryKey> {
    FORCED_DIR_IDS.with(|slot| {
        slot.borrow()
            .iter()
            .rev()
            .find(|(saved, _)| saved == path)
            .map(|(_, id)| id.clone())
    })
}

/// The next write into a file-copy temporary name fails once. Drop removes
/// that name.
#[cfg(test)]
struct CopyBytesFail {
    previous: bool,
}

#[cfg(test)]
impl CopyBytesFail {
    fn arm() -> Self {
        let previous = COPY_BYTES_FAILS.with(|slot| slot.replace(true));
        Self { previous }
    }
}

#[cfg(test)]
impl Drop for CopyBytesFail {
    fn drop(&mut self) {
        COPY_BYTES_FAILS.with(|slot| slot.set(self.previous));
    }
}

/// Path ids come back missing until this guard drops. A Windows file whose
/// id cannot be read takes that path in production.
#[cfg(test)]
struct HideEntryKeys {
    previous: bool,
}

#[cfg(test)]
impl HideEntryKeys {
    fn arm() -> Self {
        let previous = HIDE_ENTRY_KEYS.with(|slot| slot.replace(true));
        Self { previous }
    }
}

#[cfg(test)]
impl Drop for HideEntryKeys {
    fn drop(&mut self) {
        HIDE_ENTRY_KEYS.with(|slot| slot.set(self.previous));
    }
}

/// The id of an already open read handle comes back missing until this guard
/// drops. `HideEntryKeys` does not do this: that one hides path ids only.
#[cfg(test)]
struct HideOpenedFileKeys {
    previous: bool,
}

#[cfg(test)]
impl HideOpenedFileKeys {
    fn arm() -> Self {
        let previous = HIDE_OPENED_FILE_KEYS.with(|slot| slot.replace(true));
        Self { previous }
    }
}

#[cfg(test)]
impl Drop for HideOpenedFileKeys {
    fn drop(&mut self) {
        HIDE_OPENED_FILE_KEYS.with(|slot| slot.set(self.previous));
    }
}

/// The next `count` replacement renames fail.
#[cfg(test)]
struct RenameFails {
    previous: u32,
}

#[cfg(test)]
impl RenameFails {
    fn times(count: u32) -> Self {
        let previous = REPLACE_RENAMES_LEFT.with(|slot| slot.replace(count));
        Self { previous }
    }
}

#[cfg(test)]
impl Drop for RenameFails {
    fn drop(&mut self) {
        REPLACE_RENAMES_LEFT.with(|slot| slot.set(self.previous));
    }
}

/// The next `set_times` on a copied file fails. The copy stops, and the claim
/// is dropped.
#[cfg(test)]
pub(crate) fn fail_next_set_times() {
    SET_TIMES_FAILS.with(|slot| slot.set(true));
}

#[cfg(test)]
pub(crate) fn clear_set_times_failure() {
    SET_TIMES_FAILS.with(|slot| slot.set(false));
}

/// After the next child file is created, `hook` runs once with its path.
#[cfg(all(test, unix))]
pub(crate) fn on_next_child_file(hook: fn(&Path)) {
    CHILD_CREATED_HOOK.with(|slot| slot.set(Some(hook)));
}

#[cfg(all(test, unix))]
pub(crate) fn clear_child_file_hook() {
    CHILD_CREATED_HOOK.with(|slot| slot.set(None));
}

/// After the child file is written, `hook` runs once before the staging id
/// is checked again.
#[cfg(all(test, unix))]
pub(crate) fn on_child_file_after_write(hook: fn(&Path)) {
    CHILD_AFTER_WRITE.with(|slot| slot.set(Some(hook)));
}

#[cfg(all(test, unix))]
pub(crate) fn clear_child_after_write() {
    CHILD_AFTER_WRITE.with(|slot| slot.set(None));
}

fn place_staged_over_link(link: &Path, staged: &Path, stamp: &EntryStamp) -> Result<(), String> {
    if !stamp.same_file(staged) {
        return Err(lost_link_copy_error(link));
    }
    // This rename replaces the symlink on purpose. A no-replace rename would
    // fail because the link is already there. The rename after the link is
    // removed goes through `rename_new`, so a name taken in that gap is not
    // overwritten.
    let first = match fs::rename(staged, link) {
        Ok(()) => return Ok(()),
        Err(err) => err,
    };
    // A directory renamed onto a link is refused where the link is not a
    // directory (`ENOTDIR` on Linux). The copy is already finished, so the
    // link itself can be removed now. Between that removal and the rename
    // the name is empty, and if the link cannot be put back the staged copy
    // stays and the error names it for the user.
    if !staging_is_dir(staged) {
        return Err(format!(
            "Failed to replace link {}: {first}",
            link.display()
        ));
    }
    let Ok(meta) = fs::symlink_metadata(link) else {
        return Err(format!(
            "Failed to replace link {}: {first}",
            link.display()
        ));
    };
    if !is_link(&meta) {
        return Err(format!(
            "Failed to replace link {}: {first}",
            link.display()
        ));
    }
    let target = fs::read_link(link)
        .map_err(|err| format!("Failed to read link {}: {err}", link.display()))?;
    let dir_link = link_is_directory(&meta);
    remove_symlink(link, &meta)?;
    if let Err(_err) = rename_claimed_dir(staged, link) {
        if let Err(_restore) = restore_symlink(link, &target, dir_link) {
            return Err(kept_link_copy_error(staged, link, &target));
        }
        return Err(format!("Failed to replace link {}", link.display()));
    }
    Ok(())
}

/// The second rename, after the directory link is gone. Tests can make this
/// one call fail without changing the first rename.
fn rename_claimed_dir(staged: &Path, link: &Path) -> std::io::Result<()> {
    #[cfg(all(test, unix))]
    if let Some(hook) = SECOND_DIR_RENAME.with(|slot| slot.borrow_mut().take()) {
        return hook(staged, link);
    }
    crate::action_plan::rename_new(staged, link)
}

#[cfg(all(test, unix))]
#[allow(clippy::type_complexity)]
type SecondDirRename = std::cell::RefCell<Option<fn(&Path, &Path) -> std::io::Result<()>>>;

#[cfg(all(test, unix))]
thread_local! {
    static SECOND_DIR_RENAME: SecondDirRename = const { std::cell::RefCell::new(None) };
}

/// The next directory rename onto a link fails through `hook`, once.
#[cfg(all(test, unix))]
pub(crate) fn fail_next_directory_rename(hook: fn(&Path, &Path) -> std::io::Result<()>) {
    SECOND_DIR_RENAME.with(|slot| *slot.borrow_mut() = Some(hook));
}

/// Drops a hook a test did not reach.
#[cfg(all(test, unix))]
pub(crate) fn clear_directory_rename_hook() {
    SECOND_DIR_RENAME.with(|slot| *slot.borrow_mut() = None);
}

/// After the link is gone, a non-empty directory takes its place so the
/// rename fails, then that directory is removed so the link can be restored.
#[cfg(all(test, unix))]
pub(crate) fn block_dir_rename_then_clear(staged: &Path, link: &Path) -> std::io::Result<()> {
    fs::create_dir(link)?;
    fs::write(link.join("busy.txt"), b"x")?;
    let err = match fs::rename(staged, link) {
        Ok(()) => return Ok(()),
        Err(err) => err,
    };
    fs::remove_dir_all(link)?;
    Err(err)
}

/// After the link is gone, a non-empty directory stays, so the rename and the
/// restore both fail.
#[cfg(all(test, unix))]
pub(crate) fn block_dir_rename(staged: &Path, link: &Path) -> std::io::Result<()> {
    fs::create_dir(link)?;
    fs::write(link.join("busy.txt"), b"x")?;
    fs::rename(staged, link)
}

fn staging_is_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| !is_link(&meta) && meta.is_dir())
}

fn link_is_directory(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        meta.file_type().is_symlink_dir()
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

#[cfg(unix)]
fn restore_symlink(path: &Path, target: &Path, _dir: bool) -> Result<(), String> {
    std::os::unix::fs::symlink(target, path)
        .map_err(|err| format!("Failed to restore link {}: {err}", path.display()))
}

#[cfg(windows)]
fn restore_symlink(path: &Path, target: &Path, dir: bool) -> Result<(), String> {
    use std::os::windows::fs::{symlink_dir, symlink_file};
    let result = if dir {
        symlink_dir(target, path)
    } else {
        symlink_file(target, path)
    };
    result.map_err(|err| format!("Failed to restore link {}: {err}", path.display()))
}

#[cfg(not(any(unix, windows)))]
fn restore_symlink(path: &Path, _target: &Path, _dir: bool) -> Result<(), String> {
    Err(format!("Failed to restore link {}", path.display()))
}

fn discard_staging(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if is_link(&meta) {
        let _ = remove_symlink(path, &meta);
    } else if meta.is_dir() {
        let _ = fs::remove_dir_all(path);
    } else {
        let _ = fs::remove_file(path);
    }
}

fn path_is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| is_link(&meta))
}

/// Unit separator. Not a character a path uses.
const KEPT_LINK_SEP: char = '\u{1}';
const KEPT_LINK_PREFIX: &str = "aifm-linkcopy-kept\u{1}";

/// A copy left on disk because the link could not be replaced or restored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeptLinkCopy {
    pub staged: PathBuf,
    pub link_name: String,
    pub target: String,
}

fn kept_link_copy_error(staged: &Path, link: &Path, target: &Path) -> String {
    let link_name = link
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| link.display().to_string());
    format!(
        "{KEPT_LINK_PREFIX}{}{KEPT_LINK_SEP}{link_name}{KEPT_LINK_SEP}{}",
        staged.display(),
        target.display()
    )
}

const LOST_LINK_PREFIX: &str = "aifm-linkcopy-lost\u{1}";

/// The link named when a claimed staging disappeared during the copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LostLinkCopy {
    pub link_name: String,
}

fn lost_link_copy_error(link: &Path) -> String {
    let link_name = link
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| link.display().to_string());
    format!("{LOST_LINK_PREFIX}{link_name}")
}

/// The link named in an error that refused to rebuild a moved staging.
pub fn lost_link_copy(err: &str) -> Option<LostLinkCopy> {
    let link_name = err.strip_prefix(LOST_LINK_PREFIX)?;
    if link_name.is_empty() || link_name.contains(KEPT_LINK_SEP) {
        return None;
    }
    Some(LostLinkCopy {
        link_name: link_name.to_string(),
    })
}

/// The staged copy, link name, and target stored in a keep-the-copy error.
pub fn kept_link_copy(err: &str) -> Option<KeptLinkCopy> {
    let rest = err.strip_prefix(KEPT_LINK_PREFIX)?;
    let mut parts = rest.split(KEPT_LINK_SEP);
    let staged = parts.next()?;
    let link_name = parts.next()?;
    let target = parts.next()?;
    if parts.next().is_some() || staged.is_empty() || link_name.is_empty() {
        return None;
    }
    Some(KeptLinkCopy {
        staged: PathBuf::from(staged),
        link_name: link_name.to_string(),
        target: target.to_string(),
    })
}

/// Where a kept copy is after a refresh. A report from that refresh wins.
/// Otherwise a path that is still on disk, including an aside name.
pub fn settled_kept_path(kept: &KeptLinkCopy, reports: &[LinkCopyReclaim]) -> PathBuf {
    let Some(parent) = kept.staged.parent() else {
        return kept.staged.clone();
    };
    for report in reports {
        if let Some((_, aside)) = report
            .aside
            .iter()
            .find(|(name, _)| name == &kept.link_name)
        {
            let path = parent.join(aside);
            if fs::symlink_metadata(&path).is_ok() {
                return path;
            }
        }
        if report.restored.iter().any(|name| name == &kept.link_name) {
            let path = parent.join(&kept.link_name);
            if fs::symlink_metadata(&path).is_ok() {
                return path;
            }
        }
    }
    if fs::symlink_metadata(&kept.staged).is_ok() {
        return kept.staged.clone();
    }
    let aside = parent.join(format!("{}.aifm-linkkept", kept.link_name));
    if fs::symlink_metadata(&aside).is_ok() {
        return aside;
    }
    for n in 2..10_000u32 {
        let path = parent.join(format!("{}.aifm-linkkept-{n}", kept.link_name));
        if fs::symlink_metadata(&path).is_ok() {
            return path;
        }
    }
    kept.staged.clone()
}

/// What [`reclaim_link_copies_in`] did in one folder. Nothing is deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkCopyReclaim {
    /// Intended names the temp was renamed back to.
    pub restored: Vec<String>,
    /// Intended name and the aside name, when the intended name was taken.
    pub aside: Vec<(String, String)>,
    /// Temp names that could not be moved. They are still in the folder.
    pub failed: Vec<String>,
    /// Older `.{name}.aifm-linkcopy-N` names. They are left in place and only
    /// reported, because a user file can have that shape.
    pub legacy: Vec<String>,
}

impl LinkCopyReclaim {
    pub(crate) fn is_empty(&self) -> bool {
        self.restored.is_empty()
            && self.aside.is_empty()
            && self.failed.is_empty()
            && self.legacy.is_empty()
    }
}

/// Puts an app temp back, but only the names directly in `dir`.
///
/// The name must carry the `aifmv1` marker. A lock file next to it means a
/// copy may still be running. This computer is a lock whose machine id and
/// host name both match. One missing or different, including a copied
/// machine id, is judged only by whether that mtime has sat still for a day
/// of this process's clock. On this computer a live pid is never reclaimed.
/// A dead pid is reclaimed. Without a lock, a free intended name gets the
/// temp. A name that is already there, including a symlink, is not replaced. The
/// rename itself refuses to replace an existing file or empty directory. A
/// temp that cannot be moved stays and is listed in
/// [`LinkCopyReclaim::failed`]. An older `.{name}.aifm-linkcopy-N` name is
/// left where it is and listed in [`LinkCopyReclaim::legacy`]. Children of
/// `dir` are not scanned.
pub fn reclaim_link_copies_in(dir: &Path) -> LinkCopyReclaim {
    let mut report = LinkCopyReclaim {
        restored: Vec::new(),
        aside: Vec::new(),
        failed: Vec::new(),
        legacy: Vec::new(),
    };
    let Ok(rd) = fs::read_dir(dir) else {
        return report;
    };
    let mut pending = Vec::new();
    for entry in rd.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if let Some(parsed) = parse_link_copy_name(&name) {
            if parsed.is_lock {
                let staging = dir.join(&parsed.staging_name);
                if fs::symlink_metadata(&staging).is_err()
                    && link_copy_owner_done(&entry.path(), &parsed)
                    && remove_our_orphan_lock(&entry.path())
                {
                    forget_lock_watch(&entry.path());
                }
                continue;
            }
            let lock = dir.join(format!("{name}.lock"));
            pending.push(PendingReclaim {
                temp: entry.path(),
                name,
                intended: parsed.intended.clone(),
                lock,
                kind: PendingKind::Link(parsed),
            });
            continue;
        }
        if legacy_link_copy_name(&name) {
            report.legacy.push(name);
            continue;
        }
        if let Some(parsed) = parse_reserve_lock(&name) {
            let secret = dir.join(name.trim_end_matches(".lock"));
            // Delete only our `aifmv1` lock, and only when the path is still
            // the file that was read. A date-like user file such as
            // `.aifm-reserve-2024-01-02.lock` parses as three numbers and is
            // left alone.
            if fs::symlink_metadata(&secret).is_err()
                && may_reclaim_reserve(&entry.path(), parsed.pid)
                && remove_our_orphan_lock(&entry.path())
            {
                forget_lock_watch(&entry.path());
            }
            continue;
        }
        // A reserve name with no lock is crash recovery. The process died
        // before the lock was written, or the lock was lost. Those bytes are
        // moved back on purpose, even when a person could have chosen the
        // same name. A missing lock is not only a notice.
        if let Some(parsed) = parse_reserve_name(&name) {
            let lock = dir.join(format!("{name}.lock"));
            let intended = parsed.intended.clone().unwrap_or_else(|| {
                lock_id_line(&lock, "aifm-intended:")
                    .filter(|name| reserve_component_ok(name))
                    .unwrap_or_else(|| "aifm-reserve-kept".to_string())
            });
            pending.push(PendingReclaim {
                temp: entry.path(),
                name,
                intended,
                lock,
                kind: PendingKind::Reserve(parsed.pid),
            });
            continue;
        }
        // `.{name}.aifm-filecopy-aifmv1-{pid}-{secs}-{n}` plus the lock beside
        // it. The older `{pid}-{n}` shape is parsed too.
        // The token is this app's marker. A name without it is left alone,
        // even when the pid in it is dead on this computer. A lock that does
        // not name this computer is the link-copy rule: the pid is not used.
        // Children of `dir` are not visited.
        if let Some(parsed) = parse_file_copy_name(&name) {
            if entry.file_type().is_ok_and(|kind| kind.is_file()) {
                let lock = dir.join(format!("{name}.lock"));
                pending.push(PendingReclaim {
                    temp: entry.path(),
                    name,
                    intended: parsed.intended,
                    lock,
                    kind: PendingKind::FileCopy(parsed.pid),
                });
            }
        }
    }
    // Locks already in the watch go first. Reclaiming one frees its slot, and
    // the next lock in this same sweep can take that slot. A lock that does
    // not fit is a first look later, which is never stale.
    pending.sort_by(|left, right| left.temp.cmp(&right.temp));
    let mut watched = Vec::new();
    let mut fresh = Vec::new();
    for item in pending {
        if lock_is_watched(&item.lock) {
            watched.push(item);
        } else {
            fresh.push(item);
        }
    }
    for item in watched.into_iter().chain(fresh) {
        let ready = match &item.kind {
            PendingKind::Link(parsed) => may_reclaim_link_copy(dir, &item.name, parsed),
            PendingKind::Reserve(pid) => may_reclaim_reserve(&item.lock, *pid),
            PendingKind::FileCopy(pid) => may_reclaim_file_copy(dir, &item.name, *pid),
        };
        if ready {
            reclaim_one_link_copy(dir, &item.temp, &item.name, &item.intended, &mut report);
        }
    }
    report.legacy.sort();
    report
}

struct PendingReclaim {
    temp: PathBuf,
    name: String,
    intended: String,
    lock: PathBuf,
    kind: PendingKind,
}

enum PendingKind {
    Link(ParsedLinkCopy),
    Reserve(u32),
    FileCopy(u32),
}

struct ParsedFileCopy {
    intended: String,
    pid: u32,
}

/// `.{intended}.aifm-filecopy-aifmv1-{pid}-{secs}-{n}`. The older
/// `.{intended}.aifm-filecopy-aifmv1-{pid}-{n}` shape is still recognized, so
/// a leftover from before the second was added can be restored. The
/// `aifmv1` token is the same marker a link-copy name carries. Without it
/// the name is not ours, so a dead pid in a lookalike is not enough to move
/// the file.
fn parse_file_copy_name(file_name: &str) -> Option<ParsedFileCopy> {
    let rest = file_name.strip_prefix('.')?;
    let mark = ".aifm-filecopy-aifmv1-";
    let idx = rest.rfind(mark)?;
    if idx == 0 {
        return None;
    }
    let intended = &rest[..idx];
    if !reserve_component_ok(intended) {
        return None;
    }
    let tail = &rest[idx + mark.len()..];
    let mut parts = tail.split('-');
    let pid = parts.next()?.parse::<u32>().ok()?;
    let second = parts.next()?;
    if second.is_empty() || !second.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if let Some(n) = parts.next() {
        if parts.next().is_some() || n.is_empty() || !n.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
    }
    Some(ParsedFileCopy {
        intended: intended.to_string(),
        pid,
    })
}

/// `.{intended}.aifm-linkcopy-N` with no `aifmv1` token. Not moved.
fn legacy_link_copy_name(file_name: &str) -> bool {
    let Some(rest) = file_name.strip_prefix('.') else {
        return false;
    };
    let mark = ".aifm-linkcopy-";
    let Some(idx) = rest.rfind(mark) else {
        return false;
    };
    if idx == 0 {
        return false;
    }
    let intended = &rest[..idx];
    if intended.is_empty() || intended == "." || intended == ".." || intended.contains(['/', '\\'])
    {
        return false;
    }
    let tail = &rest[idx + mark.len()..];
    !tail.is_empty() && tail.bytes().all(|byte| byte.is_ascii_digit())
}

struct ParsedLinkCopy {
    intended: String,
    staging_name: String,
    pid: u32,
    secs: u64,
    is_lock: bool,
}

fn parse_link_copy_name(file_name: &str) -> Option<ParsedLinkCopy> {
    let rest = file_name.strip_prefix('.')?;
    let mark = ".aifm-linkcopy-aifmv1-";
    let idx = rest.rfind(mark)?;
    if idx == 0 {
        return None;
    }
    let intended = &rest[..idx];
    if intended.is_empty() || intended == "." || intended == ".." || intended.contains(['/', '\\'])
    {
        return None;
    }
    let tail = &rest[idx + mark.len()..];
    let (tail, is_lock) = match tail.strip_suffix(".lock") {
        Some(bare) => (bare, true),
        None => (tail, false),
    };
    let mut parts = tail.split('-');
    let pid = parts.next()?.parse::<u32>().ok()?;
    let secs = parts.next()?.parse::<u64>().ok()?;
    let n = parts.next()?;
    if parts.next().is_some() || n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let staging_name = if is_lock {
        file_name.trim_end_matches(".lock").to_string()
    } else {
        file_name.to_string()
    };
    Some(ParsedLinkCopy {
        intended: intended.to_string(),
        staging_name,
        pid,
        secs,
        is_lock,
    })
}

/// A day since the lock was last touched. A live pid on this computer is
/// never reclaimed, however old that touch is.
const LINK_COPY_STALE_AFTER: u64 = 24 * 60 * 60;

struct ParsedReserve {
    intended: Option<String>,
    pid: u32,
}

fn reserve_component_ok(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\'])
}

fn parse_reserve_tail(tail: &str) -> Option<u32> {
    let mut parts = tail.split('-');
    let pid = parts.next()?.parse::<u32>().ok()?;
    let nanos = parts.next()?;
    let n = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if nanos.is_empty() || !nanos.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if n.is_empty() || !n.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    Some(pid)
}

/// `.{intended}.aifm-reserve-{pid}-{nanos}-{n}`, or the older
/// `.aifm-reserve-{pid}-{nanos}-{n}` with no intended name.
fn parse_reserve_name(file_name: &str) -> Option<ParsedReserve> {
    if file_name.ends_with(".lock") {
        return None;
    }
    let rest = file_name.strip_prefix('.')?;
    let mark = ".aifm-reserve-";
    if let Some(idx) = rest.rfind(mark) {
        if idx > 0 {
            let intended = &rest[..idx];
            if !reserve_component_ok(intended) {
                return None;
            }
            let pid = parse_reserve_tail(&rest[idx + mark.len()..])?;
            return Some(ParsedReserve {
                intended: Some(intended.to_string()),
                pid,
            });
        }
    }
    let tail = rest.strip_prefix("aifm-reserve-")?;
    Some(ParsedReserve {
        intended: None,
        pid: parse_reserve_tail(tail)?,
    })
}

fn parse_reserve_lock(file_name: &str) -> Option<ParsedReserve> {
    parse_reserve_name(file_name.strip_suffix(".lock")?)
}

/// Our lock body is the `aifmv1` line written by [`link_lock_body`].
fn lock_body_is_ours(body: &str) -> bool {
    body.lines().any(|line| line == "aifmv1")
}

/// Removes `path` only when it is a regular file, the bytes are our lock,
/// and the path is still that same file. The identity is the device and
/// inode, or the Windows file id. A replacement, a directory, or any other
/// body is left in place.
fn remove_our_orphan_lock(path: &Path) -> bool {
    let Ok(before) = fs::symlink_metadata(path) else {
        return false;
    };
    if !before.is_file() {
        return false;
    }
    let Some(stamp) = EntryStamp::capture(path) else {
        return false;
    };
    if !stamp.has_identity() {
        return false;
    }
    // A test can replace the name here, after the type check and before the
    // read. The read does not follow a symlink and does not wait on a pipe.
    #[cfg(test)]
    if let Some(hook) = ORPHAN_BODY_SWAP.with(|slot| slot.take()) {
        hook(path);
    }
    let Some(body) = read_lock_body(path) else {
        return false;
    };
    if !lock_body_is_ours(&body) {
        return false;
    }
    // A test can replace the path here. The check below has to see that
    // other file and leave both of them in place.
    #[cfg(test)]
    if let Some(hook) = ORPHAN_LOCK_SWAP.with(|slot| slot.take()) {
        hook(path);
    }
    // One parent fd: stat that name, then unlink it. Not a second lookup.
    // Unix `unlinkat` failure is already logged. This bool is only "removed".
    #[cfg(unix)]
    {
        remove_confirmed_name(path, &stamp).unwrap_or_default()
    }
    #[cfg(not(unix))]
    {
        remove_confirmed_name(path, &stamp)
    }
}

#[cfg(test)]
thread_local! {
    static ORPHAN_LOCK_SWAP: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
    static ORPHAN_BODY_SWAP: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
}

/// Bytes of a regular file at `path`. On Unix the open is `O_NOFOLLOW` and
/// `O_NONBLOCK`: a symlink is not followed, and a pipe does not wait for a
/// writer. On Windows the open sets `FILE_FLAG_OPEN_REPARSE_POINT`, and a
/// reparse point is not read. The handle is what gets read, not a second
/// path lookup.
fn read_lock_body(path: &Path) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut options = fs::OpenOptions::new();
        options.read(true);
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC);
        let mut file = options.open(path).ok()?;
        if !file.metadata().ok()?.is_file() {
            return None;
        }
        let mut body = String::new();
        std::io::Read::read_to_string(&mut file, &mut body).ok()?;
        Some(body)
    }
    #[cfg(not(unix))]
    {
        use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        let mut options = fs::OpenOptions::new();
        options.read(true);
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        let mut file = options.open(path).ok()?;
        let meta = file.metadata().ok()?;
        if !meta.is_file() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
        let mut body = String::new();
        std::io::Read::read_to_string(&mut file, &mut body).ok()?;
        Some(body)
    }
}

/// Unlinks `path` when that name is still the regular file `(dev, ino)`.
/// The parent fd, the second `fstatat`, and `unlinkat` are
/// [`remove_confirmed_name`]. A different file is left in place.
#[cfg(unix)]
pub(crate) fn unlink_if_dev_ino(path: &Path, dev: u64, ino: u64) -> std::io::Result<bool> {
    let stamp = EntryStamp {
        key: Some(EntryKey::DevIno(dev, ino)),
        size: 0,
        modified: None,
    };
    remove_confirmed_name(path, &stamp)
}

// Runs after the first identity stat and before the second. A test uses it
// to put another file on the name. The second stat has to leave that file.
#[cfg(all(test, unix))]
thread_local! {
    static UNLINK_NAME_SWAP: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
    /// Runs before the parent directory is opened. A test uses it to make
    /// that open fail. The error has to reach the caller.
    static UNLINK_BEFORE_PARENT_OPEN: std::cell::Cell<Option<fn(&Path)>> =
        const { std::cell::Cell::new(None) };
}

// Same gap as `UNLINK_NAME_SWAP`, before the path is opened for the file
// id check. The id comparison is what leaves the file the hook just put here.
#[cfg(all(test, windows))]
thread_local! {
    static UNLINK_NAME_SWAP: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
}

#[cfg(all(test, not(unix)))]
thread_local! {
    static CONFIRM_REMOVE_SWAP: std::cell::Cell<Option<fn(&Path)>> =
        const { std::cell::Cell::new(None) };
}

/// Unlinks the last component when it is still `stamp` and a regular file.
///
/// The parent is opened once. That fd is the one `fstatat` and `unlinkat`
/// use, so the parent path is not looked up again. `O_NOFOLLOW` does not
/// follow a symlink that has taken the parent name. The name is stated
/// twice. A test hook sits between those stats, and a file that lands in
/// that gap is not unlinked. A gap remains after the second stat on Unix,
/// including macOS: POSIX has no inode-conditional unlink.
#[cfg(unix)]
fn remove_confirmed_name(path: &Path, stamp: &EntryStamp) -> std::io::Result<bool> {
    remove_confirmed_name_kind(path, stamp, UnlinkKind::File)
}

#[cfg(unix)]
fn remove_confirmed_name_kind(
    path: &Path,
    stamp: &EntryStamp,
    kind: UnlinkKind,
) -> std::io::Result<bool> {
    use std::os::unix::ffi::OsStrExt;
    let Some(name) = path.file_name() else {
        return Ok(false);
    };
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let Ok(parent_c) = std::ffi::CString::new(parent.as_os_str().as_bytes()) else {
        return Ok(false);
    };
    let Ok(name_c) = std::ffi::CString::new(name.as_bytes()) else {
        return Ok(false);
    };
    // The hook can replace the parent with something `O_DIRECTORY` refuses.
    // That open has to fail the call, not look like "nothing to delete".
    #[cfg(test)]
    if let Some(hook) = UNLINK_BEFORE_PARENT_OPEN.with(|slot| slot.take()) {
        hook(path);
    }
    // SAFETY: `parent_c` is NUL-terminated and lives across the call.
    // `O_NOFOLLOW` refuses a symlink at the parent name. `O_DIRECTORY`
    // refuses a file. The fd is closed before this function returns.
    let dirfd = unsafe {
        libc::open(
            parent_c.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if dirfd < 0 {
        return Err(parent_open_failure(std::io::Error::last_os_error()));
    }
    let deleted = unlink_name_if_ours(dirfd, &name_c, stamp, path, kind);
    // SAFETY: `dirfd` was opened above and is not used again.
    unsafe { libc::close(dirfd) };
    deleted
}

/// `true` when `mode` is a regular file, the same test as `is_file`.
#[cfg(unix)]
fn mode_is_file(mode: libc::mode_t) -> bool {
    (mode & libc::S_IFMT) == libc::S_IFREG
}

#[cfg(unix)]
fn mode_matches(mode: libc::mode_t, kind: UnlinkKind) -> bool {
    match kind {
        UnlinkKind::File => mode_is_file(mode),
        UnlinkKind::Symlink => (mode & libc::S_IFMT) == libc::S_IFLNK,
        UnlinkKind::Directory => (mode & libc::S_IFMT) == libc::S_IFDIR,
    }
}

/// What [`unlink_matching`] may remove. A symlink is the link, not its target.
#[derive(Clone, Copy)]
pub(crate) enum UnlinkKind {
    /// A regular file. A symlink at the name is left.
    File,
    /// The symlink itself. `unlinkat` does not follow it.
    Symlink,
    /// A real directory. A symlink at the name is left.
    Directory,
}

/// Removes `path` when it is still `stamp`.
///
/// Unix opens the parent once and runs `fstatat` twice, then `unlinkat`, all
/// on that fd. The hook between the two stats is the gap a test fills. A
/// file that lands there is left. POSIX still has no inode-conditional
/// unlink after the second stat.
/// Windows opens `path` with `DELETE` and `FILE_FLAG_OPEN_REPARSE_POINT`,
/// checks the handle's id, and marks that handle. The path is not what
/// `remove_file` deletes.
pub(crate) fn unlink_matching(
    path: &Path,
    stamp: &EntryStamp,
    kind: UnlinkKind,
) -> std::io::Result<bool> {
    if !stamp.has_identity() {
        return Ok(false);
    }
    #[cfg(unix)]
    {
        remove_confirmed_name_kind(path, stamp, kind)
    }
    #[cfg(windows)]
    {
        delete_handle_if_stamp(path, stamp, kind)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (path, kind);
        Ok(false)
    }
}

#[cfg(unix)]
struct CloseFd(libc::c_int);
#[cfg(unix)]
impl Drop for CloseFd {
    fn drop(&mut self) {
        // SAFETY: the fd was opened in this function and is not used again.
        unsafe { libc::close(self.0) };
    }
}

#[cfg(unix)]
fn unlink_flags(kind: UnlinkKind) -> libc::c_int {
    match kind {
        UnlinkKind::Directory => libc::AT_REMOVEDIR,
        UnlinkKind::File | UnlinkKind::Symlink => 0,
    }
}

/// Opens a directory when `kind` is [`UnlinkKind::Directory`]. Other kinds
/// do not need a second fd. The caller closes the fd.
#[cfg(unix)]
fn open_directory_fd(
    dirfd: libc::c_int,
    name: &std::ffi::CStr,
    kind: UnlinkKind,
) -> std::io::Result<Option<libc::c_int>> {
    if !matches!(kind, UnlinkKind::Directory) {
        return Ok(None);
    }
    // SAFETY: `dirfd` is the open parent and `name` is one component.
    // `O_DIRECTORY` refuses a file. `O_NOFOLLOW` refuses a symlink.
    let fd = unsafe {
        libc::openat(
            dirfd,
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(Some(fd))
}

#[cfg(unix)]
fn fd_is_stamp(fd: libc::c_int, stamp: &EntryStamp) -> bool {
    // SAFETY: `libc::stat` is a plain C struct. `fstat` writes it before
    // any field is read. A failed call leaves it unread.
    let mut info: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: `fd` is the directory opened above.
    let rc = unsafe { libc::fstat(fd, &mut info) };
    if rc != 0 {
        return false;
    }
    #[allow(clippy::unnecessary_cast)]
    let dev = info.st_dev as u64;
    #[allow(clippy::unnecessary_cast)]
    let ino = info.st_ino as u64;
    stamp.same_dev_ino(dev, ino)
}

/// The name still has the inode of the fd this process is holding.
#[cfg(unix)]
fn name_is_open_fd(dirfd: libc::c_int, name: &std::ffi::CStr, fd: libc::c_int) -> bool {
    // SAFETY: `libc::stat` is a plain C struct. Both calls write it before
    // any field is read.
    let mut named: libc::stat = unsafe { std::mem::zeroed() };
    let mut held: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: `dirfd` is the open parent and `name` is one component.
    // `AT_SYMLINK_NOFOLLOW` stats that name. `fd` is the directory we opened.
    let named_rc =
        unsafe { libc::fstatat(dirfd, name.as_ptr(), &mut named, libc::AT_SYMLINK_NOFOLLOW) };
    let held_rc = unsafe { libc::fstat(fd, &mut held) };
    named_rc == 0 && held_rc == 0 && named.st_dev == held.st_dev && named.st_ino == held.st_ino
}

/// `true` when `name` in `dirfd` is still the regular file `stamp` names.
/// `AT_SYMLINK_NOFOLLOW` stats the name. A symlink is not a regular file,
/// even when it points at `stamp`.
#[cfg(unix)]
fn name_is_our_file(
    dirfd: libc::c_int,
    name: &std::ffi::CStr,
    stamp: &EntryStamp,
    kind: UnlinkKind,
) -> bool {
    // SAFETY: `libc::stat` is a plain C struct. `fstatat` writes it before
    // any field is read. A failed call leaves it unread.
    let mut info: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: `dirfd` is the open parent and `name` is one component.
    // `AT_SYMLINK_NOFOLLOW` stats that name, not a link target.
    let rc = unsafe { libc::fstatat(dirfd, name.as_ptr(), &mut info, libc::AT_SYMLINK_NOFOLLOW) };
    if rc != 0 || !mode_matches(info.st_mode, kind) {
        return false;
    }
    // `dev_t` is `u64` on Linux and `i32` on macOS. `as u64` matches
    // `MetadataExt::dev` / `ino`, which is what `EntryStamp` stored.
    // The cast is a no-op where the field is already `u64`.
    #[allow(clippy::unnecessary_cast)]
    let dev = info.st_dev as u64;
    #[allow(clippy::unnecessary_cast)]
    let ino = info.st_ino as u64;
    stamp.same_dev_ino(dev, ino)
}

#[cfg(unix)]
fn unlink_name_if_ours(
    dirfd: libc::c_int,
    name: &std::ffi::CString,
    stamp: &EntryStamp,
    path: &Path,
    kind: UnlinkKind,
) -> std::io::Result<bool> {
    if !name_is_our_file(dirfd, name, stamp, kind) {
        return Ok(false);
    }
    // A directory is removed only while this fd still names it. The name can
    // be replaced by another empty directory after `same_file`; that one is
    // a different inode and is left.
    let held = match open_directory_fd(dirfd, name, kind) {
        Ok(fd) => fd,
        Err(_) => return Ok(false),
    };
    let held_fd = held.map(CloseFd);
    if let Some(fd) = held_fd.as_ref().map(|guard| guard.0) {
        if !fd_is_stamp(fd, stamp) {
            return Ok(false);
        }
    }
    // The hook is the gap between the two stats. The second stat is what
    // refuses the file the hook just put here.
    #[cfg(test)]
    if let Some(hook) = UNLINK_NAME_SWAP.with(|slot| slot.take()) {
        hook(path);
    }
    #[cfg(not(test))]
    let _ = path;
    if !name_is_our_file(dirfd, name, stamp, kind) {
        return Ok(false);
    }
    if let Some(fd) = held_fd.as_ref().map(|guard| guard.0) {
        if !name_is_open_fd(dirfd, name, fd) {
            return Ok(false);
        }
    }
    #[cfg(test)]
    let forced = UNLINKAT_FAILS.with(|slot| slot.replace(false));
    let flags = unlink_flags(kind);
    // SAFETY: `dirfd` is the open parent and `name` is one component.
    // `unlinkat` removes that name only. A symlink is the link, not its target.
    // A directory uses `AT_REMOVEDIR` and only after the open fd still matches.
    // A failure is returned to the caller and logged. It is not ignored.
    #[cfg(test)]
    let rc = if forced {
        -1
    } else {
        unsafe { libc::unlinkat(dirfd, name.as_ptr(), flags) }
    };
    #[cfg(not(test))]
    let rc = unsafe { libc::unlinkat(dirfd, name.as_ptr(), flags) };
    if rc == 0 {
        return Ok(true);
    }
    #[cfg(test)]
    let cause = if forced {
        std::io::Error::other("hook")
    } else {
        std::io::Error::last_os_error()
    };
    #[cfg(not(test))]
    let cause = std::io::Error::last_os_error();
    Err(unlinkat_failure(cause))
}

/// Logs `err` and returns an error whose text starts with `open parent failed`.
#[cfg(unix)]
fn parent_open_failure(err: std::io::Error) -> std::io::Error {
    let err = std::io::Error::other(format!("open parent failed: {err}"));
    eprintln!("{err}");
    err
}

/// Logs `err` and returns an error whose text starts with `unlinkat failed`.
#[cfg(unix)]
fn unlinkat_failure(err: std::io::Error) -> std::io::Error {
    let err = std::io::Error::other(format!("unlinkat failed: {err}"));
    eprintln!("{err}");
    err
}

/// The name is compared twice. A file that takes the name between the two
/// comparisons is left. Windows has no parent directory fd, so a file that
/// takes the name after the second comparison can still be deleted. That
/// remaining gap is a platform limit.
#[cfg(not(unix))]
fn remove_confirmed_name(path: &Path, stamp: &EntryStamp) -> bool {
    unlink_matching(path, stamp, UnlinkKind::File).unwrap_or(false)
}

/// Opens `path` with DELETE and marks that handle when it is still `stamp`.
/// A symlink is opened as the link (`FILE_FLAG_OPEN_REPARSE_POINT`).
#[cfg(windows)]
fn delete_handle_if_stamp(
    path: &Path,
    stamp: &EntryStamp,
    kind: UnlinkKind,
) -> std::io::Result<bool> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfo, SetFileInformationByHandle, DELETE, FILE_DISPOSITION_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    if !stamp.same_file(path) {
        return Ok(false);
    }
    let mut options = fs::OpenOptions::new();
    options.access_mode(DELETE);
    options.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE);
    options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS);
    let file = options.open(path)?;
    if !handle_matches_kind(&file, kind) {
        return Ok(false);
    }
    let Some(opened) = EntryStamp::from_open_file(&file) else {
        return Ok(false);
    };
    if !stamp.same_key(&opened) {
        return Ok(false);
    }
    #[cfg(test)]
    if let Some(hook) = CONFIRM_REMOVE_SWAP.with(|slot| slot.take()) {
        hook(path);
    }
    if !stamp.same_file(path) || !stamp.same_key(&opened) {
        return Ok(false);
    }
    let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
    // SAFETY: `file` was opened with DELETE access and still names `stamp`.
    // The class marks this handle. It does not look the path up again.
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            &info as *const FILE_DISPOSITION_INFO as *const core::ffi::c_void,
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if ok == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(true)
    }
}

/// File, symlink, or directory, from the handle. A reparse point is not a
/// regular file. This is the Windows side of [`mode_matches`].
#[cfg(windows)]
fn handle_matches_kind(file: &fs::File, kind: UnlinkKind) -> bool {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_REPARSE_POINT,
    };
    // SAFETY: the struct is written by the call before any field is read.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `file` is open. The call only reads attributes into `info`.
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
    if ok == 0 {
        return false;
    }
    let reparse = info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0;
    let directory = info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    match kind {
        UnlinkKind::File => !reparse && !directory,
        UnlinkKind::Symlink => reparse,
        UnlinkKind::Directory => directory && !reparse,
    }
}

fn link_copy_owner_done(lock: &Path, parsed: &ParsedLinkCopy) -> bool {
    // The start time stored in the name is not the age.
    let _ = parsed.secs;
    if lock_names_this_machine(lock) {
        match owner_claim(lock, parsed.pid) {
            PidClaim::Alive => false,
            PidClaim::Dead => true,
            PidClaim::Remote => lock_mtime_held_still(lock),
        }
    } else {
        lock_mtime_held_still(lock)
    }
}

/// A local fixed volume may use the pid. Anything else, including a shared
/// folder, does not: a cloned VM can carry the same machine id, host name,
/// and boot time, and the other VM's pid is simply missing here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VolumeKind {
    Fixed,
    /// A share, a removable disk, or a path with no drive. Not used on Unix:
    /// the pid namespace already separates machines, and the variant is what
    /// the shared-folder decision tests.
    #[cfg_attr(not(windows), allow(dead_code))]
    Other,
}

/// What `OpenProcess` and the process start time showed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SeenStart {
    Gone,
    At(u64),
    /// The process is there, and its start time could not be read.
    /// Windows only: Unix maps a live pid to [`SeenStart::At`].
    #[cfg_attr(not(windows), allow(dead_code))]
    Unreadable,
    /// The pid could not be classified.
    Unknown,
}

/// Whether the pid in a lock is this computer's process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PidClaim {
    Alive,
    Dead,
    /// Do not use the pid. The lock's age decides.
    Remote,
}

/// `recorded` is `aifm-start` from the lock. `seen` is the pid's start time
/// when that process can be opened.
///
/// A volume that is not a local fixed drive never uses the pid, so a cloned
/// VM's reservation on a shared folder is not reclaimed just because the pid
/// is missing. On a fixed drive a recorded start time has to match. A
/// different start is another process, and the age rule applies. No recorded
/// start keeps the older rule: a live pid stays, and a missing pid is done.
///
/// Left open: iSCSI and a shared VHD are `DRIVE_FIXED` on Windows, and two
/// cloned VMs that boot in the same second can share the integer boot token.
/// That pair is still one computer here. Only a real Windows machine can
/// show it. A `SUBST` of a network share is asked about by its drive letter;
/// whether real Windows then reports the target's drive type is unchecked.
fn pid_claim(volume: VolumeKind, recorded: Option<u64>, seen: SeenStart) -> PidClaim {
    if volume != VolumeKind::Fixed {
        return PidClaim::Remote;
    }
    match (recorded, seen) {
        (_, SeenStart::Unreadable) => PidClaim::Alive,
        (_, SeenStart::Unknown) => PidClaim::Remote,
        (Some(recorded), SeenStart::At(seen)) if recorded == seen => PidClaim::Alive,
        (Some(_), SeenStart::At(_)) => PidClaim::Remote,
        (None, SeenStart::At(_)) => PidClaim::Alive,
        (_, SeenStart::Gone) => PidClaim::Dead,
    }
}

fn owner_claim(lock: &Path, pid: u32) -> PidClaim {
    #[cfg(windows)]
    {
        pid_claim(volume_kind(lock), recorded_start(lock), seen_start(pid))
    }
    #[cfg(not(windows))]
    {
        let _ = lock;
        // The pid namespace already decided this is the local machine.
        // There is no separate start time on this platform.
        let seen = match pid_liveness(pid) {
            PidLiveness::Alive => SeenStart::At(0),
            PidLiveness::Dead => SeenStart::Gone,
            PidLiveness::Unknown => SeenStart::Unknown,
        };
        pid_claim(VolumeKind::Fixed, None, seen)
    }
}

struct LockSeen {
    mtime: SystemTime,
    since: std::time::Instant,
}

/// mtimes already observed, keyed by the lock path. A lock is old only after
/// the same mtime has sat still for a day of this process's monotonic clock.
/// A wall clock that is a day ahead must not reclaim a lock just written by
/// another computer. The map is not saved: a wall-clock start time would
/// make that jump reclaim a live lock after a restart. Gone and reclaimed
/// paths are dropped, and the map stops at [`LOCK_WATCH_CAP`]. Past that cap
/// the newest observations are dropped and the oldest stay, so a sweep of
/// more locks than the cap can still age the ones it already holds. Dropping
/// an entry makes the next look a first look, which is never stale.
const LOCK_WATCH_CAP: usize = 256;

static LOCK_WATCH: std::sync::LazyLock<
    std::sync::Mutex<std::collections::HashMap<PathBuf, LockSeen>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(std::collections::HashMap::new()));

fn lock_is_watched(lock: &Path) -> bool {
    lock_watch().contains_key(lock)
}

fn lock_watch() -> std::sync::MutexGuard<'static, std::collections::HashMap<PathBuf, LockSeen>> {
    LOCK_WATCH
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

#[cfg(test)]
std::thread_local! {
    static WATCH_GATE_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
static WATCH_GATE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// One hold of the test gate. Nested calls on this thread do not lock again,
/// because `Mutex` is not reentrant and a refresh calls `forget` under it.
#[cfg(test)]
struct WatchHold {
    locked: Option<std::sync::MutexGuard<'static, ()>>,
}

#[cfg(test)]
impl WatchHold {
    fn enter() -> Self {
        let depth = WATCH_GATE_DEPTH.with(|slot| slot.get());
        if depth > 0 {
            WATCH_GATE_DEPTH.with(|slot| slot.set(depth + 1));
            return Self { locked: None };
        }
        let locked = WATCH_GATE
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        WATCH_GATE_DEPTH.with(|slot| slot.set(1));
        Self {
            locked: Some(locked),
        }
    }
}

#[cfg(test)]
impl Drop for WatchHold {
    fn drop(&mut self) {
        WATCH_GATE_DEPTH.with(|slot| slot.set(slot.get().saturating_sub(1)));
        drop(self.locked.take());
    }
}

#[cfg(test)]
fn watch_gate() -> WatchHold {
    WatchHold::enter()
}

fn lock_mtime_held_still(lock: &Path) -> bool {
    #[cfg(test)]
    let _gate = watch_gate();
    let Ok(meta) = fs::symlink_metadata(lock) else {
        forget_lock_watch(lock);
        return false;
    };
    let Ok(mtime) = meta.modified() else {
        return false;
    };
    let now = std::time::Instant::now();
    let mut watch = lock_watch();
    let stale = match watch.get(lock) {
        Some(seen) if seen.mtime == mtime => {
            let age = now.saturating_duration_since(seen.since);
            // Tests add this. Windows `Instant` cannot move before the
            // process started, so a one-day rewind would otherwise be a no-op.
            #[cfg(test)]
            let age = age.saturating_add(watch_extra(lock));
            age.as_secs() >= LINK_COPY_STALE_AFTER
        }
        _ => {
            #[cfg(test)]
            clear_watch_extra(lock);
            watch.insert(lock.to_path_buf(), LockSeen { mtime, since: now });
            false
        }
    };
    if watch.len() > LOCK_WATCH_CAP {
        trim_lock_watch(&mut watch, LOCK_WATCH_CAP);
    }
    stale
}

fn forget_lock_watch(lock: &Path) {
    #[cfg(test)]
    let _gate = watch_gate();
    #[cfg(test)]
    clear_watch_extra(lock);
    lock_watch().remove(lock);
}

#[cfg(test)]
std::thread_local! {
    static WATCH_EXTRA: std::cell::RefCell<
        std::collections::HashMap<PathBuf, std::time::Duration>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
}

#[cfg(test)]
fn watch_extra(lock: &Path) -> std::time::Duration {
    WATCH_EXTRA.with(|extra| extra.borrow().get(lock).copied().unwrap_or_default())
}

#[cfg(test)]
fn clear_watch_extra(lock: &Path) {
    WATCH_EXTRA.with(|extra| {
        extra.borrow_mut().remove(lock);
    });
}

/// Drops locks whose file is gone, then the newest observations, until the
/// map fits. The oldest stay, so they can still become stale. An entry that
/// is dropped is not stale: the next look starts over.
fn trim_lock_watch(watch: &mut std::collections::HashMap<PathBuf, LockSeen>, cap: usize) {
    watch.retain(|path, _| fs::symlink_metadata(path).is_ok());
    if watch.len() <= cap {
        return;
    }
    let mut newest: Vec<_> = watch
        .iter()
        .map(|(path, seen)| (seen.since, path.clone()))
        .collect();
    newest.sort_by_key(|(since, _)| std::cmp::Reverse(*since));
    let overflow = watch.len() - cap;
    for (_, path) in newest.into_iter().take(overflow) {
        watch.remove(&path);
    }
}

/// Moves the remembered observation back, so a test can see a still mtime age
/// out without waiting a day.
#[cfg(test)]
pub(crate) fn lock_watch_contains(lock: &Path) -> bool {
    let _gate = watch_gate();
    lock_watch().contains_key(lock)
}

#[cfg(test)]
pub(crate) fn rewind_lock_watch(lock: &Path, by: std::time::Duration) {
    let _gate = watch_gate();
    if let Some(seen) = lock_watch().get_mut(lock) {
        WATCH_EXTRA.with(|extra| {
            let mut map = extra.borrow_mut();
            let slot = map.entry(lock.to_path_buf()).or_default();
            *slot = slot.saturating_add(by);
        });
        if let Some(since) = seen.since.checked_sub(by) {
            seen.since = since;
        }
    }
}

/// The host, machine id, boot id, and (on Linux) pid namespace all have to
/// match. A cloned VM keeps the machine id and the host name and gets a new
/// boot. A container can share those and still have another pid namespace.
/// Either difference, or a missing line, is an older or foreign body and is
/// judged by time, the same as a remote lock.
fn lock_names_this_machine(lock: &Path) -> bool {
    token_matches(lock, "aifm-mid:", local_machine_id())
        && token_matches(lock, "aifm-host:", local_link_host())
        && boot_token_matches(lock)
        && pid_namespace_matches(lock)
}

/// Both sides are boot seconds when they parse as integers. One second of
/// skew is still this boot. Anything else, including a Linux boot id, has to
/// match exactly.
pub(crate) fn same_boot_token(ours: &str, theirs: &str) -> bool {
    match (ours.parse::<u64>(), theirs.parse::<u64>()) {
        (Ok(left), Ok(right)) => left.abs_diff(right) <= 1,
        _ => ours == theirs,
    }
}

fn boot_token_matches(lock: &Path) -> bool {
    match local_boot_token() {
        Some(ours) => {
            lock_id_line(lock, "aifm-boot:").is_some_and(|theirs| same_boot_token(&ours, &theirs))
        }
        None => false,
    }
}

fn token_matches(lock: &Path, prefix: &str, ours: Option<String>) -> bool {
    match ours {
        Some(ours) => lock_id_line(lock, prefix).as_deref() == Some(ours.as_str()),
        None => false,
    }
}

fn pid_namespace_matches(lock: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        token_matches(lock, "aifm-pidns:", local_pid_namespace())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = lock;
        true
    }
}

fn lock_id_line(lock: &Path, prefix: &str) -> Option<String> {
    let text = read_lock_body(lock)?;
    for line in text.lines() {
        let Some(token) = line.strip_prefix(prefix) else {
            continue;
        };
        let token = token.trim();
        if !token.is_empty() {
            return Some(token.to_string());
        }
    }
    None
}

/// A file-copy temp with our token. A lock is judged like a link-copy lock:
/// this computer and a dead pid, or a foreign lock only after its mtime has
/// sat still. No lock still needs a dead pid, so a live copy is not moved.
fn may_reclaim_file_copy(dir: &Path, name: &str, pid: u32) -> bool {
    let lock = dir.join(format!("{name}.lock"));
    if fs::symlink_metadata(&lock).is_ok() {
        let parsed = ParsedLinkCopy {
            intended: String::new(),
            staging_name: String::new(),
            pid,
            secs: 0,
            is_lock: false,
        };
        return link_copy_owner_done(&lock, &parsed);
    }
    forget_lock_watch(&lock);
    pid_liveness(pid) == PidLiveness::Dead
}

fn may_reclaim_link_copy(dir: &Path, name: &str, parsed: &ParsedLinkCopy) -> bool {
    let lock = dir.join(format!("{name}.lock"));
    if fs::symlink_metadata(&lock).is_err() {
        forget_lock_watch(&lock);
        return true;
    }
    link_copy_owner_done(&lock, parsed)
}

/// Same rule as a link-copy lock. An `aifm-abandoned` line means the owner
/// already gave up, so a still-live pid does not keep the leftover.
fn may_reclaim_reserve(lock: &Path, pid: u32) -> bool {
    if fs::symlink_metadata(lock).is_err() {
        forget_lock_watch(lock);
        return true;
    }
    if lock_id_line(lock, "aifm-abandoned:").is_some() {
        return true;
    }
    let parsed = ParsedLinkCopy {
        intended: String::new(),
        staging_name: String::new(),
        pid,
        secs: 0,
        is_lock: false,
    };
    link_copy_owner_done(lock, &parsed)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PidLiveness {
    Alive,
    Dead,
    Unknown,
}

fn pid_liveness(pid: u32) -> PidLiveness {
    if pid == 0 {
        return PidLiveness::Unknown;
    }
    #[cfg(unix)]
    {
        let Ok(pid) = libc::pid_t::try_from(pid) else {
            return PidLiveness::Unknown;
        };
        // SAFETY: signal 0 does not deliver a signal. It only reports whether
        // `pid` can be signalled. ESRCH means there is no such process.
        let rc = unsafe { libc::kill(pid, 0) };
        pid_liveness_from_kill(rc, std::io::Error::last_os_error().raw_os_error())
    }
    #[cfg(windows)]
    {
        pid_liveness_windows(pid)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        PidLiveness::Unknown
    }
}

/// `EPERM` is a process we are not allowed to signal, so it is still there.
#[cfg(unix)]
fn pid_liveness_from_kill(rc: i32, errno: Option<i32>) -> PidLiveness {
    if rc == 0 {
        return PidLiveness::Alive;
    }
    match errno {
        Some(code) if code == libc::ESRCH => PidLiveness::Dead,
        Some(code) if code == libc::EPERM => PidLiveness::Alive,
        _ => PidLiveness::Unknown,
    }
}

#[cfg(windows)]
fn pid_liveness_windows(pid: u32) -> PidLiveness {
    use windows_sys::Win32::Foundation::{
        GetLastError, ERROR_ACCESS_DENIED, ERROR_INVALID_PARAMETER,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: the access mask only queries the process. A non-null handle is
    // closed below. A null handle means the pid is missing or not openable,
    // which `GetLastError` distinguishes.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if !handle.is_null() {
        close_query_handle(handle);
        return PidLiveness::Alive;
    }
    // SAFETY: called immediately after the failed OpenProcess, before another
    // Win32 call replaces the thread's last error.
    match unsafe { GetLastError() } {
        ERROR_INVALID_PARAMETER => PidLiveness::Dead,
        ERROR_ACCESS_DENIED => PidLiveness::Alive,
        _ => PidLiveness::Unknown,
    }
}

/// Closes a process handle from `OpenProcess`. A failed close is logged and
/// does not change the liveness answer. It is not retried: a second
/// `CloseHandle` would be a double close if the first one already released it.
#[cfg(windows)]
fn close_query_handle(handle: *mut std::ffi::c_void) {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError};
    // SAFETY: `handle` is a non-null process handle from `OpenProcess` and
    // this is its only close.
    let ok = unsafe { CloseHandle(handle) };
    if ok == 0 {
        // SAFETY: called immediately after the failed `CloseHandle`, before
        // another Win32 call replaces the thread's last error.
        let err = unsafe { GetLastError() };
        eprintln!("CloseHandle failed ({err})");
    }
}

#[cfg(windows)]
fn volume_kind(path: &Path) -> VolumeKind {
    let Some(root) = windows_volume_root(path) else {
        return VolumeKind::Other;
    };
    // SAFETY: `root` is NUL-terminated UTF-16 and lives across the call.
    // GetDriveTypeW only reads that path.
    let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
    if kind == DRIVE_FIXED {
        VolumeKind::Fixed
    } else {
        VolumeKind::Other
    }
}

/// Path string for `GetDriveTypeW`. `volume_mount` is the
/// `GetVolumePathNameW` result when the call worked. A mount folder such as
/// `C:\Mount\` is kept. Without that answer the drive letter or UNC share is
/// the root, and `\\?\` / `\\?\UNC\` are stripped first.
///
/// [`volume_root_or_other`] does not use that drive-letter fallback when the
/// API failed. Guessing `C:\` would mark the path Fixed. A failed call is no
/// root, so the volume is Other and the pid is not used.
///
/// `GetVolumePathNameW` is what sees a folder mounted on a fixed drive.
/// iSCSI and a shared VHD still come back as `DRIVE_FIXED`; that limit is
/// documented on [`pid_claim`]. A `SUBST` drive is this letter. Whether real
/// Windows reports the substituted share as remote is unchecked.
#[cfg(any(windows, test))]
fn windows_volume_root_text(path: &str, volume_mount: Option<&str>) -> Option<String> {
    if let Some(mount) = volume_mount.map(str::trim).filter(|text| !text.is_empty()) {
        return normalize_volume_mount(mount);
    }
    fallback_volume_root(&strip_verbatim(path))
}

/// `\\?\`, `\\?\UNC\`, and `\\.\UNC\` with `/` read as `\`. Both UNC prefixes
/// are matched without regard to case, so `\\?\unc\server\share` and
/// `\\.\unc\server\share` are that share. `\\.\C:\` is left as a device path.
#[cfg(any(windows, test))]
fn strip_verbatim(path: &str) -> String {
    let path = path.replace('/', "\\");
    if let Some(rest) = strip_prefix_ignore_ascii_case(&path, r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = strip_prefix_ignore_ascii_case(&path, r"\\.\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = strip_prefix_ignore_ascii_case(&path, r"\\?\") {
        return rest.to_string();
    }
    path
}

#[cfg(any(windows, test))]
fn strip_prefix_ignore_ascii_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let prefix_bytes = prefix.as_bytes();
    let text_bytes = text.as_bytes();
    if text_bytes.len() >= prefix_bytes.len()
        && text_bytes[..prefix_bytes.len()].eq_ignore_ascii_case(prefix_bytes)
    {
        Some(&text[prefix_bytes.len()..])
    } else {
        None
    }
}

#[cfg(any(windows, test))]
fn normalize_volume_mount(mount: &str) -> Option<String> {
    let bare = strip_verbatim(mount.trim_end_matches('\0'));
    if bare.is_empty() {
        return None;
    }
    if bare.ends_with('\\') {
        Some(bare)
    } else {
        Some(format!("{bare}\\"))
    }
}

#[cfg(any(windows, test))]
fn fallback_volume_root(path: &str) -> Option<String> {
    if let Some(root) = unc_volume_root(path) {
        return Some(root);
    }
    let bytes = path.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        return Some(format!("{}:\\", bytes[0] as char));
    }
    None
}

#[cfg(any(windows, test))]
fn unc_volume_root(path: &str) -> Option<String> {
    let rest = path.strip_prefix(r"\\")?;
    // `\\.\UNC\` and `\\?\UNC\` were rewritten to a normal UNC. A remaining
    // `\\.\` or `\\?\` is another device path (`\\.\C:\`, `\\?\GLOBALROOT\...`)
    // and is not a share.
    if rest.starts_with(['?', '.']) {
        return None;
    }
    let mut parts = rest.split('\\');
    let server = parts.next().filter(|part| !part.is_empty())?;
    let share = parts.next().filter(|part| !part.is_empty())?;
    // A colon is not a UNC server name. `\\.\UNC\C:\foo` and `\\?\UNC\C:\foo`
    // strip to `\\C:\foo`. `GetVolumePathNameW` can return the boot-volume
    // drive letter when a name has no valid volume qualifier, and that letter
    // is Fixed. The safe side is Other: this is not a share, the volume API
    // is not called, and the pid is not used to reclaim. A colon in the
    // share name (`\\srv\C:\foo`) is still this share and is still queried.
    if server.contains(':') {
        return None;
    }
    Some(format!(r"\\{server}\{share}\"))
}

/// Root passed to `GetDriveTypeW`, or `None` when `GetVolumePathNameW` did
/// not answer. `None` is Other: the pid is not used. A drive-letter guess is
/// not substituted, because that guess is Fixed on a local disk.
#[cfg(any(windows, test))]
fn volume_root_or_other(path: &str, api: Option<&str>) -> Option<String> {
    let mount = api.map(str::trim).filter(|text| !text.is_empty())?;
    windows_volume_root_text(path, Some(mount))
}

/// A drive letter or UNC share, after `\\?\` is stripped and `/` is read as
/// `\`. `\\?\UNC` and `\\.\UNC` match in any case, and `//server/share` is
/// that share. A server name that contains `:` is not a share: `\\.\UNC\C:\`
/// and `\\?\UNC\C:\` stay Other, because the volume API can answer with the
/// boot drive and that drive is Fixed. Anything else is `None` and `api` is
/// not called, so `GetVolumePathNameW` never sees it and the volume stays
/// Other. That includes a relative path and a DOS device path that is not a
/// UNC share, such as `\\.\C:\` or `\\?\GLOBALROOT\...`: those are not a
/// drive letter and not a UNC share, so the pid is not used to reclaim. A
/// drive or UNC keeps the mount folder `api` returns. A missing answer is
/// not the drive letter.
#[cfg(any(windows, test))]
fn volume_root_if_drive_or_unc(path: &str, api: impl FnOnce() -> Option<String>) -> Option<String> {
    let query = strip_verbatim(path);
    fallback_volume_root(&query)?;
    let mount = api()?;
    volume_root_or_other(path, Some(&mount))
}

#[cfg(windows)]
fn windows_volume_root(path: &Path) -> Option<Vec<u16>> {
    let text = path.to_string_lossy();
    let root = volume_root_if_drive_or_unc(&text, || volume_path_name(&strip_verbatim(&text)))?;
    let mut wide: Vec<u16> = root.encode_utf16().collect();
    wide.push(0);
    Some(wide)
}

/// First `GetVolumePathNameW` buffer, in UTF-16 units.
#[cfg(any(windows, test))]
const VOLUME_PATH_CAP: usize = 1024;
/// The one larger buffer. Used only after `ERROR_INSUFFICIENT_BUFFER`.
#[cfg(any(windows, test))]
const VOLUME_PATH_RETRY_CAP: usize = 32 * 1024;

/// One volume-path read. `read(cap)` is `GetVolumePathNameW` into `cap`
/// units. The first call uses [`VOLUME_PATH_CAP`]. Only an insufficient
/// buffer tries [`VOLUME_PATH_RETRY_CAP`] once. Any other failure, and a
/// failed retry, is `None`.
#[cfg(any(windows, test))]
fn volume_path_with(mut read: impl FnMut(usize) -> (Option<String>, bool)) -> Option<String> {
    let (text, too_small) = read(VOLUME_PATH_CAP);
    if text.is_some() {
        return text;
    }
    if too_small {
        return read(VOLUME_PATH_RETRY_CAP).0;
    }
    None
}

/// `GetVolumePathNameW`, via [`volume_path_with`].
#[cfg(windows)]
fn volume_path_name(path: &str) -> Option<String> {
    let mut wide: Vec<u16> = path.encode_utf16().collect();
    wide.push(0);
    volume_path_with(|cap| read_volume_path(&wide, cap))
}

#[cfg(windows)]
fn read_volume_path(file: &[u16], cap: usize) -> (Option<String>, bool) {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_INSUFFICIENT_BUFFER};
    let mut buf = vec![0u16; cap];
    // SAFETY: `file` is NUL-terminated and lives across the call. `buf` is
    // writable for `cap` UTF-16 units. The call only writes that buffer.
    let ok = unsafe { GetVolumePathNameW(file.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    if ok == 0 {
        // SAFETY: called immediately after the failed `GetVolumePathNameW`,
        // before another Win32 call replaces the thread's last error.
        let too_small = unsafe { GetLastError() } == ERROR_INSUFFICIENT_BUFFER;
        return (None, too_small);
    }
    let end = buf.iter().position(|unit| *unit == 0).unwrap_or(buf.len());
    let text = String::from_utf16(&buf[..end])
        .ok()
        .filter(|text| !text.is_empty());
    (text, false)
}

#[cfg(windows)]
fn recorded_start(lock: &Path) -> Option<u64> {
    lock_id_line(lock, "aifm-start:")?.parse().ok()
}

#[cfg(windows)]
fn seen_start(pid: u32) -> SeenStart {
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    match pid_liveness(pid) {
        PidLiveness::Dead => return SeenStart::Gone,
        PidLiveness::Unknown => return SeenStart::Unknown,
        PidLiveness::Alive => {}
    }
    // SAFETY: the access mask only queries the process. A non-null handle is
    // closed below. A null handle means the start time cannot be read.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return SeenStart::Unreadable;
    }
    let start = process_start_time(handle);
    close_query_handle(handle);
    match start {
        Some(start) => SeenStart::At(start),
        None => SeenStart::Unreadable,
    }
}

#[cfg(windows)]
fn current_process_start() -> Option<u64> {
    // SAFETY: GetCurrentProcess is a pseudo-handle. It is not closed.
    process_start_time(unsafe { GetCurrentProcess() })
}

#[cfg(windows)]
fn process_start_time(process: *mut std::ffi::c_void) -> Option<u64> {
    let mut created = FileTime { low: 0, high: 0 };
    let mut exit = FileTime { low: 0, high: 0 };
    let mut kernel = FileTime { low: 0, high: 0 };
    let mut user = FileTime { low: 0, high: 0 };
    // SAFETY: `process` is a process handle. The four outs are initialized.
    let ok = unsafe { GetProcessTimes(process, &mut created, &mut exit, &mut kernel, &mut user) };
    if ok == 0 {
        return None;
    }
    Some((created.high as u64) << 32 | created.low as u64)
}

#[cfg(test)]
pub(crate) fn link_copy_pid_is_dead(pid: u32) -> bool {
    pid_liveness(pid) == PidLiveness::Dead
}

fn reclaim_one_link_copy(
    dir: &Path,
    temp: &Path,
    name: &str,
    intended: &str,
    report: &mut LinkCopyReclaim,
) {
    let target = dir.join(intended);
    let Some(parent) = target.parent() else {
        return;
    };
    if parent != dir {
        return;
    }
    let lock = dir.join(format!("{name}.lock"));
    if rename_noreplace(temp, &target).is_ok() {
        // Same check as an orphan lock: a different file at this name, including
        // the only link to someone else's bytes, is not deleted.
        let _ = remove_our_orphan_lock(&lock);
        forget_lock_watch(&lock);
        report.restored.push(intended.to_string());
        return;
    }
    match move_link_copy_aside(dir, intended, temp) {
        Ok(aside) => {
            let _ = remove_our_orphan_lock(&lock);
            forget_lock_watch(&lock);
            let aside_name = aside
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| intended.to_string());
            report.aside.push((intended.to_string(), aside_name));
        }
        Err(_) => report.failed.push(name.to_string()),
    }
}

/// The candidate is already there, including when it is a directory.
fn aside_name_taken(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::IsADirectory
    )
}

fn move_link_copy_aside(dir: &Path, intended: &str, temp: &Path) -> std::io::Result<PathBuf> {
    let first = dir.join(format!("{intended}.aifm-linkkept"));
    match rename_noreplace(temp, &first) {
        Ok(()) => return Ok(first),
        Err(err) if !aside_name_taken(&err) => return Err(err),
        Err(_) => {}
    }
    for n in 2..10_000u32 {
        let path = dir.join(format!("{intended}.aifm-linkkept-{n}"));
        match rename_noreplace(temp, &path) {
            Ok(()) => return Ok(path),
            Err(err) if !aside_name_taken(&err) => return Err(err),
            Err(_) => {}
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "no free name beside the link copy",
    ))
}

/// Renames `from` onto `to` only when `to` does not already exist.
fn rename_noreplace(from: &Path, to: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    if NOREPLACE_FAILS.with(std::cell::Cell::get) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "link copy rename blocked",
        ));
    }
    #[cfg(all(test, unix))]
    if let Some(hook) = BEFORE_NOREPLACE.with(|slot| slot.take()) {
        hook(from, to);
    }
    crate::action_plan::rename_new(from, to)
}

#[cfg(test)]
thread_local! {
    static NOREPLACE_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Every no-replace rename fails until [`clear_noreplace_failure`].
#[cfg(test)]
pub(crate) fn fail_link_renames() {
    NOREPLACE_FAILS.with(|slot| slot.set(true));
}

#[cfg(test)]
pub(crate) fn clear_noreplace_failure() {
    NOREPLACE_FAILS.with(|slot| slot.set(false));
}

#[cfg(all(test, unix))]
#[allow(clippy::type_complexity)]
type BeforeNoreplace = std::cell::Cell<Option<fn(&Path, &Path)>>;

#[cfg(all(test, unix))]
thread_local! {
    static BEFORE_NOREPLACE: BeforeNoreplace = const { std::cell::Cell::new(None) };
}

/// The next no-replace rename runs `hook` first. The hook can create `to`.
#[cfg(all(test, unix))]
pub(crate) fn before_next_noreplace(hook: fn(&Path, &Path)) {
    BEFORE_NOREPLACE.with(|slot| slot.set(Some(hook)));
}

#[cfg(all(test, unix))]
pub(crate) fn clear_noreplace_hook() {
    BEFORE_NOREPLACE.with(|slot| slot.set(None));
}

pub fn move_path(src: &Path, dst: &Path) -> Result<(), CopyReport> {
    if !dst.is_absolute() {
        return Err(CopyReport::plain("destination is not an absolute path"));
    }
    if fs::symlink_metadata(src).is_err() {
        return Err(CopyReport::plain(format!(
            "Source does not exist: {}",
            src.display()
        )));
    }
    if destination_is_inside_source(src, dst) {
        return Err(CopyReport::plain(COPIED_INTO_ITSELF));
    }
    match crate::nofollow::rename_replacing(src, dst) {
        Ok(()) => Ok(()),
        Err(crate::nofollow::OpenError::Link(path)) => Err(CopyReport::plain(format!(
            "refused a link: {}",
            path.display()
        ))),
        Err(crate::nofollow::OpenError::Special(path))
        | Err(crate::nofollow::OpenError::Reparse(path)) => Err(CopyReport::plain(format!(
            "refused a special file: {}",
            path.display()
        ))),
        // Cross-volume rename fails. Copy, then delete the source. Any other
        // rename error is returned as-is so a same-volume failure cannot
        // overwrite the destination.
        Err(crate::nofollow::OpenError::Io(err)) if rename_crosses_devices(&err) => {
            copy_path_recursive(src, dst)?;
            delete_path(src).map(|_| ()).map_err(CopyReport::from)
        }
        Err(err) => Err(CopyReport::plain(err.to_string())),
    }
}

/// A directory named by `path` itself. A symlink or junction is not this,
/// even when it points at a directory.
pub(crate) fn plain_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir() && !is_link(&meta))
}

/// A regular file named by `path` itself. A symlink or junction is not this.
pub(crate) fn plain_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_file() && !is_link(&meta))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MergeKind {
    File,
    Dir,
    Link,
}

fn merge_kind(path: &Path) -> Result<MergeKind, CopyReport> {
    let meta = fs::symlink_metadata(path).map_err(|err| CopyReport::plain(err.to_string()))?;
    if is_link(&meta) {
        Ok(MergeKind::Link)
    } else if meta.is_dir() {
        Ok(MergeKind::Dir)
    } else if meta.is_file() {
        Ok(MergeKind::File)
    } else {
        Err(CopyReport::plain(format!(
            "refused a special file: {}",
            path.display()
        )))
    }
}

/// Overwrite refuses a plain file against a plain folder. A link on either
/// side is left to the existing copy or move. Missing paths are not this check.
pub(crate) fn refuse_overwrite_kind_mismatch(src: &Path, dst: &Path) -> Result<(), CopyReport> {
    let Ok(src_kind) = merge_kind(src) else {
        return Ok(());
    };
    let Ok(dst_kind) = merge_kind(dst) else {
        return Ok(());
    };
    match (src_kind, dst_kind) {
        (MergeKind::Dir, MergeKind::File) => Err(CopyReport::plain(format!(
            "cannot merge a folder onto a file: {}",
            dst.display()
        ))),
        (MergeKind::File, MergeKind::Dir) => Err(CopyReport::plain(format!(
            "cannot merge a file onto a folder: {}",
            dst.display()
        ))),
        _ => Ok(()),
    }
}

/// Folder overwrite chosen in the conflict dialog. Same-name files take the
/// source bytes. A name only the destination had stays. Nested folders merge.
/// A destination file that will be replaced is moved into that file's own
/// folder `.conflicts` first. A move deletes the source folder only after
/// every child has left it.
///
/// `move_path` is not used for the two folders themselves: a same-volume
/// rename onto a non-empty folder stays a failure there.
pub(crate) fn merge_folder_overwrite(
    src: &Path,
    dst: &Path,
    is_move: bool,
    book: &mut crate::conflict_auto::Book,
) -> Result<(), CopyReport> {
    if !dst.is_absolute() {
        return Err(CopyReport::plain("destination is not an absolute path"));
    }
    if destination_is_inside_source(src, dst) {
        return Err(CopyReport::plain(COPIED_INTO_ITSELF));
    }
    if !plain_directory(src) || !plain_directory(dst) {
        return Err(CopyReport::plain(format!(
            "folder merge needs two folders: {} -> {}",
            src.display(),
            dst.display()
        )));
    }
    merge_plain_directories(src, dst, is_move, book)
}

fn merge_plain_directories(
    src: &Path,
    dst: &Path,
    is_move: bool,
    book: &mut crate::conflict_auto::Book,
) -> Result<(), CopyReport> {
    let _depth = CopyDepth::enter().map_err(CopyReport::plain)?;
    if let Some(id) = directory_identity(src) {
        if copy_dir_seen(&id) {
            return Err(CopyReport::plain(COPIED_INTO_ITSELF));
        }
    }
    let _frame = directory_identity(src).and_then(|id| {
        let path = dunce::canonicalize(src).ok()?;
        Some(CopyDirFrame::push(id, path))
    });
    // The destination may have been replaced by a link after the caller
    // looked. Recheck before reading children, and do not follow that link.
    if !plain_directory(dst) {
        return Err(CopyReport::plain(format!(
            "refused a link: {}",
            dst.display()
        )));
    }
    let entries = fs::read_dir(src).map_err(|err| CopyReport::plain(err.to_string()))?;
    let mut first_err = None;
    let mut children = Vec::new();
    for entry in entries {
        match entry {
            Ok(entry) => children.push(entry.file_name()),
            Err(err) => {
                if first_err.is_none() {
                    first_err = Some(CopyReport::plain(err.to_string()));
                }
            }
        }
    }
    // `.conflicts` last, the same order as resolve-for-me. Parking a replaced
    // file creates that folder; doing it before this pass moves a source
    // `.conflicts` keeps the parked file out of the moved tree.
    children.sort_by(|left, right| {
        crate::conflict_auto::is_conflicts_dir_name(left)
            .cmp(&crate::conflict_auto::is_conflicts_dir_name(right))
            .then_with(|| left.cmp(right))
    });
    for name in children {
        let child_src = src.join(&name);
        let child_dst = dst.join(&name);
        if let Err(err) = merge_one_child(&child_src, &child_dst, is_move, book) {
            if first_err.is_none() {
                first_err = Some(err);
            }
        }
    }
    if is_move {
        // A child that failed is still in `src`. Removing the folder only
        // when it is empty keeps that child.
        if directory_is_empty(src) && first_err.is_none() {
            remove_emptied_source_dir(src)?;
        }
    }
    match first_err {
        Some(err) => Err(err),
        None => Ok(()),
    }
}

fn merge_one_child(
    src: &Path,
    dst: &Path,
    is_move: bool,
    book: &mut crate::conflict_auto::Book,
) -> Result<(), CopyReport> {
    let src_kind = merge_kind(src)?;
    // `destination_is_inside_source` follows a symlink. `up → ..` would then
    // look like the parent folder, and the move would be refused. A link is
    // transferred as the link itself.
    if src_kind != MergeKind::Link && destination_is_inside_source(src, dst) {
        return Err(CopyReport::plain(COPIED_INTO_ITSELF));
    }
    let dst_kind = if path_present(dst) {
        Some(merge_kind(dst)?)
    } else {
        None
    };
    // A real `.conflicts` directory is one item. Its files are not merged,
    // so a parked file already in the destination is not parked again.
    if src_kind == MergeKind::Dir
        && src
            .file_name()
            .is_some_and(crate::conflict_auto::is_conflicts_dir_name)
    {
        return transfer_conflicts_opaque(src, dst, is_move, book);
    }
    if src_kind == MergeKind::Dir && dst_kind == Some(MergeKind::Dir) {
        return merge_plain_directories(src, dst, is_move, book);
    }
    if src_kind == MergeKind::Dir && matches!(dst_kind, Some(MergeKind::File)) {
        return Err(CopyReport::plain(format!(
            "cannot merge a folder onto a file: {}",
            dst.display()
        )));
    }
    if src_kind == MergeKind::File && dst_kind == Some(MergeKind::Dir) {
        return Err(CopyReport::plain(format!(
            "cannot merge a file onto a folder: {}",
            dst.display()
        )));
    }
    if src_kind == MergeKind::File && dst_kind == Some(MergeKind::File) {
        return replace_plain_file(src, dst, is_move, book);
    }
    if src_kind == MergeKind::Link && is_move {
        move_link_node(src, dst)?;
        crate::conflict_auto::note_placed(book, dst, is_move.then(|| src.to_path_buf()));
        return Ok(());
    }
    // A destination link is replaced by the copy or the rename. Neither
    // follows it. A missing name or a link uses the same transfer as a
    // single-item overwrite. Links stay on that path: parking them is out
    // of scope for this change.
    if is_move {
        move_path(src, dst)?;
    } else {
        copy_path_recursive(src, dst)?;
    }
    if dst_kind.is_none() {
        crate::conflict_auto::note_placed(book, dst, is_move.then(|| src.to_path_buf()));
    }
    Ok(())
}

/// Park the destination file, then place the source on the free name.
/// A park failure leaves the destination where it was. A place failure
/// puts the parked file back when that name is still free.
fn replace_plain_file(
    src: &Path,
    dst: &Path,
    is_move: bool,
    book: &mut crate::conflict_auto::Book,
) -> Result<(), CopyReport> {
    let parked = crate::conflict_auto::park_replaced(dst, book)?;
    if crate::conflict_auto::fail_place_now(dst) {
        return Err(crate::conflict_auto::abandon_parked(
            book,
            &parked,
            dst,
            CopyReport::plain("could not put the winning file in place"),
        ));
    }
    match crate::conflict_resolve::transfer_no_replace(src, dst, is_move) {
        Ok(()) => {
            crate::conflict_auto::note_parked_replace(
                book,
                dst,
                is_move.then(|| src.to_path_buf()),
            );
            Ok(())
        }
        Err(err) => Err(crate::conflict_auto::abandon_parked(
            book,
            &parked,
            dst,
            CopyReport::from(err.to_string()),
        )),
    }
}

/// `.conflicts` is one item. If the destination has no such name, the tree
/// is copied or moved as one. If the name is taken, the incoming tree is
/// kept beside it under the same `name_1` suffix as Keep both.
fn transfer_conflicts_opaque(
    src: &Path,
    dst: &Path,
    is_move: bool,
    book: &mut crate::conflict_auto::Book,
) -> Result<(), CopyReport> {
    let target = if path_present(dst) {
        crate::conflict_auto::unique_name(dst)?
    } else {
        dst.to_path_buf()
    };
    if is_move {
        move_path(src, &target)?;
    } else {
        copy_path_recursive(src, &target)?;
    }
    crate::conflict_auto::note_placed(book, &target, is_move.then(|| src.to_path_buf()));
    Ok(())
}

/// Renames the link entry. The target is not opened. A cross-volume rename
/// copies the link text and then removes only that link.
fn move_link_node(src: &Path, dst: &Path) -> Result<(), CopyReport> {
    if !dst.is_absolute() {
        return Err(CopyReport::plain("destination is not an absolute path"));
    }
    match crate::nofollow::rename_replacing(src, dst) {
        Ok(()) => Ok(()),
        Err(crate::nofollow::OpenError::Link(path)) => Err(CopyReport::plain(format!(
            "refused a link: {}",
            path.display()
        ))),
        Err(crate::nofollow::OpenError::Special(path))
        | Err(crate::nofollow::OpenError::Reparse(path)) => Err(CopyReport::plain(format!(
            "refused a special file: {}",
            path.display()
        ))),
        Err(crate::nofollow::OpenError::Io(err)) if rename_crosses_devices(&err) => {
            copy_symlink_node(src, dst)?;
            match fs::remove_file(src) {
                Ok(()) => Ok(()),
                Err(err) => Err(CopyReport::plain(err.to_string())),
            }
        }
        Err(err) => Err(CopyReport::plain(err.to_string())),
    }
}

/// Removes `src` only when it has no entries left. A child that did not move
/// stays, and the folder stays with it.
fn remove_emptied_source_dir(src: &Path) -> Result<(), CopyReport> {
    if !directory_is_empty(src) {
        return Err(CopyReport::plain(format!(
            "source folder is not empty: {}",
            src.display()
        )));
    }
    fs::remove_dir(src).map_err(|err| CopyReport::plain(err.to_string()))
}

/// True when a rename failed because the two paths are on different volumes.
///
/// Toolchain 1.88 maps Unix `EXDEV` and Windows `ERROR_NOT_SAME_DEVICE` (17)
/// to [`std::io::ErrorKind::CrossesDevices`]. The raw codes stay as a fallback
/// when the kind is not filled in.
pub(crate) fn rename_crosses_devices(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::CrossesDevices {
        return true;
    }
    #[cfg(unix)]
    {
        if err.raw_os_error() == Some(libc::EXDEV) {
            return true;
        }
    }
    #[cfg(windows)]
    {
        const ERROR_NOT_SAME_DEVICE: i32 = 17;
        if err.raw_os_error() == Some(ERROR_NOT_SAME_DEVICE) {
            return true;
        }
    }
    false
}

/// Why the rename dialog cannot use a new name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenameError {
    /// Empty or only spaces.
    EmptyName,
    /// `.` or `..`, which name the folder itself or its parent.
    DotName,
    /// Has `/` or `\`, which would move the item elsewhere.
    HasSeparator,
    /// Something else already has the name; nothing is ever overwritten.
    Exists,
    /// The file system refused (the message of the error).
    Failed(String),
}

/// The new name typed into the rename dialog, trimmed, if it names an item in the
/// same folder.
pub fn check_new_name(name: &str) -> Result<&str, RenameError> {
    let name = name.trim();
    if name.is_empty() {
        Err(RenameError::EmptyName)
    } else if name == "." || name == ".." {
        Err(RenameError::DotName)
    } else if name.contains(['/', '\\']) {
        Err(RenameError::HasSeparator)
    } else {
        Ok(name)
    }
}

/// Renames `target` to `new_name` in the same folder. Refuses a name that is empty,
/// `.`/`..` or has a path separator, and never replaces an existing item. Returns the
/// new path, or `None` when the name did not change.
pub fn rename_entry(target: &Path, new_name: &str) -> Result<Option<PathBuf>, RenameError> {
    let name = check_new_name(new_name)?;
    let failed = |e: std::io::Error| RenameError::Failed(e.to_string());
    let parent = target
        .parent()
        .ok_or_else(|| RenameError::Failed(format!("no parent folder: {}", target.display())))?;
    if target.file_name().is_some_and(|n| n == name) {
        return Ok(None);
    }
    let dst = parent.join(name);
    if same_entry(target, &dst) {
        // Only the case of the letters changes, on a file system that ignores it.
        fs::rename(target, &dst).map_err(failed)?;
    } else {
        crate::action_plan::rename_new(target, &dst).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                RenameError::Exists
            } else {
                failed(e)
            }
        })?;
    }
    Ok(Some(dst))
}

/// Why `new_name` cannot be used for `target` right now, checked while the name is
/// typed so the dialog can warn before anything is tried: an empty, `.`/`..` or
/// separator name, or a name another item in the folder already has. `None` when the
/// name is unchanged or free. Changing only the case of the letters is not a clash.
pub fn rename_problem(target: &Path, new_name: &str) -> Option<RenameError> {
    let name = match check_new_name(new_name) {
        Ok(name) => name,
        Err(e) => return Some(e),
    };
    let current = target.file_name()?;
    if current == name {
        return None;
    }
    let dst = target.parent()?.join(name);
    // Unix compares the entries themselves (a.txt and A.txt can be two files there);
    // Windows names ignore case, so a case-only change names the item itself.
    let case_only = cfg!(not(unix)) && differs_only_in_case(&current.to_string_lossy(), name);
    let taken = fs::symlink_metadata(&dst).is_ok() && !same_entry(target, &dst) && !case_only;
    taken.then_some(RenameError::Exists)
}

/// Whether two names differ only in the case of their letters.
fn differs_only_in_case(a: &str, b: &str) -> bool {
    a != b && a.to_lowercase() == b.to_lowercase()
}

/// Whether `a` and `b` are the same directory entry (e.g. `a.txt` and `A.txt` on a
/// file system that ignores case). Symlinks are not followed. Two names of one file
/// (a hard link) that differ in more than case are two entries: renaming one onto
/// the other would do nothing and report success.
#[cfg(unix)]
fn same_entry(a: &Path, b: &Path) -> bool {
    note_same_entry_call();
    use std::os::unix::fs::MetadataExt;
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned());
    let case_only = match (name(a), name(b)) {
        (Some(x), Some(y)) => differs_only_in_case(&x, &y),
        _ => false,
    };
    // On a file system that keeps case, `A.txt` beside `a.txt` is listed itself.
    let listed = |p: &Path| {
        let (Some(dir), Some(n)) = (p.parent(), p.file_name()) else {
            return false;
        };
        fs::read_dir(dir).is_ok_and(|mut r| r.any(|e| e.is_ok_and(|e| e.file_name() == n)))
    };
    if !case_only || listed(b) {
        return false;
    }
    match (fs::symlink_metadata(a), fs::symlink_metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => false,
    }
}

/// Windows renames `a.txt` to `A.txt` without replacing, so no check is needed.
#[cfg(not(unix))]
fn same_entry(_: &Path, _: &Path) -> bool {
    note_same_entry_call();
    false
}

/// Whether `stored` and `listed` are one directory entry.
///
/// A trailing separator and a `.` component are only spelling: `a.txt`,
/// `a.txt/`, and `./a.txt` compare equal here, and the caller deletes
/// `listed` (the row's path). A symlink is not followed, so the link matches
/// the row named for the link and not the file it points at. On Windows the
/// path is compared without case, the same criterion [`rename_problem`] uses
/// next to [`same_entry`]. On Unix [`same_entry`] matches a case-only
/// spelling of one inode. A folder that holds both spellings is chosen by
/// [`pick_listed_path`], which keeps the exact spelling.
pub(crate) fn same_listed_entry(stored: &Path, listed: &Path) -> bool {
    let stored = lexical_path(stored);
    let listed = lexical_path(listed);
    if stored == listed {
        return true;
    }
    #[cfg(not(unix))]
    {
        paths_match_ignore_case(&stored, &listed)
    }
    #[cfg(unix)]
    {
        // `stored` is the other spelling. `listed` is the row.
        same_entry(&listed, &stored)
    }
}

/// The listed path `stored` names.
///
/// Exact spelling wins, once a trailing separator and `.` are dropped. A
/// case-only spelling is used only when no listed path spells it exactly, so
/// `a.txt` and `A.txt` in one folder stay two files. This does not ask the
/// volume whether it keeps case: the caller has the names in the list.
pub(crate) fn pick_listed_path<'a>(stored: &Path, listed: &[&'a Path]) -> Option<&'a Path> {
    let stored = lexical_path(stored);
    let mut case_only = None;
    for path in listed {
        let spelled = lexical_path(path);
        if spelled == stored {
            return Some(*path);
        }
        if case_only.is_none() && paths_match_ignore_case(&spelled, &stored) {
            case_only = Some(*path);
        }
    }
    case_only
}

fn paths_match_ignore_case(a: &Path, b: &Path) -> bool {
    note_paths_match_ignore_case_call();
    let left: Vec<_> = a.components().collect();
    let right: Vec<_> = b.components().collect();
    left.len() == right.len()
        && left.iter().zip(&right).all(|(left, right)| {
            left.as_os_str().to_string_lossy().to_lowercase()
                == right.as_os_str().to_string_lossy().to_lowercase()
        })
}

/// Drops a trailing separator and a `.` component. Does not follow links or
/// resolve `..`.
fn lexical_path(path: &Path) -> PathBuf {
    path.components()
        .filter(|component| !matches!(component, std::path::Component::CurDir))
        .collect()
}

/// Component strings folded the same way as [`paths_match_ignore_case`].
fn folded_path_key(path: &Path) -> Vec<String> {
    path.components()
        .map(|component| component.as_os_str().to_string_lossy().to_lowercase())
        .collect()
}

/// Listed rows, indexed once so each stored path is an O(1) lookup.
///
/// Exact spelling wins. A case-only spelling is the first listed path with
/// that folded key, and only when no listed path spells the stored path
/// exactly. The caller still applies [`same_listed_entry`] on Unix.
pub(crate) struct ListedPathIndex {
    paths: Vec<PathBuf>,
    exact: HashMap<PathBuf, usize>,
    folded: HashMap<Vec<String>, usize>,
}

impl ListedPathIndex {
    pub(crate) fn from_paths<'a>(listed: impl IntoIterator<Item = &'a Path>) -> Self {
        let mut paths = Vec::new();
        let mut exact = HashMap::new();
        let mut folded = HashMap::new();
        for path in listed {
            let index = paths.len();
            let spelled = lexical_path(path);
            exact.entry(spelled.clone()).or_insert(index);
            folded.entry(folded_path_key(&spelled)).or_insert(index);
            paths.push(path.to_path_buf());
        }
        Self {
            paths,
            exact,
            folded,
        }
    }

    /// Same choice as [`pick_listed_path`].
    pub(crate) fn pick(&self, stored: &Path) -> Option<&Path> {
        if self.paths.len() <= 1 {
            let listed: Vec<&Path> = self.paths.iter().map(PathBuf::as_path).collect();
            return pick_listed_path(stored, &listed);
        }
        let stored = lexical_path(stored);
        if let Some(&index) = self.exact.get(&stored) {
            return Some(self.paths[index].as_path());
        }
        self.folded
            .get(&folded_path_key(&stored))
            .map(|&index| self.paths[index].as_path())
    }
}

/// Reach paths for the delete card. Unlike [`ListedPathIndex::pick`], a
/// case-only candidate that [`same_listed_entry`] rejects is skipped so a
/// later spelling can still match, which is what the old linear scan did.
pub(crate) struct ReachPathIndex {
    paths: Vec<PathBuf>,
    exact: HashMap<PathBuf, usize>,
    folded: HashMap<Vec<String>, Vec<usize>>,
}

impl ReachPathIndex {
    pub(crate) fn from_paths(paths: &[PathBuf]) -> Self {
        let mut exact = HashMap::new();
        let mut folded: HashMap<Vec<String>, Vec<usize>> = HashMap::new();
        for (index, path) in paths.iter().enumerate() {
            let spelled = lexical_path(path);
            exact.entry(spelled.clone()).or_insert(index);
            folded
                .entry(folded_path_key(&spelled))
                .or_default()
                .push(index);
        }
        Self {
            paths: paths.to_vec(),
            exact,
            folded,
        }
    }

    /// The first reach path that [`same_listed_entry`] accepts for `stored`.
    pub(crate) fn resolve(&self, stored: &Path) -> Option<&Path> {
        let spelled = lexical_path(stored);
        if let Some(&index) = self.exact.get(&spelled) {
            return Some(self.paths[index].as_path());
        }
        let candidates = self.folded.get(&folded_path_key(&spelled))?;
        for &index in candidates {
            let path = self.paths[index].as_path();
            if same_listed_entry(stored, path) {
                return Some(path);
            }
        }
        None
    }
}

#[cfg(test)]
thread_local! {
    static PATHS_MATCH_IGNORE_CASE_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static SAME_ENTRY_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    static PATH_PRESENT_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn note_paths_match_ignore_case_call() {
    PATHS_MATCH_IGNORE_CASE_CALLS.with(|calls| calls.set(calls.get() + 1));
}

#[cfg(not(test))]
fn note_paths_match_ignore_case_call() {}

#[cfg(test)]
fn note_same_entry_call() {
    SAME_ENTRY_CALLS.with(|calls| calls.set(calls.get() + 1));
}

#[cfg(not(test))]
fn note_same_entry_call() {}

#[cfg(test)]
fn note_path_present_call() {
    PATH_PRESENT_CALLS.with(|calls| calls.set(calls.get() + 1));
}

#[cfg(not(test))]
fn note_path_present_call() {}

#[cfg(test)]
pub(crate) fn reset_path_compare_counts() {
    PATHS_MATCH_IGNORE_CASE_CALLS.with(|calls| calls.set(0));
    SAME_ENTRY_CALLS.with(|calls| calls.set(0));
    PATH_PRESENT_CALLS.with(|calls| calls.set(0));
}

#[cfg(test)]
pub(crate) fn paths_match_ignore_case_calls() -> u64 {
    PATHS_MATCH_IGNORE_CASE_CALLS.with(|calls| calls.get())
}

#[cfg(test)]
pub(crate) fn same_entry_calls() -> u64 {
    SAME_ENTRY_CALLS.with(|calls| calls.get())
}

#[cfg(test)]
pub(crate) fn path_present_calls() -> u64 {
    PATH_PRESENT_CALLS.with(|calls| calls.get())
}

/// Who a path named when a conflict was recorded.
///
/// Unix keeps the device and inode. Windows keeps the 128-bit file id when
/// the volume gives one. A 64-bit index is not kept: on ReFS that value drops
/// the high half, so it is not an id. Otherwise the size and modified time
/// stand in, and an overwrite that has only those is refused. A symlink is
/// the link itself: the target is not what gets recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryStamp {
    key: Option<EntryKey>,
    size: u64,
    modified: Option<SystemTime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum EntryKey {
    #[cfg(unix)]
    DevIno(u64, u64),
    #[cfg(windows)]
    FileId { volume: u64, file_id: [u8; 16] },
}

impl EntryStamp {
    pub(crate) fn capture(path: &Path) -> Option<Self> {
        let meta = fs::symlink_metadata(path).ok()?;
        Some(Self {
            key: entry_key(path, &meta),
            size: meta.len(),
            modified: meta.modified().ok(),
        })
    }

    /// Identity of a file this process already has open. The id comes from
    /// that handle, not from looking the path up again.
    #[cfg(unix)]
    pub(crate) fn from_open_file(file: &fs::File) -> Option<Self> {
        use std::os::unix::fs::MetadataExt;
        #[cfg(test)]
        if OPEN_HANDLE_ID_HIDDEN.with(|slot| slot.get()) {
            let _ = file;
            return None;
        }
        let meta = file.metadata().ok()?;
        Some(Self {
            key: Some(EntryKey::DevIno(meta.dev(), meta.ino())),
            size: meta.len(),
            modified: meta.modified().ok(),
        })
    }

    /// Identity of a file this process already has open. The id comes from
    /// that handle, not from looking the path up again.
    #[cfg(windows)]
    pub(crate) fn from_open_file(file: &fs::File) -> Option<Self> {
        #[cfg(test)]
        if OPEN_HANDLE_ID_HIDDEN.with(|slot| slot.get()) {
            let _ = file;
            return None;
        }
        let key = file_id_key(file)?;
        let meta = file.metadata().ok();
        Some(Self {
            key: Some(key),
            size: meta.as_ref().map(|meta| meta.len()).unwrap_or(0),
            modified: meta.as_ref().and_then(|meta| meta.modified().ok()),
        })
    }

    /// No handle identity on this platform. Callers then leave the name alone.
    #[cfg(not(any(unix, windows)))]
    pub(crate) fn from_open_file(_file: &fs::File) -> Option<Self> {
        None
    }

    /// A device and inode, or a Windows file id. Size and modified time are
    /// not this. An overwrite needs it.
    pub(crate) fn has_identity(&self) -> bool {
        self.key.is_some()
    }

    /// Drops the file id so a test can take the size and modified-time path.
    #[cfg(test)]
    pub(crate) fn without_identity(mut self) -> Self {
        self.key = None;
        self
    }

    /// `path` is still this file. Missing is not. Another file at the same
    /// name is not. An edit of this file is still this file when its id is
    /// known. An id on only one side is another file. Without an id on either
    /// side, a different size or modified time is another file.
    pub(crate) fn same_file(&self, path: &Path) -> bool {
        let Some(now) = Self::capture(path) else {
            return false;
        };
        self.same_key(&now)
    }

    /// The open handle is still this file, with the same size and modified time.
    /// The path is not looked up again.
    pub(crate) fn matches_handle(&self, file: &fs::File) -> bool {
        let Some(now) = Self::from_open_file(file) else {
            return false;
        };
        self.same_key(&now) && self.size == now.size && self.modified == now.modified
    }

    /// [`Self::same_file`] and the size and modified time recorded here.
    pub(crate) fn unchanged(&self, path: &Path) -> bool {
        let Some(now) = Self::capture(path) else {
            return false;
        };
        self.same_key(&now) && self.size == now.size && self.modified == now.modified
    }

    /// Unix identity of the file `fstatat` just described.
    #[cfg(unix)]
    fn same_dev_ino(&self, dev: u64, ino: u64) -> bool {
        match self.key {
            Some(EntryKey::DevIno(saved_dev, saved_ino)) => saved_dev == dev && saved_ino == ino,
            _ => false,
        }
    }

    fn same_key(&self, now: &Self) -> bool {
        ids_name_the_same_file(
            self.key.as_ref(),
            now.key.as_ref(),
            self.size,
            now.size,
            self.modified,
            now.modified,
        )
    }

    /// Same file id. Size and modified time are not part of this, so an edit
    /// of the confirmed file is still that file.
    #[cfg(windows)]
    pub(crate) fn same_identity(&self, other: &Self) -> bool {
        self.same_key(other)
    }

    /// The open handle is this file. The path is not looked up again.
    #[cfg(windows)]
    pub(crate) fn same_open_file(&self, file: &fs::File) -> bool {
        match Self::from_open_file(file) {
            Some(now) => self.same_key(&now),
            None => false,
        }
    }

    /// Unix device and inode from an `fstatat` that did not follow a link.
    #[cfg(unix)]
    pub(crate) fn matches_dev_ino(&self, dev: u64, ino: u64) -> bool {
        self.same_dev_ino(dev, ino)
    }
}

/// Whether two recorded ids are one file.
///
/// Both ids are compared directly. An id on only one side is a different
/// file: size and modified time are not consulted, including when the id
/// was stored and the recheck cannot read one. Size and modified time are
/// used only when neither side has an id. Keep-both still trusts that pair.
fn ids_name_the_same_file(
    saved: Option<&EntryKey>,
    current: Option<&EntryKey>,
    saved_size: u64,
    current_size: u64,
    saved_modified: Option<SystemTime>,
    current_modified: Option<SystemTime>,
) -> bool {
    match (saved, current) {
        (Some(saved), Some(current)) => saved == current,
        (None, None) => saved_size == current_size && saved_modified == current_modified,
        _ => false,
    }
}

#[cfg(unix)]
fn entry_key(_path: &Path, meta: &fs::Metadata) -> Option<EntryKey> {
    use std::os::unix::fs::MetadataExt;
    #[cfg(test)]
    if HIDE_ENTRY_KEYS.with(|slot| slot.get()) {
        return None;
    }
    Some(EntryKey::DevIno(meta.dev(), meta.ino()))
}

/// `MetadataExt::volume_serial_number` and `file_index` are unstable on
/// 1.88 (`windows_by_handle`). The id is `FileIdInfo` from
/// `GetFileInformationByHandleEx`: 128 bits, so a ReFS id is not cut down to
/// the 64-bit index `GetFileInformationByHandle` would return. That shorter
/// index is not an id. The open asks for no access and shares read, write,
/// and delete, the same way a locked or write-only file can still be queried.
/// It does not follow a reparse point, so a symlink is the link. A failure or
/// an all-zero id leaves no id, and the size plus modified time stand in.
#[cfg(windows)]
fn entry_key(path: &Path, _meta: &fs::Metadata) -> Option<EntryKey> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    #[cfg(test)]
    if HIDE_ENTRY_KEYS.with(|slot| slot.get()) {
        return None;
    }
    let file = fs::OpenOptions::new()
        .access_mode(0)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    file_id_key(&file)
}

/// 128-bit file id of an already open handle. A failure or an all-zero id
/// is `None`. The handle is not closed.
#[cfg(windows)]
fn file_id_key(file: &fs::File) -> Option<EntryKey> {
    use std::os::windows::io::AsRawHandle;
    /// `FILE_INFO_BY_HANDLE_CLASS::FileIdInfo`.
    const FILE_ID_INFO_CLASS: i32 = 18;
    let mut info = FileIdInfo {
        volume: 0,
        file_id: [0; 16],
    };
    // `info` is a fully initialized C struct. The call writes the 128-bit id.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FILE_ID_INFO_CLASS,
            &mut info as *mut FileIdInfo as *mut std::ffi::c_void,
            24,
        )
    };
    if ok == 0 || info.file_id == [0; 16] {
        return None;
    }
    Some(EntryKey::FileId {
        volume: info.volume,
        file_id: info.file_id,
    })
}

#[cfg(windows)]
#[repr(C)]
struct FileIdInfo {
    volume: u64,
    file_id: [u8; 16],
}

#[cfg(windows)]
const _: () = assert!(std::mem::size_of::<FileIdInfo>() == 24);

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn GetFileInformationByHandleEx(
        file: *mut std::ffi::c_void,
        class: i32,
        info: *mut std::ffi::c_void,
        size: u32,
    ) -> i32;
    fn GetDriveTypeW(root: *const u16) -> u32;
    fn GetVolumePathNameW(file: *const u16, out: *mut u16, cch: u32) -> i32;
    fn GetCurrentProcess() -> *mut std::ffi::c_void;
    fn GetProcessTimes(
        process: *mut std::ffi::c_void,
        created: *mut FileTime,
        exit: *mut FileTime,
        kernel: *mut FileTime,
        user: *mut FileTime,
    ) -> i32;
}

/// `FILETIME`. The two words are the 100-nanosecond process start.
#[cfg(windows)]
#[repr(C)]
struct FileTime {
    low: u32,
    high: u32,
}

/// `DRIVE_FIXED` from `GetDriveTypeW`. Every other kind is not local.
#[cfg(windows)]
const DRIVE_FIXED: u32 = 3;

#[cfg(not(any(unix, windows)))]
fn entry_key(_path: &Path, _meta: &fs::Metadata) -> Option<EntryKey> {
    None
}

/// The path is present as itself. A symlink counts even when its target is gone.
/// [`Path::exists`] follows the link and would say the link is missing.
pub(crate) fn path_present(path: &Path) -> bool {
    note_path_present_call();
    fs::symlink_metadata(path).is_ok()
}

fn is_link(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink() || {
        #[cfg(windows)]
        {
            use std::os::windows::fs::FileTypeExt;
            let kind = meta.file_type();
            kind.is_symlink_dir() || kind.is_symlink_file()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
}

/// Removes the link, not the file it points at. A Windows directory link is
/// removed with `remove_dir`, which does not delete the directory.
fn remove_symlink(path: &Path, meta: &fs::Metadata) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        if meta.file_type().is_symlink_dir() {
            return fs::remove_dir(path)
                .map_err(|e| format!("Failed to remove link {}: {e}", path.display()));
        }
    }
    #[cfg(not(windows))]
    let _ = meta;
    fs::remove_file(path).map_err(|e| format!("Failed to remove link {}: {e}", path.display()))
}

/// `Ok(true)` is a file this call removed. `Ok(false)` means it was already gone.
/// A symlink is removed as the link. The directory is unlinked from the open
/// handle, so a name that was swapped for another directory is not the one removed.
pub fn delete_path(target: &Path) -> Result<bool, String> {
    match crate::fs_safe::delete_verified(target, None)? {
        crate::fs_safe::Removed::Gone => Ok(true),
        crate::fs_safe::Removed::Missing => Ok(false),
        crate::fs_safe::Removed::NotTheSame => Ok(false),
    }
}

/// Deletes `target` only when the open handle is still `expect`.
///
/// No id, or a different file at the same path, is [`crate::fs_safe::Removed::NotTheSame`]
/// and the path is left in place.
pub fn delete_path_if_same(
    target: &Path,
    expect: Option<&EntryStamp>,
) -> Result<crate::fs_safe::Removed, String> {
    let Some(expect) = expect.filter(|stamp| stamp.has_identity()) else {
        return if path_present(target) {
            Ok(crate::fs_safe::Removed::NotTheSame)
        } else {
            Ok(crate::fs_safe::Removed::Missing)
        };
    };
    crate::fs_safe::delete_verified(target, Some(expect))
}

pub fn create_directory(dir_path: &Path) -> Result<(), String> {
    if !dir_path.is_absolute() {
        return Err("destination is not an absolute path".into());
    }
    if dir_path
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err("name escapes the folder".into());
    }
    let Some(parent) = dir_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty() && parent.is_absolute())
    else {
        return Err("destination is not an absolute path".into());
    };
    crate::nofollow::open_read(parent).map_err(|err| err.to_string())?;
    fs::create_dir(dir_path)
        .map_err(|e| format!("Failed to create folder {}: {}", dir_path.display(), e))
}

pub fn create_empty_or_text_file(
    file_path: &Path,
    content: &str,
) -> Result<crate::fs_safe::Placed, String> {
    crate::fs_safe::create_at(file_path, content.as_bytes())
}

// Checksums & File Comparison
#[derive(Debug, Clone)]
pub struct FileChecksumInfo {
    pub path: PathBuf,
    pub size: u64,
    pub sha256: String,
    pub md5: String,
}

pub fn compute_checksums(path: &Path) -> Result<FileChecksumInfo, String> {
    let mut file = crate::fs_safe::open_regular(path, false)?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    let mut sha256_hasher = Sha256::new();
    let mut md5_hasher = Md5::new();
    let mut buffer = [0u8; 65536];

    loop {
        let n = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        sha256_hasher.update(&buffer[..n]);
        md5_hasher.update(&buffer[..n]);
    }

    Ok(FileChecksumInfo {
        path: path.to_path_buf(),
        size: metadata.len(),
        sha256: hex::encode(sha256_hasher.finalize()),
        md5: hex::encode(md5_hasher.finalize()),
    })
}

#[derive(Debug, Clone)]
pub struct FileCompareResult {
    pub left_path: PathBuf,
    pub right_path: PathBuf,
    pub identical: bool,
    pub left_size: u64,
    pub right_size: u64,
    pub left_sha256: String,
    pub right_sha256: String,
    pub diff_lines: Vec<String>,
}

pub fn compare_two_files(left: &Path, right: &Path) -> Result<FileCompareResult, String> {
    let c_left = compute_checksums(left)?;
    let c_right = compute_checksums(right)?;
    let identical = c_left.size == c_right.size && c_left.sha256 == c_right.sha256;

    let mut diff_lines = Vec::new();
    if !identical && c_left.size < 2_000_000 && c_right.size < 2_000_000 {
        if let (Ok(t_left), Ok(t_right)) = (fs::read_to_string(left), fs::read_to_string(right)) {
            let l_lines: Vec<&str> = t_left.lines().collect();
            let r_lines: Vec<&str> = t_right.lines().collect();
            let max_len = l_lines.len().max(r_lines.len()).min(200);
            for i in 0..max_len {
                let l = l_lines.get(i).copied();
                let r = r_lines.get(i).copied();
                if l != r {
                    if let Some(lv) = l {
                        diff_lines.push(format!("- [L:{}] {}", i + 1, lv));
                    }
                    if let Some(rv) = r {
                        diff_lines.push(format!("+ [R:{}] {}", i + 1, rv));
                    }
                }
            }
        }
    }

    Ok(FileCompareResult {
        left_path: left.to_path_buf(),
        right_path: right.to_path_buf(),
        identical,
        left_size: c_left.size,
        right_size: c_right.size,
        left_sha256: c_left.sha256,
        right_sha256: c_right.sha256,
        diff_lines,
    })
}

// ZIP Archive Pack / Unpack / Inspect
#[derive(Debug, Clone)]
pub struct ZipEntryInfo {
    pub name: String,
    pub is_dir: bool,
    pub uncompressed_size: u64,
    pub compressed_size: u64,
    /// Name stored in the archive, used to pull this one member out.
    pub store_name: String,
}

pub fn inspect_zip_archive(zip_path: &Path) -> Result<Vec<ZipEntryInfo>, String> {
    let file = fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let mut list = Vec::new();
    for i in 0..archive.len().min(500) {
        if let Ok(entry) = archive.by_index(i) {
            list.push(ZipEntryInfo {
                name: entry.name().to_string(),
                is_dir: entry.is_dir(),
                uncompressed_size: entry.size(),
                compressed_size: entry.compressed_size(),
                store_name: entry.name().to_string(),
            });
        }
    }
    Ok(list)
}

/// `stem.zip` in `dir`, or `stem (2).zip`, `stem (3).zip`, … when that name exists.
/// The returned path is not on disk yet, so [`pack_to_zip`] can create it without
/// replacing a file.
pub fn unused_zip_path(dir: &Path, stem: &str) -> PathBuf {
    let first = dir.join(format!("{stem}.zip"));
    if !first.exists() {
        return first;
    }
    for n in 2..10_000 {
        let path = dir.join(format!("{stem} ({n}).zip"));
        if !path.exists() {
            return path;
        }
    }
    dir.join(format!("{stem} (10000).zip"))
}

#[cfg(test)]
thread_local! {
    static ZIP_OCCUPY_BEFORE_CREATE: std::cell::RefCell<Option<Vec<u8>>> =
        const { std::cell::RefCell::new(None) };
    static ZIP_FAIL_FINISH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static ZIP_FAIL_BODY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static ZIP_SINK_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Fail the central-directory write inside `finish`, after the compressor
    /// switch. Drop's second finalize can then complete the archive.
    static ZIP_FAIL_ONE_FINISH_WRITE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static ZIP_FAIL_CENTRAL_DIRECTORY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Runs after `finish` returns and before the partial archive is removed.
    static ZIP_BEFORE_DISCARD: std::cell::Cell<Option<fn(&Path)>> =
        const { std::cell::Cell::new(None) };
}

/// The next [`pack_to_zip`] writes `bytes` at its destination, then `create_new` fails.
#[cfg(test)]
pub(crate) fn occupy_zip_before_create(bytes: &[u8]) {
    ZIP_OCCUPY_BEFORE_CREATE.with(|slot| *slot.borrow_mut() = Some(bytes.to_vec()));
}

/// The next [`pack_to_zip`] fails inside `ZipWriter::finish` and removes only
/// the partial archive it just created.
#[cfg(test)]
pub(crate) fn fail_next_zip_finish() {
    ZIP_FAIL_FINISH.with(|slot| slot.set(true));
}

/// The next [`pack_to_zip`] fails while writing an entry, before `finish`.
#[cfg(test)]
pub(crate) fn fail_next_zip_write() {
    ZIP_FAIL_BODY.with(|slot| slot.set(true));
}

/// The next [`pack_to_zip`] fails the central-directory write inside
/// `finish`. That is after zip 2.6.1 has switched off the compressor, so
/// Drop's second finalize can complete a readable archive.
#[cfg(test)]
pub(crate) fn fail_next_zip_finish_once() {
    ZIP_FAIL_ONE_FINISH_WRITE.with(|slot| slot.set(true));
}

#[cfg(test)]
pub(crate) fn clear_zip_test_hooks() {
    ZIP_OCCUPY_BEFORE_CREATE.with(|slot| *slot.borrow_mut() = None);
    ZIP_FAIL_FINISH.with(|slot| slot.set(false));
    ZIP_FAIL_BODY.with(|slot| slot.set(false));
    ZIP_SINK_FAILS.with(|slot| slot.set(false));
    ZIP_FAIL_ONE_FINISH_WRITE.with(|slot| slot.set(false));
    ZIP_FAIL_CENTRAL_DIRECTORY.with(|slot| slot.set(false));
    ZIP_BEFORE_DISCARD.with(|slot| slot.set(None));
}

/// The open archive. Writes fail only while a test asks `finish` to fail,
/// after the entry bytes are already in the file.
struct ZipSink {
    file: fs::File,
}

impl Write for ZipSink {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        #[cfg(test)]
        if ZIP_FAIL_BODY.with(|slot| slot.replace(false)) {
            return Err(std::io::Error::other("zip write failed"));
        }
        // Central-directory signature, written by
        // `write_central_directory_header` after `finish_file`. The
        // compressor trailer is an earlier write, inside `switch_to`, and
        // must not be the one that fails: that function has already stored
        // `Closed`, so Drop would not finalize.
        #[cfg(test)]
        if ZIP_FAIL_CENTRAL_DIRECTORY.with(|slot| slot.get())
            && buf.starts_with(&[0x50, 0x4b, 0x01, 0x02])
        {
            ZIP_FAIL_CENTRAL_DIRECTORY.with(|slot| slot.set(false));
            return Err(std::io::Error::other("zip finish failed"));
        }
        #[cfg(test)]
        if ZIP_SINK_FAILS.with(|slot| slot.get()) {
            return Err(std::io::Error::other("zip finish failed"));
        }
        self.file.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        #[cfg(test)]
        if ZIP_SINK_FAILS.with(|slot| slot.get()) {
            return Err(std::io::Error::other("zip finish failed"));
        }
        self.file.flush()
    }
}

impl Seek for ZipSink {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.file.seek(pos)
    }
}

/// Identity of the file `create_new` opened, taken from that handle.
#[cfg(unix)]
fn open_zip_id(file: &fs::File) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata().ok()?;
    Some((meta.dev(), meta.ino()))
}

#[cfg(windows)]
fn open_zip_id(file: &fs::File) -> Option<EntryStamp> {
    let meta = file.metadata().ok()?;
    Some(EntryStamp {
        key: file_id_key(file),
        size: meta.len(),
        modified: meta.modified().ok(),
    })
}

#[cfg(not(any(unix, windows)))]
fn open_zip_id(_file: &fs::File) -> Option<()> {
    None
}

/// `held` is a clone of the `create_new` handle. It stays open until the
/// unlink returns, so that inode cannot be reused by a file that takes the
/// name. A different name is left in place. A failed unlink of our file is
/// returned, not dropped.
#[cfg(unix)]
fn discard_held_zip(path: &Path, held: fs::File) -> Result<(), String> {
    let outcome = match open_zip_id(&held) {
        Some((dev, ino)) => unlink_if_dev_ino(path, dev, ino),
        None => Ok(false),
    };
    drop(held);
    match outcome {
        Ok(_) => Ok(()),
        Err(err) => Err(err.to_string()),
    }
}

/// Open `path` without marking it for deletion, re-read its file id, and
/// set delete disposition on that handle only when the id is `created`.
/// `FILE_FLAG_DELETE_ON_CLOSE` is not used: it would decide to delete before
/// the id is known. `held` stays open until this returns.
#[cfg(windows)]
fn discard_held_zip(path: &Path, held: fs::File) -> Result<(), String> {
    let created = open_zip_id(&held);
    let outcome = match created {
        Some(stamp) if stamp.has_identity() => delete_open_file_if_same_id(path, &stamp),
        _ => Ok(()),
    };
    drop(held);
    outcome
}

#[cfg(windows)]
fn delete_open_file_if_same_id(path: &Path, created: &EntryStamp) -> Result<(), String> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfo, SetFileInformationByHandle, DELETE, FILE_DISPOSITION_INFO,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    // Share the file the original handle still has open. Do not pass
    // FILE_FLAG_DELETE_ON_CLOSE.
    // The hook puts another file on this name before the id is read. The
    // comparison below is what leaves that file. Without it, this handle
    // would be marked for deletion.
    #[cfg(test)]
    if let Some(hook) = UNLINK_NAME_SWAP.with(|slot| slot.take()) {
        hook(path);
    }
    let opened = fs::OpenOptions::new()
        .access_mode(DELETE)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path);
    let opened = match opened {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(format!("{}: {err}", path.display())),
    };
    let Some(now) = file_id_key(&opened) else {
        return Ok(());
    };
    if created.key.as_ref() != Some(&now) {
        return Ok(());
    }
    let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
    // SAFETY: `opened` is a live handle this function opened with DELETE
    // access and without FILE_FLAG_DELETE_ON_CLOSE. `info` is a
    // FILE_DISPOSITION_INFO and the size is that struct's size. The class
    // marks this handle's file for deletion when its last handle closes; it
    // does not look up `path` again. The handle was opened with
    // FILE_FLAG_OPEN_REPARSE_POINT, so a symlink is the link itself.
    let ok = unsafe {
        SetFileInformationByHandle(
            opened.as_raw_handle(),
            FileDispositionInfo,
            &info as *const FILE_DISPOSITION_INFO as *const core::ffi::c_void,
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        return Err(format!("{}: {err}", path.display()));
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn discard_held_zip(path: &Path, held: fs::File) -> Result<(), String> {
    let _ = (path, held);
    Ok(())
}

/// Deletes the partial archive unless [`PartialZip::disarm`] ran.
/// The check is the same one [`discard_held_zip`] uses.
struct PartialZip {
    path: PathBuf,
    held: Option<fs::File>,
}

impl PartialZip {
    fn disarm(&mut self) {
        self.held.take();
    }

    fn discard(&mut self) -> Result<(), String> {
        match self.held.take() {
            Some(held) => discard_held_zip(&self.path, held),
            None => Ok(()),
        }
    }
}

impl Drop for PartialZip {
    fn drop(&mut self) {
        // Panic cannot return the unlink error. The `Err` path discards
        // explicitly and puts that failure in the error text.
        if self.held.is_some() {
            let _ = self.discard();
        }
    }
}

fn zip_failure(err: &dyn std::error::Error) -> String {
    match err.source() {
        Some(source) => format!("{err}: {source}"),
        None => err.to_string(),
    }
}

fn explain_remove(err: String, remove: Result<(), String>) -> String {
    match remove {
        Ok(()) => err,
        Err(remove_err) => format!("{err}; {remove_err}"),
    }
}

/// Files stored in the archive, and names skipped because they were links.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackReport {
    pub files: usize,
    pub skipped_links: usize,
}

fn stream_into_zip<W: Write + Seek>(
    zip: &mut zip::ZipWriter<W>,
    path: &Path,
) -> Result<(), String> {
    let mut file = crate::fs_safe::open_regular(path, false)?;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|err| err.to_string())?;
        if n == 0 {
            break;
        }
        zip.write_all(&buf[..n]).map_err(|err| zip_failure(&err))?;
    }
    Ok(())
}

pub fn pack_to_zip(sources: &[PathBuf], dest_zip: &Path) -> Result<PackReport, String> {
    // An early return must not leave the finish hook armed for the next call.
    #[cfg(test)]
    struct ResetZipFail;
    #[cfg(test)]
    impl Drop for ResetZipFail {
        fn drop(&mut self) {
            ZIP_FAIL_FINISH.with(|slot| slot.set(false));
            ZIP_FAIL_BODY.with(|slot| slot.set(false));
            ZIP_SINK_FAILS.with(|slot| slot.set(false));
            ZIP_FAIL_ONE_FINISH_WRITE.with(|slot| slot.set(false));
            ZIP_FAIL_CENTRAL_DIRECTORY.with(|slot| slot.set(false));
            ZIP_BEFORE_DISCARD.with(|slot| slot.set(None));
        }
    }
    #[cfg(test)]
    let _reset_zip_fail = ResetZipFail;
    if !dest_zip.is_absolute() {
        return Err("destination is not an absolute path".into());
    }
    // The name was chosen before this call. A file that appears in that gap
    // stays: `create_new` fails and does not truncate it.
    #[cfg(test)]
    if let Some(bytes) = ZIP_OCCUPY_BEFORE_CREATE.with(|slot| slot.borrow_mut().take()) {
        let _ = fs::write(dest_zip, bytes);
    }
    let file = crate::nofollow::create_new(dest_zip)
        .map_err(|err| format!("{}: {err}", dest_zip.display()))?;
    // The clone keeps the inode alive until the identity-checked delete
    // finishes. The guard owns it from here, including when a later `?`
    // leaves the function.
    let held = match file.try_clone() {
        Ok(held) => held,
        Err(err) => {
            let remove = discard_held_zip(dest_zip, file);
            return Err(explain_remove(
                format!("{}: {err}", dest_zip.display()),
                remove,
            ));
        }
    };
    let mut guard = PartialZip {
        path: dest_zip.to_path_buf(),
        held: Some(held),
    };
    let mut zip = zip::ZipWriter::new(ZipSink { file });
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let packed = (|| -> Result<PackReport, String> {
        let mut count = 0usize;
        let mut skipped_links = 0usize;
        for src in sources {
            let meta =
                fs::symlink_metadata(src).map_err(|err| format!("{}: {err}", src.display()))?;
            if is_link(&meta) {
                skipped_links += 1;
                continue;
            }
            if meta.is_dir() {
                let base = src.parent().unwrap_or(src);
                for entry in WalkDir::new(src).follow_links(false) {
                    let entry = entry.map_err(|err| err.to_string())?;
                    let path = entry.path();
                    let rel = path.strip_prefix(base).unwrap_or(path);
                    let rel_str = rel.to_string_lossy().replace('\\', "/");
                    let meta = fs::symlink_metadata(path)
                        .map_err(|err| format!("{}: {err}", path.display()))?;
                    if is_link(&meta) {
                        skipped_links += 1;
                        continue;
                    }
                    if meta.is_dir() {
                        zip.add_directory(rel_str, options)
                            .map_err(|err| zip_failure(&err))?;
                    } else if meta.is_file() {
                        zip.start_file(rel_str, options)
                            .map_err(|err| zip_failure(&err))?;
                        stream_into_zip(&mut zip, path)?;
                        count += 1;
                    } else {
                        return Err(format!("refused a special file: {}", path.display()));
                    }
                }
            } else if meta.is_file() {
                let name = src
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("file")
                    .to_string();
                zip.start_file(name, options)
                    .map_err(|err| zip_failure(&err))?;
                stream_into_zip(&mut zip, src)?;
                count += 1;
            } else {
                return Err(format!("refused a special file: {}", src.display()));
            }
        }

        #[cfg(test)]
        let fail_finish = ZIP_FAIL_FINISH.with(|slot| slot.replace(false));
        #[cfg(test)]
        if fail_finish {
            ZIP_SINK_FAILS.with(|slot| slot.set(true));
        }
        // zip 2.6.1 `GenericZipWriter::switch_to` stores `Closed` before
        // `DeflateEncoder::finish` writes its trailer. Failing that trailer
        // means Drop does not call `finalize`. The central-directory
        // signature is later: `finish_file` has switched back to a plain
        // writer and patched the local header, and `writing_to_file` is
        // cleared before `write_central_directory_header`. Failing that
        // write leaves the writer open at the end of the entry, so Drop's
        // `finalize` writes the central directory and the EOCD.
        #[cfg(test)]
        if ZIP_FAIL_ONE_FINISH_WRITE.with(|slot| slot.replace(false)) {
            ZIP_FAIL_CENTRAL_DIRECTORY.with(|slot| slot.set(true));
        }
        let finished = zip.finish();
        #[cfg(test)]
        ZIP_SINK_FAILS.with(|slot| slot.set(false));
        match finished {
            Ok(_) => Ok(PackReport {
                files: count,
                skipped_links,
            }),
            // zip 2.6.1 finishes again from Drop when the writer is still
            // open. A failure after the compressor switch lets that second
            // finalize write a complete archive. This still returns the
            // first error, and the guard below deletes that file when it is
            // still the one `create_new` opened.
            Err(err) => Err(zip_failure(&err)),
        }
    })();
    match packed {
        Ok(count) => {
            guard.disarm();
            Ok(count)
        }
        Err(err) => {
            #[cfg(test)]
            if let Some(hook) = ZIP_BEFORE_DISCARD.with(|slot| slot.take()) {
                hook(dest_zip);
            }
            Err(explain_remove(err, guard.discard()))
        }
    }
}

pub fn unpack_zip(
    zip_path: &Path,
    dest_dir: &Path,
) -> Result<crate::fs_safe::UnpackOutcome, String> {
    crate::fs_safe::unpack_zip(zip_path, dest_dir)
}

pub fn unpack_zip_choice(
    zip_path: &Path,
    dest_dir: &Path,
    choice: crate::fs_safe::PlaceChoice,
) -> Result<crate::fs_safe::UnpackOutcome, String> {
    crate::fs_safe::unpack_choosing(zip_path, dest_dir, choice)
}

// Directory Synchronization / Compare Panes
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncStatus {
    OnlyInLeft,
    OnlyInRight,
    NewerInLeft,
    NewerInRight,
    Identical,
    DifferentSize,
}

#[derive(Debug, Clone)]
pub struct DirSyncEntry {
    pub file_name: String,
    pub left_path: Option<PathBuf>,
    pub right_path: Option<PathBuf>,
    pub left_size: u64,
    pub right_size: u64,
    pub status: SyncStatus,
    pub selected_for_sync: bool,
}

pub fn compare_directories(left_dir: &Path, right_dir: &Path) -> Result<Vec<DirSyncEntry>, String> {
    let left_entries = read_directory_entries(left_dir, SortSpec::default(), "", false)?;
    let right_entries = read_directory_entries(right_dir, SortSpec::default(), "", false)?;

    let mut results = Vec::new();
    let mut right_map = std::collections::HashMap::new();
    for r in &right_entries {
        if r.category != FileCategory::ParentDir && !r.is_dir {
            right_map.insert(r.name.clone(), r.clone());
        }
    }

    for l in &left_entries {
        if l.category == FileCategory::ParentDir || l.is_dir {
            continue;
        }
        if let Some(r) = right_map.remove(&l.name) {
            let status = match (l.modified, r.modified) {
                (Some(lm), Some(rm)) if lm > rm && l.size != r.size => SyncStatus::NewerInLeft,
                (Some(lm), Some(rm)) if rm > lm && l.size != r.size => SyncStatus::NewerInRight,
                _ if l.size == r.size => SyncStatus::Identical,
                _ => SyncStatus::DifferentSize,
            };
            let selected_for_sync = status != SyncStatus::Identical;
            results.push(DirSyncEntry {
                file_name: l.name.clone(),
                left_path: Some(l.path.clone()),
                right_path: Some(r.path.clone()),
                left_size: l.size,
                right_size: r.size,
                status,
                selected_for_sync,
            });
        } else {
            results.push(DirSyncEntry {
                file_name: l.name.clone(),
                left_path: Some(l.path.clone()),
                right_path: None,
                left_size: l.size,
                right_size: 0,
                status: SyncStatus::OnlyInLeft,
                selected_for_sync: true,
            });
        }
    }

    for (_, r) in right_map {
        results.push(DirSyncEntry {
            file_name: r.name.clone(),
            left_path: None,
            right_path: Some(r.path.clone()),
            left_size: 0,
            right_size: r.size,
            status: SyncStatus::OnlyInRight,
            selected_for_sync: true,
        });
    }

    results.sort_by_key(|item| item.file_name.to_lowercase());
    Ok(results)
}

// Recursive File Search (Name / Regex / Content)
#[derive(Debug, Clone)]
pub struct SearchResultItem {
    pub path: PathBuf,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub matched_line: Option<String>,
}

pub fn search_files_recursive(
    root: &Path,
    name_query: &str,
    content_query: &str,
    use_regex: bool,
    max_results: usize,
) -> Vec<SearchResultItem> {
    let mut results = Vec::new();
    let name_q = name_query.trim();
    let content_q = content_query.trim();
    let compiled_re = if use_regex && !name_q.is_empty() {
        Regex::new(name_q).ok()
    } else {
        None
    };

    for entry in WalkDir::new(root)
        .max_depth(8)
        .follow_links(false)
        .into_iter()
        .flatten()
    {
        if results.len() >= max_results {
            break;
        }
        let path = entry.path();
        if path == root {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();

        let name_matches = if name_q.is_empty() {
            true
        } else if let Some(re) = &compiled_re {
            re.is_match(&name)
        } else {
            name.to_lowercase().contains(&name_q.to_lowercase())
        };

        if !name_matches {
            continue;
        }

        let metadata = match entry.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };

        if content_q.is_empty() {
            results.push(SearchResultItem {
                path: path.to_path_buf(),
                name,
                is_dir: metadata.is_dir(),
                size: metadata.len(),
                matched_line: None,
            });
        } else if metadata.is_file() && metadata.len() <= 5_000_000 {
            if let Ok(text) = fs::read_to_string(path) {
                let q_lower = content_q.to_lowercase();
                if let Some((idx, line)) = text
                    .lines()
                    .enumerate()
                    .find(|(_, l)| l.to_lowercase().contains(&q_lower))
                {
                    results.push(SearchResultItem {
                        path: path.to_path_buf(),
                        name,
                        is_dir: false,
                        size: metadata.len(),
                        matched_line: Some(format!("L{}: {}", idx + 1, line.trim())),
                    });
                }
            }
        }
    }

    results
}

// File Split & Combine (Commander Split/Combine)
/// Bytes written, and the path that received them. An existing name is not overwritten.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CombineReport {
    pub bytes: u64,
    pub path: PathBuf,
    pub renamed: bool,
}

pub fn split_file_into_parts(source: &Path, chunk_size: u64) -> Result<Vec<PathBuf>, String> {
    if chunk_size < 1024 {
        return Err("Chunk size must be at least 1024 bytes".to_string());
    }
    let mut file = crate::fs_safe::open_regular(source, true)?;
    let base = split_series_base(source)?;
    let file_len = file
        .metadata()
        .map_err(|err| format!("could not read {}: {err}", source.display()))?
        .len();
    refuse_occupied_split_parts(&base, file_len, chunk_size)?;
    write_split_parts(&mut file, &base, chunk_size)
}

/// Writes `.001`… parts. The caller decides whether occupied names were
/// refused first. A name that appears after that check still fails
/// `create_new`, and only parts this call created are removed.
fn write_split_parts(
    file: &mut fs::File,
    base: &Path,
    chunk_size: u64,
) -> Result<Vec<PathBuf>, String> {
    let mut part_num = 1usize;
    let mut created_parts = Vec::new();
    let mut buf = vec![0u8; 65536];

    loop {
        let mut remaining_in_part = chunk_size;
        let part_path = PathBuf::from(format!("{}.{:03}", base.display(), part_num));
        let mut part_file: Option<fs::File> = None;

        while remaining_in_part > 0 {
            let to_read = (remaining_in_part as usize).min(buf.len());
            let n = match file.read(&mut buf[..to_read]) {
                Ok(n) => n,
                Err(err) => {
                    drop(part_file);
                    return Err(discard_created_parts(&created_parts, err.to_string()));
                }
            };
            if n == 0 {
                break;
            }
            if part_file.is_none() {
                match crate::nofollow::create_new(&part_path) {
                    Ok(created) => {
                        created_parts.push(part_path.clone());
                        part_file = Some(created);
                    }
                    Err(err) => {
                        return Err(discard_created_parts(&created_parts, err.to_string()));
                    }
                }
            }
            if let Some(pf) = part_file.as_mut() {
                if let Err(err) = pf.write_all(&buf[..n]) {
                    drop(part_file);
                    return Err(discard_created_parts(&created_parts, err.to_string()));
                }
            }
            remaining_in_part -= n as u64;
        }

        if let Some(part_file) = part_file {
            if let Err(err) = part_file.sync_all() {
                return Err(discard_created_parts(&created_parts, err.to_string()));
            }
            part_num += 1;
        } else {
            break;
        }
    }

    Ok(created_parts)
}

/// Fail before writing when any part name this split would create is taken.
fn refuse_occupied_split_parts(base: &Path, file_len: u64, chunk_size: u64) -> Result<(), String> {
    if file_len == 0 {
        return Ok(());
    }
    let part_count = file_len.div_ceil(chunk_size);
    for n in 1..=part_count {
        let part_path = PathBuf::from(format!("{}.{:03}", base.display(), n));
        if fs::symlink_metadata(&part_path).is_ok() {
            return Err(format!("the name exists: {}", part_path.display()));
        }
    }
    Ok(())
}

fn split_series_base(source: &Path) -> Result<PathBuf, String> {
    let direct = PathBuf::from(format!("{}.001", source.display()));
    if fs::symlink_metadata(&direct).is_err() {
        return Ok(source.to_path_buf());
    }
    for n in 1..10_000 {
        let candidate = PathBuf::from(format!("{}_{n}.001", source.display()));
        if fs::symlink_metadata(&candidate).is_err() {
            return Ok(PathBuf::from(format!("{}_{n}", source.display())));
        }
    }
    Err(format!("No free name beside {}", source.display()))
}

/// Removes only the part files this split created. A name that was already
/// on disk is left alone, including a folder, which `delete_verified` would
/// otherwise empty.
fn discard_created_parts(created: &[PathBuf], err: String) -> String {
    let mut note = err;
    for path in created {
        if fs::symlink_metadata(path).is_err() {
            continue;
        }
        if let Err(remove) = crate::fs_safe::delete_verified(path, None) {
            note = format!("{note}; {remove}");
        }
    }
    note
}

/// A combine finished, or the output name already exists and nothing was written.
#[derive(Debug)]
pub enum CombineOutcome {
    Done(CombineReport),
    Clash {
        path: PathBuf,
    },
    Skipped {
        path: PathBuf,
    },
    HardLink {
        path: PathBuf,
        hold: crate::nofollow::HardLinkHold,
    },
}

pub fn combine_file_parts(first_part: &Path, output_path: &Path) -> Result<CombineOutcome, String> {
    combine_file_parts_choice(first_part, output_path, crate::fs_safe::PlaceChoice::Ask)
}

pub fn combine_file_parts_choice(
    first_part: &Path,
    output_path: &Path,
    choice: crate::fs_safe::PlaceChoice,
) -> Result<CombineOutcome, String> {
    let first_str = first_part.to_string_lossy();
    let Some(base_str) = first_str.strip_suffix(".001") else {
        return Err("Select a .001 file to combine parts".to_string());
    };
    let exists = fs::symlink_metadata(output_path).is_ok();
    let output = if exists {
        match choice {
            crate::fs_safe::PlaceChoice::Ask => {
                return Ok(CombineOutcome::Clash {
                    path: output_path.to_path_buf(),
                });
            }
            crate::fs_safe::PlaceChoice::Skip => {
                return Ok(CombineOutcome::Skipped {
                    path: output_path.to_path_buf(),
                });
            }
            crate::fs_safe::PlaceChoice::NewName => crate::fs_safe::unused_copy_name(output_path)?,
            crate::fs_safe::PlaceChoice::Overwrite => {
                match crate::nofollow::classify_replace(output_path) {
                    Ok(crate::nofollow::ReplaceKind::HardLink(hold)) => {
                        return Ok(CombineOutcome::HardLink {
                            path: output_path.to_path_buf(),
                            hold,
                        });
                    }
                    Ok(crate::nofollow::ReplaceKind::ReadOnly) => {
                        return Err(format!("read-only file: {}", output_path.display()));
                    }
                    Ok(crate::nofollow::ReplaceKind::Link) => {
                        return Err(format!("refused a link: {}", output_path.display()));
                    }
                    Ok(crate::nofollow::ReplaceKind::Special) => {
                        return Err(format!("refused a special file: {}", output_path.display()));
                    }
                    Ok(crate::nofollow::ReplaceKind::Ready)
                    | Ok(crate::nofollow::ReplaceKind::Missing)
                    | Err(_) => output_path.to_path_buf(),
                }
            }
        }
    } else {
        output_path.to_path_buf()
    };
    let renamed = exists && choice == crate::fs_safe::PlaceChoice::NewName;
    if exists && choice == crate::fs_safe::PlaceChoice::Overwrite {
        return combine_over(output_path, base_str, None);
    }
    let mut out = match crate::nofollow::create_new(&output) {
        Ok(file) => file,
        Err(err) => return Err(err.to_string()),
    };
    let mut total_written = 0u64;
    let mut part_num = 1usize;
    let copied = (|| -> Result<(), String> {
        loop {
            let part_path = PathBuf::from(format!("{base_str}.{part_num:03}"));
            if fs::symlink_metadata(&part_path).is_err() {
                if part_num == 1 {
                    return Err(format!("missing {}", part_path.display()));
                }
                break;
            }
            let mut pf = crate::fs_safe::open_regular(&part_path, false)?;
            let bytes = std::io::copy(&mut pf, &mut out).map_err(|err| err.to_string())?;
            total_written += bytes;
            part_num += 1;
        }
        out.sync_all().map_err(|err| err.to_string())
    })();
    if let Err(err) = copied {
        drop(out);
        return Err(match crate::fs_safe::delete_verified(&output, None) {
            Ok(_) => err,
            Err(remove) => format!("{err}; {remove}"),
        });
    }
    Ok(CombineOutcome::Done(CombineReport {
        bytes: total_written,
        path: output,
        renamed,
    }))
}

pub fn combine_detach(
    first_part: &Path,
    output_path: &Path,
    hold: &crate::nofollow::HardLinkHold,
) -> Result<CombineOutcome, String> {
    let first_str = first_part.to_string_lossy();
    let Some(base_str) = first_str.strip_suffix(".001") else {
        return Err("Select a .001 file to combine parts".to_string());
    };
    match crate::nofollow::snapshot_matches(output_path, hold) {
        Ok(true) => {}
        _ => return Err(format!("the file changed: {}", output_path.display())),
    }
    combine_over(output_path, base_str, Some(hold))
}

#[cfg(unix)]
fn copy_unix_mode(from: &Path, file: &fs::File) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::io::AsRawFd;
    let meta = match fs::symlink_metadata(from) {
        Ok(meta) if meta.is_file() => meta,
        _ => return Ok(()),
    };
    let mode = meta.permissions().mode() & 0o777;
    let rc = unsafe { libc::fchmod(file.as_raw_fd(), mode as libc::mode_t) };
    if rc != 0 {
        Err(std::io::Error::last_os_error().to_string())
    } else {
        Ok(())
    }
}

fn replace_words(kind: crate::nofollow::ReplaceKind) -> &'static str {
    match kind {
        crate::nofollow::ReplaceKind::Missing => "the file is gone",
        crate::nofollow::ReplaceKind::Ready => "the file is ready",
        crate::nofollow::ReplaceKind::ReadOnly => "the file is read-only",
        crate::nofollow::ReplaceKind::Link => "the file is a link",
        crate::nofollow::ReplaceKind::Special => "the file is not a regular file",
        crate::nofollow::ReplaceKind::HardLink(_) => "the file has another name",
    }
}

fn combine_over(
    output_path: &Path,
    base_str: &str,
    allow: Option<&crate::nofollow::HardLinkHold>,
) -> Result<CombineOutcome, String> {
    let parent = output_path.parent().unwrap_or_else(|| Path::new("."));
    let tmp = parent.join(format!(
        ".aifm-combine-{}-{}.partial",
        std::process::id(),
        output_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("out")
    ));
    let mut out = match crate::nofollow::create_new(&tmp) {
        Ok(file) => file,
        Err(err) => return Err(err.to_string()),
    };
    #[cfg(unix)]
    if let Err(err) = copy_unix_mode(output_path, &out) {
        drop(out);
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    let mut total_written = 0u64;
    let mut part_num = 1usize;
    let copied = (|| -> Result<(), String> {
        loop {
            let part_path = PathBuf::from(format!("{base_str}.{part_num:03}"));
            if fs::symlink_metadata(&part_path).is_err() {
                if part_num == 1 {
                    return Err(format!("missing {}", part_path.display()));
                }
                break;
            }
            let mut pf = crate::fs_safe::open_regular(&part_path, false)?;
            let bytes = std::io::copy(&mut pf, &mut out).map_err(|err| err.to_string())?;
            total_written += bytes;
            part_num += 1;
        }
        out.sync_all().map_err(|err| err.to_string())
    })();
    if let Err(err) = copied {
        drop(out);
        return Err(match fs::remove_file(&tmp) {
            Ok(()) => err,
            Err(remove) => format!("{err}; {remove}"),
        });
    }
    drop(out);
    // The id is checked again immediately before the replacing rename.
    if let Some(hold) = allow {
        match crate::nofollow::snapshot_matches(output_path, hold) {
            Ok(true) => {}
            Ok(false) => {
                let _ = fs::remove_file(&tmp);
                return Err(format!("the file changed: {}", output_path.display()));
            }
            Err(err) => {
                let _ = fs::remove_file(&tmp);
                return Err(err.to_string());
            }
        }
    }
    match crate::nofollow::classify_replace(output_path) {
        Ok(crate::nofollow::ReplaceKind::Ready) | Ok(crate::nofollow::ReplaceKind::Missing)
            if allow.is_none() => {}
        Ok(crate::nofollow::ReplaceKind::HardLink(_)) if allow.is_some() => {}
        Ok(crate::nofollow::ReplaceKind::Ready) | Ok(crate::nofollow::ReplaceKind::Missing) => {
            let _ = fs::remove_file(&tmp);
            return Err(format!("the file changed: {}", output_path.display()));
        }
        other => {
            let _ = fs::remove_file(&tmp);
            return Err(match other {
                Ok(kind) => format!("the file changed: {}", replace_words(kind)),
                Err(err) => err.to_string(),
            });
        }
    }
    if let Err(err) = crate::nofollow::rename_replacing(&tmp, output_path) {
        let remove = fs::remove_file(&tmp);
        return Err(match remove {
            Ok(()) => err.to_string(),
            Err(gone) => format!("{err}; {gone}"),
        });
    }
    Ok(CombineOutcome::Done(CombineReport {
        bytes: total_written,
        path: output_path.to_path_buf(),
        renamed: false,
    }))
}

#[cfg(test)]
mod rename_tests {
    use super::*;

    #[test]
    fn names_that_leave_the_folder_are_refused() {
        for (name, e) in [
            ("", RenameError::EmptyName),
            ("   ", RenameError::EmptyName),
            (".", RenameError::DotName),
            (" .. ", RenameError::DotName),
            ("a/b", RenameError::HasSeparator),
            ("a\\b", RenameError::HasSeparator),
            ("../x", RenameError::HasSeparator),
        ] {
            assert_eq!(check_new_name(name), Err(e), "{name:?}");
        }
        assert_eq!(check_new_name("  new.txt "), Ok("new.txt"));
        assert_eq!(check_new_name("...x"), Ok("...x"));
    }

    /// A folder renamed to an empty name stays as it is, with its files; before,
    /// it was merged into its parent and deleted.
    #[test]
    fn a_bad_name_leaves_the_folder_and_its_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sub");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("inner.txt"), "in").unwrap();
        fs::write(tmp.path().join("inner.txt"), "out").unwrap();
        for name in ["", " ", ".", "..", "x/y"] {
            assert!(rename_entry(&dir, name).is_err(), "{name:?}");
            assert_eq!(fs::read_to_string(dir.join("inner.txt")).unwrap(), "in");
            assert_eq!(
                fs::read_to_string(tmp.path().join("inner.txt")).unwrap(),
                "out"
            );
        }
    }

    #[test]
    fn an_existing_name_is_never_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a.txt");
        let b = tmp.path().join("b.txt");
        fs::write(&a, "a").unwrap();
        fs::write(&b, "b").unwrap();
        assert_eq!(rename_entry(&a, "b.txt"), Err(RenameError::Exists));
        assert_eq!(fs::read_to_string(&a).unwrap(), "a");
        assert_eq!(fs::read_to_string(&b).unwrap(), "b");
        // A folder with the name is not replaced either.
        let d = tmp.path().join("d");
        fs::create_dir(&d).unwrap();
        fs::write(d.join("keep"), "k").unwrap();
        let e = tmp.path().join("e");
        fs::create_dir(&e).unwrap();
        assert_eq!(rename_entry(&e, "d"), Err(RenameError::Exists));
        assert_eq!(fs::read_to_string(d.join("keep")).unwrap(), "k");
        assert!(e.is_dir());
    }

    #[test]
    fn a_good_name_renames_in_the_same_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a.txt");
        fs::write(&a, "a").unwrap();
        assert_eq!(rename_entry(&a, "a.txt"), Ok(None));
        let new = tmp.path().join("new name.txt");
        assert_eq!(rename_entry(&a, " new name.txt "), Ok(Some(new.clone())));
        assert!(!a.exists());
        assert_eq!(fs::read_to_string(&new).unwrap(), "a");
    }

    /// The dialog warns while the name is typed: empty, dot and separator names,
    /// and a name another item has; an unchanged, free or case-only name is fine.
    #[test]
    fn a_taken_or_empty_name_is_warned_about_before_renaming() {
        use RenameError as E;
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a.txt");
        fs::write(&a, "a").unwrap();
        fs::write(tmp.path().join("b.txt"), "b").unwrap();
        fs::create_dir(tmp.path().join("dir")).unwrap();
        for (name, want) in [
            ("", Some(E::EmptyName)),
            ("   ", Some(E::EmptyName)),
            ("..", Some(E::DotName)),
            ("x/y", Some(E::HasSeparator)),
            ("b.txt", Some(E::Exists)),
            (" b.txt ", Some(E::Exists)),
            ("dir", Some(E::Exists)),
            ("a.txt", None),
            ("c.txt", None),
        ] {
            assert_eq!(rename_problem(&a, name), want, "{name:?}");
        }
        // A case-only change is not a clash, unless (on unix) another file has
        // that name.
        if !same_entry(&a, &tmp.path().join("A.txt")) {
            assert_eq!(rename_problem(&a, "A.txt"), None);
            #[cfg(unix)]
            {
                fs::write(tmp.path().join("A.txt"), "A").unwrap();
                assert_eq!(rename_problem(&a, "A.txt"), Some(E::Exists));
            }
        }
        assert!(differs_only_in_case("a.txt", "A.TXT"));
        assert!(!differs_only_in_case("a.txt", "a.txt"));
        assert!(!differs_only_in_case("a.txt", "b.txt"));
        assert_eq!(fs::read_to_string(&a).unwrap(), "a");
        assert_eq!(fs::read_to_string(tmp.path().join("b.txt")).unwrap(), "b");
    }

    /// A second name of the same file (a hard link) is another item: renaming onto
    /// it is refused, not a silent no-op that reports success.
    #[cfg(unix)]
    #[test]
    fn a_hard_link_of_the_same_file_is_a_name_taken() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a.txt");
        fs::write(&a, "a").unwrap();
        fs::hard_link(&a, tmp.path().join("b.txt")).unwrap();
        assert_eq!(rename_problem(&a, "b.txt"), Some(RenameError::Exists));
        assert_eq!(rename_entry(&a, "b.txt"), Err(RenameError::Exists));
        assert!(a.exists() && tmp.path().join("b.txt").exists());
        // The same for a link whose name differs only in case, where case is kept.
        let upper = tmp.path().join("A.txt");
        if fs::hard_link(&a, &upper).is_ok() {
            assert_eq!(rename_problem(&a, "A.txt"), Some(RenameError::Exists));
            assert_eq!(rename_entry(&a, "A.txt"), Err(RenameError::Exists));
            assert!(a.exists() && upper.exists());
        }
    }
}

#[cfg(test)]
mod category_colour_tests {
    use super::*;
    use crate::ui_kit::FileKind;

    #[test]
    fn a_listed_file_has_the_colour_of_its_icon_in_the_file_list() {
        for name in [
            "a.png", "b.pdf", "c.docx", "d.txt", "e.md", "f.rs", "g.zip", "h.exe", "i.mp4",
            "j.mp3", "k.dat", "README",
        ] {
            let category = FileCategory::from_path(Path::new(name), false);
            assert_eq!(category.file_kind(), FileKind::of(name, false), "{name}");
        }
        assert_eq!(
            FileCategory::from_path(Path::new("photos.jpg"), true).file_kind(),
            FileKind::Folder
        );
    }
}

#[cfg(test)]
mod listed_entry_tests {
    use super::*;
    use std::time::SystemTime;

    struct ClockGuard;
    impl Drop for ClockGuard {
        fn drop(&mut self) {
            set_link_copy_secs(None);
        }
    }

    #[cfg(unix)]
    struct ClearNoreplace;
    #[cfg(unix)]
    impl Drop for ClearNoreplace {
        fn drop(&mut self) {
            clear_noreplace_hook();
        }
    }

    #[cfg(unix)]
    struct ClearStagingFill;
    #[cfg(unix)]
    impl Drop for ClearStagingFill {
        fn drop(&mut self) {
            clear_staging_fill_hook();
            clear_file_copy_hook();
        }
    }

    #[cfg(unix)]
    struct ClearFileCopy;
    #[cfg(unix)]
    impl Drop for ClearFileCopy {
        fn drop(&mut self) {
            clear_file_copy_hook();
        }
    }

    #[cfg(target_os = "linux")]
    struct ClearRenameFallback;
    #[cfg(target_os = "linux")]
    impl Drop for ClearRenameFallback {
        fn drop(&mut self) {
            crate::action_plan::force_rename_new_fallback(false);
            crate::action_plan::clear_reservation_rename_hook();
            clear_noreplace_hook();
        }
    }

    #[test]
    fn a_trailing_separator_is_the_same_listed_entry() {
        let file = Path::new("dir/a.txt");
        let slash = Path::new("dir/a.txt/");
        assert_ne!(file.as_os_str(), slash.as_os_str());
        assert!(same_listed_entry(slash, file));
        assert!(same_listed_entry(file, slash));
    }

    #[cfg(unix)]
    #[test]
    fn a_file_symlink_is_not_the_path_it_points_at() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("real.txt");
        fs::write(&target, b"real").unwrap();
        let link = tmp.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let slash = PathBuf::from(format!("{}/", link.display()));
        assert!(same_listed_entry(&link, &link));
        assert!(same_listed_entry(&slash, &link));
        assert!(!same_listed_entry(&target, &link));
        assert!(!same_listed_entry(&link, &target));
    }

    /// Case-only names are two files where the volume keeps case.
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn a_case_only_spelling_is_not_the_same_listed_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.txt");
        fs::write(&path, b"a").unwrap();
        assert!(!same_listed_entry(&tmp.path().join("A.TXT"), &path));
    }

    #[cfg(windows)]
    #[test]
    fn a_case_only_spelling_is_the_same_listed_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.txt");
        fs::write(&path, b"a").unwrap();
        assert!(same_listed_entry(&tmp.path().join("A.TXT"), &path));
    }

    #[test]
    fn a_replaced_file_is_not_the_recorded_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("a.txt");
        fs::write(&path, b"one").unwrap();
        let stamp = EntryStamp::capture(&path).unwrap();
        assert!(stamp.same_file(&path));
        assert!(stamp.unchanged(&path));
        // Same directory entry, new bytes. The id stays; the size does not.
        fs::write(&path, b"one-plus").unwrap();
        assert!(
            stamp.same_file(&path),
            "an edit of this file was treated as a different file"
        );
        assert!(!stamp.unchanged(&path));
        let other = tmp.path().join("b.txt");
        fs::write(&other, b"two").unwrap();
        fs::rename(&other, &path).unwrap();
        assert!(
            !stamp.same_file(&path),
            "a file renamed onto this name was still the old file"
        );
        assert!(EntryStamp::capture(&tmp.path().join("missing")).is_none());
        assert!(!stamp.same_file(&tmp.path().join("gone.txt")));
    }

    #[test]
    fn a_dot_slash_prefix_is_the_same_listed_entry() {
        let file = Path::new("dir/a.txt");
        let prefixed = Path::new("./dir/a.txt");
        assert_ne!(file, prefixed);
        assert!(same_listed_entry(prefixed, file));
        assert!(same_listed_entry(file, prefixed));
        assert_eq!(pick_listed_path(prefixed, &[file]), Some(file));
        assert_eq!(pick_listed_path(file, &[prefixed]), Some(prefixed));
    }

    /// `a.txt` and `A.txt` in one list stay distinct. The exact spelling is
    /// the row, even on a volume that would otherwise ignore case.
    #[test]
    fn an_exact_spelling_is_chosen_before_a_case_only_name() {
        let lower = Path::new("folder/a.txt");
        let upper = Path::new("folder/A.txt");
        let listed = [lower, upper];
        assert_eq!(
            pick_listed_path(Path::new("folder/a.txt"), &listed),
            Some(lower)
        );
        assert_eq!(
            pick_listed_path(Path::new("folder/A.txt"), &listed),
            Some(upper)
        );
        assert_eq!(
            pick_listed_path(Path::new("./folder/a.txt"), &listed),
            Some(lower)
        );
    }

    /// No exact spelling: a case-only name is the row. A different name is not.
    #[test]
    fn a_case_only_name_is_used_only_when_no_spelling_matches() {
        let lower = Path::new("folder/a.txt");
        assert_eq!(
            pick_listed_path(Path::new("folder/A.TXT"), &[lower]),
            Some(lower)
        );
        assert!(pick_listed_path(Path::new("folder/b.txt"), &[lower]).is_none());
    }

    /// A link whose target is gone is still the link. `exists` follows and
    /// would leave it in place.
    #[cfg(unix)]
    #[test]
    fn delete_path_removes_a_dangling_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let link = tmp.path().join("gone-link");
        std::os::unix::fs::symlink(tmp.path().join("missing"), &link).unwrap();
        assert!(!link.exists());
        assert!(path_present(&link));
        assert!(delete_path(&link).unwrap());
        assert!(!path_present(&link));
        assert!(!delete_path(&link).unwrap());
    }

    /// Copying a folder onto a symlink replaces the link. The folder it
    /// points at stays. The staged copy is renamed into place only after it
    /// is complete.
    #[cfg(unix)]
    #[test]
    fn copying_a_directory_onto_a_symlink_replaces_the_link_and_leaves_its_target() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real-dir");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("kept.txt"), b"keep-target").unwrap();
        let link = tmp.path().join("link-dir");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let src = tmp.path().join("src-dir");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("new.txt"), b"new-bytes").unwrap();
        copy_path_recursive(&src, &link).unwrap();
        assert_eq!(fs::read(real.join("kept.txt")).unwrap(), b"keep-target");
        assert!(!real.join("new.txt").exists());
        assert_eq!(fs::read(link.join("new.txt")).unwrap(), b"new-bytes");
        assert!(!fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(linkcopy_names(tmp.path()).is_empty());
    }

    /// A child file copied onto a directory link keeps the source mode.
    #[cfg(unix)]
    #[test]
    fn a_directory_link_copy_keeps_a_child_file_mode() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real-dir");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("kept.txt"), b"keep-target").unwrap();
        let link = tmp.path().join("link-dir");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let src = tmp.path().join("src-dir");
        fs::create_dir(&src).unwrap();
        let child = src.join("secret.txt");
        fs::write(&child, b"secret").unwrap();
        fs::set_permissions(&child, fs::Permissions::from_mode(0o600)).unwrap();
        copy_path_recursive(&src, &link).unwrap();
        let copied = link.join("secret.txt");
        assert_eq!(fs::read(&copied).unwrap(), b"secret");
        assert_eq!(
            fs::metadata(&copied).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(fs::read(real.join("kept.txt")).unwrap(), b"keep-target");
        assert!(!real.join("secret.txt").exists());
    }

    #[cfg(unix)]
    fn plant_child_on_a_new_staging(dst: &Path) {
        let staging = dst.parent().expect("a child has a parent").to_path_buf();
        let mut aside_name = staging.file_name().unwrap_or_default().to_os_string();
        aside_name.push(".aside");
        let aside = staging.with_file_name(aside_name);
        fs::rename(&staging, &aside).unwrap();
        fs::create_dir(&staging).unwrap();
        fs::write(dst, b"not-ours").unwrap();
    }

    #[cfg(unix)]
    fn planted_child_stays(root: &Path) {
        let planted: Vec<_> = fs::read_dir(root)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| path.is_dir())
            .flat_map(|dir| {
                fs::read_dir(&dir)
                    .unwrap()
                    .filter_map(|entry| entry.ok())
                    .map(|entry| entry.path())
                    .collect::<Vec<_>>()
            })
            .filter(|path| fs::read(path).ok().as_deref() == Some(b"not-ours".as_slice()))
            .collect();
        assert_eq!(planted.len(), 1, "{planted:?}");
    }

    /// The staging directory moves after the child is created and before the
    /// bytes are written. The open handle is the file that moved with the
    /// staging. `remove_file` on the child path would delete the file planted
    /// there. The handle id does not match that file, so it stays.
    #[cfg(unix)]
    #[test]
    fn a_child_created_on_a_moved_staging_does_not_delete_the_planted_file() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                clear_child_file_hook();
            }
        }
        let _clear = Clear;
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real-dir");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("kept.txt"), b"keep-target").unwrap();
        let link = tmp.path().join("link-dir");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let src = tmp.path().join("src-dir");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("secret.txt"), b"secret").unwrap();
        on_next_child_file(plant_child_on_a_new_staging);
        let err = copy_path_recursive(&src, &link).unwrap_err();
        assert!(err.contains("aifm-linkcopy-lost"), "{err}");
        planted_child_stays(tmp.path());
        assert_eq!(fs::read(real.join("kept.txt")).unwrap(), b"keep-target");
        assert!(!real.join("secret.txt").exists());
    }

    /// The staging directory moves after the child bytes are written. The
    /// same open handle is what decides the delete. A path delete removes
    /// the planted file.
    #[cfg(unix)]
    #[test]
    fn a_child_written_on_a_moved_staging_does_not_delete_the_planted_file() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                clear_child_after_write();
            }
        }
        let _clear = Clear;
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real-dir");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("kept.txt"), b"keep-target").unwrap();
        let link = tmp.path().join("link-dir");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let src = tmp.path().join("src-dir");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("secret.txt"), b"secret").unwrap();
        on_child_file_after_write(plant_child_on_a_new_staging);
        let err = copy_path_recursive(&src, &link).unwrap_err();
        assert!(err.contains("aifm-linkcopy-lost"), "{err}");
        planted_child_stays(tmp.path());
        assert_eq!(fs::read(real.join("kept.txt")).unwrap(), b"keep-target");
    }

    /// An unreadable file is not copied onto a link. The link and its target
    /// stay, and the temporary name is removed.
    #[cfg(unix)]
    #[test]
    fn copying_an_unreadable_file_onto_a_symlink_leaves_the_link() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real.txt");
        let link = tmp.path().join("link.txt");
        let src = tmp.path().join("src.txt");
        fs::write(&real, b"keep-target").unwrap();
        fs::write(&src, b"secret").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let mut perms = fs::metadata(&src).unwrap().permissions();
        perms.set_mode(0o000);
        fs::set_permissions(&src, perms).unwrap();
        let _restore = RestoreMode {
            path: &src,
            mode: 0o644,
        };
        if !crate::test_perm::skip_unless_unreadable(
            &src,
            "copying_an_unreadable_file_onto_a_symlink_leaves_the_link",
        ) {
            return;
        }
        let err = copy_path_recursive(&src, &link).unwrap_err();
        assert!(!err.is_empty());
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_link(&link).unwrap(), real);
        assert_eq!(fs::read(&real).unwrap(), b"keep-target");
        assert!(linkcopy_names(tmp.path()).is_empty());
    }

    /// An unreadable folder is not copied onto a link. The link is not
    /// replaced by an empty folder, and its target stays.
    #[cfg(unix)]
    #[test]
    fn copying_an_unreadable_directory_onto_a_symlink_leaves_the_link() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real-dir");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("kept.txt"), b"keep-target").unwrap();
        let link = tmp.path().join("link-dir");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let src = tmp.path().join("src-dir");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("secret.txt"), b"secret").unwrap();
        let mut perms = fs::metadata(&src).unwrap().permissions();
        perms.set_mode(0o000);
        fs::set_permissions(&src, perms).unwrap();
        let _restore = RestoreMode {
            path: &src,
            mode: 0o755,
        };
        if !crate::test_perm::skip_unless_unreadable(
            &src,
            "copying_an_unreadable_directory_onto_a_symlink_leaves_the_link",
        ) {
            return;
        }
        let err = copy_path_recursive(&src, &link).unwrap_err();
        assert!(!err.is_empty());
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_link(&link).unwrap(), real);
        assert_eq!(fs::read(real.join("kept.txt")).unwrap(), b"keep-target");
        assert!(!link.join("secret.txt").exists());
        assert!(linkcopy_names(tmp.path()).is_empty());
    }

    /// The second rename fails because a non-empty directory took the name.
    /// The link comes back with the same relative target, and the temp is gone.
    #[cfg(unix)]
    #[test]
    fn a_blocked_directory_rename_restores_the_relative_link() {
        let _clear = ClearDirRename;
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real-dir");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("kept.txt"), b"keep-target").unwrap();
        let link = tmp.path().join("link-dir");
        std::os::unix::fs::symlink("real-dir", &link).unwrap();
        let src = tmp.path().join("src-dir");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("new.txt"), b"new-bytes").unwrap();
        fail_next_directory_rename(block_dir_rename_then_clear);
        let err = copy_path_recursive(&src, &link).unwrap_err();
        assert!(kept_link_copy(&err).is_none(), "{err}");
        assert_eq!(fs::read_link(&link).unwrap(), Path::new("real-dir"));
        assert_eq!(fs::read(real.join("kept.txt")).unwrap(), b"keep-target");
        assert!(!real.join("new.txt").exists());
        assert!(linkcopy_names(tmp.path()).is_empty());
    }

    /// Rename and restore both fail. The staged copy stays, and the error
    /// names that copy, the link, and the original target.
    #[cfg(unix)]
    #[test]
    fn a_failed_restore_keeps_the_staged_directory_and_names_it() {
        let _clear = ClearDirRename;
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real-dir");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("kept.txt"), b"keep-target").unwrap();
        let link = tmp.path().join("link-dir");
        std::os::unix::fs::symlink("real-dir", &link).unwrap();
        let src = tmp.path().join("src-dir");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("new.txt"), b"new-bytes").unwrap();
        fail_next_directory_rename(block_dir_rename);
        let err = copy_path_recursive(&src, &link).unwrap_err();
        let kept = kept_link_copy(&err).expect(&err);
        assert_eq!(kept.link_name, "link-dir");
        assert_eq!(kept.target, "real-dir");
        assert_eq!(fs::read(kept.staged.join("new.txt")).unwrap(), b"new-bytes");
        assert_eq!(fs::read(real.join("kept.txt")).unwrap(), b"keep-target");
        assert!(!real.join("new.txt").exists());
        assert!(link.join("busy.txt").is_file());
        assert!(linkcopy_names(tmp.path())
            .iter()
            .any(|name| name.contains("aifm-linkcopy")));
    }

    /// A leftover copy whose name is free is put back. A child folder is not scanned.
    #[test]
    fn a_link_copy_with_a_free_name_is_restored() {
        let tmp = tempfile::tempdir().unwrap();
        let staged = tmp.path().join(link_copy_leftover_name("notes.txt", 0));
        fs::write(&staged, b"hello").unwrap();
        let nested = tmp.path().join("sub");
        fs::create_dir(&nested).unwrap();
        let buried = nested.join(link_copy_leftover_name("other.txt", 1));
        fs::write(&buried, b"stay").unwrap();
        let report = reclaim_link_copies_in(tmp.path());
        assert_eq!(report.restored, vec!["notes.txt".to_string()]);
        assert!(report.aside.is_empty());
        assert_eq!(fs::read(tmp.path().join("notes.txt")).unwrap(), b"hello");
        assert!(!staged.exists());
        assert_eq!(fs::read(&buried).unwrap(), b"stay");
        let text = crate::i18n::I18n::new(crate::config::Language::Korean)
            .status_link_copy_reclaimed(&report);
        assert!(text.contains("notes.txt"), "{text}");
    }

    /// A taken name, including a symlink, is not replaced. The copy is moved aside.
    #[test]
    fn an_occupied_link_copy_name_is_moved_aside() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("notes.txt"), b"keep").unwrap();
        let staged = tmp.path().join(link_copy_leftover_name("notes.txt", 0));
        fs::write(&staged, b"temp").unwrap();
        let report = reclaim_link_copies_in(tmp.path());
        assert!(report.restored.is_empty());
        assert_eq!(fs::read(tmp.path().join("notes.txt")).unwrap(), b"keep");
        assert!(!staged.exists());
        assert_eq!(
            fs::read(tmp.path().join("notes.txt.aifm-linkkept")).unwrap(),
            b"temp"
        );
        assert_eq!(
            report.aside,
            vec![(
                "notes.txt".to_string(),
                "notes.txt.aifm-linkkept".to_string()
            )]
        );
        let text = crate::i18n::I18n::new(crate::config::Language::English)
            .status_link_copy_reclaimed(&report);
        assert!(text.contains("notes.txt.aifm-linkkept"), "{text}");
        #[cfg(unix)]
        {
            fs::create_dir(tmp.path().join("real-dir")).unwrap();
            fs::write(tmp.path().join("real-dir").join("kept.txt"), b"keep").unwrap();
            std::os::unix::fs::symlink("real-dir", tmp.path().join("link-dir")).unwrap();
            let dir_temp = tmp.path().join(link_copy_leftover_name("link-dir", 3));
            fs::create_dir(&dir_temp).unwrap();
            fs::write(dir_temp.join("new.txt"), b"new").unwrap();
            let again = reclaim_link_copies_in(tmp.path());
            assert_eq!(
                fs::read_link(tmp.path().join("link-dir")).unwrap(),
                Path::new("real-dir")
            );
            assert!(!tmp.path().join("real-dir").join("new.txt").exists());
            assert_eq!(
                fs::read(tmp.path().join("link-dir.aifm-linkkept").join("new.txt")).unwrap(),
                b"new"
            );
            assert!(
                again
                    .aside
                    .iter()
                    .any(|(intended, name)| intended == "link-dir"
                        && name == "link-dir.aifm-linkkept")
            );
        }
    }

    /// Copying onto a symlink replaces the link. The file it points at stays.
    #[cfg(unix)]
    #[test]
    fn copying_onto_a_symlink_replaces_the_link_and_leaves_its_target() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real.txt");
        let link = tmp.path().join("link.txt");
        let src = tmp.path().join("src.txt");
        fs::write(&real, b"keep-target").unwrap();
        fs::write(&src, b"new-bytes").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        copy_path_recursive(&src, &link).unwrap();
        assert_eq!(fs::read(&real).unwrap(), b"keep-target");
        assert_eq!(fs::read(&link).unwrap(), b"new-bytes");
        assert!(!fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
    }

    /// A file copied onto a link keeps the source mode and modified time.
    /// `create_new` alone would apply the process mask, so `0o600` would
    /// become readable by others.
    #[cfg(unix)]
    #[test]
    fn copying_onto_a_symlink_keeps_the_source_mode_and_mtime() {
        use std::os::unix::fs::PermissionsExt;
        use std::time::Duration;
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real.txt");
        let link = tmp.path().join("link.txt");
        let src = tmp.path().join("src.txt");
        let plain = tmp.path().join("plain.txt");
        fs::write(&real, b"keep-target").unwrap();
        fs::write(&src, b"secret").unwrap();
        fs::set_permissions(&src, fs::Permissions::from_mode(0o600)).unwrap();
        let earlier = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        fs::File::options()
            .write(true)
            .open(&src)
            .unwrap()
            .set_modified(earlier)
            .unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        fs::copy(&src, &plain).unwrap();
        copy_path_recursive(&src, &link).unwrap();
        let source_mode = fs::metadata(&src).unwrap().permissions().mode() & 0o777;
        let copied_mode = fs::metadata(&link).unwrap().permissions().mode() & 0o777;
        assert_eq!(source_mode, 0o600);
        assert_eq!(copied_mode, source_mode);
        assert_eq!(
            fs::metadata(&plain).unwrap().permissions().mode() & 0o777,
            copied_mode
        );
        assert_eq!(
            fs::metadata(&link).unwrap().modified().unwrap(),
            fs::metadata(&src).unwrap().modified().unwrap()
        );
        assert_eq!(fs::read(&real).unwrap(), b"keep-target");
        assert_eq!(fs::read(&link).unwrap(), b"secret");
    }

    /// Read-only is part of the mode `set_permissions` writes. On Windows that
    /// same call writes `FILE_ATTRIBUTE_READONLY`, which `fs::copy` keeps.
    #[cfg(unix)]
    #[test]
    fn copying_onto_a_symlink_keeps_a_readonly_source() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real.txt");
        let link = tmp.path().join("link.txt");
        let src = tmp.path().join("src.txt");
        let plain = tmp.path().join("plain.txt");
        fs::write(&real, b"keep-target").unwrap();
        fs::write(&src, b"secret").unwrap();
        let mut perms = fs::metadata(&src).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&src, perms).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        fs::copy(&src, &plain).unwrap();
        copy_path_recursive(&src, &link).unwrap();
        assert!(fs::metadata(&src).unwrap().permissions().readonly());
        assert_eq!(
            fs::metadata(&link).unwrap().permissions().readonly(),
            fs::metadata(&plain).unwrap().permissions().readonly()
        );
        assert!(fs::metadata(&link).unwrap().permissions().readonly());
        assert_eq!(fs::read(&link).unwrap(), b"secret");
        assert_eq!(fs::read(&real).unwrap(), b"keep-target");
    }

    /// An id on only one side is a different file, even when the size and
    /// modified time match. Both missing ids still use that pair.
    #[cfg(unix)]
    #[test]
    fn an_id_on_only_one_side_is_a_different_file() {
        use std::time::Duration;
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(10);
        let later = t + Duration::from_secs(1);
        let saved = EntryKey::DevIno(1, 2);
        let same = EntryKey::DevIno(1, 2);
        let other = EntryKey::DevIno(1, 3);
        assert!(ids_name_the_same_file(
            Some(&saved),
            Some(&same),
            4,
            9,
            Some(t),
            Some(later)
        ));
        assert!(!ids_name_the_same_file(
            Some(&saved),
            Some(&other),
            4,
            4,
            Some(t),
            Some(t)
        ));
        assert!(!ids_name_the_same_file(
            Some(&saved),
            None,
            4,
            4,
            Some(t),
            Some(t)
        ));
        assert!(!ids_name_the_same_file(
            None,
            Some(&saved),
            4,
            4,
            Some(t),
            Some(t)
        ));
        assert!(ids_name_the_same_file(None, None, 4, 4, Some(t), Some(t)));
        assert!(!ids_name_the_same_file(None, None, 4, 5, Some(t), Some(t)));
        assert!(!ids_name_the_same_file(
            None,
            None,
            4,
            4,
            Some(t),
            Some(later)
        ));
    }

    /// The dialog re-check is not this function. A plain move still replaces.
    #[test]
    fn move_path_still_replaces_an_existing_file() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src.txt");
        let dst = tmp.path().join("dst.txt");
        fs::write(&src, b"new").unwrap();
        fs::write(&dst, b"old").unwrap();
        move_path(&src, &dst).unwrap();
        assert!(!src.exists());
        assert_eq!(fs::read(&dst).unwrap(), b"new");
    }

    /// An intermediate directory is a symlink. `rename` would follow it and
    /// replace the file outside. The outside file must stay.
    #[cfg(unix)]
    #[test]
    fn move_path_does_not_follow_a_directory_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        let victim = outside.join("dst.txt");
        fs::write(&victim, b"keep").unwrap();
        let link = tmp.path().join("via");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let src = tmp.path().join("src.txt");
        fs::write(&src, b"moved").unwrap();
        let err = move_path(&src, &link.join("dst.txt")).unwrap_err();
        assert!(err.to_string().contains("link"), "{err}");
        assert_eq!(fs::read(&victim).unwrap(), b"keep");
        assert_eq!(fs::read(&src).unwrap(), b"moved");
    }

    /// A folder copied or moved into itself is refused. The depth cap stops
    /// the test if that check is removed and the copy starts nesting.
    #[test]
    fn copying_or_moving_a_folder_into_itself_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("A");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("note.txt"), b"keep").unwrap();
        let dest = src.join("sub");
        let _limit = CopyDepthLimit::set(4);

        let err = copy_path_recursive(&src, &dest).unwrap_err();
        assert_eq!(err, COPIED_INTO_ITSELF);
        assert!(!dest.exists(), "the refused copy created A/sub");
        assert_eq!(fs::read(src.join("note.txt")).unwrap(), b"keep");

        let dotted = src.join(".").join("sub");
        let err = copy_path_recursive(&src, &dotted).unwrap_err();
        assert_eq!(err, COPIED_INTO_ITSELF);
        assert!(!dest.exists());

        let err = move_path(&src, &dest).unwrap_err();
        assert_eq!(err, COPIED_INTO_ITSELF);
        assert!(src.join("note.txt").is_file(), "the cut removed A");
        assert!(!dest.exists(), "the refused move created A/sub");
        assert_eq!(fs::read(src.join("note.txt")).unwrap(), b"keep");

        // `rename` of a file onto itself succeeds, so the copy fallback is not
        // what refuses this. Removing only `move_path`'s check makes this Ok.
        let file = tmp.path().join("note-file.txt");
        fs::write(&file, b"file").unwrap();
        let err = move_path(&file, &file).unwrap_err();
        assert_eq!(err, COPIED_INTO_ITSELF);
        assert_eq!(fs::read(&file).unwrap(), b"file");
    }

    /// `link/../secret` is the link target's sibling once the link is followed.
    /// Folding `..` first would call that `other/secret` and copy forever.
    #[cfg(unix)]
    #[test]
    fn a_symlink_dotdot_into_the_target_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let secret = tmp.path().join("vault").join("secret");
        fs::create_dir_all(&secret).unwrap();
        fs::write(secret.join("note.txt"), b"keep").unwrap();
        let other = tmp.path().join("other");
        fs::create_dir(&other).unwrap();
        std::os::unix::fs::symlink(&secret, other.join("link")).unwrap();
        let dest = other.join("link").join("..").join("secret").join("nested");
        let _limit = CopyDepthLimit::set(4);

        let err = copy_path_recursive(&secret, &dest).unwrap_err();
        assert_eq!(err, COPIED_INTO_ITSELF);
        assert!(
            !secret.join("nested").exists(),
            "the copy nested inside vault/secret"
        );
        assert!(!other.join("secret").exists());
        assert_eq!(fs::read(secret.join("note.txt")).unwrap(), b"keep");

        let err = move_path(&secret, &dest).unwrap_err();
        assert_eq!(err, COPIED_INTO_ITSELF);
        assert!(secret.join("note.txt").is_file());
        assert!(!secret.join("nested").exists());
    }

    /// A junction is followed before `..`, the same as a symlink.
    #[cfg(windows)]
    #[test]
    fn a_junction_dotdot_into_the_target_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let secret = tmp.path().join("vault").join("secret");
        fs::create_dir_all(&secret).unwrap();
        fs::write(secret.join("note.txt"), b"keep").unwrap();
        let other = tmp.path().join("other");
        fs::create_dir(&other).unwrap();
        let link = other.join("link");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&secret)
            .status()
            .expect("cmd mklink");
        // Wine can report success and still leave a junction that does not
        // resolve. That is a skip, not a passed refusal: the copy check does
        // not run. The skip is an `AIFM_SKIP` line, not a passed check.
        if !status.success() {
            crate::fs_safe::skip_link(&format!(
                "ignored: mklink /J failed ({status}); a_junction_dotdot_into_the_target_is_refused skipped"
            ));
            return;
        }
        if dunce::canonicalize(&link).ok().as_ref() != Some(&secret) {
            crate::fs_safe::skip_link("ignored: junction did not resolve to the target; a_junction_dotdot_into_the_target_is_refused skipped");
            return;
        }
        let dest = link.join("..").join("secret").join("nested");
        let _limit = CopyDepthLimit::set(4);
        let err = copy_path_recursive(&secret, &dest).unwrap_err();
        assert_eq!(err, COPIED_INTO_ITSELF);
        assert!(
            !secret.join("nested").exists(),
            "the copy nested inside vault/secret"
        );
        assert_eq!(fs::read(secret.join("note.txt")).unwrap(), b"keep");
    }

    /// `Secret` and `secret` are the same folder on a case-insensitive volume.
    #[cfg(windows)]
    #[test]
    fn a_different_case_destination_inside_the_folder_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("Secret");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("note.txt"), b"keep").unwrap();
        let dest = tmp.path().join("secret").join("nested");
        let _limit = CopyDepthLimit::set(4);
        let err = copy_path_recursive(&src, &dest).unwrap_err();
        assert_eq!(err, COPIED_INTO_ITSELF);
        assert!(!src.join("nested").exists());
        assert_eq!(fs::read(src.join("note.txt")).unwrap(), b"keep");
    }

    /// `ß` is not `ss`. `İ` does not fold to `i`. The Kelvin sign is `K`.
    #[cfg(windows)]
    #[test]
    fn ordinal_ignore_case_keeps_eszett_dotted_i_and_kelvin() {
        assert!(!ordinal_eq_ignore_case("ß", "ss"));
        assert!(!ordinal_eq_ignore_case("ß", "SS"));
        assert!(ordinal_eq_ignore_case("ß", "ß"));
        assert!(!ordinal_eq_ignore_case("İ", "i"));
        assert!(!ordinal_eq_ignore_case("İ", "I"));
        assert!(ordinal_eq_ignore_case("İ", "İ"));
        // The Windows uppercase table maps U+212A to K, and ignore-case `k`
        // uses that same table. An environment whose table does not is a skip
        // of that pair only. `ß` does not need the mapping, so it is not
        // inside the skip. Returning here used to skip `ß` as well.
        if !ordinal_eq_ignore_case("\u{212A}", "K") {
            crate::fs_safe::skip_environment(&format!(
                "ignored: CompareStringOrdinal(U+212A, K) = {}, (U+212A, k) = {}; kelvin pair skipped",
                ordinal_compare("\u{212A}", "K"),
                ordinal_compare("\u{212A}", "k")
            ));
        } else {
            assert!(ordinal_eq_ignore_case("\u{212A}", "K"));
            assert!(
                ordinal_eq_ignore_case("\u{212A}", "k"),
                "CompareStringOrdinal(U+212A, k) = {}",
                ordinal_compare("\u{212A}", "k")
            );
        }
        assert!(
            !ordinal_eq_ignore_case("\u{212A}", "ß"),
            "CompareStringOrdinal(U+212A, ß) = {}",
            ordinal_compare("\u{212A}", "ß")
        );
    }

    /// `sub/..` is the folder. `Path` equality leaves the `..` in place.
    #[test]
    fn same_copy_place_follows_dotdot() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("dir");
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join("sub")).unwrap();
        let via = dir.join("sub").join("..");
        assert_ne!(dir.as_path(), via.as_path());
        assert!(same_copy_place(&dir, &via));
        assert!(!same_copy_place(&dir, &dir.join("sub")));
    }

    /// `link/../secret` is the link target. A plain `Path` compare says no.
    #[cfg(unix)]
    #[test]
    fn same_copy_place_follows_a_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let secret = tmp.path().join("vault").join("secret");
        fs::create_dir_all(&secret).unwrap();
        let other = tmp.path().join("other");
        fs::create_dir(&other).unwrap();
        std::os::unix::fs::symlink(&secret, other.join("link")).unwrap();
        let via = other.join("link").join("..").join("secret");
        assert_ne!(secret.as_path(), via.as_path());
        assert!(same_copy_place(&secret, &via));
        let sibling = other.join("link").join("..").join("other-secret");
        assert!(!same_copy_place(&secret, &sibling));
    }

    /// Copying onto a hard link must not truncate the shared inode.
    #[test]
    fn copying_onto_a_hard_link_keeps_the_source_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        let bytes = b"original-bytes";
        fs::write(&src, bytes).unwrap();
        fs::hard_link(&src, &dst).unwrap();
        let copied = copy_path_recursive(&src, &dst).unwrap();
        assert_eq!(fs::read(&src).unwrap(), bytes);
        assert_eq!(fs::read(&dst).unwrap(), bytes);
        assert!(
            !same_file_identity(&src, &dst),
            "the overwrite left both names on the source inode"
        );
        // The bytes were written to the open temporary handle, so the count
        // is that write. The reads and the id above are the content lock.
        assert_eq!(copied, bytes.len() as u64);
    }

    /// The source is a symlink. The destination is another name of the file
    /// that symlink points at. The link's own id is not that file, so the
    /// open handle's id is what keeps the truncate off both names.
    #[cfg(any(unix, windows))]
    #[test]
    fn copying_a_symlink_onto_a_hard_link_of_its_target_keeps_the_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real.txt");
        let hard = tmp.path().join("hard.txt");
        let link = tmp.path().join("link.txt");
        let bytes = b"original-bytes";
        fs::write(&real, bytes).unwrap();
        fs::hard_link(&real, &hard).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&real, &link).unwrap();
            assert!(
                fs::symlink_metadata(&link)
                    .unwrap()
                    .file_type()
                    .is_symlink(),
                "the source is not a symlink"
            );
        }
        #[cfg(windows)]
        {
            let created = std::os::windows::fs::symlink_file(&real, &link).is_ok()
                && fs::symlink_metadata(&link).is_ok_and(|meta| is_link(&meta));
            if !created {
                crate::fs_safe::skip_link("ignored: symlink_file did not leave a symlink; copying_a_symlink_onto_a_hard_link_of_its_target_keeps_the_bytes skipped");
                return;
            }
        }
        let copied = copy_path_recursive(&link, &hard).unwrap();
        assert_eq!(fs::read(&real).unwrap(), bytes);
        assert_eq!(fs::read(&hard).unwrap(), bytes);
        assert_eq!(copied, bytes.len() as u64);
    }

    /// The open handle's id is missing. That is not a different file: the
    /// source is still a symlink to the destination's inode. Truncating
    /// would empty both names and return `Ok`.
    #[cfg(any(unix, windows))]
    #[test]
    fn a_missing_open_handle_id_does_not_truncate_a_followed_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real.txt");
        let hard = tmp.path().join("hard.txt");
        let link = tmp.path().join("link.txt");
        let bytes = b"original-bytes";
        fs::write(&real, bytes).unwrap();
        fs::hard_link(&real, &hard).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&real, &link).unwrap();
        }
        #[cfg(windows)]
        {
            let created = std::os::windows::fs::symlink_file(&real, &link).is_ok()
                && fs::symlink_metadata(&link).is_ok_and(|meta| is_link(&meta));
            if !created {
                crate::fs_safe::skip_link("ignored: symlink_file did not leave a symlink; a_missing_open_handle_id_does_not_truncate_a_followed_symlink skipped");
                return;
            }
        }
        let _hide = HideOpenedFileKeys::arm();
        let copied = copy_path_recursive(&link, &hard).unwrap();
        drop(_hide);
        assert_eq!(fs::read(&real).unwrap(), bytes);
        assert_eq!(fs::read(&hard).unwrap(), bytes);
        assert_eq!(copied, bytes.len() as u64);
    }

    /// An existing file whose id cannot be read is not truncated in place.
    /// A hard link of the source would otherwise become empty bytes.
    #[test]
    fn an_existing_file_with_no_id_is_not_truncated() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        let bytes = b"original-bytes";
        fs::write(&src, bytes).unwrap();
        fs::hard_link(&src, &dst).unwrap();
        let _hide = HideEntryKeys::arm();
        let copied = copy_path_recursive(&src, &dst).unwrap();
        drop(_hide);
        assert_eq!(fs::read(&src).unwrap(), bytes);
        assert_eq!(fs::read(&dst).unwrap(), bytes);
        assert_eq!(copied, bytes.len() as u64);
    }

    /// A second path with the source directory's id is not a new folder.
    /// The path text is different, so the containment check does not see it.
    /// The visited-id check refuses the copy. A bind mount is this shape;
    /// the test reports the id directly because the fixture has no mount.
    #[test]
    fn a_second_path_with_the_same_directory_id_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("tree");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("note.txt"), b"keep").unwrap();
        let nested = src.join("nested");
        fs::create_dir(&nested).unwrap();
        fs::write(nested.join("payload.txt"), b"inner").unwrap();
        let id = directory_identity(&src).expect("source directory id");
        assert_ne!(
            directory_identity(&nested),
            Some(id.clone()),
            "the fixture inode must differ until the test forces it"
        );
        assert_ne!(src, nested);
        let _force = ForcedDirId::alias(&nested, id);
        let dest = tmp.path().join("copy");
        let err = copy_path_recursive(&src, &dest).unwrap_err();
        assert_eq!(err, COPIED_INTO_ITSELF);
        assert!(
            !dest.join("nested").join("payload.txt").exists(),
            "the same id was copied as a new folder"
        );
        assert_eq!(fs::read(src.join("note.txt")).unwrap(), b"keep");
        assert_eq!(fs::read(nested.join("payload.txt")).unwrap(), b"inner");
    }

    /// The only child has the source directory's id, so the copy is refused
    /// before anything is written. The empty directory this call created
    /// does not stay.
    #[test]
    fn a_refused_same_directory_id_does_not_leave_an_empty_root() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("tree");
        fs::create_dir(&src).unwrap();
        let nested = src.join("nested");
        fs::create_dir(&nested).unwrap();
        fs::write(nested.join("payload.txt"), b"inner").unwrap();
        let id = directory_identity(&src).expect("source directory id");
        let _force = ForcedDirId::alias(&nested, id);
        let dest = tmp.path().join("copy");
        let err = copy_path_recursive(&src, &dest).unwrap_err();
        assert_eq!(err, COPIED_INTO_ITSELF);
        assert!(!dest.exists(), "the refused copy left an empty destination");
        assert_eq!(fs::read(nested.join("payload.txt")).unwrap(), b"inner");
        assert!(!dest.join("nested").exists());
    }

    /// A link whose target text is outside this folder, but whose directory
    /// id is one this copy already entered, is copied as that link text.
    #[cfg(unix)]
    #[test]
    fn a_link_with_the_same_directory_id_keeps_its_text() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("tree");
        let outside = tmp.path().join("outside");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(src.join("note.txt"), b"keep").unwrap();
        fs::write(outside.join("payload.txt"), b"inner").unwrap();
        let link = src.join("alias");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let id = directory_identity(&src).expect("source directory id");
        assert_ne!(
            dunce::canonicalize(&link).unwrap(),
            dunce::canonicalize(&src).unwrap()
        );
        let _force = ForcedDirId::alias(&link, id);
        let dest = tmp.path().join("copy");
        copy_path_recursive(&src, &dest).unwrap();
        let copied = dest.join("alias");
        assert_eq!(fs::read_link(&copied).unwrap(), outside);
        assert!(
            fs::symlink_metadata(&copied)
                .unwrap()
                .file_type()
                .is_symlink(),
            "the same id was followed"
        );
        assert_eq!(fs::read(dest.join("note.txt")).unwrap(), b"keep");
    }

    /// Overwriting a different file keeps that file's id, so another name of
    /// it sees the new bytes and the source modified time.
    #[test]
    fn overwrite_updates_the_destination_and_its_other_name() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("new.txt");
        let dst = tmp.path().join("old.txt");
        let alias = tmp.path().join("also-old.txt");
        fs::write(&src, b"new-bytes").unwrap();
        fs::write(&dst, b"old-bytes").unwrap();
        fs::hard_link(&dst, &alias).unwrap();
        let when = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        fs::File::options()
            .write(true)
            .open(&src)
            .unwrap()
            .set_modified(when)
            .unwrap();
        copy_path_recursive(&src, &dst).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), b"new-bytes");
        assert_eq!(fs::read(&alias).unwrap(), b"new-bytes");
        assert!(same_file_identity(&dst, &alias));
        assert_eq!(fs::metadata(&dst).unwrap().modified().unwrap(), when);
        assert_eq!(fs::metadata(&src).unwrap().modified().unwrap(), when);
    }

    /// `create_new` skips a name that is already there instead of truncating it.
    #[test]
    fn file_copy_leaves_an_existing_temporary_name() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        fs::write(&src, b"original-bytes").unwrap();
        fs::hard_link(&src, &dst).unwrap();
        struct PinSecs;
        impl Drop for PinSecs {
            fn drop(&mut self) {
                FILE_COPY_SECS.with(|slot| slot.set(None));
            }
        }
        let _pin = PinSecs;
        FILE_COPY_SECS.with(|slot| slot.set(Some(1_700_000_000)));
        let occupied = tmp.path().join(format!(
            ".b.txt.aifm-filecopy-aifmv1-{}-1700000000-0",
            std::process::id()
        ));
        fs::write(&occupied, b"occupied").unwrap();
        copy_path_recursive(&src, &dst).unwrap();
        assert_eq!(fs::read(&occupied).unwrap(), b"occupied");
        assert_eq!(fs::read(&src).unwrap(), b"original-bytes");
        assert_eq!(fs::read(&dst).unwrap(), b"original-bytes");
    }

    /// A copy that fails after the temporary name is claimed removes that name.
    #[test]
    fn a_failed_file_copy_removes_its_temporary_name() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        let bytes = b"original-bytes";
        fs::write(&src, bytes).unwrap();
        fs::hard_link(&src, &dst).unwrap();
        let _fail = CopyBytesFail::arm();
        let err = copy_path_recursive(&src, &dst).unwrap_err();
        assert!(err.contains("copy bytes"), "{err}");
        assert_eq!(fs::read(&src).unwrap(), bytes);
        assert_eq!(fs::read(&dst).unwrap(), bytes);
        let leftover = fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .contains("aifm-filecopy")
            });
        assert!(!leftover, "the temporary name was left behind");
    }

    fn age_mtime(path: &Path) {
        let file = fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_times(fs::FileTimes::new().set_modified(SystemTime::UNIX_EPOCH))
            .unwrap();
    }

    struct PinFileCopySecs;
    impl Drop for PinFileCopySecs {
        fn drop(&mut self) {
            FILE_COPY_SECS.with(|slot| slot.set(None));
        }
    }

    /// Locks named `{pid}-{n}` with no second used to fill every slot this
    /// process could claim. A new copy uses `{pid}-{secs}-{n}` and still runs.
    /// The old locks are fresh, so the sweep does not remove them.
    #[test]
    fn old_file_copy_locks_without_seconds_do_not_block_a_new_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        fs::write(&src, b"original-bytes").unwrap();
        fs::hard_link(&src, &dst).unwrap();
        let pid = std::process::id();
        for n in 0..1000u32 {
            let lock = tmp
                .path()
                .join(format!(".b.txt.aifm-filecopy-aifmv1-{pid}-{n}.lock"));
            fs::write(&lock, b"fresh-lock").unwrap();
        }
        copy_path_recursive(&src, &dst).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), b"original-bytes");
        assert_eq!(
            fs::read(
                tmp.path()
                    .join(format!(".b.txt.aifm-filecopy-aifmv1-{pid}-0.lock"))
            )
            .unwrap(),
            b"fresh-lock"
        );
    }

    /// Stale locks of this computer, at every slot of one second, are removed
    /// so the copy can claim a name. A lock whose body is not ours stays,
    /// and a stale temporary file is not deleted: it may be the only bytes.
    #[test]
    fn stale_file_copy_locks_do_not_fill_the_name_slots() {
        let _pin = PinFileCopySecs;
        FILE_COPY_SECS.with(|slot| slot.set(Some(1_700_000_000)));
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        fs::write(&src, b"original-bytes").unwrap();
        fs::hard_link(&src, &dst).unwrap();
        let pid = std::process::id();
        let foreign = tmp.path().join(format!(
            ".b.txt.aifm-filecopy-aifmv1-{pid}-1700000000-0.lock"
        ));
        fs::write(&foreign, b"not-our-body").unwrap();
        age_mtime(&foreign);
        let stale_temp = tmp
            .path()
            .join(format!(".b.txt.aifm-filecopy-aifmv1-{pid}-1700000000-3"));
        fs::write(&stale_temp, b"only-copy").unwrap();
        age_mtime(&stale_temp);
        for n in 1..1000u32 {
            if n == 3 {
                continue;
            }
            let lock = tmp.path().join(format!(
                ".b.txt.aifm-filecopy-aifmv1-{pid}-1700000000-{n}.lock"
            ));
            fs::write(&lock, link_lock_body()).unwrap();
            age_mtime(&lock);
        }
        copy_path_recursive(&src, &dst).unwrap();
        assert_eq!(fs::read(&dst).unwrap(), b"original-bytes");
        assert_eq!(fs::read(&foreign).unwrap(), b"not-our-body");
        assert_eq!(fs::read(&stale_temp).unwrap(), b"only-copy");
        assert!(
            !tmp.path()
                .join(format!(
                    ".b.txt.aifm-filecopy-aifmv1-{pid}-1700000000-1.lock"
                ))
                .exists(),
            "a stale lock of ours was left in a name slot"
        );
    }

    fn swap_stale_lock(path: &Path) {
        let _ = fs::write(path, b"not-ours");
    }

    /// No file id. The second body check still refuses a lock that was
    /// replaced before the delete. The planted bytes stay.
    #[test]
    fn a_no_id_stale_lock_swap_is_not_deleted() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                STALE_LOCK_SWAP.with(|slot| slot.set(None));
            }
        }
        let _clear = Clear;
        let _pin = PinFileCopySecs;
        let _ids = HideFileIds::arm();
        FILE_COPY_SECS.with(|slot| slot.set(Some(1_700_000_000)));
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        fs::write(&src, b"original-bytes").unwrap();
        fs::hard_link(&src, &dst).unwrap();
        let pid = std::process::id();
        let lock = tmp.path().join(format!(
            ".b.txt.aifm-filecopy-aifmv1-{pid}-1700000000-0.lock"
        ));
        fs::write(&lock, link_lock_body()).unwrap();
        age_mtime(&lock);
        STALE_LOCK_SWAP.with(|slot| slot.set(Some(swap_stale_lock)));
        copy_path_recursive(&src, &dst).unwrap();
        assert_eq!(
            fs::read(&lock).unwrap(),
            link_lock_body().as_bytes(),
            "a lock with no file id was deleted"
        );
        assert_eq!(fs::read(&dst).unwrap(), b"original-bytes");
    }

    /// Both replacement renames fail after the destination was removed.
    /// The temporary file stays, and the error names it.
    #[test]
    fn a_failed_replace_keeps_the_temporary_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        let bytes = b"original-bytes";
        fs::write(&src, bytes).unwrap();
        fs::hard_link(&src, &dst).unwrap();
        let _fail = RenameFails::times(2);
        let err = copy_path_recursive(&src, &dst).unwrap_err();
        assert!(err.contains("The copy remains at"), "{err}");
        assert!(err.contains("aifm-filecopy"), "{err}");
        assert!(!dst.exists(), "the destination name came back");
        assert_eq!(fs::read(&src).unwrap(), bytes);
        let temps: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                name.contains("aifm-filecopy") && !name.ends_with(".lock")
            })
            .collect();
        assert_eq!(temps.len(), 1, "{temps:?}");
        assert_eq!(fs::read(&temps[0]).unwrap(), bytes);
    }

    fn plant_other_file(path: &Path) {
        let mut aside_name = path.file_name().unwrap_or_default().to_os_string();
        aside_name.push(".aside");
        let aside = path.with_file_name(aside_name);
        fs::rename(path, &aside).unwrap();
        fs::write(path, b"not-ours").unwrap();
    }

    fn plant_replaced_lock(path: &Path) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if !name.ends_with(".lock") {
            RELEASE_SWAP.with(|slot| slot.set(Some(plant_replaced_lock)));
            return;
        }
        plant_other_file(path);
    }

    fn plant_replaced_temp(path: &Path) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if name.ends_with(".lock") {
            RELEASE_SWAP.with(|slot| slot.set(Some(plant_replaced_temp)));
            return;
        }
        plant_other_file(path);
    }

    /// Drop of a failed file copy must not delete a different file that took
    /// the lock name. The bytes `not-ours` stay at that path.
    #[test]
    fn a_replaced_file_copy_lock_is_not_deleted() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                RELEASE_SWAP.with(|slot| slot.set(None));
            }
        }
        let _clear = Clear;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        fs::write(&src, b"original-bytes").unwrap();
        fs::hard_link(&src, &dst).unwrap();
        RELEASE_SWAP.with(|slot| slot.set(Some(plant_replaced_lock)));
        let _fail = CopyBytesFail::arm();
        let _err = copy_path_recursive(&src, &dst).unwrap_err();
        let planted: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| fs::read(path).ok().as_deref() == Some(b"not-ours".as_slice()))
            .collect();
        assert_eq!(planted.len(), 1, "{planted:?}");
        assert!(
            planted[0]
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .ends_with(".lock"),
            "{planted:?}"
        );
        assert_eq!(fs::read(&src).unwrap(), b"original-bytes");
        assert_eq!(fs::read(&dst).unwrap(), b"original-bytes");
    }

    /// The temporary name is the same rule as the lock. A different file at
    /// that path is not deleted when the copy drops.
    #[test]
    fn a_replaced_file_copy_temp_is_not_deleted() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                RELEASE_SWAP.with(|slot| slot.set(None));
            }
        }
        let _clear = Clear;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        fs::write(&src, b"original-bytes").unwrap();
        fs::hard_link(&src, &dst).unwrap();
        RELEASE_SWAP.with(|slot| slot.set(Some(plant_replaced_temp)));
        let _fail = CopyBytesFail::arm();
        let _err = copy_path_recursive(&src, &dst).unwrap_err();
        let planted: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| fs::read(path).ok().as_deref() == Some(b"not-ours".as_slice()))
            .collect();
        assert_eq!(planted.len(), 1, "{planted:?}");
        assert!(
            !planted[0]
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .ends_with(".lock"),
            "{planted:?}"
        );
    }

    /// The handle id cannot be read (a zero Windows id is the same `None`).
    /// Drop does not delete by path. A file planted on the lock name stays.
    /// The tests above still have a readable id that does not match the
    /// planted file, so they pass even if this branch deletes by path.
    #[test]
    fn a_file_copy_with_no_open_id_leaves_a_replaced_lock() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                RELEASE_SWAP.with(|slot| slot.set(None));
                OPEN_HANDLE_ID_HIDDEN.with(|slot| slot.set(false));
            }
        }
        let _clear = Clear;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        fs::write(&src, b"original-bytes").unwrap();
        fs::hard_link(&src, &dst).unwrap();
        OPEN_HANDLE_ID_HIDDEN.with(|slot| slot.set(true));
        RELEASE_SWAP.with(|slot| slot.set(Some(plant_replaced_lock)));
        let _fail = CopyBytesFail::arm();
        let _err = copy_path_recursive(&src, &dst).unwrap_err();
        let planted: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| fs::read(path).ok().as_deref() == Some(b"not-ours".as_slice()))
            .collect();
        assert_eq!(planted.len(), 1, "{planted:?}");
        assert!(
            planted[0]
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .ends_with(".lock"),
            "{planted:?}"
        );
    }

    fn count_file_copy_refresh(path: &Path) {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if name.contains("aifm-filecopy") && name.ends_with(".lock") {
            HEARTBEAT_COUNT.with(|slot| slot.set(slot.get() + 1));
        }
        watch_next_heartbeat(count_file_copy_refresh);
    }

    /// The refresh inside the write loop runs on the second chunk as well as
    /// the first. The forced refresh before the loop is not that call: a
    /// file of two chunks counts at least three, and removing the loop call
    /// leaves one.
    #[test]
    fn a_file_copy_refreshes_the_lock_on_a_later_chunk() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                HEARTBEAT_EVERY.with(|slot| slot.set(false));
                HEARTBEAT_COUNT.with(|slot| slot.set(0));
                clear_heartbeat_watch();
            }
        }
        let _clear = Clear;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        let mut bytes = vec![b'x'; 64 * 1024 + 1];
        bytes[0] = b'a';
        fs::write(&src, &bytes).unwrap();
        fs::hard_link(&src, &dst).unwrap();
        HEARTBEAT_EVERY.with(|slot| slot.set(true));
        HEARTBEAT_COUNT.with(|slot| slot.set(0));
        watch_next_heartbeat(count_file_copy_refresh);
        copy_path_recursive(&src, &dst).unwrap();
        let refreshes = HEARTBEAT_COUNT.with(|slot| slot.get());
        assert!(
            refreshes >= 3,
            "later chunks did not refresh the lock ({refreshes})"
        );
        assert_eq!(fs::read(&dst).unwrap(), bytes);
    }

    fn hide_file_copy_temp(path: &Path) {
        let _ = fs::remove_file(path);
    }

    /// The temp name is already gone. Removing the destination would leave
    /// neither the old file nor the copy.
    #[test]
    fn a_missing_temp_does_not_remove_the_destination() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                BEFORE_DEST_REMOVE.with(|slot| slot.set(None));
            }
        }
        let _clear = Clear;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        let bytes = b"original-bytes";
        fs::write(&src, bytes).unwrap();
        fs::hard_link(&src, &dst).unwrap();
        let _fail = RenameFails::times(2);
        BEFORE_DEST_REMOVE.with(|slot| slot.set(Some(hide_file_copy_temp)));
        let err = copy_path_recursive(&src, &dst).unwrap_err();
        assert!(err.contains("the temporary copy is gone"), "{err}");
        assert_eq!(fs::read(&dst).unwrap(), bytes);
        assert_eq!(fs::read(&src).unwrap(), bytes);
    }

    fn swap_temp_after_open(path: &Path) {
        plant_other_file(path);
    }

    /// The temp is still there when its presence is checked, then another
    /// file takes the name before the destination is deleted. The open
    /// handle's id is not that file, so the destination stays.
    #[test]
    fn a_temp_swapped_after_it_is_opened_does_not_remove_the_destination() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                AFTER_TEMP_OPEN.with(|slot| slot.set(None));
            }
        }
        let _clear = Clear;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        let bytes = b"original-bytes";
        fs::write(&src, bytes).unwrap();
        fs::hard_link(&src, &dst).unwrap();
        // The first rename is the one that would replace `dst` before this
        // gap. Failing it is what reaches the delete. The planted file must
        // not be renamed onto `dst` afterwards.
        let _fail = RenameFails::times(1);
        AFTER_TEMP_OPEN.with(|slot| slot.set(Some(swap_temp_after_open)));
        let err = copy_path_recursive(&src, &dst).unwrap_err();
        assert!(err.contains("the temporary copy is gone"), "{err}");
        assert_eq!(fs::read(&dst).unwrap(), bytes);
        assert_eq!(fs::read(&src).unwrap(), bytes);
        let planted: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| fs::read(path).ok().as_deref() == Some(b"not-ours".as_slice()))
            .collect();
        assert_eq!(planted.len(), 1, "{planted:?}");
    }

    fn swap_destination(path: &Path) {
        let aside = path.with_file_name("dest-aside");
        fs::rename(path, &aside).unwrap();
        fs::write(path, b"from-outside").unwrap();
    }

    /// The destination id matched, then another file took that name before
    /// the delete. The new file stays. The old bytes stay on the other name.
    #[test]
    fn a_destination_swapped_before_unlink_is_not_removed() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                BEFORE_DEST_UNLINK.with(|slot| slot.set(None));
            }
        }
        let _clear = Clear;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        let bytes = b"original-bytes";
        fs::write(&src, bytes).unwrap();
        fs::hard_link(&src, &dst).unwrap();
        let _fail = RenameFails::times(1);
        BEFORE_DEST_UNLINK.with(|slot| slot.set(Some(swap_destination)));
        let err = copy_path_recursive(&src, &dst).unwrap_err();
        assert!(err.contains("the destination changed"), "{err}");
        assert_eq!(fs::read(&dst).unwrap(), b"from-outside");
        assert_eq!(fs::read(&src).unwrap(), bytes);
        assert_eq!(fs::read(tmp.path().join("dest-aside")).unwrap(), bytes);
    }

    fn hide_destination_id(path: &Path) {
        let _ = path;
        HIDE_ENTRY_KEYS.with(|slot| slot.set(true));
    }

    /// No file id on the destination. The temp id was already checked, so
    /// this is the destination branch: a missing id is not a match, and the
    /// fallback does not delete the name. A Windows file id of all zeros is
    /// the same missing id.
    #[test]
    fn a_destination_with_no_file_id_is_not_removed() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                BEFORE_DEST_IDENTITY.with(|slot| slot.set(None));
                HIDE_ENTRY_KEYS.with(|slot| slot.set(false));
            }
        }
        let _clear = Clear;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        let bytes = b"original-bytes";
        fs::write(&src, bytes).unwrap();
        fs::hard_link(&src, &dst).unwrap();
        let _fail = RenameFails::times(1);
        BEFORE_DEST_IDENTITY.with(|slot| slot.set(Some(hide_destination_id)));
        let err = copy_path_recursive(&src, &dst).unwrap_err();
        assert!(err.contains("the destination changed"), "{err}");
        assert_eq!(fs::read(&dst).unwrap(), bytes);
        assert_eq!(fs::read(&src).unwrap(), bytes);
    }

    /// The file-copy lock is refreshed on the open handle while the bytes
    /// are written. A stale mtime is what lets another computer move the temp.
    #[test]
    fn a_file_copy_refreshes_its_lock_while_writing() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                clear_heartbeat_watch();
            }
        }
        let _clear = Clear;
        std::thread_local! {
            static SAW_LOCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        fn saw(path: &Path) {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            SAW_LOCK.with(|slot| {
                slot.set(name.contains("aifm-filecopy") && name.ends_with(".lock"));
            });
        }
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        fs::write(&src, b"original-bytes").unwrap();
        fs::hard_link(&src, &dst).unwrap();
        watch_next_heartbeat(saw);
        copy_path_recursive(&src, &dst).unwrap();
        assert!(
            SAW_LOCK.with(|slot| slot.get()),
            "the file-copy lock was not refreshed"
        );
        assert_eq!(fs::read(&src).unwrap(), b"original-bytes");
        assert_eq!(fs::read(&dst).unwrap(), b"original-bytes");
    }

    /// `rename` of the temp runs while the handle that wrote the bytes is
    /// still open. Closing it first drops that inode if the name is taken.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_file_copy_renames_while_its_handle_is_open() {
        use std::os::unix::fs::MetadataExt;
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                BEFORE_RENAME.with(|slot| slot.set(None));
            }
        }
        let _clear = Clear;
        std::thread_local! {
            static HANDLE_OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        fn see(path: &Path) {
            let Ok(meta) = fs::metadata(path) else {
                return;
            };
            let dev = meta.dev();
            let ino = meta.ino();
            let Ok(dir) = fs::read_dir("/proc/self/fd") else {
                return;
            };
            for entry in dir.flatten() {
                let Ok(file) = fs::File::open(entry.path()) else {
                    continue;
                };
                let Ok(live) = file.metadata() else {
                    continue;
                };
                if live.dev() == dev && live.ino() == ino {
                    HANDLE_OPEN.with(|slot| slot.set(true));
                    return;
                }
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        fs::write(&src, b"original-bytes").unwrap();
        fs::hard_link(&src, &dst).unwrap();
        BEFORE_RENAME.with(|slot| slot.set(Some(see)));
        copy_path_recursive(&src, &dst).unwrap();
        assert!(
            HANDLE_OPEN.with(|slot| slot.get()),
            "rename ran after the copy handle was closed"
        );
    }

    /// The parent path is stored whole. A colon in it is not an OS sentence.
    #[test]
    fn a_create_failure_keeps_a_colon_inside_the_parent_path() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("note.txt");
        fs::write(&src, b"bytes").unwrap();
        let blocked = tmp.path().join("blocked: side");
        fs::write(&blocked, b"x").unwrap();
        let err = copy_path_recursive(&src, &blocked.join("child.txt")).unwrap_err();
        let (path, os) = err.failed_create().expect("create failure lost its parts");
        // Windows `dunce::canonicalize` keeps the `\\?\` prefix when a
        // component contains `:`. The stored path is that resolved parent.
        // The name is what a split on `: ` would cut off.
        let name = blocked.file_name().unwrap().to_string_lossy();
        assert!(path.ends_with(name.as_ref()), "{path}");
        assert!(path.contains(": "), "{path}");
        assert!(!os.is_empty(), "{err}");
        assert!(!path.contains(os), "{path} / {os}");
    }

    /// `link/gone/../../sibling` is the folder beside the link target.
    /// Creating the unresolved parent first leaves `gone` inside the target.
    #[cfg(unix)]
    #[test]
    fn a_file_copy_creates_the_resolved_parent() {
        let tmp = tempfile::tempdir().unwrap();
        let secret = tmp.path().join("vault").join("secret");
        fs::create_dir_all(&secret).unwrap();
        fs::write(secret.join("keep.txt"), b"keep").unwrap();
        let other = tmp.path().join("other");
        fs::create_dir(&other).unwrap();
        std::os::unix::fs::symlink(&secret, other.join("link")).unwrap();
        let src = tmp.path().join("note.txt");
        fs::write(&src, b"new").unwrap();
        let dest = other
            .join("link")
            .join("gone")
            .join("..")
            .join("..")
            .join("sibling")
            .join("note.txt");
        copy_path_recursive(&src, &dest).unwrap();
        let landed = tmp.path().join("vault").join("sibling").join("note.txt");
        assert_eq!(fs::read(&landed).unwrap(), b"new");
        assert!(
            !secret.join("gone").exists(),
            "create_dir_all walked into the link target"
        );
        assert!(!other.join("sibling").exists());
        assert_eq!(fs::read(secret.join("keep.txt")).unwrap(), b"keep");
    }

    /// A folder link `self → .` or `up → ..` is copied as that link.
    /// A folder overwrite merge moves those links the same way, and a name
    /// only the destination had stays.
    #[cfg(unix)]
    #[test]
    fn a_copied_or_moved_folder_keeps_links_to_dot_and_dotdot() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("note.txt"), b"keep").unwrap();
        std::os::unix::fs::symlink(".", src.join("self")).unwrap();
        std::os::unix::fs::symlink("..", src.join("up")).unwrap();
        let _limit = CopyDepthLimit::set(12);

        let copied = tmp.path().join("copied");
        copy_path_recursive(&src, &copied).unwrap();
        assert!(copied.join("note.txt").is_file());
        assert_eq!(fs::read(copied.join("note.txt")).unwrap(), b"keep");
        assert_eq!(fs::read_link(copied.join("self")).unwrap(), Path::new("."));
        assert_eq!(fs::read_link(copied.join("up")).unwrap(), Path::new(".."));
        assert!(fs::symlink_metadata(copied.join("self"))
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read(src.join("note.txt")).unwrap(), b"keep");

        let moved = tmp.path().join("moved");
        fs::create_dir(&moved).unwrap();
        fs::write(moved.join("blocker.txt"), b"block").unwrap();
        let mut book = crate::conflict_auto::Book::default();
        merge_folder_overwrite(&src, &moved, true, &mut book).unwrap();
        assert!(!src.exists(), "the folder merge left the source");
        assert_eq!(fs::read(moved.join("note.txt")).unwrap(), b"keep");
        assert_eq!(fs::read_link(moved.join("self")).unwrap(), Path::new("."));
        assert_eq!(fs::read_link(moved.join("up")).unwrap(), Path::new(".."));
        assert!(fs::symlink_metadata(moved.join("self"))
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read(moved.join("blocker.txt")).unwrap(), b"block");
    }

    /// A copy that fails after the destination folder exists leaves that folder
    /// and the files already written, and does not change the source.
    #[cfg(unix)]
    #[test]
    fn a_copy_that_fails_midway_keeps_the_partial_destination() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        fs::create_dir(&src).unwrap();
        let blocked = src.join("secret.txt");
        fs::write(&blocked, b"hide").unwrap();
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&blocked).unwrap().permissions();
        perms.set_mode(0o000);
        fs::set_permissions(&blocked, perms.clone()).unwrap();
        let err = copy_path_recursive(&src, &dst);
        perms.set_mode(0o644);
        fs::set_permissions(&blocked, perms).unwrap();
        assert!(err.is_err(), "the unreadable file was copied");
        assert!(dst.is_dir(), "the destination folder was rolled back");
        assert!(!dst.join("secret.txt").exists());
        assert_eq!(fs::read(&blocked).unwrap(), b"hide");
    }

    #[cfg(unix)]
    struct ClearDirRename;

    #[cfg(unix)]
    impl Drop for ClearDirRename {
        fn drop(&mut self) {
            clear_directory_rename_hook();
        }
    }

    #[cfg(unix)]
    struct RestoreMode<'a> {
        path: &'a Path,
        mode: u32,
    }

    #[cfg(unix)]
    impl Drop for RestoreMode<'_> {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(meta) = fs::symlink_metadata(self.path) {
                let mut perms = meta.permissions();
                perms.set_mode(self.mode);
                let _ = fs::set_permissions(self.path, perms);
            }
        }
    }

    fn plant_link_lock(
        dir: &Path,
        name: &str,
        host: Option<&str>,
        machine: Option<&str>,
        boot: Option<&str>,
        pidns: Option<&str>,
        age_secs: u64,
    ) {
        let mut body = String::from("aifmv1\n");
        if let Some(host) = host {
            body.push_str(&format!("aifm-host:{host}\n"));
        }
        if let Some(machine) = machine {
            body.push_str(&format!("aifm-mid:{machine}\n"));
        }
        if let Some(boot) = boot {
            body.push_str(&format!("aifm-boot:{boot}\n"));
        }
        if let Some(pidns) = pidns {
            body.push_str(&format!("aifm-pidns:{pidns}\n"));
        }
        let lock = dir.join(format!("{name}.lock"));
        fs::write(&lock, body).unwrap();
        let when = SystemTime::now()
            .checked_sub(std::time::Duration::from_secs(age_secs))
            .unwrap();
        fs::File::options()
            .write(true)
            .open(&lock)
            .unwrap()
            .set_modified(when)
            .unwrap();
    }

    fn dead_pid() -> u32 {
        let mut pid = 300_000u32;
        while pid > 100_000 && !link_copy_pid_is_dead(pid) {
            pid -= 1;
        }
        assert!(link_copy_pid_is_dead(pid), "no unused pid");
        pid
    }

    /// A live pid on this computer is kept even after the lock's mtime has
    /// sat still for a day of this process's clock.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_live_link_copy_lock_is_not_reclaimed() {
        let tmp = tempfile::tempdir().unwrap();
        let host = local_link_host().expect("this computer has a name");
        let id = local_machine_id().expect("this computer has a machine id");
        let boot = local_boot_token().expect("this computer has a boot id");
        let pidns = local_pid_namespace();
        let pid = std::process::id();
        let name = format!(".notes.txt.aifm-linkcopy-aifmv1-{pid}-1-0");
        fs::write(tmp.path().join(&name), b"busy").unwrap();
        plant_link_lock(
            tmp.path(),
            &name,
            Some(&host),
            Some(&id),
            Some(&boot),
            pidns.as_deref(),
            24 * 60 * 60 + 5,
        );
        let lock = tmp.path().join(format!("{name}.lock"));
        let report = reclaim_link_copies_in(tmp.path());
        assert!(report.restored.is_empty(), "{report:?}");
        assert!(
            !lock_watch_contains(&lock),
            "a live local pid entered the watch"
        );
        rewind_lock_watch(&lock, std::time::Duration::from_secs(24 * 60 * 60 + 5));
        let report = reclaim_link_copies_in(tmp.path());
        assert!(report.restored.is_empty(), "{report:?}");
        assert!(
            !lock_watch_contains(&lock),
            "a live local pid entered the watch"
        );
        assert_eq!(fs::read(tmp.path().join(&name)).unwrap(), b"busy");
        assert!(lock.is_file());
    }

    /// A cloned VM that shares the machine id, host, and boot time is still
    /// another computer when the folder is not a local fixed drive. A missing
    /// pid there is not a dead process, so the reservation is not reclaimed.
    #[test]
    fn a_cloned_vm_on_a_shared_folder_is_not_reclaimed_by_a_missing_pid() {
        let cloned = pid_claim(VolumeKind::Other, Some(10), SeenStart::Gone);
        assert_eq!(cloned, PidClaim::Remote);
        assert_ne!(cloned, PidClaim::Dead);
        assert_eq!(
            pid_claim(VolumeKind::Other, Some(10), SeenStart::At(10)),
            PidClaim::Remote
        );
        assert_eq!(
            pid_claim(VolumeKind::Fixed, Some(10), SeenStart::At(11)),
            PidClaim::Remote
        );
        assert_eq!(
            pid_claim(VolumeKind::Fixed, Some(10), SeenStart::At(10)),
            PidClaim::Alive
        );
        assert_eq!(
            pid_claim(VolumeKind::Fixed, Some(10), SeenStart::Gone),
            PidClaim::Dead
        );
        assert_eq!(
            pid_claim(VolumeKind::Fixed, None, SeenStart::Unreadable),
            PidClaim::Alive
        );
    }

    /// Drive roots, `\\?\` paths, UNC shares, and a mount folder. The mount
    /// string is what `GetVolumePathNameW` would return. Without it a mount
    /// folder falls back to the drive letter.
    #[test]
    fn windows_volume_roots_keep_a_mount_and_strip_verbatim_prefixes() {
        assert_eq!(
            windows_volume_root_text(r"C:\", None).as_deref(),
            Some(r"C:\")
        );
        assert_eq!(
            windows_volume_root_text(r"C:\Mount\file.txt", None).as_deref(),
            Some(r"C:\")
        );
        assert_eq!(
            windows_volume_root_text(r"\\?\C:\foo", None).as_deref(),
            Some(r"C:\")
        );
        assert_eq!(
            windows_volume_root_text(r"\\?\UNC\srv\share\a", None).as_deref(),
            Some(r"\\srv\share\")
        );
        assert_eq!(
            windows_volume_root_text(r"\\srv\share\a", None).as_deref(),
            Some(r"\\srv\share\")
        );
        assert_eq!(
            windows_volume_root_text(r"C:\Mount\file.txt", Some(r"C:\Mount\")).as_deref(),
            Some(r"C:\Mount\")
        );
        assert_eq!(
            windows_volume_root_text(r"\\?\C:\Mount\file.txt", Some(r"\\?\C:\Mount")).as_deref(),
            Some(r"C:\Mount\")
        );
        assert_eq!(windows_volume_root_text(r"\\srv", None), None);
        assert_eq!(windows_volume_root_text(r"\\?\UNC\srv", None), None);
        assert_eq!(windows_volume_root_text("relative", None), None);
    }

    /// A failed `GetVolumePathNameW` is not the drive letter. That letter
    /// would be Fixed. `None` is Other, and the pid is not used.
    #[test]
    fn a_missing_volume_path_is_not_the_drive_letter() {
        assert_eq!(volume_root_or_other(r"C:\Mount\file.txt", None), None);
        assert_eq!(volume_root_or_other(r"C:\Mount\file.txt", Some("")), None);
        assert_eq!(
            volume_root_or_other(r"C:\Mount\file.txt", Some(r"C:\Mount\")).as_deref(),
            Some(r"C:\Mount\")
        );
    }

    /// Not a drive letter and not a UNC share: the volume API is not called,
    /// even when it would answer `C:\` and that root would be Fixed. A drive
    /// or UNC still keeps its mount folder, and `\\?\` is still stripped. A
    /// failed answer is not the drive letter.
    #[test]
    fn a_path_that_is_not_a_drive_or_unc_is_not_queried() {
        let mut calls = 0;
        let relative = volume_root_if_drive_or_unc("notes.txt", || {
            calls += 1;
            Some(r"C:\".to_string())
        });
        assert_eq!(calls, 0, "a relative path was sent to the volume API");
        assert!(relative.is_none(), "a relative path was not Other");
        let nested = volume_root_if_drive_or_unc(r"dir\notes.txt", || {
            calls += 1;
            Some(r"C:\".to_string())
        });
        assert_eq!(calls, 0);
        assert!(nested.is_none());
        let bare = volume_root_if_drive_or_unc(r"\\srv", || {
            calls += 1;
            Some(r"C:\".to_string())
        });
        assert_eq!(calls, 0);
        assert!(bare.is_none());
        let guid = volume_root_if_drive_or_unc(r"\\?\Volume{guid}\file", || {
            calls += 1;
            Some(r"C:\".to_string())
        });
        assert_eq!(calls, 0);
        assert!(guid.is_none());

        assert_eq!(
            volume_root_if_drive_or_unc(r"C:\Mount\file.txt", || {
                calls += 1;
                Some(r"C:\Mount\".to_string())
            })
            .as_deref(),
            Some(r"C:\Mount\")
        );
        assert_eq!(calls, 1, "a drive path did not ask for its mount");
        assert_eq!(
            volume_root_if_drive_or_unc(r"\\?\C:\Mount\file.txt", || {
                Some(r"\\?\C:\Mount".to_string())
            })
            .as_deref(),
            Some(r"C:\Mount\")
        );
        assert_eq!(
            volume_root_if_drive_or_unc(r"\\?\UNC\srv\share\a", || {
                Some(r"\\srv\share\".to_string())
            })
            .as_deref(),
            Some(r"\\srv\share\")
        );
        assert_eq!(
            volume_root_if_drive_or_unc(r"\\srv\share\a", || Some(r"\\srv\share\".to_string()))
                .as_deref(),
            Some(r"\\srv\share\")
        );
        assert!(volume_root_if_drive_or_unc(r"C:\Mount\file.txt", || None).is_none());
    }

    /// `\\.\C:\` and `\\?\GLOBALROOT\...` are device paths, not a drive letter
    /// and not a UNC share. The volume API is not called, so they stay Other
    /// and the pid is not used. `\\?\unc` in any case, and `//server/share`,
    /// are UNC and still ask for the mount.
    #[test]
    fn a_dos_device_path_is_other_and_unc_spelling_is_queried() {
        let mut calls = 0;
        for path in [
            r"\\.\C:\foo",
            r"\\.\C:",
            r"\\?\GLOBALROOT\Device\HarddiskVolume1\foo",
        ] {
            let got = volume_root_if_drive_or_unc(path, || {
                calls += 1;
                Some(r"C:\".to_string())
            });
            assert!(got.is_none(), "{path} was not Other");
        }
        assert_eq!(calls, 0, "a device path was sent to the volume API");
        assert_eq!(
            volume_root_if_drive_or_unc(r"\\?\unc\srv\share\a", || {
                calls += 1;
                Some(r"\\srv\share\".to_string())
            })
            .as_deref(),
            Some(r"\\srv\share\")
        );
        assert_eq!(
            volume_root_if_drive_or_unc(r"\\?\Unc\srv\share\a", || {
                calls += 1;
                Some(r"\\srv\share\".to_string())
            })
            .as_deref(),
            Some(r"\\srv\share\")
        );
        assert_eq!(
            volume_root_if_drive_or_unc("//srv/share/a", || {
                calls += 1;
                Some(r"\\srv\share\".to_string())
            })
            .as_deref(),
            Some(r"\\srv\share\")
        );
        assert_eq!(calls, 3, "a UNC spelling was not sent to the volume API");
    }

    /// `\\.\UNC` is the same share as `\\?\UNC`, in any case, including a
    /// slash spelling. The volume API is called. `\\.\C:\` and
    /// `\\?\GLOBALROOT\...` are still device paths and stay Other.
    #[test]
    fn a_device_unc_is_queried_and_other_device_paths_stay_other() {
        let mut calls = 0;
        for path in [
            r"\\.\UNC\srv\share\a",
            r"\\.\unc\srv\share\a",
            r"\\.\Unc\srv\share\a",
            "//./unc/srv/share/a",
        ] {
            let got = volume_root_if_drive_or_unc(path, || {
                calls += 1;
                Some(r"\\srv\share\".to_string())
            });
            assert_eq!(got.as_deref(), Some(r"\\srv\share\"), "{path}");
        }
        assert_eq!(calls, 4, "a device UNC was not sent to the volume API");
        for path in [r"\\.\C:\foo", r"\\?\GLOBALROOT\Device\HarddiskVolume1\foo"] {
            let got = volume_root_if_drive_or_unc(path, || {
                calls += 1;
                Some(r"C:\".to_string())
            });
            assert!(got.is_none(), "{path} was not Other");
        }
        assert_eq!(calls, 4, "a device path was sent to the volume API");
    }

    /// A colon in the server name is not a UNC share. `\\.\UNC\C:\foo` and
    /// `\\?\UNC\C:\foo` stay Other in any case, so the volume API is not
    /// called. A normal `\\.\UNC\srv\share` is still that share.
    #[test]
    fn a_unc_server_with_a_colon_stays_other() {
        let mut calls = 0;
        for path in [
            r"\\.\UNC\C:\foo",
            r"\\.\unc\C:\foo",
            r"\\.\Unc\c:\foo",
            r"\\?\UNC\C:\foo",
            r"\\?\unc\C:\foo",
            r"\\?\Unc\D:\bar",
            "//./UNC/C:/foo",
            "//?/unc/C:/foo",
        ] {
            let got = volume_root_if_drive_or_unc(path, || {
                calls += 1;
                Some(r"C:\".to_string())
            });
            assert!(got.is_none(), "{path} was not Other");
        }
        assert_eq!(calls, 0, "a colon server was sent to the volume API");
        assert_eq!(
            volume_root_if_drive_or_unc(r"\\.\UNC\srv\share", || {
                calls += 1;
                Some(r"\\srv\share\".to_string())
            })
            .as_deref(),
            Some(r"\\srv\share\")
        );
        assert_eq!(calls, 1, "a device UNC share was not queried");
        assert_eq!(
            volume_root_if_drive_or_unc(r"\\srv\C:\foo", || {
                calls += 1;
                Some(r"\\srv\C:\".to_string())
            })
            .as_deref(),
            Some(r"\\srv\C:\")
        );
        assert_eq!(calls, 2, "a colon in the share name was not queried");
    }

    /// 1024 is too small, so the read is tried once at 32768. A second
    /// failure is `None`. Any other first failure is not retried.
    #[test]
    fn volume_path_retries_once_when_the_buffer_is_too_small() {
        assert_eq!(VOLUME_PATH_CAP, 1024);
        assert_eq!(VOLUME_PATH_RETRY_CAP, 32 * 1024);
        let mut caps = Vec::new();
        let mounted = volume_path_with(|cap| {
            caps.push(cap);
            if cap == 1024 {
                (None, true)
            } else {
                (Some(r"C:\Mount\".to_string()), false)
            }
        });
        assert_eq!(caps, [1024, 32 * 1024]);
        assert_eq!(mounted.as_deref(), Some(r"C:\Mount\"));

        let mut second = 0;
        let failed = volume_path_with(|cap| {
            second += 1;
            assert!(second <= 2, "retried more than once");
            assert_eq!(cap, if second == 1 { 1024 } else { 32 * 1024 });
            (None, true)
        });
        assert_eq!(second, 2);
        assert!(failed.is_none());

        let mut other = 0;
        let skipped = volume_path_with(|cap| {
            other += 1;
            assert_eq!(cap, 1024);
            (None, false)
        });
        assert_eq!(other, 1);
        assert!(skipped.is_none());
    }

    /// A dead pid on this computer is reclaimed at once. An older unmarked
    /// name is reported and not moved.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_dead_link_copy_lock_is_reclaimed_and_a_user_file_is_not() {
        let tmp = tempfile::tempdir().unwrap();
        let host = local_link_host().expect("this computer has a name");
        let id = local_machine_id().expect("this computer has a machine id");
        let boot = local_boot_token().expect("this computer has a boot id");
        let pidns = local_pid_namespace();
        let pid = dead_pid();
        let name = format!(".notes.txt.aifm-linkcopy-aifmv1-{pid}-1-0");
        fs::write(tmp.path().join(&name), b"left").unwrap();
        plant_link_lock(
            tmp.path(),
            &name,
            Some(&host),
            Some(&id),
            Some(&boot),
            pidns.as_deref(),
            0,
        );
        fs::write(tmp.path().join(".backup.aifm-linkcopy-2024"), b"mine").unwrap();
        let report = reclaim_link_copies_in(tmp.path());
        assert_eq!(report.restored, vec!["notes.txt".to_string()]);
        assert_eq!(fs::read(tmp.path().join("notes.txt")).unwrap(), b"left");
        assert!(!tmp.path().join(&name).exists());
        assert!(!tmp.path().join(format!("{name}.lock")).exists());
        assert_eq!(
            fs::read(tmp.path().join(".backup.aifm-linkcopy-2024")).unwrap(),
            b"mine"
        );
        assert_eq!(
            report.legacy,
            vec![".backup.aifm-linkcopy-2024".to_string()]
        );
    }

    /// An older lock body has only the host name, or only the machine id.
    /// A dead pid in either is ignored while the lock is young. Both names
    /// have to match before the pid counts. A copied machine id with a
    /// different host name stays too.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn an_older_lock_body_is_not_judged_by_pid() {
        let tmp = tempfile::tempdir().unwrap();
        let host = local_link_host().expect("this computer has a name");
        let id = local_machine_id().expect("this computer has a machine id");
        let pid = dead_pid();
        let host_only = format!(".host.txt.aifm-linkcopy-aifmv1-{pid}-1-0");
        let id_only = format!(".id.txt.aifm-linkcopy-aifmv1-{pid}-1-1");
        let copied = format!(".copied.txt.aifm-linkcopy-aifmv1-{pid}-1-2");
        fs::write(tmp.path().join(&host_only), b"stay-host").unwrap();
        fs::write(tmp.path().join(&id_only), b"stay-id").unwrap();
        fs::write(tmp.path().join(&copied), b"stay-copy").unwrap();
        plant_link_lock(tmp.path(), &host_only, Some(&host), None, None, None, 0);
        plant_link_lock(tmp.path(), &id_only, None, Some(&id), None, None, 0);
        plant_link_lock(
            tmp.path(),
            &copied,
            Some("other-computer"),
            Some(&id),
            None,
            None,
            0,
        );
        let report = reclaim_link_copies_in(tmp.path());
        assert!(report.restored.is_empty(), "{report:?}");
        assert_eq!(fs::read(tmp.path().join(&host_only)).unwrap(), b"stay-host");
        assert_eq!(fs::read(tmp.path().join(&id_only)).unwrap(), b"stay-id");
        assert_eq!(fs::read(tmp.path().join(&copied)).unwrap(), b"stay-copy");
    }

    /// A lock that has the machine id and the host name, but not this boot or
    /// this pid namespace, is an older body or another namespace. A dead pid
    /// does not reclaim it while it is young.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_different_boot_or_pid_namespace_is_not_this_machine() {
        let tmp = tempfile::tempdir().unwrap();
        let host = local_link_host().expect("this computer has a name");
        let id = local_machine_id().expect("this computer has a machine id");
        let boot = local_boot_token().expect("this computer has a boot id");
        let pidns = local_pid_namespace();
        let pid = dead_pid();
        let old_body = format!(".old.txt.aifm-linkcopy-aifmv1-{pid}-1-0");
        let other_boot = format!(".boot.txt.aifm-linkcopy-aifmv1-{pid}-1-1");
        fs::write(tmp.path().join(&old_body), b"stay-old").unwrap();
        fs::write(tmp.path().join(&other_boot), b"stay-boot").unwrap();
        plant_link_lock(tmp.path(), &old_body, Some(&host), Some(&id), None, None, 0);
        plant_link_lock(
            tmp.path(),
            &other_boot,
            Some(&host),
            Some(&id),
            Some("other-boot"),
            pidns.as_deref(),
            0,
        );
        if let Some(ns) = pidns.as_deref() {
            let other_ns = format!(".ns.txt.aifm-linkcopy-aifmv1-{pid}-1-2");
            fs::write(tmp.path().join(&other_ns), b"stay-ns").unwrap();
            plant_link_lock(
                tmp.path(),
                &other_ns,
                Some(&host),
                Some(&id),
                Some(&boot),
                Some("not-this-namespace"),
                0,
            );
            let _ = ns;
        }
        let report = reclaim_link_copies_in(tmp.path());
        assert!(report.restored.is_empty(), "{report:?}");
        assert_eq!(fs::read(tmp.path().join(&old_body)).unwrap(), b"stay-old");
        assert_eq!(
            fs::read(tmp.path().join(&other_boot)).unwrap(),
            b"stay-boot"
        );
        let ns_file = tmp
            .path()
            .join(format!(".ns.txt.aifm-linkcopy-aifmv1-{pid}-1-2"));
        if ns_file.exists() {
            assert_eq!(fs::read(&ns_file).unwrap(), b"stay-ns");
        }
    }

    /// A matching host name without a machine id is not this computer. A dead
    /// pid in that lock is ignored, even when the lock is young.
    #[test]
    fn a_hostname_without_a_machine_id_is_not_this_computer() {
        let tmp = tempfile::tempdir().unwrap();
        let host = local_link_host().expect("this computer has a name");
        let pid = dead_pid();
        let name = format!(".notes.txt.aifm-linkcopy-aifmv1-{pid}-1-0");
        fs::write(tmp.path().join(&name), b"stay").unwrap();
        plant_link_lock(tmp.path(), &name, Some(&host), None, None, None, 0);
        let report = reclaim_link_copies_in(tmp.path());
        assert!(report.restored.is_empty(), "{report:?}");
        assert_eq!(fs::read(tmp.path().join(&name)).unwrap(), b"stay");
        assert!(tmp.path().join(format!("{name}.lock")).is_file());
    }

    /// Another computer's pid is ignored. The first look never reclaims, even
    /// when the wall-clock mtime is already a day old. The same mtime is old
    /// only after it has sat still for a day of this process's clock.
    #[test]
    fn another_hosts_lock_is_judged_by_age_not_by_pid() {
        let tmp = tempfile::tempdir().unwrap();
        let dead = dead_pid();
        let young = format!(".young.txt.aifm-linkcopy-aifmv1-{dead}-1-0");
        fs::write(tmp.path().join(&young), b"stay").unwrap();
        plant_link_lock(
            tmp.path(),
            &young,
            Some("other-computer"),
            Some("other-machine"),
            Some("other-boot"),
            Some("other-pidns"),
            0,
        );
        let old = format!(".old.txt.aifm-linkcopy-aifmv1-{}-1-0", std::process::id());
        fs::write(tmp.path().join(&old), b"old").unwrap();
        plant_link_lock(
            tmp.path(),
            &old,
            Some("other-computer"),
            Some("other-machine"),
            Some("other-boot"),
            Some("other-pidns"),
            24 * 60 * 60 + 5,
        );
        let report = reclaim_link_copies_in(tmp.path());
        assert!(report.restored.is_empty(), "{report:?}");
        assert_eq!(fs::read(tmp.path().join(&young)).unwrap(), b"stay");
        assert_eq!(fs::read(tmp.path().join(&old)).unwrap(), b"old");
        let old_lock = tmp.path().join(format!("{old}.lock"));
        rewind_lock_watch(&old_lock, std::time::Duration::from_secs(24 * 60 * 60 + 5));
        let report = reclaim_link_copies_in(tmp.path());
        assert_eq!(fs::read(tmp.path().join(&young)).unwrap(), b"stay");
        assert!(tmp.path().join(format!("{young}.lock")).is_file());
        assert_eq!(report.restored, vec!["old.txt".to_string()]);
        assert_eq!(fs::read(tmp.path().join("old.txt")).unwrap(), b"old");
        assert!(!lock_watch_contains(&old_lock));
    }

    /// A missing lock is dropped before a live one. Extra room comes from the
    /// newest observations, so the oldest one stays. Dropping an entry does
    /// not mark it stale.
    #[test]
    fn the_lock_watch_drops_gone_locks_and_stops_growing() {
        use std::time::Instant;
        let tmp = tempfile::tempdir().unwrap();
        let gone = tmp.path().join("gone.lock");
        let live = tmp.path().join("live.lock");
        fs::write(&live, b"live").unwrap();
        let start = Instant::now();
        let mut watch = std::collections::HashMap::new();
        watch.insert(
            gone.clone(),
            LockSeen {
                mtime: SystemTime::UNIX_EPOCH,
                since: start,
            },
        );
        watch.insert(
            live.clone(),
            LockSeen {
                mtime: SystemTime::UNIX_EPOCH,
                since: start + std::time::Duration::from_secs(1),
            },
        );
        trim_lock_watch(&mut watch, 1);
        assert!(watch.contains_key(&live));
        assert!(!watch.contains_key(&gone));
        for n in 0..6 {
            let path = tmp.path().join(format!("keep-{n}.lock"));
            fs::write(&path, b"x").unwrap();
            watch.insert(
                path,
                LockSeen {
                    mtime: SystemTime::UNIX_EPOCH,
                    since: start + std::time::Duration::from_secs(10 + n),
                },
            );
        }
        trim_lock_watch(&mut watch, 4);
        assert_eq!(watch.len(), 4);
        assert!(watch.contains_key(&live));
        assert!(!watch.contains_key(&tmp.path().join("keep-5.lock")));
        assert!(!lock_mtime_held_still(&tmp.path().join("keep-5.lock")));
    }

    /// The cap is applied by `lock_mtime_held_still`, not only by calling
    /// `trim_lock_watch` on a private map. The oldest observation stays and
    /// can still go stale. The one that did not fit is not stale.
    #[test]
    fn the_live_lock_watch_keeps_the_oldest_when_the_cap_is_full() {
        let _hold = watch_gate();
        let saved = {
            let mut watch = lock_watch();
            std::mem::take(&mut *watch)
        };
        struct PutBack(std::collections::HashMap<PathBuf, LockSeen>);
        impl Drop for PutBack {
            fn drop(&mut self) {
                *lock_watch() = std::mem::take(&mut self.0);
            }
        }
        let _saved = PutBack(saved);
        let tmp = tempfile::tempdir().unwrap();
        let anchor = tmp.path().join("anchor.lock");
        fs::write(&anchor, b"old").unwrap();
        assert!(!lock_mtime_held_still(&anchor));
        rewind_lock_watch(
            &anchor,
            std::time::Duration::from_secs(LINK_COPY_STALE_AFTER + 5),
        );
        for n in 0..LOCK_WATCH_CAP {
            let path = tmp.path().join(format!("new-{n}.lock"));
            fs::write(&path, b"n").unwrap();
            assert!(!lock_mtime_held_still(&path), "{n}");
        }
        let dropped = tmp.path().join(format!("new-{}.lock", LOCK_WATCH_CAP - 1));
        assert!(!lock_watch_contains(&dropped), "the newest lock was kept");
        assert!(lock_watch_contains(&anchor));
        assert!(lock_mtime_held_still(&anchor));
        assert!(lock_watch().len() <= LOCK_WATCH_CAP);
        assert!(!lock_mtime_held_still(&dropped));
        assert!(lock_watch_contains(&anchor));
        assert!(lock_mtime_held_still(&anchor));
    }

    /// `EPERM` means the process is there and we may not signal it.
    #[cfg(unix)]
    #[test]
    fn eperm_means_the_process_is_alive() {
        assert_eq!(
            pid_liveness_from_kill(-1, Some(libc::EPERM)),
            PidLiveness::Alive
        );
        assert_eq!(
            pid_liveness_from_kill(-1, Some(libc::ESRCH)),
            PidLiveness::Dead
        );
        assert_eq!(pid_liveness_from_kill(0, None), PidLiveness::Alive);
    }

    /// `create_new` does not truncate a name that is already there.
    #[test]
    fn claiming_a_link_copy_does_not_truncate_an_existing_name() {
        let _clock = ClockGuard;
        let tmp = tempfile::tempdir().unwrap();
        set_link_copy_secs(Some(1_700_000_000));
        let pid = std::process::id();
        let taken = format!(".link.txt.aifm-linkcopy-aifmv1-{pid}-1700000000-0");
        fs::write(tmp.path().join(&taken), b"user-bytes").unwrap();
        let real = tmp.path().join("real.txt");
        let link = tmp.path().join("link.txt");
        let src = tmp.path().join("src.txt");
        fs::write(&real, b"keep-target").unwrap();
        fs::write(&src, b"new-bytes").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, &link).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(&real, &link).unwrap();
        copy_path_recursive(&src, &link).unwrap();
        assert_eq!(fs::read(tmp.path().join(&taken)).unwrap(), b"user-bytes");
        assert_eq!(fs::read(&real).unwrap(), b"keep-target");
        assert_eq!(fs::read(&link).unwrap(), b"new-bytes");
    }

    /// The lock is created with `create_new`, so an existing lock is not truncated.
    #[test]
    fn claiming_a_link_copy_does_not_truncate_an_existing_lock() {
        let _clock = ClockGuard;
        let tmp = tempfile::tempdir().unwrap();
        set_link_copy_secs(Some(1_700_000_000));
        let pid = std::process::id();
        let lock = format!(".link.txt.aifm-linkcopy-aifmv1-{pid}-1700000000-0.lock");
        fs::write(tmp.path().join(&lock), b"keep-lock").unwrap();
        let real = tmp.path().join("real.txt");
        let link = tmp.path().join("link.txt");
        let src = tmp.path().join("src.txt");
        fs::write(&real, b"keep-target").unwrap();
        fs::write(&src, b"new-bytes").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&real, &link).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(&real, &link).unwrap();
        copy_path_recursive(&src, &link).unwrap();
        assert_eq!(fs::read(tmp.path().join(&lock)).unwrap(), b"keep-lock");
        assert_eq!(fs::read(&link).unwrap(), b"new-bytes");
    }

    /// `create_dir` does not reuse a directory that is already at the temp name.
    #[test]
    fn claiming_a_directory_link_copy_does_not_reuse_an_existing_directory() {
        let _clock = ClockGuard;
        let tmp = tempfile::tempdir().unwrap();
        set_link_copy_secs(Some(1_700_000_000));
        let pid = std::process::id();
        let taken = tmp
            .path()
            .join(format!(".link-dir.aifm-linkcopy-aifmv1-{pid}-1700000000-0"));
        fs::create_dir(&taken).unwrap();
        fs::write(taken.join("mine.txt"), b"user").unwrap();
        let real = tmp.path().join("real-dir");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("kept.txt"), b"keep").unwrap();
        let link = tmp.path().join("link-dir");
        #[cfg(unix)]
        std::os::unix::fs::symlink("real-dir", &link).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir("real-dir", &link).unwrap();
        let src = tmp.path().join("src-dir");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("new.txt"), b"new-bytes").unwrap();
        copy_path_recursive(&src, &link).unwrap();
        assert_eq!(fs::read(taken.join("mine.txt")).unwrap(), b"user");
        assert!(!taken.join("new.txt").exists());
        assert_eq!(fs::read(real.join("kept.txt")).unwrap(), b"keep");
        assert_eq!(fs::read(link.join("new.txt")).unwrap(), b"new-bytes");
    }

    /// An existing aside file is not replaced. This is also the test that
    /// catches `rename_new` calling `renameat2` with flag 0: that syscall
    /// would replace `notes.txt.aifm-linkkept`. The fallback flag inside
    /// `rename_exclusive` is covered by
    /// `rename_noreplace_zero_does_not_replace_an_existing_secret`, which
    /// never reaches `rename_new`'s own syscall.
    #[test]
    fn an_existing_linkkept_file_is_not_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("notes.txt"), b"keep").unwrap();
        fs::write(tmp.path().join("notes.txt.aifm-linkkept"), b"old-kept").unwrap();
        let staged = tmp.path().join(link_copy_leftover_name("notes.txt", 0));
        fs::write(&staged, b"temp").unwrap();
        let report = reclaim_link_copies_in(tmp.path());
        assert_eq!(
            fs::read(tmp.path().join("notes.txt.aifm-linkkept")).unwrap(),
            b"old-kept"
        );
        assert_eq!(
            fs::read(tmp.path().join("notes.txt.aifm-linkkept-2")).unwrap(),
            b"temp"
        );
        assert!(report
            .aside
            .iter()
            .any(|(_, name)| name == "notes.txt.aifm-linkkept-2"));
    }

    /// A directory at the first aside name is not the end of the search.
    /// The leftover goes to the next number, and the directory stays.
    #[test]
    fn a_linkkept_directory_gets_the_next_number() {
        assert!(aside_name_taken(&std::io::Error::new(
            std::io::ErrorKind::IsADirectory,
            "occupied directory"
        )));
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("notes.txt"), b"keep").unwrap();
        let occupied = tmp.path().join("notes.txt.aifm-linkkept");
        fs::create_dir(&occupied).unwrap();
        fs::write(occupied.join("inside.txt"), b"dir").unwrap();
        let staged = tmp.path().join(link_copy_leftover_name("notes.txt", 0));
        fs::write(&staged, b"temp").unwrap();
        let report = reclaim_link_copies_in(tmp.path());
        assert_eq!(fs::read(occupied.join("inside.txt")).unwrap(), b"dir");
        assert_eq!(
            fs::read(tmp.path().join("notes.txt.aifm-linkkept-2")).unwrap(),
            b"temp"
        );
        assert!(!staged.exists());
        assert!(report
            .aside
            .iter()
            .any(|(_, name)| name == "notes.txt.aifm-linkkept-2"));
    }

    #[cfg(unix)]
    fn plant_file(_from: &Path, to: &Path) {
        fs::write(to, b"planted").unwrap();
    }

    #[cfg(unix)]
    fn plant_empty_dir(_from: &Path, to: &Path) {
        fs::create_dir(to).unwrap();
    }

    /// A file created after the free-name check is not overwritten.
    #[cfg(unix)]
    #[test]
    fn a_file_that_appears_before_the_rename_is_not_overwritten() {
        let _clear = ClearNoreplace;
        let tmp = tempfile::tempdir().unwrap();
        let staged = tmp.path().join(link_copy_leftover_name("notes.txt", 0));
        fs::write(&staged, b"temp").unwrap();
        before_next_noreplace(plant_file);
        let report = reclaim_link_copies_in(tmp.path());
        assert_eq!(fs::read(tmp.path().join("notes.txt")).unwrap(), b"planted");
        assert_eq!(
            fs::read(tmp.path().join("notes.txt.aifm-linkkept")).unwrap(),
            b"temp"
        );
        assert!(report.restored.is_empty());
    }

    /// An unsupported no-replace flag still restores a free name, and does not
    /// replace a file that appears first.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_unsupported_noreplace_uses_the_fallback_without_overwriting() {
        let _clear = ClearRenameFallback;
        crate::action_plan::force_rename_new_fallback(true);
        let tmp = tempfile::tempdir().unwrap();
        let staged = tmp.path().join(link_copy_leftover_name("notes.txt", 0));
        fs::write(&staged, b"temp").unwrap();
        let report = reclaim_link_copies_in(tmp.path());
        assert_eq!(report.restored, vec!["notes.txt".to_string()]);
        assert_eq!(fs::read(tmp.path().join("notes.txt")).unwrap(), b"temp");
        let staged = tmp.path().join(link_copy_leftover_name("other.txt", 1));
        fs::write(&staged, b"temp-2").unwrap();
        before_next_noreplace(plant_file);
        reclaim_link_copies_in(tmp.path());
        assert_eq!(fs::read(tmp.path().join("other.txt")).unwrap(), b"planted");
        assert_eq!(
            fs::read(tmp.path().join("other.txt.aifm-linkkept")).unwrap(),
            b"temp-2"
        );
    }

    /// An empty directory created after the free-name check is not overwritten.
    #[cfg(unix)]
    #[test]
    fn an_empty_directory_that_appears_before_the_rename_is_not_overwritten() {
        let _clear = ClearNoreplace;
        let tmp = tempfile::tempdir().unwrap();
        let staged = tmp.path().join(link_copy_leftover_name("link-dir", 0));
        fs::create_dir(&staged).unwrap();
        fs::write(staged.join("new.txt"), b"new").unwrap();
        before_next_noreplace(plant_empty_dir);
        reclaim_link_copies_in(tmp.path());
        let planted = tmp.path().join("link-dir");
        assert!(planted.is_dir());
        assert!(fs::read_dir(&planted).unwrap().next().is_none());
        assert_eq!(
            fs::read(tmp.path().join("link-dir.aifm-linkkept").join("new.txt")).unwrap(),
            b"new"
        );
    }

    #[cfg(unix)]
    fn steal_staging(staged: &Path) {
        fs::rename(staged, staged.with_file_name("moved-staging")).unwrap();
    }

    /// Moving the staging during the copy fails, and the link stays.
    #[cfg(unix)]
    #[test]
    fn a_moved_staging_fails_the_copy_and_leaves_the_link() {
        let _clear = ClearStagingFill;
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real-dir");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("kept.txt"), b"keep-target").unwrap();
        let link = tmp.path().join("link-dir");
        std::os::unix::fs::symlink("real-dir", &link).unwrap();
        let src = tmp.path().join("src-dir");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("new.txt"), b"new-bytes").unwrap();
        move_staging_on_fill(steal_staging);
        let err = copy_path_recursive(&src, &link).unwrap_err();
        let lost = lost_link_copy(&err).expect(&err);
        assert_eq!(lost.link_name, "link-dir");
        assert_eq!(fs::read_link(&link).unwrap(), Path::new("real-dir"));
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(tmp.path().join("moved-staging").is_dir());
        assert!(!link.join("new.txt").exists());
        assert!(linkcopy_names(tmp.path()).is_empty());
    }

    #[cfg(unix)]
    fn unlink_claimed_file(staged: &Path) {
        fs::remove_file(staged).unwrap();
    }

    /// Unlinking the staging after the check does not leave a new file behind.
    #[cfg(unix)]
    #[test]
    fn a_file_that_vanishes_during_copy_is_not_created_again() {
        let _clear = ClearFileCopy;
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real.txt");
        let link = tmp.path().join("link.txt");
        let src = tmp.path().join("src.txt");
        fs::write(&real, b"keep-target").unwrap();
        fs::write(&src, b"new-bytes").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        replace_claimed_file_on_copy(unlink_claimed_file);
        let err = copy_path_recursive(&src, &link).unwrap_err();
        assert!(lost_link_copy(&err).is_some(), "{err}");
        assert_eq!(fs::read_link(&link).unwrap(), real);
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(linkcopy_names(tmp.path()).is_empty());
        for entry in fs::read_dir(tmp.path()).unwrap() {
            let entry = entry.unwrap();
            if entry.file_name() == "src.txt" || entry.file_name() == "real.txt" {
                continue;
            }
            if entry.file_type().unwrap().is_file() {
                let bytes = fs::read(entry.path()).unwrap_or_default();
                assert_ne!(bytes, b"new-bytes", "{}", entry.path().display());
            }
        }
    }

    /// `EOPNOTSUPP` is a missing flag. The fallback reserves the name instead
    /// of checking and then renaming.
    #[cfg(target_os = "linux")]
    #[test]
    fn eopnotsupp_reserves_the_name_instead_of_checking() {
        let _clear = ClearRenameFallback;
        crate::action_plan::force_rename_new_errno(libc::EOPNOTSUPP);
        let _ = crate::action_plan::take_checked_rename_used();
        let tmp = tempfile::tempdir().unwrap();
        let staged = tmp.path().join(link_copy_leftover_name("notes.txt", 0));
        fs::write(&staged, b"temp").unwrap();
        let report = reclaim_link_copies_in(tmp.path());
        assert_eq!(report.restored, vec!["notes.txt".to_string()]);
        assert_eq!(fs::read(tmp.path().join("notes.txt")).unwrap(), b"temp");
        assert!(!crate::action_plan::take_checked_rename_used());
        let staged = tmp.path().join(link_copy_leftover_name("other.txt", 1));
        fs::write(&staged, b"temp-2").unwrap();
        before_next_noreplace(plant_file);
        reclaim_link_copies_in(tmp.path());
        assert_eq!(fs::read(tmp.path().join("other.txt")).unwrap(), b"planted");
        assert_eq!(
            fs::read(tmp.path().join("other.txt.aifm-linkkept")).unwrap(),
            b"temp-2"
        );
        assert!(!crate::action_plan::take_checked_rename_used());
    }

    #[cfg(target_os = "linux")]
    fn fail_reservation_rename(_from: &Path, _to: &Path) -> std::io::Result<()> {
        Err(std::io::Error::other("reservation rename"))
    }

    #[cfg(target_os = "linux")]
    fn swap_reservation(_from: &Path, to: &Path) -> std::io::Result<()> {
        fs::remove_file(to)?;
        fs::write(to, b"stranger")?;
        Err(std::io::Error::other("reservation rename"))
    }

    #[cfg(target_os = "linux")]
    fn swap_reservation_and_continue(_from: &Path, to: &Path) -> std::io::Result<()> {
        fs::remove_file(to)?;
        fs::write(to, b"stranger")?;
        Ok(())
    }

    /// A rename that fails after the name is reserved removes that reservation.
    /// A different file that took the name is left in place, and is not
    /// replaced.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_failed_reservation_rename_removes_only_our_claim() {
        let _clear = ClearRenameFallback;
        crate::action_plan::force_rename_new_errno(libc::EOPNOTSUPP);
        crate::action_plan::fail_next_reservation_rename(fail_reservation_rename);
        let tmp = tempfile::tempdir().unwrap();
        let from = tmp.path().join("from.txt");
        let to = tmp.path().join("to.txt");
        fs::write(&from, b"temp").unwrap();
        let err = crate::action_plan::rename_new(&from, &to).unwrap_err();
        assert!(err.to_string().contains("reservation rename"), "{err}");
        assert!(!to.exists());
        assert_eq!(fs::read(&from).unwrap(), b"temp");
        crate::action_plan::fail_next_reservation_rename(swap_reservation);
        let from = tmp.path().join("from-2.txt");
        let to = tmp.path().join("to-2.txt");
        fs::write(&from, b"temp").unwrap();
        let err = crate::action_plan::rename_new(&from, &to).unwrap_err();
        assert!(err.to_string().contains("reservation rename"), "{err}");
        assert_eq!(fs::read(&to).unwrap(), b"stranger");
        assert_eq!(fs::read(&from).unwrap(), b"temp");
        crate::action_plan::fail_next_reservation_rename(swap_reservation_and_continue);
        let from = tmp.path().join("from-3.txt");
        let to = tmp.path().join("to-3.txt");
        fs::write(&from, b"temp").unwrap();
        let err = crate::action_plan::rename_new(&from, &to).unwrap_err();
        assert!(
            err.to_string().contains("reserved name") || err.to_string().contains("reservation"),
            "{err}"
        );
        assert_eq!(fs::read(&to).unwrap(), b"stranger");
        assert_eq!(fs::read(&from).unwrap(), b"temp");
        let from_dir = tmp.path().join("from-dir");
        fs::create_dir(&from_dir).unwrap();
        fs::write(from_dir.join("child.txt"), b"child").unwrap();
        let to_dir = tmp.path().join("to-dir");
        crate::action_plan::rename_new(&from_dir, &to_dir).unwrap();
        assert_eq!(fs::read(to_dir.join("child.txt")).unwrap(), b"child");
        assert!(!from_dir.exists());
    }

    #[cfg(unix)]
    struct ClearHeartbeat;
    #[cfg(unix)]
    impl Drop for ClearHeartbeat {
        fn drop(&mut self) {
            clear_file_copy_hook();
            clear_staging_fill_hook();
            clear_heartbeat_watch();
        }
    }

    #[cfg(unix)]
    thread_local! {
        static SEEN_LOCK_MTIME: std::cell::Cell<Option<SystemTime>> =
            const { std::cell::Cell::new(None) };
    }

    #[cfg(unix)]
    fn remember_lock_mtime(lock: &Path) {
        let when = fs::symlink_metadata(lock).unwrap().modified().unwrap();
        SEEN_LOCK_MTIME.with(|slot| slot.set(Some(when)));
    }

    #[cfg(unix)]
    fn age_sibling_lock(staged: &Path) {
        let mut name = staged.file_name().unwrap().to_os_string();
        name.push(".lock");
        let lock = staged.with_file_name(name);
        let old = SystemTime::now()
            .checked_sub(std::time::Duration::from_secs(3600))
            .unwrap();
        fs::File::options()
            .write(true)
            .open(lock)
            .unwrap()
            .set_modified(old)
            .unwrap();
    }

    /// An empty file and an empty directory still move the lock time forward
    /// while the copy is running.
    #[cfg(unix)]
    #[test]
    fn a_copy_moves_the_lock_mtime_forward() {
        let _clear = ClearHeartbeat;
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real.txt");
        let link = tmp.path().join("link.txt");
        let src = tmp.path().join("src.txt");
        fs::write(&real, b"keep-target").unwrap();
        fs::write(&src, b"").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        SEEN_LOCK_MTIME.with(|slot| slot.set(None));
        replace_claimed_file_on_copy(age_sibling_lock);
        watch_next_heartbeat(remember_lock_mtime);
        copy_path_recursive(&src, &link).unwrap();
        let seen = SEEN_LOCK_MTIME
            .with(std::cell::Cell::get)
            .expect("lock was refreshed");
        let age = SystemTime::now().duration_since(seen).unwrap();
        assert!(age.as_secs() < 30, "lock mtime stayed in the past: {age:?}");
        assert_eq!(fs::read(&link).unwrap(), b"");

        let real_dir = tmp.path().join("real-dir");
        fs::create_dir(&real_dir).unwrap();
        let link_dir = tmp.path().join("link-dir");
        std::os::unix::fs::symlink(&real_dir, &link_dir).unwrap();
        let src_dir = tmp.path().join("src-dir");
        fs::create_dir(&src_dir).unwrap();
        SEEN_LOCK_MTIME.with(|slot| slot.set(None));
        move_staging_on_fill(age_sibling_lock);
        watch_next_heartbeat(remember_lock_mtime);
        copy_path_recursive(&src_dir, &link_dir).unwrap();
        let seen = SEEN_LOCK_MTIME
            .with(std::cell::Cell::get)
            .expect("directory lock was refreshed");
        let age = SystemTime::now().duration_since(seen).unwrap();
        assert!(
            age.as_secs() < 30,
            "directory lock mtime stayed in the past: {age:?}"
        );
        assert!(link_dir.is_dir());
        assert!(!fs::symlink_metadata(&link_dir)
            .unwrap()
            .file_type()
            .is_symlink());
    }

    struct ClearHeartbeatFail;
    impl Drop for ClearHeartbeatFail {
        fn drop(&mut self) {
            clear_heartbeat_failure();
        }
    }

    fn link_to_file(target: &Path, link: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file(target, link).unwrap();
    }

    fn assert_link_left(link: &Path, real: &Path) {
        let meta = fs::symlink_metadata(link).unwrap();
        assert!(meta.file_type().is_symlink(), "{link:?} is not a link");
        assert_eq!(fs::read(real).unwrap(), b"keep-target");
        #[cfg(unix)]
        assert_eq!(fs::read_link(link).unwrap(), real);
    }

    /// A lock refresh that fails stops the copy. The link stays, and both the
    /// staging and the lock are removed.
    #[test]
    fn a_failed_heartbeat_stops_the_copy_and_clears_the_claim() {
        let _clear = ClearHeartbeatFail;
        fail_next_heartbeat();
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real.txt");
        let link = tmp.path().join("link.txt");
        let src = tmp.path().join("src.txt");
        fs::write(&real, b"keep-target").unwrap();
        fs::write(&src, b"").unwrap();
        link_to_file(&real, &link);
        let err = copy_path_recursive(&src, &link).unwrap_err();
        assert!(err.contains("lock time"), "{err}");
        assert_link_left(&link, &real);
        for entry in fs::read_dir(tmp.path()).unwrap() {
            let name = entry.unwrap().file_name();
            let text = name.to_string_lossy();
            assert!(!text.contains("aifm-linkcopy"), "{text}");
            assert!(!text.ends_with(".lock"), "{text}");
        }
    }

    struct ClearSetTimes;
    impl Drop for ClearSetTimes {
        fn drop(&mut self) {
            clear_set_times_failure();
        }
    }

    /// A failed `set_times` stops the copy. Swallowing that error would leave
    /// a successful copy. The link stays, and the staging and the lock go.
    #[test]
    fn a_failed_set_times_stops_the_copy_and_clears_the_claim() {
        let _clear = ClearSetTimes;
        fail_next_set_times();
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real.txt");
        let link = tmp.path().join("link.txt");
        let src = tmp.path().join("src.txt");
        fs::write(&real, b"keep-target").unwrap();
        fs::write(&src, b"new-bytes").unwrap();
        link_to_file(&real, &link);
        let err = copy_path_recursive(&src, &link).unwrap_err();
        assert!(err.contains("set times"), "{err}");
        assert_link_left(&link, &real);
        for entry in fs::read_dir(tmp.path()).unwrap() {
            let name = entry.unwrap().file_name();
            let text = name.to_string_lossy();
            assert!(!text.contains("aifm-linkcopy"), "{text}");
            assert!(!text.ends_with(".lock"), "{text}");
        }
    }

    /// Read-only and the source mtime both survive the copy. On Windows the
    /// time is written before the read-only attribute, because that attribute
    /// can reject a later time change.
    ///
    /// wine 9.0 does not show this. `CreateSymbolicLinkW` returns success and
    /// creates no file, so the copy uses `CopyFileExW`, which drops
    /// `FILE_ATTRIBUTE_READONLY`. The handle-attribute test
    /// [`finish_open_copy_keeps_readonly_and_mtime`] passes under that wine.
    /// wine also has no PowerShell, so the script tests cannot run there.
    #[test]
    fn copying_onto_a_symlink_keeps_readonly_and_mtime() {
        use std::time::Duration;
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real.txt");
        let link = tmp.path().join("link.txt");
        let src = tmp.path().join("src.txt");
        fs::write(&real, b"keep-target").unwrap();
        fs::write(&src, b"secret").unwrap();
        let earlier = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        fs::File::options()
            .write(true)
            .open(&src)
            .unwrap()
            .set_modified(earlier)
            .unwrap();
        let mut perms = fs::metadata(&src).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&src, perms).unwrap();
        link_to_file(&real, &link);
        copy_path_recursive(&src, &link).unwrap();
        assert!(fs::metadata(&src).unwrap().permissions().readonly());
        assert!(fs::metadata(&link).unwrap().permissions().readonly());
        assert_eq!(
            fs::metadata(&link).unwrap().modified().unwrap(),
            fs::metadata(&src).unwrap().modified().unwrap()
        );
        assert_eq!(fs::read(&link).unwrap(), b"secret");
        assert_eq!(fs::read(&real).unwrap(), b"keep-target");
        assert!(!fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
    }

    #[test]
    fn same_boot_within_one_second_matches_and_two_seconds_does_not() {
        assert!(same_boot_token("100", "100"));
        assert!(same_boot_token("100", "101"));
        assert!(same_boot_token("101", "100"));
        assert!(!same_boot_token("100", "102"));
        assert!(!same_boot_token("102", "100"));
        assert!(same_boot_token("0", "1"));
        assert!(!same_boot_token("0", "2"));
        assert!(same_boot_token("abc-def", "abc-def"));
        assert!(!same_boot_token("abc-def", "abc-dee"));
        assert!(!same_boot_token("100", "100a"));
        #[cfg(windows)]
        {
            let boot = local_boot_token().expect("windows boot seconds");
            boot.parse::<u64>()
                .expect("windows boot token is a number of seconds");
        }
        let _clear = ClearForcedIdentity;
        force_local_boot_token("abc-def");
        assert_boot_reclaim("abc-def", "abc-dee");
        force_local_boot_token("1000");
        assert_boot_reclaim("1001", "1002");
    }

    struct ClearForcedIdentity;

    impl Drop for ClearForcedIdentity {
        fn drop(&mut self) {
            clear_forced_identity();
        }
    }

    /// A dead pid with this boot is reclaimed. A different boot is left, and
    /// judged by age. Missing host or machine id is filled in so the check
    /// still runs.
    fn assert_boot_reclaim(same_boot: &str, other_boot: &str) {
        let host = match local_link_host() {
            Some(host) => host,
            None => {
                force_local_host("test-host");
                "test-host".to_string()
            }
        };
        let mid = match local_machine_id() {
            Some(mid) => mid,
            None => {
                force_local_machine_id("test-mid");
                "test-mid".to_string()
            }
        };
        let pid = dead_pid();
        let pidns = local_pid_namespace();
        let tmp = tempfile::tempdir().unwrap();
        let same_name = format!(".same.txt.aifm-linkcopy-aifmv1-{pid}-1-0");
        let other_name = format!(".other.txt.aifm-linkcopy-aifmv1-{pid}-1-1");
        fs::write(tmp.path().join(&same_name), b"same").unwrap();
        fs::write(tmp.path().join(&other_name), b"other").unwrap();
        plant_link_lock(
            tmp.path(),
            &same_name,
            Some(&host),
            Some(&mid),
            Some(same_boot),
            pidns.as_deref(),
            0,
        );
        plant_link_lock(
            tmp.path(),
            &other_name,
            Some(&host),
            Some(&mid),
            Some(other_boot),
            pidns.as_deref(),
            0,
        );
        let report = reclaim_link_copies_in(tmp.path());
        assert_eq!(report.restored, vec!["same.txt".to_string()], "{report:?}");
        assert_eq!(fs::read(tmp.path().join("same.txt")).unwrap(), b"same");
        assert_eq!(fs::read(tmp.path().join(&other_name)).unwrap(), b"other");
    }

    #[test]
    fn macos_reservation_errno_maps_the_four_refusals() {
        assert!(crate::action_plan::macos_reservation_errno(45));
        assert!(crate::action_plan::macos_reservation_errno(22));
        assert!(crate::action_plan::macos_reservation_errno(102));
        assert!(crate::action_plan::macos_reservation_errno(78));
        assert!(!crate::action_plan::macos_reservation_errno(17));
        assert!(!crate::action_plan::macos_reservation_errno(1));
        assert!(!crate::action_plan::macos_reservation_errno(38));
    }

    /// A dead `aifm-filecopy` name is restored like a rename temp, and only in
    /// this folder. A live pid, a child folder, and a name that is not the
    /// temp shape stay where they are.
    #[test]
    fn a_dead_file_copy_temp_is_restored_in_its_folder_only() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let dead = dead_pid();
        let live = format!(".live.txt.aifm-filecopy-aifmv1-{}-0", std::process::id());
        fs::write(dir.join(&live), b"live").unwrap();
        let gone = format!(".gone.txt.aifm-filecopy-aifmv1-{dead}-1");
        fs::write(dir.join(&gone), b"saved").unwrap();
        fs::write(dir.join("taken.txt"), b"mine").unwrap();
        let taken = format!(".taken.txt.aifm-filecopy-aifmv1-{dead}-2");
        fs::write(dir.join(&taken), b"copy").unwrap();
        fs::write(dir.join(".notes.aifm-filecopy-backup"), b"user").unwrap();
        let sub = dir.join("sub");
        fs::create_dir(&sub).unwrap();
        let nested = format!(".nested.txt.aifm-filecopy-aifmv1-{dead}-0");
        fs::write(sub.join(&nested), b"nested").unwrap();
        let report = reclaim_link_copies_in(dir);
        assert_eq!(fs::read(dir.join(&live)).unwrap(), b"live");
        assert!(!report.restored.iter().any(|name| name == "live.txt"));
        assert_eq!(fs::read(dir.join("gone.txt")).unwrap(), b"saved");
        assert!(report.restored.iter().any(|name| name == "gone.txt"));
        assert!(!dir.join(&gone).exists());
        assert_eq!(fs::read(dir.join("taken.txt")).unwrap(), b"mine");
        assert_eq!(report.aside.len(), 1, "{report:?}");
        let (intended, aside) = &report.aside[0];
        assert_eq!(intended, "taken.txt");
        assert_eq!(fs::read(dir.join(aside)).unwrap(), b"copy");
        assert!(!dir.join(&taken).exists());
        assert_eq!(
            fs::read(dir.join(".notes.aifm-filecopy-backup")).unwrap(),
            b"user"
        );
        assert_eq!(fs::read(sub.join(&nested)).unwrap(), b"nested");
        assert!(!sub.join("nested.txt").exists());
    }

    /// A dead pid in the old shape is not enough. The name needs this app's
    /// `aifmv1` token. A tokenized name whose lock is another computer is
    /// not moved just because that pid is missing here.
    #[test]
    fn a_file_copy_without_our_token_or_lock_is_left_in_place() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let dead = dead_pid();
        let foreign = format!(".notes.txt.aifm-filecopy-{dead}-7");
        fs::write(dir.join(&foreign), b"theirs").unwrap();
        let other = format!(".other.txt.aifm-filecopy-aifmv1-{dead}-1");
        fs::write(dir.join(&other), b"foreign-bytes").unwrap();
        fs::write(
            dir.join(format!("{other}.lock")),
            "aifmv1\naifm-host:other-host\naifm-mid:other-mid\naifm-boot:not-this-boot\n",
        )
        .unwrap();
        let report = reclaim_link_copies_in(dir);
        assert_eq!(fs::read(dir.join(&foreign)).unwrap(), b"theirs");
        assert!(!dir.join("notes.txt").exists(), "{report:?}");
        assert_eq!(fs::read(dir.join(&other)).unwrap(), b"foreign-bytes");
        assert!(!dir.join("other.txt").exists(), "{report:?}");
        assert!(report.restored.is_empty(), "{report:?}");
        assert!(report.aside.is_empty(), "{report:?}");
    }

    /// A reserve name with no lock is crash recovery. The process died before
    /// the lock was written, or the lock was lost, so the bytes are moved
    /// back on purpose. `.aifm-reserve-9-9-1` becomes `aifm-reserve-kept`.
    #[test]
    fn an_abandoned_reserve_is_restored_and_a_live_one_is_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let pid = std::process::id();
        let live = format!(".live.txt.aifm-reserve-{pid}-10-1");
        fs::write(dir.join(&live), b"live").unwrap();
        fs::write(dir.join(format!("{live}.lock")), link_lock_body()).unwrap();
        let gone = format!(".gone.txt.aifm-reserve-{pid}-10-2");
        fs::write(dir.join(&gone), b"saved").unwrap();
        let mut abandoned = link_lock_body();
        abandoned.push_str("aifm-abandoned:1\n");
        fs::write(dir.join(format!("{gone}.lock")), abandoned).unwrap();
        fs::write(dir.join(".aifm-reserve-9-9-1"), b"old").unwrap();
        let from_lock = ".aifm-reserve-9-9-2";
        fs::write(dir.join(from_lock), b"named").unwrap();
        let mut named = link_lock_body();
        named.push_str("aifm-intended:from-lock.txt\n");
        named.push_str("aifm-abandoned:1\n");
        fs::write(dir.join(format!("{from_lock}.lock")), named).unwrap();
        let report = reclaim_link_copies_in(dir);
        assert_eq!(fs::read(dir.join(&live)).unwrap(), b"live");
        assert!(!report.restored.iter().any(|name| name == "live.txt"));
        assert_eq!(fs::read(dir.join("gone.txt")).unwrap(), b"saved");
        assert!(report.restored.iter().any(|name| name == "gone.txt"));
        assert!(!dir.join(&gone).exists());
        assert_eq!(fs::read(dir.join("aifm-reserve-kept")).unwrap(), b"old");
        assert_eq!(fs::read(dir.join("from-lock.txt")).unwrap(), b"named");
        assert!(!dir.join(from_lock).exists());
        let note = crate::i18n::I18n::new(crate::config::Language::English)
            .status_link_copy_reclaimed(&report);
        assert!(note.contains("gone.txt"), "{note}");
        assert!(note.contains("aifm-reserve-kept"), "{note}");
    }

    #[test]
    fn an_occupied_reserve_is_moved_to_a_visible_name() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let pid = std::process::id();
        fs::write(dir.join("notes.txt"), b"mine").unwrap();
        let hidden = format!(".notes.txt.aifm-reserve-{pid}-11-1");
        fs::write(dir.join(&hidden), b"saved").unwrap();
        let mut abandoned = link_lock_body();
        abandoned.push_str("aifm-abandoned:1\n");
        fs::write(dir.join(format!("{hidden}.lock")), abandoned).unwrap();
        let report = reclaim_link_copies_in(dir);
        assert_eq!(fs::read(dir.join("notes.txt")).unwrap(), b"mine");
        assert_eq!(report.aside.len(), 1);
        let (intended, visible) = &report.aside[0];
        assert_eq!(intended, "notes.txt");
        assert_eq!(fs::read(dir.join(visible)).unwrap(), b"saved");
        assert!(!dir.join(&hidden).exists());
        let note = crate::i18n::I18n::new(crate::config::Language::Korean)
            .status_link_copy_reclaimed(&report);
        assert!(note.contains(visible), "{note}");
        assert!(note.contains("notes.txt"), "{note}");
    }

    /// The fallback `rename_exclusive` flag. This test forces `EOPNOTSUPP`
    /// before `rename_new`'s own `renameat2`, so setting only that first
    /// flag to 0 does not change this result. That first flag is what
    /// `an_existing_linkkept_file_is_not_overwritten` catches.
    #[cfg(target_os = "linux")]
    #[test]
    fn rename_noreplace_zero_does_not_replace_an_existing_secret() {
        let _clear = ClearRenameFallback;
        crate::action_plan::force_rename_new_errno(libc::EOPNOTSUPP);
        crate::action_plan::force_next_secret_name(".aifm-reserve-fixed");
        let tmp = tempfile::tempdir().unwrap();
        let occupied = tmp.path().join(".aifm-reserve-fixed");
        fs::write(&occupied, b"occupied").unwrap();
        let from = tmp.path().join("from.txt");
        let to = tmp.path().join("to.txt");
        fs::write(&from, b"new").unwrap();
        let result = crate::action_plan::rename_new(&from, &to);
        assert_eq!(fs::read(&occupied).unwrap_or_default(), b"occupied");
        let err = result.unwrap_err();
        assert!(
            err.to_string().contains("reservation")
                || err.kind() == std::io::ErrorKind::AlreadyExists,
            "{err}"
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_failed_linkat_restore_keeps_the_secret() {
        let _clear = ClearRenameFallback;
        crate::action_plan::force_rename_new_errno(libc::EOPNOTSUPP);
        let tmp = tempfile::tempdir().unwrap();
        let from = tmp.path().join("from.txt");
        let to = tmp.path().join("to.txt");
        fs::write(&from, b"new").unwrap();
        crate::action_plan::fail_next_reservation_rename(swap_reservation_and_continue);
        crate::action_plan::occupy_before_restore(to.clone());
        let err = crate::action_plan::rename_new(&from, &to).unwrap_err();
        let text = err.to_string();
        assert!(text.contains(".aifm-reserve-"), "{text}");
        assert_eq!(fs::read(&to).unwrap(), b"blocker");
        let mut kept = false;
        for entry in fs::read_dir(tmp.path()).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.contains(".aifm-reserve-")
                && !name.ends_with(".lock")
                && fs::read(entry.path()).ok().as_deref() == Some(&b"stranger"[..])
            {
                kept = true;
            }
        }
        assert!(kept, "secret was unlinked after linkat failed");
    }

    /// The lock file is already on disk before the private name is created.
    /// Writing the lock afterwards would leave a name with no lock.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_lock_is_written_before_the_secret_name() {
        let _clear = ClearRenameFallback;
        crate::action_plan::force_rename_new_errno(libc::EOPNOTSUPP);
        crate::action_plan::arm_lock_before_secret_check();
        let tmp = tempfile::tempdir().unwrap();
        let from = tmp.path().join("from.txt");
        let to = tmp.path().join("to.txt");
        fs::write(&from, b"new").unwrap();
        let _ = crate::action_plan::rename_new(&from, &to);
        assert!(
            crate::action_plan::lock_was_written_before_secret(),
            "the secret name existed before its lock"
        );
        crate::action_plan::arm_lock_before_secret_check();
        let from_dir = tmp.path().join("from-dir");
        let to_dir = tmp.path().join("to-dir");
        fs::create_dir(&from_dir).unwrap();
        let _ = crate::action_plan::rename_new(&from_dir, &to_dir);
        assert!(
            crate::action_plan::lock_was_written_before_secret(),
            "the secret directory existed before its lock"
        );
    }

    /// A failed abandoned-mark write must not leave the bytes under the
    /// hidden name while this process is still alive.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_failed_abandoned_mark_puts_the_file_on_a_visible_name() {
        let _clear = ClearRenameFallback;
        crate::action_plan::force_rename_new_errno(libc::EOPNOTSUPP);
        crate::action_plan::fail_abandoned_write();
        let tmp = tempfile::tempdir().unwrap();
        let from = tmp.path().join("from.txt");
        let to = tmp.path().join("to.txt");
        fs::write(&from, b"new").unwrap();
        crate::action_plan::fail_next_reservation_rename(swap_reservation_and_continue);
        crate::action_plan::occupy_before_restore(to.clone());
        let err = crate::action_plan::rename_new(&from, &to).unwrap_err();
        assert!(err.to_string().contains(".aifm-reserve-"), "{err}");
        assert_eq!(fs::read(&to).unwrap(), b"blocker");
        let mut visible = false;
        for entry in fs::read_dir(tmp.path()).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                if name.contains(".aifm-reserve-") && !name.ends_with(".lock") {
                    panic!("leftover stayed hidden at {name}");
                }
                continue;
            }
            if fs::read(entry.path()).ok().as_deref() == Some(&b"stranger"[..]) {
                visible = true;
            }
        }
        assert!(visible, "abandoned file was not given a visible name");
    }

    /// `.aifm-reserve-2024-01-02.lock` is a user file that happens to parse as
    /// three numbers. It stays. A lock we wrote, with the `aifmv1` line and
    /// no secret beside it, is removed.
    #[test]
    fn a_user_dated_reserve_lock_stays_and_ours_is_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let user = dir.join(".aifm-reserve-2024-01-02.lock");
        fs::write(&user, b"notes\naifm-abandoned:1\n").unwrap();
        let pid = dead_pid();
        let ours = dir.join(format!(".aifm-reserve-{pid}-1700000000-1.lock"));
        fs::write(&ours, link_lock_body()).unwrap();
        let _ = reclaim_link_copies_in(dir);
        assert_eq!(fs::read(&user).unwrap(), b"notes\naifm-abandoned:1\n");
        assert!(!ours.exists(), "our orphan lock was left behind");
    }

    /// The body is read, then the path is another file. Both stay. Deleting
    /// without the identity recheck removes `planted-user`.
    #[test]
    fn an_orphan_lock_is_not_deleted_after_its_path_is_replaced() {
        struct ClearSwap;
        impl Drop for ClearSwap {
            fn drop(&mut self) {
                ORPHAN_LOCK_SWAP.with(|slot| slot.set(None));
            }
        }
        let _clear = ClearSwap;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let pid = dead_pid();
        let lock = dir.join(format!(".aifm-reserve-{pid}-1700000000-7.lock"));
        let body = link_lock_body();
        fs::write(&lock, &body).unwrap();
        fn swap(path: &Path) {
            let aside = path.with_file_name("original-orphan-lock");
            fs::rename(path, &aside).unwrap();
            fs::write(path, b"planted-user").unwrap();
        }
        ORPHAN_LOCK_SWAP.with(|slot| slot.set(Some(swap)));
        let _ = reclaim_link_copies_in(dir);
        assert_eq!(
            fs::read(dir.join("original-orphan-lock")).unwrap(),
            body.as_bytes()
        );
        assert_eq!(fs::read(&lock).unwrap(), b"planted-user");
    }

    /// The parent directory is a symlink. `O_NOFOLLOW` on that open refuses
    /// it, so the lock in the real directory stays. Following the parent
    /// deletes the lock.
    #[cfg(unix)]
    #[test]
    fn an_orphan_lock_behind_a_symlinked_parent_stays() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        fs::create_dir(&real).unwrap();
        let lock = real.join("orphan.lock");
        let body = link_lock_body();
        fs::write(&lock, &body).unwrap();
        let via = tmp.path().join("via");
        std::os::unix::fs::symlink(&real, &via).unwrap();
        assert!(!remove_our_orphan_lock(&via.join("orphan.lock")));
        assert_eq!(fs::read(&lock).unwrap(), body.as_bytes());
    }

    /// The body is read, then the name is a symlink to that same file.
    /// `AT_SYMLINK_NOFOLLOW` sees the link. Following it stats the original
    /// inode and unlinks the link.
    #[cfg(unix)]
    #[test]
    fn an_orphan_lock_that_becomes_a_symlink_after_the_read_stays() {
        struct ClearSwap;
        impl Drop for ClearSwap {
            fn drop(&mut self) {
                ORPHAN_LOCK_SWAP.with(|slot| slot.set(None));
            }
        }
        let _clear = ClearSwap;
        let tmp = tempfile::tempdir().unwrap();
        let lock = tmp.path().join("orphan.lock");
        let body = link_lock_body();
        fs::write(&lock, &body).unwrap();
        fn swap(path: &Path) {
            let aside = path.with_file_name("kept-target");
            fs::rename(path, &aside).unwrap();
            std::os::unix::fs::symlink(&aside, path).unwrap();
        }
        ORPHAN_LOCK_SWAP.with(|slot| slot.set(Some(swap)));
        assert!(!remove_our_orphan_lock(&lock));
        assert!(
            fs::symlink_metadata(&lock)
                .unwrap()
                .file_type()
                .is_symlink(),
            "symlink that replaced the lock was unlinked"
        );
        assert_eq!(
            fs::read(tmp.path().join("kept-target")).unwrap(),
            body.as_bytes()
        );
    }

    /// The name changes after the first stat and before the unlink. The
    /// second stat leaves the planted file. Unlinking on the first stat
    /// deletes it.
    #[cfg(unix)]
    #[test]
    fn an_orphan_lock_swapped_between_stat_and_unlink_stays() {
        struct ClearSwap;
        impl Drop for ClearSwap {
            fn drop(&mut self) {
                UNLINK_NAME_SWAP.with(|slot| slot.set(None));
            }
        }
        let _clear = ClearSwap;
        let tmp = tempfile::tempdir().unwrap();
        let lock = tmp.path().join("orphan.lock");
        let body = link_lock_body();
        fs::write(&lock, &body).unwrap();
        fn swap(path: &Path) {
            let aside = path.with_file_name("original-orphan-lock");
            fs::rename(path, &aside).unwrap();
            fs::write(path, b"planted-user").unwrap();
        }
        UNLINK_NAME_SWAP.with(|slot| slot.set(Some(swap)));
        assert!(!remove_our_orphan_lock(&lock));
        assert_eq!(
            fs::read(tmp.path().join("original-orphan-lock")).unwrap(),
            body.as_bytes()
        );
        assert_eq!(fs::read(&lock).unwrap(), b"planted-user");
    }

    /// The directory this rollback opened was replaced by another empty
    /// directory before the name was removed. The new directory stays.
    #[cfg(unix)]
    #[test]
    fn a_replaced_empty_directory_is_not_removed() {
        struct ClearSwap;
        impl Drop for ClearSwap {
            fn drop(&mut self) {
                UNLINK_NAME_SWAP.with(|slot| slot.set(None));
            }
        }
        let _clear = ClearSwap;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("box");
        fs::create_dir(&dir).unwrap();
        let stamp = EntryStamp::capture(&dir).unwrap();
        fn swap(path: &Path) {
            let aside = path.with_file_name("box-aside");
            fs::rename(path, &aside).unwrap();
            fs::create_dir(path).unwrap();
        }
        UNLINK_NAME_SWAP.with(|slot| slot.set(Some(swap)));
        let removed = unlink_matching(&dir, &stamp, UnlinkKind::Directory).unwrap();
        assert!(!removed);
        assert!(dir.is_dir(), "the replacement directory was removed");
        assert!(tmp.path().join("box-aside").is_dir());
    }

    /// A symlink whose own identity was stamped is not a regular file.
    /// `mode_is_file` is the check that leaves it. The early `is_file` is
    /// not on this path.
    #[cfg(unix)]
    #[test]
    fn a_symlink_stamped_as_itself_is_not_unlinked() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("target");
        fs::write(&target, link_lock_body()).unwrap();
        let link = tmp.path().join("orphan.lock");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let stamp = EntryStamp::capture(&link).unwrap();
        assert!(stamp.has_identity());
        assert!(!remove_confirmed_name(&link, &stamp).unwrap());
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read(&target).unwrap(), link_lock_body().as_bytes());
    }

    /// A FIFO is not a regular file. `before.is_file` returns before the
    /// read. That read would wait for a writer.
    #[cfg(unix)]
    #[test]
    fn an_orphan_lock_that_is_a_fifo_is_not_opened() {
        use std::os::unix::ffi::OsStrExt;
        let tmp = tempfile::tempdir().unwrap();
        let fifo = tmp.path().join("orphan.lock");
        let path_c = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: `path_c` is NUL-terminated and lives across `mkfifo`.
        let rc = unsafe { libc::mkfifo(path_c.as_ptr(), 0o600) };
        assert_eq!(rc, 0, "{}", std::io::Error::last_os_error());
        let (tx, rx) = std::sync::mpsc::channel();
        let path = fifo.clone();
        let handle = std::thread::spawn(move || {
            let removed = remove_our_orphan_lock(&path);
            let _ = tx.send(removed);
        });
        let result = rx.recv_timeout(std::time::Duration::from_secs(2));
        if result.is_err() {
            let _ = fs::OpenOptions::new().write(true).open(&fifo);
        }
        let _ = handle.join();
        match result {
            Ok(removed) => assert!(!removed, "a fifo was removed"),
            Err(_) => panic!("reading the fifo blocked"),
        }
        let meta = fs::symlink_metadata(&fifo).unwrap();
        assert!(!meta.is_file(), "the fifo was replaced");
    }

    /// `O_NOFOLLOW` refuses a symlink. Without it the open reads the target.
    /// `O_NONBLOCK` refuses a pipe. Without it the open waits for a writer.
    #[cfg(unix)]
    #[test]
    fn read_lock_body_does_not_follow_or_block() {
        use std::os::unix::ffi::OsStrExt;
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("target");
        fs::write(&target, b"target-bytes").unwrap();
        let link = tmp.path().join("lock.link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(
            read_lock_body(&link).is_none(),
            "a symlink was opened as a lock"
        );
        assert_eq!(fs::read(&target).unwrap(), b"target-bytes");

        let fifo = tmp.path().join("lock.fifo");
        let path_c = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: `path_c` is NUL-terminated and lives across `mkfifo`.
        let rc = unsafe { libc::mkfifo(path_c.as_ptr(), 0o600) };
        assert_eq!(rc, 0, "{}", std::io::Error::last_os_error());
        let (tx, rx) = std::sync::mpsc::channel();
        let path = fifo.clone();
        let handle = std::thread::spawn(move || {
            let body = read_lock_body(&path);
            let _ = tx.send(body);
        });
        let result = rx.recv_timeout(std::time::Duration::from_secs(2));
        if result.is_err() {
            let _ = fs::OpenOptions::new().write(true).open(&fifo);
        }
        let _ = handle.join();
        match result {
            Ok(body) => assert!(body.is_none(), "a fifo was read as a lock"),
            Err(_) => panic!("reading the fifo blocked"),
        }
    }

    /// The intended name and the abandoned mark use the same open as
    /// `read_lock_body`. A symlink is not followed. A pipe does not wait.
    #[cfg(unix)]
    #[test]
    fn lock_id_line_does_not_follow_or_block() {
        use std::os::unix::ffi::OsStrExt;
        let tmp = tempfile::tempdir().unwrap();
        let plain = tmp.path().join("plain.lock");
        fs::write(&plain, b"aifm-intended:notes.txt\naifm-abandoned:1\n").unwrap();
        assert_eq!(
            lock_id_line(&plain, "aifm-intended:").as_deref(),
            Some("notes.txt")
        );
        let target = tmp.path().join("target");
        fs::write(&target, b"aifm-intended:from-target\naifm-abandoned:1\n").unwrap();
        let link = tmp.path().join("lock.link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(
            lock_id_line(&link, "aifm-intended:").is_none(),
            "a symlink was opened as a lock"
        );
        assert!(
            lock_id_line(&link, "aifm-abandoned:").is_none(),
            "a symlink was opened as a lock"
        );
        assert_eq!(
            fs::read(&target).unwrap(),
            b"aifm-intended:from-target\naifm-abandoned:1\n"
        );

        let fifo = tmp.path().join("lock.fifo");
        let path_c = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: `path_c` is NUL-terminated and lives across `mkfifo`.
        let rc = unsafe { libc::mkfifo(path_c.as_ptr(), 0o600) };
        assert_eq!(rc, 0, "{}", std::io::Error::last_os_error());
        let (tx, rx) = std::sync::mpsc::channel();
        let path = fifo.clone();
        let handle = std::thread::spawn(move || {
            let line = lock_id_line(&path, "aifm-intended:");
            let _ = tx.send(line);
        });
        let result = rx.recv_timeout(std::time::Duration::from_secs(2));
        if result.is_err() {
            let _ = fs::OpenOptions::new().write(true).open(&fifo);
        }
        let _ = handle.join();
        match result {
            Ok(line) => assert!(line.is_none(), "a fifo was read as a lock"),
            Err(_) => panic!("reading the fifo blocked"),
        }
    }

    /// Windows opens the reparse point itself. The target's lock line is not
    /// the line this name returns.
    #[cfg(windows)]
    #[test]
    fn read_lock_body_does_not_follow_a_reparse_point() {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        let tmp = tempfile::tempdir().unwrap();
        let plain = tmp.path().join("plain.lock");
        fs::write(&plain, b"aifm-intended:notes.txt\n").unwrap();
        assert_eq!(
            lock_id_line(&plain, "aifm-intended:").as_deref(),
            Some("notes.txt")
        );
        let target = tmp.path().join("target");
        fs::write(&target, b"aifm-intended:from-target\n").unwrap();
        let link = tmp.path().join("lock.link");
        std::os::windows::fs::symlink_file(&target, &link).unwrap();
        let meta = fs::symlink_metadata(&link).expect("the reparse point was not created");
        assert!(
            meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0,
            "the name is not a reparse point"
        );
        assert!(
            lock_id_line(&link, "aifm-intended:").is_none(),
            "a reparse point was opened as a lock"
        );
        assert_eq!(fs::read(&target).unwrap(), b"aifm-intended:from-target\n");
    }

    /// The name matches, then another file takes it, then the name is
    /// checked again. The second check is what leaves the planted file.
    /// Windows has no parent fd, so a swap after that second check can
    /// still be deleted. That remaining gap is a platform limit.
    #[cfg(windows)]
    #[test]
    fn a_file_swapped_before_the_second_check_stays() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                CONFIRM_REMOVE_SWAP.with(|slot| slot.set(None));
            }
        }
        let _clear = Clear;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("notes.txt");
        fs::write(&path, b"ours").unwrap();
        let stamp = EntryStamp::capture(&path).unwrap();
        fn swap(path: &Path) {
            let aside = path.with_file_name("ours-aside");
            fs::rename(path, &aside).unwrap();
            fs::write(path, b"not-ours").unwrap();
        }
        CONFIRM_REMOVE_SWAP.with(|slot| slot.set(Some(swap)));
        assert!(!remove_confirmed_name(&path, &stamp));
        assert_eq!(fs::read(&path).unwrap(), b"not-ours");
        assert_eq!(fs::read(tmp.path().join("ours-aside")).unwrap(), b"ours");
    }

    /// Drop unlinks the lock this claim created. A different file at that
    /// name stays. The created lock is moved aside, so its inode stays
    /// allocated under the other name.
    #[cfg(unix)]
    #[test]
    fn a_replaced_link_copy_lock_stays_when_the_claim_drops() {
        let tmp = tempfile::tempdir().unwrap();
        let dst = tmp.path().join("notes.txt");
        let claim = link_copy_staging(&dst, false).unwrap();
        let lock = claim.lock.clone();
        let aside = tmp.path().join("original-link-lock");
        fs::rename(&lock, &aside).unwrap();
        fs::write(&lock, b"only-user").unwrap();
        drop(claim);
        assert_eq!(fs::read(&lock).unwrap(), b"only-user");
        assert!(fs::read(&aside).unwrap().starts_with(b"aifmv1\n"));
    }

    /// Drop removes the lock only when the open handle's file id is still
    /// that name. The lock is moved aside and a new file takes the name.
    /// Wine `DeleteFile` returns success without removing a name this handle
    /// still has open, and the next create keeps that file id. A rename
    /// makes a new id.
    #[cfg(windows)]
    #[test]
    fn a_replaced_link_copy_lock_stays_when_the_claim_drops() {
        let tmp = tempfile::tempdir().unwrap();
        let dst = tmp.path().join("notes.txt");
        let claim = link_copy_staging(&dst, false).unwrap();
        let lock = claim.lock.clone();
        let aside = tmp.path().join("original-link-lock");
        fs::rename(&lock, &aside).unwrap();
        fs::write(&lock, b"only-user").unwrap();
        drop(claim);
        assert_eq!(fs::read(&lock).unwrap(), b"only-user");
        assert!(fs::read(&aside).unwrap().starts_with(b"aifmv1\n"));
    }

    /// Unlink the lock and create a new file at the same name. The claim
    /// still holds the original handle, so the new file is a different
    /// inode. Drop leaves it. Wine `DeleteFile` reports success while this
    /// handle is open and leaves the name in place, so this check is Unix.
    #[cfg(unix)]
    #[test]
    fn a_recreated_link_copy_lock_stays_when_the_claim_drops() {
        let tmp = tempfile::tempdir().unwrap();
        let dst = tmp.path().join("notes.txt");
        let claim = link_copy_staging(&dst, false).unwrap();
        let lock = claim.lock.clone();
        fs::remove_file(&lock).unwrap();
        fs::write(&lock, b"recreated-user").unwrap();
        drop(claim);
        assert_eq!(fs::read(&lock).unwrap(), b"recreated-user");
    }

    /// The heartbeat updates the open lock handle. The lock is moved aside
    /// and a new file takes the name. That file keeps the mtime this test set.
    #[test]
    fn a_heartbeat_does_not_refresh_a_replaced_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let dst = tmp.path().join("notes.txt");
        let mut claim = link_copy_staging(&dst, false).unwrap();
        let lock = claim.lock.clone();
        let aside = tmp.path().join("original-lock");
        fs::rename(&lock, &aside).unwrap();
        fs::write(&lock, b"user-bytes").unwrap();
        let stamped = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        fs::OpenOptions::new()
            .write(true)
            .open(&lock)
            .unwrap()
            .set_modified(stamped)
            .unwrap();
        touch_link_lock(&claim.lock_file, &lock, &mut claim.last_touch, true).unwrap();
        let modified = fs::metadata(&lock).unwrap().modified().unwrap();
        assert_eq!(modified, stamped, "a replaced lock was refreshed");
        assert_eq!(fs::read(&lock).unwrap(), b"user-bytes");
        drop(claim);
        assert_eq!(fs::read(&lock).unwrap(), b"user-bytes");
    }

    /// Staging creation fails after the lock id is known. The name was
    /// replaced. Identity unlink leaves that file.
    #[test]
    fn a_failed_staging_keeps_a_replaced_lock() {
        struct ClearHook;
        impl Drop for ClearHook {
            fn drop(&mut self) {
                LOCK_BEFORE_STAGING.with(|slot| slot.set(None));
            }
        }
        let _clear = ClearHook;
        let _clock = ClockGuard;
        let tmp = tempfile::tempdir().unwrap();
        let dst = tmp.path().join("notes.txt");
        let secs = 1_700_000_111u64;
        set_link_copy_secs(Some(secs));
        let staging = tmp.path().join(link_copy_file_name(
            std::ffi::OsStr::new("notes.txt"),
            std::process::id(),
            secs,
            0,
        ));
        fs::write(&staging, b"occupied").unwrap();
        fn swap(path: &Path) {
            let aside = path.with_file_name("kept-original-lock");
            fs::rename(path, &aside).unwrap();
            fs::write(path, b"user-at-cleanup").unwrap();
        }
        LOCK_BEFORE_STAGING.with(|slot| slot.set(Some(swap)));
        let claim = link_copy_staging(&dst, false).unwrap();
        let lock = tmp.path().join(lock_name(&link_copy_file_name(
            std::ffi::OsStr::new("notes.txt"),
            std::process::id(),
            secs,
            0,
        )));
        assert_eq!(fs::read(&lock).unwrap(), b"user-at-cleanup");
        drop(claim);
        assert_eq!(fs::read(&lock).unwrap(), b"user-at-cleanup");
    }

    /// `saved_dev == dev` is its own check. The same inode on another device
    /// is not this lock.
    #[cfg(unix)]
    #[test]
    fn same_dev_ino_rejects_a_different_device() {
        let stamp = EntryStamp {
            key: Some(EntryKey::DevIno(11, 22)),
            size: 0,
            modified: None,
        };
        assert!(stamp.same_dev_ino(11, 22));
        assert!(
            !stamp.same_dev_ino(99, 22),
            "a different device was accepted"
        );
        assert!(
            !stamp.same_dev_ino(11, 99),
            "a different inode was accepted"
        );
    }

    /// The name becomes a FIFO after `is_file` and before the read. The open
    /// returns. `read_to_string` would wait for a writer.
    #[cfg(unix)]
    #[test]
    fn an_orphan_lock_that_becomes_a_fifo_before_the_read_stays() {
        use std::os::unix::ffi::OsStrExt;
        struct ClearSwap;
        impl Drop for ClearSwap {
            fn drop(&mut self) {
                ORPHAN_BODY_SWAP.with(|slot| slot.set(None));
            }
        }
        let _clear = ClearSwap;
        let tmp = tempfile::tempdir().unwrap();
        let lock = tmp.path().join("orphan.lock");
        fs::write(&lock, link_lock_body()).unwrap();
        fn swap(path: &Path) {
            let aside = path.with_file_name("kept-body");
            fs::rename(path, &aside).unwrap();
            let path_c = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
            // SAFETY: `path_c` is NUL-terminated and lives across `mkfifo`.
            let rc = unsafe { libc::mkfifo(path_c.as_ptr(), 0o600) };
            assert_eq!(rc, 0, "{}", std::io::Error::last_os_error());
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let path = lock.clone();
        let handle = std::thread::spawn(move || {
            // The hook is thread-local, so it has to be armed on this thread.
            ORPHAN_BODY_SWAP.with(|slot| slot.set(Some(swap)));
            let removed = remove_our_orphan_lock(&path);
            let _ = tx.send(removed);
        });
        let result = rx.recv_timeout(std::time::Duration::from_secs(2));
        if result.is_err() {
            let _ = fs::OpenOptions::new().write(true).open(&lock);
        }
        let _ = handle.join();
        match result {
            Ok(removed) => assert!(!removed, "a fifo was removed"),
            Err(_) => panic!("reading the fifo blocked"),
        }
        assert!(!fs::symlink_metadata(&lock).unwrap().is_file());
    }

    /// A user file sits at the lock name and its body is not `aifmv1`.
    /// Reclaim moves the secret and leaves that file. `remove_file` deletes it.
    #[test]
    fn a_reclaim_leaves_the_only_bytes_at_the_lock_name() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let pid = dead_pid();
        let name = format!(".aifm-reserve-{pid}-1700000000-4");
        fs::write(dir.join(&name), b"secret-bytes").unwrap();
        let lock = dir.join(format!("{name}.lock"));
        let user = b"only-user-bytes\naifm-abandoned:1\n";
        fs::write(&lock, user).unwrap();
        let _ = reclaim_link_copies_in(dir);
        assert_eq!(
            fs::read(&lock).unwrap(),
            user,
            "user lock bytes were removed"
        );
        assert_eq!(
            fs::read(dir.join("aifm-reserve-kept")).unwrap(),
            b"secret-bytes"
        );
        assert!(!dir.join(&name).exists(), "secret stayed hidden");
    }

    /// A link-copy lock with no staging file is removed only when the body is
    /// `aifmv1`, the path is a regular file, and it is still that file. A
    /// note stays. A symlink stays even when the target body is `aifmv1`:
    /// both regular-file checks have to be removed before that link is unlinked.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_link_copy_lock_without_our_body_or_a_symlink_stays() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let pid = dead_pid();
        let kept = dir.join(format!(".notes.txt.aifm-linkcopy-aifmv1-{pid}-1-0.lock"));
        let mut foreign = link_lock_body();
        assert!(foreign.starts_with("aifmv1\n"));
        foreign.replace_range(.."aifmv1\n".len(), "notes\n");
        fs::write(&kept, &foreign).unwrap();
        let user = dir.join("user-bytes.txt");
        fs::write(&user, b"keep-these-bytes").unwrap();
        let link = dir.join(format!(".other.txt.aifm-linkcopy-aifmv1-{pid}-1-1.lock"));
        link_to_file(&user, &link);
        let target_body = link_lock_body();
        let target = dir.join("aifmv1-target.txt");
        fs::write(&target, &target_body).unwrap();
        let linked = dir.join(format!(".linked.txt.aifm-linkcopy-aifmv1-{pid}-1-3.lock"));
        link_to_file(&target, &linked);
        let ours = dir.join(format!(".gone.txt.aifm-linkcopy-aifmv1-{pid}-1-2.lock"));
        fs::write(&ours, &target_body).unwrap();
        let _ = reclaim_link_copies_in(dir);
        assert_eq!(fs::read(&kept).unwrap(), foreign.as_bytes());
        assert_eq!(fs::read(&user).unwrap(), b"keep-these-bytes");
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert!(
            fs::symlink_metadata(&linked)
                .map(|meta| meta.file_type().is_symlink())
                .unwrap_or(false),
            "symlink whose target is aifmv1 was unlinked"
        );
        assert_eq!(fs::read(&target).unwrap(), target_body.as_bytes());
        assert!(!ours.exists(), "our link-copy lock was left behind");
    }

    /// The public name is a symlink when a directory is put back, and the
    /// exclusive flag is missing. The link stays. The directory stays aside.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_directory_restore_does_not_replace_a_symlink() {
        let _clear = ClearRenameFallback;
        crate::action_plan::force_rename_new_errno(libc::EOPNOTSUPP);
        let tmp = tempfile::tempdir().unwrap();
        let from = tmp.path().join("from-dir");
        fs::create_dir(&from).unwrap();
        fs::write(from.join("keep"), b"inside").unwrap();
        let target = tmp.path().join("real.txt");
        fs::write(&target, b"target").unwrap();
        let to = tmp.path().join("link-name");
        crate::action_plan::fail_next_reservation_rename(arm_directory_restore_over_symlink);
        let err = crate::action_plan::rename_new(&from, &to).unwrap_err();
        assert!(
            fs::symlink_metadata(&to).unwrap().file_type().is_symlink(),
            "{err}"
        );
        assert_eq!(fs::read(&to).unwrap(), b"target");
        assert_eq!(fs::read(&target).unwrap(), b"target");
        assert_eq!(fs::read(from.join("keep")).unwrap(), b"inside");
        // Linux `renameat` of a directory onto a symlink returns ENOTDIR, so
        // the link remains either way. The old check still calls that rename,
        // and the error is "Not a directory" instead of this one.
        let text = err.to_string();
        assert!(text.contains("reservation name taken"), "{text}");
        assert!(text.contains(".aifm-reserve-"), "{text}");
    }

    #[cfg(target_os = "linux")]
    fn arm_directory_restore_over_symlink(_from: &Path, to: &Path) -> std::io::Result<()> {
        fs::remove_dir(to)?;
        fs::create_dir(to)?;
        let target = to.parent().unwrap().join("real.txt");
        // The next exclusive rename hides this directory. The one after that
        // is the restore, and it has to take the missing-flag path.
        crate::action_plan::fail_exclusive_after(1, libc::EOPNOTSUPP);
        crate::action_plan::plant_symlink_before_directory_restore(&target);
        Ok(())
    }

    #[test]
    fn a_freed_watch_slot_is_given_to_the_next_lock() {
        let _hold = watch_gate();
        let saved = {
            let mut watch = lock_watch();
            std::mem::take(&mut *watch)
        };
        struct PutBack(std::collections::HashMap<PathBuf, LockSeen>);
        impl Drop for PutBack {
            fn drop(&mut self) {
                *lock_watch() = std::mem::take(&mut self.0);
            }
        }
        let _saved = PutBack(saved);
        let tmp = tempfile::tempdir().unwrap();
        let pid = 1u32;
        for n in 0..LOCK_WATCH_CAP {
            let intended = format!("old{n}.txt");
            let name = format!(".{intended}.aifm-linkcopy-aifmv1-{pid}-1-0");
            fs::write(tmp.path().join(&name), format!("old{n}")).unwrap();
            plant_link_lock(
                tmp.path(),
                &name,
                Some("other-computer"),
                None,
                None,
                None,
                0,
            );
            let lock = tmp.path().join(format!("{name}.lock"));
            assert!(!lock_mtime_held_still(&lock));
            rewind_lock_watch(
                &lock,
                std::time::Duration::from_secs(LINK_COPY_STALE_AFTER + 5),
            );
        }
        let next_name = format!(".aaa.txt.aifm-linkcopy-aifmv1-{pid}-1-0");
        fs::write(tmp.path().join(&next_name), b"next").unwrap();
        plant_link_lock(
            tmp.path(),
            &next_name,
            Some("other-computer"),
            None,
            None,
            None,
            0,
        );
        let next_lock = tmp.path().join(format!("{next_name}.lock"));
        let report = reclaim_link_copies_in(tmp.path());
        assert_eq!(report.restored.len(), LOCK_WATCH_CAP);
        assert!(
            tmp.path().join(&next_name).is_file(),
            "the next lock was reclaimed early"
        );
        assert_eq!(fs::read(tmp.path().join(&next_name)).unwrap(), b"next");
        assert!(
            lock_watch_contains(&next_lock),
            "a freed slot was not given to the next lock"
        );
        assert!(!lock_mtime_held_still(&next_lock));
    }

    /// `finish_open_copy` itself, without a symlink. Windows writes the time
    /// and then the read-only attribute. Once `FILE_ATTRIBUTE_READONLY` is
    /// set, `SetFileTime` is rejected, so the time has to be written first.
    /// This is the check that still passes when wine's `CopyFileExW` drops
    /// the read-only bit.
    #[test]
    fn finish_open_copy_keeps_readonly_and_mtime() {
        use std::time::Duration;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src.txt");
        let out_path = tmp.path().join("out.txt");
        fs::write(&src, b"secret").unwrap();
        fs::write(&out_path, b"secret").unwrap();
        let earlier = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        fs::File::options()
            .write(true)
            .open(&src)
            .unwrap()
            .set_modified(earlier)
            .unwrap();
        let mut perms = fs::metadata(&src).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&src, perms).unwrap();
        let meta = fs::metadata(&src).unwrap();
        let mut out = fs::File::options().write(true).open(&out_path).unwrap();
        finish_open_copy(&mut out, &meta, &src, &out_path).unwrap();
        drop(out);
        let written = fs::metadata(&out_path).unwrap();
        assert!(written.permissions().readonly());
        assert_eq!(written.modified().unwrap(), earlier);
        assert_eq!(fs::read(&out_path).unwrap(), b"secret");
    }

    #[cfg(unix)]
    struct ClearChildCreated;
    #[cfg(unix)]
    impl Drop for ClearChildCreated {
        fn drop(&mut self) {
            clear_child_file_hook();
        }
    }

    /// After the child exists, give the staging path a new identity and put
    /// the child plus a marker back. Only the child should be removed.
    #[cfg(unix)]
    fn swap_staging_after_child(child: &Path) {
        let staging = child.parent().unwrap();
        let aside = staging.with_file_name("old-staging");
        let marker = staging.join("marker.txt");
        fs::write(&marker, b"marker").unwrap();
        let child_name = child.file_name().unwrap().to_os_string();
        fs::rename(staging, &aside).unwrap();
        fs::create_dir(staging).unwrap();
        fs::rename(aside.join(&child_name), staging.join(&child_name)).unwrap();
        fs::rename(aside.join("marker.txt"), staging.join("marker.txt")).unwrap();
    }

    /// A child created inside staging is the only file removed when that
    /// staging is replaced before the copy continues.
    #[cfg(unix)]
    #[test]
    fn a_replaced_staging_drops_only_the_new_child() {
        let _clear = ClearChildCreated;
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real-dir");
        fs::create_dir(&real).unwrap();
        fs::write(real.join("kept.txt"), b"keep-target").unwrap();
        let link = tmp.path().join("link-dir");
        std::os::unix::fs::symlink("real-dir", &link).unwrap();
        let src = tmp.path().join("src-dir");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("secret.txt"), b"secret").unwrap();
        on_next_child_file(swap_staging_after_child);
        let err = copy_path_recursive(&src, &link).unwrap_err();
        assert!(lost_link_copy(&err).is_some(), "{err}");
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read(src.join("secret.txt")).unwrap(), b"secret");
        assert_eq!(fs::read(real.join("kept.txt")).unwrap(), b"keep-target");
        let mut marker = false;
        let mut stray_secret = false;
        let mut stack = vec![tmp.path().to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).unwrap() {
                let entry = entry.unwrap();
                let path = entry.path();
                let kind = fs::symlink_metadata(&path).unwrap().file_type();
                if kind.is_symlink() {
                    continue;
                }
                if entry.file_name() == "marker.txt" {
                    marker = true;
                }
                if entry.file_name() == "secret.txt" && !path.starts_with(&src) {
                    stray_secret = true;
                }
                if kind.is_dir() {
                    stack.push(path);
                }
            }
        }
        assert!(marker, "the marker in the replaced staging was removed");
        assert!(!stray_secret, "the new child file was left behind");
    }

    #[cfg(unix)]
    struct ClearLockBody;
    #[cfg(unix)]
    impl Drop for ClearLockBody {
        fn drop(&mut self) {
            clear_lock_body_failure();
        }
    }

    /// A lock whose body cannot be written is removed, and the copy stops.
    #[cfg(unix)]
    #[test]
    fn a_failed_lock_body_removes_the_lock_and_stops_the_copy() {
        let _clear = ClearLockBody;
        fail_next_lock_body();
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real.txt");
        let link = tmp.path().join("link.txt");
        let src = tmp.path().join("src.txt");
        fs::write(&real, b"keep-target").unwrap();
        fs::write(&src, b"new-bytes").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let err = copy_path_recursive(&src, &link).unwrap_err();
        assert!(err.contains("lock body"), "{err}");
        assert_eq!(fs::read_link(&link).unwrap(), real);
        assert_eq!(fs::read(&real).unwrap(), b"keep-target");
        for entry in fs::read_dir(tmp.path()).unwrap() {
            let name = entry.unwrap().file_name();
            let text = name.to_string_lossy();
            assert!(!text.ends_with(".lock"), "{text}");
            assert!(!text.contains("aifm-linkcopy"), "{text}");
        }
    }

    /// A failed lock write, or a stamp read that fails again inside cleanup,
    /// deletes only the file this handle created. A file that took the name
    /// while the handle was open stays. The device half of `(dev, ino)` is
    /// part of that check. Cleanup unlinks before it closes the handle.
    #[test]
    fn a_failed_lock_keeps_a_file_that_took_the_name() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                LOCK_BODY_FAILS.with(|slot| slot.set(false));
                LOCK_STAMP_FAILS_LEFT.with(|slot| slot.set(0));
                LOCK_FAIL_SWAP.with(|slot| slot.set(None));
                DISCARD_TOOK_UNSTAMPED.with(|slot| slot.set(false));
                LOCK_UNLINK_SAW_OPEN_HANDLE.with(|slot| slot.set(false));
            }
        }
        let _clear = Clear;
        let _clock = ClockGuard;
        set_link_copy_secs(Some(1_700_000_222));
        #[cfg(unix)]
        {
            let stamp = EntryStamp {
                key: Some(EntryKey::DevIno(11, 22)),
                size: 0,
                modified: None,
            };
            assert!(stamp.same_dev_ino(11, 22));
            assert!(
                !stamp.same_dev_ino(99, 22),
                "a different device was accepted"
            );
        }
        fn take_the_name(path: &Path) {
            let aside = path.with_file_name("kept-original-lock");
            fs::rename(path, &aside).unwrap();
            fs::write(path, b"user-after-failed-lock").unwrap();
        }
        // `stamp_fails` is how many `lock_stamp_of` calls fail. The id case
        // fails the call in `link_copy_staging` and the call in
        // `discard_created_lock`, so cleanup takes the unstamped branch.
        let cases = [
            (
                "write",
                true,
                0u8,
                false,
                "lock body",
                "a replaced lock was removed after a failed write",
            ),
            (
                "id",
                false,
                2,
                true,
                "lock file id",
                "a replaced lock was removed after a failed id",
            ),
        ];
        for (name, fail_body, stamp_fails, unstamped, needle, kept) in cases {
            LOCK_BODY_FAILS.with(|slot| slot.set(fail_body));
            LOCK_STAMP_FAILS_LEFT.with(|slot| slot.set(stamp_fails));
            LOCK_FAIL_SWAP.with(|slot| slot.set(Some(take_the_name)));
            DISCARD_TOOK_UNSTAMPED.with(|slot| slot.set(false));
            LOCK_UNLINK_SAW_OPEN_HANDLE.with(|slot| slot.set(false));
            let tmp = tempfile::tempdir().unwrap();
            let link = tmp.path().join("notes.txt");
            fs::write(&link, b"keep-me").unwrap();
            let err = match link_copy_staging(&link, false) {
                Err(err) => err,
                Ok(_) => panic!("{name}: the lock failure was ignored"),
            };
            assert!(err.contains(needle), "{name}: {err}");
            assert_eq!(
                DISCARD_TOOK_UNSTAMPED.with(|slot| slot.get()),
                unstamped,
                "{name}: unstamped cleanup was {}",
                if unstamped { "skipped" } else { "taken" }
            );
            let lock = tmp.path().join(lock_name(&link_copy_file_name(
                std::ffi::OsStr::new("notes.txt"),
                std::process::id(),
                1_700_000_222,
                0,
            )));
            let body = fs::read(&lock).unwrap_or_else(|err| panic!("{kept}: {err}"));
            assert_eq!(body, b"user-after-failed-lock", "{name}");
            assert!(
                LOCK_UNLINK_SAW_OPEN_HANDLE.with(|slot| slot.get()),
                "{name}: the lock handle was closed before the unlink"
            );
            let aside = tmp.path().join("kept-original-lock");
            assert!(
                aside.is_file(),
                "{name}: the original lock was not kept aside"
            );
            if unstamped {
                let original = fs::read(&aside).unwrap();
                assert!(
                    original.starts_with(b"aifmv1"),
                    "{name}: {}",
                    String::from_utf8_lossy(&original)
                );
            }
        }
    }

    /// `lock_stamp_of` failed and the open handle's id cannot be read.
    /// Cleanup does not `remove_file` the lock path. A file that took the
    /// name while the handle was open stays. The id case above still has a
    /// readable handle id, so it never takes this branch.
    #[test]
    fn a_lock_with_no_open_id_is_not_deleted_by_path() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                LOCK_STAMP_FAILS_LEFT.with(|slot| slot.set(0));
                LOCK_FAIL_SWAP.with(|slot| slot.set(None));
                DISCARD_TOOK_UNSTAMPED.with(|slot| slot.set(false));
                LOCK_UNLINK_SAW_OPEN_HANDLE.with(|slot| slot.set(false));
                OPEN_HANDLE_ID_HIDDEN.with(|slot| slot.set(false));
            }
        }
        let _clear = Clear;
        fn take_the_name(path: &Path) {
            let aside = path.with_file_name("kept-original-lock");
            fs::rename(path, &aside).unwrap();
            fs::write(path, b"user-after-failed-lock").unwrap();
        }
        LOCK_STAMP_FAILS_LEFT.with(|slot| slot.set(2));
        LOCK_FAIL_SWAP.with(|slot| slot.set(Some(take_the_name)));
        OPEN_HANDLE_ID_HIDDEN.with(|slot| slot.set(true));
        DISCARD_TOOK_UNSTAMPED.with(|slot| slot.set(false));
        LOCK_UNLINK_SAW_OPEN_HANDLE.with(|slot| slot.set(false));
        let tmp = tempfile::tempdir().unwrap();
        let link = tmp.path().join("notes.txt");
        fs::write(&link, b"keep-me").unwrap();
        let err = match link_copy_staging(&link, false) {
            Err(err) => err,
            Ok(_) => panic!("the lock failure was ignored"),
        };
        assert!(err.contains("lock file id"), "{err}");
        assert!(
            DISCARD_TOOK_UNSTAMPED.with(|slot| slot.get()),
            "unstamped cleanup was skipped"
        );
        assert!(
            !LOCK_UNLINK_SAW_OPEN_HANDLE.with(|slot| slot.get()),
            "a handle with no id was unlinked"
        );
        let aside = fs::read(tmp.path().join("kept-original-lock")).unwrap();
        assert!(
            aside.starts_with(b"aifmv1"),
            "{}",
            String::from_utf8_lossy(&aside)
        );
        let lock = fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .find(|path| {
                fs::read(path).ok().as_deref() == Some(b"user-after-failed-lock".as_slice())
            })
            .expect("the planted lock was deleted");
        assert!(
            lock.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .ends_with(".lock"),
            "{lock:?}"
        );
    }

    /// `unlinkat` did not remove the lock. The error reaches the caller.
    /// Ignoring that result and deleting by path would remove the lock.
    #[cfg(unix)]
    #[test]
    fn an_unlinkat_failure_is_reported() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                LOCK_BODY_FAILS.with(|slot| slot.set(false));
                UNLINKAT_FAILS.with(|slot| slot.set(false));
            }
        }
        let _clear = Clear;
        let _clock = ClockGuard;
        set_link_copy_secs(Some(1_700_000_333));
        LOCK_BODY_FAILS.with(|slot| slot.set(true));
        UNLINKAT_FAILS.with(|slot| slot.set(true));
        let tmp = tempfile::tempdir().unwrap();
        let link = tmp.path().join("notes.txt");
        fs::write(&link, b"keep-me").unwrap();
        let err = match link_copy_staging(&link, false) {
            Err(err) => err,
            Ok(_) => panic!("the lock failure was ignored"),
        };
        assert!(err.contains("lock body"), "{err}");
        assert!(
            err.contains("unlinkat failed"),
            "unlinkat failure was discarded: {err}"
        );
        let lock = tmp.path().join(lock_name(&link_copy_file_name(
            std::ffi::OsStr::new("notes.txt"),
            std::process::id(),
            1_700_000_333,
            0,
        )));
        assert!(lock.is_file(), "the lock was removed after unlinkat failed");
    }

    #[cfg(unix)]
    fn linkcopy_names(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .filter_map(|entry| {
                let name = entry.ok()?.file_name();
                let text = name.to_string_lossy().into_owned();
                text.contains("aifm-linkcopy").then_some(text)
            })
            .collect()
    }
}

#[cfg(test)]
mod zip_tests {
    use super::{pack_to_zip, unused_zip_path};

    #[test]
    fn pack_to_zip_does_not_replace_an_existing_archive() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("notes.txt");
        std::fs::write(&src, b"notes").unwrap();
        let dest = tmp.path().join("notes.txt.zip");
        std::fs::write(&dest, b"keep").unwrap();
        let err = pack_to_zip(&[src], &dest).unwrap_err();
        assert!(err.contains("notes.txt.zip"), "{err}");
        assert_eq!(std::fs::read(&dest).unwrap(), b"keep");
    }

    /// A symlink is not followed into the archive, and its target is unchanged.
    #[cfg(unix)]
    #[test]
    fn pack_to_zip_does_not_follow_a_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real.txt");
        std::fs::write(&real, b"REAL-BYTES").unwrap();
        let secret = tmp.path().join("secret.txt");
        std::fs::write(&secret, b"SECRET-BYTES-MUST-STAY").unwrap();
        let link = tmp.path().join("link.txt");
        std::os::unix::fs::symlink(&secret, &link).unwrap();
        let dest = tmp.path().join("out.zip");
        let report = pack_to_zip(&[real, link], &dest).unwrap();
        assert_eq!(report.files, 1);
        assert_eq!(report.skipped_links, 1);
        let file = std::fs::File::open(&dest).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let mut bodies = Vec::new();
        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).unwrap();
            let mut body = String::new();
            std::io::Read::read_to_string(&mut entry, &mut body).unwrap();
            bodies.push((entry.name().to_string(), body));
        }
        assert!(
            bodies
                .iter()
                .any(|(name, body)| name.ends_with("real.txt") && body == "REAL-BYTES"),
            "{bodies:?}"
        );
        assert!(
            bodies.iter().all(|(_, body)| !body.contains("SECRET")),
            "{bodies:?}"
        );
        assert_eq!(std::fs::read(&secret).unwrap(), b"SECRET-BYTES-MUST-STAY");
    }

    /// The archive path goes through a symlink directory. The zip must not
    /// appear in the directory that link points at.
    #[cfg(unix)]
    #[test]
    fn pack_to_zip_does_not_create_through_a_directory_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tmp.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let link = tmp.path().join("via");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let src = tmp.path().join("notes.txt");
        std::fs::write(&src, b"notes").unwrap();
        let dest = link.join("out.zip");
        let err = pack_to_zip(&[src], &dest).unwrap_err();
        assert!(err.contains("link"), "{err}");
        assert!(!outside.join("out.zip").exists());
        assert!(!dest.exists());
    }

    #[test]
    fn create_directory_refuses_an_empty_or_relative_destination() {
        let name = format!("aifm-refuse-{}", std::process::id());
        assert!(super::create_directory(std::path::Path::new("")).is_err());
        assert!(super::create_directory(std::path::Path::new(".")).is_err());
        assert!(super::create_directory(std::path::Path::new(&name)).is_err());
        assert!(!std::env::current_dir().unwrap().join(&name).exists());
    }

    #[test]
    fn pack_to_zip_refuses_a_relative_destination() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("notes.txt");
        std::fs::write(&src, b"notes").unwrap();
        let err = pack_to_zip(&[src], std::path::Path::new("out.zip")).unwrap_err();
        assert!(err.contains("absolute"), "{err}");
        assert!(!std::env::current_dir().unwrap().join("out.zip").exists());
    }

    #[test]
    fn unused_zip_path_skips_names_that_exist() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(
            unused_zip_path(tmp.path(), "selection"),
            tmp.path().join("selection.zip")
        );
        std::fs::write(tmp.path().join("selection.zip"), b"a").unwrap();
        assert_eq!(
            unused_zip_path(tmp.path(), "selection"),
            tmp.path().join("selection (2).zip")
        );
        std::fs::write(tmp.path().join("selection (2).zip"), b"b").unwrap();
        assert_eq!(
            unused_zip_path(tmp.path(), "selection"),
            tmp.path().join("selection (3).zip")
        );
    }

    /// The name is already chosen. A file that appears before `create_new`
    /// keeps its bytes.
    #[test]
    fn a_file_that_appears_before_create_new_keeps_its_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("notes.txt");
        std::fs::write(&src, b"notes").unwrap();
        let dest = tmp.path().join("notes.txt.zip");
        super::occupy_zip_before_create(b"keep");
        let err = pack_to_zip(&[src], &dest).unwrap_err();
        assert!(err.contains("notes.txt.zip"), "{err}");
        assert_eq!(std::fs::read(&dest).unwrap(), b"keep");
    }

    /// `finish` fails. The partial archive this call created is removed.
    #[test]
    fn a_failed_finish_removes_the_partial_archive() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("notes.txt");
        std::fs::write(&src, b"notes").unwrap();
        let dest = tmp.path().join("notes.txt.zip");
        super::fail_next_zip_finish();
        let err = pack_to_zip(&[src], &dest).unwrap_err();
        assert!(
            err.contains("zip finish failed"),
            "finish did not fail: {err}"
        );
        assert!(!dest.exists(), "the partial archive was left behind");
    }

    /// `finish` fails after another file has taken the name. That file stays.
    /// On Windows the hook runs before the file id is read, so removing the
    /// id comparison deletes `keep`.
    #[cfg(any(unix, windows))]
    #[test]
    fn a_failed_finish_does_not_remove_a_different_file() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                super::UNLINK_NAME_SWAP.with(|slot| slot.set(None));
                super::clear_zip_test_hooks();
            }
        }
        let _clear = Clear;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("notes.txt");
        std::fs::write(&src, b"notes").unwrap();
        let dest = tmp.path().join("notes.txt.zip");
        super::fail_next_zip_finish();
        super::UNLINK_NAME_SWAP.with(|slot| slot.set(Some(plant_keep)));
        let err = pack_to_zip(std::slice::from_ref(&src), &dest).unwrap_err();
        assert!(err.contains("zip finish failed"), "{err}");
        assert_eq!(std::fs::read(&dest).unwrap(), b"keep");
    }

    #[cfg(any(unix, windows))]
    fn plant_keep(path: &std::path::Path) {
        // Rename keeps the original inode alive, so the new file cannot reuse
        // it and look like the archive `create_new` opened.
        let aside = path.with_file_name("partial-zip-aside");
        let _ = std::fs::rename(path, aside);
        let _ = std::fs::write(path, b"keep");
    }

    /// The name is unlinked, so its inode can be reused once no fd holds it.
    /// The cloned fd is still open across `unlinkat`, and `keep` stays. Closing
    /// that fd first lets this filesystem reuse the inode, and `keep` is removed.
    #[cfg(unix)]
    #[test]
    fn a_released_inode_is_not_reused_while_the_fd_is_held() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                super::UNLINK_NAME_SWAP.with(|slot| slot.set(None));
                super::clear_zip_test_hooks();
            }
        }
        let _clear = Clear;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("notes.txt");
        std::fs::write(&src, b"notes").unwrap();
        let dest = tmp.path().join("notes.txt.zip");
        super::fail_next_zip_finish();
        super::UNLINK_NAME_SWAP.with(|slot| slot.set(Some(release_inode)));
        let err = pack_to_zip(std::slice::from_ref(&src), &dest).unwrap_err();
        assert!(err.contains("zip finish failed"), "{err}");
        assert_eq!(std::fs::read(&dest).unwrap(), b"keep");
    }

    #[cfg(unix)]
    fn release_inode(path: &std::path::Path) {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::write(path, b"keep");
    }

    #[test]
    fn a_finished_archive_is_left_in_place() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("notes.txt");
        std::fs::write(&src, b"notes").unwrap();
        let dest = tmp.path().join("notes.txt.zip");
        assert_eq!(pack_to_zip(&[src], &dest).unwrap().files, 1);
        assert!(dest.is_file());
        assert!(dest.metadata().unwrap().len() > 0);
    }

    /// A write that fails before `finish` must not leave the partial archive.
    #[test]
    fn a_failed_write_removes_the_partial_archive() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("notes.txt");
        std::fs::write(&src, b"notes").unwrap();
        let dest = tmp.path().join("notes.txt.zip");
        super::fail_next_zip_write();
        let err = pack_to_zip(&[src], &dest).unwrap_err();
        assert!(
            err.contains("zip write failed"),
            "the write failure was hidden: {err}"
        );
        assert!(!dest.exists(), "the partial archive was left behind");
    }

    /// Unlink of the file we created failed. The error text says so.
    #[cfg(unix)]
    #[test]
    fn a_failed_unlink_is_included_in_the_error() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                super::UNLINKAT_FAILS.with(|slot| slot.set(false));
                super::clear_zip_test_hooks();
            }
        }
        let _clear = Clear;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("notes.txt");
        std::fs::write(&src, b"notes").unwrap();
        let dest = tmp.path().join("notes.txt.zip");
        super::fail_next_zip_finish();
        super::UNLINKAT_FAILS.with(|slot| slot.set(true));
        let err = pack_to_zip(&[src], &dest).unwrap_err();
        assert!(
            err.contains("zip finish failed"),
            "the finish error was dropped: {err}"
        );
        assert!(
            err.contains("unlinkat failed"),
            "the unlink failure was dropped: {err}"
        );
        assert!(
            dest.is_file(),
            "the partial archive was removed after unlink failed"
        );
    }

    /// The parent directory cannot be opened. That is an error, and the
    /// partial archive is still there.
    #[cfg(unix)]
    #[test]
    fn a_parent_open_failure_is_included_in_the_error() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                super::UNLINK_BEFORE_PARENT_OPEN.with(|slot| slot.set(None));
                super::clear_zip_test_hooks();
            }
        }
        let _clear = Clear;
        let tmp = tempfile::tempdir().unwrap();
        let stage = tmp.path().join("stage");
        std::fs::create_dir(&stage).unwrap();
        let src = stage.join("notes.txt");
        std::fs::write(&src, b"notes").unwrap();
        let dest = stage.join("notes.txt.zip");
        super::fail_next_zip_finish();
        super::UNLINK_BEFORE_PARENT_OPEN.with(|slot| slot.set(Some(seal_parent)));
        let err = pack_to_zip(std::slice::from_ref(&src), &dest).unwrap_err();
        assert!(
            err.contains("zip finish failed"),
            "the finish error was dropped: {err}"
        );
        assert!(
            err.contains("open parent failed"),
            "the parent open failure was dropped: {err}"
        );
        let kept = tmp.path().join("stage-aside").join("notes.txt.zip");
        assert!(
            kept.is_file(),
            "the partial archive was removed though its parent could not be opened"
        );
    }

    #[cfg(unix)]
    fn seal_parent(path: &std::path::Path) {
        let parent = path.parent().unwrap();
        let aside = parent.with_file_name("stage-aside");
        std::fs::rename(parent, &aside).unwrap();
        std::fs::write(parent, b"not-a-dir").unwrap();
    }

    /// The first `finish` fails on the central directory. Drop's second
    /// finalize writes a readable archive, and that file is still removed.
    /// The error is the first one.
    #[test]
    fn a_successful_drop_finish_still_removes_the_archive() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                super::ZIP_BEFORE_DISCARD.with(|slot| slot.set(None));
                super::clear_zip_test_hooks();
                DROP_NOTES_READS.with(|slot| slot.set(0));
            }
        }
        let _clear = Clear;
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("notes.txt");
        std::fs::write(&src, b"notes").unwrap();
        let dest = tmp.path().join("notes.txt.zip");
        // This thread may have run another test. The count has to start here.
        DROP_NOTES_READS.with(|slot| slot.set(0));
        super::fail_next_zip_finish_once();
        super::ZIP_BEFORE_DISCARD.with(|slot| slot.set(Some(assert_drop_wrote_notes)));
        let err = pack_to_zip(&[src], &dest).unwrap_err();
        assert!(
            err.contains("zip finish failed"),
            "the first finish error was dropped: {err}"
        );
        assert_eq!(
            DROP_NOTES_READS.with(|slot| slot.get()),
            1,
            "the readable-archive check did not run once"
        );
        assert!(!dest.exists(), "the archive Drop finished was left behind");
    }

    // This thread only. A process-wide counter would mix parallel tests.
    thread_local! {
        static DROP_NOTES_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// Drop has already finalized. `notes.txt` has to be readable before the
    /// guard deletes the file.
    fn assert_drop_wrote_notes(path: &std::path::Path) {
        let file = std::fs::File::open(path).expect("Drop left no archive to read");
        let mut archive = zip::ZipArchive::new(file).expect("Drop did not write an EOCD");
        let mut entry = archive
            .by_name("notes.txt")
            .expect("Drop's archive has no notes.txt");
        let mut body = String::new();
        std::io::Read::read_to_string(&mut entry, &mut body).unwrap();
        assert_eq!(body, "notes");
        DROP_NOTES_READS.with(|slot| slot.set(slot.get().saturating_add(1)));
    }
}

#[cfg(all(test, unix))]
mod combine_mode_tests {
    use super::combine_file_parts_choice;
    use crate::fs_safe::PlaceChoice;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn combining_over_a_0600_file_keeps_that_mode() {
        let tmp = tempfile::tempdir().unwrap();
        let part = tmp.path().join("bundle.001");
        std::fs::write(&part, b"joined").unwrap();
        let output = tmp.path().join("bundle");
        std::fs::write(&output, b"old").unwrap();
        std::fs::set_permissions(&output, std::fs::Permissions::from_mode(0o600)).unwrap();
        combine_file_parts_choice(&part, &output, PlaceChoice::Overwrite).unwrap();
        assert_eq!(std::fs::read(&output).unwrap(), b"joined");
        let mode = std::fs::symlink_metadata(&output)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "combine widened 0600 to {mode:o}");
    }
}

#[cfg(test)]
mod relative_destination_tests {
    use super::*;

    #[test]
    fn copy_and_move_refuse_a_relative_destination() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("note.txt");
        std::fs::write(&src, b"note").unwrap();
        let copy_err = copy_path_recursive(&src, Path::new("relative-copy.txt")).unwrap_err();
        assert!(copy_err.to_string().contains("absolute"), "{copy_err}");
        let move_err = move_path(&src, Path::new("relative-move.txt")).unwrap_err();
        assert!(move_err.to_string().contains("absolute"), "{move_err}");
        assert_eq!(std::fs::read(&src).unwrap(), b"note");
        assert!(!Path::new("relative-copy.txt").exists());
        assert!(!Path::new("relative-move.txt").exists());
    }

    #[test]
    fn short_archive_names_are_archives() {
        for name in ["pack.txz", "pack.tbz2", "pack.tzst", "pack.tar.xz"] {
            assert_eq!(
                FileCategory::from_path(Path::new(name), false),
                FileCategory::Archive,
                "{name}"
            );
        }
    }
}

#[cfg(test)]
mod split_and_move_regression_tests {
    use super::*;

    fn write_bytes(path: &Path, bytes: &[u8]) {
        fs::write(path, bytes).unwrap();
    }

    /// An existing `.002` file is not this split's part. A failed split must
    /// leave it, and must still roll back the `.001` this call created.
    #[test]
    fn split_failure_keeps_an_existing_part_file() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("data.bin");
        write_bytes(&source, &vec![7u8; 2 * 1024 * 1024]);
        let victim = tmp.path().join("data.bin.002");
        write_bytes(&victim, b"keep-me");

        let err = split_file_into_parts(&source, 1024 * 1024).unwrap_err();
        assert!(
            victim.is_file(),
            "existing .002 was deleted after split failed: {err}"
        );
        assert_eq!(fs::read(&victim).unwrap(), b"keep-me");
        assert!(source.is_file(), "the source file must stay");
        assert!(
            !tmp.path().join("data.bin.001").exists(),
            "the part this split created should be rolled back"
        );
    }

    /// An existing `.002` folder is not this split's part. Recursive delete
    /// must not empty it when `create_new` fails.
    #[test]
    fn split_failure_keeps_an_existing_part_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("data.bin");
        write_bytes(&source, &vec![7u8; 2 * 1024 * 1024]);
        let victim = tmp.path().join("data.bin.002");
        fs::create_dir(&victim).unwrap();
        write_bytes(&victim.join("inside.txt"), b"nested");

        let err = split_file_into_parts(&source, 1024 * 1024).unwrap_err();
        assert!(
            victim.is_dir(),
            "existing .002 folder was deleted after split failed: {err}"
        );
        assert_eq!(fs::read(victim.join("inside.txt")).unwrap(), b"nested");
        assert!(source.is_file(), "the source file must stay");
        assert!(
            !tmp.path().join("data.bin.001").exists(),
            "the part this split created should be rolled back"
        );
    }

    /// The pre-check names the occupied part and fails before any part is
    /// written. `create_new` alone reports `the name exists` without the path.
    #[test]
    fn split_precheck_fails_before_creating_any_part() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("data.bin");
        write_bytes(&source, &vec![7u8; 2 * 1024 * 1024]);
        let victim = tmp.path().join("data.bin.002");
        write_bytes(&victim, b"keep-me");

        let err = split_file_into_parts(&source, 1024 * 1024).unwrap_err();
        assert!(
            err.contains(&victim.display().to_string()),
            "pre-check did not name the occupied part: {err}"
        );
        assert_eq!(fs::read(&victim).unwrap(), b"keep-me");
        assert!(
            !tmp.path().join("data.bin.001").exists(),
            "pre-check created a part before failing: {err}"
        );
        assert!(source.is_file(), "the source file must stay");
    }

    /// Pre-check skipped: `.001` is created, then `.002` `create_new` fails.
    /// Rollback must keep the foreign `.002` file.
    #[test]
    fn split_write_without_precheck_keeps_an_existing_part_file() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("data.bin");
        write_bytes(&source, &vec![7u8; 2 * 1024 * 1024]);
        let victim = tmp.path().join("data.bin.002");
        write_bytes(&victim, b"keep-me");
        let mut file = crate::fs_safe::open_regular(&source, true).unwrap();
        let base = split_series_base(&source).unwrap();

        let err = write_split_parts(&mut file, &base, 1024 * 1024).unwrap_err();
        assert!(
            victim.is_file(),
            "rollback deleted the existing .002 file: {err}"
        );
        assert_eq!(fs::read(&victim).unwrap(), b"keep-me");
        assert!(source.is_file(), "the source file must stay");
        assert!(
            !tmp.path().join("data.bin.001").exists(),
            "the part this write created should be rolled back"
        );
    }

    /// Same rollback path when the occupied `.002` name is a folder.
    #[test]
    fn split_write_without_precheck_keeps_an_existing_part_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("data.bin");
        write_bytes(&source, &vec![7u8; 2 * 1024 * 1024]);
        let victim = tmp.path().join("data.bin.002");
        fs::create_dir(&victim).unwrap();
        write_bytes(&victim.join("inside.txt"), b"nested");
        let mut file = crate::fs_safe::open_regular(&source, true).unwrap();
        let base = split_series_base(&source).unwrap();

        let err = write_split_parts(&mut file, &base, 1024 * 1024).unwrap_err();
        assert!(
            victim.is_dir(),
            "rollback deleted the existing .002 folder: {err}"
        );
        assert_eq!(fs::read(victim.join("inside.txt")).unwrap(), b"nested");
        assert!(source.is_file(), "the source file must stay");
        assert!(
            !tmp.path().join("data.bin.001").exists(),
            "the part this write created should be rolled back"
        );
    }

    /// Same volume, destination folder is not empty. Rename fails with
    /// `ENOTEMPTY`. Copying into that folder would overwrite `keep.txt`.
    #[test]
    fn move_path_does_not_merge_onto_a_nonempty_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dst).unwrap();
        write_bytes(&src.join("from_src.txt"), b"src-overwrite");
        write_bytes(&dst.join("keep.txt"), b"keep-bytes");

        let err = move_path(&src, &dst).unwrap_err();
        assert!(
            src.join("from_src.txt").is_file(),
            "source folder was removed after a same-volume rename failure: {err}"
        );
        assert_eq!(
            fs::read(src.join("from_src.txt")).unwrap(),
            b"src-overwrite"
        );
        assert_eq!(fs::read(dst.join("keep.txt")).unwrap(), b"keep-bytes");
        assert!(
            !dst.join("from_src.txt").exists(),
            "the destination folder was merged: {err}"
        );
    }

    /// Toolchain 1.88 reports a cross-device rename as `CrossesDevices`.
    /// The raw Unix `EXDEV` and Windows `ERROR_NOT_SAME_DEVICE` codes match too.
    #[test]
    fn rename_crosses_devices_detects_cross_volume_errors() {
        let crosses = std::io::Error::from(std::io::ErrorKind::CrossesDevices);
        assert!(rename_crosses_devices(&crosses));
        #[cfg(unix)]
        {
            let exdev = std::io::Error::from_raw_os_error(libc::EXDEV);
            assert!(rename_crosses_devices(&exdev));
            let not_empty = std::io::Error::from_raw_os_error(libc::ENOTEMPTY);
            assert!(!rename_crosses_devices(&not_empty));
            let denied = std::io::Error::from_raw_os_error(libc::EACCES);
            assert!(!rename_crosses_devices(&denied));
        }
        #[cfg(windows)]
        {
            let not_same = std::io::Error::from_raw_os_error(17);
            assert!(rename_crosses_devices(&not_same));
            let denied = std::io::Error::from_raw_os_error(5);
            assert!(!rename_crosses_devices(&denied));
        }
        let other = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert!(!rename_crosses_devices(&other));
    }

    /// Parent of the source is not writable, so rename fails with `EACCES`.
    /// The destination file must stay as it was.
    #[cfg(unix)]
    #[test]
    fn move_path_permission_denied_leaves_the_destination() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let parent = tmp.path().join("srcparent");
        fs::create_dir(&parent).unwrap();
        let src = parent.join("file.txt");
        let dst = tmp.path().join("file.txt");
        write_bytes(&src, b"source-bytes");
        write_bytes(&dst, b"dest-bytes");
        let Some(_guard) = crate::test_perm::readonly_dir_or_skip(
            &parent,
            "move_path_permission_denied_leaves_the_destination",
        ) else {
            return;
        };

        let err = move_path(&src, &dst).unwrap_err();
        assert_eq!(
            fs::read(&dst).unwrap(),
            b"dest-bytes",
            "destination was overwritten after permission denied: {err}"
        );
        let mut perms = fs::metadata(&parent).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&parent, perms).unwrap();
        assert_eq!(fs::read(&src).unwrap(), b"source-bytes");
    }
}

#[cfg(test)]
mod listed_path_index_tests {
    use super::*;

    fn listed_refs(paths: &[PathBuf]) -> Vec<&Path> {
        paths.iter().map(PathBuf::as_path).collect()
    }

    fn assert_pick_matches(stored: &Path, listed: &[PathBuf]) {
        let refs = listed_refs(listed);
        let index = ListedPathIndex::from_paths(refs.iter().copied());
        assert_eq!(
            index.pick(stored),
            pick_listed_path(stored, &refs),
            "stored={} listed={listed:?}",
            stored.display()
        );
    }

    #[test]
    fn indexed_pick_matches_pick_listed_path_for_spelling_rules() {
        let lower = PathBuf::from("folder/a.txt");
        let upper = PathBuf::from("folder/A.txt");
        let listed = vec![lower.clone(), upper.clone()];
        for stored in [
            "folder/a.txt",
            "folder/A.txt",
            "folder/A.TXT",
            "./folder/a.txt",
            "folder/a.txt/",
            "folder/./a.txt",
            "folder/b.txt",
            "folder/a.txt/..",
        ] {
            assert_pick_matches(Path::new(stored), &listed);
        }
        assert_eq!(
            ListedPathIndex::from_paths(listed.iter().map(PathBuf::as_path))
                .pick(Path::new("folder/a.txt")),
            Some(lower.as_path())
        );
        assert_eq!(
            ListedPathIndex::from_paths([lower.as_path()]).pick(Path::new("folder/A.TXT")),
            Some(lower.as_path())
        );
        let both = ListedPathIndex::from_paths(listed.iter().map(PathBuf::as_path));
        assert_eq!(both.pick(Path::new("folder/A.txt")), Some(upper.as_path()));
        assert_eq!(
            both.pick(Path::new("folder/a.TXT")),
            Some(lower.as_path()),
            "the first case-only candidate in list order"
        );
    }

    #[test]
    fn indexed_pick_matches_pick_listed_path_on_random_lists() {
        let mut seed = 0xC0FFEE_u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            seed
        };
        let names = ["a.txt", "A.txt", "b.txt", "B.TXT", "c.dat", "Readme"];
        for _ in 0..2000 {
            let mut listed = Vec::new();
            let count = 20 + (next() as usize % 40);
            for i in 0..count {
                let name = names[next() as usize % names.len()];
                listed.push(PathBuf::from(format!("dir{}/{name}", i % 5)));
            }
            let stored_name = names[next() as usize % names.len()];
            let stored = match next() % 5 {
                0 => PathBuf::from(format!("dir0/{stored_name}")),
                1 => PathBuf::from(format!("./dir1/{stored_name}")),
                2 => PathBuf::from(format!("dir2/{stored_name}/")),
                3 => PathBuf::from(format!("dir3/{}", stored_name.to_lowercase())),
                _ => PathBuf::from("dir4/missing.txt"),
            };
            assert_pick_matches(&stored, &listed);
        }
    }

    #[test]
    fn indexed_pick_of_two_thousand_paths_does_not_compare_every_pair() {
        let listed: Vec<PathBuf> = (0..2000)
            .map(|i| PathBuf::from(format!("folder/file{i:04}.txt")))
            .collect();
        let index = ListedPathIndex::from_paths(listed.iter().map(PathBuf::as_path));
        reset_path_compare_counts();
        for path in &listed {
            assert_eq!(index.pick(path), Some(path.as_path()));
            let folded = PathBuf::from(path.to_string_lossy().to_uppercase());
            assert_eq!(index.pick(&folded), Some(path.as_path()));
        }
        assert_eq!(
            paths_match_ignore_case_calls(),
            0,
            "the index still walked every listed path with paths_match_ignore_case"
        );
        assert_eq!(same_entry_calls(), 0);
    }

    #[test]
    fn preferring_a_case_only_candidate_disagrees_with_the_index() {
        let lower = PathBuf::from("folder/a.txt");
        let upper = PathBuf::from("folder/A.txt");
        // The case-only sibling is listed first, so the first ignore-case hit
        // is not the exact spelling. The order is written here, not read from disk.
        let listed = [lower.as_path(), upper.as_path()];
        let index = ListedPathIndex::from_paths(listed);
        let stored = upper.as_path();
        assert_eq!(index.pick(stored), Some(stored));
        let case_first = listed
            .iter()
            .copied()
            .find(|path| paths_match_ignore_case(path, stored));
        assert_eq!(case_first, listed.first().copied());
        assert_ne!(case_first, Some(stored));
        assert_ne!(
            case_first,
            index.pick(stored),
            "a case-only-first pick must not match the exact-spelling rule"
        );
    }

    #[test]
    fn folded_keys_match_paths_match_ignore_case() {
        let samples = [
            "folder/a.txt",
            "folder/A.txt",
            "./folder/a.txt",
            "folder/a.txt/",
            "folder/b.txt",
            "other/a.txt",
            "folder/a.txt/..",
        ];
        for left in samples {
            for right in samples {
                let left_lex = lexical_path(Path::new(left));
                let right_lex = lexical_path(Path::new(right));
                let folded_eq = folded_path_key(&left_lex) == folded_path_key(&right_lex);
                assert_eq!(
                    folded_eq,
                    paths_match_ignore_case(&left_lex, &right_lex),
                    "{left} vs {right}"
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn reach_index_skips_a_case_only_row_that_is_another_inode() {
        let tmp = tempfile::tempdir().unwrap();
        let lower = tmp.path().join("a.txt");
        let upper = tmp.path().join("A.txt");
        fs::write(&lower, b"lower").unwrap();
        fs::write(&upper, b"upper").unwrap();
        if same_listed_entry(&upper, &lower) {
            return;
        }
        let paths = vec![lower.clone(), upper.clone()];
        let index = ReachPathIndex::from_paths(&paths);
        for stored in [
            lower.clone(),
            upper.clone(),
            tmp.path().join("A.TXT"),
            PathBuf::from(format!("{}/", lower.display())),
            tmp.path().join("missing.txt"),
        ] {
            let resolved = index.resolve(&stored).map(Path::to_path_buf);
            let linear = paths
                .iter()
                .find(|path| same_listed_entry(&stored, path))
                .cloned();
            assert_eq!(resolved, linear, "{}", stored.display());
        }
        assert_eq!(index.resolve(&upper), Some(upper.as_path()));
        assert_eq!(index.resolve(&lower), Some(lower.as_path()));
    }
}
