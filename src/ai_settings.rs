//! The "AI Connection Settings" window: connections, connection tests, consent and which
//! connection each AI feature uses.

use crate::ai_connection::{
    test_connection, AiFeature, ConnectionHealth, OpenAiCompatClient, StepOutcome, TestReport,
    ThinkingOff,
};
use crate::config::{AppConfig, ConnectionPreset, FeatureRoute};
use eframe::egui;
use std::collections::HashMap;
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct AiSettingsWindow {
    pub open: bool,
    add_preset: Option<ConnectionPreset>,
    running: HashMap<String, mpsc::Receiver<TestReport>>,
    reports: HashMap<String, TestReport>,
    status: Option<String>,
    unsaved: bool,
    /// A message for the app's status bar; the app takes it.
    pub notice: Option<String>,
}

impl AiSettingsWindow {
    /// Starts a connection test of `id` on a worker thread.
    /// Only called when the user presses the test button: nothing tests a connection
    /// on its own, and a test sends only a fixed sample (never user data) and is never
    /// recorded as consent.
    pub fn start_test(&mut self, cfg: &AppConfig, id: &str, is_ko: bool) {
        let Some(target) = cfg.ai.connection_target(id) else {
            return;
        };
        if let Some(problem) = crate::ai_connection::base_url_problem(&target.base_url, is_ko) {
            self.notice = Some(problem);
            return;
        }
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(test_connection(&OpenAiCompatClient::new(target), is_ko));
        });
        self.running.insert(id.to_string(), rx);
    }

    /// Applies finished connection tests to the config. Returns `true` if it changed.
    pub fn poll_tests(&mut self, cfg: &mut AppConfig, health: &ConnectionHealth) -> bool {
        let done: Vec<(String, TestReport)> = self
            .running
            .iter()
            .filter_map(|(id, rx)| rx.try_recv().ok().map(|r| (id.clone(), r)))
            .collect();
        let mut changed = false;
        for (id, report) in done {
            self.running.remove(&id);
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
        is_ko: bool,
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
        .default_width(560.0)
        .vscroll(true)
        .show(ctx, |ui| {
            self.unsaved |= self.routes_ui(ui, cfg, is_ko);
            ui.separator();
            self.unsaved |= self.connections_ui(ui, cfg, health, is_ko);
            ui.separator();
            self.unsaved |= ui
                .checkbox(
                    &mut cfg.ai.block_outside_workspace,
                    if is_ko {
                        "🛡 현재 작업 폴더 외부 경로 접근 차단 정책"
                    } else {
                        "🛡 Block paths outside active directory"
                    },
                )
                .changed();
            ui.horizontal(|ui| {
                if ui.button(if is_ko { "저장" } else { "Save" }).clicked() {
                    save = true;
                }
                if self.unsaved {
                    ui.small(if is_ko {
                        "저장 안 된 변경이 있습니다 (창을 닫으면 저장)"
                    } else {
                        "Unsaved changes (saved when the window closes)"
                    });
                } else if let Some(s) = &self.status {
                    ui.small(s);
                }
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

    fn routes_ui(&mut self, ui: &mut egui::Ui, cfg: &mut AppConfig, is_ko: bool) -> bool {
        let mut changed = false;
        ui.strong(if is_ko {
            "기능별로 쓸 연결"
        } else {
            "Connection per feature"
        });
        egui::Grid::new("ai_routes").num_columns(2).show(ui, |ui| {
            for feature in AiFeature::ALL {
                ui.label(feature.label(is_ko));
                let current = cfg.ai.route(feature).clone();
                let off_label = match (feature, is_ko) {
                    (AiFeature::Script, true) => "규칙 템플릿 스크립트 (AI 없음)",
                    (AiFeature::Script, false) => "Rule template script (no AI)",
                    (_, true) => "끔",
                    (_, false) => "Off",
                };
                let local_label = if is_ko {
                    "내장 로컬 모델 (없으면 규칙 기반)"
                } else {
                    "Built-in local model (rules without it)"
                };
                let text = match &current {
                    FeatureRoute::Off => off_label.to_string(),
                    FeatureRoute::Local => local_label.to_string(),
                    FeatureRoute::External(id) => cfg
                        .ai
                        .connection(id)
                        .map(|c| c.name.clone())
                        .unwrap_or_else(|| "?".to_string()),
                };
                let mut picked = None;
                egui::ComboBox::from_id_salt(("ai_route", feature.label(false)))
                    .selected_text(text)
                    .width(320.0)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(current == FeatureRoute::Off, off_label)
                            .clicked()
                        {
                            picked = Some(FeatureRoute::Off);
                        }
                        // Only classification has a built-in model for now.
                        if feature == AiFeature::Classify
                            && ui
                                .selectable_label(current == FeatureRoute::Local, local_label)
                                .clicked()
                        {
                            picked = Some(FeatureRoute::Local);
                        }
                        for c in &cfg.ai.connections {
                            let route = FeatureRoute::External(c.id.clone());
                            match feature.supported_by(&c.caps, is_ko) {
                                Ok(()) => {
                                    if ui.selectable_label(current == route, &c.name).clicked() {
                                        picked = Some(route);
                                    }
                                }
                                Err(why) => {
                                    ui.add_enabled(
                                        false,
                                        egui::SelectableLabel::new(
                                            false,
                                            format!("{} — {}", c.name, why),
                                        ),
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
                if let Some(route) = picked {
                    cfg.ai.set_route(feature, route);
                    changed = true;
                }
                ui.end_row();
            }
        });
        changed
    }

    fn connections_ui(
        &mut self,
        ui: &mut egui::Ui,
        cfg: &mut AppConfig,
        health: &ConnectionHealth,
        is_ko: bool,
    ) -> bool {
        let mut changed = false;
        ui.strong(if is_ko { "연결" } else { "Connections" });
        let ids: Vec<String> = cfg.ai.connections.iter().map(|c| c.id.clone()).collect();
        let mut remove = None;
        let mut test = None;
        for id in &ids {
            let key_notice = cfg.ai.key_notice_for(id, is_ko);
            let Some(conn) = cfg.ai.connection(id).cloned() else {
                continue;
            };
            let badge = if conn.is_external() {
                if is_ko {
                    "🌐 외부 전송"
                } else {
                    "🌐 External"
                }
            } else if is_ko {
                "🖥 내 PC의 서버"
            } else {
                "🖥 Server on this PC"
            };
            egui::CollapsingHeader::new(format!(
                "{}  [{}]  {}",
                conn.name,
                conn.preset.label(),
                badge
            ))
            .id_salt(("ai_conn", id))
            .show(ui, |ui| {
                if let Some(note) = conn.preset.note(is_ko) {
                    ui.small(note);
                }
                if !conn.is_external() {
                    ui.small(if is_ko {
                        "내 PC의 서버라도 그 서버가 클라우드로 다시 보낼 수 있습니다."
                    } else {
                        "A server on this PC may still forward requests to a cloud service."
                    });
                }
                let models = self
                    .reports
                    .get(id)
                    .map(|r| r.models.clone())
                    .unwrap_or_default();
                let c = cfg.ai.connection_mut(id).expect("listed above");
                egui::Grid::new(("ai_conn_grid", id))
                    .num_columns(2)
                    .show(ui, |ui| {
                        ui.label(if is_ko { "이름" } else { "Name" });
                        changed |= ui.text_edit_singleline(&mut c.name).changed();
                        ui.end_row();
                        ui.label(if is_ko {
                            "주소 (base URL)"
                        } else {
                            "Base URL"
                        });
                        changed |= ui
                            .add(
                                egui::TextEdit::singleline(&mut c.base_url)
                                    .hint_text(c.preset.default_base_url()),
                            )
                            .changed();
                        ui.end_row();
                        if let Some(problem) =
                            crate::ai_connection::base_url_problem(&c.base_url, is_ko)
                        {
                            ui.label("");
                            ui.colored_label(egui::Color32::from_rgb(248, 113, 113), problem);
                            ui.end_row();
                        }
                        ui.label(if is_ko { "모델" } else { "Model" });
                        ui.horizontal(|ui| {
                            changed |= ui.text_edit_singleline(&mut c.model).changed();
                            if !models.is_empty() {
                                egui::ComboBox::from_id_salt(("ai_models", id))
                                    .selected_text("▼")
                                    .show_ui(ui, |ui| {
                                        for m in &models {
                                            if ui.selectable_label(c.model == *m, m).clicked() {
                                                c.model = m.clone();
                                                changed = true;
                                            }
                                        }
                                    });
                            }
                        });
                        ui.end_row();
                        ui.label(if is_ko {
                            "시간 제한(초)"
                        } else {
                            "Timeout (s)"
                        });
                        changed |= ui
                            .add(egui::DragValue::new(&mut c.timeout_secs).range(5..=600))
                            .changed();
                        ui.end_row();
                        ui.label(if is_ko {
                            "생각 끄기"
                        } else {
                            "Thinking off"
                        });
                        egui::ComboBox::from_id_salt(("ai_thinking", id))
                            .selected_text(thinking_label(c.thinking_off, is_ko))
                            .show_ui(ui, |ui| {
                                for t in [
                                    ThinkingOff::None,
                                    ThinkingOff::ReasoningEffortNone,
                                    ThinkingOff::ChatTemplateKwargs,
                                ] {
                                    changed |= ui
                                        .selectable_value(
                                            &mut c.thinking_off,
                                            t,
                                            thinking_label(t, is_ko),
                                        )
                                        .changed();
                                }
                            });
                        ui.end_row();
                    });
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
                        ui.small(format!("dim {}", dim));
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    ui.label(if is_ko {
                        "보내기 동의:"
                    } else {
                        "Agreed to send:"
                    });
                    if crate::ai_connection::base_url_problem(&c.base_url, is_ko).is_some() {
                        ui.small(if is_ko {
                            "주소를 고친 뒤에 묻습니다"
                        } else {
                            "asked after the address is fixed"
                        });
                        return;
                    }
                    if !c.is_external() {
                        ui.small(if is_ko {
                            "내 PC의 서버라 묻지 않습니다"
                        } else {
                            "not asked for a server on this PC"
                        });
                        return;
                    }
                    ui.small(format!("({})", c.origin()));
                    for f in AiFeature::ALL {
                        let mut on = c.consent_given(f);
                        if ui.checkbox(&mut on, f.label(is_ko)).changed() {
                            if on {
                                c.grant(f);
                            } else {
                                c.revoke(f);
                            }
                            changed = true;
                        }
                    }
                });

                ui.horizontal(|ui| {
                    ui.label(if is_ko { "API 키" } else { "API key" });
                    changed |= ui
                        .add(
                            egui::TextEdit::singleline(cfg.ai.key_mut(id))
                                .password(true)
                                .hint_text(if conn.preset.needs_key() {
                                    ""
                                } else if is_ko {
                                    "필요 없으면 비워 두세요"
                                } else {
                                    "Leave empty if not needed"
                                }),
                        )
                        .changed();
                });
                if let Some(n) = &key_notice {
                    ui.small(n);
                }

                if let Some(left) = health.disconnected_for(id, Instant::now()) {
                    ui.horizontal(|ui| {
                        ui.colored_label(
                            egui::Color32::from_rgb(248, 113, 113),
                            if is_ko {
                                format!("끊김 ({}초 남음)", left.as_secs())
                            } else {
                                format!("Disconnected ({} s left)", left.as_secs())
                            },
                        );
                        if ui
                            .button(if is_ko { "다시 연결" } else { "Reconnect" })
                            .clicked()
                        {
                            health.reconnect(id);
                        }
                    });
                }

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
                        test = Some(id.clone());
                    }
                    if running {
                        ui.spinner();
                    }
                    if ui.button(if is_ko { "삭제" } else { "Remove" }).clicked() {
                        remove = Some(id.clone());
                    }
                });
                ui.small(if is_ko {
                    "연결 시험은 정해진 시험 문장과 1×1 이미지만 보냅니다(파일 정보는 보내지 않음)."
                } else {
                    "The test sends only a fixed test sentence and a 1×1 image (no file data)."
                });
                if let Some(report) = self.reports.get(id) {
                    report_ui(ui, report, is_ko);
                }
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
            changed = true;
        }

        changed |= parked_key_offer_ui(ui, cfg, is_ko);

        ui.horizontal(|ui| {
            let preset = self.add_preset.get_or_insert(ConnectionPreset::Ollama);
            egui::ComboBox::from_id_salt("ai_add_preset")
                .selected_text(preset.label())
                .show_ui(ui, |ui| {
                    for p in ConnectionPreset::ALL {
                        ui.selectable_value(preset, p, p.label());
                    }
                });
            if ui
                .button(if is_ko {
                    "+ 연결 추가"
                } else {
                    "+ Add connection"
                })
                .clicked()
            {
                let preset = *preset;
                if let Some(notice) = add_connection(cfg, preset, is_ko) {
                    self.notice = Some(notice);
                }
                changed = true;
            }
        });
        changed
    }
}

/// Asks whether a key from the old settings, whose provider is not known, should be
/// used for the connection just added. It is never attached without a yes.
fn parked_key_offer_ui(ui: &mut egui::Ui, cfg: &mut AppConfig, is_ko: bool) -> bool {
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
        ui.colored_label(
            egui::Color32::from_rgb(248, 113, 113),
            if is_ko {
                "키 확인: 서버가 API 키를 거부했습니다."
            } else {
                "Check the API key: the server refused it."
            },
        );
    }
    for (step, outcome) in &report.steps {
        let (mark, text) = match outcome {
            StepOutcome::Ok(t) => ("✅", t.as_str()),
            StepOutcome::Unsupported(t) => ("➖", t.as_str()),
            StepOutcome::Rejected(t) => ("⚠", t.as_str()),
            StepOutcome::Failed(t) => ("❌", t.as_str()),
            StepOutcome::Skipped => ("⏭", ""),
        };
        ui.small(format!("{} {}  {}", mark, step.label(is_ko), text));
    }
}
