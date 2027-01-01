use crate::fs_engine::{format_bytes, read_directory_entries, SortSpec};
use crate::i18n::I18n;
use crate::tabs_windows::strip_windows_unc_prefix;
use eframe::egui;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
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

/// What a piece of terminal text is. The colour comes from the palette of the theme in
/// use when the line is drawn, so old lines follow a theme change too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TermColor {
    Text,
    Muted,
    Faint,
    Accent,
    Success,
    Warning,
    Danger,
    /// One of the eight ANSI colours, 0 (black) to 7 (white); bright ones share them.
    Ansi(u8),
    /// The colour of a file kind in a directory listing.
    Kind(crate::ui_kit::FileKind),
}

impl TermColor {
    pub fn resolve(self, p: &crate::ui_kit::Palette) -> egui::Color32 {
        use crate::ui_kit::FileKind;
        match self {
            Self::Text => p.text,
            Self::Muted => p.text_2,
            Self::Faint => p.text_3,
            Self::Accent => p.accent_text,
            Self::Success => p.success,
            Self::Warning => p.warning,
            Self::Danger => p.danger,
            Self::Ansi(n) => match n {
                0 => p.text_3,
                1 => p.danger,
                2 => p.success,
                3 => p.warning,
                4 => p.file_kind(FileKind::Document),
                5 if p.is_dark() => egui::Color32::from_rgb(0xB9, 0x8A, 0xF0),
                5 => egui::Color32::from_rgb(0x8E, 0x4E, 0xC6),
                6 => p.file_kind(FileKind::Image),
                _ => p.text,
            },
            Self::Kind(kind) => p.file_kind(kind),
        }
    }
}

/// The background of the terminal output.
pub fn terminal_background(p: &crate::ui_kit::Palette) -> egui::Color32 {
    p.bg_surface
}

#[derive(Debug, Clone)]
pub struct AnsiSpan {
    pub text: String,
    pub color: TermColor,
    pub bold: bool,
}

#[derive(Debug, Clone)]
pub struct TerminalLine {
    pub spans: Vec<AnsiSpan>,
    pub is_error: bool,
}

impl TerminalLine {
    pub fn plain(text: impl Into<String>, color: TermColor) -> Self {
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
            TermColor::Danger
        } else {
            TermColor::Text
        };
        Self {
            spans: parse_ansi_spans(raw, default_color),
            is_error,
        }
    }
}

pub fn parse_ansi_spans(input: &str, default_color: TermColor) -> Vec<AnsiSpan> {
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
                                    30 | 90 => current_color = TermColor::Ansi(0),
                                    31 | 91 => current_color = TermColor::Ansi(1),
                                    32 | 92 => current_color = TermColor::Ansi(2),
                                    33 | 93 => current_color = TermColor::Ansi(3),
                                    34 | 94 => current_color = TermColor::Ansi(4),
                                    35 | 95 => current_color = TermColor::Ansi(5),
                                    36 | 96 => current_color = TermColor::Ansi(6),
                                    37 | 97 => current_color = TermColor::Ansi(7),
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

const DONE_MARKER: &str = "__AICMD_DONE__";

/// Bytes the TTY `cat`/`type` fast path reads on the UI thread.
///
/// The fast path already shows at most 500 lines. 1 MiB covers that prefix for
/// ordinary text, and it bounds the stall if someone `cat`s a multi-gigabyte
/// file or a growing log. A larger regular file shows this prefix and a
/// truncation line instead of reading the rest on the UI thread.
pub(crate) const CAT_FAST_READ_LIMIT: u64 = 1024 * 1024;

/// Opens `path` for the cat fast path. On Unix the open is `O_NONBLOCK`, so a
/// FIFO that replaced a regular file after the first `metadata` check returns
/// instead of waiting for a writer. The opened handle is then checked with
/// `fstat`. `Ok(None)` means the handle is not a regular file.
///
/// `O_NONBLOCK` is left set on a regular file. POSIX says that flag does not
/// change reads of a regular file: data is returned, or 0 at end of file.
/// Clearing it would need `fcntl`, which this path does not add.
fn open_cat_fast_path(path: &Path) -> std::io::Result<Option<std::fs::File>> {
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)?
    };
    #[cfg(not(unix))]
    let file = std::fs::File::open(path)?;
    if !file.metadata()?.is_file() {
        return Ok(None);
    }
    Ok(Some(file))
}

fn read_cat_fast_path(path: &Path, limit: u64) -> std::io::Result<Option<(Vec<u8>, bool)>> {
    let Some(mut file) = open_cat_fast_path(path)? else {
        return Ok(None);
    };
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut total = 0u64;
    loop {
        if total >= limit {
            let mut extra = [0u8; 1];
            let n = file.read(&mut extra)?;
            return Ok(Some((buf, n > 0)));
        }
        let want = ((limit - total) as usize).min(chunk.len());
        let n = file.read(&mut chunk[..want])?;
        if n == 0 {
            return Ok(Some((buf, false)));
        }
        buf.extend_from_slice(&chunk[..n]);
        total += n as u64;
    }
}

struct PersistentShell {
    shell_kind: ShellKind,
    stdin_tx: mpsc::Sender<String>,
    child_pid: u32,
    /// The live child. `None` after it has been waited for.
    child: Option<std::process::Child>,
    stop_flag: Arc<AtomicBool>,
    /// The process group (or the Windows job) was already signalled. After the
    /// group is empty its pgid can be reused, so a later drop must not signal it.
    group_signalled: bool,
    /// No job, so the background reap falls back to `taskkill /T`.
    #[cfg(windows)]
    needs_taskkill: bool,
    /// Descendants stay in this job. Closing it kills them.
    #[cfg(windows)]
    job: Option<winjob::Job>,
}

impl PersistentShell {
    fn spawn(
        shell_kind: ShellKind,
        initial_cwd: &Path,
        event_tx: mpsc::Sender<TtyEvent>,
        repaint_ctx: Arc<Mutex<Option<egui::Context>>>,
    ) -> Option<Self> {
        let mut command = match shell_kind {
            ShellKind::PowerShell => {
                let mut c = Command::new("powershell");
                c.args(["-NoLogo", "-NoProfile", "-NoExit", "-Command", "-"]);
                c
            }
            ShellKind::Cmd => {
                let mut c = Command::new("cmd");
                c.args(["/Q", "/K"]);
                c
            }
            ShellKind::BashOrSh => Command::new("sh"),
        };

        command
            .current_dir(initial_cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
            // Suspended until it is inside the job, so it cannot start a
            // process outside the job first. No console window.
            command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
        }
        // The shell leads a new process group. A normal Drop or window close
        // signals that group only. A process that left it (`setsid`) is not
        // signalled. PDEATHSIG below is not that path.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::process::CommandExt;
            unsafe {
                command.pre_exec(|| {
                    // SAFETY: async-signal-safe. If the app is killed and Drop
                    // never runs, this kills the shell only. The group is reaped
                    // on a normal Drop or window close, not here. A parent of 1
                    // means the app is already gone, so the child must not exec.
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::getppid() == 1 {
                        libc::_exit(1);
                    }
                    Ok(())
                });
            }
        }

        let mut child = command.spawn().ok()?;
        #[cfg(windows)]
        let tied = winjob::tie(&mut child)?;
        let child_pid = child.id();
        let mut stdin = child.stdin.take()?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let (stdin_tx, stdin_rx) = mpsc::channel::<String>();
        let stop_flag = Arc::new(AtomicBool::new(false));

        // Pre-warm UTF-8 console encoding immediately on shell startup
        let init_line = match shell_kind {
            ShellKind::PowerShell => Some(
                "[Console]::InputEncoding = [System.Text.Encoding]::UTF8; \
                 [Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
                 $OutputEncoding = [System.Text.Encoding]::UTF8; \
                 function prompt { '' }\n"
                    .to_string(),
            ),
            ShellKind::Cmd => Some("chcp 65001 >nul\r\n".to_string()),
            ShellKind::BashOrSh => None,
        };
        if let Some(init) = init_line {
            let _ = stdin.write_all(init.as_bytes());
            let _ = stdin.flush();
        }

        // Stdin writer thread. The child stays with the shell so drop can
        // wait for it; this thread only writes.
        let stop_in = Arc::clone(&stop_flag);
        thread::spawn(move || {
            while let Ok(line) = stdin_rx.recv() {
                if stop_in.load(Ordering::Relaxed) {
                    break;
                }
                if stdin.write_all(line.as_bytes()).is_err() || stdin.flush().is_err() {
                    break;
                }
            }
        });

        // Stdout streaming reader thread (with immediate UI repaint wakeup)
        let tx_out = event_tx.clone();
        let stop_out = Arc::clone(&stop_flag);
        let ctx_out = Arc::clone(&repaint_ctx);
        thread::spawn(move || {
            if let Some(out) = stdout {
                let mut reader = BufReader::new(out);
                let mut raw_buf = Vec::new();
                while let Ok(n) = reader.read_until(b'\n', &mut raw_buf) {
                    if n == 0 || stop_out.load(Ordering::Relaxed) {
                        break;
                    }
                    let line = decode_console_bytes(&raw_buf);
                    raw_buf.clear();
                    if line.contains(DONE_MARKER) {
                        let _ = tx_out.send(TtyEvent::Finished(0));
                    } else {
                        let _ = tx_out.send(TtyEvent::StdoutLine(line));
                    }
                    if let Ok(guard) = ctx_out.lock() {
                        if let Some(ctx) = guard.as_ref() {
                            ctx.request_repaint();
                        }
                    }
                }
            }
        });

        // Stderr streaming reader thread (with immediate UI repaint wakeup)
        let tx_err = event_tx;
        let stop_err = Arc::clone(&stop_flag);
        let ctx_err = repaint_ctx;
        thread::spawn(move || {
            if let Some(err) = stderr {
                let mut reader = BufReader::new(err);
                let mut raw_buf = Vec::new();
                while let Ok(n) = reader.read_until(b'\n', &mut raw_buf) {
                    if n == 0 || stop_err.load(Ordering::Relaxed) {
                        break;
                    }
                    let line = decode_console_bytes(&raw_buf);
                    raw_buf.clear();
                    let _ = tx_err.send(TtyEvent::StderrLine(line));
                    if let Ok(guard) = ctx_err.lock() {
                        if let Some(ctx) = guard.as_ref() {
                            ctx.request_repaint();
                        }
                    }
                }
            }
        });

        #[cfg(windows)]
        let (needs_taskkill, job) = tied.into_parts();
        Some(Self {
            shell_kind,
            stdin_tx,
            child_pid,
            child: Some(child),
            stop_flag,
            group_signalled: false,
            #[cfg(windows)]
            needs_taskkill,
            #[cfg(windows)]
            job,
        })
    }

    /// Reaps a shell that already exited, so it does not stay a zombie while
    /// the window is still open. The group is signalled first, while this pid
    /// is still ours, so a background child is not left behind and the pgid
    /// is not signalled again after it can be reused.
    fn reap_if_exited(&mut self) {
        if self.child.is_none() || !self.leader_has_exited() {
            return;
        }
        self.signal_group();
        let Some(mut child) = self.child.take() else {
            return;
        };
        self.stop_flag.store(true, Ordering::Relaxed);
        // `taskkill /F /T` has to run while this pid is still our child.
        // `try_wait` reaps the leader, and the pid can be reused before a
        // later `taskkill` runs.
        #[cfg(windows)]
        self.taskkill_before_reap();
        #[cfg(all(test, windows))]
        note_reap("try_wait");
        match child.try_wait() {
            Ok(Some(_)) => {
                #[cfg(unix)]
                self.reap_group();
            }
            _ => {
                // waitid said it had exited, but the status is not collected
                // yet. Finish off the UI thread.
                self.finish_later(child);
            }
        }
    }

    /// `true` when the leader has exited and has not been waited for.
    #[cfg(unix)]
    fn leader_has_exited(&self) -> bool {
        let mut info = std::mem::MaybeUninit::<libc::siginfo_t>::zeroed();
        // SAFETY: `info` is writable. WNOWAIT leaves the child waitable, so
        // the pid cannot be reused before `signal_group`.
        let rc = unsafe {
            libc::waitid(
                libc::P_PID,
                self.child_pid as libc::id_t,
                info.as_mut_ptr(),
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if rc != 0 {
            return false;
        }
        // SAFETY: waitid wrote `info` on success. si_pid is 0 when no child
        // was ready.
        let info = unsafe { info.assume_init() };
        let pid = unsafe { info.si_pid() };
        pid == self.child_pid as libc::pid_t
    }

    /// `true` when the leader has exited. Does not reap it.
    #[cfg(windows)]
    fn leader_has_exited(&self) -> bool {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        let Some(child) = self.child.as_ref() else {
            return false;
        };
        // SAFETY: the handle belongs to `child` and outlives the call.
        // A zero timeout does not wait.
        let state = unsafe { WaitForSingleObject(child.as_raw_handle() as _, 0) };
        state == 0
    }

    /// Signals the process group once, before the leader is waited for.
    /// Only processes still in the group are signalled. On Windows, closing
    /// the job kills descendants that are still in it; without a job the
    /// background reap uses `taskkill /T`.
    fn signal_group(&mut self) {
        if self.group_signalled || self.child_pid == 0 {
            return;
        }
        self.group_signalled = true;
        #[cfg(unix)]
        {
            let pid = self.child_pid as libc::pid_t;
            if pid > 0 {
                // SAFETY: this pid is still our child (not waited for) and
                // leads the group created at spawn. A negative pid signals
                // that group only, not a process that has left it.
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                }
                #[cfg(test)]
                note_group_signal(self.child_pid);
            }
        }
        #[cfg(windows)]
        {
            // Drop closes the job handle. KILL_ON_JOB_CLOSE ends the tree.
            if self.job.take().is_none() {
                self.needs_taskkill = true;
            }
        }
    }

    /// Kills the tree on this thread, before `try_wait` reaps the leader.
    /// A background `taskkill` can run after the pid has been reused.
    #[cfg(windows)]
    fn taskkill_before_reap(&mut self) {
        if !self.needs_taskkill {
            return;
        }
        self.needs_taskkill = false;
        winjob::taskkill(self.child_pid);
    }

    /// Waits for `child` off the UI thread. The signal already happened.
    fn finish_later(&mut self, child: std::process::Child) {
        let pgid = self.child_pid;
        #[cfg(windows)]
        let taskkill = std::mem::replace(&mut self.needs_taskkill, false);
        thread::spawn(move || {
            #[cfg(windows)]
            if taskkill {
                winjob::taskkill(pgid);
            }
            // The leader was already signalled. `kill` does not wait; `wait`
            // collects it so it is not a zombie. Both stay off the UI thread.
            let mut child = child;
            let _ = child.kill();
            let _ = child.wait();
            #[cfg(unix)]
            reap_group_id(pgid);
        });
    }

    fn send_command(&self, cwd: &Path, cmd: &str) -> Result<(), DispatchError> {
        let payload = shell_payload(self.shell_kind, cwd, cmd).map_err(DispatchError::Quote)?;
        if self.stdin_tx.send(payload).is_ok() {
            Ok(())
        } else {
            Err(DispatchError::Closed)
        }
    }

    fn terminate(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        // Already reaped, and the group was signalled then. Do not signal the
        // old pgid again.
        let Some(child) = self.child.take() else {
            return;
        };
        self.signal_group();
        self.finish_later(child);
    }

    #[cfg(unix)]
    fn reap_group(&self) {
        reap_group_id(self.child_pid);
    }
}

enum DispatchError {
    /// The working directory cannot be written into this shell's `cd`.
    Quote(String),
    /// The shell's stdin pipe is gone.
    Closed,
}

/// POSIX single quotes. `'` is closed, escaped, and reopened.
fn quote_posix_cwd(cwd: &str) -> String {
    format!("'{}'", cwd.replace('\'', "'\\''"))
}

/// PowerShell single quotes. `'` is doubled. `$`, backtick, and `"` stay literal.
fn quote_powershell_cwd(cwd: &str) -> String {
    format!("'{}'", cwd.replace('\'', "''"))
}

/// CMD double quotes. `"`, `%`, and line breaks cannot be quoted safely on the
/// interactive command line, so those paths are refused. A trailing `\` is
/// doubled so it does not escape the closing quote. `&|<>^` are literal inside
/// the quotes.
fn quote_cmd_cwd(cwd: &str) -> Result<String, String> {
    if cwd.is_empty() {
        return Err("the working directory is empty".to_string());
    }
    if cwd
        .chars()
        .any(|ch| matches!(ch, '"' | '%' | '\n' | '\r' | '\0'))
    {
        return Err(format!("CMD cannot quote this working directory: {cwd}"));
    }
    let mut quoted = String::from("\"");
    quoted.push_str(cwd);
    if cwd.ends_with('\\') {
        quoted.push('\\');
    }
    quoted.push('"');
    Ok(quoted)
}

fn shell_payload(kind: ShellKind, cwd: &Path, cmd: &str) -> Result<String, String> {
    let cwd_str = cwd.to_string_lossy();
    match kind {
        ShellKind::PowerShell => {
            let escaped_cwd = quote_powershell_cwd(&cwd_str);
            Ok(format!(
                "Set-Location -LiteralPath {escaped_cwd}; & {{ {cmd} }} | Out-String -Stream -Width 160; [Console]::Out.WriteLine('{DONE_MARKER}')\n"
            ))
        }
        ShellKind::Cmd => {
            let quoted = quote_cmd_cwd(&cwd_str)?;
            Ok(format!("cd /d {quoted} & {cmd} & echo {DONE_MARKER}\r\n"))
        }
        ShellKind::BashOrSh => {
            let quoted = quote_posix_cwd(&cwd_str);
            Ok(format!("cd {quoted} && {cmd}; echo {DONE_MARKER}\n"))
        }
    }
}

/// Collects children in `pgid` that were reparented to us. Does not block.
#[cfg(unix)]
fn reap_group_id(pgid: u32) {
    let pgid = pgid as libc::pid_t;
    if pgid <= 0 {
        return;
    }
    let mut status = 0;
    for _ in 0..32 {
        // SAFETY: this process group belongs to the shell we just killed.
        // WNOHANG does not block. A negative id waits for that group only,
        // not for other children of this process.
        let got = unsafe { libc::waitpid(-pgid, &mut status, libc::WNOHANG) };
        if got <= 0 {
            break;
        }
    }
}

impl Drop for PersistentShell {
    fn drop(&mut self) {
        self.terminate();
    }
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
    pub rx: mpsc::Receiver<TtyEvent>,
    event_tx: mpsc::Sender<TtyEvent>,
    repaint_ctx: Arc<Mutex<Option<egui::Context>>>,
    persistent_shell: Option<PersistentShell>,
}

impl TtySession {
    pub fn new(id: usize, cwd: PathBuf, shell: ShellKind) -> Self {
        let clean_cwd = strip_windows_unc_prefix(std::fs::canonicalize(&cwd).unwrap_or(cwd));
        let folder_name = clean_cwd
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("root")
            .to_string();
        let title = format!("TTY #{id}: {folder_name}");

        let mut lines = Vec::new();
        lines.push(TerminalLine::plain(
            format!(
                "AI Commander Built-in TTY #{} ({}) — Ready in {}",
                id,
                shell.label(),
                clean_cwd.display()
            ),
            TermColor::Accent,
        ));
        lines.push(TerminalLine::plain(
            "Instant Console Engine active. Type commands directly, use Tab to autocomplete, or 'cd <dir>' to navigate.",
            TermColor::Muted,
        ));

        let (event_tx, rx) = mpsc::channel();
        let repaint_ctx = Arc::new(Mutex::new(None));
        let persistent_shell = PersistentShell::spawn(
            shell,
            &clean_cwd,
            event_tx.clone(),
            Arc::clone(&repaint_ctx),
        );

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
            rx,
            event_tx,
            repaint_ctx,
            persistent_shell,
        }
    }

    fn ensure_shell_ready(&mut self) {
        let needs_respawn = match &self.persistent_shell {
            Some(ps) => ps.shell_kind != self.shell || ps.stop_flag.load(Ordering::Relaxed),
            None => true,
        };
        if needs_respawn {
            if let Some(mut old) = self.persistent_shell.take() {
                old.terminate();
            }
            self.persistent_shell = PersistentShell::spawn(
                self.shell,
                &self.cwd,
                self.event_tx.clone(),
                Arc::clone(&self.repaint_ctx),
            );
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
        if !new_dir.is_absolute() {
            return;
        }
        if new_dir.exists() && new_dir.is_dir() {
            let clean = strip_windows_unc_prefix(
                std::fs::canonicalize(new_dir).unwrap_or_else(|_| new_dir.to_path_buf()),
            );
            self.cwd = clean;
            self.update_title();
            self.lines.push(TerminalLine::plain(
                format!("📂 Working directory synced to: {}", self.cwd.display()),
                TermColor::Success,
            ));
        }
    }

    /// The shell process, when it is still running and has not been reaped.
    pub fn shell_pid(&self) -> Option<u32> {
        self.persistent_shell
            .as_ref()
            .and_then(|shell| shell.child.is_some().then_some(shell.child_pid))
    }

    pub fn poll_output(&mut self) -> bool {
        if let Some(shell) = self.persistent_shell.as_mut() {
            shell.reap_if_exited();
        }
        let mut updated = false;
        while let Ok(ev) = self.rx.try_recv() {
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
                            format!("[Process exited with code {code}]"),
                            TermColor::Warning,
                        ));
                    }
                    self.is_running = false;
                }
            }
        }
        if self.lines.len() > 2000 {
            let drain = self.lines.len() - 2000;
            self.lines.drain(0..drain);
        }
        updated
    }

    /// Executes common filesystem & inspection commands natively in < 0.5ms for zero-latency feedback.
    /// Returns `true` if handled natively, or `false` to forward to the persistent shell process.
    fn try_execute_fast_builtin(&mut self, cmd: &str) -> bool {
        // Any command with pipes, redirection, backgrounding, or chained statements goes to real shell
        if cmd.contains('|')
            || cmd.contains('>')
            || cmd.contains('<')
            || cmd.contains(';')
            || cmd.contains('&')
        {
            return false;
        }

        let parts: Vec<&str> = cmd.split_whitespace().collect();
        let Some(&verb) = parts.first() else {
            return true;
        };
        let verb_lower = verb.to_ascii_lowercase();

        match verb_lower.as_str() {
            "pwd" | "gl" | "get-location" if parts.len() == 1 => {
                self.lines.push(TerminalLine::plain(
                    self.cwd.display().to_string(),
                    TermColor::Text,
                ));
                true
            }
            "ls" | "dir" | "ll" | "gci" | "get-childitem" => {
                // If option flags (like -Recurse, -Force, /s, /w) are passed, delegate to real shell
                if parts
                    .iter()
                    .skip(1)
                    .any(|p| p.starts_with('-') || p.starts_with('/'))
                {
                    return false;
                }
                let target_dir = if let Some(arg) = parts.get(1) {
                    let cleaned = arg.trim_matches('"').trim_matches('\'');
                    let p = Path::new(cleaned);
                    if p.is_absolute() {
                        p.to_path_buf()
                    } else {
                        self.cwd.join(p)
                    }
                } else {
                    self.cwd.clone()
                };

                match read_directory_entries(&target_dir, SortSpec::default(), "", true) {
                    Ok(entries) => {
                        self.lines.push(TerminalLine::plain(
                            format!(" Directory of {}", target_dir.display()),
                            TermColor::Muted,
                        ));
                        self.lines.push(TerminalLine::plain(
                            format!(
                                "{:<7} {:<17} {:>11}  {}",
                                "Mode", "LastWriteTime", "Length", "Name"
                            ),
                            TermColor::Faint,
                        ));
                        self.lines.push(TerminalLine::plain(
                            "------- ----------------- -----------  ------------------------",
                            TermColor::Faint,
                        ));

                        let mut dir_cnt = 0usize;
                        let mut file_cnt = 0usize;
                        let mut total_bytes = 0u64;

                        for e in entries {
                            if e.name == ".." {
                                continue;
                            }
                            let mode = if e.is_dir { "d----" } else { "-a---" };
                            let size_str = if e.is_dir {
                                dir_cnt += 1;
                                "<DIR>".to_string()
                            } else {
                                file_cnt += 1;
                                total_bytes += e.size;
                                format_bytes(e.size)
                            };
                            let color = TermColor::Kind(e.category.file_kind());
                            self.lines.push(TerminalLine {
                                spans: vec![
                                    AnsiSpan {
                                        text: format!(
                                            "{:<7} {:<17} {:>11}  ",
                                            mode, e.modified_str, size_str
                                        ),
                                        color: TermColor::Muted,
                                        bold: false,
                                    },
                                    AnsiSpan {
                                        text: format!("{} {}", e.category.icon_glyph(), e.name),
                                        color,
                                        bold: e.is_dir,
                                    },
                                ],
                                is_error: false,
                            });
                        }

                        self.lines.push(TerminalLine::plain(
                            format!(
                                "   {} File(s) ({}) | {} Dir(s)",
                                file_cnt,
                                format_bytes(total_bytes),
                                dir_cnt
                            ),
                            TermColor::Muted,
                        ));
                    }
                    Err(e) => {
                        self.lines.push(TerminalLine::plain(
                            format!("ls/dir error: {e}"),
                            TermColor::Danger,
                        ));
                    }
                }
                true
            }
            "cat" | "type" | "gc" | "get-content" if parts.len() == 2 => {
                let arg = parts[1].trim_matches('"').trim_matches('\'');
                if arg.starts_with('-') || arg.starts_with('/') {
                    return false;
                }
                let path = if Path::new(arg).is_absolute() {
                    PathBuf::from(arg)
                } else {
                    self.cwd.join(arg)
                };
                // `metadata` follows a symlink. A FIFO or device is not a
                // regular file, so this path does not open it: opening a FIFO
                // with no writer blocks the UI thread. Only a regular file
                // stays on the fast path.
                let meta = match std::fs::metadata(&path) {
                    Ok(meta) => meta,
                    Err(e) => {
                        self.lines.push(TerminalLine::plain(
                            format!("{}: {}", path.display(), e),
                            TermColor::Danger,
                        ));
                        return true;
                    }
                };
                if !meta.is_file() {
                    return false;
                }
                match read_cat_fast_path(&path, CAT_FAST_READ_LIMIT) {
                    Ok(Some((bytes, truncated))) => {
                        let text = decode_console_bytes(&bytes);
                        for line in text.lines().take(500) {
                            self.lines
                                .push(TerminalLine::plain(line.to_string(), TermColor::Text));
                        }
                        if truncated {
                            self.lines.push(TerminalLine::plain(
                                format!(
                                    "(showing the first {} of {}; the rest was not read)",
                                    format_bytes(CAT_FAST_READ_LIMIT),
                                    format_bytes(meta.len())
                                ),
                                TermColor::Muted,
                            ));
                        }
                        true
                    }
                    Ok(None) => false,
                    Err(e) => {
                        self.lines.push(TerminalLine::plain(
                            format!("{}: {}", path.display(), e),
                            TermColor::Danger,
                        ));
                        true
                    }
                }
            }
            _ => false,
        }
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
            TermColor::Warning,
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
                    TermColor::Danger,
                ));
            }
            return;
        }

        // Instant zero-latency fast path (<0.5ms) for ls, dir, pwd, cat/type
        if self.try_execute_fast_builtin(&cmd) {
            return;
        }

        // Otherwise execute via the warm persistent shell session
        self.ensure_shell_ready();
        self.is_running = true;
        let cwd_snapshot = self.cwd.clone();
        let sent = if let Some(ps) = &self.persistent_shell {
            ps.send_command(&cwd_snapshot, &cmd)
        } else {
            Err(DispatchError::Closed)
        };

        match sent {
            Ok(()) => {}
            Err(DispatchError::Quote(err)) => {
                self.is_running = false;
                self.lines.push(TerminalLine::plain(err, TermColor::Danger));
            }
            Err(DispatchError::Closed) => {
                // Fallback respawn if persistent shell pipe was closed
                self.persistent_shell = None;
                self.ensure_shell_ready();
                if let Some(ps) = &self.persistent_shell {
                    match ps.send_command(&cwd_snapshot, &cmd) {
                        Ok(()) => {}
                        Err(DispatchError::Quote(err)) => {
                            self.is_running = false;
                            self.lines.push(TerminalLine::plain(err, TermColor::Danger));
                        }
                        Err(DispatchError::Closed) => {
                            self.is_running = false;
                            self.lines.push(TerminalLine::plain(
                                "Failed to dispatch command to shell session.",
                                TermColor::Danger,
                            ));
                        }
                    }
                } else {
                    self.is_running = false;
                    self.lines.push(TerminalLine::plain(
                        "Failed to dispatch command to shell session.",
                        TermColor::Danger,
                    ));
                }
            }
        }
    }

    pub fn kill_running(&mut self) {
        if let Some(mut old) = self.persistent_shell.take() {
            old.terminate();
        }
        self.is_running = false;
        self.lines.push(TerminalLine::plain(
            "^C (Interrupted — shell reset)",
            TermColor::Danger,
        ));
        self.ensure_shell_ready();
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
    /// The window this dock is drawn in. Widget ids include it, so two docks
    /// do not share scroll or focus memory.
    pub window_id: usize,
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
            window_id: 0,
            next_id: 2,
        }
    }

    /// Shells that are still running in this dock.
    pub fn live_shell_pids(&self) -> Vec<u32> {
        self.sessions
            .iter()
            .filter_map(|session| session.shell_pid())
            .collect()
    }

    pub fn open_new_session_in_dir(&mut self, dir: PathBuf) -> usize {
        if !dir.is_absolute() {
            return self.active_session;
        }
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
            if let Ok(mut guard) = session.repaint_ctx.lock() {
                if guard.is_none() {
                    *guard = Some(ctx.clone());
                }
            }
            if session.poll_output() {
                any_updated = true;
            }
            if session.is_running {
                any_running = true;
            }
        }
        if any_running || any_updated {
            ctx.request_repaint_after(std::time::Duration::from_millis(8));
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
    ) {
        if self.auto_sync_with_explorer {
            let cur_tty_dir = self.active_session_mut().cwd.clone();
            if cur_tty_dir != active_explorer_dir {
                self.active_session_mut().set_cwd(active_explorer_dir);
            }
        }

        // Manual drag-resize handle when docked (prevents any unexpected auto-growth while allowing user drag)
        if is_docked {
            let (splitter_rect, splitter_resp) =
                ui.allocate_exact_size(egui::vec2(ui.available_width(), 4.0), egui::Sense::drag());
            if splitter_resp.hovered() || splitter_resp.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
            }
            if splitter_resp.hovered() || splitter_resp.dragged() {
                ui.painter()
                    .rect_filled(splitter_rect, 2.0, ui.visuals().selection.stroke.color);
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
                    if self.sessions.len() > 1 {
                        let close = ui.small_button("✖");
                        let close_name = format!("{} {}", i18n.common_close(), session.title);
                        if crate::ui_kit::named(close, egui::WidgetType::Button, &close_name, None)
                            .clicked()
                        {
                            close_idx = Some(idx);
                        }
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
                i18n.pick([
                    "폴더 자동 동기화",
                    "Auto-Sync Dir",
                    "フォルダーを自動同期",
                    "自动同步文件夹",
                    "Sincronizar carpeta",
                    "Ordner automatisch abgleichen",
                ]),
            );

            ui.separator();
            let current_shell = self.active_session_mut().shell;
            let shell_box =
                egui::ComboBox::from_id_salt(format!("tty_shell_selector_{}", self.window_id))
                    .selected_text(current_shell.label())
                    .width(105.0)
                    .show_ui(ui, |ui| {
                        let s = &mut self.active_session_mut().shell;
                        ui.selectable_value(s, ShellKind::PowerShell, "PowerShell");
                        ui.selectable_value(s, ShellKind::Cmd, "CMD");
                        ui.selectable_value(s, ShellKind::BashOrSh, "Bash/Sh");
                    });
            crate::ui_kit::name_if_empty(&shell_box.response, i18n.shell_choice());

            if self.active_session_mut().is_running
                && ui
                    .button(
                        egui::RichText::new("⏹ Ctrl+C (Kill)")
                            .color(crate::ui_kit::Palette::of_ctx(ui.ctx()).danger),
                    )
                    .clicked()
            {
                self.active_session_mut().kill_running();
            }

            if ui
                .small_button(i18n.pick([
                    "지우기 (Clear)",
                    "Clear",
                    "消去",
                    "清除",
                    "Borrar",
                    "Leeren",
                ]))
                .clicked()
            {
                self.active_session_mut().lines.clear();
            }

            if is_docked {
                ui.separator();
                let shrink = i18n.pick([
                    "터미널 높이 축소",
                    "Decrease TTY height",
                    "ターミナルの高さを縮める",
                    "减小终端高度",
                    "Reducir la altura del terminal",
                    "Terminalhöhe verkleinern",
                ]);
                let grow = i18n.pick([
                    "터미널 높이 확대",
                    "Increase TTY height",
                    "ターミナルの高さを広げる",
                    "增大终端高度",
                    "Aumentar la altura del terminal",
                    "Terminalhöhe vergrößern",
                ]);
                let shrink_btn = ui.small_button("➖").on_hover_text(shrink);
                if crate::ui_kit::named(shrink_btn, egui::WidgetType::Button, shrink, None)
                    .clicked()
                {
                    *panel_height = (*panel_height - 30.0).clamp(140.0, 520.0);
                }
                let grow_btn = ui.small_button("➕").on_hover_text(grow);
                if crate::ui_kit::named(grow_btn, egui::WidgetType::Button, grow, None).clicked() {
                    *panel_height = (*panel_height + 30.0).clamp(140.0, 520.0);
                }
            }
        });

        ui.separator();

        // Scrollable Terminal Output Area with strictly bounded height (never pushes parent panel)
        let window_id = self.window_id;
        let session = self.active_session_mut();
        let scroll_h = if is_docked {
            (*panel_height - 104.0).max(48.0)
        } else {
            (ui.available_height() - 62.0).clamp(90.0, 520.0)
        };
        let palette = crate::ui_kit::Palette::of_ctx(ui.ctx());
        egui::Frame::canvas(ui.style())
            .fill(terminal_background(&palette))
            .stroke(egui::Stroke::new(1.0_f32, palette.border))
            .rounding(egui::Rounding::same(6.0))
            .inner_margin(egui::Margin::same(8.0))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt(format!("tty_output_scroll_{window_id}_{}", session.id))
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
                                        .color(span.color.resolve(&palette));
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
            ui.colored_label(palette.accent_text, format!("{} >", session.cwd.display()));
            let input_resp = ui.add(
                egui::TextEdit::singleline(&mut session.input_line)
                    .font(egui::TextStyle::Monospace)
                    .desired_width((ui.available_width() - 90.0).max(120.0))
                    .hint_text(i18n.pick([
                        "명령어 입력 (Enter 실행, ↑/↓ 기록, Tab 자동완성)...",
                        "Enter command (Enter to run, Up/Down history, Tab autocomplete)...",
                        "コマンドを入力（Enter で実行、↑/↓ で履歴、Tab で補完）...",
                        "输入命令（Enter 执行，↑/↓ 历史，Tab 补全）...",
                        "Escriba un comando (Enter ejecuta, ↑/↓ historial, Tab completa)...",
                        "Befehl eingeben (Enter führt aus, ↑/↓ Verlauf, Tab vervollständigt)...",
                    ])),
            );
            crate::ui_kit::name_if_empty(&input_resp, i18n.terminal_command());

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
                .button(i18n.pick([
                    "▶ 실행",
                    "▶ Run",
                    "▶ 実行",
                    "▶ 运行",
                    "▶ Ejecutar",
                    "▶ Ausführen",
                ]))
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

#[cfg(all(test, unix))]
pub(crate) static UNIX_SIGNALLED_PGIDS: std::sync::Mutex<Vec<u32>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(all(test, unix))]
fn note_group_signal(pgid: u32) {
    UNIX_SIGNALLED_PGIDS
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .push(pgid);
}

#[cfg(all(test, unix))]
pub(crate) fn unix_signals_for(pgid: u32) -> usize {
    UNIX_SIGNALLED_PGIDS
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .iter()
        .filter(|id| **id == pgid)
        .count()
}

/// A per-shell job. Closing the handle kills every process still in it.
#[cfg(windows)]
mod winjob {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command, Stdio};
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{OpenThread, ResumeThread, THREAD_SUSPEND_RESUME};

    pub struct Job(HANDLE);

    impl Drop for Job {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: the handle was opened by `create` and not closed yet.
                unsafe { CloseHandle(self.0) };
            }
        }
    }

    pub struct Tied {
        pub job: Option<Job>,
    }

    impl Tied {
        pub fn into_parts(self) -> (bool, Option<Job>) {
            let needs_taskkill = self.job.is_none();
            (needs_taskkill, self.job)
        }
    }

    /// Puts a suspended `child` in a kill-on-close job and resumes it.
    /// `None` means the process could not be resumed and has been killed.
    pub fn tie(child: &mut Child) -> Option<Tied> {
        let job = create().filter(|job| assign(job, child));
        if resume(child) {
            Some(Tied { job })
        } else {
            let _ = child.kill();
            let _ = child.wait();
            None
        }
    }

    fn create() -> Option<Job> {
        // SAFETY: no name and default security. The handle is checked.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return None;
        }
        // SAFETY: all-zero is a valid JOBOBJECT_EXTENDED_LIMIT_INFORMATION.
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `info` is the structure the class names, with its size.
        let ok = unsafe {
            SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            // SAFETY: `handle` is ours.
            unsafe { CloseHandle(handle) };
            return None;
        }
        Some(Job(handle))
    }

    fn assign(job: &Job, child: &Child) -> bool {
        // SAFETY: both handles are open. The child's handle is owned by `child`.
        let assigned = unsafe { AssignProcessToJobObject(job.0, child.as_raw_handle() as HANDLE) };
        assigned != 0
    }

    fn resume(child: &Child) -> bool {
        // SAFETY: a snapshot of every thread. The handle is checked and closed.
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snap == INVALID_HANDLE_VALUE {
            return false;
        }
        let snap = Owned(snap);
        // SAFETY: all-zero is a valid THREADENTRY32 once dwSize is set.
        let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let pid = child.id();
        let mut resumed = 0;
        // SAFETY: `entry` is writable and sized. `snap` is open.
        let first = unsafe { Thread32First(snap.0, &mut entry) };
        let mut more = first != 0;
        while more {
            if entry.th32OwnerProcessID == pid {
                // SAFETY: plain OpenThread. The handle is checked.
                let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
                if !thread.is_null() {
                    let thread = Owned(thread);
                    // SAFETY: `thread` is open with THREAD_SUSPEND_RESUME.
                    let previous = unsafe { ResumeThread(thread.0) };
                    if previous != u32::MAX {
                        resumed += 1;
                    }
                }
            }
            // SAFETY: as above.
            let next = unsafe { Thread32Next(snap.0, &mut entry) };
            more = next != 0;
        }
        resumed > 0
    }

    pub fn taskkill(pid: u32) {
        #[cfg(test)]
        super::note_reap("taskkill");
        let _ = Command::new("taskkill")
            .args(["/F", "/T", "/PID", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(0x08000000)
            .status();
    }

    struct Owned(HANDLE);

    impl Drop for Owned {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: our open handle.
                unsafe { CloseHandle(self.0) };
            }
        }
    }
}

#[cfg(all(test, windows))]
thread_local! {
    static REAP_STEPS: std::cell::RefCell<Vec<&'static str>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(all(test, windows))]
fn note_reap(step: &'static str) {
    REAP_STEPS.with(|steps| steps.borrow_mut().push(step));
}

/// Job creation failed, so the reap falls back to `taskkill`. That call is
/// on this thread and is recorded before `try_wait`.
#[cfg(all(test, windows))]
fn missing_job_kills_before_try_wait() {
    REAP_STEPS.with(|steps| steps.borrow_mut().clear());
    let child = Command::new("cmd")
        .args(["/C", "exit", "0"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("cmd");
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    let state = unsafe { WaitForSingleObject(child.as_raw_handle() as _, 5_000) };
    assert_eq!(state, 0, "the child had not exited");
    let (stdin_tx, _rx) = mpsc::channel();
    let mut shell = PersistentShell {
        shell_kind: ShellKind::Cmd,
        stdin_tx,
        child_pid: child.id(),
        child: Some(child),
        stop_flag: Arc::new(AtomicBool::new(false)),
        group_signalled: false,
        needs_taskkill: false,
        job: None,
    };
    shell.reap_if_exited();
    let steps = REAP_STEPS.with(|steps| steps.borrow().clone());
    let killed = steps.iter().position(|step| *step == "taskkill");
    let waited = steps.iter().position(|step| *step == "try_wait");
    assert!(
        killed.is_some() && waited.is_some() && killed < waited,
        "taskkill did not run before try_wait: {steps:?}"
    );
}

#[cfg(test)]
mod colour_tests {
    use super::*;
    use crate::ui_kit::{FileKind, Palette, DARK, LIGHT};

    /// WCAG contrast ratio of two colours.
    fn contrast(a: egui::Color32, b: egui::Color32) -> f32 {
        let lum = |c: egui::Color32| {
            let f = |v: u8| {
                let v = v as f32 / 255.0;
                if v <= 0.03928 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * f(c.r()) + 0.7152 * f(c.g()) + 0.0722 * f(c.b())
        };
        let (x, y) = (lum(a), lum(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    fn every_colour() -> Vec<TermColor> {
        let mut all = vec![
            TermColor::Text,
            TermColor::Muted,
            TermColor::Faint,
            TermColor::Accent,
            TermColor::Success,
            TermColor::Warning,
            TermColor::Danger,
        ];
        all.extend((0..8).map(TermColor::Ansi));
        all.extend(
            [
                FileKind::Folder,
                FileKind::Pdf,
                FileKind::Image,
                FileKind::Archive,
                FileKind::Code,
                FileKind::Document,
                FileKind::Sheet,
                FileKind::Other,
            ]
            .map(TermColor::Kind),
        );
        all
    }

    #[test]
    fn terminal_text_is_readable_in_light_and_dark() {
        for (name, p) in [("light", &LIGHT), ("dark", &DARK)] {
            let bg = terminal_background(p);
            for c in every_colour() {
                let ratio = contrast(c.resolve(p), bg);
                assert!(ratio >= 3.0, "{name} {c:?}: {ratio:.2}");
            }
            assert!(contrast(TermColor::Text.resolve(p), bg) >= 7.0, "{name}");
        }
    }

    #[test]
    fn the_terminal_follows_the_theme() {
        let light: Palette = LIGHT;
        assert_eq!(terminal_background(&light), LIGHT.bg_surface);
        assert_eq!(terminal_background(&DARK), DARK.bg_surface);
        for c in every_colour() {
            if c != TermColor::Kind(FileKind::Other) {
                assert_ne!(c.resolve(&LIGHT), c.resolve(&DARK), "{c:?}");
            }
        }
        assert_eq!(TermColor::Ansi(1).resolve(&DARK), DARK.danger);
        assert_eq!(TermColor::Ansi(2).resolve(&LIGHT), LIGHT.success);
        assert_eq!(TermColor::Ansi(7).resolve(&LIGHT), LIGHT.text);
    }

    #[test]
    fn a_relative_directory_does_not_become_the_shell_folder() {
        let dir = std::env::temp_dir();
        let mut mgr = TtyManager::new(dir);
        let before = mgr.sessions[0].cwd.clone();
        mgr.sessions[0].set_cwd(Path::new(""));
        mgr.sessions[0].set_cwd(Path::new("."));
        assert_eq!(mgr.sessions[0].cwd, before);
        assert_eq!(mgr.sessions.len(), 1);
        mgr.open_new_session_in_dir(PathBuf::new());
        mgr.open_new_session_in_dir(PathBuf::from("."));
        assert_eq!(mgr.sessions.len(), 1);
        assert_eq!(mgr.active_session, 0);
    }

    #[test]
    fn ansi_codes_pick_roles_and_reset_to_the_default() {
        let spans = parse_ansi_spans("\x1b[91ma\x1b[1;36mb\x1b[0mc", TermColor::Danger);
        let got: Vec<_> = spans
            .iter()
            .map(|s| (s.text.as_str(), s.color, s.bold))
            .collect();
        assert_eq!(
            got,
            [
                ("a", TermColor::Ansi(1), false),
                ("b", TermColor::Ansi(6), true),
                ("c", TermColor::Danger, false),
            ]
        );
    }
}

#[cfg(test)]
mod screen_reader_tests {
    use super::*;
    use crate::config::Language;
    use egui::accesskit::Role;

    /// The height buttons and a session's close button are named, not just "➖" / "✖".
    #[test]
    fn tty_glyph_buttons_have_names() {
        let dir = std::env::temp_dir();
        let mut mgr = TtyManager::new(dir.clone());
        mgr.open_new_session_in_dir(dir);
        let ctx = egui::Context::default();
        let i18n = I18n::new(Language::Korean);
        let mut height = 220.0;
        let heard = crate::ui_kit::heard(&ctx, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                mgr.render_ui(ui, Path::new("/tmp"), &mut height, true, &i18n);
            });
        });
        let has = |name: &str| {
            assert!(
                heard
                    .iter()
                    .any(|(r, n, _)| *r == Role::Button && n == name),
                "{name}: {heard:?}"
            );
        };
        has("터미널 높이 축소");
        has("터미널 높이 확대");
        assert!(
            heard
                .iter()
                .any(|(r, n, _)| *r == Role::Button && n.starts_with("닫기 TTY ")),
            "{heard:?}"
        );
    }
}

/// Dropping a session kills its shell and a command the shell started, and
/// waits so neither is left as a zombie.
#[cfg(all(test, target_os = "linux"))]
mod process_tests {
    use super::*;

    fn proc_state(pid: u32) -> Option<char> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let rest = stat.rsplit_once(')')?.1.trim_start();
        rest.chars().next()
    }

    fn children(pid: u32) -> Vec<u32> {
        std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
            .unwrap_or_default()
            .split_whitespace()
            .filter_map(|text| text.parse().ok())
            .collect()
    }

    #[test]
    fn dropping_a_session_reaps_the_shell_and_its_command() {
        let dir = std::env::temp_dir();
        let mut session = TtySession::new(7, dir, ShellKind::BashOrSh);
        let pid = session.shell_pid().expect("the shell did not start");
        session.execute_command("sleep 30");
        let mut child = None;
        for _ in 0..50 {
            if let Some(found) = children(pid).into_iter().next() {
                child = Some(found);
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let child = child.expect("sleep did not start under the shell");
        drop(session);
        // The wait runs off the UI thread, so the zombie can outlive `drop`.
        let mut shell = proc_state(pid);
        let mut command = proc_state(child);
        for _ in 0..25 {
            if shell.is_none() && command.is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            shell = proc_state(pid);
            command = proc_state(child);
        }
        assert!(shell.is_none(), "shell {pid} is still {shell:?}");
        assert!(command.is_none(), "command {child} is still {command:?}");
    }

    fn cmdline(pid: u32) -> String {
        std::fs::read(format!("/proc/{pid}/cmdline"))
            .unwrap_or_default()
            .split(|byte| *byte == 0)
            .map(|part| String::from_utf8_lossy(part).into_owned())
            .collect::<Vec<_>>()
            .join(" ")
    }

    fn group_pids(pgid: u32) -> Vec<u32> {
        let mut found = Vec::new();
        let Ok(entries) = std::fs::read_dir("/proc") else {
            return found;
        };
        for entry in entries.flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                continue;
            };
            let Some((_, rest)) = stat.rsplit_once(')') else {
                continue;
            };
            let mut fields = rest.split_whitespace();
            let _state = fields.next();
            let _ppid = fields.next();
            if fields.next().and_then(|text| text.parse().ok()) == Some(pgid) {
                found.push(pid);
            }
        }
        found
    }

    /// The shell exits after starting a background command. Closing the
    /// session (what closing the window does) still ends that command, and
    /// the old process group is signalled only once.
    #[test]
    fn a_shell_that_exits_first_takes_its_background_child_once() {
        let dir = std::env::temp_dir();
        let mut session = TtySession::new(9, dir, ShellKind::BashOrSh);
        let shell = session.shell_pid().expect("the shell did not start");
        session.execute_command("sleep 47 & exit");
        let mut sleep_pid = None;
        for _ in 0..100 {
            for pid in group_pids(shell) {
                if pid != shell && cmdline(pid).contains("sleep") {
                    sleep_pid = Some(pid);
                }
            }
            if proc_state(shell) == Some('Z') && sleep_pid.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let sleep_pid = sleep_pid.expect("the background sleep did not start");
        assert_eq!(
            proc_state(shell),
            Some('Z'),
            "the shell should still be unreaped"
        );
        let sleep_state = proc_state(sleep_pid);
        assert!(
            matches!(sleep_state, Some('S' | 'R' | 'D')),
            "background sleep {sleep_pid} should still be alive, state {sleep_state:?}"
        );
        let before = super::unix_signals_for(shell);
        session.poll_output();
        assert_eq!(
            super::unix_signals_for(shell),
            before + 1,
            "the group was not signalled before the leader was reaped"
        );
        let mut sleep_state = proc_state(sleep_pid);
        for _ in 0..25 {
            if sleep_state.is_none() && proc_state(shell).is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
            sleep_state = proc_state(sleep_pid);
        }
        assert!(
            sleep_state.is_none(),
            "background sleep {sleep_pid} is still {sleep_state:?}"
        );
        assert!(proc_state(shell).is_none(), "the shell was not reaped");
        let after_reap = super::unix_signals_for(shell);
        drop(session);
        assert_eq!(
            super::unix_signals_for(shell),
            after_reap,
            "the empty group's pgid was signalled again"
        );
    }
}

#[cfg(all(test, windows))]
mod reap_tests {
    #[test]
    fn a_missing_job_kills_before_the_leader_is_reaped() {
        super::missing_job_kills_before_try_wait();
    }
}

#[cfg(test)]
mod command_safety_tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn collect_output(session: &TtySession) -> String {
        session
            .lines
            .iter()
            .flat_map(|line| line.spans.iter().map(|span| span.text.as_str()))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[cfg(unix)]
    fn wait_until_idle(session: &mut TtySession) {
        let start = Instant::now();
        while session.is_running && start.elapsed() < Duration::from_secs(5) {
            session.poll_output();
            std::thread::sleep(Duration::from_millis(20));
        }
        session.poll_output();
    }

    #[cfg(unix)]
    fn marker_exists(roots: &[&Path], name: &str) -> bool {
        roots.iter().any(|root| root.join(name).exists())
    }

    /// A folder whose name contains `$(...)` must not run that substitution
    /// when a later command is sent to the shell.
    #[cfg(unix)]
    #[test]
    fn tty_cwd_with_command_substitution_does_not_create_the_marker() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().join("$(touch tty-pwned)");
        std::fs::create_dir(&cwd).unwrap();
        let mut session = TtySession::new(21, cwd.clone(), ShellKind::BashOrSh);
        session.execute_command("echo hello-from-subst");
        wait_until_idle(&mut session);
        let out = collect_output(&session);
        assert!(
            !marker_exists(&[tmp.path(), cwd.as_path(), Path::new(".")], "tty-pwned"),
            "cwd command substitution created tty-pwned; output: {out}"
        );
        assert!(
            out.contains("hello-from-subst"),
            "the command did not run in the folder: {out}"
        );
    }

    /// A folder whose name contains `"` must not close the `cd "..."` quoting.
    #[cfg(unix)]
    #[test]
    fn tty_cwd_with_a_double_quote_does_not_create_the_marker() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = tmp.path().join("quote\"; touch tty-quote; echo \"");
        std::fs::create_dir(&cwd).unwrap();
        let mut session = TtySession::new(22, cwd.clone(), ShellKind::BashOrSh);
        session.execute_command("echo hello-from-quote");
        wait_until_idle(&mut session);
        let out = collect_output(&session);
        assert!(
            !marker_exists(&[tmp.path(), cwd.as_path(), Path::new(".")], "tty-quote"),
            "cwd quote break created tty-quote; output: {out}"
        );
        assert!(
            out.contains("hello-from-quote"),
            "the command did not run in the folder: {out}"
        );
    }

    /// `cat` of a relative FIFO must return on the UI thread. The open itself
    /// blocks when no writer is present, so the test waits on another thread.
    #[cfg(unix)]
    #[test]
    fn tty_cat_of_a_relative_fifo_returns_within_a_timeout() {
        let tmp = tempfile::tempdir().unwrap();
        let fifo = tmp.path().join("pipe.fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo");
        assert!(status.success(), "mkfifo failed");

        let cwd = tmp.path().to_path_buf();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut session = TtySession::new(23, cwd, ShellKind::BashOrSh);
            session.execute_command("cat pipe.fifo");
            let _ = tx.send(collect_output(&session));
        });

        match rx.recv_timeout(Duration::from_secs(3)) {
            Ok(_) => {}
            Err(_) => {
                let _ = std::fs::OpenOptions::new().write(true).open(&fifo);
                panic!("cat of a relative FIFO did not return within 3 seconds");
            }
        }
    }

    /// The handle re-check must return for a FIFO even when the first path
    /// lookup is skipped. Opening without `O_NONBLOCK` would wait for a writer.
    #[cfg(unix)]
    #[test]
    fn read_cat_fast_path_returns_immediately_for_a_fifo() {
        let tmp = tempfile::tempdir().unwrap();
        let fifo = tmp.path().join("pipe.fifo");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo");
        assert!(status.success(), "mkfifo failed");

        let path = fifo.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let result = read_cat_fast_path(&path, CAT_FAST_READ_LIMIT);
            let _ = tx.send(result);
        });

        match rx.recv_timeout(Duration::from_secs(3)) {
            Ok(Ok(None)) => {}
            Ok(other) => panic!("FIFO was treated as a regular file: {other:?}"),
            Err(_) => {
                let _ = std::fs::OpenOptions::new().write(true).open(&fifo);
                panic!("read_cat_fast_path of a FIFO did not return within 3 seconds");
            }
        }
    }

    #[test]
    fn tty_cat_of_a_regular_file_shows_its_text() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("note.txt");
        std::fs::write(&path, b"fast-cat-line\n").unwrap();
        let mut session = TtySession::new(24, tmp.path().to_path_buf(), ShellKind::BashOrSh);
        session.execute_command("cat note.txt");
        let out = collect_output(&session);
        assert!(
            out.contains("fast-cat-line"),
            "regular file was not shown: {out}"
        );
        assert!(
            !session.is_running,
            "regular file cat should stay on the fast path"
        );
    }

    #[test]
    fn tty_cat_of_a_file_over_the_fast_path_limit_shows_a_prefix() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("big.txt");
        let mut body = b"START-MARKER\n".to_vec();
        body.resize(CAT_FAST_READ_LIMIT as usize + 64, b'A');
        body.extend_from_slice(b"\nEND-MARKER\n");
        std::fs::write(&path, &body).unwrap();
        let mut session = TtySession::new(25, tmp.path().to_path_buf(), ShellKind::BashOrSh);
        let start = Instant::now();
        session.execute_command("cat big.txt");
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "large regular file cat stalled the caller"
        );
        let out = collect_output(&session);
        assert!(out.contains("START-MARKER"), "prefix missing: {out}");
        assert!(
            !out.contains("END-MARKER"),
            "the fast path read past the size limit: {out}"
        );
        assert!(
            out.contains("the rest was not read"),
            "missing truncation notice: {out}"
        );
        assert!(
            !session.is_running,
            "oversized regular file should stay on the fast path"
        );
    }

    #[test]
    fn bash_cwd_quoting_escapes_single_quotes_and_keeps_substitutions_literal() {
        assert_eq!(quote_posix_cwd("/tmp/plain"), "'/tmp/plain'");
        assert_eq!(
            quote_posix_cwd("/tmp/$(touch tty-pwned)"),
            "'/tmp/$(touch tty-pwned)'"
        );
        assert_eq!(
            quote_posix_cwd("/tmp/quote\"; touch x; echo \""),
            "'/tmp/quote\"; touch x; echo \"'"
        );
        assert_eq!(quote_posix_cwd("/tmp/it's"), "'/tmp/it'\\''s'");
        assert_eq!(quote_posix_cwd("/tmp/`id`"), "'/tmp/`id`'");
        let payload = shell_payload(
            ShellKind::BashOrSh,
            Path::new("/tmp/$(touch tty-pwned)"),
            "echo hello",
        )
        .unwrap();
        assert!(
            payload.starts_with("cd '/tmp/$(touch tty-pwned)' && echo hello;"),
            "{payload}"
        );
        assert!(!payload.contains("cd \""), "{payload}");
    }

    #[test]
    fn cmd_cwd_quoting_refuses_unquotable_paths_and_protects_metacharacters() {
        assert_eq!(quote_cmd_cwd(r"C:\Users\me").unwrap(), r#""C:\Users\me""#);
        assert_eq!(quote_cmd_cwd(r"C:\").unwrap(), r#""C:\\""#);
        assert_eq!(
            quote_cmd_cwd(r"C:\foo&bar|baz<>^").unwrap(),
            r#""C:\foo&bar|baz<>^""#
        );
        assert!(quote_cmd_cwd(r#"C:\quote"name"#).is_err());
        assert!(quote_cmd_cwd("C:\\has%PATH%").is_err());
        assert!(quote_cmd_cwd("C:\\line\nbreak").is_err());
        assert!(quote_cmd_cwd("C:\\line\rbreak").is_err());
        let payload =
            shell_payload(ShellKind::Cmd, Path::new(r"C:\foo&bar"), "echo hello").unwrap();
        assert!(
            payload.starts_with(r#"cd /d "C:\foo&bar" & echo hello &"#),
            "{payload}"
        );
        assert!(shell_payload(ShellKind::Cmd, Path::new(r#"C:\a"b"#), "echo hello").is_err());
    }

    #[test]
    fn powershell_cwd_quoting_doubles_single_quotes() {
        assert_eq!(quote_powershell_cwd(r"C:\plain"), r"'C:\plain'");
        assert_eq!(quote_powershell_cwd(r"C:\it's"), r"'C:\it''s'");
        assert_eq!(quote_powershell_cwd(r"C:\$(touch x)"), r"'C:\$(touch x)'");
        let payload =
            shell_payload(ShellKind::PowerShell, Path::new(r"C:\it's"), "echo hello").unwrap();
        assert!(
            payload.contains("Set-Location -LiteralPath 'C:\\it''s'"),
            "{payload}"
        );
    }
}
