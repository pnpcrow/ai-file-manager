use crate::i18n::I18n;
use crate::tabs_windows::strip_windows_unc_prefix;
use eframe::egui;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::thread;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellKind {
    PowerShell,
    Cmd,
    BashOrSh,
}

impl ShellKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::PowerShell => "PowerShell",
            Self::Cmd => "CMD",
            Self::BashOrSh => "Bash/Sh",
        }
    }
}

#[derive(Debug, Clone)]
pub struct AnsiSpan {
    pub text: String,
    pub color: egui::Color32,
    pub bold: bool,
}

#[derive(Debug, Clone)]
pub struct TerminalLine {
    pub spans: Vec<AnsiSpan>,
    pub is_error: bool,
}

impl TerminalLine {
    pub fn plain(text: impl Into<String>, color: egui::Color32) -> Self {
        Self {
            spans: vec![AnsiSpan {
                text: text.into(),
                color,
                bold: false,
            }],
            is_error: false,
        }
    }

    pub fn from_ansi(raw: &str, is_error: bool) -> Self {
        let default_color = if is_error {
            egui::Color32::from_rgb(248, 113, 113)
        } else {
            egui::Color32::from_rgb(226, 232, 240)
        };
        Self {
            spans: parse_ansi_spans(raw, default_color),
            is_error,
        }
    }
}

pub fn parse_ansi_spans(input: &str, default_color: egui::Color32) -> Vec<AnsiSpan> {
    let mut spans = Vec::new();
    let mut current_color = default_color;
    let mut current_bold = false;
    let mut current_text = String::new();

    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' && chars.peek() == Some(&'[') {
            chars.next(); // consume '['
            if !current_text.is_empty() {
                spans.push(AnsiSpan {
                    text: std::mem::take(&mut current_text),
                    color: current_color,
                    bold: current_bold,
                });
            }
            let mut seq = String::new();
            while let Some(&c) = chars.peek() {
                chars.next();
                if c.is_ascii_alphabetic() {
                    if c == 'm' {
                        for code_str in seq.split(';') {
                            if let Ok(code) = code_str.parse::<u32>() {
                                match code {
                                    0 => {
                                        current_color = default_color;
                                        current_bold = false;
                                    }
                                    1 => current_bold = true,
                                    30 | 90 => current_color = egui::Color32::from_rgb(148, 163, 184),
                                    31 | 91 => current_color = egui::Color32::from_rgb(248, 113, 113),
                                    32 | 92 => current_color = egui::Color32::from_rgb(52, 211, 153),
                                    33 | 93 => current_color = egui::Color32::from_rgb(250, 204, 21),
                                    34 | 94 => current_color = egui::Color32::from_rgb(96, 165, 250),
                                    35 | 95 => current_color = egui::Color32::from_rgb(192, 132, 252),
                                    36 | 96 => current_color = egui::Color32::from_rgb(56, 189, 248),
                                    37 | 97 => current_color = egui::Color32::from_rgb(248, 250, 252),
                                    _ => {}
                                }
                            }
                        }
                    }
                    break;
                } else {
                    seq.push(c);
                }
            }
        } else {
            current_text.push(ch);
        }
    }

    if !current_text.is_empty() || spans.is_empty() {
        spans.push(AnsiSpan {
            text: current_text,
            color: current_color,
            bold: current_bold,
        });
    }

    spans
}

pub enum TtyEvent {
    StdoutLine(String),
    StderrLine(String),
    Finished(i32),
}

pub struct TtySession {
    pub id: usize,
    pub title: String,
    pub cwd: PathBuf,
    pub shell: ShellKind,
    pub lines: Vec<TerminalLine>,
    pub input_line: String,
    pub history: Vec<String>,
    pub history_cursor: Option<usize>,
    pub is_running: bool,
    pub rx: Option<mpsc::Receiver<TtyEvent>>,
    pub cancel_flag: Option<Arc<AtomicBool>>,
}

impl TtySession {
    pub fn new(id: usize, cwd: PathBuf, shell: ShellKind) -> Self {
        let clean_cwd = strip_windows_unc_prefix(
            std::fs::canonicalize(&cwd).unwrap_or(cwd),
        );
        let folder_name = clean_cwd
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("root")
            .to_string();
        let title = format!("TTY #{}: {}", id, folder_name);

        let mut lines = Vec::new();
        lines.push(TerminalLine::plain(
            format!(
                "AI Commander Built-in TTY #{} ({}) — Ready in {}",
                id,
                shell.label(),
                clean_cwd.display()
            ),
            egui::Color32::from_rgb(56, 189, 248),
        ));
        lines.push(TerminalLine::plain(
            "Type commands directly, use Tab to autocomplete filenames, or 'cd <dir>' to navigate.",
            egui::Color32::from_rgb(148, 163, 184),
        ));

        Self {
            id,
            title,
            cwd: clean_cwd,
            shell,
            lines,
            input_line: String::new(),
            history: Vec::new(),
            history_cursor: None,
            is_running: false,
            rx: None,
            cancel_flag: None,
        }
    }

    pub fn update_title(&mut self) {
        let folder_name = self
            .cwd
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| self.cwd.to_string_lossy().to_string());
        self.title = format!("TTY #{}: {}", self.id, folder_name);
    }

    pub fn set_cwd(&mut self, new_dir: &Path) {
        if new_dir.exists() && new_dir.is_dir() {
            let clean = strip_windows_unc_prefix(
                std::fs::canonicalize(new_dir).unwrap_or_else(|_| new_dir.to_path_buf()),
            );
            self.cwd = clean;
            self.update_title();
            self.lines.push(TerminalLine::plain(
                format!("📂 Working directory synced to: {}", self.cwd.display()),
                egui::Color32::from_rgb(52, 211, 153),
            ));
        }
    }

    pub fn poll_output(&mut self) -> bool {
        let mut updated = false;
        let mut finished = false;
        if let Some(rx) = &self.rx {
            while let Ok(ev) = rx.try_recv() {
                updated = true;
                match ev {
                    TtyEvent::StdoutLine(s) => {
                        self.lines.push(TerminalLine::from_ansi(&s, false));
                    }
                    TtyEvent::StderrLine(s) => {
                        self.lines.push(TerminalLine::from_ansi(&s, true));
                    }
                    TtyEvent::Finished(code) => {
                        if code != 0 {
                            self.lines.push(TerminalLine::plain(
                                format!("[Process exited with code {}]", code),
                                egui::Color32::from_rgb(251, 191, 36),
                            ));
                        }
                        finished = true;
                    }
                }
            }
        }
        if finished {
            self.is_running = false;
            self.rx = None;
            self.cancel_flag = None;
        }
        if self.lines.len() > 2000 {
            let drain = self.lines.len() - 2000;
            self.lines.drain(0..drain);
        }
        updated
    }

    pub fn execute_command(&mut self, raw_cmd: &str) {
        let cmd = raw_cmd.trim().to_string();
        if cmd.is_empty() {
            return;
        }

        self.history.push(cmd.clone());
        self.history_cursor = None;

        // Echo prompt + command
        self.lines.push(TerminalLine::plain(
            format!("{} > {}", self.cwd.display(), cmd),
            egui::Color32::from_rgb(250, 204, 21),
        ));

        // Handle built-in clear
        if cmd.eq_ignore_ascii_case("cls") || cmd.eq_ignore_ascii_case("clear") {
            self.lines.clear();
            return;
        }

        // Handle built-in cd / directory change
        if cmd == ".." {
            if let Some(p) = self.cwd.parent().map(|p| p.to_path_buf()) {
                self.set_cwd(&p);
            }
            return;
        }
        if let Some(rest) = cmd
            .strip_prefix("cd ")
            .or_else(|| cmd.strip_prefix("Set-Location "))
        {
            let target_str = rest.trim().trim_matches('"').trim_matches('\'');
            let candidate = if Path::new(target_str).is_absolute() {
                PathBuf::from(target_str)
            } else {
                self.cwd.join(target_str)
            };
            if candidate.exists() && candidate.is_dir() {
                self.set_cwd(&candidate);
            } else {
                self.lines.push(TerminalLine::plain(
                    format!("cd: directory does not exist: {}", candidate.display()),
                    egui::Color32::from_rgb(248, 113, 113),
                ));
            }
            return;
        }

        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_clone = Arc::clone(&cancel);
        let cwd_clone = self.cwd.clone();
        let shell_kind = self.shell;

        self.is_running = true;
        self.rx = Some(rx);
        self.cancel_flag = Some(cancel);

        thread::spawn(move || {
            let mut command = match shell_kind {
                ShellKind::PowerShell => {
                    let wrapped_ps = format!(
                        "[Console]::InputEncoding = [System.Text.Encoding]::UTF8; \
                         [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
                         $OutputEncoding = [System.Text.Encoding]::UTF8; \
                         & {{ {} }} | Out-String -Stream -Width 160",
                        cmd
                    );
                    let mut c = Command::new("powershell");
                    c.args(["-NoLogo", "-NoProfile", "-Command", &wrapped_ps]);
                    c
                }
                ShellKind::Cmd => {
                    let wrapped_cmd = format!("chcp 65001 >nul & {}", cmd);
                    let mut c = Command::new("cmd");
                    c.args(["/C", &wrapped_cmd]);
                    c
                }
                ShellKind::BashOrSh => {
                    let mut c = Command::new("sh");
                    c.args(["-c", &cmd]);
                    c
                }
            };

            command
                .current_dir(&cwd_clone)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());

            #[cfg(target_os = "windows")]
            {
                use std::os::windows::process::CommandExt;
                command.creation_flags(0x08000000); // CREATE_NO_WINDOW
            }

            match command.spawn() {
                Ok(mut child) => {
                    let stdout = child.stdout.take();
                    let stderr = child.stderr.take();

                    let tx_out = tx.clone();
                    let cancel_out = Arc::clone(&cancel_clone);
                    let out_handle = thread::spawn(move || {
                        if let Some(out) = stdout {
                            let mut reader = BufReader::new(out);
                            let mut raw_buf = Vec::new();
                            while let Ok(n) = reader.read_until(b'\n', &mut raw_buf) {
                                if n == 0 || cancel_out.load(Ordering::Relaxed) {
                                    break;
                                }
                                let line = decode_console_bytes(&raw_buf);
                                raw_buf.clear();
                                let _ = tx_out.send(TtyEvent::StdoutLine(line));
                            }
                        }
                    });

                    let tx_err = tx.clone();
                    let cancel_err = Arc::clone(&cancel_clone);
                    let err_handle = thread::spawn(move || {
                        if let Some(err) = stderr {
                            let mut reader = BufReader::new(err);
                            let mut raw_buf = Vec::new();
                            while let Ok(n) = reader.read_until(b'\n', &mut raw_buf) {
                                if n == 0 || cancel_err.load(Ordering::Relaxed) {
                                    break;
                                }
                                let line = decode_console_bytes(&raw_buf);
                                raw_buf.clear();
                                let _ = tx_err.send(TtyEvent::StderrLine(line));
                            }
                        }
                    });

                    let status_code = loop {
                        if cancel_clone.load(Ordering::Relaxed) {
                            let _ = child.kill();
                            break -1;
                        }
                        match child.try_wait() {
                            Ok(Some(status)) => break status.code().unwrap_or(0),
                            Ok(None) => thread::sleep(std::time::Duration::from_millis(25)),
                            Err(_) => break -1,
                        }
                    };

                    let _ = out_handle.join();
                    let _ = err_handle.join();
                    let _ = tx.send(TtyEvent::Finished(status_code));
                }
                Err(e) => {
                    let _ = tx.send(TtyEvent::StderrLine(format!(
                        "Failed to start shell {}: {}",
                        shell_kind.label(),
                        e
                    )));
                    let _ = tx.send(TtyEvent::Finished(-1));
                }
            }
        });
    }

    pub fn kill_running(&mut self) {
        if let Some(flag) = &self.cancel_flag {
            flag.store(true, Ordering::Relaxed);
        }
        self.lines.push(TerminalLine::plain(
            "^C (Interrupt sent)",
            egui::Color32::from_rgb(248, 113, 113),
        ));
    }

    pub fn tab_autocomplete(&mut self) {
        let tokens: Vec<&str> = self.input_line.split_whitespace().collect();
        let prefix = tokens.last().copied().unwrap_or("");
        if let Ok(rd) = std::fs::read_dir(&self.cwd) {
            for entry in rd.flatten() {
                if let Some(name) = entry.file_name().to_str() {
                    if name.to_lowercase().starts_with(&prefix.to_lowercase()) {
                        if tokens.len() <= 1 && !self.input_line.contains(' ') {
                            self.input_line = name.to_string();
                        } else if let Some(idx) = self.input_line.rfind(prefix) {
                            self.input_line.replace_range(idx.., name);
                        }
                        break;
                    }
                }
            }
        }
    }
}

pub struct TtyManager {
    pub sessions: Vec<TtySession>,
    pub active_session: usize,
    pub auto_sync_with_explorer: bool,
    next_id: usize,
}

impl TtyManager {
    pub fn new(initial_dir: PathBuf) -> Self {
        let default_shell = if cfg!(target_os = "windows") {
            ShellKind::PowerShell
        } else {
            ShellKind::BashOrSh
        };
        let first = TtySession::new(1, initial_dir, default_shell);
        Self {
            sessions: vec![first],
            active_session: 0,
            auto_sync_with_explorer: false,
            next_id: 2,
        }
    }

    pub fn open_new_session_in_dir(&mut self, dir: PathBuf) -> usize {
        let shell = self
            .sessions
            .get(self.active_session)
            .map(|s| s.shell)
            .unwrap_or(if cfg!(target_os = "windows") {
                ShellKind::PowerShell
            } else {
                ShellKind::BashOrSh
            });
        let id = self.next_id;
        self.next_id += 1;
        self.sessions.push(TtySession::new(id, dir, shell));
        self.active_session = self.sessions.len() - 1;
        self.active_session
    }

    pub fn active_session_mut(&mut self) -> &mut TtySession {
        let idx = self
            .active_session
            .min(self.sessions.len().saturating_sub(1));
        self.active_session = idx;
        &mut self.sessions[idx]
    }

    pub fn poll_all(&mut self, ctx: &egui::Context) {
        let mut any_running = false;
        let mut any_updated = false;
        for session in &mut self.sessions {
            if session.poll_output() {
                any_updated = true;
            }
            if session.is_running {
                any_running = true;
            }
        }
        if any_running || any_updated {
            ctx.request_repaint_after(std::time::Duration::from_millis(40));
        }
    }

    /// Renders the built-in TTY panel (can be docked at Bottom, Top, or inside a Floating window).
    /// Uses an explicit `panel_height` lock when docked so the panel never auto-expands on its own.
    pub fn render_ui(
        &mut self,
        ui: &mut egui::Ui,
        active_explorer_dir: &Path,
        panel_height: &mut f32,
        is_docked: bool,
        i18n: &I18n,
        is_ko: bool,
    ) {
        if self.auto_sync_with_explorer {
            let cur_tty_dir = self.active_session_mut().cwd.clone();
            if cur_tty_dir != active_explorer_dir {
                self.active_session_mut().set_cwd(active_explorer_dir);
            }
        }

        // Manual drag-resize handle when docked (prevents any unexpected auto-growth while allowing user drag)
        if is_docked {
            let (splitter_rect, splitter_resp) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), 4.0),
                egui::Sense::drag(),
            );
            if splitter_resp.hovered() || splitter_resp.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
            }
            if splitter_resp.hovered() || splitter_resp.dragged() {
                ui.painter().rect_filled(
                    splitter_rect,
                    2.0,
                    ui.visuals().selection.stroke.color,
                );
            }
            if splitter_resp.dragged() {
                let delta_y = splitter_resp.drag_delta().y;
                if delta_y.abs() > 0.0 {
                    *panel_height = (*panel_height - delta_y).clamp(140.0, 520.0);
                }
            }
        }

        // Top Terminal Tab Bar & Controls
        ui.horizontal_wrapped(|ui| {
            ui.strong("💻 TTY:");
            let mut close_idx = None;
            for (idx, session) in self.sessions.iter().enumerate() {
                let selected = idx == self.active_session;
                let status_dot = if session.is_running { "⏳ " } else { "" };
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(selected, format!("{}{}", status_dot, session.title))
                        .clicked()
                    {
                        self.active_session = idx;
                    }
                    if self.sessions.len() > 1 && ui.small_button("✖").clicked() {
                        close_idx = Some(idx);
                    }
                });
            }
            if let Some(cidx) = close_idx {
                self.sessions.remove(cidx);
                if self.active_session >= self.sessions.len() {
                    self.active_session = self.sessions.len().saturating_sub(1);
                }
            }

            if ui.button(i18n.tty_new_in_current_dir()).clicked() {
                self.open_new_session_in_dir(active_explorer_dir.to_path_buf());
            }

            if ui.button(i18n.tty_sync_dir()).clicked() {
                self.active_session_mut().set_cwd(active_explorer_dir);
            }

            ui.checkbox(
                &mut self.auto_sync_with_explorer,
                if is_ko {
                    "폴더 자동 동기화"
                } else {
                    "Auto-Sync Dir"
                },
            );

            ui.separator();
            let current_shell = self.active_session_mut().shell;
            egui::ComboBox::from_id_salt("tty_shell_selector")
                .selected_text(current_shell.label())
                .width(105.0)
                .show_ui(ui, |ui| {
                    let s = &mut self.active_session_mut().shell;
                    ui.selectable_value(s, ShellKind::PowerShell, "PowerShell");
                    ui.selectable_value(s, ShellKind::Cmd, "CMD");
                    ui.selectable_value(s, ShellKind::BashOrSh, "Bash/Sh");
                });

            if self.active_session_mut().is_running {
                if ui
                    .button(
                        egui::RichText::new("⏹ Ctrl+C (Kill)")
                            .color(egui::Color32::from_rgb(248, 113, 113)),
                    )
                    .clicked()
                {
                    self.active_session_mut().kill_running();
                }
            }

            if ui
                .small_button(if is_ko { "지우기 (Clear)" } else { "Clear" })
                .clicked()
            {
                self.active_session_mut().lines.clear();
            }

            if is_docked {
                ui.separator();
                if ui
                    .small_button("➖")
                    .on_hover_text(if is_ko { "터미널 높이 축소" } else { "Decrease TTY height" })
                    .clicked()
                {
                    *panel_height = (*panel_height - 30.0).clamp(140.0, 520.0);
                }
                if ui
                    .small_button("➕")
                    .on_hover_text(if is_ko { "터미널 높이 확대" } else { "Increase TTY height" })
                    .clicked()
                {
                    *panel_height = (*panel_height + 30.0).clamp(140.0, 520.0);
                }
            }
        });

        ui.separator();

        // Scrollable Terminal Output Area with strictly bounded height (never pushes parent panel)
        let session = self.active_session_mut();
        let scroll_h = if is_docked {
            (*panel_height - 104.0).max(48.0)
        } else {
            (ui.available_height() - 62.0).clamp(90.0, 520.0)
        };
        egui::Frame::canvas(ui.style())
            .fill(egui::Color32::from_rgb(12, 15, 21))
            .rounding(egui::Rounding::same(6.0))
            .inner_margin(egui::Margin::same(8.0))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt(format!("tty_output_scroll_{}", session.id))
                    .max_height(scroll_h)
                    .auto_shrink([false, false])
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        for line in &session.lines {
                            ui.horizontal_wrapped(|ui| {
                                for span in &line.spans {
                                    let mut rt = egui::RichText::new(&span.text)
                                        .monospace()
                                        .color(span.color);
                                    if span.bold {
                                        rt = rt.strong();
                                    }
                                    ui.label(rt);
                                }
                            });
                        }
                    });
            });

        // Bottom Prompt Input Line
        ui.horizontal(|ui| {
            ui.colored_label(
                egui::Color32::from_rgb(52, 211, 153),
                format!("{} >", session.cwd.display()),
            );
            let input_resp = ui.add(
                egui::TextEdit::singleline(&mut session.input_line)
                    .font(egui::TextStyle::Monospace)
                    .desired_width((ui.available_width() - 90.0).max(120.0))
                    .hint_text(if is_ko {
                        "명령어 입력 (Enter 실행, ↑/↓ 기록, Tab 자동완성)..."
                    } else {
                        "Enter command (Enter to run, Up/Down history, Tab autocomplete)..."
                    }),
            );

            let enter_pressed = (input_resp.lost_focus() || input_resp.has_focus())
                && ui.input(|i| i.key_pressed(egui::Key::Enter));

            if enter_pressed {
                let cmd = session.input_line.clone();
                session.input_line.clear();
                session.execute_command(&cmd);
                input_resp.request_focus();
            } else if input_resp.has_focus() {
                if ui.input(|i| i.key_pressed(egui::Key::ArrowUp)) {
                    if !session.history.is_empty() {
                        let next_idx = match session.history_cursor {
                            Some(c) => c.saturating_sub(1),
                            None => session.history.len() - 1,
                        };
                        session.history_cursor = Some(next_idx);
                        session.input_line = session.history[next_idx].clone();
                    }
                } else if ui.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
                    if let Some(c) = session.history_cursor {
                        if c + 1 < session.history.len() {
                            session.history_cursor = Some(c + 1);
                            session.input_line = session.history[c + 1].clone();
                        } else {
                            session.history_cursor = None;
                            session.input_line.clear();
                        }
                    }
                } else if ui.input(|i| i.key_pressed(egui::Key::Tab)) {
                    session.tab_autocomplete();
                }
            }

            if ui
                .button(if is_ko { "▶ 실행" } else { "▶ Run" })
                .clicked()
            {
                let cmd = session.input_line.clone();
                session.input_line.clear();
                session.execute_command(&cmd);
                input_resp.request_focus();
            }
        });
    }
}

/// Decodes console output bytes safely:
/// 1. Tries strict UTF-8 first
/// 2. Falls back to CP949 / EUC-KR (standard Korean Windows console encoding) so Korean output never breaks
pub fn decode_console_bytes(raw: &[u8]) -> String {
    let trimmed = raw
        .strip_suffix(b"\r\n")
        .or_else(|| raw.strip_suffix(b"\n"))
        .unwrap_or(raw);
    if let Ok(utf8_str) = std::str::from_utf8(trimmed) {
        return utf8_str.to_string();
    }
    let (cow, _, _) = encoding_rs::EUC_KR.decode(trimmed);
    cow.into_owned()
}
