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

std::thread_local! {
    static IMAGE_JOB: std::cell::RefCell<Option<std::sync::mpsc::Receiver<Result<PathBuf, String>>>> =
        const { std::cell::RefCell::new(None) };
}

fn queue_image_edit(source: &Path, op: &ImageEditOp, mode: SaveTargetMode) {
    let source = source.to_path_buf();
    let op = op.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("image-save".into())
        .spawn(move || {
            let result = apply_image_operation(&source, &op, mode);
            let _ = tx.send(result);
        });
    if spawned.is_ok() {
        IMAGE_JOB.with(|slot| *slot.borrow_mut() = Some(rx));
    }
}

pub fn image_edit_pending() -> bool {
    IMAGE_JOB.with(|slot| slot.borrow().is_some())
}

/// The image edit started from the context menu, if it has finished.
pub fn poll_image_edit() -> Option<Result<PathBuf, String>> {
    IMAGE_JOB.with(|slot| {
        let mut slot = slot.borrow_mut();
        let rx = slot.as_ref()?;
        match rx.try_recv() {
            Ok(result) => {
                *slot = None;
                Some(result)
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                *slot = None;
                Some(Err("the image save stopped before it finished".into()))
            }
        }
    })
}

pub fn apply_image_operation(
    source_path: &Path,
    op: &ImageEditOp,
    save_mode: SaveTargetMode,
) -> Result<PathBuf, String> {
    if preview_path_is_link(source_path) {
        return Err(format!("refused a link: {}", source_path.display()));
    }
    apply_image_operation_inner(source_path, op, save_mode)
}

/// The preview overlay's edit. Same path as the file-list menu: a link is
/// refused, and the bytes are written to a temporary file before the name changes.
pub fn apply_preview_image_operation(
    source_path: &Path,
    op: &ImageEditOp,
    save_mode: SaveTargetMode,
) -> Result<PathBuf, String> {
    apply_image_operation(source_path, op, save_mode)
}

/// True when the preview path is a name-surrogate reparse point, or the walk
/// cannot prove that it is not.
fn preview_path_is_link(path: &Path) -> bool {
    crate::nofollow::is_name_surrogate(path) || crate::nofollow::contains_link(path)
}

fn apply_image_operation_inner(
    source_path: &Path,
    op: &ImageEditOp,
    save_mode: SaveTargetMode,
) -> Result<PathBuf, String> {
    let capped =
        crate::fs_safe::read_capped(source_path, crate::fs_safe::PREVIEW_BINARY_LIMIT, false)?;
    if capped.truncated {
        return Err(format!(
            "image is larger than the limit: {}",
            source_path.display()
        ));
    }
    let img = image::load_from_memory(&capped.bytes)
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
                        return save_transformed(
                            &transformed,
                            &parent.join(format!("{stem}_{p}pct.{orig_ext}")),
                            false,
                        );
                    }
                    ImageEditOp::ResizeExact { width, height, .. } => {
                        return save_transformed(
                            &transformed,
                            &parent.join(format!("{stem}_{width}x{height}.{orig_ext}")),
                            false,
                        );
                    }
                    ImageEditOp::Grayscale => "gray",
                    ImageEditOp::Invert => "invert",
                    ImageEditOp::Brightness(_) => "bright",
                    ImageEditOp::Contrast(_) => "contrast",
                    ImageEditOp::ConvertFormat(_) => "conv",
                };
                parent.join(format!("{stem}_{suffix}.{orig_ext}"))
            }
        },
    };

    let in_place = matches!(save_mode, SaveTargetMode::OverwriteInPlace) && out_path == source_path;
    save_transformed(&transformed, &out_path, in_place)
}

/// Encode in memory. An in-place save replaces the name only after the new
/// bytes are durable. A copy never overwrites a name that already exists.
fn save_transformed(
    img: &DynamicImage,
    out_path: &Path,
    in_place: bool,
) -> Result<PathBuf, String> {
    match crate::nofollow::walk(out_path) {
        crate::nofollow::Walk::Link => {
            return Err(format!("refused a link: {}", out_path.display()));
        }
        crate::nofollow::Walk::Io(err) => {
            return Err(format!("could not open {}: {err}", out_path.display()));
        }
        crate::nofollow::Walk::Clear => {}
    }
    if in_place {
        if let Some(names) = crate::nofollow::hard_link_count(out_path) {
            return Err(crate::i18n::I18n::new(crate::config::Language::English)
                .dlg_hard_link(names, &out_path.display().to_string()));
        }
    }
    let format = image::ImageFormat::from_path(out_path)
        .map_err(|err| format!("Failed to save image to {}: {err}", out_path.display()))?;
    let mut encoded = std::io::Cursor::new(Vec::new());
    img.write_to(&mut encoded, format)
        .map_err(|err| format!("Failed to save image to {}: {err}", out_path.display()))?;
    let bytes = encoded.into_inner();
    let dest = if in_place {
        out_path.to_path_buf()
    } else if std::fs::symlink_metadata(out_path).is_ok() {
        crate::fs_safe::unused_copy_name(out_path)?
    } else {
        out_path.to_path_buf()
    };
    if in_place {
        crate::fs_safe::replace_or_create(&dest, &bytes)?;
    } else {
        let mut file = crate::nofollow::create_new(&dest)
            .map_err(|err| format!("Failed to save image to {}: {err}", dest.display()))?;
        if let Err(err) = std::io::Write::write_all(&mut file, &bytes).and_then(|_| file.sync_all())
        {
            drop(file);
            let remove = std::fs::remove_file(&dest);
            return Err(match remove {
                Ok(()) => format!("Failed to save image to {}: {err}", dest.display()),
                Err(gone) => {
                    format!("Failed to save image to {}: {err}; {gone}", dest.display())
                }
            });
        }
    }
    Ok(dest)
}

/// Renders the Image Quick Edit submenu inside a right-click Context Menu
pub fn render_image_context_menu(
    ui: &mut egui::Ui,
    image_path: &Path,
    i18n: &I18n,
) -> Option<Result<PathBuf, String>> {
    let result = None;

    ui.menu_button(format!("🎨 {}", i18n.image_quick_edit()), |ui| {
        if let Some(names) = crate::nofollow::hard_link_count(image_path) {
            ui.label(i18n.dlg_hard_link(names, &image_path.display().to_string()));
            return;
        }
        ui.label(
            egui::RichText::new(i18n.pick([
                "즉시 회전 및 반전 (원본 저장)",
                "Quick Rotate & Flip (In-Place)",
                "すぐに回転・反転（その場で上書き）",
                "立即旋转与翻转（覆盖原图）",
                "Rotar y voltear al instante (sobre el original)",
                "Sofort drehen und spiegeln (Original überschreiben)",
            ]))
            .small()
            .strong(),
        );
        if ui.button(i18n.rotate_cw()).clicked() {
            queue_image_edit(
                image_path,
                &ImageEditOp::Rotate90Cw,
                SaveTargetMode::OverwriteInPlace,
            );
            ui.close_menu();
        }
        if ui.button(i18n.rotate_ccw()).clicked() {
            queue_image_edit(
                image_path,
                &ImageEditOp::Rotate90Ccw,
                SaveTargetMode::OverwriteInPlace,
            );
            ui.close_menu();
        }
        if ui.button(i18n.rotate_180()).clicked() {
            queue_image_edit(
                image_path,
                &ImageEditOp::Rotate180,
                SaveTargetMode::OverwriteInPlace,
            );
            ui.close_menu();
        }
        if ui.button(i18n.flip_horizontal()).clicked() {
            queue_image_edit(
                image_path,
                &ImageEditOp::FlipHorizontal,
                SaveTargetMode::OverwriteInPlace,
            );
            ui.close_menu();
        }
        if ui.button(i18n.flip_vertical()).clicked() {
            queue_image_edit(
                image_path,
                &ImageEditOp::FlipVertical,
                SaveTargetMode::OverwriteInPlace,
            );
            ui.close_menu();
        }

        ui.separator();
        ui.label(
            egui::RichText::new(i18n.pick([
                "빠른 리사이즈 (사본 저장)",
                "Quick Resize (Save as Copy)",
                "クイックリサイズ（コピーとして保存）",
                "快速缩放（另存为副本）",
                "Redimensionado rápido (guardar como copia)",
                "Schnell skalieren (als Kopie speichern)",
            ]))
            .small()
            .strong(),
        );
        for pct in [25u32, 50, 75, 150, 200] {
            let label = format!(
                "{}{}{}",
                i18n.pick([
                    "📐 ",
                    "📐 Resize to ",
                    "📐 ",
                    "📐 调整为 ",
                    "📐 Redimensionar al ",
                    "📐 Auf ",
                ]),
                pct,
                i18n.pick([
                    "% 크기로 리사이즈 (사본)",
                    "% (Copy)",
                    "%にリサイズ（コピー）",
                    "%（副本）",
                    "% (copia)",
                    "% skalieren (Kopie)",
                ]),
            );
            if ui.button(label).clicked() {
                queue_image_edit(
                    image_path,
                    &ImageEditOp::ResizePercent(pct),
                    SaveTargetMode::SaveAsCopy,
                );
                ui.close_menu();
            }
        }
        for (w, h, tag) in [
            (1920u32, 1080u32, "FHD 1920x1080"),
            (1280, 720, "HD 1280x720"),
            (800, 600, "Web 800x600"),
            (512, 512, "Icon 512x512"),
        ] {
            if ui.button(format!("📐 {tag}")).clicked() {
                queue_image_edit(
                    image_path,
                    &ImageEditOp::ResizeExact {
                        width: w,
                        height: h,
                        preserve_aspect: true,
                    },
                    SaveTargetMode::SaveAsCopy,
                );
                ui.close_menu();
            }
        }

        ui.separator();
        ui.label(
            egui::RichText::new(i18n.pick([
                "색상 효과 및 포맷 변환 (사본)",
                "Filters & Format Conversion (Copy)",
                "色の効果と形式変換（コピー）",
                "色彩效果与格式转换（副本）",
                "Filtros y conversión de formato (copia)",
                "Filter und Formatumwandlung (Kopie)",
            ]))
            .small()
            .strong(),
        );
        if ui
            .button(i18n.pick([
                "🌑 흑백 변환 (Grayscale)",
                "🌑 Grayscale",
                "🌑 グレースケール変換",
                "🌑 转为灰度",
                "🌑 Escala de grises",
                "🌑 Graustufen",
            ]))
            .clicked()
        {
            queue_image_edit(
                image_path,
                &ImageEditOp::Grayscale,
                SaveTargetMode::SaveAsCopy,
            );
            ui.close_menu();
        }
        if ui
            .button(i18n.pick([
                "🌗 색상 반전 (Invert)",
                "🌗 Invert Colors",
                "🌗 色を反転",
                "🌗 反转颜色",
                "🌗 Invertir colores",
                "🌗 Farben umkehren",
            ]))
            .clicked()
        {
            queue_image_edit(image_path, &ImageEditOp::Invert, SaveTargetMode::SaveAsCopy);
            ui.close_menu();
        }
        for fmt in ["png", "jpg", "webp", "bmp"] {
            if ui
                .button(format!("🔄 Convert -> .{}", fmt.to_uppercase()))
                .clicked()
            {
                queue_image_edit(
                    image_path,
                    &ImageEditOp::ConvertFormat(fmt.to_string()),
                    SaveTargetMode::SaveAsCopy,
                );
                ui.close_menu();
            }
        }
    });

    result
}

/// Renders a compact, floating Material 3 Overlay Pill Bar over the bottom of the Image Preview canvas.
/// Takes zero layout space from the image viewer and provides 1-click Rotate, Flip, Resize popover,
/// Filters/Save-mode popover, and Zoom controls.
#[allow(clippy::too_many_arguments)]
pub fn render_preview_image_overlay(
    ctx: &egui::Context,
    image_path: &Path,
    img_w: u32,
    img_h: u32,
    fit_to_window: &mut bool,
    image_zoom: &mut f32,
    state: &mut ImageQuickEditState,
    i18n: &I18n,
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
                    } else {
                        i18n.pick([
                            "🎨 편집/줌",
                            "🎨 Edit/Zoom",
                            "🎨 編集/ズーム",
                            "🎨 编辑/缩放",
                            "🎨 Editar/Zoom",
                            "🎨 Bearbeiten/Zoom",
                        ])
                    };
                    let toggle_tip = i18n.pick([
                        "오버레이 편집 바 접기/펼치기",
                        "Toggle Overlay Edit Bar",
                        "オーバーレイ編集バーを折りたたむ/広げる",
                        "折叠或展开浮层编辑栏",
                        "Mostrar u ocultar la barra de edición superpuesta",
                        "Überlagerte Bearbeitungsleiste ein- oder ausblenden",
                    ]);
                    let toggle = ui.small_button(toggle_label).on_hover_text(toggle_tip);
                    if crate::ui_kit::named(toggle, egui::WidgetType::Button, toggle_tip, None)
                        .clicked()
                    {
                        state.show_overlay_tools = !state.show_overlay_tools;
                    }

                    if !state.show_overlay_tools {
                        ui.small(
                            egui::RichText::new(format!("{img_w}×{img_h}"))
                                .color(crate::ui_kit::Palette::of(ui).text_3),
                        );
                        return;
                    }

                    // A followed read can show a link's target. Do not offer an
                    // edit, a copy, or a conversion of that link.
                    if !preview_path_is_link(image_path) {
                        ui.separator();

                        // 1-Click Rotate & Flip Icon Buttons
                        let ccw = i18n.rotate_ccw();
                        let ccw_btn = ui.button("↺").on_hover_text(ccw);
                        if crate::ui_kit::named(ccw_btn, egui::WidgetType::Button, ccw, None)
                            .clicked()
                        {
                            triggered = Some(apply_preview_image_operation(
                                image_path,
                                &ImageEditOp::Rotate90Ccw,
                                state.save_mode,
                            ));
                        }
                        let cw = i18n.rotate_cw();
                        let cw_btn = ui.button("↻").on_hover_text(cw);
                        if crate::ui_kit::named(cw_btn, egui::WidgetType::Button, cw, None)
                            .clicked()
                        {
                            triggered = Some(apply_preview_image_operation(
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
                            triggered = Some(apply_preview_image_operation(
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
                            triggered = Some(apply_preview_image_operation(
                                image_path,
                                &ImageEditOp::FlipVertical,
                                state.save_mode,
                            ));
                        }

                        // Compact Resize Popover Menu
                        ui.menu_button(
                            i18n.pick([
                                "📐 크기",
                                "📐 Resize",
                                "📐 サイズ変更",
                                "📐 调整尺寸",
                                "📐 Tamaño",
                                "📐 Größe",
                            ]),
                            |ui| {
                                ui.set_min_width(210.0);
                                ui.small(i18n.pick([
                                    "빠른 비율 리사이즈",
                                    "Quick Scale",
                                    "すばやく倍率変更",
                                    "按比例快速缩放",
                                    "Escala rápida",
                                    "Schnell skalieren",
                                ]));
                                ui.horizontal_wrapped(|ui| {
                                    for pct in [25u32, 50, 75, 150, 200] {
                                        if ui.small_button(format!("{pct}%")).clicked() {
                                            triggered = Some(apply_preview_image_operation(
                                                image_path,
                                                &ImageEditOp::ResizePercent(pct),
                                                state.save_mode,
                                            ));
                                            ui.close_menu();
                                        }
                                    }
                                });
                                ui.separator();
                                ui.small(i18n.pick([
                                    "해상도 직접 지정",
                                    "Custom Dimensions",
                                    "解像度を直接指定",
                                    "自定义分辨率",
                                    "Dimensiones personalizadas",
                                    "Eigene Abmessungen",
                                ]));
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
                                        i18n.pick([
                                            "비율 유지",
                                            "Aspect",
                                            "縦横比を保持",
                                            "保持宽高比",
                                            "Proporción",
                                            "Seitenverhältnis",
                                        ]),
                                    );
                                    if ui
                                        .button(i18n.pick([
                                            "적용", "Apply", "適用", "应用", "Aplicar", "Anwenden",
                                        ]))
                                        .clicked()
                                    {
                                        triggered = Some(apply_preview_image_operation(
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
                            },
                        );

                        // Compact Filter & Save Target Popover Menu
                        ui.menu_button(
                            i18n.pick([
                                "✨ 효과",
                                "✨ Filter",
                                "✨ フィルター",
                                "✨ 滤镜",
                                "✨ Filtro",
                                "✨ Effekt",
                            ]),
                            |ui| {
                                ui.set_min_width(180.0);
                                ui.small(i18n.pick([
                                    "저장 방식",
                                    "Save Mode",
                                    "保存方法",
                                    "保存方式",
                                    "Modo de guardado",
                                    "Speichermodus",
                                ]));
                                ui.radio_value(
                                    &mut state.save_mode,
                                    SaveTargetMode::OverwriteInPlace,
                                    i18n.pick([
                                        "원본 덮어쓰기",
                                        "Overwrite",
                                        "元のファイルを上書き",
                                        "覆盖原文件",
                                        "Sobrescribir",
                                        "Überschreiben",
                                    ]),
                                );
                                ui.radio_value(
                                    &mut state.save_mode,
                                    SaveTargetMode::SaveAsCopy,
                                    i18n.pick([
                                        "사본으로 저장",
                                        "Save Copy",
                                        "コピーとして保存",
                                        "另存为副本",
                                        "Guardar copia",
                                        "Kopie speichern",
                                    ]),
                                );
                                ui.separator();
                                if ui
                                    .button(i18n.pick([
                                        "🌑 흑백 변환",
                                        "🌑 Grayscale",
                                        "🌑 白黒に変換",
                                        "🌑 转为灰度",
                                        "🌑 Escala de grises",
                                        "🌑 Graustufen",
                                    ]))
                                    .clicked()
                                {
                                    triggered = Some(apply_preview_image_operation(
                                        image_path,
                                        &ImageEditOp::Grayscale,
                                        state.save_mode,
                                    ));
                                    ui.close_menu();
                                }
                                if ui
                                    .button(i18n.pick([
                                        "🌗 색상 반전",
                                        "🌗 Invert",
                                        "🌗 色反転",
                                        "🌗 颜色反转",
                                        "🌗 Invertir",
                                        "🌗 Invertieren",
                                    ]))
                                    .clicked()
                                {
                                    triggered = Some(apply_preview_image_operation(
                                        image_path,
                                        &ImageEditOp::Invert,
                                        state.save_mode,
                                    ));
                                    ui.close_menu();
                                }
                                ui.horizontal(|ui| {
                                    if ui
                                        .small_button(i18n.pick([
                                            "☀ 밝기+",
                                            "☀ Bright+",
                                            "☀ 明るさ+",
                                            "☀ 亮度+",
                                            "☀ Brillo+",
                                            "☀ Helligkeit+",
                                        ]))
                                        .clicked()
                                    {
                                        triggered = Some(apply_preview_image_operation(
                                            image_path,
                                            &ImageEditOp::Brightness(20),
                                            state.save_mode,
                                        ));
                                        ui.close_menu();
                                    }
                                    if ui
                                        .small_button(i18n.pick([
                                            "🌙 밝기-",
                                            "🌙 Bright-",
                                            "🌙 明るさ-",
                                            "🌙 亮度-",
                                            "🌙 Brillo-",
                                            "🌙 Helligkeit-",
                                        ]))
                                        .clicked()
                                    {
                                        triggered = Some(apply_preview_image_operation(
                                            image_path,
                                            &ImageEditOp::Brightness(-20),
                                            state.save_mode,
                                        ));
                                        ui.close_menu();
                                    }
                                });
                                ui.separator();
                                ui.small(i18n.pick([
                                    "포맷 변환 (사본)",
                                    "Convert Format",
                                    "形式を変換（コピー）",
                                    "转换格式（副本）",
                                    "Convertir formato",
                                    "Format umwandeln",
                                ]));
                                ui.horizontal(|ui| {
                                    for fmt in ["png", "jpg", "webp", "bmp"] {
                                        if ui.small_button(fmt.to_uppercase()).clicked() {
                                            triggered = Some(apply_preview_image_operation(
                                                image_path,
                                                &ImageEditOp::ConvertFormat(fmt.to_string()),
                                                SaveTargetMode::SaveAsCopy,
                                            ));
                                            ui.close_menu();
                                        }
                                    }
                                });
                            },
                        );
                    }

                    ui.separator();

                    // Compact Zoom & Fit Controls inside the same overlay pill
                    let fit_label =
                        i18n.pick(["맞춤", "Fit", "合わせる", "适应窗口", "Ajustar", "Anpassen"]);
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
                        egui::RichText::new(format!("{img_w}×{img_h}"))
                            .color(crate::ui_kit::Palette::of(ui).text_3),
                    );
                });
            });
        });

    triggered
}

#[cfg(test)]
mod hard_link_tests {
    use super::*;
    use crate::config::Language;

    #[test]
    fn an_in_place_edit_of_a_hard_link_does_not_change_either_name() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("picture.png");
        image::RgbImage::from_pixel(2, 2, image::Rgb([1, 2, 3]))
            .save(&path)
            .unwrap();
        let other = tmp.path().join("other.png");
        if std::fs::hard_link(&path, &other).is_err() {
            crate::fs_safe::skip_link("hard link");
            return;
        }
        let before = std::fs::read(&path).unwrap();
        let err = apply_image_operation(
            &path,
            &ImageEditOp::Rotate90Cw,
            SaveTargetMode::OverwriteInPlace,
        )
        .unwrap_err();
        let names = crate::nofollow::hard_link_count(&path).unwrap();
        assert_eq!(
            err,
            I18n::new(Language::English).dlg_hard_link(names, &path.display().to_string())
        );
        for lang in [
            Language::Korean,
            Language::English,
            Language::Japanese,
            Language::ChineseSimplified,
            Language::Spanish,
            Language::German,
        ] {
            let sentence = I18n::new(lang).dlg_hard_link(names, &path.display().to_string());
            assert!(sentence.contains(&path.display().to_string()), "{sentence}");
        }
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(std::fs::read(&other).unwrap(), before);
    }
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
