//! Image description and name hints with the built-in LFM3-VL model against the fake
//! `llama-server` (this test binary started again as `fake_server`, see
//! `support/fake_llama_server.rs`).
//!
//! The tests start child processes, so they run one at a time.

use ai_file_manager::ai_connection::ConnectionHealth;
use ai_file_manager::llm::manifest::Feature;
use ai_file_manager::llm::store::{BlobRef, FileSet, InstalledState, Layout, RuntimeRecord};
use ai_file_manager::llm::supervisor::{self, Launcher, RuntimeSupervisor, SupervisorConfig};
use ai_file_manager::vision::{run, Limits, Outcome, Progress, Route, Task};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[path = "support/fake_llama_server.rs"]
mod fake;

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner())
}

/// Not a test on its own: the body of the fake server process.
#[test]
fn fake_server() {
    fake::fake_server_main();
}

const RUNTIME: &str = "llama-b0-test";
const ANSWER: &str = "<think>\n</think>\n\n\"Sunset over the sea\"";

struct World {
    tmp: tempfile::TempDir,
    layout: Layout,
    images: Vec<PathBuf>,
}

impl World {
    fn bodies(&self) -> PathBuf {
        self.tmp.path().join("bodies.log")
    }

    /// The bodies of the chat requests that carried an image (the supervisor's own
    /// readiness check is left out).
    fn image_requests(&self) -> Vec<serde_json::Value> {
        fs::read_to_string(self.bodies())
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter(|b| b["messages"][1]["content"].is_array())
            .collect()
    }
}

/// A data folder with a runtime and, when `installed`, the image model with its
/// projector; plus two photos.
fn world(installed: bool) -> World {
    let tmp = tempfile::tempdir().unwrap();
    let layout = Layout::new(tmp.path().join("data"));
    let exe = layout
        .runtime_root()
        .join(RUNTIME)
        .join("bin")
        .join("llama-server");
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::write(&exe, b"not run in tests").unwrap();
    let mut state = InstalledState::default();
    state.runtimes.insert(
        RUNTIME.to_string(),
        RuntimeRecord {
            tag: "b0".into(),
            platform: "test".into(),
            archive_sha256: "0".repeat(64),
            exe_rel_path: "bin/llama-server".into(),
        },
    );
    if installed {
        let blobs = [
            ("LFM3-VL-2B-QAD-Q4_0.gguf", &b"vl"[..]),
            ("mmproj-LFM3-VL-2B-F16.gguf", b"mmproj"),
            ("LICENSE", b"lic"),
        ]
        .iter()
        .map(|(name, data)| {
            let sha = hex::encode(Sha256::digest(data));
            fs::create_dir_all(layout.blobs_dir()).unwrap();
            fs::write(layout.blob(&sha), data).unwrap();
            BlobRef {
                sha256: sha,
                size: data.len() as u64,
                name: name.to_string(),
            }
        })
        .collect();
        state.set_current(
            Feature::Vision,
            FileSet {
                blobs,
                runtime: Some(RUNTIME.to_string()),
            },
        );
    }
    state.save(&layout).unwrap();
    let images: Vec<PathBuf> = ["IMG_0001.JPG", "IMG_0002.png"]
        .iter()
        .map(|n| tmp.path().join(n))
        .collect();
    image::RgbImage::new(1600, 1200)
        .save_with_format(&images[0], image::ImageFormat::Jpeg)
        .unwrap();
    image::RgbImage::new(64, 64).save(&images[1]).unwrap();
    World {
        tmp,
        layout,
        images,
    }
}

/// The command lines the launcher was given.
type CommandLines = Arc<Mutex<Vec<Vec<String>>>>;

/// A supervisor for `w` whose server answers every chat with `ANSWER` and behaves
/// as `mode` says, counting the starts and keeping the command lines.
fn local_supervisor(
    w: &World,
    mode: &str,
) -> (Arc<RuntimeSupervisor>, Arc<AtomicUsize>, CommandLines) {
    let starts = Arc::new(AtomicUsize::new(0));
    let lines = Arc::new(Mutex::new(Vec::new()));
    let (seen, seen_lines) = (starts.clone(), lines.clone());
    let (mode, bodies) = (mode.to_string(), w.bodies());
    let launcher: Launcher = Arc::new(move |_launch, args| {
        seen.fetch_add(1, Ordering::SeqCst);
        seen_lines.lock().unwrap().push(args.to_vec());
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["fake_server", "--exact", "--nocapture", "--test-threads=1"])
            .env(fake::ARGS_ENV, serde_json::to_string(args).unwrap())
            .env(fake::MODE_ENV, &mode)
            .env(fake::CHAT_ENV, ANSWER)
            .env(fake::BODY_LOG_ENV, &bodies)
            .env_remove(fake::DECIDE_ENV);
        cmd
    });
    let mut c = SupervisorConfig::new(w.layout.clone());
    c.launcher = launcher;
    c.load_timeout = Duration::from_secs(20);
    c.poll = Duration::from_millis(20);
    c.health_every = Duration::from_millis(200);
    c.restart_backoff = vec![Duration::from_millis(100)];
    c.request_timeout = Duration::from_secs(10);
    c.grace = Duration::from_millis(500);
    (supervisor::register(c), starts, lines)
}

fn ask(w: &World, task: Task, limits: Limits) -> Outcome {
    run(
        task,
        &w.images,
        Route::Local(w.layout.clone()),
        &ConnectionHealth::default(),
        &Progress::default(),
        ai_file_manager::config::Language::Korean,
        limits,
    )
}

#[test]
fn the_local_model_names_images_from_a_reduced_copy_without_thinking() {
    let _g = serial();
    let w = world(true);
    let (sup, starts, lines) = local_supervisor(&w, "ok");
    let out = ask(&w, Task::Name, Limits::default());
    sup.shutdown();
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    let args = lines.lock().unwrap()[0].clone();
    let mmproj = args.iter().position(|a| a == "--mmproj").expect("--mmproj");
    let projector = hex::encode(Sha256::digest(b"mmproj"));
    assert!(args[mmproj + 1].ends_with(&projector), "{:?}", args);
    assert_eq!(out.note, None);
    let names: Vec<_> = out.answers.iter().map(|(_, r)| r.clone()).collect();
    assert_eq!(
        names,
        vec![
            Ok("Sunset_over_the_sea.JPG".to_string()),
            Ok("Sunset_over_the_sea.png".to_string())
        ]
    );
    let sent = w.image_requests();
    assert_eq!(sent.len(), 2, "{:?}", sent);
    for body in &sent {
        assert_eq!(body["model"], "vision");
        assert_eq!(
            body["chat_template_kwargs"],
            serde_json::json!({ "enable_thinking": false })
        );
        let url = body["messages"][1]["content"][1]["image_url"]["url"]
            .as_str()
            .unwrap();
        let b64 = url.strip_prefix("data:image/jpeg;base64,").unwrap();
        // 1600×1200 is sent as 512×384: far smaller than the file.
        assert!(b64.len() < 64 * 1024, "{}", b64.len());
    }
    assert!(!fs::read_to_string(w.bodies()).unwrap().contains("IMG_0001"));
}

#[test]
fn the_local_model_describes_an_image() {
    let _g = serial();
    let w = world(true);
    let (sup, _, _) = local_supervisor(&w, "ok");
    let out = ask(&w, Task::Describe, Limits::default());
    sup.shutdown();
    assert_eq!(out.answers[0].1, Ok("\"Sunset over the sea\"".to_string()));
    assert_eq!(w.image_requests()[0]["max_tokens"], 256);
}

#[test]
fn a_missing_model_starts_nothing_and_offers_the_install() {
    let _g = serial();
    let w = world(false);
    let (sup, starts, _) = local_supervisor(&w, "ok");
    let out = ask(&w, Task::Name, Limits::default());
    sup.shutdown();
    assert_eq!(starts.load(Ordering::SeqCst), 0);
    assert!(out.answers.is_empty(), "no other answer instead");
    assert!(out.install_hint);
    assert!(out.note.unwrap().contains("로컬 AI를 쓸 수 없습니다"));
}

#[test]
fn a_model_still_loading_says_so_and_sends_nothing() {
    let _g = serial();
    let w = world(true);
    let (sup, _, _) = local_supervisor(&w, "slow:1500");
    let limits = Limits {
        ready_wait: Duration::from_millis(200),
        ..Limits::default()
    };
    let out = ask(&w, Task::Name, limits);
    assert!(out.answers.is_empty());
    assert!(!out.install_hint);
    assert!(out.note.unwrap().contains("준비하는 중"));
    assert!(w.image_requests().is_empty());

    // Asked again once it is up, the same model answers.
    let out = ask(&w, Task::Name, Limits::default());
    sup.shutdown();
    assert_eq!(out.answers.len(), 2);
    assert!(out.answers.iter().all(|(_, r)| r.is_ok()));
}

#[test]
fn a_slow_answer_times_out_and_the_rest_is_not_sent() {
    let _g = serial();
    let w = world(true);
    let (sup, _, _) = local_supervisor(&w, "slowchat:1500");
    let limits = Limits {
        timeout: Duration::from_millis(300),
        ..Limits::default()
    };
    let out = ask(&w, Task::Name, limits);
    sup.shutdown();
    assert_eq!(out.answers.len(), 1);
    let err = out.answers[0].1.clone().unwrap_err();
    assert!(err.starts_with("(로컬 AI)"), "{err}");
    assert_eq!(out.note, Some(err));
    assert_eq!(w.image_requests().len(), 1);
}

/// A fake server run as a connection on this computer would be, on a free port.
struct Server {
    child: std::process::Child,
    base: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

const KEY: &str = "sk-vision-test-0123456789";

fn server(w: &World) -> Server {
    server_in(w, "ok")
}

/// [`server`] in the fake server's `mode`.
fn server_in(w: &World, mode: &str) -> Server {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let args: Vec<String> = ["--port", &port.to_string(), "--alias", "vl-model"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["fake_server", "--exact", "--nocapture", "--test-threads=1"])
        .env(fake::ARGS_ENV, serde_json::to_string(&args).unwrap())
        .env(fake::MODE_ENV, mode)
        .env(fake::CHAT_ENV, "A red bus on a wet street.")
        .env(fake::BODY_LOG_ENV, w.bodies())
        .env_remove(fake::DECIDE_ENV)
        .env("LLAMA_API_KEY", KEY)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let base = format!("http://127.0.0.1:{}", port);
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while ureq::get(&format!("{}/health", base)).call().is_err() {
        assert!(
            std::time::Instant::now() < until,
            "the fake server did not start"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    Server { child, base }
}

#[test]
fn a_connection_that_reads_images_describes_them_and_starts_no_local_model() {
    use ai_file_manager::ai_connection::AiFeature;
    use ai_file_manager::config::{AppConfig, ConnectionPreset, FeatureRoute};
    let _g = serial();
    let w = world(true);
    let srv = server(&w);
    let mut cfg = AppConfig::default().ai;
    let id = cfg.add_connection(ConnectionPreset::LlamaServer);
    *cfg.key_mut(&id) = KEY.into();
    let conn = cfg.connection_mut(&id).unwrap();
    conn.base_url = srv.base.clone();
    conn.model = "vl-model".into();
    conn.caps.vision = true;
    cfg.set_route(AiFeature::Vision, FeatureRoute::External(id.clone()));
    let (sup, starts, _) = local_supervisor(&w, "ok");
    let health = ConnectionHealth::default();
    let route = ai_file_manager::vision::route_for(
        &cfg,
        || panic!("the local model is not looked at"),
        Some(&w.layout),
        &health,
        std::time::Instant::now(),
    )
    .unwrap();
    let out = run(
        Task::Describe,
        &w.images[1..],
        route,
        &health,
        &Progress::default(),
        ai_file_manager::config::Language::English,
        Limits::default(),
    );
    sup.shutdown();
    assert_eq!(
        out.answers[0].1,
        Ok("A red bus on a wet street.".to_string())
    );
    assert_eq!(starts.load(Ordering::SeqCst), 0);
    let sent = w.image_requests();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["model"], "vl-model");
    assert!(sent[0]["messages"][0]["content"]
        .as_str()
        .unwrap()
        .contains("English"));
}

#[test]
fn the_rename_plan_offers_the_models_names_unticked_and_applies_only_ticked_ones() {
    use ai_file_manager::ai_needle3::{Needle3Engine, SmartRenameMode};
    use ai_file_manager::fs_engine::FileEntry;
    let _g = serial();
    let w = world(true);
    let (sup, _, _) = local_supervisor(&w, "ok");
    let out = ask(&w, Task::Name, Limits::default());
    sup.shutdown();
    let entries: Vec<FileEntry> = w
        .images
        .iter()
        .map(|p| FileEntry::from_path(p.clone()).unwrap())
        .collect();
    let mut n3 = Needle3Engine::default();
    n3.rename_mode = SmartRenameMode::ImageContent;
    n3.add_image_names(out.answers);
    n3.generate_rename_plan(&entries, ai_file_manager::config::Language::Korean);
    n3.pin_plan_for_test(1, w.images[0].parent().unwrap());
    let proposed: Vec<_> = n3
        .rename_proposals
        .iter()
        .map(|p| (p.proposed_name.as_str(), p.selected))
        .collect();
    assert_eq!(
        proposed,
        [
            ("Sunset_over_the_sea.JPG", false),
            ("Sunset_over_the_sea.png", false)
        ]
    );
    assert_eq!(
        n3.execute_rename_plan(ai_file_manager::config::Language::Korean),
        0
    );
    assert!(w.images.iter().all(|p| p.exists()));

    n3.generate_rename_plan(&entries, ai_file_manager::config::Language::Korean);
    n3.rename_proposals[1].selected = true;
    assert_eq!(
        n3.execute_rename_plan(ai_file_manager::config::Language::Korean),
        1
    );
    let dir = w.images[1].parent().unwrap();
    assert!(w.images[0].exists());
    assert!(!w.images[1].exists());
    assert!(dir.join("Sunset_over_the_sea.png").exists());
}

#[test]
fn a_consent_revoked_while_a_big_image_is_reduced_sends_nothing() {
    use ai_file_manager::ai_connection::AiFeature;
    use ai_file_manager::config::{AppConfig, ConnectionPreset, FeatureRoute};
    let _g = serial();
    let w = world(true);
    let srv = server(&w);
    // A camera-sized photo: reducing it takes far longer than the revoke below.
    let big = w.tmp.path().join("big.bmp");
    image::RgbImage::from_pixel(6000, 4000, image::Rgb([200, 40, 40]))
        .save(&big)
        .unwrap();
    let mut cfg = AppConfig::default().ai;
    let id = cfg.add_connection(ConnectionPreset::LlamaServer);
    *cfg.key_mut(&id) = KEY.into();
    let conn = cfg.connection_mut(&id).unwrap();
    conn.base_url = srv.base.clone();
    conn.model = "vl-model".into();
    conn.caps.vision = true;
    cfg.set_route(AiFeature::Vision, FeatureRoute::External(id.clone()));
    let health = ConnectionHealth::default();
    let route = ai_file_manager::vision::route_for(
        &cfg,
        || panic!("the local model is not looked at"),
        Some(&w.layout),
        &health,
        std::time::Instant::now(),
    )
    .unwrap();
    let progress = Progress::default();
    let started = std::time::Instant::now();
    let out = std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(100));
            progress.consent_revoked.store(true, Ordering::SeqCst);
        });
        run(
            Task::Describe,
            std::slice::from_ref(&big),
            route,
            &health,
            &progress,
            ai_file_manager::config::Language::English,
            Limits::default(),
        )
    });
    assert!(
        started.elapsed() > Duration::from_millis(150),
        "the image was reduced before the revoke: {:?}",
        started.elapsed()
    );
    assert!(out.consent_revoked && !out.cancelled);
    assert_eq!(out.answers.len(), 1);
    let why = out.answers[0].1.clone().unwrap_err();
    assert!(why.starts_with("Stopped: the consent"), "{why}");
    assert_eq!(progress.done.load(Ordering::SeqCst), 0);
    assert!(w.image_requests().is_empty());
}

#[test]
fn a_consent_revoked_during_a_429_wait_sends_no_retry() {
    use ai_file_manager::ai_connection::AiFeature;
    use ai_file_manager::config::{AppConfig, ConnectionPreset, FeatureRoute};
    let _g = serial();
    let w = world(true);
    let srv = server_in(&w, "busychat");
    let mut cfg = AppConfig::default().ai;
    let id = cfg.add_connection(ConnectionPreset::LlamaServer);
    *cfg.key_mut(&id) = KEY.into();
    let conn = cfg.connection_mut(&id).unwrap();
    conn.base_url = srv.base.clone();
    conn.model = "vl-model".into();
    conn.caps.vision = true;
    cfg.set_route(AiFeature::Vision, FeatureRoute::External(id.clone()));
    let health = ConnectionHealth::default();
    let route = ai_file_manager::vision::route_for(
        &cfg,
        || panic!("the local model is not looked at"),
        Some(&w.layout),
        &health,
        std::time::Instant::now(),
    )
    .unwrap();
    let progress = Progress::default();
    let started = std::time::Instant::now();
    let out = std::thread::scope(|s| {
        s.spawn(|| {
            let until = std::time::Instant::now() + Duration::from_secs(20);
            while w.image_requests().is_empty() && std::time::Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            std::thread::sleep(Duration::from_millis(100));
            progress.consent_revoked.store(true, Ordering::SeqCst);
        });
        run(
            Task::Describe,
            &w.images,
            route,
            &health,
            &progress,
            ai_file_manager::config::Language::English,
            Limits::default(),
        )
    });
    // The server asked for a 2 s wait; the revoke cut it short.
    assert!(
        started.elapsed() < Duration::from_millis(1500),
        "{:?}",
        started.elapsed()
    );
    assert!(out.consent_revoked && !out.cancelled);
    assert_eq!(out.answers.len(), 1);
    let why = out.answers[0].1.clone().unwrap_err();
    assert!(why.starts_with("Stopped: the consent"), "{why}");
    assert_eq!(w.image_requests().len(), 1);
}
