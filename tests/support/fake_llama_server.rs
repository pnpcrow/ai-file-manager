//! A stand-in for `llama-server` for the runtime tests. The test binary runs itself as
//! the server (see `fake_server_main`); the launcher passes the real command line in
//! `AIFM_FAKE_ARGS` and the behaviour in `AIFM_FAKE_MODE`:
//!
//! - `ok`: answers at once.
//! - `slow:<ms>`: every request gets b11945's 503 "Loading model" for that long.
//! - `hang`: never gets ready.
//! - `taken`: prints llama.cpp's bind error and exits 1. (The mode is echoed in the
//!   output, so its name must not contain "bind".)
//! - `taken:<n>`: the same after `n` other lines.
//! - `exit`: prints an error and exits 1.
//! - `die:<ms>`: works, then exits that long after getting ready.
//! - `mute:<ms>`: works, then stops answering that long after getting ready (but
//!   keeps running).
//! - `blip:<ms>:<len>`: like `mute`, but answers again `len` ms later.
//! - `wrongalias`: lists another model in `/v1/models`.
//! - `dieonmodels`: answers `/health`, then exits when asked for `/v1/models`.
//! - `badchat`: chat requests fail with 500.
//! - `slowchat:<ms>`: chat requests answer after that long.
//! - `oneslot:<ms>`: like llama-server with `--parallel 1`: chat requests are answered
//!   one at a time, and the first takes that long, unless its client goes away (the
//!   task is then dropped and the slot freed).
//! - `freeze`: works until the first chat request; from then on nothing is answered,
//!   not even `/health` (connections are held open), and nothing is printed.
//!
//! With `AIFM_FAKE_HEALTH_LOG` set, every `/health` request appends a line to that
//! file before it is answered.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static FROZEN: AtomicBool = AtomicBool::new(false);
static SLOT: std::sync::Mutex<()> = std::sync::Mutex::new(());
static SLOW_ONE_SEEN: AtomicBool = AtomicBool::new(false);

fn hold(stream: TcpStream) {
    std::thread::spawn(move || {
        let _keep = stream;
        std::thread::sleep(Duration::from_secs(3600));
    });
}

/// What llama-server b11945 answers (status 503) to every request while the model
/// loads, `/health` included (measured on Linux x64, Oct 2026).
pub const LOADING_BODY: &str =
    r#"{"error":{"message":"Loading model","type":"unavailable_error","code":503}}"#;

pub const ARGS_ENV: &str = "AIFM_FAKE_ARGS";
pub const MODE_ENV: &str = "AIFM_FAKE_MODE";
pub const HEALTH_LOG_ENV: &str = "AIFM_FAKE_HEALTH_LOG";

fn arg(args: &[String], name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    args.get(i + 1).cloned()
}

/// Runs the fake server if this process was started as one; returns otherwise.
pub fn fake_server_main() {
    let Ok(json) = std::env::var(ARGS_ENV) else {
        return;
    };
    let args: Vec<String> = serde_json::from_str(&json).unwrap();
    let mode = std::env::var(MODE_ENV).unwrap_or_else(|_| "ok".into());
    let key = std::env::var("LLAMA_API_KEY").unwrap_or_default();
    let port: u16 = arg(&args, "--port").unwrap().parse().unwrap();
    let alias = arg(&args, "--alias").unwrap();
    eprintln!(
        "fake llama-server: mode {} port {} alias {}",
        mode, port, alias
    );
    // Real servers can print request headers; the key must not reach the log.
    eprintln!("fake llama-server: echo [{}]", key);
    if mode == "exit" {
        eprintln!("error: failed to load model");
        std::process::exit(1);
    }
    let listener = match TcpListener::bind(("127.0.0.1", port)) {
        Ok(l) if !mode.starts_with("taken") => l,
        _ => {
            let lines: usize = mode
                .strip_prefix("taken:")
                .map_or(0, |n| n.parse().unwrap());
            // Short lines: many fit in the pipe, still unread when it exits.
            let filler = ".";
            eprint!("{}", format!("{}\n", filler).repeat(lines));
            eprintln!(
                "couldn't bind HTTP server socket, hostname: 127.0.0.1, port: {}",
                port
            );
            std::process::exit(1);
        }
    };
    let started = Instant::now();
    let load = match mode.strip_prefix("slow:") {
        Some(ms) => Duration::from_millis(ms.parse().unwrap()),
        None if mode == "hang" => Duration::from_secs(3600),
        None => Duration::ZERO,
    };
    if let Some(ms) = mode.strip_prefix("die:") {
        let ms: u64 = ms.parse().unwrap();
        std::thread::spawn(move || {
            std::thread::sleep(load + Duration::from_millis(ms));
            eprintln!("fake llama-server: crashing");
            std::process::exit(3);
        });
    }
    println!("main: server is listening on http://127.0.0.1:{}", port);
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            continue;
        };
        let (mode, key, alias) = (mode.clone(), key.clone(), alias.clone());
        if FROZEN.load(Ordering::SeqCst) {
            hold(stream);
            continue;
        }
        let ready = started.elapsed() >= load;
        if let Some(ms) = mode.strip_prefix("mute:") {
            if started.elapsed() >= load + Duration::from_millis(ms.parse().unwrap()) {
                drop(stream);
                continue;
            }
        }
        if let Some((at, len)) = mode.strip_prefix("blip:").and_then(|b| b.split_once(':')) {
            let at = load + Duration::from_millis(at.parse().unwrap());
            let until = at + Duration::from_millis(len.parse().unwrap());
            if (at..until).contains(&started.elapsed()) {
                drop(stream);
                continue;
            }
        }
        std::thread::spawn(move || handle(stream, &mode, &key, &alias, ready));
    }
}

fn handle(stream: TcpStream, mode: &str, key: &str, alias: &str, ready: bool) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    let mut parts = line.split_whitespace();
    let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let (method, path) = (method.to_string(), path.to_string());
    let mut auth = String::new();
    let mut len = 0usize;
    loop {
        let mut h = String::new();
        if reader.read_line(&mut h).is_err() || h.trim().is_empty() {
            break;
        }
        let (k, v) = h.split_once(':').unwrap_or((&h, ""));
        match k.trim().to_ascii_lowercase().as_str() {
            "authorization" => auth = v.trim().to_string(),
            "content-length" => len = v.trim().parse().unwrap_or(0),
            _ => {}
        }
    }
    let mut body = vec![0u8; len];
    let _ = reader.read_exact(&mut body);
    let authed = auth == format!("Bearer {}", key);
    if path == "/health" {
        if let Ok(log) = std::env::var(HEALTH_LOG_ENV) {
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log)
                .unwrap();
            f.write_all(b"health\n").unwrap();
        }
    }
    let (status, text) = match (method.as_str(), path.as_str()) {
        ("GET", "/health") if ready => (200, r#"{"status":"ok"}"#.to_string()),
        // llama-server b11945 answers every request like this while the model loads.
        _ if !ready => (503, LOADING_BODY.to_string()),
        _ if !authed => (
            401,
            r#"{"error":{"message":"Invalid API Key"}}"#.to_string(),
        ),
        ("GET", "/v1/models") if mode == "dieonmodels" => {
            eprintln!("fake llama-server: crashing");
            std::process::exit(3);
        }
        ("GET", "/v1/models") => {
            let id = if mode == "wrongalias" { "other" } else { alias };
            (
                200,
                format!(r#"{{"object":"list","data":[{{"id":"{}"}}]}}"#, id),
            )
        }
        ("POST", "/v1/chat/completions") if mode == "freeze" => {
            FROZEN.store(true, Ordering::SeqCst);
            std::thread::sleep(Duration::from_secs(3600));
            return;
        }
        ("POST", "/v1/chat/completions") if mode.starts_with("oneslot:") => {
            let _slot = SLOT.lock().unwrap_or_else(|e| e.into_inner());
            if !SLOW_ONE_SEEN.swap(true, Ordering::SeqCst) {
                let ms: u64 = mode["oneslot:".len()..].parse().unwrap();
                let until = Instant::now() + Duration::from_millis(ms);
                let mut probe = stream.try_clone().unwrap();
                probe
                    .set_read_timeout(Some(Duration::from_millis(20)))
                    .unwrap();
                while Instant::now() < until {
                    match probe.read(&mut [0u8; 1]) {
                        Ok(0) => return, // the client went away
                        Ok(_) => {}
                        Err(e)
                            if matches!(
                                e.kind(),
                                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                            ) => {}
                        Err(_) => return,
                    }
                }
            }
            (
                200,
                format!(
                    r#"{{"choices":[{{"message":{{"role":"assistant","content":"OK from {} pid {}"}}}}]}}"#,
                    alias,
                    std::process::id()
                ),
            )
        }
        ("POST", "/v1/chat/completions") if mode == "badchat" => {
            (500, r#"{"error":{"message":"broken"}}"#.to_string())
        }
        ("POST", "/v1/chat/completions") => {
            if let Some(ms) = mode.strip_prefix("slowchat:") {
                std::thread::sleep(Duration::from_millis(ms.parse().unwrap()));
            }
            (
                200,
                format!(
                    r#"{{"choices":[{{"message":{{"role":"assistant","content":"OK from {} pid {}"}}}}]}}"#,
                    alias,
                    std::process::id()
                ),
            )
        }
        _ => (404, "{}".to_string()),
    };
    let mut out = stream;
    let _ = write!(
        out,
        "HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        status,
        text.len(),
        text
    );
}
