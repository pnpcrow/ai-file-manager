//! The conditions of a search reading as chips under the search box: what each says,
//! and removing or changing one by hand. A changed condition is the user's, so it is
//! no longer marked as filled by the question reader.

use jiff::civil::Date;

use super::intent::Filled;
use super::query::{parse, DateRange, SearchIntent, SizeRange, SortKey, KIND_ALIASES};

/// One condition of a reading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    Date,
    Size,
    Kind,
    Sort,
    /// The n-th word left out.
    Exclude(usize),
    /// The extensions left out.
    ExcludeKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chip {
    pub field: Field,
    /// Filled by the question reader, not the rules or the user.
    pub by_model: bool,
}

/// The chips of a reading, in the order date, size, kind, order, left-out kinds and
/// words.
pub fn chips(intent: &SearchIntent, by: Filled) -> Vec<Chip> {
    let mut out = Vec::new();
    let mut add = |field, on: bool, by_model: bool| {
        if on {
            out.push(Chip { field, by_model });
        }
    };
    add(Field::Date, intent.modified.is_some(), by.date);
    add(Field::Size, intent.size.is_some(), false);
    add(Field::Kind, !intent.extensions.is_empty(), by.kind);
    add(Field::Sort, intent.sort.is_some(), by.sort);
    add(
        Field::ExcludeKind,
        !intent.exclude_extensions.is_empty(),
        false,
    );
    for i in 0..intent.exclude.len() {
        add(Field::Exclude(i), true, i < by.exclude_words);
    }
    out
}

/// Dates the date chip offers; each is read by the rules, so it means the same as typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatePreset {
    Today,
    Last7Days,
    ThisMonth,
    LastMonth,
    ThisYear,
    LastYear,
}

impl DatePreset {
    pub const ALL: [DatePreset; 6] = [
        DatePreset::Today,
        DatePreset::Last7Days,
        DatePreset::ThisMonth,
        DatePreset::LastMonth,
        DatePreset::ThisYear,
        DatePreset::LastYear,
    ];

    fn words(self) -> &'static str {
        match self {
            DatePreset::Today => "오늘",
            DatePreset::Last7Days => "최근 7일",
            DatePreset::ThisMonth => "이번달",
            DatePreset::LastMonth => "지난달",
            DatePreset::ThisYear => "올해",
            DatePreset::LastYear => "작년",
        }
    }

    pub fn range(self, today: Date) -> Option<DateRange> {
        parse(self.words(), today).modified
    }
}

const MB: u64 = 1 << 20;
const GB: u64 = 1 << 30;
/// Sizes the size chip offers.
pub const SIZE_PRESETS: [SizeRange; 5] = [
    SizeRange {
        min: None,
        max: Some(MB),
    },
    SizeRange {
        min: Some(MB),
        max: Some(10 * MB),
    },
    SizeRange {
        min: Some(10 * MB),
        max: Some(100 * MB),
    },
    SizeRange {
        min: Some(100 * MB),
        max: Some(GB),
    },
    SizeRange {
        min: Some(GB),
        max: None,
    },
];

/// A change made by hand.
#[derive(Debug, Clone, PartialEq)]
pub enum Edit {
    Remove(Field),
    Date(DatePreset),
    Size(SizeRange),
    /// An index into [`KIND_ALIASES`].
    Kind(usize),
    Sort(SortKey),
    /// Leave out one more word.
    Exclude(String),
}

/// `intent` and its marks after `edit`. A word the reader left out that is put back
/// is looked for again.
pub fn apply(intent: &mut SearchIntent, by: &mut Filled, edit: Edit, today: Date) {
    match edit {
        Edit::Remove(Field::Date) => {
            intent.modified = None;
            by.date = false;
        }
        Edit::Remove(Field::Size) => intent.size = None,
        Edit::Remove(Field::Kind) => {
            intent.extensions.clear();
            by.kind = false;
        }
        Edit::Remove(Field::Sort) => {
            intent.sort = None;
            by.sort = false;
        }
        Edit::Remove(Field::ExcludeKind) => {
            // "−png" under a photo search put png out of the photos. Taking the
            // chip off puts it back. "−.pdf" with nothing being looked for only
            // stops leaving pdf out: it does not start a search for pdf.
            let excluded = std::mem::take(&mut intent.exclude_extensions);
            if !intent.extensions.is_empty() {
                for (_, exts) in KIND_ALIASES {
                    let same_kind = intent.extensions.iter().any(|e| exts.contains(&e.as_str()));
                    if !same_kind {
                        continue;
                    }
                    for e in *exts {
                        if excluded.iter().any(|x| x == e)
                            && !intent.extensions.iter().any(|x| x == e)
                        {
                            intent.extensions.push((*e).to_string());
                        }
                    }
                }
            }
        }
        Edit::Remove(Field::Exclude(i)) => {
            if i < intent.exclude.len() {
                let w = intent.exclude.remove(i);
                if i < by.exclude_words {
                    by.exclude_words -= 1;
                    if !intent.keywords.contains(&w) {
                        intent.keywords.push(w);
                    }
                }
            }
            by.exclude = by.exclude_words > 0;
        }
        Edit::Date(p) => {
            intent.modified = p.range(today);
            by.date = false;
        }
        Edit::Size(r) => intent.size = Some(r),
        Edit::Kind(i) => {
            if let Some((_, exts)) = KIND_ALIASES.get(i) {
                intent.extensions = exts.iter().map(|e| e.to_string()).collect();
                intent
                    .exclude_extensions
                    .retain(|e| !exts.contains(&e.as_str()));
                by.kind = false;
            }
        }
        Edit::Sort(s) => {
            intent.sort = Some(s);
            by.sort = false;
        }
        Edit::Exclude(w) => {
            let w = w.trim().to_lowercase();
            if !w.is_empty() && !intent.exclude.contains(&w) {
                intent.keywords.retain(|k| *k != w);
                intent.exclude.push(w);
            }
        }
    }
}

/// "2026-10-27", "2026-10-01 – 2026-10-31", "2026-10-01 –" or "– 2026-10-31".
pub fn date_text(r: &DateRange) -> String {
    let last = r.end.and_then(|e| e.yesterday().ok());
    match (r.start, last) {
        (Some(s), Some(l)) if s == l => s.to_string(),
        (Some(s), Some(l)) => format!("{s} – {l}"),
        (Some(s), None) => format!("{s} –"),
        (None, Some(l)) => format!("– {l}"),
        (None, None) => "–".into(),
    }
}

fn bytes(n: u64) -> String {
    if n >= GB && n.is_multiple_of(GB) {
        format!("{} GB", n / GB)
    } else if n >= GB {
        format!("{:.1} GB", n as f64 / GB as f64)
    } else if n >= MB && n.is_multiple_of(MB) {
        format!("{} MB", n / MB)
    } else if n >= MB {
        format!("{:.1} MB", n as f64 / MB as f64)
    } else {
        format!("{} KB", n.div_ceil(1024))
    }
}

/// "≥ 10 MB", "< 1 MB", "1 MB – 10 MB".
pub fn size_text(r: &SizeRange) -> String {
    match (r.min, r.max) {
        (Some(a), Some(b)) => format!("{} – {}", bytes(a), bytes(b)),
        (Some(a), None) => format!("≥ {}", bytes(a)),
        (None, Some(b)) => format!("< {}", bytes(b)),
        (None, None) => "–".into(),
    }
}

/// The extensions, ".xlsx .xls .csv": the same in every language.
pub fn kind_text(exts: &[String]) -> String {
    exts.iter()
        .map(|e| format!(".{e}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn today() -> Date {
        jiff::civil::date(2026, 11, 1)
    }

    fn day(m: i8, d: i8) -> Option<Date> {
        Some(jiff::civil::date(2026, m, d))
    }

    #[test]
    fn every_condition_is_a_chip_marked_by_who_filled_it() {
        let mut i = parse("지난주 엑셀 10MB 이상 큰순 -초안 -견적", today());
        assert!(chips(&i, Filled::default()).iter().all(|c| !c.by_model));
        let by = Filled {
            date: true,
            exclude: true,
            exclude_words: 2,
            ..Filled::default()
        };
        let got = chips(&i, by);
        let fields: Vec<_> = got.iter().map(|c| (c.field, c.by_model)).collect();
        assert_eq!(
            fields,
            [
                (Field::Date, true),
                (Field::Size, false),
                (Field::Kind, false),
                (Field::Sort, false),
                (Field::Exclude(0), true),
                (Field::Exclude(1), true),
            ]
        );
        i = SearchIntent::default();
        assert!(chips(&i, by).is_empty());
    }

    #[test]
    fn removing_a_chip_clears_its_condition_and_mark() {
        let mut i = parse("지난주 엑셀 10MB 이상 큰순", today());
        let mut by = Filled {
            date: true,
            kind: true,
            sort: true,
            exclude: false,
            exclude_words: 0,
        };
        for f in [Field::Date, Field::Size, Field::Kind, Field::Sort] {
            apply(&mut i, &mut by, Edit::Remove(f), today());
        }
        assert_eq!(i.modified, None);
        assert_eq!(i.size, None);
        assert!(i.extensions.is_empty());
        assert_eq!(i.sort, None);
        assert!(!by.any());
        assert!(chips(&i, by).is_empty());
    }

    #[test]
    fn a_word_the_reader_left_out_is_looked_for_again_when_put_back() {
        let mut i = parse("초안 보고서", today());
        // As merge() leaves it after the reader left "초안" out.
        i.keywords.retain(|k| k != "초안");
        i.exclude = vec!["초안".into()];
        let mut by = Filled {
            exclude: true,
            exclude_words: 1,
            ..Filled::default()
        };
        apply(&mut i, &mut by, Edit::Remove(Field::Exclude(0)), today());
        assert!(i.exclude.is_empty() && !by.exclude);
        assert!(i.keywords.contains(&"초안".to_string()), "{i:?}");
        // A word the user or the rules left out is just no longer left out.
        let mut i = parse("보고서 -초안", today());
        let mut by = Filled::default();
        apply(&mut i, &mut by, Edit::Remove(Field::Exclude(0)), today());
        assert!(i.exclude.is_empty());
        assert!(!i.keywords.contains(&"초안".to_string()));
        // Out of range: nothing happens.
        apply(&mut i, &mut by, Edit::Remove(Field::Exclude(3)), today());
        assert!(i.exclude.is_empty());
    }

    #[test]
    fn a_kind_left_out_is_a_chip_the_user_can_change() {
        let mut i = parse("보고서 pdf 말고", today());
        let mut by = Filled::default();
        let fields: Vec<_> = chips(&i, by).iter().map(|c| c.field).collect();
        assert_eq!(fields, [Field::ExcludeKind]);
        assert_eq!(kind_text(&i.exclude_extensions), ".pdf");
        // Picking that kind looks for it, and no longer leaves it out.
        let pdf = KIND_ALIASES.iter().position(|(n, _)| n.contains(&"pdf"));
        apply(&mut i, &mut by, Edit::Kind(pdf.unwrap()), today());
        assert_eq!(i.extensions, ["pdf"]);
        assert!(i.exclude_extensions.is_empty());
        let mut i = parse("보고서 pdf 말고", today());
        apply(&mut i, &mut by, Edit::Remove(Field::ExcludeKind), today());
        assert!(i.exclude_extensions.is_empty());
        assert!(
            i.extensions.is_empty(),
            "−.pdf does not start a search for pdf"
        );
        assert!(chips(&i, by).is_empty());
    }

    /// "png말고 사진" shows photos and −png. Removing −png looks for png again.
    /// Removing −.pdf when no kind is looked for still looks for nothing
    /// (히나타, PR #38).
    #[test]
    fn removing_png_from_the_left_out_kinds_puts_it_back() {
        let mut i = parse("png말고 사진", today());
        let mut by = Filled::default();
        assert_eq!(i.exclude_extensions, ["png"]);
        assert!(!i.extensions.iter().any(|e| e == "png"));
        apply(&mut i, &mut by, Edit::Remove(Field::ExcludeKind), today());
        assert!(i.exclude_extensions.is_empty());
        let mut got = i.extensions.clone();
        got.sort();
        assert_eq!(got, ["gif", "heic", "jpeg", "jpg", "png", "webp"]);
        let mut i = parse("보고서 pdf 말고", today());
        apply(&mut i, &mut by, Edit::Remove(Field::ExcludeKind), today());
        assert!(i.extensions.is_empty() && i.exclude_extensions.is_empty());
    }

    #[test]
    fn a_changed_condition_is_the_users() {
        let mut i = SearchIntent::default();
        let mut by = Filled {
            date: true,
            kind: true,
            sort: true,
            exclude: true,
            exclude_words: 1,
        };
        i.exclude = vec!["초안".into()];
        apply(&mut i, &mut by, Edit::Date(DatePreset::LastMonth), today());
        assert_eq!(
            i.modified,
            Some(DateRange {
                start: day(10, 1),
                end: day(11, 1)
            })
        );
        apply(&mut i, &mut by, Edit::Kind(0), today());
        assert_eq!(i.extensions, KIND_ALIASES[0].1.to_vec());
        apply(&mut i, &mut by, Edit::Sort(SortKey::Oldest), today());
        assert_eq!(i.sort, Some(SortKey::Oldest));
        assert_eq!(
            by,
            Filled {
                exclude: true,
                exclude_words: 1,
                ..Filled::default()
            }
        );
        apply(&mut i, &mut by, Edit::Size(SIZE_PRESETS[4]), today());
        assert_eq!(i.size, Some(SIZE_PRESETS[4]));
        // A word left out by hand is no longer looked for.
        i.keywords = vec!["보고서".into(), "견적".into()];
        apply(&mut i, &mut by, Edit::Exclude(" 견적 ".into()), today());
        apply(&mut i, &mut by, Edit::Exclude("견적".into()), today());
        apply(&mut i, &mut by, Edit::Exclude(" ".into()), today());
        assert_eq!(i.exclude, ["초안", "견적"]);
        assert_eq!(i.keywords, ["보고서"]);
        // The word left out by hand is the user's, after the model's.
        let marks: Vec<_> = chips(&i, by)
            .iter()
            .filter(|c| matches!(c.field, Field::Exclude(_)))
            .map(|c| c.by_model)
            .collect();
        assert_eq!(marks, [true, false]);
        // Removing it does not look for it; removing the model's word does.
        apply(&mut i, &mut by, Edit::Remove(Field::Exclude(1)), today());
        assert_eq!(i.keywords, ["보고서"]);
        assert!(by.exclude);
        apply(&mut i, &mut by, Edit::Remove(Field::Exclude(0)), today());
        assert_eq!(i.keywords, ["보고서", "초안"]);
        assert!(!by.exclude);
        // An unknown kind changes nothing.
        apply(&mut i, &mut by, Edit::Kind(KIND_ALIASES.len()), today());
        assert_eq!(i.extensions, KIND_ALIASES[0].1.to_vec());
    }

    #[test]
    fn every_date_preset_is_a_date_and_chips_read_well() {
        for p in DatePreset::ALL {
            assert!(p.range(today()).is_some(), "{p:?}");
        }
        assert_eq!(
            DatePreset::Last7Days.range(today()),
            Some(DateRange {
                start: day(10, 26),
                end: day(11, 2)
            })
        );
        let r = |s, e| DateRange { start: s, end: e };
        assert_eq!(date_text(&r(day(10, 27), day(10, 28))), "2026-10-27");
        assert_eq!(
            date_text(&r(day(10, 1), day(11, 1))),
            "2026-10-01 – 2026-10-31"
        );
        assert_eq!(date_text(&r(day(10, 1), None)), "2026-10-01 –");
        assert_eq!(date_text(&r(None, day(11, 1))), "– 2026-10-31");
        let s = |min, max| SizeRange { min, max };
        assert_eq!(size_text(&s(Some(10 * MB), None)), "≥ 10 MB");
        assert_eq!(size_text(&s(None, Some(MB))), "< 1 MB");
        assert_eq!(size_text(&s(Some(MB), Some(GB))), "1 MB – 1 GB");
        assert_eq!(size_text(&s(Some(3 * GB / 2), None)), "≥ 1.5 GB");
        assert_eq!(size_text(&s(Some(500), None)), "≥ 1 KB");
        assert_eq!(kind_text(&["xlsx".into(), "csv".into()]), ".xlsx .csv");
    }
}
