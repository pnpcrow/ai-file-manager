//! The OpenAI-compatible client against a fake HTTP server.

use ai_file_manager::ai_connection::{
    endpoint_url, is_loopback, test_connection, turn_off_unsupported, AiEndpoint, AiError,
    AiFeature, Capabilities, ChatRequest, ConnectionHealth, ConnectionTarget, Halt,
    OpenAiCompatClient, SendGuard, StepOutcome, TestStep, ThinkingOff, DISCONNECT_FOR,
    FAILURES_TO_DISCONNECT, GUARD_POLL,
};
use ai_file_manager::config::{AppConfig, ConnectionPreset};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const KEY: &str = "sk-TESTKEY-0123456789abcdef";

/// One request the fake server saw.
#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path: String,
    head: String,
    body: serde_json::Value,
}

/// An answer: status line, extra headers, body.
type Reply = (&'static str, Vec<(&'static str, String)>, String);

/// A server that answers each request with `route(method, path)`; `None` never answers.
fn fake_server(
    route: impl Fn(&str, &str) -> Option<Reply> + Send + 'static,
) -> (String, Arc<Mutex<Vec<Seen>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            let mut reader = BufReader::new(stream);
            let mut head = String::new();
            let mut len = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap_or(0);
                }
                head.push_str(&line);
            }
            let mut buf = vec![0u8; len];
            let _ = reader.read_exact(&mut buf);
            let first = head.lines().next().unwrap_or("").to_string();
            let mut parts = first.split(' ');
            let method = parts.next().unwrap_or("").to_string();
            let path = parts.next().unwrap_or("").to_string();
            log.lock().unwrap().push(Seen {
                method: method.clone(),
                path: path.clone(),
                head: head.clone(),
                body: serde_json::from_slice(&buf).unwrap_or(serde_json::Value::Null),
            });
            let mut stream = reader.into_inner();
            match route(&method, &path) {
                Some((status, headers, body)) => {
                    let mut out = format!(
                        "HTTP/1.1 {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
                        status,
                        body.len()
                    );
                    for (k, v) in headers {
                        out.push_str(&format!("{}: {}\r\n", k, v));
                    }
                    out.push_str("\r\n");
                    out.push_str(&body);
                    let _ = stream.write_all(out.as_bytes());
                }
                // Hold the connection open without answering.
                None => {
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_secs(10));
                        drop(stream);
                    });
                }
            }
        }
    });
    (base, seen)
}

fn ok(body: &str) -> Option<Reply> {
    Some(("200 OK", Vec::new(), body.to_string()))
}

fn chat_ok() -> Option<Reply> {
    ok(r#"{"choices":[{"message":{"role":"assistant","content":"OK"}}]}"#)
}

fn target(base: &str, key: &str) -> ConnectionTarget {
    ConnectionTarget {
        id: "c1".to_string(),
        name: "test".to_string(),
        base_url: base.to_string(),
        model: "m-1".to_string(),
        key: key.into(),
        timeout: Duration::from_secs(5),
        thinking_off: ThinkingOff::None,
        temperature: Some(0.2),
        max_tokens: None,
        caps: Capabilities::default(),
    }
}

fn hello() -> ChatRequest {
    ChatRequest {
        system: "sys".to_string(),
        user: "hi".to_string(),
        image_data_url: None,
        max_tokens: None,
        json_schema: None,
    }
}

#[test]
fn endpoint_urls_follow_the_base_url() {
    let cases = [
        (
            "http://localhost:11434/v1",
            "http://localhost:11434/v1/chat/completions",
        ),
        (
            "http://localhost:11434/v1/",
            "http://localhost:11434/v1/chat/completions",
        ),
        (
            "http://localhost:1234",
            "http://localhost:1234/v1/chat/completions",
        ),
        (
            "https://api.example.com/v1/chat/completions",
            "https://api.example.com/v1/chat/completions",
        ),
        (
            "https://generativelanguage.googleapis.com/v1beta/openai",
            "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions",
        ),
    ];
    for (base, want) in cases {
        assert_eq!(endpoint_url(base, "chat/completions"), want, "{}", base);
    }
    assert_eq!(
        endpoint_url("https://api.example.com/v1/chat/completions", "models"),
        "https://api.example.com/v1/models"
    );
}

#[test]
fn loopback_servers_are_not_external() {
    for base in [
        "http://localhost:11434/v1",
        "http://127.0.0.1:9931/v1",
        "http://[::1]:8080/v1",
        "http://127.1:8080/v1",
        "HTTP://LocalHost:11434/v1",
    ] {
        assert!(is_loopback(base), "{}", base);
    }
    for base in [
        "http://192.168.0.10:11434/v1",
        "https://api.openai.com/v1",
        "http://localhost.example.com/v1",
        // The system resolver may send these anywhere.
        "http://llm.localhost/v1",
        "http://localhost.localhost/v1",
        // ureq connects to evil.com here (`\` ends the authority), not localhost.
        "http://evil.com\\@localhost:11434/v1",
        "localhost:11434/v1",
        "",
    ] {
        assert!(!is_loopback(base), "{}", base);
    }
}

#[test]
fn the_key_goes_in_a_bearer_header_only_when_set() {
    let (base, seen) = fake_server(|_, _| chat_ok());
    let client = OpenAiCompatClient::new(target(&base, KEY));
    assert_eq!(client.chat(&hello()).unwrap(), "OK");
    let client = OpenAiCompatClient::new(target(&base, ""));
    assert_eq!(client.chat(&hello()).unwrap(), "OK");

    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].method, "POST");
    assert_eq!(seen[0].path, "/v1/chat/completions");
    assert!(
        seen[0]
            .head
            .contains(&format!("Authorization: Bearer {}", KEY)),
        "{}",
        seen[0].head
    );
    assert!(!seen[0].path.contains(KEY));
    assert!(
        !seen[1].head.to_ascii_lowercase().contains("authorization"),
        "{}",
        seen[1].head
    );
    assert_eq!(seen[0].body["model"], "m-1");
    assert_eq!(seen[0].body["messages"][0]["content"], "sys");
    assert_eq!(seen[0].body["messages"][1]["content"], "hi");
}

#[test]
fn a_json_schema_is_sent_as_the_response_format() {
    let (base, seen) = fake_server(|_, _| chat_ok());
    let client = OpenAiCompatClient::new(target(&base, ""));
    let schema = serde_json::json!({ "type": "object", "properties": {} });
    let req = ChatRequest {
        json_schema: Some(schema.clone()),
        ..hello()
    };
    client.chat(&req).unwrap();
    client.chat(&hello()).unwrap();
    let seen = seen.lock().unwrap();
    let rf = &seen[0].body["response_format"];
    assert_eq!(rf["type"], "json_schema");
    assert_eq!(rf["json_schema"]["schema"], schema);
    assert!(seen[1].body.get("response_format").is_none());
}

#[test]
fn thinking_off_and_temperature_fields_follow_the_connection() {
    let (base, seen) = fake_server(|_, _| chat_ok());
    let mut t = target(&base, "");
    t.thinking_off = ThinkingOff::ReasoningEffortNone;
    OpenAiCompatClient::new(t.clone()).chat(&hello()).unwrap();
    t.thinking_off = ThinkingOff::ChatTemplateKwargs;
    t.temperature = None;
    OpenAiCompatClient::new(t.clone()).chat(&hello()).unwrap();
    t.thinking_off = ThinkingOff::None;
    OpenAiCompatClient::new(t).chat(&hello()).unwrap();

    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].body["reasoning_effort"], "none");
    assert!(seen[0].body.get("chat_template_kwargs").is_none());
    assert!((seen[0].body["temperature"].as_f64().unwrap() - 0.2).abs() < 1e-6);
    assert_eq!(
        seen[1].body["chat_template_kwargs"]["enable_thinking"],
        false
    );
    assert!(seen[1].body.get("reasoning_effort").is_none());
    assert!(seen[1].body.get("temperature").is_none());
    assert!(seen[2].body.get("reasoning_effort").is_none());
    assert!(seen[2].body.get("chat_template_kwargs").is_none());
}

#[test]
fn presets_fill_their_defaults_and_anthropic_sends_no_temperature() {
    let mut cfg = AppConfig::default();
    let anthropic = cfg.ai.add_connection(ConnectionPreset::Anthropic);
    let llama = cfg.ai.add_connection(ConnectionPreset::LlamaServer);
    let ollama = cfg.ai.add_connection(ConnectionPreset::Ollama);
    let second = cfg.ai.add_connection(ConnectionPreset::Ollama);

    let t = cfg.ai.connection_target(&anthropic).unwrap();
    assert_eq!(t.temperature, None);
    assert!(t.caps.vision && !t.caps.embeddings);
    assert!(cfg.ai.connection(&anthropic).unwrap().is_external());

    let t = cfg.ai.connection_target(&llama).unwrap();
    assert_eq!(t.base_url, "http://127.0.0.1:9931/v1");
    assert_eq!(t.thinking_off, ThinkingOff::ChatTemplateKwargs);
    assert_eq!(t.temperature, Some(cfg.ai.temperature));
    assert_eq!(t.timeout, Duration::from_secs(60));

    let o = cfg.ai.connection(&ollama).unwrap();
    assert_eq!(o.base_url, "http://localhost:11434/v1");
    assert!(o.caps.embeddings && !o.is_external());
    assert!(o.consent.is_empty(), "a new connection has no consent");
    assert!(o.has_consent(AiFeature::Script), "none needed on this PC");
    assert!(!cfg
        .ai
        .connection(&anthropic)
        .unwrap()
        .has_consent(AiFeature::Script));
    assert_ne!(ollama, second);
    assert_ne!(
        cfg.ai.connection(&second).unwrap().name,
        cfg.ai.connection(&ollama).unwrap().name
    );
}

#[test]
fn http_errors_map_to_kinds_and_the_key_is_redacted_from_bodies() {
    let (base, _) = fake_server(|_, path| {
        let echo = format!(r#"{{"error":"bad key {} for {}"}}"#, KEY, path);
        let status = match path {
            "/a/v1/chat/completions" => "401 Unauthorized",
            "/b/v1/chat/completions" => "404 Not Found",
            "/c/v1/chat/completions" => "400 Bad Request",
            "/d/v1/chat/completions" => "503 Service Unavailable",
            _ => "403 Forbidden",
        };
        Some((status, Vec::new(), echo))
    });
    let host = base.trim_end_matches("/v1");
    let call = |prefix: &str| {
        OpenAiCompatClient::new(target(&format!("{}/{}/v1", host, prefix), KEY))
            .chat(&hello())
            .unwrap_err()
    };
    let errs = [call("a"), call("b"), call("c"), call("d"), call("e")];
    assert!(matches!(errs[0], AiError::Auth { status: 401, .. }));
    assert!(matches!(errs[1], AiError::Unsupported { status: 404, .. }));
    assert!(matches!(errs[2], AiError::Rejected { status: 400, .. }));
    assert!(matches!(errs[3], AiError::Server { status: 503, .. }));
    assert!(matches!(errs[4], AiError::Auth { status: 403, .. }));
    for e in &errs {
        for text in [
            e.message(ai_file_manager::config::Language::Korean),
            e.message(ai_file_manager::config::Language::English),
            format!("{:?}", e),
        ] {
            assert!(!text.contains(KEY), "key leaked: {}", text);
            assert!(text.contains("bad key"), "body kept: {}", text);
        }
    }
    assert!(errs[0]
        .message(ai_file_manager::config::Language::Korean)
        .contains("키 확인"));
}

#[test]
fn a_long_error_body_is_redacted_before_it_is_cut() {
    // The key straddles the cut, so cutting first would leave part of it.
    let (base, _) = fake_server(|_, _| {
        let body = format!("{}{}{}", "x".repeat(290), KEY, "y".repeat(50));
        Some(("500 Internal Server Error", Vec::new(), body))
    });
    let err = OpenAiCompatClient::new(target(&base, KEY))
        .chat(&hello())
        .unwrap_err();
    let text = err.message(ai_file_manager::config::Language::English);
    assert!(!text.contains(&KEY[..7]), "part of the key left: {}", text);
    assert!(text.chars().count() < 400, "{}", text);
}

#[test]
fn a_server_that_never_answers_times_out() {
    let (base, _) = fake_server(|_, _| None);
    let mut t = target(&base, "");
    t.timeout = Duration::from_millis(300);
    let started = Instant::now();
    let err = OpenAiCompatClient::new(t).chat(&hello()).unwrap_err();
    assert!(matches!(err, AiError::Timeout(_)), "{:?}", err);
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_429_waits_for_retry_after_once() {
    let calls = Arc::new(Mutex::new(0));
    let n = calls.clone();
    let (base, _) = fake_server(move |_, _| {
        let mut n = n.lock().unwrap();
        *n += 1;
        if *n == 1 {
            Some((
                "429 Too Many Requests",
                vec![("Retry-After", "2".to_string())],
                String::new(),
            ))
        } else {
            chat_ok()
        }
    });
    let client = OpenAiCompatClient::new(target(&base, ""));
    let health = ConnectionHealth::default();
    let slept = Mutex::new(Vec::new());
    let out = health.run(
        "c1",
        || client.chat(&hello()),
        |d| slept.lock().unwrap().push(d),
    );
    assert_eq!(out.unwrap(), "OK");
    assert_eq!(*slept.lock().unwrap(), vec![Duration::from_secs(2)]);
    assert_eq!(*calls.lock().unwrap(), 2);

    // A second 429 is not retried again; a 401 is never retried.
    let health = ConnectionHealth::default();
    let mut tries = 0;
    let out: Result<(), _> = health.run(
        "c1",
        || {
            tries += 1;
            Err(AiError::RateLimited {
                retry_after: Some(Duration::from_secs(1)),
                body: String::new(),
            })
        },
        |_| {},
    );
    assert!(matches!(out, Err(AiError::RateLimited { .. })));
    assert_eq!(tries, 2);
    let mut tries = 0;
    let _: Result<(), _> = health.run(
        "c1",
        || {
            tries += 1;
            Err(AiError::Auth {
                status: 401,
                body: String::new(),
            })
        },
        |_| panic!("no wait for a 401"),
    );
    assert_eq!(tries, 1);
}

fn busy() -> Result<(), AiError> {
    Err(AiError::RateLimited {
        retry_after: Some(Duration::from_secs(1)),
        body: String::new(),
    })
}

#[test]
fn a_guarded_send_checks_consent_and_cancel_before_every_try() {
    let (cancel, revoked) = (AtomicBool::new(false), AtomicBool::new(false));
    let guard = SendGuard {
        cancel: &cancel,
        consent_revoked: &revoked,
    };
    let health = ConnectionHealth::default();

    // Stopped before the first send: nothing is sent and nothing counts as a failure.
    for (c, r, halt) in [
        (true, false, Halt::Cancelled),
        (false, true, Halt::ConsentRevoked),
        (true, true, Halt::ConsentRevoked),
    ] {
        cancel.store(c, Ordering::SeqCst);
        revoked.store(r, Ordering::SeqCst);
        for _ in 0..FAILURES_TO_DISCONNECT {
            let out = health.run_guarded("c1", &guard, || -> Result<(), _> { panic!() }, |_| {});
            assert_eq!(out, Err(AiError::Stopped(halt)));
        }
    }
    assert!(health.disconnected_for("c1", Instant::now()).is_none());
    cancel.store(false, Ordering::SeqCst);
    revoked.store(false, Ordering::SeqCst);

    // A 429 wait is slept in short steps; a revoke in the first ends it, unsent.
    let mut tries = 0;
    let slept = Mutex::new(Vec::new());
    let out = health.run_guarded(
        "c1",
        &guard,
        || {
            tries += 1;
            busy()
        },
        |d| {
            slept.lock().unwrap().push(d);
            revoked.store(true, Ordering::SeqCst);
        },
    );
    assert_eq!(out, Err(AiError::Stopped(Halt::ConsentRevoked)));
    assert_eq!(
        (tries, slept.lock().unwrap().clone()),
        (1, vec![GUARD_POLL])
    );

    // A cancel in the last step still keeps the retry unsent.
    revoked.store(false, Ordering::SeqCst);
    let mut tries = 0;
    let total = Mutex::new(Duration::ZERO);
    let out = health.run_guarded(
        "c1",
        &guard,
        || {
            tries += 1;
            busy()
        },
        |d| {
            let mut t = total.lock().unwrap();
            *t += d;
            if *t == Duration::from_secs(1) {
                cancel.store(true, Ordering::SeqCst);
            }
        },
    );
    assert_eq!(out, Err(AiError::Stopped(Halt::Cancelled)));
    assert_eq!((tries, *total.lock().unwrap()), (1, Duration::from_secs(1)));

    // Nothing set: the retry goes out once after the whole wait, as without a guard.
    cancel.store(false, Ordering::SeqCst);
    let mut tries = 0;
    let total = Mutex::new(Duration::ZERO);
    let out = health.run_guarded(
        "c1",
        &guard,
        || {
            tries += 1;
            busy()
        },
        |d| *total.lock().unwrap() += d,
    );
    assert!(matches!(out, Err(AiError::RateLimited { .. })));
    assert_eq!((tries, *total.lock().unwrap()), (2, Duration::from_secs(1)));
}

#[test]
fn a_429_whose_retry_a_stop_cut_short_still_counts_as_a_failure() {
    let (cancel, revoked) = (AtomicBool::new(false), AtomicBool::new(false));
    let guard = SendGuard {
        cancel: &cancel,
        consent_revoked: &revoked,
    };
    let health = ConnectionHealth::default();
    let stop_in_the_wait = || {
        revoked.store(false, Ordering::SeqCst);
        let out = health.run_guarded("c1", &guard, busy, |_| {
            revoked.store(true, Ordering::SeqCst)
        });
        assert_eq!(out, Err(AiError::Stopped(Halt::ConsentRevoked)));
    };
    // The server did answer 429: like any 429 it counts toward a disconnect.
    for _ in 0..FAILURES_TO_DISCONNECT - 1 {
        stop_in_the_wait();
    }
    assert!(health.disconnected_for("c1", Instant::now()).is_none());
    stop_in_the_wait();
    assert!(health.disconnected_for("c1", Instant::now()).is_some());
}

#[test]
fn a_revoke_during_a_real_429_wait_ends_it_at_once() {
    let calls = Arc::new(Mutex::new(0));
    let n = calls.clone();
    let (base, _) = fake_server(move |_, _| {
        *n.lock().unwrap() += 1;
        Some((
            "429 Too Many Requests",
            vec![("Retry-After", "5".to_string())],
            String::new(),
        ))
    });
    let client = OpenAiCompatClient::new(target(&base, ""));
    let (cancel, revoked) = (AtomicBool::new(false), AtomicBool::new(false));
    let guard = SendGuard {
        cancel: &cancel,
        consent_revoked: &revoked,
    };
    let started = Instant::now();
    let out = std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_millis(300));
            revoked.store(true, Ordering::SeqCst);
        });
        ConnectionHealth::default().run_guarded(
            "c1",
            &guard,
            || client.chat(&hello()),
            std::thread::sleep,
        )
    });
    assert_eq!(out, Err(AiError::Stopped(Halt::ConsentRevoked)));
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(*calls.lock().unwrap(), 1);
}

#[test]
fn repeated_failures_disconnect_until_reconnect() {
    let health = ConnectionHealth::default();
    let fail = || -> Result<(), AiError> { Err(AiError::Connect("refused".to_string())) };
    for _ in 0..FAILURES_TO_DISCONNECT - 1 {
        let _ = health.run("c1", fail, |_| {});
    }
    assert!(health.disconnected_for("c1", Instant::now()).is_none());
    let _ = health.run("c1", fail, |_| {});
    let left = health.disconnected_for("c1", Instant::now()).unwrap();
    assert!(left <= DISCONNECT_FOR && left > DISCONNECT_FOR - Duration::from_secs(5));

    // While disconnected nothing is sent.
    let mut called = false;
    let out = health.run(
        "c1",
        || {
            called = true;
            Ok(())
        },
        |_| {},
    );
    assert!(matches!(out, Err(AiError::Disconnected { .. })));
    assert!(!called);
    assert!(health.disconnected_for("other", Instant::now()).is_none());
    assert!(health
        .disconnected_for("c1", Instant::now() + DISCONNECT_FOR)
        .is_none());

    health.reconnect("c1");
    assert!(health.run("c1", || Ok(()), |_| {}).is_ok());

    // A success in between starts the count again.
    for _ in 0..FAILURES_TO_DISCONNECT - 1 {
        let _ = health.run("c1", fail, |_| {});
    }
    let _ = health.run("c1", || Ok(()), |_| {});
    let _ = health.run("c1", fail, |_| {});
    assert!(health.disconnected_for("c1", Instant::now()).is_none());
}

#[test]
fn a_connection_test_sets_the_flags_the_server_supports() {
    let (base, seen) = fake_server(|_, path| match path {
        "/v1/models" => ok(
            r#"{"data":[{"id":"m-1","architecture":{"input_modalities":["text","image"]}},{"id":"m-2"}]}"#,
        ),
        "/v1/chat/completions" => chat_ok(),
        "/v1/embeddings" => ok(r#"{"data":[{"embedding":[0.1,0.2,0.3]}]}"#),
        _ => Some(("501 Not Implemented", Vec::new(), String::new())),
    });
    let report = test_connection(
        &OpenAiCompatClient::new(target(&base, "")),
        ai_file_manager::config::Language::English,
    );
    assert!(report.caps.tested);
    assert!(report.caps.chat && report.caps.vision && report.caps.embeddings);
    assert!(!report.caps.systemone);
    assert_eq!(report.caps.embedding_dim, Some(3));
    assert_eq!(report.models, vec!["m-1", "m-2"]);
    assert!(!report.auth_failed);
    assert!(matches!(
        report.steps.last(),
        Some((TestStep::SystemOne, StepOutcome::Unsupported(_)))
    ));
    let seen = seen.lock().unwrap();
    let image = seen
        .iter()
        .find(|s| s.body["messages"][1]["content"].is_array())
        .expect("image step sent");
    assert_eq!(image.body["messages"][1]["content"][1]["type"], "image_url");
}

#[test]
fn a_connection_test_turns_off_what_fails_and_stops_on_a_bad_key() {
    let (base, _) = fake_server(|_, path| match path {
        "/v1/models" => Some(("404 Not Found", Vec::new(), String::new())),
        "/v1/chat/completions" => chat_ok(),
        "/v1/systemone" => ok(r#"{"answers":{"q":true}}"#),
        _ => Some(("404 Not Found", Vec::new(), String::new())),
    });
    let mut t = target(&base, "");
    t.caps.vision = true;
    t.caps.embeddings = true;
    let report = test_connection(
        &OpenAiCompatClient::new(t),
        ai_file_manager::config::Language::English,
    );
    // The chat step answers for the image too here (a server ignoring images).
    assert!(report.caps.chat && report.caps.systemone);
    assert!(!report.caps.embeddings, "404 turns embeddings off");
    assert_eq!(report.caps.embedding_dim, None);
    assert!(report.models.is_empty());

    let (base, seen) = fake_server(|_, _| Some(("401 Unauthorized", Vec::new(), String::new())));
    let report = test_connection(
        &OpenAiCompatClient::new(target(&base, KEY)),
        ai_file_manager::config::Language::English,
    );
    assert!(report.auth_failed);
    assert_eq!(seen.lock().unwrap().len(), 1, "stops after the first step");
    assert!(report.steps[1..]
        .iter()
        .all(|(_, o)| *o == StepOutcome::Skipped));
    assert!(!report.caps.tested, "caps unchanged");
}

#[test]
fn real_calls_turn_off_unsupported_features_only() {
    let mut caps = Capabilities {
        vision: true,
        embeddings: true,
        ..Capabilities::default()
    };
    let not_found = AiError::Unsupported {
        status: 404,
        body: String::new(),
    };
    let bad = AiError::Rejected {
        status: 400,
        body: String::new(),
    };
    let down = AiError::Server {
        status: 503,
        body: String::new(),
    };
    assert!(!turn_off_unsupported(&mut caps, AiFeature::Embed, &down));
    assert!(caps.embeddings);
    assert!(turn_off_unsupported(
        &mut caps,
        AiFeature::Embed,
        &not_found
    ));
    assert!(!caps.embeddings);
    assert!(turn_off_unsupported(&mut caps, AiFeature::Vision, &bad));
    assert!(!caps.vision);
    assert!(!turn_off_unsupported(
        &mut caps,
        AiFeature::Script,
        &not_found
    ));
    assert!(caps.chat);
}

#[test]
fn features_need_the_matching_capability() {
    let mut caps = Capabilities::default();
    assert!(AiFeature::Script
        .supported_by(&caps, ai_file_manager::config::Language::Korean)
        .is_ok());
    assert!(AiFeature::Vision
        .supported_by(&caps, ai_file_manager::config::Language::Korean)
        .is_err());
    assert!(AiFeature::Embed
        .supported_by(&caps, ai_file_manager::config::Language::English)
        .is_err());
    caps.chat = false;
    assert!(AiFeature::Classify
        .supported_by(&caps, ai_file_manager::config::Language::Korean)
        .is_err());
    caps.systemone = true;
    assert!(AiFeature::Classify
        .supported_by(&caps, ai_file_manager::config::Language::Korean)
        .is_ok());
    assert!(AiFeature::Script
        .supported_by(&caps, ai_file_manager::config::Language::Korean)
        .is_err());
}

#[test]
fn the_host_checked_is_the_host_ureq_connects_to() {
    use ai_file_manager::ai_connection::url_host;
    assert_eq!(url_host("http://evil.com\\@localhost:11434/v1"), "evil.com");
    assert_eq!(url_host("http://user:pw@LOCALHOST:1/v1"), "localhost");
    assert_eq!(url_host("http://[::1]:8080/v1"), "::1");
    assert_eq!(url_host("not a url"), "");

    // The request really goes to the host before the `\`: a fake server there gets it.
    let (base, seen) = fake_server(|_, _| chat_ok());
    let authority = base
        .trim_start_matches("http://")
        .trim_end_matches("/v1")
        .to_string();
    let tricky = format!("http://{}\\@localhost:9/v1", authority);
    assert_eq!(url_host(&tricky), "127.0.0.1");
    assert!(OpenAiCompatClient::new(target(&tricky, ""))
        .chat(&hello())
        .is_ok());
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn a_connection_test_without_a_model_uses_the_first_listed_one() {
    let (base, seen) = fake_server(|_, path| match path {
        "/v1/models" => ok(r#"{"data":[{"id":"first-model"},{"id":"second"}]}"#),
        "/v1/chat/completions" => chat_ok(),
        "/v1/embeddings" => ok(r#"{"data":[{"embedding":[0.5]}]}"#),
        _ => Some(("404 Not Found", Vec::new(), String::new())),
    });
    let mut t = target(&base, "");
    t.model = String::new();
    let report = test_connection(
        &OpenAiCompatClient::new(t),
        ai_file_manager::config::Language::Korean,
    );
    assert_eq!(report.model_used, "first-model");
    assert!(report.caps.chat && report.caps.embeddings);
    let seen = seen.lock().unwrap();
    let posts: Vec<_> = seen.iter().filter(|s| s.method == "POST").collect();
    assert!(posts.len() >= 3);
    for s in posts.iter().filter(|s| !s.path.ends_with("systemone")) {
        assert_eq!(s.body["model"], "first-model", "{}", s.path);
    }
    // Step texts follow the language, after the chat step too.
    assert_eq!(report.steps[0].1, StepOutcome::Ok("모델 2개".to_string()));
    assert_eq!(report.steps[3].0, TestStep::Embeddings);
    assert_eq!(report.steps[3].1, StepOutcome::Ok("1차원".to_string()));

    // The settings copy the model into a connection that has none, never consent.
    let mut conn = ai_file_manager::config::ConnectionProfile::from_preset(
        "c1".to_string(),
        ConnectionPreset::OpenAi,
    );
    ai_file_manager::ai_settings::apply_report(&mut conn, &report);
    assert_eq!(conn.model, "first-model");
    assert!(conn.consent.is_empty(), "a test is not consent");
    assert!(!conn.has_consent(AiFeature::Script));
}

#[test]
fn a_refused_chat_in_the_test_is_shown_as_refused_and_keeps_the_chat_flag() {
    let (base, _) = fake_server(|_, path| match path {
        "/v1/models" => ok(r#"{"data":[]}"#),
        "/v1/chat/completions" => Some((
            "400 Bad Request",
            Vec::new(),
            r#"{"error":"model is required"}"#.to_string(),
        )),
        _ => Some(("404 Not Found", Vec::new(), String::new())),
    });
    let mut t = target(&base, "");
    t.model = String::new();
    let report = test_connection(
        &OpenAiCompatClient::new(t),
        ai_file_manager::config::Language::English,
    );
    let chat = &report.steps[1];
    assert_eq!(chat.0, TestStep::Chat);
    match &chat.1 {
        StepOutcome::Rejected(text) => {
            assert!(text.contains("refused the request"), "{}", text);
            assert!(!text.contains("does not support"), "{}", text);
        }
        other => panic!("{:?}", other),
    }
    assert!(report.caps.chat, "a 400 does not turn chat off");
    assert!(!report.caps.vision, "the image step proved nothing");

    // In Korean, for the chat step and the steps after it.
    let mut t = target(&base, "");
    t.model = String::new();
    let report = test_connection(
        &OpenAiCompatClient::new(t),
        ai_file_manager::config::Language::Korean,
    );
    for (step, want) in [
        (1, "서버가 요청을 거부했습니다 (HTTP 400)"),
        (2, "서버가 요청을 거부했습니다 (HTTP 400)"),
    ] {
        match &report.steps[step].1 {
            StepOutcome::Rejected(text) => assert!(text.contains(want), "{}", text),
            other => panic!("{:?}", other),
        }
    }
    match &report.steps[3].1 {
        StepOutcome::Unsupported(text) => assert!(!text.is_ascii(), "{}", text),
        other => panic!("{:?}", other),
    }
}

#[test]
fn origins_compare_scheme_host_and_effective_port() {
    use ai_file_manager::ai_connection::url_origin;
    for (url, want) in [
        ("https://api.openai.com/v1", "https://api.openai.com:443"),
        (
            "HTTPS://API.OpenAI.com:443/x?y",
            "https://api.openai.com:443",
        ),
        ("http://api.openai.com/v1", "http://api.openai.com:80"),
        ("http://localhost:11434", "http://localhost:11434"),
        ("http://[::1]:8080/v1", "http://[::1]:8080"),
        ("http://u:p@127.1:9/v1", "http://127.0.0.1:9"),
        ("http://evil.com\\@localhost:11434/v1", "http://evil.com:80"),
        ("not a url", ""),
        ("", ""),
    ] {
        assert_eq!(url_origin(url), want, "{}", url);
    }
}

#[test]
fn an_address_must_start_with_http_or_https() {
    use ai_file_manager::ai_connection::base_url_problem;
    for ok in [
        "http://localhost:8080/v1",
        "https://api.openai.com/v1",
        "HTTPS://API.EXAMPLE.COM/v1",
        "  http://127.0.0.1:1234/v1  ",
        "http://[::1]:8080/v1",
    ] {
        assert_eq!(
            base_url_problem(ok, ai_file_manager::config::Language::Korean),
            None,
            "{}",
            ok
        );
    }
    for bad in [
        "localhost:8080/v1",
        "127.0.0.1:8080/v1",
        "api.openai.com/v1",
        "ftp://example.com/v1",
        "http:/localhost/v1",
        "",
    ] {
        let ko = base_url_problem(bad, ai_file_manager::config::Language::Korean).expect(bad);
        assert!(
            ko.contains("http:// 또는 https://로 시작해야"),
            "{}: {}",
            bad,
            ko
        );
        let en = base_url_problem(bad, ai_file_manager::config::Language::English).expect(bad);
        assert!(
            en.contains("must start with http:// or https://"),
            "{}: {}",
            bad,
            en
        );
    }
    // A scheme but no host.
    let msg =
        base_url_problem("http://", ai_file_manager::config::Language::English).expect("no host");
    assert!(!msg.contains("must start"), "{}", msg);
}

#[test]
fn a_connection_test_of_an_address_without_a_scheme_sends_nothing() {
    use ai_file_manager::ai_settings::AiSettingsWindow;

    let (base, seen) = fake_server(|_, _| chat_ok());
    let mut cfg = AppConfig::default();
    let id = cfg.ai.add_connection(ConnectionPreset::Custom);
    let conn = cfg.ai.connection_mut(&id).unwrap();
    conn.base_url = base.trim_start_matches("http://").to_string();
    conn.model = "m-1".into();

    let mut window = AiSettingsWindow::default();
    window.start_test(&cfg, &id, ai_file_manager::config::Language::Korean);
    let notice = window.notice.take().expect("message");
    assert!(
        notice.contains("http:// 또는 https://로 시작해야"),
        "{}",
        notice
    );
    let health = ConnectionHealth::default();
    std::thread::sleep(Duration::from_millis(200));
    assert!(!window.poll_tests(&mut cfg, &health), "no test ran");
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn a_test_host_can_stand_in_for_an_external_server() {
    use ai_file_manager::ai_connection::treat_as_external_for_tests;
    assert!(is_loopback("http://127.0.0.1:1/v1"));
    {
        let _g = treat_as_external_for_tests("127.0.0.1");
        assert!(!is_loopback("http://127.0.0.1:1/v1"));
        assert!(is_loopback("http://localhost:1/v1"), "only that host");
        // Only on this thread.
        std::thread::spawn(|| assert!(is_loopback("http://127.0.0.1:1/v1")))
            .join()
            .unwrap();
    }
    assert!(is_loopback("http://127.0.0.1:1/v1"), "back after the guard");
}

#[test]
fn a_connection_test_sends_only_the_fixed_sample() {
    use ai_file_manager::ai_settings::AiSettingsWindow;

    let (base, seen) = fake_server(|_, path| match path {
        "/v1/models" => ok(r#"{"data":[{"id":"m-1"}]}"#),
        "/v1/embeddings" => ok(r#"{"data":[{"embedding":[0.5]}]}"#),
        "/v1/systemone" => ok(r#"{"answers":{"q":true}}"#),
        _ => chat_ok(),
    });
    // App state the test must not send: folders, bookmarks, data paths.
    const PRIVATE: &str = "private-folder-7f3a";
    let mut cfg = AppConfig {
        bookmarks: vec![std::path::PathBuf::from(format!(
            "/home/u/{}/a.pdf",
            PRIVATE
        ))],
        data_dir: Some(std::path::PathBuf::from(format!("/home/u/{}", PRIVATE))),
        ..AppConfig::default()
    };
    let id = cfg.ai.add_connection(ConnectionPreset::Custom);
    let conn = cfg.ai.connection_mut(&id).unwrap();
    conn.base_url = base;
    conn.model = "m-1".into();
    conn.name = format!("{} connection", PRIVATE);

    let mut window = AiSettingsWindow::default();
    window.start_test(&cfg, &id, ai_file_manager::config::Language::English);
    let health = ConnectionHealth::default();
    let end = Instant::now() + Duration::from_secs(20);
    while !window.poll_tests(&mut cfg, &health) {
        assert!(Instant::now() < end, "test did not finish");
        std::thread::sleep(Duration::from_millis(20));
    }

    fn strings(v: &serde_json::Value, out: &mut Vec<String>) {
        match v {
            serde_json::Value::String(s) => out.push(s.clone()),
            serde_json::Value::Array(a) => a.iter().for_each(|x| strings(x, out)),
            serde_json::Value::Object(o) => o.values().for_each(|x| strings(x, out)),
            _ => {}
        }
    }
    let allowed = [
        "m-1",
        "system",
        "user",
        "text",
        "image_url",
        "noul",
        "You are a connection test.",
        "Reply with the single word OK.",
        "What color is this image? One word.",
        "connection test",
        "Is this a test?",
        ai_file_manager::ai_connection::TEST_PNG_DATA_URL,
    ];
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 5, "models, chat, image, embeddings, systemone");
    for s in seen.iter() {
        assert!(!s.head.contains(PRIVATE), "{}", s.head);
        let mut found = Vec::new();
        strings(&s.body, &mut found);
        for text in found {
            assert!(
                allowed.contains(&text.as_str()),
                "{} sent {:?}",
                s.path,
                text
            );
        }
    }
    let images: Vec<_> = seen
        .iter()
        .filter(|s| s.body.to_string().contains("data:image"))
        .collect();
    assert_eq!(images.len(), 1, "one 1x1 image");
}

#[test]
fn anthropic_gets_an_explicit_max_tokens() {
    let mut cfg = AppConfig::default();
    let anthropic = cfg.ai.add_connection(ConnectionPreset::Anthropic);
    let openai = cfg.ai.add_connection(ConnectionPreset::OpenAi);
    let (base, seen) = fake_server(|_, _| chat_ok());
    let mut t = cfg.ai.connection_target(&anthropic).unwrap();
    assert_eq!(
        t.max_tokens,
        Some(ai_file_manager::config::ANTHROPIC_DEFAULT_MAX_TOKENS)
    );
    t.base_url = base.clone();
    OpenAiCompatClient::new(t.clone()).chat(&hello()).unwrap();
    // A request's own limit wins.
    let mut short = hello();
    short.max_tokens = Some(16);
    OpenAiCompatClient::new(t).chat(&short).unwrap();
    let mut t = cfg.ai.connection_target(&openai).unwrap();
    assert_eq!(t.max_tokens, None);
    t.base_url = base;
    OpenAiCompatClient::new(t).chat(&hello()).unwrap();

    let seen = seen.lock().unwrap();
    assert_eq!(seen[0].body["max_tokens"], 4096);
    assert_eq!(seen[1].body["max_tokens"], 16);
    assert!(seen[2].body.get("max_tokens").is_none());
}
