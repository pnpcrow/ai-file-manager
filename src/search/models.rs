//! Search settings kept in the config: the meaning-search (embedding) models offered,
//! the one picked, and whether the question-reading model is used. The list is open:
//! entries with the same input and output (text in, one vector out) can be added,
//! including a GGUF file of the user's.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::llm::launch::{EmbedChoice, EmbedSource, ModelFile, MAX_CONTEXT, MIN_CONTEXT, POOLINGS};
use crate::llm::manifest::Feature;

use super::vectors::MAX_DIM;

pub const EGEMMA2_ID: &str = "embeddinggemma-2";
pub const QWEN3_ID: &str = "qwen3-embedding-0.6b";
pub const LFM_ID: &str = "lfm2.5-embedding-350m";
pub const DEFAULT_CONTEXT: u32 = 2048;
/// The error while the server runs another model than the one asked for (it is
/// being changed): not the model failing, so nothing is counted against it.
pub const MODEL_CHANGING: &str = "the meaning-search model is still being changed";
/// Characters per piece of a document embedded on its own, and how much two pieces
/// share, so a sentence cut at a boundary is whole in one of them.
pub const CHUNK_CHARS: usize = 800;
pub const CHUNK_OVERLAP: usize = 100;
/// Pieces embedded per file at most; the rest of a long file is found by its words only.
pub const MAX_CHUNKS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EmbedModel {
    /// Stable id, also part of the vector file's name.
    pub id: String,
    pub label: String,
    /// A pinned model ([`Feature::id`]), downloaded from the settings...
    pub feature: Option<String>,
    /// ...or a GGUF file of the user's.
    pub file: Option<PathBuf>,
    /// Put before a search question (EmbeddingGemma: a task line, Qwen3: an
    /// instruction, LFM: `query: `).
    pub query_prefix: String,
    /// Put before each piece of a document.
    pub document_prefix: String,
    /// `-c`, required: longest text embedded at once, in tokens.
    pub context: u32,
    /// Length of the model's vectors.
    pub dim: u32,
    /// `--pooling`, when the model needs one.
    pub pooling: Option<String>,
}

impl Default for EmbedModel {
    fn default() -> Self {
        EmbedModel {
            id: String::new(),
            label: String::new(),
            feature: None,
            file: None,
            query_prefix: String::new(),
            document_prefix: String::new(),
            context: DEFAULT_CONTEXT,
            dim: 1024,
            pooling: None,
        }
    }
}

/// The models offered out of the box. EmbeddingGemma 2 is the recommended one: it
/// found the most in the benchmark and is the smallest but one. Its prompts are
/// required (without them it found a fifth less).
pub fn builtin_models() -> Vec<EmbedModel> {
    vec![
        EmbedModel {
            id: EGEMMA2_ID.into(),
            label: "EmbeddingGemma 2 (270M)".into(),
            feature: Some(Feature::EmbedGemma2.id().into()),
            query_prefix: "task: search result | query: ".into(),
            document_prefix: "title: none | text: ".into(),
            dim: 768,
            pooling: Some("mean".into()),
            ..EmbedModel::default()
        },
        EmbedModel {
            id: QWEN3_ID.into(),
            label: "Qwen3-Embedding 0.6B".into(),
            feature: Some(Feature::EmbedQwen3.id().into()),
            query_prefix:
                "Instruct: Given a search query, retrieve relevant file contents that answer the query\nQuery:"
                    .into(),
            pooling: Some("last".into()),
            ..EmbedModel::default()
        },
        EmbedModel {
            id: LFM_ID.into(),
            label: "LFM2.5-Embedding 350M".into(),
            feature: Some(Feature::EmbedLfm.id().into()),
            query_prefix: "query: ".into(),
            document_prefix: "document: ".into(),
            ..EmbedModel::default()
        },
    ]
}

impl EmbedModel {
    pub fn pinned_feature(&self) -> Option<Feature> {
        self.feature.as_deref().and_then(Feature::from_id)
    }

    /// Whether a server running `running` (see [`pinned_feature`](Self::pinned_feature);
    /// `None` for a file of the user's, then `file` is the one it started with) is
    /// this model. Right after the model is changed the old one may still be running;
    /// its vectors would not fit. A file of the user's is the same path, size and
    /// time, so neither another file nor one replaced under the same name counts.
    pub fn runs_on(&self, running: Option<Feature>, file: Option<&ModelFile>) -> bool {
        let now = match (&self.feature, &self.file) {
            (None, Some(p)) => ModelFile::of(p),
            _ => None,
        };
        self.runs_on_now(running, file, now.as_ref())
    }

    /// Like [`runs_on`](Self::runs_on), with `now` already read for this model's
    /// file. The caller can reuse that reading instead of reading the file again.
    pub(crate) fn runs_on_now(
        &self,
        running: Option<Feature>,
        started: Option<&ModelFile>,
        now: Option<&ModelFile>,
    ) -> bool {
        match (&self.feature, &self.file) {
            (Some(_), None) => running.is_some() && running == self.pinned_feature(),
            (None, Some(_)) => {
                running.is_none() && started.is_some_and(|f| now.is_some_and(|cur| cur.same_as(f)))
            }
            _ => false,
        }
    }

    /// Whether the model's license limits commercial use (LFM Open License).
    pub fn is_lfm_licensed(&self) -> bool {
        self.pinned_feature().is_some_and(Feature::is_lfm_licensed)
    }

    /// Why the entry cannot be used, if it cannot.
    pub fn problem(&self) -> Option<String> {
        if self.id.trim().is_empty() || self.id.len() > 128 {
            return Some("the id must be 1 to 128 characters".into());
        }
        if self.dim == 0 || self.dim as usize > MAX_DIM {
            return Some(format!("the vector length must be 1 to {MAX_DIM}"));
        }
        if !(MIN_CONTEXT..=MAX_CONTEXT).contains(&self.context) {
            return Some(format!("-c must be {MIN_CONTEXT} to {MAX_CONTEXT}"));
        }
        if let Some(p) = &self.pooling {
            if !POOLINGS.contains(&p.as_str()) {
                return Some(format!("unknown pooling {p}"));
            }
        }
        match (&self.feature, &self.file) {
            (Some(f), None) => match Feature::from_id(f) {
                Some(f) if crate::llm::launch::Role::Embed.features().contains(&f) => None,
                _ => Some(format!("{f} is not an embedding model")),
            },
            (None, Some(p)) => cached_user_file_problem(p),
            _ => Some("give either a pinned model or a file".into()),
        }
    }

    /// What the vectors depend on: a change to any of it makes the old vectors
    /// useless, so it names the vector file and the index is made again. A model
    /// file of the user's own counts with its size, time and first and last MiB (the
    /// header names the model): a new file under the same name is another model,
    /// even with the same size and time. A pinned model counts with the checksum of
    /// its pinned file, so pinning another file under the same id makes it again.
    /// `None` when that file cannot be read: the key already in use stays, instead
    /// of a different key built from nothing.
    pub fn index_key(&self) -> Option<String> {
        #[cfg(test)]
        INDEX_KEY_READS.with(|n| n.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
        let sha = self.pinned_feature().map(|f| {
            let m = crate::llm::manifest::Manifest::pinned();
            m.feature(f)
                .into_iter()
                .flat_map(|s| &s.files)
                .filter(|a| a.kind == crate::llm::manifest::ArtifactKind::Model)
                .map(|a| a.sha256.clone())
                .collect::<Vec<_>>()
                .join(",")
        });
        self.key_with(&sha.unwrap_or_default())
    }

    /// [`index_key`](Self::index_key) with `model_sha`, the pinned file's checksum.
    /// `None` when the user's file cannot be read.
    fn key_with(&self, model_sha: &str) -> Option<String> {
        let file = if let Some(p) = &self.file {
            let meta = std::fs::metadata(p).ok();
            let ends = ends_of(p);
            // There, but not readable (chmod 000): not a new key. A missing file
            // still counts as size 0 and no ends, as it always has.
            if meta.is_some() && ends.is_none() {
                return None;
            }
            let size = meta.as_ref().map_or(0, |m| m.len());
            let time = meta
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            Some((
                p.as_os_str().as_encoded_bytes().to_vec(),
                size,
                time,
                ends.unwrap_or_default(),
            ))
        } else {
            None
        };
        let mut h = Sha256::new();
        for part in [
            self.feature.clone().unwrap_or_default().into_bytes(),
            file.as_ref().map(|f| f.0.clone()).unwrap_or_default(),
            self.document_prefix.clone().into_bytes(),
            self.dim.to_string().into_bytes(),
            self.pooling.clone().unwrap_or_default().into_bytes(),
            self.context.to_string().into_bytes(),
            model_sha.as_bytes().to_vec(),
        ] {
            h.update(&part);
            h.update([0]);
        }
        if let Some((_, size, time, ends)) = &file {
            h.update(format!("{size}:{time}").as_bytes());
            h.update(ends);
        }
        Some(format!("{}@{}", self.id, &hex::encode(h.finalize())[..12]))
    }

    pub fn choice(&self) -> Option<EmbedChoice> {
        let source = match (&self.feature, &self.file) {
            (Some(_), None) => EmbedSource::Feature(self.pinned_feature()?),
            (None, Some(p)) => EmbedSource::File(p.clone()),
            _ => return None,
        };
        Some(EmbedChoice {
            source,
            context: self.context,
            pooling: self.pooling.clone(),
        })
    }

    pub fn query_text(&self, q: &str) -> String {
        format!("{}{}", self.query_prefix, q)
    }

    pub fn document_text(&self, piece: &str) -> String {
        format!("{}{}", self.document_prefix, piece)
    }
}

/// Where a content search looks.
///
/// [`SearchScope::ThisFolder`] is the open folder and every folder under it.
/// [`SearchScope::IndexedFolders`] searches every index whose folder path is
/// recorded. Saved names from the old toggle (`WithChildren`, `AllIndexed`,
/// and anything else) read as [`SearchScope::ThisFolder`], so a config file
/// does not fail to load and an old "all indexed" choice does not start a
/// search of every folder on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub enum SearchScope {
    #[default]
    ThisFolder,
    /// Every indexed folder with a recorded path.
    IndexedFolders,
}

impl<'de> Deserialize<'de> for SearchScope {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Any JSON value is accepted. A string this build does not treat as
        // the global scope (`WithChildren`, `AllIndexed`, a number, null)
        // must not fail the whole file, and must not turn the search global.
        let value = serde_json::Value::deserialize(deserializer)?;
        Ok(match value.as_str() {
            Some("IndexedFolders") => Self::IndexedFolders,
            _ => Self::ThisFolder,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchConfig {
    pub embed_models: Vec<EmbedModel>,
    /// [`EmbedModel::id`] of the picked model; empty when none is picked.
    pub embed_model: String,
    /// [`SearchScope::ThisFolder`] unless the user picked every indexed folder.
    /// An older file that stored another name still loads as this folder.
    #[serde(default)]
    pub scope: SearchScope,
    /// Read what the rules could not with the downloaded question reader
    /// ([`SearchConfig::question_reader`]) when it is installed. Off until the user
    /// picks it, since it is a download of 2.5 GB or more.
    pub read_questions_with_model: bool,
    /// [`Feature::id`] of the question reader: Qwen3-4B-Instruct-2507 unless the user
    /// picks Gemma 4 E4B.
    pub question_reader: String,
}

impl Default for SearchConfig {
    fn default() -> Self {
        SearchConfig {
            embed_models: builtin_models(),
            embed_model: String::new(),
            scope: SearchScope::ThisFolder,
            read_questions_with_model: false,
            question_reader: Feature::QueryQwen3.id().into(),
        }
    }
}

impl SearchConfig {
    /// Puts back built-in models missing from a saved list (a file from an older
    /// version, or one edited by hand), keeping the user's own entries.
    pub fn ensure_builtins(&mut self) {
        for (i, b) in builtin_models().into_iter().enumerate() {
            if !self.embed_models.iter().any(|m| m.id == b.id) {
                self.embed_models.insert(i.min(self.embed_models.len()), b);
            }
        }
    }

    /// The question reader to use, `None` when reading questions is off. An unknown
    /// or non-reader id (a file edited by hand) reads as the default, Qwen3-4B.
    /// An empty id is a choice that was cleared (the active model was removed):
    /// nothing is named, so the caller uses the first reader that is installed.
    pub fn reader(&self) -> Option<Feature> {
        if !self.read_questions_with_model {
            return None;
        }
        let id = self.question_reader.trim();
        if id.is_empty() {
            return None;
        }
        let readers = crate::llm::launch::Role::Extract.features();
        Some(
            Feature::from_id(id)
                .filter(|f| readers.contains(f))
                .unwrap_or(Feature::QueryQwen3),
        )
    }

    /// Picks the question reader; `None` turns reading questions off and keeps the
    /// last reader for the next time it is turned on.
    pub fn set_reader(&mut self, reader: Option<Feature>) {
        self.read_questions_with_model = reader.is_some();
        if let Some(f) = reader {
            self.question_reader = f.id().into();
        }
    }

    /// The picked model, when it exists and is usable.
    pub fn selected(&self) -> Option<&EmbedModel> {
        self.embed_models
            .iter()
            .find(|m| m.id == self.embed_model)
            .filter(|m| m.problem().is_none())
    }
}

#[derive(Clone, PartialEq, Eq)]
struct FileStamp {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    len: u64,
    modified: SystemTime,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    Some(FileStamp {
        #[cfg(unix)]
        dev: {
            use std::os::unix::fs::MetadataExt;
            meta.dev()
        },
        #[cfg(unix)]
        ino: {
            use std::os::unix::fs::MetadataExt;
            meta.ino()
        },
        len: meta.len(),
        modified: meta.modified().ok()?,
    })
}

type ProblemCache = HashMap<PathBuf, (FileStamp, Option<String>)>;

static PROBLEM_CACHE: LazyLock<Mutex<ProblemCache>> = LazyLock::new(|| Mutex::new(HashMap::new()));

#[cfg(test)]
thread_local! {
    static PROBLEM_FILE_CHECKS: std::sync::atomic::AtomicUsize =
        const { std::sync::atomic::AtomicUsize::new(0) };
}

/// How many times [`cached_user_file_problem`] opened a file on this thread.
#[cfg(test)]
pub(crate) fn problem_file_checks() -> usize {
    PROBLEM_FILE_CHECKS.with(|n| n.load(std::sync::atomic::Ordering::SeqCst))
}

/// Starts the count [`problem_file_checks`] returns at zero.
#[cfg(test)]
pub(crate) fn reset_problem_file_checks() {
    PROBLEM_FILE_CHECKS.with(|n| n.store(0, std::sync::atomic::Ordering::SeqCst));
}

/// UI rows call [`EmbedModel::problem`] every frame. The header check is
/// reused while the path, file identity, size, and mtime stay the same.
/// [`crate::llm::launch`] still calls [`crate::gguf::check_user_file`]
/// immediately before a real start, so this cache cannot loosen that check.
fn cached_user_file_problem(path: &Path) -> Option<String> {
    let Some(stamp) = file_stamp(path) else {
        #[cfg(test)]
        PROBLEM_FILE_CHECKS.with(|n| n.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
        return crate::gguf::check_user_file(path)
            .err()
            .map(|err| err.message());
    };
    {
        let cache = PROBLEM_CACHE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some((seen, problem)) = cache.get(path) {
            if seen == &stamp {
                return problem.clone();
            }
        }
    }
    #[cfg(test)]
    PROBLEM_FILE_CHECKS.with(|n| n.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
    let problem = crate::gguf::check_user_file(path)
        .err()
        .map(|err| err.message());
    PROBLEM_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .insert(path.to_path_buf(), (stamp, problem.clone()));
    problem
}

/// Splits `text` into pieces of about [`CHUNK_CHARS`] characters sharing
/// [`CHUNK_OVERLAP`], cut at a space or line break when one is near. At most
/// [`MAX_CHUNKS`]; blank pieces are left out.
pub fn chunks(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut start = 0;
    while start < chars.len() && out.len() < MAX_CHUNKS {
        let mut end = (start + CHUNK_CHARS).min(chars.len());
        if end < chars.len() {
            // Back up to whitespace within the last fifth of the piece.
            let floor = end - CHUNK_CHARS / 5;
            if let Some(ws) = (floor..end).rev().find(|&i| chars[i].is_whitespace()) {
                end = ws + 1;
            }
        }
        let piece: String = chars[start..end].iter().collect();
        if !piece.trim().is_empty() {
            out.push(piece.trim().to_string());
        }
        if end == chars.len() {
            break;
        }
        // The next piece starts at a word inside the shared part, when there is one.
        let back = end.saturating_sub(CHUNK_OVERLAP).max(start + 1);
        start = (back..end)
            .find(|&i| chars[i].is_whitespace())
            .map_or(back, |ws| ws + 1);
    }
    out
}

// How many times EmbedModel::index_key has read a key on this thread.
#[cfg(test)]
thread_local! {
    static INDEX_KEY_READS: std::sync::atomic::AtomicUsize =
        const { std::sync::atomic::AtomicUsize::new(0) };
}

/// The count from [`reset_index_key_reads`].
#[cfg(test)]
pub(crate) fn index_key_reads() -> usize {
    INDEX_KEY_READS.with(|n| n.load(std::sync::atomic::Ordering::SeqCst))
}

/// Starts the count [`index_key_reads`] returns at zero.
#[cfg(test)]
pub(crate) fn reset_index_key_reads() {
    INDEX_KEY_READS.with(|n| n.store(0, std::sync::atomic::Ordering::SeqCst));
}

/// Hash of a file's first and last MiB. `None` when it cannot be read, so the
/// caller keeps the key it already has.
fn ends_of(path: &std::path::Path) -> Option<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    const PART: u64 = 1 << 20;
    let read = || -> std::io::Result<Vec<u8>> {
        let mut f = std::fs::File::open(path)?;
        let mut h = Sha256::new();
        let mut buf = Vec::new();
        (&mut f).take(PART).read_to_end(&mut buf)?;
        h.update(&buf);
        let len = f.metadata()?.len();
        if len > PART {
            f.seek(SeekFrom::Start(len.saturating_sub(PART).max(PART)))?;
            buf.clear();
            f.take(PART).read_to_end(&mut buf)?;
            h.update(&buf);
        }
        Ok(h.finalize().to_vec())
    };
    read().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn built_in_models_are_usable_and_embeddinggemma_comes_first() {
        let c = SearchConfig::default();
        let ids: Vec<&str> = c.embed_models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, [EGEMMA2_ID, QWEN3_ID, LFM_ID]);
        assert!(c.embed_models.iter().all(|m| m.problem().is_none()));
        assert!(
            c.selected().is_none(),
            "nothing is picked until the user picks"
        );
        let [gemma, qwen, lfm] = &c.embed_models[..] else {
            unreachable!()
        };
        assert!(!gemma.is_lfm_licensed() && !qwen.is_lfm_licensed());
        assert!(lfm.is_lfm_licensed());
        // EmbeddingGemma's prompts, without which it finds much less.
        assert_eq!(
            gemma.query_text("계약서"),
            "task: search result | query: 계약서"
        );
        assert_eq!(gemma.document_text("본문"), "title: none | text: 본문");
        assert_eq!(gemma.dim, 768);
        assert_eq!(
            gemma.choice(),
            Some(EmbedChoice {
                source: EmbedSource::Feature(Feature::EmbedGemma2),
                context: 2048,
                pooling: Some("mean".into())
            })
        );
        assert_eq!(lfm.query_text("계약"), "query: 계약");
        assert_eq!(lfm.document_text("본문"), "document: 본문");
        assert!(qwen.query_text("q").ends_with("\nQuery:q"));
        assert_eq!(qwen.document_text("본문"), "본문");
        assert_eq!(
            qwen.choice(),
            Some(EmbedChoice {
                source: EmbedSource::Feature(Feature::EmbedQwen3),
                context: 2048,
                pooling: Some("last".into())
            })
        );
    }

    #[test]
    fn the_question_reader_is_qwen_unless_gemma_is_picked() {
        let mut c = SearchConfig::default();
        assert_eq!(c.reader(), None, "off until the user picks a reader");
        c.read_questions_with_model = true;
        assert_eq!(c.reader(), Some(Feature::QueryQwen3));
        c.set_reader(Some(Feature::QueryGemma4));
        assert_eq!(c.reader(), Some(Feature::QueryGemma4));
        c.set_reader(None);
        assert_eq!(c.reader(), None);
        assert_eq!(
            c.question_reader,
            Feature::QueryGemma4.id(),
            "kept for next time"
        );
        c.set_reader(Some(Feature::QueryGemma4));
        // A file edited by hand: an unknown id or a model that is not a reader.
        for id in ["no-such-model", Feature::EmbedQwen3.id()] {
            c.question_reader = id.into();
            assert_eq!(c.reader(), Some(Feature::QueryQwen3), "{id}");
        }
        // A file from before the reader could be picked.
        let old: SearchConfig =
            serde_json::from_str(r#"{"read_questions_with_model":true}"#).unwrap();
        assert_eq!(old.reader(), Some(Feature::QueryQwen3));
    }

    /// An older scope name, or a value that is not a string, becomes this
    /// folder. The rest of the file still loads.
    #[test]
    fn an_old_search_scope_reads_as_this_folder() {
        for saved in ["ThisFolder", "WithChildren", "AllIndexed", "no-such-scope"] {
            let raw = format!(r#"{{"scope":"{saved}"}}"#);
            let c: SearchConfig = serde_json::from_str(&raw).unwrap();
            assert_eq!(c.scope, SearchScope::ThisFolder, "{saved}");
        }
        let missing: SearchConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(missing.scope, SearchScope::ThisFolder);
        for raw in [
            r#"{"scope":null}"#,
            r#"{"scope":{"old":true}}"#,
            r#"{"scope":1}"#,
        ] {
            let c: SearchConfig = serde_json::from_str(raw).unwrap();
            assert_eq!(c.scope, SearchScope::ThisFolder, "{raw}");
        }
        let cfg: crate::config::AppConfig =
            serde_json::from_str(r#"{"search":{"scope":"WithChildren"}}"#).unwrap();
        assert_eq!(cfg.search.scope, SearchScope::ThisFolder);
        let saved = serde_json::to_string(&SearchConfig::default()).unwrap();
        let back: SearchConfig = serde_json::from_str(&saved).unwrap();
        assert_eq!(back.scope, SearchScope::ThisFolder);
        let global = SearchConfig {
            scope: SearchScope::IndexedFolders,
            ..SearchConfig::default()
        };
        let saved = serde_json::to_string(&global).unwrap();
        assert!(saved.contains("IndexedFolders"));
        let back: SearchConfig = serde_json::from_str(&saved).unwrap();
        assert_eq!(back.scope, SearchScope::IndexedFolders);
        let cfg: crate::config::AppConfig =
            serde_json::from_str(r#"{"search":{"scope":"IndexedFolders"}}"#).unwrap();
        assert_eq!(cfg.search.scope, SearchScope::IndexedFolders);
        let cfg: crate::config::AppConfig =
            serde_json::from_str(r#"{"search":{"scope":"AllIndexed"}}"#).unwrap();
        assert_eq!(cfg.search.scope, SearchScope::ThisFolder);
    }

    /// Vectors are asked only of the server running the picked model: right after a
    /// change the old one may still answer.
    #[test]
    fn a_server_running_another_model_is_not_used() {
        let c = SearchConfig::default();
        let gemma = &c.embed_models[0];
        let qwen = &c.embed_models[1];
        assert!(gemma.runs_on(Some(Feature::EmbedGemma2), None));
        assert!(!gemma.runs_on(Some(Feature::EmbedQwen3), None));
        assert!(!gemma.runs_on(None, None));
        assert!(qwen.runs_on(Some(Feature::EmbedQwen3), None));
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.gguf"), dir.path().join("b.gguf"));
        std::fs::write(&a, b"model a").unwrap();
        std::fs::write(&b, b"model b").unwrap();
        let own = |p: &std::path::Path| EmbedModel {
            id: "my-model".into(),
            file: Some(p.to_path_buf()),
            ..EmbedModel::default()
        };
        let running_a = ModelFile::of(&a).unwrap();
        assert!(own(&a).runs_on(None, Some(&running_a)));
        assert!(!own(&a).runs_on(Some(Feature::EmbedGemma2), Some(&running_a)));
        assert!(!own(&a).runs_on(None, None));
        // Another file of the user's is another model.
        assert!(!own(&b).runs_on(None, Some(&running_a)));
        // So is the same name with other contents (size, or time).
        std::fs::write(&a, b"model a, again").unwrap();
        assert!(!own(&a).runs_on(None, Some(&running_a)));
        let same_size = ModelFile {
            modified: None,
            ..ModelFile::of(&a).unwrap()
        };
        assert!(!own(&a).runs_on(None, Some(&same_size)));
        // Another file put in its place with the same size and time (히나타, PR #35).
        let running_a = ModelFile::of(&a).unwrap();
        let time = running_a.modified.unwrap();
        let c = dir.path().join("c.gguf");
        std::fs::write(&c, b"model c, again").unwrap();
        let set_time = |p: &std::path::Path| {
            let f = std::fs::File::options().write(true).open(p).unwrap();
            f.set_modified(time).unwrap();
        };
        set_time(&c);
        std::fs::rename(&c, &a).unwrap();
        let swapped = ModelFile::of(&a).unwrap();
        assert_eq!(
            (swapped.size, swapped.modified),
            (running_a.size, running_a.modified)
        );
        #[cfg(any(unix, windows))]
        assert!(!own(&a).runs_on(None, Some(&running_a)));
        // Rewritten in place, size and time put back: its change time is not.
        #[cfg(any(unix, windows))]
        {
            let running_a = ModelFile::of(&a).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
            std::fs::write(&a, b"model d, again").unwrap();
            set_time(&a);
            let rewritten = ModelFile::of(&a).unwrap();
            assert_eq!(rewritten.modified, running_a.modified);
            assert!(!own(&a).runs_on(None, Some(&running_a)));
        }
        // An id that could not be read is not a different file when its change
        // time was read, so that alone does not restart the server. A failed
        // open (no change time) is not the same file (issue #43). A different
        // change time still is, and a different size still is (히나타, PR #36).
        let mut unknown = ModelFile::of(&a).unwrap();
        let change = unknown.node[3];
        unknown.node = [9, 9, 9, change];
        unknown.node_known = false;
        if change == 0 {
            // The volume reported change time 0 and the id could not be read.
            // That is still this file: size and modified time match.
            assert!(unknown.change_known);
            assert!(own(&a).runs_on(None, Some(&unknown)));
        } else {
            assert!(own(&a).runs_on(None, Some(&unknown)));
            unknown.node[3] = change.wrapping_add(1);
            assert!(!own(&a).runs_on(None, Some(&unknown)));
            unknown.node[3] = change;
        }
        let mut failed = unknown.clone();
        failed.node = [0; 4];
        failed.change_known = false;
        assert!(
            !own(&a).runs_on(None, Some(&failed)),
            "a failed open is not this file"
        );
        unknown.size = unknown.size.saturating_add(1);
        assert!(!own(&a).runs_on(None, Some(&unknown)));
        // Gone: not this model.
        std::fs::remove_file(&a).unwrap();
        assert!(!own(&a).runs_on(None, Some(&running_a)));
        assert!(!own(&a).runs_on(None, None));
        let unknown = EmbedModel {
            feature: Some("no-such-model".into()),
            ..EmbedModel::default()
        };
        assert!(!unknown.runs_on(None, None));
        assert!(!EmbedModel::default().runs_on(None, None));
    }

    #[test]
    fn a_saved_list_gets_missing_built_ins_back_and_keeps_own_entries() {
        let dir = tempfile::tempdir().unwrap();
        let own_path = dir.path().join("m.gguf");
        std::fs::write(&own_path, crate::gguf::minimal_header(3)).unwrap();
        let own = EmbedModel {
            id: "my-model".into(),
            file: Some(own_path),
            ..EmbedModel::default()
        };
        let mut c: SearchConfig = serde_json::from_str(&format!(
            r#"{{"embed_models":[{}],"embed_model":"my-model"}}"#,
            serde_json::to_string(&own).unwrap()
        ))
        .unwrap();
        c.ensure_builtins();
        let ids: Vec<&str> = c.embed_models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, [EGEMMA2_ID, QWEN3_ID, LFM_ID, "my-model"]);
        assert_eq!(c.selected().map(|m| m.id.as_str()), Some("my-model"));
        assert!(!c.read_questions_with_model);
        c.ensure_builtins();
        assert_eq!(c.embed_models.len(), 4);
    }

    #[test]
    fn a_config_file_from_before_search_gets_the_defaults() {
        let mut v = serde_json::to_value(crate::config::AppConfig::default()).unwrap();
        assert!(v.as_object_mut().unwrap().remove("search").is_some());
        let cfg: crate::config::AppConfig = serde_json::from_value(v).unwrap();
        assert_eq!(cfg.search, SearchConfig::default());
        let partial: SearchConfig = serde_json::from_str(r#"{"embed_model":"x"}"#).unwrap();
        assert_eq!(partial.embed_models, builtin_models());
    }

    #[test]
    fn bad_entries_are_reported_and_not_selected() {
        let dir = tempfile::tempdir().unwrap();
        let good_path = dir.path().join("x.gguf");
        std::fs::write(&good_path, crate::gguf::minimal_header(3)).unwrap();
        let good = EmbedModel {
            id: "x".into(),
            file: Some(good_path),
            ..EmbedModel::default()
        };
        assert_eq!(good.problem(), None);
        let cases = [
            EmbedModel {
                id: " ".into(),
                ..good.clone()
            },
            EmbedModel {
                dim: 0,
                ..good.clone()
            },
            EmbedModel {
                dim: 9000,
                ..good.clone()
            },
            EmbedModel {
                context: 100,
                ..good.clone()
            },
            EmbedModel {
                context: 40_000,
                ..good.clone()
            },
            EmbedModel {
                pooling: Some("max".into()),
                ..good.clone()
            },
            EmbedModel {
                file: Some("x.gguf".into()),
                ..good.clone()
            },
            EmbedModel {
                file: Some(dir.path().join("x.bin")),
                ..good.clone()
            },
            EmbedModel {
                feature: Some("script".into()),
                file: None,
                ..good.clone()
            },
            EmbedModel {
                feature: Some("embed-lfm".into()),
                ..good.clone()
            },
            EmbedModel {
                file: None,
                ..good.clone()
            },
        ];
        for m in cases {
            assert!(m.problem().is_some(), "{m:?}");
            let c = SearchConfig {
                embed_models: vec![m.clone()],
                embed_model: m.id.clone(),
                ..SearchConfig::default()
            };
            assert!(c.selected().is_none());
        }
    }

    #[test]
    fn a_user_model_problem_is_cached_until_the_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cached.gguf");
        std::fs::write(&path, crate::gguf::minimal_header(3)).unwrap();
        let model = EmbedModel {
            id: "cached".into(),
            file: Some(path.clone()),
            ..EmbedModel::default()
        };
        reset_problem_file_checks();
        assert_eq!(model.problem(), None);
        assert_eq!(problem_file_checks(), 1);
        assert_eq!(model.problem(), None);
        assert_eq!(
            problem_file_checks(),
            1,
            "the second frame reused the cache"
        );
        std::fs::write(&path, b"not a gguf header").unwrap();
        assert!(model.problem().is_some(), "a changed file is checked again");
        assert_eq!(problem_file_checks(), 2);
    }

    #[test]
    fn the_index_key_changes_with_what_the_vectors_depend_on() {
        let base = builtin_models().remove(0);
        let key = base.index_key().unwrap();
        assert!(key.starts_with("embeddinggemma-2@"));
        // The question prefix does not change stored vectors.
        let q = EmbedModel {
            query_prefix: "other".into(),
            ..base.clone()
        };
        assert_eq!(q.index_key().unwrap(), key);
        for changed in [
            EmbedModel {
                document_prefix: "d: ".into(),
                ..base.clone()
            },
            EmbedModel {
                dim: 512,
                ..base.clone()
            },
            EmbedModel {
                context: 1024,
                ..base.clone()
            },
            EmbedModel {
                pooling: None,
                ..base.clone()
            },
            EmbedModel {
                feature: Some("embed-lfm".into()),
                ..base.clone()
            },
            EmbedModel {
                id: "other".into(),
                ..base.clone()
            },
        ] {
            assert_ne!(changed.index_key().unwrap(), key, "{changed:?}");
        }
        // The pinned file's checksum counts (Elektro, PR #33 question 2): a file
        // pinned again under the same id makes the vectors again.
        let m = crate::llm::manifest::Manifest::pinned();
        let spec = m.feature(Feature::EmbedGemma2).unwrap();
        let sha = &spec
            .files
            .iter()
            .find(|a| a.kind == crate::llm::manifest::ArtifactKind::Model)
            .unwrap()
            .sha256;
        assert_eq!(base.key_with(sha).unwrap(), key);
        assert_ne!(base.key_with("0123").unwrap(), key);
    }

    #[test]
    fn the_index_key_changes_with_the_model_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("own.gguf");
        std::fs::write(&p, b"GGUF one").unwrap();
        let own = EmbedModel {
            feature: None,
            file: Some(p.clone()),
            ..builtin_models().remove(0)
        };
        let key = own.index_key().unwrap();
        assert_eq!(own.index_key().unwrap(), key, "the same file, the same key");
        std::fs::write(&p, b"GGUF other model").unwrap();
        let bigger = own.index_key().unwrap();
        assert_ne!(bigger, key);
        // Same size, another time.
        let f = std::fs::File::options().write(true).open(&p).unwrap();
        f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(86_400))
            .unwrap();
        assert_ne!(own.index_key().unwrap(), bigger);
        // Another model with the same size and time, at the start or the end.
        let big = |at: Option<usize>| {
            let mut b = vec![7u8; 3 << 20];
            if let Some(at) = at {
                b[at] = 8;
            }
            std::fs::write(&p, b).unwrap();
            let f = std::fs::File::options().write(true).open(&p).unwrap();
            f.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(86_400))
                .unwrap();
            own.index_key().unwrap()
        };
        let same = big(None);
        assert_eq!(big(None), same);
        assert_ne!(big(Some(1)), same);
        assert_ne!(big(Some((3 << 20) - 1)), same);
        // There, but not readable: not a new key. Restored, it is this file's key again.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let current = own.index_key().unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o000)).unwrap();
            if crate::test_perm::skip_unless_unreadable(
                &p,
                "the_index_key_changes_with_the_model_file",
            ) {
                assert_eq!(own.index_key(), None);
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
                assert_eq!(own.index_key().unwrap(), current);
            } else {
                std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
            }
        }
    }

    #[test]
    fn documents_are_cut_into_overlapping_pieces() {
        assert!(chunks("").is_empty());
        assert!(chunks("   \n ").is_empty());
        assert_eq!(chunks("짧은 글"), ["짧은 글"]);
        let words: String = (0..400).map(|i| format!("단어{i} ")).collect();
        let pieces = chunks(&words);
        assert!(pieces.len() > 1);
        for p in &pieces {
            assert!(p.chars().count() <= CHUNK_CHARS, "{}", p.chars().count());
            // Cut at a space: every piece starts and ends with a whole word.
            assert!(
                p.starts_with("단어") && p.ends_with(|c: char| c.is_ascii_digit()),
                "{p}"
            );
        }
        // Neighbouring pieces share text.
        let tail: String = pieces[0]
            .chars()
            .rev()
            .take(20)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        assert!(pieces[1].contains(tail.trim()), "{tail}");
        // Text without spaces is cut anyway, and long text stops at the cap.
        let solid = "가".repeat(CHUNK_CHARS * 100);
        let pieces = chunks(&solid);
        assert_eq!(pieces.len(), MAX_CHUNKS);
        assert_eq!(pieces[0].chars().count(), CHUNK_CHARS);
    }
}
