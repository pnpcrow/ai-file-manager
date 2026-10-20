#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use ai_file_manager::app::AiCommanderApp;
use eframe::egui;
use std::path::PathBuf;

pub fn configure_system_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();

    let candidate_paths = [
        ("cjk_kr", "C:\\Windows\\Fonts\\malgun.ttf"),
        ("cjk_jp", "C:\\Windows\\Fonts\\msgothic.ttc"),
        ("cjk_zh", "C:\\Windows\\Fonts\\msyh.ttc"),
        ("symbols", "C:\\Windows\\Fonts\\seguisym.ttf"),
        ("emoji", "C:\\Windows\\Fonts\\seguiemj.ttf"),
        ("mono_win", "C:\\Windows\\Fonts\\consola.ttf"),
    ];

    for (name, path) in candidate_paths {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert(name.to_string(), egui::FontData::from_owned(bytes).into());
            if name == "mono_win" {
                if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
                    family.insert(0, name.to_string());
                }
            } else {
                if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Proportional) {
                    family.push(name.to_string());
                }
                if let Some(family) = fonts.families.get_mut(&egui::FontFamily::Monospace) {
                    family.push(name.to_string());
                }
            }
        }
    }

    ctx.set_fonts(fonts);
}

fn main() -> eframe::Result<()> {
    let initial_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1560.0, 940.0])
            .with_min_inner_size([980.0, 640.0])
            .with_title("AI Commander File Manager — Dual-Pane + TTY + Needle3 & AI Agent"),
        ..Default::default()
    };

    eframe::run_native(
        "AI Commander File Manager",
        options,
        Box::new(move |cc| {
            configure_system_fonts(&cc.egui_ctx);
            egui_extras::install_image_loaders(&cc.egui_ctx);
            Ok(Box::new(AiCommanderApp::new(initial_dir)))
        }),
    )
}
