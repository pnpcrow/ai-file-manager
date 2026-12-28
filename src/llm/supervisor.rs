//! Runs the local `llama-server` (plan, sections 3.3, 3.4 and 3.8.5).
//!
//! One [`RuntimeSupervisor`] per data folder and process ([`for_layout`]). At most one
//! server runs at a time: asking for another role stops the current one (after its
//! requests finish, at most [`SupervisorConfig::swap_wait`]) and starts the new one.
//! Across processes `state/runtime.lock` keeps it to one: a process that cannot take
//! the lock gets [`RuntimeError::Busy`].
//!
//! A single long-lived thread owns the server process: it starts it (on Linux the
//! parent-death signal is tied to the starting thread), watches it every
//! [`SupervisorConfig::poll`], restarts it after a crash (1, 2, 4 s; three failures in
//! five minutes stop it as [`RuntimeState::Failed`] until "retry"), and ends it after
//! [`SupervisorConfig::stop_idle`] without use. Request threads only wait for it.
//!
//! The server listens on `127.0.0.1` at a free port, with a fresh 32-byte key passed in
//! `LLAMA_API_KEY`. Readiness is `/health`, then `/v1/models` with the key must list
//! the role's alias, which tells our server from another program on the same port.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::ai_connection::{
    endpoint_does_not_fit, AiEndpoint, AiError, Capabilities, ChatRequest, ConnectionTarget, Halt,
    OpenAiCompatClient, ThinkingOff,
};
use crate::i18n::I18n;

use crate::secrets::SecretString;

use super::child::{self, PidRecord};
use super::installer;
use super::launch::{self, EmbedChoice, ModelFile, NotReady, PurposePrefs, Role, ServerLaunch};
use super::lock::{RuntimeLock, RUNTIME_BUSY};
use super::manifest::Feature;
use super::store::{FileSet, InstalledState, Layout};

/// Builds the command for a launch, given its arguments. The default runs
/// [`ServerLaunch::exe`]; tests run a fake server instead.
pub type Launcher = Arc<dyn Fn(&ServerLaunch, &[String]) -> Command + Send + Sync>;

/// Lines of server output kept for the UI.
pub const LOG_TAIL_LINES: usize = 50;
/// The log file is moved to `runtime.log.1` when a server starts and it is larger.
const LOG_ROTATE_BYTES: u64 = 5 * 1024 * 1024;
/// Tries with a new port when the first one was taken in the meantime.
const PORT_TRIES: usize = 3;
/// How long to wait for the output of a server that exited while starting.
const OUTPUT_EOF_WAIT: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub struct SupervisorConfig {
    pub layout: Layout,
    pub launcher: Launcher,
    /// Longest wait for the model to load. Long, for big models on slow disks: the wait
    /// only asks `/health`, which uses none of the server's slots.
    pub load_timeout: Duration,
    /// `--sleep-idle-seconds`: the server drops the model from memory after this.
    pub sleep_idle_secs: u64,
    /// The process is ended this long after the last request.
    pub stop_idle: Duration,
    /// Longest wait for running requests before another role's server replaces this one.
    pub swap_wait: Duration,
    /// How often the process is checked.
    pub poll: Duration,
    /// How often `/health` is called while the server is ready.
    pub health_every: Duration,
    /// Waits before each restart after a crash; the last repeats.
    pub restart_backoff: Vec<Duration>,
    /// Failures counted within this window (for failed starts at least `max_failures` ×
    /// (`load_timeout` + `grace` + the last backoff), so hung loads add up too)...
    pub failure_window: Duration,
    /// ...that make a role [`RuntimeState::Failed`].
    pub max_failures: usize,
    /// Timeout of one request to the server.
    pub request_timeout: Duration,
    /// Time between `SIGTERM` and `SIGKILL` on Unix.
    pub grace: Duration,
    /// Longest wait for the one short request of the check after an update. It is sent
    /// only once the model has loaded (`/health` said 200), so it holds the server's one
    /// slot only this long. No answer by then: "still preparing" if the server showed
    /// signs of work (a `/health` answer, output) in that time, else stuck.
    pub check_timeout: Duration,
    /// Called on the supervisor thread at the points in [`Hook`]. Only tests set it, to
    /// hold a moment open or to make the thread fail there.
    #[doc(hidden)]
    pub test_hook: Option<Arc<dyn Fn(Hook) + Send + Sync>>,
}

/// Points on the supervisor thread where [`SupervisorConfig::test_hook`] is called.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hook {
    /// An idle stop was decided; the server is not ended yet.
    IdleStop,
    /// A regular check of a running server begins.
    Tick,
    /// A stop request was received and is not handled yet.
    StopAll,
    /// A server is about to be started; the state is already "starting".
    Start,
    /// A user-file server is about to read the stamp it will store. The launch
    /// was already planned, so the file was present then. Tests hide it here:
    /// the read can still miss it, which is the race a real start can lose.
    ReadStamp,
    /// A request for a server was received and is not handled yet.
    Ensure,
    /// The state is "stopping"; the server is not ended yet.
    Stopping,
}

impl SupervisorConfig {
    pub fn new(layout: Layout) -> Self {
        Self {
            layout,
            launcher: Arc::new(|launch, args| {
                let mut cmd = Command::new(&launch.exe);
                cmd.args(args);
                cmd
            }),
            load_timeout: Duration::from_secs(10 * 60),
            sleep_idle_secs: 300,
            stop_idle: Duration::from_secs(15 * 60),
            // Wait out a normal request (`request_timeout`) before another role
            // replaces the server. A shorter wait cut in-flight work.
            swap_wait: Duration::from_secs(120),
            poll: Duration::from_millis(200),
            health_every: Duration::from_secs(5),
            restart_backoff: vec![
                Duration::from_secs(1),
                Duration::from_secs(2),
                Duration::from_secs(4),
            ],
            failure_window: Duration::from_secs(5 * 60),
            max_failures: 3,
            request_timeout: Duration::from_secs(120),
            grace: Duration::from_secs(3),
            check_timeout: Duration::from_secs(30),
            test_hook: None,
        }
    }
}

/// What the UI shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeState {
    Stopped,
    Starting(Role),
    Ready(Role),
    /// It crashed and is started again shortly.
    Restarting(Role),
    /// A stop was asked for and the server is being ended.
    Stopping(Role),
    /// It failed too often; nothing is tried until "retry".
    Failed(Role),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeError {
    /// No feature for the role is installed. No server is started.
    NotInstalled(Role),
    /// Installed, but a file is missing or damaged.
    Broken(Role, String),
    /// Another app process runs the local AI (`state/runtime.lock`); its pid when
    /// known.
    Busy(Option<u32>),
    /// Gave up after repeated failures; "retry" clears it.
    Failed(Role, String),
    /// This start failed.
    Start(Role, String),
    /// Waited too long for the server.
    Timeout(Role),
    /// The model is still loading (or being checked); it goes on in the background.
    /// Only from [`RuntimeSupervisor::endpoint_within`].
    Preparing(Role),
    /// The app is closing.
    ShutDown,
    /// The user pressed "Unload all now" while the server for this request was being
    /// started (or checked).
    Unloaded(Role),
    /// The supervisor thread stopped after an internal error; "retry" starts it again.
    Internal(String),
}

impl RuntimeError {
    pub fn message(&self, lang: crate::config::Language) -> String {
        let role = match self {
            RuntimeError::NotInstalled(r)
            | RuntimeError::Broken(r, _)
            | RuntimeError::Failed(r, _)
            | RuntimeError::Start(r, _)
            | RuntimeError::Timeout(r)
            | RuntimeError::Preparing(r)
            | RuntimeError::Unloaded(r) => Some(r.label(lang)),
            _ => None,
        };
        match self {
            RuntimeError::NotInstalled(_) => crate::config::fill(lang, [
                    "로컬 {} 모델이 설치되어 있지 않습니다. [로컬 AI]에서 설치하세요.",
                    "The local {} model is not installed. Install it under [Local AI].",
                    "ローカルの {} モデルがインストールされていません。[ローカル AI] でインストールしてください。",
                    "本地 {} 模型尚未安装。请在 [本地 AI] 中安装。",
                    "El modelo local {} no está instalado. Instálelo en [IA local].",
                    "Das lokale {}-Modell ist nicht installiert. Installieren Sie es unter [Lokale KI].",
                ], &[&role.unwrap_or("")]),
            RuntimeError::Broken(_, why) => crate::config::fill(lang, [
                    "로컬 {} 모델 파일이 손상되었습니다({}). [로컬 AI]에서 다시 설치하세요.",
                    "The local {} model files are damaged ({}). Install it again under [Local AI].",
                    "ローカルの {} モデルファイルが壊れています ({})。[ローカル AI] で入れ直してください。",
                    "本地 {} 模型文件已损坏 ({})。请在 [本地 AI] 中重新安装。",
                    "Los archivos del modelo local {} están dañados ({}). Vuelva a instalarlo en [IA local].",
                    "Die Dateien des lokalen {}-Modells sind beschädigt ({}). Installieren Sie es unter [Lokale KI] erneut.",
                ], &[&role.unwrap_or(""), &why]),
            RuntimeError::Busy(pid) => super::lock::localize(
                &super::lock::runtime_busy(
                    pid.map(|pid| super::lock::RuntimeOwner {
                        pid,
                        instance: String::new(),
                    })
                    .as_ref(),
                ),
                lang,
            ),
            RuntimeError::Failed(_, why) => crate::config::fill(lang, [
                    "로컬 {} 서버가 계속 실패해 멈췄습니다: {}. [로컬 AI]에서 \"다시 시도\"를 누르세요.",
                    "The local {} server kept failing and was stopped: {}. Press \"Retry\" under [Local AI].",
                    "ローカルの {} サーバーが失敗を重ねて止まりました: {}。[ローカル AI] で「再試行」を押してください。",
                    "本地 {} 服务器反复失败后已停止: {}。请在 [本地 AI] 中按“重试”。",
                    "El servidor local {} siguió fallando y se detuvo: {}. Pulse «Reintentar» en [IA local].",
                    "Der lokale {}-Server ist nach wiederholten Fehlern stehen geblieben: {}. Drücken Sie „Erneut versuchen“ unter [Lokale KI].",
                ], &[&role.unwrap_or(""), &why]),
            RuntimeError::Start(_, why) => crate::config::fill(lang, [
                    "로컬 {} 서버를 시작하지 못했습니다: {}",
                    "Could not start the local {} server: {}",
                    "ローカルの {} サーバーを開始できませんでした: {}",
                    "未能启动本地 {} 服务器: {}",
                    "No se pudo iniciar el servidor local {}: {}",
                    "Der lokale {}-Server konnte nicht gestartet werden: {}",
                ], &[&role.unwrap_or(""), &why]),
            RuntimeError::Timeout(_) => crate::config::fill(lang, [
                    "로컬 {} 서버가 제때 준비되지 않았습니다.",
                    "The local {} server did not get ready in time.",
                    "ローカルの {} サーバーが時間内に準備できませんでした。",
                    "本地 {} 服务器没有及时就绪。",
                    "El servidor local {} no estuvo listo a tiempo.",
                    "Der lokale {}-Server war nicht rechtzeitig bereit.",
                ], &[&role.unwrap_or("")]),
            RuntimeError::Preparing(_) => crate::config::fill(lang, [
                    "⏳ 로컬 {} 모델 준비 중입니다. 잠시 뒤 다시 시도하세요.",
                    "⏳ The local {} model is getting ready. Try again in a moment.",
                    "⏳ ローカルの {} モデルを準備しています。しばらくしてからもう一度試してください。",
                    "⏳ 正在准备本地 {} 模型。请稍后再试。",
                    "⏳ El modelo local {} se está preparando. Inténtelo de nuevo dentro de un momento.",
                    "⏳ Das lokale {}-Modell wird vorbereitet. Versuchen Sie es gleich noch einmal.",
                ], &[&role.unwrap_or("")]),
            RuntimeError::ShutDown => lang
                .pick([
                    "앱을 닫는 중입니다.",
                    "The app is closing.",
                    "アプリを閉じています。",
                    "正在关闭应用。",
                    "La aplicación se está cerrando.",
                    "Die App wird geschlossen.",
                ])
                .to_string(),
            RuntimeError::Unloaded(_) => crate::config::fill(lang, [
                    "\"지금 모두 내리기\"로 로컬 {} 모델을 올리던 중에 내려, 이 요청을 끝냈습니다. 다음에 쓸 때 다시 올립니다.",
                    "The local {} model was unloaded (\"Unload all now\") while it was loading, so this request was ended. It is loaded again when next used.",
                    "「今すぐすべて降ろす」で、ローカルの {} モデルを読み込んでいる途中に降ろしたため、この要求は終わりました。次に使うときにまた読み込みます。",
                    "在加载本地 {} 模型时按了“立即全部卸载”，所以这次请求结束了。下次使用时会重新加载。",
                    "El modelo local {} se descargó («Descargar todo ahora») mientras se cargaba, así que esta solicitud terminó. Se vuelve a cargar la próxima vez.",
                    "Das lokale {}-Modell wurde während des Ladens entladen („Jetzt alles entladen“), daher endete diese Anfrage. Es wird beim nächsten Gebrauch wieder geladen.",
                ], &[&role.unwrap_or("")]),
            RuntimeError::Internal(why) => crate::config::fill(lang, [
                    "로컬 AI 관리 기능이 내부 오류로 멈췄습니다: {}. 서버는 끝냈습니다. [로컬 AI]에서 \"다시 시도\"를 누르세요.",
                    "The local AI manager stopped after an internal error: {}. Its server was ended. Press \"Retry\" under [Local AI].",
                    "ローカル AI の管理機能が内部エラーで止まりました: {}。サーバーは終了しました。[ローカル AI] で「再試行」を押してください。",
                    "本地 AI 管理功能因内部错误停止: {}。服务器已结束。请在 [本地 AI] 中按“重试”。",
                    "El gestor de IA local se detuvo por un error interno: {}. Su servidor terminó. Pulse «Reintentar» en [IA local].",
                    "Die lokale KI-Verwaltung ist nach einem internen Fehler stehen geblieben: {}. Der Server wurde beendet. Drücken Sie „Erneut versuchen“ unter [Lokale KI].",
                ], &[&why]),
        }
    }
}

/// A one-time message about something the supervisor did on its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    /// The check after an update failed, so the previous version is used again.
    UpdateRolledBack(Feature),
    /// The check after an update failed and going back failed too.
    UpdateCheckFailed(Feature, String),
    /// The updated version has not answered its check yet but is working; it is used
    /// and checked again at its next start.
    UpdateStillPreparing(Feature),
    /// The server said the probe's address does not fit this model. The server is
    /// kept; it is not stopped and started again.
    EndpointMismatch,
}

impl Notice {
    pub fn message(&self, lang: crate::config::Language) -> String {
        self.text(&I18n::new(lang))
    }

    pub fn text(&self, i18n: &I18n) -> String {
        let lang = i18n.lang;
        match self {
            Notice::UpdateRolledBack(f) => crate::config::fill(lang, [
                    "⚠ {} 업데이트 후 확인에 실패해 이전 판으로 되돌렸습니다.",
                    "⚠ {} failed its check after the update; the previous version is used again.",
                    "⚠ {} は更新後の確認に失敗したため、前の版に戻しました。",
                    "⚠ {} 更新后检查失败，已退回上一版。",
                    "⚠ {} no pasó la comprobación tras la actualización; se vuelve a usar la versión anterior.",
                    "⚠ {} hat die Prüfung nach dem Update nicht bestanden; die vorherige Fassung wird wieder verwendet.",
                ], &[&f.label(lang)]),
            Notice::UpdateStillPreparing(f) => crate::config::fill(lang, [
                    "⏳ 업데이트한 {}이(가) 아직 준비 중입니다(첫 답이 늦습니다). 새 판을 그대로 쓰고, 다음에 켤 때 다시 확인합니다.",
                    "⏳ The updated {} is still preparing (its first answer is slow). The new version is used and checked again at its next start.",
                    "⏳ 更新した {} はまだ準備中です（最初の答えが遅いです）。新しい版のまま使い、次に起動するときもう一度確認します。",
                    "⏳ 更新后的 {} 还在准备（第一次回答较慢）。继续使用新版本，下次启动时再检查。",
                    "⏳ {} actualizado aún se está preparando (la primera respuesta es lenta). Se usa la versión nueva y se comprueba otra vez en el próximo inicio.",
                    "⏳ Das aktualisierte {} wird noch vorbereitet (die erste Antwort dauert). Die neue Fassung bleibt in Gebrauch und wird beim nächsten Start erneut geprüft.",
                ], &[&f.label(lang)]),
            Notice::UpdateCheckFailed(f, why) => crate::config::fill(lang, [
                    "⚠ {} 업데이트 후 확인에 실패했고 되돌리지도 못했습니다: {}",
                    "⚠ {} failed its check after the update and could not be rolled back: {}",
                    "⚠ {} は更新後の確認に失敗し、戻すこともできませんでした: {}",
                    "⚠ {} 更新后检查失败，也无法退回: {}",
                    "⚠ {} no pasó la comprobación tras la actualización y tampoco se pudo revertir: {}",
                    "⚠ {} hat die Prüfung nach dem Update nicht bestanden und konnte nicht zurückgesetzt werden: {}",
                ], &[&f.label(lang), &why]),
            Notice::EndpointMismatch => i18n.classify_wrong_endpoint().to_string(),
        }
    }
}

/// A snapshot for the UI.
#[derive(Debug, Clone)]
pub struct RuntimeStatus {
    pub state: RuntimeState,
    /// The last thing that went wrong.
    pub last_error: Option<RuntimeError>,
    pub notice: Option<Notice>,
    pub log_tail: Vec<String>,
    /// The server's process id while one runs.
    pub pid: Option<u32>,
    pub port: Option<u16>,
    pub in_flight: usize,
    /// A swap or stop waits for running requests; new ones wait for it.
    pub swapping: bool,
}

enum Cmd {
    Ensure(Role),
    /// Stop everything; numbered so the asker knows when its request was done.
    StopAll(u64, Stop),
    Retry(Role),
    Shutdown,
}

/// Who asked for a stop. Each gives a start in progress up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    /// "Unload all now": running requests fail, waiting ones end as unloaded.
    Unload,
    /// After an install: waiting requests start the server again.
    Reload,
    /// For a change of files: running requests may finish first.
    Pause,
}

struct Ready {
    role: Role,
    /// The installed feature it runs; `None` for a model file of the user's.
    feature: Option<Feature>,
    /// The model file of the user's it runs.
    file: Option<ModelFile>,
    port: u16,
    key: SecretString,
    caps: Capabilities,
}

struct Inner {
    state: RuntimeState,
    /// Set once a started server passed its checks.
    ready: Option<Ready>,
    /// A swap is waiting for running requests: no new ones for the current role.
    swapping: bool,
    /// `Ensure`s sent while a replacement was already underway. A question
    /// embed waits that replacement out instead of sending one.
    ensure_during_replace: u64,
    in_flight: usize,
    last_used: Instant,
    /// Counts finished start attempts; `results` holds the failed ones.
    attempts: u64,
    results: VecDeque<(u64, Role, RuntimeError)>,
    failed: BTreeMap<Role, String>,
    last_error: Option<RuntimeError>,
    notice: Option<Notice>,
    /// A request could not connect: check the server now.
    suspect: bool,
    log_tail: VecDeque<String>,
    /// How many lines were ever logged, to tell one start's lines from earlier ones.
    log_seq: u64,
    pid: Option<u32>,
    shut_down: bool,
    /// The supervisor thread ended after a panic (see `Drop for Worker`).
    worker_dead: Option<String>,
    /// The number of the last stop asked for, of the last one the supervisor thread
    /// took up (done or skipped), and of the last one done.
    stop_asked: u64,
    stop_seen: u64,
    stop_done: u64,
    /// The number of the last stop the user asked for ("unload all now").
    unload_asked: u64,
    /// Stops whose pause gave up waiting: the supervisor thread skips them if it has
    /// not begun them yet (one already begun runs to its end).
    stop_withdrawn: BTreeSet<u64>,
    /// While above zero nothing is started (see [`RuntimeSupervisor::pause`]).
    paused: usize,
    /// Closing was asked for.
    closing: bool,
    /// A file read by the request that restarted a role. The next start of
    /// that role uses it when the start itself cannot see the file.
    restart_file: Option<(Role, ModelFile)>,
}

struct Shared {
    cfg: SupervisorConfig,
    inner: Mutex<Inner>,
    cv: Condvar,
    tx: Mutex<mpsc::Sender<Cmd>>,
    log_file: Mutex<Option<File>>,
    /// Runs after the line is in the log file and before it is added to the tail.
    /// Tests use it to see that order. Production builds have no such pause.
    #[cfg(test)]
    log_after_file: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// The meaning-search model picked in the settings.
    embed: Mutex<Option<EmbedChoice>>,
    /// The question reader picked in the settings.
    reader: Mutex<Option<Feature>>,
}

impl Inner {
    /// A stop not yet taken up by the supervisor thread (and not withdrawn).
    fn stop_waiting(&self) -> bool {
        (self.stop_seen + 1..=self.stop_asked).any(|s| !self.stop_withdrawn.contains(&s))
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Whether a start in progress gives up: a stop is waiting behind it (one not
    /// withdrawn), or the app closes.
    fn cancelled(&self) -> bool {
        let g = self.lock();
        g.closing || g.stop_waiting()
    }

    fn send(&self, cmd: Cmd) {
        let _ = self.tx.lock().unwrap_or_else(|e| e.into_inner()).send(cmd);
    }

    /// Appends `line` to the log file, and only then to the in-memory tail.
    /// A reader that sees the line in the tail can already read it from the file.
    fn log(&self, line: &str) {
        if let Some(f) = self
            .log_file
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_mut()
        {
            let _ = writeln!(f, "{line}");
        }
        #[cfg(test)]
        {
            // Drop the mutex before the hook. The hook may wait, and a test
            // clears this slot from another thread.
            let hook = self
                .log_after_file
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone();
            if let Some(hook) = hook {
                hook();
            }
        }
        let mut g = self.lock();
        if g.log_tail.len() == LOG_TAIL_LINES {
            g.log_tail.pop_front();
        }
        g.log_tail.push_back(line.to_string());
        g.log_seq += 1;
    }
}

pub struct RuntimeSupervisor {
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl RuntimeSupervisor {
    /// Starts the supervisor thread. No server is started until one is asked for.
    pub fn new(cfg: SupervisorConfig) -> Arc<RuntimeSupervisor> {
        let (tx, rx) = mpsc::channel();
        let shared = Arc::new(Shared {
            cfg,
            inner: Mutex::new(Inner {
                state: RuntimeState::Stopped,
                ready: None,
                swapping: false,
                ensure_during_replace: 0,
                in_flight: 0,
                last_used: Instant::now(),
                attempts: 0,
                results: VecDeque::new(),
                failed: BTreeMap::new(),
                last_error: None,
                notice: None,
                suspect: false,
                log_tail: VecDeque::new(),
                log_seq: 0,
                pid: None,
                shut_down: false,
                worker_dead: None,
                stop_asked: 0,
                stop_seen: 0,
                stop_done: 0,
                unload_asked: 0,
                stop_withdrawn: BTreeSet::new(),
                paused: 0,
                closing: false,
                restart_file: None,
            }),
            cv: Condvar::new(),
            tx: Mutex::new(tx),
            log_file: Mutex::new(None),
            #[cfg(test)]
            log_after_file: Mutex::new(None),
            embed: Mutex::new(None),
            reader: Mutex::new(None),
        });
        let thread = spawn_worker(&shared, rx).expect("spawn the runtime thread");
        Arc::new(RuntimeSupervisor {
            shared,
            thread: Mutex::new(Some(thread)),
        })
    }

    /// The server for `role`, started (or swapped in) if needed. Blocks until it is
    /// ready, so call it from a worker thread, never the UI thread. Not installed means
    /// an error at once and no server.
    pub fn endpoint(&self, role: Role) -> Result<LocalRuntimeEndpoint, RuntimeError> {
        self.wait_endpoint(role, None, None)
    }

    /// The embed server is being stopped or swapped. A question embed waits this
    /// out instead of asking for another start.
    pub(crate) fn replace_pending(&self) -> bool {
        let g = self.shared.lock();
        g.swapping || g.stop_waiting()
    }

    /// Waits up to `slice` for a replacement to finish. Does not ask for a server.
    pub(crate) fn wait_replace(&self, slice: Duration) {
        let g = self.shared.lock();
        if !g.swapping && !g.stop_waiting() {
            return;
        }
        let _ = self.shared.cv.wait_timeout(g, slice);
    }

    #[cfg(test)]
    pub(crate) fn set_swapping_for_test(&self, on: bool) {
        self.shared.lock().swapping = on;
        self.shared.cv.notify_all();
    }

    #[cfg(test)]
    pub(crate) fn ensures_during_replace(&self) -> u64 {
        self.shared.lock().ensure_during_replace
    }

    /// Like [`endpoint`](Self::endpoint), but waits at most `wait`: a model still
    /// loading then gives [`RuntimeError::Preparing`] ("모델 준비 중") and goes on
    /// loading, so a chat can say so instead of hanging until the model is in memory.
    pub fn endpoint_within(
        &self,
        role: Role,
        wait: Duration,
    ) -> Result<LocalRuntimeEndpoint, RuntimeError> {
        self.wait_endpoint(role, Some(wait), None)
    }

    /// Like [`endpoint_within`](Self::endpoint_within), but returns as soon as
    /// `stop` is set. The error is [`RuntimeError::Preparing`] in that case too:
    /// the caller tells a stop from a model that is still loading by checking
    /// `stop`. The server keeps loading; only this wait ends.
    pub fn endpoint_within_stopping(
        &self,
        role: Role,
        wait: Duration,
        stop: &AtomicBool,
    ) -> Result<LocalRuntimeEndpoint, RuntimeError> {
        self.wait_endpoint(role, Some(wait), Some(stop))
    }

    fn wait_endpoint(
        &self,
        role: Role,
        wait: Option<Duration>,
        stop: Option<&AtomicBool>,
    ) -> Result<LocalRuntimeEndpoint, RuntimeError> {
        let sh = &self.shared;
        let cfg = &sh.cfg;
        let limit = cfg.swap_wait + cfg.load_timeout * PORT_TRIES as u32 + Duration::from_secs(30);
        let short = wait.filter(|w| *w < limit);
        let deadline = Instant::now() + short.unwrap_or(limit);
        let mut g = sh.lock();
        let mut asked: Option<u64> = None;
        loop {
            if stop.is_some_and(|s| s.load(Ordering::SeqCst)) {
                return Err(RuntimeError::Preparing(role));
            }
            if g.shut_down {
                return Err(RuntimeError::ShutDown);
            }
            if let Some(why) = &g.worker_dead {
                return Err(RuntimeError::Internal(why.clone()));
            }
            if let Some(why) = g.failed.get(&role) {
                return Err(RuntimeError::Failed(role, why.clone()));
            }
            // A server about to be stopped (say for another model) is not handed out:
            // the start asked for below is queued after its stop.
            if !g.swapping && !g.stop_waiting() {
                if let Some(r) = g.ready.as_ref().filter(|r| r.role == role) {
                    if stop.is_some_and(|s| s.load(Ordering::SeqCst)) {
                        return Err(RuntimeError::Preparing(role));
                    }
                    let feature = r.feature;
                    let file = r.file.clone();
                    let port = r.port;
                    let target = target(role, feature, port, r.key.clone(), r.caps.clone(), cfg);
                    g.in_flight += 1;
                    g.last_used = Instant::now();
                    return Ok(LocalRuntimeEndpoint {
                        client: OpenAiCompatClient::new(target),
                        role,
                        feature,
                        file,
                        port,
                        shared: sh.clone(),
                    });
                }
            }
            if let Some(since) = asked {
                if let Some((_, _, e)) = g.results.iter().find(|(n, r, _)| *n > since && *r == role)
                {
                    return Err(e.clone());
                }
            }
            // Not sent while paused, but when the pause ends. One sent before is queued
            // before the pause's stop, so it ends as a finished attempt (or `failed`).
            if g.paused == 0 && asked.is_none_or(|since| g.attempts > since) {
                asked = Some(g.attempts);
                if g.swapping || g.stop_waiting() {
                    g.ensure_during_replace = g.ensure_during_replace.saturating_add(1);
                }
                sh.send(Cmd::Ensure(role));
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(if short.is_some() {
                    RuntimeError::Preparing(role)
                } else {
                    RuntimeError::Timeout(role)
                });
            }
            // A question read that can be stopped looks again often, so turning
            // search off does not sit out the rest of the load wait. A ready
            // server still wakes this at once.
            let mut slice = deadline - now;
            if stop.is_some() {
                slice = slice.min(crate::ai_connection::GUARD_POLL);
            }
            g = sh
                .cv
                .wait_timeout(g, slice)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    pub fn status(&self) -> RuntimeStatus {
        let g = self.shared.lock();
        RuntimeStatus {
            state: g.state.clone(),
            last_error: g.last_error.clone(),
            notice: g.notice.clone(),
            log_tail: g.log_tail.iter().cloned().collect(),
            pid: g.pid,
            port: g.ready.as_ref().map(|r| r.port),
            in_flight: g.in_flight,
            swapping: g.swapping,
        }
    }

    /// Clears the one-time notice.
    pub fn take_notice(&self) -> Option<Notice> {
        self.shared.lock().notice.take()
    }

    /// "Unload all now": ends the server without waiting for running requests (they
    /// fail). A start in progress gives up, and the requests waiting for it end with
    /// [`RuntimeError::Unloaded`]. Returns at once.
    pub fn stop_all(&self) {
        self.ask_stop(Stop::Unload);
    }

    /// Sets the meaning-search model. When it differs from the one in use, a running
    /// meaning-search server is ended so the next request starts the new one; the
    /// same one picked again is tried again when it had failed for good.
    pub fn set_embed_choice(&self, choice: Option<EmbedChoice>) {
        let mut cur = self.shared.embed.lock().unwrap_or_else(|e| e.into_inner());
        if *cur == choice {
            drop(cur);
            self.retry_if_failed(Role::Embed);
            return;
        }
        *cur = choice;
        drop(cur);
        self.model_changed(Role::Embed);
    }

    /// Sets the question reader ([`Role::Extract`]); `None` is the first installed one.
    /// When it differs from the one in use, a running reader is ended so the next
    /// request starts the new one.
    pub fn set_reader_choice(&self, reader: Option<Feature>) {
        let mut cur = self.shared.reader.lock().unwrap_or_else(|e| e.into_inner());
        if *cur == reader {
            return;
        }
        *cur = reader;
        drop(cur);
        self.model_changed(Role::Extract);
    }

    /// Tries `role` again when it failed for good, for example after it was started on
    /// a model file still being copied (히나타, PR #36).
    pub fn retry_if_failed(&self, role: Role) {
        if self.shared.lock().failed.contains_key(&role) {
            self.retry(role);
        }
    }

    /// Remembers `now` as the file `role`'s server started with, when that is
    /// allowed ([`may_store_started`](launch::may_store_started)). A failed
    /// open's metadata can be replaced by a real reading of the same size and
    /// modified time. A different file is left as it is (issue #43).
    pub(crate) fn remember_started_file(&self, role: Role, now: &ModelFile) {
        let mut g = self.shared.lock();
        let Some(ready) = g
            .ready
            .as_mut()
            .filter(|r| r.role == role && r.feature.is_none())
        else {
            return;
        };
        if launch::may_store_started(ready.file.as_ref(), now) {
            ready.file = Some(now.clone());
        }
    }

    /// On Windows, a model file remembered with no change time matches every
    /// later one. Once a real change time is read for the same id, size and
    /// modified time, keep it, so the next rewrite restarts the server.
    pub(crate) fn adopt_model_change_time(&self, role: Role, now: &ModelFile) {
        let mut g = self.shared.lock();
        if let Some(stored) = g
            .ready
            .as_mut()
            .filter(|r| r.role == role)
            .and_then(|r| r.file.as_mut())
        {
            stored.adopt_change_time(now);
        }
    }

    /// After `role`'s model was changed (or its file replaced under the same name): a
    /// running or starting server of the role is ended, and failures of the previous
    /// model do not count against the new one.
    pub fn model_changed(&self, role: Role) {
        self.model_changed_with(role, None);
    }

    /// [`model_changed`](Self::model_changed) with `seen`, the file this request
    /// read. The next start uses it when that start cannot see the file, so a
    /// race that misses the file at start does not restart on every request.
    /// `None` drops a reading kept for this role.
    pub(crate) fn model_changed_with(&self, role: Role, seen: Option<&ModelFile>) {
        {
            let mut g = self.shared.lock();
            match seen {
                Some(file) => g.restart_file = Some((role, file.clone())),
                None => {
                    if g.restart_file.as_ref().is_some_and(|(r, _)| *r == role) {
                        g.restart_file = None;
                    }
                }
            }
        }
        let (running, failed) = {
            let g = self.shared.lock();
            (
                matches!(
                    g.state,
                    RuntimeState::Ready(r) | RuntimeState::Starting(r) if r == role
                ),
                g.failed.contains_key(&role),
            )
        };
        if running {
            self.reload_on_next_use();
        }
        if failed {
            self.retry(role);
        }
    }

    /// Ends the server so that the next use starts it on new files (after an install).
    /// A start in progress gives up, and the requests waiting for it start the server
    /// again after the stop. Returns at once.
    pub fn reload_on_next_use(&self) {
        self.ask_stop(Stop::Reload);
    }

    /// Asks for a stop and returns its number. A start in progress gives up instead of
    /// being waited for (see [`Shared::cancelled`]).
    fn ask_stop(&self, kind: Stop) -> u64 {
        let mut g = self.shared.lock();
        g.stop_asked += 1;
        if kind == Stop::Unload {
            g.unload_asked = g.stop_asked;
        }
        // Sent under the lock, so the stops are queued in the order of their numbers.
        self.shared.send(Cmd::StopAll(g.stop_asked, kind));
        let seq = g.stop_asked;
        drop(g);
        // Wakes a pause or swap waiting for running requests (an unload cuts it short).
        self.shared.cv.notify_all();
        seq
    }

    /// Waits until the supervisor thread has done stop `seq`: its server is ended, its
    /// record cleared and its runtime lock given back. A thread that is gone (closed,
    /// or ended by a panic) ended its server when it went. With `withdraw`, a stop not
    /// done in time is withdrawn (in the same look, so it cannot be done in between).
    fn wait_stopped(&self, seq: u64, timeout: Duration, withdraw: bool) -> bool {
        let deadline = Instant::now() + timeout;
        let mut g = self.shared.lock();
        loop {
            if g.stop_done >= seq || g.worker_dead.is_some() || g.shut_down {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                if withdraw {
                    // A stop waiting for running requests gives up too, when the
                    // caller's `PauseGuard` drop wakes the supervisor thread.
                    g.stop_withdrawn.insert(seq);
                }
                return false;
            }
            g = self
                .shared
                .cv
                .wait_timeout(g, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// [`Self::stop_all`], then waits up to `timeout` for the supervisor thread to say
    /// it is done. Returns whether it did. A server may be started again right after;
    /// use [`Self::pause`] to keep it off.
    pub fn stop_all_and_wait(&self, timeout: Duration) -> bool {
        let seq = self.ask_stop(Stop::Unload);
        self.wait_stopped(seq, timeout, false)
    }

    /// Ends the server and starts none until the returned guard is dropped; requests
    /// meanwhile wait. Returns [`super::lock::RUNTIME_NOT_STOPPED`] if the supervisor
    /// thread did not confirm the stop within `timeout` (nothing stays paused then).
    ///
    /// A start in progress gives up (a model that loads for minutes, or never, must
    /// not hold up a change); the requests waiting for it ask again when the pause
    /// ends. Each pause's stop has its own number. When the pause gives up, its stop is
    /// withdrawn: if the supervisor thread has not begun it, it never runs, so the
    /// server the user is working with is not ended later for a change that did not
    /// happen. A stop already begun runs to its end.
    pub fn pause(self: &Arc<Self>, timeout: Duration) -> Result<PauseGuard, String> {
        self.shared.lock().paused += 1;
        let guard = PauseGuard { sup: self.clone() };
        let seq = self.ask_stop(Stop::Pause);
        if self.wait_stopped(seq, timeout, true) {
            return Ok(guard);
        }
        let running = self.shared.lock().in_flight;
        Err(super::lock::runtime_not_stopped(timeout, running))
    }

    /// Clears [`RuntimeState::Failed`] for `role`; the next request tries again. After
    /// an internal error it starts a new supervisor thread first.
    pub fn retry(&self, role: Role) {
        let mut thread = self.thread.lock().unwrap_or_else(|e| e.into_inner());
        if self.shared.lock().worker_dead.is_some() {
            if let Some(old) = thread.take() {
                // It has ended (it set `worker_dead` last); this only collects it.
                let _ = old.join();
            }
            let (tx, rx) = mpsc::channel();
            {
                // Stops asked for while it was gone went with its queue: they must not
                // cancel the next start.
                let mut g = self.shared.lock();
                g.stop_seen = g.stop_asked;
                g.stop_withdrawn.clear();
            }
            *self.shared.tx.lock().unwrap_or_else(|e| e.into_inner()) = tx;
            match spawn_worker(&self.shared, rx) {
                Ok(h) => {
                    *thread = Some(h);
                    let mut g = self.shared.lock();
                    g.worker_dead = None;
                    g.state = RuntimeState::Stopped;
                    g.last_error = None;
                }
                Err(e) => {
                    self.shared.lock().worker_dead = Some(format!("cannot start it again: {e}"));
                    return;
                }
            }
        }
        drop(thread);
        self.shared.send(Cmd::Retry(role));
        self.shared.cv.notify_all();
    }

    /// An embed server already up, with `file` as the stamp from its start.
    /// No process is running. Tests use it to see what one request does.
    #[cfg(test)]
    pub(crate) fn ready_for_test(&self, feature: Option<Feature>, file: Option<ModelFile>) {
        let mut g = self.shared.lock();
        g.state = RuntimeState::Ready(Role::Embed);
        g.ready = Some(Ready {
            role: Role::Embed,
            feature,
            file,
            port: 1,
            key: SecretString::default(),
            caps: Capabilities {
                embeddings: true,
                ..Capabilities::default()
            },
        });
        g.stop_asked = 0;
        g.unload_asked = 0;
        g.shut_down = false;
        g.closing = false;
    }

    /// The file kept for `role`'s next start, when a request restarted it.
    #[cfg(test)]
    pub(crate) fn restart_file_for_test(&self, role: Role) -> Option<ModelFile> {
        let g = self.shared.lock();
        g.restart_file
            .as_ref()
            .filter(|(r, _)| *r == role)
            .map(|(_, file)| file.clone())
    }

    /// Reload count, unload count, whether the app is closing, and whether
    /// the supervisor has shut down.
    #[cfg(test)]
    pub(crate) fn test_stop_state(&self) -> (u64, u64, bool, bool) {
        let g = self.shared.lock();
        (g.stop_asked, g.unload_asked, g.closing, g.shut_down)
    }

    /// Ends the server and the supervisor thread. Later requests get
    /// [`RuntimeError::ShutDown`].
    pub fn shutdown(&self) {
        self.shared.lock().closing = true;
        // Wakes a pause or swap waiting for running requests: closing does not wait.
        self.shared.cv.notify_all();
        self.shared.send(Cmd::Shutdown);
        let handle = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(h) = handle {
            let _ = h.join();
        }
    }
}

/// Keeps servers off while it lives; see [`RuntimeSupervisor::pause`].
#[must_use]
pub struct PauseGuard {
    sup: Arc<RuntimeSupervisor>,
}

impl Drop for PauseGuard {
    fn drop(&mut self) {
        let mut g = self.sup.shared.lock();
        g.paused = g.paused.saturating_sub(1);
        drop(g);
        self.sup.shared.cv.notify_all();
    }
}

impl Drop for RuntimeSupervisor {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Starts the supervisor thread.
fn spawn_worker(shared: &Arc<Shared>, rx: mpsc::Receiver<Cmd>) -> std::io::Result<JoinHandle<()>> {
    let worker = Worker {
        shared: shared.clone(),
        rx,
        running: None,
        lock: None,
        failures: HashMap::new(),
        restart_at: None,
    };
    std::thread::Builder::new()
        .name("llama-runtime".into())
        .spawn(move || worker.run())
}

/// How a role's requests turn the model's thinking off. LFM3 (scripts) and LFM3-VL
/// (images) think by default; their chat templates read `enable_thinking`, and
/// llama-server passes a request's `chat_template_kwargs` to the template
/// (server-common.cpp, d05706b).
/// How the model is asked not to think. Gemma 4 thinks unless told not to, and with
/// thinking on it did not answer a question within 15 s in the extract benchmark.
fn thinking_off(role: Role, feature: Option<Feature>) -> ThinkingOff {
    match (role, feature) {
        (Role::Script | Role::Vision, _) => ThinkingOff::ChatTemplateKwargs,
        (Role::Extract, Some(Feature::QueryGemma4)) => ThinkingOff::ChatTemplateKwargs,
        _ => ThinkingOff::None,
    }
}

fn target(
    role: Role,
    feature: Option<Feature>,
    port: u16,
    key: SecretString,
    caps: Capabilities,
    cfg: &SupervisorConfig,
) -> ConnectionTarget {
    ConnectionTarget {
        id: format!("local-{}", role.alias()),
        name: format!("Local {}", role.alias()),
        base_url: format!("http://127.0.0.1:{port}"),
        model: role.alias().to_string(),
        key,
        timeout: cfg.request_timeout,
        thinking_off: thinking_off(role, feature),
        // The question reader fills a schema: the same answer every time.
        temperature: (role == Role::Extract).then_some(0.0),
        max_tokens: None,
        caps,
    }
}

fn caps_for(launch: &ServerLaunch) -> Capabilities {
    Capabilities {
        chat: launch.role != Role::Embed,
        vision: launch.mmproj.is_some(),
        embeddings: launch.role == Role::Embed,
        systemone: launch.role == Role::Classify,
        embedding_dim: None,
        tested: true,
    }
}

/// One role's server, handed out by [`RuntimeSupervisor::endpoint`]. While it lives
/// the server is not swapped out or stopped for idleness.
pub struct LocalRuntimeEndpoint {
    client: OpenAiCompatClient,
    role: Role,
    feature: Option<Feature>,
    file: Option<ModelFile>,
    port: u16,
    shared: Arc<Shared>,
}

impl LocalRuntimeEndpoint {
    pub fn role(&self) -> Role {
        self.role
    }

    /// The installed feature the server runs; `None` for a model file of the user's.
    pub fn feature(&self) -> Option<Feature> {
        self.feature
    }

    /// The model file of the user's the server runs, as it was when it started.
    pub fn model_file(&self) -> Option<&ModelFile> {
        self.file.as_ref()
    }

    pub fn base_url(&self) -> &str {
        &self.client.target().base_url
    }

    /// This server with requests limited to `timeout` instead of the supervisor's
    /// `request_timeout`, for a feature with its own limit.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        let target = ConnectionTarget {
            timeout,
            ..self.client.target().clone()
        };
        self.client = OpenAiCompatClient::new(target);
        self
    }

    /// How long one request may take.
    pub fn timeout(&self) -> Duration {
        self.client.target().timeout
    }

    /// [`AiEndpoint::chat`], returning once `stop` is set. The socket is closed,
    /// so the server drops the request instead of answering for the rest of the
    /// timeout.
    pub fn chat_stopping(&self, req: &ChatRequest, stop: &AtomicBool) -> Result<String, AiError> {
        self.retry_connect(Some(stop), || self.client.chat_stopping(req, stop))
    }

    fn watch<T>(&self, r: Result<T, AiError>) -> Result<T, AiError> {
        if matches!(r, Err(AiError::Connect(_) | AiError::Transport(_))) {
            self.shared.lock().suspect = true;
        }
        r
    }

    /// This endpoint still names the ready server, and no stop is waiting.
    fn endpoint_still_current(&self) -> bool {
        let g = self.shared.lock();
        if g.closing || g.shut_down || g.stop_waiting() {
            return false;
        }
        g.ready.as_ref().is_some_and(|ready| {
            ready.role == self.role
                && ready.port == self.port
                && ready.key.expose() == self.client.target().key.expose()
        })
    }
}

impl Drop for LocalRuntimeEndpoint {
    fn drop(&mut self) {
        let mut g = self.shared.lock();
        g.in_flight = g.in_flight.saturating_sub(1);
        g.last_used = Instant::now();
        drop(g);
        self.shared.cv.notify_all();
    }
}

impl LocalRuntimeEndpoint {
    /// A connection-phase failure can be the server changing role under the
    /// request. Retry a few times only while this endpoint is still current
    /// and `stop` is clear. A transport error after the request was sent is
    /// not retried.
    fn retry_connect<T>(
        &self,
        stop: Option<&AtomicBool>,
        mut op: impl FnMut() -> Result<T, AiError>,
    ) -> Result<T, AiError> {
        let mut last = None;
        for attempt in 0..3 {
            if stop.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
                return Err(AiError::Stopped(Halt::Cancelled));
            }
            match op() {
                Ok(value) => return Ok(value),
                Err(err) => {
                    if stop.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
                        return Err(AiError::Stopped(Halt::Cancelled));
                    }
                    match err {
                        AiError::Connect(why) if attempt < 2 && self.endpoint_still_current() => {
                            last = Some(AiError::Connect(why));
                            std::thread::sleep(Duration::from_millis(40 * (attempt as u64 + 1)));
                        }
                        err => return self.watch(Err(err)),
                    }
                }
            }
        }
        self.watch(Err(last.unwrap_or_else(|| {
            AiError::Connect("the local server did not answer".into())
        })))
    }
}

impl AiEndpoint for LocalRuntimeEndpoint {
    fn chat(&self, req: &ChatRequest) -> Result<String, AiError> {
        self.retry_connect(None, || self.client.chat(req))
    }

    fn embeddings(&self, input: &[String]) -> Result<Vec<Vec<f32>>, AiError> {
        self.retry_connect(None, || self.client.embeddings(input))
    }

    fn decide(&self, req: &serde_json::Value) -> Result<serde_json::Value, AiError> {
        self.retry_connect(None, || self.client.decide(req))
    }

    fn caps(&self) -> &Capabilities {
        self.client.caps()
    }

    fn is_external(&self) -> bool {
        false
    }
}

struct Running {
    role: Role,
    feature: Option<Feature>,
    file: Option<ModelFile>,
    port: u16,
    key: SecretString,
    caps: Capabilities,
    child: Child,
    last_health: Instant,
    health_fails: u32,
}

#[derive(Debug, PartialEq, Eq)]
enum CheckFail {
    /// No answer yet, but the server is working.
    StillPreparing,
    Failed(String),
    /// The model refused the probe because that address does not fit it.
    EndpointMismatch(String),
}

/// What the request of the check after an update came back with.
#[derive(Debug, PartialEq)]
enum CheckAnswer {
    Answered,
    /// The HTTP client gave up waiting.
    TimedOut(String),
    Failed(String),
    /// [`endpoint_does_not_fit`]: not a broken server.
    EndpointMismatch(String),
}

/// The check's request, which the supervisor thread can end: llama-server then drops
/// the task, so its one slot (`--parallel 1`) is free for the user's requests.
/// It also records when the request was sent, so only signs of work after that count.
#[derive(Default)]
struct CheckConn(Mutex<(bool, Option<std::net::TcpStream>, Option<Instant>)>);

impl CheckConn {
    fn mark_sent(&self) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).2 = Some(Instant::now());
    }

    /// When the whole request was written to the server.
    fn sent_at(&self) -> Option<Instant> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).2
    }

    /// Keeps a handle on `conn` to end it later; `false` if already ended.
    fn keep(&self, conn: &std::net::TcpStream) -> bool {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if g.0 {
            return false;
        }
        g.1 = conn.try_clone().ok();
        true
    }

    fn end(&self) {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        g.0 = true;
        if let Some(c) = g.1.take() {
            let _ = c.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// One short request that shows the model of `role` can answer.
///
/// A decision model (lfm3-d1, [`Role::Classify`]) has no text generation.
/// llama.cpp b11945 rejects `POST /v1/chat/completions` for it with
/// "use /v1/systemone" (`server-context.cpp`, `can_generate()` false when
/// `output_modalities` is only `decisions`). The probe therefore posts
/// `/v1/systemone`. Every other role keeps the chat probe.
pub(crate) fn probe_http(role: Role) -> (&'static str, serde_json::Value) {
    match role {
        Role::Classify => ("/v1/systemone", decision_probe_value()),
        Role::Vision | Role::Script | Role::Embed | Role::Extract => {
            ("/v1/chat/completions", chat_probe_value(role))
        }
    }
}

/// The `/v1/systemone` body of the classify probe. b11945 reads `state` plus a
/// non-empty `questions` object; a `choice` needs a `criteria` object
/// (`server-decision.cpp`). Two options, so a strict decision model accepts it
/// too. The answer is `{ "answers": { "q": { "choice", "probabilities",
/// "confidence" } } }`.
pub(crate) fn decision_probe_value() -> serde_json::Value {
    serde_json::json!({
        "state": "Ready check.",
        "questions": {
            "q": {
                "type": "choice",
                "instructions": "Is the model ready?",
                "criteria": { "yes": null, "no": null }
            }
        }
    })
}

fn chat_probe_value(role: Role) -> serde_json::Value {
    serde_json::json!({
        "model": role.alias(),
        "messages": [
            { "role": "system", "content": "" },
            { "role": "user", "content": "Reply with OK." }
        ],
        "max_tokens": 8
    })
}

/// Sends the check's request to the server on `port` and reads the answer.
fn check_request(
    port: u16,
    key: &str,
    role: Role,
    timeout: Duration,
    conn: &CheckConn,
) -> CheckAnswer {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = match std::net::TcpStream::connect_timeout(&addr, timeout) {
        Ok(s) => s,
        Err(e) => return CheckAnswer::Failed(format!("cannot connect: {e}")),
    };
    if !conn.keep(&stream) {
        return CheckAnswer::Failed("ended".into());
    }
    let (path, body) = probe_http(role);
    let body = body.to_string();
    let request = format!(
        "POST {} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        path,
        port,
        key,
        body.len(),
        body
    );
    let _ = stream.set_write_timeout(Some(timeout));
    let _ = stream.set_read_timeout(Some(timeout));
    let mut reply = Vec::new();
    let sent = stream
        .write_all(request.as_bytes())
        .map(|()| conn.mark_sent())
        .and_then(|()| stream.read_to_end(&mut reply));
    match sent {
        Ok(_) => {}
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) =>
        {
            return CheckAnswer::TimedOut(format!("no answer within {timeout:?}"));
        }
        Err(e) => return CheckAnswer::Failed(e.to_string()),
    }
    reply_to_check(&String::from_utf8_lossy(&reply), key, role)
}

/// The server's text with the key hidden, cut to 200 characters.
fn clipped(text: &str, key: &str) -> String {
    let text = if key.is_empty() {
        text.to_string()
    } else {
        text.replace(key, "***")
    };
    text.chars().take(200).collect()
}

/// What the server's HTTP reply to the check says.
///
/// A chat role counts only with status 200 and a chat message. A decision model
/// counts with status 200 and a non-empty `answers` object (b11945's
/// `/v1/systemone` response). Only a classify probe treats "this address does
/// not fit the model" as [`CheckAnswer::EndpointMismatch`]. The same words on a
/// script or vision check stay a failure, so that update still rolls back.
fn reply_to_check(reply: &str, key: &str, role: Role) -> CheckAnswer {
    if role == Role::Classify && endpoint_does_not_fit(reply) {
        return CheckAnswer::EndpointMismatch(clipped(reply, key));
    }
    let (head, text) = reply.split_once("\r\n\r\n").unwrap_or((reply, ""));
    let status = head.split_whitespace().nth(1).unwrap_or("");
    let answered = serde_json::from_str::<serde_json::Value>(text).is_ok_and(|v| {
        if role == Role::Classify {
            v.get("answers")
                .and_then(|a| a.as_object())
                .is_some_and(|o| !o.is_empty())
        } else {
            v["choices"][0]["message"].is_object()
        }
    });
    if status == "200" && answered {
        CheckAnswer::Answered
    } else {
        CheckAnswer::Failed(format!("HTTP {}: {}", status, clipped(text, key)))
    }
}

/// Judges an answer to the check. `working`: the server showed a sign of work within
/// `check_timeout`. A client timeout while it works means it is slow, not broken.
fn judge_answer(answer: CheckAnswer, working: bool) -> Result<(), CheckFail> {
    match answer {
        CheckAnswer::Answered => Ok(()),
        CheckAnswer::EndpointMismatch(why) => Err(CheckFail::EndpointMismatch(why)),
        CheckAnswer::TimedOut(_) if working => Err(CheckFail::StillPreparing),
        CheckAnswer::TimedOut(why) | CheckAnswer::Failed(why) => Err(CheckFail::Failed(why)),
    }
}

enum StartFail {
    /// Another program had the port, or answered on it; try a new port.
    PortTaken(String),
    /// A stop was asked for.
    Cancelled,
    Other(String),
}

/// The supervisor thread. It alone starts, watches and ends the server.
struct Worker {
    shared: Arc<Shared>,
    rx: mpsc::Receiver<Cmd>,
    running: Option<Running>,
    lock: Option<RuntimeLock>,
    failures: HashMap<Role, Vec<Instant>>,
    restart_at: Option<(Role, Instant)>,
}

/// If the supervisor thread panics, its server must not be left running unwatched:
/// this ends it, clears its record, gives the lock back and fails every waiting request.
impl Drop for Worker {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            return;
        }
        let role = self.running.as_ref().map(|r| r.role);
        if let Some(mut r) = self.running.take() {
            let _ = r.child.kill();
            let _ = r.child.wait();
        }
        if let Some(lock) = &self.lock {
            let _ = child::write_records(self.layout(), &[], lock);
        }
        let why = "the supervisor thread panicked".to_string();
        let mut g = self.shared.lock();
        let role = role.or(match &g.state {
            RuntimeState::Starting(r)
            | RuntimeState::Ready(r)
            | RuntimeState::Restarting(r)
            | RuntimeState::Stopping(r)
            | RuntimeState::Failed(r) => Some(*r),
            RuntimeState::Stopped => None,
        });
        g.state = role.map_or(RuntimeState::Stopped, RuntimeState::Failed);
        g.ready = None;
        g.pid = None;
        g.swapping = false;
        g.last_error = Some(RuntimeError::Internal(why.clone()));
        g.worker_dead = Some(why);
        drop(g);
        self.shared.cv.notify_all();
    }
}

impl Worker {
    fn cfg(&self) -> &SupervisorConfig {
        &self.shared.cfg
    }

    fn hook(&self, at: Hook) {
        if let Some(h) = &self.shared.cfg.test_hook {
            h(at);
        }
    }

    fn layout(&self) -> &Layout {
        &self.shared.cfg.layout
    }

    fn run(mut self) {
        loop {
            match self.rx.recv_timeout(self.cfg().poll) {
                Ok(Cmd::Ensure(role)) => self.ensure(role),
                Ok(Cmd::StopAll(seq, kind)) => self.stop_all(seq, kind),
                Ok(Cmd::Retry(role)) => {
                    self.failures.remove(&role);
                    let mut g = self.shared.lock();
                    g.failed.remove(&role);
                    if g.state == RuntimeState::Failed(role) {
                        g.state = RuntimeState::Stopped;
                        g.last_error = None;
                    }
                    drop(g);
                    self.shared.cv.notify_all();
                }
                Ok(Cmd::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                    self.stop_running();
                    self.release();
                    let mut g = self.shared.lock();
                    g.shut_down = true;
                    g.state = RuntimeState::Stopped;
                    drop(g);
                    self.shared.cv.notify_all();
                    return;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            self.tick();
        }
    }

    /// Running → Stopping → Stopped, then the stop is marked done: only after the
    /// server is ended, its record cleared and the lock given back. A pause's stop
    /// first lets running requests finish (at most `swap_wait`, and only while the
    /// pause still waits).
    fn stop_all(&mut self, seq: u64, kind: Stop) {
        self.hook(Hook::StopAll);
        {
            let mut g = self.shared.lock();
            g.stop_seen = g.stop_seen.max(seq);
            if kind == Stop::Pause {
                // New requests wait meanwhile instead of taking the server.
                g.swapping = true;
                let deadline = Instant::now() + self.cfg().swap_wait;
                // Closing the app or "unload now" (asked after this pause) does not
                // wait for the running requests either.
                while g.in_flight > 0
                    && !g.stop_withdrawn.contains(&seq)
                    && !g.closing
                    && g.unload_asked <= seq
                {
                    let now = Instant::now();
                    if now >= deadline {
                        break;
                    }
                    g = self
                        .shared
                        .cv
                        .wait_timeout(g, deadline - now)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                }
            }
            if g.stop_withdrawn.remove(&seq) {
                // Its pause gave up; nobody waits for it, and the server goes on.
                g.swapping = false;
                drop(g);
                self.shared.cv.notify_all();
                return;
            }
            // Not handed out any more (see `stop_waiting` for the stops not taken up).
            g.ready = None;
        }
        self.restart_at = None;
        if let Some(r) = &self.running {
            self.shared.lock().state = RuntimeState::Stopping(r.role);
            self.shared.cv.notify_all();
            self.hook(Hook::Stopping);
        }
        self.stop_running();
        self.release();
        let mut g = self.shared.lock();
        if !matches!(g.state, RuntimeState::Failed(_)) {
            g.state = RuntimeState::Stopped;
        }
        g.stop_done = g.stop_done.max(seq);
        g.stop_withdrawn.retain(|s| *s > seq);
        drop(g);
        self.shared.cv.notify_all();
    }

    /// Requests are not sent while paused (see `endpoint`), and one sent before a pause
    /// is queued before its stop, so this never starts a server during a pause.
    fn ensure(&mut self, role: Role) {
        self.hook(Hook::Ensure);
        if self.shared.lock().failed.contains_key(&role) {
            self.shared.cv.notify_all();
            return;
        }
        if let Some(r) = &self.running {
            if r.role == role {
                self.shared.cv.notify_all();
                return;
            }
            self.wait_for_requests();
            self.stop_running();
        }
        self.restart_at = None;
        self.start(role, true);
    }

    /// Lets running requests finish before a swap, at most `swap_wait`.
    fn wait_for_requests(&self) {
        let deadline = Instant::now() + self.cfg().swap_wait;
        let mut g = self.shared.lock();
        g.swapping = true;
        // Closing the app or "unload now" ends the server at once instead.
        while g.in_flight > 0 && !g.closing && g.unload_asked <= g.stop_seen {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            g = self
                .shared
                .cv
                .wait_timeout(g, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// Ends the server, if one runs. The runtime lock is kept.
    fn stop_running(&mut self) {
        if let Some(mut r) = self.running.take() {
            child::stop(&mut r.child, self.cfg().grace);
            self.shared
                .log(&format!("[app] stopped the {} server", r.role.alias()));
        }
        if let Some(lock) = &self.lock {
            let _ = child::write_records(self.layout(), &[], lock);
        }
        let mut g = self.shared.lock();
        g.ready = None;
        g.pid = None;
        g.swapping = false;
        drop(g);
        self.shared.cv.notify_all();
    }

    fn release(&mut self) {
        self.lock = None;
    }

    /// Records the end of a start attempt given up for a stop. When the user unloads,
    /// the requests waiting for it end with [`RuntimeError::Unloaded`]. Otherwise there
    /// is no error: they ask again, after the stop (which is ahead of them in the
    /// queue), when a pause ends, or hear that the app closed.
    fn finish_cancelled(&mut self, role: Role) {
        let unloaded = {
            let g = self.shared.lock();
            g.unload_asked > g.stop_seen && !g.closing
        };
        if unloaded {
            return self.finish(role, Err(RuntimeError::Unloaded(role)));
        }
        self.shared.lock().attempts += 1;
        self.shared.cv.notify_all();
    }

    /// Records the end of a start attempt.
    fn finish(&mut self, role: Role, result: Result<(), RuntimeError>) {
        let mut g = self.shared.lock();
        g.attempts += 1;
        match result {
            Ok(()) => g.last_error = None,
            Err(e) => {
                let shown = !matches!(e, RuntimeError::Unloaded(_));
                let n = g.attempts;
                if g.results.len() == 16 {
                    g.results.pop_front();
                }
                g.results.push_back((n, role, e.clone()));
                // Not a fault to show: the user asked for it.
                if shown {
                    g.last_error = Some(e);
                }
                if g.state == RuntimeState::Starting(role) {
                    g.state = RuntimeState::Stopped;
                }
            }
        }
        drop(g);
        self.shared.cv.notify_all();
    }

    /// Counts a failure of `role` within the last `window`; returns whether it now counts
    /// as failed for good.
    fn count_failure(&mut self, role: Role, why: &str, window: Duration) -> bool {
        let max = self.cfg().max_failures;
        let list = self.failures.entry(role).or_default();
        list.retain(|t| t.elapsed() < window);
        list.push(Instant::now());
        if list.len() >= max {
            let mut g = self.shared.lock();
            g.failed.insert(role, why.to_string());
            g.state = RuntimeState::Failed(role);
            true
        } else {
            false
        }
    }

    /// A saved model that is missing or the wrong kind is not an error: the
    /// purpose uses the first installed model that fits. Say so in the log.
    fn note_ignored_model(&self, role: Role, state: &InstalledState, prefs: &PurposePrefs) {
        if !matches!(role, Role::Vision | Role::Script) {
            return;
        }
        let Some(id) = prefs.active_models.get(role.alias()) else {
            return;
        };
        let ok = Feature::from_id(id).is_some_and(|f| {
            role.features().contains(&f)
                && role.allowed_kinds().contains(&f.kind())
                && state.features.contains_key(f.id())
        });
        if !ok {
            self.shared.log(&format!(
                "[app] ignoring saved model '{id}' for {}; it is missing or not for this purpose",
                role.alias()
            ));
        }
    }

    fn start(&mut self, role: Role, check_update: bool) {
        {
            let mut g = self.shared.lock();
            g.state = RuntimeState::Starting(role);
            g.ready = None;
        }
        self.shared.cv.notify_all();
        self.hook(Hook::Start);
        if self.lock.is_none() {
            match RuntimeLock::try_acquire(self.layout()) {
                Ok(lock) => {
                    let ended = child::clean_stale(self.layout(), &lock);
                    for pid in ended {
                        self.shared
                            .log(&format!("[app] ended server {pid} left by an earlier run"));
                    }
                    self.lock = Some(lock);
                }
                Err(e) if e.starts_with(RUNTIME_BUSY) => {
                    let pid = RuntimeLock::owner_of(self.layout()).map(|o| o.pid);
                    return self.finish(role, Err(RuntimeError::Busy(pid)));
                }
                Err(e) => return self.finish(role, Err(RuntimeError::Start(role, e))),
            }
        }
        let state = match InstalledState::load(self.layout()) {
            Ok(s) => s,
            Err(e) => {
                self.release();
                return self.finish(role, Err(RuntimeError::Start(role, e)));
            }
        };
        let embed = self
            .shared
            .embed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let reader = *self.shared.reader.lock().unwrap_or_else(|e| e.into_inner());
        let prefs = current_purpose_prefs();
        self.note_ignored_model(role, &state, &prefs);
        let launch = match launch::plan_with_prefs(
            self.layout(),
            &state,
            role,
            embed.as_ref(),
            reader,
            &prefs,
        ) {
            Ok(l) => l,
            Err(NotReady::NotInstalled) => {
                self.release();
                return self.finish(role, Err(RuntimeError::NotInstalled(role)));
            }
            Err(NotReady::Broken(why)) => {
                self.release();
                return self.finish(role, Err(RuntimeError::Broken(role, why)));
            }
        };
        let mut last = String::new();
        for _ in 0..PORT_TRIES {
            match self.spawn_and_wait(&launch) {
                Ok(r) => {
                    self.running = Some(r);
                    if check_update && !self.check_update(&state, &launch) {
                        return;
                    }
                    self.publish();
                    return self.finish(role, Ok(()));
                }
                Err(StartFail::PortTaken(why)) => last = why,
                Err(StartFail::Cancelled) => {
                    self.release();
                    return self.finish_cancelled(role);
                }
                Err(StartFail::Other(why)) => {
                    last = why;
                    break;
                }
            }
        }
        self.release();
        // A start that hangs fails only after load_timeout (and the stop after it), so
        // `max_failures` of them take that long: the window must cover them, or a stuck
        // load would never become Failed.
        let cfg = self.cfg();
        let one =
            cfg.load_timeout + cfg.grace + cfg.restart_backoff.last().copied().unwrap_or_default();
        let window = cfg
            .failure_window
            .max(one.saturating_mul(cfg.max_failures as u32));
        if self.count_failure(role, &last, window) {
            return self.finish(role, Err(RuntimeError::Failed(role, last)));
        }
        self.finish(role, Err(RuntimeError::Start(role, last)))
    }

    /// Makes the running server available to requests.
    fn publish(&mut self) {
        let Some(r) = &self.running else {
            return;
        };
        let mut g = self.shared.lock();
        g.ready = Some(Ready {
            role: r.role,
            feature: r.feature,
            file: r.file.clone(),
            port: r.port,
            key: r.key.clone(),
            caps: r.caps.clone(),
        });
        g.state = RuntimeState::Ready(r.role);
        g.pid = Some(r.child.id());
        g.last_used = Instant::now();
        g.swapping = false;
        drop(g);
        self.shared.cv.notify_all();
    }

    /// After an update, checks once that the new version answers one short request
    /// for its kind ([`probe_http`]). If it fails the previous version is restored
    /// and started instead; if it cannot be restored the role is left failed and
    /// the new version is not started again until "retry". An answer that says the
    /// address does not fit the model is not a failure: the server stays, and it
    /// is not started again. A passed check is recorded (see [`passed_checks`]) so
    /// it runs once per installed version, not on every launch while the previous
    /// version is kept.
    /// Returns whether the caller should go on publishing the running server; when it
    /// returns `false` the attempt has been finished here.
    fn check_update(&mut self, state: &InstalledState, launch: &ServerLaunch) -> bool {
        // A model file of the user's has no earlier version to go back to.
        let Some(feature) = launch.feature else {
            return true;
        };
        let Some(rec) = state.record(feature).filter(|r| r.previous.is_some()) else {
            return true;
        };
        let print = fingerprint(&rec.current);
        if passed_checks(self.layout()).get(feature.id()) == Some(&print) {
            return true;
        }
        let Some(r) = &self.running else {
            return true;
        };
        self.shared
            .log(&format!("[app] checking {} after the update", feature.id()));
        let port = r.port;
        let key = r.key.expose().to_string();
        let role = r.role;
        let timeout = self.cfg().check_timeout;
        // On its own thread, so closing the app or "unload now" does not wait for it.
        let conn = Arc::new(CheckConn::default());
        let (tx, rx) = mpsc::channel();
        let c = conn.clone();
        std::thread::spawn(move || {
            let _ = tx.send(check_request(port, &key, role, timeout, &c));
        });
        let answer = self.wait_for_check(&rx, port, &conn);
        // Not answered (still preparing, cancelled, or failed): end the request, so it
        // does not hold the server's one slot.
        conn.end();
        let why = match answer {
            None => {
                self.shared.log(&format!(
                    "[app] the check of {} was cancelled",
                    feature.id()
                ));
                self.stop_running();
                self.release();
                self.finish_cancelled(launch.role);
                return false;
            }
            Some(Ok(_)) => {
                self.shared
                    .log(&format!("[app] {} works after the update", feature.id()));
                if let Err(e) = record_check(self.layout(), feature, &print) {
                    self.shared
                        .log(&format!("[app] cannot record the passed check: {e}"));
                }
                return true;
            }
            Some(Err(CheckFail::StillPreparing)) => {
                // Working, just slow: keep it, and check again at the next start.
                self.shared.log(&format!(
                    "[app] {} has not answered its check yet but is working; keeping it",
                    feature.id()
                ));
                self.shared.lock().notice = Some(Notice::UpdateStillPreparing(feature));
                return true;
            }
            // The model is up. Stopping it and starting it again asks the same
            // wrong address and fails the same way (the classify log: listening,
            // "use /v1/systemone", stopped, a new port, the same error).
            Some(Err(CheckFail::EndpointMismatch(why))) => {
                self.shared.log(&format!(
                    "[app] {} says the endpoint does not fit the model ({}); keeping this server, not restarting",
                    feature.id(),
                    why
                ));
                self.shared.lock().notice = Some(Notice::EndpointMismatch);
                return true;
            }
            Some(Err(CheckFail::Failed(why))) => why,
        };
        self.shared.log(&format!(
            "[app] {} failed its check after the update: {}",
            feature.id(),
            why
        ));
        self.stop_running();
        let failed = match installer::roll_back(self.layout(), feature) {
            Ok(true) => {
                self.shared.lock().notice = Some(Notice::UpdateRolledBack(feature));
                self.start(launch.role, false);
                return false;
            }
            Ok(false) => why,
            Err(e) => format!("{why}; the previous version could not be restored: {e}"),
        };
        // Not restored: never start the version that just failed without the user asking.
        self.release();
        {
            let mut g = self.shared.lock();
            g.notice = Some(Notice::UpdateCheckFailed(feature, failed.clone()));
            g.failed.insert(launch.role, failed.clone());
            g.state = RuntimeState::Failed(launch.role);
        }
        self.finish(launch.role, Err(RuntimeError::Failed(launch.role, failed)));
        false
    }

    /// Waits for the answer to the check after an update; its request gives up after
    /// `check_timeout`. With no answer by then the server is "still preparing" if it
    /// showed signs of work in the last half of that time (it answered a `/health` asked
    /// after the request was sent, or wrote output after it), else stuck. A server that
    /// froze on the request may still have answered just before or around it, so those
    /// answers do not count. `None` when cancelled.
    fn wait_for_check(
        &mut self,
        rx: &mpsc::Receiver<CheckAnswer>,
        port: u16,
        conn: &CheckConn,
    ) -> Option<Result<(), CheckFail>> {
        let mut last_sign: Option<Instant> = None;
        // The request's own time limit is per read, so an answer that trickles in could
        // outlast it; this one is for the whole check (#16).
        let deadline = Instant::now() + self.cfg().check_timeout + self.cfg().poll;
        let mut log_seen = self.shared.lock().log_seq;
        let mut asked_health = Instant::now();
        // A health request runs on its own thread, so a stuck server cannot hold this up.
        let mut health_answer: Option<mpsc::Receiver<bool>> = None;
        loop {
            if self.shared.cancelled() {
                return None;
            }
            let answer = match rx.recv_timeout(self.cfg().poll) {
                Ok(answer) => Some(answer),
                Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() >= deadline => {
                    let timeout = self.cfg().check_timeout;
                    Some(CheckAnswer::TimedOut(format!(
                        "no whole answer within {timeout:?}"
                    )))
                }
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Some(Err(CheckFail::Failed(
                        "the check ended without an answer".into(),
                    )))
                }
            };
            if let Some(answer) = answer {
                // Recent signs only: a server that froze on the request may still have
                // answered `/health` around the time it got it.
                let recent = self.cfg().check_timeout / 2;
                let working = last_sign.is_some_and(|t| t.elapsed() < recent);
                return Some(judge_answer(answer, working));
            }
            let sent = conn.sent_at();
            let seq = self.shared.lock().log_seq;
            if seq != log_seen {
                log_seen = seq;
                if sent.is_some() {
                    last_sign = Some(Instant::now());
                }
            }
            if let Some(h) = &health_answer {
                match h.try_recv() {
                    Ok(true) => {
                        if sent.is_some_and(|at| asked_health >= at) {
                            last_sign = Some(Instant::now());
                        }
                        health_answer = None;
                    }
                    Ok(false) | Err(mpsc::TryRecvError::Disconnected) => health_answer = None,
                    Err(mpsc::TryRecvError::Empty) => {}
                }
            }
            if health_answer.is_none() && asked_health.elapsed() >= self.cfg().health_every {
                asked_health = Instant::now();
                let (tx, h) = mpsc::channel();
                std::thread::spawn(move || {
                    let _ = tx.send(health(port).is_some());
                });
                health_answer = Some(h);
            }
        }
    }

    fn open_log(&self) {
        let path = self.layout().runtime_log();
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        if fs::metadata(&path).is_ok_and(|m| m.len() > LOG_ROTATE_BYTES) {
            let _ = fs::rename(&path, path.with_extension("log.1"));
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .ok();
        *self
            .shared
            .log_file
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = file;
    }

    /// The reading kept for `role`'s next start, if it is for `role`.
    fn take_restart_file(&self, role: Role) -> Option<ModelFile> {
        let mut g = self.shared.lock();
        match g.restart_file.take() {
            Some((r, file)) if r == role => Some(file),
            other => {
                g.restart_file = other;
                None
            }
        }
    }

    fn spawn_and_wait(&mut self, launch: &ServerLaunch) -> Result<Running, StartFail> {
        let port = free_port().map_err(|e| StartFail::Other(format!("no free port: {e}")))?;
        let key = SecretString::new(random_key().map_err(StartFail::Other)?);
        // Read before the start, so a file replaced while it loads is not taken
        // for the one loaded. A failed attribute open keeps the path, size and
        // modified time, not a `[0; 4]` node. The next request reads the id
        // again and restarts when that size or time changed. A start that
        // cannot see the file keeps the reading from the request that
        // restarted it, when that reading is this path.
        let file = if launch.feature.is_none() {
            // After the launch was planned. A test hides the file here, the
            // same window a real start can lose when the file is replaced.
            self.hook(Hook::ReadStamp);
            let seen = ModelFile::see(&launch.model);
            let remembered = self
                .take_restart_file(launch.role)
                .filter(|file| file.path == launch.model);
            launch::stamp_for_start(seen, remembered.as_ref())
        } else {
            None
        };
        let args = launch.args(port, self.cfg().sleep_idle_secs);
        let mut cmd = (self.cfg().launcher)(launch, &args);
        cmd.env("LLAMA_API_KEY", key.expose())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let program = PathBuf::from(cmd.get_program());
        self.open_log();
        self.shared.log(&format!(
            "[app] starting the {} server on 127.0.0.1:{}",
            launch.role.alias(),
            port
        ));
        let since = self.shared.lock().log_seq;
        let mut child = child::spawn_guarded(&mut cmd)
            .map_err(|e| StartFail::Other(format!("cannot run {}: {}", launch.exe.display(), e)))?;
        if let Some(lock) = &self.lock {
            let _ =
                child::write_records(self.layout(), &[PidRecord::new(child.id(), &program)], lock);
        }
        {
            self.shared.lock().pid = Some(child.id());
        }
        let output = [
            drain(child.stdout.take(), &self.shared, &key),
            drain(child.stderr.take(), &self.shared, &key),
        ];
        match self.wait_ready(&mut child, launch.role, port, &key, since, &output) {
            Ok(()) => Ok(Running {
                role: launch.role,
                feature: launch.feature,
                file,
                port,
                key,
                caps: caps_for(launch),
                child,
                last_health: Instant::now(),
                health_fails: 0,
            }),
            Err(e) => {
                child::stop(&mut child, self.cfg().grace);
                if let Some(lock) = &self.lock {
                    let _ = child::write_records(self.layout(), &[], lock);
                }
                self.shared.lock().pid = None;
                Err(e)
            }
        }
    }

    fn wait_ready(
        &self,
        child: &mut Child,
        role: Role,
        port: u16,
        key: &SecretString,
        since: u64,
        output: &[Option<JoinHandle<()>>],
    ) -> Result<(), StartFail> {
        // `/health` says 503 while the model loads and 200 when it is ready (pinned for
        // b11945 by a test). Asked at growing intervals, each with a short timeout.
        let deadline = Instant::now() + self.cfg().load_timeout;
        let mut delay = Duration::from_millis(50);
        loop {
            if self.shared.cancelled() {
                return Err(StartFail::Cancelled);
            }
            if let Ok(Some(status)) = child.try_wait() {
                // Read all it printed before looking for a bind error. The pipes end
                // when it exits, unless something it started still holds them.
                let until = Instant::now() + OUTPUT_EOF_WAIT;
                while output.iter().flatten().any(|h| !h.is_finished()) && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(5));
                }
                // Only this server's lines: an earlier one may have had a bind error.
                let tail: Vec<String> = {
                    let g = self.shared.lock();
                    let new = usize::try_from(g.log_seq - since).unwrap_or(usize::MAX);
                    let skip = g.log_tail.len().saturating_sub(new);
                    g.log_tail.iter().skip(skip).cloned().collect()
                };
                let bind = tail.iter().any(|l| {
                    let l = l.to_ascii_lowercase();
                    l.contains("bind") || l.contains("address already in use")
                });
                let why = format!("the server exited ({status}) while starting");
                return Err(if bind {
                    StartFail::PortTaken(why)
                } else {
                    StartFail::Other(why)
                });
            }
            if health(port) == Some(200) {
                break;
            }
            if Instant::now() >= deadline {
                return Err(StartFail::Other(format!(
                    "the model did not load within {} s",
                    self.cfg().load_timeout.as_secs()
                )));
            }
            std::thread::sleep(delay);
            delay = (delay * 2).min(Duration::from_secs(1));
        }
        if serves_alias(port, key, role.alias()) {
            Ok(())
        } else if let Some(status) = exited_within(child, Duration::from_millis(200)) {
            // Ours answered /health and then died: a failed start, not a taken port.
            Err(StartFail::Other(format!(
                "the server exited ({status}) while starting"
            )))
        } else {
            Err(StartFail::PortTaken(format!(
                "port {port} answered without our key and alias"
            )))
        }
    }

    fn tick(&mut self) {
        let Some(r) = self.running.as_mut() else {
            if let Some((role, at)) = self.restart_at {
                if Instant::now() >= at {
                    self.restart_at = None;
                    {
                        let mut g = self.shared.lock();
                        g.state = RuntimeState::Restarting(role);
                    }
                    self.start(role, true);
                }
            }
            return;
        };
        if let Some(h) = &self.shared.cfg.test_hook {
            h(Hook::Tick);
        }
        if let Ok(Some(status)) = r.child.try_wait() {
            let why = format!("the server exited ({status})");
            return self.crashed(why);
        }
        let (suspect, idle) = {
            let mut g = self.shared.lock();
            let idle = g.in_flight == 0 && g.last_used.elapsed() >= self.shared.cfg.stop_idle;
            if idle {
                // Decided under the same lock that hands out endpoints: from here on no
                // request gets this server, so none can be cut off by the stop below.
                g.ready = None;
            }
            (std::mem::take(&mut g.suspect), idle)
        };
        // Not when it is about to be ended anyway: a failed check would count a crash and
        // restart a server nobody uses.
        if !idle && (suspect || r.last_health.elapsed() >= self.shared.cfg.health_every) {
            r.last_health = Instant::now();
            // Any HTTP answer counts as alive: a busy server may answer 503.
            if health(r.port).is_some() {
                r.health_fails = 0;
            } else {
                r.health_fails += 1;
                if r.health_fails >= 3 {
                    return self.crashed("the server stopped answering /health".into());
                }
            }
        }
        if idle {
            let role = r.role;
            self.hook(Hook::IdleStop);
            self.shared.log(&format!(
                "[app] unloading the {} server after idle time",
                role.alias()
            ));
            self.stop_running();
            self.release();
            self.shared.lock().state = RuntimeState::Stopped;
            self.shared.cv.notify_all();
        }
    }

    fn crashed(&mut self, why: String) {
        let Some(role) = self.running.as_ref().map(|r| r.role) else {
            return;
        };
        self.shared.log(&format!("[app] {why}"));
        self.stop_running();
        let gave_up = self.count_failure(role, &why, self.cfg().failure_window);
        let mut g = self.shared.lock();
        if gave_up {
            g.last_error = Some(RuntimeError::Failed(role, why));
            drop(g);
            self.release();
        } else {
            let n = self.failures.get(&role).map_or(1, |l| l.len());
            let backoff = &self.shared.cfg.restart_backoff;
            let wait = backoff
                .get(n - 1)
                .or(backoff.last())
                .copied()
                .unwrap_or_default();
            g.state = RuntimeState::Restarting(role);
            g.last_error = Some(RuntimeError::Start(role, why));
            drop(g);
            self.restart_at = Some((role, Instant::now() + wait));
        }
        self.shared.cv.notify_all();
    }
}

/// Copies a pipe of the server into the log, without the key, until it ends; the
/// handle tells when.
fn drain(
    pipe: Option<impl Read + Send + 'static>,
    shared: &Arc<Shared>,
    key: &SecretString,
) -> Option<JoinHandle<()>> {
    let pipe = pipe?;
    let shared = shared.clone();
    let key = key.clone();
    std::thread::Builder::new()
        .name("llama-output".into())
        .spawn(move || {
            for line in BufReader::new(pipe).lines() {
                let Ok(line) = line else {
                    break;
                };
                shared.log(&crate::secrets::redact(&line, &key));
            }
        })
        .ok()
}

/// A port nobody listens on now. Another program may take it before the server does;
/// the start then fails and is tried with a new port.
fn free_port() -> std::io::Result<u16> {
    Ok(TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

/// Names one installed version of a feature: its runtime folder and file hashes.
fn fingerprint(set: &FileSet) -> String {
    let mut shas: Vec<&str> = set.blobs.iter().map(|b| b.sha256.as_str()).collect();
    shas.sort_unstable();
    format!(
        "{}|{}",
        set.runtime.as_deref().unwrap_or(""),
        shas.join(",")
    )
}

/// Feature id to [`fingerprint`] of the version that passed its check after an update.
/// A missing or unreadable file means nothing has passed yet.
fn passed_checks(layout: &Layout) -> BTreeMap<String, String> {
    fs::read_to_string(layout.update_checks_file())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

/// Only the holder of the runtime lock (the supervisor thread) writes this file. The
/// new content is on disk before it replaces the old; on failure no temporary file is
/// left behind.
fn record_check(layout: &Layout, feature: Feature, print: &str) -> std::io::Result<()> {
    let mut all = passed_checks(layout);
    all.insert(feature.id().to_string(), print.to_string());
    let path = layout.update_checks_file();
    let dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(serde_json::to_string_pretty(&all)?.as_bytes())?;
    tmp.as_file().sync_all()?;
    // A failed persist hands the temporary file back; dropping it deletes it.
    tmp.persist(&path).map_err(|e| e.error)?;
    Ok(())
}

/// 32 random bytes from the operating system, as hex.
pub fn random_key() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|e| format!("no random numbers: {e}"))?;
    Ok(hex::encode(bytes))
}

fn short_agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_millis(500))
        .timeout(Duration::from_secs(2))
        .build()
}

/// The exit status of `child` if it ends within `wait`.
fn exited_within(child: &mut Child, wait: Duration) -> Option<std::process::ExitStatus> {
    let until = Instant::now() + wait;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Some(status),
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            _ => return None,
        }
    }
}

/// The status of `GET /health`; `None` without an HTTP answer.
fn health(port: u16) -> Option<u16> {
    match short_agent()
        .get(&format!("http://127.0.0.1:{port}/health"))
        .call()
    {
        Ok(r) => Some(r.status()),
        Err(ureq::Error::Status(s, _)) => Some(s),
        Err(_) => None,
    }
}

/// Whether `GET /v1/models` with our key lists `alias`.
fn serves_alias(port: u16, key: &SecretString, alias: &str) -> bool {
    let Ok(resp) = short_agent()
        .get(&format!("http://127.0.0.1:{port}/v1/models"))
        .set("Authorization", &format!("Bearer {}", key.expose()))
        .call()
    else {
        return false;
    };
    let Ok(v) = resp.into_json::<serde_json::Value>() else {
        return false;
    };
    v["data"]
        .as_array()
        .is_some_and(|d| d.iter().any(|m| m["id"].as_str() == Some(alias)))
}

static REGISTRY: OnceLock<Mutex<HashMap<PathBuf, Arc<RuntimeSupervisor>>>> = OnceLock::new();

#[cfg(not(test))]
fn purpose_slot() -> &'static Mutex<PurposePrefs> {
    static SLOT: OnceLock<Mutex<PurposePrefs>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(PurposePrefs::default()))
}

/// Runs `f` on the purpose choices the next launch will read.
///
/// The running app keeps one slot for the process: the window publishes it and
/// the server thread reads it. Tests do not. A frame publishes on whichever
/// thread is drawing, and one shared slot lets that publish fall in the middle
/// of another test. Each test thread therefore has its own slot.
fn with_purpose_prefs<R>(f: impl FnOnce(&mut PurposePrefs) -> R) -> R {
    #[cfg(test)]
    {
        thread_local! {
            static SLOT: Mutex<PurposePrefs> = Mutex::new(PurposePrefs::default());
        }
        SLOT.with(|slot| {
            let mut prefs = slot.lock().unwrap_or_else(|e| e.into_inner());
            f(&mut prefs)
        })
    }
    #[cfg(not(test))]
    {
        let mut prefs = purpose_slot().lock().unwrap_or_else(|e| e.into_inner());
        f(&mut prefs)
    }
}

/// The purpose choices the next launch will read. The install list publishes
/// them; a launch that happens first still sees the default (no saved model,
/// image toggle unset), which is the previous behaviour.
pub fn current_purpose_prefs() -> PurposePrefs {
    with_purpose_prefs(|prefs| prefs.clone())
}

/// Which purposes need their server started again because the saved model changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PurposePrefChange {
    pub classify: bool,
    pub vision: bool,
    pub script: bool,
}

/// Remembers `prefs` for the next launch. Returns which purposes changed, so a
/// running server of that purpose can be stopped and started on the new model.
pub fn publish_purpose_prefs(prefs: PurposePrefs) -> PurposePrefChange {
    with_purpose_prefs(|slot| {
        let old = slot.clone();
        *slot = prefs.clone();
        PurposePrefChange {
            // A leftover `classify` key is not a model change. The toggle is.
            classify: old.see_images != prefs.see_images,
            vision: old.active_models.get(Role::Vision.alias())
                != prefs.active_models.get(Role::Vision.alias()),
            script: old.active_models.get(Role::Script.alias())
                != prefs.active_models.get(Role::Script.alias()),
        }
    })
}

fn registry() -> MutexGuard<'static, HashMap<PathBuf, Arc<RuntimeSupervisor>>> {
    REGISTRY
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// The process's supervisor for `layout`'s data folder, made on first use. Every
/// window shares it.
pub fn for_layout(layout: &Layout) -> Arc<RuntimeSupervisor> {
    registry()
        .entry(layout.root.clone())
        .or_insert_with(|| RuntimeSupervisor::new(SupervisorConfig::new(layout.clone())))
        .clone()
}

/// The process's supervisor for `cfg`'s data folder, made with `cfg` if there is none
/// yet (tests use it to put in a fake server).
pub fn register(cfg: SupervisorConfig) -> Arc<RuntimeSupervisor> {
    registry()
        .entry(cfg.layout.root.clone())
        .or_insert_with(|| RuntimeSupervisor::new(cfg))
        .clone()
}

/// The supervisor for `root` if one was made.
pub fn existing(root: &Path) -> Option<Arc<RuntimeSupervisor>> {
    registry().get(root).cloned()
}

/// Ends every server; for app exit.
pub fn shutdown_all() {
    let all: Vec<_> = registry().drain().map(|(_, s)| s).collect();
    for s in all {
        s.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::sync::Arc;

    /// A child that stays up while the stand-in answers HTTP in this process.
    /// Windows has no `sleep` or `false` on PATH.
    fn stay_up() -> std::process::Command {
        #[cfg(windows)]
        {
            let mut cmd = std::process::Command::new("cmd");
            cmd.args(["/C", "ping -n 3600 127.0.0.1 >NUL"]);
            cmd
        }
        #[cfg(not(windows))]
        {
            let mut cmd = std::process::Command::new("sleep");
            cmd.arg("3600");
            cmd
        }
    }

    fn fail_now() -> std::process::Command {
        #[cfg(windows)]
        {
            let mut cmd = std::process::Command::new("cmd");
            cmd.args(["/C", "exit 1"]);
            cmd
        }
        #[cfg(not(windows))]
        {
            std::process::Command::new("false")
        }
    }

    /// Sends the hook onward and removes it. Drop runs on assertion failure too.
    struct Release {
        go: Option<mpsc::Sender<()>>,
        clear: Option<Arc<super::Shared>>,
    }

    impl Drop for Release {
        fn drop(&mut self) {
            if let Some(go) = self.go.take() {
                let _ = go.send(());
            }
            if let Some(shared) = self.clear.take() {
                *shared.log_after_file.lock().unwrap() = None;
            }
        }
    }

    /// One thread's publish is invisible to another. A process-wide slot would
    /// let a frame on a second thread replace this thread's toggle before the
    /// assertion.
    #[test]
    fn purpose_prefs_stay_on_the_thread_that_published_them() {
        use std::thread;
        use std::time::Duration;

        use crate::llm::launch::PurposePrefs;

        struct Restore(PurposePrefs);
        impl Drop for Restore {
            fn drop(&mut self) {
                let _ = super::publish_purpose_prefs(self.0.clone());
            }
        }

        let (ready_tx, ready_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let other = thread::spawn(move || {
            let _restore = Restore(super::current_purpose_prefs());
            let on = PurposePrefs {
                see_images: Some(true),
                ..PurposePrefs::default()
            };
            let _ = super::publish_purpose_prefs(on);
            let _ = ready_tx.send(());
            let _ = release_rx.recv_timeout(Duration::from_secs(5));
            assert_eq!(
                super::current_purpose_prefs().see_images,
                Some(true),
                "another thread's publish replaced this thread's toggle"
            );
        });
        ready_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the other thread published");
        let _restore = Restore(super::current_purpose_prefs());
        let off = PurposePrefs {
            see_images: Some(false),
            ..PurposePrefs::default()
        };
        let _ = super::publish_purpose_prefs(off);
        assert_eq!(super::current_purpose_prefs().see_images, Some(false));
        let _ = release_tx.send(());
        other.join().expect("the other thread");
    }

    /// A changed image toggle or a changed vision/script model is a purpose
    /// change. Publishing the same prefs again is not. A leftover classify id
    /// is not either. The slot is per thread, so a frame on another thread
    /// cannot publish between these checks.
    #[test]
    fn a_purpose_change_is_reported_when_the_toggle_or_the_model_changes() {
        use crate::llm::launch::PurposePrefs;
        use crate::llm::manifest::Feature;

        struct Restore(PurposePrefs);
        impl Drop for Restore {
            fn drop(&mut self) {
                let _ = super::publish_purpose_prefs(self.0.clone());
            }
        }
        let _restore = Restore(super::current_purpose_prefs());

        let baseline = PurposePrefs::default();
        let _ = super::publish_purpose_prefs(baseline.clone());

        let mut images_on = baseline.clone();
        images_on.see_images = Some(true);
        let change = super::publish_purpose_prefs(images_on.clone());
        assert!(change.classify, "the image toggle is a classify change");
        assert!(!change.vision);
        assert!(!change.script);
        assert_eq!(
            super::publish_purpose_prefs(images_on.clone()),
            super::PurposePrefChange::default(),
            "the same toggle again changes nothing"
        );

        let mut vision = images_on.clone();
        vision
            .active_models
            .insert(Role::Vision.alias().into(), Feature::Vision.id().into());
        let change = super::publish_purpose_prefs(vision.clone());
        assert!(change.vision, "a new vision model is a vision change");
        assert!(!change.classify);
        assert!(!change.script);

        let mut script = vision.clone();
        script
            .active_models
            .insert(Role::Script.alias().into(), Feature::Script.id().into());
        let change = super::publish_purpose_prefs(script.clone());
        assert!(change.script, "a new script model is a script change");
        assert!(!change.vision);
        assert!(!change.classify);

        let mut leftover = script.clone();
        leftover.active_models.insert(
            Role::Classify.alias().into(),
            Feature::ClassifyImages.id().into(),
        );
        assert_eq!(
            super::publish_purpose_prefs(leftover),
            super::PurposePrefChange::default(),
            "a leftover classify id is ignored"
        );

        let off = super::publish_purpose_prefs(baseline);
        assert!(off.classify, "clearing the toggle is a classify change");
        assert!(off.vision);
        assert!(off.script);
    }

    #[test]
    fn a_logged_line_is_in_the_file_before_the_tail() {
        let tmp = tempfile::tempdir().unwrap();
        let layout = crate::llm::store::Layout::new(tmp.path().join("data"));
        let path = layout.runtime_log();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .unwrap();
        let sup = RuntimeSupervisor::new(SupervisorConfig::new(layout));
        *sup.shared.log_file.lock().unwrap() = Some(file);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (go_tx, go_rx) = mpsc::channel();
        let go_rx = Arc::new(std::sync::Mutex::new(go_rx));
        let wait = go_rx.clone();
        *sup.shared.log_after_file.lock().unwrap() = Some(Arc::new(move || {
            let _ = entered_tx.send(());
            let _ = wait.lock().unwrap().recv();
        }));
        // Unblock the hook if an assertion fails, and do not leave it installed.
        let shared_for_clear = Arc::clone(&sup.shared);
        let release = Release {
            go: Some(go_tx),
            clear: Some(shared_for_clear),
        };
        let shared = Arc::clone(&sup.shared);
        let logger = std::thread::spawn(move || shared.log("marker-line"));
        entered_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("the file write did not finish");
        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert!(
            on_disk.contains("marker-line"),
            "the file is written before the tail is published, got {on_disk:?}"
        );
        assert!(
            !sup.status()
                .log_tail
                .iter()
                .any(|l| l.contains("marker-line")),
            "the tail was published before the file write"
        );
        drop(release);
        logger.join().unwrap();
        assert!(sup
            .status()
            .log_tail
            .iter()
            .any(|l| l.contains("marker-line")));
    }

    #[test]
    fn the_script_and_image_models_are_asked_not_to_think() {
        let cfg = SupervisorConfig::new(crate::llm::store::Layout::new("/x".into()));
        let with = |role, feature| {
            target(
                role,
                feature,
                1,
                SecretString::default(),
                Capabilities::default(),
                &cfg,
            )
        };
        let of = |role| with(role, None);
        for role in [Role::Script, Role::Vision] {
            assert_eq!(
                of(role).thinking_off,
                ThinkingOff::ChatTemplateKwargs,
                "{role:?}"
            );
        }
        assert_eq!(of(Role::Classify).thinking_off, ThinkingOff::None);
        // Of the question readers only Gemma 4 thinks; Qwen3-4B-Instruct-2507 does not.
        let gemma = with(Role::Extract, Some(Feature::QueryGemma4));
        assert_eq!(gemma.thinking_off, ThinkingOff::ChatTemplateKwargs);
        assert_eq!(gemma.temperature, Some(0.0));
        let qwen = with(Role::Extract, Some(Feature::QueryQwen3));
        assert_eq!(qwen.thinking_off, ThinkingOff::None);
        assert_eq!(
            with(Role::Embed, Some(Feature::QueryGemma4)).thinking_off,
            ThinkingOff::None,
            "only a chat role is asked"
        );
        assert_eq!(of(Role::Extract).temperature, Some(0.0));
        assert_eq!(of(Role::Script).temperature, None);
    }

    #[test]
    fn a_big_model_has_minutes_to_load() {
        let cfg = SupervisorConfig::new(crate::llm::store::Layout::new("/x".into()));
        assert!(cfg.load_timeout >= Duration::from_secs(10 * 60));
        assert!(cfg.check_timeout <= Duration::from_secs(30));
    }

    #[test]
    fn a_check_reply_counts_only_with_status_200_and_a_message() {
        let ok = r#"{"choices":[{"message":{"role":"assistant","content":"OK"}}]}"#;
        let reply = |status: &str, body: &str| format!("HTTP/1.1 {status} X\r\nA: b\r\n\r\n{body}");
        assert_eq!(
            reply_to_check(&reply("200", ok), "k", Role::Script),
            CheckAnswer::Answered
        );
        assert_eq!(
            reply_to_check(&reply("200", "{}"), "k", Role::Script),
            CheckAnswer::Failed("HTTP 200: {}".into())
        );
        assert!(matches!(
            reply_to_check(&reply("500", ok), "k", Role::Script),
            CheckAnswer::Failed(_)
        ));
        assert_eq!(
            reply_to_check(&reply("401", "bad key sk-1"), "sk-1", Role::Script),
            CheckAnswer::Failed("HTTP 401: bad key ***".into())
        );
        assert_eq!(
            reply_to_check("", "k", Role::Script),
            CheckAnswer::Failed("HTTP : ".into())
        );
        // No key: the text is kept as it is.
        assert_eq!(
            reply_to_check(&reply("401", "no key"), "", Role::Script),
            CheckAnswer::Failed("HTTP 401: no key".into())
        );
        // A key across the 200-character cut is still hidden, not half shown.
        let long = format!("{}sk-secret-1", "x".repeat(195));
        assert_eq!(
            reply_to_check(&reply("401", &long), "sk-secret-1", Role::Script),
            CheckAnswer::Failed(format!("HTTP 401: {}***", "x".repeat(195)))
        );
    }

    #[test]
    fn the_probe_uses_systemone_for_a_decision_model_and_chat_for_the_rest() {
        for role in [Role::Script, Role::Vision, Role::Embed, Role::Extract] {
            let (path, body) = probe_http(role);
            assert_eq!(path, "/v1/chat/completions", "{role:?}");
            assert_eq!(body["model"], role.alias());
            assert_eq!(body["messages"][1]["content"], "Reply with OK.");
        }
        let (path, body) = probe_http(Role::Classify);
        assert_eq!(path, "/v1/systemone");
        assert!(body["state"].as_str().is_some_and(|s| !s.is_empty()));
        let q = &body["questions"]["q"];
        assert_eq!(q["type"], "choice");
        assert!(q["instructions"].as_str().is_some_and(|s| !s.is_empty()));
        let criteria = q["criteria"].as_object().expect("criteria object");
        assert!(criteria.len() >= 2, "{criteria:?}");
    }

    #[test]
    fn a_systemone_answer_counts_and_an_endpoint_mismatch_is_not_a_failed_server() {
        let answers = r#"{"model":"classify","answers":{"q":{"type":"choice","choice":"yes","probabilities":{"yes":0.8,"no":0.2},"confidence":0.6}},"usage":{"input_tokens":10,"output_tokens":0}}"#;
        let reply = |status: &str, body: &str| format!("HTTP/1.1 {status} X\r\nA: b\r\n\r\n{body}");
        assert_eq!(
            reply_to_check(&reply("200", answers), "k", Role::Classify),
            CheckAnswer::Answered
        );
        // A decision answer is not a chat message.
        assert!(matches!(
            reply_to_check(&reply("200", answers), "k", Role::Script),
            CheckAnswer::Failed(_)
        ));
        let err = r#"{"error":{"code":501,"message":"This model is a decision model without text generation, use /v1/systemone","type":"not_supported_error"}}"#;
        assert!(matches!(
            reply_to_check(&reply("501", err), "k", Role::Classify),
            CheckAnswer::EndpointMismatch(_)
        ));
        // The same words on a chat role are a failed check, not a kept server.
        for role in [Role::Script, Role::Vision] {
            assert!(
                matches!(
                    reply_to_check(&reply("501", err), "k", role),
                    CheckAnswer::Failed(_)
                ),
                "{role:?}"
            );
        }
        let empty = r#"{"answers":{}}"#;
        assert!(matches!(
            reply_to_check(&reply("200", empty), "k", Role::Classify),
            CheckAnswer::Failed(_)
        ));
        let infill = r#"{"error":{"message":"Infill is not supported by this model"}}"#;
        assert!(matches!(
            reply_to_check(&reply("501", infill), "", Role::Classify),
            CheckAnswer::EndpointMismatch(_)
        ));
        for role in [Role::Script, Role::Vision] {
            assert!(
                matches!(
                    reply_to_check(&reply("501", infill), "", role),
                    CheckAnswer::Failed(_)
                ),
                "{role:?}"
            );
        }
        assert_eq!(
            judge_answer(CheckAnswer::EndpointMismatch("x".into()), true),
            Err(CheckFail::EndpointMismatch("x".into()))
        );
    }

    #[test]
    fn an_endpoint_mismatch_notice_uses_the_classify_message() {
        for lang in crate::config::Language::all() {
            let i18n = I18n::new(*lang);
            assert_eq!(
                Notice::EndpointMismatch.text(&i18n),
                i18n.classify_wrong_endpoint()
            );
        }
        assert_eq!(
            Notice::EndpointMismatch.message(crate::config::Language::Korean),
            I18n::new(crate::config::Language::Korean).classify_wrong_endpoint()
        );
        assert_eq!(
            Notice::EndpointMismatch.message(crate::config::Language::English),
            I18n::new(crate::config::Language::English).classify_wrong_endpoint()
        );
    }

    #[test]
    fn a_check_timing_out_while_the_server_works_is_still_preparing() {
        let late = || CheckAnswer::TimedOut("timed out reading response".into());
        assert_eq!(judge_answer(late(), true), Err(CheckFail::StillPreparing));
        assert_eq!(
            judge_answer(late(), false),
            Err(CheckFail::Failed("timed out reading response".into()))
        );
        assert_eq!(
            judge_answer(CheckAnswer::Failed("500".into()), true),
            Err(CheckFail::Failed("500".into()))
        );
        assert_eq!(judge_answer(CheckAnswer::Answered, false), Ok(()));
    }

    use super::*;
    use crate::llm::store::BlobRef;

    /// Embedding while the running server's change time was missing stores the
    /// first real one on that stamp. Dropping the adopt call, or the write in
    /// [`RuntimeSupervisor::adopt_model_change_time`], leaves it at zero
    /// (히나타, PR #40).
    #[cfg(windows)]
    #[test]
    fn the_running_server_learns_a_change_time_when_embedding() {
        use crate::search::engine::{LocalModels, Models};
        use crate::search::models::EmbedModel;

        let tmp = tempfile::tempdir().unwrap();
        let layout = crate::llm::store::Layout::new(tmp.path().join("data"));
        let model_path = tmp.path().join("m.gguf");
        std::fs::write(&model_path, crate::gguf::with_payload(b"model one")).unwrap();
        let real = ModelFile::of(&model_path).expect("model file");
        assert!(real.node_known, "the file id was read");
        assert_ne!(real.node[3], 0, "the change time was read");
        let mut missing = real.clone();
        missing.node[3] = 0;
        missing.change_known = false;

        let mut cfg = SupervisorConfig::new(layout.clone());
        cfg.request_timeout = Duration::from_millis(200);
        let sup = register(cfg);
        struct Stop(Arc<RuntimeSupervisor>);
        impl Drop for Stop {
            fn drop(&mut self) {
                self.0.shutdown();
            }
        }
        let _stop = Stop(sup.clone());
        {
            let mut g = sup.shared.lock();
            g.state = RuntimeState::Ready(Role::Embed);
            g.ready = Some(Ready {
                role: Role::Embed,
                feature: None,
                file: Some(missing),
                port: 1,
                key: SecretString::default(),
                caps: Capabilities {
                    embeddings: true,
                    ..Capabilities::default()
                },
            });
        }

        let models = LocalModels { layout };
        let model = EmbedModel {
            file: Some(model_path),
            feature: None,
            ..EmbedModel::default()
        };
        let _ = models.embed(&model, &["hello".into()], false);
        let stored = sup
            .shared
            .lock()
            .ready
            .as_ref()
            .and_then(|r| r.file.clone())
            .expect("the server stamp");
        assert_eq!(stored.node[3], real.node[3]);
        assert!(stored.node_known);
    }

    /// A failed open stores metadata. The next embed reads the file and, when
    /// the size and modified time match, replaces that metadata. A different
    /// file does not. Dropping the write, or always overwriting, fails this
    /// (issue #43).
    #[test]
    fn a_reread_after_a_failed_open_updates_the_running_stamp() {
        use crate::search::engine::{LocalModels, Models};
        use crate::search::models::EmbedModel;

        let tmp = tempfile::tempdir().unwrap();
        let layout = crate::llm::store::Layout::new(tmp.path().join("data"));
        let model_path = tmp.path().join("m.gguf");
        std::fs::write(&model_path, crate::gguf::with_payload(b"model one")).unwrap();
        let real = ModelFile::of(&model_path).expect("model file");
        let started = real.meta().into_stamp();
        assert!(started.open_failed());

        let mut cfg = SupervisorConfig::new(layout.clone());
        cfg.request_timeout = Duration::from_millis(200);
        let sup = register(cfg);
        struct Stop(Arc<RuntimeSupervisor>);
        impl Drop for Stop {
            fn drop(&mut self) {
                self.0.shutdown();
            }
        }
        let _stop = Stop(sup.clone());
        {
            let mut g = sup.shared.lock();
            g.state = RuntimeState::Ready(Role::Embed);
            g.ready = Some(Ready {
                role: Role::Embed,
                feature: None,
                file: Some(started),
                port: 1,
                key: SecretString::default(),
                caps: Capabilities {
                    embeddings: true,
                    ..Capabilities::default()
                },
            });
        }
        let models = LocalModels { layout };
        let model = EmbedModel {
            file: Some(model_path),
            feature: None,
            ..EmbedModel::default()
        };
        let _ = models.embed(&model, &["hello".into()], false);
        let stored = sup
            .shared
            .lock()
            .ready
            .as_ref()
            .and_then(|r| r.file.clone())
            .expect("the server stamp");
        assert!(
            stored.same_as(&real),
            "the re-read replaced the metadata from the failed open"
        );
        assert!(!stored.open_failed());

        let mut other = real.clone();
        other.size = other.size.saturating_add(1);
        sup.remember_started_file(Role::Embed, &other);
        let kept = sup
            .shared
            .lock()
            .ready
            .as_ref()
            .and_then(|r| r.file.clone())
            .expect("the stamp stays");
        assert!(
            kept.same_as(&real),
            "a different file does not replace the running stamp"
        );

        let _ = models.embed(&model, &["again".into()], false);
        let again = sup
            .shared
            .lock()
            .ready
            .as_ref()
            .and_then(|r| r.file.clone())
            .expect("still stored");
        assert!(
            again.same_as(&real),
            "the same file on the next request does not restart the stamp"
        );
    }

    /// The server started with no model file. The file is here now, so that
    /// server is started again and this request waits. The windows stay open:
    /// nothing is unloaded and the app is not closing.
    #[test]
    fn a_model_file_that_appears_restarts_only_the_server() {
        use crate::search::engine::{LocalModels, Models};
        use crate::search::models::{EmbedModel, MODEL_CHANGING};

        let tmp = tempfile::tempdir().unwrap();
        let layout = crate::llm::store::Layout::new(tmp.path().join("data"));
        let model_path = tmp.path().join("m.gguf");
        std::fs::write(&model_path, crate::gguf::with_payload(b"model one")).unwrap();
        let mut cfg = SupervisorConfig::new(layout.clone());
        cfg.request_timeout = Duration::from_millis(200);
        let sup = register(cfg);
        struct Stop(Arc<RuntimeSupervisor>);
        impl Drop for Stop {
            fn drop(&mut self) {
                self.0.shutdown();
            }
        }
        let _stop = Stop(sup.clone());
        sup.ready_for_test(None, None);

        let models = LocalModels {
            layout: layout.clone(),
        };
        let model = EmbedModel {
            file: Some(model_path.clone()),
            feature: None,
            ..EmbedModel::default()
        };
        let err = models
            .embed(&model, &["hello".into()], false)
            .expect_err("the server that started without the file is not serving");
        assert_eq!(err, MODEL_CHANGING);
        let (stops, unloads, closing, shut_down) = sup.test_stop_state();
        assert_eq!(stops, 1, "the runtime server is reloaded once");
        assert_eq!(unloads, 0, "unload all is not asked");
        assert!(!closing, "the windows stay open");
        assert!(!shut_down, "the app is not closing");
        assert!(
            sup.shared
                .lock()
                .ready
                .as_ref()
                .and_then(|r| r.file.as_ref())
                .is_none(),
            "the file is not stored on the server that started without it"
        );
    }

    /// A pinned server has a feature. A user file is not that server, and the
    /// file check must not reload it.
    #[test]
    fn a_pinned_server_is_not_restarted_for_a_user_file() {
        use crate::search::engine::{LocalModels, Models};
        use crate::search::models::{EmbedModel, MODEL_CHANGING};

        let tmp = tempfile::tempdir().unwrap();
        let layout = crate::llm::store::Layout::new(tmp.path().join("data"));
        let model_path = tmp.path().join("m.gguf");
        std::fs::write(&model_path, crate::gguf::with_payload(b"model one")).unwrap();
        let mut cfg = SupervisorConfig::new(layout.clone());
        cfg.request_timeout = Duration::from_millis(200);
        let sup = register(cfg);
        struct Stop(Arc<RuntimeSupervisor>);
        impl Drop for Stop {
            fn drop(&mut self) {
                self.0.shutdown();
            }
        }
        let _stop = Stop(sup.clone());
        sup.ready_for_test(Some(Feature::EmbedGemma2), None);

        let models = LocalModels { layout };
        let model = EmbedModel {
            file: Some(model_path),
            feature: None,
            ..EmbedModel::default()
        };
        let err = models
            .embed(&model, &["hello".into()], false)
            .expect_err("a pinned server is not this file");
        assert_eq!(err, MODEL_CHANGING);
        let (stops, unloads, closing, shut_down) = sup.test_stop_state();
        assert_eq!(stops, 0, "a pinned server is not reloaded for a user file");
        assert_eq!((unloads, closing, shut_down), (0, false, false));
    }

    /// [`remember_started_file`] writes only the running user-file server.
    /// Another role, or a pinned feature, is left as it is.
    #[test]
    fn remember_started_file_checks_the_role_and_the_feature() {
        let tmp = tempfile::tempdir().unwrap();
        let layout = crate::llm::store::Layout::new(tmp.path().join("data"));
        let model_path = tmp.path().join("m.gguf");
        std::fs::write(&model_path, crate::gguf::with_payload(b"model one")).unwrap();
        let real = ModelFile::of(&model_path).expect("model file");
        let started = real.meta().into_stamp();
        let sup = register(SupervisorConfig::new(layout));
        struct Stop(Arc<RuntimeSupervisor>);
        impl Drop for Stop {
            fn drop(&mut self) {
                self.0.shutdown();
            }
        }
        let _stop = Stop(sup.clone());
        sup.ready_for_test(None, Some(started.clone()));

        sup.remember_started_file(Role::Extract, &real);
        let kept = sup
            .shared
            .lock()
            .ready
            .as_ref()
            .unwrap()
            .file
            .clone()
            .unwrap();
        assert!(kept.open_failed(), "another role is not this server");

        {
            let mut g = sup.shared.lock();
            g.ready.as_mut().unwrap().feature = Some(Feature::EmbedGemma2);
        }
        sup.remember_started_file(Role::Embed, &real);
        let kept = sup
            .shared
            .lock()
            .ready
            .as_ref()
            .unwrap()
            .file
            .clone()
            .unwrap();
        assert!(kept.open_failed(), "a pinned server keeps its stamp");

        sup.ready_for_test(None, Some(started));
        sup.remember_started_file(Role::Embed, &real);
        let stored = sup
            .shared
            .lock()
            .ready
            .as_ref()
            .unwrap()
            .file
            .clone()
            .unwrap();
        assert!(
            stored.same_as(&real),
            "the running user-file server takes the matching reading"
        );
    }

    /// The request that restarts a server keeps its reading, and the next real
    /// start uses it when that start cannot see the file. The start after that
    /// has consumed the reading. Another path, another role, and a failed open
    /// are not stored. [`RuntimeSupervisor::model_changed`] drops only this
    /// role's reading.
    ///
    /// Hiding the file at [`Hook::ReadStamp`] is the race itself: the launch
    /// was planned while the file was here. A stand-in answers `/health` on
    /// the port the supervisor picked, so this goes through [`Worker::spawn_and_wait`].
    #[test]
    fn a_real_start_stores_the_remembered_reading_once() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::{TcpListener, TcpStream};
        use std::sync::atomic::{AtomicBool, Ordering};

        use crate::llm::launch::{EmbedSource, Seen};
        use crate::llm::store::RuntimeRecord;
        use crate::search::engine::{override_next_seen, LocalModels, Models};
        use crate::search::models::{EmbedModel, MODEL_CHANGING};

        fn diverge(path: &std::path::Path, remembered: &ModelFile) {
            std::fs::write(
                path,
                crate::gguf::with_payload(
                    b"model one rewritten so a live read is a different file",
                ),
            )
            .unwrap();
            let live = ModelFile::of(path).expect("the rewritten file");
            assert!(
                !live.same_as(remembered),
                "the file on disk is no longer the remembered reading"
            );
        }

        fn flag<'a>(args: &'a [String], name: &str) -> &'a str {
            args.windows(2)
                .find(|pair| pair[0] == name)
                .map(|pair| pair[1].as_str())
                .unwrap_or("")
        }

        fn answer(mut stream: TcpStream, alias: &str) {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let Ok(peer) = stream.try_clone() else {
                return;
            };
            let mut reader = BufReader::new(peer);
            let mut first = String::new();
            if reader.read_line(&mut first).unwrap_or(0) == 0 {
                return;
            }
            let path = first.split_whitespace().nth(1).unwrap_or("");
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" || line == "\n" {
                    break;
                }
            }
            let body = if path == "/v1/models" {
                format!(r#"{{"object":"list","data":[{{"id":"{alias}"}}]}}"#)
            } else {
                r#"{"status":"ok"}"#.to_string()
            };
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body.as_bytes());
            let _ = stream.flush();
        }

        /// Keeps the port open in this process. The supervisor still wants a
        /// live child, so the command only has to stay up.
        fn stand_in(args: &[String]) -> Command {
            let port: u16 = flag(args, "--port").parse().unwrap_or(0);
            let alias = flag(args, "--alias").to_string();
            let mut bound = None;
            for _ in 0..20 {
                match TcpListener::bind(("127.0.0.1", port)) {
                    Ok(listener) => {
                        bound = Some(listener);
                        break;
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
            if let Some(listener) = bound {
                std::thread::spawn(move || {
                    for conn in listener.incoming() {
                        let Ok(stream) = conn else { continue };
                        let alias = alias.clone();
                        std::thread::spawn(move || answer(stream, &alias));
                    }
                });
                stay_up()
            } else {
                fail_now()
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let layout = crate::llm::store::Layout::new(tmp.path().join("data"));
        let model = tmp.path().join("m.gguf");
        std::fs::write(&model, crate::gguf::with_payload(b"model one")).unwrap();
        let real = ModelFile::of(&model).expect("the model file");
        let other_path = tmp.path().join("other.gguf");
        std::fs::write(&other_path, b"model two").unwrap();
        let other = ModelFile::of(&other_path).expect("the other file");
        assert_ne!(other.path, real.path);

        let exe = layout
            .runtime_root()
            .join("llama-b0-test")
            .join("bin")
            .join("llama-server");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, b"not run").unwrap();
        #[cfg(windows)]
        std::fs::write(exe.with_extension("exe"), b"not run").unwrap();
        let mut state = InstalledState::default();
        state.runtimes.insert(
            "llama-b0-test".into(),
            RuntimeRecord {
                tag: "b0".into(),
                platform: "test".into(),
                archive_sha256: "0".repeat(64),
                exe_rel_path: if cfg!(windows) {
                    "bin/llama-server.exe".into()
                } else {
                    "bin/llama-server".into()
                },
            },
        );
        state.save(&layout).unwrap();

        let hide = Arc::new(AtomicBool::new(false));
        let hide_flag = hide.clone();
        let hide_path = model.clone();
        let mut cfg = SupervisorConfig::new(layout.clone());
        cfg.launcher = Arc::new(move |_launch, args| stand_in(args));
        cfg.load_timeout = Duration::from_secs(10);
        cfg.poll = Duration::from_millis(20);
        cfg.health_every = Duration::from_secs(60);
        cfg.stop_idle = Duration::from_secs(3600);
        cfg.grace = Duration::from_millis(50);
        cfg.swap_wait = Duration::from_secs(2);
        cfg.request_timeout = Duration::from_millis(200);
        cfg.restart_backoff = vec![Duration::from_millis(20)];
        cfg.test_hook = Some(Arc::new(move |at| {
            if at == Hook::ReadStamp && hide_flag.load(Ordering::SeqCst) {
                let _ = std::fs::remove_file(&hide_path);
            }
        }));
        let sup = register(cfg);
        struct Stop(Arc<RuntimeSupervisor>);
        impl Drop for Stop {
            fn drop(&mut self) {
                self.0.shutdown();
            }
        }
        let _stop = Stop(sup.clone());
        sup.set_embed_choice(Some(EmbedChoice {
            source: EmbedSource::File(model.clone()),
            context: 512,
            pooling: None,
        }));

        let embed_model = EmbedModel {
            file: Some(model.clone()),
            feature: None,
            ..EmbedModel::default()
        };
        let models = LocalModels {
            layout: layout.clone(),
        };
        let start_missing = || -> Option<ModelFile> {
            if !model.is_file() {
                std::fs::write(&model, crate::gguf::with_payload(b"model one")).unwrap();
            }
            hide.store(true, Ordering::SeqCst);
            // A fork in another test holds a copy of this lock until it execs.
            // That copy is gone in a moment; try again instead of failing the start.
            let until = Instant::now() + Duration::from_secs(5);
            let started = loop {
                match sup.endpoint(Role::Embed) {
                    Ok(ep) => break ep,
                    Err(RuntimeError::Busy(_)) if Instant::now() < until => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(e) => panic!(
                        "the server did not start: {}\n{}",
                        e.message(crate::config::Language::English),
                        sup.status().log_tail.join("\n")
                    ),
                }
            };
            hide.store(false, Ordering::SeqCst);
            let stored = started.model_file().cloned();
            drop(started);
            stored
        };
        let settle = || {
            assert!(
                sup.stop_all_and_wait(Duration::from_secs(5)),
                "the server did not stop"
            );
        };

        // A failed open is a file reading, and it must not be kept. Replacing
        // the guard with `true` would store it and the next missing start
        // would start on that failed open.
        let failed = ModelFile {
            path: model.clone(),
            size: real.size.saturating_add(1),
            modified: real.modified,
            node: [0; 4],
            node_known: false,
            change_known: false,
        };
        assert!(failed.open_failed());
        let mut stored_meta = real.clone();
        stored_meta.size = real.size.saturating_add(9);
        sup.ready_for_test(None, Some(stored_meta));
        override_next_seen(Seen::File(failed.clone()));
        let err = models
            .embed(&embed_model, &["hello".into()], false)
            .expect_err("a different size restarts");
        assert_eq!(err, MODEL_CHANGING);
        assert!(
            sup.restart_file_for_test(Role::Embed).is_none(),
            "a failed open is not the reading kept for the next start"
        );
        settle();
        assert!(
            start_missing().is_none(),
            "a failed open is not what the next missing start stores"
        );

        // The file was missing when the server started, and this request sees
        // it. That reading is kept. The following start cannot see the file
        // (it was rewritten, then hidden) and stores this reading, not the
        // bytes now on disk and not nothing.
        settle();
        std::fs::write(&model, crate::gguf::with_payload(b"model one")).unwrap();
        let real = ModelFile::of(&model).expect("the file is back");
        {
            let mut g = sup.shared.lock();
            g.state = RuntimeState::Ready(Role::Embed);
            g.ready = Some(Ready {
                role: Role::Embed,
                feature: None,
                file: None,
                port: 1,
                key: SecretString::default(),
                caps: Capabilities {
                    embeddings: true,
                    ..Capabilities::default()
                },
            });
        }
        let err = models
            .embed(&embed_model, &["hello".into()], false)
            .expect_err("a file that was missing at the start restarts");
        assert_eq!(err, MODEL_CHANGING);
        let remembered = sup
            .restart_file_for_test(Role::Embed)
            .expect("the request's reading is kept");
        assert!(remembered.same_as(&real));
        diverge(&model, &real);
        let stored = start_missing().expect("the missing start stores the reading");
        assert!(
            stored.same_as(&real),
            "the start that cannot see the file stores the remembered reading"
        );
        assert!(
            sup.restart_file_for_test(Role::Embed).is_none(),
            "the start consumes the reading"
        );

        // The next start finds nothing left. Copying the reading instead of
        // taking it would store it again.
        settle();
        diverge(&model, &real);
        assert!(
            start_missing().is_none(),
            "the reading was consumed; the next missing start stores nothing"
        );

        // A reading of another file is taken and then refused: this start's
        // path is not that path.
        settle();
        diverge(&model, &real);
        sup.model_changed_with(Role::Embed, Some(&other));
        assert!(
            start_missing().is_none(),
            "a reading of another path is not stored"
        );
        assert!(
            sup.restart_file_for_test(Role::Embed).is_none(),
            "the other path was still consumed"
        );

        // Another role's reading stays put, and this start does not use it.
        settle();
        diverge(&model, &real);
        sup.model_changed_with(Role::Script, Some(&real));
        assert!(
            start_missing().is_none(),
            "another role's reading is not stored for embed"
        );
        let kept = sup
            .restart_file_for_test(Role::Script)
            .expect("the other role keeps its reading");
        assert!(kept.same_as(&real));

        // model_changed of this role drops the reading. An empty
        // model_changed, or clearing only a different role, would leave it
        // for the start.
        settle();
        diverge(&model, &real);
        sup.model_changed_with(Role::Embed, Some(&real));
        sup.model_changed(Role::Embed);
        assert!(
            sup.restart_file_for_test(Role::Embed).is_none(),
            "model_changed drops this role's reading"
        );
        assert!(start_missing().is_none(), "a dropped reading is not stored");

        // model_changed of another role leaves this role's reading in place.
        settle();
        diverge(&model, &real);
        sup.model_changed_with(Role::Embed, Some(&real));
        sup.model_changed(Role::Script);
        let stored = start_missing().expect("the other role's change does not drop the reading");
        assert!(stored.same_as(&real));
    }

    fn blob(sha: &str) -> BlobRef {
        BlobRef {
            sha256: sha.into(),
            size: 1,
            name: format!("{sha}.gguf"),
        }
    }

    #[test]
    fn a_fingerprint_covers_the_runtime_and_the_files_in_any_order() {
        let set = |runtime: &str, shas: &[&str]| FileSet {
            blobs: shas.iter().map(|s| blob(s)).collect(),
            runtime: Some(runtime.into()),
        };
        let base = fingerprint(&set("llama-b1", &["a", "b"]));
        assert_eq!(base, fingerprint(&set("llama-b1", &["b", "a"])));
        // A new runtime with the same model files is checked again.
        assert_ne!(base, fingerprint(&set("llama-b2", &["a", "b"])));
        assert_ne!(base, fingerprint(&set("llama-b1", &["a", "c"])));
    }

    #[test]
    fn a_recorded_check_is_kept_and_a_failed_write_leaves_no_temporary_file() {
        let tmp = tempfile::tempdir().unwrap();
        let layout = Layout::new(tmp.path().join("data"));
        record_check(&layout, Feature::Script, "r|a").unwrap();
        record_check(&layout, Feature::Vision, "r|b").unwrap();
        let all = passed_checks(&layout);
        assert_eq!(
            all.get(Feature::Script.id()).map(String::as_str),
            Some("r|a")
        );
        assert_eq!(
            all.get(Feature::Vision.id()).map(String::as_str),
            Some("r|b")
        );
        // The target cannot be replaced (it is a folder): an error, and nothing left.
        let path = layout.update_checks_file();
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        fs::write(path.join("keep"), b"").unwrap();
        assert!(record_check(&layout, Feature::Script, "r|c").is_err());
        let names: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, [path.file_name().unwrap()]);
    }

    /// A question embed while the embed server is being replaced must not ask
    /// for that server again. The old path sent `Ensure` during the swap, which
    /// cuts the server the replacement is bringing up and the question read
    /// that follows. After the swap ends, the same embed returns the vectors.
    #[test]
    fn a_question_embed_during_replacement_waits_and_does_not_ask_again() {
        use std::io::Read;
        use std::net::TcpStream;

        use crate::llm::launch::EmbedSource;
        use crate::llm::store::RuntimeRecord;
        use crate::search::engine::{LocalModels, Models};
        use crate::search::models::EmbedModel;

        fn flag<'a>(args: &'a [String], name: &str) -> &'a str {
            args.windows(2)
                .find(|pair| pair[0] == name)
                .map(|pair| pair[1].as_str())
                .unwrap_or("")
        }

        fn answer(mut stream: TcpStream, alias: &str) {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let Ok(peer) = stream.try_clone() else {
                return;
            };
            let mut reader = BufReader::new(peer);
            let mut first = String::new();
            if reader.read_line(&mut first).unwrap_or(0) == 0 {
                return;
            }
            let path = first.split_whitespace().nth(1).unwrap_or("").to_string();
            let mut content_length = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" || line == "\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    content_length = v.trim().parse().unwrap_or(0);
                }
            }
            if content_length > 0 && content_length < 1_000_000 {
                let mut body = vec![0u8; content_length];
                let _ = reader.read_exact(&mut body);
            }
            let body = if path == "/v1/models" {
                format!(r#"{{"object":"list","data":[{{"id":"{alias}"}}]}}"#)
            } else if path.contains("embeddings") {
                r#"{"data":[{"embedding":[0.25,0.5]}]}"#.to_string()
            } else {
                r#"{"status":"ok"}"#.to_string()
            };
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body.as_bytes());
            let _ = stream.flush();
        }

        fn stand_in(args: &[String]) -> Command {
            let port: u16 = flag(args, "--port").parse().unwrap_or(0);
            let alias = flag(args, "--alias").to_string();
            let mut bound = None;
            for _ in 0..20 {
                match TcpListener::bind(("127.0.0.1", port)) {
                    Ok(listener) => {
                        bound = Some(listener);
                        break;
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
            if let Some(listener) = bound {
                std::thread::spawn(move || {
                    for conn in listener.incoming() {
                        let Ok(stream) = conn else { continue };
                        let alias = alias.clone();
                        std::thread::spawn(move || answer(stream, &alias));
                    }
                });
                stay_up()
            } else {
                fail_now()
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let layout = Layout::new(tmp.path().join("data"));
        let model = tmp.path().join("m.gguf");
        fs::write(&model, crate::gguf::with_payload(b"model one")).unwrap();
        let exe = layout
            .runtime_root()
            .join("llama-b0-test")
            .join("bin")
            .join("llama-server");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, b"not run").unwrap();
        #[cfg(windows)]
        fs::write(exe.with_extension("exe"), b"not run").unwrap();
        let mut state = InstalledState::default();
        state.runtimes.insert(
            "llama-b0-test".into(),
            RuntimeRecord {
                tag: "b0".into(),
                platform: "test".into(),
                archive_sha256: "0".repeat(64),
                exe_rel_path: if cfg!(windows) {
                    "bin/llama-server.exe".into()
                } else {
                    "bin/llama-server".into()
                },
            },
        );
        state.save(&layout).unwrap();

        let mut cfg = SupervisorConfig::new(layout.clone());
        cfg.launcher = Arc::new(|_launch, args| stand_in(args));
        cfg.load_timeout = Duration::from_secs(10);
        cfg.poll = Duration::from_millis(20);
        cfg.health_every = Duration::from_secs(60);
        cfg.stop_idle = Duration::from_secs(3600);
        cfg.grace = Duration::from_millis(50);
        cfg.swap_wait = Duration::from_secs(2);
        cfg.request_timeout = Duration::from_secs(2);
        cfg.restart_backoff = vec![Duration::from_millis(20)];
        let sup = register(cfg);
        struct Stop(Arc<RuntimeSupervisor>);
        impl Drop for Stop {
            fn drop(&mut self) {
                self.0.set_swapping_for_test(false);
                self.0.shutdown();
            }
        }
        let _stop = Stop(sup.clone());
        sup.set_embed_choice(Some(EmbedChoice {
            source: EmbedSource::File(model.clone()),
            context: 512,
            pooling: None,
        }));
        let until = Instant::now() + Duration::from_secs(8);
        loop {
            match sup.endpoint(Role::Embed) {
                Ok(ep) => {
                    drop(ep);
                    break;
                }
                Err(RuntimeError::Busy(_)) if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(err) => panic!(
                    "the server did not start: {err:?}\n{}",
                    sup.status().log_tail.join("\n")
                ),
            }
        }

        sup.set_swapping_for_test(true);
        let embed_model = EmbedModel {
            file: Some(model),
            feature: None,
            ..EmbedModel::default()
        };
        let models = LocalModels { layout };
        let (tx, rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let result = models.embed(&embed_model, &["where".into()], true);
            let _ = tx.send(result);
        });
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(
            sup.ensures_during_replace(),
            0,
            "the question embed asked for the server while it was being replaced"
        );
        sup.set_swapping_for_test(false);
        let result = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("the question embed hung during the replacement");
        worker.join().unwrap();
        let vectors = result.expect("the question embed failed after the replacement");
        assert_eq!(vectors, vec![vec![0.25_f32, 0.5]]);
    }

    /// MODEL_CHANGING with no replacement in progress is the notice itself.
    /// The question embed must return it at once. The bug sat out the whole
    /// 15 s budget, so this fails the call if it is still going after 2 s:
    /// long enough for one local lookup under load, short of that budget.
    #[test]
    fn a_question_embed_without_a_replacement_does_not_wait() {
        use crate::search::engine::{LocalModels, Models};
        use crate::search::models::{EmbedModel, MODEL_CHANGING};

        let tmp = tempfile::tempdir().unwrap();
        let layout = Layout::new(tmp.path().join("data"));
        let running = tmp.path().join("running.gguf");
        let other = tmp.path().join("other.gguf");
        fs::write(&running, b"one").unwrap();
        fs::write(&other, b"two").unwrap();
        let running_file = ModelFile::of(&running).expect("the running file");
        let sup = register(SupervisorConfig::new(layout.clone()));
        struct Stop(Arc<RuntimeSupervisor>);
        impl Drop for Stop {
            fn drop(&mut self) {
                self.0.shutdown();
            }
        }
        let _stop = Stop(sup.clone());
        sup.ready_for_test(None, Some(running_file));
        assert!(
            !sup.replace_pending(),
            "the stand-in server is not being replaced"
        );
        let models = LocalModels { layout };
        let model = EmbedModel {
            file: Some(other),
            feature: None,
            ..EmbedModel::default()
        };
        let (tx, rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let started = Instant::now();
            let result = models.embed(&model, &["where".into()], true);
            let _ = tx.send((started.elapsed(), result));
        });
        let (elapsed, result) = rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|_| panic!("question embed waited though no replacement was running"));
        worker.join().unwrap();
        assert!(
            elapsed < Duration::from_secs(2),
            "waited {elapsed:?} without a replacement"
        );
        assert_eq!(result.unwrap_err(), MODEL_CHANGING);
        assert!(!sup.replace_pending());
    }

    fn ready_embed() -> (
        tempfile::TempDir,
        Arc<RuntimeSupervisor>,
        LocalRuntimeEndpoint,
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let layout = crate::llm::store::Layout::new(tmp.path().join("data"));
        let sup = RuntimeSupervisor::new(SupervisorConfig::new(layout));
        sup.ready_for_test(None, None);
        let endpoint = sup.endpoint(Role::Embed).expect("ready endpoint");
        (tmp, sup, endpoint)
    }

    #[test]
    fn a_connection_failure_is_retried_while_the_endpoint_is_current() {
        let (_tmp, _sup, endpoint) = ready_embed();
        let mut calls = 0;
        let result = endpoint.retry_connect(None, || {
            calls += 1;
            if calls < 3 {
                Err(AiError::Connect("refused".into()))
            } else {
                Ok(7)
            }
        });
        assert_eq!(result.unwrap(), 7);
        assert_eq!(calls, 3);
    }

    #[test]
    fn a_transport_failure_after_send_is_not_retried() {
        let (_tmp, _sup, endpoint) = ready_embed();
        let mut calls = 0;
        let err = endpoint
            .retry_connect(None, || {
                calls += 1;
                Err::<(), _>(AiError::Transport("closed after send".into()))
            })
            .unwrap_err();
        assert_eq!(calls, 1);
        assert!(matches!(err, AiError::Transport(_)), "{err:?}");
    }

    #[test]
    fn a_replaced_server_is_not_retried() {
        let (_tmp, sup, endpoint) = ready_embed();
        let mut calls = 0;
        let err = endpoint
            .retry_connect(None, || {
                calls += 1;
                if let Some(ready) = sup.shared.lock().ready.as_mut() {
                    ready.port = 2;
                }
                Err::<(), _>(AiError::Connect("refused".into()))
            })
            .unwrap_err();
        assert_eq!(calls, 1);
        assert!(matches!(err, AiError::Connect(_)), "{err:?}");
    }

    #[test]
    fn a_stop_ends_the_connect_retry() {
        let (_tmp, _sup, endpoint) = ready_embed();
        let stop = AtomicBool::new(false);
        let mut calls = 0;
        let err = endpoint
            .retry_connect(Some(&stop), || {
                calls += 1;
                stop.store(true, Ordering::SeqCst);
                Err::<(), _>(AiError::Connect("refused".into()))
            })
            .unwrap_err();
        assert_eq!(calls, 1);
        assert_eq!(err, AiError::Stopped(Halt::Cancelled));
    }
}
