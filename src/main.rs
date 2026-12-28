#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use ai_file_manager::app::AiCommanderApp;
use ai_file_manager::icon::build_app_icon_data;
use ai_file_manager::instance::{self, Start};
use ai_file_manager::llm::installer;
use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::Arc;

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
            ai_file_manager::fonts::install(ctx, None);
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
    // Started again to read one PDF or docx for search: does only that.
    ai_file_manager::search::worker::run_if_asked();
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let folder = folder_argument(&cwd);
    // First of all, before anything reads settings or writes files: is another copy of
    // the app already running for this data folder? Then it opens the window.
    let layout = installer::default_layout();
    let cmd = instance::Command::OpenWindow {
        dir: folder.clone(),
        args: vec![],
        activation: instance::take_activation_token(),
    };
    let (primary, emergency) = match instance::start(layout.as_ref(), &cmd) {
        Start::Forwarded => return Ok(()),
        Start::Refused(r) => {
            return show_message(
                r.message(ai_file_manager::config::Language::Korean),
                r.message(ai_file_manager::config::Language::English),
            )
        }
        Start::Primary(p) => {
            if let Some(e) = &p.channel_error {
                eprintln!("Other launches cannot reach this app: {e}");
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

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_decorations(false)
            .with_inner_size([1560.0, 940.0])
            .with_min_inner_size([980.0, 640.0])
            .with_title("AI Commander File Manager")
            .with_icon(Arc::new(build_app_icon_data())),
        ..Default::default()
    };

    eframe::run_native(
        "AI Commander File Manager",
        options,
        Box::new(move |cc| {
            egui_extras::install_image_loaders(&cc.egui_ctx);
            if let Some(p) = &primary {
                let ctx = cc.egui_ctx.clone();
                p.set_waker(move || ctx.request_repaint());
            }
            let ctx = cc.egui_ctx.clone();
            ai_file_manager::open_documents::set_waker(move || ctx.request_repaint());
            let mut app = AiCommanderApp::new(initial_dir).with_instance(primary, emergency);
            app.apply_fonts(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
}
