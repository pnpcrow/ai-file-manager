use eframe::egui;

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
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1480.0, 920.0])
            .with_min_inner_size([960.0, 620.0])
            .with_title("AI Commander File Manager"),
        ..Default::default()
    };

    eframe::run_simple_native("AI Commander File Manager", options, move |ctx, _frame| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("AI Commander File Manager Initializing...");
        });
    })
}
