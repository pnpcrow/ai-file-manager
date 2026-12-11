//! The full-text index of one folder, kept with tantivy.
//!
//! Each file is one document: its path (the key), its name and its text. Names and
//! text are indexed twice: as bigrams (always) and as dictionary words (when ko-dic is
//! installed; otherwise those fields stay empty).

use std::fs;
use std::path::Path;
use std::sync::Mutex;

use tantivy::directory::error::LockError;
use tantivy::query::{BooleanQuery, BoostQuery, Occur, PhraseQuery, Query, TermQuery};
use tantivy::schema::{
    Field, IndexRecordOption, Schema, TextFieldIndexing, TextOptions, Value, STORED, STRING,
};
use tantivy::tokenizer::{TextAnalyzer, Token};
use tantivy::{Index, IndexReader, IndexWriter, TantivyDocument, Term};

use super::tokenize::{bigrams, Bigram, Morph, Nothing};

/// Bumped when the schema or a tokenizer changes; an older index is rebuilt.
pub const SCHEMA_VERSION: u32 = 2;
const VERSION_FILE: &str = "aifm-schema-version";
const BIGRAM: &str = "aifm_bigram";
const MORPH: &str = "aifm_morph";
/// Waits for the index lock: [`LOCK_TRIES`] times [`LOCK_WAIT`].
const LOCK_TRIES: u32 = 100;
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_millis(50);
/// Memory the writer may use before it flushes (tantivy's minimum is 15 MB).
const WRITER_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy)]
struct Fields {
    path: Field,
    name: Field,
    body: Field,
    name_morph: Field,
    body_morph: Field,
}

fn schema() -> (Schema, Fields) {
    let mut b = Schema::builder();
    let text = |tok: &str| {
        TextOptions::default().set_indexing_options(
            TextFieldIndexing::default()
                .set_tokenizer(tok)
                .set_index_option(IndexRecordOption::WithFreqsAndPositions),
        )
    };
    let f = Fields {
        path: b.add_text_field("path", STRING | STORED),
        name: b.add_text_field("name", text(BIGRAM)),
        body: b.add_text_field("body", text(BIGRAM)),
        name_morph: b.add_text_field("name_morph", text(MORPH)),
        body_morph: b.add_text_field("body_morph", text(MORPH)),
    };
    (b.build(), f)
}

/// What to look for. Every list may be empty.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TextQuery {
    /// Any of these (more matches rank higher).
    pub terms: Vec<String>,
    /// Each of these, as written.
    pub phrases: Vec<String>,
    /// None of these.
    pub exclude: Vec<String>,
}

impl TextQuery {
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty() && self.phrases.is_empty()
    }
}

pub struct FullText {
    reader: IndexReader,
    /// None when the index was opened only to be searched ([`FullText::open_read`]).
    /// A writer takes the index lock and a memory budget, so a search of another
    /// folder must not take one while that folder's engine still holds the lock.
    writer: Option<Mutex<IndexWriter>>,
    f: Fields,
    morph: Option<Morph>,
}

impl FullText {
    /// Opens the index in `dir`, making it (or making it again, when it was written by
    /// another schema version or cannot be opened) as needed. `morph` is the
    /// dictionary tokenizer, when ko-dic is installed.
    pub fn open(dir: &Path, morph: Option<Morph>) -> Result<FullText, String> {
        let current = fs::read_to_string(dir.join(VERSION_FILE)).ok();
        let index = match current.as_deref().map(str::trim) {
            Some(v) if v == SCHEMA_VERSION.to_string() => Index::open_in_dir(dir).ok(),
            _ => None,
        };
        let (schema, f) = schema();
        let index = match index {
            Some(i) if i.schema() == schema => i,
            _ => {
                if dir.exists() {
                    fs::remove_dir_all(dir).map_err(|e| e.to_string())?;
                }
                fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                let i = Index::create_in_dir(dir, schema).map_err(|e| e.to_string())?;
                fs::write(dir.join(VERSION_FILE), SCHEMA_VERSION.to_string())
                    .map_err(|e| e.to_string())?;
                i
            }
        };
        index
            .tokenizers()
            .register(BIGRAM, TextAnalyzer::from(Bigram));
        match &morph {
            Some(m) => index
                .tokenizers()
                .register(MORPH, TextAnalyzer::from(m.clone())),
            None => index
                .tokenizers()
                .register(MORPH, TextAnalyzer::from(Nothing)),
        }
        // A writer just dropped (the folder opened again) can hold the lock a moment
        // longer, while its threads end.
        let mut tries = 0;
        let writer = loop {
            match index.writer_with_num_threads(1, WRITER_BYTES) {
                Err(tantivy::TantivyError::LockFailure(LockError::LockBusy, _))
                    if tries < LOCK_TRIES =>
                {
                    tries += 1;
                    std::thread::sleep(LOCK_WAIT);
                }
                r => break r.map_err(|e| e.to_string())?,
            }
        };
        let reader = index
            .reader_builder()
            .reload_policy(tantivy::ReloadPolicy::Manual)
            .try_into()
            .map_err(|e: tantivy::TantivyError| e.to_string())?;
        Ok(FullText {
            reader,
            writer: Some(Mutex::new(writer)),
            f,
            morph,
        })
    }

    /// Opens `dir` for search only. Does not create, rebuild, or lock the index
    /// for writing, so a folder engine that already holds the writer can stay
    /// open. An index that is missing or was written by another schema is an
    /// error: this does not delete it.
    pub fn open_read(dir: &Path, morph: Option<Morph>) -> Result<FullText, String> {
        let current = fs::read_to_string(dir.join(VERSION_FILE)).ok();
        let (schema, f) = schema();
        let index = match current.as_deref().map(str::trim) {
            Some(v) if v == SCHEMA_VERSION.to_string() => Index::open_in_dir(dir).ok(),
            _ => None,
        };
        let Some(index) = index.filter(|i| i.schema() == schema) else {
            return Err("the word index cannot be read".into());
        };
        index
            .tokenizers()
            .register(BIGRAM, TextAnalyzer::from(Bigram));
        match &morph {
            Some(m) => index
                .tokenizers()
                .register(MORPH, TextAnalyzer::from(m.clone())),
            None => index
                .tokenizers()
                .register(MORPH, TextAnalyzer::from(Nothing)),
        }
        let reader = index
            .reader_builder()
            .reload_policy(tantivy::ReloadPolicy::Manual)
            .try_into()
            .map_err(|e: tantivy::TantivyError| e.to_string())?;
        Ok(FullText {
            reader,
            writer: None,
            f,
            morph,
        })
    }

    pub fn has_morph(&self) -> bool {
        self.morph.is_some()
    }

    fn writer(&self) -> Result<std::sync::MutexGuard<'_, IndexWriter>, String> {
        let Some(writer) = &self.writer else {
            return Err("the word index is read only".into());
        };
        Ok(writer.lock().unwrap_or_else(|p| p.into_inner()))
    }

    /// Adds or replaces the document for `path`. Takes effect at [`FullText::commit`].
    pub fn upsert(&self, path: &str, name: &str, body: &str) -> Result<(), String> {
        let w = self.writer()?;
        w.delete_term(Term::from_field_text(self.f.path, path));
        let mut doc = TantivyDocument::default();
        doc.add_text(self.f.path, path);
        doc.add_text(self.f.name, name);
        doc.add_text(self.f.body, body);
        if self.morph.is_some() {
            doc.add_text(self.f.name_morph, name);
            doc.add_text(self.f.body_morph, body);
        }
        w.add_document(doc).map(|_| ()).map_err(|e| e.to_string())
    }

    pub fn remove(&self, path: &str) {
        if let Ok(w) = self.writer() {
            w.delete_term(Term::from_field_text(self.f.path, path));
        }
    }

    pub fn clear(&self) -> Result<(), String> {
        self.writer()?
            .delete_all_documents()
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    /// Writes pending changes and makes them visible to searches.
    pub fn commit(&self) -> Result<(), String> {
        self.writer()?.commit().map_err(|e| e.to_string())?;
        self.reader.reload().map_err(|e| e.to_string())
    }

    pub fn doc_count(&self) -> u64 {
        self.reader.searcher().num_docs()
    }

    /// Matching paths, best first, at most `limit`.
    pub fn search(&self, q: &TextQuery, limit: usize) -> Result<Vec<(String, f32)>, String> {
        let Some(query) = self.build(q) else {
            return Ok(Vec::new());
        };
        let searcher = self.reader.searcher();
        let top = searcher
            .search(
                &query,
                &tantivy::collector::TopDocs::with_limit(limit.max(1)).order_by_score(),
            )
            .map_err(|e| e.to_string())?;
        let mut out = Vec::with_capacity(top.len());
        for (score, addr) in top {
            let doc: TantivyDocument = searcher.doc(addr).map_err(|e| e.to_string())?;
            if let Some(p) = doc.get_first(self.f.path).and_then(|v| v.as_str()) {
                out.push((p.to_string(), score));
            }
        }
        Ok(out)
    }

    /// The query for one word: its bigrams as a phrase in the name and the text, and
    /// its dictionary words, when the dictionary is installed.
    fn word(&self, word: &str) -> Option<Box<dyn Query>> {
        let grams = bigrams(word);
        let mut any: Vec<(Occur, Box<dyn Query>)> = Vec::new();
        for (field, boost) in [(self.f.name, 3.0), (self.f.body, 1.0)] {
            if let Some(q) = phrase(field, &grams) {
                any.push((Occur::Should, Box::new(BoostQuery::new(q, boost))));
            }
        }
        if let Some(m) = &self.morph {
            let words = m.words(word);
            for (field, boost) in [(self.f.name_morph, 3.0), (self.f.body_morph, 1.5)] {
                if let Some(q) = all_of(field, &words) {
                    any.push((Occur::Should, Box::new(BoostQuery::new(q, boost))));
                }
            }
        }
        (!any.is_empty()).then(|| Box::new(BooleanQuery::new(any)) as Box<dyn Query>)
    }

    fn build(&self, q: &TextQuery) -> Option<Box<dyn Query>> {
        let mut clauses: Vec<(Occur, Box<dyn Query>)> = Vec::new();
        let terms: Vec<Box<dyn Query>> = q.terms.iter().filter_map(|t| self.word(t)).collect();
        if !terms.is_empty() {
            let any = terms.into_iter().map(|t| (Occur::Should, t)).collect();
            clauses.push((Occur::Must, Box::new(BooleanQuery::new(any))));
        }
        for p in &q.phrases {
            let grams = bigrams(p);
            let in_name = phrase(self.f.name, &grams);
            let in_body = phrase(self.f.body, &grams);
            let either: Vec<(Occur, Box<dyn Query>)> = [in_name, in_body]
                .into_iter()
                .flatten()
                .map(|q| (Occur::Should, q))
                .collect();
            if !either.is_empty() {
                clauses.push((Occur::Must, Box::new(BooleanQuery::new(either))));
            }
        }
        if clauses.is_empty() {
            return None;
        }
        for x in &q.exclude {
            let grams = bigrams(x);
            for field in [self.f.name, self.f.body] {
                if let Some(q) = phrase(field, &grams) {
                    clauses.push((Occur::MustNot, q));
                }
            }
        }
        Some(Box::new(BooleanQuery::new(clauses)))
    }
}

fn term_query(field: Field, text: &str) -> Box<dyn Query> {
    Box::new(TermQuery::new(
        Term::from_field_text(field, text),
        IndexRecordOption::WithFreqs,
    ))
}

/// The tokens in a row (one token: just that token).
fn phrase(field: Field, tokens: &[Token]) -> Option<Box<dyn Query>> {
    match tokens {
        [] => None,
        [t] => Some(term_query(field, &t.text)),
        _ => Some(Box::new(PhraseQuery::new(
            tokens
                .iter()
                .map(|t| Term::from_field_text(field, &t.text))
                .collect(),
        ))),
    }
}

/// Every token, anywhere.
fn all_of(field: Field, tokens: &[Token]) -> Option<Box<dyn Query>> {
    match tokens {
        [] => None,
        [t] => Some(term_query(field, &t.text)),
        _ => Some(Box::new(BooleanQuery::new(
            tokens
                .iter()
                .map(|t| (Occur::Must, term_query(field, &t.text)))
                .collect(),
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn q(terms: &[&str]) -> TextQuery {
        TextQuery {
            terms: terms.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    fn paths(r: Vec<(String, f32)>) -> Vec<String> {
        r.into_iter().map(|(p, _)| p).collect()
    }

    fn sample(dir: &Path, morph: Option<Morph>) -> FullText {
        let ft = FullText::open(dir, morph).unwrap();
        ft.upsert(
            "/a/견적서.txt",
            "견적서.txt",
            "3분기 견적 금액은 1200만원입니다",
        )
        .unwrap();
        ft.upsert(
            "/a/report.md",
            "report.md",
            "Quarterly report about 계약 renewal",
        )
        .unwrap();
        ft.upsert("/a/메모.txt", "메모.txt", "점심 메뉴 정하기")
            .unwrap();
        ft.commit().unwrap();
        ft
    }

    #[test]
    fn two_character_korean_words_and_latin_words_are_found() {
        let dir = tempfile::tempdir().unwrap();
        let ft = sample(dir.path(), None);
        assert_eq!(
            paths(ft.search(&q(&["견적"]), 10).unwrap()),
            ["/a/견적서.txt"]
        );
        assert_eq!(
            paths(ft.search(&q(&["계약"]), 10).unwrap()),
            ["/a/report.md"]
        );
        assert_eq!(
            paths(ft.search(&q(&["QUARTERLY"]), 10).unwrap()),
            ["/a/report.md"]
        );
        assert!(ft.search(&q(&["없는말"]), 10).unwrap().is_empty());
        assert!(ft.search(&TextQuery::default(), 10).unwrap().is_empty());
    }

    #[test]
    fn a_name_match_ranks_above_a_text_match() {
        let dir = tempfile::tempdir().unwrap();
        let ft = FullText::open(dir.path(), None).unwrap();
        ft.upsert("/x/notes.txt", "notes.txt", "see the 예산 sheet")
            .unwrap();
        ft.upsert("/x/예산.txt", "예산.txt", "numbers").unwrap();
        ft.commit().unwrap();
        assert_eq!(
            paths(ft.search(&q(&["예산"]), 10).unwrap()),
            ["/x/예산.txt", "/x/notes.txt"]
        );
    }

    #[test]
    fn bigrams_must_be_in_a_row() {
        let dir = tempfile::tempdir().unwrap();
        let ft = FullText::open(dir.path(), None).unwrap();
        // "보고" and "고서" both occur, but not as "보고서".
        ft.upsert("/p", "p", "고서 보고").unwrap();
        ft.upsert("/q", "q", "주간 보고서").unwrap();
        ft.commit().unwrap();
        assert_eq!(paths(ft.search(&q(&["보고서"]), 10).unwrap()), ["/q"]);
    }

    #[test]
    fn phrases_are_required_and_exclusions_removed() {
        let dir = tempfile::tempdir().unwrap();
        let ft = sample(dir.path(), None);
        let mut query = q(&["견적", "계약", "메뉴"]);
        assert_eq!(ft.search(&query, 10).unwrap().len(), 3);
        query.exclude = vec!["점심".into()];
        assert_eq!(ft.search(&query, 10).unwrap().len(), 2);
        query.phrases = vec!["about 계약".into()];
        assert_eq!(paths(ft.search(&query, 10).unwrap()), ["/a/report.md"]);
        let only_phrase = TextQuery {
            phrases: vec!["견적 금액".into()],
            ..Default::default()
        };
        assert_eq!(
            paths(ft.search(&only_phrase, 10).unwrap()),
            ["/a/견적서.txt"]
        );
    }

    #[test]
    fn replacing_and_removing_documents() {
        let dir = tempfile::tempdir().unwrap();
        let ft = sample(dir.path(), None);
        ft.upsert("/a/메모.txt", "메모.txt", "저녁 약속").unwrap();
        ft.commit().unwrap();
        assert!(ft.search(&q(&["점심"]), 10).unwrap().is_empty());
        assert_eq!(
            paths(ft.search(&q(&["저녁"]), 10).unwrap()),
            ["/a/메모.txt"]
        );
        assert_eq!(ft.doc_count(), 3);
        ft.remove("/a/메모.txt");
        ft.commit().unwrap();
        assert_eq!(ft.doc_count(), 2);
        ft.clear().unwrap();
        ft.commit().unwrap();
        assert_eq!(ft.doc_count(), 0);
    }

    #[test]
    fn jamo_and_syllables_find_each_other() {
        use unicode_normalization::UnicodeNormalization;
        let dir = tempfile::tempdir().unwrap();
        let ft = FullText::open(&dir.path().join("ft"), None).unwrap();
        let nfd = |s: &str| s.nfd().collect::<String>();
        ft.upsert("/a/x.txt", &nfd("계약서.txt"), "").unwrap();
        ft.upsert("/a/y.txt", "y.txt", &nfd("분기 보고서")).unwrap();
        ft.upsert("/a/z.txt", "z.txt", "견적 금액").unwrap();
        ft.commit().unwrap();
        assert_eq!(paths(ft.search(&q(&["계약서"]), 10).unwrap()), ["/a/x.txt"]);
        assert_eq!(paths(ft.search(&q(&["보고서"]), 10).unwrap()), ["/a/y.txt"]);
        assert_eq!(
            paths(ft.search(&q(&[&nfd("견적")]), 10).unwrap()),
            ["/a/z.txt"]
        );
    }

    #[test]
    fn opening_waits_for_a_writer_that_is_going_away() {
        let dir = tempfile::tempdir().unwrap();
        let idx = dir.path().join("ft");
        let first = sample(&idx, None);
        let gone = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(300));
            drop(first);
        });
        let again = FullText::open(&idx, None).unwrap();
        assert_eq!(again.doc_count(), 3);
        gone.join().unwrap();
    }

    #[test]
    fn the_index_survives_reopening_and_is_rebuilt_for_another_version() {
        let dir = tempfile::tempdir().unwrap();
        let idx = dir.path().join("ft");
        drop(sample(&idx, None));
        let again = FullText::open(&idx, None).unwrap();
        assert_eq!(again.doc_count(), 3);
        drop(again);
        fs::write(idx.join(VERSION_FILE), "0").unwrap();
        let rebuilt = FullText::open(&idx, None).unwrap();
        assert_eq!(rebuilt.doc_count(), 0);
        drop(rebuilt);
        fs::write(idx.join("meta.json"), "garbage").unwrap();
        assert_eq!(FullText::open(&idx, None).unwrap().doc_count(), 0);
    }

    #[test]
    fn dictionary_words_match_forms_with_particles() {
        let Some(dict) = super::super::tokenize::test_dictionary() else {
            crate::fs_safe::skip_environment("AIFM_KO_DIC not set");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let ft = FullText::open(dir.path(), Some(Morph::load(&dict).unwrap())).unwrap();
        assert!(ft.has_morph());
        ft.upsert("/d.txt", "d.txt", "계약서를 검토했습니다")
            .unwrap();
        ft.commit().unwrap();
        assert_eq!(paths(ft.search(&q(&["계약서는"]), 10).unwrap()), ["/d.txt"]);
    }
}
