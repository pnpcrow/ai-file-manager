//! The local runtime supervisor with a fake `llama-server` (this test binary started
//! again as `fake_server`, see `support/fake_llama_server.rs`).
//!
//! These tests start child processes, so they run one at a time (see
//! `installer_process.rs` for why forked children and lock files do not mix).

use ai_file_manager::ai_connection::{AiEndpoint, ChatRequest};
use ai_file_manager::ai_runtime::{change_files, change_files_within, FileChange, FileChangeDone};
use ai_file_manager::llm::child::{self, PidRecord};
use ai_file_manager::llm::launch::{
    plan_classify, plan_launch, plan_launch_for, plan_launch_with, plan_with_prefs, EmbedChoice,
    EmbedSource, NotReady, PurposePrefs, Role,
};
use ai_file_manager::llm::lock::{self, InstallLock, RuntimeLock};
use ai_file_manager::llm::manifest::Feature;
use ai_file_manager::llm::store::{BlobRef, FileSet, InstalledState, Layout, RuntimeRecord};
use ai_file_manager::llm::supervisor::{
    self, random_key, Hook, Launcher, Notice, RuntimeError, RuntimeState, RuntimeSupervisor,
    SupervisorConfig,
};
use ai_file_manager::search::engine::{LocalModels, Models};
use ai_file_manager::search::models::EmbedModel;
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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

struct World {
    _tmp: tempfile::TempDir,
    layout: Layout,
}

fn sha(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// Writes a blob and returns its record.
fn blob(layout: &Layout, name: &str, data: &[u8]) -> BlobRef {
    let sha = sha(data);
    fs::create_dir_all(layout.blobs_dir()).unwrap();
    fs::write(layout.blob(&sha), data).unwrap();
    BlobRef {
        sha256: sha,
        size: data.len() as u64,
        name: name.to_string(),
    }
}

fn set(layout: &Layout, files: &[(&str, &[u8])]) -> FileSet {
    FileSet {
        blobs: files.iter().map(|(n, d)| blob(layout, n, d)).collect(),
        runtime: Some(RUNTIME.to_string()),
    }
}

/// A data folder with a runtime and `features` installed.
fn world(features: &[Feature]) -> World {
    let tmp = tempfile::tempdir().unwrap();
    let layout = Layout::new(tmp.path().join("data"));
    let exe = layout
        .runtime_root()
        .join(RUNTIME)
        .join("bin")
        .join("llama-server");
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::write(&exe, b"not run in tests").unwrap();
    #[cfg(windows)]
    fs::write(exe.with_extension("exe"), b"not run in tests").unwrap();
    let mut state = InstalledState::default();
    state.runtimes.insert(
        RUNTIME.to_string(),
        RuntimeRecord {
            tag: "b0".into(),
            platform: "test".into(),
            archive_sha256: "0".repeat(64),
            exe_rel_path: if cfg!(windows) {
                "bin/llama-server.exe".into()
            } else {
                "bin/llama-server".into()
            },
        },
    );
    for f in features {
        let files: Vec<(&str, &[u8])> = match f {
            Feature::Classify => vec![("d1-2B-Q8_0.gguf", b"d1"), ("LICENSE", b"lic")],
            Feature::ClassifyImages => vec![
                ("d1-2B-Q8_0.gguf", b"d1"),
                ("mmproj-d1-2B-F16.gguf", b"d1-proj"),
                ("LICENSE", b"lic"),
            ],
            Feature::Vision => vec![
                ("LFM3-VL-2B-QAD-Q4_0.gguf", b"vl"),
                ("mmproj-LFM3-VL-2B-F16.gguf", b"vl-proj"),
            ],
            Feature::Script => vec![("LFM3-1.7B-QAD-Q4_0.gguf", b"lfm3")],
            Feature::EmbedGemma2 => vec![("embeddinggemma-2-Q8_0.gguf", b"egemma")],
            Feature::EmbedQwen3 => vec![("Qwen3-Embedding-0.6B-Q8_0.gguf", b"qwen")],
            Feature::EmbedLfm => vec![
                ("LFM2.5-Embedding-350M-Q8_0.gguf", b"lfm-embed"),
                ("LICENSE", b"lic"),
            ],
            Feature::QueryQwen3 => vec![("Qwen3-4B-Instruct-2507-Q4_K_M.gguf", b"query")],
            Feature::QueryGemma4 => vec![("gemma-4-E4B-it-Q4_K_M.gguf", b"gemma")],
        };
        let s = set(&layout, &files);
        state.set_current(*f, s);
    }
    state.save(&layout).unwrap();
    World { _tmp: tmp, layout }
}

/// What the fake launcher saw.
#[derive(Default)]
struct Launches {
    count: AtomicUsize,
    args: Mutex<Vec<Vec<String>>>,
}

impl Launches {
    fn count(&self) -> usize {
        self.count.load(Ordering::SeqCst)
    }
}

/// Runs this binary as the fake server; launch `i` uses `modes[i]` (the last repeats).
fn fake_launcher(modes: &[&str], seen: Arc<Launches>) -> Launcher {
    let modes: Vec<String> = modes.iter().map(|s| s.to_string()).collect();
    Arc::new(move |_launch, args| {
        let i = seen.count.fetch_add(1, Ordering::SeqCst);
        seen.args.lock().unwrap().push(args.to_vec());
        let mode = &modes[i.min(modes.len() - 1)];
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["fake_server", "--exact", "--nocapture", "--test-threads=1"])
            .env(fake::ARGS_ENV, serde_json::to_string(args).unwrap())
            .env(fake::MODE_ENV, mode);
        cmd
    })
}

fn config(layout: &Layout, modes: &[&str], seen: &Arc<Launches>) -> SupervisorConfig {
    let mut c = SupervisorConfig::new(layout.clone());
    c.launcher = fake_launcher(modes, seen.clone());
    c.load_timeout = Duration::from_secs(20);
    c.poll = Duration::from_millis(20);
    c.health_every = Duration::from_millis(200);
    c.restart_backoff = vec![Duration::from_millis(100)];
    c.request_timeout = Duration::from_secs(10);
    c.grace = Duration::from_millis(500);
    c
}

fn ask(ep: &dyn AiEndpoint) -> Result<String, String> {
    ep.chat(&ChatRequest {
        system: String::new(),
        user: "hi".into(),
        image_data_url: None,
        max_tokens: None,
        json_schema: None,
    })
    .map_err(|e| e.to_string())
}

/// A child process of a test, ended when the test ends, also on a failed assertion.
struct KillOnDrop(std::process::Child);

impl std::ops::Deref for KillOnDrop {
    type Target = std::process::Child;
    fn deref(&self) -> &std::process::Child {
        &self.0
    }
}

impl std::ops::DerefMut for KillOnDrop {
    fn deref_mut(&mut self) -> &mut std::process::Child {
        &mut self.0
    }
}

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Polls `f` for up to `secs`.
fn eventually(secs: u64, mut f: impl FnMut() -> bool) -> bool {
    let until = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < until {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    f()
}

/// Whether no live process has `pid` (a zombie counts as gone).
fn gone(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        match fs::read_to_string(format!("/proc/{pid}/stat")) {
            Err(_) => true,
            Ok(s) => s
                .rsplit_once(')')
                .is_some_and(|(_, rest)| rest.trim_start().starts_with('Z')),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        child::process_exe(pid).is_none()
    }
}

fn pid_of(sup: &RuntimeSupervisor) -> u32 {
    sup.status().pid.expect("a server runs")
}

#[test]
fn the_image_toggle_loads_the_projector_only_when_classification_should_see_images() {
    let w = world(&[Feature::Classify, Feature::ClassifyImages]);
    let state = InstalledState::load(&w.layout).unwrap();
    let with = plan_classify(&w.layout, &state, Some(true)).unwrap();
    assert_eq!(with.feature, Some(Feature::ClassifyImages));
    assert!(with.mmproj.is_some(), "images on uses the projector");
    let without = plan_classify(&w.layout, &state, Some(false)).unwrap();
    assert_eq!(without.feature, Some(Feature::Classify));
    assert!(
        without.mmproj.is_none(),
        "images off stays on the text model"
    );
    let migrated = plan_classify(&w.layout, &state, None).unwrap();
    assert!(
        migrated.mmproj.is_some(),
        "no saved toggle keeps the old image path"
    );
    assert_eq!(
        Role::Classify.features().first().copied(),
        Some(Feature::Classify),
        "features() lists the text model first"
    );
    assert_ne!(
        Role::Classify.features().first().copied(),
        migrated.feature,
        "the unset toggle is not that first feature"
    );
    assert_eq!(
        plan_launch(&w.layout, &state, Role::Classify).unwrap(),
        migrated,
        "no prefs uses the same default as the unset image toggle"
    );
    assert_eq!(
        plan_with_prefs(
            &w.layout,
            &state,
            Role::Classify,
            None,
            None,
            &PurposePrefs::default(),
        )
        .unwrap(),
        migrated
    );
    let only = world(&[Feature::ClassifyImages]);
    let state = InstalledState::load(&only.layout).unwrap();
    let off = plan_classify(&only.layout, &state, Some(false)).unwrap();
    assert_eq!(off.feature, Some(Feature::ClassifyImages));
    assert!(
        off.mmproj.is_none(),
        "the only copy of d1 still runs without the projector"
    );
    let on = plan_classify(&only.layout, &state, None).unwrap();
    assert!(on.mmproj.is_some());
    assert_eq!(
        plan_launch(&only.layout, &state, Role::Classify).unwrap(),
        on
    );
    let text = world(&[Feature::Classify]);
    let state = InstalledState::load(&text.layout).unwrap();
    let plain = plan_classify(&text.layout, &state, None).unwrap();
    assert_eq!(plain.feature, Some(Feature::Classify));
    assert!(
        plain.mmproj.is_none(),
        "without the image part the unset toggle stays on the text model"
    );
    assert_eq!(
        plan_launch(&text.layout, &state, Role::Classify).unwrap(),
        plain
    );
    assert_eq!(
        plan_with_prefs(
            &text.layout,
            &state,
            Role::Classify,
            None,
            None,
            &PurposePrefs::default(),
        )
        .unwrap(),
        plain
    );
}

#[test]
fn the_command_line_names_the_role_files_and_never_the_key() {
    let w = world(&[Feature::Classify, Feature::ClassifyImages, Feature::Script]);
    let state = InstalledState::load(&w.layout).unwrap();
    let l = plan_launch(&w.layout, &state, Role::Classify).unwrap();
    assert_eq!(
        l.feature,
        Some(Feature::ClassifyImages),
        "images cover plain classify"
    );
    let args = l.args(4321, 300);
    let joined = args.join(" ");
    let model = w.layout.blob(&sha(b"d1"));
    let proj = w.layout.blob(&sha(b"d1-proj"));
    assert_eq!(
        args[..4],
        [
            "-m".to_string(),
            model.display().to_string(),
            "--mmproj".into(),
            proj.display().to_string()
        ]
    );
    for part in [
        "-b 8192 -ub 8192 -c 16384",
        "--host 127.0.0.1 --port 4321 --alias classify",
        "-ngl all --no-webui --parallel 1 --sleep-idle-seconds 300",
    ] {
        assert!(joined.contains(part), "{part} in {joined}");
    }
    assert!(!joined.contains("api-key") && !joined.contains("0.0.0.0"));

    let l = plan_launch(&w.layout, &state, Role::Script).unwrap();
    assert_eq!(l.mmproj, None);
    assert!(l.args(1, 5).join(" ").contains("-c 16384 --jinja"));
    assert_eq!(
        l.exe,
        w.layout
            .runtime_root()
            .join(RUNTIME)
            .join("bin")
            .join(if cfg!(windows) {
                "llama-server.exe"
            } else {
                "llama-server"
            })
    );
    assert_eq!(
        plan_launch(&w.layout, &state, Role::Vision),
        Err(NotReady::NotInstalled)
    );
}

#[test]
fn the_meaning_search_model_is_the_one_picked_with_its_settings() {
    let w = world(&[Feature::EmbedQwen3, Feature::EmbedLfm, Feature::QueryQwen3]);
    let state = InstalledState::load(&w.layout).unwrap();
    // Without a choice, the first installed pinned model with the default settings.
    let l = plan_launch(&w.layout, &state, Role::Embed).unwrap();
    assert_eq!(l.feature, Some(Feature::EmbedQwen3));
    assert!(l
        .args(1, 5)
        .join(" ")
        .contains("--embeddings -c 2048 -b 2048 -ub 2048 --host"));
    let lfm = EmbedChoice {
        source: EmbedSource::Feature(Feature::EmbedLfm),
        context: 1024,
        pooling: None,
    };
    let l = plan_launch_with(&w.layout, &state, Role::Embed, Some(&lfm)).unwrap();
    assert_eq!(l.feature, Some(Feature::EmbedLfm));
    assert_eq!(l.model, w.layout.blob(&sha(b"lfm-embed")));
    assert!(l
        .args(1, 5)
        .join(" ")
        .contains("--embeddings -c 1024 -b 1024 -ub 1024 --host"));
    // The choice only matters for Embed.
    let l = plan_launch_with(&w.layout, &state, Role::Extract, Some(&lfm)).unwrap();
    assert_eq!(l.feature, Some(Feature::QueryQwen3));
    assert!(l.args(1, 5).join(" ").contains("-c 4096 --jinja"));
    // A model file of the user's, with pooling; the context is kept in range and an
    // unknown pooling left out.
    let own = w._tmp.path().join("my-embed.GGUF");
    fs::write(&own, ai_file_manager::gguf::minimal_header(3)).unwrap();
    let mut choice = EmbedChoice {
        source: EmbedSource::File(own.clone()),
        context: 999_999,
        pooling: Some("last".into()),
    };
    let l = plan_launch_with(&w.layout, &state, Role::Embed, Some(&choice)).unwrap();
    assert_eq!((l.feature, &l.model), (None, &own));
    assert_eq!(
        l.exe,
        w.layout
            .runtime_root()
            .join(RUNTIME)
            .join("bin")
            .join(if cfg!(windows) {
                "llama-server.exe"
            } else {
                "llama-server"
            })
    );
    assert!(l
        .args(1, 5)
        .join(" ")
        .contains("-c 32768 -b 32768 -ub 32768 --pooling last --host"));
    choice.pooling = Some("max; rm -rf".into());
    choice.context = 1;
    let args = plan_launch_with(&w.layout, &state, Role::Embed, Some(&choice))
        .unwrap()
        .args(1, 5)
        .join(" ");
    assert!(
        args.contains("-c 256 -b 256 -ub 256 --host") && !args.contains("--pooling"),
        "{args}"
    );
    // Not a GGUF, missing, relative, or a pinned model that is not for embeddings.
    for bad in [
        EmbedSource::File(w._tmp.path().join("x.bin")),
        EmbedSource::File(w._tmp.path().join("gone.gguf")),
        EmbedSource::File(PathBuf::from("my-embed.gguf")),
        EmbedSource::Feature(Feature::Script),
    ] {
        choice.source = bad.clone();
        assert!(
            matches!(
                plan_launch_with(&w.layout, &state, Role::Embed, Some(&choice)),
                Err(NotReady::Broken(_))
            ),
            "{bad:?}"
        );
    }
    // A picked pinned model that is not installed.
    let only_lfm = world(&[Feature::EmbedLfm]);
    let st = InstalledState::load(&only_lfm.layout).unwrap();
    choice.source = EmbedSource::Feature(Feature::EmbedQwen3);
    assert_eq!(
        plan_launch_with(&only_lfm.layout, &st, Role::Embed, Some(&choice)),
        Err(NotReady::NotInstalled)
    );
    // A file of the user's needs an installed runtime.
    let mut no_rt = st.clone();
    no_rt.runtimes.clear();
    choice.source = EmbedSource::File(own);
    assert_eq!(
        plan_launch_with(&only_lfm.layout, &no_rt, Role::Embed, Some(&choice)),
        Err(NotReady::NotInstalled)
    );
}

#[test]
fn embeddinggemma_is_the_first_meaning_search_model() {
    let w = world(&[Feature::EmbedLfm, Feature::EmbedQwen3, Feature::EmbedGemma2]);
    let state = InstalledState::load(&w.layout).unwrap();
    let l = plan_launch(&w.layout, &state, Role::Embed).unwrap();
    assert_eq!(l.feature, Some(Feature::EmbedGemma2));
    assert_eq!(l.model, w.layout.blob(&sha(b"egemma")));
    // Its built-in entry starts it with mean pooling.
    let gemma = ai_file_manager::search::models::builtin_models().remove(0);
    let l = plan_launch_with(&w.layout, &state, Role::Embed, gemma.choice().as_ref()).unwrap();
    assert_eq!(l.feature, Some(Feature::EmbedGemma2));
    assert!(l
        .args(1, 5)
        .join(" ")
        .contains("--embeddings -c 2048 -b 2048 -ub 2048 --pooling mean --host"));
}

#[test]
fn the_question_reader_is_the_one_picked() {
    let w = world(&[Feature::QueryQwen3, Feature::EmbedQwen3]);
    let state = InstalledState::load(&w.layout).unwrap();
    let plan = |reader| plan_launch_for(&w.layout, &state, Role::Extract, None, reader);
    // Without a pick, the first installed reader.
    assert_eq!(plan(None).unwrap().feature, Some(Feature::QueryQwen3));
    assert_eq!(
        plan(Some(Feature::QueryQwen3)).unwrap().model,
        w.layout.blob(&sha(b"query"))
    );
    // A picked reader that is not installed is not replaced by another.
    assert_eq!(
        plan(Some(Feature::QueryGemma4)).err(),
        Some(NotReady::NotInstalled)
    );
    assert!(matches!(
        plan(Some(Feature::EmbedQwen3)),
        Err(NotReady::Broken(_))
    ));
    // The pick only matters for Extract.
    let l = plan_launch_for(
        &w.layout,
        &state,
        Role::Embed,
        None,
        Some(Feature::QueryGemma4),
    )
    .unwrap();
    assert_eq!(l.feature, Some(Feature::EmbedQwen3));
    let w = world(&[Feature::QueryQwen3, Feature::QueryGemma4]);
    let state = InstalledState::load(&w.layout).unwrap();
    let l = plan_launch_for(
        &w.layout,
        &state,
        Role::Extract,
        None,
        Some(Feature::QueryGemma4),
    )
    .unwrap();
    assert_eq!(l.feature, Some(Feature::QueryGemma4));
    assert_eq!(l.model, w.layout.blob(&sha(b"gemma")));
    assert!(l.args(1, 5).join(" ").contains("-c 4096 --jinja"));
}

#[test]
fn picking_another_reader_starts_it_on_the_next_question() {
    let _one = serial();
    let w = world(&[Feature::QueryQwen3, Feature::QueryGemma4]);
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["ok"], &seen));
    let model_of = |i: usize| {
        let args = seen.args.lock().unwrap()[i].clone();
        let at = args.iter().position(|a| a == "-m").unwrap();
        PathBuf::from(&args[at + 1])
    };
    let first = {
        let ep = sup.endpoint(Role::Extract).unwrap();
        ask(&ep).unwrap();
        pid_of(&sup)
    };
    assert_eq!(model_of(0), w.layout.blob(&sha(b"query")));
    sup.set_reader_choice(Some(Feature::QueryGemma4));
    let ep = sup.endpoint(Role::Extract).unwrap();
    ask(&ep).unwrap();
    assert_ne!(pid_of(&sup), first, "the old reader was ended");
    assert_eq!(seen.count(), 2);
    assert_eq!(model_of(1), w.layout.blob(&sha(b"gemma")));
    drop(ep);
    // The same pick again changes nothing.
    sup.set_reader_choice(Some(Feature::QueryGemma4));
    drop(sup.endpoint(Role::Extract).unwrap());
    assert_eq!(seen.count(), 2);
    sup.shutdown();
}

#[test]
fn missing_or_damaged_files_are_not_started() {
    let w = world(&[Feature::Script, Feature::Vision]);
    let state = InstalledState::load(&w.layout).unwrap();
    fs::write(w.layout.blob(&sha(b"lfm3")), b"lfm").unwrap();
    assert!(matches!(
        plan_launch(&w.layout, &state, Role::Script),
        Err(NotReady::Broken(_))
    ));
    fs::remove_file(w.layout.blob(&sha(b"vl-proj"))).unwrap();
    assert!(matches!(
        plan_launch(&w.layout, &state, Role::Vision),
        Err(NotReady::Broken(_))
    ));
    let mut bad = state.clone();
    // A recorded path pointing out of the runtime folder, to a file that exists.
    let outside = w.layout.state_file();
    bad.runtimes.get_mut(RUNTIME).unwrap().exe_rel_path = outside.to_string_lossy().into_owned();
    fs::write(w.layout.blob(&sha(b"lfm3")), b"lfm3").unwrap();
    assert!(matches!(
        plan_launch(&w.layout, &bad, Role::Script),
        Err(NotReady::Broken(_))
    ));
}

/// Names that would lead out of their folder are refused even when they reach a real
/// file (a state built in memory skips the checks of `InstalledState::load`).
#[test]
fn recorded_names_must_stay_in_their_folders() {
    let w = world(&[Feature::Script]);
    let state = InstalledState::load(&w.layout).unwrap();
    assert!(plan_launch(&w.layout, &state, Role::Script).is_ok());

    let mut bad = state.clone();
    let other = w.layout.runtime_root().join(RUNTIME).display().to_string();
    let rec = bad.runtimes[RUNTIME].clone();
    bad.runtimes.insert(other.clone(), rec);
    bad.features
        .get_mut(Feature::Script.id())
        .unwrap()
        .current
        .runtime = Some(other);
    assert!(matches!(
        plan_launch(&w.layout, &bad, Role::Script),
        Err(NotReady::Broken(_))
    ));

    let mut bad = state.clone();
    let blob = &mut bad
        .features
        .get_mut(Feature::Script.id())
        .unwrap()
        .current
        .blobs[0];
    blob.sha256 = w.layout.blob(&blob.sha256).display().to_string();
    assert!(matches!(
        plan_launch(&w.layout, &bad, Role::Script),
        Err(NotReady::Broken(_))
    ));
}

#[test]
fn keys_are_random_hex() {
    let a = random_key().unwrap();
    let b = random_key().unwrap();
    assert_eq!(a.len(), 64);
    assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
    assert_ne!(a, b);
}

#[test]
fn nothing_installed_starts_nothing() {
    let _one = serial();
    let w = world(&[]);
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["ok"], &seen));
    assert_eq!(
        sup.endpoint(Role::Script).err(),
        Some(RuntimeError::NotInstalled(Role::Script))
    );
    assert_eq!(seen.count(), 0);
    assert_eq!(sup.status().state, RuntimeState::Stopped);
    // The runtime lock was given back.
    assert!(!RuntimeLock::held_in_process(&w.layout));
}

#[test]
fn starts_on_first_use_and_answers_with_the_key() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["ok"], &seen));
    assert_eq!(seen.count(), 0, "nothing starts before it is needed");
    let ep = sup.endpoint(Role::Script).unwrap();
    assert!(!ep.is_external());
    assert!(ep.base_url().starts_with("http://127.0.0.1:"));
    let pid = pid_of(&sup);
    assert_eq!(ask(&ep).unwrap(), format!("OK from script pid {pid}"));
    assert_eq!(sup.status().state, RuntimeState::Ready(Role::Script));
    assert_eq!(sup.status().in_flight, 1);
    drop(ep);
    assert_eq!(sup.status().in_flight, 0);
    // A second request reuses the server.
    let ep = sup.endpoint(Role::Script).unwrap();
    assert_eq!(pid_of(&sup), pid);
    drop(ep);
    assert_eq!(seen.count(), 1);
    // Recorded for clean-up after a crash, and holding the runtime lock.
    let recs = child::read_records(&w.layout);
    assert_eq!(recs.iter().map(|r| r.pid).collect::<Vec<_>>(), [pid]);
    assert!(RuntimeLock::held_in_process(&w.layout));
    // The key is not on the command line, and output is logged.
    let args = seen.args.lock().unwrap()[0].join(" ");
    assert!(!args
        .split(' ')
        .any(|a| a.len() == 64 && a.bytes().all(|c| c.is_ascii_hexdigit())));
    // Stdout and stderr are copied into the log on different threads. A line
    // is written to the file before it is published in the tail, but the other
    // thread may not have copied its line yet.
    assert!(
        eventually(5, || {
            fs::read_to_string(w.layout.runtime_log()).is_ok_and(|t| {
                t.contains("server is listening") && t.contains("fake llama-server: echo [")
            })
        }),
        "the server output was not in the log yet:\n{}",
        fs::read_to_string(w.layout.runtime_log()).unwrap_or_default()
    );
    let log = fs::read_to_string(w.layout.runtime_log()).unwrap();
    assert!(log.contains("starting the script server"));
    // Output that repeats the key is logged without it.
    assert!(log.contains("fake llama-server: echo ["), "{log}");
    let hex64 = |l: &str| {
        l.split(|c: char| !c.is_ascii_hexdigit())
            .any(|w| w.len() == 64)
    };
    assert!(!log.lines().any(hex64), "{log}");
    assert!(!sup.status().log_tail.iter().any(|l| hex64(l)));

    sup.shutdown();
    assert!(gone(pid));
    assert!(child::read_records(&w.layout).is_empty());
    assert!(!RuntimeLock::held_in_process(&w.layout));
    assert_eq!(
        sup.endpoint(Role::Script).err(),
        Some(RuntimeError::ShutDown)
    );
}

#[test]
fn another_role_replaces_the_running_server() {
    let _one = serial();
    let w = world(&[Feature::Script, Feature::Vision]);
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["ok"], &seen));
    let first = {
        let ep = sup.endpoint(Role::Script).unwrap();
        ask(&ep).unwrap();
        pid_of(&sup)
    };
    let ep = sup.endpoint(Role::Vision).unwrap();
    let second = pid_of(&sup);
    assert_ne!(first, second);
    assert!(gone(first), "only one server at a time");
    assert!(ask(&ep).unwrap().starts_with("OK from vision"));
    assert!(ep.caps().vision);
    assert_eq!(seen.count(), 2);
}

#[test]
fn a_request_right_after_a_reload_gets_the_new_server() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["ok"], &seen));
    let first = {
        let ep = sup.endpoint(Role::Script).unwrap();
        ask(&ep).unwrap();
        pid_of(&sup)
    };
    for round in 0..3 {
        sup.reload_on_next_use();
        let ep = sup.endpoint(Role::Script).unwrap();
        let answer = ask(&ep).expect("not the server being stopped");
        assert_ne!(pid_of(&sup), first);
        assert!(
            answer.ends_with(&format!("pid {}", pid_of(&sup))),
            "{answer}"
        );
        assert_eq!(seen.count(), round + 2);
    }
    assert!(gone(first));
    sup.shutdown();
}

#[test]
fn concurrent_requests_of_one_role_both_finish() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["ok"], &seen));
    let first = sup.clone();
    let second = sup.clone();
    let a = std::thread::spawn(move || {
        let ep = first.endpoint(Role::Script).unwrap();
        ask(&ep).unwrap()
    });
    let b = std::thread::spawn(move || {
        let ep = second.endpoint(Role::Script).unwrap();
        ask(&ep).unwrap()
    });
    assert!(a.join().unwrap().starts_with("OK from script"));
    assert!(b.join().unwrap().starts_with("OK from script"));
    assert_eq!(seen.count(), 1, "one server answered both requests");
    sup.shutdown();
}

#[test]
fn a_swap_waits_for_running_requests() {
    let _one = serial();
    let w = world(&[Feature::Script, Feature::Vision]);
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["ok"], &seen));
    let busy = sup.endpoint(Role::Script).unwrap();
    let first = pid_of(&sup);
    let sup2 = sup.clone();
    let other = std::thread::spawn(move || {
        let ep = sup2.endpoint(Role::Vision).unwrap();
        ask(&ep).unwrap()
    });
    std::thread::sleep(Duration::from_millis(500));
    assert!(!gone(first), "the running request is not cut off");
    assert!(ask(&busy).unwrap().starts_with("OK from script"));
    drop(busy);
    assert!(other.join().unwrap().starts_with("OK from vision"));
    assert!(gone(first));
}

#[test]
fn a_swap_does_not_wait_forever() {
    let _one = serial();
    let w = world(&[Feature::Script, Feature::Vision]);
    let seen = Arc::new(Launches::default());
    let mut cfg = config(&w.layout, &["ok"], &seen);
    cfg.swap_wait = Duration::from_millis(300);
    let sup = RuntimeSupervisor::new(cfg);
    let stuck = sup.endpoint(Role::Script).unwrap();
    let t = Instant::now();
    let ep = sup.endpoint(Role::Vision).unwrap();
    // Well under the request's own limit (more than a minute).
    assert!(t.elapsed() < Duration::from_secs(30));
    assert!(ask(&ep).is_ok());
    assert!(ask(&stuck).is_err(), "the old server is gone");
}

/// A pause waiting for a running request (#17): "unload now" cuts the wait short and
/// the server ends, instead of waiting out `swap_wait`.
#[test]
fn unload_now_does_not_wait_for_a_pause_waiting_for_requests() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let mut cfg = config(&w.layout, &["ok"], &seen);
    cfg.swap_wait = Duration::from_secs(20);
    let sup = RuntimeSupervisor::new(cfg);
    let busy = sup.endpoint(Role::Script).unwrap();
    let first = pid_of(&sup);
    let s = sup.clone();
    let pauser = std::thread::spawn(move || s.pause(Duration::from_secs(30)).map(drop));
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        !pauser.is_finished(),
        "the pause waits for the running request"
    );
    let t = Instant::now();
    sup.stop_all();
    assert!(eventually(5, || gone(first)), "unload ends the server");
    assert_eq!(pauser.join().unwrap(), Ok(()));
    assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
    assert!(ask(&busy).is_err(), "the server is gone");
    drop(busy);
    sup.shutdown();
}

/// Closing the app while a pause waits for a running request (#17) does not wait out
/// `swap_wait` either.
#[test]
fn closing_does_not_wait_for_a_pause_waiting_for_requests() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let mut cfg = config(&w.layout, &["ok"], &seen);
    cfg.swap_wait = Duration::from_secs(20);
    let sup = RuntimeSupervisor::new(cfg);
    let busy = sup.endpoint(Role::Script).unwrap();
    let first = pid_of(&sup);
    let s = sup.clone();
    let pauser = std::thread::spawn(move || s.pause(Duration::from_secs(30)).map(drop));
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        !pauser.is_finished(),
        "the pause waits for the running request"
    );
    let t = Instant::now();
    sup.shutdown();
    assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
    assert!(gone(first));
    assert!(pauser.join().unwrap().is_ok());
    drop(busy);
}

/// A swap to another role waiting for a running request: "unload now" ends it at once.
#[test]
fn unload_now_does_not_wait_for_a_swap_waiting_for_requests() {
    let _one = serial();
    let w = world(&[Feature::Script, Feature::Vision]);
    let seen = Arc::new(Launches::default());
    let mut cfg = config(&w.layout, &["ok"], &seen);
    cfg.swap_wait = Duration::from_secs(20);
    let sup = RuntimeSupervisor::new(cfg);
    let busy = sup.endpoint(Role::Script).unwrap();
    let first = pid_of(&sup);
    let s = sup.clone();
    let other = std::thread::spawn(move || s.endpoint(Role::Vision).map(drop));
    std::thread::sleep(Duration::from_millis(500));
    assert!(!gone(first), "the swap waits for the running request");
    let t = Instant::now();
    sup.stop_all();
    assert!(eventually(5, || gone(first)), "unload ends the server");
    assert!(t.elapsed() < Duration::from_secs(10), "{:?}", t.elapsed());
    let _ = other.join().unwrap();
    drop(busy);
    sup.shutdown();
}

#[test]
fn a_crashed_server_is_started_again() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["die:3000", "ok"], &seen));
    let first = {
        let ep = sup.endpoint(Role::Script).unwrap();
        ask(&ep).unwrap();
        pid_of(&sup)
    };
    assert!(eventually(15, || seen.count() == 2
        && sup.status().state == RuntimeState::Ready(Role::Script)));
    assert_ne!(pid_of(&sup), first);
    let ep = sup.endpoint(Role::Script).unwrap();
    assert!(ask(&ep).is_ok());
    assert!(sup
        .status()
        .log_tail
        .iter()
        .any(|l| l.contains("the server exited")));
}

#[test]
fn a_server_that_stops_answering_is_replaced() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["mute:3000", "ok"], &seen));
    drop(sup.endpoint(Role::Script).unwrap());
    let first = pid_of(&sup);
    assert!(eventually(15, || sup
        .status()
        .log_tail
        .iter()
        .any(|l| l.contains("stopped answering /health"))));
    assert!(eventually(15, || seen.count() == 2
        && sup.status().state == RuntimeState::Ready(Role::Script)));
    assert!(gone(first), "the silent server is ended");
    let ep = sup.endpoint(Role::Script).unwrap();
    let pid = pid_of(&sup);
    assert_ne!(pid, first);
    assert_eq!(ask(&ep).unwrap(), format!("OK from script pid {pid}"));
    drop(ep);
    sup.shutdown();
}

#[test]
fn repeated_failures_stop_until_retry() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["exit"], &seen));
    for _ in 0..2 {
        assert!(matches!(
            sup.endpoint(Role::Script),
            Err(RuntimeError::Start(Role::Script, _))
        ));
    }
    assert!(matches!(
        sup.endpoint(Role::Script),
        Err(RuntimeError::Failed(Role::Script, _))
    ));
    assert_eq!(sup.status().state, RuntimeState::Failed(Role::Script));
    assert!(matches!(
        sup.endpoint(Role::Script),
        Err(RuntimeError::Failed(Role::Script, _))
    ));
    assert_eq!(seen.count(), 3, "nothing is tried while failed");
    assert!(sup
        .status()
        .log_tail
        .iter()
        .any(|l| l.contains("failed to load model")));
    sup.retry(Role::Script);
    assert!(eventually(5, || sup.status().state == RuntimeState::Stopped));
    // Retry starts the count again: one more failure is not "failed" yet.
    let got = sup.endpoint(Role::Script).err();
    assert!(
        matches!(got, Some(RuntimeError::Start(Role::Script, _))),
        "{got:?}"
    );
    assert_eq!(sup.status().state, RuntimeState::Stopped);
    assert_eq!(seen.count(), 4);
}

#[test]
fn crashes_after_ready_count_toward_failed() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["die:1000"], &seen));
    let _ = sup.endpoint(Role::Script);
    let failed = eventually(60, || {
        sup.status().state == RuntimeState::Failed(Role::Script)
    });
    assert!(failed, "{:#?}", sup.status());
    assert_eq!(seen.count(), 3);
    assert_eq!(sup.status().pid, None);
    // The lock is given back once it gave up.
    assert!(!RuntimeLock::held_in_process(&w.layout));
}

#[test]
fn a_taken_port_is_tried_again_with_another() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["taken", "ok"], &seen));
    let ep = sup.endpoint(Role::Script).unwrap();
    assert!(ask(&ep).is_ok());
    assert_eq!(seen.count(), 2);
    let args = seen.args.lock().unwrap();
    let port = |a: &Vec<String>| a[a.iter().position(|x| x == "--port").unwrap() + 1].clone();
    assert_ne!(port(&args[0]), port(&args[1]));
}

/// The bind error is the last of many lines: all output is read before deciding.
#[test]
fn a_bind_error_after_much_output_is_still_a_taken_port() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["taken:100", "ok"], &seen));
    let ep = sup.endpoint(Role::Script).unwrap();
    assert!(ask(&ep).is_ok());
    assert_eq!(seen.count(), 2);
}

#[test]
fn an_earlier_bind_error_does_not_make_a_later_failure_a_taken_port() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["taken", "exit"], &seen));
    let got = sup.endpoint(Role::Script).err();
    assert!(
        matches!(got, Some(RuntimeError::Start(Role::Script, _))),
        "{got:?}"
    );
    assert_eq!(
        seen.count(),
        2,
        "the load error is not retried on a third port"
    );
}

#[test]
fn a_server_without_our_alias_is_not_used() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["wrongalias"], &seen));
    let got = sup.endpoint(Role::Script).err();
    assert!(
        matches!(got, Some(RuntimeError::Start(Role::Script, _))),
        "{got:?}"
    );
    assert_eq!(seen.count(), 3, "three ports tried");
    assert_eq!(sup.status().pid, None);
}

#[test]
fn a_server_dying_before_the_alias_check_is_a_failed_start() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["dieonmodels"], &seen));
    let got = sup.endpoint(Role::Script).err();
    assert!(
        matches!(&got, Some(RuntimeError::Start(Role::Script, why)) if why.contains("exited")),
        "{got:?}"
    );
    assert_eq!(seen.count(), 1, "not retried on another port");
}

/// Loads that hang until `load_timeout` still add up to Failed, even when each takes
/// longer than `failure_window`: the window stretches to `max_failures` loads.
#[test]
fn hung_loads_longer_than_the_failure_window_still_fail_for_good() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let mut cfg = config(&w.layout, &["hang"], &seen);
    cfg.load_timeout = Duration::from_millis(400);
    cfg.failure_window = Duration::from_millis(100);
    let sup = RuntimeSupervisor::new(cfg);
    for _ in 0..2 {
        match sup.endpoint(Role::Script) {
            Err(RuntimeError::Start(_, why)) => assert!(why.contains("did not load"), "{why}"),
            other => panic!("{:?}", other.err()),
        }
    }
    match sup.endpoint(Role::Script) {
        Err(RuntimeError::Failed(Role::Script, _)) => {}
        other => panic!("{:?}", other.err()),
    }
    assert_eq!(sup.status().state, RuntimeState::Failed(Role::Script));
    assert_eq!(seen.count(), 3);
    sup.shutdown();
}

/// A chat never hangs while the model loads: `endpoint_within` says "preparing" after
/// its short wait, the load goes on (no second launch), and once loaded the same call
/// gets the server at once.
#[test]
fn a_request_during_the_load_is_told_the_model_is_preparing() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["slow:2500"], &seen));
    let t = Instant::now();
    match sup.endpoint_within(Role::Script, Duration::from_millis(300)) {
        Err(RuntimeError::Preparing(Role::Script)) => {}
        other => panic!("{:?}", other.err()),
    }
    assert!(
        t.elapsed() < Duration::from_millis(1500),
        "{:?}",
        t.elapsed()
    );
    assert_eq!(sup.status().state, RuntimeState::Starting(Role::Script));
    assert!(RuntimeError::Preparing(Role::Script)
        .message(ai_file_manager::config::Language::Korean)
        .contains("모델 준비 중"));
    let ep = sup
        .endpoint_within(Role::Script, Duration::from_secs(20))
        .unwrap();
    assert!(ask(&ep).is_ok());
    drop(ep);
    let t = Instant::now();
    let ep = sup.endpoint_within(Role::Script, Duration::ZERO).unwrap();
    assert!(
        t.elapsed() < Duration::from_millis(500),
        "{:?}",
        t.elapsed()
    );
    drop(ep);
    assert_eq!(seen.count(), 1);
    sup.shutdown();
}

#[test]
fn a_slow_model_load_is_waited_for_and_a_hung_one_given_up() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let mut cfg = config(&w.layout, &["slow:700", "hang"], &seen);
    cfg.load_timeout = Duration::from_millis(2500);
    let sup = RuntimeSupervisor::new(cfg);
    let ep = sup.endpoint(Role::Script).unwrap();
    assert!(ask(&ep).is_ok());
    drop(ep);
    assert!(sup.stop_all_and_wait(Duration::from_secs(5)));
    let t = Instant::now();
    match sup.endpoint(Role::Script) {
        Err(RuntimeError::Start(_, why)) => assert!(why.contains("did not load"), "{why}"),
        other => panic!("{:?}", other.err()),
    }
    // Given up after its load limit, well before the request's own limit (47 s).
    assert!(t.elapsed() < Duration::from_secs(25));
    assert_eq!(sup.status().pid, None);
}

#[test]
fn an_idle_server_is_ended_and_the_lock_given_back() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let mut cfg = config(&w.layout, &["ok"], &seen);
    cfg.stop_idle = Duration::from_millis(400);
    let sup = RuntimeSupervisor::new(cfg);
    let ep = sup.endpoint(Role::Script).unwrap();
    let pid = pid_of(&sup);
    std::thread::sleep(Duration::from_millis(800));
    assert!(!gone(pid), "not while a request holds it");
    drop(ep);
    assert!(eventually(5, || sup.status().state == RuntimeState::Stopped));
    assert!(gone(pid));
    // Ended while the lock was still held, so its record is cleared.
    assert!(child::read_records(&w.layout).is_empty());
    assert!(!RuntimeLock::held_in_process(&w.layout));
    // The next request starts it again.
    assert!(sup.endpoint(Role::Script).is_ok());
    assert_eq!(seen.count(), 2);
}

/// The tick that ends an idle server does not ask it for `/health` first: a failed
/// answer would count as a crash and restart a server nobody uses.
#[test]
fn an_idle_stop_does_not_check_health_first() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let mut cfg = config(&w.layout, &["ok"], &seen);
    let log = w.layout.root.join("health.log");
    let inner = cfg.launcher.clone();
    let l = log.clone();
    cfg.launcher = Arc::new(move |launch, args| {
        let mut cmd = inner(launch, args);
        cmd.env(fake::HEALTH_LOG_ENV, &l);
        cmd
    });
    cfg.health_every = Duration::ZERO;
    cfg.stop_idle = Duration::from_millis(300);
    let count = {
        let l = log.clone();
        move || fs::read_to_string(&l).map_or(0, |t| t.lines().count())
    };
    let at_tick = Arc::new(AtomicUsize::new(0));
    let checked_on_stop = Arc::new(AtomicBool::new(false));
    let (t, c) = (at_tick.clone(), checked_on_stop.clone());
    let n = count.clone();
    cfg.test_hook = Some(Arc::new(move |at| match at {
        Hook::Tick => t.store(n(), Ordering::SeqCst),
        Hook::IdleStop => c.store(n() != t.load(Ordering::SeqCst), Ordering::SeqCst),
        _ => {}
    }));
    let sup = RuntimeSupervisor::new(cfg);
    drop(sup.endpoint(Role::Script).unwrap());
    assert!(eventually(5, || sup.status().state == RuntimeState::Stopped));
    assert!(count() > 0, "health was checked before it was idle");
    assert!(!checked_on_stop.load(Ordering::SeqCst));
    assert_eq!(seen.count(), 1);
}

/// A server that misses one or two health checks is kept; only three in a row replace it.
#[test]
fn a_short_health_gap_is_not_a_crash() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["blip:300:300"], &seen));
    let pid = {
        let _ep = sup.endpoint(Role::Script).unwrap();
        pid_of(&sup)
    };
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(seen.count(), 1);
    assert_eq!(sup.status().pid, Some(pid));
    assert_eq!(sup.status().state, RuntimeState::Ready(Role::Script));
}

/// The first restart waits the first backoff step, not a later one.
#[test]
fn the_first_restart_uses_the_first_backoff_step() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let mut cfg = config(&w.layout, &["die:3000", "ok"], &seen);
    cfg.restart_backoff = vec![Duration::from_millis(50), Duration::from_secs(20)];
    let sup = RuntimeSupervisor::new(cfg);
    drop(sup.endpoint(Role::Script).unwrap());
    assert!(eventually(10, || matches!(
        sup.status().state,
        RuntimeState::Restarting(_)
    )));
    let t = Instant::now();
    assert!(eventually(10, || seen.count() == 2));
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
}

/// Failures older than the window no longer count toward giving up.
#[test]
fn old_failures_do_not_count() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let mut cfg = config(&w.layout, &["exit"], &seen);
    cfg.failure_window = Duration::from_millis(400);
    cfg.max_failures = 2;
    // Failed starts count over at least 2 × (load_timeout + grace + backoff) = 600 ms.
    cfg.load_timeout = Duration::from_millis(100);
    cfg.grace = Duration::from_millis(100);
    let sup = RuntimeSupervisor::new(cfg);
    assert!(matches!(
        sup.endpoint(Role::Script),
        Err(RuntimeError::Start(..))
    ));
    std::thread::sleep(Duration::from_millis(800));
    assert!(matches!(
        sup.endpoint(Role::Script),
        Err(RuntimeError::Start(..))
    ));
    // Two within the window: given up.
    assert!(matches!(
        sup.endpoint(Role::Script),
        Err(RuntimeError::Failed(..))
    ));
}

/// While a swap waits for running requests, a new request for the old role waits too
/// instead of getting the server that is about to go.
#[test]
fn requests_wait_while_a_swap_waits() {
    let _one = serial();
    let w = world(&[Feature::Script, Feature::Vision]);
    let seen = Arc::new(Launches::default());
    let sup = Arc::new(RuntimeSupervisor::new(config(&w.layout, &["ok"], &seen)));
    let held = sup.endpoint(Role::Script).unwrap();
    let s = sup.clone();
    let vision = std::thread::spawn(move || s.endpoint(Role::Vision).map(|_| ()));
    assert!(eventually(10, || sup.status().swapping));
    let s = sup.clone();
    let got = Arc::new(AtomicBool::new(false));
    let g = got.clone();
    let script = std::thread::spawn(move || {
        let ep = s.endpoint(Role::Script);
        g.store(true, Ordering::SeqCst);
        ep.map(|_| ())
    });
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        !got.load(Ordering::SeqCst),
        "got the server being swapped out"
    );
    drop(held);
    assert_eq!(vision.join().unwrap(), Ok(()));
    assert_eq!(script.join().unwrap(), Ok(()));
}

/// A request that comes after an idle stop was decided, but before the server is ended,
/// waits for a new server instead of getting the one about to go.
#[test]
fn a_request_during_an_idle_stop_gets_a_working_server() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let decided = Arc::new(AtomicBool::new(false));
    let mut cfg = config(&w.layout, &["ok"], &seen);
    cfg.stop_idle = Duration::from_millis(300);
    let d = decided.clone();
    cfg.test_hook = Some(Arc::new(move |at| {
        if at == Hook::IdleStop && !d.swap(true, Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(500));
        }
    }));
    let sup = RuntimeSupervisor::new(cfg);
    drop(sup.endpoint(Role::Script).unwrap());
    let first = pid_of(&sup);
    assert!(eventually(10, || decided.load(Ordering::SeqCst)));
    let ep = sup.endpoint(Role::Script).unwrap();
    // Past the stop of the first server.
    std::thread::sleep(Duration::from_millis(700));
    assert!(gone(first));
    let pid = pid_of(&sup);
    assert_ne!(pid, first);
    assert_eq!(ask(&ep).unwrap(), format!("OK from script pid {pid}"));
    assert_eq!(seen.count(), 2);
}

/// A panic on the supervisor thread ends its server, clears its record, gives the lock
/// back and fails requests at once, also one already waiting; "retry" brings it back,
/// even after a stop was asked for while the thread was gone.
#[test]
fn a_panic_in_the_supervisor_ends_its_server() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let fail_at: Arc<Mutex<Option<Hook>>> = Arc::new(Mutex::new(None));
    let mut cfg = config(&w.layout, &["ok"], &seen);
    let f = fail_at.clone();
    cfg.test_hook = Some(Arc::new(move |at| {
        let mut f = f.lock().unwrap();
        if *f == Some(at) {
            *f = None;
            drop(f);
            // Long enough for a waiting request to be waiting again.
            std::thread::sleep(Duration::from_millis(200));
            panic!("test panic in the supervisor at {at:?}");
        }
    }));
    let sup = RuntimeSupervisor::new(cfg);
    let pid = {
        let _ep = sup.endpoint(Role::Script).unwrap();
        pid_of(&sup)
    };
    *fail_at.lock().unwrap() = Some(Hook::Tick);
    assert!(eventually(5, || sup.status().state
        == RuntimeState::Failed(Role::Script)));
    assert!(eventually(5, || gone(pid)), "server ended");
    // Ended and collected, not left as a zombie.
    #[cfg(target_os = "linux")]
    assert!(
        eventually(5, || !Path::new(&format!("/proc/{pid}")).exists()),
        "server {pid} not collected"
    );
    assert_eq!(sup.status().pid, None);
    assert!(child::read_records(&w.layout).is_empty());
    assert!(!RuntimeLock::held_in_process(&w.layout));
    let t = Instant::now();
    assert!(matches!(
        sup.endpoint(Role::Script),
        Err(RuntimeError::Internal(_))
    ));
    assert!(t.elapsed() < Duration::from_secs(1), "failed at once");
    // Nothing left to stop; the stop must not cancel the start after "retry".
    assert!(sup.stop_all_and_wait(Duration::from_secs(1)));
    sup.retry(Role::Script);
    let ep = sup.endpoint(Role::Script).unwrap();
    assert_eq!(
        ask(&ep).unwrap(),
        format!("OK from script pid {}", pid_of(&sup))
    );
    drop(ep);

    // A request waiting for a start is woken by the panic.
    assert!(sup.stop_all_and_wait(Duration::from_secs(5)));
    *fail_at.lock().unwrap() = Some(Hook::Start);
    let t = Instant::now();
    assert!(matches!(
        sup.endpoint(Role::Script),
        Err(RuntimeError::Internal(_))
    ));
    assert!(t.elapsed() < Duration::from_secs(2), "woken at once");
    assert_eq!(sup.status().state, RuntimeState::Failed(Role::Script));
    // Stopping waits for nothing, and a change of files goes ahead.
    assert!(sup.stop_all_and_wait(Duration::from_secs(1)));
    assert!(sup.pause(Duration::from_secs(1)).is_ok());
}

#[test]
fn unload_all_now_ends_the_server() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["ok"], &seen));
    let pid = {
        let _ep = sup.endpoint(Role::Script).unwrap();
        pid_of(&sup)
    };
    assert!(sup.stop_all_and_wait(Duration::from_secs(5)));
    assert!(gone(pid));
    assert_eq!(sup.status().state, RuntimeState::Stopped);
    assert!(!RuntimeLock::held_in_process(&w.layout));
}

#[test]
fn a_failed_check_after_an_update_rolls_back() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let mut state = InstalledState::load(&w.layout).unwrap();
    let new = set(&w.layout, &[("LFM3-1.7B-QAD-Q4_0.gguf", b"lfm3-new")]);
    state.set_current(Feature::Script, new);
    state.save(&w.layout).unwrap();
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["badchat", "ok"], &seen));
    let ep = sup.endpoint(Role::Script).unwrap();
    assert!(ask(&ep).is_ok());
    assert_eq!(seen.count(), 2);
    let args = seen.args.lock().unwrap().clone();
    assert_eq!(
        args[0][1],
        w.layout.blob(&sha(b"lfm3-new")).display().to_string()
    );
    assert_eq!(
        args[1][1],
        w.layout.blob(&sha(b"lfm3")).display().to_string()
    );
    assert_eq!(
        sup.take_notice(),
        Some(Notice::UpdateRolledBack(Feature::Script))
    );
    let after = InstalledState::load(&w.layout).unwrap();
    assert_eq!(
        after.record(Feature::Script).unwrap().current.blobs[0].sha256,
        sha(b"lfm3")
    );
    drop(ep);
    // The restored version is not checked: it is not an update any more.
    assert!(sup.stop_all_and_wait(Duration::from_secs(5)));
    assert!(sup.endpoint(Role::Script).is_ok());
    assert_eq!(seen.count(), 3);
}

#[test]
fn a_not_supported_chat_error_still_rolls_script_and_vision_back() {
    let _one = serial();
    for (role, feature, files) in [
        (
            Role::Script,
            Feature::Script,
            vec![("LFM3-1.7B-QAD-Q4_0.gguf", &b"lfm3-new"[..])],
        ),
        (
            Role::Vision,
            Feature::Vision,
            vec![
                ("LFM3-VL-2B-QAD-Q4_0.gguf", &b"vl-new"[..]),
                ("mmproj-LFM3-VL-2B-F16.gguf", &b"proj-new"[..]),
            ],
        ),
    ] {
        let w = world(&[feature]);
        let mut state = InstalledState::load(&w.layout).unwrap();
        state.set_current(feature, set(&w.layout, &files));
        state.save(&w.layout).unwrap();
        let seen = Arc::new(Launches::default());
        let sup = RuntimeSupervisor::new(config(&w.layout, &["notsupported", "ok"], &seen));
        let ep = sup.endpoint(role).unwrap();
        assert_eq!(seen.count(), 2, "{role:?} was not restarted");
        assert_eq!(
            sup.take_notice(),
            Some(Notice::UpdateRolledBack(feature)),
            "{role:?}"
        );
        drop(ep);
        assert!(sup.stop_all_and_wait(Duration::from_secs(5)));
    }
}

#[test]
fn a_passed_check_after_an_update_keeps_it() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let mut state = InstalledState::load(&w.layout).unwrap();
    let new = set(&w.layout, &[("LFM3-1.7B-QAD-Q4_0.gguf", b"lfm3-new")]);
    state.set_current(Feature::Script, new);
    state.save(&w.layout).unwrap();
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["ok"], &seen));
    assert!(sup.endpoint(Role::Script).is_ok());
    assert_eq!(seen.count(), 1);
    assert_eq!(sup.take_notice(), None);
    let after = InstalledState::load(&w.layout).unwrap();
    assert_eq!(
        after.record(Feature::Script).unwrap().current.blobs[0].sha256,
        sha(b"lfm3-new")
    );
    // The check runs once per update, not on every start.
    assert!(sup.stop_all_and_wait(Duration::from_secs(10)));
    assert!(sup.endpoint(Role::Script).is_ok());
    assert_eq!(seen.count(), 2);
    // Nor on the next app launch, while the previous version is still kept.
    assert!(sup.stop_all_and_wait(Duration::from_secs(10)));
    drop(sup);
    let sup = RuntimeSupervisor::new(config(&w.layout, &["ok"], &seen));
    assert!(sup.endpoint(Role::Script).is_ok());
    assert_eq!(seen.count(), 3);
    let log = fs::read_to_string(w.layout.runtime_log()).unwrap();
    assert_eq!(log.matches("works after the update").count(), 1, "{log}");
    assert_eq!(
        log.matches("checking script after the update").count(),
        1,
        "{log}"
    );
}

fn updated_world() -> World {
    let w = world(&[Feature::Script]);
    let mut state = InstalledState::load(&w.layout).unwrap();
    let new = set(&w.layout, &[("LFM3-1.7B-QAD-Q4_0.gguf", b"lfm3-new")]);
    state.set_current(Feature::Script, new);
    state.save(&w.layout).unwrap();
    w
}

fn current_sha(layout: &Layout) -> String {
    let state = InstalledState::load(layout).unwrap();
    state.record(Feature::Script).unwrap().current.blobs[0]
        .sha256
        .clone()
}

/// When the previous version cannot be restored, the version that failed is not started
/// again until "retry", which checks it again.
#[test]
fn a_failed_check_that_cannot_roll_back_leaves_the_role_failed() {
    let _one = serial();
    let w = updated_world();
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["badchat", "badchat", "ok"], &seen));
    let install = InstallLock::try_acquire(&w.layout).unwrap();
    assert!(matches!(
        sup.endpoint(Role::Script),
        Err(RuntimeError::Failed(Role::Script, _))
    ));
    assert_eq!(sup.status().state, RuntimeState::Failed(Role::Script));
    assert!(matches!(
        sup.take_notice(),
        Some(Notice::UpdateCheckFailed(Feature::Script, _))
    ));
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(seen.count(), 1);
    // Asking again does not start the failed version either.
    assert!(matches!(
        sup.endpoint(Role::Script),
        Err(RuntimeError::Failed(Role::Script, _))
    ));
    assert_eq!(seen.count(), 1);
    assert_eq!(sup.status().pid, None);
    assert_eq!(current_sha(&w.layout), sha(b"lfm3-new"));
    drop(install);
    sup.retry(Role::Script);
    assert!(eventually(5, || sup.status().state == RuntimeState::Stopped));
    let ep = sup.endpoint(Role::Script).unwrap();
    assert!(ask(&ep).is_ok());
    assert_eq!(seen.count(), 3);
    assert_eq!(
        sup.take_notice(),
        Some(Notice::UpdateRolledBack(Feature::Script))
    );
    assert_eq!(current_sha(&w.layout), sha(b"lfm3"));
}

/// A check that gets no answer while the server shows no sign of work (no `/health`
/// answer, no output) is stuck: the update is rolled back.
#[test]
fn a_stuck_check_rolls_back() {
    let _one = serial();
    let w = updated_world();
    let seen = Arc::new(Launches::default());
    let mut cfg = config(&w.layout, &["freeze", "ok"], &seen);
    // Five health rounds without an answer.
    cfg.check_timeout = Duration::from_millis(1000);
    let sup = RuntimeSupervisor::new(cfg);
    let t = Instant::now();
    let ep = sup.endpoint(Role::Script).unwrap();
    assert!(t.elapsed() < Duration::from_secs(60), "{:?}", t.elapsed());
    assert!(ask(&ep).is_ok());
    assert_eq!(seen.count(), 2);
    assert_eq!(
        sup.take_notice(),
        Some(Notice::UpdateRolledBack(Feature::Script))
    );
    assert_eq!(current_sha(&w.layout), sha(b"lfm3"));
}

/// A check that gets no answer while the server is working (it answers `/health`) is
/// not stuck: past `check_timeout` the new version is kept as "still preparing",
/// not rolled back, and checked again at its next start.
#[test]
fn a_slow_first_answer_after_an_update_is_still_preparing() {
    let _one = serial();
    let w = updated_world();
    let seen = Arc::new(Launches::default());
    let mut cfg = config(&w.layout, &["slowchat:6000"], &seen);
    // Several health answers (every 200 ms) fit in the check's time, so one slow
    // answer on a busy machine is not taken for a stuck server.
    cfg.check_timeout = Duration::from_millis(2500);
    let sup = RuntimeSupervisor::new(cfg);
    let t = Instant::now();
    let ep = sup.endpoint(Role::Script).unwrap();
    assert!(
        (Duration::from_millis(2400)..Duration::from_millis(5800)).contains(&t.elapsed()),
        "{:?}",
        t.elapsed()
    );
    assert_eq!(
        sup.take_notice(),
        Some(Notice::UpdateStillPreparing(Feature::Script))
    );
    assert_eq!(seen.count(), 1);
    assert_eq!(current_sha(&w.layout), sha(b"lfm3-new"));
    assert!(!w.layout.update_checks_file().exists());
    drop(ep);
    assert!(sup.stop_all_and_wait(Duration::from_secs(5)));
    let _ = sup.endpoint(Role::Script).unwrap();
    let log = fs::read_to_string(w.layout.runtime_log()).unwrap();
    assert_eq!(
        log.matches("checking script after the update").count(),
        2,
        "{log}"
    );
}

/// A check whose answer trickles in, a byte at a time within each read's time limit,
/// still ends after `check_timeout` (#16): the server is kept as "still preparing"
/// (it answers `/health`), and the request does not hold it.
#[test]
fn a_trickling_check_answer_does_not_outlast_check_timeout() {
    let _one = serial();
    let w = updated_world();
    let seen = Arc::new(Launches::default());
    let mut cfg = config(&w.layout, &["tricklechat:300"], &seen);
    cfg.check_timeout = Duration::from_millis(2500);
    let sup = RuntimeSupervisor::new(cfg);
    let s = sup.clone();
    let t = Instant::now();
    let asker = std::thread::spawn(move || s.endpoint(Role::Script).map(drop));
    assert!(
        eventually(15, || asker.is_finished()),
        "still checking after {:?}",
        t.elapsed()
    );
    assert_eq!(asker.join().unwrap(), Ok(()));
    assert_eq!(
        sup.take_notice(),
        Some(Notice::UpdateStillPreparing(Feature::Script))
    );
    assert_eq!(current_sha(&w.layout), sha(b"lfm3-new"));
    assert!(!w.layout.update_checks_file().exists());
    sup.shutdown();
}

/// "Unload all now" during the check does not wait for the check to end, the request
/// waiting for it ends as unloaded, closing then is quick, and an unfinished check is
/// not recorded as passed.
#[test]
fn closing_during_a_check_does_not_wait_for_it() {
    let _one = serial();
    let w = updated_world();
    let seen = Arc::new(Launches::default());
    let sup = Arc::new(RuntimeSupervisor::new(config(
        &w.layout,
        &["slowchat:8000"],
        &seen,
    )));
    let s = sup.clone();
    let asker = std::thread::spawn(move || s.endpoint(Role::Script).map(|_| ()));
    let log = w.layout.runtime_log();
    assert!(eventually(20, || fs::read_to_string(&log)
        .is_ok_and(|l| l.contains("checking script after the update"))));
    let pid = pid_of(&sup);
    let t = Instant::now();
    assert!(sup.stop_all_and_wait(Duration::from_secs(4)));
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    assert!(gone(pid));
    // The user unloaded: the request is not told the app closed.
    assert_eq!(
        asker.join().unwrap(),
        Err(RuntimeError::Unloaded(Role::Script))
    );
    let t = Instant::now();
    sup.shutdown();
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    assert!(!w.layout.update_checks_file().exists());
    assert_eq!(current_sha(&w.layout), sha(b"lfm3-new"));
}

/// Re-runs this binary as a second app process; it does what `AIFM_HOLDER` says.
fn run_holder(action: &str, root: &Path) -> KillOnDrop {
    KillOnDrop(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "holder_process",
                "--exact",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("AIFM_HOLDER", action)
            .env("AIFM_HOLDER_ROOT", root)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    )
}

fn read_until(child: &mut std::process::Child, prefix: &str) -> String {
    use std::io::BufRead;
    let out = child.stdout.as_mut().unwrap();
    let mut lines = std::io::BufReader::new(out).lines();
    for line in lines.by_ref() {
        let line = line.unwrap();
        if let Some((_, rest)) = line.split_once(prefix) {
            return rest.trim().to_string();
        }
    }
    panic!("the holder ended without {prefix}");
}

/// Not a test on its own: the second app process in the tests below.
#[test]
fn holder_process() {
    let (Ok(action), Ok(root)) = (
        std::env::var("AIFM_HOLDER"),
        std::env::var("AIFM_HOLDER_ROOT"),
    ) else {
        return;
    };
    let layout = Layout::new(PathBuf::from(root));
    let go = layout.root.join("go");
    let wait_go = || {
        while !go.exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    match action.as_str() {
        // Another app process holding the runtime lock until "go".
        "lock" => {
            let held = RuntimeLock::try_acquire(&layout).unwrap();
            println!("LOCKED {}", held.owner().pid);
            std::io::Write::flush(&mut std::io::stdout()).unwrap();
            wait_go();
        }
        // Another app process running the local AI until "go", or until it is killed.
        "serve" => {
            let seen = Arc::new(Launches::default());
            let sup = RuntimeSupervisor::new(config(&layout, &["ok"], &seen));
            let ep = sup.endpoint(Role::Script).unwrap();
            println!("SERVER-PID {}", pid_of(&sup));
            std::io::Write::flush(&mut std::io::stdout()).unwrap();
            wait_go();
            drop(ep);
            sup.shutdown();
        }
        // Ends servers left by a crashed run where pidfd_open is blocked (EPERM), as a
        // seccomp filter of some container runtimes does.
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        "clean_eperm" => {
            block_pidfd_open();
            // SAFETY: plain syscall; the filter answers it with EPERM.
            let rc = unsafe { libc::syscall(libc::SYS_pidfd_open, std::process::id(), 0) };
            let errno = std::io::Error::last_os_error().raw_os_error();
            assert_eq!((rc, errno), (-1, Some(libc::EPERM)), "filter not in place");
            let held = RuntimeLock::try_acquire(&layout).unwrap();
            println!("ENDED {:?}", child::clean_stale(&layout, &held));
            std::io::Write::flush(&mut std::io::stdout()).unwrap();
        }
        other => panic!("unknown holder action {other}"),
    }
}

/// Makes `pidfd_open` fail with EPERM on this thread (a seccomp filter).
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn block_pidfd_open() {
    use libc::{sock_filter, sock_fprog};
    let op = |code: u32, k: u32, jt: u8, jf: u8| sock_filter {
        code: code as u16,
        jt,
        jf,
        k,
    };
    // AUDIT_ARCH_X86_64. Syscall numbers mean something else for other ABIs (x32 or
    // i386 calls from this process), so those are let through unchanged.
    const ARCH_X86_64: u32 = 0xc000_003e;
    let filter = [
        // seccomp_data.arch, then the syscall number (the first field).
        op(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, 4, 0, 0),
        op(
            libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K,
            ARCH_X86_64,
            1,
            0,
        ),
        op(libc::BPF_RET | libc::BPF_K, libc::SECCOMP_RET_ALLOW, 0, 0),
        op(libc::BPF_LD | libc::BPF_W | libc::BPF_ABS, 0, 0, 0),
        op(
            libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K,
            libc::SYS_pidfd_open as u32,
            0,
            1,
        ),
        op(
            libc::BPF_RET | libc::BPF_K,
            libc::SECCOMP_RET_ERRNO | libc::EPERM as u32,
            0,
            0,
        ),
        op(libc::BPF_RET | libc::BPF_K, libc::SECCOMP_RET_ALLOW, 0, 0),
    ];
    let prog = sock_fprog {
        len: filter.len() as u16,
        filter: filter.as_ptr() as *mut sock_filter,
    };
    // SAFETY: plain prctl calls; `prog` and `filter` outlive them.
    unsafe {
        assert_eq!(libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0), 0);
        assert_eq!(
            libc::prctl(
                libc::PR_SET_SECCOMP,
                libc::SECCOMP_MODE_FILTER,
                &prog as *const sock_fprog
            ),
            0,
            "{}",
            std::io::Error::last_os_error()
        );
    }
}

/// Where pidfd_open is blocked (EPERM from a seccomp filter), a server left by a
/// crashed run is still ended, by the checked kill used on old kernels.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[test]
fn a_left_server_is_ended_where_pidfd_open_is_blocked() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let me = std::env::current_exe().unwrap();
    let mut left = KillOnDrop(
        Command::new(&me)
            .args(["fake_server", "--exact", "--nocapture", "--test-threads=1"])
            .env(
                fake::ARGS_ENV,
                serde_json::to_string(&["--port", "0", "--alias", "script"]).unwrap(),
            )
            .env(fake::MODE_ENV, "ok")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    assert!(eventually(5, || child::process_start_id(left.id()).is_some()));
    {
        let lock = RuntimeLock::try_acquire(&w.layout).unwrap();
        let rec = PidRecord::new(left.id(), &me);
        assert!(rec.start_id.is_some());
        child::write_records(&w.layout, &[rec], &lock).unwrap();
    }
    let mut cleaner = run_holder("clean_eperm", &w.layout.root);
    let ended = read_until(&mut cleaner, "ENDED");
    assert!(cleaner.wait().unwrap().success());
    assert_eq!(ended, format!("[{}]", left.id()));
    assert!(eventually(5, || left.try_wait().unwrap().is_some()));
    assert!(child::read_records(&w.layout).is_empty());
}

#[test]
fn a_second_process_does_not_start_another_server() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let mut holder = run_holder("serve", &w.layout.root);
    let theirs: u32 = read_until(&mut holder, "SERVER-PID").parse().unwrap();
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["ok"], &seen));
    let busy = sup.endpoint(Role::Script).err();
    assert_eq!(busy, Some(RuntimeError::Busy(Some(holder.id()))));
    assert!(busy
        .unwrap()
        .message(ai_file_manager::config::Language::Korean)
        .contains(&format!("pid {}", holder.id())));
    assert_eq!(seen.count(), 0);
    assert!(!gone(theirs), "their server is left alone");
    fs::write(w.layout.root.join("go"), b"").unwrap();
    assert!(holder.wait().unwrap().success());
    assert!(gone(theirs));
    // Once they are done, this process may run it.
    assert!(sup.endpoint(Role::Script).is_ok());
}

/// The holder is killed (`SIGKILL`, `TerminateProcess`) while its server runs. On Linux
/// (parent death signal) and Windows (job object) the server ends with it; everywhere
/// the next process can take over.
#[test]
fn a_process_crashing_with_a_server_leaves_no_server_and_no_lock() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let mut holder = run_holder("serve", &w.layout.root);
    let theirs: u32 = read_until(&mut holder, "SERVER-PID").parse().unwrap();
    holder.kill().unwrap();
    assert!(!holder.wait().unwrap().success());
    #[cfg(any(target_os = "linux", windows))]
    assert!(
        eventually(2, || gone(theirs)),
        "orphan server {theirs} left"
    );
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["ok"], &seen));
    let ep = sup.endpoint(Role::Script).unwrap();
    assert!(ask(&ep).is_ok());
    assert!(gone(theirs));
}

/// A server left by a crashed run (as on macOS, which has no parent death signal) is
/// ended by the next holder of the runtime lock; a recorded pid now running another
/// program is not touched.
#[test]
fn servers_left_by_a_crashed_run_are_ended() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let me = std::env::current_exe().unwrap();
    let mut left = KillOnDrop(
        Command::new(&me)
            .args(["fake_server", "--exact", "--nocapture", "--test-threads=1"])
            .env(
                fake::ARGS_ENV,
                serde_json::to_string(&["--port", "0", "--alias", "script"]).unwrap(),
            )
            .env(fake::MODE_ENV, "ok")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    // A recorded pid whose program is not the recorded one.
    let unrelated = Command::new("sleep").arg("30").spawn().map(KillOnDrop);
    {
        let lock = RuntimeLock::try_acquire(&w.layout).unwrap();
        let mut recs = vec![PidRecord::new(left.id(), &me)];
        if let Ok(u) = &unrelated {
            recs.push(PidRecord::new(u.id(), &me));
        }
        child::write_records(&w.layout, &recs, &lock).unwrap();
    }
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["ok"], &seen));
    assert!(sup.endpoint(Role::Script).is_ok());
    assert!(
        eventually(5, || left.try_wait().unwrap().is_some()),
        "left server ended"
    );
    assert!(sup
        .status()
        .log_tail
        .iter()
        .any(|l| l.contains(&format!("ended server {}", left.id()))));
    if let Ok(mut u) = unrelated {
        assert!(u.try_wait().unwrap().is_none(), "other program untouched");
        let _ = u.kill();
        let _ = u.wait();
    }
}

/// A record from before start times were recorded is only cleared where the system
/// reports start times: the pid might have been reused by now.
#[test]
fn a_record_without_a_start_time_is_cleared_but_not_ended() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let me = std::env::current_exe().unwrap();
    let mut left = KillOnDrop(
        Command::new(&me)
            .args(["fake_server", "--exact", "--nocapture", "--test-threads=1"])
            .env(
                fake::ARGS_ENV,
                serde_json::to_string(&["--port", "0", "--alias", "script"]).unwrap(),
            )
            .env(fake::MODE_ENV, "ok")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    let mut old = serde_json::to_value(PidRecord::new(left.id(), &me)).unwrap();
    old.as_object_mut().unwrap().remove("start_id");
    fs::create_dir_all(w.layout.runtime_pids_file().parent().unwrap()).unwrap();
    fs::write(
        w.layout.runtime_pids_file(),
        serde_json::to_vec(&[old]).unwrap(),
    )
    .unwrap();
    assert_eq!(child::read_records(&w.layout)[0].start_id, None);
    let lock = RuntimeLock::try_acquire(&w.layout).unwrap();
    let ended = child::clean_stale(&w.layout, &lock);
    if cfg!(any(target_os = "linux", windows)) {
        assert!(ended.is_empty());
        std::thread::sleep(Duration::from_millis(200));
        assert!(left.try_wait().unwrap().is_none(), "not ended");
    } else {
        assert_eq!(ended, [left.id()]);
    }
    assert!(child::read_records(&w.layout).is_empty());
}

/// A recorded pid that now runs the same program but was started at another time (the
/// pid was reused) is not ended, and the record is cleared either way.
#[test]
fn a_reused_pid_with_another_start_time_is_not_ended() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let me = std::env::current_exe().unwrap();
    let mut left = KillOnDrop(
        Command::new(&me)
            .args(["fake_server", "--exact", "--nocapture", "--test-threads=1"])
            .env(
                fake::ARGS_ENV,
                serde_json::to_string(&["--port", "0", "--alias", "script"]).unwrap(),
            )
            .env(fake::MODE_ENV, "ok")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap(),
    );
    let lock = RuntimeLock::try_acquire(&w.layout).unwrap();
    let mut rec = PidRecord::new(left.id(), &me);
    if cfg!(any(target_os = "linux", windows)) {
        assert!(rec.start_id.is_some());
    }
    rec.start_id = rec.start_id.map(|t| t + 1);
    child::write_records(&w.layout, &[rec], &lock).unwrap();
    let ended = child::clean_stale(&w.layout, &lock);
    if cfg!(any(target_os = "linux", windows)) {
        assert!(ended.is_empty());
        std::thread::sleep(Duration::from_millis(200));
        assert!(left.try_wait().unwrap().is_none(), "reused pid untouched");
    }
    assert!(child::read_records(&w.layout).is_empty());
    // With the right start time it is ended.
    child::write_records(&w.layout, &[PidRecord::new(left.id(), &me)], &lock).unwrap();
    assert_eq!(child::clean_stale(&w.layout, &lock), vec![left.id()]);
    assert!(eventually(5, || left.try_wait().unwrap().is_some()));
    assert!(child::read_records(&w.layout).is_empty());
}

/// On Linux a server whose parent is already gone exits before it runs (the death
/// signal would come too late).
#[cfg(target_os = "linux")]
#[test]
fn a_server_started_after_its_parent_ended_does_not_run() {
    let dir = tempfile::tempdir().unwrap();
    let ran = dir.path().join("ran");
    let run = |parent: u32| {
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c").arg(format!("touch '{}'", ran.display()));
        let status = child::spawn_expecting_parent(&mut cmd, parent)
            .unwrap()
            .wait()
            .unwrap();
        (status.code(), ran.exists())
    };
    assert_eq!(run(std::process::id() + 1), (Some(1), false));
    assert_eq!(run(std::process::id()), (Some(0), true));
}

/// Meaning search asks for vectors only from the server running its model: a
/// server still running another file of the user's is not used (히나타, PR #34).
#[test]
fn meaning_search_asks_only_the_server_running_its_own_file() {
    let _one = serial();
    let w = world(&[]);
    let seen = Arc::new(Launches::default());
    let sup = supervisor::register(config(&w.layout, &["ok"], &seen));
    let (a, b) = (w._tmp.path().join("a.gguf"), w._tmp.path().join("b.gguf"));
    fs::write(&a, ai_file_manager::gguf::with_payload(b"model a")).unwrap();
    fs::write(&b, ai_file_manager::gguf::with_payload(b"model b")).unwrap();
    let own = |p: &Path| EmbedModel {
        id: "own".into(),
        file: Some(p.to_path_buf()),
        ..EmbedModel::default()
    };
    let models = LocalModels {
        layout: w.layout.clone(),
    };
    let texts = ["x".to_string()];
    sup.set_embed_choice(own(&a).choice());
    assert_eq!(models.embed(&own(&a), &texts, false).unwrap().len(), 1);
    // The server still runs a.gguf: b.gguf's vectors are not asked of it.
    let err = models.embed(&own(&b), &texts, false).unwrap_err();
    assert!(err.contains("still being changed"), "{err}");
    assert_eq!(seen.count(), 1);
    // Nor of a.gguf replaced under the same name: the server is started again on
    // the new file, and the next request is answered (히나타, PR #35).
    fs::write(&a, ai_file_manager::gguf::with_payload(b"model a, again")).unwrap();
    let err = models.embed(&own(&a), &texts, false).unwrap_err();
    assert!(err.contains("still being changed"), "{err}");
    assert_eq!(models.embed(&own(&a), &texts, false).unwrap().len(), 1);
    assert_eq!(seen.count(), 2);
    // Picking b.gguf starts it.
    sup.set_embed_choice(own(&b).choice());
    assert_eq!(models.embed(&own(&b), &texts, false).unwrap().len(), 1);
    assert_eq!(seen.count(), 3);
    sup.shutdown();
}

/// A meaning-search model that failed for good (say, started on a file still being
/// copied) is tried again when picked again (히나타, PR #36).
#[test]
fn an_embed_model_picked_again_after_failing_is_tried_again() {
    let _one = serial();
    let w = world(&[]);
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["exit", "exit", "exit", "ok"], &seen));
    let a = w._tmp.path().join("a.gguf");
    fs::write(&a, ai_file_manager::gguf::with_payload(b"model a")).unwrap();
    let own = EmbedModel {
        id: "own".into(),
        file: Some(a.clone()),
        ..EmbedModel::default()
    };
    sup.set_embed_choice(own.choice());
    assert!(matches!(
        sup.endpoint(Role::Embed),
        Err(RuntimeError::Start(Role::Embed, _))
    ));
    // Picked again before it failed for good: its failures still count.
    sup.set_embed_choice(own.choice());
    assert!(matches!(
        sup.endpoint(Role::Embed),
        Err(RuntimeError::Start(Role::Embed, _))
    ));
    let got = sup.endpoint(Role::Embed).err();
    assert!(
        matches!(got, Some(RuntimeError::Failed(Role::Embed, _))),
        "{got:?}"
    );
    assert!(matches!(
        sup.endpoint(Role::Embed),
        Err(RuntimeError::Failed(Role::Embed, _))
    ));
    assert_eq!(seen.count(), 3, "nothing is tried while failed");
    sup.set_embed_choice(own.choice());
    assert!(eventually(5, || sup.status().state == RuntimeState::Stopped));
    assert!(sup.endpoint(Role::Embed).is_ok());
    assert_eq!(seen.count(), 4);
    sup.shutdown();
}

/// Turning a feature off ends this process's server before its files are deleted.
#[test]
fn removing_a_feature_ends_its_server_first() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = supervisor::register(config(&w.layout, &["ok"], &seen));
    let ep = sup.endpoint(Role::Script).unwrap();
    let pid = pid_of(&sup);
    drop(ep);
    let change = FileChange::Remove {
        feature: Feature::Script,
        delete: true,
    };
    assert!(matches!(
        change_files(&w.layout, &change),
        Ok(FileChangeDone::Removed { deleted: true, .. })
    ));
    assert!(gone(pid));
    assert_eq!(sup.status().state, RuntimeState::Stopped);
    let state = InstalledState::load(&w.layout).unwrap();
    assert!(state.record(Feature::Script).is_none());
    supervisor::shutdown_all();
}

/// While another app process runs the local AI, files are not changed under it.
#[test]
fn files_are_not_changed_while_another_process_runs_the_local_ai() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let mut holder = run_holder("serve", &w.layout.root);
    let theirs: u32 = read_until(&mut holder, "SERVER-PID").parse().unwrap();
    for change in [
        FileChange::Remove {
            feature: Feature::Script,
            delete: true,
        },
        FileChange::RollBack(Feature::Script),
    ] {
        let err = change_files(&w.layout, &change).unwrap_err();
        // Names the other process.
        assert_eq!(err, format!("{} (pid {})", lock::RUNTIME_BUSY, holder.id()));
        assert!(
            lock::localize(&err, ai_file_manager::config::Language::Korean)
                .contains(&format!("pid {}", holder.id()))
        );
    }
    let state = InstalledState::load(&w.layout).unwrap();
    assert!(state.record(Feature::Script).is_some());
    assert!(w.layout.blob(&sha(b"lfm3")).exists());
    assert!(!gone(theirs));
    fs::write(w.layout.root.join("go"), b"").unwrap();
    assert!(holder.wait().unwrap().success());
    supervisor::shutdown_all();
}

/// The runtime lock is shared inside one process and records its owner; another
/// process is refused.
#[test]
fn the_runtime_lock_is_shared_in_a_process_and_names_its_owner() {
    let _one = serial();
    let w = world(&[]);
    let a = RuntimeLock::try_acquire(&w.layout).unwrap();
    let b = RuntimeLock::try_acquire(&w.layout).unwrap();
    assert_eq!(a.owner(), b.owner());
    assert_eq!(a.owner().pid, std::process::id());
    assert_eq!(a.owner().instance, lock::instance_id());
    assert_eq!(RuntimeLock::owner_of(&w.layout).as_ref(), Some(a.owner()));
    drop(a);
    // Still held through `b`.
    assert!(RuntimeLock::held_in_process(&w.layout));
    drop(b);
    assert!(!RuntimeLock::held_in_process(&w.layout));
    // Given back to the system: another process takes it.
    let mut holder = run_holder("lock", &w.layout.root);
    read_until(&mut holder, "LOCKED");
    assert_eq!(
        RuntimeLock::try_acquire(&w.layout).unwrap_err(),
        format!("{} (pid {})", lock::RUNTIME_BUSY, holder.id())
    );
    fs::write(w.layout.root.join("go"), b"").unwrap();
    assert!(holder.wait().unwrap().success());
    RuntimeLock::try_acquire(&w.layout).unwrap();
}

/// A change while this process's own server waits to be restarted goes ahead: the
/// stop is confirmed by the supervisor thread, and nothing starts during the change.
#[test]
fn a_change_during_a_restart_of_our_own_server_goes_ahead() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let mut cfg = config(&w.layout, &["die:3000", "ok"], &seen);
    cfg.restart_backoff = vec![Duration::from_millis(400)];
    // The stop is handled late, after the restart would be due.
    cfg.test_hook = Some(Arc::new(|at| {
        if at == Hook::StopAll {
            std::thread::sleep(Duration::from_millis(600));
        }
    }));
    let sup = supervisor::register(cfg);
    drop(sup.endpoint(Role::Script).unwrap());
    assert!(eventually(10, || sup.status().state
        == RuntimeState::Restarting(Role::Script)));
    // The supervisor holds the lock while it waits to restart.
    assert!(RuntimeLock::held_in_process(&w.layout));
    let change = FileChange::Remove {
        feature: Feature::Script,
        delete: false,
    };
    assert!(matches!(
        change_files(&w.layout, &change),
        Ok(FileChangeDone::Removed { deleted: false, .. })
    ));
    assert_eq!(seen.count(), 1, "nothing started during the change");
    assert_eq!(sup.status().state, RuntimeState::Stopped);
    assert_eq!(
        sup.endpoint(Role::Script).err(),
        Some(RuntimeError::NotInstalled(Role::Script))
    );
    assert_eq!(seen.count(), 1);
    supervisor::shutdown_all();
}

/// A change waits for the supervisor thread to confirm the stop, also when a start was
/// asked for just before and has not begun yet: that start gives up before the change,
/// and no server runs during it.
#[test]
fn a_change_waits_for_a_start_asked_for_before_it() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let mut cfg = config(&w.layout, &["ok"], &seen);
    cfg.test_hook = Some(Arc::new(|at| {
        if at == Hook::Ensure {
            std::thread::sleep(Duration::from_millis(300));
        }
    }));
    let sup = supervisor::register(cfg);
    let s = sup.clone();
    let asker = std::thread::spawn(move || s.endpoint(Role::Script).map(|_| ()));
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(sup.status().state, RuntimeState::Stopped, "not begun yet");
    let change = FileChange::Remove {
        feature: Feature::Script,
        delete: false,
    };
    assert!(change_files(&w.layout, &change).is_ok());
    assert_eq!(seen.count(), 1, "given up before the change");
    assert!(child::read_records(&w.layout).is_empty());
    assert_eq!(sup.status().pid, None);
    let _ = asker.join().unwrap();
    supervisor::shutdown_all();
}

/// "Unload all" goes Ready → Stopping → Stopped, and the stop is confirmed only after
/// the server is ended and its record cleared.
#[test]
fn a_stop_goes_through_stopping_before_it_is_confirmed() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let mut cfg = config(&w.layout, &["ok"], &seen);
    cfg.test_hook = Some(Arc::new(|at| {
        if at == Hook::Stopping {
            std::thread::sleep(Duration::from_millis(300));
        }
    }));
    let sup = RuntimeSupervisor::new(cfg);
    drop(sup.endpoint(Role::Script).unwrap());
    let pid = pid_of(&sup);
    sup.stop_all();
    assert!(eventually(2, || sup.status().state
        == RuntimeState::Stopping(Role::Script)));
    assert!(!gone(pid), "still running while stopping");
    assert!(sup.stop_all_and_wait(Duration::from_secs(5)));
    assert!(gone(pid));
    assert!(child::read_records(&w.layout).is_empty());
    assert!(!RuntimeLock::held_in_process(&w.layout));
    assert_eq!(sup.status().state, RuntimeState::Stopped);
}

/// A change in a process with no supervisor yet makes one, paused, so no window starts
/// a server on the files during the change.
#[test]
fn a_change_makes_the_supervisor_it_pauses() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    supervisor::shutdown_all();
    assert!(supervisor::existing(&w.layout.root).is_none());
    let change = FileChange::Remove {
        feature: Feature::Script,
        delete: false,
    };
    assert!(change_files(&w.layout, &change).is_ok());
    assert!(supervisor::existing(&w.layout.root).is_some());
    supervisor::shutdown_all();
}

/// A request during a change waits, then gets a server started after it.
#[test]
fn a_request_during_a_change_waits_for_it() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["ok"], &seen));
    let pause = sup.pause(Duration::from_secs(5)).unwrap();
    let s = sup.clone();
    let asker = std::thread::spawn(move || s.endpoint(Role::Script).map(|_| ()));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(seen.count(), 0, "nothing starts while paused");
    assert!(!asker.is_finished());
    drop(pause);
    assert_eq!(asker.join().unwrap(), Ok(()));
    assert_eq!(seen.count(), 1);
}

/// A stop the supervisor thread does not confirm in time leaves the files alone, says
/// so, and leaves nothing paused. The stop is withdrawn: when the supervisor thread
/// gets to it later, the server the user works with keeps running.
#[test]
fn a_change_is_refused_when_the_stop_is_not_confirmed_in_time() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let mut cfg = config(&w.layout, &["ok"], &seen);
    // The supervisor thread is held at the stop until the test lets it go.
    let (held, release) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let past = Arc::new(AtomicBool::new(false));
    let (h, r, p) = (held.clone(), release.clone(), past.clone());
    cfg.test_hook = Some(Arc::new(move |at| {
        // The first regular check after the stop was let go: the stop is behind it.
        if at == Hook::Tick && r.load(Ordering::SeqCst) {
            p.store(true, Ordering::SeqCst);
        }
        if at == Hook::StopAll && !h.swap(true, Ordering::SeqCst) {
            let until = Instant::now() + Duration::from_secs(20);
            while !r.load(Ordering::SeqCst) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }));
    let sup = supervisor::register(cfg);
    drop(sup.endpoint(Role::Script).unwrap());
    let pid = pid_of(&sup);
    let change = FileChange::Remove {
        feature: Feature::Script,
        delete: true,
    };
    let refused =
        change_files_within(&w.layout, &change, Duration::from_millis(300)).expect_err("refused");
    assert_eq!(
        refused,
        lock::runtime_not_stopped(Duration::from_millis(300), 0)
    );
    assert!(held.load(Ordering::SeqCst), "the stop was not handled yet");
    assert!(
        lock::localize(&refused, ai_file_manager::config::Language::Korean).contains("멈추지 않아")
    );
    let state = InstalledState::load(&w.layout).unwrap();
    assert!(state.record(Feature::Script).is_some());
    assert!(w.layout.blob(&sha(b"lfm3")).exists());
    // The supervisor thread now gets to the withdrawn stop and skips it.
    release.store(true, Ordering::SeqCst);
    assert!(eventually(10, || past.load(Ordering::SeqCst)));
    let ep = sup.endpoint(Role::Script).unwrap();
    assert_eq!(ask(&ep).unwrap(), format!("OK from script pid {pid}"));
    assert!(!gone(pid));
    assert_eq!(sup.status().state, RuntimeState::Ready(Role::Script));
    assert_eq!(seen.count(), 1, "not ended and started again");
    drop(ep);
    supervisor::shutdown_all();
}

/// A config whose first server start is held (before the server is spawned) until
/// the returned flag is set.
fn held_at_start(cfg: &mut SupervisorConfig) -> Arc<AtomicBool> {
    let (held, release) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let r = release.clone();
    cfg.test_hook = Some(Arc::new(move |at| {
        if at == Hook::Start && !held.swap(true, Ordering::SeqCst) {
            let until = Instant::now() + Duration::from_secs(20);
            while !r.load(Ordering::SeqCst) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }));
    release
}

/// A change refused before the supervisor got to it does not end the start that kept
/// it busy: its stop was withdrawn, and the request is served by that start.
#[test]
fn a_withdrawn_change_does_not_give_up_the_start_after_it() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let mut cfg = config(&w.layout, &["ok", "ok"], &seen);
    let release = held_at_start(&mut cfg);
    let sup = Arc::new(RuntimeSupervisor::new(cfg));
    let s = sup.clone();
    let asker = std::thread::spawn(move || s.endpoint(Role::Script).map(|ep| ask(&ep)));
    assert!(eventually(5, || sup.status().state
        == RuntimeState::Starting(Role::Script)));
    assert!(sup.pause(Duration::from_millis(300)).is_err(), "refused");
    release.store(true, Ordering::SeqCst);
    let answer = asker.join().unwrap().expect("served").unwrap();
    assert!(answer.starts_with("OK from script"), "{answer}");
    assert_eq!(seen.count(), 1, "the start was not given up");
    sup.shutdown();
}

/// "Unload now" just before the app closes, during a start: the waiting request
/// hears that the app closed, not that the model was unloaded.
#[test]
fn unloading_then_closing_during_a_start_tells_the_request_of_the_close() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let mut cfg = config(&w.layout, &["ok"], &seen);
    // The supervisor thread is held at the start, and then for a second at the stop
    // after it (or until the request has its answer), so an answer from the given-up
    // start reaches the request before the close does.
    let (release, answered) = (
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
    );
    let (r, a) = (release.clone(), answered.clone());
    cfg.test_hook = Some(Arc::new(move |at| {
        let (flag, wait) = match at {
            Hook::Start => (&r, Duration::from_secs(20)),
            Hook::StopAll => (&a, Duration::from_secs(1)),
            _ => return,
        };
        let until = Instant::now() + wait;
        while !flag.load(Ordering::SeqCst) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
    }));
    let sup = Arc::new(RuntimeSupervisor::new(cfg));
    let s = sup.clone();
    let asker = std::thread::spawn(move || s.endpoint(Role::Script).map(|_| ()));
    assert!(eventually(5, || sup.status().state
        == RuntimeState::Starting(Role::Script)));
    sup.stop_all();
    let s = sup.clone();
    let closer = std::thread::spawn(move || s.shutdown());
    // `shutdown` marks the close at once, then waits for the supervisor thread.
    std::thread::sleep(Duration::from_millis(200));
    release.store(true, Ordering::SeqCst);
    let answer = asker.join().unwrap();
    answered.store(true, Ordering::SeqCst);
    assert_eq!(answer, Err(RuntimeError::ShutDown));
    closer.join().unwrap();
}

/// A change refused while a request runs lets new requests in at once, without
/// waiting for the running one to end.
#[test]
fn a_change_refused_for_a_running_request_lets_new_requests_in_at_once() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = Arc::new(RuntimeSupervisor::new(config(
        &w.layout,
        &["slowchat:3000"],
        &seen,
    )));
    let ep = sup.endpoint(Role::Script).unwrap();
    let asker = std::thread::spawn(move || ask(&ep));
    std::thread::sleep(Duration::from_millis(200));
    assert!(sup.pause(Duration::from_millis(300)).is_err(), "refused");
    let t = Instant::now();
    let next = sup.endpoint(Role::Script).unwrap();
    assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    drop(next);
    assert!(asker.join().unwrap().unwrap().starts_with("OK from script"));
    assert_eq!(seen.count(), 1);
    sup.shutdown();
}

/// A change gives up a start that is under way, so a model that loads for long (or
/// never) does not hold it up; the request waiting for that start hears what the change
/// left (here: nothing installed).
#[test]
fn a_change_gives_up_a_start_under_way() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = supervisor::register(config(&w.layout, &["hang"], &seen));
    let s = sup.clone();
    let asker = std::thread::spawn(move || s.endpoint(Role::Script).map(|_| ()));
    assert!(eventually(5, || sup.status().pid.is_some()));
    let pid = pid_of(&sup);
    let change = FileChange::Remove {
        feature: Feature::Script,
        delete: true,
    };
    let t = Instant::now();
    assert!(change_files(&w.layout, &change).is_ok());
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    assert!(gone(pid));
    assert_eq!(
        asker.join().unwrap(),
        Err(RuntimeError::NotInstalled(Role::Script))
    );
    assert_eq!(seen.count(), 1);
    supervisor::shutdown_all();
}

/// A request waiting for a start a pause gave up waits for the pause, then gets a
/// server started after it.
#[test]
fn a_request_waiting_for_a_start_given_up_for_a_pause_is_served_after_it() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = Arc::new(RuntimeSupervisor::new(config(
        &w.layout,
        &["hang", "ok"],
        &seen,
    )));
    let s = sup.clone();
    let asker = std::thread::spawn(move || s.endpoint(Role::Script).map(|ep| ask(&ep)));
    assert!(eventually(5, || sup.status().pid.is_some()));
    let first = pid_of(&sup);
    let pause = sup
        .pause(Duration::from_secs(5))
        .expect("the start gave up");
    assert!(gone(first));
    std::thread::sleep(Duration::from_millis(300));
    assert!(!asker.is_finished(), "waits for the pause");
    assert_eq!(seen.count(), 1, "nothing starts while paused");
    drop(pause);
    let answer = asker.join().unwrap().expect("served").unwrap();
    assert!(answer.starts_with("OK from script"), "{answer}");
    assert_eq!(seen.count(), 2);
    sup.shutdown();
}

/// A change lets a request that is running finish before it ends the server: the
/// request is answered, not cut off.
#[test]
fn a_change_lets_a_running_request_finish() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = Arc::new(RuntimeSupervisor::new(config(
        &w.layout,
        &["slowchat:1500"],
        &seen,
    )));
    let ep = sup.endpoint(Role::Script).unwrap();
    let pid = pid_of(&sup);
    let asker = std::thread::spawn(move || ask(&ep));
    std::thread::sleep(Duration::from_millis(200));
    let t = Instant::now();
    let pause = sup.pause(Duration::from_secs(5)).expect("stopped after it");
    assert!(
        t.elapsed() > Duration::from_millis(800),
        "{:?}",
        t.elapsed()
    );
    let answer = asker.join().unwrap().expect("answered, not cut off");
    assert_eq!(answer, format!("OK from script pid {pid}"));
    assert!(gone(pid));
    drop(pause);
    sup.shutdown();
}

/// A change that gives up waiting for a running request says so, and the server the
/// request uses keeps running.
#[test]
fn a_change_refused_for_a_running_request_leaves_the_server() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = Arc::new(RuntimeSupervisor::new(config(
        &w.layout,
        &["slowchat:1500"],
        &seen,
    )));
    let ep = sup.endpoint(Role::Script).unwrap();
    let pid = pid_of(&sup);
    let asker = std::thread::spawn(move || ask(&ep));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        sup.pause(Duration::from_millis(300)).err(),
        Some(lock::runtime_not_stopped(Duration::from_millis(300), 1))
    );
    assert_eq!(
        asker.join().unwrap().unwrap(),
        format!("OK from script pid {pid}")
    );
    std::thread::sleep(Duration::from_millis(300));
    assert!(!gone(pid));
    let ep = sup.endpoint(Role::Script).unwrap();
    assert_eq!(ask(&ep).unwrap(), format!("OK from script pid {pid}"));
    assert_eq!(seen.count(), 1);
    drop(ep);
    sup.shutdown();
}

/// "Unload all now" during a start gives it up, and the request waiting for it ends
/// with `Unloaded` instead of starting the server again; the next request does.
#[test]
fn unload_now_during_a_start_ends_the_waiting_request() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = Arc::new(RuntimeSupervisor::new(config(
        &w.layout,
        &["hang", "ok"],
        &seen,
    )));
    let s = sup.clone();
    let asker = std::thread::spawn(move || s.endpoint(Role::Script).map(|_| ()));
    assert!(eventually(5, || sup.status().pid.is_some()));
    let first = pid_of(&sup);
    let t = Instant::now();
    sup.stop_all();
    assert_eq!(
        asker.join().unwrap(),
        Err(RuntimeError::Unloaded(Role::Script))
    );
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    assert!(gone(first));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(seen.count(), 1, "not started again");
    assert_eq!(sup.status().last_error, None, "not shown as a fault");
    let ep = sup.endpoint(Role::Script).unwrap();
    assert!(ask(&ep).unwrap().starts_with("OK from script"));
    assert_eq!(seen.count(), 2);
    drop(ep);
    sup.shutdown();
}

/// A stop after an install gives a start under way up too, but the request waiting
/// for it gets a server started again on the new files.
#[test]
fn a_reload_after_an_install_during_a_start_serves_the_request() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = Arc::new(RuntimeSupervisor::new(config(
        &w.layout,
        &["hang", "ok"],
        &seen,
    )));
    let s = sup.clone();
    let asker = std::thread::spawn(move || s.endpoint(Role::Script).map(|ep| ask(&ep)));
    assert!(eventually(5, || sup.status().pid.is_some()));
    let first = pid_of(&sup);
    sup.reload_on_next_use();
    let answer = asker.join().unwrap().expect("not failed").unwrap();
    assert!(gone(first));
    assert_eq!(seen.count(), 2);
    assert!(answer.starts_with("OK from script"), "{answer}");
    sup.shutdown();
}

/// Closing during a start ends it, and the request waiting for it hears so.
#[test]
fn closing_during_a_start_tells_the_request() {
    let _one = serial();
    let w = world(&[Feature::Script]);
    let seen = Arc::new(Launches::default());
    let sup = Arc::new(RuntimeSupervisor::new(config(&w.layout, &["hang"], &seen)));
    let s = sup.clone();
    let asker = std::thread::spawn(move || s.endpoint(Role::Script).map(|_| ()));
    // The state says starting before the server is spawned: wait for its pid.
    assert!(eventually(5, || sup.status().pid.is_some()));
    let pid = pid_of(&sup);
    let t = Instant::now();
    sup.shutdown();
    assert_eq!(asker.join().unwrap(), Err(RuntimeError::ShutDown));
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    assert!(gone(pid));
    assert_eq!(seen.count(), 1);
}

/// A check still preparing when its time is up is ended, so it does not hold the
/// server's one slot: the user's request is answered at once, not after the check.
#[test]
fn a_check_still_preparing_frees_the_slot() {
    let _one = serial();
    let w = updated_world();
    let seen = Arc::new(Launches::default());
    let mut cfg = config(&w.layout, &["oneslot:30000"], &seen);
    cfg.check_timeout = Duration::from_millis(2500);
    let sup = RuntimeSupervisor::new(cfg);
    let ep = sup.endpoint(Role::Script).unwrap();
    assert_eq!(
        sup.take_notice(),
        Some(Notice::UpdateStillPreparing(Feature::Script))
    );
    let t = Instant::now();
    let answer = ask(&ep).unwrap();
    assert!(answer.starts_with("OK from script"), "{answer}");
    assert!(t.elapsed() < Duration::from_secs(4), "{:?}", t.elapsed());
    drop(ep);
    sup.shutdown();
}

/// The check's request reads the server's answer: a working answer passes, an error
/// fails the check (and the update is rolled back).
#[test]
fn a_check_answered_with_an_error_fails() {
    let _one = serial();
    let w = updated_world();
    let seen = Arc::new(Launches::default());
    let sup = RuntimeSupervisor::new(config(&w.layout, &["badchat", "ok"], &seen));
    let _ = sup.endpoint(Role::Script);
    assert_eq!(
        sup.take_notice(),
        Some(Notice::UpdateRolledBack(Feature::Script))
    );
    let log = fs::read_to_string(w.layout.runtime_log()).unwrap();
    assert!(log.contains("HTTP 500"), "{log}");
    sup.shutdown();
}

/// One answer seen while a server loads: the path, the HTTP status and the body.
type Answer = (&'static str, u16, String);

fn get(port: u16, path: &'static str, key: &str) -> Option<Answer> {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(2))
        .build();
    let url = format!("http://127.0.0.1:{port}{path}");
    let reply = match agent
        .get(&url)
        .set("Authorization", &format!("Bearer {key}"))
        .call()
    {
        Ok(r) => r,
        Err(ureq::Error::Status(_, r)) => r,
        Err(_) => return None,
    };
    let status = reply.status();
    Some((path, status, reply.into_string().unwrap_or_default()))
}

/// Polls `/health` and `/v1/models` on `port` until `/health` says 200 (or `limit`
/// passes) and returns the different answers in the order first seen.
fn loading_answers(port: u16, key: &str, limit: Duration) -> Vec<Answer> {
    let until = Instant::now() + limit;
    let mut seen: Vec<Answer> = Vec::new();
    while Instant::now() < until {
        let answers = [get(port, "/health", key), get(port, "/v1/models", key)];
        let mut ready = false;
        for a in answers.into_iter().flatten() {
            ready |= a.0 == "/health" && a.1 == 200;
            if !seen.contains(&a) {
                seen.push(a);
            }
        }
        if ready {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    seen
}

/// What llama-server b11945 does while it loads the model, which the readiness wait
/// relies on: `/health` (no slot, no key) and `/v1/models` both say 503 "Loading
/// model", and then `/health` says 200 `{"status":"ok"}`.
fn assert_loads_like_b11945(seen: &[Answer]) {
    let loading = |path| (path, 503, fake::LOADING_BODY.to_string());
    let ok = ("/health", 200, r#"{"status":"ok"}"#.to_string());
    let at = |a: &Answer| seen.iter().position(|s| s == a);
    let ready = at(&ok).unwrap_or_else(|| panic!("never ready: {seen:?}"));
    for path in ["/health", "/v1/models"] {
        let i = at(&loading(path)).unwrap_or_else(|| panic!("{path} not 503: {seen:?}"));
        assert!(i < ready, "{seen:?}");
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// The fake server loads the way the pinned llama-server does (see the test below,
/// run by hand against the real one).
#[test]
fn the_fake_server_loads_like_b11945() {
    let port = free_port();
    let args = [
        "--port".to_string(),
        port.to_string(),
        "--alias".into(),
        "x".into(),
    ];
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["fake_server", "--exact", "--nocapture", "--test-threads=1"])
        .env(fake::ARGS_ENV, serde_json::to_string(&args).unwrap())
        .env(fake::MODE_ENV, "slow:1000")
        .env("LLAMA_API_KEY", "k")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let seen = loading_answers(port, "k", Duration::from_secs(20));
    let _ = child.kill();
    let _ = child.wait();
    assert_loads_like_b11945(&seen);
}

/// Pins the real llama-server b11945 to that behaviour. Not run by default: it needs
/// the server and a model, `AIFM_REAL_LLAMA_SERVER=<path to llama-server>` and
/// `AIFM_REAL_LLAMA_MODEL=<path to a .gguf>`, then
/// `cargo test --test runtime_process -- --ignored real_llama_server`.
#[test]
#[ignore = "needs a real llama-server and model"]
fn the_real_llama_server_loads_like_b11945() {
    let exe = PathBuf::from(std::env::var("AIFM_REAL_LLAMA_SERVER").unwrap());
    let model = std::env::var("AIFM_REAL_LLAMA_MODEL").unwrap();
    let port = free_port();
    let mut child = Command::new(&exe)
        .args([
            "-m",
            &model,
            "--host",
            "127.0.0.1",
            "--port",
            &port.to_string(),
        ])
        .env("LLAMA_API_KEY", "k")
        .env("LD_LIBRARY_PATH", exe.parent().unwrap())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let seen = loading_answers(port, "k", Duration::from_secs(300));
    let _ = child.kill();
    let _ = child.wait();
    assert_loads_like_b11945(&seen);
}
