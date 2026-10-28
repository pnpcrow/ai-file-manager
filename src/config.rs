use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PaneOrientation {
    HorizontalDual,
    VerticalDual,
    SinglePane,
    TriplePane,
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
    pub ai_sidebar_position: DockPosition,
    pub ai_sidebar_width: f32,
    pub tty_position: DockPosition,
    pub tty_height: f32,
    pub show_toolbar: bool,
    pub show_drive_bar: bool,
    pub show_breadcrumbs: bool,
    pub show_function_key_bar: bool,
    pub show_status_bar: bool,
    pub show_hidden_files: bool,
    pub show_ext_column: bool,
    pub show_size_column: bool,
    pub show_date_column: bool,
    pub show_category_column: bool,
    pub split_ratio: f32,
    /// When false (default), toolbar and header buttons show only crisp vector icons and display full labels on hover tooltip.
    pub show_button_labels: bool,
    /// When true (default), buttons use a modern borderless flat/ghost design with smooth hover highlights.
    #[serde(default = "default_true")]
    pub borderless_buttons: bool,
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            pane_orientation: PaneOrientation::HorizontalDual,
            ai_sidebar_position: DockPosition::Right,
            ai_sidebar_width: 350.0,
            tty_position: DockPosition::Bottom,
            tty_height: 200.0,
            show_toolbar: true,
            show_drive_bar: true,
            show_breadcrumbs: false,
            show_function_key_bar: false,
            show_status_bar: true,
            show_hidden_files: false,
            show_ext_column: true,
            show_size_column: true,
            show_date_column: true,
            show_category_column: true,
            split_ratio: 0.5,
            show_button_labels: false,
            borderless_buttons: true,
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
        match (self, is_ko) {
            (Self::File, true) => "파일",
            (Self::File, false) => "File",
            (Self::Edit, true) => "편집",
            (Self::Edit, false) => "Edit",
            (Self::View, true) => "보기",
            (Self::View, false) => "View",
            (Self::Tools, true) => "도구",
            (Self::Tools, false) => "Tools",
            (Self::AiAgents, true) => "AI",
            (Self::AiAgents, false) => "AI",
            (Self::Bookmarks, true) => "즐겨찾기",
            (Self::Bookmarks, false) => "Bookmarks",
            (Self::Terminal, true) => "터미널",
            (Self::Terminal, false) => "Terminal",
            (Self::Settings, true) => "설정",
            (Self::Settings, false) => "Settings",
        }
    }

    pub fn description(&self, is_ko: bool) -> &'static str {
        match (self, is_ko) {
            (Self::File, true) => "새 탭, 새 창, 새 파일/폴더 만들기, 새로고침",
            (Self::File, false) => "New tab, new window, new file/folder, refresh",
            (Self::Edit, true) => "복사(F5), 이동/이름변경(F6), 삭제(F8), 전체 선택, 선택 반전",
            (Self::Edit, false) => "Copy (F5), Move/Rename (F6), Delete (F8), Select All, Invert",
            (Self::View, true) => "미리보기(Space), 단일/듀얼 패널 전환, 버튼 라벨/테두리 옵션, 표시 줄 설정",
            (Self::View, false) => "Quick Look (Space), Single/Dual pane, button label/border options, bars",
            (Self::Tools, true) => "검색(Alt+F7), 폴더 동기화, 파일 비교(Diff), 체크섬(SHA-256), ZIP 압축/해제, 분할/병합",
            (Self::Tools, false) => "Find files, Directory Sync, File Diff, SHA-256 Checksum, ZIP, Split/Combine",
            (Self::AiAgents, true) => "규칙 기반 자동 분류·이름 정리·충돌 해결, 모델 다운로드, 대형 AI 프롬프트",
            (Self::AiAgents, false) => "Rule-based Organize, Batch Rename, Conflict Resolver, Model Downloads, Large AI",
            (Self::Bookmarks, true) => "자주 쓰는 폴더 및 드라이브 빠른 이동",
            (Self::Bookmarks, false) => "Quick navigation to bookmarked folders and drives",
            (Self::Terminal, true) => "현재 폴더 내장 터미널(TTY) 열기, 경로 동기화, 도킹 토글",
            (Self::Terminal, false) => "Built-in TTY session in current directory, sync path, toggle dock",
            (Self::Settings, true) => "테마/레이아웃 스튜디오, 메뉴바 사용자 지정, 다국어(Language) 변경",
            (Self::Settings, false) => "Theme/Layout Studio, Menu Bar Customizer, Language selection",
        }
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
        match (self, is_ko) {
            (Self::NewFolder, true) => "새 폴더",
            (Self::NewFolder, false) => "New Folder",
            (Self::NewFile, true) => "새 파일",
            (Self::NewFile, false) => "New File",
            (Self::Copy, true) => "복사",
            (Self::Copy, false) => "Copy",
            (Self::Move, true) => "이동",
            (Self::Move, false) => "Move",
            (Self::Delete, true) => "삭제",
            (Self::Delete, false) => "Delete",
            (Self::QuickPreview, true) => "미리보기",
            (Self::QuickPreview, false) => "Preview",
            (Self::SearchFiles, true) => "검색",
            (Self::SearchFiles, false) => "Search",
            (Self::PackZip, true) => "ZIP 압축",
            (Self::PackZip, false) => "Pack ZIP",
            (Self::DirectorySync, true) => "폴더 동기화",
            (Self::DirectorySync, false) => "Sync Dirs",
            (Self::FileCompare, true) => "파일 비교",
            (Self::FileCompare, false) => "Compare",
            (Self::Checksum, true) => "해시/체크섬",
            (Self::Checksum, false) => "Checksum",
            (Self::AiOrganize, true) => "자동 분류",
            (Self::AiOrganize, false) => "Auto Organize",
            (Self::AiRename, true) => "이름 정리",
            (Self::AiRename, false) => "Batch Rename",
            (Self::AiConflict, true) => "충돌 해결",
            (Self::AiConflict, false) => "Conflicts",
            (Self::AiModelHub, true) => "모델 다운로드",
            (Self::AiModelHub, false) => "Model Downloads",
            (Self::AiSidebarToggle, true) => "AI 에이전트",
            (Self::AiSidebarToggle, false) => "AI Sidebar",
            (Self::OpenTerminal, true) => "터미널",
            (Self::OpenTerminal, false) => "Terminal",
            (Self::PaneModeToggle, true) => "패널 전환",
            (Self::PaneModeToggle, false) => "Pane Mode",
            (Self::NewWindow, true) => "새 창",
            (Self::NewWindow, false) => "New Window",
        }
    }

    pub fn shortcut(&self) -> &'static str {
        match self {
            Self::NewFolder => "F7",
            Self::NewFile => "Shift+F4",
            Self::Copy => "F5",
            Self::Move => "F6",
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
        match (self, is_ko) {
            (Self::NewFolder, true) => "현재 폴더에 새 하위 폴더를 생성합니다",
            (Self::NewFolder, false) => "Create a new folder in the active directory",
            (Self::NewFile, true) => "현재 폴더에 새 텍스트/문서 파일을 생성합니다",
            (Self::NewFile, false) => "Create a new text file in the active directory",
            (Self::Copy, true) => "선택한 파일/폴더를 반대쪽 패널로 복사합니다",
            (Self::Copy, false) => "Copy selected items to the target pane",
            (Self::Move, true) => "선택한 파일/폴더를 이동하거나 이름을 변경합니다",
            (Self::Move, false) => "Move or rename selected items",
            (Self::Delete, true) => "선택한 파일/폴더를 삭제합니다",
            (Self::Delete, false) => "Delete selected items",
            (Self::QuickPreview, true) => "선택한 파일을 Quick Look 미리보기 창에서 즉시 확인합니다",
            (Self::QuickPreview, false) => "Open selected item in Quick Look Preview window",
            (Self::SearchFiles, true) => "파일 이름 및 본문 내용(정규식 지원)으로 하위 폴더를 검색합니다",
            (Self::SearchFiles, false) => "Search files by name and content recursively",
            (Self::PackZip, true) => "선택한 항목들을 ZIP 아카이브로 압축합니다",
            (Self::PackZip, false) => "Compress selected items into a ZIP archive",
            (Self::DirectorySync, true) => "좌/우 패널 폴더를 비교하고 동기화합니다",
            (Self::DirectorySync, false) => "Compare and synchronize left and right directories",
            (Self::FileCompare, true) => "좌/우 선택된 두 파일의 SHA-256 해시 및 라인별 Diff를 비교합니다",
            (Self::FileCompare, false) => "Compare selected left and right files line-by-line",
            (Self::Checksum, true) => "선택한 파일들의 SHA-256 및 MD5 체크섬을 계산합니다",
            (Self::Checksum, false) => "Calculate SHA-256 and MD5 checksums for selected files",
            (Self::AiOrganize, true) => "템플릿 규칙(이름 키워드·파일 종류·확장자)으로 현재 폴더의 파일을 분류합니다",
            (Self::AiOrganize, false) => "Classify files in the current folder with template rules (name keywords, type, extension)",
            (Self::AiRename, true) => "규칙으로 파일 이름을 일괄 정규화·정리합니다",
            (Self::AiRename, false) => "Batch clean and standardize filenames with rules",
            (Self::AiConflict, true) => "중복/충돌 파일을 해시·유사도 규칙으로 분석하고 템플릿 정책으로 해결합니다",
            (Self::AiConflict, false) => "Scan and resolve duplicate or colliding files with hash and similarity rules",
            (Self::AiModelHub, true) => "경량 모델(.gguf) 파일을 받아 크기·SHA-256을 검증합니다",
            (Self::AiModelHub, false) => "Download .gguf model files and verify size and SHA-256",
            (Self::AiSidebarToggle, true) => "대형 AI 프롬프트 입력 및 보안 스크립트 검토 패널을 여닫습니다",
            (Self::AiSidebarToggle, false) => "Toggle Large AI prompt & script security review sidebar",
            (Self::OpenTerminal, true) => "현재 디렉토리 경로에서 즉시 내장 터미널(TTY)을 엽니다",
            (Self::OpenTerminal, false) => "Open or toggle built-in terminal in current directory",
            (Self::PaneModeToggle, true) => "일반 탐색기(단일 패널) 모드와 듀얼 커맨더(2패널) 모드를 전환합니다",
            (Self::PaneModeToggle, false) => "Switch between Single-Pane Explorer and Dual-Pane Commander mode",
            (Self::NewWindow, true) => "새로운 탐색기 윈도우를 추가로 엽니다",
            (Self::NewWindow, false) => "Open a new file manager window",
        }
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
            custom_entries: vec![
                CustomMenuEntry {
                    id: "custom_git_status".to_string(),
                    label: "Git Status".to_string(),
                    tooltip: "현재 폴더의 Git 저장소 상태(git status -sb)를 터미널에 출력합니다".to_string(),
                    show_in_menubar: true,
                    show_in_toolbar: false,
                    command: CustomMenuCommandType::ShellCommand("git status -sb".to_string()),
                },
            ],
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
}

impl Default for ThemeColors {
    fn default() -> Self {
        Self::material_you_dark()
    }
}

impl ThemeColors {
    pub fn material_you_dark() -> Self {
        Self {
            name: "Material You Dark (M3)".to_string(),
            is_dark: true,
            bg_primary: [17, 19, 24],       // M3 Surface #111318
            bg_secondary: [29, 32, 38],     // M3 Surface Container #1D2026
            bg_panel: [23, 25, 31],         // M3 Surface Container Low #17191F
            bg_selected: [40, 71, 119],     // M3 Primary/Secondary Container #284777
            bg_hover: [38, 43, 52],         // M3 Surface Container High #262B34
            text_primary: [226, 226, 233],  // M3 On Surface #E2E2E9
            text_secondary: [196, 198, 208],// M3 On Surface Variant #C4C6D0
            accent: [168, 199, 250],        // M3 Primary #A8C7FA
            border: [68, 71, 78],           // M3 Outline Variant #44474E
            success: [109, 213, 140],       // M3 Tertiary Green
            warning: [255, 185, 81],        // M3 Warning Amber
            danger: [255, 180, 171],        // M3 Error #FFB4AB
            font_size: 14.0,
            row_height: 28.0,
            icon_scale: 1.05,
            corner_radius: 8.0,
            item_spacing: 5.0,
        }
    }

    pub fn material_you_light() -> Self {
        Self {
            name: "Material You Light (M3)".to_string(),
            is_dark: false,
            bg_primary: [249, 249, 255],    // M3 Surface #F9F9FF
            bg_secondary: [237, 237, 244],  // M3 Surface Container #EDEDF4
            bg_panel: [243, 243, 250],      // M3 Surface Container Low #F3F3FA
            bg_selected: [214, 227, 255],   // M3 Secondary Container #D6E3FF
            bg_hover: [226, 226, 236],      // M3 Surface Container High
            text_primary: [25, 28, 32],     // M3 On Surface #191C20
            text_secondary: [68, 71, 78],   // M3 On Surface Variant #44474E
            accent: [40, 94, 167],          // M3 Primary #285EA7
            border: [196, 198, 208],        // M3 Outline Variant #C4C6D0
            success: [20, 108, 46],
            warning: [181, 106, 0],
            danger: [186, 26, 26],
            font_size: 14.0,
            row_height: 28.0,
            icon_scale: 1.05,
            corner_radius: 8.0,
            item_spacing: 5.0,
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
            row_height: 24.0,
            icon_scale: 1.0,
            corner_radius: 5.0,
            item_spacing: 4.0,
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
            row_height: 23.0,
            icon_scale: 1.0,
            corner_radius: 2.0,
            item_spacing: 3.0,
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
            row_height: 25.0,
            icon_scale: 1.0,
            corner_radius: 6.0,
            item_spacing: 4.0,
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
            row_height: 24.0,
            icon_scale: 1.0,
            corner_radius: 4.0,
            item_spacing: 4.0,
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
            row_height: 24.0,
            icon_scale: 1.0,
            corner_radius: 5.0,
            item_spacing: 4.0,
        }
    }

    pub fn presets() -> Vec<Self> {
        vec![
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

    pub large_ai_enabled: bool,
    pub large_ai_provider: LargeAiProviderType,
    pub endpoint_url: String,
    pub api_key: String,
    pub model_name: String,
    pub require_script_review: bool,
    pub block_outside_workspace: bool,
    pub temperature: f32,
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

    large_ai_enabled: bool,
    large_ai_provider: LargeAiProviderType,
    endpoint_url: String,
    api_key: String,
    model_name: String,
    require_script_review: bool,
    block_outside_workspace: bool,
    temperature: f32,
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
            large_ai_enabled: d.large_ai_enabled,
            large_ai_provider: d.large_ai_provider,
            endpoint_url: d.endpoint_url,
            api_key: d.api_key,
            model_name: d.model_name,
            require_script_review: d.require_script_review,
            block_outside_workspace: d.block_outside_workspace,
            temperature: d.temperature,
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
            large_ai_enabled: w.large_ai_enabled,
            large_ai_provider: w.large_ai_provider,
            endpoint_url: w.endpoint_url,
            api_key: w.api_key,
            model_name: w.model_name,
            require_script_review: w.require_script_review,
            block_outside_workspace: w.block_outside_workspace,
            temperature: w.temperature,
        }
    }
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            local_ai_enabled: true,
            local_ai_confidence_threshold: 0.65,
            local_ai_auto_conflict_check: true,
            large_ai_enabled: true,
            large_ai_provider: LargeAiProviderType::BuiltInSmartSynthesizer,
            endpoint_url: "http://localhost:11434".to_string(),
            api_key: String::new(),
            model_name: "qwen2.5-coder:7b".to_string(),
            require_script_review: true,
            block_outside_workspace: true,
            temperature: 0.2,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub language: Language,
    pub theme: ThemeColors,
    pub custom_themes: Vec<ThemeColors>,
    pub layout: LayoutConfig,
    pub menubar: MenuBarConfig,
    pub ai: AiConfig,
    pub bookmarks: Vec<PathBuf>,
    /// Set by [`Self::load_from`] when the file at this path could not be read or parsed
    /// and could not be backed up either. [`Self::save_to`] then refuses to write that
    /// path, so the user's only copy of their settings is never replaced by defaults.
    #[serde(skip)]
    pub save_blocked_for: Option<PathBuf>,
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
            theme: ThemeColors::material_you_dark(),
            custom_themes: Vec::new(),
            layout: LayoutConfig::default(),
            menubar: MenuBarConfig::default(),
            ai: AiConfig::default(),
            bookmarks,
            save_blocked_for: None,
        }
    }
}

impl AppConfig {
    pub fn config_file_path() -> PathBuf {
        if let Some(proj_dirs) = dirs::config_dir() {
            proj_dirs.join("ai-file-manager").join("config.json")
        } else {
            PathBuf::from(".ai_fm_config.json")
        }
    }

    pub fn load() -> Self {
        Self::load_from(&Self::config_file_path())
    }

    /// Loads the config at `path`. A missing file gives the defaults. A file that exists
    /// but cannot be read or parsed is first copied to a backup (see [`Self::backup_path`])
    /// so the next save, which writes the defaults, does not destroy the user's settings.
    /// If that backup cannot be made, saving to `path` is blocked for this session
    /// (see [`Self::save_blocked_reason`]).
    pub fn load_from(path: &Path) -> Self {
        let data = match std::fs::read(path) {
            Ok(data) => data,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            Err(_) => return Self::defaults_after_failed_load(path),
        };
        match serde_json::from_slice::<Self>(&data) {
            Ok(mut cfg) => {
                if cfg.menubar.sections.is_empty() || cfg.menubar.toolbar_items.is_empty() {
                    cfg.menubar = MenuBarConfig::default();
                }
                cfg
            }
            Err(_) => Self::defaults_after_failed_load(path),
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
        let first = path.with_file_name(format!("{}.bak", name));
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
                format!("{}.{}.bak", name, secs)
            } else {
                format!("{}.{}-{}.bak", name, secs, n)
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
        let prefix = format!("{}.", name);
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
    fn create_backup_file(dest: &Path) -> std::io::Result<std::fs::File> {
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dest)
    }

    pub fn save(&self) -> Result<(), String> {
        self.save_to(&Self::config_file_path())
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if self.save_blocked_for.as_deref() == Some(path) {
            return Err(self.save_blocked_reason().unwrap_or_default());
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        write_file_atomically(path, json.as_bytes())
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
/// - On Windows `rename` replaces an existing file (`MoveFileExW` with
///   `MOVEFILE_REPLACE_EXISTING`). It fails while another process holds the file open
///   without delete sharing (an editor or a virus scanner), so that case is retried a
///   few times before giving up.
pub fn write_file_atomically(path: &Path, data: &[u8]) -> Result<(), String> {
    use std::io::Write;

    let target = match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            std::fs::canonicalize(path).map_err(|e| e.to_string())?
        }
        _ => path.to_path_buf(),
    };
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
    let mut tmp = tempfile::Builder::new()
        .prefix(&format!(".{}.", name))
        .suffix(".tmp")
        .tempfile_in(&dir)
        .map_err(|e| e.to_string())?;
    tmp.write_all(data)
        .and_then(|_| tmp.as_file().sync_all())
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
                let retry =
                    attempt < attempts && e.error.kind() == std::io::ErrorKind::PermissionDenied;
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

/// Makes a rename durable on Unix by syncing the directory entry. Best effort.
fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
