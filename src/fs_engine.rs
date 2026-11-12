use chrono::{DateTime, Local};
use md5::Md5;
use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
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
            "zip" | "tar" | "gz" | "tgz" | "7z" | "rar" | "bz2" | "xz" | "zst" | "cab" | "iso" => {
                Self::Archive
            }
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

    pub fn label(&self, is_ko: bool) -> &'static str {
        match (self, is_ko) {
            (Self::ParentDir, true) => "상위 폴더",
            (Self::ParentDir, false) => "Parent Dir",
            (Self::Directory, true) => "폴더",
            (Self::Directory, false) => "Folder",
            (Self::Image, true) => "이미지",
            (Self::Image, false) => "Image",
            (Self::Video, true) => "동영상",
            (Self::Video, false) => "Video",
            (Self::Audio, true) => "오디오",
            (Self::Audio, false) => "Audio",
            (Self::Pdf, true) => "PDF 문서",
            (Self::Pdf, false) => "PDF Doc",
            (Self::Document, true) => "오피스/문서",
            (Self::Document, false) => "Document",
            (Self::Text, true) => "텍스트",
            (Self::Text, false) => "Text",
            (Self::Code, true) => "소스 코드",
            (Self::Code, false) => "Source Code",
            (Self::Archive, true) => "압축 파일",
            (Self::Archive, false) => "Archive",
            (Self::Executable, true) => "실행 파일",
            (Self::Executable, false) => "Executable",
            (Self::Binary, true) => "일반/바이너리",
            (Self::Binary, false) => "Binary",
        }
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
        format!("{} B", bytes)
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
    let read_dir = fs::read_dir(dir).map_err(|e| format!("Failed to read {}: {}", dir.display(), e))?;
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

// Core File Operations
pub fn copy_path_recursive(src: &Path, dst: &Path) -> Result<u64, String> {
    if !src.exists() {
        return Err(format!("Source does not exist: {}", src.display()));
    }
    // `fs::copy` follows a symlink and would overwrite the other file. Write
    // the copy beside the link first. `rename` then replaces the link itself
    // and does not follow it. A failed copy deletes only that temporary name,
    // unless the link was already removed and could not be restored.
    if path_is_link(dst) {
        return copy_over_symlink(src, dst);
    }
    copy_onto_plain(src, dst)
}

fn copy_onto_plain(src: &Path, dst: &Path) -> Result<u64, String> {
    if src.is_dir() {
        fs::create_dir_all(dst).map_err(|e| e.to_string())?;
        let mut total_bytes = 0;
        for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let child_src = entry.path();
            let child_dst = dst.join(entry.file_name());
            total_bytes += copy_path_recursive(&child_src, &child_dst)?;
        }
        Ok(total_bytes)
    } else {
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        fs::copy(src, dst).map_err(|e| format!("Failed to copy {} to {}: {}", src.display(), dst.display(), e))
    }
}

/// Copies onto a symlink without removing it until the new bytes are complete.
fn copy_over_symlink(src: &Path, dst: &Path) -> Result<u64, String> {
    let staged = link_copy_staging(dst, src.is_dir())?;
    match copy_onto_plain(src, &staged) {
        Ok(copied) => match place_staged_over_link(dst, &staged) {
            Ok(()) => Ok(copied),
            Err(err) => {
                // Both the rename and the restore failed. The copy stays.
                if kept_link_copy(&err).is_none() {
                    discard_staging(&staged);
                }
                Err(err)
            }
        },
        Err(err) => {
            discard_staging(&staged);
            Err(err)
        }
    }
}

/// `.{name}.aifm-linkcopy-N` in the link's folder. Not an orphan, a rename
/// staging file, a download part, or a journaled `.aifm-copy-` part.
///
/// The name is claimed with `create_new` or `create_dir`, not a check then
/// a later create. A crash leaves that name for [`reclaim_link_copies_in`].
fn link_copy_staging(dst: &Path, as_dir: bool) -> Result<PathBuf, String> {
    let parent = dst
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let base = dst.file_name().unwrap_or(std::ffi::OsStr::new("item"));
    for n in 0..10_000u32 {
        let mut name = std::ffi::OsString::from(".");
        name.push(base);
        name.push(format!(".aifm-linkcopy-{n}"));
        let candidate = parent.join(&name);
        let claimed = if as_dir {
            fs::create_dir(&candidate)
        } else {
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
                .map(|_| ())
        };
        match claimed {
            Ok(()) => return Ok(candidate),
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

fn place_staged_over_link(link: &Path, staged: &Path) -> Result<(), String> {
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
    fs::rename(staged, link)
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

/// What [`reclaim_link_copies_in`] did in one folder. Nothing is deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkCopyReclaim {
    /// Intended names the temp was renamed back to.
    pub restored: Vec<String>,
    /// Intended name and the aside name, when the intended name was taken.
    pub aside: Vec<(String, String)>,
}

impl LinkCopyReclaim {
    pub(crate) fn is_empty(&self) -> bool {
        self.restored.is_empty() && self.aside.is_empty()
    }
}

/// Puts `.{name}.aifm-linkcopy-N` back, but only the names directly in `dir`.
///
/// A free intended name gets the temp. A name that is already there, including
/// a symlink, is not replaced: the temp is renamed beside it. A temp that
/// cannot be moved stays. Children of `dir` are not scanned.
pub fn reclaim_link_copies_in(dir: &Path) -> LinkCopyReclaim {
    let mut report = LinkCopyReclaim {
        restored: Vec::new(),
        aside: Vec::new(),
    };
    let Ok(rd) = fs::read_dir(dir) else {
        return report;
    };
    let mut temps = Vec::new();
    for entry in rd.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if intended_name_from_link_copy(&name).is_some() {
            temps.push(entry.path());
        }
    }
    temps.sort();
    for temp in temps {
        let Some(name) = temp.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some(intended) = intended_name_from_link_copy(name) else {
            continue;
        };
        reclaim_one_link_copy(dir, &temp, intended, &mut report);
    }
    report
}

fn reclaim_one_link_copy(dir: &Path, temp: &Path, intended: &str, report: &mut LinkCopyReclaim) {
    let target = dir.join(intended);
    let Some(parent) = target.parent() else {
        return;
    };
    if parent != dir {
        return;
    }
    if fs::symlink_metadata(&target).is_err() && fs::rename(temp, &target).is_ok() {
        report.restored.push(intended.to_string());
        return;
    }
    let Some(aside) = link_copy_aside(dir, intended) else {
        return;
    };
    if fs::rename(temp, &aside).is_ok() {
        let aside_name = aside
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| intended.to_string());
        report.aside.push((intended.to_string(), aside_name));
    }
}

/// `.{intended}.aifm-linkcopy-{n}`. Anything else is not a leftover copy.
fn intended_name_from_link_copy(file_name: &str) -> Option<&str> {
    let rest = file_name.strip_prefix('.')?;
    let mark = ".aifm-linkcopy-";
    let idx = rest.rfind(mark)?;
    if idx == 0 {
        return None;
    }
    let intended = &rest[..idx];
    let suffix = &rest[idx + mark.len()..];
    if intended.is_empty() || intended == "." || intended == ".." || intended.contains(['/', '\\'])
    {
        return None;
    }
    let digits = !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit());
    digits.then_some(intended)
}

fn link_copy_aside(dir: &Path, intended: &str) -> Option<PathBuf> {
    let first = dir.join(format!("{intended}.aifm-linkkept"));
    if fs::symlink_metadata(&first).is_err() {
        return Some(first);
    }
    for n in 2..10_000u32 {
        let path = dir.join(format!("{intended}.aifm-linkkept-{n}"));
        if fs::symlink_metadata(&path).is_err() {
            return Some(path);
        }
    }
    None
}

pub fn move_path(src: &Path, dst: &Path) -> Result<(), String> {
    if !src.exists() {
        return Err(format!("Source does not exist: {}", src.display()));
    }
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    // Fallback for cross-volume moves
    copy_path_recursive(src, dst)?;
    delete_path(src).map(|_| ())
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

    /// [`Self::same_file`] and the size and modified time recorded here.
    pub(crate) fn unchanged(&self, path: &Path) -> bool {
        let Some(now) = Self::capture(path) else {
            return false;
        };
        self.same_key(&now) && self.size == now.size && self.modified == now.modified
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
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    /// `FILE_INFO_BY_HANDLE_CLASS::FileIdInfo`.
    const FILE_ID_INFO_CLASS: i32 = 18;
    let file = fs::OpenOptions::new()
        .access_mode(0)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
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
}

#[cfg(not(any(unix, windows)))]
fn entry_key(_path: &Path, _meta: &fs::Metadata) -> Option<EntryKey> {
    None
}

/// The path is present as itself. A symlink counts even when its target is gone.
/// [`Path::exists`] follows the link and would say the link is missing.
pub(crate) fn path_present(path: &Path) -> bool {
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
/// A symlink is removed as the link. `exists` follows, so a link whose target
/// is gone would otherwise be reported as already missing and left in place.
pub fn delete_path(target: &Path) -> Result<bool, String> {
    let meta = match fs::symlink_metadata(target) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("Failed to remove {}: {e}", target.display())),
    };
    if is_link(&meta) {
        remove_symlink(target, &meta)?;
        return Ok(true);
    }
    if meta.is_dir() {
        fs::remove_dir_all(target)
            .map_err(|e| format!("Failed to remove dir {}: {}", target.display(), e))?;
    } else {
        fs::remove_file(target)
            .map_err(|e| format!("Failed to remove file {}: {}", target.display(), e))?;
    }
    Ok(true)
}

pub fn create_directory(dir_path: &Path) -> Result<(), String> {
    fs::create_dir_all(dir_path).map_err(|e| format!("Failed to create folder {}: {}", dir_path.display(), e))
}

pub fn create_empty_or_text_file(file_path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = file_path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(file_path, content).map_err(|e| format!("Failed to write file {}: {}", file_path.display(), e))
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
    let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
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
            });
        }
    }
    Ok(list)
}

pub fn pack_to_zip(sources: &[PathBuf], dest_zip: &Path) -> Result<usize, String> {
    let file = fs::File::create(dest_zip).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut count = 0;

    for src in sources {
        if src.is_dir() {
            let base = src.parent().unwrap_or(src);
            for entry in WalkDir::new(src).into_iter().flatten() {
                let path = entry.path();
                let rel = path.strip_prefix(base).unwrap_or(path);
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                if path.is_dir() {
                    let _ = zip.add_directory(rel_str, options);
                } else {
                    zip.start_file(rel_str, options).map_err(|e| e.to_string())?;
                    let mut f = fs::File::open(path).map_err(|e| e.to_string())?;
                    let mut buf = Vec::new();
                    f.read_to_end(&mut buf).map_err(|e| e.to_string())?;
                    zip.write_all(&buf).map_err(|e| e.to_string())?;
                    count += 1;
                }
            }
        } else if src.is_file() {
            let name = src
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("file")
                .to_string();
            zip.start_file(name, options).map_err(|e| e.to_string())?;
            let mut f = fs::File::open(src).map_err(|e| e.to_string())?;
            let mut buf = Vec::new();
            f.read_to_end(&mut buf).map_err(|e| e.to_string())?;
            zip.write_all(&buf).map_err(|e| e.to_string())?;
            count += 1;
        }
    }

    zip.finish().map_err(|e| e.to_string())?;
    Ok(count)
}

pub fn unpack_zip(zip_path: &Path, dest_dir: &Path) -> Result<usize, String> {
    let file = fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    fs::create_dir_all(dest_dir).map_err(|e| e.to_string())?;
    let mut extracted = 0;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(safe_rel) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
            continue;
        };
        let out_path = dest_dir.join(safe_rel);
        if entry.is_dir() {
            fs::create_dir_all(&out_path).map_err(|e| e.to_string())?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let mut out_file = fs::File::create(&out_path).map_err(|e| e.to_string())?;
            std::io::copy(&mut entry, &mut out_file).map_err(|e| e.to_string())?;
            extracted += 1;
        }
    }

    Ok(extracted)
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

    results.sort_by(|a, b| a.file_name.to_lowercase().cmp(&b.file_name.to_lowercase()));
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
pub fn split_file_into_parts(source: &Path, chunk_size: u64) -> Result<Vec<PathBuf>, String> {
    if chunk_size < 1024 {
        return Err("Chunk size must be at least 1024 bytes".to_string());
    }
    let mut file = fs::File::open(source).map_err(|e| e.to_string())?;
    let mut part_num = 1usize;
    let mut created_parts = Vec::new();
    let mut buf = vec![0u8; 65536];

    loop {
        let mut remaining_in_part = chunk_size;
        let part_path = PathBuf::from(format!("{}.{:03}", source.display(), part_num));
        let mut part_file: Option<fs::File> = None;

        while remaining_in_part > 0 {
            let to_read = (remaining_in_part as usize).min(buf.len());
            let n = file.read(&mut buf[..to_read]).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            if part_file.is_none() {
                part_file = Some(fs::File::create(&part_path).map_err(|e| e.to_string())?);
            }
            if let Some(pf) = part_file.as_mut() {
                pf.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            }
            remaining_in_part -= n as u64;
        }

        if part_file.is_some() {
            created_parts.push(part_path);
            part_num += 1;
        } else {
            break;
        }
    }

    Ok(created_parts)
}

pub fn combine_file_parts(first_part: &Path, output_path: &Path) -> Result<u64, String> {
    let first_str = first_part.to_string_lossy();
    let base_str = if first_str.ends_with(".001") {
        &first_str[..first_str.len() - 4]
    } else {
        return Err("Select a .001 file to combine parts".to_string());
    };

    let mut out = fs::File::create(output_path).map_err(|e| e.to_string())?;
    let mut total_written = 0u64;
    let mut part_num = 1usize;

    loop {
        let part_path = PathBuf::from(format!("{}.{:03}", base_str, part_num));
        if !part_path.exists() {
            break;
        }
        let mut pf = fs::File::open(&part_path).map_err(|e| e.to_string())?;
        let bytes = std::io::copy(&mut pf, &mut out).map_err(|e| e.to_string())?;
        total_written += bytes;
        part_num += 1;
    }

    Ok(total_written)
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
        let staged = tmp.path().join(".notes.txt.aifm-linkcopy-0");
        fs::write(&staged, b"hello").unwrap();
        let nested = tmp.path().join("sub");
        fs::create_dir(&nested).unwrap();
        let buried = nested.join(".other.txt.aifm-linkcopy-1");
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
        let staged = tmp.path().join(".notes.txt.aifm-linkcopy-0");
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
            let dir_temp = tmp.path().join(".link-dir.aifm-linkcopy-3");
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
