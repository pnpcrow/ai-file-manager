//! Runs in its own test binary because it changes the process working directory and
//! environment, which would race with the tests in `integration_tests.rs`.

use ai_file_manager::ai_runtime::{HubDialog, ModelInstallerHub};
use ai_file_manager::config::Language;
use ai_file_manager::i18n::I18n;
use ai_file_manager::llm::manifest::Feature;
use eframe::egui;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::tempdir;

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

struct RestoreProcess {
    cwd: PathBuf,
    vars: Vec<(&'static str, Option<OsString>)>,
}

impl RestoreProcess {
    fn capture(names: &[&'static str]) -> Self {
        Self {
            cwd: std::env::current_dir().unwrap(),
            vars: names
                .iter()
                .map(|name| (*name, std::env::var_os(name)))
                .collect(),
        }
    }
}

impl Drop for RestoreProcess {
    fn drop(&mut self) {
        let _ = std::env::set_current_dir(&self.cwd);
        for (name, value) in &self.vars {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
        ai_file_manager::llm::store::set_default_root_for_test(None);
    }
}

#[test]
fn test_default_installer_hub_writes_nothing() {
    let _restore =
        RestoreProcess::capture(&["XDG_DATA_HOME", "HOME", "LOCALAPPDATA", "USERPROFILE"]);
    let cwd = tempdir().unwrap();
    let data_home = tempdir().unwrap();
    let home = tempdir().unwrap();
    std::env::set_current_dir(cwd.path()).unwrap();
    // Linux `dirs` reads these. Windows `dirs` reads the shell known folder, so
    // the test root is set with the hook and does not change that priority.
    std::env::set_var("XDG_DATA_HOME", data_home.path());
    std::env::set_var("HOME", home.path());
    #[cfg(windows)]
    {
        std::env::set_var("LOCALAPPDATA", data_home.path());
        std::env::set_var("USERPROFILE", home.path());
    }
    let isolated = data_home.path().join("ai-file-manager");
    ai_file_manager::llm::store::set_default_root_for_test(Some(isolated.clone()));
    // A model folder left by an earlier version.
    fs::create_dir(cwd.path().join("models")).unwrap();
    fs::write(cwd.path().join("models").join("old.gguf"), b"GGUF old").unwrap();

    let root = ai_file_manager::llm::store::default_root().expect("default data folder");
    assert_eq!(root, isolated);
    assert!(root.is_absolute(), "{}", root.display());
    let root_existed = root.exists();
    let root_before = if root_existed {
        entries(&root)
    } else {
        Vec::new()
    };

    let mut hub = ModelInstallerHub::default();
    assert_eq!(hub.layout.as_ref().unwrap().root, root);

    // Everything the app does without a click on "Agree": drawing the tab in both
    // languages and opening the consent screen of every feature.
    let ctx = egui::Context::default();
    let draw = |hub: &mut ModelInstallerHub| {
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut ai = ai_file_manager::config::AiConfig::default();
                let mut search = ai_file_manager::search::models::SearchConfig::default();
                hub.render(ui, ctx, &I18n::new(Language::Korean), &mut ai, &mut search);
                hub.render(ui, ctx, &I18n::new(Language::English), &mut ai, &mut search);
            });
        });
    };
    draw(&mut hub);
    for f in Feature::ALL {
        hub.ask_install(f);
        let Some(HubDialog::Consent(plan)) = &hub.dialog else {
            panic!("no consent screen for {f:?}");
        };
        assert!(plan.download_bytes > 0);
        draw(&mut hub);
    }
    assert!(hub.job.is_none());

    // The old folder is reported, not touched.
    let legacy = hub.legacy.clone().unwrap();
    assert_eq!(legacy.len(), 1, "{legacy:?}");
    assert_eq!(legacy[0].files, 1);
    assert_eq!(entries(&cwd.path().join("models")), vec!["old.gguf"]);

    assert_eq!(entries(cwd.path()), vec!["models"], "wrote into cwd");
    if root_existed {
        assert_eq!(entries(&root), root_before, "default data folder changed");
    } else {
        assert!(!root.exists());
    }
    assert_eq!(entries(data_home.path()), Vec::<String>::new());
    assert_eq!(entries(home.path()), Vec::<String>::new());
}
