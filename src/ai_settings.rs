//! The "AI Connection Settings" window: connections, connection tests, consent and which
//! connection each AI feature uses.

use crate::ai_connection::{
    test_connection, AiFeature, ConnectionHealth, OpenAiCompatClient, StepOutcome, TestReport,
    ThinkingOff,
};
use crate::ai_runtime::{LocalModelLine, ModelInstallerHub};
use crate::config::{AppConfig, ConnectionPreset, FeatureRoute, KeyStatus};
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
    is_ko: bool,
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

#[derive(Default)]
pub struct AiSettingsWindow {
    pub open: bool,
    add_preset: Option<ConnectionPreset>,
    running: HashMap<String, RunningTest>,
    reports: HashMap<String, TestReport>,
    status: Option<String>,
    unsaved: bool,
    /// A message for the app's status bar; the app takes it.
    pub notice: Option<String>,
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
    pub fn start_test(&mut self, cfg: &AppConfig, id: &str, is_ko: bool) {
        let (Some(target), Some(settings)) =
            (cfg.ai.connection_target(id), TestedSettings::of(cfg, id))
        else {
            return;
        };
        if let Some(problem) = crate::ai_connection::base_url_problem(&target.base_url, is_ko) {
            self.notice = Some(problem);
            return;
        }
        let (tx, rx) = mpsc::channel();
        let started = RunningTest {
            rx,
            settings,
            is_ko,
        };
        std::thread::spawn(move || {
            let _ = tx.send(test_connection(&OpenAiCompatClient::new(target), is_ko));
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
                self.status = Some(if started.is_ko {
                    "시험하는 동안 연결 설정(URL, 모델, 키 등)이 바뀌어 그 결과는 버렸습니다. 다시 시험하세요."
                        .to_string()
                } else {
                    "The connection settings (URL, model, key, ...) changed during the test, so its result was discarded. Test again."
                        .to_string()
                });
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

    pub fn render(
        &mut self,
        ctx: &egui::Context,
        cfg: &mut AppConfig,
        health: &ConnectionHealth,
        hub: &mut ModelInstallerHub,
        is_ko: bool,
        inert: bool,
    ) {
        if !self.open {
            return;
        }
        self.unsaved |= self.poll_tests(cfg, health);
        if !self.running.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        let mut open = self.open;
        let mut save = false;
        egui::Window::new(if is_ko {
            "AI 연결 설정"
        } else {
            "AI Connection Settings"
        })
        .open(&mut open)
        .default_width(960.0)
        .enabled(!inert)
        .show(ctx, |ui| {
            // The footer with [Save] stays in view; the two columns scroll.
            let height = (ctx.screen_rect().height() - 200.0).max(240.0);
            egui::ScrollArea::vertical()
                .max_height(height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.columns(2, |cols| {
                        self.unsaved |= self.features_ui(&mut cols[0], cfg, hub, is_ko);
                        self.unsaved |= self.connections_ui(&mut cols[1], cfg, health, is_ko);
                    });
                });
            ui.add_space(8.0);
            ui.separator();
            ui.horizontal(|ui| {
                ui_kit::hint(
                    ui,
                    if is_ko {
                        "API 키는 설정 파일에 남기지 않습니다"
                    } else {
                        "API keys are never written to the settings file"
                    },
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui_kit::primary_button(ui, true, if is_ko { "저장" } else { "Save" })
                        .clicked()
                    {
                        save = true;
                    }
                    if self.unsaved {
                        ui_kit::hint(
                            ui,
                            if is_ko {
                                "저장 안 된 변경이 있습니다 (창을 닫으면 저장)"
                            } else {
                                "Unsaved changes (saved when the window closes)"
                            },
                        );
                    } else if let Some(s) = &self.status {
                        ui_kit::hint(ui, s.as_str());
                    }
                });
            });
        });
        // Closing the window keeps the changes.
        if save || (self.open && !open) {
            self.status = Some(match cfg.save() {
                Ok(()) => {
                    self.unsaved = false;
                    (if is_ko {
                        "저장했습니다."
                    } else {
                        "Saved."
                    })
                    .to_string()
                }
                Err(e) => e,
            });
        }
        self.open = open;
    }

    /// The left column: per feature, off, the built-in local model or a connection.
    fn features_ui(
        &mut self,
        ui: &mut egui::Ui,
        cfg: &mut AppConfig,
        hub: &mut ModelInstallerHub,
        is_ko: bool,
    ) -> bool {
        let mut changed = false;
        ui_kit::title(
            ui,
            if is_ko { "AI 기능" } else { "AI features" },
            Some(if is_ko {
                "기능마다 끔, 로컬 모델, 외부 연결 중 하나를 고릅니다. 새로 설치하면 모두 꺼진 상태로 시작합니다."
            } else {
                "Pick off, the local model or a connection for each feature. A new install starts with all of them off."
            }),
        );
        ui.add_space(8.0);
        ui_kit::card(ui, |ui| {
            for (i, feature) in AiFeature::ALL.into_iter().enumerate() {
                if i > 0 {
                    ui.separator();
                }
                changed |= self.feature_row(ui, cfg, hub, feature, is_ko);
            }
        });
        ui.add_space(8.0);
        ui_kit::card(ui, |ui| {
            changed |= ui
                .checkbox(
                    &mut cfg.ai.block_outside_workspace,
                    if is_ko {
                        "현재 작업 폴더 밖의 경로는 AI가 다루지 않기"
                    } else {
                        "Keep the AI to paths inside the active folder"
                    },
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut cfg.ai.script_execution_experimental,
                    if is_ko {
                        "🧪 승인한 스크립트 실행 (실험 기능)"
                    } else {
                        "🧪 Run approved scripts (experimental)"
                    },
                )
                .changed();
            ui.label(
                egui::RichText::new(if is_ko {
                    "끄면 AI가 JSON 작업 계획(폴더 만들기·이동·이름 바꾸기·복사·휴지통)을 쓰고 앱이 직접 실행합니다. 켜면 스크립트를 씁니다."
                } else {
                    "Off: the AI writes a JSON plan (make folder, move, rename, copy, trash) that the app runs itself. On: it writes scripts."
                })
                .small()
                .weak(),
            );
            // Until runs are put in a Windows job object, `taskkill /T` can miss
            // processes a script started detached.
            ui.label(
                egui::RichText::new(if is_ko {
                    "Windows에서는 중지하거나 시간 제한에 걸린 뒤에도 스크립트가 시작한 하위 프로세스가 남을 수 있습니다."
                } else {
                    "On Windows, processes a script started may keep running after it is stopped or times out."
                })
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
        is_ko: bool,
    ) -> bool {
        let mut changed = false;
        let i18n = crate::i18n::I18n::new(cfg.language);
        let current = cfg.ai.route(feature).clone();
        let kind = RouteKind::of(&current);
        let usable: Vec<String> = cfg
            .ai
            .connections
            .iter()
            .filter(|c| feature.supported_by(&c.caps, is_ko).is_ok())
            .map(|c| c.id.clone())
            .collect();
        ui.horizontal(|ui| {
            ui.strong(feature.label(is_ko));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // Right to left: the last segment is added first.
                let mut segments = route_segments(
                    feature,
                    cfg.ai.connections.is_empty(),
                    usable.is_empty(),
                    is_ko,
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
                changed |= connection_combo(ui, cfg, feature, id, is_ko);
                if let Some((_, line)) = &local {
                    ui_kit::hint(
                        ui,
                        if is_ko {
                            format!(
                                "로컬 모델: {} (약 {})",
                                line.chip(true).1,
                                installer::gb(line.size)
                            )
                        } else {
                            format!(
                                "Local model: {} (about {})",
                                line.chip(false).1,
                                installer::gb(line.size)
                            )
                        },
                    );
                }
            }
            (_, Some((f, line))) => {
                let (tone, text) = line.chip(is_ko);
                ui_kit::chip(ui, text, tone);
                ui_kit::hint(ui, line.detail(is_ko));
                if line.can_install() && ui.link(if is_ko { "설치…" } else { "Install…" }).clicked()
                {
                    hub.ask_install(*f);
                }
                if let Some(hint) = local_first_hint(feature, &current, line, is_ko) {
                    ui_kit::hint(ui, hint);
                }
            }
            (_, None) => {
                ui_kit::hint(
                    ui,
                    if is_ko {
                        "이 기능은 아직 앱에 없습니다. 생기면 여기서 켤 수 있습니다."
                    } else {
                        "This feature is not in the app yet. It can be turned on here once it is."
                    },
                );
            }
        });
        let note = match current {
            FeatureRoute::Off => off_note(feature, is_ko),
            FeatureRoute::Local => local_note(feature, is_ko),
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
        is_ko: bool,
    ) -> bool {
        let mut changed = false;
        ui.horizontal(|ui| {
            ui_kit::title(ui, if is_ko { "연결" } else { "Connections" }, None);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let preset = *self.add_preset.get_or_insert(ConnectionPreset::Ollama);
                if ui
                    .button(if is_ko {
                        "+ 연결 추가"
                    } else {
                        "+ Add connection"
                    })
                    .clicked()
                {
                    if let Some(notice) = add_connection(cfg, preset, is_ko) {
                        self.notice = Some(notice);
                    }
                    self.selected = cfg.ai.connections.last().map(|c| c.id.clone());
                    changed = true;
                }
                let preset = self.add_preset.get_or_insert(ConnectionPreset::Ollama);
                let preset_name = if is_ko { "프리셋" } else { "Preset" };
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
            if is_ko {
                "OpenAI 호환 주소라면 Ollama, LM Studio, llama-server, 클라우드 서비스를 모두 쓸 수 있습니다."
            } else {
                "Any OpenAI-compatible address works: Ollama, LM Studio, llama-server or a cloud service."
            },
        );
        ui.add_space(8.0);
        changed |= parked_key_offer_ui(ui, cfg, is_ko);

        let ids: Vec<String> = cfg.ai.connections.iter().map(|c| c.id.clone()).collect();
        if !self.selected.as_ref().is_some_and(|s| ids.contains(s)) {
            self.selected = ids.first().cloned();
        }
        if ids.is_empty() {
            ui_kit::card(ui, |ui| {
                ui_kit::hint(
                    ui,
                    if is_ko {
                        "연결이 없습니다. 위에서 종류를 고르고 [+ 연결 추가]를 누르세요."
                    } else {
                        "No connections yet. Pick a kind above and press [+ Add connection]."
                    },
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
                let chips = connection_chips(conn, cfg.ai.key_status(id), health, is_ko);
                if connection_row(ui, on, &conn.name, &conn.base_url, &chips).clicked() {
                    self.selected = Some(id.clone());
                }
            }
            let Some(id) = self.selected.clone() else {
                return;
            };
            ui.separator();
            changed |= self.editor_ui(ui, cfg, health, &id, &mut test, &mut remove, is_ko);
        });
        if let Some(report) = self.selected.as_ref().and_then(|id| self.reports.get(id)) {
            ui.add_space(8.0);
            ui_kit::card(ui, |ui| {
                ui.strong(if is_ko {
                    "연결 시험 결과"
                } else {
                    "Connection test results"
                });
                report_ui(ui, report, is_ko);
            });
        }

        if let Some(id) = test {
            self.start_test(cfg, &id, is_ko);
        }
        if let Some(id) = remove {
            self.reports.remove(&id);
            self.running.remove(&id);
            health.reconnect(&id);
            if let Err(e) = cfg.remove_connection(&id) {
                self.status = Some(if is_ko {
                    format!("연결은 지웠지만 키 저장소의 키는 지우지 못했습니다(다음 실행 때 다시 지웁니다): {}", e)
                } else {
                    format!("Removed, but the stored key could not be deleted (retried on the next start): {}", e)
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
        is_ko: bool,
    ) -> bool {
        let mut changed = false;
        let key_notice = cfg.ai.key_notice_for(id, is_ko);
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
                ui.label(if is_ko { "프리셋" } else { "Preset" });
                ui.label(c.preset.label());
                ui.end_row();
                let name = if is_ko { "이름" } else { "Name" };
                let name_label = ui.label(name);
                changed |=
                    ui_kit::labelled_by(ui.text_edit_singleline(&mut c.name), name_label.id, name)
                        .changed();
                ui.end_row();
                let address = if is_ko { "주소" } else { "Address" };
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
                let model_name = if is_ko { "모델 이름" } else { "Model" };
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
                let timeout = if is_ko {
                    "시간 제한(초)"
                } else {
                    "Timeout (s)"
                };
                let timeout_label = ui.label(timeout);
                changed |= ui_kit::labelled_by(
                    ui.add(egui::DragValue::new(&mut c.timeout_secs).range(5..=600)),
                    timeout_label.id,
                    timeout,
                )
                .changed();
                ui.end_row();
                let thinking = if is_ko {
                    "생각 끄기"
                } else {
                    "Thinking off"
                };
                let thinking_label_widget = ui.label(thinking);
                let thinking_box = egui::ComboBox::from_id_salt(("ai_thinking", id))
                    .selected_text(thinking_label(c.thinking_off, is_ko))
                    .show_ui(ui, |ui| {
                        for t in [
                            ThinkingOff::None,
                            ThinkingOff::ReasoningEffortNone,
                            ThinkingOff::ChatTemplateKwargs,
                        ] {
                            changed |= ui
                                .selectable_value(&mut c.thinking_off, t, thinking_label(t, is_ko))
                                .changed();
                        }
                    });
                let _ =
                    ui_kit::labelled_by(thinking_box.response, thinking_label_widget.id, thinking);
                ui.end_row();
            });
        if let Some(problem) = crate::ai_connection::base_url_problem(&c.base_url, is_ko) {
            ui_kit::toned(ui, problem, Tone::Danger);
        } else if c.is_external() {
            ui_kit::hint(
                ui,
                if is_ko {
                    "이 PC 밖의 주소는(LAN 주소도) 외부 연결로 다룹니다. 처음 보낼 때 무엇을 보내는지 먼저 보여 줍니다."
                } else {
                    "Any address off this PC (LAN too) is treated as external. The first send shows what is sent."
                },
            );
        } else {
            ui_kit::hint(
                ui,
                if is_ko {
                    "내 PC의 서버라도 그 서버가 클라우드로 다시 보낼 수 있습니다."
                } else {
                    "A server on this PC may still forward requests to a cloud service."
                },
            );
        }
        if let Some(note) = c.preset.note(is_ko) {
            ui_kit::hint(ui, note);
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(if is_ko { "기능:" } else { "Features:" });
            changed |= ui
                .checkbox(&mut c.caps.chat, if is_ko { "대화" } else { "Chat" })
                .changed();
            changed |= ui
                .checkbox(&mut c.caps.vision, if is_ko { "이미지" } else { "Images" })
                .changed();
            changed |= ui
                .checkbox(
                    &mut c.caps.embeddings,
                    if is_ko { "임베딩" } else { "Embeddings" },
                )
                .changed();
            changed |= ui.checkbox(&mut c.caps.systemone, "/systemone").changed();
            if let Some(dim) = c.caps.embedding_dim {
                ui_kit::hint(ui, format!("dim {}", dim));
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(if is_ko {
                "보내기 동의:"
            } else {
                "Agreed to send:"
            });
            if crate::ai_connection::base_url_problem(&c.base_url, is_ko).is_some() {
                ui_kit::hint(
                    ui,
                    if is_ko {
                        "주소를 고친 뒤에 묻습니다"
                    } else {
                        "asked after the address is fixed"
                    },
                );
                return;
            }
            if !c.is_external() {
                ui_kit::hint(
                    ui,
                    if is_ko {
                        "내 PC의 서버라 묻지 않습니다"
                    } else {
                        "not asked for a server on this PC"
                    },
                );
                return;
            }
            ui_kit::hint(ui, format!("({})", c.origin()));
            for f in AiFeature::ALL {
                let mut on = c.consent_given(f);
                let what = if is_ko {
                    format!(
                        "보내는 정보: {} → '{}' ({})",
                        f.sent_fields(true),
                        c.name,
                        c.host()
                    )
                } else {
                    format!(
                        "Sent: {} → '{}' ({})",
                        f.sent_fields(false),
                        c.name,
                        c.host()
                    )
                };
                if ui
                    .checkbox(&mut on, f.label(is_ko))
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
                        if is_ko {
                            "보내는 정보가 바뀌어 다시 동의가 필요합니다"
                        } else {
                            "What is sent has changed: agree again to allow it"
                        },
                    );
                }
            }
        });

        ui.horizontal(|ui| {
            let key_name = if is_ko { "API 키" } else { "API key" };
            let key_label = ui.label(key_name);
            changed |= ui_kit::labelled_by(
                ui.add(
                    egui::TextEdit::singleline(cfg.ai.key_mut(id))
                        .password(true)
                        .hint_text(if conn.preset.needs_key() {
                            ""
                        } else if is_ko {
                            "필요 없으면 비워 두세요"
                        } else {
                            "Leave empty if not needed"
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
                    if is_ko {
                        "키를 넣으면 운영체제의 자격 증명 저장소에 저장합니다"
                    } else {
                        "A key is kept in the system's credential store"
                    },
                );
            }
        }

        if let Some(left) = health.disconnected_for(id, Instant::now()) {
            ui.horizontal(|ui| {
                ui_kit::toned(
                    ui,
                    if is_ko {
                        format!("끊김 ({}초 남음)", left.as_secs())
                    } else {
                        format!("Disconnected ({} s left)", left.as_secs())
                    },
                    Tone::Danger,
                );
                if ui
                    .button(if is_ko { "다시 연결" } else { "Reconnect" })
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
                    egui::Button::new(if is_ko {
                        "연결 시험"
                    } else {
                        "Test connection"
                    }),
                )
                .clicked()
            {
                *test = Some(id.to_string());
            }
            if running {
                ui.spinner();
            }
            if ui
                .button(if is_ko {
                    "연결 삭제"
                } else {
                    "Remove connection"
                })
                .clicked()
            {
                *remove = Some(id.to_string());
            }
        });
        ui_kit::hint(
            ui,
            if is_ko {
                "연결 시험은 정해진 시험 문장과 1×1 이미지만 보냅니다(파일 정보는 보내지 않음)."
            } else {
                "The test sends only a fixed test sentence and a 1×1 image (no file data)."
            },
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
    is_ko: bool,
) -> Vec<Segment<'static, RouteKind>> {
    let planned = |ko: &str, en: &str| Some(if is_ko { ko } else { en }.to_string());
    let local_why = None;
    let external_why = if feature == AiFeature::Embed {
        planned(
            "검색은 내 PC에서만 실행됩니다",
            "Search runs on this PC only",
        )
    } else if no_connections {
        planned(
            "먼저 오른쪽에서 연결을 추가하세요",
            "Add a connection on the right first",
        )
    } else if none_usable {
        planned(
            "이 기능을 지원하는 연결이 없습니다. [연결 시험]으로 다시 확인하세요.",
            "No connection supports this feature. Run [Test connection] to check again.",
        )
    } else {
        None
    };
    vec![
        Segment {
            value: RouteKind::External,
            label: if is_ko { "외부 연결" } else { "Connection" },
            disabled_why: external_why,
        },
        Segment {
            value: RouteKind::Local,
            label: if is_ko { "로컬" } else { "Local" },
            disabled_why: local_why,
        },
        Segment {
            value: RouteKind::Off,
            label: if is_ko { "끔" } else { "Off" },
            disabled_why: None,
        },
    ]
}

/// What a feature does when it is off.
/// What the Local route does while its model cannot answer.
fn local_note(feature: AiFeature, is_ko: bool) -> Option<&'static str> {
    match (feature, is_ko) {
        (AiFeature::Classify, true) => Some("모델이 없거나 준비 중이면 규칙으로 분류합니다"),
        (AiFeature::Classify, false) => {
            Some("Rules classify while the model is missing or getting ready")
        }
        (AiFeature::Script, true) => Some(
            "모델이 없거나 준비 중이면 스크립트를 만들지 않고 알려 줍니다 (규칙 템플릿으로 바꾸지 않음)",
        ),
        (AiFeature::Script, false) => Some(
            "While the model is missing or getting ready, no script is made and you are told (no rule template instead)",
        ),
        (AiFeature::Vision, true) => Some(
            "모델이 없거나 준비 중이면 이미지 설명·이름 추천을 하지 않고 알려 줍니다",
        ),
        (AiFeature::Vision, false) => Some(
            "While the model is missing or getting ready, no image is described or named and you are told",
        ),
        _ => None,
    }
}

/// For a script feature that is off and whose local model is not installed: the
/// local install is recommended first. A route already set is left alone.
fn local_first_hint(
    feature: AiFeature,
    route: &FeatureRoute,
    line: &LocalModelLine,
    is_ko: bool,
) -> Option<&'static str> {
    if feature != AiFeature::Script || *route != FeatureRoute::Off || !line.can_install() {
        return None;
    }
    Some(if is_ko {
        "권장: 로컬 설치. 스크립트를 내 PC에서 만들고 요청을 밖으로 보내지 않습니다."
    } else {
        "Recommended: install locally. Scripts are made on this PC and the request stays here."
    })
}

fn off_note(feature: AiFeature, is_ko: bool) -> Option<&'static str> {
    match (feature, is_ko) {
        (AiFeature::Classify, true) => Some("모델을 쓰지 않을 때는 규칙으로 분류합니다"),
        (AiFeature::Classify, false) => Some("Rules classify when no model is used"),
        (AiFeature::Script, true) => Some("끄면 규칙 템플릿 스크립트를 씁니다"),
        (AiFeature::Script, false) => Some("When off, rule template scripts are used"),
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
    is_ko: bool,
) -> bool {
    let text = cfg
        .ai
        .connection(current)
        .map(|c| c.name.clone())
        .unwrap_or_else(|| "?".to_string());
    let mut picked = None;
    let route = egui::ComboBox::from_id_salt(("ai_route", feature.label(false)))
        .selected_text(text)
        .width(200.0)
        .show_ui(ui, |ui| {
            for c in &cfg.ai.connections {
                match feature.supported_by(&c.caps, is_ko) {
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
                        .on_disabled_hover_text(if is_ko {
                            "[연결 시험]으로 다시 확인하거나 기능을 직접 켜세요."
                        } else {
                            "Run [Test connection] or turn the feature on by hand."
                        });
                    }
                }
            }
        });
    ui_kit::name_if_empty(&route.response, feature.label(is_ko));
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
    is_ko: bool,
) -> Vec<(Tone, String)> {
    let mut chips = Vec::new();
    let t = |ko: &str, en: &str| if is_ko { ko } else { en }.to_string();
    if !conn.is_external() {
        chips.push((Tone::Neutral, t("내 PC", "This PC")));
    } else if is_lan_host(&conn.host()) {
        chips.push((Tone::Warning, t("외부로 취급", "Treated as external")));
    } else {
        chips.push((Tone::Neutral, t("외부 전송", "External")));
    }
    match key {
        KeyStatus::Stored => chips.push((Tone::Neutral, t("키 저장됨", "Key stored"))),
        KeyStatus::FromEnv(_) => {
            chips.push((Tone::Neutral, t("환경 변수 키", "Key from environment")))
        }
        KeyStatus::SessionOnly(_) => chips.push((
            Tone::Warning,
            t("키는 이번 실행만", "Key for this run only"),
        )),
        _ => {}
    }
    if health.disconnected_for(&conn.id, Instant::now()).is_some() {
        chips.push((Tone::Danger, t("끊김", "Disconnected")));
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
fn parked_key_offer_ui(ui: &mut egui::Ui, cfg: &mut AppConfig, is_ko: bool) -> bool {
    cfg.ai.drop_offer_for_keyed_connection();
    let Some(id) = cfg.ai.parked_key_offer.clone() else {
        return false;
    };
    let Some(conn) = cfg.ai.connection(&id).cloned() else {
        cfg.ai.parked_key_offer = None;
        return false;
    };
    let mut changed = false;
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.label(if is_ko {
            format!(
                "이전 설정에 저장해 둔 API 키가 있습니다. 어느 서비스의 키인지 알 수 없습니다. 새 연결 '{}' ({})에 쓸까요?",
                conn.name,
                conn.host()
            )
        } else {
            format!(
                "There is an API key saved from the old settings, for an unknown service. Use it for the new connection '{}' ({})?",
                conn.name,
                conn.host()
            )
        });
        ui.horizontal(|ui| {
            if ui
                .button(if is_ko { "이 연결에 쓰기" } else { "Use it here" })
                .clicked()
            {
                changed = cfg.adopt_parked_key(&id);
            }
            if ui
                .button(if is_ko { "쓰지 않기" } else { "Don't use it" })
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
    is_ko: bool,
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
    Some(if is_ko {
        format!("첫 AI 연결 '{}'을(를) 스크립트 생성에 쓰도록 정했습니다. [AI 연결 설정]에서 바꿀 수 있습니다.", name)
    } else {
        format!("The first AI connection '{}' now writes the scripts. Change it in [AI Connection Settings].", name)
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

fn thinking_label(t: ThinkingOff, is_ko: bool) -> &'static str {
    match (t, is_ko) {
        (ThinkingOff::None, true) => "보내지 않음",
        (ThinkingOff::None, false) => "Not sent",
        (ThinkingOff::ReasoningEffortNone, _) => "reasoning_effort: none",
        (ThinkingOff::ChatTemplateKwargs, _) => "chat_template_kwargs.enable_thinking: false",
    }
}

fn report_ui(ui: &mut egui::Ui, report: &TestReport, is_ko: bool) {
    if report.auth_failed {
        ui_kit::toned(
            ui,
            if is_ko {
                "키 확인: 서버가 API 키를 거부했습니다."
            } else {
                "Check the API key: the server refused it."
            },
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
                    ui.label(egui::RichText::new(step.label(is_ko)).small());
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
        for (name, on) in [("Ollama", Toggled::True), ("OpenAI", Toggled::False)] {
            assert!(
                heard.contains(&(Role::Button, name.to_string(), Some(on))),
                "{name}: {heard:?}"
            );
        }
    }
    use crate::ai_connection::TestStep;
    use crate::config::ConnectionProfile;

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
                    parked_key_offer_ui(ui, cfg, true);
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
                is_ko: true,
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
            let segments = route_segments(feature, false, false, true);
            assert_eq!(segments.len(), 3);
            assert_eq!(why(&segments, RouteKind::Off), None);
            assert_eq!(why(&segments, RouteKind::Local), None, "{:?}", feature);
        }
    }

    #[test]
    fn the_local_note_says_what_each_feature_does_without_its_model() {
        assert!(local_note(AiFeature::Classify, true)
            .unwrap()
            .contains("규칙으로 분류"));
        let script = local_note(AiFeature::Script, true).unwrap();
        assert!(script.contains("규칙 템플릿으로 바꾸지 않음"), "{}", script);
        assert!(!script.contains("분류"), "{}", script);
        assert!(local_note(AiFeature::Script, false)
            .unwrap()
            .contains("no rule template"));
        let vision = local_note(AiFeature::Vision, true).unwrap();
        assert!(
            vision.contains("이미지 설명·이름 추천을 하지 않고"),
            "{}",
            vision
        );
        assert!(local_note(AiFeature::Vision, false)
            .unwrap()
            .contains("no image is described"));
        assert_eq!(local_note(AiFeature::Embed, true), None);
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
        let hint = local_first_hint(AiFeature::Script, &off, &missing, true).unwrap();
        assert!(hint.contains("로컬 설치"), "{}", hint);
        assert!(local_first_hint(AiFeature::Script, &off, &missing, false)
            .unwrap()
            .contains("install locally"));
        // A choice already made is not second-guessed.
        for route in [FeatureRoute::Local, FeatureRoute::External("c".into())] {
            assert_eq!(
                local_first_hint(AiFeature::Script, &route, &missing, true),
                None
            );
        }
        assert_eq!(
            local_first_hint(
                AiFeature::Script,
                &off,
                &line(FeatureStatus::Installed),
                true
            ),
            None
        );
        assert_eq!(
            local_first_hint(AiFeature::Classify, &off, &missing, true),
            None
        );
    }

    #[test]
    fn a_connection_route_needs_a_connection_that_serves_the_feature() {
        let none = route_segments(AiFeature::Script, true, true, true);
        assert!(why(&none, RouteKind::External)
            .unwrap()
            .contains("연결을 추가"));
        let unusable = route_segments(AiFeature::Script, false, true, false);
        assert!(why(&unusable, RouteKind::External)
            .unwrap()
            .contains("Test connection"));
        let ok = route_segments(AiFeature::Script, false, false, true);
        assert_eq!(why(&ok, RouteKind::External), None);
        // Search runs on this PC only.
        let embed = route_segments(AiFeature::Embed, false, false, true);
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
            connection_chips(&lan, &KeyStatus::NoKey, &health, true),
            [(Tone::Warning, "외부로 취급".to_string())]
        );
        let mut cloud = lan.clone();
        cloud.base_url = "https://api.openai.com/v1".into();
        assert_eq!(
            connection_chips(&cloud, &KeyStatus::Stored, &health, true),
            [
                (Tone::Neutral, "외부 전송".to_string()),
                (Tone::Neutral, "키 저장됨".to_string())
            ]
        );
        let mut here = lan.clone();
        here.base_url = "http://127.0.0.1:11434/v1".into();
        assert_eq!(
            connection_chips(&here, &KeyStatus::NoKey, &health, false),
            [(Tone::Neutral, "This PC".to_string())]
        );
    }
}
