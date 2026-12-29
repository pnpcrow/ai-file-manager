//! Content and meaning search in a pane, and its part of the AI settings.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::ai_connection::AiFeature;
use crate::ai_connection::ChatRequest;
use crate::ai_runtime::ModelInstallerHub;
use crate::config::{AppConfig, FeatureRoute};
use crate::i18n::I18n;
use crate::llm::manifest::Feature;
use crate::llm::store::Layout;
use crate::search::chips::{self, DatePreset, Edit, Field, SIZE_PRESETS};
use crate::search::engine::{self, Answer, Engine, Meaning, Models, Phase, Settings, Status};
use crate::search::global::{self, GlobalView, SourcedHit};
use crate::search::kodic;
use crate::search::models::{EmbedModel, SearchScope, EGEMMA2_ID};
use crate::search::query::{SortKey, KIND_ALIASES};
use crate::ui_icons::VectorIcon;
use crate::ui_kit::{self, Tone};

/// Folders kept indexed at once; the one used least recently is closed first.
const MAX_ENGINES: usize = 3;
/// How often installed models and the dictionary are looked up.
const CHECK_EVERY: Duration = Duration::from_secs(1);

/// What the search engines should use, from the settings and what is installed.
#[derive(Debug, Clone, Default, PartialEq)]
struct Want {
    layout: Option<Layout>,
    dictionary: Option<PathBuf>,
    model: Option<EmbedModel>,
    /// The question reader, when it is picked and installed.
    reader: Option<Feature>,
}

impl Want {
    fn of(cfg: &AppConfig, hub: &mut ModelInstallerHub) -> Want {
        let layout = hub.layout.clone();
        let dictionary = layout.as_ref().and_then(kodic::installed);
        let picked = cfg
            .search
            .selected()
            .cloned()
            .filter(|m| match m.pinned_feature() {
                Some(f) => hub.local_model_line(f).is_ready(),
                None => m.file.as_ref().is_some_and(|p| p.is_file()),
            });
        let named = cfg
            .search
            .reader()
            .filter(|&f| layout.is_some() && hub.local_model_line(f).is_ready());
        let model = match (cfg.ai.route(AiFeature::Embed), &layout) {
            (FeatureRoute::Local, Some(_)) => picked.or_else(|| first_ready_embed(cfg, hub)),
            _ => None,
        };
        // A saved model that is not installed falls back to the first one that
        // is. Reading stays off until the user turns it on.
        let reader = named.or_else(|| first_ready_reader(cfg, hub));
        Want {
            layout,
            dictionary,
            model,
            reader,
        }
    }
}

/// The first pinned meaning-search model that is installed, in catalog order.
fn first_ready_embed(cfg: &AppConfig, hub: &mut ModelInstallerHub) -> Option<EmbedModel> {
    for feature in crate::llm::launch::Role::Embed.features() {
        if !hub.local_model_line(*feature).is_ready() {
            continue;
        }
        if let Some(model) = cfg
            .search
            .embed_models
            .iter()
            .find(|m| m.pinned_feature() == Some(*feature))
        {
            return Some(model.clone());
        }
    }
    None
}

/// The first installed question reader, when reading questions is on and the
/// saved reader is missing. Off stays off.
fn first_ready_reader(cfg: &AppConfig, hub: &mut ModelInstallerHub) -> Option<Feature> {
    if !cfg.search.read_questions_with_model || hub.layout.is_none() {
        return None;
    }
    crate::llm::launch::Role::Extract
        .features()
        .iter()
        .copied()
        .find(|f| hub.local_model_line(*f).is_ready())
}

/// Models for when the local AI is unavailable (emergency mode): words only.
struct NoModels;

impl Models for NoModels {
    fn embed(&self, _: &EmbedModel, _: &[String], _: bool) -> Result<Vec<Vec<f32>>, String> {
        Err("local AI is off".into())
    }
    fn read_question(&self, _: &ChatRequest, _: &AtomicBool) -> Result<String, String> {
        Err("local AI is off".into())
    }
}

/// One tab's search.
#[derive(Default)]
pub struct TabSearch {
    pub on: bool,
    pub question: String,
    /// The folder searched: where the search was turned on.
    pub root: PathBuf,
    /// This tab's latest search. The engine keeps one latest id per tab, so
    /// another tab's search does not replace it. Answers for an older id of
    /// this tab are dropped.
    current: Option<u64>,
    /// No answer to `current` yet.
    searching: bool,
    answer: Option<Answer>,
    /// The condition being changed under the chips.
    editing: Option<Pick>,
    /// The word typed to leave out.
    word: String,
    /// The folder changed and there was a question. The panel asks whether to
    /// run that question in the new folder. Nothing is searched until the user
    /// says yes.
    ask_again: bool,
}

/// A kind of condition to set by hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pick {
    /// Choosing which kind to add.
    Add,
    Date,
    Size,
    Kind,
    Sort,
    Exclude,
}

/// What the pane should do after drawing the search panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelAction {
    /// Go to the file's folder and select it.
    Reveal(PathBuf),
    OpenSettings,
}

/// One tab's search of every indexed folder. The thread is detached; `cancel`
/// stops it between indexes, and `stopped` keeps the same question from starting
/// again after the user pressed cancel.
struct GlobalJob {
    id: u64,
    intent: crate::search::query::SearchIntent,
    has_vector: bool,
    stopped: bool,
    cancel: Arc<AtomicBool>,
    state: Arc<Mutex<GlobalView>>,
}

/// The app's content search: an engine per folder in use, a state per tab.
#[derive(Default)]
pub struct ContentSearch {
    engines: Vec<(Instant, Engine)>,
    tabs: HashMap<u64, TabSearch>,
    next_id: u64,
    want: Want,
    checked: Option<Instant>,
    /// `<data folder>/search` once an engine has used it. Tests point this at a temp dir.
    index_root: Option<PathBuf>,
    /// Held while one read-only index is open, so a global search cannot open two.
    read_slot: Arc<Mutex<()>>,
    globals: HashMap<u64, GlobalJob>,
    /// Engines [`ContentSearch::engine`] and the test helper have started.
    #[cfg(test)]
    engines_started: usize,
}

/// `<data folder>/search`, where every folder's index lives.
pub fn search_root() -> Option<PathBuf> {
    crate::config::data_dir().map(|d| d.join("search"))
}

impl ContentSearch {
    pub fn is_on(&self, tab: u64) -> bool {
        self.tabs.get(&tab).is_some_and(|t| t.on)
    }

    /// Once a frame: follows the settings and installs, and collects answers.
    pub fn sync(&mut self, cfg: &AppConfig, hub: &mut ModelInstallerHub) {
        if !self.tabs.values().any(|t| t.on) && self.engines.is_empty() {
            return;
        }
        if self.checked.is_none_or(|t| t.elapsed() >= CHECK_EVERY) {
            self.checked = Some(Instant::now());
            let want = Want::of(cfg, hub);
            if want != self.want {
                self.apply(want);
            }
        }
        for (_, e) in &self.engines {
            while let Some(a) = e.take_answer() {
                // The rules' answer and then the reader's come with the same id.
                // Applied only to the tab whose latest search is that id, so one
                // tab's newer result does not replace another's.
                if let Some(t) = self.tabs.values_mut().find(|t| t.current == Some(a.id)) {
                    t.searching = false;
                    t.answer = Some(a);
                }
            }
        }
    }

    fn apply(&mut self, want: Want) {
        if want.layout != self.want.layout || want.dictionary != self.want.dictionary {
            // A new dictionary makes a new word index: start again.
            self.engines.clear();
        }
        if let Some(layout) = &want.layout {
            let supervisor = crate::llm::supervisor::for_layout(layout);
            supervisor.set_embed_choice(want.model.as_ref().and_then(EmbedModel::choice));
            supervisor.set_reader_choice(want.reader);
        }
        for (_, e) in &self.engines {
            if want.model != self.want.model {
                e.set_model(want.model.clone());
            }
            e.set_read_questions(want.reader.is_some());
        }
        self.want = want;
    }

    fn engine(&mut self, root: &Path, ctx: &egui::Context) -> Option<&Engine> {
        if let Some(i) = self.engines.iter().position(|(_, e)| e.root() == root) {
            self.engines[i].0 = Instant::now();
            return Some(&self.engines[i].1);
        }
        let search_root = search_root()?;
        self.index_root = Some(search_root.clone());
        while self.engines.len() >= MAX_ENGINES {
            let oldest = (0..self.engines.len())
                .min_by_key(|i| self.engines[*i].0)
                .expect("not empty");
            self.engines.remove(oldest);
        }
        let models: Arc<dyn Models> = match &self.want.layout {
            Some(layout) => Arc::new(engine::LocalModels {
                layout: layout.clone(),
            }),
            None => Arc::new(NoModels),
        };
        let ctx = ctx.clone();
        let e = Engine::start(
            Settings {
                root: root.to_path_buf(),
                search_root,
                dictionary: self.want.dictionary.clone(),
                model: self.want.model.clone(),
                read_questions: self.want.reader.is_some(),
            },
            models,
            Arc::new(move || ctx.request_repaint()),
        );
        self.engines.push((Instant::now(), e));
        #[cfg(test)]
        {
            self.engines_started += 1;
        }
        self.engines.last().map(|(_, e)| e)
    }

    /// Search was closed on `tab`. The engine for `root` drops that tab, so a
    /// question still waiting is not read.
    fn forget_tab(&mut self, tab: u64, root: &Path) {
        if let Some((_, e)) = self.engines.iter().find(|(_, e)| e.root() == root) {
            e.forget_tab(tab);
        }
    }

    /// Search on `tab` is going away: the panel was closed, the file tab or its
    /// window closed, or the folder is about to change.
    /// The engine for the folder drops the tab, and the tab's entry is removed,
    /// so a closed tab does not stay in the map and opening search again does
    /// not flash the old result.
    /// Turning the search switch off is not this path. That keeps the question
    /// the user was typing, and only closing the tab drops the entry.
    pub fn end_tab(&mut self, tab: u64) {
        let root = self.tabs.get(&tab).map(|t| t.root.clone());
        self.tabs.remove(&tab);
        self.cancel_global(tab);
        if let Some(root) = root.as_deref() {
            self.forget_tab(tab, root);
        }
    }

    /// Keep searching, in `dir` instead of the folder the tab was using.
    /// The previous engine forgets the tab, and the old result is cleared.
    /// The question the user typed stays. Search stays on, and no new search
    /// starts at `dir`. When there was a question, the panel asks first.
    fn use_folder(&mut self, tab: u64, dir: &Path) {
        let Some((question, word)) = self
            .tabs
            .get(&tab)
            .map(|t| (t.question.clone(), t.word.clone()))
        else {
            return;
        };
        let ask_again = offer_search_again(&question);
        self.end_tab(tab);
        let t = self.tabs.entry(tab).or_default();
        t.on = true;
        t.root = dir.to_path_buf();
        t.question = question;
        t.word = word;
        t.ask_again = ask_again;
    }

    /// The user chose to run the same question in the folder just opened.
    fn search_again(&mut self, tab: u64, ctx: &egui::Context) {
        if let Some(t) = self.tabs.get_mut(&tab) {
            t.ask_again = false;
        }
        self.ask(tab, ctx);
    }

    /// The user left the question unsearched in the new folder.
    fn dismiss_search_again(&mut self, tab: u64) {
        if let Some(t) = self.tabs.get_mut(&tab) {
            t.ask_again = false;
        }
    }

    /// The search switch was turned off. The engine drops the tab, stops a
    /// question read still in flight, and the result is cleared, so turning the
    /// switch back on does not flash the old result or a late answer. The
    /// question the user was typing stays.
    /// Closing the file tab still goes through [`ContentSearch::end_tab`], which
    /// drops the entry. Doing that here would throw the question away.
    fn pause(&mut self, tab: u64) {
        let root = self.tabs.get(&tab).map(|t| t.root.clone());
        if let Some(t) = self.tabs.get_mut(&tab) {
            t.on = false;
            t.current = None;
            t.answer = None;
            t.searching = false;
            t.editing = None;
            t.ask_again = false;
        }
        if let Some(root) = root.as_deref() {
            self.forget_tab(tab, root);
        }
        self.cancel_global(tab);
    }

    /// The "내용·의미" switch beside the filter box. True when it was switched.
    pub fn toggle(&mut self, ui: &mut egui::Ui, tab: u64, dir: &Path, i18n: &I18n) -> bool {
        let on = self.is_on(tab);
        let r = ui
            .selectable_label(on, i18n.cs_toggle())
            .on_hover_text(i18n.cs_toggle_tip());
        if !r.clicked() {
            return false;
        }
        if on {
            self.pause(tab);
        } else {
            let t = self.tabs.entry(tab).or_default();
            t.on = true;
            t.root = dir.to_path_buf();
            // Start reading the folder now, so the first question is quick.
            self.checked = None;
            let root = dir.to_path_buf();
            self.engine(&root, ui.ctx());
        }
        true
    }

    /// The question box, in place of the filter box while search is on.
    pub fn field(
        &mut self,
        ui: &mut egui::Ui,
        tab: u64,
        width: f32,
        i18n: &I18n,
        hint: egui::Color32,
    ) {
        let Some(t) = self.tabs.get_mut(&tab) else {
            return;
        };
        let r = ui.add(
            egui::TextEdit::singleline(&mut t.question)
                .desired_width(width)
                .min_size(egui::vec2(0.0, 26.0))
                .hint_text(egui::RichText::new(i18n.cs_field_hint()).color(hint)),
        );
        crate::ui_kit::name_if_empty(&r, i18n.cs_field_hint());
        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            self.ask(tab, ui.ctx());
        }
    }

    fn ask(&mut self, tab: u64, ctx: &egui::Context) {
        let Some(t) = self.tabs.get(&tab) else {
            return;
        };
        let question = t.question.trim().to_string();
        if question.is_empty() {
            return;
        }
        let root = t.root.clone();
        self.next_id += 1;
        let id = self.next_id;
        if let Some(e) = self.engine(&root, ctx) {
            e.search(id, &question, tab);
            if let Some(t) = self.tabs.get_mut(&tab) {
                t.current = Some(id);
                t.searching = true;
                t.editing = None;
                // Enter in the question box reaches here. Leaving the
                // folder-change prompt up would offer to run this search again.
                t.ask_again = false;
            }
        }
    }

    /// Searches the tab's reading again as the user changed it; no question reader.
    fn search_edited(&mut self, tab: u64, ctx: &egui::Context) {
        let Some(t) = self.tabs.get(&tab) else {
            return;
        };
        let Some(a) = &t.answer else {
            return;
        };
        let (root, question, intent, by) = (
            t.root.clone(),
            a.question.clone(),
            a.intent.clone(),
            a.by_model,
        );
        self.next_id += 1;
        let id = self.next_id;
        if let Some(e) = self.engine(&root, ctx) {
            e.search_for(id, &question, intent, by, tab);
            if let Some(t) = self.tabs.get_mut(&tab) {
                t.current = Some(id);
                t.searching = true;
            }
        }
    }

    /// Status, hints and results under the pane's path bar.
    ///
    /// `scope` is the saved search scope. The segmented control and the empty
    /// result's "search every indexed folder" button write it. The caller saves
    /// the config when it changes.
    pub fn panel(
        &mut self,
        ui: &mut egui::Ui,
        tab: u64,
        dir: &Path,
        scope: &mut SearchScope,
        i18n: &I18n,
    ) -> Option<PanelAction> {
        let root = self.tabs.get(&tab)?.root.clone();
        let status = self.engine(&root, ui.ctx()).map(Engine::status);
        let meaning_on = self.want.model.is_some();
        let mut action = None;
        let mut edited = false;
        let mut close_search = false;
        let mut use_dir = false;
        let mut stop_global = false;
        ui_kit::card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(format!("📁 {}", root.display())).small());
                // Drawn only for another folder: this folder has nothing to switch to.
                let different = folder_is_different(dir, &root);
                let clicked = if different {
                    ui.small_button(i18n.cs_use_this_folder()).clicked()
                } else {
                    false
                };
                if use_offered_folder(different, clicked) {
                    use_dir = true;
                }
                if ui.small_button(i18n.cs_close()).clicked() {
                    close_search = true;
                }
            });
            // Leaving this folder, or closing the panel. The result is cleared
            // before the rest of the card draws it.
            if use_dir {
                self.use_folder(tab, dir);
            }
            if close_search {
                self.end_tab(tab);
            }
            let global = self.global_view(tab);
            let stopping = self.global_stopped(tab);
            let mut search_again = false;
            let mut dismiss_again = false;
            if let Some(t) = self.tabs.get_mut(&tab) {
                scope_row(ui, scope, i18n);
                if t.ask_again {
                    ui_kit::hint(ui, i18n.cs_search_again_prompt());
                    ui.horizontal(|ui| {
                        if ui.small_button(i18n.cs_search_again_yes()).clicked() {
                            search_again = true;
                        }
                        if ui.small_button(i18n.cs_search_again_no()).clicked() {
                            dismiss_again = true;
                        }
                    });
                }
                if let Some(s) = &status {
                    status_lines(ui, s, i18n);
                    if dictionary_missing(s.has_dictionary) {
                        ui_kit::hint(ui, i18n.cs_no_dictionary());
                    }
                }
                if meaning_model_missing(meaning_on) {
                    ui.horizontal_wrapped(|ui| {
                        ui_kit::hint(ui, i18n.cs_no_model());
                        if ui.link(i18n.cs_open_settings()).clicked() {
                            action = Some(PanelAction::OpenSettings);
                        }
                    });
                }
                if let Some(a) = &mut t.answer {
                    if let Some(edit) = conditions(ui, a, &mut t.editing, &mut t.word, i18n) {
                        chips::apply(
                            &mut a.intent,
                            &mut a.by_model,
                            edit,
                            crate::search::query::today(),
                        );
                        // The reader's answer to the old search no longer counts.
                        a.reading = false;
                        edited = true;
                    }
                }
                if t.searching {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new());
                        ui_kit::hint(ui, i18n.cs_searching());
                    });
                } else if t.answer.as_ref().is_some_and(|a| a.reading) {
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new());
                        ui_kit::hint(ui, i18n.cs_reading_question());
                    });
                }
                let mut reveal = None;
                let mut remove_kind = false;
                let mut remove_date = false;
                if let Some(a) = &t.answer {
                    let looked = status.as_ref().map(|s| s.files).unwrap_or(0);
                    match results(
                        ui,
                        a,
                        &root,
                        &ResultView {
                            looked,
                            scope: *scope,
                            global: global.as_ref(),
                            stopping,
                        },
                        i18n,
                    ) {
                        Some(ResultAction::Reveal(path)) => reveal = Some(path),
                        Some(ResultAction::RemoveKind) => remove_kind = true,
                        Some(ResultAction::RemoveDate) => remove_date = true,
                        Some(ResultAction::SearchIndexed) => *scope = SearchScope::IndexedFolders,
                        Some(ResultAction::CancelGlobal) => stop_global = true,
                        None => {}
                    }
                }
                if remove_kind || remove_date {
                    if let Some(a) = &mut t.answer {
                        let edit = if remove_kind {
                            Edit::Remove(Field::Kind)
                        } else {
                            Edit::Remove(Field::Date)
                        };
                        chips::apply(
                            &mut a.intent,
                            &mut a.by_model,
                            edit,
                            crate::search::query::today(),
                        );
                        a.reading = false;
                        edited = true;
                    }
                }
                if let Some(path) = reveal {
                    action = Some(PanelAction::Reveal(path));
                }
            }
            if search_again {
                self.search_again(tab, ui.ctx());
            } else if dismiss_again {
                self.dismiss_search_again(tab);
            }
        });
        if stop_global {
            self.stop_global(tab);
        }
        if edited {
            self.search_edited(tab, ui.ctx());
        }
        if self.tabs.contains_key(&tab) {
            self.sync_global(tab, ui.ctx(), *scope);
        }
        action
    }

    fn global_view(&self, tab: u64) -> Option<GlobalView> {
        self.globals
            .get(&tab)
            .map(|job| job.state.lock().unwrap_or_else(|p| p.into_inner()).clone())
    }

    fn global_stopped(&self, tab: u64) -> bool {
        self.globals.get(&tab).is_some_and(|job| job.stopped)
    }

    /// Drops the tab's global search and tells its thread to stop.
    fn cancel_global(&mut self, tab: u64) {
        if let Some(job) = self.globals.remove(&tab) {
            job.cancel.store(true, Ordering::SeqCst);
        }
    }

    /// The user pressed cancel. The partial result stays, and the same answer
    /// does not start another search.
    fn stop_global(&mut self, tab: u64) {
        if let Some(job) = self.globals.get_mut(&tab) {
            job.stopped = true;
            job.cancel.store(true, Ordering::SeqCst);
        }
    }

    /// Starts a background search of every indexed folder for `tab`'s latest
    /// answer, or leaves the one already running for that answer. Does not open
    /// an [`Engine`]: each index is read and closed, one at a time.
    fn sync_global(&mut self, tab: u64, ctx: &egui::Context, scope: SearchScope) {
        if scope != SearchScope::IndexedFolders {
            self.cancel_global(tab);
            return;
        }
        let Some(prepared) = self.prepare_global(tab) else {
            self.cancel_global(tab);
            return;
        };
        if self.globals.get(&tab).is_some_and(|job| {
            job.id == prepared.id
                && job.intent == prepared.intent
                && job.has_vector == prepared.has_vector
                && (job.stopped || !job.cancel.load(Ordering::SeqCst))
        }) {
            return;
        }
        self.cancel_global(tab);
        let Some(search_root) = self.index_root.clone().or_else(search_root) else {
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let state = Arc::new(Mutex::new(GlobalView::default()));
        self.globals.insert(
            tab,
            GlobalJob {
                id: prepared.id,
                intent: prepared.intent.clone(),
                has_vector: prepared.has_vector,
                stopped: false,
                cancel: cancel.clone(),
                state: state.clone(),
            },
        );
        let slot = Arc::clone(&self.read_slot);
        let wake_ctx = ctx.clone();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || wake_ctx.request_repaint());
        let model = self.want.model.clone();
        let dictionary = self.want.dictionary.clone();
        let spawned = std::thread::Builder::new()
            .name("aifm-global-search".into())
            .spawn(move || {
                let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    run_global(
                        &search_root,
                        &prepared,
                        model,
                        dictionary,
                        &cancel,
                        &slot,
                        |view| {
                            *state.lock().unwrap_or_else(|p| p.into_inner()) = view.clone();
                            wake();
                        },
                    );
                }))
                .is_err();
                if panicked {
                    note_global_panic(&state);
                    wake();
                }
            })
            .is_ok();
        if !spawned {
            self.globals.remove(&tab);
        }
    }

    fn prepare_global(&self, tab: u64) -> Option<PreparedGlobal> {
        let tab = self.tabs.get(&tab)?;
        let answer = tab.answer.as_ref()?;
        Some(PreparedGlobal {
            id: answer.id,
            intent: answer.intent.clone(),
            has_vector: answer.query_vector.is_some(),
            root: tab.root.clone(),
            seed: answer.hits.clone(),
            vector: answer.query_vector.clone(),
        })
    }
}

struct PreparedGlobal {
    id: u64,
    intent: crate::search::query::SearchIntent,
    has_vector: bool,
    root: PathBuf,
    seed: Vec<crate::search::index::Hit>,
    vector: Option<Vec<f32>>,
}

/// A panic in the search thread still ends the job, and the rows already
/// published stay. The panel shows [`GlobalView::panicked`].
fn note_global_panic(state: &Mutex<GlobalView>) {
    let mut view = state.lock().unwrap_or_else(|p| p.into_inner());
    view.finished = true;
    view.panicked = true;
    view.current = None;
}

/// The work the background thread and the engine-limit test both run.
fn run_global(
    search_root: &Path,
    prepared: &PreparedGlobal,
    model: Option<EmbedModel>,
    dictionary: Option<PathBuf>,
    cancel: &AtomicBool,
    slot: &Mutex<()>,
    publish: impl FnMut(&GlobalView),
) -> GlobalView {
    let morph = dictionary
        .as_deref()
        .and_then(|d| crate::search::tokenize::Morph::load(d).ok());
    let (model_key, dim) = match &model {
        Some(m) => (m.index_key(), m.dim as usize),
        None => (None, 0),
    };
    let vector = prepared
        .vector
        .clone()
        .filter(|v| dim > 0 && v.len() == dim);
    let query = global::ReadQuery {
        intent: prepared.intent.clone(),
        vector,
        model_key,
        dim,
        morph,
        limit: engine::MAX_HITS,
    };
    global::search_catalog(
        &global::CatalogJob {
            search_root,
            current: &prepared.root,
            seed: &prepared.seed,
            query: &query,
            cancel,
            slot,
        },
        publish,
        || {},
    )
}

/// The pane is showing a folder other than the one this search was started in.
fn folder_is_different(pane: &Path, searched: &Path) -> bool {
    pane != searched
}

/// "Use this folder" runs when the pane is on another folder and the button was
/// clicked. A click in the same folder does nothing, and a different folder does
/// not switch on its own.
fn use_offered_folder(different: bool, clicked: bool) -> bool {
    different && clicked
}

/// The dictionary hint is for a search that has no dictionary.
fn dictionary_missing(has_dictionary: bool) -> bool {
    !has_dictionary
}

/// The model hint is for a search with no meaning-search model.
fn meaning_model_missing(meaning_on: bool) -> bool {
    !meaning_on
}

/// Ask to search the new folder only when the tab already had a question.
fn offer_search_again(question: &str) -> bool {
    !question.trim().is_empty()
}

#[cfg(test)]
impl ContentSearch {
    /// Runs a search of `tab` in `root`, so that folder's engine holds the tab.
    /// `index` is where the engine keeps its files (a temp dir in tests).
    pub(crate) fn start_search_for_test(&mut self, tab: u64, root: &Path, index: &Path) {
        if !self.engines.iter().any(|(_, e)| e.root() == root) {
            let models: Arc<dyn Models> = Arc::new(NoModels);
            let engine = Engine::start(
                Settings {
                    root: root.to_path_buf(),
                    search_root: index.to_path_buf(),
                    dictionary: None,
                    model: None,
                    read_questions: false,
                },
                models,
                Arc::new(|| {}),
            );
            self.engines.push((Instant::now(), engine));
            self.engines_started += 1;
        }
        self.index_root = Some(index.to_path_buf());
        self.next_id += 1;
        let id = self.next_id;
        self.engines
            .iter()
            .find(|(_, e)| e.root() == root)
            .expect("the folder's engine")
            .1
            .search(id, "고양이", tab);
        self.tabs.insert(
            tab,
            TabSearch {
                on: true,
                question: "고양이".into(),
                root: root.to_path_buf(),
                current: Some(id),
                searching: true,
                answer: None,
                editing: None,
                word: String::new(),
                ask_again: false,
            },
        );
    }

    /// Whether any engine still has a latest search for `tab`.
    pub(crate) fn engine_holds(&self, tab: u64) -> bool {
        self.engines.iter().any(|(_, e)| e.latest_id(tab).is_some())
    }

    /// Whether `tab` still has a search entry.
    pub(crate) fn keeps_tab(&self, tab: u64) -> bool {
        self.tabs.contains_key(&tab)
    }

    pub(crate) fn engine_count(&self) -> usize {
        self.engines.len()
    }

    /// Engines started since this search was created. A global search must not
    /// change it: those indexes are opened read-only and closed.
    pub(crate) fn engines_started(&self) -> usize {
        self.engines_started
    }

    /// Runs the global search on this thread. The same function the background
    /// thread calls, so a test can see that it does not start an engine.
    pub(crate) fn run_global_blocking(&mut self, tab: u64) -> Option<GlobalView> {
        let prepared = self.prepare_global(tab)?;
        let search_root = self.index_root.clone().or_else(search_root)?;
        let cancel = AtomicBool::new(false);
        Some(run_global(
            &search_root,
            &prepared,
            self.want.model.clone(),
            self.want.dictionary.clone(),
            &cancel,
            &self.read_slot,
            |_| {},
        ))
    }
}

/// The reading's conditions as chips, an editor for the one picked, and the change made.
fn conditions(
    ui: &mut egui::Ui,
    a: &Answer,
    editing: &mut Option<Pick>,
    word: &mut String,
    i18n: &I18n,
) -> Option<Edit> {
    let mut edit = None;
    ui.horizontal_wrapped(|ui| {
        for c in chips::chips(&a.intent, a.by_model) {
            let i = &a.intent;
            let (text, pick) = match c.field {
                Field::Date => (
                    i.modified
                        .as_ref()
                        .map(chips::date_text)
                        .unwrap_or_default(),
                    Pick::Date,
                ),
                Field::Size => (
                    i.size.as_ref().map(chips::size_text).unwrap_or_default(),
                    Pick::Size,
                ),
                Field::Kind => (chips::kind_text(&i.extensions), Pick::Kind),
                Field::Sort => (
                    i.sort
                        .map(|s| sort_text(s, i18n))
                        .unwrap_or_default()
                        .into(),
                    Pick::Sort,
                ),
                Field::ExcludeKind => (
                    format!("−{}", chips::kind_text(&i.exclude_extensions)),
                    Pick::Kind,
                ),
                Field::Exclude(n) => (format!("−{}", i.exclude[n]), Pick::Exclude),
            };
            let (open, remove) = condition_chip(ui, text, c.by_model, i18n);
            if open {
                *editing = (*editing != Some(pick)).then_some(pick);
            }
            if remove {
                edit = Some(Edit::Remove(c.field));
            }
        }
        let add = ui
            .add(
                egui::Button::new(
                    egui::RichText::new(i18n.cs_add_condition())
                        .small()
                        .color(ui_kit::Palette::of(ui).text_2),
                )
                .stroke(egui::Stroke::new(
                    1.0_f32,
                    ui_kit::Palette::of(ui).border_strong,
                ))
                .fill(egui::Color32::TRANSPARENT)
                .rounding(10.0),
            )
            .on_hover_text(i18n.cs_add_condition());
        // egui 0.29 has no dashed stroke, so the outline is a solid 1px line.
        if add.clicked() {
            *editing = (*editing != Some(Pick::Add)).then_some(Pick::Add);
        }
    });
    if let Some(pick) = *editing {
        ui.horizontal_wrapped(|ui| {
            if let Some(e) = editor(ui, pick, editing, word, i18n) {
                edit = Some(e);
            }
            if ui
                .small_button("✕")
                .on_hover_text(i18n.cs_close())
                .clicked()
            {
                *editing = None;
            }
        });
    }
    if edit.is_some() && *editing != Some(Pick::Exclude) {
        *editing = None;
    }
    edit
}

/// A condition: its text to change it, and × to remove it. Ones the reader filled
/// are marked "AI" in the accent colour.
fn condition_chip(ui: &mut egui::Ui, text: String, by_model: bool, i18n: &I18n) -> (bool, bool) {
    let tone = if by_model {
        Tone::Accent
    } else {
        Tone::Neutral
    };
    let (fg, bg) = ui_kit::Palette::of(ui).tone(tone);
    let (text, tip) = if by_model {
        (format!("✦ {text}"), i18n.cs_chip_by_model())
    } else {
        (text, i18n.cs_chip_edit())
    };
    egui::Frame::none()
        .fill(bg)
        .rounding(10.0)
        .inner_margin(egui::Margin::symmetric(6.0, 1.0))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let small = |t: String| {
                egui::Button::new(egui::RichText::new(t).small().color(fg)).frame(false)
            };
            let open = ui.add(small(text)).on_hover_text(tip).clicked();
            let remove = ui
                .add(small("×".into()))
                .on_hover_text(i18n.cs_chip_remove())
                .clicked();
            (open, remove)
        })
        .inner
}

fn sort_text(s: SortKey, i18n: &I18n) -> &'static str {
    match s {
        SortKey::Newest => i18n.cs_sort_newest(),
        SortKey::Oldest => i18n.cs_sort_oldest(),
        SortKey::Largest => i18n.cs_sort_largest(),
    }
}

fn date_label(p: DatePreset, i18n: &I18n) -> &'static str {
    match p {
        DatePreset::Today => i18n.cs_date_today(),
        DatePreset::Last7Days => i18n.cs_date_last7(),
        DatePreset::ThisMonth => i18n.cs_date_this_month(),
        DatePreset::LastMonth => i18n.cs_date_last_month(),
        DatePreset::ThisYear => i18n.cs_date_this_year(),
        DatePreset::LastYear => i18n.cs_date_last_year(),
    }
}

/// The choices for one kind of condition; the one taken.
fn editor(
    ui: &mut egui::Ui,
    pick: Pick,
    editing: &mut Option<Pick>,
    word: &mut String,
    i18n: &I18n,
) -> Option<Edit> {
    let mut out = None;
    match pick {
        Pick::Add => {
            for (p, label) in [
                (Pick::Date, i18n.cs_cond_date()),
                (Pick::Size, i18n.cs_cond_size()),
                (Pick::Kind, i18n.cs_cond_kind()),
                (Pick::Sort, i18n.cs_cond_sort()),
                (Pick::Exclude, i18n.cs_cond_exclude()),
            ] {
                if ui.small_button(label).clicked() {
                    *editing = Some(p);
                }
            }
        }
        Pick::Date => {
            ui_kit::hint(ui, i18n.cs_cond_date());
            for p in DatePreset::ALL {
                if ui.small_button(date_label(p, i18n)).clicked() {
                    out = Some(Edit::Date(p));
                }
            }
        }
        Pick::Size => {
            ui_kit::hint(ui, i18n.cs_cond_size());
            for r in SIZE_PRESETS {
                if ui.small_button(chips::size_text(&r)).clicked() {
                    out = Some(Edit::Size(r));
                }
            }
        }
        Pick::Kind => {
            ui_kit::hint(ui, i18n.cs_cond_kind());
            for (n, (_, exts)) in KIND_ALIASES.iter().enumerate() {
                let all: Vec<String> = exts.iter().map(|e| e.to_string()).collect();
                let short = chips::kind_text(&all[..all.len().min(2)]);
                let label = if all.len() > 2 {
                    format!("{short} …")
                } else {
                    short
                };
                if ui
                    .small_button(label)
                    .on_hover_text(chips::kind_text(&all))
                    .clicked()
                {
                    out = Some(Edit::Kind(n));
                }
            }
        }
        Pick::Sort => {
            ui_kit::hint(ui, i18n.cs_cond_sort());
            for s in [SortKey::Newest, SortKey::Oldest, SortKey::Largest] {
                if ui.small_button(sort_text(s, i18n)).clicked() {
                    out = Some(Edit::Sort(s));
                }
            }
        }
        Pick::Exclude => {
            ui_kit::hint(ui, i18n.cs_cond_exclude());
            let r = ui.add(egui::TextEdit::singleline(word).desired_width(120.0));
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui.small_button(i18n.cs_exclude_add()).clicked() || enter)
                && !word.trim().is_empty()
            {
                out = Some(Edit::Exclude(std::mem::take(word)));
            }
        }
    }
    out
}

fn status_lines(ui: &mut egui::Ui, s: &Status, i18n: &I18n) {
    ui.horizontal_wrapped(|ui| {
        match &s.phase {
            Phase::Opening => {
                ui.add(egui::Spinner::new());
                ui_kit::hint(ui, i18n.cs_opening());
            }
            Phase::Reading { done, total } => {
                ui.add(egui::Spinner::new());
                ui_kit::hint(ui, format!("{} {}/{}", i18n.cs_reading(), done, total));
            }
            Phase::Embedding { done, total } => {
                ui.add(egui::Spinner::new());
                ui_kit::hint(ui, format!("{} {}/{}", i18n.cs_embedding(), done, total));
            }
            Phase::WaitingToEmbed => {
                ui.add(egui::Spinner::new());
                ui_kit::hint(ui, i18n.cs_embed_waiting());
            }
            Phase::Ready => {}
            Phase::Failed(e) => {
                ui_kit::toned(ui, format!("{}: {}", i18n.cs_failed(), e), Tone::Danger);
            }
        }
        ui_kit::hint(ui, format!("{} {}", i18n.cs_files(), s.files));
    });
    for (on, text) in [
        (s.truncated, i18n.cs_truncated()),
        (s.vectors_full, i18n.cs_vectors_full()),
    ] {
        if on {
            ui_kit::toned(ui, text, Tone::Warning);
        }
    }
    if s.watch_error.is_some() {
        ui_kit::hint(ui, i18n.cs_watch_failed());
    }
    if let Some(e) = &s.embed_error {
        ui_kit::toned(
            ui,
            format!("{} ({})", i18n.cs_model_failed(), e),
            Tone::Warning,
        );
    }
}

/// The scope control above the condition chips. Two choices: this folder
/// (including the folders under it) and every indexed folder.
fn scope_row(ui: &mut egui::Ui, scope: &mut SearchScope, i18n: &I18n) {
    let segments = [
        ui_kit::Segment {
            value: SearchScope::ThisFolder,
            label: i18n.cs_scope_folder(),
            disabled_why: None,
        },
        ui_kit::Segment {
            value: SearchScope::IndexedFolders,
            label: i18n.cs_scope_indexed(),
            disabled_why: None,
        },
    ];
    ui.horizontal_wrapped(|ui| {
        ui_kit::hint(ui, i18n.cs_scope_label());
        if let Some(next) = ui_kit::segmented(ui, scope, &segments) {
            *scope = next;
        }
    });
}

/// What a click in the result list asked for.
enum ResultAction {
    Reveal(PathBuf),
    RemoveKind,
    RemoveDate,
    /// The empty "this folder" result asked to search every indexed folder.
    SearchIndexed,
    /// Stop the global search that is still running.
    CancelGlobal,
}

/// A hit in this folder or in a folder under it. 「이 폴더」 means that whole tree.
fn hit_in_this_folder(path: &Path, root: &Path) -> bool {
    path.starts_with(root)
}

/// What [`results`] draws besides the answer itself.
struct ResultView<'a> {
    looked: usize,
    scope: SearchScope,
    global: Option<&'a GlobalView>,
    stopping: bool,
}

/// The answer's files; the one clicked, or an empty-state button.
fn results(
    ui: &mut egui::Ui,
    a: &Answer,
    root: &Path,
    view: &ResultView<'_>,
    i18n: &I18n,
) -> Option<ResultAction> {
    if view.scope == SearchScope::IndexedFolders {
        return global_results(ui, a, view.global, view.stopping, i18n);
    }
    let visible: Vec<_> = a
        .hits
        .iter()
        .filter(|hit| hit_in_this_folder(&hit.path, root))
        .filter(|hit| !crate::search::index::reaches_through_link(root, &hit.path))
        .collect();
    ui.horizontal_wrapped(|ui| {
        ui_kit::hint(
            ui,
            format!(
                "{} {} · {} ms",
                i18n.cs_results(),
                visible.len(),
                a.took.as_millis()
            ),
        );
        // [`Meaning::Pending`] is the words-only answer while a vector waits.
        // It is not a failure, and the next answer for this id replaces it,
        // so it is not drawn and has no translation.
        if let Meaning::Failed(_) = a.meaning {
            ui_kit::toned(ui, i18n.cs_model_failed(), Tone::Warning);
        }
        if a.by_model.any() {
            ui_kit::hint(ui, i18n.cs_model_read());
        }
    });
    if visible.is_empty() {
        ui.add_space(16.0);
        let mut action = None;
        ui.vertical_centered(|ui| {
            let p = ui_kit::Palette::of(ui);
            ui.horizontal(|ui| {
                crate::ui_icons::icon(ui, VectorIcon::Search, 28.0, p.text_3);
                ui.label(egui::RichText::new("×").size(22.0).color(p.text_3));
            });
            ui.add_space(6.0);
            ui.label(egui::RichText::new(i18n.cs_no_results()).strong());
            ui_kit::hint(ui, i18n.cs_looked_through(view.looked));
            ui_kit::hint(ui, i18n.cs_no_results_detail());
            ui.add_space(8.0);
            let has_kind = !a.intent.extensions.is_empty();
            let has_date = a.intent.modified.is_some();
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(has_kind, egui::Button::new(i18n.cs_drop_kind()))
                    .clicked()
                {
                    action = Some(ResultAction::RemoveKind);
                }
                if ui
                    .add_enabled(has_date, egui::Button::new(i18n.cs_drop_date()))
                    .clicked()
                {
                    action = Some(ResultAction::RemoveDate);
                }
                if ui_kit::primary_button(ui, true, i18n.cs_search_indexed()).clicked() {
                    action = Some(ResultAction::SearchIndexed);
                }
            });
        });
        return action;
    }
    let mut picked = None;
    egui::ScrollArea::vertical()
        .id_salt(("aifm-content-results", a.id))
        .max_height(220.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for hit in visible {
                ui.horizontal(|ui| {
                    if hit.by_words {
                        ui_kit::chip(ui, i18n.cs_by_words(), Tone::Neutral);
                    }
                    if hit.by_meaning {
                        ui_kit::chip(ui, i18n.cs_by_meaning(), Tone::Accent);
                    }
                    let rel = hit.path.strip_prefix(root).unwrap_or(&hit.path);
                    if ui
                        .selectable_label(false, rel.display().to_string())
                        .on_hover_text(i18n.cs_reveal_tip())
                        .clicked()
                    {
                        picked = Some(hit.path.clone());
                    }
                });
            }
        });
    picked.map(ResultAction::Reveal)
}

/// Results from every indexed folder, plus progress, cancel, and the count of
/// indexes whose folder path is not known yet.
fn global_results(
    ui: &mut egui::Ui,
    a: &Answer,
    global: Option<&GlobalView>,
    stopping: bool,
    i18n: &I18n,
) -> Option<ResultAction> {
    let mut action = None;
    let mut view = global.cloned().unwrap_or_default();
    // A link can appear after the search. Drop those rows again, including
    // when the source folder itself is now a link.
    view.hits
        .retain(|row| !crate::search::index::global_hit_excluded(&row.source, &row.hit.path));
    let running = !view.finished && !stopping;
    ui.horizontal_wrapped(|ui| {
        ui_kit::hint(
            ui,
            format!(
                "{} {} · {} ms",
                i18n.cs_results(),
                view.hits.len(),
                a.took.as_millis()
            ),
        );
        if running {
            ui.add(egui::Spinner::new());
            let mut progress = i18n.cs_index_progress(view.done, view.total);
            if let Some(folder) = view.current.as_ref() {
                progress = format!("{progress} · {}", folder.display());
            }
            ui_kit::hint(ui, progress);
            if ui.small_button(i18n.cs_cancel()).clicked() {
                action = Some(ResultAction::CancelGlobal);
            }
        }
        if let Meaning::Failed(_) = a.meaning {
            ui_kit::toned(ui, i18n.cs_model_failed(), Tone::Warning);
        }
    });
    if stopping || view.cancelled {
        ui_kit::hint(ui, i18n.cs_search_cancelled());
    }
    if view.unknown > 0 {
        ui_kit::hint(ui, i18n.cs_unknown_indexes(view.unknown));
    }
    if view.unread > 0 {
        ui_kit::hint(ui, i18n.cs_unread_indexes(view.unread));
    }
    if view.panicked {
        ui_kit::toned(ui, i18n.cs_search_panicked(), Tone::Danger);
    }
    if view.hits.is_empty() {
        if running {
            return action;
        }
        ui.add_space(16.0);
        ui.vertical_centered(|ui| {
            let p = ui_kit::Palette::of(ui);
            ui.horizontal(|ui| {
                crate::ui_icons::icon(ui, VectorIcon::Search, 28.0, p.text_3);
                ui.label(egui::RichText::new("×").size(22.0).color(p.text_3));
            });
            ui.add_space(6.0);
            ui.label(egui::RichText::new(i18n.cs_no_results()).strong());
            ui_kit::hint(ui, i18n.cs_indexed_looked(view.total));
            ui_kit::hint(ui, i18n.cs_no_results_detail());
        });
        return action;
    }
    let picked = hit_rows(ui, a.id, &view.hits, true, i18n);
    if let Some(path) = picked {
        action = Some(ResultAction::Reveal(path));
    }
    action
}

/// One row per hit. `show_source` adds the indexed folder the hit was read from.
fn hit_rows(
    ui: &mut egui::Ui,
    answer_id: u64,
    hits: &[SourcedHit],
    show_source: bool,
    i18n: &I18n,
) -> Option<PathBuf> {
    let mut picked = None;
    egui::ScrollArea::vertical()
        .id_salt(("aifm-content-results", answer_id))
        .max_height(220.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            for row in hits {
                if crate::search::index::global_hit_excluded(&row.source, &row.hit.path) {
                    continue;
                }
                let hit = &row.hit;
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        if hit.by_words {
                            ui_kit::chip(ui, i18n.cs_by_words(), Tone::Neutral);
                        }
                        if hit.by_meaning {
                            ui_kit::chip(ui, i18n.cs_by_meaning(), Tone::Accent);
                        }
                        let rel = hit.path.strip_prefix(&row.source).unwrap_or(&hit.path);
                        if ui
                            .selectable_label(false, rel.display().to_string())
                            .on_hover_text(i18n.cs_reveal_tip())
                            .clicked()
                        {
                            picked = Some(hit.path.clone());
                        }
                    });
                    if show_source {
                        ui_kit::hint(ui, i18n.cs_hit_source(&row.source.display().to_string()));
                    }
                });
            }
        });
    picked
}

/// A dictionary download or removal running on its own thread.
type Job = Arc<Mutex<Option<Result<(), String>>>>;

/// The search part of the AI settings.
#[derive(Default)]
pub struct SearchSettings {
    dict_job: Option<Job>,
    message: Option<String>,
    own: Option<EmbedModel>,
}

impl SearchSettings {
    /// Under the meaning-search row of the AI settings. True when the settings changed.
    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        cfg: &mut AppConfig,
        hub: &mut ModelInstallerHub,
        i18n: &I18n,
    ) -> bool {
        let mut changed = false;
        cfg.search.ensure_builtins();
        ui.label(egui::RichText::new(i18n.cs_model()).strong());
        changed |= ui
            .radio_value(
                &mut cfg.search.embed_model,
                String::new(),
                i18n.cs_model_none(),
            )
            .changed();
        let mut drop_own = None;
        for m in cfg.search.embed_models.clone() {
            ui.horizontal_wrapped(|ui| {
                // Before the radio button: a click writes this row's id into the
                // selection, so the comparison afterwards would always be true.
                let selected = cfg.search.embed_model.clone();
                let r = ui.radio_value(&mut cfg.search.embed_model, m.id.clone(), m.label.as_str());
                changed |= r.changed();
                // Picked again: a model that failed to start is tried again.
                // The whole decision is the call. `r.clicked()` alone would also
                // retry when a different model is chosen.
                if same_model_picked_again(&selected, &m.id, r.clicked()) {
                    #[cfg(test)]
                    MODEL_RECLICKS.with(|n| n.set(n.get() + 1));
                    if let Some(layout) = &hub.layout {
                        crate::llm::supervisor::for_layout(layout)
                            .retry_if_failed(crate::llm::launch::Role::Embed);
                    }
                }
                if m.id == EGEMMA2_ID {
                    ui_kit::chip(ui, i18n.cs_recommended(), Tone::Accent);
                }
                match m.pinned_feature() {
                    Some(f) => {
                        let line = hub.local_model_line(f);
                        let ready = line.is_ready();
                        ui_kit::chip(
                            ui,
                            if ready {
                                i18n.cs_installed()
                            } else {
                                i18n.cs_not_installed()
                            },
                            if ready { Tone::Success } else { Tone::Neutral },
                        );
                        if line.can_install() && ui.link(i18n.cs_download()).clicked() {
                            hub.ask_install(f);
                        }
                    }
                    None => {
                        let there = m.file.as_ref().is_some_and(|p| p.is_file());
                        ui_kit::chip(
                            ui,
                            if there {
                                i18n.cs_installed()
                            } else {
                                i18n.cs_not_installed()
                            },
                            if there { Tone::Success } else { Tone::Warning },
                        );
                        if ui.small_button(i18n.cs_remove()).clicked() {
                            drop_own = Some(m.id.clone());
                        }
                    }
                }
            });
            if let Some(p) = m.problem() {
                ui_kit::toned(ui, p, Tone::Warning);
            }
        }
        if let Some(id) = drop_own {
            cfg.search.embed_models.retain(|m| m.id != id);
            if cfg.search.embed_model == id {
                cfg.search.embed_model.clear();
            }
            changed = true;
        }
        ui_kit::hint(ui, i18n.cs_lfm_note());
        ui_kit::hint(ui, i18n.cs_rebuild_note());
        changed |= self.own_model_ui(ui, cfg, i18n);
        ui.separator();
        self.dictionary_ui(ui, hub.layout.clone(), i18n);
        ui.separator();
        ui.label(egui::RichText::new(i18n.cs_read_questions()).strong());
        let mut reader = cfg.search.reader();
        let mut picked = ui
            .radio_value(&mut reader, None, i18n.cs_reader_none())
            .changed();
        for &f in crate::llm::launch::Role::Extract.features() {
            ui.horizontal_wrapped(|ui| {
                picked |= ui
                    .radio_value(&mut reader, Some(f), reader_label(f))
                    .changed();
                if f == Feature::QueryQwen3 {
                    ui_kit::chip(ui, i18n.cs_recommended(), Tone::Accent);
                }
                let line = hub.local_model_line(f);
                let ready = line.is_ready();
                ui_kit::chip(ui, "Apache-2.0", Tone::Neutral)
                    .on_hover_text(crate::llm::manifest::license_of(f, i18n.lang).1);
                ui_kit::chip(ui, crate::llm::installer::gb(line.size), Tone::Neutral);
                ui_kit::chip(
                    ui,
                    if ready {
                        i18n.cs_installed()
                    } else {
                        i18n.cs_not_installed()
                    },
                    if ready { Tone::Success } else { Tone::Neutral },
                );
                if line.can_install() && ui.link(i18n.cs_download()).clicked() {
                    hub.ask_install(f);
                }
            });
            if f == Feature::QueryGemma4 {
                ui_kit::hint(ui, i18n.cs_reader_gemma_note());
            }
        }
        if picked {
            cfg.search.set_reader(reader);
            changed = true;
        }
        ui_kit::hint(ui, i18n.cs_read_questions_note());
        ui.separator();
        if let Some(root) = search_root() {
            ui_kit::hint(ui, format!("{}: {}", i18n.cs_index_place(), root.display()));
        }
        ui_kit::hint(ui, i18n.cs_limits());
        changed
    }

    fn own_model_ui(&mut self, ui: &mut egui::Ui, cfg: &mut AppConfig, i18n: &I18n) -> bool {
        let mut changed = false;
        egui::CollapsingHeader::new(i18n.cs_own_model())
            .id_salt("aifm-own-embed-model")
            .show(ui, |ui| {
                ui_kit::hint(ui, i18n.cs_own_model_note());
                let m = self.own.get_or_insert_with(|| EmbedModel {
                    id: String::new(),
                    file: Some(PathBuf::new()),
                    ..EmbedModel::default()
                });
                egui::Grid::new("aifm-own-embed-grid")
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label(i18n.cs_field_name());
                        ui.text_edit_singleline(&mut m.label);
                        ui.end_row();
                        ui.label(i18n.cs_field_file());
                        let mut path = m
                            .file
                            .as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_default();
                        if ui.text_edit_singleline(&mut path).changed() {
                            m.file = Some(PathBuf::from(path.trim()));
                        }
                        ui.end_row();
                        ui.label(i18n.cs_field_query_prefix());
                        ui.text_edit_singleline(&mut m.query_prefix);
                        ui.end_row();
                        ui.label(i18n.cs_field_document_prefix());
                        ui.text_edit_singleline(&mut m.document_prefix);
                        ui.end_row();
                        ui.label(i18n.cs_field_context());
                        ui.add(egui::DragValue::new(&mut m.context).range(
                            crate::llm::launch::MIN_CONTEXT..=crate::llm::launch::MAX_CONTEXT,
                        ));
                        ui.end_row();
                        ui.label(i18n.cs_field_dim());
                        ui.add(egui::DragValue::new(&mut m.dim).range(1..=8192));
                        ui.end_row();
                        let pooling = i18n.cs_field_pooling();
                        let pooling_label = ui.label(pooling);
                        let shown = m.pooling.clone().unwrap_or_else(|| "-".into());
                        let pooling_box = egui::ComboBox::from_id_salt("aifm-own-embed-pooling")
                            .selected_text(shown)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut m.pooling, None, "-");
                                for p in crate::llm::launch::POOLINGS {
                                    ui.selectable_value(&mut m.pooling, Some(p.to_string()), p);
                                }
                            });
                        let _ = crate::ui_kit::labelled_by(
                            pooling_box.response,
                            pooling_label.id,
                            pooling,
                        );
                        ui.end_row();
                    });
                m.id = own_id(&m.label, &cfg.search.embed_models);
                let problem = m.problem().or_else(|| {
                    m.label
                        .trim()
                        .is_empty()
                        .then(|| i18n.cs_field_name().to_string())
                });
                let mut add = false;
                ui.horizontal_wrapped(|ui| {
                    add = ui
                        .add_enabled(problem.is_none(), egui::Button::new(i18n.cs_add()))
                        .clicked();
                    if let Some(p) = &problem {
                        ui_kit::hint(ui, p.as_str());
                    }
                });
                if add {
                    let mut m = m.clone();
                    m.label = m.label.trim().to_string();
                    cfg.search.embed_models.push(m);
                    self.own = None;
                    changed = true;
                }
            });
        changed
    }

    fn dictionary_ui(&mut self, ui: &mut egui::Ui, layout: Option<Layout>, i18n: &I18n) {
        if let Some(job) = &self.dict_job {
            let done = job.lock().unwrap_or_else(|p| p.into_inner()).take();
            if let Some(r) = done {
                self.message = r.err();
                self.dict_job = None;
            }
        }
        let Some(layout) = layout else {
            return;
        };
        let installed = kodic::installed(&layout).is_some();
        ui.horizontal_wrapped(|ui| {
            ui.label(egui::RichText::new(i18n.cs_dictionary()).strong());
            ui_kit::chip(
                ui,
                if installed {
                    i18n.cs_installed()
                } else {
                    i18n.cs_not_installed()
                },
                if installed {
                    Tone::Success
                } else {
                    Tone::Neutral
                },
            );
            if self.dict_job.is_some() {
                ui.add(egui::Spinner::new());
                ui_kit::hint(ui, i18n.cs_working());
                ui.ctx().request_repaint_after(Duration::from_millis(250));
            } else if installed {
                if ui.small_button(i18n.cs_remove()).clicked() {
                    self.start(layout.clone(), ui.ctx(), false);
                }
            } else if ui.small_button(i18n.cs_download()).clicked() {
                self.start(layout.clone(), ui.ctx(), true);
            }
        });
        ui_kit::hint(ui, i18n.cs_dictionary_note());
        if let Some(m) = &self.message {
            ui_kit::toned(ui, m.as_str(), Tone::Danger);
        }
    }

    fn start(&mut self, layout: Layout, ctx: &egui::Context, install: bool) {
        let job: Job = Arc::default();
        self.dict_job = Some(job.clone());
        self.message = None;
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let r = if install {
                let fetcher = crate::llm::fetch::Fetcher::new();
                kodic::install(&layout, &fetcher, &crate::llm::fetch::Control::default())
                    .map(|_| ())
            } else {
                kodic::remove(&layout)
            };
            *job.lock().unwrap_or_else(|p| p.into_inner()) = Some(r);
            ctx.request_repaint();
        });
    }
}

/// An id for a model the user adds: from its name, unique in `models`.
fn own_id(label: &str, models: &[EmbedModel]) -> String {
    let base: String = label
        .trim()
        .chars()
        .map(|c| {
            if c.is_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(40)
        .collect();
    let base = format!("own-{}", base.trim_matches('-'));
    let mut id = base.clone();
    let mut n = 2;
    while models.iter().any(|m| m.id == id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

// Clicks that asked to try the already selected model again. The settings
// screen counts them, so a test can see the call site and not only this helper.
#[cfg(test)]
thread_local! {
    static MODEL_RECLICKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Clicking the meaning-search model that is already selected tries it again
/// after it failed for good. `selected` is the id from before the radio button
/// runs. A click that selects a different model does not retry here: that
/// change retries on its own when the choice actually changes.
fn same_model_picked_again(selected: &str, row: &str, clicked: bool) -> bool {
    selected == row && clicked
}

/// The name of a question reader in the settings.
fn reader_label(f: Feature) -> &'static str {
    match f {
        Feature::QueryGemma4 => "Gemma 4 E4B (Q4_K_M)",
        _ => "Qwen3-4B-Instruct-2507 (Q4_K_M)",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::search::models::QWEN3_ID;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn this_folder_includes_a_hit_in_a_subfolder() {
        let root = Path::new("/docs");
        assert!(hit_in_this_folder(Path::new("/docs/a.txt"), root));
        assert!(hit_in_this_folder(Path::new("/docs/sub/a.txt"), root));
        assert!(!hit_in_this_folder(Path::new("/other/a.txt"), root));
        assert!(!hit_in_this_folder(Path::new("/docs-extra/a.txt"), root));
    }

    /// `C:\a` does not contain `C:\ab`, and a trailing separator agrees.
    #[test]
    fn a_shorter_folder_name_is_not_a_prefix_and_a_trailing_separator_agrees() {
        let root = PathBuf::from("C:").join("a");
        let under = root.join("file.txt");
        let neighbor = PathBuf::from("C:").join("ab").join("file.txt");
        assert!(hit_in_this_folder(&under, &root));
        assert!(
            !hit_in_this_folder(&neighbor, &root),
            "C:\\a must not match C:\\ab"
        );
        let mut trailing = root.clone().into_os_string();
        trailing.push(std::path::MAIN_SEPARATOR_STR);
        let trailing = PathBuf::from(trailing);
        assert_eq!(
            hit_in_this_folder(&under, &root),
            hit_in_this_folder(&under, &trailing),
            "a trailing separator changed whether the file is in the folder"
        );
        assert_eq!(
            hit_in_this_folder(&neighbor, &root),
            hit_in_this_folder(&neighbor, &trailing)
        );
    }

    #[test]
    fn own_models_get_unique_ids_from_their_names() {
        let mut models = crate::search::models::builtin_models();
        assert_eq!(own_id(" My Model ", &models), "own-my-model");
        models.push(EmbedModel {
            id: "own-my-model".into(),
            ..EmbedModel::default()
        });
        assert_eq!(own_id("my model", &models), "own-my-model-2");
        assert_eq!(own_id("", &models), "own-");
    }

    #[test]
    fn picking_the_model_again_is_what_tries_a_failed_one() {
        assert!(same_model_picked_again("a", "a", true));
        assert!(!same_model_picked_again("a", "a", false));
        // A different row is not a re-pick. `true && clicked` would say it is.
        assert!(!same_model_picked_again("a", "b", true));
        assert!(!same_model_picked_again("a", "b", false));
    }

    /// The settings screen, not only the helper: clicking another model's row
    /// does not try the selected one again (히나타, PR #38).
    #[test]
    fn clicking_a_different_model_does_not_try_it_again() {
        use crate::config::Language;
        let tmp = tempfile::tempdir().unwrap();
        let mut hub = ModelInstallerHub::new(Some(Layout::new(tmp.path().join("data"))));
        let mut cfg = AppConfig::default();
        cfg.search.ensure_builtins();
        cfg.search.embed_model = EGEMMA2_ID.into();
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let i18n = I18n::new(Language::Korean);
        let mut settings = SearchSettings::default();

        let radios = model_radios(&mut settings, &mut cfg, &mut hub, &i18n, &ctx);
        let gemma = radios
            .iter()
            .find(|(name, _)| name.contains("EmbeddingGemma"))
            .map(|(_, id)| *id)
            .expect("gemma row");
        let qwen = radios
            .iter()
            .find(|(name, _)| name.contains("Qwen3-Embedding"))
            .map(|(_, id)| *id)
            .expect("qwen row");

        MODEL_RECLICKS.with(|n| n.set(0));
        click_radio(&mut settings, &mut cfg, &mut hub, &i18n, &ctx, qwen);
        assert_eq!(
            MODEL_RECLICKS.with(|n| n.get()),
            0,
            "a different row is not tried again"
        );
        assert_eq!(cfg.search.embed_model, QWEN3_ID);

        cfg.search.embed_model = EGEMMA2_ID.into();
        MODEL_RECLICKS.with(|n| n.set(0));
        click_radio(&mut settings, &mut cfg, &mut hub, &i18n, &ctx, gemma);
        assert_eq!(
            MODEL_RECLICKS.with(|n| n.get()),
            1,
            "the selected row is tried again"
        );
        assert_eq!(cfg.search.embed_model, EGEMMA2_ID);
    }

    fn show_settings(
        settings: &mut SearchSettings,
        cfg: &mut AppConfig,
        hub: &mut ModelInstallerHub,
        i18n: &I18n,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        time: f64,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            time: Some(time),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = settings.ui(ui, cfg, hub, i18n);
            });
        })
    }

    fn model_radios(
        settings: &mut SearchSettings,
        cfg: &mut AppConfig,
        hub: &mut ModelInstallerHub,
        i18n: &I18n,
        ctx: &egui::Context,
    ) -> Vec<(String, egui::accesskit::NodeId)> {
        let out = show_settings(settings, cfg, hub, i18n, ctx, vec![], 1.0);
        let update = out
            .platform_output
            .accesskit_update
            .expect("AccessKit is on");
        update
            .nodes
            .iter()
            .filter_map(|(id, n)| {
                (n.role() == egui::accesskit::Role::RadioButton)
                    .then(|| n.name().map(|name| (name.to_string(), *id)))
                    .flatten()
            })
            .collect()
    }

    /// A screen-reader activation of the radio. That is the same `clicked` the
    /// settings row uses to decide whether to try the model again.
    fn click_radio(
        settings: &mut SearchSettings,
        cfg: &mut AppConfig,
        hub: &mut ModelInstallerHub,
        i18n: &I18n,
        ctx: &egui::Context,
        target: egui::accesskit::NodeId,
    ) {
        show_settings(
            settings,
            cfg,
            hub,
            i18n,
            ctx,
            vec![egui::Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::Default,
                    target,
                    data: None,
                },
            )],
            2.0,
        );
    }

    #[test]
    fn meaning_search_needs_the_local_route_and_an_installed_model() {
        let tmp = tempfile::tempdir().unwrap();
        let mut hub = ModelInstallerHub::new(Some(Layout::new(tmp.path().to_path_buf())));
        let gguf = tmp.path().join("m.gguf");
        std::fs::write(&gguf, crate::gguf::minimal_header(3)).unwrap();
        let mut cfg = AppConfig::default();
        cfg.search.embed_models.push(EmbedModel {
            id: "own-m".into(),
            file: Some(gguf.clone()),
            ..EmbedModel::default()
        });
        cfg.search.embed_model = "own-m".into();
        // Off: nothing.
        assert_eq!(Want::of(&cfg, &mut hub).model, None);
        cfg.ai.set_route(AiFeature::Embed, FeatureRoute::Local);
        assert_eq!(Want::of(&cfg, &mut hub).model.unwrap().id, "own-m");
        // A pinned model that is not installed: nothing.
        cfg.search.embed_model = EGEMMA2_ID.into();
        assert_eq!(Want::of(&cfg, &mut hub).model, None);
        // The question reader too needs its model.
        cfg.search.set_reader(Some(Feature::QueryGemma4));
        assert_eq!(Want::of(&cfg, &mut hub).reader, None);
        // A missing file: nothing.
        cfg.search.embed_model = "own-m".into();
        std::fs::remove_file(&gguf).unwrap();
        assert_eq!(Want::of(&cfg, &mut hub).model, None);
        // No local AI (emergency mode): nothing.
        let mut none = ModelInstallerHub::new(None);
        assert_eq!(Want::of(&cfg, &mut none).model, None);
    }

    fn sample_answer(id: u64) -> Answer {
        Answer {
            id,
            question: "고양이".into(),
            intent: crate::search::query::SearchIntent::default(),
            hits: Vec::new(),
            meaning: Meaning::Off,
            by_model: Default::default(),
            reading: true,
            took: Duration::ZERO,
            query_vector: None,
        }
    }

    fn engine_for(root: &Path, search: &Path, models: Arc<dyn engine::Models>) -> Engine {
        Engine::start(
            engine::Settings {
                root: root.to_path_buf(),
                search_root: search.to_path_buf(),
                dictionary: None,
                model: None,
                read_questions: false,
            },
            models,
            Arc::new(|| {}),
        )
    }

    /// Closing the search forgets the tab on that folder's engine only, and
    /// clears the result a later open would have shown.
    #[test]
    fn ending_a_tab_forgets_it_on_its_folder_and_clears_the_result() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("docs");
        let other = tmp.path().join("other");
        let search = tmp.path().join("search");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::create_dir_all(&search).unwrap();
        let models: Arc<dyn engine::Models> = Arc::new(NoModels);
        let here = engine_for(&docs, &search, models.clone());
        let there = engine_for(&other, &search, models);
        here.search(3, "고양이", 7);
        there.search(3, "고양이", 7);
        assert_eq!(here.latest_id(7), Some(3));
        assert_eq!(there.latest_id(7), Some(3));
        let mut cs = ContentSearch::default();
        cs.engines.push((Instant::now(), here));
        cs.engines.push((Instant::now(), there));
        cs.tabs.insert(
            7,
            TabSearch {
                on: true,
                question: "고양이".into(),
                root: docs.clone(),
                current: Some(3),
                searching: true,
                answer: Some(sample_answer(3)),
                editing: Some(Pick::Sort),
                word: "말고".into(),
                ask_again: false,
            },
        );
        cs.end_tab(7);
        assert!(!cs.tabs.contains_key(&7), "the closed tab stays in the map");
        let latest = |root: &Path| {
            cs.engines
                .iter()
                .find(|(_, e)| e.root() == root)
                .unwrap()
                .1
                .latest_id(7)
        };
        assert_eq!(latest(&docs), None, "the folder's engine still has the tab");
        assert_eq!(
            latest(&other),
            Some(3),
            "another folder's engine was forgotten"
        );
    }

    /// "Use this folder" forgets the previous engine and does not keep the old
    /// result, and search stays on at the new folder.
    #[test]
    fn moving_the_folder_forgets_the_previous_engine() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("docs");
        let other = tmp.path().join("other");
        let search = tmp.path().join("search");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::create_dir_all(&search).unwrap();
        let models: Arc<dyn engine::Models> = Arc::new(NoModels);
        let here = engine_for(&docs, &search, models.clone());
        let there = engine_for(&other, &search, models);
        here.search(4, "예산", 8);
        there.search(4, "예산", 8);
        let mut cs = ContentSearch::default();
        cs.engines.push((Instant::now(), here));
        cs.engines.push((Instant::now(), there));
        cs.tabs.insert(
            8,
            TabSearch {
                on: true,
                question: "예산".into(),
                root: docs.clone(),
                current: Some(4),
                searching: true,
                answer: Some(sample_answer(4)),
                editing: Some(Pick::Add),
                word: "말고".into(),
                ask_again: false,
            },
        );
        cs.use_folder(8, &other);
        let t = &cs.tabs[&8];
        assert!(t.on);
        assert_eq!(t.root, other);
        assert_eq!(t.question, "예산");
        assert_eq!(t.word, "말고");
        assert!(t.current.is_none());
        assert!(t.answer.is_none());
        assert!(!t.searching);
        assert!(t.editing.is_none());
        assert!(t.ask_again, "a question did not ask to search again");
        let latest = |root: &Path| {
            cs.engines
                .iter()
                .find(|(_, e)| e.root() == root)
                .unwrap()
                .1
                .latest_id(8)
        };
        assert_eq!(latest(&docs), None, "the previous engine still has the tab");
        assert_eq!(
            latest(&other),
            Some(4),
            "the folder being opened was forgotten"
        );
    }

    /// A closed tab leaves the map. Another tab's entry stays. Ending a tab
    /// that was never there removes nothing.
    #[test]
    fn ending_a_tab_drops_its_entry() {
        let mut cs = ContentSearch::default();
        cs.tabs.insert(
            7,
            TabSearch {
                on: true,
                question: "고양이".into(),
                root: PathBuf::from("/docs"),
                current: Some(3),
                searching: true,
                answer: Some(sample_answer(3)),
                editing: Some(Pick::Sort),
                word: "말고".into(),
                ask_again: false,
            },
        );
        cs.tabs.insert(
            8,
            TabSearch {
                on: true,
                question: "예산".into(),
                ..TabSearch::default()
            },
        );
        cs.end_tab(7);
        assert!(!cs.tabs.contains_key(&7), "the closed tab stays in the map");
        let other = &cs.tabs[&8];
        assert!(other.on);
        assert_eq!(other.question, "예산");
        cs.end_tab(7);
        assert!(cs.tabs.contains_key(&8), "another tab was removed");
    }

    /// Switching a tab that has no search does not create one.
    #[test]
    fn moving_a_tab_that_has_no_search_does_not_start_one() {
        let mut cs = ContentSearch::default();
        cs.use_folder(3, Path::new("/other"));
        assert!(!cs.tabs.contains_key(&3));
    }

    /// "Use this folder" needs both a different folder and a click.
    /// `||` would accept either, and `==` would accept the same folder.
    #[test]
    fn use_this_folder_needs_a_different_folder_and_a_click() {
        let here = Path::new("/docs");
        let there = Path::new("/other");
        assert!(folder_is_different(there, here));
        assert!(!folder_is_different(here, here));
        assert!(use_offered_folder(true, true));
        // Not clicked: `||` would still switch.
        assert!(!use_offered_folder(true, false));
        // Same folder: `||` would switch on the click alone.
        assert!(!use_offered_folder(false, true));
        assert!(!use_offered_folder(false, false));
    }

    /// The dictionary hint is the missing case. Dropping `!` shows it when a
    /// dictionary is installed.
    #[test]
    fn the_dictionary_hint_shows_only_when_there_is_no_dictionary() {
        assert!(dictionary_missing(false));
        assert!(!dictionary_missing(true));
    }

    /// The model hint is the missing case. Dropping `!` shows it when a model
    /// is selected.
    #[test]
    fn the_model_hint_shows_only_when_meaning_search_has_no_model() {
        assert!(meaning_model_missing(false));
        assert!(!meaning_model_missing(true));
    }

    /// A tab whose search is on, in `docs`, with an engine for `docs` and for
    /// `other`. The new folder's engine does not hold the tab yet.
    fn ready_to_move(question: &str) -> (tempfile::TempDir, ContentSearch, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("docs");
        let other = tmp.path().join("other");
        let search = tmp.path().join("search");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::create_dir_all(&search).unwrap();
        let models: Arc<dyn engine::Models> = Arc::new(NoModels);
        let here = engine_for(&docs, &search, models.clone());
        let there = engine_for(&other, &search, models);
        if !question.trim().is_empty() {
            here.search(4, question, 8);
        }
        let mut cs = ContentSearch::default();
        cs.engines.push((Instant::now(), here));
        cs.engines.push((Instant::now(), there));
        cs.tabs.insert(
            8,
            TabSearch {
                on: true,
                question: question.into(),
                root: docs.clone(),
                current: (!question.trim().is_empty()).then_some(4),
                searching: !question.trim().is_empty(),
                ..TabSearch::default()
            },
        );
        (tmp, cs, docs, other)
    }

    fn latest_on(cs: &ContentSearch, root: &Path, tab: u64) -> Option<u64> {
        cs.engines
            .iter()
            .find(|(_, e)| e.root() == root)
            .unwrap()
            .1
            .latest_id(tab)
    }

    /// Changing folders forgets the old engine and does not search the new one.
    #[test]
    fn changing_the_folder_does_not_search_by_itself() {
        let (_tmp, mut cs, docs, other) = ready_to_move("예산");
        cs.use_folder(8, &other);
        let t = &cs.tabs[&8];
        assert!(t.current.is_none(), "a search id was kept");
        assert!(!t.searching, "a search started");
        assert_eq!(
            latest_on(&cs, &docs, 8),
            None,
            "the previous engine still has the tab"
        );
        assert_eq!(
            latest_on(&cs, &other, 8),
            None,
            "the new folder was searched"
        );
        assert_eq!(cs.engines.len(), 2, "a new engine was started");
    }

    /// The prompt is offered for a real question, and not for a blank one.
    #[test]
    fn the_prompt_is_set_only_when_there_was_a_query() {
        let (_tmp, mut cs, _, other) = ready_to_move("예산");
        cs.use_folder(8, &other);
        assert!(cs.tabs[&8].ask_again, "a question did not ask");
        let (_tmp, mut cs, _, other) = ready_to_move("");
        cs.use_folder(8, &other);
        assert!(!cs.tabs[&8].ask_again, "an empty question asked");
        let (_tmp, mut cs, _, other) = ready_to_move("  ");
        cs.use_folder(8, &other);
        assert!(!cs.tabs[&8].ask_again, "a blank question asked");
    }

    /// Yes runs the same question on the new folder's engine and hides the prompt.
    #[test]
    fn accepting_the_prompt_searches_the_new_folder() {
        let (_tmp, mut cs, docs, other) = ready_to_move("예산");
        cs.use_folder(8, &other);
        assert!(cs.tabs[&8].ask_again);
        let ctx = egui::Context::default();
        cs.search_again(8, &ctx);
        assert!(!cs.tabs[&8].ask_again, "the prompt stayed");
        assert_eq!(
            latest_on(&cs, &docs, 8),
            None,
            "the previous engine was searched"
        );
        let id = latest_on(&cs, &other, 8);
        assert!(id.is_some(), "the new folder was not searched");
        assert_eq!(cs.tabs[&8].current, id);
        assert!(cs.tabs[&8].searching);
        assert_eq!(cs.tabs[&8].question, "예산");
    }

    /// No hides the prompt and leaves the new folder unsearched.
    #[test]
    fn dismissing_the_prompt_does_not_search() {
        let (_tmp, mut cs, _, other) = ready_to_move("예산");
        cs.use_folder(8, &other);
        assert!(cs.tabs[&8].ask_again);
        cs.dismiss_search_again(8);
        assert!(!cs.tabs[&8].ask_again, "the prompt stayed");
        assert!(cs.tabs[&8].current.is_none(), "a search started");
        assert!(!cs.tabs[&8].searching);
        assert_eq!(
            latest_on(&cs, &other, 8),
            None,
            "the new folder was searched"
        );
        assert_eq!(cs.tabs[&8].root, other);
        assert_eq!(cs.tabs[&8].question, "예산");
    }

    /// Closing the tab drops its prompt. Another tab's prompt stays.
    #[test]
    fn ending_a_tab_clears_the_search_again_prompt() {
        let (_tmp, mut cs, _, other) = ready_to_move("예산");
        cs.use_folder(8, &other);
        assert!(cs.tabs[&8].ask_again);
        cs.tabs.insert(
            9,
            TabSearch {
                on: true,
                question: "다른".into(),
                ask_again: true,
                ..TabSearch::default()
            },
        );
        cs.end_tab(8);
        assert!(
            !cs.tabs.get(&8).is_some_and(|t| t.ask_again),
            "the prompt stays after the tab closes"
        );
        assert!(cs.tabs[&9].ask_again, "another tab's prompt was cleared");
    }

    /// Enter in the question box searches through [`ContentSearch::ask`].
    /// The folder-change prompt has to go, or its button runs that search again.
    #[test]
    fn asking_clears_the_search_again_prompt() {
        let (_tmp, mut cs, docs, other) = ready_to_move("예산");
        cs.use_folder(8, &other);
        assert!(cs.tabs[&8].ask_again, "the prompt was not offered");
        let ctx = egui::Context::default();
        cs.ask(8, &ctx);
        assert!(
            !cs.tabs[&8].ask_again,
            "the prompt stayed after the question was searched"
        );
        assert_eq!(
            latest_on(&cs, &docs, 8),
            None,
            "the previous folder was searched"
        );
        let id = latest_on(&cs, &other, 8);
        assert!(id.is_some(), "the question was not searched");
        assert_eq!(cs.tabs[&8].current, id);
        assert!(cs.tabs[&8].searching);
        assert_eq!(cs.tabs[&8].question, "예산");
    }

    fn panel_names(cs: &mut ContentSearch, dir: &Path, i18n: &I18n) -> Vec<String> {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 600.0),
            )),
            time: Some(1.0),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut scope = crate::search::models::SearchScope::ThisFolder;
                let _ = cs.panel(ui, 8, dir, &mut scope, i18n);
            });
        });
        let update = out
            .platform_output
            .accesskit_update
            .expect("AccessKit is on");
        update
            .nodes
            .iter()
            .filter_map(|(_, n)| n.name().map(|name| name.to_string()))
            .collect()
    }

    /// The folder-change line and its buttons follow the app language.
    /// Hard-coded Korean would still show on the English panel.
    #[test]
    fn the_english_panel_does_not_ask_in_korean() {
        let (_tmp, mut cs, _, other) = ready_to_move("예산");
        cs.use_folder(8, &other);
        assert!(cs.tabs[&8].ask_again);
        let en = I18n::new(crate::config::Language::English);
        let names = panel_names(&mut cs, &other, &en);
        for text in [
            en.cs_search_again_prompt(),
            en.cs_search_again_yes(),
            en.cs_search_again_no(),
        ] {
            assert!(
                names.iter().any(|n| n == text),
                "english panel is missing {text:?}: {names:?}"
            );
        }
        let ko = I18n::new(crate::config::Language::Korean);
        for text in [
            ko.cs_search_again_prompt(),
            ko.cs_search_again_yes(),
            ko.cs_search_again_no(),
        ] {
            assert!(
                names.iter().all(|n| n != text),
                "english panel shows {text:?}: {names:?}"
            );
        }
    }

    fn press_toggle(
        cs: &mut ContentSearch,
        tab: u64,
        dir: &Path,
        i18n: &I18n,
        ctx: &egui::Context,
        time: f64,
    ) {
        ctx.enable_accesskit();
        let frame = |cs: &mut ContentSearch, events: Vec<egui::Event>, time: f64| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 200.0),
                )),
                time: Some(time),
                events,
                ..Default::default()
            };
            ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let _ = cs.toggle(ui, tab, dir, i18n);
                });
            })
        };
        let out = frame(cs, vec![], time);
        let update = out
            .platform_output
            .accesskit_update
            .expect("AccessKit is on");
        let label = i18n.cs_toggle();
        let target = update
            .nodes
            .iter()
            .find_map(|(id, n)| n.name().is_some_and(|name| name == label).then_some(*id))
            .unwrap_or_else(|| panic!("no toggle named {label:?}"));
        frame(
            cs,
            vec![egui::Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::Default,
                    target,
                    data: None,
                },
            )],
            time + 1.0,
        );
    }

    /// Turning the search switch off and on keeps the question being typed.
    /// Closing the file tab still drops the entry.
    #[test]
    fn turning_search_off_and_on_keeps_the_question() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("docs");
        let search = tmp.path().join("search");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::create_dir_all(&search).unwrap();
        let mut cs = ContentSearch::default();
        cs.start_search_for_test(8, &docs, &search);
        {
            let t = cs.tabs.get_mut(&8).unwrap();
            t.question = "여름 예산".into();
            t.answer = Some(sample_answer(1));
            t.editing = Some(Pick::Sort);
            t.ask_again = true;
        }
        cs.tabs.insert(
            9,
            TabSearch {
                on: true,
                question: "다른 탭".into(),
                ..TabSearch::default()
            },
        );
        assert!(cs.engine_holds(8));
        let i18n = I18n::new(crate::config::Language::English);
        let ctx = egui::Context::default();
        press_toggle(&mut cs, 8, &docs, &i18n, &ctx, 1.0);
        let off = cs
            .tabs
            .get(&8)
            .expect("turning search off dropped the entry");
        assert!(!off.on, "search stayed on");
        assert_eq!(off.question, "여름 예산", "the question was dropped");
        assert!(off.current.is_none(), "the old search id stayed");
        assert!(off.answer.is_none(), "the old result stayed");
        assert!(!off.searching);
        assert!(off.editing.is_none());
        assert!(!off.ask_again, "the prompt stayed while search was off");
        assert!(!cs.engine_holds(8), "the engine still holds the tab");
        assert_eq!(cs.tabs[&9].question, "다른 탭");
        assert!(cs.tabs[&9].on);
        press_toggle(&mut cs, 8, &docs, &i18n, &ctx, 10.0);
        let on = cs
            .tabs
            .get(&8)
            .expect("turning search on dropped the entry");
        assert!(on.on, "search stayed off");
        assert_eq!(
            on.question, "여름 예산",
            "turning search on cleared the question"
        );
        assert!(on.answer.is_none(), "the old result came back");
        assert_eq!(on.root, docs);
        assert_eq!(cs.tabs[&9].question, "다른 탭");
        cs.end_tab(8);
        assert!(!cs.keeps_tab(8), "closing the tab kept the entry");
        assert!(cs.keeps_tab(9), "another tab was removed");
    }

    /// A question read that blocks until it is stopped.
    struct HoldRead {
        in_flight: AtomicUsize,
        reads: AtomicUsize,
        finished: AtomicBool,
    }

    impl HoldRead {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                in_flight: AtomicUsize::new(0),
                reads: AtomicUsize::new(0),
                finished: AtomicBool::new(false),
            })
        }
    }

    impl Models for HoldRead {
        fn embed(&self, _: &EmbedModel, _: &[String], _: bool) -> Result<Vec<Vec<f32>>, String> {
            Err("no model".into())
        }

        fn read_question(&self, _: &ChatRequest, stop: &AtomicBool) -> Result<String, String> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            self.in_flight.fetch_add(1, Ordering::SeqCst);
            let end = Instant::now() + Duration::from_secs(5);
            while Instant::now() < end && !stop.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(10));
            }
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            self.finished.store(true, Ordering::SeqCst);
            // A successful payload. Turning search off must not show it.
            Ok(r#"{"date":"none","n":0,"month":0,"year":0,"kind":"none","sort":"newest","exclude":[]}"#.into())
        }
    }

    /// Turning the switch off while a question is being read stops that read.
    /// The typed question stays, a late answer is not shown, and turning the
    /// switch back on does not search again.
    #[test]
    fn turning_search_off_stops_the_question_read() {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("docs");
        let search = tmp.path().join("search");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::create_dir_all(&search).unwrap();
        let hold = HoldRead::new();
        let engine = Engine::start(
            Settings {
                root: docs.clone(),
                search_root: search,
                dictionary: None,
                model: None,
                read_questions: true,
            },
            hold.clone(),
            Arc::new(|| {}),
        );
        let mut cs = ContentSearch::default();
        cs.engines.push((Instant::now(), engine));
        cs.tabs.insert(
            8,
            TabSearch {
                on: true,
                question: "고양이 무거운 거".into(),
                root: docs.clone(),
                ..TabSearch::default()
            },
        );
        let ctx = egui::Context::default();
        cs.ask(8, &ctx);
        let until = Instant::now() + Duration::from_secs(5);
        while hold.in_flight.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < until, "the question read did not start");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(hold.reads.load(Ordering::SeqCst), 1);
        let i18n = I18n::new(crate::config::Language::English);
        let started = Instant::now();
        press_toggle(&mut cs, 8, &docs, &i18n, &ctx, 1.0);
        let off = &cs.tabs[&8];
        assert!(!off.on);
        assert_eq!(off.question, "고양이 무거운 거");
        assert!(off.answer.is_none());
        assert!(off.current.is_none());
        assert!(!off.searching);
        let until = started + Duration::from_secs(2);
        while !hold.finished.load(Ordering::SeqCst) {
            assert!(
                Instant::now() < until,
                "the question read was still running after the switch was turned off"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "stopping the read took {:?}",
            started.elapsed()
        );
        assert_eq!(hold.in_flight.load(Ordering::SeqCst), 0);
        let mut hub = ModelInstallerHub::new(None);
        let cfg = AppConfig::default();
        let until = Instant::now() + Duration::from_secs(1);
        while Instant::now() < until {
            cs.sync(&cfg, &mut hub);
            assert!(
                cs.tabs[&8].answer.is_none(),
                "a late answer was shown after the switch was turned off"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            cs.engines.len(),
            1,
            "collecting the late answer dropped the engine"
        );
        press_toggle(&mut cs, 8, &docs, &i18n, &ctx, 20.0);
        cs.sync(&cfg, &mut hub);
        let on = &cs.tabs[&8];
        assert!(on.on, "search stayed off");
        assert_eq!(on.question, "고양이 무거운 거");
        assert!(on.answer.is_none(), "turning search on showed an answer");
        assert!(on.current.is_none(), "turning search on started a search");
        assert!(!on.searching);
        assert_eq!(
            hold.reads.load(Ordering::SeqCst),
            1,
            "turning search on read the question again"
        );
    }

    /// Three engines are already open. Searching every indexed folder reads the
    /// other indexes without starting another engine.
    #[test]
    fn a_global_search_does_not_open_another_engine() {
        let tmp = tempfile::tempdir().unwrap();
        let search = tmp.path().join("search");
        let mut roots = Vec::new();
        for name in ["a", "b", "c", "d"] {
            let root = tmp.path().join(name);
            std::fs::create_dir(&root).unwrap();
            std::fs::write(root.join("note.txt"), format!("marker {name}")).unwrap();
            let dir = crate::search::index::folder_dir(&search, &root);
            let mut ix = crate::search::index::FolderIndex::open(&root, &dir, None).unwrap();
            let changes = ix.scan();
            for rel in changes.removed.iter().chain(&changes.changed) {
                ix.update(rel).unwrap();
            }
            ix.commit().unwrap();
            roots.push(root);
        }
        let mut cs = ContentSearch::default();
        for root in roots.iter().take(3) {
            cs.start_search_for_test(1, root, &search);
        }
        assert_eq!(cs.engine_count(), 3);
        let started = cs.engines_started();
        assert_eq!(started, 3);
        let current = roots[2].clone();
        let ix = crate::search::index::FolderIndex::open_read(
            &current,
            &crate::search::index::folder_dir(&search, &current),
            None,
            None,
            0,
        )
        .unwrap();
        let intent = crate::search::query::parse("marker", crate::search::query::today());
        let hits = ix.search(&intent, None, 50).unwrap();
        cs.tabs.insert(
            4,
            TabSearch {
                on: true,
                question: "marker".into(),
                root: current,
                current: Some(9),
                searching: false,
                answer: Some(Answer {
                    id: 9,
                    question: "marker".into(),
                    intent,
                    hits,
                    meaning: Meaning::Off,
                    by_model: Default::default(),
                    reading: false,
                    took: Duration::ZERO,
                    query_vector: None,
                }),
                editing: None,
                word: String::new(),
                ask_again: false,
            },
        );
        let view = cs.run_global_blocking(4).expect("the global search ran");
        assert_eq!(cs.engine_count(), MAX_ENGINES);
        assert!(cs.engine_count() <= MAX_ENGINES);
        assert_eq!(
            cs.engines_started(),
            started,
            "a global search started an engine"
        );
        assert!(view.finished);
        assert!(!view.cancelled);
        assert_eq!(view.opened, 3, "the current folder was opened again");
        assert_eq!(view.hits.len(), 4, "{:?}", view.hits);
        let mut sources: Vec<_> = view.hits.iter().map(|h| h.source.clone()).collect();
        sources.sort();
        let mut expected = roots.clone();
        expected.sort();
        assert_eq!(sources, expected);
    }

    /// A panic in the search thread marks the job finished instead of leaving
    /// it running with no result.
    #[test]
    fn a_panicking_search_thread_finishes_the_view() {
        let state = Arc::new(Mutex::new(GlobalView {
            done: 1,
            hits: Vec::new(),
            finished: false,
            ..GlobalView::default()
        }));
        let state2 = Arc::clone(&state);
        let handle = std::thread::Builder::new()
            .name("aifm-global-search".into())
            .spawn(move || {
                let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    panic!("search");
                }))
                .is_err();
                if panicked {
                    note_global_panic(&state2);
                }
            })
            .unwrap();
        handle.join().unwrap();
        let view = state.lock().unwrap();
        assert!(view.finished);
        assert!(view.panicked);
        assert!(view.current.is_none());
        assert_eq!(view.done, 1, "rows already published were wiped");
    }
}
