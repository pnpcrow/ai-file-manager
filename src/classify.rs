//! AI classification for "Organize" (PR 8): which template folder each file goes to.
//!
//! The pure core ([`state_json`], [`systemone_request`], [`read_systemone`],
//! [`chat_request`], [`read_chat`], [`decide`]) builds the requests and checks the
//! answers. The model sees a file's name, extension, size and modified date, never its
//! contents. An answer counts only if it is one of the offered folders; a d1 answer
//! also needs at least the confidence threshold. Every other file keeps its rule result,
//! with the reason why.

use crate::ai_runtime::BuiltInOrganizeTemplate;
use crate::fs_engine::FileEntry;
use serde_json::{json, Map, Value};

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
        match (self, is_ko) {
            (Source::Rules, true) => "규칙",
            (Source::Rules, false) => "Rules",
            (Source::D1Local, true) => "d1 로컬",
            (Source::D1Local, false) => "d1 local",
            (Source::D1External, true) => "d1 외부",
            (Source::D1External, false) => "d1 external",
            (Source::ExternalChat, true) => "외부 LLM",
            (Source::ExternalChat, false) => "External LLM",
        }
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
}

/// What a model said about one file, after the whitelist check.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// One of the offered folders, with the model's confidence when it gives one.
    Answer(String, Option<f32>),
    /// An answer that is not one of the offered folders.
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
fn folder_hints(tpl: &BuiltInOrganizeTemplate) -> Vec<(String, String)> {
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
                return Verdict::NotInList(choice.to_string());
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
            Some(Value::String(s)) => Verdict::NotInList(s.clone()),
            Some(other) => Verdict::NotInList(other.to_string()),
        })
        .collect()
}

fn pct(x: f32) -> String {
    format!("{:.0}%", x * 100.0)
}

/// One file's result: the model's answer when it is acceptable, else `rule` with a
/// note why. d1 answers need a confidence of at least `threshold`; chat answers have
/// none and get no threshold.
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
    match verdict {
        Verdict::Answer(folder, conf) => match (source, conf) {
            (Source::ExternalChat, _) => Guess {
                folder: folder.clone(),
                confidence: None,
                source,
                reason: if is_ko {
                    format!("외부 LLM 판단(확률 없음) → {}", folder)
                } else {
                    format!("External LLM's pick (no probability) → {}", folder)
                },
            },
            (_, Some(p)) if *p >= threshold => Guess {
                folder: folder.clone(),
                confidence: Some(*p),
                source,
                reason: match (source, is_ko) {
                    (Source::D1External, true) => format!("d1(외부) 판단 {} → {}", pct(*p), folder),
                    (Source::D1External, false) => {
                        format!("d1 (external) {} → {}", pct(*p), folder)
                    }
                    (_, true) => format!("d1(로컬) 판단 {} → {}", pct(*p), folder),
                    (_, false) => format!("d1 (local) {} → {}", pct(*p), folder),
                },
            },
            (_, Some(p)) => fallback(if is_ko {
                format!("AI 확률 {} < 기준 {}", pct(*p), pct(threshold))
            } else {
                format!("AI confidence {} < threshold {}", pct(*p), pct(threshold))
            }),
            (_, None) => fallback(if is_ko {
                "AI 답에 확률 없음".to_string()
            } else {
                "the AI's answer has no confidence".to_string()
            }),
        },
        Verdict::NotInList(v) => fallback(if is_ko {
            format!("AI 답 '{}'은 후보 폴더가 아님", v)
        } else {
            format!("the AI's answer '{}' is not an offered folder", v)
        }),
        Verdict::Missing => fallback(if is_ko {
            "AI 답 없음".to_string()
        } else {
            "no answer from the AI".to_string()
        }),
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

    fn rule() -> Guess {
        Guess {
            folder: "Misc_Files".into(),
            confidence: Some(0.98),
            source: Source::Rules,
            reason: "규칙: 확장자 .bin → Misc_Files".into(),
        }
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
        }});
        let v = read_systemone(&a, 5, &folders());
        assert_eq!(v[0], Verdict::Answer("Code".into(), Some(0.9)));
        assert_eq!(v[1], Verdict::NotInList("Elsewhere".into()));
        assert_eq!(v[2], Verdict::Missing);
        assert_eq!(v[3], Verdict::Answer("Media/사진".into(), Some(0.7)));
        assert_eq!(v[4], Verdict::Missing);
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
        assert_eq!(g.confidence, Some(0.98));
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
