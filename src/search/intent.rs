//! Reading a search question with the downloaded question reader, after the rules.
//!
//! The model only fills a JSON schema; it never computes a date. It names a relative
//! date ("last_week", "days_ago" with n = 3, "month_of_year" with year and month),
//! which is turned into the same Korean words the rules read and computed with jiff
//! by [`super::query`]. Rules win: the model may fill only the fields
//! [`open_fields`] leaves open, those the rules left empty and the question has a cue
//! for; size, phrases and the words to look for are always the rules'. The only
//! change to the rules' words is that a word the model moves to "exclude" is no longer
//! looked for. [`merge`] says which fields the model filled, so they can be shown
//! apart. The model is asked only when the question has a date, order or exclusion
//! cue the rules did not turn into a filter. An answer that breaks the schema, names a
//! word not in the question or gives an impossible date is thrown away whole, with no
//! second try; search then uses the rules alone.

use jiff::civil::Date;
use serde_json::{json, Value};

use super::query::{korean_number, parse, strip_particle, SearchIntent, SortKey, KIND_ALIASES};
use crate::ai_connection::ChatRequest;

const DATES: &[&str] = &[
    "none",
    "today",
    "yesterday",
    "this_week",
    "last_week",
    "this_month",
    "last_month",
    "this_year",
    "last_year",
    "days_ago",
    "weeks_ago",
    "months_ago",
    "last_n_days",
    "month_of_year",
    "year",
];
const SORTS: &[&str] = &["none", "newest", "oldest", "largest"];
/// Parts of words that say when.
const TIME_CUES: &[&str] = &[
    "최근",
    "지난",
    "저번",
    "작년",
    "올해",
    "이번",
    "무렵",
    "쯤",
    "어제",
    "오늘",
    "그제",
    "하루",
    "이틀",
    "사흘",
    "나흘",
    "열흘",
    "보름",
    "크리스마스",
    "설날",
    "추석",
    "연말",
    "연초",
    "봄",
    "여름",
    "가을",
    "겨울",
    "분기",
];
/// Parts of words that ask for an order.
const SORT_CUES: &[&str] = &[
    "최신",
    "최근",
    "오래된",
    "예전",
    "큰",
    "용량",
    "크기",
    "무거운",
    "순",
];
/// Parts of words that leave something out.
const EXCLUDE_CUES: &[&str] = &["빼고", "제외", "말고", "없는", "아닌"];

fn has_cue(question: &str, cues: &[&str]) -> bool {
    cues.iter().any(|c| question.contains(c))
}

/// Whether the question asks for an order. "최근" is not a cue once the rules read it
/// as a date ("최근 7일 동안").
fn has_sort_cue(rules: &SearchIntent, question: &str) -> bool {
    SORT_CUES
        .iter()
        .any(|c| (*c != "최근" || rules.modified.is_none()) && question.contains(c))
}

/// Units of time; a cue only after a number ("3일", "두 달"), so "파일" is not one.
const TIME_UNITS: &[&str] = &["일", "주", "주일", "달", "개월", "월", "년", "해"];

/// A year ("2025") or a numbered date ("2025-03", "3/4"); not a size ("1.5MB").
fn numbered_date(w: &str) -> bool {
    let sep = |b: u8| b"-./".contains(&b);
    w.bytes().any(|b| b.is_ascii_digit())
        && w.bytes().all(|b| b.is_ascii_digit() || sep(b))
        && (w.len() == 4 || w.bytes().any(sep))
}

fn has_time_cue(question: &str) -> bool {
    // "작년보다", "지난달보다": a comparison in the topic, not when the file was made.
    let words: Vec<&str> = question
        .split_whitespace()
        .filter(|w| !w.ends_with("보다"))
        .collect();
    if words.iter().any(|w| has_cue(w, TIME_CUES)) {
        return true;
    }
    let words: Vec<&str> = words.into_iter().map(strip_particle).collect();
    words.iter().enumerate().any(|(i, w)| {
        numbered_date(w)
            // "전" alone, not inside "전세" or "전체".
            || matches!(*w, "전" | "전에" | "전쯤" | "전부터" | "이전")
            || korean_number(w).is_some_and(|(_, unit)| TIME_UNITS.contains(&unit))
            || (i > 0
                && korean_number(words[i - 1]).is_some_and(|(_, rest)| rest.is_empty())
                && TIME_UNITS.contains(w))
    })
}

/// Filters of a reading, one flag per field the model may fill.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Filled {
    pub exclude: bool,
    /// How many of the first left-out words the model gave; words the user adds
    /// after them are the user's.
    pub exclude_words: usize,
    /// File kind (extensions).
    pub kind: bool,
    pub date: bool,
    pub sort: bool,
}

impl Filled {
    pub fn any(self) -> bool {
        self.exclude || self.kind || self.date || self.sort
    }
}

/// The rules' reading with what the model added, and which fields those are.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    pub intent: SearchIntent,
    pub by_model: Filled,
}

/// The fields the model may fill: the ones the rules left empty. A date, order or
/// exclusion also needs a cue in the question; a kind must be named in it, which
/// [`merge`] checks.
pub fn open_fields(rules: &SearchIntent, question: &str) -> Filled {
    Filled {
        exclude: rules.exclude.is_empty()
            && rules.exclude_extensions.is_empty()
            && has_cue(question, EXCLUDE_CUES),
        kind: rules.extensions.is_empty(),
        date: rules.modified.is_none() && has_time_cue(question),
        sort: rules.sort.is_none() && has_sort_cue(rules, question),
        exclude_words: 0,
    }
}

/// Longest question (in characters) given to the model; a longer one is read by the
/// rules only, so pasted text does not keep the reader busy.
pub const MAX_QUESTION_CHARS: usize = 200;

/// Whether the question has a cue the rules did not turn into a filter, so the model
/// may add something, and is short enough to give to it.
pub fn worth_asking(rules: &SearchIntent, question: &str) -> bool {
    if question.chars().nth(MAX_QUESTION_CHARS).is_some() {
        return false;
    }
    let open = open_fields(rules, question);
    open.date || open.sort || open.exclude
}

/// The file kinds the model may name: the first name of each kind the rules know.
fn kinds() -> Vec<&'static str> {
    std::iter::once("none")
        .chain(KIND_ALIASES.iter().map(|(names, _)| names[0]))
        .collect()
}

/// Most left-out words the model may give; more are dropped.
const MAX_EXCLUDE: usize = 4;
/// Longest word (in characters, spaces left out) the model may give.
const MAX_WORD_CHARS: usize = 40;

/// Every field is required, with 0, "none" or [] when unused: a small model then
/// answers each field instead of stopping early.
pub fn schema() -> Value {
    let words =
        |max: usize| json!({ "type": "array", "items": { "type": "string" }, "maxItems": max });
    json!({
        "type": "object",
        "properties": {
            "date": { "type": "string", "enum": DATES },
            "n": { "type": "integer" },
            "month": { "type": "integer" },
            "year": { "type": "integer" },
            "kind": { "type": "string", "enum": kinds() },
            "sort": { "type": "string", "enum": SORTS },
            "exclude": words(MAX_EXCLUDE)
        },
        "required": ["date", "n", "month", "year", "kind", "sort", "exclude"],
        "additionalProperties": false
    })
}

/// The question for the model, with today's date so it can tell "올해" and "작년"
/// apart. The prompt is the one measured in the extract benchmark (v2).
pub fn request(question: &str, today: Date) -> ChatRequest {
    let none =
        r#"{"date":"none","n":0,"month":0,"year":0,"kind":"none","sort":"none","exclude":[]}"#;
    ChatRequest {
        system: format!(
            "You turn a Korean file-search request into search filters. Today is {today} \
             ({weekday}). Most requests only describe a topic and have NO filters; then \
             answer date none, n 0, month 0, year 0, kind none, sort none, exclude [].\n\
             Fill a filter only when the request says it about the FILE itself: when the \
             file was made, saved, received or changed; the file type; the order of \
             results; or words to leave out. Time or size words that are part of the \
             topic (a comparison with another year, a future meeting, an old machine, a \
             big customer) are not filters.\n\
             - date: one of {dates}. n is the count for days_ago, weeks_ago, months_ago \
             and last_n_days (그저께 = days_ago with n 2; 최근 2주 = last_n_days with n 14). \
             month_of_year needs month, and year if a year is said (else 0). year needs \
             year. Otherwise n, month and year are 0.\n\
             - kind: one of {kinds}; only when the request names that type.\n\
             - sort: newest, oldest, largest or none. Only when the request asks for an \
             order (최신, 가장 오래된, 가장 큰, 용량 큰 순).\n\
             - exclude: words right before 빼고, 제외 or 말고, copied exactly. Usually [].\n\
             Examples:\n\
             우리 회사 연간 비용 절감 방안 -> {none}\n\
             4일 전에 받은 엑셀 -> {{\"date\":\"days_ago\",\"n\":4,\"month\":0,\"year\":0,\
             \"kind\":\"엑셀\",\"sort\":\"none\",\"exclude\":[]}}\n\
             최근 10일 동안 만든 파일 중 메모 말고 -> {{\"date\":\"last_n_days\",\"n\":10,\
             \"month\":0,\"year\":0,\"kind\":\"none\",\"sort\":\"none\",\"exclude\":[\"메모\"]}}\n\
             제일 무거운 피디에프 -> {{\"date\":\"none\",\"n\":0,\"month\":0,\"year\":0,\
             \"kind\":\"pdf\",\"sort\":\"largest\",\"exclude\":[]}}\n\
             2023년 5월 사진 -> {{\"date\":\"month_of_year\",\"n\":0,\"month\":5,\
             \"year\":2023,\"kind\":\"사진\",\"sort\":\"none\",\"exclude\":[]}}",
            weekday = weekday(today),
            kinds = kinds().join(", "),
            dates = DATES.join(", ")
        ),
        user: question.to_string(),
        image_data_url: None,
        // An answer is about 60 tokens; a model stuck in a loop stops here.
        max_tokens: Some(128),
        json_schema: Some(schema()),
    }
}

fn weekday(d: Date) -> &'static str {
    use jiff::civil::Weekday::*;
    match d.weekday() {
        Monday => "Monday",
        Tuesday => "Tuesday",
        Wednesday => "Wednesday",
        Thursday => "Thursday",
        Friday => "Friday",
        Saturday => "Saturday",
        Sunday => "Sunday",
    }
}

/// The date as the Korean words the rules read, so the rules compute it.
fn date_words(v: &Value, today: Date) -> Result<Option<String>, String> {
    let int = |k: &str| {
        v[k].as_i64()
            .ok_or_else(|| format!("{k} is missing or not a number"))
    };
    let count = || {
        let n = int("n")?;
        (1..=3650)
            .contains(&n)
            .then_some(n)
            .ok_or_else(|| format!("n = {n}"))
    };
    let this_year = i64::from(today.year());
    let year = || {
        let y = int("year")?;
        (1970..=this_year + 1)
            .contains(&y)
            .then_some(y)
            .ok_or_else(|| format!("year = {y}"))
    };
    let words = match v["date"].as_str().ok_or("no date")? {
        "none" => return Ok(None),
        "today" => "오늘".into(),
        "yesterday" => "어제".into(),
        "this_week" => "이번주".into(),
        "last_week" => "지난주".into(),
        "this_month" => "이번달".into(),
        "last_month" => "지난달".into(),
        "this_year" => "올해".into(),
        "last_year" => "작년".into(),
        "days_ago" => format!("{}일 전", count()?),
        "weeks_ago" => format!("{}주 전", count()?),
        "months_ago" => format!("{}개월 전", count()?),
        "last_n_days" => format!("최근 {}일", count()?),
        "month_of_year" => {
            let m = int("month")?;
            if !(1..=12).contains(&m) {
                return Err(format!("month = {m}"));
            }
            match v.get("year") {
                None | Some(&Value::Null) => format!("{m}월"),
                Some(y) if y.as_i64() == Some(0) => format!("{m}월"),
                Some(_) => format!("{}년 {m}월", year()?),
            }
        }
        "year" => format!("{}년", year()?),
        other => return Err(format!("date = {other}")),
    };
    Ok(Some(words))
}

fn squash(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Words from the model that are in the question, as the rules would read them.
fn words_in_question(v: &Value, question: &str, today: Date) -> Result<Vec<String>, String> {
    let q = squash(question);
    let mut out = Vec::new();
    for w in v.as_array().ok_or("not a list")? {
        let w = w.as_str().ok_or("not a word")?;
        let s = squash(w);
        if s.is_empty() || s.chars().count() > MAX_WORD_CHARS || !q.contains(&s) {
            return Err(format!("{w:?} is not in the question"));
        }
        // A date, kind or filler word is not something to look for.
        for k in parse(w, today).keywords {
            if !out.contains(&k) {
                out.push(k);
            }
        }
    }
    Ok(out)
}

/// The model's answer checked and merged into the rules' reading. `Err` says why the
/// answer was thrown away; the rules' reading is then used as it is.
pub fn merge(
    rules: &SearchIntent,
    answer: &str,
    question: &str,
    today: Date,
) -> Result<Reading, String> {
    let v: Value = serde_json::from_str(answer.trim()).map_err(|e| e.to_string())?;
    let obj = v.as_object().ok_or("not an object")?;
    const FIELDS: [&str; 7] = ["exclude", "kind", "date", "sort", "n", "year", "month"];
    if let Some(k) = obj.keys().find(|k| !FIELDS.contains(&k.as_str())) {
        return Err(format!("unknown field {k}"));
    }
    let mut exclude = words_in_question(&v["exclude"], question, today)?;
    // The schema allows only so many; an answer not held to it is cut there.
    exclude.truncate(MAX_EXCLUDE);
    let kind = v["kind"].as_str().ok_or("no kind")?;
    let exts: Vec<String> = match kind {
        "none" => Vec::new(),
        k => {
            let (names, exts) = KIND_ALIASES
                .iter()
                .find(|(names, _)| names[0] == k)
                .ok_or_else(|| format!("kind = {k}"))?;
            let q = squash(question);
            // Only a kind the question names.
            if names.iter().chain(exts.iter()).any(|n| q.contains(n)) {
                exts.iter().map(|e| e.to_string()).collect()
            } else {
                Vec::new()
            }
        }
    };
    let modified = match date_words(&v, today)? {
        Some(w) => Some(
            parse(&w, today)
                .modified
                .ok_or_else(|| format!("{w} is not a date"))?,
        ),
        None => None,
    };
    let sort = match v["sort"].as_str().ok_or("no sort")? {
        "none" => None,
        "newest" => Some(SortKey::Newest),
        "oldest" => Some(SortKey::Oldest),
        "largest" => Some(SortKey::Largest),
        s => return Err(format!("sort = {s}")),
    };
    let open = open_fields(rules, question);
    let mut out = rules.clone();
    let mut by_model = Filled::default();
    if open.exclude && !exclude.is_empty() {
        out.keywords.retain(|k| !exclude.contains(k));
        by_model.exclude_words = exclude.len();
        out.exclude = exclude;
        by_model.exclude = true;
    }
    // A kind the question leaves out is not looked for.
    let exts: Vec<String> = exts
        .into_iter()
        .filter(|e| !rules.exclude_extensions.contains(e))
        .collect();
    if open.kind && !exts.is_empty() {
        out.extensions = exts;
        by_model.kind = true;
    }
    if let Some(m) = modified.filter(|_| open.date) {
        out.modified = Some(m);
        by_model.date = true;
    }
    if let Some(s) = sort.filter(|_| open.sort) {
        out.sort = Some(s);
        by_model.sort = true;
    }
    Ok(Reading {
        intent: out,
        by_model,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_cues_need_a_time_word() {
        for q in [
            "3일 전 파일",
            "두 달 전",
            "보름 전 보고서",
            "지난번 회의",
            "2025 예산",
        ] {
            assert!(has_time_cue(q), "{q}");
        }
        for q in [
            "워드 파일",
            "아파트 전세 계약",
            "전체 목록",
            "일정표",
            "해외 주소",
            "사진 30 장",
            "작년보다 회사 수익이 늘었는지",
            "지난달보다 줄어든 비용",
        ] {
            assert!(!has_time_cue(q), "{q}");
        }
        // Rules that read the whole question leave nothing to ask.
        let today = jiff::civil::date(2026, 11, 1);
        for q in [
            "워드 파일",
            "엑셀 파일",
            "1MB 이상 파일",
            "작년보다 회사 수익이 얼마나 늘었는지 알려 주는 문서",
            "최근 7일 동안 바뀐 파일",
        ] {
            assert!(!worth_asking(&parse(q, today), q), "{q}");
        }
        // "최근" the rules read as a date is not also an order; alone it still is one.
        let q = "사진 빼고 최근 2주 동안 바뀐 파일";
        assert!(!open_fields(&parse(q, today), q).sort);
        assert!(has_sort_cue(&SearchIntent::default(), "최근 것"));
        assert!(!has_sort_cue(&parse("최근 7일", today), "최근 7일"));
    }
    use crate::search::query::DateRange;

    fn today() -> Date {
        Date::new(2026, 11, 1).unwrap()
    }

    fn answer(over: Value) -> String {
        let mut v = json!({
            "date": "none", "n": 0, "month": 0, "year": 0, "kind": "none", "sort": "none",
            "exclude": []
        });
        for (k, x) in over.as_object().unwrap() {
            v[k] = x.clone();
        }
        v.to_string()
    }

    fn range(a: (i16, i8, i8), b: (i16, i8, i8)) -> Option<DateRange> {
        Some(DateRange {
            start: Some(Date::new(a.0, a.1, a.2).unwrap()),
            end: Some(Date::new(b.0, b.1, b.2).unwrap()),
        })
    }

    fn read(q: &str, over: Value) -> Result<SearchIntent, String> {
        merge(&parse(q, today()), &answer(over), q, today()).map(|r| r.intent)
    }

    /// A kind the question leaves out is not looked for or left out as a word by
    /// the model.
    #[test]
    fn the_model_does_not_look_for_a_kind_left_out() {
        let q = "보고서 pdf 말고";
        let got = read(q, json!({"kind": "pdf", "exclude": ["pdf"]})).unwrap();
        assert!(got.extensions.is_empty(), "{:?}", got.extensions);
        assert!(got.exclude.is_empty(), "{:?}", got.exclude);
        assert_eq!(got.exclude_extensions, ["pdf"]);
        // The rules found what is left out, as with a word left out: the model
        // does not change it.
        let got = read(q, json!({"kind": "none", "exclude": ["보고서"]})).unwrap();
        assert_eq!(
            (got.keywords, got.exclude),
            (vec!["보고서".to_string()], vec![])
        );
    }

    /// A question too long for the model is read by the rules only.
    #[test]
    fn a_long_question_is_not_given_to_the_model() {
        let q = "저번 크리스마스 무렵에 받은 청구서";
        assert!(worth_asking(&parse(q, today()), q));
        let pad = |n: usize| format!("{q}{}", " 가".repeat(n));
        let at = pad((MAX_QUESTION_CHARS - q.chars().count()) / 2);
        assert!(at.chars().count() <= MAX_QUESTION_CHARS);
        assert!(worth_asking(&parse(&at, today()), &at));
        let over = pad(MAX_QUESTION_CHARS);
        assert!(!worth_asking(&parse(&over, today()), &over));
        assert_eq!(MAX_QUESTION_CHARS, 200);
    }

    /// At most four left-out words are taken, each at most 40 characters long.
    #[test]
    fn left_out_words_are_capped_in_number_and_length() {
        let q = "사과 배 감 귤 밤 콩 아닌 것";
        let six = json!({"exclude": ["사과", "배", "감", "귤", "밤", "콩"]});
        assert_eq!(read(q, six).unwrap().exclude, ["사과", "배", "감", "귤"]);
        let long = "가".repeat(41);
        let q = format!("{long} 아닌 것");
        let forty = json!({"exclude": ["가".repeat(40)]});
        assert_eq!(read(&q, forty).unwrap().exclude.len(), 1);
        assert!(read(&q, json!({"exclude": [long]})).is_err());
    }

    #[test]
    fn the_model_fills_what_the_rules_left_and_dates_are_computed_here() {
        let q = "저번 크리스마스 무렵에 받은 청구서";
        let rules = parse(q, today());
        assert!(rules.modified.is_none() && worth_asking(&rules, q));
        let got = read(
            q,
            json!({"date": "month_of_year", "year": 2025, "month": 12}),
        )
        .unwrap();
        assert_eq!(
            got.keywords, rules.keywords,
            "the words looked for stay the rules'"
        );
        assert_eq!(got.modified, range((2025, 12, 1), (2026, 1, 1)));
        let got = read(
            "크리스마스 무렵 사진",
            json!({"date": "month_of_year", "month": 12}),
        )
        .unwrap();
        assert_eq!(
            got.modified,
            range((2025, 12, 1), (2026, 1, 1)),
            "a month alone is the last one"
        );
        let got = read("엊그저께쯤 받은 견적", json!({"date": "days_ago", "n": 3})).unwrap();
        assert_eq!(got.modified, range((2026, 10, 29), (2026, 10, 30)));
        let got = read(
            "근래 열흘 사이 회의록",
            json!({"date": "last_n_days", "n": 10}),
        )
        .unwrap();
        assert_eq!(got.modified, range((2026, 10, 23), (2026, 11, 2)));
        let got = read(
            "제일 무거운 영상",
            json!({"kind": "동영상", "sort": "largest"}),
        )
        .unwrap();
        assert_eq!(got.sort, Some(SortKey::Largest));
        assert_eq!(got.extensions, ["mp4", "mov", "mkv", "avi"]);
    }

    #[test]
    fn rules_win_and_fields_without_a_cue_are_ignored() {
        let q = "지난주 pdf 계약서 최신순";
        let rules = parse(q, today());
        assert!(!worth_asking(&rules, q), "the rules read every cue");
        let got = merge(
            &rules,
            &answer(json!({"kind": "워드", "date": "last_year", "sort": "oldest"})),
            q,
            today(),
        )
        .unwrap();
        assert_eq!(got.intent, rules);
        assert!(!got.by_model.any());
        // No cue in the question: a guessed kind, date, order or exclusion is dropped.
        let q = "청구서 모음";
        let rules = parse(q, today());
        assert!(!worth_asking(&rules, q));
        let got = merge(
            &rules,
            &answer(
                json!({"kind": "엑셀", "date": "yesterday", "sort": "newest", "exclude": ["모음"]}),
            ),
            q,
            today(),
        )
        .unwrap();
        assert_eq!(got.intent, rules);
        assert!(!got.by_model.any());
        // An exclusion the rules missed.
        let got = read("초안이 아닌 보고서", json!({"exclude": ["초안"]})).unwrap();
        assert_eq!(got.exclude, ["초안"]);
        assert!(!got.keywords.contains(&"초안".to_string()));
    }

    #[test]
    fn a_bad_answer_is_thrown_away_whole() {
        let q = "작년 세금 서류";
        for bad in [
            "not json".to_string(),
            "[]".into(),
            json!({"exclude": []}).to_string(),
            answer(json!({"keywords": ["세금"]})),
            answer(json!({"exclude": ["영수증"]})),
            answer(json!({"exclude": [""]})),
            answer(json!({"exclude": [1]})),
            answer(json!({"kind": "spreadsheet"})),
            answer(json!({"date": "next_week"})),
            answer(json!({"date": "days_ago"})),
            answer(json!({"date": "days_ago", "n": 0})),
            answer(json!({"date": "days_ago", "n": 5000})),
            answer(json!({"date": "days_ago", "n": "3"})),
            answer(json!({"date": "month_of_year", "year": 2025, "month": 13})),
            answer(json!({"date": "month_of_year", "year": 1900, "month": 3})),
            answer(json!({"date": "year", "year": 2030})),
            answer(json!({"sort": "smallest"})),
        ] {
            assert!(
                merge(&parse(q, today()), &bad, q, today()).is_err(),
                "{bad}"
            );
        }
        let rules = parse(q, today());
        assert_eq!(
            merge(&rules, &answer(json!({})), q, today()).unwrap(),
            Reading {
                intent: rules,
                by_model: Filled::default()
            }
        );
    }

    #[test]
    fn the_request_asks_for_the_schema() {
        let r = request("지난주 사진", today());
        assert_eq!(r.user, "지난주 사진");
        assert!(
            r.system.contains("Today is 2026-11-01 (Sunday)."),
            "{}",
            r.system
        );
        assert!(r
            .system
            .contains("2023년 5월 사진 -> {\"date\":\"month_of_year\",\"n\":0,"));
        let s = r.json_schema.unwrap();
        let required = s["required"].as_array().unwrap();
        let fields = s["properties"].as_object().unwrap();
        assert_eq!(required.len(), 7);
        assert!(required
            .iter()
            .all(|k| fields.contains_key(k.as_str().unwrap())));
        assert_eq!(fields.len(), 7);
        assert!(s["properties"]["kind"]["enum"]
            .as_array()
            .unwrap()
            .contains(&json!("엑셀")));
        // Every kind the model may name maps to extensions when the question names it.
        for (names, exts) in KIND_ALIASES {
            let a = answer(json!({ "kind": names[0] }));
            let got = merge(&SearchIntent::default(), &a, names[0], today()).unwrap();
            assert_eq!(got.intent.extensions, exts.to_vec(), "{}", names[0]);
        }
    }

    /// Every answer the schema allows, for the questions below.
    fn every_answer() -> Vec<String> {
        let mut out = Vec::new();
        let dates = [
            json!({"date": "yesterday"}),
            json!({"date": "last_year"}),
            json!({"date": "days_ago", "n": 4}),
            json!({"date": "last_n_days", "n": 30}),
            json!({"date": "month_of_year", "month": 3, "year": 2024}),
            json!({"date": "none"}),
        ];
        for d in dates {
            for kind in kinds() {
                for sort in SORTS {
                    for exclude in [json!([]), json!(["보고서"]), json!(["초안"])] {
                        let mut v = d.clone();
                        v["kind"] = json!(kind);
                        v["sort"] = json!(sort);
                        v["exclude"] = exclude;
                        out.push(answer(v));
                    }
                }
            }
        }
        out
    }

    #[test]
    fn a_field_the_rules_set_is_never_changed_by_the_model() {
        // Each question has a cue for every field, and the rules read some of them.
        for q in [
            "지난주 초안 빼고 보고서 pdf 최신순 사진 아닌",
            "어제 받은 엑셀 10MB 이상 큰순 초안 제외 보고서",
            "2025년 3월 보고서 -초안 오래된순 워드 최근",
            "1GB 넘는 동영상 초안 말고 보고서 3일 전쯤 큰",
            "최근 초안 아닌 보고서 쯤 사진 순",
        ] {
            let rules = parse(q, today());
            for a in every_answer() {
                let Ok(got) = merge(&rules, &a, q, today()) else {
                    continue;
                };
                let (i, by) = (&got.intent, got.by_model);
                assert_eq!(i.size, rules.size, "{q} {a}");
                assert_eq!(i.phrases, rules.phrases, "{q} {a}");
                assert_eq!(i.semantic_text, rules.semantic_text, "{q} {a}");
                // Words to look for only lose what the model moved to "exclude".
                assert!(i.keywords.iter().all(|k| rules.keywords.contains(k)));
                if !rules.exclude.is_empty() {
                    assert_eq!((&i.exclude, by.exclude), (&rules.exclude, false));
                    assert_eq!(i.keywords, rules.keywords, "{q} {a}");
                }
                if !rules.extensions.is_empty() {
                    assert_eq!((&i.extensions, by.kind), (&rules.extensions, false));
                }
                if rules.modified.is_some() {
                    assert_eq!((i.modified, by.date), (rules.modified, false));
                }
                if rules.sort.is_some() {
                    assert_eq!((i.sort, by.sort), (rules.sort, false));
                }
                // A field the model did not fill is the rules'.
                assert!(by.exclude || i.exclude == rules.exclude);
                assert!(by.kind || i.extensions == rules.extensions);
                assert!(by.date || i.modified == rules.modified);
                assert!(by.sort || i.sort == rules.sort);
            }
        }
    }

    #[test]
    fn the_reading_says_which_fields_the_model_filled() {
        let q = "엊그저께쯤 초안 아닌 무거운 보고서";
        let rules = parse(q, today());
        assert_eq!(
            open_fields(&rules, q),
            Filled {
                exclude: true,
                exclude_words: 0,
                kind: true,
                date: true,
                sort: true
            }
        );
        let got = merge(
            &rules,
            &answer(json!({"date": "days_ago", "n": 3, "sort": "largest", "exclude": ["초안"]})),
            q,
            today(),
        )
        .unwrap();
        assert_eq!(
            got.by_model,
            Filled {
                exclude: true,
                exclude_words: 1,
                kind: false,
                date: true,
                sort: true
            }
        );
        // A field the model answers "none" for is not marked.
        let got = merge(&rules, &answer(json!({})), q, today()).unwrap();
        assert!(!got.by_model.any());
        // A rule field is closed, so the model's value is not marked either.
        let q = "지난주 초안 아닌 보고서";
        let rules = parse(q, today());
        assert!(!open_fields(&rules, q).date);
        let got = merge(&rules, &answer(json!({"date": "yesterday"})), q, today()).unwrap();
        assert_eq!(got.intent.modified, rules.modified);
        assert!(!got.by_model.date);
    }
}
