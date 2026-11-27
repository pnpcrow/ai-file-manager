//! Organize's AI classification against the fake `llama-server` (this test binary
//! started again as `fake_server`, see `support/fake_llama_server.rs`): the local d1
//! route through the runtime supervisor, and external connections.
//!
//! The tests start child processes, so they run one at a time.

use ai_file_manager::ai_connection::{
    treat_as_external_for_tests, AiError, AiFeature, ConnectionHealth,
};
use ai_file_manager::ai_needle3::{Needle3Engine, OrganizeStrategy};
use ai_file_manager::ai_runtime::{builtin_organize_templates, ModelInstallerHub};
use ai_file_manager::classify::{
    candidate_folders, folder_hints, route_for, run, FileFacts, Guess, Job, LocalState, Outcome,
    Progress, Route, RulesWhy, Source,
};
use ai_file_manager::config::{AiConfig, AppConfig, ConnectionPreset, FeatureRoute, Language};
use ai_file_manager::i18n::I18n;
use ai_file_manager::llm::manifest::Feature;
use ai_file_manager::llm::store::{BlobRef, FileSet, InstalledState, Layout, RuntimeRecord};
use ai_file_manager::llm::supervisor::{self, Launcher, SupervisorConfig};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
const KEY: &str = "sk-classify-test-0123456789";
const SCREENSHOTS: &str = "Media/Screenshots";

struct World {
    tmp: tempfile::TempDir,
    layout: Layout,
}

impl World {
    /// The requests the fake server saw (`METHOD path`), `/health` left out.
    fn requests(&self) -> Vec<String> {
        fs::read_to_string(self.log())
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn log(&self) -> PathBuf {
        self.tmp.path().join("requests.log")
    }
}

/// A data folder with a runtime and, when `installed`, the classify model.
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
        let blobs = [("d1-2B-Q8_0.gguf", &b"d1"[..]), ("LICENSE", b"lic")]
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
            Feature::Classify,
            FileSet {
                blobs,
                runtime: Some(RUNTIME.to_string()),
            },
        );
    }
    state.save(&layout).unwrap();
    World { tmp, layout }
}

/// The fake server's command: `decide` is its `/v1/systemone` behaviour.
fn fake_command(args: &[String], decide: Option<&str>, log: &Path, mode: &str) -> Command {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["fake_server", "--exact", "--nocapture", "--test-threads=1"])
        .env(fake::ARGS_ENV, serde_json::to_string(args).unwrap())
        .env(fake::MODE_ENV, mode)
        .env(fake::REQUEST_LOG_ENV, log);
    match decide {
        Some(d) => cmd.env(fake::DECIDE_ENV, d),
        None => cmd.env_remove(fake::DECIDE_ENV),
    };
    cmd
}

/// A supervisor for `w` that starts the fake server, counting the starts.
fn local_supervisor(
    w: &World,
    decide: &str,
) -> (Arc<supervisor::RuntimeSupervisor>, Arc<AtomicUsize>) {
    local_supervisor_mode(w, decide, "ok")
}

fn local_supervisor_mode(
    w: &World,
    decide: &str,
    mode: &str,
) -> (Arc<supervisor::RuntimeSupervisor>, Arc<AtomicUsize>) {
    let starts = Arc::new(AtomicUsize::new(0));
    let seen = starts.clone();
    let (decide, log, mode) = (decide.to_string(), w.log(), mode.to_string());
    let launcher: Launcher = Arc::new(move |_launch, args| {
        seen.fetch_add(1, Ordering::SeqCst);
        fake_command(args, Some(&decide), &log, &mode)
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

/// A fake server run as an external connection would be, on a free port.
struct External {
    child: std::process::Child,
    base: String,
}

impl Drop for External {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn external(w: &World, decide: Option<&str>) -> External {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let args: Vec<String> = ["--port", &port.to_string(), "--alias", "classify"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let child = fake_command(&args, decide, &w.log(), "ok")
        .env("LLAMA_API_KEY", KEY)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let base = format!("http://127.0.0.1:{}", port);
    let until = Instant::now() + Duration::from_secs(20);
    while ureq::get(&format!("{}/health", base)).call().is_err() {
        assert!(Instant::now() < until, "the fake server did not start");
        std::thread::sleep(Duration::from_millis(20));
    }
    External { child, base }
}

/// Settings with classification on connection `base`, its systemone flag `d1`.
fn external_config(base: &str, d1: bool, consent: bool) -> (AiConfig, String) {
    let mut cfg = AppConfig::default().ai;
    let id = cfg.add_connection(ConnectionPreset::LlamaServer);
    *cfg.key_mut(&id) = KEY.into();
    let conn = cfg.connection_mut(&id).unwrap();
    conn.name = "Team server".into();
    conn.base_url = base.to_string();
    conn.model = "classify".into();
    conn.caps.chat = true;
    conn.caps.systemone = d1;
    conn.caps.tested = true;
    let origin = conn.origin();
    if consent {
        assert!(cfg.grant_consent(&id, AiFeature::Classify, &origin));
    }
    cfg.set_route(AiFeature::Classify, FeatureRoute::External(id.clone()));
    (cfg, id)
}

/// `n` files with the rule result `Misc_Files`, for the standard template.
fn job(n: usize, layout: Option<&Layout>) -> Job {
    let tpl = &builtin_organize_templates()[0];
    let files: Vec<FileFacts> = (0..n)
        .map(|i| FileFacts {
            name: format!("파일 file {}.bin", i),
            extension: "bin".into(),
            size: 10 + i as u64,
            modified: "2026-10-30 12:00".into(),
        })
        .collect();
    let rules = (0..n)
        .map(|i| Guess {
            folder: "Misc_Files".into(),
            // Below RULE_TRUST_THRESHOLD, so acceptable AI answers replace it.
            confidence: Some(0.5),
            source: Source::Rules,
            reason: format!("rule {}", i),
            conflict: None,
        })
        .collect();
    Job {
        files,
        rules,
        folders: candidate_folders(tpl),
        hints: folder_hints(tpl),
        threshold: 0.65,
        is_ko: true,
        lang: Language::Korean,
        layout: layout.cloned(),
    }
}

fn go(job: &Job, route: Route) -> Outcome {
    let progress = Progress::default();
    let out = run(job, route, &ConnectionHealth::default(), &progress);
    assert_eq!(out.guesses.len(), job.files.len());
    if !out.cancelled {
        assert_eq!(progress.done.load(Ordering::SeqCst), job.files.len());
    }
    out
}

fn sources(out: &Outcome) -> Vec<Source> {
    out.guesses.iter().map(|g| g.source).collect()
}

fn rules_kept(out: &Outcome, range: std::ops::Range<usize>, why: &str) {
    for g in &out.guesses[range] {
        assert_eq!((g.source, g.folder.as_str()), (Source::Rules, "Misc_Files"));
        assert!(
            g.reason.starts_with("rule ") && g.reason.contains(why),
            "{}",
            g.reason
        );
    }
}

#[test]
fn local_d1_answers_go_into_the_plan_in_batches_of_32() {
    let _g = serial();
    let w = world(true);
    let (sup, starts) = local_supervisor(&w, &format!("pick:{}", SCREENSHOTS));
    let out = go(&job(40, Some(&w.layout)), Route::Local);
    sup.shutdown();
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    assert_eq!(out.note, None);
    for g in &out.guesses {
        assert_eq!(
            (g.folder.as_str(), g.source, g.confidence),
            (SCREENSHOTS, Source::D1Local, Some(0.9))
        );
        assert!(g.reason.contains("d1(로컬) 판단 90%"), "{}", g.reason);
    }
    let decides = w
        .requests()
        .iter()
        .filter(|r| *r == "POST /v1/systemone")
        .count();
    assert_eq!(decides, 2, "{:?}", w.requests());
}

/// A second installed copy, so the post-update probe runs on the next start.
fn mark_classify_update(w: &World) {
    let mut state = InstalledState::load(&w.layout).unwrap();
    let data = b"d1-new";
    let sha = hex::encode(Sha256::digest(data));
    fs::create_dir_all(w.layout.blobs_dir()).unwrap();
    fs::write(w.layout.blob(&sha), data).unwrap();
    let lic = b"lic-new";
    let lsha = hex::encode(Sha256::digest(lic));
    fs::write(w.layout.blob(&lsha), lic).unwrap();
    state.set_current(
        Feature::Classify,
        FileSet {
            blobs: vec![
                BlobRef {
                    sha256: sha,
                    size: data.len() as u64,
                    name: "d1-2B-Q8_0.gguf".into(),
                },
                BlobRef {
                    sha256: lsha,
                    size: lic.len() as u64,
                    name: "LICENSE".into(),
                },
            ],
            runtime: Some(RUNTIME.into()),
        },
    );
    state.save(&w.layout).unwrap();
}

fn posts(w: &World) -> Vec<String> {
    w.requests()
        .into_iter()
        .filter(|r| r.starts_with("POST "))
        .collect()
}

#[test]
fn an_updated_decision_model_is_probed_on_systemone() {
    let _g = serial();
    let w = world(true);
    mark_classify_update(&w);
    let (sup, starts) = local_supervisor(&w, &format!("pick:{SCREENSHOTS}"));
    let out = go(&job(3, Some(&w.layout)), Route::Local);
    sup.shutdown();
    assert_eq!(starts.load(Ordering::SeqCst), 1);
    let posts = posts(&w);
    assert!(posts.iter().all(|r| r == "POST /v1/systemone"), "{posts:?}");
    assert!(
        posts.len() >= 2,
        "the probe and the classify request: {posts:?}"
    );
    assert!(out.guesses.iter().all(|g| g.source == Source::D1Local));
    assert_eq!(out.note, None);
}

#[test]
fn an_endpoint_mismatch_does_not_restart_the_server_and_uses_the_rules() {
    let _g = serial();
    let w = world(true);
    mark_classify_update(&w);
    let (sup, starts) = local_supervisor_mode(&w, "first", "mismatch");
    // Two batches, so a retry of every batch would be more than one extra call.
    let out = go(&job(40, Some(&w.layout)), Route::Local);
    sup.shutdown();
    assert_eq!(
        starts.load(Ordering::SeqCst),
        1,
        "the server must not be restarted"
    );
    let posts = posts(&w);
    assert!(
        posts.len() <= 2,
        "called at most once more, not in a loop: {posts:?}"
    );
    assert!(posts.iter().all(|r| r == "POST /v1/systemone"), "{posts:?}");
    assert_eq!(
        out.note.as_deref(),
        Some(I18n::new(Language::Korean).classify_wrong_endpoint())
    );
    assert!(out.guesses.iter().all(|g| g.source == Source::Rules));
}

#[test]
fn local_answers_outside_the_list_or_below_the_threshold_keep_the_rules() {
    let _g = serial();
    let w = world(true);
    let (sup, _) = local_supervisor(&w, "outside");
    let out = go(&job(3, Some(&w.layout)), Route::Local);
    sup.shutdown();
    rules_kept(&out, 0..3, "'Not/A/Folder'은 후보 폴더가 아님");

    let w = world(true);
    let (sup, _) = local_supervisor(&w, &format!("low:{}", SCREENSHOTS));
    let out = go(&job(3, Some(&w.layout)), Route::Local);
    sup.shutdown();
    rules_kept(&out, 0..3, "AI 확률 30% < 기준 65%");
    assert_eq!(out.note, None);
}

#[test]
fn a_server_dying_mid_run_leaves_that_batch_to_the_rules_and_says_so() {
    let _g = serial();
    let w = world(true);
    let (sup, _) = local_supervisor(&w, "dieafter:1");
    let out = go(&job(40, Some(&w.layout)), Route::Local);
    sup.shutdown();
    assert!(out.guesses[..32]
        .iter()
        .all(|g| g.source == Source::D1Local));
    rules_kept(&out, 32..40, "(AI 요청 실패)");
    let note = out.note.clone().unwrap();
    assert!(
        note.starts_with("일부 규칙으로 처리됨(로컬 AI 서버 오류)"),
        "{note}"
    );

    // An answer that is not JSON counts as a failed request too.
    let w = world(true);
    let (sup, _) = local_supervisor(&w, "garbage");
    let out = go(&job(3, Some(&w.layout)), Route::Local);
    sup.shutdown();
    rules_kept(&out, 0..3, "(AI 요청 실패)");
    assert!(out
        .note
        .clone()
        .unwrap()
        .starts_with("일부 규칙으로 처리됨"));
}

#[test]
fn no_local_model_means_the_rules_and_an_install_hint_without_a_server() {
    let _g = serial();
    let w = world(false);
    let mut cfg = AppConfig::default().ai;
    cfg.set_route(AiFeature::Classify, FeatureRoute::Local);
    let route = route_for(
        &cfg,
        &LocalState::NotInstalled,
        &ConnectionHealth::default(),
        Instant::now(),
    );
    assert!(matches!(
        route,
        Route::Rules(RulesWhy::Local(LocalState::NotInstalled))
    ));
    let out = go(&job(3, Some(&w.layout)), route);
    assert!(out.install_hint);
    assert!(out
        .note
        .clone()
        .unwrap()
        .contains("설치되지 않아 규칙으로 분류했습니다"));
    rules_kept(&out, 0..3, "");

    // The install record changing under the UI: the supervisor says so at once.
    let (sup, starts) = local_supervisor(&w, "first");
    let out = go(&job(3, Some(&w.layout)), Route::Local);
    sup.shutdown();
    assert_eq!(starts.load(Ordering::SeqCst), 0);
    assert!(out.install_hint);
    assert!(out
        .note
        .clone()
        .unwrap()
        .starts_with("로컬 AI를 쓸 수 없어 규칙으로 분류했습니다"));
    rules_kept(&out, 0..3, "");
    assert!(w.requests().is_empty());
}

#[test]
fn an_external_connection_without_consent_is_sent_nothing() {
    let _g = serial();
    let w = world(false);
    let srv = external(&w, Some("first"));
    let _ext = treat_as_external_for_tests("127.0.0.1");
    let (cfg, _) = external_config(&srv.base, true, false);
    let route = route_for(
        &cfg,
        &LocalState::Ready,
        &ConnectionHealth::default(),
        Instant::now(),
    );
    assert!(matches!(&route, Route::Rules(RulesWhy::NoConsent(n)) if n == "Team server"));
    let out = go(&job(5, None), route);
    rules_kept(&out, 0..5, "");
    assert!(out.note.clone().unwrap().contains("아무것도 보내지 않고"));
    assert_eq!(w.requests(), Vec::<String>::new());
}

#[test]
fn external_d1_answers_are_used_and_a_missing_systemone_falls_back_to_chat() {
    let _g = serial();
    let w = world(false);
    let srv = external(&w, Some(&format!("pick:{}", SCREENSHOTS)));
    let _ext = treat_as_external_for_tests("127.0.0.1");
    let (cfg, _) = external_config(&srv.base, true, true);
    let route = route_for(
        &cfg,
        &LocalState::NotInstalled,
        &ConnectionHealth::default(),
        Instant::now(),
    );
    assert!(matches!(route, Route::D1External(_)));
    let out = go(&job(3, None), route);
    assert_eq!(sources(&out), [Source::D1External; 3]);
    assert!(out.guesses[0].reason.contains("d1(외부) 판단 90%"));
    assert_eq!(out.systemone_unsupported, None);
    drop(srv);

    let w = world(false);
    let srv = external(&w, None);
    let (cfg, id) = external_config(&srv.base, true, true);
    let route = route_for(
        &cfg,
        &LocalState::Ready,
        &ConnectionHealth::default(),
        Instant::now(),
    );
    let out = go(&job(40, None), route);
    let first = candidate_folders(&builtin_organize_templates()[0])[0].clone();
    for g in &out.guesses {
        assert_eq!(
            (g.folder.as_str(), g.source, g.confidence),
            (first.as_str(), Source::ExternalChat, None)
        );
        assert!(
            g.reason.contains("외부 LLM 판단(확률 없음)"),
            "{}",
            g.reason
        );
    }
    assert_eq!(out.systemone_unsupported, Some(id));
    assert_eq!(out.note, None);
    assert_eq!(
        w.requests(),
        [
            "POST /v1/systemone",
            "POST /v1/chat/completions",
            "POST /v1/chat/completions"
        ]
    );
}

#[test]
fn a_chat_only_connection_never_asks_systemone() {
    let _g = serial();
    let w = world(false);
    let srv = external(&w, Some("first"));
    let _ext = treat_as_external_for_tests("127.0.0.1");
    let (cfg, _) = external_config(&srv.base, false, true);
    let route = route_for(
        &cfg,
        &LocalState::Ready,
        &ConnectionHealth::default(),
        Instant::now(),
    );
    assert!(matches!(route, Route::Chat(_)));
    let out = go(&job(2, None), route);
    assert_eq!(sources(&out), [Source::ExternalChat; 2]);
    assert_eq!(w.requests(), ["POST /v1/chat/completions"]);
}

#[test]
fn a_disconnected_or_missing_connection_means_the_rules_not_another_ai() {
    let w = world(false);
    let _ext = treat_as_external_for_tests("127.0.0.1");
    let (cfg, id) = external_config("http://127.0.0.1:9", true, true);
    let health = ConnectionHealth::default();
    for _ in 0..3 {
        let _ = health.run(
            &id,
            || Err::<(), _>(AiError::Connect("down".into())),
            |_| {},
        );
    }
    let route = route_for(&cfg, &LocalState::Ready, &health, Instant::now());
    assert!(matches!(&route, Route::Rules(RulesWhy::Disconnected(n, _)) if n == "Team server"));
    let out = run(
        &job(2, Some(&w.layout)),
        route,
        &health,
        &Progress::default(),
    );
    assert!(out.note.clone().unwrap().contains("연결이 끊겨"));
    rules_kept(&out, 0..2, "");

    // Neither systemone nor chat: nothing to ask.
    let (mut cfg, id) = external_config("http://127.0.0.1:9", true, true);
    let caps = &mut cfg.connection_mut(&id).unwrap().caps;
    (caps.systemone, caps.chat) = (false, false);
    let route = route_for(
        &cfg,
        &LocalState::Ready,
        &ConnectionHealth::default(),
        Instant::now(),
    );
    assert!(matches!(&route, Route::Rules(RulesWhy::NoCapability(n)) if n == "Team server"));

    cfg.connections.clear();
    let route = route_for(&cfg, &LocalState::Ready, &health, Instant::now());
    assert!(matches!(route, Route::Rules(RulesWhy::NoConnection)));
}

#[test]
fn a_failed_request_ends_the_model_part_and_sends_nothing_more() {
    let _g = serial();
    let w = world(false);
    let srv = external(&w, Some("garbage"));
    let (cfg, _) = external_config(&srv.base, true, true);
    let route = route_for(
        &cfg,
        &LocalState::Ready,
        &ConnectionHealth::default(),
        Instant::now(),
    );
    let out = go(&job(40, None), route);
    rules_kept(&out, 0..40, "(AI 요청 실패)");
    assert!(out
        .note
        .clone()
        .unwrap()
        .starts_with("일부 규칙으로 처리됨(외부 서버 오류)"));
    assert_eq!(w.requests(), ["POST /v1/systemone"]);
}

#[test]
fn a_missing_systemone_without_chat_is_a_failure_not_a_chat() {
    let _g = serial();
    let w = world(false);
    let srv = external(&w, None);
    let (mut cfg, id) = external_config(&srv.base, true, true);
    cfg.connection_mut(&id).unwrap().caps.chat = false;
    let route = route_for(
        &cfg,
        &LocalState::Ready,
        &ConnectionHealth::default(),
        Instant::now(),
    );
    assert!(matches!(route, Route::D1External(_)));
    let out = go(&job(3, None), route);
    rules_kept(&out, 0..3, "(AI 요청 실패)");
    assert_eq!(out.systemone_unsupported, None);
    assert_eq!(w.requests(), ["POST /v1/systemone"]);
}

#[test]
fn rules_only_when_classification_is_off() {
    let cfg = AppConfig::default().ai;
    assert_eq!(cfg.route(AiFeature::Classify), &FeatureRoute::Off);
    for local in [LocalState::Ready, LocalState::NotInstalled] {
        let route = route_for(&cfg, &local, &ConnectionHealth::default(), Instant::now());
        assert!(matches!(route, Route::Rules(RulesWhy::Off)));
        let j = job(3, None);
        let out = go(&j, route);
        assert_eq!(out.guesses, j.rules);
        assert_eq!((out.note, out.install_hint), (None, false));
    }
}

#[test]
fn a_cancelled_run_stops_before_the_next_batch() {
    let _g = serial();
    let w = world(false);
    let srv = external(&w, Some("first"));
    let (cfg, _) = external_config(&srv.base, true, true);
    let route = route_for(
        &cfg,
        &LocalState::Ready,
        &ConnectionHealth::default(),
        Instant::now(),
    );
    let progress = Progress::default();
    progress.cancel.store(true, Ordering::SeqCst);
    let out = run(
        &job(40, None),
        route,
        &ConnectionHealth::default(),
        &progress,
    );
    assert!(out.cancelled);
    assert!(w.requests().is_empty());
}

#[test]
fn a_run_whose_consent_is_revoked_sends_nothing_more_and_says_so() {
    let _g = serial();
    let w = world(false);
    let srv = external(&w, Some("first"));
    let (cfg, _) = external_config(&srv.base, true, true);
    let route = route_for(
        &cfg,
        &LocalState::Ready,
        &ConnectionHealth::default(),
        Instant::now(),
    );
    let progress = Progress::default();
    progress.consent_revoked.store(true, Ordering::SeqCst);
    let out = run(
        &job(40, None),
        route,
        &ConnectionHealth::default(),
        &progress,
    );
    assert!(out.consent_revoked && !out.cancelled);
    rules_kept(&out, 0..40, "(동의 철회로 보내지 않음)");
    assert!(out
        .note
        .clone()
        .unwrap()
        .starts_with("중단됨: 분류 동의가 철회되어"));
    assert_eq!(progress.done.load(Ordering::SeqCst), 40);
    assert!(w.requests().is_empty());
}

/// Runs `job` on `route` while another thread revokes the consent `after` the fake
/// server has logged its first request.
fn run_revoking(w: &World, job: &Job, route: Route, after: Duration) -> (Outcome, Duration) {
    let progress = Progress::default();
    let started = Instant::now();
    let out = std::thread::scope(|s| {
        s.spawn(|| {
            let until = Instant::now() + Duration::from_secs(20);
            while w.requests().is_empty() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            std::thread::sleep(after);
            progress.consent_revoked.store(true, Ordering::SeqCst);
        });
        run(job, route, &ConnectionHealth::default(), &progress)
    });
    let took = started.elapsed();
    assert!(out.consent_revoked && !out.cancelled);
    assert!(out
        .note
        .clone()
        .unwrap()
        .starts_with("중단됨: 분류 동의가 철회되어"));
    assert_eq!(progress.done.load(Ordering::SeqCst), job.files.len());
    (out, took)
}

#[test]
fn a_consent_revoked_during_a_429_wait_ends_the_wait_and_sends_nothing_more() {
    let _g = serial();
    let w = world(false);
    let srv = external(&w, Some("busy"));
    let (cfg, _) = external_config(&srv.base, true, true);
    let route = route_for(
        &cfg,
        &LocalState::Ready,
        &ConnectionHealth::default(),
        Instant::now(),
    );
    let (out, took) = run_revoking(&w, &job(40, None), route, Duration::from_millis(100));
    // The server asked for a 2 s wait; the revoke cut it short.
    assert!(took < Duration::from_millis(1500), "{:?}", took);
    rules_kept(&out, 0..40, "(동의 철회로 보내지 않음)");
    assert_eq!(w.requests(), ["POST /v1/systemone"]);
}

#[test]
fn a_cancel_during_a_429_wait_ends_the_run_with_nothing_more_sent() {
    let _g = serial();
    let w = world(false);
    let srv = external(&w, Some("busy"));
    let (cfg, _) = external_config(&srv.base, true, true);
    let route = route_for(
        &cfg,
        &LocalState::Ready,
        &ConnectionHealth::default(),
        Instant::now(),
    );
    let progress = Progress::default();
    let started = Instant::now();
    let out = std::thread::scope(|s| {
        s.spawn(|| {
            let until = Instant::now() + Duration::from_secs(20);
            while w.requests().is_empty() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(5));
            }
            progress.cancel.store(true, Ordering::SeqCst);
        });
        run(
            &job(40, None),
            route,
            &ConnectionHealth::default(),
            &progress,
        )
    });
    assert!(started.elapsed() < Duration::from_millis(1500));
    assert!(out.cancelled && !out.consent_revoked);
    assert_eq!(out.note, None);
    assert_eq!(progress.done.load(Ordering::SeqCst), 0);
    assert_eq!(w.requests(), ["POST /v1/systemone"]);
}

#[test]
fn a_consent_revoked_before_the_chat_fallback_keeps_it_unsent() {
    let _g = serial();
    let w = world(false);
    let srv = external(&w, Some("slow404:300"));
    let (cfg, _) = external_config(&srv.base, true, true);
    let route = route_for(
        &cfg,
        &LocalState::Ready,
        &ConnectionHealth::default(),
        Instant::now(),
    );
    let (out, _) = run_revoking(&w, &job(40, None), route, Duration::ZERO);
    rules_kept(&out, 0..40, "(동의 철회로 보내지 않음)");
    assert_eq!(w.requests(), ["POST /v1/systemone"]);
}

/// The organize window: plain files the rules put in `Misc_Files`.
fn window_files(dir: &Path, n: usize) -> Vec<ai_file_manager::fs_engine::FileEntry> {
    (0..n)
        .map(|i| {
            let path = dir.join(format!("blob{}.qqq", i));
            ai_file_manager::fs_engine::FileEntry {
                name: format!("blob{}.qqq", i),
                extension: "qqq".into(),
                category: ai_file_manager::fs_engine::FileCategory::from_path(&path, false),
                path,
                is_dir: false,
                is_hidden: false,
                is_readonly: false,
                size: 10,
                modified: None,
                modified_str: "2026-10-30 12:00".into(),
            }
        })
        .collect()
}

struct Window {
    engine: Needle3Engine,
    ctx: eframe::egui::Context,
    i18n: I18n,
    dir: PathBuf,
    files: Vec<ai_file_manager::fs_engine::FileEntry>,
}

impl Window {
    fn open(w: &World, n: usize) -> Window {
        let dir = w.tmp.path().join("inbox");
        let mut engine = Needle3Engine::default();
        engine.runtime = ModelInstallerHub::new(Some(w.layout.clone()));
        engine.open_modal = true;
        let files = window_files(&dir, n);
        engine.generate_organize_plan(&dir, &files, ai_file_manager::config::Language::Korean);
        // The real rules are confident (96–98%) and would win over the AI; these
        // tests are about the AI's part, so the rule results are made weak.
        for p in &mut engine.organize_proposals {
            p.confidence = 0.5;
        }
        Window {
            engine,
            ctx: eframe::egui::Context::default(),
            i18n: I18n::new(Language::Korean),
            dir,
            files,
        }
    }

    /// One frame; returns how long it took.
    fn frame(&mut self, cfg: &mut AiConfig) -> Duration {
        let start = Instant::now();
        let Window {
            engine,
            ctx,
            i18n,
            dir,
            files,
        } = self;
        let _ = ctx.run(Default::default(), |ctx| {
            let mut search = ai_file_manager::search::models::SearchConfig::default();
            engine.render_window(
                ctx,
                dir,
                files,
                cfg,
                &mut search,
                i18n,
                false,
                &ai_file_manager::config::NoticeHide::default(),
            );
        });
        start.elapsed()
    }

    fn folders(&self) -> Vec<(String, Source)> {
        self.engine
            .organize_proposals
            .iter()
            .map(|p| (p.target_subfolder.clone(), p.source))
            .collect()
    }
}

fn rules_plan(n: usize) -> Vec<(String, Source)> {
    vec![("Misc_Files".to_string(), Source::Rules); n]
}

#[test]
fn the_window_classifies_on_a_worker_and_keeps_what_the_user_ticked() {
    let _g = serial();
    let w = world(false);
    let srv = external(&w, Some(&format!("pick:{}", SCREENSHOTS)));
    let _ext = treat_as_external_for_tests("127.0.0.1");
    let (mut cfg, _) = external_config(&srv.base, true, true);
    let mut win = Window::open(&w, 3);
    assert_eq!(win.folders(), rules_plan(3));
    win.engine.organize_proposals[1].selected = false;

    // The first frame starts the job and returns with the rule plan still shown.
    win.frame(&mut cfg);
    assert!(win.engine.organize_classifying());
    assert_eq!(win.folders(), rules_plan(3));

    let until = Instant::now() + Duration::from_secs(20);
    while win.engine.organize_classifying() {
        assert!(Instant::now() < until, "the classification did not end");
        assert!(win.frame(&mut cfg) < Duration::from_secs(1));
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        win.folders(),
        vec![(SCREENSHOTS.to_string(), Source::D1External); 3]
    );
    let p = &win.engine.organize_proposals;
    assert_eq!(
        p.iter().map(|p| p.selected).collect::<Vec<_>>(),
        [true, false, true]
    );
    assert_eq!(
        p[0].target_path,
        win.dir.join(SCREENSHOTS).join("blob0.qqq")
    );
    assert_eq!(win.engine.organize_note, None);
    assert_eq!(w.requests(), ["POST /v1/systemone"]);
}

#[test]
fn a_new_plan_or_closing_the_window_drops_the_running_classification() {
    let _g = serial();
    let w = world(false);
    let srv = external(&w, Some(&format!("pick:{}", SCREENSHOTS)));
    let _ext = treat_as_external_for_tests("127.0.0.1");
    let (mut cfg, _) = external_config(&srv.base, true, true);

    // Closed right after the start: nothing is applied, even when the answer comes.
    let mut win = Window::open(&w, 3);
    win.frame(&mut cfg);
    assert!(win.engine.organize_classifying());
    win.engine.open_modal = false;
    win.frame(&mut cfg);
    assert!(!win.engine.organize_classifying());
    std::thread::sleep(Duration::from_millis(300));
    win.engine.open_modal = true;
    win.frame(&mut cfg);
    assert_eq!(win.folders(), rules_plan(3));

    // A new plan while running: the old job is cancelled, the new one starts.
    let mut win = Window::open(&w, 3);
    win.frame(&mut cfg);
    let (dir, files) = (win.dir.clone(), win.files.clone());
    win.engine
        .generate_organize_plan(&dir, &files, ai_file_manager::config::Language::Korean);
    assert!(!win.engine.organize_classifying());
    assert_eq!(win.folders(), rules_plan(3));
}

#[test]
fn nothing_moves_while_the_ai_may_still_change_the_plan() {
    let _g = serial();
    let w = world(false);
    let srv = external(&w, Some(&format!("pick:{}", SCREENSHOTS)));
    let _ext = treat_as_external_for_tests("127.0.0.1");
    let (mut cfg, _) = external_config(&srv.base, true, true);
    let mut win = Window::open(&w, 3);
    win.frame(&mut cfg);
    assert!(win.engine.organize_classifying());
    assert_eq!(
        win.engine
            .execute_organize_plan(ai_file_manager::config::Language::Korean),
        0
    );
    assert_eq!(win.folders(), rules_plan(3));
    assert!(win.engine.organize_classifying());
}

#[test]
fn a_result_for_a_plan_that_changed_is_not_applied() {
    let _g = serial();
    let w = world(false);
    let srv = external(&w, Some(&format!("pick:{}", SCREENSHOTS)));
    let _ext = treat_as_external_for_tests("127.0.0.1");
    let (mut cfg, _) = external_config(&srv.base, true, true);
    let mut win = Window::open(&w, 3);
    win.frame(&mut cfg);
    win.engine.organize_proposals.pop();
    let until = Instant::now() + Duration::from_secs(20);
    while win.engine.organize_classifying() {
        assert!(Instant::now() < until, "the classification did not end");
        win.frame(&mut cfg);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(win.folders(), rules_plan(2));
}

#[test]
fn only_template_plans_are_sent_to_the_ai() {
    let _g = serial();
    let w = world(false);
    let _ext = treat_as_external_for_tests("127.0.0.1");
    let (mut cfg, _) = external_config("http://127.0.0.1:9", true, true);
    let mut win = Window::open(&w, 3);
    win.engine.organize_strategy = OrganizeStrategy::ByFileCategory;
    let (dir, files) = (win.dir.clone(), win.files.clone());
    win.engine
        .generate_organize_plan(&dir, &files, ai_file_manager::config::Language::Korean);
    win.frame(&mut cfg);
    assert!(!win.engine.organize_classifying());
    assert_eq!(win.engine.organize_note, None);
}

#[test]
fn the_window_with_classification_off_starts_nothing() {
    let _g = serial();
    let w = world(false);
    let mut cfg = AppConfig::default().ai;
    let mut win = Window::open(&w, 3);
    win.frame(&mut cfg);
    assert!(!win.engine.organize_classifying());
    assert_eq!(win.engine.organize_note, None);
    assert_eq!(win.folders(), rules_plan(3));
}

#[test]
fn the_window_says_why_the_rules_were_used_when_the_local_model_is_missing() {
    let _g = serial();
    let w = world(false);
    let mut cfg = AppConfig::default().ai;
    cfg.set_route(AiFeature::Classify, FeatureRoute::Local);
    let mut win = Window::open(&w, 3);
    win.frame(&mut cfg);
    assert!(!win.engine.organize_classifying());
    let note = win.engine.organize_note.clone().unwrap_or_default();
    assert!(note.contains("규칙"), "{}", note);
    assert_eq!(win.folders(), rules_plan(3));
}

/// Frames `win` until the fake server logged `n` requests.
fn frames_until_requests(win: &mut Window, cfg: &mut AiConfig, w: &World, n: usize) {
    let until = Instant::now() + Duration::from_secs(20);
    while w.requests().len() < n {
        assert!(Instant::now() < until, "no request reached the server");
        win.frame(cfg);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn frames_until_done(win: &mut Window, cfg: &mut AiConfig) {
    let until = Instant::now() + Duration::from_secs(20);
    while win.engine.organize_classifying() {
        assert!(Instant::now() < until, "the classification did not end");
        win.frame(cfg);
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Answers arrive 1.5 s after each request, so the test acts while the first of the
/// three batches (70 files) is on the server.
const SLOW: &str = "slowpick:1500:Media/Screenshots";

#[test]
fn revoking_the_consent_mid_run_stops_the_remaining_batches() {
    let _g = serial();
    let w = world(false);
    let srv = external(&w, Some(SLOW));
    let _ext = treat_as_external_for_tests("127.0.0.1");
    let (mut cfg, id) = external_config(&srv.base, true, true);
    let mut win = Window::open(&w, 70);
    frames_until_requests(&mut win, &mut cfg, &w, 1);
    // The settings window revokes the consent; the organize window sees it this frame.
    cfg.revoke_consent(&id, AiFeature::Classify);
    frames_until_done(&mut win, &mut cfg);

    assert_eq!(w.requests(), ["POST /v1/systemone"]);
    assert!(win.engine.organize_consent_revoked);
    let note = win.engine.organize_note.clone().unwrap_or_default();
    assert!(note.starts_with("중단됨: 분류 동의가 철회되어"), "{}", note);
    let p = &win.engine.organize_proposals;
    // The batch that was already sent keeps its answers; the rest keep the rules.
    for (i, prop) in p.iter().enumerate() {
        if i < 32 {
            assert_eq!(prop.source, Source::D1External, "{i}");
        } else {
            assert_eq!(
                (prop.source, prop.target_subfolder.as_str()),
                (Source::Rules, "Misc_Files"),
                "{i}"
            );
            assert!(
                prop.reason.ends_with("(동의 철회로 보내지 않음)"),
                "{}",
                prop.reason
            );
        }
    }
}

#[test]
fn moving_the_connection_to_another_host_mid_run_stops_the_remaining_batches() {
    let _g = serial();
    let w = world(false);
    let srv = external(&w, Some(SLOW));
    let _ext = treat_as_external_for_tests("127.0.0.1");
    let (mut cfg, id) = external_config(&srv.base, true, true);
    let mut win = Window::open(&w, 70);
    frames_until_requests(&mut win, &mut cfg, &w, 1);
    // The run sends to the old host and port. A consent given for the new address
    // replaces the old one and does not cover the run.
    cfg.connection_mut(&id).unwrap().base_url = "http://127.0.0.1:9".into();
    assert!(cfg.grant_consent(&id, AiFeature::Classify, "http://127.0.0.1:9"));
    frames_until_done(&mut win, &mut cfg);
    assert_eq!(w.requests(), ["POST /v1/systemone"]);
    assert!(win.engine.organize_consent_revoked);
}

#[test]
fn a_cancelled_window_run_sends_no_further_request() {
    let _g = serial();
    let w = world(false);
    let srv = external(&w, Some(SLOW));
    let _ext = treat_as_external_for_tests("127.0.0.1");
    let (mut cfg, _) = external_config(&srv.base, true, true);
    let mut win = Window::open(&w, 70);
    frames_until_requests(&mut win, &mut cfg, &w, 1);
    win.engine.cancel_organize_classify();
    assert!(!win.engine.organize_classifying());
    // Longer than the answer to the batch on the server: the worker sees the flag.
    for _ in 0..40 {
        win.frame(&mut cfg);
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(w.requests(), ["POST /v1/systemone"]);
    assert_eq!(win.folders(), rules_plan(70));
}

#[test]
fn a_confident_rule_keeps_its_folder_and_a_disagreeing_ai_is_marked_for_review() {
    let _g = serial();
    let w = world(false);
    let srv = external(&w, Some(&format!("pick:{}", SCREENSHOTS)));
    let _ext = treat_as_external_for_tests("127.0.0.1");
    let (mut cfg, _) = external_config(&srv.base, true, true);
    let mut win = Window::open(&w, 3);
    // The file-kind rule's own confidence (98%) for the first file.
    win.engine.organize_proposals[0].confidence = 0.98;
    frames_until_requests(&mut win, &mut cfg, &w, 1);
    frames_until_done(&mut win, &mut cfg);
    let p = &win.engine.organize_proposals;
    assert_eq!(
        (p[0].target_subfolder.as_str(), p[0].source),
        ("Misc_Files", Source::Rules)
    );
    assert_eq!(p[0].ai_conflict.as_deref(), Some(SCREENSHOTS));
    assert_eq!(
        p[0].target_path,
        win.dir.join("Misc_Files").join("blob0.qqq")
    );
    assert!(p[0].selected);
    for q in &p[1..] {
        assert_eq!(
            (
                q.target_subfolder.as_str(),
                q.source,
                q.ai_conflict.as_deref()
            ),
            (SCREENSHOTS, Source::D1External, None)
        );
    }
    let note = win.engine.organize_note.clone().unwrap_or_default();
    assert!(note.contains("1개는 규칙대로"), "{}", note);
}
