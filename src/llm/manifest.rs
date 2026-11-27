//! Pinned list of what the on-demand installer may download.
//!
//! Every file is pinned by URL (a Hugging Face commit or a GitHub release tag, never
//! `main`), byte size and SHA-256. Hugging Face files also pin the `x-linked-etag` the
//! hub reports for them, so a changed source is noticed before any byte is written. The
//! values were read from the Hugging Face API and the GitHub release on 2026-10-28.
//!
//! This module only describes files; it downloads and runs nothing.

/// What a model is for. This is the catalog's single source for which HTTP path a
/// model answers on: a decision model has no text generation (`/v1/systemone`), an
/// embedding model answers `/v1/embeddings`, and the others answer chat.
///
/// The post-update probe stays the role check added for decision models (classify
/// on `/v1/systemone`, every other role on chat). That probe is not a second copy
/// of this table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ModelKind {
    /// lfm3-d1: a choice, not generated text.
    Decision,
    /// Chat, including script generation and reading a search question.
    Generation,
    /// A chat model that also reads images (LFM3-VL).
    VisionGeneration,
    /// Vectors for meaning search.
    Embedding,
}

/// The HTTP path a [`ModelKind`] is asked on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Endpoint {
    /// `POST /v1/systemone`.
    SystemOne,
    /// `POST /v1/chat/completions`.
    ChatCompletions,
    /// `POST /v1/embeddings`.
    Embeddings,
}

impl ModelKind {
    /// Where a request for this kind goes.
    pub fn endpoint(self) -> Endpoint {
        match self {
            ModelKind::Decision => Endpoint::SystemOne,
            ModelKind::Embedding => Endpoint::Embeddings,
            ModelKind::Generation | ModelKind::VisionGeneration => Endpoint::ChatCompletions,
        }
    }
}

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
    /// Meaning search with EmbeddingGemma 2 (270M, Apache-2.0), the recommended one.
    EmbedGemma2,
    /// Meaning search with Qwen3-Embedding-0.6B (Apache-2.0).
    EmbedQwen3,
    /// Meaning search with LFM2.5-Embedding-350M.
    EmbedLfm,
    /// Reading search questions into filters with Qwen3-4B-Instruct-2507 (Apache-2.0).
    QueryQwen3,
    /// The same with Gemma 4 E4B (Apache-2.0): larger and slower, run with thinking off.
    QueryGemma4,
}

impl Feature {
    pub const ALL: [Feature; 9] = [
        Feature::Classify,
        Feature::ClassifyImages,
        Feature::Vision,
        Feature::Script,
        Feature::EmbedGemma2,
        Feature::EmbedQwen3,
        Feature::EmbedLfm,
        Feature::QueryQwen3,
        Feature::QueryGemma4,
    ];

    /// Stable id used in `installed.json`.
    pub fn id(self) -> &'static str {
        match self {
            Feature::Classify => "classify",
            Feature::ClassifyImages => "classify-images",
            Feature::Vision => "vision",
            Feature::Script => "script",
            Feature::EmbedGemma2 => "embed-gemma2",
            Feature::EmbedQwen3 => "embed-qwen3",
            Feature::EmbedLfm => "embed-lfm",
            Feature::QueryQwen3 => "query-qwen3-4b",
            Feature::QueryGemma4 => "query-gemma4-e4b",
        }
    }

    pub fn from_id(id: &str) -> Option<Feature> {
        Feature::ALL.into_iter().find(|f| f.id() == id)
    }

    pub fn label(self, lang: crate::config::Language) -> &'static str {
        lang.pick(match self {
            Feature::Classify => [
                "AI 분류",
                "AI classification",
                "AI 分類",
                "AI 分类",
                "clasificación con IA",
                "KI-Klassifikation",
            ],
            Feature::ClassifyImages => [
                "AI 분류 (이미지도 보기)",
                "AI classification (also look at images)",
                "AI 分類（画像も見る）",
                "AI 分类（也看图像）",
                "clasificación con IA (también mira imágenes)",
                "KI-Klassifikation (sieht auch Bilder)",
            ],
            Feature::Vision => [
                "이미지 이해",
                "Image understanding",
                "画像の理解",
                "图像理解",
                "comprensión de imágenes",
                "Bildverstehen",
            ],
            Feature::Script => [
                "스크립트 생성",
                "Script generation",
                "スクリプト生成",
                "脚本生成",
                "generación de scripts",
                "Skripterzeugung",
            ],
            Feature::EmbedGemma2 => [
                "의미 검색 (EmbeddingGemma 2 270M)",
                "Meaning search (EmbeddingGemma 2 270M)",
                "意味検索 (EmbeddingGemma 2 270M)",
                "语义搜索 (EmbeddingGemma 2 270M)",
                "búsqueda por significado (EmbeddingGemma 2 270M)",
                "Bedeutungssuche (EmbeddingGemma 2 270M)",
            ],
            Feature::EmbedQwen3 => [
                "의미 검색 (Qwen3-Embedding 0.6B)",
                "Meaning search (Qwen3-Embedding 0.6B)",
                "意味検索 (Qwen3-Embedding 0.6B)",
                "语义搜索 (Qwen3-Embedding 0.6B)",
                "búsqueda por significado (Qwen3-Embedding 0.6B)",
                "Bedeutungssuche (Qwen3-Embedding 0.6B)",
            ],
            Feature::EmbedLfm => [
                "의미 검색 (LFM2.5-Embedding 350M)",
                "Meaning search (LFM2.5-Embedding 350M)",
                "意味検索 (LFM2.5-Embedding 350M)",
                "语义搜索 (LFM2.5-Embedding 350M)",
                "búsqueda por significado (LFM2.5-Embedding 350M)",
                "Bedeutungssuche (LFM2.5-Embedding 350M)",
            ],
            Feature::QueryQwen3 => [
                "검색 질문 이해 (Qwen3-4B-Instruct-2507)",
                "Search question reading (Qwen3-4B-Instruct-2507)",
                "検索質問の理解 (Qwen3-4B-Instruct-2507)",
                "理解搜索问题 (Qwen3-4B-Instruct-2507)",
                "lectura de la pregunta (Qwen3-4B-Instruct-2507)",
                "Lesart der Suchfrage (Qwen3-4B-Instruct-2507)",
            ],
            Feature::QueryGemma4 => [
                "검색 질문 이해 (Gemma 4 E4B)",
                "Search question reading (Gemma 4 E4B)",
                "検索質問の理解 (Gemma 4 E4B)",
                "理解搜索问题 (Gemma 4 E4B)",
                "lectura de la pregunta (Gemma 4 E4B)",
                "Lesart der Suchfrage (Gemma 4 E4B)",
            ],
        })
    }

    /// Whether the model is under the LFM Open License (commercial use limited);
    /// otherwise Apache-2.0.
    pub fn is_lfm_licensed(self) -> bool {
        !matches!(
            self,
            Feature::EmbedGemma2 | Feature::EmbedQwen3 | Feature::QueryQwen3 | Feature::QueryGemma4
        )
    }

    /// The kind of model this feature installs. Classification with images is the
    /// same decision model plus its vision projector, not a second kind.
    pub fn kind(self) -> ModelKind {
        match self {
            Feature::Classify | Feature::ClassifyImages => ModelKind::Decision,
            Feature::Vision => ModelKind::VisionGeneration,
            Feature::Script | Feature::QueryQwen3 | Feature::QueryGemma4 => ModelKind::Generation,
            Feature::EmbedGemma2 | Feature::EmbedQwen3 | Feature::EmbedLfm => ModelKind::Embedding,
        }
    }

    /// A short name for the install list. The long [`label`](Self::label) stays on
    /// the consent screen.
    pub fn short_name(self) -> &'static str {
        match self {
            Feature::Classify | Feature::ClassifyImages => "d1",
            Feature::Vision => "LFM3-VL",
            Feature::Script => "LFM3",
            Feature::EmbedGemma2 => "EmbeddingGemma 2",
            Feature::EmbedQwen3 => "Qwen3-Embedding",
            Feature::EmbedLfm => "LFM2.5-Embedding",
            Feature::QueryQwen3 => "Qwen3-4B",
            Feature::QueryGemma4 => "Gemma 4 E4B",
        }
    }

    /// Sum of the pinned file sizes (model, projector, license).
    pub fn size(self, manifest: &Manifest) -> u64 {
        manifest
            .feature(self)
            .map(|spec| spec.files.iter().map(|a| a.size).sum())
            .unwrap_or(0)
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
/// ggml-org's GGUF of Google's EmbeddingGemma 2, read from the Hugging Face API on
/// 2026-11-02.
const EGEMMA2_REPO: &str = "ggml-org/embeddinggemma-2-GGUF";
const EGEMMA2_REV: &str = "6ea3e3a309d12a4779cfda98b8c19800d2d5da71";
const QWEN_EMBED_REPO: &str = "Qwen/Qwen3-Embedding-0.6B-GGUF";
const QWEN_EMBED_REV: &str = "370f27d7550e0def9b39c1f16d3fbaa13aa67728";
const LFM_EMBED_REPO: &str = "LiquidAI/LFM2.5-Embedding-350M-GGUF";
const LFM_EMBED_REV: &str = "a80de9c5b941d429104f0038292a0ef5a860e486";
/// Unsloth's GGUF of Qwen3-4B-Instruct-2507 (the Qwen team has none for this model).
const QUERY_REPO: &str = "unsloth/Qwen3-4B-Instruct-2507-GGUF";
const QUERY_REV: &str = "a06e946bb6b655725eafa393f4a9745d460374c9";
/// Unsloth's GGUF of Gemma 4 E4B instruct, read from the Hugging Face API on 2026-11-02.
const GEMMA4_REPO: &str = "unsloth/gemma-4-E4B-it-GGUF";
const GEMMA4_REV: &str = "bfc15c382204943c3a8fff0c750b94ae2364d7a3";
/// SHA-256 and git blob id of the LFM Open License v1.0 text shared by the d1, LFM3
/// and LFM2.5-Embedding repositories.
const LFM_LICENSE_SHA256: &str = "4d28ca14dedc0b3d0fcc2b3339f0e79931faa33874f3d24f522183a8fc70068c";
const LFM_LICENSE_OID: &str = "25e731c697c4fe4c52ee654cedf7106a827748d2";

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
    // Picked in the embedding benchmark (top-1 1.000 and 0.963 with its prefixes, the
    // smallest and fastest after LFM2.5). No LICENSE file; the model card says
    // Apache-2.0.
    let gemma_embed = hf_model(
        EGEMMA2_REPO,
        EGEMMA2_REV,
        "embeddinggemma-2-Q8_0.gguf",
        309_855_456,
        "2188ac1deca4b77dffefd603c2776a9d76d9d74ec01841392982ebb840b09135",
    );
    // The Qwen repository has no LICENSE file; its model card says Apache-2.0.
    let qwen_embed = hf_model(
        QWEN_EMBED_REPO,
        QWEN_EMBED_REV,
        "Qwen3-Embedding-0.6B-Q8_0.gguf",
        639_150_592,
        "06507c7b42688469c4e7298b0a1e16deff06caf291cf0a5b278c308249c3e439",
    );
    let lfm_embed = hf_model(
        LFM_EMBED_REPO,
        LFM_EMBED_REV,
        "LFM2.5-Embedding-350M-Q8_0.gguf",
        379_216_640,
        "6ec5f8e8750dbc8a0e40c431fd1b7b07a13688136b2244c5a1364b54d9032599",
    );
    let lfm_embed_license = hf_license(
        LFM_EMBED_REPO,
        LFM_EMBED_REV,
        LFM_LICENSE_SHA256,
        LFM_LICENSE_OID,
    );
    // Picked in the extract benchmark (7/7 and 11/16 questions read right). The
    // repository has no LICENSE file; the model card says Apache-2.0.
    let query = hf_model(
        QUERY_REPO,
        QUERY_REV,
        "Qwen3-4B-Instruct-2507-Q4_K_M.gguf",
        2_497_281_120,
        "3605803b982cb64aead44f6c1b2ae36e3acdb41d8e46c8a94c6533bc4c67e597",
    );
    // The second reader in the extract benchmark (7/7 and 16/16 through the app, about
    // twice as slow). No LICENSE file either; the model card says Apache-2.0.
    let gemma4 = hf_model(
        GEMMA4_REPO,
        GEMMA4_REV,
        "gemma-4-E4B-it-Q4_K_M.gguf",
        4_977_171_584,
        "85a896a047553e842f25297ee5b031d64ff30147d9c4af17b1e4b394cd1fab87",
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
        FeatureSpec {
            feature: Feature::EmbedGemma2,
            files: vec![gemma_embed],
        },
        FeatureSpec {
            feature: Feature::EmbedQwen3,
            files: vec![qwen_embed],
        },
        FeatureSpec {
            feature: Feature::EmbedLfm,
            files: vec![lfm_embed, lfm_embed_license],
        },
        FeatureSpec {
            feature: Feature::QueryQwen3,
            files: vec![query],
        },
        FeatureSpec {
            feature: Feature::QueryGemma4,
            files: vec![gemma4],
        },
    ]
}

/// Name and one-paragraph summary of `feature`'s model license.
pub fn license_of(feature: Feature, lang: crate::config::Language) -> (&'static str, &'static str) {
    if feature.is_lfm_licensed() {
        ("LFM Open License v1.0", license_summary(lang))
    } else {
        (
            "Apache License 2.0",
            lang.pick([
                "모델 라이선스: Apache-2.0. 상업 이용을 포함해 자유롭게 쓸 수 있고, 재배포할 때는 라이선스와 고지를 함께 넣어야 합니다.",
                "Model license: Apache-2.0. Free to use, including commercially; redistribution must include the license and notices.",
                "モデルのライセンス: Apache-2.0。商用を含めて自由に使え、再配布するときはライセンスと表示を同梱します。",
                "模型许可: Apache-2.0。可以自由使用（包括商业用途），再分发时必须附上许可证和声明。",
                "Licencia del modelo: Apache-2.0. Se puede usar libremente, también con fines comerciales; al redistribuir hay que incluir la licencia y los avisos.",
                "Modelllizenz: Apache-2.0. Frei verwendbar, auch kommerziell; eine Weitergabe muss die Lizenz und die Hinweise enthalten.",
            ]),
        )
    }
}

/// One-paragraph summary of the LFM Open License v1.0 for the consent screen. The full
/// text is the pinned `LICENSE` file, which is downloaded with the model.
pub fn license_summary(lang: crate::config::Language) -> &'static str {
    lang.pick([
        "모델 라이선스: LFM Open License v1.0. 연 매출 1천만 달러 이상인 법인은 상업 이용이 허락되지 않습니다(5조). 재배포할 때는 고지를 유지해야 합니다(4조).",
        "Model license: LFM Open License v1.0. Entities with annual revenue of USD 10 million or more are not licensed for commercial use (section 5). Redistribution must keep the notices (section 4).",
        "モデルのライセンス: LFM Open License v1.0。年間売上 1,000 万米ドル以上の法人は商用利用が許されません（第5条）。再配布するときは表示を残します（第4条）。",
        "模型许可: LFM Open License v1.0。年收入 1000 万美元及以上的法人不得商业使用（第 5 条）。再分发时必须保留声明（第 4 条）。",
        "Licencia del modelo: LFM Open License v1.0. Las entidades con ingresos anuales de 10 millones de USD o más no tienen licencia de uso comercial (sección 5). Al redistribuir hay que conservar los avisos (sección 4).",
        "Modelllizenz: LFM Open License v1.0. Juristische Personen mit einem Jahresumsatz von 10 Millionen USD oder mehr dürfen es nicht kommerziell nutzen (Abschnitt 5). Eine Weitergabe muss die Hinweise behalten (Abschnitt 4).",
    ])
}
