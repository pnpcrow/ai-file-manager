//! The search worker of one folder: keeps the index up to date on its own thread
//! (file watcher with a debouncer, plus a size-and-time scan at start), embeds files
//! when a meaning-search model is picked, and answers questions. Local only.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::extract::ExtractError;
use super::index::{FolderIndex, Hit, PendingRead, Update};
use super::models::EmbedModel;
use super::query::{parse, today};
use super::tokenize::Morph;
use super::{intent, query::SearchIntent};
use crate::ai_connection::ChatRequest;

/// Files read between two commits while catching up.
const COMMIT_EVERY: usize = 64;
const COMMIT_AFTER: Duration = Duration::from_secs(2);
/// After the model fails, embedding waits this long before trying again.
const EMBED_BACKOFF: Duration = Duration::from_secs(60);
/// Results returned per question.
pub const MAX_HITS: usize = 200;
/// File events are gathered for this long before they are handled.
const DEBOUNCE: Duration = Duration::from_secs(2);

/// The models search may use; local only.
pub trait Models: Send + Sync {
    /// One vector per text. `for_question` is a search question (wait less).
    fn embed(&self, texts: &[String], for_question: bool) -> Result<Vec<Vec<f32>>, String>;
    /// The question-reading model's answer.
    fn read_question(&self, req: &ChatRequest) -> Result<String, String>;
}

/// The models of the local AI server.
pub struct LocalModels {
    pub layout: crate::llm::store::Layout,
}

impl Models for LocalModels {
    fn embed(&self, texts: &[String], for_question: bool) -> Result<Vec<Vec<f32>>, String> {
        use crate::ai_connection::AiEndpoint;
        use crate::llm::launch::Role;
        let sup = crate::llm::supervisor::for_layout(&self.layout);
        let ep = if for_question {
            sup.endpoint_within(Role::Embed, Duration::from_secs(15))
        } else {
            sup.endpoint(Role::Embed)
        }
        .map_err(|e| e.message(true))?;
        ep.embeddings(texts).map_err(|e| e.to_string())
    }

    fn read_question(&self, req: &ChatRequest) -> Result<String, String> {
        use crate::ai_connection::AiEndpoint;
        use crate::llm::launch::Role;
        let sup = crate::llm::supervisor::for_layout(&self.layout);
        let ep = sup
            .endpoint_within(Role::Extract, Duration::from_secs(3))
            .map_err(|e| e.message(true))?;
        ep.with_timeout(Duration::from_secs(8))
            .chat(req)
            .map_err(|e| e.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Phase {
    #[default]
    Opening,
    /// Reading files' text.
    Reading {
        done: usize,
        total: usize,
    },
    /// Making vectors with the meaning-search model.
    Embedding {
        done: usize,
        total: usize,
    },
    Ready,
    /// The index cannot be opened.
    Failed(String),
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub phase: Phase,
    pub files: usize,
    /// The folder has more than [`super::index::MAX_FILES`] files.
    pub truncated: bool,
    pub has_dictionary: bool,
    pub vectors: usize,
    /// The vector limit is reached; later files are found by words only.
    pub vectors_full: bool,
    /// The last error from the meaning-search model.
    pub embed_error: Option<String>,
    /// The folder is not watched for changes (it is read again at the next start).
    pub watch_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Meaning {
    /// Results include meaning search.
    Used,
    /// No model is picked.
    Off,
    /// The model could not answer; results are by words only.
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct Answer {
    pub id: u64,
    pub question: String,
    pub intent: SearchIntent,
    pub hits: Vec<Hit>,
    pub meaning: Meaning,
    /// The question-reading model added to the rules' reading.
    pub model_read: bool,
    pub took: Duration,
}

#[derive(Debug, Clone)]
pub struct Settings {
    pub root: PathBuf,
    /// `<data folder>/search`.
    pub search_root: PathBuf,
    /// The unpacked Korean dictionary, when installed.
    pub dictionary: Option<PathBuf>,
    pub model: Option<EmbedModel>,
    pub read_questions: bool,
}

enum Cmd {
    Search {
        id: u64,
        question: String,
    },
    SetModel(Option<EmbedModel>),
    ReadQuestions(bool),
    Changed(Vec<PathBuf>),
    Rescan,
    /// What the child process reading [`Todo::in_child`] gave.
    Read(Result<String, ExtractError>),
    Stop,
}

#[derive(Default)]
struct Shared {
    status: Status,
    answer: Option<Answer>,
}

pub struct Engine {
    root: PathBuf,
    tx: Sender<Cmd>,
    shared: Arc<Mutex<Shared>>,
}

impl Engine {
    /// Starts the worker. `wake` is called when the status or an answer changes.
    pub fn start(
        settings: Settings,
        models: Arc<dyn Models>,
        wake: Arc<dyn Fn() + Send + Sync>,
    ) -> Engine {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let root = settings.root.clone();
        let w = Worker {
            settings,
            models,
            wake,
            shared: shared.clone(),
            tx: tx.clone(),
        };
        std::thread::Builder::new()
            .name("aifm-search".into())
            .spawn(move || w.run(rx))
            .ok();
        Engine { root, tx, shared }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn search(&self, id: u64, question: &str) {
        let _ = self.tx.send(Cmd::Search {
            id,
            question: question.to_string(),
        });
    }

    pub fn set_model(&self, model: Option<EmbedModel>) {
        let _ = self.tx.send(Cmd::SetModel(model));
    }

    pub fn set_read_questions(&self, on: bool) {
        let _ = self.tx.send(Cmd::ReadQuestions(on));
    }

    /// Compares the whole folder again.
    pub fn rescan(&self) {
        let _ = self.tx.send(Cmd::Rescan);
    }

    pub fn status(&self) -> Status {
        self.lock().status.clone()
    }

    /// The latest answer, once.
    pub fn take_answer(&self) -> Option<Answer> {
        self.lock().answer.take()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Stop);
    }
}

struct Worker {
    settings: Settings,
    models: Arc<dyn Models>,
    wake: Arc<dyn Fn() + Send + Sync>,
    shared: Arc<Mutex<Shared>>,
    tx: Sender<Cmd>,
}

/// What the worker has left to do.
#[derive(Default)]
struct Todo {
    read: BTreeSet<String>,
    read_total: usize,
    embed: Vec<String>,
    embed_total: usize,
    embed_after: Option<Instant>,
    uncommitted: usize,
    last_commit: Option<Instant>,
    /// The file a child process is reading, on a thread of its own that sends
    /// [`Cmd::Read`]: questions are answered meanwhile.
    in_child: Option<PendingRead>,
}

/// Whether a watcher event can change a file. Opening, reading and closing do not;
/// events of unknown kind (`Any`, `Other`: some watchers, macOS's when it lost
/// track) may, and an unchanged file costs only a look at its size and times.
fn changes_files(kind: &notify_debouncer_full::notify::EventKind) -> bool {
    use notify_debouncer_full::notify::EventKind;
    !matches!(kind, EventKind::Access(_))
}

impl Worker {
    fn set_status(&self, f: impl FnOnce(&mut Status)) {
        let mut g = self.shared.lock().unwrap_or_else(|p| p.into_inner());
        let before = g.status.clone();
        f(&mut g.status);
        let changed = g.status != before;
        drop(g);
        if changed {
            (self.wake)();
        }
    }

    /// Opens the index; a worker for the same folder that is still closing holds
    /// it for a moment, so this tries again for a while.
    fn open(&self) -> Result<FolderIndex, String> {
        let dir = super::index::folder_dir(&self.settings.search_root, &self.settings.root);
        let morph = self
            .settings
            .dictionary
            .as_deref()
            .and_then(|d| Morph::load(d).ok());
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            match FolderIndex::open(&self.settings.root, &dir, morph.clone()) {
                Ok(ix) => return Ok(ix),
                Err(e) if Instant::now() > deadline => return Err(e),
                Err(_) => std::thread::sleep(Duration::from_millis(250)),
            }
        }
    }

    fn watch(&self) -> Result<impl Drop, String> {
        use notify_debouncer_full::notify::RecursiveMode;
        use notify_debouncer_full::{new_debouncer, DebounceEventResult};
        let tx = self.tx.clone();
        let mut d = new_debouncer(DEBOUNCE, None, move |res: DebounceEventResult| match res {
            Ok(events) => {
                if events.iter().any(|e| e.need_rescan()) {
                    let _ = tx.send(Cmd::Rescan);
                }
                // Only what changes a file. Linux reports opening and reading too (our
                // own reads among them), which would read every file again forever.
                let paths: Vec<PathBuf> = events
                    .into_iter()
                    .filter(|e| changes_files(&e.event.kind))
                    .flat_map(|e| e.event.paths)
                    .collect();
                if !paths.is_empty() {
                    let _ = tx.send(Cmd::Changed(paths));
                }
            }
            Err(_) => {
                let _ = tx.send(Cmd::Rescan);
            }
        })
        .map_err(|e| e.to_string())?;
        d.watch(&self.settings.root, RecursiveMode::Recursive)
            .map_err(|e| e.to_string())?;
        Ok(d)
    }

    fn run(mut self, rx: Receiver<Cmd>) {
        let mut ix = match self.open() {
            Ok(ix) => ix,
            Err(e) => {
                self.set_status(|s| s.phase = Phase::Failed(e));
                return;
            }
        };
        let _ = ix.set_model(self.settings.model.as_ref());
        let _watcher = match self.watch() {
            Ok(w) => Some(w),
            Err(e) => {
                self.set_status(|s| s.watch_error = Some(e));
                None
            }
        };
        let has_dictionary = ix.has_morph();
        self.set_status(|s| s.has_dictionary = has_dictionary);
        let mut todo = Todo::default();
        self.rescan(&mut ix, &mut todo);
        loop {
            // Questions and changes first.
            loop {
                match rx.try_recv() {
                    Ok(Cmd::Stop) | Err(mpsc::TryRecvError::Disconnected) => {
                        let _ = ix.commit();
                        return;
                    }
                    Ok(cmd) => self.handle(cmd, &mut ix, &mut todo),
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
            if self.step(&mut ix, &mut todo) {
                continue;
            }
            if todo.in_child.is_none() {
                self.commit(&mut ix, &mut todo);
                self.publish(&ix, Phase::Ready);
            }
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(Cmd::Stop) | Err(RecvTimeoutError::Disconnected) => {
                    let _ = ix.commit();
                    return;
                }
                Ok(cmd) => self.handle(cmd, &mut ix, &mut todo),
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    fn publish(&self, ix: &FolderIndex, phase: Phase) {
        let (files, vectors, full) = (ix.file_count(), ix.vector_count(), ix.vectors_full());
        self.set_status(|s| {
            s.phase = phase;
            s.files = files;
            s.vectors = vectors;
            s.vectors_full = full;
        });
    }

    fn rescan(&self, ix: &mut FolderIndex, todo: &mut Todo) {
        let c = ix.scan();
        let truncated = c.truncated;
        self.set_status(|s| s.truncated = truncated);
        // Files gone first (no reading): they make room under the file cap for the
        // new files the scan counted on.
        for r in &c.removed {
            let _ = ix.update(r);
            todo.uncommitted += 1;
        }
        // The file being read is recorded when its reader answers.
        let reading = todo.in_child.as_ref().map(|p| p.rel().to_string());
        todo.read.extend(
            c.changed
                .into_iter()
                .filter(|r| Some(r) != reading.as_ref()),
        );
        todo.read_total = todo.read.len();
    }

    fn commit(&self, ix: &mut FolderIndex, todo: &mut Todo) {
        if todo.uncommitted > 0 {
            let _ = ix.commit();
            todo.uncommitted = 0;
        }
        todo.last_commit = Some(Instant::now());
    }

    /// Does one piece of work; false when there is none (or a child process is
    /// reading: its answer comes as [`Cmd::Read`]).
    fn step(&mut self, ix: &mut FolderIndex, todo: &mut Todo) -> bool {
        if todo.in_child.is_some() {
            return false;
        }
        if let Some(rel) = todo.read.pop_first() {
            if let Ok(Update::InChild(pending, child)) = ix.start_update(&rel) {
                let tx = self.tx.clone();
                let started = std::thread::Builder::new()
                    .name("aifm-reader".into())
                    .spawn(move || {
                        let _ = tx.send(Cmd::Read(child.run()));
                    });
                if started.is_ok() {
                    todo.in_child = Some(pending);
                    return true;
                }
                let e = ExtractError::NoReader("no thread to wait for it".into());
                let _ = ix.finish_update(pending, Err(e));
            }
            self.read_one(ix, todo);
            return true;
        }
        let Some(model) = self.settings.model.clone() else {
            return false;
        };
        if todo.embed_after.is_some_and(|t| Instant::now() < t) || ix.vectors_full() {
            return false;
        }
        if todo.embed.is_empty() {
            return false;
        }
        let rel = todo.embed.pop().expect("not empty");
        let models = self.models.clone();
        let mut embed = |t: &[String]| models.embed(t, false);
        match ix.embed_file(&rel, &model, &mut embed) {
            Ok(_) => self.set_status(|s| s.embed_error = None),
            Err(e) => {
                todo.embed_after = Some(Instant::now() + EMBED_BACKOFF);
                // Try the rest later; the failed file waits until it changes.
                todo.embed = ix.pending_embeddings();
                todo.embed.reverse();
                self.set_status(|s| s.embed_error = Some(e));
            }
        }
        todo.uncommitted += 1;
        if todo.uncommitted >= COMMIT_EVERY / 4 || todo.embed.is_empty() {
            self.commit(ix, todo);
        }
        let done = todo.embed_total.saturating_sub(todo.embed.len());
        self.publish(
            ix,
            Phase::Embedding {
                done,
                total: todo.embed_total,
            },
        );
        true
    }

    /// After one file is read (or forgotten).
    fn read_one(&self, ix: &mut FolderIndex, todo: &mut Todo) {
        todo.uncommitted += 1;
        let due = todo.last_commit.is_none_or(|t| t.elapsed() > COMMIT_AFTER);
        if todo.uncommitted >= COMMIT_EVERY || due {
            self.commit(ix, todo);
        }
        let done = todo.read_total.saturating_sub(todo.read.len());
        self.publish(
            ix,
            Phase::Reading {
                done,
                total: todo.read_total,
            },
        );
        if todo.read.is_empty() {
            self.commit(ix, todo);
            // Files read: what is left to embed.
            todo.embed = ix.pending_embeddings();
            todo.embed.reverse();
            todo.embed_total = todo.embed.len();
        }
    }

    fn handle(&mut self, cmd: Cmd, ix: &mut FolderIndex, todo: &mut Todo) {
        match cmd {
            Cmd::Search { id, question } => {
                self.commit(ix, todo);
                let answer = self.answer(ix, id, &question);
                self.shared.lock().unwrap_or_else(|p| p.into_inner()).answer = Some(answer);
                (self.wake)();
            }
            Cmd::SetModel(m) => {
                self.commit(ix, todo);
                self.settings.model = m;
                let _ = ix.set_model(self.settings.model.as_ref());
                todo.embed = ix.pending_embeddings();
                todo.embed.reverse();
                todo.embed_total = todo.embed.len();
                todo.embed_after = None;
                self.set_status(|s| s.embed_error = None);
                self.publish(ix, Phase::Ready);
            }
            Cmd::ReadQuestions(on) => self.settings.read_questions = on,
            Cmd::Rescan => self.rescan(ix, todo),
            Cmd::Changed(paths) => {
                for p in paths {
                    let Some(rel) = ix.rel(&p) else {
                        continue;
                    };
                    if ix.skipped(&rel) || ix.is_current(&rel) {
                        continue;
                    }
                    // Not `is_dir`: that follows a link out of the folder.
                    if std::fs::symlink_metadata(&p).is_ok_and(|m| m.is_dir()) {
                        // A folder moved in: its files.
                        for e in walkdir::WalkDir::new(&p)
                            .follow_links(false)
                            .follow_root_links(false)
                            .into_iter()
                            .flatten()
                            .filter(|e| e.file_type().is_file())
                        {
                            if let Some(r) = ix.rel(e.path()).filter(|r| !ix.skipped(r)) {
                                todo.read.insert(r);
                            }
                        }
                    } else {
                        todo.read.insert(rel);
                    }
                }
                todo.read_total = todo.read.len();
            }
            Cmd::Read(read) => {
                if let Some(pending) = todo.in_child.take() {
                    let _ = ix.finish_update(pending, read);
                    self.read_one(ix, todo);
                }
            }
            Cmd::Stop => {}
        }
    }

    fn answer(&self, ix: &FolderIndex, id: u64, question: &str) -> Answer {
        let started = Instant::now();
        let today = today();
        let mut intent = parse(question, today);
        let mut model_read = false;
        if self.settings.read_questions && intent::worth_asking(&intent, question) {
            if let Ok(text) = self.models.read_question(&intent::request(question, today)) {
                if let Ok(merged) = intent::merge(&intent, &text, question, today) {
                    model_read = merged.by_model.any();
                    intent = merged.intent;
                }
            }
        }
        let semantic = if intent.semantic_text.trim().is_empty() {
            None
        } else {
            self.settings.model.as_ref()
        };
        let (vector, meaning) = match semantic {
            None => (None, Meaning::Off),
            Some(m) => match self
                .models
                .embed(&[m.query_text(&intent.semantic_text)], true)
            {
                Ok(mut v) if v.len() == 1 && v[0].len() == m.dim as usize => {
                    (Some(v.remove(0)), Meaning::Used)
                }
                Ok(v) if v.len() == 1 => (
                    None,
                    Meaning::Failed(format!(
                        "the model gave vectors of {} numbers, not {}",
                        v[0].len(),
                        m.dim
                    )),
                ),
                Ok(_) => (None, Meaning::Failed("no vector".into())),
                Err(e) => (None, Meaning::Failed(e)),
            },
        };
        let hits = ix
            .search(&intent, vector.as_deref(), MAX_HITS)
            .unwrap_or_default();
        Answer {
            id,
            question: question.to_string(),
            intent,
            hits,
            meaning,
            model_read,
            took: started.elapsed(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    /// Puts texts about cats, money and meetings on their own axes; the rest on a fourth.
    struct Fake {
        fail: AtomicBool,
        embeds: AtomicUsize,
        reads: AtomicUsize,
        reading: String,
    }

    impl Fake {
        fn new(reading: &str) -> Arc<Fake> {
            Arc::new(Fake {
                fail: AtomicBool::new(false),
                embeds: AtomicUsize::new(0),
                reads: AtomicUsize::new(0),
                reading: reading.into(),
            })
        }
    }

    impl Models for Fake {
        fn embed(&self, texts: &[String], _q: bool) -> Result<Vec<Vec<f32>>, String> {
            self.embeds.fetch_add(1, Ordering::SeqCst);
            if self.fail.load(Ordering::SeqCst) {
                return Err("model down".into());
            }
            Ok(texts
                .iter()
                .map(|t| {
                    let mut v = vec![0.0f32; 4];
                    let axis = if ["고양이", "반려묘", "cat"].iter().any(|w| t.contains(w)) {
                        0
                    } else if ["예산", "돈", "budget"].iter().any(|w| t.contains(w)) {
                        1
                    } else if t.contains("회의") {
                        2
                    } else {
                        3
                    };
                    v[axis] = 1.0;
                    v
                })
                .collect())
        }

        fn read_question(&self, _req: &ChatRequest) -> Result<String, String> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            Ok(self.reading.clone())
        }
    }

    fn model() -> EmbedModel {
        let mut m = super::super::models::builtin_models().remove(0);
        m.dim = 4;
        m
    }

    /// At the file cap, a file gone and a new one that sorts before it, found in one
    /// scan: the gone file makes room first, so the new one is read in the same pass
    /// (not only at the next scan).
    #[test]
    fn a_gone_file_makes_room_for_a_new_one_in_the_same_pass() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("folder");
        std::fs::create_dir_all(&root).unwrap();
        for name in ["b.txt", "c.txt", "d.txt"] {
            std::fs::write(root.join(name), "x").unwrap();
        }
        let (tx, _rx) = mpsc::channel();
        let mut w = Worker {
            settings: Settings {
                root: root.clone(),
                search_root: tmp.path().join("search"),
                dictionary: None,
                model: None,
                read_questions: false,
            },
            models: Fake::new(""),
            wake: Arc::new(|| {}),
            shared: Arc::new(Mutex::new(Shared::default())),
            tx,
        };
        let mut ix = w.open().unwrap();
        ix.set_max_files(3);
        let mut todo = Todo::default();
        w.rescan(&mut ix, &mut todo);
        while w.step(&mut ix, &mut todo) {}
        assert_eq!(ix.file_count(), 3);
        std::fs::remove_file(root.join("d.txt")).unwrap();
        std::fs::write(root.join("a.txt"), "newcomer").unwrap();
        w.rescan(&mut ix, &mut todo);
        while w.step(&mut ix, &mut todo) {}
        assert!(ix.entry("a.txt").is_some());
        assert!(ix.entry("d.txt").is_none());
        assert_eq!(ix.file_count(), 3);
    }

    /// A worker, and what it is sent (the answers of child reads).
    fn worker(root: &Path, search: PathBuf) -> (Worker, Receiver<Cmd>) {
        let (tx, rx) = mpsc::channel();
        let w = Worker {
            settings: Settings {
                root: root.to_path_buf(),
                search_root: search,
                dictionary: None,
                model: None,
                read_questions: false,
            },
            models: Fake::new(""),
            wake: Arc::new(|| {}),
            shared: Arc::new(Mutex::new(Shared::default())),
            tx,
        };
        (w, rx)
    }

    /// Works until nothing is left, taking the answers of child reads as they come.
    fn drain(w: &mut Worker, ix: &mut FolderIndex, todo: &mut Todo, rx: &Receiver<Cmd>) {
        loop {
            while w.step(ix, todo) {}
            if todo.in_child.is_none() {
                return;
            }
            let cmd = rx.recv_timeout(Duration::from_secs(30)).expect("an answer");
            w.handle(cmd, ix, todo);
        }
    }

    /// A PDF that hangs its reader costs only its timeout: questions are answered
    /// while it is read, the other files are read, and it is found by name only
    /// until a later scan tries it again.
    #[test]
    fn a_slow_pdf_does_not_hold_back_other_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("folder");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("0-slow.pdf"), "%TEST-HANG").unwrap();
        for name in ["a.txt", "b.txt"] {
            std::fs::write(root.join(name), "words").unwrap();
        }
        let (mut w, rx) = worker(&root, tmp.path().join("search"));
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.rescan(&mut ix, &mut todo);
        let started = Instant::now();
        assert!(w.step(&mut ix, &mut todo));
        assert_eq!(todo.in_child.as_ref().map(|p| p.rel()), Some("0-slow.pdf"));
        w.handle(
            Cmd::Search {
                id: 7,
                question: "slow".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "not kept waiting"
        );
        let answer = w.shared.lock().unwrap().answer.take().expect("answered");
        assert_eq!(answer.id, 7);
        // A rescan meanwhile does not queue the file being read.
        w.rescan(&mut ix, &mut todo);
        assert!(!todo.read.contains("0-slow.pdf"));
        drain(&mut w, &mut ix, &mut todo, &rx);
        assert!(started.elapsed() < Duration::from_secs(15));
        for name in ["a.txt", "b.txt"] {
            assert_eq!(
                ix.entry(name).unwrap().text,
                super::super::index::Text::Read(5),
                "{name}"
            );
        }
        let slow = ix.entry("0-slow.pdf").unwrap();
        assert!(
            matches!(
                slow.text,
                super::super::index::Text::Later { timeouts: 1, .. }
            ),
            "{slow:?}"
        );
    }

    /// A watcher event for a file the index has as it is (a read, say) reads nothing.
    #[test]
    fn an_event_for_an_unchanged_file_reads_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("folder");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.txt"), "words").unwrap();
        let (mut w, _rx) = worker(&root, tmp.path().join("search"));
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.rescan(&mut ix, &mut todo);
        while w.step(&mut ix, &mut todo) {}
        w.handle(Cmd::Changed(vec![root.join("a.txt")]), &mut ix, &mut todo);
        assert!(todo.read.is_empty());
        std::fs::write(root.join("a.txt"), "other words").unwrap();
        w.handle(Cmd::Changed(vec![root.join("a.txt")]), &mut ix, &mut todo);
        assert_eq!(todo.read.len(), 1);
    }

    /// Opening, reading and closing files are not changes; making, writing, renaming
    /// and removing are, and so are events of unknown kind.
    #[test]
    fn only_changes_to_files_count() {
        use notify_debouncer_full::notify::event::{
            AccessKind, AccessMode, CreateKind, ModifyKind, RemoveKind, RenameMode,
        };
        use notify_debouncer_full::notify::EventKind;
        assert!(!changes_files(&EventKind::Access(AccessKind::Open(
            AccessMode::Any
        ))));
        assert!(!changes_files(&EventKind::Access(AccessKind::Close(
            AccessMode::Read
        ))));
        assert!(changes_files(&EventKind::Any));
        assert!(changes_files(&EventKind::Other));
        assert!(changes_files(&EventKind::Create(CreateKind::File)));
        assert!(changes_files(&EventKind::Modify(ModifyKind::Any)));
        assert!(changes_files(&EventKind::Modify(ModifyKind::Name(
            RenameMode::Both
        ))));
        assert!(changes_files(&EventKind::Remove(RemoveKind::File)));
    }

    fn wait(e: &Engine, what: &str, ok: impl Fn(&Status) -> bool) -> Status {
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            let s = e.status();
            if ok(&s) {
                return s;
            }
            assert!(Instant::now() < until, "waiting for {}: {:?}", what, s);
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn ask(e: &Engine, id: u64, q: &str) -> Answer {
        e.search(id, q);
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(a) = e.take_answer() {
                assert_eq!(a.id, id);
                return a;
            }
            assert!(Instant::now() < until, "no answer to {}", q);
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Paths under the folder, with `/`.
    fn names(a: &Answer) -> Vec<String> {
        a.hits
            .iter()
            .map(|h| {
                let rel = h
                    .path
                    .components()
                    .rev()
                    .take_while(|c| c.as_os_str() != "docs");
                let parts: Vec<String> = rel
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect();
                parts.into_iter().rev().collect::<Vec<_>>().join("/")
            })
            .collect()
    }

    struct Setup {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        data: PathBuf,
    }

    fn setup() -> Setup {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("docs");
        let data = tmp.path().join("search");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join("pets.txt"), "우리 집 고양이 사진 정리").unwrap();
        std::fs::write(root.join("sub/money.md"), "# 2026 예산 계획\n분기별 지출").unwrap();
        std::fs::write(root.join("notes.txt"), "회의록: 다음 주 일정").unwrap();
        Setup {
            _tmp: tmp,
            root,
            data,
        }
    }

    fn start(s: &Setup, model: Option<EmbedModel>, fake: Arc<Fake>, read: bool) -> Engine {
        Engine::start(
            Settings {
                root: s.root.clone(),
                search_root: s.data.clone(),
                dictionary: None,
                model,
                read_questions: read,
            },
            fake,
            Arc::new(|| {}),
        )
    }

    /// Once everything is embedded, the folder stays quiet: reading files (the
    /// engine's own reads among them) does not make it read and embed them again.
    #[test]
    fn idle_embedding_call_count_does_not_grow() {
        let s = setup();
        let fake = Fake::new("");
        let e = start(&s, Some(model()), fake.clone(), false);
        wait(&e, "embedded", |st| {
            st.phase == Phase::Ready && st.vectors == 3
        });
        let calls = fake.embeds.load(Ordering::SeqCst);
        for name in ["pets.txt", "notes.txt", "sub/money.md"] {
            std::fs::read(s.root.join(name)).unwrap();
        }
        std::thread::sleep(DEBOUNCE * 3);
        assert_eq!(fake.embeds.load(Ordering::SeqCst), calls);
        let st = e.status();
        assert_eq!((st.phase, st.vectors), (Phase::Ready, 3));
    }

    #[test]
    fn files_are_found_by_words_and_by_meaning() {
        let s = setup();
        let fake = Fake::new("{}");
        let e = start(&s, Some(model()), fake.clone(), false);
        let st = wait(&e, "vectors", |s| s.phase == Phase::Ready && s.vectors == 3);
        assert_eq!(st.files, 3);
        let a = ask(&e, 1, "예산");
        assert_eq!(names(&a)[0], "sub/money.md");
        assert!(a.hits[0].by_words);
        assert_eq!(a.meaning, Meaning::Used);
        // No shared word: found by meaning only.
        let a = ask(&e, 2, "반려묘");
        assert_eq!(names(&a)[0], "pets.txt");
        assert!(a.hits[0].by_meaning && !a.hits[0].by_words);
    }

    #[test]
    fn without_a_model_or_when_it_fails_words_still_work() {
        let s = setup();
        let fake = Fake::new("{}");
        let e = start(&s, None, fake.clone(), false);
        wait(&e, "read", |s| s.phase == Phase::Ready && s.files == 3);
        let a = ask(&e, 1, "고양이");
        assert_eq!(a.meaning, Meaning::Off);
        assert_eq!(names(&a), vec!["pets.txt"]);
        assert_eq!(fake.embeds.load(Ordering::SeqCst), 0);
        // A model that fails: words only, said so.
        fake.fail.store(true, Ordering::SeqCst);
        e.set_model(Some(model()));
        let st = wait(&e, "error", |s| s.embed_error.is_some());
        assert_eq!(st.vectors, 0);
        // One failure waits out the backoff instead of trying every file.
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(fake.embeds.load(Ordering::SeqCst), 1);
        let a = ask(&e, 2, "고양이");
        assert!(matches!(a.meaning, Meaning::Failed(_)), "{:?}", a.meaning);
        assert_eq!(names(&a), vec!["pets.txt"]);
    }

    #[test]
    fn a_model_of_another_length_is_an_error_not_ready() {
        let s = setup();
        let mut m = model();
        m.dim = 8;
        let e = start(&s, Some(m), Fake::new("{}"), false);
        let st = wait(&e, "error", |s| s.embed_error.is_some());
        assert!(st.embed_error.unwrap().contains("4 numbers, not 8"));
        assert_eq!(st.vectors, 0);
        assert!(matches!(ask(&e, 1, "고양이").meaning, Meaning::Failed(_)));
    }

    #[test]
    fn changes_on_disk_are_picked_up() {
        let s = setup();
        let e = start(&s, None, Fake::new("{}"), false);
        wait(&e, "read", |s| s.phase == Phase::Ready && s.files == 3);
        std::fs::write(s.root.join("new.txt"), "새로 만든 견적서").unwrap();
        std::fs::remove_file(s.root.join("notes.txt")).unwrap();
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let a = ask(&e, 1, "견적서");
            let gone = ask(&e, 2, "회의록");
            if names(&a) == vec!["new.txt"] && gone.hits.is_empty() {
                break;
            }
            assert!(Instant::now() < until, "{:?} {:?}", names(&a), names(&gone));
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_folder_is_not_followed_out_of_the_folder() {
        let s = setup();
        let outside = s._tmp.path().join("outside");
        std::fs::create_dir_all(outside.join("deep")).unwrap();
        std::fs::write(outside.join("secret.txt"), "zebrasecret").unwrap();
        std::fs::write(outside.join("deep/secret2.txt"), "quokkasecret").unwrap();
        let e = start(&s, None, Fake::new("{}"), false);
        wait(&e, "read", |s| s.phase == Phase::Ready && s.files == 3);
        std::os::unix::fs::symlink(&outside, s.root.join("linkdir")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret.txt"), s.root.join("link.txt")).unwrap();
        // A file made after the links: once it is found, the links were seen too.
        std::fs::write(s.root.join("later.txt"), "wombatmarker").unwrap();
        let until = Instant::now() + Duration::from_secs(20);
        while ask(&e, 1, "wombatmarker").hits.is_empty() {
            assert!(Instant::now() < until, "the new file was not seen");
            std::thread::sleep(Duration::from_millis(200));
        }
        std::thread::sleep(Duration::from_secs(2));
        for (id, q) in [(2, "zebrasecret"), (3, "quokkasecret")] {
            assert!(ask(&e, id, q).hits.is_empty(), "{q} found through a link");
        }
        e.rescan();
        std::thread::sleep(Duration::from_millis(500));
        wait(&e, "rescan", |s| s.phase == Phase::Ready);
        for (id, q) in [(4, "zebrasecret"), (5, "quokkasecret")] {
            assert!(ask(&e, id, q).hits.is_empty(), "{q} found after a rescan");
        }
        assert_eq!(e.status().files, 4);
    }

    #[test]
    fn a_restart_reads_only_what_changed() {
        let s = setup();
        let fake = Fake::new("{}");
        let e = start(&s, Some(model()), fake.clone(), false);
        wait(&e, "vectors", |s| s.phase == Phase::Ready && s.vectors == 3);
        drop(e);
        let embeds = fake.embeds.load(Ordering::SeqCst);
        std::fs::write(s.root.join("later.txt"), "고양이 간식 예산").unwrap();
        let e = start(&s, Some(model()), fake.clone(), false);
        wait(&e, "vectors", |s| s.phase == Phase::Ready && s.vectors == 4);
        // Only the new file was embedded.
        assert_eq!(fake.embeds.load(Ordering::SeqCst), embeds + 1);
        assert_eq!(ask(&e, 1, "간식").hits.len(), 1);
    }

    #[test]
    fn the_question_reader_is_asked_only_when_rules_left_something() {
        let s = setup();
        let fake = Fake::new(r#"{"exclude":[],"kind":"none","date":"none","sort":"newest"}"#);
        let e = start(&s, None, fake.clone(), true);
        wait(&e, "read", |s| s.phase == Phase::Ready && s.files == 3);
        ask(&e, 1, "고양이");
        assert_eq!(fake.reads.load(Ordering::SeqCst), 0);
        let a = ask(&e, 2, "고양이 무거운 거");
        assert_eq!(fake.reads.load(Ordering::SeqCst), 1);
        assert_eq!(names(&a), vec!["pets.txt"]);
        // Off: never asked.
        e.set_read_questions(false);
        ask(&e, 3, "고양이 무거운 거");
        assert_eq!(fake.reads.load(Ordering::SeqCst), 1);
    }
}
