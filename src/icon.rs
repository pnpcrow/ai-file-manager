//! The app icon. The artwork is the design v1.2.1 icon in `assets/icon/app-icon.svg`
//! and the PNG and ICO files next to it. It is original to this project. The app
//! embeds the 64 px PNG, the 256 px PNG and the ICO so it never depends on files
//! next to the executable. `build.rs` puts `assets/app_icon.ico` into the Windows
//! executable. `make_icons.py` draws the previous icon and must not be run.

use eframe::egui;
use std::path::Path;

/// The 64 px icon for window title bars and task bars.
pub const APP_ICON_64_PNG: &[u8] = include_bytes!("../assets/icon/app-icon-64.png");
/// The 256 px icon (also `assets/app_icon.png`).
pub const APP_ICON_256_PNG: &[u8] = include_bytes!("../assets/icon/app-icon-256.png");
/// The multi-size Windows icon `build.rs` puts into the executable.
pub const APP_ICON_ICO: &[u8] = include_bytes!("../assets/app_icon.ico");

fn decode(png: &[u8]) -> (u32, u32, Vec<u8>) {
    match image::load_from_memory_with_format(png, image::ImageFormat::Png) {
        Ok(img) => {
            let rgba = img.to_rgba8();
            (rgba.width(), rgba.height(), rgba.into_raw())
        }
        // The bytes are compiled in and checked by a test; an empty icon is the
        // harmless fallback rather than a panic at start-up.
        Err(_) => (1, 1, vec![0, 0, 0, 0]),
    }
}

/// Returns `egui::IconData` for window title bars and task bars.
pub fn build_app_icon_data() -> egui::IconData {
    let (width, height, rgba) = decode(APP_ICON_64_PNG);
    egui::IconData {
        rgba,
        width,
        height,
    }
}

/// Writes the embedded icon as `app_icon.png` (256 px) and `app_icon.ico` into `dir`.
pub fn save_app_icon_assets(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("app_icon.png"), APP_ICON_256_PNG).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("app_icon.ico"), APP_ICON_ICO).map_err(|e| e.to_string())?;
    Ok(())
}

/// Draws the app icon at `side` points, e.g. at the start of the title bar.
pub fn draw_app_logo(ui: &mut egui::Ui, side: f32) {
    let id = egui::Id::new("aifm_app_logo_texture");
    let texture = ui.ctx().data(|d| d.get_temp::<egui::TextureHandle>(id));
    let texture = texture.unwrap_or_else(|| {
        let (w, h, rgba) = decode(APP_ICON_64_PNG);
        let image = egui::ColorImage::from_rgba_unmultiplied([w as usize, h as usize], &rgba);
        let handle = ui
            .ctx()
            .load_texture("aifm-app-logo", image, egui::TextureOptions::LINEAR);
        ui.ctx().data_mut(|d| d.insert_temp(id, handle.clone()));
        handle
    });
    ui.add(egui::Image::new((texture.id(), egui::vec2(side, side))));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_icons_decode_at_their_sizes() {
        for (png, side) in [(APP_ICON_64_PNG, 64), (APP_ICON_256_PNG, 256)] {
            let (w, h, rgba) = decode(png);
            assert_eq!((w, h), (side, side));
            assert_eq!(rgba.len(), (side * side * 4) as usize);
            // The corners are transparent, the middle is not.
            assert_eq!(rgba[3], 0);
            let mid = ((side / 2 * side + side / 2) * 4 + 3) as usize;
            assert_eq!(rgba[mid], 255);
        }
    }

    /// Bytes that are not a PNG give the 1x1 transparent icon, not a panic.
    #[test]
    fn bad_bytes_give_a_blank_one_pixel_icon() {
        for bad in [&b""[..], b"not a png", &APP_ICON_64_PNG[..40]] {
            assert_eq!(decode(bad), (1, 1, vec![0, 0, 0, 0]));
        }
        // An ICO is a valid image but not a PNG: it is refused too.
        assert_eq!(decode(APP_ICON_ICO), (1, 1, vec![0, 0, 0, 0]));
    }

    #[test]
    fn the_windows_icon_has_every_size_explorer_asks_for() {
        assert_eq!(&APP_ICON_ICO[0..4], &[0, 0, 1, 0]);
        let count = u16::from_le_bytes([APP_ICON_ICO[4], APP_ICON_ICO[5]]) as usize;
        let sizes: Vec<u32> = (0..count)
            .map(|i| match APP_ICON_ICO[6 + i * 16] {
                0 => 256,
                s => s as u32,
            })
            .collect();
        for want in [16, 24, 32, 48, 64, 256] {
            assert!(sizes.contains(&want), "missing {want}px in {sizes:?}");
        }
    }
}
