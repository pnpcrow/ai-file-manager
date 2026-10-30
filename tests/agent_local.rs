//! Script generation with the built-in LFM3 model against the fake `llama-server`
//! (this test binary started again as `fake_server`, see
//! `support/fake_llama_server.rs`).
//!
//! The tests start child processes, so they run one at a time.

use ai_file_manager::ai_agent::LargeAiAgent;
use ai_file_manager::ai_connection::AiFeature;
use ai_file_manager::ai_runtime::ModelInstallerHub;
use ai_file_manager::config::{AiConfig, AppConfig, FeatureRoute, Language};
use ai_file_manager::i18n::I18n;
use ai_file_manager::llm::manifest::Feature;
use ai_file_manager::llm::store::{BlobRef, FileSet, InstalledState, Layout, RuntimeRecord};
use ai_file_manager::llm::supervisor::{self, Launcher, RuntimeSupervisor, SupervisorConfig};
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
const PROMPT: &str = "Move all PDFs into a Documents folder";
const ANSWER: &str =
    "<think>\nThe user wants the PDFs moved.\n</think>\n\n```powershell\n# Move PDFs\nMove-Item *.pdf Documents\n```";
const SCRIPT: &str = "# Move PDFs\nMove-Item *.pdf Documents";

struct World {
    tmp: tempfile::TempDir,
    layout: Layout,
}

impl World {
    fn bodies(&self) -> PathBuf {
        self.tmp.path().join("bodies.log")
    }

    /// The bodies of the chat requests that carried the user's prompt (the
    /// supervisor's own readiness check is left out).
    fn script_requests(&self) -> Vec<serde_json::Value> {
        fs::read_to_string(self.bodies())
            .unwrap_or_default()
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter(|b| b["messages"][1]["content"] == PROMPT)
            .collect()
    }
}

/// A data folder with a runtime and, when `installed`, the script model.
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
        let blobs = [("LFM3-1.7B-Q4_K_M.gguf", &b"lfm3"[..]), ("LICENSE", b"lic")]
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
            Feature::Script,
            FileSet {
                blobs,
                runtime: Some(RUNTIME.to_string()),
            },
        );
    }
    state.save(&layout).unwrap();
    World { tmp, layout }
}

/// A supervisor for `w` whose server answers every chat with `ANSWER` and behaves
/// as `mode` says, counting the starts.
fn local_supervisor(w: &World, mode: &str) -> (Arc<RuntimeSupervisor>, Arc<AtomicUsize>) {
    let starts = Arc::new(AtomicUsize::new(0));
    let seen = starts.clone();
    let (mode, bodies) = (mode.to_string(), w.bodies());
    let launcher: Launcher = Arc::new(move |_launch, args| {
        seen.fetch_add(1, Ordering::SeqCst);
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
    (supervisor::register(c), starts)
}

fn local_config() -> AiConfig {
    let mut cfg = AppConfig::default().ai;
    cfg.set_route(AiFeature::Script, FeatureRoute::Local);
    cfg
}

fn agent(w: &World) -> LargeAiAgent {
    let mut agent = LargeAiAgent::default();
    agent.prompt_input = PROMPT.to_string();
    agent.runtime_layout = Some(w.layout.clone());
    agent
}

fn ask(agent: &mut LargeAiAgent, cfg: &AiConfig, w: &World) {
    let dir = w.tmp.path();
    agent.request_script_generation(cfg, dir, dir, &[], &[], true);
    agent.wait(cfg, true, Duration::from_secs(40));
    assert!(!agent.is_busy(), "the request did not finish");
}

fn message(agent: &LargeAiAgent) -> String {
    agent.status_message.clone().unwrap_or_default()
}

#[test]
fn the_local_model_writes_the_script_without_thinking_or_fences() {
    let _g = serial();
    let w = world(true);
    let (sup, starts) = local_supervisor(&w, "ok");
    let cfg = local_config();
    let mut agent = agent(&w);
    ask(&mut agent, &cfg, &w);
    sup.shutdown();
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    // Nothing leaves the computer: no consent is asked.
    assert_eq!(agent.pending_consent, None);
    let review = agent.pending_review.expect("a script to review");
    assert_eq!(review.script_code, SCRIPT);
    assert_eq!(review.provider_used, "Local LFM3");
    assert!(!review.explanation.contains("[규칙 템플릿]"));
    // The approval step still sees it.
    assert!(!review.user_confirmed_high_risk);
    let sent = w.script_requests();
    assert_eq!(sent.len(), 1, "{:?}", sent);
    assert_eq!(
        sent[0]["chat_template_kwargs"],
        serde_json::json!({ "enable_thinking": false })
    );
    assert_eq!(sent[0]["model"], "script");
}

#[test]
fn a_missing_model_is_an_error_and_starts_nothing() {
    let _g = serial();
    let w = world(false);
    let (sup, starts) = local_supervisor(&w, "ok");
    let cfg = local_config();
    let mut agent = agent(&w);
    ask(&mut agent, &cfg, &w);
    sup.shutdown();
    assert_eq!(starts.load(Ordering::SeqCst), 0);
    assert!(agent.pending_review.is_none(), "no rule template instead");
    assert!(agent.can_retry);
    let msg = message(&agent);
    assert!(msg.contains("(로컬 AI)"), "{}", msg);
    assert!(msg.contains("설치되어 있지 않습니다"), "{}", msg);
}

#[test]
fn a_slow_answer_times_out_and_try_again_asks_the_model_again() {
    let _g = serial();
    let w = world(true);
    let (sup, _) = local_supervisor(&w, "slowchat:1500");
    let cfg = local_config();
    let mut agent = agent(&w);
    agent.local_timeout = Duration::from_millis(300);
    ask(&mut agent, &cfg, &w);
    assert!(agent.pending_review.is_none(), "no rule template instead");
    assert!(agent.can_retry);
    assert!(message(&agent).contains("(로컬 AI)"), "{}", message(&agent));

    // "다시 시도" sends the same request to the model again, never the template.
    ask(&mut agent, &cfg, &w);
    assert!(agent.pending_review.is_none());
    assert_eq!(w.script_requests().len(), 2);

    // With the time it needs, the same model answers. The server is up, so the
    // panel says "writing", not "getting ready", while it does.
    agent.local_timeout = Duration::from_secs(10);
    let dir = w.tmp.path();
    agent.request_script_generation(&cfg, dir, dir, &[], &[], true);
    let until = std::time::Instant::now() + Duration::from_millis(1000);
    while agent.is_preparing() && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(agent.is_busy() && !agent.is_preparing());
    agent.wait(&cfg, true, Duration::from_secs(40));
    sup.shutdown();
    assert_eq!(agent.pending_review.expect("a script").script_code, SCRIPT);
}

#[test]
fn a_model_still_loading_says_so_and_try_again_gets_the_script() {
    let _g = serial();
    let w = world(true);
    let (sup, _) = local_supervisor(&w, "slow:1500");
    let cfg = local_config();
    let mut agent = agent(&w);
    agent.local_ready_wait = Duration::from_millis(200);
    let dir = w.tmp.path();
    agent.request_script_generation(&cfg, dir, dir, &[], &[], true);
    assert!(agent.is_preparing());
    agent.wait(&cfg, true, Duration::from_secs(40));
    assert!(agent.pending_review.is_none(), "no rule template instead");
    assert!(agent.can_retry);
    assert!(message(&agent).contains("준비 중"), "{}", message(&agent));
    assert!(w.script_requests().is_empty());

    agent.local_ready_wait = Duration::from_secs(20);
    ask(&mut agent, &cfg, &w);
    sup.shutdown();
    assert_eq!(agent.pending_review.expect("a script").script_code, SCRIPT);
}

#[test]
fn the_panel_hands_the_hubs_data_folder_to_the_local_request() {
    let _g = serial();
    let w = world(false);
    let mut cfg = local_config();
    let mut hub = ModelInstallerHub::new(Some(w.layout.clone()));
    let mut agent = LargeAiAgent::default();
    let i18n = I18n::new(Language::Korean);
    let dir = w.tmp.path().to_path_buf();
    let ctx = eframe::egui::Context::default();
    let _ = ctx.run(Default::default(), |ctx| {
        eframe::egui::CentralPanel::default().show(ctx, |ui| {
            agent.render_panel(ui, &mut cfg, &mut hub, &dir, &dir, &[], &[], &i18n, true);
        });
    });
    assert_eq!(agent.runtime_layout, Some(w.layout.clone()));
}
