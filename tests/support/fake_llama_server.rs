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
//! - `notsupported`: chat answers HTTP 501 "Infill is not supported by this model".
//! - `mismatch`: chat and `/v1/systemone` answer HTTP 501 with b11945's
//!   "decision model without text generation, use /v1/systemone".
//! - `slowchat:<ms>`: chat requests answer after that long.
//! - `tricklechat:<ms>`: chat requests get a reply head, then one byte every `<ms>`,
//!   never ending (a client must give up on its own).
//! - `oneslot:<ms>`: like llama-server with `--parallel 1`: chat requests are answered
//!   one at a time, and the first takes that long, unless its client goes away (the
//!   task is then dropped and the slot freed).
//! - `freeze`: works until the first chat request; from then on nothing is answered,
//!   not even `/health` (connections are held open), and nothing is printed.
//!
//! With `AIFM_FAKE_HEALTH_LOG` set, every `/health` request appends a line to that
//! file before it is answered. With `AIFM_FAKE_REQUEST_LOG` set, every other request
//! appends `METHOD path` to that file.
//!
//! With `AIFM_FAKE_CHAT` set, an ordinary chat request (not classify JSON) is answered
//! with that text instead of "OK from …", and with `AIFM_FAKE_BODY_LOG` set its body
//! is appended to that file as one line.
//!
//! `POST /v1/systemone` (b11945's decision API) answers as `AIFM_FAKE_DECIDE` says;
//! unset, it is 404 like a server without the route:
//!
//! - `pick:<option>`: every question chooses that option with confidence 0.9.
//! - `first`: every question chooses its first option (keys sorted) with 0.9.
//! - `low:<option>`: like `pick`, with confidence 0.3.
//! - `outside`: every question chooses `Not/A/Folder`, which was not offered.
//! - `garbage`: 200 with a body that is not JSON.
//! - `dieafter:<n>`: like `first` for `n` requests; at the next one the server exits
//!   without answering.
//! - `slowpick:<ms>:<option>`: like `pick`, each answer sent that long after the
//!   request (which is logged at once).
//!
//! A chat request whose user message is classify JSON (`folders` and `files`) gets,
//! in prose and a code fence, every file id mapped to the first folder.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static FROZEN: AtomicBool = AtomicBool::new(false);
static SLOT: std::sync::Mutex<()> = std::sync::Mutex::new(());
static SLOW_ONE_SEEN: AtomicBool = AtomicBool::new(false);
static DECIDED: AtomicUsize = AtomicUsize::new(0);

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

/// What llama-server b11945 answers (HTTP 501) when a text-generation task is sent
/// to a decision model that cannot generate text.
pub const ENDPOINT_MISMATCH_BODY: &str = r#"{"error":{"code":501,"message":"This model is a decision model without text generation, use /v1/systemone","type":"not_supported_error"}}"#;

pub const ARGS_ENV: &str = "AIFM_FAKE_ARGS";
pub const MODE_ENV: &str = "AIFM_FAKE_MODE";
pub const HEALTH_LOG_ENV: &str = "AIFM_FAKE_HEALTH_LOG";
pub const REQUEST_LOG_ENV: &str = "AIFM_FAKE_REQUEST_LOG";
pub const DECIDE_ENV: &str = "AIFM_FAKE_DECIDE";
pub const CHAT_ENV: &str = "AIFM_FAKE_CHAT";
/// With [`CHAT_ENV`]: the answer to a chat that sends a refused answer back (its
/// body says "refused your previous answer").
pub const CHAT_AGAIN_ENV: &str = "AIFM_FAKE_CHAT_AGAIN";
pub const BODY_LOG_ENV: &str = "AIFM_FAKE_BODY_LOG";

fn append(log_env: &str, line: &str) {
    if let Ok(log) = std::env::var(log_env) {
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .unwrap();
        f.write_all(format!("{}\n", line).as_bytes()).unwrap();
    }
}

/// The `/v1/systemone` answer for `body` (see the module docs), or `None` for 404.
fn decide(body: &[u8]) -> Option<(u16, String)> {
    let mode = std::env::var(DECIDE_ENV).ok()?;
    if mode == "garbage" {
        return Some((200, r#"{"answers": {"#.to_string()));
    }
    // Too many requests; the answer says to retry after 2 s.
    if mode == "busy" {
        return Some((429, r#"{"error":{"message":"busy"}}"#.to_string()));
    }
    // No decision API, answered after a pause.
    if let Some(ms) = mode.strip_prefix("slow404:") {
        std::thread::sleep(Duration::from_millis(ms.parse().ok()?));
        return None;
    }
    let n = DECIDED.fetch_add(1, Ordering::SeqCst);
    if let Some(max) = mode.strip_prefix("dieafter:") {
        if n >= max.parse().unwrap() {
            eprintln!("fake llama-server: crashing");
            std::process::exit(3);
        }
    }
    let mode = match mode.strip_prefix("slowpick:") {
        Some(rest) => {
            let (ms, option) = rest.split_once(':')?;
            std::thread::sleep(Duration::from_millis(ms.parse().ok()?));
            format!("pick:{option}")
        }
        None => mode,
    };
    let req: serde_json::Value = serde_json::from_slice(body).ok()?;
    let mut answers = serde_json::Map::new();
    for (id, q) in req["questions"].as_object()? {
        let first = q["criteria"].as_object()?.keys().next()?.clone();
        let (choice, conf) = match mode.split_once(':') {
            Some(("pick", o)) => (o.to_string(), 0.9),
            Some(("low", o)) => (o.to_string(), 0.3),
            _ if mode == "outside" => ("Not/A/Folder".to_string(), 0.95),
            _ => (first, 0.9),
        };
        answers.insert(
            id.clone(),
            serde_json::json!({
                "type": "choice",
                "choice": choice,
                "probabilities": { choice.clone(): conf },
                "confidence": conf,
            }),
        );
    }
    let out = serde_json::json!({
        "model": "classify",
        "answers": answers,
        "usage": {"input_tokens": 100, "output_tokens": 0},
    });
    Some((200, out.to_string()))
}

/// A chat answer for classify JSON (see the module docs), or `None` for other chats.
fn classify_chat(body: &[u8]) -> Option<String> {
    let req: serde_json::Value = serde_json::from_slice(body).ok()?;
    let user = req["messages"]
        .as_array()?
        .iter()
        .rev()
        .find(|m| m["role"] == "user")?;
    let user: serde_json::Value = serde_json::from_str(user["content"].as_str()?).ok()?;
    let folder = user["folders"].as_array()?.first()?.as_str()?.to_string();
    let mut answers = serde_json::Map::new();
    for f in user["files"].as_array()? {
        answers.insert(f["id"].as_str()?.to_string(), folder.clone().into());
    }
    let text = format!(
        "Here you go:\n```json\n{}\n```",
        serde_json::json!({ "answers": answers })
    );
    Some(
        serde_json::json!({"choices":[{"message":{"role":"assistant","content":text}}]})
            .to_string(),
    )
}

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
        append(HEALTH_LOG_ENV, "health");
    } else {
        append(REQUEST_LOG_ENV, &format!("{} {}", method, path));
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
        ("POST", "/v1/chat/completions" | "/v1/completions" | "/completion" | "/v1/systemone")
            if mode == "mismatch" =>
        {
            (501, ENDPOINT_MISMATCH_BODY.to_string())
        }
        ("POST", "/v1/systemone") => match decide(&body) {
            Some(reply) => reply,
            None => (404, "{}".to_string()),
        },
        ("POST", "/v1/chat/completions") if classify_chat(&body).is_some() => {
            (200, classify_chat(&body).unwrap())
        }
        ("POST", "/v1/chat/completions") if mode.starts_with("tricklechat:") => {
            let ms: u64 = mode["tricklechat:".len()..].parse().unwrap();
            let mut out = stream;
            let _ = write!(out, "HTTP/1.1 200 X\r\nContent-Type: application/json\r\n");
            while out.write_all(b" ").and_then(|()| out.flush()).is_ok() {
                std::thread::sleep(Duration::from_millis(ms));
            }
            return;
        }
        ("POST", "/v1/chat/completions") if mode == "badchat" => {
            (500, r#"{"error":{"message":"broken"}}"#.to_string())
        }
        ("POST", "/v1/chat/completions") if mode == "notsupported" => (
            501,
            r#"{"error":{"code":501,"message":"Infill is not supported by this model","type":"not_supported_error"}}"#.to_string(),
        ),
        ("POST", "/v1/chat/completions") if std::env::var(CHAT_ENV).is_ok() => {
            append(BODY_LOG_ENV, &String::from_utf8_lossy(&body));
            if mode == "busychat" {
                return answer(stream, 429, r#"{"error":{"message":"busy"}}"#);
            }
            if let Some(ms) = mode.strip_prefix("slowchat:") {
                std::thread::sleep(Duration::from_millis(ms.parse().unwrap()));
            }
            let again = String::from_utf8_lossy(&body).contains("refused your previous answer");
            let text = match std::env::var(CHAT_AGAIN_ENV) {
                Ok(t) if again => t,
                _ => std::env::var(CHAT_ENV).unwrap(),
            };
            (
                200,
                serde_json::json!({"choices":[{"message":{"role":"assistant","content":text}}]})
                    .to_string(),
            )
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
        ("POST", "/v1/embeddings") => (
            200,
            r#"{"data":[{"index":0,"embedding":[1.0,0.0]}]}"#.to_string(),
        ),
        _ => (404, "{}".to_string()),
    };
    answer(stream, status, &text);
}

/// Writes the reply; a 429 says to retry after 2 s.
fn answer(stream: TcpStream, status: u16, text: &str) {
    let mut out = stream;
    let _ = write!(
        out,
        "HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n{}\r\n{}",
        status,
        text.len(),
        if status == 429 { "Retry-After: 2\r\n" } else { "" },
        text
    );
}
