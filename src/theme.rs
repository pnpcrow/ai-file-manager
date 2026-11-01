use crate::config::{
    AppConfig, CustomMenuCommandType, CustomMenuEntry, DockPosition, Language, LayoutConfig,
    MenuBarConfig, PaneOrientation, ThemeColors, ToolbarActionKind,
};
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
                Some((egui::ResizeDirection::NorthWest, egui::CursorIcon::ResizeNwSe))
            } else if c_right && c_top {
                Some((egui::ResizeDirection::NorthEast, egui::CursorIcon::ResizeNeSw))
            } else if c_left && c_bottom {
                Some((egui::ResizeDirection::SouthWest, egui::CursorIcon::ResizeNeSw))
            } else if c_right && c_bottom {
                Some((egui::ResizeDirection::SouthEast, egui::CursorIcon::ResizeNwSe))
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
        }
    }
}

impl ThemeLayoutEditorState {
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
        let is_ko = config.language == Language::Korean;
        let win_title = if is_ko {
            "🎛 인터페이스 · 메뉴바 · 테마 편집 스튜디오 (UI & Menu Customizer)"
        } else {
            "🎛 UI, Menu Bar & Theme Studio"
        };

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
                            if is_ko {
                                "🎨 테마 & 스타일"
                            } else {
                                "🎨 Theme & Style"
                            },
                        )
                        .clicked()
                    {
                        self.active_tab = 0;
                    }
                    if ui
                        .selectable_label(
                            self.active_tab == 1,
                            if is_ko {
                                "📐 레이아웃 & 버튼 디자인"
                            } else {
                                "📐 Layout & Button Style"
                            },
                        )
                        .clicked()
                    {
                        self.active_tab = 1;
                    }
                    if ui
                        .selectable_label(
                            self.active_tab == 2,
                            if is_ko {
                                "🎛 메뉴바 & 툴바 구성 편집"
                            } else {
                                "🎛 Customize Menu Bar & Toolbar"
                            },
                        )
                        .clicked()
                    {
                        self.active_tab = 2;
                    }
                    if ui
                        .selectable_label(
                            self.active_tab == 3,
                            if is_ko {
                                "💾 JSON 내보내기/가져오기"
                            } else {
                                "💾 JSON Export/Import"
                            },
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
                        if self.render_theme_tab(ui, config, is_ko) {
                            changed = true;
                        }
                    }
                    1 => {
                        if self.render_layout_tab(ui, &mut config.layout, is_ko) {
                            changed = true;
                        }
                    }
                    2 => {
                        if self.render_menubar_customizer_tab(ui, config, is_ko) {
                            changed = true;
                        }
                    }
                    3 => {
                        if self.render_json_tab(ui, config, is_ko) {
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
            // A theme picked or edited here is the user's choice: stop following the
            // system's light or dark setting.
            if serde_json::to_value(&config.theme).ok() != theme_before {
                config.theme_follows_system = false;
            }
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
            ui.add(
                egui::TextEdit::singleline(&mut self.font_path_input)
                    .hint_text(i18n.font_path_hint())
                    .desired_width(320.0),
            );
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

    fn render_theme_tab(&mut self, ui: &mut egui::Ui, config: &mut AppConfig, is_ko: bool) -> bool {
        let mut changed = false;
        self.render_font_section(ui, config);
        ui.separator();

        let i18n = crate::i18n::I18n::new(config.language);
        if ui
            .checkbox(&mut config.theme_follows_system, i18n.theme_follow_system())
            .changed()
        {
            changed = true;
        }

        ui.label(if is_ko {
            "프리셋 테마 선택:"
        } else {
            "Select Theme Preset:"
        });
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
        ui.heading(if is_ko {
            "세부 색상 및 크기 실시간 편집"
        } else {
            "Live Color & Dimension Editor"
        });

        egui::Grid::new("theme_color_grid")
            .num_columns(4)
            .spacing([16.0, 8.0])
            .striped(true)
            .show(ui, |ui| {
                ui.label(if is_ko { "테마 이름" } else { "Theme Name" });
                changed |= ui.text_edit_singleline(&mut config.theme.name).changed();
                ui.label(if is_ko { "다크 모드 기반" } else { "Dark Mode Base" });
                changed |= ui.checkbox(&mut config.theme.is_dark, "").changed();
                ui.end_row();

                ui.label(if is_ko { "기본 배경색" } else { "Primary BG" });
                changed |= ui.color_edit_button_srgb(&mut config.theme.bg_primary).changed();
                ui.label(if is_ko { "보조 배경색" } else { "Secondary BG" });
                changed |= ui.color_edit_button_srgb(&mut config.theme.bg_secondary).changed();
                ui.end_row();

                ui.label(if is_ko { "패널 배경색" } else { "Panel BG" });
                changed |= ui.color_edit_button_srgb(&mut config.theme.bg_panel).changed();
                ui.label(if is_ko { "선택 항목 배경" } else { "Selected BG" });
                changed |= ui.color_edit_button_srgb(&mut config.theme.bg_selected).changed();
                ui.end_row();

                ui.label(if is_ko { "마우스 오버 배경" } else { "Hover BG" });
                changed |= ui.color_edit_button_srgb(&mut config.theme.bg_hover).changed();
                ui.label(if is_ko { "강조색 (Accent)" } else { "Accent Color" });
                changed |= ui.color_edit_button_srgb(&mut config.theme.accent).changed();
                ui.end_row();

                ui.label(if is_ko { "기본 텍스트 색상" } else { "Primary Text" });
                changed |= ui.color_edit_button_srgb(&mut config.theme.text_primary).changed();
                ui.label(if is_ko { "보조 텍스트 색상" } else { "Secondary Text" });
                changed |= ui.color_edit_button_srgb(&mut config.theme.text_secondary).changed();
                ui.end_row();

                ui.label(if is_ko { "테두리 색상" } else { "Border Color" });
                changed |= ui.color_edit_button_srgb(&mut config.theme.border).changed();
                ui.label(if is_ko { "성공 표시 색상" } else { "Success Color" });
                changed |= ui.color_edit_button_srgb(&mut config.theme.success).changed();
                ui.end_row();

                ui.label(if is_ko { "경고 표시 색상" } else { "Warning Color" });
                changed |= ui.color_edit_button_srgb(&mut config.theme.warning).changed();
                ui.label(if is_ko { "위험/오류 색상" } else { "Danger Color" });
                changed |= ui.color_edit_button_srgb(&mut config.theme.danger).changed();
                ui.end_row();
            });

        ui.separator();
        egui::Grid::new("theme_metrics_grid")
            .num_columns(2)
            .spacing([16.0, 8.0])
            .show(ui, |ui| {
                ui.label(if is_ko { "기본 글꼴 크기 (px)" } else { "Font Size (px)" });
                changed |= ui
                    .add(egui::Slider::new(&mut config.theme.font_size, 11.0..=22.0))
                    .changed();
                ui.end_row();

                ui.label(if is_ko { "파일 행 높이 (px)" } else { "File Row Height (px)" });
                changed |= ui
                    .add(egui::Slider::new(&mut config.theme.row_height, 18.0..=40.0))
                    .changed();
                ui.end_row();

                ui.label(if is_ko { "아이콘 크기 배율" } else { "Icon Scale" });
                changed |= ui
                    .add(egui::Slider::new(&mut config.theme.icon_scale, 0.8..=1.8))
                    .changed();
                ui.end_row();

                ui.label(if is_ko { "모서리 둥글기 (Radius)" } else { "Corner Radius" });
                changed |= ui
                    .add(egui::Slider::new(&mut config.theme.corner_radius, 0.0..=14.0))
                    .changed();
                ui.end_row();

                ui.label(if is_ko { "요소 간격 (Spacing)" } else { "Item Spacing" });
                changed |= ui
                    .add(egui::Slider::new(&mut config.theme.item_spacing, 1.0..=10.0))
                    .changed();
                ui.end_row();
            });

        ui.separator();
        ui.horizontal(|ui| {
            ui.label(if is_ko {
                "커스텀 테마로 저장:"
            } else {
                "Save as Custom Theme:"
            });
            ui.text_edit_singleline(&mut self.custom_theme_name_input);
            if ui
                .button(if is_ko { "💾 테마 저장" } else { "💾 Save Theme" })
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
        is_ko: bool,
    ) -> bool {
        let mut changed = false;

        ui.heading(if is_ko {
            "탐색기 패널 분할 방식 (Commander Pane Mode)"
        } else {
            "Commander Pane Orientation"
        });
        ui.horizontal_wrapped(|ui| {
            changed |= ui
                .radio_value(
                    &mut layout.pane_orientation,
                    PaneOrientation::HorizontalDual,
                    if is_ko {
                        "◫ 좌/우 2분할 (기본 Commander)"
                    } else {
                        "◫ Left/Right Dual Pane"
                    },
                )
                .changed();
            changed |= ui
                .radio_value(
                    &mut layout.pane_orientation,
                    PaneOrientation::VerticalDual,
                    if is_ko {
                        "⬒ 상/하 2분할"
                    } else {
                        "⬒ Top/Bottom Dual Pane"
                    },
                )
                .changed();
            changed |= ui
                .radio_value(
                    &mut layout.pane_orientation,
                    PaneOrientation::SinglePane,
                    if is_ko {
                        "⬜ 단일 패널 (Single)"
                    } else {
                        "⬜ Single Pane"
                    },
                )
                .changed();
            changed |= ui
                .radio_value(
                    &mut layout.pane_orientation,
                    PaneOrientation::TriplePane,
                    if is_ko {
                        "⫼ 3분할 패널 (Triple Commander)"
                    } else {
                        "⫼ Triple Pane"
                    },
                )
                .changed();
        });

        ui.separator();
        ui.heading(if is_ko {
            "탐색기 패널 및 내장 터미널(TTY) 위치"
        } else {
            "Explorer Panels & Built-in TTY Dock Position"
        });
        ui.horizontal_wrapped(|ui| {
            changed |= ui
                .checkbox(
                    &mut layout.show_nav_sidebar,
                    if is_ko {
                        "탐색 사이드바"
                    } else {
                        "Navigation sidebar"
                    },
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut layout.show_preview_pane,
                    if is_ko {
                        "미리 보기 창"
                    } else {
                        "Preview pane"
                    },
                )
                .changed();
        });

        egui::Grid::new("dock_positions_grid")
            .num_columns(2)
            .spacing([16.0, 10.0])
            .show(ui, |ui| {
                ui.label(if is_ko {
                    "내장 TTY 터미널 위치:"
                } else {
                    "Built-in TTY Terminal Position:"
                });
                ui.horizontal(|ui| {
                    changed |= ui
                        .selectable_value(
                            &mut layout.tty_position,
                            DockPosition::Bottom,
                            if is_ko { "하단 도킹" } else { "Bottom Dock" },
                        )
                        .changed();
                    changed |= ui
                        .selectable_value(
                            &mut layout.tty_position,
                            DockPosition::Top,
                            if is_ko { "상단 도킹" } else { "Top Dock" },
                        )
                        .changed();
                    changed |= ui
                        .selectable_value(
                            &mut layout.tty_position,
                            DockPosition::Floating,
                            if is_ko { "독립 창" } else { "Floating" },
                        )
                        .changed();
                    changed |= ui
                        .selectable_value(
                            &mut layout.tty_position,
                            DockPosition::Hidden,
                            if is_ko { "숨김" } else { "Hidden" },
                        )
                        .changed();
                });
                ui.end_row();

                ui.label(if is_ko {
                    "AI 패널 너비"
                } else {
                    "AI Panel Width"
                });
                changed |= ui
                    .add(egui::Slider::new(&mut layout.ai_sidebar_width, 260.0..=620.0))
                    .changed();
                ui.end_row();

                ui.label(if is_ko { "내장 터미널 높이" } else { "TTY Dock Height" });
                changed |= ui
                    .add(egui::Slider::new(&mut layout.tty_height, 120.0..=500.0))
                    .changed();
                ui.end_row();
            });

        ui.separator();
        ui.heading(if is_ko {
            "버튼 디자인 및 아이콘 라벨 표시 설정"
        } else {
            "Button Style & Icon Label Options"
        });
        ui.horizontal_wrapped(|ui| {
            changed |= ui
                .checkbox(
                    &mut layout.borderless_buttons,
                    if is_ko {
                        "✨ 버튼 테두리 숨김 (모던 탐색기 플랫 버튼 디자인)"
                    } else {
                        "✨ Borderless Flat Explorer Buttons"
                    },
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut layout.show_button_labels,
                    if is_ko {
                        "🏷 아이콘 옆에 텍스트 라벨 함께 표시 (해제 시 아이콘만 표시하고 마우스 오버 시 툴팁 표시)"
                    } else {
                        "🏷 Show Text Labels Next to Icons (Uncheck for compact icon-only + hover tooltips)"
                    },
                )
                .changed();
        });

        ui.separator();
        ui.heading(if is_ko {
            "UI 구성 요소 및 컬럼 표시 설정"
        } else {
            "UI Chrome & File List Columns"
        });

        ui.horizontal_wrapped(|ui| {
            changed |= ui
                .checkbox(
                    &mut layout.show_toolbar,
                    if is_ko { "상단 툴바 표시" } else { "Show Toolbar" },
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut layout.show_drive_bar,
                    if is_ko { "드라이브 바 표시" } else { "Show Drive Bar" },
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut layout.show_breadcrumbs,
                    if is_ko { "경로 탐색 바 표시" } else { "Show Breadcrumbs" },
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut layout.show_function_key_bar,
                    if is_ko {
                        "하단 기능키 바 (F3~F8) 표시"
                    } else {
                        "Show Function Key Bar (F3-F8)"
                    },
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut layout.show_status_bar,
                    if is_ko { "상태 표시줄" } else { "Show Status Bar" },
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut layout.show_hidden_files,
                    if is_ko { "숨김 파일 표시" } else { "Show Hidden Files" },
                )
                .changed();
        });

        ui.horizontal_wrapped(|ui| {
            changed |= ui
                .checkbox(
                    &mut layout.show_ext_column,
                    if is_ko { "확장자 컬럼" } else { "Extension Column" },
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut layout.show_category_column,
                    if is_ko { "종류 컬럼" } else { "Category Column" },
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut layout.show_size_column,
                    if is_ko { "크기 컬럼" } else { "Size Column" },
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut layout.show_date_column,
                    if is_ko { "수정일 컬럼" } else { "Modified Date Column" },
                )
                .changed();
        });

        changed
    }

    fn render_menubar_customizer_tab(
        &mut self,
        ui: &mut egui::Ui,
        config: &mut AppConfig,
        is_ko: bool,
    ) -> bool {
        let mut changed = false;

        // 1. Quick Button & Label Display Mode
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.strong(if is_ko {
                "🔘 버튼 스타일 및 아이콘 라벨 옵션"
            } else {
                "🔘 Button Visual Style & Icon Labels"
            });
            ui.horizontal_wrapped(|ui| {
                changed |= ui
                    .checkbox(
                        &mut config.layout.borderless_buttons,
                        if is_ko {
                            "버튼 테두리 제거 (평소에는 테두리 없이 깔끔하게 표시, 마우스 오버 시 하이라이트)"
                        } else {
                            "Borderless Buttons (Flat explorer style, highlight on hover)"
                        },
                    )
                    .changed();
            });
            ui.horizontal_wrapped(|ui| {
                changed |= ui
                    .checkbox(
                        &mut config.layout.show_button_labels,
                        if is_ko {
                            "툴바 아이콘에 텍스트 라벨 함께 표시 (체크 해제 시 아이콘만 컴팩트하게 표시하며, 마우스를 올리면 툴팁으로 기능 이름과 단축키를 안내)"
                        } else {
                            "Show text labels next to toolbar icons (Uncheck for compact icon-only mode with hover tooltips)"
                        },
                    )
                    .changed();
            });
        });

        ui.add_space(6.0);

        // 2. Top Menu Bar Sections (Show/Hide & Reorder)
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong(if is_ko {
                    "📋 상단 메뉴바 항목 구성 (표시/숨기기 및 순서 변경)"
                } else {
                    "📋 Top Menu Bar Sections (Show/Hide & Reorder)"
                });
                if ui
                    .small_button(if is_ko {
                        "↺ 기본 메뉴바 복원"
                    } else {
                        "↺ Reset Menu Bar"
                    })
                    .clicked()
                {
                    config.menubar.sections = MenuBarConfig::default().sections;
                    changed = true;
                }
            });
            ui.small(if is_ko {
                "필요하지 않은 메뉴는 체크를 해제해 숨기거나, ▲/▼ 버튼으로 상단 메뉴바의 순서를 자유롭게 변경할 수 있습니다."
            } else {
                "Uncheck menus to hide them from the top bar, or use ▲/▼ to reorder them."
            });

            let mut swap_sec: Option<(usize, usize)> = None;
            let sec_len = config.menubar.sections.len();
            egui::Grid::new("menubar_sections_custom_grid")
                .striped(true)
                .num_columns(4)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    for (idx, item) in config.menubar.sections.iter_mut().enumerate() {
                        if ui.checkbox(&mut item.visible, "").changed() {
                            changed = true;
                        }
                        ui.strong(item.section.label(is_ko));
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(idx > 0, egui::Button::new("▲").small())
                                .on_hover_text(if is_ko { "위로 이동" } else { "Move Up" })
                                .clicked()
                            {
                                swap_sec = Some((idx, idx - 1));
                            }
                            if ui
                                .add_enabled(idx + 1 < sec_len, egui::Button::new("▼").small())
                                .on_hover_text(if is_ko { "아래로 이동" } else { "Move Down" })
                                .clicked()
                            {
                                swap_sec = Some((idx, idx + 1));
                            }
                        });
                        ui.small(item.section.description(is_ko));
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
                ui.strong(if is_ko {
                    "🛠 상단 빠른 실행 툴바 아이콘 구성 (추가/숨기기 및 순서 변경)"
                } else {
                    "🛠 Quick Action Toolbar Buttons (Add/Hide & Reorder)"
                });
                if ui
                    .small_button(if is_ko {
                        "↺ 기본 툴바 복원"
                    } else {
                        "↺ Reset Toolbar"
                    })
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
                        if ui.checkbox(&mut item.visible, "").changed() {
                            changed = true;
                        }
                        ui.strong(item.action.label(is_ko));
                        ui.colored_label(
                            ui.visuals().hyperlink_color,
                            item.action.shortcut(),
                        );
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(idx > 0, egui::Button::new("▲").small())
                                .clicked()
                            {
                                swap_tb = Some((idx, idx - 1));
                            }
                            if ui
                                .add_enabled(idx + 1 < tb_len, egui::Button::new("▼").small())
                                .clicked()
                            {
                                swap_tb = Some((idx, idx + 1));
                            }
                        });
                        ui.small(item.action.description(is_ko));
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
            ui.strong(if is_ko {
                "➕ 사용자 정의 메뉴 / 툴바 버튼 직접 추가"
            } else {
                "➕ Add Custom Menu or Toolbar Item"
            });
            ui.small(if is_ko {
                "자주 쓰는 내장 기능, 특정 폴더 이동, 또는 사용자 셸 명령을 상단 메뉴바나 툴바에 직접 추가할 수 있습니다."
            } else {
                "Add custom built-in commands, folder shortcuts, or shell scripts to the Menu Bar or Toolbar."
            });

            ui.horizontal_wrapped(|ui| {
                ui.label(if is_ko { "이름:" } else { "Label:" });
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_menu_label)
                        .desired_width(120.0)
                        .hint_text(if is_ko { "예: 코드 열기" } else { "e.g. Open Code" }),
                );
                ui.label(if is_ko { "툴팁 설명:" } else { "Tooltip:" });
                ui.add(
                    egui::TextEdit::singleline(&mut self.new_menu_tooltip)
                        .desired_width(180.0)
                        .hint_text(if is_ko {
                            "마우스 오버 시 표시될 설명"
                        } else {
                            "Hover description"
                        }),
                );
                ui.checkbox(
                    &mut self.new_menu_in_menubar,
                    if is_ko { "메뉴바에 표시" } else { "In Menu Bar" },
                );
                ui.checkbox(
                    &mut self.new_menu_in_toolbar,
                    if is_ko { "툴바에 표시" } else { "In Toolbar" },
                );
            });

            ui.horizontal_wrapped(|ui| {
                ui.label(if is_ko { "동작 유형:" } else { "Action Type:" });
                ui.selectable_value(
                    &mut self.new_menu_cmd_kind,
                    0,
                    if is_ko { "내장 기능 실행" } else { "Built-in Command" },
                );
                ui.selectable_value(
                    &mut self.new_menu_cmd_kind,
                    1,
                    if is_ko { "특정 폴더로 이동" } else { "Open Folder Path" },
                );
                ui.selectable_value(
                    &mut self.new_menu_cmd_kind,
                    2,
                    if is_ko { "셸 명령 실행 (TTY)" } else { "Run Shell Command" },
                );
            });

            ui.horizontal_wrapped(|ui| {
                match self.new_menu_cmd_kind {
                    0 => {
                        egui::ComboBox::from_id_salt("custom_menu_builtin_combo")
                            .selected_text(self.new_menu_builtin_action.label(is_ko))
                            .show_ui(ui, |ui| {
                                for &act in ToolbarActionKind::all() {
                                    ui.selectable_value(
                                        &mut self.new_menu_builtin_action,
                                        act,
                                        format!("{} ({})", act.label(is_ko), act.description(is_ko)),
                                    );
                                }
                            });
                    }
                    1 => {
                        ui.label(if is_ko { "폴더 경로:" } else { "Folder Path:" });
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_menu_param)
                                .desired_width(240.0)
                                .hint_text("C:\\Develop"),
                        );
                    }
                    _ => {
                        ui.label(if is_ko { "셸 명령어:" } else { "Command:" });
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_menu_param)
                                .desired_width(240.0)
                                .hint_text("git status -sb"),
                        );
                    }
                }

                if ui
                    .button(
                        egui::RichText::new(if is_ko {
                            "➕ 메뉴/버튼 추가"
                        } else {
                            "➕ Add Item"
                        })
                        .strong(),
                    )
                    .clicked()
                {
                    let label = if self.new_menu_label.trim().is_empty() {
                        if self.new_menu_cmd_kind == 0 {
                            self.new_menu_builtin_action.label(is_ko).to_string()
                        } else {
                            "Custom Action".to_string()
                        }
                    } else {
                        self.new_menu_label.trim().to_string()
                    };
                    let tooltip = if self.new_menu_tooltip.trim().is_empty() {
                        if self.new_menu_cmd_kind == 0 {
                            self.new_menu_builtin_action.description(is_ko).to_string()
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
                                if is_ko { "메뉴바" } else { "Menu Bar" },
                            )
                            .changed();
                        changed |= ui
                            .checkbox(
                                &mut entry.show_in_toolbar,
                                if is_ko { "툴바" } else { "Toolbar" },
                            )
                            .changed();
                        if ui
                            .small_button("🗑")
                            .on_hover_text(if is_ko { "삭제" } else { "Delete" })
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

    fn render_json_tab(&mut self, ui: &mut egui::Ui, config: &mut AppConfig, is_ko: bool) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            if ui
                .button(if is_ko {
                    "현재 테마 JSON 새로고침"
                } else {
                    "Refresh Current Theme JSON"
                })
                .clicked()
            {
                self.json_buffer = serde_json::to_string_pretty(&config.theme).unwrap_or_default();
            }
            if ui
                .button(if is_ko {
                    "JSON에서 테마 적용"
                } else {
                    "Apply Theme from JSON"
                })
                .clicked()
            {
                match serde_json::from_str::<ThemeColors>(&self.json_buffer) {
                    Ok(parsed) => {
                        config.theme = parsed;
                        self.status_message = if is_ko {
                            "JSON 테마가 성공적으로 적용되었습니다.".to_string()
                        } else {
                            "Theme applied from JSON successfully.".to_string()
                        };
                        changed = true;
                    }
                    Err(e) => {
                        self.status_message = format!("JSON Error: {}", e);
                    }
                }
            }
        });
        ui.add(
            egui::TextEdit::multiline(&mut self.json_buffer)
                .code_editor()
                .desired_rows(16)
                .desired_width(f32::INFINITY),
        );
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
}
