use crate::config::{AiConfig, LargeAiProviderType};
use crate::fs_engine::FileEntry;
use crate::i18n::I18n;
use eframe::egui;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SecurityRiskLevel {
    LowSafe,
    MediumCaution,
    HighWarning,
    CriticalDanger,
}

impl SecurityRiskLevel {
    pub fn badge_text(&self, is_ko: bool) -> &'static str {
        match (self, is_ko) {
            (Self::LowSafe, true) => "🟢 안전 (LOW RISK - 읽기/생성/복사)",
            (Self::LowSafe, false) => "🟢 LOW RISK (Safe Read/Create/Copy)",
            (Self::MediumCaution, true) => "🟡 주의 (MEDIUM RISK - 파일 이동/변경)",
            (Self::MediumCaution, false) => "🟡 MEDIUM RISK (File Move/Modify)",
            (Self::HighWarning, true) => "🟠 위험 (HIGH RISK - 파일 삭제/외부 네트워크)",
            (Self::HighWarning, false) => "🟠 HIGH RISK (Deletion / Network Access)",
            (Self::CriticalDanger, true) => "🔴 치명적 위험 (CRITICAL - 강제 하위삭제/시스템 변경)",
            (Self::CriticalDanger, false) => "🔴 CRITICAL RISK (Recursive Delete / System Mod)",
        }
    }

    pub fn color(&self) -> egui::Color32 {
        match self {
            Self::LowSafe => egui::Color32::from_rgb(52, 211, 153),
            Self::MediumCaution => egui::Color32::from_rgb(250, 204, 21),
            Self::HighWarning => egui::Color32::from_rgb(251, 146, 60),
            Self::CriticalDanger => egui::Color32::from_rgb(248, 113, 113),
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
}

#[derive(Debug, Clone)]
pub struct AgentExecutionRecord {
    pub timestamp: String,
    pub prompt: String,
    pub script_code: String,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

pub struct LargeAiAgent {
    pub prompt_input: String,
    pub show_settings_panel: bool,
    pub pending_review: Option<PendingScriptReview>,
    pub execution_history: Vec<AgentExecutionRecord>,
    pub status_message: Option<String>,
}

impl Default for LargeAiAgent {
    fn default() -> Self {
        Self {
            prompt_input: String::new(),
            show_settings_panel: false,
            pending_review: None,
            execution_history: Vec::new(),
            status_message: None,
        }
    }
}

impl LargeAiAgent {
    /// Generates a script from the user's prompt using the configured provider,
    /// then passes it through the mandatory Security Audit Gate for user review.
    pub fn request_script_generation(
        &mut self,
        ai_cfg: &AiConfig,
        active_dir: &Path,
        target_dir: &Path,
        selected_paths: &[PathBuf],
        entries: &[FileEntry],
        is_ko: bool,
    ) {
        let prompt = self.prompt_input.trim().to_string();
        if prompt.is_empty() {
            self.status_message = Some(if is_ko {
                "프롬프트를 입력해주세요.".to_string()
            } else {
                "Please enter a prompt first.".to_string()
            });
            return;
        }

        // External providers never fall back to the rule template script: a failure is
        // reported as an error and nothing is queued for review.
        let generated = match ai_cfg.large_ai_provider {
            LargeAiProviderType::BuiltInSmartSynthesizer => {
                let (exp, code) = synthesize_local_agent_script(
                    &prompt,
                    active_dir,
                    target_dir,
                    selected_paths,
                    entries,
                    is_ko,
                );
                let tag = if is_ko {
                    "[규칙 템플릿]"
                } else {
                    "[Rule template]"
                };
                Ok((
                    "Rule template script".to_string(),
                    format!("{} {}", tag, exp),
                    code,
                ))
            }
            LargeAiProviderType::LocalOllama => {
                call_ollama_api(ai_cfg, &prompt, active_dir, target_dir, selected_paths)
                    .map(|(exp, code)| (format!("Ollama ({})", ai_cfg.model_name), exp, code))
            }
            LargeAiProviderType::LocalOpenAiCompatible | LargeAiProviderType::OpenAiApi => {
                call_openai_compatible_api(ai_cfg, &prompt, active_dir, target_dir, selected_paths)
                    .map(|(exp, code)| (format!("OpenAI API ({})", ai_cfg.model_name), exp, code))
            }
            LargeAiProviderType::AnthropicApi => {
                call_anthropic_api(ai_cfg, &prompt, active_dir, target_dir, selected_paths)
                    .map(|(exp, code)| (format!("Anthropic ({})", ai_cfg.model_name), exp, code))
            }
            LargeAiProviderType::GeminiApi => {
                call_gemini_api(ai_cfg, &prompt, active_dir, target_dir, selected_paths)
                    .map(|(exp, code)| (format!("Gemini ({})", ai_cfg.model_name), exp, code))
            }
        };
        let (provider_label, explanation, script_code) = match generated {
            Ok(v) => v,
            Err(err) => {
                // Transport errors can echo the request URL; never show a key.
                let err = redact_secrets(&err, ai_cfg.api_key.expose());
                self.pending_review = None;
                self.status_message = Some(if is_ko {
                    format!("❌ 스크립트 생성 실패 (외부 AI 연결): {}", err)
                } else {
                    format!(
                        "❌ Script generation failed (external AI connection): {}",
                        err
                    )
                });
                return;
            }
        };

        let audit = audit_script_security(
            &script_code,
            active_dir,
            ai_cfg.block_outside_workspace,
            is_ko,
        );

        self.pending_review = Some(PendingScriptReview {
            prompt,
            provider_used: provider_label,
            explanation,
            script_code,
            working_dir: active_dir.to_path_buf(),
            audit,
            user_confirmed_high_risk: false,
        });
        self.status_message = Some(if is_ko {
            "🔒 보안 검토 게이트: 생성된 스크립트를 아래에서 검토한 후 [승인 및 실행]을 눌러주세요."
                .to_string()
        } else {
            "🔒 Security Gate: Please review the generated script below before approving execution."
                .to_string()
        });
    }

    pub fn re_audit_pending(&mut self, block_outside_workspace: bool, is_ko: bool) {
        if let Some(rev) = &mut self.pending_review {
            rev.audit = audit_script_security(
                &rev.script_code,
                &rev.working_dir,
                block_outside_workspace,
                is_ko,
            );
        }
    }

    pub fn approve_and_execute_pending(&mut self, is_ko: bool) -> bool {
        let Some(review) = self.pending_review.take() else {
            return false;
        };

        let output_res = if cfg!(target_os = "windows") {
            let wrapped = format!(
                "[Console]::InputEncoding = [System.Text.Encoding]::UTF8; \
                 [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
                 $OutputEncoding = [System.Text.Encoding]::UTF8; \
                 & {{ {} }} | Out-String -Stream -Width 160",
                review.script_code
            );
            let mut cmd = Command::new("powershell");
            cmd.args(["-NoLogo", "-NoProfile", "-Command", &wrapped])
                .current_dir(&review.working_dir);
            #[cfg(target_os = "windows")]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW
            }
            cmd.output()
        } else {
            Command::new("sh")
                .args(["-c", &review.script_code])
                .current_dir(&review.working_dir)
                .output()
        };

        let timestamp = chrono::Local::now().format("%H:%M:%S").to_string();
        match output_res {
            Ok(out) => {
                let code = out.status.code().unwrap_or(0);
                let stdout = crate::tty::decode_console_bytes(&out.stdout);
                let stderr = crate::tty::decode_console_bytes(&out.stderr);
                self.status_message = Some(if code == 0 {
                    if is_ko {
                        "✅ 검토된 스크립트가 성공적으로 실행되었습니다.".to_string()
                    } else {
                        "✅ Approved script executed successfully.".to_string()
                    }
                } else {
                    format!("⚠ Script exited with code {}", code)
                });
                self.execution_history.insert(
                    0,
                    AgentExecutionRecord {
                        timestamp,
                        prompt: review.prompt,
                        script_code: review.script_code,
                        exit_code: code,
                        stdout,
                        stderr,
                    },
                );
                true
            }
            Err(e) => {
                self.status_message = Some(format!("❌ Failed to execute script: {}", e));
                false
            }
        }
    }

    /// Renders the Large AI Agent Sidebar / Panel. Returns `true` if a script was executed so panes refresh.
    pub fn render_panel(
        &mut self,
        ui: &mut egui::Ui,
        ai_cfg: &mut AiConfig,
        active_dir: &Path,
        target_dir: &Path,
        selected_paths: &[PathBuf],
        entries: &[FileEntry],
        i18n: &I18n,
        is_ko: bool,
    ) -> bool {
        let mut executed = false;

        ui.horizontal_wrapped(|ui| {
            ui.strong(format!("🤖 {}", i18n.large_ai_panel_title()));
            if ui
                .small_button(if is_ko {
                    "⚙ 모델/API 설정"
                } else {
                    "⚙ Model/API Config"
                })
                .clicked()
            {
                self.show_settings_panel = !self.show_settings_panel;
            }
        });

        // Provider & Security Settings Collapsible Box
        if self.show_settings_panel {
            egui::Frame::group(ui.style()).show(ui, |ui| {
                ui.strong(if is_ko {
                    "대형 AI 모델 제공자 및 API 설정"
                } else {
                    "Large AI Provider & API Configuration"
                });
                egui::ComboBox::from_id_salt("large_ai_provider_combo")
                    .selected_text(format!("{:?}", ai_cfg.large_ai_provider))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut ai_cfg.large_ai_provider,
                            LargeAiProviderType::BuiltInSmartSynthesizer,
                            if is_ko {
                                "규칙 템플릿 스크립트"
                            } else {
                                "Rule template script"
                            },
                        );
                        ui.selectable_value(
                            &mut ai_cfg.large_ai_provider,
                            LargeAiProviderType::LocalOllama,
                            "Local LLM — Ollama (http://localhost:11434)",
                        );
                        ui.selectable_value(
                            &mut ai_cfg.large_ai_provider,
                            LargeAiProviderType::LocalOpenAiCompatible,
                            "Local LLM — LM Studio / llama.cpp (OpenAI Compatible)",
                        );
                        ui.selectable_value(
                            &mut ai_cfg.large_ai_provider,
                            LargeAiProviderType::OpenAiApi,
                            "Cloud API — OpenAI (GPT-4o / o3)",
                        );
                        ui.selectable_value(
                            &mut ai_cfg.large_ai_provider,
                            LargeAiProviderType::AnthropicApi,
                            "Cloud API — Anthropic Claude",
                        );
                        ui.selectable_value(
                            &mut ai_cfg.large_ai_provider,
                            LargeAiProviderType::GeminiApi,
                            "Cloud API — Google Gemini",
                        );
                    });

                if ai_cfg.large_ai_provider != LargeAiProviderType::BuiltInSmartSynthesizer {
                    ui.horizontal(|ui| {
                        ui.label("Endpoint:");
                        ui.text_edit_singleline(&mut ai_cfg.endpoint_url);
                    });
                    ui.horizontal(|ui| {
                        ui.label("Model:");
                        ui.text_edit_singleline(&mut ai_cfg.model_name);
                    });
                    ui.horizontal(|ui| {
                        ui.label("API Key:");
                        ui.add(
                            egui::TextEdit::singleline(&mut ai_cfg.api_key).password(true),
                        );
                    });
                    if let Some(notice) = ai_cfg.key_notice(is_ko) {
                        ui.small(notice);
                    }
                }

                ui.checkbox(
                    &mut ai_cfg.block_outside_workspace,
                    if is_ko {
                        "🛡 현재 작업 폴더 외부 경로 접근 차단 정책"
                    } else {
                        "🛡 Block paths outside active directory"
                    },
                );
            });
        }

        // Workspace Context Badge
        ui.small(format!(
            "📂 CWD: {} | Selected: {} items",
            active_dir.display(),
            selected_paths.len()
        ));

        // Quick Prompt Preset Chips (Built-in Agent Templates)
        ui.horizontal_wrapped(|ui| {
            for tpl in crate::ai_runtime::builtin_agent_prompt_templates() {
                let chip = if is_ko { tpl.badge_ko } else { tpl.badge_en };
                let full_prompt = if is_ko { tpl.prompt_ko } else { tpl.prompt_en };
                if ui.small_button(chip).clicked() {
                    self.prompt_input = full_prompt.to_string();
                }
            }
        });

        // Multiline Prompt Input Box
        ui.add(
            egui::TextEdit::multiline(&mut self.prompt_input)
                .desired_rows(3)
                .desired_width(f32::INFINITY)
                .hint_text(i18n.ai_prompt_placeholder()),
        );

        if ui
            .button(
                egui::RichText::new(format!("🚀 {}", i18n.ai_generate_script_btn()))
                    .strong()
                    .color(egui::Color32::from_rgb(56, 189, 248)),
            )
            .clicked()
        {
            self.request_script_generation(
                ai_cfg,
                active_dir,
                target_dir,
                selected_paths,
                entries,
                is_ko,
            );
        }

        if let Some(msg) = &self.status_message {
            ui.small(msg);
        }

        ui.separator();

        // Mandatory Script Security Review Gate & Execution History
        egui::ScrollArea::vertical().show(ui, |ui| {
            let mut trigger_execute = false;
            let mut trigger_reject = false;
            let mut script_edited = false;

            if let Some(review) = &mut self.pending_review {
                egui::Frame::group(ui.style())
                    .stroke(egui::Stroke::new(1.5_f32, review.audit.overall_risk.color()))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(if is_ko {
                                "🛡 스크립트 보안 검토 게이트 (실행 전 필수 검토)"
                            } else {
                                "🛡 Script Security Review Gate (Mandatory Pre-Execution Check)"
                            });
                            ui.small(format!("[{}]", review.provider_used));
                        });

                        ui.colored_label(
                            review.audit.overall_risk.color(),
                            review.audit.overall_risk.badge_text(is_ko),
                        );

                        ui.label(&review.explanation);

                        if !review.audit.findings.is_empty() {
                            ui.separator();
                            ui.strong(if is_ko {
                                "🔍 정적 보안 분석 탐지 내역:"
                            } else {
                                "🔍 Static Security Audit Findings:"
                            });
                            for f in &review.audit.findings {
                                ui.colored_label(
                                    f.severity.color(),
                                    format!(
                                        "• [Line {} | {}] {}",
                                        f.line_number, f.rule_name, f.description
                                    ),
                                );
                            }
                        }

                        ui.separator();
                        ui.label(if is_ko {
                            "📝 실행할 스크립트 코드 (직접 수정 가능):"
                        } else {
                            "📝 Generated Script Code (Editable before execution):"
                        });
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
                                if is_ko {
                                    "위험 요소(파일 삭제/시스템/외부 접근)를 직접 확인했으며 실행에 동의합니다."
                                } else {
                                    "I have reviewed the high-risk operations and authorize execution."
                                },
                            );
                        }

                        let can_execute = !review.audit.blocked_by_policy
                            && (!needs_high_risk_ack || review.user_confirmed_high_risk);

                        ui.horizontal_wrapped(|ui| {
                            ui.add_enabled_ui(can_execute, |ui| {
                                if ui
                                    .button(
                                        egui::RichText::new(i18n.ai_approve_execute_btn())
                                            .strong()
                                            .color(egui::Color32::from_rgb(52, 211, 153)),
                                    )
                                    .clicked()
                                {
                                    trigger_execute = true;
                                }
                            });

                            if ui
                                .button(
                                    egui::RichText::new(i18n.ai_reject_btn())
                                        .color(egui::Color32::from_rgb(248, 113, 113)),
                                )
                                .clicked()
                            {
                                trigger_reject = true;
                            }
                        });
                    });
            }

            if script_edited {
                self.re_audit_pending(ai_cfg.block_outside_workspace, is_ko);
            }
            if trigger_reject {
                self.pending_review = None;
                self.status_message = Some(if is_ko {
                    "✖ 스크립트 실행이 취소 및 폐기되었습니다.".to_string()
                } else {
                    "✖ Script rejected and discarded.".to_string()
                });
            }
            if trigger_execute && self.approve_and_execute_pending(is_ko) {
                executed = true;
            }

            // Execution History Log
            if !self.execution_history.is_empty() {
                ui.add_space(8.0);
                ui.strong(if is_ko {
                    "📜 최근 승인 및 실행된 스크립트 결과 로그"
                } else {
                    "📜 Executed Script Audit Log"
                });
                for rec in &self.execution_history {
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.strong(format!("[{}] Exit: {}", rec.timestamp, rec.exit_code));
                            ui.small(&rec.prompt);
                        });
                        if !rec.stdout.trim().is_empty() {
                            ui.monospace(rec.stdout.trim());
                        }
                        if !rec.stderr.trim().is_empty() {
                            ui.colored_label(
                                egui::Color32::from_rgb(248, 113, 113),
                                rec.stderr.trim(),
                            );
                        }
                    });
                }
            }
        });

        executed
    }
}

// ============================================================================
// STATIC SECURITY ANALYZER FOR SCRIPTS
// ============================================================================

pub fn audit_script_security(
    script: &str,
    workspace_dir: &Path,
    block_outside_workspace: bool,
    is_ko: bool,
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
        if (lower.contains("remove-item") && (lower.contains("-recurse") || lower.contains("-force")))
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
                description: if is_ko {
                    "강제 또는 하위 폴더 일괄 삭제 명령이 포함되어 있습니다.".to_string()
                } else {
                    "Recursive or forced deletion command detected.".to_string()
                },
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
                description: if is_ko {
                    "파일 또는 컨텐츠 삭제 명령이 감지되었습니다.".to_string()
                } else {
                    "File or content deletion command detected.".to_string()
                },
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
                description: if is_ko {
                    "외부 네트워크 통신/다운로드 명령이 포함되어 있습니다.".to_string()
                } else {
                    "External network request or download command detected.".to_string()
                },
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
                description: if is_ko {
                    "관리자 권한 실행 또는 시스템/레지스트리 변경 시도가 감지되었습니다.".to_string()
                } else {
                    "System privilege escalation or registry modification detected.".to_string()
                },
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
                description: if is_ko {
                    "파일 이동, 이름 변경 또는 덮어쓰기 작업입니다.".to_string()
                } else {
                    "File move, rename, or write operation.".to_string()
                },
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
                description: if is_ko {
                    format!(
                        "현재 작업 폴더({}) 외부 또는 시스템 경로 참조가 감지되었습니다.",
                        workspace_dir.display()
                    )
                } else {
                    format!(
                        "Reference outside current workspace ({}) or system path detected.",
                        workspace_dir.display()
                    )
                },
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

// ============================================================================
// LOCAL SMART SCRIPT SYNTHESIZER & CLOUD / LOCAL LLM API ADAPTERS
// ============================================================================

fn synthesize_local_agent_script(
    prompt: &str,
    active_dir: &Path,
    target_dir: &Path,
    selected_paths: &[PathBuf],
    _entries: &[FileEntry],
    is_ko: bool,
) -> (String, String) {
    let lower = prompt.to_lowercase();
    let cwd_str = active_dir.to_string_lossy();
    let dst_str = target_dir.to_string_lossy();

    // Case 1: Extension statistics / summary
    if lower.contains("통계")
        || lower.contains("확장자")
        || lower.contains("ext")
        || lower.contains("stat")
        || lower.contains("summary")
    {
        let exp = if is_ko {
            "현재 폴더의 파일들을 확장자별로 그룹화하여 파일 수와 합계 크기를 계산하는 읽기 전용 스크립트입니다.".to_string()
        } else {
            "Read-only script grouping files in the active directory by extension with counts and total sizes.".to_string()
        };
        let code = format!(
            "# AI Agent Script: Extension Statistics in '{}'\n\
             Get-ChildItem -LiteralPath '{}' -File | \n\
             Group-Object Extension | \n\
             Select-Object Name, Count, @{{Name='TotalKB';Expression={{[math]::Round(($_.Group | Measure-Object Length -Sum).Sum / 1KB, 1)}}}} | \n\
             Sort-Object TotalKB -Descending | Format-Table -AutoSize",
            cwd_str, cwd_str
        );
        return (exp, code);
    }

    // Case 2: Backup / Copy by Date
    if lower.contains("날짜")
        || lower.contains("date")
        || lower.contains("백업")
        || lower.contains("backup")
    {
        let exp = if is_ko {
            "현재 폴더의 파일들을 수정일(YYYY-MM-DD) 하위 폴더로 안전하게 복사(백업)하는 스크립트입니다.".to_string()
        } else {
            "Copies files in the current directory into date-based (YYYY-MM-DD) backup subfolders.".to_string()
        };
        let code = format!(
            "# AI Agent Script: Date-Organized Backup in '{}'\n\
             $files = Get-ChildItem -LiteralPath '{}' -File\n\
             foreach ($f in $files) {{\n\
                 $dateFolder = Join-Path '{}' ($f.LastWriteTime.ToString('yyyy-MM-dd'))\n\
                 if (!(Test-Path -LiteralPath $dateFolder)) {{\n\
                     New-Item -ItemType Directory -Path $dateFolder | Out-Null\n\
                 }}\n\
                 Copy-Item -LiteralPath $f.FullName -Destination (Join-Path $dateFolder $f.Name)\n\
             }}\n\
             Write-Output \"Backup by date completed for $($files.Count) files.\"",
            cwd_str, cwd_str, cwd_str
        );
        return (exp, code);
    }

    // Case 3: Largest files top N
    if lower.contains("큰")
        || lower.contains("용량")
        || lower.contains("large")
        || lower.contains("top")
        || lower.contains("size")
    {
        let exp = if is_ko {
            "현재 폴더 및 하위 폴더에서 가장 용량이 큰 상위 10개 파일을 탐색하는 읽기 전용 스크립트입니다.".to_string()
        } else {
            "Read-only script finding the top 10 largest files recursively.".to_string()
        };
        let code = format!(
            "# AI Agent Script: Find Top 10 Largest Files\n\
             Get-ChildItem -LiteralPath '{}' -File -Recurse -ErrorAction SilentlyContinue | \n\
             Sort-Object Length -Descending | \n\
             Select-Object -First 10 Name, @{{Name='SizeKB';Expression={{[math]::Round($_.Length / 1KB, 1)}}}}, DirectoryName | \n\
             Format-Table -AutoSize",
            cwd_str
        );
        return (exp, code);
    }

    // Case 4: Archive / Zip
    if lower.contains("압축") || lower.contains("zip") || lower.contains("archive") {
        let exp = if is_ko {
            "선택된 파일(또는 현재 폴더 파일)을 타임스탬프가 포함된 ZIP 압축 파일로 묶는 스크립트입니다.".to_string()
        } else {
            "Creates a timestamped ZIP archive of the current files.".to_string()
        };
        let code = format!(
            "# AI Agent Script: Create ZIP Archive\n\
             $stamp = Get-Date -Format 'yyyyMMdd_HHmmss'\n\
             $destZip = Join-Path '{}' \"archive_$stamp.zip\"\n\
             Compress-Archive -Path (Join-Path '{}' '*') -DestinationPath $destZip -Force\n\
             Write-Output \"Created archive: $destZip\"",
            cwd_str, cwd_str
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
        let exp = if is_ko {
            "현재 폴더 내 비어 있는 하위 폴더 및 임시 파일(.tmp, .bak, .log)을 검색하여 보고하는 스크립트입니다.".to_string()
        } else {
            "Scans for empty subdirectories and temporary (.tmp, .bak, .log) files.".to_string()
        };
        let code = format!(
            "# AI Agent Script: Inspect Empty Folders & Temp Files\n\
             Write-Output '--- Empty Directories ---'\n\
             Get-ChildItem -LiteralPath '{}' -Directory | Where-Object {{ ($_.GetFileSystemInfos().Count) -eq 0 }} | Select-Object FullName\n\
             Write-Output '--- Temporary Files (.tmp, .bak, .log) ---'\n\
             Get-ChildItem -LiteralPath '{}' -File -Include *.tmp,*.bak,*.log -Recurse | Select-Object Name, Length",
            cwd_str, cwd_str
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
        let exp = if is_ko {
            "현재 폴더 내 파일들의 SHA-256 해시를 계산하여 완전히 동일한 중복 파일 그룹을 탐색하는 읽기 전용 스크립트입니다.".to_string()
        } else {
            "Read-only script computing SHA-256 hashes to find identical duplicate file groups.".to_string()
        };
        let code = format!(
            "# AI Agent Script: SHA-256 Duplicate File Finder\n\
             $dups = Get-ChildItem -LiteralPath '{}' -File | Get-FileHash -Algorithm SHA256 | Group-Object Hash | Where-Object {{ $_.Count -gt 1 }}\n\
             if ($dups.Count -eq 0) {{\n\
                 Write-Output 'No exact SHA-256 duplicate files found.'\n\
             }} else {{\n\
                 foreach ($g in $dups) {{\n\
                     Write-Output \"=== Duplicate Group (SHA256: $($g.Name.Substring(0,16))...) ===\"\n\
                     $g.Group | Select-Object Path, Algorithm | Format-Table -AutoSize\n\
                 }}\n\
             }}",
            cwd_str
        );
        return (exp, code);
    }

    // Case 7: CSV Inventory Export
    if lower.contains("csv")
        || lower.contains("인벤토리")
        || lower.contains("inventory")
        || lower.contains("리포트")
    {
        let exp = if is_ko {
            "현재 폴더의 모든 파일 목록(이름, 크기, 수정일, 확장자)을 file_inventory.csv로 내보내는 스크립트입니다.".to_string()
        } else {
            "Exports an inventory of all files in the current folder to file_inventory.csv.".to_string()
        };
        let code = format!(
            "# AI Agent Script: Export File Inventory to CSV\n\
             $csvPath = Join-Path '{}' 'file_inventory.csv'\n\
             Get-ChildItem -LiteralPath '{}' -File | Select-Object Name, Extension, Length, LastWriteTime | Export-Csv -LiteralPath $csvPath -NoTypeInformation -Encoding UTF8\n\
             Write-Output \"Exported file inventory to: $csvPath\"",
            cwd_str, cwd_str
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
            .map(|p| format!("'{}'", p.display()))
            .collect();
        format!("$SelectedFiles = @({})", items.join(", "))
    };

    let exp = if is_ko {
        format!(
            "요청하신 프롬프트('{}')를 수행하기 위해 생성된 맞춤 스크립트입니다. 실행 전 아래 코드를 검토하거나 필요에 맞게 수정할 수 있습니다.",
            prompt
        )
    } else {
        format!(
            "Synthesized script for prompt ('{}'). Review or customize the code below before approving execution.",
            prompt
        )
    };

    let code = format!(
        "# AI Agent Generated Script\n\
         # Request: {}\n\
         $ActiveDir = '{}'\n\
         $TargetPaneDir = '{}'\n\
         {}\n\
         Set-Location -LiteralPath $ActiveDir\n\
         Get-ChildItem -LiteralPath $ActiveDir | Select-Object Mode, LastWriteTime, Length, Name | Format-Table -AutoSize",
        prompt.replace('\n', " "),
        cwd_str,
        dst_str,
        selected_list
    );

    (exp, code)
}

fn build_system_instruction(
    active_dir: &Path,
    target_dir: &Path,
    selected_paths: &[PathBuf],
) -> String {
    let sel_names: Vec<String> = selected_paths
        .iter()
        .take(30)
        .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(|s| s.to_string()))
        .collect();
    format!(
        "You are an AI File Manager Agent on Windows. Respond ONLY with a PowerShell script that fulfills the user's request.\n\
         Active Pane Directory: {}\n\
         Opposite Target Pane Directory: {}\n\
         Selected Files: {:?}\n\
         Put a brief comment at the top explaining what the script does, followed by clean PowerShell commands. Do not wrap in markdown backticks.",
        active_dir.display(),
        target_dir.display(),
        sel_names
    )
}

fn strip_code_fences(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.starts_with("```") {
        let mut lines: Vec<&str> = trimmed.lines().collect();
        if !lines.is_empty() {
            lines.remove(0);
        }
        if lines.last().map(|l| l.trim().starts_with("```")).unwrap_or(false) {
            lines.pop();
        }
        return lines.join("\n");
    }
    trimmed.to_string()
}

fn call_ollama_api(
    cfg: &AiConfig,
    prompt: &str,
    active_dir: &Path,
    target_dir: &Path,
    selected_paths: &[PathBuf],
) -> Result<(String, String), String> {
    let url = format!("{}/api/generate", cfg.endpoint_url.trim_end_matches('/'));
    let sys = build_system_instruction(active_dir, target_dir, selected_paths);
    let payload = serde_json::json!({
        "model": cfg.model_name,
        "system": sys,
        "prompt": prompt,
        "stream": false
    });
    let resp: serde_json::Value = ureq::post(&url)
        .timeout(std::time::Duration::from_secs(15))
        .send_json(payload)
        .map_err(|e| e.to_string())?
        .into_json()
        .map_err(|e| e.to_string())?;
    let text = resp["response"]
        .as_str()
        .ok_or_else(|| "Missing 'response' field from Ollama".to_string())?;
    Ok((
        "Generated via Local Ollama LLM".to_string(),
        strip_code_fences(text),
    ))
}

fn call_openai_compatible_api(
    cfg: &AiConfig,
    prompt: &str,
    active_dir: &Path,
    target_dir: &Path,
    selected_paths: &[PathBuf],
) -> Result<(String, String), String> {
    let base = cfg.endpoint_url.trim_end_matches('/');
    let url = if base.ends_with("/chat/completions") {
        base.to_string()
    } else if base.ends_with("/v1") {
        format!("{}/chat/completions", base)
    } else {
        format!("{}/v1/chat/completions", base)
    };
    let sys = build_system_instruction(active_dir, target_dir, selected_paths);
    let payload = serde_json::json!({
        "model": cfg.model_name,
        "temperature": cfg.temperature,
        "messages": [
            { "role": "system", "content": sys },
            { "role": "user", "content": prompt }
        ]
    });
    let mut req = ureq::post(&url).timeout(std::time::Duration::from_secs(20));
    if !cfg.api_key.expose().trim().is_empty() {
        req = req.set(
            "Authorization",
            &format!("Bearer {}", cfg.api_key.expose().trim()),
        );
    }
    let resp: serde_json::Value = req
        .send_json(payload)
        .map_err(|e| e.to_string())?
        .into_json()
        .map_err(|e| e.to_string())?;
    let text = resp["choices"][0]["message"]["content"]
        .as_str()
        .ok_or_else(|| "Invalid OpenAI response format".to_string())?;
    Ok((
        "Generated via OpenAI-Compatible LLM".to_string(),
        strip_code_fences(text),
    ))
}

fn call_anthropic_api(
    cfg: &AiConfig,
    prompt: &str,
    active_dir: &Path,
    target_dir: &Path,
    selected_paths: &[PathBuf],
) -> Result<(String, String), String> {
    let sys = build_system_instruction(active_dir, target_dir, selected_paths);
    let payload = serde_json::json!({
        "model": cfg.model_name,
        "max_tokens": 1024,
        "system": sys,
        "messages": [
            { "role": "user", "content": prompt }
        ]
    });
    let resp: serde_json::Value = ureq::post("https://api.anthropic.com/v1/messages")
        .timeout(std::time::Duration::from_secs(20))
        .set("x-api-key", cfg.api_key.expose().trim())
        .set("anthropic-version", "2023-06-01")
        .send_json(payload)
        .map_err(|e| e.to_string())?
        .into_json()
        .map_err(|e| e.to_string())?;
    let text = resp["content"][0]["text"]
        .as_str()
        .ok_or_else(|| "Invalid Anthropic response".to_string())?;
    Ok((
        "Generated via Anthropic Claude API".to_string(),
        strip_code_fences(text),
    ))
}

const GEMINI_API_BASE: &str = "https://generativelanguage.googleapis.com";

fn call_gemini_api(
    cfg: &AiConfig,
    prompt: &str,
    active_dir: &Path,
    target_dir: &Path,
    selected_paths: &[PathBuf],
) -> Result<(String, String), String> {
    call_gemini_api_at(
        GEMINI_API_BASE,
        cfg,
        prompt,
        active_dir,
        target_dir,
        selected_paths,
    )
}

/// The API key goes in the `x-goog-api-key` header, never in the URL: ureq error strings
/// contain the URL and are shown in the UI.
fn call_gemini_api_at(
    base: &str,
    cfg: &AiConfig,
    prompt: &str,
    active_dir: &Path,
    target_dir: &Path,
    selected_paths: &[PathBuf],
) -> Result<(String, String), String> {
    let sys = build_system_instruction(active_dir, target_dir, selected_paths);
    let url = format!(
        "{}/v1beta/models/{}:generateContent",
        base.trim_end_matches('/'),
        cfg.model_name
    );
    let payload = serde_json::json!({
        "contents": [{
            "parts": [{ "text": format!("{}\n\nUser Request: {}", sys, prompt) }]
        }]
    });
    let resp: serde_json::Value = ureq::post(&url)
        .timeout(std::time::Duration::from_secs(20))
        .set("x-goog-api-key", cfg.api_key.expose().trim())
        .send_json(payload)
        .map_err(|e| e.to_string())?
        .into_json()
        .map_err(|e| e.to_string())?;
    let text = resp["candidates"][0]["content"]["parts"][0]["text"]
        .as_str()
        .ok_or_else(|| "Invalid Gemini response".to_string())?;
    Ok((
        "Generated via Google Gemini API".to_string(),
        strip_code_fences(text),
    ))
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
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    const SECRET: &str = "AIzaTESTSECRET0123456789";

    /// Serves one request with `status_line` and returns the request head (line + headers).
    fn one_shot_server(status_line: &'static str) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut head = String::new();
            let mut content_length = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    content_length = v.trim().parse().unwrap();
                }
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                head.push_str(&line);
            }
            let mut body = vec![0u8; content_length];
            reader.read_exact(&mut body).unwrap();
            let mut stream = reader.into_inner();
            write!(
                stream,
                "{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                status_line
            )
            .unwrap();
            head
        });
        (base, handle)
    }

    #[test]
    fn gemini_key_goes_in_header_and_never_in_error_text() {
        let (base, server) = one_shot_server("HTTP/1.1 403 Forbidden");
        let cfg = AiConfig {
            api_key: SECRET.into(),
            model_name: "gemini-test".to_string(),
            ..AiConfig::default()
        };
        let dir = Path::new(".");
        let err = call_gemini_api_at(&base, &cfg, "list files", dir, dir, &[]).unwrap_err();
        let head = server.join().unwrap();

        let request_line = head.lines().next().unwrap();
        assert!(
            !request_line.contains(SECRET),
            "key in URL: {}",
            request_line
        );
        assert!(
            !request_line.contains("key="),
            "key in URL: {}",
            request_line
        );
        assert!(
            head.to_ascii_lowercase()
                .contains(&format!("x-goog-api-key: {}", SECRET.to_ascii_lowercase())),
            "key header missing: {}",
            head
        );
        assert!(err.contains("403"), "unexpected error: {}", err);
        assert!(!err.contains(SECRET), "key leaked into error: {}", err);
    }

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
            assert!(!out.contains(leaked), "{} leaked: {}", leaked, out);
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
            assert_eq!(redact_secrets(raw, ""), "password=[REDACTED]", "{}", raw);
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
            assert!(!out.contains(&leaked), "{} leaked: {}", leaked, out);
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
            assert!(!out.contains(&leaked), "{} leaked: {}", leaked, out);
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
            assert_eq!(redact_secrets(raw, ""), masked, "{}", raw);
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
