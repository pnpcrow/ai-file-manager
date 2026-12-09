//! Executable metadata for Quick Look and the docked preview.
//!
//! PE, ELF, Mach-O, fat Mach-O, `.app` bundles, `.desktop` files, and
//! AppImage squashfs images are parsed in this crate. No new parser crate is
//! linked, the file is never executed, and nothing here opens a network
//! connection. A background thread does the read so the UI can show the hex
//! page first.

mod der;
mod desktop;
mod elf;
mod macho;
mod pe;
mod plist;
mod read;
mod squash;

use crate::config::Language;
use crate::fs_engine::{FileCategory, FileEntry};
use crate::i18n::{ExeLabel, I18n};
use read::{Reader, DESKTOP_CAP, TEXT_CAP, TIME_LIMIT_SECS};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Instant, UNIX_EPOCH};

pub use read::{Fail, MetaError, BLOB_CAP, TABLE_CAP, TOTAL_READ};

/// What the preview calls one file. `Failed` keeps the hex body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Poll {
    Skip,
    Pending,
    Ready,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Pe32,
    Pe32Plus,
    Elf,
    MachO,
    AppBundle,
    Desktop,
    AppImage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signature {
    None,
    /// A PE image whose security directory is empty.
    NoEmbedded,
    Present,
    AdHoc,
    Certificate,
    AppImageBlock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verify {
    /// This build cannot call `WinVerifyTrust`.
    NotThisBuild,
    /// The signature was only parsed.
    NotChecked,
}

/// A row stored before it is translated. An empty value means the section
/// was present but could not be read.
pub type Row = ExeLabel;

#[derive(Debug, Clone, Default)]
pub struct Localized {
    pub plain: Option<String>,
    pub by_lang: Vec<(String, String)>,
}

impl Localized {
    pub fn pick(&self, lang: Language) -> Option<String> {
        let codes: &[&str] = match lang {
            Language::Korean => &["ko", "ko_KR"],
            Language::English => &["en", "en_US", "en_GB"],
            Language::Japanese => &["ja", "ja_JP"],
            Language::ChineseSimplified => &["zh_CN", "zh-CN", "zh"],
            Language::Spanish => &["es", "es_ES"],
            Language::German => &["de", "de_DE"],
        };
        for code in codes {
            if let Some((_, value)) = self
                .by_lang
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(code))
            {
                return Some(value.clone());
            }
        }
        self.plain.clone()
    }
}

#[derive(Debug, Clone)]
pub struct ExeMeta {
    pub format: Format,
    pub rows: Vec<(Row, String)>,
    pub product_name: Option<String>,
    pub file_description: Option<String>,
    pub bundle_name: Option<String>,
    pub identifier: Option<String>,
    pub desktop_name: Localized,
    pub appstream_name: Localized,
    pub version: Option<String>,
    pub signature: Signature,
    pub verify: Verify,
    pub hex_prefix: Vec<u8>,
}

impl ExeMeta {
    fn new(format: Format, signature: Signature, verify: Verify) -> Self {
        Self {
            format,
            rows: Vec::new(),
            product_name: None,
            file_description: None,
            bundle_name: None,
            identifier: None,
            desktop_name: Localized::default(),
            appstream_name: Localized::default(),
            version: None,
            signature,
            verify,
            hex_prefix: Vec::new(),
        }
    }

    fn row(&mut self, row: Row, value: impl Into<String>) {
        let value = value.into();
        if !value.is_empty() {
            self.rows.push((row, value));
        }
    }

    fn unread(&mut self, row: Row) {
        self.rows.push((row, String::new()));
    }

    pub fn app_name(&self, lang: Language) -> Option<String> {
        self.appstream_name
            .pick(lang)
            .or_else(|| self.desktop_name.pick(lang))
            .or_else(|| self.bundle_name.clone())
            .or_else(|| self.product_name.clone())
            .or_else(|| self.file_description.clone())
            .or_else(|| self.identifier.clone())
    }

    pub fn version(&self) -> Option<&str> {
        self.version.as_deref()
    }

    /// Translated rows, then the signature and the verification line.
    /// Signature is always present. A missing other field is absent.
    pub fn lines(&self, i18n: &I18n) -> Vec<(String, String)> {
        let mut out = Vec::new();
        out.push((
            i18n.exe_label(ExeLabel::Format).to_string(),
            i18n.exe_label(format_label(self.format)).to_string(),
        ));
        for (row, value) in &self.rows {
            if *row == ExeLabel::Format {
                continue;
            }
            let shown = if value.is_empty() {
                i18n.exe_label(ExeLabel::CouldNotRead).to_string()
            } else {
                value.clone()
            };
            out.push((i18n.exe_label(*row).to_string(), shown));
        }
        if let Some(name) = self.desktop_name.pick(i18n.lang) {
            out.push((i18n.exe_label(ExeLabel::DesktopName).to_string(), name));
        }
        if let Some(name) = self.appstream_name.pick(i18n.lang) {
            out.push((i18n.exe_label(ExeLabel::AppStreamName).to_string(), name));
        }
        out.push((
            i18n.exe_label(ExeLabel::Signature).to_string(),
            self.signature.text(i18n),
        ));
        out.push((
            i18n.exe_label(ExeLabel::Verify).to_string(),
            self.verify.text(i18n),
        ));
        out
    }

    pub fn brief(&self, i18n: &I18n) -> ExeBrief {
        ExeBrief {
            app_name: self.app_name(i18n.lang),
            version: self.version.clone(),
            signature: self.signature.text(i18n),
        }
    }
}

fn format_label(format: Format) -> ExeLabel {
    match format {
        Format::Pe32 => ExeLabel::FormatPe32,
        Format::Pe32Plus => ExeLabel::FormatPe32Plus,
        Format::Elf => ExeLabel::FormatElf,
        Format::MachO => ExeLabel::FormatMachO,
        Format::AppBundle => ExeLabel::FormatApp,
        Format::Desktop => ExeLabel::FormatDesktop,
        Format::AppImage => ExeLabel::FormatAppImage,
    }
}

impl Signature {
    pub fn text(self, i18n: &I18n) -> String {
        i18n.exe_label(match self {
            Self::None => ExeLabel::SigNone,
            Self::NoEmbedded => ExeLabel::SigNoEmbedded,
            Self::Present => ExeLabel::SigPresent,
            Self::AdHoc => ExeLabel::SigAdHoc,
            Self::Certificate => ExeLabel::SigCert,
            Self::AppImageBlock => ExeLabel::SigBlock,
        })
        .to_string()
    }
}

impl Verify {
    pub fn text(self, i18n: &I18n) -> String {
        let head = i18n.exe_label(match self {
            Self::NotThisBuild => ExeLabel::VerifyBuild,
            Self::NotChecked => ExeLabel::VerifySkip,
        });
        format!("{head}. {}", i18n.exe_label(ExeLabel::RevokeSkip))
    }
}

/// The three facts the docked pane shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExeBrief {
    pub app_name: Option<String>,
    pub version: Option<String>,
    pub signature: String,
}

/// A late result belongs to the file that is still selected.
pub fn same_watch(current_gen: u64, current: &Path, watch_gen: u64, watch: &Path) -> bool {
    current_gen == watch_gen && current == watch
}

pub fn is_candidate(entry: &FileEntry) -> bool {
    if entry.category == FileCategory::ParentDir {
        return false;
    }
    if entry.is_dir {
        return looks_like_app(&entry.path);
    }
    matches!(
        entry.category,
        FileCategory::Executable | FileCategory::Binary
    )
}

pub fn looks_like_app(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if !name.to_ascii_lowercase().ends_with(".app") {
        return false;
    }
    real_dir(path, "Contents")
        .and_then(|contents| real_file(&contents, "Info.plist"))
        .is_ok()
}

/// Parse `path` on the calling thread. The preview calls this from a worker.
pub fn inspect(path: &Path) -> Result<ExeMeta, MetaError> {
    let deadline = Instant::now() + std::time::Duration::from_secs(TIME_LIMIT_SECS);
    inspect_deadline(path, deadline)
}

pub fn inspect_deadline(path: &Path, deadline: Instant) -> Result<ExeMeta, MetaError> {
    if path.is_dir() {
        return parse_bundle(path, deadline);
    }
    let mut reader = Reader::open(path, true, deadline)?;
    let head = reader.prefix(4096, 4096)?;
    let mut meta = dispatch(&mut reader, path, &head)?;
    if meta.hex_prefix.is_empty() {
        meta.hex_prefix = head.into_iter().take(4096).collect();
    }
    Ok(meta)
}

fn dispatch(reader: &mut Reader, path: &Path, head: &[u8]) -> Result<ExeMeta, MetaError> {
    if head.len() >= 2 && &head[..2] == b"MZ" {
        return pe::parse(reader, head);
    }
    if head.len() >= 4 && &head[..4] == b"\x7fELF" {
        return elf::parse(reader, head);
    }
    if head.len() >= 4 && (macho::is_macho_magic(head) || is_fat_prefix(head)) {
        return macho::parse(reader, head);
    }
    if is_desktop_path(path) {
        let cap = (reader.len() as usize).min(DESKTOP_CAP);
        let bytes = reader.prefix(cap, DESKTOP_CAP)?;
        return desktop_meta(&bytes);
    }
    Err(MetaError::format())
}

fn is_fat_prefix(head: &[u8]) -> bool {
    let magic = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
    matches!(magic, 0xCAFE_BABE | 0xCAFE_BABF | 0xBEBA_FECA | 0xBFBA_FECA)
}

fn is_desktop_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("desktop"))
}

fn desktop_meta(bytes: &[u8]) -> Result<ExeMeta, MetaError> {
    let parsed = desktop::parse_bytes(bytes)?;
    let mut meta = ExeMeta::new(Format::Desktop, Signature::None, Verify::NotChecked);
    elf::push_desktop(&mut meta, &parsed);
    meta.hex_prefix = bytes.iter().take(4096).copied().collect();
    Ok(meta)
}

fn parse_bundle(path: &Path, deadline: Instant) -> Result<ExeMeta, MetaError> {
    let contents = real_dir(path, "Contents")?;
    let plist_path = real_file(&contents, "Info.plist")?;
    let mut reader = Reader::open(&plist_path, false, deadline)?;
    let bytes = reader.prefix(TEXT_CAP.min(reader.len() as usize), TEXT_CAP)?;
    let map = plist::parse(&bytes)?;
    let mut meta = ExeMeta::new(Format::AppBundle, Signature::None, Verify::NotChecked);
    meta.hex_prefix = bytes.iter().take(4096).copied().collect();
    if let Some(name) = map.get("CFBundleName") {
        meta.bundle_name = Some(name.clone());
        meta.row(ExeLabel::BundleName, name.clone());
    }
    if let Some(id) = map.get("CFBundleIdentifier") {
        meta.row(ExeLabel::BundleId, id.clone());
    }
    if let Some(version) = map.get("CFBundleShortVersionString") {
        meta.row(ExeLabel::ShortVersion, version.clone());
        meta.version = Some(version.clone());
    }
    if let Some(version) = map.get("CFBundleVersion") {
        meta.row(ExeLabel::BundleVersion, version.clone());
        if meta.version.is_none() {
            meta.version = Some(version.clone());
        }
    }
    if let Some(exe) = map.get("CFBundleExecutable") {
        meta.row(ExeLabel::MainExecutable, exe.clone());
        if let Ok(macos) = real_dir(&contents, "MacOS") {
            if let Ok(exe_path) = real_file(&macos, exe) {
                match inspect_deadline(&exe_path, deadline) {
                    Ok(inner) => {
                        meta.signature = inner.signature;
                        meta.identifier = inner.identifier.clone();
                        for (row, value) in inner.rows {
                            if matches!(
                                row,
                                ExeLabel::TeamId
                                    | ExeLabel::Identifier
                                    | ExeLabel::Architecture
                                    | ExeLabel::Kind
                                    | ExeLabel::Class
                                    | ExeLabel::FatArch
                            ) {
                                meta.row(row, value);
                            }
                        }
                    }
                    Err(_) => meta.unread(ExeLabel::SignatureInfo),
                }
            }
        }
    }
    Ok(meta)
}

fn real_dir(parent: &Path, name: &str) -> Result<PathBuf, MetaError> {
    let path = real_child(parent, name)?;
    if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir()) {
        Ok(path)
    } else {
        Err(MetaError::format())
    }
}

fn real_file(parent: &Path, name: &str) -> Result<PathBuf, MetaError> {
    let path = real_child(parent, name)?;
    if std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file()) {
        Ok(path)
    } else {
        Err(MetaError::format())
    }
}

fn real_child(parent: &Path, name: &str) -> Result<PathBuf, MetaError> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        return Err(MetaError::format());
    }
    let path = parent.join(name);
    let meta = std::fs::symlink_metadata(&path).map_err(|_| MetaError::format())?;
    if meta.file_type().is_symlink() {
        return Err(MetaError::format());
    }
    Ok(path)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    path: PathBuf,
    len: u64,
    modified: u128,
    extra_len: u64,
    extra_modified: u128,
}

enum Slot {
    Pending,
    Ready(Box<ExeMeta>),
    Failed,
}

struct Cache {
    map: HashMap<CacheKey, Slot>,
    order: VecDeque<CacheKey>,
}

const CACHE_MAX: usize = 32;

fn cache() -> std::sync::MutexGuard<'static, Cache> {
    static CACHE: std::sync::OnceLock<Mutex<Cache>> = std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| {
            Mutex::new(Cache {
                map: HashMap::new(),
                order: VecDeque::new(),
            })
        })
        .lock()
        .unwrap_or_else(|err| err.into_inner())
}

/// Start a read when `entry` can carry executable metadata, and report whether
/// it is finished. The docked pane and Quick Look share this cache.
pub fn poll_entry(entry: &FileEntry) -> Poll {
    if !is_candidate(entry) {
        return Poll::Skip;
    }
    poll_path(&entry.path)
}

pub fn poll_path(path: &Path) -> Poll {
    let Some(key) = cache_key(path) else {
        return Poll::Failed;
    };
    let mut guard = cache();
    match guard.map.get(&key) {
        Some(Slot::Pending) => Poll::Pending,
        Some(Slot::Ready(_)) => Poll::Ready,
        Some(Slot::Failed) => Poll::Failed,
        None => {
            guard.map.insert(key.clone(), Slot::Pending);
            guard.order.push_back(key.clone());
            drop(guard);
            spawn(path.to_path_buf(), key);
            Poll::Pending
        }
    }
}

pub fn cached(path: &Path) -> Option<ExeMeta> {
    let key = cache_key(path)?;
    match cache().map.get(&key) {
        Some(Slot::Ready(meta)) => Some(meta.as_ref().clone()),
        _ => None,
    }
}

pub fn pending(path: &Path) -> bool {
    let Some(key) = cache_key(path) else {
        return false;
    };
    matches!(cache().map.get(&key), Some(Slot::Pending))
}

fn spawn(path: PathBuf, key: CacheKey) {
    let failed = key.clone();
    let built = std::thread::Builder::new()
        .name("exe-meta".into())
        .spawn(move || {
            let outcome = inspect(&path);
            let mut guard = cache();
            guard.map.insert(
                key,
                match outcome {
                    Ok(meta) => Slot::Ready(Box::new(meta)),
                    Err(_) => Slot::Failed,
                },
            );
            evict(&mut guard);
        });
    if built.is_err() {
        cache().map.insert(failed, Slot::Failed);
    }
}

fn evict(guard: &mut Cache) {
    while guard.order.len() > CACHE_MAX {
        let Some(old) = guard.order.pop_front() else {
            break;
        };
        if matches!(guard.map.get(&old), Some(Slot::Pending)) {
            guard.order.push_back(old);
            break;
        }
        guard.map.remove(&old);
    }
}

fn cache_key(path: &Path) -> Option<CacheKey> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = stamp(&meta)?;
    let (extra_len, extra_modified) = if meta.is_dir() {
        let plist = path.join("Contents").join("Info.plist");
        match std::fs::metadata(&plist) {
            Ok(plist) => (plist.len(), stamp(&plist).unwrap_or(0)),
            Err(_) => (0, 0),
        }
    } else {
        (0, 0)
    };
    Some(CacheKey {
        path: path.to_path_buf(),
        len: if meta.is_file() { meta.len() } else { 0 },
        modified,
        extra_len,
        extra_modified,
    })
}

fn stamp(meta: &std::fs::Metadata) -> Option<u128> {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|time| time.as_nanos())
        .or(Some(0))
}

/// Used by the deadline test. A deadline that has already passed fails closed.
pub fn parse_with_deadline(path: &Path, deadline: Instant) -> Result<ExeMeta, MetaError> {
    inspect_deadline(path, deadline)
}

#[cfg(test)]
mod tests;
