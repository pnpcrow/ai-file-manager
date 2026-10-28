//! Tests that start child processes: the install lock across processes (a second app
//! process, and one that crashes while holding the lock) and the real-archive check,
//! which runs `llama-server --version`.
//!
//! These tests start child processes, so they live in their own test binary and run
//! one at a time: a child forked by a test running in parallel briefly holds copies of
//! every open file of this process, the lock file of another test included, until it
//! starts the new program. That would make a lock look taken when it is not.

use ai_file_manager::llm::fetch::Control;
use ai_file_manager::llm::installer::{self, FeatureStatus, InstallOutcome};
use ai_file_manager::llm::lock::{self, InstallLock};
use ai_file_manager::llm::manifest::{Feature, Manifest, Platform, RuntimeSpec};
use ai_file_manager::llm::store::{InstalledState, Layout};
use ai_file_manager::llm::unpack::install_runtime;
use std::fs;
use std::path::Path;
use std::sync::Mutex;

mod common;
use common::*;

/// One child-spawning test at a time (see the file comment).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner())
}

/// Re-runs this test binary as a second app process. The child runs only
/// [`child_process`], which does what `AIFM_CHILD` says.
fn run_child(action: &str, root: &Path) -> std::process::Child {
    std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "child_process",
            "--exact",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("AIFM_CHILD", action)
        .env("AIFM_CHILD_ROOT", root)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap()
}

/// Not a test on its own: the body of the second process in the tests below.
#[test]
fn child_process() {
    let (Ok(action), Ok(root)) = (
        std::env::var("AIFM_CHILD"),
        std::env::var("AIFM_CHILD_ROOT"),
    ) else {
        return;
    };
    let layout = Layout::new(root.into());
    match action.as_str() {
        // Another window removing a feature with its files.
        "remove" => {
            let r = installer::remove_feature(&layout, Feature::Script, true);
            println!("CHILD-RESULT {:?}", r);
        }
        // Another window that crashes while it holds the lock.
        "crash" => {
            let _lock = InstallLock::try_acquire(&layout).unwrap();
            println!("CHILD-LOCKED");
            let go = layout.root.join("go");
            while !go.exists() {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            std::process::abort();
        }
        other => panic!("unknown child action {}", other),
    }
}

#[test]
fn another_process_cannot_clean_up_during_an_install() {
    let _one = serial();
    let w = world(29);
    let root = w.layout.root.clone();
    let child_said = std::sync::Mutex::new(String::new());
    // The version check runs after every file is verified and before anything is
    // recorded: the moment another window's cleanup used to delete them.
    let check = |_: &Path, _: &RuntimeSpec| {
        let out = run_child("remove", &root).wait_with_output().unwrap();
        *child_said.lock().unwrap() = String::from_utf8_lossy(&out.stdout).into_owned();
        Ok("x".to_string())
    };
    let out = installer::run_install(
        &w.layout,
        &w.manifest,
        Feature::Classify,
        &fetcher(),
        &check,
        &Control::default(),
    );
    let said = child_said.lock().unwrap().clone();
    assert!(
        said.contains(&format!("CHILD-RESULT Err({:?})", lock::BUSY)),
        "{}",
        said
    );
    assert_eq!(out, InstallOutcome::Installed);
    let st = InstalledState::load(&w.layout).unwrap();
    assert_eq!(
        installer::feature_status(&w.layout, &w.manifest, &st, Feature::Classify),
        FeatureStatus::Installed
    );

    // Once the install is done, the other process may clean up.
    let out = run_child("remove", &root).wait_with_output().unwrap();
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("CHILD-RESULT Ok("),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[test]
fn a_crashed_lock_holder_does_not_block_the_next_run() {
    let _one = serial();
    let w = world(30);
    let mut child = run_child("crash", &w.layout.root);
    let out = std::io::BufReader::new(child.stdout.take().unwrap());
    let locked = std::io::BufRead::lines(out)
        .map_while(Result::ok)
        .any(|l| l.contains("CHILD-LOCKED"));
    assert!(locked, "the child took the lock");
    assert_eq!(
        install(&w, Feature::Classify),
        InstallOutcome::Paused(lock::BUSY.to_string())
    );
    fs::write(w.layout.root.join("go"), b"").unwrap();
    let status = child.wait().unwrap();
    assert!(!status.success(), "the child crashed");
    assert_eq!(install(&w, Feature::Classify), InstallOutcome::Installed);
}

/// Unpacks the real pinned llama.cpp archives (downloaded beforehand into the folder
/// named by `AIFM_RUNTIME_ARCHIVES`) with the production rules, and on Linux runs the
/// real `--version` check. Here because the check starts a child: `cargo test --test installer_process -- --ignored`.
#[test]
#[ignore]
fn the_real_pinned_runtime_archives_unpack() {
    let _one = serial();
    let Ok(dir) = std::env::var("AIFM_RUNTIME_ARCHIVES") else {
        panic!("set AIFM_RUNTIME_ARCHIVES");
    };
    for platform in Platform::ALL {
        let m = Manifest::pinned_for(Some(platform));
        let rt = m.runtime.unwrap();
        let archive = Path::new(&dir).join(&rt.archive.name);
        let data = fs::read(&archive).unwrap();
        assert_eq!(data.len() as u64, rt.archive.size, "{}", rt.archive.name);
        assert_eq!(sha(&data), rt.archive.sha256, "{}", rt.archive.name);
        let tmp = tempfile::tempdir().unwrap();
        let run_real = cfg!(target_os = "linux") && platform == Platform::LinuxX64;
        let out = if run_real {
            install_runtime(
                &archive,
                &rt,
                tmp.path(),
                &ai_file_manager::llm::unpack::run_version_check,
            )
        } else {
            install_runtime(&archive, &rt, tmp.path(), &ok_check)
        };
        let dir = out.unwrap_or_else(|e| panic!("{}: {}", rt.archive.name, e));
        assert!(dir.join(&rt.exe_rel_path).is_file());
        eprintln!(
            "{}: ok{}",
            rt.archive.name,
            if run_real { " (ran --version)" } else { "" }
        );
    }
}
