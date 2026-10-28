//! Runs in its own test binary because it changes the process working directory and
//! environment, which would race with the tests in `integration_tests.rs`.

use ai_file_manager::ai_runtime::{HubDialog, ModelInstallerHub};
use ai_file_manager::llm::manifest::Feature;
use eframe::egui;
use std::fs;
use std::path::Path;
use tempfile::tempdir;

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn test_default_installer_hub_writes_nothing() {
    let cwd = tempdir().unwrap();
    let data_home = tempdir().unwrap();
    let home = tempdir().unwrap();
    std::env::set_current_dir(cwd.path()).unwrap();
    // `dirs` reads these on Linux; on other systems only the cwd part is isolated.
    std::env::set_var("XDG_DATA_HOME", data_home.path());
    std::env::set_var("HOME", home.path());

    let mut hub = ModelInstallerHub::default();
    let root = hub.layout.as_ref().unwrap().root.clone();
    assert!(root.is_absolute(), "{}", root.display());
    #[cfg(target_os = "linux")]
    assert!(root.starts_with(data_home.path()), "{}", root.display());

    // Everything the app does without a click on "Agree": drawing the tab in both
    // languages and opening the consent screen of every feature.
    let ctx = egui::Context::default();
    let draw = |hub: &mut ModelInstallerHub| {
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                hub.render(ui, ctx, true);
                hub.render(ui, ctx, false);
            });
        });
    };
    draw(&mut hub);
    for f in Feature::ALL {
        hub.ask_install(f);
        let Some(HubDialog::Consent(plan)) = &hub.dialog else {
            panic!("no consent screen for {:?}", f);
        };
        assert!(plan.download_bytes > 0);
        draw(&mut hub);
    }
    assert!(hub.job.is_none());

    assert_eq!(entries(cwd.path()), Vec::<String>::new(), "wrote into cwd");
    assert!(!root.exists());
    #[cfg(target_os = "linux")]
    {
        assert_eq!(entries(data_home.path()), Vec::<String>::new());
        assert_eq!(entries(home.path()), Vec::<String>::new());
    }

    // Leave the temp dir before it is deleted.
    std::env::set_current_dir(std::env::temp_dir()).unwrap();
}
