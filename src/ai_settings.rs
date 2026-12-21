//! The "AI Connection Settings" window: connections, connection tests, consent and which
//! connection each AI feature uses.

use crate::ai_connection::{
    test_connection, AiFeature, ConnectionHealth, OpenAiCompatClient, StepOutcome, TestReport,
    ThinkingOff,
};
use crate::ai_runtime::{LocalModelLine, ModelInstallerHub};
use crate::config::{AppConfig, ConnectionPreset, FeatureRoute, KeyStatus, Language};
use crate::i18n::I18n;
use crate::llm::installer;
use crate::llm::manifest::Feature;
use crate::ui_kit::{self, Segment, Tone};
use eframe::egui;
use std::collections::HashMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// A connection test in flight, with the settings it was started with. Its result
/// only counts if the connection still has them when it arrives (issue #9).
struct RunningTest {
    rx: mpsc::Receiver<TestReport>,
    settings: TestedSettings,
    lang: Language,
}

/// Every setting of a connection a test result depends on: what a request to it is
/// built from ([`crate::config::AiConfig::connection_target`], all but the name)
/// and the server kind. A result counts only while the connection still has the
/// settings it was tested with.
#[derive(Debug, Clone, PartialEq)]
struct TestedSettings {
    base_url: String,
    model: String,
    key: crate::secrets::SecretString,
    preset: crate::config::ConnectionPreset,
    thinking_off: crate::ai_connection::ThinkingOff,
    timeout: Duration,
    temperature: Option<f32>,
    max_tokens: Option<u32>,
    caps: crate::ai_connection::Capabilities,
}

impl TestedSettings {
    fn of(cfg: &AppConfig, id: &str) -> Option<Self> {
        let preset = cfg.ai.connection(id)?.preset;
        let t = cfg.ai.connection_target(id)?;
        Some(Self {
            base_url: t.base_url,
            model: t.model,
            key: t.key,
            preset,
            thinking_off: t.thinking_off,
            timeout: t.timeout,
            temperature: t.temperature,
            max_tokens: t.max_tokens,
            caps: t.caps,
        })
    }
}

/// The pieces of the app the settings page reads and writes.
pub struct SettingsData<'a> {
    pub ctx: &'a egui::Context,
    pub cfg: &'a mut AppConfig,
    pub health: &'a ConnectionHealth,
    pub hub: &'a mut ModelInstallerHub,
    pub lang: Language,
}

/// Something the settings page asks the window to do after it has saved.
pub enum SettingsEvent {
    ApplyTheme,
    Notices,
}

/// Sections whose title or subtitle contains `query`. An empty query shows all seven.
pub(crate) fn visible_sections(i18n: &I18n, query: &str) -> Vec<u8> {
    let query = query.trim().to_lowercase();
    (0..7)
        .filter(|index| {
            if query.is_empty() {
                return true;
            }
            let (title, subtitle) = i18n.settings_section(*index);
            title.to_lowercase().contains(&query) || subtitle.to_lowercase().contains(&query)
        })
        .collect()
}

#[derive(Default)]
pub struct AiSettingsWindow {
    pub open: bool,
    add_preset: Option<ConnectionPreset>,
    running: HashMap<String, RunningTest>,
    reports: HashMap<String, TestReport>,
    status: Option<String>,
    unsaved: bool,
    /// A change is waiting to be saved. Keystrokes share one save.
    dirty: bool,
    dirty_at: Option<Instant>,
    /// Set while the settings page is drawn this frame.
    seen_this_frame: bool,
    last_focus: Option<egui::Id>,
    /// A message for the app's status bar; the app takes it.
    pub notice: Option<String>,
    /// Which settings section is showing. `None` is the AI connection page.
    pub section: Option<u8>,
    /// Filters the left navigation by title or subtitle.
    pub query: String,
    /// The connection shown in the editor; the first one when `None`.
    selected: Option<String>,
    /// Content and meaning search: model, dictionary and question reader.
    pub search: crate::search_ui::SearchSettings,
}

impl AiSettingsWindow {
    /// Starts a connection test of `id` on a worker thread.
    /// Only called when the user presses the test button: nothing tests a connection
    /// on its own, and a test sends only a fixed sample (never user data) and is never
    /// recorded as consent.
    pub fn start_test(&mut self, cfg: &AppConfig, id: &str, lang: Language) {
        let (Some(target), Some(settings)) =
            (cfg.ai.connection_target(id), TestedSettings::of(cfg, id))
        else {
            return;
        };
        if let Some(problem) = crate::ai_connection::base_url_problem(&target.base_url, lang) {
            self.notice = Some(problem);
            return;
        }
        let (tx, rx) = mpsc::channel();
        let started = RunningTest { rx, settings, lang };
        std::thread::spawn(move || {
            let _ = tx.send(test_connection(&OpenAiCompatClient::new(target), lang));
        });
        self.running.insert(id.to_string(), started);
    }

    /// Applies finished connection tests to the config. Returns `true` if it changed.
    /// A result is dropped when any setting it depends on changed meanwhile (URL,
    /// model, key, server kind, thinking switch, time limit): it says nothing about the
    /// settings the connection has now.
    pub fn poll_tests(&mut self, cfg: &mut AppConfig, health: &ConnectionHealth) -> bool {
        let done: Vec<(String, TestReport)> = self
            .running
            .iter()
            .filter_map(|(id, test)| test.rx.try_recv().ok().map(|r| (id.clone(), r)))
            .collect();
        let mut changed = false;
        for (id, report) in done {
            let Some(started) = self.running.remove(&id) else {
                continue;
            };
            if TestedSettings::of(cfg, &id).as_ref() != Some(&started.settings) {
                self.reports.remove(&id);
                self.status = Some(
                    I18n::new(started.lang)
                        .pick([
                            "시험하는 동안 연결 설정(URL, 모델, 키 등)이 바뀌어 그 결과는 버렸습니다. 다시 시험하세요.",
                            "The connection settings (URL, model, key, ...) changed during the test, so its result was discarded. Test again.",
                            "試験中に接続設定（URL、モデル、キーなど）が変わったため、その結果は破棄しました。もう一度試験してください。",
                            "测试期间连接设置（URL、模型、密钥等）已更改，因此该结果已丢弃。请重新测试。",
                            "La configuración de la conexión (URL, modelo, clave, …) cambió durante la prueba, así que el resultado se descartó. Pruebe de nuevo.",
                            "Die Verbindungseinstellungen (URL, Modell, Schlüssel, …) haben sich während des Tests geändert, daher wurde das Ergebnis verworfen. Testen Sie erneut.",
                        ])
                        .to_string(),
                );
                continue;
            }
            if let Some(conn) = cfg.ai.connection_mut(&id) {
                apply_report(conn, &report);
                changed = true;
            }
            if report
                .steps
                .iter()
                .any(|(_, o)| matches!(o, StepOutcome::Ok(_)))
            {
                health.reconnect(&id);
            }
            self.reports.insert(id, report);
        }
        changed
    }

    /// Clears the "drawn this frame" flag. The frame calls this before any window.
    pub fn begin_frame(&mut self) {
        self.seen_this_frame = false;
    }

    /// Saves a batched edit once the pause has passed, or at once when the
    /// settings page was not drawn. A failed save stays in [`Self::notice`].
    pub fn tick_save(&mut self, cfg: &mut AppConfig, ctx: &egui::Context) {
        if !self.dirty {
            return;
        }
        let due = self
            .dirty_at
            .is_some_and(|at| at.elapsed() >= Duration::from_millis(400));
        if due || !self.seen_this_frame {
            let i18n = I18n::new(cfg.language);
            if self.persist(cfg, &i18n) {
                self.dirty = false;
                self.dirty_at = None;
            } else {
                // Keep the edit and wait before the next try so a failed
                // save does not spin the frame loop.
                self.dirty_at = Some(Instant::now());
            }
        } else {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
    }

    /// The settings page inside a main-window tab. Edits are saved when the
    /// field loses focus or after a short pause. A failed save is left in
    /// [`Self::notice`] for the status line.
    pub fn render_page(
        &mut self,
        ui: &mut egui::Ui,
        data: &mut SettingsData<'_>,
        nav_delta: i8,
    ) -> Option<SettingsEvent> {
        let i18n = I18n::new(data.lang);
        self.seen_this_frame = true;
        let focused = data.ctx.memory(|mem| mem.focused());
        if self.dirty && self.last_focus.is_some() && focused != self.last_focus {
            if self.persist(data.cfg, &i18n) {
                self.dirty = false;
                self.dirty_at = None;
            } else {
                self.dirty_at = Some(Instant::now());
            }
        }
        let mut changed = self.poll_tests(data.cfg, data.health);
        if !self.running.is_empty() {
            data.ctx.request_repaint_after(Duration::from_millis(100));
        }
        let shown = visible_sections(&i18n, &self.query);
        let mut current = self.section.unwrap_or(3);
        if !shown.contains(&current) {
            current = shown.first().copied().unwrap_or(current);
        }
        if nav_delta != 0 && !data.ctx.wants_keyboard_input() {
            if let Some(pos) = shown.iter().position(|item| *item == current) {
                let next = pos as isize + isize::from(nav_delta);
                if let Some(item) = shown.get(next.clamp(0, shown.len() as isize - 1) as usize) {
                    current = *item;
                }
            }
        }
        self.section = Some(current);
        ui.horizontal(|ui| {
            ui.label(i18n.settings_find());
            ui.add(egui::TextEdit::singleline(&mut self.query).hint_text(i18n.settings_find()));
        });
        let mut event = None;
        let mut picked = current;
        ui.horizontal_top(|ui| {
            ui.vertical(|ui| {
                ui.set_width(196.0);
                for index in &shown {
                    let (title, subtitle) = i18n.settings_section(*index);
                    let on = *index == current;
                    let name = if *index == 3 {
                        i18n.ai_connections_button()
                    } else {
                        title
                    };
                    let button = ui.selectable_label(on, title).on_hover_text(subtitle);
                    crate::ui_kit::speak_as(&button, egui::WidgetType::Button, name, Some(on));
                    if button.clicked() {
                        picked = *index;
                    }
                }
            });
            ui.separator();
            egui::ScrollArea::vertical()
                .id_salt("settings_section")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // The parent is `horizontal_top`, and ScrollArea hands that
                    // layout to its content. The section body is a column.
                    ui.vertical(|ui| {
                        let (body_changed, body_event) = self.section_body(ui, data, current);
                        changed |= body_changed;
                        if body_event.is_some() {
                            event = body_event;
                        }
                    });
                });
        });
        current = picked;
        self.section = Some(current);
        if changed {
            self.dirty = true;
            self.dirty_at = Some(Instant::now());
        }
        self.last_focus = ui.ctx().memory(|mem| mem.focused());
        if self.dirty {
            ui.ctx().request_repaint_after(Duration::from_millis(200));
        }
        event
    }

    pub(crate) fn persist(&mut self, cfg: &mut AppConfig, i18n: &I18n) -> bool {
        match cfg.save() {
            Ok(()) => {
                self.unsaved = false;
                true
            }
            Err(err) => {
                self.unsaved = true;
                self.notice = Some(crate::config::fill_in(i18n.settings_save_failed(), &[&err]));
                false
            }
        }
    }

    fn section_body(
        &mut self,
        ui: &mut egui::Ui,
        data: &mut SettingsData<'_>,
        section: u8,
    ) -> (bool, Option<SettingsEvent>) {
        let i18n = I18n::new(data.lang);
        let mut changed = false;
        let mut event = None;
        match section {
            0 => {
                ui.label(i18n.menu_language());
                for choice in Language::all() {
                    if ui
                        .selectable_label(data.cfg.language == *choice, choice.display_name())
                        .clicked()
                    {
                        data.cfg.language = *choice;
                        changed = true;
                    }
                }
                changed |= ui
                    .checkbox(
                        &mut data.cfg.layout.show_hidden_files,
                        i18n.settings_hidden(),
                    )
                    .changed();
                changed |= ui
                    .checkbox(
                        &mut data.cfg.layout.show_status_bar,
                        i18n.settings_status_bar(),
                    )
                    .changed();
                changed |= ui
                    .checkbox(
                        &mut data.cfg.layout.show_nav_sidebar,
                        i18n.settings_sidebar(),
                    )
                    .changed();
            }
            1 => {
                if ui
                    .selectable_label(data.cfg.theme_follows_system, i18n.theme_follow_system())
                    .clicked()
                {
                    data.cfg.theme_follows_system = true;
                    changed = true;
                    event = Some(SettingsEvent::ApplyTheme);
                }
                let light = !data.cfg.theme.is_dark && !data.cfg.theme_follows_system;
                let dark = data.cfg.theme.is_dark && !data.cfg.theme_follows_system;
                if ui.selectable_label(light, i18n.settings_light()).clicked() {
                    data.cfg.theme = crate::config::ThemeColors::default_light();
                    data.cfg.theme_follows_system = false;
                    changed = true;
                    event = Some(SettingsEvent::ApplyTheme);
                }
                if ui.selectable_label(dark, i18n.settings_dark()).clicked() {
                    data.cfg.theme = crate::config::ThemeColors::default_dark();
                    data.cfg.theme_follows_system = false;
                    changed = true;
                    event = Some(SettingsEvent::ApplyTheme);
                }
            }
            2 => changed |= self.search.ui(ui, data.cfg, data.hub, &i18n),
            3 => {
                ui.columns(2, |cols| {
                    changed |= self.features_ui(&mut cols[0], data.cfg, data.hub, data.lang);
                    changed |= self.connections_ui(&mut cols[1], data.cfg, data.health, data.lang);
                });
            }
            4 => data
                .hub
                .render(ui, data.ctx, &i18n, &mut data.cfg.ai, &mut data.cfg.search),
            5 => {
                for line in [
                    i18n.fn_preview(),
                    i18n.fn_f5_copy(),
                    i18n.fn_f6_cut(),
                    i18n.fn_f7_mkdir(),
                    i18n.fn_f8_delete(),
                    i18n.menu_new_tab(),
                ] {
                    ui.label(line);
                }
            }
            _ => {
                ui.label(format!(
                    "{} {}",
                    i18n.pick([
                        "버전",
                        "Version",
                        "バージョン",
                        "版本",
                        "Versión",
                        "Version"
                    ]),
                    env!("CARGO_PKG_VERSION")
                ));
                if ui.button(i18n.notices_menu()).clicked() {
                    event = Some(SettingsEvent::Notices);
                }
            }
        }
        (changed, event)
    }

    /// The left column: per feature, off, the built-in local model or a connection.
    fn features_ui(
        &mut self,
        ui: &mut egui::Ui,
        cfg: &mut AppConfig,
        hub: &mut ModelInstallerHub,
        lang: Language,
    ) -> bool {
        let mut changed = false;
        let i18n = I18n::new(lang);
        ui_kit::title(
            ui,
            i18n.pick([
                "AI 기능",
                "AI features",
                "AI 機能",
                "AI 功能",
                "Funciones de AI",
                "AI-Funktionen",
            ]),
            Some(i18n.pick([
                "기능마다 끔, 로컬 모델, 외부 연결 중 하나를 고릅니다. 새로 설치하면 모두 꺼진 상태로 시작합니다.",
                "Pick off, the local model or a connection for each feature. A new install starts with all of them off.",
                "機能ごとに、オフ、ローカルモデル、外部接続のいずれかを選びます。新規インストールでは、すべてオフの状態で始まります。",
                "为每个功能选择关闭、本地模型或外部连接之一。全新安装时，全部从关闭状态开始。",
                "Elija desactivado, el modelo local o una conexión para cada función. Una instalación nueva empieza con todas desactivadas.",
                "Wählen Sie für jede Funktion Aus, das lokale Modell oder eine Verbindung. Eine Neuinstallation startet mit allen ausgeschaltet.",
            ])),
        );
        ui.add_space(8.0);
        ui_kit::card(ui, |ui| {
            for (i, feature) in AiFeature::ALL.into_iter().enumerate() {
                if i > 0 {
                    ui.separator();
                }
                changed |= self.feature_row(ui, cfg, hub, feature, lang);
            }
        });
        ui.add_space(8.0);
        ui_kit::card(ui, |ui| {
            changed |= ui
                .checkbox(
                    &mut cfg.ai.block_outside_workspace,
                    i18n.pick([
                        "현재 작업 폴더 밖의 경로는 AI가 다루지 않기",
                        "Keep the AI to paths inside the active folder",
                        "現在の作業フォルダー外のパスは AI に扱わせない",
                        "不让 AI 处理当前工作文件夹之外的路径",
                        "Impedir que la AI trate rutas fuera de la carpeta de trabajo actual",
                        "Die AI von Pfaden außerhalb des aktiven Ordners fernhalten",
                    ]),
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut cfg.ai.script_execution_experimental,
                    i18n.pick([
                        "🧪 승인한 스크립트 실행 (실험 기능)",
                        "🧪 Run approved scripts (experimental)",
                        "🧪 承認したスクリプトを実行（実験機能）",
                        "🧪 运行已批准的脚本（实验功能）",
                        "🧪 Ejecutar scripts aprobados (experimental)",
                        "🧪 Genehmigte Skripte ausführen (experimentell)",
                    ]),
                )
                .changed();
            ui.label(
                egui::RichText::new(i18n.pick([
                    "끄면 AI가 JSON 작업 계획(폴더 만들기·이동·이름 바꾸기·복사·휴지통)을 쓰고 앱이 직접 실행합니다. 켜면 스크립트를 씁니다.",
                    "Off: the AI writes a JSON plan (make folder, move, rename, copy, trash) that the app runs itself. On: it writes scripts.",
                    "オフのとき、AI は JSON の作業計画（フォルダー作成・移動・名前変更・コピー・ごみ箱）を書き、アプリがそれを直接実行します。オンのときはスクリプトを書きます。",
                    "关闭时，AI 会编写 JSON 作业计划（新建文件夹、移动、重命名、复制、回收站），由应用自行执行。开启时则编写脚本。",
                    "Desactivado: la AI escribe un plan JSON (crear carpeta, mover, renombrar, copiar, papelera) que la aplicación ejecuta. Activado: escribe scripts.",
                    "Aus: Die AI schreibt einen JSON-Plan (Ordner erstellen, verschieben, umbenennen, kopieren, Papierkorb), den die App selbst ausführt. An: Sie schreibt Skripte.",
                ]))
                .small()
                .weak(),
            );
            // Until runs are put in a Windows job object, `taskkill /T` can miss
            // processes a script started detached.
            ui.label(
                egui::RichText::new(i18n.pick([
                    "Windows에서는 중지하거나 시간 제한에 걸린 뒤에도 스크립트가 시작한 하위 프로세스가 남을 수 있습니다.",
                    "On Windows, processes a script started may keep running after it is stopped or times out.",
                    "Windows では、停止したり制限時間に達したあとでも、スクリプトが起動した子プロセスが残ることがあります。",
                    "在 Windows 上，即使已停止或已超时，脚本启动的子进程仍可能继续运行。",
                    "En Windows, los procesos que inició un script pueden seguir en ejecución después de detenerlo o de que se agote el tiempo.",
                    "Unter Windows können Prozesse, die ein Skript gestartet hat, weiterlaufen, nachdem es angehalten wurde oder die Zeit abgelaufen ist.",
                ]))
                .small()
                .weak(),
            );
        });
        changed
    }

    fn feature_row(
        &mut self,
        ui: &mut egui::Ui,
        cfg: &mut AppConfig,
        hub: &mut ModelInstallerHub,
        feature: AiFeature,
        lang: Language,
    ) -> bool {
        let mut changed = false;
        let i18n = crate::i18n::I18n::new(cfg.language);
        let current = cfg.ai.route(feature).clone();
        let kind = RouteKind::of(&current);
        let usable: Vec<String> = cfg
            .ai
            .connections
            .iter()
            .filter(|c| feature.supported_by(&c.caps, lang).is_ok())
            .map(|c| c.id.clone())
            .collect();
        ui.horizontal(|ui| {
            ui.strong(feature.label(lang));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Right to left: the last segment is added first.
                let mut segments = route_segments(
                    feature,
                    cfg.ai.connections.is_empty(),
                    usable.is_empty(),
                    lang,
                );
                if feature == AiFeature::Embed {
                    for s in segments
                        .iter_mut()
                        .filter(|s| s.value == RouteKind::External)
                    {
                        s.disabled_why = Some(i18n.cs_route_external_why().to_string());
                    }
                }
                if let Some(picked) = ui_kit::segmented(ui, &kind, &segments) {
                    let route = match picked {
                        RouteKind::Off => FeatureRoute::Off,
                        RouteKind::Local => FeatureRoute::Local,
                        RouteKind::External => match &current {
                            FeatureRoute::External(id) => FeatureRoute::External(id.clone()),
                            _ => FeatureRoute::External(usable[0].clone()),
                        },
                    };
                    cfg.ai.set_route(feature, route);
                    changed = true;
                }
            });
        });
        if feature == AiFeature::Embed {
            if current == FeatureRoute::Local {
                ui_kit::hint(ui, i18n.cs_local_note());
            }
            changed |= self.search.ui(ui, cfg, hub, &i18n);
            return changed;
        }
        let local = local_feature(feature).map(|f| (f, hub.local_model_line(f)));
        ui.horizontal_wrapped(|ui| match (&current, &local) {
            (FeatureRoute::External(id), _) => {
                changed |= connection_combo(ui, cfg, feature, id, lang);
                if let Some((_, line)) = &local {
                    let chip = line.chip(lang).1;
                    let size = installer::gb(line.size);
                    ui_kit::hint(
                        ui,
                        match lang {
                            Language::Korean => format!("로컬 모델: {chip} (약 {size})"),
                            Language::English => format!("Local model: {chip} (about {size})"),
                            Language::Japanese => format!("ローカルモデル: {chip}（約 {size}）"),
                            Language::ChineseSimplified => {
                                format!("本地模型：{chip}（约 {size}）")
                            }
                            Language::Spanish => format!("Modelo local: {chip} (unos {size})"),
                            Language::German => format!("Lokales Modell: {chip} (etwa {size})"),
                        },
                    );
                }
            }
            (_, Some((f, line))) => {
                let (tone, text) = line.chip(lang);
                ui_kit::chip(ui, text, tone);
                ui_kit::hint(ui, line.detail(lang));
                if line.can_install()
                    && ui
                        .link(I18n::new(lang).pick([
                            "설치…",
                            "Install…",
                            "インストール…",
                            "安装…",
                            "Instalar…",
                            "Installieren…",
                        ]))
                        .clicked()
                {
                    hub.ask_install(*f);
                }
                if let Some(hint) = local_first_hint(feature, &current, line, lang) {
                    ui_kit::hint(ui, hint);
                }
            }
            (_, None) => {
                ui_kit::hint(
                    ui,
                    I18n::new(lang).pick([
                        "이 기능은 아직 앱에 없습니다. 생기면 여기서 켤 수 있습니다.",
                        "This feature is not in the app yet. It can be turned on here once it is.",
                        "この機能はまだアプリにありません。追加されたら、ここでオンにできます。",
                        "此功能尚未加入应用。加入之后可以在这里开启。",
                        "Esta función aún no está en la aplicación. Cuando lo esté, podrá activarse aquí.",
                        "Diese Funktion ist noch nicht in der App. Sobald sie vorhanden ist, kann sie hier eingeschaltet werden.",
                    ]),
                );
            }
        });
        let note = match current {
            FeatureRoute::Off => off_note(feature, lang),
            FeatureRoute::Local => local_note(feature, lang),
            FeatureRoute::External(_) => None,
        };
        if let Some(note) = note {
            ui_kit::hint(ui, note);
        }
        changed
    }

    /// The right column: the list of connections, the selected one's editor and its
    /// last test.
    fn connections_ui(
        &mut self,
        ui: &mut egui::Ui,
        cfg: &mut AppConfig,
        health: &ConnectionHealth,
        lang: Language,
    ) -> bool {
        let mut changed = false;
        let i18n = I18n::new(lang);
        ui.horizontal(|ui| {
            ui_kit::title(
                ui,
                i18n.pick([
                    "연결",
                    "Connections",
                    "接続",
                    "连接",
                    "Conexiones",
                    "Verbindungen",
                ]),
                None,
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let preset = *self.add_preset.get_or_insert(ConnectionPreset::Ollama);
                if ui
                    .button(i18n.pick([
                        "+ 연결 추가",
                        "+ Add connection",
                        "+ 接続を追加",
                        "+ 添加连接",
                        "+ Añadir conexión",
                        "+ Verbindung hinzufügen",
                    ]))
                    .clicked()
                {
                    if let Some(notice) = add_connection(cfg, preset, lang) {
                        self.notice = Some(notice);
                    }
                    self.selected = cfg.ai.connections.last().map(|c| c.id.clone());
                    changed = true;
                }
                let preset = self.add_preset.get_or_insert(ConnectionPreset::Ollama);
                let preset_name = i18n.pick([
                    "프리셋",
                    "Preset",
                    "プリセット",
                    "预设",
                    "Preajuste",
                    "Voreinstellung",
                ]);
                let preset_box = egui::ComboBox::from_id_salt("ai_add_preset")
                    .selected_text(preset.label())
                    .show_ui(ui, |ui| {
                        for p in ConnectionPreset::ALL {
                            ui.selectable_value(preset, p, p.label());
                        }
                    });
                ui_kit::name_if_empty(&preset_box.response, preset_name);
            });
        });
        ui_kit::hint(
            ui,
            i18n.pick([
                "OpenAI 호환 주소라면 Ollama, LM Studio, llama-server, 클라우드 서비스를 모두 쓸 수 있습니다.",
                "Any OpenAI-compatible address works: Ollama, LM Studio, llama-server or a cloud service.",
                "OpenAI 互換のアドレスであれば、Ollama、LM Studio、llama-server、クラウドサービスのどれでも使えます。",
                "只要是与 OpenAI 兼容的地址，Ollama、LM Studio、llama-server 和云服务都可以使用。",
                "Cualquier dirección compatible con OpenAI sirve: Ollama, LM Studio, llama-server o un servicio en la nube.",
                "Jede mit OpenAI kompatible Adresse funktioniert: Ollama, LM Studio, llama-server oder ein Cloud-Dienst.",
            ]),
        );
        ui.add_space(8.0);
        changed |= parked_key_offer_ui(ui, cfg, lang);

        let ids: Vec<String> = cfg.ai.connections.iter().map(|c| c.id.clone()).collect();
        if !self.selected.as_ref().is_some_and(|s| ids.contains(s)) {
            self.selected = ids.first().cloned();
        }
        if ids.is_empty() {
            ui_kit::card(ui, |ui| {
                ui_kit::hint(
                    ui,
                    i18n.pick([
                        "연결이 없습니다. 위에서 종류를 고르고 [+ 연결 추가]를 누르세요.",
                        "No connections yet. Pick a kind above and press [+ Add connection].",
                        "接続がありません。上で種類を選び、[+ 接続を追加] を押してください。",
                        "还没有连接。请在上方选择类型，然后按 [+ 添加连接]。",
                        "Aún no hay conexiones. Elija un tipo arriba y pulse [+ Añadir conexión].",
                        "Noch keine Verbindungen. Wählen Sie oben eine Art und drücken Sie [+ Verbindung hinzufügen].",
                    ]),
                );
            });
            return changed;
        }
        let mut remove = None;
        let mut test = None;
        ui_kit::card(ui, |ui| {
            for id in &ids {
                let Some(conn) = cfg.ai.connection(id) else {
                    continue;
                };
                let on = self.selected.as_deref() == Some(id.as_str());
                let chips = connection_chips(conn, cfg.ai.key_status(id), health, lang);
                if connection_row(ui, on, &conn.name, &conn.base_url, &chips).clicked() {
                    self.selected = Some(id.clone());
                }
            }
            let Some(id) = self.selected.clone() else {
                return;
            };
            ui.separator();
            changed |= self.editor_ui(ui, cfg, health, &id, &mut test, &mut remove, lang);
        });
        if let Some(report) = self.selected.as_ref().and_then(|id| self.reports.get(id)) {
            ui.add_space(8.0);
            ui_kit::card(ui, |ui| {
                ui.strong(i18n.pick([
                    "연결 시험 결과",
                    "Connection test results",
                    "接続試験の結果",
                    "连接测试结果",
                    "Resultados de la prueba de conexión",
                    "Ergebnisse des Verbindungstests",
                ]));
                report_ui(ui, report, lang);
            });
        }

        if let Some(id) = test {
            self.start_test(cfg, &id, lang);
        }
        if let Some(id) = remove {
            self.reports.remove(&id);
            self.running.remove(&id);
            health.reconnect(&id);
            if let Err(e) = cfg.remove_connection(&id) {
                self.status = Some(match lang {
                    Language::Korean => format!("연결은 지웠지만 키 저장소의 키는 지우지 못했습니다(다음 실행 때 다시 지웁니다): {e}"),
                    Language::English => format!("Removed, but the stored key could not be deleted (retried on the next start): {e}"),
                    Language::Japanese => format!("接続は削除しましたが、キー保管場所のキーは削除できませんでした（次回の起動時に再試行します）: {e}"),
                    Language::ChineseSimplified => format!("连接已删除，但未能删除密钥库中的密钥（下次启动时会重试）：{e}"),
                    Language::Spanish => format!("Se eliminó, pero no se pudo borrar la clave almacenada (se reintentará en el próximo inicio): {e}"),
                    Language::German => format!("Entfernt, aber der gespeicherte Schlüssel konnte nicht gelöscht werden (wird beim nächsten Start erneut versucht): {e}"),
                });
            }
            self.selected = None;
            changed = true;
        }
        changed
    }

    #[allow(clippy::too_many_arguments)]
    fn editor_ui(
        &mut self,
        ui: &mut egui::Ui,
        cfg: &mut AppConfig,
        health: &ConnectionHealth,
        id: &str,
        test: &mut Option<String>,
        remove: &mut Option<String>,
        lang: Language,
    ) -> bool {
        let mut changed = false;
        let i18n = I18n::new(lang);
        let key_notice = cfg.ai.key_notice_for(id, lang);
        let Some(conn) = cfg.ai.connection(id).cloned() else {
            return false;
        };
        let models = self
            .reports
            .get(id)
            .map(|r| r.models.clone())
            .unwrap_or_default();
        let c = cfg.ai.connection_mut(id).expect("checked above");
        egui::Grid::new(("ai_conn_grid", id))
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                ui.label(i18n.pick([
                    "프리셋",
                    "Preset",
                    "プリセット",
                    "预设",
                    "Preajuste",
                    "Voreinstellung",
                ]));
                ui.label(c.preset.label());
                ui.end_row();
                let name = i18n.pick(["이름", "Name", "名前", "名称", "Nombre", "Name"]);
                let name_label = ui.label(name);
                changed |=
                    ui_kit::labelled_by(ui.text_edit_singleline(&mut c.name), name_label.id, name)
                        .changed();
                ui.end_row();
                let address = i18n.pick([
                    "주소",
                    "Address",
                    "アドレス",
                    "地址",
                    "Dirección",
                    "Adresse",
                ]);
                let address_label = ui.label(address);
                changed |= ui_kit::labelled_by(
                    ui.add(
                        egui::TextEdit::singleline(&mut c.base_url)
                            .font(egui::TextStyle::Monospace)
                            .hint_text(c.preset.default_base_url()),
                    ),
                    address_label.id,
                    address,
                )
                .changed();
                ui.end_row();
                let model_name = i18n.pick([
                    "모델 이름",
                    "Model",
                    "モデル名",
                    "模型名称",
                    "Modelo",
                    "Modell",
                ]);
                let model_label = ui.label(model_name);
                ui.horizontal(|ui| {
                    changed |= ui_kit::labelled_by(
                        ui.text_edit_singleline(&mut c.model),
                        model_label.id,
                        model_name,
                    )
                    .changed();
                    if !models.is_empty() {
                        let picked = egui::ComboBox::from_id_salt(("ai_models", id))
                            .selected_text("▼")
                            .show_ui(ui, |ui| {
                                for m in &models {
                                    if ui.selectable_label(c.model == *m, m).clicked() {
                                        c.model = m.clone();
                                        changed = true;
                                    }
                                }
                            });
                        let _ = ui_kit::labelled_by(picked.response, model_label.id, model_name);
                    }
                });
                ui.end_row();
                let timeout = i18n.pick([
                    "시간 제한(초)",
                    "Timeout (s)",
                    "時間制限（秒）",
                    "超时（秒）",
                    "Tiempo límite (s)",
                    "Zeitlimit (s)",
                ]);
                let timeout_label = ui.label(timeout);
                changed |= ui_kit::labelled_by(
                    ui.add(egui::DragValue::new(&mut c.timeout_secs).range(5..=600)),
                    timeout_label.id,
                    timeout,
                )
                .changed();
                ui.end_row();
                let thinking = i18n.pick([
                    "생각 끄기",
                    "Thinking off",
                    "思考オフ",
                    "关闭思考",
                    "Sin pensamiento",
                    "Denken aus",
                ]);
                let thinking_label_widget = ui.label(thinking);
                let thinking_box = egui::ComboBox::from_id_salt(("ai_thinking", id))
                    .selected_text(thinking_label(c.thinking_off, lang))
                    .show_ui(ui, |ui| {
                        for t in [
                            ThinkingOff::None,
                            ThinkingOff::ReasoningEffortNone,
                            ThinkingOff::ChatTemplateKwargs,
                        ] {
                            changed |= ui
                                .selectable_value(&mut c.thinking_off, t, thinking_label(t, lang))
                                .changed();
                        }
                    });
                let _ =
                    ui_kit::labelled_by(thinking_box.response, thinking_label_widget.id, thinking);
                ui.end_row();
            });
        if let Some(problem) = crate::ai_connection::base_url_problem(&c.base_url, lang) {
            ui_kit::toned(ui, problem, Tone::Danger);
        } else if c.is_external() {
            ui_kit::hint(
                ui,
                i18n.pick([
                    "이 PC 밖의 주소는(LAN 주소도) 외부 연결로 다룹니다. 처음 보낼 때 무엇을 보내는지 먼저 보여 줍니다.",
                    "Any address off this PC (LAN too) is treated as external. The first send shows what is sent.",
                    "この PC の外のアドレス（LAN アドレスも含む）は外部接続として扱います。最初に送信するとき、何を送るかを先に表示します。",
                    "此电脑之外的地址（包括局域网地址）都按外部连接处理。首次发送时会先显示发送的内容。",
                    "Cualquier dirección fuera de este PC (también la LAN) se trata como externa. El primer envío muestra qué se envía.",
                    "Jede Adresse außerhalb dieses PCs (auch im LAN) wird als extern behandelt. Beim ersten Senden wird angezeigt, was gesendet wird.",
                ]),
            );
        } else {
            ui_kit::hint(
                ui,
                i18n.pick([
                    "내 PC의 서버라도 그 서버가 클라우드로 다시 보낼 수 있습니다.",
                    "A server on this PC may still forward requests to a cloud service.",
                    "自分の PC 上のサーバーでも、そのサーバーがリクエストをクラウドへ転送することがあります。",
                    "即使是本机上的服务器，也可能把请求再转发到云服务。",
                    "Un servidor en este PC aún puede reenviar las solicitudes a un servicio en la nube.",
                    "Ein Server auf diesem PC kann Anfragen trotzdem an einen Cloud-Dienst weiterleiten.",
                ]),
            );
        }
        if let Some(note) = c.preset.note(lang) {
            ui_kit::hint(ui, note);
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(i18n.pick([
                "기능:",
                "Features:",
                "機能:",
                "功能：",
                "Funciones:",
                "Funktionen:",
            ]));
            changed |= ui
                .checkbox(
                    &mut c.caps.chat,
                    i18n.pick([
                        "대화",
                        "Chat",
                        "会話",
                        "对话",
                        "Conversación",
                        "Unterhaltung",
                    ]),
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut c.caps.vision,
                    i18n.pick(["이미지", "Images", "画像", "图像", "Imágenes", "Bilder"]),
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut c.caps.embeddings,
                    i18n.pick([
                        "임베딩",
                        "Embeddings",
                        "埋め込み",
                        "嵌入",
                        "Incrustaciones",
                        "Einbettungen",
                    ]),
                )
                .changed();
            changed |= ui.checkbox(&mut c.caps.systemone, "/systemone").changed();
            if let Some(dim) = c.caps.embedding_dim {
                ui_kit::hint(ui, format!("dim {dim}"));
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(i18n.pick([
                "보내기 동의:",
                "Agreed to send:",
                "送信の同意:",
                "发送同意：",
                "Aceptado el envío:",
                "Senden zugestimmt:",
            ]));
            if crate::ai_connection::base_url_problem(&c.base_url, lang).is_some() {
                ui_kit::hint(
                    ui,
                    i18n.pick([
                        "주소를 고친 뒤에 묻습니다",
                        "asked after the address is fixed",
                        "アドレスを直してから尋ねます",
                        "地址修正后再询问",
                        "se pregunta tras corregir la dirección",
                        "wird gefragt, nachdem die Adresse korrigiert ist",
                    ]),
                );
                return;
            }
            if !c.is_external() {
                ui_kit::hint(
                    ui,
                    i18n.pick([
                        "내 PC의 서버라 묻지 않습니다",
                        "not asked for a server on this PC",
                        "自分の PC のサーバーなので尋ねません",
                        "本机服务器，因此不询问",
                        "no se pregunta para un servidor en este PC",
                        "wird bei einem Server auf diesem PC nicht gefragt",
                    ]),
                );
                return;
            }
            ui_kit::hint(ui, format!("({})", c.origin()));
            for f in AiFeature::ALL {
                let mut on = c.consent_given(f);
                let fields = f.sent_fields(lang);
                let what = match lang {
                    Language::Korean => {
                        format!("보내는 정보: {} → '{}' ({})", fields, c.name, c.host())
                    }
                    Language::English => format!("Sent: {} → '{}' ({})", fields, c.name, c.host()),
                    Language::Japanese => {
                        format!("送信する情報: {} → '{}' ({})", fields, c.name, c.host())
                    }
                    Language::ChineseSimplified => {
                        format!("发送内容：{} → '{}' ({})", fields, c.name, c.host())
                    }
                    Language::Spanish => {
                        format!("Se envía: {} → '{}' ({})", fields, c.name, c.host())
                    }
                    Language::German => {
                        format!("Gesendet: {} → '{}' ({})", fields, c.name, c.host())
                    }
                };
                if ui
                    .checkbox(&mut on, f.label(lang))
                    .on_hover_text(&what)
                    .changed()
                {
                    if on {
                        c.grant(f);
                    } else {
                        c.revoke(f);
                    }
                    changed = true;
                }
                if f == AiFeature::Classify {
                    ui_kit::hint(ui, what);
                }
                if c.consent_outdated(f) {
                    ui_kit::hint(
                        ui,
                        i18n.pick([
                            "보내는 정보가 바뀌어 다시 동의가 필요합니다",
                            "What is sent has changed: agree again to allow it",
                            "送信する情報が変わったため、許可するには再度同意が必要です",
                            "发送的内容已更改：需重新同意才能允许",
                            "Lo que se envía ha cambiado: acepte de nuevo para permitirlo",
                            "Was gesendet wird, hat sich geändert: stimmen Sie erneut zu, um es zu erlauben",
                        ]),
                    );
                }
            }
        });

        ui.horizontal(|ui| {
            let key_name = i18n.pick([
                "API 키",
                "API key",
                "API キー",
                "API 密钥",
                "Clave de API",
                "API-Schlüssel",
            ]);
            let key_label = ui.label(key_name);
            changed |= ui_kit::labelled_by(
                ui.add(
                    egui::TextEdit::singleline(cfg.ai.key_mut(id))
                        .password(true)
                        .hint_text(if conn.preset.needs_key() {
                            ""
                        } else {
                            i18n.pick([
                                "필요 없으면 비워 두세요",
                                "Leave empty if not needed",
                                "不要なら空のままにしてください",
                                "不需要则留空",
                                "Déjelo vacío si no es necesario",
                                "Leer lassen, falls nicht benötigt",
                            ])
                        }),
                ),
                key_label.id,
                key_name,
            )
            .changed();
        });
        match &key_notice {
            Some(n) => {
                ui_kit::hint(ui, n.as_str());
            }
            None => {
                ui_kit::hint(
                    ui,
                    i18n.pick([
                        "키를 넣으면 운영체제의 자격 증명 저장소에 저장합니다",
                        "A key is kept in the system's credential store",
                        "キーを入力すると、オペレーティングシステムの資格情報ストアに保存します",
                        "输入密钥后，会保存到操作系统的凭据存储中",
                        "Una clave se guarda en el almacén de credenciales del sistema",
                        "Ein Schlüssel wird im Anmeldedatenspeicher des Systems aufbewahrt",
                    ]),
                );
            }
        }

        if let Some(left) = health.disconnected_for(id, Instant::now()) {
            ui.horizontal(|ui| {
                let secs = left.as_secs();
                ui_kit::toned(
                    ui,
                    match lang {
                        Language::Korean => format!("끊김 ({secs}초 남음)"),
                        Language::English => format!("Disconnected ({secs} s left)"),
                        Language::Japanese => format!("切断（残り {secs} 秒）"),
                        Language::ChineseSimplified => format!("已断开（剩余 {secs} 秒）"),
                        Language::Spanish => format!("Desconectado (quedan {secs} s)"),
                        Language::German => format!("Getrennt (noch {secs} s)"),
                    },
                    Tone::Danger,
                );
                if ui
                    .button(i18n.pick([
                        "다시 연결",
                        "Reconnect",
                        "再接続",
                        "重新连接",
                        "Reconectar",
                        "Erneut verbinden",
                    ]))
                    .clicked()
                {
                    health.reconnect(id);
                }
            });
        }

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            let running = self.running.contains_key(id);
            if ui
                .add_enabled(
                    !running,
                    egui::Button::new(i18n.pick([
                        "연결 시험",
                        "Test connection",
                        "接続試験",
                        "测试连接",
                        "Probar conexión",
                        "Verbindung testen",
                    ])),
                )
                .clicked()
            {
                *test = Some(id.to_string());
            }
            if running {
                ui.spinner();
            }
            if ui
                .button(i18n.pick([
                    "연결 삭제",
                    "Remove connection",
                    "接続を削除",
                    "删除连接",
                    "Eliminar conexión",
                    "Verbindung entfernen",
                ]))
                .clicked()
            {
                *remove = Some(id.to_string());
            }
        });
        ui_kit::hint(
            ui,
            i18n.pick([
                "연결 시험은 정해진 시험 문장과 1×1 이미지만 보냅니다(파일 정보는 보내지 않음).",
                "The test sends only a fixed test sentence and a 1×1 image (no file data).",
                "接続試験は、決まった試験文と 1×1 の画像だけを送ります（ファイル情報は送りません）。",
                "连接测试只发送固定的测试句和 1×1 图像（不发送文件信息）。",
                "La prueba envía solo una frase de prueba fija y una imagen de 1×1 (sin datos de archivos).",
                "Der Test sendet nur einen festen Testsatz und ein 1×1-Bild (keine Dateidaten).",
            ]),
        );
        changed
    }
}

/// Which of the three choices a feature's route is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteKind {
    Off,
    Local,
    External,
}

impl RouteKind {
    pub fn of(route: &FeatureRoute) -> RouteKind {
        match route {
            FeatureRoute::Off => RouteKind::Off,
            FeatureRoute::Local => RouteKind::Local,
            FeatureRoute::External(_) => RouteKind::External,
        }
    }
}

/// The local model a feature would use, if it has one.
pub fn local_feature(feature: AiFeature) -> Option<Feature> {
    match feature {
        AiFeature::Classify => Some(Feature::Classify),
        AiFeature::Vision => Some(Feature::Vision),
        AiFeature::Script => Some(Feature::Script),
        AiFeature::Embed => None,
    }
}

/// "끔 | 로컬 | 외부 연결" for `feature`, each with why it cannot be picked.
/// Every feature can run on a local model; search runs on this PC only. Built right
/// to left, so "외부 연결" comes first.
pub fn route_segments(
    feature: AiFeature,
    no_connections: bool,
    none_usable: bool,
    lang: Language,
) -> Vec<Segment<'static, RouteKind>> {
    let i18n = I18n::new(lang);
    let planned = |texts: [&'static str; 6]| Some(i18n.pick(texts).to_string());
    let local_why = None;
    let external_why = if feature == AiFeature::Embed {
        planned([
            "검색은 내 PC에서만 실행됩니다",
            "Search runs on this PC only",
            "検索はこのPCでのみ実行されます",
            "搜索只在这台电脑上运行",
            "La búsqueda solo se ejecuta en este equipo",
            "Die Suche läuft nur auf diesem PC",
        ])
    } else if no_connections {
        planned([
            "먼저 오른쪽에서 연결을 추가하세요",
            "Add a connection on the right first",
            "まず右側で接続を追加してください",
            "请先在右侧添加连接",
            "Añada primero una conexión a la derecha",
            "Fügen Sie zuerst rechts eine Verbindung hinzu",
        ])
    } else if none_usable {
        planned([
            "이 기능을 지원하는 연결이 없습니다. [연결 시험]으로 다시 확인하세요.",
            "No connection supports this feature. Run [Test connection] to check again.",
            "この機能に対応する接続がありません。[接続試験] で再度確認してください。",
            "没有支持此功能的连接。请运行 [测试连接] 再次检查。",
            "Ninguna conexión admite esta función. Ejecute [Probar conexión] para comprobarlo de nuevo.",
            "Keine Verbindung unterstützt diese Funktion. Führen Sie [Verbindung testen] aus, um es erneut zu prüfen.",
        ])
    } else {
        None
    };
    vec![
        Segment {
            value: RouteKind::External,
            label: i18n.pick([
                "외부 연결",
                "Connection",
                "外部接続",
                "外部连接",
                "Conexión",
                "Verbindung",
            ]),
            disabled_why: external_why,
        },
        Segment {
            value: RouteKind::Local,
            label: i18n.pick(["로컬", "Local", "ローカル", "本地", "Local", "Lokal"]),
            disabled_why: local_why,
        },
        Segment {
            value: RouteKind::Off,
            label: i18n.pick(["끔", "Off", "オフ", "关闭", "Desactivado", "Aus"]),
            disabled_why: None,
        },
    ]
}

/// What a feature does when it is off.
/// What the Local route does while its model cannot answer.
fn local_note(feature: AiFeature, lang: Language) -> Option<&'static str> {
    let i18n = I18n::new(lang);
    match feature {
        AiFeature::Classify => Some(i18n.pick([
            "모델이 없거나 준비 중이면 규칙으로 분류합니다",
            "Rules classify while the model is missing or getting ready",
            "モデルがないか準備中のときは、ルールで分類します",
            "模型缺失或正在准备时，按规则进行分类",
            "Las reglas clasifican mientras falta el modelo o se está preparando",
            "Regeln klassifizieren, solange das Modell fehlt oder vorbereitet wird",
        ])),
        AiFeature::Script => Some(i18n.pick([
            "모델이 없거나 준비 중이면 스크립트를 만들지 않고 알려 줍니다 (규칙 템플릿으로 바꾸지 않음)",
            "While the model is missing or getting ready, no script is made and you are told (no rule template instead)",
            "モデルがないか準備中のときは、スクリプトを作らずにお知らせします（ルールテンプレートには切り替えません）",
            "模型缺失或正在准备时，不会生成脚本并会告知您（不会改用规则模板）",
            "Mientras falta el modelo o se está preparando, no se crea ningún script y se le avisa (no se sustituye por una plantilla de reglas)",
            "Solange das Modell fehlt oder vorbereitet wird, wird kein Skript erstellt und Sie werden informiert (keine Regelvorlage stattdessen)",
        ])),
        AiFeature::Vision => Some(i18n.pick([
            "모델이 없거나 준비 중이면 이미지 설명·이름 추천을 하지 않고 알려 줍니다",
            "While the model is missing or getting ready, no image is described or named and you are told",
            "モデルがないか準備中のときは、画像の説明や名前の提案をせずにお知らせします",
            "模型缺失或正在准备时，不会描述图像或推荐名称，并会告知您",
            "Mientras falta el modelo o se está preparando, no se describe ni se nombra ninguna imagen y se le avisa",
            "Solange das Modell fehlt oder vorbereitet wird, wird kein Bild beschrieben oder benannt und Sie werden informiert",
        ])),
        _ => None,
    }
}

/// For a script feature that is off and whose local model is not installed: the
/// local install is recommended first. A route already set is left alone.
fn local_first_hint(
    feature: AiFeature,
    route: &FeatureRoute,
    line: &LocalModelLine,
    lang: Language,
) -> Option<&'static str> {
    if feature != AiFeature::Script || *route != FeatureRoute::Off || !line.can_install() {
        return None;
    }
    Some(I18n::new(lang).pick([
        "권장: 로컬 설치. 스크립트를 내 PC에서 만들고 요청을 밖으로 보내지 않습니다.",
        "Recommended: install locally. Scripts are made on this PC and the request stays here.",
        "推奨: ローカルにインストール。スクリプトはこの PC で作成し、リクエストは外へ送りません。",
        "建议：在本地安装。脚本在这台电脑上生成，请求不会发送到外部。",
        "Recomendado: instalar en local. Los scripts se crean en este PC y la solicitud no sale de aquí.",
        "Empfohlen: lokal installieren. Skripte werden auf diesem PC erstellt und die Anfrage bleibt hier.",
    ]))
}

fn off_note(feature: AiFeature, lang: Language) -> Option<&'static str> {
    let i18n = I18n::new(lang);
    match feature {
        AiFeature::Classify => Some(i18n.pick([
            "모델을 쓰지 않을 때는 규칙으로 분류합니다",
            "Rules classify when no model is used",
            "モデルを使わないときは、ルールで分類します",
            "不使用模型时，按规则进行分类",
            "Las reglas clasifican cuando no se usa ningún modelo",
            "Regeln klassifizieren, wenn kein Modell verwendet wird",
        ])),
        AiFeature::Script => Some(i18n.pick([
            "끄면 규칙 템플릿 스크립트를 씁니다",
            "When off, rule template scripts are used",
            "オフのときは、ルールテンプレートのスクリプトを使います",
            "关闭时使用规则模板脚本",
            "Cuando está desactivado, se usan scripts de plantilla de reglas",
            "Wenn aus, werden Skripte aus Regelvorlagen verwendet",
        ])),
        _ => None,
    }
}

/// Picks which connection an external route uses. Connections that cannot serve the
/// feature are listed but greyed out, with why.
fn connection_combo(
    ui: &mut egui::Ui,
    cfg: &mut AppConfig,
    feature: AiFeature,
    current: &str,
    lang: Language,
) -> bool {
    let text = cfg
        .ai
        .connection(current)
        .map(|c| c.name.clone())
        .unwrap_or_else(|| "?".to_string());
    let mut picked = None;
    let route = egui::ComboBox::from_id_salt(("ai_route", feature.label(lang)))
        .selected_text(text)
        .width(200.0)
        .show_ui(ui, |ui| {
            for c in &cfg.ai.connections {
                match feature.supported_by(&c.caps, lang) {
                    Ok(()) => {
                        if ui.selectable_label(c.id == current, &c.name).clicked() {
                            picked = Some(c.id.clone());
                        }
                    }
                    Err(why) => {
                        ui.add_enabled(
                            false,
                            egui::SelectableLabel::new(false, format!("{} — {}", c.name, why)),
                        )
                        .on_disabled_hover_text(I18n::new(lang).pick([
                            "[연결 시험]으로 다시 확인하거나 기능을 직접 켜세요.",
                            "Run [Test connection] or turn the feature on by hand.",
                            "[接続試験] で再度確認するか、機能を手動でオンにしてください。",
                            "请运行 [测试连接] 再次确认，或手动开启此功能。",
                            "Ejecute [Probar conexión] o active la función manualmente.",
                            "Führen Sie [Verbindung testen] aus oder schalten Sie die Funktion von Hand ein.",
                        ]));
                    }
                }
            }
        });
    ui_kit::name_if_empty(&route.response, feature.label(lang));
    match picked {
        Some(id) if id != current => {
            cfg.ai.set_route(feature, FeatureRoute::External(id));
            true
        }
        _ => false,
    }
}

/// Whether `host` is on the local network (a private, link-local or `.local` name):
/// still treated as external, but marked so the user sees why.
pub fn is_lan_host(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        return ip.is_private() || ip.is_link_local();
    }
    if let Ok(ip) = host.parse::<std::net::Ipv6Addr>() {
        let first = ip.segments()[0];
        return (first & 0xfe00) == 0xfc00 || (first & 0xffc0) == 0xfe80;
    }
    let host = host.to_ascii_lowercase();
    host.ends_with(".local") || host.ends_with(".lan") || host.ends_with(".home.arpa")
}

/// The chips after a connection's name: where requests go, the key, and a cut-off.
pub fn connection_chips(
    conn: &crate::config::ConnectionProfile,
    key: &KeyStatus,
    health: &ConnectionHealth,
    lang: Language,
) -> Vec<(Tone, String)> {
    let mut chips = Vec::new();
    let t = |texts: [&'static str; 6]| I18n::new(lang).pick(texts).to_string();
    if !conn.is_external() {
        chips.push((
            Tone::Neutral,
            t([
                "내 PC",
                "This PC",
                "この PC",
                "本机",
                "Este PC",
                "Dieser PC",
            ]),
        ));
    } else if is_lan_host(&conn.host()) {
        chips.push((
            Tone::Warning,
            t([
                "외부로 취급",
                "Treated as external",
                "外部として扱う",
                "按外部处理",
                "Tratado como externo",
                "Als extern behandelt",
            ]),
        ));
    } else {
        chips.push((
            Tone::Neutral,
            t([
                "외부 전송",
                "External",
                "外部送信",
                "外部传输",
                "Externo",
                "Extern",
            ]),
        ));
    }
    match key {
        KeyStatus::Stored => chips.push((
            Tone::Neutral,
            t([
                "키 저장됨",
                "Key stored",
                "キー保存済み",
                "密钥已保存",
                "Clave guardada",
                "Schlüssel gespeichert",
            ]),
        )),
        KeyStatus::FromEnv(_) => chips.push((
            Tone::Neutral,
            t([
                "환경 변수 키",
                "Key from environment",
                "環境変数のキー",
                "环境变量密钥",
                "Clave del entorno",
                "Schlüssel aus der Umgebung",
            ]),
        )),
        KeyStatus::SessionOnly(_) => chips.push((
            Tone::Warning,
            t([
                "키는 이번 실행만",
                "Key for this run only",
                "キーは今回の実行のみ",
                "密钥仅本次运行有效",
                "Clave solo para esta ejecución",
                "Schlüssel nur für diesen Lauf",
            ]),
        )),
        _ => {}
    }
    if health.disconnected_for(&conn.id, Instant::now()).is_some() {
        chips.push((
            Tone::Danger,
            t([
                "끊김",
                "Disconnected",
                "切断",
                "已断开",
                "Desconectado",
                "Getrennt",
            ]),
        ));
    }
    chips
}

/// One selectable row of the connection list.
fn connection_row(
    ui: &mut egui::Ui,
    selected: bool,
    name: &str,
    url: &str,
    chips: &[(Tone, String)],
) -> egui::Response {
    let p = ui_kit::Palette::of(ui);
    let frame = egui::Frame::none()
        .fill(if selected {
            p.bg_selected
        } else {
            egui::Color32::TRANSPARENT
        })
        .rounding(6.0)
        .inner_margin(egui::Margin::symmetric(8.0, 6.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(egui::RichText::new(name).strong().color(p.text));
                    ui.label(egui::RichText::new(url).small().monospace().color(p.text_3));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    for (tone, text) in chips.iter().rev() {
                        ui_kit::chip(ui, text.as_str(), *tone);
                    }
                });
            });
        });
    let row = ui.interact(
        frame.response.rect,
        ui.id().with(("ai_conn_row", name, url)),
        egui::Sense::click(),
    );
    ui_kit::speak_as(
        &row,
        egui::WidgetType::SelectableLabel,
        name,
        Some(selected),
    );
    row
}

/// Asks whether a key from the old settings, whose provider is not known, should be
/// used for the connection just added. It is never attached without a yes.
fn parked_key_offer_ui(ui: &mut egui::Ui, cfg: &mut AppConfig, lang: Language) -> bool {
    cfg.ai.drop_offer_for_keyed_connection();
    let Some(id) = cfg.ai.parked_key_offer.clone() else {
        return false;
    };
    let Some(conn) = cfg.ai.connection(&id).cloned() else {
        cfg.ai.parked_key_offer = None;
        return false;
    };
    let mut changed = false;
    let i18n = I18n::new(lang);
    egui::Frame::group(ui.style()).show(ui, |ui| {
        let name = conn.name.clone();
        let host = conn.host();
        ui.label(match lang {
            Language::Korean => format!(
                "이전 설정에 저장해 둔 API 키가 있습니다. 어느 서비스의 키인지 알 수 없습니다. 새 연결 '{name}' ({host})에 쓸까요?"
            ),
            Language::English => format!(
                "There is an API key saved from the old settings, for an unknown service. Use it for the new connection '{name}' ({host})?"
            ),
            Language::Japanese => format!(
                "以前の設定に保存された API キーがあります。どのサービスのキーかは分かりません。新しい接続 '{name}' ({host}) に使いますか？"
            ),
            Language::ChineseSimplified => format!(
                "旧设置中保存了一个 API 密钥，无法得知它属于哪个服务。要将它用于新连接 '{name}' ({host}) 吗？"
            ),
            Language::Spanish => format!(
                "Hay una clave de API guardada de los ajustes antiguos, de un servicio desconocido. ¿Usarla para la nueva conexión '{name}' ({host})?"
            ),
            Language::German => format!(
                "Es gibt einen API-Schlüssel aus den alten Einstellungen für einen unbekannten Dienst. Für die neue Verbindung '{name}' ({host}) verwenden?"
            ),
        });
        ui.horizontal(|ui| {
            if ui
                .button(i18n.pick([
                    "이 연결에 쓰기",
                    "Use it here",
                    "この接続に使う",
                    "用于此连接",
                    "Usarla aquí",
                    "Hier verwenden",
                ]))
                .clicked()
            {
                changed = cfg.adopt_parked_key(&id);
            }
            if ui
                .button(i18n.pick([
                    "쓰지 않기",
                    "Don't use it",
                    "使わない",
                    "不使用",
                    "No usarla",
                    "Nicht verwenden",
                ]))
                .clicked()
            {
                cfg.ai.decline_parked_key();
            }
        });
    });
    changed
}

/// Adds a connection. Only the very first connection (none before) is set to write
/// the scripts, and only if scripts were off; the returned notice says so, for the
/// status bar.
pub fn add_connection(
    cfg: &mut AppConfig,
    preset: ConnectionPreset,
    lang: Language,
) -> Option<String> {
    let first = cfg.ai.connections.is_empty();
    let id = cfg.ai.add_connection(preset);
    if !(first && cfg.ai.routes.script == FeatureRoute::Off) {
        return None;
    }
    let name = cfg
        .ai
        .connection(&id)
        .map(|c| c.name.clone())
        .unwrap_or_default();
    cfg.ai.routes.script = FeatureRoute::External(id);
    Some(match lang {
        Language::Korean => format!(
            "첫 AI 연결 '{name}'을(를) 스크립트 생성에 쓰도록 정했습니다. [AI 연결 설정]에서 바꿀 수 있습니다."
        ),
        Language::English => format!(
            "The first AI connection '{name}' now writes the scripts. Change it in [AI Connection Settings]."
        ),
        Language::Japanese => format!(
            "最初の AI 接続 '{name}' をスクリプト生成に使うように設定しました。[AI 接続設定] で変更できます。"
        ),
        Language::ChineseSimplified => format!(
            "已将第一个 AI 连接 '{name}' 设为用于生成脚本。可在 [AI 连接设置] 中更改。"
        ),
        Language::Spanish => format!(
            "La primera conexión de AI '{name}' ahora escribe los scripts. Cámbielo en [Ajustes de conexión de AI]."
        ),
        Language::German => format!(
            "Die erste AI-Verbindung '{name}' schreibt jetzt die Skripte. Ändern Sie das unter [AI-Verbindungseinstellungen]."
        ),
    })
}

/// Copies what a connection test found into the connection: the capabilities, and the
/// model the test used when the connection had none. Consent is never changed: a
/// successful test is not an agreement to send data.
pub fn apply_report(conn: &mut crate::config::ConnectionProfile, report: &TestReport) {
    conn.caps = report.caps.clone();
    if conn.model.trim().is_empty() && !report.model_used.is_empty() {
        conn.model = report.model_used.clone();
    }
}

fn thinking_label(t: ThinkingOff, lang: Language) -> &'static str {
    match t {
        ThinkingOff::None => I18n::new(lang).pick([
            "보내지 않음",
            "Not sent",
            "送信しない",
            "不发送",
            "No se envía",
            "Nicht gesendet",
        ]),
        // Request-body tokens, spelled the same in every language.
        ThinkingOff::ReasoningEffortNone => "reasoning_effort: none",
        ThinkingOff::ChatTemplateKwargs => "chat_template_kwargs.enable_thinking: false",
    }
}

fn report_ui(ui: &mut egui::Ui, report: &TestReport, lang: Language) {
    if report.auth_failed {
        ui_kit::toned(
            ui,
            I18n::new(lang).pick([
                "키 확인: 서버가 API 키를 거부했습니다.",
                "Check the API key: the server refused it.",
                "キーを確認してください: サーバーが API キーを拒否しました。",
                "请检查 API 密钥：服务器拒绝了该密钥。",
                "Compruebe la clave de API: el servidor la rechazó.",
                "Prüfen Sie den API-Schlüssel: Der Server hat ihn abgelehnt.",
            ]),
            Tone::Danger,
        );
    }
    egui::Grid::new("ai_test_report")
        .num_columns(2)
        .spacing([12.0, 4.0])
        .show(ui, |ui| {
            for (step, outcome) in &report.steps {
                let (tone, mark, text) = match outcome {
                    StepOutcome::Ok(t) => (Tone::Success, "✔", t.as_str()),
                    StepOutcome::Unsupported(t) => (Tone::Neutral, "–", t.as_str()),
                    StepOutcome::Rejected(t) => (Tone::Warning, "!", t.as_str()),
                    StepOutcome::Failed(t) => (Tone::Danger, "✖", t.as_str()),
                    StepOutcome::Skipped => (Tone::Neutral, "·", ""),
                };
                ui.horizontal(|ui| {
                    ui_kit::toned(ui, mark, tone);
                    ui.label(egui::RichText::new(step.label(lang)).small());
                });
                ui_kit::hint(ui, text);
                ui.end_row();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A connection in the list is one control, named after the connection, that says
    /// whether it is the selected one.
    #[test]
    fn a_connection_row_is_named_for_a_screen_reader() {
        use egui::accesskit::{Role, Toggled};
        let ctx = egui::Context::default();
        let heard = ui_kit::heard(&ctx, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                connection_row(ui, true, "Ollama", "http://127.0.0.1:11434", &[]);
                connection_row(ui, false, "OpenAI", "https://api.openai.com", &[]);
            });
        });
        assert_eq!(
            visible_sections(&I18n::new(Language::Korean), "모양"),
            vec![1]
        );
        assert_eq!(visible_sections(&I18n::new(Language::English), "").len(), 7);
        assert!(visible_sections(&I18n::new(Language::German), "kein-treffer").is_empty());
        for (name, on) in [("Ollama", Toggled::True), ("OpenAI", Toggled::False)] {
            assert!(
                heard.contains(&(Role::Button, name.to_string(), Some(on))),
                "{name}: {heard:?}"
            );
        }
    }
    use crate::ai_connection::TestStep;
    use crate::config::{ConnectionProfile, Language};

    /// Probe S9c: the "use the old key" question goes away as soon as the new
    /// connection has a key of its own, and stays while it has none.
    #[test]
    fn the_parked_key_offer_goes_away_once_the_connection_has_its_own_key() {
        let mut cfg = AppConfig::default();
        cfg.ai.legacy_key_parked = true;
        *cfg.ai.key_mut(crate::config::LEGACY_CONNECTION_ID) = "sk-parked-0123456789".into();
        let id = cfg.ai.add_connection(ConnectionPreset::Custom);
        let ctx = egui::Context::default();
        let frame = |cfg: &mut AppConfig| {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    parked_key_offer_ui(ui, cfg, Language::Korean);
                });
            });
        };
        frame(&mut cfg);
        assert_eq!(cfg.ai.parked_key_offer.as_deref(), Some(id.as_str()));
        *cfg.ai.key_mut(&id) = "sk-own-0123456789".into();
        frame(&mut cfg);
        assert_eq!(cfg.ai.parked_key_offer, None);
    }

    /// A window with a test of `id` in flight, started with the connection's settings.
    fn testing(cfg: &AppConfig, id: &str) -> (AiSettingsWindow, mpsc::Sender<TestReport>) {
        let (tx, rx) = mpsc::channel();
        let mut window = AiSettingsWindow::default();
        window.running.insert(
            id.to_string(),
            RunningTest {
                rx,
                settings: TestedSettings::of(cfg, id).unwrap(),
                lang: Language::Korean,
            },
        );
        (window, tx)
    }

    fn passing_report() -> TestReport {
        TestReport {
            steps: vec![(TestStep::Chat, StepOutcome::Ok("ok".into()))],
            caps: crate::ai_connection::Capabilities {
                chat: true,
                vision: true,
                tested: true,
                ..Default::default()
            },
            models: vec!["old-model".into()],
            model_used: "old-model".into(),
            auth_failed: false,
        }
    }

    fn knocked_out(id: &str) -> ConnectionHealth {
        let health = ConnectionHealth::default();
        for _ in 0..crate::ai_connection::FAILURES_TO_DISCONNECT {
            let _ = health.run(
                id,
                || Err::<(), _>(crate::ai_connection::AiError::Connect("down".into())),
                |_| {},
            );
        }
        assert!(health.disconnected_for(id, Instant::now()).is_some());
        health
    }

    #[test]
    fn a_test_result_counts_only_for_the_settings_it_tested() {
        type Edit = fn(&mut ConnectionProfile);
        let edits: [(&str, Edit); 8] = [
            ("url", |c| {
                c.base_url = "http://other.example:8080/v1".into()
            }),
            ("model", |c| c.model = "new-model".into()),
            ("model cleared", |c| c.model.clear()),
            ("preset", |c| c.preset = ConnectionPreset::Ollama),
            ("thinking", |c| {
                c.thinking_off = crate::ai_connection::ThinkingOff::ChatTemplateKwargs
            }),
            ("timeout", |c| c.timeout_secs += 5),
            ("caps", |c| c.caps.vision = !c.caps.vision),
            // The key lives beside the profile; see the test below.
            ("key", |_| {}),
        ];
        for (what, edit) in edits {
            let mut cfg = AppConfig::default();
            let id = cfg.ai.add_connection(ConnectionPreset::Custom);
            {
                let conn = cfg.ai.connection_mut(&id).unwrap();
                conn.base_url = "http://first.example:8080/v1".into();
                conn.model = "first-model".into();
            }
            let (mut window, tx) = testing(&cfg, &id);
            edit(cfg.ai.connection_mut(&id).unwrap());
            if what == "key" {
                *cfg.ai.key_mut(&id) = crate::secrets::SecretString::new("sk-new");
            }
            let before = cfg.ai.connection(&id).unwrap().clone();
            let health = knocked_out(&id);
            tx.send(passing_report()).unwrap();

            assert!(!window.poll_tests(&mut cfg, &health), "{what}");
            let after = cfg.ai.connection(&id).unwrap();
            assert_eq!(after.caps, before.caps, "{what}");
            assert_eq!(after.model, before.model, "{what}");
            assert!(window.running.is_empty(), "{what}");
            assert!(!window.reports.contains_key(&id), "{what}");
            assert!(
                health.disconnected_for(&id, Instant::now()).is_some(),
                "{what}: a stale result must not reconnect"
            );
            assert!(
                window.status.as_deref().unwrap().contains("버렸습니다"),
                "{what}"
            );
        }
    }

    #[test]
    fn a_test_result_for_unchanged_settings_is_applied() {
        let mut cfg = AppConfig::default();
        let id = cfg.ai.add_connection(ConnectionPreset::Custom);
        cfg.ai.connection_mut(&id).unwrap().base_url = "http://first.example:8080/v1".into();
        cfg.ai.connection_mut(&id).unwrap().model.clear();
        let (mut window, tx) = testing(&cfg, &id);
        let health = knocked_out(&id);
        tx.send(passing_report()).unwrap();

        assert!(window.poll_tests(&mut cfg, &health));
        let conn = cfg.ai.connection(&id).unwrap();
        assert!(conn.caps.chat && conn.caps.vision && conn.caps.tested);
        assert_eq!(conn.model, "old-model");
        assert!(window.reports.contains_key(&id));
        assert!(window.running.is_empty());
        assert!(window.status.is_none());
        assert!(health.disconnected_for(&id, Instant::now()).is_none());
    }

    /// The temperature is set for all connections, beside them: a test is of it too.
    #[test]
    fn a_test_result_is_dropped_when_the_temperature_it_sent_changed() {
        let mut cfg = AppConfig::default();
        let id = cfg.ai.add_connection(ConnectionPreset::Custom);
        cfg.ai.connection_mut(&id).unwrap().base_url = "http://first.example:8080/v1".into();
        assert!(cfg.ai.connection_target(&id).unwrap().temperature.is_some());
        let (mut window, tx) = testing(&cfg, &id);
        cfg.ai.temperature += 0.5;
        tx.send(passing_report()).unwrap();
        assert!(!window.poll_tests(&mut cfg, &knocked_out(&id)));
        assert!(!window.reports.contains_key(&id));
    }

    #[test]
    fn a_test_still_running_changes_nothing() {
        let mut cfg = AppConfig::default();
        let id = cfg.ai.add_connection(ConnectionPreset::Custom);
        let (mut window, _tx) = testing(&cfg, &id);
        assert!(!window.poll_tests(&mut cfg, &ConnectionHealth::default()));
        assert!(window.running.contains_key(&id));
    }

    fn why(segments: &[Segment<'_, RouteKind>], kind: RouteKind) -> Option<String> {
        segments
            .iter()
            .find(|s| s.value == kind)
            .and_then(|s| s.disabled_why.clone())
    }

    #[test]
    fn every_feature_can_use_the_local_model() {
        for feature in AiFeature::ALL {
            let segments = route_segments(feature, false, false, Language::Korean);
            assert_eq!(segments.len(), 3);
            assert_eq!(why(&segments, RouteKind::Off), None);
            assert_eq!(why(&segments, RouteKind::Local), None, "{feature:?}");
        }
    }

    #[test]
    fn the_local_note_says_what_each_feature_does_without_its_model() {
        assert!(local_note(AiFeature::Classify, Language::Korean)
            .unwrap()
            .contains("규칙으로 분류"));
        let script = local_note(AiFeature::Script, Language::Korean).unwrap();
        assert!(script.contains("규칙 템플릿으로 바꾸지 않음"), "{}", script);
        assert!(!script.contains("분류"), "{}", script);
        assert!(local_note(AiFeature::Script, Language::English)
            .unwrap()
            .contains("no rule template"));
        let vision = local_note(AiFeature::Vision, Language::Korean).unwrap();
        assert!(
            vision.contains("이미지 설명·이름 추천을 하지 않고"),
            "{}",
            vision
        );
        assert!(local_note(AiFeature::Vision, Language::English)
            .unwrap()
            .contains("no image is described"));
        assert_eq!(local_note(AiFeature::Embed, Language::Korean), None);
    }

    #[test]
    fn local_install_is_recommended_only_for_scripts_that_are_off_and_not_installed() {
        use crate::ai_runtime::LocalModel;
        use crate::llm::installer::FeatureStatus;
        let line = |status| LocalModelLine {
            model: LocalModel::Status(status),
            name: None,
            size: 1,
        };
        let missing = line(FeatureStatus::NotInstalled);
        let off = FeatureRoute::Off;
        let hint = local_first_hint(AiFeature::Script, &off, &missing, Language::Korean).unwrap();
        assert!(hint.contains("로컬 설치"), "{}", hint);
        assert!(
            local_first_hint(AiFeature::Script, &off, &missing, Language::English)
                .unwrap()
                .contains("install locally")
        );
        // A choice already made is not second-guessed.
        for route in [FeatureRoute::Local, FeatureRoute::External("c".into())] {
            assert_eq!(
                local_first_hint(AiFeature::Script, &route, &missing, Language::Korean),
                None
            );
        }
        assert_eq!(
            local_first_hint(
                AiFeature::Script,
                &off,
                &line(FeatureStatus::Installed),
                Language::Korean
            ),
            None
        );
        assert_eq!(
            local_first_hint(AiFeature::Classify, &off, &missing, Language::Korean),
            None
        );
    }

    #[test]
    fn a_connection_route_needs_a_connection_that_serves_the_feature() {
        let none = route_segments(AiFeature::Script, true, true, Language::Korean);
        assert!(why(&none, RouteKind::External)
            .unwrap()
            .contains("연결을 추가"));
        let unusable = route_segments(AiFeature::Script, false, true, Language::English);
        assert!(why(&unusable, RouteKind::External)
            .unwrap()
            .contains("Test connection"));
        let ok = route_segments(AiFeature::Script, false, false, Language::Korean);
        assert_eq!(why(&ok, RouteKind::External), None);
        // Search runs on this PC only.
        let embed = route_segments(AiFeature::Embed, false, false, Language::Korean);
        assert!(why(&embed, RouteKind::External)
            .unwrap()
            .contains("내 PC에서만"));
        assert_eq!(why(&embed, RouteKind::Local), None);
    }

    #[test]
    fn routes_map_to_their_kind_and_features_to_their_local_model() {
        assert_eq!(RouteKind::of(&FeatureRoute::Off), RouteKind::Off);
        assert_eq!(RouteKind::of(&FeatureRoute::Local), RouteKind::Local);
        assert_eq!(
            RouteKind::of(&FeatureRoute::External("a".into())),
            RouteKind::External
        );
        assert_eq!(local_feature(AiFeature::Classify), Some(Feature::Classify));
        assert_eq!(local_feature(AiFeature::Vision), Some(Feature::Vision));
        assert_eq!(local_feature(AiFeature::Script), Some(Feature::Script));
        assert_eq!(local_feature(AiFeature::Embed), None);
    }

    #[test]
    fn lan_hosts_are_told_apart_from_the_internet() {
        for lan in [
            "192.168.0.20",
            "10.1.2.3",
            "172.16.0.1",
            "169.254.1.1",
            "[fd00::1]",
            "fe80::1",
            "nas.local",
            "box.lan",
        ] {
            assert!(is_lan_host(lan), "{}", lan);
        }
        for wan in [
            "api.openai.com",
            "8.8.8.8",
            "2001:4860::8888",
            "localhost.example",
        ] {
            assert!(!is_lan_host(wan), "{}", wan);
        }
    }

    #[test]
    fn connection_chips_say_where_requests_go_and_about_the_key() {
        let health = ConnectionHealth::default();
        let mut lan = ConnectionProfile::from_preset("a".into(), ConnectionPreset::Ollama);
        lan.base_url = "http://192.168.0.20:11434/v1".into();
        assert_eq!(
            connection_chips(&lan, &KeyStatus::NoKey, &health, Language::Korean),
            [(Tone::Warning, "외부로 취급".to_string())]
        );
        let mut cloud = lan.clone();
        cloud.base_url = "https://api.openai.com/v1".into();
        assert_eq!(
            connection_chips(&cloud, &KeyStatus::Stored, &health, Language::Korean),
            [
                (Tone::Neutral, "외부 전송".to_string()),
                (Tone::Neutral, "키 저장됨".to_string())
            ]
        );
        let mut here = lan.clone();
        here.base_url = "http://127.0.0.1:11434/v1".into();
        assert_eq!(
            connection_chips(&here, &KeyStatus::NoKey, &health, Language::English),
            [(Tone::Neutral, "This PC".to_string())]
        );
    }
}
