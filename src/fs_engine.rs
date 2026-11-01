use chrono::{DateTime, Local};
use eframe::egui;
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

    pub fn badge_color(&self) -> egui::Color32 {
        match self {
            Self::ParentDir => egui::Color32::from_rgb(148, 163, 184),
            Self::Directory => egui::Color32::from_rgb(250, 204, 21),
            Self::Image => egui::Color32::from_rgb(52, 211, 153),
            Self::Video => egui::Color32::from_rgb(192, 132, 252),
            Self::Audio => egui::Color32::from_rgb(244, 114, 182),
            Self::Pdf => egui::Color32::from_rgb(248, 113, 113),
            Self::Document => egui::Color32::from_rgb(96, 165, 250),
            Self::Text => egui::Color32::from_rgb(125, 211, 252),
            Self::Code => egui::Color32::from_rgb(56, 189, 248),
            Self::Archive => egui::Color32::from_rgb(251, 146, 60),
            Self::Executable => egui::Color32::from_rgb(253, 224, 71),
            Self::Binary => egui::Color32::from_rgb(156, 163, 175),
        }
    }
}

pub fn render_file_icon_badge(ui: &mut egui::Ui, category: FileCategory, scale: f32) {
    let color = category.badge_color();
    let w = (22.0 * scale).clamp(18.0, 36.0);
    let h = (20.0 * scale).clamp(16.0, 32.0);
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, h), egui::Sense::hover());
    let _ = resp.on_hover_text(category.label(true));
    if !ui.is_rect_visible(rect) {
        return;
    }

    let painter = ui.painter();
    let rounding = egui::Rounding::same(4.5 * scale.clamp(0.8, 1.4));
    // Subtle soft tint without any border box
    painter.rect_filled(
        rect,
        rounding,
        egui::Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 24),
    );

    let c = rect.center();
    let stroke = egui::Stroke::new(1.45_f32 * scale.clamp(0.85, 1.3), color);

    match category {
        FileCategory::ParentDir => {
            // Vector Up-Return Arrow
            let top = egui::pos2(c.x, c.y - 4.5);
            let bot = egui::pos2(c.x, c.y + 4.0);
            painter.line_segment([top, bot], stroke);
            painter.line_segment([top, egui::pos2(c.x - 3.5, c.y - 1.0)], stroke);
            painter.line_segment([top, egui::pos2(c.x + 3.5, c.y - 1.0)], stroke);
            painter.line_segment([bot, egui::pos2(c.x + 4.0, c.y + 4.0)], stroke);
        }
        FileCategory::Directory => {
            // Material Vector Folder (Tab + Body)
            let body = egui::Rect::from_center_size(egui::pos2(c.x, c.y + 1.0), egui::vec2(13.0, 8.5));
            let tab = egui::Rect::from_min_max(
                egui::pos2(body.left(), body.top() - 2.5),
                egui::pos2(body.left() + 5.8, body.top() + 1.0),
            );
            painter.rect_filled(tab, egui::Rounding::same(1.5), color);
            painter.rect_filled(body, egui::Rounding::same(2.0), color);
        }
        FileCategory::Image => {
            // Material Image Landscape Frame + Sun + Mountain
            let frame = egui::Rect::from_center_size(c, egui::vec2(12.5, 9.5));
            painter.rect_stroke(frame, egui::Rounding::same(1.8), stroke);
            painter.circle_filled(egui::pos2(frame.left() + 3.4, frame.top() + 3.2), 1.3, color);
            painter.line_segment(
                [
                    egui::pos2(frame.left() + 2.0, frame.bottom() - 1.5),
                    egui::pos2(frame.center().x + 0.5, frame.top() + 4.2),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    egui::pos2(frame.center().x + 0.5, frame.top() + 4.2),
                    egui::pos2(frame.right() - 1.8, frame.bottom() - 1.5),
                ],
                stroke,
            );
        }
        FileCategory::Video => {
            // Material Play Triangle
            let pts = vec![
                egui::pos2(c.x - 3.2, c.y - 4.2),
                egui::pos2(c.x + 4.4, c.y),
                egui::pos2(c.x - 3.2, c.y + 4.2),
            ];
            painter.add(egui::Shape::convex_polygon(pts, color, egui::Stroke::NONE));
        }
        FileCategory::Audio => {
            // Material Equalizer / Audio Wave Bars
            for (dx, half_h) in [(-4.0_f32, 2.5_f32), (-1.3, 4.8), (1.4, 3.2), (4.0, 4.2)] {
                painter.line_segment(
                    [egui::pos2(c.x + dx, c.y - half_h), egui::pos2(c.x + dx, c.y + half_h)],
                    egui::Stroke::new(1.7_f32, color),
                );
            }
        }
        FileCategory::Pdf | FileCategory::Document | FileCategory::Text => {
            // Material Document Page + Lines
            let page = egui::Rect::from_center_size(c, egui::vec2(10.5, 12.0));
            painter.rect_stroke(page, egui::Rounding::same(1.5), stroke);
            for dy in [-2.5_f32, 0.2, 2.8] {
                painter.line_segment(
                    [
                        egui::pos2(page.left() + 2.2, c.y + dy),
                        egui::pos2(page.right() - 2.2, c.y + dy),
                    ],
                    egui::Stroke::new(1.1_f32, color),
                );
            }
        }
        FileCategory::Code => {
            // Material Code Brackets < >
            painter.line_segment(
                [egui::pos2(c.x - 2.0, c.y - 3.8), egui::pos2(c.x - 5.2, c.y)],
                stroke,
            );
            painter.line_segment(
                [egui::pos2(c.x - 5.2, c.y), egui::pos2(c.x - 2.0, c.y + 3.8)],
                stroke,
            );
            painter.line_segment(
                [egui::pos2(c.x + 2.0, c.y - 3.8), egui::pos2(c.x + 5.2, c.y)],
                stroke,
            );
            painter.line_segment(
                [egui::pos2(c.x + 5.2, c.y), egui::pos2(c.x + 2.0, c.y + 3.8)],
                stroke,
            );
        }
        FileCategory::Archive => {
            // Material Archive Box + Zipper
            let box_r = egui::Rect::from_center_size(c, egui::vec2(12.0, 10.0));
            painter.rect_stroke(box_r, egui::Rounding::same(1.8), stroke);
            painter.line_segment(
                [egui::pos2(c.x, box_r.top() + 1.5), egui::pos2(c.x, box_r.bottom() - 1.5)],
                egui::Stroke::new(1.6_f32, color),
            );
        }
        FileCategory::Executable | FileCategory::Binary => {
            // Material Terminal / Binary Grid
            let term = egui::Rect::from_center_size(c, egui::vec2(12.0, 9.5));
            painter.rect_stroke(term, egui::Rounding::same(1.8), stroke);
            painter.circle_filled(c, 2.0, color);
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
    Extension,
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
            SortColumn::Extension => a
                .extension
                .to_lowercase()
                .cmp(&b.extension.to_lowercase())
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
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

pub fn move_path(src: &Path, dst: &Path) -> Result<(), String> {
    if !src.exists() {
        return Err(format!("Source does not exist: {}", src.display()));
    }
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    // Fallback for cross-volume moves
    copy_path_recursive(src, dst)?;
    delete_path(src)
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

/// Whether `a` and `b` are the same directory entry (e.g. `a.txt` and `A.txt` on a
/// file system that ignores case). Symlinks are not followed.
#[cfg(unix)]
fn same_entry(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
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

pub fn delete_path(target: &Path) -> Result<(), String> {
    if !target.exists() {
        return Ok(());
    }
    if target.is_dir() {
        fs::remove_dir_all(target).map_err(|e| format!("Failed to remove dir {}: {}", target.display(), e))
    } else {
        fs::remove_file(target).map_err(|e| format!("Failed to remove file {}: {}", target.display(), e))
    }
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
}
