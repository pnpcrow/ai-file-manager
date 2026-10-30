#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use ai_file_manager::app::AiCommanderApp;
use ai_file_manager::icon::{build_app_icon_data, save_app_icon_assets};
use ai_file_manager::instance::{self, Start};
use ai_file_manager::llm::installer;
use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::Arc;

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

/// The folder named on the command line (the first argument not starting with `-`),
/// made absolute against the working directory.
fn folder_argument(cwd: &Path) -> Option<PathBuf> {
    std::env::args_os()
        .skip(1)
        .find(|a| !a.to_string_lossy().starts_with('-'))
        .map(|a| cwd.join(a))
}

/// A small window with `text` and an OK button, for a launch that cannot open the app
/// (the running app does not answer, or is another version). Both languages: the
/// settings are not read before this point.
fn show_message(text_ko: String, text_en: String) -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([460.0, 190.0])
            .with_resizable(false)
            .with_title("AI Commander File Manager")
            .with_icon(Arc::new(build_app_icon_data())),
        ..Default::default()
    };
    let mut fonts = false;
    eframe::run_simple_native("AI Commander File Manager", options, move |ctx, _| {
        if !fonts {
            configure_system_fonts(ctx);
            fonts = true;
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.label(&text_ko);
            ui.add_space(6.0);
            ui.label(&text_en);
            ui.add_space(12.0);
            if ui.button("OK").clicked() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        });
    })
}

fn main() -> eframe::Result<()> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let folder = folder_argument(&cwd);
    // First of all, before anything reads settings or writes files: is another copy of
    // the app already running for this data folder? Then it opens the window.
    let layout = installer::default_layout();
    let cmd = instance::Command::OpenWindow {
        dir: folder.clone(),
        args: vec![],
    };
    let (primary, emergency) = match instance::start(layout.as_ref(), &cmd) {
        Start::Forwarded => return Ok(()),
        Start::Refused(r) => return show_message(r.message(true), r.message(false)),
        Start::Primary(p) => {
            if let Some(e) = &p.channel_error {
                eprintln!("Other launches cannot reach this app: {}", e);
            }
            (Some(p), None)
        }
        Start::Unlocked(why) => {
            installer::turn_off_local_ai(why.clone());
            (None, Some(why))
        }
    };

    // Folders Finder asks for come as an event, also during the launch (macOS only).
    ai_file_manager::open_documents::install();
    if let Some(d) = folder.as_ref().filter(|d| d.is_dir()) {
        ai_file_manager::open_documents::started_on(d);
    }
    let initial_dir = folder.filter(|d| d.is_dir()).unwrap_or(cwd);
    let _ = save_app_icon_assets(Path::new("assets"));

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_decorations(false)
            .with_inner_size([1560.0, 940.0])
            .with_min_inner_size([980.0, 640.0])
            .with_title("AI Commander File Manager — Material Design Edition")
            .with_icon(Arc::new(build_app_icon_data())),
        ..Default::default()
    };

    eframe::run_native(
        "AI Commander File Manager",
        options,
        Box::new(move |cc| {
            configure_system_fonts(&cc.egui_ctx);
            egui_extras::install_image_loaders(&cc.egui_ctx);
            if let Some(p) = &primary {
                let ctx = cc.egui_ctx.clone();
                p.set_waker(move || ctx.request_repaint());
            }
            let ctx = cc.egui_ctx.clone();
            ai_file_manager::open_documents::set_waker(move || ctx.request_repaint());
            Ok(Box::new(
                AiCommanderApp::new(initial_dir).with_instance(primary, emergency),
            ))
        }),
    )
}
