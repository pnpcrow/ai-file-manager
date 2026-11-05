//! AI classification for "Organize" (PR 8): which template folder each file goes to.
//!
//! The pure core ([`state_json`], [`systemone_request`], [`read_systemone`],
//! [`chat_request`], [`read_chat`], [`decide`]) builds the requests and checks the
//! answers. The model sees a file's name, extension, size and modified date, never its
//! contents. An answer counts only if it is one of the offered folders; a d1 answer
//! also needs at least the confidence threshold. It replaces a rule result only below
//! [`RULE_TRUST_THRESHOLD`]; a more confident rule result is kept, and marked as a
//! conflict when the AI disagrees. Every other file keeps its rule result, with the
//! reason why.
//!
//! [`route_for`] picks where the requests go (on the UI thread: it only reads the
//! config, the install record and the connection health) and [`run`] sends them (on a
//! worker thread). Nothing goes to an external connection without the user's consent
//! for classification, and a route that cannot be used falls back to the rules, never
//! to another AI (plan 3.7.5).

use crate::ai_connection::{
    AiEndpoint, AiError, AiFeature, ConnectionHealth, ConnectionTarget, Halt, OpenAiCompatClient,
    SendGuard,
};
use crate::ai_runtime::{BuiltInOrganizeTemplate, LocalModel, ModelInstallerHub};
use crate::config::{AiConfig, FeatureRoute, Language};
use crate::fs_engine::FileEntry;
use crate::i18n::I18n;
use crate::llm::installer::FeatureStatus;
use crate::llm::launch::Role;
use crate::llm::manifest::Feature;
use crate::llm::store::Layout;
use crate::llm::supervisor::{self, RuntimeError};
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Files per request: one shared state and one choice question per file.
pub const BATCH_SIZE: usize = 32;

/// Where a file's folder came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Rules,
    /// d1 on the app's own llama-server.
    D1Local,
    /// `/v1/systemone` of an external connection.
    D1External,
    /// A chat model of an external connection (no probabilities).
    ExternalChat,
}

impl Source {
    pub fn label(self, is_ko: bool) -> &'static str {
        self.name(&crate::i18n::I18n::ko_or_en(is_ko))
    }

    pub fn name(self, i18n: &crate::i18n::I18n) -> &'static str {
        i18n.pick(match self {
            Source::Rules => ["규칙", "Rules", "ルール", "规则", "Reglas", "Regeln"],
            Source::D1Local => [
                "d1 로컬",
                "d1 local",
                "d1 ローカル",
                "d1 本地",
                "d1 local",
                "d1 lokal",
            ],
            Source::D1External => [
                "d1 외부",
                "d1 external",
                "d1 外部",
                "d1 外部",
                "d1 externo",
                "d1 extern",
            ],
            Source::ExternalChat => [
                "외부 LLM",
                "External LLM",
                "外部 LLM",
                "外部 LLM",
                "LLM externo",
                "Externes LLM",
            ],
        })
    }
}

/// What the model may know about one file. No contents and no folder path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFacts {
    pub name: String,
    pub extension: String,
    pub size: u64,
    pub modified: String,
}

impl FileFacts {
    pub fn of(entry: &FileEntry) -> Self {
        FileFacts {
            name: entry.name.clone(),
            extension: entry.extension.clone(),
            size: entry.size,
            modified: entry.modified_str.clone(),
        }
    }
}

/// One file's folder and why. `confidence` is `None` when the source gives none
/// (external chat).
#[derive(Debug, Clone, PartialEq)]
pub struct Guess {
    pub folder: String,
    pub confidence: Option<f32>,
    pub source: Source,
    pub reason: String,
    /// A confident rule result that an acceptable AI answer disagreed with: the AI's
    /// folder, for the user to review. The rule result is kept.
    pub conflict: Option<String>,
}

/// What a model said about one file, after the whitelist check.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// One of the offered folders, with the model's confidence when it gives one.
    Answer(String, Option<f32>),
    /// An answer that is not one of the offered folders.
    /// The model's text, cut to [`MAX_ANSWER_CHARS`] ([`clip_answer`]).
    NotInList(String),
    /// No usable answer for this file.
    Missing,
}

/// The folders a template offers, in order, each once. They are the only answers
/// accepted.
pub fn candidate_folders(tpl: &BuiltInOrganizeTemplate) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (folder, _, _) in &tpl.folder_rules {
        if !out.iter().any(|f| f == folder) {
            out.push((*folder).to_string());
        }
    }
    out
}

/// The template's keywords per folder, as option descriptions for d1.
pub fn folder_hints(tpl: &BuiltInOrganizeTemplate) -> Vec<(String, String)> {
    candidate_folders(tpl)
        .into_iter()
        .map(|f| {
            let words: Vec<&str> = tpl
                .folder_rules
                .iter()
                .filter(|(name, _, _)| *name == f)
                .flat_map(|(_, kw, _)| kw.iter().copied())
                .collect();
            (f, words.join(", "))
        })
        .collect()
}

/// The ids of a batch's files in the requests: `f0`, `f1`, …
pub fn file_id(i: usize) -> String {
    format!("f{}", i)
}

/// The state shared by all questions of one batch: per file only its id, name,
/// extension, size and modified date.
pub fn state_json(batch: &[FileFacts]) -> Value {
    let files: Vec<Value> = batch
        .iter()
        .enumerate()
        .map(|(i, f)| {
            json!({
                "id": file_id(i),
                "name": f.name,
                "extension": f.extension,
                "size_bytes": f.size,
                "modified": f.modified,
            })
        })
        .collect();
    json!({
        "task": "Sort these files into folders by their name, extension, size and date.",
        "files": files,
    })
}

/// The `/v1/systemone` request for one batch: one `choice` question per file, the
/// options being `folders` (described by `hints` when given).
pub fn systemone_request(
    batch: &[FileFacts],
    folders: &[String],
    hints: &[(String, String)],
) -> Value {
    let mut criteria = Map::new();
    for f in folders {
        let hint = hints
            .iter()
            .find(|(name, h)| name == f && !h.is_empty())
            .map(|(_, h)| Value::String(format!("For example: {}", h)));
        criteria.insert(f.clone(), hint.unwrap_or(Value::Null));
    }
    let mut questions = Map::new();
    for (i, f) in batch.iter().enumerate() {
        questions.insert(
            file_id(i),
            json!({
                "type": "choice",
                "instructions": format!(
                    "Which folder should the file with id \"{}\" (\"{}\") go into?",
                    file_id(i),
                    f.name
                ),
                "criteria": Value::Object(criteria.clone()),
            }),
        );
    }
    json!({ "state": state_json(batch), "questions": Value::Object(questions) })
}

/// [`systemone_request`] with the template's keywords as option descriptions.
pub fn systemone_request_for(batch: &[FileFacts], tpl: &BuiltInOrganizeTemplate) -> Value {
    systemone_request(batch, &candidate_folders(tpl), &folder_hints(tpl))
}

/// Reads a `/v1/systemone` answer for a batch of `n` files. The confidence is the
/// answer's `confidence`, or else the chosen option's probability.
pub fn read_systemone(answer: &Value, n: usize, folders: &[String]) -> Vec<Verdict> {
    let answers = answer.get("answers");
    (0..n)
        .map(|i| {
            let Some(a) = answers.and_then(|a| a.get(file_id(i))) else {
                return Verdict::Missing;
            };
            let Some(choice) = a.get("choice").and_then(Value::as_str) else {
                return Verdict::Missing;
            };
            if !folders.iter().any(|f| f == choice) {
                return Verdict::NotInList(clip_answer(choice));
            }
            let conf = a
                .get("confidence")
                .and_then(Value::as_f64)
                .or_else(|| {
                    a.get("probabilities")
                        .and_then(|p| p.get(choice))
                        .and_then(Value::as_f64)
                })
                .map(|c| c as f32);
            Verdict::Answer(choice.to_string(), conf)
        })
        .collect()
}

/// The chat request for one batch: the same facts as JSON, and the folders to pick
/// from. The model is asked for JSON only.
pub fn chat_request(batch: &[FileFacts], folders: &[String]) -> crate::ai_connection::ChatRequest {
    let state = state_json(batch);
    let user = json!({ "folders": folders, "files": state["files"] }).to_string();
    crate::ai_connection::ChatRequest {
        system: "You sort files into folders. For every file in the user's JSON pick exactly \
                 one folder from \"folders\", written exactly as given. Answer with JSON only, \
                 no other text: {\"answers\": {\"<file id>\": \"<folder>\"}}."
            .to_string(),
        user,
        image_data_url: None,
        max_tokens: Some(64 + 48 * batch.len() as u32),
        json_schema: None,
    }
}

/// The first JSON object in a model's text: the whole text, a ``` fence, or an object
/// inside prose.
pub fn extract_json(text: &str) -> Option<Value> {
    let t = text.trim();
    if let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(t) {
        return Some(v);
    }
    let mut rest = t;
    while let Some(start) = rest.find("```") {
        let after = &rest[start + 3..];
        let Some(end) = after.find("```") else {
            break;
        };
        let body = after[..end].trim_start_matches(|c: char| c.is_ascii_alphanumeric());
        if let Ok(v @ Value::Object(_)) = serde_json::from_str::<Value>(body.trim()) {
            return Some(v);
        }
        rest = &after[end + 3..];
    }
    for (i, _) in t.match_indices('{') {
        let mut it = serde_json::Deserializer::from_str(&t[i..]).into_iter::<Value>();
        if let Some(Ok(v @ Value::Object(_))) = it.next() {
            return Some(v);
        }
    }
    None
}

/// Reads a chat answer for a batch of `n` files: `{"answers": {id: folder}}` or the
/// map alone. Only offered folders count; there is no confidence.
pub fn read_chat(text: &str, n: usize, folders: &[String]) -> Vec<Verdict> {
    let v = extract_json(text);
    let map = v
        .as_ref()
        .map(|v| v.get("answers").filter(|a| a.is_object()).unwrap_or(v));
    (0..n)
        .map(|i| match map.and_then(|m| m.get(file_id(i))) {
            None | Some(Value::Null) => Verdict::Missing,
            Some(Value::String(s)) if folders.iter().any(|f| f == s.trim()) => {
                Verdict::Answer(s.trim().to_string(), None)
            }
            Some(Value::String(s)) => Verdict::NotInList(clip_answer(s)),
            Some(other) => Verdict::NotInList(clip_answer(&other.to_string())),
        })
        .collect()
}

/// The most of a model's unusable answer kept for the reason line.
pub const MAX_ANSWER_CHARS: usize = 64;

/// A model's answer as shown in a reason: control characters become spaces, and past
/// [`MAX_ANSWER_CHARS`] characters it is cut and ends with "…".
pub fn clip_answer(text: &str) -> String {
    let clean = |c: char| if c.is_control() { ' ' } else { c };
    if text.chars().count() <= MAX_ANSWER_CHARS {
        return text.chars().map(clean).collect();
    }
    let mut out: String = text.chars().take(MAX_ANSWER_CHARS).map(clean).collect();
    out.push('…');
    out
}

fn pct(x: f32) -> String {
    format!("{:.0}%", x * 100.0)
}

/// A rule result at least this confident is kept: an AI answer replaces only a rule
/// result below it ([`decide`]).
pub const RULE_TRUST_THRESHOLD: f32 = 0.9;

/// One file's result. An AI answer is acceptable when it is an offered folder and, for
/// d1, has a confidence of at least `threshold` (chat answers have none and get no
/// threshold). It replaces the rule result only when the rule's confidence is below
/// [`RULE_TRUST_THRESHOLD`]. Against a more confident rule result the rule result is
/// kept: when the two disagree it is marked as a conflict for the user to review.
/// Every other file keeps its rule result, with the reason why.
pub fn decide(
    rule: &Guess,
    verdict: &Verdict,
    source: Source,
    threshold: f32,
    is_ko: bool,
) -> Guess {
    let fallback = |why: String| Guess {
        reason: format!("{} ({})", rule.reason, why),
        ..rule.clone()
    };
    let (folder, confidence, said) = match verdict {
        Verdict::Answer(folder, conf) => match (source, conf) {
            (Source::ExternalChat, _) => (
                folder,
                None,
                if is_ko {
                    format!("외부 LLM 판단(확률 없음) → {}", folder)
                } else {
                    format!("External LLM's pick (no probability) → {}", folder)
                },
            ),
            (_, Some(p)) if *p >= threshold => (
                folder,
                Some(*p),
                match (source, is_ko) {
                    (Source::D1External, true) => format!("d1(외부) 판단 {} → {}", pct(*p), folder),
                    (Source::D1External, false) => {
                        format!("d1 (external) {} → {}", pct(*p), folder)
                    }
                    (_, true) => format!("d1(로컬) 판단 {} → {}", pct(*p), folder),
                    (_, false) => format!("d1 (local) {} → {}", pct(*p), folder),
                },
            ),
            (_, Some(p)) => {
                return fallback(if is_ko {
                    format!("AI 확률 {} < 기준 {}", pct(*p), pct(threshold))
                } else {
                    format!("AI confidence {} < threshold {}", pct(*p), pct(threshold))
                })
            }
            (_, None) => {
                return fallback(if is_ko {
                    "AI 답에 확률 없음".to_string()
                } else {
                    "the AI's answer has no confidence".to_string()
                })
            }
        },
        Verdict::NotInList(v) => {
            return fallback(if is_ko {
                format!("AI 답 '{}'은 후보 폴더가 아님", v)
            } else {
                format!("the AI's answer '{}' is not an offered folder", v)
            })
        }
        Verdict::Missing => {
            return fallback(if is_ko {
                "AI 답 없음".to_string()
            } else {
                "no answer from the AI".to_string()
            })
        }
    };
    let rule_conf = rule.confidence.unwrap_or(0.0);
    if rule_conf < RULE_TRUST_THRESHOLD {
        return Guess {
            folder: folder.clone(),
            confidence,
            source,
            reason: said,
            conflict: None,
        };
    }
    if *folder == rule.folder {
        return fallback(if is_ko {
            format!(
                "규칙 {} ≥ {}, AI도 같은 답",
                pct(rule_conf),
                pct(RULE_TRUST_THRESHOLD)
            )
        } else {
            format!(
                "rule {} ≥ {}, the AI agrees",
                pct(rule_conf),
                pct(RULE_TRUST_THRESHOLD)
            )
        });
    }
    Guess {
        conflict: Some(folder.clone()),
        ..fallback(if is_ko {
            format!(
                "충돌: 규칙 {} ≥ {}라 규칙을 유지, {} — 확인하세요",
                pct(rule_conf),
                pct(RULE_TRUST_THRESHOLD),
                said
            )
        } else {
            format!(
                "conflict: the rule is {} ≥ {}, so it is kept; {} — please review",
                pct(rule_conf),
                pct(RULE_TRUST_THRESHOLD),
                said
            )
        })
    }
}

/// How long the worker waits for the local model to load. Longer, and this run uses
/// the rules with "모델 준비 중" while the model goes on loading.
pub const LOCAL_READY_WAIT: Duration = Duration::from_secs(20);

/// Where the local classify model stands, from the install record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalState {
    Ready,
    NotInstalled,
    Damaged(String),
    Installing,
    /// No data folder or no runtime for this computer.
    Unavailable,
}

/// The local classify model's state as the hub knows it. Reads the install record at
/// most every few seconds and checks file sizes only, so it is cheap on the UI thread.
pub fn local_state(hub: &mut ModelInstallerHub) -> LocalState {
    let ready = |m: &LocalModel| {
        matches!(
            m,
            LocalModel::Status(FeatureStatus::Installed | FeatureStatus::UpdateAvailable)
        )
    };
    let plain = hub.local_model_line(Feature::Classify).model;
    if ready(&plain) || ready(&hub.local_model_line(Feature::ClassifyImages).model) {
        return LocalState::Ready;
    }
    match plain {
        LocalModel::Installing => LocalState::Installing,
        LocalModel::Unavailable => LocalState::Unavailable,
        LocalModel::Status(FeatureStatus::Damaged(f)) => LocalState::Damaged(f),
        LocalModel::Status(_) => LocalState::NotInstalled,
    }
}

/// Why a run uses the rules only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RulesWhy {
    /// Classification is set to the rules: today's behaviour, nothing to say.
    Off,
    /// The local model was chosen but cannot be used.
    Local(LocalState),
    /// The chosen connection is gone from the settings.
    NoConnection,
    /// The connection (named) is external and classification was not allowed for it.
    NoConsent(String),
    /// The connection (named) failed too often and is left alone for a while.
    Disconnected(String, Duration),
    /// The connection (named) has neither chat nor `/v1/systemone`.
    NoCapability(String),
}

impl RulesWhy {
    /// The line shown above the plan; `None` for [`RulesWhy::Off`].
    pub fn message(&self, is_ko: bool) -> Option<String> {
        let ko = is_ko;
        Some(match self {
            RulesWhy::Off => return None,
            RulesWhy::Local(LocalState::NotInstalled) if ko => {
                "로컬 분류 모델(d1)이 설치되지 않아 규칙으로 분류했습니다.".into()
            }
            RulesWhy::Local(LocalState::NotInstalled) => {
                "The local classify model (d1) is not installed, so the rules were used.".into()
            }
            RulesWhy::Local(LocalState::Damaged(f)) if ko => {
                format!("로컬 분류 모델 파일({})이 손상되어 규칙으로 분류했습니다.", f)
            }
            RulesWhy::Local(LocalState::Damaged(f)) => {
                format!("A file of the local classify model ({}) is damaged, so the rules were used.", f)
            }
            RulesWhy::Local(LocalState::Installing) if ko => {
                "로컬 분류 모델을 설치하는 중이라 규칙으로 분류했습니다.".into()
            }
            RulesWhy::Local(LocalState::Installing) => {
                "The local classify model is being installed, so the rules were used.".into()
            }
            RulesWhy::Local(_) if ko => {
                "이 컴퓨터에서는 로컬 분류 모델을 쓸 수 없어 규칙으로 분류했습니다.".into()
            }
            RulesWhy::Local(_) => {
                "The local classify model cannot run on this computer, so the rules were used.".into()
            }
            RulesWhy::NoConnection if ko => {
                "분류에 고른 AI 연결이 없어 규칙으로 분류했습니다. 설정에서 다시 고르세요.".into()
            }
            RulesWhy::NoConnection => {
                "The AI connection chosen for classification is gone, so the rules were used. Choose one again in the settings.".into()
            }
            RulesWhy::NoConsent(name) if ko => format!(
                "'{}'에 파일 정보를 보내는 데 동의하지 않아 아무것도 보내지 않고 규칙으로 분류했습니다. AI 설정에서 동의할 수 있습니다.",
                name
            ),
            RulesWhy::NoConsent(name) => format!(
                "Sending file details to '{}' was not allowed, so nothing was sent and the rules were used. You can allow it in the AI settings.",
                name
            ),
            RulesWhy::Disconnected(name, left) if ko => format!(
                "'{}' 연결이 끊겨({}초 뒤 다시 시도) 규칙으로 분류했습니다.",
                name,
                left.as_secs()
            ),
            RulesWhy::Disconnected(name, left) => format!(
                "'{}' is disconnected (tried again in {} s), so the rules were used.",
                name,
                left.as_secs()
            ),
            RulesWhy::NoCapability(name) if ko => {
                format!("'{}'는 분류에 쓸 수 없어(채팅·결정 API 없음) 규칙으로 분류했습니다.", name)
            }
            RulesWhy::NoCapability(name) => format!(
                "'{}' cannot classify (no chat or decision API), so the rules were used.",
                name
            ),
        })
    }

    /// Whether to offer installing the local model.
    pub fn wants_install(&self) -> bool {
        matches!(
            self,
            RulesWhy::Local(LocalState::NotInstalled | LocalState::Damaged(_))
        )
    }
}

/// Where one run's requests go.
#[derive(Debug, Clone)]
pub enum Route {
    Rules(RulesWhy),
    /// d1 on the app's llama-server ([`Role::Classify`]).
    Local,
    /// `/v1/systemone` of an external connection (it falls back to chat on 404).
    D1External(ConnectionTarget),
    /// Chat classification on an external connection.
    Chat(ConnectionTarget),
}

/// Picks the route of a run from the classify setting. Cheap: no network.
pub fn route_for(
    cfg: &AiConfig,
    local: &LocalState,
    health: &ConnectionHealth,
    now: Instant,
) -> Route {
    let available = *local == LocalState::Ready;
    match cfg.routes.effective_classify(available) {
        FeatureRoute::Off => match cfg.route(AiFeature::Classify) {
            FeatureRoute::Local => Route::Rules(RulesWhy::Local(local.clone())),
            _ => Route::Rules(RulesWhy::Off),
        },
        FeatureRoute::Local => Route::Local,
        FeatureRoute::External(id) => {
            let (Some(conn), Some(target)) = (cfg.connection(&id), cfg.connection_target(&id))
            else {
                return Route::Rules(RulesWhy::NoConnection);
            };
            if !conn.has_consent(AiFeature::Classify) {
                return Route::Rules(RulesWhy::NoConsent(conn.name.clone()));
            }
            if let Some(left) = health.disconnected_for(&id, now) {
                return Route::Rules(RulesWhy::Disconnected(conn.name.clone(), left));
            }
            if target.caps.systemone {
                Route::D1External(target)
            } else if target.caps.chat {
                Route::Chat(target)
            } else {
                Route::Rules(RulesWhy::NoCapability(conn.name.clone()))
            }
        }
    }
}

/// What a run is about. `rules[i]` is the rule result of `files[i]`.
#[derive(Debug, Clone)]
pub struct Job {
    pub files: Vec<FileFacts>,
    pub rules: Vec<Guess>,
    pub folders: Vec<String>,
    pub hints: Vec<(String, String)>,
    pub threshold: f32,
    pub is_ko: bool,
    /// Language of the note shown when the model refuses the address. Other
    /// lines still follow [`Self::is_ko`].
    pub lang: Language,
    /// The data folder of the local runtime.
    pub layout: Option<Layout>,
}

/// Shared between the worker and the UI.
#[derive(Debug, Default)]
pub struct Progress {
    /// Files answered (by the model or the rules) so far.
    pub done: AtomicUsize,
    /// Waiting for the local model to load.
    pub preparing: AtomicBool,
    /// Set by the UI: stop after the current request.
    pub cancel: AtomicBool,
    /// Set by the UI when the current settings no longer allow sending to this run's
    /// connection and host ([`ConsentScope::still_given`]): no further batch is sent.
    pub consent_revoked: AtomicBool,
}

impl Progress {
    /// What every external request of the run is checked against before it is sent.
    pub fn guard(&self) -> SendGuard<'_> {
        SendGuard {
            cancel: &self.cancel,
            consent_revoked: &self.consent_revoked,
        }
    }
}

/// The connection and host an external run sends to, checked against the current
/// settings before each batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsentScope {
    pub connection_id: String,
    /// [`crate::ai_connection::url_origin`] of the address the run sends to.
    pub origin: String,
}

impl ConsentScope {
    /// The scope of `route`; `None` for a route that sends nothing off this computer.
    pub fn of(route: &Route) -> Option<Self> {
        match route {
            Route::D1External(t) | Route::Chat(t) => Some(ConsentScope {
                connection_id: t.id.clone(),
                origin: crate::ai_connection::url_origin(&t.base_url),
            }),
            Route::Rules(_) | Route::Local => None,
        }
    }

    /// Whether `cfg` still lets classification data go to this connection and host:
    /// the connection exists, still points at the same origin and has the consent.
    pub fn still_given(&self, cfg: &AiConfig) -> bool {
        cfg.connection(&self.connection_id)
            .is_some_and(|c| c.origin() == self.origin && c.has_consent(AiFeature::Classify))
    }
}

/// The result of a run.
#[derive(Debug, Clone, Default)]
pub struct Outcome {
    /// One per file of the job, in order.
    pub guesses: Vec<Guess>,
    /// A line for the user: why the rules were used, or "일부 규칙으로 처리됨".
    pub note: Option<String>,
    /// Offer installing the local model.
    pub install_hint: bool,
    /// The connection whose `/v1/systemone` turned out missing (404/405/501).
    pub systemone_unsupported: Option<String>,
    pub cancelled: bool,
    /// Stopped because the consent was revoked during the run: the files not sent yet
    /// kept their rule results.
    pub consent_revoked: bool,
}

fn local_error_note(e: &RuntimeError, is_ko: bool) -> String {
    match (e, is_ko) {
        (RuntimeError::Preparing(_), true) => {
            "로컬 분류 모델을 준비하는 중이라 이번에는 규칙으로 분류했습니다. 준비가 끝나면 다시 분석하세요.".into()
        }
        (RuntimeError::Preparing(_), false) => {
            "The local classify model is getting ready, so the rules were used this time. Analyze again when it is ready.".into()
        }
        (e, true) => format!("로컬 AI를 쓸 수 없어 규칙으로 분류했습니다: {}", e.message(true)),
        (e, false) => format!("The local AI cannot be used, so the rules were used: {}", e.message(false)),
    }
}

/// Sends the batches one after another with `ask`. A failed request ends the model's
/// part of the run: that batch and the rest keep their rule results.
fn batches(
    job: &Job,
    progress: &Progress,
    out: &mut Outcome,
    external: bool,
    mut ask: impl FnMut(&[FileFacts]) -> Result<(Vec<Verdict>, Source), AiError>,
) {
    let is_ko = job.is_ko;
    let mut failed: Option<AiError> = None;
    let mut wrong_endpoint = false;
    for (b, chunk) in job.files.chunks(BATCH_SIZE).enumerate() {
        if progress.cancel.load(Ordering::SeqCst) {
            out.cancelled = true;
            return;
        }
        let start = b * BATCH_SIZE;
        if failed.is_none() && !out.consent_revoked {
            // An external `ask` sends through `ConnectionHealth::run_guarded`: a consent
            // revoked mid-run sends nothing more, not even a retry or the chat fallback.
            match ask(chunk) {
                Ok((verdicts, source)) => {
                    for (i, v) in verdicts.iter().enumerate().take(chunk.len()) {
                        out.guesses[start + i] =
                            decide(&job.rules[start + i], v, source, job.threshold, is_ko);
                    }
                }
                Err(AiError::Stopped(Halt::ConsentRevoked)) => out.consent_revoked = true,
                Err(AiError::Stopped(Halt::Cancelled)) => {
                    out.cancelled = true;
                    return;
                }
                Err(e) => {
                    // One refusal is enough. The rest of the batches keep the
                    // rules, and the server is not asked again.
                    wrong_endpoint = e.wrong_endpoint();
                    failed = Some(e);
                }
            }
        }
        if out.consent_revoked {
            for i in start..start + chunk.len() {
                let rule = &job.rules[i];
                out.guesses[i] = Guess {
                    reason: if is_ko {
                        format!("{} (동의 철회로 보내지 않음)", rule.reason)
                    } else {
                        format!("{} (not sent: consent revoked)", rule.reason)
                    },
                    ..rule.clone()
                };
            }
        }
        if failed.is_some() {
            for i in start..start + chunk.len() {
                let rule = &job.rules[i];
                out.guesses[i] = Guess {
                    reason: if is_ko {
                        format!("{} (AI 요청 실패)", rule.reason)
                    } else {
                        format!("{} (the AI request failed)", rule.reason)
                    },
                    ..rule.clone()
                };
            }
        }
        progress.done.fetch_add(chunk.len(), Ordering::SeqCst);
    }
    if out.consent_revoked {
        out.note = Some(if is_ko {
            "중단됨: 분류 동의가 철회되어 남은 파일은 보내지 않고 규칙으로 분류했습니다. 이미 받은 답은 그대로 씁니다.".into()
        } else {
            "Stopped: the consent for classification was revoked, so the remaining files were not sent and the rules were used. Answers already received are kept.".into()
        });
        return;
    }
    if let Some(e) = failed {
        out.note = Some(if wrong_endpoint {
            I18n::new(job.lang).classify_wrong_endpoint().to_string()
        } else {
            match (external, is_ko) {
                (true, true) => {
                    format!("일부 규칙으로 처리됨(외부 서버 오류): {}", e.message(true))
                }
                (true, false) => format!(
                    "Partly sorted by the rules (external server error): {}",
                    e.message(false)
                ),
                (false, true) => format!(
                    "일부 규칙으로 처리됨(로컬 AI 서버 오류): {}",
                    e.message(true)
                ),
                (false, false) => format!(
                    "Partly sorted by the rules (local AI server error): {}",
                    e.message(false)
                ),
            }
        });
    }
}

/// Runs `job` on `route`. Blocks on the network and on the local model, so call it on
/// a worker thread. Every file gets a result: the model's when it is acceptable, else
/// its rule result with the reason.
pub fn run(job: &Job, route: Route, health: &ConnectionHealth, progress: &Progress) -> Outcome {
    let is_ko = job.is_ko;
    let mut out = Outcome {
        guesses: job.rules.clone(),
        ..Outcome::default()
    };
    let n = job.files.len().min(job.rules.len());
    out.guesses.truncate(n);
    let job = &Job {
        files: job.files[..n].to_vec(),
        rules: job.rules[..n].to_vec(),
        ..job.clone()
    };
    let folders = &job.folders;
    let sleep = |d: Duration| std::thread::sleep(d);
    match route {
        Route::Rules(why) => {
            out.note = why.message(is_ko);
            out.install_hint = why.wants_install();
        }
        Route::Local => {
            let Some(layout) = &job.layout else {
                out.note = RulesWhy::Local(LocalState::Unavailable).message(is_ko);
                return out;
            };
            progress.preparing.store(true, Ordering::SeqCst);
            let ep =
                supervisor::for_layout(layout).endpoint_within(Role::Classify, LOCAL_READY_WAIT);
            progress.preparing.store(false, Ordering::SeqCst);
            match ep {
                Err(e) => {
                    out.install_hint =
                        matches!(e, RuntimeError::NotInstalled(_) | RuntimeError::Broken(..));
                    out.note = Some(local_error_note(&e, is_ko));
                }
                Ok(ep) => batches(job, progress, &mut out, false, |b| {
                    let req = systemone_request(b, folders, &job.hints);
                    let a = ep.decide(&req)?;
                    Ok((read_systemone(&a, b.len(), folders), Source::D1Local))
                }),
            }
        }
        Route::D1External(target) | Route::Chat(target) => {
            run_external(job, target, health, progress, &mut out, sleep);
        }
    }
    if !out.cancelled {
        progress.done.store(n, Ordering::SeqCst);
    }
    out
}

fn run_external(
    job: &Job,
    target: ConnectionTarget,
    health: &ConnectionHealth,
    progress: &Progress,
    out: &mut Outcome,
    sleep: impl Fn(Duration) + Copy,
) {
    let folders = &job.folders;
    let id = target.id.clone();
    let mut use_d1 = target.caps.systemone;
    let chat_ok = target.caps.chat;
    let client = OpenAiCompatClient::new(target);
    let mut unsupported = false;
    let guard = progress.guard();
    batches(job, progress, out, true, |b| {
        if use_d1 {
            let req = systemone_request(b, folders, &job.hints);
            match health.run_guarded(&id, &guard, || client.decide(&req), sleep) {
                Ok(a) => return Ok((read_systemone(&a, b.len(), folders), Source::D1External)),
                // No decision API after all: the same connection's chat (brief PR 8).
                Err(AiError::Unsupported { .. }) if chat_ok => {
                    use_d1 = false;
                    unsupported = true;
                }
                Err(e) => return Err(e),
            }
        }
        let req = chat_request(b, folders);
        let text = health.run_guarded(&id, &guard, || client.chat(&req), sleep)?;
        Ok((read_chat(&text, b.len(), folders), Source::ExternalChat))
    });
    if unsupported {
        out.systemone_unsupported = Some(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai_runtime::builtin_organize_templates;

    fn facts(name: &str, ext: &str) -> FileFacts {
        FileFacts {
            name: name.to_string(),
            extension: ext.to_string(),
            size: 1234,
            modified: "2026-10-01 09:30".to_string(),
        }
    }

    fn folders() -> Vec<String> {
        vec!["Docs/Finance".into(), "Media/사진".into(), "Code".into()]
    }

    /// A rule result below [`RULE_TRUST_THRESHOLD`], which an acceptable AI answer
    /// replaces.
    fn rule() -> Guess {
        Guess {
            folder: "Misc_Files".into(),
            confidence: Some(0.5),
            source: Source::Rules,
            reason: "규칙: 확장자 .bin → Misc_Files".into(),
            conflict: None,
        }
    }

    fn confident_rule(conf: f32) -> Guess {
        Guess {
            folder: "Code".into(),
            confidence: Some(conf),
            reason: "규칙: 확장자 .rs → Code".into(),
            ..rule()
        }
    }

    #[test]
    fn a_confident_rule_result_is_kept_and_a_disagreeing_ai_is_a_conflict() {
        let other = Verdict::Answer("Docs/Finance".into(), Some(0.95));
        let same = Verdict::Answer("Code".into(), Some(0.95));
        let low = Verdict::Answer("Docs/Finance".into(), Some(0.5));
        for src in [Source::D1Local, Source::D1External, Source::ExternalChat] {
            // 0.9 is already trusted: the bound is inclusive.
            for conf in [0.9, 0.98] {
                let r = confident_rule(conf);
                let g = decide(&r, &other, src, 0.65, true);
                assert_eq!((g.folder.as_str(), g.source), ("Code", Source::Rules));
                assert_eq!(g.confidence, Some(conf));
                assert_eq!(g.conflict.as_deref(), Some("Docs/Finance"), "{src:?}");
                assert!(
                    g.reason.starts_with("규칙: 확장자 .rs → Code (충돌: "),
                    "{}",
                    g.reason
                );

                let g = decide(&r, &same, src, 0.65, true);
                assert_eq!((g.folder.as_str(), g.source), ("Code", Source::Rules));
                assert_eq!(g.conflict, None);
                assert!(g.reason.contains("AI도 같은 답"), "{}", g.reason);
            }
            // A weak rule result is replaced.
            let g = decide(&confident_rule(0.89), &other, src, 0.65, true);
            assert_eq!((g.folder.as_str(), g.source), ("Docs/Finance", src));
            assert_eq!(g.conflict, None);
        }
        // An AI answer below its threshold is no conflict: it does not count.
        for conf in [0.5, 0.98] {
            let g = decide(&confident_rule(conf), &low, Source::D1Local, 0.65, true);
            assert_eq!((g.folder.as_str(), g.source), ("Code", Source::Rules));
            assert_eq!(g.conflict, None);
        }
    }

    #[test]
    fn an_answer_outside_the_list_is_cut_to_64_characters_in_the_reason() {
        let long = "가".repeat(40) + &"x".repeat(40) + "\nend";
        let folders = folders();
        let v = read_chat(
            &json!({ "answers": { "f0": long } }).to_string(),
            1,
            &folders,
        );
        let Verdict::NotInList(shown) = &v[0] else {
            panic!("{v:?}");
        };
        assert_eq!(shown.chars().count(), MAX_ANSWER_CHARS + 1);
        assert_eq!(*shown, "가".repeat(40) + &"x".repeat(24) + "…");
        let g = decide(&rule(), &v[0], Source::ExternalChat, 0.65, true);
        assert!(g.reason.contains(&format!("'{shown}'")), "{}", g.reason);
        let d1 = read_systemone(
            &json!({"answers": {"f0": {"type": "choice", "choice": long, "confidence": 0.9}}}),
            1,
            &folders,
        );
        assert_eq!(d1, [Verdict::NotInList(shown.clone())]);
        assert_eq!(clip_answer("a\nb"), "a b");
        assert_eq!(clip_answer(&"y".repeat(64)), "y".repeat(64));
    }

    #[test]
    fn the_state_has_only_name_extension_size_and_date() {
        let s = state_json(&[facts("세금계산서 invoice_2026.pdf", "pdf")]);
        let file = &s["files"][0];
        let mut keys: Vec<&str> = file
            .as_object()
            .unwrap()
            .keys()
            .map(|k| k.as_str())
            .collect();
        keys.sort();
        assert_eq!(keys, ["extension", "id", "modified", "name", "size_bytes"]);
        assert_eq!(file["name"], "세금계산서 invoice_2026.pdf");
        assert_eq!(file["size_bytes"], 1234);
        let text = s.to_string();
        assert!(
            !text.contains("content") && !text.contains("path"),
            "{text}"
        );
    }

    #[test]
    fn the_options_are_the_template_folders() {
        for tpl in builtin_organize_templates() {
            let want = candidate_folders(&tpl);
            assert!(want.len() >= 2 && want.len() <= 255, "{}", tpl.id);
            let req = systemone_request_for(&[facts("a.txt", "txt"), facts("b.txt", "txt")], &tpl);
            let qs = req["questions"].as_object().unwrap();
            assert_eq!(qs.len(), 2);
            for q in qs.values() {
                assert_eq!(q["type"], "choice");
                let mut keys: Vec<String> =
                    q["criteria"].as_object().unwrap().keys().cloned().collect();
                let mut w = want.clone();
                keys.sort();
                w.sort();
                assert_eq!(keys, w, "{}", tpl.id);
            }
            let mut seen = Vec::new();
            for (f, _, _) in &tpl.folder_rules {
                if !seen.contains(f) {
                    seen.push(*f);
                }
            }
            assert_eq!(want, seen);
        }
    }

    #[test]
    fn systemone_answers_outside_the_list_or_missing_are_not_accepted() {
        let a = json!({"answers": {
            "f0": {"type": "choice", "choice": "Code", "confidence": 0.9},
            "f1": {"type": "choice", "choice": "Elsewhere", "confidence": 0.99},
            "f3": {"type": "choice", "choice": "Media/사진", "probabilities": {"Media/사진": 0.7}},
            "f4": {"type": "choice"},
            "f5": {"type": "choice", "choice": "Code"},
        }});
        let v = read_systemone(&a, 6, &folders());
        assert_eq!(v[0], Verdict::Answer("Code".into(), Some(0.9)));
        assert_eq!(v[1], Verdict::NotInList("Elsewhere".into()));
        assert_eq!(v[2], Verdict::Missing);
        assert_eq!(v[3], Verdict::Answer("Media/사진".into(), Some(0.7)));
        assert_eq!(v[4], Verdict::Missing);
        // No confidence and no probabilities: an answer without a confidence.
        assert_eq!(v[5], Verdict::Answer("Code".into(), None));
        assert_eq!(
            read_systemone(&json!("nonsense"), 2, &folders()),
            [Verdict::Missing, Verdict::Missing]
        );
        let g = decide(&rule(), &v[1], Source::D1Local, 0.65, true);
        assert_eq!((g.folder.as_str(), g.source), ("Misc_Files", Source::Rules));
        assert!(g.reason.contains("후보 폴더가 아님"), "{}", g.reason);
    }

    #[test]
    fn low_confidence_keeps_the_rule() {
        let low = Verdict::Answer("Code".into(), Some(0.64));
        let g = decide(&rule(), &low, Source::D1Local, 0.65, true);
        assert_eq!(g.source, Source::Rules);
        assert_eq!(g.folder, "Misc_Files");
        assert_eq!(g.confidence, Some(0.5));
        assert!(
            g.reason.starts_with("규칙: 확장자 .bin") && g.reason.contains("64% < 기준 65%"),
            "{}",
            g.reason
        );
        let ok = decide(
            &rule(),
            &Verdict::Answer("Code".into(), Some(0.65)),
            Source::D1External,
            0.65,
            true,
        );
        assert_eq!(
            (ok.folder.as_str(), ok.source, ok.confidence),
            ("Code", Source::D1External, Some(0.65))
        );
        let nan = decide(
            &rule(),
            &Verdict::Answer("Code".into(), Some(f32::NAN)),
            Source::D1Local,
            0.65,
            true,
        );
        assert_eq!(nan.source, Source::Rules);
        let none = decide(
            &rule(),
            &Verdict::Answer("Code".into(), None),
            Source::D1Local,
            0.65,
            false,
        );
        assert_eq!(none.source, Source::Rules);
    }

    #[test]
    fn chat_answers_take_no_threshold_and_say_so() {
        let g = decide(
            &rule(),
            &Verdict::Answer("Code".into(), None),
            Source::ExternalChat,
            0.99,
            true,
        );
        assert_eq!(
            (g.folder.as_str(), g.source, g.confidence),
            ("Code", Source::ExternalChat, None)
        );
        assert!(g.reason.contains("외부 LLM 판단(확률 없음)"));
    }

    #[test]
    fn chat_json_is_found_clean_in_prose_or_fenced_and_only_listed_folders_count() {
        let f = folders();
        let clean = r#"{"answers":{"f0":"Code","f1":"Media/사진"}}"#;
        assert_eq!(
            read_chat(clean, 2, &f),
            [
                Verdict::Answer("Code".into(), None),
                Verdict::Answer("Media/사진".into(), None)
            ]
        );
        let prose = r#"Sure! Here is my answer: {"f0": "Docs/Finance", "f1": "Downloads"} Hope it helps {x}"#;
        assert_eq!(
            read_chat(prose, 2, &f),
            [
                Verdict::Answer("Docs/Finance".into(), None),
                Verdict::NotInList("Downloads".into())
            ]
        );
        let fenced = "I think:\n```json\n{\"answers\": {\"f1\": \"Code\", \"f0\": 3}}\n```\nDone.";
        assert_eq!(
            read_chat(fenced, 3, &f),
            [
                Verdict::NotInList("3".into()),
                Verdict::Answer("Code".into(), None),
                Verdict::Missing
            ]
        );
        for bad in [
            "",
            "no json here",
            "{\"answers\": {\"f0\": \"Code\"",
            "[\"Code\"]",
        ] {
            assert_eq!(read_chat(bad, 1, &f), [Verdict::Missing], "{bad}");
        }
        // Case and look-alikes are not the folder.
        assert_eq!(
            read_chat(r#"{"f0":"code"}"#, 1, &f),
            [Verdict::NotInList("code".into())]
        );
    }

    #[test]
    fn batches_split_at_32() {
        assert_eq!(BATCH_SIZE, 32);
        let files: Vec<FileFacts> = (0..70).map(|i| facts(&format!("{i}.txt"), "txt")).collect();
        let sizes: Vec<usize> = files.chunks(BATCH_SIZE).map(|c| c.len()).collect();
        assert_eq!(sizes, [32, 32, 6]);
        let req = systemone_request(&files[..BATCH_SIZE], &folders(), &[]);
        assert_eq!(req["questions"].as_object().unwrap().len(), 32);
        assert_eq!(req["state"]["files"].as_array().unwrap().len(), 32);
        assert_eq!(req["questions"]["f31"]["criteria"]["Code"], Value::Null);
    }

    #[test]
    fn korean_and_english_names_go_out_and_come_back_unchanged() {
        let names = [
            "2026 회의록_final (1).docx",
            "IMG_0001 사진.HEIC",
            "견적서\"v2\".xlsx",
            "naïve café.txt",
        ];
        let batch: Vec<FileFacts> = names.iter().map(|n| facts(n, "x")).collect();
        let req = systemone_request(&batch, &folders(), &[]);
        let back: Value = serde_json::from_str(&req.to_string()).unwrap();
        for (i, n) in names.iter().enumerate() {
            assert_eq!(back["state"]["files"][i]["name"], *n);
            assert!(back["questions"][file_id(i)]["instructions"]
                .as_str()
                .unwrap()
                .contains(n));
        }
        let chat = chat_request(&batch, &folders());
        let user: Value = serde_json::from_str(&chat.user).unwrap();
        assert_eq!(user["files"][2]["name"], names[2]);
        assert_eq!(user["folders"][1], "Media/사진");
        assert_eq!(
            read_chat(r#"{"f0":"Media/사진"}"#, 1, &folders()),
            [Verdict::Answer("Media/사진".into(), None)]
        );
    }
}
