use crate::ai_connection::{AiFeature, ConnectionHealth};
use crate::ai_runtime::{
    builtin_conflict_templates, builtin_organize_templates, builtin_rename_templates,
    BuiltInOrganizeTemplate, ModelInstallerHub,
};
use crate::classify::{self, FileFacts, Guess, Progress, Route, Source};
use crate::config::{AiConfig, ConflictCriterion, FeatureRoute, Language, NoticeHide};
use crate::fs_engine::{
    compute_checksums, copy_path_recursive, format_bytes, kept_link_copy, lost_link_copy,
    move_path, settled_kept_path, EntryStamp, FileCategory, FileEntry, LinkCopyReclaim,
};
use crate::i18n::I18n;
use crate::llm::manifest::Feature;
use crate::notice_queue::{Dedup, NoticeClass, NoticeKind, NoticeQueue, Post};
use crate::ui_icons::VectorIcon;
use crate::ui_kit::{chip, Tone};
use crate::vision::{self, Blocked, Limits, Task};
use chrono::{DateTime, Local};
use eframe::egui;
use regex::Regex;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// ============================================================================
// 1. AUTO FOLDER CLASSIFICATION (자동 폴더 분류)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrganizeStrategy {
    TemplateRules,
    ByFileCategory,
    ByModifiedYearMonth,
    ByProjectPrefix,
}

impl OrganizeStrategy {
    /// Every strategy the organize tab offers, in the order the tab shows them.
    pub const ALL: [Self; 4] = [
        Self::TemplateRules,
        Self::ByFileCategory,
        Self::ByModifiedYearMonth,
        Self::ByProjectPrefix,
    ];

    pub fn label(&self, is_ko: bool) -> &'static str {
        self.name(&I18n::ko_or_en(is_ko))
    }

    pub fn name(&self, i18n: &I18n) -> &'static str {
        i18n.pick(match self {
            Self::TemplateRules => [
                "🗂 템플릿 규칙 분류 (이름 키워드+종류)",
                "🗂 Template Rule Classify (name keywords + type)",
                "🗂 テンプレートのルールで分類 (名前のキーワード+種類)",
                "🗂 按模板规则分类 (名称关键词+类型)",
                "🗂 Clasificar por plantilla (palabras del nombre + tipo)",
                "🗂 Nach Vorlagenregeln (Namensstichwörter + Art)",
            ],
            Self::ByFileCategory => [
                "📂 파일 종류별 분류 (이미지/문서/코드/미디어)",
                "📂 By File Category",
                "📂 ファイルの種類別",
                "📂 按文件类型",
                "📂 Por tipo de archivo",
                "📂 Nach Dateiart",
            ],
            Self::ByModifiedYearMonth => [
                "📅 수정 연월별 분류 (YYYY-MM)",
                "📅 By Modified Date (YYYY-MM)",
                "📅 更新年月別 (YYYY-MM)",
                "📅 按修改年月 (YYYY-MM)",
                "📅 Por fecha de modificación (AAAA-MM)",
                "📅 Nach Änderungsmonat (JJJJ-MM)",
            ],
            Self::ByProjectPrefix => [
                "🏷 파일명 첫 단어(접두어)별 분류",
                "🏷 By Filename Prefix (first word)",
                "🏷 ファイル名の最初の単語別",
                "🏷 按文件名首词 (前缀)",
                "🏷 Por prefijo del nombre (primera palabra)",
                "🏷 Nach Namenspräfix (erstes Wort)",
            ],
        })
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
    /// Who picked `target_subfolder`: the rules or an AI.
    pub source: Source,
    /// A confident rule result an AI disagreed with: the AI's folder. The plan keeps
    /// the rule result; the row is marked for review.
    pub ai_conflict: Option<String>,
}

/// A classification already taken from its worker, not yet put on the screen.
struct HeldClassify {
    window_id: Option<usize>,
    dir: PathBuf,
    out: classify::Outcome,
    /// [`Needle3Engine::organize_generation`] when this answer was received.
    /// Flush drops the screen update when the plan has been rebuilt since.
    generation: u64,
}

/// Image names already taken from their worker, not yet put on the screen.
struct HeldImages {
    window_id: Option<usize>,
    out: vision::Outcome,
}

/// An AI classification of the shown plan, running on a worker thread.
struct OrganizeJob {
    progress: Arc<Progress>,
    /// Set once by the worker.
    result: Arc<Mutex<Option<classify::Outcome>>>,
    total: usize,
    dir: PathBuf,
    /// The connection and host an external run sends to; `None` for the local model.
    consent: Option<classify::ConsentScope>,
    /// The window that asked. `None` when the caller is not a window (tests).
    window_id: Option<usize>,
}

/// What the image naming bar asked for this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImageNamesAsk {
    Nothing,
    Start,
    Install,
}

/// The files of a fresh template plan, waiting for `render_window` (it has the AI
/// settings) to start their classification.
struct PendingClassify {
    files: Vec<FileFacts>,
    dir: PathBuf,
    /// The window that asked for the plan. `None` outside a window.
    window_id: Option<usize>,
}

// ============================================================================
// 2. SMART BATCH RENAME (파일 이름 일괄 자동 정리)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmartRenameMode {
    AutoClean,
    DatePrefixedClean,
    SemanticTaggedClean,
    DateTaggedClean,
    SnakeCase,
    KebabCase,
    TitleCase,
    SequentialNumbered,
    /// A name suggested by the image model from what each image shows.
    ImageContent,
}

impl SmartRenameMode {
    pub fn label(&self, is_ko: bool) -> &'static str {
        self.name(&I18n::ko_or_en(is_ko))
    }

    pub fn name(&self, i18n: &I18n) -> &'static str {
        i18n.pick(match self {
            Self::AutoClean => [
                "✨ 불필요 토큰 제거 & 표준화",
                "✨ Auto Clean & Normalize",
                "✨ 不要な語を除いて標準化",
                "✨ 去除多余标记并规范化",
                "✨ Limpiar y normalizar",
                "✨ Bereinigen und vereinheitlichen",
            ],
            Self::DatePrefixedClean => [
                "📅 날짜 접두어 + 클린 파일명 (YYYY-MM-DD_name)",
                "📅 Date-Prefixed Clean (YYYY-MM-DD_name)",
                "📅 日付の接頭辞 + 整理した名前 (YYYY-MM-DD_name)",
                "📅 日期前缀 + 整理后的名称 (YYYY-MM-DD_name)",
                "📅 Prefijo de fecha + nombre limpio (AAAA-MM-DD_nombre)",
                "📅 Datumspräfix + bereinigter Name (JJJJ-MM-TT_name)",
            ],
            Self::SemanticTaggedClean => [
                "🏷 키워드 태그 부여 ([분류]_파일명)",
                "🏷 Keyword Tag ([Tag]_name)",
                "🏷 キーワードタグを付ける ([タグ]_name)",
                "🏷 添加关键词标签 ([标签]_name)",
                "🏷 Etiqueta por palabra clave ([Etiqueta]_nombre)",
                "🏷 Stichwort-Tag ([Tag]_name)",
            ],
            Self::DateTaggedClean => [
                "🗂 날짜 + 키워드 태그 (YYYY-MM-DD_[분류]_파일명)",
                "🗂 Date + Keyword Tag (YYYY-MM-DD_[Tag]_name)",
                "🗂 日付 + キーワードタグ (YYYY-MM-DD_[タグ]_name)",
                "🗂 日期 + 关键词标签 (YYYY-MM-DD_[标签]_name)",
                "🗂 Fecha + etiqueta (AAAA-MM-DD_[Etiqueta]_nombre)",
                "🗂 Datum + Stichwort-Tag (JJJJ-MM-TT_[Tag]_name)",
            ],
            Self::SnakeCase => [
                "🐍 스네이크 케이스 (snake_case)",
                "🐍 snake_case",
                "🐍 スネークケース (snake_case)",
                "🐍 蛇形命名 (snake_case)",
                "🐍 snake_case",
                "🐍 snake_case",
            ],
            Self::KebabCase => [
                "🍢 케밥 케이스 (kebab-case)",
                "🍢 kebab-case",
                "🍢 ケバブケース (kebab-case)",
                "🍢 短横线命名 (kebab-case)",
                "🍢 kebab-case",
                "🍢 kebab-case",
            ],
            Self::TitleCase => [
                "🔤 타이틀 케이스 (Title Case)",
                "🔤 Title Case",
                "🔤 タイトルケース (Title Case)",
                "🔤 标题大小写 (Title Case)",
                "🔤 Mayúsculas iniciales (Title Case)",
                "🔤 Wortanfänge groß (Title Case)",
            ],
            Self::SequentialNumbered => [
                "🔢 일련번호 정렬 (prefix_001, 002...)",
                "🔢 Sequential Numbered (prefix_001...)",
                "🔢 連番 (prefix_001, 002...)",
                "🔢 序号排列 (prefix_001, 002...)",
                "🔢 Numeración secuencial (prefijo_001...)",
                "🔢 Fortlaufend nummeriert (präfix_001...)",
            ],
            Self::ImageContent => [
                "🖼 이미지 내용으로 이름 추천 (AI)",
                "🖼 Name from image content (AI)",
                "🖼 画像の内容から名前を提案 (AI)",
                "🖼 按图像内容推荐名称 (AI)",
                "🖼 Nombre según el contenido de la imagen (IA)",
                "🖼 Name aus dem Bildinhalt (KI)",
            ],
        })
    }
}

/// How many rename conditions one preview may stack (Elektro, 2026-11-05).
///
/// An 11th step is refused by [`Needle3Engine::add_rename_step`] and ignored by
/// [`fold_rename_steps`]. Empty `rename_steps` is not zero conditions: the bar
/// is that one step. See [`Needle3Engine::steps_to_fold`].
const MAX_RENAME_STEPS: usize = 10;

/// One rename condition folded onto a file name.
///
/// Every [`SmartRenameMode`] is allowed, including find/replace and prefix.
/// [`fold_rename_steps`] runs the list. Collision suffixes stay outside the fold.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RenameStep {
    mode: SmartRenameMode,
    prefix: String,
    find: String,
    replace: String,
}

#[derive(Debug, Clone)]
pub struct RenameProposal {
    /// Path on disk. Unchanged until Apply.
    pub original_path: PathBuf,
    /// Name on disk. Unchanged until Apply.
    pub original_name: String,
    /// Final suggestion after folding the steps onto [`Self::original_name`].
    pub proposed_name: String,
    pub proposed_path: PathBuf,
    pub confidence: f32,
    pub reason: String,
    pub selected: bool,
    /// Skipped at apply time when the target exists then (names from an AI).
    pub never_overwrite: bool,
    /// This row's name was already changed before the suggestion shown here.
    ///
    /// The flag is the OR of two marks. A session Apply remembers the file in
    /// `rename_session_paths` while the process is up (a folder or tab switch
    /// does not clear it). An earlier stacked step sets it when the name
    /// entering the last folded step is no longer the disk name. The preview
    /// grid is the only place it is shown.
    pub prior_step_changed: bool,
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
        self.name(&I18n::ko_or_en(is_ko))
    }

    pub fn name(&self, i18n: &I18n) -> &'static str {
        i18n.pick(match self {
            Self::Skip => [
                "⏭ 건너뛰기",
                "⏭ Skip",
                "⏭ スキップ",
                "⏭ 跳过",
                "⏭ Omitir",
                "⏭ Überspringen",
            ],
            Self::OverwriteWithSource => [
                "🔄 새 파일로 덮어쓰기",
                "🔄 Replace with the new file",
                "🔄 新しいファイルで置き換え",
                "🔄 用新文件覆盖",
                "🔄 Reemplazar con el archivo nuevo",
                "🔄 Durch die neue Datei ersetzen",
            ],
            Self::KeepBothWithSuffix => [
                "📑 둘 다 남기기 (이름 바꾸기)",
                "📑 Keep both (rename)",
                "📑 両方残す (名前を変える)",
                "📑 两者都保留 (重命名)",
                "📑 Conservar ambos (cambiar el nombre)",
                "📑 Beide behalten (umbenennen)",
            ],
        })
    }
}

/// Which side is newer. `clock_text` writes `%Y-%m-%d %H:%M:%S`, so the
/// strings sort. `-` is unknown and is not marked.
fn conflict_source_is_newer(source_modified: &str, dest_modified: &str) -> Option<bool> {
    if source_modified == "-" || dest_modified == "-" || source_modified == dest_modified {
        None
    } else {
        Some(source_modified > dest_modified)
    }
}

#[cfg(test)]
mod conflict_time_tests {
    use super::conflict_source_is_newer;

    #[test]
    fn the_newer_card_follows_the_clock_string() {
        assert_eq!(
            conflict_source_is_newer("2024-02-01 00:00:00", "2024-01-01 00:00:00"),
            Some(true)
        );
        assert_eq!(
            conflict_source_is_newer("2024-01-01 00:00:00", "2024-02-01 00:00:00"),
            Some(false)
        );
        assert_eq!(conflict_source_is_newer("-", "2024-01-01 00:00:00"), None);
        assert_eq!(
            conflict_source_is_newer("2024-01-01 00:00:00", "2024-01-01 00:00:00"),
            None
        );
    }
}

/// Where a conflict row came from.
///
/// A scan and a copy or move are one value. A row cannot be both, and a copy
/// or move cannot forget the window that queued it. Closing that window drops
/// the row and does not move the file. A scan drops its own rows and leaves
/// the copy or move rows, including after the pin breaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictTag {
    /// A pair recorded by [`Needle3Engine::scan_folder_for_conflicts`].
    Scan,
    /// Queued by a copy or move.
    ///
    /// `queued_by` is the window that started it. `None` was not opened from
    /// a window, so closing a window does not drop it.
    CopyMove { queued_by: Option<usize> },
}

impl ConflictTag {
    pub fn is_copy_move(self) -> bool {
        matches!(self, Self::CopyMove { .. })
    }

    pub fn is_scan(self) -> bool {
        matches!(self, Self::Scan)
    }

    /// The window that queued a copy or move. A scan row has none.
    pub fn queued_by(self) -> Option<usize> {
        match self {
            Self::CopyMove { queued_by } => queued_by,
            Self::Scan => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ConflictItemAnalysis {
    pub source_path: PathBuf,
    pub dest_path: PathBuf,
    /// The source file when this conflict was recorded. Apply refuses the item
    /// when that file is gone or another file has the name.
    pub source_stamp: Option<EntryStamp>,
    /// The destination when this conflict was recorded. An overwrite refuses
    /// the item when that file changed afterwards.
    pub dest_stamp: Option<EntryStamp>,
    pub file_name: String,
    pub is_move_op: bool,
    pub source_size: u64,
    pub dest_size: u64,
    pub source_modified: String,
    pub dest_modified: String,
    /// Birth time when the volume stores one. `-` when it does not.
    pub source_created: String,
    pub dest_created: String,
    pub exact_sha256_match: bool,
    pub content_similarity: f32, // 0.0 .. 1.0 (hash, image perceptual aHash, or text Jaccard)
    pub recommended_decision: ConflictDecision,
    pub chosen_decision: ConflictDecision,
    pub confidence: f32,
    pub explanation: String,
    /// Scan, or a copy or move and the window that queued it.
    ///
    /// The window is part of the copy-or-move value. Closing that window drops
    /// the row and does not move the file. A scan cannot carry a window, and a
    /// copy or move cannot be mistaken for a scan row.
    pub tag: ConflictTag,
    /// Apply refused this overwrite because a symlink, junction, or other
    /// reparse point sits on the path. The link was not followed.
    ///
    /// This is not part of [`ConflictTag`]. The tag says where the row came
    /// from. This says why the last apply left it in the list.
    pub through_link: bool,
}

/// Why apply will not move or copy this conflict.
enum ConflictSkip {
    /// The recorded file is missing or a different file is there now.
    Changed,
    /// An overwrite has no file id (FAT, exFAT, some network volumes).
    Unidentified,
}

/// The source is missing or is another file, or an overwrite's destination
/// changed after the analysis. An overwrite also refuses a stamp that has
/// only a size and a modified time. A chosen skip is not this.
fn conflict_skip(item: &ConflictItemAnalysis) -> Option<ConflictSkip> {
    if item.chosen_decision == ConflictDecision::OverwriteWithSource {
        return conflict_blocks_replace(item);
    }
    let source_same = item
        .source_stamp
        .as_ref()
        .is_some_and(|stamp| stamp.same_file(&item.source_path));
    if source_same {
        None
    } else {
        Some(ConflictSkip::Changed)
    }
}

/// An overwrite, and “resolve for me” for a file, which may replace the
/// destination. A missing file id is refused. A source that is gone or is
/// another file is refused. A destination whose size or modified time changed
/// is refused.
fn conflict_blocks_replace(item: &ConflictItemAnalysis) -> Option<ConflictSkip> {
    if !stamps_have_identity(item) {
        return Some(ConflictSkip::Unidentified);
    }
    let source_same = item
        .source_stamp
        .as_ref()
        .is_some_and(|stamp| stamp.same_file(&item.source_path));
    if !source_same {
        return Some(ConflictSkip::Changed);
    }
    if item
        .dest_stamp
        .as_ref()
        .is_some_and(|stamp| stamp.unchanged(&item.dest_path))
    {
        None
    } else {
        Some(ConflictSkip::Changed)
    }
}

/// Writes the criterion the radios just selected. The in-memory value is
/// already updated; this stores it with the rest of the settings file.
fn save_conflict_criterion(criterion: ConflictCriterion) {
    let mut stored = crate::config::AppConfig::load();
    stored.ai.conflict_auto_criterion = criterion;
    let _ = stored.save();
}

/// “Resolve for me” for one list item.
///
/// A folder is only checked as that folder: the same directory must still be
/// there. A file inside can change after the window opens, and the folder's
/// modified time moves with it. That is not a refusal. The merge judges each
/// file by the dates it has when the merge reaches it, and the loser is moved
/// aside rather than deleted. A file pair still uses [`conflict_blocks_replace`].
fn conflict_blocks_auto(item: &ConflictItemAnalysis) -> Option<ConflictSkip> {
    if !stamps_have_identity(item) {
        return Some(ConflictSkip::Unidentified);
    }
    let source_same = item
        .source_stamp
        .as_ref()
        .is_some_and(|stamp| stamp.same_file(&item.source_path));
    if !source_same {
        return Some(ConflictSkip::Changed);
    }
    let both_dirs = std::fs::symlink_metadata(&item.source_path)
        .is_ok_and(|meta| crate::conflict_resolve::metadata_is_real_dir(&meta))
        && std::fs::symlink_metadata(&item.dest_path)
            .is_ok_and(|meta| crate::conflict_resolve::metadata_is_real_dir(&meta));
    if !both_dirs {
        return conflict_blocks_replace(item);
    }
    let dest_same = item
        .dest_stamp
        .as_ref()
        .is_some_and(|stamp| stamp.same_file(&item.dest_path));
    if dest_same {
        None
    } else {
        Some(ConflictSkip::Changed)
    }
}

/// Both sides have a device and inode, or a Windows file id. Size and
/// modified time can match a different file, so they do not allow an overwrite.
fn stamps_have_identity(item: &ConflictItemAnalysis) -> bool {
    item.source_stamp
        .as_ref()
        .is_some_and(EntryStamp::has_identity)
        && item
            .dest_stamp
            .as_ref()
            .is_some_and(EntryStamp::has_identity)
}

fn conflict_result_notice(
    i18n: &I18n,
    resolved: usize,
    skipped_changed: usize,
    skipped_unidentified: usize,
    failed: &[String],
) -> (NoticeClass, bool, String) {
    let skips = conflict_skip_text(i18n, skipped_changed, skipped_unidentified);
    if failed.is_empty() && resolved == 0 && !skips.is_empty() {
        return (NoticeClass::Success, false, skips);
    }
    let mut text = if failed.is_empty() {
        i18n.status_conflicts_resolved(resolved)
    } else {
        i18n.status_conflicts_partial(resolved, &failed.join(", "))
    };
    if !skips.is_empty() {
        text.push(' ');
        text.push_str(&skips);
    }
    let class = if failed.is_empty() {
        NoticeClass::Success
    } else {
        NoticeClass::Attention
    };
    (class, !failed.is_empty(), text)
}

fn auto_result_notice(
    i18n: &I18n,
    counts: &crate::conflict_auto::Counts,
    resolved: usize,
    skipped_changed: usize,
    skipped_unidentified: usize,
    failed: &[String],
) -> (NoticeClass, bool, String) {
    let mut parts = Vec::new();
    if counts.moved > 0 {
        parts.push(i18n.conflict_auto_moved_notice(counts.moved));
    }
    if counts.skipped_same > 0 {
        parts.push(i18n.conflict_auto_skipped_same(counts.skipped_same));
    }
    if counts.kept_both > 0 {
        parts.push(i18n.conflict_auto_kept_both(counts.kept_both));
    }
    if counts.created_fallback > 0 {
        parts.push(i18n.conflict_auto_created_fallback(counts.created_fallback));
    }
    let skips = conflict_skip_text(i18n, skipped_changed, skipped_unidentified);
    if !skips.is_empty() {
        parts.push(skips);
    }
    if !failed.is_empty() {
        parts.push(i18n.status_conflicts_partial(resolved, &failed.join(", ")));
    }
    // A pass that only left the destination in place (a copy whose source
    // lost, for example) still needs a line, or the window looks idle.
    let text = if parts.is_empty() {
        i18n.status_conflicts_resolved(resolved)
    } else {
        parts.join(" ")
    };
    let class = if failed.is_empty() {
        NoticeClass::Success
    } else {
        NoticeClass::Attention
    };
    (class, !failed.is_empty(), text)
}

struct ConflictOutcome {
    resolved: usize,
    skipped_changed: usize,
    skipped_unidentified: usize,
    failures: Vec<(String, crate::fs_engine::CopyReport)>,
    /// Set by “resolve for me”. A refresh keeps these sentences when it
    /// rewrites the notice to name a link copy that was left behind.
    auto_counts: Option<crate::conflict_auto::Counts>,
    /// `.conflicts` folders this pass parked into. The refresh rewrite keeps
    /// the count when more than one folder received a file.
    park_folders: usize,
}

fn append_park_folders(i18n: &I18n, text: &mut String, n: usize) {
    if n <= 1 {
        return;
    }
    if !text.is_empty() {
        text.push(' ');
    }
    text.push_str(&i18n.conflict_park_folders(n));
}

fn conflict_failure_name(
    i18n: &I18n,
    file_name: String,
    err: &crate::fs_engine::CopyReport,
    reports: &[LinkCopyReclaim],
) -> String {
    if let Some(kept) = kept_link_copy(err) {
        let staged = settled_kept_path(&kept, reports);
        return i18n.status_link_copy_kept(
            &staged.display().to_string(),
            &kept.link_name,
            &kept.target,
        );
    }
    if let Some(lost) = lost_link_copy(err) {
        return i18n.status_link_copy_lost(&lost.link_name);
    }
    format!("{file_name}: {}", i18n.copy_error(err))
}

fn conflict_skip_text(i18n: &I18n, skipped_changed: usize, skipped_unidentified: usize) -> String {
    let mut text = String::new();
    if skipped_changed > 0 {
        text.push_str(&i18n.status_conflicts_changed(skipped_changed));
    }
    if skipped_unidentified > 0 {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&i18n.status_conflicts_unidentified(skipped_unidentified));
    }
    text
}

pub struct Needle3Engine {
    pub open_modal: bool,
    pub active_tab: usize, // 0: Auto Organize, 1: Batch Rename, 2: Conflict Resolver, 3: Model Downloads
    pub runtime: ModelInstallerHub,
    // Organize state
    pub active_organize_template_idx: usize,
    pub organize_strategy: OrganizeStrategy,
    pub organize_proposals: Vec<OrganizeProposal>,
    pub organize_undo_stack: Vec<Vec<(PathBuf, PathBuf)>>,
    organize_undo_seq: Vec<u64>,
    /// One line about the last AI classification (why rules were used, …).
    pub organize_note: Option<String>,
    /// The note is about a local model that is missing or damaged.
    organize_install_hint: bool,
    /// The last classification stopped because its consent was revoked.
    pub organize_consent_revoked: bool,
    organize_pending: Option<PendingClassify>,
    organize_job: Option<OrganizeJob>,
    /// Bumped each time the organize plan is rebuilt. A held answer is drawn
    /// only when the plan is still the one this number names.
    organize_generation: u64,
    /// Shared with the large-AI agent, so a connection that failed there waits here too.
    pub health: ConnectionHealth,
    // Rename state
    pub active_rename_template_idx: usize,
    pub rename_mode: SmartRenameMode,
    pub rename_custom_prefix: String,
    pub rename_custom_find: String,
    pub rename_custom_replace: String,
    pub rename_proposals: Vec<RenameProposal>,
    pub rename_undo_stack: Vec<Vec<(PathBuf, PathBuf)>>,
    rename_undo_seq: Vec<u64>,
    /// Failures from the last organize or rename undo. Ctrl+Z reads this.
    pub last_undo_failures: usize,
    /// Stacked steps for the preview, length 0..=[`MAX_RENAME_STEPS`].
    ///
    /// Empty means the bar (mode, prefix, find, replace) is the single step.
    /// The grid then tracks the bar, and nothing is stored. That is the PR-4
    /// preview. Once a step is stored, this list is the whole fold: the bar is
    /// only a draft until Add step or an edit writes it in. Add, edit, and
    /// delete refresh the preview and do not rename.
    rename_steps: Vec<RenameStep>,
    /// `Some(index)` while the bar is editing `rename_steps[index]`.
    /// Bar changes write through and refresh the preview. They do not rename.
    rename_step_edit: Option<usize>,
    /// Apply was clicked and is waiting for confirm. Disk and proposals stay.
    rename_apply_armed: bool,
    /// Files this process has already renamed with Apply, at their current path.
    /// Memory only: nothing is written to disk for the mark. Undo moves the path
    /// but does not forget that the session applied a rename (Elektro #4).
    /// A folder change or a Needle3 tab change does not clear the set.
    rename_session_paths: HashSet<PathBuf>,
    /// The folder already scanned for the rename tab's current visit. Cleared
    /// when that tab is hidden and after Apply or Undo, so opening the tab
    /// again looks for temps a later Apply left behind. A scan that found
    /// nothing, or one that could not move a temp, still counts until the
    /// visit ends, so an open tab does not scan every frame.
    rename_orphan_visit: Option<PathBuf>,
    /// Temps this process already failed to put back or move aside. Not
    /// cleared when the visit ends: a later visit skips them instead of
    /// reading them again. The next launch starts empty and may try once more.
    rename_orphan_failed: HashSet<String>,
    /// Names the image model suggested, per image (or why it gave none).
    image_names: HashMap<PathBuf, Result<String, String>>,
    image_names_job: Option<vision::Running>,
    /// The window that asked for the names currently running.
    image_names_window: Option<usize>,
    /// One line about the last image naming run (stopped, cancelled, …).
    pub image_names_note: Option<String>,
    image_names_install_hint: bool,
    /// Why images cannot be named now (this frame).
    image_names_blocked: Option<Blocked>,
    image_names_ask: ImageNamesAsk,
    // Conflict state
    pub active_conflict_template_idx: usize,
    pub pending_conflicts: Vec<ConflictItemAnalysis>,
    /// The one status line at the top of this window. Notices wait their
    /// turn instead of replacing each other.
    notice_queue: NoticeQueue,
    /// `pending-notices.json`, when this session has a data folder.
    notice_path: Option<PathBuf>,
    /// The primary file must not be opened for writing. It could not be read,
    /// or it is damaged and could not be moved aside. New attention notices
    /// go to the `.held` file beside it.
    notice_store_blocked: bool,
    /// The primary file could not be read. Distinct from
    /// [`Self::notice_store_blocked`]: a damaged file left in place is blocked
    /// too, but its startup sentence is the backup failure, not the read failure.
    notice_read_failed: bool,
    /// The side file itself could not be read or moved aside. Do not replace
    /// or delete it. Together with a blocked primary, a save can only warn.
    held_preserve: bool,
    /// The `.held` file contributed notices at load.
    notice_held_restored: bool,
    /// Bookkeeping from the files loaded this session.
    primary_generation: u64,
    absorbed_held: u64,
    absorbed_zero: bool,
    saw_generation_zero_held: bool,
    held_generation: u64,
    retired_ids: HashSet<String>,
    loaded_ids: HashSet<String>,
    /// The last save of the notice file failed. `None` after a save that
    /// wrote what it was asked to write.
    notice_save_error: Option<String>,
    /// The "could not save" warning is already in the queue.
    notice_save_warned: bool,
    /// Language for that warning. The app sets it from the user's settings.
    notice_lang: crate::config::Language,
    /// Set when a damaged notice file could not be moved aside. The original
    /// path must not be replaced.
    notice_backup_error: Option<String>,
    /// The window the next organize or image-name request belongs to.
    origin: Option<usize>,
    /// The window that opened this modal. `None` when a test raised the flag
    /// with no window. A different window replaces it and drops the old plan.
    modal_opener: Option<usize>,
    /// `(window_id, folder)` the organize and rename plans were built from.
    /// Cleared when that window's active folder changes, until the next generate.
    plan_pin: Option<(usize, PathBuf)>,
    /// The plan was dropped. An image-name result must not rebuild it onto
    /// whatever folder is on screen now.
    plan_dropped: bool,
    /// The folder `render_window` was asked to show. Rename generate uses it
    /// when the listing has no file to take a parent from. Execute treats it
    /// as the hint folder.
    shown_folder: Option<PathBuf>,
    /// The window whose folder this frame passes into [`Self::render_window`].
    /// A conflict list that opens the modal again, with no opener, binds to this.
    drawing_window: Option<usize>,
    /// The app sets this while a child window can still press ✕ later in the
    /// frame. A finished result is held, then shown or dropped after that press.
    pub(crate) postpone_screen: bool,
    held_classify: Option<HeldClassify>,
    held_images: Option<HeldImages>,
    /// Windows still open, set by the app each frame. `None` outside a frame.
    open_windows: Option<Vec<usize>>,
    /// Test clock for the success auto-close. Production leaves this empty
    /// and uses [`Instant::now`].
    /// The last conflict apply, so a refresh can name the path that remains.
    last_conflict: Option<ConflictOutcome>,
    /// Times [`Self::apply_conflict_resolutions`] has run. A cut paste that
    /// opened this list waits for the count to move before clearing the clipboard.
    conflict_applies: u64,
    /// Times the conflict list was closed without applying. A cut paste that
    /// opened the list ends on this, the same as a finished skip.
    conflict_cancels: u64,
    /// The Cancel button asked to drop the list. Applied after the window.
    conflict_cancel_requested: bool,
    /// Each “resolve for me” pass, newest last. Undo pops one.
    conflict_auto_undo: Vec<crate::conflict_auto::AutoUndo>,
    /// `.conflicts` from the latest pass that parked a loser. The open button
    /// uses it. A pass that parked nothing leaves the previous folder.
    auto_conflicts_dir: Option<PathBuf>,
    /// Every `.conflicts` folder from that pass. The open button opens each
    /// one that is still a folder.
    auto_conflicts_dirs: Vec<PathBuf>,
    #[cfg(test)]
    notice_clock: Option<Instant>,
}

impl Default for Needle3Engine {
    fn default() -> Self {
        Self {
            open_modal: false,
            active_tab: 0,
            runtime: ModelInstallerHub::default(),
            active_organize_template_idx: 0,
            organize_strategy: OrganizeStrategy::TemplateRules,
            organize_proposals: Vec::new(),
            organize_undo_stack: Vec::new(),
            organize_undo_seq: Vec::new(),
            organize_note: None,
            organize_install_hint: false,
            organize_consent_revoked: false,
            organize_pending: None,
            organize_job: None,
            organize_generation: 0,
            health: ConnectionHealth::default(),
            active_rename_template_idx: 0,
            rename_mode: SmartRenameMode::AutoClean,
            rename_custom_prefix: String::new(),
            rename_custom_find: String::new(),
            rename_custom_replace: String::new(),
            rename_proposals: Vec::new(),
            rename_undo_stack: Vec::new(),
            rename_undo_seq: Vec::new(),
            last_undo_failures: 0,
            rename_steps: Vec::new(),
            rename_step_edit: None,
            rename_apply_armed: false,
            rename_session_paths: HashSet::new(),
            rename_orphan_visit: None,
            rename_orphan_failed: HashSet::new(),
            image_names: HashMap::new(),
            image_names_job: None,
            image_names_window: None,
            image_names_note: None,
            image_names_install_hint: false,
            image_names_blocked: None,
            image_names_ask: ImageNamesAsk::Nothing,
            active_conflict_template_idx: 0,
            pending_conflicts: Vec::new(),
            notice_queue: NoticeQueue::default(),
            notice_path: None,
            notice_store_blocked: false,
            notice_read_failed: false,
            held_preserve: false,
            notice_held_restored: false,
            primary_generation: 0,
            absorbed_held: 0,
            absorbed_zero: false,
            saw_generation_zero_held: false,
            held_generation: 0,
            retired_ids: HashSet::new(),
            loaded_ids: HashSet::new(),
            last_conflict: None,
            conflict_applies: 0,
            conflict_cancels: 0,
            conflict_cancel_requested: false,
            conflict_auto_undo: Vec::new(),
            auto_conflicts_dir: None,
            auto_conflicts_dirs: Vec::new(),
            notice_save_error: None,
            notice_save_warned: false,
            notice_lang: crate::config::Language::Korean,
            notice_backup_error: None,
            origin: None,
            modal_opener: None,
            plan_pin: None,
            plan_dropped: false,
            shown_folder: None,
            drawing_window: None,
            postpone_screen: false,
            held_classify: None,
            held_images: None,
            open_windows: None,
            #[cfg(test)]
            notice_clock: None,
        }
    }
}

impl Needle3Engine {
    fn remember_pass_conflicts(&mut self, book: &crate::conflict_auto::Book) {
        if book.conflicts_dirs.is_empty() {
            return;
        }
        self.auto_conflicts_dirs = book.conflicts_dirs.clone();
        self.auto_conflicts_dir = book.conflicts_dir.clone();
    }

    /// A fresh engine whose only setup is the conflict list under test.
    #[cfg(test)]
    fn with_pending_conflicts(items: Vec<ConflictItemAnalysis>) -> Self {
        Self {
            pending_conflicts: items,
            ..Self::default()
        }
    }

    /// The window the next organize or image-name request belongs to.
    pub fn set_origin(&mut self, window_id: usize) {
        self.origin = Some(window_id);
    }

    /// The window that opened the organize modal, when one did.
    pub fn modal_opener(&self) -> Option<usize> {
        self.modal_opener
    }

    /// The window and folder the current organize and rename plans belong to.
    pub fn plan_pin(&self) -> Option<(usize, PathBuf)> {
        self.plan_pin.clone()
    }

    /// `open_modal` is about to become true for `window_id`.
    ///
    /// Opening again from another window drops the previous plan. Copy and
    /// move conflicts, undo, and the notice queue stay.
    pub fn note_modal_opener(&mut self, window_id: usize) {
        if self.modal_opener == Some(window_id) {
            return;
        }
        if self.modal_opener.is_some() {
            self.clear_pair_results();
        }
        self.modal_opener = Some(window_id);
    }

    /// The window whose folder [`Self::render_window`] is about to show.
    pub fn note_drawing_window(&mut self, window_id: usize) {
        self.drawing_window = Some(window_id);
    }

    /// The folder the last organize frame was asked to show.
    #[cfg(test)]
    pub fn shown_folder(&self) -> Option<&Path> {
        self.shown_folder.as_deref()
    }

    /// The opener's active folder is no longer the folder the plan was built from.
    /// The proposals are dropped. The modal stays, so the user can generate again.
    pub fn break_pin_if_folder_changed(&mut self, window_id: usize, folder: &Path) {
        let stale = self
            .plan_pin
            .as_ref()
            .is_some_and(|(id, pinned)| *id != window_id || !paths_equal(pinned, folder));
        if stale {
            self.clear_pair_results();
        }
    }

    /// Copy and move rows queued by a window that is no longer open.
    ///
    /// Those rows are removed. Nothing is copied, moved, or applied.
    /// A scan row, a transfer with no window, and a transfer still owned by
    /// an open window stay, including the decision the user had picked.
    pub fn drop_transfer_conflicts_for_closed_windows(&mut self, open: &[usize], lang: Language) {
        let mut dropped = 0usize;
        self.pending_conflicts.retain(|item| {
            let gone = item.tag.queued_by().is_some_and(|id| !open.contains(&id));
            if gone {
                dropped += 1;
            }
            !gone
        });
        if dropped == 0 {
            return;
        }
        self.post_notice(Post {
            kind: NoticeKind::ConflictScan,
            class: NoticeClass::Attention,
            persist: false,
            text: match lang {
                Language::Korean => format!(
                    "창을 닫아 대기 중이던 복사·이동 충돌 {dropped}건을 정리했습니다. 파일은 옮기지 않았습니다."
                ),
                Language::English => format!(
                    "The window closed, so {dropped} pending copy or move conflict(s) were discarded. No files were moved."
                ),
                Language::Japanese => format!(
                    "ウィンドウを閉じたため、保留中のコピー・移動の衝突 {dropped} 件を破棄しました。ファイルは移動していません。"
                ),
                Language::ChineseSimplified => format!(
                    "窗口已关闭，因此已清除 {dropped} 项待处理的复制或移动冲突。文件未被移动。"
                ),
                Language::Spanish => format!(
                    "La ventana se cerró, así que se descartaron {dropped} conflicto(s) de copia o movimiento pendientes. No se movió ningún archivo."
                ),
                Language::German => format!(
                    "Das Fenster wurde geschlossen, daher wurden {dropped} ausstehende Kopier- oder Verschiebekonflikt(e) verworfen. Es wurden keine Dateien verschoben."
                ),
            },
            dedup: Dedup::WhileSameText,
            suppress: false,
        });
    }

    /// The window that opened the modal is gone.
    pub fn drop_modal_for_closed_opener(&mut self) {
        self.clear_pair_results();
        self.open_modal = false;
        self.modal_opener = None;
    }

    /// Drops the organize and rename plans. Undo, notices, copy or move
    /// conflicts, and the rename step stack stay: those are not this plan.
    /// Scan conflicts go with the pin. A later pin, including one on a parent
    /// of the old folder, must not be able to overwrite through them, and
    /// Keep both or Resolve for me must not run on them either. A running
    /// image naming is cancelled; names already stored stay.
    fn clear_pair_results(&mut self) {
        self.organize_proposals.clear();
        self.rename_proposals.clear();
        self.rename_apply_armed = false;
        self.organize_note = None;
        self.organize_install_hint = false;
        self.organize_consent_revoked = false;
        self.cancel_organize_classify();
        self.cancel_image_names();
        self.held_classify = None;
        self.drop_scan_conflicts();
        self.plan_pin = None;
        self.plan_dropped = true;
    }

    /// Scan rows belong to the pin. Copy and move rows do not.
    fn drop_scan_conflicts(&mut self) {
        self.pending_conflicts.retain(|item| !item.tag.is_scan());
    }

    /// True when moving these paths would not be the pinned folder, or the
    /// pinned folder is not the folder the window is showing.
    ///
    /// No opener and no pin means the plan is not tied to a window. Execution
    /// is refused. A root window sets the opener before it builds the plan, so
    /// that path still has both.
    fn plan_left_the_hint(&self, paths: &[PathBuf]) -> bool {
        if paths.is_empty() {
            return false;
        }
        if self.modal_opener.is_none() && self.plan_pin.is_none() {
            return true;
        }
        let Some((id, folder)) = &self.plan_pin else {
            return true;
        };
        if self.modal_opener != Some(*id) {
            return true;
        }
        let Some(hint) = &self.shown_folder else {
            return true;
        };
        if !paths_equal(hint, folder) {
            return true;
        }
        paths.iter().any(|path| {
            path.parent()
                .is_none_or(|parent| !paths_equal(parent, folder))
        })
    }

    /// The plan is not the folder on screen. Move nothing, drop the plan, and
    /// say so. Undo and the conflict list stay.
    fn refuse_plan_that_left_its_folder(&mut self, lang: Language, paths: &[PathBuf]) -> bool {
        if !self.plan_left_the_hint(paths) {
            return false;
        }
        self.clear_pair_results();
        self.post_notice(Post {
            kind: NoticeKind::OrganizeBlocked,
            class: NoticeClass::Attention,
            persist: false,
            text: I18n::new(lang)
                .pick([
                    "지금 폴더와 다른 계획이라 파일을 옮기지 않았습니다.",
                    "Nothing was moved. The plan is not the current folder.",
                    "今のフォルダーとは別の計画のため、ファイルは移動しませんでした。",
                    "计划与当前文件夹不一致，因此未移动文件。",
                    "No se movió nada. El plan no es la carpeta actual.",
                    "Es wurde nichts verschoben. Der Plan gehört nicht zum aktuellen Ordner.",
                ])
                .to_string(),
            dedup: Dedup::WhileSameText,
            suppress: false,
        });
        true
    }

    /// Folder names on the newest organize undo, in the order the files return to.
    fn organize_undo_folder_text(&self) -> Option<String> {
        let batch = self.organize_undo_stack.last()?;
        let mut folders = Vec::new();
        for (_, orig) in batch {
            let Some(parent) = orig.parent() else {
                continue;
            };
            let text = parent.display().to_string();
            if !folders.iter().any(|item: &String| item == &text) {
                folders.push(text);
            }
        }
        if folders.is_empty() {
            None
        } else {
            Some(folders.join(", "))
        }
    }

    fn pin_plan(&mut self, folder: &Path) {
        let Some(window_id) = self.modal_opener else {
            return;
        };
        self.plan_pin = Some((window_id, folder.to_path_buf()));
        self.plan_dropped = false;
    }

    /// Pins a plan the way a window does, including the folder on screen.
    /// Unit tests that rename without drawing a window use this so the pin
    /// check still has a folder to compare.
    #[cfg(any(test, feature = "test-support"))]
    pub fn pin_plan_for_test(&mut self, window_id: usize, folder: &Path) {
        self.note_modal_opener(window_id);
        self.plan_pin = Some((window_id, folder.to_path_buf()));
        self.plan_dropped = false;
        self.shown_folder = Some(folder.to_path_buf());
    }

    /// A finished image naming may refresh the rename preview only while the
    /// plan is still the pinned folder. A dropped plan is not rebuilt here.
    fn auto_rename_refresh_allowed(&self, entries: &[FileEntry]) -> bool {
        if self.plan_dropped {
            return false;
        }
        let Some((_, folder)) = &self.plan_pin else {
            return self.modal_opener.is_none();
        };
        folder_of_entries(entries).is_some_and(|dir| paths_equal(dir, folder))
    }

    /// Windows that are still open. A tagged result is shown only when its
    /// window is one of them. `None` shows every result.
    pub fn set_open_windows(&mut self, open: &[usize]) {
        self.open_windows = Some(open.to_vec());
    }

    fn result_visible(&self, window_id: Option<usize>) -> bool {
        crate::ai_window::ai_result_visible(self.open_windows.as_deref(), window_id)
    }

    /// A classification result already in the slot, for one proposal named `a.txt`.
    /// The rule folder stays `Rules` until the result is applied.
    #[cfg(test)]
    pub fn plant_classify_answer(&mut self, window_id: usize, folder: &str, note: &str) {
        use std::sync::atomic::{AtomicBool, AtomicUsize};
        self.open_modal = true;
        let dir = std::env::temp_dir();
        self.organize_proposals = vec![OrganizeProposal {
            source_path: dir.join("a.txt"),
            file_name: "a.txt".into(),
            target_subfolder: "Rules".into(),
            target_path: dir.join("Rules").join("a.txt"),
            confidence: 1.0,
            reason: "rule".into(),
            selected: true,
            source: Source::Rules,
            ai_conflict: None,
        }];
        self.organize_note = None;
        self.organize_job = Some(OrganizeJob {
            progress: Arc::new(Progress {
                done: AtomicUsize::new(1),
                preparing: AtomicBool::new(false),
                cancel: AtomicBool::new(false),
                consent_revoked: AtomicBool::new(false),
            }),
            result: Arc::new(Mutex::new(Some(classify::Outcome {
                guesses: vec![Guess {
                    folder: folder.into(),
                    confidence: Some(0.9),
                    source: Source::D1Local,
                    reason: "ai".into(),
                    conflict: None,
                }],
                note: Some(note.into()),
                install_hint: false,
                systemone_unsupported: None,
                cancelled: false,
                consent_revoked: false,
            }))),
            total: 1,
            dir,
            consent: None,
            window_id: Some(window_id),
        });
    }

    /// An image name already answered, tagged with `window_id`.
    #[cfg(test)]
    pub fn plant_image_name(&mut self, window_id: usize, path: PathBuf, name: &str) {
        self.open_modal = true;
        self.image_names_window = Some(window_id);
        self.image_names_job = Some(vision::Running::finished_for_test(vision::Outcome {
            answers: vec![(path, Ok(name.into()))],
            note: None,
            install_hint: false,
            cancelled: false,
            consent_revoked: false,
        }));
    }

    /// The name kept for `path`, once a result was applied.
    #[cfg(test)]
    pub fn image_name(&self, path: &Path) -> Option<&str> {
        self.image_names.get(path).and_then(|r| r.as_deref().ok())
    }

    /// A late AI line for the notice queue. Not written out: it is this
    /// session's screen text, the same way a progress line stays off disk.
    pub fn show_result_notice(&mut self, text: String) {
        self.post_notice(Post {
            kind: NoticeKind::ConflictScan,
            class: NoticeClass::Attention,
            persist: false,
            text,
            dedup: Dedup::WhileSameText,
            suppress: false,
        });
    }

    /// Where unfinished attention notices are written. `None` in tests that
    /// do not set a data folder, so they never touch a real file.
    pub fn set_notice_path(&mut self, path: Option<PathBuf>) {
        self.notice_path = path;
    }

    /// Which language the "could not save notices" line uses.
    pub fn set_notice_language(&mut self, lang: crate::config::Language) {
        self.notice_lang = lang;
    }

    /// The primary notice file, when this session could read neither its
    /// bytes nor treat it as missing. The path is the original file.
    pub fn unreadable_notice_file(&self) -> Option<PathBuf> {
        self.notice_read_failed
            .then(|| self.notice_path.clone())
            .flatten()
    }

    /// The sentence for a damaged notice file that could not be moved aside.
    /// `None` when that did not happen. The sentence says the original was
    /// not replaced; saving it must not then replace the original.
    pub fn backup_failure_notice(&self) -> Option<String> {
        let err = self.notice_backup_error.as_deref()?;
        Some(crate::config::fill(
            self.notice_lang,
            [
                "⚠ 손상된 안내 파일을 따로 보관하지 못했습니다. 원본은 지우거나 덮지 않았습니다. ({})",
                "⚠ Could not set the damaged notice file aside. The original was not deleted or replaced. ({})",
                "⚠ 壊れた案内ファイルを別に保管できませんでした。原本は消したり上書きしたりしていません。({})",
                "⚠ 未能另行保存损坏的通知文件。原文件没有被删除或覆盖。({})",
                "⚠ No se pudo apartar el archivo de avisos dañado. El original no se borró ni se reemplazó. ({})",
                "⚠ Die beschädigte Hinweisdatei konnte nicht beiseitegelegt werden. Das Original wurde nicht gelöscht oder ersetzt. ({})",
            ],
            &[&err],
        ))
    }

    /// The `.held` file from an earlier session contributed notices at load.
    pub fn held_notices_restored(&self) -> bool {
        self.notice_held_restored
    }

    /// Why the last save failed, when it did. A successful save clears this.
    pub fn notice_save_error(&self) -> Option<&str> {
        self.notice_save_error.as_deref()
    }

    /// Why a damaged notice file could not be moved aside, when that happened.
    /// The original file is still at its path.
    pub fn notice_backup_error(&self) -> Option<&str> {
        self.notice_backup_error.as_deref()
    }

    /// Loads notices saved at the last exit. They come back as text that has
    /// not been painted and has not been finished. No file is moved, renamed,
    /// or undone. A damaged file is set aside and the path is returned.
    ///
    /// A primary file that cannot be read is left in place. Notices kept
    /// beside it (`pending-notices.json.held`) are loaded as well.
    pub fn load_notice_file(&mut self, hide: &NoticeHide) -> Option<PathBuf> {
        let path = self.notice_path.clone()?;
        let primary = crate::notice_queue::load_store(&path);
        let held = crate::notice_queue::load_store(&crate::notice_queue::held_store_path(&path));
        let corrupt = match &primary {
            crate::notice_queue::NoticeLoad::Corrupt { aside } => Some(aside.clone()),
            crate::notice_queue::NoticeLoad::CorruptUnmoved { error, .. } => {
                self.notice_backup_error = Some(error.clone());
                None
            }
            _ => match &held {
                crate::notice_queue::NoticeLoad::Corrupt { aside } => Some(aside.clone()),
                crate::notice_queue::NoticeLoad::CorruptUnmoved { error, .. } => {
                    self.notice_backup_error = Some(error.clone());
                    None
                }
                _ => None,
            },
        };
        let plan = crate::notice_queue::plan_restore(&primary, &held);
        // The plan is the only source of the block. Assigning it from
        // `primary_unreadable` alone clears a damaged file that could not
        // be moved aside, and the next save then replaces that file.
        self.notice_store_blocked = plan.primary_protected;
        self.notice_read_failed = plan.primary_unreadable;
        self.held_preserve = matches!(
            held,
            crate::notice_queue::NoticeLoad::Unreadable
                | crate::notice_queue::NoticeLoad::CorruptUnmoved { .. }
        );
        self.notice_held_restored = plan.held_contributed;
        self.primary_generation = plan.primary_generation;
        self.absorbed_held = plan.absorbed_held;
        self.absorbed_zero = plan.absorbed_zero;
        self.saw_generation_zero_held = plan.saw_generation_zero_held;
        self.held_generation = plan.held_generation;
        self.retired_ids = plan.retired.iter().cloned().collect();
        self.notice_queue.restore(&plan.notices, hide);
        self.loaded_ids = plan
            .notices
            .iter()
            .flat_map(crate::notice_queue::notice_identities)
            .collect();
        corrupt
    }

    /// Writes the unfinished attention notices. When the primary file could
    /// not be read, the write goes to the `.held` file and the primary is
    /// not opened for writing. `Err` means nothing was saved: the caller must
    /// not treat that as a successful store. Does not move user files.
    pub fn write_notice_file(&mut self) -> Result<(), String> {
        if self.notice_store_blocked && self.held_preserve {
            // Both copies stay as they are. There is no third file that can
            // take this session's notices, so the warning lives in memory.
            let err = "the notice file and its side file were both left unchanged".to_string();
            self.remember_save_failure(&err);
            return Err(err);
        }
        let Some(path) = self.notice_write_path() else {
            return Ok(());
        };
        let snapshot = self.commit_snapshot();
        match crate::notice_queue::write_store(&path, &snapshot) {
            Ok(()) => {
                self.notice_save_error = None;
                self.remember_commit(&snapshot);
                if !self.notice_store_blocked {
                    // Best effort. The generation recorded above is what
                    // makes a leftover `.held` stale. A failed delete does
                    // not undo the commit and does not bring failures back.
                    self.remove_held_after_primary_write();
                }
                Ok(())
            }
            Err(err) => {
                // A side file we could not read stays untouched. The primary
                // write already failed without replacing it, so there is
                // nowhere safe to put this session's notices.
                if !self.notice_store_blocked && !self.held_preserve {
                    let held = crate::notice_queue::held_store_path(
                        self.notice_path.as_deref().unwrap_or(path.as_path()),
                    );
                    let mut side = snapshot.clone();
                    side.generation = side.generation.max(self.held_generation).saturating_add(1);
                    side.absorbed_held = 0;
                    if crate::notice_queue::write_store(&held, &side).is_ok() {
                        // The primary file was not replaced. Remember only the
                        // side generation so the next readable primary can
                        // absorb these notices instead of dropping them.
                        self.held_generation = side.generation;
                        self.retired_ids = side.retired.iter().cloned().collect();
                        self.loaded_ids = side
                            .notices
                            .iter()
                            .flat_map(crate::notice_queue::notice_identities)
                            .collect();
                        self.notice_save_error = None;
                        return Ok(());
                    }
                }
                self.remember_save_failure(&err);
                Err(err)
            }
        }
    }

    fn commit_snapshot(&self) -> crate::notice_queue::StoreSnapshot {
        let notices = self.notice_queue.for_exit();
        let loaded: Vec<crate::notice_queue::StoredNotice> = self
            .loaded_ids
            .iter()
            .map(|id| crate::notice_queue::StoredNotice {
                kind: NoticeKind::RenameApply,
                class: NoticeClass::Attention,
                text: String::new(),
                dedup: vec![id.clone()],
            })
            .collect();
        let retired = crate::notice_queue::retire_between(
            &self.retired_ids.iter().cloned().collect::<Vec<_>>(),
            &loaded,
            &notices,
        );
        let generation = self
            .primary_generation
            .max(self.held_generation)
            .saturating_add(1);
        crate::notice_queue::StoreSnapshot {
            generation,
            absorbed_held: self.absorbed_held.max(self.held_generation),
            absorbed_zero: self.absorbed_zero || self.saw_generation_zero_held,
            retired,
            notices,
        }
    }

    fn remember_commit(&mut self, snapshot: &crate::notice_queue::StoreSnapshot) {
        if self.notice_store_blocked {
            self.held_generation = snapshot.generation;
        } else {
            self.primary_generation = snapshot.generation;
            self.absorbed_held = snapshot.absorbed_held;
        }
        self.absorbed_zero = snapshot.absorbed_zero;
        self.retired_ids = snapshot.retired.iter().cloned().collect();
        self.loaded_ids = snapshot
            .notices
            .iter()
            .flat_map(crate::notice_queue::notice_identities)
            .collect();
    }

    /// Puts a one-shot notice-file result into the queue unless this
    /// snapshot already retired it or still has it. Closing it later is
    /// what drops it. Opening the organize window is not required for it
    /// to stay.
    pub fn announce_persisted_issue(&mut self, key: &str, text: String) {
        if self.retired_ids.contains(key) {
            return;
        }
        if self
            .notice_queue
            .for_exit()
            .iter()
            .any(|notice| notice.dedup.iter().any(|id| id == key))
        {
            return;
        }
        self.post_notice(Post {
            kind: NoticeKind::NoticeStore,
            class: NoticeClass::Attention,
            persist: true,
            text,
            dedup: Dedup::Lifetime(vec![key.to_string()]),
            suppress: false,
        });
    }

    fn notice_write_path(&self) -> Option<PathBuf> {
        let primary = self.notice_path.clone()?;
        if self.notice_store_blocked {
            Some(crate::notice_queue::held_store_path(&primary))
        } else {
            Some(primary)
        }
    }

    fn remove_held_after_primary_write(&self) {
        let _ = self.discard_held_file();
    }

    /// Removes the side file after the primary commit. Failure leaves the
    /// side file in place; the primary generation is what keeps it stale.
    /// A side file that could not be read or moved aside is not removed.
    fn discard_held_file(&self) -> Result<(), String> {
        if self.held_preserve {
            return Ok(());
        }
        let Some(primary) = &self.notice_path else {
            return Ok(());
        };
        let held = crate::notice_queue::held_store_path(primary);
        if held.exists() {
            std::fs::remove_file(&held).map_err(|err| err.to_string())?;
        }
        Ok(())
    }

    fn remember_save_failure(&mut self, err: &str) {
        self.notice_save_error = Some(err.to_string());
        if self.notice_save_warned {
            return;
        }
        self.notice_save_warned = true;
        let text = crate::config::fill(
            self.notice_lang,
            [
                "⚠ 안내를 디스크에 쓰지 못했습니다. 기존 안내 파일은 덮지 않았고, 이번 실행의 중요 안내가 저장되지 않았습니다. ({})",
                "⚠ Could not write the notice file. The existing file was not replaced, and this session's important notices were not saved. ({})",
                "⚠ 案内をディスクに書けませんでした。既存の案内ファイルは上書きせず、この実行の重要な案内は保存されませんでした。({})",
                "⚠ 未能把通知写入磁盘。没有覆盖原有通知文件，本次运行的重要通知也没有保存。({})",
                "⚠ No se pudo escribir el archivo de avisos. El archivo existente no se reemplazó y los avisos importantes de esta sesión no se guardaron. ({})",
                "⚠ Die Hinweisdatei konnte nicht geschrieben werden. Die vorhandene Datei wurde nicht ersetzt, und die wichtigen Hinweise dieser Sitzung wurden nicht gespeichert. ({})",
            ],
            &[&err],
        );
        let _ = self.notice_queue.accept(Post {
            kind: NoticeKind::NoticeStore,
            class: NoticeClass::Attention,
            persist: false,
            text,
            dedup: Dedup::WhileSameText,
            suppress: false,
        });
    }

    /// The notice the status slot is on now. Hidden notices and ones waiting
    /// behind it are not this line. Being here is not the same as having
    /// been painted.
    pub fn status_line(&self) -> Option<&str> {
        self.notice_queue.front_text()
    }

    /// Every notice still in the queue, including ones the organize window
    /// has not painted yet.
    pub fn queued_notice_texts(&self) -> Vec<String> {
        self.notice_queue
            .views()
            .into_iter()
            .map(|view| view.text)
            .collect()
    }

    /// Whether the notice on screen has been painted. False before the
    /// organize window draws it.
    pub fn front_notice_rendered(&self) -> bool {
        self.notice_queue.front_rendered()
    }

    fn notice_now(&self) -> Instant {
        #[cfg(test)]
        if let Some(now) = self.notice_clock {
            return now;
        }
        Instant::now()
    }

    fn post_notice(&mut self, post: Post) {
        let before = self.notice_queue.for_exit();
        let _ = self.notice_queue.accept(post);
        if self.notice_queue.for_exit() != before {
            let _ = self.write_notice_file();
        }
    }
}

impl Needle3Engine {
    // ------------------------------------------------------------------------
    // Feature 1: Auto Folder Classification (built-in template rules + file-kind rules)
    // ------------------------------------------------------------------------
    pub fn generate_organize_plan(&mut self, dir: &Path, entries: &[FileEntry], lang: Language) {
        // The answer is already off the worker and waiting to be drawn.
        // Replacing the plan in that gap would let flush zip the old guesses
        // onto these new rows. A running job is not this case: cancel below
        // drops it, and that result is never held.
        if self.organize_answer_held() {
            return;
        }
        // A new plan makes the results of a running classification stale.
        self.cancel_organize_classify();
        self.organize_generation = self.organize_generation.saturating_add(1);
        self.organize_note = None;
        self.organize_install_hint = false;
        self.organize_consent_revoked = false;
        self.organize_proposals.clear();
        let mut files = Vec::new();
        let org_templates = builtin_organize_templates();
        let tpl = org_templates
            .get(self.active_organize_template_idx)
            .or_else(|| org_templates.first());

        for entry in entries {
            if entry.is_dir || entry.category == FileCategory::ParentDir {
                continue;
            }
            // Only this folder. A listing from another window is not a plan row.
            let Some(parent) = entry.path.parent() else {
                continue;
            };
            if !paths_equal(parent, dir) {
                continue;
            }
            let (subfolder, confidence, reason) =
                if self.organize_strategy == OrganizeStrategy::TemplateRules {
                    // Template rules first; anything they do not cover falls back to the
                    // file-kind rule. No model runs here: every reason names its rule.
                    tpl.and_then(|t| template_rule_match(t, entry, lang))
                        .unwrap_or_else(|| {
                            classify_single_file(entry, OrganizeStrategy::ByFileCategory, lang)
                        })
                } else {
                    classify_single_file(entry, self.organize_strategy, lang)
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
                source: Source::Rules,
                ai_conflict: None,
            });
            files.push(FileFacts::of(entry));
        }
        // Only template plans are worth asking a model about: the other strategies
        // are exact (by kind, date or prefix).
        if self.organize_strategy == OrganizeStrategy::TemplateRules && !files.is_empty() {
            self.organize_pending = Some(PendingClassify {
                files,
                dir: dir.to_path_buf(),
                window_id: self.modal_opener.or(self.origin),
            });
        }
        // A broken pin already dropped its scan rows. Pinning this folder,
        // even a parent of the old one, does not bring those overwrites back.
        self.pin_plan(dir);
    }

    /// The classification is running, or its answer is held and not on the plan yet.
    ///
    /// Execute treats both as "still classifying". Regenerate does not: a new
    /// plan cancels a running job, but it must not run while an answer is held
    /// ([`Self::organize_answer_held`]).
    pub fn organize_classifying(&self) -> bool {
        self.organize_job.is_some() || self.organize_answer_held()
    }

    /// A finished answer is waiting to be drawn onto the current plan.
    ///
    /// Toolbar and sidebar entries that would rebuild that plan stay off
    /// while this is true, the same way execute stays off for
    /// [`Self::organize_classifying`].
    pub(crate) fn organize_answer_held(&self) -> bool {
        self.held_classify.is_some()
    }

    /// Stops the running classification and forgets its results.
    pub fn cancel_organize_classify(&mut self) {
        if let Some(job) = self.organize_job.take() {
            job.progress.cancel.store(true, Ordering::SeqCst);
        }
        self.organize_pending = None;
    }

    /// Starts the classification asked by `generate_organize_plan`. Only cheap work
    /// runs here (the route and the cached install record); the requests, the model
    /// start and its wait run on the worker.
    fn start_organize_classify(&mut self, ctx: &egui::Context, ai_cfg: &AiConfig, i18n: &I18n) {
        let is_ko = i18n.is_ko();
        let Some(pending) = self.organize_pending.take() else {
            return;
        };
        if pending.files.len() != self.organize_proposals.len() {
            return;
        }
        let local = classify::local_state(&mut self.runtime);
        let route = classify::route_for(ai_cfg, &local, &self.health, Instant::now());
        if let Route::Rules(why) = &route {
            self.organize_note = why.message(i18n.lang);
            self.organize_install_hint = why.wants_install();
            return;
        }
        let org_templates = builtin_organize_templates();
        let Some(tpl) = org_templates
            .get(self.active_organize_template_idx)
            .or_else(|| org_templates.first())
        else {
            return;
        };
        let job = classify::Job {
            files: pending.files,
            rules: self
                .organize_proposals
                .iter()
                .map(|p| Guess {
                    folder: p.target_subfolder.clone(),
                    confidence: Some(p.confidence),
                    source: Source::Rules,
                    reason: p.reason.clone(),
                    conflict: None,
                })
                .collect(),
            folders: classify::candidate_folders(tpl),
            hints: classify::folder_hints(tpl),
            threshold: ai_cfg.local_ai_confidence_threshold,
            is_ko,
            lang: i18n.lang,
            layout: self.runtime.layout.clone(),
        };
        let consent = classify::ConsentScope::of(&route);
        let progress = Arc::new(Progress::default());
        let result = Arc::new(Mutex::new(None));
        let (p, r) = (progress.clone(), result.clone());
        let (health, ctx2) = (self.health.clone(), ctx.clone());
        let spawned = std::thread::Builder::new()
            .name("organize-classify".into())
            .spawn(move || {
                let out = classify::run(&job, route, &health, &p);
                if let Ok(mut slot) = r.lock() {
                    *slot = Some(out);
                }
                ctx2.request_repaint();
            });
        if spawned.is_err() {
            self.organize_note = Some(
                i18n.pick([
                    "AI 분류를 시작하지 못해 규칙으로 분류했습니다",
                    "Could not start the AI classification; rules were used",
                    "AI 分類を開始できなかったため、ルールで分類しました",
                    "无法启动 AI 分类，已改用规则分类",
                    "No se pudo iniciar la clasificación con IA; se usaron reglas",
                    "Die KI-Klassifizierung konnte nicht gestartet werden; es wurden Regeln verwendet",
                ])
                .to_string(),
            );
            return;
        }
        self.organize_job = Some(OrganizeJob {
            progress,
            result,
            total: self.organize_proposals.len(),
            dir: pending.dir,
            consent,
            window_id: pending.window_id,
        });
    }

    /// Applies a finished classification to the plan, keeping what the user ticked.
    fn poll_organize_classify(&mut self, ai_cfg: &mut AiConfig, lang: Language) {
        let Some(job) = &self.organize_job else {
            return;
        };
        let Some(out) = job.result.lock().ok().and_then(|mut slot| slot.take()) else {
            return;
        };
        let Some(job) = self.organize_job.take() else {
            return;
        };
        // A different length is not this plan's answer. The connection flag is
        // not taken from it, same as before the window check existed.
        if out.guesses.len() != self.organize_proposals.len() {
            return;
        }
        // The flag is the connection, not the screen. It is recorded when the
        // answer matches this plan, including after the window has closed.
        // The folders and the note below are the screen.
        if let Some(id) = &out.systemone_unsupported {
            if let Some(conn) = ai_cfg.connection_mut(id) {
                conn.caps.systemone = false;
            }
        }
        // The worker's slot is already empty, so the answer is not applied twice.
        // A window that closed while it ran does not get the folders or the note.
        // The call itself is not cancelled and the server is not stopped.
        if !self.result_visible(job.window_id) {
            return;
        }
        if self.postpone_screen {
            // A child can still press ✕ later in this frame. Hold the screen
            // update until that press has been seen.
            self.held_classify = Some(HeldClassify {
                window_id: job.window_id,
                dir: job.dir,
                out,
                generation: self.organize_generation,
            });
            return;
        }
        self.paint_classify(job.dir, out, lang);
    }

    fn paint_classify(&mut self, dir: PathBuf, out: classify::Outcome, lang: Language) {
        for (p, g) in self.organize_proposals.iter_mut().zip(out.guesses) {
            p.target_path = dir.join(&g.folder).join(&p.file_name);
            p.target_subfolder = g.folder;
            p.confidence = g.confidence.unwrap_or(0.0);
            p.reason = g.reason;
            p.source = g.source;
            p.ai_conflict = g.conflict;
        }
        let conflicts = self
            .organize_proposals
            .iter()
            .filter(|p| p.ai_conflict.is_some())
            .count();
        self.organize_note = out.note.or_else(|| {
            (conflicts > 0).then(|| match lang {
                Language::Korean => format!(
                    "규칙과 AI 답이 다른 파일 {conflicts}개는 규칙대로 두었습니다. '충돌' 표시를 확인하세요."
                ),
                Language::English => format!(
                    "{conflicts} file(s) where the AI disagreed with a confident rule keep the rule's folder. Please review the rows marked 'conflict'."
                ),
                Language::Japanese => format!(
                    "ルールと AI の答えが違うファイル {conflicts} 件はルールのままにしました。「衝突」表示を確認してください。"
                ),
                Language::ChineseSimplified => format!(
                    "有 {conflicts} 个文件的规则与 AI 回答不一致，已保留规则所定文件夹。请查看标有“冲突”的行。"
                ),
                Language::Spanish => format!(
                    "{conflicts} archivo(s) en los que la IA no coincidió con una regla segura conservan la carpeta de la regla. Revise las filas marcadas como 'conflicto'."
                ),
                Language::German => format!(
                    "{conflicts} Datei(en), bei denen die KI von einer sicheren Regel abwich, behalten den Ordner der Regel. Bitte die als 'Konflikt' markierten Zeilen prüfen."
                ),
            })
        });
        self.organize_install_hint = out.install_hint;
        self.organize_consent_revoked = out.consent_revoked;
    }

    /// Tells a running external classification to send no further batch once the
    /// current settings no longer allow its connection and host. Runs every frame, in
    /// the same frame as a change in the settings window (it renders first).
    fn check_organize_consent(&self, ai_cfg: &AiConfig) {
        if let Some(job) = &self.organize_job {
            if let Some(scope) = &job.consent {
                if !scope.still_given(ai_cfg) {
                    job.progress.consent_revoked.store(true, Ordering::SeqCst);
                }
            }
        }
    }

    /// What the header says about who classifies.
    fn organize_route_label(ai_cfg: &AiConfig, i18n: &I18n) -> String {
        match ai_cfg.route(AiFeature::Classify) {
            FeatureRoute::Off => i18n
                .pick([
                    "● 규칙 기반 분류",
                    "● Rule-based classification",
                    "● ルールによる分類",
                    "● 基于规则的分类",
                    "● Clasificación por reglas",
                    "● Regelbasierte Einordnung",
                ])
                .to_string(),
            FeatureRoute::Local => i18n
                .pick([
                    "● 로컬 AI 분류 (d1)",
                    "● Local AI classification (d1)",
                    "● ローカル AI で分類 (d1)",
                    "● 本地 AI 分类 (d1)",
                    "● Clasificación con IA local (d1)",
                    "● Lokale KI-Einordnung (d1)",
                ])
                .to_string(),
            FeatureRoute::External(id) => {
                let name = ai_cfg.connection(id).map_or(id.clone(), |c| c.name.clone());
                let what = i18n.pick([
                    "● 외부 AI 분류",
                    "● External AI classification",
                    "● 外部 AI で分類",
                    "● 外部 AI 分类",
                    "● Clasificación con IA externa",
                    "● Externe KI-Einordnung",
                ]);
                format!("{what}: {name}")
            }
        }
    }

    pub fn execute_organize_plan(&mut self, lang: Language) -> usize {
        // The AI may still change the plan: move nothing yet (the button is off too).
        // The line is not kept after exit. It names a job that exists only in
        // this process, and no file has been moved.
        if self.organize_classifying() {
            self.post_notice(Post {
                kind: NoticeKind::OrganizeBlocked,
                class: NoticeClass::Attention,
                persist: false,
                text: I18n::new(lang)
                    .pick([
                        "AI 분류가 끝난 뒤 실행하세요.",
                        "Run it after the AI classification ends.",
                        "AI 分類が終わってから実行してください。",
                        "请在 AI 分类结束后再执行。",
                        "Ejecútelo cuando termine la clasificación con IA.",
                        "Führen Sie es aus, nachdem die KI-Klassifizierung beendet ist.",
                    ])
                    .to_string(),
                dedup: Dedup::WhileSameText,
                suppress: false,
            });
            return 0;
        }
        let sources: Vec<PathBuf> = self
            .organize_proposals
            .iter()
            .map(|prop| prop.source_path.clone())
            .collect();
        if self.refuse_plan_that_left_its_folder(lang, &sources) {
            return 0;
        }
        self.organize_pending = None;
        let mut moved_pairs = Vec::new();
        let mut count = 0usize;
        let mut failed_names = Vec::new();

        for prop in &self.organize_proposals {
            if !prop.selected {
                continue;
            }
            if let Some(parent) = prop.target_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let final_target = match ensure_unique_destination(&prop.target_path) {
                Ok(path) => path,
                Err(_) => {
                    failed_names.push(prop.file_name.clone());
                    continue;
                }
            };
            if move_path(&prop.source_path, &final_target).is_ok() {
                moved_pairs.push((final_target, prop.source_path.clone()));
                count += 1;
            } else {
                failed_names.push(prop.file_name.clone());
            }
        }

        if !moved_pairs.is_empty() {
            self.organize_undo_seq
                .push(crate::fs_engine::next_undo_seq());
            self.organize_undo_stack.push(moved_pairs);
        }
        self.organize_proposals.clear();
        let (class, persist, text) = if failed_names.is_empty() {
            (
                NoticeClass::Success,
                false,
                match lang {
                    Language::Korean => format!("✅ {count}개 파일을 폴더별로 분류했습니다."),
                    Language::English => format!("✅ Organized {count} files into folders."),
                    Language::Japanese => {
                        format!("✅ {count} 個のファイルをフォルダー別に分類しました。")
                    }
                    Language::ChineseSimplified => format!("✅ 已按文件夹分类 {count} 个文件。"),
                    Language::Spanish => format!("✅ Se organizaron {count} archivos en carpetas."),
                    Language::German => {
                        format!("✅ {count} Dateien wurden in Ordner eingeordnet.")
                    }
                },
            )
        } else {
            let names = failed_names.join(", ");
            (
                NoticeClass::Attention,
                true,
                match lang {
                    Language::Korean => {
                        format!("⚠ {count}개 파일을 분류했습니다. 옮기지 못한 파일: {names}")
                    }
                    Language::English => {
                        format!("⚠ Organized {count} files. Could not move: {names}")
                    }
                    Language::Japanese => {
                        format!("⚠ {count} 個のファイルを分類しました。移動できなかったファイル: {names}")
                    }
                    Language::ChineseSimplified => {
                        format!("⚠ 已分类 {count} 个文件。未能移动的文件: {names}")
                    }
                    Language::Spanish => {
                        format!("⚠ Se organizaron {count} archivos. No se pudo mover: {names}")
                    }
                    Language::German => format!(
                        "⚠ {count} Dateien wurden eingeordnet. Konnte nicht verschoben werden: {names}"
                    ),
                },
            )
        };
        self.post_notice(Post {
            kind: NoticeKind::OrganizeDone,
            class,
            persist,
            text,
            dedup: Dedup::WhileSameText,
            suppress: false,
        });
        count
    }

    pub fn undo_last_organize(&mut self, lang: Language) -> usize {
        let Some(pairs) = self.organize_undo_stack.pop() else {
            self.organize_undo_seq.pop();
            return 0;
        };
        self.organize_undo_seq.pop();
        let mut restored = 0;
        let mut failed_names = Vec::new();
        let mut failed_pairs = Vec::new();
        for (current_loc, orig_loc) in pairs {
            if rename_onto_free(&current_loc, &orig_loc).is_ok() {
                restored += 1;
            } else {
                failed_names.push(file_name_of(&orig_loc));
                failed_pairs.push((current_loc, orig_loc));
            }
        }
        if !failed_pairs.is_empty() {
            self.organize_undo_seq
                .push(crate::fs_engine::next_undo_seq());
            self.organize_undo_stack.push(failed_pairs);
        }
        self.last_undo_failures = failed_names.len();
        let (class, persist, text) = if failed_names.is_empty() {
            (
                NoticeClass::Success,
                false,
                match lang {
                    Language::Korean => {
                        format!("↩ {restored}개 파일의 폴더 분류를 원래대로 되돌렸습니다.")
                    }
                    Language::English => format!("↩ Reverted {restored} organized files."),
                    Language::Japanese => {
                        format!("↩ {restored} 個のファイルのフォルダー分類を元に戻しました。")
                    }
                    Language::ChineseSimplified => format!("↩ 已将 {restored} 个已分类文件还原。"),
                    Language::Spanish => {
                        format!("↩ Se revirtieron {restored} archivos organizados.")
                    }
                    Language::German => {
                        format!("↩ {restored} eingeordnete Dateien wurden zurückgesetzt.")
                    }
                },
            )
        } else {
            let names = failed_names.join(", ");
            (
                NoticeClass::Attention,
                true,
                match lang {
                    Language::Korean => format!(
                        "⚠ {restored}개 파일의 분류를 되돌렸습니다. 되돌리지 못한 파일: {names}"
                    ),
                    Language::English => format!(
                        "⚠ Reverted {restored} organized files. Could not move back: {names}"
                    ),
                    Language::Japanese => format!(
                        "⚠ {restored} 個のファイルの分類を元に戻しました。戻せなかったファイル: {names}"
                    ),
                    Language::ChineseSimplified => {
                        format!("⚠ 已还原 {restored} 个文件的分类。未能移回的文件: {names}")
                    }
                    Language::Spanish => format!(
                        "⚠ Se revirtieron {restored} archivos organizados. No se pudo devolver: {names}"
                    ),
                    Language::German => format!(
                        "⚠ {restored} eingeordnete Dateien wurden zurückgesetzt. Konnte nicht zurückverschoben werden: {names}"
                    ),
                },
            )
        };
        self.post_notice(Post {
            kind: NoticeKind::OrganizeUndo,
            class,
            persist,
            text,
            dedup: Dedup::WhileSameText,
            suppress: false,
        });
        restored
    }

    // ------------------------------------------------------------------------
    // Feature 2: Smart Batch Rename
    // ------------------------------------------------------------------------
    /// The pinned folder, or the folder this listing was read from.
    /// Entries outside that folder are not rename targets.
    fn entries_in_rename_folder(&self, entries: &[FileEntry]) -> (Option<PathBuf>, Vec<FileEntry>) {
        let folder = self
            .plan_pin
            .as_ref()
            .map(|(_, folder)| folder.clone())
            .or_else(|| folder_of_entries(entries).map(Path::to_path_buf))
            .or_else(|| self.shown_folder.clone());
        let kept = entries
            .iter()
            .filter(|entry| entry.category != FileCategory::ParentDir)
            .filter(|entry| {
                folder
                    .as_ref()
                    .is_none_or(|folder| entry_in_folder(entry, folder))
            })
            .cloned()
            .collect();
        (folder, kept)
    }

    pub fn generate_rename_plan(&mut self, entries: &[FileEntry], lang: Language) {
        // Editing the preview drops a confirmation that was about the old rows.
        self.rename_apply_armed = false;
        let (folder, actionable) = self.entries_in_rename_folder(entries);
        // Image names are the empty-stack bar only. A stored step, including
        // ImageContent, goes through `apply_step` (that mode keeps the stem).
        if self.rename_steps.is_empty() && self.rename_mode == SmartRenameMode::ImageContent {
            self.rename_proposals =
                image_name_plan(&actionable, &self.image_names, &self.rename_proposals, lang);
            self.stamp_session_priors();
            if let Some(folder) = folder {
                self.pin_plan(&folder);
            }
            return;
        }
        self.rename_proposals.clear();
        let steps = self.steps_to_fold();
        let mut used_names = HashSet::new();

        for (idx, entry) in actionable.iter().enumerate() {
            // Steps fold onto the disk name. A collision suffix is decided once,
            // after that fold (Elektro: used_names at the end, not per step).
            let folded = fold_rename_steps(entry, idx + 1, &steps, lang);
            let mut new_name = folded.name;
            let conf = folded.confidence;
            let reason = folded.reason;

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
            // `session_has`, not `HashSet::contains`: Windows compares these
            // paths ASCII-case-insensitively, the same way image rows do.
            let prior_step_changed = folded.prior_step_changed || self.session_has(&entry.path);

            self.rename_proposals.push(RenameProposal {
                original_path: entry.path.clone(),
                original_name: entry.name.clone(),
                proposed_name: new_name,
                proposed_path,
                confidence: conf,
                reason,
                selected: changed,
                never_overwrite: false,
                prior_step_changed,
            });
        }
        if let Some(folder) = folder {
            self.pin_plan(&folder);
        }
    }

    /// The steps a preview folds: the bar, or the stored list, and never more
    /// than [`MAX_RENAME_STEPS`].
    ///
    /// Empty `rename_steps` means the bar is the one step. Change the bar and
    /// the grid updates; nothing is stored. That is the single-step preview.
    /// A non-empty list is the whole fold. The bar is not an extra step until
    /// [`Self::add_rename_step`] or an edit stores it. Steps past the cap are
    /// left out here, and [`fold_rename_steps`] drops them again.
    fn steps_to_fold(&self) -> Vec<RenameStep> {
        if self.rename_steps.is_empty() {
            vec![self.bar_step()]
        } else {
            self.rename_steps
                .iter()
                .take(MAX_RENAME_STEPS)
                .cloned()
                .collect()
        }
    }

    /// Appends the bar to the stack and refreshes the preview.
    ///
    /// The first add stores the bar that was already the live step, so the
    /// names stay the same. The next add folds the new bar onto those names.
    /// At [`MAX_RENAME_STEPS`] this is a no-op: the list, the preview, and the
    /// disk stay, and the status line says the 11th was not added.
    /// Does not call [`Self::execute_rename_plan`] or undo.
    fn add_rename_step(&mut self, entries: &[FileEntry], lang: Language) -> bool {
        if self.rename_steps.len() >= MAX_RENAME_STEPS {
            // The stack is memory and the disk is unchanged, so this refusal
            // is not written out: after a restart there is no 11th step.
            self.post_notice(Post {
                kind: NoticeKind::RenameStepLimit,
                class: NoticeClass::Attention,
                persist: false,
                text: I18n::new(lang)
                    .pick([
                        "이름 바꾸기 단계는 최대 10개입니다. 11번째는 추가하지 않았습니다.",
                        "A rename stack holds at most 10 steps. The 11th was not added.",
                        "名前変更の段階は最大10個です。11個目は追加しませんでした。",
                        "重命名步骤最多 10 个。未添加第 11 个。",
                        "Una pila de renombrado tiene como máximo 10 pasos. No se añadió el undécimo.",
                        "Ein Umbenennungsstapel fasst höchstens 10 Schritte. Der 11. wurde nicht hinzugefügt.",
                    ])
                    .to_string(),
                dedup: Dedup::WhileSameText,
                suppress: false,
            });
            return false;
        }
        self.rename_steps.push(self.bar_step());
        self.rename_step_edit = None;
        self.generate_rename_plan(entries, lang);
        true
    }

    /// Loads step `index` into the bar. Later bar edits write back into it.
    fn begin_rename_step_edit(&mut self, index: usize) -> bool {
        let Some(step) = self.rename_steps.get(index) else {
            return false;
        };
        self.rename_mode = step.mode;
        self.rename_custom_prefix = step.prefix.clone();
        self.rename_custom_find = step.find.clone();
        self.rename_custom_replace = step.replace.clone();
        self.rename_step_edit = Some(index);
        true
    }

    /// Stops editing. The stored step and the disk stay as they are.
    fn finish_rename_step_edit(&mut self) {
        self.rename_step_edit = None;
    }

    /// Copies the bar into the step being edited, then rebuilds the preview.
    /// With no edit in progress the stored list is left alone, so a draft bar
    /// does not become an extra fold. Does not rename.
    fn note_rename_bar_changed(&mut self, entries: &[FileEntry], lang: Language) {
        if let Some(index) = self.rename_step_edit {
            if index < self.rename_steps.len() {
                self.rename_steps[index] = self.bar_step();
            } else {
                self.rename_step_edit = None;
            }
        }
        self.generate_rename_plan(entries, lang);
    }

    /// Drops step `index` and refreshes the preview from what remains.
    /// An empty list falls back to the bar as the one step. Does not rename.
    fn delete_rename_step(&mut self, index: usize, entries: &[FileEntry], lang: Language) -> bool {
        if index >= self.rename_steps.len() {
            return false;
        }
        self.rename_steps.remove(index);
        self.rename_step_edit = match self.rename_step_edit {
            Some(editing) if editing == index => None,
            Some(editing) if editing > index => Some(editing - 1),
            other => other,
        };
        self.generate_rename_plan(entries, lang);
        true
    }

    fn bar_step(&self) -> RenameStep {
        RenameStep {
            mode: self.rename_mode,
            prefix: self.rename_custom_prefix.clone(),
            find: self.rename_custom_find.clone(),
            replace: self.rename_custom_replace.clone(),
        }
    }

    /// Session Applies mark the row. Stacked steps set the flag themselves.
    fn stamp_session_priors(&mut self) {
        for i in 0..self.rename_proposals.len() {
            let path = self.rename_proposals[i].original_path.clone();
            if self.session_has(&path) {
                self.rename_proposals[i].prior_step_changed = true;
            }
        }
    }

    fn session_has(&self, path: &Path) -> bool {
        self.rename_session_paths
            .iter()
            .any(|p| paths_equal(p, path))
    }

    /// Remember that Apply moved `from` to `to`. The set holds the file's current
    /// path, so a later preview of the renamed file still matches.
    fn note_session_rename(&mut self, from: &Path, to: &Path) {
        self.rename_session_paths.retain(|p| !paths_equal(p, from));
        self.rename_session_paths.insert(to.to_path_buf());
    }

    /// Reclaims rename temps in `dir`. Returns whether the disk changed.
    /// A folder that cannot be read is left unchecked so a later frame can try
    /// again. Any scan that could read the folder, including one that found
    /// nothing or could not move a temp, is remembered for this visit
    /// ([`Self::end_rename_orphan_visit`]). A temp that could not be moved is
    /// remembered for the whole process and is not tried again.
    /// See [`reclaim_orphans_in`].
    fn reclaim_rename_orphans(&mut self, dir: &Path, lang: Language, hide_notice: bool) -> bool {
        let Some(report) = reclaim_orphans_in(dir, &self.rename_orphan_failed) else {
            return false;
        };
        self.rename_orphan_visit = Some(dir.to_path_buf());
        for id in &report.failed {
            self.rename_orphan_failed.insert(id.clone());
        }
        let disk_changed = !report.restored.is_empty() || !report.quarantined.is_empty();
        // The same temps are not queued again. Accepting them is not painting
        // them and not finishing them. A hidden notice is still accepted, so
        // clearing the hide setting can show it.
        if disk_changed {
            let attention = !report.quarantined.is_empty();
            let keys = report
                .acted
                .iter()
                .map(|id| format!("ok:{id}"))
                .collect::<Vec<_>>();
            self.post_notice(Post {
                kind: NoticeKind::RenameOrphan,
                class: if attention {
                    NoticeClass::Attention
                } else {
                    NoticeClass::Success
                },
                persist: attention,
                text: rename_orphan_status(lang, &report),
                dedup: Dedup::Lifetime(keys),
                suppress: hide_notice,
            });
        }
        if report.unfinished {
            // One notice per temp, so a later success of one file answers
            // only that file's failure.
            for id in &report.failed {
                let name = name_from_fingerprint(id);
                self.post_notice(Post {
                    kind: NoticeKind::RenameOrphan,
                    class: NoticeClass::Attention,
                    persist: true,
                    text: match lang {
                        Language::Korean => format!(
                            "⚠ aifm 임시 파일을 옮기지 못했습니다. 그 파일은 그대로 두었습니다: {name}"
                        ),
                        Language::English => {
                            format!("⚠ Could not move an aifm temp. Left it in place: {name}")
                        }
                        Language::Japanese => format!(
                            "⚠ aifm の一時ファイルを移動できませんでした。そのファイルはそのまま残しました: {name}"
                        ),
                        Language::ChineseSimplified => format!(
                            "⚠ 未能移动 aifm 临时文件。已将其留在原处: {name}"
                        ),
                        Language::Spanish => format!(
                            "⚠ No se pudo mover un temporal de aifm. Se dejó en su sitio: {name}"
                        ),
                        Language::German => format!(
                            "⚠ Eine aifm-Temporärdatei konnte nicht verschoben werden. Sie blieb an ihrem Platz: {name}"
                        ),
                    },
                    dedup: Dedup::Lifetime(vec![format!("fail:{id}")]),
                    suppress: hide_notice,
                });
            }
        }
        disk_changed
    }

    /// Forgets the current visit so the next time the rename tab is shown it
    /// scans again. Notices already queued stay: leaving the tab is not
    /// closing them, and it does not move any file.
    fn end_rename_orphan_visit(&mut self) {
        self.rename_orphan_visit = None;
    }

    /// Keeps the image model's names (or why it gave none) for the next plans.
    pub fn add_image_names(&mut self, answers: Vec<(PathBuf, Result<String, String>)>) {
        self.image_names.extend(answers);
    }

    /// The image naming is running.
    pub fn naming_images(&self) -> bool {
        self.image_names_job.is_some()
    }

    /// Stops the image naming; names already given are kept.
    pub fn cancel_image_names(&mut self) {
        self.image_names_window = None;
        if let Some(job) = self.image_names_job.take() {
            job.cancel();
        }
    }

    /// The images of `entries` to ask about: those without a name yet, or all of
    /// them when every one has one ("모두 다시 받기").
    fn images_to_name(&self, entries: &[FileEntry]) -> Vec<PathBuf> {
        let images: Vec<PathBuf> = entries
            .iter()
            .filter(|e| !e.is_dir && vision::is_image(&e.path))
            .map(|e| e.path.clone())
            .collect();
        let missing: Vec<PathBuf> = images
            .iter()
            .filter(|p| !matches!(self.image_names.get(*p), Some(Ok(_))))
            .cloned()
            .collect();
        if missing.is_empty() {
            images
        } else {
            missing
        }
    }

    /// Sees the image naming through a frame: stops it when its consent was
    /// withdrawn, takes its result, and starts or installs what the bar asked.
    fn drive_image_names(
        &mut self,
        ctx: &egui::Context,
        entries: &[FileEntry],
        ai_cfg: &AiConfig,
        lang: Language,
    ) {
        if let Some(job) = &self.image_names_job {
            job.check_consent(ai_cfg);
            if let Some(out) = job.take() {
                let window_id = self.image_names_window.take();
                self.image_names_job = None;
                // Taken off the worker's slot either way, so it is not read twice.
                // A closed window does not get the names, the note, or a new plan.
                if self.result_visible(window_id) {
                    if self.postpone_screen {
                        self.held_images = Some(HeldImages { window_id, out });
                    } else {
                        self.paint_images(out, entries, lang);
                    }
                }
            }
        }
        let shown = self.open_modal
            && self.active_tab == 1
            && self.rename_mode == SmartRenameMode::ImageContent;
        let route = shown.then(|| vision::route_now(ai_cfg, &mut self.runtime, &self.health));
        self.image_names_blocked = route.as_ref().and_then(|r| r.as_ref().err().cloned());
        match std::mem::replace(&mut self.image_names_ask, ImageNamesAsk::Nothing) {
            ImageNamesAsk::Start => {
                let paths = self.images_to_name(entries);
                if let (Some(Ok(route)), false) = (route, paths.is_empty()) {
                    let ctx = ctx.clone();
                    match vision::Running::start(
                        Task::Name,
                        paths,
                        route,
                        self.health.clone(),
                        lang,
                        Limits::default(),
                        move || ctx.request_repaint(),
                    ) {
                        Ok(job) => {
                            self.image_names_job = Some(job);
                            // The modal's opener, not the toolbar origin. A dropped
                            // plan must not keep a run that belongs to another window.
                            self.image_names_window = self.image_names_owner();
                            self.image_names_note = None;
                            self.image_names_install_hint = false;
                        }
                        Err(e) => self.image_names_note = Some(e),
                    }
                }
            }
            ImageNamesAsk::Install => self.runtime.ask_install(Feature::Vision),
            ImageNamesAsk::Nothing => {}
        }
    }

    /// Image names belong to the window that opened the tool.
    fn image_names_owner(&self) -> Option<usize> {
        let _ = self.origin;
        self.modal_opener
    }

    fn paint_images(&mut self, out: vision::Outcome, entries: &[FileEntry], lang: Language) {
        self.add_image_names(out.answers);
        self.image_names_note = out.note;
        self.image_names_install_hint = out.install_hint;
        // A stack is not replaced by image names when a run finishes.
        // A plan that was dropped (the pane changed, or the opener closed) is
        // not rebuilt from the entries of whatever folder is on screen now.
        if self.rename_steps.is_empty()
            && self.rename_mode == SmartRenameMode::ImageContent
            && self.auto_rename_refresh_allowed(entries)
        {
            self.generate_rename_plan(entries, lang);
        }
    }

    /// Shows results held while a child window could still press ✕.
    /// A window that did press it does not get the screen update.
    pub fn flush_held_results(
        &mut self,
        ctx: &egui::Context,
        entries: &[FileEntry],
        lang: Language,
    ) {
        self.postpone_screen = false;
        if let Some(held) = self.held_classify.take() {
            // Received for this plan, and the plan is still that one. A
            // regenerate bumps the generation even when the row count matches,
            // and a length change with the same generation is not this answer
            // either. Dropping the screen update does not undo the connection
            // flag recorded when the answer was taken.
            let same_generation = held.generation == self.organize_generation;
            let same_length = held.out.guesses.len() == self.organize_proposals.len();
            if self.result_visible(held.window_id) && same_generation && same_length {
                self.paint_classify(held.dir, held.out, lang);
                // This frame already drew the rule folders. One more frame
                // shows the AI folders without waiting for the pointer.
                ctx.request_repaint();
            }
        }
        if let Some(held) = self.held_images.take() {
            if self.result_visible(held.window_id) {
                self.paint_images(held.out, entries, lang);
                // This frame already drew the image bar without this result.
                // One more frame shows the names without waiting for the pointer.
                ctx.request_repaint();
            }
        }
    }

    /// The bar of the image content mode: ask, progress, why it is off, install.
    fn render_image_names_bar(&mut self, ui: &mut egui::Ui, entries: &[FileEntry], i18n: &I18n) {
        ui.horizontal_wrapped(|ui| {
            if let Some(job) = &self.image_names_job {
                ui.spinner();
                if job.preparing() {
                    ui.label(i18n.pick([
                        "로컬 이미지 이해 모델을 준비하는 중…",
                        "Preparing the local image model…",
                        "ローカル画像モデルを準備中…",
                        "正在准备本地图像模型…",
                        "Preparando el modelo local de imágenes…",
                        "Lokales Bildmodell wird vorbereitet…",
                    ]));
                } else {
                    ui.label(format!(
                        "{} {} / {}",
                        i18n.pick([
                            "이미지 이름 추천 중",
                            "Naming images",
                            "画像の名前を提案中",
                            "正在为图像命名",
                            "Nombrando imágenes",
                            "Bilder werden benannt"
                        ]),
                        job.done(),
                        job.total
                    ));
                }
                if ui
                    .small_button(i18n.pick([
                        "취소",
                        "Cancel",
                        "キャンセル",
                        "取消",
                        "Cancelar",
                        "Abbrechen",
                    ]))
                    .clicked()
                {
                    self.cancel_image_names();
                }
                return;
            }
            let todo = self.images_to_name(entries);
            let all_named = todo
                .iter()
                .all(|p| matches!(self.image_names.get(p), Some(Ok(_))));
            let failed = todo
                .iter()
                .any(|p| matches!(self.image_names.get(p), Some(Err(_))));
            let label = if all_named && !todo.is_empty() {
                i18n.pick([
                    "🔁 모두 다시 받기",
                    "🔁 Ask again for all",
                    "🔁 すべて取り直す",
                    "🔁 全部重新获取",
                    "🔁 Pedir de nuevo para todas",
                    "🔁 Für alle neu anfragen",
                ])
            } else if failed {
                i18n.pick([
                    "🔁 실패한 이미지 다시 시도",
                    "🔁 Retry the failed images",
                    "🔁 失敗した画像を再試行",
                    "🔁 重试失败的图像",
                    "🔁 Reintentar las fallidas",
                    "🔁 Fehlgeschlagene erneut versuchen",
                ])
            } else {
                i18n.pick([
                    "🖼 AI 이름 추천 받기",
                    "🖼 Get AI name suggestions",
                    "🖼 AI に名前を提案してもらう",
                    "🖼 获取 AI 命名建议",
                    "🖼 Pedir nombres a la IA",
                    "🖼 KI-Namensvorschläge holen",
                ])
            };
            let enabled = self.image_names_blocked.is_none() && !todo.is_empty();
            if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                self.image_names_ask = ImageNamesAsk::Start;
            }
            if let Some(why) = &self.image_names_blocked {
                ui.small(why.message(i18n.lang));
            } else if todo.is_empty() {
                ui.small(i18n.pick([
                    "이 폴더에 이미지가 없습니다.",
                    "No images in this folder.",
                    "このフォルダーに画像はありません。",
                    "此文件夹中没有图像。",
                    "No hay imágenes en esta carpeta.",
                    "Keine Bilder in diesem Ordner.",
                ]));
            }
            let install = self
                .image_names_blocked
                .as_ref()
                .is_some_and(Blocked::wants_install);
            if (install || self.image_names_install_hint)
                && ui
                    .small_button(i18n.pick([
                        "이미지 이해 설치…",
                        "Install image understanding…",
                        "画像理解をインストール…",
                        "安装图像理解…",
                        "Instalar comprensión de imágenes…",
                        "Bildverständnis installieren…",
                    ]))
                    .clicked()
            {
                self.image_names_ask = ImageNamesAsk::Install;
            }
        });
        if let Some(note) = &self.image_names_note {
            ui.colored_label(crate::ui_kit::Palette::of(ui).warning, note);
        }
        ui.small(i18n.pick(["AI가 지은 이름은 체크한 것만 바뀝니다. 이 모드에서는 접두어·찾기·바꾸기를 쓰지 않습니다.", "Only the AI names you tick are applied. Prefix, find and replace are not used in this mode.", "AI が付けた名前はチェックしたものだけ変わります。このモードでは接頭辞・検索・置換は使いません。", "仅应用已勾选的 AI 名称。此模式不使用前缀、查找和替换。", "Solo se aplican los nombres de la IA que marques. Prefijo, buscar y reemplazar no se usan en este modo.", "Nur angehakte KI-Namen werden übernommen. Präfix, Suchen und Ersetzen gelten in diesem Modus nicht."]));
    }

    /// Renames the ticked proposals; the number renamed. A rename keeps the file's
    /// modified time and, where the file system keeps one, its birth (creation) time.
    /// On Unix the system sets the change time (ctime) on every rename, and no
    /// program can set it back, so ctime is not kept.
    ///
    /// A batch is parked on temporary names, then moved to the final names only
    /// when those paths are free. [`move_path`] replaces an existing file on Unix
    /// (and its copy fallback overwrites everywhere), so applying
    /// `Copy of notes.txt → notes.txt` before `notes.txt → notes_2.txt` would
    /// destroy the second file's bytes. Paths that cannot move without replacing
    /// a file outside the batch stay in the preview.
    pub fn execute_rename_plan(&mut self, lang: Language) -> usize {
        self.rename_apply_armed = false;
        let sources: Vec<PathBuf> = self
            .rename_proposals
            .iter()
            .map(|prop| prop.original_path.clone())
            .collect();
        if self.refuse_plan_that_left_its_folder(lang, &sources) {
            return 0;
        }
        let mut pairs = Vec::new();
        for prop in &self.rename_proposals {
            if !prop.selected || paths_equal(&prop.original_path, &prop.proposed_path) {
                continue;
            }
            // AI names still refuse a target that is on disk right now, including
            // one this batch would otherwise vacate.
            if prop.never_overwrite && prop.proposed_path.exists() {
                continue;
            }
            pairs.push((prop.original_path.clone(), prop.proposed_path.clone()));
        }

        let batch = commit_rename_batch(&pairs);
        for (from, to) in &batch.renamed {
            self.note_session_rename(from, to);
        }
        if !batch.renamed.is_empty() {
            let undo_pairs = batch
                .renamed
                .iter()
                .map(|(from, to)| (to.clone(), from.clone()))
                .collect();
            self.rename_undo_seq.push(crate::fs_engine::next_undo_seq());
            self.rename_undo_stack.push(undo_pairs);
        }
        if batch.failed.is_empty() {
            self.rename_proposals.clear();
        } else {
            self.rename_proposals.retain(|prop| {
                !batch
                    .renamed
                    .iter()
                    .any(|(from, _)| paths_equal(from, &prop.original_path))
            });
        }
        let count = batch.renamed.len();
        let failed = !batch.failed.is_empty();
        self.post_notice(Post {
            kind: NoticeKind::RenameApply,
            class: if failed {
                NoticeClass::Attention
            } else {
                NoticeClass::Success
            },
            persist: failed,
            text: rename_apply_status(lang, count, &batch.failed),
            dedup: Dedup::None,
            suppress: false,
        });
        // A failed rollback can leave `.{name}.aifm-rename-*` in the folder.
        // The next paint of the rename tab scans again. What it reclaims is
        // queued behind this line; it does not replace it.
        self.rename_orphan_visit = None;
        count
    }

    pub fn undo_last_rename(&mut self, lang: Language) -> usize {
        // The names on disk are about to move; a pending confirm would write the old plan.
        self.rename_apply_armed = false;
        let Some(pairs) = self.rename_undo_stack.pop() else {
            self.rename_undo_seq.pop();
            return 0;
        };
        self.rename_undo_seq.pop();
        // Same free-path batch as Apply, so undoing a chain cannot replace a peer.
        let batch = commit_rename_batch(&pairs);
        // Back at the earlier path, and still counted as applied this session.
        for (cur, orig) in &batch.renamed {
            self.note_session_rename(cur, orig);
        }
        if !batch.failed.is_empty() {
            self.rename_undo_seq.push(crate::fs_engine::next_undo_seq());
            self.rename_undo_stack.push(batch.failed.clone());
        }
        self.last_undo_failures = batch.failed.len();
        let restored = batch.renamed.len();
        let failed = !batch.failed.is_empty();
        self.post_notice(Post {
            kind: NoticeKind::RenameUndo,
            class: if failed {
                NoticeClass::Attention
            } else {
                NoticeClass::Success
            },
            persist: failed,
            text: if !failed {
                match lang {
                    Language::Korean => format!("↩ {restored}개 파일 이름을 원래대로 복원했습니다."),
                    Language::English => format!("↩ Reverted {restored} filenames."),
                    Language::Japanese => format!("↩ {restored} 個のファイル名を元に戻しました。"),
                    Language::ChineseSimplified => format!("↩ 已将 {restored} 个文件名还原。"),
                    Language::Spanish => format!("↩ Se revirtieron {restored} nombres de archivo."),
                    Language::German => format!("↩ {restored} Dateinamen wurden zurückgesetzt."),
                }
            } else {
                let names = join_rename_pairs(&batch.failed);
                match lang {
                    Language::Korean => {
                        format!("↩ {restored}개 이름을 되돌렸습니다. 되돌리지 못한 파일: {names}")
                    }
                    Language::English => {
                        format!("↩ Reverted {restored} filenames. Could not move back: {names}")
                    }
                    Language::Japanese => format!(
                        "↩ {restored} 個の名前を元に戻しました。戻せなかったファイル: {names}"
                    ),
                    Language::ChineseSimplified => {
                        format!("↩ 已还原 {restored} 个名称。未能移回的文件: {names}")
                    }
                    Language::Spanish => format!(
                        "↩ Se revirtieron {restored} nombres. No se pudo devolver: {names}"
                    ),
                    Language::German => format!(
                        "↩ {restored} Dateinamen wurden zurückgesetzt. Konnte nicht zurückverschoben werden: {names}"
                    ),
                }
            },
            dedup: Dedup::None,
            suppress: false,
        });
        self.rename_orphan_visit = None;
        restored
    }

    pub fn latest_organize_seq(&self) -> Option<u64> {
        self.organize_undo_seq.last().copied()
    }

    pub fn latest_rename_seq(&self) -> Option<u64> {
        self.rename_undo_seq.last().copied()
    }

    /// The Apply button. Arms confirmation and does not rename.
    /// Disk and proposals stay until [`Self::confirm_rename_apply`].
    pub fn arm_rename_apply(&mut self) {
        self.rename_apply_armed = !self.rename_proposals.is_empty();
    }

    /// Writes the armed preview to disk. A call without a preceding
    /// [`Self::arm_rename_apply`] (cancel, or Apply never clicked) changes nothing.
    pub fn confirm_rename_apply(&mut self, lang: Language) -> usize {
        if !self.rename_apply_armed {
            return 0;
        }
        self.execute_rename_plan(lang)
    }

    /// Drops the confirmation. Disk and proposals stay as they are.
    pub fn cancel_rename_apply(&mut self) {
        self.rename_apply_armed = false;
    }

    // ------------------------------------------------------------------------
    // Feature 3: Smart Conflict Analysis & Resolution
    // ------------------------------------------------------------------------
    pub fn analyze_conflict(
        source: &Path,
        dest: &Path,
        is_move_op: bool,
        lang: Language,
    ) -> ConflictItemAnalysis {
        let file_name = source
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();

        let src_meta = fs::metadata(source).ok();
        let dst_meta = fs::metadata(dest).ok();
        // The link itself, not the file it points at. Apply compares these.
        let source_stamp = EntryStamp::capture(source);
        let dest_stamp = EntryStamp::capture(dest);

        let source_size = src_meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let dest_size = dst_meta.as_ref().map(|m| m.len()).unwrap_or(0);

        let src_time = src_meta.as_ref().and_then(|m| m.modified().ok());
        let dst_time = dst_meta.as_ref().and_then(|m| m.modified().ok());

        let source_modified = Self::clock_text(src_time);
        let dest_modified = Self::clock_text(dst_time);
        let source_created =
            Self::clock_text(src_meta.as_ref().and_then(|meta| meta.created().ok()));
        let dest_created = Self::clock_text(dst_meta.as_ref().and_then(|meta| meta.created().ok()));

        let mut exact_sha256_match = false;
        if source_size == dest_size && source.is_file() && dest.is_file() {
            if let (Ok(c1), Ok(c2)) = (compute_checksums(source), compute_checksums(dest)) {
                exact_sha256_match = c1.sha256 == c2.sha256;
            }
        }

        if exact_sha256_match {
            let explanation = I18n::new(lang)
                .pick([
                    "SHA-256 해시와 파일 크기가 100% 일치하는 완전히 동일한 파일입니다. 불필요한 중복 작업을 피하기 위해 [건너뛰기]를 강력히 권장합니다.",
                    "100% identical SHA-256 hash and byte size. Strongly recommend [Skip] to avoid redundant I/O.",
                    "SHA-256 ハッシュとファイルサイズが 100% 一致する、まったく同じファイルです。無駄な重複処理を避けるため [スキップ] を強くおすすめします。",
                    "SHA-256 哈希与文件大小 100% 一致，是完全相同的文件。为避免多余的重复操作，强烈建议 [跳过]。",
                    "Hash SHA-256 y tamaño en bytes idénticos al 100 %. Se recomienda encarecidamente [Omitir] para evitar E/S redundante.",
                    "SHA-256-Hash und Dateigröße stimmen zu 100 % überein. [Überspringen] wird dringend empfohlen, um überflüssige E/A zu vermeiden.",
                ])
                .to_string();
            return ConflictItemAnalysis {
                source_path: source.to_path_buf(),
                dest_path: dest.to_path_buf(),
                source_stamp,
                dest_stamp,
                file_name,
                is_move_op,
                source_size,
                dest_size,
                source_modified,
                dest_modified,
                source_created,
                dest_created,
                exact_sha256_match: true,
                content_similarity: 1.0,
                recommended_decision: ConflictDecision::Skip,
                chosen_decision: ConflictDecision::Skip,
                confidence: 0.99,
                explanation,
                tag: ConflictTag::Scan,
                through_link: false,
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
                    match lang {
                        Language::Korean => format!(
                            "내용 유사도가 {:.0}%로 같은 문서/미디어의 수정본으로 판단되며, 원본(Source)이 더 최신이거나 상세합니다. [덮어쓰기]를 권장합니다.",
                            similarity * 100.0
                        ),
                        Language::English => format!(
                            "High content similarity ({:.0}%) and source is newer/larger. Recommend [Overwrite with Source].",
                            similarity * 100.0
                        ),
                        Language::Japanese => format!(
                            "内容の類似度が {:.0}% で、同じ文書・メディアの修正版と判断されます。元(Source)の方が新しいか詳しいです。[上書き] をおすすめします。",
                            similarity * 100.0
                        ),
                        Language::ChineseSimplified => format!(
                            "内容相似度为 {:.0}%，判断为同一文档或媒体的修订版，来源 (Source) 更新或更详细。建议 [覆盖]。",
                            similarity * 100.0
                        ),
                        Language::Spanish => format!(
                            "Similitud de contenido alta ({:.0} %) y el origen es más reciente o más grande. Se recomienda [Sobrescribir con el origen].",
                            similarity * 100.0
                        ),
                        Language::German => format!(
                            "Hohe Inhaltsähnlichkeit ({:.0} %) und die Quelle ist neuer oder größer. Empfehlung: [Mit Quelle überschreiben].",
                            similarity * 100.0
                        ),
                    },
                )
            } else {
                (
                    ConflictDecision::Skip,
                    0.85,
                    match lang {
                        Language::Korean => format!(
                            "내용 유사도가 {:.0}%로 거의 동일하며 대상 폴더의 파일이 이미 최신 상태입니다. [건너뛰기]를 권장합니다.",
                            similarity * 100.0
                        ),
                        Language::English => format!(
                            "High content similarity ({:.0}%) and destination is already newer. Recommend [Skip].",
                            similarity * 100.0
                        ),
                        Language::Japanese => format!(
                            "内容の類似度が {:.0}% でほぼ同じであり、対象フォルダーのファイルはすでに新しい状態です。[スキップ] をおすすめします。",
                            similarity * 100.0
                        ),
                        Language::ChineseSimplified => format!(
                            "内容相似度为 {:.0}%，几乎相同，目标文件夹中的文件已经较新。建议 [跳过]。",
                            similarity * 100.0
                        ),
                        Language::Spanish => format!(
                            "Similitud de contenido alta ({:.0} %) y el destino ya es más reciente. Se recomienda [Omitir].",
                            similarity * 100.0
                        ),
                        Language::German => format!(
                            "Hohe Inhaltsähnlichkeit ({:.0} %) und das Ziel ist bereits neuer. Empfehlung: [Überspringen].",
                            similarity * 100.0
                        ),
                    },
                )
            }
        } else {
            (
                ConflictDecision::KeepBothWithSuffix,
                0.93,
                match lang {
                    Language::Korean => format!(
                        "파일 이름은 같지만 내용 유사도가 {:.0}%로 낮아 서로 다른 별개의 파일로 판단됩니다. 데이터 손실 방지를 위해 [둘 다 유지(새 이름 저장)]를 권장합니다.",
                        similarity * 100.0
                    ),
                    Language::English => format!(
                        "Low content similarity ({:.0}%) indicates two distinct files sharing the same name. Recommend [Keep Both (Auto-Rename)] to prevent data loss.",
                        similarity * 100.0
                    ),
                    Language::Japanese => format!(
                        "ファイル名は同じでも内容の類似度は {:.0}% と低く、別々のファイルと判断されます。データの消失を防ぐため [両方残す (新しい名前で保存)] をおすすめします。",
                        similarity * 100.0
                    ),
                    Language::ChineseSimplified => format!(
                        "文件名相同，但内容相似度仅为 {:.0}%，判断为两个不同的文件。为防止数据丢失，建议 [两者都保留（自动重命名）]。",
                        similarity * 100.0
                    ),
                    Language::Spanish => format!(
                        "Una similitud de contenido baja ({:.0} %) indica dos archivos distintos con el mismo nombre. Se recomienda [Conservar ambos (renombrar automáticamente)] para evitar pérdida de datos.",
                        similarity * 100.0
                    ),
                    Language::German => format!(
                        "Geringe Inhaltsähnlichkeit ({:.0} %) bedeutet zwei verschiedene Dateien mit demselben Namen. Empfehlung: [Beide behalten (automatisch umbenennen)], damit nichts verloren geht.",
                        similarity * 100.0
                    ),
                },
            )
        };

        ConflictItemAnalysis {
            source_path: source.to_path_buf(),
            dest_path: dest.to_path_buf(),
            source_stamp,
            dest_stamp,
            file_name,
            is_move_op,
            source_size,
            dest_size,
            source_modified,
            dest_modified,
            source_created,
            dest_created,
            exact_sha256_match: false,
            content_similarity: similarity,
            recommended_decision: recommended,
            chosen_decision: recommended,
            confidence,
            explanation,
            tag: ConflictTag::Scan,
            through_link: false,
        }
    }

    fn clock_text(time: Option<std::time::SystemTime>) -> String {
        time.map(|time| {
            let dt: DateTime<Local> = time.into();
            dt.format("%Y-%m-%d %H:%M:%S").to_string()
        })
        .unwrap_or_else(|| "-".to_string())
    }

    /// How many times the conflict list has been applied.
    pub fn conflict_applies(&self) -> u64 {
        self.conflict_applies
    }

    /// How many times the list was closed without applying.
    pub fn conflict_cancels(&self) -> u64 {
        self.conflict_cancels
    }

    /// Failed moves or copies in the last apply. Zero when none has run.
    pub fn last_conflict_failures(&self) -> usize {
        self.last_conflict
            .as_ref()
            .map(|outcome| outcome.failures.len())
            .unwrap_or(0)
    }

    /// A scan overwrite whose destination is not under the live pin, or whose
    /// path from the pin to the destination contains a link.
    ///
    /// A copy or move already named its own destination, so it is not this
    /// check. With no window and no broken pin, an overwrite keeps the
    /// previous behavior. Lexical [`path_is_under`] still runs. A link is
    /// detected with `symlink_metadata` only and is not followed.
    fn scan_overwrite_block(&self, item: &ConflictItemAnalysis) -> Option<PinBlock> {
        if !item.tag.is_scan() {
            return None;
        }
        match &self.plan_pin {
            Some((id, folder)) if self.modal_opener == Some(*id) => {
                if !path_is_under(&item.dest_path, folder) {
                    return Some(PinBlock::Outside);
                }
                match link_on_pin_path(folder, &item.dest_path) {
                    LinkOnPath::ThroughLink => Some(PinBlock::ThroughLink),
                    LinkOnPath::Unreadable => Some(PinBlock::Outside),
                    LinkOnPath::Clear => None,
                }
            }
            Some(_) => Some(PinBlock::Outside),
            None => {
                if self.modal_opener.is_some() || self.plan_dropped {
                    Some(PinBlock::Outside)
                } else {
                    None
                }
            }
        }
    }

    /// The same pin and link check, immediately before the write, plus an open
    /// of the last component that does not follow a link. On Windows that open
    /// also sets `FILE_FLAG_BACKUP_SEMANTICS`: without it a directory, a
    /// junction, or a directory symlink fails to open and is reported as an
    /// ordinary name.
    ///
    /// A test hook runs once here so a path can become a link after the first
    /// check. While the pin is live, an open error other than a missing name
    /// is unreadable and is refused the same way an lstat that cannot be read
    /// is refused. A missing name is not a link. A clear pin also keeps the
    /// pin directory open. The copy or move then walks from that handle and
    /// does not look the destination up from the root again.
    /// Steps of `source` when it is inside the live pin. `..` is folded first
    /// and a leftover parent step is not returned, so a later walk never
    /// opens `..`.
    fn source_pin_steps(&self, source: &Path) -> Option<Vec<crate::pinned_write::RelStep>> {
        let (_, folder) = self.plan_pin.as_ref()?;
        let folded = fold_lexical(source)?;
        let raw = steps_after_pin(folder, &folded)?;
        let steps: Vec<_> = raw
            .into_iter()
            .map(|step| match step {
                PinStep::Dot => crate::pinned_write::RelStep::Dot,
                PinStep::DotDot => crate::pinned_write::RelStep::Up,
                PinStep::Name(name) => crate::pinned_write::RelStep::Name(name),
            })
            .collect();
        if steps.is_empty()
            || steps
                .iter()
                .any(|step| matches!(step, crate::pinned_write::RelStep::Up))
        {
            return None;
        }
        Some(steps)
    }

    fn recheck_scan_write(&self, item: &ConflictItemAnalysis, dest: &Path) -> Recheck {
        if !item.tag.is_scan() {
            return Recheck::Plain;
        }
        take_scan_write_recheck();
        if let Some(block) = self.scan_overwrite_block(item) {
            return Recheck::Refuse(block);
        }
        // Without a live pin, a symlink destination is still replaced as a
        // link (the copy does not follow it). The no-follow open is only the
        // last look on a path the pin check just called clear.
        let pinned = matches!(
            &self.plan_pin,
            Some((id, _)) if self.modal_opener == Some(*id)
        );
        if !pinned {
            return Recheck::Plain;
        }
        if let Some(block) = pinned_last_open_block(dest) {
            return Recheck::Refuse(block);
        }
        let Some((_, folder)) = &self.plan_pin else {
            return Recheck::Plain;
        };
        // `path_is_under` already folded `..` and allowed `pin/sub/../file`.
        // Walk that folded path. Opening `..` from a directory fd follows the
        // directory's real parent, which can be outside the pin if the
        // directory was moved after it was opened.
        let Some(folded) = fold_lexical(dest) else {
            return Recheck::Refuse(PinBlock::Outside);
        };
        let Some(steps) = steps_after_pin(folder, &folded) else {
            return Recheck::Refuse(PinBlock::Outside);
        };
        let steps = steps
            .into_iter()
            .map(|step| match step {
                PinStep::Dot => crate::pinned_write::RelStep::Dot,
                PinStep::DotDot => crate::pinned_write::RelStep::Up,
                PinStep::Name(name) => crate::pinned_write::RelStep::Name(name),
            })
            .collect();
        match crate::pinned_write::PinnedWrite::open(folder, &folded, steps) {
            Ok(write) => Recheck::Pinned(write),
            Err(crate::pinned_write::Fail::Link) => Recheck::Refuse(PinBlock::ThroughLink),
            Err(_) => Recheck::Refuse(PinBlock::Outside),
        }
    }

    fn notice_overwrite_left_alone(&mut self, i18n: &I18n) {
        self.post_notice(Post {
            kind: NoticeKind::ConflictResolved,
            class: NoticeClass::Attention,
            persist: false,
            text: i18n
                .pick([
                    "덮어쓰지 않았습니다. 대상이 이 창의 폴더 밖이거나 폴더가 바뀌었습니다. 파일은 그대로입니다.",
                    "Nothing was overwritten. The file is outside this window's folder, or the folder changed. The files were left as they are.",
                    "上書きしませんでした。対象がこのウィンドウのフォルダーの外にあるか、フォルダーが変わりました。ファイルはそのままです。",
                    "未进行覆盖。目标在此窗口的文件夹之外，或文件夹已改变。文件保持原样。",
                    "No se sobrescribió nada. El archivo está fuera de la carpeta de esta ventana, o la carpeta cambió. Los archivos se dejaron como estaban.",
                    "Nichts wurde überschrieben. Die Datei liegt außerhalb des Ordners dieses Fensters, oder der Ordner hat sich geändert. Die Dateien blieben unverändert.",
                ])
                .to_string(),
            dedup: Dedup::WhileSameText,
            suppress: false,
        });
    }

    /// Pin refusals and link refusals share one notice. A pass that only
    /// refused links names the link. A pass that only refused the pin keeps
    /// the older sentence.
    fn notice_refused_overwrites(&mut self, i18n: &I18n, refused_pin: usize, refused_link: usize) {
        if refused_link == 0 {
            self.notice_overwrite_left_alone(i18n);
            return;
        }
        let mut text = i18n
            .pick([
                "덮어쓰지 않았습니다. ",
                "Nothing was overwritten. ",
                "上書きしませんでした。 ",
                "未进行覆盖。 ",
                "No se sobrescribió nada. ",
                "Nichts wurde überschrieben. ",
            ])
            .to_string();
        if refused_pin > 0 {
            text.push_str(&i18n.status_conflicts_outside_pin(refused_pin));
            text.push(' ');
        }
        text.push_str(&i18n.status_conflicts_through_link(refused_link));
        text.push_str(i18n.pick([
            " 파일은 그대로입니다.",
            " The files were left as they are.",
            " ファイルはそのままです。",
            " 文件保持原样。",
            " Los archivos se dejaron como estaban.",
            " Die Dateien blieben unverändert.",
        ]));
        self.post_notice(Post {
            kind: NoticeKind::ConflictResolved,
            class: NoticeClass::Attention,
            persist: false,
            text,
            dedup: Dedup::WhileSameText,
            suppress: false,
        });
    }

    pub fn apply_conflict_resolutions(&mut self, i18n: &I18n) -> usize {
        let mut resolved = 0usize;
        let mut skipped_changed = 0usize;
        let mut skipped_unidentified = 0usize;
        let mut failed_names = Vec::new();
        let mut failures = Vec::new();
        let mut book = crate::conflict_auto::Book::default();
        let mut put_back = Vec::new();
        let mut refused_pin = 0usize;
        let mut refused_link = 0usize;
        let items = std::mem::take(&mut self.pending_conflicts);

        for mut item in items {
            // A scan overwrite, keep-both, or later auto pass is judged before
            // the stamp check. A link cycle cannot be stated, and that must be
            // recorded as a link rather than as a missing file id. Copy and
            // move rows are not this check. Links are not followed.
            if matches!(
                item.chosen_decision,
                ConflictDecision::OverwriteWithSource | ConflictDecision::KeepBothWithSuffix
            ) {
                if let Some(block) = self.scan_overwrite_block(&item) {
                    match block {
                        PinBlock::ThroughLink => {
                            refused_link += 1;
                            item.through_link = true;
                        }
                        PinBlock::Outside => {
                            refused_pin += 1;
                            item.through_link = false;
                        }
                    }
                    put_back.push(item);
                    continue;
                }
            }
            // Skip was chosen on purpose. A file that changed while this dialog
            // was open is not moved or copied, and `move_path` itself still
            // replaces a destination when called directly.
            //
            // The check and the move or copy are not one operation. A file can
            // still be replaced after this check and before the system call.
            // What this stops is a choice made against a file that had already
            // changed. Without a file id, size and modified time are not enough
            // to know an overwrite still names that file, so that overwrite is
            // refused. A destination symlink is not written through. The copy
            // is staged beside the link and renamed onto it, which replaces
            // the link itself and leaves the file it pointed at. On a directory
            // the link is removed before that rename, and if it cannot be
            // restored the staged copy is kept and reported.
            if item.chosen_decision != ConflictDecision::Skip {
                match conflict_skip(&item) {
                    Some(ConflictSkip::Changed) => {
                        skipped_changed += 1;
                        continue;
                    }
                    Some(ConflictSkip::Unidentified) => {
                        skipped_unidentified += 1;
                        continue;
                    }
                    None => {}
                }
            }
            match item.chosen_decision {
                ConflictDecision::Skip => {
                    resolved += 1;
                }
                ConflictDecision::OverwriteWithSource => {
                    let recheck = self.recheck_scan_write(&item, &item.dest_path);
                    let source_steps = self.source_pin_steps(&item.source_path);
                    match transfer_overwrite_checked(
                        &item.source_path,
                        &item.dest_path,
                        item.is_move_op,
                        recheck,
                        source_steps,
                        &mut book,
                    ) {
                        Ok(()) => resolved += 1,
                        Err(TransferErr::Block(block)) => {
                            record_pin_block(&mut item, block, &mut refused_pin, &mut refused_link);
                            put_back.push(item);
                            continue;
                        }
                        Err(TransferErr::Copy(err)) => {
                            failures.push((item.file_name.clone(), err.clone()));
                            failed_names.push(conflict_failure_name(
                                i18n,
                                item.file_name,
                                &err,
                                &[],
                            ))
                        }
                    }
                }
                ConflictDecision::KeepBothWithSuffix => {
                    let unique_dst = match ensure_unique_destination(&item.dest_path) {
                        Ok(path) => path,
                        Err(err) => {
                            let err = crate::fs_engine::CopyReport::from(err);
                            failures.push((item.file_name.clone(), err.clone()));
                            failed_names.push(conflict_failure_name(
                                i18n,
                                item.file_name,
                                &err,
                                &[],
                            ));
                            continue;
                        }
                    };
                    let recheck = self.recheck_scan_write(&item, &unique_dst);
                    match transfer_checked(&item.source_path, &unique_dst, item.is_move_op, recheck)
                    {
                        Ok(()) => resolved += 1,
                        Err(TransferErr::Block(block)) => {
                            record_pin_block(&mut item, block, &mut refused_pin, &mut refused_link);
                            put_back.push(item);
                            continue;
                        }
                        Err(TransferErr::Copy(err)) => {
                            failures.push((item.file_name.clone(), err.clone()));
                            failed_names.push(conflict_failure_name(
                                i18n,
                                item.file_name,
                                &err,
                                &[],
                            ))
                        }
                    }
                }
            }
        }

        self.remember_pass_conflicts(&book);
        if book.undo.has_work() {
            self.conflict_auto_undo.push(book.undo);
        }

        // Every refused overwrite was blocked before a write. Nothing was
        // copied or moved, and the rows stay so the choice is still visible.
        if (refused_pin > 0 || refused_link > 0)
            && resolved == 0
            && skipped_changed == 0
            && skipped_unidentified == 0
            && failures.is_empty()
        {
            self.pending_conflicts = put_back;
            self.notice_refused_overwrites(i18n, refused_pin, refused_link);
            return 0;
        }

        // Some rows ran and some overwrites were refused. One notice has to
        // name both counts. The "nothing was written" line would contradict
        // the rows that did run.
        self.pending_conflicts = put_back;
        self.last_conflict = Some(ConflictOutcome {
            resolved,
            skipped_changed,
            skipped_unidentified,
            failures,
            auto_counts: None,
            park_folders: book.conflicts_dirs.len(),
        });
        let (mut class, persist, mut text) = conflict_result_notice(
            i18n,
            resolved,
            skipped_changed,
            skipped_unidentified,
            &failed_names,
        );
        if refused_pin > 0 {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&i18n.status_conflicts_outside_pin(refused_pin));
            if failed_names.is_empty() {
                class = NoticeClass::Attention;
            }
        }
        if refused_link > 0 {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&i18n.status_conflicts_through_link(refused_link));
            if failed_names.is_empty() {
                class = NoticeClass::Attention;
            }
        }
        append_park_folders(i18n, &mut text, book.conflicts_dirs.len());
        self.conflict_applies = self.conflict_applies.saturating_add(1);
        self.post_notice(Post {
            kind: NoticeKind::ConflictResolved,
            class,
            persist,
            text,
            dedup: Dedup::WhileSameText,
            suppress: false,
        });
        resolved
    }

    /// Apply the date criterion to every conflict still in the list.
    ///
    /// The same file-id and “this changed while the window was open” checks as
    /// an overwrite run first, because a source win replaces the destination.
    /// A folder is the exception: only the folder's identity is required.
    /// Files inside are judged when the merge reaches them, so an edit in the
    /// folder after the window opened is not a refusal. `conflict_applies`
    /// and `last_conflict` move the way Apply does, so a cut clipboard still
    /// clears only after a pass with no failures.
    pub fn auto_resolve_conflicts(&mut self, i18n: &I18n, criterion: ConflictCriterion) -> usize {
        let mut resolved = 0usize;
        let mut skipped_changed = 0usize;
        let mut skipped_unidentified = 0usize;
        let mut failed_names = Vec::new();
        let mut failures = Vec::new();
        let mut book = crate::conflict_auto::Book::default();
        let mut put_back = Vec::new();
        let mut refused_pin = 0usize;
        let mut refused_link = 0usize;
        let items = std::mem::take(&mut self.pending_conflicts);
        let use_created = criterion == ConflictCriterion::Created;
        for mut item in items {
            if let Some(block) = self.scan_overwrite_block(&item) {
                match block {
                    PinBlock::ThroughLink => {
                        refused_link += 1;
                        item.through_link = true;
                    }
                    PinBlock::Outside => {
                        refused_pin += 1;
                        item.through_link = false;
                    }
                }
                put_back.push(item);
                continue;
            }
            let opened = match self.recheck_scan_write(&item, &item.dest_path) {
                Recheck::Refuse(block) => {
                    record_pin_block(&mut item, block, &mut refused_pin, &mut refused_link);
                    put_back.push(item);
                    continue;
                }
                // No live pin: resolve-for-me still parks and places by path.
                Recheck::Plain => None,
                Recheck::Pinned(write) => Some(write),
            };
            match conflict_blocks_auto(&item) {
                Some(ConflictSkip::Changed) => {
                    skipped_changed += 1;
                    continue;
                }
                Some(ConflictSkip::Unidentified) => {
                    skipped_unidentified += 1;
                    continue;
                }
                None => {}
            }
            let applied = if let Some(write) = opened {
                let source_steps = self.source_pin_steps(&item.source_path);
                crate::conflict_auto::apply_pinned(
                    write,
                    &item.source_path,
                    source_steps,
                    &item.dest_path,
                    item.is_move_op,
                    use_created,
                    &mut book,
                )
            } else {
                crate::conflict_auto::apply_one(
                    &item.source_path,
                    &item.dest_path,
                    item.is_move_op,
                    use_created,
                    &mut book,
                )
            };
            match applied {
                Ok(()) => resolved += 1,
                Err(err) if err == crate::conflict_auto::PIN_LINK_NOT_FOLLOWED => {
                    refused_link += 1;
                    item.through_link = true;
                    put_back.push(item);
                }
                Err(err) => {
                    failures.push((item.file_name.clone(), err.clone()));
                    failed_names.push(conflict_failure_name(i18n, item.file_name, &err, &[]));
                }
            }
        }
        self.remember_pass_conflicts(&book);
        if book.undo.has_work() {
            self.conflict_auto_undo.push(book.undo);
        }
        self.pending_conflicts = put_back;
        if (refused_pin > 0 || refused_link > 0)
            && resolved == 0
            && skipped_changed == 0
            && skipped_unidentified == 0
            && failures.is_empty()
        {
            self.notice_refused_overwrites(i18n, refused_pin, refused_link);
            return 0;
        }
        let (mut class, persist, mut text) = auto_result_notice(
            i18n,
            &book.counts,
            resolved,
            skipped_changed,
            skipped_unidentified,
            &failed_names,
        );
        if refused_pin > 0 {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&i18n.status_conflicts_outside_pin(refused_pin));
            if failed_names.is_empty() {
                class = NoticeClass::Attention;
            }
        }
        if refused_link > 0 {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(&i18n.status_conflicts_through_link(refused_link));
            if failed_names.is_empty() {
                class = NoticeClass::Attention;
            }
        }
        append_park_folders(i18n, &mut text, book.conflicts_dirs.len());
        self.last_conflict = Some(ConflictOutcome {
            resolved,
            skipped_changed,
            skipped_unidentified,
            failures,
            auto_counts: Some(book.counts),
            park_folders: book.conflicts_dirs.len(),
        });
        self.conflict_applies = self.conflict_applies.saturating_add(1);
        self.post_notice(Post {
            kind: NoticeKind::ConflictResolved,
            class,
            persist,
            text,
            dedup: Dedup::WhileSameText,
            suppress: false,
        });
        resolved
    }

    /// Put back the newest “resolve for me” pass. A file that changed, or a
    /// name that now belongs to a different file, is left in place.
    pub fn undo_last_conflict_auto(&mut self, i18n: &I18n) -> usize {
        let Some(bundle) = self.conflict_auto_undo.pop() else {
            return 0;
        };
        let outcome = crate::conflict_auto::undo_pass(bundle);
        let restored = outcome.restored;
        let skipped = outcome.skipped_names.len();
        if let Some(retry) = outcome.retry {
            self.conflict_auto_undo.push(retry);
        }
        let mut text = i18n.conflict_undo_done(restored);
        if skipped > 0 {
            text.push(' ');
            text.push_str(&i18n.status_conflicts_changed(skipped));
            text.push(' ');
            text.push_str(&outcome.skipped_names.join(", "));
        }
        self.post_notice(Post {
            kind: NoticeKind::ConflictResolved,
            class: if skipped == 0 {
                NoticeClass::Success
            } else {
                NoticeClass::Attention
            },
            persist: skipped > 0,
            text,
            dedup: Dedup::None,
            suppress: false,
        });
        restored
    }

    /// After a refresh, name a kept link copy by the path that is still there.
    pub fn settle_conflict_link_notice(&mut self, i18n: &I18n, reports: &[LinkCopyReclaim]) {
        let Some(outcome) = self.last_conflict.take() else {
            return;
        };
        let failed = outcome
            .failures
            .iter()
            .map(|(name, err)| conflict_failure_name(i18n, name.clone(), err, reports))
            .collect::<Vec<_>>();
        let (_, _, mut text) = if let Some(counts) = &outcome.auto_counts {
            auto_result_notice(
                i18n,
                counts,
                outcome.resolved,
                outcome.skipped_changed,
                outcome.skipped_unidentified,
                &failed,
            )
        } else {
            conflict_result_notice(
                i18n,
                outcome.resolved,
                outcome.skipped_changed,
                outcome.skipped_unidentified,
                &failed,
            )
        };
        append_park_folders(i18n, &mut text, outcome.park_folders);
        let _ = self
            .notice_queue
            .rewrite_kind(NoticeKind::ConflictResolved, text);
    }

    pub fn apply_conflict_template(&mut self, template_idx: usize, lang: Language) {
        let templates = builtin_conflict_templates();
        if template_idx >= templates.len() {
            return;
        }
        self.active_conflict_template_idx = template_idx;
        let tpl = &templates[template_idx];

        for item in &mut self.pending_conflicts {
            // A copy or move row already has the decision the user chose.
            if item.tag.is_copy_move() {
                continue;
            }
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
                        if item.source_modified >= item.dest_modified
                            || item.source_size > item.dest_size
                        {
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

        self.post_notice(Post {
            kind: NoticeKind::ConflictTemplate,
            class: NoticeClass::Success,
            persist: false,
            text: {
                let tpl_name = tpl.name(&I18n::new(lang));
                match lang {
                    Language::Korean => format!("⚖ 내장 충돌 해결 템플릿 적용됨: {tpl_name}"),
                    Language::English => {
                        format!("⚖ Applied built-in conflict template: {tpl_name}")
                    }
                    Language::Japanese => {
                        format!("⚖ 内蔵の衝突解決テンプレートを適用しました: {tpl_name}")
                    }
                    Language::ChineseSimplified => {
                        format!("⚖ 已应用内置冲突处理模板: {tpl_name}")
                    }
                    Language::Spanish => {
                        format!("⚖ Plantilla de conflictos integrada aplicada: {tpl_name}")
                    }
                    Language::German => {
                        format!("⚖ Eingebaute Konfliktvorlage angewendet: {tpl_name}")
                    }
                }
            },
            dedup: Dedup::WhileSameText,
            suppress: false,
        });
    }

    /// Adds copy or move conflicts behind the rows already waiting.
    ///
    /// The same source and destination are not added twice. A scan row has
    /// no window, and a pin break deletes scan rows, so that row becomes
    /// this copy or move. The decision already chosen on it stays. A copy or
    /// move that is already waiting keeps its own window. Returns how many
    /// rows were added.
    pub fn queue_copy_move_conflicts(
        &mut self,
        items: Vec<ConflictItemAnalysis>,
        opener: Option<usize>,
    ) -> usize {
        let mut added = 0usize;
        for mut item in items {
            item.tag = ConflictTag::CopyMove { queued_by: opener };
            if let Some(old) = self.pending_conflicts.iter_mut().find(|old| {
                paths_equal(&old.source_path, &item.source_path)
                    && paths_equal(&old.dest_path, &item.dest_path)
            }) {
                // Replacing the whole row would put the template decision
                // back, including an overwrite the user had already set to
                // skip. Leaving the scan tag would drop `queued_by`, and the
                // next pin break would delete the copy.
                if old.tag.is_scan() {
                    old.tag = item.tag;
                    old.through_link = false;
                    old.is_move_op = item.is_move_op;
                    old.source_stamp = item.source_stamp;
                    old.dest_stamp = item.dest_stamp;
                    old.source_size = item.source_size;
                    old.dest_size = item.dest_size;
                    old.source_modified = item.source_modified;
                    old.dest_modified = item.dest_modified;
                    old.source_created = item.source_created;
                    old.dest_created = item.dest_created;
                }
                continue;
            }
            self.pending_conflicts.push(item);
            added += 1;
        }
        added
    }

    /// The folder a scan from a window is allowed to record.
    ///
    /// A live pin wins, so a listing that also contains another window's files
    /// does not become part of the result. With no pin yet, the folder on
    /// screen is pinned. A scan that was not opened from a window is not pinned.
    fn folder_for_conflict_scan(&mut self, entries: &[FileEntry]) -> Option<PathBuf> {
        if let Some((id, folder)) = self.plan_pin.clone() {
            if self.modal_opener == Some(id) {
                return Some(folder);
            }
        }
        self.modal_opener?;
        let folder = self
            .shown_folder
            .clone()
            .or_else(|| folder_of_entries(entries).map(Path::to_path_buf))?;
        self.pin_plan(&folder);
        Some(folder)
    }

    pub fn scan_folder_for_conflicts(&mut self, entries: &[FileEntry], lang: Language) {
        // Copy and move rows stay. The scan replaces only the rows it found itself.
        // The template below is applied to the scan rows, then the copy and move
        // rows are put back, so the template does not rewrite their decision.
        // Breaking the pin does not come through here; those rows are not in the plan.
        let kept_copy_moves: Vec<_> = self
            .pending_conflicts
            .drain(..)
            .filter(|item| item.tag.is_copy_move())
            .collect();
        let folder = self.folder_for_conflict_scan(entries);
        let files: Vec<&FileEntry> = entries
            .iter()
            .filter(|entry| entry.category != FileCategory::ParentDir && !entry.is_dir)
            .filter(|entry| {
                folder
                    .as_ref()
                    .is_none_or(|folder| entry_in_folder(entry, folder))
            })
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
                    let item = Self::analyze_conflict(&f2.path, &f1.path, false, lang);
                    if same_canonical_stem
                        || item.exact_sha256_match
                        || item.content_similarity >= 0.80
                    {
                        self.pending_conflicts.push(item);
                    }
                }
            }
        }

        let found = self.pending_conflicts.len();
        // Put the copy and move rows back before the notice and the template.
        // The count above is the scan only. The template skips these rows.
        self.pending_conflicts.extend(kept_copy_moves);
        let (class, text) = if found == 0 {
            (
                NoticeClass::Success,
                I18n::new(lang)
                    .pick([
                        "✅ 현재 폴더에서 중복되거나 이름이 충돌하는 파일 쌍이 발견되지 않았습니다.",
                        "✅ No duplicate or colliding file pairs found in current folder.",
                        "✅ 現在のフォルダーに重複または名前が衝突するファイルの組は見つかりませんでした。",
                        "✅ 当前文件夹中未发现重复或名称冲突的文件对。",
                        "✅ No se encontraron pares de archivos duplicados o en conflicto en la carpeta actual.",
                        "✅ Im aktuellen Ordner wurden keine doppelten oder kollidierenden Dateipaare gefunden.",
                    ])
                    .to_string(),
            )
        } else {
            (
                NoticeClass::Attention,
                match lang {
                    Language::Korean => format!(
                        "🔍 현재 폴더에서 중복/유사 충돌 후보 {found}건을 찾아 해시·유사도 분석을 마쳤습니다."
                    ),
                    Language::English => format!(
                        "🔍 Found and analyzed {found} duplicate/colliding file pairs in current folder."
                    ),
                    Language::Japanese => format!(
                        "🔍 現在のフォルダーで重複・類似の衝突候補 {found} 件を見つけ、ハッシュと類似度の分析を終えました。"
                    ),
                    Language::ChineseSimplified => format!(
                        "🔍 在当前文件夹中找到 {found} 组重复或相似冲突候选，并已完成哈希与相似度分析。"
                    ),
                    Language::Spanish => format!(
                        "🔍 Se encontraron y analizaron {found} pares duplicados o en conflicto en la carpeta actual."
                    ),
                    Language::German => format!(
                        "🔍 {found} doppelte oder kollidierende Dateipaare im aktuellen Ordner gefunden und analysiert."
                    ),
                },
            )
        };
        // The rows are the work. This line only says they were found, and it
        // is not kept after exit: `pending_conflicts` is memory, so after a
        // restart the sentence would name a list that is not there. A file
        // that fails to move is reported by the resolve step, which does persist.
        self.post_notice(Post {
            kind: NoticeKind::ConflictScan,
            class,
            persist: false,
            text,
            dedup: Dedup::WhileSameText,
            suppress: false,
        });
        // The scan result is the notice the user came for. Applying the
        // current template is the follow-up, so its success line waits behind.
        // Copy and move rows are already back and the template leaves them.
        let tpl_idx = self.active_conflict_template_idx;
        self.apply_conflict_template(tpl_idx, lang);
    }

    /// Renders the local organize tools window (rule-based organize, rename, conflict resolver, model downloads)
    #[allow(clippy::too_many_arguments)]
    pub fn render_window(
        &mut self,
        ctx: &egui::Context,
        current_dir: &Path,
        entries: &[FileEntry],
        ai_cfg: &mut AiConfig,
        search: &mut crate::search::models::SearchConfig,
        i18n: &I18n,
        inert: bool,
        notices: &NoticeHide,
    ) -> bool {
        self.shown_folder = Some(current_dir.to_path_buf());
        if !self.open_modal {
            // Closed: a running classification is stale.
            self.cancel_organize_classify();
            self.cancel_image_names();
        }
        self.drive_image_names(ctx, entries, ai_cfg, i18n.lang);
        self.check_organize_consent(ai_cfg);
        if !self.open_modal && self.pending_conflicts.is_empty() {
            self.end_rename_orphan_visit();
            return false;
        }
        if !self.pending_conflicts.is_empty() && !self.open_modal {
            // The opener was stored when the conflict was queued. A copy or
            // move row still names its window, so the modal stays on that
            // window. A row with no window uses the window on screen.
            self.open_modal = true;
            self.active_tab = 2;
            if self.modal_opener.is_none() {
                let owner = self
                    .pending_conflicts
                    .iter()
                    .find_map(|item| item.tag.queued_by());
                if let Some(id) = owner.or(self.drawing_window) {
                    self.note_modal_opener(id);
                }
            }
        }

        // Poll before starting, so a result is seen at the earliest one frame later.
        self.poll_organize_classify(ai_cfg, i18n.lang);
        self.start_organize_classify(ctx, ai_cfg, i18n);
        let route_label = Self::organize_route_label(ai_cfg, i18n);

        let mut disk_changed = false;
        let mut open = self.open_modal;
        // Esc closes this window. With a conflict list still waiting, that is
        // the same as Cancel: the list is dropped below and does not reopen.
        if open && ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            open = false;
        }

        // A crash or a failed Apply can leave `.{name}.aifm-rename-*` in this
        // folder, including a file the user named that way on purpose. Reclaim
        // it each time the rename tab is opened, not only on the first visit
        // of the process. Other tabs do not scan. The same outcome is not
        // queued twice. A hidden notice still reclaims, and is not recorded
        // as shown.
        if open && self.active_tab == 1 {
            let seen = self
                .rename_orphan_visit
                .as_ref()
                .is_some_and(|p| paths_equal(p, current_dir));
            if !seen && self.reclaim_rename_orphans(current_dir, i18n.lang, notices.rename_orphan) {
                disk_changed = true;
            }
        } else {
            self.end_rename_orphan_visit();
        }

        let notice_now = self.notice_now();
        egui::Window::new(i18n.needle3_title())
            .open(&mut open)
            .resizable(true)
            // 600 keeps the framed window inside an 800px screen once the
            // title, toolbar and status bars take their token heights. A
            // taller default is pushed up on the second frame.
            .default_size([880.0, 600.0])
            .enabled(!inert)
            .show(ctx, |ui| {
                let p = crate::ui_kit::Palette::of(ui);
                // Status header: who classifies (the Classify route of the settings).
                crate::ui_kit::card(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        crate::ui_icons::icon(ui, VectorIcon::Sparkles, 14.0, p.accent);
                        crate::ui_kit::chip(ui, route_label.as_str(), Tone::Accent);
                        crate::ui_icons::icon(ui, VectorIcon::Folder, 14.0, p.text_3);
                        crate::ui_kit::hint(ui, current_dir.display().to_string());
                    });
                    ui.checkbox(
                        &mut ai_cfg.local_ai_auto_conflict_check,
                        i18n.needle3_auto_conflict_check(),
                    );
                    // Which date “resolve for me” compares. Not an always-apply switch.
                    ui.add_space(4.0);
                    ui.label(i18n.setting_conflict_criterion_label());
                    let mut criterion_changed = false;
                    ui.horizontal_wrapped(|ui| {
                        if ui
                            .radio_value(
                                &mut ai_cfg.conflict_auto_criterion,
                                ConflictCriterion::Modified,
                                i18n.setting_conflict_criterion_modified(),
                            )
                            .changed()
                        {
                            criterion_changed = true;
                        }
                        if ui
                            .radio_value(
                                &mut ai_cfg.conflict_auto_criterion,
                                ConflictCriterion::Created,
                                i18n.setting_conflict_criterion_created(),
                            )
                            .changed()
                        {
                            criterion_changed = true;
                        }
                    });
                    if criterion_changed {
                        save_conflict_criterion(ai_cfg.conflict_auto_criterion);
                    }
                    crate::ui_kit::hint(ui, i18n.setting_conflict_criterion_help());
                });
                ui.add_space(6.0);

                let conflicts = if self.pending_conflicts.is_empty() {
                    i18n.needle3_conflict_resolver().to_string()
                } else {
                    format!(
                        "{} ({})",
                        i18n.needle3_conflict_resolver(),
                        self.pending_conflicts.len()
                    )
                };
                let tabs = [
                    crate::ui_kit::Segment {
                        value: 0,
                        label: i18n.needle3_auto_organize(),
                        disabled_why: None,
                    },
                    crate::ui_kit::Segment {
                        value: 1,
                        label: i18n.needle3_smart_rename(),
                        disabled_why: None,
                    },
                    crate::ui_kit::Segment {
                        value: 2,
                        label: conflicts.as_str(),
                        disabled_why: None,
                    },
                    crate::ui_kit::Segment {
                        value: 3,
                        label: i18n.needle3_local_features(),
                        disabled_why: None,
                    },
                ];
                if let Some(tab) = crate::ui_kit::segmented(ui, &self.active_tab, &tabs) {
                    self.active_tab = tab;
                }
                ui.add_space(6.0);

                let painted = self.notice_queue.paint(ui, notice_now, i18n, notices);
                if painted.persist_changed {
                    let _ = self.write_notice_file();
                }
                if painted.drew {
                    ui.add_space(4.0);
                }

                match self.active_tab {
                    0 => {
                        if self.render_organize_tab(ui, current_dir, entries, i18n) {
                            disk_changed = true;
                        }
                    }
                    1 => {
                        if self.render_rename_tab(ui, entries, i18n) {
                            disk_changed = true;
                        }
                    }
                    2 => {
                        if self.render_conflict_tab(
                            ui,
                            entries,
                            i18n,
                            ai_cfg.conflict_auto_criterion,
                        ) {
                            disk_changed = true;
                        }
                    }
                    3 => {
                        search.ensure_builtins();
                        self.runtime.render(ui, ctx, i18n, ai_cfg, search);
                    }
                    _ => {}
                }
            });

        if self.conflict_cancel_requested {
            open = false;
            self.conflict_cancel_requested = false;
        }
        // Closing with names still waiting is Cancel. Finished copies stay.
        // The list is dropped, so the next frame does not open this window again.
        if !open && !self.pending_conflicts.is_empty() {
            self.pending_conflicts.clear();
            self.conflict_cancels = self.conflict_cancels.saturating_add(1);
        }
        self.open_modal = open;
        // A painted success closes itself after its hold. Wake the window
        // then even if the user does not move the pointer or press a key.
        // An important notice does not ask for that wake.
        if open {
            if let Some(delay) = self.notice_queue.success_repaint_after(notice_now) {
                ctx.request_repaint_after(delay);
            }
        }
        // Closed: the next frame cancels the classification (top of this function).
        if open && self.organize_pending.is_some() {
            // A new plan was made this frame: start its classification next frame.
            ctx.request_repaint();
        } else if open && (self.organize_job.is_some() || self.image_names_job.is_some()) {
            // The worker repaints when it ends; this keeps the progress moving.
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        disk_changed
    }

    fn render_organize_tab(
        &mut self,
        ui: &mut egui::Ui,
        current_dir: &Path,
        entries: &[FileEntry],
        i18n: &I18n,
    ) -> bool {
        let mut changed = false;
        // An answer is about to be drawn. Template, strategy, and regenerate
        // would rebuild the plan before that draw.
        let answer_held = self.organize_answer_held();

        // Built-in Organize Templates Bar
        let templates = builtin_organize_templates();
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(i18n.pick([
                    "내장 분류 템플릿:",
                    "Built-in Organize Templates:",
                    "内蔵の分類テンプレート:",
                    "内置分类模板:",
                    "Plantillas de organización:",
                    "Eingebaute Ordnungsvorlagen:",
                ]));
                for (idx, tpl) in templates.iter().enumerate() {
                    let active = self.organize_strategy == OrganizeStrategy::TemplateRules
                        && self.active_organize_template_idx == idx;
                    let label = tpl.name(i18n);
                    if ui
                        .add_enabled(!answer_held, egui::SelectableLabel::new(active, label))
                        .on_hover_text(tpl.desc(i18n))
                        .clicked()
                    {
                        self.active_organize_template_idx = idx;
                        self.organize_strategy = OrganizeStrategy::TemplateRules;
                        self.generate_organize_plan(current_dir, entries, i18n.lang);
                    }
                }
            });
            if self.organize_strategy == OrganizeStrategy::TemplateRules {
                if let Some(tpl) = templates.get(self.active_organize_template_idx) {
                    ui.small(
                        egui::RichText::new(tpl.desc(i18n))
                            .color(crate::ui_kit::Palette::of(ui).text_3),
                    );
                }
            }
        });

        ui.horizontal_wrapped(|ui| {
            ui.label(i18n.pick([
                "분류 전략:",
                "Strategy:",
                "分類方法:",
                "分类策略:",
                "Estrategia:",
                "Strategie:",
            ]));
            for strat in OrganizeStrategy::ALL {
                let clicked = ui
                    .add_enabled(
                        !answer_held,
                        egui::SelectableLabel::new(
                            self.organize_strategy == strat,
                            strat.name(i18n),
                        ),
                    )
                    .clicked();
                if clicked {
                    self.organize_strategy = strat;
                    self.generate_organize_plan(current_dir, entries, i18n.lang);
                }
            }
        });

        ui.horizontal(|ui| {
            // Same gap as execute: the button stays off while the answer is held.
            if ui
                .add_enabled(
                    !answer_held,
                    egui::Button::new(i18n.pick([
                        "현재 폴더 분석 및 분류 계획 생성",
                        "Analyze Current Folder & Propose Plan",
                        "現在のフォルダーを分析して分類案を作成",
                        "分析当前文件夹并生成分类方案",
                        "Analizar la carpeta y proponer un plan",
                        "Ordner analysieren und Plan vorschlagen",
                    ])),
                )
                .clicked()
            {
                self.generate_organize_plan(current_dir, entries, i18n.lang);
            }

            // Not while the AI is still changing the plan.
            if !self.organize_proposals.is_empty()
                && crate::ui_kit::primary_button(
                    ui,
                    !self.organize_classifying(),
                    i18n.pick([
                        "선택한 파일 자동 폴더 분류 실행",
                        "Execute Auto Folder Classification",
                        "選択したファイルをフォルダーへ自動分類",
                        "执行自动文件夹分类",
                        "Clasificar en carpetas automáticamente",
                        "Automatische Ordnerzuordnung ausführen",
                    ]),
                )
                .clicked()
                && self.execute_organize_plan(i18n.lang) > 0
            {
                changed = true;
            }

            if !self.organize_undo_stack.is_empty() {
                let base = i18n.pick([
                    "이전 분류 실행 취소 (Undo)",
                    "Undo Last Organize",
                    "前回の分類を元に戻す",
                    "撤销上次分类",
                    "Deshacer la última organización",
                    "Letzte Ordnung rückgängig machen",
                ]);
                // The hint follows the folder on screen. This name is the
                // folder the files actually return to.
                let label = match self.organize_undo_folder_text() {
                    Some(folder) => format!("{base} — {folder}"),
                    None => base.to_string(),
                };
                if ui.button(label).clicked() && self.undo_last_organize(i18n.lang) > 0 {
                    changed = true;
                }
            }
        });

        self.render_organize_classify_status(ui, i18n);

        ui.separator();
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Grid::new("needle3_organize_grid")
                .striped(true)
                .num_columns(6)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    ui.strong("✔");
                    ui.strong(i18n.pick([
                        "원본 파일",
                        "File Name",
                        "元のファイル",
                        "原文件",
                        "Archivo",
                        "Datei",
                    ]));
                    ui.strong(i18n.pick([
                        "이동할 대상 폴더",
                        "Target Folder",
                        "移動先フォルダー",
                        "目标文件夹",
                        "Carpeta de destino",
                        "Zielordner",
                    ]));
                    ui.strong(i18n.pick(["출처", "Source", "出所", "来源", "Origen", "Quelle"]));
                    ui.strong(i18n.pick([
                        "신뢰도",
                        "Confidence",
                        "信頼度",
                        "置信度",
                        "Confianza",
                        "Sicherheit",
                    ]));
                    ui.strong(i18n.pick([
                        "분류 근거",
                        "Reason",
                        "根拠",
                        "依据",
                        "Motivo",
                        "Begründung",
                    ]));
                    ui.end_row();

                    for prop in &mut self.organize_proposals {
                        let pick = ui.checkbox(&mut prop.selected, "");
                        let _ = crate::ui_kit::named(
                            pick,
                            egui::WidgetType::Checkbox,
                            &prop.file_name,
                            Some(prop.selected),
                        );
                        ui.monospace(&prop.file_name);
                        ui.colored_label(
                            crate::ui_kit::Palette::of(ui).warning,
                            format!("{}/", prop.target_subfolder),
                        );
                        let tone = match prop.source {
                            Source::Rules => Tone::Neutral,
                            Source::D1Local | Source::D1External => Tone::Accent,
                            Source::ExternalChat => Tone::Warning,
                        };
                        ui.horizontal(|ui| {
                            chip(ui, prop.source.name(i18n), tone);
                            if let Some(ai) = &prop.ai_conflict {
                                chip(
                                    ui,
                                    i18n.pick([
                                        "충돌",
                                        "conflict",
                                        "衝突",
                                        "冲突",
                                        "conflicto",
                                        "Konflikt",
                                    ]),
                                    Tone::Danger,
                                )
                                .on_hover_text(format!(
                                    "{}{ai}/",
                                    i18n.pick([
                                        "AI 답: ",
                                        "The AI's answer: ",
                                        "AI の答え: ",
                                        "AI 的回答: ",
                                        "Respuesta de la IA: ",
                                        "Antwort der KI: ",
                                    ])
                                ));
                            }
                        });
                        if prop.source == Source::ExternalChat {
                            // An external chat model gives no probability.
                            ui.label("—");
                        } else {
                            ui.label(format!("{:.0}%", prop.confidence * 100.0));
                        }
                        ui.small(&prop.reason);
                        ui.end_row();
                    }
                });
        });

        changed
    }

    /// The progress of the classification, or why the rules were used.
    fn render_organize_classify_status(&mut self, ui: &mut egui::Ui, i18n: &I18n) {
        let mut cancel = false;
        if let Some(job) = &self.organize_job {
            ui.horizontal(|ui| {
                ui.spinner();
                if job.progress.preparing.load(Ordering::SeqCst) {
                    ui.label(i18n.pick([
                        "로컬 분류 모델 준비 중…",
                        "Preparing the local classify model…",
                        "ローカル分類モデルを準備中…",
                        "正在准备本地分类模型…",
                        "Preparando el modelo local de clasificación…",
                        "Lokales Klassifizierungsmodell wird vorbereitet…",
                    ]));
                } else {
                    let done = job.progress.done.load(Ordering::SeqCst).min(job.total);
                    let total = job.total;
                    ui.label(match i18n.lang {
                        Language::Korean => format!("AI 분류 중… {done}/{total}"),
                        Language::English => format!("AI classifying… {done}/{total}"),
                        Language::Japanese => format!("AI 分類中… {done}/{total}"),
                        Language::ChineseSimplified => format!("AI 分类中… {done}/{total}"),
                        Language::Spanish => format!("Clasificando con IA… {done}/{total}"),
                        Language::German => format!("KI-Klassifizierung… {done}/{total}"),
                    });
                }
                cancel = ui
                    .button(i18n.pick([
                        "취소",
                        "Cancel",
                        "キャンセル",
                        "取消",
                        "Cancelar",
                        "Abbrechen",
                    ]))
                    .clicked();
            });
        } else if let Some(note) = &self.organize_note {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(crate::ui_kit::Palette::of(ui).warning, note.to_string());
                if self.organize_install_hint
                    && ui
                        .button(i18n.pick([
                            "로컬 AI 기능 설치로 이동",
                            "Go to Local AI features",
                            "ローカル AI 機能のインストールへ",
                            "前往本地 AI 功能安装",
                            "Ir a las funciones de IA local",
                            "Zu den lokalen KI-Funktionen",
                        ]))
                        .clicked()
                {
                    self.active_tab = 3;
                }
            });
        }
        if cancel {
            // The plan keeps its rule results.
            self.cancel_organize_classify();
            self.organize_note = Some(
                i18n.pick([
                    "AI 분류를 취소해 규칙으로 분류했습니다",
                    "AI classification cancelled; rules were used",
                    "AI 分類を取り消し、ルールで分類しました",
                    "已取消 AI 分类，改用规则分类",
                    "Clasificación con IA cancelada; se usaron reglas",
                    "KI-Klassifizierung abgebrochen; Regeln wurden verwendet",
                ])
                .to_string(),
            );
        }
    }

    /// Step list: add, edit, and delete refresh the preview only.
    /// Confirm Apply, later, is what writes the final names.
    fn render_rename_steps(&mut self, ui: &mut egui::Ui, entries: &[FileEntry], i18n: &I18n) {
        let step_count = self.rename_steps.len();
        let editing = self.rename_step_edit;
        let summaries: Vec<String> = self
            .rename_steps
            .iter()
            .map(|step| rename_step_summary(step, i18n))
            .collect();
        let edit_label = i18n.pick(["편집", "Edit", "編集", "编辑", "Editar", "Bearbeiten"]);
        let delete_label = i18n.pick(["삭제", "Delete", "削除", "删除", "Eliminar", "Löschen"]);
        let done_label = i18n.pick([
            "편집 끝",
            "Done editing",
            "編集を終える",
            "完成编辑",
            "Terminar edición",
            "Bearbeiten beenden",
        ]);

        let mut add_clicked = false;
        let mut done_clicked = false;
        let mut edit_clicked = None;
        let mut delete_clicked = None;

        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(i18n.pick([
                    "쌓인 단계",
                    "Stacked steps",
                    "積み重ねた段階",
                    "已堆叠的步骤",
                    "Pasos apilados",
                    "Gestapelte Schritte",
                ]));
                ui.label(
                    i18n.pick([
                        "단계 {}/10",
                        "Steps {}/10",
                        "段階 {}/10",
                        "步骤 {}/10",
                        "Pasos {}/10",
                        "Schritte {}/10",
                    ])
                    .replace("{}", &step_count.to_string()),
                );
            });
            let hint = if let Some(index) = editing {
                i18n.pick([
                    "{}단계를 편집 중입니다. 조건을 바꾸면 미리보기만 다시 그려지고 디스크는 그대로입니다.",
                    "Editing step {}. Changes refresh the preview only. The disk stays as it is.",
                    "{}段階を編集中です。条件を変えるとプレビューだけが更新され、ディスクはそのままです。",
                    "正在编辑第 {} 步。更改只会刷新预览，磁盘保持不变。",
                    "Editando el paso {}. Los cambios solo actualizan la vista previa. El disco sigue igual.",
                    "Schritt {} wird bearbeitet. Änderungen aktualisieren nur die Vorschau. Der Datenträger bleibt.",
                ])
                .replace("{}", &(index + 1).to_string())
            } else if step_count == 0 {
                i18n.pick([
                    "목록이 비어 있으면 위 조건이 미리보기의 한 단계입니다. 단계 추가로 그 조건을 고정하고, 조건을 바꾼 뒤 다시 추가하면 미리보기 이름에 다음 단계가 접힙니다. 적용 전에는 디스크가 바뀌지 않습니다.",
                    "An empty list means the bar above is the preview's one step. Add step stores that bar. Change the bar and add again to fold the next condition onto the preview names. The disk does not change until you confirm apply.",
                    "一覧が空のときは、上の条件がプレビューの1段階です。段階を追加するとその条件が固定されます。条件を変えてもう一度追加すると、プレビューの名前に次の段階が折り込まれます。確認して適用するまでディスクは変わりません。",
                    "列表为空时，上面的条件就是预览的唯一步骤。添加步骤会记下该条件。改完条件再添加，就会把下一步叠到预览名称上。确认应用之前，磁盘不会改变。",
                    "Si la lista está vacía, la barra de arriba es el único paso de la vista previa. Añadir paso guarda esa barra. Cambia la barra y añade otra vez para plegar la siguiente condición sobre los nombres de la vista previa. El disco no cambia hasta confirmar.",
                    "Eine leere Liste heißt: die Leiste oben ist der eine Schritt der Vorschau. Schritt hinzufügen speichert diese Leiste. Leiste ändern und erneut hinzufügen faltet die nächste Bedingung auf die Vorschaunamen. Der Datenträger ändert sich erst nach dem Bestätigen.",
                ])
                .to_string()
            } else {
                i18n.pick([
                    "막대의 조건은 다음 단계입니다. 단계 추가가 미리보기 이름에 접습니다. 그 사이에는 파일을 바꾸지 않습니다.",
                    "The bar is the next step. Add step folds it onto the preview names. Nothing is renamed in between.",
                    "上の条件が次の段階です。段階を追加するとプレビューの名前に折り込まれます。その間ファイルは変わりません。",
                    "上面的条件是下一步。添加步骤会把它叠到预览名称上。中间不会改文件。",
                    "La barra es el paso siguiente. Añadir paso lo pliega sobre los nombres de la vista previa. Entre medias no se renombra nada.",
                    "Die Leiste ist der nächste Schritt. Hinzufügen faltet ihn auf die Vorschaunamen. Dazwischen wird nichts umbenannt.",
                ])
                .to_string()
            };
            ui.small(hint);

            for (idx, summary) in summaries.iter().enumerate() {
                ui.push_id(idx, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        let row = format!("{}. {summary}", idx + 1);
                        if editing == Some(idx) {
                            ui.colored_label(crate::ui_kit::Palette::of(ui).warning, row);
                        } else {
                            ui.label(row);
                        }
                        if editing == Some(idx) {
                            if ui.button(done_label).clicked() {
                                done_clicked = true;
                            }
                        } else if ui.button(edit_label).clicked() {
                            edit_clicked = Some(idx);
                        }
                        if ui.button(delete_label).clicked() {
                            delete_clicked = Some(idx);
                        }
                    });
                });
            }

            if editing.is_none() {
                ui.horizontal_wrapped(|ui| {
                    let add = ui.add_enabled(
                        step_count < MAX_RENAME_STEPS,
                        egui::Button::new(i18n.pick([
                            "단계 추가",
                            "Add step",
                            "段階を追加",
                            "添加步骤",
                            "Añadir paso",
                            "Schritt hinzufügen",
                        ])),
                    );
                    if add.clicked() {
                        add_clicked = true;
                    }
                    if step_count >= MAX_RENAME_STEPS {
                        ui.colored_label(
                            crate::ui_kit::Palette::of(ui).warning,
                            i18n.pick([
                                "단계는 최대 10개입니다. 11번째는 추가되지 않습니다.",
                                "At most 10 steps. An 11th step is not added.",
                                "段階は最大10個です。11個目は追加されません。",
                                "最多 10 个步骤。不会添加第 11 个。",
                                "Como máximo 10 pasos. No se añade un undécimo.",
                                "Höchstens 10 Schritte. Ein 11. Schritt wird nicht hinzugefügt.",
                            ]),
                        );
                    }
                });
            }
        });

        if let Some(idx) = delete_clicked {
            self.delete_rename_step(idx, entries, i18n.lang);
        } else if let Some(idx) = edit_clicked {
            self.begin_rename_step_edit(idx);
        } else if done_clicked {
            self.finish_rename_step_edit();
        } else if add_clicked {
            self.add_rename_step(entries, i18n.lang);
        }
    }

    fn render_rename_tab(&mut self, ui: &mut egui::Ui, entries: &[FileEntry], i18n: &I18n) -> bool {
        let mut changed = false;

        // Built-in Smart Rename Templates Bar
        let rename_templates = builtin_rename_templates();
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(i18n.pick([
                    "내장 이름 정리 템플릿:",
                    "Built-in Rename Templates:",
                    "内蔵の名前整理テンプレート:",
                    "内置重命名模板:",
                    "Plantillas de renombrado:",
                    "Eingebaute Umbenennungsvorlagen:",
                ]));
                for (idx, tpl) in rename_templates.iter().enumerate() {
                    let active = self.active_rename_template_idx == idx;
                    let label = tpl.name(i18n);
                    if ui
                        .selectable_label(active, label)
                        .on_hover_text(tpl.desc(i18n))
                        .clicked()
                    {
                        self.active_rename_template_idx = idx;
                        self.rename_custom_prefix = tpl.prefix.to_string();
                        self.rename_mode = if tpl.semantic_tag && tpl.prepend_date {
                            SmartRenameMode::DateTaggedClean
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
                                _ => SmartRenameMode::AutoClean,
                            }
                        };
                        self.note_rename_bar_changed(entries, i18n.lang);
                    }
                }
            });
            if let Some(tpl) = rename_templates.get(self.active_rename_template_idx) {
                ui.small(
                    egui::RichText::new(tpl.desc(i18n))
                        .color(crate::ui_kit::Palette::of(ui).text_3),
                );
            }
        });

        ui.horizontal_wrapped(|ui| {
            for mode in [
                SmartRenameMode::AutoClean,
                SmartRenameMode::DatePrefixedClean,
                SmartRenameMode::SemanticTaggedClean,
                SmartRenameMode::DateTaggedClean,
                SmartRenameMode::SnakeCase,
                SmartRenameMode::KebabCase,
                SmartRenameMode::TitleCase,
                SmartRenameMode::SequentialNumbered,
                SmartRenameMode::ImageContent,
            ] {
                if ui
                    .selectable_value(&mut self.rename_mode, mode, mode.name(i18n))
                    .clicked()
                {
                    self.note_rename_bar_changed(entries, i18n.lang);
                }
            }
        });

        if self.rename_steps.is_empty() && self.rename_mode == SmartRenameMode::ImageContent {
            self.render_image_names_bar(ui, entries, i18n);
        }

        ui.horizontal_wrapped(|ui| {
            ui.label(i18n.pick([
                "접두어:",
                "Prefix:",
                "接頭辞:",
                "前缀:",
                "Prefijo:",
                "Präfix:",
            ]));
            if ui
                .add(egui::TextEdit::singleline(&mut self.rename_custom_prefix).desired_width(90.0))
                .changed()
            {
                self.note_rename_bar_changed(entries, i18n.lang);
            }
            ui.label(i18n.pick(["찾기:", "Find:", "検索:", "查找:", "Buscar:", "Suchen:"]));
            if ui
                .add(egui::TextEdit::singleline(&mut self.rename_custom_find).desired_width(90.0))
                .changed()
            {
                self.note_rename_bar_changed(entries, i18n.lang);
            }
            ui.label(i18n.pick([
                "바꾸기:",
                "Replace:",
                "置換:",
                "替换:",
                "Reemplazar:",
                "Ersetzen:",
            ]));
            if ui
                .add(
                    egui::TextEdit::singleline(&mut self.rename_custom_replace).desired_width(90.0),
                )
                .changed()
            {
                self.note_rename_bar_changed(entries, i18n.lang);
            }
        });

        self.render_rename_steps(ui, entries, i18n);

        ui.horizontal(|ui| {
            if ui
                .button(i18n.pick([
                    "이름 변환 미리보기 생성",
                    "Preview Rename",
                    "名前変更をプレビュー",
                    "预览重命名",
                    "Previsualizar renombrado",
                    "Umbenennung vorab anzeigen",
                ]))
                .clicked()
            {
                self.note_rename_bar_changed(entries, i18n.lang);
            }

            if self.rename_apply_armed {
                let confirm_clicked = crate::ui_kit::primary_button(
                    ui,
                    true,
                    i18n.pick([
                        "확인 후 적용",
                        "Confirm and apply",
                        "確認して適用",
                        "确认并应用",
                        "Confirmar y aplicar",
                        "Bestätigen und anwenden",
                    ]),
                )
                .clicked();
                if confirm_clicked && self.confirm_rename_apply(i18n.lang) > 0 {
                    changed = true;
                }
                if ui
                    .button(i18n.pick([
                        "취소",
                        "Cancel",
                        "キャンセル",
                        "取消",
                        "Cancelar",
                        "Abbrechen",
                    ]))
                    .clicked()
                {
                    self.cancel_rename_apply();
                }
            } else if !self.rename_proposals.is_empty()
                && crate::ui_kit::primary_button(
                    ui,
                    true,
                    i18n.pick([
                        "일괄 이름 변환 적용",
                        "Apply Batch Rename",
                        "一括で名前を変更",
                        "应用批量重命名",
                        "Aplicar renombrado por lotes",
                        "Stapelumbenennung anwenden",
                    ]),
                )
                .clicked()
            {
                // Preview first. Disk changes only after Confirm.
                self.arm_rename_apply();
            }

            if !self.rename_undo_stack.is_empty()
                && ui
                    .button(i18n.pick([
                        "이전 이름 변환 취소 (Undo)",
                        "Undo Last Rename",
                        "前回の名前変更を元に戻す",
                        "撤销上次重命名",
                        "Deshacer el último renombrado",
                        "Letzte Umbenennung rückgängig machen",
                    ]))
                    .clicked()
                && self.undo_last_rename(i18n.lang) > 0
            {
                changed = true;
            }
        });

        if self.rename_apply_armed {
            ui.colored_label(
                crate::ui_kit::Palette::of(ui).warning,
                i18n.pick([
                    "확인하면 아래 표의 지금 이름 → 바뀔 이름으로 바뀝니다. 취소하면 디스크와 미리보기는 그대로입니다.",
                    "Confirm writes the table below (name now → new name). Cancel leaves the disk and the preview as they are.",
                    "確認すると下の表の今の名前 → 変わる名前に変わります。キャンセルするとディスクとプレビューはそのままです。",
                    "确认后将按下表把当前名称改为新名称。取消则磁盘和预览保持不变。",
                    "Confirmar escribe la tabla de abajo (nombre actual → nombre nuevo). Cancelar deja el disco y la vista previa como están.",
                    "Bestätigen schreibt die Tabelle unten (Name jetzt → neuer Name). Abbrechen lässt Datenträger und Vorschau unverändert.",
                ]),
            );
        }

        ui.separator();
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Grid::new("needle3_rename_grid")
                .striped(true)
                .num_columns(6)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    ui.strong("✔");
                    ui.strong(i18n.pick([
                        "지금 이름",
                        "Name now",
                        "今の名前",
                        "当前名称",
                        "Nombre actual",
                        "Name jetzt",
                    ]));
                    ui.strong(i18n.pick([
                        "바뀔 이름",
                        "New name",
                        "変わる名前",
                        "将改成的名称",
                        "Nombre nuevo",
                        "Neuer Name",
                    ]));
                    ui.strong(i18n.pick([
                        "이전 변경",
                        "Prior change",
                        "以前の変更",
                        "先前更改",
                        "Cambio previo",
                        "Vorherige Änderung",
                    ]));
                    ui.strong(i18n.pick([
                        "신뢰도",
                        "Confidence",
                        "信頼度",
                        "置信度",
                        "Confianza",
                        "Sicherheit",
                    ]));
                    ui.strong(i18n.pick([
                        "변환 설명",
                        "Reason",
                        "根拠",
                        "依据",
                        "Motivo",
                        "Begründung",
                    ]));
                    ui.end_row();

                    for prop in &mut self.rename_proposals {
                        let pick = ui.checkbox(&mut prop.selected, "");
                        let _ = crate::ui_kit::named(
                            pick,
                            egui::WidgetType::Checkbox,
                            &prop.original_name,
                            Some(prop.selected),
                        );
                        ui.monospace(&prop.original_name);
                        ui.colored_label(
                            crate::ui_kit::Palette::of(ui).accent_text,
                            &prop.proposed_name,
                        );
                        if prop.prior_step_changed {
                            ui.colored_label(
                                crate::ui_kit::Palette::of(ui).warning,
                                i18n.pick([
                                    "이미 변경",
                                    "Already changed",
                                    "変更済み",
                                    "已更改",
                                    "Ya cambiado",
                                    "Schon geändert",
                                ]),
                            );
                        } else {
                            ui.label("");
                        }
                        if prop.never_overwrite {
                            // A chat model gives no probability.
                            ui.label("—");
                        } else {
                            ui.label(format!("{:.0}%", prop.confidence * 100.0));
                        }
                        ui.small(&prop.reason);
                        ui.end_row();
                    }
                });
        });

        changed
    }

    /// Undo, and the button that opens the `.conflicts` folder from the last pass.
    fn render_conflict_followups(&mut self, ui: &mut egui::Ui, i18n: &I18n) -> bool {
        let mut changed = false;
        let can_undo = !self.conflict_auto_undo.is_empty();
        let open_dirs: Vec<PathBuf> = self
            .auto_conflicts_dirs
            .iter()
            .filter(|dir| dir.is_dir())
            .cloned()
            .collect();
        let open_dirs = if open_dirs.is_empty() {
            self.auto_conflicts_dir
                .clone()
                .filter(|dir| dir.is_dir())
                .into_iter()
                .collect()
        } else {
            open_dirs
        };
        if !can_undo && open_dirs.is_empty() {
            return false;
        }
        ui.horizontal_wrapped(|ui| {
            if can_undo && ui.button(i18n.conflict_undo_last()).clicked() {
                let _ = self.undo_last_conflict_auto(i18n);
                changed = true;
            }
            if !open_dirs.is_empty() {
                let label = if open_dirs.len() > 1 {
                    i18n.conflict_open_all_conflicts_folders()
                } else {
                    i18n.conflict_open_conflicts_folder()
                };
                if ui.button(label).clicked() {
                    for dir in &open_dirs {
                        if let Err(err) = crate::preview::open_with_system_default(dir) {
                            self.post_notice(Post {
                                kind: NoticeKind::ConflictResolved,
                                class: NoticeClass::Attention,
                                persist: false,
                                text: err,
                                dedup: Dedup::WhileSameText,
                                suppress: false,
                            });
                            break;
                        }
                    }
                }
            }
        });
        changed
    }

    fn render_conflict_tab(
        &mut self,
        ui: &mut egui::Ui,
        entries: &[FileEntry],
        i18n: &I18n,
        criterion: ConflictCriterion,
    ) -> bool {
        let mut changed = self.render_conflict_followups(ui, i18n);

        // Built-in Conflict Resolution Templates Bar
        let conflict_templates = builtin_conflict_templates();
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(i18n.pick([
                    "내장 충돌 해결 템플릿:",
                    "Built-in Conflict Templates:",
                    "内蔵の衝突解決テンプレート:",
                    "内置冲突处理模板:",
                    "Plantillas de conflictos:",
                    "Eingebaute Konfliktvorlagen:",
                ]));
                for (idx, tpl) in conflict_templates.iter().enumerate() {
                    let active = self.active_conflict_template_idx == idx;
                    let label = tpl.name(i18n);
                    if ui
                        .selectable_label(active, label)
                        .on_hover_text(tpl.desc(i18n))
                        .clicked()
                    {
                        self.apply_conflict_template(idx, i18n.lang);
                    }
                }
            });
            if let Some(tpl) = conflict_templates.get(self.active_conflict_template_idx) {
                ui.small(
                    egui::RichText::new(tpl.desc(i18n))
                        .color(crate::ui_kit::Palette::of(ui).text_3),
                );
            }
        });

        ui.horizontal_wrapped(|ui| {
            if ui
                .button(i18n.pick([
                    "현재 폴더 내 중복/유사 충돌 파일 스캔",
                    "Scan Current Folder for Duplicate/Colliding Files",
                    "現在のフォルダーで重複・衝突ファイルを検査",
                    "扫描当前文件夹中的重复/冲突文件",
                    "Buscar duplicados y conflictos en la carpeta",
                    "Ordner nach doppelten oder kollidierenden Dateien durchsuchen",
                ]))
                .clicked()
            {
                self.scan_folder_for_conflicts(entries, i18n.lang);
            }
        });

        if self.pending_conflicts.is_empty() {
            ui.label(i18n.pick(["현재 대기 중인 파일 충돌이 없습니다. 붙여넣기나 옆 탭으로 복사(Ctrl+F5)·이동(Ctrl+F6) 중 동일한 이름의 파일이 발견되면 SHA-256 해시, 이미지 지각 해시(aHash), 텍스트 단어 유사도(Jaccard), 수정 시각을 규칙으로 비교해 이곳에 처리 방법을 추천합니다. 위 버튼으로 현재 폴더 내 중복/복사본 충돌도 즉시 검사할 수 있습니다.", "No pending file conflicts. When a filename collision occurs during paste or a copy (Ctrl+F5) or move (Ctrl+F6) to the other tab, the app compares SHA-256, image average hash, text word overlap (Jaccard), and timestamps with fixed rules and recommends a resolution here. You can also click the button above to scan the current folder for duplicates.", "処理待ちの衝突はありません。貼り付けや隣のタブへのコピー (Ctrl+F5)・移動 (Ctrl+F6) で同じ名前のファイルが見つかると、SHA-256、画像の平均ハッシュ、テキストの単語の重なり (Jaccard)、更新日時を決まったルールで比べ、ここで対処方法をおすすめします。上のボタンで現在のフォルダーの重複もすぐに検査できます。", "当前没有待处理的文件冲突。粘贴，或复制到旁边的标签页 (Ctrl+F5)、移动 (Ctrl+F6) 时若发现同名文件，应用会按固定规则比较 SHA-256、图像平均哈希、文本词语重合度 (Jaccard) 和修改时间，并在此推荐处理方式。也可以点击上方按钮立即检查当前文件夹中的重复文件。", "No hay conflictos pendientes. Si al pegar, o al copiar (Ctrl+F5) o mover (Ctrl+F6) a la otra pestaña, aparece un archivo con el mismo nombre, la aplicación compara SHA-256, el hash medio de la imagen, las palabras en común del texto (Jaccard) y las fechas con reglas fijas, y aquí recomienda qué hacer. También puedes usar el botón de arriba para buscar duplicados en la carpeta actual.", "Keine offenen Dateikonflikte. Stößt Einfügen oder Kopieren (Strg+F5) oder Verschieben (Strg+F6) in den anderen Tab auf eine gleichnamige Datei, vergleicht die App SHA-256, den mittleren Bild-Hash, gemeinsame Wörter im Text (Jaccard) und Zeitstempel nach festen Regeln und empfiehlt hier eine Lösung. Mit der Schaltfläche oben kannst du den aktuellen Ordner auch gleich nach Duplikaten durchsuchen."]));
            return changed;
        }

        ui.horizontal_wrapped(|ui| {
            ui.strong(
                i18n.pick([
                    "{}건의 파일 이름 충돌이 감지되었습니다. 분석 결과를 확인하고 처리 방법을 결정하세요:",
                    "{} filename conflicts detected. Review the analysis and confirm:",
                    "ファイル名の衝突が {} 件見つかりました。分析結果を確認して処理方法を決めてください:",
                    "检测到 {} 个文件名冲突。请查看分析结果并决定处理方式:",
                    "Se detectaron {} conflictos de nombre. Revisa el análisis y confirma:",
                    "{} Namenskonflikte gefunden. Prüfe die Analyse und bestätige:",
                ])
                .replace("{}", &self.pending_conflicts.len().to_string()),
            );

            if ui
                .button(i18n.pick(["모두 추천값으로 설정", "Set All to Recommendation", "すべておすすめに設定", "全部设为推荐", "Aplicar la recomendación a todos", "Alle auf Empfehlung setzen"]))
                .clicked()
            {
                for item in &mut self.pending_conflicts {
                    item.chosen_decision = item.recommended_decision;
                }
            }

            if ui
                .button(i18n.conflict_auto_resolve_button())
                .on_hover_text(i18n.conflict_auto_resolve_hint())
                .clicked()
            {
                let _ = self.auto_resolve_conflicts(i18n, criterion);
                changed = true;
            }
            if crate::ui_kit::primary_button(
                ui,
                true,
                i18n.pick(["결정 사항 일괄 적용 실행", "Apply All Decisions", "決定をまとめて適用", "批量应用所有决定", "Aplicar todas las decisiones", "Alle Entscheidungen anwenden"]),
            )
            .clicked()
            {
                // A failure still leaves a copy on disk. Refresh even when
                // nothing was counted as resolved, so the notice can name the
                // path that remains.
                let _ = self.apply_conflict_resolutions(i18n);
                changed = true;
            }
            if ui
                .button(i18n.pick([
                    "취소",
                    "Cancel",
                    "キャンセル",
                    "取消",
                    "Cancelar",
                    "Abbrechen",
                ]))
                .clicked()
            {
                self.conflict_cancel_requested = true;
            }
        });
        crate::ui_kit::hint(ui, i18n.conflict_auto_resolve_hint());

        ui.separator();
        let apply_rest_id = egui::Id::new("aifm-conflict-apply-rest");
        let mut apply_rest = ui.data(|data| data.get_temp(apply_rest_id).unwrap_or(false));
        if ui
            .checkbox(
                &mut apply_rest,
                i18n.pick([
                    "나머지에도 적용",
                    "Apply to the rest",
                    "残りにも適用",
                    "应用到其余项",
                    "Aplicar al resto",
                    "Auf den Rest anwenden",
                ]),
            )
            .changed()
        {
            ui.data_mut(|data| data.insert_temp(apply_rest_id, apply_rest));
        }
        let mut broadcast: Option<(usize, ConflictDecision)> = None;
        // Scan rows are removed when the pin breaks, so Apply, Keep both,
        // and Resolve for me above cannot run one that belonged to the old folder.
        egui::ScrollArea::vertical()
            .max_height(320.0)
            .show(ui, |ui| {
                for (idx, item) in self.pending_conflicts.iter_mut().enumerate() {
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(format!("#{}: {}", idx + 1, item.file_name));
                            ui.separator();
                            let badge_color = if item.exact_sha256_match {
                                crate::ui_kit::Palette::of(ui).success
                            } else if item.content_similarity > 0.75 {
                                crate::ui_kit::Palette::of(ui).warning
                            } else {
                                crate::ui_kit::Palette::of(ui).danger
                            };
                            ui.colored_label(
                                badge_color,
                                format!(
                                    "유사도(Similarity): {:.0}% | 규칙 신뢰도: {:.0}%",
                                    item.content_similarity * 100.0,
                                    item.confidence * 100.0
                                ),
                            );
                        });

                        let size_label =
                            i18n.pick(["크기", "Size", "サイズ", "大小", "Tamaño", "Größe"]);
                        let created_label = i18n.pick([
                            "만든 날짜",
                            "Date created",
                            "作成日",
                            "创建日期",
                            "Fecha de creación",
                            "Erstellt",
                        ]);
                        let modified_label = i18n.pick([
                            "수정한 날짜",
                            "Date modified",
                            "更新日",
                            "修改日期",
                            "Fecha de modificación",
                            "Geändert",
                        ]);
                        let newer_label = i18n.pick([
                            "더 최신",
                            "Newer",
                            "より新しい",
                            "较新",
                            "Más reciente",
                            "Neuer",
                        ]);
                        let source_newer =
                            conflict_source_is_newer(&item.source_modified, &item.dest_modified);
                        let p = crate::ui_kit::Palette::of(ui);
                        let cards = [
                            (
                                i18n.pick([
                                    "새 파일",
                                    "New file",
                                    "新しいファイル",
                                    "新文件",
                                    "Archivo nuevo",
                                    "Neue Datei",
                                ]),
                                item.source_size,
                                item.source_created.as_str(),
                                item.source_modified.as_str(),
                                source_newer == Some(true),
                            ),
                            (
                                i18n.pick([
                                    "기존 파일",
                                    "Existing file",
                                    "既存のファイル",
                                    "现有文件",
                                    "Archivo existente",
                                    "Vorhandene Datei",
                                ]),
                                item.dest_size,
                                item.dest_created.as_str(),
                                item.dest_modified.as_str(),
                                source_newer == Some(false),
                            ),
                        ];
                        ui.horizontal(|ui| {
                            let width = ((ui.available_width() - 8.0) / 2.0).max(80.0);
                            for (nth, (title, size, created, modified, newer)) in
                                cards.into_iter().enumerate()
                            {
                                if nth == 1 {
                                    ui.add_space(8.0);
                                }
                                ui.allocate_ui_with_layout(
                                    egui::vec2(width, 0.0),
                                    egui::Layout::top_down(egui::Align::Min),
                                    |ui| {
                                        egui::Frame::none()
                                            .fill(p.bg_subtle)
                                            .rounding(8.0)
                                            .inner_margin(egui::Margin::same(8.0))
                                            .show(ui, |ui| {
                                                ui.horizontal_wrapped(|ui| {
                                                    ui.strong(title);
                                                    if newer {
                                                        ui.label(
                                                            egui::RichText::new(newer_label)
                                                                .small()
                                                                .color(p.accent_text),
                                                        );
                                                    }
                                                });
                                                ui.label(
                                                    egui::RichText::new(format!(
                                                        "{size_label} {}",
                                                        format_bytes(size)
                                                    ))
                                                    .small()
                                                    .color(p.text_2),
                                                );
                                                ui.label(
                                                    egui::RichText::new(format!(
                                                        "{created_label} {created}"
                                                    ))
                                                    .small()
                                                    .color(p.text_2),
                                                );
                                                ui.label(
                                                    egui::RichText::new(format!(
                                                        "{modified_label} {modified}"
                                                    ))
                                                    .small()
                                                    .color(p.text_2),
                                                );
                                            });
                                    },
                                );
                            }
                        });

                        ui.colored_label(p.accent_text, &item.explanation);

                        ui.horizontal_wrapped(|ui| {
                            let choices = [
                                (
                                    ConflictDecision::OverwriteWithSource,
                                    i18n.pick([
                                        "바꾸기",
                                        "Replace",
                                        "置き換える",
                                        "替换",
                                        "Reemplazar",
                                        "Ersetzen",
                                    ]),
                                ),
                                (
                                    ConflictDecision::KeepBothWithSuffix,
                                    i18n.pick([
                                        "둘 다 유지",
                                        "Keep both",
                                        "両方残す",
                                        "保留两者",
                                        "Conservar ambos",
                                        "Beide behalten",
                                    ]),
                                ),
                                (
                                    ConflictDecision::Skip,
                                    i18n.pick([
                                        "건너뛰기",
                                        "Skip",
                                        "スキップ",
                                        "跳过",
                                        "Omitir",
                                        "Überspringen",
                                    ]),
                                ),
                            ];
                            for (dec, label) in choices {
                                let on = item.chosen_decision == dec;
                                let text = if on {
                                    egui::RichText::new(label).color(p.on_accent).strong()
                                } else {
                                    egui::RichText::new(label).color(p.text)
                                };
                                let button = egui::Button::new(text).fill(if on {
                                    p.accent_fill
                                } else {
                                    p.bg_elevated
                                });
                                if ui.add(button).clicked() {
                                    item.chosen_decision = dec;
                                    if apply_rest {
                                        broadcast = Some((idx, dec));
                                    }
                                }
                            }
                        });
                        crate::ui_kit::hint(
                            ui,
                            i18n.pick([
                                "바꾸기는 기존 파일을 .conflicts 폴더에 옮겨 둡니다",
                                "Replace moves the existing file into .conflicts",
                                "置き換えると、既存のファイルは .conflicts に移ります",
                                "替换会把现有文件移到 .conflicts",
                                "Reemplazar mueve el archivo existente a .conflicts",
                                "Ersetzen verschiebt die vorhandene Datei nach .conflicts",
                            ]),
                        );
                    });
                    ui.add_space(4.0);
                }
            });
        if let Some((from, decision)) = broadcast {
            for item in self.pending_conflicts.iter_mut().skip(from) {
                item.chosen_decision = decision;
            }
        }

        changed
    }
}

// ============================================================================
// NEEDLE3 INTERNAL SCORING & FEATURE FUNCTIONS
// ============================================================================

/// Applies one organize template's rules to `entry`: the first folder whose name keywords
/// match (or, except for the standard template, whose file kind matches). The reason names
/// the keyword or kind that matched.
fn template_rule_match(
    t: &BuiltInOrganizeTemplate,
    entry: &FileEntry,
    lang: Language,
) -> Option<(String, f32, String)> {
    let lower = entry.name.to_lowercase();
    let tpl_name = t.name(&I18n::new(lang));
    for (folder, keywords, cat_filter) in &t.folder_rules {
        let reason = if let Some(k) = keywords.iter().find(|k| lower.contains(*k)) {
            match lang {
                Language::Korean => format!("[{tpl_name}] 규칙: 이름에 '{k}' 포함 → {folder}"),
                Language::English => {
                    format!("[{tpl_name}] Rule: name contains '{k}' → {folder}")
                }
                Language::Japanese => {
                    format!("[{tpl_name}] ルール: 名前に '{k}' を含む → {folder}")
                }
                Language::ChineseSimplified => {
                    format!("[{tpl_name}] 规则: 名称包含 '{k}' → {folder}")
                }
                Language::Spanish => {
                    format!("[{tpl_name}] Regla: el nombre contiene '{k}' → {folder}")
                }
                Language::German => format!("[{tpl_name}] Regel: Name enthält '{k}' → {folder}"),
            }
        } else if t.id != "tpl_org_smart_standard" && *cat_filter == Some(entry.category) {
            let kind = I18n::new(lang).file_kind(entry.category);
            match lang {
                Language::Korean => format!("[{tpl_name}] 규칙: 파일 종류 {kind} → {folder}"),
                Language::English => {
                    format!("[{tpl_name}] Rule: file kind {kind} → {folder}")
                }
                Language::Japanese => {
                    format!("[{tpl_name}] ルール: ファイルの種類 {kind} → {folder}")
                }
                Language::ChineseSimplified => {
                    format!("[{tpl_name}] 规则: 文件类型 {kind} → {folder}")
                }
                Language::Spanish => {
                    format!("[{tpl_name}] Regla: tipo de archivo {kind} → {folder}")
                }
                Language::German => format!("[{tpl_name}] Regel: Dateiart {kind} → {folder}"),
            }
        } else {
            continue;
        };
        return Some(((*folder).to_string(), 0.96, reason));
    }
    None
}

/// The first built-in template's rule for `entry`, without an AI call and without
/// moving the file. `None` means no rule matched (the pane says there is no class).
pub fn rule_preview(entry: &FileEntry, lang: Language) -> Option<(String, String)> {
    let templates = crate::ai_runtime::builtin_organize_templates();
    let template = templates.first()?;
    template_rule_match(template, entry, lang).map(|(folder, _, reason)| (folder, reason))
}

fn classify_single_file(
    entry: &FileEntry,
    strategy: OrganizeStrategy,
    lang: Language,
) -> (String, f32, String) {
    match strategy {
        // TemplateRules never reaches here with its own name: generate_organize_plan tries the
        // template rules first and falls back to the file-kind rule below.
        OrganizeStrategy::ByFileCategory | OrganizeStrategy::TemplateRules => {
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
            let ext = &entry.extension;
            let reason = if ext.is_empty() {
                match lang {
                    Language::Korean => format!("규칙: 확장자 없음 → {folder}"),
                    Language::English => format!("Rule: no extension → {folder}"),
                    Language::Japanese => format!("ルール: 拡張子なし → {folder}"),
                    Language::ChineseSimplified => format!("规则: 无扩展名 → {folder}"),
                    Language::Spanish => format!("Regla: sin extensión → {folder}"),
                    Language::German => format!("Regel: keine Erweiterung → {folder}"),
                }
            } else {
                match lang {
                    Language::Korean => format!("규칙: 확장자 .{ext} → {folder}"),
                    Language::English => format!("Rule: extension .{ext} → {folder}"),
                    Language::Japanese => format!("ルール: 拡張子 .{ext} → {folder}"),
                    Language::ChineseSimplified => format!("规则: 扩展名 .{ext} → {folder}"),
                    Language::Spanish => format!("Regla: extensión .{ext} → {folder}"),
                    Language::German => format!("Regel: Erweiterung .{ext} → {folder}"),
                }
            };
            (folder.to_string(), 0.98, reason)
        }
        OrganizeStrategy::ByModifiedYearMonth => {
            // `get`, not `[..7]`: a date written with other than ASCII must not panic.
            let folder = match entry.modified_str.get(..7) {
                Some(month) => month.to_string(),
                None => "Unknown_Date".to_string(),
            };
            (
                folder,
                0.99,
                I18n::new(lang)
                    .pick([
                        "파일 수정 타임스탬프(연-월) 기준 분류",
                        "Grouped by modification Year-Month",
                        "ファイルの更新タイムスタンプ (年-月) で分類",
                        "按文件修改时间 (年-月) 分类",
                        "Agrupado por año y mes de modificación",
                        "Nach Änderungsjahr und -monat gruppiert",
                    ])
                    .to_string(),
            )
        }
        OrganizeStrategy::ByProjectPrefix => {
            let stem = Path::new(&entry.name)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("general");
            let token = stem
                .split(['_', '-', ' ', '.'])
                .find(|s| s.len() >= 2)
                .unwrap_or("General");
            let clean_token = capitalize_first(&token.to_lowercase());
            (
                format!("Topic_{clean_token}"),
                0.86,
                match lang {
                    Language::Korean => format!("공통 주제 토큰 '{clean_token}' 클러스터링"),
                    Language::English => format!("Clustered by prefix token '{clean_token}'"),
                    Language::Japanese => {
                        format!("共通の主題トークン '{clean_token}' でまとめました")
                    }
                    Language::ChineseSimplified => format!("按共同主题词 '{clean_token}' 归组"),
                    Language::Spanish => {
                        format!("Agrupado por el token de prefijo '{clean_token}'")
                    }
                    Language::German => {
                        format!("Nach dem Präfix-Token '{clean_token}' gruppiert")
                    }
                },
            )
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
    lang: Language,
) -> (String, f32, String) {
    let raw_stem = Path::new(&entry.name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&entry.name)
        .to_string();
    let ext = entry.extension.to_lowercase();

    let dated = matches!(
        mode,
        SmartRenameMode::DatePrefixedClean | SmartRenameMode::DateTaggedClean
    );
    // A name that already starts with a date (after copy markers and bracketed
    // tags, or in brackets of its own: "[2025-01-05] meeting") is left as it is: no
    // second date is put in front and the one there is not changed.
    let bare = without_tags(&unbracketed_dates(&without_noise(&raw_stem)));
    if dated && starts_with_date(bare.trim().trim_start_matches(['_', '-', '.'])) {
        let reason = I18n::new(lang).pick([
            "이름에 이미 날짜가 있어 건너뜀",
            "Skipped: the name already has a date",
            "名前にすでに日付があるため飛ばしました",
            "名称中已有日期，已跳过",
            "Omitido: el nombre ya tiene una fecha",
            "Übersprungen: der Name hat bereits ein Datum",
        ]);
        return (entry.name.clone(), 0.94, reason.to_string());
    }

    let mut cleaned = raw_stem.clone();
    // Apply custom find/replace first if provided
    if !custom_find.is_empty() {
        cleaned = cleaned.replace(custom_find, custom_replace);
    }

    // The file's own date (YYYY-MM-DD), when it has one: never a made-up date.
    let date_prefix = entry
        .modified_str
        .get(..10)
        .filter(|d| is_iso_date(d))
        .map(str::to_string);

    // Strip common noise prefixes & duplicate markers: "Copy of ", " - 복사본", "(1)", "[1080p]", etc.
    cleaned = without_tags(&without_noise(&cleaned));
    // A leading date that is the one these modes put there (a find and replace
    // can write one) is taken off once the markers are gone, so it is not doubled.
    // When nothing else is left ("[a] 2026-10-28"), the date alone is the name.
    let mut only_date = None;
    if let Some(date) = date_prefix.as_deref().filter(|_| dated) {
        if let Some(rest) = strip_date(&cleaned, date) {
            if rest.is_empty() {
                only_date = Some(date.to_string());
            }
            cleaned = rest.to_string();
        }
    }

    let words: Vec<String> = cleaned
        .split(['_', '-', ' ', '.'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let base_words = if words.is_empty() {
        vec![format!("file_{:03}", seq_index)]
    } else {
        words
    };

    let dated_name = |rest: String| match &date_prefix {
        Some(date) => format!("{date}_{rest}"),
        None => rest,
    };

    let transformed_stem = match mode {
        SmartRenameMode::AutoClean => base_words.join("_"),
        SmartRenameMode::DatePrefixedClean => dated_name(base_words.join("_")),
        // Bracketed tags were taken out above, so the tag is put back fresh.
        SmartRenameMode::SemanticTaggedClean => {
            format!("{}_{}", infer_semantic_tag(entry), base_words.join("_"))
        }
        SmartRenameMode::DateTaggedClean => dated_name(format!(
            "{}_{}",
            infer_semantic_tag(entry),
            base_words.join("_")
        )),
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
        // Named by `image_name_plan`, not here: the name stays.
        SmartRenameMode::ImageContent => raw_stem.clone(),
        SmartRenameMode::SequentialNumbered => {
            let stem_head = base_words
                .first()
                .cloned()
                .unwrap_or_else(|| "item".to_string());
            format!("{}_{:03}", stem_head.to_lowercase(), seq_index)
        }
    };
    let transformed_stem = only_date.unwrap_or(transformed_stem);

    let with_prefix = if custom_prefix.trim().is_empty() {
        transformed_stem
    } else {
        format!("{}{}", custom_prefix.trim(), transformed_stem)
    };

    let final_name = if entry.is_dir || ext.is_empty() {
        with_prefix
    } else {
        format!("{with_prefix}.{ext}")
    };

    let reason = I18n::new(lang)
        .pick([
            "불필요한 중복/괄호 토큰 제거 및 구분자/케이스 정규화 완료",
            "Removed noise/duplicate tokens and normalized delimiters & casing",
            "不要な重複・括弧トークンを除き、区切りと大文字小文字を整えました",
            "已去除多余的重复和括号标记，并统一了分隔符与大小写",
            "Se quitaron tokens de ruido o duplicados y se normalizaron separadores y mayúsculas",
            "Stör- und Duplikat-Token entfernt und Trennzeichen sowie Groß-/Kleinschreibung vereinheitlicht",
        ])
        .to_string();

    (final_name, 0.94, reason)
}

/// One Apply or Undo of many renames. `renamed` pairs did move (`from` → `to`).
/// `failed` pairs were left at `from` because `to` was occupied by a file this
/// batch does not vacate.
struct RenameBatch {
    renamed: Vec<(PathBuf, PathBuf)>,
    failed: Vec<(PathBuf, PathBuf)>,
}

/// Moves `pairs` without replacing a file that is not itself moving in this batch.
///
/// Each source is first renamed onto a free temporary name in the same folder
/// (so a chain or a swap no longer sits on another source). A final name that
/// still exists belongs to something outside the batch: that row is put back
/// on its original path and reported in [`RenameBatch::failed`]. [`move_path`]
/// is only called when the destination does not exist.
fn commit_rename_batch(pairs: &[(PathBuf, PathBuf)]) -> RenameBatch {
    struct Staged {
        from: PathBuf,
        to: PathBuf,
        temp: PathBuf,
    }

    let mut staged: Vec<Staged> = Vec::with_capacity(pairs.len());
    for (from, to) in pairs {
        if paths_equal(from, to) {
            continue;
        }
        let taken: Vec<PathBuf> = staged.iter().map(|s| s.temp.clone()).collect();
        let temp = fresh_staging_path(from, &taken);
        if rename_onto_free(from, &temp).is_err() {
            for done in staged.iter().rev() {
                let _ = rename_onto_free(&done.temp, &done.from);
            }
            return RenameBatch {
                renamed: Vec::new(),
                failed: pairs.to_vec(),
            };
        }
        staged.push(Staged {
            from: from.clone(),
            to: to.clone(),
            temp,
        });
    }

    // A row is blocked when its final name is taken, or when that name has to
    // stay free so a blocked row can return to its original path.
    let mut blocked = vec![false; staged.len()];
    loop {
        let mut changed = false;
        for i in 0..staged.len() {
            if blocked[i] {
                continue;
            }
            let to = staged[i].to.clone();
            let occupied = to.exists();
            let held_for_restore = staged
                .iter()
                .enumerate()
                .any(|(j, other)| blocked[j] && paths_equal(&other.from, &to));
            if occupied || held_for_restore {
                blocked[i] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    let mut renamed = Vec::new();
    let mut failed = Vec::new();
    for (i, job) in staged.iter().enumerate() {
        if !blocked[i] {
            continue;
        }
        let _ = rename_onto_free(&job.temp, &job.from);
        failed.push((job.from.clone(), job.to.clone()));
    }
    for (i, job) in staged.iter().enumerate() {
        if blocked[i] {
            continue;
        }
        // Re-check: a destination that appeared (or was restored) is not replaced.
        if job.to.exists() || rename_onto_free(&job.temp, &job.to).is_err() {
            if !job.from.exists() {
                let _ = rename_onto_free(&job.temp, &job.from);
            }
            failed.push((job.from.clone(), job.to.clone()));
        } else {
            renamed.push((job.from.clone(), job.to.clone()));
        }
    }
    RenameBatch { renamed, failed }
}

/// `move_path` only when `dst` is free. Unix rename replaces an existing file,
/// and the copy fallback overwrites on every platform. The same path is already
/// the file, so it is not a move into itself.
fn rename_onto_free(src: &Path, dst: &Path) -> Result<(), String> {
    if paths_equal(src, dst) {
        return Ok(());
    }
    if dst.exists() {
        return Err(format!("refuse to replace {}", dst.display()));
    }
    move_path(src, dst).map_err(|err| err.to_string())
}

fn fresh_staging_path(src: &Path, taken: &[PathBuf]) -> PathBuf {
    let parent = src.parent().unwrap_or_else(|| Path::new("."));
    let base = src
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    for n in 0..10_000u32 {
        let candidate = parent.join(format!(".{base}.aifm-rename-{n}"));
        let used = taken.iter().any(|p| paths_equal(p, &candidate));
        if !used && !candidate.exists() {
            return candidate;
        }
    }
    parent.join(format!(".{base}.aifm-rename-overflow"))
}

/// What [`reclaim_rename_orphans`] did in one folder.
struct OrphanReclaim {
    /// Intended names put back, or already holding these bytes so the temp went away.
    restored: Vec<String>,
    /// Intended name and the aside name, when the intended name had other bytes.
    quarantined: Vec<(String, String)>,
    /// Identity of each temp this pass restored or moved aside, so the same
    /// file is not announced again.
    acted: Vec<String>,
    /// Temps that could not be moved. Remembered for the process, not only
    /// this visit.
    failed: Vec<String>,
    /// A temp is still in place because the move failed.
    unfinished: bool,
}

/// Puts back `.*.aifm-rename-*` left in `dir` by a crash during Apply.
///
/// The temp name is `.{intended}.aifm-rename-{n}` ([`fresh_staging_path`]). That
/// intended name is the file the batch had parked. It is restored when the name
/// is free, or when that file already has the same bytes (the temp is removed).
/// Different bytes stay on disk under a quarantine name and are reported.
/// Children of `dir` are not scanned. [`move_path`] runs only through
/// [`rename_onto_free`], so an occupied name is never replaced.
fn reclaim_orphans_in(dir: &Path, already_failed: &HashSet<String>) -> Option<OrphanReclaim> {
    let rd = fs::read_dir(dir).ok()?;
    let mut orphans = Vec::new();
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if intended_name_from_orphan(&name).is_some() {
            orphans.push(entry.path());
        }
    }
    orphans.sort();
    let mut report = OrphanReclaim {
        restored: Vec::new(),
        quarantined: Vec::new(),
        acted: Vec::new(),
        failed: Vec::new(),
        unfinished: false,
    };
    for orphan in orphans {
        let Some(name) = orphan.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some(intended) = intended_name_from_orphan(name) else {
            continue;
        };
        reclaim_one_orphan(dir, &orphan, intended, already_failed, &mut report);
    }
    Some(report)
}

fn reclaim_one_orphan(
    dir: &Path,
    orphan: &Path,
    intended: &str,
    already_failed: &HashSet<String>,
    report: &mut OrphanReclaim,
) {
    let target = dir.join(intended);
    // `target` is `dir.join(intended)`. On Linux that parent compares equal
    // to `dir` with `==`, and [`paths_equal`] is `==` there. On Windows `==`
    // is case-sensitive, so a folder that differs only by case would be
    // skipped. `paths_equal` folds that.
    let Some(parent) = target.parent() else {
        return;
    };
    if !paths_equal(parent, dir) {
        return;
    }
    let fingerprint = temp_fingerprint(orphan);
    // This process already failed to move this temp. Do not read it again.
    if already_failed.contains(&fingerprint) {
        return;
    }
    if !target.exists() {
        if rename_onto_free(orphan, &target).is_ok() {
            report.restored.push(intended.to_string());
            report.acted.push(fingerprint);
            return;
        }
    } else if same_file_bytes(orphan, &target) && fs::remove_file(orphan).is_ok() {
        report.restored.push(intended.to_string());
        report.acted.push(fingerprint);
        return;
    }
    let qpath = quarantine_path(dir, intended);
    let qname = qpath
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| format!("{intended}.aifm-orphan"));
    if rename_onto_free(orphan, &qpath).is_ok() {
        report.quarantined.push((intended.to_string(), qname));
        report.acted.push(fingerprint);
        return;
    }
    report.failed.push(fingerprint);
    report.unfinished = true;
}

/// Path, length, and mtime. A later file at the same path with a new mtime is
/// a new temp; the same bytes left in place are not announced again.
fn temp_fingerprint(path: &Path) -> String {
    let meta = fs::metadata(path).ok();
    let len = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let stamp = meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{len}:{stamp}:{}", path.display())
}

/// `.{intended}.aifm-rename-{n}` or `.{intended}.aifm-rename-overflow`.
/// Anything else, including a name in a different shape, is not an orphan.
fn intended_name_from_orphan(file_name: &str) -> Option<&str> {
    let rest = file_name.strip_prefix('.')?;
    let mark = ".aifm-rename-";
    let idx = rest.rfind(mark)?;
    if idx == 0 {
        return None;
    }
    let intended = &rest[..idx];
    let suffix = &rest[idx + mark.len()..];
    if intended.is_empty() || intended == "." || intended == ".." || intended.contains(['/', '\\'])
    {
        return None;
    }
    let suffix_ok =
        suffix == "overflow" || (!suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit()));
    suffix_ok.then_some(intended)
}

fn quarantine_path(dir: &Path, intended: &str) -> PathBuf {
    let first = dir.join(format!("{intended}.aifm-orphan"));
    if !first.exists() {
        return first;
    }
    for n in 2..10_000u32 {
        let path = dir.join(format!("{intended}.aifm-orphan-{n}"));
        if !path.exists() {
            return path;
        }
    }
    dir.join(format!("{intended}.aifm-orphan-overflow"))
}

#[cfg(test)]
thread_local! {
    static SAME_FILE_READS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    /// How many compares got past the length check and opened the files.
    static SAME_FILE_BODY_READS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
#[cfg_attr(windows, allow(dead_code))]
fn same_file_reads() -> u32 {
    SAME_FILE_READS.with(|c| c.get())
}

#[cfg(test)]
fn reset_same_file_reads() {
    SAME_FILE_READS.with(|c| c.set(0));
    SAME_FILE_BODY_READS.with(|c| c.set(0));
}

#[cfg(test)]
fn same_file_body_reads() -> u32 {
    SAME_FILE_BODY_READS.with(|c| c.get())
}

/// Whether `a` and `b` have the same bytes. Lengths are compared first.
/// The contents are read in chunks, so a large pair is not loaded whole.
fn same_file_bytes(a: &Path, b: &Path) -> bool {
    #[cfg(test)]
    SAME_FILE_READS.with(|c| c.set(c.get().saturating_add(1)));
    let Ok(meta_a) = fs::metadata(a) else {
        return false;
    };
    let Ok(meta_b) = fs::metadata(b) else {
        return false;
    };
    if !meta_a.is_file() || !meta_b.is_file() || meta_a.len() != meta_b.len() {
        return false;
    }
    #[cfg(test)]
    SAME_FILE_BODY_READS.with(|c| c.set(c.get().saturating_add(1)));
    let Ok(mut file_a) = fs::File::open(a) else {
        return false;
    };
    let Ok(mut file_b) = fs::File::open(b) else {
        return false;
    };
    streams_match(&mut file_a, &mut file_b)
}

/// Byte-for-byte, in 64KiB chunks. A read error is "not the same". A short
/// read is gathered before the two sides are compared, so one side returning
/// a few bytes at a time still matches a side that returns them together.
fn streams_match(a: &mut impl Read, b: &mut impl Read) -> bool {
    let mut buf_a = [0u8; 64 * 1024];
    let mut buf_b = [0u8; 64 * 1024];
    loop {
        let read_a = match read_chunk(a, &mut buf_a) {
            Ok(n) => n,
            Err(_) => return false,
        };
        let read_b = match read_chunk(b, &mut buf_b) {
            Ok(n) => n,
            Err(_) => return false,
        };
        if read_a != read_b || buf_a[..read_a] != buf_b[..read_b] {
            return false;
        }
        if read_a == 0 {
            return true;
        }
    }
}

fn read_chunk(file: &mut impl Read, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

fn rename_orphan_status(lang: Language, report: &OrphanReclaim) -> String {
    let restored = report.restored.join(", ");
    let aside = report
        .quarantined
        .iter()
        .map(|(intended, name)| format!("{intended} → {name}"))
        .collect::<Vec<_>>()
        .join(", ");
    match (report.restored.is_empty(), report.quarantined.is_empty()) {
        (false, true) => match lang {
            Language::Korean => {
                format!("↩ aifm 임시 파일로 보여 원래 이름으로 되돌렸습니다: {restored}")
            }
            Language::English => format!(
                "↩ Looked like an aifm temp and was restored to the intended name: {restored}"
            ),
            Language::Japanese => {
                format!("↩ aifm の一時ファイルに見えたため、元の名前に戻しました: {restored}")
            }
            Language::ChineseSimplified => {
                format!("↩ 看起来是 aifm 临时文件，已恢复为原定名称: {restored}")
            }
            Language::Spanish => {
                format!("↩ Parecía un temporal de aifm y se restauró al nombre previsto: {restored}")
            }
            Language::German => format!(
                "↩ Sah nach einer aifm-Temporärdatei aus und wurde auf den vorgesehenen Namen zurückgesetzt: {restored}"
            ),
        },
        (true, false) => match lang {
            Language::Korean => format!(
                "⚠ aifm 임시 파일로 보여, 원래 이름이 이미 있어 따로 옮겨 두었습니다: {aside}"
            ),
            Language::English => format!(
                "⚠ Looked like an aifm temp. The intended name is already in use, so it was moved aside: {aside}"
            ),
            Language::Japanese => format!(
                "⚠ aifm の一時ファイルに見え、元の名前がすでに使われているため別に移しました: {aside}"
            ),
            Language::ChineseSimplified => format!(
                "⚠ 看起来是 aifm 临时文件。原定名称已被占用，因此已将其移到一旁: {aside}"
            ),
            Language::Spanish => format!(
                "⚠ Parecía un temporal de aifm. El nombre previsto ya está en uso, así que se apartó: {aside}"
            ),
            Language::German => format!(
                "⚠ Sah nach einer aifm-Temporärdatei aus. Der vorgesehene Name ist schon vergeben, daher wurde sie beiseitegelegt: {aside}"
            ),
        },
        _ => match lang {
            Language::Korean => format!(
                "↩ aifm 임시 파일로 보여 되돌렸습니다: {restored}. ⚠ 이미 있는 이름은 따로 옮겼습니다: {aside}"
            ),
            Language::English => format!(
                "↩ Looked like an aifm temp and was restored: {restored}. ⚠ Moved aside because the name is already in use: {aside}"
            ),
            Language::Japanese => format!(
                "↩ aifm の一時ファイルに見えたため戻しました: {restored}. ⚠ すでに使われている名前は別に移しました: {aside}"
            ),
            Language::ChineseSimplified => format!(
                "↩ 看起来是 aifm 临时文件，已恢复: {restored}. ⚠ 已被占用的名称已移到一旁: {aside}"
            ),
            Language::Spanish => format!(
                "↩ Parecía un temporal de aifm y se restauró: {restored}. ⚠ Se apartó porque el nombre ya está en uso: {aside}"
            ),
            Language::German => format!(
                "↩ Sah nach einer aifm-Temporärdatei aus und wurde zurückgesetzt: {restored}. ⚠ Beiseitegelegt, weil der Name schon vergeben ist: {aside}"
            ),
        },
    }
}

/// The folder a listing was read from. `..` is not that folder.
fn folder_of_entries(entries: &[FileEntry]) -> Option<&Path> {
    entries
        .iter()
        .find(|entry| entry.category != FileCategory::ParentDir)
        .and_then(|entry| entry.path.parent())
}

/// `path` is a file or folder inside `folder`, not `folder` itself.
///
/// `.` and `..` are folded first, without reading the filesystem. A `..`
/// that climbs past the root is outside every folder.
fn path_is_under(path: &Path, folder: &Path) -> bool {
    let Some(path) = fold_lexical(path) else {
        return false;
    };
    let Some(folder) = fold_lexical(folder) else {
        return false;
    };
    if folder.as_os_str().is_empty() {
        return false;
    }
    let mut rest = path.components();
    for part in folder.components() {
        match rest.next() {
            Some(next) if component_eq(next, part) => {}
            _ => return false,
        }
    }
    rest.next().is_some()
}

/// Fold `.` and `..`. `None` when `..` climbs past a root or a drive prefix.
fn fold_lexical(path: &Path) -> Option<PathBuf> {
    let mut stack: Vec<Component<'_>> = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match stack.last().copied() {
                Some(Component::Normal(_)) => {
                    stack.pop();
                }
                Some(Component::ParentDir) | None => stack.push(Component::ParentDir),
                Some(_) => return None,
            },
            other => stack.push(other),
        }
    }
    let mut out = PathBuf::new();
    for component in stack {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(std::path::MAIN_SEPARATOR_STR),
            Component::ParentDir => out.push(".."),
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
        }
    }
    Some(out)
}

fn component_eq(left: Component<'_>, right: Component<'_>) -> bool {
    #[cfg(windows)]
    {
        left.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&right.as_os_str().to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

/// Why a scan overwrite was not written.
enum PinBlock {
    Outside,
    ThroughLink,
}

/// What the scan recheck allows the following copy or move to do.
enum Recheck {
    /// Pin or link refusal. Nothing is written.
    Refuse(PinBlock),
    /// No live pin. The existing path copy replaces a link itself.
    Plain,
    /// The pin directory is already open. Write from that handle.
    Pinned(crate::pinned_write::PinnedWrite),
}

fn record_pin_block(
    item: &mut ConflictItemAnalysis,
    block: PinBlock,
    refused_pin: &mut usize,
    refused_link: &mut usize,
) {
    match block {
        PinBlock::ThroughLink => {
            *refused_link += 1;
            item.through_link = true;
        }
        PinBlock::Outside => {
            *refused_pin += 1;
            item.through_link = false;
        }
    }
}

fn transfer_checked(
    source: &Path,
    dest: &Path,
    is_move: bool,
    recheck: Recheck,
) -> Result<(), TransferErr> {
    match recheck {
        Recheck::Refuse(block) => Err(TransferErr::Block(block)),
        Recheck::Plain => {
            let copied = if is_move {
                move_path(source, dest)
            } else {
                copy_path_recursive(source, dest).map(|_| ())
            };
            copied.map_err(TransferErr::Copy)
        }
        Recheck::Pinned(write) => write.commit(source, is_move).map_err(|err| match err {
            crate::pinned_write::Fail::Link => TransferErr::Block(PinBlock::ThroughLink),
            crate::pinned_write::Fail::Unreadable | crate::pinned_write::Fail::NotEmpty => {
                TransferErr::Block(PinBlock::Outside)
            }
            crate::pinned_write::Fail::Copy(err) => TransferErr::Copy(err),
        }),
    }
}

/// Overwrite of two plain folders merges. Two plain files park the destination
/// in `.conflicts` and then place the source. Any other pair keeps the previous
/// copy or move, including a folder onto a destination link.
fn transfer_overwrite_checked(
    source: &Path,
    dest: &Path,
    is_move: bool,
    recheck: Recheck,
    source_steps: Option<Vec<crate::pinned_write::RelStep>>,
    book: &mut crate::conflict_auto::Book,
) -> Result<(), TransferErr> {
    match recheck {
        Recheck::Plain
            if crate::fs_engine::plain_directory(source)
                && crate::fs_engine::plain_directory(dest) =>
        {
            crate::fs_engine::merge_folder_overwrite(source, dest, is_move, book)
                .map_err(TransferErr::Copy)
        }
        Recheck::Plain
            if crate::fs_engine::plain_file(source) && crate::fs_engine::plain_file(dest) =>
        {
            crate::conflict_auto::overwrite_plain_file(source, dest, is_move, book)
                .map_err(TransferErr::Copy)
        }
        Recheck::Plain => {
            crate::fs_engine::refuse_overwrite_kind_mismatch(source, dest)
                .map_err(TransferErr::Copy)?;
            transfer_checked(source, dest, is_move, Recheck::Plain)
        }
        Recheck::Pinned(write)
            if crate::fs_engine::plain_file(source) && crate::fs_engine::plain_file(dest) =>
        {
            crate::conflict_auto::overwrite_pinned(write, source, source_steps, dest, is_move, book)
                .map_err(|err| {
                    if err == crate::conflict_auto::PIN_LINK_NOT_FOLLOWED {
                        TransferErr::Block(PinBlock::ThroughLink)
                    } else if err.contains("the pin folder could not be used") {
                        TransferErr::Block(PinBlock::Outside)
                    } else {
                        TransferErr::Copy(err)
                    }
                })
        }
        other => transfer_checked(source, dest, is_move, other),
    }
}

enum TransferErr {
    Block(PinBlock),
    Copy(crate::fs_engine::CopyReport),
}

/// What `lstat` found between the pin and the destination.
enum LinkOnPath {
    /// No link, and every component except a missing final name could be stated.
    Clear,
    /// A symlink, junction, or other reparse point. It was not followed.
    ThroughLink,
    /// `lstat` failed somewhere other than a missing final name.
    Unreadable,
}

enum PinStep {
    Dot,
    DotDot,
    Name(std::ffi::OsString),
}

/// Components of `dest` after the pinned folder, in the path as given.
///
/// `..` stays in the list. It is not folded away here, so a link that a later
/// `..` would lexically cancel is still visible. `None` means `dest` never
/// passed through `folder` as a prefix, which the caller treats as unreadable.
fn steps_after_pin(folder: &Path, dest: &Path) -> Option<Vec<PinStep>> {
    let mut acc = PathBuf::new();
    let comps: Vec<Component<'_>> = dest.components().collect();
    for (index, component) in comps.iter().copied().enumerate() {
        push_plain(&mut acc, component);
        if !paths_equal(&acc, folder) {
            continue;
        }
        let mut steps = Vec::new();
        for component in comps.iter().copied().skip(index + 1) {
            match component {
                Component::CurDir => steps.push(PinStep::Dot),
                Component::ParentDir => steps.push(PinStep::DotDot),
                Component::Normal(name) => steps.push(PinStep::Name(name.to_os_string())),
                Component::Prefix(_) | Component::RootDir => return None,
            }
        }
        return Some(steps);
    }
    None
}

fn push_plain(out: &mut PathBuf, component: Component<'_>) {
    match component {
        Component::Prefix(prefix) => out.push(prefix.as_os_str()),
        Component::RootDir => out.push(std::path::MAIN_SEPARATOR_STR),
        Component::CurDir => {}
        Component::ParentDir => {
            out.pop();
        }
        Component::Normal(part) => out.push(part),
    }
}

/// A symlink, or on Windows a junction or any other reparse point.
fn metadata_is_link(meta: &std::fs::Metadata) -> bool {
    let link = meta.file_type().is_symlink();
    #[cfg(windows)]
    let link = {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        link || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    };
    link
}

/// `lstat` every component that sits in front of a `..` in `dest` as given.
///
/// The cursor never contains `..`: the kernel would resolve that `..` through
/// a link and the check would look inside the pin. A link stops the walk, so
/// a self-link or a cycle is not followed. A path with no `..` is not walked
/// here. `lstat` failure is unreadable, which the caller treats as outside.
fn link_before_parent_dir(dest: &Path) -> LinkOnPath {
    let mut cursor = PathBuf::new();
    for component in dest.components() {
        match component {
            Component::Prefix(prefix) => cursor.push(prefix.as_os_str()),
            Component::RootDir => cursor.push(std::path::MAIN_SEPARATOR_STR),
            Component::CurDir => {}
            Component::ParentDir => {
                match lstat_chain(&cursor) {
                    LinkOnPath::Clear => {}
                    other => return other,
                }
                if !cursor.pop() {
                    return LinkOnPath::Unreadable;
                }
            }
            Component::Normal(name) => cursor.push(name),
        }
    }
    LinkOnPath::Clear
}

/// `lstat` of `path` one component at a time. `path` must not contain `..`.
fn lstat_chain(path: &Path) -> LinkOnPath {
    let mut acc = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => {
                acc.push(prefix.as_os_str());
                continue;
            }
            Component::RootDir => {
                acc.push(std::path::MAIN_SEPARATOR_STR);
                continue;
            }
            Component::CurDir => continue,
            Component::ParentDir => return LinkOnPath::Unreadable,
            Component::Normal(name) => acc.push(name),
        }
        match std::fs::symlink_metadata(&acc) {
            Err(_) => return LinkOnPath::Unreadable,
            Ok(meta) if metadata_is_link(&meta) => return LinkOnPath::ThroughLink,
            Ok(_) => {}
        }
    }
    LinkOnPath::Clear
}

/// Opens the last component without following it.
///
/// Unix uses `O_NOFOLLOW` (a symlink fails with `ELOOP`). Windows sets
/// `FILE_FLAG_OPEN_REPARSE_POINT` so the handle is the reparse point, and
/// `FILE_FLAG_BACKUP_SEMANTICS` so a directory can be opened at all. A
/// junction and a directory symlink are directories; without the backup flag
/// `CreateFile` fails and the name would look like it is not a link. Access
/// is 0, so the open does not ask to read the target. The kernel still walks
/// earlier components, so this does not replace `lstat`.
fn open_last_component(path: &Path) -> std::io::Result<std::fs::File> {
    if let Some(err) = forced_last_open_error() {
        return Err(err);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
            FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        std::fs::OpenOptions::new()
            .access_mode(0)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "no no-follow open on this platform",
        ))
    }
}

fn nofollow_means_link(err: &std::io::Error) -> bool {
    #[cfg(unix)]
    {
        err.raw_os_error() == Some(libc::ELOOP)
    }
    #[cfg(not(unix))]
    {
        let _ = err;
        false
    }
}

/// `true` when the last component is a symlink, junction, or other reparse
/// point. A missing name is not a link. The pinned recheck uses
/// [`pinned_last_open_block`], which also refuses other open errors; this
/// predicate is what the link tests call.
#[cfg_attr(not(test), allow(dead_code))]
fn last_component_is_link(path: &Path) -> bool {
    matches!(classify_last_open(path), LastOpen::Link)
}

enum LastOpen {
    Link,
    Missing,
    Unreadable,
    Clear,
}

fn classify_last_open(path: &Path) -> LastOpen {
    match open_last_component(path) {
        Err(err) if nofollow_means_link(&err) => LastOpen::Link,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => LastOpen::Missing,
        Err(_) => LastOpen::Unreadable,
        Ok(file) => {
            if file.metadata().is_ok_and(|meta| metadata_is_link(&meta)) {
                LastOpen::Link
            } else {
                LastOpen::Clear
            }
        }
    }
}

/// The no-follow open while a pin is live.
///
/// A missing last component is not a refusal. A link is a link. Any other
/// open error is unreadable, which the caller records as outside the pin and
/// does not write.
fn pinned_last_open_block(path: &Path) -> Option<PinBlock> {
    match classify_last_open(path) {
        LastOpen::Link => Some(PinBlock::ThroughLink),
        LastOpen::Missing | LastOpen::Clear => None,
        LastOpen::Unreadable => Some(PinBlock::Outside),
    }
}

#[cfg(test)]
thread_local! {
    static FORCED_LAST_OPEN: std::cell::Cell<Option<std::io::ErrorKind>> =
        const { std::cell::Cell::new(None) };
}

/// The next no-follow open fails with `kind`, once, on this thread.
#[cfg(test)]
fn force_last_open_error(kind: std::io::ErrorKind) {
    FORCED_LAST_OPEN.with(|slot| slot.set(Some(kind)));
}

fn forced_last_open_error() -> Option<std::io::Error> {
    #[cfg(test)]
    {
        FORCED_LAST_OPEN
            .with(|slot| slot.take())
            .map(std::io::Error::from)
    }
    #[cfg(not(test))]
    {
        None
    }
}

#[cfg(test)]
thread_local! {
    static SCAN_WRITE_RECHECK: std::cell::Cell<Option<fn()>> = const { std::cell::Cell::new(None) };
}

/// Runs once on the next scan write recheck, on this thread.
#[cfg(test)]
pub(crate) fn arm_scan_write_recheck(hook: fn()) {
    SCAN_WRITE_RECHECK.with(|slot| slot.set(Some(hook)));
}

fn take_scan_write_recheck() {
    #[cfg(test)]
    {
        if let Some(hook) = SCAN_WRITE_RECHECK.with(|slot| slot.take()) {
            hook();
        }
    }
}

/// `lstat` each component from `folder` through `dest`.
///
/// The next component is stated only after the one before it was a real
/// directory. A link stops the walk, so a cycle is never opened.
fn link_on_pin_path(folder: &Path, dest: &Path) -> LinkOnPath {
    match link_before_parent_dir(dest) {
        LinkOnPath::Clear => {}
        other => return other,
    }
    match std::fs::symlink_metadata(folder) {
        Err(_) => return LinkOnPath::Unreadable,
        Ok(meta) if metadata_is_link(&meta) => return LinkOnPath::ThroughLink,
        Ok(_) => {}
    }
    let Some(steps) = steps_after_pin(folder, dest) else {
        return LinkOnPath::Unreadable;
    };
    let mut cursor = folder.to_path_buf();
    for (index, step) in steps.iter().enumerate() {
        let last = index + 1 == steps.len();
        match step {
            PinStep::Dot => {}
            PinStep::DotDot => {
                if !cursor.pop() {
                    return LinkOnPath::Unreadable;
                }
                match std::fs::symlink_metadata(&cursor) {
                    Err(_) => return LinkOnPath::Unreadable,
                    Ok(meta) if metadata_is_link(&meta) => return LinkOnPath::ThroughLink,
                    Ok(_) => {}
                }
            }
            PinStep::Name(name) => {
                let next = cursor.join(name);
                match std::fs::symlink_metadata(&next) {
                    Err(err) if last && err.kind() == std::io::ErrorKind::NotFound => {
                        return LinkOnPath::Clear;
                    }
                    Err(_) => return LinkOnPath::Unreadable,
                    Ok(meta) if metadata_is_link(&meta) => return LinkOnPath::ThroughLink,
                    Ok(_) => cursor = next,
                }
            }
        }
    }
    LinkOnPath::Clear
}

/// The file sits directly in `folder`. A scan looks at one folder's listing.
fn entry_in_folder(entry: &FileEntry, folder: &Path) -> bool {
    entry
        .path
        .parent()
        .is_some_and(|parent| paths_equal(parent, folder))
}

/// Same file. Windows paths compare case-insensitively; other platforms do not.
fn paths_equal(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        a.to_string_lossy()
            .eq_ignore_ascii_case(&b.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

fn file_name_of(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// `{len}:{mtime}:{path}`. The path is everything after the second colon, so
/// a Windows drive letter stays part of the path.
fn name_from_fingerprint(id: &str) -> String {
    let path = id.splitn(3, ':').nth(2).unwrap_or(id);
    file_name_of(Path::new(path))
}

fn join_rename_pairs(pairs: &[(PathBuf, PathBuf)]) -> String {
    pairs
        .iter()
        .map(|(from, to)| {
            let name = |p: &Path| {
                p.file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| p.display().to_string())
            };
            format!("{} → {}", name(from), name(to))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn rename_apply_status(lang: Language, renamed: usize, failed: &[(PathBuf, PathBuf)]) -> String {
    if failed.is_empty() {
        return match lang {
            Language::Korean => format!("✅ {renamed}개 파일 이름을 일괄 정리했습니다."),
            Language::English => format!("✅ Renamed {renamed} files."),
            Language::Japanese => format!("✅ {renamed} 個のファイル名をまとめて整えました。"),
            Language::ChineseSimplified => format!("✅ 已批量整理 {renamed} 个文件名。"),
            Language::Spanish => format!("✅ Se renombraron {renamed} archivos."),
            Language::German => format!("✅ {renamed} Dateien wurden umbenannt."),
        };
    }
    let names = join_rename_pairs(failed);
    match lang {
        Language::Korean => {
            format!("⚠ {renamed}개 이름을 바꿨습니다. 대상이 이미 있어 그대로 둔 파일: {names}")
        }
        Language::English => format!(
            "⚠ Renamed {renamed} files. Left in place because the target already exists: {names}"
        ),
        Language::Japanese => format!(
            "⚠ {renamed} 個の名前を変更しました。対象がすでにあり、そのまま残したファイル: {names}"
        ),
        Language::ChineseSimplified => {
            format!("⚠ 已重命名 {renamed} 个。因目标已存在而保留原样的文件: {names}")
        }
        Language::Spanish => format!(
            "⚠ Se renombraron {renamed} archivos. Se dejaron en su sitio porque el destino ya existe: {names}"
        ),
        Language::German => format!(
            "⚠ {renamed} Dateien wurden umbenannt. An Ort und Stelle gelassen, weil das Ziel schon existiert: {names}"
        ),
    }
}

/// What folding [`RenameStep`]s onto a disk name produced.
struct FoldedRename {
    name: String,
    confidence: f32,
    reason: String,
    /// A step before the last one already changed the disk name.
    /// Zero or one step leaves this false. PR-4b sets it for stacked steps.
    /// A session Apply is OR-ed on later; it is not decided here.
    prior_step_changed: bool,
}

/// One step: `entry.name` in, the suggested name out.
///
/// The file's date, extension and kind stay inputs of this step, matching a
/// single pass of [`compute_needle3_smart_name`]. Collision suffixes are not
/// applied here.
fn apply_step(
    entry: &FileEntry,
    seq_index: usize,
    step: &RenameStep,
    lang: Language,
) -> (String, f32, String) {
    compute_needle3_smart_name(
        entry,
        seq_index,
        step.mode,
        &step.prefix,
        &step.find,
        &step.replace,
        lang,
    )
}

fn rename_step_summary(step: &RenameStep, i18n: &I18n) -> String {
    let mut text = step.mode.name(i18n).to_string();
    if !step.prefix.is_empty() {
        text.push_str(" · ");
        text.push_str(&step.prefix);
    }
    if !step.find.is_empty() {
        text.push_str(" · ");
        text.push_str(&step.find);
        text.push_str(" → ");
        text.push_str(&step.replace);
    }
    text
}

/// `proposed = fold(steps, disk_name, apply_step)`, for 0..=[`MAX_RENAME_STEPS`] steps.
///
/// An empty list keeps the disk name. That list is not the bar: `steps_to_fold`
/// turns an empty `rename_steps` into the bar before calling this. One step
/// matches a single pass. Later steps see the previous step's name and the
/// same file facts otherwise. A slice longer than the cap is folded only
/// through the cap; the extra steps do nothing.
///
/// `prior_step_changed` is true when the name entering the last folded step
/// is already not the disk name. Zero or one step leaves it false. A session
/// Apply is OR-ed on in `generate_rename_plan`, not here.
fn fold_rename_steps(
    entry: &FileEntry,
    seq_index: usize,
    steps: &[RenameStep],
    lang: Language,
) -> FoldedRename {
    let steps = &steps[..steps.len().min(MAX_RENAME_STEPS)];
    let Some((first, rest)) = steps.split_first() else {
        return FoldedRename {
            name: entry.name.clone(),
            confidence: 1.0,
            reason: String::new(),
            prior_step_changed: false,
        };
    };
    let (mut name, mut confidence, mut reason) = apply_step(entry, seq_index, first, lang);
    let mut prior_step_changed = false;
    for (i, step) in rest.iter().enumerate() {
        let last = i + 1 == rest.len();
        if last {
            prior_step_changed = name != entry.name;
        }
        let input = entry_with_name(entry, &name);
        let (next, conf, why) = apply_step(&input, seq_index, step, lang);
        name = next;
        confidence = conf;
        reason = why;
    }
    FoldedRename {
        name,
        confidence,
        reason,
        prior_step_changed,
    }
}

/// `entry` with a new file name, so the next stacked step reads that name.
fn entry_with_name(entry: &FileEntry, name: &str) -> FileEntry {
    let path = entry
        .path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(name);
    let extension = if entry.is_dir {
        String::new()
    } else {
        Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_string()
    };
    let category = FileCategory::from_path(&path, entry.is_dir);
    FileEntry {
        name: name.to_string(),
        path,
        extension,
        category,
        ..entry.clone()
    }
}

/// `stem` without copy and duplicate markers: "Copy of ", " - 복사본", "(1)".
fn without_noise(stem: &str) -> String {
    let mut cleaned = stem.to_string();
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
    cleaned
}

/// `stem` without bracketed tags ("[1080p]"), each left as a space.
fn without_tags(stem: &str) -> String {
    match Regex::new(r"\[[^\]]*\]") {
        Ok(re) => re.replace_all(stem, " ").into_owned(),
        Err(_) => stem.to_string(),
    }
}

/// `stem` with a bracket holding only a date ("[2025-01-05]") left as that date,
/// so it is not taken for a tag.
fn unbracketed_dates(stem: &str) -> String {
    match Regex::new(r"\[\s*([^\]\s]{10})\s*\]") {
        Ok(re) => re
            .replace_all(stem, |c: &regex::Captures| {
                if starts_with_date(&c[1]) {
                    format!(" {} ", &c[1])
                } else {
                    c[0].to_string()
                }
            })
            .into_owned(),
        Err(_) => stem.to_string(),
    }
}

/// `name` starts with a whole, real date: `YYYY-MM-DD`, also written with `_`
/// or `.` (the same one twice), then nothing or a separator.
fn starts_with_date(name: &str) -> bool {
    let Some(head) = name.get(..10) else {
        return false;
    };
    let sep = head.as_bytes()[4];
    let shape = head.char_indices().all(|(i, c)| {
        if i == 4 || i == 7 {
            matches!(c, '-' | '_' | '.') && c == char::from(sep)
        } else {
            c.is_ascii_digit()
        }
    });
    let real = || {
        let part = |r: std::ops::Range<usize>| head[r].parse::<u32>().ok();
        let (y, m, d) = (part(0..4), part(5..7), part(8..10));
        matches!((y, m, d), (Some(y), Some(m), Some(d))
            if chrono::NaiveDate::from_ymd_opt(y as i32, m, d).is_some())
    };
    shape && real() && (name.len() == 10 || name[10..].starts_with(['_', '-', '.', ' ']))
}

/// `YYYY-MM-DD`, digits and hyphens only.
fn is_iso_date(s: &str) -> bool {
    s.len() == 10
        && s.char_indices().all(|(i, c)| {
            if i == 4 || i == 7 {
                c == '-'
            } else {
                c.is_ascii_digit()
            }
        })
}

/// `name` without a leading `date` (`YYYY-MM-DD`, written with `-`, `_` or `.`
/// between its parts) and the separators after it; empty when only the date was there.
fn strip_date<'a>(name: &'a str, date: &str) -> Option<&'a str> {
    // A bracketed tag taken out before the date leaves a space in front of it.
    let name = name.trim_start_matches(['_', '-', '.', ' ']);
    let head = name.get(..10)?;
    let same = head
        .chars()
        .zip(date.chars())
        .all(|(h, d)| h == d || (d == '-' && matches!(h, '_' | '.')));
    if !same {
        return None;
    }
    let rest = name[10..].trim_start_matches(['_', '-', '.', ' ']);
    // Only a whole date: "2026-10-281" is not one.
    let whole = name.len() == 10 || rest.len() < name.len() - 10;
    whole.then_some(rest)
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
    let small = img
        .resize_exact(8, 8, image::imageops::FilterType::Triangle)
        .to_luma8();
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

pub fn ensure_unique_destination(dest: &Path) -> Result<PathBuf, String> {
    if !dest.exists() {
        return Ok(dest.to_path_buf());
    }
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let stem = dest.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
    let ext = dest.extension().and_then(|e| e.to_str()).unwrap_or("");

    for i in 1..10000 {
        let candidate = if ext.is_empty() {
            parent.join(format!("{stem}_{i}"))
        } else {
            parent.join(format!("{stem}_{i}.{ext}"))
        };
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err(format!("No free name beside {}", dest.display()))
}

/// The rename plan of [`SmartRenameMode::ImageContent`] from the names the image model
/// gave. Every name went through [`vision::name_hint`] (no path parts, the original
/// extension, a length limit) and is checked again with `safe_child_path`. A name
/// taken on disk or earlier in the plan gets `_2`, `_3`, …. Nothing is ticked: the
/// user picks, because the model can make a name up. A row ticked before keeps its
/// tick while its proposal stays the same.
pub fn image_name_plan(
    entries: &[FileEntry],
    names: &HashMap<PathBuf, Result<String, String>>,
    previous: &[RenameProposal],
    lang: Language,
) -> Vec<RenameProposal> {
    let tr = |texts: [&'static str; 6]| I18n::new(lang).pick(texts).to_string();
    let mut taken = HashSet::new();
    let mut plan = Vec::new();
    for entry in entries
        .iter()
        .filter(|e| e.category != FileCategory::ParentDir)
    {
        let parent = entry.path.parent().unwrap_or_else(|| Path::new("."));
        let mut prop = RenameProposal {
            original_path: entry.path.clone(),
            original_name: entry.name.clone(),
            proposed_name: entry.name.clone(),
            proposed_path: entry.path.clone(),
            confidence: 0.0,
            reason: String::new(),
            selected: false,
            never_overwrite: true,
            prior_step_changed: false,
        };
        let answer =
            (!entry.is_dir && vision::is_image(&entry.path)).then(|| names.get(&entry.path));
        match answer {
            None => {
                prop.reason = tr([
                    "이미지가 아니어서 그대로 둡니다",
                    "Not an image; kept",
                    "画像ではないためそのままにします",
                    "不是图像，因此保持原样",
                    "No es una imagen; se conserva",
                    "Kein Bild; unverändert gelassen",
                ])
            }
            Some(None) => {
                prop.reason = tr([
                    "아직 추천을 받지 않았습니다",
                    "No suggestion asked for yet",
                    "まだ提案を受け取っていません",
                    "尚未获取建议",
                    "Aún no se ha pedido una sugerencia",
                    "Noch kein Vorschlag angefragt",
                ])
            }
            Some(Some(Err(e))) => prop.reason = format!("❌ {e}"),
            Some(Some(Ok(name))) if *name == entry.name => {
                prop.reason = tr([
                    "추천 이름이 지금 이름과 같습니다",
                    "The suggestion is the current name",
                    "提案された名前は今の名前と同じです",
                    "建议的名称与当前名称相同",
                    "La sugerencia es el nombre actual",
                    "Der Vorschlag ist der aktuelle Name",
                ])
            }
            Some(Some(Ok(name))) => match free_name(parent, name, &entry.path, &taken, lang) {
                Ok((name, path)) => {
                    prop.reason = tr([
                        "AI 추천 (확인 후 체크)",
                        "AI suggestion (tick to use)",
                        "AI の提案 (確認してからチェック)",
                        "AI 建议 (确认后勾选)",
                        "Sugerencia de IA (marcar para usar)",
                        "KI-Vorschlag (zum Übernehmen anhaken)",
                    ]);
                    prop.proposed_name = name;
                    prop.proposed_path = path;
                }
                Err(e) => prop.reason = format!("❌ {e}"),
            },
        }
        taken.insert(prop.proposed_name.to_lowercase());
        prop.selected = previous.iter().any(|p| {
            p.selected
                && p.original_path == prop.original_path
                && p.proposed_path == prop.proposed_path
        }) && prop.proposed_path != prop.original_path;
        plan.push(prop);
    }
    plan
}

/// `name` in `dir`, or `stem_2.ext`, `stem_3.ext`, … when it is taken on disk (by a
/// file other than `own`) or in `taken` (lowercase names of the plan so far).
fn free_name(
    dir: &Path,
    name: &str,
    own: &Path,
    taken: &HashSet<String>,
    lang: Language,
) -> Result<(String, PathBuf), String> {
    let stem = Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(name);
    let ext = Path::new(name).extension().and_then(|e| e.to_str());
    for n in 1..=99 {
        let candidate = match (n, ext) {
            (1, _) => name.to_string(),
            (_, Some(ext)) => format!("{stem}_{n}.{ext}"),
            (_, None) => format!("{stem}_{n}"),
        };
        let path = vision::proposed_path(dir, &candidate)?;
        let on_disk = path.exists() && path != own;
        if !on_disk && !taken.contains(&candidate.to_lowercase()) {
            return Ok((candidate, path));
        }
    }
    Err(I18n::new(lang)
        .pick([
            "같은 이름의 파일이 너무 많습니다",
            "Too many files with this name",
            "同じ名前のファイルが多すぎます",
            "同名文件太多",
            "Hay demasiados archivos con este nombre",
            "Zu viele Dateien mit diesem Namen",
        ])
        .to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_kind_rule_uses_the_translated_kind_name() {
        use crate::ai_runtime::BuiltInOrganizeTemplate;
        use crate::fs_engine::FileCategory;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("scan.pdf");
        std::fs::write(&path, b"%PDF").unwrap();
        let entry = crate::fs_engine::FileEntry::from_path(path).unwrap();
        let template = BuiltInOrganizeTemplate {
            id: "tpl_kind",
            name_ko: "분류",
            name_en: "Class",
            desc_ko: "",
            desc_en: "",
            folder_rules: vec![(
                "Docs",
                &[] as &'static [&'static str],
                Some(FileCategory::Pdf),
            )],
        };
        let (_folder, _score, reason) =
            template_rule_match(&template, &entry, Language::Korean).expect("kind rule");
        assert!(reason.contains("PDF 문서"), "{reason}");
        assert!(!reason.contains("Pdf"), "{reason}");
    }

    fn make_dir_link(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            match std::os::windows::fs::symlink_dir(target, link) {
                Ok(()) => true,
                Err(err) => {
                    eprintln!("directory symlink was not created: {err}");
                    false
                }
            }
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (target, link);
            false
        }
    }

    /// `mklink /J` needs no symlink privilege. Wine can report success and
    /// still leave no name; lstat failure is "not created", same as the other
    /// link tests.
    #[cfg(windows)]
    fn make_junction(link: &Path, target: &Path) -> bool {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .status();
        match status {
            Ok(status) if status.success() && fs::symlink_metadata(link).is_ok() => true,
            Ok(status) if status.success() => {
                crate::fs_safe::skip_link("skipped: junction lstat failed right after mklink");
                false
            }
            Ok(status) => {
                crate::fs_safe::skip_link(&format!("skipped: mklink /J exited {status}"));
                false
            }
            Err(err) => {
                crate::fs_safe::skip_link(&format!("skipped: mklink /J could not start: {err}"));
                false
            }
        }
    }

    fn assert_opened_as_link(path: &Path, what: &str) {
        assert!(
            last_component_is_link(path),
            "{what} was not treated as a link"
        );
        match open_last_component(path) {
            Ok(file) => {
                let meta = file
                    .metadata()
                    .unwrap_or_else(|err| panic!("{what} metadata: {err}"));
                assert!(
                    metadata_is_link(&meta),
                    "{what} was followed and opened as its target"
                );
            }
            Err(err) if nofollow_means_link(&err) => {}
            Err(err) => panic!("{what} did not open: {err}"),
        }
    }

    /// A plain directory must open. On Windows that only works with
    /// `FILE_FLAG_BACKUP_SEMANTICS`; without it a junction and a directory
    /// symlink fail the open and look like ordinary names. When this
    /// environment can create those links, they are reported as links and the
    /// target file is left alone.
    #[test]
    fn a_directory_junction_and_symlink_are_links() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("folder");
        let plain = dir.path().join("plain");
        fs::create_dir(&folder).unwrap();
        fs::create_dir(&plain).unwrap();
        fs::write(folder.join("note.txt"), b"keep").unwrap();
        let missing = dir.path().join("missing");

        let opened = open_last_component(&plain).unwrap_or_else(|err| {
            panic!("a directory did not open ({err}); a junction would be missed")
        });
        let meta = opened.metadata().unwrap();
        assert!(!metadata_is_link(&meta));
        assert!(!last_component_is_link(&plain));
        assert!(!last_component_is_link(&missing));
        assert_eq!(fs::read(folder.join("note.txt")).unwrap(), b"keep");

        let link = dir.path().join("dir-link");
        let created = make_dir_link(&folder, &link);
        if !created || fs::symlink_metadata(&link).is_err() {
            if created {
                crate::fs_safe::skip_link(
                    "skipped: directory symlink lstat failed right after create",
                );
            } else {
                crate::fs_safe::skip_link(
                    "skipped: this environment cannot create a directory symlink",
                );
            }
        } else {
            assert_opened_as_link(&link, "directory symlink");
            assert_eq!(fs::read(folder.join("note.txt")).unwrap(), b"keep");
        }

        #[cfg(windows)]
        {
            let junction = dir.path().join("junction");
            if !make_junction(&junction, &folder) {
                crate::fs_safe::skip_link("skipped: this environment cannot create a junction");
            } else {
                assert_opened_as_link(&junction, "junction");
                assert_eq!(fs::read(folder.join("note.txt")).unwrap(), b"keep");
            }
        }
    }

    #[test]
    fn image_names_belong_to_the_window_that_opened_the_tool() {
        let engine = Needle3Engine {
            origin: Some(9),
            modal_opener: Some(4),
            ..Default::default()
        };
        assert_eq!(engine.image_names_owner(), Some(4));
    }

    #[test]
    fn a_template_leaves_a_copy_or_move_decision() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.txt");
        let dst = dir.path().join("b.txt");
        fs::write(&src, b"same").unwrap();
        fs::write(&dst, b"same").unwrap();
        let mut copy = Needle3Engine::analyze_conflict(&src, &dst, true, Language::Korean);
        copy.tag = ConflictTag::CopyMove { queued_by: Some(1) };
        copy.chosen_decision = ConflictDecision::OverwriteWithSource;
        let mut scan = Needle3Engine::analyze_conflict(&src, &dst, false, Language::Korean);
        scan.chosen_decision = ConflictDecision::OverwriteWithSource;
        let mut engine = Needle3Engine {
            pending_conflicts: vec![copy, scan],
            ..Default::default()
        };
        engine.apply_conflict_template(0, Language::Korean);
        assert_eq!(
            engine.pending_conflicts[0].chosen_decision,
            ConflictDecision::OverwriteWithSource,
            "the template replaced the copy or move decision"
        );
        assert_eq!(
            engine.pending_conflicts[1].chosen_decision,
            ConflictDecision::Skip,
            "the template did not run on the scan row"
        );
    }

    #[test]
    fn rename_plan_targets_only_the_pinned_folder() {
        let root = tempfile::tempdir().unwrap();
        let a = root.path().join("a");
        let b = root.path().join("b");
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        fs::write(a.join("notes.txt"), b"a").unwrap();
        fs::write(b.join("notes.txt"), b"b").unwrap();
        // B is first. A pin that is ignored would follow this listing and
        // rename B, so the order cannot make the pin look like it worked.
        let entries = vec![
            FileEntry::from_path(b.join("notes.txt")).unwrap(),
            FileEntry::from_path(a.join("notes.txt")).unwrap(),
        ];
        let mut engine = Needle3Engine {
            rename_mode: SmartRenameMode::SnakeCase,
            ..Default::default()
        };
        engine.pin_plan_for_test(1, &a);
        engine.generate_rename_plan(&entries, Language::Korean);
        let names: Vec<_> = engine
            .rename_proposals
            .iter()
            .map(|row| row.original_path.clone())
            .collect();
        assert_eq!(names, vec![a.join("notes.txt")]);
        assert!(b.join("notes.txt").is_file());
    }

    /// A live pin refuses an open error that is not a missing name. NotFound
    /// still writes. The forced error stands in for a failure between the
    /// lstat and the open.
    #[test]
    fn a_pinned_open_error_other_than_not_found_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path();
        let src = folder.join("a.txt");
        let dest = folder.join("b.txt");
        fs::write(&src, b"new").unwrap();
        fs::write(&dest, b"old").unwrap();
        let mut item = Needle3Engine::analyze_conflict(&src, &dest, false, Language::Korean);
        item.chosen_decision = ConflictDecision::OverwriteWithSource;
        let mut engine = Needle3Engine::default();
        engine.pin_plan_for_test(1, folder);
        engine.pending_conflicts = vec![item];
        force_last_open_error(std::io::ErrorKind::PermissionDenied);
        let _ = engine.apply_conflict_resolutions(&I18n::new(crate::config::Language::Korean));
        assert_eq!(
            fs::read(&dest).unwrap(),
            b"old",
            "an unreadable open was overwritten"
        );
        assert!(
            engine.pending_conflicts.iter().all(|row| !row.through_link),
            "an open error was recorded as a link"
        );
        assert!(
            !engine.pending_conflicts.is_empty(),
            "an unreadable open was applied"
        );

        let mut item = Needle3Engine::analyze_conflict(&src, &dest, false, Language::Korean);
        item.chosen_decision = ConflictDecision::OverwriteWithSource;
        engine.pending_conflicts = vec![item];
        force_last_open_error(std::io::ErrorKind::NotFound);
        let _ = engine.apply_conflict_resolutions(&I18n::new(crate::config::Language::Korean));
        assert_eq!(
            fs::read(&dest).unwrap(),
            b"new",
            "a missing name was refused"
        );
    }

    /// `pin/sub/../file` is inside the pin once `..` is folded. Moving `sub`
    /// out of the pin after it was opened must not make `openat("..")` write
    /// the file that now sits beside `sub`. The outside file stays.
    #[test]
    fn a_directory_moved_before_parent_open_does_not_leave_the_pin() {
        thread_local! {
            static SLOT: std::cell::RefCell<Option<(std::path::PathBuf, std::path::PathBuf)>> =
                const { std::cell::RefCell::new(None) };
        }
        fn plant() {
            SLOT.with(|slot| {
                let (sub, outside) = slot.borrow().clone().expect("parent-open paths");
                fs::rename(&sub, outside.join("moved")).unwrap();
            });
        }
        let dir = tempfile::tempdir().unwrap();
        let pin = dir.path().join("pin");
        let sub = pin.join("sub");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir(&outside).unwrap();
        let src = pin.join("a.txt");
        let inside = pin.join("escaped.txt");
        let escaped = outside.join("escaped.txt");
        fs::write(&src, b"NEW").unwrap();
        fs::write(&inside, b"old").unwrap();
        fs::write(&escaped, b"safe").unwrap();
        let dest = sub.join("..").join("escaped.txt");
        let mut item = Needle3Engine::analyze_conflict(&src, &dest, false, Language::Korean);
        item.chosen_decision = ConflictDecision::OverwriteWithSource;
        let mut engine = Needle3Engine::default();
        engine.pin_plan_for_test(1, &pin);
        engine.pending_conflicts = vec![item];
        SLOT.with(|slot| slot.replace(Some((sub, outside))));
        crate::pinned_write::arm_before_parent_open(plant);
        let _ = engine.apply_conflict_resolutions(&I18n::new(crate::config::Language::Korean));
        assert_eq!(
            fs::read(&escaped).unwrap(),
            b"safe",
            "the copy followed .. out of the pin"
        );
        assert_eq!(
            fs::read(&inside).unwrap(),
            b"NEW",
            "the folded path inside the pin was not written"
        );
    }

    /// Two names of one file. Truncating the destination before the source is
    /// read would empty the only bytes and copy that emptiness back.
    #[test]
    fn a_hard_link_overwrite_keeps_the_only_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let pin = dir.path().join("pin");
        fs::create_dir(&pin).unwrap();
        let src = pin.join("a.txt");
        let dst = pin.join("b.txt");
        fs::write(&src, b"kept-bytes").unwrap();
        if fs::hard_link(&src, &dst).is_err() {
            crate::fs_safe::skip_link("skipped: hard links are not available");
            return;
        }
        let mut item = Needle3Engine::analyze_conflict(&src, &dst, false, Language::Korean);
        item.chosen_decision = ConflictDecision::OverwriteWithSource;
        let mut engine = Needle3Engine::default();
        engine.pin_plan_for_test(1, &pin);
        engine.pending_conflicts = vec![item];
        let _ = engine.apply_conflict_resolutions(&I18n::new(crate::config::Language::Korean));
        assert_eq!(
            fs::read(&dst).unwrap(),
            b"kept-bytes",
            "the hard link was emptied"
        );
        assert_eq!(
            fs::read(&src).unwrap(),
            b"kept-bytes",
            "the hard link was emptied"
        );
    }

    /// During resolve-for-me the pin folder is moved aside and its name is
    /// replaced with a link. The file outside that link stays as it was.
    #[test]
    #[cfg_attr(windows, ignore = "wine이 디렉터리 링크를 심은 뒤 상태를 읽지 못한다")]
    fn an_auto_resolve_does_not_follow_a_folder_swapped_for_a_link() {
        thread_local! {
            static SLOT: std::cell::RefCell<Option<(std::path::PathBuf, std::path::PathBuf)>> =
                const { std::cell::RefCell::new(None) };
        }
        fn plant() {
            SLOT.with(|slot| {
                let (sub, outside) = slot.borrow().clone().expect("swap paths");
                let moved = sub.with_file_name("sub-real");
                if fs::rename(&sub, &moved).is_err() {
                    return;
                }
                let linked = {
                    #[cfg(unix)]
                    {
                        std::os::unix::fs::symlink(&outside, &sub).is_ok()
                    }
                    #[cfg(windows)]
                    {
                        std::os::windows::fs::symlink_dir(&outside, &sub).is_ok()
                    }
                    #[cfg(not(any(unix, windows)))]
                    {
                        false
                    }
                };
                if !linked {
                    let _ = fs::rename(&moved, &sub);
                }
            });
        }
        let dir = tempfile::tempdir().unwrap();
        let pin = dir.path().join("pin");
        let sub = pin.join("sub");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir(&outside).unwrap();
        let src = pin.join("a.txt");
        let inside = sub.join("b.txt");
        let escaped = outside.join("b.txt");
        fs::write(&src, b"NEW").unwrap();
        fs::write(&inside, b"old").unwrap();
        fs::write(&escaped, b"safe").unwrap();
        set_mtime(&src, 1_800_000_000);
        set_mtime(&inside, 1_700_000_000);
        let item = Needle3Engine::analyze_conflict(&src, &inside, false, Language::Korean);
        let mut engine = Needle3Engine::default();
        engine.pin_plan_for_test(1, &pin);
        engine.pending_conflicts = vec![item];
        SLOT.with(|slot| slot.replace(Some((sub.clone(), outside))));
        crate::pinned_write::arm_pinned_write_gap(plant);
        let _ = engine.auto_resolve_conflicts(
            &I18n::new(crate::config::Language::Korean),
            ConflictCriterion::Modified,
        );
        let linked = fs::symlink_metadata(pin.join("sub"))
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(false);
        if !linked {
            crate::fs_safe::skip_link(
                "skipped: a directory symlink could not replace the pin folder",
            );
            return;
        }
        assert_eq!(
            fs::read(&escaped).unwrap(),
            b"safe",
            "the auto resolve followed the link"
        );
        assert_eq!(
            fs::read(pin.join("sub-real").join("b.txt")).unwrap(),
            b"old",
            "the folder that was moved out was changed"
        );
    }

    /// Undo of a pinned resolve must not write through a link planted on the
    /// folder after the resolve finished.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "wine이 되돌리기용 디렉터리 링크를 만든 뒤 상태를 읽지 못한다"
    )]
    fn an_auto_resolve_undo_does_not_follow_a_swapped_folder() {
        let dir = tempfile::tempdir().unwrap();
        let pin = dir.path().join("pin");
        let sub = pin.join("sub");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir(&outside).unwrap();
        let src = pin.join("a.txt");
        let inside = sub.join("b.txt");
        let escaped = outside.join("b.txt");
        fs::write(&src, b"NEW").unwrap();
        fs::write(&inside, b"old").unwrap();
        fs::write(&escaped, b"safe").unwrap();
        set_mtime(&src, 1_800_000_000);
        set_mtime(&inside, 1_700_000_000);
        let item = Needle3Engine::analyze_conflict(&src, &inside, false, Language::Korean);
        let mut engine = Needle3Engine::default();
        engine.pin_plan_for_test(1, &pin);
        engine.pending_conflicts = vec![item];
        let _ = engine.auto_resolve_conflicts(
            &I18n::new(crate::config::Language::Korean),
            ConflictCriterion::Modified,
        );
        // Wine rejects `FileRenameInfo` for a directory (error 87), so the
        // `.conflicts` folder is not created and the winner is not placed.
        // Linux `mkdirat` does create it. A skip here is not the proof.
        #[cfg(not(windows))]
        assert_eq!(
            fs::read(&inside).unwrap(),
            b"NEW",
            "the pinned resolve did not place the file"
        );
        #[cfg(windows)]
        if fs::read(&inside).ok().as_deref() != Some(&b"NEW"[..]) {
            crate::fs_safe::skip_environment(
                "skipped: the pin handle could not create the conflicts directory",
            );
            return;
        }
        let moved = pin.join("sub-real");
        fs::rename(&sub, &moved).unwrap();
        let linked = {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&outside, &sub).is_ok()
            }
            #[cfg(windows)]
            {
                std::os::windows::fs::symlink_dir(&outside, &sub).is_ok()
            }
            #[cfg(not(any(unix, windows)))]
            {
                false
            }
        };
        if !linked
            || !fs::symlink_metadata(&sub)
                .map(|meta| meta.file_type().is_symlink())
                .unwrap_or(false)
        {
            crate::fs_safe::skip_link(
                "skipped: a directory symlink could not replace the pin folder",
            );
            return;
        }
        // Same bytes as the file inside the pin. A no-op that rewrites the
        // outside file with those bytes would still pass a content check.
        fs::write(&escaped, b"NEW").unwrap();
        let outside_stamp = fs::symlink_metadata(&escaped).unwrap().modified().unwrap();
        let restored = engine.undo_last_conflict_auto(&I18n::new(crate::config::Language::Korean));
        let notice = engine.queued_notice_texts().join("\n");
        assert_eq!(restored, 0, "a refused undo was counted as restored");
        assert!(
            notice.contains("바뀌어서 건너뛴"),
            "the refused undo was not recorded: {notice}"
        );
        assert_eq!(
            fs::symlink_metadata(&escaped).unwrap().modified().unwrap(),
            outside_stamp,
            "the undo rewrote the file outside the pin"
        );
        assert_eq!(
            fs::read(moved.join("b.txt")).unwrap(),
            b"NEW",
            "the undo changed the folder that was moved out"
        );
    }

    /// A link found while applying is a refusal, not a failed copy.
    #[test]
    #[cfg_attr(windows, ignore = "wine에서 파일 심볼릭 링크를 만들지 못한다")]
    fn a_link_found_while_applying_is_a_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let pin = dir.path().join("pin");
        let src = pin.join("src");
        let dst = pin.join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(dst.join("note.txt"), b"stay").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("missing", src.join("note.txt")).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_file("missing", src.join("note.txt")).unwrap();
        let item = Needle3Engine::analyze_conflict(&src, &dst, false, Language::Korean);
        let mut engine = Needle3Engine::default();
        engine.pin_plan_for_test(1, &pin);
        engine.pending_conflicts = vec![item];
        let _ = engine.auto_resolve_conflicts(
            &I18n::new(crate::config::Language::Korean),
            ConflictCriterion::Modified,
        );
        let text = engine.queued_notice_texts().join("\n");
        assert!(
            text.contains("링크를 거친"),
            "the link was counted as a failed copy: {text}"
        );
        assert_eq!(fs::read(dst.join("note.txt")).unwrap(), b"stay");
        assert!(
            !engine.pending_conflicts.is_empty(),
            "the refused item was dropped"
        );
    }

    /// After the recheck, a link planted on an earlier component must not be
    /// followed. Copy and move both leave the file outside the pin alone.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "wine이 재검사 뒤에 심은 디렉터리 링크를 읽지 못한다"
    )]
    fn a_link_planted_after_recheck_does_not_leave_the_pin() {
        thread_local! {
            static PLANT: std::cell::RefCell<Option<(std::path::PathBuf, std::path::PathBuf)>> =
                const { std::cell::RefCell::new(None) };
        }
        fn plant() {
            PLANT.with(|slot| {
                let (sub, outside) = slot.borrow().clone().expect("plant paths");
                let real = sub.parent().unwrap().join("sub-real");
                fs::rename(&sub, &real).unwrap();
                assert!(
                    make_dir_link(&outside, &sub),
                    "the earlier component could not be replaced with a link"
                );
            });
        }
        for is_move in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let pin = dir.path().join("pin");
            let sub = pin.join("sub");
            let outside = dir.path().join("outside");
            fs::create_dir_all(&sub).unwrap();
            fs::create_dir(&outside).unwrap();
            let src = pin.join("a.txt");
            let dest = sub.join("b.txt");
            let escaped = outside.join("b.txt");
            fs::write(&src, b"new").unwrap();
            fs::write(&dest, b"old").unwrap();
            fs::write(&escaped, b"safe").unwrap();
            let probe = dir.path().join("probe-link");
            if !make_dir_link(&outside, &probe) {
                let _ = fs::rename(pin.join("sub-real"), &sub);
                crate::fs_safe::skip_link("skipped: a directory link could not be planted");
                return;
            }
            let visible = fs::symlink_metadata(&probe).is_ok_and(|meta| {
                meta.file_type().is_symlink() || {
                    #[cfg(windows)]
                    {
                        use std::os::windows::fs::MetadataExt;
                        (meta.file_attributes() & 0x400) != 0
                    }
                    #[cfg(not(windows))]
                    false
                }
            });
            let _ = fs::remove_file(&probe);
            if !visible {
                crate::fs_safe::skip_link("skipped: the planted directory link was not visible");
                return;
            }
            let mut item = Needle3Engine::analyze_conflict(&src, &dest, is_move, Language::Korean);
            item.chosen_decision = ConflictDecision::OverwriteWithSource;
            let mut engine = Needle3Engine::default();
            engine.pin_plan_for_test(1, &pin);
            engine.pending_conflicts = vec![item];
            PLANT.with(|slot| slot.replace(Some((sub.clone(), outside.clone()))));
            crate::pinned_write::arm_pinned_write_gap(plant);
            let _ = engine.apply_conflict_resolutions(&I18n::new(crate::config::Language::Korean));
            assert_eq!(
                fs::read(&escaped).unwrap(),
                b"safe",
                "the {} followed the link",
                if is_move { "move" } else { "copy" }
            );
            assert!(
                engine.pending_conflicts.iter().any(|row| row.through_link),
                "the planted link was not refused"
            );
            let real = pin.join("sub-real").join("b.txt");
            assert_eq!(fs::read(&real).unwrap(), b"old");
        }
    }

    #[test]
    fn execute_without_a_window_does_not_move_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("notes.txt");
        let dst = dir.path().join("notes-renamed.txt");
        fs::write(&src, b"bytes").unwrap();
        let mut engine = Needle3Engine {
            rename_proposals: vec![RenameProposal {
                original_path: src.clone(),
                original_name: "notes.txt".into(),
                proposed_name: "notes-renamed.txt".into(),
                proposed_path: dst.clone(),
                confidence: 1.0,
                reason: String::new(),
                selected: true,
                never_overwrite: false,
                prior_step_changed: false,
            }],
            ..Default::default()
        };
        assert_eq!(engine.execute_rename_plan(Language::Korean), 0);
        assert_eq!(fs::read(&src).unwrap(), b"bytes");
        assert!(!dst.exists());
        let text = engine.queued_notice_texts().join("\n");
        assert!(
            text.contains("옮기지 않았습니다"),
            "the refusal was not announced: {text}"
        );
    }

    fn folder(files: &[&str]) -> (tempfile::TempDir, Vec<FileEntry>) {
        let dir = tempfile::tempdir().unwrap();
        for f in files {
            fs::write(dir.path().join(f), b"x").unwrap();
        }
        let mut entries: Vec<FileEntry> = files
            .iter()
            .map(|f| FileEntry::from_path(dir.path().join(f)).unwrap())
            .collect();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        (dir, entries)
    }

    fn named(
        dir: &Path,
        pairs: &[(&str, Result<&str, &str>)],
    ) -> HashMap<PathBuf, Result<String, String>> {
        pairs
            .iter()
            .map(|(f, r)| {
                let r = r.map(str::to_string).map_err(str::to_string);
                (dir.join(f), r)
            })
            .collect()
    }

    #[test]
    fn only_images_with_a_name_get_one_and_nothing_is_ticked() {
        let (dir, entries) = folder(&["a.JPG", "b.png", "c.png", "notes.txt"]);
        let names = named(
            dir.path(),
            &[
                ("a.JPG", Ok("Sunset_over_the_sea.JPG")),
                ("b.png", Err("timed out")),
            ],
        );
        let plan = image_name_plan(&entries, &names, &[], Language::English);
        let rows: Vec<(&str, &str)> = plan
            .iter()
            .map(|p| (p.original_name.as_str(), p.proposed_name.as_str()))
            .collect();
        assert_eq!(
            rows,
            [
                ("a.JPG", "Sunset_over_the_sea.JPG"),
                ("b.png", "b.png"),
                ("c.png", "c.png"),
                ("notes.txt", "notes.txt"),
            ]
        );
        assert!(plan.iter().all(|p| !p.selected && p.never_overwrite));
        assert_eq!(plan[1].reason, "❌ timed out");
        assert_eq!(plan[3].reason, "Not an image; kept");
        let a = dunce::canonicalize(dir.path()).unwrap();
        assert_eq!(plan[0].proposed_path, a.join("Sunset_over_the_sea.JPG"));
    }

    #[test]
    fn a_taken_name_gets_a_number() {
        let (dir, entries) = folder(&["a.jpg", "b.jpg", "Cat.jpg"]);
        let names = named(
            dir.path(),
            &[("a.jpg", Ok("Cat.jpg")), ("b.jpg", Ok("Cat.jpg"))],
        );
        let plan = image_name_plan(&entries, &names, &[], Language::Korean);
        let proposed: Vec<&str> = plan.iter().map(|p| p.proposed_name.as_str()).collect();
        assert_eq!(proposed, ["Cat.jpg", "Cat_2.jpg", "Cat_3.jpg"]);
    }

    #[test]
    fn a_name_taken_by_a_file_outside_the_list_gets_a_number() {
        let (dir, mut entries) = folder(&["a.jpg", "Cat.jpg"]);
        entries.retain(|e| e.name == "a.jpg");
        let names = named(dir.path(), &[("a.jpg", Ok("Cat.jpg"))]);
        let plan = image_name_plan(&entries, &names, &[], Language::Korean);
        assert_eq!(plan[0].proposed_name, "Cat_2.jpg");
    }

    #[test]
    fn a_name_that_leaves_the_folder_is_refused() {
        let (dir, entries) = folder(&["a.jpg"]);
        let names = named(dir.path(), &[("a.jpg", Ok("../a2.jpg"))]);
        let plan = image_name_plan(&entries, &names, &[], Language::Korean);
        assert_eq!(plan[0].proposed_path, entries[0].path);
        assert!(plan[0].reason.starts_with("❌"), "{}", plan[0].reason);
    }

    #[test]
    fn a_tick_stays_while_the_proposal_stays() {
        let (dir, entries) = folder(&["a.jpg", "b.jpg"]);
        let names = named(
            dir.path(),
            &[("a.jpg", Ok("Dog.jpg")), ("b.jpg", Ok("Bus.jpg"))],
        );
        let mut plan = image_name_plan(&entries, &names, &[], Language::Korean);
        plan[0].selected = true;
        plan[1].selected = true;
        let names = named(
            dir.path(),
            &[("a.jpg", Ok("Dog.jpg")), ("b.jpg", Ok("Tram.jpg"))],
        );
        let again = image_name_plan(&entries, &names, &plan, Language::Korean);
        assert!(again[0].selected);
        assert!(!again[1].selected);
    }

    #[test]
    fn applying_skips_an_ai_name_taken_since_the_plan() {
        let (dir, entries) = folder(&["a.jpg", "b.jpg"]);
        let mut n3 = Needle3Engine {
            rename_mode: SmartRenameMode::ImageContent,
            ..Default::default()
        };
        n3.add_image_names(
            named(
                dir.path(),
                &[("a.jpg", Ok("Dog.jpg")), ("b.jpg", Ok("Bus.jpg"))],
            )
            .into_iter()
            .collect(),
        );
        n3.generate_rename_plan(&entries, Language::Korean);
        for p in &mut n3.rename_proposals {
            p.selected = true;
        }
        fs::write(dir.path().join("Bus.jpg"), b"someone else's").unwrap();
        n3.pin_plan_for_test(1, dir.path());
        assert_eq!(n3.execute_rename_plan(Language::Korean), 1);
        assert!(dir.path().join("Dog.jpg").exists());
        assert!(dir.path().join("b.jpg").exists());
        let kept = fs::read(dir.path().join("Bus.jpg")).unwrap();
        assert_eq!(kept, b"someone else's");
    }

    #[test]
    fn the_image_list_asks_for_the_missing_names_or_all_again() {
        let (dir, entries) = folder(&["a.jpg", "b.jpg", "c.txt"]);
        let mut n3 = Needle3Engine::default();
        assert_eq!(n3.images_to_name(&entries).len(), 2);
        n3.add_image_names(
            named(dir.path(), &[("a.jpg", Ok("Dog.jpg")), ("b.jpg", Err("x"))])
                .into_iter()
                .collect(),
        );
        assert_eq!(n3.images_to_name(&entries), [dir.path().join("b.jpg")]);
        n3.add_image_names(vec![(dir.path().join("b.jpg"), Ok("Bus.jpg".into()))]);
        assert_eq!(n3.images_to_name(&entries).len(), 2);
    }

    fn file(name: &str, modified_str: &str) -> FileEntry {
        let path = PathBuf::from(name);
        FileEntry {
            name: name.to_string(),
            extension: path
                .extension()
                .map(|e| e.to_string_lossy().into_owned())
                .unwrap_or_default(),
            category: FileCategory::from_path(&path, false),
            path,
            is_dir: false,
            is_hidden: false,
            is_readonly: false,
            size: 1,
            modified: None,
            modified_str: modified_str.to_string(),
        }
    }

    fn rename(name: &str, modified_str: &str, mode: SmartRenameMode) -> String {
        rename_with(name, modified_str, mode, "", "")
    }

    fn rename_with(
        name: &str,
        modified_str: &str,
        mode: SmartRenameMode,
        find: &str,
        replace: &str,
    ) -> String {
        let entry = file(name, modified_str);
        compute_needle3_smart_name(&entry, 0, mode, "", find, replace, Language::English).0
    }

    const DATED: [SmartRenameMode; 2] = [
        SmartRenameMode::DatePrefixedClean,
        SmartRenameMode::DateTaggedClean,
    ];

    #[test]
    fn the_issue_name_stays_as_it_is_when_applied_again() {
        let name = "2026-10-28_[Report]_report.pdf";
        let again = rename(name, "2026-10-28 09:00", SmartRenameMode::DateTaggedClean);
        assert_eq!(again, name);
    }

    #[test]
    fn applying_a_date_mode_again_and_again_adds_nothing() {
        for mode in DATED {
            let first = rename("Quarterly report.pdf", "2026-10-28 09:00", mode);
            let mut name = first.clone();
            for _ in 0..3 {
                name = rename(&name, "2026-10-28 09:00", mode);
                assert_eq!(name, first, "{mode:?}");
            }
            assert_eq!(name.matches("2026-10-28").count(), 1, "{name}");
            assert!(name.ends_with(".pdf"), "{name}");
        }
        assert_eq!(
            rename("Quarterly report.pdf", "2026-10-28 09:00", DATED[0]),
            "2026-10-28_Quarterly_report.pdf"
        );
        assert_eq!(
            rename("Quarterly report.pdf", "2026-10-28 09:00", DATED[1]),
            "2026-10-28_[Report]_Quarterly_report.pdf"
        );
    }

    #[test]
    fn a_name_that_already_starts_with_a_date_is_skipped() {
        for mode in DATED {
            for name in [
                "2026_10_28_notes.txt",
                "2026.10.28 notes.txt",
                "2025-01-05_notes.txt",
                "2026-10-28.txt",
                "2024-02-29_leap.txt",
                "Copy of 2025-01-05_notes.txt",
                "2025-01-05 notes (1).txt",
                "2025-01-05_notes - 복사본.txt",
            ] {
                let entry = file(name, "2026-10-28 09:00");
                let (renamed, _, why) =
                    compute_needle3_smart_name(&entry, 0, mode, "", "", "", Language::Korean);
                assert_eq!(renamed, name, "{mode:?}");
                assert!(why.contains("날짜"), "{why}");
            }
        }
    }

    /// A date behind bracketed tags is a date the name already has: skipped like
    /// an untagged one, whatever date it is (히나타, PR #35).
    #[test]
    fn a_tag_in_front_of_the_date_does_not_double_it() {
        for mode in DATED {
            for name in [
                "[1080p] 2026-10-28 clip.mp4",
                "[1080p]_2026-10-28_clip.mp4",
                "[1080p][x264] 2026-10-28 clip.mp4",
                "[1080p] 2025-01-05 clip.mp4",
                "Copy of [a] 2025-01-05 clip.mp4",
            ] {
                assert_eq!(rename(name, "2026-10-28 09:00", mode), name);
            }
        }
        // A tag with no date behind it still gets one, and its own date is not
        // doubled when a find and replace writes it after a tag.
        let tagged = rename("[1080p] clip.mp4", "2026-10-28 09:00", DATED[0]);
        assert_eq!(tagged, "2026-10-28_clip.mp4");
        assert_eq!(
            rename_with(
                "[a] x.mp4",
                "2026-10-28 09:00",
                DATED[0],
                "x",
                "2026-10-28 clip"
            ),
            "2026-10-28_clip.mp4"
        );
        // Not a real date behind the tag: not skipped.
        assert_eq!(
            rename("[a] 2026-99-99 clip.mp4", "2026-10-28 09:00", DATED[0]),
            "2026-10-28_2026_99_99_clip.mp4"
        );
    }

    /// A date in brackets of its own at the start is the name's date: skipped like
    /// one without brackets (히나타, PR #36).
    #[test]
    fn a_bracketed_date_at_the_start_is_kept() {
        let at = "2026-10-28 09:00";
        for mode in DATED {
            for name in [
                "[2025-01-05] meeting.mp4",
                "[ 2025-01-05 ]meeting.mp4",
                "[2025.01.05]_meeting.mp4",
                "[a][2025-01-05] meeting.mp4",
                "Copy of [2025-01-05] meeting.mp4",
                "[2025-01-05].mp4",
                // A ten-letter tag in front of the date is still only a tag.
                "[1080p_x264] 2025-01-05 meeting.mp4",
            ] {
                assert_eq!(rename(name, at, mode), name, "{mode:?}");
            }
            // Not a date of its own in the brackets, or not a real one: a tag.
            assert_eq!(
                rename("[2025-01-05x] meeting.mp4", at, DATED[0]),
                "2026-10-28_meeting.mp4"
            );
            assert_eq!(
                rename("[2025-13-05] meeting.mp4", at, DATED[0]),
                "2026-10-28_meeting.mp4"
            );
            assert_eq!(
                rename("[2025-01.05] meeting.mp4", at, DATED[0]),
                "2026-10-28_meeting.mp4"
            );
            // A bracketed date later on is not where the name starts.
            assert_eq!(
                rename("meeting [2025-01-05].mp4", at, DATED[0]),
                "2026-10-28_meeting.mp4"
            );
        }
        // Other modes clean it as before.
        assert_eq!(
            rename("[2025-01-05] meeting.mp4", at, SmartRenameMode::AutoClean),
            "meeting.mp4"
        );
    }

    /// A tag taken out between two words leaves them apart (히나타, PR #36).
    #[test]
    fn a_tag_between_words_keeps_them_apart() {
        let at = "2026-10-28 09:00";
        let name = "clip[1080p]final.mp4";
        assert_eq!(
            rename(name, at, SmartRenameMode::AutoClean),
            "clip_final.mp4"
        );
        assert_eq!(rename(name, at, DATED[0]), "2026-10-28_clip_final.mp4");
        assert_eq!(
            rename("a[x]b.mp4", at, SmartRenameMode::AutoClean),
            "a_b.mp4"
        );
    }

    /// Only a date left once the tags are gone: the date, not a doubled one
    /// (히나타, PR #35).
    #[test]
    fn a_date_alone_behind_a_tag_is_the_whole_name() {
        for mode in DATED {
            // Skipped since the tag is not in the way of seeing the date.
            assert_eq!(
                rename("[a] 2026-10-28.mp4", "2026-10-28 09:00", mode),
                "[a] 2026-10-28.mp4"
            );
            // A find and replace can leave only the date too.
            assert_eq!(
                rename_with(
                    "[a] clip.mp4",
                    "2026-10-28 09:00",
                    mode,
                    "clip",
                    "2026-10-28"
                ),
                "2026-10-28.mp4"
            );
            assert_eq!(
                rename("2026-10-28.mp4", "2026-10-28 09:00", mode),
                "2026-10-28.mp4"
            );
        }
        // Another date left alone by a find and replace is a name like any other.
        assert_eq!(
            rename_with("[a] x.mp4", "2026-10-28 09:00", DATED[0], "x", "2025-01-05"),
            "2026-10-28_2025_01_05.mp4"
        );
    }

    #[test]
    fn copy_markers_go_before_the_date_is_put_in_front() {
        for name in ["Copy of notes.txt", "notes (1).txt", "notes - 복사본.txt"] {
            let renamed = rename(name, "2026-10-28 09:00", DATED[0]);
            assert_eq!(renamed, "2026-10-28_notes.txt", "{name}");
            assert_eq!(rename(&renamed, "2026-10-28 09:00", DATED[0]), renamed);
        }
    }

    #[test]
    fn what_only_looks_like_a_date_still_gets_one() {
        for (name, renamed) in [
            ("2026-10-281_notes.txt", "2026-10-28_2026_10_281_notes.txt"),
            ("2_26-10-28_x.txt", "2026-10-28_2_26_10_28_x.txt"),
            ("20261028_x.txt", "2026-10-28_20261028_x.txt"),
            ("2026-99-99_x.txt", "2026-10-28_2026_99_99_x.txt"),
            ("2026-02-30_x.txt", "2026-10-28_2026_02_30_x.txt"),
        ] {
            assert_eq!(rename(name, "2026-10-28 09:00", DATED[0]), renamed);
        }
        // Mixed separators are not skipped; the file's own date is not doubled.
        let mixed = rename("2026-10_28_x.txt", "2026-10-28 09:00", DATED[0]);
        assert_eq!(mixed, "2026-10-28_x.txt");
        let other = rename("2025-01_05_x.txt", "2026-10-28 09:00", DATED[0]);
        assert_eq!(other, "2026-10-28_2025_01_05_x.txt");
    }

    #[test]
    fn a_modified_date_that_is_not_ascii_gives_no_date_and_no_panic() {
        for modified in ["２０２６-10-28 09:00", "2026-１0-28", "202६-10-28"] {
            assert_eq!(rename("notes.txt", modified, DATED[0]), "notes.txt");
            let entry = file("notes.txt", modified);
            let strategy = OrganizeStrategy::ByModifiedYearMonth;
            let (folder, _, _) = classify_single_file(&entry, strategy, Language::Korean);
            assert!(!folder.is_empty(), "{modified}");
        }
        let entry = file("notes.txt", "２０２６-10-28 09:00");
        let by_month = OrganizeStrategy::ByModifiedYearMonth;
        assert_eq!(
            classify_single_file(&entry, by_month, Language::Korean).0,
            "Unknown_Date"
        );
    }

    #[test]
    fn renaming_with_a_date_keeps_the_file_times() {
        use std::time::{Duration, SystemTime};
        let (dir, _) = folder(&["Quarterly report.pdf"]);
        let path = dir.path().join("Quarterly report.pdf");
        let then = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(then)
            .unwrap();
        let before = fs::metadata(&path).unwrap();
        let entries = vec![FileEntry::from_path(path.clone()).unwrap()];
        let mut n3 = Needle3Engine {
            rename_mode: SmartRenameMode::DatePrefixedClean,
            ..Default::default()
        };
        n3.generate_rename_plan(&entries, Language::Korean);
        let to = n3.rename_proposals[0].proposed_path.clone();
        assert_ne!(to, path);
        n3.pin_plan_for_test(1, dir.path());
        assert_eq!(n3.execute_rename_plan(Language::Korean), 1);
        let after = fs::metadata(&to).unwrap();
        assert_eq!(after.modified().unwrap(), then);
        // Not every file system keeps a birth time; where it does, it stays.
        if let (Ok(born), Ok(still)) = (before.created(), after.created()) {
            assert_eq!(still, born);
        }
        assert!(!path.exists());
    }

    #[test]
    fn no_made_up_date_without_a_real_one() {
        for modified in ["", "unknown", "2026/10/28 09:00", "날짜"] {
            let renamed = rename("notes.txt", modified, DATED[0]);
            assert_eq!(renamed, "notes.txt", "{modified:?}");
            let tagged = rename("report.pdf", modified, DATED[1]);
            assert_eq!(tagged, "[Report]_report.pdf", "{modified:?}");
        }
    }

    #[test]
    fn find_and_replace_still_runs_first() {
        let renamed = rename_with(
            "draft notes.txt",
            "2026-10-28 09:00",
            DATED[0],
            "draft",
            "2026-10-28",
        );
        assert_eq!(renamed, "2026-10-28_notes.txt");
        // A name that already has a date is skipped, find and replace too.
        let kept = rename_with("2026-10-28_x.txt", "2026-10-28 09:00", DATED[0], "x", "y");
        assert_eq!(kept, "2026-10-28_x.txt");
    }

    #[test]
    fn other_modes_leave_a_leading_date_alone() {
        let renamed = rename(
            "2026-10-28_notes.txt",
            "2026-10-28 09:00",
            SmartRenameMode::SemanticTaggedClean,
        );
        assert_eq!(renamed, "[File]_2026_10_28_notes.txt");
    }

    fn step(mode: SmartRenameMode, prefix: &str, find: &str, replace: &str) -> RenameStep {
        RenameStep {
            mode,
            prefix: prefix.to_string(),
            find: find.to_string(),
            replace: replace.to_string(),
        }
    }

    /// One folded step matches today's single pass. Zero steps keep the disk name.
    /// A prior stacked step cannot exist in that range, so the fold flag stays off.
    #[test]
    fn one_step_fold_matches_the_single_pass_rename() {
        let samples = [
            (
                "Quarterly report.pdf",
                "2026-10-28 09:00",
                SmartRenameMode::DatePrefixedClean,
                "",
                "",
                "",
            ),
            (
                "notes_2026.txt",
                "2026-10-28 09:00",
                SmartRenameMode::AutoClean,
                "",
                "2026",
                "1999-2026",
            ),
            (
                "My File (1).txt",
                "-",
                SmartRenameMode::SnakeCase,
                "pre_",
                "",
                "",
            ),
        ];
        for (name, modified, mode, prefix, find, replace) in samples {
            let entry = file(name, modified);
            let one = step(mode, prefix, find, replace);
            let folded =
                fold_rename_steps(&entry, 3, std::slice::from_ref(&one), Language::English);
            let direct = compute_needle3_smart_name(
                &entry,
                3,
                mode,
                prefix,
                find,
                replace,
                Language::English,
            );
            assert_eq!(folded.name, direct.0, "{name} {mode:?}");
            assert_eq!(folded.confidence, direct.1, "{name}");
            assert_eq!(folded.reason, direct.2, "{name}");
            assert!(
                !folded.prior_step_changed,
                "one step is not a prior step ({name})"
            );
        }
        let entry = file("notes.txt", "2026-10-28 09:00");
        let none = fold_rename_steps(&entry, 1, &[], Language::English);
        assert_eq!(none.name, entry.name);
        assert!(!none.prior_step_changed);
    }

    /// A stored list is what the plan folds; the bar is not an extra pass.
    /// One stored step replaces the bar instead of running after it.
    #[test]
    fn a_stored_step_is_folded_instead_of_the_bar() {
        let (dir, entries) = folder(&["notes_2026.txt"]);
        let mut n3 = Needle3Engine {
            rename_mode: SmartRenameMode::AutoClean,
            rename_custom_find: "nope".into(),
            rename_custom_replace: "zz".into(),
            ..Default::default()
        };
        n3.rename_steps = vec![step(SmartRenameMode::AutoClean, "", "2026", "1999")];
        n3.generate_rename_plan(&entries, Language::English);
        assert_eq!(
            proposal(&n3, "notes_2026.txt").proposed_name,
            "notes_1999.txt"
        );
        assert!(!proposal(&n3, "notes_2026.txt").prior_step_changed);
        assert!(dir.path().join("notes_2026.txt").is_file());
        assert!(!dir.path().join("notes_1999.txt").exists());
    }

    /// Two files that fold to one name get a single suffix after the fold.
    /// Confirm then moves both, and neither file's bytes are replaced: the first
    /// row's target is still the second row's source until that source moves aside.
    #[test]
    fn collision_suffix_is_applied_once_after_the_fold() {
        let (dir, _) = folder(&["Copy of notes.txt", "notes.txt"]);
        let copy = dir.path().join("Copy of notes.txt");
        let notes = dir.path().join("notes.txt");
        fs::write(&copy, b"COPY").unwrap();
        fs::write(&notes, b"ORIG").unwrap();
        let entries = vec![
            FileEntry::from_path(copy.clone()).unwrap(),
            FileEntry::from_path(notes.clone()).unwrap(),
        ];
        let mut n3 = Needle3Engine {
            rename_mode: SmartRenameMode::AutoClean,
            ..Default::default()
        };
        n3.generate_rename_plan(&entries, Language::English);
        let names: Vec<&str> = n3
            .rename_proposals
            .iter()
            .map(|p| p.proposed_name.as_str())
            .collect();
        assert_eq!(names, ["notes.txt", "notes_2.txt"]);
        assert!(n3.rename_proposals.iter().all(|p| !p.prior_step_changed));
        assert_eq!(fs::read(&copy).unwrap(), b"COPY");
        assert_eq!(fs::read(&notes).unwrap(), b"ORIG");

        n3.pin_plan_for_test(1, dir.path());
        n3.arm_rename_apply();
        assert_eq!(n3.confirm_rename_apply(Language::English), 2);
        let notes_2 = dir.path().join("notes_2.txt");
        assert_eq!(fs::read(&notes).unwrap(), b"COPY");
        assert_eq!(fs::read(&notes_2).unwrap(), b"ORIG");
        assert!(!copy.exists());
        assert!(dir.path().read_dir().unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains("aifm-rename")));

        assert_eq!(n3.undo_last_rename(Language::English), 2);
        assert_eq!(fs::read(&copy).unwrap(), b"COPY");
        assert_eq!(fs::read(&notes).unwrap(), b"ORIG");
        assert!(!notes_2.exists());
    }

    /// A swap is a cycle: parking both files is what keeps each byte string.
    #[test]
    fn swapping_two_names_keeps_both_byte_strings() {
        let (dir, _) = folder(&["a.txt", "b.txt"]);
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        fs::write(&a, b"AAA").unwrap();
        fs::write(&b, b"BBB").unwrap();
        let mut n3 = Needle3Engine {
            rename_proposals: vec![planned_rename(&a, &b), planned_rename(&b, &a)],
            ..Default::default()
        };
        n3.pin_plan_for_test(1, dir.path());
        n3.arm_rename_apply();
        assert_eq!(n3.confirm_rename_apply(Language::English), 2);
        assert_eq!(fs::read(&a).unwrap(), b"BBB");
        assert_eq!(fs::read(&b).unwrap(), b"AAA");
        assert_eq!(n3.undo_last_rename(Language::English), 2);
        assert_eq!(fs::read(&a).unwrap(), b"AAA");
        assert_eq!(fs::read(&b).unwrap(), b"BBB");
    }

    /// A target occupied by a file this batch does not move is not replaced,
    /// and the row stays in the preview.
    #[test]
    fn an_occupied_target_outside_the_batch_is_not_replaced() {
        let (dir, _) = folder(&["notes.txt", "taken.txt"]);
        let notes = dir.path().join("notes.txt");
        let taken = dir.path().join("taken.txt");
        fs::write(&notes, b"ORIG").unwrap();
        fs::write(&taken, b"OTHER").unwrap();
        let mut n3 = Needle3Engine {
            rename_proposals: vec![planned_rename(&notes, &taken)],
            ..Default::default()
        };
        n3.pin_plan_for_test(1, dir.path());
        n3.arm_rename_apply();
        assert_eq!(n3.confirm_rename_apply(Language::English), 0);
        assert_eq!(fs::read(&notes).unwrap(), b"ORIG");
        assert_eq!(fs::read(&taken).unwrap(), b"OTHER");
        assert_eq!(n3.rename_proposals.len(), 1);
        assert_eq!(n3.rename_proposals[0].original_name, "notes.txt");
        let status = n3.status_line().unwrap().to_string();
        assert!(status.contains("taken.txt"), "{status}");
        assert!(status.contains("notes.txt"), "{status}");
    }

    /// One row can land while another stays, and the preview keeps only the failure.
    #[test]
    fn a_free_rename_lands_when_another_target_is_taken() {
        let (dir, _) = folder(&["a.txt", "b.txt", "taken.txt"]);
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        let taken = dir.path().join("taken.txt");
        let a2 = dir.path().join("a2.txt");
        fs::write(&a, b"AAA").unwrap();
        fs::write(&b, b"BBB").unwrap();
        fs::write(&taken, b"OTHER").unwrap();
        let mut n3 = Needle3Engine {
            rename_proposals: vec![planned_rename(&a, &a2), planned_rename(&b, &taken)],
            ..Default::default()
        };
        n3.pin_plan_for_test(1, dir.path());
        n3.arm_rename_apply();
        assert_eq!(n3.confirm_rename_apply(Language::English), 1);
        assert_eq!(fs::read(&a2).unwrap(), b"AAA");
        assert!(!a.exists());
        assert_eq!(fs::read(&b).unwrap(), b"BBB");
        assert_eq!(fs::read(&taken).unwrap(), b"OTHER");
        assert_eq!(n3.rename_proposals.len(), 1);
        assert_eq!(n3.rename_proposals[0].original_name, "b.txt");
        let status = n3.status_line().unwrap().to_string();
        assert!(status.contains("taken.txt"), "{status}");
        assert!(status.contains('1'), "{status}");
    }

    fn proposal<'a>(n3: &'a Needle3Engine, name: &str) -> &'a RenameProposal {
        n3.rename_proposals
            .iter()
            .find(|p| p.original_name == name)
            .unwrap_or_else(|| panic!("no row for {name}"))
    }

    fn planned_rename(from: &Path, to: &Path) -> RenameProposal {
        RenameProposal {
            original_path: from.to_path_buf(),
            original_name: from.file_name().unwrap().to_string_lossy().into_owned(),
            proposed_name: to.file_name().unwrap().to_string_lossy().into_owned(),
            proposed_path: to.to_path_buf(),
            confidence: 1.0,
            reason: String::new(),
            selected: true,
            never_overwrite: false,
            prior_step_changed: false,
        }
    }

    /// Find/replace preview is name-now → name-next, disk stays until confirm,
    /// and a second confirm still rewrites an already changed name.
    #[test]
    fn find_replace_preview_waits_for_confirm_and_reapplies() {
        let (dir, entries) = folder(&["notes_2026.txt", "other.txt"]);
        let mut n3 = Needle3Engine {
            rename_mode: SmartRenameMode::AutoClean,
            rename_custom_find: "2026".into(),
            rename_custom_replace: "1999-2026".into(),
            ..Default::default()
        };
        n3.generate_rename_plan(&entries, Language::Korean);

        let planned = {
            let notes = proposal(&n3, "notes_2026.txt");
            assert_eq!(notes.original_name, "notes_2026.txt");
            assert_eq!(notes.proposed_name, "notes_1999_2026.txt");
            assert_ne!(notes.original_path, notes.proposed_path);
            assert!(!notes.prior_step_changed);
            assert!(!notes.proposed_path.exists());
            notes.proposed_name.clone()
        };
        assert!(!proposal(&n3, "other.txt").prior_step_changed);

        let disk = dir.path().join("notes_2026.txt");
        assert_eq!(fs::read(&disk).unwrap(), b"x");

        n3.pin_plan_for_test(1, dir.path());
        n3.arm_rename_apply();
        assert_eq!(fs::read(&disk).unwrap(), b"x");
        assert!(!dir.path().join("notes_1999_2026.txt").exists());
        n3.cancel_rename_apply();
        assert_eq!(fs::read(&disk).unwrap(), b"x");
        assert_eq!(proposal(&n3, "notes_2026.txt").proposed_name, planned);
        assert_eq!(n3.confirm_rename_apply(Language::Korean), 0);
        assert_eq!(fs::read(&disk).unwrap(), b"x");

        // Regenerating the preview is not a confirm.
        n3.pin_plan_for_test(1, dir.path());
        n3.arm_rename_apply();
        n3.generate_rename_plan(&entries, Language::Korean);
        assert_eq!(n3.confirm_rename_apply(Language::Korean), 0);
        assert_eq!(fs::read(&disk).unwrap(), b"x");
        assert_eq!(proposal(&n3, "notes_2026.txt").proposed_name, planned);

        n3.pin_plan_for_test(1, dir.path());
        n3.arm_rename_apply();
        assert_eq!(n3.confirm_rename_apply(Language::Korean), 1);
        let once = dir.path().join("notes_1999_2026.txt");
        assert_eq!(fs::read(&once).unwrap(), b"x");
        assert!(!disk.exists());
        assert!(dir.path().join("other.txt").is_file());

        let again_entries = vec![
            FileEntry::from_path(once.clone()).unwrap(),
            FileEntry::from_path(dir.path().join("other.txt")).unwrap(),
        ];
        n3.generate_rename_plan(&again_entries, Language::Korean);
        {
            let notes = proposal(&n3, "notes_1999_2026.txt");
            assert!(notes.prior_step_changed);
            assert_eq!(notes.original_name, "notes_1999_2026.txt");
            assert_eq!(notes.proposed_name, "notes_1999_1999_2026.txt");
        }
        assert!(!proposal(&n3, "other.txt").prior_step_changed);
        assert!(once.is_file());
        assert!(!dir.path().join("notes_1999_1999_2026.txt").exists());

        n3.pin_plan_for_test(1, dir.path());
        n3.arm_rename_apply();
        assert!(once.is_file());
        assert_eq!(n3.confirm_rename_apply(Language::Korean), 1);
        let twice = dir.path().join("notes_1999_1999_2026.txt");
        assert_eq!(fs::read(&twice).unwrap(), b"x");
        assert!(!once.exists());
    }

    /// Undo puts the bytes back and the session still remembers the Apply.
    #[test]
    fn a_session_apply_stays_marked_after_undo() {
        let (dir, entries) = folder(&["notes_2026.txt"]);
        let mut n3 = Needle3Engine {
            rename_mode: SmartRenameMode::AutoClean,
            rename_custom_find: "2026".into(),
            rename_custom_replace: "1999".into(),
            ..Default::default()
        };
        n3.generate_rename_plan(&entries, Language::English);
        assert!(!proposal(&n3, "notes_2026.txt").prior_step_changed);
        n3.pin_plan_for_test(1, dir.path());
        n3.arm_rename_apply();
        assert_eq!(n3.confirm_rename_apply(Language::English), 1);
        assert_eq!(n3.undo_last_rename(Language::English), 1);
        assert!(dir.path().join("notes_2026.txt").is_file());
        assert!(!dir.path().join("notes_1999.txt").exists());
        n3.generate_rename_plan(&entries, Language::English);
        assert!(proposal(&n3, "notes_2026.txt").prior_step_changed);
        assert_eq!(
            proposal(&n3, "notes_2026.txt").proposed_name,
            "notes_1999.txt"
        );
        assert!(dir.path().join("notes_2026.txt").is_file());
    }

    /// Two stacked steps: the flag is about the name entering the last step,
    /// which a one-step fold cannot set. PR-4b reads this same flag.
    #[test]
    fn two_step_fold_sets_prior_flag_when_an_earlier_step_changes_the_name() {
        let entry = file("notes_2026.txt", "2026-10-28 09:00");
        let changed_first = [
            step(SmartRenameMode::AutoClean, "", "2026", "1999"),
            step(SmartRenameMode::AutoClean, "", "notes", "memo"),
        ];
        let folded = fold_rename_steps(&entry, 1, &changed_first, Language::English);
        assert_eq!(folded.name, "memo_1999.txt");
        assert!(folded.prior_step_changed);

        let unchanged_first = [
            step(SmartRenameMode::AutoClean, "", "zzzz", "qqqq"),
            step(SmartRenameMode::AutoClean, "", "notes", "memo"),
        ];
        let folded = fold_rename_steps(&entry, 1, &unchanged_first, Language::English);
        assert_eq!(folded.name, "memo_2026.txt");
        assert!(
            !folded.prior_step_changed,
            "a first step that leaves the disk name is not a prior change"
        );
    }

    /// Image-content rows go through `stamp_session_priors`, not the step fold.
    #[test]
    fn an_image_plan_marks_a_file_renamed_earlier_this_session() {
        let (dir, entries) = folder(&["shot_2026.jpg", "other.jpg"]);
        let mut n3 = Needle3Engine {
            rename_mode: SmartRenameMode::AutoClean,
            rename_custom_find: "2026".into(),
            rename_custom_replace: "1999".into(),
            ..Default::default()
        };
        n3.generate_rename_plan(&entries, Language::English);
        n3.pin_plan_for_test(1, dir.path());
        n3.arm_rename_apply();
        assert_eq!(n3.confirm_rename_apply(Language::English), 1);
        let renamed = dir.path().join("shot_1999.jpg");
        let other = dir.path().join("other.jpg");
        assert!(renamed.is_file());
        let again = vec![
            FileEntry::from_path(renamed).unwrap(),
            FileEntry::from_path(other).unwrap(),
        ];
        n3.rename_mode = SmartRenameMode::ImageContent;
        n3.generate_rename_plan(&again, Language::English);
        assert!(proposal(&n3, "shot_1999.jpg").prior_step_changed);
        assert!(!proposal(&n3, "other.jpg").prior_step_changed);
    }

    #[test]
    fn session_mark_matches_paths_the_way_the_platform_does() {
        let mut n3 = Needle3Engine::default();
        let kept = PathBuf::from("/tmp/Notes.TXT");
        n3.note_session_rename(Path::new("/tmp/old.txt"), &kept);
        assert!(n3.session_has(&kept));
        assert!(!n3.session_has(Path::new("/tmp/old.txt")));
        let other_case = PathBuf::from("/tmp/notes.txt");
        #[cfg(windows)]
        assert!(n3.session_has(&other_case));
        #[cfg(not(windows))]
        assert!(!n3.session_has(&other_case));
    }

    fn names_on_disk(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert!(
            names.iter().all(|n| !n.contains("aifm-rename")),
            "a rename parked a temp name: {names:?}"
        );
        names
    }

    /// Hand trace, not a second call to the folder under test:
    /// SnakeCase("My Report (1).pdf") = my_report.pdf
    /// (noise "(1)" drops, words lowercased and joined with `_`).
    /// AutoClean find "report"→"report_final" prefix "v2_" = v2_my_report_final.pdf.
    /// KebabCase of that = v2-my-report-final.pdf.
    ///
    /// A fold that keeps only the first step yields my_report.pdf. The last
    /// step alone on the disk name yields my-report.pdf. Calling
    /// `execute_rename_plan` from add would move the file or push undo.
    #[test]
    fn three_stacked_steps_match_hand_computed_names_and_leave_the_disk() {
        let (dir, entries) = folder(&["My Report (1).pdf"]);
        let disk = dir.path().join("My Report (1).pdf");
        let mut n3 = Needle3Engine {
            rename_mode: SmartRenameMode::SnakeCase,
            ..Default::default()
        };
        assert!(n3.add_rename_step(&entries, Language::English));
        assert_eq!(
            proposal(&n3, "My Report (1).pdf").proposed_name,
            "my_report.pdf"
        );
        assert!(!proposal(&n3, "My Report (1).pdf").prior_step_changed);
        assert_eq!(names_on_disk(dir.path()), ["My Report (1).pdf"]);
        assert!(n3.rename_undo_stack.is_empty());
        assert!(!n3.rename_apply_armed);

        n3.rename_mode = SmartRenameMode::AutoClean;
        n3.rename_custom_prefix = "v2_".into();
        n3.rename_custom_find = "report".into();
        n3.rename_custom_replace = "report_final".into();
        assert!(n3.add_rename_step(&entries, Language::English));
        assert_eq!(
            proposal(&n3, "My Report (1).pdf").proposed_name,
            "v2_my_report_final.pdf"
        );
        assert!(proposal(&n3, "My Report (1).pdf").prior_step_changed);
        assert_eq!(
            proposal(&n3, "My Report (1).pdf").original_name,
            disk.file_name().unwrap().to_string_lossy()
        );
        assert!(n3.rename_undo_stack.is_empty());
        assert!(!dir.path().join("my_report.pdf").exists());

        n3.rename_mode = SmartRenameMode::KebabCase;
        n3.rename_custom_prefix.clear();
        n3.rename_custom_find.clear();
        n3.rename_custom_replace.clear();
        assert!(n3.add_rename_step(&entries, Language::English));
        let row = proposal(&n3, "My Report (1).pdf");
        assert_eq!(row.original_name, "My Report (1).pdf");
        assert_eq!(row.proposed_name, "v2-my-report-final.pdf");
        assert!(row.prior_step_changed);
        assert_eq!(row.original_path, disk);
        assert_eq!(fs::read(&disk).unwrap(), b"x");
        assert_eq!(names_on_disk(dir.path()), ["My Report (1).pdf"]);
        assert!(n3.rename_undo_stack.is_empty());
        assert_eq!(n3.rename_proposals.len(), 1);

        let steps = [
            step(SmartRenameMode::SnakeCase, "", "", ""),
            step(SmartRenameMode::AutoClean, "v2_", "report", "report_final"),
            step(SmartRenameMode::KebabCase, "", "", ""),
        ];
        let folded = fold_rename_steps(&entries[0], 1, &steps, Language::English);
        assert_eq!(folded.name, "v2-my-report-final.pdf");
        assert_ne!(folded.name, "my_report.pdf");
        assert_ne!(folded.name, "my-report.pdf");
        assert!(folded.prior_step_changed);

        n3.rename_mode = SmartRenameMode::ImageContent;
        n3.generate_rename_plan(&entries, Language::English);
        assert_eq!(
            proposal(&n3, "My Report (1).pdf").proposed_name,
            "v2-my-report-final.pdf"
        );
        assert_eq!(fs::read(&disk).unwrap(), b"x");
    }

    /// The same find/replace twice grows the name. Apply writes that final
    /// name once: the one-step name never appears on disk, and undo is one batch.
    #[test]
    fn stacked_find_and_replace_applies_once_and_is_not_idempotent() {
        let (dir, entries) = folder(&["notes_2026.txt"]);
        let src = dir.path().join("notes_2026.txt");
        let mut n3 = Needle3Engine {
            rename_mode: SmartRenameMode::AutoClean,
            rename_custom_find: "2026".into(),
            rename_custom_replace: "1999-2026".into(),
            ..Default::default()
        };
        assert!(n3.add_rename_step(&entries, Language::English));
        assert_eq!(
            proposal(&n3, "notes_2026.txt").proposed_name,
            "notes_1999_2026.txt"
        );
        assert!(n3.add_rename_step(&entries, Language::English));
        assert_eq!(
            proposal(&n3, "notes_2026.txt").proposed_name,
            "notes_1999_1999_2026.txt"
        );
        assert!(proposal(&n3, "notes_2026.txt").prior_step_changed);
        assert_eq!(fs::read(&src).unwrap(), b"x");
        assert!(!dir.path().join("notes_1999_2026.txt").exists());
        assert!(!dir.path().join("notes_1999_1999_2026.txt").exists());
        assert!(n3.rename_undo_stack.is_empty());

        n3.pin_plan_for_test(1, dir.path());
        n3.arm_rename_apply();
        assert_eq!(fs::read(&src).unwrap(), b"x");
        assert_eq!(n3.confirm_rename_apply(Language::English), 1);
        let final_path = dir.path().join("notes_1999_1999_2026.txt");
        assert_eq!(fs::read(&final_path).unwrap(), b"x");
        assert!(!src.exists());
        assert!(!dir.path().join("notes_1999_2026.txt").exists());
        assert_eq!(n3.rename_undo_stack.len(), 1);
        assert_eq!(names_on_disk(dir.path()), ["notes_1999_1999_2026.txt"]);
    }

    /// Edit and delete change the preview only. Cancel and regenerate do too.
    /// Confirm Apply is the first time the disk name changes.
    #[test]
    fn editing_or_deleting_a_step_refreshes_the_preview_until_confirm() {
        let (dir, entries) = folder(&["notes_2026.txt"]);
        let src = dir.path().join("notes_2026.txt");
        let mut n3 = Needle3Engine {
            rename_mode: SmartRenameMode::AutoClean,
            rename_custom_find: "2026".into(),
            rename_custom_replace: "1999".into(),
            ..Default::default()
        };
        assert!(n3.add_rename_step(&entries, Language::English));
        n3.rename_custom_find.clear();
        n3.rename_custom_replace.clear();
        n3.rename_custom_prefix = "p_".into();
        assert!(n3.add_rename_step(&entries, Language::English));
        assert_eq!(
            proposal(&n3, "notes_2026.txt").proposed_name,
            "p_notes_1999.txt"
        );
        assert_eq!(names_on_disk(dir.path()), ["notes_2026.txt"]);

        assert!(n3.begin_rename_step_edit(0));
        n3.rename_custom_replace = "2000".into();
        n3.note_rename_bar_changed(&entries, Language::English);
        assert_eq!(n3.rename_steps[0].replace, "2000");
        assert_eq!(
            proposal(&n3, "notes_2026.txt").proposed_name,
            "p_notes_2000.txt"
        );
        assert_eq!(fs::read(&src).unwrap(), b"x");
        assert!(n3.rename_undo_stack.is_empty());
        assert!(!dir.path().join("p_notes_1999.txt").exists());
        assert!(!dir.path().join("p_notes_2000.txt").exists());

        n3.pin_plan_for_test(1, dir.path());
        n3.arm_rename_apply();
        assert!(n3.delete_rename_step(1, &entries, Language::English));
        assert_eq!(n3.rename_steps.len(), 1);
        assert_eq!(
            proposal(&n3, "notes_2026.txt").proposed_name,
            "notes_2000.txt"
        );
        assert_eq!(n3.confirm_rename_apply(Language::English), 0);
        assert_eq!(fs::read(&src).unwrap(), b"x");

        n3.pin_plan_for_test(1, dir.path());
        n3.arm_rename_apply();
        n3.cancel_rename_apply();
        assert_eq!(n3.confirm_rename_apply(Language::English), 0);
        assert_eq!(
            proposal(&n3, "notes_2026.txt").proposed_name,
            "notes_2000.txt"
        );
        n3.pin_plan_for_test(1, dir.path());
        n3.arm_rename_apply();
        n3.generate_rename_plan(&entries, Language::English);
        assert_eq!(n3.confirm_rename_apply(Language::English), 0);
        assert_eq!(fs::read(&src).unwrap(), b"x");
        assert_eq!(
            proposal(&n3, "notes_2026.txt").proposed_name,
            "notes_2000.txt"
        );

        n3.finish_rename_step_edit();
        n3.rename_custom_prefix.clear();
        n3.rename_custom_find = "notes".into();
        n3.rename_custom_replace = "memo".into();
        n3.note_rename_bar_changed(&entries, Language::English);
        assert_eq!(
            proposal(&n3, "notes_2026.txt").proposed_name,
            "notes_2000.txt",
            "a draft bar is not an extra step"
        );
        assert_eq!(n3.rename_steps[0].replace, "2000");

        assert!(n3.delete_rename_step(0, &entries, Language::English));
        assert!(n3.rename_steps.is_empty());
        assert_eq!(
            proposal(&n3, "notes_2026.txt").proposed_name,
            "memo_2026.txt"
        );
        assert_eq!(names_on_disk(dir.path()), ["notes_2026.txt"]);
        assert!(!dir.path().join("notes_2000.txt").exists());

        n3.pin_plan_for_test(1, dir.path());
        n3.arm_rename_apply();
        assert_eq!(n3.confirm_rename_apply(Language::English), 1);
        assert_eq!(fs::read(dir.path().join("memo_2026.txt")).unwrap(), b"x");
        assert!(!src.exists());
        assert_eq!(n3.rename_undo_stack.len(), 1);
        assert_eq!(names_on_disk(dir.path()), ["memo_2026.txt"]);
    }

    /// Suffixes are decided once, after every step. A suffix between steps
    /// would turn `same_2` into `same2` when `_` is removed; the final pass
    /// keeps `same_2`. Confirm is a peer chain (`Copy of same.txt` → `same.txt`,
    /// `same.txt` → `same_2.txt`): both byte strings survive. A bare sequential
    /// `move_path` would write COPY over ORIG before ORIG is parked.
    #[test]
    fn collision_suffix_runs_once_after_the_full_stack() {
        let dir = tempfile::tempdir().unwrap();
        let copy = dir.path().join("Copy of same.txt");
        let same = dir.path().join("same.txt");
        fs::write(&copy, b"COPY").unwrap();
        fs::write(&same, b"ORIG").unwrap();
        let entries = vec![
            FileEntry::from_path(copy.clone()).unwrap(),
            FileEntry::from_path(same.clone()).unwrap(),
        ];
        let mut n3 = Needle3Engine {
            rename_mode: SmartRenameMode::AutoClean,
            ..Default::default()
        };
        assert!(n3.add_rename_step(&entries, Language::English));
        // This step deletes `_`. It would eat a suffix written between steps.
        n3.rename_custom_prefix.clear();
        n3.rename_custom_find = "_".into();
        n3.rename_custom_replace.clear();
        assert!(n3.add_rename_step(&entries, Language::English));
        let names: Vec<&str> = n3
            .rename_proposals
            .iter()
            .map(|p| p.proposed_name.as_str())
            .collect();
        assert_eq!(names, ["same.txt", "same_2.txt"]);
        assert_ne!(names[1], "same2.txt");
        assert!(proposal(&n3, "Copy of same.txt").prior_step_changed);
        assert!(!proposal(&n3, "same.txt").prior_step_changed);
        assert_eq!(fs::read(&copy).unwrap(), b"COPY");
        assert_eq!(fs::read(&same).unwrap(), b"ORIG");
        assert!(n3.rename_undo_stack.is_empty());

        n3.pin_plan_for_test(1, dir.path());
        n3.arm_rename_apply();
        assert_eq!(fs::read(&copy).unwrap(), b"COPY");
        assert_eq!(fs::read(&same).unwrap(), b"ORIG");
        assert_eq!(n3.confirm_rename_apply(Language::English), 2);
        assert_eq!(fs::read(dir.path().join("same.txt")).unwrap(), b"COPY");
        assert_eq!(fs::read(dir.path().join("same_2.txt")).unwrap(), b"ORIG");
        assert!(!copy.exists());
        assert_eq!(names_on_disk(dir.path()), ["same.txt", "same_2.txt"]);
        assert_eq!(n3.rename_undo_stack.len(), 1);
        assert_eq!(n3.undo_last_rename(Language::English), 2);
        assert_eq!(fs::read(&copy).unwrap(), b"COPY");
        assert_eq!(fs::read(&same).unwrap(), b"ORIG");
        assert!(!dir.path().join("same_2.txt").exists());
        assert!(n3.rename_undo_stack.is_empty());
    }

    /// Session Apply and an earlier stacked step each set the flag, including
    /// when only one of them is true. A tab change and a preview of another
    /// folder leave `rename_session_paths` in place.
    #[test]
    fn prior_flag_ors_stacked_steps_with_the_session_apply() {
        let (dir, entries) = folder(&["notes_2026.txt", "fresh.txt"]);
        let mut n3 = Needle3Engine {
            rename_mode: SmartRenameMode::AutoClean,
            rename_custom_find: "2026".into(),
            rename_custom_replace: "1999".into(),
            ..Default::default()
        };
        n3.generate_rename_plan(&entries, Language::English);
        assert!(!proposal(&n3, "notes_2026.txt").prior_step_changed);
        n3.pin_plan_for_test(1, dir.path());
        n3.arm_rename_apply();
        assert_eq!(n3.confirm_rename_apply(Language::English), 1);
        let renamed = dir.path().join("notes_1999.txt");
        assert!(renamed.is_file());
        assert!(n3.session_has(&renamed));

        n3.rename_steps
            .push(step(SmartRenameMode::AutoClean, "", "zzzz", "qqqq"));
        n3.active_tab = 0;
        n3.active_tab = 2;
        let (other_dir, other_entries) = folder(&["elsewhere.txt"]);
        n3.generate_rename_plan(&other_entries, Language::English);
        assert!(n3.session_has(&renamed));
        assert!(!n3.session_has(&other_dir.path().join("elsewhere.txt")));
        assert_eq!(n3.rename_session_paths.len(), 1);
        assert_eq!(n3.rename_steps.len(), 1);
        n3.active_tab = 1;
        n3.rename_steps.clear();

        let again = vec![
            FileEntry::from_path(renamed.clone()).unwrap(),
            FileEntry::from_path(dir.path().join("fresh.txt")).unwrap(),
        ];
        n3.rename_custom_find = "zzzz".into();
        n3.rename_custom_replace = "qqqq".into();
        assert!(n3.add_rename_step(&again, Language::English));
        n3.rename_custom_find = "notes".into();
        n3.rename_custom_replace = "memo".into();
        assert!(n3.add_rename_step(&again, Language::English));
        assert_eq!(
            proposal(&n3, "notes_1999.txt").proposed_name,
            "memo_1999.txt"
        );
        assert!(proposal(&n3, "notes_1999.txt").prior_step_changed);
        let no_stack_prior = fold_rename_steps(
            &file("notes_1999.txt", "-"),
            1,
            &[
                step(SmartRenameMode::AutoClean, "", "zzzz", "qqqq"),
                step(SmartRenameMode::AutoClean, "", "notes", "memo"),
            ],
            Language::English,
        );
        assert_eq!(no_stack_prior.name, "memo_1999.txt");
        assert!(!no_stack_prior.prior_step_changed);
        assert!(!proposal(&n3, "fresh.txt").prior_step_changed);
        assert_eq!(proposal(&n3, "fresh.txt").proposed_name, "fresh.txt");
        assert!(renamed.is_file());
        assert!(!dir.path().join("memo_1999.txt").exists());

        let (dir2, entries2) = folder(&["notes_2026.txt"]);
        let mut n2 = Needle3Engine {
            rename_mode: SmartRenameMode::AutoClean,
            rename_custom_find: "2026".into(),
            rename_custom_replace: "1999".into(),
            ..Default::default()
        };
        assert!(n2.add_rename_step(&entries2, Language::English));
        n2.rename_custom_find = "notes".into();
        n2.rename_custom_replace = "memo".into();
        assert!(n2.add_rename_step(&entries2, Language::English));
        assert!(n2.rename_session_paths.is_empty());
        assert!(proposal(&n2, "notes_2026.txt").prior_step_changed);
        assert_eq!(
            proposal(&n2, "notes_2026.txt").proposed_name,
            "memo_1999.txt"
        );
        assert!(dir2.path().join("notes_2026.txt").is_file());
        assert!(n2.rename_undo_stack.is_empty());

        n3.rename_steps.clear();
        n3.rename_custom_find = "1999".into();
        n3.rename_custom_replace = "2000".into();
        assert!(n3.add_rename_step(&again, Language::English));
        n3.rename_custom_find = "notes".into();
        n3.rename_custom_replace = "memo".into();
        assert!(n3.add_rename_step(&again, Language::English));
        assert!(proposal(&n3, "notes_1999.txt").prior_step_changed);
        assert_eq!(
            proposal(&n3, "notes_1999.txt").proposed_name,
            "memo_2000.txt"
        );
        assert!(renamed.is_file());
        assert!(!dir.path().join("memo_2000.txt").exists());
    }

    /// Eleven conditions are not stored and not folded. Ten `a`→`ab` passes
    /// yield `a` plus ten `b`s; an eleventh `b` would mean the cap was ignored.
    #[test]
    fn an_eleventh_rename_step_is_refused_and_not_folded() {
        let (dir, entries) = folder(&["a.txt"]);
        let mut n3 = Needle3Engine {
            rename_mode: SmartRenameMode::AutoClean,
            rename_custom_find: "a".into(),
            rename_custom_replace: "ab".into(),
            ..Default::default()
        };
        for n in 1..=MAX_RENAME_STEPS {
            assert!(n3.add_rename_step(&entries, Language::English), "step {n}");
            assert_eq!(n3.rename_steps.len(), n);
            assert!(n3.rename_undo_stack.is_empty());
            assert!(dir.path().join("a.txt").is_file());
        }
        let ten = format!("a{}.txt", "b".repeat(MAX_RENAME_STEPS));
        assert_eq!(proposal(&n3, "a.txt").proposed_name, ten);
        assert!(!n3.add_rename_step(&entries, Language::English));
        let status = n3.status_line().unwrap().to_string();
        assert!(status.contains("10") && status.contains("11th"), "{status}");
        assert!(!n3.add_rename_step(&entries, Language::Korean));
        let texts: Vec<String> = n3
            .notice_queue
            .views()
            .into_iter()
            .map(|view| view.text)
            .collect();
        assert!(
            texts.iter().any(|text| text.contains("11th")),
            "the English refusal stays: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text.contains("11번째")),
            "the Korean refusal is queued behind it, not dropped: {texts:?}"
        );
        assert!(texts.iter().all(|text| text.contains("10")), "{texts:?}");
        assert_eq!(n3.rename_steps.len(), MAX_RENAME_STEPS);
        assert_eq!(proposal(&n3, "a.txt").proposed_name, ten);
        assert!(!dir.path().join(&ten).exists());
        assert_eq!(names_on_disk(dir.path()), ["a.txt"]);

        n3.rename_steps
            .push(step(SmartRenameMode::AutoClean, "", "a", "ab"));
        n3.generate_rename_plan(&entries, Language::English);
        assert_eq!(proposal(&n3, "a.txt").proposed_name, ten);
        let eleven = vec![step(SmartRenameMode::AutoClean, "", "a", "ab"); 11];
        assert_eq!(
            fold_rename_steps(&file("a.txt", "-"), 1, &eleven, Language::English).name,
            ten
        );
        assert_ne!(ten, format!("a{}.txt", "b".repeat(11)));
    }

    #[test]
    fn every_smart_rename_mode_can_be_a_stacked_step() {
        let (dir, entries) = folder(&["notes.txt"]);
        let modes = [
            SmartRenameMode::AutoClean,
            SmartRenameMode::DatePrefixedClean,
            SmartRenameMode::SemanticTaggedClean,
            SmartRenameMode::DateTaggedClean,
            SmartRenameMode::SnakeCase,
            SmartRenameMode::KebabCase,
            SmartRenameMode::TitleCase,
            SmartRenameMode::SequentialNumbered,
            SmartRenameMode::ImageContent,
        ];
        let mut n3 = Needle3Engine::default();
        for mode in modes {
            n3.rename_mode = mode;
            n3.rename_custom_prefix.clear();
            n3.rename_custom_find.clear();
            n3.rename_custom_replace.clear();
            assert!(n3.add_rename_step(&entries, Language::English), "{mode:?}");
            assert_eq!(n3.rename_steps.last().unwrap().mode, mode);
            assert!(n3.rename_undo_stack.is_empty());
        }
        assert_eq!(n3.rename_steps.len(), modes.len());
        assert!(dir.path().join("notes.txt").is_file());
        let folded = fold_rename_steps(&entries[0], 1, &n3.rename_steps, Language::English);
        n3.rename_mode = SmartRenameMode::ImageContent;
        n3.generate_rename_plan(&entries, Language::English);
        assert_eq!(proposal(&n3, "notes.txt").proposed_name, folded.name);
        assert_eq!(names_on_disk(dir.path()), ["notes.txt"]);
    }

    fn frame_rename_tab_hiding(
        n3: &mut Needle3Engine,
        dir: &Path,
        tab: usize,
        hide_orphan: bool,
    ) -> bool {
        n3.open_modal = true;
        n3.active_tab = tab;
        let ctx = egui::Context::default();
        let changed = std::cell::Cell::new(false);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        };
        let mut ai = crate::config::AiConfig::default();
        let mut search = crate::search::models::SearchConfig::default();
        let i18n = I18n::new(crate::config::Language::English);
        let notices = NoticeHide {
            rename_orphan: hide_orphan,
        };
        let _ = ctx.run(input, |ctx| {
            changed.set(n3.render_window(
                ctx,
                dir,
                &[],
                &mut ai,
                &mut search,
                &i18n,
                false,
                &notices,
            ));
        });
        changed.get()
    }

    fn frame_rename_tab(n3: &mut Needle3Engine, dir: &Path, tab: usize) -> bool {
        frame_rename_tab_hiding(n3, dir, tab, false)
    }

    /// A temp left after a crash is put back when the rename tab opens.
    /// The organize tab does not scan. Same bytes already at the intended name
    /// drop the temp; a normal file in the folder stays.
    #[test]
    fn a_staged_rename_orphan_is_restored_when_the_rename_tab_opens() {
        let dir = tempfile::tempdir().unwrap();
        let orphan = dir.path().join(".notes.txt.aifm-rename-0");
        fs::write(&orphan, b"HELLO").unwrap();
        fs::write(dir.path().join("other.txt"), b"SAME").unwrap();
        let same = dir.path().join(".other.txt.aifm-rename-overflow");
        fs::write(&same, b"SAME").unwrap();
        fs::write(dir.path().join("keep.txt"), b"KEEP").unwrap();

        let mut n3 = Needle3Engine::default();
        assert!(!frame_rename_tab(&mut n3, dir.path(), 0));
        assert!(orphan.is_file());
        assert!(same.is_file());
        assert!(n3.status_line().is_none());

        assert!(frame_rename_tab(&mut n3, dir.path(), 1));
        assert_eq!(fs::read(dir.path().join("notes.txt")).unwrap(), b"HELLO");
        assert!(!orphan.exists());
        assert_eq!(fs::read(dir.path().join("other.txt")).unwrap(), b"SAME");
        assert!(!same.exists());
        assert_eq!(fs::read(dir.path().join("keep.txt")).unwrap(), b"KEEP");
        let status = n3.status_line().unwrap().to_string();
        assert!(status.contains("notes.txt"), "{status}");
        assert!(status.contains("other.txt"), "{status}");
        assert!(status.to_lowercase().contains("aifm"), "{status}");
        assert!(status.to_lowercase().contains("restored"), "{status}");
        assert!(!status.to_lowercase().contains("aside"), "{status}");

        assert!(n3.notice_queue.front_rendered());
        assert!(n3.notice_queue.complete_front());
        assert!(!frame_rename_tab(&mut n3, dir.path(), 1));
        assert!(n3.status_line().is_none());
        assert_eq!(n3.notice_queue.visible_len(), 0);
        assert_eq!(fs::read(dir.path().join("keep.txt")).unwrap(), b"KEEP");
    }

    /// Different bytes at the intended name are not replaced. The temp moves
    /// aside and the status names that file. A later visit leaves it there.
    #[test]
    fn a_conflicting_rename_orphan_is_moved_aside_with_a_notice() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("notes.txt"), b"KEEP").unwrap();
        let orphan = dir.path().join(".notes.txt.aifm-rename-1");
        fs::write(&orphan, b"TEMP").unwrap();
        let mut n3 = Needle3Engine::default();
        assert!(n3.reclaim_rename_orphans(dir.path(), Language::English, false));
        assert_eq!(fs::read(dir.path().join("notes.txt")).unwrap(), b"KEEP");
        assert!(!orphan.exists());
        let aside = dir.path().join("notes.txt.aifm-orphan");
        assert_eq!(fs::read(&aside).unwrap(), b"TEMP");
        let status = n3.status_line().unwrap().to_string();
        assert!(status.contains("notes.txt.aifm-orphan"), "{status}");
        assert!(status.contains("already"), "{status}");
        assert!(status.contains("aside"), "{status}");
        assert!(status.to_lowercase().contains("aifm"), "{status}");
        // Quarantine-only wording. The mixed line also says "aside", so this
        // is what distinguishes the two arms.
        assert!(!status.to_lowercase().contains("restored"), "{status}");

        let mut again = Needle3Engine::default();
        assert!(!again.reclaim_rename_orphans(dir.path(), Language::English, false));
        assert_eq!(fs::read(&aside).unwrap(), b"TEMP");
        assert_eq!(fs::read(dir.path().join("notes.txt")).unwrap(), b"KEEP");
        assert!(again.status_line().is_none());

        let dir_ko = tempfile::tempdir().unwrap();
        fs::write(dir_ko.path().join("notes.txt"), b"KEEP").unwrap();
        fs::write(dir_ko.path().join(".notes.txt.aifm-rename-0"), b"TEMP").unwrap();
        let mut nko = Needle3Engine::default();
        assert!(nko.reclaim_rename_orphans(dir_ko.path(), Language::Korean, false));
        let status = nko.status_line().unwrap().to_string();
        assert!(status.contains("따로"), "{status}");
        assert!(status.contains("aifm"), "{status}");
        assert!(!status.contains("되돌"), "{status}");
        assert!(status.contains("notes.txt.aifm-orphan"), "{status}");
        assert_eq!(
            fs::read(dir_ko.path().join("notes.txt.aifm-orphan")).unwrap(),
            b"TEMP"
        );
        assert_eq!(fs::read(dir_ko.path().join("notes.txt")).unwrap(), b"KEEP");
    }

    /// A matching name in a child folder, or a name that is not the temp shape,
    /// is not a leftover of this folder's rename.
    #[test]
    fn a_rename_orphan_in_another_folder_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("nested");
        fs::create_dir(&nested).unwrap();
        let buried = nested.join(".notes.txt.aifm-rename-0");
        fs::write(&buried, b"BURIED").unwrap();
        let lookalike = dir.path().join("notes.txt.aifm-rename-0");
        fs::write(&lookalike, b"PLAIN").unwrap();
        let weird = dir.path().join(".notes.txt.aifm-rename-nope");
        fs::write(&weird, b"WEIRD").unwrap();
        fs::write(dir.path().join("stay.txt"), b"STAY").unwrap();
        let mut n3 = Needle3Engine::default();
        assert!(!n3.reclaim_rename_orphans(dir.path(), Language::English, false));
        assert!(n3.status_line().is_none());
        assert_eq!(fs::read(&buried).unwrap(), b"BURIED");
        assert_eq!(fs::read(&lookalike).unwrap(), b"PLAIN");
        assert_eq!(fs::read(&weird).unwrap(), b"WEIRD");
        assert_eq!(fs::read(dir.path().join("stay.txt")).unwrap(), b"STAY");
        assert!(!dir.path().join("notes.txt").exists());
    }

    /// The first visit that finds nothing does not mark the folder for the
    /// whole process. A temp created afterwards is reclaimed when the rename
    /// tab is opened again, and that line is not repeated on the next open.
    /// A further new temp is announced once.
    #[test]
    fn reopening_the_rename_tab_reclaims_a_temp_left_after_the_first_visit() {
        let dir = tempfile::tempdir().unwrap();
        let mut n3 = Needle3Engine::default();
        assert!(!frame_rename_tab(&mut n3, dir.path(), 1));
        assert!(n3.status_line().is_none());

        let orphan = dir.path().join(".notes.txt.aifm-rename-0");
        fs::write(&orphan, b"HELLO").unwrap();
        // Still this visit: a frame that stays on the tab does not scan again.
        assert!(!frame_rename_tab(&mut n3, dir.path(), 1));
        assert!(orphan.is_file());
        assert!(n3.status_line().is_none());

        assert!(!frame_rename_tab(&mut n3, dir.path(), 0));
        assert!(frame_rename_tab(&mut n3, dir.path(), 1));
        assert_eq!(fs::read(dir.path().join("notes.txt")).unwrap(), b"HELLO");
        assert!(!orphan.exists());
        let status = n3.status_line().unwrap().to_string();
        assert!(status.to_lowercase().contains("aifm"), "{status}");
        assert!(status.to_lowercase().contains("restored"), "{status}");
        assert!(!status.to_lowercase().contains("aside"), "{status}");

        // Leaving the tab does not finish the notice and does not say it again.
        assert!(!frame_rename_tab(&mut n3, dir.path(), 0));
        assert_eq!(n3.status_line(), Some(status.as_str()));
        assert_eq!(n3.notice_queue.visible_len(), 1);
        assert!(!frame_rename_tab(&mut n3, dir.path(), 1));
        assert_eq!(n3.notice_queue.visible_len(), 1);
        assert!(n3.notice_queue.complete_front());
        assert!(n3.status_line().is_none());
        assert_eq!(fs::read(dir.path().join("notes.txt")).unwrap(), b"HELLO");

        let other = dir.path().join(".other.txt.aifm-rename-4");
        fs::write(&other, b"NEXT").unwrap();
        assert!(!frame_rename_tab(&mut n3, dir.path(), 0));
        assert!(frame_rename_tab(&mut n3, dir.path(), 1));
        assert_eq!(fs::read(dir.path().join("other.txt")).unwrap(), b"NEXT");
        let status = n3.status_line().unwrap().to_string();
        assert!(status.contains("other.txt"), "{status}");
        assert!(!status.contains("notes.txt"), "{status}");
        assert!(status.to_lowercase().contains("aifm"), "{status}");
    }

    /// Apply ends the visit, so a temp left in the folder is reclaimed on the
    /// next rename-tab frame without closing the tab.
    #[test]
    fn the_frame_after_apply_reclaims_a_temp_the_first_visit_missed() {
        let dir = tempfile::tempdir().unwrap();
        let mut n3 = Needle3Engine::default();
        assert!(!frame_rename_tab(&mut n3, dir.path(), 1));
        let orphan = dir.path().join(".notes.txt.aifm-rename-0");
        fs::write(&orphan, b"HELLO").unwrap();
        assert!(!frame_rename_tab(&mut n3, dir.path(), 1));
        assert!(orphan.is_file());
        assert_eq!(n3.execute_rename_plan(Language::English), 0);
        let apply_status = n3.status_line().unwrap().to_string();
        assert!(frame_rename_tab(&mut n3, dir.path(), 1));
        assert_eq!(fs::read(dir.path().join("notes.txt")).unwrap(), b"HELLO");
        // The Apply line is newer than the reclaim. It stays.
        assert_eq!(n3.status_line(), Some(apply_status.as_str()));
        assert!(
            !apply_status.to_lowercase().contains("aifm"),
            "{apply_status}"
        );
        let queued = n3.notice_queue.views();
        let reclaim = queued
            .iter()
            .find(|view| view.text.to_lowercase().contains("aifm"))
            .expect("the reclaim waits behind Apply");
        assert!(!reclaim.rendered, "waiting behind Apply is not shown");
        assert_eq!(n3.notice_queue.completed_count(), 0);
        assert!(n3.notice_queue.front_rendered());
    }

    /// Apply keeps its line for that scan. Leaving the tab ends the defer, so
    /// a user-made temp in another folder is announced once.
    #[test]
    fn the_next_visit_still_announces_a_reclaim_after_apply() {
        let here = tempfile::tempdir().unwrap();
        let mut n3 = Needle3Engine::default();
        assert!(!frame_rename_tab(&mut n3, here.path(), 1));
        let looked = here.path().join(".notes.txt.aifm-rename-3");
        fs::write(&looked, b"HELLO").unwrap();
        let looked_id = temp_fingerprint(&looked);
        assert!(!frame_rename_tab(&mut n3, here.path(), 1));
        assert!(looked.is_file());
        assert_eq!(n3.execute_rename_plan(Language::English), 0);
        let apply_status = n3.status_line().unwrap().to_string();
        assert!(frame_rename_tab(&mut n3, here.path(), 1));
        assert_eq!(fs::read(here.path().join("notes.txt")).unwrap(), b"HELLO");
        assert_eq!(n3.status_line(), Some(apply_status.as_str()));
        assert!(n3
            .notice_queue
            .views()
            .iter()
            .any(|view| view.text.contains("notes.txt") && !view.rendered));
        assert_eq!(n3.notice_queue.completed_count(), 0);
        let _ = looked_id;

        assert!(!frame_rename_tab(&mut n3, here.path(), 0));
        assert_eq!(n3.status_line(), Some(apply_status.as_str()));
        assert!(n3.rename_orphan_visit.is_none());

        let other = tempfile::tempdir().unwrap();
        fs::write(other.path().join("memo.txt"), b"KEEP").unwrap();
        let aside_src = other.path().join(".memo.txt.aifm-rename-2");
        fs::write(&aside_src, b"TEMP").unwrap();
        assert!(frame_rename_tab(&mut n3, other.path(), 1));
        assert!(!aside_src.exists());
        assert_eq!(fs::read(other.path().join("memo.txt")).unwrap(), b"KEEP");
        assert_eq!(
            fs::read(other.path().join("memo.txt.aifm-orphan")).unwrap(),
            b"TEMP"
        );
        assert_eq!(
            n3.status_line(),
            Some(apply_status.as_str()),
            "the other folder's reclaim does not cover Apply"
        );
        let memo = n3
            .notice_queue
            .views()
            .into_iter()
            .find(|view| view.text.contains("memo.txt.aifm-orphan"))
            .expect("the other folder is queued");
        assert!(!memo.rendered);
        assert!(memo.text.to_lowercase().contains("aifm"), "{}", memo.text);
        assert!(
            memo.text.contains("aside") || memo.text.contains("따로"),
            "{}",
            memo.text
        );
        assert_ne!(memo.text, apply_status);
        assert_eq!(n3.notice_queue.completed_count(), 0);
        assert!(n3.notice_queue.complete_front());
        let looked = n3.status_line().unwrap().to_string();
        assert!(looked.contains("notes.txt"), "{looked}");
        assert!(!n3.notice_queue.front_rendered());
    }

    /// Turning the notice off drops a line that is already on screen.
    #[test]
    fn hiding_the_orphan_notice_drops_a_line_already_shown() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(".notes.txt.aifm-rename-0"), b"HELLO").unwrap();
        let mut n3 = Needle3Engine::default();
        assert!(frame_rename_tab(&mut n3, dir.path(), 1));
        assert!(n3.status_line().unwrap().contains("notes.txt"));
        assert!(n3.notice_queue.front_rendered());
        let shown = n3.status_line().unwrap().to_string();
        assert!(!frame_rename_tab_hiding(&mut n3, dir.path(), 1, true));
        assert!(n3.status_line().is_none());
        assert_eq!(n3.notice_queue.completed_count(), 0);
        assert_eq!(fs::read(dir.path().join("notes.txt")).unwrap(), b"HELLO");
        assert!(!frame_rename_tab(&mut n3, dir.path(), 1));
        assert_eq!(n3.status_line(), Some(shown.as_str()));
        assert_eq!(fs::read(dir.path().join("notes.txt")).unwrap(), b"HELLO");
    }

    /// A directory that cannot be written still counts as scanned. The failed
    /// temp is not read again on the next frame, nor on a later visit.
    #[cfg(unix)]
    #[test]
    fn a_failed_quarantine_is_not_retried_while_the_tab_stays_open() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("notes.txt"), b"KEEP").unwrap();
        let orphan = dir.path().join(".notes.txt.aifm-rename-0");
        fs::write(&orphan, b"TEMP-BYTES").unwrap();
        let Some(_readonly) = crate::test_perm::readonly_dir_or_skip(
            dir.path(),
            "a_failed_quarantine_is_not_retried_while_the_tab_stays_open",
        ) else {
            return;
        };

        reset_same_file_reads();
        let mut n3 = Needle3Engine::default();
        assert!(!frame_rename_tab(&mut n3, dir.path(), 1));
        assert!(orphan.is_file());
        assert!(n3.rename_orphan_visit.is_some());
        assert!(n3.rename_orphan_failed.contains(&temp_fingerprint(&orphan)));
        let reads = same_file_reads();
        assert!(reads >= 1, "the first scan compares the occupied name");

        assert!(!frame_rename_tab(&mut n3, dir.path(), 1));
        assert_eq!(same_file_reads(), reads);
        assert!(orphan.is_file());
        assert_eq!(fs::read(dir.path().join("notes.txt")).unwrap(), b"KEEP");

        assert!(!frame_rename_tab(&mut n3, dir.path(), 0));
        assert!(n3.rename_orphan_visit.is_none());
        assert!(!n3.rename_orphan_failed.is_empty());
        assert!(!frame_rename_tab(&mut n3, dir.path(), 1));
        assert_eq!(
            same_file_reads(),
            reads,
            "a later visit skips the temp this process already failed"
        );
        assert!(orphan.is_file());

        let mut perms = fs::metadata(dir.path()).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(dir.path(), perms).unwrap();
        let other = dir.path().join(".other.txt.aifm-rename-0");
        fs::write(&other, b"NEW").unwrap();
        assert!(!frame_rename_tab(&mut n3, dir.path(), 0));
        assert!(frame_rename_tab(&mut n3, dir.path(), 1));
        assert_eq!(fs::read(dir.path().join("other.txt")).unwrap(), b"NEW");
        assert!(orphan.is_file(), "the failed temp is not tried again");
        assert_eq!(fs::read(dir.path().join("notes.txt")).unwrap(), b"KEEP");
        let texts: Vec<String> = n3
            .notice_queue
            .views()
            .into_iter()
            .map(|view| view.text)
            .collect();
        assert!(
            texts
                .iter()
                .any(|text| text.contains("other.txt") && text.to_lowercase().contains("aifm")),
            "the later reclaim is kept even if a failure is in front: {texts:?}"
        );
        assert!(
            texts.iter().any(|text| text.contains("aifm-rename-0")),
            "the temp that could not be moved is still reported: {texts:?}"
        );
    }

    /// Undo, closing the window, and a different folder each end or replace
    /// the visit. A path that cannot be listed is not marked. Hiding the
    /// notice still reclaims. The fingerprint includes length and path.
    #[test]
    fn orphan_visits_follow_the_tab_and_failed_temps_stay_failed() {
        let dir = tempfile::tempdir().unwrap();
        let mut n3 = Needle3Engine::default();
        assert!(!frame_rename_tab(&mut n3, dir.path(), 1));
        assert!(n3.rename_orphan_visit.is_some());

        n3.rename_undo_stack
            .push(vec![(dir.path().join("gone-a"), dir.path().join("gone-b"))]);
        let _ = n3.undo_last_rename(Language::English);
        assert!(n3.rename_orphan_visit.is_none());
        let undo_status = n3.status_line().unwrap().to_string();
        n3.end_rename_orphan_visit();
        assert_eq!(n3.status_line(), Some(undo_status.as_str()));

        assert!(n3.notice_queue.accept(Post {
            kind: NoticeKind::RenameOrphan,
            class: NoticeClass::Attention,
            persist: true,
            text: "orphan-line".into(),
            dedup: Dedup::None,
            suppress: false,
        }));
        n3.rename_orphan_visit = Some(dir.path().to_path_buf());
        n3.end_rename_orphan_visit();
        assert_eq!(n3.status_line(), Some(undo_status.as_str()));
        assert!(n3
            .notice_queue
            .views()
            .iter()
            .any(|view| view.text == "orphan-line"));
        assert!(n3.rename_orphan_visit.is_none());
        n3.notice_queue.apply_hide(&NoticeHide {
            rename_orphan: true,
        });
        assert_eq!(
            n3.status_line(),
            Some(undo_status.as_str()),
            "hiding the reclaim leaves the undo line"
        );
        assert_eq!(n3.notice_queue.completed_count(), 0);

        n3.rename_orphan_visit = Some(dir.path().to_path_buf());
        n3.open_modal = false;
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        let notices = NoticeHide::default();
        let mut ai = crate::config::AiConfig::default();
        let mut search = crate::search::models::SearchConfig::default();
        let i18n = I18n::new(crate::config::Language::English);
        let _ = ctx.run(input, |ctx| {
            let _ = n3.render_window(
                ctx,
                dir.path(),
                &[],
                &mut ai,
                &mut search,
                &i18n,
                false,
                &notices,
            );
        });
        assert!(n3.rename_orphan_visit.is_none());

        let not_a_dir = dir.path().join("notes.txt");
        fs::write(&not_a_dir, b"x").unwrap();
        assert!(!n3.reclaim_rename_orphans(&not_a_dir, Language::English, false));
        assert!(n3.rename_orphan_visit.is_none());

        let other = tempfile::tempdir().unwrap();
        fs::write(other.path().join(".notes.txt.aifm-rename-0"), b"HI").unwrap();
        assert!(!frame_rename_tab(&mut n3, dir.path(), 1));
        assert!(frame_rename_tab(&mut n3, other.path(), 1));
        assert_eq!(fs::read(other.path().join("notes.txt")).unwrap(), b"HI");
        assert!(n3
            .rename_orphan_visit
            .as_ref()
            .is_some_and(|p| paths_equal(p, other.path())));

        let hidden = tempfile::tempdir().unwrap();
        fs::write(hidden.path().join(".kept.txt.aifm-rename-1"), b"KEEP").unwrap();
        let mut hidden_n = Needle3Engine::default();
        assert!(frame_rename_tab_hiding(
            &mut hidden_n,
            hidden.path(),
            1,
            true
        ));
        assert_eq!(fs::read(hidden.path().join("kept.txt")).unwrap(), b"KEEP");
        assert!(hidden_n.status_line().is_none());

        let short = dir.path().join(".a.txt.aifm-rename-0");
        let long = dir.path().join(".a.txt.aifm-rename-1");
        let elsewhere = dir.path().join(".b.txt.aifm-rename-0");
        fs::write(&short, b"hello").unwrap();
        fs::write(&long, b"hello!").unwrap();
        fs::write(&elsewhere, b"hello").unwrap();
        let stamp = fs::metadata(&short).unwrap().modified().unwrap();
        fs::File::options()
            .write(true)
            .open(&long)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        fs::File::options()
            .write(true)
            .open(&elsewhere)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        assert_ne!(temp_fingerprint(&short), temp_fingerprint(&long));
        assert_ne!(temp_fingerprint(&short), temp_fingerprint(&elsewhere));
        // Same path and mtime, different length: the length is part of the id.
        let again = dir.path().join(".len.txt.aifm-rename-0");
        fs::write(&again, b"hello").unwrap();
        fs::File::options()
            .write(true)
            .open(&again)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        let short_id = temp_fingerprint(&again);
        fs::write(&again, b"hello!").unwrap();
        fs::File::options()
            .write(true)
            .open(&again)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        assert_eq!(fs::metadata(&again).unwrap().modified().unwrap(), stamp);
        assert_ne!(short_id, temp_fingerprint(&again));

        let mut big_a = vec![7u8; 70_000];
        let big_b = big_a.clone();
        let left = dir.path().join("left.bin");
        let right = dir.path().join("right.bin");
        fs::write(&left, &big_a).unwrap();
        fs::write(&right, &big_b).unwrap();
        assert!(same_file_bytes(&left, &right));
        big_a[69_999] = 9;
        fs::write(&right, &big_a).unwrap();
        assert!(!same_file_bytes(&left, &right));
        fs::write(&right, b"short").unwrap();
        reset_same_file_reads();
        assert!(!same_file_bytes(&left, &right));
        assert_eq!(
            same_file_body_reads(),
            0,
            "a different length must not read the file bodies"
        );
        fs::write(&right, &big_a).unwrap();
        assert!(!same_file_bytes(&left, &right));
        assert!(
            same_file_body_reads() >= 1,
            "equal lengths still compare the bytes"
        );
    }

    /// The same temp announced once is not announced again, even if a later
    /// scan moves it. A new mtime is a new temp and is announced.
    #[test]
    fn the_same_temp_is_not_announced_twice() {
        let dir = tempfile::tempdir().unwrap();
        let orphan = dir.path().join(".notes.txt.aifm-rename-0");
        fs::write(&orphan, b"HELLO").unwrap();
        let stamp = fs::metadata(&orphan).unwrap().modified().unwrap();
        let mut n3 = Needle3Engine::default();
        assert!(n3.reclaim_rename_orphans(dir.path(), Language::English, false));
        assert!(n3.status_line().unwrap().contains("notes.txt"));
        assert_eq!(n3.notice_queue.visible_len(), 1);
        assert!(!n3.notice_queue.front_rendered());
        assert_eq!(n3.notice_queue.completed_count(), 0);

        fs::write(&orphan, b"HELLO").unwrap();
        fs::File::options()
            .write(true)
            .open(&orphan)
            .unwrap()
            .set_modified(stamp)
            .unwrap();
        assert_eq!(fs::metadata(&orphan).unwrap().modified().unwrap(), stamp);
        assert!(n3.reclaim_rename_orphans(dir.path(), Language::English, false));
        assert_eq!(n3.notice_queue.visible_len(), 1);
        assert!(n3.status_line().unwrap().contains("notes.txt"));
        assert!(!orphan.exists());

        fs::remove_file(dir.path().join("notes.txt")).unwrap();
        fs::write(&orphan, b"AGAIN").unwrap();
        let later = stamp + std::time::Duration::from_secs(86_400);
        fs::File::options()
            .write(true)
            .open(&orphan)
            .unwrap()
            .set_modified(later)
            .unwrap();
        assert!(n3.reclaim_rename_orphans(dir.path(), Language::English, false));
        assert_eq!(fs::read(dir.path().join("notes.txt")).unwrap(), b"AGAIN");
        assert_eq!(n3.notice_queue.visible_len(), 2);
        let again = n3.notice_queue.views().pop().unwrap();
        assert!(again.text.contains("notes.txt"), "{}", again.text);
        assert!(again.text.to_lowercase().contains("aifm"), "{}", again.text);
        assert!(!again.rendered);
    }

    /// Hiding the notice still puts the temp back and does not write the line.
    #[test]
    fn a_hidden_orphan_notice_still_reclaims() {
        let dir = tempfile::tempdir().unwrap();
        let orphan = dir.path().join(".notes.txt.aifm-rename-2");
        fs::write(&orphan, b"HELLO").unwrap();
        let mut n3 = Needle3Engine::default();
        assert!(frame_rename_tab_hiding(&mut n3, dir.path(), 1, true));
        assert_eq!(fs::read(dir.path().join("notes.txt")).unwrap(), b"HELLO");
        assert!(n3.status_line().is_none());
        assert!(!n3.notice_queue.views().iter().any(|view| view.rendered));
        assert_eq!(n3.notice_queue.completed_count(), 0);
        assert!(!frame_rename_tab(&mut n3, dir.path(), 0));
        assert!(!frame_rename_tab(&mut n3, dir.path(), 1));
        let status = n3.status_line().unwrap().to_string();
        assert!(status.contains("notes.txt"), "{status}");
        assert_eq!(fs::read(dir.path().join("notes.txt")).unwrap(), b"HELLO");
        assert!(n3.notice_queue.front_rendered());
        assert_eq!(n3.notice_queue.completed_count(), 0);
    }

    /// Both aside slots taken: the temp moves to `*-3`, not onto an occupied name.
    #[test]
    fn a_quarantine_uses_the_next_free_aside_name() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("notes.txt"), b"KEEP").unwrap();
        fs::write(dir.path().join("notes.txt.aifm-orphan"), b"OLD").unwrap();
        fs::write(dir.path().join("notes.txt.aifm-orphan-2"), b"OLD2").unwrap();
        let orphan = dir.path().join(".notes.txt.aifm-rename-1");
        fs::write(&orphan, b"TEMP").unwrap();
        let mut n3 = Needle3Engine::default();
        assert!(n3.reclaim_rename_orphans(dir.path(), Language::English, false));
        let aside = dir.path().join("notes.txt.aifm-orphan-3");
        assert_eq!(fs::read(&aside).unwrap(), b"TEMP");
        assert!(!orphan.exists());
        assert_eq!(
            fs::read(dir.path().join("notes.txt.aifm-orphan")).unwrap(),
            b"OLD"
        );
        assert_eq!(
            fs::read(dir.path().join("notes.txt.aifm-orphan-2")).unwrap(),
            b"OLD2"
        );
        assert_eq!(fs::read(dir.path().join("notes.txt")).unwrap(), b"KEEP");
        let status = n3.status_line().unwrap().to_string();
        assert!(status.contains("notes.txt.aifm-orphan-3"), "{status}");
        assert!(!status.to_lowercase().contains("restored"), "{status}");
    }

    /// One temp restored and one moved aside. The line says both, which the
    /// quarantine-only line does not.
    #[test]
    fn a_restored_and_a_quarantined_temp_share_one_status() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(".a.txt.aifm-rename-0"), b"HI").unwrap();
        fs::write(dir.path().join("b.txt"), b"KEEP").unwrap();
        fs::write(dir.path().join(".b.txt.aifm-rename-0"), b"TEMP").unwrap();
        let mut n3 = Needle3Engine::default();
        assert!(n3.reclaim_rename_orphans(dir.path(), Language::English, false));
        assert_eq!(fs::read(dir.path().join("a.txt")).unwrap(), b"HI");
        assert_eq!(fs::read(dir.path().join("b.txt")).unwrap(), b"KEEP");
        assert_eq!(
            fs::read(dir.path().join("b.txt.aifm-orphan")).unwrap(),
            b"TEMP"
        );
        let status = n3.status_line().unwrap().to_string();
        assert!(status.to_lowercase().contains("restored"), "{status}");
        assert!(status.to_lowercase().contains("aside"), "{status}");
        assert!(status.contains("a.txt"), "{status}");
        assert!(status.contains("b.txt.aifm-orphan"), "{status}");
        assert!(status.to_lowercase().contains("aifm"), "{status}");

        let dir_ko = tempfile::tempdir().unwrap();
        fs::write(dir_ko.path().join(".a.txt.aifm-rename-0"), b"HI").unwrap();
        fs::write(dir_ko.path().join("b.txt"), b"KEEP").unwrap();
        fs::write(dir_ko.path().join(".b.txt.aifm-rename-0"), b"TEMP").unwrap();
        let mut nko = Needle3Engine::default();
        assert!(nko.reclaim_rename_orphans(dir_ko.path(), Language::Korean, false));
        let status = nko.status_line().unwrap().to_string();
        assert!(status.contains("되돌"), "{status}");
        assert!(status.contains("따로"), "{status}");
        assert!(status.contains("a.txt"), "{status}");
        assert!(status.contains("b.txt.aifm-orphan"), "{status}");
    }

    /// `.` / `..` / a separator in the intended name are not temps. The first
    /// two are real file names; a separator cannot be, so it is checked on the
    /// parser. An intended path outside the folder is not moved either.
    #[test]
    fn dot_dotdot_and_path_temps_are_not_orphans() {
        assert_eq!(intended_name_from_orphan("...aifm-rename-0"), None);
        assert_eq!(intended_name_from_orphan("....aifm-rename-0"), None);
        assert_eq!(intended_name_from_orphan(".foo/bar.aifm-rename-1"), None);
        assert_eq!(intended_name_from_orphan(".foo\\bar.aifm-rename-2"), None);
        assert_eq!(
            intended_name_from_orphan(".notes.txt.aifm-rename-0"),
            Some("notes.txt")
        );

        let dir = tempfile::tempdir().unwrap();
        let dot = dir.path().join("...aifm-rename-0");
        let dotdot = dir.path().join("....aifm-rename-0");
        fs::write(&dot, b"DOT").unwrap();
        fs::write(&dotdot, b"DOTDOT").unwrap();
        let mut n3 = Needle3Engine::default();
        assert!(!n3.reclaim_rename_orphans(dir.path(), Language::English, false));
        assert!(n3.status_line().is_none());
        assert_eq!(fs::read(&dot).unwrap(), b"DOT");
        assert_eq!(fs::read(&dotdot).unwrap(), b"DOTDOT");
        let mut names = fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(names, ["....aifm-rename-0", "...aifm-rename-0"]);

        let sink = tempfile::tempdir().unwrap();
        let orphan = dir.path().join(".notes.txt.aifm-rename-0");
        fs::write(&orphan, b"HELLO").unwrap();
        let intended = sink.path().join("notes.txt");
        let mut report = OrphanReclaim {
            restored: Vec::new(),
            quarantined: Vec::new(),
            acted: Vec::new(),
            failed: Vec::new(),
            unfinished: false,
        };
        reclaim_one_orphan(
            dir.path(),
            &orphan,
            &intended.display().to_string(),
            &HashSet::new(),
            &mut report,
        );
        assert!(report.restored.is_empty());
        assert!(report.quarantined.is_empty());
        assert_eq!(fs::read(&orphan).unwrap(), b"HELLO");
        assert!(!intended.exists());
    }

    /// Deleting a step above the one being edited keeps that step under the
    /// edit, and the preview is the remaining fold. A later delete does not
    /// move an earlier edit. Deleting the edited step clears it.
    #[test]
    fn deleting_an_earlier_step_keeps_the_later_edit_on_that_step() {
        let (dir, entries) = folder(&["notes_2026.txt"]);
        let src = dir.path().join("notes_2026.txt");
        let mut n3 = Needle3Engine {
            rename_mode: SmartRenameMode::AutoClean,
            rename_custom_find: "2026".into(),
            rename_custom_replace: "1999".into(),
            ..Default::default()
        };
        assert!(n3.add_rename_step(&entries, Language::English));
        n3.rename_custom_find.clear();
        n3.rename_custom_replace.clear();
        n3.rename_custom_prefix = "p_".into();
        assert!(n3.add_rename_step(&entries, Language::English));
        n3.rename_custom_prefix.clear();
        n3.rename_custom_find = "notes".into();
        n3.rename_custom_replace = "memo".into();
        assert!(n3.add_rename_step(&entries, Language::English));
        assert_eq!(
            proposal(&n3, "notes_2026.txt").proposed_name,
            "p_memo_1999.txt"
        );
        assert!(n3.begin_rename_step_edit(2));
        assert!(n3.delete_rename_step(0, &entries, Language::English));
        assert_eq!(n3.rename_steps.len(), 2);
        assert_eq!(n3.rename_step_edit, Some(1));
        assert_eq!(n3.rename_steps[0].prefix, "p_");
        assert!(n3.rename_steps[0].find.is_empty());
        assert_eq!(n3.rename_steps[1].find, "notes");
        assert_eq!(n3.rename_steps[1].replace, "memo");
        assert_eq!(
            proposal(&n3, "notes_2026.txt").proposed_name,
            "p_memo_2026.txt"
        );
        assert_eq!(fs::read(&src).unwrap(), b"x");
        assert!(n3.rename_undo_stack.is_empty());

        n3.rename_custom_replace = "letter".into();
        n3.note_rename_bar_changed(&entries, Language::English);
        assert_eq!(n3.rename_step_edit, Some(1));
        assert_eq!(n3.rename_steps[0].prefix, "p_");
        assert!(n3.rename_steps[0].replace.is_empty());
        assert_eq!(n3.rename_steps[1].replace, "letter");
        assert_eq!(
            proposal(&n3, "notes_2026.txt").proposed_name,
            "p_letter_2026.txt"
        );
        assert_eq!(names_on_disk(dir.path()), ["notes_2026.txt"]);

        let (dir2, entries2) = folder(&["notes_2026.txt"]);
        let mut later = Needle3Engine {
            rename_mode: SmartRenameMode::AutoClean,
            rename_custom_find: "2026".into(),
            rename_custom_replace: "1999".into(),
            ..Default::default()
        };
        assert!(later.add_rename_step(&entries2, Language::English));
        later.rename_custom_find.clear();
        later.rename_custom_replace.clear();
        later.rename_custom_prefix = "p_".into();
        assert!(later.add_rename_step(&entries2, Language::English));
        later.rename_custom_prefix.clear();
        later.rename_custom_find = "notes".into();
        later.rename_custom_replace = "memo".into();
        assert!(later.add_rename_step(&entries2, Language::English));
        assert!(later.begin_rename_step_edit(0));
        assert!(later.delete_rename_step(2, &entries2, Language::English));
        assert_eq!(later.rename_step_edit, Some(0));
        assert_eq!(later.rename_steps[0].replace, "1999");
        later.rename_custom_replace = "2001".into();
        later.note_rename_bar_changed(&entries2, Language::English);
        assert_eq!(later.rename_steps[0].replace, "2001");
        assert_eq!(later.rename_steps[1].prefix, "p_");
        assert_eq!(
            proposal(&later, "notes_2026.txt").proposed_name,
            "p_notes_2001.txt"
        );
        assert!(dir2.path().join("notes_2026.txt").is_file());

        assert!(n3.begin_rename_step_edit(1));
        assert!(n3.delete_rename_step(1, &entries, Language::English));
        assert_eq!(n3.rename_step_edit, None);
        assert_eq!(n3.rename_steps.len(), 1);
        assert_eq!(n3.rename_steps[0].prefix, "p_");
        assert_eq!(
            proposal(&n3, "notes_2026.txt").proposed_name,
            "p_notes_2026.txt"
        );
    }

    fn add_step_button(n3: &mut Needle3Engine) -> (bool, bool) {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let i18n = I18n::new(crate::config::Language::English);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 900.0),
            )),
            time: Some(1.0),
            ..Default::default()
        };
        let entries = Vec::new();
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                n3.render_rename_steps(ui, &entries, &i18n);
            });
        });
        let update = out
            .platform_output
            .accesskit_update
            .expect("AccessKit is on");
        let add = update.nodes.iter().find_map(|(_, node)| {
            (node.role() == egui::accesskit::Role::Button && node.name()? == "Add step")
                .then(|| node.is_disabled())
        });
        let warning = update.nodes.iter().any(|(_, node)| {
            node.name()
                .is_some_and(|name| name.contains("At most 10 steps"))
        });
        (add.expect("Add step button"), warning)
    }

    /// At 10 steps the Add control is disabled and the cap warning is shown.
    /// Nine steps still offer Add. The 11th is already refused by `add_rename_step`.
    #[test]
    fn add_step_is_disabled_when_the_stack_is_full() {
        let mut full = Needle3Engine {
            rename_steps: vec![step(SmartRenameMode::AutoClean, "", "", ""); MAX_RENAME_STEPS],
            ..Default::default()
        };
        let (disabled, warning) = add_step_button(&mut full);
        assert!(disabled);
        assert!(warning);
        assert_eq!(full.rename_steps.len(), MAX_RENAME_STEPS);

        let mut nine = Needle3Engine {
            rename_steps: vec![step(SmartRenameMode::AutoClean, "", "", ""); MAX_RENAME_STEPS - 1],
            ..Default::default()
        };
        let (disabled, warning) = add_step_button(&mut nine);
        assert!(!disabled);
        assert!(!warning);
    }

    /// AutoClean / find-replace reads the session through `session_has`.
    /// A mutant that makes `session_has` return false fails this and
    /// `a_session_apply_stays_marked_after_undo`. On Windows a different ASCII
    /// case is the same file; elsewhere it is not.
    #[test]
    fn find_replace_generate_marks_a_session_path_the_way_the_platform_does() {
        let (_dir, entries) = folder(&["notes_2026.txt"]);
        let path = entries[0].path.clone();
        let mut n3 = Needle3Engine {
            rename_mode: SmartRenameMode::AutoClean,
            rename_custom_find: "2026".into(),
            rename_custom_replace: "1999".into(),
            ..Default::default()
        };
        let other_case = path.parent().unwrap().join("NOTES_2026.TXT");
        n3.rename_session_paths.insert(other_case);
        n3.generate_rename_plan(&entries, Language::English);
        #[cfg(windows)]
        assert!(proposal(&n3, "notes_2026.txt").prior_step_changed);
        #[cfg(not(windows))]
        assert!(!proposal(&n3, "notes_2026.txt").prior_step_changed);

        n3.rename_session_paths.insert(path);
        n3.generate_rename_plan(&entries, Language::English);
        assert!(proposal(&n3, "notes_2026.txt").prior_step_changed);
        assert_eq!(
            proposal(&n3, "notes_2026.txt").proposed_name,
            "notes_1999.txt"
        );
    }

    /// The session set stores the file's current path. A second Apply drops the
    /// previous one and leaves an unrelated mark in place.
    #[test]
    fn a_later_rename_forgets_the_previous_session_path() {
        let mut n3 = Needle3Engine::default();
        let a = PathBuf::from("/tmp/a.txt");
        let b = PathBuf::from("/tmp/b.txt");
        let c = PathBuf::from("/tmp/c.txt");
        let other = PathBuf::from("/tmp/other.txt");
        n3.note_session_rename(Path::new("/tmp/old.txt"), &a);
        n3.note_session_rename(Path::new("/tmp/x.txt"), &other);
        n3.note_session_rename(&a, &b);
        assert!(n3.session_has(&b));
        assert!(n3.session_has(&other));
        assert!(!n3.session_has(&a));
        assert_eq!(n3.rename_session_paths.len(), 2);
        n3.note_session_rename(&b, &c);
        assert!(n3.session_has(&c));
        assert!(!n3.session_has(&b));
        assert!(n3.session_has(&other));
        assert_eq!(n3.rename_session_paths.len(), 2);
        #[cfg(windows)]
        {
            let upper = PathBuf::from(r"C:\dir\Notes.TXT");
            let lower = PathBuf::from(r"C:\dir\notes.txt");
            let next = PathBuf::from(r"C:\dir\next.txt");
            n3.note_session_rename(Path::new(r"C:\dir\old.txt"), &upper);
            n3.note_session_rename(&lower, &next);
            assert!(n3.session_has(&next));
            assert!(!n3.session_has(&upper));
            assert!(!n3.session_has(&lower));
        }
    }

    /// An unticked row is not renamed. `||` flipped to `&&` on the skip would
    /// rename it because the paths differ.
    #[test]
    fn an_unticked_rename_is_not_applied() {
        let (dir, _) = folder(&["a.txt", "b.txt"]);
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        fs::write(&a, b"AAA").unwrap();
        fs::write(&b, b"BBB").unwrap();
        let mut skipped = planned_rename(&a, &dir.path().join("a2.txt"));
        skipped.selected = false;
        let mut n3 = Needle3Engine {
            rename_proposals: vec![skipped, planned_rename(&b, &dir.path().join("b2.txt"))],
            ..Default::default()
        };
        n3.pin_plan_for_test(1, dir.path());
        n3.arm_rename_apply();
        assert_eq!(n3.confirm_rename_apply(Language::English), 1);
        assert_eq!(fs::read(&a).unwrap(), b"AAA");
        assert!(!dir.path().join("a2.txt").exists());
        assert_eq!(fs::read(dir.path().join("b2.txt")).unwrap(), b"BBB");
        assert!(!b.exists());
    }

    /// A failed undo stays on the stack as the pairs that did not move, so a
    /// later undo can finish them. The file that did move is not undone twice.
    #[test]
    fn a_failed_undo_stays_on_the_stack_for_a_later_retry() {
        let (dir, _) = folder(&["a.txt", "b.txt"]);
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        fs::write(&a, b"AAA").unwrap();
        fs::write(&b, b"BBB").unwrap();
        let a2 = dir.path().join("a2.txt");
        let b2 = dir.path().join("b2.txt");
        let mut n3 = Needle3Engine {
            rename_proposals: vec![planned_rename(&a, &a2), planned_rename(&b, &b2)],
            ..Default::default()
        };
        n3.pin_plan_for_test(1, dir.path());
        n3.arm_rename_apply();
        assert_eq!(n3.confirm_rename_apply(Language::English), 2);
        fs::write(&a, b"BLOCK").unwrap();
        assert_eq!(n3.undo_last_rename(Language::English), 1);
        assert_eq!(fs::read(&b).unwrap(), b"BBB");
        assert!(!b2.exists());
        assert_eq!(fs::read(&a2).unwrap(), b"AAA");
        assert_eq!(fs::read(&a).unwrap(), b"BLOCK");
        assert_eq!(n3.rename_undo_stack.len(), 1);
        let status = n3
            .notice_queue
            .views()
            .into_iter()
            .map(|view| view.text)
            .find(|text| text.contains("a2.txt"))
            .expect("the undo failure waits behind the apply line");
        assert!(status.contains("a.txt"), "{status}");
        assert!(!status.contains("b2.txt"), "{status}");
        assert!(
            n3.status_line().unwrap().contains("Renamed"),
            "apply stays until it is closed"
        );
        fs::remove_file(&a).unwrap();
        assert_eq!(n3.undo_last_rename(Language::English), 1);
        assert_eq!(fs::read(&a).unwrap(), b"AAA");
        assert!(!a2.exists());
        assert_eq!(fs::read(&b).unwrap(), b"BBB");
        assert!(!b2.exists());
        assert!(n3.rename_undo_stack.is_empty());
    }

    /// Staging skips a temp that is already on disk and one this batch already
    /// chose. Those bytes stay. The rename still lands on a free temp.
    #[test]
    fn staging_skips_temps_that_exist_or_were_already_chosen() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("notes.txt");
        fs::write(&src, b"NOTES").unwrap();
        let occupied = dir.path().join(".notes.txt.aifm-rename-0");
        fs::write(&occupied, b"KEEP0").unwrap();
        let taken = dir.path().join(".notes.txt.aifm-rename-1");
        let got = fresh_staging_path(&src, &[taken]);
        assert_eq!(got, dir.path().join(".notes.txt.aifm-rename-2"));
        assert_eq!(fs::read(&occupied).unwrap(), b"KEEP0");

        fs::write(dir.path().join(".notes.txt.aifm-rename-1"), b"KEEP1").unwrap();
        fs::write(dir.path().join(".notes.txt.aifm-rename-2"), b"KEEP2").unwrap();
        let done = dir.path().join("done.txt");
        let mut n3 = Needle3Engine {
            rename_proposals: vec![planned_rename(&src, &done)],
            ..Default::default()
        };
        n3.pin_plan_for_test(1, dir.path());
        n3.arm_rename_apply();
        assert_eq!(n3.confirm_rename_apply(Language::English), 1);
        assert_eq!(fs::read(&done).unwrap(), b"NOTES");
        assert!(!src.exists());
        assert_eq!(fs::read(&occupied).unwrap(), b"KEEP0");
        assert_eq!(
            fs::read(dir.path().join(".notes.txt.aifm-rename-1")).unwrap(),
            b"KEEP1"
        );
        assert_eq!(
            fs::read(dir.path().join(".notes.txt.aifm-rename-2")).unwrap(),
            b"KEEP2"
        );
    }

    /// `rename_onto_free` moves onto a free path and refuses one that exists,
    /// including when the caller did not check first.
    #[test]
    fn rename_onto_free_moves_only_when_the_destination_is_free() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("src.txt");
        let free = dir.path().join("free.txt");
        let busy = dir.path().join("busy.txt");
        fs::write(&src, b"SRC").unwrap();
        fs::write(&busy, b"BUSY").unwrap();
        assert!(rename_onto_free(&src, &busy).is_err());
        assert_eq!(fs::read(&src).unwrap(), b"SRC");
        assert_eq!(fs::read(&busy).unwrap(), b"BUSY");
        assert!(rename_onto_free(&src, &free).is_ok());
        assert_eq!(fs::read(&free).unwrap(), b"SRC");
        assert!(!src.exists());
        assert!(rename_onto_free(&free, &free).is_ok());
        assert_eq!(fs::read(&free).unwrap(), b"SRC");
    }

    /// Apply queues its line and ends the visit. Leaving the tab without a
    /// frame must not reclaim, must not mark that line shown or finished,
    /// and the next open still reports the temp behind Apply.
    #[test]
    fn leaving_without_a_frame_after_apply_does_not_reclaim_or_finish() {
        let dir = tempfile::tempdir().unwrap();
        let mut n3 = Needle3Engine::default();
        assert!(!frame_rename_tab(&mut n3, dir.path(), 1));
        let orphan = dir.path().join(".notes.txt.aifm-rename-0");
        fs::write(&orphan, b"HELLO").unwrap();
        assert!(!frame_rename_tab(&mut n3, dir.path(), 1));
        assert!(orphan.is_file());
        assert_eq!(n3.execute_rename_plan(Language::English), 0);
        let apply = n3.status_line().unwrap().to_string();
        assert!(!apply.to_lowercase().contains("aifm"), "{apply}");
        assert!(!n3.notice_queue.front_rendered());
        n3.active_tab = 0;
        n3.end_rename_orphan_visit();
        assert!(orphan.is_file(), "no frame, so the temp is not reclaimed");
        assert_eq!(n3.notice_queue.completed_count(), 0);
        assert!(!n3.notice_queue.front_rendered());
        assert_eq!(n3.status_line(), Some(apply.as_str()));

        assert!(frame_rename_tab(&mut n3, dir.path(), 1));
        assert_eq!(fs::read(dir.path().join("notes.txt")).unwrap(), b"HELLO");
        assert!(!orphan.exists());
        assert_eq!(n3.status_line(), Some(apply.as_str()));
        let reclaim = n3
            .notice_queue
            .views()
            .into_iter()
            .find(|view| view.text.to_lowercase().contains("aifm"))
            .expect("reclaim queued");
        assert!(!reclaim.rendered);
        assert_eq!(n3.notice_queue.completed_count(), 0);
        assert_eq!(n3.notice_queue.place(), Some((1, 2)));
    }

    /// Undo stays in front of a reclaim until its hold elapses, and only after
    /// it was painted. The reclaim is attention, so the timer does not close it.
    #[test]
    fn undo_keeps_its_line_until_the_hold_and_the_reclaim_waits() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        fs::write(&a, b"AAA").unwrap();
        let mut n3 = Needle3Engine {
            rename_proposals: vec![planned_rename(&a, &b)],
            ..Default::default()
        };
        n3.pin_plan_for_test(1, dir.path());
        n3.arm_rename_apply();
        assert!(n3.status_line().is_none(), "confirm is not a notice");
        assert_eq!(n3.confirm_rename_apply(Language::English), 1);
        assert!(!a.exists());
        fs::write(dir.path().join("notes.txt"), b"KEEP").unwrap();
        fs::write(dir.path().join(".notes.txt.aifm-rename-0"), b"TEMP").unwrap();
        assert_eq!(n3.undo_last_rename(Language::English), 1);
        assert_eq!(fs::read(&a).unwrap(), b"AAA");
        assert!(!b.exists());
        assert!(!n3.notice_queue.front_rendered());

        assert!(frame_rename_tab(&mut n3, dir.path(), 1));
        assert_eq!(
            fs::read(dir.path().join("notes.txt.aifm-orphan")).unwrap(),
            b"TEMP"
        );
        assert_eq!(fs::read(dir.path().join("notes.txt")).unwrap(), b"KEEP");
        assert!(n3.status_line().unwrap().contains("Renamed"));
        assert!(n3.notice_queue.complete_front());
        assert!(n3.status_line().unwrap().contains("Reverted"));
        assert!(
            !n3.notice_queue.front_rendered(),
            "undo was covered, so this frame did not paint it"
        );
        assert!(!n3
            .notice_queue
            .close_elapsed(std::time::Instant::now() + std::time::Duration::from_secs(3600)));

        assert!(!frame_rename_tab(&mut n3, dir.path(), 1));
        assert!(n3.notice_queue.front_rendered());
        let shown = n3.notice_queue.front_rendered_at().unwrap();
        assert!(!n3
            .notice_queue
            .close_elapsed(shown + std::time::Duration::from_secs(7)));
        assert!(n3.status_line().unwrap().contains("Reverted"));
        assert!(n3
            .notice_queue
            .close_elapsed(shown + crate::notice_queue::SUCCESS_HOLD));
        let front = n3.status_line().unwrap().to_string();
        assert!(
            front.to_lowercase().contains("aside"),
            "the reclaim was waiting: {front}"
        );
        assert!(!n3.notice_queue.front_rendered());
        assert!(!n3
            .notice_queue
            .close_elapsed(std::time::Instant::now() + std::time::Duration::from_secs(3600)));
        assert!(!frame_rename_tab(&mut n3, dir.path(), 1));
        assert!(n3.notice_queue.front_rendered());
        let shown = n3.notice_queue.front_rendered_at().unwrap();
        assert!(!n3
            .notice_queue
            .close_elapsed(shown + std::time::Duration::from_secs(3600)));
        assert_eq!(fs::read(&a).unwrap(), b"AAA");
        assert_eq!(fs::read(dir.path().join("notes.txt")).unwrap(), b"KEEP");
    }

    /// The slot paints the place in the sequence. Closing is a button, not
    /// something that happens because another notice arrived.
    #[test]
    fn the_rename_window_paints_the_place_of_the_current_notice() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(".notes.txt.aifm-rename-0"), b"HELLO").unwrap();
        let mut n3 = Needle3Engine {
            open_modal: true,
            active_tab: 1,
            ..Default::default()
        };
        assert_eq!(n3.execute_rename_plan(Language::English), 0);
        let ctx = egui::Context::default();
        let heard = crate::ui_kit::heard(&ctx, |ctx| {
            let mut ai = crate::config::AiConfig::default();
            let mut search = crate::search::models::SearchConfig::default();
            let i18n = I18n::new(crate::config::Language::English);
            let _ = n3.render_window(
                ctx,
                dir.path(),
                &[],
                &mut ai,
                &mut search,
                &i18n,
                false,
                &NoticeHide::default(),
            );
        });
        let names: Vec<&str> = heard.iter().map(|(_, name, _)| name.as_str()).collect();
        assert!(names.contains(&"1/2"), "place: {names:?}");
        assert!(names.contains(&"Close"), "{names:?}");
        assert!(names.contains(&"Next"), "{names:?}");
        assert!(
            names.iter().any(|name| name.contains("Renamed")),
            "{names:?}"
        );
        assert_eq!(fs::read(dir.path().join("notes.txt")).unwrap(), b"HELLO");
        assert!(n3.notice_queue.front_rendered());
        assert!(n3.notice_queue.views().iter().any(|view| view
            .text
            .to_lowercase()
            .contains("aifm")
            && !view.rendered));
    }

    /// Exit keeps an unfinished failure and drops a success. Loading that
    /// file restores the text only: the file on disk is not moved or renamed,
    /// and a notice that was closed does not come back.
    #[test]
    fn exit_keeps_only_unfinished_attention_and_restore_does_not_touch_files() {
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("notes.txt");
        fs::write(&notes, b"KEEP").unwrap();
        let store = dir.path().join("pending-notices.json");
        let mut n3 = Needle3Engine::default();
        n3.set_notice_path(Some(store.clone()));
        n3.post_notice(Post {
            kind: NoticeKind::RenameApply,
            class: NoticeClass::Attention,
            persist: true,
            text: "could not move notes.txt".into(),
            dedup: Dedup::Lifetime(vec!["fail:notes".into()]),
            suppress: false,
        });
        n3.post_notice(Post {
            kind: NoticeKind::OrganizeDone,
            class: NoticeClass::Success,
            persist: false,
            text: "organized fine".into(),
            dedup: Dedup::None,
            suppress: false,
        });
        assert!(n3.write_notice_file().is_ok());
        let raw = fs::read_to_string(&store).unwrap();
        assert!(raw.contains("could not move notes.txt"), "{raw}");
        assert!(!raw.contains("organized fine"), "{raw}");
        assert_eq!(fs::read(&notes).unwrap(), b"KEEP");

        let mut next = Needle3Engine::default();
        next.set_notice_path(Some(store.clone()));
        assert!(next.load_notice_file(&NoticeHide::default()).is_none());
        assert_eq!(next.status_line(), Some("could not move notes.txt"));
        assert!(!next.notice_queue.front_rendered());
        assert_eq!(next.notice_queue.completed_count(), 0);
        assert_eq!(fs::read(&notes).unwrap(), b"KEEP");
        assert_eq!(names_on_disk(dir.path()).len(), 2);

        let ctx = egui::Context::default();
        let i18n = I18n::new(crate::config::Language::English);
        let _ = ctx.run(notice_input(Vec::new()), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                next.notice_queue.paint(
                    ui,
                    std::time::Instant::now(),
                    &i18n,
                    &NoticeHide::default(),
                );
            });
        });
        assert!(next.notice_queue.front_rendered());
        assert!(next.notice_queue.complete_front());
        assert!(next.write_notice_file().is_ok());
        assert_eq!(fs::read(&notes).unwrap(), b"KEEP");

        let mut third = Needle3Engine::default();
        third.set_notice_path(Some(store));
        assert!(third.load_notice_file(&NoticeHide::default()).is_none());
        assert!(third.status_line().is_none());
        assert_eq!(fs::read(&notes).unwrap(), b"KEEP");
    }

    /// A damaged notice file is set aside. The folder's files stay, and the
    /// engine does not invent a finished notice from it.
    #[test]
    fn a_damaged_notice_file_is_set_aside_without_moving_user_files() {
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("notes.txt");
        fs::write(&notes, b"KEEP").unwrap();
        let store = dir.path().join("pending-notices.json");
        fs::write(&store, b"{not json").unwrap();
        let mut n3 = Needle3Engine::default();
        n3.set_notice_path(Some(store.clone()));
        let aside = n3
            .load_notice_file(&NoticeHide::default())
            .expect("corrupt");
        assert_eq!(fs::read(&aside).unwrap(), b"{not json");
        assert!(!store.exists());
        assert!(n3.status_line().is_none());
        assert_eq!(n3.notice_queue.completed_count(), 0);
        assert_eq!(fs::read(&notes).unwrap(), b"KEEP");
    }

    #[test]
    fn same_file_bytes_and_read_chunk_cover_the_remaining_edges() {
        let dir = tempfile::tempdir().unwrap();
        let left = dir.path().join("left.bin");
        let right = dir.path().join("right.bin");
        let chunk = 64 * 1024;

        let mut body = vec![3u8; chunk];
        fs::write(&left, &body).unwrap();
        fs::write(&right, &body).unwrap();
        reset_same_file_reads();
        assert!(same_file_bytes(&left, &right));
        assert!(same_file_body_reads() >= 1);

        body.push(4);
        fs::write(&left, &body).unwrap();
        fs::write(&right, &body).unwrap();
        assert!(
            same_file_bytes(&left, &right),
            "one byte past a chunk still matches"
        );

        body[chunk - 1] = 9;
        fs::write(&right, &body).unwrap();
        assert!(
            !same_file_bytes(&left, &right),
            "last byte of the first chunk"
        );
        body[chunk - 1] = 3;
        body[chunk] = 8;
        fs::write(&right, &body).unwrap();
        assert!(
            !same_file_bytes(&left, &right),
            "first byte of the second chunk"
        );

        fs::write(&left, b"").unwrap();
        fs::write(&right, b"").unwrap();
        reset_same_file_reads();
        assert!(same_file_bytes(&left, &right));
        assert!(
            same_file_body_reads() >= 1,
            "empty files still open after the length check"
        );

        let nested = dir.path().join("sub");
        let other = dir.path().join("sub2");
        fs::create_dir(&nested).unwrap();
        fs::create_dir(&other).unwrap();
        reset_same_file_reads();
        assert!(!same_file_bytes(&nested, &other));
        assert_eq!(
            same_file_body_reads(),
            0,
            "a directory is not read as bytes"
        );

        reset_same_file_reads();
        assert!(!same_file_bytes(&left, &dir.path().join("missing.bin")));
        assert_eq!(same_file_body_reads(), 0);

        let interrupted = std::io::Error::new(std::io::ErrorKind::Interrupted, "again");
        let mut left_r = Script {
            steps: vec![Err(interrupted), Ok(vec![1, 2]), Ok(vec![3, 4, 5, 6])],
            at: 0,
        };
        let mut right_r = Script {
            steps: vec![Ok(vec![1, 2, 3, 4, 5, 6])],
            at: 0,
        };
        assert!(streams_match(&mut left_r, &mut right_r));

        let mut broken = Script {
            steps: vec![Err(std::io::Error::other("disk"))],
            at: 0,
        };
        let mut fine = Script {
            steps: vec![Ok(vec![1])],
            at: 0,
        };
        assert!(!streams_match(&mut broken, &mut fine));

        let mut short = Script {
            steps: vec![Ok(vec![1, 2])],
            at: 0,
        };
        let mut longer = Script {
            steps: vec![Ok(vec![1, 2, 3])],
            at: 0,
        };
        assert!(!streams_match(&mut short, &mut longer));

        let mut buf = [0u8; 4];
        let mut pieces = Script {
            steps: vec![Ok(vec![9]), Ok(vec![8, 7]), Ok(vec![6])],
            at: 0,
        };
        assert_eq!(read_chunk(&mut pieces, &mut buf).unwrap(), 4);
        assert_eq!(buf, [9, 8, 7, 6]);
    }

    fn notice_input(events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 400.0),
            )),
            events,
            ..Default::default()
        }
    }

    struct Script {
        steps: Vec<std::io::Result<Vec<u8>>>,
        at: usize,
    }

    /// A failure saved last time is text until the user opens the rename tab.
    /// Loading it does not move the temp. A later successful reclaim answers
    /// that failure without counting it as closed. A different failure stays.
    /// Failing again after that answer is a new open failure.
    #[test]
    fn a_reclaim_that_succeeds_later_answers_the_old_failure_without_closing_it() {
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("keep.txt");
        fs::write(&notes, b"KEEP").unwrap();
        let orphan = dir.path().join(".notes.txt.aifm-rename-0");
        fs::write(&orphan, b"HELLO").unwrap();
        let fingerprint = temp_fingerprint(&orphan);
        let store = dir.path().join("pending-notices.json");

        let mut first = Needle3Engine::default();
        first.set_notice_path(Some(store.clone()));
        first.post_notice(Post {
            kind: NoticeKind::RenameOrphan,
            class: NoticeClass::Attention,
            persist: true,
            text: "could not move .notes.txt.aifm-rename-0".into(),
            dedup: Dedup::Lifetime(vec![format!("fail:{fingerprint}")]),
            suppress: false,
        });
        first.post_notice(Post {
            kind: NoticeKind::RenameApply,
            class: NoticeClass::Attention,
            persist: true,
            text: "could not rename other.txt".into(),
            dedup: Dedup::Lifetime(vec!["fail:other".into()]),
            suppress: false,
        });
        assert!(first.write_notice_file().is_ok());
        assert_eq!(fs::read(&orphan).unwrap(), b"HELLO");
        assert_eq!(fs::read(&notes).unwrap(), b"KEEP");

        let mut next = Needle3Engine::default();
        next.set_notice_path(Some(store.clone()));
        assert!(next.load_notice_file(&NoticeHide::default()).is_none());
        assert_eq!(
            fs::read(&orphan).unwrap(),
            b"HELLO",
            "load does not reclaim"
        );
        assert_eq!(fs::read(&notes).unwrap(), b"KEEP");
        assert!(next.status_line().unwrap().contains("could not move"));
        assert_eq!(next.notice_queue.completed_count(), 0);
        assert!(!next.notice_queue.front_rendered());

        assert!(next.reclaim_rename_orphans(dir.path(), Language::English, false));
        assert_eq!(fs::read(dir.path().join("notes.txt")).unwrap(), b"HELLO");
        assert!(!orphan.exists());
        assert_eq!(fs::read(&notes).unwrap(), b"KEEP");
        assert_eq!(next.notice_queue.completed_count(), 0);
        assert!(next.notice_queue.resolved_count() >= 1);
        let texts: Vec<String> = next
            .notice_queue
            .views()
            .into_iter()
            .map(|view| view.text)
            .collect();
        assert!(
            !texts.iter().any(|text| text.contains("could not move")),
            "{texts:?}"
        );
        assert!(
            texts
                .iter()
                .any(|text| text.contains("could not rename other.txt")),
            "{texts:?}"
        );
        assert!(next.write_notice_file().is_ok());

        let mut third = Needle3Engine::default();
        third.set_notice_path(Some(store));
        assert!(third.load_notice_file(&NoticeHide::default()).is_none());
        assert_eq!(fs::read(&notes).unwrap(), b"KEEP");
        assert_eq!(fs::read(dir.path().join("notes.txt")).unwrap(), b"HELLO");
        let restored: Vec<String> = third
            .notice_queue
            .views()
            .into_iter()
            .map(|view| view.text)
            .collect();
        assert!(
            !restored.iter().any(|text| text.contains("could not move")),
            "{restored:?}"
        );
        assert!(restored.iter().any(|text| text.contains("other.txt")));
        assert_eq!(third.notice_queue.completed_count(), 0);

        third.post_notice(Post {
            kind: NoticeKind::RenameOrphan,
            class: NoticeClass::Attention,
            persist: true,
            text: "could not move .notes.txt.aifm-rename-0 again".into(),
            dedup: Dedup::Lifetime(vec![format!("fail:{fingerprint}")]),
            suppress: false,
        });
        assert!(third
            .notice_queue
            .views()
            .iter()
            .any(|view| view.text.contains("again")));
        assert_eq!(third.notice_queue.completed_count(), 0);
    }

    /// The primary notice file cannot be read. It stays byte for byte.
    /// A new important notice is written beside it and comes back next time.
    /// Loading either file does not move the user's file.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_notice_file_keeps_new_notices_beside_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("notes.txt");
        fs::write(&notes, b"KEEP").unwrap();
        let primary = dir.path().join("pending-notices.json");
        fs::write(&primary, b"ORIGINAL-BYTES").unwrap();
        let mut locked = fs::metadata(&primary).unwrap().permissions();
        locked.set_mode(0o000);
        fs::set_permissions(&primary, locked.clone()).unwrap();
        if !crate::test_perm::skip_unless_unreadable(
            &primary,
            "an_unreadable_notice_file_keeps_new_notices_beside_it",
        ) {
            locked.set_mode(0o600);
            fs::set_permissions(&primary, locked).unwrap();
            return;
        }

        let mut n3 = Needle3Engine::default();
        n3.set_notice_path(Some(primary.clone()));
        assert!(n3.load_notice_file(&NoticeHide::default()).is_none());
        assert!(n3.unreadable_notice_file().is_some());
        n3.post_notice(Post {
            kind: NoticeKind::RenameApply,
            class: NoticeClass::Attention,
            persist: true,
            text: "could not move report.txt".into(),
            dedup: Dedup::Lifetime(vec!["fail:report".into()]),
            suppress: false,
        });
        assert!(
            n3.notice_save_error().is_none(),
            "the beside-file write is a real save: {:?}",
            n3.notice_save_error()
        );
        let held = dir.path().join("pending-notices.json.held");
        assert!(held.is_file());
        let mut open = fs::metadata(&primary).unwrap().permissions();
        open.set_mode(0o600);
        fs::set_permissions(&primary, open.clone()).unwrap();
        assert_eq!(fs::read(&primary).unwrap(), b"ORIGINAL-BYTES");
        assert_eq!(fs::read(&notes).unwrap(), b"KEEP");
        assert!(std::fs::read_to_string(&held)
            .unwrap()
            .contains("could not move report.txt"));

        locked.set_mode(0o000);
        fs::set_permissions(&primary, locked).unwrap();
        let mut next = Needle3Engine::default();
        next.set_notice_path(Some(primary.clone()));
        assert!(next.load_notice_file(&NoticeHide::default()).is_none());
        assert!(next.held_notices_restored());
        assert_eq!(next.status_line(), Some("could not move report.txt"));
        assert_eq!(next.notice_queue.completed_count(), 0);
        assert!(!next.notice_queue.front_rendered());
        open.set_mode(0o600);
        fs::set_permissions(&primary, open).unwrap();
        assert_eq!(fs::read(&primary).unwrap(), b"ORIGINAL-BYTES");
        assert_eq!(fs::read(&notes).unwrap(), b"KEEP");
    }

    /// When the beside-file cannot be written either, the user gets an
    /// attention warning and the save is not reported as a success.
    #[cfg(unix)]
    #[test]
    fn a_notice_that_cannot_be_saved_warns_and_leaves_the_original() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("notes.txt");
        fs::write(&notes, b"KEEP").unwrap();
        let primary = dir.path().join("pending-notices.json");
        fs::write(&primary, b"ORIGINAL-BYTES").unwrap();
        let mut locked = fs::metadata(&primary).unwrap().permissions();
        locked.set_mode(0o000);
        fs::set_permissions(&primary, locked.clone()).unwrap();
        let Some(_readonly) = crate::test_perm::readonly_dir_or_skip(
            dir.path(),
            "a_notice_that_cannot_be_saved_warns_and_leaves_the_original",
        ) else {
            return;
        };

        let mut n3 = Needle3Engine::default();
        n3.set_notice_path(Some(primary.clone()));
        assert!(n3.load_notice_file(&NoticeHide::default()).is_none());
        n3.post_notice(Post {
            kind: NoticeKind::RenameApply,
            class: NoticeClass::Attention,
            persist: true,
            text: "could not move report.txt".into(),
            dedup: Dedup::Lifetime(vec!["fail:report".into()]),
            suppress: false,
        });
        let err = n3.write_notice_file().unwrap_err();
        assert!(n3.notice_save_error().is_some(), "{err}");
        assert_eq!(n3.notice_queue.completed_count(), 0);
        let texts: Vec<String> = n3
            .notice_queue
            .views()
            .into_iter()
            .map(|view| view.text)
            .collect();
        assert!(
            texts
                .iter()
                .any(|text| text.contains("could not move report.txt")),
            "{texts:?}"
        );
        assert!(
            texts.iter().any(|text| text.contains("쓰지 못했습니다")),
            "{texts:?}"
        );
        assert!(
            texts.iter().all(|text| !text.contains("저장했습니다")),
            "{texts:?}"
        );

        let mut frozen = fs::metadata(dir.path()).unwrap().permissions();
        frozen.set_mode(0o755);
        fs::set_permissions(dir.path(), frozen).unwrap();
        locked.set_mode(0o600);
        fs::set_permissions(&primary, locked).unwrap();
        assert_eq!(fs::read(&primary).unwrap(), b"ORIGINAL-BYTES");
        assert_eq!(fs::read(&notes).unwrap(), b"KEEP");
        assert!(!dir.path().join("pending-notices.json.held").exists());
    }

    #[test]
    fn a_shown_success_closes_on_a_later_frame_without_a_click() {
        let dir = tempfile::tempdir().unwrap();
        let mut n3 = Needle3Engine {
            open_modal: true,
            ..Default::default()
        };
        let start = Instant::now();
        n3.notice_clock = Some(start);
        n3.post_notice(Post {
            kind: NoticeKind::OrganizeDone,
            class: NoticeClass::Success,
            persist: false,
            text: "organized fine".into(),
            dedup: Dedup::None,
            suppress: false,
        });
        n3.post_notice(Post {
            kind: NoticeKind::RenameApply,
            class: NoticeClass::Attention,
            persist: true,
            text: "could not move notes.txt".into(),
            dedup: Dedup::None,
            suppress: false,
        });
        let _ = render_notice_frame(&mut n3, dir.path());
        assert_eq!(n3.status_line(), Some("organized fine"));
        assert!(n3.front_notice_rendered());
        let delay = n3
            .notice_queue
            .success_repaint_after(start)
            .expect("a painted success schedules its own wake");
        assert!(delay <= crate::notice_queue::SUCCESS_HOLD);
        assert!(delay > Duration::from_secs(7));
        n3.notice_clock = Some(start + Duration::from_secs(7));
        let _ = render_notice_frame(&mut n3, dir.path());
        assert_eq!(n3.status_line(), Some("organized fine"));
        assert_eq!(n3.notice_queue.completed_count(), 0);
        n3.notice_clock = Some(start + crate::notice_queue::SUCCESS_HOLD);
        let _ = render_notice_frame(&mut n3, dir.path());
        assert_eq!(n3.status_line(), Some("could not move notes.txt"));
        assert!(n3.front_notice_rendered());
        assert_eq!(n3.notice_queue.completed_count(), 1);
        n3.notice_clock = Some(start + Duration::from_secs(3_600));
        let _ = render_notice_frame(&mut n3, dir.path());
        assert_eq!(n3.status_line(), Some("could not move notes.txt"));
        assert_eq!(n3.notice_queue.completed_count(), 1);
        assert!(n3
            .notice_queue
            .success_repaint_after(n3.notice_now())
            .is_none());
    }

    fn render_notice_frame(n3: &mut Needle3Engine, dir: &Path) -> bool {
        let ctx = egui::Context::default();
        let changed = std::cell::Cell::new(false);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            ..Default::default()
        };
        let mut ai = crate::config::AiConfig::default();
        let mut search = crate::search::models::SearchConfig::default();
        let i18n = I18n::new(crate::config::Language::English);
        let _ = ctx.run(input, |ctx| {
            changed.set(n3.render_window(
                ctx,
                dir,
                &[],
                &mut ai,
                &mut search,
                &i18n,
                false,
                &NoticeHide::default(),
            ));
        });
        changed.get()
    }

    #[test]
    fn a_conflict_scan_reports_its_result_before_the_template_line() {
        let mut n3 = Needle3Engine::default();
        n3.scan_folder_for_conflicts(&[], Language::English);
        let texts = n3.queued_notice_texts();
        assert!(
            texts[0].contains("No duplicate"),
            "the scan result is first: {texts:?}"
        );
        assert!(
            texts[1].contains("Applied built-in conflict template"),
            "the template line waits behind the result: {texts:?}"
        );
    }

    fn attention_json(text: &str, key: &str) -> String {
        format!(
            r#"{{"kind":"rename_apply","class":"attention","text":"{text}","dedup":["{key}"]}}"#
        )
    }

    fn load_announced(path: &Path) -> Needle3Engine {
        let mut n3 = Needle3Engine::default();
        n3.set_notice_language(crate::config::Language::Korean);
        n3.set_notice_path(Some(path.to_path_buf()));
        assert!(
            n3.load_notice_file(&NoticeHide::default()).is_none(),
            "a backup that did not move the original does not return an aside path"
        );
        if let Some(text) = n3.backup_failure_notice() {
            n3.announce_persisted_issue("store:backup", text);
        }
        n3
    }

    fn assert_notice_bytes(path: &Path, expected: &[u8]) {
        assert_eq!(
            fs::read(path).unwrap(),
            expected,
            "notice bytes at {} changed",
            path.display()
        );
    }

    /// Damaged original, and every aside name is already taken. Startup
    /// queues the backup failure, auto-save and an explicit save both run,
    /// and a new warning is kept beside the original. The original and the
    /// existing backups stay byte for byte, including across restart.
    #[test]
    fn exhausted_aside_names_do_not_let_a_save_replace_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("keep.txt");
        fs::write(&notes, b"KEEP").unwrap();
        let store = dir.path().join("pending-notices.json");
        let original = b"ORIGINAL-DAMAGED";
        fs::write(&store, original).unwrap();
        fs::write(dir.path().join("pending-notices.json.corrupt"), b"seed-0").unwrap();
        fs::write(
            dir.path().join("pending-notices.json.9999.corrupt"),
            b"seed-9999",
        )
        .unwrap();
        for n in 1..9_999u32 {
            fs::write(
                dir.path().join(format!("pending-notices.json.{n}.corrupt")),
                format!("seed-{n}"),
            )
            .unwrap();
        }

        let mut n3 = load_announced(&store);
        assert!(n3.unreadable_notice_file().is_none());
        assert!(n3
            .queued_notice_texts()
            .iter()
            .any(|text| text.contains("덮지 않았습니다")));
        assert!(!n3.front_notice_rendered());
        assert!(n3.write_notice_file().is_ok());
        n3.post_notice(Post {
            kind: NoticeKind::RenameApply,
            class: NoticeClass::Attention,
            persist: true,
            text: "could not move report.txt".into(),
            dedup: Dedup::Lifetime(vec!["fail:report".into()]),
            suppress: false,
        });
        assert!(n3.write_notice_file().is_ok());
        assert_notice_bytes(&store, original);
        assert_notice_bytes(&dir.path().join("pending-notices.json.corrupt"), b"seed-0");
        assert_notice_bytes(
            &dir.path().join("pending-notices.json.9999.corrupt"),
            b"seed-9999",
        );
        assert_eq!(fs::read(&notes).unwrap(), b"KEEP");
        let held = dir.path().join("pending-notices.json.held");
        let held_bytes = fs::read_to_string(&held).unwrap();
        assert!(
            held_bytes.contains("could not move report.txt"),
            "{held_bytes}"
        );
        assert!(held_bytes.contains("덮지 않았습니다"), "{held_bytes}");
        assert!(
            !fs::read_to_string(&store).unwrap().contains("덮지"),
            "the original must not contain the sentence that says it was not overwritten"
        );

        for _ in 0..2 {
            let again = load_announced(&store);
            let texts = again.queued_notice_texts();
            assert!(texts.iter().any(|text| text.contains("덮지 않았습니다")));
            assert!(texts.iter().any(|text| text.contains("report.txt")));
            assert_notice_bytes(&store, original);
            assert_notice_bytes(&dir.path().join("pending-notices.json.corrupt"), b"seed-0");
            assert_eq!(fs::read(&notes).unwrap(), b"KEEP");
        }
    }

    /// The directory cannot accept a backup name or a side file. The
    /// original and the existing backup stay, and the failure is explicit.
    #[cfg(unix)]
    #[test]
    fn a_permission_failure_does_not_let_a_save_replace_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("keep.txt");
        fs::write(&notes, b"KEEP").unwrap();
        let store = dir.path().join("pending-notices.json");
        let backup = dir.path().join("pending-notices.json.corrupt");
        let original = b"ORIGINAL-DAMAGED";
        fs::write(&store, original).unwrap();
        fs::write(&backup, b"KEEP-BACKUP").unwrap();
        let Some(_readonly) = crate::test_perm::readonly_dir_or_skip(
            dir.path(),
            "a_permission_failure_does_not_let_a_save_replace_the_original",
        ) else {
            return;
        };

        let mut n3 = load_announced(&store);
        let err = n3.write_notice_file().unwrap_err();
        assert!(n3.notice_save_error().is_some(), "{err}");
        n3.post_notice(Post {
            kind: NoticeKind::RenameApply,
            class: NoticeClass::Attention,
            persist: true,
            text: "could not move report.txt".into(),
            dedup: Dedup::Lifetime(vec!["fail:report".into()]),
            suppress: false,
        });
        assert!(n3.write_notice_file().is_err());
        let texts = n3.queued_notice_texts();
        assert!(texts.iter().any(|text| text.contains("덮지 않았습니다")));
        assert!(texts.iter().any(|text| text.contains("쓰지 못했습니다")));
        assert!(texts.iter().any(|text| text.contains("report.txt")));
        assert_notice_bytes(&store, original);
        assert_notice_bytes(&backup, b"KEEP-BACKUP");
        assert!(!dir.path().join("pending-notices.json.held").exists());
        assert_eq!(fs::read(&notes).unwrap(), b"KEEP");
        assert!(
            !fs::read_to_string(&store).unwrap().contains("덮지"),
            "the warning must not have been written into the original"
        );

        let again = load_announced(&store);
        assert!(again
            .queued_notice_texts()
            .iter()
            .any(|text| text.contains("덮지 않았습니다")));
        assert!(
            !again
                .queued_notice_texts()
                .iter()
                .any(|text| text.contains("report.txt")),
            "a warning that could not be written does not reappear as a saved notice"
        );
        assert_notice_bytes(&store, original);
        assert_notice_bytes(&backup, b"KEEP-BACKUP");
        assert_eq!(fs::read(&notes).unwrap(), b"KEEP");
    }

    /// Copying the damaged file fails before any byte is moved. The original
    /// path stays what it was, the existing backup stays, and a new warning
    /// is written beside it.
    #[test]
    fn a_copy_failure_does_not_let_a_save_replace_the_original() {
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("keep.txt");
        fs::write(&notes, b"KEEP").unwrap();
        let store = dir.path().join("pending-notices.json");
        fs::create_dir(&store).unwrap();
        let payload = store.join("payload");
        fs::write(&payload, b"ORIGINAL-DAMAGED").unwrap();
        let backup = dir.path().join("pending-notices.json.corrupt");
        fs::write(&backup, b"KEEP-BACKUP").unwrap();

        let mut n3 = load_announced(&store);
        assert!(n3.backup_failure_notice().is_some());
        assert!(n3.write_notice_file().is_ok());
        n3.post_notice(Post {
            kind: NoticeKind::RenameApply,
            class: NoticeClass::Attention,
            persist: true,
            text: "could not move report.txt".into(),
            dedup: Dedup::Lifetime(vec!["fail:report".into()]),
            suppress: false,
        });
        assert!(n3.write_notice_file().is_ok());
        assert!(store.is_dir(), "the original path is still the directory");
        assert_eq!(fs::read(&payload).unwrap(), b"ORIGINAL-DAMAGED");
        assert_notice_bytes(&backup, b"KEEP-BACKUP");
        assert_eq!(fs::read(&notes).unwrap(), b"KEEP");
        let held = fs::read_to_string(dir.path().join("pending-notices.json.held")).unwrap();
        assert!(held.contains("report.txt"), "{held}");
        assert!(held.contains("덮지 않았습니다"), "{held}");

        let again = load_announced(&store);
        assert!(again
            .queued_notice_texts()
            .iter()
            .any(|text| text.contains("report.txt")));
        assert!(store.is_dir());
        assert_eq!(fs::read(&payload).unwrap(), b"ORIGINAL-DAMAGED");
        assert_notice_bytes(&backup, b"KEEP-BACKUP");
    }

    /// An old primary and a generation-0 side file. Resolving a failure and
    /// saving must keep that failure from returning on later starts, including
    /// when the old side file is still on disk. A warning that was only in
    /// the side file stays.
    #[test]
    fn an_old_primary_and_generation_zero_side_file_do_not_revive_a_resolved_failure() {
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("keep.txt");
        fs::write(&notes, b"KEEP").unwrap();
        let store = dir.path().join("pending-notices.json");
        let held = dir.path().join("pending-notices.json.held");
        let old_primary = format!(
            r#"{{"version":1,"pending":[{},{}]}}"#,
            attention_json("could not move a", "fail:a"),
            attention_json("still open other", "fail:other"),
        );
        let old_held = format!(
            r#"{{"version":1,"pending":[{},{}]}}"#,
            attention_json("could not move a", "fail:a"),
            attention_json("kept only in the side file", "fail:unique"),
        );
        fs::write(&store, &old_primary).unwrap();
        fs::write(&held, &old_held).unwrap();

        let mut n3 = Needle3Engine::default();
        n3.set_notice_path(Some(store.clone()));
        assert!(n3.load_notice_file(&NoticeHide::default()).is_none());
        let first = n3.queued_notice_texts();
        assert!(first.iter().any(|text| text.contains("could not move a")));
        assert!(first.iter().any(|text| text.contains("still open other")));
        assert!(first
            .iter()
            .any(|text| text.contains("kept only in the side file")));
        n3.post_notice(Post {
            kind: NoticeKind::RenameOrphan,
            class: NoticeClass::Success,
            persist: false,
            text: "restored a".into(),
            dedup: Dedup::Lifetime(vec!["ok:a".into()]),
            suppress: false,
        });
        assert!(n3.write_notice_file().is_ok());
        let committed = fs::read(&store).unwrap();
        let committed_text = String::from_utf8(committed.clone()).unwrap();
        assert!(
            committed_text.contains("kept only in the side file"),
            "{committed_text}"
        );
        assert!(committed_text.contains("absorbed_zero"), "{committed_text}");
        fs::write(&held, &old_held).unwrap();

        for _ in 0..2 {
            let mut next = Needle3Engine::default();
            next.set_notice_path(Some(store.clone()));
            assert!(next.load_notice_file(&NoticeHide::default()).is_none());
            let texts = next.queued_notice_texts();
            assert!(
                !texts.iter().any(|text| text.contains("could not move a")),
                "{texts:?}"
            );
            assert!(texts.iter().any(|text| text.contains("still open other")));
            assert!(texts
                .iter()
                .any(|text| text.contains("kept only in the side file")));
            assert_eq!(
                texts
                    .iter()
                    .filter(|text| text.contains("kept only"))
                    .count(),
                1,
                "{texts:?}"
            );
            assert!(next.write_notice_file().is_ok());
            fs::write(&held, &old_held).unwrap();
            assert_eq!(fs::read(&notes).unwrap(), b"KEEP");
        }
    }

    /// The old primary already omitted a failure, and the generation-0 side
    /// file still has it plus a warning the primary never stored. The warning
    /// is kept. After this session resolves the failure and saves, the
    /// leftover side file does not bring the failure back.
    #[test]
    fn a_generation_zero_side_file_keeps_its_own_warning_after_a_failure_is_resolved() {
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("keep.txt");
        fs::write(&notes, b"KEEP").unwrap();
        let store = dir.path().join("pending-notices.json");
        let held = dir.path().join("pending-notices.json.held");
        let old_primary = format!(
            r#"{{"version":1,"pending":[{}]}}"#,
            attention_json("still open other", "fail:other"),
        );
        let old_held = format!(
            r#"{{"version":1,"pending":[{},{}]}}"#,
            attention_json("could not move a", "fail:a"),
            attention_json("kept only in the side file", "fail:unique"),
        );
        fs::write(&store, &old_primary).unwrap();
        fs::write(&held, &old_held).unwrap();

        let mut n3 = Needle3Engine::default();
        n3.set_notice_path(Some(store.clone()));
        assert!(n3.load_notice_file(&NoticeHide::default()).is_none());
        let first = n3.queued_notice_texts();
        assert!(
            first.iter().any(|text| text.contains("could not move a")),
            "without a retired record this copy is kept, not discarded: {first:?}"
        );
        assert!(first
            .iter()
            .any(|text| text.contains("kept only in the side file")));
        n3.post_notice(Post {
            kind: NoticeKind::RenameOrphan,
            class: NoticeClass::Success,
            persist: false,
            text: "restored a".into(),
            dedup: Dedup::Lifetime(vec!["ok:a".into()]),
            suppress: false,
        });
        assert!(n3.write_notice_file().is_ok());
        fs::write(&held, &old_held).unwrap();

        for _ in 0..2 {
            let mut next = Needle3Engine::default();
            next.set_notice_path(Some(store.clone()));
            assert!(next.load_notice_file(&NoticeHide::default()).is_none());
            let texts = next.queued_notice_texts();
            assert!(!texts.iter().any(|text| text.contains("could not move a")));
            assert!(texts.iter().any(|text| text.contains("still open other")));
            assert!(texts
                .iter()
                .any(|text| text.contains("kept only in the side file")));
            assert!(next.write_notice_file().is_ok());
            fs::write(&held, &old_held).unwrap();
            assert_eq!(fs::read(&notes).unwrap(), b"KEEP");
        }
    }

    /// The primary can be read and cannot be written. The new warning and
    /// the resolution go to the side file. A later start does not bring the
    /// resolved failure back, and the primary bytes stay.
    #[cfg(unix)]
    #[test]
    fn a_readable_primary_that_cannot_be_written_keeps_new_warnings_beside_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("keep.txt");
        fs::write(&notes, b"KEEP").unwrap();
        let store = dir.path().join("pending-notices.json");
        let body = format!(
            r#"{{"version":1,"pending":[{},{}]}}"#,
            attention_json("could not move a", "fail:a"),
            attention_json("still open other", "fail:other"),
        );
        fs::write(&store, &body).unwrap();
        let mut readonly = fs::metadata(&store).unwrap().permissions();
        readonly.set_mode(0o444);
        fs::set_permissions(&store, readonly).unwrap();

        let mut n3 = Needle3Engine::default();
        n3.set_notice_path(Some(store.clone()));
        assert!(n3.load_notice_file(&NoticeHide::default()).is_none());
        assert!(n3.unreadable_notice_file().is_none());
        n3.post_notice(Post {
            kind: NoticeKind::RenameOrphan,
            class: NoticeClass::Success,
            persist: false,
            text: "restored a".into(),
            dedup: Dedup::Lifetime(vec!["ok:a".into()]),
            suppress: false,
        });
        n3.post_notice(Post {
            kind: NoticeKind::RenameApply,
            class: NoticeClass::Attention,
            persist: true,
            text: "could not move c".into(),
            dedup: Dedup::Lifetime(vec!["fail:c".into()]),
            suppress: false,
        });
        assert!(n3.write_notice_file().is_ok());
        assert_eq!(fs::read(&store).unwrap(), body.as_bytes());
        assert_eq!(fs::read(&notes).unwrap(), b"KEEP");
        let held = dir.path().join("pending-notices.json.held");
        assert!(held.is_file());

        for _ in 0..2 {
            let mut next = Needle3Engine::default();
            next.set_notice_path(Some(store.clone()));
            assert!(next.load_notice_file(&NoticeHide::default()).is_none());
            let texts = next.queued_notice_texts();
            assert!(!texts.iter().any(|text| text.contains("could not move a")));
            assert!(texts.iter().any(|text| text.contains("still open other")));
            assert!(texts.iter().any(|text| text.contains("could not move c")));
            assert_eq!(fs::read(&store).unwrap(), body.as_bytes());
            assert_eq!(fs::read(&notes).unwrap(), b"KEEP");
        }
    }

    /// When the primary and the side file both cannot be written, the new
    /// warning stays in memory and neither file changes.
    #[cfg(unix)]
    #[test]
    fn a_primary_and_side_file_that_cannot_be_written_stay_unchanged() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("keep.txt");
        fs::write(&notes, b"KEEP").unwrap();
        let store = dir.path().join("pending-notices.json");
        let body = format!(
            r#"{{"version":1,"pending":[{}]}}"#,
            attention_json("still open other", "fail:other"),
        );
        fs::write(&store, &body).unwrap();
        let mut readonly = fs::metadata(&store).unwrap().permissions();
        readonly.set_mode(0o444);
        fs::set_permissions(&store, readonly).unwrap();
        let Some(_readonly) = crate::test_perm::readonly_dir_or_skip(
            dir.path(),
            "a_primary_and_side_file_that_cannot_be_written_stay_unchanged",
        ) else {
            return;
        };

        let mut n3 = Needle3Engine::default();
        n3.set_notice_path(Some(store.clone()));
        assert!(n3.load_notice_file(&NoticeHide::default()).is_none());
        n3.post_notice(Post {
            kind: NoticeKind::RenameApply,
            class: NoticeClass::Attention,
            persist: true,
            text: "could not move c".into(),
            dedup: Dedup::Lifetime(vec!["fail:c".into()]),
            suppress: false,
        });
        let err = n3.write_notice_file().unwrap_err();
        assert!(n3.notice_save_error().is_some(), "{err}");
        assert!(n3
            .queued_notice_texts()
            .iter()
            .any(|text| text.contains("쓰지 못했습니다")));
        assert!(n3
            .queued_notice_texts()
            .iter()
            .any(|text| text.contains("could not move c")));

        let mut open = fs::metadata(dir.path()).unwrap().permissions();
        open.set_mode(0o755);
        fs::set_permissions(dir.path(), open).unwrap();
        assert_eq!(fs::read(&store).unwrap(), body.as_bytes());
        assert!(!dir.path().join("pending-notices.json.held").exists());
        assert_eq!(fs::read(&notes).unwrap(), b"KEEP");
    }

    /// Primary commit is the authority. A `.held` file from an older
    /// generation, left behind because it could not be deleted or the
    /// process ended first, does not bring a resolved failure back.
    /// A warning that was never in that commit stays. Repeating the load
    /// does not duplicate or drop it, and no user file is moved.
    #[test]
    fn a_stale_held_file_does_not_revive_a_resolved_failure() {
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("keep.txt");
        fs::write(&notes, b"KEEP").unwrap();
        let store = dir.path().join("pending-notices.json");
        let held = dir.path().join("pending-notices.json.held");
        let old_held = format!(
            "{{\"version\":1,\"generation\":1,\"absorbed_held\":0,\"retired\":[],\"pending\":[{},{}]}}",
            attention_json("could not move a", "fail:a"),
            attention_json("still open other", "fail:other"),
        );
        fs::write(&held, &old_held).unwrap();

        let mut n3 = Needle3Engine::default();
        n3.set_notice_path(Some(store.clone()));
        assert!(n3.load_notice_file(&NoticeHide::default()).is_none());
        assert_eq!(fs::read(&notes).unwrap(), b"KEEP");
        n3.post_notice(Post {
            kind: NoticeKind::RenameOrphan,
            class: NoticeClass::Success,
            persist: false,
            text: "restored a".into(),
            dedup: Dedup::Lifetime(vec!["ok:a".into()]),
            suppress: false,
        });
        assert_eq!(n3.notice_queue.resolved_count(), 1);
        assert_eq!(n3.notice_queue.completed_count(), 0);
        assert!(n3.write_notice_file().is_ok());
        let committed = fs::read(&store).unwrap();
        assert!(
            !held.exists() || fs::read(&held).unwrap() != old_held.as_bytes(),
            "a successful delete may remove the side file"
        );
        // Delete failed, or the process ended before the delete: the old
        // side file is still the bytes from before the commit.
        fs::write(&held, &old_held).unwrap();
        assert_eq!(fs::read(&store).unwrap(), committed);
        assert_eq!(fs::read(&notes).unwrap(), b"KEEP");

        let mut next = Needle3Engine::default();
        next.set_notice_path(Some(store.clone()));
        assert!(next.load_notice_file(&NoticeHide::default()).is_none());
        let texts = next.queued_notice_texts();
        assert!(
            !texts.iter().any(|text| text.contains("could not move a")),
            "{texts:?}"
        );
        assert!(
            texts.iter().any(|text| text.contains("still open other")),
            "{texts:?}"
        );
        assert_eq!(
            texts
                .iter()
                .filter(|text| text.contains("still open"))
                .count(),
            1
        );
        assert_eq!(next.notice_queue.completed_count(), 0);
        assert!(!next.front_notice_rendered());
        assert_eq!(fs::read(&notes).unwrap(), b"KEEP");

        assert!(next.write_notice_file().is_ok());
        fs::write(&held, &old_held).unwrap();
        let mut third = Needle3Engine::default();
        third.set_notice_path(Some(store));
        assert!(third.load_notice_file(&NoticeHide::default()).is_none());
        let again = third.queued_notice_texts();
        assert_eq!(
            again
                .iter()
                .filter(|text| text.contains("still open"))
                .count(),
            1,
            "{again:?}"
        );
        assert!(!again.iter().any(|text| text.contains("could not move a")));
        assert_eq!(fs::read(&notes).unwrap(), b"KEEP");
    }

    /// Removing the side file can fail. The primary commit still stands,
    /// and the next load does not resurrect what that commit dropped.
    #[cfg(unix)]
    #[test]
    fn a_failed_held_delete_leaves_the_primary_commit_in_force() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("keep.txt");
        fs::write(&notes, b"KEEP").unwrap();
        let store = dir.path().join("pending-notices.json");
        let held = dir.path().join("pending-notices.json.held");
        fs::write(&held, b"OLD-HELD").unwrap();
        fs::write(&store, b"PRIMARY").unwrap();
        let Some(_readonly) = crate::test_perm::readonly_dir_or_skip(
            dir.path(),
            "a_failed_held_delete_leaves_the_primary_commit_in_force",
        ) else {
            return;
        };

        let n3 = Needle3Engine {
            notice_path: Some(store.clone()),
            ..Default::default()
        };
        let err = n3.discard_held_file().unwrap_err();
        assert!(!err.is_empty());
        let mut frozen = fs::metadata(dir.path()).unwrap().permissions();
        frozen.set_mode(0o755);
        fs::set_permissions(dir.path(), frozen).unwrap();
        assert_eq!(fs::read(&held).unwrap(), b"OLD-HELD");
        assert_eq!(fs::read(&store).unwrap(), b"PRIMARY");
        assert_eq!(fs::read(&notes).unwrap(), b"KEEP");
    }

    fn plan_rows(engine: &Needle3Engine) -> Vec<(String, String, crate::classify::Source, String)> {
        engine
            .organize_proposals
            .iter()
            .map(|p| {
                (
                    p.file_name.clone(),
                    p.target_subfolder.clone(),
                    p.source,
                    p.reason.clone(),
                )
            })
            .collect()
    }

    /// Polls a planted answer into `held_classify` and leaves it there.
    fn hold_planted_answer(window_id: usize) -> Needle3Engine {
        let mut engine = Needle3Engine::default();
        engine.set_open_windows(&[window_id]);
        engine.postpone_screen = true;
        engine.plant_classify_answer(window_id, "FromAi", "AI-NOTE");
        let mut cfg = crate::config::AiConfig::default();
        engine.poll_organize_classify(&mut cfg, Language::Korean);
        assert!(
            engine.held_classify.is_some(),
            "the answer was not held for the open window"
        );
        assert!(engine.organize_job.is_none());
        assert_eq!(engine.organize_proposals[0].target_subfolder, "Rules");
        assert_eq!(engine.organize_proposals[0].file_name, "a.txt");
        engine
    }

    fn button_disabled(engine: &mut Needle3Engine, name: &str) -> bool {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let i18n = I18n::new(crate::config::Language::Korean);
        let dir = std::env::temp_dir();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            time: Some(1.0),
            ..Default::default()
        };
        let entries = Vec::new();
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = engine.render_organize_tab(ui, &dir, &entries, &i18n);
            });
        });
        let update = out
            .platform_output
            .accesskit_update
            .expect("AccessKit is on");
        update
            .nodes
            .iter()
            .find_map(|(_, node)| {
                (node.role() == egui::accesskit::Role::Button && node.name()? == name)
                    .then(|| node.is_disabled())
            })
            .unwrap_or_else(|| panic!("button {name} was not in the tree"))
    }

    /// While the answer is held, execute does not move the file and regenerate
    /// does not replace the plan. Both of those buttons stay off.
    #[test]
    fn a_held_classify_answer_blocks_execute_and_regenerate() {
        let mut engine = hold_planted_answer(4);
        assert!(
            engine.organize_classifying(),
            "a held answer must count as classifying"
        );
        let scratch = tempfile::tempdir().unwrap();
        let src = scratch.path().join("a.txt");
        fs::write(&src, b"data").unwrap();
        engine.organize_proposals[0].source_path = src.clone();
        engine.organize_proposals[0].target_path = scratch.path().join("Rules").join("a.txt");

        assert!(
            button_disabled(&mut engine, "현재 폴더 분석 및 분류 계획 생성"),
            "regenerate stayed enabled while the answer was held"
        );
        assert!(
            button_disabled(&mut engine, "선택한 파일 자동 폴더 분류 실행"),
            "execute stayed enabled while the answer was held"
        );

        assert_eq!(engine.execute_organize_plan(Language::Korean), 0);
        assert!(
            src.is_file(),
            "execute moved the file before the AI folder was applied"
        );
        assert!(!scratch.path().join("Rules").join("a.txt").exists());
        assert_eq!(engine.organize_proposals[0].file_name, "a.txt");
        assert_eq!(engine.organize_proposals[0].target_subfolder, "Rules");
        assert!(
            engine
                .queued_notice_texts()
                .iter()
                .any(|text| text.contains("끝난 뒤")),
            "execute did not say to wait: {:?}",
            engine.queued_notice_texts()
        );

        let (dir, entries) = folder(&["b.txt", "c.txt"]);
        engine.generate_organize_plan(dir.path(), &entries, Language::Korean);
        assert_eq!(
            engine
                .organize_proposals
                .iter()
                .map(|p| p.file_name.clone())
                .collect::<Vec<_>>(),
            vec!["a.txt".to_string()],
            "regenerate replaced the plan while the answer was held"
        );
        assert!(engine.organize_classifying());
        assert!(engine.held_classify.is_some());

        engine.flush_held_results(&egui::Context::default(), &[], Language::Korean);
        assert_eq!(engine.organize_proposals[0].file_name, "a.txt");
        assert_eq!(engine.organize_proposals[0].target_subfolder, "FromAi");
        assert_eq!(
            engine.organize_proposals[0].source,
            crate::classify::Source::D1Local
        );
        assert_eq!(engine.organize_note.as_deref(), Some("AI-NOTE"));
        assert!(
            src.is_file(),
            "the file was moved after the answer was applied"
        );
        assert!(!engine.organize_classifying());
    }

    /// Regenerate builds a new plan of the same length. The held guess must not
    /// land on that new row.
    #[test]
    fn a_held_classify_guess_does_not_attach_to_a_regenerated_plan_of_the_same_length() {
        let mut engine = hold_planted_answer(4);
        let held = engine.held_classify.take().expect("held");
        assert_eq!(held.out.guesses[0].folder, "FromAi");
        let (dir, entries) = folder(&["b.txt"]);
        engine.generate_organize_plan(dir.path(), &entries, Language::Korean);
        assert_eq!(
            engine.organize_proposals.len(),
            held.out.guesses.len(),
            "this regenerate must keep the same row count"
        );
        assert_eq!(engine.organize_proposals[0].file_name, "b.txt");
        assert_ne!(engine.organize_proposals[0].target_subfolder, "FromAi");
        let before = plan_rows(&engine);
        engine.held_classify = Some(held);
        engine.flush_held_results(&egui::Context::default(), &[], Language::Korean);
        assert_eq!(
            plan_rows(&engine),
            before,
            "the old guess was written onto the regenerated row"
        );
        assert_eq!(engine.organize_note, None);
        assert_eq!(
            engine.organize_proposals[0].source,
            crate::classify::Source::Rules
        );
    }

    /// The row count changes without a new generation. Length alone must drop
    /// the held guess; the first row would otherwise take it.
    #[test]
    fn a_held_classify_guess_does_not_attach_when_the_plan_length_changes() {
        let mut engine = hold_planted_answer(4);
        let guesses = engine.held_classify.as_ref().unwrap().out.guesses.len();
        let before_first = plan_rows(&engine)[0].clone();
        engine
            .organize_proposals
            .push(engine.organize_proposals[0].clone());
        engine.organize_proposals[1].file_name = "extra.txt".into();
        assert_ne!(engine.organize_proposals.len(), guesses);
        engine.flush_held_results(&egui::Context::default(), &[], Language::Korean);
        assert_eq!(
            plan_rows(&engine)[0],
            before_first,
            "the old guess was written onto the first row"
        );
        assert_eq!(engine.organize_proposals[1].file_name, "extra.txt");
        assert_eq!(engine.organize_proposals[1].target_subfolder, "Rules");
        assert_eq!(
            engine.organize_proposals[1].source,
            crate::classify::Source::Rules
        );
        assert_eq!(engine.organize_note, None);
    }

    /// Painting the held answer asks for another frame, so the AI folder is
    /// visible without waiting for the pointer.
    #[test]
    fn flushing_a_held_classify_answer_asks_for_one_more_frame_only_when_it_is_painted() {
        let mut engine = hold_planted_answer(4);
        let ctx = egui::Context::default();
        assert!(!ctx.has_requested_repaint());
        engine.flush_held_results(&ctx, &[], Language::Korean);
        assert_eq!(engine.organize_proposals[0].target_subfolder, "FromAi");
        assert!(
            ctx.has_requested_repaint(),
            "painting the held answer did not ask for another frame"
        );
    }

    /// A different row count is not this plan's answer. It is dropped, and
    /// nothing asks for another frame.
    #[test]
    fn flushing_a_held_classify_answer_does_not_ask_for_a_frame_when_the_row_count_differs() {
        let mut engine = hold_planted_answer(4);
        engine
            .organize_proposals
            .push(engine.organize_proposals[0].clone());
        let ctx = egui::Context::default();
        engine.flush_held_results(&ctx, &[], Language::Korean);
        assert_eq!(engine.organize_proposals[0].target_subfolder, "Rules");
        assert!(
            !ctx.has_requested_repaint(),
            "a discarded held answer still asked for another frame"
        );
    }

    /// The window that asked is no longer open. The guess is dropped, and
    /// nothing asks for another frame.
    #[test]
    fn flushing_a_held_classify_answer_does_not_ask_for_a_frame_when_the_window_is_closed() {
        let mut engine = hold_planted_answer(4);
        engine.set_open_windows(&[0]);
        let ctx = egui::Context::default();
        engine.flush_held_results(&ctx, &[], Language::Korean);
        assert_eq!(engine.organize_proposals[0].target_subfolder, "Rules");
        assert_eq!(engine.organize_note, None);
        assert!(
            !ctx.has_requested_repaint(),
            "a closed window still asked for another frame"
        );
    }

    /// Same row count, new generation. Length alone would accept the guess.
    #[test]
    fn flushing_a_held_classify_answer_does_not_ask_for_a_frame_when_the_generation_differs() {
        let mut engine = hold_planted_answer(4);
        let held = engine.held_classify.take().expect("held");
        let (dir, entries) = folder(&["b.txt"]);
        engine.generate_organize_plan(dir.path(), &entries, Language::Korean);
        assert_eq!(
            engine.organize_proposals.len(),
            held.out.guesses.len(),
            "this regenerate must keep the same row count"
        );
        assert_ne!(held.generation, engine.organize_generation);
        let before = plan_rows(&engine);
        engine.held_classify = Some(held);
        let ctx = egui::Context::default();
        engine.flush_held_results(&ctx, &[], Language::Korean);
        assert_eq!(
            plan_rows(&engine),
            before,
            "the old guess was written onto the regenerated row"
        );
        assert!(
            !ctx.has_requested_repaint(),
            "a generation mismatch still asked for another frame"
        );
    }

    /// Polls a planted image name into `held_images` and leaves it there.
    fn hold_planted_image(window_id: usize) -> (Needle3Engine, PathBuf) {
        let path = PathBuf::from("/tmp/aifm-held-image.png");
        let mut engine = Needle3Engine::default();
        engine.set_open_windows(&[window_id]);
        engine.postpone_screen = true;
        engine.plant_image_name(window_id, path.clone(), "Cat");
        let ctx = egui::Context::default();
        let cfg = crate::config::AiConfig::default();
        engine.drive_image_names(&ctx, &[], &cfg, Language::Korean);
        assert!(
            engine.held_images.is_some(),
            "the image answer was not held"
        );
        assert_eq!(engine.image_name(&path), None);
        assert!(engine.image_names_job.is_none());
        (engine, path)
    }

    /// Painting the held image names asks for another frame, so the bar shows
    /// them without waiting for the pointer.
    #[test]
    fn flushing_a_held_image_answer_asks_for_one_more_frame_only_when_it_is_painted() {
        let (mut engine, path) = hold_planted_image(4);
        let ctx = egui::Context::default();
        assert!(!ctx.has_requested_repaint());
        engine.flush_held_results(&ctx, &[], Language::Korean);
        assert_eq!(engine.image_name(&path), Some("Cat"));
        assert!(
            ctx.has_requested_repaint(),
            "painting the held image answer did not ask for another frame"
        );
    }

    /// A window that closed before the paint does not get the names, and
    /// nothing asks for another frame.
    #[test]
    fn flushing_a_held_image_answer_does_not_ask_for_a_frame_when_the_window_is_closed() {
        let (mut engine, path) = hold_planted_image(4);
        engine.set_open_windows(&[0]);
        let ctx = egui::Context::default();
        engine.flush_held_results(&ctx, &[], Language::Korean);
        assert_eq!(engine.image_name(&path), None);
        assert!(
            !ctx.has_requested_repaint(),
            "a closed window still asked for another frame"
        );
    }

    fn conflict_item(
        src: &std::path::Path,
        dst: &std::path::Path,
        is_move: bool,
        decision: ConflictDecision,
    ) -> ConflictItemAnalysis {
        let mut item = Needle3Engine::analyze_conflict(src, dst, is_move, Language::Korean);
        item.chosen_decision = decision;
        item
    }

    fn apply_ko(items: Vec<ConflictItemAnalysis>) -> String {
        let mut engine = Needle3Engine::with_pending_conflicts(items);
        let i18n = I18n::new(crate::config::Language::Korean);
        let _ = engine.apply_conflict_resolutions(&i18n);
        engine.status_line().unwrap_or("").to_string()
    }

    /// Another file takes the name. Its inode is allocated before the old one
    /// is freed, so the id cannot be reused.
    fn replace_file(path: &std::path::Path, bytes: &[u8]) {
        let staging = path.with_extension("replacing");
        fs::write(&staging, bytes).unwrap();
        fs::rename(&staging, path).unwrap();
    }

    /// The source that was deleted is not moved. The source that stayed is.
    #[test]
    fn apply_skips_a_conflict_whose_source_was_removed_and_moves_the_other() {
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        fs::create_dir(&left).unwrap();
        fs::create_dir(&right).unwrap();
        let gone_src = left.join("a.txt");
        let gone_dst = right.join("a.txt");
        let keep_src = left.join("b.txt");
        let keep_dst = right.join("b.txt");
        fs::write(&gone_src, b"source-a").unwrap();
        fs::write(&gone_dst, b"dest-a").unwrap();
        fs::write(&keep_src, b"source-b").unwrap();
        fs::write(&keep_dst, b"dest-b").unwrap();
        let gone = conflict_item(
            &gone_src,
            &gone_dst,
            true,
            ConflictDecision::OverwriteWithSource,
        );
        let keep = conflict_item(
            &keep_src,
            &keep_dst,
            true,
            ConflictDecision::OverwriteWithSource,
        );
        fs::remove_file(&gone_src).unwrap();
        let line = apply_ko(vec![gone, keep]);
        assert_eq!(fs::read(&gone_dst).unwrap(), b"dest-a");
        assert!(!gone_src.exists());
        assert!(!keep_src.exists(), "the unchanged source was not moved");
        assert_eq!(fs::read(&keep_dst).unwrap(), b"source-b");
        let i18n = I18n::new(crate::config::Language::Korean);
        assert!(line.contains(&i18n.status_conflicts_changed(1)), "{line}");
        assert!(line.contains(&i18n.status_conflicts_resolved(1)), "{line}");
    }

    /// A different file at the source name is not moved or copied, including
    /// when the choice was to keep both under a new name.
    #[test]
    fn apply_skips_a_conflict_whose_source_was_replaced() {
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        fs::create_dir(&left).unwrap();
        fs::create_dir(&right).unwrap();
        let src = left.join("a.txt");
        let dst = right.join("a.txt");
        let both_src = left.join("b.txt");
        let both_dst = right.join("b.txt");
        fs::write(&src, b"source-a").unwrap();
        fs::write(&dst, b"dest-a").unwrap();
        fs::write(&both_src, b"source-b").unwrap();
        fs::write(&both_dst, b"dest-b").unwrap();
        let overwrite = conflict_item(&src, &dst, true, ConflictDecision::OverwriteWithSource);
        let keep_both = conflict_item(
            &both_src,
            &both_dst,
            true,
            ConflictDecision::KeepBothWithSuffix,
        );
        replace_file(&src, b"other-a");
        replace_file(&both_src, b"other-b");
        let line = apply_ko(vec![overwrite, keep_both]);
        assert_eq!(fs::read(&src).unwrap(), b"other-a");
        assert_eq!(fs::read(&dst).unwrap(), b"dest-a");
        assert_eq!(fs::read(&both_src).unwrap(), b"other-b");
        assert_eq!(fs::read(&both_dst).unwrap(), b"dest-b");
        assert!(
            !right.join("b_1.txt").exists(),
            "keep-both still wrote a new file"
        );
        let i18n = I18n::new(crate::config::Language::Korean);
        assert_eq!(line, i18n.status_conflicts_changed(2));
    }

    /// Both names, sizes, and the created and modified times are on the row.
    #[test]
    fn a_conflict_row_records_both_names_sizes_and_dates() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("note.txt");
        let dst = tmp.path().join("dest").join("note.txt");
        fs::create_dir(tmp.path().join("dest")).unwrap();
        fs::write(&src, b"newer-bytes").unwrap();
        fs::write(&dst, b"old").unwrap();
        let item = Needle3Engine::analyze_conflict(&src, &dst, true, Language::Korean);
        assert_eq!(item.file_name, "note.txt");
        assert_eq!(item.source_size, b"newer-bytes".len() as u64);
        assert_eq!(item.dest_size, b"old".len() as u64);
        assert!(
            item.source_modified.contains('-') && item.dest_modified.contains('-'),
            "modified {} / {}",
            item.source_modified,
            item.dest_modified
        );
        assert!(!item.source_created.is_empty());
        assert!(!item.dest_created.is_empty());
        let i18n = I18n::new(crate::config::Language::Korean);
        assert!(ConflictDecision::Skip.name(&i18n).contains("건너뛰기"));
        assert!(ConflictDecision::OverwriteWithSource
            .name(&i18n)
            .contains("덮어쓰기"));
        assert!(ConflictDecision::KeepBothWithSuffix
            .name(&i18n)
            .contains("둘 다"));
    }

    /// Keep both writes the new file under `note_1.txt` and leaves the old one.
    #[test]
    fn keep_both_renames_the_new_file() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("note.txt");
        let dst = tmp.path().join("dest").join("note.txt");
        fs::create_dir(tmp.path().join("dest")).unwrap();
        fs::write(&src, b"new").unwrap();
        fs::write(&dst, b"old").unwrap();
        let _ = apply_ko(vec![conflict_item(
            &src,
            &dst,
            true,
            ConflictDecision::KeepBothWithSuffix,
        )]);
        assert_eq!(fs::read(&dst).unwrap(), b"old");
        assert_eq!(fs::read(dst.with_file_name("note_1.txt")).unwrap(), b"new");
        assert!(!src.exists(), "keep both left the source in place");
    }

    /// Every `note_1` … `note_9999` is taken. Keep both must not fall back to
    /// the existing name and overwrite it.
    #[test]
    fn keep_both_fails_when_every_suffix_is_taken() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("note.txt");
        let dir = tmp.path().join("dest");
        fs::create_dir(&dir).unwrap();
        let dst = dir.join("note.txt");
        fs::write(&src, b"new").unwrap();
        fs::write(&dst, b"old").unwrap();
        for i in 1..10000 {
            fs::write(dir.join(format!("note_{i}.txt")), b"x").unwrap();
        }
        let mut engine = Needle3Engine::with_pending_conflicts(vec![conflict_item(
            &src,
            &dst,
            true,
            ConflictDecision::KeepBothWithSuffix,
        )]);
        let i18n = I18n::new(crate::config::Language::Korean);
        let resolved = engine.apply_conflict_resolutions(&i18n);
        assert_eq!(resolved, 0);
        assert_eq!(engine.last_conflict_failures(), 1);
        let line = engine.status_line().unwrap_or("");
        let phrase = i18n.no_free_name_beside(&dst.display().to_string());
        assert!(
            line.contains(&phrase),
            "the status line hid the reason: {line}"
        );
        assert!(
            !line.contains("No free name beside"),
            "the status line kept the English phrase: {line}"
        );
        assert_eq!(fs::read(&dst).unwrap(), b"old");
        assert_eq!(fs::read(&src).unwrap(), b"new");
        assert!(!dir.join("note_10000.txt").exists());
    }

    /// Overwrite of a hard link goes through the copy that must not truncate it.
    #[test]
    fn overwrite_of_a_hard_link_keeps_the_source_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        fs::write(&src, b"original-bytes").unwrap();
        fs::hard_link(&src, &dst).unwrap();
        let _ = apply_ko(vec![conflict_item(
            &src,
            &dst,
            false,
            ConflictDecision::OverwriteWithSource,
        )]);
        assert_eq!(fs::read(&src).unwrap(), b"original-bytes");
        assert_eq!(fs::read(&dst).unwrap(), b"original-bytes");
    }

    /// Overwrite replaces the existing file with the new one.
    #[test]
    fn overwrite_replaces_the_existing_file() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("note.txt");
        let dst = tmp.path().join("dest").join("note.txt");
        fs::create_dir(tmp.path().join("dest")).unwrap();
        fs::write(&src, b"new").unwrap();
        fs::write(&dst, b"old").unwrap();
        let _ = apply_ko(vec![conflict_item(
            &src,
            &dst,
            true,
            ConflictDecision::OverwriteWithSource,
        )]);
        assert_eq!(fs::read(&dst).unwrap(), b"new");
        assert!(!src.exists());
        assert!(!dst.with_file_name("note_1.txt").exists());
    }

    fn plant_folder_merge(src: &Path, dst: &Path) {
        fs::create_dir(src).unwrap();
        fs::create_dir(dst).unwrap();
        fs::write(src.join("same.txt"), b"source-same").unwrap();
        fs::write(dst.join("same.txt"), b"dest-same").unwrap();
        fs::write(src.join("only-src.txt"), b"only-src").unwrap();
        fs::write(dst.join("only-dst.txt"), b"only-dst").unwrap();
        fs::create_dir(src.join("nested")).unwrap();
        fs::create_dir(dst.join("nested")).unwrap();
        fs::write(src.join("nested").join("same-nested.txt"), b"source-nested").unwrap();
        fs::write(dst.join("nested").join("same-nested.txt"), b"dest-nested").unwrap();
        fs::write(
            src.join("nested").join("only-src-nested.txt"),
            b"only-src-nested",
        )
        .unwrap();
        fs::write(
            dst.join("nested").join("only-dst-nested.txt"),
            b"only-dst-nested",
        )
        .unwrap();
    }

    fn assert_folder_merge(src: &Path, dst: &Path, is_move: bool) {
        assert_eq!(fs::read(dst.join("same.txt")).unwrap(), b"source-same");
        assert_eq!(fs::read(dst.join("only-src.txt")).unwrap(), b"only-src");
        assert_eq!(fs::read(dst.join("only-dst.txt")).unwrap(), b"only-dst");
        assert_eq!(
            fs::read(dst.join("nested").join("same-nested.txt")).unwrap(),
            b"source-nested"
        );
        assert_eq!(
            fs::read(dst.join("nested").join("only-src-nested.txt")).unwrap(),
            b"only-src-nested"
        );
        assert_eq!(
            fs::read(dst.join("nested").join("only-dst-nested.txt")).unwrap(),
            b"only-dst-nested"
        );
        if is_move {
            assert!(!src.exists(), "the merged source folder stayed");
        } else {
            assert_eq!(fs::read(src.join("same.txt")).unwrap(), b"source-same");
            assert_eq!(
                fs::read(src.join("nested").join("same-nested.txt")).unwrap(),
                b"source-nested"
            );
            assert!(src.join("only-src.txt").is_file());
        }
    }

    fn apply_folder_overwrite(src: &Path, dst: &Path, is_move: bool) -> String {
        let mut item = conflict_item(src, dst, is_move, ConflictDecision::OverwriteWithSource);
        item.tag = ConflictTag::CopyMove { queued_by: None };
        apply_ko(vec![item])
    }

    /// Same volume, overwrite merges both folders. Move and copy share the
    /// same destination result.
    #[test]
    fn overwrite_merges_folders_on_the_same_volume() {
        for is_move in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let src = tmp.path().join("Photos");
            let dst = tmp.path().join("dest").join("Photos");
            fs::create_dir(tmp.path().join("dest")).unwrap();
            plant_folder_merge(&src, &dst);
            apply_folder_overwrite(&src, &dst, is_move);
            assert_folder_merge(&src, &dst, is_move);
        }
    }

    /// A directory on a different mount from `from`, when the environment has one.
    #[cfg(unix)]
    fn other_filesystem_dir(from: &Path) -> Option<tempfile::TempDir> {
        use std::os::unix::fs::MetadataExt;
        let from_dev = fs::metadata(from).ok()?.dev();
        for root in ["/dev/shm", "/var/tmp", "/tmp"] {
            let root = Path::new(root);
            if !root.is_dir() {
                continue;
            }
            let Ok(dir) = tempfile::TempDir::new_in(root) else {
                continue;
            };
            let Ok(meta) = fs::metadata(dir.path()) else {
                continue;
            };
            if meta.dev() != from_dev {
                return Some(dir);
            }
        }
        None
    }

    /// Cross-volume overwrite uses the same merge result as the same volume.
    #[cfg(unix)]
    #[test]
    fn overwrite_merges_folders_across_volumes() {
        let tmp = tempfile::tempdir().unwrap();
        let Some(other) = other_filesystem_dir(tmp.path()) else {
            crate::fs_safe::skip_environment(
                "overwrite_merges_folders_across_volumes skipped: /dev/shm, /var/tmp, and /tmp are the same filesystem as the temp dir",
            );
            return;
        };
        for is_move in [true, false] {
            let src = tmp.path().join(format!("Photos-move-{is_move}"));
            let dst = other.path().join(format!("Photos-move-{is_move}"));
            plant_folder_merge(&src, &dst);
            apply_folder_overwrite(&src, &dst, is_move);
            assert_folder_merge(&src, &dst, is_move);
        }
    }

    /// One child cannot merge. Children that already moved stay moved, and
    /// the source folder keeps what did not leave.
    #[test]
    fn a_failed_folder_merge_keeps_the_source_items_that_remain() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("Photos");
        let dst = tmp.path().join("dest").join("Photos");
        fs::create_dir(&src).unwrap();
        fs::create_dir(tmp.path().join("dest")).unwrap();
        fs::create_dir(&dst).unwrap();
        fs::write(src.join("ok.txt"), b"moved-ok").unwrap();
        fs::create_dir(src.join("blocked")).unwrap();
        fs::write(src.join("blocked").join("inside.txt"), b"stay").unwrap();
        fs::write(dst.join("blocked"), b"dest-file").unwrap();
        fs::write(dst.join("keep.txt"), b"keep-dst").unwrap();

        apply_folder_overwrite(&src, &dst, true);

        assert!(
            src.is_dir(),
            "the source folder was removed after a failed merge"
        );
        assert!(
            src.join("blocked").join("inside.txt").is_file(),
            "the item that failed to merge was deleted from the source"
        );
        assert_eq!(
            fs::read(src.join("blocked").join("inside.txt")).unwrap(),
            b"stay"
        );
        assert_eq!(fs::read(dst.join("blocked")).unwrap(), b"dest-file");
        assert_eq!(fs::read(dst.join("keep.txt")).unwrap(), b"keep-dst");
        assert!(
            !src.join("ok.txt").exists(),
            "the child that merged stayed in the source"
        );
        assert_eq!(fs::read(dst.join("ok.txt")).unwrap(), b"moved-ok");
    }

    /// A file and a folder with the same name are not merged.
    #[test]
    fn overwrite_does_not_merge_a_file_with_a_folder() {
        for is_move in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let file_src = tmp.path().join("note");
            let folder_dst = tmp.path().join("dest-folder").join("note");
            fs::create_dir(tmp.path().join("dest-folder")).unwrap();
            fs::write(&file_src, b"file-bytes").unwrap();
            fs::create_dir(&folder_dst).unwrap();
            fs::write(folder_dst.join("inside.txt"), b"folder-bytes").unwrap();
            let file_onto_folder = apply_folder_overwrite(&file_src, &folder_dst, is_move);
            assert!(
                file_onto_folder.contains("cannot merge a file onto a folder"),
                "{file_onto_folder}"
            );
            assert_eq!(fs::read(&file_src).unwrap(), b"file-bytes");
            assert!(folder_dst.is_dir());
            assert_eq!(
                fs::read(folder_dst.join("inside.txt")).unwrap(),
                b"folder-bytes"
            );

            let folder_src = tmp.path().join("album");
            let file_dst = tmp.path().join("dest-file").join("album");
            fs::create_dir(tmp.path().join("dest-file")).unwrap();
            fs::create_dir(&folder_src).unwrap();
            fs::write(folder_src.join("inside.txt"), b"album-bytes").unwrap();
            fs::write(&file_dst, b"dest-file-bytes").unwrap();
            let folder_onto_file = apply_folder_overwrite(&folder_src, &file_dst, is_move);
            assert!(
                folder_onto_file.contains("cannot merge a folder onto a file"),
                "{folder_onto_file}"
            );
            assert!(folder_src.is_dir());
            assert_eq!(
                fs::read(folder_src.join("inside.txt")).unwrap(),
                b"album-bytes"
            );
            assert_eq!(fs::read(&file_dst).unwrap(), b"dest-file-bytes");
        }
    }

    fn apply_engine(items: Vec<ConflictItemAnalysis>) -> Needle3Engine {
        let mut engine = Needle3Engine::with_pending_conflicts(items);
        let i18n = I18n::new(crate::config::Language::Korean);
        let _ = engine.apply_conflict_resolutions(&i18n);
        engine
    }

    fn parked_files(dir: &Path) -> Vec<PathBuf> {
        let conflicts = dir.join(".conflicts");
        let mut files: Vec<_> = fs::read_dir(&conflicts)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_file())
            .collect();
        files.sort();
        files
    }

    fn assert_one_parked(dir: &Path, bytes: &[u8]) {
        let files = parked_files(dir);
        assert_eq!(files.len(), 1, "{files:?}");
        assert_eq!(fs::read(&files[0]).unwrap(), bytes);
    }

    fn plant_file_pair(src: &Path, dst: &Path) {
        if let Some(parent) = src.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(src, b"source-bytes").unwrap();
        fs::write(dst, b"dest-bytes").unwrap();
    }

    fn assert_file_replaced(src: &Path, dst: &Path, is_move: bool) {
        assert_eq!(fs::read(dst).unwrap(), b"source-bytes");
        assert_one_parked(dst.parent().unwrap(), b"dest-bytes");
        if is_move {
            assert!(!src.exists(), "the replaced source stayed");
        } else {
            assert_eq!(fs::read(src).unwrap(), b"source-bytes");
        }
    }

    fn apply_file_overwrite(src: &Path, dst: &Path, is_move: bool) -> Needle3Engine {
        let mut item = conflict_item(src, dst, is_move, ConflictDecision::OverwriteWithSource);
        item.tag = ConflictTag::CopyMove { queued_by: None };
        apply_engine(vec![item])
    }

    fn assert_folder_parked(dst: &Path) {
        assert_one_parked(dst, b"dest-same");
        assert_one_parked(&dst.join("nested"), b"dest-nested");
        assert_eq!(fs::read(dst.join("only-dst.txt")).unwrap(), b"only-dst");
        assert_eq!(
            fs::read(dst.join("nested").join("only-dst-nested.txt")).unwrap(),
            b"only-dst-nested"
        );
        assert!(
            !dst.join(".conflicts").join("only-dst.txt").exists(),
            "a destination-only file was parked"
        );
    }

    /// Replace parks the existing destination file, then puts the source there.
    #[test]
    fn replace_parks_the_destination_file_on_move_and_copy() {
        for is_move in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let src = tmp.path().join("left").join("note.txt");
            let dst = tmp.path().join("dest").join("note.txt");
            plant_file_pair(&src, &dst);
            apply_file_overwrite(&src, &dst, is_move);
            assert_file_replaced(&src, &dst, is_move);
        }
    }

    /// Cross-volume replace uses the same park result as the same volume.
    #[cfg(unix)]
    #[test]
    fn replace_parks_the_destination_file_across_volumes() {
        let tmp = tempfile::tempdir().unwrap();
        let Some(other) = other_filesystem_dir(tmp.path()) else {
            crate::fs_safe::skip_environment(
                "replace_parks_the_destination_file_across_volumes skipped: /dev/shm, /var/tmp, and /tmp are the same filesystem as the temp dir",
            );
            return;
        };
        for is_move in [true, false] {
            let src = tmp.path().join(format!("left-{is_move}")).join("note.txt");
            let dst = other
                .path()
                .join(format!("dest-{is_move}"))
                .join("note.txt");
            plant_file_pair(&src, &dst);
            apply_file_overwrite(&src, &dst, is_move);
            assert_file_replaced(&src, &dst, is_move);
        }
    }

    /// Folder merge parks only the same-name files that were replaced,
    /// including files in a nested folder. Destination-only files stay.
    #[test]
    fn folder_merge_parks_only_the_replaced_files() {
        for is_move in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let src = tmp.path().join("Photos");
            let dst = tmp.path().join("dest").join("Photos");
            fs::create_dir(tmp.path().join("dest")).unwrap();
            plant_folder_merge(&src, &dst);
            apply_folder_overwrite(&src, &dst, is_move);
            assert_folder_merge(&src, &dst, is_move);
            assert_folder_parked(&dst);
        }
    }

    /// Cross-volume folder merge parks the same replaced files.
    #[cfg(unix)]
    #[test]
    fn folder_merge_parks_only_the_replaced_files_across_volumes() {
        let tmp = tempfile::tempdir().unwrap();
        let Some(other) = other_filesystem_dir(tmp.path()) else {
            crate::fs_safe::skip_environment(
                "folder_merge_parks_only_the_replaced_files_across_volumes skipped: /dev/shm, /var/tmp, and /tmp are the same filesystem as the temp dir",
            );
            return;
        };
        for is_move in [true, false] {
            let src = tmp.path().join(format!("Photos-move-{is_move}"));
            let dst = other.path().join(format!("Photos-move-{is_move}"));
            plant_folder_merge(&src, &dst);
            apply_folder_overwrite(&src, &dst, is_move);
            assert_folder_merge(&src, &dst, is_move);
            assert_folder_parked(&dst);
        }
    }

    /// Undo of a file replace puts the parked destination back. A move
    /// returns the source; a copy deletes the placed file.
    #[test]
    fn undo_of_replace_puts_the_files_back() {
        for is_move in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let src = tmp.path().join("left").join("note.txt");
            let dst = tmp.path().join("dest").join("note.txt");
            plant_file_pair(&src, &dst);
            let mut engine = apply_file_overwrite(&src, &dst, is_move);
            let i18n = I18n::new(crate::config::Language::Korean);
            assert!(engine.undo_last_conflict_auto(&i18n) > 0);
            assert_eq!(fs::read(&src).unwrap(), b"source-bytes");
            assert_eq!(fs::read(&dst).unwrap(), b"dest-bytes");
            assert!(!dst.parent().unwrap().join(".conflicts").exists());
        }
    }

    /// Undo of a folder merge restores replaced files and the source tree.
    #[test]
    fn undo_of_folder_merge_puts_the_files_back() {
        for is_move in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let src = tmp.path().join("Photos");
            let dst = tmp.path().join("dest").join("Photos");
            fs::create_dir(tmp.path().join("dest")).unwrap();
            plant_folder_merge(&src, &dst);
            let mut item =
                conflict_item(&src, &dst, is_move, ConflictDecision::OverwriteWithSource);
            item.tag = ConflictTag::CopyMove { queued_by: None };
            let mut engine = apply_engine(vec![item]);
            let i18n = I18n::new(crate::config::Language::Korean);
            assert!(engine.undo_last_conflict_auto(&i18n) > 0);
            assert_eq!(fs::read(src.join("same.txt")).unwrap(), b"source-same");
            assert_eq!(fs::read(dst.join("same.txt")).unwrap(), b"dest-same");
            assert_eq!(
                fs::read(src.join("nested").join("same-nested.txt")).unwrap(),
                b"source-nested"
            );
            assert_eq!(
                fs::read(dst.join("nested").join("same-nested.txt")).unwrap(),
                b"dest-nested"
            );
            assert_eq!(fs::read(dst.join("only-dst.txt")).unwrap(), b"only-dst");
            assert_eq!(
                fs::read(dst.join("nested").join("only-dst-nested.txt")).unwrap(),
                b"only-dst-nested"
            );
            if is_move {
                assert!(src.join("only-src.txt").is_file());
                assert!(!dst.join("only-src.txt").exists());
            } else {
                assert_eq!(fs::read(src.join("only-src.txt")).unwrap(), b"only-src");
                assert!(!dst.join("only-src.txt").exists());
            }
            assert!(!dst.join(".conflicts").exists());
            assert!(!dst.join("nested").join(".conflicts").exists());
        }
    }

    /// A new file at the destination is not overwritten by undo.
    #[test]
    fn undo_of_replace_does_not_overwrite_a_new_file() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("left").join("note.txt");
        let dst = tmp.path().join("dest").join("note.txt");
        plant_file_pair(&src, &dst);
        let mut engine = apply_file_overwrite(&src, &dst, true);
        replace_file(&dst, b"brand-new");
        let i18n = I18n::new(crate::config::Language::Korean);
        let _ = engine.undo_last_conflict_auto(&i18n);
        assert_eq!(fs::read(&dst).unwrap(), b"brand-new");
        assert_one_parked(dst.parent().unwrap(), b"dest-bytes");
        let line = engine.queued_notice_texts().join("\n");
        assert!(
            line.contains(&i18n.status_conflicts_changed(1)) || line.contains("note.txt"),
            "{line}"
        );
    }

    /// A new file on a merged name is not overwritten by undo.
    #[test]
    fn undo_of_folder_merge_does_not_overwrite_a_new_file() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("Photos");
        let dst = tmp.path().join("dest").join("Photos");
        fs::create_dir(tmp.path().join("dest")).unwrap();
        plant_folder_merge(&src, &dst);
        let mut item = conflict_item(&src, &dst, true, ConflictDecision::OverwriteWithSource);
        item.tag = ConflictTag::CopyMove { queued_by: None };
        let mut engine = apply_engine(vec![item]);
        replace_file(&dst.join("same.txt"), b"brand-new");
        let i18n = I18n::new(crate::config::Language::Korean);
        let _ = engine.undo_last_conflict_auto(&i18n);
        assert_eq!(fs::read(dst.join("same.txt")).unwrap(), b"brand-new");
        assert_one_parked(&dst, b"dest-same");
        assert_eq!(fs::read(dst.join("only-dst.txt")).unwrap(), b"only-dst");
        // The changed name stays. The source file that was moved onto it is
        // not put back, because that would move the new file away.
        assert!(!src.join("same.txt").exists());
        assert_eq!(
            fs::read(src.join("nested").join("same-nested.txt")).unwrap(),
            b"source-nested"
        );
        assert_eq!(
            fs::read(dst.join("nested").join("same-nested.txt")).unwrap(),
            b"dest-nested"
        );
        assert_eq!(
            fs::read(dst.join("nested").join("only-dst-nested.txt")).unwrap(),
            b"only-dst-nested"
        );
        assert!(src.join("only-src.txt").is_file());
        assert!(!dst.join("only-src.txt").exists());
        assert!(src.join("nested").join("only-src-nested.txt").is_file());
        assert!(!dst.join("nested").join("only-src-nested.txt").exists());
    }

    /// `.conflicts` sitting as a file cannot become the park folder. The
    /// destination file stays, and the source is not placed.
    #[test]
    fn replace_does_not_overwrite_when_conflicts_cannot_be_created() {
        for is_move in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let src = tmp.path().join("left").join("note.txt");
            let dest_dir = tmp.path().join("dest");
            let dst = dest_dir.join("note.txt");
            plant_file_pair(&src, &dst);
            fs::write(dest_dir.join(".conflicts"), b"not-a-folder").unwrap();
            let engine = apply_file_overwrite(&src, &dst, is_move);
            assert_eq!(fs::read(&src).unwrap(), b"source-bytes");
            assert_eq!(fs::read(&dst).unwrap(), b"dest-bytes");
            assert_eq!(
                fs::read(dest_dir.join(".conflicts")).unwrap(),
                b"not-a-folder"
            );
            assert_eq!(engine.last_conflict_failures(), 1);
            let i18n = I18n::new(crate::config::Language::Korean);
            let line = engine.queued_notice_texts().join("\n");
            assert!(
                line.contains(&i18n.conflict_park_failed()),
                "park failure notice missing: {line}"
            );
            assert!(
                !line.contains("폴더 밖"),
                "park failure was reported as outside the folder: {line}"
            );
        }
    }

    /// The overwrite kind check names the mismatch before any rename.
    #[test]
    fn overwrite_kind_mismatch_is_refused_before_rename() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("album");
        let file = tmp.path().join("album-file");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("inside.txt"), b"album-bytes").unwrap();
        fs::write(&file, b"dest-file-bytes").unwrap();

        let folder_onto_file =
            crate::fs_engine::refuse_overwrite_kind_mismatch(&folder, &file).unwrap_err();
        assert!(
            folder_onto_file
                .to_string()
                .contains("cannot merge a folder onto a file"),
            "{folder_onto_file}"
        );
        let file_onto_folder =
            crate::fs_engine::refuse_overwrite_kind_mismatch(&file, &folder).unwrap_err();
        assert!(
            file_onto_folder
                .to_string()
                .contains("cannot merge a file onto a folder"),
            "{file_onto_folder}"
        );
        assert!(folder.is_dir());
        assert_eq!(fs::read(folder.join("inside.txt")).unwrap(), b"album-bytes");
        assert_eq!(fs::read(&file).unwrap(), b"dest-file-bytes");

        let other_file = tmp.path().join("other-file");
        fs::write(&other_file, b"other").unwrap();
        crate::fs_engine::refuse_overwrite_kind_mismatch(&file, &other_file).unwrap();
        let other_folder = tmp.path().join("other-folder");
        fs::create_dir(&other_folder).unwrap();
        crate::fs_engine::refuse_overwrite_kind_mismatch(&folder, &other_folder).unwrap();
    }

    /// Skip leaves both files where they are.
    #[test]
    fn skip_leaves_both_files() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("note.txt");
        let dst = tmp.path().join("dest").join("note.txt");
        fs::create_dir(tmp.path().join("dest")).unwrap();
        fs::write(&src, b"new").unwrap();
        fs::write(&dst, b"old").unwrap();
        let _ = apply_ko(vec![conflict_item(
            &src,
            &dst,
            true,
            ConflictDecision::Skip,
        )]);
        assert_eq!(fs::read(&src).unwrap(), b"new");
        assert_eq!(fs::read(&dst).unwrap(), b"old");
        assert!(!dst.with_file_name("note_1.txt").exists());
    }

    /// An overwrite does not replace a destination that changed after analysis.
    /// A copy whose files did not change still replaces its destination.
    #[test]
    fn apply_skips_an_overwrite_when_the_destination_changed_and_copies_the_other() {
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        fs::create_dir(&left).unwrap();
        fs::create_dir(&right).unwrap();
        let changed_src = left.join("a.txt");
        let changed_dst = right.join("a.txt");
        let same_src = left.join("c.txt");
        let same_dst = right.join("c.txt");
        fs::write(&changed_src, b"source-a").unwrap();
        fs::write(&changed_dst, b"dest-a").unwrap();
        fs::write(&same_src, b"copy-me").unwrap();
        fs::write(&same_dst, b"old-c").unwrap();
        let changed = conflict_item(
            &changed_src,
            &changed_dst,
            false,
            ConflictDecision::OverwriteWithSource,
        );
        let same = conflict_item(
            &same_src,
            &same_dst,
            false,
            ConflictDecision::OverwriteWithSource,
        );
        fs::write(&changed_dst, b"replaced-dest-content").unwrap();
        let line = apply_ko(vec![changed, same]);
        assert_eq!(fs::read(&changed_src).unwrap(), b"source-a");
        assert_eq!(fs::read(&changed_dst).unwrap(), b"replaced-dest-content");
        assert_eq!(fs::read(&same_src).unwrap(), b"copy-me");
        assert_eq!(fs::read(&same_dst).unwrap(), b"copy-me");
        let i18n = I18n::new(crate::config::Language::Korean);
        assert!(line.contains(&i18n.status_conflicts_changed(1)), "{line}");
        assert!(line.contains(&i18n.status_conflicts_resolved(1)), "{line}");
    }

    /// No file id: size and modified time are not enough to overwrite.
    /// The bytes that were there stay, and the status counts a skip.
    #[test]
    fn an_overwrite_without_a_file_id_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        fs::create_dir(&left).unwrap();
        fs::create_dir(&right).unwrap();
        let src = left.join("a.txt");
        let dst = right.join("a.txt");
        fs::write(&src, b"source-a").unwrap();
        fs::write(&dst, b"dest-a-longer").unwrap();
        let mut item = conflict_item(&src, &dst, false, ConflictDecision::OverwriteWithSource);
        assert!(
            item.source_stamp
                .as_ref()
                .is_some_and(EntryStamp::has_identity),
            "the test file had no id to strip"
        );
        item.source_stamp = item.source_stamp.map(EntryStamp::without_identity);
        item.dest_stamp = item.dest_stamp.map(EntryStamp::without_identity);
        let line = apply_ko(vec![item]);
        assert_eq!(fs::read(&src).unwrap(), b"source-a");
        assert_eq!(fs::read(&dst).unwrap(), b"dest-a-longer");
        let i18n = I18n::new(crate::config::Language::Korean);
        assert_eq!(line, i18n.status_conflicts_unidentified(1));
        assert!(!line.contains(&i18n.status_conflicts_changed(1)));
    }

    /// A file that changed and a file with no id are both skipped, and the
    /// status names the two reasons apart.
    #[test]
    fn a_changed_file_and_an_unconfirmed_id_are_named_apart() {
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        fs::create_dir(&left).unwrap();
        fs::create_dir(&right).unwrap();
        let changed_src = left.join("a.txt");
        let changed_dst = right.join("a.txt");
        let bare_src = left.join("b.txt");
        let bare_dst = right.join("b.txt");
        fs::write(&changed_src, b"source-a").unwrap();
        fs::write(&changed_dst, b"dest-a").unwrap();
        fs::write(&bare_src, b"source-b").unwrap();
        fs::write(&bare_dst, b"dest-b-longer").unwrap();
        let changed = conflict_item(
            &changed_src,
            &changed_dst,
            false,
            ConflictDecision::OverwriteWithSource,
        );
        let mut bare = conflict_item(
            &bare_src,
            &bare_dst,
            false,
            ConflictDecision::OverwriteWithSource,
        );
        bare.source_stamp = bare.source_stamp.map(EntryStamp::without_identity);
        bare.dest_stamp = bare.dest_stamp.map(EntryStamp::without_identity);
        replace_file(&changed_dst, b"replaced-dest");
        let line = apply_ko(vec![changed, bare]);
        assert_eq!(fs::read(&changed_dst).unwrap(), b"replaced-dest");
        assert_eq!(fs::read(&bare_dst).unwrap(), b"dest-b-longer");
        let i18n = I18n::new(crate::config::Language::Korean);
        let changed_text = i18n.status_conflicts_changed(1);
        let bare_text = i18n.status_conflicts_unidentified(1);
        assert_ne!(changed_text, bare_text);
        assert!(line.contains(&changed_text), "{line}");
        assert!(line.contains(&bare_text), "{line}");
    }

    #[cfg(unix)]
    struct ClearDirRename;

    #[cfg(unix)]
    impl Drop for ClearDirRename {
        fn drop(&mut self) {
            crate::fs_engine::clear_directory_rename_hook();
        }
    }

    /// Overwrite onto a directory link that cannot be restored names the copy
    /// that was left behind.
    #[cfg(unix)]
    #[test]
    fn a_failed_link_restore_is_named_when_overwrite_copy_fails() {
        let _clear = ClearDirRename;
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        fs::create_dir(&left).unwrap();
        fs::create_dir(&right).unwrap();
        let src = left.join("src-dir");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("new.txt"), b"new-bytes").unwrap();
        fs::create_dir(right.join("real-dir")).unwrap();
        fs::write(right.join("real-dir").join("kept.txt"), b"keep").unwrap();
        let dst = right.join("src-dir");
        std::os::unix::fs::symlink("real-dir", &dst).unwrap();
        let item = conflict_item(&src, &dst, false, ConflictDecision::OverwriteWithSource);
        crate::fs_engine::fail_next_directory_rename(crate::fs_engine::block_dir_rename);
        let line = apply_ko(vec![item]);
        let staged = fs::read_dir(&right)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| {
                        name.starts_with(".src-dir.aifm-linkcopy-aifmv1-")
                            && !name.ends_with(".lock")
                    })
            })
            .expect("the kept staging directory");
        assert_eq!(fs::read(staged.join("new.txt")).unwrap(), b"new-bytes");
        assert_eq!(
            fs::read(right.join("real-dir").join("kept.txt")).unwrap(),
            b"keep"
        );
        let i18n = I18n::new(crate::config::Language::Korean);
        let note = i18n.status_link_copy_kept(&staged.display().to_string(), "src-dir", "real-dir");
        assert!(line.contains(&note), "{line}");
    }

    /// Editing the same file is not a different file. The move still replaces
    /// the destination. `move_path` is what does that replacement.
    #[test]
    fn an_in_place_edit_of_the_same_source_is_still_moved() {
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        fs::create_dir(&left).unwrap();
        fs::create_dir(&right).unwrap();
        let src = left.join("a.txt");
        let dst = right.join("a.txt");
        fs::write(&src, b"source").unwrap();
        fs::write(&dst, b"dest").unwrap();
        let item = conflict_item(&src, &dst, true, ConflictDecision::OverwriteWithSource);
        fs::write(&src, b"edited-same-file").unwrap();
        let line = apply_ko(vec![item]);
        assert!(!src.exists(), "the same file was not moved");
        assert_eq!(fs::read(&dst).unwrap(), b"edited-same-file");
        assert!(
            !line.contains("바뀌어서"),
            "an edit of the same file was skipped: {line}"
        );
    }

    fn set_mtime(path: &Path, secs: u64) {
        use std::time::{Duration, UNIX_EPOCH};
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(secs)))
            .unwrap();
    }

    fn auto_ko(items: Vec<ConflictItemAnalysis>, criterion: ConflictCriterion) -> Needle3Engine {
        let mut engine = Needle3Engine::with_pending_conflicts(items);
        let i18n = I18n::new(crate::config::Language::Korean);
        let _ = engine.auto_resolve_conflicts(&i18n, criterion);
        engine
    }

    /// The list is cleared, the apply counter moves, and a zero count is omitted.
    #[test]
    fn resolve_for_me_reports_only_the_counts_that_happened() {
        let tmp = tempfile::tempdir().unwrap();
        let win_src = tmp.path().join("win-src.txt");
        let win_dst = tmp.path().join("win-dst.txt");
        let same_src = tmp.path().join("same-src.txt");
        let same_dst = tmp.path().join("same-dst.txt");
        fs::write(&win_src, b"newer").unwrap();
        fs::write(&win_dst, b"older").unwrap();
        fs::write(&same_src, b"same").unwrap();
        fs::write(&same_dst, b"same").unwrap();
        set_mtime(&win_src, 1_800_000_000);
        set_mtime(&win_dst, 1_700_000_000);
        set_mtime(&same_src, 1_700_000_100);
        set_mtime(&same_dst, 1_700_000_100);
        let engine = auto_ko(
            vec![
                conflict_item(&win_src, &win_dst, true, ConflictDecision::Skip),
                conflict_item(&same_src, &same_dst, true, ConflictDecision::Skip),
            ],
            ConflictCriterion::Modified,
        );
        assert!(engine.pending_conflicts.is_empty());
        assert_eq!(engine.conflict_applies(), 1);
        assert_eq!(engine.last_conflict_failures(), 0);
        assert_eq!(engine.conflict_cancels(), 0);
        assert!(!win_src.exists());
        assert_eq!(fs::read(&win_dst).unwrap(), b"newer");
        assert_eq!(fs::read(&same_src).unwrap(), b"same");
        assert_eq!(fs::read(&same_dst).unwrap(), b"same");
        let i18n = I18n::new(crate::config::Language::Korean);
        let line = engine.status_line().unwrap_or("");
        assert!(line.contains(&i18n.conflict_auto_moved_notice(1)), "{line}");
        assert!(line.contains(&i18n.conflict_auto_skipped_same(1)), "{line}");
        assert!(!line.contains("둘 다 남겼어요"), "{line}");
        assert!(!line.contains("대신했어요"), "{line}");
        assert!(engine
            .auto_conflicts_dir
            .as_ref()
            .is_some_and(|dir| dir.is_dir()));
    }

    /// A source that was replaced while the window was open is not moved.
    #[test]
    fn resolve_for_me_refuses_a_source_that_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        fs::write(&src, b"source").unwrap();
        fs::write(&dst, b"dest-longer").unwrap();
        set_mtime(&src, 1_800_000_000);
        set_mtime(&dst, 1_700_000_000);
        let item = conflict_item(&src, &dst, true, ConflictDecision::Skip);
        replace_file(&src, b"other");
        let engine = auto_ko(vec![item], ConflictCriterion::Modified);
        assert_eq!(fs::read(&src).unwrap(), b"other");
        assert_eq!(fs::read(&dst).unwrap(), b"dest-longer");
        assert!(!tmp.path().join(".conflicts").exists());
        let i18n = I18n::new(crate::config::Language::Korean);
        let line = engine.status_line().unwrap_or("");
        assert!(line.contains(&i18n.status_conflicts_changed(1)), "{line}");
        assert_eq!(engine.conflict_applies(), 1);
        assert_eq!(engine.last_conflict_failures(), 0);
    }

    /// No file id: size and modified time are not enough to replace a file.
    #[test]
    fn resolve_for_me_refuses_a_pair_without_a_file_id() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        fs::write(&src, b"source").unwrap();
        fs::write(&dst, b"dest-longer").unwrap();
        set_mtime(&src, 1_800_000_000);
        set_mtime(&dst, 1_700_000_000);
        let mut item = conflict_item(&src, &dst, false, ConflictDecision::Skip);
        item.source_stamp = item.source_stamp.take().map(EntryStamp::without_identity);
        item.dest_stamp = item.dest_stamp.take().map(EntryStamp::without_identity);
        let engine = auto_ko(vec![item], ConflictCriterion::Modified);
        assert_eq!(fs::read(&src).unwrap(), b"source");
        assert_eq!(fs::read(&dst).unwrap(), b"dest-longer");
        let i18n = I18n::new(crate::config::Language::Korean);
        let line = engine.status_line().unwrap_or("");
        assert!(
            line.contains(&i18n.status_conflicts_unidentified(1)),
            "{line}"
        );
        assert_eq!(engine.last_conflict_failures(), 0);
    }

    /// The destination is parked, the place fails, and the parked file comes back.
    #[test]
    fn resolve_for_me_restores_the_destination_when_the_place_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        fs::write(&src, b"source").unwrap();
        fs::write(&dst, b"dest-bytes").unwrap();
        set_mtime(&src, 1_800_000_000);
        set_mtime(&dst, 1_700_000_000);
        let item = conflict_item(&src, &dst, true, ConflictDecision::Skip);
        let _fail = crate::conflict_auto::FailNextPlace::arm();
        let engine = auto_ko(vec![item], ConflictCriterion::Modified);
        assert_eq!(fs::read(&src).unwrap(), b"source");
        assert_eq!(fs::read(&dst).unwrap(), b"dest-bytes");
        assert!(!tmp.path().join(".conflicts").exists());
        assert_eq!(engine.last_conflict_failures(), 1);
        assert_eq!(engine.conflict_applies(), 1);
        assert!(engine.pending_conflicts.is_empty());
        assert!(engine.conflict_auto_undo.is_empty());
    }

    /// Undo puts both files back and the notice uses the undo phrase.
    #[test]
    fn undo_of_resolve_for_me_puts_the_files_back() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        fs::write(&src, b"source").unwrap();
        fs::write(&dst, b"dest-bytes").unwrap();
        set_mtime(&src, 1_800_000_000);
        set_mtime(&dst, 1_700_000_000);
        let item = conflict_item(&src, &dst, true, ConflictDecision::Skip);
        let mut engine = auto_ko(vec![item], ConflictCriterion::Modified);
        let i18n = I18n::new(crate::config::Language::Korean);
        assert_eq!(engine.undo_last_conflict_auto(&i18n), 2);
        assert_eq!(fs::read(&src).unwrap(), b"source");
        assert_eq!(fs::read(&dst).unwrap(), b"dest-bytes");
        assert!(!tmp.path().join(".conflicts").exists());
        let line = engine.queued_notice_texts().join("\n");
        assert!(line.contains(&i18n.conflict_undo_done(2)), "{line}");
    }

    /// The folder stamp is only the folder. A file inside can change after the
    /// window opens; the merge still runs and uses the dates at that moment.
    #[test]
    fn a_folder_edited_inside_after_the_window_opened_is_merged_by_the_new_dates() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src").join("box");
        let dst = tmp.path().join("dst").join("box");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("a.txt"), b"source").unwrap();
        fs::write(dst.join("a.txt"), b"dest").unwrap();
        set_mtime(&src.join("a.txt"), 1_800_000_000);
        set_mtime(&dst.join("a.txt"), 1_700_000_000);
        let item = conflict_item(&src, &dst, true, ConflictDecision::Skip);
        fs::write(dst.join("a.txt"), b"edited-later").unwrap();
        set_mtime(&dst.join("a.txt"), 1_900_000_000);
        let engine = auto_ko(vec![item], ConflictCriterion::Modified);
        let line = engine.status_line().unwrap_or("");
        assert!(
            !line.contains("바뀌어서"),
            "an interior edit refused the merge: {line}"
        );
        assert_eq!(fs::read(dst.join("a.txt")).unwrap(), b"edited-later");
        assert!(!src.join("a.txt").exists());
        let parked = fs::read_dir(dst.join(".conflicts"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(fs::read(&parked).unwrap(), b"source");
    }

    /// Created time was unreadable, so the notice says modified time was used.
    #[test]
    fn resolve_for_me_says_when_created_time_fell_back_to_modified() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("a.txt");
        let dst = tmp.path().join("b.txt");
        fs::write(&src, b"source").unwrap();
        fs::write(&dst, b"dest-bytes").unwrap();
        set_mtime(&src, 1_800_000_000);
        set_mtime(&dst, 1_700_000_000);
        let item = conflict_item(&src, &dst, true, ConflictDecision::Skip);
        let _hidden = crate::conflict_resolve::HideCreationTime::both();
        let engine = auto_ko(vec![item], ConflictCriterion::Created);
        let i18n = I18n::new(crate::config::Language::Korean);
        let line = engine.status_line().unwrap_or("");
        assert!(
            line.contains(&i18n.conflict_auto_created_fallback(1)),
            "{line}"
        );
        assert!(line.contains(&i18n.conflict_auto_moved_notice(1)), "{line}");
        assert_eq!(fs::read(&dst).unwrap(), b"source");
    }

    /// `..` that climbs past the root is outside every folder. Folding `.` and
    /// `..` that stays inside the folder still counts as inside. No filesystem.
    #[cfg(unix)]
    #[test]
    fn a_path_that_climbs_past_the_root_is_outside_the_folder() {
        let folder = Path::new("/tmp/work/folder-a");
        let escaped = Path::new("/tmp/work/folder-a/../../../../etc/passwd");
        assert!(
            !path_is_under(escaped, folder),
            "a .. that leaves the root was treated as inside the pin"
        );
        let sibling = Path::new("/tmp/work/folder-a/../root.txt");
        assert!(!path_is_under(sibling, folder));
        let inside = Path::new("/tmp/work/folder-a/sub/../file.txt");
        assert!(path_is_under(inside, folder));
        let dotted = Path::new("/tmp/work/folder-a/./file.txt");
        assert!(path_is_under(dotted, folder));
    }

    impl Read for Script {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.at >= self.steps.len() {
                return Ok(0);
            }
            let step = std::mem::replace(&mut self.steps[self.at], Ok(Vec::new()));
            self.at += 1;
            match step {
                Err(err) => Err(err),
                Ok(data) => {
                    let n = data.len().min(buf.len());
                    buf[..n].copy_from_slice(&data[..n]);
                    Ok(n)
                }
            }
        }
    }

    /// Undo must not replace a file that appeared at the original path, and
    /// the failed pair must go back on the undo stack.
    #[test]
    fn undo_last_organize_does_not_overwrite_a_new_file_and_restacks_failures() {
        let tmp = tempfile::tempdir().unwrap();
        let orig = tmp.path().join("photo.txt");
        let organized_dir = tmp.path().join("Images");
        fs::create_dir(&organized_dir).unwrap();
        let organized = organized_dir.join("photo.txt");
        fs::write(&organized, b"organized-bytes").unwrap();
        fs::write(&orig, b"new-user-bytes").unwrap();

        let mut n3 = Needle3Engine::default();
        n3.organize_undo_stack
            .push(vec![(organized.clone(), orig.clone())]);
        let restored = n3.undo_last_organize(Language::English);

        assert_eq!(
            fs::read(&orig).unwrap(),
            b"new-user-bytes",
            "undo overwrote the file that appeared at the original path"
        );
        assert_eq!(fs::read(&organized).unwrap(), b"organized-bytes");
        assert_eq!(restored, 0);
        assert_eq!(n3.last_undo_failures, 1);
        assert_eq!(
            n3.organize_undo_stack.len(),
            1,
            "the failed pair was dropped from the undo stack"
        );
        assert_eq!(
            n3.organize_undo_stack[0],
            vec![(organized.clone(), orig.clone())]
        );

        fs::remove_file(&orig).unwrap();
        let restored = n3.undo_last_organize(Language::English);
        assert_eq!(restored, 1);
        assert_eq!(n3.last_undo_failures, 0);
        assert!(n3.organize_undo_stack.is_empty());
        assert_eq!(fs::read(&orig).unwrap(), b"organized-bytes");
        assert!(!organized.exists());
    }

    /// A missing organized file cannot be restored. The pair stays on the stack.
    #[test]
    fn undo_last_organize_restacks_a_pair_when_the_moved_file_is_gone() {
        let tmp = tempfile::tempdir().unwrap();
        let orig = tmp.path().join("photo.txt");
        let organized = tmp.path().join("Images").join("photo.txt");
        let mut n3 = Needle3Engine::default();
        n3.organize_undo_stack
            .push(vec![(organized.clone(), orig.clone())]);

        let restored = n3.undo_last_organize(Language::English);
        assert_eq!(restored, 0);
        assert_eq!(n3.last_undo_failures, 1);
        assert_eq!(n3.organize_undo_stack.len(), 1);
        assert_eq!(n3.organize_undo_stack[0], vec![(organized, orig)]);
        assert!(!tmp.path().join("photo.txt").exists());
    }

    #[cfg(unix)]
    struct RestoreMode {
        path: PathBuf,
        mode: u32,
    }

    #[cfg(unix)]
    impl Drop for RestoreMode {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(meta) = fs::symlink_metadata(&self.path) {
                let mut perms = meta.permissions();
                perms.set_mode(self.mode);
                let _ = fs::set_permissions(&self.path, perms);
            }
        }
    }

    #[cfg(unix)]
    fn chmod_unreadable(path: &Path) -> RestoreMode {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::symlink_metadata(path).unwrap().permissions().mode();
        let mut perms = fs::symlink_metadata(path).unwrap().permissions();
        perms.set_mode(0o000);
        fs::set_permissions(path, perms).unwrap();
        RestoreMode {
            path: path.to_path_buf(),
            mode,
        }
    }

    fn plant_park_name_collisions(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        let now = Local::now();
        for offset in 0..3 {
            let at = now + chrono::Duration::seconds(offset);
            let path = crate::conflict_resolve::conflicts_path_for(Path::new("same.txt"), dir, at);
            fs::write(path, b"source-park-name").unwrap();
        }
    }

    /// Manual folder merge treats `.conflicts` as one item and handles it last.
    /// A parked destination file is not parked again, and undo puts `same.txt` back.
    #[test]
    fn folder_merge_does_not_repark_an_existing_conflicts_folder() {
        for is_move in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let src = tmp.path().join("Photos");
            let dst = tmp.path().join("dest").join("Photos");
            fs::create_dir(tmp.path().join("dest")).unwrap();
            fs::create_dir(&src).unwrap();
            fs::create_dir(&dst).unwrap();
            fs::write(src.join("same.txt"), b"source-same").unwrap();
            fs::write(dst.join("same.txt"), b"dest-same").unwrap();
            fs::create_dir(dst.join(".conflicts")).unwrap();
            fs::write(dst.join(".conflicts").join("kept.txt"), b"dest-kept").unwrap();
            plant_park_name_collisions(&src.join(".conflicts"));
            fs::write(src.join(".conflicts").join("kept.txt"), b"source-kept").unwrap();
            let mut item =
                conflict_item(&src, &dst, is_move, ConflictDecision::OverwriteWithSource);
            item.tag = ConflictTag::CopyMove { queued_by: None };
            let mut engine = apply_engine(vec![item]);
            assert_eq!(fs::read(dst.join("same.txt")).unwrap(), b"source-same");
            assert_eq!(
                fs::read(dst.join(".conflicts").join("kept.txt")).unwrap(),
                b"dest-kept",
                "the destination park file was merged as an ordinary file"
            );
            assert!(
                !dst.join(".conflicts").join(".conflicts").exists(),
                "the destination park file was parked again"
            );
            assert_eq!(
                fs::read(dst.join(".conflicts_1").join("kept.txt")).unwrap(),
                b"source-kept"
            );
            let parked = parked_files(&dst);
            assert!(
                parked
                    .iter()
                    .any(|path| fs::read(path).unwrap() == b"dest-same"),
                "{parked:?}"
            );
            let i18n = I18n::new(crate::config::Language::Korean);
            assert!(engine.undo_last_conflict_auto(&i18n) > 0);
            assert_eq!(
                fs::read(dst.join("same.txt")).unwrap(),
                b"dest-same",
                "undo left the destination name empty"
            );
            assert_eq!(fs::read(src.join("same.txt")).unwrap(), b"source-same");
            assert_eq!(
                fs::read(dst.join(".conflicts").join("kept.txt")).unwrap(),
                b"dest-kept"
            );
        }
    }

    /// A copy whose place fails puts the parked destination back.
    #[test]
    fn replace_restores_the_destination_when_the_place_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("left").join("note.txt");
        let dst = tmp.path().join("dest").join("note.txt");
        plant_file_pair(&src, &dst);
        let item = {
            let mut item = conflict_item(&src, &dst, false, ConflictDecision::OverwriteWithSource);
            item.tag = ConflictTag::CopyMove { queued_by: None };
            item
        };
        #[cfg(unix)]
        let restored = {
            let _mode = chmod_unreadable(&src);
            if !crate::test_perm::skip_unless_unreadable(
                &src,
                "replace_restores_the_destination_when_the_place_fails",
            ) {
                return;
            }
            apply_engine(vec![item])
        };
        #[cfg(not(unix))]
        let restored = {
            let _fail = crate::conflict_auto::FailNextPlace::arm();
            apply_engine(vec![item])
        };
        assert_eq!(fs::read(&src).unwrap(), b"source-bytes");
        assert_eq!(fs::read(&dst).unwrap(), b"dest-bytes");
        assert!(!dst.parent().unwrap().join(".conflicts").exists());
        assert_eq!(restored.last_conflict_failures(), 1);
        assert!(restored.conflict_auto_undo.is_empty());
    }

    /// If the destination name is taken again, the parked file stays in `.conflicts`.
    #[test]
    fn replace_keeps_the_parked_file_when_the_destination_name_is_taken() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("left").join("note.txt");
        let dst = tmp.path().join("dest").join("note.txt");
        plant_file_pair(&src, &dst);
        let mut item = conflict_item(&src, &dst, false, ConflictDecision::OverwriteWithSource);
        item.tag = ConflictTag::CopyMove { queued_by: None };
        let _fail = crate::conflict_auto::FailNextPlace::arm_with_outside_file();
        let engine = apply_engine(vec![item]);
        assert_eq!(fs::read(&src).unwrap(), b"source-bytes");
        assert_eq!(fs::read(&dst).unwrap(), b"from-outside");
        assert_one_parked(dst.parent().unwrap(), b"dest-bytes");
        assert_eq!(engine.last_conflict_failures(), 1);
        assert!(!engine.conflict_auto_undo.is_empty());
    }

    /// Folder merge uses the same restore when a replaced file cannot be placed.
    #[test]
    fn folder_merge_restores_the_destination_when_the_place_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("Photos");
        let dst = tmp.path().join("dest").join("Photos");
        fs::create_dir(tmp.path().join("dest")).unwrap();
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dst).unwrap();
        fs::write(src.join("same.txt"), b"source-same").unwrap();
        fs::write(dst.join("same.txt"), b"dest-same").unwrap();
        let mut item = conflict_item(&src, &dst, false, ConflictDecision::OverwriteWithSource);
        item.tag = ConflictTag::CopyMove { queued_by: None };
        #[cfg(unix)]
        let engine = {
            let _mode = chmod_unreadable(&src.join("same.txt"));
            if !crate::test_perm::skip_unless_unreadable(
                &src.join("same.txt"),
                "folder_merge_restores_the_destination_when_the_place_fails",
            ) {
                return;
            }
            apply_engine(vec![item])
        };
        #[cfg(not(unix))]
        let engine = {
            let _fail = crate::conflict_auto::FailNextPlace::arm();
            apply_engine(vec![item])
        };
        assert_eq!(fs::read(src.join("same.txt")).unwrap(), b"source-same");
        assert_eq!(fs::read(dst.join("same.txt")).unwrap(), b"dest-same");
        assert!(!dst.join(".conflicts").exists());
        assert_eq!(engine.last_conflict_failures(), 1);
    }

    /// Folder merge leaves the parked file when the destination name is taken again.
    #[test]
    fn folder_merge_keeps_the_parked_file_when_the_destination_name_is_taken() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("Photos");
        let dst = tmp.path().join("dest").join("Photos");
        fs::create_dir(tmp.path().join("dest")).unwrap();
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dst).unwrap();
        fs::write(src.join("same.txt"), b"source-same").unwrap();
        fs::write(dst.join("same.txt"), b"dest-same").unwrap();
        let mut item = conflict_item(&src, &dst, false, ConflictDecision::OverwriteWithSource);
        item.tag = ConflictTag::CopyMove { queued_by: None };
        let _fail = crate::conflict_auto::FailNextPlace::arm_with_outside_file();
        let engine = apply_engine(vec![item]);
        assert_eq!(fs::read(src.join("same.txt")).unwrap(), b"source-same");
        assert_eq!(fs::read(dst.join("same.txt")).unwrap(), b"from-outside");
        assert_one_parked(&dst, b"dest-same");
        assert_eq!(engine.last_conflict_failures(), 1);
    }

    /// A park that creates `.conflicts` and then fails removes that empty folder.
    #[cfg(unix)]
    #[test]
    fn a_failed_park_removes_the_conflicts_folder_it_created() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("left").join("note.txt");
        let dest_dir = tmp.path().join("dest");
        let dst = dest_dir.join("note.txt");
        plant_file_pair(&src, &dst);
        let mut item = conflict_item(&src, &dst, false, ConflictDecision::OverwriteWithSource);
        item.tag = ConflictTag::CopyMove { queued_by: None };
        let _cross = crate::conflict_resolve::ForceCrossVolume::arm();
        let _mode = chmod_unreadable(&dst);
        if !crate::test_perm::skip_unless_unreadable(
            &dst,
            "a_failed_park_removes_the_conflicts_folder_it_created",
        ) {
            return;
        }
        let engine = apply_engine(vec![item]);
        drop(_mode);
        assert_eq!(fs::read(&dst).unwrap(), b"dest-bytes");
        assert_eq!(fs::read(&src).unwrap(), b"source-bytes");
        assert!(
            !dest_dir.join(".conflicts").exists(),
            "the empty .conflicts folder was left behind"
        );
        assert!(engine.conflict_auto_undo.is_empty());
        assert_eq!(engine.last_conflict_failures(), 1);
    }

    /// Windows share lock: another handle without delete sharing blocks the park.
    #[cfg(windows)]
    #[test]
    fn a_share_locked_destination_does_not_leave_an_empty_conflicts_folder() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("left").join("note.txt");
        let dest_dir = tmp.path().join("dest");
        let dst = dest_dir.join("note.txt");
        plant_file_pair(&src, &dst);
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .open(&dst)
            .unwrap();
        let mut item = conflict_item(&src, &dst, false, ConflictDecision::OverwriteWithSource);
        item.tag = ConflictTag::CopyMove { queued_by: None };
        let engine = apply_engine(vec![item]);
        drop(lock);
        if fs::read(&dst).unwrap() != b"dest-bytes" {
            crate::fs_safe::skip_environment(
                "a_share_locked_destination_does_not_leave_an_empty_conflicts_folder skipped: the share lock did not block the park",
            );
            return;
        }
        assert_eq!(fs::read(&src).unwrap(), b"source-bytes");
        assert!(
            !dest_dir.join(".conflicts").exists(),
            "the empty .conflicts folder was left behind"
        );
        assert!(engine.conflict_auto_undo.is_empty());
    }

    /// Copy undo leaves the placed file when the parked backup is gone.
    #[test]
    fn undo_of_copy_replace_keeps_the_placed_file_when_the_park_is_gone() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("left").join("note.txt");
        let dst = tmp.path().join("dest").join("note.txt");
        plant_file_pair(&src, &dst);
        let mut engine = apply_file_overwrite(&src, &dst, false);
        let parked = parked_files(dst.parent().unwrap());
        assert_eq!(parked.len(), 1);
        fs::remove_file(&parked[0]).unwrap();
        let i18n = I18n::new(crate::config::Language::Korean);
        let _ = engine.undo_last_conflict_auto(&i18n);
        assert_eq!(
            fs::read(&dst).unwrap(),
            b"source-bytes",
            "undo deleted the placed file after the park was gone"
        );
        assert_eq!(fs::read(&src).unwrap(), b"source-bytes");
        let line = engine.queued_notice_texts().join("\n");
        assert!(line.contains("note.txt"), "{line}");
    }

    /// Nested parks land in more than one `.conflicts` folder.
    #[test]
    fn nested_overwrite_names_every_park_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("Photos");
        let dst = tmp.path().join("dest").join("Photos");
        fs::create_dir(tmp.path().join("dest")).unwrap();
        plant_folder_merge(&src, &dst);
        let mut item = conflict_item(&src, &dst, true, ConflictDecision::OverwriteWithSource);
        item.tag = ConflictTag::CopyMove { queued_by: None };
        let mut engine = apply_engine(vec![item]);
        assert!(dst.join(".conflicts").is_dir());
        assert!(dst.join("nested").join(".conflicts").is_dir());
        assert_eq!(engine.auto_conflicts_dirs.len(), 2);
        let i18n = I18n::new(crate::config::Language::Korean);
        let queued = engine.queued_notice_texts().join("\n");
        assert!(
            queued.contains(&i18n.conflict_park_folders(2)),
            "notice did not name both park folders: {queued}"
        );
        engine.settle_conflict_link_notice(&i18n, &[]);
        let line = engine.status_line().unwrap_or("");
        assert!(
            line.contains(&i18n.conflict_park_folders(2)),
            "the settled notice did not name both park folders: {line}"
        );
    }
}
