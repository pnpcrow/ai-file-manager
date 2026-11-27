//! What to run for each role: the `llama-server` command line built from the installed
//! files (plan, section 3.3). Reads the disk only to check that the files are there.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use super::manifest::{Feature, ModelKind};
use super::store::{is_runtime_dir_name, is_sha256_hex, BlobRef, FileSet, InstalledState, Layout};

/// One job a local model does. At most one role's server runs at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Role {
    /// d1 file classification.
    Classify,
    /// LFM3-VL image understanding.
    Vision,
    /// LFM3 script generation.
    Script,
    /// Embedding vectors for meaning search (the model picked in the search settings).
    Embed,
    /// Qwen3-4B-Instruct-2507: search questions read into filters.
    Extract,
}

impl Role {
    pub const ALL: [Role; 5] = [
        Role::Classify,
        Role::Vision,
        Role::Script,
        Role::Embed,
        Role::Extract,
    ];

    /// The model name the server answers to (`--alias`), checked in `/v1/models`.
    pub fn alias(self) -> &'static str {
        match self {
            Role::Classify => "classify",
            Role::Vision => "vision",
            Role::Script => "script",
            Role::Embed => "embed",
            Role::Extract => "extract",
        }
    }

    pub fn label(self, lang: crate::config::Language) -> &'static str {
        lang.pick(match self {
            Role::Classify => [
                "분류",
                "classification",
                "分類",
                "分类",
                "clasificación",
                "Klassifikation",
            ],
            Role::Vision => [
                "이미지 이해",
                "image understanding",
                "画像の理解",
                "图像理解",
                "comprensión de imágenes",
                "Bildverstehen",
            ],
            Role::Script => [
                "스크립트 생성",
                "script generation",
                "スクリプト生成",
                "脚本生成",
                "generación de scripts",
                "Skripterzeugung",
            ],
            Role::Embed => [
                "의미 검색",
                "meaning search",
                "意味検索",
                "语义搜索",
                "búsqueda por significado",
                "Bedeutungssuche",
            ],
            Role::Extract => [
                "검색 질문 이해",
                "search question reading",
                "検索質問の理解",
                "理解搜索问题",
                "lectura de la pregunta",
                "Lesart der Suchfrage",
            ],
        })
    }

    /// The installed features that can serve this role, best first.
    ///
    /// Classification is the exception. Its slice lists the text model before
    /// the image bundle, and that order is not the launch default. The unset
    /// image toggle still loads the projector when that part is installed;
    /// [`plan_launch`] follows the toggle, not this slice. The bundle is the
    /// vision projector for d1, not a second model the user picks.
    pub fn features(self) -> &'static [Feature] {
        match self {
            // Text first so a walk of this slice is not [`plan_classify`] with
            // no saved toggle. [`plan_launch`] has to call that path itself.
            Role::Classify => &[Feature::Classify, Feature::ClassifyImages],
            Role::Vision => &[Feature::Vision],
            Role::Script => &[Feature::Script],
            Role::Embed => &[Feature::EmbedGemma2, Feature::EmbedQwen3, Feature::EmbedLfm],
            Role::Extract => &[Feature::QueryQwen3, Feature::QueryGemma4],
        }
    }

    /// Kinds of model this purpose may run. Every feature of the purpose is one of
    /// these; a saved id of another kind is ignored.
    pub fn allowed_kinds(self) -> &'static [ModelKind] {
        match self {
            Role::Classify => &[ModelKind::Decision],
            Role::Vision => &[ModelKind::VisionGeneration],
            Role::Script => &[ModelKind::Generation],
            Role::Embed => &[ModelKind::Embedding],
            Role::Extract => &[ModelKind::Generation],
        }
    }

    /// Arguments for this role besides the model files and the common ones.
    fn extra_args(self) -> &'static [&'static str] {
        match self {
            Role::Classify => &["-b", "8192", "-ub", "8192", "-c", "16384"],
            Role::Vision => &["-c", "8192"],
            Role::Script => &["-c", "16384", "--jinja"],
            // Replaced by [`EmbedChoice::args`] when a model is picked.
            Role::Embed => &["--embeddings", "-c", "2048", "-b", "2048", "-ub", "2048"],
            Role::Extract => &["-c", "4096", "--jinja"],
        }
    }
}

/// Everything needed to start one role's server, except the port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerLaunch {
    pub role: Role,
    /// The installed feature whose files are used; `None` for a model file of the
    /// user's own (meaning search).
    pub feature: Option<Feature>,
    pub exe: PathBuf,
    pub model: PathBuf,
    /// The vision projector, when the feature has one.
    pub mmproj: Option<PathBuf>,
    /// Arguments for this role besides the model files and the common ones.
    pub extra: Vec<String>,
}

impl ServerLaunch {
    /// The full command line after the program. The API key is not in it: it goes in
    /// the `LLAMA_API_KEY` environment variable, which other users cannot read.
    pub fn args(&self, port: u16, sleep_idle_secs: u64) -> Vec<String> {
        let mut a: Vec<String> = vec!["-m".into(), self.model.display().to_string()];
        if let Some(p) = &self.mmproj {
            a.push("--mmproj".into());
            a.push(p.display().to_string());
        }
        a.extend(self.extra.iter().cloned());
        a.extend(
            [
                "--host",
                "127.0.0.1",
                "--port",
                &port.to_string(),
                "--alias",
                self.role.alias(),
                "-ngl",
                "all",
                "--no-webui",
                "--parallel",
                "1",
                "--sleep-idle-seconds",
                &sleep_idle_secs.to_string(),
            ]
            .iter()
            .map(|s| s.to_string()),
        );
        a
    }
}

/// Why a role cannot be started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotReady {
    /// No feature for the role is installed.
    NotInstalled,
    /// Installed, but a file is missing or has the wrong size.
    Broken(String),
}

/// Picks the installed feature for `role` and checks its files are in place (exist with
/// the recorded size; the hash is only checked by "verify again").
///
/// Classification has no saved model here. It uses the same default as the image
/// toggle when the user has never moved it: the vision projector when that part
/// is installed, otherwise the text model. That is what [`plan_with_prefs`] does
/// with an empty [`PurposePrefs`].
pub fn plan_launch(
    layout: &Layout,
    state: &InstalledState,
    role: Role,
) -> Result<ServerLaunch, NotReady> {
    if role == Role::Classify {
        return plan_classify(layout, state, None);
    }
    let Some((feature, set)) = role
        .features()
        .iter()
        .find_map(|f| state.features.get(f.id()).map(|r| (*f, &r.current)))
    else {
        return Err(NotReady::NotInstalled);
    };
    launch_for(layout, state, role, feature, set)
}

/// The meaning-search model to run: a pinned one or a GGUF file of the user's, with
/// its settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbedChoice {
    pub source: EmbedSource,
    /// `-c`: longest text embedded at once, in tokens.
    pub context: u32,
    /// `--pooling`, for models that need it (`last` for Qwen3-Embedding).
    pub pooling: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmbedSource {
    Feature(Feature),
    File(PathBuf),
}

/// A model file of the user's as a server was started with it: another path, size,
/// time or [`node`](Self::node) is another model, so its vectors would not fit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFile {
    pub path: PathBuf,
    pub size: u64,
    pub modified: Option<std::time::SystemTime>,
    /// Which file it is, so a file put in its place or rewritten with the same size
    /// and time is told apart: on unix its device, inode and change time (seconds
    /// and nanoseconds); on Windows its volume serial number, the high and low
    /// halves of its 128-bit file id, and its change time. The change time is
    /// `node[3]`; zero means it was not read.
    pub node: [i64; 4],
    /// False when the id could not be read. With a change time that was read,
    /// that is not a different file: a failed id must not on its own restart
    /// the server. With no change time either, the stamp is only the path,
    /// size and modified time from a failed open.
    pub node_known: bool,
    /// True when `node[3]` was read. Zero is then a real change time (FAT,
    /// exFAT, some SMB), not a failed open. False when the read did not
    /// happen: `node[3]` is zero and must not be treated as that volume's value.
    pub change_known: bool,
}

impl ModelFile {
    /// `path` as it is now. `None` when it cannot be read, and on Windows when
    /// the attribute open failed: that is not stored as a `[0; 4]` stamp.
    #[cfg(windows)]
    pub fn of(path: &std::path::Path) -> Option<ModelFile> {
        match Self::see(path) {
            Seen::File(stamp) => Some(stamp),
            // Metadata from a failed open is not an identity. Callers that
            // need the size use [`Seen`].
            Seen::Unopened(_) | Seen::Missing => None,
        }
    }

    /// `path` as it is now; `None` when it cannot be read.
    #[cfg(not(windows))]
    pub fn of(path: &std::path::Path) -> Option<ModelFile> {
        let m = fs::metadata(path).ok()?;
        Some(ModelFile {
            path: path.to_path_buf(),
            size: m.len(),
            modified: m.modified().ok(),
            node: node_of(path, &m),
            node_known: true,
            // `ctime` is always part of the metadata. Zero nanoseconds is a
            // real value, not an unread change time.
            change_known: true,
        })
    }

    /// This request's reading of `path`, including a failed attribute open.
    /// On Unix a failed `metadata` is [`Seen::Missing`]; there is no separate
    /// attribute open.
    pub(crate) fn see(path: &std::path::Path) -> Seen {
        #[cfg(windows)]
        {
            see_windows(path)
        }
        #[cfg(not(windows))]
        {
            match Self::of(path) {
                Some(stamp) => Seen::File(stamp),
                None => Seen::Missing,
            }
        }
    }

    /// A failed attribute open kept only as path, size and modified time.
    /// The id was not read and neither was the change time. A successful open
    /// whose change time is zero is not this: [`change_known`](Self::change_known)
    /// is set, and the stamp stays.
    pub(crate) fn open_failed(&self) -> bool {
        !self.node_known && !self.change_known
    }

    /// Path, size and modified time, without the file id or the change time.
    pub(crate) fn meta(&self) -> FileMeta {
        FileMeta {
            path: self.path.clone(),
            size: self.size,
            modified: self.modified,
        }
    }

    /// Whether this is the same file `other` was taken from. An unknown id is
    /// not a different file when its change time was read. A failed open (no
    /// id and no change time) is not the same file: a zero change time is not
    /// a reading, so it must not match a later one. A change time that was
    /// read is still compared, so a rewrite on a volume that has no file id
    /// (FAT, some SMB) is not missed.
    pub fn same_as(&self, other: &ModelFile) -> bool {
        self.path == other.path
            && self.size == other.size
            && self.modified == other.modified
            && self.same_node(other)
    }

    fn same_node(&self, other: &ModelFile) -> bool {
        // A failed open has no change time. It must not match every later one
        // ([`change_time_same`] treats zero as "not read").
        if self.open_failed() || other.open_failed() {
            return false;
        }
        if self.node_known && other.node_known {
            if self.node[..3] != other.node[..3] {
                return false;
            }
            return same_change(self, other);
        }
        // No file id on at least one side. A change time that was read still
        // tells a rewrite apart, except zero: a volume that reports no change
        // time (FAT, exFAT, some SMB) is compared by size and modified time.
        if self.change_known && other.change_known {
            if self.node[3] == 0 || other.node[3] == 0 {
                return true;
            }
            return self.node[3] == other.node[3];
        }
        change_time_same(self.node[3], other.node[3])
    }

    /// On Windows, copies `now`'s change time when this stamp's id is known,
    /// its change time was not read, and `now` is the same path, size, modified
    /// time and id with a real change time. A missing change time matches every
    /// later one ([`same_change`]), so without this a rewrite that keeps
    /// the id, size and modified time is never seen. The first reading still
    /// counts as the same file. On Unix `node[3]` is nanoseconds and zero is a
    /// real value, so this does nothing. Returns whether the stamp changed.
    pub(crate) fn adopt_change_time(&mut self, now: &ModelFile) -> bool {
        let Some(time) = change_time_learned(self, now) else {
            return false;
        };
        #[cfg(windows)]
        {
            self.node[3] = time;
            self.change_known = true;
            true
        }
        #[cfg(not(windows))]
        {
            let _ = time;
            false
        }
    }
}

/// Whether two change times are the same reading. Zero was not read.
fn change_time_same(a: i64, b: i64) -> bool {
    a == 0 || b == 0 || a == b
}

/// The change time to store when `stored` has a known id but no change time
/// and `now` is that same file with one. See [`ModelFile::adopt_change_time`].
fn change_time_learned(stored: &ModelFile, now: &ModelFile) -> Option<i64> {
    (stored.node_known
        && now.node_known
        && !stored.change_known
        && now.change_known
        && stored.node[3] == 0
        && now.node[3] != 0
        && stored.path == now.path
        && stored.size == now.size
        && stored.modified == now.modified
        && stored.node[..3] == now.node[..3])
        .then_some(now.node[3])
}

/// `stored` with the change time from `now`, when that time was missing and
/// has now been read. `None` when there is nothing to copy. A genuine zero
/// ([`ModelFile::change_known`]) is not overwritten.
pub(crate) fn stamp_learning_change(stored: &ModelFile, now: &ModelFile) -> Option<ModelFile> {
    let time = change_time_learned(stored, now)?;
    let mut updated = stored.clone();
    updated.node[3] = time;
    updated.change_known = true;
    Some(updated)
}

/// Both ids were read. An unread change time matches a later one on Windows
/// so the stamp can learn it. A change time that was read, including zero,
/// has to be the same value.
fn same_change(a: &ModelFile, b: &ModelFile) -> bool {
    if a.change_known && b.change_known {
        return a.node[3] == b.node[3];
    }
    #[cfg(windows)]
    {
        change_time_same(a.node[3], b.node[3])
    }
    #[cfg(not(windows))]
    {
        // Zero nanoseconds was read. It is not filled in later.
        a.node[3] == b.node[3]
    }
}

/// Path, size and modified time of a model file. Kept when the attribute
/// open fails, so a later change of size or time is still visible.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileMeta {
    pub path: PathBuf,
    pub size: u64,
    pub modified: Option<std::time::SystemTime>,
}

impl FileMeta {
    pub(crate) fn same_place(&self, other: &FileMeta) -> bool {
        self.path == other.path && self.size == other.size && self.modified == other.modified
    }

    /// A stamp that remembers this metadata and nothing else. Not a file id
    /// and not a change time, so [`ModelFile::same_as`] does not treat it as
    /// a later reading.
    pub(crate) fn into_stamp(self) -> ModelFile {
        ModelFile {
            path: self.path,
            size: self.size,
            modified: self.modified,
            node: [0; 4],
            node_known: false,
            change_known: false,
        }
    }
}

/// How the attribute open of a model file turned out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Seen {
    /// A stamp worth comparing. A change time of zero that was actually read
    /// is this, not a failed open.
    File(ModelFile),
    /// The attribute open failed. `Some` is the path, size and modified time
    /// when `metadata` still worked. Not a `[0; 4]` node.
    Unopened(Option<FileMeta>),
    /// The file cannot be seen, including when the open failed with not-found.
    Missing,
}

/// What one request does with the stamp from when the server started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RequestStamp {
    /// Keep serving. `store` is a stamp to remember: a real reading whose
    /// size and modified time match the start, or a change time learned for
    /// a known id. A failed open does not put a change time here.
    Serve { store: Option<ModelFile> },
    /// The file cannot be seen and there is no stamp to compare. The server
    /// is not restarted; there is nothing new to start on.
    Wait,
    /// The file is not the one the server started with. Start it again.
    Restart,
}

/// Whether the index key should be read again while the attribute open fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnopenedHold {
    /// Same path, size and modified time, or nothing to compare. Do not read
    /// the key on this tick.
    Wait,
    /// Size or modified time changed. Read the key.
    Reread,
}

/// Turns an attribute open into [`Seen`]. `NotFound` is missing even when
/// metadata was also passed. Any other error keeps that metadata. A stamp
/// whose id and change time were both unread becomes [`Seen::Unopened`] with
/// its path, size and modified time, not [`Seen::File`].
///
/// [`see_windows`](self::see_windows) is the caller. Linux has no separate
/// attribute open, so a non-test Linux build does not reach this.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn classify_open(
    error: Option<std::io::ErrorKind>,
    meta: Option<FileMeta>,
    read: Option<ModelFile>,
) -> Seen {
    if error == Some(std::io::ErrorKind::NotFound) {
        return Seen::Missing;
    }
    if error.is_some() {
        return match meta {
            Some(meta) => Seen::Unopened(Some(meta)),
            None => Seen::Missing,
        };
    }
    match read {
        Some(stamp) if !stamp.open_failed() => Seen::File(stamp),
        Some(stamp) => Seen::Unopened(Some(stamp.meta())),
        None => match meta {
            Some(meta) => Seen::Unopened(Some(meta)),
            None => Seen::Missing,
        },
    }
}

/// The stamp stored when the server starts. A failed open keeps its path,
/// size and modified time, and not a `[0; 4]` node. The next request compares
/// those and reads the id again.
pub(crate) fn startup_stamp(seen: Seen) -> Option<ModelFile> {
    match seen {
        Seen::File(stamp) => Some(stamp),
        Seen::Unopened(Some(meta)) => Some(meta.into_stamp()),
        Seen::Unopened(None) | Seen::Missing => None,
    }
}

/// The stamp a start keeps. A reading from this start wins. When this start
/// cannot see the file, `remembered` is the file from the request that
/// restarted the previous server, and only when the caller has already
/// checked that it is the same path. The next request compares against it.
/// Without that, a start that keeps missing the file restarts on every
/// request.
pub(crate) fn stamp_for_start(seen: Seen, remembered: Option<&ModelFile>) -> Option<ModelFile> {
    match seen {
        Seen::Missing => remembered.cloned(),
        other => startup_stamp(other),
    }
}

/// `stored` is the stamp from server start. A failed open is stored as
/// metadata only. `seen` is this request's reading.
///
/// A different size or modified time restarts the server. The same metadata
/// keeps serving and does not copy a change time onto the failed open. A
/// real reading is stored only when its path, size and modified time match
/// the metadata from the start. Repeated failed opens with that same
/// metadata do not restart. A file that was missing at the start, and is a
/// real reading now, restarts the server too: the process that started
/// without it is not this file. The caller keeps that reading for the next
/// start ([`stamp_for_start`]). A start that misses the file again compares
/// against it, so the race does not restart on every request.
pub(crate) fn request_stamp(stored: Option<&ModelFile>, seen: Seen) -> RequestStamp {
    let seen = match seen {
        Seen::File(stamp) if stamp.open_failed() => Seen::Unopened(Some(stamp.meta())),
        other => other,
    };
    if let Some(restart) = metadata_restart(stored, &seen) {
        return restart;
    }
    match (stored, seen) {
        (Some(stored), Seen::File(now)) if stored.open_failed() => {
            if stored.meta().same_place(&now.meta()) {
                RequestStamp::Serve { store: Some(now) }
            } else {
                RequestStamp::Wait
            }
        }
        (Some(stored), Seen::File(now)) if stored.same_as(&now) => RequestStamp::Serve {
            store: stamp_learning_change(stored, &now),
        },
        (Some(stored), Seen::File(now)) if stored.path == now.path => RequestStamp::Restart,
        // Another path is another model. The caller that switched models
        // already restarts the server; this request only waits.
        (Some(_), Seen::File(_)) => RequestStamp::Wait,
        // Missing at the start, and a real file now. Restart the server that
        // started without it. The caller keeps this reading for the next
        // start: if that start misses the file too, the next request
        // compares against it instead of restarting again. A failed open
        // was turned into [`Seen::Unopened`] above, so metadata alone does
        // not take this path.
        (None, Seen::File(_)) => RequestStamp::Restart,
        (_, Seen::Unopened(_)) => RequestStamp::Serve { store: None },
        (Some(_), Seen::Missing) => RequestStamp::Restart,
        (None, Seen::Missing) => RequestStamp::Wait,
    }
}

/// Size or modified time changed on the same path: the server is running a
/// different file. `None` when they still match, or there is nothing to compare.
fn metadata_restart(stored: Option<&ModelFile>, seen: &Seen) -> Option<RequestStamp> {
    let stored = stored?;
    let now = match seen {
        Seen::File(stamp) => stamp.meta(),
        Seen::Unopened(Some(meta)) => meta.clone(),
        Seen::Unopened(None) | Seen::Missing => return None,
    };
    (stored.path == now.path && !stored.meta().same_place(&now)).then_some(RequestStamp::Restart)
}

/// While the attribute open keeps failing: read the key when the size or the
/// modified time changed, and not on every tick when they did not.
pub(crate) fn hold_for_unopened(stored: Option<&FileMeta>, now: Option<&FileMeta>) -> UnopenedHold {
    match (stored, now) {
        (Some(stored), Some(now)) if stored.path == now.path && !stored.same_place(now) => {
            UnopenedHold::Reread
        }
        _ => UnopenedHold::Wait,
    }
}

/// Whether `now` may replace the stamp the server started with. A different
/// file is refused. A failed open is refused. A real reading may replace
/// metadata from the start when the size and modified time match, and a
/// known id may gain the change time it did not have.
pub(crate) fn may_store_started(current: Option<&ModelFile>, now: &ModelFile) -> bool {
    if now.open_failed() {
        return false;
    }
    match current {
        None => true,
        Some(stored) if stored.open_failed() => stored.meta().same_place(&now.meta()),
        Some(stored) => {
            stored.node_known
                && now.node_known
                && !stored.change_known
                && now.change_known
                && stored.meta().same_place(&now.meta())
                && stored.node[..3] == now.node[..3]
        }
    }
}

#[cfg(unix)]
fn node_of(_: &std::path::Path, m: &fs::Metadata) -> [i64; 4] {
    use std::os::unix::fs::MetadataExt;
    // Bits kept as they are: only compared.
    [m.dev() as i64, m.ino() as i64, m.ctime(), m.ctime_nsec()]
}

/// One open, for attributes only: no read or write access, so a scanner or
/// OneDrive can still share the file, and `FILE_FLAG_BACKUP_SEMANTICS` lets the
/// call succeed where a data open would not. The 128-bit file id (`FileIdInfo`)
/// and the change time both come from that handle. The change time, not the
/// last-write time: a rewrite that puts the modified time back still moves the
/// change time, and the last-write time is already [`ModelFile::modified`].
/// When the id cannot be read (FAT, some SMB) the change time is kept anyway.
/// A failed open is not a `[0; 4]` node. Path, size and modified time are
/// kept when `metadata` works, and the next request reads the id again
/// (issue #43). A change time of zero that `FileBasicInfo` actually returned
/// is a real reading.
#[cfg(windows)]
fn see_windows(path: &std::path::Path) -> Seen {
    let file = match open_for_attributes(path) {
        Ok(file) => file,
        Err(e) => {
            let meta = fs::metadata(path).ok().map(|m| FileMeta {
                path: path.to_path_buf(),
                size: m.len(),
                modified: m.modified().ok(),
            });
            return classify_open(Some(e.kind()), meta, None);
        }
    };
    // The handle is open. Its own metadata can still fail; the path's
    // metadata is the fallback, and the id and change time already read from
    // the handle are kept.
    let Ok(m) = file.metadata().or_else(|_| fs::metadata(path)) else {
        return Seen::Missing;
    };
    let (id, change) = windows_node(&file);
    let mut node = [0; 4];
    if let Some([volume, hi, lo]) = id {
        node[0] = volume;
        node[1] = hi;
        node[2] = lo;
    }
    if let Some(change) = change {
        node[3] = change;
    }
    let stamp = ModelFile {
        path: path.to_path_buf(),
        size: m.len(),
        modified: m.modified().ok(),
        node,
        node_known: id.is_some(),
        change_known: change.is_some(),
    };
    classify_open(None, Some(stamp.meta()), Some(stamp))
}

/// Opens `path` with access 0, every share flag, and `FILE_FLAG_BACKUP_SEMANTICS`.
#[cfg(windows)]
fn open_for_attributes(path: &std::path::Path) -> std::io::Result<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    fs::OpenOptions::new()
        .access_mode(0)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

/// The 128-bit id as `(volume, high, low)` when `FileIdInfo` works, and the
/// change time when `FileBasicInfo` works. Either may be missing.
#[cfg(windows)]
fn windows_node(file: &fs::File) -> (Option<[i64; 3]>, Option<i64>) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FileBasicInfo, FileIdInfo, GetFileInformationByHandleEx, FILE_BASIC_INFO, FILE_ID_INFO,
    };
    // SAFETY: all-zero is a valid value of these plain structs.
    let mut id: FILE_ID_INFO = unsafe { std::mem::zeroed() };
    let mut basic: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
    let handle = file.as_raw_handle();
    // SAFETY: the handle is owned by `file` and open; each buffer outlives its
    // call and is as large as said.
    let (got_id, got_basic) = unsafe {
        (
            GetFileInformationByHandleEx(
                handle as _,
                FileIdInfo,
                (&mut id as *mut FILE_ID_INFO).cast(),
                std::mem::size_of::<FILE_ID_INFO>() as u32,
            ) != 0,
            GetFileInformationByHandleEx(
                handle as _,
                FileBasicInfo,
                (&mut basic as *mut FILE_BASIC_INFO).cast(),
                std::mem::size_of::<FILE_BASIC_INFO>() as u32,
            ) != 0,
        )
    };
    let file_id = if got_id {
        let bytes = id.FileId.Identifier;
        // The first eight bytes are the low half. The names used to be swapped.
        let lo = le_i64(&bytes[0..8]);
        let hi = le_i64(&bytes[8..16]);
        match (hi, lo) {
            (Some(hi), Some(lo)) => Some([id.VolumeSerialNumber as i64, hi, lo]),
            _ => None,
        }
    } else {
        None
    };
    let change = got_basic.then_some(basic.ChangeTime);
    (file_id, change)
}

#[cfg(windows)]
fn le_i64(bytes: &[u8]) -> Option<i64> {
    Some(i64::from_le_bytes(bytes.try_into().ok()?))
}

#[cfg(not(any(unix, windows)))]
fn node_of(_: &std::path::Path, _: &fs::Metadata) -> [i64; 4] {
    [0; 4]
}

pub const POOLINGS: [&str; 5] = ["none", "mean", "cls", "last", "rank"];
pub const MIN_CONTEXT: u32 = 256;
pub const MAX_CONTEXT: u32 = 32_768;

impl EmbedChoice {
    /// `--embeddings` with the context as the batch too, so one text is embedded in
    /// one batch. A pooling llama-server does not know is left out.
    pub fn args(&self) -> Vec<String> {
        let c = self.context.clamp(MIN_CONTEXT, MAX_CONTEXT).to_string();
        let mut a: Vec<String> = ["--embeddings", "-c", &c, "-b", &c, "-ub", &c]
            .iter()
            .map(|s| s.to_string())
            .collect();
        if let Some(p) = self.pooling.as_deref().filter(|p| POOLINGS.contains(p)) {
            a.push("--pooling".into());
            a.push(p.into());
        }
        a
    }
}

/// Like [`plan_launch`], with the meaning-search model picked by the user for
/// [`Role::Embed`]. Without a choice, Embed uses the first installed pinned model.
pub fn plan_launch_with(
    layout: &Layout,
    state: &InstalledState,
    role: Role,
    embed: Option<&EmbedChoice>,
) -> Result<ServerLaunch, NotReady> {
    plan_launch_for(layout, state, role, embed, None)
}

/// Like [`plan_launch_with`], with the question reader picked by the user for
/// [`Role::Extract`]. Without a pick, Extract uses the first installed reader.
pub fn plan_launch_for(
    layout: &Layout,
    state: &InstalledState,
    role: Role,
    embed: Option<&EmbedChoice>,
    reader: Option<Feature>,
) -> Result<ServerLaunch, NotReady> {
    if let Some(f) = reader.filter(|_| role == Role::Extract) {
        if !Role::Extract.features().contains(&f) {
            return Err(NotReady::Broken(format!(
                "{} is not a question reader",
                f.id()
            )));
        }
        let set = &state
            .features
            .get(f.id())
            .ok_or(NotReady::NotInstalled)?
            .current;
        return launch_for(layout, state, role, f, set);
    }
    let Some(choice) = embed.filter(|_| role == Role::Embed) else {
        return plan_launch(layout, state, role);
    };
    let mut launch = match &choice.source {
        EmbedSource::Feature(f) => {
            if !Role::Embed.features().contains(f) {
                return Err(NotReady::Broken(format!(
                    "{} is not an embedding model",
                    f.id()
                )));
            }
            let set = &state
                .features
                .get(f.id())
                .ok_or(NotReady::NotInstalled)?
                .current;
            launch_for(layout, state, role, *f, set)?
        }
        EmbedSource::File(path) => launch_file(layout, state, role, path)?,
    };
    launch.extra = choice.args();
    Ok(launch)
}

/// Saved models for vision and script, plus the image toggle.
/// Meaning search and question reading keep their own settings.
/// Classification is not a saved model: [`Self::see_images`] is the only choice,
/// and a leftover `classify` entry in [`Self::active_models`] is ignored.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PurposePrefs {
    /// Role alias → [`Feature::id`] for vision and script. Embed, extract, and
    /// classify are not read from here.
    pub active_models: BTreeMap<String, String>,
    /// `None` until the user moves the “also look at images” toggle. `None` with
    /// the vision part installed is the old behaviour (classification sees images).
    pub see_images: Option<bool>,
}

/// One meaning-search entry the install list can offer: a pinned model or a GGUF
/// the user added in the search settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmbedEntry {
    pub id: String,
    pub label: String,
    pub feature: Option<Feature>,
    /// A file of the user's, not a pinned feature.
    pub own: bool,
}

/// The model a purpose will run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActiveModel {
    Feature(Feature),
    /// [`EmbedEntry::id`] of a GGUF the user added.
    Own(String),
}

/// What removing the active model of a purpose switches that purpose to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovalNotice {
    pub role: Role,
    /// `None` when nothing compatible is left.
    pub next: Option<ActiveModel>,
}

impl RemovalNotice {
    /// The name of the model that will be used next.
    pub fn next_label(&self) -> Option<String> {
        match &self.next {
            Some(ActiveModel::Feature(f)) => Some(f.short_name().to_string()),
            Some(ActiveModel::Own(id)) => Some(id.clone()),
            None => None,
        }
    }
}

/// The saved choices the install list reads and writes. Embed and the question
/// reader are the search settings. Vision and script are
/// [`PurposePrefs::active_models`]. Classification is [`Self::see_images`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModelChoice {
    pub active_models: BTreeMap<String, String>,
    pub see_images: Option<bool>,
    pub embed_model: String,
    pub question_reader: String,
    pub embed_entries: Vec<EmbedEntry>,
}

/// A borrowed view of [`ModelChoice`] over the live settings.
pub struct SelectionView<'a> {
    pub active_models: &'a BTreeMap<String, String>,
    pub embed_model: &'a str,
    pub question_reader: &'a str,
    pub embed_entries: &'a [EmbedEntry],
}

impl ModelChoice {
    pub fn view(&self) -> SelectionView<'_> {
        SelectionView {
            active_models: &self.active_models,
            embed_model: &self.embed_model,
            question_reader: &self.question_reader,
            embed_entries: &self.embed_entries,
        }
    }

    pub fn resolve(&self, role: Role, installed: &[Feature]) -> Option<ActiveModel> {
        resolve(role, installed, &self.view())
    }

    /// Forgets the saved model of every purpose that was running `removed`, and
    /// reports what each of those purposes uses next. A purpose whose saved id is
    /// cleared does not return to `removed` when that model is installed again.
    pub fn forget_removed(&mut self, removed: Feature, present: &[Feature]) -> Vec<RemovalNotice> {
        let roles = roles_using(removed, present, &self.view());
        let left: Vec<Feature> = present.iter().copied().filter(|f| *f != removed).collect();
        let mut notices = Vec::new();
        for role in roles {
            clear_role(
                role,
                &mut self.active_models,
                &mut self.embed_model,
                &mut self.question_reader,
            );
            notices.push(RemovalNotice {
                role,
                next: resolve(role, &left, &self.view()),
            });
        }
        notices
    }
}

/// Drops the saved id for `role`. The next launch uses the first installed
/// compatible model, or nothing when none is installed.
pub fn clear_role(
    role: Role,
    active_models: &mut BTreeMap<String, String>,
    embed_model: &mut String,
    question_reader: &mut String,
) {
    match role {
        Role::Classify | Role::Vision | Role::Script => {
            active_models.remove(role.alias());
        }
        Role::Embed => embed_model.clear(),
        Role::Extract => question_reader.clear(),
    }
}

/// Whether classification should look at images. A missing choice follows the
/// install: on when the vision part is already there (the old d1+image path).
pub fn see_images(saved: Option<bool>, images_installed: bool) -> bool {
    saved.unwrap_or(images_installed)
}

/// How classify is launched. The pickable model is always d1; the toggle only
/// decides whether the vision projector is loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClassifyFiles {
    /// The text-only d1 install.
    Text,
    /// d1 plus its vision projector (the old “d1 + images” install).
    Images,
    /// The projector install is the only copy of d1, and the toggle is off:
    /// those files, without the projector.
    TextFromBundle,
}

/// Which files classification runs. `None` when d1 is not installed at all.
pub fn classify_files(saved: Option<bool>, installed: &[Feature]) -> Option<ClassifyFiles> {
    let images = installed.contains(&Feature::ClassifyImages);
    let text = installed.contains(&Feature::Classify);
    if !images && !text {
        return None;
    }
    if see_images(saved, images) && images {
        Some(ClassifyFiles::Images)
    } else if text {
        Some(ClassifyFiles::Text)
    } else {
        Some(ClassifyFiles::TextFromBundle)
    }
}

/// Features whose record is in `state` (installed, waiting for an update, or damaged).
pub fn recorded_features(state: &InstalledState) -> Vec<Feature> {
    Feature::ALL
        .into_iter()
        .filter(|f| state.features.contains_key(f.id()))
        .collect()
}

/// Installed models the picker may offer, in the purpose's preferred order.
/// Classification offers d1 only, and only when d1's weights are installed
/// (the text install or the image bundle). The image bundle is not its own row.
pub fn choices(role: Role, installed: &[Feature]) -> Vec<Feature> {
    if role == Role::Classify {
        let present = installed
            .iter()
            .any(|f| matches!(f, Feature::Classify | Feature::ClassifyImages));
        return if present {
            vec![Feature::Classify]
        } else {
            Vec::new()
        };
    }
    role.features()
        .iter()
        .copied()
        .filter(|f| installed.contains(f) && role.allowed_kinds().contains(&f.kind()))
        .collect()
}

/// [`choices`] plus, for meaning search, GGUF files the user added.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerEntry {
    Feature(Feature),
    Own(String),
}

pub fn picker_entries(
    role: Role,
    installed: &[Feature],
    own_embed_ids: &[String],
) -> Vec<PickerEntry> {
    let mut out: Vec<PickerEntry> = choices(role, installed)
        .into_iter()
        .map(PickerEntry::Feature)
        .collect();
    if role == Role::Embed {
        for id in own_embed_ids {
            if !id.is_empty() {
                out.push(PickerEntry::Own(id.clone()));
            }
        }
    }
    out
}

/// A purpose group starts open when it already has a model. Nothing else is
/// remembered on disk; the window keeps a toggle only for the rest of the run.
pub fn group_starts_open(installed_count: usize) -> bool {
    installed_count > 0
}

/// How many models the group header counts: pickable installed models, and for
/// meaning search the user's own GGUF entries as well.
pub fn group_installed_count(role: Role, installed: &[Feature], own_embeds: usize) -> usize {
    let n = choices(role, installed).len();
    if role == Role::Embed {
        n + own_embeds
    } else {
        n
    }
}

/// The model `role` runs given what is installed and what was saved.
/// A saved id that is missing, not installed or the wrong kind is ignored, and
/// the first installed compatible model is used instead.
pub fn resolve(
    role: Role,
    installed: &[Feature],
    saved: &SelectionView<'_>,
) -> Option<ActiveModel> {
    match role {
        // A leftover `classify` id, including `classify-images`, is not a second
        // model. [`resolve_feature`] drops it and the purpose stays on d1.
        Role::Classify => resolve_feature(
            role,
            installed,
            saved.active_models.get(role.alias()).map(String::as_str),
        )
        .map(ActiveModel::Feature),
        Role::Embed => resolve_embed(installed, saved),
        Role::Extract => resolve_feature(role, installed, nonempty(saved.question_reader))
            .map(ActiveModel::Feature),
        Role::Vision | Role::Script => resolve_feature(
            role,
            installed,
            saved.active_models.get(role.alias()).map(String::as_str),
        )
        .map(ActiveModel::Feature),
    }
}

fn nonempty(id: &str) -> Option<&str> {
    let id = id.trim();
    (!id.is_empty()).then_some(id)
}

fn resolve_feature(role: Role, installed: &[Feature], saved: Option<&str>) -> Option<Feature> {
    if let Some(id) = saved.and_then(nonempty) {
        if let Some(f) = Feature::from_id(id) {
            if installed.contains(&f)
                && role.features().contains(&f)
                && role.allowed_kinds().contains(&f.kind())
                && f != Feature::ClassifyImages
            {
                return Some(f);
            }
        }
    }
    choices(role, installed).into_iter().next()
}

fn resolve_embed(installed: &[Feature], saved: &SelectionView<'_>) -> Option<ActiveModel> {
    if let Some(id) = nonempty(saved.embed_model) {
        if let Some(entry) = saved.embed_entries.iter().find(|e| e.id == id) {
            if entry.own {
                return Some(ActiveModel::Own(entry.id.clone()));
            }
            if let Some(f) = entry.feature {
                if installed.contains(&f) && role_allows(Role::Embed, f) {
                    return Some(ActiveModel::Feature(f));
                }
            }
        }
    }
    choices(Role::Embed, installed)
        .into_iter()
        .next()
        .map(ActiveModel::Feature)
}

fn role_allows(role: Role, feature: Feature) -> bool {
    role.features().contains(&feature) && role.allowed_kinds().contains(&feature.kind())
}

/// Purposes whose running model is `removed`.
fn roles_using(removed: Feature, present: &[Feature], saved: &SelectionView<'_>) -> Vec<Role> {
    Role::ALL
        .into_iter()
        .filter(|role| uses_feature(*role, removed, present, saved))
        .collect()
}

fn uses_feature(
    role: Role,
    removed: Feature,
    present: &[Feature],
    saved: &SelectionView<'_>,
) -> bool {
    match resolve(role, present, saved) {
        Some(ActiveModel::Feature(f)) if f == removed => true,
        // d1 is one model. The image bundle is that model when it is the only
        // copy of the weights; removing it then clears the classify choice.
        Some(ActiveModel::Feature(Feature::Classify))
            if role == Role::Classify
                && removed == Feature::ClassifyImages
                && !present.contains(&Feature::Classify) =>
        {
            true
        }
        _ => false,
    }
}

/// Notices for the remove confirmation: each purpose that loses its model, and
/// the model it will use afterwards (once the saved choice is cleared).
pub fn removal_notices(
    removed: Feature,
    present: &[Feature],
    saved: &SelectionView<'_>,
) -> Vec<RemovalNotice> {
    let mut choice = ModelChoice {
        active_models: saved.active_models.clone(),
        see_images: None,
        embed_model: saved.embed_model.to_string(),
        question_reader: saved.question_reader.to_string(),
        embed_entries: saved.embed_entries.to_vec(),
    };
    choice.forget_removed(removed, present)
}

/// Launches classification. `see_images` is the saved toggle (`None` when the
/// user has never moved it).
pub fn plan_classify(
    layout: &Layout,
    state: &InstalledState,
    see_images_saved: Option<bool>,
) -> Result<ServerLaunch, NotReady> {
    let installed = recorded_features(state);
    match classify_files(see_images_saved, &installed) {
        None => Err(NotReady::NotInstalled),
        Some(ClassifyFiles::Text) => {
            launch_recorded(layout, state, Role::Classify, Feature::Classify)
        }
        Some(ClassifyFiles::Images) => {
            launch_recorded(layout, state, Role::Classify, Feature::ClassifyImages)
        }
        Some(ClassifyFiles::TextFromBundle) => {
            let mut launch =
                launch_recorded(layout, state, Role::Classify, Feature::ClassifyImages)?;
            launch.mmproj = None;
            Ok(launch)
        }
    }
}

/// Launches `role` on the saved feature when that feature is installed and a
/// kind this purpose allows. Otherwise the first installed feature, as
/// [`plan_launch`] does.
pub fn plan_saved(
    layout: &Layout,
    state: &InstalledState,
    role: Role,
    saved: Option<&str>,
) -> Result<ServerLaunch, NotReady> {
    if let Some(f) = saved.and_then(Feature::from_id) {
        if role.features().contains(&f) && role.allowed_kinds().contains(&f.kind()) {
            if let Some(rec) = state.features.get(f.id()) {
                return launch_for(layout, state, role, f, &rec.current);
            }
        }
    }
    plan_launch(layout, state, role)
}

/// [`plan_launch_for`] after the per-purpose choice. Classify follows the image
/// toggle. Vision and script follow `prefs` and otherwise the first installed
/// model. Meaning search and the question reader are unchanged: they still come
/// from `embed` and `reader`.
pub fn plan_with_prefs(
    layout: &Layout,
    state: &InstalledState,
    role: Role,
    embed: Option<&EmbedChoice>,
    reader: Option<Feature>,
    prefs: &PurposePrefs,
) -> Result<ServerLaunch, NotReady> {
    match role {
        Role::Classify => plan_classify(layout, state, prefs.see_images),
        Role::Vision | Role::Script => plan_saved(
            layout,
            state,
            role,
            prefs.active_models.get(role.alias()).map(String::as_str),
        ),
        Role::Embed | Role::Extract => plan_launch_for(layout, state, role, embed, reader),
    }
}

fn launch_recorded(
    layout: &Layout,
    state: &InstalledState,
    role: Role,
    feature: Feature,
) -> Result<ServerLaunch, NotReady> {
    let set = &state
        .features
        .get(feature.id())
        .ok_or(NotReady::NotInstalled)?
        .current;
    launch_for(layout, state, role, feature, set)
}

/// A model file outside the app's store, run with any installed runtime.
fn launch_file(
    layout: &Layout,
    state: &InstalledState,
    role: Role,
    model: &std::path::Path,
) -> Result<ServerLaunch, NotReady> {
    if !model.is_absolute()
        || !model
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("gguf"))
    {
        return Err(NotReady::Broken("the model must be a .gguf file".into()));
    }
    if !fs::metadata(model).is_ok_and(|m| m.is_file()) {
        return Err(NotReady::Broken(format!("{} is missing", model.display())));
    }
    let exe = state
        .runtimes
        .iter()
        .filter(|(name, _)| is_runtime_dir_name(name) && is_one_component(name))
        .map(|(name, rec)| layout.runtime_root().join(name).join(&rec.exe_rel_path))
        .find(|exe| fs::symlink_metadata(exe).is_ok_and(|m| m.is_file()))
        .ok_or(NotReady::NotInstalled)?;
    Ok(ServerLaunch {
        role,
        feature: None,
        exe,
        model: model.to_path_buf(),
        mmproj: None,
        extra: role.extra_args().iter().map(|s| s.to_string()).collect(),
    })
}

/// `name` is exactly one plain path component (no `..`, root, prefix or separator).
fn is_one_component(name: &str) -> bool {
    let mut parts = std::path::Path::new(name).components();
    matches!(
        (parts.next(), parts.next()),
        (Some(std::path::Component::Normal(n)), None) if n == name
    )
}

fn launch_for(
    layout: &Layout,
    state: &InstalledState,
    role: Role,
    feature: Feature,
    set: &FileSet,
) -> Result<ServerLaunch, NotReady> {
    let runtime = set
        .runtime
        .as_ref()
        .ok_or_else(|| NotReady::Broken("no runtime recorded".into()))?;
    // `InstalledState::load` checks these too; a state built in memory is checked here.
    if !is_runtime_dir_name(runtime) || !is_one_component(runtime) {
        return Err(NotReady::Broken("bad runtime folder recorded".into()));
    }
    let rec = state
        .runtimes
        .get(runtime)
        .ok_or_else(|| NotReady::Broken(format!("runtime {} not recorded", runtime)))?;
    let rel = std::path::Path::new(&rec.exe_rel_path);
    if !rel
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
    {
        return Err(NotReady::Broken("bad server path recorded".into()));
    }
    let exe = layout.runtime_root().join(runtime).join(rel);
    if !fs::symlink_metadata(&exe).is_ok_and(|m| m.is_file()) {
        return Err(NotReady::Broken(format!("{} is missing", exe.display())));
    }
    let gguf = |b: &&BlobRef| b.name.to_ascii_lowercase().ends_with(".gguf");
    let is_proj = |b: &BlobRef| b.name.to_ascii_lowercase().starts_with("mmproj");
    let model = set.blobs.iter().filter(gguf).find(|b| !is_proj(b));
    let mmproj = set.blobs.iter().filter(gguf).find(|b| is_proj(b));
    let model = model.ok_or_else(|| NotReady::Broken("no model file recorded".into()))?;
    let path_of = |b: &BlobRef| -> Result<PathBuf, NotReady> {
        if !is_sha256_hex(&b.sha256) {
            return Err(NotReady::Broken("bad file hash recorded".into()));
        }
        let p = layout.blob(&b.sha256);
        match fs::symlink_metadata(&p) {
            Ok(m) if m.is_file() && m.len() == b.size => Ok(p),
            _ => Err(NotReady::Broken(format!(
                "{} is missing or damaged",
                b.name
            ))),
        }
    };
    Ok(ServerLaunch {
        role,
        feature: Some(feature),
        exe,
        model: path_of(model)?,
        mmproj: mmproj.map(path_of).transpose()?,
        extra: role.extra_args().iter().map(|s| s.to_string()).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(node: [i64; 4], known: bool) -> ModelFile {
        ModelFile {
            path: "m.gguf".into(),
            size: 4,
            modified: None,
            node,
            node_known: known,
            // Zero with an unknown id is a failed open. Zero with a known id
            // is an unread change time. A non-zero change time was read.
            change_known: node[3] != 0,
        }
    }

    fn meta_of(stamp: &ModelFile) -> FileMeta {
        stamp.meta()
    }

    /// An unknown id is not another file when its change time was read. A
    /// failed open, with no change time, is not the same file (issue #43). A
    /// change time that was read still tells a rewrite apart when the volume
    /// has no file id (히나타, PR #36).
    #[test]
    fn a_change_time_counts_when_the_file_id_does_not() {
        let known = file([9, 1, 2, 100], true);
        let mut unknown = known.clone();
        unknown.node = [0; 4];
        unknown.node_known = false;
        unknown.change_known = false;
        assert!(unknown.open_failed());
        assert!(!known.same_as(&unknown));

        let with_time = file([0, 0, 0, 100], false);
        let other_time = file([0, 0, 0, 200], false);
        assert!(!with_time.open_failed());
        assert!(!with_time.same_as(&other_time));
        assert!(with_time.same_as(&file([7, 8, 9, 100], true)));
        assert!(!with_time.same_as(&file([7, 8, 9, 101], true)));
        // Both ids known: the whole node, including a changed id.
        assert!(!known.same_as(&file([9, 1, 3, 100], true)));
        assert!(known.same_as(&file([9, 1, 2, 100], true)));
        // Zero was not read. For a known id on Windows that is not a
        // difference (the stamp learns the time later). For a failed open it
        // is not the same file; `change_time_same` itself still treats zero
        // as unread so the known-id path can learn it.
        assert!(change_time_same(0, 100));
        assert!(change_time_same(100, 0));
        assert!(change_time_same(100, 100));
        assert!(!change_time_same(100, 101));
        #[cfg(windows)]
        {
            assert!(known.same_as(&file([9, 1, 2, 0], true)));
            assert!(!file([9, 1, 2, 0], true).same_as(&file([9, 1, 3, 100], true)));
        }
    }

    /// A failed attribute open is not the same file as a later real reading,
    /// even at the same path, size and modified time (issue #43).
    #[test]
    fn a_failed_open_is_not_the_same_file_as_a_real_stamp() {
        let failed = file([0; 4], false);
        let real = file([9, 1, 2, 100], true);
        assert!(failed.open_failed());
        assert!(!failed.same_as(&real));
        assert!(!real.same_as(&failed));
        assert_eq!(failed.path, real.path);
        assert_eq!(failed.size, real.size);
        assert_eq!(failed.modified, real.modified);
        // Two failed opens are not a reading either.
        assert!(!failed.same_as(&failed));
        // A change time that was read still matches, with or without an id.
        let with_time = file([0, 0, 0, 100], false);
        assert!(with_time.same_as(&real));
        assert!(!with_time.same_as(&file([9, 1, 2, 101], true)));
    }

    /// A volume with no file id that reports change time 0 is a real reading.
    /// It is compared by size and modified time, and it is not a failed open.
    #[test]
    fn a_zero_change_time_on_a_volume_without_a_file_id_is_not_a_failed_open() {
        let mut zero = file([0; 4], false);
        zero.change_known = true;
        assert!(
            !zero.open_failed(),
            "the change time was read, and it is zero"
        );
        assert!(
            classify_open(None, Some(zero.meta()), Some(zero.clone())) == Seen::File(zero.clone())
        );
        let same = zero.clone();
        assert!(zero.same_as(&same));
        let mut bigger = zero.clone();
        bigger.size += 1;
        assert!(
            !zero.same_as(&bigger),
            "size is the comparison when change time is zero"
        );
        let mut later = zero.clone();
        later.modified = Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(5));
        assert!(!zero.same_as(&later));
        // A non-zero change time on another reading of the same size is not
        // a difference by itself: this volume has no change time to compare.
        let mut timed = zero.clone();
        timed.node[3] = 100;
        assert!(zero.same_as(&timed));
        // Two non-zero change times still tell a rewrite apart.
        let mut other = timed.clone();
        other.node[3] = 101;
        assert!(!timed.same_as(&other));
        // A failed open is not this reading.
        let failed = file([0; 4], false);
        assert!(failed.open_failed());
        assert!(!zero.same_as(&failed));
    }

    /// The start keeps the size and modified time of a failed open. The next
    /// request reads again. The same metadata does not restart and does not
    /// learn a change time. A different size does restart. A real reading is
    /// stored only when it matches that metadata (issue #43).
    #[test]
    fn a_failed_open_is_read_again_on_the_next_request() {
        let failed = file([0; 4], false);
        let real = file([9, 1, 2, 100], true);
        let meta = meta_of(&real);
        assert!(failed.open_failed());

        let stored = startup_stamp(Seen::Unopened(Some(meta.clone()))).expect("metadata is kept");
        assert!(stored.open_failed());
        assert_eq!(stored.size, meta.size);
        assert_eq!(stored.modified, meta.modified);
        assert_eq!(startup_stamp(Seen::Unopened(None)), None);
        assert_eq!(startup_stamp(Seen::File(real.clone())), Some(real.clone()));
        // Not-found is missing, even if some metadata was passed along.
        assert_eq!(
            classify_open(Some(std::io::ErrorKind::NotFound), Some(meta.clone()), None),
            Seen::Missing
        );
        assert_eq!(
            classify_open(
                Some(std::io::ErrorKind::PermissionDenied),
                Some(meta.clone()),
                None
            ),
            Seen::Unopened(Some(meta.clone()))
        );

        // Still unopened, same size: keep serving. Do not restart, and do not
        // store a change time. Repeated failures stay here.
        let again = Seen::Unopened(Some(meta.clone()));
        for _ in 0..3 {
            assert_eq!(
                request_stamp(Some(&stored), again.clone()),
                RequestStamp::Serve { store: None }
            );
        }
        assert_eq!(
            hold_for_unopened(Some(&stored.meta()), Some(&meta)),
            UnopenedHold::Wait
        );

        // The first real reading matches the start. Remember it. Its change
        // time is the reading's own, not one copied onto the failed open.
        assert_eq!(
            request_stamp(Some(&stored), Seen::File(real.clone())),
            RequestStamp::Serve {
                store: Some(real.clone())
            }
        );
        assert!(may_store_started(Some(&stored), &real));
        assert!(!may_store_started(Some(&real), &failed));

        // A different size is not learned, at the start or while opens fail.
        let mut bigger = real.clone();
        bigger.size += 1;
        assert_eq!(
            request_stamp(Some(&stored), Seen::File(bigger.clone())),
            RequestStamp::Restart
        );
        assert!(!may_store_started(Some(&stored), &bigger));
        let bigger_meta = bigger.meta();
        assert_eq!(
            request_stamp(Some(&stored), Seen::Unopened(Some(bigger_meta.clone()))),
            RequestStamp::Restart
        );
        assert_eq!(
            request_stamp(Some(&real), Seen::Unopened(Some(bigger_meta.clone()))),
            RequestStamp::Restart
        );
        assert_eq!(
            hold_for_unopened(Some(&real.meta()), Some(&bigger_meta)),
            UnopenedHold::Reread
        );
        let mut later = meta.clone();
        later.modified = Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(9));
        assert_eq!(
            hold_for_unopened(Some(&meta), Some(&later)),
            UnopenedHold::Reread
        );

        // No metadata was stored, and a real file is here now. The server
        // that started without it is started again. The file is not learned
        // onto that process.
        assert_eq!(
            request_stamp(None, Seen::File(bigger)),
            RequestStamp::Restart
        );

        // After the real stamp is stored, the same file keeps serving and a
        // rewrite restarts. A later open that fails with the same size does not.
        assert_eq!(
            request_stamp(Some(&real), Seen::File(real.clone())),
            RequestStamp::Serve { store: None }
        );
        let rewritten = file([9, 1, 2, 101], true);
        assert_eq!(
            request_stamp(Some(&real), Seen::File(rewritten)),
            RequestStamp::Restart
        );
        assert_eq!(
            request_stamp(Some(&real), Seen::Unopened(Some(meta))),
            RequestStamp::Serve { store: None }
        );
        assert_eq!(
            request_stamp(Some(&real), Seen::Missing),
            RequestStamp::Restart
        );
        assert_eq!(request_stamp(None, Seen::Missing), RequestStamp::Wait);
        let mut other_path = real.clone();
        other_path.path = "other.gguf".into();
        assert_eq!(
            request_stamp(Some(&real), Seen::File(other_path)),
            RequestStamp::Wait
        );

        // A known id learns a change time. A failed open does not.
        let unread = file([9, 1, 2, 0], true);
        let learned = stamp_learning_change(&unread, &real).expect("the time is copied");
        assert_eq!(learned.node[3], 100);
        assert!(learned.change_known);
        assert!(may_store_started(Some(&unread), &learned));
        assert_eq!(stamp_learning_change(&stored, &real), None);
        let genuine_zero = {
            let mut zero = file([9, 1, 2, 0], true);
            zero.change_known = true;
            zero
        };
        assert_eq!(
            stamp_learning_change(&genuine_zero, &real),
            None,
            "a change time of zero that was read is not unread"
        );
    }

    /// The server started with no file. A real reading now is not that
    /// process: the server is started again, and the file is not stored on
    /// it. A failed open passed as [`Seen::File`] is metadata only, so the
    /// same size keeps serving. Dropping that conversion restarts on it.
    #[test]
    fn a_file_missing_at_the_start_restarts_when_it_appears() {
        let real = file([9, 1, 2, 100], true);
        let failed = file([0; 4], false);
        assert!(failed.open_failed());
        assert_eq!(failed.size, real.size);
        assert_eq!(
            request_stamp(None, Seen::File(real.clone())),
            RequestStamp::Restart
        );
        assert_eq!(
            request_stamp(None, Seen::File(failed.clone())),
            RequestStamp::Serve { store: None },
            "a failed open is not a file the server can start on"
        );
        assert_eq!(
            request_stamp(Some(&real), Seen::File(failed.clone())),
            RequestStamp::Serve { store: None },
            "the same size, read as a failed open, keeps the running server"
        );
        let mut bigger = failed.clone();
        bigger.size += 1;
        assert_eq!(
            request_stamp(Some(&real), Seen::File(bigger.clone())),
            RequestStamp::Restart,
            "a failed open whose size changed is still a different file"
        );
        assert_eq!(
            request_stamp(None, Seen::Unopened(Some(real.meta()))),
            RequestStamp::Serve { store: None },
            "metadata with no reading is not a file appearing"
        );
    }

    /// A start that cannot see the file keeps the reading from the request
    /// that restarted the previous server. Its own reading wins when it has
    /// one. Dropping the `Missing` arm restarts on every request of the race.
    #[test]
    fn a_missing_start_keeps_the_reading_from_the_restart() {
        let real = file([9, 1, 2, 100], true);
        let mut other = real.clone();
        other.size += 1;
        assert_eq!(stamp_for_start(Seen::Missing, None), None);
        let kept = stamp_for_start(Seen::Missing, Some(&real)).expect("the reading is kept");
        assert!(kept.same_as(&real));
        let own =
            stamp_for_start(Seen::File(other.clone()), Some(&real)).expect("this start's file");
        assert!(own.same_as(&other), "a reading from this start wins");
        let failed = file([0; 4], false);
        let meta = stamp_for_start(Seen::Unopened(Some(failed.meta())), Some(&real))
            .expect("a failed open keeps its metadata");
        assert!(meta.open_failed());
        assert_eq!(meta.size, failed.size);
    }

    /// Each guard in [`may_store_started`] refuses a different stamp.
    /// Replacing one comparison with the other value stores that stamp.
    #[test]
    fn may_store_started_refuses_a_different_file() {
        let failed = file([0; 4], false);
        let real = file([9, 1, 2, 100], true);
        let unread = file([9, 1, 2, 0], true);
        let learned = stamp_learning_change(&unread, &real).expect("the time is copied");
        let mut bigger = real.clone();
        bigger.size += 1;
        let mut later = real.clone();
        later.modified = Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(9));
        let mut other_path = real.clone();
        other_path.path = "other.gguf".into();
        let mut other_id = learned.clone();
        other_id.node[0] = 8;
        let mut no_change = unread.clone();
        no_change.node[3] = 50;
        assert!(
            !no_change.change_known,
            "the change time is set and still unread"
        );
        let already = real.clone();
        assert!(already.change_known);

        let cases: [(&str, Option<&ModelFile>, &ModelFile, bool); 12] = [
            ("nothing stored, a real reading", None, &real, true),
            ("nothing stored, a failed open", None, &failed, false),
            ("failed open, same place", Some(&failed), &real, true),
            ("failed open, other size", Some(&failed), &bigger, false),
            ("failed open, other time", Some(&failed), &later, false),
            ("failed open, other path", Some(&failed), &other_path, false),
            (
                "failed open stored over itself",
                Some(&failed),
                &failed,
                false,
            ),
            (
                "known id learns a change time",
                Some(&unread),
                &learned,
                true,
            ),
            (
                "the new stamp has no change time",
                Some(&unread),
                &no_change,
                false,
            ),
            (
                "other size is not the learned file",
                Some(&unread),
                &bigger,
                false,
            ),
            (
                "other id is not the learned file",
                Some(&unread),
                &other_id,
                false,
            ),
            (
                "a change time already stored stays",
                Some(&already),
                &learned,
                false,
            ),
        ];
        for (name, current, now, allow) in cases {
            assert_eq!(may_store_started(current, now), allow, "{name}");
        }
    }

    /// A known id with no change time matches every later change time on
    /// Windows, which would hide a rewrite of the same id, size and modified
    /// time. The stamp takes the first real change time, and the next one
    /// differs (히나타, PR #38).
    #[test]
    fn a_known_id_learns_a_change_time_once_it_is_read() {
        let mut stored = file([9, 1, 2, 0], true);
        let read = file([9, 1, 2, 50], true);
        assert_eq!(change_time_learned(&stored, &read), Some(50));
        assert_eq!(
            change_time_learned(&stored, &file([9, 1, 3, 50], true)),
            None,
            "a different id is not this file"
        );
        assert_eq!(
            change_time_learned(&read, &file([9, 1, 2, 60], true)),
            None,
            "a change time already stored is left as it is"
        );
        assert_eq!(
            change_time_learned(&stored, &file([9, 1, 2, 0], true)),
            None
        );
        let mut unknown = stored.clone();
        unknown.node_known = false;
        assert_eq!(change_time_learned(&unknown, &read), None);
        let mut bigger = read.clone();
        bigger.size += 1;
        assert_eq!(change_time_learned(&stored, &bigger), None);
        let mut other_path = read.clone();
        other_path.path = "other.gguf".into();
        assert_eq!(
            change_time_learned(&stored, &other_path),
            None,
            "another path is not this file"
        );
        let mut other_time = read.clone();
        other_time.modified = Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(10));
        assert_eq!(
            change_time_learned(&stored, &other_time),
            None,
            "another modified time is not this reading"
        );

        assert_eq!(stored.adopt_change_time(&read), cfg!(windows));
        if cfg!(windows) {
            assert!(stored.same_as(&read));
            assert_eq!(stored.node[3], 50);
            let rewritten = file([9, 1, 2, 60], true);
            assert!(!stored.same_as(&rewritten));
            assert!(!stored.adopt_change_time(&rewritten));
            assert_eq!(stored.node[3], 50);
        } else {
            // Zero nanoseconds is a real change time, not a missing reading.
            assert_eq!(stored.node[3], 0);
            assert!(!stored.same_as(&read));
        }
    }

    fn installed(features: &[Feature]) -> Vec<Feature> {
        features.to_vec()
    }

    fn choice_with(embed: &str, reader: &str) -> ModelChoice {
        use crate::search::models::builtin_models;
        ModelChoice {
            embed_model: embed.to_string(),
            question_reader: reader.to_string(),
            embed_entries: builtin_models()
                .into_iter()
                .map(|m| {
                    let feature = m.pinned_feature();
                    EmbedEntry {
                        id: m.id,
                        label: m.label,
                        feature,
                        own: false,
                    }
                })
                .collect(),
            ..ModelChoice::default()
        }
    }

    #[test]
    fn every_purpose_only_offers_models_of_a_kind_it_allows() {
        for role in Role::ALL {
            assert!(!role.allowed_kinds().is_empty(), "{role:?}");
            for feature in role.features() {
                assert!(
                    role.allowed_kinds().contains(&feature.kind()),
                    "{role:?} lists {} ({:?}) which it does not allow",
                    feature.id(),
                    feature.kind()
                );
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        for role in Role::ALL {
            for feature in role.features() {
                seen.insert(*feature);
            }
        }
        assert_eq!(seen.len(), Feature::ALL.len());
        for feature in Feature::ALL {
            assert!(seen.contains(&feature), "{}", feature.id());
        }
        assert_eq!(
            Feature::Classify.kind().endpoint(),
            super::super::manifest::Endpoint::SystemOne
        );
        assert_eq!(
            Feature::ClassifyImages.kind().endpoint(),
            super::super::manifest::Endpoint::SystemOne
        );
        assert_eq!(
            Feature::EmbedGemma2.kind().endpoint(),
            super::super::manifest::Endpoint::Embeddings
        );
        assert_eq!(
            Feature::Script.kind().endpoint(),
            super::super::manifest::Endpoint::ChatCompletions
        );
        assert_eq!(
            Feature::Vision.kind().endpoint(),
            super::super::manifest::Endpoint::ChatCompletions
        );
    }

    #[test]
    fn the_picker_lists_only_installed_models_of_the_right_kind() {
        let installed = installed(&[
            Feature::Classify,
            Feature::ClassifyImages,
            Feature::QueryQwen3,
            Feature::EmbedGemma2,
            Feature::Script,
        ]);
        assert_eq!(
            choices(Role::Classify, &installed),
            vec![Feature::Classify],
            "d1+images is not a second model"
        );
        assert_eq!(choices(Role::Vision, &installed), Vec::<Feature>::new());
        assert_eq!(choices(Role::Script, &installed), vec![Feature::Script]);
        assert_eq!(choices(Role::Embed, &installed), vec![Feature::EmbedGemma2]);
        assert_eq!(
            choices(Role::Extract, &installed),
            vec![Feature::QueryQwen3]
        );
        // Only the image bundle: d1 is still the one model, and it is installed.
        assert_eq!(
            choices(Role::Classify, &[Feature::ClassifyImages]),
            vec![Feature::Classify]
        );
        let own = vec!["my-embed".to_string()];
        let picks = picker_entries(Role::Embed, &installed, &own);
        assert!(picks.contains(&PickerEntry::Feature(Feature::EmbedGemma2)));
        assert!(picks.contains(&PickerEntry::Own("my-embed".into())));
        assert!(!picks.iter().any(|p| matches!(
            p,
            PickerEntry::Feature(Feature::QueryQwen3 | Feature::Script)
        )));
        assert!(picker_entries(Role::Classify, &installed, &own)
            .iter()
            .all(|p| matches!(p, PickerEntry::Feature(Feature::Classify))));
    }

    #[test]
    fn an_old_config_keeps_its_search_models_and_turns_images_on_for_d1() {
        let ai: crate::config::AiConfig =
            serde_json::from_str(r#"{"local_ai_enabled":true}"#).unwrap();
        assert!(ai.active_models.is_empty());
        assert_eq!(ai.classify_see_images, None);
        assert!(see_images(ai.classify_see_images, true));
        assert!(!see_images(None, false));
        assert!(!see_images(Some(false), true));
        assert!(see_images(Some(true), false));
        let app: crate::config::AppConfig = serde_json::from_str(
            r#"{"search":{"embed_model":"my-model","question_reader":"query-gemma4-e4b"}}"#,
        )
        .unwrap();
        assert_eq!(app.search.embed_model, "my-model");
        assert_eq!(app.search.question_reader, "query-gemma4-e4b");
        assert!(app.ai.active_models.is_empty());
        assert_eq!(app.ai.classify_see_images, None);
        assert_eq!(
            classify_files(None, &[Feature::ClassifyImages]),
            Some(ClassifyFiles::Images)
        );
    }

    #[test]
    fn deleting_the_active_model_clears_that_choice_and_does_not_restore_it() {
        use crate::search::models::{EGEMMA2_ID, QWEN3_ID};
        let mut saved = choice_with(QWEN3_ID, Feature::QueryGemma4.id());
        saved
            .active_models
            .insert(Role::Script.alias().into(), Feature::Script.id().into());
        let present = [
            Feature::EmbedGemma2,
            Feature::EmbedQwen3,
            Feature::QueryQwen3,
            Feature::QueryGemma4,
            Feature::Script,
        ];
        let notices = saved.forget_removed(Feature::EmbedQwen3, &present);
        assert_eq!(saved.embed_model, "");
        assert_eq!(
            saved.question_reader,
            Feature::QueryGemma4.id(),
            "another purpose keeps its model"
        );
        assert_eq!(
            saved
                .active_models
                .get(Role::Script.alias())
                .map(String::as_str),
            Some(Feature::Script.id())
        );
        assert_eq!(
            notices,
            vec![RemovalNotice {
                role: Role::Embed,
                next: Some(ActiveModel::Feature(Feature::EmbedGemma2)),
            }]
        );
        // Installing Qwen again does not make it the chosen model.
        assert_eq!(
            saved.resolve(Role::Embed, &present),
            Some(ActiveModel::Feature(Feature::EmbedGemma2))
        );
        // A saved id of the wrong kind is ignored.
        saved
            .active_models
            .insert(Role::Vision.alias().into(), Feature::QueryQwen3.id().into());
        assert_eq!(
            saved.resolve(Role::Vision, &[Feature::Vision, Feature::QueryQwen3]),
            Some(ActiveModel::Feature(Feature::Vision))
        );
        // Nothing left: the purpose has no model.
        let mut only = choice_with(EGEMMA2_ID, "");
        let gone = only.forget_removed(Feature::EmbedGemma2, &[Feature::EmbedGemma2]);
        assert_eq!(only.embed_model, "");
        assert_eq!(
            gone,
            vec![RemovalNotice {
                role: Role::Embed,
                next: None,
            }]
        );
        assert_eq!(only.resolve(Role::Embed, &[]), None);
        // Removing the image part leaves d1 when the text model is still installed,
        // and clears classification when that part was the only copy of d1.
        let mut images = ModelChoice::default();
        assert!(images
            .forget_removed(
                Feature::ClassifyImages,
                &[Feature::Classify, Feature::ClassifyImages]
            )
            .is_empty());
        let only_bundle =
            images.forget_removed(Feature::ClassifyImages, &[Feature::ClassifyImages]);
        assert_eq!(
            only_bundle,
            vec![RemovalNotice {
                role: Role::Classify,
                next: None,
            }]
        );
    }

    /// `features()` lists the text model first. The unset toggle does not: with
    /// both copies installed it still loads the projector. [`plan_launch`] has
    /// to follow the toggle. A walk of `features()` would not.
    #[test]
    fn classify_features_are_not_the_unset_toggle_order() {
        assert_eq!(
            Role::Classify.features().first().copied(),
            Some(Feature::Classify)
        );
        assert_eq!(
            classify_files(None, &[Feature::Classify, Feature::ClassifyImages]),
            Some(ClassifyFiles::Images)
        );
    }

    #[test]
    fn the_image_toggle_uses_the_projector_only_when_it_is_on_and_installed() {
        let both = [Feature::Classify, Feature::ClassifyImages];
        assert_eq!(
            classify_files(None, &both),
            Some(ClassifyFiles::Images),
            "an old install that has the image part keeps seeing images"
        );
        assert_eq!(
            classify_files(Some(true), &both),
            Some(ClassifyFiles::Images)
        );
        assert_eq!(
            classify_files(Some(false), &both),
            Some(ClassifyFiles::Text)
        );
        assert_eq!(
            classify_files(Some(true), &[Feature::Classify]),
            Some(ClassifyFiles::Text),
            "the toggle cannot see images until the part is installed"
        );
        assert_eq!(
            classify_files(Some(false), &[Feature::ClassifyImages]),
            Some(ClassifyFiles::TextFromBundle)
        );
        assert_eq!(
            classify_files(None, &[Feature::ClassifyImages]),
            Some(ClassifyFiles::Images)
        );
        assert_eq!(classify_files(Some(true), &[]), None);
    }

    #[test]
    fn a_group_starts_open_only_when_it_has_a_model() {
        assert!(!group_starts_open(0));
        assert!(group_starts_open(1));
        assert!(group_starts_open(2));
        assert_eq!(
            group_installed_count(Role::Classify, &[Feature::ClassifyImages], 0),
            1
        );
        assert_eq!(group_installed_count(Role::Vision, &[], 0), 0);
        assert_eq!(
            group_installed_count(Role::Embed, &[Feature::EmbedGemma2, Feature::EmbedQwen3], 1),
            3
        );
    }

    #[test]
    fn install_list_phrases_differ_in_every_language() {
        use crate::config::Language;
        use crate::i18n::I18n;
        let phrases: Vec<Vec<&str>> = Language::all()
            .iter()
            .map(|lang| I18n::new(*lang).install_group_phrases())
            .collect();
        let n = phrases[0].len();
        assert!(n > 10);
        let ko = I18n::new(crate::config::Language::Korean);
        let en = I18n::new(crate::config::Language::English);
        assert!(
            ko.see_images_toggle()
                .chars()
                .any(|c| ('가'..='힣').contains(&c)),
            "the Korean image toggle is {}",
            ko.see_images_toggle()
        );
        assert!(
            !en.see_images_toggle()
                .chars()
                .any(|c| ('가'..='힣').contains(&c)),
            "the English image toggle is {}",
            en.see_images_toggle()
        );
        for i in 0..n {
            for a in 0..phrases.len() {
                assert!(!phrases[a][i].trim().is_empty(), "phrase {i}");
                for b in (a + 1)..phrases.len() {
                    assert_ne!(
                        phrases[a][i], phrases[b][i],
                        "phrase {i} is the same in two languages: {}",
                        phrases[a][i]
                    );
                }
            }
        }
    }

    #[test]
    fn a_missing_saved_model_falls_back_and_a_bad_id_is_not_used() {
        let mut saved = choice_with("", Feature::QueryGemma4.id());
        let present = [Feature::QueryQwen3, Feature::EmbedLfm];
        assert_eq!(
            saved.resolve(Role::Embed, &present),
            Some(ActiveModel::Feature(Feature::EmbedLfm))
        );
        // Gemma is named but not installed, so the installed reader is used.
        assert_eq!(
            saved.resolve(Role::Extract, &present),
            Some(ActiveModel::Feature(Feature::QueryQwen3))
        );
        saved
            .active_models
            .insert(Role::Script.alias().into(), "not-a-model".into());
        assert_eq!(
            saved.resolve(Role::Script, &[Feature::Script]),
            Some(ActiveModel::Feature(Feature::Script))
        );
        let layout =
            super::super::store::Layout::new(std::env::temp_dir().join("aifm-purpose-none"));
        let state = super::super::store::InstalledState::default();
        assert!(matches!(
            plan_classify(&layout, &state, Some(true)),
            Err(NotReady::NotInstalled)
        ));
        assert!(matches!(
            plan_saved(&layout, &state, Role::Vision, Some(Feature::Script.id())),
            Err(NotReady::NotInstalled)
        ));
    }

    /// A file saved when classification was written into `active_models` still
    /// loads, and that id is not the model. d1 stays the one choice, including
    /// when the stored id is the image bundle.
    #[test]
    fn a_stored_classify_images_id_resolves_to_classify() {
        let ai: crate::config::AiConfig = serde_json::from_str(
            r#"{"active_models":{"classify":"classify-images","script":"script"}}"#,
        )
        .unwrap();
        assert_eq!(
            ai.active_models
                .get(Role::Classify.alias())
                .map(String::as_str),
            Some(Feature::ClassifyImages.id()),
            "loading does not migrate a leftover classify key"
        );
        assert_eq!(
            ai.active_models
                .get(Role::Script.alias())
                .map(String::as_str),
            Some(Feature::Script.id())
        );

        let mut saved = ModelChoice::default();
        saved.active_models.insert(
            Role::Classify.alias().into(),
            Feature::ClassifyImages.id().into(),
        );
        let both = [Feature::Classify, Feature::ClassifyImages];
        assert_eq!(
            saved.resolve(Role::Classify, &both),
            Some(ActiveModel::Feature(Feature::Classify))
        );
        assert_eq!(
            resolve_feature(Role::Classify, &both, Some(Feature::ClassifyImages.id())),
            Some(Feature::Classify),
            "the image bundle is not a saved model of its own"
        );
        saved
            .active_models
            .insert(Role::Classify.alias().into(), Feature::Classify.id().into());
        assert_eq!(
            saved.resolve(Role::Classify, &[Feature::ClassifyImages]),
            Some(ActiveModel::Feature(Feature::Classify)),
            "the bundle alone is still d1"
        );
        saved
            .active_models
            .insert(Role::Vision.alias().into(), Feature::Vision.id().into());
        assert_eq!(
            saved.resolve(Role::Vision, &[Feature::Vision]),
            Some(ActiveModel::Feature(Feature::Vision)),
            "another purpose still uses its saved id"
        );
    }

    /// Removing the model a purpose is using says which purpose, and what it
    /// uses next. An empty list would hide that.
    #[test]
    fn removal_notices_name_the_model_the_purpose_uses_next() {
        let mut saved = choice_with("", "");
        saved
            .active_models
            .insert(Role::Script.alias().into(), Feature::Script.id().into());
        saved
            .active_models
            .insert(Role::Vision.alias().into(), Feature::Vision.id().into());
        let present = [Feature::Script, Feature::Vision];
        assert_eq!(
            removal_notices(Feature::Script, &present, &saved.view()),
            vec![RemovalNotice {
                role: Role::Script,
                next: None,
            }]
        );
        assert_eq!(
            removal_notices(Feature::Vision, &present, &saved.view()),
            vec![RemovalNotice {
                role: Role::Vision,
                next: None,
            }]
        );
        assert!(
            removal_notices(Feature::EmbedGemma2, &present, &saved.view()).is_empty(),
            "a model no purpose is using has nothing to say"
        );
    }
}
