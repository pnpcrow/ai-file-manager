use crate::fs_engine::FileCategory;
use crate::model_download::{self, DownloadProgress, ExpectedFile};
use eframe::egui;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

// ============================================================================
// 1. BUILT-IN READY-TO-USE TEMPLATES FOR ALL USER SCENARIOS
// ============================================================================

#[derive(Debug, Clone)]
pub struct BuiltInOrganizeTemplate {
    pub id: &'static str,
    pub name_ko: &'static str,
    pub name_en: &'static str,
    pub desc_ko: &'static str,
    pub desc_en: &'static str,
    pub folder_rules: Vec<(&'static str, &'static [&'static str], Option<FileCategory>)>,
}

#[derive(Debug, Clone)]
pub struct BuiltInRenameTemplate {
    pub id: &'static str,
    pub name_ko: &'static str,
    pub name_en: &'static str,
    pub desc_ko: &'static str,
    pub desc_en: &'static str,
    pub prefix: &'static str,
    pub strip_noise: bool,
    pub prepend_date: bool,
    pub semantic_tag: bool,
    pub casing: &'static str, // "preserve", "snake", "kebab", "title", "seq"
}

#[derive(Debug, Clone)]
pub struct BuiltInConflictTemplate {
    pub id: &'static str,
    pub name_ko: &'static str,
    pub name_en: &'static str,
    pub desc_ko: &'static str,
    pub desc_en: &'static str,
    pub policy: &'static str, // "smart_lossless", "strict_dedup", "newer_wins", "keep_all_safe"
}

#[derive(Debug, Clone)]
pub struct BuiltInAgentPromptTemplate {
    pub id: &'static str,
    pub badge_ko: &'static str,
    pub badge_en: &'static str,
    pub prompt_ko: &'static str,
    pub prompt_en: &'static str,
}

pub fn builtin_organize_templates() -> Vec<BuiltInOrganizeTemplate> {
    vec![
        BuiltInOrganizeTemplate {
            id: "tpl_org_smart_standard",
            name_ko: "📁 표준 올인원 규칙 분류 (기본)",
            name_en: "📁 Standard All-in-One Rule Organize",
            desc_ko: "파일 이름 키워드와 종류(이미지/문서/재무/코드/압축/설치파일) 규칙으로 하위 폴더를 정합니다.",
            desc_en: "Picks subfolders by filename keyword and file type rules.",
            folder_rules: vec![
                ("Media/Screenshots", &["screenshot", "스크린샷", "캡처", "capture", "scr_"], Some(FileCategory::Image)),
                ("Media/Camera_Photos", &["img_", "dsc_", "pxl_", "photo", "사진"], Some(FileCategory::Image)),
                ("Documents/Finance_Contracts", &["invoice", "receipt", "영수증", "세금", "견적", "계약", "청구", "정산"], None),
                ("Documents/Reports_Proposals", &["report", "보고서", "기획", "proposal", "발표", "기안", "품의", "회의록"], None),
                ("Software/Installers_Binaries", &["setup", "installer", "설치", "patch"], Some(FileCategory::Executable)),
                ("Archives_Backups", &["backup", "백업", "archive", "dump"], Some(FileCategory::Archive)),
            ],
        },
        BuiltInOrganizeTemplate {
            id: "tpl_org_business_docs",
            name_ko: "💼 업무·재무·계약 문서 특화 템플릿",
            name_en: "💼 Business, Finance & Contracts Template",
            desc_ko: "세금계산서/영수증, 계약서/법무, 기획서/보고서, 회의록/노트, 데이터 시트를 업무 폴더 체계로 자동 분류합니다.",
            desc_en: "Organizes invoices, contracts, proposals, meeting notes, and spreadsheets into business folders.",
            folder_rules: vec![
                ("01_Finance_Invoices", &["invoice", "receipt", "영수증", "세금", "견적", "청구", "정산", "지출", "명세서"], None),
                ("02_Legal_Contracts", &["contract", "agreement", "계약", "협약", "nda", "약관", "합의서"], None),
                ("03_Reports_Proposals", &["report", "proposal", "보고서", "기획", "제안서", "발표", "기안", "품의"], None),
                ("04_Meeting_Notes", &["meeting", "minutes", "회의", "미팅", "노트", "메모", "note"], None),
                ("05_Spreadsheets_Data", &["xlsx", "csv", "장부", "데이터", "통계", "목록"], None),
            ],
        },
        BuiltInOrganizeTemplate {
            id: "tpl_org_media_creator",
            name_ko: "📸 사진·스크린샷·미디어 에셋 템플릿",
            name_en: "📸 Photos, Screenshots & Media Assets Template",
            desc_ko: "카메라 사진, 화면 캡처, 디자인 시안/로고, 편집 영상, 오디오 트랙을 크리에이터 폴더 구조로 분류합니다.",
            desc_en: "Separates camera rolls, screen captures, design mockups, video clips, and audio tracks.",
            folder_rules: vec![
                ("Photos_CameraRoll", &["img_", "dsc_", "pxl_", "photo", "사진", "raw"], Some(FileCategory::Image)),
                ("Screen_Captures", &["screenshot", "스크린샷", "캡처", "capture", "화면"], Some(FileCategory::Image)),
                ("Design_Vectors_Icons", &["logo", "icon", "mockup", "wireframe", "로고", "아이콘", "시안", "배너"], Some(FileCategory::Image)),
                ("Video_Footage", &["clip", "movie", "영상", "녹화", "mp4", "mkv"], Some(FileCategory::Video)),
                ("Audio_BGM_Voice", &["audio", "voice", "녹음", "음악", "bgm", "mp3", "wav"], Some(FileCategory::Audio)),
            ],
        },
        BuiltInOrganizeTemplate {
            id: "tpl_org_downloads_cleanup",
            name_ko: "🧹 다운로드 폴더 클린업 템플릿",
            name_en: "🧹 Downloads Folder Declutter Template",
            desc_ko: "뒤섞인 다운로드 폴더에서 설치 프로그램, 압축 아카이브, PDF/문서, 이미지, 임시 파일을 깔끔하게 분리합니다.",
            desc_en: "Cleans up messy Downloads directories into Installers, Archives, PDFs, Media, and Temp files.",
            folder_rules: vec![
                ("Clean_01_Installers", &["setup", "install", "설치", "x64", "win64"], Some(FileCategory::Executable)),
                ("Clean_02_Archives", &["zip", "7z", "rar", "tar", "압축"], Some(FileCategory::Archive)),
                ("Clean_03_PDF_Manuals", &["pdf", "manual", "매뉴얼", "가이드", "논문"], Some(FileCategory::Pdf)),
                ("Clean_04_Images_Media", &["png", "jpg", "webp", "gif"], Some(FileCategory::Image)),
                ("Clean_05_Temp_Logs", &["tmp", "bak", "log", "temp", "임시"], None),
            ],
        },
        BuiltInOrganizeTemplate {
            id: "tpl_org_dev_workspace",
            name_ko: "💻 개발자 소스·설정·문서 분류 템플릿",
            name_en: "💻 Developer Source, Config & Docs Template",
            desc_ko: "소스 코드, 설정 파일(JSON/TOML/YAML), 마크다운 문서, 테스트/데이터셋을 역할별로 분류합니다.",
            desc_en: "Organizes source code, configuration manifests, markdown docs, and test datasets.",
            folder_rules: vec![
                ("Dev_SourceCode", &["main", "lib", "mod", "app", "service", "controller"], Some(FileCategory::Code)),
                ("Dev_Configs", &["config", "settings", "env", "cargo", "package", "tsconfig"], None),
                ("Dev_Documentation", &["readme", "changelog", "license", "doc", "guide", "문서"], Some(FileCategory::Text)),
                ("Dev_Assets_Data", &["sample", "data", "fixture", "asset", "icon"], None),
            ],
        },
    ]
}

pub fn builtin_rename_templates() -> Vec<BuiltInRenameTemplate> {
    vec![
        BuiltInRenameTemplate {
            id: "tpl_ren_clean_noise",
            name_ko: "✨ 복사본·노이즈 태그 자동 클린업 (기본)",
            name_en: "✨ Clean Copy & Noise Tags (Default)",
            desc_ko: "'Copy of', '- 복사본', '(1)', '[최종]' 등 불필요한 중복 표시를 제거하고 공백을 정리합니다.",
            desc_en: "Strips 'Copy of', '(1)', '[Final]' noise tokens and normalizes spacing.",
            prefix: "",
            strip_noise: true,
            prepend_date: false,
            semantic_tag: false,
            casing: "preserve",
        },
        BuiltInRenameTemplate {
            id: "tpl_ren_date_standard",
            name_ko: "📅 날짜 접두사 표준화 (YYYY-MM-DD_이름)",
            name_en: "📅 Date-Prefixed Standard (YYYY-MM-DD_name)",
            desc_ko: "파일 수정일(YYYY-MM-DD)을 선두에 붙이고 노이즈 토큰을 제거하여 시간순 정렬을 보장합니다.",
            desc_en: "Prepends modification date (YYYY-MM-DD) and cleans filename tokens.",
            prefix: "",
            strip_noise: true,
            prepend_date: true,
            semantic_tag: false,
            casing: "preserve",
        },
        BuiltInRenameTemplate {
            id: "tpl_ren_semantic_tag",
            name_ko: "🏷 키워드 태그 부여 ([분류]_이름)",
            name_en: "🏷 Keyword Tag ([Tag]_name)",
            desc_ko: "파일 이름 키워드와 종류 규칙으로 [Finance], [Contract], [Report], [Screenshot], [Photo], [Code] 같은 태그를 앞에 붙입니다. (로컬 모델 d1로 태그 고르기는 예정)",
            desc_en: "Prefixes a tag picked by filename keyword and file type rules ([Finance], [Contract], [Report], [Screenshot], [Photo], [Code]). Tagging with the local d1 model is planned.",
            prefix: "",
            strip_noise: true,
            prepend_date: false,
            semantic_tag: true,
            casing: "preserve",
        },
        BuiltInRenameTemplate {
            id: "tpl_ren_date_semantic",
            name_ko: "🗂 날짜 + 키워드 태그 (YYYY-MM-DD_[분류]_이름)",
            name_en: "🗂 Date + Keyword Tag (YYYY-MM-DD_[Tag]_name)",
            desc_ko: "수정일과 키워드 규칙 태그를 함께 붙여 날짜순으로 보관하기 쉬운 파일명을 만듭니다.",
            desc_en: "Prepends the modification date and a keyword-rule tag for date-ordered archives.",
            prefix: "",
            strip_noise: true,
            prepend_date: true,
            semantic_tag: true,
            casing: "preserve",
        },
        BuiltInRenameTemplate {
            id: "tpl_ren_snake_dev",
            name_ko: "🐍 개발 표준 스네이크 케이스 (snake_case)",
            name_en: "🐍 Developer snake_case Normalization",
            desc_ko: "모든 영문을 소문자로 변환하고 공백·하이픈을 언더스코어(_)로 통일합니다.",
            desc_en: "Converts to lowercase snake_case with clean underscore separators.",
            prefix: "",
            strip_noise: true,
            prepend_date: false,
            semantic_tag: false,
            casing: "snake",
        },
        BuiltInRenameTemplate {
            id: "tpl_ren_seq_ archive",
            name_ko: "🔢 카테고리+일련번호 정렬 (item_001, 002...)",
            name_en: "🔢 Category + Sequential Numbering (001, 002...)",
            desc_ko: "파일 종류와 3자리 일련번호(001, 002...)를 부여하여 세트로 일괄 정리합니다.",
            desc_en: "Renames batch into clean sequential numbers (001, 002...).",
            prefix: "",
            strip_noise: true,
            prepend_date: false,
            semantic_tag: false,
            casing: "seq",
        },
    ]
}

pub fn builtin_conflict_templates() -> Vec<BuiltInConflictTemplate> {
    vec![
        BuiltInConflictTemplate {
            id: "tpl_conf_smart_lossless",
            name_ko: "⚖ 해시·유사도 규칙 정책 (기본 추천)",
            name_en: "⚖ Hash & Similarity Rule Policy (Recommended)",
            desc_ko: "SHA-256 동일 파일은 [건너뛰기], 유사도 80% 이상 최신 수정본은 [덮어쓰기], 다른 파일은 [둘 다 유지]로 자동 결정합니다.",
            desc_en: "Skips exact SHA-256 matches, overwrites if high similarity & newer, keeps both if distinct.",
            policy: "smart_lossless",
        },
        BuiltInConflictTemplate {
            id: "tpl_conf_strict_dedup",
            name_ko: "🧹 중복 파일 완전 차단 템플릿 (Strict Dedup)",
            name_en: "🧹 Strict Deduplication Policy",
            desc_ko: "동일 해시이거나 유사도가 85% 이상인 파일은 모두 [건너뛰기]하여 중복 파일 생성을 방지합니다.",
            desc_en: "Skips all identical or high-similarity (>=85%) files to prevent duplicates.",
            policy: "strict_dedup",
        },
        BuiltInConflictTemplate {
            id: "tpl_conf_newer_wins",
            name_ko: "🕒 최신 수정 시각 우선 동기화 (Newer Wins)",
            name_en: "🕒 Newer Timestamp Wins Sync Policy",
            desc_ko: "원본 파일의 수정 시각이 대상 파일보다 최신인 경우에만 [덮어쓰기]하고 나머지는 [건너뛰기]합니다.",
            desc_en: "Overwrites destination only when source has a newer modification timestamp.",
            policy: "newer_wins",
        },
        BuiltInConflictTemplate {
            id: "tpl_conf_keep_all_safe",
            name_ko: "🛡 100% 보존 안전 모드 (Keep Both Safe)",
            name_en: "🛡 100% Safe Preservation (Keep Both)",
            desc_ko: "완전 동일(SHA-256 일치) 파일만 건너뛰고, 1바이트라도 다른 파일은 모두 접미사를 붙여 [둘 다 유지]합니다.",
            desc_en: "Skips only 100% SHA-256 matches and renames all other colliding files so zero data is overwritten.",
            policy: "keep_all_safe",
        },
    ]
}

pub fn builtin_agent_prompt_templates() -> Vec<BuiltInAgentPromptTemplate> {
    vec![
        BuiltInAgentPromptTemplate {
            id: "tpl_agt_ext_stats",
            badge_ko: "📊 확장자별 용량 통계",
            badge_en: "📊 Stats by Extension",
            prompt_ko: "현재 폴더의 파일들을 확장자별로 그룹화해서 개수와 총 용량(KB) 통계를 표로 출력해줘",
            prompt_en: "Group files in current folder by extension and print count and total size table",
        },
        BuiltInAgentPromptTemplate {
            id: "tpl_agt_date_backup",
            badge_ko: "🗂 날짜별 백업 폴더 복사",
            badge_en: "🗂 Backup by Date",
            prompt_ko: "현재 폴더의 모든 파일을 수정일(YYYY-MM-DD) 기준 하위 폴더를 만들어 안전하게 복사해줘",
            prompt_en: "Copy files into YYYY-MM-DD subfolders based on modified date",
        },
        BuiltInAgentPromptTemplate {
            id: "tpl_agt_top_large",
            badge_ko: "🔎 대용량 파일 TOP 10",
            badge_en: "🔎 Top 10 Largest",
            prompt_ko: "현재 폴더 및 하위 폴더에서 가장 용량이 큰 상위 10개 파일의 이름과 크기를 찾아줘",
            prompt_en: "Find the top 10 largest files in current directory and subdirectories",
        },
        BuiltInAgentPromptTemplate {
            id: "tpl_agt_sha256_dups",
            badge_ko: "🔐 SHA-256 중복 파일 탐색",
            badge_en: "🔐 Find SHA-256 Duplicates",
            prompt_ko: "현재 폴더에서 SHA-256 해시가 동일한 중복 파일들을 찾아서 그룹별로 보여줘",
            prompt_en: "Find duplicate files with identical SHA-256 hashes in the current directory",
        },
        BuiltInAgentPromptTemplate {
            id: "tpl_agt_empty_temp",
            badge_ko: "🧹 빈 폴더/임시파일 탐색",
            badge_en: "🧹 Find Empty/Temp",
            prompt_ko: "현재 폴더에서 비어있는 하위 폴더나 .tmp, .bak, .log 임시 파일 목록을 조회해줘",
            prompt_en: "List empty folders and .tmp / .bak / .log temporary files in current directory",
        },
        BuiltInAgentPromptTemplate {
            id: "tpl_agt_csv_inventory",
            badge_ko: "📋 파일 목록 CSV 내보내기",
            badge_en: "📋 Export File Inventory CSV",
            prompt_ko: "현재 폴더의 모든 파일 이름, 확장자, 크기, 수정일을 file_inventory.csv 파일로 저장해줘",
            prompt_en: "Export all filenames, extensions, sizes, and modified dates in current folder to file_inventory.csv",
        },
    ]
}

// ============================================================================
// 2. LOCAL MODEL HUB: VERIFIED DOWNLOADS (NO INFERENCE RUNTIME YET)
// ============================================================================

/// A downloadable model file pinned by URL (commit-pinned `resolve/<sha>/`), size and
/// SHA-256. Files are only downloaded and verified here; no runtime executes them yet.
#[derive(Debug, Clone)]
pub struct DownloadableModelSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub format: &'static str,
    pub file_name: &'static str,
    pub size_label: &'static str,
    /// `https://` URL pinned to a commit (`resolve/<sha>/`).
    pub download_url: &'static str,
    /// Exact byte size of the downloaded file.
    pub expected_size: u64,
    /// Hex SHA-256 of the downloaded file.
    pub expected_sha256: &'static str,
    pub tier_label_ko: &'static str,
    pub tier_label_en: &'static str,
    pub desc_ko: &'static str,
    pub desc_en: &'static str,
}

impl DownloadableModelSpec {
    /// Pinned size and digest.
    pub fn expected_file(&self) -> ExpectedFile<'static> {
        ExpectedFile {
            size: self.expected_size,
            sha256_hex: self.expected_sha256,
        }
    }
}

pub fn catalog_lightweight_models() -> Vec<DownloadableModelSpec> {
    vec![
        DownloadableModelSpec {
            id: "smollm2-135m-q4",
            name: "SmolLM2-135M-Instruct (GGUF Q4_K_M)",
            format: "GGUF",
            file_name: "SmolLM2-135M-Instruct-Q4_K_M.gguf",
            size_label: "105 MB",
            download_url: "https://huggingface.co/bartowski/SmolLM2-135M-Instruct-GGUF/resolve/09816acd5d99df7be770d85ea30822623dab342c/SmolLM2-135M-Instruct-Q4_K_M.gguf",
            expected_size: 105_454_432,
            expected_sha256: "2e8040ceae7815abe0dcb3540b9995eaa1fa0d2ca9e797d0a635ae4433c68c2d",
            tier_label_ko: "소형 인스트럭트 GGUF (Hugging Face) · 다운로드·검증 전용",
            tier_label_en: "Small instruct GGUF (Hugging Face) · download & verify only",
            desc_ko: "135M 파라미터 GGUF 파일입니다. 지금은 받아서 크기와 SHA-256만 검증하며, 앱에서 실행하지 않습니다.",
            desc_en: "135M-parameter GGUF file. It is only downloaded and verified; the app does not run it yet.",
        },
        DownloadableModelSpec {
            id: "qwen2.5-coder-0.5b-q4",
            name: "Qwen2.5-Coder-0.5B-Instruct (GGUF Q4_K_M)",
            format: "GGUF",
            file_name: "qwen2.5-coder-0.5b-instruct-q4_k_m.gguf",
            size_label: "491 MB",
            download_url: "https://huggingface.co/Qwen/Qwen2.5-Coder-0.5B-Instruct-GGUF/resolve/ebb2015119c907b064c512bf053e945850b5875f/qwen2.5-coder-0.5b-instruct-q4_k_m.gguf",
            expected_size: 491_400_064,
            expected_sha256: "1d9614638d18024d0fbb36575a15f1302a3adf044df10345688ec4f6e1c4ff32",
            tier_label_ko: "소형 코더 GGUF (Hugging Face) · 다운로드·검증 전용",
            tier_label_en: "Small coder GGUF (Hugging Face) · download & verify only",
            desc_ko: "0.5B 파라미터 코드 생성용 GGUF 파일입니다. 지금은 받아서 검증만 하며, 스크립트 생성에 쓰이지 않습니다.",
            desc_en: "0.5B-parameter code GGUF file. It is only downloaded and verified; scripts do not use it yet.",
        },
        DownloadableModelSpec {
            id: "llama-3.2-1b-q4",
            name: "Llama-3.2-1B-Instruct (GGUF Q4_K_M)",
            format: "GGUF",
            file_name: "Llama-3.2-1B-Instruct-Q4_K_M.gguf",
            size_label: "808 MB",
            download_url: "https://huggingface.co/bartowski/Llama-3.2-1B-Instruct-GGUF/resolve/067b946cf014b7c697f3654f621d577a3e3afd1c/Llama-3.2-1B-Instruct-Q4_K_M.gguf",
            expected_size: 807_694_464,
            expected_sha256: "6f85a640a97cf2bf5b8e764087b1e83da0fdb51d7c9fab7d0fece9385611df83",
            tier_label_ko: "범용 소형 GGUF (Hugging Face) · 다운로드·검증 전용",
            tier_label_en: "General small GGUF (Hugging Face) · download & verify only",
            desc_ko: "Meta Llama 3.2 1B GGUF 파일입니다. 지금은 받아서 검증만 하며, 앱에서 실행하지 않습니다.",
            desc_en: "Meta Llama 3.2 1B GGUF file. It is only downloaded and verified; the app does not run it yet.",
        },
    ]
}

pub struct DownloadTaskState {
    pub model_id: String,
    pub file_name: String,
    pub downloaded_bytes: Arc<AtomicU64>,
    pub total_bytes: Arc<AtomicU64>,
    pub cancel_flag: Arc<AtomicBool>,
    pub finished: Arc<AtomicBool>,
    pub result_msg: Arc<Mutex<Option<Result<PathBuf, String>>>>,
}

/// Owned by the download thread. Dropping it (normal return *or* panic unwind) always marks
/// the task finished, so the UI never waits forever; if no result was stored, it records an
/// error. The temporary download file is removed by `tempfile` during the same unwind.
pub struct DownloadFinishGuard {
    pub finished: Arc<AtomicBool>,
    pub result_msg: Arc<Mutex<Option<Result<PathBuf, String>>>>,
    pub on_finish: Option<egui::Context>,
}

impl DownloadFinishGuard {
    /// Stores the thread's result; the guard still has to be dropped to publish it.
    pub fn set_result(&self, res: Result<PathBuf, String>) {
        let mut slot = self.result_msg.lock().unwrap_or_else(|e| e.into_inner());
        *slot = Some(res);
    }
}

impl Drop for DownloadFinishGuard {
    fn drop(&mut self) {
        {
            let mut slot = self.result_msg.lock().unwrap_or_else(|e| e.into_inner());
            if slot.is_none() {
                *slot = Some(Err(if thread::panicking() {
                    "Download thread crashed".to_string()
                } else {
                    "Download thread ended without a result".to_string()
                }));
            }
        }
        self.finished.store(true, Ordering::Release);
        if let Some(ctx) = &self.on_finish {
            ctx.request_repaint();
        }
    }
}

/// Everything the download thread needs; built by [`AiModelRuntimeManager::begin_download`].
pub struct DownloadJob {
    pub url: String,
    pub target: PathBuf,
    pub expected: ExpectedFile<'static>,
    pub downloaded_bytes: Arc<AtomicU64>,
    pub total_bytes: Arc<AtomicU64>,
    pub cancel_flag: Arc<AtomicBool>,
    pub finished: Arc<AtomicBool>,
    pub result_msg: Arc<Mutex<Option<Result<PathBuf, String>>>>,
    pub repaint: Option<egui::Context>,
}

/// The body of the download thread. The [`DownloadFinishGuard`] is created before anything
/// else runs, so even a panic inside `fetch` marks the task finished with an error.
/// Production passes [`model_download::download_verified`]; tests inject other functions.
pub fn run_download_job<F>(job: DownloadJob, fetch: F)
where
    F: FnOnce(&str, &Path, ExpectedFile<'static>, &DownloadProgress<'_>) -> Result<PathBuf, String>,
{
    let DownloadJob {
        url,
        target,
        expected,
        downloaded_bytes,
        total_bytes,
        cancel_flag,
        finished,
        result_msg,
        repaint,
    } = job;
    // Declared first so it is dropped last, even if anything below panics.
    let guard = DownloadFinishGuard {
        finished,
        result_msg,
        on_finish: repaint.clone(),
    };
    let on_chunk = || {
        if let Some(ctx) = &repaint {
            ctx.request_repaint();
        }
    };
    let progress = DownloadProgress {
        downloaded_bytes: &downloaded_bytes,
        total_bytes: &total_bytes,
        cancel_flag: &cancel_flag,
        on_chunk: &on_chunk,
    };
    let res = fetch(&url, &target, expected, &progress);
    guard.set_result(res);
}

/// How long `is_model_installed` answers from cache before touching the disk again.
const INSTALL_CHECK_TTL: Duration = Duration::from_secs(2);

/// Per-user model directory: `<local data dir>/ai-file-manager/models` (for example
/// `%LOCALAPPDATA%\ai-file-manager\models` on Windows). Falls back to
/// `<home>/.ai-file-manager/models`, and only then to a relative `models` directory.
pub fn default_models_dir() -> PathBuf {
    if let Some(dir) = dirs::data_local_dir() {
        return dir.join("ai-file-manager").join("models");
    }
    if let Some(home) = dirs::home_dir() {
        return home.join(".ai-file-manager").join("models");
    }
    PathBuf::from("models")
}

/// Download hub state. No model is executed: classification is rule-based until a local
/// inference runtime lands, so this only downloads and verifies pinned files.
pub struct AiModelRuntimeManager {
    pub models_dir: PathBuf,
    pub active_download: Option<DownloadTaskState>,
    pub status_banner: Option<String>,
    /// `is_model_installed` results per catalog id, so the UI does not stat files every frame.
    pub installed_cache: RefCell<HashMap<String, (Instant, bool)>>,
    /// Whether leftover temp files were already cleaned up once in this process.
    startup_cleanup_done: bool,
}

impl Default for AiModelRuntimeManager {
    /// Uses [`default_models_dir`]. Creates no directories and writes no files.
    fn default() -> Self {
        Self::new(default_models_dir())
    }
}

impl AiModelRuntimeManager {
    /// A hub that keeps model files in `models_dir`. Creates no directories.
    pub fn new(models_dir: PathBuf) -> Self {
        Self {
            models_dir,
            active_download: None,
            status_banner: None,
            installed_cache: RefCell::new(HashMap::new()),
            startup_cleanup_done: false,
        }
    }

    /// Path of a catalog file inside `models_dir`; rejects names that would escape it.
    ///
    /// Creates `models_dir` and canonicalizes it, so call it for actions (download), not
    /// every frame; the UI uses [`Self::is_model_installed`].
    pub fn model_file_path(&self, file_name: &str) -> Result<PathBuf, String> {
        fs::create_dir_all(&self.models_dir)
            .map_err(|e| format!("Cannot create {}: {}", self.models_dir.display(), e))?;
        model_download::safe_child_path(&self.models_dir, file_name)
    }

    /// Cheap, cached check used by the UI every frame. It does not create directories or
    /// canonicalize; it only `lstat`s `models_dir/<name>` at most every
    /// [`INSTALL_CHECK_TTL`]. A file counts as downloaded when it is a regular file with
    /// exactly the pinned size; its SHA-256 was checked while it was downloaded.
    pub fn is_model_installed(&self, spec: &DownloadableModelSpec) -> bool {
        if let Some((at, installed)) = self.installed_cache.borrow().get(spec.id) {
            if at.elapsed() < INSTALL_CHECK_TTL {
                return *installed;
            }
        }
        let installed = self.check_installed_on_disk(spec);
        self.installed_cache
            .borrow_mut()
            .insert(spec.id.to_string(), (Instant::now(), installed));
        installed
    }

    fn check_installed_on_disk(&self, spec: &DownloadableModelSpec) -> bool {
        let Ok(name) = model_download::normalize_file_name(spec.file_name) else {
            return false;
        };
        let Ok(meta) = fs::symlink_metadata(self.models_dir.join(name)) else {
            return false;
        };
        meta.file_type().is_file() && meta.len() == spec.expected_size
    }

    /// Forgets cached `is_model_installed` results (after a download, ...).
    pub fn invalidate_install_cache(&self) {
        self.installed_cache.borrow_mut().clear();
    }

    /// Deletes leftover `.aifm-dl-*.part` files (from a crash or power loss) in
    /// `models_dir`. Does nothing while this process has a download running.
    /// Returns the number of files deleted.
    pub fn cleanup_stale_downloads(&mut self) -> usize {
        if self.active_download.is_some() {
            return 0;
        }
        self.startup_cleanup_done = true;
        model_download::cleanup_stale_temp_files(&self.models_dir, model_download::STALE_TEMP_AGE)
            .unwrap_or(0)
    }

    /// Starts downloading a catalog model on a background thread.
    ///
    /// The file is only accepted if its size and SHA-256 match the pinned values.
    pub fn start_model_download(&mut self, spec: &DownloadableModelSpec, ctx: &egui::Context) {
        if self.active_download.is_some() {
            return;
        }
        self.cleanup_stale_downloads();
        let target = match self.model_file_path(spec.file_name) {
            Ok(p) => p,
            Err(err) => {
                self.status_banner = Some(format!("❌ {}", err));
                return;
            }
        };
        let job = self.begin_download(spec, target, Some(ctx.clone()));
        thread::spawn(move || run_download_job(job, model_download::download_verified));
    }

    /// Registers a new download task and returns the job for its thread.
    pub fn begin_download(
        &mut self,
        spec: &DownloadableModelSpec,
        target: PathBuf,
        repaint: Option<egui::Context>,
    ) -> DownloadJob {
        let downloaded_bytes = Arc::new(AtomicU64::new(0));
        let total_bytes = Arc::new(AtomicU64::new(0));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let result_msg = Arc::new(Mutex::new(None));

        self.active_download = Some(DownloadTaskState {
            model_id: spec.id.to_string(),
            file_name: spec.file_name.to_string(),
            downloaded_bytes: Arc::clone(&downloaded_bytes),
            total_bytes: Arc::clone(&total_bytes),
            cancel_flag: Arc::clone(&cancel_flag),
            finished: Arc::clone(&finished),
            result_msg: Arc::clone(&result_msg),
        });
        self.invalidate_install_cache();

        DownloadJob {
            url: spec.download_url.to_string(),
            target,
            expected: spec.expected_file(),
            downloaded_bytes,
            total_bytes,
            cancel_flag,
            finished,
            result_msg,
            repaint,
        }
    }

    /// Collects a finished download. A verified file is only reported; nothing is loaded
    /// or activated, because no local inference runtime exists yet.
    pub fn poll_download(&mut self, is_ko: bool) {
        let mut completed: Option<Result<PathBuf, String>> = None;
        if let Some(task) = &self.active_download {
            if task.finished.load(Ordering::Acquire) {
                let mut slot = task.result_msg.lock().unwrap_or_else(|e| e.into_inner());
                completed =
                    Some(slot.take().unwrap_or_else(|| {
                        Err("Download thread ended without a result".to_string())
                    }));
            }
        }
        let Some(res) = completed else {
            return;
        };
        self.active_download = None;
        self.invalidate_install_cache();
        self.status_banner = Some(match res {
            Ok(path) => {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let gguf = model_download::read_magic(&path)
                    .map(|m| &m == model_download::GGUF_MAGIC)
                    .unwrap_or(false);
                match (is_ko, gguf) {
                    (true, true) => {
                        format!("✅ 검증 완료: {} (크기·SHA-256 일치, GGUF 형식)", name)
                    }
                    (true, false) => {
                        format!("⚠ 검증 완료: {} (크기·SHA-256 일치, GGUF 형식 아님)", name)
                    }
                    (false, true) => {
                        format!("✅ Verified: {} (size and SHA-256 match, GGUF)", name)
                    }
                    (false, false) => {
                        format!("⚠ Verified: {} (size and SHA-256 match, not GGUF)", name)
                    }
                }
            }
            Err(err) => {
                if is_ko {
                    format!("❌ 모델 다운로드 실패 또는 취소됨: {}", err)
                } else {
                    format!("❌ Model download failed or cancelled: {}", err)
                }
            }
        });
    }

    /// Renders the model hub: no-model status, download progress and the pinned catalog.
    pub fn render_runtime_and_hub_ui(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        is_ko: bool,
    ) {
        if !self.startup_cleanup_done && self.active_download.is_none() {
            self.cleanup_stale_downloads();
        }
        self.poll_download(is_ko);

        // 1. Status: no model runs; classification uses rules.
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.colored_label(
                egui::Color32::from_rgb(250, 204, 21),
                if is_ko {
                    "● 설치된 모델 없음"
                } else {
                    "● No model installed"
                },
            );
            ui.small(if is_ko {
                "로컬 AI 실행 런타임이 아직 없습니다. 파일 분류는 규칙(이름 키워드·파일 종류·확장자)으로 동작합니다. 아래 파일은 받아서 크기와 SHA-256만 검증합니다."
            } else {
                "No local AI runtime yet. File classification uses rules (name keywords, file type, extension). Files below are only downloaded and checked for size and SHA-256."
            });
            ui.small(if is_ko {
                "예정: 기능을 켤 때 그 기능에 필요한 LFM3 모델(분류 d1-2B, 이미지 VL-2B, 스크립트 1.7B, 임베딩은 선택)과 llama-server 런타임만 받아 실행합니다. 앱에 모델은 들어 있지 않습니다."
            } else {
                "Planned: when you turn on a feature, the app downloads only the LFM3 model it needs (classification d1-2B, image VL-2B, script 1.7B, optional embedding) and the llama-server runtime. No model ships with the app."
            });
        });

        if let Some(banner) = &self.status_banner {
            ui.add_space(4.0);
            ui.colored_label(egui::Color32::from_rgb(56, 189, 248), banner);
        }

        // 2. Active download progress
        let mut cancel_clicked = false;
        if let Some(task) = &self.active_download {
            let dl = task.downloaded_bytes.load(Ordering::Relaxed);
            let tot = task.total_bytes.load(Ordering::Relaxed);
            let frac = if tot > 0 {
                (dl as f32 / tot as f32).clamp(0.0, 1.0)
            } else {
                0.5
            };
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.strong(format!("⬇ Downloading {} ...", task.file_name));
                    ui.label(format!(
                        "{:.2} MB / {:.2} MB",
                        dl as f64 / (1024.0 * 1024.0),
                        tot as f64 / (1024.0 * 1024.0)
                    ));
                    if ui
                        .small_button(if is_ko { "✖ 취소" } else { "✖ Cancel" })
                        .clicked()
                    {
                        cancel_clicked = true;
                    }
                });
                ui.add(egui::ProgressBar::new(frac).show_percentage().animate(true));
            });
            ctx.request_repaint_after(std::time::Duration::from_millis(80));
        }
        if cancel_clicked {
            if let Some(task) = &self.active_download {
                task.cancel_flag.store(true, Ordering::Relaxed);
            }
        }

        ui.add_space(6.0);
        ui.strong(if is_ko {
            "📦 다운로드 가능한 모델 파일 (고정 URL·크기·SHA-256 검증)"
        } else {
            "📦 Downloadable model files (pinned URL, size and SHA-256)"
        });
        ui.separator();

        // 3. Catalog cards
        let is_busy = self.active_download.is_some();
        egui::ScrollArea::vertical()
            .max_height(310.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for spec in catalog_lightweight_models() {
                    let installed = self.is_model_installed(&spec);
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(spec.name);
                            ui.small(format!("[{} · {}]", spec.format, spec.size_label));
                            ui.colored_label(
                                egui::Color32::from_rgb(168, 199, 250),
                                if is_ko {
                                    spec.tier_label_ko
                                } else {
                                    spec.tier_label_en
                                },
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.add_enabled_ui(!is_busy, |ui| {
                                        let label = match (installed, is_ko) {
                                            (true, true) => "🔄 다시 받기",
                                            (true, false) => "🔄 Redownload",
                                            (false, true) => "⬇ 다운로드",
                                            (false, false) => "⬇ Download",
                                        };
                                        if ui.button(label).clicked() {
                                            self.start_model_download(&spec, ctx);
                                        }
                                    });
                                    if installed {
                                        ui.colored_label(
                                            egui::Color32::from_rgb(52, 211, 153),
                                            if is_ko {
                                                "✔ 받음 (실행 런타임 없음)"
                                            } else {
                                                "✔ Downloaded (no runtime)"
                                            },
                                        );
                                    }
                                },
                            );
                        });
                        ui.small(if is_ko { spec.desc_ko } else { spec.desc_en });
                    });
                    ui.add_space(3.0);
                }
            });
    }
}
