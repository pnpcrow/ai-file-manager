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
    pub fn label(self, lang: Language) -> &'static str {
        self.name(&I18n::new(lang))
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
    lang: Language,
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
                fill(
                    lang,
                    [
                        "외부 LLM 판단(확률 없음) → {}",
                        "External LLM's pick (no probability) → {}",
                        "外部 LLM の判断（確率なし） → {}",
                        "外部 LLM 的判断（无概率） → {}",
                        "Elección del LLM externo (sin probabilidad) → {}",
                        "Auswahl des externen LLM (ohne Wahrscheinlichkeit) → {}",
                    ],
                    &[folder.as_str()],
                ),
            ),
            (_, Some(p)) if *p >= threshold => {
                let score = pct(*p);
                let name = folder.as_str();
                (
                    folder,
                    Some(*p),
                    match source {
                        Source::D1External => fill(
                            lang,
                            [
                                "d1(외부) 판단 {} → {}",
                                "d1 (external) {} → {}",
                                "d1（外部）の判断 {} → {}",
                                "d1（外部）判断 {} → {}",
                                "d1 (externo) {} → {}",
                                "d1 (extern) {} → {}",
                            ],
                            &[score.as_str(), name],
                        ),
                        _ => fill(
                            lang,
                            [
                                "d1(로컬) 판단 {} → {}",
                                "d1 (local) {} → {}",
                                "d1（ローカル）の判断 {} → {}",
                                "d1（本地）判断 {} → {}",
                                "d1 (en local) {} → {}",
                                "d1 (lokal) {} → {}",
                            ],
                            &[score.as_str(), name],
                        ),
                    },
                )
            }
            (_, Some(p)) => {
                let score = pct(*p);
                let limit = pct(threshold);
                return fallback(fill(
                    lang,
                    [
                        "AI 확률 {} < 기준 {}",
                        "AI confidence {} < threshold {}",
                        "AI の確信度 {} < 基準 {}",
                        "AI 置信度 {} < 阈值 {}",
                        "confianza de la IA {} < umbral {}",
                        "KI-Konfidenz {} < Schwelle {}",
                    ],
                    &[&score, &limit],
                ));
            }
            (_, None) => {
                return fallback(
                    lang.pick([
                        "AI 답에 확률 없음",
                        "the AI's answer has no confidence",
                        "AI の答えに確信度がありません",
                        "AI 的回答没有置信度",
                        "la respuesta de la IA no tiene confianza",
                        "die Antwort der KI hat keine Konfidenz",
                    ])
                    .to_string(),
                );
            }
        },
        Verdict::NotInList(v) => {
            return fallback(fill(
                lang,
                [
                    "AI 답 '{}'은 후보 폴더가 아님",
                    "the AI's answer '{}' is not an offered folder",
                    "AI の答え '{}' は候補フォルダーではありません",
                    "AI 的回答「{}」不是候选文件夹",
                    "la respuesta de la IA «{}» no es una carpeta ofrecida",
                    "die Antwort der KI „{}“ ist kein angebotener Ordner",
                ],
                &[v.as_str()],
            ));
        }
        Verdict::Missing => {
            return fallback(
                lang.pick([
                    "AI 답 없음",
                    "no answer from the AI",
                    "AI からの答えがありません",
                    "没有来自 AI 的回答",
                    "no hay respuesta de la IA",
                    "keine Antwort von der KI",
                ])
                .to_string(),
            );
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
    let rule_pct = pct(rule_conf);
    let trust = pct(RULE_TRUST_THRESHOLD);
    if *folder == rule.folder {
        return fallback(fill(
            lang,
            [
                "규칙 {} ≥ {}, AI도 같은 답",
                "rule {} ≥ {}, the AI agrees",
                "ルール {} ≥ {}、AI も同じ答え",
                "规则 {} ≥ {}，AI 的答案相同",
                "regla {} ≥ {}, la IA coincide",
                "Regel {} ≥ {}, die KI stimmt zu",
            ],
            &[&rule_pct, &trust],
        ));
    }
    Guess {
        conflict: Some(folder.clone()),
        ..fallback(fill(
            lang,
            [
                "충돌: 규칙 {} ≥ {}라 규칙을 유지, {} — 확인하세요",
                "conflict: the rule is {} ≥ {}, so it is kept; {} — please review",
                "衝突: ルールが {} ≥ {} のためルールを維持、{} — 確認してください",
                "冲突：规则为 {} ≥ {}，因此保留规则；{} — 请核对",
                "conflicto: la regla es {} ≥ {}, así que se mantiene; {} — revísela",
                "Konflikt: die Regel ist {} ≥ {}, daher bleibt sie; {} — bitte prüfen",
            ],
            &[&rule_pct, &trust, &said],
        ))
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
    pub fn message(&self, lang: Language) -> Option<String> {
        Some(match self {
            RulesWhy::Off => return None,
            RulesWhy::Local(LocalState::NotInstalled) => lang
                .pick([
                    "로컬 분류 모델(d1)이 설치되지 않아 규칙으로 분류했습니다.",
                    "The local classify model (d1) is not installed, so the rules were used.",
                    "ローカル分類モデル（d1）がインストールされていないため、ルールで分類しました。",
                    "本地分类模型（d1）尚未安装，因此使用了规则。",
                    "El modelo local de clasificación (d1) no está instalado, así que se usaron las reglas.",
                    "Das lokale Klassifizierungsmodell (d1) ist nicht installiert, daher wurden die Regeln verwendet.",
                ])
                .to_string(),
            RulesWhy::Local(LocalState::Damaged(f)) => fill(
                lang,
                [
                    "로컬 분류 모델 파일({})이 손상되어 규칙으로 분류했습니다.",
                    "A file of the local classify model ({}) is damaged, so the rules were used.",
                    "ローカル分類モデルのファイル（{}）が壊れているため、ルールで分類しました。",
                    "本地分类模型的文件（{}）已损坏，因此使用了规则。",
                    "Un archivo del modelo local de clasificación ({}) está dañado, así que se usaron las reglas.",
                    "Eine Datei des lokalen Klassifizierungsmodells ({}) ist beschädigt, daher wurden die Regeln verwendet.",
                ],
                &[f.as_str()],
            ),
            RulesWhy::Local(LocalState::Installing) => lang
                .pick([
                    "로컬 분류 모델을 설치하는 중이라 규칙으로 분류했습니다.",
                    "The local classify model is being installed, so the rules were used.",
                    "ローカル分類モデルをインストール中のため、ルールで分類しました。",
                    "本地分类模型正在安装，因此使用了规则。",
                    "El modelo local de clasificación se está instalando, así que se usaron las reglas.",
                    "Das lokale Klassifizierungsmodell wird gerade installiert, daher wurden die Regeln verwendet.",
                ])
                .to_string(),
            RulesWhy::Local(_) => lang
                .pick([
                    "이 컴퓨터에서는 로컬 분류 모델을 쓸 수 없어 규칙으로 분류했습니다.",
                    "The local classify model cannot run on this computer, so the rules were used.",
                    "このコンピューターではローカル分類モデルを使えないため、ルールで分類しました。",
                    "这台电脑无法运行本地分类模型，因此使用了规则。",
                    "El modelo local de clasificación no puede ejecutarse en este equipo, así que se usaron las reglas.",
                    "Das lokale Klassifizierungsmodell kann auf diesem Computer nicht laufen, daher wurden die Regeln verwendet.",
                ])
                .to_string(),
            RulesWhy::NoConnection => lang
                .pick([
                    "분류에 고른 AI 연결이 없어 규칙으로 분류했습니다. 설정에서 다시 고르세요.",
                    "The AI connection chosen for classification is gone, so the rules were used. Choose one again in the settings.",
                    "分類に選んだ AI 接続がないため、ルールで分類しました。設定でもう一度選んでください。",
                    "为分类所选的 AI 连接已不存在，因此使用了规则。请在设置中重新选择。",
                    "La conexión de IA elegida para la clasificación ya no está, así que se usaron las reglas. Elija una de nuevo en los ajustes.",
                    "Die für die Klassifizierung gewählte KI-Verbindung ist weg, daher wurden die Regeln verwendet. Wählen Sie in den Einstellungen erneut eine aus.",
                ])
                .to_string(),
            RulesWhy::NoConsent(name) => fill(
                lang,
                [
                    "'{}'에 파일 정보를 보내는 데 동의하지 않아 아무것도 보내지 않고 규칙으로 분류했습니다. AI 설정에서 동의할 수 있습니다.",
                    "Sending file details to '{}' was not allowed, so nothing was sent and the rules were used. You can allow it in the AI settings.",
                    "'{}' へファイル情報を送ることに同意していないため、何も送らずルールで分類しました。AI 設定で同意できます。",
                    "未同意向“{}”发送文件信息，因此什么都没发送，并使用了规则。您可以在 AI 设置中同意。",
                    "No se permitió enviar datos de archivos a «{}», así que no se envió nada y se usaron las reglas. Puede permitirlo en los ajustes de IA.",
                    "Das Senden von Dateiangaben an „{}“ war nicht erlaubt, daher wurde nichts gesendet und die Regeln wurden verwendet. Sie können es in den KI-Einstellungen erlauben.",
                ],
                &[name.as_str()],
            ),
            RulesWhy::Disconnected(name, left) => {
                let secs = left.as_secs().to_string();
                fill(
                    lang,
                    [
                        "'{}' 연결이 끊겨({}초 뒤 다시 시도) 규칙으로 분류했습니다.",
                        "'{}' is disconnected (tried again in {} s), so the rules were used.",
                        "'{}' の接続が切れています（{} 秒後に再試行）。ルールで分類しました。",
                        "“{}”连接已断开（{} 秒后重试），因此使用了规则。",
                        "«{}» está desconectado (se reintenta en {} s), así que se usaron las reglas.",
                        "„{}“ ist getrennt (erneuter Versuch in {} s), daher wurden die Regeln verwendet.",
                    ],
                    &[name.as_str(), secs.as_str()],
                )
            }
            RulesWhy::NoCapability(name) => fill(
                lang,
                [
                    "'{}'는 분류에 쓸 수 없어(채팅·결정 API 없음) 규칙으로 분류했습니다.",
                    "'{}' cannot classify (no chat or decision API), so the rules were used.",
                    "'{}' は分類に使えません（チャットも決定 API もありません）。ルールで分類しました。",
                    "“{}”无法用于分类（没有聊天或决策 API），因此使用了规则。",
                    "«{}» no puede clasificar (no hay API de chat ni de decisión), así que se usaron las reglas.",
                    "„{}“ kann nicht klassifizieren (keine Chat- oder Entscheidungs-API), daher wurden die Regeln verwendet.",
                ],
                &[name.as_str()],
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
    /// Callers outside this file still set this bool. User-visible lines follow
    /// [`Self::lang`].
    pub is_ko: bool,
    /// Language of the lines shown to the user.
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

fn local_error_note(e: &RuntimeError, lang: Language) -> String {
    match e {
        RuntimeError::Preparing(_) => lang
            .pick([
                "로컬 분류 모델을 준비하는 중이라 이번에는 규칙으로 분류했습니다. 준비가 끝나면 다시 분석하세요.",
                "The local classify model is getting ready, so the rules were used this time. Analyze again when it is ready.",
                "ローカル分類モデルを準備中のため、今回はルールで分類しました。準備ができたらもう一度分析してください。",
                "本地分类模型正在准备，因此这次使用了规则。准备好后请重新分析。",
                "El modelo local de clasificación se está preparando, así que esta vez se usaron las reglas. Analice de nuevo cuando esté listo.",
                "Das lokale Klassifizierungsmodell wird vorbereitet, daher wurden diesmal die Regeln verwendet. Analysieren Sie erneut, wenn es bereit ist.",
            ])
            .to_string(),
        e => {
            let why = e.message(lang);
            fill(
                lang,
                [
                    "로컬 AI를 쓸 수 없어 규칙으로 분류했습니다: {}",
                    "The local AI cannot be used, so the rules were used: {}",
                    "ローカル AI を使えないため、ルールで分類しました: {}",
                    "无法使用本地 AI，因此使用了规则：{}",
                    "No se puede usar la IA local, así que se usaron las reglas: {}",
                    "Die lokale KI kann nicht verwendet werden, daher wurden die Regeln benutzt: {}",
                ],
                &[&why],
            )
        }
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
    let lang = job.lang;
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
                            decide(&job.rules[start + i], v, source, job.threshold, lang);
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
                    reason: fill(
                        lang,
                        [
                            "{} (동의 철회로 보내지 않음)",
                            "{} (not sent: consent revoked)",
                            "{}（同意の撤回により未送信）",
                            "{}（因撤回同意而未发送）",
                            "{} (no enviado: consentimiento revocado)",
                            "{} (nicht gesendet: Einwilligung widerrufen)",
                        ],
                        &[&rule.reason],
                    ),
                    ..rule.clone()
                };
            }
        }
        if failed.is_some() {
            for i in start..start + chunk.len() {
                let rule = &job.rules[i];
                out.guesses[i] = Guess {
                    reason: fill(
                        lang,
                        [
                            "{} (AI 요청 실패)",
                            "{} (the AI request failed)",
                            "{}（AI への要求が失敗しました）",
                            "{}（AI 请求失败）",
                            "{} (la solicitud a la IA falló)",
                            "{} (die KI-Anfrage ist fehlgeschlagen)",
                        ],
                        &[&rule.reason],
                    ),
                    ..rule.clone()
                };
            }
        }
        progress.done.fetch_add(chunk.len(), Ordering::SeqCst);
    }
    if out.consent_revoked {
        out.note = Some(
            lang.pick([
                "중단됨: 분류 동의가 철회되어 남은 파일은 보내지 않고 규칙으로 분류했습니다. 이미 받은 답은 그대로 씁니다.",
                "Stopped: the consent for classification was revoked, so the remaining files were not sent and the rules were used. Answers already received are kept.",
                "中断しました: 分類の同意が撤回されたため、残りのファイルは送らずルールで分類しました。すでに受け取った答えはそのまま使います。",
                "已停止：分类同意已撤回，因此剩余文件未发送，改用规则分类。已经收到的回答会保留。",
                "Detenido: se revocó el consentimiento para la clasificación, así que los archivos restantes no se enviaron y se usaron las reglas. Las respuestas ya recibidas se conservan.",
                "Angehalten: Die Einwilligung zur Klassifizierung wurde widerrufen, daher wurden die übrigen Dateien nicht gesendet und die Regeln wurden verwendet. Bereits erhaltene Antworten bleiben erhalten.",
            ])
            .to_string(),
        );
        return;
    }
    if let Some(e) = failed {
        out.note = Some(if wrong_endpoint {
            I18n::new(lang).classify_wrong_endpoint().to_string()
        } else {
            let why = e.message(lang);
            if external {
                fill(
                    lang,
                    [
                        "일부 규칙으로 처리됨(외부 서버 오류): {}",
                        "Partly sorted by the rules (external server error): {}",
                        "一部はルールで処理しました（外部サーバーのエラー）: {}",
                        "部分文件已按规则处理（外部服务器错误）：{}",
                        "Clasificado en parte con las reglas (error del servidor externo): {}",
                        "Teilweise nach den Regeln sortiert (Fehler des externen Servers): {}",
                    ],
                    &[&why],
                )
            } else {
                fill(
                    lang,
                    [
                        "일부 규칙으로 처리됨(로컬 AI 서버 오류): {}",
                        "Partly sorted by the rules (local AI server error): {}",
                        "一部はルールで処理しました（ローカル AI サーバーのエラー）: {}",
                        "部分文件已按规则处理（本地 AI 服务器错误）：{}",
                        "Clasificado en parte con las reglas (error del servidor de IA local): {}",
                        "Teilweise nach den Regeln sortiert (Fehler des lokalen KI-Servers): {}",
                    ],
                    &[&why],
                )
            }
        });
    }
}

/// Runs `job` on `route`. Blocks on the network and on the local model, so call it on
/// a worker thread. Every file gets a result: the model's when it is acceptable, else
/// its rule result with the reason.
pub fn run(job: &Job, route: Route, health: &ConnectionHealth, progress: &Progress) -> Outcome {
    let lang = job.lang;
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
            out.note = why.message(lang);
            out.install_hint = why.wants_install();
        }
        Route::Local => {
            let Some(layout) = &job.layout else {
                out.note = RulesWhy::Local(LocalState::Unavailable).message(lang);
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
                    out.note = Some(local_error_note(&e, lang));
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
                let g = decide(&r, &other, src, 0.65, Language::Korean);
                assert_eq!((g.folder.as_str(), g.source), ("Code", Source::Rules));
                assert_eq!(g.confidence, Some(conf));
                assert_eq!(g.conflict.as_deref(), Some("Docs/Finance"), "{src:?}");
                assert!(
                    g.reason.starts_with("규칙: 확장자 .rs → Code (충돌: "),
                    "{}",
                    g.reason
                );

                let g = decide(&r, &same, src, 0.65, Language::Korean);
                assert_eq!((g.folder.as_str(), g.source), ("Code", Source::Rules));
                assert_eq!(g.conflict, None);
                assert!(g.reason.contains("AI도 같은 답"), "{}", g.reason);
            }
            // A weak rule result is replaced.
            let g = decide(&confident_rule(0.89), &other, src, 0.65, Language::Korean);
            assert_eq!((g.folder.as_str(), g.source), ("Docs/Finance", src));
            assert_eq!(g.conflict, None);
        }
        // An AI answer below its threshold is no conflict: it does not count.
        for conf in [0.5, 0.98] {
            let g = decide(
                &confident_rule(conf),
                &low,
                Source::D1Local,
                0.65,
                Language::Korean,
            );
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
        let g = decide(&rule(), &v[0], Source::ExternalChat, 0.65, Language::Korean);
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
        let g = decide(&rule(), &v[1], Source::D1Local, 0.65, Language::Korean);
        assert_eq!((g.folder.as_str(), g.source), ("Misc_Files", Source::Rules));
        assert!(g.reason.contains("후보 폴더가 아님"), "{}", g.reason);
    }

    #[test]
    fn low_confidence_keeps_the_rule() {
        let low = Verdict::Answer("Code".into(), Some(0.64));
        let g = decide(&rule(), &low, Source::D1Local, 0.65, Language::Korean);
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
            Language::Korean,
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
            Language::Korean,
        );
        assert_eq!(nan.source, Source::Rules);
        let none = decide(
            &rule(),
            &Verdict::Answer("Code".into(), None),
            Source::D1Local,
            0.65,
            Language::English,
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
            Language::Korean,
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
