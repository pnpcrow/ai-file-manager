//! Runs in its own test binary because it changes the process working directory and
//! environment, which would race with the tests in `integration_tests.rs`.

use ai_file_manager::ai_runtime::{catalog_lightweight_models, AiModelRuntimeManager};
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
fn test_default_runtime_manager_writes_nothing() {
    let cwd = tempdir().unwrap();
    let data_home = tempdir().unwrap();
    let home = tempdir().unwrap();
    std::env::set_current_dir(cwd.path()).unwrap();
    // `dirs` reads these on Linux; on other systems only the cwd part is isolated.
    std::env::set_var("XDG_DATA_HOME", data_home.path());
    std::env::set_var("HOME", home.path());

    let mut rt = AiModelRuntimeManager::default();
    let models_dir_existed = rt.models_dir.exists();
    assert!(
        rt.models_dir.is_absolute(),
        "models dir must not depend on the working directory: {}",
        rt.models_dir.display()
    );
    #[cfg(target_os = "linux")]
    assert!(
        rt.models_dir.starts_with(data_home.path()),
        "{}",
        rt.models_dir.display()
    );

    // Everything the app does without a click: status checks, startup cleanup, and
    // drawing the hub tab (which runs the cleanup once and polls the download).
    for spec in catalog_lightweight_models() {
        assert!(!rt.is_model_installed(&spec));
    }
    assert_eq!(rt.cleanup_stale_downloads(), 0);
    let ctx = egui::Context::default();
    for _ in 0..2 {
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                rt.render_runtime_and_hub_ui(ui, ctx, true);
                rt.render_runtime_and_hub_ui(ui, ctx, false);
            });
        });
    }
    assert!(rt.active_download.is_none());

    assert_eq!(entries(cwd.path()), Vec::<String>::new(), "wrote into cwd");
    assert_eq!(rt.models_dir.exists(), models_dir_existed);
    #[cfg(target_os = "linux")]
    {
        assert_eq!(entries(data_home.path()), Vec::<String>::new());
        assert_eq!(entries(home.path()), Vec::<String>::new());
    }

    // Leave the temp dir before it is deleted.
    std::env::set_current_dir(std::env::temp_dir()).unwrap();
}
