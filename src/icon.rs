use eframe::egui;
use image::{ImageBuffer, Rgba};
use std::path::Path;

/// Generates a Material Design 3 style App Icon (RGBA8) of `size x size`.
/// Visual motif:
/// - Material 3 rounded squircle container with rich Indigo -> Azure tonal gradient
/// - Subtle Material elevation inner highlight & shadow border
/// - Dual-pane Material Folder silhouette in warm Amber / White
/// - AI Sparkle (4-point star badge) in Material Tertiary Cyan/Mint at the bottom-right
pub fn generate_material_icon_rgba(size: u32) -> Vec<u8> {
    let mut buf = vec![0u8; (size * size * 4) as usize];
    let s = size as f32;

    for y in 0..size {
        for x in 0..size {
            let fx = (x as f32 + 0.5) / s;
            let fy = (y as f32 + 0.5) / s;

            // 1. Squircle / Rounded Rectangle SDF (margin 0.06, radius 0.22)
            let half = 0.44_f32;
            let radius = 0.18_f32;
            let dx = (fx - 0.5).abs() - (half - radius);
            let dy = (fy - 0.5).abs() - (half - radius);
            let dist = (dx.max(0.0).powi(2) + dy.max(0.0).powi(2)).sqrt()
                + dx.min(dy.max(0.0)).min(0.0)
                - radius;

            // Anti-aliased edge
            let aa = 1.5 / s;
            if dist > aa {
                continue;
            }
            let alpha = ((aa - dist) / (2.0 * aa)).clamp(0.0, 1.0);

            // Base Material 3 Primary Tonal Gradient (Deep Indigo #1E293B -> Royal Blue #2563EB -> Violet #4F46E5)
            let t = (fx * 0.55 + fy * 0.45).clamp(0.0, 1.0);
            let mut r = lerp(30.0, 59.0, t);
            let mut g = lerp(41.0, 110.0, t);
            let mut b = lerp(82.0, 235.0, t);

            // Top-left subtle Material glass highlight
            let hl = ((1.0 - fx) * (1.0 - fy)).powi(2) * 0.28;
            r = (r + 90.0 * hl).min(255.0);
            g = (g + 110.0 * hl).min(255.0);
            b = (b + 140.0 * hl).min(255.0);

            // Inner border highlight
            if dist > -0.025 {
                let border_t = ((dist + 0.025) / 0.025).clamp(0.0, 1.0);
                r = lerp(r, 147.0, border_t * 0.45);
                g = lerp(g, 197.0, border_t * 0.45);
                b = lerp(b, 253.0, border_t * 0.45);
            }

            // 2. Material Folder Back Tab & Body (x: 0.20..0.80, y: 0.26..0.74)
            let in_folder_tab =
                fx >= 0.20 && fx <= 0.48 && fy >= 0.24 && fy <= 0.36 && (fx - 0.44) <= (fy - 0.24);
            let in_folder_body = fx >= 0.19 && fx <= 0.81 && fy >= 0.33 && fy <= 0.75;

            if in_folder_tab || in_folder_body {
                // Folder base: Material Amber / Gold (#FBBF24 -> #F59E0B)
                let ft = ((fy - 0.24) / 0.52).clamp(0.0, 1.0);
                r = lerp(253.0, 245.0, ft);
                g = lerp(211.0, 158.0, ft);
                b = lerp(77.0, 11.0, ft);

                // Dual-Pane Commander Inner Cards inside the folder (Left Pane & Right Pane)
                let in_left_pane = fx >= 0.24 && fx <= 0.485 && fy >= 0.40 && fy <= 0.69;
                let in_right_pane = fx >= 0.515 && fx <= 0.76 && fy >= 0.40 && fy <= 0.69;
                if in_left_pane || in_right_pane {
                    r = 248.0;
                    g = 250.0;
                    b = 252.0;

                    // File rows inside each pane
                    let row_rel = ((fy - 0.43) * 22.0).fract();
                    if fy >= 0.44 && fy <= 0.65 && row_rel < 0.42 {
                        if in_left_pane {
                            r = 59.0;
                            g = 130.0;
                            b = 246.0;
                        } else {
                            r = 99.0;
                            g = 102.0;
                            b = 241.0;
                        }
                    }
                }
            }

            // 3. AI Agent Sparkle Badge (Circle at center (0.73, 0.71), radius 0.16)
            let badge_dx = fx - 0.73;
            let badge_dy = fy - 0.71;
            let badge_dist = (badge_dx * badge_dx + badge_dy * badge_dy).sqrt();
            if badge_dist <= 0.165 {
                // Deep Material Tertiary Teal/Cyan circle (#06B6D4 -> #0EA5E9)
                r = 14.0;
                g = 165.0;
                b = 233.0;

                if badge_dist > 0.145 {
                    r = 255.0;
                    g = 255.0;
                    b = 255.0;
                } else {
                    // 4-point AI Star inside badge
                    let sx = badge_dx.abs() / 0.12;
                    let sy = badge_dy.abs() / 0.12;
                    let star_val = sx.powf(0.55) + sy.powf(0.55);
                    if star_val <= 0.78 {
                        r = 255.0;
                        g = 255.0;
                        b = 255.0;
                    }
                }
            }

            let idx = ((y * size + x) * 4) as usize;
            buf[idx] = r.clamp(0.0, 255.0) as u8;
            buf[idx + 1] = g.clamp(0.0, 255.0) as u8;
            buf[idx + 2] = b.clamp(0.0, 255.0) as u8;
            buf[idx + 3] = (alpha * 255.0).clamp(0.0, 255.0) as u8;
        }
    }

    buf
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Returns `egui::IconData` for window titlebars and OS taskbars.
pub fn build_app_icon_data() -> egui::IconData {
    let size = 64;
    let rgba = generate_material_icon_rgba(size);
    egui::IconData {
        rgba,
        width: size,
        height: size,
    }
}

/// Saves the Material App Icon as both `assets/app_icon.png` and a multi-resolution `assets/app_icon.ico`
/// (containing 16x16, 32x32, 48x48, 64x64, and 256x256 frames for Windows Explorer & PE resources).
pub fn save_app_icon_assets(assets_dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(assets_dir).map_err(|e| e.to_string())?;

    let size = 256u32;
    let rgba = generate_material_icon_rgba(size);
    let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
        ImageBuffer::from_raw(size, size, rgba).ok_or("Failed to build icon buffer")?;

    let png_path = assets_dir.join("app_icon.png");
    img.save(&png_path).map_err(|e| e.to_string())?;

    let ico_bytes = encode_multi_size_ico(&[16, 32, 48, 64, 256]);
    let ico_path = assets_dir.join("app_icon.ico");
    std::fs::write(&ico_path, ico_bytes).map_err(|e| e.to_string())?;

    Ok(())
}

fn encode_multi_size_ico(sizes: &[u32]) -> Vec<u8> {
    let mut frames: Vec<(u32, Vec<u8>)> = Vec::with_capacity(sizes.len());

    for &sz in sizes {
        let rgba = generate_material_icon_rgba(sz);
        let and_row_bytes = ((sz + 31) / 32 * 4) as usize;
        let dib_size = 40 + (sz * sz * 4) as usize + and_row_bytes * (sz as usize);
        let mut dib = Vec::with_capacity(dib_size);

        // BITMAPINFOHEADER (40 bytes)
        dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
        dib.extend_from_slice(&(sz as i32).to_le_bytes()); // biWidth
        dib.extend_from_slice(&((sz * 2) as i32).to_le_bytes()); // biHeight (XOR + AND)
        dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
        dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
        dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression (BI_RGB)
        dib.extend_from_slice(&((sz * sz * 4) as u32).to_le_bytes()); // biSizeImage
        dib.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
        dib.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
        dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
        dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

        // XOR mask: bottom-up BGRA rows
        for y in (0..sz).rev() {
            for x in 0..sz {
                let i = ((y * sz + x) * 4) as usize;
                let r = rgba[i];
                let g = rgba[i + 1];
                let b = rgba[i + 2];
                let a = rgba[i + 3];
                dib.extend_from_slice(&[b, g, r, a]);
            }
        }

        // AND mask: bottom-up 1-bit transparency mask padded to 32-bit boundaries
        for y in (0..sz).rev() {
            let mut row_bytes = vec![0u8; and_row_bytes];
            for x in 0..sz {
                let a = rgba[((y * sz + x) * 4 + 3) as usize];
                if a == 0 {
                    row_bytes[(x / 8) as usize] |= 0x80 >> (x % 8);
                }
            }
            dib.extend_from_slice(&row_bytes);
        }

        frames.push((sz, dib));
    }

    let count = frames.len() as u16;
    let mut out = Vec::new();
    // ICONDIR (6 bytes)
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());

    let mut offset = 6 + (frames.len() * 16) as u32;
    for (sz, data) in &frames {
        let dim_byte = if *sz >= 256 { 0u8 } else { *sz as u8 };
        let len = data.len() as u32;
        out.push(dim_byte); // bWidth
        out.push(dim_byte); // bHeight
        out.push(0); // bColorCount
        out.push(0); // bReserved
        out.extend_from_slice(&1u16.to_le_bytes()); // wPlanes
        out.extend_from_slice(&32u16.to_le_bytes()); // wBitCount
        out.extend_from_slice(&len.to_le_bytes()); // dwBytesInRes
        out.extend_from_slice(&offset.to_le_bytes()); // dwImageOffset
        offset += len;
    }

    for (_, data) in frames {
        out.extend_from_slice(&data);
    }

    out
}

/// Renders a crisp vector Material Design 3 AI Commander logo badge directly in `egui::Ui`.
pub fn draw_material_app_logo(ui: &mut egui::Ui, side: f32) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(side, side), egui::Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let painter = ui.painter();
    let r = egui::Rounding::same(side * 0.26);

    // Primary container squircle
    painter.rect_filled(rect, r, egui::Color32::from_rgb(49, 75, 196));
    painter.rect_stroke(
        rect,
        r,
        egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(129, 140, 248)),
    );

    // Folder shape inside
    let folder_body = egui::Rect::from_min_max(
        egui::pos2(rect.left() + side * 0.18, rect.top() + side * 0.34),
        egui::pos2(rect.right() - side * 0.18, rect.bottom() - side * 0.22),
    );
    let folder_tab = egui::Rect::from_min_max(
        egui::pos2(rect.left() + side * 0.18, rect.top() + side * 0.24),
        egui::pos2(rect.left() + side * 0.48, rect.top() + side * 0.38),
    );
    painter.rect_filled(
        folder_tab,
        egui::Rounding::same(2.0),
        egui::Color32::from_rgb(251, 191, 36),
    );
    painter.rect_filled(
        folder_body,
        egui::Rounding::same(3.0),
        egui::Color32::from_rgb(245, 158, 11),
    );

    // Dual-pane white cards inside folder
    let left_pane = egui::Rect::from_min_max(
        egui::pos2(folder_body.left() + 2.0, folder_body.top() + 2.5),
        egui::pos2(folder_body.center().x - 0.8, folder_body.bottom() - 2.5),
    );
    let right_pane = egui::Rect::from_min_max(
        egui::pos2(folder_body.center().x + 0.8, folder_body.top() + 2.5),
        egui::pos2(folder_body.right() - 2.0, folder_body.bottom() - 2.5),
    );
    painter.rect_filled(left_pane, egui::Rounding::same(1.5), egui::Color32::WHITE);
    painter.rect_filled(right_pane, egui::Rounding::same(1.5), egui::Color32::WHITE);

    // AI Sparkle circle at bottom right
    let badge_center = egui::pos2(rect.right() - side * 0.24, rect.bottom() - side * 0.24);
    painter.circle_filled(
        badge_center,
        side * 0.17,
        egui::Color32::from_rgb(14, 165, 233),
    );
    painter.circle_filled(badge_center, side * 0.07, egui::Color32::WHITE);
}

