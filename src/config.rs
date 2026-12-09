use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::ai_connection::{AiFeature, Capabilities, ConnectionTarget, ThinkingOff};
use crate::i18n::I18n;
use crate::secrets::{
    env_key, env_var_name, KeyStore, KeyStoreError, KeyStoreHandle, SecretString,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Language {
    Korean,
    English,
    Japanese,
    ChineseSimplified,
    Spanish,
    German,
}

impl Default for Language {
    fn default() -> Self {
        Self::Korean
    }
}

impl Language {
    pub fn code(&self) -> &'static str {
        match self {
            Self::Korean => "ko",
            Self::English => "en",
            Self::Japanese => "ja",
            Self::ChineseSimplified => "zh",
            Self::Spanish => "es",
            Self::German => "de",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Korean => "한국어 (Korean)",
            Self::English => "English",
            Self::Japanese => "日本語 (Japanese)",
            Self::ChineseSimplified => "简体中文 (Chinese)",
            Self::Spanish => "Español (Spanish)",
            Self::German => "Deutsch (German)",
        }
    }

    /// Korean, English, Japanese, Simplified Chinese, Spanish, German.
    pub fn pick(self, texts: [&str; 6]) -> &str {
        texts[match self {
            Self::Korean => 0,
            Self::English => 1,
            Self::Japanese => 2,
            Self::ChineseSimplified => 3,
            Self::Spanish => 4,
            Self::German => 5,
        }]
    }
}

/// Substitutes `{}` placeholders, in order. A placeholder with nothing left
/// to put in it stays as `{}`.
pub fn fill_in(template: &str, args: &[&dyn std::fmt::Display]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    for arg in args {
        match rest.split_once("{}") {
            Some((head, tail)) => {
                out.push_str(head);
                out.push_str(&arg.to_string());
                rest = tail;
            }
            None => break,
        }
    }
    out.push_str(rest);
    out
}

/// The sentence for `lang`, with `{}` filled in order.
pub fn fill(lang: Language, texts: [&str; 6], args: &[&dyn std::fmt::Display]) -> String {
    fill_in(lang.pick(texts), args)
}

impl Language {
    pub fn all() -> &'static [Language] {
        &[
            Language::Korean,
            Language::English,
            Language::Japanese,
            Language::ChineseSimplified,
            Language::Spanish,
            Language::German,
        ]
    }
}

/// How the file list is split. One pane, or two (side by side or stacked).
///
/// A settings file that still says `TriplePane` loads as [`Self::HorizontalDual`].
/// That third pane is gone: two folders are compared here, and another window
/// holds any further folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum PaneOrientation {
    HorizontalDual,
    VerticalDual,
    SinglePane,
}

impl<'de> Deserialize<'de> for PaneOrientation {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        match raw.as_str() {
            "HorizontalDual" => Ok(Self::HorizontalDual),
            "VerticalDual" => Ok(Self::VerticalDual),
            "SinglePane" => Ok(Self::SinglePane),
            // The old third-pane setting. Open it as the left/right pair.
            "TriplePane" => Ok(Self::HorizontalDual),
            other => Err(serde::de::Error::unknown_variant(
                other,
                &["HorizontalDual", "VerticalDual", "SinglePane"],
            )),
        }
    }
}

impl Default for PaneOrientation {
    fn default() -> Self {
        Self::HorizontalDual
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DockPosition {
    Right,
    Left,
    Bottom,
    Top,
    Floating,
    Hidden,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutConfig {
    pub pane_orientation: PaneOrientation,
    /// Width of the AI panel, which opens only when an AI task is used.
    pub ai_sidebar_width: f32,
    /// The navigation sidebar (quick access, drives, bookmarks, AI tasks).
    pub show_nav_sidebar: bool,
    /// The docked preview pane of the selected file.
    pub show_preview_pane: bool,
    pub tty_position: DockPosition,
    pub tty_height: f32,
    pub show_toolbar: bool,
    pub show_drive_bar: bool,
    pub show_breadcrumbs: bool,
    pub show_function_key_bar: bool,
    pub show_status_bar: bool,
    pub show_hidden_files: bool,
    pub show_size_column: bool,
    pub show_date_column: bool,
    pub show_category_column: bool,
    pub split_ratio: f32,
    /// When false (default), toolbar and header buttons show only crisp vector icons and display full labels on hover tooltip.
    pub show_button_labels: bool,
    /// When true (default), buttons use a modern borderless flat/ghost design with smooth hover highlights.
    #[serde(default = "default_true")]
    pub borderless_buttons: bool,
    /// Which status lines the user has chosen to hide. Missing in files saved
    /// before the group existed: every notice is shown.
    #[serde(default)]
    pub notice_hide: NoticeHide,
}

/// Flags for the settings group "안내 숨기기". Each field hides one notice.
/// Add a field here when another notice should be optional; the default is to
/// show it. The work behind the notice still runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct NoticeHide {
    /// The rename tab's line when a `.{name}.aifm-rename-*` file is restored
    /// or moved aside. The file is still reclaimed. Default: shown.
    pub rename_orphan: bool,
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            // A new install opens as a plain file explorer; Commander panes, the
            // terminal and the AI panel are one click away.
            pane_orientation: PaneOrientation::SinglePane,
            ai_sidebar_width: 360.0,
            show_nav_sidebar: true,
            show_preview_pane: true,
            tty_position: DockPosition::Hidden,
            tty_height: 200.0,
            show_toolbar: true,
            show_drive_bar: false,
            show_breadcrumbs: true,
            show_function_key_bar: false,
            show_status_bar: true,
            show_hidden_files: false,
            show_size_column: true,
            show_date_column: true,
            show_category_column: true,
            split_ratio: 0.5,
            show_button_labels: false,
            borderless_buttons: true,
            notice_hide: NoticeHide::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BuiltInMenuSection {
    File,
    Edit,
    View,
    Tools,
    AiAgents,
    Bookmarks,
    Terminal,
    Settings,
}

impl BuiltInMenuSection {
    pub fn label(&self, is_ko: bool) -> &'static str {
        self.name(&I18n::ko_or_en(is_ko))
    }

    pub fn name(&self, i18n: &I18n) -> &'static str {
        i18n.pick(match self {
            Self::File => ["파일", "File", "ファイル", "文件", "Archivo", "Datei"],
            Self::Edit => ["편집", "Edit", "編集", "编辑", "Editar", "Bearbeiten"],
            Self::View => ["보기", "View", "表示", "查看", "Ver", "Ansicht"],
            Self::Tools => [
                "도구",
                "Tools",
                "ツール",
                "工具",
                "Herramientas",
                "Werkzeuge",
            ],
            Self::AiAgents => ["AI", "AI", "AI", "AI", "IA", "KI"],
            Self::Bookmarks => [
                "즐겨찾기",
                "Bookmarks",
                "ブックマーク",
                "收藏夹",
                "Marcadores",
                "Lesezeichen",
            ],
            Self::Terminal => [
                "터미널",
                "Terminal",
                "ターミナル",
                "终端",
                "Terminal",
                "Terminal",
            ],
            Self::Settings => [
                "설정",
                "Settings",
                "設定",
                "设置",
                "Ajustes",
                "Einstellungen",
            ],
        })
    }

    pub fn description(&self, is_ko: bool) -> &'static str {
        self.describe(&I18n::ko_or_en(is_ko))
    }

    pub fn describe(&self, i18n: &I18n) -> &'static str {
        i18n.pick(match self {
            Self::File => [
                "새 탭, 새 창, 새 파일/폴더 만들기, 새로고침",
                "New tab, new window, new file/folder, refresh",
                "新しいタブ、新しいウィンドウ、新しいファイル/フォルダー、更新",
                "新标签页、新窗口、新建文件/文件夹、刷新",
                "Nueva pestaña, nueva ventana, nuevo archivo/carpeta, actualizar",
                "Neuer Tab, neues Fenster, neue Datei/neuer Ordner, aktualisieren",
            ],
            Self::Edit => [
                "복사(F5), 잘라내기(F6), 붙여넣기(Ctrl+V), 옆 탭으로 복사·이동(Ctrl+F5/F6), 삭제(F8), 전체 선택, 선택 반전",
                "Copy (F5), Cut (F6), Paste (Ctrl+V), copy or move to the other tab (Ctrl+F5/F6), Delete (F8), Select All, Invert",
                "コピー (F5)、切り取り (F6)、貼り付け (Ctrl+V)、隣のタブへコピー・移動 (Ctrl+F5/F6)、削除 (F8)、すべて選択、選択反転",
                "复制 (F5)、剪切 (F6)、粘贴 (Ctrl+V)、复制或移动到旁边的标签页 (Ctrl+F5/F6)、删除 (F8)、全选、反选",
                "Copiar (F5), cortar (F6), pegar (Ctrl+V), copiar o mover a la otra pestaña (Ctrl+F5/F6), eliminar (F8), seleccionar todo, invertir",
                "Kopieren (F5), Ausschneiden (F6), Einfügen (Strg+V), in den anderen Tab kopieren oder verschieben (Strg+F5/F6), Löschen (F8), Alles auswählen, Umkehren",
            ],
            Self::View => [
                "미리보기(Space), 단일/듀얼 패널 전환, 버튼 라벨/테두리 옵션, 표시 줄 설정",
                "Quick Look (Space), Single/Dual pane, button label/border options, bars",
                "クイックルック (Space)、シングル/デュアルペイン、ボタンのラベル/枠、各バー",
                "快速查看 (Space)、单/双窗格、按钮标签/边框选项、各栏",
                "Vista rápida (Espacio), uno/dos paneles, etiquetas y bordes de botones, barras",
                "Schnellansicht (Leertaste), ein/zwei Bereiche, Beschriftung/Rahmen, Leisten",
            ],
            Self::Tools => [
                "검색(Alt+F7), 폴더 동기화, 파일 비교(Diff), 체크섬(SHA-256), ZIP 압축/해제, 분할/병합",
                "Find files, Directory Sync, File Diff, SHA-256 Checksum, ZIP, Split/Combine",
                "ファイル検索、フォルダー同期、ファイル比較、SHA-256 チェックサム、ZIP、分割/結合",
                "查找文件、文件夹同步、文件比较、SHA-256 校验和、ZIP、分割/合并",
                "Buscar archivos, sincronizar carpetas, comparar archivos, suma SHA-256, ZIP, dividir/unir",
                "Dateisuche, Ordnerabgleich, Dateivergleich, SHA-256-Prüfsumme, ZIP, Teilen/Zusammenfügen",
            ],
            Self::AiAgents => [
                "규칙 기반 자동 분류·이름 정리·충돌 해결, 모델 다운로드, 대형 AI 프롬프트",
                "Rule-based Organize, Batch Rename, Conflict Resolver, Model Downloads, Large AI",
                "ルールベースの分類、一括名前変更、衝突解決、モデルのダウンロード、大規模 AI",
                "基于规则的分类、批量重命名、冲突处理、模型下载、大型 AI",
                "Organizar por reglas, renombrado por lotes, conflictos, descarga de modelos, IA grande",
                "Regelbasiertes Ordnen, Stapelumbenennung, Konfliktlösung, Modell-Downloads, große KI",
            ],
            Self::Bookmarks => [
                "자주 쓰는 폴더 및 드라이브 빠른 이동",
                "Quick navigation to bookmarked folders and drives",
                "よく使うフォルダーとドライブへすばやく移動",
                "快速前往收藏的文件夹和驱动器",
                "Acceso rápido a carpetas y unidades marcadas",
                "Schnell zu gemerkten Ordnern und Laufwerken",
            ],
            Self::Terminal => [
                "현재 폴더 내장 터미널(TTY) 열기, 경로 동기화, 도킹 토글",
                "Built-in TTY session in current directory, sync path, toggle dock",
                "現在のフォルダーで内蔵ターミナルを開く、パス同期、ドッキング切替",
                "在当前文件夹打开内置终端、同步路径、切换停靠",
                "Terminal integrado en la carpeta actual, sincronizar ruta, acoplar",
                "Integriertes Terminal im aktuellen Ordner, Pfad abgleichen, Andocken umschalten",
            ],
            Self::Settings => [
                "테마/레이아웃 스튜디오, 메뉴바 사용자 지정, 다국어(Language) 변경",
                "Theme/Layout Studio, Menu Bar Customizer, Language selection",
                "テーマ/レイアウト スタジオ、メニューバーの編集、言語の選択",
                "主题/布局工作室、自定义菜单栏、语言选择",
                "Estudio de tema y diseño, personalizar menús, idioma",
                "Design-/Layout-Studio, Menüleiste anpassen, Sprache",
            ],
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MenuSectionItem {
    pub section: BuiltInMenuSection,
    pub visible: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolbarActionKind {
    NewFolder,
    NewFile,
    Copy,
    Move,
    Delete,
    QuickPreview,
    SearchFiles,
    PackZip,
    DirectorySync,
    FileCompare,
    Checksum,
    AiOrganize,
    AiRename,
    AiConflict,
    AiModelHub,
    AiSidebarToggle,
    OpenTerminal,
    PaneModeToggle,
    NewWindow,
}

impl ToolbarActionKind {
    pub fn all() -> &'static [ToolbarActionKind] {
        &[
            Self::NewFolder,
            Self::NewFile,
            Self::Copy,
            Self::Move,
            Self::Delete,
            Self::QuickPreview,
            Self::SearchFiles,
            Self::PackZip,
            Self::DirectorySync,
            Self::FileCompare,
            Self::Checksum,
            Self::AiOrganize,
            Self::AiRename,
            Self::AiConflict,
            Self::AiModelHub,
            Self::AiSidebarToggle,
            Self::OpenTerminal,
            Self::PaneModeToggle,
            Self::NewWindow,
        ]
    }

    pub fn label(&self, is_ko: bool) -> &'static str {
        self.name(&I18n::ko_or_en(is_ko))
    }

    pub fn name(&self, i18n: &I18n) -> &'static str {
        i18n.pick(match self {
            Self::NewFolder => [
                "새 폴더",
                "New Folder",
                "新しいフォルダー",
                "新建文件夹",
                "Nueva carpeta",
                "Neuer Ordner",
            ],
            Self::NewFile => [
                "새 파일",
                "New File",
                "新しいファイル",
                "新建文件",
                "Nuevo archivo",
                "Neue Datei",
            ],
            Self::Copy => ["복사", "Copy", "コピー", "复制", "Copiar", "Kopieren"],
            Self::Move => ["이동", "Move", "移動", "移动", "Mover", "Verschieben"],
            Self::Delete => ["삭제", "Delete", "削除", "删除", "Eliminar", "Löschen"],
            Self::QuickPreview => [
                "미리보기",
                "Preview",
                "プレビュー",
                "预览",
                "Vista previa",
                "Vorschau",
            ],
            Self::SearchFiles => ["검색", "Search", "検索", "搜索", "Buscar", "Suchen"],
            Self::PackZip => [
                "ZIP 압축",
                "Pack ZIP",
                "ZIP 圧縮",
                "ZIP 压缩",
                "Comprimir ZIP",
                "ZIP packen",
            ],
            Self::DirectorySync => [
                "폴더 동기화",
                "Sync Dirs",
                "フォルダー同期",
                "文件夹同步",
                "Sincronizar",
                "Ordner abgleichen",
            ],
            Self::FileCompare => [
                "파일 비교",
                "Compare",
                "ファイル比較",
                "文件比较",
                "Comparar",
                "Vergleichen",
            ],
            Self::Checksum => [
                "해시/체크섬",
                "Checksum",
                "チェックサム",
                "校验和",
                "Suma de control",
                "Prüfsumme",
            ],
            Self::AiOrganize => [
                "자동 분류",
                "Auto Organize",
                "自動分類",
                "自动分类",
                "Organizar",
                "Automatisch ordnen",
            ],
            Self::AiRename => [
                "이름 정리",
                "Batch Rename",
                "名前の整理",
                "批量重命名",
                "Renombrar por lotes",
                "Stapelumbenennung",
            ],
            Self::AiConflict => [
                "충돌 해결",
                "Conflicts",
                "衝突解決",
                "冲突处理",
                "Conflictos",
                "Konflikte",
            ],
            Self::AiModelHub => [
                "모델 다운로드",
                "Model Downloads",
                "モデルのダウンロード",
                "模型下载",
                "Descarga de modelos",
                "Modell-Downloads",
            ],
            Self::AiSidebarToggle => [
                "AI 에이전트",
                "AI Sidebar",
                "AI エージェント",
                "AI 代理",
                "Barra de IA",
                "KI-Leiste",
            ],
            Self::OpenTerminal => [
                "터미널",
                "Terminal",
                "ターミナル",
                "终端",
                "Terminal",
                "Terminal",
            ],
            Self::PaneModeToggle => [
                "패널 전환",
                "Pane Mode",
                "ペイン切替",
                "窗格切换",
                "Modo de paneles",
                "Bereichsmodus",
            ],
            Self::NewWindow => [
                "새 창",
                "New Window",
                "新しいウィンドウ",
                "新窗口",
                "Nueva ventana",
                "Neues Fenster",
            ],
        })
    }

    pub fn shortcut(&self) -> &'static str {
        match self {
            Self::NewFolder => "F7",
            Self::NewFile => "Shift+F4",
            Self::Copy => "F5",
            Self::Move => "Ctrl+F6",
            Self::Delete => "F8 / Del",
            Self::QuickPreview => "Space",
            Self::SearchFiles => "Alt+F7",
            Self::PackZip => "Alt+F5",
            Self::DirectorySync => "",
            Self::FileCompare => "",
            Self::Checksum => "SHA-256",
            Self::AiOrganize => "Rules",
            Self::AiRename => "Rules",
            Self::AiConflict => "Hash",
            Self::AiModelHub => "GGUF",
            Self::AiSidebarToggle => "Prompt",
            Self::OpenTerminal => "TTY",
            Self::PaneModeToggle => "1x / 2x",
            Self::NewWindow => "Ctrl+N",
        }
    }

    pub fn description(&self, is_ko: bool) -> &'static str {
        self.describe(&I18n::ko_or_en(is_ko))
    }

    pub fn describe(&self, i18n: &I18n) -> &'static str {
        i18n.pick(match self {
            Self::NewFolder => [
                "현재 폴더에 새 하위 폴더를 생성합니다",
                "Create a new folder in the active directory",
                "現在のフォルダーに新しいフォルダーを作成します",
                "在当前文件夹中新建子文件夹",
                "Crea una carpeta en la carpeta actual",
                "Erstellt einen neuen Ordner im aktuellen Ordner",
            ],
            Self::NewFile => [
                "현재 폴더에 새 텍스트/문서 파일을 생성합니다",
                "Create a new text file in the active directory",
                "現在のフォルダーに新しいテキストファイルを作成します",
                "在当前文件夹中新建文本文件",
                "Crea un archivo de texto en la carpeta actual",
                "Erstellt eine neue Textdatei im aktuellen Ordner",
            ],
            Self::Copy => [
                "선택한 항목을 클립보드에 복사합니다 (F5, Ctrl+C)",
                "Copy the selection to the clipboard (F5, Ctrl+C)",
                "選択した項目をクリップボードにコピーします (F5, Ctrl+C)",
                "将所选项复制到剪贴板 (F5, Ctrl+C)",
                "Copia la selección al portapapeles (F5, Ctrl+C)",
                "Kopiert die Auswahl in die Zwischenablage (F5, Strg+C)",
            ],
            Self::Move => [
                "선택한 항목을 옆 탭으로 이동합니다 (Ctrl+F6)",
                "Move the selection to the other tab (Ctrl+F6)",
                "選択した項目を隣のタブへ移動します (Ctrl+F6)",
                "将所选项移动到旁边的标签页 (Ctrl+F6)",
                "Mueve la selección a la otra pestaña (Ctrl+F6)",
                "Verschiebt die Auswahl in den anderen Tab (Strg+F6)",
            ],
            Self::Delete => [
                "선택한 파일/폴더를 삭제합니다",
                "Delete selected items",
                "選択した項目を削除します",
                "删除所选项",
                "Elimina la selección",
                "Löscht die Auswahl",
            ],
            Self::QuickPreview => [
                "선택한 파일을 Quick Look 미리보기 창에서 즉시 확인합니다",
                "Open selected item in Quick Look Preview window",
                "選択したファイルをクイックルックで表示します",
                "在快速查看窗口中打开所选文件",
                "Abre la selección en la vista rápida",
                "Öffnet die Auswahl in der Schnellansicht",
            ],
            Self::SearchFiles => [
                "파일 이름 및 본문 내용(정규식 지원)으로 하위 폴더를 검색합니다",
                "Search files by name and content recursively",
                "ファイル名と内容 (正規表現対応) でサブフォルダーまで検索します",
                "按文件名和内容 (支持正则) 递归搜索",
                "Busca archivos por nombre y contenido en subcarpetas",
                "Sucht Dateien nach Name und Inhalt in Unterordnern",
            ],
            Self::PackZip => [
                "선택한 항목들을 ZIP 아카이브로 압축합니다",
                "Compress selected items into a ZIP archive",
                "選択した項目を ZIP アーカイブに圧縮します",
                "将所选项压缩为 ZIP 归档",
                "Comprime la selección en un archivo ZIP",
                "Packt die Auswahl in ein ZIP-Archiv",
            ],
            Self::DirectorySync => [
                "좌/우 패널 폴더를 비교하고 동기화합니다",
                "Compare and synchronize left and right directories",
                "左右のフォルダーを比較して同期します",
                "比较并同步左右文件夹",
                "Compara y sincroniza las carpetas izquierda y derecha",
                "Vergleicht und gleicht linken und rechten Ordner ab",
            ],
            Self::FileCompare => [
                "좌/우 선택된 두 파일의 SHA-256 해시 및 라인별 Diff를 비교합니다",
                "Compare selected left and right files line-by-line",
                "左右で選択した 2 つのファイルを行ごとに比較します",
                "逐行比较左右所选的两个文件",
                "Compara línea a línea los archivos de izquierda y derecha",
                "Vergleicht die linke und rechte Datei Zeile für Zeile",
            ],
            Self::Checksum => [
                "선택한 파일들의 SHA-256 및 MD5 체크섬을 계산합니다",
                "Calculate SHA-256 and MD5 checksums for selected files",
                "選択したファイルの SHA-256 と MD5 を計算します",
                "计算所选文件的 SHA-256 和 MD5",
                "Calcula SHA-256 y MD5 de los archivos seleccionados",
                "Berechnet SHA-256 und MD5 der ausgewählten Dateien",
            ],
            Self::AiOrganize => [
                "템플릿 규칙(이름 키워드·파일 종류·확장자)으로 현재 폴더의 파일을 분류합니다",
                "Classify files in the current folder with template rules (name keywords, type, extension)",
                "テンプレートのルール (名前のキーワード・種類・拡張子) で現在のフォルダーのファイルを分類します",
                "按模板规则 (名称关键词、类型、扩展名) 分类当前文件夹的文件",
                "Clasifica los archivos de la carpeta con reglas de plantilla (palabras del nombre, tipo, extensión)",
                "Ordnet Dateien im aktuellen Ordner nach Vorlagenregeln (Namensstichwörter, Art, Endung)",
            ],
            Self::AiRename => [
                "규칙으로 파일 이름을 일괄 정규화·정리합니다",
                "Batch clean and standardize filenames with rules",
                "ルールでファイル名を一括で整理・標準化します",
                "按规则批量整理和规范文件名",
                "Limpia y normaliza nombres de archivo por lotes con reglas",
                "Bereinigt und vereinheitlicht Dateinamen per Regel",
            ],
            Self::AiConflict => [
                "중복/충돌 파일을 해시·유사도 규칙으로 분석하고 템플릿 정책으로 해결합니다",
                "Scan and resolve duplicate or colliding files with hash and similarity rules",
                "重複・衝突ファイルをハッシュと類似度のルールで分析して解決します",
                "按哈希和相似度规则分析并处理重复或冲突文件",
                "Analiza y resuelve duplicados o conflictos con reglas de hash y similitud",
                "Findet und löst doppelte oder kollidierende Dateien per Hash- und Ähnlichkeitsregeln",
            ],
            Self::AiModelHub => [
                "경량 모델(.gguf) 파일을 받아 크기·SHA-256을 검증합니다",
                "Download .gguf model files and verify size and SHA-256",
                ".gguf モデルを受け取り、サイズと SHA-256 を検証します",
                "下载 .gguf 模型文件并验证大小和 SHA-256",
                "Descarga modelos .gguf y verifica tamaño y SHA-256",
                "Lädt .gguf-Modelle und prüft Größe und SHA-256",
            ],
            Self::AiSidebarToggle => [
                "대형 AI 프롬프트 입력 및 보안 스크립트 검토 패널을 여닫습니다",
                "Toggle Large AI prompt & script security review sidebar",
                "AI プロンプトとスクリプト安全レビューのパネルを開閉します",
                "打开或关闭 AI 提示与脚本安全审查面板",
                "Abre o cierra la barra de IA y revisión de scripts",
                "Öffnet oder schließt die KI- und Skriptprüfungsleiste",
            ],
            Self::OpenTerminal => [
                "현재 디렉토리 경로에서 즉시 내장 터미널(TTY)을 엽니다",
                "Open or toggle built-in terminal in current directory",
                "現在のフォルダーで内蔵ターミナルを開きます",
                "在当前文件夹打开或切换内置终端",
                "Abre o alterna el terminal integrado en la carpeta actual",
                "Öffnet das integrierte Terminal im aktuellen Ordner",
            ],
            Self::PaneModeToggle => [
                "일반 탐색기(단일 패널) 모드와 듀얼 커맨더(2패널) 모드를 전환합니다",
                "Switch between Single-Pane Explorer and Dual-Pane Commander mode",
                "シングルペインのエクスプローラーとデュアルペインのコマンダーを切り替えます",
                "在单窗格资源管理器和双窗格指挥官模式间切换",
                "Cambia entre el explorador de un panel y el modo Commander de dos",
                "Wechselt zwischen Explorer (ein Bereich) und Commander (zwei Bereiche)",
            ],
            Self::NewWindow => [
                "새로운 탐색기 윈도우를 추가로 엽니다",
                "Open a new file manager window",
                "新しいエクスプローラーウィンドウを開きます",
                "打开一个新的文件管理器窗口",
                "Abre una nueva ventana del gestor",
                "Öffnet ein neues Dateimanager-Fenster",
            ],
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolbarItemConfig {
    pub action: ToolbarActionKind,
    pub visible: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CustomMenuCommandType {
    BuiltInAction(ToolbarActionKind),
    NavigateToPath(String),
    ShellCommand(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomMenuEntry {
    pub id: String,
    pub label: String,
    pub tooltip: String,
    pub show_in_menubar: bool,
    pub show_in_toolbar: bool,
    pub command: CustomMenuCommandType,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MenuBarConfig {
    pub sections: Vec<MenuSectionItem>,
    pub toolbar_items: Vec<ToolbarItemConfig>,
    pub custom_entries: Vec<CustomMenuEntry>,
}

impl Default for MenuBarConfig {
    fn default() -> Self {
        Self {
            sections: vec![
                MenuSectionItem {
                    section: BuiltInMenuSection::File,
                    visible: true,
                },
                MenuSectionItem {
                    section: BuiltInMenuSection::Edit,
                    visible: true,
                },
                MenuSectionItem {
                    section: BuiltInMenuSection::View,
                    visible: true,
                },
                MenuSectionItem {
                    section: BuiltInMenuSection::Tools,
                    visible: true,
                },
                MenuSectionItem {
                    section: BuiltInMenuSection::AiAgents,
                    visible: true,
                },
                MenuSectionItem {
                    section: BuiltInMenuSection::Bookmarks,
                    visible: true,
                },
                MenuSectionItem {
                    section: BuiltInMenuSection::Terminal,
                    visible: false, // Accessible in Tools/View or Toolbar; can be enabled in Menubar anytime
                },
                MenuSectionItem {
                    section: BuiltInMenuSection::Settings,
                    visible: true,
                },
            ],
            toolbar_items: vec![
                ToolbarItemConfig {
                    action: ToolbarActionKind::NewFolder,
                    visible: true,
                },
                ToolbarItemConfig {
                    action: ToolbarActionKind::NewFile,
                    visible: false,
                },
                ToolbarItemConfig {
                    action: ToolbarActionKind::Copy,
                    visible: true,
                },
                ToolbarItemConfig {
                    action: ToolbarActionKind::Move,
                    visible: true,
                },
                ToolbarItemConfig {
                    action: ToolbarActionKind::Delete,
                    visible: true,
                },
                ToolbarItemConfig {
                    action: ToolbarActionKind::QuickPreview,
                    visible: true,
                },
                ToolbarItemConfig {
                    action: ToolbarActionKind::SearchFiles,
                    visible: true,
                },
                ToolbarItemConfig {
                    action: ToolbarActionKind::PackZip,
                    visible: false,
                },
                ToolbarItemConfig {
                    action: ToolbarActionKind::DirectorySync,
                    visible: false,
                },
                ToolbarItemConfig {
                    action: ToolbarActionKind::FileCompare,
                    visible: false,
                },
                ToolbarItemConfig {
                    action: ToolbarActionKind::Checksum,
                    visible: false,
                },
                ToolbarItemConfig {
                    action: ToolbarActionKind::AiOrganize,
                    visible: true,
                },
                ToolbarItemConfig {
                    action: ToolbarActionKind::AiRename,
                    visible: true,
                },
                ToolbarItemConfig {
                    action: ToolbarActionKind::AiConflict,
                    visible: false,
                },
                ToolbarItemConfig {
                    action: ToolbarActionKind::AiModelHub,
                    visible: true,
                },
                ToolbarItemConfig {
                    action: ToolbarActionKind::AiSidebarToggle,
                    visible: true,
                },
                ToolbarItemConfig {
                    action: ToolbarActionKind::OpenTerminal,
                    visible: true,
                },
                ToolbarItemConfig {
                    action: ToolbarActionKind::PaneModeToggle,
                    visible: true,
                },
                ToolbarItemConfig {
                    action: ToolbarActionKind::NewWindow,
                    visible: false,
                },
            ],
            custom_entries: vec![CustomMenuEntry {
                id: "custom_git_status".to_string(),
                label: "Git Status".to_string(),
                tooltip: "현재 폴더의 Git 저장소 상태(git status -sb)를 터미널에 출력합니다"
                    .to_string(),
                show_in_menubar: true,
                show_in_toolbar: false,
                command: CustomMenuCommandType::ShellCommand("git status -sb".to_string()),
            }],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThemeColors {
    pub name: String,
    pub is_dark: bool,
    pub bg_primary: [u8; 3],
    pub bg_secondary: [u8; 3],
    pub bg_panel: [u8; 3],
    pub bg_selected: [u8; 3],
    pub bg_hover: [u8; 3],
    pub text_primary: [u8; 3],
    pub text_secondary: [u8; 3],
    pub accent: [u8; 3],
    pub border: [u8; 3],
    pub success: [u8; 3],
    pub warning: [u8; 3],
    pub danger: [u8; 3],
    pub font_size: f32,
    pub row_height: f32,
    pub icon_scale: f32,
    pub corner_radius: f32,
    pub item_spacing: f32,
    /// The colours of the design notes that older themes do not have. Missing ones are
    /// mixed from the colours above (see `ui_kit::Palette::from_theme`).
    #[serde(default)]
    pub tokens: DesignTokens,
}

/// Extra colours of the design system (design notes, section 3). `None` means "derive
/// from the theme's other colours", so the presets from before U2 and themes saved by
/// older versions keep working.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DesignTokens {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bg_sidebar: Option<[u8; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bg_elevated: Option<[u8; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub border_strong: Option<[u8; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_tertiary: Option<[u8; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent_soft: Option<[u8; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent_text: Option<[u8; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub success_soft: Option<[u8; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning_soft: Option<[u8; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub danger_soft: Option<[u8; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent_fill: Option<[u8; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_accent: Option<[u8; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub success_text: Option<[u8; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning_text: Option<[u8; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub danger_fill: Option<[u8; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub danger_text: Option<[u8; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub highlight: Option<[u8; 3]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub caption: Option<[u8; 3]>,
}

/// Name of [`ThemeColors::default_light`].
pub const DEFAULT_LIGHT_THEME: &str = "AI File Manager Light";
/// Name of [`ThemeColors::default_dark`].
pub const DEFAULT_DARK_THEME: &str = "AI File Manager Dark";

impl Default for ThemeColors {
    fn default() -> Self {
        Self::default_light()
    }
}

impl ThemeColors {
    /// The light theme of the design (design notes, section 3).
    pub fn default_light() -> Self {
        Self {
            name: DEFAULT_LIGHT_THEME.to_string(),
            is_dark: false,
            bg_primary: [0xF7, 0xF7, 0xF8],
            bg_secondary: [0xF4, 0xF4, 0xF6],
            bg_panel: [0xFF, 0xFF, 0xFF],
            bg_selected: [0xE7, 0xE9, 0xFB],
            bg_hover: [0xEB, 0xEB, 0xEE],
            text_primary: [0x1B, 0x1C, 0x1F],
            text_secondary: [0x5D, 0x61, 0x6A],
            accent: [0x5E, 0x6A, 0xD2],
            border: [0xE3, 0xE4, 0xE8],
            success: [0x2E, 0x8F, 0x5E],
            warning: [0xB7, 0x79, 0x1F],
            danger: [0xCD, 0x3B, 0x3F],
            font_size: 13.0,
            row_height: crate::explorer_ui::FILE_ROW_HEIGHT,
            icon_scale: 1.0,
            corner_radius: 7.0,
            item_spacing: 6.0,
            tokens: DesignTokens {
                bg_sidebar: Some([0xF1, 0xF1, 0xF3]),
                bg_elevated: Some([0xFF, 0xFF, 0xFF]),
                border_strong: Some([0xD2, 0xD4, 0xDA]),
                text_tertiary: Some([0x66, 0x6B, 0x74]),
                accent_soft: Some([0xEC, 0xEE, 0xFC]),
                accent_text: Some([0x44, 0x50, 0xB8]),
                success_soft: Some([0xE5, 0xF4, 0xEC]),
                warning_soft: Some([0xFB, 0xF1, 0xDF]),
                danger_soft: Some([0xFB, 0xE9, 0xE9]),
                accent_fill: Some([0x5E, 0x6A, 0xD2]),
                on_accent: Some([0xFF, 0xFF, 0xFF]),
                success_text: Some([0x22, 0x7A, 0x4D]),
                warning_text: Some([0x8A, 0x5A, 0x12]),
                danger_fill: Some([0xC0, 0x29, 0x2E]),
                danger_text: Some([0xB4, 0x2F, 0x33]),
                highlight: Some([0xFF, 0xF1, 0xB8]),
                caption: Some([0x1B, 0x1C, 0x1F]),
            },
        }
    }

    /// The dark theme of the design (design notes, section 3).
    pub fn default_dark() -> Self {
        Self {
            name: DEFAULT_DARK_THEME.to_string(),
            is_dark: true,
            bg_primary: [0x0F, 0x10, 0x11],
            bg_secondary: [0x1B, 0x1C, 0x1F],
            bg_panel: [0x17, 0x18, 0x1A],
            bg_selected: [0x2D, 0x32, 0x54],
            bg_hover: [0x22, 0x23, 0x27],
            text_primary: [0xE6, 0xE7, 0xE9],
            text_secondary: [0xA0, 0xA4, 0xAC],
            accent: [0x6C, 0x76, 0xE0],
            border: [0x26, 0x28, 0x2C],
            success: [0x4C, 0xB7, 0x82],
            warning: [0xE2, 0xA3, 0x3B],
            danger: [0xE5, 0x48, 0x4D],
            font_size: 13.0,
            row_height: crate::explorer_ui::FILE_ROW_HEIGHT,
            icon_scale: 1.0,
            corner_radius: 7.0,
            item_spacing: 6.0,
            tokens: DesignTokens {
                bg_sidebar: Some([0x13, 0x14, 0x16]),
                bg_elevated: Some([0x1F, 0x20, 0x23]),
                border_strong: Some([0x34, 0x36, 0x3C]),
                text_tertiary: Some([0x87, 0x8C, 0x95]),
                accent_soft: Some([0x23, 0x26, 0x4A]),
                accent_text: Some([0xA7, 0xAE, 0xF5]),
                success_soft: Some([0x16, 0x29, 0x1F]),
                warning_soft: Some([0x2C, 0x23, 0x14]),
                danger_soft: Some([0x2D, 0x17, 0x18]),
                accent_fill: Some([0x5A, 0x64, 0xD8]),
                on_accent: Some([0xFF, 0xFF, 0xFF]),
                success_text: Some([0x6F, 0xCB, 0x9C]),
                warning_text: Some([0xE9, 0xB3, 0x5A]),
                danger_fill: Some([0xC7, 0x3A, 0x3F]),
                danger_text: Some([0xFF, 0x8A, 0x8D]),
                highlight: Some([0x4A, 0x3D, 0x12]),
                caption: Some([0xE6, 0xE7, 0xE9]),
            },
        }
    }

    /// The other theme of the same family: the design's dark for its light and back;
    /// for the older presets, the default theme of the other brightness.
    pub fn toggled(&self) -> Self {
        if self.is_dark {
            Self::default_light()
        } else {
            Self::default_dark()
        }
    }

    pub fn material_you_dark() -> Self {
        Self {
            name: "Material You Dark (M3)".to_string(),
            is_dark: true,
            bg_primary: [17, 19, 24],        // M3 Surface #111318
            bg_secondary: [29, 32, 38],      // M3 Surface Container #1D2026
            bg_panel: [23, 25, 31],          // M3 Surface Container Low #17191F
            bg_selected: [40, 71, 119],      // M3 Primary/Secondary Container #284777
            bg_hover: [38, 43, 52],          // M3 Surface Container High #262B34
            text_primary: [226, 226, 233],   // M3 On Surface #E2E2E9
            text_secondary: [196, 198, 208], // M3 On Surface Variant #C4C6D0
            accent: [168, 199, 250],         // M3 Primary #A8C7FA
            border: [68, 71, 78],            // M3 Outline Variant #44474E
            success: [109, 213, 140],        // M3 Tertiary Green
            warning: [255, 185, 81],         // M3 Warning Amber
            danger: [255, 180, 171],         // M3 Error #FFB4AB
            font_size: 14.0,
            row_height: crate::explorer_ui::FILE_ROW_HEIGHT,
            icon_scale: 1.05,
            corner_radius: 8.0,
            item_spacing: 5.0,
            tokens: DesignTokens::default(),
        }
    }

    pub fn material_you_light() -> Self {
        Self {
            name: "Material You Light (M3)".to_string(),
            is_dark: false,
            bg_primary: [249, 249, 255],   // M3 Surface #F9F9FF
            bg_secondary: [237, 237, 244], // M3 Surface Container #EDEDF4
            bg_panel: [243, 243, 250],     // M3 Surface Container Low #F3F3FA
            bg_selected: [214, 227, 255],  // M3 Secondary Container #D6E3FF
            bg_hover: [226, 226, 236],     // M3 Surface Container High
            text_primary: [25, 28, 32],    // M3 On Surface #191C20
            text_secondary: [68, 71, 78],  // M3 On Surface Variant #44474E
            accent: [40, 94, 167],         // M3 Primary #285EA7
            border: [196, 198, 208],       // M3 Outline Variant #C4C6D0
            success: [20, 108, 46],
            warning: [181, 106, 0],
            danger: [186, 26, 26],
            font_size: 14.0,
            row_height: crate::explorer_ui::FILE_ROW_HEIGHT,
            icon_scale: 1.05,
            corner_radius: 8.0,
            item_spacing: 5.0,
            tokens: DesignTokens::default(),
        }
    }

    pub fn cyber_dark() -> Self {
        Self {
            name: "Cyber Commander Dark".to_string(),
            is_dark: true,
            bg_primary: [18, 20, 26],
            bg_secondary: [25, 28, 36],
            bg_panel: [14, 16, 21],
            bg_selected: [38, 79, 120],
            bg_hover: [32, 38, 50],
            text_primary: [230, 235, 245],
            text_secondary: [148, 160, 184],
            accent: [56, 189, 248],
            border: [45, 52, 68],
            success: [52, 211, 153],
            warning: [251, 191, 36],
            danger: [248, 113, 113],
            font_size: 14.0,
            row_height: crate::explorer_ui::FILE_ROW_HEIGHT,
            icon_scale: 1.0,
            corner_radius: 5.0,
            item_spacing: 4.0,
            tokens: DesignTokens::default(),
        }
    }

    pub fn classic_commander() -> Self {
        Self {
            name: "Classic Commander Blue".to_string(),
            is_dark: true,
            bg_primary: [0, 0, 128],
            bg_secondary: [0, 18, 154],
            bg_panel: [0, 0, 96],
            bg_selected: [0, 170, 170],
            bg_hover: [0, 60, 160],
            text_primary: [255, 255, 85],
            text_secondary: [192, 220, 255],
            accent: [0, 255, 255],
            border: [170, 170, 170],
            success: [85, 255, 85],
            warning: [255, 170, 0],
            danger: [255, 85, 85],
            font_size: 14.0,
            row_height: crate::explorer_ui::FILE_ROW_HEIGHT,
            icon_scale: 1.0,
            corner_radius: 2.0,
            item_spacing: 3.0,
            tokens: DesignTokens::default(),
        }
    }

    pub fn catppuccin_mocha() -> Self {
        Self {
            name: "Catppuccin Mocha".to_string(),
            is_dark: true,
            bg_primary: [30, 30, 46],
            bg_secondary: [49, 50, 68],
            bg_panel: [24, 24, 37],
            bg_selected: [69, 71, 90],
            bg_hover: [58, 60, 82],
            text_primary: [205, 214, 244],
            text_secondary: [166, 173, 200],
            accent: [203, 166, 247],
            border: [88, 91, 112],
            success: [166, 227, 161],
            warning: [249, 226, 175],
            danger: [243, 139, 168],
            font_size: 14.0,
            row_height: crate::explorer_ui::FILE_ROW_HEIGHT,
            icon_scale: 1.0,
            corner_radius: 6.0,
            item_spacing: 4.0,
            tokens: DesignTokens::default(),
        }
    }

    pub fn nord_frost() -> Self {
        Self {
            name: "Nord Frost".to_string(),
            is_dark: true,
            bg_primary: [46, 52, 64],
            bg_secondary: [59, 66, 82],
            bg_panel: [36, 41, 51],
            bg_selected: [76, 86, 106],
            bg_hover: [67, 76, 94],
            text_primary: [236, 239, 244],
            text_secondary: [216, 222, 233],
            accent: [136, 192, 208],
            border: [76, 86, 106],
            success: [163, 190, 140],
            warning: [235, 203, 139],
            danger: [191, 97, 106],
            font_size: 14.0,
            row_height: crate::explorer_ui::FILE_ROW_HEIGHT,
            icon_scale: 1.0,
            corner_radius: 4.0,
            item_spacing: 4.0,
            tokens: DesignTokens::default(),
        }
    }

    pub fn solarized_light() -> Self {
        Self {
            name: "Solarized Daylight".to_string(),
            is_dark: false,
            bg_primary: [253, 246, 227],
            bg_secondary: [238, 232, 213],
            bg_panel: [245, 239, 220],
            bg_selected: [181, 213, 255],
            bg_hover: [228, 221, 201],
            text_primary: [38, 50, 56],
            text_secondary: [101, 123, 131],
            accent: [38, 139, 210],
            border: [195, 189, 171],
            success: [42, 161, 152],
            warning: [181, 137, 0],
            danger: [220, 50, 47],
            font_size: 14.0,
            row_height: crate::explorer_ui::FILE_ROW_HEIGHT,
            icon_scale: 1.0,
            corner_radius: 5.0,
            item_spacing: 4.0,
            tokens: DesignTokens::default(),
        }
    }

    pub fn presets() -> Vec<Self> {
        vec![
            Self::default_light(),
            Self::default_dark(),
            Self::material_you_dark(),
            Self::material_you_light(),
            Self::cyber_dark(),
            Self::classic_commander(),
            Self::catppuccin_mocha(),
            Self::nord_frost(),
            Self::solarized_light(),
        ]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LargeAiProviderType {
    LocalOllama,
    LocalOpenAiCompatible,
    OpenAiApi,
    AnthropicApi,
    GeminiApi,
    BuiltInSmartSynthesizer,
}

impl Default for LargeAiProviderType {
    fn default() -> Self {
        Self::BuiltInSmartSynthesizer
    }
}

/// Current [`AiConfig::config_version`]. Version 0 (or no version) is the format with a
/// single `large_ai_provider`, `endpoint_url`, `model_name` and plaintext `api_key`.
pub const AI_CONFIG_VERSION: u32 = 1;

/// Id of the connection made from version 0 settings. It is fixed so that a migration
/// that is interrupted and run again reuses the same key-store entry.
pub const LEGACY_CONNECTION_ID: &str = "legacy";

/// Default `endpoint_url` of version 0 (the local Ollama port).
pub const OLD_DEFAULT_ENDPOINT: &str = "http://localhost:11434";

/// OpenAI-compatible base URL of the Anthropic preset.
pub const ANTHROPIC_OPENAI_BASE_URL: &str = "https://api.anthropic.com/v1/";

/// [`ConnectionPreset::default_max_tokens`] of Anthropic: room for a long script.
pub const ANTHROPIC_DEFAULT_MAX_TOKENS: u32 = 4096;

/// OpenAI-compatible base URL of the Gemini preset.
pub const GEMINI_OPENAI_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta/openai/";

/// What kind of server a connection talks to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ConnectionPreset {
    Ollama,
    LmStudio,
    LlamaServer,
    OpenAi,
    Gemini,
    Anthropic,
    #[default]
    Custom,
}

impl ConnectionPreset {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ollama => "Ollama",
            Self::LmStudio => "LM Studio",
            Self::LlamaServer => "llama-server",
            Self::OpenAi => "OpenAI",
            Self::Gemini => "Gemini",
            Self::Anthropic => "Anthropic",
            Self::Custom => "OpenAI-compatible",
        }
    }

    pub const ALL: [ConnectionPreset; 7] = [
        Self::Ollama,
        Self::LmStudio,
        Self::LlamaServer,
        Self::OpenAi,
        Self::Gemini,
        Self::Anthropic,
        Self::Custom,
    ];

    /// The usual base URL. Local servers use their default port.
    pub fn default_base_url(self) -> &'static str {
        match self {
            Self::Ollama => "http://localhost:11434/v1",
            Self::LmStudio => "http://localhost:1234/v1",
            Self::LlamaServer => "http://127.0.0.1:9931/v1",
            Self::OpenAi => "https://api.openai.com/v1",
            Self::Gemini => GEMINI_OPENAI_BASE_URL,
            Self::Anthropic => ANTHROPIC_OPENAI_BASE_URL,
            Self::Custom => "",
        }
    }

    /// What the server can usually do, until a connection test says otherwise.
    pub fn default_caps(self) -> Capabilities {
        let (vision, embeddings) = match self {
            Self::Ollama => (false, true),
            Self::OpenAi | Self::Gemini => (true, true),
            Self::Anthropic => (true, false),
            Self::LmStudio | Self::LlamaServer | Self::Custom => (false, false),
        };
        Capabilities {
            vision,
            embeddings,
            ..Capabilities::default()
        }
    }

    pub fn default_thinking_off(self) -> ThinkingOff {
        match self {
            Self::Ollama => ThinkingOff::ReasoningEffortNone,
            Self::LlamaServer => ThinkingOff::ChatTemplateKwargs,
            _ => ThinkingOff::None,
        }
    }

    /// Whether `temperature` is sent. Anthropic's OpenAI-compatible API answers 400 to
    /// most values on newer models, so it is left out there.
    pub fn sends_temperature(self) -> bool {
        self != Self::Anthropic
    }

    /// `max_tokens` sent when a request sets none. Anthropic is given one explicitly:
    /// its native API requires it, and whether the OpenAI-compatible layer fills a
    /// default is not verified.
    pub fn default_max_tokens(self) -> Option<u32> {
        (self == Self::Anthropic).then_some(ANTHROPIC_DEFAULT_MAX_TOKENS)
    }

    /// Whether the server needs an API key.
    pub fn needs_key(self) -> bool {
        matches!(self, Self::OpenAi | Self::Gemini | Self::Anthropic)
    }

    /// A short note shown under the preset in the settings.
    pub fn note(self, lang: Language) -> Option<&'static str> {
        Some(lang.pick(match self {
            Self::Anthropic => [
                "Anthropic의 OpenAI 호환 API는 시험·비교용이라고 안내됩니다. JSON 형식 지정과 reasoning_effort는 무시되고 임베딩은 없습니다.",
                "Anthropic describes its OpenAI-compatible API as meant for testing and comparison. response_format and reasoning_effort are ignored, and there are no embeddings.",
                "Anthropic は OpenAI 互換 API を試験・比較用と案内しています。JSON 形式の指定と reasoning_effort は無視され、埋め込みはありません。",
                "Anthropic 说明其 OpenAI 兼容 API 用于测试和比较。JSON 格式指定和 reasoning_effort 会被忽略，也没有嵌入。",
                "Anthropic describe su API compatible con OpenAI como destinada a pruebas y comparación. Se ignoran el formato JSON y reasoning_effort, y no hay incrustaciones.",
                "Anthropic beschreibt seine OpenAI-kompatible API als für Tests und Vergleiche gedacht. JSON-Format und reasoning_effort werden ignoriert, und es gibt keine Einbettungen.",
            ],
            Self::Ollama => [
                "Ollama의 OpenAI 호환 API로는 문맥 길이를 바꿀 수 없습니다(Modelfile의 num_ctx). 파일 목록이 길면 잘릴 수 있습니다.",
                "Ollama's OpenAI-compatible API cannot change the context length (num_ctx in the Modelfile). Long file lists may be cut.",
                "Ollama の OpenAI 互換 API では文脈の長さを変えられません（Modelfile の num_ctx）。ファイル一覧が長いと切られることがあります。",
                "Ollama 的 OpenAI 兼容 API 不能改上下文长度（Modelfile 的 num_ctx）。文件列表很长时可能被截断。",
                "La API de Ollama compatible con OpenAI no puede cambiar la longitud del contexto (num_ctx en el Modelfile). Las listas largas de archivos pueden cortarse.",
                "Ollamas OpenAI-kompatible API kann die Kontextlänge nicht ändern (num_ctx in der Modelfile). Lange Dateilisten können abgeschnitten werden.",
            ],
            Self::LlamaServer => [
                "기본 포트는 9931입니다(예전 판은 8080).",
                "The default port is 9931 (8080 in older builds).",
                "既定のポートは 9931 です（古い版は 8080）。",
                "默认端口是 9931（旧版是 8080）。",
                "El puerto predeterminado es 9931 (8080 en versiones antiguas).",
                "Der Standardport ist 9931 (8080 in älteren Fassungen).",
            ],
            _ => return None,
        }))
    }
}

/// One AI server. Its API key is not stored here, only whether the key store has one
/// (service [`crate::secrets::KEYRING_SERVICE`], account = `id`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionProfile {
    pub id: String,
    pub name: String,
    pub preset: ConnectionPreset,
    /// OpenAI-compatible base URL (usually ending in `/v1`).
    pub base_url: String,
    pub model: String,
    pub has_api_key: bool,
    /// The key store may still hold a key the user replaced or cleared, because deleting
    /// it failed. The next load deletes it first and never reads it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub stale_key_in_store: bool,
    pub caps: Capabilities,
    /// Time limit of one request.
    pub timeout_secs: u32,
    pub thinking_off: ThinkingOff,
    /// Features the user agreed to send to this server, each bound to the origin
    /// (scheme, host, port) it was given for (asked before the first request to an external server, can be taken
    /// back in the settings). Entries this version cannot read are dropped, which only
    /// means asking again.
    #[serde(deserialize_with = "deserialize_consent")]
    pub consent: Vec<ConsentGrant>,
}

/// "Yes, send data of `feature` to `origin`." It holds only while the connection still
/// points there: another scheme, host or port asks again.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsentGrant {
    pub feature: AiFeature,
    /// [`crate::ai_connection::url_origin`] of the base URL when the user agreed.
    pub origin: String,
    /// Whether that origin was external then. Consent is only asked for (and only
    /// counts for) external hosts.
    pub external: bool,
    /// [`AiFeature::sent_fields_version`] when the user agreed; 0 for consent saved
    /// before versions existed. Counts only while it matches.
    #[serde(default)]
    pub fields_version: u32,
}

impl ConsentGrant {
    /// Whether this grant lets `feature` data go to `origin` now.
    pub fn counts_for(&self, feature: AiFeature, origin: &str) -> bool {
        self.feature == feature
            && self.external
            && self.origin == origin
            && self.fields_version == feature.sent_fields_version()
    }
}

fn deserialize_consent<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Vec<ConsentGrant>, D::Error> {
    let raw = Vec::<serde_json::Value>::deserialize(d)?;
    Ok(raw
        .into_iter()
        .filter_map(|v| serde_json::from_value(v).ok())
        .collect())
}

/// Default [`ConnectionProfile::timeout_secs`].
pub const DEFAULT_TIMEOUT_SECS: u32 = 60;

impl Default for ConnectionProfile {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            preset: ConnectionPreset::Custom,
            base_url: String::new(),
            model: String::new(),
            has_api_key: false,
            stale_key_in_store: false,
            caps: Capabilities::default(),
            timeout_secs: DEFAULT_TIMEOUT_SECS,
            thinking_off: ThinkingOff::None,
            consent: Vec::new(),
        }
    }
}

impl ConnectionProfile {
    /// A connection with the preset's defaults.
    pub fn from_preset(id: String, preset: ConnectionPreset) -> Self {
        Self {
            id,
            name: preset.label().to_string(),
            preset,
            base_url: preset.default_base_url().to_string(),
            caps: preset.default_caps(),
            thinking_off: preset.default_thinking_off(),
            ..Self::default()
        }
    }

    /// The host requests go to now ([`crate::ai_connection::url_host`]).
    pub fn host(&self) -> String {
        crate::ai_connection::url_host(&self.base_url)
    }

    /// Scheme, host and port requests go to now ([`crate::ai_connection::url_origin`]).
    pub fn origin(&self) -> String {
        crate::ai_connection::url_origin(&self.base_url)
    }

    /// Whether data of `feature` may be sent now: always to a server on this computer,
    /// to an external one only with consent given for its current origin.
    pub fn has_consent(&self, feature: AiFeature) -> bool {
        !self.is_external() || self.consent_given(feature)
    }

    /// Whether the user agreed to send `feature` data to the current (external) origin.
    pub fn consent_given(&self, feature: AiFeature) -> bool {
        let origin = self.origin();
        !origin.is_empty() && self.consent.iter().any(|g| g.counts_for(feature, &origin))
    }

    /// A consent for `feature` and the current origin was given, but for other fields
    /// than are sent now: it no longer counts and the user is asked again. (A grant
    /// for the current fields would make `consent_given` true, so only the version
    /// can differ here.)
    pub fn consent_outdated(&self, feature: AiFeature) -> bool {
        let origin = self.origin();
        !self.consent_given(feature)
            && self
                .consent
                .iter()
                .any(|g| g.feature == feature && g.external && g.origin == origin)
    }

    /// Records consent for `feature` and the current origin (replacing an older one).
    pub fn grant(&mut self, feature: AiFeature) {
        self.revoke(feature);
        self.consent.push(ConsentGrant {
            feature,
            origin: self.origin(),
            external: self.is_external(),
            fields_version: feature.sent_fields_version(),
        });
    }

    pub fn revoke(&mut self, feature: AiFeature) {
        self.consent.retain(|g| g.feature != feature);
    }

    /// Whether requests leave this computer (see [`crate::ai_connection::is_loopback`]).
    pub fn is_external(&self) -> bool {
        !crate::ai_connection::is_loopback(&self.base_url)
    }
}

/// Where one AI feature runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FeatureRoute {
    #[default]
    Off,
    /// The built-in local model.
    Local,
    /// The connection with this id.
    External(String),
}

/// Which connection each AI feature uses. Everything is off by default; only a migrated
/// version 0 config with `local_ai_enabled` gets `classify: Local`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AiRoutes {
    /// Private so that code deciding how to classify must go through
    /// [`Self::effective_classify`], which handles a missing local model.
    classify: FeatureRoute,
    pub vision: FeatureRoute,
    pub script: FeatureRoute,
    pub embed: FeatureRoute,
}

impl AiRoutes {
    /// The classify route to use now: `Local` without a usable local model falls back to
    /// `Off` (rule-based sorting) instead of failing.
    pub fn effective_classify(&self, local_model_available: bool) -> FeatureRoute {
        match &self.classify {
            FeatureRoute::Local if !local_model_available => FeatureRoute::Off,
            other => other.clone(),
        }
    }

    /// The classify route as the user set it, for the settings UI only. To decide how to
    /// classify, use [`Self::effective_classify`].
    pub fn classify_setting(&self) -> &FeatureRoute {
        &self.classify
    }

    pub fn set_classify(&mut self, route: FeatureRoute) {
        self.classify = route;
    }
}

/// Where the API key of the script connection came from, for the notices in the UI.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum KeyStatus {
    #[default]
    NoKey,
    /// In the OS key store.
    Stored,
    /// Read from this environment variable.
    FromEnv(String),
    /// Typed this run, but the key store failed, so it is kept for this run only.
    SessionOnly(String),
    /// `has_api_key` is set but neither the key store nor the environment has the key.
    Missing(String),
    /// A plaintext key from config.json could not be moved to the key store; the user
    /// has not chosen yet what to do (see [`LegacyKeyChoice`]).
    LegacyPending(String),
    /// The user chose to leave the plaintext key in config.json for now.
    LegacyInFile,
    /// A replaced or cleared key could not be deleted from the key store. It is not
    /// used; the next run tries to delete it again.
    StaleKeyNotRemoved(String),
}

/// The two answers to "the plaintext key could not be moved to the key store".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LegacyKeyChoice {
    /// Use the key this run and remove it from config.json (recommended).
    ThisRunOnly,
    /// Leave it in config.json and keep warning.
    Later,
}

/// The URL the previous release's OpenAI-compatible call sent to for `base`. Migration
/// picks base URLs for which [`crate::ai_connection::endpoint_url`] gives the same URL.
pub fn chat_completions_url(base: &str) -> String {
    let base = base.trim().trim_end_matches('/');
    if base.ends_with("/chat/completions") {
        base.to_string()
    } else if base.ends_with("/v1") {
        format!("{base}/chat/completions")
    } else {
        format!("{base}/v1/chat/completions")
    }
}

/// Base URL for an OpenAI-compatible endpoint: `/chat/completions` is cut off and the
/// result ends in `/v1`, unless that would change the URL requests go to; then the
/// endpoint is kept as it is.
pub fn openai_compatible_base_url(endpoint: &str) -> String {
    let endpoint = endpoint.trim().trim_end_matches('/');
    let stripped = endpoint
        .strip_suffix("/chat/completions")
        .unwrap_or(endpoint)
        .trim_end_matches('/');
    let candidate = if stripped.ends_with("/v1") {
        stripped.to_string()
    } else {
        format!("{stripped}/v1")
    };
    if chat_completions_url(&candidate) == chat_completions_url(endpoint) {
        candidate
    } else {
        endpoint.to_string()
    }
}

/// The connection preset and base URL for a version 0 provider and endpoint, or `None`
/// for the built-in rule template, which needs no connection.
pub fn legacy_connection_target(
    provider: &LargeAiProviderType,
    endpoint: &str,
) -> Option<(ConnectionPreset, String)> {
    let endpoint = endpoint.trim().trim_end_matches('/');
    match provider {
        LargeAiProviderType::BuiltInSmartSynthesizer => None,
        LargeAiProviderType::LocalOllama => {
            let base = if endpoint.ends_with("/v1") {
                endpoint.to_string()
            } else {
                format!("{endpoint}/v1")
            };
            Some((ConnectionPreset::Ollama, base))
        }
        LargeAiProviderType::LocalOpenAiCompatible => Some((
            ConnectionPreset::Custom,
            openai_compatible_base_url(endpoint),
        )),
        // The old default endpoint is kept: requests went there before, and switching
        // it to api.openai.com would send prompts to a cloud server unasked.
        LargeAiProviderType::OpenAiApi => Some((
            ConnectionPreset::OpenAi,
            openai_compatible_base_url(endpoint),
        )),
        LargeAiProviderType::AnthropicApi => Some((
            ConnectionPreset::Anthropic,
            ANTHROPIC_OPENAI_BASE_URL.to_string(),
        )),
        LargeAiProviderType::GeminiApi => {
            Some((ConnectionPreset::Gemini, GEMINI_OPENAI_BASE_URL.to_string()))
        }
    }
}

fn serialize_exposed<S: serde::Serializer>(
    key: &Option<SecretString>,
    s: S,
) -> Result<S::Ok, S::Error> {
    match key {
        Some(k) => s.serialize_str(k.expose()),
        None => s.serialize_none(),
    }
}

/// Which date “resolve for me” compares when two files conflict.
///
/// [`Self::Modified`] is the default. A created date can change when a file is
/// copied, and some file systems do not report one. A settings file with no
/// `conflict_auto_criterion` field loads as [`Self::Modified`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ConflictCriterion {
    /// The file with the newer modified time.
    #[default]
    Modified,
    /// The file with the newer created time.
    Created,
}

/// AI settings. Missing fields take their defaults, so the rest of `config.json` stays
/// loadable when fields are added; removed fields (`needle3_mode`, `needle3_weights_path`)
/// are ignored. Deserialized through [`AiConfigWire`] so the old `needle3_*` names and the
/// new `local_ai_*` names can both be present (the new name wins).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(from = "AiConfigWire")]
pub struct AiConfig {
    pub local_ai_enabled: bool,
    pub local_ai_confidence_threshold: f32,
    pub local_ai_auto_conflict_check: bool,
    /// See [`ConflictCriterion`]. Missing in files saved before it existed.
    pub conflict_auto_criterion: ConflictCriterion,

    pub large_ai_enabled: bool,
    /// The script connection (`routes.script`) seen as the old single-provider fields, so
    /// the existing call code and settings UI work unchanged. Read from version 0 files;
    /// in later files they are ignored on load (the connections are the source) but
    /// still written for one version, so going back to the previous release keeps the
    /// provider settings. They are filled from the script connection when saving
    /// ([`Self::sync_legacy_view`]). TODO(next release): stop writing them.
    pub large_ai_provider: LargeAiProviderType,
    pub endpoint_url: String,
    pub model_name: String,
    pub require_script_review: bool,
    pub block_outside_workspace: bool,
    /// The AI writes scripts and approved scripts may run (experimental). Off unless
    /// the user turns it on, also for files written before it existed; off, it writes
    /// JSON action plans the app runs itself ([`crate::action_plan`]).
    pub script_execution_experimental: bool,
    pub temperature: f32,

    pub config_version: u32,
    pub connections: Vec<ConnectionProfile>,
    pub routes: AiRoutes,
    /// A plaintext key still in config.json. It is written back until it is moved to the
    /// key store or the user picks [`LegacyKeyChoice::ThisRunOnly`], so it is never lost
    /// without the user's say.
    #[serde(
        rename = "api_key",
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_exposed"
    )]
    pub legacy_key_in_file: Option<SecretString>,
    /// A leftover key of a rule-template config was moved to the key store under
    /// [`LEGACY_CONNECTION_ID`]; the first connection created later takes it over.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub legacy_key_parked: bool,
    /// The origin (scheme, host, port) of the provider the version 0 key was for (set
    /// by the migration). A
    /// plaintext key is moved only to the migrated connection while it still points
    /// there ([`Self::legacy_key_owner`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legacy_key_origin: Option<String>,
    /// The connection the user gave the parked key to ([`AppConfig::adopt_parked_key`]).
    /// The parked entry is deleted only after that connection's key is in the key store
    /// and config.json is saved, so a crash or a failed save before then loses nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parked_key_adopted_by: Option<String>,
    /// API keys by connection id, from the key store or the environment. Never written
    /// to config.json. A key parked under [`LEGACY_CONNECTION_ID`] may have no connection.
    #[serde(skip)]
    pub keys: BTreeMap<String, KeySlot>,
    /// A connection just added while a parked key exists: the settings ask whether to
    /// use the key for it.
    #[serde(skip)]
    pub parked_key_offer: Option<String>,
    #[serde(skip)]
    pub parked_key_declined: bool,
    /// The parked key could not be read at start (key store error, not "no entry").
    /// A pending adoption is then kept for the next start.
    #[serde(skip)]
    pub parked_key_unreadable: bool,
    /// The model chosen for image understanding and script generation, keyed by
    /// the role alias (`vision`, `script`). Classification is the image toggle
    /// ([`Self::classify_see_images`]). A leftover `classify` key is ignored on
    /// read. Nothing migrates it: delete clears that role, and a save that
    /// writes this map may leave the key out. Meaning search and question
    /// reading stay on the search settings. Missing in files saved before this
    /// existed.
    #[serde(default)]
    pub active_models: BTreeMap<String, String>,
    /// Whether classification also looks at images. `None` in a file that never
    /// had the toggle: on when d1's image part is installed, so a setup that
    /// already classified with images keeps doing so.
    #[serde(default)]
    pub classify_see_images: Option<bool>,
}

/// The API key of one connection while the app runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeySlot {
    pub key: SecretString,
    /// The key as last stored (or loaded), to tell whether the UI changed it.
    pub snapshot: SecretString,
    pub status: KeyStatus,
}

impl KeySlot {
    fn loaded(key: SecretString, status: KeyStatus) -> Self {
        Self {
            key: key.clone(),
            snapshot: key,
            status,
        }
    }
}

/// On-disk shape of [`AiConfig`]. A serde `alias` would reject a file that has both the
/// old and the new name ("duplicate field"), which made `AppConfig::load` fall back to
/// defaults; separate optional fields accept both.
#[derive(Deserialize)]
#[serde(default)]
struct AiConfigWire {
    local_ai_enabled: Option<bool>,
    needle3_enabled: Option<bool>,
    local_ai_confidence_threshold: Option<f32>,
    needle3_confidence_threshold: Option<f32>,
    local_ai_auto_conflict_check: Option<bool>,
    needle3_auto_conflict_check: Option<bool>,
    /// Absent in files saved before the criterion existed.
    conflict_auto_criterion: Option<ConflictCriterion>,

    large_ai_enabled: bool,
    large_ai_provider: LargeAiProviderType,
    endpoint_url: String,
    api_key: String,
    model_name: String,
    require_script_review: bool,
    block_outside_workspace: bool,
    script_execution_experimental: bool,
    temperature: f32,

    /// Missing in version 0 files, so it defaults to 0 there.
    config_version: u32,
    connections: Vec<ConnectionProfile>,
    routes: AiRoutes,
    legacy_key_parked: bool,
    legacy_key_origin: Option<String>,
    parked_key_adopted_by: Option<String>,
    #[serde(default)]
    active_models: BTreeMap<String, String>,
    #[serde(default)]
    classify_see_images: Option<bool>,
}

impl Default for AiConfigWire {
    fn default() -> Self {
        let d = AiConfig::default();
        Self {
            local_ai_enabled: None,
            needle3_enabled: None,
            local_ai_confidence_threshold: None,
            needle3_confidence_threshold: None,
            local_ai_auto_conflict_check: None,
            needle3_auto_conflict_check: None,
            conflict_auto_criterion: None,
            large_ai_enabled: d.large_ai_enabled,
            large_ai_provider: d.large_ai_provider,
            endpoint_url: d.endpoint_url,
            api_key: String::new(),
            model_name: d.model_name.clone(),
            require_script_review: d.require_script_review,
            block_outside_workspace: d.block_outside_workspace,
            script_execution_experimental: false,
            temperature: d.temperature,
            config_version: 0,
            connections: Vec::new(),
            routes: AiRoutes::default(),
            legacy_key_parked: false,
            legacy_key_origin: None,
            parked_key_adopted_by: None,
            active_models: BTreeMap::new(),
            classify_see_images: None,
        }
    }
}

impl From<AiConfigWire> for AiConfig {
    fn from(w: AiConfigWire) -> Self {
        let d = AiConfig::default();
        Self {
            local_ai_enabled: w
                .local_ai_enabled
                .or(w.needle3_enabled)
                .unwrap_or(d.local_ai_enabled),
            local_ai_confidence_threshold: w
                .local_ai_confidence_threshold
                .or(w.needle3_confidence_threshold)
                .unwrap_or(d.local_ai_confidence_threshold),
            local_ai_auto_conflict_check: w
                .local_ai_auto_conflict_check
                .or(w.needle3_auto_conflict_check)
                .unwrap_or(d.local_ai_auto_conflict_check),
            conflict_auto_criterion: w
                .conflict_auto_criterion
                .unwrap_or(d.conflict_auto_criterion),
            large_ai_enabled: w.large_ai_enabled,
            large_ai_provider: w.large_ai_provider,
            endpoint_url: w.endpoint_url,
            legacy_key_in_file: (!w.api_key.trim().is_empty())
                .then(|| SecretString::from(w.api_key.clone())),
            model_name: w.model_name,
            require_script_review: w.require_script_review,
            block_outside_workspace: w.block_outside_workspace,
            script_execution_experimental: w.script_execution_experimental,
            temperature: w.temperature,
            config_version: w.config_version,
            connections: w.connections,
            routes: w.routes,
            legacy_key_parked: w.legacy_key_parked,
            legacy_key_origin: w.legacy_key_origin,
            parked_key_adopted_by: w.parked_key_adopted_by,
            keys: BTreeMap::new(),
            parked_key_offer: None,
            parked_key_declined: false,
            parked_key_unreadable: false,
            active_models: w.active_models,
            classify_see_images: w.classify_see_images,
        }
    }
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            local_ai_enabled: true,
            local_ai_confidence_threshold: 0.65,
            local_ai_auto_conflict_check: true,
            conflict_auto_criterion: ConflictCriterion::Modified,
            large_ai_enabled: true,
            large_ai_provider: LargeAiProviderType::BuiltInSmartSynthesizer,
            endpoint_url: OLD_DEFAULT_ENDPOINT.to_string(),
            model_name: "qwen2.5-coder:7b".to_string(),
            require_script_review: true,
            block_outside_workspace: true,
            script_execution_experimental: false,
            temperature: 0.2,
            config_version: AI_CONFIG_VERSION,
            connections: Vec::new(),
            // New users start with every AI feature off (plan 3.7.4).
            routes: AiRoutes::default(),
            legacy_key_in_file: None,
            legacy_key_parked: false,
            legacy_key_origin: None,
            parked_key_adopted_by: None,
            keys: BTreeMap::new(),
            parked_key_offer: None,
            parked_key_declined: false,
            parked_key_unreadable: false,
            active_models: BTreeMap::new(),
            classify_see_images: None,
        }
    }
}

impl AiConfig {
    /// The connection `routes.script` points at.
    pub fn script_connection(&self) -> Option<&ConnectionProfile> {
        match &self.routes.script {
            FeatureRoute::External(id) => self.connections.iter().find(|c| &c.id == id),
            _ => None,
        }
    }

    /// Where the script connection's key is kept: its id, or [`LEGACY_CONNECTION_ID`] for
    /// a key parked there while no connection uses it.
    pub fn script_key_id(&self) -> String {
        self.script_connection()
            .map(|c| c.id.clone())
            .unwrap_or_else(|| LEGACY_CONNECTION_ID.to_string())
    }

    /// The API key of connection `id` (empty if none).
    pub fn key(&self, id: &str) -> SecretString {
        self.keys.get(id).map(|s| s.key.clone()).unwrap_or_default()
    }

    /// The API key of connection `id`, for editing. Saving stores a changed key.
    pub fn key_mut(&mut self, id: &str) -> &mut SecretString {
        &mut self.keys.entry(id.to_string()).or_default().key
    }

    /// Where the key of connection `id` came from.
    pub fn key_status(&self, id: &str) -> &KeyStatus {
        static NO_KEY: KeyStatus = KeyStatus::NoKey;
        self.keys.get(id).map(|s| &s.status).unwrap_or(&NO_KEY)
    }

    /// [`Self::key`] of the script connection.
    pub fn script_key(&self) -> SecretString {
        self.key(&self.script_key_id())
    }

    /// [`Self::key_mut`] of the script connection.
    pub fn script_key_mut(&mut self) -> &mut SecretString {
        let id = self.script_key_id();
        self.key_mut(&id)
    }

    /// [`Self::key_status`] of the script connection.
    pub fn script_key_status(&self) -> &KeyStatus {
        self.key_status(&self.script_key_id())
    }

    fn slot_mut(&mut self, id: &str) -> &mut KeySlot {
        self.keys.entry(id.to_string()).or_default()
    }

    /// Moves version 0 settings into `connections` and `routes` (once; returns whether
    /// anything changed). Running it again, or on a config that already has
    /// connections, adds nothing. The key itself is handled by
    /// [`AppConfig::load_with_key_store`].
    pub fn migrate_legacy(&mut self) -> bool {
        if self.config_version >= AI_CONFIG_VERSION {
            return false;
        }
        if self.connections.is_empty() {
            let target = legacy_connection_target(&self.large_ai_provider, &self.endpoint_url);
            self.routes.script = match target {
                Some((preset, base_url)) => {
                    self.legacy_key_origin = Some(crate::ai_connection::url_origin(&base_url));
                    // No consent is carried over: an external server is asked once, on
                    // the first request (a server on this computer needs none).
                    self.connections.push(ConnectionProfile {
                        base_url,
                        model: self.model_name.clone(),
                        ..ConnectionProfile::from_preset(LEGACY_CONNECTION_ID.to_string(), preset)
                    });
                    FeatureRoute::External(LEGACY_CONNECTION_ID.to_string())
                }
                None => FeatureRoute::Off,
            };
            self.routes.classify = if self.local_ai_enabled {
                FeatureRoute::Local
            } else {
                FeatureRoute::Off
            };
        }
        self.config_version = AI_CONFIG_VERSION;
        true
    }

    /// Fills the old single-provider fields from the script connection.
    pub fn sync_legacy_view(&mut self) {
        let Some(c) = self.script_connection().cloned() else {
            self.large_ai_provider = LargeAiProviderType::BuiltInSmartSynthesizer;
            return;
        };
        self.large_ai_provider = match c.preset {
            ConnectionPreset::Ollama => LargeAiProviderType::LocalOllama,
            ConnectionPreset::OpenAi => LargeAiProviderType::OpenAiApi,
            ConnectionPreset::Gemini => LargeAiProviderType::GeminiApi,
            ConnectionPreset::Anthropic => LargeAiProviderType::AnthropicApi,
            ConnectionPreset::LmStudio
            | ConnectionPreset::LlamaServer
            | ConnectionPreset::Custom => LargeAiProviderType::LocalOpenAiCompatible,
        };
        self.endpoint_url = match c.preset {
            // The Ollama call goes to `<endpoint>/api/generate`, without `/v1`.
            ConnectionPreset::Ollama => {
                let base = c.base_url.trim_end_matches('/');
                base.strip_suffix("/v1").unwrap_or(base).to_string()
            }
            _ => c.base_url.clone(),
        };
        self.model_name = c.model.clone();
    }

    /// Adds a connection with the preset's defaults and returns its id. A key parked
    /// under [`LEGACY_CONNECTION_ID`] is never taken over silently: its provider is not
    /// known, so [`Self::parked_key_offer`] asks the user (see
    /// [`AppConfig::adopt_parked_key`]).
    pub fn add_connection(&mut self, preset: ConnectionPreset) -> String {
        self.config_version = self.config_version.max(AI_CONFIG_VERSION);
        let id = new_connection_id();
        if self.has_parked_key() && !self.parked_key_declined {
            self.parked_key_offer = Some(id.clone());
        }
        let mut c = ConnectionProfile::from_preset(id.clone(), preset);
        // Same name twice: number it.
        let same = self
            .connections
            .iter()
            .filter(|o| o.preset == preset)
            .count();
        if same > 0 {
            c.name = format!("{} {}", c.name, same + 1);
        }
        self.connections.push(c);
        id
    }

    pub fn connection(&self, id: &str) -> Option<&ConnectionProfile> {
        self.connections.iter().find(|c| c.id == id)
    }

    pub fn connection_mut(&mut self, id: &str) -> Option<&mut ConnectionProfile> {
        self.connections.iter_mut().find(|c| c.id == id)
    }

    /// The route of `feature`, as set.
    pub fn route(&self, feature: AiFeature) -> &FeatureRoute {
        match feature {
            AiFeature::Classify => self.routes.classify_setting(),
            AiFeature::Vision => &self.routes.vision,
            AiFeature::Script => &self.routes.script,
            AiFeature::Embed => &self.routes.embed,
        }
    }

    pub fn set_route(&mut self, feature: AiFeature, route: FeatureRoute) {
        match feature {
            AiFeature::Classify => self.routes.set_classify(route),
            AiFeature::Vision => self.routes.vision = route,
            AiFeature::Script => self.routes.script = route,
            AiFeature::Embed => self.routes.embed = route,
        }
    }

    /// Records that the user agreed to send `feature` data to connection `id` at
    /// `origin`, the origin shown when they were asked. If the address moved to another
    /// scheme, host or port since, nothing is recorded and `false` is returned (ask
    /// again).
    pub fn grant_consent(&mut self, id: &str, feature: AiFeature, origin: &str) -> bool {
        match self.connection_mut(id) {
            Some(c) if c.origin() == origin && !origin.is_empty() => {
                c.grant(feature);
                true
            }
            _ => false,
        }
    }

    pub fn revoke_consent(&mut self, id: &str, feature: AiFeature) {
        if let Some(c) = self.connection_mut(id) {
            c.revoke(feature);
        }
    }

    /// The connection a plaintext key from the old settings belongs to: the migrated
    /// connection, and only while it still points at the provider the key was for (same
    /// scheme, host and port as [`Self::legacy_key_origin`]). Never another connection.
    /// Without a recorded origin (a development build's file) the provider is unknown,
    /// so no connection gets it: the old provider fields cannot tell, because they are
    /// rewritten from the script connection ([`Self::sync_legacy_view`]).
    pub fn legacy_key_owner(&self) -> Option<&ConnectionProfile> {
        let c = self.connection(LEGACY_CONNECTION_ID)?;
        let origin = self.legacy_key_origin.as_deref()?;
        (!origin.is_empty() && c.origin() == origin).then_some(c)
    }

    /// Whether a key from the old settings is parked under [`LEGACY_CONNECTION_ID`]
    /// with no connection using it (or about to: [`Self::parked_key_adopted_by`]).
    pub fn has_parked_key(&self) -> bool {
        self.legacy_key_parked
            && self.parked_key_adopted_by.is_none()
            && !self.key(LEGACY_CONNECTION_ID).is_empty()
            && self.connection(LEGACY_CONNECTION_ID).is_none()
    }

    /// Drops [`Self::parked_key_offer`] once the offered connection has a key of its
    /// own (typed or saved), so the question goes away and that key is never replaced.
    pub fn drop_offer_for_keyed_connection(&mut self) {
        if let Some(id) = &self.parked_key_offer {
            let key = self.key(id);
            if !key.is_empty() && key != self.key(LEGACY_CONNECTION_ID) {
                self.parked_key_offer = None;
            }
        }
    }

    /// The user said no to [`Self::parked_key_offer`]: do not ask again this run.
    pub fn decline_parked_key(&mut self) {
        self.parked_key_offer = None;
        self.parked_key_declined = true;
    }

    /// What a worker thread needs to call connection `id`.
    pub fn connection_target(&self, id: &str) -> Option<ConnectionTarget> {
        let c = self.connection(id)?;
        Some(ConnectionTarget {
            id: c.id.clone(),
            name: c.name.clone(),
            base_url: c.base_url.clone(),
            model: c.model.clone(),
            key: self.key(id),
            timeout: std::time::Duration::from_secs(u64::from(c.timeout_secs.max(1))),
            thinking_off: c.thinking_off,
            temperature: c.preset.sends_temperature().then_some(self.temperature),
            max_tokens: c.preset.default_max_tokens(),
            caps: c.caps.clone(),
        })
    }

    /// Whether the "plaintext key could not be moved" choice is waiting for the user.
    pub fn needs_legacy_key_decision(&self) -> bool {
        self.keys
            .values()
            .any(|s| matches!(s.status, KeyStatus::LegacyPending(_)))
    }

    /// Applies the user's answer to the "plaintext key could not be moved" question. Save
    /// afterwards to update config.json.
    pub fn resolve_legacy_key(&mut self, choice: LegacyKeyChoice) {
        let id = LEGACY_CONNECTION_ID.to_string();
        match choice {
            LegacyKeyChoice::ThisRunOnly => {
                self.legacy_key_in_file = None;
                self.slot_mut(&id).status = KeyStatus::SessionOnly(
                    "the key store was unavailable when the key was moved".to_string(),
                );
            }
            LegacyKeyChoice::Later => self.slot_mut(&id).status = KeyStatus::LegacyInFile,
        }
    }

    /// Removes a connection and its key-store entry. Features routed to it are turned
    /// off. The connection is removed even if the key store fails; the error is
    /// returned so the caller can tell the user.
    pub fn remove_connection(
        &mut self,
        id: &str,
        store: &dyn KeyStore,
    ) -> Result<(), KeyStoreError> {
        let result = store.delete(id);
        self.connections.retain(|c| c.id != id);
        self.keys.remove(id);
        let off = FeatureRoute::External(id.to_string());
        for route in [
            &mut self.routes.classify,
            &mut self.routes.vision,
            &mut self.routes.script,
            &mut self.routes.embed,
        ] {
            if *route == off {
                *route = FeatureRoute::Off;
            }
        }
        result
    }

    /// Warnings about API keys for the settings panel and status bar, if any. With more
    /// than one connection each warning names its connection.
    pub fn key_notice(&self, lang: Language) -> Option<String> {
        let mut notices: Vec<String> = self
            .keys
            .iter()
            .filter_map(|(id, slot)| {
                let text = Self::slot_notice(id, &slot.status, lang)?;
                let name = self.connections.iter().find(|c| &c.id == id);
                Some(match name {
                    Some(c) if self.connections.len() > 1 => format!("[{}] {}", c.name, text),
                    _ => text,
                })
            })
            .collect();
        if self.legacy_key_in_file.is_some()
            && self.connection(LEGACY_CONNECTION_ID).is_some()
            && self.legacy_key_owner().is_none()
        {
            notices.push(
                lang.pick([
                    "이전 설정의 API 키가 config.json에 남아 있습니다. 이전 연결의 주소가 바뀌어 어느 연결에도 쓰지 않습니다.",
                    "An API key from the old settings is still in config.json. The old connection's address changed, so no connection uses it.",
                    "以前の設定の API キーが config.json に残っています。以前の接続のアドレスが変わり、どの接続でも使いません。",
                    "旧设置里的 API 密钥仍留在 config.json 中。旧连接的地址已改变，因此没有任何连接使用它。",
                    "Una clave de API de la configuración antigua sigue en config.json. La dirección de la conexión antigua cambió, así que ninguna conexión la usa.",
                    "Ein API-Schlüssel aus den alten Einstellungen steht noch in config.json. Die Adresse der alten Verbindung hat sich geändert, daher benutzt sie keine Verbindung.",
                ])
                .to_string(),
            );
        }
        (!notices.is_empty()).then(|| notices.join("  ·  "))
    }

    /// The key notice of connection `id` alone.
    pub fn key_notice_for(&self, id: &str, lang: Language) -> Option<String> {
        Self::slot_notice(id, self.key_status(id), lang)
    }

    fn slot_notice(id: &str, status: &KeyStatus, lang: Language) -> Option<String> {
        let env = env_var_name(id);
        Some(match status {
            KeyStatus::NoKey | KeyStatus::Stored => return None,
            KeyStatus::FromEnv(var) => crate::config::fill(lang, [
                    "API 키를 환경 변수 {}에서 읽었습니다.",
                    "The API key was read from the environment variable {}.",
                    "API キーを環境変数 {} から読みました。",
                    "已从环境变量 {} 读取 API 密钥。",
                    "La clave de API se leyó de la variable de entorno {}.",
                    "Der API-Schlüssel wurde aus der Umgebungsvariable {} gelesen.",
                ], &[&var]),
            KeyStatus::SessionOnly(why) => crate::config::fill(lang, [
                    "⚠ 키 저장소를 쓸 수 없어 키를 저장하지 않았습니다. 이번 실행에서만 씁니다. ({})",
                    "⚠ The key store is unavailable, so the key was not saved. It is used for this run only. ({})",
                    "⚠ キー保管庫が使えないため、キーは保存していません。この実行だけで使います。({})",
                    "⚠ 密钥库不可用，因此没有保存密钥。仅本次运行使用。({})",
                    "⚠ El almacén de claves no está disponible, así que la clave no se guardó. Se usa solo en esta ejecución. ({})",
                    "⚠ Der Schlüsselspeicher ist nicht verfügbar, daher wurde der Schlüssel nicht gespeichert. Er gilt nur für diesen Start. ({})",
                ], &[&why]),
            KeyStatus::Missing(why) => crate::config::fill(lang, [
                    "⚠ 저장된 API 키를 찾지 못했습니다. 키를 다시 입력하거나 환경 변수 {}를 설정하세요. ({})",
                    "⚠ The saved API key was not found. Enter it again or set the environment variable {}. ({})",
                    "⚠ 保存した API キーが見つかりません。キーを入れ直すか、環境変数 {} を設定してください。({})",
                    "⚠ 找不到已保存的 API 密钥。请重新输入，或设置环境变量 {}。({})",
                    "⚠ No se encontró la clave de API guardada. Introdúzcala de nuevo o defina la variable de entorno {}. ({})",
                    "⚠ Der gespeicherte API-Schlüssel wurde nicht gefunden. Geben Sie ihn erneut ein oder setzen Sie die Umgebungsvariable {}. ({})",
                ], &[&env, &why]),
            KeyStatus::LegacyPending(why) => crate::config::fill(lang, [
                    "⚠ config.json에 평문 API 키가 남아 있습니다. 키 저장소로 옮기지 못했습니다. ({})",
                    "⚠ config.json still holds a plaintext API key; it could not be moved to the key store. ({})",
                    "⚠ config.json に平文の API キーが残っています。キー保管庫へ移せませんでした。({})",
                    "⚠ config.json 里仍有明文 API 密钥，没能移到密钥库。({})",
                    "⚠ config.json aún tiene una clave de API en texto plano; no se pudo mover al almacén de claves. ({})",
                    "⚠ config.json enthält noch einen API-Schlüssel im Klartext; er konnte nicht in den Schlüsselspeicher verschoben werden. ({})",
                ], &[&why]),
            KeyStatus::StaleKeyNotRemoved(why) => crate::config::fill(lang, [
                    "⚠ 바꾸거나 지운 이전 API 키를 키 저장소에서 지우지 못했습니다. 그 키는 쓰지 않고 다음 실행 때 다시 지웁니다. ({})",
                    "⚠ The previous API key could not be deleted from the key store. It is not used, and the next run deletes it again. ({})",
                    "⚠ 変更または削除した以前の API キーをキー保管庫から消せませんでした。そのキーは使わず、次の実行でまた消します。({})",
                    "⚠ 未能从密钥库删除已更换或删除的旧 API 密钥。不会使用它，下次运行会再删一次。({})",
                    "⚠ No se pudo borrar del almacén la clave de API anterior, ya cambiada o quitada. No se usa, y la próxima ejecución vuelve a borrarla. ({})",
                    "⚠ Der frühere API-Schlüssel konnte nicht aus dem Schlüsselspeicher gelöscht werden. Er wird nicht benutzt, und der nächste Start löscht ihn erneut. ({})",
                ], &[&why]),
            KeyStatus::LegacyInFile => lang
                .pick([
                    "⚠ config.json에 평문 API 키가 남아 있습니다. 다음 실행 때 키 저장소로 다시 옮겨 봅니다.",
                    "⚠ config.json still holds a plaintext API key. The next run tries to move it to the key store again.",
                    "⚠ config.json に平文の API キーが残っています。次の実行でキー保管庫へもう一度移します。",
                    "⚠ config.json 里仍有明文 API 密钥。下次运行会再尝试移到密钥库。",
                    "⚠ config.json aún tiene una clave de API en texto plano. La próxima ejecución intenta moverla otra vez al almacén de claves.",
                    "⚠ config.json enthält noch einen API-Schlüssel im Klartext. Der nächste Start versucht erneut, ihn in den Schlüsselspeicher zu verschieben.",
                ])
                .to_string(),
        })
    }
}

/// A new connection id: `conn-` and 12 hex digits.
fn new_connection_id() -> String {
    use sha2::{Digest, Sha256};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let seed = format!(
        "{}-{}-{}",
        nanos,
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let digest = Sha256::digest(seed.as_bytes());
    format!("conn-{}", &hex::encode(digest)[..12])
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub language: Language,
    pub theme: ThemeColors,
    /// Whether `theme` is the built-in light or dark theme matching the operating
    /// system's setting, switched when the system's setting changes. New installs
    /// follow the system; any theme the user picks turns this off. Missing in files
    /// saved before it existed: off, so the theme saved there stays.
    #[serde(default)]
    pub theme_follows_system: bool,
    pub custom_themes: Vec<ThemeColors>,
    pub layout: LayoutConfig,
    pub menubar: MenuBarConfig,
    pub ai: AiConfig,
    /// Search in the open folder: the meaning-search models and the one picked.
    pub search: crate::search::models::SearchConfig,
    pub bookmarks: Vec<PathBuf>,
    /// A font file the user picked to draw the app with instead of the embedded
    /// Pretendard (see [`crate::fonts`]). Unset: Pretendard.
    pub ui_font: Option<PathBuf>,
    /// Set by [`Self::load_from`] when the file at this path could not be read or parsed
    /// and could not be backed up either. [`Self::save_to`] then refuses to write that
    /// path, so the user's only copy of their settings is never replaced by defaults.
    #[serde(skip)]
    pub save_blocked_for: Option<PathBuf>,
    /// Where API keys are kept. [`Self::load`] uses the OS key store; every other
    /// constructor uses no store, so tests never touch the real one.
    #[serde(skip)]
    pub key_store: KeyStoreHandle,
    /// Set on load when an in-place save (see [`write_file_atomically`]) left its safety
    /// backup behind: that save was interrupted or could not be rolled back, and the
    /// backup holds the contents from before it.
    #[serde(skip)]
    pub in_place_backup_left: Option<PathBuf>,
    /// The app's data folder ([`data_dir`]) for files that live outside config.json:
    /// in-place save backups (`recovery/`). [`Self::load`] sets the real one; other
    /// constructors leave it empty, so tests never touch the real folder.
    #[serde(skip)]
    pub data_dir: Option<PathBuf>,
    /// Set when the pending-delete list could not be read; the broken file was moved
    /// here (or could not be moved and is this path).
    #[serde(skip)]
    pub pending_deletes_corrupt: Option<PathBuf>,
    /// Set when the notice queue's exit file could not be parsed. The broken
    /// file was moved here. Nothing in it was shown, and no file was moved.
    #[serde(skip)]
    pub notices_corrupt: Option<PathBuf>,
    /// Set when the notice file exists but could not be read. The file is
    /// left in place. New important notices from that session, if they could
    /// be saved at all, are in the `.held` file beside it.
    #[serde(skip)]
    pub notices_unreadable: Option<PathBuf>,
    /// The `.held` file contributed notices when the primary file could not
    /// be read.
    #[serde(skip)]
    pub notices_held_restored: bool,
}

/// Timestamped backups (`config.json.<secs>.bak`) kept next to the config. The first
/// backup, `config.json.bak`, is always kept, so at most this many plus one exist.
pub const MAX_TIMESTAMPED_CONFIG_BACKUPS: usize = 4;

impl Default for AppConfig {
    fn default() -> Self {
        let mut bookmarks = Vec::new();
        if let Some(home) = dirs::home_dir() {
            bookmarks.push(home);
        }
        if let Some(desktop) = dirs::desktop_dir() {
            bookmarks.push(desktop);
        }
        if let Some(docs) = dirs::document_dir() {
            bookmarks.push(docs);
        }
        if let Some(dl) = dirs::download_dir() {
            bookmarks.push(dl);
        }
        Self {
            language: Language::Korean,
            theme: ThemeColors::default_light(),
            theme_follows_system: true,
            custom_themes: Vec::new(),
            layout: LayoutConfig::default(),
            menubar: MenuBarConfig::default(),
            ai: AiConfig::default(),
            search: crate::search::models::SearchConfig::default(),
            bookmarks,
            ui_font: None,
            save_blocked_for: None,
            key_store: KeyStoreHandle::default(),
            in_place_backup_left: None,
            data_dir: None,
            pending_deletes_corrupt: None,
            notices_corrupt: None,
            notices_unreadable: None,
            notices_held_restored: false,
        }
    }
}

impl AppConfig {
    /// Where the settings are kept. Tests get a folder of their own per thread, so no
    /// test reads or writes the user's settings.
    pub fn config_file_path() -> PathBuf {
        #[cfg(test)]
        {
            test_config_dir().join("config.json")
        }
        #[cfg(not(test))]
        {
            Self::user_config_file_path()
        }
    }

    fn user_config_file_path() -> PathBuf {
        if let Some(proj_dirs) = dirs::config_dir() {
            proj_dirs.join("ai-file-manager").join("config.json")
        } else {
            PathBuf::from(".ai_fm_config.json")
        }
    }

    pub fn load() -> Self {
        Self::load_with(
            &Self::config_file_path(),
            KeyStoreHandle::new(crate::secrets::OsKeyStore::new()),
            data_dir(),
        )
    }

    /// [`Self::load_with`] without a data folder.
    pub fn load_with_key_store(path: &Path, store: KeyStoreHandle) -> Self {
        Self::load_with(path, store, None)
    }

    /// [`Self::load_from`], then API keys:
    ///
    /// - A plaintext key from config.json goes into `store`. If that works the file is
    ///   saved again without it; if not, the key is kept in the file and the user is
    ///   asked (see [`AiConfig::needs_legacy_key_decision`]).
    /// - Otherwise the script connection's key is read from `store`, then from the
    ///   environment variable `AIFM_API_KEY_<ID>`.
    ///
    /// A version 0 file is first copied to `config.json.v0.bak` with the key blanked.
    ///
    /// `data_dir` is the app's data folder (see [`Self::data_dir`]). Leftover temporary
    /// files of in-place saves in its `recovery/` folder are removed here.
    pub fn load_with(path: &Path, store: KeyStoreHandle, data_dir: Option<PathBuf>) -> Self {
        let (mut cfg, migrated) = Self::read_and_migrate(path);
        cfg.key_store = store;
        cfg.data_dir = data_dir;
        if migrated {
            Self::backup_before_migration(path);
        }
        if let Some(dir) = cfg.recovery_dir() {
            remove_stale_temp_files_in(&dir, INPLACE_TEMP_PREFIX, STALE_TEMP_AGE);
            cfg.in_place_backup_left = in_place_backup_left(path, &dir);
        }
        let key_moved = cfg.attach_api_keys();
        let adopted = cfg.finish_parked_key_adoption();
        if (migrated || key_moved || adopted) && cfg.save_blocked_for.is_none() {
            let _ = cfg.save_to(path);
        }
        cfg
    }

    /// Fills `ai.keys` from the key store or the environment. Returns whether
    /// config.json should be rewritten (a plaintext key was moved, or a stale-key marker
    /// was cleared).
    ///
    /// Ids in the pending-delete list ([`Self::pending_deletes_path`]) are treated like
    /// connections with a stale-key marker: deleted first and never read. The list
    /// survives an older version rewriting config.json without the markers.
    fn attach_api_keys(&mut self) -> bool {
        self.ai.keys.clear();
        let mut rewrite = false;
        let mut pending = self.read_pending_deletes();
        let before = pending.clone();
        pending.retain(|id| {
            if let Some(c) = self.ai.connections.iter_mut().find(|c| &c.id == id) {
                c.stale_key_in_store = true;
                return true;
            }
            // No connection uses it (any more): just delete it.
            self.key_store.delete(id).is_err()
        });

        let legacy_id = self.ai.legacy_key_in_file.clone().and_then(|key| {
            let (moved, id) = self.move_legacy_key(key);
            rewrite |= moved;
            id
        });
        let ids: Vec<String> = self.ai.connections.iter().map(|c| c.id.clone()).collect();
        for id in ids {
            if legacy_id.as_deref() == Some(id.as_str()) {
                continue;
            }
            rewrite |= self.attach_api_key(&id);
        }
        // A rule-template config whose leftover key was parked under the legacy id.
        let parked = self.ai.legacy_key_parked
            && legacy_id.is_none()
            && !self
                .ai
                .connections
                .iter()
                .any(|c| c.id == LEGACY_CONNECTION_ID);
        if parked {
            match self.key_store.get(LEGACY_CONNECTION_ID) {
                Ok(Some(key)) => {
                    self.ai.keys.insert(
                        LEGACY_CONNECTION_ID.to_string(),
                        KeySlot::loaded(key, KeyStatus::Stored),
                    );
                }
                Ok(None) => {}
                Err(_) => self.ai.parked_key_unreadable = true,
            }
        }
        self.resume_parked_key_adoption();

        for c in &self.ai.connections {
            if !c.stale_key_in_store {
                pending.retain(|id| id != &c.id);
            }
        }
        let (added, removed) = Self::list_changes(&before, &pending);
        self.update_pending_deletes(&added, &removed);
        rewrite
    }

    /// An adoption the last run did not finish ([`AiConfig::parked_key_adopted_by`]):
    /// if the adopting connection has no key now, it gets the parked key again, so the
    /// next save stores it. Then [`Self::finish_parked_key_adoption`] decides.
    fn resume_parked_key_adoption(&mut self) {
        let Some(id) = self.ai.parked_key_adopted_by.clone() else {
            return;
        };
        let parked = self.ai.key(LEGACY_CONNECTION_ID);
        if self.ai.connection(&id).is_some() && self.ai.key(&id).is_empty() && !parked.is_empty() {
            let slot = self.ai.keys.entry(id).or_default();
            slot.key = parked;
            // The key store gave an empty entry: the key is not stored until the next
            // save, so it must not show as stored.
            if slot.status == KeyStatus::Stored {
                slot.status = KeyStatus::NoKey;
            }
        }
    }

    /// [`Self::attach_api_keys`] for one connection.
    fn attach_api_key(&mut self, id: &str) -> bool {
        let Some(c) = self.ai.connections.iter().find(|c| c.id == id) else {
            return false;
        };
        let (has_key, stale) = (c.has_api_key, c.stale_key_in_store);
        let mut rewrite = false;
        let mut missing = "not in the key store".to_string();
        let mut slot = KeySlot::default();
        if stale {
            // The entry holds a key the user replaced or cleared. Remove it before
            // anything is read, and never load it.
            match self.key_store.delete(id) {
                Ok(()) => {
                    self.set_key_flags(id, None, Some(false));
                    rewrite = true;
                }
                Err(e) => {
                    slot = match env_key(id) {
                        Some((var, key)) => KeySlot::loaded(key, KeyStatus::FromEnv(var)),
                        None => KeySlot {
                            status: KeyStatus::StaleKeyNotRemoved(e.to_string()),
                            ..KeySlot::default()
                        },
                    };
                    self.ai.keys.insert(id.to_string(), slot);
                    return false;
                }
            }
        } else {
            // Asked even when `has_api_key` is false: a store call that timed out in an
            // earlier run (for example while an unlock prompt was open) may still have
            // stored the key.
            match self.key_store.get(id) {
                Ok(Some(key)) => {
                    self.set_key_flags(id, Some(true), None);
                    self.ai
                        .keys
                        .insert(id.to_string(), KeySlot::loaded(key, KeyStatus::Stored));
                    return false;
                }
                Ok(None) => {}
                Err(e) => missing = e.to_string(),
            }
        }
        if let Some((var, key)) = env_key(id) {
            slot = KeySlot::loaded(key, KeyStatus::FromEnv(var));
        } else if has_key && !stale {
            slot.status = KeyStatus::Missing(missing);
        }
        self.ai.keys.insert(id.to_string(), slot);
        rewrite
    }

    fn set_key_flags(&mut self, id: &str, has_key: Option<bool>, stale: Option<bool>) {
        if let Some(c) = self.ai.connections.iter_mut().find(|c| c.id == id) {
            if let Some(has_key) = has_key {
                c.has_api_key = has_key;
            }
            if let Some(stale) = stale {
                c.stale_key_in_store = stale;
            }
        }
    }

    /// Moves a plaintext key from config.json to the key store under
    /// [`LEGACY_CONNECTION_ID`]: for the migrated connection if it is still the old
    /// provider ([`AiConfig::legacy_key_owner`]), or parked when there is no such
    /// connection (a rule-template config with a leftover key; a later connection gets
    /// it only if the user says so). If the migrated connection now points at another
    /// server, the key is left in the file and given to nothing. Only if the store
    /// fails is the user asked what to do. Returns whether the file should be rewritten
    /// and the id the key went to.
    fn move_legacy_key(&mut self, key: SecretString) -> (bool, Option<String>) {
        let id = LEGACY_CONNECTION_ID.to_string();
        let parked = self.ai.connection(&id).is_none();
        if !parked && self.ai.legacy_key_owner().is_none() {
            return (false, None);
        }
        let moved = match self.key_store.set(&id, &key) {
            Ok(()) => {
                self.set_key_flags(&id, Some(true), Some(false));
                self.ai.legacy_key_parked |= parked;
                self.ai.legacy_key_in_file = None;
                self.ai
                    .keys
                    .insert(id.clone(), KeySlot::loaded(key, KeyStatus::Stored));
                true
            }
            Err(e) => {
                if e.may_have_written() {
                    // The timed-out write may still land. Until a later move succeeds,
                    // the entry is deleted before anything is read, so a key the user
                    // keeps for this run only is not loaded on the next start (#8).
                    self.set_key_flags(&id, None, Some(true));
                    self.update_pending_deletes(std::slice::from_ref(&id), &[]);
                }
                self.ai.keys.insert(
                    id.clone(),
                    KeySlot::loaded(key, KeyStatus::LegacyPending(e.to_string())),
                );
                false
            }
        };
        (moved, Some(id))
    }

    /// Writes changed API keys to the key store (or deletes them when cleared). When
    /// the store fails a key stays in memory for this run, and if the store may still
    /// hold the previous key, the connection is marked (and its id put on the
    /// pending-delete list) so the next run deletes that key instead of loading it.
    fn store_api_keys(&mut self) {
        let changed: Vec<String> = self
            .ai
            .keys
            .iter()
            .filter(|(_, s)| s.key != s.snapshot)
            .map(|(id, _)| id.clone())
            .collect();
        if changed.is_empty() {
            return;
        }
        let mut pending = self.read_pending_deletes();
        let before = pending.clone();
        for id in changed {
            self.store_api_key(&id, &mut pending);
        }
        let (added, removed) = Self::list_changes(&before, &pending);
        self.update_pending_deletes(&added, &removed);
    }

    fn store_api_key(&mut self, id: &str, pending: &mut Vec<String>) {
        let key = self.ai.key(id);
        if id == LEGACY_CONNECTION_ID && self.ai.legacy_key_owner().is_some() {
            if let Some(legacy) = &self.ai.legacy_key_in_file {
                // The plaintext key itself is moved only by `attach_api_keys`, or dropped
                // by the user's choice. A different key typed meanwhile replaces it.
                if *legacy == key {
                    return;
                }
                self.ai.legacy_key_in_file = None;
                self.ai.slot_mut(id).status = KeyStatus::NoKey;
            }
        }
        let Some(c) = self.ai.connections.iter().find(|c| c.id == id) else {
            return;
        };
        // The store can hold an earlier key only if one was saved before (or an earlier
        // delete failed), or if a call timed out and may still have written.
        let had_key = c.has_api_key || c.stale_key_in_store;
        let (has_key, stale, status) = if key.is_empty() {
            match self.key_store.delete(id) {
                Ok(()) => (false, false, KeyStatus::NoKey),
                Err(e) if had_key || e.may_have_written() => {
                    (false, true, KeyStatus::StaleKeyNotRemoved(e.to_string()))
                }
                Err(_) => (false, false, KeyStatus::NoKey),
            }
        } else {
            match self.key_store.set(id, &key) {
                Ok(()) => (true, false, KeyStatus::Stored),
                Err(e) => {
                    let stale =
                        (had_key || e.may_have_written()) && self.key_store.delete(id).is_err();
                    (false, stale, KeyStatus::SessionOnly(e.to_string()))
                }
            }
        };
        self.set_key_flags(id, Some(has_key), Some(stale));
        if stale {
            if !pending.iter().any(|p| p == id) {
                pending.push(id.to_string());
            }
        } else {
            pending.retain(|p| p != id);
        }
        let slot = self.ai.slot_mut(id);
        slot.status = status;
        slot.snapshot = key;
    }

    /// Removes a connection and its key (see [`AiConfig::remove_connection`]). If the
    /// key could not be deleted, its id goes on the pending-delete list.
    pub fn remove_connection(&mut self, id: &str) -> Result<(), KeyStoreError> {
        let store = self.key_store.clone();
        let result = self.ai.remove_connection(id, store.0.as_ref());
        if result.is_err() {
            self.update_pending_deletes(&[id.to_string()], &[]);
        }
        result
    }

    /// The user agreed to use the key parked under [`LEGACY_CONNECTION_ID`] for
    /// connection `id` ([`AiConfig::parked_key_offer`]). The key is given to `id` and
    /// stored on the next save. The parked entry stays until that save has stored the
    /// key and written config.json ([`Self::finish_parked_key_adoption`]). Returns
    /// `false` if there was nothing to adopt, or if `id` already has a different key
    /// (typed or stored by the user), which is never replaced.
    pub fn adopt_parked_key(&mut self, id: &str) -> bool {
        self.ai.parked_key_offer = None;
        if !self.ai.has_parked_key() || self.ai.connection(id).is_none() {
            return false;
        }
        let key = self.ai.key(LEGACY_CONNECTION_ID);
        let own = self.ai.key(id);
        if !own.is_empty() && own != key {
            return false;
        }
        *self.ai.key_mut(id) = key;
        self.ai.parked_key_adopted_by = Some(id.to_string());
        true
    }

    /// Deletes the parked entry once the connection that adopted it has the same key
    /// in the key store. Call it only after config.json was written with that state.
    /// If the connection is gone or now has another key, the key stays parked. If the
    /// delete fails, the id goes on the pending-delete list. Returns whether config.json
    /// should be written again.
    fn finish_parked_key_adoption(&mut self) -> bool {
        let Some(id) = self.ai.parked_key_adopted_by.clone() else {
            return false;
        };
        let parked = self.ai.key(LEGACY_CONNECTION_ID);
        if self.ai.connection(&id).is_none() {
            self.ai.parked_key_adopted_by = None;
            return true;
        }
        if self.ai.parked_key_unreadable {
            // Unknown whether the parked key is still there: decide on a later start.
            return false;
        }
        if parked.is_empty() {
            // The parked entry is gone (the app stopped after deleting it, before
            // config.json was written again): nothing is parked any more.
            self.ai.legacy_key_parked = false;
            self.ai.parked_key_adopted_by = None;
            return true;
        }
        if self.ai.key(&id) != parked {
            self.ai.parked_key_adopted_by = None;
            return true;
        }
        let stored = self
            .ai
            .keys
            .get(&id)
            .is_some_and(|slot| slot.status == KeyStatus::Stored && slot.snapshot == slot.key);
        if !stored {
            // Not in the key store yet (it failed, or holds something else, such as an
            // empty entry): keep the parked entry.
            return false;
        }
        if self.key_store.delete(LEGACY_CONNECTION_ID).is_err() {
            self.update_pending_deletes(&[LEGACY_CONNECTION_ID.to_string()], &[]);
        }
        self.ai.keys.remove(LEGACY_CONNECTION_ID);
        self.ai.legacy_key_parked = false;
        self.ai.parked_key_adopted_by = None;
        true
    }

    /// `pending-key-deletes.json` in [`Self::data_dir`]: ids whose key-store entry holds
    /// a key that must be deleted, not loaded.
    pub fn pending_deletes_path(&self) -> Option<PathBuf> {
        self.data_dir
            .as_ref()
            .map(|d| d.join("pending-key-deletes.json"))
    }

    /// The pending-delete list as it is on disk now. A file that cannot be parsed is
    /// renamed to `pending-key-deletes.json.corrupt` (kept for the user, reported by
    /// [`Self::startup_notice`]) and the list starts empty; the stale-key markers in
    /// config.json still apply.
    fn read_pending_deletes(&mut self) -> Vec<String> {
        let Some(path) = self.pending_deletes_path() else {
            return Vec::new();
        };
        let Ok(data) = std::fs::read(&path) else {
            return Vec::new();
        };
        match serde_json::from_slice::<Vec<String>>(&data) {
            Ok(ids) => ids,
            Err(_) => {
                let mut aside = path.with_file_name("pending-key-deletes.json.corrupt");
                if aside.exists() {
                    let secs = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| d.as_secs());
                    aside = path.with_file_name(format!("pending-key-deletes.json.{secs}.corrupt"));
                }
                if std::fs::rename(&path, &aside).is_ok() {
                    self.pending_deletes_corrupt = Some(aside);
                } else {
                    self.pending_deletes_corrupt = Some(path);
                }
                Vec::new()
            }
        }
    }

    /// Adds and removes ids on the pending-delete list. The file is read again right
    /// before it is written, so ids another running copy of the app added meanwhile
    /// are kept (union); the write goes through a temporary file and a rename. Best
    /// effort: on failure the stale-key markers in config.json still apply.
    fn update_pending_deletes(&mut self, add: &[String], remove: &[String]) {
        if add.is_empty() && remove.is_empty() {
            return;
        }
        let Some(path) = self.pending_deletes_path() else {
            return;
        };
        let mut ids = self.read_pending_deletes();
        let before = ids.clone();
        ids.retain(|id| !remove.contains(id) || add.contains(id));
        for id in add {
            if !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        if ids == before && path.exists() != ids.is_empty() {
            return;
        }
        if ids.is_empty() {
            let _ = std::fs::remove_file(&path);
            return;
        }
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_string_pretty(&ids) {
            let _ = write_file(&path, json.as_bytes(), None, FileMode::OwnerOnly);
        }
    }

    /// Ids in `after` but not `before`, and in `before` but not `after`.
    fn list_changes(before: &[String], after: &[String]) -> (Vec<String>, Vec<String>) {
        let added = after
            .iter()
            .filter(|id| !before.contains(id))
            .cloned()
            .collect();
        let removed = before
            .iter()
            .filter(|id| !after.contains(id))
            .cloned()
            .collect();
        (added, removed)
    }

    /// Best-effort copy of a version 0 config as `config.json.v0.bak`, with `api_key`
    /// blanked so no new plaintext copy of the key is made. An existing copy is kept.
    fn backup_before_migration(path: &Path) {
        use std::io::Write;
        let Ok(data) = std::fs::read(path) else {
            return;
        };
        let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&data) else {
            return;
        };
        if let Some(ai) = value.get_mut("ai").and_then(|a| a.as_object_mut()) {
            if ai.contains_key("api_key") {
                ai.insert("api_key".into(), serde_json::Value::String(String::new()));
            }
        }
        let Ok(json) = serde_json::to_string_pretty(&value) else {
            return;
        };
        let dest = path.with_file_name(format!("{}.v0.bak", Self::config_file_name(path)));
        if let Ok(mut f) = Self::create_backup_file(&dest) {
            let _ = f.write_all(json.as_bytes()).and_then(|_| f.sync_all());
        }
    }

    /// Loads the config at `path`. A missing file gives the defaults. A file that exists
    /// but cannot be read or parsed is first copied to a backup (see [`Self::backup_path`])
    /// so the next save, which writes the defaults, does not destroy the user's settings.
    /// If that backup cannot be made, saving to `path` is blocked for this session
    /// (see [`Self::save_blocked_reason`]).
    ///
    /// Version 0 AI settings are migrated in memory (see [`AiConfig::migrate_legacy`]).
    /// No key store is used, and a plaintext key in the file is kept in it on save.
    pub fn load_from(path: &Path) -> Self {
        Self::read_and_migrate(path).0
    }

    /// [`Self::load_from`], and whether the AI settings were migrated.
    fn read_and_migrate(path: &Path) -> (Self, bool) {
        remove_stale_temp_files(path, STALE_TEMP_AGE);
        // A symlinked config is saved through temp files next to its target.
        if let Ok(real) = std::fs::canonicalize(path) {
            if real != path {
                remove_stale_temp_files(&real, STALE_TEMP_AGE);
            }
        }
        restrict_backup_permissions(path);
        let data = match std::fs::read(path) {
            Ok(data) => data,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Self::default(), false),
            Err(_) => return (Self::defaults_after_failed_load(path), false),
        };
        match serde_json::from_slice::<Self>(&data) {
            Ok(mut cfg) => {
                if cfg.menubar.sections.is_empty() || cfg.menubar.toolbar_items.is_empty() {
                    cfg.menubar = MenuBarConfig::default();
                }
                let migrated = cfg.ai.migrate_legacy();
                cfg.ai.sync_legacy_view();
                (cfg, migrated)
            }
            Err(_) => (Self::defaults_after_failed_load(path), false),
        }
    }

    fn defaults_after_failed_load(path: &Path) -> Self {
        Self::defaults_after_failed_load_with(path, Self::create_backup_file)
    }

    fn defaults_after_failed_load_with(
        path: &Path,
        create: impl FnMut(&Path) -> std::io::Result<std::fs::File>,
    ) -> Self {
        let mut cfg = Self::default();
        if Self::backup_unreadable(path, create).is_err() {
            cfg.save_blocked_for = Some(path.to_path_buf());
        }
        cfg
    }

    /// A warning about a safety backup left by an interrupted in-place save, if any.
    pub fn in_place_backup_notice(&self, lang: Language) -> Option<String> {
        let p = self.in_place_backup_left.as_ref()?.display();
        Some(crate::config::fill(lang, [
                "⚠ 이전 설정 저장이 끝나지 않았을 수 있습니다. 저장 전 내용이 {}에 있습니다.",
                "⚠ An earlier settings save may not have finished. The contents from before it are in {}.",
                "⚠ 以前の設定の保存が終わっていないかもしれません。保存前の内容が {} にあります。",
                "⚠ 上次保存设置可能没有完成。保存前的内容在 {}。",
                "⚠ Puede que un guardado anterior de la configuración no terminara. El contenido de antes está en {}.",
                "⚠ Ein früheres Speichern der Einstellungen ist vielleicht nicht fertig geworden. Der Inhalt davor liegt in {}.",
            ], &[&p]))
    }

    /// The notice for a pending-delete list that could not be read.
    pub fn pending_deletes_notice(&self, lang: Language) -> Option<String> {
        let path = self.pending_deletes_corrupt.as_ref()?;
        Some(crate::config::fill(lang, [
                "지울 키 목록 파일이 손상되어 따로 보관했습니다: {}. 바꾸거나 지운 키가 키 저장소에 남아 있을 수 있습니다.",
                "The list of keys to delete was damaged and was set aside: {}. A replaced or removed key may still be in the key store.",
                "削除するキーの一覧ファイルが壊れていたため、別に保管しました: {}。変更または削除したキーがキー保管庫に残っているかもしれません。",
                "待删除密钥列表已损坏并被另行保存: {}。已更换或删除的密钥可能仍在密钥库中。",
                "La lista de claves a borrar estaba dañada y se apartó: {}. Una clave cambiada o quitada puede seguir en el almacén.",
                "Die Liste der zu löschenden Schlüssel war beschädigt und wurde beiseitegelegt: {}. Ein ersetzter oder entfernter Schlüssel kann noch im Schlüsselspeicher liegen.",
            ], &[&path.display()]))
    }

    /// `pending-notices.json` in [`Self::data_dir`]: attention notices the last
    /// session had not finished. Plain successes are not stored there.
    pub fn notice_queue_path(&self) -> Option<PathBuf> {
        self.data_dir
            .as_ref()
            .map(|dir| dir.join("pending-notices.json"))
    }

    /// The notice for a notice-queue file that exists but could not be read.
    /// The original stays where it is. This is not a claim that new notices
    /// were saved.
    pub fn notices_unreadable_notice(&self, lang: Language) -> Option<String> {
        let path = self.notices_unreadable.as_ref()?;
        let text = if self.notices_held_restored {
            lang.pick([
                "⚠ 안내 파일을 읽지 못해 원본은 그대로 두었습니다: {}. 그때 따로 보관한 중요 안내만 다시 불러왔습니다. 파일을 옮기거나 이름을 바꾸지는 않았습니다.",
                "⚠ The notice file could not be read and was left in place: {}. Only the important notices kept beside it were loaded. No file was moved or renamed.",
                "⚠ 案内ファイルを読めなかったため、原本はそのままにしました: {}。そのとき別に保管した重要な案内だけを読み戻しました。ファイルの移動や名前の変更はしていません。",
                "⚠ 无法读取通知文件，原文件留在原处: {}。只重新载入了当时另外保存的重要通知。没有移动或重命名文件。",
                "⚠ No se pudo leer el archivo de avisos y se dejó en su sitio: {}. Solo se cargaron los avisos importantes guardados al lado. No se movió ni se cambió el nombre de ningún archivo.",
                "⚠ Die Hinweisdatei konnte nicht gelesen werden und blieb liegen: {}. Nur die daneben aufbewahrten wichtigen Hinweise wurden geladen. Keine Datei wurde verschoben oder umbenannt.",
            ])
        } else {
            lang.pick([
                "⚠ 안내 파일을 읽지 못해 원본은 그대로 두었습니다: {}. 파일을 옮기거나 이름을 바꾸지는 않았습니다.",
                "⚠ The notice file could not be read and was left in place: {}. No file was moved or renamed.",
                "⚠ 案内ファイルを読めなかったため、原本はそのままにしました: {}。ファイルの移動や名前の変更はしていません。",
                "⚠ 无法读取通知文件，原文件留在原处: {}。没有移动或重命名文件。",
                "⚠ No se pudo leer el archivo de avisos y se dejó en su sitio: {}. No se movió ni se cambió el nombre de ningún archivo.",
                "⚠ Die Hinweisdatei konnte nicht gelesen werden und blieb liegen: {}. Keine Datei wurde verschoben oder umbenannt.",
            ])
        };
        Some(crate::config::fill_in(text, &[&path.display()]))
    }

    /// The notice for a notice-queue file that could not be parsed.
    pub fn notices_file_notice(&self, lang: Language) -> Option<String> {
        let path = self.notices_corrupt.as_ref()?;
        Some(crate::config::fill(lang, [
                "안내 대기열 파일이 손상되어 따로 보관했습니다: {}. 그 안의 안내는 복원하지 않았고, 파일을 옮기거나 이름을 바꾸지 않았습니다.",
                "The saved notice list was damaged and was set aside: {}. Nothing was restored from it, and no file was moved or renamed.",
                "案内の待ち行列ファイルが壊れていたため、別に保管しました: {}。中の案内は復元せず、ファイルの移動や名前の変更もしませんでした。",
                "通知队列文件已损坏并被另行保存: {}。其中的通知没有恢复，也没有移动或重命名文件。",
                "La lista de avisos guardada estaba dañada y se apartó: {}. No se restauró nada de ella y no se movió ni se cambió el nombre de ningún archivo.",
                "Die gespeicherte Hinweisliste war beschädigt und wurde beiseitegelegt: {}. Daraus wurde nichts wiederhergestellt, und keine Datei wurde verschoben oder umbenannt.",
            ], &[&path.display()]))
    }

    /// What to tell the user at startup about settings: an in-place save backup that was
    /// left behind, a damaged pending-delete list, a damaged notice list and the key
    /// notices, together. `None` when there is nothing.
    pub fn startup_notice(&self, lang: Language) -> Option<String> {
        let notices: Vec<String> = [
            self.in_place_backup_notice(lang),
            self.pending_deletes_notice(lang),
            self.notices_file_notice(lang),
            self.notices_unreadable_notice(lang),
            self.ai.key_notice(lang),
        ]
        .into_iter()
        .flatten()
        .collect();
        (!notices.is_empty()).then(|| notices.join("  ·  "))
    }

    /// Why saving is blocked, if it is: the config could not be loaded and its backup
    /// failed, so writing would overwrite the only copy of the user's settings.
    pub fn save_blocked_reason(&self) -> Option<String> {
        self.save_blocked_for.as_ref().map(|p| {
            format!(
                "config {} could not be read and could not be backed up; not overwriting it",
                p.display()
            )
        })
    }

    /// `config.json.bak` next to `path`; if that already exists (an earlier failure),
    /// `config.json.<unix-seconds>.bak`, or `config.json.<secs>-<n>.bak` so that a new
    /// backup always sorts after the existing ones and an older backup is never
    /// overwritten.
    pub fn backup_path(path: &Path) -> PathBuf {
        let name = Self::config_file_name(path);
        let first = path.with_file_name(format!("{name}.bak"));
        if !first.exists() {
            return first;
        }
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let (secs, mut n) = match Self::stamped_backups(path).last() {
            Some(&((last_secs, last_n), _)) if last_secs >= secs => (last_secs, last_n + 1),
            _ => (secs, 0),
        };
        loop {
            let file = if n == 0 {
                format!("{name}.{secs}.bak")
            } else {
                format!("{name}.{secs}-{n}.bak")
            };
            let candidate = path.with_file_name(file);
            if !candidate.exists() {
                return candidate;
            }
            n += 1;
        }
    }

    fn config_file_name(path: &Path) -> String {
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "config.json".to_string())
    }

    /// Timestamped backups of `path`, oldest first. `config.json.bak` is not included.
    fn timestamped_backups(path: &Path) -> Vec<PathBuf> {
        Self::stamped_backups(path)
            .into_iter()
            .map(|(_, p)| p)
            .collect()
    }

    /// Timestamped backups with their `(secs, n)` stamp, oldest first.
    fn stamped_backups(path: &Path) -> Vec<((u64, u32), PathBuf)> {
        let name = Self::config_file_name(path);
        let prefix = format!("{name}.");
        let dir = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => PathBuf::from("."),
        };
        let Ok(read) = std::fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut found: Vec<((u64, u32), PathBuf)> = read
            .filter_map(|e| e.ok())
            .filter_map(|e| {
                let file = e.file_name().to_string_lossy().into_owned();
                let stamp = file.strip_prefix(&prefix)?.strip_suffix(".bak")?;
                let (secs, n) = match stamp.split_once('-') {
                    Some((secs, n)) => (secs.parse().ok()?, n.parse().ok()?),
                    None => (stamp.parse().ok()?, 0),
                };
                Some(((secs, n), e.path()))
            })
            .collect();
        found.sort();
        found
    }

    /// Copies the unreadable config to a new backup. Skips the copy when an existing
    /// backup already holds the same bytes, and keeps at most
    /// [`MAX_TIMESTAMPED_CONFIG_BACKUPS`] timestamped backups. `Err` means no backup of
    /// the current bytes exists.
    ///
    /// Several app instances may do this at once. A backup name another instance just
    /// created (`AlreadyExists`) is never removed; this instance checks again and picks
    /// the next free name. Only a file this call created and failed to fill is removed.
    fn backup_unreadable(
        path: &Path,
        mut create: impl FnMut(&Path) -> std::io::Result<std::fs::File>,
    ) -> Result<(), String> {
        use std::io::Write;

        const ATTEMPTS: usize = 3;
        let data = std::fs::read(path).map_err(|e| e.to_string())?;
        let first = path.with_file_name(format!("{}.bak", Self::config_file_name(path)));
        let mut last_err = String::new();
        for _ in 0..ATTEMPTS {
            let mut existing = Self::timestamped_backups(path);
            existing.push(first.clone());
            let already = existing
                .iter()
                .any(|b| std::fs::read(b).map(|d| d == data).unwrap_or(false));
            if already {
                return Ok(());
            }

            let dest = Self::backup_path(path);
            let mut f = match create(&dest) {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    // Another instance owns `dest`; leave it alone and try again.
                    last_err = e.to_string();
                    continue;
                }
                Err(e) => return Err(e.to_string()),
            };
            if let Err(e) = f.write_all(&data).and_then(|_| f.sync_all()) {
                drop(f);
                let _ = std::fs::remove_file(&dest);
                return Err(e.to_string());
            }
            drop(f);

            let stamped = Self::timestamped_backups(path);
            let excess = stamped.len().saturating_sub(MAX_TIMESTAMPED_CONFIG_BACKUPS);
            for old in &stamped[..excess] {
                let _ = std::fs::remove_file(old);
            }
            return Ok(());
        }
        Err(last_err)
    }

    /// Creates a backup file that must not exist yet (`create_new`).
    /// Backups hold the same data as config.json, so on Unix they are readable by the
    /// owner only. On Windows they inherit the folder's ACL, like config.json itself.
    fn create_backup_file(dest: &Path) -> std::io::Result<std::fs::File> {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(dest)
    }

    pub fn save(&mut self) -> Result<(), String> {
        self.save_with_key_store(&Self::config_file_path())
    }

    /// Stores a changed API key in the key store, then writes the config (without the
    /// key) to `path`. A parked key the user adopted is deleted only after both worked
    /// ([`Self::finish_parked_key_adoption`]).
    pub fn save_with_key_store(&mut self, path: &Path) -> Result<(), String> {
        self.ai.drop_offer_for_keyed_connection();
        self.store_api_keys();
        self.save_to(path)?;
        if self.finish_parked_key_adoption() {
            self.save_to(path)?;
        }
        Ok(())
    }

    /// Writes the config to `path`. API keys are not written (except a plaintext key
    /// that is still waiting for the user's decision, see
    /// [`AiConfig::legacy_key_in_file`]), and the key store is not touched.
    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if self.save_blocked_for.as_deref() == Some(path) {
            return Err(self.save_blocked_reason().unwrap_or_default());
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let mut out = self.clone();
        out.ai.config_version = out.ai.config_version.max(AI_CONFIG_VERSION);
        out.ai.sync_legacy_view();
        let json = serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?;
        // A plaintext key still waiting for the user's decision keeps the file owner-only.
        let mode = if out.ai.legacy_key_in_file.is_some() {
            FileMode::OwnerOnly
        } else {
            FileMode::KeepExisting
        };
        write_file(path, json.as_bytes(), self.recovery_dir().as_deref(), mode)
    }

    /// `recovery/` in [`Self::data_dir`].
    fn recovery_dir(&self) -> Option<PathBuf> {
        self.data_dir.as_ref().map(|d| d.join("recovery"))
    }
}

/// Replaces `path` with `data` without ever leaving a partly written file there.
///
/// The bytes go to a temporary file in the same directory, which is flushed to disk and
/// then renamed over `path`. If anything fails (for example a full disk), the temporary
/// file is removed and `path` keeps its old content.
///
/// - A symlinked `path` is resolved first, so the link stays and its target is replaced.
/// - A read-only `path` is not replaced (a plain write would have failed too).
/// - On Unix an existing file keeps its mode, minus write access for group and others.
///   A new file is readable by the owner only.
/// - On Windows `rename` replaces an existing file (`MoveFileExW` with
///   `MOVEFILE_REPLACE_EXISTING`). It fails while another process holds the file open
///   without delete sharing (an editor or a virus scanner), so that case is retried a
///   few times before giving up.
pub fn write_file_atomically(path: &Path, data: &[u8]) -> Result<(), String> {
    write_file_atomically_with_recovery_dir(path, data, recovery_dir().as_deref())
}

/// [`write_file_atomically`] with the folder for the in-place fallback's safety backup
/// (normally [`recovery_dir`]). Without one, the fallback is not used.
pub fn write_file_atomically_with_recovery_dir(
    path: &Path,
    data: &[u8],
    recovery_dir: Option<&Path>,
) -> Result<(), String> {
    write_file(path, data, recovery_dir, FileMode::KeepExisting)
}

/// The Unix mode a rewritten file gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileMode {
    /// An existing file keeps its mode without group/other write; a new file is 0600.
    KeepExisting,
    /// Always 0600 (the file holds a secret).
    OwnerOnly,
}

impl FileMode {
    /// The mode for `target`, read before it is replaced.
    #[cfg(unix)]
    fn for_target(self, target: &Path) -> Option<u32> {
        use std::os::unix::fs::PermissionsExt;
        let existing = std::fs::metadata(target)
            .ok()
            .filter(|m| m.is_file())
            .map(|m| m.permissions().mode() & 0o777 & !0o022);
        Some(match self {
            Self::KeepExisting => existing.unwrap_or(0o600),
            Self::OwnerOnly => 0o600,
        })
    }

    /// Windows: files inherit the folder's ACL.
    #[cfg(not(unix))]
    fn for_target(self, _target: &Path) -> Option<u32> {
        None
    }
}

#[cfg(unix)]
fn set_mode(file: &Path, mode: Option<u32>) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    match mode {
        Some(mode) => std::fs::set_permissions(file, std::fs::Permissions::from_mode(mode)),
        None => Ok(()),
    }
}

#[cfg(not(unix))]
fn set_mode(_file: &Path, _mode: Option<u32>) -> std::io::Result<()> {
    Ok(())
}

fn write_file(
    path: &Path,
    data: &[u8],
    recovery_dir: Option<&Path>,
    file_mode: FileMode,
) -> Result<(), String> {
    use std::io::Write;

    let target = resolve_symlink(path).map_err(|e| e.to_string())?;
    let mode = file_mode.for_target(&target);
    if let Ok(m) = std::fs::metadata(&target) {
        if m.is_file() && m.permissions().readonly() {
            return Err(format!(
                "{} is read-only; not replacing it",
                target.display()
            ));
        }
    }
    let dir = match target.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut tmp = match tempfile::Builder::new()
        .prefix(&temp_prefix(&name))
        .suffix(TEMP_SUFFIX)
        .tempfile_in(&dir)
    {
        Ok(tmp) => tmp,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied && target.is_file() => {
            let Some(recovery_dir) = recovery_dir else {
                return Err(e.to_string());
            };
            return write_in_place(&target, data, recovery_dir, mode, &overwrite_file);
        }
        Err(e) => return Err(e.to_string()),
    };
    tmp.write_all(data)
        .and_then(|_| tmp.as_file().sync_all())
        .and_then(|_| set_mode(tmp.path(), mode))
        .map_err(|e| e.to_string())?;

    let attempts = if cfg!(windows) { 5 } else { 1 };
    let mut tmp = Some(tmp);
    for attempt in 1..=attempts {
        let file = tmp.take().expect("temp file is kept until it is persisted");
        match file.persist(&target) {
            Ok(_) => {
                sync_dir(&dir);
                return Ok(());
            }
            Err(e) => {
                let retry = attempt < attempts && is_transient_rename_error(&e.error);
                if !retry {
                    // Dropping `e.file` removes the temporary file.
                    return Err(e.error.to_string());
                }
                tmp = Some(e.file);
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }
    unreachable!("the last attempt always returns")
}

const TEMP_SUFFIX: &str = ".tmp";

/// Temporary files older than this are left over from a crashed save.
pub const STALE_TEMP_AGE: std::time::Duration = std::time::Duration::from_secs(60 * 60);

fn temp_prefix(file_name: &str) -> String {
    format!(".{file_name}.")
}

/// On Windows a rename fails while another process (an antivirus scanner, a backup
/// tool, the search indexer) has the target open: ERROR_ACCESS_DENIED (5),
/// ERROR_SHARING_VIOLATION (32) or ERROR_LOCK_VIOLATION (33). Those are worth a retry.
fn is_transient_rename_error(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::PermissionDenied
        || (cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32 | 33)))
}

/// Removes temporary files of `path` (`.{name}.*.tmp` in the same folder) left over
/// from a save that crashed, once they are older than `max_age`. Other files are never
/// touched. Best effort.
pub fn remove_stale_temp_files(path: &Path, max_age: std::time::Duration) {
    let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
        return;
    };
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    remove_stale_temp_files_in(dir, &temp_prefix(&name.to_string_lossy()), max_age);
}

/// Prefix of the temporary file an in-place save writes its backup through.
const INPLACE_TEMP_PREFIX: &str = ".inplace.";

/// Removes `{prefix}*.tmp` files in `dir` older than `max_age`. Best effort.
fn remove_stale_temp_files_in(dir: &Path, prefix: &str, max_age: std::time::Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let file_name = file_name.to_string_lossy();
        let ours = file_name.len() > prefix.len() + TEMP_SUFFIX.len()
            && file_name.starts_with(prefix)
            && file_name.ends_with(TEMP_SUFFIX);
        if !ours {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let old = meta
            .modified()
            .ok()
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|age| age > max_age);
        if meta.is_file() && old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// `path`, or the file it links to.
fn resolve_symlink(path: &Path) -> std::io::Result<PathBuf> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => std::fs::canonicalize(path),
        _ => Ok(path.to_path_buf()),
    }
}

/// The app's data folder: `<local data dir>/ai-file-manager` (for example
/// `~/.local/share/ai-file-manager` or `%LOCALAPPDATA%\ai-file-manager`), else
/// `~/.ai-file-manager`.
pub fn data_dir() -> Option<PathBuf> {
    dirs::data_local_dir()
        .map(|d| d.join("ai-file-manager"))
        .or_else(|| dirs::home_dir().map(|h| h.join(".ai-file-manager")))
}

/// Folder for safety backups of in-place saves: `recovery/` in [`data_dir`]. It is
/// outside the system temp folder so the backup survives a reboot.
pub fn recovery_dir() -> Option<PathBuf> {
    data_dir().map(|d| d.join("recovery"))
}

/// Where the in-place save of `target` keeps its safety backup inside `recovery_dir`:
/// the file name plus a hash of the full path, so two configs never share one.
pub fn in_place_backup_path(target: &Path, recovery_dir: &Path) -> PathBuf {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(target.to_string_lossy().as_bytes());
    let short: String = hash[..8].iter().map(|b| format!("{b:02x}")).collect();
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    recovery_dir.join(format!("{name}-{short}.inplace.bak"))
}

/// The safety backup an interrupted in-place save of `path` left in `recovery_dir`.
pub fn in_place_backup_left(path: &Path, recovery_dir: &Path) -> Option<PathBuf> {
    let target = resolve_symlink(path).ok()?;
    let backup = in_place_backup_path(&target, recovery_dir);
    backup.is_file().then_some(backup)
}

/// On Unix, makes existing backups next to `path` (`config.json.bak`,
/// `config.json.<n>.bak`, `config.json.v0.bak`) readable by the owner only. Older
/// versions created them with the umask. Best effort.
fn restrict_backup_permissions(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
            return;
        };
        let dir = if dir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            dir
        };
        let prefix = format!("{}.", name.to_string_lossy());
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let file_name = entry.file_name();
            let file_name = file_name.to_string_lossy();
            if !(file_name.starts_with(&prefix) && file_name.ends_with(".bak")) {
                continue;
            }
            // `symlink_metadata`: never follow a link and change some other file.
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if meta.is_file() && meta.permissions().mode() & 0o077 != 0 {
                let _ = std::fs::set_permissions(
                    entry.path(),
                    std::fs::Permissions::from_mode(meta.permissions().mode() & 0o700),
                );
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Truncates `target` and writes `bytes` into it, then syncs it.
fn overwrite_file(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(target)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Fallback for a folder where new files cannot be created but the file itself is
/// writable (for example a read-only config folder with a writable config.json).
///
/// 1. The old contents are saved to [`in_place_backup_path`] in `recovery_dir` (owner
///    only on Unix), replacing an older backup of the same file.
/// 2. Only after that succeeded is the file overwritten with `write`.
/// 3. On success the backup is removed and, on Unix, the file gets `mode`.
///    If the write fails the old contents are written back and the backup removed;
///    if even that fails the backup is kept and the error names it.
///
/// This is not atomic: a crash between 2 and 3 can leave a partial file. The backup then
/// stays, and the next load reports it ([`AppConfig::in_place_backup_notice`]).
fn write_in_place(
    target: &Path,
    data: &[u8],
    recovery_dir: &Path,
    mode: Option<u32>,
    write: &dyn Fn(&Path, &[u8]) -> std::io::Result<()>,
) -> Result<(), String> {
    use std::io::Write;

    let old = std::fs::read(target).map_err(|e| e.to_string())?;
    let backup_path = in_place_backup_path(target, recovery_dir);
    let backup = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(recovery_dir)?;
        let mut tmp = tempfile::Builder::new()
            .prefix(INPLACE_TEMP_PREFIX)
            .suffix(TEMP_SUFFIX)
            .tempfile_in(recovery_dir)?;
        tmp.write_all(&old)?;
        tmp.as_file().sync_all()?;
        tmp.persist(&backup_path).map_err(|e| e.error)?;
        sync_dir(recovery_dir);
        Ok(())
    })();
    backup.map_err(|e| format!("cannot back up before writing in place: {e}"))?;

    match write(target, data) {
        Ok(()) => {
            let _ = set_mode(target, mode);
            let _ = std::fs::remove_file(&backup_path);
            Ok(())
        }
        Err(e) => {
            if write(target, &old).is_ok() {
                let _ = std::fs::remove_file(&backup_path);
                return Err(e.to_string());
            }
            Err(format!(
                "{e}; the previous contents are in {}",
                backup_path.display()
            ))
        }
    }
}

/// Makes a rename durable on Unix by syncing the directory entry. Best effort.
fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// A temporary folder for the settings of the tests run on this thread, deleted when
/// the thread ends.
#[cfg(test)]
fn test_config_dir() -> PathBuf {
    thread_local! {
        static DIR: tempfile::TempDir =
            tempfile::tempdir().expect("a temporary folder for the test's settings");
    }
    DIR.with(|d| d.path().to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Settings saved or loaded by a test never reach the user's: each test thread
    /// has a folder of its own.
    #[test]
    fn tests_never_touch_the_users_settings() {
        let user = AppConfig::user_config_file_path();
        let path = AppConfig::config_file_path();
        assert_ne!(path, user);
        assert!(!path.starts_with(user.parent().unwrap()));
        assert!(path.starts_with(std::env::temp_dir()));
        let mut config = AppConfig::default();
        config.save().unwrap();
        assert!(path.is_file());
        let other = std::thread::spawn(AppConfig::config_file_path)
            .join()
            .unwrap();
        assert_ne!(other, path);
    }

    /// A new install opens as a plain file explorer.
    #[test]
    fn a_new_layout_is_the_explorer() {
        let layout = LayoutConfig::default();
        assert_eq!(layout.pane_orientation, PaneOrientation::SinglePane);
        assert_eq!(layout.tty_position, DockPosition::Hidden);
        assert!(layout.show_nav_sidebar && layout.show_preview_pane);
        assert!(layout.show_breadcrumbs && !layout.show_drive_bar);
        assert!(!layout.show_function_key_bar);
    }

    /// A file saved when a third pane existed opens as the left/right pair.
    /// The rest of that file stays, and the next save does not write the old name.
    #[test]
    fn a_saved_three_pane_layout_opens_as_two() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.json");
        let old = r#"{
            "language": "English",
            "layout": {
                "pane_orientation": "TriplePane",
                "ai_sidebar_width": 420.0,
                "tty_position": "Bottom",
                "show_size_column": false
            },
            "bookmarks": ["/tmp/kept"]
        }"#;
        std::fs::write(&path, old).unwrap();
        let cfg = AppConfig::load_from(&path);
        assert!(cfg.save_blocked_for.is_none());
        assert_eq!(cfg.language, Language::English);
        assert_eq!(cfg.layout.pane_orientation, PaneOrientation::HorizontalDual);
        assert_eq!(cfg.layout.ai_sidebar_width, 420.0);
        assert_eq!(cfg.layout.tty_position, DockPosition::Bottom);
        assert!(!cfg.layout.show_size_column);
        assert_eq!(cfg.bookmarks, vec![PathBuf::from("/tmp/kept")]);
        let again = tmp.path().join("again.json");
        cfg.save_to(&again).unwrap();
        let saved = std::fs::read_to_string(&again).unwrap();
        assert!(
            saved.contains("\"pane_orientation\": \"HorizontalDual\""),
            "{saved}"
        );
        assert!(!saved.contains("TriplePane"), "{saved}");

        for (saved_name, want) in [
            ("SinglePane", PaneOrientation::SinglePane),
            ("HorizontalDual", PaneOrientation::HorizontalDual),
            ("VerticalDual", PaneOrientation::VerticalDual),
        ] {
            let layout: LayoutConfig =
                serde_json::from_str(&format!(r#"{{"pane_orientation":"{saved_name}"}}"#)).unwrap();
            assert_eq!(layout.pane_orientation, want, "{saved_name}");
        }
    }

    /// A layout saved before the explorer still loads: the removed AI sidebar
    /// position is ignored and the new panels are on.
    #[test]
    fn an_old_layout_still_loads() {
        let old = r#"{"pane_orientation":"HorizontalDual","ai_sidebar_position":"Left","ai_sidebar_width":420.0,"tty_position":"Bottom"}"#;
        let layout: LayoutConfig = serde_json::from_str(old).unwrap();
        assert_eq!(layout.pane_orientation, PaneOrientation::HorizontalDual);
        assert_eq!(layout.tty_position, DockPosition::Bottom);
        assert_eq!(layout.ai_sidebar_width, 420.0);
        assert!(layout.show_nav_sidebar && layout.show_preview_pane);
        assert!(
            !layout.notice_hide.rename_orphan,
            "a file from before the hide-notices group still shows notices"
        );
        let saved = serde_json::to_string(&layout).unwrap();
        assert!(!saved.contains("ai_sidebar_position"), "{saved}");
    }

    /// Hiding one notice is saved with the other layout settings and does not
    /// hide a notice the file never mentioned.
    #[test]
    fn hiding_the_rename_orphan_notice_roundtrips() {
        let mut layout = LayoutConfig::default();
        assert!(!layout.notice_hide.rename_orphan);
        layout.notice_hide.rename_orphan = true;
        let saved = serde_json::to_string(&layout).unwrap();
        let loaded: LayoutConfig = serde_json::from_str(&saved).unwrap();
        assert!(loaded.notice_hide.rename_orphan);
        let partial = r#"{"notice_hide":{}}"#;
        let loaded: LayoutConfig = serde_json::from_str(partial).unwrap();
        assert!(!loaded.notice_hide.rename_orphan);
    }

    /// A new install follows the system theme; a file saved before the setting
    /// existed keeps its theme; the choice is saved.
    #[test]
    fn only_new_installs_follow_the_system_theme() {
        assert!(AppConfig::default().theme_follows_system);
        let mut old = serde_json::to_value(AppConfig {
            theme: ThemeColors::default_dark(),
            ..AppConfig::default()
        })
        .unwrap();
        old.as_object_mut().unwrap().remove("theme_follows_system");
        let cfg: AppConfig = serde_json::from_value(old).unwrap();
        assert!(!cfg.theme_follows_system);
        assert!(cfg.theme.is_dark);
        for follows in [true, false] {
            let cfg = AppConfig {
                theme_follows_system: follows,
                ..AppConfig::default()
            };
            let back: AppConfig =
                serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
            assert_eq!(back.theme_follows_system, follows);
        }
    }

    /// A whole config file saved before the explorer redesign still loads through
    /// the real loader, keeps its settings, and drops the removed AI sidebar position
    /// and extension column when saved again.
    #[test]
    fn an_old_config_file_still_loads() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.json");
        let old = r#"{
            "language": "English",
            "layout": {
                "pane_orientation": "HorizontalDual",
                "ai_sidebar_position": "Left",
                "ai_sidebar_width": 420.0,
                "tty_position": "Bottom",
                "show_ext_column": false,
                "show_size_column": false
            },
            "bookmarks": ["/tmp"]
        }"#;
        std::fs::write(&path, old).unwrap();
        let cfg = AppConfig::load_from(&path);
        assert!(cfg.save_blocked_for.is_none());
        assert_eq!(cfg.language, Language::English);
        assert_eq!(cfg.layout.pane_orientation, PaneOrientation::HorizontalDual);
        assert_eq!(cfg.layout.tty_position, DockPosition::Bottom);
        assert_eq!(cfg.layout.ai_sidebar_width, 420.0);
        assert!(!cfg.layout.show_size_column);
        assert_eq!(cfg.bookmarks, vec![PathBuf::from("/tmp")]);
        assert!(!cfg.theme_follows_system, "an old file keeps its theme");
        let again = tmp.path().join("again.json");
        cfg.save_to(&again).unwrap();
        let saved = std::fs::read_to_string(&again).unwrap();
        for gone in ["ai_sidebar_position", "show_ext_column"] {
            assert!(!saved.contains(gone), "{gone}: {saved}");
        }
    }

    #[test]
    fn in_place_write_rolls_back_a_failed_write() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("config.json");
        let recovery = tmp.path().join("recovery");
        std::fs::write(&target, b"old contents").unwrap();

        // The first write leaves a partial file and fails; the rollback works.
        let calls = std::cell::Cell::new(0);
        let failing_once = |p: &Path, bytes: &[u8]| -> std::io::Result<()> {
            calls.set(calls.get() + 1);
            if calls.get() == 1 {
                std::fs::write(p, &bytes[..3])?;
                return Err(std::io::Error::other("disk full"));
            }
            overwrite_file(p, bytes)
        };
        let err =
            write_in_place(&target, b"new contents", &recovery, None, &failing_once).unwrap_err();
        assert!(err.contains("disk full"), "{}", err);
        assert_eq!(std::fs::read(&target).unwrap(), b"old contents");
        assert!(!in_place_backup_path(&target, &recovery).exists());

        // Write and rollback both fail: the backup stays and is reported on load.
        let always_failing = |p: &Path, _: &[u8]| -> std::io::Result<()> {
            std::fs::write(p, b"par")?;
            Err(std::io::Error::other("disk full"))
        };
        let err =
            write_in_place(&target, b"new contents", &recovery, None, &always_failing).unwrap_err();
        let backup = in_place_backup_path(&target, &recovery);
        assert!(err.contains(&backup.display().to_string()), "{}", err);
        assert_eq!(std::fs::read(&backup).unwrap(), b"old contents");
        assert_eq!(
            in_place_backup_left(&target, &recovery),
            Some(backup.clone())
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&backup).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        // A successful write removes the backup and sets the given mode.
        std::fs::write(&target, b"old contents").unwrap();
        let mode = cfg!(unix).then_some(0o600);
        write_in_place(&target, b"new contents", &recovery, mode, &overwrite_file).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new contents");
        assert_eq!(in_place_backup_left(&target, &recovery), None);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&target).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn exhausted_backup_retries_block_saving() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.json");
        std::fs::write(&path, b"{ broken").unwrap();

        // Every backup name is taken by "another instance" at the moment it is created.
        let mut calls = 0;
        let taken = |_: &Path| -> std::io::Result<std::fs::File> {
            calls += 1;
            Err(std::io::ErrorKind::AlreadyExists.into())
        };
        assert!(AppConfig::backup_unreadable(&path, taken).is_err());
        assert_eq!(calls, 3);

        let taken = |_: &Path| -> std::io::Result<std::fs::File> {
            Err(std::io::ErrorKind::AlreadyExists.into())
        };
        let cfg = AppConfig::defaults_after_failed_load_with(&path, taken);
        assert_eq!(cfg.save_blocked_for.as_deref(), Some(path.as_path()));
        assert!(cfg.save_to(&path).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"{ broken");
    }

    /// The conflict-date criterion defaults to modified time, including in a
    /// settings file that never had the field, and a saved choice is read back.
    #[test]
    fn conflict_criterion_defaults_when_missing_and_roundtrips() {
        assert_eq!(
            AiConfig::default().conflict_auto_criterion,
            ConflictCriterion::Modified
        );
        assert_eq!(ConflictCriterion::default(), ConflictCriterion::Modified);

        let bare: AiConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(bare.conflict_auto_criterion, ConflictCriterion::Modified);
        assert!(bare.local_ai_auto_conflict_check);

        let old = r#"{"local_ai_enabled":false,"local_ai_auto_conflict_check":false,"local_ai_confidence_threshold":0.4}"#;
        let loaded: AiConfig = serde_json::from_str(old).unwrap();
        assert!(!loaded.local_ai_enabled);
        assert!(!loaded.local_ai_auto_conflict_check);
        assert!((loaded.local_ai_confidence_threshold - 0.4).abs() < f32::EPSILON);
        assert_eq!(loaded.conflict_auto_criterion, ConflictCriterion::Modified);

        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("config.json");
        std::fs::write(
            &path,
            r#"{
                "language": "Japanese",
                "ai": {
                    "config_version": 1,
                    "local_ai_auto_conflict_check": false
                }
            }"#,
        )
        .unwrap();
        let old_file = AppConfig::load_from(&path);
        assert_eq!(old_file.language, Language::Japanese);
        assert!(!old_file.ai.local_ai_auto_conflict_check);
        assert_eq!(
            old_file.ai.conflict_auto_criterion,
            ConflictCriterion::Modified
        );
        let again = tmp.path().join("again.json");
        old_file.save_to(&again).unwrap();
        let kept = AppConfig::load_from(&again);
        assert_eq!(kept.language, Language::Japanese);
        assert!(!kept.ai.local_ai_auto_conflict_check);
        assert_eq!(kept.ai.conflict_auto_criterion, ConflictCriterion::Modified);
        let saved_old = std::fs::read_to_string(&again).unwrap();
        assert!(
            saved_old.contains("\"conflict_auto_criterion\": \"Modified\""),
            "{saved_old}"
        );

        for criterion in [ConflictCriterion::Created, ConflictCriterion::Modified] {
            let cfg = AppConfig {
                language: Language::English,
                ai: AiConfig {
                    local_ai_auto_conflict_check: false,
                    conflict_auto_criterion: criterion,
                    ..AiConfig::default()
                },
                ..AppConfig::default()
            };
            let saved = serde_json::to_string(&cfg).unwrap();
            assert!(
                saved.contains(&format!("\"conflict_auto_criterion\":\"{criterion:?}\"")),
                "{saved}"
            );
            let back: AppConfig = serde_json::from_str(&saved).unwrap();
            assert_eq!(back.language, Language::English);
            assert!(!back.ai.local_ai_auto_conflict_check);
            assert_eq!(back.ai.conflict_auto_criterion, criterion);

            let file = tmp.path().join(format!("{criterion:?}.json"));
            cfg.save_to(&file).unwrap();
            let from_disk = AppConfig::load_from(&file);
            assert_eq!(from_disk.language, Language::English);
            assert!(!from_disk.ai.local_ai_auto_conflict_check);
            assert_eq!(from_disk.ai.conflict_auto_criterion, criterion);
        }
    }
}
