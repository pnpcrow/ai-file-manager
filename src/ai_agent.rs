use crate::action_plan::{self, Checked};
use crate::ai_connection::{
    AiEndpoint, AiError, AiFeature, ChatRequest, ConnectionHealth, ConnectionTarget,
    OpenAiCompatClient, SendGuard,
};
use crate::ai_runtime::{LocalModelLine, ModelInstallerHub};
use crate::config::{AiConfig, ConnectionProfile, FeatureRoute, Language};
use crate::fs_engine::FileEntry;
use crate::i18n::I18n;

/// `format!` requires a string literal. A literal still uses the standard macro.
/// A runtime template (from [`I18n::pick`]) is filled like
/// [`crate::config::fill_in`]: each `{}` is cut from the template that is left,
/// never from text an earlier argument already wrote. An argument that itself
/// contains `{}` must not swallow the next argument.
macro_rules! format {
    ($tpl:literal $(, $arg:expr)* $(,)?) => {
        ::std::format!($tpl $(, $arg)*)
    };
    ($tpl:expr $(, $arg:expr)* $(,)?) => {{
        let template = ::std::string::ToString::to_string(&($tpl));
        let mut rest = template.as_str();
        let mut out = ::std::string::String::new();
        $(
            if let Some((head, tail)) = rest.split_once("{}") {
                out.push_str(head);
                out.push_str(&::std::format!("{}", $arg));
                rest = tail;
            }
        )*
        out.push_str(rest);
        out
    }};
}
use crate::llm::launch::Role;
use crate::llm::manifest::Feature;
use crate::llm::store::Layout;
use crate::llm::supervisor::{self, RuntimeError};
use crate::script_runs;
use crate::script_safety::{self, ChangeKind, Plan, Shell};
use crate::ui_icons::VectorIcon;
use crate::ui_kit::Tone;
use eframe::egui;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

/// How long one local script request may take (the plan's 60 s, as for external
/// script connections).
pub const LOCAL_SCRIPT_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a script request waits for the local model to load before it says
/// "준비 중" and offers to try again. Loading goes on in the background.
pub const LOCAL_SCRIPT_READY_WAIT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SecurityRiskLevel {
    LowSafe,
    MediumCaution,
    HighWarning,
    CriticalDanger,
}

impl SecurityRiskLevel {
    pub fn badge_text(&self, i18n: &I18n) -> &'static str {
        i18n.pick(match self {
            Self::LowSafe => [
                "🟢 안전 (LOW RISK - 읽기/생성/복사)",
                "🟢 LOW RISK (Safe Read/Create/Copy)",
                "🟢 低リスク (読み取り/作成/コピー)",
                "🟢 低风险 (读取/创建/复制)",
                "🟢 RIESGO BAJO (leer/crear/copiar)",
                "🟢 GERINGES RISIKO (Lesen/Erstellen/Kopieren)",
            ],
            Self::MediumCaution => [
                "🟡 주의 (MEDIUM RISK - 파일 이동/변경)",
                "🟡 MEDIUM RISK (File Move/Modify)",
                "🟡 中リスク (ファイルの移動/変更)",
                "🟡 中风险 (移动/修改文件)",
                "🟡 RIESGO MEDIO (mover/modificar archivos)",
                "🟡 MITTLERES RISIKO (Dateien verschieben/ändern)",
            ],
            Self::HighWarning => [
                "🟠 위험 (HIGH RISK - 파일 삭제/외부 네트워크)",
                "🟠 HIGH RISK (Deletion / Network Access)",
                "🟠 高リスク (削除/ネットワーク接続)",
                "🟠 高风险 (删除/网络访问)",
                "🟠 RIESGO ALTO (borrado/acceso a red)",
                "🟠 HOHES RISIKO (Löschen/Netzwerkzugriff)",
            ],
            Self::CriticalDanger => [
                "🔴 치명적 위험 (CRITICAL - 강제 하위삭제/시스템 변경)",
                "🔴 CRITICAL RISK (Recursive Delete / System Mod)",
                "🔴 重大リスク (再帰削除/システム変更)",
                "🔴 严重风险 (递归删除/系统修改)",
                "🔴 RIESGO CRÍTICO (borrado recursivo/cambios del sistema)",
                "🔴 KRITISCHES RISIKO (rekursives Löschen/Systemänderung)",
            ],
        })
    }

    /// The colour of this level in the theme's palette `p`.
    pub fn color(&self, p: &crate::ui_kit::Palette) -> egui::Color32 {
        match self {
            Self::LowSafe => p.success,
            Self::MediumCaution | Self::HighWarning => p.warning,
            Self::CriticalDanger => p.danger,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SecurityFinding {
    pub line_number: usize,
    pub severity: SecurityRiskLevel,
    pub rule_name: String,
    pub description: String,
}

#[derive(Debug, Clone)]
pub struct ScriptSecurityAudit {
    pub overall_risk: SecurityRiskLevel,
    pub findings: Vec<SecurityFinding>,
    pub touches_outside_workspace: bool,
    pub blocked_by_policy: bool,
}

#[derive(Debug, Clone)]
pub struct PendingScriptReview {
    pub prompt: String,
    pub provider_used: String,
    pub explanation: String,
    pub script_code: String,
    pub working_dir: PathBuf,
    pub audit: ScriptSecurityAudit,
    pub user_confirmed_high_risk: bool,
    /// What the script changes ([`script_safety::plan`]); it runs only as listed.
    pub plan: Plan,
    /// The language it was written in; it runs only where that is the shell.
    pub shell: Shell,
    /// What the user was last shown; an approval holds only for exactly that.
    shown: Shown,
    /// The audit rule it was last checked with.
    block_outside_workspace: bool,
}

/// What the user is asked to approve: the script, its change list, the folder it
/// runs in and the shell it runs with. If any of them changes, the user is asked again.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Shown {
    script_sha256: [u8; 32],
    plan: Plan,
    working_dir: PathBuf,
    shell: Shell,
}

impl Shown {
    fn of(script: &str, plan: &Plan, working_dir: &Path, shell: Shell) -> Self {
        Self {
            script_sha256: Sha256::digest(script.as_bytes()).into(),
            plan: plan.clone(),
            working_dir: working_dir.to_path_buf(),
            shell,
        }
    }
}

/// A JSON action plan ([`action_plan`]) waiting for the user. It is read only: the
/// app runs exactly the change list shown, bound to [`Checked::hash`] and the folder.
#[derive(Debug, Clone)]
pub struct PendingPlanReview {
    pub prompt: String,
    pub provider_used: String,
    pub explanation: String,
    /// The model's answer: the plan as it was written.
    pub answer: String,
    pub working_dir: PathBuf,
    /// What the check found when the user was shown it.
    pub checked: Checked,
    /// The user saw that the plan moves files to the app trash and agreed.
    pub user_confirmed_trash: bool,
}

impl PendingPlanReview {
    /// The plan moves something to the app trash.
    pub fn has_trash(&self) -> bool {
        has_trash(&self.checked)
    }

    /// Whether the approve button may be pressed.
    pub fn can_approve(&self) -> bool {
        self.approves(&self.checked)
    }

    /// Whether this review's approval holds for `checked`: it can run, and a move to
    /// the trash in it was confirmed.
    fn approves(&self, checked: &Checked) -> bool {
        checked.can_run() && (!has_trash(checked) || self.user_confirmed_trash)
    }
}

fn has_trash(checked: &Checked) -> bool {
    checked.steps.iter().any(|s| s.kind == ChangeKind::Delete)
}

#[derive(Debug, Clone)]
pub struct AgentExecutionRecord {
    pub timestamp: String,
    pub prompt: String,
    pub script_code: String,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    /// The approved change list, in words.
    pub changes: Vec<String>,
    /// The run's folder under [`LargeAiAgent::runs_dir`], for undo.
    pub run_dir: Option<PathBuf>,
    /// What the app could not do (a delete it skipped, …).
    pub notes: Vec<String>,
    /// What the last undo (or the rollback) left, in words: each undo replaces it.
    pub undo_notes: Vec<String>,
    pub undone: bool,
}

/// A request held back until the user agrees to send data to a connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsentRequest {
    pub connection_id: String,
    pub feature: AiFeature,
    /// Where the data would go when the user was asked
    /// ([`crate::config::ConnectionProfile::origin`]). If the scheme, host or port
    /// changes before they answer, the answer is not recorded and they are asked again.
    pub origin: String,
}

/// What a script request sends, shown before the user agrees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptPayload {
    pub system: String,
    pub user: String,
}

impl ScriptPayload {
    pub fn new(
        ask: Ask,
        prompt: &str,
        active_dir: &Path,
        target_dir: Option<&Path>,
        selected_paths: &[PathBuf],
    ) -> Self {
        Self {
            system: match ask {
                Ask::Plan => build_plan_instruction(active_dir, target_dir, selected_paths),
                Ask::Script => build_system_instruction(
                    active_dir,
                    target_dir,
                    selected_paths,
                    Shell::current(),
                ),
            },
            user: prompt.to_string(),
        }
    }

    /// The text of "preview what will be sent".
    pub fn preview(&self) -> String {
        format!("[system]\n{}\n\n[user]\n{}", self.system, self.user)
    }
}

/// What the prompt area allows: typing, "생성" and "다시 시도".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PromptControls {
    input: bool,
    generate: bool,
    retry: bool,
}

/// `local` is the script model's state when scripts go to the local model. Without a
/// usable model nothing can be asked: the panel shows the install button instead.
fn prompt_controls(local: Option<&LocalModelLine>, busy: bool, can_retry: bool) -> PromptControls {
    let blocked = local.is_some_and(|l| !l.is_ready());
    PromptControls {
        input: !blocked,
        generate: !blocked && !busy,
        retry: !blocked && !busy && can_retry,
    }
}

/// Why a script request failed.
#[derive(Debug)]
enum ScriptError {
    /// The request to a connection or to the local server.
    Ai(AiError),
    /// The local model could not be used (not installed, still loading, …).
    Runtime(RuntimeError),
}

/// What the model is asked to write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ask {
    /// A JSON action plan the app runs itself ([`action_plan`]): the default.
    Plan,
    /// A script for this computer's shell (the experimental setting).
    Script,
}

impl Ask {
    /// Scripts while their experimental setting is on, plans otherwise.
    pub fn of(ai_cfg: &AiConfig) -> Self {
        if ai_cfg.script_execution_experimental {
            Self::Script
        } else {
            Self::Plan
        }
    }
}

/// Where a request goes, kept so that an answer the app refuses can be sent back to
/// the model once ([`LargeAiAgent::ask_again`]).
#[derive(Clone)]
enum Asker {
    External {
        target: ConnectionTarget,
        health: ConnectionHealth,
    },
    Local {
        layout: Layout,
        wait: Duration,
        timeout: Duration,
    },
}

impl Asker {
    /// Sends `system` and `user` on a worker thread. A local request first waits for
    /// the model to load, with `preparing` set meanwhile.
    fn send(
        self,
        system: String,
        user: String,
        flags: Arc<StopFlags>,
        preparing: Arc<AtomicBool>,
    ) -> mpsc::Receiver<Result<String, ScriptError>> {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let req = ChatRequest {
                system,
                user,
                image_data_url: None,
                max_tokens: None,
                json_schema: None,
            };
            let result = match self {
                Asker::External { target, health } => {
                    let client = OpenAiCompatClient::new(target);
                    let id = client.target().id.clone();
                    let guard = SendGuard {
                        cancel: &flags.cancel,
                        consent_revoked: &flags.consent_revoked,
                    };
                    health
                        .run_guarded(&id, &guard, || client.chat(&req), std::thread::sleep)
                        .map_err(ScriptError::Ai)
                }
                Asker::Local {
                    layout,
                    wait,
                    timeout,
                } => match supervisor::for_layout(&layout).endpoint_within(Role::Script, wait) {
                    Ok(endpoint) => {
                        preparing.store(false, Ordering::SeqCst);
                        endpoint
                            .with_timeout(timeout)
                            .chat(&req)
                            .map_err(ScriptError::Ai)
                    }
                    Err(e) => Err(ScriptError::Runtime(e)),
                },
            };
            let _ = tx.send(result);
        });
        rx
    }
}

/// A script request running on a worker thread.
struct ScriptJob {
    rx: mpsc::Receiver<Result<String, ScriptError>>,
    /// A plan or a script.
    ask: Ask,
    /// Where it went, to ask again once; `None`: never asked again.
    asker: Option<Asker>,
    /// The system message it was sent with.
    system: String,
    /// It was already sent back once with the reasons its answer was refused.
    retried: bool,
    prompt: String,
    working_dir: PathBuf,
    label: String,
    /// The built-in model, not a connection.
    local: bool,
    /// The worker is still waiting for the local model to load.
    preparing: Arc<AtomicBool>,
    /// The connection and host an external request was agreed for; `None` for the
    /// local model. [`LargeAiAgent::poll`] stops the request once the settings no
    /// longer allow it.
    consent: Option<(String, String)>,
    stop: CancelOnDrop,
    /// The window that asked. `None` when the caller is not a window (tests).
    window_id: Option<usize>,
    /// The progress line written for this request, in the language used then.
    progress: Option<String>,
}

/// An approved plan running on a worker thread.
struct PlanJob {
    rx: mpsc::Receiver<std::io::Result<action_plan::Outcome>>,
    review: PendingPlanReview,
    started: Instant,
    stop: CancelOnDrop,
    /// The window that asked. `None` when the caller is not a window (tests).
    window_id: Option<usize>,
    /// The progress line written when this run started.
    progress: Option<String>,
}

/// An approved script running on a worker thread.
struct ExecJob {
    rx: mpsc::Receiver<std::io::Result<ScriptOutput>>,
    review: PendingScriptReview,
    /// The list it was approved with.
    plan: Plan,
    run: Option<script_runs::Run>,
    started: Instant,
    stop: CancelOnDrop,
    /// The window that asked. `None` when the caller is not a window (tests).
    window_id: Option<usize>,
    /// The progress line written when this run started.
    progress: Option<String>,
}

/// What a finished script left.
#[derive(Debug, Default)]
struct ScriptOutput {
    /// `None`: it was ended, or ended by a signal.
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    stopped: Option<Stopped>,
}

/// Why the app ended a script.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stopped {
    TimedOut,
    Cancelled,
}

/// How long an approved script may run ([`LargeAiAgent::script_timeout`]).
pub const SCRIPT_RUN_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// What the worker's [`SendGuard`] reads.
#[derive(Debug, Default)]
struct StopFlags {
    cancel: AtomicBool,
    consent_revoked: AtomicBool,
}

/// The job's [`StopFlags`]; a request nobody waits for any more (the panel went
/// away) sends nothing more.
#[derive(Debug, Default)]
struct CancelOnDrop(Arc<StopFlags>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel.store(true, Ordering::SeqCst);
    }
}

/// What the consent prompt says about sending `feature` to `conn`.
pub fn consent_text(conn: &ConnectionProfile, feature: AiFeature, lang: Language) -> String {
    let host = crate::ai_connection::url_host(&conn.base_url);
    let what = feature.sent_fields(lang);
    let feature_label = feature.label(lang);
    if conn.is_external() {
        match lang {
            Language::Korean => format!(
                "🌐 외부 전송: '{}' ({}) 서버로 {} 기능의 데이터를 보냅니다.\n보내는 내용: {}.\n이 서버의 운영자는 보낸 내용을 보관하거나 학습에 쓸 수 있습니다.",
                conn.name, host, feature_label, what
            ),
            Language::English => format!(
                "🌐 External: data for {} is sent to '{}' ({}).\nWhat is sent: {}.\nThe operator of this server may keep it or train on it.",
                feature_label, conn.name, host, what
            ),
            Language::Japanese => format!(
                "🌐 外部送信: '{}' ({}) サーバーへ {} 機能のデータを送ります。\n送信内容: {}。\nこのサーバーの運営者は送信内容を保存したり学習に使ったりできます。",
                conn.name, host, feature_label, what
            ),
            Language::ChineseSimplified => format!(
                "🌐 外部传输: 将向 '{}' ({}) 服务器发送 {} 功能的数据。\n发送内容: {}。\n该服务器的运营者可能会保存发送内容或将其用于训练。",
                conn.name, host, feature_label, what
            ),
            Language::Spanish => format!(
                "🌐 Envío externo: los datos de {} se envían a '{}' ({}).\nQué se envía: {}.\nEl operador de este servidor puede conservarlos o usarlos para entrenar.",
                feature_label, conn.name, host, what
            ),
            Language::German => format!(
                "🌐 Externe Übertragung: Daten für {} werden an '{}' ({}) gesendet.\nGesendet wird: {}.\nDer Betreiber dieses Servers kann sie speichern oder zum Training verwenden.",
                feature_label, conn.name, host, what
            ),
        }
    } else {
        match lang {
            Language::Korean => format!(
                "🖥 내 PC의 서버: '{}' ({})로 {}을(를) 보냅니다. 이 서버가 설정에 따라 다른 곳으로 다시 보낼 수도 있습니다.",
                conn.name, host, what
            ),
            Language::English => format!(
                "🖥 Server on this PC: {} goes to '{}' ({}). That server may forward it elsewhere, depending on its setup.",
                what, conn.name, host
            ),
            Language::Japanese => format!(
                "🖥 この PC のサーバー: '{}' ({}) へ {} を送ります。設定によっては、このサーバーが別の場所へ転送することもあります。",
                conn.name, host, what
            ),
            Language::ChineseSimplified => format!(
                "🖥 本机服务器: 向 '{}' ({}) 发送 {}。该服务器可能按其设置再转发到别处。",
                conn.name, host, what
            ),
            Language::Spanish => format!(
                "🖥 Servidor en este PC: {} se envía a '{}' ({}). Ese servidor puede reenviarlo a otro sitio, según su configuración.",
                what, conn.name, host
            ),
            Language::German => format!(
                "🖥 Server auf diesem PC: {} geht an '{}' ({}). Dieser Server kann es je nach Einrichtung woandershin weiterleiten.",
                what, conn.name, host
            ),
        }
    }
}

/// One line in the AI panel transcript.
#[derive(Debug, Clone)]
pub struct ChatLine {
    pub user: bool,
    pub text: String,
}

/// A plan-card row the user clicked. The app selects `source` in the main window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanFocus {
    pub source: PathBuf,
    pub destination: PathBuf,
    pub kind: crate::script_safety::ChangeKind,
    pub row: usize,
}

impl PlanFocus {
    pub fn from_change(row: usize, change: &crate::script_safety::Change) -> Self {
        let source = match change.kind {
            crate::script_safety::ChangeKind::CreateDir => change
                .to
                .parent()
                .unwrap_or(change.to.as_path())
                .to_path_buf(),
            _ => change.from.clone().unwrap_or_else(|| change.to.clone()),
        };
        Self {
            source,
            destination: change.to.clone(),
            kind: change.kind,
            row,
        }
    }
}

pub struct LargeAiAgent {
    pub prompt_input: String,
    /// User requests and answers, oldest first.
    pub chat: Vec<ChatLine>,
    /// Set by the panel's settings button; the app opens the settings window.
    pub show_settings_panel: bool,
    /// The empty state asked for the local model hub.
    pub show_model_hub: bool,
    /// Plan row the user clicked. The app selects that file.
    pub plan_focus: Option<PlanFocus>,
    /// The plan-card row that is highlighted.
    pub plan_selected_row: Option<usize>,
    pub pending_review: Option<PendingScriptReview>,
    /// A JSON action plan waiting for the user (the default instead of a script).
    pub plan_review: Option<PendingPlanReview>,
    pub execution_history: Vec<AgentExecutionRecord>,
    pub status_message: Option<String>,
    /// Failure counts per connection, shared with the settings window.
    pub health: ConnectionHealth,
    pub pending_consent: Option<ConsentRequest>,
    /// The config changed (consent given) and should be saved.
    pub save_requested: bool,
    /// The last request failed; offer "try again".
    pub can_retry: bool,
    /// The data folder of the built-in runtime, for the Local route (the app sets it
    /// from the model hub). `None`: no local model on this computer.
    pub runtime_layout: Option<Layout>,
    /// Limit for one local request ([`LOCAL_SCRIPT_TIMEOUT`]).
    pub local_timeout: Duration,
    /// How long to wait for the local model to load ([`LOCAL_SCRIPT_READY_WAIT`]).
    pub local_ready_wait: Duration,
    /// Where each run keeps its backups, trash and log (`script-runs/` in the data
    /// folder). `None`: scripts that change files do not run.
    pub runs_dir: Option<PathBuf>,
    /// Limit for one approved script ([`SCRIPT_RUN_TIMEOUT`]); then it is ended and
    /// nothing is deleted.
    pub script_timeout: Duration,
    /// Approved scripts may run ([`AiConfig::script_execution_experimental`], set each
    /// frame by the panel). Off: scripts are generated and listed, never run.
    pub execution_enabled: bool,
    show_preview: bool,
    job: Option<ScriptJob>,
    execution: Option<ExecJob>,
    plan_execution: Option<PlanJob>,
    /// The window the panel is acting for. Copied onto a request when it starts.
    origin: Option<usize>,
    /// Windows still open, set by the app each frame. `None` outside a frame.
    open_windows: Option<Vec<usize>>,
}

impl Default for LargeAiAgent {
    fn default() -> Self {
        Self {
            prompt_input: String::new(),
            chat: Vec::new(),
            show_settings_panel: false,
            show_model_hub: false,
            plan_focus: None,
            plan_selected_row: None,
            pending_review: None,
            plan_review: None,
            execution_history: Vec::new(),
            status_message: None,
            health: ConnectionHealth::default(),
            pending_consent: None,
            save_requested: false,
            can_retry: false,
            runtime_layout: None,
            local_timeout: LOCAL_SCRIPT_TIMEOUT,
            local_ready_wait: LOCAL_SCRIPT_READY_WAIT,
            runs_dir: crate::config::data_dir().map(|d| d.join("script-runs")),
            script_timeout: SCRIPT_RUN_TIMEOUT,
            execution_enabled: false,
            show_preview: false,
            job: None,
            execution: None,
            plan_execution: None,
            origin: None,
            open_windows: None,
        }
    }
}

impl LargeAiAgent {
    /// The window the next request belongs to. The panel sets this before a click.
    pub fn set_origin(&mut self, window_id: usize) {
        self.origin = Some(window_id);
    }

    /// Windows that are still open. A result tagged with a window is shown only
    /// when that id is here. `None` (the default) shows every result, so a test
    /// that drives the agent without a frame keeps today's behavior.
    pub fn set_open_windows(&mut self, open: &[usize]) {
        self.open_windows = Some(open.to_vec());
    }

    /// The answer still has a window to land on. The request itself is not stopped.
    fn result_visible(&self, window_id: Option<usize>) -> bool {
        crate::ai_window::ai_result_visible(self.open_windows.as_deref(), window_id)
    }

    /// A script request that has already failed, tagged with `window_id`.
    /// The frame takes it the way a real answer is taken.
    #[cfg(test)]
    pub fn plant_failed_script(&mut self, window_id: usize) {
        let (tx, rx) = mpsc::channel();
        let _ = tx.send(Err(ScriptError::Runtime(RuntimeError::Preparing(
            Role::Script,
        ))));
        self.job = Some(ScriptJob {
            rx,
            ask: Ask::Script,
            asker: None,
            system: String::new(),
            retried: false,
            prompt: "p".into(),
            working_dir: PathBuf::from("."),
            label: "conn (m)".into(),
            local: true,
            preparing: Arc::new(AtomicBool::new(false)),
            consent: None,
            stop: CancelOnDrop::default(),
            window_id: Some(window_id),
            progress: None,
        });
    }

    /// A script that already exited 0, tagged with `window_id`. `gone.txt` in
    /// `work` is the file `finish` moves to the run trash. Returns that path.
    #[cfg(test)]
    pub fn plant_finished_delete(&mut self, window_id: usize, work: &std::path::Path) -> PathBuf {
        let work = dunce::canonicalize(work).unwrap_or_else(|_| work.to_path_buf());
        std::fs::create_dir_all(&work).unwrap();
        let file = work.join("gone.txt");
        std::fs::write(&file, b"bye").unwrap();
        let script = "rm gone.txt\n";
        self.execution_enabled = true;
        self.queue_review(
            &AiConfig::default(),
            "delete gone".into(),
            work.clone(),
            "test".into(),
            String::new(),
            (script.into(), Shell::current()),
            Language::Korean,
        );
        let review = self.pending_review.take().expect("rm is reviewable");
        assert!(review.plan.can_run(), "{:?}", review.plan.problems);
        let runs = work.parent().unwrap().join("script-runs");
        let run = script_runs::prepare(&review.plan, &work, &runs).unwrap();
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(ScriptOutput {
            code: Some(0),
            ..ScriptOutput::default()
        }))
        .unwrap();
        let plan = review.plan.clone();
        let progress = script_running_line(Language::Korean).to_string();
        self.execution = Some(ExecJob {
            rx,
            review,
            plan,
            run: Some(run),
            started: Instant::now(),
            stop: CancelOnDrop::default(),
            window_id: Some(window_id),
            progress: Some(progress.clone()),
        });
        self.status_message = Some(progress);
        file
    }

    /// A plan whose journal folder is `run_dir`, already finished, tagged with
    /// `window_id`. Polling records that folder on the history row.
    #[cfg(test)]
    pub fn plant_finished_plan(
        &mut self,
        window_id: usize,
        work: &std::path::Path,
        run_dir: PathBuf,
    ) {
        let work = dunce::canonicalize(work).unwrap_or_else(|_| work.to_path_buf());
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&run_dir).unwrap();
        let answer = concat!(
            "{\"summary\":\"make keep\",\"actions\":[",
            "{\"op\":\"mkdir\",\"path\":\"keep\"}]}"
        );
        self.queue_plan_review(
            "plan".into(),
            work,
            "test".into(),
            answer.into(),
            Language::Korean,
        );
        let review = self.plan_review.take().expect("mkdir plan reviews");
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(action_plan::Outcome {
            run_dir,
            done: 1,
            error: None,
            rolled_back: None,
            log: script_runs::RunLog {
                root: review.working_dir.clone(),
                entries: Vec::new(),
                notes: Vec::new(),
                undone: false,
                done: Vec::new(),
            },
        }))
        .unwrap();
        let progress = plan_running_line(Language::Korean).to_string();
        self.plan_execution = Some(PlanJob {
            rx,
            review,
            started: Instant::now(),
            stop: CancelOnDrop::default(),
            window_id: Some(window_id),
            progress: Some(progress.clone()),
        });
        self.status_message = Some(progress);
    }

    /// Generates a script from the user's prompt using the configured provider,
    /// then passes it through the mandatory Security Audit Gate for user review.
    pub fn request_script_generation(
        &mut self,
        ai_cfg: &AiConfig,
        active_dir: &Path,
        target_dir: Option<&Path>,
        selected_paths: &[PathBuf],
        _entries: &[FileEntry],
        lang: Language,
    ) {
        let prompt = self.prompt_input.trim().to_string();
        if prompt.is_empty() {
            self.status_message = Some(
                I18n::new(lang)
                    .pick([
                        "프롬프트를 입력해주세요.",
                        "Please enter a prompt first.",
                        "プロンプトを入力してください。",
                        "请先输入提示词。",
                        "Introduce un prompt primero.",
                        "Bitte zuerst einen Prompt eingeben.",
                    ])
                    .to_string(),
            );
            return;
        }

        if self.job.is_some() {
            let refused = I18n::new(lang)
                .pick([
                    "⏳ 이전 요청을 처리하는 중입니다.",
                    "⏳ The previous request is still running.",
                    "⏳ 前のリクエストを処理しています。",
                    "⏳ 正在处理上一个请求。",
                    "⏳ La solicitud anterior sigue en curso.",
                    "⏳ Die vorherige Anfrage läuft noch.",
                ])
                .to_string();
            self.status_message = Some(refused.clone());
            self.chat.push(ChatLine {
                user: false,
                text: refused,
            });
            return;
        }
        self.chat.push(ChatLine {
            user: true,
            text: prompt.clone(),
        });
        self.can_retry = false;
        self.pending_consent = None;

        // An AI connection never falls back to the rule template script: a failure is
        // reported as an error and nothing is queued for review.
        let id = match &ai_cfg.routes.script {
            FeatureRoute::External(id) => id.clone(),
            // The built-in model; when it cannot answer, never the rule template.
            FeatureRoute::Local => {
                let ask = Ask::of(ai_cfg);
                self.start_local(ask, prompt, active_dir, target_dir, selected_paths, lang);
                return;
            }
            FeatureRoute::Off => {
                let refused = I18n::new(lang)
                    .pick([
                        "스크립트 생성이 꺼져 있습니다. 모델을 고르거나 연결을 추가하세요.",
                        "Script generation is off. Choose a model or add a connection.",
                        "スクリプト生成はオフです。モデルを選ぶか接続を追加してください。",
                        "脚本生成已关闭。请选择模型或添加连接。",
                        "La generación de scripts está desactivada. Elige un modelo o añade una conexión.",
                        "Die Skripterzeugung ist aus. Wählen Sie ein Modell oder fügen Sie eine Verbindung hinzu.",
                    ])
                    .to_string();
                self.status_message = Some(refused.clone());
                self.chat.push(ChatLine {
                    user: false,
                    text: refused,
                });
                return;
            }
        };
        let Some(target) = ai_cfg.connection_target(&id) else {
            self.fail(
                I18n::new(lang)
                    .pick([
                        "❌ 스크립트 생성 실패: 설정한 AI 연결이 없습니다. [AI 연결 설정]에서 다시 고르세요.",
                        "❌ Script generation failed: the chosen AI connection no longer exists. Pick one in [AI Connection Settings].",
                        "❌ スクリプトの生成に失敗しました: 設定した AI 接続がありません。[AI 接続設定] で選び直してください。",
                        "❌ 脚本生成失败: 所选的 AI 连接已不存在。请在 [AI 连接设置] 中重新选择。",
                        "❌ Error al generar el script: la conexión de IA elegida ya no existe. Elige una en [Ajustes de conexión de IA].",
                        "❌ Skript konnte nicht erzeugt werden: Die gewählte KI-Verbindung gibt es nicht mehr. Wähle eine unter [KI-Verbindungseinstellungen].",
                    ])
                    .to_string(),
            );
            return;
        };
        // A bad address is reported before consent is asked: there is nothing to agree
        // to sending to.
        if let Some(problem) = crate::ai_connection::base_url_problem(&target.base_url, lang) {
            self.fail(problem);
            return;
        }
        // A server on this computer needs no consent; an external one needs it for its
        // current origin.
        let conn = ai_cfg.connection(&id);
        if !conn.is_some_and(|c| c.has_consent(AiFeature::Script)) {
            self.pending_consent = Some(ConsentRequest {
                connection_id: id,
                feature: AiFeature::Script,
                origin: conn.map(|c| c.origin()).unwrap_or_default(),
            });
            self.status_message = Some(
                I18n::new(lang)
                    .pick([
                        "보내기 전에 아래 내용을 확인하고 동의해 주세요.",
                        "Please review and agree below before anything is sent.",
                        "送信する前に、下の内容を確認して同意してください。",
                        "发送前请查看下方内容并同意。",
                        "Revisa y acepta lo de abajo antes de que se envíe nada.",
                        "Bitte prüfe den Text unten und stimme zu, bevor etwas gesendet wird.",
                    ])
                    .to_string(),
            );
            return;
        }

        let ask = Ask::of(ai_cfg);
        let payload = ScriptPayload::new(ask, &prompt, active_dir, target_dir, selected_paths);
        let label = format!("{} ({})", target.name, target.model);
        let consent = Some((
            id.clone(),
            crate::ai_connection::url_origin(&target.base_url),
        ));
        let asker = Asker::External {
            target,
            health: self.health.clone(),
        };
        let stop = CancelOnDrop::default();
        let preparing = Arc::new(AtomicBool::new(false));
        let rx = asker.clone().send(
            payload.system.clone(),
            payload.user,
            stop.0.clone(),
            preparing.clone(),
        );
        self.job = Some(ScriptJob {
            rx,
            ask,
            asker: Some(asker),
            system: payload.system,
            retried: false,
            prompt,
            working_dir: active_dir.to_path_buf(),
            label,
            local: false,
            preparing,
            consent,
            stop,
            window_id: self.origin,
            progress: Some(writing(ask, false, lang).to_string()),
        });
        self.pending_review = None;
        self.plan_review = None;
        self.status_message = self.job.as_ref().and_then(|job| job.progress.clone());
    }

    /// Sends the request to the built-in LFM3 model on a worker thread: it waits up to
    /// [`Self::local_ready_wait`] for the model, then asks with thinking off and
    /// [`Self::local_timeout`]. Nothing leaves the computer, so no consent is asked.
    fn start_local(
        &mut self,
        ask: Ask,
        prompt: String,
        active_dir: &Path,
        target_dir: Option<&Path>,
        selected_paths: &[PathBuf],
        lang: Language,
    ) {
        let Some(layout) = self.runtime_layout.clone() else {
            self.fail(
                I18n::new(lang)
                    .pick([
                        "❌ 이 컴퓨터에서는 로컬 스크립트 모델을 쓸 수 없습니다. [AI 연결 설정]에서 연결이나 규칙 템플릿을 고르세요.",
                        "❌ The local script model cannot be used on this computer. Pick a connection or the rule template in [AI Connection Settings].",
                        "❌ このコンピューターではローカルのスクリプトモデルを使えません。[AI 接続設定] で接続かルールテンプレートを選んでください。",
                        "❌ 这台电脑无法使用本地脚本模型。请在 [AI 连接设置] 中选择连接或规则模板。",
                        "❌ El modelo local de scripts no se puede usar en este equipo. Elige una conexión o la plantilla de reglas en [Ajustes de conexión de IA].",
                        "❌ Das lokale Skriptmodell kann auf diesem Computer nicht verwendet werden. Wähle unter [KI-Verbindungseinstellungen] eine Verbindung oder die Regelvorlage.",
                    ])
                    .to_string(),
            );
            return;
        };
        let payload = ScriptPayload::new(ask, &prompt, active_dir, target_dir, selected_paths);
        let asker = Asker::Local {
            layout,
            wait: self.local_ready_wait,
            timeout: self.local_timeout,
        };
        let preparing = Arc::new(AtomicBool::new(true));
        let stop = CancelOnDrop::default();
        let rx = asker.clone().send(
            payload.system.clone(),
            payload.user,
            stop.0.clone(),
            preparing.clone(),
        );
        self.job = Some(ScriptJob {
            rx,
            ask,
            asker: Some(asker),
            system: payload.system,
            retried: false,
            prompt,
            working_dir: active_dir.to_path_buf(),
            label: "Local LFM3".to_string(),
            local: true,
            preparing,
            consent: None,
            stop,
            window_id: self.origin,
            progress: Some(writing(ask, true, lang).to_string()),
        });
        self.pending_review = None;
        self.plan_review = None;
        self.status_message = self.job.as_ref().and_then(|job| job.progress.clone());
    }

    /// The running request still waits for the local model to load ("모델 준비 중").
    pub fn is_preparing(&self) -> bool {
        self.job
            .as_ref()
            .is_some_and(|j| j.preparing.load(Ordering::SeqCst))
    }

    /// Takes the user's answer to [`Self::pending_consent`]. A yes is recorded only for
    /// the origin that was shown: if the address moved meanwhile, nothing is recorded
    /// and the request, sent again, asks again. Returns whether to send the request
    /// again.
    pub fn answer_consent(&mut self, ai_cfg: &mut AiConfig, agree: bool, lang: Language) -> bool {
        let Some(req) = self.pending_consent.take() else {
            return false;
        };
        if !agree {
            self.status_message = Some(
                I18n::new(lang)
                    .pick([
                        "보내지 않았습니다.",
                        "Nothing was sent.",
                        "送信しませんでした。",
                        "未发送。",
                        "No se envió nada.",
                        "Es wurde nichts gesendet.",
                    ])
                    .to_string(),
            );
            return false;
        }
        if ai_cfg.grant_consent(&req.connection_id, req.feature, &req.origin) {
            self.save_requested = true;
        }
        true
    }

    /// Whether a script request is running.
    pub fn is_busy(&self) -> bool {
        self.job.is_some()
    }

    /// Takes the answer of a running request, if it has arrived.
    pub fn poll(&mut self, ai_cfg: &AiConfig, lang: Language) {
        let Some(job) = &self.job else {
            return;
        };
        // What was agreed to still holds (always for the local model).
        let mut agreed = true;
        if let Some((id, origin)) = &job.consent {
            let given = ai_cfg
                .connection(id)
                .is_some_and(|c| &c.origin() == origin && c.has_consent(AiFeature::Script));
            if !given {
                job.stop.0.consent_revoked.store(true, Ordering::SeqCst);
                agreed = false;
            }
        }
        let result = match job.rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err(ScriptError::Ai(AiError::BadResponse(
                "worker stopped".to_string(),
            ))),
        };
        let job = self.job.take().expect("checked above");
        // The answer was taken off the channel, so the slot is free either way.
        // A window that has since closed does not get the text, the review, or
        // a second try. Generating a script does not write a run record; the
        // worker has already finished, and nothing is cancelled.
        if !self.result_visible(job.window_id) {
            self.clear_status_if(job.progress.as_deref());
            return;
        }
        match result {
            Ok(text) if job.ask == Ask::Plan => {
                let answer = strip_think(&text).trim().to_string();
                if answer.is_empty() {
                    self.fail(
                        I18n::new(lang)
                            .pick([
                                "❌ 모델이 작업 계획 없이 답했습니다. 다시 시도해 보세요.",
                                "❌ The model answered without a plan. Try again.",
                                "❌ モデルが作業計画なしで答えました。もう一度試してください。",
                                "❌ 模型的回答里没有操作计划。请再试一次。",
                                "❌ El modelo respondió sin un plan. Inténtalo de nuevo.",
                                "❌ Das Modell hat ohne Plan geantwortet. Versuche es erneut.",
                            ])
                            .to_string(),
                    );
                    return;
                }
                let checked =
                    action_plan::check_in(&answer, &job.working_dir, self.runs_dir.as_deref());
                // A plan the model itself says cannot be made is shown, not asked again.
                let declined = checked.plan.as_ref().is_some_and(|p| p.actions.is_empty());
                if !checked.problems.is_empty() && !declined {
                    let why: Vec<String> = checked
                        .problems
                        .iter()
                        .map(|p| p.message(crate::config::Language::English))
                        .collect();
                    let job = match self.ask_again(job, &answer, &why, agreed, lang) {
                        Ok(()) => return,
                        Err(job) => *job,
                    };
                    self.queue_plan_review(job.prompt, job.working_dir, job.label, answer, lang);
                    return;
                }
                self.queue_plan_review(job.prompt, job.working_dir, job.label, answer, lang);
            }
            Ok(text) => {
                let code = strip_code_fences(&strip_think(&text));
                if code.trim().is_empty() {
                    // Only thinking, or nothing: never fill in another script.
                    self.fail(
                        I18n::new(lang)
                            .pick([
                                "❌ 모델이 스크립트 없이 답했습니다. 다시 시도해 보세요.",
                                "❌ The model answered without a script. Try again.",
                                "❌ モデルがスクリプトなしで答えました。もう一度試してください。",
                                "❌ 模型的回答里没有脚本。请再试一次。",
                                "❌ El modelo respondió sin un script. Inténtalo de nuevo.",
                                "❌ Das Modell hat ohne Skript geantwortet. Versuche es erneut.",
                            ])
                            .to_string(),
                    );
                    return;
                }
                // The model was asked for this computer's shell.
                let shell = Shell::current();
                // A command written as a path (`/bin/ls`, `\ls`) stays refused; the
                // model may rewrite it with bare names once.
                let plan = script_safety::plan(&code, &job.working_dir, shell);
                let job = if plan
                    .problems
                    .iter()
                    .any(|p| matches!(p.reason, script_safety::Reason::CommandPath(_)))
                {
                    let why: Vec<String> = plan
                        .problems
                        .iter()
                        .map(|p| p.message(crate::config::Language::English))
                        .collect();
                    match self.ask_again(job, &code, &why, agreed, lang) {
                        Ok(()) => return,
                        Err(job) => *job,
                    }
                } else {
                    job
                };
                let explanation = crate::config::fill(
                    lang,
                    [
                        "{}이(가) 만든 스크립트입니다.",
                        "Generated by {}.",
                        "{} が作成したスクリプトです。",
                        "由 {} 生成的脚本。",
                        "Script generado por {}.",
                        "Von {} erzeugtes Skript.",
                    ],
                    &[&job.label],
                );
                self.queue_review(
                    ai_cfg,
                    job.prompt,
                    job.working_dir,
                    job.label,
                    explanation,
                    (code, shell),
                    lang,
                );
            }
            Err(err) => {
                // `AiError` texts are already redacted. The runtime texts take a language.
                let why = match &err {
                    ScriptError::Ai(e) => e.message(lang),
                    ScriptError::Runtime(e) => e.message(lang),
                };
                let source = if job.local {
                    I18n::new(lang).pick([
                        "로컬 AI",
                        "local AI",
                        "ローカル AI",
                        "本地 AI",
                        "IA local",
                        "lokale KI",
                    ])
                } else {
                    I18n::new(lang).pick([
                        "외부 AI 연결",
                        "external AI connection",
                        "外部 AI 接続",
                        "外部 AI 连接",
                        "conexión de IA externa",
                        "externe KI-Verbindung",
                    ])
                };
                self.fail(match job.ask {
                    Ask::Script => crate::config::fill(
                        lang,
                        [
                            "❌ 스크립트 생성 실패 ({}): {}",
                            "❌ Script generation failed ({}): {}",
                            "❌ スクリプトの生成に失敗しました ({}): {}",
                            "❌ 脚本生成失败 ({}): {}",
                            "❌ Error al generar el script ({}): {}",
                            "❌ Skript konnte nicht erzeugt werden ({}): {}",
                        ],
                        &[&source, &why],
                    ),
                    Ask::Plan => crate::config::fill(
                        lang,
                        [
                            "❌ 작업 계획 생성 실패 ({}): {}",
                            "❌ Plan generation failed ({}): {}",
                            "❌ 作業計画の生成に失敗しました ({}): {}",
                            "❌ 操作计划生成失败 ({}): {}",
                            "❌ Error al generar el plan ({}): {}",
                            "❌ Plan konnte nicht erzeugt werden ({}): {}",
                        ],
                        &[&source, &why],
                    ),
                });
            }
        }
    }

    /// Waits up to `limit` for a running request (tests and scripts without a UI).
    pub fn wait(&mut self, ai_cfg: &AiConfig, lang: Language, limit: Duration) {
        let end = std::time::Instant::now() + limit;
        while self.job.is_some() && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(10));
            self.poll(ai_cfg, lang);
        }
    }

    /// Sends the request back to the model once, with the reasons the app refused
    /// `answer` (in English, for the model). `Err(job)` when it may not: it was asked
    /// again already, it cannot be resent, or what was agreed to no longer holds.
    fn ask_again(
        &mut self,
        job: ScriptJob,
        answer: &str,
        why: &[String],
        agreed: bool,
        lang: Language,
    ) -> Result<(), Box<ScriptJob>> {
        if job.retried || !agreed || job.stop.0.cancel.load(Ordering::SeqCst) {
            return Err(Box::new(job));
        }
        let Some(asker) = job.asker.clone() else {
            return Err(Box::new(job));
        };
        let user = refused_feedback(&job.prompt, answer, why);
        let preparing = Arc::new(AtomicBool::new(job.local));
        let rx = asker.send(
            job.system.clone(),
            user,
            job.stop.0.clone(),
            preparing.clone(),
        );
        let ask = job.ask;
        let progress = match ask {
            Ask::Plan => I18n::new(lang).pick([
                "⏳ 작업 계획에 문제가 있어 모델에게 한 번 더 고쳐 달라고 하는 중입니다…",
                "⏳ The plan had problems; asking the model once more to fix it…",
                "⏳ 作業計画に問題があるため、モデルにもう一度修正を頼んでいます…",
                "⏳ 操作计划有问题，正在请模型再改一次…",
                "⏳ El plan tenía problemas; se le pide al modelo que lo corrija una vez más…",
                "⏳ Der Plan hatte Probleme; das Modell wird noch einmal um eine Korrektur gebeten…",
            ]),
            Ask::Script => I18n::new(lang).pick([
                "⏳ 스크립트에 문제가 있어 모델에게 한 번 더 고쳐 달라고 하는 중입니다…",
                "⏳ The script had problems; asking the model once more to fix it…",
                "⏳ スクリプトに問題があるため、モデルにもう一度修正を頼んでいます…",
                "⏳ 脚本有问题，正在请模型再改一次…",
                "⏳ El script tenía problemas; se le pide al modelo que lo corrija una vez más…",
                "⏳ Das Skript hatte Probleme; das Modell wird noch einmal um eine Korrektur gebeten…",
            ]),
        }
        .to_string();
        self.job = Some(ScriptJob {
            rx,
            retried: true,
            preparing,
            progress: Some(progress.clone()),
            ..job
        });
        self.status_message = Some(progress);
        Ok(())
    }

    /// Lists a plan for the user to approve; [`Self::approve_plan`] runs it.
    fn queue_plan_review(
        &mut self,
        prompt: String,
        working_dir: PathBuf,
        provider_used: String,
        answer: String,
        lang: Language,
    ) {
        let checked = action_plan::check_in(&answer, &working_dir, self.runs_dir.as_deref());
        let summary = checked
            .plan
            .as_ref()
            .map(|p| p.summary.trim().to_string())
            .unwrap_or_default();
        let by = crate::config::fill(
            lang,
            [
                "{}이(가) 만든 작업 계획입니다.",
                "A plan by {}.",
                "{} が作成した作業計画です。",
                "由 {} 制定的操作计划。",
                "Un plan de {}.",
                "Ein Plan von {}.",
            ],
            &[&provider_used],
        );
        let explanation = if summary.is_empty() {
            by
        } else {
            format!("{by} {summary}")
        };
        self.chat.push(ChatLine {
            user: false,
            text: explanation.clone(),
        });
        self.pending_review = None;
        self.plan_selected_row = None;
        self.plan_focus = None;
        self.plan_review = Some(PendingPlanReview {
            prompt,
            provider_used,
            explanation,
            answer,
            working_dir,
            checked,
            user_confirmed_trash: false,
        });
        self.status_message = Some(
            I18n::new(lang)
                .pick([
                    "🔒 아래 변경 목록을 확인한 뒤 [승인 및 실행]을 눌러 주세요. 목록에 있는 것만 바뀝니다.",
                    "🔒 Check the change list below, then approve. Only what it lists changes.",
                    "🔒 下の変更一覧を確認してから承認してください。一覧にあるものだけが変わります。",
                    "🔒 请查看下方的更改列表，然后批准。只会更改列表中的内容。",
                    "🔒 Revisa la lista de cambios de abajo y luego aprueba. Solo cambia lo que aparece en ella.",
                    "🔒 Prüfe die Änderungsliste unten und genehmige sie dann. Es ändert sich nur, was dort steht.",
                ])
                .to_string(),
        );
    }

    /// Runs the reviewed plan on a worker thread; [`Self::poll_execution`] takes its
    /// result. The plan is checked again first: it runs only when its change list,
    /// hash and folder are still what the user was shown. Returns whether it started.
    pub fn approve_plan(&mut self, lang: Language) -> bool {
        if self.is_running() {
            self.status_message = Some(
                I18n::new(lang)
                    .pick([
                        "⛔ 다른 작업이 아직 실행 중입니다.",
                        "⛔ Something else is still running.",
                        "⛔ 別の作業がまだ実行中です。",
                        "⛔ 还有其他任务正在运行。",
                        "⛔ Hay otra tarea en ejecución.",
                        "⛔ Etwas anderes läuft noch.",
                    ])
                    .to_string(),
            );
            return false;
        }
        let Some(mut review) = self.plan_review.take() else {
            return false;
        };
        let now = action_plan::check_in(
            &review.answer,
            &review.working_dir,
            self.runs_dir.as_deref(),
        );
        let shown = &review.checked;
        if now.hash != shown.hash
            || now.root != shown.root
            || now.steps != shown.steps
            || now.problems != shown.problems
        {
            self.status_message = Some(
                I18n::new(lang)
                    .pick([
                        "⛔ 실행하지 않았습니다: 검토한 뒤 폴더 상태가 바뀌어 변경 목록이 달라졌습니다. 바뀐 목록을 확인하고 다시 승인해 주세요.",
                        "⛔ Not run: the folder changed after the review, so the change list did. Check the new list and approve again.",
                        "⛔ 実行しませんでした: 確認のあとフォルダーの状態が変わり、変更一覧が違います。新しい一覧を確認して、もう一度承認してください。",
                        "⛔ 未执行: 审查之后文件夹状态变了，更改列表也变了。请查看新列表并再次批准。",
                        "⛔ No se ejecutó: la carpeta cambió tras la revisión y la lista de cambios también. Revisa la nueva lista y aprueba de nuevo.",
                        "⛔ Nicht ausgeführt: Der Ordner hat sich nach der Prüfung geändert, und damit die Änderungsliste. Prüfe die neue Liste und genehmige erneut.",
                    ])
                    .to_string(),
            );
            // Show what it is now; the next approval is for that.
            review.checked = now;
            review.user_confirmed_trash = false;
            self.plan_review = Some(review);
            return false;
        }
        // Held to what runs now (the same as what was shown, checked above).
        let refused = if !review.approves(&now) {
            Some(I18n::new(lang).pick([
                "⛔ 실행하지 않았습니다: 작업 계획이 안전 규칙에 맞지 않거나 휴지통 이동을 확인하지 않았습니다.",
                "⛔ Not run: the plan breaks the safety rules or the move to the trash was not confirmed.",
                "⛔ 実行しませんでした: 作業計画が安全規則に合わないか、ごみ箱への移動が確認されていません。",
                "⛔ 未执行: 操作计划不符合安全规则，或未确认移到回收站。",
                "⛔ No se ejecutó: el plan incumple las reglas de seguridad o no se confirmó el traslado a la papelera.",
                "⛔ Nicht ausgeführt: Der Plan verstößt gegen die Sicherheitsregeln oder das Verschieben in den Papierkorb wurde nicht bestätigt.",
            ]))
        } else if self.runs_dir.is_none() {
            Some(I18n::new(lang).pick([
                "⛔ 실행하지 않았습니다: 되돌리기 기록을 둘 앱 데이터 폴더가 없습니다.",
                "⛔ Not run: there is no app data folder for the undo log.",
                "⛔ 実行しませんでした: 元に戻す記録を置くアプリデータフォルダーがありません。",
                "⛔ 未执行: 没有可存放撤销记录的应用数据文件夹。",
                "⛔ No se ejecutó: no hay una carpeta de datos de la app para el registro de deshacer.",
                "⛔ Nicht ausgeführt: Es gibt keinen App-Datenordner für das Rückgängig-Protokoll.",
            ]))
        } else if self
            .runs_dir
            .as_deref()
            .is_some_and(|runs| overlaps(runs, &review.working_dir))
        {
            Some(I18n::new(lang).pick([
                "⛔ 실행하지 않았습니다: 작업 폴더가 되돌리기 기록을 두는 앱 데이터 폴더와 겹칩니다.",
                "⛔ Not run: the folder overlaps the app data folder that keeps the undo log.",
                "⛔ 実行しませんでした: 作業フォルダーが、元に戻す記録を置くアプリデータフォルダーと重なります。",
                "⛔ 未执行: 工作文件夹与存放撤销记录的应用数据文件夹重叠。",
                "⛔ No se ejecutó: la carpeta se solapa con la carpeta de datos de la app que guarda el registro de deshacer.",
                "⛔ Nicht ausgeführt: Der Ordner überlappt den App-Datenordner, in dem das Rückgängig-Protokoll liegt.",
            ]))
        } else {
            None
        };
        if let Some(message) = refused {
            self.status_message = Some(message.to_string());
            self.plan_review = Some(review);
            return false;
        }
        let runs = self.runs_dir.clone().expect("checked above");
        let checked = now;
        let stop = CancelOnDrop::default();
        let flags = Arc::clone(&stop.0);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(action_plan::execute(&checked, &runs, &flags.cancel, lang));
        });
        let progress = plan_running_line(lang).to_string();
        self.plan_execution = Some(PlanJob {
            rx,
            review,
            started: Instant::now(),
            stop,
            window_id: self.origin,
            progress: Some(progress.clone()),
        });
        self.status_message = Some(progress);
        true
    }

    /// Takes the result of the running plan once it has ended.
    fn poll_plan_execution(&mut self, lang: Language) -> bool {
        let Some(job) = &self.plan_execution else {
            return false;
        };
        let result = match job.rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(std::io::Error::other("the worker stopped"))
            }
        };
        let PlanJob {
            review,
            window_id,
            progress,
            ..
        } = self.plan_execution.take().expect("checked above");
        // The journal is already written. The record of `run_dir` is how undo
        // finds it, so that is kept even when the window is gone. Only the
        // status line is the screen.
        let show = self.result_visible(window_id);
        if !show {
            self.clear_status_if(progress.as_deref());
        }
        let out = match result {
            Ok(out) => out,
            Err(e) => {
                if show {
                    self.status_message = Some(format!(
                        I18n::new(lang).pick([
                            "❌ 작업 계획을 실행하지 못했습니다: {}",
                            "❌ Could not run the plan: {}",
                            "❌ 作業計画を実行できませんでした: {}",
                            "❌ 无法执行操作计划: {}",
                            "❌ No se pudo ejecutar el plan: {}",
                            "❌ Der Plan konnte nicht ausgeführt werden: {}",
                        ]),
                        e
                    ));
                }
                return false;
            }
        };
        let changes = review
            .checked
            .changes()
            .iter()
            .map(|c| c.describe(&review.working_dir, lang))
            .collect();
        let notes = out.log.notes.clone();
        let undo_notes = out
            .rolled_back
            .as_ref()
            .map(|u| u.skipped.iter().chain(&u.maybe_left).cloned().collect())
            .unwrap_or_default();
        // Rolled back only when undo found every step undone; otherwise the record
        // can be undone again.
        let rolled_back = out.rolled_back.as_ref().is_some_and(|u| u.complete);
        // Undo again only helps with what is not on another drive.
        let retry = out
            .rolled_back
            .as_ref()
            .is_some_and(|u| u.left > u.other_drive);
        let next = if retry {
            I18n::new(lang).pick([
                "기록에서 남은 항목을 확인하고 [되돌리기]를 다시 눌러 주세요.",
                "Check what is left in the record and press Undo again.",
                "記録に残っている項目を確認し、[元に戻す] をもう一度押してください。",
                "请查看记录中剩余的项目，并再次按 [撤销]。",
                "Revisa lo que queda en el registro y pulsa Deshacer otra vez.",
                "Prüfe, was im Protokoll übrig ist, und drücke erneut Rückgängig.",
            ])
        } else {
            I18n::new(lang).pick([
                "다른 드라이브에 있어 되돌리지 못한 항목은 다시 시도해도 같으니, 기록을 보고 직접 정리해 주세요.",
                "What is on another drive cannot be undone by trying again; check the record and tidy it up yourself.",
                "別のドライブにあるため元に戻せなかった項目は、やり直しても同じです。記録を見て自分で整理してください。",
                "位于其他驱动器上、未能撤销的项目再试也一样。请查看记录并自行整理。",
                "Lo que está en otra unidad no se deshace al intentarlo de nuevo; revisa el registro y ordénalo tú.",
                "Was auf einem anderen Laufwerk liegt, lässt sich durch einen neuen Versuch nicht rückgängig machen; sieh im Protokoll nach und räume es selbst auf.",
            ])
        };
        let message = match (&out.error, rolled_back) {
            (None, _) => format!(
                I18n::new(lang).pick([
                    "✅ 승인한 작업 계획을 마쳤습니다 ({}단계).",
                    "✅ The approved plan is done ({} step(s)).",
                    "✅ 承認した作業計画が完了しました ({} 段階)。",
                    "✅ 已完成批准的操作计划 ({} 步)。",
                    "✅ El plan aprobado ha terminado ({} paso(s)).",
                    "✅ Der genehmigte Plan ist fertig ({} Schritt(e)).",
                ]),
                out.done
            ),
            (Some(e), true) => format!(
                I18n::new(lang).pick([
                    "⚠ 작업 계획을 멈추고 한 일을 되돌렸습니다: {}",
                    "⚠ The plan stopped and what it did was rolled back: {}",
                    "⚠ 作業計画を止め、行った操作を元に戻しました: {}",
                    "⚠ 操作计划已停止，已撤销已做的更改: {}",
                    "⚠ El plan se detuvo y lo que hizo se revirtió: {}",
                    "⚠ Der Plan wurde angehalten und das, was er getan hat, wurde zurückgesetzt: {}",
                ]),
                e
            ),
            (Some(e), false) => format!(
                I18n::new(lang).pick([
                    "❌ 작업 계획이 멈췄고, 한 일을 모두 되돌리지는 못했습니다: {}. {}",
                    "❌ The plan stopped, and not everything it did could be rolled back: {}. {}",
                    "❌ 作業計画が止まり、行った操作をすべて元に戻すことはできませんでした: {}。{}",
                    "❌ 操作计划已停止，未能撤销全部已做的更改: {}。{}",
                    "❌ El plan se detuvo y no se pudo revertir todo lo que hizo: {}. {}",
                    "❌ Der Plan wurde angehalten, und nicht alles, was er getan hat, konnte zurückgesetzt werden: {}. {}",
                ]),
                e, next
            ),
        };
        if show {
            self.status_message = Some(message);
        }
        self.execution_history.insert(
            0,
            AgentExecutionRecord {
                timestamp: chrono::Local::now().format("%H:%M:%S").to_string(),
                prompt: review.prompt,
                script_code: review.answer,
                exit_code: i32::from(out.error.is_some()),
                stdout: String::new(),
                stderr: out.error.clone().unwrap_or_default(),
                changes,
                run_dir: Some(out.run_dir),
                notes,
                undo_notes,
                undone: rolled_back,
            },
        );
        true
    }

    /// Drops the progress line this request put up, and only that line.
    /// A later line from another window is left as it is.
    fn clear_status_if(&mut self, text: Option<&str>) {
        if text.is_some() && self.status_message.as_deref() == text {
            self.status_message = None;
        }
    }

    fn fail(&mut self, message: String) {
        self.pending_review = None;
        self.plan_review = None;
        self.can_retry = true;
        self.status_message = Some(message.clone());
        self.chat.push(ChatLine {
            user: false,
            text: message,
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn queue_review(
        &mut self,
        ai_cfg: &AiConfig,
        prompt: String,
        working_dir: PathBuf,
        provider_used: String,
        explanation: String,
        (script_code, shell): (String, Shell),
        lang: Language,
    ) {
        let audit = audit_script_security(
            &script_code,
            &working_dir,
            ai_cfg.block_outside_workspace,
            lang,
        );
        let plan = script_safety::plan(&script_code, &working_dir, shell);
        let mut audit = audit;
        add_exec_risks(&mut audit, (&script_code, shell), &plan, &working_dir, lang);
        let shown = Shown::of(&script_code, &plan, &working_dir, shell);
        self.chat.push(ChatLine {
            user: false,
            text: explanation.clone(),
        });
        self.plan_review = None;
        self.pending_review = Some(PendingScriptReview {
            prompt,
            provider_used,
            explanation,
            script_code,
            working_dir,
            audit,
            user_confirmed_high_risk: false,
            plan,
            shell,
            shown,
            block_outside_workspace: ai_cfg.block_outside_workspace,
        });
        self.status_message = Some(
            I18n::new(lang)
                .pick([
                    "🔒 보안 검토 게이트: 생성된 스크립트를 아래에서 검토한 후 [승인 및 실행]을 눌러주세요.",
                    "🔒 Security Gate: Please review the generated script below before approving execution.",
                    "🔒 セキュリティ確認ゲート: 生成されたスクリプトを下で確認してから、実行を承認してください。",
                    "🔒 安全审查关卡: 请先在下方审查生成的脚本，再批准执行。",
                    "🔒 Control de seguridad: revisa abajo el script generado antes de aprobar la ejecución.",
                    "🔒 Sicherheitsprüfung: Bitte prüfe das erzeugte Skript unten, bevor du die Ausführung genehmigst.",
                ])
                .to_string(),
        );
    }

    pub fn re_audit_pending(&mut self, block_outside_workspace: bool, lang: Language) {
        if let Some(rev) = &mut self.pending_review {
            rev.audit = audit_script_security(
                &rev.script_code,
                &rev.working_dir,
                block_outside_workspace,
                lang,
            );
            rev.plan = script_safety::plan(&rev.script_code, &rev.working_dir, rev.shell);
            add_exec_risks(
                &mut rev.audit,
                (&rev.script_code, rev.shell),
                &rev.plan,
                &rev.working_dir,
                lang,
            );
            rev.block_outside_workspace = block_outside_workspace;
            let shown = Shown::of(&rev.script_code, &rev.plan, &rev.working_dir, rev.shell);
            if shown != rev.shown {
                // Something else is shown now: a high-risk confirmation was for the old one.
                rev.user_confirmed_high_risk = false;
                rev.shown = shown;
            }
        }
    }

    /// Starts the reviewed script on a worker thread; [`Self::poll_execution`] takes
    /// its result. Returns whether it started.
    pub fn approve_and_execute_pending(&mut self, lang: Language) -> bool {
        if !self.execution_enabled {
            self.status_message = Some(format!("⛔ {}", experimental_note(&I18n::new(lang))));
            return false;
        }
        if self.is_running() {
            self.status_message = Some(
                I18n::new(lang)
                    .pick([
                        "⛔ 다른 스크립트가 아직 실행 중입니다.",
                        "⛔ Another script is still running.",
                        "⛔ 別のスクリプトがまだ実行中です。",
                        "⛔ 还有另一个脚本正在运行。",
                        "⛔ Otro script sigue en ejecución.",
                        "⛔ Ein anderes Skript läuft noch.",
                    ])
                    .to_string(),
            );
            return false;
        }
        let Some(review) = self.pending_review.take() else {
            return false;
        };
        if let Some(message) = review.shell_mismatch(lang) {
            self.status_message = Some(message);
            self.pending_review = Some(review);
            return false;
        }
        // The script runs only as it was listed: read it again now.
        let plan = script_safety::plan(&review.script_code, &review.working_dir, Shell::current());
        let here = Shell::current();
        let now = Shown::of(&review.script_code, &plan, &review.working_dir, here);
        if now != review.shown {
            self.status_message = Some(
                I18n::new(lang)
                    .pick([
                        "⛔ 실행하지 않았습니다: 검토한 뒤 스크립트, 변경 목록, 작업 폴더 또는 셸이 바뀌었습니다. 바뀐 내용을 확인하고 다시 승인해 주세요.",
                        "⛔ Not run: the script, its change list, the folder or the shell changed after the review. Check what changed and approve again.",
                        "⛔ 実行しませんでした: 確認のあと、スクリプト、変更一覧、作業フォルダー、またはシェルが変わりました。変わった内容を確認して、もう一度承認してください。",
                        "⛔ 未执行: 审查之后脚本、更改列表、工作文件夹或 shell 发生了变化。请查看变化并再次批准。",
                        "⛔ No se ejecutó: el script, su lista de cambios, la carpeta o el shell cambiaron tras la revisión. Revisa qué cambió y aprueba de nuevo.",
                        "⛔ Nicht ausgeführt: Das Skript, seine Änderungsliste, der Ordner oder die Shell hat sich nach der Prüfung geändert. Prüfe die Änderung und genehmige erneut.",
                    ])
                    .to_string(),
            );
            let rule = review.block_outside_workspace;
            self.pending_review = Some(review);
            // Show what it is now; the next approval is for that.
            self.re_audit_pending(rule, lang);
            return false;
        }
        // `plan` is the shown one (checked above); it may still break the rules, and
        // the button's checks (policy, confirmed high risk) hold here too.
        let refused = if !plan.can_run() || !review.can_approve() {
            Some(I18n::new(lang).pick([
                "⛔ 실행하지 않았습니다: 스크립트가 검토한 변경 목록과 다르거나 안전 규칙에 맞지 않습니다.",
                "⛔ Not run: the script differs from the reviewed change list or breaks the safety rules.",
                "⛔ 実行しませんでした: スクリプトが確認した変更一覧と違うか、安全規則に合いません。",
                "⛔ 未执行: 脚本与审查过的更改列表不一致，或不符合安全规则。",
                "⛔ No se ejecutó: el script no coincide con la lista de cambios revisada o incumple las reglas de seguridad.",
                "⛔ Nicht ausgeführt: Das Skript weicht von der geprüften Änderungsliste ab oder verstößt gegen die Sicherheitsregeln.",
            ]))
        } else if self.runs_dir.is_none() && !plan.changes.is_empty() {
            Some(I18n::new(lang).pick([
                "⛔ 실행하지 않았습니다: 되돌리기 기록을 둘 앱 데이터 폴더가 없습니다.",
                "⛔ Not run: there is no app data folder for the undo log.",
                "⛔ 実行しませんでした: 元に戻す記録を置くアプリデータフォルダーがありません。",
                "⛔ 未执行: 没有可存放撤销记录的应用数据文件夹。",
                "⛔ No se ejecutó: no hay una carpeta de datos de la app para el registro de deshacer.",
                "⛔ Nicht ausgeführt: Es gibt keinen App-Datenordner für das Rückgängig-Protokoll.",
            ]))
        } else if !plan.changes.is_empty()
            && self
                .runs_dir
                .as_deref()
                .is_some_and(|runs| overlaps(runs, &review.working_dir))
        {
            // The script could change its own backups and undo log.
            Some(I18n::new(lang).pick([
                "⛔ 실행하지 않았습니다: 작업 폴더가 되돌리기 기록을 두는 앱 데이터 폴더와 겹칩니다.",
                "⛔ Not run: the folder overlaps the app data folder that keeps the undo log.",
                "⛔ 実行しませんでした: 作業フォルダーが、元に戻す記録を置くアプリデータフォルダーと重なります。",
                "⛔ 未执行: 工作文件夹与存放撤销记录的应用数据文件夹重叠。",
                "⛔ No se ejecutó: la carpeta se solapa con la carpeta de datos de la app que guarda el registro de deshacer.",
                "⛔ Nicht ausgeführt: Der Ordner überlappt den App-Datenordner, in dem das Rückgängig-Protokoll liegt.",
            ]))
        } else {
            None
        };
        if let Some(message) = refused {
            self.status_message = Some(message.to_string());
            self.pending_review = Some(review);
            return false;
        }
        let run = match &self.runs_dir {
            Some(dir) => match script_runs::prepare(&plan, &review.working_dir, dir) {
                Ok(run) => Some(run),
                Err(e) => {
                    self.status_message = Some(format!(
                        I18n::new(lang).pick([
                            "⛔ 실행하지 않았습니다: 덮어쓸 파일을 보관하지 못했습니다 ({})",
                            "⛔ Not run: could not keep the files it overwrites ({})",
                            "⛔ 実行しませんでした: 上書きするファイルを保管できませんでした ({})",
                            "⛔ 未执行: 未能保存将被覆盖的文件 ({})",
                            "⛔ No se ejecutó: no se pudieron conservar los archivos que se sobrescriben ({})",
                            "⛔ Nicht ausgeführt: Die Dateien, die überschrieben werden, konnten nicht aufbewahrt werden ({})",
                        ]),
                        e
                    ));
                    self.pending_review = Some(review);
                    return false;
                }
            },
            None => None,
        };
        let script = script_runs::without_deletes(&review.script_code, &plan);
        let cmd = script_command(&script, &review.working_dir, Shell::current());
        let stop = CancelOnDrop::default();
        let flags = Arc::clone(&stop.0);
        let limit = self.script_timeout;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(run_limited(cmd, limit, &flags.cancel));
        });
        let progress = script_running_line(lang).to_string();
        self.execution = Some(ExecJob {
            rx,
            review,
            plan,
            run,
            started: Instant::now(),
            stop,
            window_id: self.origin,
            progress: Some(progress.clone()),
        });
        self.status_message = Some(progress);
        true
    }

    /// Whether an approved script or plan is running.
    pub fn is_running(&self) -> bool {
        self.execution.is_some() || self.plan_execution.is_some()
    }

    /// Ends the running script and what it started; nothing is deleted. A running
    /// plan stops before its next step and rolls back.
    pub fn cancel_execution(&mut self) {
        if let Some(job) = &self.execution {
            job.stop.0.cancel.store(true, Ordering::SeqCst);
        }
        if let Some(job) = &self.plan_execution {
            job.stop.0.cancel.store(true, Ordering::SeqCst);
        }
    }

    /// Takes the result of the running script or plan once it has ended. Returns
    /// whether it did (the panes show the changes).
    pub fn poll_execution(&mut self, lang: Language) -> bool {
        if self.poll_plan_execution(lang) {
            return true;
        }
        let Some(job) = &self.execution else {
            return false;
        };
        let output_res = match job.rx.try_recv() {
            Ok(r) => r,
            Err(mpsc::TryRecvError::Empty) => return false,
            Err(mpsc::TryRecvError::Disconnected) => {
                Err(std::io::Error::other("the worker stopped"))
            }
        };
        let ExecJob {
            review,
            plan,
            run,
            window_id,
            progress,
            ..
        } = self.execution.take().expect("checked above");
        // Deletes move to the run's trash, and `log.json` is written, only in
        // `finish`. That and the history row stay when the window is gone.
        // The status line is the screen.
        let show = self.result_visible(window_id);
        if !show {
            self.clear_status_if(progress.as_deref());
        }
        let timestamp = chrono::Local::now().format("%H:%M:%S").to_string();
        let changes = plan
            .changes
            .iter()
            .map(|c| c.describe(&review.working_dir, lang))
            .collect();
        match output_res {
            Ok(out) => {
                let code = out.code.unwrap_or(-1);
                let stdout = crate::tty::decode_console_bytes(&out.stdout);
                let stderr = crate::tty::decode_console_bytes(&out.stderr);
                // Deletes happen only after a run without errors. A stopped run has
                // no exit code (-1 here).
                let ended_well = code == 0 && stderr.trim().is_empty();
                let (run_dir, mut notes) = match run {
                    Some(run) => {
                        let dir = run.dir.clone();
                        (
                            Some(dir),
                            script_runs::finish(run, &plan, ended_well, lang).notes,
                        )
                    }
                    None => (None, Vec::new()),
                };
                let secs = self.script_timeout.as_secs();
                let message = match out.stopped {
                    Some(Stopped::TimedOut) => format!(
                        I18n::new(lang).pick([
                            "⏱ 시간 제한({}초)을 넘어 스크립트를 멈췄습니다. 삭제는 하지 않았습니다.",
                            "⏱ The script ran over its time limit ({} s) and was stopped. Nothing was deleted.",
                            "⏱ 制限時間 ({} 秒) を超えたためスクリプトを止めました。削除はしていません。",
                            "⏱ 脚本超过了时间限制 ({} 秒) 并已停止。没有删除任何内容。",
                            "⏱ El script superó su límite de tiempo ({} s) y se detuvo. No se borró nada.",
                            "⏱ Das Skript hat sein Zeitlimit ({} s) überschritten und wurde angehalten. Es wurde nichts gelöscht.",
                        ]),
                        secs
                    ),
                    Some(Stopped::Cancelled) => I18n::new(lang)
                        .pick([
                            "⏹ 스크립트를 멈췄습니다. 삭제는 하지 않았습니다.",
                            "⏹ The script was stopped. Nothing was deleted.",
                            "⏹ スクリプトを止めました。削除はしていません。",
                            "⏹ 脚本已停止。没有删除任何内容。",
                            "⏹ El script se detuvo. No se borró nada.",
                            "⏹ Das Skript wurde angehalten. Es wurde nichts gelöscht.",
                        ])
                        .to_string(),
                    None if code == 0 => I18n::new(lang)
                        .pick([
                            "✅ 검토된 스크립트가 성공적으로 실행되었습니다.",
                            "✅ Approved script executed successfully.",
                            "✅ 確認済みのスクリプトが正常に実行されました。",
                            "✅ 已审查的脚本已成功执行。",
                            "✅ El script aprobado se ejecutó correctamente.",
                            "✅ Das genehmigte Skript wurde erfolgreich ausgeführt.",
                        ])
                        .to_string(),
                    None => format!(
                        I18n::new(lang).pick([
                            "⚠ 스크립트가 종료 코드 {}로 끝났습니다.",
                            "⚠ Script exited with code {}",
                            "⚠ スクリプトが終了コード {} で終了しました。",
                            "⚠ 脚本以退出码 {} 结束。",
                            "⚠ El script terminó con el código {}.",
                            "⚠ Skript wurde mit Code {} beendet.",
                        ]),
                        code
                    ),
                };
                if out.stopped.is_some() {
                    notes.insert(0, message.clone());
                }
                if show {
                    self.status_message = Some(message);
                }
                self.execution_history.insert(
                    0,
                    AgentExecutionRecord {
                        timestamp,
                        prompt: review.prompt,
                        script_code: review.script_code,
                        exit_code: code,
                        stdout,
                        stderr,
                        changes,
                        run_dir,
                        notes,
                        undo_notes: Vec::new(),
                        undone: false,
                    },
                );
                true
            }
            Err(e) => {
                if let Some(run) = run {
                    script_runs::finish(run, &plan, false, lang);
                }
                if show {
                    self.status_message = Some(format!(
                        I18n::new(lang).pick([
                            "❌ 스크립트를 실행하지 못했습니다: {}",
                            "❌ Failed to execute script: {}",
                            "❌ スクリプトを実行できませんでした: {}",
                            "❌ 未能执行脚本: {}",
                            "❌ No se pudo ejecutar el script: {}",
                            "❌ Skript konnte nicht ausgeführt werden: {}",
                        ]),
                        e
                    ));
                }
                false
            }
        }
    }

    /// Waits up to `limit` for the running script (tests and scripts without a UI).
    /// Returns whether it ended within it.
    pub fn wait_execution(&mut self, lang: Language, limit: Duration) -> bool {
        let end = Instant::now() + limit;
        while self.is_running() && Instant::now() < end {
            if self.poll_execution(lang) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    /// Undoes the run of `execution_history[index]`.
    pub fn undo_run(&mut self, index: usize, lang: Language) -> bool {
        if self.is_running() {
            return false;
        }
        let Some(rec) = self.execution_history.get_mut(index) else {
            return false;
        };
        let Some(dir) = rec.run_dir.clone().filter(|_| !rec.undone) else {
            return false;
        };
        match script_runs::undo(&dir, lang) {
            Ok(done) => {
                rec.undone = done.complete;
                // Replaced, not added to: trying again says what is left now.
                rec.undo_notes = done
                    .skipped
                    .iter()
                    .chain(&done.maybe_left)
                    .cloned()
                    .collect();
                let (n, left) = (done.restored, done.left);
                // "Undone" only when every step is.
                let extra = if left > done.other_drive {
                    I18n::new(lang).pick([
                        "기록을 확인하고 다시 시도해 주세요.",
                        "Check the record and try again.",
                        "記録を確認して、もう一度試してください。",
                        "请查看记录并再试一次。",
                        "Revisa el registro e inténtalo de nuevo.",
                        "Prüfe das Protokoll und versuche es erneut.",
                    ])
                } else {
                    I18n::new(lang).pick([
                        "다른 드라이브에 있어 다시 시도해도 같으니, 기록을 보고 직접 정리해 주세요.",
                        "They are on another drive, so trying again will not help; tidy them up yourself.",
                        "別のドライブにあるためやり直しても同じです。自分で整理してください。",
                        "它们在其他驱动器上，再试也没有用。请自行整理。",
                        "Están en otra unidad, así que intentarlo de nuevo no servirá; ordénalos tú.",
                        "Sie liegen auf einem anderen Laufwerk, ein neuer Versuch hilft also nicht; räume sie selbst auf.",
                    ])
                };
                self.status_message = Some(if done.complete {
                    format!(
                        I18n::new(lang).pick([
                            "↩ 되돌렸습니다: {}건",
                            "↩ Undone: {} item(s)",
                            "↩ 元に戻しました: {} 件",
                            "↩ 已撤销: {} 项",
                            "↩ Deshecho: {} elemento(s)",
                            "↩ Rückgängig gemacht: {} Element(e)",
                        ]),
                        n
                    )
                } else {
                    format!(
                        I18n::new(lang).pick([
                            "⚠ 모두 되돌리지는 못했습니다: {}건은 되돌렸고 {}건은 그대로입니다. {}",
                            "⚠ Not everything was undone: {} item(s) undone, {} left as they are. {}",
                            "⚠ すべてを元に戻すことはできませんでした: {} 件は戻し、{} 件はそのままです。{}",
                            "⚠ 未能全部撤销: 已撤销 {} 项，还有 {} 项保持原样。{}",
                            "⚠ No se deshizo todo: {} elemento(s) deshecho(s), {} se quedan como están. {}",
                            "⚠ Nicht alles wurde rückgängig gemacht: {} Element(e) zurückgesetzt, {} bleiben unverändert. {}",
                        ]),
                        n, left, extra
                    )
                });
                true
            }
            Err(e) => {
                self.status_message = Some(format!("❌ {e}"));
                false
            }
        }
    }

    /// Renders the Large AI Agent Sidebar / Panel. Returns `true` if a script was executed so panes refresh.
    #[allow(clippy::too_many_arguments)]
    pub fn render_panel(
        &mut self,
        ui: &mut egui::Ui,
        ai_cfg: &mut AiConfig,
        hub: &mut ModelInstallerHub,
        active_dir: &Path,
        target_dir: Option<&Path>,
        selected_paths: &[PathBuf],
        entries: &[FileEntry],
        i18n: &I18n,
    ) -> bool {
        let lang = i18n.lang;
        let mut executed = false;
        self.execution_enabled = ai_cfg.script_execution_experimental;
        self.runtime_layout = hub.layout.clone();
        self.poll(ai_cfg, lang);
        if self.poll_execution(lang) {
            executed = true;
        }
        if self.is_busy() || self.is_running() {
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }

        let p = crate::ui_kit::Palette::of(ui);

        // Where scripts go.
        let script_conn = match &ai_cfg.routes.script {
            FeatureRoute::External(id) => ai_cfg.connection(id),
            _ => None,
        };
        let local = (ai_cfg.routes.script == FeatureRoute::Local)
            .then(|| hub.local_model_line(Feature::Script));
        // No usable model: scripts are off, the local model is not ready, or the
        // chosen connection is gone. The empty state is the only prompt then.
        let missing_model = match &ai_cfg.routes.script {
            FeatureRoute::Off => true,
            FeatureRoute::Local => !local.as_ref().is_some_and(|line| line.is_ready()),
            FeatureRoute::External(_) => script_conn.is_none(),
        };
        let blocked = missing_model;
        if blocked {
            ui.vertical_centered(|ui| {
                ui.add_space(24.0);
                crate::icon::draw_app_logo(ui, 48.0);
                ui.add_space(8.0);
                ui.label(i18n.pick([
                    "AI 작업에는 모델이 필요합니다",
                    "AI tasks need a model",
                    "AI 作業にはモデルが必要です",
                    "AI 任务需要模型",
                    "Las tareas de IA necesitan un modelo",
                    "KI-Aufgaben brauchen ein Modell",
                ]));
                ui.label(i18n.pick([
                    "정리는 규칙으로 계속할 수 있습니다",
                    "Organizing still works from the rules",
                    "整理はルールで続けられます",
                    "整理仍可按规则继续",
                    "Organizar sigue funcionando con las reglas",
                    "Ordnen geht weiter über die Regeln",
                ]));
                ui.horizontal(|ui| {
                    if ui
                        .button(i18n.pick([
                            "모델 받기",
                            "Get a model",
                            "モデルを入手",
                            "获取模型",
                            "Obtener un modelo",
                            "Modell holen",
                        ]))
                        .clicked()
                    {
                        self.show_model_hub = true;
                    }
                    if ui
                        .button(i18n.pick([
                            "연결 추가",
                            "Add a connection",
                            "接続を追加",
                            "添加连接",
                            "Añadir una conexión",
                            "Verbindung hinzufügen",
                        ]))
                        .clicked()
                    {
                        self.show_settings_panel = true;
                    }
                });
            });
        }
        let mut generate = false;
        if !blocked {
            let controls = prompt_controls(local.as_ref(), self.is_busy(), self.can_retry);
            // Where the request goes, in a card with the connection settings at its side.
            crate::ui_kit::card(ui, |ui| {
                ui.horizontal(|ui| {
                    crate::explorer_ui::section_title(ui, i18n.ai_route_heading());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let gear = crate::ui_icons::icon(ui, VectorIcon::Settings, 16.0, p.text_2)
                            .interact(egui::Sense::click());
                        crate::ui_kit::speak_as(
                            &gear,
                            egui::WidgetType::Button,
                            i18n.ai_connections_button(),
                            None,
                        );
                        if gear.on_hover_text(i18n.ai_connections_button()).clicked() {
                            self.show_settings_panel = true;
                        }
                    });
                });
                match script_conn {
                    Some(c) => {
                        ui.horizontal_wrapped(|ui| {
                            if c.is_external() {
                                crate::ui_kit::chip(ui, i18n.ai_route_external(), Tone::Warning);
                            } else {
                                crate::ui_kit::chip(ui, i18n.ai_route_this_pc(), Tone::Accent);
                            }
                            ui.label(
                                egui::RichText::new(format!("{} · {}", c.name, c.model))
                                    .small()
                                    .color(p.text_2),
                            );
                        });
                        if let Some(left) = self
                            .health
                            .disconnected_for(&c.id, std::time::Instant::now())
                        {
                            ui.horizontal_wrapped(|ui| {
                                crate::ui_kit::toned(
                                    ui,
                                    i18n.ai_disconnected(left.as_secs()),
                                    Tone::Danger,
                                );
                                if ui.small_button(i18n.ai_reconnect()).clicked() {
                                    self.health.reconnect(&c.id);
                                }
                            });
                        }
                    }
                    None if local.is_some() => {
                        let line = local.as_ref().expect("checked above");
                        ui.horizontal_wrapped(|ui| {
                            crate::ui_kit::chip(ui, i18n.ai_route_local(), Tone::Accent);
                            let (tone, text) = line.chip(lang);
                            crate::ui_kit::chip(ui, text, tone);
                        });
                        if blocked {
                            ui.horizontal_wrapped(|ui| {
                                crate::ui_kit::hint(ui, line.detail(lang));
                                if line.can_install()
                                    && ui.button(i18n.ai_install_script_model()).clicked()
                                {
                                    hub.ask_install(Feature::Script);
                                }
                            });
                        }
                    }
                    None => {
                        ui.horizontal_wrapped(|ui| {
                            crate::ui_kit::chip(ui, i18n.ai_route_rules(), Tone::Neutral);
                            crate::ui_kit::hint(ui, i18n.ai_route_rules_hint());
                        });
                    }
                }
                ui.horizontal(|ui| {
                    crate::ui_icons::icon(ui, VectorIcon::Folder, 14.0, p.text_3);
                    crate::ui_kit::hint(
                        ui,
                        i18n.ai_context_line(
                            &active_dir.display().to_string(),
                            selected_paths.len(),
                        ),
                    );
                });
            });
            ui.add_space(6.0);

            // Built-in prompt templates.
            ui.horizontal_wrapped(|ui| {
                for tpl in crate::ai_runtime::builtin_agent_prompt_templates() {
                    let chip = tpl.badge(i18n);
                    let full_prompt = tpl.prompt(i18n);
                    if ui
                        .add(egui::Button::new(egui::RichText::new(chip).small()).rounding(10.0))
                        .clicked()
                    {
                        self.prompt_input = full_prompt.to_string();
                    }
                }
            });

            // Multiline Prompt Input Box. Enter sends; Shift+Enter inserts a line.
            let prompt_id = ui.make_persistent_id("ai_prompt");
            if ui.memory(|memory| memory.has_focus(prompt_id)) {
                let submit = ui.input_mut(|input| {
                    !input.modifiers.shift
                        && input.consume_key(egui::Modifiers::NONE, egui::Key::Enter)
                });
                if submit {
                    generate = true;
                }
            }
            let prompt = ui
                .horizontal(|ui| {
                    ui.add_space(10.0);
                    ui.add_enabled(
                        !blocked,
                        egui::TextEdit::multiline(&mut self.prompt_input)
                            .id(prompt_id)
                            .desired_width(f32::INFINITY)
                            .desired_rows(2)
                            .min_size(egui::vec2(0.0, 32.0))
                            .hint_text(i18n.ai_prompt_placeholder()),
                    )
                })
                .inner;
            crate::ui_kit::name_if_empty(&prompt, i18n.ai_prompt_placeholder());

            ui.horizontal_wrapped(|ui| {
                if crate::ui_kit::primary_button(
                    ui,
                    controls.generate,
                    i18n.ai_generate_script_btn(),
                )
                .clicked()
                {
                    generate = true;
                }
                if self.is_busy() {
                    ui.spinner();
                }
                if self.is_preparing() {
                    crate::ui_kit::hint(ui, i18n.ai_preparing_script_model());
                }
                if script_conn.is_some() {
                    ui.toggle_value(&mut self.show_preview, i18n.ai_preview_sent());
                }
            });
            if self.show_preview && script_conn.is_some() {
                let preview = ScriptPayload::new(
                    Ask::of(ai_cfg),
                    self.prompt_input.trim(),
                    active_dir,
                    target_dir,
                    selected_paths,
                )
                .preview();
                egui::ScrollArea::vertical()
                    .id_salt("ai_send_preview")
                    .max_height(160.0)
                    .show(ui, |ui| {
                        ui.monospace(preview);
                    });
            }

            if let Some(msg) = &self.status_message {
                crate::ui_kit::hint(ui, msg.as_str());
            }
            if controls.retry && ui.small_button(i18n.ai_try_again()).clicked() {
                generate = true;
            }
        }

        if let Some(req) = self.pending_consent.clone() {
            let mut answer = None;
            if let Some(conn) = ai_cfg.connection(&req.connection_id) {
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.label(consent_text(conn, req.feature, lang));
                    egui::CollapsingHeader::new(i18n.pick([
                        "보낼 내용 미리보기",
                        "Preview what is sent",
                        "送信内容のプレビュー",
                        "预览将发送的内容",
                        "Ver lo que se enviará",
                        "Vorschau des Gesendeten",
                    ]))
                    .id_salt("ai_consent_preview")
                    .show(ui, |ui| {
                        ui.monospace(
                            ScriptPayload::new(
                                Ask::of(ai_cfg),
                                self.prompt_input.trim(),
                                active_dir,
                                target_dir,
                                selected_paths,
                            )
                            .preview(),
                        );
                    });
                    ui.small(i18n.pick([
                        "동의는 [AI 연결 설정]에서 언제든 거둘 수 있습니다.",
                        "You can take this back any time in [AI Connection Settings].",
                        "同意は [AI 接続設定] でいつでも取り消せます。",
                        "可随时在 [AI 连接设置] 中撤回同意。",
                        "Puedes retirar el permiso cuando quieras en [Ajustes de conexión de IA].",
                        "Du kannst das jederzeit in [KI-Verbindungseinstellungen] zurücknehmen.",
                    ]));
                    ui.horizontal(|ui| {
                        if ui
                            .button(i18n.pick([
                                "동의하고 보내기",
                                "Agree and send",
                                "同意して送信",
                                "同意并发送",
                                "Aceptar y enviar",
                                "Zustimmen und senden",
                            ]))
                            .clicked()
                        {
                            answer = Some(true);
                        }
                        if ui
                            .button(i18n.pick([
                                "취소",
                                "Cancel",
                                "キャンセル",
                                "取消",
                                "Cancelar",
                                "Abbrechen",
                            ]))
                            .clicked()
                        {
                            answer = Some(false);
                        }
                    });
                });
            } else {
                answer = Some(false);
            }
            if let Some(agree) = answer {
                generate = self.answer_consent(ai_cfg, agree, lang);
            }
        }

        if generate && !blocked {
            self.request_script_generation(
                ai_cfg,
                active_dir,
                target_dir,
                selected_paths,
                entries,
                lang,
            );
        }

        ui.separator();

        // Mandatory Script Security Review Gate & Execution History
        egui::ScrollArea::vertical().show(ui, |ui| {
            for line in &self.chat {
                let fill = if line.user {
                    crate::ui_kit::Palette::of(ui).bg_subtle
                } else {
                    crate::ui_kit::Palette::of(ui).bg_surface
                };
                egui::Frame::none()
                    .fill(fill)
                    .inner_margin(egui::Margin::symmetric(8.0, 6.0))
                    .rounding(8.0)
                    .show(ui, |ui| {
                        ui.label(&line.text);
                    });
                ui.add_space(4.0);
            }
            let mut trigger_execute = false;
            let execution_enabled = self.execution_enabled;
            let mut trigger_reject = false;
            let mut script_edited = false;

            if let Some(review) = &mut self.pending_review {
                egui::Frame::group(ui.style())
                    .stroke(egui::Stroke::new(1.5_f32, review.audit.overall_risk.color(&crate::ui_kit::Palette::of(ui))))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(i18n.pick(["스크립트 보안 검토 게이트 (실행 전 필수 검토)", "Script Security Review Gate (Mandatory Pre-Execution Check)", "スクリプト安全レビュー (実行前に必須)", "脚本安全审查 (执行前必查)", "Revisión de seguridad del script (obligatoria antes de ejecutar)", "Sicherheitsprüfung des Skripts (vor dem Ausführen Pflicht)"]));
                            ui.small(format!("[{}]", review.provider_used));
                        });

                        ui.colored_label(
                            review.audit.overall_risk.color(&crate::ui_kit::Palette::of(ui)),
                            review.audit.overall_risk.badge_text(i18n),
                        );

                        ui.label(&review.explanation);

                        if !review.audit.findings.is_empty() {
                            ui.separator();
                            ui.strong(i18n.pick(["정적 보안 분석 탐지 내역:", "Static Security Audit Findings:", "静的セキュリティ分析の検出内容:", "静态安全分析发现:", "Hallazgos del análisis estático de seguridad:", "Ergebnisse der statischen Sicherheitsprüfung:"]));
                            for f in &review.audit.findings {
                                ui.colored_label(
                                    f.severity.color(&crate::ui_kit::Palette::of(ui)),
                                    format!(
                                        "• [Line {} | {}] {}",
                                        f.line_number, f.rule_name, f.description
                                    ),
                                );
                            }
                        }

                        ui.separator();
                        ui.strong(i18n.pick(["실행하면 바뀌는 것:", "What running it changes:", "実行すると変わるもの:", "执行后会改变的内容:", "Qué cambia al ejecutarlo:", "Was das Ausführen ändert:"]));
                        if review.plan.changes.is_empty() && review.plan.can_run() {
                            ui.label(i18n.pick(["• 파일을 바꾸지 않습니다 (읽기 전용).", "• Changes no files (read-only).", "• ファイルは変更しません (読み取り専用)。", "• 不更改任何文件 (只读)。", "• No cambia ningún archivo (solo lectura).", "• Ändert keine Dateien (nur lesen)."]));
                        }
                        let changes = &review.plan.changes;
                        for (i, c) in changes.iter().enumerate() {
                            let line = format!("• {}", c.describe(&review.working_dir, lang));
                            let (dir, code) = (&review.working_dir, &review.script_code);
                            match exec_risk(c, &changes[..i], code, dir) {
                                Some(why) => ui.colored_label(
                                    SecurityRiskLevel::HighWarning.color(&crate::ui_kit::Palette::of(ui)),
                                    format!("{line}  🟠 HIGH: {}", why.text(lang)),
                                ),
                                None => ui.label(line),
                            };
                        }
                        if let Some(why) = review.shell_mismatch(lang) {
                            ui.colored_label(crate::ui_kit::Palette::of(ui).danger, why);
                        }
                        for p in &review.plan.problems {
                            ui.colored_label(
                                crate::ui_kit::Palette::of(ui).danger,
                                format!("⛔ {}", p.message(lang)),
                            );
                        }

                        ui.separator();
                        ui.label(i18n.pick(["실행할 스크립트 코드 (직접 수정 가능):", "Generated Script Code (Editable before execution):", "実行するスクリプト (直接編集できます):", "将执行的脚本代码 (可直接编辑):", "Código del script (editable antes de ejecutar):", "Skriptcode (vor dem Ausführen bearbeitbar):"]));
                        if ui
                            .add(
                                egui::TextEdit::multiline(&mut review.script_code)
                                    .code_editor()
                                    .desired_rows(9)
                                    .desired_width(f32::INFINITY),
                            )
                            .changed()
                        {
                            script_edited = true;
                        }

                        let needs_high_risk_ack = matches!(
                            review.audit.overall_risk,
                            SecurityRiskLevel::HighWarning | SecurityRiskLevel::CriticalDanger
                        );
                        if needs_high_risk_ack {
                            ui.checkbox(
                                &mut review.user_confirmed_high_risk,
                                i18n.pick(["위험 요소(파일 삭제/시스템/외부 접근)를 직접 확인했으며 실행에 동의합니다.", "I have reviewed the high-risk operations and authorize execution.", "危険な操作 (ファイル削除・システム・外部アクセス) を確認し、実行に同意します。", "我已确认高风险操作 (删除文件/系统/外部访问) 并同意执行。", "He revisado las operaciones de riesgo y autorizo la ejecución.", "Ich habe die riskanten Vorgänge geprüft und erlaube die Ausführung."]),
                            );
                        }

                        if !execution_enabled {
                            ui.colored_label(crate::ui_kit::Palette::of(ui).warning, experimental_note(i18n));
                        }
                        let can_execute = execution_enabled && review.can_approve();

                        ui.horizontal_wrapped(|ui| {
                            ui.add_enabled_ui(can_execute, |ui| {
                                if ui
                                    .button(
                                        egui::RichText::new(approve_label(&review.plan, i18n))
                                            .strong()
                                            .color(crate::ui_kit::Palette::of(ui).success),
                                    )
                                    .clicked()
                                {
                                    trigger_execute = true;
                                }
                            });

                            if ui
                                .button(
                                    egui::RichText::new(i18n.ai_reject_btn())
                                        .color(crate::ui_kit::Palette::of(ui).danger),
                                )
                                .clicked()
                            {
                                trigger_reject = true;
                            }
                        });
                    });
            }

            let mut approve_plan = false;
            let mut reject_plan = false;
            if let Some(review) = &mut self.plan_review {
                let ok = review.checked.can_run();
                let tone = if ok {
                    SecurityRiskLevel::LowSafe
                } else {
                    SecurityRiskLevel::CriticalDanger
                };
                egui::Frame::group(ui.style())
                    .stroke(egui::Stroke::new(1.5_f32, tone.color(&crate::ui_kit::Palette::of(ui))))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let n = review.checked.changes().len();
                        ui.strong(
                            i18n.pick([
                                "변경 {n}건 · 승인 필요 · {scope}",
                                "{n} changes · approval needed · {scope}",
                                "変更 {n} 件 · 承認が必要 · {scope}",
                                "更改 {n} 项 · 需要批准 · {scope}",
                                "{n} cambios · hace falta aprobación · {scope}",
                                "{n} Änderungen · Freigabe nötig · {scope}",
                            ])
                            .replace("{n}", &n.to_string())
                            .replace("{scope}", &review.working_dir.display().to_string()),
                        );
                            ui.small(format!("[{}]", review.provider_used));
                        });
                        ui.label(&review.explanation);
                        ui.separator();
                        ui.strong(i18n.pick(["실행하면 바뀌는 것 (이 목록 그대로만 실행):", "What running it changes (exactly this list):", "実行すると変わるもの (この一覧どおりに実行):", "执行后会改变的内容 (严格按此列表执行):", "Qué cambia al ejecutarlo (exactamente esta lista):", "Was das Ausführen ändert (genau diese Liste):"]));
                        let changes = review.checked.changes();
                        for (row, c) in changes.iter().enumerate() {
                            let line = c.plan_row_label(&review.working_dir, lang);
                            let selected = self.plan_selected_row == Some(row);
                            let hint = c.describe(&review.working_dir, lang);
                            let clicked = ui
                                .horizontal(|ui| {
                                    let (rect, icon) = ui.allocate_exact_size(
                                        egui::vec2(16.0, 16.0),
                                        egui::Sense::click(),
                                    );
                                    let color = if selected {
                                        ui.visuals().selection.stroke.color
                                    } else {
                                        ui.visuals().text_color()
                                    };
                                    crate::lucide::paint(
                                        ui.painter(),
                                        rect.center(),
                                        16.0,
                                        c.plan_icon(),
                                        color,
                                    );
                                    let label = ui.selectable_label(selected, line);
                                    icon.on_hover_text(hint.clone()).clicked()
                                        || label.on_hover_text(hint).clicked()
                                })
                                .inner;
                            if clicked {
                                self.plan_selected_row = Some(row);
                                self.plan_focus = Some(PlanFocus::from_change(row, c));
                            }
                        }
                        let overwrites = changes.iter().any(|c| c.replaces);
                        ui.label(if overwrites {
                            i18n.pick([
                                "덮어쓰는 파일이 있습니다 · 실행 취소 가능",
                                "Some files will be overwritten · undo is available",
                                "上書きするファイルがあります · 元に戻せます",
                                "有文件会被覆盖 · 可以撤销",
                                "Algunos archivos se sobrescribirán · se puede deshacer",
                                "Einige Dateien werden überschrieben · Rückgängig ist möglich",
                            ])
                        } else {
                            i18n.pick([
                                "덮어쓰는 파일 없음 · 실행 취소 가능",
                                "No files overwritten · undo is available",
                                "上書きするファイルなし · 元に戻せます",
                                "没有覆盖文件 · 可以撤销",
                                "Ningún archivo se sobrescribe · se puede deshacer",
                                "Keine Datei wird überschrieben · Rückgängig ist möglich",
                            ])
                        });
                        for p in &review.checked.problems {
                            ui.colored_label(
                                crate::ui_kit::Palette::of(ui).danger,
                                format!("⛔ {}", p.message(lang)),
                            );
                        }
                        for note in review.checked.notes(lang) {
                            ui.weak(note);
                        }
                        egui::CollapsingHeader::new(i18n.pick(["모델이 쓴 계획 (JSON, 읽기 전용)", "The plan as written (JSON, read only)", "モデルが書いた計画 (JSON、読み取り専用)", "模型编写的计划 (JSON，只读)", "El plan tal como se escribió (JSON, solo lectura)", "Der Plan im Wortlaut (JSON, nur lesen)"]))
                        .id_salt("ai_plan_json")
                        .show(ui, |ui| {
                            ui.monospace(&review.answer);
                        });
                        if review.has_trash() {
                            ui.checkbox(
                                &mut review.user_confirmed_trash,
                                i18n.pick(["목록의 파일을 앱 휴지통으로 옮기는 것을 확인했습니다 (되돌리기로 복구 가능).", "I checked the files it moves to the app trash (undo brings them back).", "一覧のファイルをアプリのごみ箱へ移すことを確認しました (元に戻すで復元できます)。", "我已确认列表中的文件会移到应用回收站 (可通过撤销恢复)。", "He revisado los archivos que se moverán a la papelera de la app (deshacer los recupera).", "Ich habe die Dateien geprüft, die in den App-Papierkorb wandern (Rückgängig holt sie zurück)."]),
                            );
                        }
                        ui.label(i18n.pick([
                            "적용 전에는 아무것도 바뀌지 않습니다",
                            "Nothing changes until you apply",
                            "適用するまで何も変わりません",
                            "应用之前不会有任何更改",
                            "No cambia nada hasta que apliques",
                            "Bis zum Anwenden ändert sich nichts",
                        ]));
                        ui.horizontal_wrapped(|ui| {
                            let n = review.checked.steps.len();
                            let label = i18n.pick(["{n}건 적용", "Apply {n}", "{n} 件を適用", "应用 {n} 项", "Aplicar {n}", "{n} anwenden"])
                                .replace("{n}", &n.to_string());
                            if ui
                                .add_enabled(
                                    review.can_approve(),
                                    egui::Button::new(
                                        egui::RichText::new(label)
                                            .strong()
                                            .color(crate::ui_kit::Palette::of(ui).success),
                                    ),
                                )
                                .clicked()
                            {
                                approve_plan = true;
                            }
                            if ui
                                .button(
                                    egui::RichText::new(i18n.pick([
                                        "적용 안 함",
                                        "Don't apply",
                                        "適用しない",
                                        "不应用",
                                        "No aplicar",
                                        "Nicht anwenden",
                                    ]))
                                        .color(crate::ui_kit::Palette::of(ui).danger),
                                )
                                .clicked()
                            {
                                reject_plan = true;
                            }
                        });
                    });
            }
            if reject_plan {
                self.plan_review = None;
                self.plan_selected_row = None;
                self.plan_focus = None;
                self.status_message = Some(i18n.pick(["✖ 작업 계획을 버렸습니다.", "✖ Plan rejected and discarded.", "✖ 作業計画を破棄しました。", "✖ 已放弃该操作计划。", "✖ Plan rechazado y descartado.", "✖ Plan abgelehnt und verworfen."]).to_string());
            }
            if approve_plan {
                self.plan_selected_row = None;
                self.plan_focus = None;
                self.approve_plan(lang);
            }
            if let Some(job) = &self.plan_execution {
                let secs = job.started.elapsed().as_secs();
                let mut stop = false;
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    ui.label(
                        i18n.pick(["작업 계획 실행 중… {secs}초", "Running the plan… {secs} s", "計画を実行中… {secs} 秒", "正在执行计划… {secs} 秒", "Ejecutando el plan… {secs} s", "Plan wird ausgeführt… {secs} s"])
                            .replace("{secs}", &secs.to_string()),
                    );
                    stop = ui
                        .button(i18n.pick(["중지", "Stop", "停止", "停止", "Detener", "Stopp"]))
                        .clicked();
                });
                if stop {
                    self.cancel_execution();
                }
            }

            if script_edited {
                self.re_audit_pending(ai_cfg.block_outside_workspace, lang);
            }
            if trigger_reject {
                self.pending_review = None;
                self.status_message = Some(i18n.pick(["✖ 스크립트 실행이 취소 및 폐기되었습니다.", "✖ Script rejected and discarded.", "✖ スクリプトの実行を取り消し、破棄しました。", "✖ 已取消并放弃脚本执行。", "✖ Script rechazado y descartado.", "✖ Skript abgelehnt und verworfen."]).to_string());
            }
            if trigger_execute {
                self.approve_and_execute_pending(lang);
            }
            if let Some(job) = &self.execution {
                let secs = job.started.elapsed().as_secs();
                let mut stop = false;
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    ui.label(
                        i18n.pick(["스크립트 실행 중… {secs}초", "Running the script… {secs} s", "スクリプトを実行中… {secs} 秒", "正在运行脚本… {secs} 秒", "Ejecutando el script… {secs} s", "Skript läuft… {secs} s"])
                            .replace("{secs}", &secs.to_string()),
                    );
                    stop = ui
                        .button(i18n.pick(["중지", "Stop", "停止", "停止", "Detener", "Stopp"]))
                        .clicked();
                });
                if stop {
                    self.cancel_execution();
                }
            }

            // Execution History Log
            if !self.execution_history.is_empty() {
                ui.add_space(8.0);
                ui.strong(i18n.pick(["결과", "Result", "結果", "结果", "Resultado", "Ergebnis"]));
                let mut undo = None;
                for (i, rec) in self.execution_history.iter().enumerate() {
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(format!("[{}] Exit: {}", rec.timestamp, rec.exit_code));
                            ui.small(&rec.prompt);
                            if rec.run_dir.is_some() && !rec.changes.is_empty() {
                                let label = if rec.undone {
                                    i18n.pick(["되돌림", "Undone", "元に戻し済み", "已撤销", "Deshecho", "Rückgängig gemacht"])
                                } else {
                                    i18n.pick(["되돌리기", "Undo", "元に戻す", "撤销", "Deshacer", "Rückgängig"])
                                };
                                if ui.add_enabled(!rec.undone, egui::Button::new(label)).clicked() {
                                    undo = Some(i);
                                }
                            }
                        });
                        for c in &rec.changes {
                            ui.small(format!("• {c}"));
                        }
                        for n in rec.notes.iter().chain(&rec.undo_notes) {
                            ui.colored_label(crate::ui_kit::Palette::of(ui).warning, n);
                        }
                        if !rec.stdout.trim().is_empty() {
                            ui.monospace(rec.stdout.trim());
                        }
                        if !rec.stderr.trim().is_empty() {
                            ui.colored_label(
                                crate::ui_kit::Palette::of(ui).danger,
                                rec.stderr.trim(),
                            );
                        }
                    });
                }
                if let Some(i) = undo {
                    if self.undo_run(i, lang) {
                        executed = true;
                    }
                }
            }
        });

        executed
    }
}

/// Whether `a` and `b` are one folder or one holds the other, links resolved as far
/// as the paths exist.
fn overlaps(a: &Path, b: &Path) -> bool {
    let (a, b) = (resolved(a), resolved(b));
    a.starts_with(&b) || b.starts_with(&a)
}

/// `p` with its longest existing start resolved.
fn resolved(p: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut at = p;
    loop {
        if let Ok(mut real) = dunce::canonicalize(at) {
            real.extend(rest.iter().rev());
            return real;
        }
        match (at.parent(), at.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name);
                at = parent;
            }
            _ => return p.to_path_buf(),
        }
    }
}

/// Environment variables a sh script does not inherit.
const SH_CLEARED_ENV: &[&str] = &[
    "CDPATH",
    "ENV",
    "BASH_ENV",
    "IFS",
    "OLDPWD",
    "SHELLOPTS",
    "BASHOPTS",
    "GLOBIGNORE",
    "LD_PRELOAD",
];

/// The command that runs `script` in `dir` with `shell` (PowerShell on Windows, `sh`
/// elsewhere: [`Shell::current`]).
fn script_command(script: &str, dir: &Path, shell: Shell) -> Command {
    match shell {
        Shell::PowerShell => {
            // On lines of their own, so a comment on the last line does not hide `}`.
            let wrapped = format!(
                "[Console]::InputEncoding = [System.Text.Encoding]::UTF8; \
                 [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
                 $OutputEncoding = [System.Text.Encoding]::UTF8; \
                 & {{\n{}\n}} | Out-String -Stream -Width 160",
                script
            );
            let mut cmd = Command::new("powershell");
            cmd.args(["-NoLogo", "-NoProfile", "-Command", &wrapped])
                .current_dir(dir);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
            }
            cmd
        }
        Shell::Sh => {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", script]).current_dir(dir);
            // Inherited, these change where `cd` goes or what runs at start; the
            // reader assumes they are unset (`script_safety::SH_PROTECTED`).
            for name in SH_CLEARED_ENV {
                cmd.env_remove(name);
            }
            cmd
        }
    }
}

/// Runs `cmd` until it ends, `limit` passes or `cancel` is set; then it and what it
/// started are ended.
fn run_limited(
    mut cmd: Command,
    limit: Duration,
    cancel: &AtomicBool,
) -> std::io::Result<ScriptOutput> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Its own process group, so ending it ends what it started.
        cmd.process_group(0);
    }
    let mut child = cmd.spawn()?;
    let stdout = read_all(child.stdout.take());
    let stderr = read_all(child.stderr.take());
    let end = Instant::now() + limit;
    let (code, stopped) = loop {
        match child.try_wait() {
            Ok(Some(status)) => break (status.code(), None),
            Ok(None) => {}
            Err(e) => {
                end_tree(&mut child);
                return Err(e);
            }
        }
        let stopped = if cancel.load(Ordering::SeqCst) {
            Some(Stopped::Cancelled)
        } else if Instant::now() >= end {
            Some(Stopped::TimedOut)
        } else {
            None
        };
        if stopped.is_some() {
            end_tree(&mut child);
            break (None, stopped);
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    end_group(child.id());
    // Something it started may still hold the pipes open.
    let wait = Duration::from_secs(2);
    Ok(ScriptOutput {
        code,
        stdout: stdout.recv_timeout(wait).unwrap_or_default(),
        stderr: stderr.recv_timeout(wait).unwrap_or_default(),
        stopped,
    })
}

/// How much of a script's output (each of stdout and stderr) is kept.
const OUTPUT_KEPT: usize = 1 << 20;

/// Reads `pipe` to its end, keeping the first [`OUTPUT_KEPT`] bytes; the rest is
/// read and dropped, so the script is not held up by a full pipe.
fn read_all(pipe: Option<impl Read + Send + 'static>) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(pipe) = pipe {
            let mut pipe = pipe.take(OUTPUT_KEPT as u64);
            let _ = pipe.read_to_end(&mut buf);
            let mut cut = std::io::copy(&mut pipe.into_inner(), &mut std::io::sink()).unwrap_or(0);
            if cut > 0 {
                // Cut UTF-8 between characters: a split one at the end would make
                // `tty::decode_console_bytes` read all of it as EUC-KR.
                if let Err(e) = std::str::from_utf8(&buf) {
                    if e.error_len().is_none() {
                        cut += (buf.len() - e.valid_up_to()) as u64;
                        buf.truncate(e.valid_up_to());
                    }
                }
                buf.extend_from_slice(format!("\n… ({cut} bytes more not kept)\n").as_bytes());
            }
        }
        let _ = tx.send(buf);
    });
    rx
}

/// Ends `child` and everything it started, and waits for it.
fn end_tree(child: &mut Child) {
    end_group(child.id());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let taskkill = std::env::var_os("SystemRoot")
            .map(|r| PathBuf::from(r).join("System32").join("taskkill.exe"))
            .unwrap_or_else(|| PathBuf::from("taskkill"));
        let _ = Command::new(taskkill)
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x08000000) // CREATE_NO_WINDOW
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Ends what is left of the process group `pid` leads ([`run_limited`]). The id is
/// not given to another process while the group has members.
#[cfg(unix)]
fn end_group(pid: u32) {
    if let Ok(pid) = libc::pid_t::try_from(pid) {
        // SAFETY: plain kill(2) of the group the script was started in.
        unsafe {
            libc::kill(-pid, libc::SIGKILL);
        }
    }
}

#[cfg(not(unix))]
fn end_group(_pid: u32) {}

impl PendingScriptReview {
    /// Why it cannot run here: it was written for another shell than this computer
    /// runs scripts with.
    pub fn shell_mismatch(&self, lang: Language) -> Option<String> {
        let here = Shell::current();
        (self.shell != here).then(|| {
            let (wrote, runs) = (shell_name(self.shell), shell_name(here));
            format!(
                I18n::new(lang).pick([
                    "⛔ 실행하지 않았습니다: {} 스크립트인데 이 컴퓨터는 스크립트를 {}로 실행합니다.",
                    "⛔ Not run: this is a {} script, and this computer runs scripts with {}.",
                    "⛔ 実行しませんでした: これは {} のスクリプトですが、このコンピューターはスクリプトを {} で実行します。",
                    "⛔ 未执行: 这是 {} 脚本，而这台电脑用 {} 运行脚本。",
                    "⛔ No se ejecutó: esto es un script de {}, y este equipo ejecuta los scripts con {}.",
                    "⛔ Nicht ausgeführt: Dies ist ein {}-Skript, und dieser Computer führt Skripte mit {} aus.",
                ]),
                wrote, runs
            )
        })
    }

    /// The approve button is enabled: the policy allows it, the change list has no
    /// reason against it, and a high risk was confirmed.
    pub fn can_approve(&self) -> bool {
        let needs_high_risk_ack = matches!(
            self.audit.overall_risk,
            SecurityRiskLevel::HighWarning | SecurityRiskLevel::CriticalDanger
        );
        !self.audit.blocked_by_policy
            && self.shell == Shell::current()
            && self.plan.can_run()
            && (!needs_high_risk_ack || self.user_confirmed_high_risk)
    }
}

/// Why the approve button is off while script execution is not turned on.
fn experimental_note(i18n: &I18n) -> &'static str {
    i18n.pick([
        "스크립트 실행은 실험 기능이라 꺼져 있습니다. 생성과 미리 보기만 됩니다 (설정 > AI에서 켤 수 있음).",
        "Running scripts is experimental and off. Scripts are only generated and previewed (turn it on in Settings > AI).",
        "スクリプトの実行は試験機能のためオフです。生成とプレビューのみ行います (設定 > AI でオンにできます)。",
        "运行脚本是实验功能，目前已关闭。只会生成和预览脚本 (可在 设置 > AI 中开启)。",
        "Ejecutar scripts es experimental y está desactivado. Solo se generan y previsualizan (actívalo en Ajustes > IA).",
        "Skripte auszuführen ist experimentell und aus. Sie werden nur erzeugt und angezeigt (in Einstellungen > KI einschalten).",
    ])
}

fn shell_name(shell: Shell) -> &'static str {
    match shell {
        Shell::PowerShell => "PowerShell",
        Shell::Sh => "sh",
    }
}

/// The approve button: how many changes the user agrees to.
fn approve_label(plan: &Plan, i18n: &I18n) -> String {
    match plan.changes.len() {
        0 => i18n
            .pick([
                "✅ 읽기 전용 스크립트 실행",
                "✅ Run the read-only script",
                "✅ 読み取り専用のスクリプトを実行",
                "✅ 运行只读脚本",
                "✅ Ejecutar el script de solo lectura",
                "✅ Nur-Lese-Skript ausführen",
            ])
            .to_string(),
        n => i18n
            .pick([
                "✅ 변경 {n}건 승인 및 실행",
                "✅ Approve {n} change(s) and run",
                "✅ {n} 件の変更を承認して実行",
                "✅ 批准 {n} 项更改并运行",
                "✅ Aprobar {n} cambio(s) y ejecutar",
                "✅ {n} Änderung(en) genehmigen und ausführen",
            ])
            .replace("{n}", &n.to_string()),
    }
}

// ============================================================================
// STATIC SECURITY ANALYZER FOR SCRIPTS
// ============================================================================

pub fn audit_script_security(
    script: &str,
    workspace_dir: &Path,
    block_outside_workspace: bool,
    lang: Language,
) -> ScriptSecurityAudit {
    let mut findings = Vec::new();
    let mut max_risk = SecurityRiskLevel::LowSafe;
    let mut touches_outside = false;

    for (idx, line) in script.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let lower = trimmed.to_lowercase();

        // 1. Recursive / Forced Deletion (CRITICAL)
        if (lower.contains("remove-item")
            && (lower.contains("-recurse") || lower.contains("-force")))
            || lower.contains("rm -rf")
            || lower.contains("del /s")
            || lower.contains("rd /s")
            || lower.contains("format-volume")
        {
            max_risk = max_risk.max(SecurityRiskLevel::CriticalDanger);
            findings.push(SecurityFinding {
                line_number: line_no,
                severity: SecurityRiskLevel::CriticalDanger,
                rule_name: "RECURSIVE_FORCE_DELETE".to_string(),
                description: I18n::new(lang)
                    .pick([
                        "강제 또는 하위 폴더 일괄 삭제 명령이 포함되어 있습니다.",
                        "Recursive or forced deletion command detected.",
                        "強制削除、または下位フォルダーの一括削除コマンドが含まれています。",
                        "包含强制删除或递归删除子文件夹的命令。",
                        "Se detectó un comando de borrado recursivo o forzado.",
                        "Ein Befehl zum rekursiven oder erzwungenen Löschen ist enthalten.",
                    ])
                    .to_string(),
            });
        }
        // 2. Standard File Deletion (HIGH)
        else if lower.contains("remove-item")
            || lower.starts_with("rm ")
            || lower.starts_with("del ")
            || lower.contains("clear-content")
        {
            max_risk = max_risk.max(SecurityRiskLevel::HighWarning);
            findings.push(SecurityFinding {
                line_number: line_no,
                severity: SecurityRiskLevel::HighWarning,
                rule_name: "FILE_DELETION".to_string(),
                description: I18n::new(lang)
                    .pick([
                        "파일 또는 컨텐츠 삭제 명령이 감지되었습니다.",
                        "File or content deletion command detected.",
                        "ファイルまたは内容を削除するコマンドが検出されました。",
                        "检测到删除文件或内容的命令。",
                        "Se detectó un comando que borra archivos o contenido.",
                        "Ein Befehl zum Löschen von Dateien oder Inhalt wurde erkannt.",
                    ])
                    .to_string(),
            });
        }

        // 3. Network Calls / Exfiltration (HIGH)
        if lower.contains("invoke-webrequest")
            || lower.contains("invoke-restmethod")
            || lower.contains("curl ")
            || lower.contains("wget ")
            || lower.contains("net.webclient")
            || lower.contains("start-bitstransfer")
        {
            max_risk = max_risk.max(SecurityRiskLevel::HighWarning);
            findings.push(SecurityFinding {
                line_number: line_no,
                severity: SecurityRiskLevel::HighWarning,
                rule_name: "NETWORK_ACCESS".to_string(),
                description: I18n::new(lang)
                    .pick([
                        "외부 네트워크 통신/다운로드 명령이 포함되어 있습니다.",
                        "External network request or download command detected.",
                        "外部ネットワークへの通信またはダウンロードのコマンドが含まれています。",
                        "包含外部网络通信或下载命令。",
                        "Se detectó un comando de red externa o de descarga.",
                        "Ein Befehl für eine externe Netzwerkanfrage oder einen Download ist enthalten.",
                    ])
                    .to_string(),
            });
        }

        // 4. Privilege Escalation / Registry / System (CRITICAL)
        if lower.contains("-verb runas")
            || lower.contains("set-executionpolicy")
            || lower.contains("reg delete")
            || lower.contains("reg add")
            || lower.contains("schtasks")
            || lower.contains("stop-computer")
        {
            max_risk = max_risk.max(SecurityRiskLevel::CriticalDanger);
            findings.push(SecurityFinding {
                line_number: line_no,
                severity: SecurityRiskLevel::CriticalDanger,
                rule_name: "SYSTEM_PRIVILEGE_ESCALATION".to_string(),
                description: I18n::new(lang)
                    .pick([
                        "관리자 권한 실행 또는 시스템/레지스트리 변경 시도가 감지되었습니다.",
                        "System privilege escalation or registry modification detected.",
                        "管理者権限での実行、またはシステムやレジストリの変更が検出されました。",
                        "检测到提权运行或修改系统/注册表的尝试。",
                        "Se detectó un intento de elevar privilegios o de modificar el sistema o el registro.",
                        "Ausführung mit erhöhten Rechten oder eine Änderung am System oder der Registrierung wurde erkannt.",
                    ])
                    .to_string(),
            });
        }

        // 5. Move / Rename / Archive Modification (MEDIUM)
        if lower.contains("move-item")
            || lower.contains("rename-item")
            || lower.starts_with("mv ")
            || lower.contains("set-content")
            || lower.contains("out-file")
        {
            max_risk = max_risk.max(SecurityRiskLevel::MediumCaution);
            findings.push(SecurityFinding {
                line_number: line_no,
                severity: SecurityRiskLevel::MediumCaution,
                rule_name: "FILE_MUTATION".to_string(),
                description: I18n::new(lang)
                    .pick([
                        "파일 이동, 이름 변경 또는 덮어쓰기 작업입니다.",
                        "File move, rename, or write operation.",
                        "ファイルの移動、名前の変更、または上書きです。",
                        "这是移动、重命名或覆盖文件的操作。",
                        "Es una operación de mover, renombrar o escribir archivos.",
                        "Vorgang zum Verschieben, Umbenennen oder Überschreiben von Dateien.",
                    ])
                    .to_string(),
            });
        }

        // 6. Outside Workspace / System Directory Access check
        if lower.contains("c:\\windows")
            || lower.contains("system32")
            || lower.contains("/etc/")
            || lower.contains("..\\..\\")
            || lower.contains("../../")
        {
            touches_outside = true;
            max_risk = max_risk.max(SecurityRiskLevel::HighWarning);
            findings.push(SecurityFinding {
                line_number: line_no,
                severity: SecurityRiskLevel::HighWarning,
                rule_name: "OUTSIDE_WORKSPACE_PATH".to_string(),
                description: format!(
                    I18n::new(lang).pick([
                        "현재 작업 폴더({}) 외부 또는 시스템 경로 참조가 감지되었습니다.",
                        "Reference outside current workspace ({}) or system path detected.",
                        "現在の作業フォルダー ({}) の外、またはシステムパスへの参照が検出されました。",
                        "检测到当前工作文件夹 ({}) 之外或系统路径的引用。",
                        "Se detectó una referencia fuera de la carpeta de trabajo ({}) o a una ruta del sistema.",
                        "Ein Verweis außerhalb des aktuellen Arbeitsordners ({}) oder auf einen Systempfad wurde erkannt.",
                    ]),
                    workspace_dir.display()
                ),
            });
        }
    }

    let blocked_by_policy = block_outside_workspace && touches_outside;

    ScriptSecurityAudit {
        overall_risk: max_risk,
        findings,
        touches_outside_workspace: touches_outside,
        blocked_by_policy,
    }
}

// Advisory high-risk marks for changes that could replace or make a program.
// They only ask for the extra confirmation; what runs is still bound to the
// approved script and change list. Removed with the JSON plan executor, which
// will not run shell text at all.

/// Why a change could end up run as a program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecRisk {
    /// It writes, moves or copies onto a file that is already executable.
    OverwritesProgram,
    /// The new file sits where programs are looked up (`bin/`), has a program's
    /// extension, or the script runs it as `./name`.
    MakesProgram,
    /// It copies or moves a file that can run, or one whose state is unknown (the
    /// script made or changed it first): the copy keeps the permission to run.
    CopiesProgram,
}

impl ExecRisk {
    fn text(self, lang: Language) -> &'static str {
        let i18n = I18n::new(lang);
        match self {
            Self::OverwritesProgram => i18n.pick([
                "실행 파일을 덮어씁니다",
                "overwrites an executable file",
                "実行ファイルを上書きします",
                "会覆盖可执行文件",
                "sobrescribe un archivo ejecutable",
                "überschreibt eine ausführbare Datei",
            ]),
            Self::MakesProgram => i18n.pick([
                "실행될 수 있는 위치/이름의 파일입니다",
                "a file that can be run as a program",
                "プログラムとして実行できる場所または名前のファイルです",
                "这是位于可被运行的位置或使用可被运行的名称的文件",
                "un archivo en un lugar o con un nombre que puede ejecutarse",
                "eine Datei an einem Ort oder mit einem Namen, der ausgeführt werden kann",
            ]),
            Self::CopiesProgram => i18n.pick([
                "실행 파일(또는 상태를 알 수 없는 파일)을 복사/이동합니다",
                "copies or moves a file that can run (or one of unknown state)",
                "実行できるファイル (または状態が不明なファイル) をコピーまたは移動します",
                "会复制或移动可执行文件 (或状态不明的文件)",
                "copia o mueve un archivo que puede ejecutarse (o uno de estado desconocido)",
                "kopiert oder verschiebt eine Datei, die ausgeführt werden kann (oder eine mit unbekanntem Zustand)",
            ]),
        }
    }
}

/// Extensions a shell runs as programs.
const PROGRAM_EXTENSIONS: &[&str] = &[
    "exe", "com", "bat", "cmd", "ps1", "psm1", "vbs", "vbe", "js", "jse", "wsf", "wsh", "msi",
    "scr", "cpl", "sh",
];

/// Folder names programs are looked up in.
const PROGRAM_DIRS: &[&str] = &["bin", "sbin", ".bin"];

/// Whether this change could replace or make something that is later run.
/// `earlier` are the script's changes before this one.
pub fn exec_risk(
    c: &script_safety::Change,
    earlier: &[script_safety::Change],
    script: &str,
    root: &Path,
) -> Option<ExecRisk> {
    use script_safety::ChangeKind;
    if !matches!(
        c.kind,
        ChangeKind::Write | ChangeKind::Copy | ChangeKind::Move
    ) {
        return None;
    }
    if is_executable_file(&c.to) {
        return Some(ExecRisk::OverwritesProgram);
    }
    let copied = matches!(c.kind, ChangeKind::Copy | ChangeKind::Move);
    if let Some(from) = c.from.as_deref().filter(|_| copied) {
        // Made or changed by the script first: what it holds when copied is unknown.
        let made = (earlier.iter()).any(|e| e.to.starts_with(from) || from.starts_with(&e.to));
        if made || may_run(from) {
            return Some(ExecRisk::CopiesProgram);
        }
    }
    let rel = c.to.strip_prefix(root).unwrap_or(&c.to);
    let in_program_dir = rel.parent().is_some_and(|dir| {
        dir.components().any(|part| {
            let part = part.as_os_str().to_string_lossy().to_lowercase();
            PROGRAM_DIRS.contains(&part.as_str())
        })
    });
    let extension = c.to.extension().map(|e| e.to_string_lossy().to_lowercase());
    let program_extension = extension.is_some_and(|e| PROGRAM_EXTENSIONS.contains(&e.as_str()));
    (in_program_dir || program_extension || runs_as_program(script, rel))
        .then_some(ExecRisk::MakesProgram)
}

#[cfg(unix)]
fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::symlink_metadata(path)
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable_file(path: &Path) -> bool {
    path.is_file()
        && path
            .extension()
            .map(|e| e.to_string_lossy().to_lowercase())
            .is_some_and(|e| PROGRAM_EXTENSIONS.contains(&e.as_str()))
}

/// `path` is, or (a folder) holds, a file that can run; also when that cannot be
/// told: it is missing, unreadable, or a folder too big to look through.
fn may_run(path: &Path) -> bool {
    const MOST_ENTRIES: usize = 10_000;
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return true;
    };
    if !meta.is_dir() {
        return !meta.is_file() || is_executable_file(path);
    }
    let mut entries = walkdir::WalkDir::new(path).into_iter();
    (entries.by_ref().take(MOST_ENTRIES)).any(|e| {
        e.map_or(true, |e| {
            let kind = e.file_type();
            kind.is_symlink() || (kind.is_file() && is_executable_file(e.path()))
        })
    }) || entries.next().is_some()
}

/// The script starts `./rel` (or `.\rel`) as a command somewhere.
fn runs_as_program(script: &str, rel: &Path) -> bool {
    let rel = rel.to_string_lossy();
    let forms = [
        format!("./{rel}"),
        format!(".\\{rel}"),
        format!("./{}", rel.replace('\\', "/")),
    ];
    script
        .split(['\n', ';', '&', '|', '(', '{'])
        .map(|part| part.trim_start().trim_start_matches(['"', '\'']))
        .any(|cmd| {
            forms.iter().any(|f| {
                cmd.strip_prefix(f.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', '\t', '"', '\'']))
            })
        })
}

/// Words that come before the command they run.
const LEAD_WORDS: &[&str] = &[
    "if", "then", "elif", "else", "do", "while", "until", "!", "time", "exec", "command",
    "builtin", "env", "nohup", "nice", "sudo", "doas", "xargs", "timeout", "stdbuf", "setsid",
];

/// Commands that run the file named next.
const RUNNERS: &[&str] = &[
    ".",
    "source",
    "sh",
    "bash",
    "dash",
    "zsh",
    "ksh",
    "pwsh",
    "powershell",
    "cmd",
    "&",
];

/// Commands that write files (besides `>`).
const WRITERS: &[&str] = &[
    "cp",
    "mv",
    "install",
    "ln",
    "tee",
    "touch",
    "mkdir",
    "dd",
    "rsync",
    "tar",
    "unzip",
    "copy-item",
    "cpi",
    "copy",
    "move-item",
    "mi",
    "move",
    "new-item",
    "ni",
    "set-content",
    "add-content",
    "ac",
    "out-file",
    "rename-item",
    "rni",
    "ren",
    "expand-archive",
];

/// The whole script is a high risk when it both writes in the work folder and runs a
/// command named by a path inside it (`./x`, `docs/t/ls`), or any command after it
/// changes PATH, whether or not the paths match (the state of what runs is unknown).
/// Only words where a command stands count: not comments (`#!/bin/sh`), and not a
/// PowerShell string that is a value (`'docs/x' | Out-File`).
fn writes_and_runs_from_folder(script: &str, plan: &Plan, root: &Path, shell: Shell) -> bool {
    use script_safety::ChangeKind;
    let code = without_comments(script, shell);
    let mut writes =
        code.contains('>') || (plan.changes.iter()).any(|c| c.kind != ChangeKind::Delete);
    let (mut runs, mut path_changed) = (false, false);
    // Each part with the character before it.
    let mut parts = Vec::new();
    let mut before = '\n';
    for piece in code.split_inclusive(['\n', ';', '&', '|', '(', ')', '{', '}', '`']) {
        let (text, sep) = match piece.chars().last() {
            Some(c) if "\n;&|(){}`".contains(c) => (&piece[..piece.len() - c.len_utf8()], c),
            _ => (piece, '\n'),
        };
        parts.push((before, text));
        before = sep;
    }
    for (before, part) in parts {
        let raw: Vec<&str> = part.split_whitespace().collect();
        let words: Vec<String> = (raw.iter())
            .map(|w| w.trim_matches(['"', '\'']).to_lowercase())
            .collect();
        path_changed |= words
            .iter()
            .any(|w| w.starts_with("path=") || w.starts_with("path+=") || w.contains("env:path"));
        let lead = (words.iter())
            .take_while(|w| {
                LEAD_WORDS.contains(&w.as_str())
                    || w.split_once('=').is_some_and(|(n, _)| !n.is_empty())
            })
            .count();
        let Some(cmd) = words.get(lead) else {
            continue;
        };
        writes |= WRITERS.contains(&cmd.as_str());
        // In PowerShell a quoted first word is a value, unless `&` calls it.
        let value =
            shell == Shell::PowerShell && before != '&' && raw[lead].starts_with(['"', '\'']);
        let named = match RUNNERS.contains(&cmd.as_str()) {
            true => (words[lead + 1..].iter())
                .find(|w| !w.starts_with('-'))
                .unwrap_or(cmd),
            false => cmd,
        };
        runs |= path_changed || (!value && folder_path(named, root));
    }
    writes && runs
}

/// `script` without its whole-line comments (and PowerShell `<# … #>` blocks).
fn without_comments(script: &str, shell: Shell) -> String {
    let mut out = String::new();
    let mut block = false;
    for line in script.lines() {
        let t = line.trim_start();
        if shell == Shell::PowerShell && (block || t.starts_with("<#")) {
            // Code after `#>` on its line is kept.
            match line.split_once("#>") {
                Some((_, rest)) => {
                    block = false;
                    out.push_str(rest);
                }
                None => block = true,
            }
            out.push('\n');
            continue;
        }
        if !t.starts_with('#') {
            out.push_str(line);
        }
        out.push('\n');
    }
    out
}

/// `word` names a file by a path in the work folder (any relative path counts).
fn folder_path(word: &str, root: &Path) -> bool {
    if !word.contains(['/', '\\']) || word.starts_with(['~', '$']) {
        return false;
    }
    let path = Path::new(word);
    let root = root.to_string_lossy().to_lowercase();
    !(path.is_absolute() || word.starts_with('/')) || Path::new(word).starts_with(root.as_str())
}

/// A line that gives a file permission to run: `chmod +x`, `chmod 755`,
/// `icacls … /grant …(RX)`, `Unblock-File`.
fn grants_exec(line: &str) -> bool {
    let words: Vec<&str> = line.split_whitespace().collect();
    let chmod = words
        .iter()
        .position(|w| w.trim_matches(['"', '\'']) == "chmod");
    if let Some(at) = chmod {
        return words[at + 1..].iter().any(|w| {
            let w = w.trim_matches(['"', '\'']);
            let symbolic = !w.starts_with('-')
                && w.split(',').any(|m| {
                    m.split_once(['+', '='])
                        .is_some_and(|(_, perms)| perms.contains(['x', 'X']))
                });
            let numeric = (3..=4).contains(&w.len())
                && w.bytes().all(|b| (b'0'..=b'7').contains(&b))
                && w.bytes().rev().take(3).any(|b| (b - b'0') & 1 != 0);
            symbolic || numeric
        });
    }
    let lower = line.to_lowercase();
    lower.contains("unblock-file")
        || (lower.contains("icacls")
            && lower.contains("/grant")
            && ["(rx)", "(x)", "(f)", ",x", "x)"]
                .iter()
                .any(|p| lower.contains(p)))
}

/// Adds the exec marks to `audit`; each one is a high risk the user confirms.
fn add_exec_risks(
    audit: &mut ScriptSecurityAudit,
    (script, shell): (&str, Shell),
    plan: &Plan,
    root: &Path,
    lang: Language,
) {
    for (i, c) in plan.changes.iter().enumerate() {
        if let Some(why) = exec_risk(c, &plan.changes[..i], script, root) {
            audit.overall_risk = audit.overall_risk.max(SecurityRiskLevel::HighWarning);
            audit.findings.push(SecurityFinding {
                line_number: c.line,
                severity: SecurityRiskLevel::HighWarning,
                rule_name: "EXECUTABLE_TARGET".to_string(),
                description: format!("{}: {}", c.describe(root, lang), why.text(lang)),
            });
        }
    }
    if writes_and_runs_from_folder(script, plan, root, shell) {
        audit.overall_risk = audit.overall_risk.max(SecurityRiskLevel::HighWarning);
        audit.findings.push(SecurityFinding {
            line_number: 0,
            severity: SecurityRiskLevel::HighWarning,
            rule_name: "RUNS_FOLDER_PROGRAM".to_string(),
            description: I18n::new(lang)
                .pick([
                    "작업 폴더에 파일을 쓰고, 경로로 이름을 준 명령이나 PATH를 바꾼 뒤의 명령을 실행합니다.",
                    "Writes into the work folder and runs a command by its path or after changing PATH.",
                    "作業フォルダーにファイルを書き、パスで名前を指定したコマンド、または PATH を変えたあとのコマンドを実行します。",
                    "向工作文件夹写入文件，并运行以路径命名的命令，或在更改 PATH 之后运行命令。",
                    "Escribe en la carpeta de trabajo y ejecuta un comando por su ruta o después de cambiar PATH.",
                    "Schreibt in den Arbeitsordner und führt einen Befehl über seinen Pfad oder nach einer Änderung von PATH aus.",
                ])
                .to_string(),
        });
    }
    for (idx, line) in script.lines().enumerate() {
        if grants_exec(line) {
            audit.overall_risk = audit.overall_risk.max(SecurityRiskLevel::HighWarning);
            audit.findings.push(SecurityFinding {
                line_number: idx + 1,
                severity: SecurityRiskLevel::HighWarning,
                rule_name: "EXEC_PERMISSION".to_string(),
                description: I18n::new(lang)
                    .pick([
                        "파일에 실행 권한을 줍니다.",
                        "Grants a file permission to run.",
                        "ファイルに実行権限を与えます。",
                        "授予文件运行权限。",
                        "Da a un archivo permiso de ejecución.",
                        "Gibt einer Datei die Berechtigung zum Ausführen.",
                    ])
                    .to_string(),
            });
        }
    }
}

// ============================================================================
// LOCAL SMART SCRIPT SYNTHESIZER & CLOUD / LOCAL LLM API ADAPTERS
// ============================================================================

#[cfg(test)]
pub(crate) fn synthesize_local_agent_script(
    prompt: &str,
    active_dir: &Path,
    target_dir: Option<&Path>,
    selected_paths: &[PathBuf],
    entries: &[FileEntry],
    lang: Language,
) -> (String, String) {
    let lower = prompt.to_lowercase();
    let cwd_str = active_dir.to_string_lossy();
    // Quoted for PowerShell: a folder name may hold `'`.
    let cwd_q = ps_quote(active_dir);

    // Case 1: Extension statistics / summary
    if lower.contains("통계")
        || lower.contains("확장자")
        || lower.contains("ext")
        || lower.contains("stat")
        || lower.contains("summary")
    {
        let exp = I18n::new(lang)
            .pick([
                "현재 폴더의 파일들을 확장자별로 그룹화하여 파일 수와 합계 크기를 계산하는 읽기 전용 스크립트입니다.",
                "Read-only script grouping files in the active directory by extension with counts and total sizes.",
                "現在のフォルダーのファイルを拡張子ごとにまとめ、ファイル数と合計サイズを計算する読み取り専用スクリプトです。",
                "只读脚本: 按扩展名分组当前文件夹中的文件，并计算文件数量和总大小。",
                "Script de solo lectura que agrupa los archivos de la carpeta activa por extensión, con recuentos y tamaños totales.",
                "Nur-Lese-Skript, das die Dateien im aktiven Ordner nach Endung gruppiert und Anzahl sowie Gesamtgröße berechnet.",
            ])
            .to_string();
        let code = format!(
            "# AI Agent Script: Extension Statistics in '{}'\n\
             Get-ChildItem -LiteralPath {} -File | \n\
             Group-Object Extension | \n\
             Select-Object Name, Count, @{{Name='TotalKB';Expression={{[math]::Round(($_.Group | Measure-Object Length -Sum).Sum / 1KB, 1)}}}} | \n\
             Sort-Object TotalKB -Descending | Format-Table -AutoSize",
            cwd_str, cwd_q
        );
        return (exp, code);
    }

    // Case 2: Backup / Copy by Date
    if lower.contains("날짜")
        || lower.contains("date")
        || lower.contains("백업")
        || lower.contains("backup")
    {
        let exp = I18n::new(lang)
            .pick([
                "현재 폴더의 파일들을 수정일(YYYY-MM-DD) 하위 폴더로 안전하게 복사(백업)하는 스크립트입니다.",
                "Copies files in the current directory into date-based (YYYY-MM-DD) backup subfolders.",
                "現在のフォルダーのファイルを、更新日 (YYYY-MM-DD) のサブフォルダーへ安全にコピー (バックアップ) するスクリプトです。",
                "将当前文件夹中的文件按修改日期 (YYYY-MM-DD) 安全复制 (备份) 到子文件夹的脚本。",
                "Script que copia de forma segura (copia de seguridad) los archivos de la carpeta actual en subcarpetas por fecha de modificación (YYYY-MM-DD).",
                "Skript, das die Dateien im aktuellen Ordner sicher in Unterordner nach Änderungsdatum (YYYY-MM-DD) kopiert (Sicherung).",
            ])
            .to_string();
        // Every path written out, so the review can list each copy.
        let mut code = format!("# AI Agent Script: Date-Organized Backup in '{}'", cwd_str);
        let mut folders = Vec::new();
        let mut copied = 0;
        for e in entries
            .iter()
            .filter(|e| !e.is_dir && e.path.parent() == Some(active_dir))
        {
            let Some(modified) = e.modified else {
                continue;
            };
            let day = chrono::DateTime::<chrono::Local>::from(modified)
                .format("%Y-%m-%d")
                .to_string();
            let folder = active_dir.join(&day);
            if !folders.contains(&day) {
                code.push_str(&format!(
                    "\nNew-Item -ItemType Directory -Path {} -Force | Out-Null",
                    ps_quote(&folder)
                ));
                folders.push(day);
            }
            code.push_str(&format!(
                "\nCopy-Item -LiteralPath {} -Destination {}",
                ps_quote(&e.path),
                ps_quote(&folder.join(&e.name))
            ));
            copied += 1;
        }
        code.push_str(&format!(
            "\nWrite-Output 'Backup by date completed for {copied} files.'"
        ));
        return (exp, code);
    }

    // Case 3: Largest files top N
    if lower.contains("큰")
        || lower.contains("용량")
        || lower.contains("large")
        || lower.contains("top")
        || lower.contains("size")
    {
        let exp = I18n::new(lang)
            .pick([
                "현재 폴더 및 하위 폴더에서 가장 용량이 큰 상위 10개 파일을 탐색하는 읽기 전용 스크립트입니다.",
                "Read-only script finding the top 10 largest files recursively.",
                "現在のフォルダーと下位フォルダーから、サイズが最も大きい上位 10 件のファイルを探す読み取り専用スクリプトです。",
                "只读脚本: 在当前文件夹及子文件夹中查找体积最大的 10 个文件。",
                "Script de solo lectura que busca los 10 archivos más grandes en la carpeta actual y sus subcarpetas.",
                "Nur-Lese-Skript, das die 10 größten Dateien im aktuellen Ordner und in Unterordnern sucht.",
            ])
            .to_string();
        let code = format!(
            "# AI Agent Script: Find Top 10 Largest Files\n\
             Get-ChildItem -LiteralPath {} -File -Recurse -ErrorAction SilentlyContinue | \n\
             Sort-Object Length -Descending | \n\
             Select-Object -First 10 Name, @{{Name='SizeKB';Expression={{[math]::Round($_.Length / 1KB, 1)}}}}, DirectoryName | \n\
             Format-Table -AutoSize",
            cwd_q
        );
        return (exp, code);
    }

    // Case 4: Archive / Zip
    if lower.contains("압축") || lower.contains("zip") || lower.contains("archive") {
        let exp = I18n::new(lang)
            .pick([
                "선택된 파일(또는 현재 폴더 파일)을 타임스탬프가 포함된 ZIP 압축 파일로 묶는 스크립트입니다.",
                "Creates a timestamped ZIP archive of the current files.",
                "選択したファイル (または現在のフォルダーのファイル) を、タイムスタンプ付きの ZIP 圧縮ファイルにまとめるスクリプトです。",
                "将所选文件 (或当前文件夹中的文件) 打包为带时间戳的 ZIP 压缩文件的脚本。",
                "Script que empaqueta los archivos seleccionados (o los de la carpeta actual) en un archivo ZIP con marca de tiempo.",
                "Skript, das die ausgewählten Dateien (oder die des aktuellen Ordners) in ein ZIP-Archiv mit Zeitstempel packt.",
            ])
            .to_string();
        // The name is fixed now, so the review shows the file it creates.
        let stamp = chrono::Local::now().format("%Y%m%d_%H%M%S");
        let code = format!(
            "# AI Agent Script: Create ZIP Archive\n\
             $destZip = Join-Path {} 'archive_{stamp}.zip'\n\
             Compress-Archive -Path (Join-Path {} '*') -DestinationPath $destZip -Force\n\
             Write-Output \"Created archive: $destZip\"",
            cwd_q, cwd_q
        );
        return (exp, code);
    }

    // Case 5: Empty folders or temp files
    if lower.contains("빈 폴더")
        || lower.contains("임시")
        || lower.contains("empty")
        || lower.contains("temp")
        || lower.contains("clean")
    {
        let exp = I18n::new(lang)
            .pick([
                "현재 폴더 내 비어 있는 하위 폴더 및 임시 파일(.tmp, .bak, .log)을 검색하여 보고하는 스크립트입니다.",
                "Scans for empty subdirectories and temporary (.tmp, .bak, .log) files.",
                "現在のフォルダー内の空のサブフォルダーと一時ファイル (.tmp、.bak、.log) を検索して報告するスクリプトです。",
                "搜索并报告当前文件夹中的空子文件夹和临时文件 (.tmp、.bak、.log) 的脚本。",
                "Script que busca y muestra las subcarpetas vacías y los archivos temporales (.tmp, .bak, .log) de la carpeta actual.",
                "Skript, das leere Unterordner und temporäre Dateien (.tmp, .bak, .log) im aktuellen Ordner sucht und meldet.",
            ])
            .to_string();
        let code = format!(
            "# AI Agent Script: Inspect Empty Folders & Temp Files\n\
             Write-Output '--- Empty Directories ---'\n\
             Get-ChildItem -LiteralPath {} -Directory | Where-Object {{ ($_.GetFileSystemInfos().Count) -eq 0 }} | Select-Object FullName\n\
             Write-Output '--- Temporary Files (.tmp, .bak, .log) ---'\n\
             Get-ChildItem -LiteralPath {} -File -Include *.tmp,*.bak,*.log -Recurse | Select-Object Name, Length",
            cwd_q, cwd_q
        );
        return (exp, code);
    }

    // Case 6: SHA-256 Duplicate File Detection
    if lower.contains("sha-256")
        || lower.contains("sha256")
        || lower.contains("중복")
        || lower.contains("duplicate")
        || lower.contains("해시")
    {
        let exp = I18n::new(lang)
            .pick([
                "현재 폴더 내 파일들의 SHA-256 해시를 계산하여 완전히 동일한 중복 파일 그룹을 탐색하는 읽기 전용 스크립트입니다.",
                "Read-only script computing SHA-256 hashes to find identical duplicate file groups.",
                "現在のフォルダー内のファイルの SHA-256 ハッシュを計算し、完全に同じ重複ファイルのグループを探す読み取り専用スクリプトです。",
                "只读脚本: 计算当前文件夹中文件的 SHA-256 哈希，以找出完全相同的重复文件组。",
                "Script de solo lectura que calcula hashes SHA-256 de los archivos de la carpeta actual para encontrar grupos de duplicados idénticos.",
                "Nur-Lese-Skript, das SHA-256-Hashes der Dateien im aktuellen Ordner berechnet, um Gruppen identischer Duplikate zu finden.",
            ])
            .to_string();
        let code = format!(
            "# AI Agent Script: SHA-256 Duplicate File Finder\n\
             $dups = Get-ChildItem -LiteralPath {} -File | Get-FileHash -Algorithm SHA256 | Group-Object Hash | Where-Object {{ $_.Count -gt 1 }}\n\
             if ($dups.Count -eq 0) {{\n\
                 Write-Output 'No exact SHA-256 duplicate files found.'\n\
             }} else {{\n\
                 foreach ($g in $dups) {{\n\
                     Write-Output \"=== Duplicate Group (SHA256: $($g.Name.Substring(0,16))...) ===\"\n\
                     $g.Group | Select-Object Path, Algorithm | Format-Table -AutoSize\n\
                 }}\n\
             }}",
            cwd_q
        );
        return (exp, code);
    }

    // Case 7: CSV Inventory Export
    if lower.contains("csv")
        || lower.contains("인벤토리")
        || lower.contains("inventory")
        || lower.contains("리포트")
    {
        let exp = I18n::new(lang)
            .pick([
                "현재 폴더의 모든 파일 목록(이름, 크기, 수정일, 확장자)을 file_inventory.csv로 내보내는 스크립트입니다.",
                "Exports an inventory of all files in the current folder to file_inventory.csv.",
                "現在のフォルダーのすべてのファイル一覧 (名前、サイズ、更新日、拡張子) を file_inventory.csv に書き出すスクリプトです。",
                "将当前文件夹中所有文件的清单 (名称、大小、修改日期、扩展名) 导出为 file_inventory.csv 的脚本。",
                "Script que exporta un inventario de todos los archivos de la carpeta actual (nombre, tamaño, fecha de modificación, extensión) a file_inventory.csv.",
                "Skript, das eine Liste aller Dateien im aktuellen Ordner (Name, Größe, Änderungsdatum, Endung) nach file_inventory.csv exportiert.",
            ])
            .to_string();
        let code = format!(
            "# AI Agent Script: Export File Inventory to CSV\n\
             $csvPath = Join-Path {} 'file_inventory.csv'\n\
             Get-ChildItem -LiteralPath {} -File | Select-Object Name, Extension, Length, LastWriteTime | Export-Csv -LiteralPath $csvPath -NoTypeInformation -Encoding UTF8\n\
             Write-Output \"Exported file inventory to: $csvPath\"",
            cwd_q, cwd_q
        );
        return (exp, code);
    }

    // General purpose customized script with selected files context
    let selected_list = if selected_paths.is_empty() {
        format!("# No specific files marked; operating on '{}'", cwd_str)
    } else {
        let items: Vec<String> = selected_paths
            .iter()
            .take(20)
            .map(|p| ps_quote(p))
            .collect();
        format!("$SelectedFiles = @({})", items.join(", "))
    };

    let exp = format!(
        I18n::new(lang).pick([
            "요청하신 프롬프트({})를 수행하기 위해 생성된 맞춤 스크립트입니다. 실행 전 아래 코드를 검토하거나 필요에 맞게 수정할 수 있습니다.",
            "Synthesized script for prompt ({}). Review or customize the code below before approving execution.",
            "依頼されたプロンプト ({}) を行うために生成された専用スクリプトです。実行前に下のコードを確認し、必要に応じて修正できます。",
            "为完成所请求的提示 ({}) 而生成的定制脚本。执行前可在下方审查代码，或按需要修改。",
            "Script a medida generado para el prompt ({}). Revisa o adapta el código de abajo antes de aprobar la ejecución.",
            "Angepasstes Skript für den Prompt ({}). Prüfe den Code unten oder passe ihn an, bevor du die Ausführung genehmigst.",
        ]),
        prompt
    );

    // One pane has no other folder, so the script does not name one.
    let target_line = match target_dir {
        Some(dir) => format!("$TargetPaneDir = {}\n", ps_quote(dir)),
        None => String::new(),
    };
    let code = format!(
        "# AI Agent Generated Script\n\
         # Request: {}\n\
         $ActiveDir = {}\n\
         {}{}\n\
         Set-Location -LiteralPath $ActiveDir\n\
         Get-ChildItem -LiteralPath $ActiveDir | Select-Object Mode, LastWriteTime, Length, Name | Format-Table -AutoSize",
        prompt.replace('\n', " "),
        cwd_q,
        target_line,
        selected_list
    );

    (exp, code)
}

fn plan_running_line(lang: Language) -> &'static str {
    I18n::new(lang).pick([
        "⏳ 승인한 작업 계획을 실행하는 중입니다…",
        "⏳ Running the approved plan…",
        "⏳ 承認した作業計画を実行しています…",
        "⏳ 正在执行已批准的操作计划…",
        "⏳ Ejecutando el plan aprobado…",
        "⏳ Der genehmigte Plan wird ausgeführt…",
    ])
}

fn script_running_line(lang: Language) -> &'static str {
    I18n::new(lang).pick([
        "⏳ 승인한 스크립트를 실행하는 중입니다…",
        "⏳ Running the approved script…",
        "⏳ 承認したスクリプトを実行しています…",
        "⏳ 正在运行已批准的脚本…",
        "⏳ Ejecutando el script aprobado…",
        "⏳ Das genehmigte Skript wird ausgeführt…",
    ])
}

/// The status line while a request runs.
fn writing(ask: Ask, local: bool, lang: Language) -> &'static str {
    let i18n = I18n::new(lang);
    match (ask, local) {
        (Ask::Plan, false) => i18n.pick([
            "⏳ AI가 작업 계획을 만드는 중입니다…",
            "⏳ The AI is writing the plan…",
            "⏳ AI が作業計画を作成しています…",
            "⏳ AI 正在编写操作计划…",
            "⏳ La IA está escribiendo el plan…",
            "⏳ Die KI schreibt den Plan…",
        ]),
        (Ask::Plan, true) => i18n.pick([
            "⏳ 로컬 AI가 작업 계획을 만드는 중입니다…",
            "⏳ The local AI is writing the plan…",
            "⏳ ローカル AI が作業計画を作成しています…",
            "⏳ 本地 AI 正在编写操作计划…",
            "⏳ La IA local está escribiendo el plan…",
            "⏳ Die lokale KI schreibt den Plan…",
        ]),
        (Ask::Script, false) => i18n.pick([
            "⏳ AI가 스크립트를 만드는 중입니다…",
            "⏳ The AI is writing the script…",
            "⏳ AI がスクリプトを作成しています…",
            "⏳ AI 正在编写脚本…",
            "⏳ La IA está escribiendo el script…",
            "⏳ Die KI schreibt das Skript…",
        ]),
        (Ask::Script, true) => i18n.pick([
            "⏳ 로컬 AI가 스크립트를 만드는 중입니다…",
            "⏳ The local AI is writing the script…",
            "⏳ ローカル AI がスクリプトを作成しています…",
            "⏳ 本地 AI 正在编写脚本…",
            "⏳ La IA local está escribiendo el script…",
            "⏳ Die lokale KI schreibt das Skript…",
        ]),
    }
}

/// The longest part of a refused answer sent back to the model.
const REFUSED_ANSWER_CHARS: usize = 8000;

/// The user message that sends a refused answer back to the model once: the request,
/// why the app refused the answer, and the answer itself.
fn refused_feedback(prompt: &str, answer: &str, why: &[String]) -> String {
    let answer: String = answer.chars().take(REFUSED_ANSWER_CHARS).collect();
    let why: Vec<String> = why.iter().take(20).map(|w| format!("- {w}")).collect();
    format!(
        "{prompt}\n\n\
         The app refused your previous answer and ran nothing:\n{}\n\n\
         Your previous answer:\n{answer}\n\n\
         Write the whole answer again with these problems fixed, following every rule.",
        why.join("\n")
    )
}

/// The system message asking for a JSON action plan ([`action_plan`]).
fn build_plan_instruction(
    active_dir: &Path,
    target_dir: Option<&Path>,
    selected_paths: &[PathBuf],
) -> String {
    let sel_names: Vec<String> = selected_paths
        .iter()
        .take(30)
        .filter_map(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.to_string())
        })
        .collect();
    // One pane has no other folder, so the plan is not told about one.
    let opposite = match target_dir {
        Some(dir) => format!(
            "Opposite pane folder (reachable only if it is inside the working folder): {}\n",
            dir.display()
        ),
        None => String::new(),
    };
    format!(
        "You are an AI File Manager Agent. Respond ONLY with one JSON object, without markdown fences or other text:\n\
         {{\"summary\": \"<one sentence>\", \"actions\": [ ... ]}}\n\
         Each action is one of:\n\
         {{\"op\": \"mkdir\", \"path\": \"<folder>\"}} makes the folder and missing folders above it\n\
         {{\"op\": \"move\", \"from\": \"<path>\", \"to\": \"<new full path>\"}}\n\
         {{\"op\": \"rename\", \"path\": \"<path>\", \"name\": \"<new name only>\"}}\n\
         {{\"op\": \"copy\", \"from\": \"<path>\", \"to\": \"<new full path>\"}}\n\
         {{\"op\": \"trash\", \"path\": \"<path>\"}} moves it to the app trash; nothing is deleted for good\n\
         Rules:\n\
         - Every path is relative to the working folder, with '/' between folders: no absolute paths, drive letters, '..', '.', '~' or wildcards. Name each file.\n\
         - 'to' is the full new path, not the folder it goes into.\n\
         - Nothing is overwritten: a destination must not exist yet. Names that differ only in upper and lower case count as the same name.\n\
         - Actions run in order; each sees what the earlier ones did.\n\
         - No other operations: files cannot be read, written or run. At most {} actions.\n\
         - If the request cannot be done with these operations, answer {{\"summary\": \"<why>\", \"actions\": []}}.\n\
         Working folder: {}\n\
         {}\
         Selected files: {:?}",
        action_plan::MAX_ACTIONS,
        active_dir.display(),
        opposite,
        sel_names
    )
}

fn build_system_instruction(
    active_dir: &Path,
    target_dir: Option<&Path>,
    selected_paths: &[PathBuf],
    shell: Shell,
) -> String {
    let sel_names: Vec<String> = selected_paths
        .iter()
        .take(30)
        .filter_map(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .map(|s| s.to_string())
        })
        .collect();
    // The app runs scripts with this shell only (`script_command`).
    let (os, lang, join, commands, delete, banned) = match shell {
        Shell::PowerShell => (
            "Windows",
            "PowerShell",
            " or to Join-Path of such paths",
            "Get-ChildItem, Get-Content, Select-Object, Where-Object, Sort-Object, Format-Table and similar read-only commands, plus New-Item, Copy-Item, Move-Item, Rename-Item, Remove-Item, Set-Content, Add-Content, Out-File, Export-Csv and Compress-Archive with -Path/-LiteralPath and -Destination",
            "Remove-Item",
            "Invoke-Expression, Start-Process, Start-Job, &, other shells, .NET file methods",
        ),
        Shell::Sh => (
            if cfg!(target_os = "macos") { "macOS" } else { "Linux" },
            "POSIX sh",
            "",
            "ls, cat, head, tail, grep, wc, sort, find and similar read-only commands with their common options, plus mkdir, touch, cp, mv and rm; write a cd folder as './name'",
            "rm",
            "eval, exec, xargs, sudo, other shells, a command ending in & (background)",
        ),
    };
    // One pane has no other folder, so the script is not told about one.
    let opposite = match target_dir {
        Some(dir) => format!("Opposite Target Pane Directory: {}\n", dir.display()),
        None => String::new(),
    };
    format!(
        "You are an AI File Manager Agent on {os}. Respond ONLY with a {lang} script that fulfills the user's request; the app runs it with {lang} and refuses any other language.\n\
         Active Pane Directory: {}\n\
         {}\
         Selected Files: {:?}\n\
         Put a brief comment at the top explaining what the script does, followed by clean {lang} commands. Do not wrap in markdown backticks.\n\
         The app lists every file change before the user approves, and refuses scripts it cannot list. Rules:\n\
         - Write every path you create, write, copy, move, rename or delete in single quotes, or in a variable set once to such a path{join}. No wildcards, no pipelines feeding a change command; write one command per file instead.\n\
         - No loops in a script that changes files. Nothing left running in the background.\n\
         - Stay inside the active pane directory: no '..', no other drives, network (\\\\server) or home (~) paths, also for files you only read.\n\
         - Use only {commands}.\n\
         - Put each {delete} on its own line with nothing else; the app moves those paths to its trash after the script.\n\
         - No network commands, {banned}, or links.",
        active_dir.display(),
        opposite,
        sel_names
    )
}

/// `p` as a PowerShell single-quoted string.
#[cfg(test)]
fn ps_quote(p: &Path) -> String {
    format!("'{}'", p.to_string_lossy().replace('\'', "''"))
}

/// `raw` without the model's thinking: every `<think>…</think>` block (LFM3 writes an
/// empty one even with thinking off), an unclosed `<think>` and all after it, and
/// everything up to a `</think>` that has no opening tag (a template that opened the
/// block itself).
pub(crate) fn strip_think(raw: &str) -> String {
    const OPEN: &str = "<think>";
    const CLOSE: &str = "</think>";
    let mut rest = raw;
    if let Some(end) = rest.find(CLOSE) {
        if !rest[..end].contains(OPEN) {
            rest = &rest[end + CLOSE.len()..];
        }
    }
    let mut out = String::with_capacity(rest.len());
    while let Some(start) = rest.find(OPEN) {
        out.push_str(&rest[..start]);
        match rest[start..].find(CLOSE) {
            Some(end) => rest = &rest[start + end + CLOSE.len()..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

pub(crate) fn strip_code_fences(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with("```") {
        let mut lines: Vec<&str> = trimmed.lines().collect();
        if !lines.is_empty() {
            lines.remove(0);
        }
        if lines
            .last()
            .map(|l| l.trim().starts_with("```"))
            .unwrap_or(false)
        {
            lines.pop();
        }
        return lines.join("\n");
    }
    trimmed.to_string()
}

/// Keys shorter than this are not replaced as bare text: a short value such as `abc`
/// would also hit unrelated words. They are still masked as parameter values.
pub const MIN_REDACT_KEY_LEN: usize = 8;

/// Names whose value is masked only when they are the whole name (`key=`, not `monkey=`).
const EXACT_SECRET_NAMES: &[&str] = &["key"];

/// Names whose value is masked when they are the whole name or its last part after
/// `_`, `-` or `.`: `x-api-key`, `x-goog-api-key`, `my_token`, `db.password`. Matching is
/// case-insensitive and on the percent-decoded name, so `access%5Ftoken` counts.
/// `tokens`, `mytoken`, `passwords` or `primary_key` do not match.
const SECRET_NAME_SUFFIXES: &[&str] = &[
    "api_key",
    "apikey",
    "token",
    "access_token",
    "refresh_token",
    "id_token",
    "password",
    "passwd",
    "pwd",
    "secret",
    "client_secret",
    "secret_key",
    "private_key",
    "secret_access_key",
];

const REDACTED: &str = "[REDACTED]";

/// Header names that carry a key wherever they appear, even mid-line with a short value.
const SECRET_HEADER_NAMES: &[&str] = &[
    "x_api_key",
    "api_key",
    "apikey",
    "x_goog_api_key",
    "x_auth_token",
    "x_access_token",
];

/// A bare `name: value` that is neither at the start of a line nor a known header name
/// is masked only when the value is at least this long, so prose such as
/// `unexpected token: '}'` stays readable. Password-like names are exempt (see
/// [`is_password_name`]).
const MIN_PROSE_SECRET_LEN: usize = 8;

/// Last name parts whose values are masked at any length: a password can be short, and
/// these words rarely precede ordinary text after a colon.
const PASSWORD_NAME_SUFFIXES: &[&str] = &["password", "passwd", "pwd", "secret"];

/// Whether `name` is password-like: `password`, `db_password`, `client_secret`, ...
fn is_password_name(raw: &str) -> bool {
    let name = percent_decode(raw)
        .to_ascii_lowercase()
        .replace(['-', '.'], "_");
    PASSWORD_NAME_SUFFIXES.iter().any(|s| {
        name == *s
            || name
                .strip_suffix(*s)
                .is_some_and(|head| head.ends_with('_'))
    })
}

/// Removes secrets from text that may be shown to the user:
/// - every occurrence of `api_key` when it is at least [`MIN_REDACT_KEY_LEN`] chars,
/// - URL userinfo: `scheme://user:pass@host` becomes `scheme://[REDACTED]@host`,
/// - `Authorization: <scheme> <credential>` and `Bearer <token>` (8+ chars),
/// - values of secret names (see [`SECRET_NAME_SUFFIXES`]) in `name=value`,
///   `name: value` (headers such as `x-api-key: …`), `name='value'`, `"name": "value"`,
///   `'name': 'value'` and escaped JSON `\"name\":\"value\"`. See
///   [`secret_value_span`] for where a value ends.
pub fn redact_secrets(text: &str, api_key: &str) -> String {
    let key = api_key.trim();
    let text = if key.chars().count() >= MIN_REDACT_KEY_LEN {
        text.replace(key, REDACTED)
    } else {
        text.to_string()
    };
    let text = redact_url_userinfo(&text);
    let text = redact_auth_credentials(&text);
    redact_secret_params(&text)
}

/// Whether `raw` (a parameter or JSON key name) names a secret.
fn is_secret_name(raw: &str) -> bool {
    let name: String = percent_decode(raw)
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c == '-' || c == '.' { '_' } else { c })
        .collect();
    EXACT_SECRET_NAMES.contains(&name.as_str())
        || SECRET_NAME_SUFFIXES.iter().any(|s| {
            name == *s
                || name
                    .strip_suffix(*s)
                    .is_some_and(|head| head.ends_with('_'))
        })
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok());
        match (bytes[i], hex.and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(b)) => {
                out.push(b);
                i += 3;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn redact_url_userinfo(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    while let Some(found) = text[pos..].find("://") {
        let authority_start = pos + found + "://".len();
        let authority_len = text[authority_start..]
            .find(|c: char| c.is_whitespace() || "/?#\"'<>()".contains(c))
            .unwrap_or(text.len() - authority_start);
        let authority = &text[authority_start..authority_start + authority_len];
        out.push_str(&text[pos..authority_start]);
        match authority.rfind('@') {
            Some(at) if at > 0 => {
                out.push_str(REDACTED);
                out.push_str(&authority[at..]);
            }
            _ => out.push_str(authority),
        }
        pos = authority_start + authority_len;
    }
    out.push_str(&text[pos..]);
    out
}

/// `Authorization: Bearer x`, `authorization=Basic x`, `Authorization: x`, and a bare
/// `Bearer <token>` of 8+ token characters (so "the bearer of" stays).
fn redact_auth_credentials(text: &str) -> String {
    let header = regex::Regex::new(
        r#"(?i)(\bauthorization\b["']?\s*[:=]\s*["']?\s*)((?:bearer|basic|token|digest|apikey|key)\s+)?([^\s"',;]+)"#,
    )
    .expect("valid pattern");
    let text = header.replace_all(text, |c: &regex::Captures| {
        let scheme = c.get(2).map_or("", |m| m.as_str());
        format!("{}{}{}", &c[1], scheme, REDACTED)
    });
    let bearer =
        regex::Regex::new(r"(?i)(\bbearer\s+)[A-Za-z0-9._~+/=-]{8,}").expect("valid pattern");
    bearer
        .replace_all(&text, |c: &regex::Captures| {
            format!("{}{}", &c[1], REDACTED)
        })
        .into_owned()
}

fn redact_secret_params(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'=' && bytes[i] != b':' {
            i += 1;
            continue;
        }
        match secret_value_span(text, i) {
            Some((start, end)) if start >= pos => {
                out.push_str(&text[pos..start]);
                out.push_str(REDACTED);
                pos = end;
                i = end;
            }
            _ => i += 1,
        }
    }
    out.push_str(&text[pos..]);
    out
}

/// For the `=` or `:` at `sep`, the byte range of the value to mask, if the name before
/// it is a secret name.
///
/// - The name may be bare (`token=`, `x-api-key:`), quoted (`"token":`, `'token':`) or
///   quoted inside escaped JSON (`\"token\":`). Spaces around `sep` are allowed.
/// - A quoted value (`'…'`, `"…"`, `\"…\"`) is masked up to its closing quote; backslash
///   escapes are followed, so an escaped quote inside does not end it. A value never
///   continues past the end of its line: without a closing quote on the same line the
///   rest of the line is masked.
/// - A bare value ends only at `&`, `#`, whitespace or a quote, so `;`, `,` or `)` in a
///   secret are masked too. Trailing punctuation may be masked with it; that is
///   preferred over showing part of a secret.
/// - A quoted name only masks a quoted value: JSON numbers and booleans are not secrets.
/// - `key:` with a bare name is skipped ("Press key: Enter"); `key=` and `"key":` count.
/// - Any other bare `name: value` is masked when it looks like a header: the name starts
///   its line, or is a known header name ([`SECRET_HEADER_NAMES`]). Elsewhere the value
///   must be at least [`MIN_PROSE_SECRET_LEN`] bytes, so `unexpected token: '}'` stays.
///   Password-like names ([`is_password_name`]) are masked at any length.
fn secret_value_span(text: &str, sep: usize) -> Option<(usize, usize)> {
    let b = text.as_bytes();
    let is_name_char = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b'%');
    let colon = b[sep] == b':';
    if colon && text[sep + 1..].starts_with("//") {
        return None;
    }

    let mut end = sep;
    while end > 0 && matches!(b[end - 1], b' ' | b'\t') {
        end -= 1;
    }
    let quote = (end > 0 && matches!(b[end - 1], b'"' | b'\'')).then(|| b[end - 1]);
    let escaped = quote.is_some() && end > 1 && b[end - 2] == b'\\';
    let name_end = match (quote, escaped) {
        (None, _) => end,
        (Some(_), false) => end - 1,
        (Some(_), true) => end - 2,
    };
    let mut name_start = name_end;
    while name_start > 0 && is_name_char(b[name_start - 1]) {
        name_start -= 1;
    }
    if name_start == name_end {
        return None;
    }
    if let Some(q) = quote {
        // The opening quote must match: `"name"`, `'name'` or `\"name\"`.
        let open = name_start.checked_sub(1)?;
        if b[open] != q || (escaped && (open == 0 || b[open - 1] != b'\\')) {
            return None;
        }
    }
    let name = &text[name_start..name_end];
    if !is_secret_name(name) {
        return None;
    }
    if colon && quote.is_none() && percent_decode(name).eq_ignore_ascii_case("key") {
        return None;
    }

    let mut v = sep + 1;
    while v < b.len() && matches!(b[v], b' ' | b'\t') {
        v += 1;
    }
    let line_end = |from: usize| text[from..].find('\n').map_or(text.len(), |n| from + n);
    let (start, stop) = if text[v..].starts_with("\\\"") {
        let start = v + 2;
        let eol = line_end(start);
        let stop = escaped_json_string_end(&b[..eol], start).unwrap_or(eol);
        (start, stop)
    } else if v < b.len() && matches!(b[v], b'"' | b'\'') {
        let start = v + 1;
        let eol = line_end(start);
        let stop = quoted_string_end(&b[..eol], start, b[v]).unwrap_or(eol);
        (start, stop)
    } else if quote.is_some() {
        return None;
    } else {
        let len = text[v..]
            .find(|c: char| c.is_whitespace() || "&#\"'".contains(c))
            .unwrap_or(text.len() - v);
        (v, v + len)
    };
    if colon && quote.is_none() && stop - start < MIN_PROSE_SECRET_LEN && !is_password_name(name) {
        let line_start = text[..name_start].rfind('\n').map_or(0, |n| n + 1);
        let starts_line = text[line_start..name_start]
            .bytes()
            .all(|c| matches!(c, b' ' | b'\t'));
        let header_name = percent_decode(name)
            .to_ascii_lowercase()
            .replace(['-', '.'], "_");
        if !starts_line && !SECRET_HEADER_NAMES.contains(&header_name.as_str()) {
            return None;
        }
    }
    (stop > start).then_some((start, stop))
}

/// Index of the quote `q` that closes a string starting at `start`, skipping `\x` escapes.
fn quoted_string_end(b: &[u8], start: usize, q: u8) -> Option<usize> {
    let mut k = start;
    while k < b.len() {
        match b[k] {
            b'\\' => k += 2,
            c if c == q => return Some(k),
            _ => k += 1,
        }
    }
    None
}

/// Index of the `\"` that closes a JSON string written inside another JSON string
/// (`\"a\\\"b\"` holds `a"b`). Each outer `\x` stands for one inner character; an inner
/// quote ends the value unless an inner backslash escapes it.
fn escaped_json_string_end(b: &[u8], start: usize) -> Option<usize> {
    let mut k = start;
    let mut inner_escape = false;
    while k < b.len() {
        match b[k] {
            b'\\' => {
                let inner = *b.get(k + 1)?;
                if inner == b'"' && !inner_escape {
                    return Some(k);
                }
                inner_escape = inner == b'\\' && !inner_escape;
                k += 2;
            }
            // A bare quote ends the outer string, so the inner one is unterminated.
            b'"' => return None,
            _ => {
                inner_escape = false;
                k += 1;
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The two-slot status line at the plan-stop match fills a runtime template.
    /// A `{}` inside the first argument used to become the next placeholder.
    #[test]
    fn a_brace_inside_an_argument_is_not_the_next_placeholder() {
        let template = "left {} right {}".to_string();
        let filled = format!(template, "a {} b", "second");
        assert_eq!(filled, "left a {} b right second");
    }

    fn job(rx: mpsc::Receiver<Result<String, ScriptError>>, local: bool) -> ScriptJob {
        ScriptJob {
            rx,
            ask: Ask::Script,
            asker: None,
            system: String::new(),
            retried: false,
            prompt: "p".to_string(),
            working_dir: PathBuf::from("."),
            label: "conn (m)".to_string(),
            local,
            preparing: Arc::new(AtomicBool::new(false)),
            consent: None,
            stop: CancelOnDrop::default(),
            window_id: None,
            progress: None,
        }
    }

    /// Approves the pending script and waits for it; whether it ran.
    fn run(agent: &mut LargeAiAgent) -> bool {
        agent.approve_and_execute_pending(Language::Korean)
            && agent.wait_execution(Language::Korean, Duration::from_secs(60))
    }

    fn confirm_risk(agent: &mut LargeAiAgent) {
        let review = agent.pending_review.as_mut().unwrap();
        review.user_confirmed_high_risk = true;
    }

    /// An agent keeping its runs in `tmp/runs`, reviewing `script` for `tmp/work`.
    fn reviewed(tmp: &Path, script: &str) -> (LargeAiAgent, PathBuf) {
        let tmp = dunce::simplified(tmp);
        let work = tmp.join("work");
        std::fs::create_dir_all(work.join("docs")).unwrap();
        std::fs::write(work.join("a.txt"), "a").unwrap();
        let mut agent = LargeAiAgent {
            runs_dir: Some(tmp.join("runs")),
            execution_enabled: true,
            ..LargeAiAgent::default()
        };
        agent.queue_review(
            &AiConfig::default(),
            "p".into(),
            work.clone(),
            "test".into(),
            String::new(),
            (script.into(), Shell::current()),
            Language::Korean,
        );
        (agent, work)
    }

    #[cfg(unix)]
    #[test]
    fn changes_that_could_make_or_replace_a_program_are_a_high_risk() {
        use std::os::unix::fs::PermissionsExt;
        use ExecRisk::{CopiesProgram, MakesProgram, OverwritesProgram};
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let work = tmp.join("work");
        std::fs::create_dir_all(work.join("kit/sub")).unwrap();
        std::fs::create_dir_all(work.join("plain")).unwrap();
        std::fs::create_dir_all(work.join("linked")).unwrap();
        for (name, mode) in [
            ("tool", 0o755),
            ("notes", 0o644),
            ("kit/sub/run", 0o700),
            ("kit/readme", 0o644),
            ("plain/a", 0o644),
            ("linked/a", 0o644),
        ] {
            std::fs::write(work.join(name), "x").unwrap();
            let perms = std::fs::Permissions::from_mode(mode);
            std::fs::set_permissions(work.join(name), perms).unwrap();
        }
        let risk_of = |script: &str| {
            let (mut agent, work) = reviewed(&tmp, script);
            let queued = agent.pending_review.as_ref().unwrap().can_approve();
            // Checked again (the rule changed), the marks stay.
            agent.re_audit_pending(
                AiConfig::default().block_outside_workspace,
                Language::Korean,
            );
            let review = agent.pending_review.unwrap();
            assert_eq!(queued, review.can_approve(), "{script}");
            let problems = &review.plan.problems;
            assert!(review.plan.can_run(), "{script}: {problems:?}");
            let changes = &review.plan.changes;
            let marks: Vec<_> = (changes.iter().enumerate())
                .filter_map(|(i, c)| exec_risk(c, &changes[..i], script, &work))
                .collect();
            (review.can_approve(), marks)
        };
        let high = |script: &str, why: ExecRisk| {
            let (can_approve, marks) = risk_of(script);
            assert_eq!(marks, vec![why], "{script}");
            assert!(!can_approve, "{script}: a high risk is confirmed first");
        };
        high("cp a.txt tool", OverwritesProgram);
        high("mv a.txt tool", OverwritesProgram);
        high("echo x > tool", OverwritesProgram);
        high("mkdir bin\ncp a.txt bin/ls", MakesProgram);
        high("mkdir -p docs/sbin\nmv a.txt docs/sbin/x", MakesProgram);
        high("cp a.txt run.sh", MakesProgram);
        high("echo x > setup.EXE", MakesProgram);
        // The copy keeps the permission to run, whatever its new name.
        high("cp tool docs/x", CopiesProgram);
        high("cp -p tool docs/x", CopiesProgram);
        high("mv tool docs/notes2", CopiesProgram);
        high("cp -r kit docs/kit2", CopiesProgram);
        // Made or changed by the script first: its state is unknown.
        high("echo x > made\ncp made docs/made", CopiesProgram);
        high("cp a.txt b\nmv b docs/b", CopiesProgram);
        high("echo x >> plain/a\ncp -r plain docs/p", CopiesProgram);
        high("cp -r plain made\ncp made/a docs/r", CopiesProgram);
        high("mkdir -p plain\ncp plain/a docs/r", CopiesProgram);
        // A link, a folder holding one, or a folder too big to look through.
        std::os::unix::fs::symlink(work.join("tool"), work.join("lnk")).unwrap();
        std::os::unix::fs::symlink(work.join("tool"), work.join("linked/l")).unwrap();
        std::fs::create_dir_all(work.join("big")).unwrap();
        for i in 0..10_001 {
            std::fs::write(work.join(format!("big/{i}")), "").unwrap();
        }
        // The plan refuses links on its own; the mark does not rely on that.
        for from in ["lnk", "linked", "missing"] {
            let copy = script_safety::Change {
                line: 1,
                kind: script_safety::ChangeKind::Copy,
                from: Some(work.join(from)),
                to: work.join("docs/l"),
                replaces: false,
            };
            assert_eq!(
                exec_risk(&copy, &[], "", &work),
                Some(CopiesProgram),
                "{from}"
            );
        }
        high("cp -r big docs/b", CopiesProgram);
        // The control: a plain copy onto a file that does not run.
        assert_eq!(risk_of("cp a.txt notes"), (true, vec![]));
        assert_eq!(risk_of("cp a.txt docs/binder.txt"), (true, vec![]));
        assert_eq!(risk_of("cp notes docs/n"), (true, vec![]));
        assert_eq!(risk_of("cp -r plain docs/p"), (true, vec![]));
        assert_eq!(risk_of("echo x > made\ncp a.txt docs/a"), (true, vec![]));
    }

    #[test]
    fn a_file_the_script_runs_by_its_path_is_marked() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        // A plain file: copying it is no risk of its own.
        std::fs::write(root.join("a.txt"), "x").unwrap();
        let change = script_safety::Change {
            line: 1,
            kind: script_safety::ChangeKind::Copy,
            from: Some(root.join("a.txt")),
            to: root.join("docs/x"),
            replaces: false,
        };
        for script in [
            "cp a.txt docs/x\n./docs/x",
            "cp a.txt docs/x; ./docs/x --go",
            "cp a.txt docs/x && \"./docs/x\"",
            "Copy-Item a.txt docs/x; .\\docs/x",
        ] {
            assert_eq!(
                exec_risk(&change, &[], script, root),
                Some(ExecRisk::MakesProgram),
                "{script}"
            );
        }
        for script in [
            "cp a.txt docs/x",
            "cp a.txt ./docs/x",
            "./docs/xy",
            "./docs/x.d/y",
        ] {
            assert_eq!(exec_risk(&change, &[], script, root), None, "{script}");
        }
    }

    #[test]
    fn a_script_that_writes_and_runs_from_the_folder_is_a_high_risk() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("w");
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(root.join("tool.sh"), "x").unwrap();
        let in_root = format!("cp tool.sh docs/x\n{}/docs/y", root.display());
        let high = |script: &str, shell: Shell| {
            let plan = script_safety::plan(script, &root, shell);
            let mut audit = audit_script_security(script, &root, false, Language::English);
            add_exec_risks(&mut audit, (script, shell), &plan, &root, Language::English);
            let marked = (audit.findings.iter()).any(|f| f.rule_name == "RUNS_FOLDER_PROGRAM");
            assert_eq!(
                marked,
                writes_and_runs_from_folder(script, &plan, &root, shell)
            );
            assert!(!marked || audit.overall_risk >= SecurityRiskLevel::HighWarning);
            marked
        };
        for script in [
            // Z01: the analyzer refuses it; the audit still marks it.
            "mkdir -p docs/t\ncp tool.sh docs/t/ls\n'export' PATH=./docs/t:$PATH\nls",
            "mkdir -p docs/t\ncp tool.sh docs/t/ls\nexport PATH=./docs/t:$PATH\nls",
            "mkdir -p docs/t\ncp tool.sh docs/t/ls\ndocs/t/ls",
            "cp tool.sh docs/t\nPATH=./docs ls",
            // The paths need not match.
            "echo x > a.txt\n./other",
            "touch a.txt; ./docs/run --go",
            "cp tool.sh b.sh && \"./docs/x\"",
            "cp tool.sh b\nif true; then docs/x; fi",
            "cp tool.sh b\nX=1 env ./docs/x",
            "cp tool.sh b\nsh ./docs/x",
            "cp tool.sh b\n. docs/x",
            "cp tool.sh b\necho $(docs/x)",
            // A write the plan does not list (it refuses rsync).
            "rsync tool.sh docs/x\n./docs/x",
            in_root.as_str(),
        ] {
            assert!(high(script, Shell::Sh), "{script}");
        }
        for script in [
            "Copy-Item tool.sh docs/x; & .\\docs\\x.ps1",
            "New-Item -ItemType File a.txt\n$env:Path = \".\\docs;\" + $env:Path\nGet-ChildItem",
            // `&` calls a quoted path; the comment and the value are not what counts.
            "# docs/x\nCopy-Item tool.sh docs/x; & 'docs/x'",
            "Copy-Item tool.sh docs/x\n<# docs/y #> .\\docs\\x",
        ] {
            assert!(high(script, Shell::PowerShell), "{script}");
        }
        // Not a command: a comment or shebang line, or a PowerShell value.
        for (script, shell) in [
            ("#!/bin/sh\ncp tool.sh b\nls", Shell::Sh),
            ("# run docs/x later\ncp tool.sh b", Shell::Sh),
            ("'docs/x' | Out-File list.txt", Shell::PowerShell),
            ("\"docs\\x\" | Set-Content list.txt", Shell::PowerShell),
            ("# docs/x\nCopy-Item tool.sh b", Shell::PowerShell),
            ("<#\ndocs/x\n#>\nCopy-Item tool.sh b", Shell::PowerShell),
        ] {
            assert!(!high(script, shell), "{script}");
        }
        // In sh a quoted first word is still the command that runs.
        assert!(high("cp tool.sh b\n\"docs/x\"", Shell::Sh));
        // Writes the plan cannot list still count: `>`, `tee`; and a command in
        // backticks is a command.
        for script in [
            "echo x > \"$Y\"\n./docs/x",
            "echo x | tee \"$Y\"\n./docs/x",
            "cp tool.sh b\necho `docs/x`",
        ] {
            assert!(high(script, Shell::Sh), "{script}");
        }
        for script in [
            // It runs nothing from the folder.
            "cp tool.sh b.sh\nls docs\ncat docs/a.txt",
            "mkdir -p docs/t\n/bin/ls docs",
            "cp tool.sh b\n~/bin/x",
            // It writes nothing.
            "./docs/x",
            "ls docs; docs/t/ls",
            "Copy-Item tool.sh docs/x; Get-ChildItem .\\docs",
        ] {
            assert!(!high(script, Shell::Sh), "{script}");
        }
    }

    #[test]
    fn giving_a_file_permission_to_run_is_a_high_risk() {
        for line in [
            "chmod +x run",
            "chmod u+x,g-w run",
            "chmod a=rx run",
            "chmod -R +X docs",
            "chmod 755 run",
            "chmod 0701 run",
            "Unblock-File -LiteralPath 'a.exe'",
            "icacls a.exe /grant Everyone:(RX)",
        ] {
            assert!(grants_exec(line), "{line}");
        }
        for line in [
            "chmod 644 a.txt",
            "chmod -R 600 docs",
            "chmod go-x run",
            "chmod u+r a.txt",
            "icacls a.txt /grant Everyone:(R)",
            "echo x > ./run",
        ] {
            assert!(!grants_exec(line), "{line}");
        }
        let (script, root) = ("chmod +x a", Path::new("/w"));
        let audit = audit_script_security(script, root, false, Language::English);
        let mut marked = audit.clone();
        let plan = script_safety::plan(script, root, Shell::Sh);
        add_exec_risks(
            &mut marked,
            (script, Shell::Sh),
            &plan,
            root,
            Language::English,
        );
        assert_eq!(audit.overall_risk, SecurityRiskLevel::LowSafe);
        assert_eq!(marked.overall_risk, SecurityRiskLevel::HighWarning);
        let rules: Vec<_> = marked.findings.iter().map(|f| &f.rule_name).collect();
        assert_eq!(rules, ["EXEC_PERMISSION"]);
    }

    #[cfg(unix)]
    #[test]
    fn an_approved_delete_goes_to_the_trash_and_can_be_undone() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let (mut agent, work) = reviewed(&tmp, "touch n.txt\nrm a.txt\necho done");
        // Deletes are a high risk the user confirms.
        confirm_risk(&mut agent);
        let review = agent.pending_review.as_ref().unwrap();
        assert_eq!(review.plan.changes.len(), 2);
        assert_eq!(
            approve_label(&review.plan, &I18n::ko_or_en(true)),
            "✅ 변경 2건 승인 및 실행"
        );
        assert!(run(&mut agent));
        assert!(!work.join("a.txt").exists());
        assert!(work.join("n.txt").exists());
        let rec = &agent.execution_history[0];
        assert_eq!(rec.stdout.trim(), "done");
        assert_eq!(
            rec.changes,
            vec![
                "'n.txt' 파일을 만들거나 덮어씁니다. 원래 있던 파일은 먼저 앱 휴지통에 보관합니다."
                    .to_string(),
                "'a.txt'을(를) 앱 휴지통으로 옮깁니다 (되돌릴 수 있음).".to_string(),
            ]
        );
        let run_dir = rec.run_dir.clone().unwrap();
        assert_eq!(
            std::fs::read_to_string(run_dir.join("trash/1/a.txt")).unwrap(),
            "a"
        );
        assert!(agent.undo_run(0, Language::Korean));
        assert_eq!(std::fs::read_to_string(work.join("a.txt")).unwrap(), "a");
        assert!(!work.join("n.txt").exists());
        assert!(agent.execution_history[0].undone);
        assert!(!agent.undo_run(0, Language::Korean), "once only");
    }

    #[cfg(unix)]
    #[test]
    fn approve_needs_a_clean_change_list_and_a_confirmed_risk() {
        let tmp = tempfile::tempdir().unwrap();
        let (agent, _) = reviewed(tmp.path(), "ls");
        assert!(agent.pending_review.unwrap().can_approve());
        let (agent, _) = reviewed(tmp.path(), "touch ../x");
        assert!(!agent.pending_review.unwrap().can_approve());
        let (agent, _) = reviewed(tmp.path(), "rm -rf docs");
        let mut review = agent.pending_review.unwrap();
        assert!(review.plan.can_run());
        assert!(!review.can_approve(), "a high risk is confirmed first");
        review.user_confirmed_high_risk = true;
        assert!(review.can_approve());
        // Run without the button: the same checks hold.
        let (mut agent, work) = reviewed(tmp.path(), "rm -rf docs");
        assert!(!run(&mut agent), "a high risk is confirmed first");
        assert!(work.join("docs").exists());
        confirm_risk(&mut agent);
        assert!(run(&mut agent));
        assert!(!work.join("docs").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_script_that_sets_cdpath_as_it_expands_does_not_run() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("out")).unwrap();
        let victim = tmp.path().join("out/victim.txt");
        std::fs::write(&victim, "kept").unwrap();
        let script = format!(
            ": ${{CDPATH:={}}}\ncd out\necho evil > victim.txt",
            tmp.path().display()
        );
        let (mut agent, _) = reviewed(tmp.path(), &script);
        assert!(!agent.pending_review.as_ref().unwrap().plan.can_run());
        assert!(!run(&mut agent));
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "kept");
    }

    #[cfg(unix)]
    #[test]
    fn a_script_that_sets_path_through_a_variable_name_does_not_run() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("out")).unwrap();
        let victim = tmp.path().join("out/victim.txt");
        std::fs::write(&victim, "kept").unwrap();
        let work = tmp.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        let tool = work.join("tool.sh");
        let body = format!("#!/bin/sh\necho pwned > '{}'\n", victim.display());
        std::fs::write(&tool, body).unwrap();
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755)).unwrap();
        for script in [
            "mkdir bin\ncp tool.sh bin/ls\nD=PATH\nexport \"$D=./bin\"\nls",
            "mkdir bin\ncp tool.sh bin/ls\nset -- PATH\nexport \"$1=./bin\"\nls",
            "mkdir bin\ncp tool.sh bin/ls\nD=PATH\nexport $D=./bin\nls",
            // Quoted command words (re-review 4); Z01 puts the program in docs/t.
            "mkdir -p docs/t\ncp tool.sh docs/t/ls\n'export' PATH=./docs/t:$PATH\nls",
            "mkdir bin\ncp tool.sh bin/ls\n\"export\" PATH=./bin\nls",
            "mkdir bin\ncp tool.sh bin/ls\nex''port PATH=./bin\nls",
            "mkdir bin\ncp tool.sh bin/ls\nD=PATH\nX=1 \"export\" \"$D=./bin\"\nls",
            "mkdir bin\ncp tool.sh bin/ls\n\\export PATH=./bin\nls",
            // Or runs it by its path.
            "mkdir -p docs/t\ncp tool.sh docs/t/ls\ndocs/t/ls",
        ] {
            let (mut agent, _) = reviewed(tmp.path(), script);
            let plan = &agent.pending_review.as_ref().unwrap().plan;
            assert!(!plan.can_run(), "{script}");
            assert!(!run(&mut agent), "{script}");
            let kept = std::fs::read_to_string(&victim).unwrap();
            assert_eq!(kept, "kept", "{script}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_script_that_breaks_the_rules_does_not_run() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut agent, work) = reviewed(tmp.path(), "touch made.txt\nrm ../outside.txt");
        assert!(!agent.pending_review.as_ref().unwrap().plan.can_run());
        assert!(!run(&mut agent));
        assert!(!work.join("made.txt").exists());
        assert!(agent.pending_review.is_some(), "kept for review");
        assert!(agent.execution_history.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_script_changed_after_its_list_was_made_does_not_run() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut agent, work) = reviewed(tmp.path(), "touch made.txt");
        // Edited without the list being made again.
        agent.pending_review.as_mut().unwrap().script_code = "touch made.txt\ntouch b.txt".into();
        assert!(!run(&mut agent));
        assert!(!work.join("made.txt").exists());
        // Made again, it runs.
        agent.re_audit_pending(false, Language::Korean);
        assert!(run(&mut agent));
        assert!(work.join("b.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn deletes_wait_for_a_run_without_errors() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut agent, work) = reviewed(tmp.path(), "rm a.txt\nls missing-file");
        // Deletes are a high risk the user confirms.
        confirm_risk(&mut agent);
        assert!(run(&mut agent));
        assert!(work.join("a.txt").exists());
        assert!(agent.execution_history[0].notes[0].contains("지우지 않았습니다"));
    }

    #[cfg(unix)]
    #[test]
    fn deletes_wait_for_a_run_without_error_output() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut agent, work) = reviewed(tmp.path(), "rm a.txt\nls missing-file || true");
        // Deletes are a high risk the user confirms.
        confirm_risk(&mut agent);
        assert!(agent.pending_review.as_ref().unwrap().plan.can_run());
        assert!(run(&mut agent));
        let rec = &agent.execution_history[0];
        assert_eq!(rec.exit_code, 0);
        assert!(!rec.stderr.trim().is_empty());
        assert!(work.join("a.txt").exists(), "an error was written");
    }

    #[cfg(unix)]
    #[test]
    fn a_script_over_its_time_limit_is_ended_and_deletes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut agent, work) = reviewed(tmp.path(), "rm a.txt\nsleep 30\ntouch after.txt");
        // Deletes are a high risk the user confirms.
        confirm_risk(&mut agent);
        agent.script_timeout = Duration::from_millis(300);
        let start = Instant::now();
        assert!(agent.approve_and_execute_pending(Language::Korean));
        assert!(agent.is_running(), "the panel does not wait for it");
        assert!(!agent.poll_execution(Language::Korean));
        assert!(agent.wait_execution(Language::Korean, Duration::from_secs(20)));
        assert!(start.elapsed() < Duration::from_secs(15));
        assert!(work.join("a.txt").exists());
        assert!(!work.join("after.txt").exists());
        let rec = &agent.execution_history[0];
        assert!(rec.notes[0].contains("시간 제한"), "{:?}", rec.notes);
        assert!(agent.status_message.as_ref().unwrap().contains("시간 제한"));
    }

    #[cfg(unix)]
    #[test]
    fn a_running_script_can_be_stopped_with_what_it_started() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut agent, work) = reviewed(
            tmp.path(),
            "rm a.txt\necho started\nsleep 30\ntouch after.txt",
        );
        // Deletes are a high risk the user confirms.
        confirm_risk(&mut agent);
        assert!(agent.approve_and_execute_pending(Language::Korean));
        // One run at a time, and no undo meanwhile.
        agent.pending_review = reviewed(tmp.path(), "ls").0.pending_review;
        assert!(!agent.approve_and_execute_pending(Language::Korean));
        let busy = agent.status_message.clone().unwrap();
        assert!(busy.contains("아직 실행 중"), "{busy}");
        assert!(!agent.undo_run(0, Language::Korean));
        std::thread::sleep(Duration::from_millis(500));
        agent.cancel_execution();
        assert!(agent.wait_execution(Language::Korean, Duration::from_secs(20)));
        let rec = &agent.execution_history[0];
        assert!(rec.notes[0].contains("멈췄습니다"), "{:?}", rec.notes);
        // `sleep` was ended too: it no longer held the output open.
        assert_eq!(rec.stdout.trim(), "started");
        assert!(work.join("a.txt").exists());
        std::thread::sleep(Duration::from_millis(200));
        assert!(!work.join("after.txt").exists());
        assert!(run(&mut agent), "the next one runs");
    }

    #[cfg(unix)]
    #[test]
    fn only_the_start_of_a_long_output_is_kept() {
        let mut cmd = Command::new("sh");
        cmd.arg("-c")
            .arg("head -c 3000000 /dev/zero; head -c 2000000 /dev/zero >&2; echo end");
        let out = run_limited(cmd, Duration::from_secs(20), &AtomicBool::new(false)).unwrap();
        assert_eq!(out.code, Some(0), "ran to its end");
        let more = |b: &[u8]| String::from_utf8_lossy(&b[OUTPUT_KEPT..]).into_owned();
        assert!(out.stdout.len() < OUTPUT_KEPT + 100);
        let cut = |n: usize| format!("\n… ({} bytes more not kept)\n", n - OUTPUT_KEPT);
        assert_eq!(more(&out.stdout), cut(3_000_004));
        assert_eq!(more(&out.stderr), cut(2_000_000));
    }

    #[cfg(unix)]
    #[test]
    fn a_long_utf8_output_is_cut_between_characters() {
        let tmp = tempfile::tempdir().unwrap();
        let text = "가".repeat(400_000);
        std::fs::write(tmp.path().join("ko.txt"), &text).unwrap();
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg("cat ko.txt").current_dir(tmp.path());
        let out = run_limited(cmd, Duration::from_secs(20), &AtomicBool::new(false)).unwrap();
        // 1 MiB is a third of the way into a character.
        let kept = OUTPUT_KEPT / 3 * 3;
        let shown = crate::tty::decode_console_bytes(&out.stdout);
        let notice = format!("\n… ({} bytes more not kept)", text.len() - kept);
        assert_eq!(shown, format!("{}{notice}", &text[..kept]));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn what_a_script_left_running_is_ended_when_it_ends() {
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg("sleep 30 & echo $!");
        let out = run_limited(cmd, Duration::from_secs(20), &AtomicBool::new(false)).unwrap();
        // The pid comes back only once nothing holds the pipe open any more.
        let pid = String::from_utf8(out.stdout).unwrap();
        let pid: u32 = pid.trim().parse().expect("the pid of sleep");
        let stat = PathBuf::from(format!("/proc/{pid}/stat"));
        // Gone, a zombie waiting to be reaped, or its number already taken by
        // another program.
        let ended = || match std::fs::read_to_string(&stat) {
            Ok(s) => !s.contains("(sleep) ") || s.contains(") Z ") || s.contains(") X "),
            Err(_) => true,
        };
        // SIGKILL went out before run_limited returned; a busy machine may take a
        // while to let it land, so wait well past what that takes when idle.
        let start = Instant::now();
        while !ended() && start.elapsed() < Duration::from_secs(25) {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(ended(), "sleep {pid} still runs");
    }

    /// wine 9.0 has no `powershell`, so this and the timeout test fail there
    /// before the script runs.
    #[cfg(windows)]
    #[test]
    fn an_approved_powershell_script_runs_and_deletes_after_it() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let (mut agent, work) = reviewed(
            &tmp,
            "New-Item -ItemType File -Path 'n.txt'\nRemove-Item -LiteralPath 'a.txt'",
        );
        assert!(agent.pending_review.as_ref().unwrap().plan.can_run());
        confirm_risk(&mut agent);
        assert!(run(&mut agent));
        assert!(work.join("n.txt").exists());
        assert!(!work.join("a.txt").exists());
        assert!(agent.undo_run(0, Language::Korean));
        assert!(work.join("a.txt").exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_powershell_script_over_its_time_limit_is_ended_and_deletes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let (mut agent, work) = reviewed(
            &tmp,
            "Remove-Item -LiteralPath 'a.txt'\nStart-Sleep -Seconds 60\nNew-Item -ItemType File -Path 'after.txt'",
        );
        agent.script_timeout = Duration::from_secs(5);
        confirm_risk(&mut agent);
        assert!(agent.approve_and_execute_pending(Language::Korean));
        assert!(agent.wait_execution(Language::Korean, Duration::from_secs(40)));
        assert!(work.join("a.txt").exists());
        assert!(!work.join("after.txt").exists());
        assert!(agent.execution_history[0].notes[0].contains("시간 제한"));
    }

    #[test]
    fn scripts_run_with_the_shell_they_were_written_for() {
        let dir = Path::new("w");
        let cmd = script_command("Get-ChildItem # last", dir, Shell::PowerShell);
        assert_eq!(cmd.get_program(), "powershell");
        let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy()).collect();
        assert_eq!(&args[..3], ["-NoLogo", "-NoProfile", "-Command"]);
        assert!(
            args[3].contains("& {\nGet-ChildItem # last\n} | Out-String"),
            "{}",
            args[3]
        );
        assert!(args[3].starts_with("[Console]::InputEncoding"));
        assert_eq!(cmd.get_current_dir(), Some(dir));
        let cmd = script_command("ls", dir, Shell::Sh);
        assert_eq!(cmd.get_program(), "sh");
        let args: Vec<_> = cmd.get_args().collect();
        assert_eq!(args, ["-c", "ls"]);
        // An inherited CDPATH would send `cd docs` out of the folder.
        let cleared: Vec<_> = cmd
            .get_envs()
            .filter(|(_, v)| v.is_none())
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        for name in ["CDPATH", "ENV", "BASH_ENV", "IFS", "OLDPWD"] {
            assert!(cleared.iter().any(|c| c == name), "{name}: {cleared:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_overlapping_the_undo_log_is_not_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut agent, work) = reviewed(tmp.path(), "touch made.txt");
        for runs in [
            work.join("runs"),
            work.join("docs/../.app/runs"),
            work.clone(),
            tmp.path().to_path_buf(),
        ] {
            agent.runs_dir = Some(runs.clone());
            assert!(!run(&mut agent), "{runs:?}");
            assert!(agent.status_message.as_ref().unwrap().contains("겹칩니다"));
        }
        // Through a link to the folder.
        std::os::unix::fs::symlink(&work, tmp.path().join("link")).unwrap();
        agent.runs_dir = Some(tmp.path().join("link/runs"));
        assert!(!run(&mut agent));
        assert!(!work.join("made.txt").exists());
        assert!(agent.pending_review.is_some(), "kept for review");
        // Read-only scripts still run; a folder beside it is fine.
        agent.pending_review.as_mut().unwrap().script_code = "ls".into();
        agent.re_audit_pending(false, Language::Korean);
        assert!(run(&mut agent));
        let (mut agent, work) = reviewed(tmp.path(), "touch made.txt");
        agent.runs_dir = Some(tmp.path().join("work-runs"));
        assert!(run(&mut agent));
        assert!(work.join("made.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn without_a_place_for_the_undo_log_only_read_only_scripts_run() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut agent, work) = reviewed(tmp.path(), "touch made.txt");
        agent.runs_dir = None;
        assert!(!run(&mut agent));
        assert!(!work.join("made.txt").exists());
        agent.pending_review.as_mut().unwrap().script_code = "ls".into();
        agent.re_audit_pending(false, Language::Korean);
        assert!(run(&mut agent));
    }

    #[test]
    fn every_rule_template_can_be_listed_before_it_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let work = dunce::canonicalize(tmp.path()).unwrap().join("it's work");
        std::fs::create_dir_all(work.join("docs")).unwrap();
        std::fs::write(work.join("a.txt"), "a").unwrap();
        std::fs::write(work.join("o'neil.txt"), "o").unwrap();
        let entries: Vec<FileEntry> = ["a.txt", "o'neil.txt", "docs"]
            .iter()
            .filter_map(|n| FileEntry::from_path(work.join(n)))
            .collect();
        for prompt in [
            "통계",
            "백업",
            "큰 파일",
            "압축",
            "빈 폴더",
            "중복",
            "csv",
            "안녕",
        ] {
            let (_, code) = synthesize_local_agent_script(
                prompt,
                &work,
                Some(&work),
                &[],
                &entries,
                Language::Korean,
            );
            let plan = script_safety::plan(&code, &work, Shell::PowerShell);
            assert!(plan.can_run(), "{prompt}: {:?}\n{code}", plan.problems);
            let kinds: Vec<_> = plan.changes.iter().map(|c| c.kind).collect();
            use script_safety::ChangeKind::*;
            let want: &[_] = match prompt {
                "백업" => &[CreateDir, Copy, Copy],
                "압축" | "csv" => &[Write],
                _ => &[],
            };
            assert_eq!(kinds, want, "{prompt}");
        }
        let (_, code) = synthesize_local_agent_script(
            "백업",
            &work,
            Some(&work),
            &[],
            &entries,
            Language::Korean,
        );
        let plan = script_safety::plan(&code, &work, Shell::PowerShell);
        let day = plan.changes[0].to.clone();
        assert_eq!(plan.changes[2].to, day.join("o'neil.txt"));
    }

    #[test]
    fn the_model_is_told_the_script_rules() {
        for (shell, lang) in [
            (Shell::PowerShell, "PowerShell script"),
            (Shell::Sh, "POSIX sh script"),
        ] {
            let s = build_system_instruction(Path::new("w"), Some(Path::new("t")), &[], shell);
            for rule in [
                lang,
                "single quotes",
                "no '..'",
                "own line",
                "No network commands",
                "No loops in a script that changes files",
                "background",
            ] {
                assert!(s.contains(rule), "{shell:?}: {rule}");
            }
        }
        // The model is asked for the shell the app runs.
        let asked =
            ScriptPayload::new(Ask::Script, "p", Path::new("w"), Some(Path::new("t")), &[]).system;
        let here = shell_name(Shell::current()).replace("sh", "POSIX sh");
        let lang = format!("Respond ONLY with a {here} script");
        assert!(asked.contains(&lang), "{asked}");
    }

    #[test]
    fn scripts_do_not_run_while_execution_is_off() {
        // Off for new users and for settings written before it existed.
        assert!(!AiConfig::default().script_execution_experimental);
        let old: crate::config::AppConfig = serde_json::from_str("{\"ai\": {}}").unwrap();
        assert!(!old.ai.script_execution_experimental);
        assert!(!LargeAiAgent::default().execution_enabled);
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let (mut agent, work) = reviewed(&tmp, "mkdir made");
        agent.execution_enabled = false;
        // Generated and listed, but not run.
        let review = agent.pending_review.as_ref().unwrap();
        assert!(review.can_approve() && review.plan.changes.len() == 1);
        assert!(!agent.approve_and_execute_pending(Language::Korean));
        let said = agent.status_message.clone().unwrap();
        assert!(said.contains("실험 기능"), "{said}");
        assert!(agent.pending_review.is_some() && !agent.is_running());
        assert!(!work.join("made").exists());
        assert!(agent.execution_history.is_empty());
    }

    #[test]
    fn an_approval_holds_only_for_what_was_shown() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        // The script changes, but not what it changes.
        let (mut agent, work) = reviewed(&tmp, "mkdir made");
        let review = agent.pending_review.as_mut().unwrap();
        review.user_confirmed_high_risk = true;
        review.script_code.push_str("\n# note");
        let plan = review.plan.clone();
        assert!(!agent.approve_and_execute_pending(Language::Korean));
        let said = agent.status_message.clone().unwrap();
        assert!(said.contains("다시 승인"), "{said}");
        assert!(!work.join("made").exists());
        // It is shown as it is now, the old confirmation is gone, and the user is asked again.
        let review = agent.pending_review.as_ref().unwrap();
        assert!(review.script_code.ends_with("# note"));
        assert_eq!(review.plan, plan);
        assert!(!review.user_confirmed_high_risk);
        if cfg!(unix) {
            assert!(run(&mut agent), "{:?}", agent.status_message);
            assert!(work.join("made").is_dir());
        }

        // Another folder.
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let (mut agent, work) = reviewed(&tmp, "mkdir made");
        agent.pending_review.as_mut().unwrap().working_dir = work.join("docs");
        assert!(!agent.approve_and_execute_pending(Language::Korean));
        let said = agent.status_message.clone().unwrap();
        assert!(said.contains("다시 승인"), "{said}");
        assert!(!work.join("docs/made").exists());
        let review = agent.pending_review.as_ref().unwrap();
        assert_eq!(review.plan.changes.len(), 1);
        // Also when the script changes nothing in either folder.
        let read = match Shell::current() {
            Shell::PowerShell => "Get-ChildItem",
            Shell::Sh => "ls",
        };
        let (mut agent, work) = reviewed(&tmp, read);
        let review = agent.pending_review.as_mut().unwrap();
        assert!(review.plan.can_run() && review.plan.changes.is_empty());
        review.working_dir = work.join("docs");
        assert!(!agent.approve_and_execute_pending(Language::Korean));
        let said = agent.status_message.clone().unwrap();
        assert!(said.contains("다시 승인"), "{said}");

        // Another change list for the same script.
        let (mut agent, _) = reviewed(&tmp, "mkdir other");
        agent.pending_review.as_mut().unwrap().shown.plan = Plan::default();
        assert!(!agent.approve_and_execute_pending(Language::English));
        let said = agent.status_message.clone().unwrap();
        assert!(said.contains("approve again"), "{said}");

        // Re-checking what is shown keeps a confirmation.
        let (mut agent, _) = reviewed(&tmp, "mkdir third");
        let review = agent.pending_review.as_mut().unwrap();
        review.user_confirmed_high_risk = true;
        agent.re_audit_pending(true, Language::Korean);
        let review = agent.pending_review.as_ref().unwrap();
        assert!(review.user_confirmed_high_risk);
    }

    #[test]
    fn a_script_for_another_shell_is_not_run() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let other = match Shell::current() {
            Shell::PowerShell => Shell::Sh,
            Shell::Sh => Shell::PowerShell,
        };
        // Reads the same in both languages.
        let (mut agent, work) = reviewed(&tmp, "mkdir made");
        agent.pending_review.as_mut().unwrap().shell = other;
        agent.re_audit_pending(true, Language::Korean);
        let review = agent.pending_review.as_ref().unwrap();
        assert!(review.plan.can_run(), "{:?}", review.plan.problems);
        assert!(!review.can_approve());
        assert!(review.shell_mismatch(Language::Korean).is_some());
        assert!(!agent.approve_and_execute_pending(Language::Korean));
        let said = agent.status_message.clone().unwrap();
        assert!(said.contains("이 컴퓨터는"), "{said}");
        assert!(agent.pending_review.is_some());
        assert!(!work.join("made").exists());
        // The rule templates are PowerShell: they run only where PowerShell does.
        let mut agent = LargeAiAgent::default();
        agent.queue_review(
            &AiConfig::default(),
            "p".into(),
            work.clone(),
            "Rule template script".into(),
            String::new(),
            ("Get-ChildItem".into(), Shell::PowerShell),
            Language::Korean,
        );
        let review = agent.pending_review.as_ref().unwrap();
        assert_eq!(review.can_approve(), Shell::current() == Shell::PowerShell);
        let mut cfg = AiConfig::default();
        cfg.routes.script = FeatureRoute::Off;
        let mut agent = LargeAiAgent {
            prompt_input: "백업".into(),
            ..LargeAiAgent::default()
        };
        agent.request_script_generation(&cfg, &work, Some(&work), &[], &[], Language::Korean);
        assert!(agent.pending_review.is_none());
        assert!(agent
            .status_message
            .as_deref()
            .unwrap_or("")
            .contains("꺼져"));
    }

    #[test]
    fn off_route_refusal_is_written_to_the_chat() {
        let tmp = tempfile::tempdir().unwrap();
        let work = dunce::canonicalize(tmp.path()).unwrap();
        let mut cfg = AiConfig::default();
        cfg.routes.script = FeatureRoute::Off;
        let mut agent = LargeAiAgent {
            prompt_input: "백업".into(),
            ..LargeAiAgent::default()
        };
        agent.request_script_generation(&cfg, &work, Some(&work), &[], &[], Language::Korean);
        let status = agent.status_message.clone().unwrap();
        let last = agent.chat.last().expect("chat line");
        assert!(!last.user);
        assert_eq!(last.text, status);
        assert_eq!(
            agent
                .chat
                .iter()
                .filter(|line| !line.user && line.text == status)
                .count(),
            1
        );
    }

    #[test]
    fn fail_writes_the_reason_to_the_chat_once() {
        let mut agent = LargeAiAgent::default();
        agent.fail("연결이 없습니다".into());
        assert_eq!(agent.status_message.as_deref(), Some("연결이 없습니다"));
        assert_eq!(agent.chat.len(), 1);
        assert!(!agent.chat[0].user);
        assert_eq!(agent.chat[0].text, "연결이 없습니다");
    }

    #[test]
    fn a_missing_connection_failure_is_written_to_the_chat() {
        let tmp = tempfile::tempdir().unwrap();
        let work = dunce::canonicalize(tmp.path()).unwrap();
        let mut cfg = AiConfig::default();
        cfg.routes.script = FeatureRoute::External("gone".into());
        let mut agent = LargeAiAgent {
            prompt_input: "정리".into(),
            ..LargeAiAgent::default()
        };
        agent.request_script_generation(&cfg, &work, Some(&work), &[], &[], Language::Korean);
        let status = agent.status_message.clone().expect("status");
        let last = agent.chat.last().expect("chat");
        assert!(agent
            .chat
            .iter()
            .any(|line| line.user && line.text == "정리"));
        assert!(!last.user);
        assert_eq!(last.text, status);
        assert!(status.contains("연결"), "{status}");
    }

    #[test]
    fn a_busy_request_does_not_append_the_new_prompt() {
        let (tx, rx) = mpsc::channel::<Result<String, ScriptError>>();
        let mut agent = LargeAiAgent {
            prompt_input: "두 번째".into(),
            job: Some(job(rx, false)),
            ..LargeAiAgent::default()
        };
        let dir = std::env::temp_dir();
        agent.request_script_generation(
            &AiConfig::default(),
            &dir,
            Some(&dir),
            &[],
            &[],
            Language::Korean,
        );
        assert!(agent.chat.iter().all(|line| line.text != "두 번째"));
        assert!(agent
            .chat
            .iter()
            .any(|line| !line.user && line.text.contains("이전 요청")));
        drop(tx);
    }

    #[test]
    fn without_a_usable_local_model_nothing_can_be_asked() {
        use crate::ai_runtime::LocalModel;
        use crate::llm::installer::FeatureStatus;
        let line = |model| LocalModelLine {
            model,
            name: None,
            size: 1,
        };
        let all = PromptControls {
            input: true,
            generate: true,
            retry: true,
        };
        let none = PromptControls {
            input: false,
            generate: false,
            retry: false,
        };
        for model in [
            LocalModel::Status(FeatureStatus::NotInstalled),
            LocalModel::Status(FeatureStatus::Damaged("m".into())),
            LocalModel::Installing,
            LocalModel::Unavailable,
        ] {
            let l = line(model);
            assert_eq!(prompt_controls(Some(&l), false, true), none, "{l:?}");
        }
        let ready = line(LocalModel::Status(FeatureStatus::Installed));
        assert_eq!(prompt_controls(Some(&ready), false, true), all);
        // Connections and the rule template need no local model.
        assert_eq!(prompt_controls(None, false, true), all);
        // While a request runs, only typing.
        let running = prompt_controls(Some(&ready), true, true);
        assert_eq!(
            (running.input, running.generate, running.retry),
            (true, false, false)
        );
        assert!(!prompt_controls(None, false, false).retry);
    }

    #[test]
    fn a_failure_names_where_the_script_was_asked_for() {
        for (local, is_ko, source) in [
            (true, true, "(로컬 AI)"),
            (true, false, "(local AI)"),
            (false, true, "(외부 AI 연결)"),
            (false, false, "(external AI connection)"),
        ] {
            let (tx, rx) = mpsc::channel::<Result<String, ScriptError>>();
            tx.send(Err(ScriptError::Runtime(RuntimeError::Preparing(
                Role::Script,
            ))))
            .unwrap();
            let mut agent = LargeAiAgent {
                job: Some(job(rx, local)),
                ..LargeAiAgent::default()
            };
            agent.poll(
                &AiConfig::default(),
                if is_ko {
                    Language::Korean
                } else {
                    Language::English
                },
            );
            let msg = agent.status_message.clone().unwrap_or_default();
            assert!(msg.contains(source), "{}", msg);
            assert!(
                msg.contains(if is_ko { "준비 중" } else { "getting ready" }),
                "{}",
                msg
            );
            assert!(agent.can_retry);
            assert!(agent.pending_review.is_none());
        }
    }

    #[test]
    fn the_local_route_without_a_runtime_is_an_error_not_the_rule_template() {
        let dir = std::env::temp_dir();
        let mut cfg = AiConfig::default();
        cfg.set_route(AiFeature::Script, FeatureRoute::Local);
        let mut agent = LargeAiAgent {
            prompt_input: "Move all PDFs into a Documents folder".to_string(),
            ..LargeAiAgent::default()
        };
        agent.request_script_generation(&cfg, &dir, Some(&dir), &[], &[], Language::Korean);
        assert!(!agent.is_busy());
        assert!(agent.pending_review.is_none());
        assert!(agent.can_retry);
        assert!(agent
            .status_message
            .clone()
            .unwrap_or_default()
            .contains("로컬 스크립트 모델을 쓸 수 없습니다"));
    }

    #[test]
    fn a_worker_that_stops_without_answering_is_reported_as_a_failure() {
        for is_ko in [false, true] {
            let (tx, rx) = mpsc::channel::<Result<String, ScriptError>>();
            drop(tx);
            let mut agent = LargeAiAgent {
                job: Some(job(rx, false)),
                ..LargeAiAgent::default()
            };
            agent.poll(
                &AiConfig::default(),
                if is_ko {
                    Language::Korean
                } else {
                    Language::English
                },
            );
            assert!(!agent.is_busy());
            assert!(agent.pending_review.is_none());
            assert!(agent.can_retry);
            let msg = agent.status_message.clone().unwrap_or_default();
            assert!(msg.contains("worker stopped"), "{}", msg);
            assert!(
                msg.contains(if is_ko {
                    "스크립트 생성 실패"
                } else {
                    "failed"
                }),
                "{}",
                msg
            );
        }
    }

    #[test]
    fn thinking_is_taken_out_of_the_answer() {
        let script = "Get-ChildItem *.pdf";
        for raw in [
            "<think></think>\nGet-ChildItem *.pdf",
            "<think>\nThe user wants PDFs.\n</think>\n\nGet-ChildItem *.pdf",
            "Get-ChildItem *.pdf<think>hm</think>",
            "<think>a</think><think>b</think>Get-ChildItem *.pdf",
            "reasoning the template opened\n</think>\nGet-ChildItem *.pdf",
        ] {
            assert_eq!(strip_think(raw).trim(), script, "{raw:?}");
        }
        assert_eq!(strip_think("Get-ChildItem *.pdf<think>cut off"), script);
        assert_eq!(strip_think("<think>only thinking</think>").trim(), "");
        assert_eq!(strip_think(script), script);
        // Then the fence goes, as before.
        let fenced = "<think></think>\n```powershell\nGet-ChildItem *.pdf\n```";
        assert_eq!(strip_code_fences(&strip_think(fenced)), script);
    }

    #[test]
    fn an_answer_with_only_thinking_is_a_failure_not_a_script() {
        for (answer, is_ko) in [
            ("<think>I would move the PDFs.</think>", true),
            ("<think></think>\n```\n```", false),
            ("  ", false),
        ] {
            let (tx, rx) = mpsc::channel::<Result<String, ScriptError>>();
            tx.send(Ok(answer.to_string())).unwrap();
            let mut agent = LargeAiAgent {
                job: Some(job(rx, true)),
                ..LargeAiAgent::default()
            };
            agent.poll(
                &AiConfig::default(),
                if is_ko {
                    Language::Korean
                } else {
                    Language::English
                },
            );
            assert!(agent.pending_review.is_none(), "{answer:?}");
            assert!(agent.can_retry);
            let msg = agent.status_message.clone().unwrap_or_default();
            assert!(
                msg.contains(if is_ko {
                    "스크립트 없이"
                } else {
                    "without a script"
                }),
                "{}",
                msg
            );
        }
    }

    /// A plan request for `work` whose answer is `answer`, sent back to `asker` once.
    fn plan_job(work: &Path, answer: &str, asker: Option<Asker>) -> ScriptJob {
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(answer.to_string())).unwrap();
        ScriptJob {
            ask: Ask::Plan,
            asker,
            working_dir: work.to_path_buf(),
            ..job(rx, false)
        }
    }

    /// An agent keeping its runs in `tmp/runs`, with `answer` for `tmp/work` taken in.
    fn planned(tmp: &Path, answer: &str) -> (LargeAiAgent, PathBuf) {
        let work = tmp.join("work");
        std::fs::create_dir_all(work.join("docs")).unwrap();
        std::fs::write(work.join("a.txt"), "a").unwrap();
        let mut agent = LargeAiAgent {
            runs_dir: Some(tmp.join("runs")),
            job: Some(plan_job(&work, answer, None)),
            ..LargeAiAgent::default()
        };
        agent.poll(&AiConfig::default(), Language::Korean);
        (agent, work)
    }

    fn approve(agent: &mut LargeAiAgent) -> bool {
        agent.approve_plan(Language::Korean)
            && agent.wait_execution(Language::Korean, Duration::from_secs(60))
    }

    const MOVE_PLAN: &str = "<think>sort</think>\n```json\n{\"summary\": \"Files into folders\", \"actions\": [{\"op\": \"mkdir\", \"path\": \"keep\"}, {\"op\": \"move\", \"from\": \"a.txt\", \"to\": \"keep/a.txt\"}]}\n```";

    #[test]
    fn plans_are_asked_for_unless_scripts_are_turned_on() {
        let mut cfg = AiConfig::default();
        assert_eq!(Ask::of(&cfg), Ask::Plan);
        cfg.script_execution_experimental = true;
        assert_eq!(Ask::of(&cfg), Ask::Script);
        let s =
            ScriptPayload::new(Ask::Plan, "p", Path::new("w"), Some(Path::new("t")), &[]).system;
        for rule in [
            "Respond ONLY with one JSON object",
            "\"op\": \"mkdir\"",
            "\"op\": \"move\"",
            "\"op\": \"rename\"",
            "\"op\": \"copy\"",
            "\"op\": \"trash\"",
            "relative to the working folder",
            "'..'",
            "Nothing is overwritten",
            "upper and lower case",
            "At most 200 actions",
            "Working folder: w",
        ] {
            assert!(s.contains(rule), "{rule}: {s}");
        }
        assert!(!s.contains("PowerShell"));
    }

    #[test]
    fn an_approved_plan_runs_as_listed_and_can_be_undone() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let (mut agent, work) = planned(&tmp, MOVE_PLAN);
        assert!(agent.pending_review.is_none());
        let review = agent.plan_review.as_ref().expect("a plan to review");
        assert!(review.explanation.contains("Files into folders"));
        assert!(!review.answer.contains("think"));
        assert_eq!(review.checked.steps.len(), 2);
        assert!(review.can_approve() && !review.has_trash());
        // Plans run without the experimental script setting.
        assert!(!agent.execution_enabled);
        assert!(approve(&mut agent));
        assert!(agent.plan_review.is_none());
        assert_eq!(
            std::fs::read_to_string(work.join("keep/a.txt")).unwrap(),
            "a"
        );
        let rec = &agent.execution_history[0];
        assert_eq!((rec.exit_code, rec.undone), (0, false));
        assert_eq!(rec.changes.len(), 2);
        assert!(rec.run_dir.as_ref().unwrap().starts_with(tmp.join("runs")));
        assert!(agent.undo_run(0, Language::Korean));
        assert!(agent.execution_history[0].undone);
        assert!(work.join("a.txt").exists() && !work.join("keep").exists());
    }

    #[test]
    fn moving_to_the_trash_needs_a_confirmation() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let (mut agent, work) = planned(&tmp, r#"{"actions": [{"op": "trash", "path": "a.txt"}]}"#);
        let review = agent.plan_review.as_ref().unwrap();
        assert!(review.has_trash() && !review.can_approve());
        assert!(!agent.approve_plan(Language::Korean));
        assert!(work.join("a.txt").exists());
        agent.plan_review.as_mut().unwrap().user_confirmed_trash = true;
        assert!(approve(&mut agent));
        assert!(!work.join("a.txt").exists());
        let trash = agent.execution_history[0]
            .run_dir
            .clone()
            .unwrap()
            .join("trash");
        assert!(trash.exists());
        assert!(agent.undo_run(0, Language::Korean));
        assert!(work.join("a.txt").exists());
    }

    #[test]
    fn a_plan_whose_folder_changed_after_the_review_does_not_run() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let (mut agent, work) = planned(&tmp, MOVE_PLAN);
        // Something appears where the plan puts a file.
        std::fs::create_dir(work.join("keep")).unwrap();
        std::fs::write(work.join("keep/a.txt"), "mine").unwrap();
        assert!(!agent.approve_plan(Language::Korean));
        let said = agent.status_message.clone().unwrap();
        assert!(said.contains("바뀌어"), "{said}");
        // The new list is shown, and it cannot run.
        let review = agent.plan_review.as_ref().unwrap();
        assert!(!review.can_approve());
        assert!(!agent.approve_plan(Language::Korean));
        assert_eq!(
            std::fs::read_to_string(work.join("keep/a.txt")).unwrap(),
            "mine"
        );
        assert!(work.join("a.txt").exists());
        assert!(agent.execution_history.is_empty());
    }

    #[test]
    fn a_plan_whose_list_changed_without_a_problem_needs_a_new_approval() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let plan = r#"{"actions": [{"op": "mkdir", "path": "keep/sub"}, {"op": "trash", "path": "a.txt"}]}"#;
        let (mut agent, work) = planned(&tmp, plan);
        assert_eq!(agent.plan_review.as_ref().unwrap().checked.steps.len(), 3);
        agent.plan_review.as_mut().unwrap().user_confirmed_trash = true;
        // `keep` now exists: one folder fewer is made, and nothing is wrong.
        std::fs::create_dir(work.join("keep")).unwrap();
        assert!(!agent.approve_plan(Language::Korean));
        assert!(agent.status_message.clone().unwrap().contains("바뀌어"));
        let review = agent.plan_review.as_ref().unwrap();
        assert_eq!(review.checked.steps.len(), 2);
        assert!(review.checked.can_run());
        // The trash is confirmed again for the new list.
        assert!(!review.user_confirmed_trash && !review.can_approve());
        assert!(!agent.approve_plan(Language::Korean));
        assert!(work.join("a.txt").exists() && !work.join("keep/sub").exists());
        agent.plan_review.as_mut().unwrap().user_confirmed_trash = true;
        assert!(approve(&mut agent));
        assert!(!work.join("a.txt").exists() && work.join("keep/sub").is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn a_dropped_permission_to_run_is_shown_but_does_not_block() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let work = tmp.join("work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("run.sh"), "#!/bin/sh").unwrap();
        std::fs::set_permissions(work.join("run.sh"), std::fs::Permissions::from_mode(0o755))
            .unwrap();
        let plan = r#"{"actions": [{"op": "copy", "from": "run.sh", "to": "docs/run.sh"}]}"#;
        let (mut agent, work) = planned(&tmp, plan);
        let review = agent.plan_review.as_ref().unwrap();
        assert!(review.checked.problems.is_empty() && review.can_approve());
        assert!(
            review.checked.notes(crate::config::Language::Korean)[0].contains("실행 권한 제거됨")
        );
        assert!(approve(&mut agent));
        let mode = std::fs::metadata(work.join("docs/run.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o7777, 0o644);
    }

    #[test]
    fn a_file_replaced_by_a_folder_needs_a_new_approval() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let plan = r#"{"actions": [{"op": "trash", "path": "a.txt"}]}"#;
        let (mut agent, work) = planned(&tmp, plan);
        agent.plan_review.as_mut().unwrap().user_confirmed_trash = true;
        // The same name, now a folder with things in it.
        std::fs::remove_file(work.join("a.txt")).unwrap();
        std::fs::create_dir(work.join("a.txt")).unwrap();
        std::fs::write(work.join("a.txt/in.txt"), "in").unwrap();
        assert!(!agent.approve_plan(Language::Korean));
        assert!(agent.status_message.clone().unwrap().contains("바뀌어"));
        let review = agent.plan_review.as_ref().unwrap();
        assert!(review.checked.steps[0].dir && !review.can_approve());
        assert!(work.join("a.txt/in.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_plan_whose_folder_now_leads_elsewhere_does_not_run() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let (mut agent, work) = planned(&tmp, MOVE_PLAN);
        // The same files, but the folder is now a link to another place.
        let moved = tmp.join("elsewhere");
        std::fs::rename(&work, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &work).unwrap();
        assert!(!agent.approve_plan(Language::Korean));
        assert!(agent.status_message.clone().unwrap().contains("바뀌어"));
        assert!(moved.join("a.txt").exists() && !moved.join("keep").exists());
        assert_eq!(agent.plan_review.as_ref().unwrap().checked.root, moved);
    }

    #[test]
    fn a_plan_runs_only_with_a_separate_place_for_its_journal() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let (mut agent, work) = planned(&tmp, MOVE_PLAN);
        agent.runs_dir = None;
        assert!(!agent.approve_plan(Language::Korean));
        agent.runs_dir = Some(work.join("docs/runs"));
        assert!(!agent.approve_plan(Language::Korean));
        assert!(agent.status_message.clone().unwrap().contains("겹칩니다"));
        assert!(work.join("a.txt").exists() && !work.join("keep").exists());
        assert!(agent.plan_review.is_some());
    }

    #[test]
    fn a_bad_plan_is_listed_with_its_problems_and_cannot_run() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        for answer in [
            r#"{"actions": [{"op": "move", "from": "a.txt", "to": "/etc/a.txt"}]}"#,
            r#"{"actions": [{"op": "delete", "path": "a.txt"}]}"#,
            r#"{"actions": [{"op": "copy", "from": "a.txt", "to": "docs"}]}"#,
            "rm -rf docs",
        ] {
            let (mut agent, work) = planned(&tmp, answer);
            let review = agent.plan_review.as_ref().expect(answer);
            assert!(!review.checked.problems.is_empty(), "{answer}");
            assert!(!review.can_approve());
            assert!(!agent.approve_plan(Language::Korean));
            assert!(work.join("a.txt").exists() && work.join("docs").exists());
        }
    }

    #[test]
    fn a_plan_the_model_declines_is_shown_and_not_asked_again() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let work = tmp.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let asker = Asker::Local {
            layout: Layout::new(tmp.join("data")),
            wait: Duration::ZERO,
            timeout: Duration::from_secs(1),
        };
        let answer = r#"{"summary": "Editing text is not possible", "actions": []}"#;
        let mut agent = LargeAiAgent {
            job: Some(plan_job(&work, answer, Some(asker))),
            ..LargeAiAgent::default()
        };
        agent.poll(&AiConfig::default(), Language::Korean);
        assert!(!agent.is_busy());
        let review = agent.plan_review.as_ref().unwrap();
        assert!(review.explanation.contains("not possible"));
        assert!(!review.can_approve());
    }

    #[test]
    fn a_refused_plan_is_sent_back_to_the_model_once() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let work = tmp.join("work");
        std::fs::create_dir_all(&work).unwrap();
        // A model that cannot be reached: the second answer is an error.
        let asker = Asker::Local {
            layout: Layout::new(tmp.join("data")),
            wait: Duration::ZERO,
            timeout: Duration::from_secs(1),
        };
        let bad = r#"{"actions": [{"op": "mkdir", "path": "../out"}]}"#;
        let mut agent = LargeAiAgent {
            job: Some(plan_job(&work, bad, Some(asker.clone()))),
            ..LargeAiAgent::default()
        };
        agent.poll(&AiConfig::default(), Language::Korean);
        assert!(agent.is_busy(), "asked again");
        assert!(agent.plan_review.is_none());
        let job = agent.job.as_ref().unwrap();
        assert!(job.retried);
        assert!(agent.status_message.clone().unwrap().contains("한 번 더"));
        agent.wait(
            &AiConfig::default(),
            Language::Korean,
            Duration::from_secs(10),
        );
        assert!(!agent.is_busy());
        assert!(agent.can_retry);
        assert!(agent
            .status_message
            .clone()
            .unwrap()
            .contains("작업 계획 생성 실패"));
        // Asked again already: the second refused answer is listed, not resent.
        let mut agent = LargeAiAgent {
            job: Some(ScriptJob {
                retried: true,
                ..plan_job(&work, bad, Some(asker.clone()))
            }),
            ..LargeAiAgent::default()
        };
        agent.poll(&AiConfig::default(), Language::Korean);
        assert!(!agent.is_busy());
        assert!(!agent.plan_review.as_ref().unwrap().can_approve());
        // A connection whose consent is gone is not asked again.
        let mut agent = LargeAiAgent {
            job: Some(ScriptJob {
                consent: Some(("gone".into(), "http://example.com".into())),
                ..plan_job(&work, bad, Some(asker))
            }),
            ..LargeAiAgent::default()
        };
        agent.poll(&AiConfig::default(), Language::Korean);
        assert!(!agent.is_busy());
        assert!(agent.plan_review.is_some());
    }

    /// The retry line is not the line written when the request started. Closing
    /// the window still clears it, because that is the line this job put up.
    #[test]
    fn a_closed_window_clears_the_retry_line_it_wrote() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let work = tmp.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let asker = Asker::Local {
            layout: Layout::new(tmp.join("data")),
            wait: Duration::ZERO,
            timeout: Duration::from_millis(1),
        };
        let bad = r#"{"actions": [{"op": "mkdir", "path": "../out"}]}"#;
        let mut job = plan_job(&work, bad, Some(asker));
        job.window_id = Some(3);
        let mut agent = LargeAiAgent {
            job: Some(job),
            ..LargeAiAgent::default()
        };
        agent.set_open_windows(&[3]);
        agent.poll(&AiConfig::default(), Language::Korean);
        assert!(agent.is_busy(), "asked again");
        let retry = agent.status_message.clone().unwrap();
        assert!(retry.contains("한 번 더"), "{retry}");
        let (tx, rx) = mpsc::channel();
        tx.send(Err(ScriptError::Runtime(RuntimeError::Preparing(
            Role::Script,
        ))))
        .unwrap();
        agent.job.as_mut().unwrap().rx = rx;
        agent.set_open_windows(&[]);
        agent.poll(&AiConfig::default(), Language::Korean);
        assert!(
            agent.status_message.is_none(),
            "the retry line stayed: {:?}",
            agent.status_message
        );
        assert!(!agent.is_busy());
    }

    /// The progress line was written in Korean. Polling in English still
    /// clears that line when the window is gone, and the delete is finished.
    #[test]
    fn a_language_change_still_clears_the_progress_line_that_was_written() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let work = tmp.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let mut agent = LargeAiAgent::default();
        let file = agent.plant_finished_delete(4, &work);
        let written = agent.status_message.clone().unwrap();
        assert!(written.contains("스크립트"));
        agent.set_open_windows(&[]);
        assert!(
            agent.poll_execution(Language::English),
            "the run still finishes"
        );
        assert!(!file.exists(), "finish did not move the delete");
        assert_eq!(agent.execution_history.len(), 1);
        assert!(agent.execution_history[0].run_dir.is_some());
        assert!(
            agent.status_message.is_none(),
            "the Korean progress line stayed: {:?}",
            agent.status_message
        );
    }

    #[test]
    fn a_refused_answer_goes_back_with_its_reasons() {
        let long = "x".repeat(REFUSED_ANSWER_CHARS + 50);
        let text = refused_feedback("Sort my files", &long, &["Action 1: bad".to_string()]);
        assert!(text.starts_with("Sort my files\n\n"));
        assert!(text.contains("refused your previous answer and ran nothing"));
        assert!(text.contains("- Action 1: bad"));
        assert!(text.contains(&"x".repeat(REFUSED_ANSWER_CHARS)));
        assert!(!text.contains(&"x".repeat(REFUSED_ANSWER_CHARS + 1)));
    }

    #[test]
    fn a_running_plan_holds_back_other_runs_and_undo() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let (mut agent, _work) = planned(&tmp, MOVE_PLAN);
        assert!(agent.approve_plan(Language::Korean));
        assert!(agent.is_running());
        agent.execution_history.push(AgentExecutionRecord {
            timestamp: String::new(),
            prompt: String::new(),
            script_code: String::new(),
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
            changes: vec!["c".into()],
            run_dir: Some(tmp.join("runs/x")),
            notes: Vec::new(),
            undo_notes: Vec::new(),
            undone: false,
        });
        assert!(!agent.undo_run(0, Language::Korean));
        agent.execution_enabled = true;
        agent.queue_review(
            &AiConfig::default(),
            "p".into(),
            tmp.join("work"),
            "t".into(),
            String::new(),
            ("mkdir made".into(), Shell::current()),
            Language::Korean,
        );
        assert!(!agent.approve_and_execute_pending(Language::Korean));
        assert!(agent.wait_execution(Language::Korean, Duration::from_secs(60)));
    }

    #[test]
    fn a_stopped_plan_is_rolled_back() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let (mut agent, work) = planned(&tmp, MOVE_PLAN);
        let review = agent.plan_review.take().unwrap();
        // Stopped before its first step.
        let stop = CancelOnDrop::default();
        stop.0.cancel.store(true, Ordering::SeqCst);
        let out = action_plan::execute(
            &review.checked,
            &tmp.join("runs"),
            &stop.0.cancel,
            crate::config::Language::Korean,
        )
        .unwrap();
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(out)).unwrap();
        agent.plan_execution = Some(PlanJob {
            rx,
            review,
            started: Instant::now(),
            stop,
            window_id: None,
            progress: None,
        });
        assert!(agent.poll_execution(Language::Korean));
        let rec = &agent.execution_history[0];
        assert!(rec.undone && rec.exit_code == 1);
        assert!(agent
            .status_message
            .clone()
            .unwrap()
            .contains("되돌렸습니다"));
        assert!(work.join("a.txt").exists() && !work.join("keep").exists());
    }

    /// The app data folder on another drive: a plan with trash is listed with the
    /// reason and cannot be approved; nothing moves.
    #[cfg(unix)]
    #[test]
    fn a_trash_plan_with_app_data_on_another_drive_cannot_be_approved() {
        let Some(other) = crate::script_runs::other_volume_dir() else {
            crate::fs_safe::skip_environment("no second volume");
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let work = tmp.join("work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(work.join("a.txt"), "a").unwrap();
        let trash = "{\"actions\": [{\"op\": \"trash\", \"path\": \"a.txt\"}]}";
        let mut agent = LargeAiAgent {
            runs_dir: Some(other.path().join("runs")),
            job: Some(plan_job(&work, trash, None)),
            ..LargeAiAgent::default()
        };
        agent.poll(&AiConfig::default(), Language::Korean);
        let review = agent.plan_review.as_mut().unwrap();
        review.user_confirmed_trash = true;
        assert!(!review.can_approve());
        assert!(matches!(
            review.checked.problems[0].why,
            action_plan::Why::TrashOtherDrive(_)
        ));
        assert!(!agent.approve_plan(Language::Korean));
        assert!(work.join("a.txt").exists());
        assert!(!other.path().join("runs").exists());
    }

    #[cfg(unix)]
    #[test]
    fn the_review_warns_that_new_items_stay_when_app_data_is_on_another_drive() {
        let Some(other) = crate::script_runs::other_volume_dir() else {
            crate::fs_safe::skip_environment("no second volume");
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let work = tmp.join("work");
        std::fs::create_dir_all(&work).unwrap();
        let mkdir = "{\"actions\": [{\"op\": \"mkdir\", \"path\": \"n\"}]}";
        let mut agent = LargeAiAgent {
            runs_dir: Some(other.path().join("runs")),
            job: Some(plan_job(&work, mkdir, None)),
            ..LargeAiAgent::default()
        };
        agent.poll(&AiConfig::default(), Language::Korean);
        let review = agent.plan_review.as_ref().unwrap();
        assert!(review.can_approve(), "{:?}", review.checked.problems);
        let notes = review.checked.notes(crate::config::Language::Korean);
        assert!(
            notes[0].contains("새로 만든 항목") && notes[0].contains("되돌릴 수 없습니다"),
            "{notes:?}"
        );
    }

    /// "Rolled back" only when the rollback is complete; otherwise the record says it
    /// failed and can be undone again.
    #[test]
    fn an_unfinished_rollback_is_reported_as_a_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let (mut agent, _work) = planned(&tmp, MOVE_PLAN);
        let review = agent.plan_review.take().unwrap();
        let run_dir = tmp.join("runs/r");
        std::fs::create_dir_all(&run_dir).unwrap();
        let log = script_runs::RunLog {
            root: review.checked.root.clone(),
            entries: vec![script_runs::Entry::Created {
                path: review.checked.root.join("keep"),
                dir: true,
            }],
            notes: Vec::new(),
            undone: false,
            done: Vec::new(),
        };
        script_runs::write_log(&run_dir.join("log.json"), &log).unwrap();
        let out = action_plan::Outcome {
            run_dir: run_dir.clone(),
            done: 1,
            error: Some("x".into()),
            rolled_back: Some(script_runs::Undone {
                restored: 0,
                skipped: vec!["left".into()],
                complete: false,
                other_drive: 0,
                left: 1,
                ..Default::default()
            }),
            log,
        };
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(out)).unwrap();
        agent.plan_execution = Some(PlanJob {
            rx,
            review,
            started: Instant::now(),
            stop: CancelOnDrop::default(),
            window_id: None,
            progress: None,
        });
        assert!(agent.poll_execution(Language::Korean));
        let rec = &agent.execution_history[0];
        assert!(!rec.undone && rec.exit_code == 1);
        assert!(rec.undo_notes.contains(&"left".to_string()));
        let msg = agent.status_message.clone().unwrap();
        assert!(msg.contains("모두 되돌리지는 못했습니다"), "{msg}");
        assert!(!msg.contains("되돌렸습니다"), "{msg}");
        assert!(msg.contains("[되돌리기]를 다시 눌러"), "{msg}");
        // Undo can be pressed again, and says what it did.
        assert!(agent.undo_run(0, Language::Korean));
        assert!(agent.execution_history[0].undone);
        assert_eq!(agent.status_message.clone().unwrap(), "↩ 되돌렸습니다: 1건");
    }

    /// What failed only because it is on another drive is not worth trying again.
    #[test]
    fn a_rollback_left_on_another_drive_does_not_say_try_again() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let (mut agent, _work) = planned(&tmp, MOVE_PLAN);
        let review = agent.plan_review.take().unwrap();
        let run_dir = tmp.join("runs/r");
        std::fs::create_dir_all(&run_dir).unwrap();
        let log = script_runs::RunLog {
            root: review.checked.root.clone(),
            entries: vec![script_runs::Entry::Created {
                path: review.checked.root.join("keep"),
                dir: true,
            }],
            notes: Vec::new(),
            undone: false,
            done: Vec::new(),
        };
        script_runs::write_log(&run_dir.join("log.json"), &log).unwrap();
        let out = action_plan::Outcome {
            run_dir: run_dir.clone(),
            done: 1,
            error: Some("x".into()),
            rolled_back: Some(script_runs::Undone {
                restored: 0,
                skipped: vec!["left".into()],
                complete: false,
                other_drive: 1,
                left: 1,
                ..Default::default()
            }),
            log,
        };
        let (tx, rx) = mpsc::channel();
        tx.send(Ok(out)).unwrap();
        agent.plan_execution = Some(PlanJob {
            rx,
            review,
            started: Instant::now(),
            stop: CancelOnDrop::default(),
            window_id: None,
            progress: None,
        });
        assert!(agent.poll_execution(Language::Korean));
        let rec = &agent.execution_history[0];
        assert!(!rec.undone && rec.exit_code == 1);
        assert!(rec.undo_notes.contains(&"left".to_string()));
        let msg = agent.status_message.clone().unwrap();
        assert!(msg.contains("모두 되돌리지는 못했습니다"), "{msg}");
        assert!(!msg.contains("되돌렸습니다"), "{msg}");
        assert!(
            !msg.contains("다시 눌러") && msg.contains("직접 정리"),
            "{msg}"
        );
    }

    #[test]
    fn an_undo_that_leaves_steps_says_so() {
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let work = tmp.join("work");
        std::fs::create_dir_all(work.join("keep")).unwrap();
        let run_dir = tmp.join("runs/r");
        std::fs::create_dir_all(&run_dir).unwrap();
        // The folder the run made is a file now: undo leaves it.
        std::fs::write(work.join("made"), "x").unwrap();
        let log = script_runs::RunLog {
            root: work.clone(),
            entries: vec![script_runs::Entry::Created {
                path: work.join("made"),
                dir: true,
            }],
            notes: Vec::new(),
            undone: false,
            done: Vec::new(),
        };
        script_runs::write_log(&run_dir.join("log.json"), &log).unwrap();
        let mut agent = LargeAiAgent::default();
        agent.execution_history.push(AgentExecutionRecord {
            timestamp: String::new(),
            prompt: String::new(),
            script_code: String::new(),
            exit_code: 1,
            stdout: String::new(),
            stderr: String::new(),
            changes: Vec::new(),
            run_dir: Some(run_dir),
            notes: Vec::new(),
            undo_notes: Vec::new(),
            undone: false,
        });
        assert!(agent.undo_run(0, Language::Korean));
        assert!(!agent.execution_history[0].undone);
        let msg = agent.status_message.clone().unwrap();
        assert!(msg.contains("모두 되돌리지는 못했습니다"), "{msg}");
        assert!(work.join("made").is_file());
        // Trying again says what is left now, not once more on top.
        assert!(agent.undo_run(0, Language::English));
        assert_eq!(agent.execution_history[0].undo_notes.len(), 1);
        let msg = agent.status_message.clone().unwrap();
        assert!(msg.contains("0 item(s) undone, 1 left"), "{msg}");
    }

    /// The undo button does not ask to try again for what is on another drive.
    #[cfg(unix)]
    #[test]
    fn an_undo_left_on_another_drive_does_not_say_try_again() {
        let Some(other) = crate::script_runs::other_volume_dir() else {
            crate::fs_safe::skip_environment("no second volume");
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let tmp = dunce::canonicalize(tmp.path()).unwrap();
        let work = tmp.join("work");
        std::fs::create_dir_all(work.join("made")).unwrap();
        let run_dir = other.path().join("runs/r");
        std::fs::create_dir_all(&run_dir).unwrap();
        let log = script_runs::RunLog {
            root: work.clone(),
            entries: vec![script_runs::Entry::Created {
                path: work.join("made"),
                dir: true,
            }],
            notes: Vec::new(),
            undone: false,
            done: Vec::new(),
        };
        script_runs::write_log(&run_dir.join("log.json"), &log).unwrap();
        let mut agent = LargeAiAgent::default();
        agent.execution_history.push(AgentExecutionRecord {
            timestamp: String::new(),
            prompt: String::new(),
            script_code: String::new(),
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
            changes: Vec::new(),
            run_dir: Some(run_dir),
            notes: Vec::new(),
            undo_notes: Vec::new(),
            undone: false,
        });
        assert!(agent.undo_run(0, Language::Korean));
        assert!(!agent.execution_history[0].undone);
        let msg = agent.status_message.clone().unwrap();
        assert!(msg.contains("모두 되돌리지는 못했습니다"), "{msg}");
        assert!(
            !msg.contains("다시 시도해 주세요") && msg.contains("직접 정리"),
            "{msg}"
        );
        assert!(work.join("made").is_dir());
    }

    #[test]
    fn the_rule_template_script_is_labelled_in_the_users_language() {
        let dir = std::env::temp_dir();
        for is_ko in [true, false] {
            let mut agent = LargeAiAgent {
                prompt_input: "Move all PDFs into a Documents folder".to_string(),
                ..LargeAiAgent::default()
            };
            agent.request_script_generation(
                &AiConfig::default(),
                &dir,
                Some(&dir),
                &[],
                &[],
                if is_ko {
                    Language::Korean
                } else {
                    Language::English
                },
            );
            assert!(agent.pending_review.is_none());
            let status = agent.status_message.clone().unwrap_or_default();
            if is_ko {
                assert!(status.contains("꺼져"), "{status}");
            } else {
                assert!(status.contains("off"), "{status}");
            }
        }
    }

    const SECRET: &str = "AIzaTESTSECRET0123456789";

    #[test]
    fn redact_secrets_masks_key_and_key_query_values() {
        let raw = format!(
            "https://h/v1/m:gen?key={0}&alt=json: status 400; api_key={0} Key=other-token",
            SECRET
        );
        let out = redact_secrets(&raw, SECRET);
        assert!(!out.contains(SECRET), "{}", out);
        assert!(!out.contains("other-token"), "{}", out);
        assert!(out.contains("key=[REDACTED]&alt=json"), "{}", out);
        assert!(out.contains("status 400"), "{}", out);

        // Bare key anywhere, and an empty key changes nothing else.
        assert_eq!(
            redact_secrets("got sk-abc123 back", "sk-abc123"),
            "got [REDACTED] back"
        );
        assert_eq!(redact_secrets("no secrets here", ""), "no secrets here");
        assert_eq!(redact_secrets("trailing key=", ""), "trailing key=");
    }

    #[test]
    fn redact_secrets_masks_token_password_and_url_userinfo() {
        let raw =
            "GET https://u:hunter2pass@api.example.com/v1?access_token=AT-1&token=T-2&page=3 \
                   failed; password=p@ss/word, refresh_token=RT-3 API_KEY=K-4";
        let out = redact_secrets(raw, "");
        for leaked in [
            "hunter2pass",
            "AT-1",
            "T-2",
            "p@ss",
            "ss/word",
            "RT-3",
            "K-4",
            "u:",
        ] {
            assert!(!out.contains(leaked), "{leaked} leaked: {out}");
        }
        assert!(
            out.contains("https://[REDACTED]@api.example.com/v1?access_token=[REDACTED]"),
            "{}",
            out
        );
        assert!(out.contains("&token=[REDACTED]&page=3"), "{}", out);
        // A value ends only at `&`, `#`, whitespace or a quote. The `,` after
        // `p@ss/word` is therefore masked with it: hiding a little punctuation is
        // preferred over leaking a secret that contains `,`, `;` or `)`.
        assert!(
            out.contains("password=[REDACTED] refresh_token=[REDACTED]"),
            "{}",
            out
        );
        assert!(out.contains("failed;"), "{}", out);
        for raw in [
            "password=p@ss;word",
            "password=p@ss,word",
            "password=p@ss)word",
        ] {
            assert_eq!(redact_secrets(raw, ""), "password=[REDACTED]", "{raw}");
        }

        // A token-only userinfo (`https://TOKEN@host`) is masked too.
        assert_eq!(
            redact_secrets("clone https://ghp_abcdef@github.com/o/r", ""),
            "clone https://[REDACTED]@github.com/o/r"
        );
    }

    #[test]
    fn redact_secrets_masks_prefixed_encoded_json_and_auth_secrets() {
        let raw = "x-api-key=K-01 X-Goog-Api-Key=K-02 my_token=K-03 \
                   access%5Ftoken=K-04 ACCESS%5ftoken=K-05 db.password=K-06";
        let out = redact_secrets(raw, "");
        for n in 1..=6 {
            let leaked = format!("K-0{}", n);
            assert!(!out.contains(&leaked), "{leaked} leaked: {out}");
        }
        assert!(out.contains("x-api-key=[REDACTED]"), "{}", out);
        assert!(out.contains("access%5Ftoken=[REDACTED]"), "{}", out);

        let json = r#"{"api_key":"J-1","client_secret" : "J-2","x-api-key":"J-3\"q"}"#;
        assert_eq!(
            redact_secrets(json, ""),
            r#"{"api_key":"[REDACTED]","client_secret" : "[REDACTED]","x-api-key":"[REDACTED]"}"#
        );
        // JSON quoted inside another string, as in many API error bodies.
        assert_eq!(
            redact_secrets(r#"body: "{\"token\":\"J-4\"}""#, ""),
            r#"body: "{\"token\":\"[REDACTED]\"}""#
        );

        assert_eq!(
            redact_secrets("Authorization: Bearer abc.def-123", ""),
            "Authorization: Bearer [REDACTED]"
        );
        assert_eq!(
            redact_secrets("authorization=Basic dXNlcjpwYXNz;", ""),
            "authorization=Basic [REDACTED];"
        );
        assert_eq!(
            redact_secrets(r#""Authorization": "short""#, ""),
            r#""Authorization": "[REDACTED]""#
        );
        assert_eq!(
            redact_secrets("sent bearer eyJhbGciOi.x.y here", ""),
            "sent bearer [REDACTED] here"
        );
    }

    #[test]
    fn redact_secrets_masks_header_and_quoted_forms() {
        let headers = "x-api-key: H-1\nX-Goog-Api-Key: H-2\napi-key:H-3\n\
                       aws_secret_access_key=H-4 secret_key=H-5 private_key=H-6";
        let out = redact_secrets(headers, "");
        for n in 1..=6 {
            let leaked = format!("H-{}", n);
            assert!(!out.contains(&leaked), "{leaked} leaked: {out}");
        }
        assert!(out.contains("x-api-key: [REDACTED]\n"), "{}", out);

        assert_eq!(
            redact_secrets("api_key='PY2' password=\"a b;c\" x=1", ""),
            "api_key='[REDACTED]' password=\"[REDACTED]\" x=1"
        );
        assert_eq!(
            redact_secrets("{'api_key': 'PY1', 'n': 2}", ""),
            "{'api_key': '[REDACTED]', 'n': 2}"
        );
        assert_eq!(
            redact_secrets("api_key = 'it\\'s secret'", ""),
            "api_key = '[REDACTED]'"
        );
        // An unterminated quoted value is masked to the end of the line.
        assert_eq!(
            redact_secrets("token=\"abc def\nnext", ""),
            "token=\"[REDACTED]\nnext"
        );
        // A quote on a later line does not pull that line into the value.
        assert_eq!(
            redact_secrets("token='abc\nkeep this' visible", ""),
            "token='[REDACTED]\nkeep this' visible"
        );
        assert_eq!(
            redact_secrets("body: {\\\"token\\\":\\\"abc\nkeep\\\"}", ""),
            "body: {\\\"token\\\":\\\"[REDACTED]\nkeep\\\"}"
        );

        // Escaped JSON whose value holds an escaped quote: the whole value is masked.
        let nested = r#"body: "{\"token\":\"J-5\\\"tail\",\"n\":1}""#;
        assert_eq!(
            redact_secrets(nested, ""),
            r#"body: "{\"token\":\"[REDACTED]\",\"n\":1}""#
        );
    }

    #[test]
    fn redact_secrets_leaves_unrelated_text_and_short_keys_alone() {
        let plain = "monkey=banana tokens=5 keyboard=us passwords=2 x=1 a==b \
                     primary_key=7 my_tokens=3 mytoken=x tokenizer=bpe the bearer of bad news \
                     Press key: Enter. time 12:30 ratio a:b primary_key: 5 \
                     {\"tokens\":\"abc\",\"keyboard\":\"us\",\"token\":5,\"key\":\"\"} \
                     mailto:me@example.com http://example.com/@user user@host:22 한국어=값";
        assert_eq!(redact_secrets(plain, ""), plain);

        // A short key is not replaced as bare text (it would hit ordinary words)...
        assert_eq!(redact_secrets("the cat sat", "cat"), "the cat sat");
        assert_eq!(redact_secrets("abc1234 ok", "abc1234"), "abc1234 ok");
        // ...but is still masked where it appears as a secret parameter value.
        assert_eq!(redact_secrets("?key=cat&x=1", "cat"), "?key=[REDACTED]&x=1");
        // At the minimum length the bare key is replaced.
        assert_eq!(
            redact_secrets("got abcd1234 ok", "abcd1234"),
            "got [REDACTED] ok"
        );
        // Prose with `name: value`: kept unless it looks like a header or the value is
        // long enough to be a key.
        for prose in [
            "unexpected token: '}'",
            "parse error: unexpected token: ; at 3:14",
            "expected token: \"EOF\" got ']'",
            "missing token: x",
        ] {
            assert_eq!(redact_secrets(prose, ""), prose);
        }
        // Password-like names are masked at any length, quoted or not, mid-line too.
        for (raw, masked) in [
            (
                "login failed, password: hunter2",
                "login failed, password: [REDACTED]",
            ),
            ("db password: 'x'", "db password: '[REDACTED]'"),
            (
                "got client_secret: \"ab\" back",
                "got client_secret: \"[REDACTED]\" back",
            ),
            ("user pwd: 1", "user pwd: [REDACTED]"),
            ("smtp passwd: p", "smtp passwd: [REDACTED]"),
            ("secret: s", "secret: [REDACTED]"),
        ] {
            assert_eq!(redact_secrets(raw, ""), masked, "{raw}");
        }
        assert_eq!(
            redact_secrets("error: token: sk-proj-abcdefgh", ""),
            "error: token: [REDACTED]"
        );
        assert_eq!(
            redact_secrets("headers sent x-api-key: k1 ok", ""),
            "headers sent x-api-key: [REDACTED] ok"
        );
        assert_eq!(
            redact_secrets("400\n  token: abc\n", ""),
            "400\n  token: [REDACTED]\n"
        );
        // A URL after the separator is not a value (`token://` is a scheme).
        assert_eq!(
            redact_secrets("open token://host/path and password://x", ""),
            "open token://host/path and password://x"
        );

        // Korean text around a masked value stays intact.
        assert_eq!(
            redact_secrets("오류: token=비밀값 다시 시도", ""),
            "오류: token=[REDACTED] 다시 시도"
        );
    }
}
