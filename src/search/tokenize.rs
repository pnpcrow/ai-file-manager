//! Tokenizers for the full-text index.
//!
//! - [`Bigram`]: always used, needs no dictionary. Hangul, Han and Kana runs become
//!   overlapping two-character tokens ("계약서" → "계약", "약서"), so two-character
//!   Korean words are found; letters and digits become lower-case words.
//! - [`Morph`]: used when the Korean dictionary (ko-dic) has been downloaded. Words
//!   come from lindera, without particles, endings and punctuation ("보고서를" →
//!   "보고서").
//!
//! Both read the text in NFC first: macOS names and some apps' text spell Hangul as
//! separate jamo (NFD), which would not match the same word typed as syllables.
//! Token offsets are then into the NFC text.

use std::borrow::Cow;
use std::path::Path;
use std::sync::Arc;

use tantivy::tokenizer::{Token, TokenStream, Tokenizer};

/// Tokens from a list built up front.
pub struct VecTokenStream {
    tokens: Vec<Token>,
    at: usize,
}

impl VecTokenStream {
    fn new(tokens: Vec<Token>) -> Self {
        VecTokenStream { tokens, at: 0 }
    }
}

impl TokenStream for VecTokenStream {
    fn advance(&mut self) -> bool {
        if self.at < self.tokens.len() {
            self.at += 1;
            true
        } else {
            false
        }
    }
    fn token(&self) -> &Token {
        &self.tokens[self.at - 1]
    }
    fn token_mut(&mut self) -> &mut Token {
        &mut self.tokens[self.at - 1]
    }
}

/// Hangul syllables and jamo, CJK ideographs and Kana.
pub fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x1100..=0x11FF | 0x3130..=0x318F | 0xAC00..=0xD7A3 | 0xA960..=0xA97F | 0xD7B0..=0xD7FF
        | 0x3040..=0x30FF | 0x31F0..=0x31FF | 0xFF66..=0xFF9F
        | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x20000..=0x2FA1F)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Run {
    Cjk,
    Word,
}

fn run_of(c: char) -> Option<Run> {
    if is_cjk(c) {
        Some(Run::Cjk)
    } else if c.is_alphanumeric() {
        Some(Run::Word)
    } else {
        None
    }
}

/// The text split into runs of one kind, with their byte offsets.
fn runs(text: &str) -> Vec<(Run, usize, usize)> {
    let mut out = Vec::new();
    let mut cur: Option<(Run, usize)> = None;
    for (i, c) in text.char_indices() {
        let r = run_of(c);
        match (cur, r) {
            (Some((k, _)), Some(r)) if k == r => {}
            (Some((k, s)), _) => {
                out.push((k, s, i));
                cur = r.map(|r| (r, i));
            }
            (None, Some(r)) => cur = Some((r, i)),
            (None, None) => {}
        }
    }
    if let Some((k, s)) = cur {
        out.push((k, s, text.len()));
    }
    out
}

/// `text` in NFC (unchanged when it already is).
pub fn nfc(text: &str) -> Cow<'_, str> {
    use unicode_normalization::{is_nfc_quick, IsNormalized, UnicodeNormalization};
    match is_nfc_quick(text.chars()) {
        IsNormalized::Yes => Cow::Borrowed(text),
        _ => Cow::Owned(text.nfc().collect()),
    }
}

/// The bigram tokens of `text`.
pub fn bigrams(text: &str) -> Vec<Token> {
    let text = &*nfc(text);
    let mut tokens = Vec::new();
    let mut push = |from: usize, to: usize, text: String| {
        let position = tokens.len();
        tokens.push(Token {
            offset_from: from,
            offset_to: to,
            position,
            text,
            position_length: 1,
        });
    };
    for (kind, s, e) in runs(text) {
        let run = &text[s..e];
        match kind {
            Run::Word => push(s, e, run.to_lowercase()),
            Run::Cjk => {
                let chars: Vec<(usize, char)> = run.char_indices().collect();
                if chars.len() == 1 {
                    push(s, e, run.to_string());
                }
                for w in chars.windows(2) {
                    let from = s + w[0].0;
                    let to = s + w[1].0 + w[1].1.len_utf8();
                    push(from, to, text[from..to].to_string());
                }
            }
        }
    }
    tokens
}

#[derive(Clone, Default)]
pub struct Bigram;

impl Tokenizer for Bigram {
    type TokenStream<'a> = VecTokenStream;
    fn token_stream<'a>(&'a mut self, text: &'a str) -> VecTokenStream {
        VecTokenStream::new(bigrams(text))
    }
}

/// Korean words from the downloaded ko-dic dictionary.
#[derive(Clone)]
pub struct Morph {
    segmenter: Arc<lindera::segmenter::Segmenter>,
}

impl Morph {
    /// Loads the dictionary folder (the one holding `dict.words` and `matrix.mtx`).
    pub fn load(dir: &Path) -> Result<Morph, String> {
        let dict = lindera::dictionary::load_fs_dictionary(dir).map_err(|e| e.to_string())?;
        let segmenter = lindera::segmenter::Segmenter::new(lindera::mode::Mode::Normal, dict, None);
        Ok(Morph {
            segmenter: Arc::new(segmenter),
        })
    }

    /// The words of `text` that carry meaning.
    pub fn words(&self, text: &str) -> Vec<Token> {
        let text = &*nfc(text);
        let mut out = Vec::new();
        // lindera works on one line at a time well; long text is cut at line ends.
        let mut base = 0;
        for line in text.split_inclusive('\n') {
            if let Ok(tokens) = self.segmenter.segment(std::borrow::Cow::Borrowed(line)) {
                for mut t in tokens {
                    let pos = t.get_detail(0).unwrap_or("").to_string();
                    let surface = t.surface.to_string();
                    if !keeps(&pos, &surface) {
                        continue;
                    }
                    let position = out.len();
                    out.push(Token {
                        offset_from: base + t.byte_start,
                        offset_to: base + t.byte_end,
                        position,
                        text: surface.to_lowercase(),
                        position_length: 1,
                    });
                }
            }
            base += line.len();
        }
        out
    }
}

/// Whether a ko-dic token with part of speech `pos` is a word worth indexing:
/// particles (J), endings (E) and symbols (S, except foreign words, Han and numbers)
/// are left out.
pub fn keeps(pos: &str, surface: &str) -> bool {
    if surface.trim().is_empty() {
        return false;
    }
    let tag = pos.split('+').next().unwrap_or(pos);
    !(tag.starts_with('J')
        || tag.starts_with('E')
        || (tag.starts_with('S') && !matches!(tag, "SL" | "SH" | "SN")))
}

impl Tokenizer for Morph {
    type TokenStream<'a> = VecTokenStream;
    fn token_stream<'a>(&'a mut self, text: &'a str) -> VecTokenStream {
        VecTokenStream::new(self.words(text))
    }
}

/// Stands in for [`Morph`] when no dictionary is installed: no tokens.
#[derive(Clone, Default)]
pub struct Nothing;

impl Tokenizer for Nothing {
    type TokenStream<'a> = VecTokenStream;
    fn token_stream<'a>(&'a mut self, _text: &'a str) -> VecTokenStream {
        VecTokenStream::new(Vec::new())
    }
}

/// The folder of the ko-dic dictionary for tests, when one is on this machine.
#[cfg(test)]
pub(crate) fn test_dictionary() -> Option<std::path::PathBuf> {
    let p = std::path::PathBuf::from(std::env::var_os("AIFM_KO_DIC")?);
    p.join("dict.words").is_file().then_some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(tokens: &[Token]) -> Vec<&str> {
        tokens.iter().map(|t| t.text.as_str()).collect()
    }

    #[test]
    fn korean_becomes_overlapping_pairs_and_latin_lower_words() {
        let t = bigrams("2026 분기 보고서_Final.PDF 가");
        assert_eq!(
            texts(&t),
            ["2026", "분기", "보고", "고서", "final", "pdf", "가"]
        );
        let positions: Vec<usize> = t.iter().map(|t| t.position).collect();
        assert_eq!(positions, [0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(
            &"2026 분기 보고서"[t[3].offset_from..t[3].offset_to],
            "고서"
        );
    }

    #[test]
    fn hangul_spelled_as_jamo_gives_the_same_tokens() {
        use unicode_normalization::UnicodeNormalization;
        let nfd: String = "계약서 Café".nfd().collect();
        assert_ne!(nfd, "계약서 Café");
        assert_eq!(texts(&bigrams(&nfd)), ["계약", "약서", "café"]);
        assert!(matches!(nfc("계약서"), Cow::Borrowed(_)));
    }

    #[test]
    fn mixed_scripts_split_where_the_script_changes() {
        assert_eq!(texts(&bigrams("NDA계약")), ["nda", "계약"]);
        assert_eq!(texts(&bigrams("見積書")), ["見積", "積書"]);
        assert!(bigrams(" - _ ").is_empty());
    }

    #[test]
    fn particles_endings_and_symbols_are_left_out() {
        assert!(keeps("NNG", "보고서"));
        assert!(keeps("SL", "PDF"));
        assert!(keeps("SN", "2026"));
        assert!(keeps("VV", "받"));
        assert!(!keeps("JKO", "를"));
        assert!(!keeps("JX", "는"));
        assert!(!keeps("EF", "다"));
        assert!(!keeps("SF", "."));
        assert!(!keeps("NNG", " "));
    }

    #[test]
    fn the_dictionary_drops_particles_when_it_is_installed() {
        let Some(dir) = test_dictionary() else {
            crate::fs_safe::skip_environment("AIFM_KO_DIC not set");
            return;
        };
        let m = Morph::load(&dir).unwrap();
        let words = m.words("보고서를 팀장님께 보냈습니다");
        let w = texts(&words);
        assert!(w.contains(&"보고서"), "{w:?}");
        assert!(!w.contains(&"를"), "{w:?}");
    }

    #[test]
    fn a_missing_dictionary_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Morph::load(dir.path()).is_err());
    }
}
