//! AI connections: every AI server is reached the same way, as an OpenAI-compatible
//! HTTP API (Ollama, LM Studio, llama-server, OpenAI, Gemini, Anthropic or any other).
//!
//! - [`OpenAiCompatClient`] sends chat, embedding and `/systemone` requests.
//! - [`AiError`] sorts failures; its text never holds the API key (bodies are redacted
//!   when the error is made).
//! - [`ConnectionHealth`] retries a 429 once and marks a connection disconnected after
//!   repeated failures.
//! - [`test_connection`] finds out what a server can do.

use crate::config::Language;
use crate::secrets::SecretString;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The `texts` entry for `lang` (Korean, English, Japanese, Simplified Chinese,
/// Spanish, German), with each `{}` replaced by the next argument.
fn fill(lang: Language, texts: [&str; 6], args: &[impl AsRef<str>]) -> String {
    let mut text = lang.pick(texts).to_string();
    let mut from = 0;
    for arg in args {
        let arg = arg.as_ref();
        let Some(rel) = text[from..].find("{}") else {
            break;
        };
        let at = from + rel;
        text.replace_range(at..at + 2, arg);
        from = at + arg.len();
    }
    text
}

/// What a connection can do. Filled by [`test_connection`]; the user can change it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Capabilities {
    pub chat: bool,
    pub vision: bool,
    pub embeddings: bool,
    /// `POST /systemone` (llama-server decision models).
    pub systemone: bool,
    /// Length of the vectors the embedding endpoint returned in the last test.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub embedding_dim: Option<u32>,
    /// Whether a connection test has filled these in.
    pub tested: bool,
}

impl Default for Capabilities {
    fn default() -> Self {
        Self {
            chat: true,
            vision: false,
            embeddings: false,
            systemone: false,
            embedding_dim: None,
            tested: false,
        }
    }
}

/// How to ask a model not to "think" before it answers (it is slower and the answer
/// is a script or a label).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThinkingOff {
    /// Send nothing.
    #[default]
    None,
    /// `"reasoning_effort": "none"` (Ollama, llama-server).
    ReasoningEffortNone,
    /// `"chat_template_kwargs": {"enable_thinking": false}` (llama-server).
    ChatTemplateKwargs,
}

/// The AI features a route and a consent are given for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AiFeature {
    Classify,
    Vision,
    Script,
    Embed,
}

impl AiFeature {
    pub const ALL: [AiFeature; 4] = [Self::Classify, Self::Vision, Self::Script, Self::Embed];

    pub fn label(self, lang: Language) -> &'static str {
        lang.pick(match self {
            Self::Classify => [
                "파일 분류",
                "File classification",
                "ファイル分類",
                "文件分类",
                "Clasificación de archivos",
                "Dateiklassifizierung",
            ],
            Self::Vision => [
                "이미지 설명",
                "Image description",
                "画像の説明",
                "图片说明",
                "Descripción de imágenes",
                "Bildbeschreibung",
            ],
            Self::Script => [
                "스크립트 생성",
                "Script generation",
                "スクリプト生成",
                "脚本生成",
                "Generación de scripts",
                "Skripterzeugung",
            ],
            Self::Embed => [
                "의미 검색(임베딩)",
                "Semantic search (embeddings)",
                "意味検索（埋め込み）",
                "语义搜索（嵌入）",
                "Búsqueda semántica (incrustaciones)",
                "Semantische Suche (Einbettungen)",
            ],
        })
    }

    /// What this feature sends to a connection, as the consent question says it.
    /// Changing it means bumping [`Self::sent_fields_version`].
    pub fn sent_fields(self, lang: Language) -> &'static str {
        lang.pick(match self {
            Self::Script => [
                "입력한 요청 문장, 현재 폴더와 대상 폴더의 전체 경로, 선택한 파일 이름(최대 30개)",
                "your request, the full paths of the current and target folders, and the names of up to 30 selected files",
                "入力した依頼文、現在のフォルダーと対象フォルダーの完全なパス、選択したファイル名（最大30個）",
                "您输入的请求、当前文件夹和目标文件夹的完整路径，以及最多 30 个所选文件的名称",
                "su solicitud, las rutas completas de la carpeta actual y la de destino, y los nombres de hasta 30 archivos seleccionados",
                "Ihre Anfrage, die vollständigen Pfade des aktuellen und des Zielordners und die Namen von bis zu 30 ausgewählten Dateien",
            ],
            Self::Classify => [
                "파일 이름, 크기, 수정일(폴더 경로와 파일 내용은 보내지 않음)",
                "file names, sizes and modification dates (no folder paths and no file contents)",
                "ファイル名、サイズ、更新日（フォルダーのパスとファイルの内容は送りません）",
                "文件名、大小、修改日期（不发送文件夹路径和文件内容）",
                "nombres de archivo, tamaños y fechas de modificación (sin rutas de carpeta ni contenido de archivos)",
                "Dateinamen, Größen und Änderungsdaten (keine Ordnerpfade und keine Dateiinhalte)",
            ],
            Self::Vision => [
                "이미지 파일의 축소본",
                "reduced copies of image files",
                "画像ファイルの縮小版",
                "图片文件的缩小副本",
                "copias reducidas de archivos de imagen",
                "verkleinerte Kopien von Bilddateien",
            ],
            Self::Embed => [
                "파일 이름과 문서 내용 일부",
                "file names and parts of document text",
                "ファイル名と文書内容の一部",
                "文件名和文档内容的一部分",
                "nombres de archivo y partes del texto del documento",
                "Dateinamen und Teile des Dokumenttexts",
            ],
        })
    }

    /// The version of [`Self::sent_fields`]. A consent counts only for the version it
    /// was given for, so the user is asked again when what is sent changes. Consent
    /// saved before versions existed reads as 0.
    pub fn sent_fields_version(self) -> u32 {
        match self {
            // 1: name, extension, size and modified date (PR 8).
            Self::Classify => 1,
            Self::Vision | Self::Script | Self::Embed => 0,
        }
    }

    /// Whether a connection with `caps` can serve this feature, and if not, why.
    pub fn supported_by(self, caps: &Capabilities, lang: Language) -> Result<(), &'static str> {
        let ok = match self {
            Self::Classify => caps.chat || caps.systemone,
            Self::Vision => caps.vision,
            Self::Script => caps.chat,
            Self::Embed => caps.embeddings,
        };
        if ok {
            return Ok(());
        }
        Err(match self {
            Self::Classify | Self::Script => lang.pick([
                "채팅을 지원하지 않음",
                "no chat support",
                "チャットに対応していません",
                "不支持聊天",
                "sin soporte de chat",
                "keine Chat-Unterstützung",
            ]),
            Self::Vision => lang.pick([
                "이미지 입력을 지원하지 않음",
                "no image input",
                "画像入力に対応していません",
                "不支持图像输入",
                "sin entrada de imagen",
                "keine Bildeingabe",
            ]),
            Self::Embed => lang.pick([
                "임베딩을 지원하지 않음",
                "no embeddings",
                "埋め込みに対応していません",
                "不支持嵌入",
                "sin incrustaciones",
                "keine Einbettungen",
            ]),
        })
    }

    /// The default time limit of one request for this feature.
    pub fn default_timeout(self) -> Duration {
        Duration::from_secs(match self {
            Self::Script | Self::Vision => 60,
            Self::Classify | Self::Embed => 30,
        })
    }
}

/// The URL of `path` (`chat/completions`, `models`, `embeddings`, `systemone`) for a
/// base URL.
///
/// The base is used as the API root: a trailing `/` and a pasted `/chat/completions`
/// are cut off. A bare host (`http://localhost:11434`) gets `/v1`. Other paths are kept
/// as they are, so `…/v1beta/openai/` (Gemini) and `…/api` (a proxy) work. Whether the
/// base has a path is decided by [`url::Url`], the parser `ureq` uses.
pub fn endpoint_url(base: &str, path: &str) -> String {
    let base = base.trim().trim_end_matches('/');
    let base = base
        .strip_suffix("/chat/completions")
        .unwrap_or(base)
        .trim_end_matches('/');
    let bare_host =
        url::Url::parse(base).is_ok_and(|u| matches!(u.path(), "" | "/") && u.query().is_none());
    if bare_host {
        format!("{base}/v1/{path}")
    } else {
        format!("{base}/{path}")
    }
}

/// The host a base URL connects to, as [`url::Url`] (the parser `ureq` uses) reads it:
/// lower case, without port, brackets or user info. Empty when the URL does not parse
/// or has no host, so tricks such as `http://evil.com\@localhost/` give the host the
/// request really goes to (`evil.com`).
pub fn url_host(base: &str) -> String {
    match url::Url::parse(base.trim())
        .ok()
        .and_then(|u| u.host().map(|h| h.to_owned()))
    {
        Some(url::Host::Domain(d)) => d.to_ascii_lowercase(),
        Some(url::Host::Ipv4(ip)) => ip.to_string(),
        Some(url::Host::Ipv6(ip)) => ip.to_string(),
        None => String::new(),
    }
}

/// Why `base` cannot be used as a server address, or `None` when it can. It must start
/// with `http://` or `https://` and name a host. Checked before consent is asked and
/// before a connection test, so a typo such as `localhost:8080/v1` (which a URL parser
/// reads as the scheme `localhost`) gets a clear message instead of a consent question.
pub fn base_url_problem(base: &str, lang: Language) -> Option<String> {
    let base = base.trim();
    let has_scheme = ["http://", "https://"].iter().any(|s| {
        base.get(..s.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(s))
    });
    if !has_scheme {
        return Some(
            lang.pick([
                "❌ 주소는 http:// 또는 https://로 시작해야 합니다 (예: http://localhost:8080/v1).",
                "❌ The address must start with http:// or https:// (for example http://localhost:8080/v1).",
                "❌ アドレスは http:// または https:// で始まってください（例: http://localhost:8080/v1）。",
                "❌ 地址必须以 http:// 或 https:// 开头（例如 http://localhost:8080/v1）。",
                "❌ La dirección debe empezar por http:// o https:// (por ejemplo http://localhost:8080/v1).",
                "❌ Die Adresse muss mit http:// oder https:// beginnen (zum Beispiel http://localhost:8080/v1).",
            ])
            .to_string(),
        );
    }
    if url_origin(base).is_empty() {
        return Some(
            lang.pick([
                "❌ 주소를 읽을 수 없습니다. 서버 이름이나 IP를 확인하세요.",
                "❌ The address cannot be read. Check the server name or IP.",
                "❌ アドレスを読めません。サーバー名か IP を確認してください。",
                "❌ 无法读取地址。请检查服务器名称或 IP。",
                "❌ No se puede leer la dirección. Compruebe el nombre del servidor o la IP.",
                "❌ Die Adresse kann nicht gelesen werden. Prüfen Sie den Servernamen oder die IP.",
            ])
            .to_string(),
        );
    }
    None
}

/// Where requests to a base URL go, as one comparable string: scheme, host (as
/// [`url_host`]) and effective port (the scheme's default when none is written), e.g.
/// `https://api.openai.com:443`. Consent and the old key are bound to it, so moving
/// to another scheme, host or port asks again. Empty when the URL does not parse or
/// has no host or port.
pub fn url_origin(base: &str) -> String {
    let Ok(u) = url::Url::parse(base.trim()) else {
        return String::new();
    };
    let (Some(host), Some(port)) = (u.host(), u.port_or_known_default()) else {
        return String::new();
    };
    let host = match host {
        url::Host::Domain(d) => d.to_ascii_lowercase(),
        url::Host::Ipv4(ip) => ip.to_string(),
        url::Host::Ipv6(ip) => format!("[{ip}]"),
    };
    format!("{}://{}:{}", u.scheme(), host, port)
}

#[cfg(feature = "test-support")]
thread_local! {
    static EXTERNAL_FOR_TESTS: std::cell::RefCell<Vec<String>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// While the returned guard lives, [`is_loopback`] treats `host` as external on the
/// calling thread. Only for tests: it lets a test server on this computer stand in
/// for an external one on every OS. Built only with the `test-support` feature.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub fn treat_as_external_for_tests(host: &str) -> ExternalForTests {
    let host = host.to_ascii_lowercase();
    EXTERNAL_FOR_TESTS.with(|h| h.borrow_mut().push(host.clone()));
    ExternalForTests(host)
}

/// See [`treat_as_external_for_tests`].
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub struct ExternalForTests(String);

#[cfg(feature = "test-support")]
impl Drop for ExternalForTests {
    fn drop(&mut self) {
        EXTERNAL_FOR_TESTS.with(|h| {
            let mut hosts = h.borrow_mut();
            if let Some(i) = hosts.iter().position(|x| *x == self.0) {
                hosts.remove(i);
            }
        });
    }
}

/// Whether the server is on this computer: exactly `localhost`, or a loopback address
/// (`127.x.x.x`, `::1`). Anything else counts as external: a LAN address such as
/// `192.168.x.x`, a `*.localhost` name (the system resolver may send it elsewhere) and
/// a URL that does not parse.
pub fn is_loopback(base: &str) -> bool {
    let Some(host) = url::Url::parse(base.trim())
        .ok()
        .and_then(|u| u.host().map(|h| h.to_owned()))
    else {
        return false;
    };
    #[cfg(feature = "test-support")]
    if EXTERNAL_FOR_TESTS.with(|h| h.borrow().contains(&url_host(base))) {
        return false;
    }
    match host {
        url::Host::Domain(d) => d.eq_ignore_ascii_case("localhost"),
        url::Host::Ipv4(ip) => ip.is_loopback(),
        url::Host::Ipv6(ip) => ip.is_loopback(),
    }
}

/// Why an AI request failed. Every text in it has been redacted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiError {
    /// 401 or 403: the key is wrong or missing. Not retried.
    Auth {
        status: u16,
        body: String,
    },
    /// 429. `retry_after` from the `Retry-After` header.
    RateLimited {
        retry_after: Option<Duration>,
        body: String,
    },
    /// 404, 405 or 501: the server does not have this endpoint.
    Unsupported {
        status: u16,
        body: String,
    },
    /// 400 or another 4xx: the server refused the request.
    Rejected {
        status: u16,
        body: String,
    },
    /// 5xx.
    Server {
        status: u16,
        body: String,
    },
    Timeout(String),
    /// The connection was never made: DNS, refused, or the address was wrong.
    Connect(String),
    /// The request was sent, then the connection failed. Retrying this can
    /// run the same request twice.
    Transport(String),
    /// The answer could not be read.
    BadResponse(String),
    /// Marked disconnected after repeated failures, until "reconnect" or this long.
    Disconnected {
        remaining: Duration,
    },
    /// Not sent: the run was cancelled or its consent revoked ([`SendGuard`]).
    Stopped(Halt),
}

/// The server said this request does not fit the loaded model. llama.cpp b11945
/// answers a text-generation task on a decision-only model (lfm3-d1's output is
/// `decisions`, so `can_generate()` is false) with HTTP 501 and
/// "This model is a decision model without text generation, use /v1/systemone"
/// (`server-context.cpp`). The other way around is "This model is not a decision
/// model". A crash or a wrong answer is not this: those still follow the usual
/// retry and rollback.
pub fn endpoint_does_not_fit(text: &str) -> bool {
    let t = text.to_ascii_lowercase();
    if t.contains("without text generation")
        || t.contains("use /v1/systemone")
        || t.contains("not a decision model")
    {
        return true;
    }
    let unsupported = t.contains("does not support") || t.contains("not supported");
    unsupported
        && (t.contains("model")
            || t.contains("endpoint")
            || t.contains("chat/completions")
            || t.contains("systemone")
            || t.contains("text generation"))
}

impl AiError {
    /// [`endpoint_does_not_fit`] on an HTTP error's status and body. A timeout,
    /// a dropped connection, or an unreadable body is not this: those are still
    /// ordinary failures.
    pub fn wrong_endpoint(&self) -> bool {
        let text = match self {
            Self::Auth { status, body }
            | Self::Unsupported { status, body }
            | Self::Rejected { status, body }
            | Self::Server { status, body } => format!("{status} {body}"),
            Self::RateLimited { body, .. } => format!("429 {body}"),
            Self::Timeout(_)
            | Self::Connect(_)
            | Self::Transport(_)
            | Self::BadResponse(_)
            | Self::Disconnected { .. }
            | Self::Stopped(_) => return false,
        };
        endpoint_does_not_fit(&text)
    }

    /// Failures that say the server is unreachable or overloaded; repeated ones mark the
    /// connection disconnected.
    pub fn counts_toward_disconnect(&self) -> bool {
        matches!(
            self,
            Self::RateLimited { .. }
                | Self::Server { .. }
                | Self::Timeout(_)
                | Self::Connect(_)
                | Self::Transport(_)
        )
    }

    pub fn message(&self, lang: Language) -> String {
        let with_body = |head: String, body: &str| {
            if body.is_empty() {
                head
            } else {
                format!("{head} — {body}")
            }
        };
        let http = |lang: Language, texts: [&str; 6], status: u16| {
            let code = status.to_string();
            fill(lang, texts, &[&code])
        };
        match self {
            Self::Auth { status, body } => with_body(
                http(
                    lang,
                    [
                        "키 확인: 서버가 API 키를 거부했습니다 (HTTP {})",
                        "Check the API key: the server refused it (HTTP {})",
                        "キーを確認: サーバーが API キーを拒否しました (HTTP {})",
                        "请核对密钥：服务器拒绝了 API 密钥 (HTTP {})",
                        "Compruebe la clave de API: el servidor la rechazó (HTTP {})",
                        "API-Schlüssel prüfen: der Server hat ihn abgelehnt (HTTP {})",
                    ],
                    *status,
                ),
                body,
            ),
            Self::RateLimited { retry_after, body } => with_body(
                match retry_after {
                    Some(d) => {
                        let secs = d.as_secs().to_string();
                        fill(
                            lang,
                            [
                                "요청이 너무 많습니다. {}초 뒤에 다시 시도하세요",
                                "Too many requests. Try again in {} s",
                                "要求が多すぎます。{} 秒後にもう一度試してください",
                                "请求过多。请在 {} 秒后重试",
                                "Demasiadas solicitudes. Inténtelo de nuevo en {} s",
                                "Zu viele Anfragen. Versuchen Sie es in {} s erneut",
                            ],
                            &[&secs],
                        )
                    }
                    None => lang
                        .pick([
                            "요청이 너무 많습니다 (HTTP 429)",
                            "Too many requests (HTTP 429)",
                            "要求が多すぎます (HTTP 429)",
                            "请求过多 (HTTP 429)",
                            "Demasiadas solicitudes (HTTP 429)",
                            "Zu viele Anfragen (HTTP 429)",
                        ])
                        .to_string(),
                },
                body,
            ),
            Self::Unsupported { status, body } => with_body(
                http(
                    lang,
                    [
                        "이 서버는 이 기능을 지원하지 않습니다 (HTTP {})",
                        "The server does not support this (HTTP {})",
                        "このサーバーはこの機能に対応していません (HTTP {})",
                        "此服务器不支持此功能 (HTTP {})",
                        "El servidor no admite esto (HTTP {})",
                        "Der Server unterstützt dies nicht (HTTP {})",
                    ],
                    *status,
                ),
                body,
            ),
            Self::Rejected { status, body } => with_body(
                http(
                    lang,
                    [
                        "서버가 요청을 거부했습니다 (HTTP {})",
                        "The server refused the request (HTTP {})",
                        "サーバーが要求を拒否しました (HTTP {})",
                        "服务器拒绝了请求 (HTTP {})",
                        "El servidor rechazó la solicitud (HTTP {})",
                        "Der Server hat die Anfrage abgelehnt (HTTP {})",
                    ],
                    *status,
                ),
                body,
            ),
            Self::Server { status, body } => with_body(
                http(
                    lang,
                    [
                        "서버 오류 (HTTP {})",
                        "Server error (HTTP {})",
                        "サーバーエラー (HTTP {})",
                        "服务器错误 (HTTP {})",
                        "Error del servidor (HTTP {})",
                        "Serverfehler (HTTP {})",
                    ],
                    *status,
                ),
                body,
            ),
            Self::Timeout(why) => fill(
                lang,
                [
                    "응답 시간 초과: {}",
                    "Timed out: {}",
                    "応答が時間切れです: {}",
                    "响应超时：{}",
                    "Tiempo de espera agotado: {}",
                    "Zeitüberschreitung: {}",
                ],
                &[why.as_str()],
            ),
            Self::Connect(why) => fill(
                lang,
                [
                    "연결 실패: {}",
                    "Could not connect: {}",
                    "接続に失敗しました: {}",
                    "连接失败：{}",
                    "No se pudo conectar: {}",
                    "Verbindung fehlgeschlagen: {}",
                ],
                &[why.as_str()],
            ),
            Self::Transport(why) => fill(
                lang,
                [
                    "연결이 끊겼습니다: {}",
                    "The connection dropped: {}",
                    "接続が切れました: {}",
                    "连接中断：{}",
                    "Se cortó la conexión: {}",
                    "Die Verbindung ist abgebrochen: {}",
                ],
                &[why.as_str()],
            ),
            Self::BadResponse(why) => fill(
                lang,
                [
                    "응답을 읽지 못했습니다: {}",
                    "Unreadable answer: {}",
                    "応答を読めませんでした: {}",
                    "无法读取响应：{}",
                    "Respuesta ilegible: {}",
                    "Antwort nicht lesbar: {}",
                ],
                &[why.as_str()],
            ),
            Self::Disconnected { remaining } => {
                let secs = remaining.as_secs().to_string();
                fill(
                    lang,
                    [
                        "연결 끊김: 연속으로 실패해 {}초 동안 쉬는 중입니다. 설정에서 [다시 연결]을 누르면 바로 다시 시도합니다",
                        "Disconnected after repeated failures, pausing for {} s. Press [Reconnect] in the settings to try now",
                        "接続が切れました: 連続して失敗したため {} 秒間休止しています。設定で [再接続] を押すとすぐに再試行します",
                        "连接已断开：连续失败，暂停 {} 秒。在设置中按［重新连接］可立即重试",
                        "Desconectado tras fallos repetidos, en pausa durante {} s. Pulse [Reconectar] en los ajustes para intentarlo ahora",
                        "Getrennt nach wiederholten Fehlern, Pause für {} s. Drücken Sie [Erneut verbinden] in den Einstellungen, um es jetzt zu versuchen",
                    ],
                    &[&secs],
                )
            }
            Self::Stopped(Halt::ConsentRevoked) => lang
                .pick([
                    "중단됨: 동의가 철회되어 보내지 않았습니다",
                    "Stopped: the consent was revoked, so nothing was sent",
                    "中断しました: 同意が撤回されたため、送信しませんでした",
                    "已停止：同意已撤回，因此未发送",
                    "Detenido: se revocó el consentimiento, así que no se envió nada",
                    "Angehalten: Die Einwilligung wurde widerrufen, daher wurde nichts gesendet",
                ])
                .to_string(),
            Self::Stopped(Halt::Cancelled) => lang
                .pick([
                    "취소되어 보내지 않았습니다",
                    "Cancelled; not sent",
                    "キャンセルされたため、送信しませんでした",
                    "已取消，未发送",
                    "Cancelado; no se envió",
                    "Abgebrochen; nicht gesendet",
                ])
                .to_string(),
        }
    }
}

impl std::fmt::Display for AiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message(Language::English))
    }
}

/// At most this much of an error body is kept (after redaction).
const MAX_ERROR_BODY_CHARS: usize = 300;

/// Redacts `text`, then shortens it. Redaction runs first so a cut never leaves part
/// of a secret behind.
fn clean_error_text(text: &str, key: &SecretString) -> String {
    let redacted = crate::secrets::redact(text, key);
    let flat = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > MAX_ERROR_BODY_CHARS {
        let cut: String = flat.chars().take(MAX_ERROR_BODY_CHARS).collect();
        format!("{cut}…")
    } else {
        flat
    }
}

/// Everything a request to one connection needs, copied out of the config so it can be
/// used on a worker thread.
#[derive(Debug, Clone)]
pub struct ConnectionTarget {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub model: String,
    pub key: SecretString,
    pub timeout: Duration,
    pub thinking_off: ThinkingOff,
    /// `None`: the field is left out (Anthropic rejects most values).
    pub temperature: Option<f32>,
    /// `max_tokens` sent when the request does not set one (Anthropic needs it).
    pub max_tokens: Option<u32>,
    pub caps: Capabilities,
}

impl ConnectionTarget {
    pub fn is_external(&self) -> bool {
        !is_loopback(&self.base_url)
    }
}

/// A chat request: one system and one user message, optionally with an image.
#[derive(Debug, Clone, Default)]
pub struct ChatRequest {
    pub system: String,
    pub user: String,
    /// A `data:image/png;base64,…` or `data:image/jpeg;base64,…` URL.
    pub image_data_url: Option<String>,
    pub max_tokens: Option<u32>,
    /// A JSON schema the answer must follow (`response_format`); the server keeps
    /// the model to it.
    pub json_schema: Option<serde_json::Value>,
}

/// One AI server.
pub trait AiEndpoint {
    /// The assistant's text answer.
    fn chat(&self, req: &ChatRequest) -> Result<String, AiError>;
    /// One vector per input.
    fn embeddings(&self, input: &[String]) -> Result<Vec<Vec<f32>>, AiError>;
    /// `POST /systemone` with a TypeSafe request; the answer as JSON.
    fn decide(&self, req: &serde_json::Value) -> Result<serde_json::Value, AiError>;
    fn caps(&self) -> &Capabilities;
    /// Whether requests leave this computer.
    fn is_external(&self) -> bool;
}

/// [`AiEndpoint`] over HTTP with `ureq`.
pub struct OpenAiCompatClient {
    target: ConnectionTarget,
    agent: ureq::Agent,
}

impl OpenAiCompatClient {
    pub fn new(target: ConnectionTarget) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(10).min(target.timeout))
            .timeout(target.timeout)
            .build();
        Self { target, agent }
    }

    pub fn target(&self) -> &ConnectionTarget {
        &self.target
    }

    fn request(&self, method: &str, path: &str) -> ureq::Request {
        let url = endpoint_url(&self.target.base_url, path);
        let req = self.agent.request(method, &url);
        let key = self.target.key.expose().trim();
        if key.is_empty() {
            req
        } else {
            req.set("Authorization", &format!("Bearer {key}"))
        }
    }

    fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<serde_json::Value, AiError> {
        let req = self.request(method, path);
        let result = match body {
            Some(body) => req.send_json(body),
            None => req.call(),
        };
        let key = &self.target.key;
        match result {
            Ok(resp) => resp
                .into_json::<serde_json::Value>()
                .map_err(|e| AiError::BadResponse(clean_error_text(&e.to_string(), key))),
            Err(ureq::Error::Status(status, resp)) => {
                let retry_after = resp
                    .header("retry-after")
                    .and_then(|v| v.trim().parse::<u64>().ok())
                    .map(Duration::from_secs);
                let body = clean_error_text(&resp.into_string().unwrap_or_default(), key);
                Err(error_status(status, body, retry_after))
            }
            Err(ureq::Error::Transport(t)) => {
                let text = clean_error_text(&t.to_string(), key);
                let timed_out = std::error::Error::source(&t)
                    .and_then(|s| s.downcast_ref::<std::io::Error>())
                    .is_some_and(|e| {
                        matches!(
                            e.kind(),
                            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                        )
                    })
                    || text.contains("timed out");
                Err(if timed_out {
                    AiError::Timeout(text)
                } else if connect_phase(t.kind()) {
                    AiError::Connect(text)
                } else {
                    AiError::Transport(text)
                })
            }
        }
    }

    fn chat_body(&self, req: &ChatRequest) -> serde_json::Value {
        let user = match &req.image_data_url {
            Some(url) => serde_json::json!([
                { "type": "text", "text": req.user },
                { "type": "image_url", "image_url": { "url": url } }
            ]),
            None => serde_json::Value::String(req.user.clone()),
        };
        let mut body = serde_json::json!({
            "model": self.target.model,
            "messages": [
                { "role": "system", "content": req.system },
                { "role": "user", "content": user }
            ]
        });
        if let Some(t) = self.target.temperature {
            body["temperature"] = serde_json::json!(t);
        }
        if let Some(n) = req.max_tokens.or(self.target.max_tokens) {
            body["max_tokens"] = serde_json::json!(n);
        }
        if let Some(schema) = &req.json_schema {
            body["response_format"] = serde_json::json!({
                "type": "json_schema",
                "json_schema": { "name": "answer", "strict": true, "schema": schema }
            });
        }
        match self.target.thinking_off {
            ThinkingOff::None => {}
            ThinkingOff::ReasoningEffortNone => body["reasoning_effort"] = "none".into(),
            ThinkingOff::ChatTemplateKwargs => {
                body["chat_template_kwargs"] = serde_json::json!({ "enable_thinking": false })
            }
        }
        body
    }

    /// `GET /models`: the model ids, and per id what `architecture` says it reads
    /// (`input_modalities`) and writes (`output_modalities`), when the server tells.
    pub fn models(&self) -> Result<Vec<ModelInfo>, AiError> {
        let v = self.send("GET", "models", None)?;
        let data = v["data"]
            .as_array()
            .or_else(|| v["models"].as_array())
            .cloned()
            .unwrap_or_default();
        let strings = |v: &serde_json::Value| -> Option<Vec<String>> {
            v.as_array().map(|a| {
                a.iter()
                    .filter_map(|s| s.as_str().map(str::to_string))
                    .collect()
            })
        };
        Ok(data
            .iter()
            .filter_map(|m| {
                let id = m["id"].as_str().or_else(|| m["name"].as_str())?;
                Some(ModelInfo {
                    id: id.to_string(),
                    input_modalities: strings(&m["architecture"]["input_modalities"]),
                    output_modalities: strings(&m["architecture"]["output_modalities"]),
                })
            })
            .collect())
    }

    /// [`AiEndpoint::chat`], returning [`AiError::Stopped`] once `stop` is set.
    /// The socket is closed then, so a local server drops the request instead of
    /// filling the rest of [`ConnectionTarget::timeout`]. Question reads are
    /// plain HTTP on `127.0.0.1`; anything else keeps the blocking call.
    pub fn chat_stopping(&self, req: &ChatRequest, stop: &AtomicBool) -> Result<String, AiError> {
        if stop.load(Ordering::SeqCst) {
            return Err(AiError::Stopped(Halt::Cancelled));
        }
        let url = endpoint_url(&self.target.base_url, "chat/completions");
        let parsed = match url::Url::parse(&url) {
            Ok(u) if u.scheme() == "http" => u,
            _ => return self.chat(req),
        };
        let addr = match parsed
            .socket_addrs(|| Some(80))
            .ok()
            .and_then(|a| a.into_iter().next())
        {
            Some(addr) => addr,
            None => {
                return Err(AiError::Connect(
                    "no address for the question reader".into(),
                ))
            }
        };
        let deadline = Instant::now() + self.target.timeout;
        let mut stream = connect_stopping(addr, deadline, stop)?;
        let body = self.chat_body(req).to_string();
        let host = parsed.host_str().unwrap_or("127.0.0.1");
        let port = parsed.port_or_known_default().unwrap_or(80);
        let host_header = if host.contains(':') {
            format!("[{host}]:{port}")
        } else {
            format!("{host}:{port}")
        };
        let mut path = parsed.path().to_string();
        if path.is_empty() {
            path = "/".into();
        }
        if let Some(q) = parsed.query() {
            path = format!("{path}?{q}");
        }
        let key = self.target.key.expose().trim();
        let auth = if key.is_empty() {
            String::new()
        } else {
            format!("Authorization: Bearer {key}\r\n")
        };
        let request = format!(
            "POST {path} HTTP/1.1\r\nHost: {host_header}\r\n{auth}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        write_stopping(
            &mut stream,
            request.as_bytes(),
            deadline,
            stop,
            &self.target.key,
        )?;
        let raw = read_stopping(&mut stream, deadline, stop, &self.target.key)?;
        parse_chat_response(&raw, &self.target.key)
    }
}

/// One entry of `GET /models`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    pub id: String,
    pub input_modalities: Option<Vec<String>>,
    pub output_modalities: Option<Vec<String>>,
}

impl AiEndpoint for OpenAiCompatClient {
    fn chat(&self, req: &ChatRequest) -> Result<String, AiError> {
        let v = self.send("POST", "chat/completions", Some(self.chat_body(req)))?;
        chat_message(&v)
    }

    fn embeddings(&self, input: &[String]) -> Result<Vec<Vec<f32>>, AiError> {
        let body = serde_json::json!({ "model": self.target.model, "input": input });
        let v = self.send("POST", "embeddings", Some(body))?;
        let data = v["data"]
            .as_array()
            .ok_or_else(|| AiError::BadResponse("no data[] in the answer".to_string()))?;
        data.iter()
            .map(|d| {
                d["embedding"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_f64())
                            .map(|x| x as f32)
                            .collect()
                    })
                    .ok_or_else(|| AiError::BadResponse("no embedding in data[]".to_string()))
            })
            .collect()
    }

    fn decide(&self, req: &serde_json::Value) -> Result<serde_json::Value, AiError> {
        self.send("POST", "systemone", Some(req.clone()))
    }

    fn caps(&self) -> &Capabilities {
        &self.target.caps
    }

    fn is_external(&self) -> bool {
        self.target.is_external()
    }
}

/// Why a [`SendGuard`] let nothing more go out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Halt {
    /// The settings no longer allow this run's connection and host (the UI checks
    /// them every frame and sets the flag).
    ConsentRevoked,
    Cancelled,
}

/// The flags a worker's requests obey. Checked right before every network send,
/// retries included, and while a retry waits.
#[derive(Debug, Clone, Copy)]
pub struct SendGuard<'a> {
    pub cancel: &'a AtomicBool,
    pub consent_revoked: &'a AtomicBool,
}

/// How often a retry wait looks at its [`SendGuard`].
pub const GUARD_POLL: Duration = Duration::from_millis(50);

impl SendGuard<'_> {
    /// `Err` once nothing more may be sent. A revoked consent wins over a cancel.
    pub fn check(&self) -> Result<(), Halt> {
        if self.consent_revoked.load(Ordering::SeqCst) {
            return Err(Halt::ConsentRevoked);
        }
        if self.cancel.load(Ordering::SeqCst) {
            return Err(Halt::Cancelled);
        }
        Ok(())
    }

    /// `sleep`s `wait` in steps of at most [`GUARD_POLL`], ending early when the guard
    /// stops the run.
    fn wait(&self, wait: Duration, sleep: &impl Fn(Duration)) -> Result<(), Halt> {
        let mut left = wait;
        while !left.is_zero() {
            self.check()?;
            let step = left.min(GUARD_POLL);
            sleep(step);
            left -= step;
        }
        self.check()
    }
}

/// Failures in a row that mark a connection disconnected.
pub const FAILURES_TO_DISCONNECT: u32 = 3;
/// How long a disconnected connection is left alone.
pub const DISCONNECT_FOR: Duration = Duration::from_secs(5 * 60);
/// The longest `Retry-After` the app waits for before retrying once.
pub const MAX_RETRY_AFTER: Duration = Duration::from_secs(30);

#[derive(Debug, Default, Clone)]
struct HealthState {
    failures: u32,
    disconnected_until: Option<Instant>,
}

/// Failure counts per connection id, shared by the UI and worker threads.
#[derive(Debug, Clone, Default)]
pub struct ConnectionHealth(Arc<Mutex<HashMap<String, HealthState>>>);

impl ConnectionHealth {
    /// How long `id` stays disconnected, or `None` when it is usable.
    pub fn disconnected_for(&self, id: &str, now: Instant) -> Option<Duration> {
        let map = self.0.lock().ok()?;
        let until = map.get(id)?.disconnected_until?;
        (until > now).then(|| until - now)
    }

    /// "Reconnect": forgets the failures of `id`.
    pub fn reconnect(&self, id: &str) {
        if let Ok(mut map) = self.0.lock() {
            map.remove(id);
        }
    }

    fn record(&self, id: &str, result: Result<(), &AiError>, now: Instant) {
        let Ok(mut map) = self.0.lock() else {
            return;
        };
        let state = map.entry(id.to_string()).or_default();
        match result {
            Err(e) if e.counts_toward_disconnect() => {
                state.failures += 1;
                if state.failures >= FAILURES_TO_DISCONNECT {
                    state.disconnected_until = Some(now + DISCONNECT_FOR);
                }
            }
            // Any answer from the server (even "wrong key") shows it is reachable.
            _ => *state = HealthState::default(),
        }
    }

    /// Runs `call` for connection `id`:
    /// - a disconnected connection fails at once with [`AiError::Disconnected`],
    /// - a 429 with `Retry-After` (up to [`MAX_RETRY_AFTER`]) is retried once after
    ///   `sleep`ing that long; nothing else is retried,
    /// - [`FAILURES_TO_DISCONNECT`] failures in a row (connect, timeout, 429, 5xx)
    ///   disconnect it for [`DISCONNECT_FOR`].
    pub fn run<T>(
        &self,
        id: &str,
        call: impl FnMut() -> Result<T, AiError>,
        sleep: impl Fn(Duration),
    ) -> Result<T, AiError> {
        self.run_with(id, None, call, sleep)
    }

    /// [`run`](Self::run) for a worker that can be cancelled or lose its consent: the
    /// guard is checked right before each send (the retry too) and during the retry
    /// wait, which it cuts short. A stop ends with [`AiError::Stopped`] and is not
    /// counted as a failure of the connection.
    pub fn run_guarded<T>(
        &self,
        id: &str,
        guard: &SendGuard,
        call: impl FnMut() -> Result<T, AiError>,
        sleep: impl Fn(Duration),
    ) -> Result<T, AiError> {
        self.run_with(id, Some(guard), call, sleep)
    }

    fn run_with<T>(
        &self,
        id: &str,
        guard: Option<&SendGuard>,
        mut call: impl FnMut() -> Result<T, AiError>,
        sleep: impl Fn(Duration),
    ) -> Result<T, AiError> {
        if let Some(remaining) = self.disconnected_for(id, Instant::now()) {
            return Err(AiError::Disconnected { remaining });
        }
        if let Some(g) = guard {
            g.check().map_err(AiError::Stopped)?;
        }
        let mut result = call();
        if let Err(AiError::RateLimited {
            retry_after: Some(wait),
            ..
        }) = &result
        {
            if *wait <= MAX_RETRY_AFTER {
                let waited = match guard {
                    Some(g) => g.wait(*wait, &sleep),
                    None => {
                        sleep(*wait);
                        Ok(())
                    }
                };
                if let Err(halt) = waited {
                    self.record(id, result.as_ref().map(|_| ()), Instant::now());
                    return Err(AiError::Stopped(halt));
                }
                result = call();
            }
        }
        self.record(id, result.as_ref().map(|_| ()), Instant::now());
        result
    }
}

/// How one step of [`test_connection`] went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepOutcome {
    Ok(String),
    Unsupported(String),
    /// The server answered 400 or another 4xx: the request was refused, which does not
    /// show the feature is missing (a wrong model name gives the same answer).
    Rejected(String),
    Failed(String),
    Skipped,
}

/// The steps of a connection test.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TestStep {
    Models,
    Chat,
    Vision,
    Embeddings,
    SystemOne,
}

impl TestStep {
    pub fn label(self, lang: Language) -> &'static str {
        lang.pick(match self {
            Self::Models => [
                "모델 목록",
                "Model list",
                "モデル一覧",
                "模型列表",
                "Lista de modelos",
                "Modellliste",
            ],
            Self::Chat => [
                "짧은 대화",
                "Short chat",
                "短い会話",
                "简短对话",
                "Conversación breve",
                "Kurzer Chat",
            ],
            Self::Vision => [
                "이미지 입력",
                "Image input",
                "画像入力",
                "图像输入",
                "Entrada de imagen",
                "Bildeingabe",
            ],
            Self::Embeddings => [
                "임베딩",
                "Embeddings",
                "埋め込み",
                "嵌入",
                "Incrustaciones",
                "Einbettungen",
            ],
            Self::SystemOne => [
                "결정 API (/systemone)",
                "Decision API (/systemone)",
                "決定 API (/systemone)",
                "决策 API (/systemone)",
                "API de decisión (/systemone)",
                "Entscheidungs-API (/systemone)",
            ],
        })
    }
}

/// What [`test_connection`] found.
#[derive(Debug, Clone, PartialEq)]
pub struct TestReport {
    pub steps: Vec<(TestStep, StepOutcome)>,
    pub caps: Capabilities,
    pub models: Vec<String>,
    /// The model the steps used: the connection's, or the first listed one when the
    /// connection has none.
    pub model_used: String,
    /// The key was refused: fix it before anything else.
    pub auth_failed: bool,
}

/// A 1×1 PNG for the image step.
pub const TEST_PNG_DATA_URL: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

fn outcome<T>(
    r: &Result<T, AiError>,
    lang: Language,
    ok: impl FnOnce(&T) -> String,
) -> StepOutcome {
    match r {
        Ok(v) => StepOutcome::Ok(ok(v)),
        Err(e @ AiError::Unsupported { .. }) => StepOutcome::Unsupported(e.message(lang)),
        Err(e @ AiError::Rejected { .. }) => StepOutcome::Rejected(e.message(lang)),
        Err(e) => StepOutcome::Failed(e.message(lang)),
    }
}

/// Tests a connection: `GET /models`, a short chat, a 1×1 image, an embedding and a
/// `/systemone` call. Each answer sets one flag in the returned capabilities, so the
/// user does not have to know what the server supports. A refused key (401/403) or an
/// unreachable server stops the test after the first step.
///
/// Only a fixed sample (a test sentence and a 1×1 image) is sent, never user data, and
/// only when the user presses the test button; it is not recorded as consent.
///
/// A connection without a model uses the first model of the list for every step. A
/// refused chat (400) leaves the chat flag as it was: it more often means a wrong model
/// or parameter than a server without chat.
pub fn test_connection(client: &OpenAiCompatClient, lang: Language) -> TestReport {
    let mut steps = Vec::new();
    let mut caps = Capabilities {
        embedding_dim: None,
        tested: true,
        ..client.target.caps.clone()
    };
    let models = client.models();
    let stop = matches!(
        models,
        Err(AiError::Auth { .. }
            | AiError::Connect(_)
            | AiError::Transport(_)
            | AiError::Timeout(_))
    );
    let mut auth_failed = matches!(models, Err(AiError::Auth { .. }));
    steps.push((
        TestStep::Models,
        match &models {
            Err(AiError::Unsupported { .. }) => StepOutcome::Unsupported(
                lang.pick([
                    "모델 목록 없음. 나머지 단계는 계속합니다",
                    "no model list; the other steps still run",
                    "モデル一覧がありません。残りの段階は続けます",
                    "没有模型列表。其余步骤仍会继续",
                    "no hay lista de modelos; los demás pasos siguen",
                    "keine Modellliste; die übrigen Schritte laufen weiter",
                ])
                .to_string(),
            ),
            r => outcome(r, lang, |m| {
                let n = m.len().to_string();
                fill(
                    lang,
                    [
                        "모델 {}개",
                        "{} model(s)",
                        "モデル {} 個",
                        "{} 个模型",
                        "{} modelo(s)",
                        "{} Modell(e)",
                    ],
                    &[&n],
                )
            }),
        },
    ));
    let models: Vec<String> = models
        .unwrap_or_default()
        .into_iter()
        .map(|m| m.id)
        .collect();
    let mut model_used = client.target.model.trim().to_string();
    if model_used.is_empty() {
        model_used = models.first().cloned().unwrap_or_default();
    }
    if stop {
        for step in [
            TestStep::Chat,
            TestStep::Vision,
            TestStep::Embeddings,
            TestStep::SystemOne,
        ] {
            steps.push((step, StepOutcome::Skipped));
        }
        return TestReport {
            steps,
            caps: client.target.caps.clone(),
            models: Vec::new(),
            model_used,
            auth_failed,
        };
    }
    let picked;
    let client = if model_used != client.target.model {
        picked = OpenAiCompatClient::new(ConnectionTarget {
            model: model_used.clone(),
            ..client.target.clone()
        });
        &picked
    } else {
        client
    };
    let ok_text = || "OK".to_string();

    let chat = client.chat(&ChatRequest {
        system: "You are a connection test.".to_string(),
        user: "Reply with the single word OK.".to_string(),
        image_data_url: None,
        max_tokens: Some(16),
        json_schema: None,
    });
    match &chat {
        Ok(_) => caps.chat = true,
        Err(AiError::Rejected { .. }) => {}
        Err(_) => caps.chat = false,
    }
    // Servers without a model list may refuse the key only here.
    auth_failed |= matches!(chat, Err(AiError::Auth { .. }));
    steps.push((TestStep::Chat, outcome(&chat, lang, |_| ok_text())));

    let vision = client.chat(&ChatRequest {
        system: "You are a connection test.".to_string(),
        user: "What color is this image? One word.".to_string(),
        image_data_url: Some(TEST_PNG_DATA_URL.to_string()),
        max_tokens: Some(16),
        json_schema: None,
    });
    caps.vision = vision.is_ok();
    steps.push((TestStep::Vision, outcome(&vision, lang, |_| ok_text())));

    let embed = client.embeddings(&["connection test".to_string()]);
    let dim = embed
        .as_ref()
        .ok()
        .and_then(|v| v.first())
        .map(|v| v.len() as u32)
        .filter(|n| *n > 0);
    caps.embeddings = dim.is_some();
    caps.embedding_dim = dim;
    steps.push((
        TestStep::Embeddings,
        match (&embed, dim) {
            (Ok(_), None) => StepOutcome::Unsupported(
                lang.pick([
                    "빈 벡터",
                    "empty vector",
                    "空のベクトル",
                    "空向量",
                    "vector vacío",
                    "leerer Vektor",
                ])
                .to_string(),
            ),
            _ => outcome(&embed, lang, |_| {
                let n = dim.unwrap_or(0).to_string();
                fill(
                    lang,
                    [
                        "{}차원",
                        "{} dimensions",
                        "{} 次元",
                        "{} 维",
                        "{} dimensiones",
                        "{} Dimensionen",
                    ],
                    &[&n],
                )
            }),
        },
    ));

    let decide = client.decide(&serde_json::json!({
        "state": "connection test",
        "questions": { "q": { "type": "noul", "instructions": "Is this a test?" } }
    }));
    caps.systemone = decide.as_ref().is_ok_and(|v| v.get("answers").is_some());
    steps.push((
        TestStep::SystemOne,
        match &decide {
            Ok(v) if v.get("answers").is_none() => StepOutcome::Unsupported(
                lang.pick([
                    "응답에 answers가 없음",
                    "no answers in the reply",
                    "応答に answers がありません",
                    "响应中没有 answers",
                    "no hay answers en la respuesta",
                    "keine answers in der Antwort",
                ])
                .to_string(),
            ),
            r => outcome(r, lang, |_| ok_text()),
        },
    ));

    TestReport {
        steps,
        caps,
        models,
        model_used,
        auth_failed,
    }
}

/// Turns off the flag a real call just showed to be unsupported (404/405/501, or a
/// refused image). Returns whether something changed, so the caller can tell the user
/// and save.
///
/// No callers yet: only script generation goes through connections in this release,
/// and a failed chat is shown, not turned off. It is wired in by the classify and
/// image PRs (plan 3.7.3).
pub fn turn_off_unsupported(caps: &mut Capabilities, feature: AiFeature, err: &AiError) -> bool {
    let unsupported = matches!(
        (feature, err),
        (_, AiError::Unsupported { .. })
            | (AiFeature::Vision, AiError::Rejected { status: 400, .. })
    );
    if !unsupported {
        return false;
    }
    let flag = match feature {
        AiFeature::Vision => &mut caps.vision,
        AiFeature::Embed => &mut caps.embeddings,
        // Chat failing with 404 usually means a wrong URL or model, not a server
        // without chat; the error is shown instead.
        AiFeature::Script | AiFeature::Classify => return false,
    };
    std::mem::replace(flag, false)
}

/// A read or write to try again. The stop flag is looked at between them.
fn io_again(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::TimedOut
            | std::io::ErrorKind::WouldBlock
            | std::io::ErrorKind::Interrupted
    )
}

fn stopped_chat() -> AiError {
    AiError::Stopped(Halt::Cancelled)
}

/// Failures that happen before the request is sent. A later I/O error is
/// [`AiError::Transport`], so a retry cannot run the same request twice.
fn connect_phase(kind: ureq::ErrorKind) -> bool {
    matches!(
        kind,
        ureq::ErrorKind::InvalidUrl
            | ureq::ErrorKind::UnknownScheme
            | ureq::ErrorKind::Dns
            | ureq::ErrorKind::InsecureRequestHttpsOnly
            | ureq::ErrorKind::ConnectionFailed
            | ureq::ErrorKind::InvalidProxyUrl
            | ureq::ErrorKind::ProxyConnect
    )
}

fn connect_stopping(
    addr: std::net::SocketAddr,
    deadline: Instant,
    stop: &AtomicBool,
) -> Result<TcpStream, AiError> {
    loop {
        if stop.load(Ordering::SeqCst) {
            return Err(stopped_chat());
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(AiError::Timeout("could not connect in time".into()));
        }
        let slice = (deadline - now).min(GUARD_POLL);
        match TcpStream::connect_timeout(&addr, slice) {
            Ok(stream) => return Ok(stream),
            Err(e) if io_again(&e) => {}
            Err(e) => return Err(AiError::Connect(e.to_string())),
        }
    }
}

fn write_stopping(
    stream: &mut TcpStream,
    bytes: &[u8],
    deadline: Instant,
    stop: &AtomicBool,
    key: &SecretString,
) -> Result<(), AiError> {
    stream
        .set_write_timeout(Some(GUARD_POLL))
        .map_err(|e| AiError::Transport(clean_error_text(&e.to_string(), key)))?;
    let mut sent = 0;
    while sent < bytes.len() {
        if stop.load(Ordering::SeqCst) {
            let _ = stream.shutdown(Shutdown::Both);
            return Err(stopped_chat());
        }
        if Instant::now() >= deadline {
            let _ = stream.shutdown(Shutdown::Both);
            return Err(AiError::Timeout(
                "could not send the question in time".into(),
            ));
        }
        match stream.write(&bytes[sent..]) {
            Ok(0) => {
                return Err(AiError::Transport(
                    "the server closed the connection".into(),
                ))
            }
            Ok(n) => sent += n,
            Err(e) if io_again(&e) => {}
            Err(e) => return Err(AiError::Transport(clean_error_text(&e.to_string(), key))),
        }
    }
    Ok(())
}

/// The largest chat answer kept. A question reading is a small JSON object.
const MAX_CHAT_BYTES: usize = 1024 * 1024;

fn read_stopping(
    stream: &mut TcpStream,
    deadline: Instant,
    stop: &AtomicBool,
    key: &SecretString,
) -> Result<Vec<u8>, AiError> {
    stream
        .set_read_timeout(Some(GUARD_POLL))
        .map_err(|e| AiError::Transport(clean_error_text(&e.to_string(), key)))?;
    let mut buf = Vec::new();
    let mut tmp = [0u8; 8192];
    loop {
        if stop.load(Ordering::SeqCst) {
            let _ = stream.shutdown(Shutdown::Both);
            return Err(stopped_chat());
        }
        if Instant::now() >= deadline {
            let _ = stream.shutdown(Shutdown::Both);
            return Err(AiError::Timeout("no answer in time".into()));
        }
        if http_message_complete(&buf) {
            return Ok(buf);
        }
        match stream.read(&mut tmp) {
            Ok(0) => return Ok(buf),
            Ok(n) => {
                buf.extend_from_slice(&tmp[..n]);
                if buf.len() > MAX_CHAT_BYTES {
                    let _ = stream.shutdown(Shutdown::Both);
                    return Err(AiError::BadResponse("the answer is too large".into()));
                }
            }
            Err(e) if io_again(&e) => {}
            Err(e) => {
                if stop.load(Ordering::SeqCst) {
                    return Err(stopped_chat());
                }
                return Err(AiError::Transport(clean_error_text(&e.to_string(), key)));
            }
        }
    }
}

/// Headers and a full body are in `buf`. A message with no length waits for
/// the server to close the connection, so this stays false until then.
fn http_message_complete(buf: &[u8]) -> bool {
    let Some(split) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
        return false;
    };
    let head = String::from_utf8_lossy(&buf[..split]);
    let body = &buf[split + 4..];
    if header_value(&head, "transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        return decode_chunked(body).is_some();
    }
    match header_value(&head, "content-length").and_then(|v| v.parse::<usize>().ok()) {
        Some(n) => body.len() >= n,
        None => false,
    }
}

fn header_value<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().find_map(|line| {
        let (n, v) = line.split_once(':')?;
        n.trim().eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

fn decode_chunked(mut body: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let end = body.windows(2).position(|w| w == b"\r\n")?;
        let line = std::str::from_utf8(&body[..end]).ok()?;
        let size_hex = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16).ok()?;
        body = &body[end + 2..];
        if size == 0 {
            return Some(out);
        }
        if body.len() < size + 2 || &body[size..size + 2] != b"\r\n" {
            return None;
        }
        out.extend_from_slice(&body[..size]);
        body = &body[size + 2..];
    }
}

fn error_status(status: u16, body: String, retry_after: Option<Duration>) -> AiError {
    match status {
        401 | 403 => AiError::Auth { status, body },
        429 => AiError::RateLimited { retry_after, body },
        404 | 405 | 501 => AiError::Unsupported { status, body },
        500..=599 => AiError::Server { status, body },
        _ => AiError::Rejected { status, body },
    }
}

fn chat_message(v: &serde_json::Value) -> Result<String, AiError> {
    let content = &v["choices"][0]["message"]["content"];
    if let Some(text) = content.as_str() {
        return Ok(text.to_string());
    }
    // Some servers answer with content parts.
    if let Some(parts) = content.as_array() {
        let text: String = parts
            .iter()
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("");
        return Ok(text);
    }
    Err(AiError::BadResponse(
        "no choices[0].message.content in the answer".to_string(),
    ))
}

fn parse_chat_response(buf: &[u8], key: &SecretString) -> Result<String, AiError> {
    let split = buf
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| AiError::BadResponse("no http headers in the answer".into()))?;
    let head = String::from_utf8_lossy(&buf[..split]).into_owned();
    let raw = &buf[split + 4..];
    let body = if header_value(&head, "transfer-encoding")
        .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    {
        decode_chunked(raw).ok_or_else(|| AiError::BadResponse("broken chunked answer".into()))?
    } else if let Some(n) = header_value(&head, "content-length").and_then(|v| v.parse().ok()) {
        if raw.len() < n {
            return Err(AiError::BadResponse("the answer ended early".into()));
        }
        raw[..n].to_vec()
    } else {
        raw.to_vec()
    };
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| AiError::BadResponse("no http status in the answer".into()))?;
    if status != 200 {
        let retry_after = header_value(&head, "retry-after")
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(Duration::from_secs);
        let text = clean_error_text(&String::from_utf8_lossy(&body), key);
        return Err(error_status(status, text, retry_after));
    }
    let v: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|e| AiError::BadResponse(clean_error_text(&e.to_string(), key)))?;
    chat_message(&v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::thread;

    fn target_at(port: u16) -> ConnectionTarget {
        ConnectionTarget {
            id: "question-reader".into(),
            name: "question reader".into(),
            base_url: format!("http://127.0.0.1:{port}"),
            model: "reader".into(),
            key: SecretString::new("test-key"),
            timeout: Duration::from_secs(2),
            thinking_off: ThinkingOff::None,
            temperature: Some(0.0),
            max_tokens: None,
            caps: Capabilities::default(),
        }
    }

    /// Reads one request, then either answers or holds the socket open.
    fn accept_one(hold: bool) -> (u16, mpsc::Receiver<String>, mpsc::Receiver<()>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (req_tx, req_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut buf = Vec::new();
            let mut tmp = [0u8; 2048];
            let until = Instant::now() + Duration::from_secs(2);
            while Instant::now() < until && !http_message_complete(&buf) {
                match stream.read(&mut tmp) {
                    Ok(0) => break,
                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    Err(e) if io_again(&e) => {}
                    Err(_) => break,
                }
            }
            let _ = req_tx.send(String::from_utf8_lossy(&buf).into_owned());
            if hold {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut one = [0u8; 1];
                let _ = stream.read(&mut one);
                let _ = done_tx.send(());
            } else {
                let body = br#"{"choices":[{"message":{"content":"ok-answer"}}]}"#;
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body);
                let _ = done_tx.send(());
            }
        });
        (port, req_rx, done_rx)
    }

    #[test]
    fn a_question_chat_reads_the_answer() {
        let (port, req_rx, _done) = accept_one(false);
        let client = OpenAiCompatClient::new(target_at(port));
        let stop = AtomicBool::new(false);
        let got = client
            .chat_stopping(
                &ChatRequest {
                    user: "고양이 무거운 거".into(),
                    ..ChatRequest::default()
                },
                &stop,
            )
            .unwrap();
        assert_eq!(got, "ok-answer");
        let sent = req_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(sent.contains("고양이 무거운 거"), "{sent}");
        assert!(sent.contains("Bearer test-key"), "{sent}");
        assert!(
            sent.contains("\"temperature\":0.0") || sent.contains("\"temperature\":0"),
            "{sent}"
        );
    }

    /// Setting stop closes the socket. The call returns without the server's
    /// answer, and the server sees the connection end.
    #[test]
    fn stopping_a_question_chat_closes_the_socket() {
        let (port, req_rx, closed) = accept_one(true);
        let client = OpenAiCompatClient::new(target_at(port));
        let stop = Arc::new(AtomicBool::new(false));
        let stop_in = Arc::clone(&stop);
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let result = client.chat_stopping(
                &ChatRequest {
                    user: "고양이 무거운 거".into(),
                    ..ChatRequest::default()
                },
                &stop_in,
            );
            let _ = tx.send(result);
        });
        let sent = req_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("the request was not sent");
        assert!(sent.contains("고양이 무거운 거"), "{sent}");
        let started = Instant::now();
        stop.store(true, Ordering::SeqCst);
        let result = rx
            .recv_timeout(Duration::from_secs(1))
            .expect("the chat kept running after stop");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "stop took {:?}",
            started.elapsed()
        );
        assert_eq!(result, Err(AiError::Stopped(Halt::Cancelled)));
        closed
            .recv_timeout(Duration::from_secs(1))
            .expect("the server still held the socket");
    }

    #[test]
    fn each_mismatch_phrase_matches_on_its_own_and_a_bare_not_supported_does_not() {
        // One phrase each: an `||` changed to `&&` drops a phrase that stands alone.
        for phrase in [
            "without text generation",
            "use /v1/systemone",
            "not a decision model",
            "does not support model",
            "does not support endpoint",
            "does not support chat/completions",
            "does not support systemone",
            "does not support text generation",
            "not supported model",
            "not supported endpoint",
            "not supported chat/completions",
            "not supported systemone",
            "not supported text generation",
        ] {
            assert!(endpoint_does_not_fit(phrase), "{phrase}");
        }
        // Broadening to any "not supported" would accept this.
        assert!(!endpoint_does_not_fit("feature X is not supported"));
        assert!(!endpoint_does_not_fit("does not support"));
        assert!(!endpoint_does_not_fit("the model is slow"));
        assert!(!endpoint_does_not_fit(r#"{"error":{"message":"broken"}}"#));
        assert!(!endpoint_does_not_fit(
            r#"{"error":{"message":"Loading model","code":503}}"#
        ));
    }

    #[test]
    fn wrong_endpoint_reads_only_http_status_and_body() {
        assert!(AiError::Unsupported {
            status: 501,
            body: "use /v1/systemone".into(),
        }
        .wrong_endpoint());
        assert!(AiError::Server {
            status: 500,
            body: "without text generation".into(),
        }
        .wrong_endpoint());
        assert!(AiError::Rejected {
            status: 400,
            body: "not a decision model".into(),
        }
        .wrong_endpoint());
        assert!(AiError::Auth {
            status: 401,
            body: "does not support chat/completions".into(),
        }
        .wrong_endpoint());
        assert!(AiError::RateLimited {
            retry_after: None,
            body: "not supported systemone".into(),
        }
        .wrong_endpoint());
        assert!(!AiError::Unsupported {
            status: 501,
            body: "feature X is not supported".into(),
        }
        .wrong_endpoint());
        assert!(!AiError::Timeout("use /v1/systemone".into()).wrong_endpoint());
        assert!(!AiError::Connect("not a decision model".into()).wrong_endpoint());
        assert!(!AiError::Transport("not a decision model".into()).wrong_endpoint());
        assert!(!AiError::BadResponse("without text generation".into()).wrong_endpoint());
    }
}
