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
}

impl Role {
    pub const ALL: [Role; 3] = [Role::Classify, Role::Vision, Role::Script];

    /// The model name the server answers to (`--alias`), checked in `/v1/models`.
    pub fn alias(self) -> &'static str {
        match self {
            Role::Classify => "classify",
            Role::Vision => "vision",
            Role::Script => "script",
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
        }
    }

    /// The installed features that can serve this role, best first. Classification
    /// with images also covers plain classification.
    pub fn features(self) -> &'static [Feature] {
        match self {
            Role::Classify => &[Feature::ClassifyImages, Feature::Classify],
            Role::Vision => &[Feature::Vision],
            Role::Script => &[Feature::Script],
        }
    }

    /// Arguments for this role besides the model files and the common ones.
    fn extra_args(self) -> &'static [&'static str] {
        match self {
            Role::Classify => &["-b", "8192", "-ub", "8192", "-c", "16384"],
            Role::Vision => &["-c", "8192"],
            Role::Script => &["-c", "16384", "--jinja"],
        }
    }
}

/// Everything needed to start one role's server, except the port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerLaunch {
    pub role: Role,
    /// The installed feature whose files are used.
    pub feature: Feature,
    pub exe: PathBuf,
    pub model: PathBuf,
    /// The vision projector, when the feature has one.
    pub mmproj: Option<PathBuf>,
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
        a.extend(self.role.extra_args().iter().map(|s| s.to_string()));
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
        feature,
        exe,
        model: path_of(model)?,
        mmproj: mmproj.map(path_of).transpose()?,
    })
}
