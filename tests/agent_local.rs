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
    answering_supervisor(w, mode, ANSWER, None)
}

/// As [`local_supervisor`], answering `answer`, and `again` to a chat that sends a
/// refused answer back.
fn answering_supervisor(
    w: &World,
    mode: &str,
    answer: &str,
    again: Option<&str>,
) -> (Arc<RuntimeSupervisor>, Arc<AtomicUsize>) {
    let (answer, again) = (answer.to_string(), again.map(str::to_string));
    let starts = Arc::new(AtomicUsize::new(0));
    let seen = starts.clone();
    let (mode, bodies) = (mode.to_string(), w.bodies());
    let launcher: Launcher = Arc::new(move |_launch, args| {
        seen.fetch_add(1, Ordering::SeqCst);
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["fake_server", "--exact", "--nocapture", "--test-threads=1"])
            .env(fake::ARGS_ENV, serde_json::to_string(args).unwrap())
            .env(fake::MODE_ENV, &mode)
            .env(fake::CHAT_ENV, &answer)
            .env(fake::BODY_LOG_ENV, &bodies)
            .env_remove(fake::DECIDE_ENV);
        match &again {
            Some(a) => cmd.env(fake::CHAT_AGAIN_ENV, a),
            None => cmd.env_remove(fake::CHAT_AGAIN_ENV),
        };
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

/// Scripts from the local model (the experimental setting on).
fn local_config() -> AiConfig {
    let mut cfg = plan_config();
    cfg.script_execution_experimental = true;
    cfg
}

/// JSON action plans from the local model (the default).
fn plan_config() -> AiConfig {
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
    agent.request_script_generation(
        cfg,
        dir,
        Some(dir),
        &[],
        &[],
        ai_file_manager::config::Language::Korean,
    );
    agent.wait(
        cfg,
        ai_file_manager::config::Language::Korean,
        Duration::from_secs(40),
    );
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

const BAD_PLAN: &str = r#"{"actions": [{"op": "move", "from": "a.pdf", "to": "/tmp/a.pdf"}]}"#;
const GOOD_PLAN: &str = "```json\n{\"summary\": \"PDFs into Documents\", \"actions\": [{\"op\": \"mkdir\", \"path\": \"Documents\"}, {\"op\": \"move\", \"from\": \"a.pdf\", \"to\": \"Documents/a.pdf\"}]}\n```";

/// The chats that sent a refused answer back.
fn retries(w: &World) -> Vec<serde_json::Value> {
    fs::read_to_string(w.bodies())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|b| {
            b["messages"][1]["content"]
                .as_str()
                .is_some_and(|c| c.contains("refused your previous answer"))
        })
        .collect()
}

#[test]
fn the_local_model_writes_a_plan_that_the_app_runs() {
    let _g = serial();
    let w = world(true);
    let (sup, _) = answering_supervisor(&w, "ok", GOOD_PLAN, None);
    let cfg = plan_config();
    let mut agent = agent(&w);
    let work = w.tmp.path().join("work");
    fs::create_dir_all(&work).unwrap();
    fs::write(work.join("a.pdf"), "pdf").unwrap();
    agent.runs_dir = Some(w.tmp.path().join("runs"));
    agent.request_script_generation(
        &cfg,
        &work,
        Some(&work),
        &[],
        &[],
        ai_file_manager::config::Language::Korean,
    );
    agent.wait(
        &cfg,
        ai_file_manager::config::Language::Korean,
        Duration::from_secs(40),
    );
    sup.shutdown();
    assert!(agent.pending_review.is_none(), "no script");
    let review = agent.plan_review.as_ref().expect("a plan to review");
    assert!(review.can_approve(), "{:?}", review.checked.problems);
    let sent = w.script_requests();
    assert_eq!(sent.len(), 1);
    let system = sent[0]["messages"][0]["content"].as_str().unwrap();
    assert!(
        system.contains("Respond ONLY with one JSON object"),
        "{system}"
    );
    assert!(retries(&w).is_empty());
    assert!(agent.approve_plan(ai_file_manager::config::Language::Korean));
    assert!(agent.wait_execution(
        ai_file_manager::config::Language::Korean,
        Duration::from_secs(20)
    ));
    assert_eq!(
        fs::read_to_string(work.join("Documents/a.pdf")).unwrap(),
        "pdf"
    );
    assert!(!work.join("a.pdf").exists());
}

#[test]
fn a_refused_plan_goes_back_to_the_model_once_with_its_reasons() {
    let _g = serial();
    let w = world(true);
    let (sup, _) = answering_supervisor(&w, "ok", BAD_PLAN, Some(GOOD_PLAN));
    let cfg = plan_config();
    let mut asker = agent(&w);
    let work = w.tmp.path().join("work");
    fs::create_dir_all(&work).unwrap();
    fs::write(work.join("a.pdf"), "pdf").unwrap();
    asker.request_script_generation(
        &cfg,
        &work,
        Some(&work),
        &[],
        &[],
        ai_file_manager::config::Language::Korean,
    );
    asker.wait(
        &cfg,
        ai_file_manager::config::Language::Korean,
        Duration::from_secs(40),
    );
    let review = asker.plan_review.clone().expect("the fixed plan");
    assert!(review.can_approve(), "{:?}", review.checked.problems);
    let again = retries(&w);
    assert_eq!(again.len(), 1);
    let user = again[0]["messages"][1]["content"].as_str().unwrap();
    assert!(user.starts_with(PROMPT), "{user}");
    assert!(user.contains("Absolute paths are not allowed"), "{user}");
    assert!(user.contains("/tmp/a.pdf"), "{user}");
    // A model that keeps answering wrong is asked again only once.
    sup.shutdown();
    let w = world(true);
    let (sup, _) = answering_supervisor(&w, "ok", BAD_PLAN, Some(BAD_PLAN));
    let mut stubborn = agent(&w);
    fs::create_dir_all(w.tmp.path().join("work")).unwrap();
    let work = w.tmp.path().join("work");
    stubborn.request_script_generation(
        &cfg,
        &work,
        Some(&work),
        &[],
        &[],
        ai_file_manager::config::Language::Korean,
    );
    stubborn.wait(
        &cfg,
        ai_file_manager::config::Language::Korean,
        Duration::from_secs(40),
    );
    sup.shutdown();
    assert_eq!(retries(&w).len(), 1);
    assert_eq!(w.script_requests().len(), 1);
    let review = stubborn.plan_review.expect("the refused plan, listed");
    assert!(!review.can_approve());
}

#[test]
fn a_command_written_as_a_path_is_refused_and_rewritten_once() {
    let _g = serial();
    // `/bin/ls` stays refused; the model is told to write `ls` and may answer once more.
    let (bad, good) = if cfg!(windows) {
        ("C:\\Windows\\ls.exe docs", "Get-ChildItem docs")
    } else {
        ("/bin/ls docs", "ls docs")
    };
    let w = world(true);
    let (sup, _) = answering_supervisor(&w, "ok", bad, Some(good));
    let cfg = local_config();
    let mut asker = agent(&w);
    let work = w.tmp.path().join("work");
    fs::create_dir_all(work.join("docs")).unwrap();
    asker.request_script_generation(
        &cfg,
        &work,
        Some(&work),
        &[],
        &[],
        ai_file_manager::config::Language::Korean,
    );
    asker.wait(
        &cfg,
        ai_file_manager::config::Language::Korean,
        Duration::from_secs(40),
    );
    let review = asker.pending_review.clone().expect("the rewritten script");
    assert_eq!(review.script_code, good);
    assert!(review.plan.can_run(), "{:?}", review.plan.problems);
    let again = retries(&w);
    assert_eq!(again.len(), 1);
    let user = again[0]["messages"][1]["content"].as_str().unwrap();
    assert!(user.starts_with(PROMPT), "{user}");
    assert!(user.contains("bare command name"), "{user}");
    assert!(user.contains(bad), "{user}");
    // Written as a path again: listed as refused, not sent a third time.
    sup.shutdown();
    let w = world(true);
    let (sup, _) = answering_supervisor(&w, "ok", bad, Some(bad));
    let mut stubborn = agent(&w);
    let work = w.tmp.path().join("work");
    fs::create_dir_all(work.join("docs")).unwrap();
    stubborn.request_script_generation(
        &cfg,
        &work,
        Some(&work),
        &[],
        &[],
        ai_file_manager::config::Language::Korean,
    );
    stubborn.wait(
        &cfg,
        ai_file_manager::config::Language::Korean,
        Duration::from_secs(40),
    );
    sup.shutdown();
    assert_eq!(retries(&w).len(), 1);
    let review = stubborn.pending_review.expect("the refused script, listed");
    assert!(!review.plan.can_run());
    // Other problems are not sent back: a script is not rewritten for them.
    let w = world(true);
    let (sup, _) = answering_supervisor(&w, "ok", "rm -rf /", Some(good));
    let mut other = agent(&w);
    let work = w.tmp.path().join("work");
    fs::create_dir_all(&work).unwrap();
    other.request_script_generation(
        &cfg,
        &work,
        Some(&work),
        &[],
        &[],
        ai_file_manager::config::Language::Korean,
    );
    other.wait(
        &cfg,
        ai_file_manager::config::Language::Korean,
        Duration::from_secs(40),
    );
    sup.shutdown();
    assert!(retries(&w).is_empty());
    assert!(!other.pending_review.expect("listed").plan.can_run());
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
    agent.request_script_generation(
        &cfg,
        dir,
        Some(dir),
        &[],
        &[],
        ai_file_manager::config::Language::Korean,
    );
    let until = std::time::Instant::now() + Duration::from_millis(1000);
    while agent.is_preparing() && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(agent.is_busy() && !agent.is_preparing());
    agent.wait(
        &cfg,
        ai_file_manager::config::Language::Korean,
        Duration::from_secs(40),
    );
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
    agent.request_script_generation(
        &cfg,
        dir,
        Some(dir),
        &[],
        &[],
        ai_file_manager::config::Language::Korean,
    );
    assert!(agent.is_preparing());
    agent.wait(
        &cfg,
        ai_file_manager::config::Language::Korean,
        Duration::from_secs(40),
    );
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
            agent.render_panel(ui, &mut cfg, &mut hub, &dir, Some(&dir), &[], &[], &i18n);
        });
    });
    assert_eq!(agent.runtime_layout, Some(w.layout.clone()));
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

const KEY: &str = "sk-script-test-0123456789";

/// A server that answers every chat with 429 "retry after 2 s".
fn busy_server(w: &World) -> Server {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let args: Vec<String> = ["--port", &port.to_string(), "--alias", "script-model"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["fake_server", "--exact", "--nocapture", "--test-threads=1"])
        .env(fake::ARGS_ENV, serde_json::to_string(&args).unwrap())
        .env(fake::MODE_ENV, "busychat")
        .env(fake::CHAT_ENV, ANSWER)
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

/// Scripts go to `srv` as a connection; returns its id.
fn connection_config(srv: &Server) -> (AiConfig, String) {
    use ai_file_manager::config::ConnectionPreset;
    let mut cfg = AppConfig::default().ai;
    cfg.script_execution_experimental = true;
    let id = cfg.add_connection(ConnectionPreset::LlamaServer);
    *cfg.key_mut(&id) = KEY.into();
    let conn = cfg.connection_mut(&id).unwrap();
    conn.base_url = srv.base.clone();
    conn.model = "script-model".into();
    cfg.set_route(AiFeature::Script, FeatureRoute::External(id.clone()));
    (cfg, id)
}

/// Starts a request to the connection of `cfg` and waits until the server has seen it.
fn ask_until_sent(agent: &mut LargeAiAgent, cfg: &AiConfig, w: &World) {
    let dir = w.tmp.path();
    agent.request_script_generation(
        cfg,
        dir,
        Some(dir),
        &[],
        &[],
        ai_file_manager::config::Language::Korean,
    );
    assert!(agent.is_busy(), "{}", message(agent));
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while w.script_requests().is_empty() {
        assert!(std::time::Instant::now() < until, "nothing was sent");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_connection_whose_consent_goes_during_a_429_wait_gets_no_retry() {
    let _g = serial();
    let w = world(false);
    let srv = busy_server(&w);
    let (mut cfg, id) = connection_config(&srv);
    let mut agent = agent(&w);
    ask_until_sent(&mut agent, &cfg, &w);
    let started = std::time::Instant::now();
    // The address moved: what was agreed to no longer holds.
    cfg.connection_mut(&id).unwrap().base_url = "http://127.0.0.1:9".into();
    agent.wait(
        &cfg,
        ai_file_manager::config::Language::Korean,
        Duration::from_secs(10),
    );
    assert!(!agent.is_busy());
    // The server asked for a 2 s wait; the revoke cut it short.
    assert!(
        started.elapsed() < Duration::from_millis(1500),
        "{:?}",
        started.elapsed()
    );
    assert!(
        message(&agent).contains("동의가 철회"),
        "{}",
        message(&agent)
    );
    assert!(agent.pending_review.is_none());
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(w.script_requests().len(), 1);
}

#[test]
fn a_request_left_behind_during_a_429_wait_sends_no_retry() {
    let _g = serial();
    let w = world(false);
    let srv = busy_server(&w);
    let (cfg, _) = connection_config(&srv);
    let mut agent = agent(&w);
    ask_until_sent(&mut agent, &cfg, &w);
    // The panel went away with the request still waiting to retry.
    drop(agent);
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(w.script_requests().len(), 1);
}

#[test]
fn a_connection_that_stays_agreed_retries_after_the_429_wait() {
    let _g = serial();
    let w = world(false);
    let srv = busy_server(&w);
    let (cfg, _) = connection_config(&srv);
    let mut agent = agent(&w);
    ask_until_sent(&mut agent, &cfg, &w);
    agent.wait(
        &cfg,
        ai_file_manager::config::Language::Korean,
        Duration::from_secs(10),
    );
    assert!(!agent.is_busy());
    // Both tries were sent; the second 429 is the failure shown.
    assert_eq!(w.script_requests().len(), 2);
    assert!(
        message(&agent).contains("스크립트 생성 실패"),
        "{}",
        message(&agent)
    );
}
