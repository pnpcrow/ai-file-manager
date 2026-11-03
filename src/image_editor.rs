use crate::i18n::I18n;
use eframe::egui;
use image::{imageops::FilterType, DynamicImage, GenericImageView};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub enum ImageEditOp {
    Rotate90Cw,
    Rotate90Ccw,
    Rotate180,
    FlipHorizontal,
    FlipVertical,
    ResizePercent(u32),
    ResizeExact {
        width: u32,
        height: u32,
        preserve_aspect: bool,
    },
    Grayscale,
    Invert,
    Brightness(i32),
    Contrast(f32),
    ConvertFormat(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveTargetMode {
    OverwriteInPlace,
    SaveAsCopy,
}

#[derive(Debug, Clone)]
pub struct ImageQuickEditState {
    pub custom_width: u32,
    pub custom_height: u32,
    pub preserve_aspect: bool,
    pub save_mode: SaveTargetMode,
    pub target_format: String,
    pub brightness_delta: i32,
    pub contrast_delta: f32,
    pub last_status: Option<String>,
    pub bound_path: Option<PathBuf>,
    pub show_overlay_tools: bool,
}

impl Default for ImageQuickEditState {
    fn default() -> Self {
        Self {
            custom_width: 1280,
            custom_height: 720,
            preserve_aspect: true,
            save_mode: SaveTargetMode::OverwriteInPlace,
            target_format: "png".to_string(),
            brightness_delta: 15,
            contrast_delta: 15.0,
            last_status: None,
            bound_path: None,
            show_overlay_tools: true,
        }
    }
}

impl ImageQuickEditState {
    pub fn sync_dimensions(&mut self, path: &Path, width: u32, height: u32) {
        if self.bound_path.as_deref() != Some(path) {
            self.bound_path = Some(path.to_path_buf());
            self.custom_width = width.max(1);
            self.custom_height = height.max(1);
        }
    }
}

pub fn apply_image_operation(
    source_path: &Path,
    op: &ImageEditOp,
    save_mode: SaveTargetMode,
) -> Result<PathBuf, String> {
    let img = image::open(source_path)
        .map_err(|e| format!("Failed to decode image {}: {}", source_path.display(), e))?;
    let (orig_w, orig_h) = img.dimensions();

    let transformed: DynamicImage = match op {
        ImageEditOp::Rotate90Cw => img.rotate90(),
        ImageEditOp::Rotate90Ccw => img.rotate270(),
        ImageEditOp::Rotate180 => img.rotate180(),
        ImageEditOp::FlipHorizontal => img.fliph(),
        ImageEditOp::FlipVertical => img.flipv(),
        ImageEditOp::ResizePercent(pct) => {
            let p = (*pct).clamp(1, 800);
            let nw = ((orig_w as u64 * p as u64) / 100).max(1) as u32;
            let nh = ((orig_h as u64 * p as u64) / 100).max(1) as u32;
            img.resize_exact(nw, nh, FilterType::Lanczos3)
        }
        ImageEditOp::ResizeExact {
            width,
            height,
            preserve_aspect,
        } => {
            let nw = (*width).max(1);
            let nh = (*height).max(1);
            if *preserve_aspect {
                img.resize(nw, nh, FilterType::Lanczos3)
            } else {
                img.resize_exact(nw, nh, FilterType::Lanczos3)
            }
        }
        ImageEditOp::Grayscale => img.grayscale(),
        ImageEditOp::Invert => {
            let mut copy = img.clone();
            copy.invert();
            copy
        }
        ImageEditOp::Brightness(delta) => img.brighten(*delta),
        ImageEditOp::Contrast(c) => img.adjust_contrast(*c),
        ImageEditOp::ConvertFormat(_) => img,
    };

    let parent = source_path.parent().unwrap_or_else(|| Path::new("."));
    let stem = source_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("image");
    let orig_ext = source_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("png");

    let out_path = match op {
        ImageEditOp::ConvertFormat(new_ext) => parent.join(format!(
            "{}_converted.{}",
            stem,
            new_ext.trim_start_matches('.')
        )),
        _ => match save_mode {
            SaveTargetMode::OverwriteInPlace => source_path.to_path_buf(),
            SaveTargetMode::SaveAsCopy => {
                let suffix = match op {
                    ImageEditOp::Rotate90Cw => "rot90cw",
                    ImageEditOp::Rotate90Ccw => "rot90ccw",
                    ImageEditOp::Rotate180 => "rot180",
                    ImageEditOp::FlipHorizontal => "fliph",
                    ImageEditOp::FlipVertical => "flipv",
                    ImageEditOp::ResizePercent(p) => {
                        return save_image_to_disk(
                            &transformed,
                            &parent.join(format!("{}_{}pct.{}", stem, p, orig_ext)),
                        );
                    }
                    ImageEditOp::ResizeExact { width, height, .. } => {
                        return save_image_to_disk(
                            &transformed,
                            &parent.join(format!("{}_{}x{}.{}", stem, width, height, orig_ext)),
                        );
                    }
                    ImageEditOp::Grayscale => "gray",
                    ImageEditOp::Invert => "invert",
                    ImageEditOp::Brightness(_) => "bright",
                    ImageEditOp::Contrast(_) => "contrast",
                    ImageEditOp::ConvertFormat(_) => "conv",
                };
                parent.join(format!("{}_{}.{}", stem, suffix, orig_ext))
            }
        },
    };

    save_image_to_disk(&transformed, &out_path)
}

fn save_image_to_disk(img: &DynamicImage, out_path: &Path) -> Result<PathBuf, String> {
    img.save(out_path)
        .map_err(|e| format!("Failed to save image to {}: {}", out_path.display(), e))?;
    Ok(out_path.to_path_buf())
}

/// Renders the Image Quick Edit submenu inside a right-click Context Menu
pub fn render_image_context_menu(
    ui: &mut egui::Ui,
    image_path: &Path,
    i18n: &I18n,
    is_ko: bool,
) -> Option<Result<PathBuf, String>> {
    let mut result = None;

    ui.menu_button(format!("🎨 {}", i18n.image_quick_edit()), |ui| {
        ui.label(
            egui::RichText::new(if is_ko {
                "즉시 회전 및 반전 (원본 저장)"
            } else {
                "Quick Rotate & Flip (In-Place)"
            })
            .small()
            .strong(),
        );
        if ui.button(i18n.rotate_cw()).clicked() {
            result = Some(apply_image_operation(
                image_path,
                &ImageEditOp::Rotate90Cw,
                SaveTargetMode::OverwriteInPlace,
            ));
            ui.close_menu();
        }
        if ui.button(i18n.rotate_ccw()).clicked() {
            result = Some(apply_image_operation(
                image_path,
                &ImageEditOp::Rotate90Ccw,
                SaveTargetMode::OverwriteInPlace,
            ));
            ui.close_menu();
        }
        if ui.button(i18n.rotate_180()).clicked() {
            result = Some(apply_image_operation(
                image_path,
                &ImageEditOp::Rotate180,
                SaveTargetMode::OverwriteInPlace,
            ));
            ui.close_menu();
        }
        if ui.button(i18n.flip_horizontal()).clicked() {
            result = Some(apply_image_operation(
                image_path,
                &ImageEditOp::FlipHorizontal,
                SaveTargetMode::OverwriteInPlace,
            ));
            ui.close_menu();
        }
        if ui.button(i18n.flip_vertical()).clicked() {
            result = Some(apply_image_operation(
                image_path,
                &ImageEditOp::FlipVertical,
                SaveTargetMode::OverwriteInPlace,
            ));
            ui.close_menu();
        }

        ui.separator();
        ui.label(
            egui::RichText::new(if is_ko {
                "빠른 리사이즈 (사본 저장)"
            } else {
                "Quick Resize (Save as Copy)"
            })
            .small()
            .strong(),
        );
        for pct in [25u32, 50, 75, 150, 200] {
            let label = if is_ko {
                format!("📐 {}% 크기로 리사이즈 (사본)", pct)
            } else {
                format!("📐 Resize to {}% (Copy)", pct)
            };
            if ui.button(label).clicked() {
                result = Some(apply_image_operation(
                    image_path,
                    &ImageEditOp::ResizePercent(pct),
                    SaveTargetMode::SaveAsCopy,
                ));
                ui.close_menu();
            }
        }
        for (w, h, tag) in [
            (1920u32, 1080u32, "FHD 1920x1080"),
            (1280, 720, "HD 1280x720"),
            (800, 600, "Web 800x600"),
            (512, 512, "Icon 512x512"),
        ] {
            if ui.button(format!("📐 {}", tag)).clicked() {
                result = Some(apply_image_operation(
                    image_path,
                    &ImageEditOp::ResizeExact {
                        width: w,
                        height: h,
                        preserve_aspect: true,
                    },
                    SaveTargetMode::SaveAsCopy,
                ));
                ui.close_menu();
            }
        }

        ui.separator();
        ui.label(
            egui::RichText::new(if is_ko {
                "색상 효과 및 포맷 변환 (사본)"
            } else {
                "Filters & Format Conversion (Copy)"
            })
            .small()
            .strong(),
        );
        if ui
            .button(if is_ko {
                "🌑 흑백 변환 (Grayscale)"
            } else {
                "🌑 Grayscale"
            })
            .clicked()
        {
            result = Some(apply_image_operation(
                image_path,
                &ImageEditOp::Grayscale,
                SaveTargetMode::SaveAsCopy,
            ));
            ui.close_menu();
        }
        if ui
            .button(if is_ko {
                "🌗 색상 반전 (Invert)"
            } else {
                "🌗 Invert Colors"
            })
            .clicked()
        {
            result = Some(apply_image_operation(
                image_path,
                &ImageEditOp::Invert,
                SaveTargetMode::SaveAsCopy,
            ));
            ui.close_menu();
        }
        for fmt in ["png", "jpg", "webp", "bmp"] {
            if ui
                .button(format!("🔄 Convert -> .{}", fmt.to_uppercase()))
                .clicked()
            {
                result = Some(apply_image_operation(
                    image_path,
                    &ImageEditOp::ConvertFormat(fmt.to_string()),
                    SaveTargetMode::SaveAsCopy,
                ));
                ui.close_menu();
            }
        }
    });

    result
}

/// Renders a compact, floating Material 3 Overlay Pill Bar over the bottom of the Image Preview canvas.
/// Takes zero layout space from the image viewer and provides 1-click Rotate, Flip, Resize popover,
/// Filters/Save-mode popover, and Zoom controls.
pub fn render_preview_image_overlay(
    ctx: &egui::Context,
    image_path: &Path,
    img_w: u32,
    img_h: u32,
    fit_to_window: &mut bool,
    image_zoom: &mut f32,
    state: &mut ImageQuickEditState,
    i18n: &I18n,
    is_ko: bool,
) -> Option<Result<PathBuf, String>> {
    let mut triggered = None;

    egui::Area::new(egui::Id::new("preview_image_floating_overlay_pill"))
        .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -14.0))
        .order(egui::Order::Foreground)
        .interactable(true)
        .show(ctx, |ui| {
            let p = crate::ui_kit::Palette::of(ui);
            let pill_frame = egui::Frame::none()
                .fill(p.bg_elevated)
                .rounding(egui::Rounding::same(22.0))
                .stroke(egui::Stroke::new(1.0_f32, p.border_strong))
                .shadow(ui.style().visuals.popup_shadow)
                .inner_margin(egui::Margin::symmetric(12.0, 6.0));

            pill_frame.show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;

                    // Toggle button to collapse/expand the floating overlay tools
                    let toggle_label = if state.show_overlay_tools {
                        "🎨"
                    } else if is_ko {
                        "🎨 편집/줌"
                    } else {
                        "🎨 Edit/Zoom"
                    };
                    let toggle_tip = if is_ko {
                        "오버레이 편집 바 접기/펼치기"
                    } else {
                        "Toggle Overlay Edit Bar"
                    };
                    let toggle = ui.small_button(toggle_label).on_hover_text(toggle_tip);
                    if crate::ui_kit::named(toggle, egui::WidgetType::Button, toggle_tip, None)
                        .clicked()
                    {
                        state.show_overlay_tools = !state.show_overlay_tools;
                    }

                    if !state.show_overlay_tools {
                        ui.small(
                            egui::RichText::new(format!("{}×{}", img_w, img_h))
                                .color(crate::ui_kit::Palette::of(ui).text_3),
                        );
                        return;
                    }

                    ui.separator();

                    // 1-Click Rotate & Flip Icon Buttons
                    let ccw = i18n.rotate_ccw();
                    let ccw_btn = ui.button("↺").on_hover_text(ccw);
                    if crate::ui_kit::named(ccw_btn, egui::WidgetType::Button, ccw, None).clicked()
                    {
                        triggered = Some(apply_image_operation(
                            image_path,
                            &ImageEditOp::Rotate90Ccw,
                            state.save_mode,
                        ));
                    }
                    let cw = i18n.rotate_cw();
                    let cw_btn = ui.button("↻").on_hover_text(cw);
                    if crate::ui_kit::named(cw_btn, egui::WidgetType::Button, cw, None).clicked() {
                        triggered = Some(apply_image_operation(
                            image_path,
                            &ImageEditOp::Rotate90Cw,
                            state.save_mode,
                        ));
                    }
                    let flip_h = i18n.flip_horizontal();
                    let flip_h_btn = ui.button("↔").on_hover_text(flip_h);
                    if crate::ui_kit::named(flip_h_btn, egui::WidgetType::Button, flip_h, None)
                        .clicked()
                    {
                        triggered = Some(apply_image_operation(
                            image_path,
                            &ImageEditOp::FlipHorizontal,
                            state.save_mode,
                        ));
                    }
                    let flip_v = i18n.flip_vertical();
                    let flip_v_btn = ui.button("↕").on_hover_text(flip_v);
                    if crate::ui_kit::named(flip_v_btn, egui::WidgetType::Button, flip_v, None)
                        .clicked()
                    {
                        triggered = Some(apply_image_operation(
                            image_path,
                            &ImageEditOp::FlipVertical,
                            state.save_mode,
                        ));
                    }

                    // Compact Resize Popover Menu
                    ui.menu_button(if is_ko { "📐 크기" } else { "📐 Resize" }, |ui| {
                        ui.set_min_width(210.0);
                        ui.small(if is_ko {
                            "빠른 비율 리사이즈"
                        } else {
                            "Quick Scale"
                        });
                        ui.horizontal_wrapped(|ui| {
                            for pct in [25u32, 50, 75, 150, 200] {
                                if ui.small_button(format!("{}%", pct)).clicked() {
                                    triggered = Some(apply_image_operation(
                                        image_path,
                                        &ImageEditOp::ResizePercent(pct),
                                        state.save_mode,
                                    ));
                                    ui.close_menu();
                                }
                            }
                        });
                        ui.separator();
                        ui.small(if is_ko {
                            "해상도 직접 지정"
                        } else {
                            "Custom Dimensions"
                        });
                        ui.horizontal(|ui| {
                            ui.label("W");
                            ui.add(
                                egui::DragValue::new(&mut state.custom_width)
                                    .range(1..=16384)
                                    .speed(4.0),
                            );
                            ui.label("× H");
                            ui.add(
                                egui::DragValue::new(&mut state.custom_height)
                                    .range(1..=16384)
                                    .speed(4.0),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.checkbox(
                                &mut state.preserve_aspect,
                                if is_ko { "비율 유지" } else { "Aspect" },
                            );
                            if ui.button(if is_ko { "적용" } else { "Apply" }).clicked() {
                                triggered = Some(apply_image_operation(
                                    image_path,
                                    &ImageEditOp::ResizeExact {
                                        width: state.custom_width,
                                        height: state.custom_height,
                                        preserve_aspect: state.preserve_aspect,
                                    },
                                    state.save_mode,
                                ));
                                ui.close_menu();
                            }
                        });
                    });

                    // Compact Filter & Save Target Popover Menu
                    ui.menu_button(if is_ko { "✨ 효과" } else { "✨ Filter" }, |ui| {
                        ui.set_min_width(180.0);
                        ui.small(if is_ko { "저장 방식" } else { "Save Mode" });
                        ui.radio_value(
                            &mut state.save_mode,
                            SaveTargetMode::OverwriteInPlace,
                            if is_ko {
                                "원본 덮어쓰기"
                            } else {
                                "Overwrite"
                            },
                        );
                        ui.radio_value(
                            &mut state.save_mode,
                            SaveTargetMode::SaveAsCopy,
                            if is_ko {
                                "사본으로 저장"
                            } else {
                                "Save Copy"
                            },
                        );
                        ui.separator();
                        if ui
                            .button(if is_ko {
                                "🌑 흑백 변환"
                            } else {
                                "🌑 Grayscale"
                            })
                            .clicked()
                        {
                            triggered = Some(apply_image_operation(
                                image_path,
                                &ImageEditOp::Grayscale,
                                state.save_mode,
                            ));
                            ui.close_menu();
                        }
                        if ui
                            .button(if is_ko {
                                "🌗 색상 반전"
                            } else {
                                "🌗 Invert"
                            })
                            .clicked()
                        {
                            triggered = Some(apply_image_operation(
                                image_path,
                                &ImageEditOp::Invert,
                                state.save_mode,
                            ));
                            ui.close_menu();
                        }
                        ui.horizontal(|ui| {
                            if ui
                                .small_button(if is_ko { "☀ 밝기+" } else { "☀ Bright+" })
                                .clicked()
                            {
                                triggered = Some(apply_image_operation(
                                    image_path,
                                    &ImageEditOp::Brightness(20),
                                    state.save_mode,
                                ));
                                ui.close_menu();
                            }
                            if ui
                                .small_button(if is_ko {
                                    "🌙 밝기-"
                                } else {
                                    "🌙 Bright-"
                                })
                                .clicked()
                            {
                                triggered = Some(apply_image_operation(
                                    image_path,
                                    &ImageEditOp::Brightness(-20),
                                    state.save_mode,
                                ));
                                ui.close_menu();
                            }
                        });
                        ui.separator();
                        ui.small(if is_ko {
                            "포맷 변환 (사본)"
                        } else {
                            "Convert Format"
                        });
                        ui.horizontal(|ui| {
                            for fmt in ["png", "jpg", "webp", "bmp"] {
                                if ui.small_button(fmt.to_uppercase()).clicked() {
                                    triggered = Some(apply_image_operation(
                                        image_path,
                                        &ImageEditOp::ConvertFormat(fmt.to_string()),
                                        SaveTargetMode::SaveAsCopy,
                                    ));
                                    ui.close_menu();
                                }
                            }
                        });
                    });

                    ui.separator();

                    // Compact Zoom & Fit Controls inside the same overlay pill
                    let fit_label = if is_ko { "맞춤" } else { "Fit" };
                    if ui.selectable_label(*fit_to_window, fit_label).clicked() {
                        *fit_to_window = !*fit_to_window;
                    }
                    if !*fit_to_window {
                        let zoom_out = i18n.zoom_out();
                        let out = ui.small_button("➖");
                        if crate::ui_kit::named(out, egui::WidgetType::Button, zoom_out, None)
                            .clicked()
                        {
                            *image_zoom = (*image_zoom - 0.25).clamp(0.1, 5.0);
                        }
                        if ui
                            .small_button(format!("{:.0}%", *image_zoom * 100.0))
                            .on_hover_text("100% Reset")
                            .clicked()
                        {
                            *image_zoom = 1.0;
                        }
                        let zoom_in = i18n.zoom_in();
                        let inn = ui.small_button("➕");
                        if crate::ui_kit::named(inn, egui::WidgetType::Button, zoom_in, None)
                            .clicked()
                        {
                            *image_zoom = (*image_zoom + 0.25).clamp(0.1, 5.0);
                        }
                    }

                    ui.small(
                        egui::RichText::new(format!("{}×{}", img_w, img_h))
                            .color(crate::ui_kit::Palette::of(ui).text_3),
                    );
                });
            });
        });

    triggered
}

#[cfg(test)]
mod screen_reader_tests {
    use super::*;
    use crate::config::Language;
    use egui::accesskit::Role;

    /// Rotate, flip and zoom controls are named from their tooltips, not the glyphs.
    #[test]
    fn image_tools_are_named_for_a_screen_reader() {
        let ctx = egui::Context::default();
        let mut fit = false;
        let mut zoom = 1.0;
        let mut state = ImageQuickEditState::default();
        let i18n = I18n::new(Language::English);
        let heard = crate::ui_kit::heard(&ctx, |ctx| {
            let _ = render_preview_image_overlay(
                ctx,
                Path::new("picture.png"),
                32,
                32,
                &mut fit,
                &mut zoom,
                &mut state,
                &i18n,
                false,
            );
        });
        for name in [
            i18n.rotate_ccw(),
            i18n.rotate_cw(),
            i18n.flip_horizontal(),
            i18n.flip_vertical(),
            "Zoom out",
            "Zoom in",
            "Toggle Overlay Edit Bar",
        ] {
            assert!(
                heard
                    .iter()
                    .any(|(r, n, _)| *r == Role::Button && n == name),
                "{name}: {heard:?}"
            );
        }
    }
}
