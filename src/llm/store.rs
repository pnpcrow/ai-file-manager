//! Where installed files live and the record of what is installed.
//!
//! Layout under the per-user data folder (`%LOCALAPPDATA%\ai-file-manager` on Windows):
//! - `blobs/sha256/<hash>`: verified files, named by their SHA-256, so a file two
//!   features share is kept once.
//! - `runtime/llama-<tag>-<platform>/`: the unpacked `llama-server`.
//! - `downloads/<hash>.part` and `<hash>.part.json`: unfinished downloads.
//! - `state/installed.json`: which features are installed and the files each uses.
//!
//! Reference counts are never stored: the files in use are computed from
//! `installed.json` every time, so they cannot drift.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::manifest::{Feature, Manifest};

/// Paths of the installer's folders. Creating a `Layout` touches no disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub root: PathBuf,
}

/// `<local data dir>/ai-file-manager`, or `<home>/.ai-file-manager`. Never a path
/// relative to the working directory: `None` when neither folder is known.
///
/// On Windows the documented folder is `%LOCALAPPDATA%\ai-file-manager`.
/// Production follows the shell known folder from `dirs`. Tests that must not
/// touch that folder set [`set_default_root_for_test`].
pub fn default_root() -> Option<PathBuf> {
    #[cfg(any(test, feature = "test-support"))]
    if let Some(root) = TEST_DEFAULT_ROOT.with(|slot| slot.borrow().clone()) {
        return Some(root);
    }
    if let Some(dir) = dirs::data_local_dir() {
        return Some(dir.join("ai-file-manager"));
    }
    dirs::home_dir().map(|h| h.join(".ai-file-manager"))
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static TEST_DEFAULT_ROOT: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// Point [`default_root`] at `root` on this thread. `None` restores production.
#[cfg(any(test, feature = "test-support"))]
pub fn set_default_root_for_test(root: Option<PathBuf>) {
    TEST_DEFAULT_ROOT.with(|slot| *slot.borrow_mut() = root);
}

impl Layout {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn blobs_dir(&self) -> PathBuf {
        self.root.join("blobs").join("sha256")
    }

    /// Path of a verified file. `sha256` must already be checked with [`is_sha256_hex`].
    pub fn blob(&self, sha256: &str) -> PathBuf {
        self.blobs_dir().join(sha256)
    }

    pub fn runtime_root(&self) -> PathBuf {
        self.root.join("runtime")
    }

    pub fn downloads_dir(&self) -> PathBuf {
        self.root.join("downloads")
    }

    pub fn part(&self, sha256: &str) -> PathBuf {
        self.downloads_dir().join(format!("{sha256}.part"))
    }

    pub fn part_meta(&self, sha256: &str) -> PathBuf {
        self.downloads_dir().join(format!("{sha256}.part.json"))
    }

    pub fn state_file(&self) -> PathBuf {
        self.root.join("state").join("installed.json")
    }

    /// See [`super::lock::InstallLock`].
    pub fn lock_file(&self) -> PathBuf {
        self.root.join("state").join("install.lock")
    }

    /// See [`super::lock::RuntimeLock`].
    pub fn runtime_lock_file(&self) -> PathBuf {
        self.root.join("state").join("runtime.lock")
    }

    /// Who holds the runtime lock (see [`super::lock::RuntimeOwner`]). A separate file,
    /// because on Windows the locked byte of `runtime.lock` cannot be read.
    pub fn runtime_owner_file(&self) -> PathBuf {
        self.root.join("state").join("runtime.owner")
    }

    /// The servers the holder of the runtime lock started (see [`super::child`]).
    pub fn runtime_pids_file(&self) -> PathBuf {
        self.root.join("state").join("runtime.pids")
    }

    /// Which installed versions passed their check after an update (see
    /// [`super::supervisor`]).
    pub fn update_checks_file(&self) -> PathBuf {
        self.root.join("state").join("update_checks.json")
    }

    /// Held for its whole life by the app's main process (see [`crate::instance`]).
    pub fn instance_lock_file(&self) -> PathBuf {
        self.root.join("state").join("instance.lock")
    }

    /// How a second launch reaches the main process (see [`crate::instance`]).
    pub fn instance_info_file(&self) -> PathBuf {
        self.root.join("state").join("instance.json")
    }

    /// `llama-server` output.
    pub fn runtime_log(&self) -> PathBuf {
        self.root.join("logs").join("runtime.log")
    }
}

/// 64 lower-case hex digits.
pub fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// One verified file a feature uses.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct BlobRef {
    pub sha256: String,
    pub size: u64,
    /// The file name it was downloaded as, for display and for the server arguments.
    pub name: String,
}

/// The files of one installed version of a feature.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct FileSet {
    pub blobs: Vec<BlobRef>,
    /// Folder name under `runtime/`.
    pub runtime: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeatureRecord {
    pub current: FileSet,
    /// The version before the last update, kept for "roll back" until it expires.
    #[serde(default)]
    pub previous: Option<FileSet>,
    /// The launch number (see [`InstalledState::launches`]) when `previous` was set.
    #[serde(default)]
    pub previous_since_launch: u64,
}

/// An unpacked runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeRecord {
    pub tag: String,
    pub platform: String,
    pub archive_sha256: String,
    pub exe_rel_path: String,
}

pub const STATE_VERSION: u32 = 1;

/// Ids of features the app no longer has, dropped at start so their files are
/// deleted: `query-extract` was LFM2-350M-Extract, replaced by Qwen3 and Gemma 4
/// question readers (PR #33).
pub const RETIRED_FEATURES: &[&str] = &["query-extract"];

/// Contents of `state/installed.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledState {
    pub version: u32,
    /// Counts app launches, so an old version can be kept "until the app starts again".
    #[serde(default)]
    pub launches: u64,
    /// Keyed by [`Feature::id`].
    #[serde(default)]
    pub features: BTreeMap<String, FeatureRecord>,
    /// Keyed by runtime folder name.
    #[serde(default)]
    pub runtimes: BTreeMap<String, RuntimeRecord>,
}

impl Default for InstalledState {
    fn default() -> Self {
        Self {
            version: STATE_VERSION,
            launches: 0,
            features: BTreeMap::new(),
            runtimes: BTreeMap::new(),
        }
    }
}

impl InstalledState {
    /// Reads `installed.json`. A missing file is an empty state. A file that cannot be
    /// read or parsed is an error: callers must then not delete anything, since every
    /// file would look unused.
    pub fn load(layout: &Layout) -> Result<InstalledState, String> {
        let path = layout.state_file();
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(InstalledState::default()),
            Err(e) => return Err(format!("Cannot read {}: {}", path.display(), e)),
        };
        let state: InstalledState = serde_json::from_str(&text)
            .map_err(|e| format!("Cannot parse {}: {}", path.display(), e))?;
        if state.version > STATE_VERSION {
            return Err(format!(
                "{} was written by a newer app version ({})",
                path.display(),
                state.version
            ));
        }
        for sha in state.referenced_blobs() {
            if !is_sha256_hex(&sha) {
                return Err(format!("{} names a bad file hash", path.display()));
            }
        }
        for name in state.referenced_runtimes() {
            if !is_runtime_dir_name(&name) {
                return Err(format!("{} names a bad runtime folder", path.display()));
            }
        }
        Ok(state)
    }

    /// Writes `installed.json` through a temporary file and a rename, so a crash leaves
    /// either the old or the new file, never a half-written one.
    pub fn save(&self, layout: &Layout) -> Result<(), String> {
        let path = layout.state_file();
        let dir = path.parent().expect("state file has a parent");
        fs::create_dir_all(dir).map_err(|e| format!("Cannot create {}: {}", dir.display(), e))?;
        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        crate::model_download::write_bytes_via_temp(&path, &json).map(|_| ())
    }

    pub fn record(&self, feature: Feature) -> Option<&FeatureRecord> {
        self.features.get(feature.id())
    }

    /// Hashes of every file a feature's current or previous version uses.
    pub fn referenced_blobs(&self) -> BTreeSet<String> {
        self.file_sets()
            .flat_map(|s| s.blobs.iter().map(|b| b.sha256.clone()))
            .collect()
    }

    /// Runtime folders a feature's current or previous version uses.
    pub fn referenced_runtimes(&self) -> BTreeSet<String> {
        self.file_sets().filter_map(|s| s.runtime.clone()).collect()
    }

    fn file_sets(&self) -> impl Iterator<Item = &FileSet> {
        self.features
            .values()
            .flat_map(|r| std::iter::once(&r.current).chain(r.previous.as_ref()))
    }

    /// Records `set` as the current version of `feature`. An installed version that
    /// differs becomes the previous one (an update); the version before it is dropped.
    pub fn set_current(&mut self, feature: Feature, set: FileSet) {
        let launch = self.launches;
        match self.features.get_mut(feature.id()) {
            Some(rec) if rec.current == set => {}
            Some(rec) => {
                let old = std::mem::replace(&mut rec.current, set);
                rec.previous = Some(old);
                rec.previous_since_launch = launch;
            }
            None => {
                self.features.insert(
                    feature.id().to_string(),
                    FeatureRecord {
                        current: set,
                        previous: None,
                        previous_since_launch: 0,
                    },
                );
            }
        }
    }

    /// Goes back to the previous version of `feature`. The version rolled back from
    /// is dropped. Returns `false` when there is no previous version.
    pub fn roll_back(&mut self, feature: Feature) -> bool {
        match self.features.get_mut(feature.id()) {
            Some(rec) => match rec.previous.take() {
                Some(prev) => {
                    rec.current = prev;
                    true
                }
                None => false,
            },
            None => false,
        }
    }

    /// Called once per app start: counts the launch, drops retired features (see
    /// [`RETIRED_FEATURES`]) and previous versions that were already kept through one
    /// more start.
    pub fn start_launch(&mut self) {
        self.launches += 1;
        self.features
            .retain(|id, _| !RETIRED_FEATURES.contains(&id.as_str()));
        let now = self.launches;
        for rec in self.features.values_mut() {
            if rec.previous.is_some() && now >= rec.previous_since_launch + 2 {
                rec.previous = None;
            }
        }
    }

    /// The file set `manifest` pins for `feature`, or `None` when it cannot be installed
    /// on this platform.
    pub fn wanted(manifest: &Manifest, feature: Feature) -> Option<FileSet> {
        let rt = manifest.runtime.as_ref()?;
        let spec = manifest.feature(feature)?;
        let mut blobs: Vec<BlobRef> = spec
            .files
            .iter()
            .map(|a| BlobRef {
                sha256: a.sha256.clone(),
                size: a.size,
                name: a.name.clone(),
            })
            .collect();
        blobs.sort();
        blobs.dedup();
        Some(FileSet {
            blobs,
            runtime: Some(rt.dir_name()),
        })
    }
}

/// `llama-<tag>-<platform>`: ASCII letters, digits, `-`, `_` and `.` only, so it is
/// always one plain path component.
pub fn is_runtime_dir_name(name: &str) -> bool {
    name.starts_with("llama-")
        && name.len() <= 100
        && !name.contains("..")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}
