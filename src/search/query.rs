//! Turns a search question typed in Korean (or plain words) into a [`SearchIntent`]
//! with rules only: dates computed with jiff, file kinds, sizes, order, quoted phrases
//! and exclusions. What the rules do not recognise stays as words to look for.

use jiff::civil::Date;
use jiff::Span;

/// Half-open day range `[start, end)` in local dates; an open side is `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DateRange {
    pub start: Option<Date>,
    pub end: Option<Date>,
}

impl DateRange {
    fn days(start: Date, end: Date) -> DateRange {
        DateRange {
            start: Some(start),
            end: Some(end),
        }
    }
    pub fn contains(&self, d: Date) -> bool {
        self.start.is_none_or(|s| d >= s) && self.end.is_none_or(|e| d < e)
    }
}

/// Bytes; `min` inclusive, `max` exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SizeRange {
    pub min: Option<u64>,
    pub max: Option<u64>,
}

impl SizeRange {
    pub fn contains(&self, n: u64) -> bool {
        self.min.is_none_or(|m| n >= m) && self.max.is_none_or(|m| n < m)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Newest,
    Oldest,
    Largest,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct SearchIntent {
    /// Words to find, particles removed.
    pub keywords: Vec<String>,
    pub phrases: Vec<String>,
    pub exclude: Vec<String>,
    /// Lower case, no dot.
    pub extensions: Vec<String>,
    /// Extensions left out ("pdf 말고"), lower case, no dot.
    pub exclude_extensions: Vec<String>,
    pub modified: Option<DateRange>,
    pub size: Option<SizeRange>,
    pub sort: Option<SortKey>,
    /// The question without the parts turned into filters, for meaning search.
    pub semantic_text: String,
}

impl SearchIntent {
    pub fn has_filters(&self) -> bool {
        !self.extensions.is_empty()
            || !self.exclude_extensions.is_empty()
            || self.modified.is_some()
            || self.size.is_some()
    }
    pub fn has_text(&self) -> bool {
        !self.keywords.is_empty() || !self.phrases.is_empty()
    }
}

/// File kinds named in words, and the extensions they stand for.
pub const KIND_ALIASES: &[(&[&str], &[&str])] = &[
    (&["엑셀", "excel", "스프레드시트"], &["xlsx", "xls", "csv"]),
    (&["한글", "한글파일", "hwp"], &["hwp", "hwpx"]),
    (
        &[
            "피피티",
            "파워포인트",
            "ppt",
            "발표자료",
            "슬라이드",
            "프레젠테이션",
        ],
        &["pptx", "ppt", "key"],
    ),
    (&["워드", "word"], &["docx", "doc"]),
    (&["pdf", "피디에프"], &["pdf"]),
    (
        &["사진", "이미지", "그림", "image", "photo"],
        &["jpg", "jpeg", "png", "heic", "webp", "gif"],
    ),
    (
        &["동영상", "영상", "비디오", "video"],
        &["mp4", "mov", "mkv", "avi"],
    ),
    (
        &["음악", "노래", "녹음", "음성", "audio"],
        &["mp3", "m4a", "wav", "flac"],
    ),
    (&["압축", "압축파일", "zip"], &["zip", "7z", "rar"]),
    (&["텍스트", "메모", "txt"], &["txt", "md"]),
    (&["마크다운", "md"], &["md"]),
];

/// Words that only make a question polite or say "file"; they are not looked for.
const FILLER: &[&str] = &[
    "파일",
    "파일들",
    "문서",
    "문서들",
    "자료",
    "찾아줘",
    "찾아",
    "찾기",
    "보여줘",
    "보여",
    "알려줘",
    "줘",
    "좀",
    "관련",
    "관련된",
    "관한",
    "대한",
    "있는",
    "모든",
    "전부",
    "내",
    "제",
    "에서",
    "중에",
    "중",
    "것",
    "거",
    "것부터",
    "것들",
    // What was done to a file; the date says when, the word itself is not in it.
    "수정한",
    "수정된",
    "고친",
    "만든",
    "만들어진",
    "저장한",
    "저장된",
    "바뀐",
    "바꾼",
    "변경된",
    "변경한",
    "작성한",
    "생성된",
    "편집한",
    "받은",
    "다운받은",
    "올린",
];

/// Particles taken off the end of a word, longest first.
const PARTICLES: &[&str] = &[
    "에서는",
    "으로는",
    "에게서",
    "한테서",
    "이라는",
    "에서",
    "으로",
    "에게",
    "한테",
    "까지",
    "부터",
    "이랑",
    "하고",
    "라는",
    "은",
    "는",
    "이",
    "가",
    "을",
    "를",
    "에",
    "로",
    "와",
    "과",
    "의",
    "도",
    "만",
    "랑",
];

/// `word` without a particle at its end, if a stem of at least two characters is left.
/// 이/가, 은/는, 을/를 and 과/와 are taken off only when they fit the syllable
/// ([`particle_fits`]); the others are not paired that way.
pub fn strip_particle(word: &str) -> &str {
    for p in PARTICLES {
        if let Some(stem) = word.strip_suffix(p) {
            if stem.chars().count() >= 2
                && stem.chars().last().is_some_and(|c| !c.is_ascii())
                && particle_fits(stem, p)
            {
                return stem;
            }
        }
    }
    word
}

fn add_days(d: Date, n: i64) -> Date {
    d.checked_add(Span::new().days(n)).unwrap_or(d)
}
fn add_months(d: Date, n: i64) -> Date {
    d.checked_add(Span::new().months(n)).unwrap_or(d)
}
fn ymd(y: i64, m: i64, d: i64) -> Option<Date> {
    Date::new(
        i16::try_from(y).ok()?,
        i8::try_from(m).ok()?,
        i8::try_from(d).ok()?,
    )
    .ok()
}
fn month(y: i64, m: i64) -> Option<DateRange> {
    let s = ymd(y, m, 1)?;
    Some(DateRange::days(s, add_months(s, 1)))
}
fn year(y: i64) -> Option<DateRange> {
    Some(DateRange::days(ymd(y, 1, 1)?, ymd(y + 1, 1, 1)?))
}
fn week_of(d: Date) -> DateRange {
    let monday = add_days(d, -i64::from(d.weekday().to_monday_zero_offset()));
    DateRange::days(monday, add_days(monday, 7))
}
fn day(d: Date) -> DateRange {
    DateRange::days(d, add_days(d, 1))
}

/// Leading ASCII digits of `s` and the rest.
fn number(s: &str) -> Option<(i64, &str)> {
    let end = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
    if end == 0 || end > 4 {
        return None;
    }
    Some((s[..end].parse().ok()?, &s[end..]))
}

pub(crate) fn korean_number(s: &str) -> Option<(i64, &str)> {
    if let Some(n) = number(s) {
        return Some(n);
    }
    for (w, n) in [
        ("한", 1),
        ("두", 2),
        ("세", 3),
        ("네", 4),
        ("다섯", 5),
        ("여섯", 6),
    ] {
        if let Some(rest) = s.strip_prefix(w) {
            return Some((n, rest));
        }
    }
    None
}

/// A date said in one word (after particles are off), relative to `today`.
fn one_word_date(w: &str, today: Date) -> Option<DateRange> {
    let (y, m) = (i64::from(today.year()), i64::from(today.month()));
    let r = match w {
        "오늘" => day(today),
        "어제" => day(add_days(today, -1)),
        "그제" | "그저께" | "엊그제" => day(add_days(today, -2)),
        "이번주" | "금주" => week_of(today),
        "지난주" | "저번주" => week_of(add_days(today, -7)),
        "지지난주" => week_of(add_days(today, -14)),
        "이번달" | "금월" => month(y, m)?,
        "지난달" | "저번달" => {
            let d = add_months(today.first_of_month(), -1);
            month(i64::from(d.year()), i64::from(d.month()))?
        }
        "올해" | "금년" | "이번해" => year(y)?,
        "작년" | "지난해" | "작년도" => year(y - 1)?,
        "재작년" => year(y - 2)?,
        "상반기" => DateRange::days(ymd(y, 1, 1)?, ymd(y, 7, 1)?),
        "하반기" => DateRange::days(ymd(y, 7, 1)?, ymd(y + 1, 1, 1)?),
        "봄" => DateRange::days(ymd(y, 3, 1)?, ymd(y, 6, 1)?),
        "여름" => DateRange::days(ymd(y, 6, 1)?, ymd(y, 9, 1)?),
        "가을" => DateRange::days(ymd(y, 9, 1)?, ymd(y, 12, 1)?),
        "겨울" => {
            // The winter that has started most recently: December to February.
            let start = if m >= 12 { y } else { y - 1 };
            DateRange::days(ymd(start, 12, 1)?, ymd(start + 1, 3, 1)?)
        }
        _ => return iso_or_numbered(w, today),
    };
    Some(r)
}

/// 2025-03-04, 2025.3.4, 2025년, 3월, 1분기, 3월4일 and the like.
fn iso_or_numbered(w: &str, today: Date) -> Option<DateRange> {
    let y = i64::from(today.year());
    // ISO-like dates.
    let parts: Vec<&str> = w.split(['-', '.', '/']).collect();
    if parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    {
        let n: Vec<i64> = parts.iter().filter_map(|p| p.parse().ok()).collect();
        if parts[0].len() == 4 {
            return ymd(n[0], n[1], n[2]).map(day);
        }
    }
    if parts.len() == 2
        && parts[0].len() == 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    {
        return month(parts[0].parse().ok()?, parts[1].parse().ok()?);
    }
    let (n, rest) = number(w)?;
    match rest {
        "년" | "년도" if n >= 1970 => year(n),
        "분기" if (1..=4).contains(&n) => {
            let s = ymd(y, (n - 1) * 3 + 1, 1)?;
            Some(DateRange::days(s, add_months(s, 3)))
        }
        "월" if (1..=12).contains(&n) => {
            // A month later in the year than now means last year's.
            let yy = if n > i64::from(today.month()) {
                y - 1
            } else {
                y
            };
            month(yy, n)
        }
        _ => {
            // 3월4일
            let (mo, rest) = (n, rest.strip_prefix('월')?);
            let (d, rest) = number(rest)?;
            if rest != "일" {
                return None;
            }
            let yy = if ymd(y, mo, d)? > today { y - 1 } else { y };
            ymd(yy, mo, d).map(day)
        }
    }
}

/// Size words: "10MB", "1.5기가", "500kb".
fn size_value(w: &str) -> Option<u64> {
    let lower = w.to_lowercase();
    let end = lower
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(lower.len());
    if end == 0 {
        return None;
    }
    let n: f64 = lower[..end].parse().ok()?;
    let unit = match &lower[end..] {
        "b" | "바이트" => 1.0,
        "k" | "kb" | "kib" | "키로" | "킬로" | "킬로바이트" => 1024.0,
        "m" | "mb" | "mib" | "메가" | "메가바이트" | "메가짜리" => 1024.0 * 1024.0,
        "g" | "gb" | "gib" | "기가" | "기가바이트" | "기가짜리" => {
            1024.0 * 1024.0 * 1024.0
        }
        _ => return None,
    };
    let v = n * unit;
    (0.0..1.0e15).contains(&v).then_some(v as u64)
}

const AT_LEAST: &[&str] = &["이상", "넘는", "넘은", "초과", "보다큰", "큰", "넘게"];
const BELOW: &[&str] = &["이하", "미만", "보다작은", "작은", "안되는", "아래"];
const EXCLUDE_AFTER: &[&str] = &["빼고", "제외", "제외하고", "말고"];
/// The ones also read when written onto the word before ("pdf말고"); not "제외",
/// which ends other words ("면제외").
const ATTACHED_EXCLUDE: &[&str] = &["제외하고", "빼고", "말고"];

/// Reads `query` with rules. `today` is the local date.
pub fn parse(query: &str, today: Date) -> SearchIntent {
    let mut intent = SearchIntent::default();
    // Quoted phrases first.
    let mut rest = String::new();
    let mut in_quote = false;
    let mut current = String::new();
    for c in query.chars() {
        if matches!(c, '"' | '“' | '”') {
            if in_quote {
                let p = current.trim();
                if !p.is_empty() {
                    intent.phrases.push(p.to_string());
                }
                current.clear();
            }
            in_quote = !in_quote;
        } else if in_quote {
            current.push(c);
        } else {
            rest.push(c);
        }
    }
    if in_quote {
        rest.push(' ');
        rest.push_str(&current);
    }

    // "pdf말고" and "pdf파일말고" are "pdf 말고"; "잊지말고" is a word.
    let mut words: Vec<String> = Vec::new();
    for word in rest.split_whitespace() {
        match split_glued_exclude(word) {
            Some((stem, x)) => {
                words.push(stem);
                words.push(x.to_string());
            }
            None => words.push(word.to_string()),
        }
    }
    // "png 말고", "엑셀 파일 말고", "png는 말고": the space is the same as the
    // glued form. A filler or a particle between the kind and the word does not
    // turn the kind into something to look for.
    normalize_spaced_exclude(&mut words);
    let mut semantic: Vec<&str> = Vec::new();
    // The last kind word ("메모") or extension: its place and the extensions it names.
    let mut kind_word: Option<(usize, Vec<String>)> = None;
    let mut i = 0;
    while i < words.len() {
        let raw = words[i].as_str();
        let w = strip_particle(raw);
        let next = words.get(i + 1).map(|n| strip_particle(n.as_str()));
        // "pdf는", ".md를": the kind, its particle taken off.
        let lower = kind_without_particle(&w.to_lowercase()).unwrap_or_else(|| w.to_lowercase());

        // "-word" excludes.
        if let Some(x) = raw
            .strip_prefix('-')
            .filter(|x| !x.is_empty() && number(x).is_none())
        {
            intent.exclude.push(strip_particle(x).to_lowercase());
            i += 1;
            continue;
        }
        // "word 빼고" excludes the word before.
        if EXCLUDE_AFTER.contains(&w) {
            // "보고서 pdf 말고": the kind right before is left out, not looked for;
            // its extensions are, not files with the word in them. The chips can
            // change it. The later phrase wins: "pdf 보고서 pdf 말고" looks for no PDFs.
            if let Some((_, exts)) = kind_word.take().filter(|(at, _)| *at + 1 == i) {
                intent.extensions.retain(|e| !exts.contains(e));
                for e in &exts {
                    push_unique(&mut intent.exclude_extensions, e);
                }
            } else if let Some(last) = intent.keywords.pop() {
                semantic.pop();
                intent.exclude.push(last);
            }
            i += 1;
            continue;
        }
        // Two-word dates: "이번 주", "지난 달", "3일 전", "최근 7일", "2025년 3월".
        if let Some(n) = next {
            let joined = format!("{w}{n}");
            if matches!(w, "이번" | "지난" | "저번" | "지지난") {
                if let Some(r) = one_word_date(&joined, today) {
                    intent.modified = Some(r);
                    i += 2;
                    continue;
                }
            }
            if is_ago(n) {
                if let Some(r) = ago(w, today) {
                    intent.modified = Some(r);
                    i += 2;
                    continue;
                }
            }
            if matches!(n, "이내" | "동안" | "안에" | "안") {
                if let Some(r) = within(w, today) {
                    intent.modified = Some(r);
                    i += 2;
                    continue;
                }
            }
            if matches!(w, "최근" | "지난") {
                if let Some(r) = within(n, today) {
                    intent.modified = Some(r);
                    i += 2;
                    // "최근 7일 동안"
                    if words
                        .get(i)
                        .is_some_and(|x| matches!(strip_particle(x), "동안" | "이내" | "안에"))
                    {
                        i += 1;
                    }
                    continue;
                }
            }
            // "두 달 전", "3 일 전": number, unit, "전" as three words.
            if let Some(after) = words.get(i + 2).map(|x| strip_particle(x)) {
                if is_ago(after) && korean_number(w).is_some_and(|(_, r)| r.is_empty()) {
                    if let Some(r) = ago(&joined, today) {
                        intent.modified = Some(r);
                        i += 3;
                        continue;
                    }
                }
            }
            // "가장 큰", "제일 오래된": an order.
            if matches!(w, "가장" | "제일") {
                let sort = match n {
                    "큰" | "무거운" => Some(SortKey::Largest),
                    "오래된" | "옛날" => Some(SortKey::Oldest),
                    "최근" | "최신" | "새로운" => Some(SortKey::Newest),
                    _ => None,
                };
                if let Some(s) = sort {
                    intent.sort = Some(s);
                    i += 2;
                    continue;
                }
            }
            // "용량 큰 (순서로)", "큰 순서로".
            if (matches!(w, "용량" | "크기") && n == "큰")
                || (w == "큰" && matches!(n, "순" | "순서" | "순으로" | "순서로"))
            {
                intent.sort = Some(SortKey::Largest);
                i += 2;
                if words
                    .get(i)
                    .is_some_and(|x| matches!(x.as_str(), "순" | "순서" | "순으로" | "순서로"))
                {
                    i += 1;
                }
                continue;
            }
            let third = words.get(i + 2).and_then(|x| number(strip_particle(x)));
            if let (Some((yy, "년")), Some((mm, "월")), Some((dd, "일"))) =
                (number(w), number(n), third)
            {
                // "2026년 2월 3일": that day. A day that does not exist sets no filter.
                if let Some(d) = ymd(yy, mm, dd) {
                    intent.modified = Some(day(d));
                }
                i += 3;
                continue;
            }
            if let (Some((yy, "년")), Some(m)) = (number(w), number(n)) {
                let r = match m {
                    (mm, "월") => month(yy, mm),
                    (q, "분기") if (1..=4).contains(&q) => {
                        ymd(yy, (q - 1) * 3 + 1, 1).map(|s| DateRange::days(s, add_months(s, 3)))
                    }
                    _ => None,
                };
                if let Some(r) = r {
                    intent.modified = Some(r);
                    i += 2;
                    continue;
                }
            }
            if let (Some((yy, "년")), "상반기" | "하반기") = (number(w), n) {
                let first = n == "상반기";
                let r = if first {
                    ymd(yy, 1, 1).zip(ymd(yy, 7, 1))
                } else {
                    ymd(yy, 7, 1).zip(ymd(yy + 1, 1, 1))
                };
                if let Some((s, e)) = r {
                    intent.modified = Some(DateRange::days(s, e));
                    i += 2;
                    continue;
                }
            }
            if let (Some((mm, "월")), Some((dd, "일"))) = (number(w), number(n)) {
                // A day that does not exist sets no filter.
                if let Some(r) = iso_or_numbered(&format!("{mm}월{dd}일"), today) {
                    intent.modified = Some(r);
                }
                i += 2;
                continue;
            }
        }
        // "N일 전", "3일전", "3일전쯤" in one word.
        if let Some(stem) = ["전쯤", "전"]
            .into_iter()
            .find_map(|end| w.strip_suffix(end))
            .filter(|s| !s.is_empty())
        {
            if let Some(r) = ago(stem, today) {
                intent.modified = Some(r);
                i += 1;
                continue;
            }
        }
        if let Some(r) = one_word_date(w, today) {
            // "…부터"/"…이후" opens the end, "…까지"/"…이전" opens the start.
            let after = next.is_some_and(|n| matches!(n, "이후" | "부터" | "이후로"))
                || raw.ends_with("부터");
            let before = next.is_some_and(|n| matches!(n, "이전" | "까지" | "전까지"))
                || raw.ends_with("까지");
            intent.modified = Some(if after {
                DateRange {
                    start: r.start,
                    end: None,
                }
            } else if before {
                DateRange {
                    start: None,
                    end: r.end,
                }
            } else {
                r
            });
            i += if after || (before && !raw.ends_with("까지")) {
                2
            } else {
                1
            };
            continue;
        }
        // Sizes.
        if let Some(v) = size_value(raw).or_else(|| size_value(w)) {
            let cmp = next.map(|n| n.replace(' ', ""));
            let mut s = intent.size.unwrap_or_default();
            let used = match cmp.as_deref() {
                Some(c) if AT_LEAST.contains(&c) => {
                    s.min = Some(v);
                    2
                }
                Some(c) if BELOW.contains(&c) => {
                    s.max = Some(v.saturating_add(1));
                    2
                }
                _ => {
                    s.min = Some(v);
                    1
                }
            };
            intent.size = Some(s);
            i += used;
            continue;
        }
        if (w == "큰" || w == "대용량") && next.is_some_and(|n| n == "파일" || n == "파일들")
        {
            intent.size = Some(SizeRange {
                min: Some(100 << 20),
                max: None,
            });
            i += 2;
            continue;
        }
        if w == "작은" && next.is_some_and(|n| n == "파일" || n == "파일들") {
            intent.size = Some(SizeRange {
                min: None,
                max: Some(1 << 20),
            });
            i += 2;
            continue;
        }
        // Order.
        let sort = match lower.as_str() {
            "최신순" | "최근순" | "최신" | "최근" | "새로운" | "요즘" | "요새" => {
                Some(SortKey::Newest)
            }
            "오래된순" | "오래된" | "옛날" => Some(SortKey::Oldest),
            "큰순" | "용량순" | "크기순" => Some(SortKey::Largest),
            _ => None,
        };
        if let Some(s) = sort {
            intent.sort = Some(s);
            i += 1;
            if next.is_some_and(|n| n == "순" || n == "순서" || n == "순으로") {
                i += 1;
            }
            continue;
        }
        // Kinds and extensions.
        if let Some(e) = ext_word(&lower) {
            let exts = vec![e.to_string()];
            look_for(&mut intent, &exts);
            kind_word = Some((i, exts));
            i += 1;
            continue;
        }
        if let Some((_, exts)) = kind_of(&lower) {
            let full: Vec<String> = exts.iter().map(|e| e.to_string()).collect();
            let left_out = |e: &String| intent.exclude_extensions.iter().any(|x| x == e);
            // The same kind named again ("메모 말고 메모") wins, as a later
            // word does. A broader kind does not put back an extension already
            // left out: "png말고 사진" looks for photos except png.
            if full.iter().all(left_out) {
                look_for(&mut intent, &full);
                kind_word = Some((i, full));
            } else {
                let kept: Vec<String> = full.into_iter().filter(|e| !left_out(e)).collect();
                for e in &kept {
                    push_unique(&mut intent.extensions, e);
                }
                kind_word = Some((i, kept));
            }
            i += 1;
            continue;
        }
        if FILLER.contains(&w) || FILLER.contains(&raw) {
            i += 1;
            continue;
        }
        intent.keywords.push(lower);
        semantic.push(raw);
        i += 1;
    }
    let mut sem = semantic.join(" ");
    for p in &intent.phrases {
        if !sem.is_empty() {
            sem.push(' ');
        }
        sem.push_str(p);
    }
    intent.semantic_text = sem;
    intent
}

/// Whether a word after "N일" makes it "that long ago": "전", "전에", "전쯤".
/// "쯤" (about) is read as the same day, week, month or year.
fn is_ago(w: &str) -> bool {
    matches!(w, "전" | "전에" | "전쯤" | "전쯤에")
}

/// The kind a word names, also as a "did" form: "녹음한", "녹음된" read as "녹음".
fn kind_of(word: &str) -> Option<&'static (&'static [&'static str], &'static [&'static str])> {
    let find = |w: &str| KIND_ALIASES.iter().find(|(names, _)| names.contains(&w));
    find(word).or_else(|| {
        ["한", "된", "했던", "됐던"]
            .into_iter()
            .find_map(|end| word.strip_suffix(end))
            .filter(|stem| stem.chars().count() >= 2)
            .and_then(find)
    })
}

/// `word` without a particle when what is left is a kind or an extension: "pdf는",
/// ".md를". [`strip_particle`] keeps the particle on a word ending in a Latin letter.
/// 이/가, 은/는, 을/를 and 과/와 count only when they fit the syllable before them,
/// so "사진가" (받침 ㄴ, so 이, not 가) is not "사진".
fn kind_without_particle(word: &str) -> Option<String> {
    let (stem, _) = matching_particle(word)?;
    (ext_word(stem).is_some() || kind_of(stem).is_some()).then(|| stem.to_string())
}

/// One particle at the end of `word`, when it is allowed there. The pair
/// 이/가, 은/는, 을/를, 과/와 follows the batchim: the first after a final
/// consonant, the second after none. A stem that does not end in a Hangul
/// syllable has no batchim to check ("pdf는", "zip이").
fn matching_particle(word: &str) -> Option<(&str, &str)> {
    PARTICLES.iter().find_map(|p| {
        let stem = word.strip_suffix(p)?;
        particle_fits(stem, p).then_some((stem, *p))
    })
}

/// See [`matching_particle`].
fn particle_fits(stem: &str, particle: &str) -> bool {
    let paired = match particle {
        "이" | "가" => Some(("이", "가")),
        "은" | "는" => Some(("은", "는")),
        "을" | "를" => Some(("을", "를")),
        "과" | "와" => Some(("과", "와")),
        _ => None,
    };
    let Some((with_batchim, without)) = paired else {
        return true;
    };
    match stem.chars().next_back().and_then(has_batchim) {
        Some(true) => particle == with_batchim,
        Some(false) => particle == without,
        None => true,
    }
}

/// Whether `c` is a Hangul syllable with a final consonant.
fn has_batchim(c: char) -> Option<bool> {
    let n = u32::from(c);
    if (0xAC00..=0xD7A3).contains(&n) {
        Some((n - 0xAC00) % 28 != 0)
    } else {
        None
    }
}

/// "pdf파일은" left as "pdf": particles that fit, then "파일", then "들".
fn peel_kind_tail(word: &str) -> String {
    let mut s = word.to_lowercase();
    while let Some(next) = peel_one(&s) {
        s = next;
    }
    s
}

fn peel_one(word: &str) -> Option<String> {
    if let Some((stem, _)) = matching_particle(word) {
        if !stem.is_empty() {
            return Some(stem.to_string());
        }
    }
    for tail in ["파일", "들"] {
        if let Some(stem) = word.strip_suffix(tail) {
            if !stem.is_empty() {
                return Some(stem.to_string());
            }
        }
    }
    None
}

/// An extension named by a kind ("jpg", "hwpx"), with no dot.
fn listed_extension(word: &str) -> bool {
    !word.is_empty()
        && word.len() <= 8
        && word.bytes().all(|b| b.is_ascii_alphanumeric())
        && KIND_ALIASES.iter().any(|(_, exts)| exts.contains(&word))
}

/// "png 말고", "엑셀 파일 말고" and "png는 말고" become the same words as
/// "png말고", "엑셀파일말고" and "png는말고". A word that is not a kind is left
/// as it is ("잊지 말고", "사진가 말고").
fn normalize_spaced_exclude(words: &mut Vec<String>) {
    let mut i = 0;
    while i < words.len() {
        if !EXCLUDE_AFTER.contains(&words[i].as_str()) {
            i += 1;
            continue;
        }
        let mut j = i;
        while j > 0 && is_spaced_kind_tail(&words[j - 1]) {
            j -= 1;
        }
        if j == 0 {
            i += 1;
            continue;
        }
        let Some(token) = kind_token_before_exclude(&words[j - 1]) else {
            i += 1;
            continue;
        };
        words.splice(j - 1..i, std::iter::once(token));
        i = j + 1;
    }
}

/// "파일", "들", "파일은": what [`peel_kind_tail`] takes off a glued word, when
/// it stands on its own between the kind and "말고".
fn is_spaced_kind_tail(word: &str) -> bool {
    matches!(peel_kind_tail(word).as_str(), "파일" | "들" | "파일들")
}

/// The kind or extension `word` names once a particle, "파일" and "들" are off,
/// written the way the rest of the reader expects. `None` when it names neither.
fn kind_token_before_exclude(word: &str) -> Option<String> {
    let peeled = peel_kind_tail(word);
    if peeled.is_empty() {
        return None;
    }
    if names_a_kind(&peeled) {
        return Some(peeled);
    }
    if listed_extension(&peeled) {
        return Some(format!(".{peeled}"));
    }
    // "문서들" is "문서": a filler, so nothing is left out.
    if peeled != word.to_lowercase() && FILLER.contains(&peeled.as_str()) {
        return Some(peeled);
    }
    None
}

/// "pdf말고", "pdf파일말고", "사진들은빼고", "jpg말고" as the kind and the
/// exclude word. "잊지말고" is none: what is left is not a kind.
fn split_glued_exclude(word: &str) -> Option<(String, &'static str)> {
    let (stem, suffix) = ATTACHED_EXCLUDE.iter().find_map(|x| {
        let stem = word.strip_suffix(x)?;
        (!stem.is_empty()).then_some((stem, *x))
    })?;
    let peeled = peel_kind_tail(stem);
    if peeled.is_empty() {
        return None;
    }
    if names_a_kind(&peeled) {
        return Some((peeled, suffix));
    }
    if listed_extension(&peeled) {
        return Some((format!(".{peeled}"), suffix));
    }
    // "문서들말고" is "문서 말고": 들 came off a filler, not a kind.
    if peeled != stem.to_lowercase() && FILLER.contains(&peeled.as_str()) {
        return Some((peeled, suffix));
    }
    None
}

/// Whether `word`, maybe with a particle, is a kind or an extension: "pdf는", "사진은".
fn names_a_kind(word: &str) -> bool {
    let lower = word.to_lowercase();
    ext_word(&lower).is_some()
        || kind_of(&lower).is_some()
        || kind_without_particle(&lower).is_some()
}

/// The extension in ".pdf" or "*.pdf", without the dot.
fn ext_word(word: &str) -> Option<&str> {
    let ext = word.strip_prefix("*.").or_else(|| word.strip_prefix('.'))?;
    (!ext.is_empty() && ext.len() <= 8 && ext.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then_some(ext)
}

/// Looks for `exts` too, and no longer leaves them out: a later word wins.
fn look_for(intent: &mut SearchIntent, exts: &[String]) {
    intent.exclude_extensions.retain(|e| !exts.contains(e));
    for e in exts {
        push_unique(&mut intent.extensions, e);
    }
}

fn push_unique(v: &mut Vec<String>, s: &str) {
    if !v.iter().any(|x| x == s) {
        v.push(s.to_string());
    }
}

/// "3일", "2주", "한달", "1년" before "전": the day, week, month or year that long ago.
fn ago(w: &str, today: Date) -> Option<DateRange> {
    if let Some(n) = match w {
        "열흘" => Some(10),
        "보름" => Some(15),
        _ => None,
    } {
        return Some(day(add_days(today, -n)));
    }
    let (n, unit) = korean_number(w)?;
    match unit {
        "일" => Some(day(add_days(today, -n))),
        "주" | "주일" => Some(week_of(add_days(today, -7 * n))),
        "달" | "개월" => {
            let d = add_months(today.first_of_month(), -n);
            month(i64::from(d.year()), i64::from(d.month()))
        }
        "년" | "해" => year(i64::from(today.year()) - n),
        _ => None,
    }
}

/// "7일", "2주", "3개월" as a span ending today (inclusive).
fn within(w: &str, today: Date) -> Option<DateRange> {
    let (n, unit) = korean_number(w)?;
    let tomorrow = add_days(today, 1);
    let start = match unit {
        "일" => add_days(tomorrow, -n),
        "주" | "주일" => add_days(tomorrow, -7 * n),
        "달" | "개월" => add_months(tomorrow, -n),
        "년" => add_months(tomorrow, -12 * n),
        _ => return None,
    };
    Some(DateRange::days(start, tomorrow))
}

/// Local date of a file time.
pub fn local_date(t: std::time::SystemTime) -> Option<Date> {
    let ts = jiff::Timestamp::try_from(t).ok()?;
    Some(ts.to_zoned(jiff::tz::TimeZone::system()).date())
}

/// Today in the local time zone.
pub fn today() -> Date {
    jiff::Zoned::now().date()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sunday 1 November 2026.
    fn today() -> Date {
        ymd(2026, 11, 1).unwrap()
    }
    fn d(y: i64, m: i64, dd: i64) -> Option<Date> {
        ymd(y, m, dd)
    }
    fn range(s: (i64, i64, i64), e: (i64, i64, i64)) -> Option<DateRange> {
        Some(DateRange {
            start: d(s.0, s.1, s.2),
            end: d(e.0, e.1, e.2),
        })
    }
    fn p(q: &str) -> SearchIntent {
        parse(q, today())
    }

    #[test]
    fn relative_days_weeks_months_and_years() {
        assert_eq!(p("오늘").modified, range((2026, 11, 1), (2026, 11, 2)));
        assert_eq!(
            p("어제 받은 견적서").modified,
            range((2026, 10, 31), (2026, 11, 1))
        );
        assert_eq!(p("그제").modified, range((2026, 10, 30), (2026, 10, 31)));
        // Weeks start on Monday: 1 Nov 2026 is a Sunday.
        assert_eq!(p("이번 주").modified, range((2026, 10, 26), (2026, 11, 2)));
        assert_eq!(
            p("지난주에 만든 보고서").modified,
            range((2026, 10, 19), (2026, 10, 26))
        );
        assert_eq!(
            p("지지난주").modified,
            range((2026, 10, 12), (2026, 10, 19))
        );
        assert_eq!(p("지난 달").modified, range((2026, 10, 1), (2026, 11, 1)));
        assert_eq!(p("이번달").modified, range((2026, 11, 1), (2026, 12, 1)));
        assert_eq!(p("올해").modified, range((2026, 1, 1), (2027, 1, 1)));
        assert_eq!(p("작년에").modified, range((2025, 1, 1), (2026, 1, 1)));
        assert_eq!(p("재작년").modified, range((2024, 1, 1), (2025, 1, 1)));
    }

    #[test]
    fn counted_and_named_periods() {
        assert_eq!(p("3일 전").modified, range((2026, 10, 29), (2026, 10, 30)));
        assert_eq!(p("3일전").modified, range((2026, 10, 29), (2026, 10, 30)));
        // "쯤" (about) reads as the same day.
        assert_eq!(
            p("5일 전쯤").modified,
            range((2026, 10, 27), (2026, 10, 28))
        );
        assert_eq!(p("5일전쯤").modified, range((2026, 10, 27), (2026, 10, 28)));
        assert_eq!(
            p("5 일 전쯤에").modified,
            range((2026, 10, 27), (2026, 10, 28))
        );
        assert_eq!(p("쯤").modified, None);
        assert_eq!(p("2주 전").modified, range((2026, 10, 12), (2026, 10, 19)));
        assert_eq!(p("한달 전").modified, range((2026, 10, 1), (2026, 11, 1)));
        assert_eq!(p("1년 전").modified, range((2025, 1, 1), (2026, 1, 1)));
        assert_eq!(p("최근 7일").modified, range((2026, 10, 26), (2026, 11, 2)));
        assert_eq!(p("3개월 이내").modified, range((2026, 8, 2), (2026, 11, 2)));
        assert_eq!(p("2025년").modified, range((2025, 1, 1), (2026, 1, 1)));
        assert_eq!(p("2025년 3월").modified, range((2025, 3, 1), (2025, 4, 1)));
        assert_eq!(
            p("2025년 2분기").modified,
            range((2025, 4, 1), (2025, 7, 1))
        );
        assert_eq!(
            p("2025년 하반기").modified,
            range((2025, 7, 1), (2026, 1, 1))
        );
        assert_eq!(p("상반기").modified, range((2026, 1, 1), (2026, 7, 1)));
        assert_eq!(p("3분기").modified, range((2026, 7, 1), (2026, 10, 1)));
        // A month after this one means last year's.
        assert_eq!(p("3월").modified, range((2026, 3, 1), (2026, 4, 1)));
        assert_eq!(p("12월에").modified, range((2025, 12, 1), (2026, 1, 1)));
        assert_eq!(p("10월 5일").modified, range((2026, 10, 5), (2026, 10, 6)));
        assert_eq!(
            p("12월25일").modified,
            range((2025, 12, 25), (2025, 12, 26))
        );
        assert_eq!(p("2026-03-04").modified, range((2026, 3, 4), (2026, 3, 5)));
        assert_eq!(p("2026.3.4").modified, range((2026, 3, 4), (2026, 3, 5)));
        assert_eq!(p("2026-02").modified, range((2026, 2, 1), (2026, 3, 1)));
        assert_eq!(p("가을").modified, range((2026, 9, 1), (2026, 12, 1)));
        assert_eq!(p("겨울").modified, range((2025, 12, 1), (2026, 3, 1)));
        assert_eq!(p("2월 30일").modified, None);
        assert_eq!(p("2026년 2월 30일").modified, None);
        assert_eq!(p("2026년 2월 30일 보고서").keywords, ["보고서"]);
        assert_eq!(
            p("2026년 2월 3일에 받은 파일").modified,
            range((2026, 2, 3), (2026, 2, 4))
        );
        assert_eq!(p("13월").modified, None);
    }

    #[test]
    fn open_ended_dates() {
        assert_eq!(
            p("2025년 이후").modified,
            Some(DateRange {
                start: d(2025, 1, 1),
                end: None
            })
        );
        assert_eq!(
            p("3월부터").modified,
            Some(DateRange {
                start: d(2026, 3, 1),
                end: None
            })
        );
        assert_eq!(
            p("작년까지 회의록").modified,
            Some(DateRange {
                start: None,
                end: d(2026, 1, 1)
            })
        );
        let i = p("2025년 이전 회의록");
        assert_eq!(
            i.modified,
            Some(DateRange {
                start: None,
                end: d(2026, 1, 1)
            })
        );
        assert_eq!(i.keywords, ["회의록"]);
    }

    #[test]
    fn kinds_sizes_and_order() {
        // The one the extract benchmark's rules missed.
        let i = p("5일 전쯤 녹음한 파일");
        assert_eq!(i.modified, range((2026, 10, 27), (2026, 10, 28)));
        assert_eq!(i.extensions, p("녹음").extensions);
        assert!(!i.extensions.is_empty());
        assert!(i.keywords.is_empty(), "{i:?}");
        assert_eq!(p("녹음된 회의").extensions, p("녹음").extensions);
        assert!(p("기록한 내용").extensions.is_empty());
        let i = p("지난달 엑셀 파일 10MB 이상 큰순");
        assert_eq!(i.extensions, ["xlsx", "xls", "csv"]);
        assert_eq!(
            i.size,
            Some(SizeRange {
                min: Some(10 << 20),
                max: None
            })
        );
        assert_eq!(i.sort, Some(SortKey::Largest));
        assert!(i.keywords.is_empty(), "{i:?}");
        assert_eq!(
            p("1.5기가 넘는 동영상").size,
            Some(SizeRange {
                min: Some(1610612736),
                max: None
            })
        );
        assert_eq!(
            p("500kb 이하").size,
            Some(SizeRange {
                min: None,
                max: Some(512001)
            })
        );
        assert_eq!(
            p("작은 파일").size,
            Some(SizeRange {
                min: None,
                max: Some(1 << 20)
            })
        );
        assert_eq!(p("*.PDF 계약").extensions, ["pdf"]);
        assert_eq!(p(".md").extensions, ["md"]);
        assert_eq!(p("한글 문서").extensions, ["hwp", "hwpx"]);
        assert_eq!(p("최신순 회의록").sort, Some(SortKey::Newest));
        assert_eq!(p("오래된 순서").sort, Some(SortKey::Oldest));
        for (q, sort) in [
            ("가장 큰 파일", SortKey::Largest),
            ("제일 오래된 문서", SortKey::Oldest),
            ("용량 큰 순서로 보여 줘", SortKey::Largest),
            ("큰 순서로", SortKey::Largest),
            ("요즘 고친 것부터 보여 줘", SortKey::Newest),
        ] {
            let i = p(q);
            assert_eq!(i.sort, Some(sort), "{q}");
            assert!(i.size.is_none() && i.keywords.is_empty(), "{q}: {i:?}");
        }
    }

    #[test]
    fn what_was_done_is_not_a_word_to_find() {
        for q in [
            "오늘 수정한 파일",
            "어제 만든 파일",
            "지난주에 고친 파일",
            "엊그제 저장한 파일",
        ] {
            let i = p(q);
            assert!(
                i.keywords.is_empty() && i.semantic_text.is_empty(),
                "{q}: {i:?}"
            );
            assert!(i.modified.is_some(), "{q}");
        }
        let i = p("최근 7일 동안 바뀐 파일");
        assert_eq!(i.modified, range((2026, 10, 26), (2026, 11, 2)));
        assert!(i.keywords.is_empty(), "{i:?}");
    }

    #[test]
    fn spelled_out_spans_ago() {
        assert_eq!(
            p("두 달 전 파일").modified,
            range((2026, 9, 1), (2026, 10, 1))
        );
        assert_eq!(p("3 일 전").modified, range((2026, 10, 29), (2026, 10, 30)));
        assert_eq!(
            p("보름 전 파일").modified,
            range((2026, 10, 17), (2026, 10, 18))
        );
        assert_eq!(p("열흘 전").modified, range((2026, 10, 22), (2026, 10, 23)));
        // A number word that is not a span stays a word.
        assert_eq!(p("두 사람 전 대화").modified, None);
        // Only a whole number word starts a span: joined, these would read as one.
        assert_eq!(p("2주 일 전").modified, None);
        assert_eq!(p("다 섯달 전").modified, None);
    }

    #[test]
    fn words_lose_particles_and_fillers() {
        let i = p("계약서를 찾아줘");
        assert_eq!(i.keywords, ["계약서"]);
        let i = p("서울에서 열린 회의의 회의록 좀 보여줘");
        assert_eq!(i.keywords, ["서울", "열린", "회의", "회의록"]);
        assert_eq!(i.semantic_text, "서울에서 열린 회의의 회의록");
        // One-character stems and Latin words keep their endings.
        assert_eq!(p("눈을").keywords, ["눈을"]);
        assert_eq!(p("Budget").keywords, ["budget"]);
        assert_eq!(strip_particle("데이터로"), "데이터");
        assert_eq!(strip_particle("보고서에서는"), "보고서");
    }

    #[test]
    fn phrases_and_exclusions() {
        let i = p("\"분기 실적\" 보고서 -초안 임시 빼고");
        assert_eq!(i.phrases, ["분기 실적"]);
        assert_eq!(i.keywords, ["보고서"]);
        assert_eq!(i.exclude, ["초안", "임시"]);
        assert_eq!(i.semantic_text, "보고서 분기 실적");
        // An unclosed quote keeps its words.
        assert_eq!(p("\"예산 계획").keywords, ["예산", "계획"]);
        // A negative number is not an exclusion.
        assert_eq!(p("-5").exclude, Vec::<String>::new());
    }

    /// A kind word right before "말고" is the kind left out, not one to look for
    /// (Elektro, PR #33 question 3); a kind named elsewhere stays.
    #[test]
    fn a_kind_word_before_malgo_is_left_out() {
        let i = p("보고서 메모 말고");
        assert_eq!(i.keywords, ["보고서"]);
        assert!(i.exclude.is_empty(), "{:?}", i.exclude);
        assert_eq!(i.exclude_extensions, ["txt", "md"]);
        assert!(i.extensions.is_empty(), "{:?}", i.extensions);
        let i = p("엑셀 보고서 메모 빼고");
        assert_eq!(i.exclude_extensions, ["txt", "md"]);
        assert_eq!(i.extensions, p("엑셀").extensions);
        // The later phrase wins: ".md" was named, then left out with the rest of 메모.
        let i = p(".md 보고서 메모 말고");
        assert!(i.extensions.is_empty(), "{:?}", i.extensions);
        assert_eq!(i.exclude_extensions, ["txt", "md"]);
        let i = p("pdf 보고서 pdf 말고");
        assert!(i.extensions.is_empty(), "{:?}", i.extensions);
        assert_eq!(i.exclude_extensions, ["pdf"]);
        // Not right before it: the keyword before is left out, as before.
        let i = p("메모 보고서 말고");
        assert_eq!(i.exclude, ["보고서"]);
        assert!(!i.extensions.is_empty());
        assert!(i.exclude_extensions.is_empty());
    }

    /// "pdf 말고" leaves PDFs out, not files with "pdf" in them (히나타, PR #34).
    #[test]
    fn a_kind_left_out_is_an_extension_left_out() {
        let i = p("보고서 pdf 말고");
        assert_eq!(
            (i.keywords, i.exclude),
            (vec!["보고서".to_string()], vec![])
        );
        assert_eq!(i.exclude_extensions, ["pdf"]);
        assert!(i.extensions.is_empty());
        let i = p("엑셀 말고 보고서");
        assert_eq!(i.exclude_extensions, ["xlsx", "xls", "csv"]);
        assert_eq!(i.keywords, ["보고서"]);
        let i = p("보고서 .hwpx 말고");
        assert_eq!(
            (i.keywords, i.exclude_extensions),
            (vec!["보고서".to_string()], vec!["hwpx".to_string()])
        );
        // Only filters: every file but those.
        assert!(p("pdf 말고").has_filters());
        // Named again later: looked for, no longer left out.
        let i = p("보고서 메모 말고 메모");
        assert_eq!(i.extensions, ["txt", "md"]);
        assert!(i.exclude_extensions.is_empty());
    }

    /// "pdf말고" and "pdf는 빼고" leave PDFs out too (히나타, PR #35).
    #[test]
    fn malgo_written_on_and_after_a_particle_leaves_the_kind_out() {
        for q in [
            "보고서 pdf말고",
            "보고서 pdf 말고",
            "보고서 pdf는 빼고",
            "보고서 pdf는빼고",
            "보고서 pdf를 제외하고",
            "보고서 PDF말고",
            "보고서 .pdf는 말고",
            "보고서 .pdf말고",
        ] {
            let i = p(q);
            assert_eq!(i.exclude_extensions, ["pdf"], "{q}");
            assert_eq!(i.keywords, ["보고서"], "{q}");
            assert!(i.exclude.is_empty() && i.extensions.is_empty(), "{q}");
        }
        let i = p("엑셀말고 보고서");
        assert_eq!(i.exclude_extensions, ["xlsx", "xls", "csv"]);
        let i = p("사진은빼고 보고서");
        assert_eq!(i.exclude_extensions, p("사진 말고").exclude_extensions);
        assert!(!i.exclude_extensions.is_empty() && i.exclude.is_empty());
        // Not a kind before it: one word, nothing left out (히나타, PR #36).
        for q in ["잊지말고", "가지말고", "살빼고", "회의록말고"] {
            let i = p(q);
            assert_eq!(i.keywords, [q], "{q}");
            assert!(
                i.exclude.is_empty() && i.exclude_extensions.is_empty(),
                "{q}"
            );
        }
        let i = p("면제외하고");
        assert_eq!(
            (i.keywords, i.exclude),
            (vec!["면제외".to_string()], vec![])
        );
        let i = p("살빼고 운동");
        assert_eq!(
            (i.keywords, i.exclude),
            (vec!["살빼고".to_string(), "운동".to_string()], vec![])
        );
        // "제외" on its own only: "면제외" stays a word.
        assert_eq!(p("면제외").keywords, ["면제외"]);
        // Alone, still nothing to leave out; a kind with a particle is still a kind.
        assert!(p("말고").exclude_extensions.is_empty());
        assert_eq!(p("pdf는").extensions, ["pdf"]);
        // A word that only ends like a particle stays itself.
        assert_eq!(p("report는").keywords, ["report는"]);
        // Nothing after the dot is no extension.
        let i = p("보고서 .는 말고");
        assert!(i.extensions.is_empty() && i.exclude_extensions.is_empty());
    }

    /// 이/가, 은/는, 을/를, 과/와 only when they fit the syllable's batchim.
    /// "사진" ends in ㄴ, so "가" is not the particle and "사진가말고" does not
    /// leave images out (히나타, PR #36).
    #[test]
    fn a_particle_counts_only_when_it_fits_the_batchim() {
        let i = p("사진가말고 화가");
        assert!(
            i.exclude_extensions.is_empty() && i.extensions.is_empty(),
            "{i:?}"
        );
        assert_eq!(i.keywords, ["사진가말고", "화가"]);
        assert!(p("사진가").extensions.is_empty(), "사진가 is not 사진");
        assert!(p("사진가 인터뷰").extensions.is_empty());
        // The particle that does fit still leaves the kind out.
        let images = p("사진 말고").exclude_extensions;
        let i = p("사진은말고 화가");
        assert_eq!(i.exclude_extensions, images);
        assert!(i.extensions.is_empty());
        assert_eq!(i.keywords, ["화가"]);
        assert_eq!(p("영상이").extensions, p("영상").extensions);
        assert_eq!(p("음악과").extensions, p("음악").extensions);
        // No batchim on the last syllable: 는/를/와, not 은/을/과.
        assert_eq!(p("비디오는").extensions, p("비디오").extensions);
        assert!(p("비디오은").extensions.is_empty(), "은 needs a batchim");
        assert!(p("음악와").extensions.is_empty(), "와 needs no batchim");
        // Not a Hangul syllable: both forms stay, as before.
        assert_eq!(p("pdf는").extensions, ["pdf"]);
        assert_eq!(p("zip이").extensions, p("zip").extensions);
        assert_eq!(p("word를").extensions, p("word").extensions);
        assert_eq!(p("hwp와 pdf").extensions, p("hwp pdf").extensions);
    }

    /// "pdf파일말고", "사진들말고", "jpg말고": 파일, 들 and a particle come off
    /// before the kind is checked. A bare extension counts too (히나타, PR #36).
    #[test]
    fn file_plural_and_a_bare_extension_glued_to_malgo_leave_the_kind_out() {
        for q in [
            "보고서 pdf파일말고",
            "보고서 pdf파일은말고",
            "보고서 PDF파일말고",
        ] {
            let i = p(q);
            assert_eq!(i.exclude_extensions, ["pdf"], "{q}: {i:?}");
            assert_eq!(i.keywords, ["보고서"], "{q}");
            assert!(
                i.extensions.is_empty() && i.exclude.is_empty(),
                "{q}: {i:?}"
            );
        }
        let images = p("사진 말고").exclude_extensions;
        for q in ["사진파일말고", "사진들말고", "사진들은빼고"] {
            let i = p(q);
            assert_eq!(i.exclude_extensions, images, "{q}: {i:?}");
            assert!(
                i.keywords.is_empty() && i.extensions.is_empty() && i.exclude.is_empty(),
                "{q}: {i:?}"
            );
        }
        let i = p("엑셀파일은빼고 보고서");
        assert_eq!(i.exclude_extensions, ["xlsx", "xls", "csv"]);
        assert_eq!(i.keywords, ["보고서"]);
        assert!(i.extensions.is_empty() && i.exclude.is_empty());
        let i = p("jpg말고");
        assert_eq!(i.exclude_extensions, ["jpg"]);
        assert!(i.extensions.is_empty() && i.keywords.is_empty() && i.exclude.is_empty());
        let i = p("png말고 보고서");
        assert_eq!(
            (i.exclude_extensions, i.keywords),
            (vec!["png".into()], vec!["보고서".into()])
        );
        // "png말고 사진" keeps png out of the photos it looks for (히나타, PR #36).
        let i = p("png말고 사진");
        assert_eq!(i.exclude_extensions, ["png"]);
        assert_eq!(i.extensions, ["jpg", "jpeg", "heic", "webp", "gif"]);
        assert!(i.keywords.is_empty() && i.exclude.is_empty(), "{i:?}");
        // A later extension on its own still wins. Naming the kind again does too.
        let i = p("사진 말고 .png");
        assert_eq!(i.extensions, ["png"]);
        assert!(!i.exclude_extensions.iter().any(|e| e == "png"));
        let i = p("메모 말고 메모");
        assert_eq!(i.extensions, ["txt", "md"]);
        assert!(i.exclude_extensions.is_empty());
        let i = p("hwpx말고");
        assert_eq!(i.exclude_extensions, ["hwpx"]);
        // A space, "파일", or a particle is the same as writing it on the word
        // (히나타, PR #38). The particle is not what is left out.
        let photos_without_png = ["jpg", "jpeg", "heic", "webp", "gif"];
        for q in [
            "png 말고 사진",
            "PNG 말고 사진",
            "png 파일 말고 사진",
            "png는 말고 사진",
            "png파일은 말고 사진",
        ] {
            let i = p(q);
            assert_eq!(i.exclude_extensions, ["png"], "{q}: {i:?}");
            assert_eq!(i.extensions, photos_without_png, "{q}: {i:?}");
            assert!(i.keywords.is_empty() && i.exclude.is_empty(), "{q}: {i:?}");
        }
        let i = p("png는 말고");
        assert_eq!(i.exclude_extensions, ["png"]);
        assert!(
            i.extensions.is_empty() && i.keywords.is_empty() && i.exclude.is_empty(),
            "{i:?}"
        );
        let i = p("엑셀 파일 말고 보고서");
        assert_eq!(i.exclude_extensions, ["xlsx", "xls", "csv"]);
        assert_eq!(i.keywords, ["보고서"]);
        assert!(i.extensions.is_empty() && i.exclude.is_empty(), "{i:?}");
        let i = p("pdf 파일 말고 보고서");
        assert_eq!(i.exclude_extensions, ["pdf"]);
        assert_eq!(i.keywords, ["보고서"]);
        assert!(i.extensions.is_empty(), "{i:?}");
        let i = p("사진 파일 말고 보고서");
        assert_eq!(i.exclude_extensions, p("사진 말고").exclude_extensions);
        assert_eq!(i.keywords, ["보고서"]);
        assert!(i.extensions.is_empty() && i.exclude.is_empty(), "{i:?}");
        let i = p("엑셀파일 말고");
        assert_eq!(i.exclude_extensions, ["xlsx", "xls", "csv"]);
        assert!(i.extensions.is_empty() && i.keywords.is_empty() && i.exclude.is_empty());
        // A particle that does not fit, and a word that is not a kind, stay words.
        let i = p("사진가 말고 화가");
        assert_eq!(i.keywords, ["화가"]);
        assert_eq!(i.exclude, ["사진가"]);
        assert!(i.exclude_extensions.is_empty() && i.extensions.is_empty());
        let i = p("엑셀는 말고");
        assert_eq!(i.exclude, ["엑셀는"]);
        assert!(i.exclude_extensions.is_empty() && i.extensions.is_empty());
        // 문서 is not a kind. "문서들말고" is "문서 말고": nothing left out, and
        // the glued word is not what is searched for.
        let i = p("문서들말고 보고서");
        assert!(
            i.exclude_extensions.is_empty() && i.exclude.is_empty(),
            "{i:?}"
        );
        assert_eq!(i.keywords, ["보고서"]);
        assert_eq!(p("문서들말고").keywords, Vec::<String>::new());
        // Still one word when what is left is not a kind.
        assert_eq!(p("잊지말고").keywords, ["잊지말고"]);
        assert_eq!(p("회의록말고").keywords, ["회의록말고"]);
        assert_eq!(p("회의록은말고").keywords, ["회의록은말고"]);
    }

    /// "자료들 말고" and "자료는 말고" are the filler "자료", not a word left
    /// out. "문서들" is itself a filler, so it does not reach this branch; a
    /// spaced filler that is not a kind does (히나타, PR #38).
    #[test]
    fn a_spaced_filler_before_malgo_is_not_excluded() {
        for q in ["자료들 말고 보고서", "자료는 말고 보고서"] {
            let i = p(q);
            assert_eq!(i.keywords, ["보고서"], "{q}: {i:?}");
            assert!(
                i.exclude.is_empty() && i.exclude_extensions.is_empty() && i.extensions.is_empty(),
                "{q}: {i:?}"
            );
        }
    }

    #[test]
    fn ranges_contain_their_ends_correctly() {
        let r = DateRange {
            start: d(2026, 10, 1),
            end: d(2026, 11, 1),
        };
        assert!(r.contains(d(2026, 10, 1).unwrap()));
        assert!(r.contains(d(2026, 10, 31).unwrap()));
        assert!(!r.contains(d(2026, 11, 1).unwrap()));
        assert!(!r.contains(d(2026, 9, 30).unwrap()));
        let s = SizeRange {
            min: Some(10),
            max: Some(20),
        };
        assert!(s.contains(10) && s.contains(19) && !s.contains(20) && !s.contains(9));
        let open = DateRange {
            start: None,
            end: None,
        };
        assert!(open.contains(d(1990, 1, 1).unwrap()));
    }

    #[test]
    fn local_dates_of_file_times() {
        let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_790_000_000);
        let got = local_date(t).unwrap();
        // 2026-09-21 in every zone from UTC-12 to UTC+14.
        assert!(
            got >= d(2026, 9, 21).unwrap() && got <= d(2026, 9, 22).unwrap(),
            "{got}"
        );
    }
}
