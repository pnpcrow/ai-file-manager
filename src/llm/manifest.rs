//! Pinned list of what the on-demand installer may download.
//!
//! Every file is pinned by URL (a Hugging Face commit or a GitHub release tag, never
//! `main`), byte size and SHA-256. Hugging Face files also pin the `x-linked-etag` the
//! hub reports for them, so a changed source is noticed before any byte is written. The
//! values were read from the Hugging Face API and the GitHub release on 2026-10-28.
//!
//! This module only describes files; it downloads and runs nothing.

/// A feature that needs local files. Each one is installed and removed on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Feature {
    /// File classification with d1 (text only).
    Classify,
    /// Classification that also looks at images: d1 plus its vision projector.
    ClassifyImages,
    /// Image understanding with LFM3-VL.
    Vision,
    /// Script generation with LFM3.
    Script,
}

impl Feature {
    pub const ALL: [Feature; 4] = [
        Feature::Classify,
        Feature::ClassifyImages,
        Feature::Vision,
        Feature::Script,
    ];

    /// Stable id used in `installed.json`.
    pub fn id(self) -> &'static str {
        match self {
            Feature::Classify => "classify",
            Feature::ClassifyImages => "classify-images",
            Feature::Vision => "vision",
            Feature::Script => "script",
        }
    }

    pub fn from_id(id: &str) -> Option<Feature> {
        Feature::ALL.into_iter().find(|f| f.id() == id)
    }

    pub fn label(self, is_ko: bool) -> &'static str {
        match (self, is_ko) {
            (Feature::Classify, true) => "AI 분류",
            (Feature::Classify, false) => "AI classification",
            (Feature::ClassifyImages, true) => "AI 분류 (이미지도 보기)",
            (Feature::ClassifyImages, false) => "AI classification (also look at images)",
            (Feature::Vision, true) => "이미지 이해",
            (Feature::Vision, false) => "Image understanding",
            (Feature::Script, true) => "스크립트 생성",
            (Feature::Script, false) => "Script generation",
        }
    }
}

/// Where a Hugging Face file comes from, as the hub reports it in the headers of the
/// `resolve` redirect (`x-repo-commit`, `x-linked-size`, `x-linked-etag`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HfPin {
    pub revision: String,
    /// The SHA-256 for files kept in LFS, the git blob id for small files (`LICENSE`).
    pub linked_etag: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtifactKind {
    Model,
    License,
    RuntimeArchive,
}

/// One file to download.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    /// Readable name, also shown on the consent screen.
    pub name: String,
    pub url: String,
    pub size: u64,
    /// Lower-case hex SHA-256 of the whole file. Also the file's name in `blobs/sha256/`.
    pub sha256: String,
    pub hf: Option<HfPin>,
    pub kind: ArtifactKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveKind {
    Zip,
    TarGz,
}

/// The `llama-server` build for one platform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSpec {
    /// llama.cpp release tag, for example `b11945`.
    pub tag: String,
    /// Release asset platform, for example `win-vulkan-x64`.
    pub platform: String,
    pub archive: Artifact,
    pub archive_kind: ArchiveKind,
    /// Path of `llama-server` inside the unpacked archive, with `/` separators.
    pub exe_rel_path: String,
    /// Sum of the file sizes in the archive, measured on 2026-10-28. Unpacking stops if
    /// the archive holds more than this.
    pub unpacked_size: u64,
}

impl RuntimeSpec {
    /// Folder name under `runtime/`, for example `llama-b11945-win-vulkan-x64`.
    pub fn dir_name(&self) -> String {
        format!("llama-{}-{}", self.tag, self.platform)
    }
}

/// The files one feature needs, besides the shared runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureSpec {
    pub feature: Feature,
    pub files: Vec<Artifact>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    /// `None` on a platform without a pinned llama.cpp build: nothing can be installed.
    pub runtime: Option<RuntimeSpec>,
    pub features: Vec<FeatureSpec>,
}

impl Manifest {
    pub fn feature(&self, feature: Feature) -> Option<&FeatureSpec> {
        self.features.iter().find(|f| f.feature == feature)
    }

    /// The manifest of this app version for the platform it was built for.
    pub fn pinned() -> Manifest {
        Manifest::pinned_for(Platform::current())
    }

    pub fn pinned_for(platform: Option<Platform>) -> Manifest {
        Manifest {
            runtime: platform.map(runtime_for),
            features: pinned_features(),
        }
    }
}

/// Platforms with a pinned llama.cpp build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    WindowsX64,
    MacosArm64,
    LinuxX64,
}

impl Platform {
    pub const ALL: [Platform; 3] = [
        Platform::WindowsX64,
        Platform::MacosArm64,
        Platform::LinuxX64,
    ];

    pub fn current() -> Option<Platform> {
        if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
            Some(Platform::WindowsX64)
        } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            Some(Platform::MacosArm64)
        } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            Some(Platform::LinuxX64)
        } else {
            None
        }
    }
}

pub const RUNTIME_TAG: &str = "b11945";

fn runtime_for(platform: Platform) -> RuntimeSpec {
    let (asset_platform, kind, ext, size, sha256, exe, unpacked) = match platform {
        Platform::WindowsX64 => (
            "win-vulkan-x64",
            ArchiveKind::Zip,
            "zip",
            37_240_393,
            "3b9ccbffb6b293860de1dfb9942eae48806166a12266708898021a8d2e34da67",
            "llama-server.exe",
            104_679_197,
        ),
        Platform::MacosArm64 => (
            "macos-arm64",
            ArchiveKind::TarGz,
            "tar.gz",
            16_390_209,
            "2499be768dfed7302dc596afa5606210769d27d4835eb2b32bf9655409b4b4f1",
            "llama-b11945/llama-server",
            41_484_438,
        ),
        Platform::LinuxX64 => (
            "ubuntu-vulkan-x64",
            ArchiveKind::TarGz,
            "tar.gz",
            35_348_717,
            "e78792b1f72f197c826dc07c1c5739ef048be4180aa8a828a28f589c37f4c260",
            "llama-b11945/llama-server",
            98_202_046,
        ),
    };
    let file = format!("llama-{}-bin-{}.{}", RUNTIME_TAG, asset_platform, ext);
    RuntimeSpec {
        tag: RUNTIME_TAG.to_string(),
        platform: asset_platform.to_string(),
        archive: Artifact {
            url: format!(
                "https://github.com/ggml-org/llama.cpp/releases/download/{}/{}",
                RUNTIME_TAG, file
            ),
            name: file,
            size,
            sha256: sha256.to_string(),
            hf: None,
            kind: ArtifactKind::RuntimeArchive,
        },
        archive_kind: kind,
        exe_rel_path: exe.to_string(),
        unpacked_size: unpacked,
    }
}

const LFM3_REPO: &str = "LiquidAI/LFM3-1.7B-GGUF";
const LFM3_REV: &str = "b3f2ae5d73cd3c91bf40e8ba752c648aa05dffdf";
const VL_REPO: &str = "LiquidAI/LFM3-VL-2B-GGUF";
const VL_REV: &str = "7c3b4a43c9023e80bf234fec5e826a3365c8dda8";
const D1_REPO: &str = "LiquidAI/d1-2B-GGUF";
const D1_REV: &str = "63be75e6586882defeb706ed4bda812d90256a6d";

/// `https://huggingface.co/<repo>/resolve/<revision>/<file>`.
pub fn hf_url(repo: &str, revision: &str, file: &str) -> String {
    format!(
        "https://huggingface.co/{}/resolve/{}/{}",
        repo, revision, file
    )
}

fn hf_model(repo: &str, rev: &str, file: &str, size: u64, sha256: &str) -> Artifact {
    Artifact {
        name: file.to_string(),
        url: hf_url(repo, rev, file),
        size,
        sha256: sha256.to_string(),
        hf: Some(HfPin {
            revision: rev.to_string(),
            linked_etag: sha256.to_string(),
        }),
        kind: ArtifactKind::Model,
    }
}

/// The LFM Open License v1.0 text of a repository. The LFM3-VL copy differs from the
/// other two only in whitespace, so it has its own hash.
fn hf_license(repo: &str, rev: &str, sha256: &str, git_oid: &str) -> Artifact {
    Artifact {
        name: format!("LICENSE ({})", repo),
        url: hf_url(repo, rev, "LICENSE"),
        size: 10_574,
        sha256: sha256.to_string(),
        hf: Some(HfPin {
            revision: rev.to_string(),
            linked_etag: git_oid.to_string(),
        }),
        kind: ArtifactKind::License,
    }
}

fn pinned_features() -> Vec<FeatureSpec> {
    let d1_model = hf_model(
        D1_REPO,
        D1_REV,
        "d1-2B-Q8_0.gguf",
        1_846_240_576,
        "073313d92b53b0ac8193db6e906cb3c78a98183d244b15b7b8f5426115c6738c",
    );
    let d1_mmproj = hf_model(
        D1_REPO,
        D1_REV,
        "mmproj-d1-2B-F16.gguf",
        378_995_744,
        "c54d0c0cc66c7e5b6b516204cab556e41d1da9e9cd970245a57d7b509af68ab3",
    );
    let d1_license = hf_license(
        D1_REPO,
        D1_REV,
        "4d28ca14dedc0b3d0fcc2b3339f0e79931faa33874f3d24f522183a8fc70068c",
        "25e731c697c4fe4c52ee654cedf7106a827748d2",
    );
    let vl_model = hf_model(
        VL_REPO,
        VL_REV,
        "LFM3-VL-2B-QAD-Q4_0.gguf",
        1_049_615_648,
        "621c455376cb96a20891697deb9975c6fb47dd5ea98ed3ad1f3b7e8f24f0b1e6",
    );
    let vl_mmproj = hf_model(
        VL_REPO,
        VL_REV,
        "mmproj-LFM3-VL-2B-F16.gguf",
        378_996_032,
        "1d8e6e58eefc093e09d6332f081516e1ddbd5b35cfca7f35463fb270db230b1e",
    );
    let vl_license = hf_license(
        VL_REPO,
        VL_REV,
        "30adf9d6478191fb87f2424f63ba0728598335aaf99cd2848ef17e8e545fe94b",
        "2a513f17eb4b8008fb100349fd2b7551d009fed0",
    );
    let lfm3_model = hf_model(
        LFM3_REPO,
        LFM3_REV,
        "LFM3-1.7B-QAD-Q4_0.gguf",
        1_049_615_680,
        "43a7d09a0e9cba91b63eb7052488b9564569bddfd65754d2e426465e572a7452",
    );
    let lfm3_license = hf_license(
        LFM3_REPO,
        LFM3_REV,
        "4d28ca14dedc0b3d0fcc2b3339f0e79931faa33874f3d24f522183a8fc70068c",
        "25e731c697c4fe4c52ee654cedf7106a827748d2",
    );
    vec![
        FeatureSpec {
            feature: Feature::Classify,
            files: vec![d1_model.clone(), d1_license.clone()],
        },
        FeatureSpec {
            feature: Feature::ClassifyImages,
            files: vec![d1_model, d1_mmproj, d1_license],
        },
        FeatureSpec {
            feature: Feature::Vision,
            files: vec![vl_model, vl_mmproj, vl_license],
        },
        FeatureSpec {
            feature: Feature::Script,
            files: vec![lfm3_model, lfm3_license],
        },
    ]
}

/// One-paragraph summary of the LFM Open License v1.0 for the consent screen. The full
/// text is the pinned `LICENSE` file, which is downloaded with the model.
pub fn license_summary(is_ko: bool) -> &'static str {
    if is_ko {
        "모델 라이선스: LFM Open License v1.0. 연 매출 1천만 달러 이상인 법인은 상업 이용이 허락되지 않습니다(5조). 재배포할 때는 고지를 유지해야 합니다(4조)."
    } else {
        "Model license: LFM Open License v1.0. Entities with annual revenue of USD 10 million or more are not licensed for commercial use (section 5). Redistribution must keep the notices (section 4)."
    }
}
