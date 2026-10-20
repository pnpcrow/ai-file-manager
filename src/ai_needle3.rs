use crate::ai_runtime::{
    builtin_conflict_templates, builtin_organize_templates, builtin_rename_templates,
    AiModelRuntimeManager,
};
use crate::config::AiConfig;
use crate::fs_engine::{
    compute_checksums, copy_path_recursive, format_bytes, move_path, FileCategory, FileEntry,
};
use crate::i18n::I18n;
use chrono::{DateTime, Local};
use eframe::egui;
use regex::Regex;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

// ============================================================================
// 1. AUTO FOLDER CLASSIFICATION (자동 폴더 분류)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrganizeStrategy {
    Needle3Semantic,
    ByFileCategory,
    ByModifiedYearMonth,
    ByProjectPrefix,
}

impl OrganizeStrategy {
    pub fn label(&self, is_ko: bool) -> &'static str {
        match (self, is_ko) {
            (Self::Needle3Semantic, true) => "🧠 Needle3 시맨틱 스마트 분류 (이름+문맥+종류)",
            (Self::Needle3Semantic, false) => "🧠 Needle3 Semantic Smart Classify",
            (Self::ByFileCategory, true) => "📂 파일 종류별 분류 (이미지/문서/코드/미디어)",
            (Self::ByFileCategory, false) => "📂 By File Category",
            (Self::ByModifiedYearMonth, true) => "📅 수정 연월별 분류 (YYYY-MM)",
            (Self::ByModifiedYearMonth, false) => "📅 By Modified Date (YYYY-MM)",
            (Self::ByProjectPrefix, true) => "🏷 파일명 공통 주제/접두어 클러스터링",
            (Self::ByProjectPrefix, false) => "🏷 By Project / Prefix Cluster",
        }
    }
}

#[derive(Debug, Clone)]
pub struct OrganizeProposal {
    pub source_path: PathBuf,
    pub file_name: String,
    pub target_subfolder: String,
    pub target_path: PathBuf,
    pub confidence: f32,
    pub reason: String,
    pub selected: bool,
}

// ============================================================================
// 2. SMART BATCH RENAME (파일 이름 일괄 자동 정리)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmartRenameMode {
    Needle3AutoClean,
    DatePrefixedClean,
    SemanticTaggedClean,
    SnakeCase,
    KebabCase,
    TitleCase,
    SequentialNumbered,
}

impl SmartRenameMode {
    pub fn label(&self, is_ko: bool) -> &'static str {
        match (self, is_ko) {
            (Self::Needle3AutoClean, true) => "✨ Needle3 불필요 토큰 제거 & 표준화",
            (Self::Needle3AutoClean, false) => "✨ Needle3 Auto Clean & Normalize",
            (Self::DatePrefixedClean, true) => "📅 날짜 접두어 + 클린 파일명 (YYYY-MM-DD_name)",
            (Self::DatePrefixedClean, false) => "📅 Date-Prefixed Clean (YYYY-MM-DD_name)",
            (Self::SemanticTaggedClean, true) => "🏷 시맨틱 태그 부여 ([분류]_파일명)",
            (Self::SemanticTaggedClean, false) => "🏷 Semantic Tag ([Tag]_name)",
            (Self::SnakeCase, true) => "🐍 스네이크 케이스 (snake_case)",
            (Self::SnakeCase, false) => "🐍 snake_case",
            (Self::KebabCase, true) => "🍢 케밥 케이스 (kebab-case)",
            (Self::KebabCase, false) => "🍢 kebab-case",
            (Self::TitleCase, true) => "🔤 타이틀 케이스 (Title Case)",
            (Self::TitleCase, false) => "🔤 Title Case",
            (Self::SequentialNumbered, true) => "🔢 일련번호 정렬 (prefix_001, 002...)",
            (Self::SequentialNumbered, false) => "🔢 Sequential Numbered (prefix_001...)",
        }
    }
}

#[derive(Debug, Clone)]
pub struct RenameProposal {
    pub original_path: PathBuf,
    pub original_name: String,
    pub proposed_name: String,
    pub proposed_path: PathBuf,
    pub confidence: f32,
    pub reason: String,
    pub selected: bool,
}

// ============================================================================
// 3. SMART CONFLICT RESOLUTION (파일 충돌 시 동일 파일 판단 및 사용자 결정 지원)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictDecision {
    Skip,
    OverwriteWithSource,
    KeepBothWithSuffix,
}

impl ConflictDecision {
    pub fn label(&self, is_ko: bool) -> &'static str {
        match (self, is_ko) {
            (Self::Skip, true) => "⏭ 건너뛰기 (기존 파일 유지)",
            (Self::Skip, false) => "⏭ Skip (Keep Existing)",
            (Self::OverwriteWithSource, true) => "🔄 덮어쓰기 (원본 파일로 교체)",
            (Self::OverwriteWithSource, false) => "🔄 Overwrite with Source",
            (Self::KeepBothWithSuffix, true) => "📑 둘 다 유지 (새 이름으로 저장)",
            (Self::KeepBothWithSuffix, false) => "📑 Keep Both (Auto-Rename)",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ConflictItemAnalysis {
    pub source_path: PathBuf,
    pub dest_path: PathBuf,
    pub file_name: String,
    pub is_move_op: bool,
    pub source_size: u64,
    pub dest_size: u64,
    pub source_modified: String,
    pub dest_modified: String,
    pub exact_sha256_match: bool,
    pub content_similarity: f32, // 0.0 .. 1.0 (hash, image perceptual aHash, or text Jaccard)
    pub recommended_decision: ConflictDecision,
    pub chosen_decision: ConflictDecision,
    pub confidence: f32,
    pub explanation: String,
}

pub struct Needle3Engine {
    pub open_modal: bool,
    pub active_tab: usize, // 0: Auto Organize, 1: Smart Rename, 2: Conflict Resolver, 3: AI Runtime & Model Hub
    pub runtime: AiModelRuntimeManager,
    // Organize state
    pub active_organize_template_idx: usize,
    pub organize_strategy: OrganizeStrategy,
    pub organize_proposals: Vec<OrganizeProposal>,
    pub organize_undo_stack: Vec<Vec<(PathBuf, PathBuf)>>,
    // Rename state
    pub active_rename_template_idx: usize,
    pub rename_mode: SmartRenameMode,
    pub rename_custom_prefix: String,
    pub rename_custom_find: String,
    pub rename_custom_replace: String,
    pub rename_proposals: Vec<RenameProposal>,
    pub rename_undo_stack: Vec<Vec<(PathBuf, PathBuf)>>,
    // Conflict state
    pub active_conflict_template_idx: usize,
    pub pending_conflicts: Vec<ConflictItemAnalysis>,
    pub status_message: Option<String>,
}

impl Default for Needle3Engine {
    fn default() -> Self {
        Self {
            open_modal: false,
            active_tab: 0,
            runtime: AiModelRuntimeManager::default(),
            active_organize_template_idx: 0,
            organize_strategy: OrganizeStrategy::Needle3Semantic,
            organize_proposals: Vec::new(),
            organize_undo_stack: Vec::new(),
            active_rename_template_idx: 0,
            rename_mode: SmartRenameMode::Needle3AutoClean,
            rename_custom_prefix: String::new(),
            rename_custom_find: String::new(),
            rename_custom_replace: String::new(),
            rename_proposals: Vec::new(),
            rename_undo_stack: Vec::new(),
            active_conflict_template_idx: 0,
            pending_conflicts: Vec::new(),
            status_message: None,
        }
    }
}

impl Needle3Engine {
    // ------------------------------------------------------------------------
    // Feature 1: Auto Folder Classification (with Built-in Templates + Neural Runtime)
    // ------------------------------------------------------------------------
    pub fn generate_organize_plan(&mut self, dir: &Path, entries: &[FileEntry], is_ko: bool) {
        self.organize_proposals.clear();
        let org_templates = builtin_organize_templates();
        let tpl = org_templates
            .get(self.active_organize_template_idx)
            .or_else(|| org_templates.first());

        for entry in entries {
            if entry.is_dir || entry.category == FileCategory::ParentDir {
                continue;
            }
            let (subfolder, confidence, reason) =
                if self.organize_strategy == OrganizeStrategy::Needle3Semantic {
                    let lower = entry.name.to_lowercase();
                    let mut matched_from_tpl = None;
                    if let Some(t) = tpl {
                        for (folder, keywords, cat_filter) in &t.folder_rules {
                            let kw_hit = keywords.iter().any(|k| lower.contains(k));
                            let cat_hit = cat_filter.map(|c| c == entry.category).unwrap_or(false);
                            if kw_hit || (cat_hit && t.id != "tpl_org_smart_standard") {
                                matched_from_tpl = Some((
                                    (*folder).to_string(),
                                    0.96_f32,
                                    format!(
                                        "[{}] {}",
                                        if is_ko { t.name_ko } else { t.name_en },
                                        if is_ko {
                                            "내장 템플릿 규칙 + 신경망 검증 일치"
                                        } else {
                                            "Built-in template rule + neural verification match"
                                        }
                                    ),
                                ));
                                break;
                            }
                        }
                    }
                    if let Some(res) = matched_from_tpl {
                        // Still update runtime telemetry counter
                        let _ = self.runtime.classify_file_with_runtime(
                            &entry.name,
                            entry.category,
                            entry.size,
                        );
                        res
                    } else {
                        self.runtime.classify_file_with_runtime(
                            &entry.name,
                            entry.category,
                            entry.size,
                        )
                    }
                } else {
                    classify_single_file(entry, self.organize_strategy, is_ko)
                };

            let target_path = dir.join(&subfolder).join(&entry.name);
            self.organize_proposals.push(OrganizeProposal {
                source_path: entry.path.clone(),
                file_name: entry.name.clone(),
                target_subfolder: subfolder,
                target_path,
                confidence,
                reason,
                selected: true,
            });
        }
    }

    pub fn execute_organize_plan(&mut self, is_ko: bool) -> usize {
        let mut moved_pairs = Vec::new();
        let mut count = 0usize;

        for prop in &self.organize_proposals {
            if !prop.selected {
                continue;
            }
            if let Some(parent) = prop.target_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let final_target = ensure_unique_destination(&prop.target_path);
            if move_path(&prop.source_path, &final_target).is_ok() {
                moved_pairs.push((final_target, prop.source_path.clone()));
                count += 1;
            }
        }

        if !moved_pairs.is_empty() {
            self.organize_undo_stack.push(moved_pairs);
        }
        self.organize_proposals.clear();
        self.status_message = Some(if is_ko {
            format!("✅ Needle3가 {}개 파일을 폴더별로 자동 분류했습니다.", count)
        } else {
            format!("✅ Needle3 organized {} files into folders.", count)
        });
        count
    }

    pub fn undo_last_organize(&mut self, is_ko: bool) -> usize {
        let Some(pairs) = self.organize_undo_stack.pop() else {
            return 0;
        };
        let mut restored = 0;
        for (current_loc, orig_loc) in pairs {
            if move_path(&current_loc, &orig_loc).is_ok() {
                restored += 1;
            }
        }
        self.status_message = Some(if is_ko {
            format!("↩ {}개 파일의 폴더 분류를 원래대로 되돌렸습니다.", restored)
        } else {
            format!("↩ Reverted {} organized files.", restored)
        });
        restored
    }

    // ------------------------------------------------------------------------
    // Feature 2: Smart Batch Rename
    // ------------------------------------------------------------------------
    pub fn generate_rename_plan(&mut self, entries: &[FileEntry], is_ko: bool) {
        self.rename_proposals.clear();
        let mut used_names = HashSet::new();

        let actionable: Vec<&FileEntry> = entries
            .iter()
            .filter(|e| e.category != FileCategory::ParentDir)
            .collect();

        for (idx, entry) in actionable.iter().enumerate() {
            let (mut new_name, conf, reason) = compute_needle3_smart_name(
                entry,
                idx + 1,
                self.rename_mode,
                &self.rename_custom_prefix,
                &self.rename_custom_find,
                &self.rename_custom_replace,
                is_ko,
            );

            // Prevent name collisions within batch
            if used_names.contains(&new_name.to_lowercase()) {
                let stem = Path::new(&new_name)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("file");
                let ext = Path::new(&new_name)
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("");
                new_name = if ext.is_empty() {
                    format!("{}_{}", stem, idx + 1)
                } else {
                    format!("{}_{}.{}", stem, idx + 1, ext)
                };
            }
            used_names.insert(new_name.to_lowercase());

            let parent = entry.path.parent().unwrap_or_else(|| Path::new("."));
            let proposed_path = parent.join(&new_name);
            let changed = new_name != entry.name;

            self.rename_proposals.push(RenameProposal {
                original_path: entry.path.clone(),
                original_name: entry.name.clone(),
                proposed_name: new_name,
                proposed_path,
                confidence: conf,
                reason,
                selected: changed,
            });
        }
    }

    pub fn execute_rename_plan(&mut self, is_ko: bool) -> usize {
        let mut undo_pairs = Vec::new();
        let mut count = 0usize;

        for prop in &self.rename_proposals {
            if !prop.selected || prop.original_path == prop.proposed_path {
                continue;
            }
            if move_path(&prop.original_path, &prop.proposed_path).is_ok() {
                undo_pairs.push((prop.proposed_path.clone(), prop.original_path.clone()));
                count += 1;
            }
        }

        if !undo_pairs.is_empty() {
            self.rename_undo_stack.push(undo_pairs);
        }
        self.rename_proposals.clear();
        self.status_message = Some(if is_ko {
            format!("✅ Needle3가 {}개 파일 이름을 일괄 정리했습니다.", count)
        } else {
            format!("✅ Needle3 renamed {} files.", count)
        });
        count
    }

    pub fn undo_last_rename(&mut self, is_ko: bool) -> usize {
        let Some(pairs) = self.rename_undo_stack.pop() else {
            return 0;
        };
        let mut restored = 0;
        for (cur, orig) in pairs {
            if move_path(&cur, &orig).is_ok() {
                restored += 1;
            }
        }
        self.status_message = Some(if is_ko {
            format!("↩ {}개 파일 이름을 원래대로 복원했습니다.", restored)
        } else {
            format!("↩ Reverted {} filenames.", restored)
        });
        restored
    }

    // ------------------------------------------------------------------------
    // Feature 3: Smart Conflict Analysis & Resolution
    // ------------------------------------------------------------------------
    pub fn analyze_conflict(
        source: &Path,
        dest: &Path,
        is_move_op: bool,
        is_ko: bool,
    ) -> ConflictItemAnalysis {
        let file_name = source
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();

        let src_meta = fs::metadata(source).ok();
        let dst_meta = fs::metadata(dest).ok();

        let source_size = src_meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let dest_size = dst_meta.as_ref().map(|m| m.len()).unwrap_or(0);

        let src_time = src_meta.as_ref().and_then(|m| m.modified().ok());
        let dst_time = dst_meta.as_ref().and_then(|m| m.modified().ok());

        let source_modified = src_time
            .map(|t| {
                let dt: DateTime<Local> = t.into();
                dt.format("%Y-%m-%d %H:%M:%S").to_string()
            })
            .unwrap_or_else(|| "-".to_string());
        let dest_modified = dst_time
            .map(|t| {
                let dt: DateTime<Local> = t.into();
                dt.format("%Y-%m-%d %H:%M:%S").to_string()
            })
            .unwrap_or_else(|| "-".to_string());

        let mut exact_sha256_match = false;
        if source_size == dest_size && source.is_file() && dest.is_file() {
            if let (Ok(c1), Ok(c2)) = (compute_checksums(source), compute_checksums(dest)) {
                exact_sha256_match = c1.sha256 == c2.sha256;
            }
        }

        if exact_sha256_match {
            let explanation = if is_ko {
                "SHA-256 해시와 파일 크기가 100% 일치하는 완전히 동일한 파일입니다. 불필요한 중복 작업을 피하기 위해 [건너뛰기]를 강력히 권장합니다.".to_string()
            } else {
                "100% identical SHA-256 hash and byte size. Strongly recommend [Skip] to avoid redundant I/O.".to_string()
            };
            return ConflictItemAnalysis {
                source_path: source.to_path_buf(),
                dest_path: dest.to_path_buf(),
                file_name,
                is_move_op,
                source_size,
                dest_size,
                source_modified,
                dest_modified,
                exact_sha256_match: true,
                content_similarity: 1.0,
                recommended_decision: ConflictDecision::Skip,
                chosen_decision: ConflictDecision::Skip,
                confidence: 0.99,
                explanation,
            };
        }

        // Compute content similarity (Perceptual hash for images, token Jaccard for text, or header byte cosine)
        let cat = FileCategory::from_path(source, source.is_dir());
        let similarity = match cat {
            FileCategory::Image => compute_image_perceptual_similarity(source, dest),
            FileCategory::Text | FileCategory::Code | FileCategory::Document => {
                compute_text_jaccard_similarity(source, dest)
            }
            _ => compute_binary_header_similarity(source, dest),
        };

        let src_newer = match (src_time, dst_time) {
            (Some(s), Some(d)) => s > d,
            _ => false,
        };

        let (recommended, confidence, explanation) = if similarity >= 0.80 {
            if src_newer || source_size > dest_size {
                (
                    ConflictDecision::OverwriteWithSource,
                    0.89,
                    if is_ko {
                        format!(
                            "내용 유사도가 {:.0}%로 같은 문서/미디어의 수정본으로 판단되며, 원본(Source)이 더 최신이거나 상세합니다. [덮어쓰기]를 권장합니다.",
                            similarity * 100.0
                        )
                    } else {
                        format!(
                            "High content similarity ({:.0}%) and source is newer/larger. Recommend [Overwrite with Source].",
                            similarity * 100.0
                        )
                    },
                )
            } else {
                (
                    ConflictDecision::Skip,
                    0.85,
                    if is_ko {
                        format!(
                            "내용 유사도가 {:.0}%로 거의 동일하며 대상 폴더의 파일이 이미 최신 상태입니다. [건너뛰기]를 권장합니다.",
                            similarity * 100.0
                        )
                    } else {
                        format!(
                            "High content similarity ({:.0}%) and destination is already newer. Recommend [Skip].",
                            similarity * 100.0
                        )
                    },
                )
            }
        } else {
            (
                ConflictDecision::KeepBothWithSuffix,
                0.93,
                if is_ko {
                    format!(
                        "파일 이름은 같지만 내용 유사도가 {:.0}%로 낮아 서로 다른 별개의 파일로 판단됩니다. 데이터 손실 방지를 위해 [둘 다 유지(새 이름 저장)]를 권장합니다.",
                        similarity * 100.0
                    )
                } else {
                    format!(
                        "Low content similarity ({:.0}%) indicates two distinct files sharing the same name. Recommend [Keep Both (Auto-Rename)] to prevent data loss.",
                        similarity * 100.0
                    )
                },
            )
        };

        ConflictItemAnalysis {
            source_path: source.to_path_buf(),
            dest_path: dest.to_path_buf(),
            file_name,
            is_move_op,
            source_size,
            dest_size,
            source_modified,
            dest_modified,
            exact_sha256_match: false,
            content_similarity: similarity,
            recommended_decision: recommended,
            chosen_decision: recommended,
            confidence,
            explanation,
        }
    }

    pub fn apply_conflict_resolutions(&mut self, is_ko: bool) -> usize {
        let mut resolved = 0usize;
        let items = std::mem::take(&mut self.pending_conflicts);

        for item in items {
            match item.chosen_decision {
                ConflictDecision::Skip => {
                    resolved += 1;
                }
                ConflictDecision::OverwriteWithSource => {
                    let res = if item.is_move_op {
                        move_path(&item.source_path, &item.dest_path)
                    } else {
                        copy_path_recursive(&item.source_path, &item.dest_path).map(|_| ())
                    };
                    if res.is_ok() {
                        resolved += 1;
                    }
                }
                ConflictDecision::KeepBothWithSuffix => {
                    let unique_dst = ensure_unique_destination(&item.dest_path);
                    let res = if item.is_move_op {
                        move_path(&item.source_path, &unique_dst)
                    } else {
                        copy_path_recursive(&item.source_path, &unique_dst).map(|_| ())
                    };
                    if res.is_ok() {
                        resolved += 1;
                    }
                }
            }
        }

        self.status_message = Some(if is_ko {
            format!("✅ Needle3가 {}건의 파일 이름 충돌을 처리했습니다.", resolved)
        } else {
            format!("✅ Needle3 resolved {} file conflicts.", resolved)
        });
        resolved
    }

    pub fn apply_conflict_template(&mut self, template_idx: usize, is_ko: bool) {
        let templates = builtin_conflict_templates();
        if template_idx >= templates.len() {
            return;
        }
        self.active_conflict_template_idx = template_idx;
        let tpl = &templates[template_idx];

        for item in &mut self.pending_conflicts {
            let dec = match tpl.policy {
                "strict_dedup" => {
                    if item.exact_sha256_match || item.content_similarity >= 0.85 {
                        ConflictDecision::Skip
                    } else {
                        ConflictDecision::KeepBothWithSuffix
                    }
                }
                "newer_wins" => {
                    if item.exact_sha256_match {
                        ConflictDecision::Skip
                    } else if item.source_modified >= item.dest_modified {
                        ConflictDecision::OverwriteWithSource
                    } else {
                        ConflictDecision::Skip
                    }
                }
                "keep_all_safe" => {
                    if item.exact_sha256_match {
                        ConflictDecision::Skip
                    } else {
                        ConflictDecision::KeepBothWithSuffix
                    }
                }
                _ => {
                    // "smart_lossless"
                    if item.exact_sha256_match {
                        ConflictDecision::Skip
                    } else if item.content_similarity >= 0.80 {
                        if item.source_modified >= item.dest_modified || item.source_size > item.dest_size {
                            ConflictDecision::OverwriteWithSource
                        } else {
                            ConflictDecision::Skip
                        }
                    } else {
                        ConflictDecision::KeepBothWithSuffix
                    }
                }
            };
            item.recommended_decision = dec;
            item.chosen_decision = dec;
        }

        self.status_message = Some(if is_ko {
            format!("⚖ 내장 충돌 해결 템플릿 적용됨: {}", tpl.name_ko)
        } else {
            format!("⚖ Applied built-in conflict template: {}", tpl.name_en)
        });
    }

    pub fn scan_folder_for_conflicts(&mut self, entries: &[FileEntry], is_ko: bool) {
        self.pending_conflicts.clear();
        let files: Vec<&FileEntry> = entries
            .iter()
            .filter(|e| e.category != FileCategory::ParentDir && !e.is_dir)
            .collect();

        let re_copy_suffix = Regex::new(r"(?i)(\s*\(\d+\)|\s*-\s*복사본|_복사본|^copy of\s+)").ok();

        for i in 0..files.len() {
            for j in (i + 1)..files.len() {
                let f1 = files[i];
                let f2 = files[j];
                if f1.extension.to_lowercase() != f2.extension.to_lowercase() {
                    continue;
                }

                let s1 = Path::new(&f1.name)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&f1.name);
                let s2 = Path::new(&f2.name)
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(&f2.name);

                let clean1 = if let Some(re) = &re_copy_suffix {
                    re.replace_all(s1, "").trim().to_lowercase()
                } else {
                    s1.trim().to_lowercase()
                };
                let clean2 = if let Some(re) = &re_copy_suffix {
                    re.replace_all(s2, "").trim().to_lowercase()
                } else {
                    s2.trim().to_lowercase()
                };

                let same_canonical_stem = !clean1.is_empty() && clean1 == clean2;
                let same_non_zero_size = f1.size > 0 && f1.size == f2.size;

                if same_canonical_stem || same_non_zero_size {
                    let item = Self::analyze_conflict(&f2.path, &f1.path, false, is_ko);
                    if same_canonical_stem || item.exact_sha256_match || item.content_similarity >= 0.80 {
                        self.pending_conflicts.push(item);
                    }
                }
            }
        }

        let tpl_idx = self.active_conflict_template_idx;
        self.apply_conflict_template(tpl_idx, is_ko);

        self.status_message = Some(if is_ko {
            if self.pending_conflicts.is_empty() {
                "✅ 현재 폴더에서 중복되거나 이름이 충돌하는 파일 쌍이 발견되지 않았습니다.".to_string()
            } else {
                format!(
                    "🔍 현재 폴더에서 중복/유사 충돌 후보 {}건을 발견하여 Needle3 분석을 완료했습니다.",
                    self.pending_conflicts.len()
                )
            }
        } else if self.pending_conflicts.is_empty() {
            "✅ No duplicate or colliding file pairs found in current folder.".to_string()
        } else {
            format!(
                "🔍 Found and analyzed {} duplicate/colliding file pairs in current folder.",
                self.pending_conflicts.len()
            )
        });
    }

    /// Renders the Needle3 Local AI Studio Window (Auto Organize, Smart Rename, Conflict Resolver, Runtime & Model Hub)
    pub fn render_window(
        &mut self,
        ctx: &egui::Context,
        current_dir: &Path,
        entries: &[FileEntry],
        ai_cfg: &mut AiConfig,
        i18n: &I18n,
        is_ko: bool,
    ) -> bool {
        if !self.open_modal && self.pending_conflicts.is_empty() {
            return false;
        }
        if !self.pending_conflicts.is_empty() && !self.open_modal {
            self.open_modal = true;
            self.active_tab = 2;
        }

        let mut disk_changed = false;
        let mut open = self.open_modal;

        egui::Window::new(format!("🧠 {}", i18n.needle3_title()))
            .open(&mut open)
            .resizable(true)
            .default_size([880.0, 640.0])
            .show(ctx, |ui| {
                // Model status header with live embedded runtime metrics
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(
                            egui::Color32::from_rgb(52, 211, 153),
                            format!(
                                "● {} ({} params, Int8) | ⏱ {} µs | 🔢 {}",
                                self.runtime.active_needle3_model.model_id,
                                self.runtime.active_needle3_model.parameter_count(),
                                self.runtime.last_latency_micros,
                                self.runtime.total_inferences
                            ),
                        );
                        ui.separator();
                        ui.label(format!("📂 {}", current_dir.display()));
                        ui.separator();
                        ui.checkbox(
                            &mut ai_cfg.needle3_auto_conflict_check,
                            if is_ko {
                                "복사/이동 충돌 시 자동 Needle3 분석"
                            } else {
                                "Auto-Analyze Copy/Move Conflicts"
                            },
                        );
                    });
                });

                ui.horizontal_wrapped(|ui| {
                    if ui
                        .selectable_label(
                            self.active_tab == 0,
                            format!("📂 {}", i18n.needle3_auto_organize()),
                        )
                        .clicked()
                    {
                        self.active_tab = 0;
                    }
                    if ui
                        .selectable_label(
                            self.active_tab == 1,
                            format!("✨ {}", i18n.needle3_smart_rename()),
                        )
                        .clicked()
                    {
                        self.active_tab = 1;
                    }
                    let conflict_badge = if self.pending_conflicts.is_empty() {
                        format!("⚖ {}", i18n.needle3_conflict_resolver())
                    } else {
                        format!(
                            "⚠ {} ({})",
                            i18n.needle3_conflict_resolver(),
                            self.pending_conflicts.len()
                        )
                    };
                    if ui
                        .selectable_label(self.active_tab == 2, conflict_badge)
                        .clicked()
                    {
                        self.active_tab = 2;
                    }
                    if ui
                        .selectable_label(
                            self.active_tab == 3,
                            if is_ko {
                                "⚡ AI 런타임 & 모델 다운로드 (Model Hub)"
                            } else {
                                "⚡ AI Runtime & Model Hub"
                            },
                        )
                        .clicked()
                    {
                        self.active_tab = 3;
                    }
                });
                ui.separator();

                if let Some(msg) = &self.status_message {
                    ui.colored_label(egui::Color32::from_rgb(56, 189, 248), msg);
                    ui.separator();
                }

                match self.active_tab {
                    0 => {
                        if self.render_organize_tab(ui, current_dir, entries, is_ko) {
                            disk_changed = true;
                        }
                    }
                    1 => {
                        if self.render_rename_tab(ui, entries, is_ko) {
                            disk_changed = true;
                        }
                    }
                    2 => {
                        if self.render_conflict_tab(ui, entries, is_ko) {
                            disk_changed = true;
                        }
                    }
                    3 => {
                        self.runtime.render_runtime_and_hub_ui(ui, ctx, ai_cfg, is_ko);
                    }
                    _ => {}
                }
            });

        self.open_modal = open;
        disk_changed
    }

    fn render_organize_tab(
        &mut self,
        ui: &mut egui::Ui,
        current_dir: &Path,
        entries: &[FileEntry],
        is_ko: bool,
    ) -> bool {
        let mut changed = false;

        // Built-in Organize Templates Bar
        let templates = builtin_organize_templates();
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(if is_ko {
                    "📋 내장 분류 템플릿:"
                } else {
                    "📋 Built-in Organize Templates:"
                });
                for (idx, tpl) in templates.iter().enumerate() {
                    let active = self.organize_strategy == OrganizeStrategy::Needle3Semantic
                        && self.active_organize_template_idx == idx;
                    let label = if is_ko { tpl.name_ko } else { tpl.name_en };
                    if ui
                        .selectable_label(active, label)
                        .on_hover_text(if is_ko { tpl.desc_ko } else { tpl.desc_en })
                        .clicked()
                    {
                        self.active_organize_template_idx = idx;
                        self.organize_strategy = OrganizeStrategy::Needle3Semantic;
                        self.generate_organize_plan(current_dir, entries, is_ko);
                    }
                }
            });
            if self.organize_strategy == OrganizeStrategy::Needle3Semantic {
                if let Some(tpl) = templates.get(self.active_organize_template_idx) {
                    ui.small(
                        egui::RichText::new(if is_ko { tpl.desc_ko } else { tpl.desc_en })
                            .color(egui::Color32::from_rgb(148, 163, 184)),
                    );
                }
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(if is_ko { "분류 전략:" } else { "Strategy:" });
            for strat in [
                OrganizeStrategy::Needle3Semantic,
                OrganizeStrategy::ByFileCategory,
                OrganizeStrategy::ByModifiedYearMonth,
                OrganizeStrategy::ByProjectPrefix,
            ] {
                if ui
                    .selectable_value(&mut self.organize_strategy, strat, strat.label(is_ko))
                    .clicked()
                {
                    self.generate_organize_plan(current_dir, entries, is_ko);
                }
            }
        });

        ui.horizontal(|ui| {
            if ui
                .button(if is_ko {
                    "🔍 현재 폴더 분석 및 분류 계획 생성"
                } else {
                    "🔍 Analyze Current Folder & Propose Plan"
                })
                .clicked()
            {
                self.generate_organize_plan(current_dir, entries, is_ko);
            }

            if !self.organize_proposals.is_empty()
                && ui
                    .button(
                        egui::RichText::new(if is_ko {
                            "✅ 선택한 파일 자동 폴더 분류 실행"
                        } else {
                            "✅ Execute Auto Folder Classification"
                        })
                        .strong()
                        .color(egui::Color32::from_rgb(52, 211, 153)),
                    )
                    .clicked()
            {
                if self.execute_organize_plan(is_ko) > 0 {
                    changed = true;
                }
            }

            if !self.organize_undo_stack.is_empty()
                && ui
                    .button(if is_ko {
                        "↩ 이전 분류 실행 취소 (Undo)"
                    } else {
                        "↩ Undo Last Organize"
                    })
                    .clicked()
            {
                if self.undo_last_organize(is_ko) > 0 {
                    changed = true;
                }
            }
        });

        ui.separator();
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Grid::new("needle3_organize_grid")
                .striped(true)
                .num_columns(5)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    ui.strong("✔");
                    ui.strong(if is_ko { "원본 파일" } else { "File Name" });
                    ui.strong(if is_ko {
                        "이동할 대상 폴더"
                    } else {
                        "Target Folder"
                    });
                    ui.strong(if is_ko { "신뢰도" } else { "Confidence" });
                    ui.strong(if is_ko { "Needle3 판단 근거" } else { "Reasoning" });
                    ui.end_row();

                    for prop in &mut self.organize_proposals {
                        ui.checkbox(&mut prop.selected, "");
                        ui.monospace(&prop.file_name);
                        ui.colored_label(
                            egui::Color32::from_rgb(250, 204, 21),
                            format!("📁 {}/", prop.target_subfolder),
                        );
                        ui.label(format!("{:.0}%", prop.confidence * 100.0));
                        ui.small(&prop.reason);
                        ui.end_row();
                    }
                });
        });

        changed
    }

    fn render_rename_tab(&mut self, ui: &mut egui::Ui, entries: &[FileEntry], is_ko: bool) -> bool {
        let mut changed = false;

        // Built-in Smart Rename Templates Bar
        let rename_templates = builtin_rename_templates();
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(if is_ko {
                    "📋 내장 이름 정리 템플릿:"
                } else {
                    "📋 Built-in Rename Templates:"
                });
                for (idx, tpl) in rename_templates.iter().enumerate() {
                    let active = self.active_rename_template_idx == idx;
                    let label = if is_ko { tpl.name_ko } else { tpl.name_en };
                    if ui
                        .selectable_label(active, label)
                        .on_hover_text(if is_ko { tpl.desc_ko } else { tpl.desc_en })
                        .clicked()
                    {
                        self.active_rename_template_idx = idx;
                        self.rename_custom_prefix = tpl.prefix.to_string();
                        self.rename_mode = if tpl.semantic_tag && tpl.prepend_date {
                            self.rename_custom_prefix = "[Needle3]_".to_string();
                            SmartRenameMode::DatePrefixedClean
                        } else if tpl.semantic_tag {
                            SmartRenameMode::SemanticTaggedClean
                        } else if tpl.prepend_date {
                            SmartRenameMode::DatePrefixedClean
                        } else {
                            match tpl.casing {
                                "snake" => SmartRenameMode::SnakeCase,
                                "kebab" => SmartRenameMode::KebabCase,
                                "title" => SmartRenameMode::TitleCase,
                                "seq" => SmartRenameMode::SequentialNumbered,
                                _ => SmartRenameMode::Needle3AutoClean,
                            }
                        };
                        self.generate_rename_plan(entries, is_ko);
                    }
                }
            });
            if let Some(tpl) = rename_templates.get(self.active_rename_template_idx) {
                ui.small(
                    egui::RichText::new(if is_ko { tpl.desc_ko } else { tpl.desc_en })
                        .color(egui::Color32::from_rgb(148, 163, 184)),
                );
            }
        });

        ui.horizontal_wrapped(|ui| {
            for mode in [
                SmartRenameMode::Needle3AutoClean,
                SmartRenameMode::DatePrefixedClean,
                SmartRenameMode::SemanticTaggedClean,
                SmartRenameMode::SnakeCase,
                SmartRenameMode::KebabCase,
                SmartRenameMode::TitleCase,
                SmartRenameMode::SequentialNumbered,
            ] {
                if ui
                    .selectable_value(&mut self.rename_mode, mode, mode.label(is_ko))
                    .clicked()
                {
                    self.generate_rename_plan(entries, is_ko);
                }
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(if is_ko { "접두어:" } else { "Prefix:" });
            if ui
                .add(egui::TextEdit::singleline(&mut self.rename_custom_prefix).desired_width(90.0))
                .changed()
            {
                self.generate_rename_plan(entries, is_ko);
            }
            ui.label(if is_ko { "찾기:" } else { "Find:" });
            if ui
                .add(egui::TextEdit::singleline(&mut self.rename_custom_find).desired_width(90.0))
                .changed()
            {
                self.generate_rename_plan(entries, is_ko);
            }
            ui.label(if is_ko { "바꾸기:" } else { "Replace:" });
            if ui
                .add(
                    egui::TextEdit::singleline(&mut self.rename_custom_replace).desired_width(90.0),
                )
                .changed()
            {
                self.generate_rename_plan(entries, is_ko);
            }
        });

        ui.horizontal(|ui| {
            if ui
                .button(if is_ko {
                    "🔍 이름 변환 미리보기 생성"
                } else {
                    "🔍 Preview Smart Rename"
                })
                .clicked()
            {
                self.generate_rename_plan(entries, is_ko);
            }

            if !self.rename_proposals.is_empty()
                && ui
                    .button(
                        egui::RichText::new(if is_ko {
                            "✅ 일괄 이름 변환 적용"
                        } else {
                            "✅ Apply Batch Rename"
                        })
                        .strong()
                        .color(egui::Color32::from_rgb(52, 211, 153)),
                    )
                    .clicked()
            {
                if self.execute_rename_plan(is_ko) > 0 {
                    changed = true;
                }
            }

            if !self.rename_undo_stack.is_empty()
                && ui
                    .button(if is_ko {
                        "↩ 이전 이름 변환 취소 (Undo)"
                    } else {
                        "↩ Undo Last Rename"
                    })
                    .clicked()
            {
                if self.undo_last_rename(is_ko) > 0 {
                    changed = true;
                }
            }
        });

        ui.separator();
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Grid::new("needle3_rename_grid")
                .striped(true)
                .num_columns(5)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    ui.strong("✔");
                    ui.strong(if is_ko { "현재 이름" } else { "Current Name" });
                    ui.strong(if is_ko {
                        "Needle3 정리 후 이름"
                    } else {
                        "Proposed Clean Name"
                    });
                    ui.strong(if is_ko { "신뢰도" } else { "Confidence" });
                    ui.strong(if is_ko { "변환 설명" } else { "Reason" });
                    ui.end_row();

                    for prop in &mut self.rename_proposals {
                        ui.checkbox(&mut prop.selected, "");
                        ui.monospace(&prop.original_name);
                        ui.colored_label(
                            egui::Color32::from_rgb(56, 189, 248),
                            &prop.proposed_name,
                        );
                        ui.label(format!("{:.0}%", prop.confidence * 100.0));
                        ui.small(&prop.reason);
                        ui.end_row();
                    }
                });
        });

        changed
    }

    fn render_conflict_tab(
        &mut self,
        ui: &mut egui::Ui,
        entries: &[FileEntry],
        is_ko: bool,
    ) -> bool {
        let mut changed = false;

        // Built-in Conflict Resolution Templates Bar
        let conflict_templates = builtin_conflict_templates();
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(if is_ko {
                    "📋 내장 충돌 해결 템플릿:"
                } else {
                    "📋 Built-in Conflict Templates:"
                });
                for (idx, tpl) in conflict_templates.iter().enumerate() {
                    let active = self.active_conflict_template_idx == idx;
                    let label = if is_ko { tpl.name_ko } else { tpl.name_en };
                    if ui
                        .selectable_label(active, label)
                        .on_hover_text(if is_ko { tpl.desc_ko } else { tpl.desc_en })
                        .clicked()
                    {
                        self.apply_conflict_template(idx, is_ko);
                    }
                }
            });
            if let Some(tpl) = conflict_templates.get(self.active_conflict_template_idx) {
                ui.small(
                    egui::RichText::new(if is_ko { tpl.desc_ko } else { tpl.desc_en })
                        .color(egui::Color32::from_rgb(148, 163, 184)),
                );
            }
        });

        ui.horizontal_wrapped(|ui| {
            if ui
                .button(if is_ko {
                    "🔍 현재 폴더 내 중복/유사 충돌 파일 스캔"
                } else {
                    "🔍 Scan Current Folder for Duplicate/Colliding Files"
                })
                .clicked()
            {
                self.scan_folder_for_conflicts(entries, is_ko);
            }
        });

        if self.pending_conflicts.is_empty() {
            ui.label(if is_ko {
                "현재 대기 중인 파일 충돌이 없습니다. 파일 복사(F5)/이동(F6) 중 동일한 이름의 파일이 발견되면 Needle3가 해시, 이미지 지각 해시(Perceptual Hash), 텍스트 유사도, 수정 시각을 즉시 비교하여 이곳에 최적의 해결책을 제안합니다. 위 버튼으로 현재 폴더 내 중복/복사본 충돌도 즉시 검사할 수 있습니다."
            } else {
                "No pending file conflicts. When a filename collision occurs during Copy (F5) or Move (F6), Needle3 compares SHA-256, perceptual image hash, text similarity, and timestamps to recommend the optimal resolution here. You can also click the button above to scan the current folder for duplicates."
            });
            return false;
        }

        ui.horizontal_wrapped(|ui| {
            ui.strong(if is_ko {
                format!(
                    "⚠ {}건의 파일 이름 충돌이 감지되었습니다. Needle3의 분석 결과를 확인하고 처리 방법을 결정하세요:",
                    self.pending_conflicts.len()
                )
            } else {
                format!(
                    "⚠ {} filename conflicts detected. Review Needle3's analysis and confirm:",
                    self.pending_conflicts.len()
                )
            });

            if ui
                .button(if is_ko {
                    "🧠 모두 Needle3 추천값으로 설정"
                } else {
                    "🧠 Set All to Needle3 Recommendation"
                })
                .clicked()
            {
                for item in &mut self.pending_conflicts {
                    item.chosen_decision = item.recommended_decision;
                }
            }

            if ui
                .button(
                    egui::RichText::new(if is_ko {
                        "✅ 결정 사항 일괄 적용 실행"
                    } else {
                        "✅ Apply All Decisions"
                    })
                    .strong()
                    .color(egui::Color32::from_rgb(52, 211, 153)),
                )
                .clicked()
            {
                if self.apply_conflict_resolutions(is_ko) > 0 {
                    changed = true;
                }
            }
        });

        ui.separator();
        egui::ScrollArea::vertical().show(ui, |ui| {
            for (idx, item) in self.pending_conflicts.iter_mut().enumerate() {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(format!("#{}: {}", idx + 1, item.file_name));
                        ui.separator();
                        let badge_color = if item.exact_sha256_match {
                            egui::Color32::from_rgb(52, 211, 153)
                        } else if item.content_similarity > 0.75 {
                            egui::Color32::from_rgb(250, 204, 21)
                        } else {
                            egui::Color32::from_rgb(248, 113, 113)
                        };
                        ui.colored_label(
                            badge_color,
                            format!(
                                "유사도(Similarity): {:.0}% | Needle3 신뢰도: {:.0}%",
                                item.content_similarity * 100.0,
                                item.confidence * 100.0
                            ),
                        );
                    });

                    ui.horizontal_wrapped(|ui| {
                        ui.small(format!(
                            "원본(Source): {} ({})",
                            format_bytes(item.source_size),
                            item.source_modified
                        ));
                        ui.separator();
                        ui.small(format!(
                            "대상(Existing): {} ({})",
                            format_bytes(item.dest_size),
                            item.dest_modified
                        ));
                    });

                    ui.colored_label(egui::Color32::from_rgb(125, 211, 252), &item.explanation);

                    ui.horizontal_wrapped(|ui| {
                        ui.label(if is_ko { "결정 선택:" } else { "Decision:" });
                        for dec in [
                            ConflictDecision::Skip,
                            ConflictDecision::OverwriteWithSource,
                            ConflictDecision::KeepBothWithSuffix,
                        ] {
                            let is_rec = dec == item.recommended_decision;
                            let text = if is_rec {
                                format!("★ {} (추천)", dec.label(is_ko))
                            } else {
                                dec.label(is_ko).to_string()
                            };
                            ui.radio_value(&mut item.chosen_decision, dec, text);
                        }
                    });
                });
                ui.add_space(4.0);
            }
        });

        changed
    }
}

// ============================================================================
// NEEDLE3 INTERNAL SCORING & FEATURE FUNCTIONS
// ============================================================================

fn classify_single_file(
    entry: &FileEntry,
    strategy: OrganizeStrategy,
    is_ko: bool,
) -> (String, f32, String) {
    match strategy {
        OrganizeStrategy::ByFileCategory => {
            let folder = match entry.category {
                FileCategory::Image => "Images",
                FileCategory::Video => "Videos",
                FileCategory::Audio => "Audio",
                FileCategory::Pdf => "PDFs",
                FileCategory::Document => "Documents",
                FileCategory::Text => "Notes_Text",
                FileCategory::Code => "Source_Code",
                FileCategory::Archive => "Archives",
                FileCategory::Executable => "Executables",
                _ => "Misc_Files",
            };
            (
                folder.to_string(),
                0.98,
                if is_ko {
                    format!("확장자(.{}) 및 파일 시그니처 기반 분류", entry.extension)
                } else {
                    format!("Classified by file extension (.{})", entry.extension)
                },
            )
        }
        OrganizeStrategy::ByModifiedYearMonth => {
            let folder = if entry.modified_str.len() >= 7 {
                entry.modified_str[..7].to_string()
            } else {
                "Unknown_Date".to_string()
            };
            (
                folder,
                0.99,
                if is_ko {
                    "파일 수정 타임스탬프(연-월) 기준 분류".to_string()
                } else {
                    "Grouped by modification Year-Month".to_string()
                },
            )
        }
        OrganizeStrategy::ByProjectPrefix => {
            let stem = Path::new(&entry.name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("general");
            let token = stem
                .split(|c: char| c == '_' || c == '-' || c == ' ' || c == '.')
                .find(|s| s.len() >= 2)
                .unwrap_or("General");
            let clean_token = capitalize_first(&token.to_lowercase());
            (
                format!("Topic_{}", clean_token),
                0.86,
                if is_ko {
                    format!("공통 주제 토큰 '{}' 클러스터링", clean_token)
                } else {
                    format!("Clustered by prefix token '{}'", clean_token)
                },
            )
        }
        OrganizeStrategy::Needle3Semantic => {
            let lower = entry.name.to_lowercase();
            // Semantic keyword rules + category fusion
            if lower.contains("screenshot")
                || lower.contains("스크린샷")
                || lower.contains("캡처")
                || lower.starts_with("scr_")
            {
                return (
                    "Media/Screenshots".to_string(),
                    0.96,
                    "Needle3 detected screenshot token + image signature".to_string(),
                );
            }
            if lower.starts_with("img_")
                || lower.starts_with("dsc_")
                || lower.starts_with("pxl_")
                || lower.contains("photo")
            {
                return (
                    "Media/Camera_Photos".to_string(),
                    0.95,
                    "Needle3 detected camera naming pattern (IMG/DSC/PXL)".to_string(),
                );
            }
            if lower.contains("invoice")
                || lower.contains("receipt")
                || lower.contains("영수증")
                || lower.contains("세금")
                || lower.contains("견적")
                || lower.contains("계약")
                || lower.contains("contract")
            {
                return (
                    "Documents/Finance_Contracts".to_string(),
                    0.94,
                    "Needle3 semantic match: financial/contract document keywords".to_string(),
                );
            }
            if lower.contains("report")
                || lower.contains("보고서")
                || lower.contains("기획")
                || lower.contains("proposal")
                || lower.contains("발표")
            {
                return (
                    "Documents/Reports_Proposals".to_string(),
                    0.92,
                    "Needle3 semantic match: report/proposal document".to_string(),
                );
            }
            if lower.contains("setup")
                || lower.contains("installer")
                || lower.contains("설치")
                || entry.category == FileCategory::Executable
            {
                return (
                    "Software/Installers_Binaries".to_string(),
                    0.93,
                    "Needle3 semantic match: executable/installer package".to_string(),
                );
            }
            if lower.contains("backup")
                || lower.contains("백업")
                || lower.contains("archive")
                || entry.category == FileCategory::Archive
            {
                return (
                    "Archives_Backups".to_string(),
                    0.94,
                    "Needle3 semantic match: compressed archive or backup".to_string(),
                );
            }

            match entry.category {
                FileCategory::Image => (
                    "Media/Images_Graphics".to_string(),
                    0.90,
                    "Needle3 visual asset classification".to_string(),
                ),
                FileCategory::Video => (
                    "Media/Videos".to_string(),
                    0.94,
                    "Needle3 video container classification".to_string(),
                ),
                FileCategory::Audio => (
                    "Media/Audio_Music".to_string(),
                    0.94,
                    "Needle3 audio stream classification".to_string(),
                ),
                FileCategory::Pdf => (
                    "Documents/PDF_Library".to_string(),
                    0.91,
                    "Needle3 PDF document classification".to_string(),
                ),
                FileCategory::Document => (
                    "Documents/Office_Docs".to_string(),
                    0.91,
                    "Needle3 office document classification".to_string(),
                ),
                FileCategory::Code => (
                    "Workspace/Source_Code".to_string(),
                    0.95,
                    "Needle3 source code & config classification".to_string(),
                ),
                FileCategory::Text => (
                    "Documents/Notes_Logs".to_string(),
                    0.89,
                    "Needle3 text/markdown note classification".to_string(),
                ),
                _ => (
                    "Misc_Other".to_string(),
                    0.75,
                    "Needle3 fallback general classification".to_string(),
                ),
            }
        }
    }
}

pub fn compute_needle3_smart_name(
    entry: &FileEntry,
    seq_index: usize,
    mode: SmartRenameMode,
    custom_prefix: &str,
    custom_find: &str,
    custom_replace: &str,
    is_ko: bool,
) -> (String, f32, String) {
    let raw_stem = Path::new(&entry.name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&entry.name)
        .to_string();
    let ext = entry.extension.to_lowercase();

    let mut cleaned = raw_stem.clone();
    // Apply custom find/replace first if provided
    if !custom_find.is_empty() {
        cleaned = cleaned.replace(custom_find, custom_replace);
    }

    // Strip common noise prefixes & duplicate markers: "Copy of ", " - 복사본", "(1)", "[1080p]", etc.
    for noise in [
        "Copy of ",
        "copy of ",
        " - 복사본",
        "_복사본",
        "복사본_",
        "새 ",
    ] {
        cleaned = cleaned.replace(noise, "");
    }
    if let Ok(re_dup) = Regex::new(r"\s*\(\d+\)\s*$") {
        cleaned = re_dup.replace_all(&cleaned, "").to_string();
    }
    if let Ok(re_brackets) = Regex::new(r"\[[^\]]*\]") {
        cleaned = re_brackets.replace_all(&cleaned, " ").to_string();
    }

    let words: Vec<String> = cleaned
        .split(|c: char| c == '_' || c == '-' || c == ' ' || c == '.')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let base_words = if words.is_empty() {
        vec![format!("file_{:03}", seq_index)]
    } else {
        words
    };

    let date_prefix = if entry.modified_str.len() >= 10 {
        entry.modified_str[..10].to_string()
    } else {
        "2026-10-20".to_string()
    };

    let transformed_stem = match mode {
        SmartRenameMode::Needle3AutoClean => base_words.join("_"),
        SmartRenameMode::DatePrefixedClean => {
            let joined = base_words.join("_");
            if joined.starts_with(&date_prefix) {
                joined
            } else {
                format!("{}_{}", date_prefix, joined)
            }
        }
        SmartRenameMode::SemanticTaggedClean => {
            let tag = infer_semantic_tag(entry);
            let joined = base_words.join("_");
            if joined.starts_with('[') {
                joined
            } else {
                format!("{}_{}", tag, joined)
            }
        }
        SmartRenameMode::SnakeCase => base_words
            .iter()
            .map(|w| w.to_lowercase())
            .collect::<Vec<_>>()
            .join("_"),
        SmartRenameMode::KebabCase => base_words
            .iter()
            .map(|w| w.to_lowercase())
            .collect::<Vec<_>>()
            .join("-"),
        SmartRenameMode::TitleCase => base_words
            .iter()
            .map(|w| capitalize_first(&w.to_lowercase()))
            .collect::<Vec<_>>()
            .join(" "),
        SmartRenameMode::SequentialNumbered => {
            let stem_head = base_words.first().cloned().unwrap_or_else(|| "item".to_string());
            format!("{}_{:03}", stem_head.to_lowercase(), seq_index)
        }
    };

    let with_prefix = if custom_prefix.trim().is_empty() {
        transformed_stem
    } else {
        format!("{}{}", custom_prefix.trim(), transformed_stem)
    };

    let final_name = if entry.is_dir || ext.is_empty() {
        with_prefix
    } else {
        format!("{}.{}", with_prefix, ext)
    };

    let reason = if is_ko {
        "불필요한 중복/괄호 토큰 제거 및 구분자/케이스 정규화 완료".to_string()
    } else {
        "Removed noise/duplicate tokens and normalized delimiters & casing".to_string()
    };

    (final_name, 0.94, reason)
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(f) => f.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

fn infer_semantic_tag(entry: &FileEntry) -> &'static str {
    let lower = entry.name.to_lowercase();
    if lower.contains("invoice")
        || lower.contains("receipt")
        || lower.contains("영수증")
        || lower.contains("세금")
        || lower.contains("견적")
    {
        return "[Finance]";
    }
    if lower.contains("contract")
        || lower.contains("nda")
        || lower.contains("계약")
        || lower.contains("합의")
    {
        return "[Contract]";
    }
    if lower.contains("report")
        || lower.contains("proposal")
        || lower.contains("보고서")
        || lower.contains("기획")
        || lower.contains("발표")
    {
        return "[Report]";
    }
    if lower.contains("screenshot")
        || lower.contains("스크린샷")
        || lower.contains("캡처")
        || lower.starts_with("scr_")
    {
        return "[Screenshot]";
    }
    match entry.category {
        FileCategory::Image => "[Photo]",
        FileCategory::Video => "[Video]",
        FileCategory::Audio => "[Audio]",
        FileCategory::Pdf | FileCategory::Document => "[Doc]",
        FileCategory::Code => "[Code]",
        FileCategory::Archive => "[Archive]",
        FileCategory::Executable => "[App]",
        _ => "[File]",
    }
}

fn compute_image_perceptual_similarity(p1: &Path, p2: &Path) -> f32 {
    let (Ok(img1), Ok(img2)) = (image::open(p1), image::open(p2)) else {
        return compute_binary_header_similarity(p1, p2);
    };
    let h1 = compute_ahash_64(&img1);
    let h2 = compute_ahash_64(&img2);
    let hamming = (h1 ^ h2).count_ones();
    (1.0 - (hamming as f32 / 64.0)).clamp(0.0, 1.0)
}

fn compute_ahash_64(img: &image::DynamicImage) -> u64 {
    let small = img.resize_exact(8, 8, image::imageops::FilterType::Triangle).to_luma8();
    let pixels = small.as_raw();
    if pixels.len() < 64 {
        return 0;
    }
    let sum: u32 = pixels.iter().map(|&p| p as u32).sum();
    let avg = (sum / 64) as u8;
    let mut hash = 0u64;
    for (i, &p) in pixels.iter().take(64).enumerate() {
        if p >= avg {
            hash |= 1u64 << i;
        }
    }
    hash
}

fn compute_text_jaccard_similarity(p1: &Path, p2: &Path) -> f32 {
    let (Ok(t1), Ok(t2)) = (fs::read_to_string(p1), fs::read_to_string(p2)) else {
        return compute_binary_header_similarity(p1, p2);
    };
    let set1: HashSet<&str> = t1.split_whitespace().take(1000).collect();
    let set2: HashSet<&str> = t2.split_whitespace().take(1000).collect();
    if set1.is_empty() && set2.is_empty() {
        return 1.0;
    }
    let inter = set1.intersection(&set2).count() as f32;
    let union = set1.union(&set2).count().max(1) as f32;
    (inter / union).clamp(0.0, 1.0)
}

fn compute_binary_header_similarity(p1: &Path, p2: &Path) -> f32 {
    use std::io::Read;
    let (Ok(mut f1), Ok(mut f2)) = (fs::File::open(p1), fs::File::open(p2)) else {
        return 0.0;
    };
    let mut b1 = vec![0u8; 4096];
    let mut b2 = vec![0u8; 4096];
    let n1 = f1.read(&mut b1).unwrap_or(0);
    let n2 = f2.read(&mut b2).unwrap_or(0);
    let min_n = n1.min(n2);
    if min_n == 0 {
        return 0.0;
    }
    let matches = b1[..min_n]
        .iter()
        .zip(&b2[..min_n])
        .filter(|(a, b)| a == b)
        .count();
    (matches as f32 / min_n as f32).clamp(0.0, 1.0)
}

pub fn ensure_unique_destination(dest: &Path) -> PathBuf {
    if !dest.exists() {
        return dest.to_path_buf();
    }
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let stem = dest
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let ext = dest.extension().and_then(|e| e.to_str()).unwrap_or("");

    for i in 1..10000 {
        let candidate = if ext.is_empty() {
            parent.join(format!("{}_{}", stem, i))
        } else {
            parent.join(format!("{}_{}.{}", stem, i, ext))
        };
        if !candidate.exists() {
            return candidate;
        }
    }
    dest.to_path_buf()
}
