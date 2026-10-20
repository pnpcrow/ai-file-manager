use serde::{Deserialize, Serialize};
use std::path::PathBuf;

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

#[derive(Debug, Clone, Serialize, Deserialize)]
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
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            pane_orientation: PaneOrientation::HorizontalDual,
            ai_sidebar_position: DockPosition::Right,
            ai_sidebar_width: 360.0,
            tty_position: DockPosition::Bottom,
            tty_height: 210.0,
            show_toolbar: true,
            show_drive_bar: true,
            show_breadcrumbs: true,
            show_function_key_bar: true,
            show_status_bar: true,
            show_hidden_files: false,
            show_ext_column: true,
            show_size_column: true,
            show_date_column: true,
            show_category_column: true,
            split_ratio: 0.5,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Needle3Mode {
    EmbeddedFastModel,
    LocalWeightsFile,
    HybridEnsemble,
}

impl Default for Needle3Mode {
    fn default() -> Self {
        Self::EmbeddedFastModel
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiConfig {
    pub needle3_enabled: bool,
    pub needle3_mode: Needle3Mode,
    pub needle3_weights_path: String,
    pub needle3_confidence_threshold: f32,
    pub needle3_auto_conflict_check: bool,

    pub large_ai_enabled: bool,
    pub large_ai_provider: LargeAiProviderType,
    pub endpoint_url: String,
    pub api_key: String,
    pub model_name: String,
    pub require_script_review: bool,
    pub block_outside_workspace: bool,
    pub temperature: f32,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            needle3_enabled: true,
            needle3_mode: Needle3Mode::EmbeddedFastModel,
            needle3_weights_path: "models/needle3-mini-q4.onnx".to_string(),
            needle3_confidence_threshold: 0.65,
            needle3_auto_conflict_check: true,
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
pub struct AppConfig {
    pub language: Language,
    pub theme: ThemeColors,
    pub custom_themes: Vec<ThemeColors>,
    pub layout: LayoutConfig,
    pub ai: AiConfig,
    pub bookmarks: Vec<PathBuf>,
}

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
            ai: AiConfig::default(),
            bookmarks,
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
        let path = Self::config_file_path();
        if let Ok(data) = std::fs::read_to_string(&path) {
            if let Ok(cfg) = serde_json::from_str::<Self>(&data) {
                return cfg;
            }
        }
        Self::default()
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::config_file_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&path, json).map_err(|e| e.to_string())
    }
}
