//! A tiny HTTP/1.1 server for tests: one thread, one connection at a time, every
//! response closes the connection. Built only for tests (`test-support`).

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

/// What the server saw.
#[derive(Debug, Clone)]
pub struct SeenRequest {
    pub method: String,
    pub path: String,
    /// Header names in lower case.
    pub headers: Vec<(String, String)>,
}

impl SeenRequest {
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.as_str())
    }
}

/// One answer. `cut_after` sends only that many body bytes, then drops the connection
/// (after announcing the full `Content-Length`).
#[derive(Debug, Clone, Default)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub cut_after: Option<usize>,
    /// Leave out `Content-Length`.
    pub no_length: bool,
    /// Write the body in pieces of this many bytes. `0` writes it at once.
    pub pace_chunk: usize,
    /// Milliseconds to wait between paced pieces.
    pub pace_ms: u64,
}

impl Reply {
    pub fn new(status: u16, body: Vec<u8>) -> Self {
        Reply {
            status,
            body,
            ..Reply::default()
        }
    }

    pub fn header(mut self, k: &str, v: &str) -> Self {
        self.headers.push((k.to_string(), v.to_string()));
        self
    }

    pub fn redirect(status: u16, location: &str) -> Self {
        Reply::new(status, Vec::new()).header("Location", location)
    }
}

pub struct FakeServer {
    /// `http://127.0.0.1:<port>`
    pub base: String,
    pub seen: Arc<Mutex<Vec<SeenRequest>>>,
}

/// Serves `handler` until the test process ends.
pub fn serve<F>(handler: F) -> FakeServer
where
    F: Fn(&SeenRequest, usize) -> Reply + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seen2 = Arc::clone(&seen);
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let mut reader = BufReader::new(match stream.try_clone() {
                Ok(s) => s,
                Err(_) => continue,
            });
            let mut first = String::new();
            if reader.read_line(&mut first).unwrap_or(0) == 0 {
                continue;
            }
            let mut parts = first.split_whitespace();
            let method = parts.next().unwrap_or("").to_string();
            let path = parts.next().unwrap_or("").to_string();
            let mut headers = Vec::new();
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some((k, v)) = line.split_once(':') {
                    headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
                }
            }
            let req = SeenRequest {
                method,
                path,
                headers,
            };
            let n = {
                let mut s = seen2.lock().unwrap_or_else(|e| e.into_inner());
                s.push(req.clone());
                s.len() - 1
            };
            let reply = handler(&req, n);
            let mut head = format!("HTTP/1.1 {} X\r\nConnection: close\r\n", reply.status);
            if !reply.no_length {
                head.push_str(&format!("Content-Length: {}\r\n", reply.body.len()));
            }
            for (k, v) in &reply.headers {
                head.push_str(&format!("{k}: {v}\r\n"));
            }
            head.push_str("\r\n");
            let body = match reply.cut_after {
                Some(n) => &reply.body[..n.min(reply.body.len())],
                None => &reply.body[..],
            };
            let _ = stream.write_all(head.as_bytes());
            if reply.pace_chunk == 0 || reply.pace_ms == 0 {
                let _ = stream.write_all(body);
            } else {
                for piece in body.chunks(reply.pace_chunk) {
                    if stream.write_all(piece).is_err() {
                        break;
                    }
                    let _ = stream.flush();
                    thread::sleep(std::time::Duration::from_millis(reply.pace_ms));
                }
            }
            let _ = stream.flush();
        }
    });
    FakeServer { base, seen }
}

/// The `start` of a `Range: bytes=<start>-` header.
pub fn range_start(req: &SeenRequest) -> Option<u64> {
    req.header("range")?
        .strip_prefix("bytes=")?
        .strip_suffix('-')?
        .parse()
        .ok()
}
