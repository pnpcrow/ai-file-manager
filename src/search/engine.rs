//! The search worker of one folder: keeps the index up to date on its own thread
//! (file watcher with a debouncer, plus a size-and-time scan at start), embeds files
//! when a meaning-search model is picked, and answers questions. Local only.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::extract::ExtractError;
use super::index::{linked_dir, FolderIndex, Hit, PendingRead, Update};
use super::models::{EmbedModel, MODEL_CHANGING};
use super::query::{parse, today};
use super::tokenize::Morph;
use super::{
    intent::{self, Filled},
    query::SearchIntent,
};
use crate::ai_connection::ChatRequest;
use crate::llm::launch::{
    hold_for_unopened, request_stamp, ModelFile, RequestStamp, Seen, UnopenedHold,
};

/// Files read between two commits while catching up.
const COMMIT_EVERY: usize = 64;
const COMMIT_AFTER: Duration = Duration::from_secs(2);
/// After the model fails, embedding waits this long before trying again.
const EMBED_BACKOFF: Duration = Duration::from_secs(60);
/// The wait before embedding again while the model is being changed.
const MODEL_CHANGE_WAIT: Duration = Duration::from_millis(500);
/// After a stamp is refused, the key (the file's first and last MiB) is not
/// read again on every idle tick. A change of size or time still reads at once.
const STAMP_REREAD_WAIT: Duration = Duration::from_secs(30);
/// How long the model may be "being changed" before it counts as failing: a server
/// that never catches up is waited for like one that is down.
const MODEL_CHANGE_CAP: Duration = Duration::from_secs(30);
/// How often files that could not be read yet ([`super::index::Text::Later`]) are
/// tried again while the engine runs; a scan tries them too.
const LATER_EVERY: Duration = Duration::from_secs(10 * 60);
/// Results returned per question.
pub const MAX_HITS: usize = 200;
/// File events are gathered for this long before they are handled.
const DEBOUNCE: Duration = Duration::from_secs(2);
/// How long the question reader may take to load, then to answer. The rules' results
/// are already shown meanwhile. The read runs on its own thread, so file reading and
/// a newer question do not wait for it.
const READER_LOAD: Duration = Duration::from_secs(10);
const READER_ANSWER: Duration = Duration::from_secs(15);
/// Finished question reads, while files are still waiting to be embedded, before
/// one file is embedded between those reads.
///
/// The supervisor runs one local server. Embedding loads the embedding model and
/// unloads the question reader, so a file must not be embedded while a read is in
/// flight or that read is cut short. A user who presses Enter again and again
/// queues the next read before the worker can embed, and the pending files would
/// then wait for the whole session.
///
/// Three leaves a short burst of questions on the reader, and still embeds one
/// file often enough that the queue moves. Nothing else in the worker paces this
/// trade (commits and the reader timeouts are about other waits). One would swap
/// models after every answer. The embed runs only after the finished read has
/// been taken off the worker and before the next read starts.
const QUESTION_READS_PER_EMBED: usize = 3;

/// The models search may use; local only.
pub trait Models: Send + Sync {
    /// One vector per text from `model`. `for_question` is a search question (wait
    /// less).
    fn embed(
        &self,
        model: &EmbedModel,
        texts: &[String],
        for_question: bool,
    ) -> Result<Vec<Vec<f32>>, String>;
    /// The question-reading model's answer.
    ///
    /// `stop` is set when that tab's search is turned off or the tab is closed.
    /// The call returns then, instead of waiting out the load and answer
    /// timeouts. The answer is thrown away: the tab's latest id is already gone.
    fn read_question(&self, req: &ChatRequest, stop: &AtomicBool) -> Result<String, String>;
}

/// The models of the local AI server.
pub struct LocalModels {
    pub layout: crate::llm::store::Layout,
}

impl LocalModels {
    /// A question's embedding while the embed server is being replaced.
    ///
    /// A replacement that is already underway is waited out, up to 15 s, without
    /// asking the supervisor to start or stop a server. Asking then would cut
    /// the server that is already coming up, and the question read that follows.
    /// [`MODEL_CHANGING`] on its own, with no replacement in progress, is returned
    /// at once: that is the notice the search already shows, not a reason to sit
    /// out the whole budget. When a real replacement does not finish in time the
    /// error is the same notice.
    fn embed_question(
        &self,
        model: &EmbedModel,
        texts: &[String],
    ) -> Result<Vec<Vec<f32>>, String> {
        let deadline = Instant::now() + Duration::from_secs(15);
        let sup = crate::llm::supervisor::for_layout(&self.layout);
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(MODEL_CHANGING.into());
            }
            let left = deadline.saturating_duration_since(now);
            if sup.replace_pending() {
                sup.wait_replace(left.min(Duration::from_millis(50)));
                continue;
            }
            match self.embed_request(model, texts, Some(left)) {
                Ok(vectors) => return Ok(vectors),
                // `embed_request` may have just asked for the replacement.
                // Wait only for that. A bare MODEL_CHANGING returns below.
                Err(_) if sup.replace_pending() => {
                    let now = Instant::now();
                    if now >= deadline {
                        return Err(MODEL_CHANGING.into());
                    }
                    let left = deadline.saturating_duration_since(now);
                    sup.wait_replace(left.min(Duration::from_millis(50)));
                }
                Err(err) => return Err(err),
            }
        }
    }

    fn embed_request(
        &self,
        model: &EmbedModel,
        texts: &[String],
        wait: Option<Duration>,
    ) -> Result<Vec<Vec<f32>>, String> {
        use crate::ai_connection::AiEndpoint;
        use crate::llm::launch::Role;
        let sup = crate::llm::supervisor::for_layout(&self.layout);
        let ep = if let Some(wait) = wait {
            sup.endpoint_within(Role::Embed, wait)
        } else {
            sup.endpoint(Role::Embed)
        }
        .map_err(|e| e.message(crate::config::Language::Korean))?;
        let started = ep.model_file();
        // A file of the user's, and the server was started on one. A failed
        // attribute open kept the size and modified time. This request reads
        // again: the same metadata does not restart, and a real reading is
        // stored only when it matches that metadata (issue #43).
        if model.feature.is_none() && ep.feature().is_none() {
            if let Some(path) = model.file.as_deref() {
                let seen = seen_for_request(path);
                match request_stamp(started, seen.clone()) {
                    RequestStamp::Serve { store } => {
                        if let Some(stamp) = store {
                            sup.remember_started_file(Role::Embed, &stamp);
                        }
                    }
                    RequestStamp::Wait => {
                        drop(ep);
                        return Err(MODEL_CHANGING.into());
                    }
                    RequestStamp::Restart => {
                        // The running server is not on this file. It was
                        // replaced under the same name, or it was missing when
                        // the server started and it is here now. Only that
                        // server is started again. The window stays open and
                        // this request waits on the preparing state. The
                        // reading is kept for the next start: a start that
                        // misses the file again compares against it, instead
                        // of restarting on every request.
                        let remember = match seen {
                            Seen::File(stamp) if !stamp.open_failed() => Some(stamp),
                            _ => None,
                        };
                        drop(ep);
                        sup.model_changed_with(Role::Embed, remember.as_ref());
                        return Err(MODEL_CHANGING.into());
                    }
                }
                return ep.embeddings(texts).map_err(|e| e.to_string());
            }
        }
        // One read of a file of the user's. Reusing it below avoids reading the
        // file again while its change time is still missing.
        let now = if model.feature.is_none() {
            model.file.as_deref().and_then(ModelFile::of)
        } else {
            None
        };
        if !model.runs_on_now(ep.feature(), started, now.as_ref()) {
            // The user's file was replaced under the same name: the server still
            // runs the old one, so it is started again on the file as it is now.
            let replaced = ep.feature().is_none()
                && model
                    .file
                    .as_deref()
                    .is_some_and(|p| started.is_some_and(|f| f.path == p));
            drop(ep);
            if replaced {
                sup.model_changed(Role::Embed);
            }
            return Err(MODEL_CHANGING.into());
        }
        // The server's stamp may have a known id and no change time. That
        // matches every later change time, so remember the first real one.
        if started.is_some_and(|s| s.node_known && s.node[3] == 0) {
            if let Some(now) = now.as_ref() {
                sup.adopt_model_change_time(Role::Embed, now);
            }
        }
        ep.embeddings(texts).map_err(|e| e.to_string())
    }
}

impl Models for LocalModels {
    fn embed(
        &self,
        model: &EmbedModel,
        texts: &[String],
        for_question: bool,
    ) -> Result<Vec<Vec<f32>>, String> {
        if for_question {
            self.embed_question(model, texts)
        } else {
            self.embed_request(model, texts, None)
        }
    }

    fn read_question(&self, req: &ChatRequest, stop: &AtomicBool) -> Result<String, String> {
        use crate::llm::launch::Role;
        if stop.load(Ordering::SeqCst) {
            return Err("the question reader was stopped".into());
        }
        let sup = crate::llm::supervisor::for_layout(&self.layout);
        // Both waits notice `stop`. Together they are the ~25s a read used to
        // keep running after the tab was forgotten.
        let ep = sup
            .endpoint_within_stopping(Role::Extract, READER_LOAD, stop)
            .map_err(|e| {
                if stop.load(Ordering::SeqCst) {
                    "the question reader was stopped".into()
                } else {
                    e.message(crate::config::Language::Korean)
                }
            })?;
        if stop.load(Ordering::SeqCst) {
            return Err("the question reader was stopped".into());
        }
        ep.with_timeout(READER_ANSWER)
            .chat_stopping(req, stop)
            .map_err(|e| {
                if stop.load(Ordering::SeqCst) {
                    "the question reader was stopped".into()
                } else {
                    e.to_string()
                }
            })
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
    /// Files still need vectors, and embedding is waiting until the question
    /// reader is free. Not [`Ready`](Phase::Ready): the meaning index is behind.
    WaitingToEmbed,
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
    /// A model is picked, and this question's vector is waiting until the
    /// in-flight read finishes. The words are already in this answer. The same
    /// id is answered again with [`Used`](Self::Used) or [`Failed`](Self::Failed).
    /// The results pane does not draw it: it is not a failure, and the next
    /// answer replaces it, so it has no translation.
    Pending,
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
    /// The filters of `intent` the question reader filled.
    pub by_model: Filled,
    /// The question reader is being asked; an answer with the same id follows.
    pub reading: bool,
    pub took: Duration,
    /// The question vector used for `hits`, when meaning search ran.
    /// A search of every indexed folder reuses it instead of asking the model again.
    pub query_vector: Option<Vec<f32>>,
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
        /// The tab that asked. A later search from the same tab replaces a
        /// question vector this one left waiting on a read.
        tab: u64,
        question: String,
    },
    /// A reading changed by hand: searched as it is, without the rules or the model.
    SearchFor {
        id: u64,
        /// The tab that asked. Same role as [`Cmd::Search`]'s tab: a later
        /// search from this tab replaces a question vector left waiting.
        tab: u64,
        question: String,
        intent: SearchIntent,
        by_model: Filled,
    },
    /// The tab closed. A question it left waiting is ended with the rules.
    ForgetTab(u64),
    SetModel(Option<EmbedModel>),
    ReadQuestions(bool),
    Changed(Vec<PathBuf>),
    Rescan,
    /// What the child process reading [`Todo::in_child`] gave.
    Read(Result<String, ExtractError>),
    /// What the question-reader thread read for `id`.
    QuestionRead {
        id: u64,
        result: Result<String, String>,
    },
    Stop,
}

#[derive(Default)]
struct Shared {
    status: Status,
    /// Answers not taken yet, oldest first: tabs share an engine, so one tab's answer
    /// is not overwritten by another's.
    answers: VecDeque<Answer>,
}

pub struct Engine {
    root: PathBuf,
    tx: Sender<Cmd>,
    shared: Arc<Mutex<Shared>>,
    /// The latest search id of each tab. Written before the command is sent, so a
    /// read that finishes can see a replacement from the same tab. An older id of
    /// that tab is not read by the model. Another tab's id stays, and that search
    /// waits for the one server.
    latest: Arc<Mutex<HashMap<u64, u64>>>,
    /// Set when the engine is dropped: a child process reading a file is killed.
    stop_reading: Arc<AtomicBool>,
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
        let latest = Arc::new(Mutex::new(HashMap::new()));
        let stop_reading = Arc::new(AtomicBool::new(false));
        let w = Worker {
            settings,
            models,
            wake,
            shared: shared.clone(),
            tx: tx.clone(),
            latest: latest.clone(),
            stop_reading: stop_reading.clone(),
            question_vector: None,
            model_moved: false,
            keyed_file: None,
            refused_stamp: None,
            reread_key_after: None,
            reading_question: None,
            read_stop: Arc::new(AtomicBool::new(false)),
            queued_questions: Vec::new(),
            deferred_embeds: Vec::new(),
            question_reads_since_embed: 0,
            #[cfg(test)]
            fail_question_thread: false,
        };
        std::thread::Builder::new()
            .name("aifm-search".into())
            .spawn(move || w.run(rx))
            .ok();
        Engine {
            root,
            tx,
            shared,
            latest,
            stop_reading,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Records `id` as the latest search of `tab`. A later call for the same tab
    /// replaces it. Another tab is left as it is.
    fn note_latest(&self, tab: u64, id: u64) {
        self.latest
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(tab, id);
    }

    /// The tab closed, or search on it was turned off. Drops its latest id and
    /// ends a question still waiting for the reader, so the model is not asked
    /// for a tab that is gone.
    /// The id is cleared before the command is sent: a newer search can record
    /// its own id in between, and the worker does not clear the map again.
    /// A read already in flight for this tab is stopped, so it does not keep
    /// the model for the rest of its timeout. The answer is the rules only,
    /// because this id is no longer the latest. A read for another tab is left
    /// running. A question vector that this tab left waiting is dropped with
    /// the queued question, so it is not embedded after the tab is gone.
    pub fn forget_tab(&self, tab: u64) {
        self.latest
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&tab);
        let _ = self.tx.send(Cmd::ForgetTab(tab));
    }

    /// The latest search id recorded for `tab`, if that tab has one.
    #[cfg(test)]
    pub(crate) fn latest_id(&self, tab: u64) -> Option<u64> {
        self.latest
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&tab)
            .copied()
    }

    /// Reads `question` with the rules and answers at once; when the question reader
    /// is on and the rules left a cue, a second answer with the same id adds what the
    /// model read.
    ///
    /// `tab` is the tab asking. While a read is in flight the question vector waits,
    /// and a later search from the same tab replaces that waiting vector, or drops
    /// it when the new search needs no vector: the tab shows only its latest
    /// search. Another tab keeps its own, including the model read.
    pub fn search(&self, id: u64, question: &str, tab: u64) {
        self.note_latest(tab, id);
        let _ = self.tx.send(Cmd::Search {
            id,
            tab,
            question: question.to_string(),
        });
    }

    /// Searches with a reading the user changed (a filter removed or edited).
    /// `tab` is the tab asking, as in [`Self::search`].
    pub fn search_for(
        &self,
        id: u64,
        question: &str,
        intent: SearchIntent,
        by_model: Filled,
        tab: u64,
    ) {
        self.note_latest(tab, id);
        let _ = self.tx.send(Cmd::SearchFor {
            id,
            tab,
            question: question.to_string(),
            intent,
            by_model,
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

    /// The oldest answer not taken yet, once.
    pub fn take_answer(&self) -> Option<Answer> {
        self.lock().answers.pop_front()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop_reading.store(true, Ordering::SeqCst);
        let _ = self.tx.send(Cmd::Stop);
        // The question-reader thread is not joined. Forgetting the tab stops
        // that read; a read nobody stopped still ends on its own timeout
        // (about 25s) or when the reply is ignored.
    }
}

struct Worker {
    settings: Settings,
    models: Arc<dyn Models>,
    wake: Arc<dyn Fn() + Send + Sync>,
    shared: Arc<Mutex<Shared>>,
    tx: Sender<Cmd>,
    /// Same map as [`Engine::latest`].
    latest: Arc<Mutex<HashMap<u64, u64>>>,
    stop_reading: Arc<AtomicBool>,
    /// The last question text embedded and its vector: the model and edits change
    /// only filters, so a question is embedded once.
    question_vector: Option<(String, Vec<f32>)>,
    /// A question was answered [`MODEL_CHANGING`]: the model's file may have been
    /// replaced, so no question is embedded until [`Worker::follow_model_file`].
    model_moved: bool,
    /// The user's model file the index key was built from. A pinned model has
    /// none. Compared before a file or a question is embedded: after an idle
    /// stop, Unload all, a crash, or another engine restarting the server, the
    /// answer is Ok and there is no [`MODEL_CHANGING`] to recompute the key.
    keyed_file: Option<ModelFile>,
    /// The file whose stamp was refused (unknown id, no change time).
    refused_stamp: Option<ModelFile>,
    /// When that file's key may be read again.
    reread_key_after: Option<Instant>,
    /// The question the reader thread is asking the model. At most one: the local
    /// server answers one chat at a time, and the next questions wait.
    reading_question: Option<PendingQuestion>,
    /// Set to stop [`Self::reading_question`]. Replaced when the next read
    /// starts, so a thread that is still leaving does not stop the next one.
    read_stop: Arc<AtomicBool>,
    /// Questions waiting for [`Self::reading_question`] to finish, at most one per
    /// tab, in the order they arrived. A later search from the same tab replaces
    /// that entry and the one it replaced has already been ended with the rules'
    /// answer. Another tab keeps its place.
    queued_questions: Vec<PendingQuestion>,
    /// Question vectors skipped because a read was in flight, the newest one
    /// of each tab, in the order those searches arrived. That tab shows only
    /// its latest search, so an earlier vector from it is replaced and not
    /// embedded: embedding it would spend the gap before the next read on a
    /// result the tab has dropped. The replacement moves to the back, so
    /// flush follows search order. The question-vector cache holds one text.
    /// An in-place replace leaves another tab between two searches of that
    /// text, the second misses the cache, and it is embedded again. Another
    /// tab keeps its own. Each tab has its own latest id. One slot for the
    /// whole folder is how the second tab used to stay `Off`, and one latest
    /// id for the folder is how that tab's model read used to be skipped.
    /// Embedded together after that read, before the next one starts,
    /// including a tab that is not the one read next. Embedding during the read
    /// would swap the one server off the reader. The swap waits
    /// [`crate::llm::supervisor::SupervisorConfig::swap_wait`] (120s by
    /// default), and the read is allowed [`READER_ANSWER`] (15s).
    ///
    /// A cache hit or a failure answers without a new vector. That tab's
    /// older entry is removed then: leaving it embeds a result the tab has
    /// replaced. Another tab is left as it is. Clearing every tab but the
    /// one just answered is how the second tab used to lose its vector.
    /// Flush takes the whole list before it embeds.
    deferred_embeds: Vec<DeferredEmbed>,
    /// Finished question reads since the last file embed, counted only while
    /// files were still waiting. At [`QUESTION_READS_PER_EMBED`] one file is
    /// embedded between reads.
    question_reads_since_embed: usize,
    /// Tests set this so a question read ends without starting a thread.
    #[cfg(test)]
    fail_question_thread: bool,
}

/// A question given to the model, on the reader thread or waiting for it.
struct PendingQuestion {
    id: u64,
    /// The tab that asked.
    tab: u64,
    question: String,
    rules: SearchIntent,
    /// The rules' answer already sent, with `reading` set. Sent again with
    /// `reading` cleared when the model's answer is not used.
    first: Answer,
    today: jiff::civil::Date,
}

/// A question vector held until no read is using the one local server.
struct DeferredEmbed {
    /// The tab that asked. A later search from this tab replaces the entry.
    tab: u64,
    id: u64,
    question: String,
    intent: SearchIntent,
    by_model: Filled,
    /// The answer already sent is still waiting on the question reader.
    reading: bool,
}

/// Whether `rel` is read by a child process (a PDF or docx), by its name.
fn read_in_child(rel: &str) -> bool {
    matches!(
        super::extract::kind_of(std::path::Path::new(rel)),
        Some(super::extract::Kind::Pdf | super::extract::Kind::Docx)
    )
}

/// What the worker has left to do.
#[derive(Default)]
struct Todo {
    read: BTreeSet<String>,
    read_total: usize,
    embed: Vec<String>,
    embed_total: usize,
    embed_after: Option<Instant>,
    /// Since when every embedding was answered [`MODEL_CHANGING`].
    changing_since: Option<Instant>,
    uncommitted: usize,
    last_commit: Option<Instant>,
    /// The file a child process is reading, on a thread of its own that sends
    /// [`Cmd::Read`]: questions are answered meanwhile.
    in_child: Option<PendingRead>,
    /// When the files to read later were last queued.
    later_queued: Option<Instant>,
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
        self.bind_model_at_start(&mut ix);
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
                // `step` also stops here when a question read is holding the one
                // local server and files are still waiting to be embedded. That
                // is [`Phase::WaitingToEmbed`], not [`Phase::Ready`].
                self.publish_idle(&ix, &todo);
            }
            match rx.recv_timeout(Duration::from_millis(500)) {
                Ok(Cmd::Stop) | Err(RecvTimeoutError::Disconnected) => {
                    let _ = ix.commit();
                    return;
                }
                Ok(cmd) => self.handle(cmd, &mut ix, &mut todo),
                Err(RecvTimeoutError::Timeout) => self.queue_later(&ix, &mut todo, LATER_EVERY),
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

    /// [`Phase::Ready`] when embedding is not held for a question read, and
    /// [`Phase::WaitingToEmbed`] when it is. A backoff with no read stays
    /// Ready: nothing is deferred, the worker is waiting to try the model again.
    fn publish_idle(&self, ix: &FolderIndex, todo: &Todo) {
        let phase = if self.embedding_deferred(ix, todo) {
            Phase::WaitingToEmbed
        } else {
            Phase::Ready
        };
        self.publish(ix, phase);
    }

    /// Files still need vectors, and embedding is not in a backoff.
    fn files_waiting_to_embed(&self, ix: &FolderIndex, todo: &Todo) -> bool {
        self.embed_backlog(ix, todo) && todo.embed_after.is_none_or(|t| Instant::now() >= t)
    }

    /// Files still need vectors, whether or not a backoff is keeping them waiting.
    fn embed_backlog(&self, ix: &FolderIndex, todo: &Todo) -> bool {
        self.settings.model.is_some() && !todo.embed.is_empty() && !ix.vectors_full()
    }

    /// A question read is in flight and files still need vectors. A backoff does
    /// not clear this: [`files_waiting_to_embed`] is false while `embed_after`
    /// is in the future, and Ready would say the index had caught up. Both
    /// sides are required. A backlog with no read is not deferred (the worker
    /// embeds, or it is in backoff and idle is Ready). A read with nothing
    /// queued is not deferred either.
    fn embedding_deferred(&self, ix: &FolderIndex, todo: &Todo) -> bool {
        self.reading_question.is_some() && self.embed_backlog(ix, todo)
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

    /// Queues the files to read later when nothing else is to do and `every` has
    /// passed since they were last queued (or since the start).
    fn queue_later(&self, ix: &FolderIndex, todo: &mut Todo, every: Duration) {
        let since = *todo.later_queued.get_or_insert_with(Instant::now);
        if since.elapsed() < every || !todo.read.is_empty() || todo.in_child.is_some() {
            return;
        }
        todo.later_queued = Some(Instant::now());
        todo.read.extend(ix.later());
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
            // Files read in this process do not wait for the child: a text file is
            // not held back behind slow PDFs.
            let Some(rel) = todo.read.iter().find(|r| !read_in_child(r)).cloned() else {
                return false;
            };
            todo.read.remove(&rel);
            if let Ok(Update::InChild(pending, _)) = ix.start_update(&rel) {
                // Not expected for these kinds; read it when the child is free.
                let _ = ix.finish_update(
                    pending,
                    Err(ExtractError::NoReader("the reader was busy".into())),
                );
            }
            self.read_one(ix, todo);
            return true;
        }
        if let Some(rel) = todo.read.pop_first() {
            if let Ok(Update::InChild(pending, child)) = ix.start_update(&rel) {
                let tx = self.tx.clone();
                let stop = self.stop_reading.clone();
                let started = std::thread::Builder::new()
                    .name("aifm-reader".into())
                    .spawn(move || {
                        let _ = tx.send(Cmd::Read(child.run_until(&stop)));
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
        // Before any embed, including during a backoff: a replaced file is not
        // the one these vectors were made with, even when the server says Ok.
        if self.refresh_model_key(ix, todo) {
            return true;
        }
        if !self.files_waiting_to_embed(ix, todo) {
            return false;
        }
        if self.reading_question.is_some() {
            // One local server. Embedding would unload the question reader after
            // swap_wait (120s). A read held longer than that can still be cut.
            // Text above still runs. A file is
            // embedded between reads, every [`QUESTION_READS_PER_EMBED`] finished
            // question reads, so a stream of questions cannot hold the queue.
            return false;
        }
        self.embed_one_file(ix, todo, &model);
        true
    }

    /// Embeds the next waiting file. The caller has already decided that no
    /// question read is in flight.
    fn embed_one_file(&mut self, ix: &mut FolderIndex, todo: &mut Todo, model: &EmbedModel) {
        self.question_reads_since_embed = 0;
        let rel = todo.embed.pop().expect("not empty");
        let models = self.models.clone();
        let mut embed = |t: &[String]| models.embed(model, t, false);
        match ix.embed_file(&rel, model, &mut embed) {
            Ok(_) => {
                todo.changing_since = None;
                self.set_status(|s| s.embed_error = None);
            }
            // Not the model failing: the file is embedded once the new one runs.
            // Nothing changed, so nothing is written.
            Err(e)
                if e == MODEL_CHANGING
                    && todo
                        .changing_since
                        .get_or_insert_with(Instant::now)
                        .elapsed()
                        < MODEL_CHANGE_CAP =>
            {
                todo.embed.push(rel);
                self.follow_model_file(ix, todo);
                todo.embed_after = Some(Instant::now() + MODEL_CHANGE_WAIT);
                return;
            }
            Err(e) => {
                todo.changing_since = None;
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

    /// Starts over with [`Settings::model`]: its vectors, every file queued for them.
    fn use_model(&mut self, ix: &mut FolderIndex, todo: &mut Todo) {
        let (stamped, key) = self.stamp_and_key();
        // A file that cannot be read is not a new model: nothing is queued again,
        // and the stamp already stored stays so the next read still sees a rewrite.
        if self.model_unreadable(&key) {
            return;
        }
        self.apply_model_key(ix, todo, stamped, key);
    }

    /// The user's model file as it is now, then its key, read once. The stamp is
    /// taken before the read: a rewrite during the read is a different file next
    /// time, not this stamp. [`set_model_with_key`](FolderIndex::set_model_with_key)
    /// is given this key so it does not read the file again.
    fn stamp_and_key(&self) -> (Option<ModelFile>, Option<String>) {
        let stamped = self.model_file_now();
        #[cfg(test)]
        fire_key_hook();
        let key = self.settings.model.as_ref().and_then(|m| m.index_key());
        (stamped, key)
    }

    /// The user's file is there but its key cannot be read.
    fn model_unreadable(&self, key: &Option<String>) -> bool {
        self.settings
            .model
            .as_ref()
            .is_some_and(|m| m.file.is_some())
            && key.is_none()
    }

    /// At start: an unreadable file loads nothing and stores no stamp. A readable
    /// one uses the key read in [`Self::stamp_and_key`], not a second read.
    fn bind_model_at_start(&mut self, ix: &mut FolderIndex) {
        let (stamped, key) = self.stamp_and_key();
        if self.model_unreadable(&key) {
            self.keyed_file = None;
        } else {
            let _ = ix.set_model_with_key(self.settings.model.as_ref(), key.as_deref());
            self.remember_stamp(stamped);
        }
    }

    /// Queues every file for `key` and stores `stamped`, the file from before the
    /// key was read.
    fn apply_model_key(
        &mut self,
        ix: &mut FolderIndex,
        todo: &mut Todo,
        stamped: Option<ModelFile>,
        key: Option<String>,
    ) {
        self.commit(ix, todo);
        self.question_vector = None;
        let _ = ix.set_model_with_key(self.settings.model.as_ref(), key.as_deref());
        todo.embed = ix.pending_embeddings();
        todo.embed.reverse();
        todo.embed_total = todo.embed.len();
        todo.embed_after = None;
        self.set_status(|s| s.embed_error = None);
        self.remember_stamp(stamped);
        // Not Ready while files still need vectors: that flashes Ready before
        // the next step embeds them. `done` is 0 because the queue was just
        // rebuilt. A read in flight is WaitingToEmbed, via [`Self::publish_idle`].
        // Both sides: `||` would publish Embedding { done: 0 } while that read
        // still holds the server.
        if self.embed_backlog(ix, todo) && self.reading_question.is_none() {
            self.publish(
                ix,
                Phase::Embedding {
                    done: 0,
                    total: todo.embed_total,
                },
            );
        } else {
            self.publish_idle(ix, todo);
        }
    }

    /// Stores `stamped` unless it is a failed open (no id and no change time).
    /// That stamp is not a reading ([`ModelFile::same_as`] does not treat it as
    /// the same file), so keeping it would read the key on the next tick as if
    /// the file had changed. The next read tries again. A change time with an
    /// unknown id is kept: it still tells a rewrite apart.
    fn remember_stamp(&mut self, stamped: Option<ModelFile>) {
        if stamped.as_ref().is_some_and(ModelFile::open_failed) {
            // Kept so the next ticks can see it is the same file without reading
            // the key. A later tick past [`STAMP_REREAD_WAIT`] tries again, in
            // case the id or the change time can be read then.
            self.refused_stamp = stamped;
            self.reread_key_after = Some(Instant::now() + STAMP_REREAD_WAIT);
            return;
        }
        // `ModelFile::of` is `None` when the attribute open fails. That must
        // not drop a stamp already stored for this user file. A pinned model
        // has no file, so `None` there still clears.
        if stamped.is_none()
            && self.keyed_file.is_some()
            && self
                .settings
                .model
                .as_ref()
                .is_some_and(|model| model.file.is_some())
        {
            return;
        }
        self.refused_stamp = None;
        self.reread_key_after = None;
        self.keyed_file = stamped;
    }

    /// Whether `now` is the file whose stamp was refused, and the wait to read
    /// its key again has not passed. Path, size and modified time only: the
    /// refused node is unknown, so it must not be compared as an id.
    fn stamp_reread_waiting(&self, now: Option<&ModelFile>) -> bool {
        let (Some(seen), Some(until)) = (&self.refused_stamp, self.reread_key_after) else {
            return false;
        };
        let Some(now) = now else {
            return false;
        };
        Instant::now() < until
            && seen.path == now.path
            && seen.size == now.size
            && seen.modified == now.modified
    }

    /// The user's model file as it is now, before its bytes are read for the key.
    fn model_file_now(&self) -> Option<ModelFile> {
        self.settings
            .model
            .as_ref()
            .and_then(|m| m.file.as_deref())
            .and_then(ModelFile::of)
    }

    /// Whether `stored` is still `now`. An unknown id (the file did not open) is
    /// not a different file: [`ModelFile::same_as`], not `==`.
    fn same_model_file(stored: Option<&ModelFile>, now: Option<&ModelFile>) -> bool {
        match (stored, now) {
            (Some(a), Some(b)) => a.same_as(b),
            (None, None) => true,
            _ => false,
        }
    }

    /// When the user's model file is no longer the one the index key was built
    /// from, uses the model again ([`Self::use_model`]): every file queued, the
    /// question vector cleared. Path, size, modified time and file id are
    /// compared first; the key, which also reads the file's ends, is recomputed
    /// only when those differ. A file that cannot be read keeps the key. True
    /// when the key changed.
    fn refresh_model_key(&mut self, ix: &mut FolderIndex, todo: &mut Todo) -> bool {
        let Some(model) = self.settings.model.clone() else {
            return false;
        };
        if model.file.is_none() {
            return false;
        }
        let seen = model.file.as_deref().map(ModelFile::see);
        self.refresh_seen(ix, todo, seen)
    }

    /// [`refresh_model_key`](Self::refresh_model_key) once `seen` is known.
    /// Tests pass a failed open without asking the operating system to fail one.
    fn refresh_seen(&mut self, ix: &mut FolderIndex, todo: &mut Todo, seen: Option<Seen>) -> bool {
        // The attribute open failed. The same size and modified time are not
        // read again on this tick. A change of either one is: the key would
        // otherwise stay the old model's (issue #43). The metadata stored
        // after the last such read is the baseline. While the key stays the
        // same, the stamp it was built from stays too: [`ModelFile::of`] is
        // `None` while the open fails, and [`remember_stamp`](Self::remember_stamp)
        // of `None` leaves it. Comparing that old stamp would read the key on
        // every tick. A changed key drops it, or the file returning to the
        // old size would match and the key would not be read.
        if let Some(Seen::Unopened(meta)) = &seen {
            let baseline = self
                .refused_stamp
                .as_ref()
                .map(ModelFile::meta)
                .or_else(|| self.keyed_file.as_ref().map(ModelFile::meta));
            if hold_for_unopened(baseline.as_ref(), meta.as_ref()) == UnopenedHold::Wait {
                return false;
            }
        }
        let failed = match &seen {
            Some(Seen::Unopened(Some(meta))) => Some(meta.clone().into_stamp()),
            _ => None,
        };
        let now = match seen {
            Some(Seen::File(stamp)) => Some(stamp),
            Some(Seen::Unopened(Some(_))) => failed.clone(),
            _ => None,
        };
        if Self::same_model_file(self.keyed_file.as_ref(), now.as_ref()) {
            // A known id whose change time was missing matches every later one.
            // Keep the first real reading so the next rewrite is visible.
            if let (Some(stored), Some(now)) = (self.keyed_file.as_mut(), now.as_ref()) {
                stored.adopt_change_time(now);
            }
            return false;
        }
        if self.stamp_reread_waiting(now.as_ref()) {
            return false;
        }
        // Stamp, then the key, once. The same read [`stamp_and_key`] uses
        // everywhere else, so a rewrite during the read is not stored as this
        // file. [`set_model_with_key`](FolderIndex::set_model_with_key) does not
        // read it again.
        let (stamped, key) = self.stamp_and_key();
        let saw_file = stamped.is_some();
        let Some(key) = key else {
            return false;
        };
        if ix.model_key() == Some(key.as_str()) {
            // The key did not change. A failed open still has to be remembered,
            // or the next tick compares the old stamp and reads the key again.
            if let Some(failed) = failed {
                self.note_unopened(failed);
            } else {
                self.remember_stamp(stamped);
            }
            return false;
        }
        self.apply_model_key(ix, todo, stamped, Some(key));
        if let Some(failed) = failed {
            // The key changed once. The open is still failing, so the next
            // ticks with this size and time must not read it again.
            self.note_unopened(failed);
            // The re-read did not open the file, so `remember_stamp(None)`
            // left the previous stamp. This key is not that file. A later
            // reading of the old size would match and the key would not be
            // read. Drop it. The metadata `note_unopened` just stored is
            // what keeps the next failed opens of this size from reading
            // the key on every tick.
            if !saw_file {
                self.keyed_file = None;
            }
        }
        true
    }

    /// Remembers a failed attribute open's path, size and modified time.
    /// Later ticks with that same metadata do not read the key. The stamp the
    /// key was built from is left as it is. There is no wait: a real reading
    /// on the next tick is stored at once.
    fn note_unopened(&mut self, failed: ModelFile) {
        self.refused_stamp = Some(failed);
        self.reread_key_after = None;
    }

    /// After [`MODEL_CHANGING`]: when the user's model file was replaced, its key
    /// changed, and vectors of the old file are not mixed with ones of the new: the
    /// model is used again as if picked anew. The key is read once.
    fn follow_model_file(&mut self, ix: &mut FolderIndex, todo: &mut Todo) {
        self.model_moved = false;
        let (stamped, key) = self.stamp_and_key();
        let Some(key) = key else {
            return;
        };
        if ix.model_key() != Some(key.as_str()) {
            self.apply_model_key(ix, todo, stamped, Some(key));
        }
    }

    fn handle(&mut self, cmd: Cmd, ix: &mut FolderIndex, todo: &mut Todo) {
        match cmd {
            Cmd::Search { id, tab, question } => {
                self.dismiss_stale_questions();
                self.commit(ix, todo);
                self.refresh_model_key(ix, todo);
                self.search(ix, todo, tab, id, &question);
                if self.model_moved {
                    self.follow_model_file(ix, todo);
                }
            }
            Cmd::SearchFor {
                id,
                tab,
                question,
                intent,
                by_model,
            } => {
                self.dismiss_stale_questions();
                self.commit(ix, todo);
                self.refresh_model_key(ix, todo);
                let answer = self.answer(ix, tab, id, &question, intent, by_model, false);
                self.send(answer);
                if self.model_moved {
                    self.follow_model_file(ix, todo);
                }
            }
            Cmd::SetModel(m) => {
                self.settings.model = m;
                todo.changing_since = None;
                self.use_model(ix, todo);
            }
            Cmd::ReadQuestions(on) => self.settings.read_questions = on,
            Cmd::Rescan => self.rescan(ix, todo),
            Cmd::Changed(paths) => {
                for p in paths {
                    let Some(rel) = ix.rel(&p) else {
                        continue;
                    };
                    // A directory that became a reparse point drops the files
                    // already stored under it. The check is before the
                    // "already current" skip, which would leave those files.
                    if linked_dir(&p) {
                        ix.forget(&rel);
                        continue;
                    }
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
                            .filter_entry(|e| e.depth() == 0 || !linked_dir(e.path()))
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
                    let rel = pending.rel().to_string();
                    let _ = ix.finish_update(pending, read);
                    // Changed while it was read, with no event for it (a scan skips
                    // the file being read): read it again now.
                    if ix.entry(&rel).is_some() && !ix.is_current(&rel) && todo.read.insert(rel) {
                        todo.read_total += 1;
                    }
                    self.read_one(ix, todo);
                }
            }
            Cmd::QuestionRead { id, result } => self.complete_question(ix, todo, id, result),
            Cmd::ForgetTab(tab) => self.forget_tab(tab),
            Cmd::Stop => {}
        }
    }

    fn send(&self, answer: Answer) {
        let mut shared = self.shared.lock().unwrap_or_else(|p| p.into_inner());
        shared.answers.push_back(answer);
        drop(shared);
        (self.wake)();
    }

    fn is_latest(&self, tab: u64, id: u64) -> bool {
        self.latest
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&tab)
            .copied()
            == Some(id)
    }

    /// A question waiting to be read is no longer the latest of its tab: end its
    /// spinner now, instead of when the read in flight finishes. Another tab's
    /// waiting question stays.
    fn dismiss_stale_questions(&mut self) {
        let queued = std::mem::take(&mut self.queued_questions);
        for waiting in queued {
            if self.is_latest(waiting.tab, waiting.id) {
                self.queued_questions.push(waiting);
            } else {
                self.send(unread(&waiting.first));
            }
        }
    }

    /// The rules' answer first. When the model may add something, it is asked on
    /// its own thread (`aifm-qreader`), so file reading and a newer question do not
    /// wait. A newer question from the same tab drops the model's answer, and that
    /// older search ends with the rules. Another tab's question waits its turn.
    /// A question that arrives during a read waits; each tab keeps its latest
    /// waiting one.
    ///
    /// The question vector is embedded here only when no read is in flight. A read
    /// already running keeps the extract server; embedding would ask for the embed
    /// server and cut that read. The vector is filled in after the read, before
    /// the next one starts ([`Self::embed_deferred_questions`]). A later search
    /// from the same tab replaces that vector, or drops it when the search
    /// needs no vector. A different tab keeps its own.
    fn search(&mut self, ix: &mut FolderIndex, todo: &mut Todo, tab: u64, id: u64, question: &str) {
        let today = today();
        let rules = parse(question, today);
        let ask = self.settings.read_questions && intent::worth_asking(&rules, question);
        let first = self.answer(ix, tab, id, question, rules.clone(), Filled::default(), ask);
        self.send(first.clone());
        if !ask {
            return;
        }
        if !self.is_latest(tab, id) {
            self.send(unread(&first));
            return;
        }
        self.begin_question(
            ix,
            todo,
            PendingQuestion {
                id,
                tab,
                question: question.to_string(),
                rules,
                first,
                today,
            },
        );
    }

    /// Asks the model `job`, or holds it while another question is being read.
    fn begin_question(&mut self, ix: &mut FolderIndex, todo: &mut Todo, job: PendingQuestion) {
        if self.reading_question.is_some() {
            // This tab is not already waiting. [`dismiss_stale_questions`] ended
            // its previous question when that id stopped being the tab's latest,
            // and this one is started only when it is. Another tab's question
            // stays in the list.
            debug_assert!(
                self.queued_questions.iter().all(|q| q.tab != job.tab),
                "this tab's queued question survived dismiss_stale_questions"
            );
            // Release builds omit the assert. The remove stays so a question
            // still queued for this tab is ended here, and the model is asked
            // only for the one just started.
            if let Some(i) = self.queued_questions.iter().position(|q| q.tab == job.tab) {
                let old = self.queued_questions.remove(i);
                self.send(unread(&old.first));
            }
            self.queued_questions.push(job);
            return;
        }
        self.launch_question(ix, todo, job);
    }

    /// Starts the reader thread for `job`. One read at a time.
    fn launch_question(&mut self, ix: &mut FolderIndex, todo: &mut Todo, job: PendingQuestion) {
        let id = job.id;
        let req = intent::request(&job.question, job.today);
        // A new flag, so stopping the previous read does not stop this one.
        let stop = Arc::new(AtomicBool::new(false));
        self.read_stop = Arc::clone(&stop);
        self.reading_question = Some(job);
        let spawned = self.question_thread_ok()
            && spawn_question_thread(id, req, Arc::clone(&self.models), self.tx.clone(), stop);
        if !spawned {
            self.abandon_question(ix, todo);
        }
    }

    /// False when a test is checking a reader thread that cannot start.
    fn question_thread_ok(&self) -> bool {
        #[cfg(test)]
        {
            !self.fail_question_thread
        }
        #[cfg(not(test))]
        {
            let _ = self;
            true
        }
    }

    /// The reader thread did not start: end this question and try the waiting one.
    fn abandon_question(&mut self, ix: &mut FolderIndex, todo: &mut Todo) {
        if let Some(job) = self.reading_question.take() {
            self.send(unread(&job.first));
        }
        self.launch_queued(ix, todo);
    }

    /// The reader thread's answer for `id`. A result for some other id is ignored.
    fn complete_question(
        &mut self,
        ix: &mut FolderIndex,
        todo: &mut Todo,
        id: u64,
        result: Result<String, String>,
    ) {
        if self.reading_question.as_ref().is_none_or(|q| q.id != id) {
            return;
        }
        let job = self.reading_question.take().expect("checked");
        let answer = if self.is_latest(job.tab, id) {
            match result.and_then(|text| intent::merge(&job.rules, &text, &job.question, job.today))
            {
                // Nothing added, or the answer was thrown away: the rules stand.
                Ok(r) if r.by_model.any() => {
                    self.answer(ix, job.tab, id, &job.question, r.intent, r.by_model, false)
                }
                _ => unread(&job.first),
            }
        } else {
            unread(&job.first)
        };
        self.send(answer);
        // The read is no longer in flight. One file may be embedded here, before
        // the next read starts, so a stream of questions cannot starve the queue.
        // A question that arrived during the read is embedded in that same gap.
        self.yield_one_embed(ix, todo);
        self.launch_queued(ix, todo);
    }

    /// After a question read has finished, and before the next one starts: every
    /// [`QUESTION_READS_PER_EMBED`] such reads, embed one waiting file.
    fn yield_one_embed(&mut self, ix: &mut FolderIndex, todo: &mut Todo) {
        debug_assert!(
            self.reading_question.is_none(),
            "an embed between reads would cut the read in flight"
        );
        // The model file may have been replaced since the last embed. Do not
        // store a vector under the key those bytes no longer match.
        if self.refresh_model_key(ix, todo) {
            return;
        }
        if !self.embed_backlog(ix, todo) {
            self.question_reads_since_embed = 0;
            return;
        }
        // A backoff is not a free server. Leave the count so the next read after
        // the wait still moves toward one embed.
        if !self.files_waiting_to_embed(ix, todo) {
            return;
        }
        self.question_reads_since_embed += 1;
        if self.question_reads_since_embed < QUESTION_READS_PER_EMBED {
            return;
        }
        let Some(model) = self.settings.model.clone() else {
            return;
        };
        self.embed_one_file(ix, todo, &model);
    }

    /// Embeds the question that arrived during a read, then starts the next read.
    /// No read is in flight here, so the embed does not swap the server out from
    /// under one.
    fn launch_queued(&mut self, ix: &mut FolderIndex, todo: &mut Todo) {
        self.embed_deferred_questions(ix, todo);
        while !self.queued_questions.is_empty() {
            let next = self.queued_questions.remove(0);
            if self.is_latest(next.tab, next.id) {
                self.launch_question(ix, todo, next);
                return;
            }
            self.send(unread(&next.first));
        }
    }

    /// The newest question vector each tab skipped in [`Self::answer`] while a
    /// read was in flight. Words were already sent. This sends each of those
    /// searches again with its vector, still before the next read starts.
    /// An earlier search from the same tab is not here: that tab shows only its
    /// latest, and embedding the one it replaced would delay the next read.
    /// A question that is still queued keeps that vector on its rules answer, so
    /// a reader result that adds nothing does not put the words-only answer
    /// back. A search that is not going to be read has `reading` cleared, or
    /// the spinner would come back for a question the reader skipped.
    fn embed_deferred_questions(&mut self, ix: &mut FolderIndex, todo: &mut Todo) {
        let pending = std::mem::take(&mut self.deferred_embeds);
        if pending.is_empty() {
            return;
        }
        debug_assert!(
            self.reading_question.is_none(),
            "a question embed during a read would swap the server and cut the read"
        );
        for pending in pending {
            let mut answer = self.answer(
                ix,
                pending.tab,
                pending.id,
                &pending.question,
                pending.intent,
                pending.by_model,
                pending.reading,
            );
            // Ids are one sequence for the whole process (`ContentSearch`), so
            // each id is used once and matching the queued question by id is
            // enough. A `ContentSearch` per window would reuse ids, and this
            // find would have to key on `(tab, id)`.
            if let Some(queued) = self
                .queued_questions
                .iter_mut()
                .find(|q| q.id == pending.id)
            {
                queued.first = answer.clone();
            } else {
                answer.reading = false;
            }
            self.send(answer);
            if self.model_moved {
                self.follow_model_file(ix, todo);
            }
        }
    }

    /// Ends questions this tab left waiting, and stops a read it already has in
    /// flight. [`Engine::forget_tab`] has already cleared the latest id, before
    /// this command was sent. Clearing it again here would drop a newer search
    /// that replaced the closed one.
    /// The question vector is dropped first. Left in the list, it would be
    /// embedded when the read in flight finishes and sent as [`Meaning::Used`]
    /// after the unread reply.
    /// Another tab's read is left running. The next read starts only after this
    /// one has returned, so the one local server is not asked twice.
    fn forget_tab(&mut self, tab: u64) {
        self.drop_deferred_tab(tab);
        if self.reading_question.as_ref().is_some_and(|q| q.tab == tab) {
            self.read_stop.store(true, Ordering::SeqCst);
        }
        let queued = std::mem::take(&mut self.queued_questions);
        for waiting in queued {
            if waiting.tab == tab {
                self.send(unread(&waiting.first));
            } else {
                self.queued_questions.push(waiting);
            }
        }
    }

    /// The newest pending vector for this tab. A later search from the same
    /// tab replaces it and the entry moves to the back, so
    /// [`Self::embed_deferred_questions`] runs in search order. Replacing in
    /// place leaves an older tab between two searches of one text: the
    /// question-vector cache holds that text once, the second search misses,
    /// and it is embedded again. The one this replaces is not embedded. Any
    /// other tab stays where it is.
    fn remember_deferred(&mut self, pending: DeferredEmbed) {
        self.deferred_embeds.retain(|d| d.tab != pending.tab);
        self.deferred_embeds.push(pending);
    }

    /// This tab's search was answered without a vector left waiting (a cache
    /// hit, nothing left to embed, or the model failed), or the tab was closed.
    /// The older vector it had deferred would be embedded after the read for a
    /// result the tab will not show. Another tab's vector stays.
    fn drop_deferred_tab(&mut self, tab: u64) {
        self.deferred_embeds.retain(|d| d.tab != tab);
    }

    #[allow(clippy::too_many_arguments)]
    fn answer(
        &mut self,
        ix: &FolderIndex,
        tab: u64,
        id: u64,
        question: &str,
        intent: SearchIntent,
        by_model: Filled,
        reading: bool,
    ) -> Answer {
        let started = Instant::now();
        let semantic = if intent.semantic_text.trim().is_empty() {
            None
        } else {
            self.settings.model.clone()
        };
        let (vector, meaning) = match semantic {
            None => {
                // Not deferred, so [`remember_deferred`] does not replace
                // the vector this tab already left waiting. That one would
                // be embedded after the read. Another tab stays.
                self.drop_deferred_tab(tab);
                (None, Meaning::Off)
            }
            Some(m) => {
                let text = m.query_text(&intent.semantic_text);
                // Clone the cached vector before any later borrow of `self`.
                let cached = self
                    .question_vector
                    .as_ref()
                    .filter(|(t, _)| *t == text)
                    .map(|(_, v)| v.clone());
                if let Some(v) = cached {
                    // Not deferred, so [`remember_deferred`] does not replace
                    // the vector this tab already left waiting. That one would
                    // be embedded after the read. Another tab stays.
                    self.drop_deferred_tab(tab);
                    (Some(v), Meaning::Used)
                } else if self.model_moved {
                    // Maybe the old file's vectors and a question of the new one.
                    // Same as a cache hit: this tab is answered, so its older
                    // vector is not embedded later.
                    self.drop_deferred_tab(tab);
                    (None, Meaning::Failed(MODEL_CHANGING.into()))
                } else if self.reading_question.is_some() {
                    // One server. Embedding now would swap Extract for Embed.
                    // The in-flight read is given `swap_wait` (120s by default),
                    // and the read itself is allowed `READER_ANSWER` (15s).
                    // Words for now. The vector
                    // follows in [`Self::embed_deferred_questions`]. Stored even
                    // when this id is no longer latest: the other tab's search
                    // is already in the list, and this one must not drop it.
                    // The same tab's earlier vector is replaced and moved to
                    // the back instead.
                    self.remember_deferred(DeferredEmbed {
                        tab,
                        id,
                        question: question.to_string(),
                        intent: intent.clone(),
                        by_model,
                        reading,
                    });
                    (None, Meaning::Pending)
                } else {
                    // No read is in flight, so the one server can embed. Another
                    // tab may still have a vector waiting: that search is read
                    // later, and the vector is embedded in this same gap
                    // ([`Self::launch_queued`]). This tab has none waiting. A
                    // newer search from it would make this id not the latest,
                    // and [`Self::complete_question`] would not embed.
                    // [`Self::search`], [`Cmd::SearchFor`], and
                    // [`Self::embed_deferred_questions`] reach this branch
                    // after the gap has flushed, or with the list already
                    // taken. One latest id for the whole folder used to make
                    // the list empty here, because any deferred search had a
                    // newer id.
                    debug_assert!(
                        self.deferred_embeds.iter().all(|d| d.tab != tab),
                        "this tab's vector is still deferred while its latest read embeds"
                    );
                    match self.models.embed(&m, std::slice::from_ref(&text), true) {
                        Err(e) if e == MODEL_CHANGING => {
                            self.model_moved = true;
                            (None, Meaning::Failed(e))
                        }
                        Ok(mut v) if v.len() == 1 && v[0].len() == m.dim as usize => {
                            let v = v.remove(0);
                            self.question_vector = Some((text, v.clone()));
                            (Some(v), Meaning::Used)
                        }
                        Ok(v) if v.len() == 1 => {
                            let meaning = Meaning::Failed(format!(
                                "the model gave vectors of {} numbers, not {}",
                                v[0].len(),
                                m.dim
                            ));
                            (None, meaning)
                        }
                        Ok(_) => (None, Meaning::Failed("no vector".into())),
                        Err(e) => (None, Meaning::Failed(e)),
                    }
                }
            }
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
            by_model,
            reading,
            took: started.elapsed(),
            query_vector: vector,
        }
    }
}

/// The rules' answer again, no longer waiting for the model.
fn unread(first: &Answer) -> Answer {
    Answer {
        reading: false,
        ..first.clone()
    }
}

/// Sends [`Cmd::QuestionRead`] when dropped, including if the read panics.
struct QuestionReply {
    tx: Sender<Cmd>,
    id: u64,
    result: Option<Result<String, String>>,
}

impl Drop for QuestionReply {
    fn drop(&mut self) {
        let result = self
            .result
            .take()
            .unwrap_or_else(|| Err("the question reader stopped".into()));
        let _ = self.tx.send(Cmd::QuestionRead {
            id: self.id,
            result,
        });
    }
}

/// Asks the model on a thread named `aifm-qreader` and sends [`Cmd::QuestionRead`].
/// False when the thread cannot be started. `stop` makes the model call return.
fn spawn_question_thread(
    id: u64,
    req: ChatRequest,
    models: Arc<dyn Models>,
    tx: Sender<Cmd>,
    stop: Arc<AtomicBool>,
) -> bool {
    std::thread::Builder::new()
        .name("aifm-qreader".into())
        .spawn(move || {
            let mut reply = QuestionReply {
                tx,
                id,
                result: None,
            };
            let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                models.read_question(&req, &stop)
            }));
            reply.result = Some(match read {
                Ok(r) => r,
                Err(_) => Err("the question reader panicked".into()),
            });
        })
        .is_ok()
}

#[cfg(test)]
thread_local! {
    static KEY_READ_HOOK: std::cell::RefCell<Option<Box<dyn FnMut()>>> =
        const { std::cell::RefCell::new(None) };
    static NEXT_MODEL_SEEN: std::cell::RefCell<Option<Seen>> =
        const { std::cell::RefCell::new(None) };
}

/// The next embed reads `seen` instead of the file. Used when the disk cannot
/// produce that reading (a failed open kept as [`Seen::File`]).
#[cfg(test)]
pub(crate) fn override_next_seen(seen: Seen) {
    NEXT_MODEL_SEEN.with(|slot| *slot.borrow_mut() = Some(seen));
}

/// This embed's reading of the model file. Tests may substitute one reading.
fn seen_for_request(path: &Path) -> Seen {
    #[cfg(test)]
    if let Some(seen) = NEXT_MODEL_SEEN.with(|slot| slot.borrow_mut().take()) {
        return seen;
    }
    ModelFile::see(path)
}

/// Runs the test hook, if one is set, while a model key is about to be read.
#[cfg(test)]
fn fire_key_hook() {
    KEY_READ_HOOK.with(|hook| {
        if let Some(hook) = hook.borrow_mut().as_mut() {
            hook();
        }
    });
}

/// While this guard lives, `hook` runs on this thread after the model file is
/// stamped and before its key is read.
#[cfg(test)]
struct KeyReadHook;

#[cfg(test)]
fn on_key_read(hook: impl FnMut() + 'static) -> KeyReadHook {
    KEY_READ_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    KeyReadHook
}

#[cfg(test)]
impl Drop for KeyReadHook {
    fn drop(&mut self) {
        KEY_READ_HOOK.with(|slot| *slot.borrow_mut() = None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};

    use crate::search::query::SortKey;

    /// Puts texts about cats, money and meetings on their own axes; the rest on a fourth.
    struct Fake {
        fail: AtomicBool,
        embeds: AtomicUsize,
        /// File embeds (`for_question` is false).
        file_embeds: AtomicUsize,
        /// Embeds of either kind that started while a question read was in flight.
        embeds_during_read: AtomicUsize,
        reads: AtomicUsize,
        reading: String,
        /// How long reading a question takes.
        read_ms: AtomicU64,
        /// How long embedding takes.
        embed_ms: AtomicU64,
        /// Every text embedded, and whether it was a question.
        texts: Mutex<Vec<(String, bool)>>,
        /// How many more embeds answer that the model is being changed.
        changing: Mutex<usize>,
        /// Runs once, just before an embed answers that the model is changing,
        /// so a test can replace the model file during that call.
        on_model_change: Mutex<Option<Box<dyn FnMut() + Send>>>,
        /// Question reads in progress, and the most at once.
        in_flight: AtomicUsize,
        max_in_flight: AtomicUsize,
        /// When the question contains this, the answer sorts oldest.
        oldest_word: Mutex<Option<String>>,
        /// The next read panics, so the worker must still finish the search.
        panic_read: AtomicBool,
        /// The next `read_question` waits until the test releases it.
        read_hold: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
        /// The next `embed` waits until the test releases it.
        embed_hold: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
    }

    impl Fake {
        fn new(reading: &str) -> Arc<Fake> {
            Arc::new(Fake {
                fail: AtomicBool::new(false),
                embeds: AtomicUsize::new(0),
                file_embeds: AtomicUsize::new(0),
                embeds_during_read: AtomicUsize::new(0),
                reads: AtomicUsize::new(0),
                reading: reading.into(),
                read_ms: AtomicU64::new(0),
                embed_ms: AtomicU64::new(0),
                texts: Mutex::new(Vec::new()),
                changing: Mutex::new(0),
                on_model_change: Mutex::new(None),
                in_flight: AtomicUsize::new(0),
                max_in_flight: AtomicUsize::new(0),
                oldest_word: Mutex::new(None),
                panic_read: AtomicBool::new(false),
                read_hold: Mutex::new(None),
                embed_hold: Mutex::new(None),
            })
        }

        /// The next read or embed tells the test it has started, then waits.
        fn arm(slot: &Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>) -> Gate {
            let (entered_tx, entered_rx) = mpsc::channel();
            let (release_tx, release_rx) = mpsc::channel();
            *slot.lock().unwrap() = Some((entered_tx, release_rx));
            Gate {
                entered: entered_rx,
                release: release_tx,
            }
        }

        fn hold_next_read(self: &Arc<Self>) -> Gate {
            Self::arm(&self.read_hold)
        }

        fn hold_next_embed(self: &Arc<Self>) -> Gate {
            Self::arm(&self.embed_hold)
        }
    }

    /// Lets a test hold the next model call until [`Gate::release`].
    struct Gate {
        entered: mpsc::Receiver<()>,
        release: mpsc::Sender<()>,
    }

    impl Gate {
        fn entered(&self) {
            self.entered
                .recv_timeout(Duration::from_secs(5))
                .expect("the model call started");
        }

        fn release(self) {
            let _ = self.release.send(());
        }
    }

    fn wait_out(gate: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>) {
        let Some((entered, release)) = gate else {
            return;
        };
        let _ = entered.send(());
        let _ = release.recv();
    }

    /// True when `stop` is set before the test releases the gate. A release, or
    /// the gate being dropped, is not a stop.
    fn wait_until_release(
        gate: Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>,
        stop: &AtomicBool,
    ) -> bool {
        let Some((entered, release)) = gate else {
            return stop.load(Ordering::SeqCst);
        };
        let _ = entered.send(());
        loop {
            if stop.load(Ordering::SeqCst) {
                return true;
            }
            match release.recv_timeout(Duration::from_millis(20)) {
                Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return stop.load(Ordering::SeqCst);
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
    }

    impl Models for Fake {
        fn embed(
            &self,
            _: &EmbedModel,
            texts: &[String],
            q: bool,
        ) -> Result<Vec<Vec<f32>>, String> {
            self.embeds.fetch_add(1, Ordering::SeqCst);
            if !q {
                self.file_embeds.fetch_add(1, Ordering::SeqCst);
            }
            if self.in_flight.load(Ordering::SeqCst) > 0 {
                self.embeds_during_read.fetch_add(1, Ordering::SeqCst);
            }
            let mut seen = self.texts.lock().unwrap();
            seen.extend(texts.iter().map(|t| (t.clone(), q)));
            drop(seen);
            // Drop the lock before waiting. The guard would otherwise live for
            // the whole wait, and arming the next hold would deadlock.
            let embed_gate = self.embed_hold.lock().unwrap().take();
            wait_out(embed_gate);
            std::thread::sleep(Duration::from_millis(self.embed_ms.load(Ordering::SeqCst)));
            if self.fail.load(Ordering::SeqCst) {
                return Err("model down".into());
            }
            let mut changing = self.changing.lock().unwrap();
            if *changing > 0 {
                *changing -= 1;
                drop(changing);
                let hook = self.on_model_change.lock().unwrap().take();
                if let Some(mut hook) = hook {
                    hook();
                }
                return Err(MODEL_CHANGING.into());
            }
            drop(changing);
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

        fn read_question(&self, req: &ChatRequest, stop: &AtomicBool) -> Result<String, String> {
            if self.panic_read.load(Ordering::SeqCst) {
                panic!("question reader");
            }
            let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_in_flight.fetch_max(now, Ordering::SeqCst);
            self.reads.fetch_add(1, Ordering::SeqCst);
            // Drop the lock before waiting. The guard would otherwise live for
            // the whole wait, and arming the next hold would deadlock.
            let read_gate = self.read_hold.lock().unwrap().take();
            // A stopped read still reports the model's text. The worker must
            // throw that away because the tab is no longer the latest, and a
            // test can see it if the worker forgets to.
            let stopped = wait_until_release(read_gate, stop);
            if !stopped {
                std::thread::sleep(Duration::from_millis(self.read_ms.load(Ordering::SeqCst)));
            }
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            if stopped {
                return Ok(self.reading.clone());
            }
            let oldest = self
                .oldest_word
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|w| req.user.contains(w));
            if oldest {
                return Ok(READS_OLDEST.into());
            }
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
            latest: Arc::new(Mutex::new(HashMap::new())),
            stop_reading: Arc::new(AtomicBool::new(false)),
            question_vector: None,
            model_moved: false,
            keyed_file: None,
            refused_stamp: None,
            reread_key_after: None,
            reading_question: None,
            read_stop: Arc::new(AtomicBool::new(false)),
            queued_questions: Vec::new(),
            deferred_embeds: Vec::new(),
            question_reads_since_embed: 0,
            fail_question_thread: false,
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
            latest: Arc::new(Mutex::new(HashMap::new())),
            stop_reading: Arc::new(AtomicBool::new(false)),
            question_vector: None,
            model_moved: false,
            keyed_file: None,
            refused_stamp: None,
            reread_key_after: None,
            reading_question: None,
            read_stop: Arc::new(AtomicBool::new(false)),
            queued_questions: Vec::new(),
            deferred_embeds: Vec::new(),
            question_reads_since_embed: 0,
            fail_question_thread: false,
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
            // The child may still be starting (`CHILD_STARTUP`); the document
            // timeout is on top of that. This waits for the answer, and fails
            // when the child never gives one.
            let wait = super::super::worker::CHILD_STARTUP
                + super::super::extract::PDF_TIMEOUT
                + Duration::from_secs(5);
            let cmd = rx.recv_timeout(wait).expect("an answer");
            w.handle(cmd, ix, todo);
        }
    }

    /// Closing the search (dropping the engine) kills a child still reading, and the
    /// file is not recorded as unreadable (#32 Q1).
    #[test]
    fn closing_the_search_kills_the_reading_child() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("folder");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("slow.pdf"), "%TEST-HANG").unwrap();
        let (mut w, rx) = worker(&root, tmp.path().join("search"));
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.rescan(&mut ix, &mut todo);
        assert!(w.step(&mut ix, &mut todo));
        assert!(todo.in_child.is_some());
        std::thread::sleep(Duration::from_millis(200));
        let started = Instant::now();
        w.stop_reading.store(true, Ordering::SeqCst);
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Cmd::Read(r)) => assert!(matches!(r, Err(ExtractError::NoReader(_))), "{r:?}"),
            _ => panic!("no answer from the reader"),
        }
        assert!(started.elapsed() < Duration::from_secs(3));
        // The engine sets it when dropped.
        let e = Engine::start(w.settings.clone(), Fake::new(""), Arc::new(|| {}));
        let stop = e.stop_reading.clone();
        assert!(!stop.load(Ordering::SeqCst));
        drop(e);
        assert!(stop.load(Ordering::SeqCst));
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
                tab: 7,
                question: "slow".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "not kept waiting"
        );
        let answer = w
            .shared
            .lock()
            .unwrap()
            .answers
            .pop_front()
            .expect("answered");
        assert_eq!(answer.id, 7);
        // The text files are read meanwhile, not after the PDF.
        while w.step(&mut ix, &mut todo) {}
        assert!(todo.in_child.is_some(), "the PDF answered already");
        for name in ["a.txt", "b.txt"] {
            let text = &ix.entry(name).expect(name).text;
            assert_eq!(*text, super::super::index::Text::Read(5), "{name}");
        }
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

    /// A file changed while a child read it is read again when the child answers,
    /// even with no watcher event for it (a scan skips the file being read).
    #[test]
    fn a_file_changed_while_it_is_read_is_read_again() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("folder");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("f.pdf"), "%TEST-HANG").unwrap();
        let (mut w, rx) = worker(&root, tmp.path().join("search"));
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.rescan(&mut ix, &mut todo);
        assert!(w.step(&mut ix, &mut todo));
        assert!(todo.in_child.is_some());
        std::fs::write(root.join("f.pdf"), "%TEST-HANG, changed").unwrap();
        w.rescan(&mut ix, &mut todo);
        assert!(todo.read.is_empty());
        drain(&mut w, &mut ix, &mut todo, &rx);
        assert!(ix.is_current("f.pdf"), "the old reading was kept");
    }

    /// Files left for later are queued again once a while has passed and nothing
    /// else is to do.
    #[test]
    fn files_left_for_later_are_tried_again_after_a_while() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("folder");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("f.pdf"), "%TEST-HANG").unwrap();
        std::fs::write(root.join("a.txt"), "words").unwrap();
        let (mut w, rx) = worker(&root, tmp.path().join("search"));
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.rescan(&mut ix, &mut todo);
        drain(&mut w, &mut ix, &mut todo, &rx);
        assert_eq!(ix.later(), ["f.pdf"]);
        w.queue_later(&ix, &mut todo, Duration::from_secs(3600));
        assert!(todo.read.is_empty(), "too soon");
        w.queue_later(&ix, &mut todo, Duration::ZERO);
        assert_eq!(todo.read.iter().collect::<Vec<_>>(), ["f.pdf"]);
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

    /// A folder that is already indexed and then replaced by a directory
    /// symlink loses the files that were stored under it, and the link is
    /// not walked.
    #[cfg(unix)]
    #[test]
    fn a_directory_that_becomes_a_link_drops_what_was_indexed_under_it() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("folder");
        let sub = root.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("inside.txt"), "insidemarker").unwrap();
        let outside = tmp.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "zebrasecret").unwrap();
        let (mut w, _rx) = worker(&root, tmp.path().join("search"));
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.rescan(&mut ix, &mut todo);
        while w.step(&mut ix, &mut todo) {}
        let inside = ix.rel(&sub.join("inside.txt")).unwrap();
        assert!(
            ix.entry(&inside).is_some(),
            "the file under the folder was not indexed"
        );
        std::fs::remove_dir_all(&sub).unwrap();
        std::os::unix::fs::symlink(&outside, &sub).unwrap();
        w.handle(Cmd::Changed(vec![sub.clone()]), &mut ix, &mut todo);
        assert!(
            ix.entry(&inside).is_none(),
            "the indexed file stayed after its folder became a link"
        );
        let secret = format!(
            "{}/secret.txt",
            ix.rel(&sub).unwrap_or_else(|| "sub".into())
        );
        assert!(ix.entry(&secret).is_none(), "the link target was indexed");
        assert!(
            todo.read.iter().all(|rel| !rel.contains("secret")),
            "the link target was queued: {:?}",
            todo.read
        );
        assert_eq!(
            std::fs::read(outside.join("secret.txt")).unwrap(),
            b"zebrasecret"
        );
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
            assert!(Instant::now() < until, "waiting for {what}: {s:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Every answer to one search, up to the one not waiting for the model.
    fn answers(e: &Engine, id: u64, what: &str) -> Vec<Answer> {
        let until = Instant::now() + Duration::from_secs(30);
        let mut out = Vec::new();
        loop {
            if let Some(a) = e.take_answer() {
                assert_eq!(a.id, id);
                let done = !a.reading;
                out.push(a);
                if done {
                    return out;
                }
            }
            assert!(Instant::now() < until, "no answer to {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The final answer to `q`.
    fn ask(e: &Engine, id: u64, q: &str) -> Answer {
        e.search(id, q, id);
        answers(e, id, q).pop().unwrap()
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
        // A late watcher event from the index's own reads must settle before
        // the count is taken. Windows can deliver that event after Ready.
        std::thread::sleep(DEBOUNCE * 3);
        let calls = fake.embeds.load(Ordering::SeqCst);
        for name in ["pets.txt", "notes.txt", "sub/money.md"] {
            std::fs::read(s.root.join(name)).unwrap();
        }
        std::thread::sleep(DEBOUNCE * 3);
        assert_eq!(fake.embeds.load(Ordering::SeqCst), calls);
        let st = e.status();
        assert_eq!((st.phase, st.vectors), (Phase::Ready, 3));
    }

    /// The model's prompts (EmbeddingGemma 2's here) go before the question and
    /// before each piece of a file.
    #[test]
    fn the_models_prompts_are_put_before_questions_and_pieces() {
        let s = setup();
        let fake = Fake::new("{}");
        let e = start(&s, Some(model()), fake.clone(), false);
        wait(&e, "vectors", |s| s.phase == Phase::Ready && s.vectors == 3);
        ask(&e, 1, "반려묘");
        let texts = fake.texts.lock().unwrap().clone();
        let questions: Vec<&str> = texts
            .iter()
            .filter(|(_, q)| *q)
            .map(|(t, _)| t.as_str())
            .collect();
        assert_eq!(questions, ["task: search result | query: 반려묘"]);
        let pieces: Vec<&str> = texts
            .iter()
            .filter(|(_, q)| !*q)
            .map(|(t, _)| t.as_str())
            .collect();
        assert_eq!(pieces.len(), 3, "{pieces:?}");
        assert!(
            pieces.iter().all(|t| t.starts_with("title: none | text: ")),
            "{pieces:?}"
        );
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

    /// While the model is being changed, files wait a moment, not the failure
    /// backoff, and none is left out (히나타, PR #35).
    #[test]
    fn a_model_being_changed_is_waited_for_not_failed() {
        let s = setup();
        let fake = Fake::new("{}");
        *fake.changing.lock().unwrap() = 4;
        let e = start(&s, Some(model()), fake.clone(), false);
        let st = wait(&e, "vectors", |s| s.phase == Phase::Ready && s.vectors == 3);
        assert_eq!(st.embed_error, None);
        assert_eq!(*fake.changing.lock().unwrap(), 0);
    }

    /// A model that stays "being changed" is waited for without writing anything,
    /// up to [`MODEL_CHANGE_CAP`]; then it is an error, and waited for like one
    /// (히나타, PR #36).
    #[test]
    fn a_model_changing_for_too_long_is_an_error() {
        let s = setup();
        let (mut w, rx) = worker(&s.root, s.data.clone());
        let fake = Fake::new("");
        w.models = fake.clone();
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.handle(Cmd::SetModel(Some(model())), &mut ix, &mut todo);
        *fake.changing.lock().unwrap() = 1000;
        w.rescan(&mut ix, &mut todo);
        drain(&mut w, &mut ix, &mut todo, &rx);
        let error = |w: &Worker| w.shared.lock().unwrap().status.embed_error.clone();
        for _ in 0..40 {
            todo.embed_after = None;
            assert!(w.step(&mut ix, &mut todo));
            assert_eq!((todo.uncommitted, todo.embed.len()), (0, 3));
            assert_eq!(error(&w), None);
            assert!(todo.embed_after.unwrap() <= Instant::now() + MODEL_CHANGE_WAIT);
        }
        let since = Instant::now() - MODEL_CHANGE_CAP;
        todo.changing_since = Some(since);
        todo.embed_after = None;
        assert!(w.step(&mut ix, &mut todo));
        assert_eq!(error(&w), Some(MODEL_CHANGING.to_string()));
        assert!(todo.embed_after.unwrap() > Instant::now() + EMBED_BACKOFF / 2);
        assert_eq!(todo.changing_since, None);
        // Picking a model, or the model answering, starts the count again.
        todo.changing_since = Some(since);
        w.handle(Cmd::SetModel(Some(model())), &mut ix, &mut todo);
        assert_eq!(todo.changing_since, None);
        *fake.changing.lock().unwrap() = 0;
        todo.changing_since = Some(Instant::now());
        drain(&mut w, &mut ix, &mut todo, &rx);
        assert_eq!(ix.vector_count(), 3);
        assert_eq!((todo.changing_since, error(&w)), (None, None));
    }

    /// The vector files under `data`.
    fn vector_files(data: &Path) -> Vec<String> {
        let mut out = Vec::new();
        let mut dirs = vec![data.to_path_buf()];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                if e.path().is_dir() {
                    dirs.push(e.path());
                } else if d.ends_with("vectors") {
                    out.push(e.file_name().to_string_lossy().into_owned());
                }
            }
        }
        out
    }

    /// The user's model file replaced under the same name (히나타, PR #36), seen
    /// by a question or by a file: the vectors are made again under the new file's
    /// key, and the old file's are not kept beside them.
    #[test]
    fn a_replaced_model_file_gets_vectors_of_its_own() {
        let s = setup();
        let file = s._tmp.path().join("own.gguf");
        std::fs::write(&file, "the old model").unwrap();
        let mut m = model();
        m.id = "own".into();
        m.feature = None;
        m.file = Some(file.clone());
        let (mut w, rx) = worker(&s.root, s.data.clone());
        let fake = Fake::new("");
        w.models = fake.clone();
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.handle(Cmd::SetModel(Some(m.clone())), &mut ix, &mut todo);
        w.rescan(&mut ix, &mut todo);
        drain(&mut w, &mut ix, &mut todo, &rx);
        let mut keys = vec![ix.model_key().unwrap().to_string()];
        assert_eq!(ix.vector_count(), 3);
        assert_eq!(
            vector_files(&s.data),
            [super::super::vectors::file_name(&keys[0])]
        );
        let embeds = fake.embeds.load(Ordering::SeqCst);

        // Seen by a question: answered without the model, then all made again.
        std::fs::write(&file, "the new model, longer").unwrap();
        *fake.changing.lock().unwrap() = 1;
        w.question_vector = Some(("stale".into(), vec![0.0; 4]));
        let question = "고양이 사진".to_string();
        w.handle(
            Cmd::Search {
                id: 1,
                tab: 1,
                question,
            },
            &mut ix,
            &mut todo,
        );
        assert!(!w.model_moved && w.question_vector.is_none());
        assert_eq!(fake.embeds.load(Ordering::SeqCst), embeds + 1);
        keys.push(ix.model_key().unwrap().to_string());
        assert_eq!(keys[1], m.index_key().unwrap());
        assert_ne!(keys[1], keys[0]);
        assert_eq!(ix.vector_count(), 0);
        drain(&mut w, &mut ix, &mut todo, &rx);
        assert_eq!(ix.vector_count(), 3);
        assert_eq!(
            vector_files(&s.data),
            [super::super::vectors::file_name(&keys[1])]
        );

        // Seen while embedding a changed file.
        std::fs::write(&file, "the third model").unwrap();
        std::fs::write(s.root.join("notes.txt"), "회의록: 바뀐 일정").unwrap();
        *fake.changing.lock().unwrap() = 1;
        w.rescan(&mut ix, &mut todo);
        drain(&mut w, &mut ix, &mut todo, &rx);
        keys.push(ix.model_key().unwrap().to_string());
        assert_eq!(keys[2], m.index_key().unwrap());
        assert_ne!(keys[2], keys[1]);
        assert_eq!(todo.embed.len(), 3, "all waiting for the new file");
        std::thread::sleep(MODEL_CHANGE_WAIT);
        drain(&mut w, &mut ix, &mut todo, &rx);
        assert_eq!(ix.vector_count(), 3);
        assert_eq!(
            vector_files(&s.data),
            [super::super::vectors::file_name(&keys[2])]
        );

        // Changing again without a new file (the server catching up) starts nothing over.
        *fake.changing.lock().unwrap() = 1;
        w.question_vector = Some(("kept".into(), vec![0.0; 4]));
        w.handle(
            Cmd::Search {
                id: 2,
                tab: 2,
                question: "예산".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert_eq!(ix.vector_count(), 3);
        assert_eq!(ix.model_key(), Some(keys[2].as_str()));
        assert!(w.question_vector.is_some() && !w.model_moved);
        // A reading changed by hand sees it too.
        std::fs::write(&file, "the fourth model").unwrap();
        *fake.changing.lock().unwrap() = 1;
        let (question, q) = ("예산".to_string(), "예산");
        let (intent, by_model) = (parse(q, today()), Filled::default());
        w.handle(
            Cmd::SearchFor {
                id: 3,
                tab: 3,
                question,
                intent,
                by_model,
            },
            &mut ix,
            &mut todo,
        );
        let key_now = m.index_key().unwrap();
        assert_eq!(ix.model_key(), Some(key_now.as_str()));
        assert!(!w.model_moved && ix.vector_count() == 0);
        // Until then, no question is embedded.
        w.model_moved = true;
        let embeds = fake.embeds.load(Ordering::SeqCst);
        let q = "고양이";
        let a = w.answer(&ix, 3, 3, q, parse(q, today()), Filled::default(), false);
        assert_eq!(a.meaning, Meaning::Failed(MODEL_CHANGING.into()));
        assert_eq!(fake.embeds.load(Ordering::SeqCst), embeds);
    }

    /// A model file of the user's, four-number vectors, at `file`.
    fn own_model(file: &Path) -> EmbedModel {
        let mut m = model();
        m.id = "own".into();
        m.feature = None;
        m.file = Some(file.to_path_buf());
        m
    }

    /// The file replaced while this engine was not told — the server was stopped
    /// (idle, unload) or had already been restarted — so the next answer is Ok.
    /// New vectors are not stored under the old key (히나타, PR #36).
    #[test]
    fn a_replaced_model_file_is_rekeyed_without_being_told() {
        let s = setup();
        let file = s._tmp.path().join("own.gguf");
        std::fs::write(&file, b"model one").unwrap();
        let m = own_model(&file);
        let (mut w, rx) = worker(&s.root, s.data.clone());
        let fake = Fake::new("");
        w.models = fake.clone();
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.handle(Cmd::SetModel(Some(m.clone())), &mut ix, &mut todo);
        w.rescan(&mut ix, &mut todo);
        drain(&mut w, &mut ix, &mut todo, &rx);
        let old_key = ix.model_key().unwrap().to_string();
        let old_name = super::super::vectors::file_name(&old_key);
        assert_eq!(ix.vector_count(), 3);
        assert_eq!(
            vector_files(&s.data).as_slice(),
            std::slice::from_ref(&old_name)
        );

        // No MODEL_CHANGING: the server is already running the new file.
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&file, b"model two, other").unwrap();
        w.question_vector = Some(("stale".into(), vec![0.0; 4]));
        w.handle(
            Cmd::Search {
                id: 1,
                tab: 1,
                question: "고양이".into(),
            },
            &mut ix,
            &mut todo,
        );
        let new_key = m.index_key().unwrap();
        assert_ne!(new_key, old_key);
        assert_eq!(ix.model_key(), Some(new_key.as_str()));
        assert_eq!(ix.vector_count(), 0, "old vectors are not kept");
        assert_ne!(
            w.question_vector.as_ref().map(|q| q.0.as_str()),
            Some("stale"),
            "the old question vector is not used"
        );
        assert!(!vector_files(&s.data).iter().any(|n| n == &old_name));
        drain(&mut w, &mut ix, &mut todo, &rx);
        assert_eq!(ix.vector_count(), 3);
        assert_eq!(
            vector_files(&s.data),
            [super::super::vectors::file_name(&new_key)]
        );

        // Same size and modified time, other bytes: still the new file's key.
        let meta = std::fs::metadata(&file).unwrap();
        let (len, time) = (meta.len(), meta.modified().unwrap());
        std::thread::sleep(Duration::from_millis(20));
        let mut bytes = vec![b'Q'; len as usize];
        bytes[0] = b'R';
        std::fs::write(&file, &bytes).unwrap();
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(time)
            .unwrap();
        let kept = ix.model_key().unwrap().to_string();
        drain(&mut w, &mut ix, &mut todo, &rx);
        let again = m.index_key().unwrap();
        assert_ne!(again, kept);
        assert_eq!(ix.model_key(), Some(again.as_str()));
        assert_eq!(ix.vector_count(), 3);
        assert_eq!(
            vector_files(&s.data),
            [super::super::vectors::file_name(&again)]
        );
    }

    /// A search the user edited ([`Cmd::SearchFor`]) rekeys before it embeds the
    /// question. The idle tick is not what notices the swap (히나타, PR #36).
    #[test]
    fn a_search_for_just_after_a_swap_uses_the_new_key() {
        let s = setup();
        let file = s._tmp.path().join("own.gguf");
        std::fs::write(&file, b"model one").unwrap();
        let m = own_model(&file);
        let (mut w, rx) = worker(&s.root, s.data.clone());
        w.models = Fake::new("");
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.handle(Cmd::SetModel(Some(m.clone())), &mut ix, &mut todo);
        w.rescan(&mut ix, &mut todo);
        drain(&mut w, &mut ix, &mut todo, &rx);
        let old_key = ix.model_key().unwrap().to_string();
        assert_eq!(ix.vector_count(), 3);

        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&file, b"model two, other").unwrap();
        w.question_vector = Some(("stale".into(), vec![0.0; 4]));
        let intent = parse("고양이", today());
        w.handle(
            Cmd::SearchFor {
                id: 1,
                tab: 1,
                question: "고양이".into(),
                intent,
                by_model: Filled::default(),
            },
            &mut ix,
            &mut todo,
        );
        let new_key = m.index_key().unwrap();
        assert_ne!(new_key, old_key);
        assert_eq!(ix.model_key(), Some(new_key.as_str()));
        assert_eq!(ix.vector_count(), 0, "old vectors are not kept");
        assert_ne!(
            w.question_vector.as_ref().map(|q| q.0.as_str()),
            Some("stale")
        );
    }

    /// Two folders, one model file. The engine that is not the one told about
    /// the swap (the server already answers Ok) still stores nothing under the
    /// old key (히나타, PR #36).
    #[test]
    fn a_second_engine_rekeys_a_file_the_other_saw_first() {
        let a = setup();
        let b = setup();
        let file = a._tmp.path().join("shared.gguf");
        std::fs::write(&file, b"model one").unwrap();
        let m = own_model(&file);
        let (mut w1, rx1) = worker(&a.root, a.data.clone());
        let (mut w2, rx2) = worker(&b.root, b.data.clone());
        let fake1 = Fake::new("");
        let fake2 = Fake::new("");
        w1.models = fake1.clone();
        w2.models = fake2.clone();
        let mut ix1 = w1.open().unwrap();
        let mut ix2 = w2.open().unwrap();
        let mut t1 = Todo::default();
        let mut t2 = Todo::default();
        w1.handle(Cmd::SetModel(Some(m.clone())), &mut ix1, &mut t1);
        w2.handle(Cmd::SetModel(Some(m.clone())), &mut ix2, &mut t2);
        w1.rescan(&mut ix1, &mut t1);
        w2.rescan(&mut ix2, &mut t2);
        drain(&mut w1, &mut ix1, &mut t1, &rx1);
        drain(&mut w2, &mut ix2, &mut t2, &rx2);
        let old = ix2.model_key().unwrap().to_string();
        assert_eq!(ix1.model_key(), Some(old.as_str()));
        assert_eq!((ix1.vector_count(), ix2.vector_count()), (3, 3));

        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&file, b"model two, replaced").unwrap();
        // The first engine is told. The second is answered by the new server.
        *fake1.changing.lock().unwrap() = 1;
        std::fs::write(a.root.join("extra.txt"), "첫 폴더의 새 파일").unwrap();
        w1.rescan(&mut ix1, &mut t1);
        drain(&mut w1, &mut ix1, &mut t1, &rx1);
        if t1.embed_after.is_some() {
            std::thread::sleep(MODEL_CHANGE_WAIT);
            drain(&mut w1, &mut ix1, &mut t1, &rx1);
        }
        let new_key = m.index_key().unwrap();
        assert_ne!(new_key, old);
        assert_eq!(ix1.model_key(), Some(new_key.as_str()));
        assert_eq!(*fake2.changing.lock().unwrap(), 0);
        std::fs::write(b.root.join("extra.txt"), "둘째 폴더의 새 파일").unwrap();
        w2.rescan(&mut ix2, &mut t2);
        drain(&mut w2, &mut ix2, &mut t2, &rx2);
        assert_eq!(ix2.model_key(), Some(new_key.as_str()));
        assert_eq!(ix2.vector_count(), 4);
        assert_eq!(
            vector_files(&b.data),
            [super::super::vectors::file_name(&new_key)]
        );
    }

    /// An id that could not be read is not another file when its change time
    /// was read. A failed open, with no change time, is not the same file
    /// (issue #43). `==` would call the unknown node a difference because it
    /// is zeros (히나타, PR #36).
    #[test]
    fn an_unknown_file_id_is_not_another_model_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("m.gguf");
        std::fs::write(&path, b"model").unwrap();
        let known = ModelFile::of(&path).unwrap();
        let mut failed = known.clone();
        failed.node = [0; 4];
        failed.node_known = false;
        failed.change_known = false;
        assert_ne!(known, failed);
        assert!(!known.same_as(&failed));
        assert!(!Worker::same_model_file(Some(&known), Some(&failed)));
        if known.node[3] != 0 {
            let mut unknown = known.clone();
            unknown.node_known = false;
            assert!(known.same_as(&unknown));
            assert!(Worker::same_model_file(Some(&known), Some(&unknown)));
        }
        assert!(!Worker::same_model_file(Some(&known), None));
        // No file on either side is the same file, not a change (히나타, PR #36).
        assert!(Worker::same_model_file(None, None));
    }

    /// chmod 000, then restored: the key stays and the files are not embedded
    /// again (히나타, PR #36).
    #[cfg(unix)]
    #[test]
    fn an_unreadable_model_file_keeps_its_vectors() {
        use std::os::unix::fs::PermissionsExt;
        let s = setup();
        let file = s._tmp.path().join("own.gguf");
        std::fs::write(&file, b"model one").unwrap();
        let m = own_model(&file);
        let (mut w, rx) = worker(&s.root, s.data.clone());
        let fake = Fake::new("");
        w.models = fake.clone();
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.handle(Cmd::SetModel(Some(m.clone())), &mut ix, &mut todo);
        w.rescan(&mut ix, &mut todo);
        drain(&mut w, &mut ix, &mut todo, &rx);
        let key = ix.model_key().unwrap().to_string();
        let embeds = fake.embeds.load(Ordering::SeqCst);
        assert_eq!(ix.vector_count(), 3);
        let stamp = w.keyed_file.clone();

        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        if crate::test_perm::skip_unless_unreadable(
            &file,
            "an_unreadable_model_file_keeps_its_vectors",
        ) {
            assert_eq!(m.index_key(), None);
            drain(&mut w, &mut ix, &mut todo, &rx);
            assert_eq!(ix.model_key(), Some(key.as_str()));
            assert_eq!(ix.vector_count(), 3);
            assert_eq!(fake.embeds.load(Ordering::SeqCst), embeds);
            // The stamp is not replaced while the file cannot be read (히나타, PR #36).
            assert_eq!(w.keyed_file, stamp);
            assert_eq!(
                vector_files(&s.data),
                [super::super::vectors::file_name(&key)]
            );
        }

        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        drain(&mut w, &mut ix, &mut todo, &rx);
        let restored = m.index_key().unwrap();
        assert_eq!(restored, key);
        assert_eq!(ix.model_key(), Some(key.as_str()));
        assert_eq!(ix.vector_count(), 3);
        assert_eq!(fake.embeds.load(Ordering::SeqCst), embeds);
        assert!(w
            .keyed_file
            .as_ref()
            .unwrap()
            .same_as(&ModelFile::of(&file).unwrap()));
    }

    /// A file put in place of an unreadable one is not stored as the stamp until
    /// it can be read. Storing it would hide a same-size rewrite (히나타, PR #36).
    #[cfg(unix)]
    #[test]
    fn a_replace_while_unreadable_does_not_change_the_stamp() {
        use std::os::unix::fs::PermissionsExt;
        let s = setup();
        let file = s._tmp.path().join("own.gguf");
        std::fs::write(&file, b"model one").unwrap();
        let m = own_model(&file);
        let (mut w, rx) = worker(&s.root, s.data.clone());
        w.models = Fake::new("");
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.handle(Cmd::SetModel(Some(m.clone())), &mut ix, &mut todo);
        w.rescan(&mut ix, &mut todo);
        drain(&mut w, &mut ix, &mut todo, &rx);
        let stamp = w.keyed_file.clone();
        let key = ix.model_key().unwrap().to_string();
        w.question_vector = Some(("kept".into(), vec![0.0; 4]));

        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        let neu = s._tmp.path().join("own-new.gguf");
        std::fs::write(&neu, b"model two, replaced unseen").unwrap();
        std::fs::set_permissions(&neu, std::fs::Permissions::from_mode(0o000)).unwrap();
        std::fs::rename(&neu, &file).unwrap();
        if crate::test_perm::skip_unless_unreadable(
            &file,
            "a_replace_while_unreadable_does_not_change_the_stamp",
        ) {
            drain(&mut w, &mut ix, &mut todo, &rx);
            assert_eq!(w.keyed_file, stamp);
            assert_eq!(ix.model_key(), Some(key.as_str()));
            assert_eq!(
                w.question_vector.as_ref().map(|q| q.0.as_str()),
                Some("kept")
            );
            assert!(todo.embed.is_empty());
        }

        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        drain(&mut w, &mut ix, &mut todo, &rx);
        let new_key = m.index_key().unwrap();
        assert_ne!(new_key, key);
        assert_eq!(ix.model_key(), Some(new_key.as_str()));
        assert_eq!(ix.vector_count(), 3);
    }

    /// Picking the model again while its file cannot be read does not queue the
    /// files over, and does not drop the question vector (히나타, PR #36).
    #[cfg(unix)]
    #[test]
    fn picking_an_unreadable_model_again_changes_nothing() {
        use std::os::unix::fs::PermissionsExt;
        let s = setup();
        let file = s._tmp.path().join("own.gguf");
        std::fs::write(&file, b"model one").unwrap();
        let m = own_model(&file);
        let (mut w, rx) = worker(&s.root, s.data.clone());
        w.models = Fake::new("");
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.handle(Cmd::SetModel(Some(m.clone())), &mut ix, &mut todo);
        w.rescan(&mut ix, &mut todo);
        drain(&mut w, &mut ix, &mut todo, &rx);
        w.question_vector = Some(("kept".into(), vec![0.0; 4]));
        let stamp = w.keyed_file.clone();
        let key = ix.model_key().unwrap().to_string();

        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        if crate::test_perm::skip_unless_unreadable(
            &file,
            "picking_an_unreadable_model_again_changes_nothing",
        ) {
            w.handle(Cmd::SetModel(Some(m.clone())), &mut ix, &mut todo);
            assert_eq!(ix.model_key(), Some(key.as_str()));
            assert_eq!(w.keyed_file, stamp);
            assert_eq!(
                w.question_vector.as_ref().map(|q| q.0.as_str()),
                Some("kept")
            );
            assert!(todo.embed.is_empty());
            assert_eq!(ix.vector_count(), 3);
        }
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    }

    /// The stamp stored with a key is the file from before the bytes were read,
    /// even when the file changes during that read (히나타, PR #36).
    #[test]
    fn a_rewrite_during_the_key_read_is_not_the_stored_stamp() {
        let s = setup();
        let file = s._tmp.path().join("own.gguf");
        std::fs::write(&file, b"model one").unwrap();
        let m = own_model(&file);
        let (mut w, _rx) = worker(&s.root, s.data.clone());
        w.models = Fake::new("");
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        let before = ModelFile::of(&file).unwrap();
        let path = file.clone();
        let _hook = on_key_read(move || {
            std::fs::write(&path, b"rewritten during the read").unwrap();
        });
        w.handle(Cmd::SetModel(Some(m.clone())), &mut ix, &mut todo);
        drop(_hook);
        assert!(
            w.keyed_file.as_ref().unwrap().same_as(&before),
            "the stamp is the file from before the read"
        );
        let after = ModelFile::of(&file).unwrap();
        assert!(!before.same_as(&after));
        assert!(!w.keyed_file.as_ref().unwrap().same_as(&after));
    }

    /// Starting while the file cannot be read stores no stamp. A rewrite during
    /// the key read at start is not stored as that read's file (히나타, PR #36).
    #[cfg(unix)]
    #[test]
    fn starting_on_an_unreadable_model_stores_no_stamp() {
        use std::os::unix::fs::PermissionsExt;
        let s = setup();
        let file = s._tmp.path().join("own.gguf");
        std::fs::write(&file, b"model one").unwrap();
        let m = own_model(&file);
        let (mut w, _rx) = worker(&s.root, s.data.clone());
        let mut ix = w.open().unwrap();
        let known = ModelFile::of(&file).unwrap();
        w.keyed_file = Some(known);
        w.settings.model = Some(m.clone());
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        if crate::test_perm::skip_unless_unreadable(
            &file,
            "starting_on_an_unreadable_model_stores_no_stamp",
        ) {
            w.bind_model_at_start(&mut ix);
            assert!(w.keyed_file.is_none());
            assert!(ix.model_key().is_none());
        }
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();

        let before = ModelFile::of(&file).unwrap();
        let path = file.clone();
        let _hook = on_key_read(move || {
            std::fs::write(&path, b"rewritten during the start read").unwrap();
        });
        w.bind_model_at_start(&mut ix);
        drop(_hook);
        assert!(w.keyed_file.as_ref().unwrap().same_as(&before));
    }

    /// An unknown id with no change time is not stored over a known stamp, so a
    /// later file of the same size and time is still another file. A change time
    /// with an unknown id is kept (히나타, PR #36).
    #[test]
    fn an_unknown_stamp_is_not_stored_over_a_known_one() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("m.gguf");
        std::fs::write(&path, b"model").unwrap();
        let (mut w, _rx) = worker(dir.path(), dir.path().join("search"));
        let known = ModelFile::of(&path).unwrap();
        w.keyed_file = Some(known.clone());
        let mut unknown = known.clone();
        unknown.node = [0; 4];
        unknown.node_known = false;
        unknown.change_known = false;
        w.remember_stamp(Some(unknown));
        let kept = w.keyed_file.clone().unwrap();
        assert!(kept.node_known);
        assert!(kept.same_as(&known));
        let mut rewritten = known.clone();
        rewritten.node[0] = rewritten.node[0].wrapping_add(1);
        assert!(
            !kept.same_as(&rewritten),
            "the known id still tells the rewrite apart"
        );
        let mut with_change = known.clone();
        with_change.node_known = false;
        with_change.node = [0, 0, 0, 42];
        w.remember_stamp(Some(with_change));
        assert_eq!(w.keyed_file.as_ref().unwrap().node[3], 42);
        assert!(!w.keyed_file.as_ref().unwrap().node_known);
    }

    /// `None` from a failed read does not drop the stamp of a user file. A
    /// pinned model has no file, so `None` there still clears (issue #43).
    #[test]
    fn a_missing_reading_does_not_drop_the_stored_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("m.gguf");
        std::fs::write(&path, b"model").unwrap();
        let (mut w, _rx) = worker(dir.path(), dir.path().join("search"));
        let known = ModelFile::of(&path).unwrap();
        w.keyed_file = Some(known.clone());
        w.settings.model = Some(own_model(&path));
        w.remember_stamp(None);
        assert!(
            w.keyed_file.as_ref().unwrap().same_as(&known),
            "the stored stamp stays"
        );
        let mut pinned = own_model(&path);
        pinned.file = None;
        w.settings.model = Some(pinned);
        w.remember_stamp(None);
        assert!(w.keyed_file.is_none(), "a pinned model clears the stamp");
    }

    /// While the attribute open fails, the same size does not read the key.
    /// A new size does, so the old model's vectors are not kept (issue #43).
    #[test]
    fn a_failed_open_rereads_the_key_only_when_the_size_changes() {
        let s = setup();
        let file = s._tmp.path().join("own.gguf");
        std::fs::write(&file, b"model one").unwrap();
        let m = own_model(&file);
        let (mut w, rx) = worker(&s.root, s.data.clone());
        w.models = Fake::new("");
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.handle(Cmd::SetModel(Some(m)), &mut ix, &mut todo);
        w.rescan(&mut ix, &mut todo);
        drain(&mut w, &mut ix, &mut todo, &rx);
        let stamp = w.keyed_file.clone().expect("the file was stamped");

        super::super::models::reset_index_key_reads();
        assert!(!w.refresh_seen(&mut ix, &mut todo, Some(Seen::Unopened(Some(stamp.meta())))));
        assert_eq!(super::super::models::index_key_reads(), 0);

        let mut bigger = stamp.meta();
        bigger.size += 1;
        super::super::models::reset_index_key_reads();
        for _ in 0..5 {
            let _ = w.refresh_seen(
                &mut ix,
                &mut todo,
                Some(Seen::Unopened(Some(bigger.clone()))),
            );
        }
        assert_eq!(
            super::super::models::index_key_reads(),
            1,
            "the same failed open reads the key once, not on every tick"
        );
        assert_eq!(
            w.refused_stamp.as_ref().map(|s| s.size),
            Some(bigger.size),
            "the failed open's size is the baseline for the next tick"
        );
        assert!(
            w.keyed_file.as_ref().unwrap().same_as(&stamp),
            "the stamp the key was built from stays until a real reading"
        );

        let mut later = bigger.clone();
        later.size += 1;
        super::super::models::reset_index_key_reads();
        let _ = w.refresh_seen(&mut ix, &mut todo, Some(Seen::Unopened(Some(later))));
        assert_eq!(
            super::super::models::index_key_reads(),
            1,
            "a further size change reads the key again"
        );
    }

    /// The key changed while the attribute open was failing. Later ticks with
    /// that same size and time do not read it again. Dropping
    /// [`Worker::note_unopened`] on the key-changed branch reads it on every
    /// tick. The failed metadata is not the real file's size, so the stamp
    /// stored from the re-read cannot be what holds those ticks.
    #[test]
    fn a_changed_key_during_a_failed_open_is_not_read_on_every_tick() {
        let s = setup();
        let file = s._tmp.path().join("own.gguf");
        std::fs::write(&file, b"model one").unwrap();
        let m = own_model(&file);
        let (mut w, rx) = worker(&s.root, s.data.clone());
        w.models = Fake::new("");
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.handle(Cmd::SetModel(Some(m.clone())), &mut ix, &mut todo);
        w.rescan(&mut ix, &mut todo);
        drain(&mut w, &mut ix, &mut todo, &rx);
        let old_key = ix.model_key().unwrap().to_string();

        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&file, b"model two, a different file").unwrap();
        let real = ModelFile::of(&file).unwrap();
        assert_ne!(m.index_key().as_deref(), Some(old_key.as_str()));
        let mut failed = real.meta();
        failed.size = real.size.saturating_add(50);

        super::super::models::reset_index_key_reads();
        assert!(w.refresh_seen(
            &mut ix,
            &mut todo,
            Some(Seen::Unopened(Some(failed.clone())))
        ));
        assert_ne!(ix.model_key().unwrap(), old_key);
        assert_eq!(
            super::super::models::index_key_reads(),
            1,
            "the changed key is read once"
        );
        for _ in 0..5 {
            assert!(!w.refresh_seen(
                &mut ix,
                &mut todo,
                Some(Seen::Unopened(Some(failed.clone())))
            ));
        }
        assert_eq!(
            super::super::models::index_key_reads(),
            1,
            "the same failed open does not read the key again"
        );
    }

    /// The key changed while the open was failing, and the re-read could not
    /// open the file, so no stamp came back. The old stamp is not kept. If it
    /// were, the file returning to that size would match and the key would
    /// not be read. Nothing here waits on the server's model-change path.
    #[test]
    fn a_failed_open_that_changes_the_key_is_read_when_the_old_size_returns() {
        let s = setup();
        let file = s._tmp.path().join("own.gguf");
        let bytes = b"model one";
        std::fs::write(&file, bytes).unwrap();
        let m = own_model(&file);
        let (mut w, rx) = worker(&s.root, s.data.clone());
        w.models = Fake::new("");
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.handle(Cmd::SetModel(Some(m.clone())), &mut ix, &mut todo);
        w.rescan(&mut ix, &mut todo);
        drain(&mut w, &mut ix, &mut todo, &rx);
        let old = w.keyed_file.clone().expect("the file was stamped");
        let old_key = ix.model_key().unwrap().to_string();

        // Gone, so `ModelFile::of` is `None` while the key can still be
        // computed. A missing file is not the old key.
        std::fs::remove_file(&file).unwrap();
        let mut failed = old.meta();
        failed.size = old.size.saturating_add(1);
        assert_ne!(m.index_key().as_deref(), Some(old_key.as_str()));
        assert!(w.refresh_seen(&mut ix, &mut todo, Some(Seen::Unopened(Some(failed)))));
        assert!(
            w.keyed_file.as_ref().is_none_or(|k| !k.same_as(&old)),
            "the old stamp is not the file this key was built from"
        );
        let missing_key = ix.model_key().unwrap().to_string();
        assert_ne!(missing_key, old_key);

        // Back at the old size. The reading is the stamp the first key was
        // built from. Keeping that stamp would not read the key.
        std::fs::write(&file, bytes).unwrap();
        super::super::models::reset_index_key_reads();
        let _ = w.refresh_seen(&mut ix, &mut todo, Some(Seen::File(old)));
        assert_eq!(
            super::super::models::index_key_reads(),
            1,
            "the old size is read again"
        );
        assert_eq!(ix.model_key(), m.index_key().as_deref());
        assert_ne!(ix.model_key().unwrap(), missing_key);
    }

    /// The model file was missing when the server started and is here now.
    /// The window stays on the preparing wait: no model-failed banner, the
    /// files stay queued, and only the runtime server is reloaded.
    #[test]
    fn a_model_that_appears_keeps_the_window_waiting() {
        use crate::llm::store::Layout;
        use crate::llm::supervisor::{self, SupervisorConfig};

        let s = setup();
        let file = s._tmp.path().join("own.gguf");
        std::fs::write(&file, b"model one").unwrap();
        let m = own_model(&file);
        let layout = Layout::new(s._tmp.path().join("runtime"));
        let mut cfg = SupervisorConfig::new(layout.clone());
        cfg.request_timeout = Duration::from_millis(200);
        let sup = supervisor::register(cfg);
        struct Stop(Arc<supervisor::RuntimeSupervisor>);
        impl Drop for Stop {
            fn drop(&mut self) {
                self.0.shutdown();
            }
        }
        let _stop = Stop(sup.clone());
        sup.ready_for_test(None, None);

        let (mut w, rx) = worker(&s.root, s.data.clone());
        w.models = Arc::new(LocalModels { layout });
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.handle(Cmd::SetModel(Some(m)), &mut ix, &mut todo);
        w.rescan(&mut ix, &mut todo);
        let mut spins = 0;
        while !todo.read.is_empty() || todo.in_child.is_some() {
            spins += 1;
            assert!(spins < 30, "the files were not read");
            if !w.step(&mut ix, &mut todo) && todo.in_child.is_some() {
                let cmd = rx.recv_timeout(Duration::from_secs(5)).expect("a read");
                w.handle(cmd, &mut ix, &mut todo);
            }
        }
        assert!(!todo.embed.is_empty(), "files are waiting to be embedded");
        assert!(w.step(&mut ix, &mut todo), "one embed runs");

        let status = w.shared.lock().unwrap().status.clone();
        assert_eq!(status.embed_error, None, "the wait is not a model failure");
        assert!(
            matches!(
                status.phase,
                Phase::Reading { .. } | Phase::Embedding { .. } | Phase::WaitingToEmbed
            ),
            "the window stays on a waiting phase, got {:?}",
            status.phase
        );
        assert!(!todo.embed.is_empty(), "the files stay queued");
        let again_at = todo.embed_after.expect("the embed waits, then tries again");
        assert!(again_at <= Instant::now() + MODEL_CHANGE_WAIT);
        assert!(again_at > Instant::now());

        let (stops, unloads, closing, shut_down) = sup.test_stop_state();
        assert_eq!(stops, 1, "the runtime server is reloaded once");
        assert_eq!(unloads, 0, "unload all is not asked");
        assert!(!closing && !shut_down, "the window process stays open");
        // Still inside the wait, so another step does not start the server.
        if again_at > Instant::now() {
            assert!(!w.step(&mut ix, &mut todo));
            assert_eq!(sup.test_stop_state().0, 1);
        }
    }

    /// The start keeps missing the file and every request sees it. The server
    /// restarts once for that appearance, and once more when the file really
    /// changes, not on every request. A restart on every request would wait
    /// past [`MODEL_CHANGE_CAP`] and show the failure banner. The reading is
    /// the one the first request stored.
    #[test]
    fn a_start_that_keeps_missing_the_file_restarts_once() {
        use crate::llm::launch::{stamp_for_start, Role};
        use crate::llm::store::Layout;
        use crate::llm::supervisor::{self, SupervisorConfig};

        let s = setup();
        let file = s._tmp.path().join("own.gguf");
        std::fs::write(&file, b"model one").unwrap();
        let real = ModelFile::of(&file).unwrap();
        let m = own_model(&file);
        let layout = Layout::new(s._tmp.path().join("runtime"));
        let mut cfg = SupervisorConfig::new(layout.clone());
        cfg.request_timeout = Duration::from_millis(200);
        let sup = supervisor::register(cfg);
        struct Stop(Arc<supervisor::RuntimeSupervisor>);
        impl Drop for Stop {
            fn drop(&mut self) {
                self.0.shutdown();
            }
        }
        let _stop = Stop(sup.clone());
        sup.ready_for_test(None, None);

        let models = LocalModels { layout };
        let err = models
            .embed(&m, &["hello".into()], false)
            .expect_err("the server that started without the file is not serving");
        assert_eq!(err, MODEL_CHANGING);
        assert_eq!(sup.test_stop_state().0, 1, "one restart");
        let remembered = sup
            .restart_file_for_test(Role::Embed)
            .expect("the reading taken at the restart is kept");
        assert!(remembered.same_as(&real));

        let mut restarts = 1u32;
        for _ in 0..99 {
            // Each new start races and sees nothing. It keeps the reading
            // from the restart, and the request sees the file.
            let stored = stamp_for_start(Seen::Missing, Some(&remembered));
            match request_stamp(stored.as_ref(), Seen::File(real.clone())) {
                RequestStamp::Restart => restarts += 1,
                RequestStamp::Serve { .. } => {}
                RequestStamp::Wait => panic!("a visible file is not a wait"),
            }
        }
        assert_eq!(restarts, 1, "the race restarts once, not on every request");

        let mut changed = real.clone();
        changed.size += 1;
        let stored = stamp_for_start(Seen::Missing, Some(&remembered));
        match request_stamp(stored.as_ref(), Seen::File(changed.clone())) {
            RequestStamp::Restart => restarts += 1,
            other => panic!("a real change restarts, got {other:?}"),
        }
        let stored = stamp_for_start(Seen::Missing, Some(&changed));
        for _ in 0..99 {
            match request_stamp(stored.as_ref(), Seen::File(changed.clone())) {
                RequestStamp::Restart => restarts += 1,
                RequestStamp::Serve { .. } => {}
                RequestStamp::Wait => panic!("a visible file is not a wait"),
            }
        }
        assert_eq!(restarts, 2, "one restart for each real change");
        assert!(
            MODEL_CHANGE_WAIT.saturating_mul(restarts) < MODEL_CHANGE_CAP,
            "these restarts stay inside the wait"
        );
        assert!(
            MODEL_CHANGE_WAIT.saturating_mul(100) >= MODEL_CHANGE_CAP,
            "a restart on every request would show the failure banner"
        );
    }

    /// The stamp kept with the key is the file from before it was read. A rewrite
    /// after that is not stored as if it were that file (히나타, PR #36).
    #[test]
    fn the_model_file_is_stamped_before_its_key_is_read() {
        let s = setup();
        let file = s._tmp.path().join("own.gguf");
        std::fs::write(&file, b"model one").unwrap();
        let m = own_model(&file);
        let (mut w, rx) = worker(&s.root, s.data.clone());
        w.models = Fake::new("");
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        let stamped = ModelFile::of(&file).unwrap();
        w.handle(Cmd::SetModel(Some(m.clone())), &mut ix, &mut todo);
        w.rescan(&mut ix, &mut todo);
        drain(&mut w, &mut ix, &mut todo, &rx);
        assert!(w.keyed_file.as_ref().unwrap().same_as(&stamped));
        let key = ix.model_key().unwrap().to_string();
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&file, b"model one rewritten").unwrap();
        let now = ModelFile::of(&file).unwrap();
        assert!(!w.keyed_file.as_ref().unwrap().same_as(&now));
        drain(&mut w, &mut ix, &mut todo, &rx);
        let new_key = m.index_key().unwrap();
        assert_ne!(new_key, key);
        assert_eq!(ix.model_key(), Some(new_key.as_str()));
        assert!(w.keyed_file.as_ref().unwrap().same_as(&now));
        assert_eq!(ix.vector_count(), 3);
        assert_eq!(
            vector_files(&s.data),
            [super::super::vectors::file_name(&new_key)]
        );
    }

    /// A refresh stamps the file before the key read, and reads that key once.
    /// A second read, or a stamp taken after the read, would miss a rewrite that
    /// happens while the ends are being read (히나타, PR #38).
    #[test]
    fn a_refresh_reads_the_key_once_and_stamps_first() {
        let s = setup();
        let file = s._tmp.path().join("own.gguf");
        std::fs::write(&file, b"model one").unwrap();
        let m = own_model(&file);
        let (mut w, rx) = worker(&s.root, s.data.clone());
        w.models = Fake::new("");
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.handle(Cmd::SetModel(Some(m.clone())), &mut ix, &mut todo);
        w.rescan(&mut ix, &mut todo);
        drain(&mut w, &mut ix, &mut todo, &rx);

        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&file, b"model two").unwrap();
        let during = ModelFile::of(&file).unwrap();
        let path = file.clone();
        let _hook = on_key_read(move || {
            std::fs::write(&path, b"model three, during the read").unwrap();
        });
        super::super::models::reset_index_key_reads();
        assert!(w.refresh_model_key(&mut ix, &mut todo));
        drop(_hook);
        assert_eq!(
            super::super::models::index_key_reads(),
            1,
            "the key is read once; set_model would read it again"
        );
        let after = ModelFile::of(&file).unwrap();
        assert!(
            !during.same_as(&after),
            "the hook ran between the stamp and the key"
        );
        assert!(
            w.keyed_file.as_ref().unwrap().same_as(&during),
            "the stamp is the file from before the read"
        );
        assert!(!w.keyed_file.as_ref().unwrap().same_as(&after));
        assert_eq!(ix.model_key(), Some(m.index_key().unwrap().as_str()));
    }

    /// A stamp that cannot be stored is not a reason to read the 2 MiB key on
    /// every tick. A different size still reads at once, and once the wait has
    /// passed the key is read again (히나타, PR #38).
    #[test]
    fn a_refused_stamp_does_not_reread_the_key_every_tick() {
        let s = setup();
        let file = s._tmp.path().join("own.gguf");
        std::fs::write(&file, b"model one").unwrap();
        let m = own_model(&file);
        let (mut w, rx) = worker(&s.root, s.data.clone());
        w.models = Fake::new("");
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.handle(Cmd::SetModel(Some(m.clone())), &mut ix, &mut todo);
        w.rescan(&mut ix, &mut todo);
        drain(&mut w, &mut ix, &mut todo, &rx);
        let key = ix.model_key().unwrap().to_string();

        let real = ModelFile::of(&file).unwrap();
        let mut unknown = real.clone();
        unknown.node = [0; 4];
        unknown.node_known = false;
        unknown.change_known = false;
        w.keyed_file = None;
        w.remember_stamp(Some(unknown));
        assert!(w.keyed_file.is_none());
        assert!(w.reread_key_after.is_some());
        super::super::models::reset_index_key_reads();
        assert!(!w.refresh_model_key(&mut ix, &mut todo));
        assert_eq!(super::super::models::index_key_reads(), 0);
        assert_eq!(ix.model_key(), Some(key.as_str()));

        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&file, b"model one, bigger now").unwrap();
        super::super::models::reset_index_key_reads();
        assert!(w.refresh_model_key(&mut ix, &mut todo));
        assert_eq!(super::super::models::index_key_reads(), 1);
        assert_ne!(ix.model_key().unwrap(), key);

        let real = ModelFile::of(&file).unwrap();
        let mut unknown = real.clone();
        unknown.node = [0; 4];
        unknown.node_known = false;
        unknown.change_known = false;
        w.keyed_file = None;
        w.remember_stamp(Some(unknown));
        w.reread_key_after = Some(Instant::now() - Duration::from_secs(1));
        super::super::models::reset_index_key_reads();
        assert!(!w.refresh_model_key(&mut ix, &mut todo));
        assert_eq!(super::super::models::index_key_reads(), 1);
        assert!(w.keyed_file.as_ref().unwrap().node_known);
    }

    /// A refused stamp waits on path, size and modified time together. Dropping
    /// either comparison would keep waiting after that one field changed, and
    /// the key would not be read (히나타, PR #38).
    #[test]
    fn a_refused_stamp_waits_only_while_size_and_time_match() {
        let dir = tempfile::tempdir().unwrap();
        let (mut w, _rx) = worker(dir.path(), dir.path().join("search"));
        let path = dir.path().join("m.gguf");
        let modified = std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let seen = ModelFile {
            path: path.clone(),
            size: 10,
            modified: Some(modified),
            node: [0; 4],
            node_known: false,
            change_known: false,
        };
        w.refused_stamp = Some(seen.clone());
        w.reread_key_after = Some(Instant::now() + Duration::from_secs(30));
        assert!(w.stamp_reread_waiting(Some(&seen)));

        let mut size_only = seen.clone();
        size_only.size = 11;
        assert!(
            !w.stamp_reread_waiting(Some(&size_only)),
            "a different size is read at once"
        );
        let mut time_only = seen.clone();
        time_only.modified = Some(modified + Duration::from_secs(1));
        assert!(
            !w.stamp_reread_waiting(Some(&time_only)),
            "a different modified time is read at once"
        );
    }

    /// The pause after a refused stamp is 30 seconds, not a much longer wait
    /// that would skip the retry for a practical run (히나타, PR #38).
    #[test]
    fn a_refused_stamp_is_tried_again_after_thirty_seconds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("m.gguf");
        std::fs::write(&path, b"model").unwrap();
        let (mut w, _rx) = worker(dir.path(), dir.path().join("search"));
        let mut unknown = ModelFile::of(&path).unwrap();
        unknown.node = [0; 4];
        unknown.node_known = false;
        unknown.change_known = false;
        w.remember_stamp(Some(unknown.clone()));
        let until = w.reread_key_after.expect("a refused stamp sets a deadline");
        let left = until.saturating_duration_since(Instant::now());
        assert!(
            left > Duration::from_secs(25) && left <= Duration::from_secs(30),
            "the wait is 30 seconds, got {left:?}"
        );
        assert!(w.stamp_reread_waiting(Some(&unknown)));
    }

    /// A known id whose change time was not read still matches on Windows, and
    /// the stored stamp takes the time once it is read, so the next rewrite is
    /// seen. On Unix a zero nanosecond count is a real value, so the key is
    /// read and the real stamp replaces it (히나타, PR #38).
    #[test]
    fn a_known_stamp_learns_a_change_time_read_later() {
        let s = setup();
        let file = s._tmp.path().join("own.gguf");
        std::fs::write(&file, b"model one").unwrap();
        let m = own_model(&file);
        let (mut w, rx) = worker(&s.root, s.data.clone());
        w.models = Fake::new("");
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.handle(Cmd::SetModel(Some(m)), &mut ix, &mut todo);
        w.rescan(&mut ix, &mut todo);
        drain(&mut w, &mut ix, &mut todo, &rx);

        let real = ModelFile::of(&file).unwrap();
        let mut missing = real.clone();
        missing.node[3] = 0;
        missing.change_known = false;
        w.keyed_file = Some(missing);
        super::super::models::reset_index_key_reads();
        let changed = w.refresh_model_key(&mut ix, &mut todo);
        let reads = super::super::models::index_key_reads();
        let stored = w.keyed_file.clone().unwrap();
        if real.node[3] == 0 {
            assert!(!changed);
            assert_eq!(reads, 0);
            assert_eq!(stored.node[3], 0);
        } else if cfg!(windows) {
            assert!(!changed, "learning the time is not a new file");
            assert_eq!(reads, 0);
            assert_eq!(stored.node[3], real.node[3]);
            let mut rewritten = real.clone();
            rewritten.node[3] = real.node[3].wrapping_add(1);
            assert!(!stored.same_as(&rewritten));
        } else {
            assert_eq!(
                reads, 1,
                "unix keeps a zero nanosecond count as its own value"
            );
            assert!(stored.same_as(&real));
            assert!(!changed);
        }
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

    /// A question is embedded once, until the model is set again: a vector of one
    /// model is never compared with those of another.
    #[test]
    fn setting_the_model_embeds_the_question_again() {
        let s = setup();
        let fake = Fake::new("{}");
        let e = start(&s, Some(model()), fake.clone(), false);
        wait(&e, "vectors", |s| s.phase == Phase::Ready && s.vectors == 3);
        let embeds = fake.embeds.load(Ordering::SeqCst);
        ask(&e, 1, "간식");
        ask(&e, 2, "간식");
        assert_eq!(fake.embeds.load(Ordering::SeqCst), embeds + 1);
        e.set_model(Some(model()));
        ask(&e, 3, "간식");
        assert_eq!(fake.embeds.load(Ordering::SeqCst), embeds + 2);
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

    const READS_NEWEST: &str =
        r#"{"date":"none","n":0,"month":0,"year":0,"kind":"none","sort":"newest","exclude":[]}"#;
    const READS_OLDEST: &str =
        r#"{"date":"none","n":0,"month":0,"year":0,"kind":"none","sort":"oldest","exclude":[]}"#;

    /// Waits until `ready`.
    fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
        let until = Instant::now() + Duration::from_secs(30);
        while !ready() {
            assert!(Instant::now() < until, "waiting for {what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn the_rules_answer_first_and_the_model_adds_to_it() {
        let s = setup();
        let fake = Fake::new(READS_NEWEST);
        let e = start(&s, Some(model()), fake.clone(), true);
        wait(&e, "vectors", |s| s.phase == Phase::Ready && s.vectors == 3);
        let embeds = fake.embeds.load(Ordering::SeqCst);
        e.search(1, "고양이 무거운 거", 1);
        let all = answers(&e, 1, "first");
        let (first, last) = (&all[0], &all[all.len() - 1]);
        assert!(first.reading && !first.by_model.any(), "{first:?}");
        assert_eq!(first.intent.sort, None);
        assert_eq!(names(first), vec!["pets.txt"]);
        assert!(!last.reading);
        assert_eq!(last.intent.sort, Some(SortKey::Newest));
        assert_eq!(
            last.by_model,
            Filled {
                sort: true,
                ..Filled::default()
            }
        );
        assert_eq!(names(last), vec!["pets.txt"]);
        // The question was embedded once for both answers.
        assert_eq!(fake.embeds.load(Ordering::SeqCst), embeds + 1);
        // An answer that adds nothing ends the reading with the rules' results.
        drop(e);
        let fake = Fake::new("{}");
        let e = start(&s, None, fake.clone(), true);
        wait(&e, "read", |s| s.phase == Phase::Ready && s.files == 3);
        let a = ask(&e, 2, "고양이 무거운 거");
        assert_eq!(fake.reads.load(Ordering::SeqCst), 1);
        assert!(!a.reading && !a.by_model.any());
        assert_eq!(names(&a), vec!["pets.txt"]);
    }

    /// Another tab's search does not drop the model answer of the read in
    /// flight. The same tab's later search does.
    #[test]
    fn another_tabs_search_does_not_drop_the_model_answer() {
        let s = setup();
        let fake = Fake::new(READS_NEWEST);
        let e = start(&s, Some(model()), fake.clone(), true);
        wait(&e, "vectors", |s| s.phase == Phase::Ready && s.vectors == 3);
        let hold = fake.hold_next_read();
        // The model adds an order to question 1.
        e.search(1, "고양이 무거운 거", 1);
        hold.entered();
        // While the model reads question 1, question 2 comes from another tab.
        // Its rules' answer does not wait for that read, and it does not cancel
        // question 1.
        e.search(2, "예산", 2);
        let mut got = Vec::new();
        wait_until("question 2", || {
            if let Some(a) = e.take_answer() {
                got.push(a);
            }
            got.iter().any(|a: &Answer| a.id == 2)
        });
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1, "still reading 1");
        assert_eq!(
            fake.embeds_during_read.load(Ordering::SeqCst),
            0,
            "question 2 was not embedded during the read"
        );
        hold.release();
        assert_eq!(fake.reads.load(Ordering::SeqCst), 1);
        wait_until("question 1 to end", || {
            if let Some(a) = e.take_answer() {
                got.push(a);
            }
            got.iter().any(|a| a.id == 1 && !a.reading)
        });
        let ones: Vec<(bool, bool, Option<SortKey>)> = got
            .iter()
            .filter(|a| a.id == 1)
            .map(|a| (a.reading, a.by_model.any(), a.intent.sort))
            .collect();
        assert_eq!(
            ones,
            [(true, false, None), (false, true, Some(SortKey::Newest))]
        );
        let second = got.iter().find(|a| a.id == 2).unwrap();
        assert!(!second.reading && second.intent.sort.is_none());
        // "예산" is a different question, so it is not the cached vector. Its
        // embed waits until question 1's read has finished.
        wait_until("question 2's vector", || {
            if let Some(a) = e.take_answer() {
                got.push(a);
            }
            got.iter().any(|a| a.id == 2 && a.meaning == Meaning::Used)
        });
        assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);
        assert!(e.take_answer().is_none());
        // The same tab's later search drops question 1's successor, not tab 2.
        let hold = fake.hold_next_read();
        e.search(3, "고양이 무거운 거", 1);
        hold.entered();
        e.search(4, "회의 무거운 거", 1);
        hold.release();
        wait_until("question 4 to end", || {
            if let Some(a) = e.take_answer() {
                got.push(a);
            }
            got.iter().any(|a| a.id == 4 && !a.reading)
                && got.iter().any(|a| a.id == 3 && !a.reading)
        });
        let third: Vec<(bool, bool)> = got
            .iter()
            .filter(|a| a.id == 3)
            .map(|a| (a.reading, a.by_model.any()))
            .collect();
        assert_eq!(third, [(true, false), (false, false)]);
        let fourth = got.iter().rfind(|a| a.id == 4).unwrap();
        assert!(!fourth.reading && fourth.by_model.sort);
        let second_still = got.iter().rfind(|a| a.id == 2).unwrap();
        assert_eq!(second_still.meaning, Meaning::Used);
        assert!(!second_still.by_model.any());
    }

    /// A slow question read runs off the worker: a file is read while the model is
    /// still answering, and the model's order is applied when the question is still
    /// the latest one.
    #[test]
    fn a_question_read_does_not_stop_the_worker_reading_files() {
        let s = setup();
        let (mut w, rx) = worker(&s.root, s.data.clone());
        let fake = Fake::new(READS_NEWEST);
        w.models = fake.clone();
        w.settings.read_questions = true;
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.rescan(&mut ix, &mut todo);
        while w.step(&mut ix, &mut todo) {}
        assert_eq!(ix.file_count(), 3);
        let hold = fake.hold_next_read();
        set_latest(&w, 1, 1);
        w.handle(
            Cmd::Search {
                id: 1,
                tab: 1,
                question: "고양이 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert!(w.reading_question.is_some(), "asked off the worker");
        hold.entered();
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        std::fs::write(s.root.join("fresh.txt"), "새 문서 본문").unwrap();
        w.handle(
            Cmd::Changed(vec![s.root.join("fresh.txt")]),
            &mut ix,
            &mut todo,
        );
        assert!(
            w.step(&mut ix, &mut todo),
            "a file is read while the model is asked"
        );
        assert!(ix.entry("fresh.txt").is_some());
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        assert_eq!(fake.reads.load(Ordering::SeqCst), 1);
        hold.release();
        let cmd = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the model's answer");
        w.handle(cmd, &mut ix, &mut todo);
        assert!(w.reading_question.is_none());
        let answers: Vec<Answer> = w.shared.lock().unwrap().answers.drain(..).collect();
        assert!(answers
            .iter()
            .any(|a| a.id == 1 && a.reading && !a.by_model.sort));
        let last = answers.iter().rfind(|a| a.id == 1 && !a.reading).unwrap();
        assert_eq!(last.intent.sort, Some(SortKey::Newest));
        assert!(last.by_model.sort);
    }

    /// File vectors wait while a question is being read. The one local server would
    /// otherwise drop the reader to embed. Text is still read, and embedding
    /// resumes after the question's answer is in.
    #[test]
    fn no_file_is_embedded_while_a_question_is_being_read() {
        let s = setup();
        let (mut w, rx) = worker(&s.root, s.data.clone());
        let fake = Fake::new(READS_NEWEST);
        w.models = fake.clone();
        w.settings.model = Some(model());
        w.settings.read_questions = true;
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.handle(Cmd::SetModel(Some(model())), &mut ix, &mut todo);
        w.rescan(&mut ix, &mut todo);
        loop {
            if todo.read.is_empty() && todo.in_child.is_none() {
                break;
            }
            if !w.step(&mut ix, &mut todo) {
                let cmd = rx.recv_timeout(Duration::from_secs(5)).expect("a read");
                w.handle(cmd, &mut ix, &mut todo);
            }
        }
        assert!(!todo.embed.is_empty(), "files are waiting to be embedded");
        assert_eq!(fake.embeds.load(Ordering::SeqCst), 0);
        let hold = fake.hold_next_read();
        set_latest(&w, 1, 1);
        w.handle(
            Cmd::Search {
                id: 1,
                tab: 1,
                question: "고양이 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        hold.entered();
        let during = fake.embeds.load(Ordering::SeqCst);
        assert!(
            during > 0,
            "the question itself was embedded before the read"
        );
        assert!(!w.step(&mut ix, &mut todo), "embedding waits");
        assert_eq!(fake.embeds.load(Ordering::SeqCst), during);
        std::fs::write(s.root.join("fresh.txt"), "새 문서").unwrap();
        w.handle(
            Cmd::Changed(vec![s.root.join("fresh.txt")]),
            &mut ix,
            &mut todo,
        );
        assert!(
            w.step(&mut ix, &mut todo),
            "text is read during the question"
        );
        assert!(ix.entry("fresh.txt").is_some());
        assert_eq!(fake.embeds.load(Ordering::SeqCst), during);
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        hold.release();
        let cmd = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the question");
        w.handle(cmd, &mut ix, &mut todo);
        assert!(w.reading_question.is_none());
        assert!(w.step(&mut ix, &mut todo), "embedding resumes");
        assert!(fake.embeds.load(Ordering::SeqCst) > during);
    }

    /// Files are read and waiting to be embedded; nothing has been embedded yet.
    fn waiting_to_embed(s: &Setup) -> (Worker, Receiver<Cmd>, Arc<Fake>, FolderIndex, Todo) {
        let (mut w, rx) = worker(&s.root, s.data.clone());
        let fake = Fake::new(READS_NEWEST);
        w.models = fake.clone();
        w.settings.model = Some(model());
        w.settings.read_questions = true;
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.handle(Cmd::SetModel(Some(model())), &mut ix, &mut todo);
        w.rescan(&mut ix, &mut todo);
        loop {
            if todo.read.is_empty() && todo.in_child.is_none() {
                break;
            }
            if !w.step(&mut ix, &mut todo) {
                let cmd = rx.recv_timeout(Duration::from_secs(5)).expect("a read");
                w.handle(cmd, &mut ix, &mut todo);
            }
        }
        assert!(!todo.embed.is_empty(), "files are waiting to be embedded");
        assert_eq!(fake.file_embeds.load(Ordering::SeqCst), 0);
        (w, rx, fake, ix, todo)
    }

    /// Records `id` as the latest search of `tab`.
    fn set_latest(w: &Worker, tab: u64, id: u64) {
        w.latest
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(tab, id);
    }

    /// Starts a question read and waits until it is in flight.
    fn ask_held(
        w: &mut Worker,
        ix: &mut FolderIndex,
        todo: &mut Todo,
        fake: &Arc<Fake>,
        id: u64,
    ) -> Gate {
        let hold = fake.hold_next_read();
        set_latest(w, id, id);
        w.handle(
            Cmd::Search {
                id,
                tab: id,
                question: "고양이 무거운 거".into(),
            },
            ix,
            todo,
        );
        hold.entered();
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        hold
    }

    /// Lets the held read finish and handles its answer on the worker.
    fn finish_held(
        w: &mut Worker,
        ix: &mut FolderIndex,
        todo: &mut Todo,
        rx: &Receiver<Cmd>,
        hold: Gate,
    ) {
        hold.release();
        let cmd = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("question read");
        w.handle(cmd, ix, todo);
    }

    /// A question that is already waiting is started as soon as the one in flight
    /// finishes, which used to leave embedding no turn. Every
    /// [`QUESTION_READS_PER_EMBED`] finished reads, one file is embedded in that
    /// gap, and never while a read is in flight.
    #[test]
    fn a_stream_of_questions_still_embeds_between_reads() {
        let s = setup();
        let (mut w, rx, fake, mut ix, mut todo) = waiting_to_embed(&s);
        let mut hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 1);
        let base = fake.file_embeds.load(Ordering::SeqCst);
        for done in 1..=u64::try_from(QUESTION_READS_PER_EMBED * 2).unwrap() {
            let during = fake.file_embeds.load(Ordering::SeqCst);
            assert!(
                !w.step(&mut ix, &mut todo),
                "no embed while a read is in flight"
            );
            assert_eq!(fake.file_embeds.load(Ordering::SeqCst), during);
            assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);
            let next_id = done + 1;
            let done_n = usize::try_from(done).unwrap();
            set_latest(&w, next_id, next_id);
            w.handle(
                Cmd::Search {
                    id: next_id,
                    tab: next_id,
                    question: "고양이 무거운 거".into(),
                },
                &mut ix,
                &mut todo,
            );
            assert_eq!(
                w.queued_questions.iter().map(|q| q.id).collect::<Vec<_>>(),
                vec![next_id]
            );
            let next = fake.hold_next_read();
            finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
            next.entered();
            assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
            assert_eq!(w.reading_question.as_ref().map(|q| q.id), Some(next_id));
            assert_eq!(
                fake.embeds_during_read.load(Ordering::SeqCst),
                0,
                "an embed ran while a read was in flight"
            );
            assert_eq!(
                fake.file_embeds.load(Ordering::SeqCst),
                base + done_n / QUESTION_READS_PER_EMBED
            );
            assert_eq!(
                w.question_reads_since_embed,
                done_n % QUESTION_READS_PER_EMBED
            );
            hold = next;
        }
        let _ = hold;
    }

    /// An embed, and a finished read with nothing left to embed, both start the
    /// count over. A later stream waits a full [`QUESTION_READS_PER_EMBED`] again.
    #[test]
    fn the_question_read_embed_counter_resets() {
        let s = setup();
        let (mut w, rx, fake, mut ix, mut todo) = waiting_to_embed(&s);
        let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 1);
        finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
        let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 2);
        finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
        assert_eq!(w.question_reads_since_embed, 2);
        assert_eq!(fake.file_embeds.load(Ordering::SeqCst), 0);

        assert!(w.step(&mut ix, &mut todo), "an idle embed");
        assert_eq!(fake.file_embeds.load(Ordering::SeqCst), 1);
        assert_eq!(
            w.question_reads_since_embed, 0,
            "an embed starts the count over"
        );

        let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 3);
        finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
        let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 4);
        finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
        assert_eq!(w.question_reads_since_embed, 2);
        assert_eq!(
            fake.file_embeds.load(Ordering::SeqCst),
            1,
            "two reads after a reset do not embed"
        );

        todo.embed.clear();
        let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 5);
        finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
        assert_eq!(
            w.question_reads_since_embed, 0,
            "nothing pending clears the count"
        );
        assert_eq!(fake.file_embeds.load(Ordering::SeqCst), 1);

        todo.embed = ix.pending_embeddings();
        todo.embed.reverse();
        assert!(!todo.embed.is_empty(), "files are waiting again");
        let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 6);
        finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
        let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 7);
        finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
        assert_eq!(fake.file_embeds.load(Ordering::SeqCst), 1);
        assert_eq!(w.question_reads_since_embed, 2);
        let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 8);
        finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
        assert_eq!(fake.file_embeds.load(Ordering::SeqCst), 2);
        assert_eq!(w.question_reads_since_embed, 0);
        assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);
    }

    /// While a question read holds embedding back, the status is not Ready.
    /// Ready is published only once the waiting file has been embedded.
    #[test]
    fn embedding_deferred_for_a_question_is_not_ready() {
        let s = setup();
        let fake = Fake::new(READS_NEWEST);
        let e = start(&s, Some(model()), fake.clone(), true);
        wait(&e, "vectors", |st| {
            st.phase == Phase::Ready && st.vectors == 3
        });
        let file_embeds = fake.file_embeds.load(Ordering::SeqCst);
        let hold = fake.hold_next_read();
        e.search(1, "고양이 무거운 거", 1);
        hold.entered();
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        std::fs::write(s.root.join("fresh.txt"), "새 문서 본문").unwrap();
        e.rescan();
        let st = wait(&e, "deferred", |st| {
            st.phase == Phase::WaitingToEmbed && st.files == 4
        });
        assert_eq!(st.vectors, 3);
        assert_eq!(fake.file_embeds.load(Ordering::SeqCst), file_embeds);
        assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);
        let until = Instant::now() + Duration::from_millis(200);
        while Instant::now() < until {
            assert_ne!(e.status().phase, Phase::Ready);
            assert_eq!(fake.file_embeds.load(Ordering::SeqCst), file_embeds);
            std::thread::sleep(Duration::from_millis(20));
        }
        hold.release();
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            let st = e.status();
            if st.phase == Phase::Ready {
                assert_eq!(st.vectors, 4, "Ready while a file was still waiting");
                assert_eq!(st.files, 4);
                break;
            }
            assert!(Instant::now() < until, "embedding did not finish: {st:?}");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(fake.file_embeds.load(Ordering::SeqCst) > file_embeds);
    }

    /// A different question is not embedded while a read is in flight. The same
    /// question would hit [`Worker::question_vector`] and never call the model,
    /// which hides the swap. Embedding here asks for the embed server. The
    /// supervisor gives the in-flight read `swap_wait` (120s by default);
    /// the read's own limit is [`READER_ANSWER`] (15s). The vector runs in the gap after
    /// the read, before the next read starts.
    #[test]
    fn a_distinct_question_is_not_embedded_during_a_read() {
        let s = setup();
        let (mut w, rx, fake, mut ix, mut todo) = waiting_to_embed(&s);
        let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 1);
        let embeds = fake.embeds.load(Ordering::SeqCst);
        assert!(
            embeds > 0,
            "the first question was embedded before its read"
        );
        assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);

        set_latest(&w, 2, 2);
        w.handle(
            Cmd::Search {
                id: 2,
                tab: 2,
                question: "예산 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert_eq!(
            fake.embeds.load(Ordering::SeqCst),
            embeds,
            "embedding a question during a read would swap the server"
        );
        assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        let early: Vec<Answer> = w.shared.lock().unwrap().answers.iter().cloned().collect();
        assert!(
            early.iter().any(|a| a.id == 2),
            "the rules answer does not wait for the read"
        );
        assert!(
            early
                .iter()
                .any(|a| a.id == 2 && a.meaning == Meaning::Pending),
            "the vector is not ready while the read is in flight"
        );

        let next = fake.hold_next_read();
        finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
        next.entered();
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        assert_eq!(
            fake.embeds.load(Ordering::SeqCst),
            embeds + 1,
            "the question is embedded once the read has finished"
        );
        assert_eq!(
            fake.embeds_during_read.load(Ordering::SeqCst),
            0,
            "that embed ran before the next read"
        );
        assert_eq!(
            w.reading_question.as_ref().map(|q| q.first.meaning.clone()),
            Some(Meaning::Used),
            "a reader result that adds nothing must not put the words-only answer back"
        );
        let _ = next;
    }

    /// Two tabs share one engine. Each tab keeps its own latest search. While a
    /// read is in flight, tab 1 searches B and tab 2 searches C. The tab is
    /// carried on the search, and it is not the search id. Both get a vector
    /// after the read, and both stay waiting on the reader: tab 2's search does
    /// not suppress tab 1. A cache hit for a third tab must not drop either of
    /// them. Clearing every deferred tab except the one just answered is the
    /// overwrite this guards against. On main both vectors were embedded during
    /// the read, so B ended [`Meaning::Used`].
    #[test]
    fn two_tabs_searching_one_folder_each_get_a_question_vector() {
        let s = setup();
        let (mut w, rx, fake, mut ix, mut todo) = waiting_to_embed(&s);
        let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 1);
        let embeds = fake.embeds.load(Ordering::SeqCst);

        // Tab 1's new search replaces the read in flight. Tab 2 keeps its own.
        set_latest(&w, 1, 2);
        w.handle(
            Cmd::Search {
                id: 2,
                tab: 1,
                question: "예산 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        set_latest(&w, 2, 3);
        w.handle(
            Cmd::Search {
                id: 3,
                tab: 2,
                question: "회의 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        set_latest(&w, 9, 4);
        // Same text as the read already in flight: a cache hit, no embed.
        // A third tab, so the hit is not either search above.
        w.handle(
            Cmd::Search {
                id: 4,
                tab: 9,
                question: "고양이 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert_eq!(fake.embeds.load(Ordering::SeqCst), embeds);
        assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        let ids: Vec<u64> = w.deferred_embeds.iter().map(|d| d.id).collect();
        assert_eq!(ids, vec![2, 3], "a cache hit must not drop the other tab");
        let early: Vec<Answer> = w.shared.lock().unwrap().answers.iter().cloned().collect();
        assert!(early
            .iter()
            .any(|a| a.id == 2 && a.meaning == Meaning::Pending));
        assert!(early
            .iter()
            .any(|a| a.id == 3 && a.meaning == Meaning::Pending));

        let next = fake.hold_next_read();
        finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
        next.entered();
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        assert_eq!(fake.embeds.load(Ordering::SeqCst), embeds + 2);
        assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);
        let answers: Vec<Answer> = w.shared.lock().unwrap().answers.iter().cloned().collect();
        let last = |id: u64| answers.iter().rfind(|a| a.id == id).unwrap();
        assert_eq!(last(2).meaning, Meaning::Used);
        assert!(last(2).reading, "tab 1's latest search is still read");
        assert_eq!(last(3).meaning, Meaning::Used);
        assert!(last(3).reading, "tab 2's search is still read");
        let _ = next;
    }

    /// The same tab searches twice while a read is in flight. The tab shows
    /// the later search, so only that question is embedded once the read has
    /// finished, and before the next read starts. Embedding the earlier one
    /// would spend that gap on a result the tab has already dropped.
    #[test]
    fn the_same_tab_embeds_only_its_last_search_during_a_read() {
        let s = setup();
        let (mut w, rx, fake, mut ix, mut todo) = waiting_to_embed(&s);
        let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 1);
        let embeds = fake.embeds.load(Ordering::SeqCst);
        let question_embeds = || {
            fake.texts
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, question)| *question)
                .map(|(text, _)| text.clone())
                .collect::<Vec<_>>()
        };
        let questions_before = question_embeds();

        // Both are tab 8, and the later one is already that tab's latest search.
        set_latest(&w, 8, 3);
        w.handle(
            Cmd::Search {
                id: 2,
                tab: 8,
                question: "예산 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        w.handle(
            Cmd::Search {
                id: 3,
                tab: 8,
                question: "회의 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert_eq!(fake.embeds.load(Ordering::SeqCst), embeds);
        assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);

        let next = fake.hold_next_read();
        finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
        next.entered();
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        assert_eq!(
            fake.embeds.load(Ordering::SeqCst),
            embeds + 1,
            "the search this tab replaced was embedded too"
        );
        assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);
        let after = question_embeds();
        let added = &after[questions_before.len()..];
        assert_eq!(added.len(), 1, "{added:?}");
        assert!(
            added[0].contains("회의"),
            "the last search is the one embedded: {added:?}"
        );
        assert!(
            added.iter().all(|t| !t.contains("예산")),
            "the earlier search was embedded: {added:?}"
        );
        let answers: Vec<Answer> = w.shared.lock().unwrap().answers.iter().cloned().collect();
        assert!(
            answers
                .iter()
                .filter(|a| a.id == 2)
                .all(|a| a.meaning != Meaning::Used),
            "the replaced search was given a vector"
        );
        let last = answers.iter().rfind(|a| a.id == 3).unwrap();
        assert_eq!(last.meaning, Meaning::Used);
        assert!(last.reading, "the last search is the one read next");
        let _ = next;
    }

    /// [`Worker::remember_deferred`] keeps one vector per tab, the newest.
    /// Removing that replacement pushes every search id, so the search this
    /// tab already replaced is still in [`Worker::deferred_embeds`], and this
    /// fails. The other tab's search stays: one slot for the folder would
    /// drop it, and this fails that too.
    #[test]
    fn the_same_tab_does_not_keep_a_deferred_search_it_replaced() {
        let s = setup();
        let (mut w, rx, fake, mut ix, mut todo) = waiting_to_embed(&s);
        let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 1);
        let embeds = fake.embeds.load(Ordering::SeqCst);

        // Tab 10's later search is already that tab's latest. Tab 11 keeps its own.
        set_latest(&w, 10, 3);
        w.handle(
            Cmd::Search {
                id: 2,
                tab: 10,
                question: "예산 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        w.handle(
            Cmd::Search {
                id: 3,
                tab: 10,
                question: "회의 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        set_latest(&w, 11, 4);
        w.handle(
            Cmd::Search {
                id: 4,
                tab: 11,
                question: "반려묘 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert_eq!(fake.embeds.load(Ordering::SeqCst), embeds);
        let kept: Vec<(u64, u64)> = w.deferred_embeds.iter().map(|d| (d.tab, d.id)).collect();
        assert_eq!(
            kept,
            vec![(10, 3), (11, 4)],
            "removing the per-tab replacement keeps the search this tab replaced"
        );

        let next = fake.hold_next_read();
        finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
        next.entered();
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        assert_eq!(
            fake.embeds.load(Ordering::SeqCst),
            embeds + 2,
            "a search the tab replaced was embedded"
        );
        assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);
        let answers: Vec<Answer> = w.shared.lock().unwrap().answers.iter().cloned().collect();
        let last = |id: u64| answers.iter().rfind(|a| a.id == id).unwrap();
        assert!(
            answers
                .iter()
                .filter(|a| a.id == 2)
                .all(|a| a.meaning != Meaning::Used),
            "the replaced search was given a vector"
        );
        assert_eq!(last(3).meaning, Meaning::Used);
        assert!(last(3).reading, "tab 10's latest search is still read");
        assert_eq!(last(4).meaning, Meaning::Used);
        assert!(last(4).reading, "tab 11's search is still read");
        let _ = next;
    }

    /// Flush order is the order of the searches still waiting. Tab 22 searches
    /// between two budget searches, then searches again: an in-place replace
    /// leaves tab 22 between the two budgets, the one-slot question-vector
    /// cache misses the second, and that text is embedded again. Moving tab
    /// 22 to the back embeds the budget once. The deferred list before the
    /// flush, the `Used` answers, and the embedded texts are that order.
    #[test]
    fn deferred_embeds_flush_in_the_order_of_the_searches() {
        let s = setup();
        let (mut w, rx, fake, mut ix, mut todo) = waiting_to_embed(&s);
        let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 1);
        let embeds = fake.embeds.load(Ordering::SeqCst);
        let question_embeds = || {
            fake.texts
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, question)| *question)
                .map(|(text, _)| text.clone())
                .collect::<Vec<_>>()
        };
        let questions_before = question_embeds();

        // Each tab's own latest is already stored. Tabs are not the search ids.
        // Tab 22's later search replaces the one that would sit between the
        // two budget searches.
        set_latest(&w, 20, 2);
        set_latest(&w, 22, 5);
        set_latest(&w, 21, 4);
        w.handle(
            Cmd::Search {
                id: 2,
                tab: 20,
                question: "예산 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        w.handle(
            Cmd::Search {
                id: 3,
                tab: 22,
                question: "회의 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        w.handle(
            Cmd::Search {
                id: 4,
                tab: 21,
                question: "예산 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        w.handle(
            Cmd::Search {
                id: 5,
                tab: 22,
                question: "반려묘 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert_eq!(fake.embeds.load(Ordering::SeqCst), embeds);
        assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);
        let kept: Vec<(u64, u64)> = w.deferred_embeds.iter().map(|d| (d.tab, d.id)).collect();
        assert_eq!(
            kept,
            vec![(20, 2), (21, 4), (22, 5)],
            "an in-place replace flushes tab 22 between the two budget searches"
        );

        let next = fake.hold_next_read();
        finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
        next.entered();
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        assert_eq!(
            fake.embeds.load(Ordering::SeqCst),
            embeds + 2,
            "the second budget search missed the question-vector cache"
        );
        assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);
        let added = &question_embeds()[questions_before.len()..];
        assert_eq!(added.len(), 2, "{added:?}");
        assert!(
            added[0].contains("예산") && added[1].contains("반려묘"),
            "flush order is budget, then the search that moved to the back: {added:?}"
        );
        assert!(
            added.iter().all(|t| !t.contains("회의")),
            "the search tab 22 replaced was embedded: {added:?}"
        );
        let answers: Vec<Answer> = w.shared.lock().unwrap().answers.iter().cloned().collect();
        let flushed: Vec<u64> = answers
            .iter()
            .filter(|a| a.meaning == Meaning::Used && matches!(a.id, 2 | 4 | 5))
            .map(|a| a.id)
            .collect();
        assert_eq!(flushed, vec![2, 4, 5], "flush order is search order");
        assert!(
            answers
                .iter()
                .filter(|a| a.id == 3)
                .all(|a| a.meaning != Meaning::Used),
            "the search tab 22 replaced was given a vector"
        );
        let _ = next;
    }

    /// A search answered from the cache, or failed without a vector, does not
    /// go through [`Worker::remember_deferred`]. The older vector that tab
    /// left waiting is dropped. The other tab's vector stays, and it is the
    /// only one embedded after the read. Leaving the older one embeds it for
    /// a result the tab has replaced. Clearing every deferred tab on the
    /// cache hit or the failure drops the other tab, and this fails that too.
    #[test]
    fn a_cache_hit_or_failure_drops_that_tabs_older_deferred_search() {
        let s = setup();
        let (mut w, rx, fake, mut ix, mut todo) = waiting_to_embed(&s);
        let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 1);
        let embeds = fake.embeds.load(Ordering::SeqCst);
        let question_embeds = || {
            fake.texts
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, question)| *question)
                .map(|(text, _)| text.clone())
                .collect::<Vec<_>>()
        };
        let questions_before = question_embeds();
        let kept = |w: &Worker| -> Vec<(u64, u64)> {
            w.deferred_embeds.iter().map(|d| (d.tab, d.id)).collect()
        };

        // The read in flight already embedded "고양이", so that text is a hit.
        // Tab 30's later search is already its latest. Tab 31 keeps its own.
        set_latest(&w, 30, 4);
        set_latest(&w, 31, 3);
        w.handle(
            Cmd::Search {
                id: 2,
                tab: 30,
                question: "예산 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        w.handle(
            Cmd::Search {
                id: 3,
                tab: 31,
                question: "회의 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        w.handle(
            Cmd::Search {
                id: 4,
                tab: 30,
                question: "고양이 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert_eq!(fake.embeds.load(Ordering::SeqCst), embeds);
        assert_eq!(
            kept(&w),
            vec![(31, 3)],
            "a cache hit left tab 30's older search to be embedded"
        );
        let early: Vec<Answer> = w.shared.lock().unwrap().answers.iter().cloned().collect();
        assert!(
            early
                .iter()
                .any(|a| a.id == 4 && a.meaning == Meaning::Used),
            "the repeated question was not answered from the cache"
        );

        // A failure answers without deferring too. Tab 31 must still be there.
        // Tab 32's later search is already its latest.
        set_latest(&w, 32, 6);
        w.handle(
            Cmd::Search {
                id: 5,
                tab: 32,
                question: "반려묘 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert_eq!(kept(&w), vec![(31, 3), (32, 5)]);
        w.model_moved = true;
        w.handle(
            Cmd::Search {
                id: 6,
                tab: 32,
                question: "예산 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert_eq!(fake.embeds.load(Ordering::SeqCst), embeds);
        assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);
        assert_eq!(
            kept(&w),
            vec![(31, 3)],
            "a failure left tab 32's older search to be embedded"
        );
        let mid: Vec<Answer> = w.shared.lock().unwrap().answers.iter().cloned().collect();
        assert!(
            mid.iter()
                .any(|a| a.id == 6 && a.meaning == Meaning::Failed(MODEL_CHANGING.into())),
            "the search while the model is changing was deferred instead of failing"
        );

        let next = fake.hold_next_read();
        finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
        next.entered();
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        assert_eq!(
            fake.embeds.load(Ordering::SeqCst),
            embeds + 1,
            "a search the tab already replaced was embedded"
        );
        assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);
        let added = &question_embeds()[questions_before.len()..];
        assert_eq!(added.len(), 1, "{added:?}");
        assert!(
            added[0].contains("회의"),
            "the other tab's search is the one embedded: {added:?}"
        );
        let answers: Vec<Answer> = w.shared.lock().unwrap().answers.iter().cloned().collect();
        let last = |id: u64| answers.iter().rfind(|a| a.id == id).unwrap();
        assert_eq!(last(3).meaning, Meaning::Used);
        assert!(last(3).reading, "tab 31's search is still read");
        for id in [2, 5] {
            assert!(
                answers
                    .iter()
                    .filter(|a| a.id == id)
                    .all(|a| a.meaning != Meaning::Used),
                "search {id} was given a vector after its tab replaced it"
            );
        }
        let _ = next;
    }

    /// A search with nothing left to embed ([`Meaning::Off`]) does not go
    /// through [`Worker::remember_deferred`]. The older vector that tab left
    /// waiting is dropped. The other tab's vector stays, and it is the only
    /// one embedded after the read. Leaving the older one embeds it for a
    /// result the tab has replaced. Clearing every deferred tab drops the
    /// other tab, and this fails that too.
    #[test]
    fn a_search_with_nothing_to_embed_drops_that_tabs_older_deferred_search() {
        let s = setup();
        let (mut w, rx, fake, mut ix, mut todo) = waiting_to_embed(&s);
        let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 1);
        let embeds = fake.embeds.load(Ordering::SeqCst);
        let question_embeds = || {
            fake.texts
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, question)| *question)
                .map(|(text, _)| text.clone())
                .collect::<Vec<_>>()
        };
        let questions_before = question_embeds();
        let kept = |w: &Worker| -> Vec<(u64, u64)> {
            w.deferred_embeds.iter().map(|d| (d.tab, d.id)).collect()
        };

        // The filter is already tab 40's latest, so that tab's older search is
        // not read. Tab 41 keeps its own.
        set_latest(&w, 40, 4);
        set_latest(&w, 41, 3);
        w.handle(
            Cmd::Search {
                id: 2,
                tab: 40,
                question: "예산 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        w.handle(
            Cmd::Search {
                id: 3,
                tab: 41,
                question: "회의 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert_eq!(kept(&w), vec![(40, 2), (41, 3)]);
        // "오늘 수정한 파일" is a date filter. Nothing is left to embed.
        w.handle(
            Cmd::Search {
                id: 4,
                tab: 40,
                question: "오늘 수정한 파일".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert_eq!(fake.embeds.load(Ordering::SeqCst), embeds);
        assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        assert_eq!(
            w.queued_questions.iter().map(|q| q.id).collect::<Vec<_>>(),
            vec![3],
            "tab 41's search was dropped with tab 40's filter"
        );
        assert_eq!(
            kept(&w),
            vec![(41, 3)],
            "a search with nothing to embed left tab 40's older search to be embedded"
        );
        let early: Vec<Answer> = w.shared.lock().unwrap().answers.iter().cloned().collect();
        assert!(
            early.iter().any(|a| {
                a.id == 4 && a.meaning == Meaning::Off && a.intent.semantic_text.trim().is_empty()
            }),
            "the filter was not answered with meaning off"
        );

        let next = fake.hold_next_read();
        finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
        next.entered();
        assert_eq!(w.reading_question.as_ref().map(|q| q.id), Some(3));
        assert_eq!(
            fake.embeds.load(Ordering::SeqCst),
            embeds + 1,
            "a search the tab already replaced was embedded"
        );
        assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);
        let added = &question_embeds()[questions_before.len()..];
        assert_eq!(added.len(), 1, "{added:?}");
        assert!(
            added[0].contains("회의"),
            "the other tab's search is the one embedded: {added:?}"
        );
        assert!(
            added.iter().all(|t| !t.contains("예산")),
            "the search tab 40 replaced was embedded: {added:?}"
        );
        let answers: Vec<Answer> = w.shared.lock().unwrap().answers.iter().cloned().collect();
        let last = |id: u64| answers.iter().rfind(|a| a.id == id).unwrap();
        assert_eq!(last(3).meaning, Meaning::Used);
        assert!(last(3).reading, "tab 41's search is still read");
        let _ = next;
        assert_eq!(last(4).meaning, Meaning::Off);
        assert!(
            answers
                .iter()
                .filter(|a| a.id == 2)
                .all(|a| a.meaning != Meaning::Used),
            "the search tab 40 replaced was given a vector"
        );
    }

    /// [`Worker::complete_question`] delivers the model's answer when that read
    /// is still the latest for its tab, and the question vector is embedded on
    /// that delivery. Another tab's search deferred during the read stays in
    /// the list: it is not embedded as this answer, and it is not dropped.
    /// Both vectors are embedded in the gap before the next read. One latest
    /// id for the folder used to skip this delivery whenever any newer search
    /// existed.
    ///
    /// The embed before each of these reads fails, so the vector is not cached.
    /// A cache hit would skip the delivery this is about. The model's order on
    /// each tab's latest read is what shows which branch ran.
    #[test]
    fn the_latest_read_answers_with_nothing_deferred() {
        let s = setup();
        let (mut w, rx, fake, mut ix, mut todo) = waiting_to_embed(&s);
        let question_embeds = || {
            fake.texts
                .lock()
                .unwrap()
                .iter()
                .filter(|(_, question)| *question)
                .map(|(text, _)| text.clone())
                .collect::<Vec<_>>()
        };

        // Still the latest read, and nothing was deferred. The first embed
        // failed, so the answer embeds the vector itself.
        fake.fail.store(true, Ordering::SeqCst);
        let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 1);
        fake.fail.store(false, Ordering::SeqCst);
        let embeds = fake.embeds.load(Ordering::SeqCst);
        let embedded_before = question_embeds();
        assert_eq!(embedded_before.len(), 1, "{embedded_before:?}");
        assert!(embedded_before[0].contains("고양이"), "{embedded_before:?}");
        assert!(
            w.deferred_embeds.is_empty(),
            "a search was deferred during the latest read"
        );
        assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        let early: Vec<Answer> = w.shared.lock().unwrap().answers.iter().cloned().collect();
        assert!(
            early.iter().any(|a| {
                a.id == 1 && a.reading && a.meaning == Meaning::Failed("model down".into())
            }),
            "the vector was cached, so the answer would not embed it"
        );

        finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
        assert!(w.reading_question.is_none() && w.queued_questions.is_empty());
        assert!(w.deferred_embeds.is_empty());
        assert_eq!(
            fake.embeds.load(Ordering::SeqCst),
            embeds + 1,
            "the latest read's answer did not embed its vector"
        );
        assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);
        let added = &question_embeds()[embedded_before.len()..];
        assert_eq!(added.len(), 1, "{added:?}");
        assert!(
            added[0].contains("고양이"),
            "the answer embedded some other question: {added:?}"
        );
        let answers: Vec<Answer> = w.shared.lock().unwrap().answers.iter().cloned().collect();
        let last = answers.iter().rfind(|a| a.id == 1).unwrap();
        assert!(!last.reading);
        assert_eq!(last.meaning, Meaning::Used);
        assert_eq!(last.intent.sort, Some(SortKey::Newest));
        assert_eq!(
            last.by_model,
            Filled {
                sort: true,
                ..Filled::default()
            }
        );

        // Another tab defers a search while this read is in flight. This read
        // is still the latest for its tab, so its answer embeds its own
        // vector. The other tab's vector stays deferred until that gap, and
        // is not dropped.
        fake.fail.store(true, Ordering::SeqCst);
        let hold = fake.hold_next_read();
        set_latest(&w, 2, 2);
        w.handle(
            Cmd::Search {
                id: 2,
                tab: 2,
                question: "회의 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        fake.fail.store(false, Ordering::SeqCst);
        hold.entered();
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        let embeds = fake.embeds.load(Ordering::SeqCst);
        let embedded_before = question_embeds();
        set_latest(&w, 3, 3);
        w.handle(
            Cmd::Search {
                id: 3,
                tab: 3,
                question: "예산 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert_eq!(fake.embeds.load(Ordering::SeqCst), embeds);
        assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        let kept: Vec<u64> = w.deferred_embeds.iter().map(|d| d.id).collect();
        assert_eq!(kept, vec![3]);
        let mid: Vec<Answer> = w.shared.lock().unwrap().answers.iter().cloned().collect();
        assert!(
            mid.iter().any(|a| {
                a.id == 2 && a.reading && a.meaning == Meaning::Failed("model down".into())
            }),
            "the older read embedded during the read"
        );
        assert!(
            mid.iter()
                .any(|a| a.id == 3 && a.meaning == Meaning::Pending),
            "the newer search was not left waiting on the read"
        );

        let next = fake.hold_next_read();
        finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
        next.entered();
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        assert_eq!(
            fake.embeds.load(Ordering::SeqCst),
            embeds + 2,
            "one tab's vector was dropped or embedded in place of the other's"
        );
        assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);
        let added = &question_embeds()[embedded_before.len()..];
        assert_eq!(added.len(), 2, "{added:?}");
        assert!(
            added[0].contains("회의") && added[1].contains("예산"),
            "the older read's answer embedded the other tab's question: {added:?}"
        );
        let answers: Vec<Answer> = w.shared.lock().unwrap().answers.iter().cloned().collect();
        let last = |id: u64| answers.iter().rfind(|a| a.id == id).unwrap();
        let older = last(2);
        assert!(!older.reading);
        assert_eq!(older.meaning, Meaning::Used);
        assert_eq!(older.intent.sort, Some(SortKey::Newest));
        assert!(
            older.by_model.sort,
            "the other tab's search suppressed this tab's model answer"
        );
        assert_eq!(last(3).meaning, Meaning::Used);
        assert!(last(3).reading, "the other tab's search is still read");
        let _ = next;
    }

    /// [`Cmd::SearchFor`] is keyed by the tab that asked. Passing the search
    /// id instead leaves the earlier search of this tab in the list beside an
    /// entry keyed by the new id, and this fails. During a read: [`Cmd::Search`],
    /// then [`Cmd::SearchFor`], same tab. The tab is not either search id.
    #[test]
    fn search_for_keeps_the_tab_not_the_search_id() {
        let s = setup();
        let (mut w, rx, fake, mut ix, mut todo) = waiting_to_embed(&s);
        let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 1);
        let embeds = fake.embeds.load(Ordering::SeqCst);
        let tab = 10;

        set_latest(&w, tab, 3);
        w.handle(
            Cmd::Search {
                id: 2,
                tab,
                question: "예산 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        w.handle(
            Cmd::SearchFor {
                id: 3,
                tab,
                question: "회의 무거운 거".into(),
                intent: parse("회의 무거운 거", today()),
                by_model: Filled::default(),
            },
            &mut ix,
            &mut todo,
        );
        assert_eq!(fake.embeds.load(Ordering::SeqCst), embeds);
        assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        let kept: Vec<(u64, u64)> = w.deferred_embeds.iter().map(|d| (d.tab, d.id)).collect();
        assert_eq!(kept, vec![(tab, 3)]);
        let early: Vec<Answer> = w.shared.lock().unwrap().answers.iter().cloned().collect();
        assert!(
            early
                .iter()
                .any(|a| a.id == 3 && a.meaning == Meaning::Pending),
            "the chip search was not left waiting on the read"
        );

        finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
        assert!(w.reading_question.is_none() && w.queued_questions.is_empty());
        assert_eq!(
            fake.embeds.load(Ordering::SeqCst),
            embeds + 1,
            "the search this tab replaced was embedded"
        );
        assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);
        let answers: Vec<Answer> = w.shared.lock().unwrap().answers.iter().cloned().collect();
        assert!(
            answers
                .iter()
                .filter(|a| a.id == 2)
                .all(|a| a.meaning != Meaning::Used),
            "the search replaced by the chip edit was given a vector"
        );
        let last = answers.iter().rfind(|a| a.id == 3).unwrap();
        assert_eq!(last.meaning, Meaning::Used);
        assert!(!last.reading, "a chip search is not a question read");
    }

    /// The model file is replaced during the deferred question embed. That embed
    /// reports the model is changing, and the index follows the new file. Without
    /// [`Worker::follow_model_file`] the key stays the one from before the embed.
    #[test]
    fn a_deferred_embed_follows_a_model_file_changed_during_it() {
        let s = setup();
        let file = s._tmp.path().join("own.gguf");
        std::fs::write(&file, b"model one").unwrap();
        let m = own_model(&file);
        let (mut w, rx) = worker(&s.root, s.data.clone());
        let fake = Fake::new(READS_NEWEST);
        w.models = fake.clone();
        w.settings.read_questions = true;
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.handle(Cmd::SetModel(Some(m)), &mut ix, &mut todo);
        w.rescan(&mut ix, &mut todo);
        loop {
            if todo.read.is_empty() && todo.in_child.is_none() {
                break;
            }
            if !w.step(&mut ix, &mut todo) {
                let cmd = rx.recv_timeout(Duration::from_secs(5)).expect("a read");
                w.handle(cmd, &mut ix, &mut todo);
            }
        }
        let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 1);
        set_latest(&w, 2, 2);
        w.handle(
            Cmd::Search {
                id: 2,
                tab: 2,
                question: "예산 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert!(w.deferred_embeds.iter().any(|d| d.id == 2));
        let old_key = ix.model_key().unwrap().to_string();
        let path = file.clone();
        *fake.on_model_change.lock().unwrap() = Some(Box::new(move || {
            std::fs::write(&path, b"model replaced during the question embed").unwrap();
        }));
        *fake.changing.lock().unwrap() = 1;
        w.shared.lock().unwrap().answers.clear();
        let next = fake.hold_next_read();
        finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
        next.entered();
        let answers: Vec<Answer> = w.shared.lock().unwrap().answers.iter().cloned().collect();
        assert!(
            answers
                .iter()
                .any(|a| { a.id == 2 && a.meaning == Meaning::Failed(MODEL_CHANGING.into()) }),
            "{answers:?}"
        );
        assert_ne!(
            ix.model_key().unwrap(),
            old_key,
            "the embed's model change retargets the index"
        );
        assert!(!w.model_moved);
        assert_eq!(fake.embeds_during_read.load(Ordering::SeqCst), 0);
        let _ = next;
    }

    /// [`embedding_deferred`] is a read and a backlog. A backlog alone (here, a
    /// backoff, so nothing is embedded) stays Ready: `||` would call that
    /// WaitingToEmbed. A backoff during a read is still WaitingToEmbed:
    /// [`files_waiting_to_embed`] is false then, and Ready would be wrong.
    #[test]
    fn waiting_to_embed_follows_the_backlog_not_the_backoff() {
        let s = setup();
        let (mut w, rx, fake, mut ix, mut todo) = waiting_to_embed(&s);
        assert!(w.embed_backlog(&ix, &todo));
        todo.embed_after = Some(Instant::now() + EMBED_BACKOFF);
        assert!(
            !w.files_waiting_to_embed(&ix, &todo),
            "the backoff is what this test is about"
        );
        w.publish_idle(&ix, &todo);
        assert_eq!(
            w.shared.lock().unwrap().status.phase,
            Phase::Ready,
            "no read: a backlog is not WaitingToEmbed"
        );

        let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 1);
        todo.embed_after = Some(Instant::now() + EMBED_BACKOFF);
        assert!(!w.files_waiting_to_embed(&ix, &todo));
        assert!(w.embed_backlog(&ix, &todo));
        w.publish_idle(&ix, &todo);
        assert_eq!(
            w.shared.lock().unwrap().status.phase,
            Phase::WaitingToEmbed,
            "a backoff during a read is not Ready"
        );
        hold.release();
        let _ = rx.recv_timeout(Duration::from_secs(5));
    }

    /// A finished read during a backoff does not count toward the next file
    /// embed, and does not embed. Dropping the backoff check in
    /// [`Worker::yield_one_embed`] would embed on this read. The count is left
    /// so the next read after the backoff still reaches one embed.
    #[test]
    fn a_backoff_does_not_spend_a_question_read_on_an_embed() {
        let s = setup();
        let (mut w, rx, fake, mut ix, mut todo) = waiting_to_embed(&s);
        for id in 1..=2 {
            let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, id);
            finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
        }
        assert_eq!(w.question_reads_since_embed, 2);
        assert_eq!(fake.file_embeds.load(Ordering::SeqCst), 0);

        todo.embed_after = Some(Instant::now() + EMBED_BACKOFF);
        let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 3);
        finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
        assert_eq!(
            fake.file_embeds.load(Ordering::SeqCst),
            0,
            "a backoff is not a free server"
        );
        assert_eq!(
            w.question_reads_since_embed, 2,
            "the read during the backoff does not count"
        );

        todo.embed_after = None;
        let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 4);
        finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
        assert_eq!(fake.file_embeds.load(Ordering::SeqCst), 1);
        assert_eq!(w.question_reads_since_embed, 0);
    }

    /// Picking a model queues every file. Ready here would show for a moment
    /// while those files were still waiting.
    #[test]
    fn setting_a_model_does_not_publish_ready_while_files_remain() {
        let s = setup();
        let (mut w, rx) = worker(&s.root, s.data.clone());
        w.models = Fake::new("");
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.rescan(&mut ix, &mut todo);
        drain(&mut w, &mut ix, &mut todo, &rx);
        assert!(ix.file_count() >= 1);
        w.handle(Cmd::SetModel(Some(model())), &mut ix, &mut todo);
        assert!(!todo.embed.is_empty(), "files are waiting to be embedded");
        assert_eq!(
            w.shared.lock().unwrap().status.phase,
            Phase::Embedding {
                done: 0,
                total: todo.embed_total,
            }
        );
        drop(ix);

        // The same publish during a read must stay WaitingToEmbed. `||` for
        // the backlog check would publish Embedding { done: 0 } here, because
        // the files are still queued while the reader holds the server.
        let file = s._tmp.path().join("during-read.gguf");
        std::fs::write(&file, b"model one").unwrap();
        let m = own_model(&file);
        let (mut w, rx) = worker(&s.root, s.data.clone());
        let fake = Fake::new(READS_NEWEST);
        w.models = fake.clone();
        w.settings.read_questions = true;
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.handle(Cmd::SetModel(Some(m)), &mut ix, &mut todo);
        w.rescan(&mut ix, &mut todo);
        loop {
            if todo.read.is_empty() && todo.in_child.is_none() {
                break;
            }
            if !w.step(&mut ix, &mut todo) {
                let cmd = rx.recv_timeout(Duration::from_secs(5)).expect("a read");
                w.handle(cmd, &mut ix, &mut todo);
            }
        }
        assert!(!todo.embed.is_empty());
        let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 1);
        std::fs::write(&file, b"model two, replaced during the read").unwrap();
        assert!(w.refresh_model_key(&mut ix, &mut todo));
        assert_eq!(
            w.shared.lock().unwrap().status.phase,
            Phase::WaitingToEmbed,
            "a key change during a read is not Embedding and not Ready"
        );
        hold.release();
        let _ = rx.recv_timeout(Duration::from_secs(5));
    }

    /// The embed between reads checks the model file first. A vector stored
    /// before that check would sit under the key the file no longer has.
    #[test]
    fn an_embed_between_reads_does_not_use_a_replaced_model_key() {
        let s = setup();
        let file = s._tmp.path().join("own.gguf");
        std::fs::write(&file, b"model one").unwrap();
        let m = own_model(&file);
        let (mut w, rx) = worker(&s.root, s.data.clone());
        let fake = Fake::new("");
        w.models = fake.clone();
        w.settings.read_questions = true;
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        w.handle(Cmd::SetModel(Some(m)), &mut ix, &mut todo);
        w.rescan(&mut ix, &mut todo);
        loop {
            if todo.read.is_empty() && todo.in_child.is_none() {
                break;
            }
            if !w.step(&mut ix, &mut todo) {
                let cmd = rx.recv_timeout(Duration::from_secs(5)).expect("a read");
                w.handle(cmd, &mut ix, &mut todo);
            }
        }
        assert!(!todo.embed.is_empty());
        assert_eq!(fake.file_embeds.load(Ordering::SeqCst), 0);
        let old_key = ix.model_key().unwrap().to_string();
        std::fs::write(&file, b"model two, replaced").unwrap();
        w.question_reads_since_embed = QUESTION_READS_PER_EMBED - 1;
        w.yield_one_embed(&mut ix, &mut todo);
        assert_eq!(
            fake.file_embeds.load(Ordering::SeqCst),
            0,
            "no vector was stored for the replaced file"
        );
        assert_ne!(ix.model_key().unwrap(), old_key);
        assert_eq!(
            w.question_reads_since_embed,
            QUESTION_READS_PER_EMBED - 1,
            "the replaced key is not counted as an embed"
        );
    }

    /// A question left waiting is ended as soon as the same tab searches again,
    /// while the read in flight is still going, and it is not asked afterwards.
    /// Another tab's search leaves that question waiting.
    #[test]
    fn a_stale_queued_question_gets_unread_right_away_and_reads_does_not_increase() {
        let s = setup();
        let (mut w, rx) = worker(&s.root, s.data.clone());
        let fake = Fake::new(READS_NEWEST);
        w.models = fake.clone();
        w.settings.read_questions = true;
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        let hold = fake.hold_next_read();
        set_latest(&w, 1, 1);
        w.handle(
            Cmd::Search {
                id: 1,
                tab: 1,
                question: "고양이 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        hold.entered();
        set_latest(&w, 2, 2);
        w.handle(
            Cmd::Search {
                id: 2,
                tab: 2,
                question: "예산 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert_eq!(
            w.queued_questions.iter().map(|q| q.id).collect::<Vec<_>>(),
            vec![2]
        );
        // Another tab, and not a model read. Tab 2's question stays.
        set_latest(&w, 9, 9);
        w.handle(
            Cmd::Search {
                id: 9,
                tab: 9,
                question: "예산".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert_eq!(
            w.queued_questions.iter().map(|q| q.id).collect::<Vec<_>>(),
            vec![2],
            "another tab ended the waiting question"
        );
        set_latest(&w, 2, 3);
        w.handle(
            Cmd::Search {
                id: 3,
                tab: 2,
                question: "예산".into(),
            },
            &mut ix,
            &mut todo,
        );
        let early: Vec<Answer> = w.shared.lock().unwrap().answers.drain(..).collect();
        let closed = |id: u64, answers: &[Answer]| {
            answers.iter().filter(|a| a.id == id && !a.reading).count()
        };
        assert_eq!(closed(2, &early), 1, "question 2 ended with the same tab");
        assert!(early
            .iter()
            .filter(|a| a.id == 2)
            .all(|a| !a.by_model.any()));
        assert_eq!(fake.reads.load(Ordering::SeqCst), 1);
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        assert!(w.queued_questions.is_empty());
        // The same tab moves on again before this command is handled: the
        // waiting question is ended from the in-flight result, not by starting
        // another read. The read in flight is another tab and is still applied.
        set_latest(&w, 4, 4);
        w.handle(
            Cmd::Search {
                id: 4,
                tab: 4,
                question: "회의 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert_eq!(
            w.queued_questions.iter().map(|q| q.id).collect::<Vec<_>>(),
            vec![4]
        );
        set_latest(&w, 4, 5);
        hold.release();
        let cmd = rx.recv_timeout(Duration::from_secs(5)).expect("question 1");
        w.handle(cmd, &mut ix, &mut todo);
        assert!(w.reading_question.is_none() && w.queued_questions.is_empty());
        assert_eq!(
            fake.reads.load(Ordering::SeqCst),
            1,
            "the stale question was not read"
        );
        let late: Vec<Answer> = w.shared.lock().unwrap().answers.drain(..).collect();
        assert_eq!(closed(4, &late), 1);
        assert!(late.iter().filter(|a| a.id == 4).all(|a| !a.by_model.any()));
        let first = late.iter().rfind(|a| a.id == 1).unwrap();
        assert!(!first.reading);
        assert_eq!(first.intent.sort, Some(SortKey::Newest));
        assert!(
            first.by_model.sort,
            "the in-flight tab lost its model answer"
        );
    }

    /// A chip edit ([`Cmd::SearchFor`]) ends a waiting question of the same tab
    /// at once, while the read in flight is still going. That question is not
    /// asked afterwards. A chip edit on another tab leaves it waiting.
    #[test]
    fn a_chip_search_ends_a_stale_queued_question_right_away() {
        let s = setup();
        let (mut w, rx) = worker(&s.root, s.data.clone());
        let fake = Fake::new(READS_NEWEST);
        w.models = fake.clone();
        w.settings.read_questions = true;
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        let hold = fake.hold_next_read();
        set_latest(&w, 1, 1);
        w.handle(
            Cmd::Search {
                id: 1,
                tab: 1,
                question: "고양이 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        hold.entered();
        set_latest(&w, 2, 2);
        w.handle(
            Cmd::Search {
                id: 2,
                tab: 2,
                question: "예산 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert_eq!(
            w.queued_questions.iter().map(|q| q.id).collect::<Vec<_>>(),
            vec![2]
        );
        set_latest(&w, 9, 9);
        w.handle(
            Cmd::SearchFor {
                id: 9,
                tab: 9,
                question: "예산".into(),
                intent: parse("예산", today()),
                by_model: Filled::default(),
            },
            &mut ix,
            &mut todo,
        );
        assert_eq!(
            w.queued_questions.iter().map(|q| q.id).collect::<Vec<_>>(),
            vec![2],
            "a chip edit on another tab ended the waiting question"
        );
        set_latest(&w, 2, 3);
        w.handle(
            Cmd::SearchFor {
                id: 3,
                tab: 2,
                question: "예산".into(),
                intent: parse("예산", today()),
                by_model: Filled::default(),
            },
            &mut ix,
            &mut todo,
        );
        let early: Vec<Answer> = w.shared.lock().unwrap().answers.drain(..).collect();
        let closed = |id: u64, answers: &[Answer]| {
            answers.iter().filter(|a| a.id == id && !a.reading).count()
        };
        assert_eq!(
            closed(2, &early),
            1,
            "question 2 ended with the chip search"
        );
        assert!(early
            .iter()
            .filter(|a| a.id == 2)
            .all(|a| !a.by_model.any()));
        assert!(early.iter().any(|a| a.id == 3 && !a.reading));
        assert!(w.queued_questions.is_empty());
        assert_eq!(fake.reads.load(Ordering::SeqCst), 1);
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        hold.release();
        let cmd = rx.recv_timeout(Duration::from_secs(5)).expect("question 1");
        w.handle(cmd, &mut ix, &mut todo);
        assert!(w.reading_question.is_none() && w.queued_questions.is_empty());
        assert_eq!(
            fake.reads.load(Ordering::SeqCst),
            1,
            "the stale question was not read"
        );
        let late: Vec<Answer> = w.shared.lock().unwrap().answers.drain(..).collect();
        assert_eq!(closed(2, &late), 0, "question 2 was already ended");
        let first = late.iter().rfind(|a| a.id == 1).unwrap();
        assert_eq!(first.intent.sort, Some(SortKey::Newest));
        assert!(
            first.by_model.sort,
            "the in-flight tab lost its model answer"
        );
    }

    /// Tabs waiting on one read are asked in the order they arrived: 1, then 2,
    /// then 3. The last arrival is not served first.
    #[test]
    fn queued_tabs_are_read_in_arrival_order() {
        let s = setup();
        let (mut w, rx) = worker(&s.root, s.data.clone());
        let fake = Fake::new(READS_NEWEST);
        w.models = fake.clone();
        w.settings.read_questions = true;
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        let hold = fake.hold_next_read();
        set_latest(&w, 9, 9);
        w.handle(
            Cmd::Search {
                id: 9,
                tab: 9,
                question: "고양이 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        hold.entered();
        for (id, question) in [
            (1, "고양이 무거운 거"),
            (2, "예산 무거운 거"),
            (3, "회의 무거운 거"),
        ] {
            set_latest(&w, id, id);
            w.handle(
                Cmd::Search {
                    id,
                    tab: id,
                    question: question.into(),
                },
                &mut ix,
                &mut todo,
            );
        }
        assert_eq!(
            w.queued_questions.iter().map(|q| q.tab).collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        hold.release();
        let mut order = Vec::new();
        loop {
            let cmd = rx
                .recv_timeout(Duration::from_secs(5))
                .expect("question read");
            w.handle(cmd, &mut ix, &mut todo);
            match w.reading_question.as_ref().map(|q| q.tab) {
                Some(tab) => order.push(tab),
                None => break,
            }
        }
        assert_eq!(order, vec![1, 2, 3]);
        assert_eq!(fake.reads.load(Ordering::SeqCst), 4);
    }

    /// The tab's latest id is already a newer search when this command is
    /// handled. The older search ends with the rules, and the read count does
    /// not increase.
    #[test]
    fn a_search_handled_after_a_newer_id_is_not_read() {
        let s = setup();
        let (mut w, _rx) = worker(&s.root, s.data.clone());
        let fake = Fake::new(READS_NEWEST);
        w.models = fake.clone();
        w.settings.read_questions = true;
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        let hold = fake.hold_next_read();
        set_latest(&w, 1, 2);
        w.handle(
            Cmd::Search {
                id: 1,
                tab: 1,
                question: "고양이 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        // The reader increments the count before it reports that it started.
        // A check that was removed lets this command start that thread.
        let started = hold.entered.recv_timeout(Duration::from_millis(500));
        assert_eq!(
            fake.reads.load(Ordering::SeqCst),
            0,
            "the older id increased the read count"
        );
        assert!(started.is_err(), "the older id was read");
        assert!(w.reading_question.is_none());
        assert!(w.queued_questions.is_empty());
        let got: Vec<(u64, bool)> = w
            .shared
            .lock()
            .unwrap()
            .answers
            .iter()
            .map(|a| (a.id, a.reading))
            .collect();
        assert_eq!(got, vec![(1, true), (1, false)]);
    }

    /// Closing a tab ends the question it already left waiting, before the
    /// read in flight finishes, and the model is not asked. Another tab's
    /// waiting question is still read afterwards.
    #[test]
    fn a_closed_tabs_queued_question_is_unread_and_not_read() {
        let s = setup();
        let (mut w, rx) = worker(&s.root, s.data.clone());
        let fake = Fake::new(READS_NEWEST);
        w.models = fake.clone();
        w.settings.read_questions = true;
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        let hold = fake.hold_next_read();
        set_latest(&w, 1, 1);
        w.handle(
            Cmd::Search {
                id: 1,
                tab: 1,
                question: "고양이 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        hold.entered();
        for (id, question) in [(2, "예산 무거운 거"), (3, "회의 무거운 거")] {
            set_latest(&w, id, id);
            w.handle(
                Cmd::Search {
                    id,
                    tab: id,
                    question: question.into(),
                },
                &mut ix,
                &mut todo,
            );
        }
        assert_eq!(
            w.queued_questions.iter().map(|q| q.tab).collect::<Vec<_>>(),
            vec![2, 3]
        );
        // [`Engine::forget_tab`] clears the latest id, then the worker ends
        // what that tab had already queued.
        w.latest.lock().unwrap().remove(&2);
        w.handle(Cmd::ForgetTab(2), &mut ix, &mut todo);
        assert_eq!(w.latest.lock().unwrap().get(&2).copied(), None);
        assert_eq!(w.latest.lock().unwrap().get(&3).copied(), Some(3));
        assert_eq!(
            w.queued_questions.iter().map(|q| q.tab).collect::<Vec<_>>(),
            vec![3],
            "the closed tab is still waiting to be read"
        );
        let early: Vec<Answer> = w.shared.lock().unwrap().answers.iter().cloned().collect();
        assert_eq!(
            early.iter().filter(|a| a.id == 2 && !a.reading).count(),
            1,
            "the closed tab was not ended while the other read is in flight"
        );
        assert!(early
            .iter()
            .filter(|a| a.id == 2)
            .all(|a| !a.by_model.any()));
        assert_eq!(fake.reads.load(Ordering::SeqCst), 1);
        hold.release();
        let cmd = rx.recv_timeout(Duration::from_secs(5)).expect("tab 1");
        w.handle(cmd, &mut ix, &mut todo);
        assert_eq!(w.reading_question.as_ref().map(|q| q.tab), Some(3));
        let cmd = rx.recv_timeout(Duration::from_secs(5)).expect("tab 3");
        w.handle(cmd, &mut ix, &mut todo);
        assert!(w.reading_question.is_none());
        assert!(w.queued_questions.is_empty());
        assert_eq!(
            fake.reads.load(Ordering::SeqCst),
            2,
            "the closed tab was read"
        );
        let late: Vec<Answer> = w.shared.lock().unwrap().answers.iter().cloned().collect();
        let third = late.iter().rfind(|a| a.id == 3 && !a.reading).unwrap();
        assert!(third.by_model.sort, "the other queued tab was not read");
        assert!(late.iter().filter(|a| a.id == 2).all(|a| !a.by_model.any()));
    }

    /// A read already in flight when the tab closes is not applied: the latest
    /// id was cleared, so the model's answer is dropped.
    #[test]
    fn a_closed_tabs_in_flight_read_is_not_applied() {
        let s = setup();
        let fake = Fake::new(READS_NEWEST);
        let e = start(&s, None, fake.clone(), true);
        wait(&e, "read", |st| st.phase == Phase::Ready && st.files == 3);
        let hold = fake.hold_next_read();
        e.search(1, "고양이 무거운 거", 1);
        hold.entered();
        assert_eq!(e.latest.lock().unwrap().get(&1).copied(), Some(1));
        e.forget_tab(1);
        assert_eq!(e.latest.lock().unwrap().get(&1).copied(), None);
        hold.release();
        let last = answers(&e, 1, "closed in flight").pop().unwrap();
        assert!(!last.reading && !last.by_model.any());
        assert_eq!(fake.reads.load(Ordering::SeqCst), 1);
    }

    /// Forgetting a tab stops the question read it has in flight. The model is
    /// not held until the test lets the call finish, the model's text is not
    /// applied, and another tab's waiting question is still read afterwards.
    #[test]
    fn forgetting_a_tab_stops_its_in_flight_question_read() {
        let s = setup();
        let fake = Fake::new(READS_NEWEST);
        *fake.oldest_word.lock().unwrap() = Some("회의".into());
        let e = start(&s, None, fake.clone(), true);
        wait(&e, "read", |st| st.phase == Phase::Ready && st.files == 3);
        let hold = fake.hold_next_read();
        e.search(1, "고양이 무거운 거", 1);
        hold.entered();
        e.search(2, "회의 무거운 거", 2);
        let mut got = Vec::new();
        wait_until("question 2 to be accepted", || {
            if let Some(a) = e.take_answer() {
                got.push(a);
            }
            got.iter().any(|a| a.id == 2 && a.reading)
        });
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        assert_eq!(fake.reads.load(Ordering::SeqCst), 1);
        let started = Instant::now();
        e.forget_tab(1);
        let until = started + Duration::from_secs(2);
        let mut stopped = false;
        while Instant::now() < until {
            if let Some(a) = e.take_answer() {
                got.push(a);
            }
            if got.iter().any(|a| a.id == 1 && !a.reading) {
                stopped = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            stopped,
            "the question read was still running after the tab was forgotten ({:?})",
            started.elapsed()
        );
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "stopping the read took {:?}",
            started.elapsed()
        );
        assert!(
            got.iter()
                .filter(|a| a.id == 1 && !a.reading)
                .all(|a| !a.by_model.any()),
            "the stopped read was applied"
        );
        // `hold` is still alive, so the read did not end because the gate closed.
        wait_until("the other tab to finish", || {
            if let Some(a) = e.take_answer() {
                got.push(a);
            }
            got.iter().any(|a| a.id == 2 && !a.reading)
        });
        drop(hold);
        assert_eq!(
            fake.reads.load(Ordering::SeqCst),
            2,
            "the other tab was not read"
        );
        let second = got.iter().rfind(|a| a.id == 2 && !a.reading).unwrap();
        assert_eq!(second.intent.sort, Some(SortKey::Oldest));
        assert!(second.by_model.sort, "the other tab lost its model answer");
        assert!(
            got.iter().filter(|a| a.id == 1).all(|a| !a.by_model.any()),
            "a late model answer was applied to the forgotten tab"
        );
    }

    /// [`Engine::search`] then [`Engine::forget_tab`], not a `Cmd::ForgetTab`
    /// handed to the worker. The closed tab's question was waiting on another
    /// read. A `reading` false reply arrives while that read is still held, and
    /// the read count does not increase.
    #[test]
    fn forgetting_a_queued_tab_replies_unread_and_is_not_read() {
        let s = setup();
        let fake = Fake::new(READS_NEWEST);
        let e = start(&s, None, fake.clone(), true);
        wait(&e, "read", |st| st.phase == Phase::Ready && st.files == 3);
        let hold = fake.hold_next_read();
        e.search(1, "고양이 무거운 거", 1);
        hold.entered();
        assert_eq!(fake.reads.load(Ordering::SeqCst), 1);
        e.search(2, "예산 무거운 거", 2);
        let mut got = Vec::new();
        wait_until("question 2 to be accepted", || {
            if let Some(a) = e.take_answer() {
                got.push(a);
            }
            got.iter().any(|a| a.id == 2 && a.reading)
        });
        assert_eq!(fake.reads.load(Ordering::SeqCst), 1);
        assert_eq!(e.latest_id(2), Some(2));
        e.forget_tab(2);
        assert_eq!(e.latest_id(2), None, "the closed tab is still the latest");
        let until = Instant::now() + Duration::from_secs(5);
        let mut ended = false;
        while Instant::now() < until {
            if let Some(a) = e.take_answer() {
                got.push(a);
            }
            if got.iter().any(|a| a.id == 2 && !a.reading) {
                ended = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            ended,
            "no reading=false reply while the other read is in flight"
        );
        assert!(got.iter().filter(|a| a.id == 2).all(|a| !a.by_model.any()));
        assert_eq!(
            fake.reads.load(Ordering::SeqCst),
            1,
            "forgetting the tab read its question"
        );
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        hold.release();
        wait_until("the open tab to finish", || {
            if let Some(a) = e.take_answer() {
                got.push(a);
            }
            got.iter().any(|a| a.id == 1 && !a.reading)
        });
        assert_eq!(
            fake.reads.load(Ordering::SeqCst),
            1,
            "the closed tab was read after the other one finished"
        );
    }

    /// Closing a tab drops the question vector it deferred while a read was in
    /// flight. Without that, the flush after the read embeds the closed tab and
    /// a later reply for its id is [`Meaning::Used`], after the unread one.
    #[test]
    fn a_closed_tabs_deferred_vector_is_not_used_after_unread() {
        let s = setup();
        let (mut w, rx, fake, mut ix, mut todo) = waiting_to_embed(&s);
        let hold = ask_held(&mut w, &mut ix, &mut todo, &fake, 1);
        set_latest(&w, 2, 2);
        w.handle(
            Cmd::Search {
                id: 2,
                tab: 2,
                question: "예산 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        set_latest(&w, 3, 3);
        w.handle(
            Cmd::Search {
                id: 3,
                tab: 3,
                question: "회의 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert!(w.deferred_embeds.iter().any(|d| d.id == 2));
        assert!(w.queued_questions.iter().any(|q| q.tab == 2));
        // [`Engine::forget_tab`] clears the latest id, then the worker runs.
        w.latest.lock().unwrap().remove(&2);
        w.handle(Cmd::ForgetTab(2), &mut ix, &mut todo);
        assert!(
            w.deferred_embeds.iter().all(|d| d.tab != 2),
            "the closed tab's vector is still deferred"
        );
        assert!(
            w.deferred_embeds.iter().any(|d| d.tab == 3),
            "the open tab's vector was dropped too"
        );
        let early: Vec<Answer> = w.shared.lock().unwrap().answers.iter().cloned().collect();
        assert!(
            early
                .iter()
                .any(|a| a.id == 2 && !a.reading && a.meaning != Meaning::Used),
            "the closed tab was not ended unread"
        );
        let next = fake.hold_next_read();
        finish_held(&mut w, &mut ix, &mut todo, &rx, hold);
        next.entered();
        let answers: Vec<Answer> = w.shared.lock().unwrap().answers.iter().cloned().collect();
        assert!(
            answers
                .iter()
                .filter(|a| a.id == 2)
                .all(|a| a.meaning != Meaning::Used),
            "a closed tab's id was Used after unread"
        );
        assert_eq!(
            answers.iter().rfind(|a| a.id == 3).map(|a| &a.meaning),
            Some(&Meaning::Used),
            "the open tab's deferred vector was not embedded"
        );
        let _ = next;
    }

    /// A panic in the reader still ends the search, so the spinner does not stay.
    #[test]
    fn a_panicking_question_read_still_ends() {
        let s = setup();
        let fake = Fake::new(READS_NEWEST);
        fake.panic_read.store(true, Ordering::SeqCst);
        let e = start(&s, None, fake.clone(), true);
        wait(&e, "read", |s| s.phase == Phase::Ready && s.files == 3);
        let all = {
            e.search(1, "고양이 무거운 거", 1);
            answers(&e, 1, "panic")
        };
        assert_eq!(all.len(), 2);
        assert!(all[0].reading && !all[1].reading);
        assert!(!all[1].by_model.any());
        assert_eq!(fake.reads.load(Ordering::SeqCst), 0);
    }

    /// The question that arrives during a read is asked once that read finishes, and
    /// not at the same time. Its own answer is the one applied.
    #[test]
    fn the_next_question_is_read_after_the_one_in_flight() {
        let s = setup();
        let fake = Fake::new(READS_NEWEST);
        *fake.oldest_word.lock().unwrap() = Some("회의".into());
        let e = start(&s, None, fake.clone(), true);
        wait(&e, "read", |s| s.phase == Phase::Ready && s.files == 3);
        let hold = fake.hold_next_read();
        e.search(1, "고양이 무거운 거", 1);
        hold.entered();
        e.search(2, "회의 무거운 거", 2);
        hold.release();
        let mut got = Vec::new();
        wait_until("both questions to end", || {
            if let Some(a) = e.take_answer() {
                got.push(a);
            }
            got.iter().any(|a| a.id == 1 && !a.reading)
                && got.iter().any(|a| a.id == 2 && !a.reading)
        });
        assert_eq!(fake.reads.load(Ordering::SeqCst), 2);
        assert_eq!(fake.max_in_flight.load(Ordering::SeqCst), 1);
        let first = got.iter().filter(|a| a.id == 1).collect::<Vec<_>>();
        assert_eq!(first.len(), 2);
        assert!(first[0].reading && !first[0].by_model.any());
        assert_eq!(first[1].intent.sort, Some(SortKey::Newest));
        assert!(first[1].by_model.sort);
        assert!(!first[1].reading);
        let second = got.iter().filter(|a| a.id == 2).collect::<Vec<_>>();
        assert_eq!(second.len(), 2);
        assert!(second[0].reading && second[0].intent.sort.is_none());
        assert_eq!(second[1].intent.sort, Some(SortKey::Oldest));
        assert!(second[1].by_model.sort);
    }

    /// Two questions waiting on one read from the same tab: only the later one
    /// is asked, and the earlier waiting one is ended with the rules. A question
    /// waiting on another tab is still asked.
    #[test]
    fn only_the_latest_waiting_question_of_a_tab_is_read() {
        let s = setup();
        let fake = Fake::new(READS_NEWEST);
        *fake.oldest_word.lock().unwrap() = Some("회의".into());
        let e = start(&s, None, fake.clone(), true);
        wait(&e, "read", |s| s.phase == Phase::Ready && s.files == 3);
        let hold = fake.hold_next_read();
        e.search(1, "고양이 무거운 거", 1);
        hold.entered();
        e.search(2, "예산 무거운 거", 1);
        let mut got = Vec::new();
        // Question 2 is accepted (queued) before question 3 replaces it. Both of
        // its answers would already be here if it had lost to question 3 first.
        wait_until("question 2 to be accepted", || {
            if let Some(a) = e.take_answer() {
                got.push(a);
            }
            got.iter().any(|a| a.id == 2 && a.reading)
        });
        assert!(
            got.iter().all(|a| a.id != 2 || a.reading),
            "question 2 ended before it was waiting"
        );
        assert_eq!(fake.reads.load(Ordering::SeqCst), 1);
        e.search(4, "반려묘 무거운 거", 2);
        wait_until("question 4 to be accepted", || {
            if let Some(a) = e.take_answer() {
                got.push(a);
            }
            got.iter().any(|a| a.id == 4 && a.reading)
        });
        assert!(
            got.iter().all(|a| a.id != 2 || a.reading),
            "the other tab ended question 2"
        );
        e.search(3, "회의 무거운 거", 1);
        // Question 2 is ended before question 1's read finishes, and is not asked.
        wait_until("question 2 to end", || {
            if let Some(a) = e.take_answer() {
                got.push(a);
            }
            got.iter().any(|a| a.id == 2 && !a.reading)
        });
        assert_eq!(fake.reads.load(Ordering::SeqCst), 1, "2 was not asked");
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        assert!(
            got.iter().all(|a| a.id != 4 || a.reading),
            "replacing tab 1 ended tab 2"
        );
        hold.release();
        wait_until("questions 3 and 4 to end", || {
            if let Some(a) = e.take_answer() {
                got.push(a);
            }
            got.iter().any(|a| a.id == 3 && !a.reading)
                && got.iter().any(|a| a.id == 4 && !a.reading)
        });
        assert_eq!(fake.reads.load(Ordering::SeqCst), 3);
        assert_eq!(fake.max_in_flight.load(Ordering::SeqCst), 1);
        let closed = |id| {
            got.iter()
                .filter(|a| a.id == id)
                .map(|a| (a.reading, a.by_model.any(), a.intent.sort))
                .collect::<Vec<_>>()
        };
        assert_eq!(closed(1), [(true, false, None), (false, false, None)]);
        assert_eq!(closed(2), [(true, false, None), (false, false, None)]);
        assert_eq!(
            closed(3),
            [(true, false, None), (false, true, Some(SortKey::Oldest))]
        );
        assert_eq!(
            closed(4),
            [(true, false, None), (false, true, Some(SortKey::Newest))]
        );
    }

    /// Two tabs, one engine, two searches. The first id is still read after the
    /// second is issued. Replacing the first tab's id skips that model answer
    /// and leaves the other tab's result in place.
    #[test]
    fn two_tabs_one_engine_the_first_search_is_still_read() {
        let s = setup();
        let fake = Fake::new(READS_NEWEST);
        *fake.oldest_word.lock().unwrap() = Some("회의".into());
        let e = start(&s, None, fake.clone(), true);
        wait(&e, "read", |s| s.phase == Phase::Ready && s.files == 3);
        let hold = fake.hold_next_read();
        e.search(1, "고양이 무거운 거", 1);
        hold.entered();
        e.search(2, "회의 무거운 거", 2);
        let mut got = Vec::new();
        wait_until("question 2 to be accepted", || {
            if let Some(a) = e.take_answer() {
                got.push(a);
            }
            got.iter().any(|a| a.id == 2 && a.reading)
        });
        assert_eq!(
            fake.reads.load(Ordering::SeqCst),
            1,
            "the first id was not read"
        );
        assert_eq!(fake.in_flight.load(Ordering::SeqCst), 1);
        assert!(
            got.iter().any(|a| a.id == 1 && a.reading),
            "the first tab's spinner was cleared by the second tab"
        );
        // The first tab searches again. That id is skipped. Tab 2 is not.
        e.search(3, "예산 무거운 거", 1);
        wait_until("question 3 to be accepted", || {
            if let Some(a) = e.take_answer() {
                got.push(a);
            }
            got.iter().any(|a| a.id == 3 && a.reading)
        });
        assert!(
            got.iter().all(|a| a.id != 2 || a.reading),
            "tab 1's newer search ended tab 2"
        );
        hold.release();
        wait_until("questions 2 and 3 to end", || {
            if let Some(a) = e.take_answer() {
                got.push(a);
            }
            got.iter().any(|a| a.id == 1 && !a.reading)
                && got.iter().any(|a| a.id == 2 && !a.reading)
                && got.iter().any(|a| a.id == 3 && !a.reading)
        });
        assert_eq!(fake.reads.load(Ordering::SeqCst), 3);
        assert_eq!(fake.max_in_flight.load(Ordering::SeqCst), 1);
        let closed = |id| {
            got.iter()
                .filter(|a| a.id == id)
                .map(|a| (a.reading, a.by_model.any(), a.intent.sort))
                .collect::<Vec<_>>()
        };
        assert_eq!(closed(1), [(true, false, None), (false, false, None)]);
        assert_eq!(
            closed(2),
            [(true, false, None), (false, true, Some(SortKey::Oldest))]
        );
        assert_eq!(
            closed(3),
            [(true, false, None), (false, true, Some(SortKey::Newest))]
        );
        assert_eq!(
            got.iter().filter(|a| a.id == 2).count(),
            2,
            "tab 1's newer result overwrote tab 2"
        );
    }

    /// A result that names some other question does not end the one being read,
    /// and does not use that result as its answer.
    #[test]
    fn a_result_for_another_question_is_ignored() {
        let s = setup();
        let (mut w, rx) = worker(&s.root, s.data.clone());
        let fake = Fake::new(READS_NEWEST);
        w.models = fake.clone();
        w.settings.read_questions = true;
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        set_latest(&w, 1, 1);
        w.handle(
            Cmd::Search {
                id: 1,
                tab: 1,
                question: "고양이 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        w.handle(
            Cmd::QuestionRead {
                id: 99,
                result: Ok(READS_OLDEST.into()),
            },
            &mut ix,
            &mut todo,
        );
        assert_eq!(w.reading_question.as_ref().map(|q| q.id), Some(1));
        let early: Vec<Answer> = w.shared.lock().unwrap().answers.iter().cloned().collect();
        assert!(early.iter().all(|a| a.reading), "{early:?}");
        let cmd = rx.recv_timeout(Duration::from_secs(5)).expect("question 1");
        w.handle(cmd, &mut ix, &mut todo);
        assert!(w.reading_question.is_none());
        let answers: Vec<Answer> = w.shared.lock().unwrap().answers.drain(..).collect();
        let last = answers.iter().rfind(|a| !a.reading).unwrap();
        assert_eq!(last.id, 1);
        assert_eq!(last.intent.sort, Some(SortKey::Newest));
    }

    /// No reader thread: the search still ends, and the model is not asked. A
    /// question waiting behind one that did start is ended the same way when its
    /// own thread cannot start.
    #[test]
    fn a_question_read_that_cannot_start_a_thread_ends() {
        let s = setup();
        let (mut w, rx) = worker(&s.root, s.data.clone());
        let fake = Fake::new(READS_NEWEST);
        let hold = fake.hold_next_read();
        w.models = fake.clone();
        w.settings.read_questions = true;
        w.fail_question_thread = true;
        let mut ix = w.open().unwrap();
        let mut todo = Todo::default();
        set_latest(&w, 1, 1);
        w.handle(
            Cmd::Search {
                id: 1,
                tab: 1,
                question: "고양이 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert!(w.reading_question.is_none());
        let answers: Vec<Answer> = w.shared.lock().unwrap().answers.drain(..).collect();
        assert_eq!(answers.len(), 2);
        assert!(answers[0].reading && !answers[0].by_model.any());
        assert!(!answers[1].reading && !answers[1].by_model.any());
        assert_eq!(fake.reads.load(Ordering::SeqCst), 0);

        // One read is in flight. The next question waits, then cannot start.
        w.fail_question_thread = false;
        set_latest(&w, 2, 2);
        w.handle(
            Cmd::Search {
                id: 2,
                tab: 2,
                question: "예산 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert!(w.reading_question.is_some());
        w.fail_question_thread = true;
        set_latest(&w, 3, 3);
        w.handle(
            Cmd::Search {
                id: 3,
                tab: 3,
                question: "회의 무거운 거".into(),
            },
            &mut ix,
            &mut todo,
        );
        assert!(w.queued_questions.iter().any(|q| q.id == 3));
        hold.release();
        let cmd = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("question 2's read");
        w.handle(cmd, &mut ix, &mut todo);
        assert!(w.reading_question.is_none() && w.queued_questions.is_empty());
        assert_eq!(
            fake.reads.load(Ordering::SeqCst),
            1,
            "question 3 was not asked"
        );
        let answers: Vec<Answer> = w.shared.lock().unwrap().answers.drain(..).collect();
        let closed = |id| answers.iter().filter(|a| a.id == id && !a.reading).count();
        assert_eq!(closed(2), 1);
        assert_eq!(closed(3), 1);
        assert!(answers
            .iter()
            .filter(|a| a.id == 3)
            .all(|a| !a.by_model.any()));
    }

    /// Two tabs on one folder share the engine: answers wait in order until taken,
    /// and a search a newer one overtook before the model read it still ends.
    #[test]
    fn answers_to_two_quick_searches_all_arrive() {
        let s = setup();
        let fake = Fake::new(READS_NEWEST);
        let e = start(&s, Some(model()), fake.clone(), true);
        wait(&e, "vectors", |s| s.phase == Phase::Ready && s.vectors == 3);
        // Question 1's vector is held. Question 2 is another tab, so question 1
        // is still read once the vector is in.
        let hold = fake.hold_next_embed();
        e.search(1, "고양이 최근에 바뀐 순", 1);
        hold.entered();
        e.search(2, "예산", 2);
        hold.release();
        let mut got = Vec::new();
        wait_until("both searches to finish", || {
            if let Some(a) = e.take_answer() {
                got.push(a);
            }
            got.iter().any(|a| a.id == 1 && !a.reading)
                && got.iter().any(|a| a.id == 2 && a.meaning == Meaning::Used)
        });
        let pairs: Vec<(u64, bool)> = got.iter().map(|a| (a.id, a.reading)).collect();
        assert_eq!(pairs, [(1, true), (2, false), (1, false), (2, false)]);
        assert_eq!(fake.reads.load(Ordering::SeqCst), 1);
        let first = got.iter().rfind(|a| a.id == 1).unwrap();
        assert!(!first.reading);
        assert_eq!(first.intent.sort, Some(SortKey::Newest));
        let second = got.iter().rfind(|a| a.id == 2).unwrap();
        assert_eq!(second.meaning, Meaning::Used);
        assert!(!second.reading);
    }

    #[test]
    fn an_edited_reading_is_searched_as_it_is() {
        let s = setup();
        let fake = Fake::new(READS_NEWEST);
        let e = start(&s, Some(model()), fake.clone(), true);
        wait(&e, "vectors", |s| s.phase == Phase::Ready && s.vectors == 3);
        let a = ask(&e, 1, ".txt 예산");
        assert!(a.hits.is_empty(), "{:?}", names(&a));
        let (reads, embeds) = (
            fake.reads.load(Ordering::SeqCst),
            fake.embeds.load(Ordering::SeqCst),
        );
        // The kind removed: found, without the model or a new vector.
        let mut edited = a.intent.clone();
        edited.extensions.clear();
        let by = Filled {
            date: true,
            ..Filled::default()
        };
        e.search_for(2, ".txt 예산", edited.clone(), by, 2);
        let b = answers(&e, 2, "edited").pop().unwrap();
        assert_eq!(b.intent, edited);
        assert_eq!(b.by_model, by);
        assert!(!b.reading);
        assert_eq!(names(&b)[0], "sub/money.md");
        assert_eq!(fake.reads.load(Ordering::SeqCst), reads);
        assert_eq!(fake.embeds.load(Ordering::SeqCst), embeds);
    }
}
