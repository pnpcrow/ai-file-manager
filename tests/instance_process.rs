//! One main process per data folder (`ai_file_manager::instance`), with real processes:
//! this test binary started again as `role` plays each launch of the app.
//!
//! These tests start child processes, so they run one at a time (see
//! `installer_process.rs` for why forked children and lock files do not mix).

use ai_file_manager::instance::{self, Command, InstanceInfo, Start};
use ai_file_manager::llm::store::Layout;
use std::collections::BTreeSet;
use std::io::BufRead;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner())
}

const ROLE: &str = "AIFM_INSTANCE_ROLE";
const ROOT: &str = "AIFM_INSTANCE_ROOT";
const DIR: &str = "AIFM_INSTANCE_DIR";
const EXPECT: &str = "AIFM_INSTANCE_EXPECT";

/// Not a test on its own: one launch of the app, doing what `AIFM_INSTANCE_ROLE` says.
/// It prints what happened: `PRIMARY`, `GOT <dir>` for each request it received,
/// `FORWARDED` or `REFUSED <why>`.
#[test]
fn role() {
    let (Ok(role), Ok(root)) = (std::env::var(ROLE), std::env::var(ROOT)) else {
        return;
    };
    let layout = Layout::new(PathBuf::from(root));
    if role == "hold" {
        // A main process that never answers: only the lock.
        let _held = instance::lock_only(&layout).unwrap().unwrap();
        println!("LOCKED");
        while !layout.root.join("go").exists() {
            std::thread::sleep(Duration::from_millis(10));
        }
        return;
    }
    let cmd = Command::OpenWindow {
        dir: std::env::var(DIR).ok().map(PathBuf::from),
        args: vec![],
        activation: None,
    };
    let began = Instant::now();
    let mark = |what: &str| {
        println!(
            "{what} pid {} at {}ms",
            std::process::id(),
            began.elapsed().as_millis()
        );
    };
    match instance::start(Some(&layout), &cmd) {
        Start::Primary(p) => {
            assert_eq!(p.channel_error, None);
            mark("PRIMARY");
            if role == "abort" {
                let child = long_lived_child();
                println!("CHILD {}", child.id());
                std::process::abort();
            }
            if role == "close" {
                // An app ending slowly (its AI server stopping) until `go` appears.
                assert!(p.begin_closing().is_empty());
                println!("CLOSING");
                while !layout.root.join("go").exists() {
                    std::thread::sleep(Duration::from_millis(10));
                }
                return;
            }
            let expect: usize = std::env::var(EXPECT)
                .ok()
                .and_then(|n| n.parse().ok())
                .unwrap_or(0);
            // Stay the main process until every peer has forwarded. Returning
            // before that drops the lock, and a launch that is still starting
            // becomes a second main process. Fifty seconds only stops a hang:
            // hitting it fails this stand-in instead of returning.
            let until = Instant::now() + Duration::from_secs(50);
            let mut got = 0;
            while got < expect && Instant::now() < until {
                if let Some(Command::OpenWindow { dir, .. }) =
                    p.recv_timeout(Duration::from_millis(100))
                {
                    println!("GOT {}", dir.unwrap_or_default().display());
                    got += 1;
                }
            }
            if got != expect {
                // stdout is what the parent launch captures; the panic below is
                // the failure. Both say how many peers arrived.
                println!(
                    "peers forwarded {got}/{expect} pid {} at {}ms",
                    std::process::id(),
                    began.elapsed().as_millis()
                );
            }
            assert!(got == expect, "peers forwarded {got}/{expect}");
        }
        Start::Forwarded => mark("FORWARDED"),
        Start::Refused(r) => {
            println!(
                "REFUSED {} pid {} at {}ms",
                r.message(ai_file_manager::config::Language::English),
                std::process::id(),
                began.elapsed().as_millis()
            );
        }
        Start::Unlocked(why) => {
            println!(
                "UNLOCKED {why} pid {} at {}ms",
                std::process::id(),
                began.elapsed().as_millis()
            );
        }
    }
}

fn long_lived_child() -> Child {
    #[cfg(windows)]
    let mut c = std::process::Command::new("ping");
    #[cfg(windows)]
    c.args(["-n", "60", "127.0.0.1"]);
    #[cfg(not(windows))]
    let mut c = std::process::Command::new("sleep");
    #[cfg(not(windows))]
    c.arg("60");
    c.stdout(Stdio::null()).spawn().unwrap()
}

struct Launch {
    child: Child,
    lines: mpsc::Receiver<String>,
    started: Instant,
}

impl Launch {
    fn new(world: &World, role: &str, dir: Option<&str>, expect: usize) -> Launch {
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.args(["role", "--exact", "--nocapture", "--test-threads=1"])
            .env(ROLE, role)
            .env(ROOT, &world.layout.root)
            .env("XDG_RUNTIME_DIR", world.run.path())
            .env(EXPECT, expect.to_string())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(d) = dir {
            cmd.env(DIR, d);
        }
        let started = Instant::now();
        let mut child = cmd.spawn().unwrap();
        let out = child.stdout.take().unwrap();
        let err = child.stderr.take().unwrap();
        let (tx, lines) = mpsc::channel();
        let tx_err = tx.clone();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                let _ = tx.send(line);
            }
        });
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(err).lines().map_while(Result::ok) {
                let _ = tx_err.send(format!("err {line}"));
            }
        });
        Launch {
            child,
            lines,
            started,
        }
    }

    /// The rest of the line starting with `prefix`, waiting up to `wait`.
    fn line(&self, prefix: &str, wait: Duration) -> Option<String> {
        let until = Instant::now() + wait;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let line = self.lines.recv_timeout(left).ok()?;
            // The test harness may print on the same line first.
            if let Some((_, rest)) = line.split_once(prefix) {
                return Some(rest.trim().to_string());
            }
        }
    }

    /// All lines until the process ends (at most `wait`).
    fn finish(mut self, wait: Duration) -> (Vec<String>, std::process::ExitStatus) {
        let until = Instant::now() + wait;
        let status = loop {
            if let Some(s) = self.child.try_wait().unwrap() {
                break s;
            }
            assert!(Instant::now() < until, "the launch did not end");
            std::thread::sleep(Duration::from_millis(10));
        };
        let mut lines = Vec::new();
        while let Ok(l) = self.lines.recv_timeout(Duration::from_secs(1)) {
            lines.push(l);
        }
        (lines, status)
    }
}

impl Drop for Launch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct World {
    _tmp: tempfile::TempDir,
    run: tempfile::TempDir,
    layout: Layout,
}

fn world() -> World {
    let tmp = tempfile::tempdir().unwrap();
    let layout = Layout::new(tmp.path().join("data"));
    World {
        _tmp: tmp,
        run: tempfile::tempdir().unwrap(),
        layout,
    }
}

fn dir(name: &str) -> String {
    std::env::temp_dir().join(name).display().to_string()
}

fn info(layout: &Layout) -> InstanceInfo {
    serde_json::from_slice(&std::fs::read(layout.instance_info_file()).unwrap()).unwrap()
}

fn has(lines: &[String], prefix: &str) -> bool {
    lines.iter().any(|l| l.contains(prefix))
}

#[test]
fn a_second_launch_opens_a_window_in_the_first_and_ends() {
    let _one = serial();
    let w = world();
    let a = Launch::new(&w, "main", None, 1);
    assert!(a.line("PRIMARY", Duration::from_secs(10)).is_some());
    let b = Launch::new(&w, "any", Some(&dir("photos")), 0);
    let (lines, status) = b.finish(Duration::from_secs(10));
    assert!(status.success());
    assert!(has(&lines, "FORWARDED"), "{lines:?}");
    assert_eq!(a.line("GOT", Duration::from_secs(5)), Some(dir("photos")));
}

#[test]
fn of_eight_launches_at_once_one_is_the_main_process_and_gets_all_others() {
    let _one = serial();
    let w = world();
    let launches: Vec<Launch> = (0..8)
        .map(|i| Launch::new(&w, "any", Some(&dir(&format!("d{i}"))), 7))
        .collect();
    let mut primaries = 0;
    let mut forwarded = 0;
    let mut got = BTreeSet::new();
    let mut reports = Vec::new();
    for l in launches {
        let started = l.started;
        let id = l.child.id();
        let (lines, status) = l.finish(Duration::from_secs(60));
        reports.push(format!(
            "pid {id} exit {status} after {}ms lines {lines:?}",
            started.elapsed().as_millis()
        ));
        if !status.success() {
            continue;
        }
        if has(&lines, "PRIMARY") {
            primaries += 1;
            got.extend(
                lines
                    .iter()
                    .filter_map(|l| l.split_once("GOT ").map(|(_, d)| d.trim().to_string())),
            );
        } else if has(&lines, "FORWARDED") {
            forwarded += 1;
        }
    }
    assert_eq!(
        (primaries, forwarded, got.len()),
        (1, 7, 7),
        "primaries {primaries} forwarded {forwarded} got {got:?}\n{}",
        reports.join("\n")
    );
}

#[test]
fn after_a_crash_the_next_launch_is_the_main_process_even_with_a_child_left() {
    let _one = serial();
    let w = world();
    let a = Launch::new(&w, "abort", None, 0);
    let child: u32 = a
        .line("CHILD", Duration::from_secs(10))
        .expect("no child")
        .parse()
        .unwrap();
    let old = info(&w.layout);
    let (_, status) = a.finish(Duration::from_secs(10));
    assert!(!status.success());
    assert!(alive(child), "the child should outlive the crash");
    let b = Launch::new(&w, "main", None, 1);
    let b_pid = b.child.id();
    assert!(
        b.line("PRIMARY", Duration::from_secs(10)).is_some(),
        "the child kept the lock"
    );
    let new = info(&w.layout);
    assert_eq!(new.pid, b_pid);
    assert_ne!(new.token, old.token);
    #[cfg(unix)]
    assert!(instance::unix_endpoint_path(&new.endpoint).exists());
    let c = Launch::new(&w, "any", Some(&dir("after")), 0);
    let (lines, _) = c.finish(Duration::from_secs(10));
    assert!(has(&lines, "FORWARDED"), "{lines:?}");
    assert_eq!(b.line("GOT", Duration::from_secs(5)), Some(dir("after")));
    kill(child);
}

#[test]
fn a_main_process_that_does_not_answer_is_reported_and_not_replaced() {
    let _one = serial();
    let w = world();
    let a = Launch::new(&w, "hold", None, 0);
    assert!(a.line("LOCKED", Duration::from_secs(10)).is_some());
    let t = Instant::now();
    let b = Launch::new(&w, "any", Some(&dir("x")), 0);
    let (lines, status) = b.finish(Duration::from_secs(10));
    assert!(status.success());
    assert!(has(&lines, "REFUSED"), "{lines:?}");
    assert!(!has(&lines, "PRIMARY"));
    assert!(t.elapsed() < Duration::from_secs(6), "{:?}", t.elapsed());
    std::fs::write(w.layout.root.join("go"), b"").unwrap();
}

#[test]
fn a_launch_during_the_end_of_the_app_waits_and_becomes_the_main_process() {
    let _one = serial();
    let w = world();
    let mut a = Launch::new(&w, "close", None, 0);
    assert!(a.line("CLOSING", Duration::from_secs(10)).is_some());
    let mut b = Launch::new(&w, "main", Some(&dir("photos")), 0);
    // Past the usual wait for an answer, it still waits: it neither gives up nor
    // starts a second main process.
    std::thread::sleep(instance::FORWARD_WAIT + Duration::from_millis(500));
    assert!(a.child.try_wait().unwrap().is_none());
    assert!(b.child.try_wait().unwrap().is_none());
    assert_eq!(b.line("PRIMARY", Duration::ZERO), None);
    std::fs::write(w.layout.root.join("go"), b"").unwrap();
    let (lines, status) = b.finish(Duration::from_secs(20));
    assert!(status.success());
    assert!(has(&lines, "PRIMARY"), "{lines:?}");
    let (_, status) = a.finish(Duration::from_secs(10));
    assert!(status.success());
}

#[cfg(unix)]
fn alive(pid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process exists.
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

#[cfg(unix)]
fn kill(pid: u32) {
    // SAFETY: ends the test's own leftover child.
    unsafe { libc::kill(pid as i32, libc::SIGKILL) };
}

#[cfg(windows)]
fn alive(_pid: u32) -> bool {
    true
}

#[cfg(windows)]
fn kill(pid: u32) {
    let _ = std::process::Command::new("taskkill")
        .args(["/F", "/PID", &pid.to_string()])
        .status();
}
