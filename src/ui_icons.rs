use crate::lucide;
use eframe::egui::{self, Color32, Pos2, Rounding, Sense, Vec2};

/// Icons the app draws. Each one is a Lucide icon (ISC licence) shipped in
/// `assets/icons/lucide` and painted by [`lucide::paint`], so every screen
/// uses the same 24-grid, round-capped line style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VectorIcon {
    Back,
    Forward,
    UpDir,
    Refresh,
    NewFolder,
    NewFile,
    Copy,
    Move,
    Rename,
    Delete,
    PreviewEye,
    Search,
    SyncDirs,
    CompareDiff,
    ChecksumHash,
    ArchiveZip,
    AiOrganize,
    AiRename,
    AiConflict,
    AiModelHub,
    AiSidebar,
    Terminal,
    NewWindow,
    SinglePane,
    DualPane,
    LabelsToggle,
    CustomizeSliders,
    ThemePalette,
    BookmarkStar,
    DriveDisk,
    PinLock,
    PinUnlock,
    CloseX,
    Plus,
    CustomBolt,
    TriplePane,
    PanelLeft,
    Home,
    Download,
    Desktop,
    Folder,
    FolderOpen,
    File,
    FileText,
    FileCode,
    FileSearch,
    Sheet,
    Image,
    Music,
    Film,
    Archive,
    Package,
    Sparkles,
    Settings,
    ChevronLeft,
    ChevronRight,
    ChevronDown,
    ChevronUp,
    Check,
    CircleCheck,
    CircleX,
    CircleMinus,
    Info,
    Alert,
    Plug,
    Shield,
    Key,
    Lock,
    More,
    Undo,
    Cloud,
    Pencil,
    ExternalLink,
    Grid,
    List,
    Sun,
    Moon,
    Bot,
    Script,
    ScanText,
    Minus,
    Brain,
}

impl VectorIcon {
    /// Every icon, for tests and the notices screen.
    pub const ALL: &'static [VectorIcon] = &[
        VectorIcon::Back,
        VectorIcon::Forward,
        VectorIcon::UpDir,
        VectorIcon::Refresh,
        VectorIcon::NewFolder,
        VectorIcon::NewFile,
        VectorIcon::Copy,
        VectorIcon::Move,
        VectorIcon::Rename,
        VectorIcon::Delete,
        VectorIcon::PreviewEye,
        VectorIcon::Search,
        VectorIcon::SyncDirs,
        VectorIcon::CompareDiff,
        VectorIcon::ChecksumHash,
        VectorIcon::ArchiveZip,
        VectorIcon::AiOrganize,
        VectorIcon::AiRename,
        VectorIcon::AiConflict,
        VectorIcon::AiModelHub,
        VectorIcon::AiSidebar,
        VectorIcon::Terminal,
        VectorIcon::NewWindow,
        VectorIcon::SinglePane,
        VectorIcon::DualPane,
        VectorIcon::LabelsToggle,
        VectorIcon::CustomizeSliders,
        VectorIcon::ThemePalette,
        VectorIcon::BookmarkStar,
        VectorIcon::DriveDisk,
        VectorIcon::PinLock,
        VectorIcon::PinUnlock,
        VectorIcon::CloseX,
        VectorIcon::Plus,
        VectorIcon::CustomBolt,
        VectorIcon::TriplePane,
        VectorIcon::PanelLeft,
        VectorIcon::Home,
        VectorIcon::Download,
        VectorIcon::Desktop,
        VectorIcon::Folder,
        VectorIcon::FolderOpen,
        VectorIcon::File,
        VectorIcon::FileText,
        VectorIcon::FileCode,
        VectorIcon::FileSearch,
        VectorIcon::Sheet,
        VectorIcon::Image,
        VectorIcon::Music,
        VectorIcon::Film,
        VectorIcon::Archive,
        VectorIcon::Package,
        VectorIcon::Sparkles,
        VectorIcon::Settings,
        VectorIcon::ChevronLeft,
        VectorIcon::ChevronRight,
        VectorIcon::ChevronDown,
        VectorIcon::ChevronUp,
        VectorIcon::Check,
        VectorIcon::CircleCheck,
        VectorIcon::CircleX,
        VectorIcon::CircleMinus,
        VectorIcon::Info,
        VectorIcon::Alert,
        VectorIcon::Plug,
        VectorIcon::Shield,
        VectorIcon::Key,
        VectorIcon::Lock,
        VectorIcon::More,
        VectorIcon::Undo,
        VectorIcon::Cloud,
        VectorIcon::Pencil,
        VectorIcon::ExternalLink,
        VectorIcon::Grid,
        VectorIcon::List,
        VectorIcon::Sun,
        VectorIcon::Moon,
        VectorIcon::Bot,
        VectorIcon::Script,
        VectorIcon::ScanText,
        VectorIcon::Minus,
        VectorIcon::Brain,
    ];

    /// Name of the Lucide file this icon is drawn from.
    pub fn lucide_name(self) -> &'static str {
        match self {
            VectorIcon::Back => "arrow-left",
            VectorIcon::Forward => "arrow-right",
            VectorIcon::UpDir => "arrow-up",
            VectorIcon::Refresh => "refresh-cw",
            VectorIcon::NewFolder => "folder-plus",
            VectorIcon::NewFile => "file-plus",
            VectorIcon::Copy => "copy",
            VectorIcon::Move => "folder-input",
            VectorIcon::Rename => "pencil-line",
            VectorIcon::Delete => "trash-2",
            VectorIcon::PreviewEye => "eye",
            VectorIcon::Search => "search",
            VectorIcon::SyncDirs => "folder-sync",
            VectorIcon::CompareDiff => "git-compare",
            VectorIcon::ChecksumHash => "hash",
            VectorIcon::ArchiveZip => "file-archive",
            VectorIcon::AiOrganize => "wand-sparkles",
            VectorIcon::AiRename => "text-cursor-input",
            VectorIcon::AiConflict => "files",
            VectorIcon::AiModelHub => "cpu",
            VectorIcon::AiSidebar => "panel-right",
            VectorIcon::Terminal => "square-terminal",
            VectorIcon::NewWindow => "app-window",
            VectorIcon::SinglePane => "square",
            VectorIcon::DualPane => "columns-2",
            VectorIcon::LabelsToggle => "tag",
            VectorIcon::CustomizeSliders => "sliders-horizontal",
            VectorIcon::ThemePalette => "palette",
            VectorIcon::BookmarkStar => "star",
            VectorIcon::DriveDisk => "hard-drive",
            VectorIcon::PinLock => "pin",
            VectorIcon::PinUnlock => "pin-off",
            VectorIcon::CloseX => "x",
            VectorIcon::Plus => "plus",
            VectorIcon::CustomBolt => "zap",
            VectorIcon::TriplePane => "columns-3",
            VectorIcon::PanelLeft => "panel-left",
            VectorIcon::Home => "house",
            VectorIcon::Download => "download",
            VectorIcon::Desktop => "monitor",
            VectorIcon::Folder => "folder",
            VectorIcon::FolderOpen => "folder-open",
            VectorIcon::File => "file",
            VectorIcon::FileText => "file-text",
            VectorIcon::FileCode => "file-code",
            VectorIcon::FileSearch => "file-search",
            VectorIcon::Sheet => "sheet",
            VectorIcon::Image => "image",
            VectorIcon::Music => "music",
            VectorIcon::Film => "film",
            VectorIcon::Archive => "archive",
            VectorIcon::Package => "package",
            VectorIcon::Sparkles => "sparkles",
            VectorIcon::Settings => "settings",
            VectorIcon::ChevronLeft => "chevron-left",
            VectorIcon::ChevronRight => "chevron-right",
            VectorIcon::ChevronDown => "chevron-down",
            VectorIcon::ChevronUp => "chevron-up",
            VectorIcon::Check => "check",
            VectorIcon::CircleCheck => "circle-check",
            VectorIcon::CircleX => "circle-x",
            VectorIcon::CircleMinus => "circle-minus",
            VectorIcon::Info => "info",
            VectorIcon::Alert => "triangle-alert",
            VectorIcon::Plug => "plug",
            VectorIcon::Shield => "shield",
            VectorIcon::Key => "key-round",
            VectorIcon::Lock => "lock",
            VectorIcon::More => "ellipsis",
            VectorIcon::Undo => "undo-2",
            VectorIcon::Cloud => "cloud",
            VectorIcon::Pencil => "pencil",
            VectorIcon::ExternalLink => "external-link",
            VectorIcon::Grid => "layout-grid",
            VectorIcon::List => "list",
            VectorIcon::Sun => "sun",
            VectorIcon::Moon => "moon",
            VectorIcon::Bot => "bot",
            VectorIcon::Script => "scroll-text",
            VectorIcon::ScanText => "scan-text",
            VectorIcon::Minus => "minus",
            VectorIcon::Brain => "brain-circuit",
        }
    }
}

/// Paints `icon` inside a square of side `size` centered at `center`.
pub fn paint_vector_icon(
    painter: &egui::Painter,
    center: Pos2,
    size: f32,
    icon: VectorIcon,
    color: Color32,
) {
    lucide::paint(painter, center, size, icon.lucide_name(), color);
}

/// Allocates a `size` square in the layout and paints `icon` in it.
pub fn icon(ui: &mut egui::Ui, icon: VectorIcon, size: f32, color: Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    if ui.is_rect_visible(rect) {
        paint_vector_icon(ui.painter(), rect.center(), size, icon, color);
    }
    response
}

/// Renders a modern File Explorer button:
/// - **Borderless by default** (smooth subtle hover/active background, no heavy box outline when idle).
/// - **Icon-only or Icon + Label** controlled by `show_label`.
/// - **Rich hover tooltip** that always displays the full feature title, shortcut badge, and description so hiding labels never sacrifices discoverability.
#[allow(clippy::too_many_arguments)]
pub fn explorer_action_button(
    ui: &mut egui::Ui,
    icon: VectorIcon,
    label: &str,
    shortcut: &str,
    description: &str,
    show_label: bool,
    borderless: bool,
    // `Some` when this button is a toggle and whether it is on. `None` for a
    // plain button, which a screen reader must not announce as pressed.
    toggled: Option<bool>,
    icon_tint: Option<Color32>,
) -> egui::Response {
    let font_id = egui::TextStyle::Button.resolve(ui.style());
    let text_color = ui.visuals().text_color();
    let icon_color = icon_tint.unwrap_or(text_color);

    let icon_side = 15.0_f32;
    let btn_height = 28.0_f32;

    let (desired_size, galley_opt) = if show_label && !label.is_empty() {
        let galley = ui
            .painter()
            .layout_no_wrap(label.to_string(), font_id, text_color);
        let w = 10.0 + icon_side + 6.0 + galley.size().x + 10.0;
        (Vec2::new(w, btn_height), Some(galley))
    } else {
        (Vec2::new(btn_height, btn_height), None)
    };

    let (rect, resp) = ui.allocate_exact_size(desired_size, Sense::click());
    // Its name also when only the icon is shown. A plain button is not a toggle.
    crate::ui_kit::speak_as(&resp, egui::WidgetType::Button, label, toggled);
    let is_active = toggled.unwrap_or(false);

    if ui.is_rect_visible(rect) {
        let visuals = ui.style().interact(&resp);
        let rounding = Rounding::same(6.0);

        if is_active {
            ui.painter()
                .rect_filled(rect, rounding, ui.visuals().selection.bg_fill);
            if !borderless {
                ui.painter()
                    .rect_stroke(rect, rounding, ui.visuals().selection.stroke);
            }
        } else if resp.is_pointer_button_down_on() {
            ui.painter()
                .rect_filled(rect, rounding, ui.visuals().widgets.active.bg_fill);
        } else if resp.hovered() {
            ui.painter()
                .rect_filled(rect, rounding, ui.visuals().widgets.hovered.bg_fill);
        } else if !borderless {
            ui.painter()
                .rect_filled(rect, rounding, ui.visuals().widgets.inactive.bg_fill);
            ui.painter().rect_stroke(rect, rounding, visuals.bg_stroke);
        }

        if let Some(galley) = galley_opt {
            let icon_center = Pos2::new(rect.left() + 10.0 + icon_side * 0.5, rect.center().y);
            paint_vector_icon(ui.painter(), icon_center, icon_side, icon, icon_color);
            let text_pos = Pos2::new(
                rect.left() + 10.0 + icon_side + 6.0,
                rect.center().y - galley.size().y * 0.5,
            );
            ui.painter().galley(text_pos, galley, text_color);
        } else {
            paint_vector_icon(ui.painter(), rect.center(), icon_side, icon, icon_color);
        }
    }

    // Always attach a rich, informative tooltip on hover so icon-only mode is 100% self-explanatory
    resp.on_hover_ui(|ui| {
        ui.set_max_width(280.0);
        ui.horizontal(|ui| {
            ui.strong(label);
            if !shortcut.is_empty() {
                ui.colored_label(ui.visuals().hyperlink_color, format!("[{}]", shortcut));
            }
        });
        if !description.is_empty() {
            ui.small(description);
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An icon-only toolbar button is named by its label, which is otherwise only
    /// in its tooltip.
    #[test]
    fn an_icon_only_button_has_its_label_as_its_name() {
        use egui::accesskit::{Role, Toggled};
        let ctx = egui::Context::default();
        let heard = crate::ui_kit::heard(&ctx, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                explorer_action_button(
                    ui,
                    VectorIcon::Copy,
                    "복사",
                    "Ctrl+C",
                    "선택한 항목 복사",
                    false,
                    true,
                    None,
                    None,
                );
                explorer_action_button(
                    ui,
                    VectorIcon::PreviewEye,
                    "미리보기",
                    "",
                    "",
                    true,
                    true,
                    Some(true),
                    None,
                );
            });
        });
        assert!(
            heard.contains(&(Role::Button, "복사".into(), None)),
            "a plain button is not a toggle: {heard:?}"
        );
        assert!(
            heard.contains(&(Role::Button, "미리보기".into(), Some(Toggled::True))),
            "{heard:?}"
        );
    }

    #[test]
    fn every_icon_has_a_shipped_lucide_file() {
        let mut names = std::collections::HashSet::new();
        for icon in VectorIcon::ALL {
            assert!(lucide::lines(icon.lucide_name()).is_some(), "{icon:?}");
            assert!(names.insert(icon.lucide_name()), "{icon:?} shares a file");
        }
        // Every shipped file is used, so the assets hold nothing dead.
        assert_eq!(names.len(), lucide::ICONS.len());
    }
}
