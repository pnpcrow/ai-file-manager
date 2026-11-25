use crate::config::{
    AppConfig, CustomMenuCommandType, CustomMenuEntry, DockPosition, LayoutConfig, MenuBarConfig,
    PaneOrientation, ThemeColors, ToolbarActionKind,
};
use crate::i18n::I18n;
use eframe::egui;

pub struct ThemeEngine;

/// The theme to switch to when `config` follows the system theme and `system` (the
/// operating system's setting, if known) asks for the other built-in theme.
pub fn system_theme_change(config: &AppConfig, system: Option<egui::Theme>) -> Option<ThemeColors> {
    if !config.theme_follows_system {
        return None;
    }
    let wanted = match system? {
        egui::Theme::Dark => ThemeColors::default_dark(),
        egui::Theme::Light => ThemeColors::default_light(),
    };
    (config.theme.name != wanted.name || config.theme.is_dark != wanted.is_dark).then_some(wanted)
}

/// A theme picked or edited in the theme editor is the user's choice: stop following
/// the system's light or dark setting when `config.theme` differs from `before` (its
/// JSON when the editor's frame began). Layout or menu edits keep following.
fn stop_following_if_theme_changed(config: &mut AppConfig, before: Option<&serde_json::Value>) {
    if serde_json::to_value(&config.theme).ok().as_ref() != before {
        config.theme_follows_system = false;
    }
}

impl ThemeEngine {
    pub fn to_color32(rgb: [u8; 3]) -> egui::Color32 {
        egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2])
    }

    /// Sets egui's style from `theme` through the design system's palette (see
    /// [`crate::ui_kit::Palette::from_theme`]), so every screen, also the ones the
    /// mockups do not show, gets the same colours, radii and spacing.
    pub fn apply_theme(ctx: &egui::Context, theme: &ThemeColors) {
        let p = crate::ui_kit::Palette::from_theme(theme);
        crate::ui_kit::install(ctx, p);
        let mut style = (*ctx.style()).clone();
        style.visuals = Self::visuals(theme, &p);

        let s = &mut style.spacing;
        // A 4 px grid: 6 between items, 8 between an icon and its label.
        s.item_spacing = egui::vec2(theme.item_spacing + 2.0, theme.item_spacing);
        s.button_padding = egui::vec2(10.0, 4.0);
        s.interact_size.y = 26.0;
        s.icon_spacing = 8.0;
        s.window_margin = egui::Margin::same(14.0);
        s.menu_margin = egui::Margin::same(6.0);
        s.indent = 16.0;
        s.combo_height = 260.0;

        let base = theme.font_size.clamp(10.0, 24.0);
        let strong = crate::fonts::strong(ctx);
        let prop = egui::FontFamily::Proportional;
        let styles = [
            (egui::TextStyle::Body, base, prop.clone()),
            (egui::TextStyle::Button, base - 0.5, prop.clone()),
            (egui::TextStyle::Small, (base - 1.5).max(9.0), prop),
            (
                egui::TextStyle::Monospace,
                (base - 1.0).max(10.0),
                egui::FontFamily::Monospace,
            ),
            (egui::TextStyle::Heading, base + 3.0, strong),
        ];
        for (text_style, size, family) in styles {
            style
                .text_styles
                .insert(text_style, egui::FontId::new(size, family));
        }
        // egui keeps a light and a dark style and picks one by its theme setting,
        // which follows the system by default; pinning it to the theme's kind keeps
        // this style when the system's setting changes.
        ctx.set_theme(if theme.is_dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        ctx.set_style(style);
    }

    /// egui's colours for `theme`, whose design palette is `p`.
    fn visuals(theme: &ThemeColors, p: &crate::ui_kit::Palette) -> egui::Visuals {
        let mut v = if theme.is_dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        v.panel_fill = p.bg_surface;
        v.window_fill = p.bg_elevated;
        v.extreme_bg_color = p.bg_subtle;
        v.faint_bg_color = p.bg_subtle;
        v.code_bg_color = p.bg_subtle;
        v.override_text_color = Some(p.text);
        v.hyperlink_color = p.accent_text;
        v.warn_fg_color = p.warning;
        v.error_fg_color = p.danger;

        let r = theme.corner_radius.clamp(0.0, 14.0);
        v.window_rounding = egui::Rounding::same((r + 5.0).min(16.0));
        v.menu_rounding = egui::Rounding::same((r + 1.0).min(14.0));
        v.window_stroke = egui::Stroke::new(1.0_f32, p.border);
        // Modal shadow of the notes: light y12 blur32 14 %, dark y16 blur40 50 %.
        let (y, blur, alpha) = if theme.is_dark {
            (16.0, 40.0, 128)
        } else {
            (12.0, 32.0, 36)
        };
        v.window_shadow = egui::epaint::Shadow {
            offset: egui::vec2(0.0, y),
            blur,
            spread: 0.0,
            color: egui::Color32::from_black_alpha(alpha),
        };
        v.popup_shadow = egui::epaint::Shadow {
            offset: egui::vec2(0.0, 6.0),
            blur: 18.0,
            spread: 0.0,
            color: egui::Color32::from_black_alpha(alpha / 2),
        };

        // A selected row is bg-selected without a border; the text cursor is accent.
        v.selection.bg_fill = p.bg_selected;
        v.selection.stroke = egui::Stroke::new(1.0_f32, p.accent);
        v.text_cursor.stroke = egui::Stroke::new(1.5_f32, p.accent);

        let rounding = egui::Rounding::same(r);
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = p.bg_surface;
        w.noninteractive.weak_bg_fill = p.bg_subtle;
        w.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, p.border);
        w.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, p.text_2);
        w.noninteractive.rounding = rounding;

        // Buttons and inputs: a surface with the strong border; text in `text`.
        w.inactive.bg_fill = p.bg_subtle;
        w.inactive.weak_bg_fill = p.bg_elevated;
        w.inactive.bg_stroke = egui::Stroke::new(1.0_f32, p.border_strong);
        w.inactive.fg_stroke = egui::Stroke::new(1.0_f32, p.text);
        w.inactive.rounding = rounding;

        w.hovered.bg_fill = p.bg_hover;
        w.hovered.weak_bg_fill = p.bg_hover;
        w.hovered.bg_stroke = egui::Stroke::new(1.0_f32, p.border_strong);
        w.hovered.fg_stroke = egui::Stroke::new(1.0_f32, p.text);
        w.hovered.rounding = rounding;
        w.hovered.expansion = 0.0;

        w.active.bg_fill = p.bg_selected;
        w.active.weak_bg_fill = p.bg_selected;
        w.active.bg_stroke = egui::Stroke::new(1.0_f32, p.accent);
        w.active.fg_stroke = egui::Stroke::new(1.0_f32, p.text);
        w.active.rounding = rounding;
        w.active.expansion = 0.0;

        w.open.bg_fill = p.bg_hover;
        w.open.weak_bg_fill = p.bg_hover;
        w.open.bg_stroke = egui::Stroke::new(1.0_f32, p.border_strong);
        w.open.fg_stroke = egui::Stroke::new(1.0_f32, p.text);
        w.open.rounding = rounding;
        v
    }

    /// Draws a subtle outer border and handles 8-direction edge/corner resizing for chromeless windows (`with_decorations(false)`).
    pub fn render_chromeless_window_frame(ctx: &egui::Context, border_color: egui::Color32) {
        let screen_rect = ctx.screen_rect();
        let is_maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));

        // Crisp 1px outer frame border so chromeless windows stand out cleanly
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("chromeless_window_outer_border"),
        ));
        if !is_maximized {
            painter.rect_stroke(
                screen_rect.shrink(0.5),
                egui::Rounding::same(6.0),
                egui::Stroke::new(1.2_f32, border_color),
            );
        }

        if is_maximized {
            return;
        }

        // 8-direction edge and corner resize hit-testing
        let grab_margin = 5.0_f32;
        let corner_margin = 10.0_f32;
        if let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) {
            let left = (pos.x - screen_rect.left()).abs() <= grab_margin;
            let right = (screen_rect.right() - pos.x).abs() <= grab_margin;
            let top = (pos.y - screen_rect.top()).abs() <= grab_margin;
            let bottom = (screen_rect.bottom() - pos.y).abs() <= grab_margin;

            let c_left = (pos.x - screen_rect.left()).abs() <= corner_margin;
            let c_right = (screen_rect.right() - pos.x).abs() <= corner_margin;
            let c_top = (pos.y - screen_rect.top()).abs() <= corner_margin;
            let c_bottom = (screen_rect.bottom() - pos.y).abs() <= corner_margin;

            let resize_dir = if c_left && c_top {
                Some((
                    egui::ResizeDirection::NorthWest,
                    egui::CursorIcon::ResizeNwSe,
                ))
            } else if c_right && c_top {
                Some((
                    egui::ResizeDirection::NorthEast,
                    egui::CursorIcon::ResizeNeSw,
                ))
            } else if c_left && c_bottom {
                Some((
                    egui::ResizeDirection::SouthWest,
                    egui::CursorIcon::ResizeNeSw,
                ))
            } else if c_right && c_bottom {
                Some((
                    egui::ResizeDirection::SouthEast,
                    egui::CursorIcon::ResizeNwSe,
                ))
            } else if left {
                Some((egui::ResizeDirection::West, egui::CursorIcon::ResizeWest))
            } else if right {
                Some((egui::ResizeDirection::East, egui::CursorIcon::ResizeEast))
            } else if top {
                Some((egui::ResizeDirection::North, egui::CursorIcon::ResizeNorth))
            } else if bottom {
                Some((egui::ResizeDirection::South, egui::CursorIcon::ResizeSouth))
            } else {
                None
            };

            if let Some((dir, cursor)) = resize_dir {
                ctx.set_cursor_icon(cursor);
                if ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Primary)) {
                    ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
                }
            }
        }
    }

    /// Handles dragging and double-click maximize on a chromeless titlebar response.
    pub fn handle_titlebar_drag(ctx: &egui::Context, resp: &egui::Response) {
        if resp.double_clicked() {
            let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
        } else if resp.drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
    }
}

/// Whether `path` is named like a font file egui can read.
pub fn is_font_file_name(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| ["ttf", "otf", "ttc"].contains(&e.to_ascii_lowercase().as_str()))
}

pub struct ThemeLayoutEditorState {
    pub open: bool,
    pub active_tab: usize, // 0: Theme Editor, 1: Layout Editor, 2: Menu Bar & Toolbar Customizer, 3: JSON Import/Export
    pub custom_theme_name_input: String,
    pub json_buffer: String,
    pub status_message: String,
    // Custom Menu & Toolbar Item Builder state
    pub new_menu_label: String,
    pub new_menu_tooltip: String,
    pub new_menu_in_menubar: bool,
    pub new_menu_in_toolbar: bool,
    pub new_menu_cmd_kind: usize, // 0: BuiltInAction, 1: NavigateToPath, 2: ShellCommand
    pub new_menu_builtin_action: ToolbarActionKind,
    pub new_menu_param: String,
    /// The path typed in the font setting.
    pub font_path_input: String,
    /// A font change the app applies after this frame: `Some(None)` is Pretendard.
    pub font_request: Option<Option<std::path::PathBuf>>,
    /// The file selected in the explorer, set by the app before drawing.
    pub selected_file: Option<std::path::PathBuf>,
    /// The window that opened this studio (`CommanderWindow::window_id`).
    /// `None` when a test sets `open` with no window. Another window replaces
    /// it. When that window is gone, the app clears the studio.
    pub opener: Option<usize>,
}

impl Default for ThemeLayoutEditorState {
    fn default() -> Self {
        Self {
            open: false,
            active_tab: 0,
            custom_theme_name_input: String::new(),
            json_buffer: String::new(),
            status_message: String::new(),
            new_menu_label: String::new(),
            new_menu_tooltip: String::new(),
            new_menu_in_menubar: true,
            new_menu_in_toolbar: true,
            new_menu_cmd_kind: 0,
            new_menu_builtin_action: ToolbarActionKind::DirectorySync,
            new_menu_param: String::new(),
            font_path_input: String::new(),
            font_request: None,
            selected_file: None,
            opener: None,
        }
    }
}

fn tied_color(ui: &mut egui::Ui, text: &str, color: &mut [u8; 3]) -> bool {
    let label = ui.label(text);
    crate::ui_kit::labelled_by(ui.color_edit_button_srgb(color), label.id, text).changed()
}

fn tied_slider(
    ui: &mut egui::Ui,
    text: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    speed: f64,
) -> bool {
    let label = ui.label(text);
    // The number is its own box. Both it and the slider take their name from
    // the grid label. A caption on the slider would draw the words twice.
    // Pixel fields step by 1. Icon scale is a short range, so a step of 1
    // jumps it from the middle to one end; that one uses a hundredth of its range.
    let mut changed = false;
    ui.horizontal(|ui| {
        let slider = ui.add(egui::Slider::new(value, range.clone()).show_value(false));
        changed |= crate::ui_kit::labelled_by(slider, label.id, text).changed();
        let number = ui.add(egui::DragValue::new(value).range(range).speed(speed));
        changed |= crate::ui_kit::labelled_by(number, label.id, text).changed();
    });
    changed
}

impl ThemeLayoutEditorState {
    /// The window that opened the studio has closed.
    ///
    /// The studio closes and its typed drafts are dropped. A font path the
    /// user had not applied is not applied. Settings already saved stay in
    /// the config; this does not touch them.
    pub fn close_for_gone_opener(&mut self) {
        *self = Self::default();
    }

    pub fn render_window(
        &mut self,
        ctx: &egui::Context,
        config: &mut AppConfig,
        inert: bool,
    ) -> bool {
        if !self.open {
            return false;
        }

        let mut changed = false;
        let theme_before = serde_json::to_value(&config.theme).ok();
        let i18n = &I18n::new(config.language);
        let win_title = i18n.pick([
            "🎛 인터페이스 · 메뉴바 · 테마 편집 스튜디오 (UI & Menu Customizer)",
            "🎛 UI, Menu Bar & Theme Studio",
            "🎛 UI・メニューバー・テーマ スタジオ",
            "🎛 界面、菜单栏与主题工作室",
            "🎛 Estudio de interfaz, menús y tema",
            "🎛 Oberflächen-, Menü- und Design-Studio",
        ]);

        let mut open = self.open;
        egui::Window::new(win_title)
            .open(&mut open)
            .resizable(true)
            .default_size([720.0, 600.0])
            .enabled(!inert)
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .selectable_label(
                            self.active_tab == 0,
                            i18n.pick([
                                "🎨 테마 & 스타일",
                                "🎨 Theme & Style",
                                "🎨 テーマとスタイル",
                                "🎨 主题与样式",
                                "🎨 Tema y estilo",
                                "🎨 Design und Stil",
                            ]),
                        )
                        .clicked()
                    {
                        self.active_tab = 0;
                    }
                    if ui
                        .selectable_label(
                            self.active_tab == 1,
                            i18n.pick([
                                "📐 레이아웃 & 버튼 디자인",
                                "📐 Layout & Button Style",
                                "📐 レイアウトとボタンスタイル",
                                "📐 布局与按钮样式",
                                "📐 Diseño y estilo de botones",
                                "📐 Layout und Schaltflächenstil",
                            ]),
                        )
                        .clicked()
                    {
                        self.active_tab = 1;
                    }
                    if ui
                        .selectable_label(
                            self.active_tab == 2,
                            i18n.pick([
                                "🎛 메뉴바 & 툴바 구성 편집",
                                "🎛 Customize Menu Bar & Toolbar",
                                "🎛 メニューバーとツールバーを編集",
                                "🎛 自定义菜单栏和工具栏",
                                "🎛 Personalizar barra de menús y herramientas",
                                "🎛 Menü- und Symbolleiste anpassen",
                            ]),
                        )
                        .clicked()
                    {
                        self.active_tab = 2;
                    }
                    if ui
                        .selectable_label(
                            self.active_tab == 3,
                            i18n.pick([
                                "💾 JSON 내보내기/가져오기",
                                "💾 JSON Export/Import",
                                "💾 JSON エクスポート/インポート",
                                "💾 JSON 导出/导入",
                                "💾 Exportar/importar JSON",
                                "💾 JSON-Export/-Import",
                            ]),
                        )
                        .clicked()
                    {
                        self.active_tab = 3;
                        if self.json_buffer.is_empty() {
                            self.json_buffer =
                                serde_json::to_string_pretty(&config.theme).unwrap_or_default();
                        }
                    }
                });
                ui.separator();

                egui::ScrollArea::vertical().show(ui, |ui| match self.active_tab {
                    0 => {
                        if self.render_theme_tab(ui, config, i18n) {
                            changed = true;
                        }
                    }
                    1 => {
                        if self.render_layout_tab(ui, &mut config.layout, i18n) {
                            changed = true;
                        }
                    }
                    2 => {
                        if self.render_menubar_customizer_tab(ui, config, i18n) {
                            changed = true;
                        }
                    }
                    3 => {
                        if self.render_json_tab(ui, config, i18n) {
                            changed = true;
                        }
                    }
                    _ => {}
                });

                if !self.status_message.is_empty() {
                    ui.separator();
                    ui.colored_label(
                        ThemeEngine::to_color32(config.theme.accent),
                        &self.status_message,
                    );
                }
            });

        self.open = open;
        if changed {
            stop_following_if_theme_changed(config, theme_before.as_ref());
            ThemeEngine::apply_theme(ctx, &config.theme);
            let _ = config.save();
        }
        changed
    }

    /// The font setting: the font in use, a path to type or the file selected in the
    /// explorer, and the way back to Pretendard. The app applies the request after this
    /// frame (see `AiCommanderApp::apply_fonts`) and checks the file before using it.
    fn render_font_section(&mut self, ui: &mut egui::Ui, config: &AppConfig) {
        let i18n = crate::i18n::I18n::new(config.language);
        crate::ui_kit::title(ui, i18n.font_section(), Some(i18n.font_default_note()));
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.label(i18n.font_in_use());
            let current = match &config.ui_font {
                Some(p) => p.display().to_string(),
                None => i18n.font_builtin().to_string(),
            };
            ui.label(egui::RichText::new(current).monospace());
        });
        ui.horizontal(|ui| {
            let path = ui.add(
                egui::TextEdit::singleline(&mut self.font_path_input)
                    .hint_text(i18n.font_path_hint())
                    .desired_width(320.0),
            );
            crate::ui_kit::name_if_empty(&path, i18n.font_path_hint());
            let typed = self.font_path_input.trim();
            if crate::ui_kit::primary_button(ui, !typed.is_empty(), i18n.font_apply()).clicked() {
                self.font_request = Some(Some(std::path::PathBuf::from(typed)));
            }
        });
        ui.horizontal(|ui| {
            let font = self.selected_file.clone().filter(|p| is_font_file_name(p));
            let r = ui.add_enabled(font.is_some(), egui::Button::new(i18n.font_use_selected()));
            let r = r.on_disabled_hover_text(i18n.font_no_selection());
            if r.clicked() {
                if let Some(p) = font {
                    self.font_path_input = p.display().to_string();
                    self.font_request = Some(Some(p));
                }
            }
            if ui
                .add_enabled(
                    config.ui_font.is_some(),
                    egui::Button::new(i18n.font_reset()),
                )
                .clicked()
            {
                self.font_request = Some(None);
            }
        });
    }

    fn render_theme_tab(&mut self, ui: &mut egui::Ui, config: &mut AppConfig, i18n: &I18n) -> bool {
        let mut changed = false;
        self.render_font_section(ui, config);
        ui.separator();

        if ui
            .checkbox(&mut config.theme_follows_system, i18n.theme_follow_system())
            .changed()
        {
            changed = true;
        }

        ui.label(i18n.pick([
            "프리셋 테마 선택:",
            "Select Theme Preset:",
            "テーマのプリセットを選択:",
            "选择主题预设:",
            "Elegir tema predefinido:",
            "Design-Vorlage wählen:",
        ]));
        ui.horizontal_wrapped(|ui| {
            for preset in ThemeColors::presets() {
                let selected = config.theme.name == preset.name;
                if ui.selectable_label(selected, &preset.name).clicked() {
                    config.theme = preset;
                    changed = true;
                }
            }
            for custom in config.custom_themes.clone() {
                let selected = config.theme.name == custom.name;
                if ui
                    .selectable_label(selected, format!("★ {}", custom.name))
                    .clicked()
                {
                    config.theme = custom;
                    changed = true;
                }
            }
        });

        ui.separator();
        ui.heading(i18n.pick([
            "세부 색상 및 크기 실시간 편집",
            "Live Color & Dimension Editor",
            "色とサイズのライブ編集",
            "实时编辑颜色和尺寸",
            "Editor en vivo de colores y medidas",
            "Farben und Maße live bearbeiten",
        ]));

        egui::Grid::new("theme_color_grid")
            .num_columns(4)
            .spacing([16.0, 8.0])
            .striped(true)
            .show(ui, |ui| {
                let theme_name = i18n.pick([
                    "테마 이름",
                    "Theme Name",
                    "テーマ名",
                    "主题名称",
                    "Nombre del tema",
                    "Designname",
                ]);
                let theme_name_label = ui.label(theme_name);
                changed |= crate::ui_kit::labelled_by(
                    ui.text_edit_singleline(&mut config.theme.name),
                    theme_name_label.id,
                    theme_name,
                )
                .changed();
                let dark = i18n.pick([
                    "다크 모드 기반",
                    "Dark Mode Base",
                    "ダークモードベース",
                    "基于深色模式",
                    "Base de modo oscuro",
                    "Dunkler Modus als Basis",
                ]);
                ui.label(dark);
                let dark_box = ui.checkbox(&mut config.theme.is_dark, "");
                changed |= crate::ui_kit::named(
                    dark_box,
                    egui::WidgetType::Checkbox,
                    dark,
                    Some(config.theme.is_dark),
                )
                .changed();
                ui.end_row();

                changed |= tied_color(
                    ui,
                    i18n.pick([
                        "기본 배경색",
                        "Primary BG",
                        "メイン背景色",
                        "主背景色",
                        "Fondo principal",
                        "Haupthintergrund",
                    ]),
                    &mut config.theme.bg_primary,
                );
                changed |= tied_color(
                    ui,
                    i18n.pick([
                        "보조 배경색",
                        "Secondary BG",
                        "サブ背景色",
                        "次背景色",
                        "Fondo secundario",
                        "Zweiter Hintergrund",
                    ]),
                    &mut config.theme.bg_secondary,
                );
                ui.end_row();

                changed |= tied_color(
                    ui,
                    i18n.pick([
                        "패널 배경색",
                        "Panel BG",
                        "パネル背景色",
                        "面板背景色",
                        "Fondo del panel",
                        "Bereichshintergrund",
                    ]),
                    &mut config.theme.bg_panel,
                );
                changed |= tied_color(
                    ui,
                    i18n.pick([
                        "선택 항목 배경",
                        "Selected BG",
                        "選択項目の背景",
                        "选中项背景",
                        "Fondo seleccionado",
                        "Auswahlhintergrund",
                    ]),
                    &mut config.theme.bg_selected,
                );
                ui.end_row();

                changed |= tied_color(
                    ui,
                    i18n.pick([
                        "마우스 오버 배경",
                        "Hover BG",
                        "ホバー時の背景",
                        "悬停背景",
                        "Fondo al pasar el ratón",
                        "Hintergrund beim Überfahren",
                    ]),
                    &mut config.theme.bg_hover,
                );
                changed |= tied_color(
                    ui,
                    i18n.pick([
                        "강조색 (Accent)",
                        "Accent Color",
                        "アクセントカラー",
                        "强调色",
                        "Color de acento",
                        "Akzentfarbe",
                    ]),
                    &mut config.theme.accent,
                );
                ui.end_row();

                changed |= tied_color(
                    ui,
                    i18n.pick([
                        "기본 텍스트 색상",
                        "Primary Text",
                        "メインテキスト色",
                        "主文字颜色",
                        "Texto principal",
                        "Haupttext",
                    ]),
                    &mut config.theme.text_primary,
                );
                changed |= tied_color(
                    ui,
                    i18n.pick([
                        "보조 텍스트 색상",
                        "Secondary Text",
                        "サブテキスト色",
                        "次文字颜色",
                        "Texto secundario",
                        "Nebentext",
                    ]),
                    &mut config.theme.text_secondary,
                );
                ui.end_row();

                changed |= tied_color(
                    ui,
                    i18n.pick([
                        "테두리 색상",
                        "Border Color",
                        "枠線の色",
                        "边框颜色",
                        "Color del borde",
                        "Rahmenfarbe",
                    ]),
                    &mut config.theme.border,
                );
                changed |= tied_color(
                    ui,
                    i18n.pick([
                        "성공 표시 색상",
                        "Success Color",
                        "成功の色",
                        "成功颜色",
                        "Color de éxito",
                        "Erfolgsfarbe",
                    ]),
                    &mut config.theme.success,
                );
                ui.end_row();

                changed |= tied_color(
                    ui,
                    i18n.pick([
                        "경고 표시 색상",
                        "Warning Color",
                        "警告の色",
                        "警告颜色",
                        "Color de advertencia",
                        "Warnfarbe",
                    ]),
                    &mut config.theme.warning,
                );
                changed |= tied_color(
                    ui,
                    i18n.pick([
                        "위험/오류 색상",
                        "Danger Color",
                        "危険・エラーの色",
                        "危险/错误颜色",
                        "Color de peligro",
                        "Gefahrenfarbe",
                    ]),
                    &mut config.theme.danger,
                );
                ui.end_row();
            });

        ui.separator();
        egui::Grid::new("theme_metrics_grid")
            .num_columns(2)
            .spacing([16.0, 8.0])
            .show(ui, |ui| {
                changed |= tied_slider(
                    ui,
                    i18n.pick([
                        "기본 글꼴 크기 (px)",
                        "Font Size (px)",
                        "フォントサイズ (px)",
                        "字体大小 (px)",
                        "Tamaño de letra (px)",
                        "Schriftgröße (px)",
                    ]),
                    &mut config.theme.font_size,
                    11.0..=22.0,
                    1.0,
                );
                ui.end_row();

                changed |= tied_slider(
                    ui,
                    i18n.pick([
                        "파일 행 높이 (px)",
                        "File Row Height (px)",
                        "ファイル行の高さ (px)",
                        "文件行高 (px)",
                        "Altura de fila (px)",
                        "Zeilenhöhe (px)",
                    ]),
                    &mut config.theme.row_height,
                    18.0..=40.0,
                    1.0,
                );
                ui.end_row();

                let icon_scale = 0.8..=1.8;
                let icon_step = f64::from(*icon_scale.end() - *icon_scale.start()) / 100.0;
                changed |= tied_slider(
                    ui,
                    i18n.pick([
                        "아이콘 크기 배율",
                        "Icon Scale",
                        "アイコンの倍率",
                        "图标缩放",
                        "Escala de iconos",
                        "Symbolgröße",
                    ]),
                    &mut config.theme.icon_scale,
                    icon_scale,
                    icon_step,
                );
                ui.end_row();

                changed |= tied_slider(
                    ui,
                    i18n.pick([
                        "모서리 둥글기 (Radius)",
                        "Corner Radius",
                        "角の丸み",
                        "圆角半径",
                        "Radio de esquinas",
                        "Eckenradius",
                    ]),
                    &mut config.theme.corner_radius,
                    0.0..=14.0,
                    1.0,
                );
                ui.end_row();

                changed |= tied_slider(
                    ui,
                    i18n.pick([
                        "요소 간격 (Spacing)",
                        "Item Spacing",
                        "要素の間隔",
                        "元素间距",
                        "Espaciado",
                        "Abstand",
                    ]),
                    &mut config.theme.item_spacing,
                    1.0..=10.0,
                    1.0,
                );
                ui.end_row();
            });

        ui.separator();
        ui.horizontal(|ui| {
            let save_as = i18n.pick([
                "커스텀 테마로 저장:",
                "Save as Custom Theme:",
                "カスタムテーマとして保存:",
                "另存为自定义主题:",
                "Guardar como tema propio:",
                "Als eigenes Design speichern:",
            ]);
            let save_label = ui.label(save_as);
            let save_name = ui.text_edit_singleline(&mut self.custom_theme_name_input);
            let _ = crate::ui_kit::labelled_by(save_name, save_label.id, save_as);
            if ui
                .button(i18n.pick([
                    "💾 테마 저장",
                    "💾 Save Theme",
                    "💾 テーマを保存",
                    "💾 保存主题",
                    "💾 Guardar tema",
                    "💾 Design speichern",
                ]))
                .clicked()
            {
                let name = if self.custom_theme_name_input.trim().is_empty() {
                    format!("Custom {}", config.custom_themes.len() + 1)
                } else {
                    self.custom_theme_name_input.trim().to_string()
                };
                let mut saved = config.theme.clone();
                saved.name = name.clone();
                config.theme.name = name.clone();
                config.custom_themes.retain(|t| t.name != name);
                config.custom_themes.push(saved);
                self.status_message = format!("Saved theme '{}'", name);
                changed = true;
            }
        });

        changed
    }

    fn render_layout_tab(
        &mut self,
        ui: &mut egui::Ui,
        layout: &mut LayoutConfig,
        i18n: &I18n,
    ) -> bool {
        let mut changed = false;

        ui.heading(i18n.pick([
            "탐색기 패널 분할 방식 (Commander Pane Mode)",
            "Commander Pane Orientation",
            "コマンダーのペイン分割",
            "指挥官窗格布局",
            "Disposición de paneles Commander",
            "Commander-Bereichsaufteilung",
        ]));
        ui.horizontal_wrapped(|ui| {
            changed |= ui
                .radio_value(
                    &mut layout.pane_orientation,
                    PaneOrientation::HorizontalDual,
                    i18n.pick([
                        "◫ 좌/우 2분할 (기본 Commander)",
                        "◫ Left/Right Dual Pane",
                        "◫ 左右 2 分割",
                        "◫ 左右双窗格",
                        "◫ Dos paneles izquierda/derecha",
                        "◫ Zwei Bereiche links/rechts",
                    ]),
                )
                .changed();
            changed |= ui
                .radio_value(
                    &mut layout.pane_orientation,
                    PaneOrientation::VerticalDual,
                    i18n.pick([
                        "⬒ 상/하 2분할",
                        "⬒ Top/Bottom Dual Pane",
                        "⬒ 上下 2 分割",
                        "⬒ 上下双窗格",
                        "⬒ Dos paneles arriba/abajo",
                        "⬒ Zwei Bereiche oben/unten",
                    ]),
                )
                .changed();
            changed |= ui
                .radio_value(
                    &mut layout.pane_orientation,
                    PaneOrientation::SinglePane,
                    i18n.pick([
                        "⬜ 단일 패널 (Single)",
                        "⬜ Single Pane",
                        "⬜ シングルペイン",
                        "⬜ 单窗格",
                        "⬜ Un panel",
                        "⬜ Ein Bereich",
                    ]),
                )
                .changed();
        });

        ui.separator();
        ui.heading(i18n.pick([
            "탐색기 패널 및 내장 터미널(TTY) 위치",
            "Explorer Panels & Built-in TTY Dock Position",
            "エクスプローラーのパネルと内蔵ターミナルの位置",
            "资源管理器面板和内置终端位置",
            "Paneles del explorador y posición del terminal",
            "Explorer-Bereiche und Terminalposition",
        ]));
        ui.horizontal_wrapped(|ui| {
            changed |= ui
                .checkbox(
                    &mut layout.show_nav_sidebar,
                    i18n.pick([
                        "탐색 사이드바",
                        "Navigation sidebar",
                        "ナビゲーション サイドバー",
                        "导航侧栏",
                        "Barra lateral de navegación",
                        "Navigationsleiste",
                    ]),
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut layout.show_preview_pane,
                    i18n.pick([
                        "미리 보기 창",
                        "Preview pane",
                        "プレビューペイン",
                        "预览窗格",
                        "Panel de vista previa",
                        "Vorschaubereich",
                    ]),
                )
                .changed();
        });

        egui::Grid::new("dock_positions_grid")
            .num_columns(2)
            .spacing([16.0, 10.0])
            .show(ui, |ui| {
                ui.label(i18n.pick([
                    "내장 TTY 터미널 위치:",
                    "Built-in TTY Terminal Position:",
                    "内蔵ターミナルの位置:",
                    "内置终端位置:",
                    "Posición del terminal integrado:",
                    "Position des integrierten Terminals:",
                ]));
                ui.horizontal(|ui| {
                    changed |= ui
                        .selectable_value(
                            &mut layout.tty_position,
                            DockPosition::Bottom,
                            i18n.pick([
                                "하단 도킹",
                                "Bottom Dock",
                                "下にドッキング",
                                "停靠底部",
                                "Acoplado abajo",
                                "Unten angedockt",
                            ]),
                        )
                        .changed();
                    changed |= ui
                        .selectable_value(
                            &mut layout.tty_position,
                            DockPosition::Top,
                            i18n.pick([
                                "상단 도킹",
                                "Top Dock",
                                "上にドッキング",
                                "停靠顶部",
                                "Acoplado arriba",
                                "Oben angedockt",
                            ]),
                        )
                        .changed();
                    changed |= ui
                        .selectable_value(
                            &mut layout.tty_position,
                            DockPosition::Floating,
                            i18n.pick([
                                "독립 창",
                                "Floating",
                                "独立ウィンドウ",
                                "独立窗口",
                                "Ventana flotante",
                                "Eigenes Fenster",
                            ]),
                        )
                        .changed();
                    changed |= ui
                        .selectable_value(
                            &mut layout.tty_position,
                            DockPosition::Hidden,
                            i18n.pick([
                                "숨김",
                                "Hidden",
                                "非表示",
                                "隐藏",
                                "Oculto",
                                "Ausgeblendet",
                            ]),
                        )
                        .changed();
                });
                ui.end_row();

                changed |= tied_slider(
                    ui,
                    i18n.pick([
                        "AI 패널 너비",
                        "AI Panel Width",
                        "AI パネルの幅",
                        "AI 面板宽度",
                        "Ancho del panel de IA",
                        "Breite der KI-Leiste",
                    ]),
                    &mut layout.ai_sidebar_width,
                    260.0..=620.0,
                    1.0,
                );
                ui.end_row();

                changed |= tied_slider(
                    ui,
                    i18n.pick([
                        "내장 터미널 높이",
                        "TTY Dock Height",
                        "ターミナルの高さ",
                        "终端高度",
                        "Altura del terminal",
                        "Terminalhöhe",
                    ]),
                    &mut layout.tty_height,
                    120.0..=500.0,
                    1.0,
                );
                ui.end_row();
            });

        ui.separator();
        ui.heading(i18n.pick([
            "버튼 디자인 및 아이콘 라벨 표시 설정",
            "Button Style & Icon Label Options",
            "ボタンのスタイルとアイコンラベル",
            "按钮样式与图标标签",
            "Estilo de botones y etiquetas de iconos",
            "Schaltflächenstil und Symbolbeschriftung",
        ]));
        ui.horizontal_wrapped(|ui| {
            changed |= ui
                .checkbox(
                    &mut layout.borderless_buttons,
                    i18n.pick(["✨ 버튼 테두리 숨김 (모던 탐색기 플랫 버튼 디자인)", "✨ Borderless Flat Explorer Buttons", "✨ 枠なしのフラットボタン", "✨ 无边框扁平按钮", "✨ Botones planos sin borde", "✨ Flache Schaltflächen ohne Rahmen"]),
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut layout.show_button_labels,
                    i18n.pick(["🏷 아이콘 옆에 텍스트 라벨 함께 표시 (해제 시 아이콘만 표시하고 마우스 오버 시 툴팁 표시)", "🏷 Show Text Labels Next to Icons (Uncheck for compact icon-only + hover tooltips)", "🏷 アイコン横にテキストラベルを表示 (オフでアイコンのみ、ホバーでツールチップ)", "🏷 在图标旁显示文字标签 (取消勾选则仅显示图标并在悬停时提示)", "🏷 Mostrar texto junto a los iconos (desmarca para solo iconos con ayuda emergente)", "🏷 Text neben Symbolen anzeigen (aus: nur Symbole mit Tooltips)"]),
                )
                .changed();
        });

        ui.separator();
        ui.heading(i18n.pick([
            "UI 구성 요소 및 컬럼 표시 설정",
            "UI Chrome & File List Columns",
            "UI 要素とファイル一覧の列",
            "界面元素与文件列表列",
            "Elementos de la interfaz y columnas",
            "Oberflächenelemente und Spalten",
        ]));

        ui.horizontal_wrapped(|ui| {
            changed |= ui
                .checkbox(
                    &mut layout.show_toolbar,
                    i18n.pick([
                        "상단 툴바 표시",
                        "Show Toolbar",
                        "ツールバーを表示",
                        "显示工具栏",
                        "Mostrar barra de herramientas",
                        "Symbolleiste anzeigen",
                    ]),
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut layout.show_drive_bar,
                    i18n.pick([
                        "드라이브 바 표시",
                        "Show Drive Bar",
                        "ドライブバーを表示",
                        "显示驱动器栏",
                        "Mostrar barra de unidades",
                        "Laufwerksleiste anzeigen",
                    ]),
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut layout.show_breadcrumbs,
                    i18n.pick([
                        "경로 탐색 바 표시",
                        "Show Breadcrumbs",
                        "パンくずリストを表示",
                        "显示路径导航",
                        "Mostrar ruta de navegación",
                        "Pfadleiste anzeigen",
                    ]),
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut layout.show_function_key_bar,
                    i18n.pick([
                        "하단 기능키 바 (F3~F8) 표시",
                        "Show Function Key Bar (F3-F8)",
                        "ファンクションキーバーを表示 (F3-F8)",
                        "显示功能键栏 (F3-F8)",
                        "Mostrar barra de teclas de función (F3-F8)",
                        "Funktionstastenleiste anzeigen (F3-F8)",
                    ]),
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut layout.show_status_bar,
                    i18n.pick([
                        "상태 표시줄",
                        "Show Status Bar",
                        "ステータスバーを表示",
                        "显示状态栏",
                        "Mostrar barra de estado",
                        "Statusleiste anzeigen",
                    ]),
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut layout.show_hidden_files,
                    i18n.pick([
                        "숨김 파일 표시",
                        "Show Hidden Files",
                        "隠しファイルを表示",
                        "显示隐藏文件",
                        "Mostrar archivos ocultos",
                        "Versteckte Dateien anzeigen",
                    ]),
                )
                .changed();
        });

        ui.horizontal_wrapped(|ui| {
            changed |= ui
                .checkbox(
                    &mut layout.show_category_column,
                    i18n.pick([
                        "종류 컬럼",
                        "Category Column",
                        "種類の列",
                        "类型列",
                        "Columna de tipo",
                        "Spalte Art",
                    ]),
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut layout.show_size_column,
                    i18n.pick([
                        "크기 컬럼",
                        "Size Column",
                        "サイズの列",
                        "大小列",
                        "Columna de tamaño",
                        "Spalte Größe",
                    ]),
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut layout.show_date_column,
                    i18n.pick([
                        "수정일 컬럼",
                        "Modified Date Column",
                        "更新日の列",
                        "修改日期列",
                        "Columna de fecha de modificación",
                        "Spalte Änderungsdatum",
                    ]),
                )
                .changed();
        });

        ui.separator();
        ui.heading(i18n.pick([
            "안내 숨기기",
            "Hide notices",
            "案内を隠す",
            "隐藏提示",
            "Ocultar avisos",
            "Hinweise ausblenden",
        ]));
        ui.small(i18n.pick([
            "체크한 안내는 표시하지 않습니다. 숨김은 본 것으로 기록하지 않으며, 해제하면 아직 닫지 않은 안내가 다시 나옵니다. 파일 회수는 그대로 합니다.",
            "Checked notices are not shown. Hiding does not record a notice as seen; clearing the check brings back one that is still open. Reclaim still runs.",
            "チェックした案内は表示しません。非表示にしても「表示済み」とは記録せず、解除すればまだ閉じていない案内が戻ります。ファイルの回収はそのまま行います。",
            "勾选的提示不会显示。隐藏不会记成已显示；取消勾选后，尚未关闭的提示会再出现。文件仍会收回。",
            "Los avisos marcados no se muestran. Ocultarlos no los registra como vistos; al desmarcar, vuelve el aviso que sigue abierto. La recuperación sigue haciéndose.",
            "Markierte Hinweise werden nicht angezeigt. Ausblenden zählt nicht als gesehen; nach dem Abwählen erscheint ein noch offener Hinweis wieder. Die Wiederherstellung läuft weiter.",
        ]));
        ui.horizontal_wrapped(|ui| {
            changed |= ui
                .checkbox(
                    &mut layout.notice_hide.rename_orphan,
                    i18n.pick([
                        "이름 바꾸기 임시 파일 회수 안내 숨기기",
                        "Hide the rename temporary-file reclaim notice",
                        "名前変更の一時ファイル回収の案内を隠す",
                        "隐藏重命名临时文件收回提示",
                        "Ocultar el aviso de recuperación de temporales de renombrado",
                        "Hinweis zur Rückholung temporärer Umbenennungsdateien ausblenden",
                    ]),
                )
                .changed();
        });

        changed
    }

    fn render_menubar_customizer_tab(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut AppConfig,
        i18n: &I18n,
    ) -> bool {
        let mut changed = false;

        // 1. Quick Button & Label Display Mode
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.strong(i18n.pick(["🔘 버튼 스타일 및 아이콘 라벨 옵션", "🔘 Button Visual Style & Icon Labels", "🔘 ボタンのスタイルとアイコンラベル", "🔘 按钮样式与图标标签", "🔘 Estilo de botones y etiquetas", "🔘 Schaltflächenstil und Beschriftung"]));
            ui.horizontal_wrapped(|ui| {
                changed |= ui
                    .checkbox(
                        &mut config.layout.borderless_buttons,
                        i18n.pick(["버튼 테두리 제거 (평소에는 테두리 없이 깔끔하게 표시, 마우스 오버 시 하이라이트)", "Borderless Buttons (Flat explorer style, highlight on hover)", "枠なしボタン (フラット表示、ホバーで強調)", "无边框按钮 (扁平样式，悬停高亮)", "Botones sin borde (planos, resaltados al pasar el ratón)", "Schaltflächen ohne Rahmen (flach, Hervorhebung beim Überfahren)"]),
                    )
                    .changed();
            });
            ui.horizontal_wrapped(|ui| {
                changed |= ui
                    .checkbox(
                        &mut config.layout.show_button_labels,
                        i18n.pick(["툴바 아이콘에 텍스트 라벨 함께 표시 (체크 해제 시 아이콘만 컴팩트하게 표시하며, 마우스를 올리면 툴팁으로 기능 이름과 단축키를 안내)", "Show text labels next to toolbar icons (Uncheck for compact icon-only mode with hover tooltips)", "ツールバーのアイコン横にテキストを表示 (オフでアイコンのみ、ホバーでツールチップ)", "在工具栏图标旁显示文字 (取消勾选则仅显示图标并在悬停时提示)", "Mostrar texto junto a los iconos de la barra (desmarca para solo iconos con ayuda emergente)", "Text neben Symbolleisten-Symbolen anzeigen (aus: nur Symbole mit Tooltips)"]),
                    )
                    .changed();
            });
        });

        ui.add_space(6.0);

        // 2. Top Menu Bar Sections (Show/Hide & Reorder)
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(i18n.pick(["📋 상단 메뉴바 항목 구성 (표시/숨기기 및 순서 변경)", "📋 Top Menu Bar Sections (Show/Hide & Reorder)", "📋 上部メニューバーの項目 (表示/非表示・並べ替え)", "📋 顶部菜单栏项目 (显示/隐藏与排序)", "📋 Menús de la barra superior (mostrar/ocultar y ordenar)", "📋 Menüs der oberen Leiste (ein-/ausblenden, sortieren)"]));
                if ui
                    .small_button(i18n.pick(["↺ 기본 메뉴바 복원", "↺ Reset Menu Bar", "↺ メニューバーを元に戻す", "↺ 恢复默认菜单栏", "↺ Restablecer barra de menús", "↺ Menüleiste zurücksetzen"]))
                    .clicked()
                {
                    config.menubar.sections = MenuBarConfig::default().sections;
                    changed = true;
                }
            });
            ui.small(i18n.pick(["필요하지 않은 메뉴는 체크를 해제해 숨기거나, ▲/▼ 버튼으로 상단 메뉴바의 순서를 자유롭게 변경할 수 있습니다.", "Uncheck menus to hide them from the top bar, or use ▲/▼ to reorder them.", "チェックを外すとメニューが非表示になります。▲/▼ で並べ替えできます。", "取消勾选可隐藏菜单，使用 ▲/▼ 调整顺序。", "Desmarca un menú para ocultarlo, o usa ▲/▼ para reordenarlos.", "Deaktivierte Menüs werden ausgeblendet; mit ▲/▼ änderst du die Reihenfolge."]));

            let mut swap_sec: Option<(usize, usize)> = None;
            let sec_len = config.menubar.sections.len();
            egui::Grid::new("menubar_sections_custom_grid")
                .striped(true)
                .num_columns(4)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    for (idx, item) in config.menubar.sections.iter_mut().enumerate() {
                        let section = item.section.name(i18n);
                        let show = ui.checkbox(&mut item.visible, "");
                        if crate::ui_kit::named(
                            show,
                            egui::WidgetType::Checkbox,
                            section,
                            Some(item.visible),
                        )
                        .changed()
                        {
                            changed = true;
                        }
                        ui.strong(section);
                        let up = i18n.pick([
                            "위로 이동",
                            "Move Up",
                            "上へ移動",
                            "上移",
                            "Subir",
                            "Nach oben",
                        ]);
                        let down = i18n.pick([
                            "아래로 이동",
                            "Move Down",
                            "下へ移動",
                            "下移",
                            "Bajar",
                            "Nach unten",
                        ]);
                        let up_name = format!("{up} {section}");
                        let down_name = format!("{down} {section}");
                        ui.horizontal(|ui| {
                            let up_btn = ui
                                .add_enabled(idx > 0, egui::Button::new("▲").small())
                                .on_hover_text(up);
                            if crate::ui_kit::named(up_btn, egui::WidgetType::Button, &up_name, None)
                                .clicked()
                            {
                                swap_sec = Some((idx, idx - 1));
                            }
                            let down_btn = ui
                                .add_enabled(idx + 1 < sec_len, egui::Button::new("▼").small())
                                .on_hover_text(down);
                            if crate::ui_kit::named(
                                down_btn,
                                egui::WidgetType::Button,
                                &down_name,
                                None,
                            )
                            .clicked()
                            {
                                swap_sec = Some((idx, idx + 1));
                            }
                        });
                        ui.small(item.section.describe(i18n));
                        ui.end_row();
                    }
                });
            if let Some((a, b)) = swap_sec {
                config.menubar.sections.swap(a, b);
                changed = true;
            }
        });

        ui.add_space(6.0);

        // 3. Action Toolbar Icons (Show/Hide & Reorder)
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(i18n.pick([
                    "🛠 상단 빠른 실행 툴바 아이콘 구성 (추가/숨기기 및 순서 변경)",
                    "🛠 Quick Action Toolbar Buttons (Add/Hide & Reorder)",
                    "🛠 クイック操作ツールバーのボタン (追加/非表示・並べ替え)",
                    "🛠 快速操作工具栏按钮 (添加/隐藏与排序)",
                    "🛠 Botones de acción rápida (añadir/ocultar y ordenar)",
                    "🛠 Schnellaktions-Schaltflächen (hinzufügen/ausblenden, sortieren)",
                ]));
                if ui
                    .small_button(i18n.pick([
                        "↺ 기본 툴바 복원",
                        "↺ Reset Toolbar",
                        "↺ ツールバーを元に戻す",
                        "↺ 恢复默认工具栏",
                        "↺ Restablecer barra de herramientas",
                        "↺ Symbolleiste zurücksetzen",
                    ]))
                    .clicked()
                {
                    config.menubar.toolbar_items = MenuBarConfig::default().toolbar_items;
                    changed = true;
                }
            });

            let mut swap_tb: Option<(usize, usize)> = None;
            let tb_len = config.menubar.toolbar_items.len();
            egui::Grid::new("toolbar_items_custom_grid")
                .striped(true)
                .num_columns(5)
                .spacing([10.0, 4.0])
                .show(ui, |ui| {
                    for (idx, item) in config.menubar.toolbar_items.iter_mut().enumerate() {
                        let action = item.action.name(i18n);
                        let show = ui.checkbox(&mut item.visible, "");
                        if crate::ui_kit::named(
                            show,
                            egui::WidgetType::Checkbox,
                            action,
                            Some(item.visible),
                        )
                        .changed()
                        {
                            changed = true;
                        }
                        ui.strong(action);
                        ui.colored_label(ui.visuals().hyperlink_color, item.action.shortcut());
                        let up = i18n.pick([
                            "위로 이동",
                            "Move Up",
                            "上へ移動",
                            "上移",
                            "Subir",
                            "Nach oben",
                        ]);
                        let down = i18n.pick([
                            "아래로 이동",
                            "Move Down",
                            "下へ移動",
                            "下移",
                            "Bajar",
                            "Nach unten",
                        ]);
                        let up_name = format!("{up} {action}");
                        let down_name = format!("{down} {action}");
                        ui.horizontal(|ui| {
                            let up_btn = ui
                                .add_enabled(idx > 0, egui::Button::new("▲").small())
                                .on_hover_text(up);
                            if crate::ui_kit::named(
                                up_btn,
                                egui::WidgetType::Button,
                                &up_name,
                                None,
                            )
                            .clicked()
                            {
                                swap_tb = Some((idx, idx - 1));
                            }
                            let down_btn = ui
                                .add_enabled(idx + 1 < tb_len, egui::Button::new("▼").small())
                                .on_hover_text(down);
                            if crate::ui_kit::named(
                                down_btn,
                                egui::WidgetType::Button,
                                &down_name,
                                None,
                            )
                            .clicked()
                            {
                                swap_tb = Some((idx, idx + 1));
                            }
                        });
                        ui.small(item.action.describe(i18n));
                        ui.end_row();
                    }
                });
            if let Some((a, b)) = swap_tb {
                config.menubar.toolbar_items.swap(a, b);
                changed = true;
            }
        });

        ui.add_space(6.0);

        // 4. User Custom Menu & Toolbar Item Creator
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.strong(i18n.pick(["➕ 사용자 정의 메뉴 / 툴바 버튼 직접 추가", "➕ Add Custom Menu or Toolbar Item", "➕ カスタムメニュー・ツールバー項目を追加", "➕ 添加自定义菜单或工具栏项", "➕ Añadir elemento propio al menú o la barra", "➕ Eigenen Menü- oder Symbolleisteneintrag hinzufügen"]));
            ui.small(i18n.pick(["자주 쓰는 내장 기능, 특정 폴더 이동, 또는 사용자 셸 명령을 상단 메뉴바나 툴바에 직접 추가할 수 있습니다.", "Add custom built-in commands, folder shortcuts, or shell scripts to the Menu Bar or Toolbar.", "よく使う内蔵機能、フォルダーへの移動、シェルコマンドをメニューバーやツールバーに追加できます。", "可将常用内置功能、文件夹快捷方式或 Shell 命令添加到菜单栏或工具栏。", "Añade comandos integrados, accesos a carpetas o comandos de shell a la barra de menús o de herramientas.", "Füge eingebaute Befehle, Ordnerverknüpfungen oder Shell-Befehle zur Menü- oder Symbolleiste hinzu."]));

            ui.horizontal_wrapped(|ui| {
                let item_name = i18n.pick(["이름:", "Label:", "名前:", "名称:", "Nombre:", "Name:"]);
                let item_label = ui.label(item_name);
                let item = ui.add(
                    egui::TextEdit::singleline(&mut self.new_menu_label)
                        .desired_width(120.0)
                        .hint_text(i18n.pick(["예: 코드 열기", "e.g. Open Code", "例: コードを開く", "例如: 打开代码", "p. ej. Abrir código", "z. B. Code öffnen"])),
                );
                let _ = crate::ui_kit::labelled_by(item, item_label.id, item_name);
                let tip_name = i18n.pick(["툴팁 설명:", "Tooltip:", "ツールチップ:", "提示说明:", "Ayuda emergente:", "Tooltip:"]);
                let tip_label = ui.label(tip_name);
                let tip = ui.add(
                    egui::TextEdit::singleline(&mut self.new_menu_tooltip)
                        .desired_width(180.0)
                        .hint_text(i18n.pick(["마우스 오버 시 표시될 설명", "Hover description", "ホバー時に表示する説明", "悬停时显示的说明", "Descripción al pasar el ratón", "Beschreibung beim Überfahren"])),
                );
                let _ = crate::ui_kit::labelled_by(tip, tip_label.id, tip_name);
                ui.checkbox(
                    &mut self.new_menu_in_menubar,
                    i18n.pick(["메뉴바에 표시", "In Menu Bar", "メニューバーに表示", "在菜单栏显示", "En la barra de menús", "In der Menüleiste"]),
                );
                ui.checkbox(
                    &mut self.new_menu_in_toolbar,
                    i18n.pick(["툴바에 표시", "In Toolbar", "ツールバーに表示", "在工具栏显示", "En la barra de herramientas", "In der Symbolleiste"]),
                );
            });

            ui.horizontal_wrapped(|ui| {
                ui.label(i18n.pick(["동작 유형:", "Action Type:", "動作の種類:", "操作类型:", "Tipo de acción:", "Aktionsart:"]));
                ui.selectable_value(
                    &mut self.new_menu_cmd_kind,
                    0,
                    i18n.pick(["내장 기능 실행", "Built-in Command", "内蔵機能を実行", "执行内置功能", "Comando integrado", "Eingebauter Befehl"]),
                );
                ui.selectable_value(
                    &mut self.new_menu_cmd_kind,
                    1,
                    i18n.pick(["특정 폴더로 이동", "Open Folder Path", "フォルダーへ移動", "打开文件夹路径", "Abrir carpeta", "Ordner öffnen"]),
                );
                ui.selectable_value(
                    &mut self.new_menu_cmd_kind,
                    2,
                    i18n.pick(["셸 명령 실행 (TTY)", "Run Shell Command", "シェルコマンドを実行", "运行 Shell 命令", "Ejecutar comando de shell", "Shell-Befehl ausführen"]),
                );
            });

            ui.horizontal_wrapped(|ui| {
                match self.new_menu_cmd_kind {
                    0 => {
                        let action_name = i18n.pick([
                            "동작",
                            "Action",
                            "動作",
                            "操作",
                            "Acción",
                            "Aktion",
                        ]);
                        let action_box = egui::ComboBox::from_id_salt("custom_menu_builtin_combo")
                            .selected_text(self.new_menu_builtin_action.name(i18n))
                            .show_ui(ui, |ui| {
                                for &act in ToolbarActionKind::all() {
                                    ui.selectable_value(
                                        &mut self.new_menu_builtin_action,
                                        act,
                                        format!("{} ({})", act.name(i18n), act.describe(i18n)),
                                    );
                                }
                            });
                        crate::ui_kit::name_if_empty(&action_box.response, action_name);
                    }
                    1 => {
                        ui.label(i18n.pick(["폴더 경로:", "Folder Path:", "フォルダーのパス:", "文件夹路径:", "Ruta de carpeta:", "Ordnerpfad:"]));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_menu_param)
                                .desired_width(240.0)
                                .hint_text("C:\\Develop"),
                        );
                    }
                    _ => {
                        ui.label(i18n.pick(["셸 명령어:", "Command:", "コマンド:", "命令:", "Comando:", "Befehl:"]));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_menu_param)
                                .desired_width(240.0)
                                .hint_text("git status -sb"),
                        );
                    }
                }

                if ui
                    .button(
                        egui::RichText::new(i18n.pick(["➕ 메뉴/버튼 추가", "➕ Add Item", "➕ 項目を追加", "➕ 添加项目", "➕ Añadir elemento", "➕ Eintrag hinzufügen"]))
                        .strong(),
                    )
                    .clicked()
                {
                    let label = if self.new_menu_label.trim().is_empty() {
                        if self.new_menu_cmd_kind == 0 {
                            self.new_menu_builtin_action.name(i18n).to_string()
                        } else {
                            "Custom Action".to_string()
                        }
                    } else {
                        self.new_menu_label.trim().to_string()
                    };
                    let tooltip = if self.new_menu_tooltip.trim().is_empty() {
                        if self.new_menu_cmd_kind == 0 {
                            self.new_menu_builtin_action.describe(i18n).to_string()
                        } else {
                            self.new_menu_param.trim().to_string()
                        }
                    } else {
                        self.new_menu_tooltip.trim().to_string()
                    };
                    let cmd = match self.new_menu_cmd_kind {
                        0 => CustomMenuCommandType::BuiltInAction(self.new_menu_builtin_action),
                        1 => CustomMenuCommandType::NavigateToPath(self.new_menu_param.trim().to_string()),
                        _ => CustomMenuCommandType::ShellCommand(self.new_menu_param.trim().to_string()),
                    };
                    let id = format!("custom_{}", config.menubar.custom_entries.len() + 1);
                    config.menubar.custom_entries.push(CustomMenuEntry {
                        id,
                        label,
                        tooltip,
                        show_in_menubar: self.new_menu_in_menubar,
                        show_in_toolbar: self.new_menu_in_toolbar,
                        command: cmd,
                    });
                    self.new_menu_label.clear();
                    self.new_menu_tooltip.clear();
                    changed = true;
                }
            });

            if !config.menubar.custom_entries.is_empty() {
                ui.separator();
                let mut remove_idx: Option<usize> = None;
                for (idx, entry) in config.menubar.custom_entries.iter_mut().enumerate() {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(&entry.label);
                        ui.small(format!("({})", entry.tooltip));
                        changed |= ui
                            .checkbox(
                                &mut entry.show_in_menubar,
                                i18n.pick(["메뉴바", "Menu Bar", "メニューバー", "菜单栏", "Barra de menús", "Menüleiste"]),
                            )
                            .changed();
                        changed |= ui
                            .checkbox(
                                &mut entry.show_in_toolbar,
                                i18n.pick(["툴바", "Toolbar", "ツールバー", "工具栏", "Barra de herramientas", "Symbolleiste"]),
                            )
                            .changed();
                        let del = i18n.pick([
                            "삭제",
                            "Delete",
                            "削除",
                            "删除",
                            "Eliminar",
                            "Löschen",
                        ]);
                        let del_name = format!("{del} {}", entry.label);
                        let del_btn = ui.small_button("🗑").on_hover_text(del);
                        if crate::ui_kit::named(del_btn, egui::WidgetType::Button, &del_name, None)
                            .clicked()
                        {
                            remove_idx = Some(idx);
                        }
                    });
                }
                if let Some(r_idx) = remove_idx {
                    config.menubar.custom_entries.remove(r_idx);
                    changed = true;
                }
            }
        });

        changed
    }

    fn render_json_tab(&mut self, ui: &mut egui::Ui, config: &mut AppConfig, i18n: &I18n) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            if ui
                .button(i18n.pick([
                    "현재 테마 JSON 새로고침",
                    "Refresh Current Theme JSON",
                    "現在のテーマ JSON を更新",
                    "刷新当前主题 JSON",
                    "Actualizar el JSON del tema actual",
                    "JSON des aktuellen Designs aktualisieren",
                ]))
                .clicked()
            {
                self.json_buffer = serde_json::to_string_pretty(&config.theme).unwrap_or_default();
            }
            if ui
                .button(i18n.pick([
                    "JSON에서 테마 적용",
                    "Apply Theme from JSON",
                    "JSON からテーマを適用",
                    "从 JSON 应用主题",
                    "Aplicar tema desde JSON",
                    "Design aus JSON übernehmen",
                ]))
                .clicked()
            {
                match serde_json::from_str::<ThemeColors>(&self.json_buffer) {
                    Ok(parsed) => {
                        config.theme = parsed;
                        self.status_message = i18n
                            .pick([
                                "JSON 테마가 성공적으로 적용되었습니다.",
                                "Theme applied from JSON successfully.",
                                "JSON からテーマを適用しました。",
                                "已从 JSON 应用主题。",
                                "Tema aplicado desde JSON.",
                                "Design aus JSON übernommen.",
                            ])
                            .to_string();
                        changed = true;
                    }
                    Err(e) => {
                        self.status_message = format!("JSON Error: {}", e);
                    }
                }
            }
        });
        let json_name = i18n.pick([
            "테마 JSON",
            "Theme JSON",
            "テーマ JSON",
            "主题 JSON",
            "JSON del tema",
            "Design-JSON",
        ]);
        let json = ui.add(
            egui::TextEdit::multiline(&mut self.json_buffer)
                .code_editor()
                .desired_rows(16)
                .desired_width(f32::INFINITY),
        );
        crate::ui_kit::name_if_empty(&json, json_name);
        changed
    }
}

#[cfg(test)]
mod system_theme_tests {
    use super::*;

    #[test]
    fn only_a_following_config_switches_and_only_when_needed() {
        let mut cfg = AppConfig::default();
        assert!(cfg.theme_follows_system);
        let dark = system_theme_change(&cfg, Some(egui::Theme::Dark)).unwrap();
        assert_eq!(dark.name, ThemeColors::default_dark().name);
        assert!(system_theme_change(&cfg, Some(egui::Theme::Light)).is_none());
        assert!(system_theme_change(&cfg, None).is_none());
        // A preset that is not the built-in pair is replaced too while following.
        cfg.theme = ThemeColors::presets()
            .into_iter()
            .find(|t| !t.is_dark && t.name != ThemeColors::default_light().name)
            .unwrap_or_else(ThemeColors::default_dark);
        assert!(system_theme_change(&cfg, Some(egui::Theme::Light)).is_some());
        cfg.theme_follows_system = false;
        assert!(system_theme_change(&cfg, Some(egui::Theme::Dark)).is_none());
    }

    #[test]
    fn applying_a_theme_pins_eguis_light_or_dark_setting() {
        let ctx = egui::Context::default();
        ThemeEngine::apply_theme(&ctx, &ThemeColors::default_dark());
        assert_eq!(
            ctx.options(|o| o.theme_preference),
            egui::ThemePreference::Dark
        );
        ThemeEngine::apply_theme(&ctx, &ThemeColors::default_light());
        assert_eq!(
            ctx.options(|o| o.theme_preference),
            egui::ThemePreference::Light
        );
    }

    /// A theme picked in the editor stops following the system; a frame that changed
    /// something else (layout, menus) keeps following.
    #[test]
    fn an_edited_theme_stops_following_the_system() {
        let mut cfg = AppConfig::default();
        assert!(cfg.theme_follows_system);
        let before = serde_json::to_value(&cfg.theme).unwrap();
        cfg.layout.show_preview_pane = !cfg.layout.show_preview_pane;
        stop_following_if_theme_changed(&mut cfg, Some(&before));
        assert!(cfg.theme_follows_system, "a layout edit keeps following");
        cfg.theme = ThemeColors::default_dark();
        stop_following_if_theme_changed(&mut cfg, Some(&before));
        assert!(!cfg.theme_follows_system, "a picked theme stops following");
    }
}

#[cfg(test)]
mod screen_reader_tests {
    use super::*;
    use egui::accesskit::Role;

    /// Blank checkboxes take the name drawn beside them, and ▲/▼ say which row.
    #[test]
    fn the_theme_studio_names_its_checkboxes_and_reorder_buttons() {
        let ctx = egui::Context::default();
        let mut cfg = AppConfig::default();
        let mut theme = ThemeLayoutEditorState {
            open: true,
            ..ThemeLayoutEditorState::default()
        };
        let heard = crate::ui_kit::heard(&ctx, |ctx| {
            let _ = theme.render_window(ctx, &mut cfg, false);
        });
        assert!(
            heard
                .iter()
                .any(|(r, n, _)| *r == Role::CheckBox && n == "다크 모드 기반"),
            "{heard:?}"
        );
        let mut menus = ThemeLayoutEditorState {
            open: true,
            active_tab: 2,
            ..ThemeLayoutEditorState::default()
        };
        let heard = crate::ui_kit::heard(&ctx, |ctx| {
            let _ = menus.render_window(ctx, &mut cfg, false);
        });
        assert!(
            heard
                .iter()
                .any(|(r, n, _)| *r == Role::CheckBox && n == "파일"),
            "section: {heard:?}"
        );
        assert!(
            heard
                .iter()
                .any(|(r, n, _)| *r == Role::Button && n == "위로 이동 파일"),
            "reorder: {heard:?}"
        );
        assert!(
            heard
                .iter()
                .any(|(r, n, _)| *r == Role::CheckBox && n == "새 폴더"),
            "toolbar: {heard:?}"
        );
    }

    /// The hide-notices group is one checkbox per notice, bound to the layout
    /// flag. Checking it is what the rename tab reads.
    #[test]
    fn the_hide_notices_group_toggles_the_rename_orphan_line() {
        let ctx = egui::Context::default();
        let mut cfg = AppConfig::default();
        assert!(!cfg.layout.notice_hide.rename_orphan);
        let mut theme = ThemeLayoutEditorState {
            open: true,
            active_tab: 1,
            ..ThemeLayoutEditorState::default()
        };
        let label = "이름 바꾸기 임시 파일 회수 안내 숨기기";
        let heard = crate::ui_kit::heard(&ctx, |ctx| {
            let _ = theme.render_window(ctx, &mut cfg, false);
        });
        assert!(
            heard.iter().any(|(_, n, _)| n == "안내 숨기기"),
            "heading: {heard:?}"
        );
        assert!(
            heard.iter().any(|(r, n, t)| {
                *r == Role::CheckBox && n == label && *t == Some(egui::accesskit::Toggled::False)
            }),
            "{heard:?}"
        );
        cfg.layout.notice_hide.rename_orphan = true;
        let heard = crate::ui_kit::heard(&ctx, |ctx| {
            let _ = theme.render_window(ctx, &mut cfg, false);
        });
        assert!(
            heard.iter().any(|(r, n, t)| {
                *r == Role::CheckBox && n == label && *t == Some(egui::accesskit::Toggled::True)
            }),
            "{heard:?}"
        );
    }

    /// Checking the box is a layout change, so the studio saves. A checkbox
    /// that flips the flag without reporting `changed` would not.
    #[test]
    fn hiding_the_orphan_notice_reports_a_layout_change() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut cfg = AppConfig::default();
        let mut theme = ThemeLayoutEditorState {
            open: true,
            active_tab: 1,
            ..ThemeLayoutEditorState::default()
        };
        let label = "이름 바꾸기 임시 파일 회수 안내 숨기기";
        let screen = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1280.0, 2400.0),
        ));
        let out = ctx.run(
            egui::RawInput {
                screen_rect: screen,
                ..Default::default()
            },
            |ctx| {
                let _ = theme.render_window(ctx, &mut cfg, false);
            },
        );
        let id = out
            .platform_output
            .accesskit_update
            .expect("AccessKit is on")
            .nodes
            .into_iter()
            .find(|(_, n)| {
                n.role() == Role::CheckBox
                    && n.name().map(|s| s.to_string()).as_deref() == Some(label)
            })
            .map(|(id, _)| id)
            .expect("hide-notice checkbox");
        let mut changed = false;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: screen,
                events: vec![egui::Event::AccessKitActionRequest(
                    egui::accesskit::ActionRequest {
                        action: egui::accesskit::Action::Default,
                        target: id,
                        data: None,
                    },
                )],
                ..Default::default()
            },
            |ctx| {
                changed = theme.render_window(ctx, &mut cfg, false);
            },
        );
        assert!(
            changed,
            "checking the box must be returned as a change so the settings are saved"
        );
        assert!(cfg.layout.notice_hide.rename_orphan);

        // A second control also changes in this frame. `|=` stays true.
        // `^=` on the notice box would flip that true back to false.
        let out = ctx.run(
            egui::RawInput {
                screen_rect: screen,
                ..Default::default()
            },
            |ctx| {
                let _ = theme.render_window(ctx, &mut cfg, false);
            },
        );
        let checkbox = |name: &str| {
            out.platform_output
                .accesskit_update
                .as_ref()
                .expect("AccessKit is on")
                .nodes
                .iter()
                .find(|(_, n)| {
                    n.role() == Role::CheckBox
                        && n.name().map(|s| s.to_string()).as_deref() == Some(name)
                })
                .map(|(id, _)| *id)
                .unwrap_or_else(|| panic!("checkbox {name}"))
        };
        let toolbar = checkbox("상단 툴바 표시");
        let hide = checkbox(label);
        let mut changed = false;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: screen,
                events: vec![
                    egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
                        action: egui::accesskit::Action::Default,
                        target: toolbar,
                        data: None,
                    }),
                    egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
                        action: egui::accesskit::Action::Default,
                        target: hide,
                        data: None,
                    }),
                ],
                ..Default::default()
            },
            |ctx| {
                changed = theme.render_window(ctx, &mut cfg, false);
            },
        );
        assert!(
            changed,
            "two toggles in one frame must still count as a save"
        );
        assert!(!cfg.layout.notice_hide.rename_orphan);
        assert!(!cfg.layout.show_toolbar);
    }

    /// The number beside icon scale steps by a hundredth of 0.8–1.8. A step of 1
    /// sends 1.2 to the top of the range in one click (히나타, PR #38).
    #[test]
    fn the_icon_scale_number_steps_by_a_hundredth_of_its_range() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut cfg = AppConfig::default();
        cfg.theme.icon_scale = 1.2;
        let mut theme = ThemeLayoutEditorState {
            open: true,
            ..ThemeLayoutEditorState::default()
        };
        let (id, step) = icon_scale_spin(&ctx, &mut theme, &mut cfg, vec![], 1.0);
        assert!(
            (step - 0.01).abs() < 1e-9,
            "0.8..=1.8 is a hundred steps of 0.01, got {step}"
        );
        let _ = icon_scale_spin(
            &ctx,
            &mut theme,
            &mut cfg,
            vec![egui::Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::Increment,
                    target: id,
                    data: None,
                },
            )],
            2.0,
        );
        let got = cfg.theme.icon_scale;
        assert!(
            (got - 1.21).abs() < 0.001,
            "one step from 1.2 stays near 1.21, not the end of the range; got {got}"
        );
    }

    /// Pixel fields stay on a step of 1. Only icon scale uses a hundredth of
    /// its range. Giving every number that fine step made font size go
    /// 13 → 13.1 and row height 30 → 30.2 (히나타, PR #40).
    #[test]
    fn px_numbers_step_by_one_and_icon_scale_by_a_hundredth() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut cfg = AppConfig::default();
        cfg.theme.font_size = 13.0;
        cfg.theme.row_height = 30.0;
        cfg.theme.icon_scale = 1.2;
        cfg.theme.corner_radius = 4.0;
        cfg.theme.item_spacing = 4.0;
        let mut theme = ThemeLayoutEditorState {
            open: true,
            ..ThemeLayoutEditorState::default()
        };
        let px = [
            "기본 글꼴 크기 (px)",
            "파일 행 높이 (px)",
            "모서리 둥글기 (Radius)",
            "요소 간격 (Spacing)",
        ];
        let mut steps = std::collections::BTreeMap::new();
        for (name, id, step) in number_spins(&ctx, &mut theme, &mut cfg, vec![], 1.0) {
            steps.insert(name, (id, step));
        }
        for name in px {
            let step = steps[name].1;
            assert!((step - 1.0).abs() < 1e-9, "{name} steps by 1px, got {step}");
        }
        let (icon_id, icon_step) = steps["아이콘 크기 배율"];
        assert!(
            (icon_step - 0.01).abs() < 1e-9,
            "icon scale 0.8..=1.8 steps by 0.01, got {icon_step}"
        );
        let (font_id, _) = steps["기본 글꼴 크기 (px)"];
        let _ = number_spins(
            &ctx,
            &mut theme,
            &mut cfg,
            vec![increment(font_id), increment(icon_id)],
            2.0,
        );
        assert!(
            (cfg.theme.font_size - 14.0).abs() < 0.001,
            "font size 13 steps to 14, got {}",
            cfg.theme.font_size
        );
        assert!(
            (cfg.theme.icon_scale - 1.21).abs() < 0.001,
            "icon scale 1.2 steps to 1.21, got {}",
            cfg.theme.icon_scale
        );
    }

    /// AI panel width and TTY height are pixel fields. A speed other than 1
    /// would walk the 260–620 and 120–500 ranges in coarse jumps.
    #[test]
    fn ai_panel_width_and_tty_height_step_by_one_pixel() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut cfg = AppConfig::default();
        cfg.layout.ai_sidebar_width = 360.0;
        cfg.layout.tty_height = 200.0;
        let mut theme = ThemeLayoutEditorState {
            open: true,
            active_tab: 1,
            ..ThemeLayoutEditorState::default()
        };
        let px = ["AI 패널 너비", "내장 터미널 높이"];
        let mut steps = std::collections::BTreeMap::new();
        for (name, id, step) in number_spins(&ctx, &mut theme, &mut cfg, vec![], 1.0) {
            steps.insert(name, (id, step));
        }
        let mut events = Vec::new();
        for name in px {
            let (id, step) = steps[name];
            assert!((step - 1.0).abs() < 1e-9, "{name} steps by 1px, got {step}");
            events.push(increment(id));
        }
        let _ = number_spins(&ctx, &mut theme, &mut cfg, events, 2.0);
        assert!(
            (cfg.layout.ai_sidebar_width - 361.0).abs() < 0.001,
            "AI panel width 360 steps to 361, got {}",
            cfg.layout.ai_sidebar_width
        );
        assert!(
            (cfg.layout.tty_height - 201.0).abs() < 0.001,
            "TTY height 200 steps to 201, got {}",
            cfg.layout.tty_height
        );
    }

    fn increment(target: egui::accesskit::NodeId) -> egui::Event {
        egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
            action: egui::accesskit::Action::Increment,
            target,
            data: None,
        })
    }

    fn icon_scale_spin(
        ctx: &egui::Context,
        theme: &mut ThemeLayoutEditorState,
        cfg: &mut AppConfig,
        events: Vec<egui::Event>,
        time: f64,
    ) -> (egui::accesskit::NodeId, f64) {
        number_spins(ctx, theme, cfg, events, time)
            .into_iter()
            .find(|(name, _, _)| name == "아이콘 크기 배율")
            .map(|(_, id, step)| (id, step))
            .expect("icon scale number")
    }

    fn number_spins(
        ctx: &egui::Context,
        theme: &mut ThemeLayoutEditorState,
        cfg: &mut AppConfig,
        events: Vec<egui::Event>,
        time: f64,
    ) -> Vec<(String, egui::accesskit::NodeId, f64)> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 900.0),
            )),
            time: Some(time),
            events,
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            let _ = theme.render_window(ctx, cfg, false);
        });
        let update = out
            .platform_output
            .accesskit_update
            .expect("AccessKit is on");
        update
            .nodes
            .into_iter()
            .filter_map(|(id, n)| {
                if n.role() != Role::SpinButton {
                    return None;
                }
                let name = n.name()?.to_string();
                let step = n.numeric_value_step()?;
                Some((name, id, step))
            })
            .collect()
    }
}
