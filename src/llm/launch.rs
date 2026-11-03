//! What to run for each role: the `llama-server` command line built from the installed
//! files (plan, section 3.3). Reads the disk only to check that the files are there.

use std::fs;
use std::path::PathBuf;

use super::manifest::Feature;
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

    pub fn label(self, is_ko: bool) -> &'static str {
        match (self, is_ko) {
            (Role::Classify, true) => "분류",
            (Role::Classify, false) => "classification",
            (Role::Vision, true) => "이미지 이해",
            (Role::Vision, false) => "image understanding",
            (Role::Script, true) => "스크립트 생성",
            (Role::Script, false) => "script generation",
            (Role::Embed, true) => "의미 검색",
            (Role::Embed, false) => "meaning search",
            (Role::Extract, true) => "검색 질문 이해",
            (Role::Extract, false) => "search question reading",
        }
    }

    /// The installed features that can serve this role, best first. Classification
    /// with images also covers plain classification.
    pub fn features(self) -> &'static [Feature] {
        match self {
            Role::Classify => &[Feature::ClassifyImages, Feature::Classify],
            Role::Vision => &[Feature::Vision],
            Role::Script => &[Feature::Script],
            Role::Embed => &[Feature::EmbedGemma2, Feature::EmbedQwen3, Feature::EmbedLfm],
            Role::Extract => &[Feature::QueryQwen3, Feature::QueryGemma4],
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
pub fn plan_launch(
    layout: &Layout,
    state: &InstalledState,
    role: Role,
) -> Result<ServerLaunch, NotReady> {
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
    /// False when the id could not be read. That is not a different file: a failed
    /// open must not on its own restart the server.
    pub node_known: bool,
}

impl ModelFile {
    /// `path` as it is now; `None` when it cannot be read.
    #[cfg(windows)]
    pub fn of(path: &std::path::Path) -> Option<ModelFile> {
        of_windows(path)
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
        })
    }

    /// Whether this is the same file `other` was taken from. An unknown id (the
    /// file could not be opened) is not treated as a different file. A change
    /// time that was read is still compared, so a rewrite on a volume that has
    /// no file id (FAT, some SMB) is not missed.
    pub fn same_as(&self, other: &ModelFile) -> bool {
        self.path == other.path
            && self.size == other.size
            && self.modified == other.modified
            && self.same_node(other)
    }

    fn same_node(&self, other: &ModelFile) -> bool {
        if self.node_known && other.node_known {
            return known_nodes_match(self.node, other.node);
        }
        // Zero is "not read", not a real change time (year 1601).
        change_time_same(self.node[3], other.node[3])
    }

    /// On Windows, copies `now`'s change time when this stamp's id is known,
    /// its change time was not read, and `now` is the same path, size, modified
    /// time and id with a real change time. A missing change time matches every
    /// later one ([`known_nodes_match`]), so without this a rewrite that keeps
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

/// Both ids were read. On Windows a change time of zero means `FileBasicInfo`
/// failed, so it is not a difference: the next successful read would otherwise
/// restart the server once. The caller stores that change time
/// ([`ModelFile::adopt_change_time`]) so a later rewrite is a difference.
/// On Unix `node[3]` is the change time's nanoseconds, and zero is a real value.
fn known_nodes_match(a: [i64; 4], b: [i64; 4]) -> bool {
    #[cfg(windows)]
    {
        a[..3] == b[..3] && change_time_same(a[3], b[3])
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

/// The change time to store when `stored` has a known id but no change time
/// and `now` is that same file with one. See [`ModelFile::adopt_change_time`].
fn change_time_learned(stored: &ModelFile, now: &ModelFile) -> Option<i64> {
    (stored.node_known
        && now.node_known
        && stored.node[3] == 0
        && now.node[3] != 0
        && stored.path == now.path
        && stored.size == now.size
        && stored.modified == now.modified
        && stored.node[..3] == now.node[..3])
        .then_some(now.node[3])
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
/// A failed open is an unknown id and no change time — not a zero id, which
/// would look like a different file the next time it opens.
#[cfg(windows)]
fn of_windows(path: &std::path::Path) -> Option<ModelFile> {
    if let Ok(file) = open_for_attributes(path) {
        // The handle is open. Its own metadata can still fail; the path's
        // metadata is the same fallback a failed open uses, and the id and
        // change time already read from the handle are kept.
        if let Ok(m) = file.metadata().or_else(|_| fs::metadata(path)) {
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
            return Some(ModelFile {
                path: path.to_path_buf(),
                size: m.len(),
                modified: m.modified().ok(),
                node,
                node_known: id.is_some(),
            });
        }
    }
    // Open failed (sharing, a scan). Size and time if they can be seen; the id
    // is unknown, so this alone does not restart the server.
    let m = fs::metadata(path).ok()?;
    Some(ModelFile {
        path: path.to_path_buf(),
        size: m.len(),
        modified: m.modified().ok(),
        node: [0; 4],
        node_known: false,
    })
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
        }
    }

    /// An unknown id is not another file, but a change time that was read still
    /// tells a rewrite apart when the volume has no file id (히나타, PR #36).
    #[test]
    fn a_change_time_counts_when_the_file_id_does_not() {
        let known = file([9, 1, 2, 100], true);
        let mut unknown = known.clone();
        unknown.node = [0; 4];
        unknown.node_known = false;
        assert!(known.same_as(&unknown));

        let with_time = file([0, 0, 0, 100], false);
        let other_time = file([0, 0, 0, 200], false);
        assert!(!with_time.same_as(&other_time));
        assert!(with_time.same_as(&file([7, 8, 9, 100], true)));
        assert!(!with_time.same_as(&file([7, 8, 9, 101], true)));
        // Both ids known: the whole node, including a changed id.
        assert!(!known.same_as(&file([9, 1, 3, 100], true)));
        assert!(known.same_as(&file([9, 1, 2, 100], true)));
        // Zero was not read. A later real change time is not a different file
        // when the id is unknown, and on Windows not when the id is known either.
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
}
