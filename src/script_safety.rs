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

use crate::config::Language;

#[cfg(test)]
thread_local! {
    static DESTINATION_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many times a plan recorded whether a destination was already there.
#[cfg(test)]
pub(crate) fn destination_checks() -> usize {
    DESTINATION_CHECKS.with(|n| n.get())
}

/// Starts the count [`destination_checks`] returns at zero.
#[cfg(test)]
pub(crate) fn reset_destination_checks() {
    DESTINATION_CHECKS.with(|n| n.set(0));
}

/// One sentence in Korean, English, Japanese, Simplified Chinese, Spanish, German.
/// Each arm is a real format string, so `{name}` and `{:04X}` stay as written.
macro_rules! say {
    ($lang:expr, [$ko:literal, $en:literal, $ja:literal, $zh:literal, $es:literal, $de:literal $(,)?] $(, $arg:expr)* $(,)?) => {
        match $lang {
            Language::Korean => format!($ko $(, $arg)*),
            Language::English => format!($en $(, $arg)*),
            Language::Japanese => format!($ja $(, $arg)*),
            Language::ChineseSimplified => format!($zh $(, $arg)*),
            Language::Spanish => format!($es $(, $arg)*),
            Language::German => format!($de $(, $arg)*),
        }
    };
}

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
    /// The destination already existed when the plan was made. Display only:
    /// running the plan checks the disk again and does not read this flag.
    pub replaces: bool,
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
    /// A command written as a path (`/bin/ls`, `./x`) or quoted or escaped (`\ls`,
    /// `"ls"`): the reader could take it for another command than the one that runs.
    CommandPath(String),
}

impl Reason {
    pub fn message(&self, lang: Language) -> String {
        match self {
            Self::Network(x) => say!(
                lang,
                [
                    "네트워크를 쓰는 명령입니다: {x}",
                    "Uses the network: {x}",
                    "ネットワークを使うコマンドです: {x}",
                    "这是使用网络的命令: {x}",
                    "Usa la red: {x}",
                    "Verwendet das Netzwerk: {x}",
                ]
            ),
            Self::Dynamic(x) => say!(
                lang,
                [
                    "무엇을 바꿀지 미리 알 수 없는 명령입니다: {x}",
                    "What this changes cannot be known before it runs: {x}",
                    "何を変えるか実行前には分からないコマンドです: {x}",
                    "这条命令在运行前无法知道会改什么: {x}",
                    "No se puede saber qué cambia esto antes de que se ejecute: {x}",
                    "Was dies ändert, lässt sich vor dem Ausführen nicht wissen: {x}",
                ]
            ),
            Self::UnknownCommand(x) => say!(
                lang,
                [
                    "이 앱이 모르는 명령이라 무엇을 바꿀지 알 수 없습니다: {x}",
                    "A command this app does not know, so its changes are unknown: {x}",
                    "このアプリが知らないコマンドなので、何を変えるか分かりません: {x}",
                    "本应用不认识这条命令，因此不知道会改什么: {x}",
                    "Un comando que esta aplicación no conoce, así que sus cambios son desconocidos: {x}",
                    "Ein Befehl, den diese App nicht kennt, daher sind seine Änderungen unbekannt: {x}",
                ]
            ),
            Self::UnknownPath(x) => say!(
                lang,
                [
                    "어느 파일인지 미리 알 수 없습니다: {x} (경로를 따옴표 안에 직접 적어 주세요)",
                    "Which file this is cannot be known beforehand: {x} (write the path in quotes)",
                    "どのファイルか事前に分かりません: {x}（パスを引用符の中に直接書いてください）",
                    "事先无法知道是哪个文件: {x}（请把路径直接写在引号里）",
                    "No se puede saber de antemano qué archivo es: {x} (escriba la ruta entre comillas)",
                    "Welche Datei das ist, lässt sich vorher nicht wissen: {x} (schreiben Sie den Pfad in Anführungszeichen)",
                ]
            ),
            Self::Wildcard(x) => say!(
                lang,
                [
                    "와일드카드(*, ?)로 고르는 파일은 미리 알 수 없습니다: {x}",
                    "Files picked by a wildcard (*, ?) cannot be known beforehand: {x}",
                    "ワイルドカード（*、?）で選ぶファイルは事前に分かりません: {x}",
                    "用通配符（*、?）选出的文件无法事先知道: {x}",
                    "Los archivos elegidos con un comodín (*, ?) no se pueden conocer de antemano: {x}",
                    "Dateien, die ein Platzhalter (*, ?) auswählt, lassen sich vorher nicht kennen: {x}",
                ]
            ),
            Self::ParentDir(x) => say!(
                lang,
                [
                    "'..'로 위 폴더를 가리킵니다: {x}",
                    "Points up with '..': {x}",
                    "'..' で上のフォルダーを指しています: {x}",
                    "用 '..' 指向上级文件夹: {x}",
                    "Apunta hacia arriba con '..': {x}",
                    "Zeigt mit '..' nach oben: {x}",
                ]
            ),
            Self::Outside(x) => say!(
                lang,
                [
                    "작업 폴더 밖입니다: {x}",
                    "Outside the working folder: {x}",
                    "作業フォルダーの外です: {x}",
                    "在工作文件夹之外: {x}",
                    "Fuera de la carpeta de trabajo: {x}",
                    "Außerhalb des Arbeitsordners: {x}",
                ]
            ),
            Self::Escape(x) => say!(
                lang,
                [
                    "링크(심볼릭 링크·정션)를 따라가면 작업 폴더 밖입니다: {x}",
                    "Leads outside the working folder through a symlink or junction: {x}",
                    "リンク（シンボリックリンク・ジャンクション）をたどると作業フォルダーの外です: {x}",
                    "顺着链接（符号链接或联接）会到工作文件夹之外: {x}",
                    "Sale de la carpeta de trabajo a través de un enlace simbólico o una unión: {x}",
                    "Führt über einen symbolischen Link oder eine Junction aus dem Arbeitsordner hinaus: {x}",
                ]
            ),
            Self::Special(x) => say!(
                lang,
                [
                    "네트워크·장치·홈(~) 경로는 쓸 수 없습니다: {x}",
                    "Network, device and home (~) paths are not allowed: {x}",
                    "ネットワーク・デバイス・ホーム（~）のパスは使えません: {x}",
                    "不能使用网络、设备或主目录（~）路径: {x}",
                    "No se permiten rutas de red, de dispositivo ni de inicio (~): {x}",
                    "Netzwerk-, Geräte- und Home-Pfade (~) sind nicht erlaubt: {x}",
                ]
            ),
            Self::WorkingFolder => lang
                .pick([
                    "작업 폴더 자체는 지우거나 옮길 수 없습니다",
                    "The working folder itself cannot be deleted or moved",
                    "作業フォルダー自体は削除も移動もできません",
                    "不能删除或移动工作文件夹本身",
                    "La carpeta de trabajo en sí no se puede eliminar ni mover",
                    "Der Arbeitsordner selbst kann nicht gelöscht oder verschoben werden",
                ])
                .to_string(),
            Self::Link => lang
                .pick([
                    "링크(바로가기)를 만드는 명령은 쓸 수 없습니다",
                    "Commands that make links are not allowed",
                    "リンク（ショートカット）を作るコマンドは使えません",
                    "不能使用创建链接（快捷方式）的命令",
                    "No se permiten los comandos que crean enlaces",
                    "Befehle, die Links erzeugen, sind nicht erlaubt",
                ])
                .to_string(),
            // Korean names the command first; English names the option first.
            Self::Option(cmd, opt) => say!(
                lang,
                [
                    "{cmd}의 '{opt}'은(는) 미리 볼 수 없습니다",
                    "'{opt}' of {cmd} cannot be previewed",
                    "{cmd} の '{opt}' は事前に見られません",
                    "{cmd} 的 '{opt}' 无法预先查看",
                    "'{opt}' de {cmd} no se puede previsualizar",
                    "'{opt}' von {cmd} kann nicht vorher angezeigt werden",
                ]
            ),
            Self::Unclosed => lang
                .pick([
                    "여러 줄에 걸친 문자열이나 괄호는 미리 볼 수 없습니다",
                    "Strings or brackets that go over lines cannot be previewed",
                    "複数行にまたがる文字列や括弧は事前に見られません",
                    "跨行的字符串或括号无法预先查看",
                    "Las cadenas o los paréntesis que ocupan varias líneas no se pueden previsualizar",
                    "Zeichenfolgen oder Klammern über mehrere Zeilen können nicht vorher angezeigt werden",
                ])
                .to_string(),
            Self::DeleteNotAlone => lang
                .pick([
                    "삭제 명령은 한 줄에 하나만, 다른 명령 없이 써 주세요",
                    "Write each delete on a line of its own, with nothing else",
                    "削除コマンドは一行に一つだけ、ほかのコマンドなしで書いてください",
                    "删除命令请每行只写一条，不要带其他命令",
                    "Escriba cada eliminación en una línea propia, sin nada más",
                    "Schreiben Sie jedes Löschen in eine eigene Zeile, ohne etwas anderes",
                ])
                .to_string(),
            Self::DeleteThenChange(x) => say!(
                lang,
                [
                    "지울 경로에 다른 명령도 씁니다: {x}",
                    "Another command also writes where this deletes: {x}",
                    "削除するパスに別のコマンドも書き込みます: {x}",
                    "另一条命令也会写入这个要删除的路径: {x}",
                    "Otro comando también escribe donde esto elimina: {x}",
                    "Ein anderer Befehl schreibt ebenfalls dorthin, wo dies löscht: {x}",
                ]
            ),
            Self::Background => lang
                .pick([
                    "명령을 백그라운드로 실행하는 '&'는 쓸 수 없습니다",
                    "'&' (running a command in the background) is not allowed",
                    "コマンドをバックグラウンドで実行する '&' は使えません",
                    "不能使用在后台运行命令的 '&'",
                    "No se permite '&' (ejecutar un comando en segundo plano)",
                    "'&' (einen Befehl im Hintergrund ausführen) ist nicht erlaubt",
                ])
                .to_string(),
            Self::LoopChange => lang
                .pick([
                    "파일을 바꾸는 스크립트에는 반복문을 쓸 수 없습니다. 파일마다 한 줄씩 써 주세요",
                    "A script that changes files cannot use loops; write one line per file",
                    "ファイルを変えるスクリプトに繰り返しは使えません。ファイルごとに一行ずつ書いてください",
                    "会改动文件的脚本不能使用循环。请每个文件写一行",
                    "Un script que cambia archivos no puede usar bucles; escriba una línea por archivo",
                    "Ein Skript, das Dateien ändert, darf keine Schleifen verwenden; schreiben Sie eine Zeile je Datei",
                ])
                .to_string(),
            Self::LookAlike(c) => say!(
                lang,
                [
                    "PowerShell이 따옴표·대시·공백으로 읽는 문자 U+{:04X}('{c}')는 쓸 수 없습니다. ' \" - 와 일반 공백을 써 주세요",
                    "U+{:04X} ('{c}') is read by PowerShell as a quote, dash or space; use ' \" - and plain spaces",
                    "PowerShell が引用符・ダッシュ・空白として読む文字 U+{:04X}（'{c}'）は使えません。' \" - と普通の空白を使ってください",
                    "PowerShell 会把字符 U+{:04X}（'{c}'）读成引号、破折号或空格，不能使用。请使用 ' \" - 和普通空格",
                    "U+{:04X} ('{c}') lo lee PowerShell como comilla, raya o espacio; use ' \" - y espacios normales",
                    "U+{:04X} ('{c}') liest PowerShell als Anführungszeichen, Gedankenstrich oder Leerzeichen; verwenden Sie ' \" - und normale Leerzeichen",
                ],
                *c as u32,
            ),
            Self::CommandPath(x) => say!(
                lang,
                [
                    "경로나 따옴표·이스케이프로 적은 명령은 실행하지 않습니다: {x}. 명령 이름만 적어 주세요 (예: /bin/ls나 \\ls가 아니라 ls)",
                    "A command written as a path, or with quotes or escapes, is not run: {x}. Write the bare command name instead (for example `ls`, not `/bin/ls` or `\\ls`)",
                    "パスや引用符・エスケープで書いたコマンドは実行しません: {x}。コマンド名だけ書いてください（例: /bin/ls や \\ls ではなく ls）",
                    "不会执行写成路径或带引号、转义的命令: {x}。请只写命令名（例如写 ls，而不是 /bin/ls 或 \\ls）",
                    "No se ejecuta un comando escrito como ruta, o con comillas o escapes: {x}. Escriba solo el nombre del comando (por ejemplo `ls`, no `/bin/ls` ni `\\ls`)",
                    "Ein Befehl, der als Pfad oder mit Anführungszeichen oder Escapes geschrieben ist, wird nicht ausgeführt: {x}. Schreiben Sie nur den Befehlsnamen (zum Beispiel `ls`, nicht `/bin/ls` oder `\\ls`)",
                ]
            ),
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
    pub fn message(&self, lang: Language) -> String {
        say!(
            lang,
            [
                "{}번째 줄: {}",
                "Line {}: {}",
                "{} 行目: {}",
                "第 {} 行: {}",
                "Línea {}: {}",
                "Zeile {}: {}",
            ],
            self.line,
            self.reason.message(lang),
        )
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
    /// Lucide icon for a plan-card row.
    pub fn plan_icon(&self) -> &'static str {
        match self.kind {
            ChangeKind::CreateDir => "folder-plus",
            ChangeKind::Write => "file-text",
            ChangeKind::Copy => "copy",
            ChangeKind::Move if self.from.as_deref().and_then(Path::parent) == self.to.parent() => {
                "pencil"
            }
            ChangeKind::Move => "folder-input",
            ChangeKind::Delete => "trash-2",
        }
    }

    /// The source name shown on a plan-card row.
    pub fn plan_source(&self, root: &Path) -> String {
        match self.kind {
            ChangeKind::CreateDir | ChangeKind::Write | ChangeKind::Delete => shown(&self.to, root),
            ChangeKind::Copy | ChangeKind::Move => self
                .from
                .as_deref()
                .map(|p| shown(p, root))
                .unwrap_or_else(|| shown(&self.to, root)),
        }
    }

    /// `"동작 → 대상"` for a plan-card row.
    pub fn plan_action_target(&self, root: &Path, lang: Language) -> String {
        let to = shown(&self.to, root);
        let name = self
            .to
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| to.clone());
        let renamed = self.from.as_deref().and_then(Path::parent) == self.to.parent();
        let replaces = self.replaces;
        let (action, target) = match self.kind {
            ChangeKind::CreateDir => (
                lang.pick(["만들기", "Create", "作成", "创建", "Crear", "Erstellen"]),
                to,
            ),
            ChangeKind::Write => (
                if replaces {
                    lang.pick([
                        "덮어쓰기",
                        "Overwrite",
                        "上書き",
                        "覆盖",
                        "Sobrescribir",
                        "Überschreiben",
                    ])
                } else {
                    lang.pick(["쓰기", "Write", "書き込み", "写入", "Escribir", "Schreiben"])
                },
                to,
            ),
            ChangeKind::Copy => (
                if replaces {
                    lang.pick([
                        "복사 · 덮어쓰기",
                        "Copy · overwrite",
                        "コピー · 上書き",
                        "复制 · 覆盖",
                        "Copiar · sobrescribir",
                        "Kopieren · überschreiben",
                    ])
                } else {
                    lang.pick(["복사", "Copy", "コピー", "复制", "Copiar", "Kopieren"])
                },
                to,
            ),
            ChangeKind::Move if renamed => (
                if replaces {
                    lang.pick([
                        "이름 바꾸기 · 덮어쓰기",
                        "Rename · overwrite",
                        "名前変更 · 上書き",
                        "重命名 · 覆盖",
                        "Renombrar · sobrescribir",
                        "Umbenennen · überschreiben",
                    ])
                } else {
                    lang.pick([
                        "이름 바꾸기",
                        "Rename",
                        "名前変更",
                        "重命名",
                        "Renombrar",
                        "Umbenennen",
                    ])
                },
                name,
            ),
            ChangeKind::Move => (
                if replaces {
                    lang.pick([
                        "이동 · 덮어쓰기",
                        "Move · overwrite",
                        "移動 · 上書き",
                        "移动 · 覆盖",
                        "Mover · sobrescribir",
                        "Verschieben · überschreiben",
                    ])
                } else {
                    lang.pick(["이동", "Move", "移動", "移动", "Mover", "Verschieben"])
                },
                to,
            ),
            ChangeKind::Delete => (
                lang.pick([
                    "휴지통",
                    "Trash",
                    "ゴミ箱",
                    "回收站",
                    "Papelera",
                    "Papierkorb",
                ]),
                to,
            ),
        };
        format!("{action} → {target}")
    }

    /// Accessible name of a plan-card row: source, then action and target.
    pub fn plan_row_label(&self, root: &Path, lang: Language) -> String {
        format!(
            "{}  {}",
            self.plan_source(root),
            self.plan_action_target(root, lang)
        )
    }

    /// Records whether the destination is already there. Call this when the
    /// plan is made. Drawing the row reads [`Self::replaces`] and does not
    /// touch the disk.
    pub fn note_destination(&mut self) {
        #[cfg(test)]
        DESTINATION_CHECKS.with(|n| n.set(n.get() + 1));
        self.replaces = matches!(
            self.kind,
            ChangeKind::Write | ChangeKind::Copy | ChangeKind::Move
        ) && self.from.as_ref() != Some(&self.to)
            && self.to.exists();
    }

    /// The change in plain words, paths shown relative to `root`.
    pub fn describe(&self, root: &Path, lang: Language) -> String {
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
        match self.kind {
            ChangeKind::CreateDir => say!(
                lang,
                [
                    "새 폴더 '{to}'을(를) 만듭니다.",
                    "Creates the folder '{to}'.",
                    "新しいフォルダー '{to}' を作ります。",
                    "创建文件夹 '{to}'。",
                    "Crea la carpeta '{to}'.",
                    "Erstellt den Ordner '{to}'.",
                ]
            ),
            ChangeKind::Write => say!(
                lang,
                [
                    "'{to}' 파일을 만들거나 덮어씁니다. 원래 있던 파일은 먼저 앱 휴지통에 보관합니다.",
                    "Creates or overwrites the file '{to}'. A file already there is kept in the app trash first.",
                    "ファイル '{to}' を作るか上書きします。もともとあったファイルは先にアプリのゴミ箱へ保管します。",
                    "创建或覆盖文件 '{to}'。原有文件会先放进应用回收站。",
                    "Crea o sobrescribe el archivo '{to}'. Un archivo que ya esté ahí se guarda primero en la papelera de la aplicación.",
                    "Erstellt oder überschreibt die Datei '{to}'. Eine bereits vorhandene Datei wird zuerst im App-Papierkorb aufbewahrt.",
                ]
            ),
            ChangeKind::Copy => {
                let mut text = say!(
                    lang,
                    [
                        "'{from}'을(를) '{to}'(으)로 복사합니다.",
                        "Copies '{from}' to '{to}'.",
                        "'{from}' を '{to}' へコピーします。",
                        "把 '{from}' 复制到 '{to}'。",
                        "Copia '{from}' en '{to}'.",
                        "Kopiert '{from}' nach '{to}'.",
                    ]
                );
                if self.replaces {
                    text.push(' ');
                    text.push_str(lang.pick([
                        "대상에 있던 파일은 먼저 보관하고, 실행 취소로 되돌릴 수 있습니다.",
                        "A file already at the destination is kept first, and undo can put it back.",
                        "移動先にもともとあったファイルは先に保管し、元に戻せます。",
                        "目标处原有的文件会先保存，并且可以撤销。",
                        "Un archivo que ya esté en el destino se guarda primero y se puede deshacer.",
                        "Eine Datei, die schon am Ziel liegt, wird zuerst aufbewahrt und kann rückgängig gemacht werden.",
                    ]));
                }
                text
            }
            ChangeKind::Move if renamed => {
                let mut text = say!(
                    lang,
                    [
                        "'{from}'의 이름을 '{name}'(으)로 바꿉니다.",
                        "Renames '{from}' to '{name}'.",
                        "'{from}' の名前を '{name}' に変えます。",
                        "把 '{from}' 重命名为 '{name}'。",
                        "Cambia el nombre de '{from}' a '{name}'.",
                        "Benennt '{from}' in '{name}' um.",
                    ]
                );
                if self.replaces {
                    text.push(' ');
                    text.push_str(lang.pick([
                        "대상에 있던 파일은 먼저 보관하고, 실행 취소로 되돌릴 수 있습니다.",
                        "A file already at the destination is kept first, and undo can put it back.",
                        "移動先にもともとあったファイルは先に保管し、元に戻せます。",
                        "目标处原有的文件会先保存，并且可以撤销。",
                        "Un archivo que ya esté en el destino se guarda primero y se puede deshacer.",
                        "Eine Datei, die schon am Ziel liegt, wird zuerst aufbewahrt und kann rückgängig gemacht werden.",
                    ]));
                }
                text
            }
            ChangeKind::Move => {
                let mut text = say!(
                    lang,
                    [
                        "'{from}'을(를) '{to}'(으)로 옮깁니다.",
                        "Moves '{from}' to '{to}'.",
                        "'{from}' を '{to}' へ移します。",
                        "把 '{from}' 移动到 '{to}'。",
                        "Mueve '{from}' a '{to}'.",
                        "Verschiebt '{from}' nach '{to}'.",
                    ]
                );
                if self.replaces {
                    text.push(' ');
                    text.push_str(lang.pick([
                        "대상에 있던 파일은 먼저 보관하고, 실행 취소로 되돌릴 수 있습니다.",
                        "A file already at the destination is kept first, and undo can put it back.",
                        "移動先にもともとあったファイルは先に保管し、元に戻せます。",
                        "目标处原有的文件会先保存，并且可以撤销。",
                        "Un archivo que ya esté en el destino se guarda primero y se puede deshacer.",
                        "Eine Datei, die schon am Ziel liegt, wird zuerst aufbewahrt und kann rückgängig gemacht werden.",
                    ]));
                }
                text
            }
            ChangeKind::Delete => say!(
                lang,
                [
                    "'{to}'을(를) 앱 휴지통으로 옮깁니다 (되돌릴 수 있음).",
                    "Moves '{to}' to the app trash (can be undone).",
                    "'{to}' をアプリのゴミ箱へ移します（元に戻せます）。",
                    "把 '{to}' 移到应用回收站（可以撤销）。",
                    "Mueve '{to}' a la papelera de la aplicación (se puede deshacer).",
                    "Verschiebt '{to}' in den App-Papierkorb (kann rückgängig gemacht werden).",
                ]
            ),
        }
    }
}

pub(crate) fn shown(p: &Path, root: &Path) -> String {
    let path = dunce::simplified(p);
    let base = dunce::simplified(root);
    match path.strip_prefix(base) {
        Ok(rel) if rel.as_os_str().is_empty() => ".".to_string(),
        Ok(rel) => rel
            .components()
            .map(|part| part.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/"),
        Err(_) => {
            let text = path.display().to_string();
            #[cfg(windows)]
            {
                text.replace('\\', "/")
            }
            #[cfg(not(windows))]
            {
                text
            }
        }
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
            // Hyphens and dashes, minus, small and fullwidth hyphen-minus.
            | '\u{2010}'..='\u{2015}'
            | '\u{2212}'
            | '\u{FE58}'
            | '\u{FE63}'
            | '\u{FF0D}'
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
    /// sh: a statement that is a `{ …; }` group or a `( … )` subshell, with its
    /// inner code (read where it stands, not with the line's other nested code).
    Block { inner: String, subshell: bool },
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
            Word::Block { inner, subshell } if *subshell => format!("({inner})"),
            Word::Block { inner, .. } => format!("{{{inner}}}"),
        }
    }
}

/// A line cut into statements, plus the code inside brackets and strings.
#[derive(Default)]
struct Lexed {
    statements: Vec<Vec<Word>>,
    /// For each statement: it takes the output of the one before (`a | b`).
    piped: Vec<bool>,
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
    /// The statement being read follows a `|`.
    piped: bool,
}

fn lex(text: &str, shell: Shell) -> Lexed {
    let chars: Vec<char> = text.chars().collect();
    let mut lx = Lexer {
        c: &chars,
        i: 0,
        shell,
        out: Lexed::default(),
        stmt: Vec::new(),
        piped: false,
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
            self.out.piped.push(self.piped);
        }
        self.piped = false;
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
                    let or = self.peek(1) == Some('|');
                    self.piped = !or;
                    self.i += if or { 2 } else { 1 };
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
                        // `{ ls; }`: a group needs the space and the `;` (else `{a,b}`
                        // is a word).
                        let group =
                            inner.starts_with([' ', '\t']) && inner.trim_end().ends_with(';');
                        if !self.shell.ps() && self.stmt.is_empty() && group {
                            self.stmt.push(Word::Block {
                                inner,
                                subshell: false,
                            });
                            self.i = end + 1;
                            continue;
                        }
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
                        if !self.shell.ps() && self.stmt.is_empty() {
                            self.stmt.push(Word::Block {
                                inner,
                                subshell: true,
                            });
                            self.i = end + 1;
                            continue;
                        }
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
                    // An escape quotes what follows: `\export` is not read as a name.
                    quoted = true;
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
                if !self.shell.ps() && name.contains('=') {
                    // sh `${CDPATH:=..}` and `${X=..}` set the variable as they expand.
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

/// Keywords of the languages; they change nothing on their own.
const PS_KEYWORDS: &[&str] = &[
    "if", "elseif", "else", "foreach", "for", "while", "do", "until", "switch", "try", "catch",
    "finally", "return", "break", "continue", "exit", "throw", "param", "begin", "process", "end",
    "function", "in",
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
    "remove-variable",
    "rv",
    "clear-variable",
    "clv",
    // `Set-Item env:PATH …`, `Set-Item "variable:$n" …`, `Set-Item function:ls …`.
    "set-item",
    "si",
    "clear-item",
    "cli",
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

/// The target of a PowerShell `=` when it is more than a variable: a member, an
/// item of `(…)`, a scoped name (`$env:x`). `[int]$n`, `$a[0]`, `$a, $b` and
/// `$n +=` are variables.
fn odd_assignment_target(words: &[Word]) -> Option<String> {
    let eq = words
        .iter()
        .position(|w| matches!(w, Word::Op(op) if op == "="))?;
    let target = &words[..eq];
    let plain = |w: &Word| match w {
        Word::Var(_) => true,
        Word::Op(op) => op == ",",
        Word::Expr(t) => {
            let mut v = t.as_str();
            while v.starts_with('[') {
                match v.find(']') {
                    Some(end) => v = &v[end + 1..],
                    None => return false,
                }
            }
            v.starts_with('$') && !v.contains(['.', ':', '(', '{'])
        }
        _ => false,
    };
    let (last, rest) = target.split_last()?;
    let compound = matches!(last, Word::Lit { text, quoted: false }
        if ["+", "-", "*", "/", "%", "??"].contains(&text.as_str()));
    let vars = if compound { rest } else { target };
    if !vars.is_empty() && vars.iter().all(plain) {
        return None;
    }
    Some(target.iter().map(Word::text).collect::<Vec<_>>().join(" "))
}

/// A PowerShell `++` or `--` whose operand is more than a variable:
/// `$f.Attributes++`, `++$f.Attributes`, `(…).Attributes--`. Like `=`, it sets a
/// property of the item. `$i++` and `--$i` are variables.
/// `for(…)`, `while(…)`: a loop keyword with its parentheses, no space between.
fn loop_head(t: &str) -> bool {
    t.split_once('(')
        .is_some_and(|(k, rest)| LOOPS.contains(&k.to_lowercase().as_str()) && rest.ends_with(')'))
}

fn odd_step(words: &[Word]) -> Option<String> {
    let plain = |t: &str| {
        let t = t
            .strip_prefix("++")
            .or_else(|| t.strip_prefix("--"))
            .unwrap_or(t);
        let t = t
            .strip_suffix("++")
            .or_else(|| t.strip_suffix("--"))
            .unwrap_or(t);
        t.strip_prefix('$')
            .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || c == '_'))
    };
    words.iter().enumerate().find_map(|(i, w)| {
        let dashes = "--".to_string();
        let t = match w {
            Word::Lit {
                text,
                quoted: false,
            }
            | Word::Expr(text) => text,
            // `-- $f.Attributes` is read as an option named `-`.
            Word::Param(p) if p == "-" => &dashes,
            _ => return None,
        };
        if !contains_unquoted(t, "++") && !contains_unquoted(t, "--") {
            return None;
        }
        if i == 0 && loop_head(t) {
            // `for($i=0;$i -lt 3;$i++)`: the keyword and its parentheses are one word;
            // the code inside is read on its own (`nested`).
            return None;
        }
        if t == "++" || t == "--" {
            // `$i ++`, `-- $i`.
            let var = |j: Option<usize>| matches!(j.and_then(|j| words.get(j)), Some(Word::Var(_)));
            if var(i.checked_sub(1)) || var(Some(i + 1)) {
                return None;
            }
        } else if plain(t) {
            return None;
        }
        Some(t.clone())
    })
}

/// Types a value may not be cast to: they make a type, and so a static call, from
/// a string (`[type]'System.IO.File'`).
const TYPE_MAKERS: &[&str] = &["type", "runtimetype", "activator", "appdomain", "delegate"];

/// The first `::` outside single-quoted strings that does not follow a type in
/// [`SAFE_TYPES`] written as `[name]`, or the first cast to a type in
/// [`TYPE_MAKERS`] or `System.Reflection` (`lower` is lower case). `([IO.File])::`,
/// `$t::` and `.GetType('…')::` all call a type the reader cannot name.
fn odd_type_use(lower: &str) -> Option<String> {
    let c: Vec<char> = lower.chars().collect();
    let mut quote = false;
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        if quote {
            quote = ch != '\'';
            i += 1;
            continue;
        }
        if ch == '\'' {
            quote = true;
        } else if ch == '[' {
            // A type literal `[name]` (or an index, which names no such type).
            let end = c[i..].iter().position(|&x| x == ']').map(|e| i + e);
            if let Some(end) = end {
                let name: String = c[i + 1..end].iter().collect();
                let ty = name.trim().trim_start_matches("system.");
                if TYPE_MAKERS.contains(&ty.trim_end_matches("[]")) || ty.starts_with("reflection.")
                {
                    return Some(format!("[{name}]"));
                }
            }
        } else if ch == ':' && c.get(i + 1) == Some(&':') {
            let ty = (i > 0 && c[i - 1] == ']')
                .then(|| {
                    let open = c[..i - 1].iter().rposition(|&x| x == '[')?;
                    let type_literal = open == 0
                        || !(c[open - 1].is_alphanumeric() || "_$)]}\'\"".contains(c[open - 1]));
                    type_literal.then(|| c[open + 1..i - 1].iter().collect::<String>())
                })
                .flatten();
            match ty {
                Some(ty) if SAFE_TYPES.contains(&ty.trim_start_matches("system.")) => {}
                Some(ty) => return Some(format!("[{ty}]::")),
                None => return Some("::".into()),
            }
            i += 2;
            continue;
        }
        i += 1;
    }
    None
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Arg {
    /// A script block `{ … }` and nothing else.
    Block,
    /// Every positional word from here on.
    Values,
    /// `Select-Object -ExpandProperty`: passes on a property, not the item.
    Expand,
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

/// Options every command takes that only steer errors and output.
const READ_COMMON: &[(&str, Arg)] = &[
    ("erroraction", Arg::Value),
    ("ea", Arg::Value),
    ("warningaction", Arg::Value),
    ("wa", Arg::Value),
    ("informationaction", Arg::Value),
    ("infa", Arg::Value),
    ("errorvariable", Arg::Value),
    ("ev", Arg::Value),
    ("warningvariable", Arg::Value),
    ("wv", Arg::Value),
    ("outvariable", Arg::Value),
    ("ov", Arg::Value),
    ("pipelinevariable", Arg::Value),
    ("pv", Arg::Value),
    ("outbuffer", Arg::Value),
    ("ob", Arg::Value),
    ("verbose", Arg::Switch),
    ("debug", Arg::Switch),
];

/// What a read-only command passes down a pipeline.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Out {
    /// The items at its checked paths.
    Items,
    /// What it was given, some of it or in another order.
    Same,
    Other,
}

/// A PowerShell command that only reads or prints: its options and positions.
/// `Path`/`LiteralPath` words are read paths and must be inside the folder.
struct ReadSpec {
    names: &'static [&'static str],
    params: &'static [(&'static str, Arg)],
    positional: &'static [Arg],
    /// With no path written, reads the paths it is piped.
    feed: bool,
    out: Out,
}

const PATHS: [(&str, Arg); 4] = [
    ("path", Arg::Path),
    ("literalpath", Arg::LiteralPath),
    ("lp", Arg::LiteralPath),
    ("pspath", Arg::LiteralPath),
];

macro_rules! read_spec {
    ([$($name:literal),*], [$(($p:literal, $a:ident)),* $(,)?], [$($pos:ident),*], $feed:expr, $out:ident) => {
        ReadSpec {
            names: &[$($name),*],
            params: &[$(($p, Arg::$a)),*],
            positional: &[$(Arg::$pos),*],
            feed: $feed,
            out: Out::$out,
        }
    };
}

const WHERE_OPS: &[(&str, Arg)] = &[
    ("filterscript", Arg::Value),
    ("property", Arg::Value),
    ("value", Arg::Value),
    ("eq", Arg::Switch),
    ("ne", Arg::Switch),
    ("gt", Arg::Switch),
    ("ge", Arg::Switch),
    ("lt", Arg::Switch),
    ("le", Arg::Switch),
    ("like", Arg::Switch),
    ("notlike", Arg::Switch),
    ("match", Arg::Switch),
    ("notmatch", Arg::Switch),
    ("contains", Arg::Switch),
    ("notcontains", Arg::Switch),
    ("in", Arg::Switch),
    ("notin", Arg::Switch),
    ("is", Arg::Switch),
    ("isnot", Arg::Switch),
    ("ceq", Arg::Switch),
    ("cne", Arg::Switch),
    ("clike", Arg::Switch),
    ("cnotlike", Arg::Switch),
    ("cmatch", Arg::Switch),
    ("cnotmatch", Arg::Switch),
    ("not", Arg::Switch),
];

const PS_READS: &[ReadSpec] = &[
    read_spec!(
        ["get-childitem", "gci", "ls", "dir"],
        [
            ("filter", Value),
            ("include", Value),
            ("exclude", Value),
            ("recurse", Switch),
            ("depth", Value),
            ("file", Switch),
            ("directory", Switch),
            ("hidden", Switch),
            ("system", Switch),
            ("readonly", Switch),
            ("force", Switch),
            ("name", Switch),
            ("attributes", Value)
        ],
        [Path, Value],
        true,
        Items
    ),
    read_spec!(
        ["get-item", "gi"],
        [
            ("filter", Value),
            ("include", Value),
            ("exclude", Value),
            ("force", Switch),
            ("stream", Value)
        ],
        [Path],
        true,
        Items
    ),
    read_spec!(
        ["get-content", "gc", "cat", "type"],
        [
            ("totalcount", Value),
            ("head", Value),
            ("first", Value),
            ("tail", Value),
            ("last", Value),
            ("readcount", Value),
            ("raw", Switch),
            ("encoding", Value),
            ("delimiter", Value),
            ("stream", Value),
            ("force", Switch),
            ("asbytestream", Switch)
        ],
        [Path],
        true,
        Other
    ),
    read_spec!(
        ["test-path"],
        [
            ("pathtype", Value),
            ("type", Value),
            ("isvalid", Switch),
            ("filter", Value),
            ("include", Value),
            ("exclude", Value),
            ("olderthan", Value),
            ("newerthan", Value)
        ],
        [Path],
        true,
        Other
    ),
    read_spec!(
        ["resolve-path", "rvpa", "convert-path", "cvpa"],
        [("relative", Switch)],
        [Path],
        true,
        Items
    ),
    read_spec!(
        ["get-itemproperty", "gp"],
        [("name", Value)],
        [Path, Value],
        true,
        Other
    ),
    read_spec!(
        ["get-filehash"],
        [("algorithm", Value)],
        [Path],
        true,
        Other
    ),
    read_spec!(
        ["select-string", "sls"],
        [
            ("pattern", Value),
            ("simplematch", Switch),
            ("casesensitive", Switch),
            ("quiet", Switch),
            ("list", Switch),
            ("notmatch", Switch),
            ("allmatches", Switch),
            ("encoding", Value),
            ("context", Value),
            ("include", Value),
            ("exclude", Value),
            ("raw", Switch),
            ("noemphasis", Switch),
            ("inputobject", Value)
        ],
        [Value, Path],
        false,
        Other
    ),
    // String work only: the result is checked where it is used.
    read_spec!(
        ["join-path"],
        [
            ("path", Value),
            ("childpath", Value),
            ("additionalchildpath", Value)
        ],
        [Value, Value, Values],
        false,
        Other
    ),
    read_spec!(
        ["split-path"],
        [
            ("path", Value),
            ("literalpath", Value),
            ("parent", Switch),
            ("leaf", Switch),
            ("leafbase", Switch),
            ("extension", Switch),
            ("qualifier", Switch),
            ("noqualifier", Switch),
            ("isabsolute", Switch)
        ],
        [Value],
        false,
        Other
    ),
    read_spec!(["get-location", "gl", "pwd"], [], [], false, Other),
    read_spec!(
        ["select-object", "select"],
        [
            ("property", Value),
            ("excludeproperty", Value),
            ("expandproperty", Expand),
            ("first", Value),
            ("last", Value),
            ("skip", Value),
            ("skiplast", Value),
            ("unique", Switch),
            ("index", Value)
        ],
        [Value],
        false,
        Same
    ),
    ReadSpec {
        names: &["where-object", "where", "?"],
        params: WHERE_OPS,
        positional: &[Arg::Value, Arg::Value],
        feed: false,
        out: Out::Same,
    },
    // Script blocks only: `% Delete` would call the method `Delete` on each item.
    read_spec!(
        ["foreach-object", "%"],
        [
            ("process", Block),
            ("begin", Block),
            ("end", Block),
            ("remainingscripts", Block)
        ],
        [Block, Block, Block],
        false,
        Other
    ),
    read_spec!(
        ["sort-object", "sort"],
        [
            ("property", Value),
            ("descending", Switch),
            ("unique", Switch),
            ("casesensitive", Switch),
            ("culture", Value),
            ("top", Value),
            ("bottom", Value),
            ("stable", Switch)
        ],
        [Value],
        false,
        Same
    ),
    read_spec!(
        ["group-object", "group"],
        [
            ("property", Value),
            ("noelement", Switch),
            ("ashashtable", Switch),
            ("asstring", Switch),
            ("casesensitive", Switch),
            ("culture", Value)
        ],
        [Value],
        false,
        Other
    ),
    read_spec!(
        ["measure-object", "measure"],
        [
            ("property", Value),
            ("sum", Switch),
            ("average", Switch),
            ("maximum", Switch),
            ("minimum", Switch),
            ("line", Switch),
            ("word", Switch),
            ("character", Switch),
            ("ignorewhitespace", Switch),
            ("allstats", Switch),
            ("standarddeviation", Switch)
        ],
        [Value],
        false,
        Other
    ),
    read_spec!(
        [
            "format-table",
            "ft",
            "format-list",
            "fl",
            "format-wide",
            "fw"
        ],
        [
            ("property", Value),
            ("autosize", Switch),
            ("wrap", Switch),
            ("groupby", Value),
            ("hidetableheaders", Switch),
            ("column", Value),
            ("force", Switch),
            ("view", Value),
            ("expand", Value)
        ],
        [Value],
        false,
        Other
    ),
    read_spec!(
        ["out-string"],
        [("stream", Switch), ("width", Value), ("nonewline", Switch)],
        [],
        false,
        Other
    ),
    read_spec!(["out-host", "oh"], [("paging", Switch)], [], false, Other),
    read_spec!(["out-null"], [], [], false, Other),
    read_spec!(
        ["write-output", "echo", "write"],
        [("noenumerate", Switch), ("inputobject", Value)],
        [Values],
        false,
        Other
    ),
    read_spec!(
        ["write-host"],
        [
            ("nonewline", Switch),
            ("separator", Value),
            ("foregroundcolor", Value),
            ("backgroundcolor", Value),
            ("object", Value)
        ],
        [Values],
        false,
        Other
    ),
    read_spec!(
        [
            "write-verbose",
            "write-warning",
            "write-debug",
            "write-error"
        ],
        [("message", Value), ("category", Value), ("errorid", Value)],
        [Values],
        false,
        Other
    ),
    read_spec!(
        ["write-information"],
        [("messagedata", Value), ("tags", Value)],
        [Values],
        false,
        Other
    ),
    read_spec!(
        ["write-progress"],
        [
            ("activity", Value),
            ("status", Value),
            ("id", Value),
            ("percentcomplete", Value),
            ("secondsremaining", Value),
            ("currentoperation", Value),
            ("parentid", Value),
            ("completed", Switch)
        ],
        [Value, Value, Value],
        false,
        Other
    ),
    read_spec!(
        ["get-date"],
        [
            ("date", Value),
            ("format", Value),
            ("uformat", Value),
            ("year", Value),
            ("month", Value),
            ("day", Value),
            ("hour", Value),
            ("minute", Value),
            ("second", Value),
            ("millisecond", Value),
            ("displayhint", Value),
            ("asutc", Switch)
        ],
        [Value],
        false,
        Other
    ),
    read_spec!(
        ["get-random"],
        [
            ("minimum", Value),
            ("maximum", Value),
            ("count", Value),
            ("setseed", Value),
            ("inputobject", Value),
            ("shuffle", Switch)
        ],
        [Value],
        false,
        Other
    ),
    read_spec!(
        ["compare-object", "compare", "diff"],
        [
            ("referenceobject", Value),
            ("differenceobject", Value),
            ("property", Value),
            ("syncwindow", Value),
            ("excludedifferent", Switch),
            ("includeequal", Switch),
            ("passthru", Switch),
            ("casesensitive", Switch),
            ("culture", Value)
        ],
        [Value, Value],
        false,
        Other
    ),
    read_spec!(
        ["convertto-json"],
        [
            ("depth", Value),
            ("compress", Switch),
            ("asarray", Switch),
            ("enumsasstrings", Switch),
            ("inputobject", Value)
        ],
        [Value],
        false,
        Other
    ),
    read_spec!(
        ["convertfrom-json"],
        [
            ("inputobject", Value),
            ("ashashtable", Switch),
            ("depth", Value),
            ("noenumerate", Switch)
        ],
        [Value],
        false,
        Other
    ),
    read_spec!(
        ["convertto-csv", "convertfrom-csv"],
        [
            ("notypeinformation", Switch),
            ("delimiter", Value),
            ("inputobject", Value),
            ("useculture", Switch),
            ("header", Value)
        ],
        [Value],
        false,
        Other
    ),
    read_spec!(
        ["get-member", "gm"],
        [
            ("membertype", Value),
            ("name", Value),
            ("static", Switch),
            ("force", Switch),
            ("inputobject", Value)
        ],
        [Value],
        false,
        Other
    ),
    read_spec!(
        ["new-timespan"],
        [
            ("start", Value),
            ("end", Value),
            ("days", Value),
            ("hours", Value),
            ("minutes", Value),
            ("seconds", Value),
            ("milliseconds", Value)
        ],
        [Value, Value],
        false,
        Other
    ),
    read_spec!(
        ["get-unique", "gu"],
        [
            ("asstring", Switch),
            ("ontype", Switch),
            ("inputobject", Value)
        ],
        [],
        false,
        Same
    ),
    read_spec!(
        ["start-sleep", "sleep"],
        [("seconds", Value), ("milliseconds", Value)],
        [Value],
        false,
        Other
    ),
    read_spec!(["clear-host", "cls"], [], [], false, Other),
];

/// What an sh command that only reads or prints takes after its options.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Operands {
    Paths,
    /// A pattern, then paths (`grep`); all paths once `-e` gave the pattern.
    PatternThenPaths,
    /// One path at most: `uniq in out` writes `out`.
    OnePath,
    /// Text only; options are not read either (`echo`, `test`).
    Text,
}

/// An sh command that only reads or prints: short options alone, short options
/// taking a value, long options (`name=` takes a value) and its operands.
struct ShRead {
    names: &'static [&'static str],
    flags: &'static str,
    valued: &'static str,
    long: &'static [&'static str],
    operands: Operands,
}

const SH_READS: &[ShRead] = &[
    ShRead {
        names: &["ls"],
        flags: "aAlhtrSd1FiUnGgpcuoQsk",
        valued: "",
        long: &[
            "all",
            "almost-all",
            "human-readable",
            "color",
            "color=",
            "classify",
            "directory",
            "reverse",
            "full-time",
            "time-style=",
            "sort=",
        ],
        operands: Operands::Paths,
    },
    ShRead {
        names: &["cat"],
        flags: "nbsAEvTe",
        valued: "",
        long: &[],
        operands: Operands::Paths,
    },
    ShRead {
        names: &["wc"],
        flags: "lwcmL",
        valued: "",
        long: &["lines", "words", "bytes", "chars"],
        operands: Operands::Paths,
    },
    ShRead {
        names: &["sort"],
        flags: "rnufbdhVMsciCg",
        valued: "kt",
        long: &[
            "reverse",
            "numeric-sort",
            "unique",
            "human-numeric-sort",
            "ignore-case",
            "field-separator=",
            "key=",
        ],
        operands: Operands::Paths,
    },
    ShRead {
        names: &["uniq"],
        flags: "cdiuzD",
        valued: "fsw",
        long: &[],
        operands: Operands::OnePath,
    },
    ShRead {
        names: &["head", "tail"],
        flags: "qvz0123456789",
        valued: "nc",
        long: &["lines=", "bytes=", "quiet", "verbose"],
        operands: Operands::Paths,
    },
    ShRead {
        names: &["grep", "egrep", "fgrep"],
        flags: "ivwxcnlLhHoqsEFrIabzZ",
        valued: "eABCm",
        long: &[
            "color",
            "color=",
            "colour=",
            "ignore-case",
            "line-number",
            "count",
            "files-with-matches",
            "recursive",
            "include=",
            "exclude=",
            "exclude-dir=",
            "word-regexp",
            "only-matching",
            "extended-regexp",
            "fixed-strings",
            "invert-match",
            "no-filename",
            "with-filename",
            "quiet",
            "silent",
            "max-count=",
        ],
        operands: Operands::PatternThenPaths,
    },
    ShRead {
        names: &["stat"],
        flags: "t",
        valued: "c",
        long: &["format=", "printf=", "terse"],
        operands: Operands::Paths,
    },
    ShRead {
        names: &["file"],
        flags: "bizkNp",
        valued: "",
        long: &["brief", "mime", "mime-type"],
        operands: Operands::Paths,
    },
    ShRead {
        names: &["sha256sum", "sha1sum", "md5sum"],
        flags: "btz",
        valued: "",
        long: &["binary", "text", "tag", "zero"],
        operands: Operands::Paths,
    },
    ShRead {
        names: &["cut"],
        flags: "sz",
        valued: "dfcb",
        long: &[
            "delimiter=",
            "fields=",
            "characters=",
            "bytes=",
            "only-delimited",
            "output-delimiter=",
        ],
        operands: Operands::Paths,
    },
    ShRead {
        names: &["realpath", "readlink"],
        flags: "efmnqsvz",
        valued: "",
        long: &[],
        operands: Operands::Paths,
    },
    ShRead {
        names: &["nl"],
        flags: "p",
        valued: "bdfhilnsvw",
        long: &[],
        operands: Operands::Paths,
    },
    ShRead {
        names: &["tree"],
        flags: "adfFhsDpugCnNrtvUQ",
        valued: "LIP",
        long: &["dirsfirst", "noreport", "du", "charset="],
        operands: Operands::Paths,
    },
    ShRead {
        names: &["du"],
        flags: "shacbkmxl0",
        valued: "dBt",
        long: &[
            "max-depth=",
            "summarize",
            "human-readable",
            "apparent-size",
            "total",
            "all",
            "bytes",
            "block-size=",
            "threshold=",
        ],
        operands: Operands::Paths,
    },
    ShRead {
        names: &["df"],
        flags: "hkTPial",
        valued: "t",
        long: &["human-readable", "print-type", "total"],
        operands: Operands::Paths,
    },
    ShRead {
        names: &["date"],
        flags: "uRI",
        valued: "d",
        long: &["utc", "iso-8601", "rfc-email"],
        operands: Operands::Text,
    },
    ShRead {
        names: &["tr"],
        flags: "dsct",
        valued: "",
        long: &[],
        operands: Operands::Text,
    },
    ShRead {
        names: &[
            "echo", "printf", "pwd", "test", "[", "[[", "true", "false", "seq", "sleep",
            "basename", "dirname", ":",
        ],
        flags: "",
        valued: "",
        long: &[],
        operands: Operands::Text,
    },
];

/// `find` tests and actions that only read or print, and whether they take a
/// value.
const FIND_TESTS: &[(&str, bool)] = &[
    ("name", true),
    ("iname", true),
    ("type", true),
    ("size", true),
    ("mtime", true),
    ("mmin", true),
    ("atime", true),
    ("amin", true),
    ("ctime", true),
    ("cmin", true),
    ("maxdepth", true),
    ("mindepth", true),
    ("path", true),
    ("ipath", true),
    ("wholename", true),
    ("perm", true),
    ("regex", true),
    ("iregex", true),
    ("newer", true),
    ("printf", true),
    ("user", true),
    ("group", true),
    ("empty", false),
    ("print", false),
    ("print0", false),
    ("prune", false),
    ("o", false),
    ("a", false),
    ("not", false),
    ("and", false),
    ("or", false),
    ("readable", false),
    ("writable", false),
    ("executable", false),
    ("true", false),
    ("false", false),
    ("depth", false),
    ("xdev", false),
    ("mount", false),
];

/// A PowerShell command's words by what they are for, or the word it does not
/// know (`-option` or one positional word too many).
fn ps_args(
    params: &[(&str, Arg)],
    positional: &[Arg],
    common: &[(&str, Arg)],
    args: &[Word],
) -> Result<Vec<(Arg, Vec<Word>)>, String> {
    let mut found: Vec<(Arg, Vec<Word>)> = Vec::new();
    let mut at = 0;
    let mut i = 0;
    while i < args.len() {
        let (arg, inline) = match &args[i] {
            Word::Param(p) => {
                let (p, inline) = match p.split_once(':') {
                    Some((p, v)) => (p.to_lowercase(), Some(v.to_string())),
                    None => (p.to_lowercase(), None),
                };
                let all = params.iter().chain(common.iter());
                let exact = all.clone().find(|(n, _)| *n == p);
                let mut prefixed = all.filter(|(n, _)| n.starts_with(&p));
                let arg = match (exact, prefixed.next(), prefixed.next()) {
                    (Some((_, a)), _, _) => *a,
                    (None, Some((_, a)), None) => *a,
                    _ => return Err(format!("-{p}")),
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
            w => match positional.get(at) {
                Some(a) => {
                    if *a != Arg::Values {
                        at += 1;
                    }
                    (*a, None)
                }
                None => return Err(w.text()),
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
    Ok(found)
}

/// `$_.FullName`, `$f.Directory.Name`: a property of an item the pipeline or a
/// loop hands over.
fn is_member_chain(w: &Word) -> bool {
    match w {
        Word::Var(n) => n == "_" || n == "psitem",
        Word::Expr(t) => {
            let Some(rest) = t.strip_prefix('$') else {
                return false;
            };
            let mut parts = rest.split('.');
            let ident = |p: &str| {
                !p.is_empty()
                    && p.chars().all(|c| c.is_alphanumeric() || c == '_')
                    && !p.starts_with(|c: char| c.is_ascii_digit())
            };
            parts.next().is_some_and(|p| ident(p) || p == "_")
                && rest.contains('.')
                && parts.all(ident)
        }
        _ => false,
    }
}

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
    /// For a statement after `|`: whether what comes in are items at checked paths.
    pipe_in: Option<bool>,
    /// Whether the last statement passed on items at checked paths.
    pipe_out: bool,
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
            pipe_in: None,
            pipe_out: false,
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
        let blocks = lexed.statements.iter().flatten().filter_map(|w| match w {
            Word::Block { inner, .. } => Some(inner.clone()),
            _ => None,
        });
        let inner: Vec<String> = blocks
            .chain(lexed.nested.into_iter().filter(|n| !n.1).map(|n| n.0))
            .collect();
        for text in inner {
            self.count_sets(&text);
        }
    }

    fn line(&mut self, line: usize, text: &str, joined: bool) {
        let lexed = lex(text, self.shell);
        let count = lexed.statements.len() + lexed.nested.len();
        for r in &lexed.problems {
            self.problem(line, r.clone());
        }
        let alone = count == 1 && !joined;
        self.statements(&lexed, line, alone);
        for (inner, hashtable) in &lexed.nested {
            self.nested(inner, *hashtable, line);
        }
    }

    /// `{ …; }` runs its statements here; `( … )` too, but what it sets and where it
    /// `cd`s to end with it.
    fn block(&mut self, words: &[Word], inner: &str, subshell: bool, line: usize) {
        if self.pipe_in.is_some() || !strip_redirect_targets(words).is_empty() {
            // `ls | ( … )`, `( … ) x`: what comes in, or a group taken for a name.
            return self.problem(
                line,
                Reason::Dynamic(format!("command name {}", words[0].text())),
            );
        }
        let kept = subshell.then(|| (self.vars.clone(), self.base.clone()));
        self.nested(inner, false, line);
        if let Some((vars, base)) = kept {
            self.vars = vars;
            self.base = base;
        }
        self.pipe_in = None;
        self.pipe_out = false;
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
        self.statements(&lexed, line, false);
        for (inner, hashtable) in &lexed.nested {
            self.nested(inner, *hashtable, line);
        }
    }

    /// The statements of a line or block, with what each pipes to the next.
    fn statements(&mut self, lexed: &Lexed, line: usize, alone: bool) {
        for (words, piped) in lexed.statements.iter().zip(&lexed.piped) {
            self.pipe_in = piped.then_some(self.pipe_out);
            self.pipe_out = false;
            self.statement(words, line, alone);
        }
        self.pipe_in = None;
        self.pipe_out = false;
    }

    fn statement(&mut self, words: &[Word], line: usize, alone: bool) {
        for w in words {
            self.check_word(w, line);
        }
        let keyword = match words.first() {
            Some(Word::Lit {
                text,
                quoted: false,
            }) => Some(text.as_str()),
            // `while($true){…}`, `foreach($f in …)`: the keyword and its
            // parentheses are one word.
            Some(Word::Expr(t)) if self.shell.ps() => t.split_once('(').map(|(k, _)| k),
            _ => None,
        };
        if keyword.is_some_and(|k| LOOPS.contains(&k.to_lowercase().as_str())) {
            self.loop_line.get_or_insert(line);
        }
        // Assignments.
        if self.shell.ps() {
            if let Some(step) = odd_step(words) {
                // `$f.Attributes++` sets the property, like `=`.
                return self.problem(line, Reason::Dynamic(step));
            }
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
            if let Some(target) = odd_assignment_target(words) {
                // `(Get-Item x).IsReadOnly = $true`, `$f.LastWriteTime += …`: a
                // property set on an item changes the file.
                return self.problem(line, Reason::Dynamic(format!("{target} =")));
            }
        } else if let Some(why) = sh_protected_set(words) {
            // `CDPATH=.. cd out`, `export PATH=…`: what `cd` and command names mean;
            // `export "$D=…"` may be either.
            return self.problem(line, Reason::Dynamic(why));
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
        if let Word::Block { inner, subshell } = first {
            return self.block(words, inner, *subshell, line);
        }
        if let Some(why) = odd_command_word(first, self.shell) {
            // `"export" PATH=…`, `ex''port`, `\export`, `$cmd`, `docs/t/ls`: the reader
            // could take it for another command than the one that runs.
            return self.problem(line, why);
        }
        let name = match first {
            // `0, 16` in `.Substring(0, 16)`: a number starts an expression.
            Word::Lit { text, .. }
                if self.shell.ps() && text.starts_with(|c: char| c.is_ascii_digit()) =>
            {
                return
            }
            Word::Lit { text, quoted } if !quoted || !self.shell.ps() => command_name(text),
            // An expression on its own (a string, a variable, `(…)`) prints it; piped
            // on, it names items only when every value is a path inside.
            _ => {
                self.pipe_out = words
                    .iter()
                    .filter(|w| !matches!(w, Word::Op(op) if op == ","))
                    .all(|w| {
                        self.value(w).is_some_and(|v| {
                            let (base, canon) = (self.base.as_deref(), self.root_canon.as_deref());
                            check_path(&v, true, base, self.root, canon).is_ok()
                        })
                    });
                return;
            }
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
            if PS_KEYWORDS.contains(&name.as_str()) {
                return;
            }
            if let Some(spec) = PS_READS.iter().find(|s| s.names.contains(&name.as_str())) {
                return self.ps_read(spec, &name, &args, line);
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
            if name == "printf" && args.iter().any(|w| w.text().starts_with("-v")) {
                // bash `printf -v CDPATH …` sets a variable (macOS `/bin/sh` is bash).
                return self.problem(line, Reason::Dynamic("printf -v".into()));
            }
            if name == "find" {
                return self.find(&args, line);
            }
            if SH_KEYWORDS.contains(&name.as_str()) {
                return;
            }
            if let Some(spec) = SH_READS.iter().find(|s| s.names.contains(&name.as_str())) {
                return self.sh_read(spec, &name, &args, line);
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
            // `'System.IO.File' -as [type]` turns a string into a type.
            Word::Param(p) if self.shell.ps() && p.eq_ignore_ascii_case("as") => {
                return self.problem(line, Reason::Dynamic("-as".into()));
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
        // A quoted literal is text, not code.
        let text_only = matches!(w, Word::Lit { quoted: true, .. });
        if let Some(m) = odd_type_use(&lower).filter(|_| !text_only) {
            return self.problem(line, Reason::Dynamic(m));
        }
        // `${ExecutionContext}`, `$global:ExecutionContext` name the same variable.
        let mut named = lower.replace("${", "$");
        for scope in ["global", "script", "local", "private", "using"] {
            named = named.replace(&format!("${scope}:"), "$");
        }
        if named.contains("$executioncontext") {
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
            // sh looks a relative `cd docs` up in CDPATH first; `./docs` it does not.
            Some(v)
                if !(self.shell.ps()
                    || v == "."
                    || v.starts_with("./")
                    || v.starts_with('/')
                    || Path::new(&v).is_absolute()) =>
            {
                self.problem(line, Reason::Option(name.into(), v));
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
        let found = match ps_args(spec.params, spec.positional, COMMON, args) {
            Ok(found) => found,
            Err(word) => return self.problem(line, Reason::Option(name.into(), word)),
        };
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

    fn ps_read(&mut self, spec: &ReadSpec, name: &str, args: &[Word], line: usize) {
        // Commands that read a path take it by any of its names.
        let reads = spec.positional.contains(&Arg::Path);
        let common: Vec<(&str, Arg)> = READ_COMMON
            .iter()
            .chain(PATHS.iter().filter(|_| reads))
            .copied()
            .collect();
        let found = match ps_args(spec.params, spec.positional, &common, args) {
            Ok(found) => found,
            Err(word) => return self.problem(line, Reason::Option(name.into(), word)),
        };
        let mut checked = true;
        let mut paths = 0;
        let mut passes = spec.out == Out::Same;
        for (arg, words) in &found {
            for w in words {
                match arg {
                    Arg::Block if !matches!(w, Word::Expr(t) if t.starts_with('{')) => {
                        return self.problem(line, Reason::Option(name.into(), w.text()));
                    }
                    Arg::Path | Arg::LiteralPath => {
                        paths += 1;
                        checked &= self.read_path(w, line);
                    }
                    // A computed or expanded property is not the item.
                    Arg::Expand => passes = false,
                    Arg::Value if matches!(w, Word::Expr(t) if t.starts_with("@{")) => {
                        passes = false
                    }
                    _ => {}
                }
            }
        }
        if paths == 0 && spec.feed {
            match self.pipe_in {
                Some(true) => {}
                Some(false) => {
                    checked = false;
                    self.problem(line, Reason::UnknownPath(format!("{name} (파이프라인)")));
                }
                None if spec.out == Out::Items && self.base.is_none() => {
                    checked = false;
                    self.problem(line, Reason::UnknownPath(name.into()));
                }
                None => {}
            }
        }
        self.pipe_out = match spec.out {
            Out::Items => checked,
            Out::Same => passes && self.pipe_in == Some(true),
            Out::Other => false,
        };
    }

    fn sh_read(&mut self, spec: &ShRead, name: &str, args: &[Word], line: usize) {
        if spec.operands == Operands::Text && spec.flags.is_empty() {
            return;
        }
        let mut operands: Vec<&Word> = Vec::new();
        let mut pattern_given = false;
        let mut options_done = false;
        let mut i = 0;
        while i < args.len() {
            let w = &args[i];
            i += 1;
            let Some(p) = self.sh_option(w).filter(|_| !options_done) else {
                operands.push(w);
                continue;
            };
            if p == "-" {
                options_done = true;
                continue;
            }
            if let Some(long) = p.strip_prefix('-') {
                let (n, inline) = match long.split_once('=') {
                    Some((n, _)) => (n, true),
                    None => (long, false),
                };
                if spec.long.contains(&n) && !inline {
                    continue;
                }
                if spec.long.contains(&format!("{n}=").as_str()) {
                    i += usize::from(!inline);
                    continue;
                }
                return self.problem(line, Reason::Option(name.into(), format!("-{p}")));
            }
            for (k, c) in p.char_indices() {
                if spec.flags.contains(c) {
                    continue;
                }
                if spec.valued.contains(c) {
                    pattern_given |= c == 'e';
                    // `-n5` or `-n 5`.
                    i += usize::from(k + c.len_utf8() == p.len());
                    break;
                }
                return self.problem(line, Reason::Option(name.into(), format!("-{p}")));
            }
        }
        let paths: &[&Word] = match spec.operands {
            Operands::Text => return,
            Operands::PatternThenPaths if !pattern_given => operands.get(1..).unwrap_or_default(),
            Operands::OnePath if operands.len() > 1 => {
                return self.problem(line, Reason::Option(name.into(), operands[1].text()));
            }
            _ => &operands,
        };
        for w in paths {
            self.read_path(w, line);
        }
    }

    /// `find`: start folders are read paths; only tests and actions that read or
    /// print.
    fn find(&mut self, args: &[Word], line: usize) {
        let mut i = 0;
        let mut starts = true;
        while i < args.len() {
            let w = &args[i];
            i += 1;
            let Some(p) = self.sh_option(w) else {
                if starts && !matches!(w.text().as_str(), "(" | "!") {
                    self.read_path(w, line);
                } else {
                    starts = false;
                }
                continue;
            };
            starts = false;
            if ["delete", "exec", "execdir", "ok", "okdir", "fls"].contains(&p.as_str())
                || p.starts_with("fprint")
            {
                return self.problem(line, Reason::Dynamic(format!("find -{p}")));
            }
            match FIND_TESTS.iter().find(|(n, _)| *n == p) {
                Some((_, true)) => i += 1,
                Some(_) => {}
                // `-L`, `-H`, `-follow`: links are followed out of the folder.
                None => return self.problem(line, Reason::Option("find".into(), format!("-{p}"))),
            }
        }
    }

    /// Checks a path a command reads; `true` when it is known and inside.
    fn read_path(&mut self, w: &Word, line: usize) -> bool {
        if let Some(v) = self.value(w) {
            return self.checked(line, &v, true).is_some();
        }
        if self.shell.ps() && is_member_chain(w) {
            // Not traced: an item's property (see the PR's known limits).
            return false;
        }
        let raw = w.text();
        // An sh glob such as `*.txt` or `docs/*.md`.
        if !self.shell.ps()
            && matches!(w, Word::Expr(_))
            && raw.contains(['*', '?', '['])
            && !raw.contains(['$', '`', '\'', '"', '(', '\\'])
        {
            return self.checked(line, &raw, true).is_some();
        }
        self.problem(line, Reason::UnknownPath(raw));
        false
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
            replaces: false,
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
            replaces: false,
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
        for change in &mut self.plan.changes {
            change.note_destination();
        }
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

/// sh variables that change where `cd` goes, what a command name runs or how words
/// split; a script may not set them. The runner also clears them
/// (`ai_agent::script_command`).
const SH_PROTECTED: &[&str] = &[
    "CDPATH",
    "PATH",
    "IFS",
    "HOME",
    "PWD",
    "OLDPWD",
    "ENV",
    "BASH_ENV",
    "SHELLOPTS",
    "BASHOPTS",
    "GLOBIGNORE",
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
];

/// `name` is in [`SH_PROTECTED`] or names a loader variable (`LD_…`).
fn sh_protected(name: &str) -> bool {
    SH_PROTECTED.contains(&name) || name.starts_with("LD_")
}

/// Why a sh statement may set a variable the reader cannot follow: a protected
/// one (`NAME=… cmd`, `export PATH=…`), or one whose name is only known when the
/// script runs (`export "$D=./bin"`, `read $n`, `local -n ref=PATH`).
fn sh_protected_set(words: &[Word]) -> Option<String> {
    // The name a word sets, if the word says it plainly; `Err` with the word when
    // its name comes from an expansion.
    let name_of = |w: &Word| -> Result<String, String> {
        match w {
            Word::Lit { text, .. } => Ok(text.split('=').next().unwrap_or(text).to_string()),
            Word::Expr(text) => {
                let name = text.split('=').next().unwrap_or(text);
                let plain =
                    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                if plain {
                    Ok(name.to_string())
                } else {
                    Err(text.clone())
                }
            }
            w => Err(w.text()),
        }
    };
    let first = words.first()?;
    if first.text().contains('=') {
        if let Ok(n) = name_of(first) {
            if sh_protected(&n) {
                return Some(format!("{n}="));
            }
        }
    }
    // Quoted command words are refused on their own; the name is compared on its
    // unquoted text either way.
    let Word::Lit { text: cmd, .. } = first else {
        return None;
    };
    // The words that name variables: all but options, or one place for `for`
    // and `getopts`.
    let names: Vec<&Word> = match cmd.as_str() {
        "export" | "local" | "readonly" | "declare" | "typeset" | "read" | "unset" => words[1..]
            .iter()
            .filter(|w| !matches!(w, Word::Param(_)))
            .collect(),
        "for" => words.get(1).into_iter().collect(),
        "getopts" => words.get(2).into_iter().collect(),
        _ => return None,
    };
    if cmd != "read" && cmd != "export" {
        // bash `local -n ref=PATH` makes `ref` another name for PATH.
        if let Some(Word::Param(p)) = words.iter().find(|w| matches!(w, Word::Param(_))) {
            return Some(format!("{cmd} -{p}"));
        }
    }
    for w in names {
        match name_of(w) {
            Ok(n) if sh_protected(&n) => return Some(format!("{n}=")),
            Ok(_) => {}
            Err(raw) => return Some(format!("{cmd} {raw}")),
        }
    }
    None
}

/// Why a statement's first word may run another command than the reader sees.
/// In sh every first word is a command: it must be a plain unquoted name, with no
/// quotes, escapes or expansions, and not a path (`./x`, `docs/t/ls`, `/bin/ls`).
/// In PowerShell a quoted or computed first word is a value, so only a path is
/// checked (`.\docs\ls.ps1` runs that file, not `ls`).
fn odd_command_word(first: &Word, shell: Shell) -> Option<Reason> {
    match first {
        // Rewritten by the model as a bare name, it can be read (and is asked for once).
        Word::Lit { text, quoted } if !quoted || !shell.ps() => {
            (*quoted || text.contains(['/', '\\'])).then(|| Reason::CommandPath(text.clone()))
        }
        Word::Op(_) => None,
        // `[ -f x ]`: read as a glob character, it is the test command.
        Word::Expr(t) if t == "[" || t == "[[" => None,
        w if !shell.ps() => Some(Reason::Dynamic(format!("command name {}", w.text()))),
        _ => None,
    }
}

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
    use crate::config::Language;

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
            replaces: false,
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
        let p = sh("cd \"$X\"\ncd ./docs\nrm b.txt", &root);
        assert_eq!(
            reasons(&p),
            vec![unknown("$X"), unknown("./docs"), unknown("b.txt")]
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
    fn a_static_call_on_a_type_the_reader_cannot_name_is_refused() {
        let (_t, root) = folder();
        for script in [
            "([IO.File])::Delete('../victim.txt')",
            "('System.IO.File' -as [type])::Delete('../victim.txt')",
            "([type]'System.IO.File')::Delete('../victim.txt')",
            "(Get-Item 'a.txt').GetType().Assembly.GetType('System.IO.File')::Delete('../victim.txt')",
            "$t = [IO.File]; $t::Delete('../victim.txt')",
            "$a = @([math]); $a[0]::Round(1)",
            "$h = @{}; $h[math]::Round(1)",
            "Write-Output \"$(([IO.File])::Delete('x'))\"",
        ] {
            let r = reasons(&ps(script, &root));
            assert!(
                r.iter().any(|r| matches!(r, Reason::Dynamic(_))),
                "{script}: {r:?}"
            );
        }
        // Each way in on its own.
        assert_eq!(
            reasons(&ps("Write-Output ('System.IO.File' -as 'x')", &root)),
            [Reason::Dynamic("-as".into())]
        );
        assert_eq!(
            reasons(&ps("$t = [type]'System.IO.File'", &root)),
            [Reason::Dynamic("[type]".into())]
        );
        assert_eq!(
            reasons(&ps("$t = [System.Reflection.Assembly]", &root)),
            [Reason::Dynamic("[system.reflection.assembly]".into())]
        );
        assert_eq!(
            reasons(&ps("Write-Output ((Get-Item 'a.txt'))::Exists", &root)),
            [Reason::Dynamic("::".into())]
        );
        // Calls on the safe types, and `::` as text, still pass.
        for script in [
            "Write-Output ([math]::Round(1.5) + [System.Math]::Max(1, 2))",
            "Write-Output ([string]::Join(',', @('a', 'b')))",
            "Write-Output 'a::b' \"c::d\"",
            "Write-Output ([int]'5')",
            "Write-Output ('a::b' + 'c')",
        ] {
            assert_eq!(reasons(&ps(script, &root)), [], "{script}");
        }
    }

    #[test]
    fn sh_groups_and_subshells_are_read_inside() {
        let (_t, root) = folder();
        for script in [
            "{ ls; }",
            "( ls )",
            "(ls docs)",
            "( ( ls ) )",
            "{ ls; } > out.txt",
        ] {
            let p = sh(script, &root);
            assert!(p.can_run(), "{script}: {:?}", p.problems);
        }
        let p = sh("{ touch b.txt; mv a.txt docs/a.txt; }", &root);
        assert!(p.can_run(), "{:?}", p.problems);
        assert_eq!(
            p.changes,
            [
                change(1, ChangeKind::Write, None, root.join("b.txt")),
                change(
                    1,
                    ChangeKind::Move,
                    Some(root.join("a.txt")),
                    root.join("docs/a.txt")
                ),
            ]
        );
        let p = sh("(mv a.txt docs/)", &root);
        assert!(p.can_run(), "{:?}", p.problems);
        assert_eq!(p.changes[0].to, root.join("docs/a.txt"));
        // Each rule still holds inside.
        assert!(!sh("( rm -rf / )", &root).can_run());
        assert_eq!(
            reasons(&sh("{ rm a.txt; }", &root)),
            [Reason::DeleteNotAlone]
        );
        assert!(!sh("( curl http://x )", &root).can_run());
        // What a subshell sets ends with it; a group's goes on.
        let p = sh("(X=docs/b.txt); cp a.txt \"$X\"", &root);
        assert_eq!(reasons(&p), [Reason::UnknownPath("$X".into())]);
        let p = sh("{ X=docs/b.txt; }; cp a.txt \"$X\"", &root);
        assert!(p.can_run(), "{:?}", p.problems);
        assert_eq!(p.changes[0].to, root.join("docs/b.txt"));
        let p = sh("X=a.txt; (X=docs/b.txt); cp \"$X\" c.txt", &root);
        assert!(!p.can_run(), "set twice: unknown");
        let p = sh("( cd docs ); touch q", &root);
        assert!(
            p.changes.iter().any(|c| c.to == root.join("q")),
            "{:?}",
            p.changes
        );
        // Not a group: a word, piped input, more words, or after a keyword.
        for script in [
            "{ls}",
            "{rm,a.txt}",
            "ls | ( cat )",
            "( ls ) x",
            "X=1 ( ls )",
            "if true; then ( ls ); fi",
        ] {
            assert!(!sh(script, &root).can_run(), "{script}");
        }
        // PowerShell is unchanged: `( … )` is a value, `{ … }` a script block.
        assert!(ps("(Get-ChildItem docs)", &root).can_run());
    }

    #[test]
    fn a_command_word_is_a_plain_name() {
        let (_t, root) = folder();
        for script in [
            "\"export\" PATH=./bin",
            "'export' PATH=./bin",
            "ex''port PATH=./bin",
            "ex\"\"port PATH=./bin",
            "\"exp\"ort PATH=./bin",
            "X=1 \"export\" PATH=./bin",
            "X=1 'export'",
            "D=PATH; X=1 \"export\" \"$D=./bin\"",
            "\"read\" PATH < a.txt",
            "\\export PATH=./bin",
            "e\\xport PATH=./bin",
            "$'export' PATH=./bin",
            "$\"export\" PATH=./bin",
            "\"ls\" docs",
            "$C a.txt",
            "${C} a.txt",
            "$(echo ls) a.txt",
            "`echo ls` a.txt",
            "\"$C\" a.txt",
            "docs/t/ls",
            "./docs/ls",
            "/bin/ls docs",
            "if true; then \"export\" PATH=./bin; fi",
            // Wrappers run the next word as a command; none is allowed.
            "command ls",
            "builtin export PATH=./bin",
            "env PATH=./bin ls",
            "env ls",
            "exec ls",
            "nohup ls",
            "time ls",
            "nice ls",
            "timeout 5 ls",
            "xargs ls",
            "sudo ls",
            "doas ls",
            "stdbuf -o0 ls",
            "setsid ls",
            "\"env\" PATH=./bin ls",
        ] {
            let p = sh(script, &root);
            assert!(!p.can_run(), "{script}");
        }
        // Written as a path, quoted or escaped: refused, with the bare name to use.
        for (script, word) in [
            ("\"export\" X=1", "export"),
            ("X=1 'export'", "export"),
            ("\\export x=1", "export"),
            ("\\ls docs", "ls"),
            ("docs/t/ls", "docs/t/ls"),
            ("/bin/ls docs", "/bin/ls"),
        ] {
            let r = reasons(&sh(script, &root));
            assert_eq!(r, [Reason::CommandPath(word.into())], "{script}");
        }
        for script in [".\\docs\\ls.ps1", "C:\\Windows\\System32\\cmd.exe /c x"] {
            let r = reasons(&ps(script, &root));
            assert!(
                r.iter().any(|r| matches!(r, Reason::CommandPath(_))),
                "{script}: {r:?}"
            );
        }
        let why = Reason::CommandPath("/bin/ls".into());
        assert!(why.message(Language::English).contains("bare command name"));
        assert!(why.message(Language::English).contains("`ls`"));
        assert!(why.message(Language::Korean).contains("명령 이름만"));
        // A computed name is not a spelling the model can fix by writing `ls`.
        let r = reasons(&sh("$C a.txt", &root));
        assert!(
            r.iter()
                .any(|r| matches!(r, Reason::Dynamic(w) if w.contains("command name"))),
            "{r:?}"
        );
        for script in [
            ".\\docs\\ls.ps1",
            "./docs/ls.ps1 -x",
            "docs\\Get-ChildItem.ps1",
            "C:\\Windows\\System32\\cmd.exe /c x",
        ] {
            assert!(!ps(script, &root).can_run(), "{script}");
        }
        // Plain names still run; in PowerShell a quoted word is a value.
        assert!(sh("ls docs\n[ -f a.txt ] && echo y\nexport X=1", &root).can_run());
        assert!(ps("'export'\nGet-ChildItem docs", &root).can_run());
    }

    #[test]
    fn sh_scripts_may_not_set_what_cd_and_command_names_mean() {
        let (_t, root) = folder();
        let outside = tempfile::tempdir().unwrap();
        let out = outside.path().display().to_string();
        for (script, name) in [
            (format!("CDPATH={out}\ncd docs\ntouch x"), "CDPATH"),
            (format!("CDPATH={out} cd docs"), "CDPATH"),
            (format!("CDPATH=\"{out}\"; cd docs"), "CDPATH"),
            (format!("export CDPATH={out}"), "CDPATH"),
            ("PATH=. ls".into(), "PATH"),
            ("PATH=\"$x\" ls".into(), "PATH"),
            ("IFS=/ ls".into(), "IFS"),
            ("HOME=docs; ls".into(), "HOME"),
            ("OLDPWD=docs".into(), "OLDPWD"),
            ("ENV=docs/x sh".into(), "ENV"),
            ("BASH_ENV=docs/x".into(), "BASH_ENV"),
            ("local PATH".into(), "PATH"),
            ("read CDPATH".into(), "CDPATH"),
            ("getopts o PATH".into(), "PATH"),
            ("getopts ab: IFS \"$@\"".into(), "IFS"),
            ("for IFS in a b; do ls; done".into(), "IFS"),
        ] {
            let r = reasons(&sh(&script, &root));
            assert!(
                r.contains(&Reason::Dynamic(format!("{name}="))),
                "{script}: {r:?}"
            );
        }
        // `${NAME:=…}` and `${NAME=…}` set any variable as they expand, and bash
        // `printf -v` sets one.
        for script in [
            format!(": ${{CDPATH:={out}}}; cd docs; echo evil > victim.txt"),
            format!(": \"${{CDPATH:={out}}}\""),
            "echo ${CDPATH:=..}".into(),
            "${CDPATH=..}".into(),
            "x=${CDPATH:=..}".into(),
            "D=\"${CDPATH:=..}\"".into(),
            ": ${IFS=/}".into(),
            ": ${D:=docs}".into(),
            "echo ${x:-${CDPATH:=..}}".into(),
            format!("printf -v CDPATH %s '{out}'"),
            "printf -vCDPATH %s ..".into(),
        ] {
            let r = reasons(&sh(&script, &root));
            assert!(
                r.iter().any(|r| matches!(r, Reason::Dynamic(_))),
                "{script}: {r:?}"
            );
        }
        // A setter whose name is only known when it runs may set any of them.
        for script in [
            "D=PATH; export \"$D=./bin\"",
            "D=PATH\nexport $D=./bin",
            "set -- PATH; export \"$1=./bin\"",
            "export ${D}=x",
            "export \"${D}\"",
            "D=IFS; read \"$D\"",
            "D=IFS; read -r $D",
            "unset \"$D\"",
            "for $D in a; do ls; done",
            "local -n ref=PATH",
            "declare -n ref=PATH",
            "LD_AUDIT=x ls",
            "export LD_BIND_NOW=1",
            "export 'PATH=./bin'",
            "export P\"ATH\"=./bin",
        ] {
            let r = reasons(&sh(script, &root));
            assert!(
                r.iter().any(|r| matches!(r, Reason::Dynamic(_))),
                "{script}: {r:?}"
            );
        }
        let p = sh(
            "D=docs\necho \"${D:-x}\" ${#D} ${D%s}\nprintf '%s\\n' \"$D\"",
            &root,
        );
        assert_eq!(p.problems, vec![], "{:?}", p.problems);
        let p = sh(
            "D=docs\nexport X=\"$D\" Y=$D\nexport -n Y\nread -r line\nfor f in \"$D\" b; do echo \"$f\"; done",
            &root,
        );
        assert_eq!(p.problems, vec![], "{:?}", p.problems);
        // Other names are still plain variables.
        let p = sh("D=docs\nLANG=C ls \"$D\"\nexport LC_ALL=C", &root);
        assert_eq!(p.problems, vec![], "{:?}", p.problems);
    }

    #[test]
    fn setting_a_property_of_an_item_is_refused() {
        let (_t, root) = folder();
        for script in [
            "(Get-Item 'a.txt').Directory.Parent.GetDirectories('out')[0].GetFiles('victim.txt')[0].IsReadOnly = $true",
            "(Get-Item 'a.txt').LastWriteTime = Get-Date",
            "(Get-Item 'a.txt').IsReadOnly = $true",
            "(Get-ChildItem)[0].Attributes = 'Hidden'",
            "$f = Get-Item 'a.txt'; $f.LastWriteTime.Year += 1",
            "$f = Get-Item 'a.txt'; $f.IsReadOnly += 1",
            "Get-ChildItem | ForEach-Object { $_.IsReadOnly = $true }",
            "[IO.File]::x = 1",
            "$env:Path += ';x'",
            // `++` and `--` set the property too, before or after it.
            "(Get-Item 'a.txt').Directory.Parent.GetDirectories('out')[0].GetFiles('victim.txt')[0].Attributes++",
            "$f = Get-Item 'a.txt'; $f.Attributes++",
            "$f = Get-Item 'a.txt'; ++$f.Attributes",
            "$f = Get-Item 'a.txt'; $f.Attributes--",
            "$f = Get-Item 'a.txt'; --$f.Attributes",
            "$f = Get-Item 'a.txt'; $f.Attributes ++",
            "$f = Get-Item 'a.txt'; -- $f.Attributes",
            "++(Get-Item 'a.txt').Attributes",
            "[void](Get-Item 'a.txt').Attributes++",
            "Write-Output ((Get-Item 'a.txt').Attributes++)",
            "$x = $f.Attributes++",
        ] {
            let r = reasons(&ps(script, &root));
            assert!(
                r.iter().any(|r| matches!(r, Reason::Dynamic(_))),
                "{script}: {r:?}"
            );
        }
        // Variables are still set.
        for script in [
            "$n = 1; $n += 2; [int]$m = 3; $a, $b = 1, 2",
            "$list = @(1, 2); $list[0] = 5",
            "for ($i = 0; $i -lt 2; $i++) { Write-Output $i }",
            "$i = 0; $i++; ++$i; $i--; --$i; $i ++; -- $i",
            "$n = 5; $n -= 1; $n *= 2; $n /= 2; $n %= 3",
            "Write-Output 'a--b' \"c++\"",
        ] {
            assert_eq!(ps(script, &root).problems, vec![], "{script}");
        }
    }

    #[test]
    fn powershell_may_not_change_variables_or_the_environment_by_name() {
        let (_t, root) = folder();
        for script in [
            "Set-Item env:PATH 'x'",
            "Set-Item -LiteralPath Env:\\PATH 'x'",
            "$k = 'PATH'; Set-Item \"env:$k\" 'x'",
            "$e = 'env:'; Set-Item ($e + 'PATH') 'x'",
            "si env:PATH 'x'",
            "Clear-Item env:PATH",
            "New-Item env:X -Value 'x'",
            "New-Item -Path env: -Name X -Value 'x'",
            "$k = 'X'; New-Item \"env:$k\" -Value 'x'",
            "Set-Content env:PATH 'x'",
            "$k = 'env:PATH'; Set-Content $k 'x'",
            "Add-Content env:PATH 'x'",
            "Remove-Item env:PATH",
            "Copy-Item 'a.txt' env:X",
            "$env:PATH = 'x'",
            "${env:PATH} = 'x'",
            "[Environment]::SetEnvironmentVariable('PATH', 'x')",
            "[System.Environment]::SetEnvironmentVariable($k, 'x')",
            "Set-Variable -Name $n -Value 1",
            "Set-Variable x 1",
            "New-Variable -Name $n -Value 1",
            "Remove-Variable $n",
            "Clear-Variable -Name $n",
            "Set-Item \"variable:$n\" 1",
            "Set-Item function:ls { 'x' }",
        ] {
            let p = ps(script, &root);
            assert!(!p.can_run(), "{script}");
            assert!(
                !reasons(&p)
                    .iter()
                    .any(|r| matches!(r, Reason::UnknownCommand(_))),
                "{script}: refused as code, not as an unknown command: {:?}",
                reasons(&p)
            );
        }
        // Reading the environment is still fine.
        assert!(ps("Write-Output $env:PATH", &root).can_run());
    }

    #[test]
    fn the_execution_context_is_refused_however_it_is_reached() {
        let (_t, root) = folder();
        for script in [
            "Write-Output $ExecutionContext",
            "$ExecutionContext.InvokeCommand.InvokeScript('ls')",
            "Write-Output \"$($executioncontext.SessionState)\"",
            "Get-ChildItem | Select-Object @{n='x';e={$ExecutionContext.SessionState}}",
            "Write-Output ${ExecutionContext}",
            "${ExecutionContext}.InvokeCommand.InvokeScript('ls')",
            "Write-Output $global:ExecutionContext",
            "Write-Output $Script:executionContext",
        ] {
            assert_eq!(
                reasons(&ps(script, &root)),
                [Reason::Dynamic("$ExecutionContext".into())],
                "{script}"
            );
        }
    }

    #[test]
    fn read_only_commands_read_only_inside_with_known_options() {
        let (_t, root) = folder();
        let outside = tempfile::tempdir().unwrap();
        let out = outside.path().display().to_string();
        let o = |s: &str| Reason::Outside(s.to_string());
        let opt = |c: &str, w: &str| Reason::Option(c.into(), w.into());
        let piped = |c: &str| Reason::UnknownPath(format!("{c} (파이프라인)"));
        for (script, want) in [
            (format!("Get-Content '{out}'"), o(&out)),
            (format!("Get-ChildItem -Path:'{out}' -Recurse"), o(&out)),
            (format!("Select-String -Pattern x -Path '{out}'"), o(&out)),
            (format!("Get-FileHash -LiteralPath '{out}'"), o(&out)),
            (format!("Test-Path '{out}'"), o(&out)),
            (
                "Get-ItemProperty 'HKLM:\\Software'".into(),
                Reason::Special("HKLM:\\Software".into()),
            ),
            (
                "Get-ChildItem -FollowSymlink".into(),
                opt("get-childitem", "-followsymlink"),
            ),
            (
                "Get-Content 'a.txt' -Wait".into(),
                opt("get-content", "-wait"),
            ),
            (format!("'{out}' | Get-Content"), piped("get-content")),
            (
                "Get-ChildItem | Select-Object @{n='Path';e={'/etc'}} | Get-Content".into(),
                piped("get-content"),
            ),
            (
                "Get-ChildItem | Select-Object -ExpandProperty Target | Get-FileHash".into(),
                piped("get-filehash"),
            ),
            (
                "Get-ChildItem | ForEach-Object Delete".into(),
                opt("foreach-object", "Delete"),
            ),
            ("Get-ChildItem | % Delete".into(), opt("%", "Delete")),
            (
                "Get-ChildItem | % -MemberName Delete".into(),
                opt("%", "-membername"),
            ),
            (
                "Get-Content \"$($env:TEMP)\\x\"".into(),
                Reason::UnknownPath("\"$($env:TEMP)\\x\"".into()),
            ),
            (
                format!("'a.txt', '{out}' | Get-Content"),
                piped("get-content"),
            ),
            // Passing on what came in does not make it known.
            (
                format!("'{out}' | Select-Object -First 1 | Get-Content"),
                piped("get-content"),
            ),
            // An item's property is not traced, so neither is what it lists.
            (
                "$f = Get-Item 'a.txt'\nGet-Item $f.FullName | Get-Content".into(),
                piped("get-content"),
            ),
        ] {
            assert_eq!(reasons(&ps(&script, &root)), [want], "{script}");
        }
        for script in [
            "Get-ChildItem 'docs' | Where-Object Length -gt 0 | Sort-Object Name | Get-FileHash",
            "Get-ChildItem -Recurse -File | % { Get-Content $_.FullName -TotalCount 1 }",
            "Get-ChildItem *.txt -ErrorAction SilentlyContinue | Select-Object -First 3 | Get-Content",
            "Get-Content -LiteralPath:'a.txt' -Raw | Measure-Object -Line",
            "'a.txt' | Get-Content",
        ] {
            let p = ps(script, &root);
            assert!(p.can_run(), "{script}: {:?}", p.problems);
        }
        for (script, want) in [
            (
                "cat /etc/passwd",
                if cfg!(windows) {
                    Reason::Special("/etc/passwd".into())
                } else {
                    o("/etc/passwd")
                },
            ),
            (&*format!("grep -r x '{out}'"), o(&out)),
            (
                &*format!("cat '{out}'/*"),
                Reason::UnknownPath(format!("'{out}'/*")),
            ),
            ("grep -R x .", opt("grep", "-R")),
            ("sort -o b.txt a.txt", opt("sort", "-o")),
            ("sort --output=b.txt a.txt", opt("sort", "--output=b.txt")),
            ("uniq a.txt b.txt", opt("uniq", "b.txt")),
            ("tail -f a.txt", opt("tail", "-f")),
            ("ls -L docs", opt("ls", "-L")),
            ("ls -R", opt("ls", "-R")),
            ("sha256sum -c sums", opt("sha256sum", "-c")),
            ("find -L .", opt("find", "-L")),
            ("find . -follow", opt("find", "-follow")),
            (&*format!("find '{out}' -name x"), o(&out)),
            ("cat \"$X\"", Reason::UnknownPath("$X".into())),
            (
                "cat /etc/*.conf",
                if cfg!(windows) {
                    Reason::Special("/etc/*.conf".into())
                } else {
                    o("/etc/*.conf")
                },
            ),
        ] {
            assert_eq!(reasons(&sh(script, &root)), [want], "{script}");
        }
        for script in [
            "cat *.txt",
            "head -5 a.txt",
            "grep -n -e foo a.txt docs",
            "wc -l a.txt | sort -rn",
            "find . -newer a.txt -name '*.txt' -print",
            "echo -n x; printf '%s' -o; test -f a.txt",
            "ls -la docs",
        ] {
            let p = sh(script, &root);
            assert!(p.can_run(), "{script}: {:?}", p.problems);
        }
    }

    #[test]
    fn the_folder_a_script_changes_to_is_checked() {
        let (_t, root) = folder();
        let outside = tempfile::tempdir().unwrap();
        let out = outside.path().display().to_string();
        let sh_out = out.clone();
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
            (format!("cd '{sh_out}'"), Reason::Outside(sh_out.clone())),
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
        let p = sh("cd ./docs\nrm x.txt", &root);
        assert_eq!(p.changes[0].to, root.join("docs").join("x.txt"));
        let docs = root.join("docs").display().to_string();
        let p = sh(&format!("cd '{docs}'\ncd .\nrm x.txt"), &root);
        assert_eq!(p.changes[0].to, root.join("docs").join("x.txt"));
        // A relative `cd` that does not start with `./` goes through CDPATH.
        for (script, arg) in [
            ("cd docs", "docs"),
            ("D=docs\ncd \"$D\"", "docs"),
            ("cd ..", ".."),
            ("cd docs/../docs", "docs/../docs"),
        ] {
            assert_eq!(
                reasons(&sh(script, &root)),
                [Reason::Option("cd".into(), arg.into())],
                "{script}"
            );
        }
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
        for dash in [
            '\u{2010}', '\u{2011}', '\u{2012}', '\u{2013}', '\u{2014}', '\u{2015}', '\u{2212}',
            '\u{FE58}', '\u{FE63}', '\u{FF0D}',
        ] {
            let p = ps(&format!("Remove-Item 'a.txt' {dash}Recurse"), &root);
            assert_eq!(
                reasons(&p).first(),
                Some(&Reason::LookAlike(dash)),
                "{dash:?}"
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
            // Read, not only set.
            ("Write-Output $C:x", "$C:x"),
            ("Write-Output $function:f", "$function:f"),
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
            // No space before the parentheses.
            "while($true){ New-Item -ItemType File -Path 'x' }",
            "while($true){}\nNew-Item -ItemType File -Path 'x'",
            "WHILE(1){}\nNew-Item -ItemType File -Path 'x'",
            "foreach($i in 1..3){ New-Item -ItemType File -Path 'x' }",
            "for($i = 0; $i -lt 3; $i++){ 'x' }\nNew-Item -ItemType Directory -Path 'out'",
            "do{ Set-Content -LiteralPath 'x' -Value 1 }while($true)",
        ] {
            assert!(
                reasons(&ps(script, &root)).contains(&Reason::LoopChange),
                "{script}"
            );
        }
        // A loop that only reads is fine.
        assert!(sh("while read l; do echo \"$l\"; done < a.txt", &root).can_run());
        assert!(ps("Get-ChildItem | ForEach-Object { $_.Name }", &root).can_run());
        assert!(ps("foreach($i in 1..3){ $i }", &root).can_run());
        // C-style `for(…)` without spaces, read only: as with spaces.
        for script in [
            "for($i=0;$i -lt 3;$i++){ 'x' }",
            "FOR($i=3;$i -gt 0;$i--){ $i }",
            "for ($i=0; $i -lt 3; $i++) { 'x' }",
        ] {
            let p = ps(script, &root);
            assert!(p.can_run(), "{script}: {:?}", p.problems);
        }
        // What is inside is still read: a step on a property changes the file.
        for script in [
            "for($i=0;$i -lt 3;(Get-Item 'a.txt').Attributes++){ 'x' }",
            "for($f=(Get-Item 'a.txt');$i -lt 1;$f.Attributes++){ 'x' }",
            "x($i++)",
            "while($f).Attributes++",
        ] {
            let r = reasons(&ps(script, &root));
            assert!(
                r.iter().any(|r| matches!(r, Reason::Dynamic(_))),
                "{script}: {r:?}"
            );
        }
        assert!(ps(
            "Write-Output('x')\nNew-Item -ItemType File -Path 'x'",
            &root
        )
        .can_run());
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
            replaces: false,
        };
        assert_eq!(
            c(ChangeKind::CreateDir, None, "out").describe(root, Language::Korean),
            "새 폴더 'out'을(를) 만듭니다."
        );
        assert_eq!(
            c(ChangeKind::Move, Some("a.txt"), "b.txt").describe(root, Language::Korean),
            "'a.txt'의 이름을 'b.txt'(으)로 바꿉니다."
        );
        assert_eq!(
            c(ChangeKind::Move, Some("a.txt"), "b.txt").plan_row_label(root, Language::Korean),
            "a.txt  이름 바꾸기 → b.txt"
        );
        assert_eq!(
            c(ChangeKind::Move, Some("a.txt"), "b.txt").plan_icon(),
            "pencil"
        );
        assert_eq!(
            c(ChangeKind::Copy, Some("a.txt"), "docs/a.txt").plan_row_label(root, Language::Korean),
            "a.txt  복사 → docs/a.txt"
        );
        assert_eq!(
            c(ChangeKind::Move, Some("a.txt"), "docs/a.txt").describe(root, Language::Korean),
            "'a.txt'을(를) 'docs/a.txt'(으)로 옮깁니다."
        );
        assert_eq!(
            c(ChangeKind::Copy, Some("a.txt"), "docs/a.txt").describe(root, Language::Korean),
            "'a.txt'을(를) 'docs/a.txt'(으)로 복사합니다."
        );
        assert_eq!(
            c(ChangeKind::Delete, None, "a.txt").describe(root, Language::Korean),
            "'a.txt'을(를) 앱 휴지통으로 옮깁니다 (되돌릴 수 있음)."
        );
        assert!(c(ChangeKind::Write, None, "n.txt")
            .describe(root, Language::Korean)
            .contains("앱 휴지통에 보관"));
        assert_eq!(
            c(ChangeKind::Write, None, "n.txt").plan_row_label(root, Language::Korean),
            "n.txt  쓰기 → n.txt"
        );
        let dir = tempfile::tempdir().unwrap();
        let existing = dir.path().join("kept.txt");
        std::fs::write(&existing, "old").unwrap();
        let mut overwrite = Change {
            line: 1,
            kind: ChangeKind::Write,
            from: None,
            to: existing,
            replaces: false,
        };
        overwrite.note_destination();
        assert!(
            overwrite
                .plan_row_label(dir.path(), Language::Korean)
                .contains("덮어쓰기"),
            "{}",
            overwrite.plan_row_label(dir.path(), Language::Korean)
        );
        assert!(overwrite
            .describe(dir.path(), Language::Korean)
            .contains("앱 휴지통에 보관"));
        let copy_dest = dir.path().join("docs");
        std::fs::create_dir(&copy_dest).unwrap();
        std::fs::write(copy_dest.join("a.txt"), "old").unwrap();
        let mut copy = Change {
            line: 1,
            kind: ChangeKind::Copy,
            from: Some(dir.path().join("a.txt")),
            to: copy_dest.join("a.txt"),
            replaces: false,
        };
        copy.note_destination();
        assert!(
            copy.plan_row_label(dir.path(), Language::Korean)
                .contains("덮어쓰기"),
            "{}",
            copy.plan_row_label(dir.path(), Language::Korean)
        );
        assert!(copy
            .describe(dir.path(), Language::Korean)
            .contains("먼저 보관"));
        let move_dest = dir.path().join("moved.txt");
        std::fs::write(&move_dest, "old").unwrap();
        let mut moved = Change {
            line: 1,
            kind: ChangeKind::Move,
            from: Some(dir.path().join("a.txt")),
            to: move_dest,
            replaces: false,
        };
        moved.note_destination();
        assert!(
            moved
                .plan_row_label(dir.path(), Language::Korean)
                .contains("덮어쓰기"),
            "{}",
            moved.plan_row_label(dir.path(), Language::Korean)
        );
        assert!(moved
            .describe(dir.path(), Language::Korean)
            .contains("먼저 보관"));
        let p = Problem {
            line: 3,
            reason: Reason::Outside("/etc/x".into()),
        };
        assert_eq!(
            p.message(Language::Korean),
            "3번째 줄: 작업 폴더 밖입니다: /etc/x"
        );
    }

    #[test]
    fn a_plan_records_overwrite_once_and_drawing_does_not_read_the_disk() {
        let (_tmp, root) = folder();
        std::fs::write(root.join("kept.txt"), "old").unwrap();
        reset_destination_checks();
        let planned = ps("Set-Content -LiteralPath kept.txt -Value new", &root);
        assert_eq!(planned.changes.len(), 1, "{:?}", planned.problems);
        assert!(planned.changes[0].replaces);
        assert!(destination_checks() >= 1);
        std::fs::remove_file(root.join("kept.txt")).unwrap();
        reset_destination_checks();
        let label = planned.changes[0].plan_row_label(&root, Language::Korean);
        let text = planned.changes[0].describe(&root, Language::Korean);
        assert!(label.contains("덮어쓰기"), "{label}");
        assert!(text.contains("앱 휴지통에 보관"), "{text}");
        assert_eq!(
            destination_checks(),
            0,
            "drawing the row read the destination again"
        );
    }
}
