use crate::ai_connection::{AiEndpoint, ChatRequest};
use crate::config::Language;
use crate::fs_engine::FileCategory;
use crate::i18n::I18n;
use crate::llm::fetch::{self, Fetcher};
use crate::llm::installer::{self, FeatureStatus, InstallJob, InstallOutcome, InstallPlan};
use crate::llm::launch::{self, Role};
use crate::llm::legacy::{self, LegacyModels};
use crate::llm::lock;
use crate::llm::manifest::{self, ArtifactKind, Feature, Manifest};
use crate::llm::store::{InstalledState, Layout};
use crate::llm::supervisor::{self, RuntimeState};
use crate::ui_kit::{self, Tone};
use eframe::egui;
use std::collections::{BTreeSet, VecDeque};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How far back download speed is averaged for the remaining-time line.
const SPEED_WINDOW: Duration = Duration::from_secs(5);

/// Remaining-time phrase from recent `(when, downloaded bytes)` samples.
/// Unknown speed is "남은 시간 계산 중"; under one second is "곧 끝남".
pub(crate) fn remaining_text(
    samples: &[(Instant, u64)],
    remaining_bytes: u64,
    lang: Language,
) -> String {
    let i18n = I18n::new(lang);
    if remaining_bytes == 0 {
        return i18n
            .pick([
                "곧 끝남",
                "finishing soon",
                "まもなく完了",
                "即将完成",
                "termina pronto",
                "gleich fertig",
            ])
            .to_string();
    }
    let Some(&(last_at, last_bytes)) = samples.last() else {
        return unknown_remaining(lang);
    };
    let window: Vec<(Instant, u64)> = samples
        .iter()
        .copied()
        .filter(|(at, _)| last_at.saturating_duration_since(*at) <= SPEED_WINDOW)
        .collect();
    let Some(&(first_at, first_bytes)) = window.first() else {
        return unknown_remaining(lang);
    };
    let elapsed = last_at.saturating_duration_since(first_at).as_secs_f64();
    if window.len() < 2 || elapsed <= 0.0 || last_bytes <= first_bytes {
        return unknown_remaining(lang);
    }
    let speed = (last_bytes - first_bytes) as f64 / elapsed;
    if speed <= 0.0 {
        return unknown_remaining(lang);
    }
    let secs = remaining_bytes as f64 / speed;
    if secs < 1.0 {
        return i18n
            .pick([
                "곧 끝남",
                "finishing soon",
                "まもなく完了",
                "即将完成",
                "termina pronto",
                "gleich fertig",
            ])
            .to_string();
    }
    let whole = secs.ceil() as u64;
    let minutes = whole / 60;
    let seconds = whole % 60;
    fill(
        lang,
        [
            "남은 시간 약 {}분 {}초",
            "about {} min {} s left",
            "残り約 {} 分 {} 秒",
            "大约剩余 {} 分 {} 秒",
            "quedan unos {} min {} s",
            "noch etwa {} Min. {} Sek.",
        ],
        [&minutes.to_string(), &seconds.to_string()],
    )
}

fn unknown_remaining(lang: Language) -> String {
    I18n::new(lang)
        .pick([
            "남은 시간 계산 중",
            "estimating time left",
            "残り時間を計算中",
            "正在计算剩余时间",
            "calculando el tiempo restante",
            "Restzeit wird berechnet",
        ])
        .to_string()
}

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

/// The Japanese, Chinese, Spanish and German text of a built-in template's
/// name or description, looked up by its English text.
fn template_other_languages(en: &str) -> Option<[&'static str; 4]> {
    Some(match en {
        "Cleans up messy Downloads directories into Installers, Archives, PDFs, Media, and Temp files." => ["散らかったダウンロードフォルダーをインストーラー、圧縮ファイル、PDF/文書、画像、一時ファイルにすっきり分けます。", "将杂乱的下载文件夹整理为安装程序、压缩包、PDF/文档、图像和临时文件。", "Ordena la carpeta de Descargas en instaladores, archivos comprimidos, PDF, multimedia y temporales.", "Räumt den Download-Ordner in Installer, Archive, PDFs, Medien und Temporäres auf."],
        "Converts to lowercase snake_case with clean underscore separators." => ["英字をすべて小文字にし、空白とハイフンをアンダースコア (_) にそろえます。", "将英文全部转为小写，并将空格和连字符统一为下划线 (_)。", "Convierte a minúsculas snake_case con guiones bajos.", "Wandelt in kleingeschriebenes snake_case mit Unterstrichen um."],
        "Organizes invoices, contracts, proposals, meeting notes, and spreadsheets into business folders." => ["請求書・領収書、契約書・法務、企画書・報告書、議事録・メモ、データシートを業務用のフォルダーに分類します。", "将发票/收据、合同/法务、方案/报告、会议记录/笔记和数据表自动分类到业务文件夹。", "Ordena facturas, contratos, propuestas, actas y hojas de cálculo en carpetas de trabajo.", "Ordnet Rechnungen, Verträge, Angebote, Protokolle und Tabellen in Geschäftsordner."],
        "Organizes source code, configuration manifests, markdown docs, and test datasets." => ["ソースコード、設定ファイル (JSON/TOML/YAML)、Markdown 文書、テスト/データセットを役割別に分類します。", "按用途分类源代码、配置文件 (JSON/TOML/YAML)、Markdown 文档和测试/数据集。", "Ordena código fuente, archivos de configuración, documentos Markdown y datos de prueba.", "Ordnet Quellcode, Konfigurationsdateien, Markdown-Dokumente und Testdaten."],
        "Overwrites destination only when source has a newer modification timestamp." => ["元のファイルの更新日時が新しいときだけ上書きします。", "仅当源文件的修改时间较新时才覆盖目标。", "Sobrescribe el destino solo si el origen es más reciente.", "Überschreibt das Ziel nur, wenn die Quelle neuer ist."],
        "Picks subfolders by filename keyword and file type rules." => ["ファイル名のキーワードと種類 (画像/文書/財務/コード/圧縮/インストーラー) のルールでサブフォルダーを決めます。", "按文件名关键词和类型 (图像/文档/财务/代码/压缩包/安装程序) 规则确定子文件夹。", "Elige subcarpetas según palabras del nombre y reglas de tipo de archivo.", "Wählt Unterordner nach Stichwörtern im Namen und Regeln zur Dateiart."],
        "Prefixes a tag picked by filename keyword and file type rules ([Finance], [Contract], [Report], [Screenshot], [Photo], [Code]). Tagging with the local d1 model is planned." => ["ファイル名のキーワードと種類のルールで選んだ [Finance]、[Contract]、[Report]、[Screenshot]、[Photo]、[Code] などのタグを先頭に付けます。(ローカルモデル d1 でのタグ選びは予定)", "按文件名关键词和类型规则选出 [Finance]、[Contract]、[Report]、[Screenshot]、[Photo]、[Code] 等标签并加在开头。(使用本地模型 d1 选择标签计划中)", "Antepone una etiqueta elegida por palabras del nombre y reglas de tipo ([Finance], [Contract], [Report], [Screenshot], [Photo], [Code]). El etiquetado con el modelo local d1 está previsto.", "Stellt einen Tag nach Namensstichwörtern und Dateiart voran ([Finance], [Contract], [Report], [Screenshot], [Photo], [Code]). Tags mit dem lokalen Modell d1 sind geplant."],
        "Prepends modification date (YYYY-MM-DD) and cleans filename tokens." => ["更新日 (YYYY-MM-DD) を先頭に付け、不要な語を除いて時系列に並ぶようにします。", "在开头加上修改日期 (YYYY-MM-DD) 并去除多余标记，保证按时间排序。", "Antepone la fecha de modificación (AAAA-MM-DD) y limpia el nombre.", "Stellt das Änderungsdatum (JJJJ-MM-TT) voran und bereinigt den Namen."],
        "Prepends the modification date and a keyword-rule tag for date-ordered archives." => ["更新日とキーワードルールのタグを付け、日付順に保管しやすい名前にします。", "同时加上修改日期和关键词规则标签，生成便于按日期归档的文件名。", "Antepone la fecha de modificación y una etiqueta por palabras clave para archivar por fecha.", "Stellt Änderungsdatum und Stichwort-Tag voran, für nach Datum geordnete Archive."],
        "Renames batch into clean sequential numbers (001, 002...)." => ["ファイルの種類と 3 桁の連番 (001, 002...) を付けてまとめて整理します。", "为文件加上类型和三位序号 (001, 002...) 批量整理。", "Renombra el lote con números secuenciales (001, 002...).", "Benennt den Stapel fortlaufend nummeriert um (001, 002...)."],
        "Separates camera rolls, screen captures, design mockups, video clips, and audio tracks." => ["カメラの写真、画面キャプチャ、デザイン案・ロゴ、編集動画、音声トラックをクリエイター向けのフォルダー構成に分けます。", "将相机照片、屏幕截图、设计稿/标志、剪辑视频和音轨分类到创作者文件夹结构。", "Separa fotos de cámara, capturas de pantalla, maquetas, vídeos y pistas de audio.", "Trennt Kamerafotos, Bildschirmfotos, Entwürfe, Videos und Audiospuren."],
        "Skips all identical or high-similarity (>=85%) files to prevent duplicates." => ["同一または類似度の高い (85% 以上) ファイルはすべてスキップして重複を防ぎます。", "跳过所有相同或高相似度 (>=85%) 的文件，防止重复。", "Omite todos los archivos idénticos o muy similares (>=85 %) para evitar duplicados.", "Überspringt alle gleichen oder sehr ähnlichen (>=85 %) Dateien, um Duplikate zu vermeiden."],
        "Skips exact SHA-256 matches, overwrites if high similarity & newer, keeps both if distinct." => ["SHA-256 が同じファイルは [スキップ]、類似度 80% 以上で新しいものは [上書き]、異なるファイルは [両方残す] に自動で決めます。", "SHA-256 相同的文件 [跳过]，相似度 80% 以上且较新的 [覆盖]，不同的文件 [两者都保留]。", "Omite coincidencias SHA-256 exactas, sobrescribe si es muy similar y más nuevo, y conserva ambos si son distintos.", "Überspringt exakte SHA-256-Treffer, überschreibt bei hoher Ähnlichkeit und neuerem Stand, behält sonst beide."],
        "Skips only 100% SHA-256 matches and renames all other colliding files so zero data is overwritten." => ["SHA-256 が完全に一致するものだけをスキップし、他の衝突ファイルはすべて名前を変えて、何も上書きしません。", "仅跳过 SHA-256 完全一致的文件，其余冲突文件全部重命名，不覆盖任何数据。", "Omite solo coincidencias SHA-256 exactas y renombra el resto para no sobrescribir nada.", "Überspringt nur exakte SHA-256-Treffer und benennt alle anderen um, sodass nichts überschrieben wird."],
        "Strips 'Copy of', '(1)', '[Final]' noise tokens and normalizes spacing." => ["'Copy of'、'(1)'、'[最終]' などの不要な重複表記を除き、空白を整えます。", "去除 'Copy of'、'(1)'、'[最终]' 等多余的重复标记并整理空格。", "Quita marcas como 'Copy of', '(1)' o '[Final]' y normaliza los espacios.", "Entfernt Marken wie 'Copy of', '(1)' oder '[Final]' und vereinheitlicht Leerzeichen."],
        "⚖ Hash & Similarity Rule Policy (Recommended)" => ["⚖ ハッシュ・類似度ルール (おすすめ)", "⚖ 哈希与相似度规则策略 (推荐)", "⚖ Política de hash y similitud (recomendada)", "⚖ Hash- und Ähnlichkeitsregel (empfohlen)"],
        "✨ Clean Copy & Noise Tags (Default)" => ["✨ コピー表記・不要タグを自動で整理 (基本)", "✨ 自动清理副本与杂乱标记 (默认)", "✨ Quitar marcas de copia y ruido (predeterminado)", "✨ Kopie- und Störmarken entfernen (Standard)"],
        "🏷 Keyword Tag ([Tag]_name)" => ["🏷 キーワードタグを付ける ([タグ]_name)", "🏷 添加关键词标签 ([标签]_name)", "🏷 Etiqueta por palabra clave ([Etiqueta]_nombre)", "🏷 Stichwort-Tag ([Tag]_name)"],
        "🐍 Developer snake_case Normalization" => ["🐍 開発向けスネークケース (snake_case)", "🐍 开发规范蛇形命名 (snake_case)", "🐍 Normalización snake_case", "🐍 snake_case-Vereinheitlichung"],
        "💻 Developer Source, Config & Docs Template" => ["💻 開発者向け ソース・設定・文書テンプレート", "💻 开发者源码、配置与文档模板", "💻 Plantilla de código, configuración y documentación", "💻 Vorlage für Quellcode, Konfiguration und Doku"],
        "💼 Business, Finance & Contracts Template" => ["💼 業務・財務・契約書向けテンプレート", "💼 业务、财务与合同文档模板", "💼 Plantilla de negocio, finanzas y contratos", "💼 Vorlage für Geschäft, Finanzen und Verträge"],
        "📁 Standard All-in-One Rule Organize" => ["📁 標準のルール分類 (基本)", "📁 标准一体化规则分类 (默认)", "📁 Organización estándar por reglas", "📁 Standard-Ordnung nach Regeln"],
        "📅 Date-Prefixed Standard (YYYY-MM-DD_name)" => ["📅 日付の接頭辞で標準化 (YYYY-MM-DD_name)", "📅 日期前缀标准化 (YYYY-MM-DD_name)", "📅 Prefijo de fecha estándar (AAAA-MM-DD_nombre)", "📅 Datumspräfix-Standard (JJJJ-MM-TT_name)"],
        "📸 Photos, Screenshots & Media Assets Template" => ["📸 写真・スクリーンショット・メディア素材テンプレート", "📸 照片、截图与媒体素材模板", "📸 Plantilla de fotos, capturas y multimedia", "📸 Vorlage für Fotos, Screenshots und Medien"],
        "🔢 Category + Sequential Numbering (001, 002...)" => ["🔢 種類 + 連番 (item_001, 002...)", "🔢 类别 + 序号 (item_001, 002...)", "🔢 Tipo + numeración (001, 002...)", "🔢 Art + fortlaufende Nummer (001, 002...)"],
        "🕒 Newer Timestamp Wins Sync Policy" => ["🕒 新しいほうを優先する同期", "🕒 较新时间优先同步策略", "🕒 Gana la fecha más reciente", "🕒 Neuerer Zeitstempel gewinnt"],
        "🗂 Date + Keyword Tag (YYYY-MM-DD_[Tag]_name)" => ["🗂 日付 + キーワードタグ (YYYY-MM-DD_[タグ]_name)", "🗂 日期 + 关键词标签 (YYYY-MM-DD_[标签]_name)", "🗂 Fecha + etiqueta (AAAA-MM-DD_[Etiqueta]_nombre)", "🗂 Datum + Stichwort-Tag (JJJJ-MM-TT_[Tag]_name)"],
        "🛡 100% Safe Preservation (Keep Both)" => ["🛡 100% 安全に保存 (両方残す)", "🛡 100% 安全保留 (两者都保留)", "🛡 Conservación 100 % segura (conservar ambos)", "🛡 100 % sicher bewahren (beide behalten)"],
        "🧹 Downloads Folder Declutter Template" => ["🧹 ダウンロードフォルダー整理テンプレート", "🧹 下载文件夹清理模板", "🧹 Plantilla para ordenar Descargas", "🧹 Vorlage zum Aufräumen von Downloads"],
        "🧹 Strict Deduplication Policy" => ["🧹 厳格な重複排除", "🧹 严格去重策略", "🧹 Política estricta contra duplicados", "🧹 Strenge Duplikatvermeidung"],
        "Stats by Extension" => ["拡張子別の容量統計", "按扩展名统计容量", "Estadísticas por extensión", "Statistik nach Endung"],
        "Backup by Date" => ["日付別にバックアップコピー", "按日期备份复制", "Copia de seguridad por fecha", "Sicherung nach Datum"],
        "Top 10 Largest" => ["大きいファイル TOP 10", "最大文件 TOP 10", "Los 10 más grandes", "Die 10 größten"],
        "Find SHA-256 Duplicates" => ["SHA-256 で重複を探す", "查找 SHA-256 重复文件", "Buscar duplicados SHA-256", "SHA-256-Duplikate finden"],
        "Find Empty/Temp" => ["空フォルダー/一時ファイルを探す", "查找空文件夹/临时文件", "Buscar vacíos/temporales", "Leere/temporäre finden"],
        "Export File Inventory CSV" => ["ファイル一覧を CSV に書き出す", "导出文件清单 CSV", "Exportar inventario CSV", "Dateiliste als CSV exportieren"],
        "Group files in current folder by extension and print count and total size table" => ["現在のフォルダーのファイルを拡張子ごとにまとめ、件数と合計サイズ (KB) を表で出力して", "将当前文件夹的文件按扩展名分组，并以表格输出数量和总大小 (KB)", "Agrupa los archivos de la carpeta actual por extensión y muestra una tabla con el número y el tamaño total", "Gruppiere die Dateien im aktuellen Ordner nach Endung und gib Anzahl und Gesamtgröße als Tabelle aus"],
        "Copy files into YYYY-MM-DD subfolders based on modified date" => ["現在のフォルダーのファイルを更新日 (YYYY-MM-DD) ごとのサブフォルダーに安全にコピーして", "将当前文件夹的文件按修改日期 (YYYY-MM-DD) 安全复制到子文件夹", "Copia los archivos en subcarpetas AAAA-MM-DD según la fecha de modificación", "Kopiere die Dateien nach Änderungsdatum in Unterordner JJJJ-MM-TT"],
        "Find the top 10 largest files in current directory and subdirectories" => ["現在のフォルダーとサブフォルダーで最も大きいファイル 10 個の名前とサイズを探して", "在当前文件夹及子文件夹中找出最大的 10 个文件的名称和大小", "Encuentra los 10 archivos más grandes de la carpeta actual y sus subcarpetas", "Finde die 10 größten Dateien im aktuellen Ordner und seinen Unterordnern"],
        "Find duplicate files with identical SHA-256 hashes in the current directory" => ["現在のフォルダーで SHA-256 ハッシュが同じ重複ファイルを探してグループごとに表示して", "在当前文件夹中查找 SHA-256 哈希相同的重复文件并按组显示", "Busca archivos duplicados con el mismo hash SHA-256 en la carpeta actual", "Finde Duplikate mit gleichem SHA-256-Hash im aktuellen Ordner"],
        "List empty folders and .tmp / .bak / .log temporary files in current directory" => ["現在のフォルダーの空のサブフォルダーと .tmp / .bak / .log 一時ファイルを一覧にして", "列出当前文件夹中的空子文件夹和 .tmp / .bak / .log 临时文件", "Lista las carpetas vacías y los archivos temporales .tmp / .bak / .log de la carpeta actual", "Liste leere Ordner und temporäre Dateien .tmp / .bak / .log im aktuellen Ordner auf"],
        "Export all filenames, extensions, sizes, and modified dates in current folder to file_inventory.csv" => ["現在のフォルダーのすべてのファイル名・拡張子・サイズ・更新日を file_inventory.csv に保存して", "将当前文件夹所有文件的名称、扩展名、大小和修改日期保存到 file_inventory.csv", "Exporta nombres, extensiones, tamaños y fechas de modificación de la carpeta actual a file_inventory.csv", "Exportiere Namen, Endungen, Größen und Änderungsdaten im aktuellen Ordner nach file_inventory.csv"],
        _ => return None,
    })
}

/// A built-in template's name or description in the UI language.
pub fn template_text(i18n: &I18n, ko: &'static str, en: &'static str) -> &'static str {
    let [ja, zh, es, de] = template_other_languages(en).unwrap_or([en; 4]);
    i18n.pick([ko, en, ja, zh, es, de])
}

macro_rules! template_text_methods {
    ($($t:ty),*) => {$(
        impl $t {
            pub fn name(&self, i18n: &I18n) -> &'static str {
                template_text(i18n, self.name_ko, self.name_en)
            }

            pub fn desc(&self, i18n: &I18n) -> &'static str {
                template_text(i18n, self.desc_ko, self.desc_en)
            }
        }
    )*};
}

template_text_methods!(
    BuiltInOrganizeTemplate,
    BuiltInRenameTemplate,
    BuiltInConflictTemplate
);

impl BuiltInAgentPromptTemplate {
    pub fn badge(&self, i18n: &I18n) -> &'static str {
        template_text(i18n, self.badge_ko, self.badge_en)
    }

    pub fn prompt(&self, i18n: &I18n) -> &'static str {
        template_text(i18n, self.prompt_ko, self.prompt_en)
    }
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
            badge_ko: "확장자별 용량 통계",
            badge_en: "Stats by Extension",
            prompt_ko: "현재 폴더의 파일들을 확장자별로 그룹화해서 개수와 총 용량(KB) 통계를 표로 출력해줘",
            prompt_en: "Group files in current folder by extension and print count and total size table",
        },
        BuiltInAgentPromptTemplate {
            id: "tpl_agt_date_backup",
            badge_ko: "날짜별 백업 폴더 복사",
            badge_en: "Backup by Date",
            prompt_ko: "현재 폴더의 모든 파일을 수정일(YYYY-MM-DD) 기준 하위 폴더를 만들어 안전하게 복사해줘",
            prompt_en: "Copy files into YYYY-MM-DD subfolders based on modified date",
        },
        BuiltInAgentPromptTemplate {
            id: "tpl_agt_top_large",
            badge_ko: "대용량 파일 TOP 10",
            badge_en: "Top 10 Largest",
            prompt_ko: "현재 폴더 및 하위 폴더에서 가장 용량이 큰 상위 10개 파일의 이름과 크기를 찾아줘",
            prompt_en: "Find the top 10 largest files in current directory and subdirectories",
        },
        BuiltInAgentPromptTemplate {
            id: "tpl_agt_sha256_dups",
            badge_ko: "SHA-256 중복 파일 탐색",
            badge_en: "Find SHA-256 Duplicates",
            prompt_ko: "현재 폴더에서 SHA-256 해시가 동일한 중복 파일들을 찾아서 그룹별로 보여줘",
            prompt_en: "Find duplicate files with identical SHA-256 hashes in the current directory",
        },
        BuiltInAgentPromptTemplate {
            id: "tpl_agt_empty_temp",
            badge_ko: "빈 폴더/임시파일 탐색",
            badge_en: "Find Empty/Temp",
            prompt_ko: "현재 폴더에서 비어있는 하위 폴더나 .tmp, .bak, .log 임시 파일 목록을 조회해줘",
            prompt_en: "List empty folders and .tmp / .bak / .log temporary files in current directory",
        },
        BuiltInAgentPromptTemplate {
            id: "tpl_agt_csv_inventory",
            badge_ko: "파일 목록 CSV 내보내기",
            badge_en: "Export File Inventory CSV",
            prompt_ko: "현재 폴더의 모든 파일 이름, 확장자, 크기, 수정일을 file_inventory.csv 파일로 저장해줘",
            prompt_en: "Export all filenames, extensions, sizes, and modified dates in current folder to file_inventory.csv",
        },
    ]
}

// ============================================================================
// 2. LOCAL AI FEATURES: ON-DEMAND INSTALLER AND THE LOCAL SERVER'S STATUS
// ============================================================================

/// How often the hub re-reads `installed.json` and file sizes while it is shown.
const STATUS_TTL: Duration = Duration::from_secs(2);

/// How long removing or rolling back waits for this process's server to end.
const STOP_WAIT: Duration = Duration::from_secs(10);

/// A change to installed files that the user asked for. See [`change_files`].
#[derive(Debug, Clone)]
pub enum FileChange {
    /// Turn a feature off, deleting its files when `delete`.
    Remove { feature: Feature, delete: bool },
    /// Hash every file of a feature again; files that do not match are deleted.
    Reverify {
        feature: Feature,
        state: Box<InstalledState>,
    },
    /// Go back to the previous version of a feature.
    RollBack(Feature),
}

impl FileChange {
    fn feature(&self) -> Feature {
        match self {
            FileChange::Remove { feature, .. } | FileChange::Reverify { feature, .. } => *feature,
            FileChange::RollBack(f) => *f,
        }
    }
}

/// What a [`FileChange`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileChangeDone {
    Removed {
        deleted: bool,
        freed: u64,
    },
    /// The names of the files that did not match (and were deleted).
    Verified(Vec<String>),
    RolledBack,
}

/// Ends this process's local AI server and keeps it off, then makes `change` while
/// holding the runtime lock, so no window or process starts a server on these files
/// meanwhile. Changes nothing and fails with [`lock::RUNTIME_NOT_STOPPED`] when the
/// server was not confirmed ended in time, or with [`lock::RUNTIME_BUSY`] (naming its
/// pid) when another app process runs the local AI. Blocks (hashing can take minutes):
/// call it off the UI thread.
pub fn change_files(layout: &Layout, change: &FileChange) -> Result<FileChangeDone, String> {
    change_files_within(layout, change, STOP_WAIT)
}

/// [`change_files`] waiting at most `stop_wait` for the server to end.
#[doc(hidden)]
pub fn change_files_within(
    layout: &Layout,
    change: &FileChange,
    stop_wait: Duration,
) -> Result<FileChangeDone, String> {
    // Made if missing, so no other window can start a server during the change.
    let _paused = supervisor::for_layout(layout).pause(stop_wait)?;
    let _held = lock::RuntimeLock::try_acquire(layout)?;
    match change {
        FileChange::Remove { feature, delete } => {
            installer::remove_feature(layout, *feature, *delete).map(|freed| {
                FileChangeDone::Removed {
                    deleted: *delete,
                    freed,
                }
            })
        }
        FileChange::Reverify { feature, state } => {
            installer::reverify(layout, state, *feature).map(FileChangeDone::Verified)
        }
        FileChange::RollBack(feature) => {
            installer::roll_back(layout, *feature).map(|_| FileChangeDone::RolledBack)
        }
    }
}

/// Substitutes `{}` placeholders, in order, in the sentence for `lang`.
fn fill<const N: usize>(lang: Language, texts: [&'static str; 6], args: [&str; N]) -> String {
    let template = I18n::new(lang).pick(texts);
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    for arg in args {
        match rest.split_once("{}") {
            Some((head, tail)) => {
                out.push_str(head);
                out.push_str(arg);
                rest = tail;
            }
            None => break,
        }
    }
    out.push_str(rest);
    out
}

/// The banner for a finished [`FileChange`] of `feature`.
fn change_banner(
    feature: Feature,
    result: &Result<FileChangeDone, String>,
    lang: Language,
) -> String {
    let label = feature.label(lang);
    match result {
        Err(e) => format!("❌ {}", lock::localize(e, lang)),
        Ok(FileChangeDone::Removed {
            deleted: true,
            freed,
        }) => {
            let freed = installer::gb(*freed);
            fill(
                lang,
                [
                    "🗑 {}을(를) 껐고 {}를 지웠습니다.",
                    "🗑 Turned off {} and deleted {}.",
                    "🗑 {} をオフにし、{} を削除しました。",
                    "🗑 已关闭 {}，并删除了 {}。",
                    "🗑 Se desactivó {} y se borró {}.",
                    "🗑 {} wurde ausgeschaltet und {} gelöscht.",
                ],
                [label, &freed],
            )
        }
        Ok(FileChangeDone::Removed { .. }) => fill(
            lang,
            [
                "{}을(를) 껐습니다. 파일은 남겨 두었습니다.",
                "Turned off {}. Its files are kept.",
                "{} をオフにしました。ファイルは残しています。",
                "已关闭 {}。文件已保留。",
                "Se desactivó {}. Sus archivos se conservan.",
                "{} wurde ausgeschaltet. Die Dateien bleiben erhalten.",
            ],
            [label],
        ),
        Ok(FileChangeDone::Verified(bad)) => {
            if bad.is_empty() {
                I18n::new(lang)
                    .pick([
                        "✅ 모든 파일이 맞습니다.",
                        "✅ Every file matches.",
                        "✅ すべてのファイルが一致しています。",
                        "✅ 所有文件均匹配。",
                        "✅ Todos los archivos coinciden.",
                        "✅ Alle Dateien stimmen überein.",
                    ])
                    .to_string()
            } else {
                let names = bad.join(", ");
                fill(
                    lang,
                    [
                        "⚠ 맞지 않아 지운 파일: {}. 다시 설치하세요.",
                        "⚠ Deleted files that did not match: {}. Reinstall.",
                        "⚠ 一致しないため削除したファイル: {}。再インストールしてください。",
                        "⚠ 已删除不匹配的文件: {}。请重新安装。",
                        "⚠ Archivos borrados por no coincidir: {}. Vuelva a instalar.",
                        "⚠ Gelöschte Dateien, die nicht übereinstimmten: {}. Neu installieren.",
                    ],
                    [&names],
                )
            }
        }
        Ok(FileChangeDone::RolledBack) => I18n::new(lang)
            .pick([
                "↩ 이전 버전으로 돌아갔습니다.",
                "↩ Rolled back to the previous version.",
                "↩ 前のバージョンに戻しました。",
                "↩ 已回退到上一版本。",
                "↩ Se volvió a la versión anterior.",
                "↩ Auf die vorherige Version zurückgesetzt.",
            ])
            .to_string(),
    }
}

/// A [`FileChange`] running off the UI thread.
struct PendingChange {
    feature: Feature,
    result: Arc<Mutex<Option<Result<FileChangeDone, String>>>>,
}

/// A "try it" run of one role, done off the UI thread.
struct Trial {
    role: Role,
    result: Arc<Mutex<Option<Result<String, String>>>>,
}

/// The banner of emergency mode (the instance lock could not be taken: `why`).
pub fn emergency_message(why: &str, lang: Language) -> String {
    fill(
        lang,
        [
            "⚠ 비상 모드: 앱 실행 잠금을 잡지 못해, 이번 실행에서는 로컬 AI와 설치를 끕니다. 파일 관리는 그대로 됩니다. ({})",
            "⚠ Emergency mode: the app's run lock could not be taken, so the local AI and installs are off for this run. File management works as usual. ({})",
            "⚠ 緊急モード: アプリの実行ロックを取得できなかったため、今回の実行ではローカル AI とインストールをオフにします。ファイル管理はそのまま使えます。({})",
            "⚠ 紧急模式: 未能取得应用运行锁，因此本次运行关闭本地 AI 和安装。文件管理仍可照常使用。({})",
            "⚠ Modo de emergencia: no se pudo tomar el bloqueo de ejecución de la aplicación, así que la IA local y las instalaciones quedan desactivadas en esta ejecución. La gestión de archivos sigue funcionando. ({})",
            "⚠ Notmodus: Die Ausführungssperre der App konnte nicht gesetzt werden, daher sind die lokale KI und Installationen für diesen Lauf aus. Die Dateiverwaltung funktioniert wie gewohnt. ({})",
        ],
        [why],
    )
}

/// How the local runtime's state is named, in the status bar and the local AI panel.
/// `Starting` is the "모델 준비 중" state of PR 7d: the model is loading and requests
/// get [`supervisor::RuntimeError::Preparing`] instead of waiting.
pub fn runtime_badge(state: &RuntimeState, lang: Language) -> (Tone, String) {
    match state {
        RuntimeState::Stopped => (
            Tone::Neutral,
            I18n::new(lang)
                .pick(["꺼짐", "Off", "オフ", "关闭", "Apagado", "Aus"])
                .to_string(),
        ),
        RuntimeState::Starting(r) => (
            Tone::Accent,
            fill(
                lang,
                [
                    "{} 모델 준비 중…",
                    "Getting the {} model ready…",
                    "{} モデルを準備中…",
                    "正在准备{}模型…",
                    "Preparando el modelo de {}…",
                    "Das {}-Modell wird vorbereitet…",
                ],
                [r.label(lang)],
            ),
        ),
        RuntimeState::Ready(r) => (
            Tone::Success,
            fill(
                lang,
                [
                    "{} 서버 실행 중",
                    "{} server running",
                    "{} サーバー稼働中",
                    "{}服务器运行中",
                    "Servidor de {} en ejecución",
                    "{}-Server läuft",
                ],
                [r.label(lang)],
            ),
        ),
        RuntimeState::Stopping(r) => (
            Tone::Neutral,
            fill(
                lang,
                [
                    "{} 모델 내리는 중…",
                    "Unloading the {} model…",
                    "{} モデルを解放中…",
                    "正在卸载{}模型…",
                    "Descargando el modelo de {}…",
                    "Das {}-Modell wird entladen…",
                ],
                [r.label(lang)],
            ),
        ),
        RuntimeState::Restarting(r) => (
            Tone::Warning,
            fill(
                lang,
                [
                    "{} 서버가 멈춰 다시 시작하는 중…",
                    "The {} server stopped; starting it again…",
                    "{} サーバーが止まったため、再起動しています…",
                    "{}服务器已停止，正在重新启动…",
                    "El servidor de {} se detuvo; se está iniciando de nuevo…",
                    "Der {}-Server ist stehen geblieben und wird neu gestartet…",
                ],
                [r.label(lang)],
            ),
        ),
        RuntimeState::Failed(r) => (
            Tone::Danger,
            fill(
                lang,
                [
                    "{} 서버가 계속 실패해 멈춤",
                    "The {} server kept failing and was stopped",
                    "{} サーバーが繰り返し失敗したため停止しました",
                    "{}服务器持续失败，已停止",
                    "El servidor de {} falló una y otra vez y se detuvo",
                    "Der {}-Server ist wiederholt fehlgeschlagen und wurde gestoppt",
                ],
                [r.label(lang)],
            ),
        ),
    }
}

/// The status bar's "로컬 런타임" item for the server under `layout` ("off" when none
/// was started in this run), and whether the state is passing, so the caller keeps
/// repainting until it settles.
pub fn runtime_status_line(layout: Option<&Layout>, lang: Language) -> (Tone, String, bool) {
    let state = layout
        .and_then(|l| supervisor::existing(&l.root))
        .map_or(RuntimeState::Stopped, |s| s.status().state);
    let passing = matches!(
        state,
        RuntimeState::Starting(_) | RuntimeState::Stopping(_) | RuntimeState::Restarting(_)
    );
    let (tone, text) = runtime_badge(&state, lang);
    let prefix = I18n::new(lang).pick([
        "로컬 런타임",
        "Local runtime",
        "ローカルランタイム",
        "本地运行时",
        "Entorno local",
        "Lokale Laufzeit",
    ]);
    (tone, format!("{prefix}: {text}"), passing)
}

/// Where a feature's local model stands, as the AI settings show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalModel {
    /// Nothing can be installed here: no data folder, no runtime for this platform, or
    /// the install record cannot be read.
    Unavailable,
    Installing,
    Status(FeatureStatus),
}

/// One feature's local model: its state, the model file's name and the model size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalModelLine {
    pub model: LocalModel,
    pub name: Option<String>,
    pub size: u64,
}

impl LocalModelLine {
    /// Whether the model can answer now: installed, perhaps with an update waiting.
    pub fn is_ready(&self) -> bool {
        matches!(
            self.model,
            LocalModel::Status(FeatureStatus::Installed | FeatureStatus::UpdateAvailable)
        )
    }

    /// Whether "설치…" makes sense: not installed, an update, or damaged files.
    pub fn can_install(&self) -> bool {
        matches!(
            self.model,
            LocalModel::Status(
                FeatureStatus::NotInstalled
                    | FeatureStatus::UpdateAvailable
                    | FeatureStatus::Damaged(_)
            )
        )
    }

    /// The chip: "설치됨", "설치 안 됨", "업데이트 있음", "손상됨", "설치 중", "설치 못 함".
    pub fn chip(&self, lang: Language) -> (Tone, &'static str) {
        let i18n = I18n::new(lang);
        match &self.model {
            LocalModel::Status(FeatureStatus::Installed) => (
                Tone::Success,
                i18n.pick([
                    "설치됨",
                    "Installed",
                    "インストール済み",
                    "已安装",
                    "Instalado",
                    "Installiert",
                ]),
            ),
            LocalModel::Status(FeatureStatus::NotInstalled) => (
                Tone::Neutral,
                i18n.pick([
                    "설치 안 됨",
                    "Not installed",
                    "未インストール",
                    "未安装",
                    "No instalado",
                    "Nicht installiert",
                ]),
            ),
            LocalModel::Status(FeatureStatus::UpdateAvailable) => (
                Tone::Accent,
                i18n.pick([
                    "업데이트 있음",
                    "Update available",
                    "アップデートあり",
                    "有可用更新",
                    "Actualización disponible",
                    "Update verfügbar",
                ]),
            ),
            LocalModel::Status(FeatureStatus::Damaged(_)) => (
                Tone::Danger,
                i18n.pick([
                    "손상됨",
                    "Damaged",
                    "破損",
                    "已损坏",
                    "Dañado",
                    "Beschädigt",
                ]),
            ),
            LocalModel::Installing => (
                Tone::Accent,
                i18n.pick([
                    "설치 중",
                    "Installing",
                    "インストール中",
                    "安装中",
                    "Instalando",
                    "Wird installiert",
                ]),
            ),
            LocalModel::Unavailable => (
                Tone::Neutral,
                i18n.pick([
                    "설치할 수 없음",
                    "Cannot install",
                    "インストールできません",
                    "无法安装",
                    "No se puede instalar",
                    "Installation nicht möglich",
                ]),
            ),
        }
    }

    /// The grey text after the chip: the model and its size once installed, the
    /// download size before.
    pub fn detail(&self, lang: Language) -> String {
        let size = installer::gb(self.size);
        match &self.model {
            LocalModel::Status(FeatureStatus::Installed) => match &self.name {
                Some(name) => format!("{name} · {size}"),
                None => size,
            },
            LocalModel::Status(FeatureStatus::Damaged(file)) => fill(
                lang,
                [
                    "{} 파일을 다시 받아야 합니다",
                    "{} has to be downloaded again",
                    "{} を再ダウンロードする必要があります",
                    "必须重新下载 {}",
                    "Hay que volver a descargar {}",
                    "{} muss erneut heruntergeladen werden",
                ],
                [file],
            ),
            LocalModel::Unavailable => I18n::new(lang)
                .pick([
                    "이 컴퓨터에서는 로컬 모델을 설치할 수 없습니다",
                    "Local models cannot be installed on this computer",
                    "このコンピューターではローカルモデルをインストールできません",
                    "无法在这台计算机上安装本地模型",
                    "No se pueden instalar modelos locales en este equipo",
                    "Auf diesem Computer können keine lokalen Modelle installiert werden",
                ])
                .to_string(),
            _ => fill(
                lang,
                [
                    "로컬로 쓰려면 약 {}를 받습니다",
                    "About {} to download to use it locally",
                    "ローカルで使うには約 {} をダウンロードします",
                    "要在本地使用，大约需要下载 {}",
                    "Hay que descargar unos {} para usarlo en local",
                    "Etwa {} zum Herunterladen für die lokale Nutzung",
                ],
                [&size],
            ),
        }
    }
}

/// One row of the consent screen's file table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsentRow {
    pub name: String,
    pub purpose: String,
    pub size: String,
}

/// One of the three summary boxes under the file table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsentBox {
    pub title: String,
    pub value: String,
    pub sub: String,
}

fn consent_title(plan: &InstallPlan, lang: Language) -> String {
    let label = plan.feature.label(lang);
    if plan.is_update {
        fill(
            lang,
            [
                "{} 업데이트",
                "Update {}",
                "{} をアップデート",
                "更新 {}",
                "Actualizar {}",
                "{} aktualisieren",
            ],
            [label],
        )
    } else {
        fill(
            lang,
            [
                "{} 설치",
                "Install {}",
                "{} をインストール",
                "安装 {}",
                "Instalar {}",
                "{} installieren",
            ],
            [label],
        )
    }
}

fn consent_intro(feature: Feature, lang: Language) -> &'static str {
    let i18n = I18n::new(lang);
    match feature {
        Feature::Classify => i18n.pick([
            "파일 이름·종류·날짜를 보고 알맞은 폴더를 고르는 로컬 모델(d1)을 받습니다. 받은 모델은 이 컴퓨터 안에서만 실행됩니다.",
            "Downloads a local model (d1) that picks a folder from a file's name, type and date. It runs only on this computer.",
            "ファイル名、種類、日付を見て適切なフォルダーを選ぶローカルモデル (d1) を受け取ります。受け取ったモデルはこのコンピューターの中だけで動きます。",
            "下载根据文件名、类型和日期选择合适文件夹的本地模型 (d1)。下载的模型只在这台计算机上运行。",
            "Descarga un modelo local (d1) que elige una carpeta a partir del nombre, el tipo y la fecha de un archivo. Solo se ejecuta en este equipo.",
            "Lädt ein lokales Modell (d1) herunter, das anhand von Name, Art und Datum einer Datei einen Ordner wählt. Es läuft nur auf diesem Computer.",
        ]),
        Feature::ClassifyImages => i18n.pick([
            "분류할 때 이미지 내용도 볼 수 있게 d1의 이미지 부품을 받습니다. 받은 모델은 이 컴퓨터 안에서만 실행됩니다.",
            "Downloads d1's image part, so classification can also look at images. It runs only on this computer.",
            "分類するとき画像の内容も見られるように、d1 の画像部品を受け取ります。受け取ったモデルはこのコンピューターの中だけで動きます。",
            "下载 d1 的图像部件，使分类时也能查看图像内容。下载的模型只在这台计算机上运行。",
            "Descarga la parte de imagen de d1, para que la clasificación también pueda mirar imágenes. Solo se ejecuta en este equipo.",
            "Lädt den Bildteil von d1 herunter, damit die Klassifikation auch Bilder ansehen kann. Es läuft nur auf diesem Computer.",
        ]),
        Feature::Vision => i18n.pick([
            "이미지 내용을 이해하는 로컬 모델을 받습니다. 받은 모델은 이 컴퓨터 안에서만 실행됩니다.",
            "Downloads a local model that understands images. It runs only on this computer.",
            "画像の内容を理解するローカルモデルを受け取ります。受け取ったモデルはこのコンピューターの中だけで動きます。",
            "下载能理解图像内容的本地模型。下载的模型只在这台计算机上运行。",
            "Descarga un modelo local que entiende el contenido de las imágenes. Solo se ejecuta en este equipo.",
            "Lädt ein lokales Modell herunter, das Bildinhalte versteht. Es läuft nur auf diesem Computer.",
        ]),
        Feature::Script => i18n.pick([
            "작업 스크립트를 쓰는 로컬 모델을 받습니다. 받은 모델은 이 컴퓨터 안에서만 실행됩니다.",
            "Downloads a local model that writes task scripts. It runs only on this computer.",
            "作業スクリプトを書くローカルモデルを受け取ります。受け取ったモデルはこのコンピューターの中だけで動きます。",
            "下载用于编写任务脚本的本地模型。下载的模型只在这台计算机上运行。",
            "Descarga un modelo local que escribe scripts de tareas. Solo se ejecuta en este equipo.",
            "Lädt ein lokales Modell herunter, das Aufgabenskripte schreibt. Es läuft nur auf diesem Computer.",
        ]),
        Feature::EmbedGemma2 | Feature::EmbedQwen3 | Feature::EmbedLfm => i18n.pick([
            "폴더 안 문서를 뜻으로 찾게 해 주는 로컬 임베딩 모델을 받습니다. 받은 모델은 이 컴퓨터 안에서만 실행되고, 문서 내용은 밖으로 나가지 않습니다.",
            "Downloads a local embedding model that finds documents in the folder by meaning. It runs only on this computer; document text never leaves it.",
            "フォルダー内の文書を意味で探せるローカル埋め込みモデルを受け取ります。受け取ったモデルはこのコンピューターの中だけで動き、文書の内容は外に出ません。",
            "下载按含义查找文件夹内文档的本地嵌入模型。下载的模型只在这台计算机上运行，文档内容不会离开本机。",
            "Descarga un modelo de incrustación local que encuentra documentos de la carpeta por su significado. Solo se ejecuta en este equipo; el texto de los documentos no sale de él.",
            "Lädt ein lokales Einbettungsmodell herunter, das Dokumente im Ordner nach Bedeutung findet. Es läuft nur auf diesem Computer; der Dokumenttext verlässt ihn nicht.",
        ]),
        Feature::QueryQwen3 => i18n.pick([
            "규칙이 풀지 못한 검색 질문 속 날짜·종류·정렬·제외 조건을 읽어 내는 로컬 모델(Qwen3-4B-Instruct-2507, Apache-2.0)을 받습니다. 이 컴퓨터 안에서만 실행됩니다. 없어도 규칙으로 검색합니다.",
            "Downloads a local model (Qwen3-4B-Instruct-2507, Apache-2.0) that reads dates, kinds, order and exclusions the rules could not read from search questions. It runs only on this computer. Without it, rules read them.",
            "ルールが読み取れなかった検索質問の日付・種類・並び・除外条件を読み取るローカルモデル (Qwen3-4B-Instruct-2507, Apache-2.0) を受け取ります。このコンピューターの中だけで動きます。なくてもルールで検索します。",
            "下载本地模型 (Qwen3-4B-Instruct-2507, Apache-2.0)，用于读取规则未能解析的搜索问题中的日期、类型、排序和排除条件。只在这台计算机上运行。没有它时仍按规则搜索。",
            "Descarga un modelo local (Qwen3-4B-Instruct-2507, Apache-2.0) que lee fechas, tipos, orden y exclusiones que las reglas no pudieron leer en las preguntas de búsqueda. Solo se ejecuta en este equipo. Sin él, las reglas las leen.",
            "Lädt ein lokales Modell (Qwen3-4B-Instruct-2507, Apache-2.0) herunter, das Daten, Arten, Sortierung und Ausschlüsse liest, die Regeln aus Suchfragen nicht lesen konnten. Es läuft nur auf diesem Computer. Ohne es lesen die Regeln sie.",
        ]),
        Feature::QueryGemma4 => i18n.pick([
            "규칙이 풀지 못한 검색 질문 속 날짜·종류·정렬·제외 조건을 읽어 내는 로컬 모델(Gemma 4 E4B, Apache-2.0)을 받습니다. Qwen3-4B보다 크고 두 배쯤 느립니다. 이 컴퓨터 안에서만 실행됩니다. 없어도 규칙으로 검색합니다.",
            "Downloads a local model (Gemma 4 E4B, Apache-2.0) that reads dates, kinds, order and exclusions the rules could not read from search questions. It is larger than Qwen3-4B and about twice as slow. It runs only on this computer. Without it, rules read them.",
            "ルールが読み取れなかった検索質問の日付・種類・並び・除外条件を読み取るローカルモデル (Gemma 4 E4B, Apache-2.0) を受け取ります。Qwen3-4B より大きく、およそ 2 倍遅いです。このコンピューターの中だけで動きます。なくてもルールで検索します。",
            "下载本地模型 (Gemma 4 E4B, Apache-2.0)，用于读取规则未能解析的搜索问题中的日期、类型、排序和排除条件。它比 Qwen3-4B 更大，大约慢一倍。只在这台计算机上运行。没有它时仍按规则搜索。",
            "Descarga un modelo local (Gemma 4 E4B, Apache-2.0) que lee fechas, tipos, orden y exclusiones que las reglas no pudieron leer en las preguntas de búsqueda. Es más grande que Qwen3-4B y unas dos veces más lento. Solo se ejecuta en este equipo. Sin él, las reglas las leen.",
            "Lädt ein lokales Modell (Gemma 4 E4B, Apache-2.0) herunter, das Daten, Arten, Sortierung und Ausschlüsse liest, die Regeln aus Suchfragen nicht lesen konnten. Es ist größer als Qwen3-4B und etwa doppelt so langsam. Es läuft nur auf diesem Computer. Ohne es lesen die Regeln sie.",
        ]),
    }
}

/// The consent screen's file table: the runtime archive first (when it is still
/// needed), then the feature's files, each with what it is for and what is left to get.
pub fn consent_rows(plan: &InstallPlan, lang: Language) -> Vec<ConsentRow> {
    let label = plan.feature.label(lang);
    plan.runtime
        .iter()
        .chain(plan.files.iter())
        .map(|f| {
            let purpose = match f.artifact.kind {
                ArtifactKind::RuntimeArchive => I18n::new(lang)
                    .pick([
                        "공통 런타임 · 한 번만 받음",
                        "Shared runtime · downloaded once",
                        "共通ランタイム · 一度だけ受け取り",
                        "共享运行时 · 只下载一次",
                        "Entorno compartido · se descarga una vez",
                        "Gemeinsame Laufzeit · einmal heruntergeladen",
                    ])
                    .to_string(),
                ArtifactKind::License => I18n::new(lang)
                    .pick([
                        "라이선스 전문",
                        "License text",
                        "ライセンス全文",
                        "许可证全文",
                        "Texto de la licencia",
                        "Lizenztext",
                    ])
                    .to_string(),
                ArtifactKind::Model => fill(
                    lang,
                    [
                        "{} 모델",
                        "{} model",
                        "{} モデル",
                        "{} 模型",
                        "Modelo de {}",
                        "{}-Modell",
                    ],
                    [label],
                ),
            };
            let size = installer::gb(f.artifact.size);
            let size = if f.present {
                fill(
                    lang,
                    [
                        "{} · 이미 있음",
                        "{} · already here",
                        "{} · すでにあります",
                        "{} · 已存在",
                        "{} · ya está aquí",
                        "{} · bereits vorhanden",
                    ],
                    [&size],
                )
            } else if f.partial > 0 {
                let partial = installer::gb(f.partial);
                fill(
                    lang,
                    [
                        "{} · {} 받아 둠",
                        "{} · {} downloaded",
                        "{} · {} 受け取り済み",
                        "{} · 已下载 {}",
                        "{} · {} descargado",
                        "{} · {} heruntergeladen",
                    ],
                    [&size, &partial],
                )
            } else {
                size
            };
            ConsentRow {
                name: f.artifact.name.clone(),
                purpose,
                size,
            }
        })
        .collect()
}

/// The download, the disk use after install, and the free space.
pub fn consent_summary(plan: &InstallPlan, lang: Language) -> [ConsentBox; 3] {
    let partial: u64 = plan
        .files
        .iter()
        .chain(plan.runtime.as_ref())
        .map(|f| f.partial)
        .sum();
    let downloaded = installer::gb(partial);
    let download = ConsentBox {
        title: I18n::new(lang)
            .pick([
                "받을 다운로드",
                "To download",
                "受け取るダウンロード",
                "待下载",
                "Por descargar",
                "Herunterzuladen",
            ])
            .to_string(),
        value: installer::gb(plan.download_bytes),
        sub: if partial > 0 {
            fill(
                lang,
                [
                    "받아 둔 {}는 다시 받지 않음",
                    "{} already downloaded is kept",
                    "受け取り済みの {} は再ダウンロードしません",
                    "已下载的 {} 不会重新下载",
                    "Lo ya descargado ({}) se conserva",
                    "Bereits heruntergeladene {} werden behalten",
                ],
                [&downloaded],
            )
        } else {
            I18n::new(lang)
                .pick([
                    "받다 만 파일 없음",
                    "No unfinished downloads",
                    "途中のダウンロードはありません",
                    "没有未完成的下载",
                    "No hay descargas incompletas",
                    "Keine unfertigen Downloads",
                ])
                .to_string()
        },
    };
    let disk_bytes = installer::gb(plan.disk_bytes);
    let unpacked = installer::gb(plan.runtime_unpacked);
    let disk = ConsentBox {
        title: I18n::new(lang)
            .pick([
                "설치 후 사용량",
                "Disk use",
                "インストール後の使用量",
                "安装后占用",
                "Uso de disco",
                "Speicherbedarf",
            ])
            .to_string(),
        value: fill(
            lang,
            ["약 {}", "About {}", "約 {}", "约 {}", "Unos {}", "Etwa {}"],
            [&disk_bytes],
        ),
        sub: if plan.runtime_unpacked > 0 {
            fill(
                lang,
                [
                    "런타임 압축 해제 {} 포함 (어림값)",
                    "Includes {} for the unpacked runtime (estimate)",
                    "展開後のランタイム {} を含む (概算)",
                    "含解压后的运行时 {} (估算)",
                    "Incluye {} del entorno descomprimido (estimación)",
                    "Enthält {} für die entpackte Laufzeit (Schätzung)",
                ],
                [&unpacked],
            )
        } else {
            I18n::new(lang)
                .pick([
                    "런타임은 이미 있음",
                    "The runtime is already here",
                    "ランタイムはすでにあります",
                    "运行时已存在",
                    "El entorno ya está aquí",
                    "Die Laufzeit ist bereits vorhanden",
                ])
                .to_string()
        },
    };
    let free = ConsentBox {
        title: I18n::new(lang)
            .pick([
                "남은 공간",
                "Free space",
                "空き容量",
                "剩余空间",
                "Espacio libre",
                "Freier Speicher",
            ])
            .to_string(),
        value: plan.free_bytes.map(installer::gb).unwrap_or_else(|| {
            I18n::new(lang)
                .pick([
                    "알 수 없음",
                    "Unknown",
                    "不明",
                    "未知",
                    "Desconocido",
                    "Unbekannt",
                ])
                .to_string()
        }),
        sub: match plan.free_bytes {
            Some(f) => {
                let after = installer::gb(f.saturating_sub(plan.disk_bytes));
                fill(
                    lang,
                    [
                        "설치 후 약 {}",
                        "About {} after the install",
                        "インストール後は約 {}",
                        "安装后约 {}",
                        "Unos {} después de la instalación",
                        "Etwa {} nach der Installation",
                    ],
                    [&after],
                )
            }
            None => I18n::new(lang)
                .pick([
                    "남은 공간을 읽지 못했습니다",
                    "The free space could not be read",
                    "空き容量を読み取れませんでした",
                    "无法读取剩余空间",
                    "No se pudo leer el espacio libre",
                    "Der freie Speicher konnte nicht gelesen werden",
                ])
                .to_string(),
        },
    };
    [download, disk, free]
}

/// What the user is being asked right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HubDialog {
    /// The consent screen for an install or update.
    Consent(Box<InstallPlan>),
    /// "Remove <feature>?" with the bytes deleting its files would free, and
    /// which purpose will switch model when this one was the one in use.
    Remove {
        feature: Feature,
        freed: u64,
        next: Vec<launch::RemovalNotice>,
    },
}

/// A hub banner kept as the outcome, not as a finished sentence, so a language
/// change redraws it in the new language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HubBanner {
    Installed(Feature),
    Paused {
        feature: Feature,
        why: String,
    },
    Cancelled(Feature),
    Failed {
        feature: Feature,
        why: String,
    },
    ThreadEnded(Feature),
    Change {
        feature: Feature,
        result: Result<FileChangeDone, String>,
    },
    StartFailed(String),
    ClearFailed(String),
}

impl HubBanner {
    pub fn text(&self, lang: Language) -> String {
        match self {
            Self::Installed(feature) => fill(
                lang,
                [
                    "✅ {} 설치 완료 (모든 파일의 크기·SHA-256 확인)",
                    "✅ {} installed (size and SHA-256 of every file checked)",
                    "✅ {} のインストール完了 (すべてのファイルのサイズと SHA-256 を確認)",
                    "✅ {} 安装完成 (已核对每个文件的大小和 SHA-256)",
                    "✅ {} instalado (se comprobó el tamaño y el SHA-256 de cada archivo)",
                    "✅ {} installiert (Größe und SHA-256 jeder Datei geprüft)",
                ],
                [feature.label(lang)],
            ),
            Self::Paused { feature, why } => {
                let why = lock::localize(why, lang);
                fill(
                    lang,
                    [
                        "⏸ {} 설치 일시 정지: {} (받은 부분은 남겨 둡니다)",
                        "⏸ {} install paused: {} (what was downloaded is kept)",
                        "⏸ {} のインストールを一時停止: {} (受け取った分は残します)",
                        "⏸ {} 安装暂停: {} (已下载的部分会保留)",
                        "⏸ Instalación de {} en pausa: {} (se conserva lo descargado)",
                        "⏸ Installation von {} angehalten: {} (bereits Heruntergeladenes bleibt erhalten)",
                    ],
                    [feature.label(lang), &why],
                )
            }
            Self::Cancelled(feature) => fill(
                lang,
                [
                    "✖ {} 설치를 취소했습니다.",
                    "✖ {} install cancelled.",
                    "✖ {} のインストールをキャンセルしました。",
                    "✖ 已取消 {} 的安装。",
                    "✖ Instalación de {} cancelada.",
                    "✖ Installation von {} abgebrochen.",
                ],
                [feature.label(lang)],
            ),
            Self::Failed { feature, why } => {
                let why = lock::localize(why, lang);
                fill(
                    lang,
                    [
                        "❌ {} 설치 실패: {}",
                        "❌ {} install failed: {}",
                        "❌ {} のインストールに失敗: {}",
                        "❌ {} 安装失败: {}",
                        "❌ Falló la instalación de {}: {}",
                        "❌ Installation von {} fehlgeschlagen: {}",
                    ],
                    [feature.label(lang), &why],
                )
            }
            Self::ThreadEnded(feature) => fill(
                lang,
                [
                    "❌ {} 설치 실패: {}",
                    "❌ {} install failed: {}",
                    "❌ {} のインストールに失敗: {}",
                    "❌ {} 安装失败: {}",
                    "❌ Falló la instalación de {}: {}",
                    "❌ Installation von {} fehlgeschlagen: {}",
                ],
                [
                    feature.label(lang),
                    I18n::new(lang).pick([
                        "설치 스레드가 결과 없이 끝났습니다",
                        "The install thread ended without a result",
                        "インストールスレッドが結果なしで終了しました",
                        "安装线程未返回结果就结束了",
                        "El hilo de instalación terminó sin un resultado",
                        "Der Installations-Thread endete ohne Ergebnis",
                    ]),
                ],
            ),
            Self::Change { feature, result } => change_banner(*feature, result, lang),
            Self::StartFailed(why) | Self::ClearFailed(why) => {
                format!("❌ {}", lock::localize(why, lang))
            }
        }
    }
}

/// The local AI tab: one card per feature, installed on demand, and the local server's
/// status. Nothing is downloaded until the user agrees on the consent screen.
pub struct ModelInstallerHub {
    /// `None` when no per-user data folder is known: installing is then disabled.
    pub layout: Option<Layout>,
    pub manifest: Manifest,
    pub job: Option<InstallJob>,
    pub dialog: Option<HubDialog>,
    pub banner: Option<HubBanner>,
    /// A paused install, resumed only when the user clicks.
    pub paused: Option<Feature>,
    /// Features that still have a `.part` on disk. Reloaded on [`Self::refresh`].
    disk_partials: BTreeSet<String>,
    /// Recent download samples for the remaining-time line.
    speed: VecDeque<(Instant, u64)>,
    speed_feature: Option<Feature>,
    /// Leftover model folders of earlier versions; looked up on first draw.
    pub legacy: Option<Vec<LegacyModels>>,
    state: Option<(Instant, Result<InstalledState, String>)>,
    started: bool,
    /// When the launch was last tried to be counted while another window held the
    /// install lock.
    start_tried: Option<Instant>,
    trial: Option<Trial>,
    change: Option<PendingChange>,
    /// Purposes whose saved model is dropped once the removal in progress succeeds.
    armed_clears: Vec<Role>,
    /// Purposes to forget, waiting for the caller that holds the settings.
    pending_clears: Vec<Role>,
}

impl Default for ModelInstallerHub {
    /// Uses the per-user data folder. Creates no folders and writes no files.
    fn default() -> Self {
        Self::new(installer::default_layout())
    }
}

impl ModelInstallerHub {
    /// A hub keeping its files under `layout`. Creates nothing.
    pub fn new(layout: Option<Layout>) -> Self {
        Self {
            layout,
            manifest: Manifest::pinned(),
            job: None,
            dialog: None,
            banner: None,
            paused: None,
            disk_partials: BTreeSet::new(),
            speed: VecDeque::new(),
            speed_feature: None,
            legacy: None,
            state: None,
            started: false,
            start_tried: None,
            trial: None,
            change: None,
            armed_clears: Vec::new(),
            pending_clears: Vec::new(),
        }
    }

    /// An install or a file change is running; other changes wait.
    fn busy(&self) -> bool {
        self.job.is_some() || self.change.is_some()
    }

    /// Runs `change` (see [`change_files`]) on its own thread.
    fn begin_change(&mut self, layout: &Layout, change: FileChange, ctx: &egui::Context) {
        if self.busy() {
            return;
        }
        let result = Arc::new(Mutex::new(None));
        self.change = Some(PendingChange {
            feature: change.feature(),
            result: result.clone(),
        });
        self.banner = None;
        let (layout, ctx) = (layout.clone(), ctx.clone());
        std::thread::spawn(move || {
            let done = change_files(&layout, &change);
            *result.lock().unwrap_or_else(|e| e.into_inner()) = Some(done);
            ctx.request_repaint();
        });
    }

    /// Collects a finished file change.
    fn poll_change(&mut self) {
        let Some(p) = &self.change else {
            return;
        };
        let Some(done) = p.result.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            return;
        };
        if matches!(done, Ok(FileChangeDone::Removed { .. })) {
            self.pending_clears.append(&mut self.armed_clears);
        } else {
            self.armed_clears.clear();
        }
        self.banner = Some(HubBanner::Change {
            feature: p.feature,
            result: done,
        });
        self.change = None;
        self.refresh();
    }

    /// Forgets the saved model of each purpose whose removal just finished.
    pub fn apply_pending_clears(
        &mut self,
        ai: &mut crate::config::AiConfig,
        search: &mut crate::search::models::SearchConfig,
    ) {
        for role in self.pending_clears.drain(..) {
            launch::clear_role(
                role,
                &mut ai.active_models,
                &mut search.embed_model,
                &mut search.question_reader,
            );
        }
    }

    /// The install record, re-read at most every [`STATUS_TTL`]. A missing file reads
    /// as empty; an unreadable one as `Err` (and then nothing is changed or deleted).
    pub fn state(&mut self) -> Result<InstalledState, String> {
        let fresh = self
            .state
            .as_ref()
            .is_some_and(|(at, _)| at.elapsed() < STATUS_TTL);
        if !fresh {
            let loaded = match &self.layout {
                Some(l) => InstalledState::load(l),
                None => Ok(InstalledState::default()),
            };
            self.state = Some((Instant::now(), loaded));
        }
        self.state
            .as_ref()
            .map(|(_, s)| s.clone())
            .expect("just set")
    }

    fn refresh(&mut self) {
        self.state = None;
        self.reload_partials();
    }

    fn reload_partials(&mut self) {
        self.disk_partials = self
            .layout
            .as_ref()
            .map(installer::partial_features)
            .unwrap_or_default();
    }

    /// Resume is offered for a pause in this run, or for a leftover `.part` of this feature.
    pub(crate) fn offers_resume(&self, feature: Feature) -> bool {
        self.paused == Some(feature) || self.disk_partials.contains(feature.id())
    }

    fn note_speed(&mut self, feature: Feature, downloaded: u64) {
        if self.speed_feature != Some(feature) {
            self.speed.clear();
            self.speed_feature = Some(feature);
        }
        let now = Instant::now();
        self.speed.push_back((now, downloaded));
        while self
            .speed
            .front()
            .is_some_and(|(at, _)| now.saturating_duration_since(*at) > SPEED_WINDOW)
        {
            self.speed.pop_front();
        }
    }

    fn clear_speed(&mut self) {
        self.speed.clear();
        self.speed_feature = None;
    }

    /// Once per app run: counts the launch (drops old previous versions). Writes only
    /// when something is installed. While another window holds the install lock the
    /// launch is counted later, tried again every [`STATUS_TTL`]; returns whether it is
    /// still waiting.
    fn start_once(&mut self) -> bool {
        if self.legacy.is_none() {
            let root = self.layout.as_ref().map(|l| l.root.clone());
            self.legacy = Some(legacy::find_for_this_run(root.as_deref()));
        }
        if self.started {
            return false;
        }
        if self.start_tried.is_some_and(|at| at.elapsed() < STATUS_TTL) {
            return true;
        }
        if let Some(layout) = &self.layout {
            match installer::on_app_start(layout) {
                Err(e) if e == lock::BUSY => {
                    self.start_tried = Some(Instant::now());
                    return true;
                }
                Err(e) => self.banner = Some(HubBanner::StartFailed(e)),
                Ok(()) => {}
            }
        }
        self.started = true;
        self.refresh();
        false
    }

    /// Where `feature`'s local model stands, for the AI settings. Reads the install
    /// record at most every [`STATUS_TTL`]; downloads nothing.
    pub fn local_model_line(&mut self, feature: Feature) -> LocalModelLine {
        let models: Vec<&manifest::Artifact> = self
            .manifest
            .feature(feature)
            .map(|f| {
                f.files
                    .iter()
                    .filter(|a| a.kind == ArtifactKind::Model)
                    .collect()
            })
            .unwrap_or_default();
        let name = models.first().map(|a| a.name.clone());
        let size = models.iter().map(|a| a.size).sum();
        let model = if self.job.as_ref().is_some_and(|j| j.feature == feature) {
            LocalModel::Installing
        } else {
            match (self.layout.clone(), self.manifest.runtime.is_some()) {
                (Some(layout), true) => match self.state() {
                    Ok(st) => LocalModel::Status(installer::feature_status(
                        &layout,
                        &self.manifest,
                        &st,
                        feature,
                    )),
                    Err(_) => LocalModel::Unavailable,
                },
                _ => LocalModel::Unavailable,
            }
        };
        LocalModelLine { model, name, size }
    }

    /// A modal of the hub (install consent, removing files) is open. It covers the
    /// whole window, so the app's keyboard shortcuts stay off while it is.
    pub fn dialog_open(&self) -> bool {
        self.dialog.is_some()
    }

    /// Opens the consent screen for `feature`. Reads sizes and free space only.
    pub fn ask_install(&mut self, feature: Feature) {
        let Some(layout) = self.layout.clone() else {
            return;
        };
        let state = self.state();
        let plan = installer::plan_install(
            &layout,
            &self.manifest,
            state.as_ref().map_err(String::as_str),
            feature,
        );
        self.dialog = Some(HubDialog::Consent(Box::new(plan)));
    }

    /// Starts the install the user agreed to. Refuses a blocked plan.
    pub fn start_install(&mut self, feature: Feature, ctx: &egui::Context) {
        if self.busy() {
            return;
        }
        let Some(layout) = self.layout.clone() else {
            return;
        };
        let ctx = ctx.clone();
        self.job = Some(installer::spawn_install(
            layout,
            self.manifest.clone(),
            feature,
            Fetcher::new(),
            Box::new(move || ctx.request_repaint()),
        ));
        self.paused = None;
        self.dialog = None;
        self.banner = None;
        self.clear_speed();
    }

    /// Collects a finished install.
    pub fn poll_job(&mut self) {
        let Some(job) = &self.job else {
            return;
        };
        let outcome = match job.done.try_recv() {
            Ok(o) => Some(o),
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => None,
        };
        let feature = job.feature;
        self.job = None;
        self.clear_speed();
        self.refresh();
        if matches!(outcome, Some(InstallOutcome::Installed)) {
            // The next use starts the new files.
            if let Some(s) = self
                .layout
                .as_ref()
                .and_then(|l| supervisor::existing(&l.root))
            {
                s.reload_on_next_use();
            }
        }
        self.banner = Some(match outcome {
            Some(InstallOutcome::Installed) => HubBanner::Installed(feature),
            Some(InstallOutcome::Paused(why)) => {
                self.paused = Some(feature);
                HubBanner::Paused { feature, why }
            }
            Some(InstallOutcome::Cancelled) => HubBanner::Cancelled(feature),
            Some(InstallOutcome::Failed(why)) => HubBanner::Failed { feature, why },
            None => HubBanner::ThreadEnded(feature),
        });
    }

    /// Renders the tab. `ai` and `search` hold the model chosen for each purpose.
    pub fn render(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        i18n: &I18n,
        ai: &mut crate::config::AiConfig,
        search: &mut crate::search::models::SearchConfig,
    ) {
        let lang = i18n.lang;
        if self.start_once() {
            ctx.request_repaint_after(STATUS_TTL);
        }
        self.poll_job();
        self.poll_change();

        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.small(i18n.pick(["기능을 켤 때 그 기능에 필요한 파일(llama.cpp 서버와 LFM 모델)만 받습니다. 받기 전에 크기와 라이선스를 보여 주고 동의를 묻습니다. 설치한 모델은 쓸 때 이 컴퓨터 안에서만(127.0.0.1) 실행되고, 한 번에 하나만 올려 두며 15분 동안 쓰지 않으면 내립니다. 기능별 연결은 다음 버전에서 이루어지며, 지금 파일 분류는 규칙으로 동작합니다.", "Each feature downloads only the files it needs (the llama.cpp server and an LFM model), after showing sizes and the license and asking you. Installed models run only on this computer (127.0.0.1) when used, one at a time, and are unloaded after 15 minutes unused. Features are connected to them in the next version; file classification uses rules for now.", "機能をオンにすると、その機能に必要なファイル (llama.cpp サーバーと LFM モデル) だけを受け取ります。受け取る前にサイズとライセンスを示し、同意を求めます。インストールしたモデルは使うときにこのコンピューター内 (127.0.0.1) でのみ動き、一度に 1 つだけ読み込み、15 分使わないと解放します。機能との接続は次のバージョンで行い、今のファイル分類はルールで動きます。", "开启功能时，只下载该功能所需的文件 (llama.cpp 服务器和 LFM 模型)。下载前会显示大小和许可证并征求同意。已安装的模型仅在使用时于本机 (127.0.0.1) 运行，一次只加载一个，15 分钟未使用即卸载。与各功能的连接将在下一版本实现，目前文件分类按规则进行。", "Cada función descarga solo los archivos que necesita (el servidor llama.cpp y un modelo LFM), tras mostrar tamaños y licencia y pedirte permiso. Los modelos instalados se ejecutan solo en este equipo (127.0.0.1) al usarlos, de uno en uno, y se descargan de la memoria tras 15 minutos sin uso. Las funciones se conectarán a ellos en la próxima versión; por ahora la clasificación usa reglas.", "Jede Funktion lädt nur die Dateien, die sie braucht (den llama.cpp-Server und ein LFM-Modell), nachdem Größe und Lizenz angezeigt und du gefragt wurdest. Installierte Modelle laufen nur auf diesem Computer (127.0.0.1), wenn sie gebraucht werden, eines zur Zeit, und werden nach 15 Minuten ohne Nutzung entladen. Die Funktionen werden in der nächsten Version angebunden; die Dateiklassifizierung nutzt bis dahin Regeln."]));
        });

        if let Some(found) = &self.legacy {
            if let Some(text) = legacy::notice(found, lang) {
                ui.colored_label(crate::ui_kit::Palette::of(ui).warning, text);
            }
        }
        if let Some(banner) = &self.banner {
            ui.colored_label(
                crate::ui_kit::Palette::of(ui).accent_text,
                banner.text(lang),
            );
        }
        if self.change.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(i18n.pick([
                    "로컬 AI를 멈추고 파일을 바꾸는 중…",
                    "Stopping the local AI and changing files…",
                    "ローカル AI を停止してファイルを変更中…",
                    "正在停止本地 AI 并更改文件…",
                    "Deteniendo la IA local y cambiando archivos…",
                    "Lokale KI wird gestoppt und Dateien werden geändert…",
                ]));
            });
        }
        let Some(layout) = self.layout.clone() else {
            ui.colored_label(
                crate::ui_kit::Palette::of(ui).danger,
                match installer::local_ai_off() {
                    Some(why) => emergency_message(why, lang),
                    None => i18n
                        .pick([
                            "사용자 데이터 폴더를 찾을 수 없어 설치할 수 없습니다.",
                            "No per-user data folder was found, so nothing can be installed.",
                            "ユーザーデータフォルダーが見つからないため、インストールできません。",
                            "找不到用户数据文件夹，因此无法安装。",
                            "No se encontró la carpeta de datos del usuario, así que no se puede instalar nada.",
                            "Der Benutzerdatenordner wurde nicht gefunden, daher kann nichts installiert werden.",
                        ])
                        .to_string(),
                },
            );
            return;
        };
        let state = self.state();
        if let Err(e) = &state {
            ui.colored_label(
                crate::ui_kit::Palette::of(ui).danger,
                installer::Blocked::StateUnreadable
                    .message(lang)
                    .to_string(),
            );
            ui.small(e);
        }

        self.note_open_job(ctx);
        self.render_runtime(ui, ctx, &layout, i18n);
        self.apply_pending_clears(ai, search);
        let entries = embed_entries(search);

        egui::ScrollArea::vertical()
            .max_height(320.0)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for role in Role::ALL {
                    self.render_group(ui, ctx, &layout, &state, role, i18n, ai, search, &entries);
                    ui.add_space(4.0);
                }
            });

        if !self.busy() {
            let partial = installer::partial_downloads(&layout);
            if !partial.is_empty() {
                let bytes: u64 = partial.iter().map(|(_, b, _)| b).sum();
                ui.horizontal_wrapped(|ui| {
                    let count = partial.len().to_string();
                    let size = installer::gb(bytes);
                    ui.small(fill(
                        lang,
                        [
                            "받다 만 파일 {}개 ({})",
                            "{} unfinished downloads ({})",
                            "未完了のダウンロード {} 件 ({})",
                            "{} 个未完成的下载 ({})",
                            "{} descargas incompletas ({})",
                            "{} unfertige Downloads ({})",
                        ],
                        [&count, &size],
                    ));
                    if ui
                        .small_button(i18n.pick([
                            "받다 만 파일 정리",
                            "Clean unfinished downloads",
                            "途中のダウンロードを片付ける",
                            "清理未完成的下载",
                            "Limpiar descargas incompletas",
                            "Unfertige Downloads aufräumen",
                        ]))
                        .clicked()
                    {
                        match installer::clear_partial_downloads(&layout) {
                            Ok(_) => {
                                self.paused = None;
                                self.disk_partials.clear();
                            }
                            Err(e) => self.banner = Some(HubBanner::ClearFailed(e)),
                        }
                        self.refresh();
                    }
                });
            }
        }
    }

    /// Collects finished work and draws the open dialog as a modal over the whole
    /// window. Called every frame, so an install asked for from any screen (the AI
    /// settings or this tab) gets its consent screen.
    pub fn render_dialogs(
        &mut self,
        ctx: &egui::Context,
        i18n: &I18n,
        ai: &mut crate::config::AiConfig,
        search: &mut crate::search::models::SearchConfig,
    ) {
        self.poll_job();
        self.poll_change();
        self.apply_pending_clears(ai, search);
        let Some(dialog) = self.dialog.clone() else {
            ui_kit::forget_default_focus(ctx, "ai_remove_files");
            return;
        };
        let shown = match dialog {
            HubDialog::Consent(plan) => {
                ui_kit::forget_default_focus(ctx, "ai_remove_files");
                ui_kit::modal(ctx, "ai_install_consent", 640.0, |ui| {
                    self.render_consent(ui, ctx, &plan, i18n)
                })
            }
            HubDialog::Remove {
                feature,
                freed,
                next,
            } => {
                let Some(layout) = self.layout.clone() else {
                    self.dialog = None;
                    ui_kit::forget_default_focus(ctx, "ai_remove_files");
                    return;
                };
                ui_kit::modal(ctx, "ai_remove_files", 460.0, |ui| {
                    self.render_remove(ui, &layout, feature, freed, &next, i18n)
                })
            }
        };
        if shown.dismissed {
            self.dialog = None;
        }
        if !matches!(self.dialog, Some(HubDialog::Remove { .. })) {
            ui_kit::forget_default_focus(ctx, "ai_remove_files");
        }
    }

    /// Keeps the speed samples and the repaint going while a download runs.
    /// Progress itself is drawn in the model row, not in a box above the list.
    fn note_open_job(&mut self, ctx: &egui::Context) {
        let Some(job) = &self.job else {
            return;
        };
        let feature = job.feature;
        let dl = job.control.downloaded.load(Ordering::Relaxed);
        self.note_speed(feature, dl);
        ctx.request_repaint_after(Duration::from_millis(100));
    }

    /// Progress, remaining time, pause, and cancel for the model row that is downloading.
    fn render_row_progress(&mut self, ui: &mut egui::Ui, feature: Feature, i18n: &I18n) {
        let Some(job) = &self.job else {
            if self.offers_resume(feature) {
                ui.small(i18n.pick([
                    "일시 정지됨 · 이어 받기를 누르면 계속합니다",
                    "Paused · Resume continues the download",
                    "一時停止中 · 再開でダウンロードを続けます",
                    "已暂停 · 点继续下载可接着进行",
                    "En pausa · Reanudar sigue la descarga",
                    "Pausiert · Fortsetzen lädt weiter",
                ]));
            }
            return;
        };
        if job.feature != feature {
            return;
        }
        let control = Arc::clone(&job.control);
        let dl = control.downloaded.load(Ordering::Relaxed);
        let total = control.total.load(Ordering::Relaxed);
        let stopping = control.stop_requested();
        self.note_speed(feature, dl);
        let remaining = total.saturating_sub(dl);
        let samples: Vec<(Instant, u64)> = self.speed.iter().copied().collect();
        let eta = remaining_text(&samples, remaining, i18n.lang);
        let frac = if total > 0 {
            (dl as f32 / total as f32).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let mut stop = None;
        ui.horizontal(|ui| {
            ui.label(fill(
                i18n.lang,
                [
                    "받는 중 {} MB / {} MB · {}",
                    "Downloading {} MB / {} MB · {}",
                    "受信中 {} MB / {} MB · {}",
                    "正在下载 {} MB / {} MB · {}",
                    "Descargando {} MB / {} MB · {}",
                    "Lädt {} MB / {} MB · {}",
                ],
                [
                    &format!("{:.1}", dl as f64 / 1e6),
                    &format!("{:.1}", total as f64 / 1e6),
                    &eta,
                ],
            ));
            if stopping {
                // A stalled connection is noticed only when its read times out.
                ui.label(i18n.pick([
                    "멈추는 중… (연결이 멈춰 있으면 최대 15초)",
                    "Stopping… (up to 15 s if the connection is stalled)",
                    "停止中… (接続が止まっている場合は最大 15 秒)",
                    "正在停止… (连接卡住时最多 15 秒)",
                    "Deteniendo… (hasta 15 s si la conexión está bloqueada)",
                    "Wird gestoppt… (bis zu 15 s, wenn die Verbindung hängt)",
                ]));
            } else if ui
                .small_button(i18n.pick([
                    "⏸ 일시 정지",
                    "⏸ Pause",
                    "⏸ 一時停止",
                    "⏸ 暂停",
                    "⏸ Pausar",
                    "⏸ Pause",
                ]))
                .clicked()
            {
                stop = Some(fetch::PAUSE);
            }
            if !stopping
                && ui
                    .small_button(i18n.pick([
                        "✖ 취소",
                        "✖ Cancel",
                        "✖ キャンセル",
                        "✖ 取消",
                        "✖ Cancelar",
                        "✖ Abbrechen",
                    ]))
                    .clicked()
            {
                stop = Some(fetch::CANCEL);
            }
        });
        ui.add(egui::ProgressBar::new(frac).show_percentage());
        if let Some(code) = stop {
            control.stop.store(code, Ordering::Relaxed);
        }
    }

    /// The local server: what runs, the last error, "unload all", "retry", a try-it
    /// button per role, and the end of the server's log.
    fn render_runtime(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        layout: &Layout,
        i18n: &I18n,
    ) {
        let lang = i18n.lang;
        let sup = supervisor::existing(&layout.root);
        let status = sup.as_ref().map(|s| s.status());
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(i18n.pick(["로컬 AI 서버", "Local AI server", "ローカル AI サーバー", "本地 AI 服务器", "Servidor de IA local", "Lokaler KI-Server"]));
                let state = status.as_ref().map_or(RuntimeState::Stopped, |s| s.state.clone());
                let (tone, text) = runtime_badge(&state, lang);
                ui_kit::chip(ui, text, tone);
                if let Some(s) = &status {
                    if let (Some(pid), Some(port)) = (s.pid, s.port) {
                        ui.small(format!("pid {pid} · 127.0.0.1:{port}"));
                    }
                    if s.in_flight > 0 {
                        let n = s.in_flight.to_string();
                        ui.small(fill(
                            lang,
                            [
                                "요청 {}건 처리 중",
                                "{} requests running",
                                "リクエスト {} 件を処理中",
                                "正在处理 {} 个请求",
                                "{} solicitudes en curso",
                                "{} Anfragen laufen",
                            ],
                            [&n],
                        ));
                    }
                }
                if let Some(sup) = &sup {
                    if !matches!(state, RuntimeState::Stopped | RuntimeState::Failed(_))
                        && ui
                            .small_button(i18n.pick(["⏏ 지금 모두 내리기", "⏏ Unload all now", "⏏ 今すぐすべて解放", "⏏ 立即全部卸载", "⏏ Descargar todo ahora", "⏏ Jetzt alle entladen"]))
                            .on_hover_text(i18n.pick(["실행 중이거나 올리는 중인 모델을 메모리에서 내립니다. 처리 중인 요청과 모델을 기다리던 요청은 실패합니다. 다음에 쓸 때 다시 올립니다.", "Unloads the running or loading model from memory. Running requests, and those waiting for the model, fail. It is loaded again when next used.", "実行中または読み込み中のモデルをメモリから解放します。処理中のリクエストとモデルを待っているリクエストは失敗します。次に使うときに再び読み込みます。", "从内存中卸载正在运行或加载中的模型。正在处理及等待该模型的请求会失败。下次使用时会重新加载。", "Quita de la memoria el modelo en ejecución o en carga. Las peticiones en curso y las que esperan al modelo fallan. Se vuelve a cargar al usarlo de nuevo.", "Entlädt das laufende oder ladende Modell aus dem Speicher. Laufende und auf das Modell wartende Anfragen schlagen fehl. Beim nächsten Gebrauch wird es neu geladen."]))
                            .clicked()
                    {
                        sup.stop_all();
                    }
                    if let RuntimeState::Failed(r) = state {
                        if ui
                            .small_button(i18n.pick(["↻ 다시 시도", "↻ Retry", "↻ 再試行", "↻ 重试", "↻ Reintentar", "↻ Erneut versuchen"]))
                            .clicked()
                        {
                            sup.retry(r);
                        }
                    }
                }
            });
            if let Some(s) = &status {
                if let Some(e) = &s.last_error {
                    ui.small(e.message(lang));
                }
                if let Some(n) = &s.notice {
                    ui.colored_label(crate::ui_kit::Palette::of(ui).warning, n.text(i18n));
                }
            }
            self.render_trial(ui, ctx, layout, i18n);
            if let Some(s) = &status {
                if !s.log_tail.is_empty() {
                    egui::CollapsingHeader::new(i18n.pick(["서버 기록 (마지막 줄들)", "Server log (last lines)", "サーバーログ (最後の数行)", "服务器日志 (最后几行)", "Registro del servidor (últimas líneas)", "Serverprotokoll (letzte Zeilen)"]))
                    .id_salt("aifm-runtime-log")
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .max_height(140.0)
                            .stick_to_bottom(true)
                            .show(ui, |ui| {
                                for line in &s.log_tail {
                                    ui.monospace(line);
                                }
                            });
                        ui.small(layout.runtime_log().display().to_string());
                    });
                }
            }
        });
        if status
            .as_ref()
            .is_some_and(|s| s.state != RuntimeState::Stopped)
        {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
    }

    /// What "Try it" asks. Classify is a decision model: chat would be refused.
    fn trial_answer(
        ep: &impl AiEndpoint,
        role: Role,
        lang: crate::config::Language,
    ) -> Result<String, String> {
        if role == Role::Embed {
            // An embedding server has no chat: show the length of one vector instead.
            return ep
                .embeddings(&["OK".to_string()])
                .map_err(|e| e.to_string())
                .map(|v| {
                    let n = v.first().map_or(0, Vec::len);
                    format!("[{n}]")
                });
        }
        if role == Role::Classify {
            // lfm3-d1 does not generate text. The same body as the post-update probe.
            return ep
                .decide(&supervisor::decision_probe_value())
                .map(|v| v.to_string())
                .map_err(|e| {
                    if e.wrong_endpoint() {
                        I18n::new(lang).classify_wrong_endpoint().to_string()
                    } else {
                        e.to_string()
                    }
                });
        }
        ep.chat(&ChatRequest {
            system: String::new(),
            user: "Reply with OK.".into(),
            image_data_url: None,
            max_tokens: Some(16),
            json_schema: None,
        })
        .map_err(|e| e.to_string())
    }

    /// "Try it": loads a role's model and asks it for a short answer, in the background.
    fn render_trial(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        layout: &Layout,
        i18n: &I18n,
    ) {
        let lang = i18n.lang;
        let running = self
            .trial
            .as_ref()
            .is_some_and(|t| t.result.lock().unwrap_or_else(|e| e.into_inner()).is_none());
        ui.horizontal_wrapped(|ui| {
            ui.small(i18n.pick([
                "시험 실행:",
                "Try it:",
                "試しに実行:",
                "试运行:",
                "Probar:",
                "Ausprobieren:",
            ]));
            for role in Role::ALL {
                if ui
                    .add_enabled(!running, egui::Button::new(role.label(lang)).small())
                    .on_hover_text(i18n.pick([
                        "설치한 모델을 올려 짧은 답을 받아 봅니다.",
                        "Loads the installed model and asks it for a short answer.",
                        "インストールしたモデルを読み込み、短い答えを受け取ります。",
                        "加载已安装的模型并获取一个简短回答。",
                        "Carga el modelo instalado y le pide una respuesta corta.",
                        "Lädt das installierte Modell und bittet um eine kurze Antwort.",
                    ]))
                    .clicked()
                {
                    let result = Arc::new(Mutex::new(None));
                    let out = result.clone();
                    let sup = supervisor::for_layout(layout);
                    let ctx = ctx.clone();
                    let spawned = std::thread::Builder::new()
                        .name("llama-trial".into())
                        .spawn(move || {
                            let answer = sup
                                .endpoint(role)
                                .map_err(|e| e.message(lang))
                                .and_then(|ep| Self::trial_answer(&ep, role, lang));
                            *out.lock().unwrap_or_else(|e| e.into_inner()) = Some(answer);
                            ctx.request_repaint();
                        });
                    if spawned.is_ok() {
                        self.trial = Some(Trial { role, result });
                    }
                }
            }
        });
        let preparing = |role| {
            supervisor::existing(&layout.root)
                .is_some_and(|s| s.status().state == RuntimeState::Starting(role))
        };
        if let Some(t) = &self.trial {
            let result = t.result.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let label = t.role.label(lang);
            match result {
                // The model may take minutes to load; say so rather than "asking".
                None if preparing(t.role) => {
                    ui.small(fill(
                        lang,
                        [
                            "{} 모델 준비 중…",
                            "Getting the {} model ready…",
                            "{} モデルを準備中…",
                            "正在准备{}模型…",
                            "Preparando el modelo de {}…",
                            "Das {}-Modell wird vorbereitet…",
                        ],
                        [label],
                    ));
                }
                None => {
                    ui.small(fill(
                        lang,
                        [
                            "{} 모델에 묻는 중…",
                            "Asking the {} model…",
                            "{} モデルに問い合わせ中…",
                            "正在询问{}模型…",
                            "Preguntando al modelo de {}…",
                            "Frage das {}-Modell…",
                        ],
                        [label],
                    ));
                }
                Some(Ok(answer)) => {
                    let answer = answer.trim().to_string();
                    ui.small(fill(
                        lang,
                        [
                            "{} 모델 답: {}",
                            "The {} model answered: {}",
                            "{} モデルの答え: {}",
                            "{}模型的回答: {}",
                            "El modelo de {} respondió: {}",
                            "Das {}-Modell antwortete: {}",
                        ],
                        [label, &answer],
                    ));
                }
                Some(Err(e)) => {
                    ui.colored_label(crate::ui_kit::Palette::of(ui).danger, e.to_string());
                }
            }
        }
    }

    fn render_consent(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        plan: &InstallPlan,
        i18n: &I18n,
    ) {
        let lang = i18n.lang;
        let p = ui_kit::Palette::of(ui);
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui_kit::title(ui, &consent_title(plan, lang), None);
                ui_kit::hint(ui, consent_intro(plan.feature, lang));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                let close = ui.small_button("✖");
                if ui_kit::named(close, egui::WidgetType::Button, i18n.common_close(), None)
                    .clicked()
                {
                    self.dialog = None;
                }
            });
        });
        ui.add_space(10.0);

        // The files, as a table.
        egui::Frame::none()
            .stroke(egui::Stroke::new(1.0_f32, p.border))
            .rounding(8.0)
            .inner_margin(egui::Margin::symmetric(12.0, 8.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::Grid::new("ai_consent_files")
                    .num_columns(3)
                    .spacing([16.0, 6.0])
                    .striped(false)
                    .show(ui, |ui| {
                        let head = |ui: &mut egui::Ui, t: &str| {
                            ui.label(egui::RichText::new(t).small().color(p.text_3));
                        };
                        head(
                            ui,
                            i18n.pick([
                                "받을 파일",
                                "File",
                                "受け取るファイル",
                                "下载的文件",
                                "Archivo",
                                "Datei",
                            ]),
                        );
                        head(
                            ui,
                            i18n.pick(["용도", "Purpose", "用途", "用途", "Uso", "Zweck"]),
                        );
                        head(
                            ui,
                            i18n.pick(["크기", "Size", "サイズ", "大小", "Tamaño", "Größe"]),
                        );
                        ui.end_row();
                        for row in consent_rows(plan, lang) {
                            ui.label(egui::RichText::new(row.name).monospace().color(p.text));
                            ui_kit::hint(ui, row.purpose);
                            ui.label(egui::RichText::new(row.size).small().color(p.text));
                            ui.end_row();
                        }
                    });
                if plan.feature == Feature::Classify
                    && self.manifest.feature(Feature::ClassifyImages).is_some()
                {
                    ui.separator();
                    ui.horizontal_wrapped(|ui| {
                        ui.label(egui::RichText::new(Feature::ClassifyImages.label(lang)).small());
                        ui_kit::hint(
                            ui,
                            i18n.pick([
                                "선택 · 따로 동의",
                                "optional · asked separately",
                                "任意 · 別に同意",
                                "可选 · 单独征求同意",
                                "opcional · se pregunta aparte",
                                "optional · wird separat gefragt",
                            ]),
                        );
                        if ui
                            .small_button(i18n.pick([
                                "그것도 설치…",
                                "Install that…",
                                "それもインストール…",
                                "也安装它…",
                                "Instalar también…",
                                "Auch installieren…",
                            ]))
                            .clicked()
                        {
                            self.ask_install(Feature::ClassifyImages);
                        }
                    });
                }
            });
        ui.add_space(10.0);

        // Download, disk use and free space.
        ui.columns(3, |cols| {
            for (col, b) in cols.iter_mut().zip(consent_summary(plan, lang)) {
                ui_kit::card(col, |ui| {
                    ui.label(egui::RichText::new(b.title).small().color(p.text_3));
                    ui.label(
                        egui::RichText::new(b.value)
                            .size(16.0)
                            .strong()
                            .color(p.text),
                    );
                    ui_kit::hint(ui, b.sub);
                });
            }
        });
        if let Some((take, _)) = ui_kit::install_share(plan.disk_bytes, plan.free_bytes) {
            ui.add_space(6.0);
            ui_kit::bar(ui, 6.0, &[(take, p.accent)], p.border_strong);
            ui.horizontal(|ui| {
                let (dot, _) = ui.allocate_exact_size(egui::vec2(8.0, 8.0), egui::Sense::hover());
                ui.painter().rect_filled(dot, 2.0, p.accent);
                ui_kit::hint(
                    ui,
                    i18n.pick([
                        "이번 설치가 남은 공간에서 차지하는 몫",
                        "The share of the free space this install takes",
                        "このインストールが空き容量に占める割合",
                        "本次安装占用剩余空间的比例",
                        "Parte del espacio libre que ocupa esta instalación",
                        "Anteil des freien Speichers, den diese Installation belegt",
                    ]),
                );
            });
        }
        if let Some(layout) = &self.layout {
            ui_kit::hint(
                ui,
                format!(
                    "{} {}",
                    i18n.pick([
                        "저장 위치",
                        "Saved in",
                        "保存先",
                        "保存位置",
                        "Se guarda en",
                        "Gespeichert in"
                    ]),
                    layout.root.display()
                ),
            );
        }
        ui.add_space(8.0);

        // License.
        ui_kit::card(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong(manifest::license_of(plan.feature, lang).0);
                if let Some(license) = self
                    .manifest
                    .feature(plan.feature)
                    .and_then(|f| f.files.iter().find(|a| a.kind == ArtifactKind::License))
                {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.hyperlink_to(
                            i18n.pick([
                                "전문 보기",
                                "Full text",
                                "全文を見る",
                                "查看全文",
                                "Texto completo",
                                "Volltext",
                            ]),
                            &license.url,
                        );
                    });
                }
            });
            ui_kit::hint(ui, manifest::license_of(plan.feature, lang).1);
        });
        if let Some(b) = plan.blocked {
            ui.add_space(6.0);
            ui_kit::toned(ui, b.message(lang), Tone::Danger);
        }
        ui.add_space(10.0);
        ui.separator();
        ui.horizontal(|ui| {
            ui.add(
                egui::Label::new(
                    egui::RichText::new(i18n.pick(["설치를 누르기 전에는 아무것도 받지 않습니다. 받은 파일은 크기와 SHA-256이 맞을 때만 설치합니다.", "Nothing is downloaded before you press Install. Files are installed only if their size and SHA-256 match.", "インストールを押すまで何も受け取りません。受け取ったファイルはサイズと SHA-256 が一致した場合にのみインストールします。", "在点击安装之前不会下载任何内容。下载的文件只有在大小和 SHA-256 一致时才会安装。", "No se descarga nada hasta que pulses Instalar. Los archivos solo se instalan si su tamaño y SHA-256 coinciden.", "Vor dem Klick auf Installieren wird nichts geladen. Dateien werden nur installiert, wenn Größe und SHA-256 stimmen."]))
                    .small()
                    .color(p.text_2),
                )
                .wrap(),
            );
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let can = plan.blocked.is_none() && !self.busy();
            let install = if plan.is_update {
                i18n.pick([
                    "업데이트",
                    "Update",
                    "アップデート",
                    "更新",
                    "Actualizar",
                    "Aktualisieren",
                ])
            } else {
                i18n.pick([
                    "설치",
                    "Install",
                    "インストール",
                    "安装",
                    "Instalar",
                    "Installieren",
                ])
            };
            if ui_kit::primary_button(ui, can, install).clicked() {
                self.start_install(plan.feature, ctx);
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
                self.dialog = None;
            }
        });
    }

    fn render_remove(
        &mut self,
        ui: &mut egui::Ui,
        layout: &Layout,
        feature: Feature,
        freed: u64,
        next: &[launch::RemovalNotice],
        i18n: &I18n,
    ) {
        ui.strong(
            i18n.pick([
                "{}을(를) 끕니다. 모델 파일도 지울까요? (GB)",
                "Turn off {}. Delete its model files too? (GB)",
                "{} をオフにします。モデルファイルも削除しますか? (GB)",
                "将关闭 {}。是否同时删除模型文件? (GB)",
                "Se desactivará {}. ¿Borrar también sus archivos de modelo? (GB)",
                "{} wird ausgeschaltet. Auch die Modelldateien löschen? (GB)",
            ])
            .replace("{}", feature.label(i18n.lang))
            .replace("GB", &installer::gb(freed)),
        );
        ui.small(i18n.pick([
            "다른 기능이 쓰는 파일과 런타임은 남겨 둡니다.",
            "Files and the runtime that another feature uses are kept.",
            "他の機能が使うファイルとランタイムは残します。",
            "其他功能使用的文件和运行时会保留。",
            "Se conservan los archivos y el entorno que usa otra función.",
            "Dateien und Laufzeit, die eine andere Funktion nutzt, bleiben erhalten.",
        ]));
        let warn = crate::ui_kit::Palette::of(ui).warning;
        for notice in next {
            let purpose = i18n.purpose_name(notice.role);
            let line = match notice.next_label() {
                Some(name) => i18n
                    .remove_switches()
                    .replace("{purpose}", purpose)
                    .replace("{next}", &name),
                None if matches!(notice.role, Role::Classify | Role::Extract) => {
                    i18n.remove_rules_only().replace("{purpose}", purpose)
                }
                None => i18n.remove_no_model().replace("{purpose}", purpose),
            };
            ui.colored_label(warn, line);
        }
        // Close comes first (also the first Tab stop) and holds the focus when the
        // dialog opens, so Enter or Space right away closes it; the other two answer a
        // click, Enter or Space once Tab reaches them, and a screen reader's press.
        let mut choice = None;
        ui.horizontal(|ui| {
            let close =
                ui.button(i18n.pick(["닫기", "Close", "閉じる", "关闭", "Cerrar", "Schließen"]));
            ui_kit::focus_by_default(&close, "ai_remove_files");
            if close.clicked() {
                self.dialog = None;
            }
            let idle = !self.busy();
            let only_off = ui.add_enabled(
                idle,
                egui::Button::new(i18n.pick([
                    "끄기만 하기",
                    "Only turn off",
                    "オフにするだけ",
                    "仅关闭",
                    "Solo desactivar",
                    "Nur ausschalten",
                ])),
            );
            if only_off.clicked() {
                choice = Some(false);
            }
            let delete = ui.add_enabled(
                idle,
                egui::Button::new(i18n.pick([
                    "끄고 파일도 지우기",
                    "Turn off and delete files",
                    "オフにしてファイルも削除",
                    "关闭并删除文件",
                    "Desactivar y borrar archivos",
                    "Ausschalten und Dateien löschen",
                ])),
            );
            if delete.clicked() {
                choice = Some(true);
            }
        });
        if let Some(delete) = choice {
            let roles: Vec<Role> = next.iter().map(|n| n.role).collect();
            let busy = self.busy();
            self.dialog = None;
            self.begin_change(layout, FileChange::Remove { feature, delete }, ui.ctx());
            if !busy && self.change.is_some() {
                self.armed_clears = roles;
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_group(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        layout: &Layout,
        state: &Result<InstalledState, String>,
        role: Role,
        i18n: &I18n,
        ai: &mut crate::config::AiConfig,
        search: &mut crate::search::models::SearchConfig,
        entries: &[launch::EmbedEntry],
    ) {
        let installed = state
            .as_ref()
            .ok()
            .map(launch::recorded_features)
            .unwrap_or_default();
        let own: Vec<launch::EmbedEntry> = entries.iter().filter(|e| e.own).cloned().collect();
        let count = launch::group_installed_count(role, &installed, own.len());
        let active = {
            let view = launch::SelectionView {
                active_models: &ai.active_models,
                embed_model: &search.embed_model,
                question_reader: &search.question_reader,
                embed_entries: entries,
            };
            launch::resolve(role, &installed, &view)
        };
        let active_name = active_label(active.as_ref(), entries);
        let summary = if count == 0 {
            if matches!(role, Role::Classify | Role::Extract) {
                i18n.rules_only_short().to_string()
            } else {
                i18n.nothing_installed().to_string()
            }
        } else if let Some(name) = &active_name {
            i18n.installed_using()
                .replace("{n}", &count.to_string())
                .replace("{name}", name)
        } else {
            i18n.installed_count().replace("{n}", &count.to_string())
        };
        let picks = launch::picker_entries(
            role,
            &installed,
            &own.iter().map(|e| e.id.clone()).collect::<Vec<_>>(),
        );
        let id = ui.make_persistent_id(("aifm-install-purpose", role.alias()));
        let open = launch::group_starts_open(count);
        let p = crate::ui_kit::Palette::of(ui);
        let header_tone = if count == 0 {
            ui_kit::Tone::Neutral
        } else {
            ui_kit::Tone::Success
        };
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, open)
            .show_header(ui, |ui| {
                ui.strong(i18n.purpose_name(role));
                ui.label(
                    egui::RichText::new(i18n.purpose_blurb(role))
                        .small()
                        .color(p.text_2),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui_kit::chip(ui, summary, header_tone);
                });
            })
            .body(|ui| {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    self.render_picker(
                        ui,
                        role,
                        &picks,
                        active.as_ref(),
                        entries,
                        i18n,
                        ai,
                        search,
                    );
                    if role == Role::Classify {
                        self.render_image_toggle(ui, ctx, layout, state, i18n, ai, search);
                    }
                    let rows = if role == Role::Classify {
                        vec![Feature::Classify]
                    } else {
                        role.features().to_vec()
                    };
                    for feature in rows {
                        self.render_card(
                            ui,
                            ctx,
                            layout,
                            state,
                            role,
                            feature,
                            active.as_ref(),
                            entries,
                            i18n,
                            ai,
                            search,
                        );
                    }
                    if role == Role::Embed {
                        self.render_own_row(ui, &own, active.as_ref(), i18n, search);
                    }
                });
            });
    }

    #[allow(clippy::too_many_arguments)]
    fn render_picker(
        &mut self,
        ui: &mut egui::Ui,
        role: Role,
        picks: &[launch::PickerEntry],
        active: Option<&launch::ActiveModel>,
        entries: &[launch::EmbedEntry],
        i18n: &I18n,
        ai: &mut crate::config::AiConfig,
        search: &mut crate::search::models::SearchConfig,
    ) {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(i18n.use_model_label())
                    .small()
                    .color(crate::ui_kit::Palette::of(ui).text_2),
            );
            if picks.is_empty() {
                ui.add_enabled(false, egui::Button::new(i18n.install_needed()).small());
                return;
            }
            if picks.len() == 1 {
                ui.label(picker_label(&picks[0], entries));
                return;
            }
            let selected = active
                .map(|m| active_label(Some(m), entries).unwrap_or_default())
                .unwrap_or_else(|| i18n.install_needed().to_string());
            egui::ComboBox::from_id_salt(("aifm-active-model", role.alias()))
                .selected_text(selected)
                .show_ui(ui, |ui| {
                    for pick in picks {
                        let label = picker_label(pick, entries);
                        let on = active.is_some_and(|m| pick_is(pick, m));
                        if ui.selectable_label(on, label).clicked() && !on {
                            self.choose_model(role, pick, entries, ai, search);
                        }
                    }
                });
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn render_image_toggle(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        layout: &Layout,
        state: &Result<InstalledState, String>,
        i18n: &I18n,
        ai: &mut crate::config::AiConfig,
        search: &mut crate::search::models::SearchConfig,
    ) {
        let bundle = self.feature_status(layout, state, Feature::ClassifyImages);
        let installed = bundle != FeatureStatus::NotInstalled;
        let mut on = launch::see_images(ai.classify_see_images, installed);
        if ui.checkbox(&mut on, i18n.see_images_toggle()).changed() {
            ai.classify_see_images = Some(on);
        }
        ui.small(
            egui::RichText::new(i18n.shared_model_file())
                .small()
                .color(crate::ui_kit::Palette::of(ui).text_3),
        );
        let downloading = self
            .job
            .as_ref()
            .is_some_and(|job| job.feature == Feature::ClassifyImages);
        let resume = self.offers_resume(Feature::ClassifyImages);
        if installed {
            if on {
                ui.small(i18n.see_images_ready());
            }
            self.render_feature_actions(
                ui,
                ctx,
                layout,
                state,
                Feature::ClassifyImages,
                i18n,
                ai,
                search,
            );
            self.render_row_progress(ui, Feature::ClassifyImages, i18n);
        } else {
            // While the first install is running or paused, the row shows
            // progress, pause, cancel, and resume. The idle "설치…" stays off
            // so it is not drawn twice beside those controls.
            if on && !downloading && !resume {
                let p = crate::ui_kit::Palette::of(ui);
                ui.colored_label(p.warning, i18n.see_images_missing());
                let idle = !self.busy() && state.is_ok();
                if ui
                    .add_enabled(
                        idle,
                        egui::Button::new(i18n.pick([
                            "설치…",
                            "Install…",
                            "インストール…",
                            "安装…",
                            "Instalar…",
                            "Installieren…",
                        ]))
                        .small(),
                    )
                    .clicked()
                {
                    self.ask_install(Feature::ClassifyImages);
                }
            }
            // A first install, including one started from "그것도 설치…",
            // still has to show progress and resume when the toggle is off.
            if downloading || resume {
                self.render_feature_actions(
                    ui,
                    ctx,
                    layout,
                    state,
                    Feature::ClassifyImages,
                    i18n,
                    ai,
                    search,
                );
                self.render_row_progress(ui, Feature::ClassifyImages, i18n);
            }
        }
    }

    fn render_own_row(
        &mut self,
        ui: &mut egui::Ui,
        own: &[launch::EmbedEntry],
        active: Option<&launch::ActiveModel>,
        i18n: &I18n,
        search: &mut crate::search::models::SearchConfig,
    ) {
        let Some(first) = own.first() else {
            return;
        };
        let selected_own = active.and_then(|m| match m {
            launch::ActiveModel::Own(id) => own.iter().find(|e| &e.id == id),
            _ => None,
        });
        let shown = selected_own.unwrap_or(first);
        let on = selected_own.is_some();
        ui.horizontal(|ui| {
            ui.set_min_height(28.0);
            if ui.radio(on, shown_label(shown, i18n)).clicked() && !on {
                search.embed_model = shown.id.clone();
            }
            ui_kit::chip(
                ui,
                i18n.kind_badge(crate::llm::manifest::ModelKind::Embedding),
                ui_kit::Tone::Neutral,
            );
            ui.small(
                egui::RichText::new(i18n.edit_own_model())
                    .small()
                    .color(crate::ui_kit::Palette::of(ui).text_3),
            );
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn render_card(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        layout: &Layout,
        state: &Result<InstalledState, String>,
        role: Role,
        feature: Feature,
        active: Option<&launch::ActiveModel>,
        entries: &[launch::EmbedEntry],
        i18n: &I18n,
        ai: &mut crate::config::AiConfig,
        search: &mut crate::search::models::SearchConfig,
    ) {
        let status = self.feature_status(layout, state, feature);
        let on = active.is_some_and(|m| m == &launch::ActiveModel::Feature(feature));
        // The image bundle is d1's only copy: the row is that model, already installed.
        let weights_via_bundle = feature == Feature::Classify
            && status == FeatureStatus::NotInstalled
            && self.feature_status(layout, state, Feature::ClassifyImages)
                != FeatureStatus::NotInstalled;
        let shown = if weights_via_bundle {
            FeatureStatus::Installed
        } else {
            status.clone()
        };
        let p = crate::ui_kit::Palette::of(ui);
        ui.horizontal(|ui| {
            ui.set_min_height(28.0);
            if ui.radio(on, feature.short_name()).clicked()
                && !on
                && shown != FeatureStatus::NotInstalled
            {
                self.choose_model(
                    role,
                    &launch::PickerEntry::Feature(feature),
                    entries,
                    ai,
                    search,
                );
            }
            ui_kit::chip(ui, i18n.kind_badge(feature.kind()), ui_kit::Tone::Neutral);
            ui.small(installer::gb(feature.size(&self.manifest)));
            let (lic_name, summary) = manifest::license_of(feature, i18n.lang);
            let lfm = feature.is_lfm_licensed();
            ui.colored_label(
                if lfm { p.warning } else { p.text_3 },
                if lfm { "LFM" } else { "Apache-2.0" },
            )
            .on_hover_text(format!("{lic_name}\n{summary}"));
            let (color, text) = status_colors(&shown, &p, i18n);
            ui.colored_label(color, text);
            let live = self.job.as_ref().is_some_and(|job| job.feature == feature)
                || self.offers_resume(feature);
            if !weights_via_bundle || live {
                self.render_feature_actions(ui, ctx, layout, state, feature, i18n, ai, search);
            }
        });
        let live = self.job.as_ref().is_some_and(|job| job.feature == feature)
            || self.offers_resume(feature);
        if !weights_via_bundle || live {
            self.render_row_progress(ui, feature, i18n);
        }
    }

    fn feature_status(
        &self,
        layout: &Layout,
        state: &Result<InstalledState, String>,
        feature: Feature,
    ) -> FeatureStatus {
        match state {
            Ok(st) => installer::feature_status(layout, &self.manifest, st, feature),
            Err(_) => FeatureStatus::NotInstalled,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_feature_actions(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        layout: &Layout,
        state: &Result<InstalledState, String>,
        feature: Feature,
        i18n: &I18n,
        ai: &mut crate::config::AiConfig,
        search: &mut crate::search::models::SearchConfig,
    ) {
        let status = self.feature_status(layout, state, feature);
        let has_previous = state
            .as_ref()
            .ok()
            .and_then(|s| s.record(feature))
            .is_some_and(|r| r.previous.is_some());
        let idle = !self.busy() && state.is_ok();
        let resume = self.offers_resume(feature);
        ui.add_enabled_ui(idle, |ui| {
            if resume
                && ui
                    .button(i18n.pick([
                        "이어 받기",
                        "Resume",
                        "再開",
                        "继续下载",
                        "Reanudar",
                        "Fortsetzen",
                    ]))
                    .clicked()
            {
                self.start_install(feature, ctx);
            }
            let downloading = self
                .job
                .as_ref()
                .is_some_and(|job| job.feature == feature);
            let install_label = match &status {
                FeatureStatus::NotInstalled if resume || downloading => None,
                FeatureStatus::NotInstalled => Some(i18n.pick([
                    "설치…",
                    "Install…",
                    "インストール…",
                    "安装…",
                    "Instalar…",
                    "Installieren…",
                ])),
                FeatureStatus::UpdateAvailable => Some(i18n.pick([
                    "⬆ 업데이트…",
                    "⬆ Update…",
                    "⬆ アップデート…",
                    "⬆ 更新…",
                    "⬆ Actualizar…",
                    "⬆ Aktualisieren…",
                ])),
                FeatureStatus::Damaged(_) => Some(i18n.pick([
                    "다시 설치…",
                    "Reinstall…",
                    "再インストール…",
                    "重新安装…",
                    "Reinstalar…",
                    "Neu installieren…",
                ])),
                FeatureStatus::Installed => None,
            };
            if let Some(l) = install_label {
                if ui.button(l).clicked() {
                    self.ask_install(feature);
                }
            }
            if status != FeatureStatus::NotInstalled {
                if ui
                    .button(i18n.pick([
                        "제거…",
                        "Remove…",
                        "削除…",
                        "移除…",
                        "Quitar…",
                        "Entfernen…",
                    ]))
                    .clicked()
                {
                    if let Ok(st) = state {
                        let freed =
                            installer::bytes_freed_by_removing(layout, &self.manifest, st, feature);
                        let present = launch::recorded_features(st);
                        let entries = embed_entries(search);
                        let view = launch::SelectionView {
                            active_models: &ai.active_models,
                            embed_model: &search.embed_model,
                            question_reader: &search.question_reader,
                            embed_entries: &entries,
                        };
                        let next = launch::removal_notices(feature, &present, &view);
                        self.dialog = Some(HubDialog::Remove { feature, freed, next });
                    }
                }
                if ui
                    .button(i18n.pick([
                        "다시 검증",
                        "Verify again",
                        "再検証",
                        "重新验证",
                        "Verificar de nuevo",
                        "Erneut prüfen",
                    ]))
                    .on_hover_text(i18n.pick([
                        "모든 파일의 SHA-256을 다시 계산합니다. 큰 파일은 시간이 걸립니다. 맞지 않는 파일은 지웁니다.",
                        "Recomputes the SHA-256 of every file. Large files take a while. Files that do not match are deleted.",
                        "すべてのファイルの SHA-256 を再計算します。大きなファイルは時間がかかります。一致しないファイルは削除します。",
                        "重新计算所有文件的 SHA-256。大文件需要一些时间。不匹配的文件会被删除。",
                        "Vuelve a calcular el SHA-256 de cada archivo. Los grandes tardan un poco. Los que no coinciden se borran.",
                        "Berechnet die SHA-256 aller Dateien neu. Große Dateien dauern etwas. Nicht passende Dateien werden gelöscht.",
                    ]))
                    .clicked()
                {
                    if let Ok(st) = state {
                        let state = Box::new(st.clone());
                        self.begin_change(layout, FileChange::Reverify { feature, state }, ctx);
                    }
                }
            }
            if has_previous
                && ui
                    .button(i18n.pick([
                        "이전 버전으로",
                        "Roll back",
                        "前のバージョンへ",
                        "回退到上一版本",
                        "Volver a la versión anterior",
                        "Zur vorigen Version",
                    ]))
                    .clicked()
            {
                self.begin_change(layout, FileChange::RollBack(feature), ctx);
            }
        });
    }

    fn choose_model(
        &mut self,
        role: Role,
        pick: &launch::PickerEntry,
        entries: &[launch::EmbedEntry],
        ai: &mut crate::config::AiConfig,
        search: &mut crate::search::models::SearchConfig,
    ) {
        match pick {
            launch::PickerEntry::Own(id) => {
                if role == Role::Embed {
                    search.embed_model = id.clone();
                }
            }
            launch::PickerEntry::Feature(feature) => match role {
                Role::Embed => {
                    if let Some(id) = entries
                        .iter()
                        .find(|e| e.feature == Some(*feature))
                        .map(|e| e.id.clone())
                    {
                        search.embed_model = id;
                    }
                }
                Role::Extract => search.question_reader = feature.id().into(),
                Role::Vision | Role::Script => {
                    ai.active_models
                        .insert(role.alias().to_string(), feature.id().to_string());
                }
                // Classification is the image toggle, so choosing it writes nothing.
                Role::Classify => {}
            },
        }
    }
}

fn embed_entries(search: &crate::search::models::SearchConfig) -> Vec<launch::EmbedEntry> {
    search
        .embed_models
        .iter()
        .filter(|m| m.problem().is_none())
        .map(|m| launch::EmbedEntry {
            id: m.id.clone(),
            label: m.label.clone(),
            feature: m.pinned_feature(),
            own: m.file.is_some() && m.feature.is_none(),
        })
        .collect()
}

fn picker_label(pick: &launch::PickerEntry, entries: &[launch::EmbedEntry]) -> String {
    match pick {
        launch::PickerEntry::Feature(f) => f.short_name().to_string(),
        launch::PickerEntry::Own(id) => entries
            .iter()
            .find(|e| &e.id == id)
            .map(|e| {
                if e.label.is_empty() {
                    e.id.clone()
                } else {
                    e.label.clone()
                }
            })
            .unwrap_or_else(|| id.clone()),
    }
}

fn active_label(
    active: Option<&launch::ActiveModel>,
    entries: &[launch::EmbedEntry],
) -> Option<String> {
    active.map(|m| match m {
        launch::ActiveModel::Feature(f) => f.short_name().to_string(),
        launch::ActiveModel::Own(id) => {
            picker_label(&launch::PickerEntry::Own(id.clone()), entries)
        }
    })
}

fn pick_is(pick: &launch::PickerEntry, active: &launch::ActiveModel) -> bool {
    match (pick, active) {
        (launch::PickerEntry::Feature(f), launch::ActiveModel::Feature(g)) => f == g,
        (launch::PickerEntry::Own(id), launch::ActiveModel::Own(other)) => id == other,
        _ => false,
    }
}

fn shown_label(entry: &launch::EmbedEntry, i18n: &I18n) -> String {
    if entry.label.is_empty() {
        i18n.own_model_row().to_string()
    } else {
        entry.label.clone()
    }
}

fn status_colors(
    status: &FeatureStatus,
    p: &crate::ui_kit::Palette,
    i18n: &I18n,
) -> (egui::Color32, String) {
    match status {
        FeatureStatus::NotInstalled => (
            p.text_3,
            i18n.pick([
                "설치 안 됨",
                "Not installed",
                "未インストール",
                "未安装",
                "No instalado",
                "Nicht installiert",
            ])
            .to_string(),
        ),
        FeatureStatus::Installed => (
            p.success,
            i18n.pick([
                "설치됨",
                "Installed",
                "インストール済み",
                "已安装",
                "Instalado",
                "Installiert",
            ])
            .to_string(),
        ),
        FeatureStatus::UpdateAvailable => (
            p.warning,
            i18n.pick([
                "업데이트 있음",
                "Update available",
                "アップデートあり",
                "有可用更新",
                "Actualización disponible",
                "Update verfügbar",
            ])
            .to_string(),
        ),
        FeatureStatus::Damaged(f) => (
            p.danger,
            format!(
                "{}: {}",
                i18n.pick([
                    "손상됨",
                    "Damaged",
                    "破損",
                    "已损坏",
                    "Dañado",
                    "Beschädigt",
                ]),
                f
            ),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(role: Role) -> Vec<RuntimeState> {
        vec![
            RuntimeState::Stopped,
            RuntimeState::Starting(role),
            RuntimeState::Ready(role),
            RuntimeState::Stopping(role),
            RuntimeState::Restarting(role),
            RuntimeState::Failed(role),
        ]
    }

    /// Picking vision, script, or a search model writes that choice. Picking
    /// classification does not: the image toggle is the only classify choice,
    /// and a leftover classify id stays as it was.
    #[test]
    fn choosing_vision_script_or_embed_records_that_choice() {
        let mut hub = ModelInstallerHub::new(None);
        let mut ai = crate::config::AiConfig::default();
        let mut search = crate::search::models::SearchConfig::default();
        ai.active_models.insert(
            Role::Classify.alias().into(),
            Feature::ClassifyImages.id().into(),
        );
        let embed_id = crate::search::models::EGEMMA2_ID.to_string();
        let entries = vec![launch::EmbedEntry {
            id: embed_id.clone(),
            label: String::new(),
            feature: Some(Feature::EmbedGemma2),
            own: false,
        }];

        hub.choose_model(
            Role::Vision,
            &launch::PickerEntry::Feature(Feature::Vision),
            &entries,
            &mut ai,
            &mut search,
        );
        assert_eq!(
            ai.active_models
                .get(Role::Vision.alias())
                .map(String::as_str),
            Some(Feature::Vision.id())
        );

        hub.choose_model(
            Role::Script,
            &launch::PickerEntry::Feature(Feature::Script),
            &entries,
            &mut ai,
            &mut search,
        );
        assert_eq!(
            ai.active_models
                .get(Role::Script.alias())
                .map(String::as_str),
            Some(Feature::Script.id())
        );

        hub.choose_model(
            Role::Embed,
            &launch::PickerEntry::Feature(Feature::EmbedGemma2),
            &entries,
            &mut ai,
            &mut search,
        );
        assert_eq!(search.embed_model, embed_id);
        hub.choose_model(
            Role::Extract,
            &launch::PickerEntry::Feature(Feature::QueryGemma4),
            &entries,
            &mut ai,
            &mut search,
        );
        assert_eq!(search.question_reader, Feature::QueryGemma4.id());

        hub.choose_model(
            Role::Classify,
            &launch::PickerEntry::Feature(Feature::Classify),
            &entries,
            &mut ai,
            &mut search,
        );
        assert_eq!(
            ai.active_models
                .get(Role::Classify.alias())
                .map(String::as_str),
            Some(Feature::ClassifyImages.id()),
            "choosing classification does not write active_models"
        );
        assert!(ai.active_models.contains_key(Role::Vision.alias()));
        assert!(ai.active_models.contains_key(Role::Script.alias()));
    }

    #[test]
    fn preparing_is_named_and_tinted_apart_from_running() {
        let (tone, ko) = runtime_badge(&RuntimeState::Starting(Role::Classify), Language::Korean);
        assert_eq!(tone, Tone::Accent);
        assert!(ko.contains("준비 중"), "{}", ko);
        let (tone, en) = runtime_badge(&RuntimeState::Starting(Role::Classify), Language::English);
        assert_eq!(tone, Tone::Accent);
        assert!(en.contains("ready"), "{}", en);
        let (tone, ko) = runtime_badge(&RuntimeState::Ready(Role::Classify), Language::Korean);
        assert_eq!(tone, Tone::Success);
        assert!(ko.contains("실행 중") && !ko.contains("준비"), "{}", ko);
    }

    #[test]
    fn every_state_has_its_own_text_in_both_languages() {
        for lang in [Language::Korean, Language::English] {
            let texts: Vec<String> = all(Role::Classify)
                .iter()
                .map(|s| runtime_badge(s, lang).1)
                .collect();
            for (i, a) in texts.iter().enumerate() {
                assert!(!a.is_empty());
                for b in &texts[i + 1..] {
                    assert_ne!(a, b);
                }
            }
        }
        assert_eq!(
            runtime_badge(&RuntimeState::Stopped, Language::Korean).1,
            "꺼짐"
        );
        assert_eq!(
            runtime_badge(&RuntimeState::Failed(Role::Classify), Language::Korean).0,
            Tone::Danger
        );
        assert_eq!(
            runtime_badge(&RuntimeState::Restarting(Role::Classify), Language::Korean).0,
            Tone::Warning
        );
    }

    #[test]
    fn the_status_line_is_off_without_a_server() {
        let layout = Layout::new(std::env::temp_dir().join("aifm-u1-no-supervisor-here"));
        let (tone, text, passing) = runtime_status_line(Some(&layout), Language::Korean);
        assert_eq!((tone, passing), (Tone::Neutral, false));
        assert_eq!(text, "로컬 런타임: 꺼짐");
        let (_, text, _) = runtime_status_line(None, Language::English);
        assert_eq!(text, "Local runtime: Off");
    }

    fn file(
        name: &str,
        size: u64,
        kind: ArtifactKind,
        present: bool,
        partial: u64,
    ) -> installer::PlanFile {
        installer::PlanFile {
            artifact: manifest::Artifact {
                name: name.to_string(),
                url: String::new(),
                size,
                sha256: String::new(),
                hf: None,
                kind,
            },
            present,
            partial,
        }
    }

    fn plan() -> InstallPlan {
        InstallPlan {
            feature: Feature::Classify,
            files: vec![
                file(
                    "d1.gguf",
                    1_850_000_000,
                    ArtifactKind::Model,
                    false,
                    250_000_000,
                ),
                file("LICENSE", 10_300, ArtifactKind::License, true, 0),
            ],
            runtime: Some(file(
                "llama.zip",
                37_200_000,
                ArtifactKind::RuntimeArchive,
                false,
                0,
            )),
            runtime_unpacked: 60_000_000,
            download_bytes: 1_637_200_000,
            disk_bytes: 1_950_000_000,
            free_bytes: Some(212_400_000_000),
            blocked: None,
            is_update: false,
        }
    }

    #[test]
    fn the_consent_table_lists_the_runtime_first_with_what_is_left_to_get() {
        let rows = consent_rows(&plan(), Language::Korean);
        let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["llama.zip", "d1.gguf", "LICENSE"]);
        assert_eq!(rows[0].purpose, "공통 런타임 · 한 번만 받음");
        assert_eq!(rows[1].purpose, "AI 분류 모델");
        assert_eq!(rows[1].size, "1.85 GB · 0.25 GB 받아 둠");
        assert_eq!(rows[2].size, "0.00 GB · 이미 있음");
        assert_eq!(
            consent_rows(&plan(), Language::English)[2].purpose,
            "License text"
        );
    }

    #[test]
    fn the_consent_summary_shows_download_disk_and_free_space() {
        let [download, disk, free] = consent_summary(&plan(), Language::Korean);
        assert_eq!(download.value, "1.64 GB");
        assert!(download.sub.contains("0.25 GB"), "{}", download.sub);
        assert_eq!(disk.value, "약 1.95 GB");
        assert!(disk.sub.contains("0.06 GB"), "{}", disk.sub);
        assert_eq!(free.value, "212.40 GB");
        assert_eq!(free.sub, "설치 후 약 210.45 GB");

        let mut unknown = plan();
        unknown.free_bytes = None;
        unknown.runtime = None;
        unknown.runtime_unpacked = 0;
        unknown.files[0].partial = 0;
        let [download, disk, free] = consent_summary(&unknown, Language::English);
        assert_eq!(download.sub, "No unfinished downloads");
        assert_eq!(disk.sub, "The runtime is already here");
        assert_eq!(
            (free.value.as_str(), free.sub.as_str()),
            ("Unknown", "The free space could not be read")
        );
    }

    #[test]
    fn an_update_is_titled_as_one() {
        let mut p = plan();
        assert_eq!(consent_title(&p, Language::Korean), "AI 분류 설치");
        p.is_update = true;
        assert_eq!(
            consent_title(&p, Language::English),
            "Update AI classification"
        );
    }

    #[test]
    fn the_local_model_line_says_what_to_do_next() {
        let installed = LocalModelLine {
            model: LocalModel::Status(FeatureStatus::Installed),
            name: Some("d1-2B-Q8_0.gguf".to_string()),
            size: 1_850_000_000,
        };
        assert_eq!(installed.chip(Language::Korean), (Tone::Success, "설치됨"));
        assert_eq!(
            installed.detail(Language::Korean),
            "d1-2B-Q8_0.gguf · 1.85 GB"
        );
        assert!(!installed.can_install());

        let missing = LocalModelLine {
            model: LocalModel::Status(FeatureStatus::NotInstalled),
            ..installed.clone()
        };
        assert_eq!(missing.chip(Language::Korean).1, "설치 안 됨");
        assert_eq!(
            missing.detail(Language::Korean),
            "로컬로 쓰려면 약 1.85 GB를 받습니다"
        );
        assert!(missing.can_install());

        let damaged = LocalModelLine {
            model: LocalModel::Status(FeatureStatus::Damaged("d1.gguf".to_string())),
            ..installed.clone()
        };
        assert_eq!(damaged.chip(Language::English), (Tone::Danger, "Damaged"));
        assert!(damaged.can_install());

        for model in [LocalModel::Installing, LocalModel::Unavailable] {
            let line = LocalModelLine {
                model,
                ..installed.clone()
            };
            assert!(!line.can_install());
        }
    }

    #[test]
    fn a_model_is_ready_when_installed_even_with_an_update_waiting() {
        let line = |model| LocalModelLine {
            model,
            name: None,
            size: 1,
        };
        for (model, ready) in [
            (LocalModel::Status(FeatureStatus::Installed), true),
            (LocalModel::Status(FeatureStatus::UpdateAvailable), true),
            (LocalModel::Status(FeatureStatus::NotInstalled), false),
            (
                LocalModel::Status(FeatureStatus::Damaged("m".into())),
                false,
            ),
            (LocalModel::Installing, false),
            (LocalModel::Unavailable, false),
        ] {
            assert_eq!(line(model.clone()).is_ready(), ready, "{model:?}");
        }
    }

    fn keys_frame(
        hub: &mut ModelInstallerHub,
        ctx: &egui::Context,
        keys: &[egui::Key],
    ) -> egui::FullOutput {
        let events = keys
            .iter()
            .map(|&key| egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            })
            .collect();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            predicted_dt: 1.0,
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            let mut ai = crate::config::AiConfig::default();
            let mut search = crate::search::models::SearchConfig::default();
            hub.render_dialogs(
                ctx,
                &I18n::new(crate::config::Language::Korean),
                &mut ai,
                &mut search,
            )
        })
    }

    /// The dialog's buttons (#28) reach a screen reader through AccessKit by their
    /// labels.
    #[test]
    fn the_remove_dialog_buttons_are_named_in_accesskit() {
        let tmp = tempfile::tempdir().unwrap();
        let mut hub = ModelInstallerHub::new(Some(Layout::new(tmp.path().join("data"))));
        hub.dialog = Some(HubDialog::Remove {
            feature: Feature::Classify,
            freed: 1,
            next: Vec::new(),
        });
        let ctx = egui::Context::default();
        keys_frame(&mut hub, &ctx, &[]);
        let heard = crate::ui_kit::heard(&ctx, |ctx| {
            let mut ai = crate::config::AiConfig::default();
            let mut search = crate::search::models::SearchConfig::default();
            hub.render_dialogs(
                ctx,
                &I18n::new(crate::config::Language::Korean),
                &mut ai,
                &mut search,
            )
        });
        for name in ["끄기만 하기", "끄고 파일도 지우기"] {
            assert!(
                heard
                    .iter()
                    .any(|(role, n, _)| *role == egui::accesskit::Role::Button && n == name),
                "{name}: {heard:?}"
            );
        }
    }

    /// Turning a model off and deleting its files work from the keyboard (#28): Tab
    /// reaches each of the two buttons, which tells a screen reader its label, and
    /// Enter or Space on it answers.
    #[test]
    fn tab_then_enter_or_space_turns_the_model_off() {
        use egui::Key::{Enter, Space, Tab};
        for (tabs, name) in [(1, "끄기만 하기"), (2, "끄고 파일도 지우기")] {
            for press in [Enter, Space] {
                let tmp = tempfile::tempdir().unwrap();
                let mut hub = ModelInstallerHub::new(Some(Layout::new(tmp.path().join("data"))));
                hub.dialog = Some(HubDialog::Remove {
                    feature: Feature::Classify,
                    freed: 1,
                    next: Vec::new(),
                });
                let ctx = egui::Context::default();
                keys_frame(&mut hub, &ctx, &[]);
                keys_frame(&mut hub, &ctx, &[]);
                let mut heard = Vec::new();
                for _ in 0..tabs {
                    let out = keys_frame(&mut hub, &ctx, &[Tab]);
                    heard = out.platform_output.events;
                }
                // What a screen reader is told when the button gets the focus.
                let told = heard.iter().any(|e| {
                    matches!(e, egui::output::OutputEvent::FocusGained(i)
                        if i.typ == egui::WidgetType::Button && i.label.as_deref() == Some(name))
                });
                assert!(told, "{heard:?}");
                keys_frame(&mut hub, &ctx, &[press]);
                assert!(hub.change.is_some(), "{name} {press:?}");
            }
        }
    }

    /// A pointer click on each button of the dialog: the two that turn the model off
    /// (one also deletes its files) answer it.
    #[test]
    fn a_pointer_click_turns_the_model_off() {
        let open = || {
            let tmp = tempfile::tempdir().unwrap();
            let mut hub = ModelInstallerHub::new(Some(Layout::new(tmp.path().join("data"))));
            hub.dialog = Some(HubDialog::Remove {
                feature: Feature::Classify,
                freed: 1,
                next: Vec::new(),
            });
            (tmp, hub, egui::Context::default())
        };
        // The dialog's buttons, found by moving the focus along them.
        let (_tmp, mut hub, ctx) = open();
        keys_frame(&mut hub, &ctx, &[]);
        let mut rects = Vec::new();
        for _ in 0..8 {
            keys_frame(&mut hub, &ctx, &[egui::Key::Tab]);
            let at = ctx
                .memory(|m| m.focused())
                .and_then(|id| ctx.read_response(id));
            if let Some(r) = at.filter(|r| r.sense.click) {
                if !rects.contains(&r.rect) {
                    rects.push(r.rect);
                }
            }
        }
        assert!(rects.len() >= 3, "{rects:?}");
        let mut answered = 0;
        for rect in rects {
            let (_tmp, mut hub, ctx) = open();
            keys_frame(&mut hub, &ctx, &[]);
            keys_frame(&mut hub, &ctx, &[]);
            click_frame(&mut hub, &ctx, rect.center());
            // The click starts the change on this frame. The next frame collects
            // the worker's answer and clears it, so a later frame is not a stable
            // place to look: under load the worker often finishes first.
            answered += usize::from(hub.change.is_some());
        }
        assert_eq!(answered, 2);
    }

    /// Moves the pointer to `pos`, then presses and lets go there, each in its own
    /// frame a moment apart.
    fn click_frame(hub: &mut ModelInstallerHub, ctx: &egui::Context, pos: egui::Pos2) {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let steps = [egui::Event::PointerMoved(pos), button(true), button(false)];
        for (i, event) in steps.into_iter().enumerate() {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                time: Some(10.0 + 0.05 * i as f64),
                events: vec![event],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                let mut ai = crate::config::AiConfig::default();
                let mut search = crate::search::models::SearchConfig::default();
                hub.render_dialogs(
                    ctx,
                    &I18n::new(crate::config::Language::Korean),
                    &mut ai,
                    &mut search,
                )
            });
        }
    }

    /// The remove-model dialog opens with Close focused: Enter or Space right away
    /// closes it and nothing is turned off or deleted.
    #[test]
    fn the_remove_model_dialog_opens_with_close_focused() {
        for press in [egui::Key::Enter, egui::Key::Space] {
            let tmp = tempfile::tempdir().unwrap();
            let mut hub = ModelInstallerHub::new(Some(Layout::new(tmp.path().join("data"))));
            hub.dialog = Some(HubDialog::Remove {
                feature: Feature::Classify,
                freed: 1,
                next: Vec::new(),
            });
            let ctx = egui::Context::default();
            keys_frame(&mut hub, &ctx, &[]);
            keys_frame(&mut hub, &ctx, &[]);
            let focused = ctx.memory(|m| m.focused());
            assert!(focused.is_some());
            assert_ne!(focused, Some(ui_kit::modal_focus_anchor("ai_remove_files")));
            // Only Close answers a key, so Enter or Space closing the dialog shows that
            // Close has the focus.
            keys_frame(&mut hub, &ctx, &[press]);
            assert!(hub.dialog.is_none(), "{press:?}");
            assert!(hub.change.is_none());
        }
    }

    /// Closing the remove dialog forgets its one-time default focus. The next
    /// open focuses Close again, and Tab still leaves that button.
    #[test]
    fn reopening_the_remove_model_dialog_focuses_close_again_and_tab_still_moves() {
        let tmp = tempfile::tempdir().unwrap();
        let mut hub = ModelInstallerHub::new(Some(Layout::new(tmp.path().join("data"))));
        let ctx = egui::Context::default();
        ctx.style_mut(|style| style.debug.show_interactive_widgets = true);
        let focused_label = |ctx: &egui::Context| {
            let id = ctx.memory(|m| m.focused())?;
            ctx.viewport(|vp| vp.prev_pass.widgets.info(id).and_then(|i| i.label.clone()))
        };
        let open = |hub: &mut ModelInstallerHub| {
            hub.dialog = Some(HubDialog::Remove {
                feature: Feature::Classify,
                freed: 1,
                next: Vec::new(),
            });
        };
        for round in 1..=2 {
            open(&mut hub);
            keys_frame(&mut hub, &ctx, &[]);
            keys_frame(&mut hub, &ctx, &[]);
            assert_eq!(
                focused_label(&ctx).as_deref(),
                Some("닫기"),
                "open {round}: the remove dialog did not focus Close"
            );
            keys_frame(&mut hub, &ctx, &[egui::Key::Tab]);
            assert_ne!(
                focused_label(&ctx).as_deref(),
                Some("닫기"),
                "open {round}: Tab stayed on Close"
            );
            keys_frame(&mut hub, &ctx, &[egui::Key::Escape]);
            keys_frame(&mut hub, &ctx, &[]);
            assert!(hub.dialog.is_none(), "open {round}: Escape did not close");
        }
    }

    fn open_remove(hub: &mut ModelInstallerHub) {
        hub.dialog = Some(HubDialog::Remove {
            feature: Feature::Classify,
            freed: 1,
            next: Vec::new(),
        });
    }

    fn hub_focused_label(ctx: &egui::Context) -> Option<String> {
        let id = ctx.memory(|m| m.focused())?;
        ctx.viewport(|vp| vp.prev_pass.widgets.info(id).and_then(|i| i.label.clone()))
    }

    fn leave_close_button(hub: &mut ModelInstallerHub, ctx: &egui::Context) {
        keys_frame(hub, ctx, &[egui::Key::Tab]);
        assert_ne!(
            hub_focused_label(ctx).as_deref(),
            Some("닫기"),
            "Tab stayed on Close"
        );
    }

    fn click_hub_button(hub: &mut ModelInstallerHub, ctx: &egui::Context, name: &str) {
        ctx.enable_accesskit();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            predicted_dt: 1.0,
            ..Default::default()
        };
        let update = ctx
            .run(input, |ctx| {
                let mut ai = crate::config::AiConfig::default();
                let mut search = crate::search::models::SearchConfig::default();
                hub.render_dialogs(
                    ctx,
                    &I18n::new(crate::config::Language::Korean),
                    &mut ai,
                    &mut search,
                )
            })
            .platform_output
            .accesskit_update
            .expect("AccessKit is on");
        let at = update
            .nodes
            .iter()
            .find_map(|(_, node)| {
                if node.role() != egui::accesskit::Role::Button || node.name() != Some(name) {
                    return None;
                }
                let bounds = node.bounds()?;
                Some(egui::pos2(
                    ((bounds.x0 + bounds.x1) / 2.0) as f32,
                    ((bounds.y0 + bounds.y1) / 2.0) as f32,
                ))
            })
            .unwrap_or_else(|| panic!("no button named {name}"));
        click_frame(hub, ctx, at);
    }

    /// Close, the backdrop, the consent screen, and a missing dialog each end
    /// the remove question. Opening it again focuses Close.
    #[test]
    fn closing_the_remove_dialog_each_way_focuses_close_on_the_next_open() {
        let tmp = tempfile::tempdir().unwrap();
        let mut hub = ModelInstallerHub::new(Some(Layout::new(tmp.path().join("data"))));
        let ctx = egui::Context::default();
        ctx.style_mut(|style| style.debug.show_interactive_widgets = true);

        open_remove(&mut hub);
        keys_frame(&mut hub, &ctx, &[]);
        keys_frame(&mut hub, &ctx, &[]);
        assert_eq!(hub_focused_label(&ctx).as_deref(), Some("닫기"));
        leave_close_button(&mut hub, &ctx);
        click_hub_button(&mut hub, &ctx, "닫기");
        assert!(hub.dialog.is_none(), "Close did not end the remove dialog");
        open_remove(&mut hub);
        keys_frame(&mut hub, &ctx, &[]);
        keys_frame(&mut hub, &ctx, &[]);
        assert_eq!(
            hub_focused_label(&ctx).as_deref(),
            Some("닫기"),
            "after Close, the remove dialog did not focus Close"
        );

        leave_close_button(&mut hub, &ctx);
        let backdrop = egui::pos2(8.0, 8.0);
        let button = |pressed| egui::Event::PointerButton {
            pos: backdrop,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        for (step, event) in [
            egui::Event::PointerMoved(backdrop),
            button(true),
            button(false),
        ]
        .into_iter()
        .enumerate()
        {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 800.0),
                )),
                time: Some(20.0 + 0.05 * step as f64),
                events: vec![event],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                let mut ai = crate::config::AiConfig::default();
                let mut search = crate::search::models::SearchConfig::default();
                hub.render_dialogs(
                    ctx,
                    &I18n::new(crate::config::Language::Korean),
                    &mut ai,
                    &mut search,
                )
            });
        }
        assert!(
            hub.dialog.is_none(),
            "the backdrop did not close the remove dialog"
        );
        open_remove(&mut hub);
        keys_frame(&mut hub, &ctx, &[]);
        keys_frame(&mut hub, &ctx, &[]);
        assert_eq!(
            hub_focused_label(&ctx).as_deref(),
            Some("닫기"),
            "after the backdrop, the remove dialog did not focus Close"
        );

        leave_close_button(&mut hub, &ctx);
        hub.ask_install(Feature::Classify);
        assert!(matches!(hub.dialog, Some(HubDialog::Consent(_))));
        keys_frame(&mut hub, &ctx, &[]);
        keys_frame(&mut hub, &ctx, &[]);
        open_remove(&mut hub);
        keys_frame(&mut hub, &ctx, &[]);
        keys_frame(&mut hub, &ctx, &[]);
        assert_eq!(
            hub_focused_label(&ctx).as_deref(),
            Some("닫기"),
            "after the consent screen, the remove dialog did not focus Close"
        );

        leave_close_button(&mut hub, &ctx);
        hub.dialog = None;
        keys_frame(&mut hub, &ctx, &[]);
        open_remove(&mut hub);
        keys_frame(&mut hub, &ctx, &[]);
        keys_frame(&mut hub, &ctx, &[]);
        assert_eq!(
            hub_focused_label(&ctx).as_deref(),
            Some("닫기"),
            "after the dialog was cleared, the remove dialog did not focus Close"
        );
    }

    #[test]
    fn a_hub_without_a_data_folder_cannot_install() {
        let mut hub = ModelInstallerHub::new(None);
        let line = hub.local_model_line(Feature::Classify);
        assert_eq!(line.model, LocalModel::Unavailable);
        assert!(line.size > 0 || hub.manifest.feature(Feature::Classify).is_none());
    }

    /// Records which call "Try it" made.
    struct TrialLog {
        calls: Mutex<Vec<&'static str>>,
        caps: crate::ai_connection::Capabilities,
    }

    impl AiEndpoint for TrialLog {
        fn chat(&self, _: &ChatRequest) -> Result<String, crate::ai_connection::AiError> {
            self.calls.lock().unwrap().push("chat");
            Ok("OK".into())
        }

        fn embeddings(&self, _: &[String]) -> Result<Vec<Vec<f32>>, crate::ai_connection::AiError> {
            self.calls.lock().unwrap().push("embeddings");
            Ok(vec![vec![1.0]])
        }

        fn decide(
            &self,
            req: &serde_json::Value,
        ) -> Result<serde_json::Value, crate::ai_connection::AiError> {
            assert!(req.get("questions").is_some(), "{req}");
            self.calls.lock().unwrap().push("systemone");
            Ok(serde_json::json!({"answers": {"q": {"choice": "yes"}}}))
        }

        fn caps(&self) -> &crate::ai_connection::Capabilities {
            &self.caps
        }

        fn is_external(&self) -> bool {
            false
        }
    }

    #[test]
    fn the_classify_trial_asks_systemone_and_the_others_do_not() {
        let log = TrialLog {
            calls: Mutex::new(Vec::new()),
            caps: crate::ai_connection::Capabilities::default(),
        };
        let lang = crate::config::Language::English;
        ModelInstallerHub::trial_answer(&log, Role::Classify, lang).unwrap();
        ModelInstallerHub::trial_answer(&log, Role::Script, lang).unwrap();
        ModelInstallerHub::trial_answer(&log, Role::Vision, lang).unwrap();
        ModelInstallerHub::trial_answer(&log, Role::Embed, lang).unwrap();
        assert_eq!(
            log.calls.lock().unwrap().as_slice(),
            ["systemone", "chat", "chat", "embeddings"]
        );
    }

    fn write_partial(layout: &Layout, feature: Feature, sha: &str, bytes: &[u8]) {
        std::fs::create_dir_all(layout.downloads_dir()).unwrap();
        std::fs::write(layout.part(sha), bytes).unwrap();
        let meta = crate::llm::fetch::PartMeta {
            feature: feature.id().into(),
            name: "m.gguf".into(),
            size: 100,
            sha256: sha.into(),
            revision: None,
            etag: Some("\"v1\"".into()),
        };
        std::fs::write(layout.part_meta(sha), serde_json::to_vec(&meta).unwrap()).unwrap();
    }

    #[test]
    fn remaining_time_uses_the_recent_speed_and_handles_unknown_speed() {
        let lang = Language::Korean;
        assert_eq!(remaining_text(&[], 1_000, lang), "남은 시간 계산 중");
        let t0 = Instant::now();
        assert_eq!(
            remaining_text(&[(t0, 100)], 1_000, lang),
            "남은 시간 계산 중"
        );
        let samples = [(t0, 0), (t0 + Duration::from_secs(5), 5_000_000)];
        let text = remaining_text(&samples, 10_000_000, lang);
        assert!(
            text.contains("0분") && text.contains("10초"),
            "expected about 10 seconds, got {text}"
        );
        assert_eq!(remaining_text(&samples, 0, lang), "곧 끝남");
        assert_eq!(remaining_text(&samples, 100, lang), "곧 끝남");
        let stale = [(t0, 0), (t0 + Duration::from_secs(20), 5_000_000)];
        assert_eq!(
            remaining_text(&stale, 10_000_000, lang),
            "남은 시간 계산 중",
            "a single sample inside the five-second window is not a speed"
        );
    }

    #[test]
    fn a_partial_on_disk_offers_resume_for_its_own_feature_only() {
        let tmp = tempfile::tempdir().unwrap();
        let layout = Layout::new(tmp.path().to_path_buf());
        let sha = "a".repeat(64);
        write_partial(&layout, Feature::Script, &sha, b"half");
        let mut hub = ModelInstallerHub::new(Some(layout));
        hub.refresh();
        assert!(hub.offers_resume(Feature::Script));
        assert!(!hub.offers_resume(Feature::Vision));
        assert!(!hub.offers_resume(Feature::Classify));
    }

    #[test]
    fn cancel_removes_the_partial_and_resume_is_not_offered() {
        let tmp = tempfile::tempdir().unwrap();
        let layout = Layout::new(tmp.path().to_path_buf());
        let manifest = Manifest::pinned();
        let sha = manifest.feature(Feature::Script).expect("script").files[0]
            .sha256
            .clone();
        write_partial(&layout, Feature::Script, &sha, b"half");
        let mut hub = ModelInstallerHub::new(Some(layout.clone()));
        hub.refresh();
        assert!(hub.offers_resume(Feature::Script));

        let ctl = fetch::Control::default();
        ctl.stop
            .store(fetch::CANCEL, std::sync::atomic::Ordering::Relaxed);
        let outcome = installer::run_install(
            &layout,
            &manifest,
            Feature::Script,
            &Fetcher::new(),
            &|_, _| Ok(String::new()),
            &ctl,
        );
        assert_eq!(outcome, InstallOutcome::Cancelled);
        assert!(!layout.part(&sha).exists());
        hub.paused = None;
        hub.refresh();
        assert!(
            !hub.offers_resume(Feature::Script),
            "cancel deletes the partial, so resume must disappear"
        );

        write_partial(&layout, Feature::Script, &sha, b"half");
        hub.refresh();
        assert!(hub.offers_resume(Feature::Script));
        installer::clear_partial_downloads(&layout).unwrap();
        hub.paused = None;
        hub.refresh();
        assert!(
            !hub.offers_resume(Feature::Script),
            "cleaning unfinished downloads must hide resume"
        );
    }

    #[test]
    fn a_paused_banner_does_not_show_the_english_reason() {
        let tmp = tempfile::tempdir().unwrap();
        let mut hub = ModelInstallerHub::new(Some(Layout::new(tmp.path().join("data"))));
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(InstallOutcome::Paused("Paused".into())).unwrap();
        hub.job = Some(InstallJob {
            feature: Feature::Script,
            control: std::sync::Arc::new(fetch::Control::default()),
            done: rx,
        });
        hub.poll_job();
        let banner = hub.banner.as_ref().expect("banner").text(Language::Korean);
        assert!(banner.contains("일시 정지"), "{banner}");
        assert!(!banner.contains("Paused"), "{banner}");
        assert!(!banner.contains("일시 중지"), "{banner}");
        let ctx = egui::Context::default();
        let heard = crate::ui_kit::heard(&ctx, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut ai = crate::config::AiConfig::default();
                let mut search = crate::search::models::SearchConfig::default();
                hub.render(ui, ctx, &I18n::new(Language::Korean), &mut ai, &mut search);
            });
        });
        assert!(
            heard.iter().any(|(_, name, _)| name.contains("일시 정지")),
            "{heard:?}"
        );
        assert!(
            heard.iter().all(|(_, name, _)| !name.contains("Paused")),
            "{heard:?}"
        );
        for lang in [
            Language::Korean,
            Language::English,
            Language::Japanese,
            Language::ChineseSimplified,
            Language::Spanish,
            Language::German,
        ] {
            let shown = lock::localize("Paused", lang);
            assert_ne!(shown, "Paused", "{lang:?}");
            assert_eq!(shown, lock::paused_message(lang));
        }
        let english = hub.banner.as_ref().expect("banner").text(Language::English);
        assert!(english.contains("install paused"), "{english}");
        assert!(!english.contains("일시 정지"), "{english}");
        let spanish = hub.banner.as_ref().expect("banner").text(Language::Spanish);
        assert!(spanish.contains("en pausa"), "{spanish}");
        let german = hub.banner.as_ref().expect("banner").text(Language::German);
        assert!(german.contains("angehalten"), "{german}");
    }

    #[test]
    fn a_download_draws_progress_on_the_model_row() {
        let tmp = tempfile::tempdir().unwrap();
        let mut hub = ModelInstallerHub::new(Some(Layout::new(tmp.path().join("data"))));
        let control = std::sync::Arc::new(fetch::Control::default());
        control.total.store(10_000_000, Ordering::Relaxed);
        control.downloaded.store(6_200_000, Ordering::Relaxed);
        let (_tx, rx) = std::sync::mpsc::channel();
        hub.job = Some(InstallJob {
            feature: Feature::Script,
            control,
            done: rx,
        });
        let ctx = egui::Context::default();
        let heard = crate::ui_kit::heard(&ctx, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut ai = crate::config::AiConfig::default();
                let mut search = crate::search::models::SearchConfig::default();
                let layout = hub.layout.clone().expect("layout");
                let state = hub.state();
                let entries = embed_entries(&search);
                hub.render_card(
                    ui,
                    ctx,
                    &layout,
                    &state,
                    Role::Script,
                    Feature::Script,
                    None,
                    &entries,
                    &I18n::new(Language::Korean),
                    &mut ai,
                    &mut search,
                );
            });
        });
        assert!(
            heard.iter().any(|(_, name, _)| name.contains("받는 중")),
            "{heard:?}"
        );
        assert!(
            heard
                .iter()
                .any(|(_, name, _)| name.contains("일시 정지") || name.contains("Pause")),
            "{heard:?}"
        );
        assert!(
            heard
                .iter()
                .all(|(_, name, _)| !name.contains("설치 중") || name.contains("받는 중")),
            "progress stays on the model row: {heard:?}"
        );
    }

    #[test]
    fn a_paused_download_shows_resume_on_the_model_row() {
        let tmp = tempfile::tempdir().unwrap();
        let mut hub = ModelInstallerHub::new(Some(Layout::new(tmp.path().join("data"))));
        hub.paused = Some(Feature::Script);
        let ctx = egui::Context::default();
        let heard = crate::ui_kit::heard(&ctx, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut ai = crate::config::AiConfig::default();
                let mut search = crate::search::models::SearchConfig::default();
                let layout = hub.layout.clone().expect("layout");
                let state = hub.state();
                let entries = embed_entries(&search);
                hub.render_card(
                    ui,
                    ctx,
                    &layout,
                    &state,
                    Role::Script,
                    Feature::Script,
                    None,
                    &entries,
                    &I18n::new(Language::Korean),
                    &mut ai,
                    &mut search,
                );
            });
        });
        assert!(
            heard
                .iter()
                .any(|(_, name, _)| name.contains("일시 정지됨")),
            "{heard:?}"
        );
        assert!(
            heard.iter().any(|(_, name, _)| name.contains("이어 받기")),
            "{heard:?}"
        );
    }

    fn hear_image_toggle(
        hub: &mut ModelInstallerHub,
        ai: &mut crate::config::AiConfig,
    ) -> Vec<(
        egui::accesskit::Role,
        String,
        Option<egui::accesskit::Toggled>,
    )> {
        let ctx = egui::Context::default();
        crate::ui_kit::heard(&ctx, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut search = crate::search::models::SearchConfig::default();
                let layout = hub.layout.clone().expect("layout");
                let state = hub.state();
                hub.render_image_toggle(
                    ui,
                    ctx,
                    &layout,
                    &state,
                    &I18n::new(Language::Korean),
                    ai,
                    &mut search,
                );
            });
        })
    }

    #[test]
    fn a_first_classify_images_download_shows_progress_when_not_installed() {
        let tmp = tempfile::tempdir().unwrap();
        let mut hub = ModelInstallerHub::new(Some(Layout::new(tmp.path().join("data"))));
        let control = std::sync::Arc::new(fetch::Control::default());
        control.total.store(10_000_000, Ordering::Relaxed);
        control.downloaded.store(6_200_000, Ordering::Relaxed);
        let (_tx, rx) = std::sync::mpsc::channel();
        hub.job = Some(InstallJob {
            feature: Feature::ClassifyImages,
            control,
            done: rx,
        });
        let mut ai = crate::config::AiConfig {
            classify_see_images: Some(false),
            ..crate::config::AiConfig::default()
        };
        let heard = hear_image_toggle(&mut hub, &mut ai);
        assert!(
            heard.iter().any(|(_, name, _)| name.contains("받는 중")),
            "{heard:?}"
        );
        assert!(
            heard
                .iter()
                .any(|(_, name, _)| name.contains("일시 정지") || name.contains("취소")),
            "{heard:?}"
        );
    }

    #[test]
    fn a_paused_classify_images_download_shows_resume_when_the_toggle_is_off() {
        let tmp = tempfile::tempdir().unwrap();
        let mut hub = ModelInstallerHub::new(Some(Layout::new(tmp.path().join("data"))));
        hub.paused = Some(Feature::ClassifyImages);
        let mut ai = crate::config::AiConfig {
            classify_see_images: Some(false),
            ..crate::config::AiConfig::default()
        };
        let heard = hear_image_toggle(&mut hub, &mut ai);
        assert!(
            heard
                .iter()
                .any(|(_, name, _)| name.contains("일시 정지됨")),
            "{heard:?}"
        );
        assert!(
            heard.iter().any(|(_, name, _)| name.contains("이어 받기")),
            "{heard:?}"
        );
    }

    fn install_buttons(
        heard: &[(
            egui::accesskit::Role,
            String,
            Option<egui::accesskit::Toggled>,
        )],
    ) -> usize {
        heard.iter().filter(|(_, name, _)| name == "설치…").count()
    }

    #[test]
    fn a_first_classify_images_download_hides_install_when_the_toggle_is_on() {
        let tmp = tempfile::tempdir().unwrap();
        let mut hub = ModelInstallerHub::new(Some(Layout::new(tmp.path().join("data"))));
        let control = std::sync::Arc::new(fetch::Control::default());
        control.total.store(10_000_000, Ordering::Relaxed);
        control.downloaded.store(6_200_000, Ordering::Relaxed);
        let (_tx, rx) = std::sync::mpsc::channel();
        hub.job = Some(InstallJob {
            feature: Feature::ClassifyImages,
            control,
            done: rx,
        });
        let mut ai = crate::config::AiConfig {
            classify_see_images: Some(true),
            ..crate::config::AiConfig::default()
        };
        let heard = hear_image_toggle(&mut hub, &mut ai);
        assert_eq!(install_buttons(&heard), 0, "{heard:?}");
        assert!(
            heard.iter().any(|(_, name, _)| name.contains("받는 중")),
            "{heard:?}"
        );
        assert!(
            heard
                .iter()
                .any(|(_, name, _)| name.contains("일시 정지") || name.contains("취소")),
            "{heard:?}"
        );
    }

    #[test]
    fn a_paused_classify_images_download_hides_install_when_the_toggle_is_on() {
        let tmp = tempfile::tempdir().unwrap();
        let mut hub = ModelInstallerHub::new(Some(Layout::new(tmp.path().join("data"))));
        hub.paused = Some(Feature::ClassifyImages);
        let mut ai = crate::config::AiConfig {
            classify_see_images: Some(true),
            ..crate::config::AiConfig::default()
        };
        let heard = hear_image_toggle(&mut hub, &mut ai);
        assert_eq!(install_buttons(&heard), 0, "{heard:?}");
        assert!(
            heard.iter().any(|(_, name, _)| name.contains("이어 받기")),
            "{heard:?}"
        );
    }

    #[test]
    fn an_idle_classify_images_row_keeps_one_install_button_when_the_toggle_is_on() {
        let tmp = tempfile::tempdir().unwrap();
        let mut hub = ModelInstallerHub::new(Some(Layout::new(tmp.path().join("data"))));
        let mut ai = crate::config::AiConfig {
            classify_see_images: Some(true),
            ..crate::config::AiConfig::default()
        };
        let heard = hear_image_toggle(&mut hub, &mut ai);
        assert_eq!(install_buttons(&heard), 1, "{heard:?}");
    }

    #[test]
    fn failure_banners_share_the_same_cross_prefix() {
        let lang = Language::Korean;
        let failed = HubBanner::Failed {
            feature: Feature::Script,
            why: "disk".into(),
        }
        .text(lang);
        let start = HubBanner::StartFailed("no folder".into()).text(lang);
        let clear = HubBanner::ClearFailed("busy".into()).text(lang);
        let ended = HubBanner::ThreadEnded(Feature::Script).text(lang);
        for text in [&failed, &start, &clear, &ended] {
            assert!(text.starts_with("❌ "), "{text}");
        }
        assert!(clear.contains("busy"), "{clear}");
        assert_eq!(
            HubBanner::ClearFailed("busy".into()).text(Language::English),
            "❌ busy"
        );
    }
}
