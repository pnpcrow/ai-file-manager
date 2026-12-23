//! Installing and removing features: consent figures, the download job, reference
//! counted deletion, updates and roll back. No server is started here.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc};

use super::disk;
use super::fetch::{self, Control, FetchError, Fetcher};
use super::lock::{self, InstallLock};
use super::manifest::{Artifact, Feature, Manifest};
use super::store::{is_runtime_dir_name, is_sha256_hex, InstalledState, Layout, RuntimeRecord};
use super::unpack::{self, VersionCheck};

/// Free space that must remain after an install.
pub const FREE_SPACE_MARGIN: u64 = 1024 * 1024 * 1024;

/// One file on the consent screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanFile {
    pub artifact: Artifact,
    /// Already verified in `blobs/` (or, for the runtime archive, already unpacked).
    pub present: bool,
    /// Bytes of an unfinished download already on disk.
    pub partial: u64,
}

impl PlanFile {
    pub fn to_download(&self) -> u64 {
        if self.present {
            0
        } else {
            self.artifact.size.saturating_sub(self.partial)
        }
    }
}

/// Everything the consent screen shows, computed before a byte is downloaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallPlan {
    pub feature: Feature,
    pub files: Vec<PlanFile>,
    /// The runtime archive, when the runtime is not unpacked yet.
    pub runtime: Option<PlanFile>,
    pub runtime_unpacked: u64,
    /// Bytes still to download (files already there and partial bytes left out).
    pub download_bytes: u64,
    /// Bytes the install adds on disk at its peak (archive and unpacked runtime both).
    pub disk_bytes: u64,
    /// `None` when the free space could not be read.
    pub free_bytes: Option<u64>,
    /// Why the install button is off, if it is.
    pub blocked: Option<Blocked>,
    /// The feature is installed in another version: this is an update.
    pub is_update: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocked {
    /// No pinned runtime for this platform.
    UnsupportedPlatform,
    /// Free space is below `disk_bytes` + [`FREE_SPACE_MARGIN`].
    NotEnoughSpace { needed: u64, free: u64 },
    /// `installed.json` cannot be read, so nothing is changed.
    StateUnreadable,
}

impl Blocked {
    pub fn message(self, lang: crate::config::Language) -> String {
        match self {
            Blocked::UnsupportedPlatform => lang
                .pick([
                    "이 운영체제에는 고정된 llama.cpp 빌드가 없어 설치할 수 없습니다.",
                    "There is no pinned llama.cpp build for this system, so it cannot be installed.",
                    "この OS には固定の llama.cpp ビルドがないため、インストールできません。",
                    "此操作系统没有固定的 llama.cpp 构建，无法安装。",
                    "No hay una compilación fija de llama.cpp para este sistema, así que no se puede instalar.",
                    "Für dieses System gibt es keinen festen llama.cpp-Build, daher ist keine Installation möglich.",
                ])
                .to_string(),
            Blocked::NotEnoughSpace { needed, free } => crate::config::fill(lang, [
                    "남은 공간이 부족합니다: {} 필요(여유 1GB 포함), {} 남음.",
                    "Not enough free space: {} needed (including 1 GB to spare), {} free.",
                    "空き容量が足りません: {} 必要（予備 1GB を含む）、残り {}。",
                    "剩余空间不足：需要 {}（含 1GB 余量），剩余 {}。",
                    "No hay espacio libre suficiente: se necesitan {} (con 1 GB de margen), quedan {}.",
                    "Nicht genug freier Speicher: {} nötig (einschließlich 1 GB Reserve), {} frei.",
                ], &[&gb(needed), &gb(free)]),
            Blocked::StateUnreadable => lang
                .pick([
                    "설치 기록(installed.json)을 읽을 수 없어 아무것도 바꾸지 않습니다.",
                    "The install record (installed.json) cannot be read, so nothing is changed.",
                    "インストール記録 (installed.json) を読めないため、何も変更しません。",
                    "无法读取安装记录 (installed.json)，因此不做任何更改。",
                    "No se puede leer el registro de instalación (installed.json), así que no se cambia nada.",
                    "Der Installationsstand (installed.json) kann nicht gelesen werden, daher wird nichts geändert.",
                ])
                .to_string(),
        }
    }
}

/// `1.23 GB` (decimal gigabytes, like the download sizes in the plan).
pub fn gb(bytes: u64) -> String {
    format!("{:.2} GB", bytes as f64 / 1e9)
}

fn plan_file(layout: &Layout, art: &Artifact) -> PlanFile {
    let present = fs::symlink_metadata(layout.blob(&art.sha256))
        .is_ok_and(|m| m.is_file() && m.len() == art.size);
    let partial = if present {
        0
    } else {
        fetch::read_meta(&layout.part_meta(&art.sha256))
            .filter(|m| m.size == art.size && m.sha256 == art.sha256)
            .and_then(|_| fs::metadata(layout.part(&art.sha256)).ok())
            .map(|m| m.len().min(art.size))
            .unwrap_or(0)
    };
    PlanFile {
        artifact: art.clone(),
        present,
        partial,
    }
}

/// Whether the runtime folder exists with its `llama-server`.
pub fn runtime_present(layout: &Layout, state: &InstalledState, name: &str) -> bool {
    let Some(rec) = state.runtimes.get(name) else {
        return false;
    };
    let exe = layout.runtime_root().join(name).join(&rec.exe_rel_path);
    fs::symlink_metadata(exe).is_ok_and(|m| m.is_file())
}

/// Figures for the consent screen. Reads the disk (sizes, free space); writes nothing.
pub fn plan_install(
    layout: &Layout,
    manifest: &Manifest,
    state: Result<&InstalledState, &str>,
    feature: Feature,
) -> InstallPlan {
    let mut plan = InstallPlan {
        feature,
        files: Vec::new(),
        runtime: None,
        runtime_unpacked: 0,
        download_bytes: 0,
        disk_bytes: 0,
        free_bytes: None,
        blocked: None,
        is_update: false,
    };
    let (Some(rt), Some(spec)) = (manifest.runtime.as_ref(), manifest.feature(feature)) else {
        plan.blocked = Some(Blocked::UnsupportedPlatform);
        return plan;
    };
    let mut seen = BTreeSet::new();
    for art in &spec.files {
        if seen.insert(art.sha256.clone()) {
            plan.files.push(plan_file(layout, art));
        }
    }
    let empty = InstalledState::default();
    let st = state.unwrap_or(&empty);
    if !runtime_present(layout, st, &rt.dir_name()) {
        plan.runtime = Some(plan_file(layout, &rt.archive));
        plan.runtime_unpacked = rt.unpacked_size;
    }
    plan.is_update = match (
        st.record(feature),
        InstalledState::wanted(manifest, feature),
    ) {
        (Some(rec), Some(want)) => rec.current != want,
        _ => false,
    };
    plan.download_bytes = plan
        .files
        .iter()
        .chain(plan.runtime.as_ref())
        .map(PlanFile::to_download)
        .sum();
    plan.disk_bytes = plan.download_bytes + plan.runtime_unpacked;
    plan.free_bytes = disk::available_space(&layout.root).ok();
    if state.is_err() {
        plan.blocked = Some(Blocked::StateUnreadable);
    } else if let Some(free) = plan.free_bytes {
        let needed = plan.disk_bytes + FREE_SPACE_MARGIN;
        if free < needed {
            plan.blocked = Some(Blocked::NotEnoughSpace { needed, free });
        }
    }
    plan
}

/// How an install ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallOutcome {
    Installed,
    /// Paused (by the user or after errors); unfinished files are kept.
    Paused(String),
    /// Cancelled by the user; unfinished files of this install were deleted.
    Cancelled,
    Failed(String),
}

/// Downloads, verifies and records `feature`. The feature is written to
/// `installed.json` only after every file is verified and the runtime is unpacked and
/// answered `--version`; until then it is not installed. Runs on a worker thread.
///
/// Holds the [`InstallLock`] throughout; when another window holds it, nothing is
/// touched and the outcome is `Paused(lock::BUSY)`.
pub fn run_install(
    layout: &Layout,
    manifest: &Manifest,
    feature: Feature,
    fetcher: &Fetcher,
    check: VersionCheck<'_>,
    ctl: &Control,
) -> InstallOutcome {
    let (Some(rt), Some(spec)) = (manifest.runtime.as_ref(), manifest.feature(feature)) else {
        return InstallOutcome::Failed("No pinned runtime for this system".to_string());
    };
    let Some(want) = InstalledState::wanted(manifest, feature) else {
        return InstallOutcome::Failed("No pinned runtime for this system".to_string());
    };
    let _lock = match InstallLock::try_acquire(layout) {
        Ok(l) => l,
        Err(e) => return InstallOutcome::Paused(e),
    };
    // On cancel, unfinished files this install started are deleted; one another
    // feature's paused install started is kept.
    let stopped = |ctl: &Control, layout: &Layout, arts: &[&Artifact]| {
        if ctl.stop.load(Ordering::Relaxed) == fetch::CANCEL {
            for a in arts {
                let mine = fetch::read_meta(&layout.part_meta(&a.sha256))
                    .is_none_or(|m| m.feature == feature.id());
                if mine {
                    fetch::remove_part(layout, &a.sha256);
                }
            }
            InstallOutcome::Cancelled
        } else {
            InstallOutcome::Paused(lock::PAUSED.to_string())
        }
    };
    let mut all: Vec<&Artifact> = spec.files.iter().collect();
    all.push(&rt.archive);

    for art in &spec.files {
        match fetcher.fetch(layout, art, feature.id(), ctl) {
            Ok(_) => {}
            Err(FetchError::Stopped) => return stopped(ctl, layout, &all),
            Err(FetchError::Paused(m)) => return InstallOutcome::Paused(m),
            Err(FetchError::Failed(m)) => return InstallOutcome::Failed(m),
        }
    }

    let rt_name = rt.dir_name();
    let state = match InstalledState::load(layout) {
        Ok(s) => s,
        Err(e) => return InstallOutcome::Failed(e),
    };
    if !runtime_present(layout, &state, &rt_name) {
        let archive = match fetcher.fetch(layout, &rt.archive, feature.id(), ctl) {
            Ok(p) => p,
            Err(FetchError::Stopped) => return stopped(ctl, layout, &all),
            Err(FetchError::Paused(m)) => return InstallOutcome::Paused(m),
            Err(FetchError::Failed(m)) => return InstallOutcome::Failed(m),
        };
        if let Err(e) = unpack::install_runtime(&archive, rt, &layout.runtime_root(), check) {
            return InstallOutcome::Failed(e);
        }
        // The archive is not needed once unpacked and checked.
        let _ = fs::remove_file(&archive);
    }

    // Re-read right before writing, so the record is not built on a stale copy.
    let mut state = match InstalledState::load(layout) {
        Ok(s) => s,
        Err(e) => return InstallOutcome::Failed(e),
    };
    let rt_name_check = rt_name.clone();
    state.runtimes.insert(
        rt_name,
        RuntimeRecord {
            tag: rt.tag.clone(),
            platform: rt.platform.clone(),
            archive_sha256: rt.archive.sha256.clone(),
            exe_rel_path: rt.exe_rel_path.clone(),
        },
    );
    // Last check before recording: every file must still be there.
    for b in &want.blobs {
        let ok = fs::symlink_metadata(layout.blob(&b.sha256))
            .is_ok_and(|m| m.is_file() && m.len() == b.size);
        if !ok {
            return InstallOutcome::Failed(format!(
                "{} disappeared before the install was recorded",
                b.name
            ));
        }
    }
    if !runtime_present(layout, &state, &rt_name_check) {
        return InstallOutcome::Failed(format!(
            "{rt_name_check} disappeared before the install was recorded"
        ));
    }
    state.set_current(feature, want);
    match state.save(layout) {
        Ok(()) => InstallOutcome::Installed,
        Err(e) => InstallOutcome::Failed(e),
    }
}

/// Status of one feature on disk, from a cheap check (existence and sizes only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FeatureStatus {
    NotInstalled,
    Installed,
    /// Installed, but this app version pins other files.
    UpdateAvailable,
    /// A recorded file is missing or has the wrong size.
    Damaged(String),
}

pub fn feature_status(
    layout: &Layout,
    manifest: &Manifest,
    state: &InstalledState,
    feature: Feature,
) -> FeatureStatus {
    let Some(rec) = state.record(feature) else {
        return FeatureStatus::NotInstalled;
    };
    for b in &rec.current.blobs {
        let ok = fs::symlink_metadata(layout.blob(&b.sha256))
            .is_ok_and(|m| m.is_file() && m.len() == b.size);
        if !ok {
            return FeatureStatus::Damaged(b.name.clone());
        }
    }
    if let Some(rt) = &rec.current.runtime {
        if !runtime_present(layout, state, rt) {
            return FeatureStatus::Damaged(rt.clone());
        }
    }
    match InstalledState::wanted(manifest, feature) {
        Some(want) if want != rec.current => FeatureStatus::UpdateAvailable,
        _ => FeatureStatus::Installed,
    }
}

/// Hashes every file of `feature` in full. A file whose hash is wrong is deleted, so
/// installing again downloads it. Returns the names of the bad files.
pub fn reverify(
    layout: &Layout,
    state: &InstalledState,
    feature: Feature,
) -> Result<Vec<String>, String> {
    let _lock = InstallLock::try_acquire(layout)?;
    let mut bad = Vec::new();
    let Some(rec) = state.record(feature) else {
        return Ok(bad);
    };
    for b in &rec.current.blobs {
        let path = layout.blob(&b.sha256);
        let ok = fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.len() == b.size)
            && crate::model_download::sha256_file(&path).is_ok_and(|d| d == b.sha256);
        if !ok {
            let _ = fs::remove_file(&path);
            bad.push(b.name.clone());
        }
    }
    Ok(bad)
}

/// Bytes that removing `feature` (and deleting its files) would free: files no other
/// feature version uses, plus the runtime folder when no other feature uses it.
pub fn bytes_freed_by_removing(
    layout: &Layout,
    manifest: &Manifest,
    state: &InstalledState,
    feature: Feature,
) -> u64 {
    let mut after = state.clone();
    after.features.remove(feature.id());
    let keep = after.referenced_blobs();
    let keep_rt = after.referenced_runtimes();
    let mut freed = 0;
    for sha in state.referenced_blobs().difference(&keep) {
        if let Ok(m) = fs::metadata(layout.blob(sha)) {
            freed += m.len();
        }
    }
    for name in state.referenced_runtimes().difference(&keep_rt) {
        if runtime_present(layout, state, name) {
            freed += manifest
                .runtime
                .as_ref()
                .filter(|r| r.dir_name() == *name)
                .map(|r| r.unpacked_size)
                .unwrap_or(0);
        }
    }
    freed
}

/// Turns `feature` off. With `delete_files`, files nothing else uses are deleted too.
pub fn remove_feature(
    layout: &Layout,
    feature: Feature,
    delete_files: bool,
) -> Result<u64, String> {
    let lock = InstallLock::try_acquire(layout)?;
    let mut state = InstalledState::load(layout)?;
    if state.features.remove(feature.id()).is_some() {
        state.save(layout)?;
    }
    if delete_files {
        collect_garbage(layout, &lock, &state, &BTreeSet::new())
    } else {
        Ok(0)
    }
}

/// Goes back to the previous version of `feature`; the files of the version rolled
/// back from are deleted if nothing else uses them.
pub fn roll_back(layout: &Layout, feature: Feature) -> Result<bool, String> {
    let lock = InstallLock::try_acquire(layout)?;
    let mut state = InstalledState::load(layout)?;
    if !state.roll_back(feature) {
        return Ok(false);
    }
    state.save(layout)?;
    collect_garbage(layout, &lock, &state, &BTreeSet::new())?;
    Ok(true)
}

/// Deletes verified files and runtime folders that no feature version in `state`
/// uses, except the hashes in `keep` (files of an install in progress). Only names this
/// installer creates are touched: 64-hex blobs, `llama-*` runtime folders and leftover
/// `.staging-*` / `.old-*` folders. Returns the bytes freed.
///
/// `state` must have been loaded successfully: with an unreadable record every file
/// would look unused. Taking the [`InstallLock`] proves no other window is in the
/// middle of an install whose files are verified but not recorded yet.
pub fn collect_garbage(
    layout: &Layout,
    lock: &InstallLock,
    state: &InstalledState,
    keep: &BTreeSet<String>,
) -> Result<u64, String> {
    if !lock.guards(layout) {
        return Err(format!(
            "The lock held is for {}, not {}",
            lock.root().display(),
            layout.root.display()
        ));
    }
    let used = state.referenced_blobs();
    let used_rt = state.referenced_runtimes();
    let mut freed = 0;
    if let Ok(entries) = fs::read_dir(layout.blobs_dir()) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !is_sha256_hex(&name) || used.contains(&name) || keep.contains(&name) {
                continue;
            }
            let Ok(meta) = fs::symlink_metadata(e.path()) else {
                continue;
            };
            if meta.is_file() && fs::remove_file(e.path()).is_ok() {
                freed += meta.len();
            }
        }
    }
    if let Ok(entries) = fs::read_dir(layout.runtime_root()) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let leftover = name.starts_with(".staging-") || name.starts_with(".old-");
            let unused = is_runtime_dir_name(&name) && !used_rt.contains(&name);
            if !(leftover || unused) {
                continue;
            }
            if fs::symlink_metadata(e.path()).is_ok_and(|m| m.is_dir()) {
                freed += dir_size(&e.path());
                fs::remove_dir_all(e.path())
                    .map_err(|err| format!("Cannot delete {}: {}", e.path().display(), err))?;
            }
        }
    }
    Ok(freed)
}

fn dir_size(dir: &Path) -> u64 {
    walkdir::WalkDir::new(dir)
        .follow_links(false)
        .into_iter()
        .flatten()
        .filter(|e| e.file_type().is_file())
        .filter_map(|e| e.metadata().ok())
        .map(|m| m.len())
        .sum()
}

/// Unfinished downloads in `downloads/`: `(file name, bytes so far, feature id)`.
pub fn partial_downloads(layout: &Layout) -> Vec<(String, u64, String)> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(layout.downloads_dir()) else {
        return out;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(sha) = name.strip_suffix(".part") else {
            continue;
        };
        if !is_sha256_hex(sha) {
            continue;
        }
        let len = e.metadata().map(|m| m.len()).unwrap_or(0);
        let (shown, feature) = match fetch::read_meta(&layout.part_meta(sha)) {
            Some(m) => (m.name, m.feature),
            None => (name.clone(), String::new()),
        };
        out.push((shown, len, feature));
    }
    out.sort();
    out
}

/// Feature ids that still have an unfinished download on disk.
pub fn partial_features(layout: &Layout) -> BTreeSet<String> {
    partial_downloads(layout)
        .into_iter()
        .map(|(_, _, feature)| feature)
        .filter(|feature| !feature.is_empty())
        .collect()
}

/// Deletes every unfinished download. Refused with `lock::BUSY` while an install
/// runs in any window.
pub fn clear_partial_downloads(layout: &Layout) -> Result<u64, String> {
    let mut freed = 0;
    if !layout.downloads_dir().exists() {
        return Ok(0);
    }
    let _lock = InstallLock::try_acquire(layout)?;
    let Ok(entries) = fs::read_dir(layout.downloads_dir()) else {
        return Ok(0);
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let ours = name
            .strip_suffix(".part")
            .or_else(|| name.strip_suffix(".part.json"))
            .is_some_and(is_sha256_hex)
            || crate::model_download::is_temp_file_name(&name);
        if !ours {
            continue;
        }
        if let Ok(m) = fs::symlink_metadata(e.path()) {
            if m.is_file() && fs::remove_file(e.path()).is_ok() {
                freed += m.len();
            }
        }
    }
    Ok(freed)
}

/// Called once per app start: counts the launch and drops retired features and
/// previous versions kept long enough (their files are deleted if nothing uses them). Creates nothing when
/// nothing is installed. When another window holds the [`InstallLock`] this returns
/// `Err(lock::BUSY)` without counting, and the caller tries again later, so every
/// launch is counted once.
pub fn on_app_start(layout: &Layout) -> Result<(), String> {
    if !layout.state_file().exists() {
        return Ok(());
    }
    let lock = InstallLock::try_acquire(layout)?;
    let mut state = InstalledState::load(layout)?;
    let had_previous = state
        .features
        .values()
        .filter(|r| r.previous.is_some())
        .count();
    let had = state.features.len();
    state.start_launch();
    state.save(layout)?;
    let has_previous = state
        .features
        .values()
        .filter(|r| r.previous.is_some())
        .count();
    if has_previous < had_previous || state.features.len() < had {
        collect_garbage(layout, &lock, &state, &BTreeSet::new())?;
    }
    Ok(())
}

/// A running install, owned by the UI.
pub struct InstallJob {
    pub feature: Feature,
    pub control: Arc<Control>,
    pub done: mpsc::Receiver<InstallOutcome>,
}

/// Starts [`run_install`] on a thread. `repaint` is called when it ends.
pub fn spawn_install(
    layout: Layout,
    manifest: Manifest,
    feature: Feature,
    fetcher: Fetcher,
    repaint: Box<dyn Fn() + Send>,
) -> InstallJob {
    let control = Arc::new(Control::default());
    let ctl = Arc::clone(&control);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run_install(
                &layout,
                &manifest,
                feature,
                &fetcher,
                &unpack::run_version_check,
                &ctl,
            )
        }))
        .unwrap_or_else(|_| InstallOutcome::Failed("The install thread crashed".to_string()));
        let _ = tx.send(outcome);
        repaint();
    });
    InstallJob {
        feature,
        control,
        done: rx,
    }
}

/// Where the installer keeps its files, if a per-user folder is known and the local AI
/// is not off for this run (see [`turn_off_local_ai`]).
pub fn default_layout() -> Option<Layout> {
    if local_ai_off().is_some() {
        return None;
    }
    super::store::default_root().map(Layout::new)
}

static LOCAL_AI_OFF: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Emergency mode: this process could not take the instance lock, so it must not run
/// the local AI or install anything (another copy of the app may). The app still opens.
/// Lasts for the rest of the process; the first reason is kept.
pub fn turn_off_local_ai(reason: String) {
    let _ = LOCAL_AI_OFF.set(reason);
}

/// Why the local AI is off for this run, if it is.
pub fn local_ai_off() -> Option<&'static str> {
    LOCAL_AI_OFF.get().map(String::as_str)
}
