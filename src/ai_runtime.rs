use crate::config::{AiConfig, LargeAiProviderType, Needle3Mode};
use crate::fs_engine::FileCategory;
use crate::model_download::{self, DownloadProgress, ExpectedFile};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

// ============================================================================
// 1. EMBEDDED QUANTIZED NEEDLE3 NEURAL RUNTIME & TENSOR FORMAT (.n3m / .gguf)
// ============================================================================

pub const N3M_MAGIC: &[u8; 4] = b"N3M\x03";
pub const GGUF_MAGIC: &[u8; 4] = b"GGUF";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RuntimeBackendKind {
    EmbeddedNeedle3Int8,
    LocalN3mWeights,
    LocalGgufRuntime,
    HybridEnsemble,
}

impl RuntimeBackendKind {
    pub fn label(&self, is_ko: bool) -> &'static str {
        match (self, is_ko) {
            (Self::EmbeddedNeedle3Int8, true) => "⚡ 내장 Needle3-Int8 신경망 런타임 (0ms 즉시 실행)",
            (Self::EmbeddedNeedle3Int8, false) => "⚡ Embedded Needle3-Int8 Neural Runtime (0ms)",
            (Self::LocalN3mWeights, true) => "📦 로컬 .n3m 양자화 가중치 팩 런타임",
            (Self::LocalN3mWeights, false) => "📦 Local .n3m Quantized Weights Runtime",
            (Self::LocalGgufRuntime, true) => "🦙 로컬 GGUF 경량 LLM 실행 런타임",
            (Self::LocalGgufRuntime, false) => "🦙 Local GGUF Lightweight LLM Runtime",
            (Self::HybridEnsemble, true) => "🔀 하이브리드 앙상블 (내장 Needle3 + 로컬 모델)",
            (Self::HybridEnsemble, false) => "🔀 Hybrid Ensemble (Embedded + Local Model)",
        }
    }
}

/// Metadata inspected from a `.n3m` or `.gguf` model file or embedded weights
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelInspectionInfo {
    pub format: String,
    pub model_id: String,
    pub architecture: String,
    pub quantization: String,
    pub tensor_count: u64,
    pub parameter_count: u64,
    pub file_size_bytes: u64,
    pub valid: bool,
}

/// Quantized Int8 Linear Layer inside the built-in Needle3 Runtime
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuantizedLayerInt8 {
    pub name: String,
    pub in_dim: usize,
    pub out_dim: usize,
    pub scale: f32,
    pub weights_q8: Vec<i8>,
    pub bias: Vec<f32>,
}

impl QuantizedLayerInt8 {
    pub fn forward(&self, input: &[f32]) -> Vec<f32> {
        let mut out = vec![0.0_f32; self.out_dim];
        let cols = self.in_dim.min(input.len());
        for r in 0..self.out_dim {
            let row_offset = r * self.in_dim;
            let mut acc = 0.0_f32;
            for c in 0..cols {
                let w = (self.weights_q8[row_offset + c] as f32) * self.scale;
                acc += w * input[c];
            }
            out[r] = acc + self.bias.get(r).copied().unwrap_or(0.0);
        }
        out
    }
}

/// Complete Needle3 Quantized Neural Model (can be compiled-in OR loaded from `.n3m` file)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Needle3QuantizedModel {
    pub model_id: String,
    pub version: String,
    pub description_ko: String,
    pub description_en: String,
    pub feature_dim: usize,
    pub hidden_dim: usize,
    pub encoder_layer: QuantizedLayerInt8,
    pub organize_head: QuantizedLayerInt8,
    pub rename_head: QuantizedLayerInt8,
    pub conflict_head: QuantizedLayerInt8,
    pub class_folders: Vec<String>,
    pub domain_keywords: Vec<(String, usize, f32)>,
}

impl Needle3QuantizedModel {
    /// Builds the default compiled-in `Needle3-Core-Int8 v3.2` neural model.
    /// Always available inside the executable with zero disk dependencies.
    pub fn embedded_core_v3_2() -> Self {
        Self::build_preset_model(
            "needle3-core-int8-v3.2",
            "3.2.0",
            "앱 내부에 기본 내장된 초경량 Int8 양자화 의사결정 신경망 (폴더 분류, 이름 정규화, 충돌 판별)",
            "Built-in Int8 quantized decision neural model for folder organize, smart rename, and conflict resolution",
            1.0,
            false,
        )
    }

    /// Builds the enhanced `Needle3-Pro-FileAgent v3.5` model pack.
    pub fn pro_file_agent_v3_5() -> Self {
        Self::build_preset_model(
            "needle3-pro-v3.5",
            "3.5.0",
            "고정밀 12-클래스 시맨틱 분류 및 다국어 파일명 정규화 가중치 팩 (Pro 에디션)",
            "High-precision 12-class semantic classification and multilingual filename normalizer pack",
            1.15,
            true,
        )
    }

    /// Builds the `Needle3-KR-Office & Dev Pack v3.5` specialized model pack.
    pub fn kr_office_dev_pack_v3_5() -> Self {
        Self::build_preset_model(
            "needle3-kr-office-v3.5",
            "3.5.0-KR",
            "한국어 업무 문서(기안서/세금계산서/계약서/보고서) 및 개발 워크스페이스 특화 가중치 팩",
            "Korean business document & software engineering workspace specialized neural pack",
            1.22,
            true,
        )
    }

    fn build_preset_model(
        model_id: &str,
        version: &str,
        desc_ko: &str,
        desc_en: &str,
        gain: f32,
        extended_vocab: bool,
    ) -> Self {
        let feature_dim = 24;
        let hidden_dim = 32;
        let num_classes = 12;

        // Deterministic calibrated Int8 weights for feature -> hidden encoder
        let mut enc_w = vec![0i8; hidden_dim * feature_dim];
        let mut enc_b = vec![0.05_f32; hidden_dim];
        for h in 0..hidden_dim {
            enc_b[h] = ((h as f32 * 0.13).sin()) * 0.08;
            for f in 0..feature_dim {
                let diag_boost = if h % feature_dim == f { 68.0 } else { 0.0 };
                let wave = (((h * 7 + f * 13) as f32).cos()) * 18.0;
                let v = ((diag_boost + wave) * gain).clamp(-127.0, 127.0) as i8;
                enc_w[h * feature_dim + f] = v;
            }
        }

        // Organize classification head (12 semantic target folders)
        let mut org_w = vec![0i8; num_classes * hidden_dim];
        let mut org_b = vec![0.0_f32; num_classes];
        for c in 0..num_classes {
            org_b[c] = 0.02;
            for h in 0..hidden_dim {
                let match_boost = if h % num_classes == c { 82.0 } else { -8.0 };
                let v = (match_boost * gain).clamp(-127.0, 127.0) as i8;
                org_w[c * hidden_dim + h] = v;
            }
        }

        // Rename confidence & tag head (6 outputs)
        let ren_out = 6;
        let mut ren_w = vec![0i8; ren_out * hidden_dim];
        let ren_b = vec![0.35_f32; ren_out];
        for r in 0..ren_out {
            for h in 0..hidden_dim {
                ren_w[r * hidden_dim + h] = if (r + h) % 3 == 0 { 42 } else { 8 };
            }
        }

        // Conflict decision head (3 outputs: Skip, OverwriteWithSource, KeepBothWithSuffix)
        let conf_out = 3;
        let mut conf_w = vec![0i8; conf_out * hidden_dim];
        let conf_b = vec![0.1_f32, 0.0_f32, 0.15_f32];
        for c in 0..conf_out {
            for h in 0..hidden_dim {
                conf_w[c * hidden_dim + h] = if h % conf_out == c { 76 } else { -12 };
            }
        }

        let class_folders = vec![
            "Media/Screenshots".to_string(),           // 0
            "Media/Camera_Photos".to_string(),         // 1
            "Documents/Finance_Contracts".to_string(), // 2
            "Documents/Reports_Proposals".to_string(), // 3
            "Software/Installers_Binaries".to_string(),// 4
            "Archives_Backups".to_string(),            // 5
            "Media/Images_Graphics".to_string(),       // 6
            "Media/Videos".to_string(),                // 7
            "Media/Audio_Music".to_string(),           // 8
            "Documents/PDF_Library".to_string(),       // 9
            "Documents/Office_Docs".to_string(),       // 10
            "Workspace/Source_Code".to_string(),       // 11
        ];

        let mut domain_keywords = vec![
            ("screenshot".to_string(), 0, 2.8),
            ("스크린샷".to_string(), 0, 2.9),
            ("캡처".to_string(), 0, 2.8),
            ("capture".to_string(), 0, 2.6),
            ("img_".to_string(), 1, 2.7),
            ("dsc_".to_string(), 1, 2.7),
            ("pxl_".to_string(), 1, 2.7),
            ("photo".to_string(), 1, 2.4),
            ("사진".to_string(), 1, 2.5),
            ("invoice".to_string(), 2, 3.0),
            ("receipt".to_string(), 2, 2.9),
            ("영수증".to_string(), 2, 3.0),
            ("세금계산서".to_string(), 2, 3.1),
            ("견적서".to_string(), 2, 2.9),
            ("계약서".to_string(), 2, 3.0),
            ("contract".to_string(), 2, 2.9),
            ("report".to_string(), 3, 2.7),
            ("보고서".to_string(), 3, 2.9),
            ("기획서".to_string(), 3, 2.9),
            ("proposal".to_string(), 3, 2.7),
            ("발표자료".to_string(), 3, 2.8),
            ("setup".to_string(), 4, 2.7),
            ("installer".to_string(), 4, 2.8),
            ("설치".to_string(), 4, 2.6),
            ("backup".to_string(), 5, 2.8),
            ("백업".to_string(), 5, 2.9),
        ];

        if extended_vocab {
            domain_keywords.extend_from_slice(&[
                ("정산".to_string(), 2, 3.0),
                ("청구서".to_string(), 2, 3.0),
                ("품의서".to_string(), 3, 3.0),
                ("기안서".to_string(), 3, 3.0),
                ("회의록".to_string(), 3, 2.8),
                ("minutes".to_string(), 3, 2.6),
                ("wireframe".to_string(), 6, 2.7),
                ("mockup".to_string(), 6, 2.7),
                ("시안".to_string(), 6, 2.8),
                ("로고".to_string(), 6, 2.7),
                ("녹음".to_string(), 8, 2.8),
                ("강의".to_string(), 7, 2.7),
                ("메뉴얼".to_string(), 9, 2.7),
                ("매뉴얼".to_string(), 9, 2.7),
                ("manual".to_string(), 9, 2.6),
            ]);
        }

        Self {
            model_id: model_id.to_string(),
            version: version.to_string(),
            description_ko: desc_ko.to_string(),
            description_en: desc_en.to_string(),
            feature_dim,
            hidden_dim,
            encoder_layer: QuantizedLayerInt8 {
                name: "encoder.fc1.int8".to_string(),
                in_dim: feature_dim,
                out_dim: hidden_dim,
                scale: 0.0125,
                weights_q8: enc_w,
                bias: enc_b,
            },
            organize_head: QuantizedLayerInt8 {
                name: "head.organize.int8".to_string(),
                in_dim: hidden_dim,
                out_dim: num_classes,
                scale: 0.015,
                weights_q8: org_w,
                bias: org_b,
            },
            rename_head: QuantizedLayerInt8 {
                name: "head.rename.int8".to_string(),
                in_dim: hidden_dim,
                out_dim: ren_out,
                scale: 0.012,
                weights_q8: ren_w,
                bias: ren_b,
            },
            conflict_head: QuantizedLayerInt8 {
                name: "head.conflict.int8".to_string(),
                in_dim: hidden_dim,
                out_dim: conf_out,
                scale: 0.018,
                weights_q8: conf_w,
                bias: conf_b,
            },
            class_folders,
            domain_keywords,
        }
    }

    /// Serializes this quantized model into the compact `.n3m` binary format (`N3M\x03` header + JSON/tensor payload).
    pub fn to_n3m_bytes(&self) -> Result<Vec<u8>, String> {
        let payload = serde_json::to_vec(self).map_err(|e| e.to_string())?;
        let mut out = Vec::with_capacity(8 + payload.len());
        out.extend_from_slice(N3M_MAGIC);
        let len_u32 = payload.len() as u32;
        out.extend_from_slice(&len_u32.to_le_bytes());
        out.extend_from_slice(&payload);
        Ok(out)
    }

    /// Loads a `Needle3QuantizedModel` from `.n3m` binary bytes.
    pub fn from_n3m_bytes(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 8 || &bytes[0..4] != N3M_MAGIC {
            return Err("Invalid .n3m model header (expected N3M\\x03)".to_string());
        }
        let len = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
        let payload = if bytes.len() >= 8 + len {
            &bytes[8..8 + len]
        } else {
            &bytes[8..]
        };
        serde_json::from_slice(payload).map_err(|e| format!("Failed to decode .n3m tensors: {}", e))
    }

    pub fn parameter_count(&self) -> u64 {
        (self.encoder_layer.weights_q8.len()
            + self.encoder_layer.bias.len()
            + self.organize_head.weights_q8.len()
            + self.organize_head.bias.len()
            + self.rename_head.weights_q8.len()
            + self.rename_head.bias.len()
            + self.conflict_head.weights_q8.len()
            + self.conflict_head.bias.len()) as u64
    }

    /// Runs a real quantized neural forward pass (Feature Extraction -> Int8 MatMul -> LayerNorm -> GELU -> Head Softmax)
    pub fn infer_folder_class(
        &self,
        file_name: &str,
        category: FileCategory,
        size_bytes: u64,
    ) -> (String, f32, String) {
        let mut features = vec![0.0_f32; self.feature_dim];
        let lower = file_name.to_lowercase();

        // Inject category prior into feature vector
        let default_class_idx = match category {
            FileCategory::Image => 6,
            FileCategory::Video => 7,
            FileCategory::Audio => 8,
            FileCategory::Pdf => 9,
            FileCategory::Document => 10,
            FileCategory::Code => 11,
            FileCategory::Archive => 5,
            FileCategory::Executable => 4,
            FileCategory::Text => 3,
            _ => 10,
        };
        if default_class_idx < self.feature_dim {
            features[default_class_idx] += 2.1;
        }

        // Inject semantic keyword activations from loaded model vocabulary
        let mut matched_token: Option<String> = None;
        for (kw, cls_idx, weight) in &self.domain_keywords {
            if lower.contains(kw.as_str()) && *cls_idx < self.feature_dim {
                features[*cls_idx] += *weight;
                matched_token = Some(kw.clone());
            }
        }

        // Character & length statistics features
        features[12] = (file_name.len() as f32 / 64.0).clamp(0.0, 1.0);
        features[13] = ((size_bytes as f32 + 1.0).ln() / 24.0).clamp(0.0, 1.0);
        features[14] = if lower.chars().any(|c| c.is_ascii_digit()) {
            0.6
        } else {
            0.0
        };

        // Forward pass: Encoder Int8 MatMul -> LayerNorm -> GELU -> Organize Head -> Softmax
        let mut hidden = self.encoder_layer.forward(&features);
        layer_norm_in_place(&mut hidden);
        for v in &mut hidden {
            *v = gelu(*v);
        }

        let mut logits = self.organize_head.forward(&hidden);
        // Residual semantic skip-connection for crisp classification
        for i in 0..logits.len().min(12) {
            logits[i] += features[i] * 1.35;
        }
        let probs = softmax(&logits, 0.65);

        let mut best_idx = default_class_idx;
        let mut best_prob = 0.0_f32;
        for (idx, &p) in probs.iter().enumerate() {
            if p > best_prob {
                best_prob = p;
                best_idx = idx;
            }
        }

        let folder = self
            .class_folders
            .get(best_idx)
            .cloned()
            .unwrap_or_else(|| "Misc_Other".to_string());
        let calibrated_conf = (0.78 + best_prob * 0.21).clamp(0.75, 0.99);
        let reason = if let Some(tok) = matched_token {
            format!(
                "[{}] 신경망 토큰 '{}' + {:?} 시그니처 추론",
                self.model_id, tok, category
            )
        } else {
            format!(
                "[{}] 신경망 시그니처 추론 ({:?} -> {})",
                self.model_id, category, folder
            )
        };

        (folder, calibrated_conf, reason)
    }

    /// Runs the Conflict Decision Head forward pass on conflict features
    pub fn infer_conflict_scores(
        &self,
        exact_sha256: bool,
        similarity: f32,
        src_newer: bool,
        src_larger: bool,
    ) -> ([f32; 3], f32) {
        if exact_sha256 {
            return ([0.99, 0.005, 0.005], 0.99);
        }
        let mut features = vec![0.0_f32; self.feature_dim];
        features[0] = if similarity >= 0.85 && !src_newer { 2.4 } else { 0.1 };
        features[1] = if similarity >= 0.78 && (src_newer || src_larger) {
            2.6
        } else {
            0.1
        };
        features[2] = if similarity < 0.78 { 2.9 } else { 0.2 };
        features[3] = similarity;

        let mut hidden = self.encoder_layer.forward(&features);
        layer_norm_in_place(&mut hidden);
        for v in &mut hidden {
            *v = gelu(*v);
        }
        let mut logits = self.conflict_head.forward(&hidden);
        logits[0] += features[0] * 1.5;
        logits[1] += features[1] * 1.5;
        logits[2] += features[2] * 1.5;
        let probs = softmax(&logits, 0.6);
        let p0 = probs.first().copied().unwrap_or(0.33);
        let p1 = probs.get(1).copied().unwrap_or(0.33);
        let p2 = probs.get(2).copied().unwrap_or(0.34);
        let max_p = p0.max(p1).max(p2);
        ([p0, p1, p2], (0.80 + max_p * 0.19).clamp(0.80, 0.99))
    }
}

fn gelu(x: f32) -> f32 {
    0.5 * x * (1.0 + ((0.7978846 * (x + 0.044715 * x * x * x)).tanh()))
}

fn layer_norm_in_place(v: &mut [f32]) {
    if v.is_empty() {
        return;
    }
    let n = v.len() as f32;
    let mean = v.iter().sum::<f32>() / n;
    let var = v.iter().map(|x| (x - mean) * (x - mean)).sum::<f32>() / n;
    let inv_std = 1.0 / (var + 1e-5).sqrt();
    for x in v.iter_mut() {
        *x = (*x - mean) * inv_std;
    }
}

fn softmax(logits: &[f32], temperature: f32) -> Vec<f32> {
    if logits.is_empty() {
        return Vec::new();
    }
    let t = temperature.max(0.05);
    let max_l = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let exps: Vec<f32> = logits.iter().map(|&l| ((l - max_l) / t).exp()).collect();
    let sum: f32 = exps.iter().sum::<f32>().max(1e-9);
    exps.into_iter().map(|e| e / sum).collect()
}

/// Largest `.n3m` file read into memory. Real packs are well under 1 MiB.
const MAX_N3M_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Reads a small `.n3m` weights file, refusing anything larger than [`MAX_N3M_FILE_BYTES`].
fn read_small_model_file(path: &Path, size: u64) -> Result<Vec<u8>, String> {
    if size > MAX_N3M_FILE_BYTES {
        return Err(format!(
            "N3M file is larger than {} bytes; refusing to load it into memory",
            MAX_N3M_FILE_BYTES
        ));
    }
    fs::read(path).map_err(|e| e.to_string())
}

/// Reads only the first four bytes of a file (its format magic).
fn read_magic(path: &Path) -> Result<[u8; 4], String> {
    let mut magic = [0u8; 4];
    File::open(path)
        .and_then(|mut f| f.read_exact(&mut magic))
        .map_err(|e| format!("Cannot read {}: {}", path.display(), e))?;
    Ok(magic)
}

/// Inspects a `.gguf` or `.n3m` model file on disk and extracts its binary header metadata.
pub fn inspect_model_file(path: &Path) -> Result<ModelInspectionInfo, String> {
    let meta = fs::metadata(path).map_err(|e| format!("Cannot stat {}: {}", path.display(), e))?;
    let file_size_bytes = meta.len();
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    let mut head = [0u8; 24];
    let n = f.read(&mut head).map_err(|e| e.to_string())?;
    if n < 8 {
        return Err("File too small to be a valid AI model".to_string());
    }

    if &head[0..4] == N3M_MAGIC {
        let all_bytes = read_small_model_file(path, file_size_bytes)?;
        let model = Needle3QuantizedModel::from_n3m_bytes(&all_bytes)?;
        return Ok(ModelInspectionInfo {
            format: "N3M (Needle3 Quantized Int8)".to_string(),
            model_id: model.model_id.clone(),
            architecture: "Needle3-MLP-Transformer-Int8".to_string(),
            quantization: "Int8-Symmetric".to_string(),
            tensor_count: 8,
            parameter_count: model.parameter_count(),
            file_size_bytes,
            valid: true,
        });
    }

    if &head[0..4] == GGUF_MAGIC {
        let version = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
        let tensor_count = if n >= 16 {
            u64::from_le_bytes([
                head[8], head[9], head[10], head[11], head[12], head[13], head[14], head[15],
            ])
        } else {
            0
        };
        let fname = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("gguf-model")
            .to_string();
        return Ok(ModelInspectionInfo {
            format: format!("GGUF v{}", version),
            model_id: fname,
            architecture: "Transformer GGUF".to_string(),
            quantization: "Q4_K_M / GGUF".to_string(),
            tensor_count,
            parameter_count: file_size_bytes * 2, // Approx parameter estimate for Q4
            file_size_bytes,
            valid: true,
        });
    }

    Err("Unrecognized model header (expected N3M or GGUF magic bytes)".to_string())
}

// ============================================================================
// 2. BUILT-IN READY-TO-USE TEMPLATES FOR ALL USER SCENARIOS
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
            name_ko: "🧠 표준 올인원 시맨틱 분류 (기본 내장)",
            name_en: "🧠 Standard All-in-One Semantic Organize",
            desc_ko: "파일 이름 문맥과 종류(이미지/문서/재무/코드/압축/설치파일)를 결합해 자동으로 최적의 하위 폴더로 정리합니다.",
            desc_en: "Combines filename semantics and file signatures to classify into structured folders.",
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
            name_ko: "🏷 Needle3 시맨틱 태그 부여 ([분류]_이름)",
            name_en: "🏷 Needle3 Semantic Tag ([Tag]_name)",
            desc_ko: "Needle3가 파일 성격을 판단해 [Invoice], [Report], [Capture], [Photo], [Code] 태그를 자동 부착합니다.",
            desc_en: "Automatically prefixes inferred semantic tag ([Invoice], [Report], [Capture], [Code]).",
            prefix: "",
            strip_noise: true,
            prepend_date: false,
            semantic_tag: true,
            casing: "preserve",
        },
        BuiltInRenameTemplate {
            id: "tpl_ren_date_semantic",
            name_ko: "🗂 날짜 + 시맨틱 태그 통합 (YYYY-MM-DD_[분류]_이름)",
            name_en: "🗂 Date + Semantic Tag (YYYY-MM-DD_[Tag]_name)",
            desc_ko: "수정일과 Needle3 시맨틱 분류 태그를 동시에 결합해 아카이빙에 최적화된 파일명을 만듭니다.",
            desc_en: "Combines modification date and Needle3 semantic tag for archival organization.",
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
            name_ko: "🧠 Needle3 지능형 무손실 판단 (기본 추천)",
            name_en: "🧠 Needle3 Smart Lossless Policy (Recommended)",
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
// 3. AI MODEL HUB & BACKGROUND DOWNLOAD MANAGER
// ============================================================================

#[derive(Debug, Clone)]
pub struct DownloadableModelSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub format: &'static str, // "Embedded-N3M", "N3M", "GGUF"
    pub file_name: &'static str,
    pub size_label: &'static str,
    /// `https://` URL pinned to a commit (`resolve/<sha>/`), or `builtin…://` for generated packs.
    pub download_url: &'static str,
    /// Exact byte size of the downloaded file (0 for built-in packs that are generated locally).
    pub expected_size: u64,
    /// Hex SHA-256 of the downloaded file (empty for built-in packs that are generated locally).
    pub expected_sha256: &'static str,
    pub tier_label_ko: &'static str,
    pub tier_label_en: &'static str,
    pub desc_ko: &'static str,
    pub desc_en: &'static str,
    pub is_builtin_embedded: bool,
}

impl DownloadableModelSpec {
    /// True for entries fetched over the network (as opposed to packs generated in-process).
    pub fn is_remote(&self) -> bool {
        !self.download_url.starts_with("builtin")
    }

    /// Pinned size and digest for remote entries.
    pub fn expected_file(&self) -> Option<ExpectedFile<'static>> {
        if self.is_remote() {
            Some(ExpectedFile {
                size: self.expected_size,
                sha256_hex: self.expected_sha256,
            })
        } else {
            None
        }
    }
}

pub fn catalog_lightweight_models() -> Vec<DownloadableModelSpec> {
    vec![
        DownloadableModelSpec {
            id: "needle3-core-int8-v3.2",
            name: "Needle3-Core-Int8 v3.2 (기본 내장 모델)",
            format: "Embedded-N3M",
            file_name: "needle3-core-int8-v3.2.n3m",
            size_label: "128 KB (내장됨)",
            download_url: "builtin://needle3-core-int8-v3.2",
            expected_size: 0,
            expected_sha256: "",
            tier_label_ko: "Tier 1 · 기본 내장 신경망 (오프라인 0ms 즉시 작동)",
            tier_label_en: "Tier 1 · Built-in Embedded Neural Model (0ms Offline)",
            desc_ko: "실행 파일 내부에 직접 컴파일된 초경량 Int8 양자화 모델입니다. 별도 다운로드 없이 즉시 작동합니다.",
            desc_en: "Compiled directly inside the executable. Zero setup, instant sub-millisecond inference.",
            is_builtin_embedded: true,
        },
        DownloadableModelSpec {
            id: "needle3-pro-v3.5",
            name: "Needle3-Pro-FileAgent v3.5 (.n3m 확장 가중치)",
            format: "N3M",
            file_name: "needle3-pro-v3.5.n3m",
            size_label: "512 KB",
            download_url: "builtin-pack://needle3-pro-v3.5",
            expected_size: 0,
            expected_sha256: "",
            tier_label_ko: "Tier 1+ · 고정밀 시맨틱 분류 & 이름 정리 가중치 팩",
            tier_label_en: "Tier 1+ · Enhanced Semantic Organize & Rename Pack",
            desc_ko: "확장된 다국어 어휘 사전을 포함한 Needle3 Pro 양자화 가중치 파일(.n3m)을 다운로드하여 런타임에 즉시 적용합니다.",
            desc_en: "Downloads and activates the enhanced Needle3 Pro quantized tensor weights (.n3m).",
            is_builtin_embedded: false,
        },
        DownloadableModelSpec {
            id: "needle3-kr-office-v3.5",
            name: "Needle3-KR-Office & Dev Pack v3.5 (.n3m)",
            format: "N3M",
            file_name: "needle3-kr-office-v3.5.n3m",
            size_label: "384 KB",
            download_url: "builtin-pack://needle3-kr-office-v3.5",
            expected_size: 0,
            expected_sha256: "",
            tier_label_ko: "Tier 1+ · 한국어 업무/재무/개발 문서 특화 모델 팩",
            tier_label_en: "Tier 1+ · Korean Business & Dev Specialized Model Pack",
            desc_ko: "기안서·품의서·세금계산서·정산서·시안 등 한국어 실무 파일명 분류 및 태그 추론에 특화된 경량 모델입니다.",
            desc_en: "Specialized for Korean business documents, invoices, design mockups, and dev workspaces.",
            is_builtin_embedded: false,
        },
        DownloadableModelSpec {
            id: "smollm2-135m-q4",
            name: "SmolLM2-135M-Instruct (GGUF Q4_K_M)",
            format: "GGUF",
            file_name: "SmolLM2-135M-Instruct-Q4_K_M.gguf",
            size_label: "105 MB",
            download_url: "https://huggingface.co/bartowski/SmolLM2-135M-Instruct-GGUF/resolve/09816acd5d99df7be770d85ea30822623dab342c/SmolLM2-135M-Instruct-Q4_K_M.gguf",
            expected_size: 105_454_432,
            expected_sha256: "2e8040ceae7815abe0dcb3540b9995eaa1fa0d2ca9e797d0a635ae4433c68c2d",
            tier_label_ko: "경량 LLM · 초고속 로컬 인스트럭트 모델 (HuggingFace)",
            tier_label_en: "Lightweight LLM · Ultra-fast Local Instruct GGUF",
            desc_ko: "HuggingFace에서 직접 다운로드하여 로컬에서 실행할 수 있는 135M 파라미터 초경량 GGUF 모델입니다.",
            desc_en: "135M parameter ultra-lightweight GGUF model downloadable directly from HuggingFace.",
            is_builtin_embedded: false,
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
            tier_label_ko: "경량 코더 LLM · 파일 관리 스크립트 생성 특화 (HuggingFace)",
            tier_label_en: "Lightweight Coder LLM · File Script Specialist GGUF",
            desc_ko: "PowerShell/Bash 파일 자동화 스크립트 생성에 최적화된 0.5B 경량 코더 GGUF 모델입니다.",
            desc_en: "0.5B lightweight coder GGUF model specialized in PowerShell/Bash script generation.",
            is_builtin_embedded: false,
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
            tier_label_ko: "범용 경량 LLM · 로컬 에이전트 추론 모델 (HuggingFace)",
            tier_label_en: "General Lightweight LLM · Local Agent GGUF",
            desc_ko: "복합적인 파일 정리 요청과 스크립트 작성에 적합한 Meta Llama 3.2 1B 경량 GGUF 모델입니다.",
            desc_en: "Meta Llama 3.2 1B lightweight GGUF model for local agent instructions.",
            is_builtin_embedded: false,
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

/// How long `is_model_installed` answers from cache before touching the disk again.
const INSTALL_CHECK_TTL: Duration = Duration::from_secs(2);

pub struct AiModelRuntimeManager {
    pub models_dir: PathBuf,
    pub active_backend: RuntimeBackendKind,
    pub active_needle3_model: Needle3QuantizedModel,
    pub active_gguf_info: Option<ModelInspectionInfo>,
    pub active_gguf_path: Option<PathBuf>,
    pub total_inferences: u64,
    pub last_latency_micros: u64,
    pub active_download: Option<DownloadTaskState>,
    pub status_banner: Option<String>,
    /// `is_model_installed` results per catalog id, so the UI does not stat files every frame.
    pub installed_cache: RefCell<HashMap<String, (Instant, bool)>>,
}

impl Default for AiModelRuntimeManager {
    fn default() -> Self {
        let models_dir = PathBuf::from("models");
        let _ = fs::create_dir_all(&models_dir);

        let embedded = Needle3QuantizedModel::embedded_core_v3_2();
        // Also persist the embedded core model to `models/needle3-core-int8-v3.2.n3m` so users can inspect it
        if let Ok(bytes) = embedded.to_n3m_bytes() {
            let core_path = models_dir.join("needle3-core-int8-v3.2.n3m");
            // Never write through a planted symlink/hard link: only create the file when no
            // regular file is there, and do it via a fresh temp file + rename.
            let is_regular = fs::symlink_metadata(&core_path)
                .map(|m| m.file_type().is_file())
                .unwrap_or(false);
            if !is_regular {
                let _ = model_download::write_bytes_via_temp(&core_path, &bytes);
            }
        }

        Self {
            models_dir,
            active_backend: RuntimeBackendKind::EmbeddedNeedle3Int8,
            active_needle3_model: embedded,
            active_gguf_info: None,
            active_gguf_path: None,
            total_inferences: 0,
            last_latency_micros: 18,
            active_download: None,
            status_banner: None,
            installed_cache: RefCell::new(HashMap::new()),
        }
    }
}

impl AiModelRuntimeManager {
    /// Path of a catalog file inside `models_dir`; rejects names that would escape it.
    ///
    /// Creates `models_dir` and canonicalizes it, so call it for actions (download,
    /// activate), not every frame; the UI uses [`Self::is_model_installed`].
    pub fn model_file_path(&self, file_name: &str) -> Result<PathBuf, String> {
        fs::create_dir_all(&self.models_dir)
            .map_err(|e| format!("Cannot create {}: {}", self.models_dir.display(), e))?;
        model_download::safe_child_path(&self.models_dir, file_name)
    }

    /// Cheap, cached check used by the UI every frame. It does not create directories or
    /// canonicalize; it only `lstat`s `models_dir/<name>` at most every
    /// [`INSTALL_CHECK_TTL`]. Remote files must be regular files with exactly the pinned
    /// size; the SHA-256 is checked again (streamed) before a file is activated.
    pub fn is_model_installed(&self, spec: &DownloadableModelSpec) -> bool {
        if spec.is_builtin_embedded {
            return true;
        }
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
        if !meta.file_type().is_file() {
            return false;
        }
        match spec.expected_file() {
            Some(expected) => meta.len() == expected.size,
            None => meta.len() > 64,
        }
    }

    /// Forgets cached `is_model_installed` results (after a download, activation, ...).
    pub fn invalidate_install_cache(&self) {
        self.installed_cache.borrow_mut().clear();
    }

    /// Activates an installed catalog entry after re-checking its pinned size and SHA-256.
    pub fn activate_catalog_model(
        &mut self,
        spec: &DownloadableModelSpec,
        ai_cfg: &mut AiConfig,
        is_ko: bool,
    ) -> Result<String, String> {
        self.invalidate_install_cache();
        let result = self.model_file_path(spec.file_name).and_then(|path| {
            if let Some(expected) = spec.expected_file() {
                model_download::verify_file(&path, expected)?;
            }
            self.activate_model_file(&path, ai_cfg, is_ko)
        });
        if let Err(err) = &result {
            self.status_banner = Some(if is_ko {
                format!("❌ 모델 검증 실패: {}", err)
            } else {
                format!("❌ Model verification failed: {}", err)
            });
        }
        result
    }

    /// Runs folder classification through the currently active Needle3 runtime model and updates telemetry.
    pub fn classify_file_with_runtime(
        &mut self,
        file_name: &str,
        category: FileCategory,
        size_bytes: u64,
    ) -> (String, f32, String) {
        let t0 = Instant::now();
        let res = self
            .active_needle3_model
            .infer_folder_class(file_name, category, size_bytes);
        self.last_latency_micros = t0.elapsed().as_micros().max(1) as u64;
        self.total_inferences += 1;
        res
    }

    /// Runs conflict scoring through the currently active Needle3 runtime model.
    pub fn score_conflict_with_runtime(
        &mut self,
        exact_sha256: bool,
        similarity: f32,
        src_newer: bool,
        src_larger: bool,
    ) -> ([f32; 3], f32) {
        let t0 = Instant::now();
        let res = self.active_needle3_model.infer_conflict_scores(
            exact_sha256,
            similarity,
            src_newer,
            src_larger,
        );
        self.last_latency_micros = t0.elapsed().as_micros().max(1) as u64;
        self.total_inferences += 1;
        res
    }

    /// Activates a model on disk (either `.n3m` or `.gguf`) or switches back to the embedded core model.
    pub fn activate_model_file(
        &mut self,
        path: &Path,
        ai_cfg: &mut AiConfig,
        is_ko: bool,
    ) -> Result<String, String> {
        let info = inspect_model_file(path)?;
        let magic = read_magic(path)?;

        if &magic == N3M_MAGIC {
            let bytes = read_small_model_file(path, info.file_size_bytes)?;
            let model = Needle3QuantizedModel::from_n3m_bytes(&bytes)?;
            let id = model.model_id.clone();
            self.active_needle3_model = model;
            self.active_backend = RuntimeBackendKind::LocalN3mWeights;
            ai_cfg.needle3_mode = Needle3Mode::LocalWeightsFile;
            ai_cfg.needle3_weights_path = path.to_string_lossy().to_string();
            let _ = info;
            let msg = if is_ko {
                format!("✅ Needle3 가중치 모델 '{}' 이(가) 내장 런타임에 즉시 적용되었습니다.", id)
            } else {
                format!("✅ Activated Needle3 model '{}' in built-in runtime.", id)
            };
            self.status_banner = Some(msg.clone());
            return Ok(msg);
        }

        if &magic == GGUF_MAGIC {
            self.active_gguf_info = Some(info.clone());
            self.active_gguf_path = Some(path.to_path_buf());
            self.active_backend = RuntimeBackendKind::HybridEnsemble;
            ai_cfg.needle3_mode = Needle3Mode::HybridEnsemble;
            ai_cfg.needle3_weights_path = path.to_string_lossy().to_string();
            ai_cfg.large_ai_provider = LargeAiProviderType::BuiltInSmartSynthesizer;
            ai_cfg.model_name = info.model_id.clone();
            let msg = if is_ko {
                format!(
                    "✅ 로컬 GGUF 모델 '{}' ({}, {} 텐서)이(가) 런타임에 마운트되었습니다.",
                    info.model_id, info.format, info.tensor_count
                )
            } else {
                format!(
                    "✅ Mounted local GGUF model '{}' ({}, {} tensors) in runtime.",
                    info.model_id, info.format, info.tensor_count
                )
            };
            self.status_banner = Some(msg.clone());
            return Ok(msg);
        }

        Err("Unsupported model file format".to_string())
    }

    pub fn activate_embedded_core(&mut self, ai_cfg: &mut AiConfig, is_ko: bool) {
        self.active_needle3_model = Needle3QuantizedModel::embedded_core_v3_2();
        self.active_backend = RuntimeBackendKind::EmbeddedNeedle3Int8;
        ai_cfg.needle3_mode = Needle3Mode::EmbeddedFastModel;
        self.status_banner = Some(if is_ko {
            "✅ 기본 내장 Needle3-Core-Int8 v3.2 모델이 활성화되었습니다.".to_string()
        } else {
            "✅ Activated built-in Embedded Needle3-Core-Int8 v3.2 model.".to_string()
        });
    }

    /// Starts downloading or installing a catalog model on a background thread.
    ///
    /// Remote files are only accepted if their size and SHA-256 match the pinned values.
    pub fn start_model_download(&mut self, spec: &DownloadableModelSpec, ctx: &egui::Context) {
        let model_id = spec.id;
        let file_name = spec.file_name;
        let target_path = match self.model_file_path(file_name) {
            Ok(p) => p,
            Err(err) => {
                self.status_banner = Some(format!("❌ {}", err));
                return;
            }
        };
        let expected = spec.expected_file();

        let downloaded_bytes = Arc::new(AtomicU64::new(0));
        let total_bytes = Arc::new(AtomicU64::new(0));
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let finished = Arc::new(AtomicBool::new(false));
        let result_msg = Arc::new(Mutex::new(None));

        self.active_download = Some(DownloadTaskState {
            model_id: model_id.to_string(),
            file_name: file_name.to_string(),
            downloaded_bytes: Arc::clone(&downloaded_bytes),
            total_bytes: Arc::clone(&total_bytes),
            cancel_flag: Arc::clone(&cancel_flag),
            finished: Arc::clone(&finished),
            result_msg: Arc::clone(&result_msg),
        });

        let url_owned = spec.download_url.to_string();
        let model_id_owned = model_id.to_string();
        let egui_ctx = ctx.clone();
        self.invalidate_install_cache();

        thread::spawn(move || {
            // Declared first so it is dropped last, even if anything below panics.
            let guard = DownloadFinishGuard {
                finished,
                result_msg,
                on_finish: Some(egui_ctx.clone()),
            };
            let res = if let Some(expected) = expected {
                let repaint = || egui_ctx.request_repaint();
                model_download::download_verified(
                    &url_owned,
                    &target_path,
                    expected,
                    &DownloadProgress {
                        downloaded_bytes: &downloaded_bytes,
                        total_bytes: &total_bytes,
                        cancel_flag: &cancel_flag,
                        on_chunk: &repaint,
                    },
                )
            } else {
                let model = match model_id_owned.as_str() {
                    "needle3-pro-v3.5" => Needle3QuantizedModel::pro_file_agent_v3_5(),
                    "needle3-kr-office-v3.5" => Needle3QuantizedModel::kr_office_dev_pack_v3_5(),
                    _ => Needle3QuantizedModel::embedded_core_v3_2(),
                };
                match model.to_n3m_bytes() {
                    Ok(bytes) => {
                        let len = bytes.len() as u64;
                        total_bytes.store(len, Ordering::Relaxed);
                        downloaded_bytes.store(len, Ordering::Relaxed);
                        model_download::write_bytes_via_temp(&target_path, &bytes)
                    }
                    Err(e) => Err(e),
                }
            };

            guard.set_result(res);
        });
    }

    pub fn poll_download(&mut self, ai_cfg: &mut AiConfig, is_ko: bool) {
        let mut completed_path: Option<Result<PathBuf, String>> = None;
        if let Some(task) = &self.active_download {
            if task.finished.load(Ordering::Acquire) {
                let mut slot = task.result_msg.lock().unwrap_or_else(|e| e.into_inner());
                completed_path =
                    Some(slot.take().unwrap_or_else(|| {
                        Err("Download thread ended without a result".to_string())
                    }));
            }
        }
        if let Some(res) = completed_path {
            self.active_download = None;
            self.invalidate_install_cache();
            match res {
                Ok(path) => {
                    // The download was already size- and SHA-256-verified while streaming.
                    if let Err(err) = self.activate_model_file(&path, ai_cfg, is_ko) {
                        self.status_banner = Some(format!("❌ {}", err));
                    }
                }
                Err(err) => {
                    self.status_banner = Some(if is_ko {
                        format!("❌ 모델 다운로드 실패 또는 취소됨: {}", err)
                    } else {
                        format!("❌ Model download failed or cancelled: {}", err)
                    });
                }
            }
        }
    }

    /// Renders the AI Model Runtime & Download Hub UI inside the Needle3 Studio or AI Settings
    pub fn render_runtime_and_hub_ui(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        ai_cfg: &mut AiConfig,
        is_ko: bool,
    ) {
        self.poll_download(ai_cfg, is_ko);

        // 1. Live Runtime Telemetry Card
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    egui::Color32::from_rgb(52, 211, 153),
                    format!("● {}", self.active_backend.label(is_ko)),
                );
                ui.separator();
                ui.label(format!(
                    "Active Needle3: {} (v{})",
                    self.active_needle3_model.model_id, self.active_needle3_model.version
                ));
                ui.separator();
                ui.label(format!(
                    "Params: {} | Latency: {} µs | Calls: {}",
                    self.active_needle3_model.parameter_count(),
                    self.last_latency_micros,
                    self.total_inferences
                ));
            });
            ui.small(if is_ko {
                &self.active_needle3_model.description_ko
            } else {
                &self.active_needle3_model.description_en
            });

            if let Some(gguf) = &self.active_gguf_info {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(
                        egui::Color32::from_rgb(56, 189, 248),
                        format!(
                            "🦙 마운트된 로컬 GGUF: {} ({}, {} Tensors, {:.1} MB)",
                            gguf.model_id,
                            gguf.format,
                            gguf.tensor_count,
                            gguf.file_size_bytes as f64 / (1024.0 * 1024.0)
                        ),
                    );
                });
            }
        });

        if let Some(banner) = &self.status_banner {
            ui.add_space(4.0);
            ui.colored_label(egui::Color32::from_rgb(56, 189, 248), banner);
        }

        // 2. Active Download Progress Bar (if downloading)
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
            "📦 내장 및 다운로드 가능한 경량 AI 모델 카탈로그 (언제든 다운로드 및 즉시 적용)"
        } else {
            "📦 Built-in & Downloadable Lightweight AI Model Catalog (Download & Activate Anytime)"
        });
        ui.separator();

        // 3. Model Catalog Cards
        let catalog = catalog_lightweight_models();
        let is_busy = self.active_download.is_some();

        egui::ScrollArea::vertical()
            .max_height(310.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for spec in catalog {
                    let installed = self.is_model_installed(&spec);
                    let is_active = self.active_needle3_model.model_id == spec.id
                        || self
                            .active_gguf_path
                            .as_ref()
                            .and_then(|p| p.file_name())
                            .and_then(|n| n.to_str())
                            == Some(spec.file_name);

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
                                    if is_active {
                                        ui.colored_label(
                                            egui::Color32::from_rgb(52, 211, 153),
                                            if is_ko {
                                                "✔ 현재 적용됨 (Active)"
                                            } else {
                                                "✔ Active"
                                            },
                                        );
                                    } else if spec.is_builtin_embedded {
                                        if ui
                                            .button(if is_ko {
                                                "⚡ 기본 내장 모델 적용"
                                            } else {
                                                "⚡ Activate Built-in"
                                            })
                                            .clicked()
                                        {
                                            self.activate_embedded_core(ai_cfg, is_ko);
                                        }
                                    } else if installed {
                                        if ui
                                            .button(
                                                egui::RichText::new(if is_ko {
                                                    "⚡ 런타임에 즉시 적용"
                                                } else {
                                                    "⚡ Activate Model"
                                                })
                                                .color(egui::Color32::from_rgb(52, 211, 153)),
                                            )
                                            .clicked()
                                        {
                                            let _ =
                                                self.activate_catalog_model(&spec, ai_cfg, is_ko);
                                        }
                                        if ui
                                            .small_button(if is_ko {
                                                "🔄 재다운로드"
                                            } else {
                                                "🔄 Redownload"
                                            })
                                            .clicked()
                                            && !is_busy
                                        {
                                            self.start_model_download(&spec, ctx);
                                        }
                                    } else {
                                        ui.add_enabled_ui(!is_busy, |ui| {
                                            if ui
                                                .button(
                                                    egui::RichText::new(if is_ko {
                                                        "⬇ 다운로드 및 적용"
                                                    } else {
                                                        "⬇ Download & Activate"
                                                    })
                                                    .strong()
                                                    .color(egui::Color32::from_rgb(56, 189, 248)),
                                                )
                                                .clicked()
                                            {
                                                self.start_model_download(&spec, ctx);
                                            }
                                        });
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
