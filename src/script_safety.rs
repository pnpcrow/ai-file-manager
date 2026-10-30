//! What a reviewed script will change, worked out before it runs.
//!
//! [`plan`] reads a PowerShell (or, on Unix, sh) script without running it and lists
//! every file change it can make: new folders, written files, copies, moves and
//! deletes. Every path of a change has to be written out (a quoted path, or a
//! variable set once to one) and has to stay inside the working folder: no `..`, no
//! symlink or junction that leads out, no network, device or home path. A command the
//! reader does not know, code built at run time and any network command are reasons
//! not to run the script at all. The user approves the list; the app then runs
//! exactly that ([`crate::ai_agent`]).

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

/// The language the script is run with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    PowerShell,
    Sh,
}

impl Shell {
    /// What [`crate::ai_agent`] runs scripts with on this computer.
    pub fn current() -> Self {
        if cfg!(target_os = "windows") {
            Shell::PowerShell
        } else {
            Shell::Sh
        }
    }

    fn ps(self) -> bool {
        self == Shell::PowerShell
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    CreateDir,
    /// A file is created or overwritten.
    Write,
    Copy,
    /// A move or a rename.
    Move,
    Delete,
}

/// One file change of the script. Paths are absolute and inside the working folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    /// 1-based line of the script.
    pub line: usize,
    pub kind: ChangeKind,
    /// The source of a copy or move.
    pub from: Option<PathBuf>,
    /// The path created, written, deleted, or the destination of a copy or move.
    pub to: PathBuf,
}

/// Why a script may not run. The texts carry what the script wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    Network(String),
    /// Code whose effect cannot be read before it runs.
    Dynamic(String),
    UnknownCommand(String),
    /// A changed path that is not written out (pipeline input, loop variable, …).
    UnknownPath(String),
    Wildcard(String),
    ParentDir(String),
    Outside(String),
    /// Inside by its name, outside once a symlink or junction is followed.
    Escape(String),
    /// A UNC, device, provider, `~` or drive-relative path.
    Special(String),
    /// The working folder itself would be deleted or moved.
    WorkingFolder,
    /// A symbolic link, junction or hard link would be made.
    Link,
    /// A command's option or argument the reader does not know.
    Option(String, String),
    /// A string, bracket or here-string that goes over lines.
    Unclosed,
    /// A delete shares its line with other code (the app takes the line out).
    DeleteNotAlone,
    /// A delete of a path another change of the script also creates or writes.
    DeleteThenChange(String),
    /// A command left running in the background (sh `&`).
    Background,
    /// A loop in a script that changes files: it may never end, or change more than
    /// the list shows.
    LoopChange,
    /// A character PowerShell reads as a quote, dash or space although it does not
    /// look like one (`’`, `–`, a no-break space).
    LookAlike(char),
}

impl Reason {
    pub fn message(&self, is_ko: bool) -> String {
        match (self, is_ko) {
            (Self::Network(x), true) => format!("네트워크를 쓰는 명령입니다: {x}"),
            (Self::Network(x), false) => format!("Uses the network: {x}"),
            (Self::Dynamic(x), true) => {
                format!("무엇을 바꿀지 미리 알 수 없는 명령입니다: {x}")
            }
            (Self::Dynamic(x), false) => {
                format!("What this changes cannot be known before it runs: {x}")
            }
            (Self::UnknownCommand(x), true) => {
                format!("이 앱이 모르는 명령이라 무엇을 바꿀지 알 수 없습니다: {x}")
            }
            (Self::UnknownCommand(x), false) => {
                format!("A command this app does not know, so its changes are unknown: {x}")
            }
            (Self::UnknownPath(x), true) => format!(
                "어느 파일인지 미리 알 수 없습니다: {x} (경로를 따옴표 안에 직접 적어 주세요)"
            ),
            (Self::UnknownPath(x), false) => format!(
                "Which file this is cannot be known beforehand: {x} (write the path in quotes)"
            ),
            (Self::Wildcard(x), true) => {
                format!("와일드카드(*, ?)로 고르는 파일은 미리 알 수 없습니다: {x}")
            }
            (Self::Wildcard(x), false) => {
                format!("Files picked by a wildcard (*, ?) cannot be known beforehand: {x}")
            }
            (Self::ParentDir(x), true) => format!("'..'로 위 폴더를 가리킵니다: {x}"),
            (Self::ParentDir(x), false) => format!("Points up with '..': {x}"),
            (Self::Outside(x), true) => format!("작업 폴더 밖입니다: {x}"),
            (Self::Outside(x), false) => format!("Outside the working folder: {x}"),
            (Self::Escape(x), true) => {
                format!("링크(심볼릭 링크·정션)를 따라가면 작업 폴더 밖입니다: {x}")
            }
            (Self::Escape(x), false) => {
                format!("Leads outside the working folder through a symlink or junction: {x}")
            }
            (Self::Special(x), true) => {
                format!("네트워크·장치·홈(~) 경로는 쓸 수 없습니다: {x}")
            }
            (Self::Special(x), false) => {
                format!("Network, device and home (~) paths are not allowed: {x}")
            }
            (Self::WorkingFolder, true) => "작업 폴더 자체는 지우거나 옮길 수 없습니다".to_string(),
            (Self::WorkingFolder, false) => {
                "The working folder itself cannot be deleted or moved".to_string()
            }
            (Self::Link, true) => "링크(바로가기)를 만드는 명령은 쓸 수 없습니다".to_string(),
            (Self::Link, false) => "Commands that make links are not allowed".to_string(),
            (Self::Option(cmd, opt), true) => {
                format!("{cmd}의 '{opt}'은(는) 미리 볼 수 없습니다")
            }
            (Self::Option(cmd, opt), false) => {
                format!("'{opt}' of {cmd} cannot be previewed")
            }
            (Self::Unclosed, true) => {
                "여러 줄에 걸친 문자열이나 괄호는 미리 볼 수 없습니다".to_string()
            }
            (Self::Unclosed, false) => {
                "Strings or brackets that go over lines cannot be previewed".to_string()
            }
            (Self::DeleteNotAlone, true) => {
                "삭제 명령은 한 줄에 하나만, 다른 명령 없이 써 주세요".to_string()
            }
            (Self::DeleteNotAlone, false) => {
                "Write each delete on a line of its own, with nothing else".to_string()
            }
            (Self::DeleteThenChange(x), true) => {
                format!("지울 경로에 다른 명령도 씁니다: {x}")
            }
            (Self::DeleteThenChange(x), false) => {
                format!("Another command also writes where this deletes: {x}")
            }
            (Self::Background, true) => {
                "명령을 백그라운드로 실행하는 '&'는 쓸 수 없습니다".to_string()
            }
            (Self::Background, false) => {
                "'&' (running a command in the background) is not allowed".to_string()
            }
            (Self::LoopChange, true) => {
                "파일을 바꾸는 스크립트에는 반복문을 쓸 수 없습니다. 파일마다 한 줄씩 써 주세요"
                    .to_string()
            }
            (Self::LookAlike(c), true) => format!(
                "PowerShell이 따옴표·대시·공백으로 읽는 문자 U+{:04X}('{c}')는 쓸 수 없습니다. ' \" - 와 일반 공백을 써 주세요",
                *c as u32
            ),
            (Self::LookAlike(c), false) => format!(
                "U+{:04X} ('{c}') is read by PowerShell as a quote, dash or space; use ' \" - and plain spaces",
                *c as u32
            ),
            (Self::LoopChange, false) => {
                "A script that changes files cannot use loops; write one line per file".to_string()
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// 1-based line of the script.
    pub line: usize,
    pub reason: Reason,
}

impl Problem {
    pub fn message(&self, is_ko: bool) -> String {
        if is_ko {
            format!("{}번째 줄: {}", self.line, self.reason.message(true))
        } else {
            format!("Line {}: {}", self.line, self.reason.message(false))
        }
    }
}

/// What [`plan`] found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub changes: Vec<Change>,
    pub problems: Vec<Problem>,
}

impl Plan {
    /// No reason stands against running the script.
    pub fn can_run(&self) -> bool {
        self.problems.is_empty()
    }

    /// The lines the app takes out of the script and does itself (deletes).
    pub fn delete_lines(&self) -> Vec<usize> {
        let mut lines: Vec<usize> = self
            .changes
            .iter()
            .filter(|c| c.kind == ChangeKind::Delete)
            .map(|c| c.line)
            .collect();
        lines.dedup();
        lines
    }
}

impl Change {
    /// The change in plain words, paths shown relative to `root`.
    pub fn describe(&self, root: &Path, is_ko: bool) -> String {
        let to = shown(&self.to, root);
        let from = self
            .from
            .as_deref()
            .map(|p| shown(p, root))
            .unwrap_or_default();
        let renamed = self.from.as_deref().and_then(Path::parent) == self.to.parent();
        let name = self
            .to
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match (self.kind, is_ko) {
            (ChangeKind::CreateDir, true) => format!("새 폴더 '{to}'을(를) 만듭니다."),
            (ChangeKind::CreateDir, false) => format!("Creates the folder '{to}'."),
            (ChangeKind::Write, true) => format!(
                "'{to}' 파일을 만들거나 덮어씁니다. 원래 있던 파일은 먼저 앱 휴지통에 보관합니다."
            ),
            (ChangeKind::Write, false) => format!(
                "Creates or overwrites the file '{to}'. A file already there is kept in the app trash first."
            ),
            (ChangeKind::Copy, true) => format!("'{from}'을(를) '{to}'(으)로 복사합니다."),
            (ChangeKind::Copy, false) => format!("Copies '{from}' to '{to}'."),
            (ChangeKind::Move, true) if renamed => {
                format!("'{from}'의 이름을 '{name}'(으)로 바꿉니다.")
            }
            (ChangeKind::Move, false) if renamed => format!("Renames '{from}' to '{name}'."),
            (ChangeKind::Move, true) => format!("'{from}'을(를) '{to}'(으)로 옮깁니다."),
            (ChangeKind::Move, false) => format!("Moves '{from}' to '{to}'."),
            (ChangeKind::Delete, true) => {
                format!("'{to}'을(를) 앱 휴지통으로 옮깁니다 (되돌릴 수 있음).")
            }
            (ChangeKind::Delete, false) => {
                format!("Moves '{to}' to the app trash (can be undone).")
            }
        }
    }
}

fn shown(p: &Path, root: &Path) -> String {
    match p.strip_prefix(root) {
        Ok(rel) if rel.as_os_str().is_empty() => ".".to_string(),
        Ok(rel) => rel.display().to_string(),
        Err(_) => p.display().to_string(),
    }
}

/// Reads `script` as `shell` would run it in `root` and lists its changes and the
/// reasons it may not run.
pub fn plan(script: &str, root: &Path, shell: Shell) -> Plan {
    let mut ctx = Ctx::new(script, root, shell);
    if shell.ps() {
        for (i, text) in script.lines().enumerate() {
            if text.trim_start().starts_with('#') {
                continue;
            }
            if let Some(c) = text.chars().find(|c| is_look_alike(*c)) {
                ctx.problem(i + 1, Reason::LookAlike(c));
            }
        }
    }
    for line in logical_lines(script, shell) {
        match line {
            Logical::Code { line, text, joined } => ctx.line(line, &text, joined),
            Logical::Unclosed(line) => ctx.problem(line, Reason::Unclosed),
        }
    }
    ctx.finish()
}

// ---------------------------------------------------------------------------
// Lines and words
// ---------------------------------------------------------------------------

enum Logical {
    Code {
        line: usize,
        text: String,
        /// Made of more than one line of the script (a line continuation).
        joined: bool,
    },
    /// A here-string or here-document starts here.
    Unclosed(usize),
}

/// The script's lines with continuations joined; here-strings are reported and
/// skipped.
fn logical_lines(script: &str, shell: Shell) -> Vec<Logical> {
    let lines: Vec<&str> = script.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let start = i + 1;
        let mut text = lines[i].to_string();
        let mut joined = false;
        let cont = if shell.ps() { '`' } else { '\\' };
        while text.trim_end().ends_with(cont) && i + 1 < lines.len() {
            let t = text.trim_end();
            text = format!("{} {}", &t[..t.len() - 1], lines[i + 1]);
            joined = true;
            i += 1;
        }
        let trimmed = text.trim_end();
        let here = if shell.ps() {
            trimmed.ends_with("@'") || trimmed.ends_with("@\"")
        } else {
            contains_unquoted(trimmed, "<<")
        };
        if here {
            out.push(Logical::Unclosed(start));
            if shell.ps() {
                let close = if trimmed.ends_with("@'") { "'@" } else { "\"@" };
                while i + 1 < lines.len() && !lines[i + 1].starts_with(close) {
                    i += 1;
                }
                i += 1;
            }
            i += 1;
            continue;
        }
        out.push(Logical::Code {
            line: start,
            text,
            joined,
        });
        i += 1;
    }
    out
}

/// Quotes, dashes and spaces PowerShell takes for `'`, `"`, `-` and ` `.
fn is_look_alike(c: char) -> bool {
    matches!(
        c,
        '\u{2018}'..='\u{201E}'
            | '\u{2013}'..='\u{2015}'
            | '\u{00A0}'
            | '\u{0085}'
            | '\u{2000}'..='\u{200B}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202F}'
            | '\u{205F}'
            | '\u{3000}'
            | '\u{FEFF}'
    )
}

fn contains_unquoted(text: &str, needle: &str) -> bool {
    let mut quote: Option<char> = None;
    let chars: Vec<char> = text.chars().collect();
    let pat: Vec<char> = needle.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '\'' || c == '"' => quote = Some(c),
            None if chars[i..].starts_with(&pat) => return true,
            None => {}
        }
        i += 1;
    }
    false
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Word {
    /// Text without expansion.
    Lit { text: String, quoted: bool },
    /// `$name` (PowerShell names lower-cased).
    Var(String),
    /// An unquoted `-name`.
    Param(String),
    /// `(…)`, with its inner code.
    Group(String),
    /// Anything else: strings with expansion, member access, script blocks, globs.
    Expr(String),
    /// `,`, `=` and redirections.
    Op(String),
}

impl Word {
    fn text(&self) -> String {
        match self {
            Word::Lit { text, .. } | Word::Expr(text) | Word::Op(text) => text.clone(),
            Word::Var(n) => format!("${n}"),
            Word::Param(p) => format!("-{p}"),
            Word::Group(g) => format!("({g})"),
        }
    }
}

/// A line cut into statements, plus the code inside brackets and strings.
#[derive(Default)]
struct Lexed {
    statements: Vec<Vec<Word>>,
    /// Code inside `(…)`, `{…}`, `$(…)`; `true` for a `@{…}` hashtable.
    nested: Vec<(String, bool)>,
    problems: Vec<Reason>,
}

struct Lexer<'a> {
    c: &'a [char],
    i: usize,
    shell: Shell,
    out: Lexed,
    stmt: Vec<Word>,
}

fn lex(text: &str, shell: Shell) -> Lexed {
    let chars: Vec<char> = text.chars().collect();
    let mut lx = Lexer {
        c: &chars,
        i: 0,
        shell,
        out: Lexed::default(),
        stmt: Vec::new(),
    };
    lx.run();
    lx.out
}

impl Lexer<'_> {
    fn peek(&self, k: usize) -> Option<char> {
        self.c.get(self.i + k).copied()
    }

    fn end_statement(&mut self) {
        if !self.stmt.is_empty() {
            let s = std::mem::take(&mut self.stmt);
            self.out.statements.push(s);
        }
    }

    fn is_separator(&self, ch: char) -> bool {
        match ch {
            ' ' | '\t' | ';' | '|' | '&' | '(' | ')' | '>' | '<' => true,
            '{' | '}' | ',' | '=' => self.shell.ps(),
            _ => false,
        }
    }

    fn run(&mut self) {
        while self.i < self.c.len() {
            let ch = self.c[self.i];
            match ch {
                ' ' | '\t' | '\r' => self.i += 1,
                '#' => break,
                ';' => {
                    self.end_statement();
                    self.i += 1;
                }
                '|' => {
                    self.end_statement();
                    self.i += if self.peek(1) == Some('|') { 2 } else { 1 };
                }
                '&' if self.peek(1) == Some('&') => {
                    self.end_statement();
                    self.i += 2;
                }
                '&' if !self.shell.ps() && self.peek(1) == Some('>') => self.redirect(),
                '&' if self.shell.ps() => {
                    self.out.problems.push(Reason::Dynamic("&".into()));
                    self.end_statement();
                    self.i += 1;
                }
                '&' => {
                    self.out.problems.push(Reason::Background);
                    self.end_statement();
                    self.i += 1;
                }
                '@' if self.shell.ps()
                    && self
                        .peek(1)
                        .is_some_and(|c| c.is_alphanumeric() || c == '_') =>
                {
                    // `@params`: splatting passes options nobody sees here.
                    self.out
                        .problems
                        .push(Reason::Dynamic("@… (splatting)".into()));
                    match self.word() {
                        Some(w) => self.stmt.push(w),
                        None => return,
                    }
                }
                '@' if self.shell.ps() && matches!(self.peek(1), Some('{') | Some('(')) => {
                    // `@{…}` hashtable, `@(…)` array.
                    let hashtable = self.peek(1) == Some('{');
                    match self.matching(self.i + 1) {
                        Some(end) => {
                            let inner: String = self.c[self.i + 2..end].iter().collect();
                            self.out.nested.push((inner, hashtable));
                            self.stmt
                                .push(Word::Expr(self.c[self.i..=end].iter().collect()));
                            self.i = end + 1;
                        }
                        None => {
                            self.out.problems.push(Reason::Unclosed);
                            return;
                        }
                    }
                }
                '{' => match self.matching(self.i) {
                    Some(end) => {
                        let inner: String = self.c[self.i + 1..end].iter().collect();
                        self.out.nested.push((inner.clone(), false));
                        self.stmt.push(Word::Expr(format!("{{{inner}}}")));
                        self.i = end + 1;
                    }
                    None => {
                        self.end_statement();
                        self.i += 1;
                    }
                },
                '}' | ')' => {
                    self.end_statement();
                    self.i += 1;
                }
                '(' => match self.matching(self.i) {
                    Some(end) => {
                        let inner: String = self.c[self.i + 1..end].iter().collect();
                        self.out.nested.push((inner.clone(), false));
                        self.stmt.push(Word::Group(inner));
                        self.i = end + 1;
                    }
                    None => {
                        self.out.problems.push(Reason::Unclosed);
                        return;
                    }
                },
                '>' => self.redirect(),
                '<' => {
                    if self.shell.ps() {
                        self.out.problems.push(Reason::Dynamic("<".into()));
                    }
                    self.stmt.push(Word::Op("<".into()));
                    self.i += 1;
                }
                ',' if self.shell.ps() => {
                    self.stmt.push(Word::Op(",".into()));
                    self.i += 1;
                }
                '=' if self.shell.ps() => {
                    self.stmt.push(Word::Op("=".into()));
                    self.i += 1;
                }
                '1' | '2' | '3' | '4' | '5' | '6' | '*' if self.peek(1) == Some('>') => {
                    self.redirect()
                }
                // `. script`, `.('cmd')`, `.'cmd'`, `.$cmd`, `.{…}` where a command
                // starts.
                '.' if self.shell.ps()
                    && (self.stmt.is_empty()
                        || matches!(self.stmt.last(), Some(Word::Op(op)) if op == "="))
                    && matches!(
                        self.peek(1),
                        Some(' ' | '\t' | '\'' | '"' | '$' | '(' | '{')
                    ) =>
                {
                    self.out
                        .problems
                        .push(Reason::Dynamic(". (dot-source)".into()));
                    self.i += 1;
                }
                _ => {
                    if let Some(w) = self.word() {
                        self.stmt.push(w);
                    } else {
                        return;
                    }
                }
            }
        }
        self.end_statement();
    }

    /// `>`, `>>`, `2>`, `*>`, `&>`, `2>&1` and their target as two words.
    fn redirect(&mut self) {
        let mut op = String::new();
        while let Some(ch) = self.peek(0) {
            if op.contains('>') && ch != '>' && ch != '&' && ch != '|' {
                break;
            }
            if !(ch.is_ascii_digit() || ch == '*' || ch == '&' || ch == '>' || ch == '|') {
                break;
            }
            op.push(ch);
            self.i += 1;
            if op.ends_with(">&") {
                // `2>&1`: into another stream.
                while self.peek(0).is_some_and(|c| c.is_ascii_digit()) {
                    self.i += 1;
                }
                return;
            }
        }
        self.stmt.push(Word::Op(">".into()));
    }

    /// The index of the bracket closing the one at `open`, on this line.
    fn matching(&self, open: usize) -> Option<usize> {
        let mut depth = 0usize;
        let mut quote: Option<char> = None;
        let mut j = open;
        while j < self.c.len() {
            let ch = self.c[j];
            if let Some(q) = quote {
                let escape = if self.shell.ps() { '`' } else { '\\' };
                if ch == escape && q == '"' {
                    j += 1;
                } else if ch == q {
                    quote = None;
                }
            } else {
                match ch {
                    '\'' | '"' => quote = Some(ch),
                    '(' | '{' | '[' => depth += 1,
                    ')' | '}' | ']' => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            return Some(j);
                        }
                    }
                    _ => {}
                }
            }
            j += 1;
        }
        None
    }

    /// One word; `None` after an unclosed quote (reported).
    fn word(&mut self) -> Option<Word> {
        let start = self.i;
        // `-Path:'x'`, `-Path:$p`: the option, then its value as the next word.
        if self.shell.ps()
            && self.peek(0) == Some('-')
            && self.peek(1).is_some_and(|c| c.is_alphabetic())
        {
            let mut j = self.i + 1;
            while self
                .c
                .get(j)
                .is_some_and(|c| c.is_alphanumeric() || *c == '_')
            {
                j += 1;
            }
            if self.c.get(j) == Some(&':') {
                let name: String = self.c[self.i + 1..=j].iter().collect();
                self.i = j + 1;
                return Some(Word::Param(name));
            }
        }
        let mut text = String::new();
        let mut literal = true;
        let mut quoted = false;
        let mut var: Option<String> = None;
        let mut parts = 0;
        while let Some(ch) = self.peek(0) {
            if self.is_separator(ch) {
                // A call's parentheses belong to the word: `[math]::Round(…)`.
                if ch == '(' && parts > 0 && self.shell.ps() {
                    if let Some(end) = self.matching(self.i) {
                        let inner: String = self.c[self.i + 1..end].iter().collect();
                        self.out.nested.push((inner, false));
                        self.i = end + 1;
                        literal = false;
                        parts += 1;
                        continue;
                    }
                }
                break;
            }
            parts += 1;
            match ch {
                '\'' => {
                    let mut j = self.i + 1;
                    loop {
                        match self.c.get(j) {
                            None => {
                                self.out.problems.push(Reason::Unclosed);
                                return None;
                            }
                            Some('\'') if self.shell.ps() && self.c.get(j + 1) == Some(&'\'') => {
                                text.push('\'');
                                j += 2;
                            }
                            Some('\'') => break,
                            Some(&c) => {
                                text.push(c);
                                j += 1;
                            }
                        }
                    }
                    quoted = true;
                    self.i = j + 1;
                }
                '"' => {
                    let (s, expands, only) = self.double_quoted()?;
                    text.push_str(&s);
                    quoted = true;
                    literal &= !expands;
                    var = if parts == 1 { only } else { None };
                }
                '$' => {
                    let (s, name) = self.dollar();
                    text.push_str(&s);
                    literal = false;
                    var = if parts == 1 { name } else { None };
                }
                '`' if self.shell.ps() => {
                    if let Some(c) = self.peek(1) {
                        text.push(c);
                    }
                    self.i += 2;
                }
                '`' => {
                    self.out.problems.push(Reason::Dynamic("`…`".into()));
                    text.push(ch);
                    literal = false;
                    self.i += 1;
                }
                '\\' if !self.shell.ps() => {
                    if let Some(c) = self.peek(1) {
                        text.push(c);
                    }
                    self.i += 2;
                }
                '[' if self.shell.ps() && parts == 1 => {
                    // A type: `[math]`, `[System.IO.File]`.
                    let end = self.matching(self.i).unwrap_or(self.c.len() - 1);
                    text.extend(&self.c[self.i..=end]);
                    literal = false;
                    self.i = end + 1;
                }
                '*' | '?' | '[' if !self.shell.ps() => {
                    text.push(ch);
                    literal = false;
                    self.i += 1;
                }
                _ => {
                    text.push(ch);
                    self.i += 1;
                }
            }
        }
        if self.i == start {
            // A lone separator the caller does not handle.
            self.i += 1;
            return Some(Word::Expr(self.c[start].to_string()));
        }
        let raw: String = self.c[start..self.i].iter().collect();
        Some(if let (Some(n), 1) = (&var, parts) {
            Word::Var(n.clone())
        } else if literal
            // In sh `'-delete'` is still an option.
            && (!quoted || !self.shell.ps())
            && text.len() > 1
            && text.starts_with('-')
        {
            Word::Param(text[1..].to_string())
        } else if literal {
            Word::Lit { text, quoted }
        } else {
            Word::Expr(raw)
        })
    }

    /// A `"…"` string: its text, whether it expands anything, and the variable when
    /// it is just `"$name"`.
    fn double_quoted(&mut self) -> Option<(String, bool, Option<String>)> {
        let mut j = self.i + 1;
        let mut text = String::new();
        let mut expands = false;
        let mut only: Option<Option<String>> = None;
        loop {
            match self.c.get(j).copied() {
                None => {
                    self.out.problems.push(Reason::Unclosed);
                    return None;
                }
                Some('"') if self.shell.ps() && self.c.get(j + 1) == Some(&'"') => {
                    text.push('"');
                    j += 2;
                }
                Some('"') => break,
                Some('`') if self.shell.ps() => {
                    expands = true;
                    if let Some(&c) = self.c.get(j + 1) {
                        text.push(c);
                    }
                    j += 2;
                }
                Some('`') => {
                    self.out.problems.push(Reason::Dynamic("`…`".into()));
                    expands = true;
                    j += 1;
                }
                Some('\\') if !self.shell.ps() => {
                    if let Some(&c) = self.c.get(j + 1) {
                        text.push(c);
                    }
                    j += 2;
                }
                Some('$') => {
                    let save = self.i;
                    self.i = j;
                    let (s, name) = self.dollar();
                    j = self.i;
                    self.i = save;
                    if name.is_some() || s.len() > 1 {
                        expands = true;
                    }
                    only = Some(if text.is_empty() && only.is_none() {
                        name
                    } else {
                        None
                    });
                    text.push_str(&s);
                }
                Some(c) => {
                    text.push(c);
                    j += 1;
                }
            }
        }
        self.i = j + 1;
        // `"$name"` alone is the variable.
        let whole = only.flatten().filter(|n| {
            text == format!("${n}")
                || text == format!("${{{n}}}")
                || text.eq_ignore_ascii_case(&format!("${n}"))
        });
        Some((text, expands, whole))
    }

    /// `$…` at `self.i`: its text, and the variable name if it is a plain variable.
    fn dollar(&mut self) -> (String, Option<String>) {
        let start = self.i;
        self.i += 1;
        match self.peek(0) {
            Some('(') => {
                if !self.shell.ps() {
                    self.out.problems.push(Reason::Dynamic("$(…)".into()));
                }
                match self.matching(self.i) {
                    Some(end) => {
                        let inner: String = self.c[self.i + 1..end].iter().collect();
                        self.out.nested.push((inner, false));
                        self.i = end + 1;
                    }
                    None => {
                        self.out.problems.push(Reason::Unclosed);
                        self.i = self.c.len();
                    }
                }
                (self.c[start..self.i].iter().collect(), None)
            }
            Some('{') => {
                let end = self.matching(self.i).unwrap_or(self.c.len() - 1);
                let name: String = self.c[self.i + 1..end].iter().collect();
                self.i = end + 1;
                let plain = name.chars().all(|c| c.is_alphanumeric() || c == '_');
                if self.shell.ps() && !plain {
                    // `${C:\x}` reads or writes a file; `${function:f}` and friends.
                    self.out
                        .problems
                        .push(Reason::Dynamic(format!("${{{name}}}")));
                }
                let text = self.c[start..self.i].iter().collect();
                (text, plain.then(|| self.var_name(&name)))
            }
            _ => {
                let mut name = String::new();
                while let Some(c) = self.peek(0) {
                    let scoped = self.shell.ps() && c == ':' && !name.is_empty();
                    if c.is_alphanumeric() || c == '_' || scoped {
                        name.push(c);
                        self.i += 1;
                    } else {
                        break;
                    }
                }
                if name.is_empty() {
                    // `$_`, `$?`, `$$` and friends.
                    if let Some(c) = self.peek(0) {
                        if !self.is_separator(c) && c != '"' {
                            self.i += 1;
                        }
                    }
                    return (self.c[start..self.i].iter().collect(), None);
                }
                let text = self.c[start..self.i].iter().collect();
                // `$env:X` and other scoped names are not script variables.
                let plain = !name.contains(':');
                if let Some((scope, _)) = name.split_once(':') {
                    let known = ["env", "global", "local", "script", "private", "using"];
                    if !known.contains(&scope.to_lowercase().as_str()) {
                        // `$C:x` is a file, `$alias:ls` an alias, `$function:f` code.
                        self.out.problems.push(Reason::Dynamic(format!("${name}")));
                    }
                }
                (text, plain.then(|| self.var_name(&name)))
            }
        }
    }

    fn var_name(&self, name: &str) -> String {
        if self.shell.ps() {
            name.to_lowercase()
        } else {
            name.to_string()
        }
    }
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// Commands that only read or print (lower case; PowerShell names and aliases).
const PS_READ_ONLY: &[&str] = &[
    "get-childitem",
    "gci",
    "ls",
    "dir",
    "get-item",
    "gi",
    "get-content",
    "gc",
    "cat",
    "type",
    "test-path",
    "join-path",
    "split-path",
    "resolve-path",
    "rvpa",
    "convert-path",
    "get-location",
    "gl",
    "pwd",
    "select-object",
    "select",
    "where-object",
    "where",
    "?",
    "foreach-object",
    "%",
    "sort-object",
    "sort",
    "group-object",
    "group",
    "measure-object",
    "measure",
    "format-table",
    "ft",
    "format-list",
    "fl",
    "format-wide",
    "fw",
    "out-string",
    "out-host",
    "oh",
    "out-null",
    "write-output",
    "echo",
    "write",
    "write-host",
    "write-verbose",
    "write-warning",
    "write-error",
    "write-information",
    "write-debug",
    "write-progress",
    "get-filehash",
    "get-date",
    "get-random",
    "compare-object",
    "compare",
    "diff",
    "select-string",
    "sls",
    "convertto-json",
    "convertfrom-json",
    "convertto-csv",
    "convertfrom-csv",
    "get-member",
    "gm",
    "new-timespan",
    "get-unique",
    "gu",
    "get-itemproperty",
    "gp",
    "start-sleep",
    "sleep",
    "clear-host",
    "cls",
];

/// Keywords of the languages; they change nothing on their own.
const PS_KEYWORDS: &[&str] = &[
    "if", "elseif", "else", "foreach", "for", "while", "do", "until", "switch", "try", "catch",
    "finally", "return", "break", "continue", "exit", "throw", "param", "begin", "process", "end",
    "function", "in",
];

const SH_READ_ONLY: &[&str] = &[
    "ls",
    "cat",
    "echo",
    "printf",
    "pwd",
    "test",
    "[",
    "[[",
    "find",
    "du",
    "df",
    "wc",
    "sort",
    "uniq",
    "head",
    "tail",
    "grep",
    "egrep",
    "fgrep",
    "stat",
    "file",
    "sha256sum",
    "sha1sum",
    "md5sum",
    "basename",
    "dirname",
    "date",
    "true",
    "false",
    "seq",
    "sleep",
    "cut",
    "tr",
    "realpath",
    "readlink",
    "nl",
    "tree",
    ":",
];

const SH_KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "in", "do", "done", "while", "until", "case",
    "esac", "exit", "return", "break", "continue", "!", "]", "]]", "read", "set", "local",
    "export",
];

/// Commands that reach the network (both languages).
const NETWORK: &[&str] = &[
    "invoke-webrequest",
    "iwr",
    "wget",
    "curl",
    "invoke-restmethod",
    "irm",
    "start-bitstransfer",
    "bitsadmin",
    "send-mailmessage",
    "test-netconnection",
    "tnc",
    "test-connection",
    "invoke-command",
    "icm",
    "enter-pssession",
    "etsn",
    "new-pssession",
    "nsn",
    "ssh",
    "scp",
    "sftp",
    "ftp",
    "tftp",
    "telnet",
    "nc",
    "ncat",
    "netcat",
    "socat",
    "rsync",
    "certutil",
    "nslookup",
    "ping",
    "tracert",
    "traceroute",
    "resolve-dnsname",
    "net",
    "netsh",
    "mstsc",
    "smbclient",
];

/// Commands that run other code, or change what names mean.
const DYNAMIC: &[&str] = &[
    "invoke-expression",
    "iex",
    "start-process",
    "saps",
    "start",
    "start-job",
    "sajb",
    "invoke-item",
    "ii",
    "cmd",
    "powershell",
    "pwsh",
    "powershell_ise",
    "wscript",
    "cscript",
    "mshta",
    "rundll32",
    "regsvr32",
    "sh",
    "bash",
    "zsh",
    "dash",
    "ksh",
    "fish",
    "eval",
    "exec",
    "source",
    "env",
    "sudo",
    "su",
    "doas",
    "xargs",
    "nohup",
    "command",
    "builtin",
    "add-type",
    "new-object",
    "set-alias",
    "sal",
    "new-alias",
    "nal",
    "set-variable",
    "sv",
    "new-variable",
    "nv",
    "import-module",
    "ipmo",
    "wsl",
    "trap",
    "alias",
];

/// Links and junctions.
const LINKS: &[&str] = &["ln", "mklink", "link"];

/// .NET types a script may call into (static members that only compute).
const SAFE_TYPES: &[&str] = &[
    "math", "string", "int", "int32", "int64", "long", "double", "decimal", "datetime", "timespan",
    "char", "convert", "bool", "byte",
];

/// Methods a script may call: they read or make values and change no file.
/// `Replace` is left out (`FileInfo.Replace` overwrites a file; `-replace` does the
/// string work), as are `ForEach`/`Where` (they call methods by name) and `Invoke`.
const METHODS: &[&str] = &[
    "tostring",
    "tolower",
    "toupper",
    "tolowerinvariant",
    "toupperinvariant",
    "trim",
    "trimstart",
    "trimend",
    "substring",
    "split",
    "startswith",
    "endswith",
    "contains",
    "indexof",
    "lastindexof",
    "padleft",
    "padright",
    "equals",
    "compareto",
    "insert",
    "normalize",
    "adddays",
    "addhours",
    "addminutes",
    "addseconds",
    "addmonths",
    "addyears",
    "toshortdatestring",
    "tolongdatestring",
    "getfilesysteminfos",
    "getfiles",
    "getdirectories",
    "gettype",
    "containskey",
    "getenumerator",
    "toarray",
];

/// The first call outside strings of a method not in [`METHODS`], or a member
/// reached by a name the reader does not see (`.'Delete'()`, `.$m()`).
fn odd_member(raw: &str) -> Option<String> {
    let c: Vec<char> = raw.chars().collect();
    let mut quote: Option<char> = None;
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if let Some(q) = quote {
            if ch == '`' && q == '"' {
                i += 1;
            } else if ch == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if ch == '\'' || ch == '"' {
            quote = Some(ch);
        } else if ch == '.'
            // At 0 the word follows `(…)` or `{…}`: `(Get-Item x).Delete()`.
            && (i == 0
                || c[i - 1].is_alphanumeric()
                || matches!(c[i - 1], '_' | ')' | ']' | '}' | '\'' | '"'))
        {
            if let Some(&next @ ('\'' | '"' | '$' | '(')) = c.get(i + 1) {
                return Some(format!(".{next}…"));
            }
            let name: String = c[i + 1..]
                .iter()
                .take_while(|c| c.is_alphanumeric() || **c == '_')
                .collect::<String>()
                .to_lowercase();
            let after = c.get(i + 1 + name.chars().count());
            if !name.is_empty() && after == Some(&'(') && !METHODS.contains(&name.as_str()) {
                return Some(format!(".{name}()"));
            }
        }
        i += 1;
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Arg {
    /// A path that may hold wildcards (`-Path`).
    Path,
    /// A path taken as written (`-LiteralPath`).
    LiteralPath,
    Dest,
    NewName,
    Name,
    ItemType,
    /// A value the reader does not need.
    Value,
    Switch,
}

/// A PowerShell command that changes files: its names, options and positions.
struct Spec {
    names: &'static [&'static str],
    kind: ChangeKind,
    params: &'static [(&'static str, Arg)],
    positional: &'static [Arg],
}

const COMMON: &[(&str, Arg)] = &[
    ("erroraction", Arg::Value),
    ("ea", Arg::Value),
    ("warningaction", Arg::Value),
    ("wa", Arg::Value),
    ("verbose", Arg::Switch),
    ("debug", Arg::Switch),
    ("confirm", Arg::Switch),
    ("whatif", Arg::Switch),
    ("passthru", Arg::Switch),
    ("force", Arg::Switch),
];

const PS_SPECS: &[Spec] = &[
    Spec {
        names: &["remove-item", "ri", "rm", "del", "erase", "rd", "rmdir"],
        kind: ChangeKind::Delete,
        params: &[
            ("path", Arg::Path),
            ("literalpath", Arg::LiteralPath),
            ("lp", Arg::LiteralPath),
            ("pspath", Arg::LiteralPath),
            ("recurse", Arg::Switch),
        ],
        positional: &[Arg::Path],
    },
    Spec {
        names: &["copy-item", "copy", "cp", "cpi"],
        kind: ChangeKind::Copy,
        params: &[
            ("path", Arg::Path),
            ("literalpath", Arg::LiteralPath),
            ("lp", Arg::LiteralPath),
            ("pspath", Arg::LiteralPath),
            ("destination", Arg::Dest),
            ("recurse", Arg::Switch),
            ("container", Arg::Switch),
        ],
        positional: &[Arg::Path, Arg::Dest],
    },
    Spec {
        names: &["move-item", "move", "mv", "mi"],
        kind: ChangeKind::Move,
        params: &[
            ("path", Arg::Path),
            ("literalpath", Arg::LiteralPath),
            ("lp", Arg::LiteralPath),
            ("pspath", Arg::LiteralPath),
            ("destination", Arg::Dest),
        ],
        positional: &[Arg::Path, Arg::Dest],
    },
    Spec {
        names: &["rename-item", "ren", "rni"],
        kind: ChangeKind::Move,
        params: &[
            ("path", Arg::Path),
            ("literalpath", Arg::LiteralPath),
            ("lp", Arg::LiteralPath),
            ("pspath", Arg::LiteralPath),
            ("newname", Arg::NewName),
        ],
        positional: &[Arg::Path, Arg::NewName],
    },
    Spec {
        names: &["new-item", "ni"],
        kind: ChangeKind::Write,
        params: &[
            ("path", Arg::LiteralPath),
            ("name", Arg::Name),
            ("itemtype", Arg::ItemType),
            ("type", Arg::ItemType),
            ("value", Arg::Value),
        ],
        positional: &[Arg::LiteralPath],
    },
    Spec {
        names: &["mkdir", "md"],
        kind: ChangeKind::CreateDir,
        params: &[("path", Arg::LiteralPath), ("name", Arg::Name)],
        positional: &[Arg::LiteralPath],
    },
    Spec {
        names: &[
            "set-content",
            "sc",
            "add-content",
            "ac",
            "clear-content",
            "clc",
        ],
        kind: ChangeKind::Write,
        params: &[
            ("path", Arg::Path),
            ("literalpath", Arg::LiteralPath),
            ("lp", Arg::LiteralPath),
            ("pspath", Arg::LiteralPath),
            ("value", Arg::Value),
            ("encoding", Arg::Value),
            ("nonewline", Arg::Switch),
        ],
        positional: &[Arg::Path, Arg::Value],
    },
    Spec {
        names: &["out-file"],
        kind: ChangeKind::Write,
        params: &[
            ("filepath", Arg::Path),
            ("path", Arg::Path),
            ("literalpath", Arg::LiteralPath),
            ("lp", Arg::LiteralPath),
            ("encoding", Arg::Value),
            ("width", Arg::Value),
            ("inputobject", Arg::Value),
            ("append", Arg::Switch),
            ("noclobber", Arg::Switch),
            ("nonewline", Arg::Switch),
        ],
        positional: &[Arg::Path, Arg::Value],
    },
    Spec {
        names: &["export-csv", "epcsv"],
        kind: ChangeKind::Write,
        params: &[
            ("path", Arg::Path),
            ("literalpath", Arg::LiteralPath),
            ("lp", Arg::LiteralPath),
            ("delimiter", Arg::Value),
            ("encoding", Arg::Value),
            ("inputobject", Arg::Value),
            ("notypeinformation", Arg::Switch),
            ("includetypeinformation", Arg::Switch),
            ("append", Arg::Switch),
            ("noclobber", Arg::Switch),
            ("useculture", Arg::Switch),
        ],
        positional: &[Arg::Path],
    },
    Spec {
        names: &["compress-archive"],
        kind: ChangeKind::Write,
        params: &[
            // The files read into the archive.
            ("path", Arg::Value),
            ("literalpath", Arg::Value),
            ("destinationpath", Arg::Dest),
            ("compressionlevel", Arg::Value),
            ("update", Arg::Switch),
        ],
        positional: &[Arg::Value, Arg::Dest],
    },
];

// ---------------------------------------------------------------------------
// Reading statements
// ---------------------------------------------------------------------------

struct Ctx<'a> {
    shell: Shell,
    root: &'a Path,
    root_canon: Option<PathBuf>,
    /// Where relative paths start; `None` after a `cd` to an unknown place.
    base: Option<PathBuf>,
    /// Variables set exactly once in the whole script, by their value once set.
    vars: HashMap<String, Option<String>>,
    /// How often each variable is set anywhere (a loop variable counts twice).
    sets: HashMap<String, usize>,
    /// The first line with a loop.
    loop_line: Option<usize>,
    plan: Plan,
}

impl<'a> Ctx<'a> {
    fn new(script: &str, root: &'a Path, shell: Shell) -> Self {
        let mut ctx = Ctx {
            shell,
            root,
            root_canon: dunce::canonicalize(root).ok(),
            base: Some(root.to_path_buf()),
            vars: HashMap::new(),
            sets: HashMap::new(),
            loop_line: None,
            plan: Plan::default(),
        };
        for l in logical_lines(script, shell) {
            if let Logical::Code { text, .. } = l {
                ctx.count_sets(&text);
            }
        }
        ctx
    }

    fn problem(&mut self, line: usize, reason: Reason) {
        let p = Problem { line, reason };
        if !self.plan.problems.contains(&p) {
            self.plan.problems.push(p);
        }
    }

    /// Counts the variables `text` sets, nested code included.
    fn count_sets(&mut self, text: &str) {
        let lexed = lex(text, self.shell);
        for words in &lexed.statements {
            let mut set = |name: &str, times: usize| {
                *self.sets.entry(name.to_string()).or_default() += times;
            };
            match words.as_slice() {
                [Word::Var(n), Word::Op(eq), ..] if eq == "=" => set(n, 1),
                [Word::Var(n), _, Word::Op(eq), ..] if eq == "=" => set(n, 2),
                // `foreach ($f in …)`.
                [Word::Var(n), Word::Lit { text, .. }, ..] if text.eq_ignore_ascii_case("in") => {
                    set(n, 2)
                }
                _ => {}
            }
            if let Some(Word::Lit { text, .. }) = words.first() {
                if !self.shell.ps() {
                    if let Some((name, _)) = sh_assignment(text) {
                        set(name, 1);
                    }
                    if text == "for" || text == "read" || text == "local" || text == "export" {
                        for w in &words[1..] {
                            if let Word::Lit { text, .. } = w {
                                let name = text.split('=').next().unwrap_or(text);
                                set(name, 2);
                            }
                        }
                    }
                }
            }
            // `-OutVariable x` and friends set `x`.
            for pair in words.windows(2) {
                if let [Word::Param(p), Word::Lit { text, .. }] = pair {
                    let p = p.trim_end_matches(':').to_lowercase();
                    if [
                        "outvariable",
                        "ov",
                        "errorvariable",
                        "ev",
                        "pipelinevariable",
                        "pv",
                    ]
                    .contains(&p.as_str())
                    {
                        set(&text.to_lowercase(), 2);
                    }
                }
            }
            for w in words {
                if let Word::Expr(t) = w {
                    // `$x++`, `$x--`.
                    if t.ends_with("++") || t.ends_with("--") {
                        let name = t.trim_start_matches('$').trim_end_matches(['+', '-']);
                        set(&name.to_lowercase(), 2);
                    }
                }
            }
        }
        for (inner, hashtable) in lexed.nested {
            if !hashtable {
                self.count_sets(&inner);
            }
        }
    }

    fn line(&mut self, line: usize, text: &str, joined: bool) {
        let lexed = lex(text, self.shell);
        let count = lexed.statements.len() + lexed.nested.len();
        for r in &lexed.problems {
            self.problem(line, r.clone());
        }
        let alone = count == 1 && !joined;
        for words in &lexed.statements {
            self.statement(words, line, alone);
        }
        for (inner, hashtable) in &lexed.nested {
            self.nested(inner, *hashtable, line);
        }
    }

    fn nested(&mut self, text: &str, hashtable: bool, line: usize) {
        if hashtable {
            // `@{ Name = 'x'; Expression = { … } }`: only the values are code.
            for item in text.split(';') {
                let value = item.split_once('=').map(|(_, v)| v).unwrap_or(item);
                self.nested(value, false, line);
            }
            return;
        }
        let lexed = lex(text, self.shell);
        for r in &lexed.problems {
            self.problem(line, r.clone());
        }
        for words in &lexed.statements {
            self.statement(words, line, false);
        }
        for (inner, hashtable) in &lexed.nested {
            self.nested(inner, *hashtable, line);
        }
    }

    fn statement(&mut self, words: &[Word], line: usize, alone: bool) {
        for w in words {
            self.check_word(w, line);
        }
        if let Some(Word::Lit {
            text,
            quoted: false,
        }) = words.first()
        {
            if LOOPS.contains(&text.to_lowercase().as_str()) {
                self.loop_line.get_or_insert(line);
            }
        }
        // Assignments.
        if self.shell.ps() {
            match words {
                [Word::Var(n), Word::Op(eq), rest @ ..] if eq == "=" => {
                    let value = self.value_of(rest);
                    self.assign(n, value);
                    return self.statement(rest, line, false);
                }
                [Word::Expr(t), Word::Op(eq), ..] if eq == "=" && t.starts_with('$') => {
                    if t.contains('.') || t.contains(':') {
                        // `$env:Path = …` changes what later commands run.
                        // `$file.IsReadOnly = $false` changes the file.
                        self.problem(line, Reason::Dynamic(t.clone()));
                    }
                    return;
                }
                _ => {}
            }
        } else if let Some(Word::Lit { text, .. }) = words.first() {
            if let Some((name, value)) = sh_assignment(text) {
                let value = Some(value.to_string());
                self.assign(name, value);
                return self.statement(&words[1..], line, false);
            }
        }
        if let Some(Word::Expr(t)) = words.first() {
            if !self.shell.ps() && t.contains('=') {
                // `NAME="$x"`: set to something unknown.
                let name = t.split('=').next().unwrap_or_default().to_string();
                self.assign(&name, None);
                return self.statement(&words[1..], line, false);
            }
        }
        if let Some(Word::Lit {
            text,
            quoted: false,
        }) = words.first()
        {
            // `then rm x`, `do mv a b`: the command follows the keyword.
            let prefix = [
                "do", "then", "else", "elif", "if", "while", "until", "!", "{",
            ];
            if !self.shell.ps() && prefix.contains(&text.as_str()) {
                return self.statement(&words[1..], line, alone);
            }
        }
        self.redirections(words, line);
        let Some(first) = words.first() else {
            return;
        };
        let name = match first {
            // `0, 16` in `.Substring(0, 16)`: a number starts an expression.
            Word::Lit { text, .. }
                if self.shell.ps() && text.starts_with(|c: char| c.is_ascii_digit()) =>
            {
                return
            }
            Word::Lit { text, quoted } if !quoted || !self.shell.ps() => command_name(text),
            // An expression on its own (a string, a variable, `(…)`) prints it.
            _ => return,
        };
        let args = strip_redirect_targets(words);
        if NETWORK.contains(&name.as_str()) {
            return self.problem(line, Reason::Network(name));
        }
        if LINKS.contains(&name.as_str()) {
            return self.problem(line, Reason::Link);
        }
        if DYNAMIC.contains(&name.as_str()) {
            return self.problem(line, Reason::Dynamic(name));
        }
        if self.shell.ps() {
            if let Some(spec) = PS_SPECS.iter().find(|s| s.names.contains(&name.as_str())) {
                return self.ps_change(spec, &name, &args, line, alone);
            }
            if [
                "set-location",
                "sl",
                "cd",
                "chdir",
                "push-location",
                "pushd",
            ]
            .contains(&name.as_str())
            {
                return self.change_dir(&name, &args, line);
            }
            if ["pop-location", "popd"].contains(&name.as_str()) {
                self.base = None;
                return;
            }
            if PS_READ_ONLY.contains(&name.as_str()) || PS_KEYWORDS.contains(&name.as_str()) {
                return;
            }
        } else {
            if ["rm", "rmdir", "unlink", "mkdir", "touch", "cp", "mv", "tee"]
                .contains(&name.as_str())
            {
                return self.sh_change(&name, &args, line, alone);
            }
            if name == "cd" {
                return self.change_dir(&name, &args, line);
            }
            if name == "find" {
                for w in &args {
                    if let Some(p) = self.sh_option(w) {
                        if [
                            "delete", "exec", "execdir", "ok", "okdir", "fprint", "fprint0",
                        ]
                        .contains(&p.as_str())
                            || p.starts_with("fprint")
                            || p == "fls"
                        {
                            return self.problem(line, Reason::Dynamic(format!("find -{p}")));
                        }
                    }
                }
                return;
            }
            if SH_READ_ONLY.contains(&name.as_str()) || SH_KEYWORDS.contains(&name.as_str()) {
                return;
            }
        }
        self.problem(line, Reason::UnknownCommand(name));
    }

    /// Network addresses, .NET calls and file methods anywhere in a word.
    fn check_word(&mut self, w: &Word, line: usize) {
        let var;
        let text = match w {
            Word::Lit { text, .. } | Word::Expr(text) | Word::Group(text) => text,
            // `$ExecutionContext` passed on as it is.
            Word::Var(name) => {
                var = format!("${name}");
                &var
            }
            _ => return,
        };
        let lower = text.to_lowercase();
        if [
            "http://", "https://", "ftp://", "ftps://", "file://", "smb://",
        ]
        .iter()
        .any(|s| lower.contains(s))
            || lower.contains("system.net.")
            || lower.contains("net.webclient")
            || lower.contains("net.sockets")
        {
            return self.problem(line, Reason::Network(text.clone()));
        }
        if !self.shell.ps() {
            return;
        }
        let mut rest = lower.as_str();
        while let Some(at) = rest.find("]::") {
            let open = rest[..at].rfind('[').map(|o| o + 1).unwrap_or(0);
            let ty = rest[open..at].trim_start_matches("system.");
            if !SAFE_TYPES.contains(&ty) {
                return self.problem(line, Reason::Dynamic(format!("[{}]::", &rest[open..at])));
            }
            rest = &rest[at + 3..];
        }
        if lower.contains("$executioncontext") {
            return self.problem(line, Reason::Dynamic("$ExecutionContext".into()));
        }
        if matches!(w, Word::Expr(_) | Word::Group(_)) {
            if let Some(m) = odd_member(text) {
                self.problem(line, Reason::Dynamic(m));
            }
        }
    }

    fn assign(&mut self, name: &str, value: Option<String>) {
        let once = self.sets.get(name).copied().unwrap_or(0) == 1;
        self.vars.insert(name.to_string(), value.filter(|_| once));
    }

    /// The text `words` stand for, when it can be known: one literal, a variable set
    /// once to one, or `Join-Path` of such.
    fn value_of(&self, words: &[Word]) -> Option<String> {
        match words {
            [w] => self.value(w),
            [Word::Lit {
                text,
                quoted: false,
            }, rest @ ..]
                if self.shell.ps() && command_name(text) == "join-path" =>
            {
                self.join_path(rest)
            }
            _ => None,
        }
    }

    fn value(&self, w: &Word) -> Option<String> {
        match w {
            Word::Lit { text, .. } => Some(text.clone()),
            Word::Var(n) => self.vars.get(n).cloned().flatten(),
            Word::Group(inner) => {
                let lexed = lex(inner, self.shell);
                match lexed.statements.as_slice() {
                    [one] if lexed.problems.is_empty() => self.value_of(one),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn join_path(&self, args: &[Word]) -> Option<String> {
        let (mut parent, mut child) = (None, None);
        let mut i = 0;
        while i < args.len() {
            match &args[i] {
                Word::Param(p) => {
                    let p = p.trim_end_matches(':').to_lowercase();
                    let v = self.value(args.get(i + 1)?)?;
                    if "path".starts_with(&p) {
                        parent = Some(v);
                    } else if "childpath".starts_with(&p) {
                        child = Some(v);
                    } else {
                        return None;
                    }
                    i += 2;
                }
                w => {
                    let v = self.value(w)?;
                    if parent.is_none() {
                        parent = Some(v);
                    } else if child.is_none() {
                        child = Some(v);
                    } else {
                        return None;
                    }
                    i += 1;
                }
            }
        }
        Some(
            Path::new(&parent?)
                .join(child?)
                .to_string_lossy()
                .into_owned(),
        )
    }

    /// `Set-Location`, `cd`: the new folder must be a checked folder inside the
    /// working folder; provider drives (`Alias:`, `Temp:`) and options the reader
    /// does not know are refused.
    fn change_dir(&mut self, name: &str, args: &[Word], line: usize) {
        // (name, takes a value taken as written) or a switch.
        const PS: [(&str, Option<bool>); 4] = [
            ("path", Some(false)),
            ("literalpath", Some(true)),
            ("lp", Some(true)),
            ("passthru", None),
        ];
        let mut target: Option<(&Word, bool)> = None;
        let mut i = 0;
        while i < args.len() {
            let w = &args[i];
            i += 1;
            let found = match w {
                Word::Param(raw) if self.shell.ps() => {
                    let p = raw.trim_end_matches(':').to_lowercase();
                    let mut prefixed = PS.iter().filter(|(n, _)| n.starts_with(&p));
                    let hit = match (
                        PS.iter().find(|(n, _)| *n == p),
                        prefixed.next(),
                        prefixed.next(),
                    ) {
                        (Some(h), _, _) | (None, Some(h), None) if !p.is_empty() => h.1,
                        _ => {
                            return self.problem(line, Reason::Option(name.into(), format!("-{p}")))
                        }
                    };
                    match hit {
                        None => {
                            if raw.ends_with(':') {
                                i += 1;
                            }
                            continue;
                        }
                        Some(literal) => match args.get(i) {
                            Some(v) => {
                                i += 1;
                                (v, literal)
                            }
                            None => {
                                return self
                                    .problem(line, Reason::UnknownPath(format!("{name} -{p}")))
                            }
                        },
                    }
                }
                Word::Param(_) | Word::Op(_) => {
                    return self.problem(line, Reason::Option(name.into(), w.text()));
                }
                w => (w, !self.shell.ps()),
            };
            if target.replace(found).is_some() {
                return self.problem(line, Reason::Option(name.into(), found.0.text()));
            }
        }
        let Some((w, literal)) = target else {
            // `cd` alone goes home (sh); later relative paths are unknown.
            self.base = None;
            return;
        };
        self.base = match self.value(w) {
            // sh `cd -`: the folder before.
            Some(v) if v == "-" && !self.shell.ps() => {
                self.problem(line, Reason::Special(v));
                None
            }
            Some(v) => self.checked(line, &v, literal),
            None => {
                self.problem(line, Reason::UnknownPath(w.text()));
                None
            }
        };
    }

    /// `>` and `>>` targets are written.
    fn redirections(&mut self, words: &[Word], line: usize) {
        for (i, w) in words.iter().enumerate() {
            if !matches!(w, Word::Op(op) if op == ">") {
                continue;
            }
            let Some(target) = words.get(i + 1) else {
                continue;
            };
            let text = target.text().to_lowercase();
            if ["$null", "/dev/null", "nul", "nul:"].contains(&text.as_str()) {
                continue;
            }
            let raw = target.text();
            match self.value(target) {
                Some(v) => self.add(line, ChangeKind::Write, None, &v, true),
                None => self.problem(line, Reason::UnknownPath(raw)),
            }
        }
    }

    fn ps_change(&mut self, spec: &Spec, name: &str, args: &[Word], line: usize, alone: bool) {
        let mut found: Vec<(Arg, Vec<Word>)> = Vec::new();
        let mut positional = spec.positional.iter();
        let mut i = 0;
        while i < args.len() {
            let (arg, inline) = match &args[i] {
                Word::Param(p) => {
                    let (p, inline) = match p.split_once(':') {
                        Some((p, v)) => (p.to_lowercase(), Some(v.to_string())),
                        None => (p.to_lowercase(), None),
                    };
                    let all = spec.params.iter().chain(COMMON.iter());
                    let exact = all.clone().find(|(n, _)| *n == p);
                    let mut prefixed = all.filter(|(n, _)| n.starts_with(&p));
                    let arg = match (exact, prefixed.next(), prefixed.next()) {
                        (Some((_, a)), _, _) => *a,
                        (None, Some((_, a)), None) => *a,
                        _ => {
                            return self.problem(line, Reason::Option(name.into(), format!("-{p}")))
                        }
                    };
                    i += 1;
                    if arg == Arg::Switch {
                        // `-Force:$true` takes the next word.
                        if inline.as_deref() == Some("") {
                            i += 1;
                        }
                        continue;
                    }
                    (arg, inline.filter(|v| !v.is_empty()))
                }
                Word::Op(op) if op == "," => {
                    i += 1;
                    continue;
                }
                _ => match positional.next() {
                    Some(a) => (*a, None),
                    None => return self.problem(line, Reason::Option(name.into(), args[i].text())),
                },
            };
            let mut values = Vec::new();
            if let Some(v) = inline {
                values.push(Word::Lit {
                    text: v,
                    quoted: false,
                });
            } else if let Some(w) = args.get(i) {
                values.push(w.clone());
                i += 1;
                // `'a', 'b'`.
                while matches!(args.get(i), Some(Word::Op(op)) if op == ",") {
                    if let Some(w) = args.get(i + 1) {
                        values.push(w.clone());
                    }
                    i += 2;
                }
            }
            found.push((arg, values));
        }
        let get = |want: &[Arg]| -> Vec<(Word, bool)> {
            found
                .iter()
                .filter(|(a, _)| want.contains(a))
                .flat_map(|(a, vs)| vs.iter().map(move |v| (v.clone(), *a != Arg::Path)))
                .collect()
        };
        let mut sources = get(&[Arg::Path, Arg::LiteralPath]);
        let dest = get(&[Arg::Dest]);
        let kind = match (name, spec.kind) {
            (_, ChangeKind::Write) if spec.names[0] == "new-item" => {
                let ty = get(&[Arg::ItemType])
                    .first()
                    .and_then(|(w, _)| self.value(w))
                    .unwrap_or_default()
                    .to_lowercase();
                match ty.as_str() {
                    "" | "file" => ChangeKind::Write,
                    "directory" | "dir" | "d" => ChangeKind::CreateDir,
                    _ => return self.problem(line, Reason::Link),
                }
            }
            (_, k) => k,
        };
        if spec.names[0] == "compress-archive" {
            sources = dest.clone();
            sources.iter_mut().for_each(|(_, literal)| *literal = true);
        }
        if sources.is_empty() {
            if matches!(kind, ChangeKind::CreateDir | ChangeKind::Write)
                && !get(&[Arg::Name]).is_empty()
            {
                sources.push((
                    Word::Lit {
                        text: ".".into(),
                        quoted: true,
                    },
                    true,
                ));
            } else {
                // Paths from the pipeline.
                return self.problem(line, Reason::UnknownPath(format!("{name} (파이프라인)")));
            }
        }
        let names = get(&[Arg::Name]);
        for (w, literal) in sources {
            let Some(mut raw) = self.value(&w) else {
                self.problem(line, Reason::UnknownPath(w.text()));
                continue;
            };
            if let Some((n, _)) = names.first() {
                match self.value(n) {
                    Some(n) => raw = Path::new(&raw).join(n).to_string_lossy().into_owned(),
                    None => {
                        self.problem(line, Reason::UnknownPath(n.text()));
                        continue;
                    }
                }
            }
            if spec.names[0] == "compress-archive"
                && !Path::new(&raw)
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
            {
                raw.push_str(".zip");
            }
            match kind {
                ChangeKind::Copy | ChangeKind::Move if spec.names[0] == "rename-item" => {
                    let Some((n, _)) = get(&[Arg::NewName]).into_iter().next() else {
                        self.problem(line, Reason::UnknownPath(format!("{name} -NewName")));
                        continue;
                    };
                    let Some(new) = self.value(&n) else {
                        self.problem(line, Reason::UnknownPath(n.text()));
                        continue;
                    };
                    if new.contains(['/', '\\']) || new == ".." || new == "." {
                        self.problem(line, Reason::Outside(new));
                        continue;
                    }
                    let to = Path::new(&raw)
                        .parent()
                        .unwrap_or(Path::new(""))
                        .join(&new)
                        .to_string_lossy()
                        .into_owned();
                    self.add_pair(line, kind, &raw, literal, &to);
                }
                ChangeKind::Copy | ChangeKind::Move => {
                    let to = match dest.first() {
                        Some((d, _)) => match self.value(d) {
                            Some(v) => v,
                            None => {
                                self.problem(line, Reason::UnknownPath(d.text()));
                                continue;
                            }
                        },
                        // Into the current folder.
                        None => ".".to_string(),
                    };
                    self.add_pair(line, kind, &raw, literal, &to);
                }
                ChangeKind::Delete => self.add_delete(line, &raw, literal, alone),
                k => self.add(line, k, None, &raw, literal),
            }
        }
    }

    fn sh_change(&mut self, name: &str, args: &[Word], line: usize, alone: bool) {
        let allowed: &[char] = match name {
            "rm" => &['r', 'R', 'f', 'v', 'd', 'i', 'I'],
            "rmdir" | "unlink" | "touch" => &['v'],
            "mkdir" => &['p', 'v'],
            "cp" => &['r', 'R', 'f', 'i', 'n', 'p', 'a', 'v'],
            "mv" => &['f', 'i', 'n', 'v'],
            _ => &['a'],
        };
        let long: &[&str] = &["-recursive", "-force", "-verbose", "-parents"];
        let mut paths = Vec::new();
        let mut options_done = false;
        for w in args {
            match self.sh_option(w).filter(|_| !options_done) {
                Some(p) => {
                    if p == "-" {
                        options_done = true;
                        continue;
                    }
                    if long.contains(&p.as_str()) || p.chars().all(|c| allowed.contains(&c)) {
                        continue;
                    }
                    return self.problem(line, Reason::Option(name.into(), format!("-{p}")));
                }
                None => match self.value(w).or_else(|| match w {
                    // After `--`.
                    Word::Param(p) => Some(format!("-{p}")),
                    _ => None,
                }) {
                    Some(v) => paths.push(v),
                    None => {
                        let raw = w.text();
                        let reason = if raw.contains(['*', '?', '[']) {
                            Reason::Wildcard(raw)
                        } else {
                            Reason::UnknownPath(raw)
                        };
                        return self.problem(line, reason);
                    }
                },
            }
        }
        if paths.is_empty() {
            return self.problem(line, Reason::UnknownPath(format!("{name} (파이프라인)")));
        }
        match name {
            "rm" | "rmdir" | "unlink" => {
                for p in paths {
                    self.add_delete(line, &p, true, alone);
                }
            }
            "mkdir" => paths
                .iter()
                .for_each(|p| self.add(line, ChangeKind::CreateDir, None, p, true)),
            "touch" | "tee" => paths
                .iter()
                .for_each(|p| self.add(line, ChangeKind::Write, None, p, true)),
            _ => {
                let kind = if name == "cp" {
                    ChangeKind::Copy
                } else {
                    ChangeKind::Move
                };
                if paths.len() < 2 {
                    return self.problem(line, Reason::UnknownPath(name.into()));
                }
                let to = paths.pop().expect("two or more");
                for p in paths {
                    self.add_pair(line, kind, &p, true, &to);
                }
            }
        }
    }

    /// An sh option, written out or held by a variable (`"$o"` with `o=-delete`).
    fn sh_option(&self, w: &Word) -> Option<String> {
        match w {
            Word::Param(p) => Some(p.clone()),
            Word::Var(_) => self
                .value(w)
                .filter(|v| v.len() > 1 && v.starts_with('-'))
                .map(|v| v[1..].to_string()),
            _ => None,
        }
    }

    fn add_delete(&mut self, line: usize, raw: &str, literal: bool, alone: bool) {
        if !alone {
            self.problem(line, Reason::DeleteNotAlone);
        }
        self.add(line, ChangeKind::Delete, None, raw, literal);
    }

    /// A copy or move of `raw` to `to_raw`; into it when it is a folder.
    fn add_pair(&mut self, line: usize, kind: ChangeKind, raw: &str, literal: bool, to_raw: &str) {
        let Some(from) = self.checked(line, raw, literal) else {
            return;
        };
        if kind == ChangeKind::Move && self.is_root(&from) {
            return self.problem(line, Reason::WorkingFolder);
        }
        // A relative link keeps pointing where it says from its new place.
        if holds_a_link(&from) {
            return self.problem(line, Reason::Link);
        }
        let Some(mut to) = self.checked(line, to_raw, true) else {
            return;
        };
        // `mkdir -p b/c` makes `b` too.
        let made_here = self
            .plan
            .changes
            .iter()
            .any(|c| c.kind == ChangeKind::CreateDir && c.to.starts_with(&to));
        if to.is_dir() || made_here {
            if let Some(name) = from.file_name() {
                to = to.join(name);
            }
        }
        self.plan.changes.push(Change {
            line,
            kind,
            from: Some(from),
            to,
        });
    }

    fn add(
        &mut self,
        line: usize,
        kind: ChangeKind,
        from: Option<PathBuf>,
        raw: &str,
        literal: bool,
    ) {
        let Some(to) = self.checked(line, raw, literal) else {
            return;
        };
        if kind == ChangeKind::Delete && self.is_root(&to) {
            return self.problem(line, Reason::WorkingFolder);
        }
        self.plan.changes.push(Change {
            line,
            kind,
            from,
            to,
        });
    }

    fn is_root(&self, p: &Path) -> bool {
        same_path(p, &normalize(self.root))
    }

    fn checked(&mut self, line: usize, raw: &str, literal: bool) -> Option<PathBuf> {
        match check_path(
            raw,
            literal,
            self.base.as_deref(),
            self.root,
            self.root_canon.as_deref(),
        ) {
            Ok(p) => Some(p),
            Err(r) => {
                self.problem(line, r);
                None
            }
        }
    }

    fn finish(mut self) -> Plan {
        // A delete of something another change writes: the app deletes after the
        // script, so it would take the new file away.
        let deletes: Vec<(usize, PathBuf)> = self
            .plan
            .changes
            .iter()
            .filter(|c| c.kind == ChangeKind::Delete)
            .map(|c| (c.line, c.to.clone()))
            .collect();
        for (line, del) in deletes {
            let clash = self
                .plan
                .changes
                .iter()
                .any(|c| c.kind != ChangeKind::Delete && within(&c.to, &del));
            if clash {
                self.problem(line, Reason::DeleteThenChange(shown(&del, self.root)));
            }
        }
        if let Some(line) = self.loop_line {
            if !self.plan.changes.is_empty() {
                self.problem(line, Reason::LoopChange);
            }
        }
        self.plan.problems.sort_by_key(|p| p.line);
        self.plan
    }
}

/// Words that start a loop, in either shell.
const LOOPS: &[&str] = &[
    "while",
    "until",
    "for",
    "foreach",
    "do",
    "select",
    "foreach-object",
    "%",
];

/// `NAME=value` (sh).
fn sh_assignment(word: &str) -> Option<(&str, &str)> {
    let (name, value) = word.split_once('=')?;
    let ok = !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !name.starts_with(|c: char| c.is_ascii_digit());
    ok.then_some((name, value))
}

/// The words of a statement without its redirections and their targets.
fn strip_redirect_targets(words: &[Word]) -> Vec<Word> {
    let mut out = Vec::new();
    let mut skip = false;
    for w in &words[1.min(words.len())..] {
        if skip {
            skip = false;
            continue;
        }
        if matches!(w, Word::Op(op) if op == ">" || op == "<") {
            skip = true;
            continue;
        }
        out.push(w.clone());
    }
    out
}

/// A command's name as looked up: lower case for PowerShell names, no folder, no
/// `.exe`.
fn command_name(text: &str) -> String {
    let base = text
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(text)
        .to_lowercase();
    for ext in [".exe", ".com", ".bat", ".cmd", ".ps1"] {
        if let Some(stem) = base.strip_suffix(ext) {
            return stem.to_string();
        }
    }
    base
}

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

/// `raw` as an absolute path inside `root`, or why it may not be used.
fn check_path(
    raw: &str,
    literal: bool,
    base: Option<&Path>,
    root: &Path,
    root_canon: Option<&Path>,
) -> Result<PathBuf, Reason> {
    let unknown = || Reason::UnknownPath(raw.to_string());
    if raw.trim().is_empty() {
        return Err(unknown());
    }
    if !literal && raw.contains(['*', '?', '[']) {
        return Err(Reason::Wildcard(raw.to_string()));
    }
    let special = || Reason::Special(raw.to_string());
    if raw.starts_with('~') || raw.starts_with("\\\\") || raw.starts_with("//") {
        return Err(special());
    }
    // `HKLM:`, `Env:`, `Registry::…`: not files.
    if let Some((drive, _)) = raw.split_once(':') {
        if drive.len() > 1 && drive.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(special());
        }
        if cfg!(target_os = "windows") && drive.len() == 1 && !raw[2..].starts_with(['\\', '/']) {
            // `C:file` is relative to that drive's current folder.
            return Err(special());
        }
    }
    if raw.contains("::") {
        return Err(special());
    }
    for part in raw.split(['/', '\\']) {
        if part.contains("..") && part.chars().all(|c| c == '.' || c == ' ') {
            return Err(Reason::ParentDir(raw.to_string()));
        }
        if cfg!(target_os = "windows") && is_device_name(part) {
            return Err(special());
        }
    }
    let p = Path::new(raw);
    if p.has_root() && !p.is_absolute() {
        // `\folder` on Windows: the root of the current drive.
        return Err(special());
    }
    let abs = if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.ok_or_else(unknown)?.join(p)
    };
    let abs = normalize(&abs);
    let root_norm = normalize(root);
    let named_inside = within(&abs, &root_norm);
    let (Some(root_canon), Some(canon)) = (root_canon, canonical_prefix(&abs)) else {
        return Err(if named_inside {
            Reason::Escape(raw.to_string())
        } else {
            Reason::Outside(raw.to_string())
        });
    };
    if !within(&canon, root_canon) {
        return Err(if named_inside {
            Reason::Escape(raw.to_string())
        } else {
            Reason::Outside(raw.to_string())
        });
    }
    if !named_inside {
        // Inside only through a link: the script names somewhere else.
        return Err(Reason::Outside(raw.to_string()));
    }
    Ok(abs)
}

fn is_device_name(part: &str) -> bool {
    let stem = part
        .split('.')
        .next()
        .unwrap_or(part)
        .trim_end()
        .to_uppercase();
    matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit())
}

/// `p` without `.` parts (`..` is refused before this).
fn normalize(p: &Path) -> PathBuf {
    p.components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect()
}

/// `p` with its deepest existing part resolved (links followed); `None` when that
/// part cannot be resolved (a dangling link).
fn canonical_prefix(p: &Path) -> Option<PathBuf> {
    let mut existing = p;
    let mut rest = Vec::new();
    loop {
        if std::fs::symlink_metadata(existing).is_ok() {
            break;
        }
        rest.push(existing.file_name()?.to_os_string());
        existing = existing.parent()?;
    }
    let mut out = dunce::canonicalize(existing).ok()?;
    for part in rest.iter().rev() {
        out.push(part);
    }
    Some(out)
}

/// `p` is `root` or inside it (case-insensitively on Windows).
pub(crate) fn within(p: &Path, root: &Path) -> bool {
    let a: Vec<String> = p.components().map(|c| comp(&c)).collect();
    let b: Vec<String> = root.components().map(|c| comp(&c)).collect();
    a.len() >= b.len() && a[..b.len()] == b[..]
}

/// The most entries [`holds_a_link`] looks at before it gives up and says yes.
const LINK_SCAN_LIMIT: usize = 100_000;

/// `p` is a link, or a folder with a link somewhere inside (or too big to tell).
fn holds_a_link(p: &Path) -> bool {
    let mut left = LINK_SCAN_LIMIT;
    let mut todo = vec![p.to_path_buf()];
    while let Some(p) = todo.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() || left == 0 {
            return true;
        }
        left -= 1;
        if meta.is_dir() {
            match std::fs::read_dir(&p) {
                Ok(entries) => todo.extend(entries.flatten().map(|e| e.path())),
                Err(_) => return true,
            }
        }
    }
    false
}

fn same_path(a: &Path, b: &Path) -> bool {
    within(a, b) && within(b, a)
}

fn comp(c: &Component) -> String {
    let s = c.as_os_str().to_string_lossy();
    if cfg!(target_os = "windows") {
        s.to_lowercase()
    } else {
        s.into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder() -> (tempfile::TempDir, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap().join("work");
        std::fs::create_dir_all(root.join("docs")).unwrap();
        std::fs::write(root.join("a.txt"), "a").unwrap();
        std::fs::write(root.join("docs/b.txt"), "b").unwrap();
        (tmp, root)
    }

    fn ps(script: &str, root: &Path) -> Plan {
        plan(script, root, Shell::PowerShell)
    }

    fn sh(script: &str, root: &Path) -> Plan {
        plan(script, root, Shell::Sh)
    }

    fn reasons(p: &Plan) -> Vec<Reason> {
        p.problems.iter().map(|p| p.reason.clone()).collect()
    }

    fn change(line: usize, kind: ChangeKind, from: Option<PathBuf>, to: PathBuf) -> Change {
        Change {
            line,
            kind,
            from,
            to,
        }
    }

    #[test]
    fn a_read_only_script_changes_nothing_and_may_run() {
        let (_t, root) = folder();
        let p = ps(
            "$files = Get-ChildItem -LiteralPath '.' -File\n\
             $files | Sort-Object Length -Descending | Select-Object -First 5 | Format-Table Name, Length\n\
             foreach ($f in $files) { Write-Output (\"{0} {1}\" -f $f.Name, [math]::Round($f.Length / 1KB, 1)) }",
            &root,
        );
        assert_eq!(p, Plan::default());
        let p = sh(
            "ls -la . | sort -k5 -n | head -5\nfind . -name '*.txt' | wc -l",
            &root,
        );
        assert_eq!(p, Plan::default());
    }

    #[test]
    fn written_paths_become_the_change_list() {
        let (_t, root) = folder();
        let p = ps(
            "New-Item -ItemType Directory -Path 'backup' -Force | Out-Null\n\
             Copy-Item -LiteralPath 'a.txt' -Destination 'backup'\n\
             Move-Item 'docs/b.txt' 'docs/c.txt'\n\
             Rename-Item -LiteralPath 'a.txt' -NewName 'a-old.txt'\n\
             'hi' | Set-Content -LiteralPath 'note.txt'\n\
             Get-ChildItem | Export-Csv -Path (Join-Path '.' 'list.csv') -NoTypeInformation\n\
             Remove-Item -LiteralPath 'docs/b.txt'",
            &root,
        );
        assert_eq!(p.problems, vec![], "{:?}", p.problems);
        assert_eq!(
            p.changes,
            vec![
                change(1, ChangeKind::CreateDir, None, root.join("backup")),
                // `backup` is made on line 1, so the copy lands inside it.
                change(
                    2,
                    ChangeKind::Copy,
                    Some(root.join("a.txt")),
                    root.join("backup/a.txt")
                ),
                change(
                    3,
                    ChangeKind::Move,
                    Some(root.join("docs/b.txt")),
                    root.join("docs/c.txt")
                ),
                change(
                    4,
                    ChangeKind::Move,
                    Some(root.join("a.txt")),
                    root.join("a-old.txt")
                ),
                change(5, ChangeKind::Write, None, root.join("note.txt")),
                change(6, ChangeKind::Write, None, root.join("list.csv")),
                change(7, ChangeKind::Delete, None, root.join("docs/b.txt")),
            ]
        );
        assert_eq!(p.delete_lines(), vec![7]);
    }

    #[test]
    fn a_copy_into_an_existing_folder_lands_inside_it() {
        let (_t, root) = folder();
        let p = ps("Copy-Item 'a.txt' 'docs'", &root);
        assert_eq!(
            p.changes,
            vec![change(
                1,
                ChangeKind::Copy,
                Some(root.join("a.txt")),
                root.join("docs/a.txt")
            )]
        );
        let p = sh("cp -r a.txt docs\nmv docs/b.txt .", &root);
        assert_eq!(p.problems, vec![]);
        assert_eq!(p.changes[0].to, root.join("docs/a.txt"));
        assert_eq!(p.changes[1].to, root.join("b.txt"));
    }

    #[test]
    fn a_variable_set_once_to_a_path_is_followed() {
        let (_t, root) = folder();
        let p = ps(
            "$dest = Join-Path -Path '.' -ChildPath 'out'\n\
             New-Item -ItemType Directory -Path $dest\n\
             Copy-Item -LiteralPath \"a.txt\" -Destination \"$dest\"",
            &root,
        );
        assert_eq!(p.problems, vec![]);
        assert_eq!(p.changes[0].to, root.join("out"));
        assert_eq!(p.changes[1].to, root.join("out/a.txt"));
        let p = sh("D=out\nmkdir -p \"$D\"", &root);
        assert_eq!(p.problems, vec![]);
        assert_eq!(p.changes[0].to, root.join("out"));
    }

    #[test]
    fn a_path_that_cannot_be_known_stops_the_script() {
        let (_t, root) = folder();
        for script in [
            // A loop variable.
            "foreach ($f in Get-ChildItem) { Remove-Item -LiteralPath $f.FullName }",
            // From the pipeline.
            "Get-ChildItem -Filter '*.tmp' | Remove-Item",
            // Set twice.
            "$p = 'a.txt'\n$p = 'b.txt'\nRemove-Item -LiteralPath $p",
            // Built from other values.
            "$p = \"$env:TEMP\\x\"\nRemove-Item -LiteralPath $p",
        ] {
            let p = ps(script, &root);
            assert!(
                reasons(&p)
                    .iter()
                    .any(|r| matches!(r, Reason::UnknownPath(_))),
                "{script}: {:?}",
                p.problems
            );
            assert!(!p.can_run());
        }
        let p = sh("for f in a b; do rm \"$f\"; done", &root);
        assert!(
            reasons(&p).contains(&Reason::UnknownPath("$f".into())),
            "{:?}",
            p.problems
        );
        let p = sh("if [ -f a.txt ]; then rm a.txt; fi", &root);
        assert_eq!(reasons(&p), vec![Reason::DeleteNotAlone]);
    }

    #[test]
    fn wildcards_and_parent_folders_are_refused() {
        let (_t, root) = folder();
        assert_eq!(
            reasons(&ps("Remove-Item -Path '*.txt'", &root)),
            vec![Reason::Wildcard("*.txt".into())]
        );
        assert_eq!(
            reasons(&sh("rm *.txt", &root)),
            vec![Reason::Wildcard("*.txt".into())]
        );
        // Quoted, a star is a name in sh and with -LiteralPath.
        assert!(ps("Remove-Item -LiteralPath 'x*.txt'", &root).can_run());
        for bad in ["../a.txt", "docs/../../a.txt", "docs/.../a.txt"] {
            assert_eq!(
                reasons(&ps(&format!("Remove-Item -LiteralPath '{bad}'"), &root)),
                vec![Reason::ParentDir(bad.into())],
                "{bad}"
            );
        }
        assert_eq!(
            reasons(&sh("mv a.txt ../a.txt", &root)),
            vec![Reason::ParentDir("../a.txt".into())]
        );
    }

    #[test]
    fn paths_outside_the_working_folder_are_refused() {
        let (tmp, root) = folder();
        let outside = tmp.path().join("other.txt");
        let o = outside.display().to_string();
        assert_eq!(
            reasons(&ps(
                &format!("Set-Content -LiteralPath '{o}' -Value 1"),
                &root
            )),
            vec![Reason::Outside(o.clone())]
        );
        assert_eq!(
            reasons(&sh(&format!("cp a.txt '{o}'"), &root)),
            vec![Reason::Outside(o.clone())]
        );
        // A sibling whose name starts like the folder's.
        let sibling = format!("{}-2/x", root.display());
        assert_eq!(
            reasons(&sh(&format!("touch '{sibling}'"), &root)),
            vec![Reason::Outside(sibling)]
        );
        // `cd` out of the folder.
        let up = tmp.path().display().to_string();
        assert_eq!(
            reasons(&ps(
                &format!("Set-Location '{up}'\nRemove-Item -LiteralPath 'other.txt'"),
                &root
            )),
            vec![
                Reason::Outside(up.clone()),
                Reason::UnknownPath("other.txt".into())
            ]
        );
        // Absolute paths inside are fine.
        let inside = root.join("docs/b.txt").display().to_string();
        assert!(sh(&format!("rm '{inside}'"), &root).can_run());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_out_of_the_folder_is_an_escape() {
        let (tmp, root) = folder();
        let away = tmp.path().join("away");
        std::fs::create_dir(&away).unwrap();
        std::os::unix::fs::symlink(&away, root.join("link")).unwrap();
        std::os::unix::fs::symlink(tmp.path().join("gone"), root.join("dangling")).unwrap();
        for target in ["link/x.txt", "link", "dangling/x"] {
            assert_eq!(
                reasons(&sh(&format!("touch '{target}'"), &root)),
                vec![Reason::Escape(target.into())],
                "{target}"
            );
        }
        // A link that stays inside is fine.
        std::os::unix::fs::symlink(root.join("docs"), root.join("inner")).unwrap();
        assert!(sh("touch inner/x.txt", &root).can_run());
    }

    #[test]
    fn network_device_and_home_paths_are_refused() {
        let (_t, root) = folder();
        for (script, reason) in [
            (
                "Remove-Item -LiteralPath '\\\\server\\share\\a'",
                Reason::Special("\\\\server\\share\\a".into()),
            ),
            (
                "Remove-Item -LiteralPath '~/a.txt'",
                Reason::Special("~/a.txt".into()),
            ),
            (
                "Remove-Item -LiteralPath 'HKCU:\\Software\\x'",
                Reason::Special("HKCU:\\Software\\x".into()),
            ),
            (
                "Remove-Item -LiteralPath 'Microsoft.PowerShell.Core\\FileSystem::x'",
                Reason::Special("Microsoft.PowerShell.Core\\FileSystem::x".into()),
            ),
        ] {
            assert_eq!(reasons(&ps(script, &root)), vec![reason], "{script}");
        }
    }

    #[test]
    fn network_commands_are_refused() {
        let (_t, root) = folder();
        for script in [
            "Invoke-WebRequest -Uri 'https://example.com/x' -OutFile 'x'",
            "iwr example.com",
            "curl.exe -o x example.com",
            "$c = New-Object System.Net.WebClient",
            "Start-BitsTransfer -Source a -Destination b",
            "Get-Content 'a.txt' | Out-File 'http://example.com/a'",
        ] {
            let r = reasons(&ps(script, &root));
            assert!(
                r.iter().any(|r| matches!(r, Reason::Network(_))),
                "{script}: {r:?}"
            );
        }
        for script in [
            "wget http://x/y",
            "curl -s https://x | head",
            "scp a.txt host:/tmp",
            "nc -l 80",
        ] {
            let r = reasons(&sh(script, &root));
            assert!(
                r.iter().any(|r| matches!(r, Reason::Network(_))),
                "{script}: {r:?}"
            );
        }
    }

    #[test]
    fn code_built_at_run_time_is_refused() {
        let (_t, root) = folder();
        for script in [
            "Invoke-Expression 'Remove-Item a.txt'",
            "iex $code",
            "& 'Remove-Item' a.txt",
            ". ./other.ps1",
            "Start-Process cmd -ArgumentList '/c del a.txt'",
            "cmd /c del a.txt",
            "[System.IO.File]::Delete('a.txt')",
            "(Get-Item 'a.txt').Delete()",
            "$f = Get-Item 'a.txt'; $f.IsReadOnly = $true",
            "$s = [scriptblock]::Create('rm a.txt')",
        ] {
            let r = reasons(&ps(script, &root));
            assert!(
                r.iter().any(|r| matches!(r, Reason::Dynamic(_))),
                "{script}: {r:?}"
            );
        }
        for script in [
            "eval \"rm a.txt\"",
            "rm $(cat list)",
            "rm `cat list`",
            "find . -name x -delete",
            "find . -exec rm {} ;",
            "sh -c 'rm a'",
        ] {
            let r = reasons(&sh(script, &root));
            assert!(
                r.iter().any(|r| matches!(r, Reason::Dynamic(_))),
                "{script}: {r:?}"
            );
        }
    }

    #[test]
    fn unknown_commands_and_options_are_refused() {
        let (_t, root) = folder();
        assert_eq!(
            reasons(&ps(
                "Set-ItemProperty 'a.txt' -Name IsReadOnly -Value $true",
                &root
            )),
            vec![Reason::UnknownCommand("set-itemproperty".into())]
        );
        assert_eq!(
            reasons(&ps("Remove-Item -Path 'docs' -Include '*.txt'", &root)),
            vec![Reason::Option("remove-item".into(), "-include".into())]
        );
        assert_eq!(
            reasons(&ps("Copy-Item 'a.txt' -ToSession $s 'x'", &root)),
            vec![Reason::Option("copy-item".into(), "-tosession".into())]
        );
        assert_eq!(
            reasons(&sh("python3 x.py", &root)),
            vec![Reason::UnknownCommand("python3".into())]
        );
        assert_eq!(
            reasons(&sh("cp -s a.txt b.txt", &root)),
            vec![Reason::Option("cp".into(), "-s".into())]
        );
    }

    #[test]
    fn a_change_of_folder_moves_where_relative_paths_start() {
        let (_t, root) = folder();
        let p = ps(
            "Set-Location 'docs'\nRemove-Item -LiteralPath 'b.txt'",
            &root,
        );
        assert_eq!(
            p.changes,
            vec![change(2, ChangeKind::Delete, None, root.join("docs/b.txt"))]
        );
        // After `cd` to an unknown place, relative paths are unknown.
        let unknown = |p: &str| Reason::UnknownPath(p.into());
        let p = sh("cd \"$X\"\nrm b.txt", &root);
        assert_eq!(reasons(&p), vec![unknown("$X"), unknown("b.txt")]);
        let p = sh("cd \"$X\"\ncd docs\nrm b.txt", &root);
        assert_eq!(
            reasons(&p),
            vec![unknown("$X"), unknown("docs"), unknown("b.txt")]
        );
    }

    #[test]
    fn hashtables_and_arrays_are_read_inside() {
        let (_t, root) = folder();
        let p = ps(
            "Get-ChildItem | Select-Object Name, @{Name='KB';Expression={[math]::Round($_.Length / 1KB, 1)}}\n\
             $names = @('a.txt', 'docs')",
            &root,
        );
        assert_eq!(p, Plan::default());
        let p = ps(
            "Get-ChildItem | Select-Object @{Name='x';Expression={Remove-Item 'a.txt'}}",
            &root,
        );
        assert_eq!(reasons(&p), vec![Reason::DeleteNotAlone]);
        let p = ps("$x = @(Invoke-WebRequest 'example.com')", &root);
        assert_eq!(
            reasons(&p),
            vec![Reason::Network("invoke-webrequest".into())]
        );
    }

    #[test]
    fn a_move_into_a_folder_made_earlier_lands_inside_it() {
        let (_t, root) = folder();
        let p = sh("mkdir out\nmv a.txt out", &root);
        assert_eq!(p.changes[1].to, root.join("out/a.txt"));
    }

    #[test]
    fn system_net_types_are_network() {
        let (_t, root) = folder();
        let p = ps("[System.Net.Dns]::GetHostAddresses('example.com')", &root);
        assert!(
            matches!(reasons(&p).as_slice(), [Reason::Network(_)]),
            "{:?}",
            p.problems
        );
    }

    #[test]
    fn a_new_name_is_a_name_not_a_path() {
        let (_t, root) = folder();
        for name in ["../x.txt", "docs/x.txt", ".."] {
            let p = ps(
                &format!("Rename-Item -LiteralPath 'a.txt' -NewName '{name}'"),
                &root,
            );
            assert_eq!(reasons(&p), vec![Reason::Outside(name.into())], "{name}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_path_named_outside_is_outside_even_through_a_link_back_in() {
        let (tmp, root) = folder();
        let link = tmp.path().join("into-work");
        std::os::unix::fs::symlink(&root, &link).unwrap();
        let raw = link.join("a.txt").display().to_string();
        assert_eq!(
            reasons(&sh(&format!("rm '{raw}'"), &root)),
            vec![Reason::Outside(raw)]
        );
    }

    #[test]
    fn links_are_refused() {
        let (_t, root) = folder();
        assert_eq!(reasons(&sh("ln -s /etc x", &root)), vec![Reason::Link]);
        assert_eq!(
            reasons(&ps(
                "New-Item -ItemType SymbolicLink -Path 'x' -Target 'C:\\'",
                &root
            )),
            vec![Reason::Option("new-item".into(), "-target".into())]
        );
        assert_eq!(
            reasons(&ps("New-Item -ItemType Junction -Path 'x'", &root)),
            vec![Reason::Link]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_not_moved_or_copied() {
        let (_t, root) = folder();
        // Inside where it is; outside once it moves up a level.
        std::os::unix::fs::symlink("../a.txt", root.join("docs/up")).unwrap();
        for script in [
            "mv docs/up up",
            "cp docs/up x",
            "mv docs keep",
            "cp -r docs keep",
        ] {
            assert_eq!(reasons(&sh(script, &root)), vec![Reason::Link], "{script}");
        }
        let p = ps("Move-Item -LiteralPath 'docs' -Destination 'keep'", &root);
        assert_eq!(reasons(&p), vec![Reason::Link]);
        assert!(sh("mv a.txt b.txt", &root).can_run());
    }

    #[test]
    fn a_move_into_a_folder_made_with_its_parents_lands_inside_it() {
        let (_t, root) = folder();
        let p = sh("mkdir -p b/c\nmv a.txt b", &root);
        assert_eq!(p.changes[1].to, root.join("b/a.txt"));
        let p = sh("mkdir -p b/c\nmv a.txt b/c/d", &root);
        assert_eq!(p.changes[1].to, root.join("b/c/d"));
    }

    #[test]
    fn the_execution_context_is_refused_however_it_is_reached() {
        let (_t, root) = folder();
        for script in [
            "Write-Output $ExecutionContext",
            "$ExecutionContext.InvokeCommand.InvokeScript('ls')",
            "Write-Output \"$($executioncontext.SessionState)\"",
            "Get-ChildItem | Select-Object @{n='x';e={$ExecutionContext.SessionState}}",
        ] {
            assert_eq!(
                reasons(&ps(script, &root)),
                [Reason::Dynamic("$ExecutionContext".into())],
                "{script}"
            );
        }
    }

    #[test]
    fn the_folder_a_script_changes_to_is_checked() {
        let (_t, root) = folder();
        let outside = tempfile::tempdir().unwrap();
        let out = outside.path().display().to_string();
        for (script, want) in [
            (
                format!("Set-Location '{out}'"),
                Reason::Outside(out.clone()),
            ),
            (
                format!("Set-Location -LiteralPath:'{out}'"),
                Reason::Outside(out.clone()),
            ),
            (
                format!("Push-Location '{out}'"),
                Reason::Outside(out.clone()),
            ),
            (
                "Set-Location Alias:".into(),
                Reason::Special("Alias:".into()),
            ),
            (
                "Set-Location Temp:\\".into(),
                Reason::Special("Temp:\\".into()),
            ),
            ("cd Variable:".into(), Reason::Special("Variable:".into())),
            (
                "Set-Location $nowhere".into(),
                Reason::UnknownPath("$nowhere".into()),
            ),
            ("Set-Location '*'".into(), Reason::Wildcard("*".into())),
            (
                "Push-Location -StackName s 'docs'".into(),
                Reason::Option("push-location".into(), "-stackname".into()),
            ),
            (
                "Set-Location 'docs' 'x'".into(),
                Reason::Option("set-location".into(), "x".into()),
            ),
        ] {
            assert_eq!(reasons(&ps(&script, &root)), [want], "{script}");
        }
        for (script, want) in [
            (format!("cd '{out}'"), Reason::Outside(out.clone())),
            ("cd -".into(), Reason::Special("-".into())),
            (
                "cd -P docs".into(),
                Reason::Option("cd".into(), "-P".into()),
            ),
        ] {
            assert_eq!(reasons(&sh(&script, &root)), [want], "{script}");
        }
        let p = ps(
            "Set-Location -LiteralPath 'docs' -PassThru\nRemove-Item 'x.txt'",
            &root,
        );
        assert!(p.can_run(), "{:?}", p.problems);
        assert_eq!(p.changes[0].to, root.join("docs").join("x.txt"));
        let p = sh("cd docs\nrm x.txt", &root);
        assert_eq!(p.changes[0].to, root.join("docs").join("x.txt"));
    }

    #[test]
    fn options_are_read_however_they_are_quoted() {
        let (_t, root) = folder();
        let outside = tempfile::tempdir().unwrap();
        let out = outside.path().display().to_string();
        // PowerShell `-Name:value` with a quoted or variable value.
        for script in [
            format!("Remove-Item -Path:'{out}'"),
            format!("Remove-Item -LiteralPath:\"{out}\""),
            format!("$p = '{out}'\nRemove-Item -Path:$p"),
            format!("Copy-Item 'a.txt' -Destination:'{out}'"),
        ] {
            let p = ps(&script, &root);
            assert!(
                reasons(&p).iter().any(|r| matches!(r, Reason::Outside(_))),
                "{script}: {:?}",
                p.problems
            );
        }
        assert_eq!(
            reasons(&ps(
                "New-Item -ItemType:'SymbolicLink' -Path 'l' -Value 'a.txt'",
                &root
            )),
            [Reason::Link]
        );
        let p = ps("Remove-Item -LiteralPath:'a.txt' -Force:$true", &root);
        assert!(p.can_run(), "{:?}", p.problems);
        assert_eq!(p.changes[0].to, root.join("a.txt"));
        let p = ps(
            "Copy-Item -Path:'a.txt' -Destination:(Join-Path -Path:'docs' -ChildPath:'b.txt')",
            &root,
        );
        assert!(p.can_run(), "{:?}", p.problems);
        assert_eq!(p.changes[0].to, root.join("docs").join("b.txt"));
        // sh options stay options in quotes or variables.
        for (script, why) in [
            ("find . '-delete'", Reason::Dynamic("find -delete".into())),
            (
                "o=-delete\nfind . \"$o\"",
                Reason::Dynamic("find -delete".into()),
            ),
            (
                "mv a.txt '--target-directory=docs'",
                Reason::Option("mv".into(), "--target-directory=docs".into()),
            ),
            (
                "o=-t\ncp \"$o\" docs a.txt",
                Reason::Option("cp".into(), "-t".into()),
            ),
        ] {
            assert_eq!(reasons(&sh(script, &root)), [why], "{script}");
        }
        assert!(sh("rm -- '-x'", &root).can_run());
    }

    #[test]
    fn only_known_methods_are_called() {
        let (_t, root) = folder();
        for (script, why) in [
            ("(Get-Item 'a.txt').Delete()", ".delete()"),
            (
                "(Get-Item 'a.txt').Replace('docs\\b.txt', $null)",
                ".replace()",
            ),
            (
                "$f = Get-Item 'a.txt'\n$f.MoveTo('docs\\a.txt')",
                ".moveto()",
            ),
            ("(Get-Item 'a.txt').'Delete'()", ".'…"),
            ("(Get-Item 'a.txt').\"Delete\"()", ".\"…"),
            ("$m = 'Delete'\n(Get-Item 'a.txt').$m()", ".$…"),
            ("(Get-Item 'a.txt').('Delete')()", ".(…"),
            ("(Get-Item 'a.txt').ForEach('Delete')", ".foreach()"),
            ("$x = (Get-Item 'a.txt').Delete\n$x.Invoke()", ".invoke()"),
            ("Get-ChildItem | Where-Object { $_.Delete() }", ".delete()"),
        ] {
            let p = ps(script, &root);
            assert!(
                reasons(&p).contains(&Reason::Dynamic(why.into())),
                "{script}: {:?}",
                p.problems
            );
        }
        for script in [
            "Write-Output ('a.txt'.ToUpper().Substring(0, 1))",
            "Get-ChildItem | Where-Object { $_.GetFileSystemInfos().Count -eq 0 }",
            "Write-Output (Get-Date).AddDays(-30).ToString('yyyy')",
            "Write-Output 'x.Delete() and .$m()'",
            "Write-Output \"$($env:USERNAME.ToLower())\"",
            "Write-Output (1..3).Count 1.5",
        ] {
            let p = ps(script, &root);
            assert!(p.can_run(), "{script}: {:?}", p.problems);
        }
    }

    #[test]
    fn look_alike_quotes_dashes_and_spaces_are_refused() {
        let (_t, root) = folder();
        for script in [
            "Get-Content \u{2018}a.txt\u{2019}",
            "Remove-Item 'a.txt'\u{2019}; Remove-Item \u{2018}docs'",
            "Write-Output \u{201C}x\u{201D}",
            "Get-ChildItem \u{2013}Recurse",
            "Get-ChildItem\u{00A0}-Recurse",
            "Write-Output 'x\u{3000}y'",
        ] {
            let p = ps(script, &root);
            assert!(
                matches!(reasons(&p).first(), Some(Reason::LookAlike(_))),
                "{script}: {:?}",
                p.problems
            );
        }
        // In a comment, and in sh, they are only text.
        assert!(ps("# \u{2018}메모\u{2019}\nGet-ChildItem", &root).can_run());
        assert!(sh("echo \u{2018}x\u{2019}", &root).can_run());
    }

    #[test]
    fn splatting_and_dot_calls_are_refused() {
        let (_t, root) = folder();
        for script in [
            "$p = @{ Path = 'C:\\' }\nGet-ChildItem @p",
            "Remove-Item @args",
            ".('Remove-Item') 'a.txt'",
            ".'Remove-Item' 'a.txt'",
            ".\"Remove-Item\" 'a.txt'",
            "$c = 'Remove-Item'\n.$c 'a.txt'",
            ".{ Remove-Item 'a.txt' }",
            "$x = .('Remove-Item') 'a.txt'",
            "Get-ChildItem | .('Remove-Item')",
        ] {
            let p = ps(script, &root);
            assert!(
                reasons(&p).iter().any(|r| matches!(r, Reason::Dynamic(_))),
                "{script}: {:?}",
                p.problems
            );
        }
        // Not a call: a number, a relative path, an e-mail address in a word.
        assert!(ps("Write-Output .5", &root).can_run());
        assert!(ps("Write-Output a@b.c", &root).can_run());
    }

    #[test]
    fn provider_and_scoped_variables_are_refused() {
        let (_t, root) = folder();
        for (script, why) in [
            ("${C:\\x} = 'data'", "${C:\\x}"),
            ("Write-Output ${C:\\x}", "${C:\\x}"),
            ("$c:x = 'data'", "$c:x"),
            ("$alias:ls = 'Remove-Item'", "$alias:ls"),
            ("$function:f = { Remove-Item 'a.txt' }", "$function:f"),
            ("Write-Output ${env:Path}", "${env:Path}"),
        ] {
            assert!(
                reasons(&ps(script, &root)).contains(&Reason::Dynamic(why.into())),
                "{script}: {:?}",
                ps(script, &root).problems
            );
        }
        assert_eq!(
            reasons(&ps("$env:Path = 'x'", &root)),
            [Reason::Dynamic("$env:Path".into())]
        );
        assert!(ps("Write-Output $env:USERNAME $script:x", &root).can_run());
        // sh `${x:-y}` is only a default.
        assert!(sh("echo ${x:-y}", &root).can_run());
    }

    #[test]
    fn a_background_command_is_refused() {
        let (_t, root) = folder();
        for script in ["sleep 100 &", "touch x & ls", "ls&"] {
            assert!(
                reasons(&sh(script, &root)).contains(&Reason::Background),
                "{script}"
            );
        }
        for script in ["ls && pwd", "ls > l.txt 2>&1", "ls &> l.txt"] {
            assert!(sh(script, &root).can_run(), "{script}");
        }
    }

    #[test]
    fn a_loop_in_a_script_that_changes_files_is_refused() {
        let (_t, root) = folder();
        for script in [
            "while true; do touch x; done",
            "while true\ndo\n  mkdir out\ndone",
            "until false; do echo x > l.txt; done",
        ] {
            assert!(
                reasons(&sh(script, &root)).contains(&Reason::LoopChange),
                "{script}"
            );
        }
        for script in [
            "while ($true) { New-Item -ItemType File -Path 'x' }",
            "while ($true) {\n  New-Item -ItemType File -Path 'x'\n}",
            "do { Set-Content -LiteralPath 'x' -Value 1 } while ($true)",
            "1..3 | % { Set-Content -LiteralPath 'x' -Value 1 }",
            "1..3 | ForEach-Object { 'x' } | Out-File -LiteralPath 'l.txt'",
            "for ($i = 0; $i -lt 3; $i++) { 'x' }\nNew-Item -ItemType Directory -Path 'out'",
        ] {
            assert!(
                reasons(&ps(script, &root)).contains(&Reason::LoopChange),
                "{script}"
            );
        }
        // A loop that only reads is fine.
        assert!(sh("while read l; do echo \"$l\"; done < a.txt", &root).can_run());
        assert!(ps("Get-ChildItem | ForEach-Object { $_.Name }", &root).can_run());
    }

    #[test]
    fn redirections_are_writes() {
        let (_t, root) = folder();
        let p = sh("ls > list.txt 2>/dev/null\necho x >> log.txt 2>&1", &root);
        assert_eq!(p.problems, vec![]);
        assert_eq!(
            p.changes,
            vec![
                change(1, ChangeKind::Write, None, root.join("list.txt")),
                change(2, ChangeKind::Write, None, root.join("log.txt")),
            ]
        );
        let p = ps(
            "Get-ChildItem > 'list.txt'\nRemove-Item 'a.txt' 2>$null",
            &root,
        );
        assert_eq!(p.changes[0].to, root.join("list.txt"));
        let p = sh("echo x > ../x", &root);
        assert_eq!(reasons(&p), vec![Reason::ParentDir("../x".into())]);
    }

    #[test]
    fn a_delete_must_stand_alone_on_its_line() {
        let (_t, root) = folder();
        assert_eq!(
            reasons(&ps("Remove-Item 'a.txt'; Write-Output done", &root)),
            vec![Reason::DeleteNotAlone]
        );
        assert_eq!(
            reasons(&ps("if (Test-Path 'a.txt') { Remove-Item 'a.txt' }", &root)),
            vec![Reason::DeleteNotAlone]
        );
        assert_eq!(
            reasons(&sh("rm a.txt && echo ok", &root)),
            vec![Reason::DeleteNotAlone]
        );
        assert_eq!(
            reasons(&ps("Remove-Item `\n  -LiteralPath 'a.txt'", &root)),
            vec![Reason::DeleteNotAlone]
        );
        assert!(ps(
            "Remove-Item -LiteralPath 'a.txt' -Force -ErrorAction Stop",
            &root
        )
        .can_run());
    }

    #[test]
    fn deleting_what_the_script_writes_or_the_folder_itself_is_refused() {
        let (_t, root) = folder();
        assert_eq!(
            reasons(&ps("New-Item -ItemType Directory 'out'\nSet-Content 'out/x.txt' 1\nRemove-Item 'out' -Recurse", &root)),
            vec![Reason::DeleteThenChange("out".into())]
        );
        assert_eq!(
            reasons(&ps("Remove-Item -LiteralPath '.' -Recurse", &root)),
            vec![Reason::WorkingFolder]
        );
        let r = root.display().to_string();
        assert_eq!(
            reasons(&sh(&format!("rm -rf '{r}'"), &root)),
            vec![Reason::WorkingFolder]
        );
        assert_eq!(
            reasons(&sh(&format!("mv '{r}' docs"), &root)),
            vec![Reason::WorkingFolder]
        );
    }

    #[test]
    fn strings_over_lines_are_refused() {
        let (_t, root) = folder();
        assert_eq!(
            reasons(&ps("$t = @'\nrm x\n'@\nWrite-Output $t", &root)),
            vec![Reason::Unclosed]
        );
        assert_eq!(
            reasons(&sh("cat <<EOF\nx\nEOF", &root)).first(),
            Some(&Reason::Unclosed)
        );
        assert_eq!(
            reasons(&ps("Write-Output 'abc", &root)),
            vec![Reason::Unclosed]
        );
    }

    #[test]
    fn the_rule_templates_of_the_local_agent_read_as_planned() {
        let (_t, root) = folder();
        let cwd = root.display().to_string();
        let p = ps(
            &format!(
                "$csvPath = Join-Path '{cwd}' 'file_inventory.csv'\n\
                 Get-ChildItem -LiteralPath '{cwd}' -Recurse -File | Select-Object FullName, Length, LastWriteTime | Export-Csv -LiteralPath $csvPath -NoTypeInformation -Encoding UTF8\n\
                 Write-Host \"saved: $csvPath\""
            ),
            &root,
        );
        assert_eq!(p.problems, vec![]);
        assert_eq!(
            p.changes,
            vec![change(
                2,
                ChangeKind::Write,
                None,
                root.join("file_inventory.csv")
            )]
        );
        let p = ps(
            &format!("Compress-Archive -Path '{cwd}\\a.txt', 'docs' -DestinationPath 'archive_20261031' -Force"),
            &root,
        );
        assert_eq!(p.problems, vec![]);
        assert_eq!(
            p.changes,
            vec![change(
                1,
                ChangeKind::Write,
                None,
                root.join("archive_20261031.zip")
            )]
        );
    }

    #[test]
    fn changes_read_in_plain_korean() {
        let root = Path::new("/w");
        let c = |kind, from: Option<&str>, to: &str| Change {
            line: 1,
            kind,
            from: from.map(|f| root.join(f)),
            to: root.join(to),
        };
        assert_eq!(
            c(ChangeKind::CreateDir, None, "out").describe(root, true),
            "새 폴더 'out'을(를) 만듭니다."
        );
        assert_eq!(
            c(ChangeKind::Move, Some("a.txt"), "b.txt").describe(root, true),
            "'a.txt'의 이름을 'b.txt'(으)로 바꿉니다."
        );
        assert_eq!(
            c(ChangeKind::Move, Some("a.txt"), "docs/a.txt").describe(root, true),
            "'a.txt'을(를) 'docs/a.txt'(으)로 옮깁니다."
        );
        assert_eq!(
            c(ChangeKind::Copy, Some("a.txt"), "docs/a.txt").describe(root, true),
            "'a.txt'을(를) 'docs/a.txt'(으)로 복사합니다."
        );
        assert_eq!(
            c(ChangeKind::Delete, None, "a.txt").describe(root, true),
            "'a.txt'을(를) 앱 휴지통으로 옮깁니다 (되돌릴 수 있음)."
        );
        assert!(c(ChangeKind::Write, None, "n.txt")
            .describe(root, true)
            .contains("앱 휴지통에 보관"));
        let p = Problem {
            line: 3,
            reason: Reason::Outside("/etc/x".into()),
        };
        assert_eq!(p.message(true), "3번째 줄: 작업 폴더 밖입니다: /etc/x");
    }
}
