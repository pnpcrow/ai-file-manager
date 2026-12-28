//! File changes the model asks for as a JSON action plan, checked and run by the app.
//!
//! The model answers with `{"summary": "…", "actions": [ … ]}`, each action one of
//! `mkdir`, `move`, `rename`, `copy` and `trash`, every path relative to the working
//! folder. [`check`] reads the plan without touching anything: each path is refused
//! when it is absolute, has a drive letter, `.` or `..`, a reserved Windows name
//! (`CON`, `NUL`, …), a name ending in a dot or space, or a character Windows does not
//! allow. The whole plan is then played on a model of the folder, in order: a source
//! has to be there and not be a link, a destination must not be (nothing is
//! overwritten), names that differ only in case are refused, and the number of actions
//! and the bytes copied are capped. Any problem refuses the whole plan. The user
//! approves the change list, bound to [`Checked::hash`] and the folder; [`execute`]
//! then checks every path again right before each step and keeps a journal, so a
//! failure rolls back what was done. Nothing is deleted: `trash` moves into the run's
//! folder, and file contents are never edited.

use std::collections::HashMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use unicode_general_category::{get_general_category, GeneralCategory};
use unicode_normalization::UnicodeNormalization;

use crate::config::Language;
use crate::script_runs::{self, Entry, RunLog};
use crate::script_safety::{within, Change, ChangeKind};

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

/// The most actions one plan may have.
pub const MAX_ACTIONS: usize = 200;
/// The most bytes the copies of one plan may write.
pub const COPY_LIMIT: u64 = 1 << 30;
/// The most files and folders the copies of one plan may make.
pub const COPY_ENTRY_LIMIT: usize = 10_000;
/// The longest answer read as a plan.
pub const MAX_TEXT: usize = 256 * 1024;
/// The most parts a path may have.
pub const MAX_DEPTH: usize = 32;
/// The longest path, in bytes.
pub const MAX_PATH_BYTES: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionPlan {
    /// What the plan does, in the model's words (shown, never run).
    #[serde(default)]
    pub summary: String,
    pub actions: Vec<Action>,
}

/// One file operation. Paths are relative to the working folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "lowercase", deny_unknown_fields)]
pub enum Action {
    /// Makes a folder, and the folders above it that are missing.
    Mkdir { path: String },
    /// Moves a file or folder to the path `to` (not into the folder `to`).
    Move { from: String, to: String },
    /// Gives a file or folder the new name `name` in the same folder.
    Rename { path: String, name: String },
    /// Copies a file or folder to the path `to`.
    Copy { from: String, to: String },
    /// Moves a file or folder to the app trash (undo brings it back).
    Trash { path: String },
}

/// Why a plan may not run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    NotJson(String),
    TooLong,
    NoActions,
    TooManyActions(usize),
    Empty,
    Absolute(String),
    Drive(String),
    DotPart(String),
    Reserved(String),
    EndsInDotOrSpace(String),
    BadChar(String),
    PathTooLong(String),
    /// A new name with a folder in it.
    BadName(String),
    Missing(String),
    Link(String),
    /// A copy source (or something in it) that is neither a file nor a folder: a FIFO,
    /// a socket or a device. Reading one could wait forever (#27).
    Special(String),
    /// Something is already at the destination: nothing is overwritten.
    Exists(String),
    /// Two names that differ only in case (or Unicode form).
    CaseClash(String, String),
    NotAFolder(String),
    IntoItself(String),
    SameName(String),
    CopyTooBig,
    CopyTooMany,
    Unreadable(String, String),
    /// The working folder cannot be resolved.
    NoFolder(String),
    /// The run's trash would be on another drive than the working folder.
    TrashOtherDrive(String),
}

impl Why {
    pub fn message(&self, lang: Language) -> String {
        match self {
            Self::NotJson(e) => say!(
                lang,
                [
                    "JSON 작업 계획으로 읽을 수 없습니다: {e}",
                    "Not a JSON action plan: {e}",
                    "JSON の作業計画として読めません: {e}",
                    "无法作为 JSON 操作计划读取: {e}",
                    "No se puede leer como un plan de acciones JSON: {e}",
                    "Kein JSON-Aktionsplan: {e}",
                ]
            ),
            Self::TooLong => lang
                .pick([
                    "답이 너무 깁니다",
                    "The answer is too long",
                    "答えが長すぎます",
                    "回答过长",
                    "La respuesta es demasiado larga",
                    "Die Antwort ist zu lang",
                ])
                .to_string(),
            Self::NoActions => lang
                .pick([
                    "할 작업이 없습니다",
                    "The plan has no actions",
                    "行う作業がありません",
                    "计划里没有操作",
                    "El plan no tiene acciones",
                    "Der Plan enthält keine Aktionen",
                ])
                .to_string(),
            Self::TooManyActions(n) => say!(
                lang,
                [
                    "작업이 {n}개로 너무 많습니다 (최대 {MAX_ACTIONS}개)",
                    "{n} actions are too many (at most {MAX_ACTIONS})",
                    "作業が {n} 件で多すぎます（最大 {MAX_ACTIONS} 件）",
                    "操作有 {n} 个，太多了（最多 {MAX_ACTIONS} 个）",
                    "Hay demasiadas acciones ({n}; como máximo {MAX_ACTIONS})",
                    "{n} Aktionen sind zu viele (höchstens {MAX_ACTIONS})",
                ]
            ),
            Self::Empty => lang
                .pick([
                    "경로가 비어 있습니다",
                    "A path is empty",
                    "パスが空です",
                    "路径为空",
                    "Hay una ruta vacía",
                    "Ein Pfad ist leer",
                ])
                .to_string(),
            Self::Absolute(p) => say!(
                lang,
                [
                    "절대 경로는 쓸 수 없습니다. 작업 폴더 기준 경로를 써 주세요: {p}",
                    "Absolute paths are not allowed; use a path relative to the working folder: {p}",
                    "絶対パスは使えません。作業フォルダーからの相対パスを書いてください: {p}",
                    "不能使用绝对路径。请写相对于工作文件夹的路径: {p}",
                    "No se permiten rutas absolutas; use una ruta relativa a la carpeta de trabajo: {p}",
                    "Absolute Pfade sind nicht erlaubt; verwenden Sie einen Pfad relativ zum Arbeitsordner: {p}",
                ]
            ),
            Self::Drive(p) => say!(
                lang,
                [
                    "드라이브 문자나 ':'는 쓸 수 없습니다: {p}",
                    "Drive letters and ':' are not allowed: {p}",
                    "ドライブ文字や ':' は使えません: {p}",
                    "不能使用盘符或 ':' : {p}",
                    "No se permiten letras de unidad ni ':': {p}",
                    "Laufwerksbuchstaben und ':' sind nicht erlaubt: {p}",
                ]
            ),
            Self::DotPart(p) => say!(
                lang,
                [
                    "'.'이나 '..' 경로는 쓸 수 없습니다: {p}",
                    "'.' and '..' parts are not allowed: {p}",
                    "'.' や '..' を含むパスは使えません: {p}",
                    "不能使用含 '.' 或 '..' 的路径: {p}",
                    "No se permiten las partes '.' ni '..': {p}",
                    "Die Bestandteile '.' und '..' sind nicht erlaubt: {p}",
                ]
            ),
            Self::Reserved(p) => say!(
                lang,
                [
                    "Windows 예약 이름(CON, NUL, COM1 등)은 쓸 수 없습니다: {p}",
                    "Reserved Windows names (CON, NUL, COM1, …) are not allowed: {p}",
                    "Windows の予約名（CON、NUL、COM1 など）は使えません: {p}",
                    "不能使用 Windows 保留名（CON、NUL、COM1 等）: {p}",
                    "No se permiten los nombres reservados de Windows (CON, NUL, COM1, …): {p}",
                    "Reservierte Windows-Namen (CON, NUL, COM1, …) sind nicht erlaubt: {p}",
                ]
            ),
            Self::EndsInDotOrSpace(p) => say!(
                lang,
                [
                    "이름이 점이나 공백으로 끝나거나 공백으로 시작합니다: {p}",
                    "A name ends in a dot or space, or starts with a space: {p}",
                    "名前が点や空白で終わるか、空白で始まっています: {p}",
                    "名称以点或空格结尾，或以空格开头: {p}",
                    "Un nombre termina en punto o espacio, o empieza por un espacio: {p}",
                    "Ein Name endet mit einem Punkt oder Leerzeichen oder beginnt mit einem Leerzeichen: {p}",
                ]
            ),
            Self::BadChar(p) => say!(
                lang,
                [
                    "파일 이름에 쓸 수 없는 문자(< > \" | ? *, 제어 문자, 보이지 않는 문자, 일반 공백이 아닌 공백 등)가 있습니다: {p}",
                    "A character file names cannot have (< > \" | ? *, control characters, invisible characters, spaces other than the plain one, …): {p}",
                    "ファイル名に使えない文字（< > \" | ? *、制御文字、見えない文字、普通の空白以外の空白など）があります: {p}",
                    "文件名含有不能使用的字符（< > \" | ? *、控制字符、不可见字符、普通空格以外的空白等）: {p}",
                    "Hay un carácter que los nombres de archivo no pueden tener (< > \" | ? *, caracteres de control, caracteres invisibles, espacios que no son el espacio normal, …): {p}",
                    "Ein Zeichen, das Dateinamen nicht haben dürfen (< > \" | ? *, Steuerzeichen, unsichtbare Zeichen, andere Leerzeichen als das normale, …): {p}",
                ]
            ),
            Self::PathTooLong(p) => say!(
                lang,
                [
                    "경로가 너무 길거나 깊습니다: {p}",
                    "The path is too long or too deep: {p}",
                    "パスが長すぎるか、深すぎます: {p}",
                    "路径过长或过深: {p}",
                    "La ruta es demasiado larga o demasiado profunda: {p}",
                    "Der Pfad ist zu lang oder zu tief: {p}",
                ]
            ),
            Self::BadName(n) => say!(
                lang,
                [
                    "새 이름에는 폴더를 넣을 수 없습니다 (옮기려면 move): {n}",
                    "A new name cannot hold a folder (use move to move it): {n}",
                    "新しい名前にフォルダーは入れられません（移すなら move）: {n}",
                    "新名称里不能包含文件夹（要移动请用 move）: {n}",
                    "Un nombre nuevo no puede contener una carpeta (use move para moverla): {n}",
                    "Ein neuer Name darf keinen Ordner enthalten (zum Verschieben move verwenden): {n}",
                ]
            ),
            Self::Missing(p) => say!(
                lang,
                [
                    "그 단계에 없는 파일이나 폴더입니다: {p}",
                    "Not there at that step: {p}",
                    "その段階にはないファイルまたはフォルダーです: {p}",
                    "在该步骤不存在此文件或文件夹: {p}",
                    "No está en ese paso: {p}",
                    "In diesem Schritt nicht vorhanden: {p}",
                ]
            ),
            Self::Link(p) => say!(
                lang,
                [
                    "링크(심볼릭 링크·정션)는 따라가지도, 바꾸지도 않습니다: {p}",
                    "Links (symlinks, junctions) are neither followed nor changed: {p}",
                    "リンク（シンボリックリンク・ジャンクション）はたどりもせず、変更もしません: {p}",
                    "链接（符号链接、联接）既不会跟随，也不会更改: {p}",
                    "Los enlaces (enlaces simbólicos, uniones) ni se siguen ni se cambian: {p}",
                    "Links (symbolische Links, Junctions) werden weder gefolgt noch geändert: {p}",
                ]
            ),
            Self::Special(p) => say!(
                lang,
                [
                    "일반 파일이나 폴더가 아닌 것(파이프·소켓·장치 파일)은 복사하지 않습니다: {p}",
                    "Only files and folders are copied, not pipes, sockets or device files: {p}",
                    "通常のファイルやフォルダー以外（パイプ・ソケット・デバイスファイル）はコピーしません: {p}",
                    "只复制普通文件和文件夹，不复制管道、套接字或设备文件: {p}",
                    "Solo se copian archivos y carpetas, no tuberías, sockets ni archivos de dispositivo: {p}",
                    "Es werden nur Dateien und Ordner kopiert, keine Pipes, Sockets oder Gerätedateien: {p}",
                ]
            ),
            Self::Exists(p) => say!(
                lang,
                [
                    "이미 있는 곳에는 덮어쓰지 않습니다. 계획 전체를 실행하지 않습니다: {p}",
                    "Something is already there and is not overwritten; the whole plan does not run: {p}",
                    "すでに何かがある場所には上書きしません。計画全体を実行しません: {p}",
                    "已有内容的位置不会覆盖。整个计划不会执行: {p}",
                    "Ya hay algo ahí y no se sobrescribe; el plan completo no se ejecuta: {p}",
                    "Dort ist bereits etwas und es wird nicht überschrieben; der gesamte Plan wird nicht ausgeführt: {p}",
                ]
            ),
            Self::CaseClash(a, b) => say!(
                lang,
                [
                    "대소문자만 다른 이름은 같은 파일일 수 있어 쓸 수 없습니다: {a}, {b}",
                    "Names that differ only in case may be one file, so they are refused: {a}, {b}",
                    "大文字と小文字だけが違う名前は同じファイルかもしれないので使えません: {a}, {b}",
                    "仅大小写不同的名称可能是同一文件，因此不能使用: {a}, {b}",
                    "Los nombres que solo difieren en mayúsculas y minúsculas pueden ser un mismo archivo, así que se rechazan: {a}, {b}",
                    "Namen, die sich nur in der Groß- und Kleinschreibung unterscheiden, können dieselbe Datei sein und werden daher abgelehnt: {a}, {b}",
                ]
            ),
            Self::NotAFolder(p) => say!(
                lang,
                [
                    "그 단계에 폴더가 아닙니다: {p}",
                    "Not a folder at that step: {p}",
                    "その段階ではフォルダーではありません: {p}",
                    "在该步骤不是文件夹: {p}",
                    "No es una carpeta en ese paso: {p}",
                    "In diesem Schritt kein Ordner: {p}",
                ]
            ),
            Self::IntoItself(p) => say!(
                lang,
                [
                    "폴더를 그 안으로 옮기거나 복사할 수 없습니다: {p}",
                    "A folder cannot go into itself: {p}",
                    "フォルダーをその中へ移動またはコピーできません: {p}",
                    "不能把文件夹移入或复制到自身内部: {p}",
                    "Una carpeta no puede meterse dentro de sí misma: {p}",
                    "Ein Ordner kann nicht in sich selbst verschoben werden: {p}",
                ]
            ),
            Self::SameName(p) => say!(
                lang,
                [
                    "이름이 그대로입니다: {p}",
                    "The name does not change: {p}",
                    "名前が変わっていません: {p}",
                    "名称没有变化: {p}",
                    "El nombre no cambia: {p}",
                    "Der Name ändert sich nicht: {p}",
                ]
            ),
            Self::CopyTooBig => lang
                .pick([
                    "복사할 크기가 1 GiB를 넘습니다",
                    "The copies are larger than 1 GiB",
                    "コピーするサイズが 1 GiB を超えます",
                    "要复制的大小超过 1 GiB",
                    "Las copias superan 1 GiB",
                    "Die Kopien sind größer als 1 GiB",
                ])
                .to_string(),
            Self::CopyTooMany => say!(
                lang,
                [
                    "복사할 파일과 폴더가 {COPY_ENTRY_LIMIT}개를 넘습니다",
                    "The copies hold more than {COPY_ENTRY_LIMIT} files and folders",
                    "コピーするファイルとフォルダーが {COPY_ENTRY_LIMIT} 件を超えます",
                    "要复制的文件和文件夹超过 {COPY_ENTRY_LIMIT} 个",
                    "Las copias contienen más de {COPY_ENTRY_LIMIT} archivos y carpetas",
                    "Die Kopien enthalten mehr als {COPY_ENTRY_LIMIT} Dateien und Ordner",
                ]
            ),
            Self::Unreadable(p, e) => say!(
                lang,
                [
                    "읽을 수 없습니다: {p} ({e})",
                    "Cannot be read: {p} ({e})",
                    "読めません: {p} ({e})",
                    "无法读取: {p} ({e})",
                    "No se puede leer: {p} ({e})",
                    "Kann nicht gelesen werden: {p} ({e})",
                ]
            ),
            Self::NoFolder(e) => say!(
                lang,
                [
                    "작업 폴더를 찾을 수 없습니다: {e}",
                    "The working folder cannot be found: {e}",
                    "作業フォルダーが見つかりません: {e}",
                    "找不到工作文件夹: {e}",
                    "No se encuentra la carpeta de trabajo: {e}",
                    "Der Arbeitsordner wurde nicht gefunden: {e}",
                ]
            ),
            Self::TrashOtherDrive(p) => say!(
                lang,
                [
                    "앱 데이터 폴더가 작업 폴더와 다른 드라이브에 있어 휴지통으로 옮길 수 없습니다. 휴지통 이동은 같은 드라이브 안에서만 합니다. trash를 빼거나 앱 데이터 폴더를 같은 드라이브에 두세요: {p}",
                    "The app data folder is on another drive than the working folder, so nothing can go to the trash: the trash only moves within one drive. Leave out trash, or keep the app data folder on the same drive: {p}",
                    "アプリのデータフォルダーが作業フォルダーと別のドライブにあるため、ゴミ箱へ移せません。ゴミ箱への移動は同じドライブ内だけです。trash を外すか、アプリのデータフォルダーを同じドライブに置いてください: {p}",
                    "应用数据文件夹与工作文件夹不在同一驱动器上，因此无法移入回收站。移入回收站只在同一驱动器内进行。请去掉 trash，或把应用数据文件夹放在同一驱动器上: {p}",
                    "La carpeta de datos de la aplicación está en otra unidad que la carpeta de trabajo, así que nada puede ir a la papelera: la papelera solo mueve dentro de una unidad. Quite trash o deje la carpeta de datos de la aplicación en la misma unidad: {p}",
                    "Der App-Datenordner liegt auf einem anderen Laufwerk als der Arbeitsordner, daher kann nichts in den Papierkorb verschoben werden: der Papierkorb verschiebt nur innerhalb eines Laufwerks. Lassen Sie trash weg oder legen Sie den App-Datenordner auf dasselbe Laufwerk: {p}",
                ]
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// 1-based action, if one action is at fault.
    pub action: Option<usize>,
    pub why: Why,
}

impl Problem {
    pub fn message(&self, lang: Language) -> String {
        let why = self.why.message(lang);
        match self.action {
            Some(n) => say!(
                lang,
                [
                    "{n}번째 작업: {}",
                    "Action {n}: {}",
                    "{n} 番目の作業: {}",
                    "第 {n} 个操作: {}",
                    "Acción {n}: {}",
                    "Aktion {n}: {}",
                ],
                why,
            ),
            None => why,
        }
    }
}

/// A path relative to the working folder, one name per part.
pub type Rel = Vec<String>;

/// One step the app takes. A `mkdir` of a deep path is one step per new folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    /// 0-based action it comes from.
    pub action: usize,
    pub kind: ChangeKind,
    pub from: Option<Rel>,
    pub to: Rel,
    /// It makes, moves, copies or trashes a folder (not a file). Part of what the user
    /// approves: if a file became a folder since, the list differs and is asked again.
    pub dir: bool,
    /// The destination already existed when the plan was checked. Display only.
    pub replaces: bool,
}

/// What [`check`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checked {
    pub plan: Option<ActionPlan>,
    /// The working folder, resolved.
    pub root: PathBuf,
    pub steps: Vec<Step>,
    pub problems: Vec<Problem>,
    /// sha256 of the plan and the folder: what an approval is for.
    pub hash: [u8; 32],
    pub copy_bytes: u64,
    /// Files copied without their permission to run: a copy keeps read and write only.
    pub exec_dropped: Vec<String>,
    /// The plan makes folders or copies while the run's folder is on another drive:
    /// undo cannot take those back, since it only renames within one drive.
    pub new_items_stay: bool,
}

impl Checked {
    /// No reason stands against running it.
    pub fn can_run(&self) -> bool {
        self.problems.is_empty() && !self.steps.is_empty()
    }

    /// Information for the review that is not a reason against running it.
    pub fn notes(&self, lang: Language) -> Vec<String> {
        let stay = self.new_items_stay.then(|| {
            lang.pick([
                "⚠ 새로 만든 항목(폴더·복사본)이 앱 데이터와 다른 드라이브(또는 마운트된 폴더)에 생겨 되돌릴 수 없습니다. 되돌리기에서 건너뛰며, 필요하면 직접 지워야 합니다.",
                "⚠ New items (folders, copies) land on another drive (or a mounted folder) than the app data folder, so they cannot be undone. Undo skips them; remove them yourself if needed.",
                "⚠ 新しくできた項目（フォルダー・コピー）がアプリデータと別のドライブ（またはマウントされたフォルダー）にできるため、元に戻せません。元に戻すときは飛ばし、必要なら自分で削除してください。",
                "⚠ 新建的项目（文件夹、副本）落在与应用数据不同的驱动器（或已挂载的文件夹）上，因此无法撤销。撤销时会跳过它们，必要时请自行删除。",
                "⚠ Los elementos nuevos (carpetas, copias) quedan en otra unidad (o una carpeta montada) distinta de la carpeta de datos de la aplicación, así que no se pueden deshacer. Deshacer los omite; elimínelos usted si hace falta.",
                "⚠ Neue Elemente (Ordner, Kopien) landen auf einem anderen Laufwerk (oder einem eingebundenen Ordner) als der App-Datenordner und können daher nicht rückgängig gemacht werden. Rückgängig überspringt sie; löschen Sie sie bei Bedarf selbst.",
            ])
            .to_string()
        });
        stay.into_iter()
            .chain(self.exec_dropped.iter().map(|p| {
                say!(
                    lang,
                    [
                        "ℹ 실행 권한 제거됨: {p} (복사본은 읽기·쓰기 권한만 유지)",
                        "ℹ Execute permission removed: {p} (the copy keeps read and write only)",
                        "ℹ 実行権限を外しました: {p}（コピーは読み書き権限だけ残します）",
                        "ℹ 已去掉执行权限: {p}（副本只保留读写权限）",
                        "ℹ Permiso de ejecución quitado: {p} (la copia conserva solo lectura y escritura)",
                        "ℹ Ausführungsrecht entfernt: {p} (die Kopie behält nur Lesen und Schreiben)",
                    ]
                )
            }))
            .collect()
    }

    /// The steps as the change list the user approves.
    pub fn changes(&self) -> Vec<Change> {
        self.steps
            .iter()
            .map(|s| Change {
                line: s.action + 1,
                kind: s.kind,
                from: s.from.as_ref().map(|f| join(&self.root, f)),
                to: join(&self.root, &s.to),
                replaces: s.replaces,
            })
            .collect()
    }
}

fn join(root: &Path, rel: &[String]) -> PathBuf {
    let mut p = root.to_path_buf();
    p.extend(rel);
    p
}

fn shown(rel: &[String]) -> String {
    rel.join("/")
}

/// The JSON object in a model answer: the text itself, or from its first `{` to its
/// last `}` (a model may still wrap it in words or fences).
fn json_part(text: &str) -> &str {
    let t = text.trim();
    match (t.find('{'), t.rfind('}')) {
        (Some(a), Some(b)) if a < b => &t[a..=b],
        _ => t,
    }
}

/// Reads `text` as an action plan.
pub fn parse(text: &str) -> Result<ActionPlan, Why> {
    if text.len() > MAX_TEXT {
        return Err(Why::TooLong);
    }
    serde_json::from_str(json_part(text)).map_err(|e| Why::NotJson(e.to_string()))
}

/// Windows device names, with or without an extension (`NUL.txt` too).
fn is_reserved(part: &str) -> bool {
    let stem = part
        .split('.')
        .next()
        .unwrap_or(part)
        .trim_end()
        .to_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return true;
    }
    let mut chars = stem.chars();
    let head: String = chars.by_ref().take(3).collect();
    let tail: Vec<char> = chars.collect();
    (head == "COM" || head == "LPT")
        && tail.len() == 1
        && (tail[0].is_ascii_digit() || matches!(tail[0], '¹' | '²' | '³'))
}

/// Characters that make a name show as something else or as nothing: format
/// characters (bidi controls, zero-width spaces and joiners, ...) and every space
/// but the plain one (no-break, ideographic, line and paragraph separators, ...).
fn is_hidden(c: char) -> bool {
    c != ' '
        && matches!(
            get_general_category(c),
            GeneralCategory::Format
                | GeneralCategory::SpaceSeparator
                | GeneralCategory::LineSeparator
                | GeneralCategory::ParagraphSeparator
        )
}

/// `raw` as the parts of a path inside the working folder.
pub fn rel_path(raw: &str) -> Result<Rel, Why> {
    let p = || raw.to_string();
    if raw.is_empty() {
        return Err(Why::Empty);
    }
    if raw.len() > MAX_PATH_BYTES {
        return Err(Why::PathTooLong(p()));
    }
    let b = raw.as_bytes();
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return Err(Why::Drive(p()));
    }
    if raw.starts_with(['/', '\\']) {
        return Err(Why::Absolute(p()));
    }
    if raw.contains(':') {
        return Err(Why::Drive(p()));
    }
    if raw
        .chars()
        .any(|c| c.is_control() || is_hidden(c) || "<>\"|?*".contains(c))
    {
        return Err(Why::BadChar(p()));
    }
    let body = raw
        .strip_suffix('/')
        .or_else(|| raw.strip_suffix('\\'))
        .unwrap_or(raw);
    let parts: Vec<&str> = body.split(['/', '\\']).collect();
    if parts.len() > MAX_DEPTH {
        return Err(Why::PathTooLong(p()));
    }
    for part in &parts {
        if part.is_empty() {
            return Err(Why::Empty);
        }
        if *part == "." || *part == ".." {
            return Err(Why::DotPart(p()));
        }
        if part.ends_with(['.', ' ']) || part.starts_with(' ') {
            return Err(Why::EndsInDotOrSpace(p()));
        }
        if part.len() > 255 {
            return Err(Why::PathTooLong(p()));
        }
        if is_reserved(part) {
            return Err(Why::Reserved(p()));
        }
    }
    Ok(parts.iter().map(|s| s.to_string()).collect())
}

/// A name as case-insensitive file systems may see it: lower-cased (as macOS and most
/// others fold), and upper-cased one character at a time (as NTFS does, where `σ` and
/// `ς` are one name). Two names are one when either form is.
fn folds(name: &str) -> [String; 2] {
    let nfc: String = name.nfc().collect();
    let upper = nfc
        .chars()
        .map(|c| {
            let mut u = c.to_uppercase();
            match (u.next(), u.next()) {
                (Some(one), None) => one,
                // NTFS keeps a letter whose capital is two letters (`ß`).
                _ => c,
            }
        })
        .collect();
    [nfc.to_lowercase(), upper]
}

fn same_name(a: &str, b: &str) -> bool {
    let (a, b) = (folds(a), folds(b));
    a[0] == b[0] || a[1] == b[1]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    File,
    Dir,
    Link,
}

/// What the plan did so far, in order.
enum Event {
    /// The path and what is inside it went away (moved or trashed).
    Gone(Rel),
    /// A new, empty folder.
    Dir(Rel),
    /// What was at the second path (just before this event) is now at the first.
    From(Rel, Rel),
}

/// Where a path's content comes from at some point of the plan.
enum Place {
    Disk(Rel),
    NewDir,
    Absent,
}

struct Sim<'a> {
    root: &'a Path,
    limits: Limits,
    events: Vec<Event>,
    names: HashMap<PathBuf, Result<Vec<String>, String>>,
    /// Files a copy reads that may run (see [`Checked::exec_dropped`]).
    exec: Vec<String>,
}

impl Sim<'_> {
    fn place(&self, p: &[String], upto: usize) -> Place {
        for i in (0..upto).rev() {
            match &self.events[i] {
                Event::Gone(q) if p.starts_with(q) => return Place::Absent,
                Event::Dir(q) if p == q.as_slice() => return Place::NewDir,
                Event::Dir(q) if p.starts_with(q) => return Place::Absent,
                Event::From(q, src) if p.starts_with(q) => {
                    let mut s = src.clone();
                    s.extend_from_slice(&p[q.len()..]);
                    return self.place(&s, i);
                }
                _ => {}
            }
        }
        Place::Disk(p.to_vec())
    }

    /// The names in `dir` on disk.
    fn names(&mut self, dir: &Path) -> Result<&Vec<String>, String> {
        let entry = self.names.entry(dir.to_path_buf()).or_insert_with(|| {
            fs::read_dir(dir)
                .and_then(|it| {
                    it.map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
                        .collect()
                })
                .map_err(|e| e.to_string())
        });
        entry.as_ref().map_err(|e| e.clone())
    }

    /// What is at `rel` on disk now. A name is there only when written exactly so: on
    /// a case-insensitive disk `A.txt` does not find `a.txt`.
    fn disk(&mut self, rel: &[String]) -> Result<Option<Kind>, Why> {
        let mut cur = self.root.to_path_buf();
        for (i, part) in rel.iter().enumerate() {
            let listed = self
                .names(&cur)
                .map_err(|e| Why::Unreadable(shown(&rel[..i]), e))?
                .contains(part);
            if !listed {
                return Ok(None);
            }
            cur.push(part);
            let meta = match fs::symlink_metadata(&cur) {
                Ok(m) => m,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(e) => return Err(Why::Unreadable(shown(&rel[..=i]), e.to_string())),
            };
            if meta.file_type().is_symlink() {
                return Ok(Some(Kind::Link));
            }
            if i + 1 < rel.len() && !meta.is_dir() {
                return Ok(None);
            }
            if i + 1 == rel.len() {
                return Ok(Some(if meta.is_dir() { Kind::Dir } else { Kind::File }));
            }
        }
        Ok(Some(Kind::Dir))
    }

    /// What is at `p` after the events so far.
    fn kind(&mut self, p: &[String]) -> Result<Option<Kind>, Why> {
        match self.place(p, self.events.len()) {
            Place::Absent => Ok(None),
            Place::NewDir => Ok(Some(Kind::Dir)),
            Place::Disk(r) => self.disk(&r),
        }
    }

    /// `p` names a file or folder that is there now.
    fn source(&mut self, p: &[String]) -> Result<Kind, Why> {
        match self.kind(p)? {
            None => Err(Why::Missing(shown(p))),
            Some(Kind::Link) => Err(Why::Link(shown(p))),
            Some(k) => Ok(k),
        }
    }

    /// Nothing is at `p` and its folder is there: something may be put at `p`.
    fn free(&mut self, p: &[String]) -> Result<(), Why> {
        let parent = &p[..p.len() - 1];
        match self.kind(parent)? {
            Some(Kind::Dir) => {}
            Some(Kind::Link) => return Err(Why::Link(shown(parent))),
            _ => return Err(Why::NotAFolder(shown(parent))),
        }
        match self.kind(p)? {
            None => {}
            Some(Kind::Link) => return Err(Why::Link(shown(p))),
            Some(_) => return Err(Why::Exists(shown(p))),
        }
        // A name on disk that differs only in case is the same file on Windows and
        // macOS: refused everywhere.
        if let Place::Disk(dir) = self.place(parent, self.events.len()) {
            let last = &p[p.len() - 1];
            let at = join(self.root, &dir);
            let names = self
                .names(&at)
                .map_err(|e| Why::Unreadable(shown(parent), e))?;
            if let Some(n) = names.iter().find(|n| *n != last && same_name(n, last)) {
                return Err(Why::CaseClash(shown(p), n.clone()));
            }
        }
        Ok(())
    }

    /// Adds what a copy of `p` writes to `bytes` and `entries`, refusing links: what
    /// is in it at this point of the plan, on disk and put there by earlier actions.
    fn copy_size(&mut self, p: &[String], bytes: &mut u64, entries: &mut usize) -> Result<(), Why> {
        let unreadable = |e: io::Error| Why::Unreadable(shown(p), e.to_string());
        let mut todo = vec![p.to_vec()];
        while let Some(at) = todo.pop() {
            *entries += 1;
            if *entries > self.limits.copy_entries {
                return Err(Why::CopyTooMany);
            }
            let mut names = std::collections::BTreeSet::new();
            match self.place(&at, self.events.len()) {
                Place::Absent => return Err(Why::Missing(shown(&at))),
                Place::NewDir => {}
                Place::Disk(r) => {
                    let disk = join(self.root, &r);
                    let meta = fs::symlink_metadata(&disk).map_err(unreadable)?;
                    if meta.file_type().is_symlink() {
                        return Err(Why::Link(disk.display().to_string()));
                    }
                    if !meta.is_dir() && !meta.is_file() {
                        return Err(Why::Special(shown(&at)));
                    }
                    if !meta.is_dir() {
                        #[cfg(unix)]
                        if std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 != 0
                        {
                            self.exec.push(shown(&at));
                        }
                        *bytes += meta.len();
                        if *bytes > self.limits.copy_bytes {
                            return Err(Why::CopyTooBig);
                        }
                        continue;
                    }
                    for e in fs::read_dir(&disk).map_err(unreadable)? {
                        let e = e.map_err(unreadable)?;
                        names.insert(e.file_name().to_string_lossy().into_owned());
                    }
                }
            }
            // What earlier actions put inside it.
            for ev in &self.events {
                if let Event::Dir(q) | Event::From(q, _) = ev {
                    if q.len() > at.len() && q.starts_with(&at) {
                        names.insert(q[at.len()].clone());
                    }
                }
            }
            for name in names {
                let mut child = at.clone();
                child.push(name);
                let there = match self.place(&child, self.events.len()) {
                    Place::Absent => false,
                    Place::NewDir => true,
                    Place::Disk(r) => fs::symlink_metadata(join(self.root, &r)).is_ok(),
                };
                if there {
                    todo.push(child);
                }
            }
        }
        Ok(())
    }
}

/// The paths an action names, checked one by one.
fn paths_of(a: &Action) -> Result<(Option<Rel>, Rel), Why> {
    Ok(match a {
        Action::Mkdir { path } | Action::Trash { path } => (None, rel_path(path)?),
        Action::Move { from, to } | Action::Copy { from, to } => {
            (Some(rel_path(from)?), rel_path(to)?)
        }
        Action::Rename { path, name } => {
            let from = rel_path(path)?;
            let new = rel_path(name)?;
            if new.len() != 1 {
                return Err(Why::BadName(name.clone()));
            }
            let mut to = from.clone();
            *to.last_mut().expect("a path has a part") = new[0].clone();
            if to == from {
                return Err(Why::SameName(path.clone()));
            }
            (Some(from), to)
        }
    })
}

/// The caps [`check`] holds a plan to.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub actions: usize,
    pub copy_bytes: u64,
    pub copy_entries: usize,
}

pub const LIMITS: Limits = Limits {
    actions: MAX_ACTIONS,
    copy_bytes: COPY_LIMIT,
    copy_entries: COPY_ENTRY_LIMIT,
};

/// Plays `text`'s plan on a model of `root` and lists its steps and problems.
pub fn check(text: &str, root: &Path) -> Checked {
    check_with(text, root, LIMITS)
}

/// [`check`] for a run kept under `runs_root`: a trash step is refused when the
/// run's trash would be on another drive, where only a copy and remove could move it.
pub fn check_in(text: &str, root: &Path, runs_root: Option<&Path>) -> Checked {
    let mut c = check(text, root);
    let Some(runs) = runs_root else {
        return c;
    };
    // Where each new item goes, not only the working folder: a folder mounted inside
    // it is another drive too.
    c.new_items_stay = c.steps.iter().any(|s| {
        matches!(s.kind, ChangeKind::CreateDir | ChangeKind::Copy)
            && !script_runs::same_volume(&join(&c.root, &s.to), runs)
    });
    if !script_runs::same_volume(&c.root, runs) {
        let refused = c.steps.iter().filter(|s| s.kind == ChangeKind::Delete);
        let refused: Vec<Problem> = refused
            .map(|s| Problem {
                action: Some(s.action + 1),
                why: Why::TrashOtherDrive(shown(&s.to)),
            })
            .collect();
        c.problems.extend(refused);
    }
    c
}

pub fn check_with(text: &str, root: &Path, limits: Limits) -> Checked {
    let mut out = Checked {
        plan: None,
        root: root.to_path_buf(),
        steps: Vec::new(),
        problems: Vec::new(),
        hash: [0; 32],
        copy_bytes: 0,
        exec_dropped: Vec::new(),
        new_items_stay: false,
    };
    let whole = |why| Problem { action: None, why };
    match dunce::canonicalize(root) {
        Ok(r) => out.root = r,
        Err(e) => out.problems.push(whole(Why::NoFolder(e.to_string()))),
    }
    let plan = match parse(text) {
        Ok(p) => p,
        Err(why) => {
            out.problems.push(whole(why));
            return out;
        }
    };
    let mut h = Sha256::new();
    h.update(serde_json::to_vec(&plan).unwrap_or_default());
    h.update([0]);
    h.update(out.root.to_string_lossy().as_bytes());
    out.hash = h.finalize().into();
    if plan.actions.is_empty() {
        out.problems.push(whole(Why::NoActions));
    }
    if plan.actions.len() > limits.actions {
        out.problems
            .push(whole(Why::TooManyActions(plan.actions.len())));
        out.plan = Some(plan);
        return out;
    }
    let root = out.root.clone();
    let mut sim = Sim {
        root: &root,
        events: Vec::new(),
        names: HashMap::new(),
        limits,
        exec: Vec::new(),
    };
    // Every folder and name the plan writes, by each of its folded forms.
    let mut spelled: [HashMap<Vec<String>, Rel>; 2] = [HashMap::new(), HashMap::new()];
    let (mut bytes, mut entries) = (0u64, 0usize);
    for (i, a) in plan.actions.iter().enumerate() {
        let r = paths_of(a).and_then(|(from, to)| {
            for p in from.iter().chain([&to]) {
                for n in 1..=p.len() {
                    let forms: Vec<[String; 2]> = p[..n].iter().map(|s| folds(s)).collect();
                    for (k, seen) in spelled.iter_mut().enumerate() {
                        let key: Vec<String> = forms.iter().map(|f| f[k].clone()).collect();
                        let had = seen.entry(key).or_insert_with(|| p[..n].to_vec());
                        if *had != p[..n] {
                            return Err(Why::CaseClash(shown(had), shown(&p[..n])));
                        }
                    }
                }
            }
            step(&mut sim, a, i, from, to, &mut bytes, &mut entries)
        });
        match r {
            Ok(steps) => out.steps.extend(steps),
            Err(why) => out.problems.push(Problem {
                action: Some(i + 1),
                why,
            }),
        }
    }
    out.copy_bytes = bytes;
    out.exec_dropped = sim.exec;
    out.plan = Some(plan);
    for step in &mut out.steps {
        let to = join(&out.root, &step.to);
        let from = step.from.as_ref().map(|f| join(&out.root, f));
        let mut change = Change {
            line: step.action + 1,
            kind: step.kind,
            from,
            to,
            replaces: false,
        };
        change.note_destination();
        step.replaces = change.replaces;
    }
    out
}

/// Plays one action; its steps.
fn step(
    sim: &mut Sim,
    a: &Action,
    i: usize,
    from: Option<Rel>,
    to: Rel,
    bytes: &mut u64,
    entries: &mut usize,
) -> Result<Vec<Step>, Why> {
    let one = |kind, from, k: Kind| {
        vec![Step {
            action: i,
            kind,
            from,
            to: to.clone(),
            dir: k == Kind::Dir,
            replaces: false,
        }]
    };
    match a {
        Action::Mkdir { .. } => {
            let mut steps = Vec::new();
            for n in 1..=to.len() {
                let p = &to[..n];
                match sim.kind(p)? {
                    Some(Kind::Dir) => continue,
                    Some(Kind::Link) => return Err(Why::Link(shown(p))),
                    Some(Kind::File) => return Err(Why::Exists(shown(p))),
                    None => {}
                }
                sim.free(p)?;
                sim.events.push(Event::Dir(p.to_vec()));
                steps.push(Step {
                    action: i,
                    kind: ChangeKind::CreateDir,
                    from: None,
                    to: p.to_vec(),
                    dir: true,
                    replaces: false,
                });
            }
            Ok(steps)
        }
        Action::Trash { .. } => {
            let k = sim.source(&to)?;
            sim.events.push(Event::Gone(to.clone()));
            Ok(one(ChangeKind::Delete, None, k))
        }
        Action::Move { .. } | Action::Rename { .. } | Action::Copy { .. } => {
            let from = from.expect("these name a source");
            let source = sim.source(&from)?;
            if to.starts_with(&from) {
                return Err(Why::IntoItself(shown(&from)));
            }
            sim.free(&to)?;
            let copy = matches!(a, Action::Copy { .. });
            if copy {
                sim.copy_size(&from, bytes, entries)?;
            }
            sim.events.push(Event::From(to.clone(), from.clone()));
            if !copy {
                sim.events.push(Event::Gone(from.clone()));
            }
            let k = if copy {
                ChangeKind::Copy
            } else {
                ChangeKind::Move
            };
            Ok(one(k, Some(from), source))
        }
    }
}

/// What [`execute`] did.
#[derive(Debug)]
pub struct Outcome {
    /// The run's folder: journal (`log.json`) and trash, for undo.
    pub run_dir: PathBuf,
    /// Steps done (and kept, when there was no error).
    pub done: usize,
    /// Why it stopped early; what it did was then rolled back.
    pub error: Option<String>,
    /// The rollback after an error.
    pub rolled_back: Option<script_runs::Undone>,
    pub log: RunLog,
}

/// `root/rel`, checked again right now: no part is a link, and its deepest existing
/// folder resolves inside `root`.
fn fresh(root: &Path, rel: &[String]) -> io::Result<PathBuf> {
    let mut cur = root.to_path_buf();
    let mut deepest = root.to_path_buf();
    for part in rel {
        cur.push(part);
        match fs::symlink_metadata(&cur) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(io::Error::other(format!("link: {}", cur.display())))
            }
            Ok(_) => deepest = cur.clone(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => break,
            Err(e) => return Err(e),
        }
    }
    let canon = dunce::canonicalize(&deepest)?;
    if !within(&canon, root) {
        return Err(io::Error::other(format!(
            "outside the working folder: {}",
            cur.display()
        )));
    }
    Ok(join(root, rel))
}

fn absent(p: &Path) -> io::Result<()> {
    match fs::symlink_metadata(p) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("already there: {}", p.display()),
        )),
    }
}

/// What the copies of one run may still write, and the stop request they check.
struct Copying<'a> {
    budget: u64,
    cancel: &'a AtomicBool,
    /// The run's random nonce, in its passing names.
    nonce: &'a str,
    /// How many more files and folders the run's copies may make (and journal).
    entries: usize,
}

/// How much of a file is copied between checks of the stop request.
const COPY_CHUNK: u64 = 8 << 20;

fn stopped() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "stopped")
}

/// `to` itself was already there when the copy began: nothing under it is the copy's.
#[derive(Debug)]
struct Taken(String);

impl std::fmt::Display for Taken {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "'{}' is already there", self.0)
    }
}

impl std::error::Error for Taken {}

/// The copies came to hold more files and folders than the check counted.
#[derive(Debug)]
struct TooMany;

impl std::fmt::Display for TooMany {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&Why::CopyTooMany.message(Language::English))
    }
}

impl std::error::Error for TooMany {}

fn is_taken(e: &io::Error) -> bool {
    e.get_ref().is_some_and(|i| i.is::<Taken>())
}

/// A step's error in words. The hidden passing name being someone else's is told
/// apart from the planned name being taken.
fn in_words(e: &io::Error, lang: Language) -> String {
    match e.get_ref().and_then(|i| i.downcast_ref::<Taken>()) {
        Some(Taken(name)) => say!(
            lang,
            [
                "복사할 때 잠시 쓰는 숨은 이름 '{name}'이 이미 있어 복사하지 않았습니다(이 프로그램이 만든 것이 아니라 그대로 두었습니다)",
                "the hidden name '{name}' the copy is written under first is already there, so nothing was copied (this program did not make it, so it was left alone)",
                "コピーの途中で使う隠し名前 '{name}' がすでにあり、コピーしませんでした（このプログラムが作ったものではないので、そのまま残しました）",
                "复制时临时使用的隐藏名称 '{name}' 已经存在，因此没有复制（不是本程序创建的，所以原样保留）",
                "el nombre oculto '{name}' bajo el que se escribe primero la copia ya existe, así que no se copió nada (este programa no lo creó, así que se dejó como estaba)",
                "der versteckte Name '{name}', unter dem die Kopie zuerst geschrieben wird, ist bereits vorhanden, daher wurde nichts kopiert (dieses Programm hat ihn nicht angelegt und ihn deshalb gelassen)",
            ]
        ),
        None if e.get_ref().is_some_and(|i| i.is::<TooMany>()) => Why::CopyTooMany.message(lang),
        None => script_runs::explain(e, lang),
    }
}

/// What a copy made, relative to its top (`""` is the top itself), in the order it
/// made them: each folder before what is in it, and each file with its length and
/// SHA-256.
type Made = Vec<(PathBuf, Option<(u64, String)>)>;

/// Copies `from` to `to`, which must not exist, refusing links, within the budget
/// and the count of files and folders. A stop request is checked before each file
/// and folder and between chunks. When `to` is there already, the error says so
/// ([`is_taken`]).
fn copy_new(from: &Path, to: &Path, cp: &mut Copying) -> io::Result<Made> {
    let mut made = Vec::new();
    copy_in(from, to, cp, Path::new(""), &mut made)?;
    Ok(made)
}

/// A file being written that keeps the SHA-256 of what went into it.
struct Hashed<'a> {
    to: &'a mut fs::File,
    h: Sha256,
}

impl io::Write for Hashed<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let n = self.to.write(b)?;
        self.h.update(&b[..n]);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.to.flush()
    }
}

fn copy_in(
    from: &Path,
    to: &Path,
    cp: &mut Copying,
    rel: &Path,
    made: &mut Made,
) -> io::Result<()> {
    let top = rel.as_os_str().is_empty();
    let taken = |e: io::Error| {
        if top && e.kind() == io::ErrorKind::AlreadyExists {
            let name = to.file_name().unwrap_or_default().to_string_lossy();
            io::Error::new(io::ErrorKind::AlreadyExists, Taken(name.into_owned()))
        } else {
            e
        }
    };
    if cp.cancel.load(Ordering::SeqCst) {
        return Err(stopped());
    }
    let meta = fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        return Err(io::Error::other(format!("link: {}", from.display())));
    }
    // Each one is journaled: the count stays within what the check allowed.
    if cp.entries == 0 {
        return Err(io::Error::other(TooMany));
    }
    cp.entries -= 1;
    if meta.is_dir() {
        fs::create_dir(to).map_err(taken)?;
        made.push((rel.to_path_buf(), None));
        for e in fs::read_dir(from)? {
            let e = e?;
            let name = e.file_name();
            copy_in(&e.path(), &to.join(&name), cp, &rel.join(&name), made)?;
        }
        return Ok(());
    }
    let mut src = open_file(from)?.take(cp.budget + 1);
    let mut dst = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(to)
        .map_err(taken)?;
    let mut dst = Hashed {
        to: &mut dst,
        h: Sha256::new(),
    };
    let mut n = 0;
    loop {
        let got = io::copy(&mut (&mut src).take(COPY_CHUNK), &mut dst)?;
        if got == 0 {
            break;
        }
        n += got;
        if cp.cancel.load(Ordering::SeqCst) {
            return Err(stopped());
        }
    }
    if n > cp.budget {
        return Err(io::Error::other("the copies are larger than 1 GiB"));
    }
    cp.budget -= n;
    made.push((rel.to_path_buf(), Some((n, hex::encode(dst.h.finalize())))));
    dst.to.set_permissions(kept(meta.permissions()))?;
    dst.to.sync_all()
}

/// The name a copy to `to` is written under until it is whole: in the same folder,
/// so the rename to `to` stays on one drive. It carries the run's id (its folder
/// name) and the run's random `nonce`, so one left behind is known to be the run's
/// and no one else's name is guessed.
fn part_name(to: &Path, run_dir: &Path, step: usize, nonce: &str) -> PathBuf {
    let run = run_dir.file_name().unwrap_or_default().to_string_lossy();
    to.with_file_name(format!(".aifm-copy-{run}-{step}-{nonce}.part"))
}

/// A random nonce for a run's passing names: 64 bits, from the system.
fn run_nonce() -> io::Result<String> {
    #[cfg(test)]
    if NO_RANDOM.with(|n| n.get()) {
        return Err(io::Error::other("no random numbers: test"));
    }
    let mut b = [0u8; script_runs::NONCE_HEX / 2];
    getrandom::getrandom(&mut b)
        .map_err(|e| io::Error::other(format!("no random numbers: {e}")))?;
    Ok(hex::encode(b))
}

/// Opens `p` for reading only if it is a plain file. A FIFO, socket or device put
/// there after the check is refused instead of read: on Unix the open does not wait
/// for a FIFO's writer, and the kind is checked on the opened file (#27).
fn open_file(p: &Path) -> io::Result<fs::File> {
    let mut o = fs::OpenOptions::new();
    o.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Reads of a plain file are not changed by it.
        o.custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW);
    }
    let f = o.open(p)?;
    if !f.metadata()?.is_file() {
        return Err(io::Error::other(format!(
            "not a file or folder (a pipe, socket or device): {}",
            p.display()
        )));
    }
    Ok(f)
}

/// SHA-256 of a file's contents, or of a folder's names, kinds and contents in name
/// order: a clue for finding a copy left by a crash, not a proof of anything.
fn tree_hash(p: &Path, cp: &Copying) -> io::Result<String> {
    fn feed(p: &Path, h: &mut Sha256, cp: &Copying, top: bool) -> io::Result<()> {
        if cp.cancel.load(Ordering::SeqCst) {
            return Err(stopped());
        }
        let meta = fs::symlink_metadata(p)?;
        if meta.file_type().is_symlink() {
            h.update(b"l");
        } else if meta.is_dir() {
            h.update(b"d");
            let mut names: Vec<_> = fs::read_dir(p)?
                .map(|e| e.map(|e| e.file_name()))
                .collect::<io::Result<_>>()?;
            names.sort();
            for name in names {
                let bytes = name.as_encoded_bytes();
                h.update((bytes.len() as u64).to_le_bytes());
                h.update(bytes);
                feed(&p.join(&name), h, cp, false)?;
            }
            h.update(b"e");
        } else {
            if !top {
                h.update(b"f");
                h.update(meta.len().to_le_bytes());
            }
            // In chunks, like a copy, so a stop is seen inside a large file too.
            let mut f = open_file(p)?;
            while io::copy(&mut (&mut f).take(COPY_CHUNK), h)? > 0 {
                if cp.cancel.load(Ordering::SeqCst) {
                    return Err(stopped());
                }
            }
        }
        Ok(())
    }
    let mut h = Sha256::new();
    feed(p, &mut h, cp, true)?;
    Ok(hex::encode(h.finalize()))
}

/// What a copy keeps of a file's permissions: reading and writing, never running it
/// (nor setuid, setgid or sticky), so a copy cannot make something new to run.
fn kept(p: fs::Permissions) -> fs::Permissions {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::Permissions::from_mode(p.mode() & 0o666)
    }
    #[cfg(not(unix))]
    {
        p
    }
}

#[cfg(all(test, target_os = "linux"))]
thread_local! {
    static RENAME_NEW_FALLBACK: std::cell::Cell<Option<i32>> = const { std::cell::Cell::new(None) };
    static CHECKED_RENAME_USED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The Linux `rename_new` path treats the flag as `ENOSYS` until cleared.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn force_rename_new_fallback(on: bool) {
    RENAME_NEW_FALLBACK.with(|slot| slot.set(on.then_some(libc::ENOSYS)));
}

/// The Linux `rename_new` path treats `errno` as the syscall result until cleared.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn force_rename_new_errno(errno: i32) {
    RENAME_NEW_FALLBACK.with(|slot| slot.set(Some(errno)));
}

/// Whether `checked_rename` ran since the last call. Linux tests use this to
/// see that the unsupported-flag fallback reserved the name instead.
#[cfg(all(test, target_os = "linux"))]
pub(crate) fn take_checked_rename_used() -> bool {
    CHECKED_RENAME_USED.with(|slot| slot.replace(false))
}

/// A rename that fails when something is at `to`, without a gap between the check
/// and the rename where the platform allows.
#[cfg(target_os = "linux")]
pub(crate) fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    #[cfg(test)]
    if !RENAME_HOOK_OFF.with(std::cell::Cell::get) {
        if let Some(errno) = RENAME_NEW_FALLBACK.with(std::cell::Cell::get) {
            return rename_new_result(from, to, io::Error::from_raw_os_error(errno));
        }
    }
    let f = CString::new(from.as_os_str().as_bytes())?;
    let t = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: two NUL-terminated paths that live across the call.
    // `RENAME_NOREPLACE` stays the flag. Zeroing it replaces an existing
    // file, which `an_existing_linkkept_file_is_not_overwritten` catches.
    // The flag inside `rename_exclusive` is a later call.
    let r = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            f.as_ptr(),
            libc::AT_FDCWD,
            t.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if r == 0 {
        return Ok(());
    }
    rename_new_result(from, to, io::Error::last_os_error())
}

/// macOS errno values for a missing exclusive rename. These are the macOS
/// numbers, so the mapping can be checked on any platform: 45 `ENOTSUP`,
/// 22 `EINVAL`, 102 `EOPNOTSUPP`, 78 `ENOSYS`.
#[cfg(any(test, target_os = "macos"))]
pub(crate) fn macos_reservation_errno(code: i32) -> bool {
    matches!(code, 45 | 22 | 102 | 78)
}

/// `EINVAL`, `ENOSYS` and `EOPNOTSUPP` mean the flag is missing. The name is
/// reserved first, then `rename` replaces only that reservation. A check
/// followed by `rename` would replace a file created in the gap.
#[cfg(target_os = "linux")]
fn rename_new_result(from: &Path, to: &Path, err: io::Error) -> io::Result<()> {
    match err.raw_os_error() {
        Some(libc::EINVAL) | Some(libc::ENOSYS) | Some(libc::EOPNOTSUPP) => {
            reserve_then_rename(from, to)
        }
        _ => Err(err),
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let f = CString::new(from.as_os_str().as_bytes())?;
    let t = CString::new(to.as_os_str().as_bytes())?;
    // SAFETY: two NUL-terminated paths that live across the call.
    let r = unsafe { libc::renamex_np(f.as_ptr(), t.as_ptr(), libc::RENAME_EXCL) };
    if r == 0 {
        return Ok(());
    }
    let e = io::Error::last_os_error();
    // SMB and exFAT can reject the exclusive flag. `EOPNOTSUPP` is 102 on
    // macOS and is the same kind of refusal. Reserving the name first is the
    // Linux fallback: a file created in the gap is not replaced.
    // `ENOSYS` is 78 on macOS, distinct from `ENOTSUP` (45) and `EOPNOTSUPP`
    // (102). A missing syscall is the same refusal as those three.
    match e.raw_os_error() {
        Some(code) if macos_reservation_errno(code) => reserve_then_rename(from, to),
        _ => Err(e),
    }
}

/// Paths this long (in UTF-16 units) go to `MoveFileExW` in the long form.
#[cfg(windows)]
const LONG_PATH: usize = 248;

/// `p` in the long form Windows takes past MAX_PATH: `\\?\C:\…` or
/// `\\?\UNC\server\share\…`. That form turns off Windows' clean-up of `/`, `.`, `..`,
/// empty parts and trailing dots or spaces, so only a path that needs none of it is
/// changed (plan names are already held to that); any other path is left as it is.
#[cfg(any(windows, test))]
fn verbatim(p: &str) -> Option<String> {
    if p.contains('/') {
        return None;
    }
    let (long, parts) = if let Some(unc) = p.strip_prefix(r"\\") {
        // `\\?\` and `\\.\` are long or device paths already.
        if unc.starts_with(['?', '.']) {
            return None;
        }
        (format!(r"\\?\UNC\{unc}"), unc)
    } else {
        let b = p.as_bytes();
        if !(b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\') {
            return None;
        }
        (format!(r"\\?\{p}"), &p[3..])
    };
    let plain =
        |part: &str| !part.is_empty() && part != "." && part != ".." && !part.ends_with(['.', ' ']);
    parts.split('\\').all(plain).then_some(long)
}

#[cfg(windows)]
pub(crate) fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let wide = |p: &Path| -> Vec<u16> {
        let short: Vec<u16> = p.as_os_str().encode_wide().collect();
        let long = (short.len() >= LONG_PATH)
            .then(|| p.to_str().and_then(verbatim))
            .flatten();
        match long {
            Some(l) => OsStr::new(&l).encode_wide().chain([0]).collect(),
            None => short.into_iter().chain([0]).collect(),
        }
    };
    let (f, t) = (wide(from), wide(to));
    // SAFETY: two NUL-terminated wide paths that live across the call. No
    // MOVEFILE_REPLACE_EXISTING: an existing `to` makes it fail.
    if unsafe { MoveFileExW(f.as_ptr(), t.as_ptr(), 0) } != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(crate) fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    checked_rename(from, to)
}

#[cfg_attr(windows, allow(dead_code))]
#[cfg_attr(any(target_os = "linux", target_os = "macos"), allow(dead_code))]
fn checked_rename(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(all(test, target_os = "linux"))]
    CHECKED_RENAME_USED.with(|slot| slot.set(true));
    absent(to)?;
    fs::rename(from, to)
}

/// Claims `to` exclusively, then moves `from` onto that claim. Used where
/// `rename` cannot be asked to fail when the destination exists.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn reserve_then_rename(from: &Path, to: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    let reserved_dir = meta.is_dir() && !meta.file_type().is_symlink();
    let parent = ParentDir::open(to)?;
    // The handle stays open until the rename is decided. Closing it first
    // lets the inode number be reused, so a new file could look like the
    // reservation and be removed or replaced.
    let held = if reserved_dir {
        // Open the directory under a private name, then publish that inode.
        // `create_dir` followed by `open` of the public name can observe a
        // different directory.
        let (file, secret) = reserve_directory(&parent)?;
        if let Err(err) = rename_exclusive(&parent, secret.name(), &parent, parent.name()) {
            let _ = unlink_name(&parent, secret.name(), true);
            return Err(err);
        }
        file
    } else {
        // `openat` `O_CREAT|O_EXCL` on the parent fd, so the name is not
        // looked up from a path.
        create_exclusive(&parent)?
    };
    let key = reservation_key(&held)?;
    let renamed = rename_onto_reservation(from, to, &parent, reserved_dir, key);
    let result = match renamed {
        Ok(()) => Ok(()),
        Err(err) => {
            release_reservation(&parent, reserved_dir, key);
            Err(err)
        }
    };
    drop(held);
    result
}

/// One open directory. Operations use this fd, not a path looked up again.
#[cfg(any(target_os = "linux", target_os = "macos"))]
struct ParentDir {
    fd: libc::c_int,
    name: std::ffi::CString,
    dir: PathBuf,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl ParentDir {
    fn open(path: &Path) -> io::Result<Self> {
        use std::os::unix::ffi::OsStrExt;
        let file_name = path
            .file_name()
            .ok_or_else(|| io::Error::other("reservation has no file name"))?;
        let parent = path
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let parent_c = std::ffi::CString::new(parent.as_os_str().as_bytes())
            .map_err(|_| io::Error::other("parent path"))?;
        let name = std::ffi::CString::new(file_name.as_bytes())
            .map_err(|_| io::Error::other("reservation name"))?;
        // SAFETY: `parent_c` is NUL-terminated and lives across the call.
        // `O_DIRECTORY` rejects a file that took the parent name. The fd is
        // closed in `Drop`.
        let fd = unsafe {
            libc::open(
                parent_c.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            fd,
            name,
            dir: parent.to_path_buf(),
        })
    }

    fn name(&self) -> &std::ffi::CString {
        &self.name
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Drop for ParentDir {
    fn drop(&mut self) {
        // SAFETY: `fd` was opened by `ParentDir::open` and is not used again.
        unsafe { libc::close(self.fd) };
    }
}

/// Private name `.{original}.aifm-reserve-{pid}-{nanos}-{n}`. The original
/// component is what a later refresh renames the leftover back to.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn secret_name(original: &std::ffi::CStr) -> io::Result<std::ffi::CString> {
    #[cfg(test)]
    if let Some(forced) = NEXT_SECRET.with(|slot| slot.take()) {
        return Ok(forced);
    }
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|age| age.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let suffix = format!(".aifm-reserve-{pid}-{nanos}-{n}");
    let mut bytes = Vec::with_capacity(original.to_bytes().len() + suffix.len() + 1);
    bytes.push(b'.');
    // A directory entry is at most 255 bytes. A longer original name stays in
    // the lock (`aifm-intended`) and the private name stays short.
    if original.to_bytes().len() + suffix.len() < 255 {
        bytes.extend_from_slice(original.to_bytes());
    }
    bytes.extend(suffix.into_bytes());
    std::ffi::CString::new(bytes).map_err(|_| io::Error::other("reservation name"))
}

/// The lock is written before the private name exists. While this value is
/// alive the lock has no `aifm-abandoned` line, so another process treats it
/// as in progress. Drop marks a leftover abandoned, or removes the lock when
/// the private name is already gone. `lock` is the handle from `create_new`.
/// The abandoned line is written on that handle. The path is opened again
/// only to check that it is still this file.
#[cfg(any(target_os = "linux", target_os = "macos"))]
struct HeldSecret {
    dir: PathBuf,
    name: std::ffi::CString,
    /// Set once this process has created or moved onto the private name.
    /// Until then the name may already belong to someone else.
    armed: bool,
    lock: fs::File,
    /// `(dev, ino)` of `lock` at creation. Drop refuses the path when it is
    /// no longer this file.
    lock_key: (u64, u64),
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl HeldSecret {
    fn name(&self) -> &std::ffi::CString {
        &self.name
    }

    fn arm(&mut self) {
        self.armed = true;
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Drop for HeldSecret {
    fn drop(&mut self) {
        let lock = secret_file(&self.dir, &self.name, ".lock");
        if !self.armed {
            remove_lock_if_ours(&lock, self.lock_key);
            return;
        }
        let path = secret_file(&self.dir, &self.name, "");
        if fs::symlink_metadata(&path).is_ok() {
            if write_abandoned(&mut self.lock, &lock, self.lock_key).is_err() {
                // The leftover must not stay hidden under a still-live
                // pid. Put it on a visible name now, or drop the lock so
                // the next refresh treats the name as crash recovery.
                // A symlink at the lock name takes this path too: writing
                // through the name would replace the link's target.
                // A different `(dev, ino)` is not removed.
                reveal_abandoned_secret(
                    &self.dir,
                    &self.name,
                    &path,
                    &lock,
                    &mut self.lock,
                    self.lock_key,
                );
            }
        } else {
            remove_lock_if_ours(&lock, self.lock_key);
        }
    }
}

/// Appends `aifm-abandoned` on the handle opened with the lock. The path is
/// opened only to see that it is still that file. `O_NOFOLLOW` is the same
/// flag as `open_file`: a symlink fails the open, and a different file fails
/// the `(dev, ino)` check. Either one skips the write. This reservation is
/// Unix-only, so the identity is not a Windows file id.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn write_abandoned(lock: &mut fs::File, path: &Path, key: (u64, u64)) -> io::Result<()> {
    #[cfg(test)]
    if ABANDON_WRITE_FAILS.with(std::cell::Cell::get) {
        return Err(io::Error::other("abandoned mark blocked"));
    }
    let opened = open_lock_nofollow(path)?;
    if reservation_key(&opened)? != key {
        return Err(io::Error::other("lock identity changed"));
    }
    use std::io::{Seek, SeekFrom, Write};
    lock.seek(SeekFrom::Start(0))?;
    let mut body = String::new();
    lock.read_to_string(&mut body)?;
    if body.contains("aifm-abandoned:") {
        return Ok(());
    }
    body.push_str("aifm-abandoned:1\n");
    lock.seek(SeekFrom::Start(0))?;
    lock.write_all(body.as_bytes())?;
    lock.set_len(body.len() as u64)
}

/// Opens `path` only when the last component is not a symlink. A pipe does
/// not block. The caller compares the opened file with the lock it created.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn open_lock_nofollow(path: &Path) -> io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    use std::os::unix::fs::OpenOptionsExt;
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC);
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("lock is not a regular file"));
    }
    Ok(file)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
thread_local! {
    static REVEALING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Puts a leftover secret on a name a person can see. The public name is
/// tried first, then `{name}.aifm-linkkept` and a numbered sibling. None of
/// those replace an existing entry. The intended name is read from the open
/// lock handle, so a long name that never fitted in the private name is
/// still known after the lock path has been replaced. If those names are
/// all taken, the secret moves to `aifm-reserve-kept` (and its numbered
/// siblings). The lock path is removed only when it is still our file.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn reveal_abandoned_secret(
    dir: &Path,
    name: &std::ffi::CStr,
    secret: &Path,
    lock: &Path,
    lock_file: &mut fs::File,
    key: (u64, u64),
) {
    if REVEALING.with(std::cell::Cell::get) {
        remove_lock_if_ours(lock, key);
        return;
    }
    REVEALING.with(|slot| slot.set(true));
    let intended = intended_from_lock(lock_file).or_else(|| intended_component(name));
    #[cfg(test)]
    let _hooks = RenameHooksOff::enter();
    let placed = intended
        .as_deref()
        .is_some_and(|intended| place_visible(dir, secret, intended));
    if !placed {
        let _ = place_visible(dir, secret, "aifm-reserve-kept");
    }
    remove_lock_if_ours(lock, key);
    REVEALING.with(|slot| slot.set(false));
}

/// Removes `lock` only when that name is still the regular file `key` names.
/// The parent is opened once and the name is stated again immediately before
/// `unlinkat`, same as an orphan lock. A different `(dev, ino)`, a symlink,
/// or a pipe is left in place. When this path is the only link, removing it
/// would delete those bytes. A gap remains after the second stat: POSIX has
/// no inode-conditional unlink.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn remove_lock_if_ours(lock: &Path, key: (u64, u64)) {
    let Ok(opened) = open_lock_nofollow(lock) else {
        return;
    };
    if reservation_key(&opened).ok() != Some(key) {
        return;
    }
    drop(opened);
    // The hook sits between the check and the unlink. The unlink states the
    // name again, so the file the hook just put here is not removed.
    #[cfg(test)]
    if let Some(hook) = LOCK_REMOVE_SWAP.with(|slot| slot.take()) {
        hook(lock);
    }
    let _ = crate::fs_engine::unlink_if_dev_ino(lock, key.0, key.1);
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
thread_local! {
    static LOCK_REMOVE_SWAP: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn place_visible(dir: &Path, secret: &Path, intended: &str) -> bool {
    if try_place(dir, secret, intended) {
        return true;
    }
    if try_place(dir, secret, &format!("{intended}.aifm-linkkept")) {
        return true;
    }
    for n in 2..100u32 {
        if try_place(dir, secret, &format!("{intended}.aifm-linkkept-{n}")) {
            return true;
        }
    }
    false
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn try_place(dir: &Path, secret: &Path, name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\\') {
        return false;
    }
    rename_new(secret, &dir.join(name)).is_ok()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn intended_component(name: &std::ffi::CStr) -> Option<String> {
    let text = name.to_str().ok()?;
    let rest = text.strip_prefix('.')?;
    let mark = ".aifm-reserve-";
    let idx = rest.rfind(mark)?;
    if idx == 0 {
        return None;
    }
    let intended = &rest[..idx];
    if intended.is_empty() || intended.contains('/') || intended.contains('\\') {
        return None;
    }
    Some(intended.to_string())
}

/// `aifm-intended:` from the handle opened with the lock. The path is not
/// read: that name may already be someone else's file.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn intended_from_lock(lock: &mut fs::File) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    lock.seek(SeekFrom::Start(0)).ok()?;
    let mut body = String::new();
    lock.read_to_string(&mut body).ok()?;
    intended_in_body(&body)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn intended_in_body(body: &str) -> Option<String> {
    for line in body.lines() {
        let Some(name) = line.strip_prefix("aifm-intended:") else {
            continue;
        };
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.contains('/')
            || name.contains('\\')
        {
            continue;
        }
        return Some(name.to_string());
    }
    None
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
struct RenameHooksOff;

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
impl RenameHooksOff {
    fn enter() -> Self {
        RENAME_HOOK_OFF.with(|slot| slot.set(true));
        Self
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
impl Drop for RenameHooksOff {
    fn drop(&mut self) {
        RENAME_HOOK_OFF.with(|slot| slot.set(false));
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
fn note_lock_before_secret(parent: &ParentDir, secret: &HeldSecret) {
    if !EXPECT_LOCK_FIRST.with(std::cell::Cell::get) {
        return;
    }
    let lock = secret_file(&parent.dir, secret.name(), ".lock");
    let path = secret_file(&parent.dir, secret.name(), "");
    let lock_ready = fs::symlink_metadata(&lock)
        .map(|meta| meta.is_file())
        .unwrap_or(false);
    let name_absent = fs::symlink_metadata(&path).is_err();
    if !lock_ready || !name_absent {
        LOCK_WAS_FIRST.with(|slot| slot.set(false));
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn secret_file(dir: &Path, name: &std::ffi::CStr, suffix: &str) -> PathBuf {
    use std::os::unix::ffi::OsStringExt;
    let mut bytes = name.to_bytes().to_vec();
    bytes.extend_from_slice(suffix.as_bytes());
    dir.join(std::ffi::OsString::from_vec(bytes))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn hold_secret(parent: &ParentDir) -> io::Result<HeldSecret> {
    let name = secret_name(&parent.name)?;
    let lock = secret_file(&parent.dir, &name, ".lock");
    let mut options = fs::OpenOptions::new();
    options.read(true).write(true).create_new(true);
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    }
    let mut file = options.open(&lock)?;
    use std::io::Write;
    let mut body = crate::fs_engine::link_lock_body();
    let intended = String::from_utf8_lossy(parent.name.to_bytes());
    if !intended.contains(['\n', '\r']) {
        body.push_str(&format!("aifm-intended:{intended}\n"));
    }
    if let Err(err) = file.write_all(body.as_bytes()) {
        drop(file);
        let _ = fs::remove_file(&lock);
        return Err(err);
    }
    let lock_key = match reservation_key(&file) {
        Ok(key) => key,
        Err(err) => {
            drop(file);
            let _ = fs::remove_file(&lock);
            return Err(err);
        }
    };
    Ok(HeldSecret {
        dir: parent.dir.clone(),
        name,
        armed: false,
        lock: file,
        lock_key,
    })
}

/// The file id of an open handle. Compared with a directory entry only after
/// that entry has been moved onto a private name.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn reservation_key(file: &fs::File) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok((meta.dev(), meta.ino()))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn reserve_directory(parent: &ParentDir) -> io::Result<(fs::File, HeldSecret)> {
    let mut secret = hold_secret(parent)?;
    #[cfg(test)]
    note_lock_before_secret(parent, &secret);
    // SAFETY: `parent.fd` is an open directory and `secret` is one
    // NUL-terminated component. Mode 0o700 is the new directory.
    let rc = unsafe { libc::mkdirat(parent.fd, secret.name().as_ptr(), 0o700) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    secret.arm();
    match open_existing(parent, secret.name(), true) {
        Ok(file) => Ok((file, secret)),
        Err(err) => {
            let _ = unlink_name(parent, secret.name(), true);
            Err(err)
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn open_at(
    parent: &ParentDir,
    name: &std::ffi::CString,
    flags: libc::c_int,
) -> io::Result<fs::File> {
    use std::os::unix::io::FromRawFd;
    // SAFETY: `parent.fd` is an open directory and `name` is NUL-terminated.
    // The mode is used only when `O_CREAT` is set; otherwise it is ignored.
    // On success the fd is owned by the `File` returned below.
    let fd = unsafe { libc::openat(parent.fd, name.as_ptr(), flags, 0o600) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fd` is a new descriptor from `openat` and is not shared.
    Ok(unsafe { fs::File::from_raw_fd(fd) })
}

/// `O_NONBLOCK` is required. A FIFO at the public name would otherwise wait
/// for a writer, and the absence check would stall the rename. A character
/// device that ignores `O_NONBLOCK` can still stall this open.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn open_existing(
    parent: &ParentDir,
    name: &std::ffi::CString,
    directory: bool,
) -> io::Result<fs::File> {
    let mut flags = libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK;
    if directory {
        flags |= libc::O_DIRECTORY;
    }
    open_at(parent, name, flags)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn create_exclusive(parent: &ParentDir) -> io::Result<fs::File> {
    let flags = libc::O_RDWR | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC | libc::O_NOFOLLOW;
    open_at(parent, parent.name(), flags)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn key_at(parent: &ParentDir, name: &std::ffi::CString, directory: bool) -> Option<(u64, u64)> {
    let file = open_existing(parent, name, directory).ok()?;
    reservation_key(&file).ok()
}

/// Opens `name` and unlinks it only when it is still `key`. The handle stays
/// open until `unlinkat` returns, so the inode cannot be reused first. The
/// name can still be replaced between that check and `unlinkat`.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn unlink_if_key(
    parent: &ParentDir,
    name: &std::ffi::CString,
    directory: bool,
    key: (u64, u64),
) -> io::Result<bool> {
    let file = match open_existing(parent, name, directory) {
        Ok(file) => file,
        Err(_) => return Ok(false),
    };
    let matches = reservation_key(&file).ok() == Some(key);
    if !matches {
        drop(file);
        return Ok(false);
    }
    let result = unlink_name(parent, name, directory);
    drop(file);
    result?;
    Ok(true)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn name_absent(parent: &ParentDir, name: &std::ffi::CString) -> bool {
    matches!(
        open_existing(parent, name, false),
        Err(err) if err.kind() == io::ErrorKind::NotFound
    )
}

/// Moves one directory entry. Prefers an exclusive rename. When the flag is
/// missing, plain `renameat` runs only if the destination name is absent. A
/// name created between that check and `renameat` can still be replaced.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn move_entry(
    from_dir: &ParentDir,
    from: &std::ffi::CString,
    to_dir: &ParentDir,
    to: &std::ffi::CString,
) -> io::Result<()> {
    match rename_exclusive(from_dir, from, to_dir, to) {
        Ok(()) => Ok(()),
        Err(err) if exclusive_unsupported(&err) => {
            if !name_absent(to_dir, to) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "reservation name taken",
                ));
            }
            rename_plain(from_dir, from, to_dir, to)
        }
        Err(err) => Err(err),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn rename_exclusive(
    from_dir: &ParentDir,
    from: &std::ffi::CString,
    to_dir: &ParentDir,
    to: &std::ffi::CString,
) -> io::Result<()> {
    #[cfg(test)]
    if let Some(errno) = take_forced_exclusive_error() {
        return Err(io::Error::from_raw_os_error(errno));
    }
    #[cfg(target_os = "linux")]
    {
        // SAFETY: both fds are open directories. Both names are
        // NUL-terminated and live across the call. `RENAME_NOREPLACE` makes
        // the call fail when `to` exists, instead of replacing it.
        let rc = unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                from_dir.fd,
                from.as_ptr(),
                to_dir.fd,
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(target_os = "macos")]
    {
        // SAFETY: both fds are open directories. Both names are
        // NUL-terminated and live across the call. `RENAME_EXCL` makes the
        // call fail when `to` exists.
        let rc = unsafe {
            libc::renameatx_np(
                from_dir.fd,
                from.as_ptr(),
                to_dir.fd,
                to.as_ptr(),
                libc::RENAME_EXCL,
            )
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn rename_plain(
    from_dir: &ParentDir,
    from: &std::ffi::CString,
    to_dir: &ParentDir,
    to: &std::ffi::CString,
) -> io::Result<()> {
    // SAFETY: both fds are open directories. Both names are NUL-terminated
    // and live across the call. A name that appears after the absence check
    // can still be replaced. This is only the fallback when the exclusive
    // flag is unsupported.
    let rc = unsafe { libc::renameat(from_dir.fd, from.as_ptr(), to_dir.fd, to.as_ptr()) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn exclusive_unsupported(err: &io::Error) -> bool {
    let code = err.raw_os_error();
    #[cfg(target_os = "linux")]
    {
        matches!(
            code,
            Some(libc::EINVAL) | Some(libc::ENOSYS) | Some(libc::EOPNOTSUPP)
        )
    }
    #[cfg(target_os = "macos")]
    {
        code.is_some_and(macos_reservation_errno)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn unlink_name(parent: &ParentDir, name: &std::ffi::CString, directory: bool) -> io::Result<()> {
    let flags = if directory { libc::AT_REMOVEDIR } else { 0 };
    // SAFETY: `parent.fd` is an open directory and `name` is NUL-terminated.
    // The flag removes a directory only when `directory` is set.
    let rc = unsafe { libc::unlinkat(parent.fd, name.as_ptr(), flags) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Puts a displaced file back without replacing a name that appeared. A
/// directory cannot be linked, so it uses an exclusive rename. When that flag
/// is missing, plain `renameat` runs only if opening the public name fails
/// with `NotFound`. A symlink fails that open with another error, so the
/// private name stays and the link is left alone.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn restore_displaced(
    parent: &ParentDir,
    secret: &std::ffi::CString,
    directory: bool,
) -> io::Result<()> {
    if !directory {
        #[cfg(test)]
        if let Some(path) = OCCUPY_RESTORE.with(|slot| slot.take()) {
            let _ = fs::write(path, b"blocker");
        }
        // `linkat` fails when the destination exists, so it does not replace
        // a file created while this one was set aside. A failed link leaves
        // the private name in place; it is not unlinked.
        link_at(parent, secret, parent, parent.name())?;
        return unlink_name(parent, secret, false);
    }
    #[cfg(test)]
    if let Some(target) = RESTORE_SYMLINK.with(|slot| slot.take()) {
        let public = secret_file(&parent.dir, parent.name(), "");
        std::os::unix::fs::symlink(&target, &public)?;
    }
    match rename_exclusive(parent, secret, parent, parent.name()) {
        Ok(()) => Ok(()),
        Err(err) if exclusive_unsupported(&err) => {
            if name_absent(parent, parent.name()) {
                rename_plain(parent, secret, parent, parent.name())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "reservation name taken",
                ))
            }
        }
        Err(err) => Err(err),
    }
}

/// Replaces `to` only when the directory entry moved aside is still the
/// reservation. The check runs on that private name, so a file that took the
/// public name is not what gets removed.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn rename_onto_reservation(
    from: &Path,
    to: &Path,
    parent: &ParentDir,
    reserved_dir: bool,
    key: (u64, u64),
) -> io::Result<()> {
    #[cfg(test)]
    if let Some(hook) = RESERVE_RENAME.with(|slot| slot.take()) {
        hook(from, to)?;
    }
    let mut secret = hold_secret(parent)?;
    #[cfg(test)]
    note_lock_before_secret(parent, &secret);
    move_entry(parent, parent.name(), parent, secret.name())?;
    secret.arm();
    match unlink_if_key(parent, secret.name(), reserved_dir, key) {
        Ok(true) => place_source(from, to, parent, reserved_dir),
        Ok(false) => {
            // Not our reservation. Put it back, or leave it at the private
            // name when the public name is taken. Do not delete it.
            if let Err(err) = restore_displaced(parent, secret.name(), reserved_dir) {
                let kept = secret.name().to_string_lossy();
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("the reserved name changed; kept {kept}: {err}"),
                ));
            }
            Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "the reserved name changed",
            ))
        }
        Err(err) => Err(err),
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn place_source(from: &Path, _to: &Path, parent: &ParentDir, reserved_dir: bool) -> io::Result<()> {
    if reserved_dir {
        let from_parent = ParentDir::open(from)?;
        return match rename_exclusive(&from_parent, from_parent.name(), parent, parent.name()) {
            Ok(()) => Ok(()),
            Err(err) if exclusive_unsupported(&err) && name_absent(parent, parent.name()) => {
                rename_plain(&from_parent, from_parent.name(), parent, parent.name())
            }
            Err(err) => Err(err),
        };
    }
    let source = fs::File::open(from)?;
    let source_key = reservation_key(&source)?;
    let from_parent = ParentDir::open(from)?;
    link_at(&from_parent, from_parent.name(), parent, parent.name())?;
    let linked = key_at(parent, parent.name(), false);
    if linked != Some(source_key) {
        // The name does not hold the inode we meant to link. Leave it.
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "the reserved name changed",
        ));
    }
    remove_path_if_key(from, source_key);
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn link_at(
    from_dir: &ParentDir,
    from: &std::ffi::CString,
    to_dir: &ParentDir,
    to: &std::ffi::CString,
) -> io::Result<()> {
    // SAFETY: both fds are open directories. Both names are NUL-terminated
    // and live across the call. `linkat` fails when `to` already exists.
    let rc = unsafe { libc::linkat(from_dir.fd, from.as_ptr(), to_dir.fd, to.as_ptr(), 0) };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Removes `path` only when the entry moved aside is still `key`.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn remove_path_if_key(path: &Path, key: (u64, u64)) {
    let Ok(parent) = ParentDir::open(path) else {
        return;
    };
    let Ok(mut secret) = hold_secret(&parent) else {
        return;
    };
    if move_entry(&parent, parent.name(), &parent, secret.name()).is_err() {
        return;
    }
    secret.arm();
    match unlink_if_key(&parent, secret.name(), false, key) {
        Ok(true) => {}
        Ok(false) => {
            let _ = restore_displaced(&parent, secret.name(), false);
        }
        Err(_) => {}
    }
}

/// Removes a reservation that is still the one this call created. The entry
/// is moved aside first, and deleted only when that inode matches. A
/// different file is moved back, or left at the private name if its own name
/// was taken. It is not deleted.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn release_reservation(parent: &ParentDir, reserved_dir: bool, key: (u64, u64)) {
    let Ok(mut secret) = hold_secret(parent) else {
        return;
    };
    if move_entry(parent, parent.name(), parent, secret.name()).is_err() {
        return;
    }
    secret.arm();
    match unlink_if_key(parent, secret.name(), reserved_dir, key) {
        Ok(true) => {}
        Ok(false) => {
            let _ = restore_displaced(parent, secret.name(), reserved_dir);
        }
        Err(_) => {}
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
#[allow(clippy::type_complexity)]
type ReserveRenameHook = std::cell::Cell<Option<fn(&Path, &Path) -> io::Result<()>>>;

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
thread_local! {
    static RESERVE_RENAME: ReserveRenameHook = const { std::cell::Cell::new(None) };
    static NEXT_SECRET: std::cell::Cell<Option<std::ffi::CString>> = const { std::cell::Cell::new(None) };
    static OCCUPY_RESTORE: std::cell::Cell<Option<PathBuf>> = const { std::cell::Cell::new(None) };
    static RESTORE_SYMLINK: std::cell::Cell<Option<PathBuf>> = const { std::cell::Cell::new(None) };
    static EXCLUSIVE_FAIL: std::cell::Cell<(u32, i32)> = const { std::cell::Cell::new((0, 0)) };
    static EXPECT_LOCK_FIRST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static LOCK_WAS_FIRST: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    static ABANDON_WRITE_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static RENAME_HOOK_OFF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The next reservation rename runs `hook` before the identity check.
/// `Ok` continues into that check. `Err` skips the rename.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn fail_next_reservation_rename(hook: fn(&Path, &Path) -> io::Result<()>) {
    RESERVE_RENAME.with(|slot| slot.set(Some(hook)));
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn clear_reservation_rename_hook() {
    RESERVE_RENAME.with(|slot| slot.set(None));
    NEXT_SECRET.with(|slot| slot.set(None));
    OCCUPY_RESTORE.with(|slot| slot.set(None));
    RESTORE_SYMLINK.with(|slot| slot.set(None));
    EXCLUSIVE_FAIL.with(|slot| slot.set((0, 0)));
    EXPECT_LOCK_FIRST.with(|slot| slot.set(false));
    LOCK_WAS_FIRST.with(|slot| slot.set(true));
    ABANDON_WRITE_FAILS.with(|slot| slot.set(false));
    RENAME_HOOK_OFF.with(|slot| slot.set(false));
}

/// The next reservation records whether the lock file exists before the
/// private name is created.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn arm_lock_before_secret_check() {
    EXPECT_LOCK_FIRST.with(|slot| slot.set(true));
    LOCK_WAS_FIRST.with(|slot| slot.set(true));
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn lock_was_written_before_secret() -> bool {
    LOCK_WAS_FIRST.with(std::cell::Cell::get)
}

/// The next abandoned-mark write fails, so the leftover is put on a visible name.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn fail_abandoned_write() {
    ABANDON_WRITE_FAILS.with(|slot| slot.set(true));
}

/// The next directory restore creates a symlink at the public name first.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn plant_symlink_before_directory_restore(target: &Path) {
    RESTORE_SYMLINK.with(|slot| slot.set(Some(target.to_path_buf())));
}

/// After `skip` real exclusive renames, the next one fails with `errno`.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn fail_exclusive_after(skip: u32, errno: i32) {
    EXCLUSIVE_FAIL.with(|slot| slot.set((skip, errno)));
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
fn take_forced_exclusive_error() -> Option<i32> {
    EXCLUSIVE_FAIL.with(|slot| {
        let (skip, errno) = slot.get();
        if errno == 0 {
            return None;
        }
        if skip > 0 {
            slot.set((skip - 1, errno));
            return None;
        }
        slot.set((0, 0));
        Some(errno)
    })
}

/// The next private name is `name` instead of a fresh one. One use.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn force_next_secret_name(name: &str) {
    let forced = std::ffi::CString::new(name).expect("secret name");
    NEXT_SECRET.with(|slot| slot.set(Some(forced)));
}

/// The next file restore writes `blocker` at `path` before `linkat`.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
pub(crate) fn occupy_before_restore(path: PathBuf) {
    OCCUPY_RESTORE.with(|slot| slot.set(Some(path)));
}

/// Runs a plan [`check`] passed. Every step is checked again right before it runs and
/// written to the journal; on any failure (or `cancel`) what was done is rolled back.
pub fn execute(
    c: &Checked,
    runs_root: &Path,
    cancel: &AtomicBool,
    lang: Language,
) -> io::Result<Outcome> {
    if !c.can_run() {
        return Err(io::Error::other("the plan did not pass its checks"));
    }
    let trashes = c.steps.iter().any(|s| s.kind == ChangeKind::Delete);
    if trashes && !script_runs::same_volume(&c.root, runs_root) {
        return Err(io::Error::other(
            Why::TrashOtherDrive(c.root.display().to_string()).message(lang),
        ));
    }
    // Before the run's folder: no random numbers leaves no empty run behind (#25).
    let nonce = run_nonce()?;
    let run_dir = script_runs::new_run_dir(runs_root)?;
    let mut log = RunLog {
        root: c.root.clone(),
        entries: Vec::new(),
        notes: Vec::new(),
        undone: false,
        done: Vec::new(),
    };
    let journal = run_dir.join("log.json");
    script_runs::write_log(&journal, &log)?;
    let mut cp = Copying {
        budget: COPY_LIMIT,
        cancel,
        nonce: &nonce,
        entries: COPY_ENTRY_LIMIT,
    };
    let mut done = 0;
    let mut error = None;
    for (n, s) in c.steps.iter().enumerate() {
        if cancel.load(Ordering::SeqCst) {
            error = Some(
                lang.pick([
                    "멈춤",
                    "stopped",
                    "停止",
                    "已停止",
                    "detenido",
                    "angehalten",
                ])
                .to_string(),
            );
            break;
        }
        let r = run_step(c, s, n, &run_dir, &journal, &mut log, &mut cp);
        if let Err(e) = r {
            error = Some(format!("{} ({})", step_name(s), in_words(&e, lang)));
            break;
        }
        done += 1;
    }
    let mut rolled_back = None;
    if let Some(e) = &error {
        // From the log in memory: a journal that cannot be written now does not keep
        // what was done from being taken back.
        let undone = script_runs::undo_in(&run_dir, &mut log, lang);
        // Said to be rolled back only when undo found every step undone.
        let at = done + 1;
        let left = undone.skipped.len();
        log.notes.push(if undone.complete {
            say!(
                lang,
                [
                    "{at}단계에서 멈추고 한 일을 모두 되돌렸습니다: {e}",
                    "Stopped at step {at} and rolled back what was done: {e}",
                    "{at} 段階で止まり、行ったことをすべて元に戻しました: {e}",
                    "在第 {at} 步停下，并已撤销所做的全部操作: {e}",
                    "Se detuvo en el paso {at} y se deshizo lo hecho: {e}",
                    "Bei Schritt {at} angehalten und das Getane vollständig rückgängig gemacht: {e}",
                ]
            )
        } else {
            say!(
                lang,
                [
                    "{at}단계에서 멈췄지만 한 일을 모두 되돌리지는 못했습니다 ({}건 남음): {e}",
                    "Stopped at step {at}, but not everything it did could be rolled back ({} left): {e}",
                    "{at} 段階で止まったものの、行ったことをすべて元に戻すことはできませんでした（残り {} 件）: {e}",
                    "在第 {at} 步停下，但未能撤销所做的全部操作（还剩 {} 项）: {e}",
                    "Se detuvo en el paso {at}, pero no se pudo deshacer todo lo hecho (quedan {}): {e}",
                    "Bei Schritt {at} angehalten, aber nicht alles Getane konnte rückgängig gemacht werden ({} übrig): {e}",
                ],
                left,
            )
        });
        if let Err(w) = script_runs::write_log(&journal, &log) {
            log.notes.push(format!("log.json: {w}"));
        }
        rolled_back = Some(undone);
    }
    Ok(Outcome {
        run_dir,
        done,
        error,
        rolled_back,
        log,
    })
}

fn step_name(s: &Step) -> String {
    let to = shown(&s.to);
    match &s.from {
        Some(f) => format!("{} → {to}", shown(f)),
        None => to,
    }
    .chars()
    .take(300)
    .collect()
}

/// One step: checked again, done, and journaled.
fn run_step(
    c: &Checked,
    s: &Step,
    n: usize,
    run_dir: &Path,
    journal: &Path,
    log: &mut RunLog,
    cp: &mut Copying,
) -> io::Result<()> {
    let to = fresh(&c.root, &s.to)?;
    let from = match &s.from {
        Some(f) => {
            let p = fresh(&c.root, f)?;
            let m = fs::symlink_metadata(&p)?;
            if m.file_type().is_symlink() {
                return Err(io::Error::other("link"));
            }
            Some((p, m.is_dir()))
        }
        None => None,
    };
    let kind_changed = || {
        io::Error::other(if s.dir {
            "no longer a folder"
        } else {
            "now a folder"
        })
    };
    if from.as_ref().is_some_and(|(_, dir)| *dir != s.dir) {
        return Err(kind_changed());
    }
    let write = |log: &RunLog| script_runs::write_log(journal, log);
    match s.kind {
        ChangeKind::CreateDir => {
            // Like a copy: the intent first, and the folder is the run's only once
            // `create_dir` has made it. A folder someone else made meanwhile (even
            // after a crash right after the intent) is never taken back; a crash
            // between `create_dir` and its record leaves an empty folder behind.
            log.entries.push(Entry::Intent {
                part: None,
                to: to.clone(),
                src_hash: None,
                src_len: None,
                nonce: None,
                dir: true,
            });
            write(log)?;
            before_act(journal);
            if let Err(e) = fs::create_dir(&to) {
                log.entries.pop();
                return Err(e);
            }
            log.entries.push(Entry::MadeDir { path: to });
            write(log)?;
        }
        ChangeKind::Copy => {
            let (from, dir) = from.expect("a copy has a source");
            absent(&to)?;
            // Written under a passing name beside `to`, synced, then renamed: a copy
            // cut short (or a crash) never leaves part of a file under the planned
            // name. Only what the journal names is the run's: `to` is journaled once
            // the rename has made it, never before, so a stop, a failure or a name
            // taken meanwhile leaves whatever is at `to` alone. A crash between the
            // rename and that record leaves the copy behind; the intent (with the
            // source's hash) is the clue for finding it, not a claim to it.
            // The passing name carries the run's random nonce and is made only if
            // free (`create_new`, `create_dir`); undo takes it back only by that
            // exact name and while it is no larger than the source.
            let part = part_name(&to, run_dir, n, cp.nonce);
            let src_hash = tree_hash(&from, cp)?;
            let src_len = script_runs::tree_len(&from)?;
            log.entries.push(Entry::Intent {
                part: Some(part.clone()),
                to: to.clone(),
                src_hash: Some(src_hash),
                src_len: Some(src_len),
                nonce: Some(cp.nonce.to_string()),
                dir,
            });
            write(log)?;
            before_act(journal);
            let made = match copy_new(&from, &part, cp)
                .and_then(|made| rename_new(&part, &to).map(|()| made))
            {
                Ok(made) => made,
                Err(e) => {
                    if is_taken(&e) {
                        // The passing name is someone else's: nothing here is ours.
                        log.entries.pop();
                        // A failed write is tried again when the run ends.
                        let _ = write(log);
                    }
                    return Err(e);
                }
            };
            script_runs::sync_parent(&to);
            // Each file and folder the copy made, folders before what is in them:
            // undo takes back, deepest first, only files still as copied and
            // folders left empty, so what someone else put in or changed stays.
            for (rel, file) in made {
                let path = if rel.as_os_str().is_empty() {
                    to.clone()
                } else {
                    to.join(rel)
                };
                log.entries.push(match file {
                    None => Entry::MadeDir { path },
                    Some((len, sha256)) => Entry::Copied { path, len, sha256 },
                });
            }
            write(log)?;
        }
        ChangeKind::Move => {
            let (from, dir) = from.expect("a move has a source");
            // Journaled first, like a copy: undo skips a move that did not happen.
            log.entries.push(Entry::Moved {
                from: from.clone(),
                to: to.clone(),
                dir,
            });
            write(log)?;
            before_act(journal);
            if let Err(e) = rename_new(&from, &to) {
                // Known not to have moved: nothing to take back.
                log.entries.pop();
                return Err(e);
            }
        }
        ChangeKind::Delete => {
            let m = fs::symlink_metadata(&to)?;
            if m.file_type().is_symlink() {
                return Err(io::Error::other("link"));
            }
            if m.is_dir() != s.dir {
                return Err(kind_changed());
            }
            let stored = script_runs::slot(&run_dir.join("trash"), n, &to);
            log.entries.push(Entry::Trashed {
                original: to.clone(),
                stored: stored.clone(),
                dir: m.is_dir(),
            });
            write(log)?;
            before_act(journal);
            if let Err(e) = script_runs::move_path(&to, &stored) {
                log.entries.pop();
                return Err(e);
            }
        }
        ChangeKind::Write => return Err(io::Error::other("plans do not write files")),
    }
    write(log)
}

/// What a test runs with the journal right before a step acts.
#[cfg(test)]
type Hook = Box<dyn FnMut(&Path)>;

#[cfg(test)]
thread_local! {
    /// Called with the journal right before a step acts on the disk.
    static BEFORE_ACT: std::cell::RefCell<Option<Hook>> = const { std::cell::RefCell::new(None) };
    /// Makes [`run_nonce`] fail, as if the system had no random numbers.
    static NO_RANDOM: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A test hook: the journal as it is when a step is about to act.
fn before_act(_journal: &Path) {
    #[cfg(test)]
    BEFORE_ACT.with(|h| {
        if let Some(f) = h.borrow_mut().as_mut() {
            f(_journal)
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Language;
    use std::{cell::RefCell, rc::Rc};

    struct Folder {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        runs: PathBuf,
    }

    /// `work/` with `a.txt`, `docs/b.txt`; runs kept beside it.
    fn folder() -> Folder {
        let tmp = tempfile::tempdir().unwrap();
        let base = dunce::canonicalize(tmp.path()).unwrap();
        let root = base.join("work");
        fs::create_dir_all(root.join("docs")).unwrap();
        fs::write(root.join("a.txt"), "a").unwrap();
        fs::write(root.join("docs/b.txt"), "b").unwrap();
        Folder {
            _tmp: tmp,
            root,
            runs: base.join("runs"),
        }
    }

    fn plan(actions: &str) -> String {
        format!(r#"{{"summary": "s", "actions": [{actions}]}}"#)
    }

    fn whys(c: &Checked) -> Vec<Why> {
        c.problems.iter().map(|p| p.why.clone()).collect()
    }

    fn run(f: &Folder, c: &Checked) -> Outcome {
        execute(c, &f.runs, &AtomicBool::new(false), Language::Korean).unwrap()
    }

    fn read(p: PathBuf) -> String {
        fs::read_to_string(p).unwrap()
    }

    /// Every file and folder under `root`, relative, sorted.
    fn tree(root: &Path) -> Vec<String> {
        let mut out: Vec<String> = walkdir::WalkDir::new(root)
            .min_depth(1)
            .into_iter()
            .map(|e| {
                let e = e.unwrap();
                let rel = e.path().strip_prefix(root).unwrap().to_string_lossy();
                let rel = rel.replace('\\', "/");
                if e.file_type().is_dir() {
                    format!("{rel}/")
                } else {
                    rel
                }
            })
            .collect();
        out.sort();
        out
    }

    #[test]
    fn a_plan_reads_its_five_operations() {
        let p = parse(&plan(
            r#"{"op":"mkdir","path":"x"},{"op":"move","from":"a","to":"b"},{"op":"rename","path":"c","name":"d"},{"op":"copy","from":"e","to":"f"},{"op":"trash","path":"g"}"#,
        ))
        .unwrap();
        assert_eq!(
            p.actions,
            vec![
                Action::Mkdir { path: "x".into() },
                Action::Move {
                    from: "a".into(),
                    to: "b".into()
                },
                Action::Rename {
                    path: "c".into(),
                    name: "d".into()
                },
                Action::Copy {
                    from: "e".into(),
                    to: "f".into()
                },
                Action::Trash { path: "g".into() },
            ]
        );
    }

    #[test]
    fn unknown_fields_and_operations_are_refused() {
        for text in [
            plan(r#"{"op":"move","from":"a","to":"b","force":true}"#),
            plan(r#"{"op":"delete","path":"a"}"#),
            plan(r#"{"op":"write","path":"a","content":"x"}"#),
            r#"{"actions":[],"run":"rm -rf /"}"#.to_string(),
            plan(r#"{"from":"a","to":"b"}"#),
            "not json".to_string(),
            format!("{} trailing {{}}", plan("")),
        ] {
            assert!(matches!(parse(&text), Err(Why::NotJson(_))), "{text}");
        }
        assert_eq!(parse(&" ".repeat(MAX_TEXT + 1)), Err(Why::TooLong));
    }

    #[test]
    fn a_plan_wrapped_in_words_or_fences_is_read() {
        let text = format!(
            "Here it is:\n```json\n{}\n```",
            plan(r#"{"op":"mkdir","path":"x"}"#)
        );
        assert_eq!(parse(&text).unwrap().actions.len(), 1);
    }

    #[test]
    fn paths_must_stay_plain_and_relative() {
        let bad = [
            ("", Why::Empty),
            ("/etc/passwd", Why::Absolute("/etc/passwd".into())),
            ("\\Windows", Why::Absolute("\\Windows".into())),
            ("C:\\x", Why::Drive("C:\\x".into())),
            ("c:x", Why::Drive("c:x".into())),
            ("a:stream", Why::Drive("a:stream".into())),
            ("ab:stream", Why::Drive("ab:stream".into())),
            ("docs/a.txt:x", Why::Drive("docs/a.txt:x".into())),
            ("../x", Why::DotPart("../x".into())),
            ("a/../../x", Why::DotPart("a/../../x".into())),
            ("a\\..\\x", Why::DotPart("a\\..\\x".into())),
            ("./a", Why::DotPart("./a".into())),
            ("a//b", Why::Empty),
            ("CON", Why::Reserved("CON".into())),
            ("docs/nul.txt", Why::Reserved("docs/nul.txt".into())),
            ("Com1", Why::Reserved("Com1".into())),
            ("LPT9.log", Why::Reserved("LPT9.log".into())),
            ("COM¹", Why::Reserved("COM¹".into())),
            ("conout$", Why::Reserved("conout$".into())),
            ("a.", Why::EndsInDotOrSpace("a.".into())),
            ("a /b", Why::EndsInDotOrSpace("a /b".into())),
            (" a", Why::EndsInDotOrSpace(" a".into())),
            ("a*", Why::BadChar("a*".into())),
            ("a?b", Why::BadChar("a?b".into())),
            ("a|b", Why::BadChar("a|b".into())),
            ("a\"b", Why::BadChar("a\"b".into())),
            ("a<b>", Why::BadChar("a<b>".into())),
            ("a\nb", Why::BadChar("a\nb".into())),
            ("a\u{202E}txt.exe", Why::BadChar("a\u{202E}txt.exe".into())),
            ("a\u{200B}b", Why::BadChar("a\u{200B}b".into())),
            ("a\u{00A0}b", Why::BadChar("a\u{00A0}b".into())),
            ("a\u{FEFF}", Why::BadChar("a\u{FEFF}".into())),
            ("a\u{3000}b", Why::BadChar("a\u{3000}b".into())),
            ("a\u{2028}b", Why::BadChar("a\u{2028}b".into())),
            ("a\u{2029}b", Why::BadChar("a\u{2029}b".into())),
            ("a\u{200D}b", Why::BadChar("a\u{200D}b".into())),
            ("a\u{2066}b", Why::BadChar("a\u{2066}b".into())),
        ];
        for (raw, why) in bad {
            assert_eq!(rel_path(raw), Err(why), "{raw:?}");
        }
        let deep = vec!["d"; MAX_DEPTH + 1].join("/");
        assert!(matches!(rel_path(&deep), Err(Why::PathTooLong(_))));
        assert!(rel_path(&vec!["d"; MAX_DEPTH].join("/")).is_ok());
        assert!(matches!(
            rel_path(&"n".repeat(256)),
            Err(Why::PathTooLong(_))
        ));
        assert!(rel_path(&"n".repeat(255)).is_ok());
        // A plain space and letters of any script stay fine.
        assert!(rel_path("my file/한글 문서 ✓.txt").is_ok());
        assert!(matches!(
            rel_path(&"n/".repeat(600)),
            Err(Why::PathTooLong(_))
        ));
        // Shallow, short parts, but too many bytes in all.
        let wide = vec!["n".repeat(250); 5].join("/");
        assert!(matches!(rel_path(&wide), Err(Why::PathTooLong(_))));
        assert!(rel_path(&vec!["n".repeat(250); 4].join("/")).is_ok());
        for ok in [
            "a.txt",
            "docs/b.txt",
            "docs\\b.txt",
            "Docs/",
            "보관/사진 1.jpg",
            "console.txt",
            "com10",
            "nul-ish",
            ".hidden",
            "~$doc.docx",
        ] {
            assert!(rel_path(ok).is_ok(), "{ok}");
        }
        assert_eq!(rel_path("docs\\b.txt").unwrap(), vec!["docs", "b.txt"]);
    }

    #[test]
    fn a_good_plan_lists_its_steps_in_order() {
        let f = folder();
        crate::script_safety::reset_destination_checks();
        let c = check(
            &plan(
                r#"{"op":"mkdir","path":"keep/old"},{"op":"move","from":"a.txt","to":"keep/old/a.txt"},{"op":"rename","path":"docs/b.txt","name":"c.txt"},{"op":"copy","from":"docs","to":"keep/docs"},{"op":"trash","path":"keep/old/a.txt"}"#,
            ),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        assert_eq!(
            crate::script_safety::destination_checks(),
            c.steps.len(),
            "checking the plan records each destination once"
        );
        let steps: Vec<(ChangeKind, Option<String>, String)> = c
            .steps
            .iter()
            .map(|s| (s.kind, s.from.as_deref().map(shown), shown(&s.to)))
            .collect();
        use ChangeKind::*;
        assert_eq!(
            steps,
            vec![
                (CreateDir, None, "keep".into()),
                (CreateDir, None, "keep/old".into()),
                (Move, Some("a.txt".into()), "keep/old/a.txt".into()),
                (Move, Some("docs/b.txt".into()), "docs/c.txt".into()),
                (Copy, Some("docs".into()), "keep/docs".into()),
                (Delete, None, "keep/old/a.txt".into()),
            ]
        );
        assert_eq!(c.copy_bytes, 1);
        let changes = c.changes();
        assert_eq!(changes[2].line, 2);
        assert_eq!(
            changes[2].from.as_deref(),
            Some(f.root.join("a.txt").as_path())
        );
        assert_eq!(
            changes[3].describe(&c.root, Language::Korean),
            "'docs/b.txt'의 이름을 'c.txt'(으)로 바꿉니다."
        );
        assert!(c.steps.iter().all(|step| !step.replaces));
        assert!(changes.iter().all(|change| !change.replaces));
        crate::script_safety::reset_destination_checks();
        let again = c.changes();
        let _ = again[3].plan_row_label(&c.root, Language::Korean);
        let _ = again[3].describe(&c.root, Language::Korean);
        assert_eq!(
            crate::script_safety::destination_checks(),
            0,
            "drawing a checked plan read the destination again"
        );
    }

    #[test]
    fn mkdir_of_a_folder_that_is_there_does_nothing() {
        let f = folder();
        let c = check(
            &plan(r#"{"op":"mkdir","path":"docs"},{"op":"mkdir","path":"docs/n"}"#),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        assert_eq!(c.steps.len(), 1);
        let c = check(&plan(r#"{"op":"mkdir","path":"a.txt/x"}"#), &f.root);
        assert_eq!(whys(&c), vec![Why::Exists("a.txt".into())]);
    }

    #[test]
    fn nothing_is_overwritten_and_a_conflict_refuses_the_whole_plan() {
        let f = folder();
        let text =
            plan(r#"{"op":"mkdir","path":"n"},{"op":"copy","from":"a.txt","to":"docs/b.txt"}"#);
        let c = check(&text, &f.root);
        assert_eq!(c.problems.len(), 1);
        assert_eq!(c.problems[0].action, Some(2));
        assert_eq!(c.problems[0].why, Why::Exists("docs/b.txt".into()));
        assert!(!c.can_run());
        assert!(execute(&c, &f.runs, &AtomicBool::new(false), Language::Korean).is_err());
        assert!(!f.root.join("n").exists());
        // A conflict made by an earlier action counts too.
        let c = check(
            &plan(
                r#"{"op":"copy","from":"a.txt","to":"x"},{"op":"move","from":"docs/b.txt","to":"x"}"#,
            ),
            &f.root,
        );
        assert_eq!(whys(&c), vec![Why::Exists("x".into())]);
        // What an earlier action moved away leaves room.
        let c = check(
            &plan(
                r#"{"op":"move","from":"a.txt","to":"z"},{"op":"move","from":"docs/b.txt","to":"a.txt"}"#,
            ),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
    }

    #[test]
    fn sources_must_be_there_at_their_step() {
        let f = folder();
        let c = check(
            &plan(
                r#"{"op":"move","from":"docs","to":"d2"},{"op":"copy","from":"docs/b.txt","to":"b2"},{"op":"copy","from":"d2/b.txt","to":"b3"},{"op":"trash","path":"nope"},{"op":"move","from":"d2","to":"nope2/d"}"#,
            ),
            &f.root,
        );
        assert_eq!(
            c.problems,
            vec![
                Problem {
                    action: Some(2),
                    why: Why::Missing("docs/b.txt".into())
                },
                Problem {
                    action: Some(4),
                    why: Why::Missing("nope".into())
                },
                Problem {
                    action: Some(5),
                    why: Why::NotAFolder("nope2".into())
                },
            ]
        );
        // A trashed folder takes what is inside with it; a new folder is empty.
        let c = check(
            &plan(
                r#"{"op":"trash","path":"docs"},{"op":"mkdir","path":"docs"},{"op":"copy","from":"docs/b.txt","to":"b"}"#,
            ),
            &f.root,
        );
        assert_eq!(whys(&c), vec![Why::Missing("docs/b.txt".into())]);
        // A copy of a copy reads what the first copy held.
        let c = check(
            &plan(
                r#"{"op":"copy","from":"docs","to":"c1"},{"op":"copy","from":"c1/b.txt","to":"c2"}"#,
            ),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
    }

    #[test]
    fn a_folder_cannot_go_into_itself() {
        let f = folder();
        for a in [
            r#"{"op":"move","from":"docs","to":"docs/in"}"#,
            r#"{"op":"copy","from":"docs","to":"docs/in"}"#,
        ] {
            let c = check(&plan(a), &f.root);
            assert_eq!(whys(&c), vec![Why::IntoItself("docs".into())], "{a}");
        }
    }

    #[test]
    fn renames_take_a_bare_new_name() {
        let f = folder();
        let c = check(
            &plan(r#"{"op":"rename","path":"a.txt","name":"docs/x"}"#),
            &f.root,
        );
        assert_eq!(whys(&c), vec![Why::BadName("docs/x".into())]);
        let c = check(
            &plan(r#"{"op":"rename","path":"a.txt","name":"a.txt"}"#),
            &f.root,
        );
        assert_eq!(whys(&c), vec![Why::SameName("a.txt".into())]);
        let c = check(
            &plan(r#"{"op":"rename","path":"a.txt","name":".."}"#),
            &f.root,
        );
        assert_eq!(whys(&c), vec![Why::DotPart("..".into())]);
    }

    #[test]
    fn names_that_differ_only_in_case_are_refused() {
        let f = folder();
        // Against the disk: `A.TXT` may be `a.txt` on Windows and macOS.
        let c = check(
            &plan(r#"{"op":"copy","from":"docs/b.txt","to":"A.TXT"}"#),
            &f.root,
        );
        assert_eq!(
            whys(&c),
            vec![Why::CaseClash("A.TXT".into(), "a.txt".into())]
        );
        let c = check(
            &plan(r#"{"op":"rename","path":"a.txt","name":"A.txt"}"#),
            &f.root,
        );
        assert_eq!(
            whys(&c),
            vec![Why::CaseClash("a.txt".into(), "A.txt".into())]
        );
        // Within the plan.
        let c = check(
            &plan(r#"{"op":"mkdir","path":"New"},{"op":"mkdir","path":"new/x"}"#),
            &f.root,
        );
        assert_eq!(whys(&c), vec![Why::CaseClash("New".into(), "new".into())]);
        // A source must be named as it is written on disk.
        let c = check(&plan(r#"{"op":"trash","path":"DOCS/b.txt"}"#), &f.root);
        assert_eq!(c.problems.len(), 1);
        assert!(
            matches!(&c.problems[0].why, Why::CaseClash(..) | Why::Missing(_)),
            "{:?}",
            c.problems
        );
        // Unicode forms: NFD and NFC Korean are one name on macOS.
        let nfc = "한글.txt";
        let nfd: String = nfc.nfd().collect();
        fs::write(f.root.join(nfc), "k").unwrap();
        let c = check(
            &plan(&format!(r#"{{"op":"copy","from":"a.txt","to":"{nfd}"}}"#)),
            &f.root,
        );
        assert!(
            matches!(whys(&c)[..], [Why::CaseClash(..)]),
            "{:?}",
            c.problems
        );
        // NTFS upper-cases: final and middle sigma are one name there.
        fs::write(f.root.join("σ.txt"), "s").unwrap();
        let c = check(
            &plan(r#"{"op":"copy","from":"a.txt","to":"ς.txt"}"#),
            &f.root,
        );
        assert_eq!(
            whys(&c),
            vec![Why::CaseClash("ς.txt".into(), "σ.txt".into())]
        );
        let c = check(
            &plan(r#"{"op":"mkdir","path":"ς"},{"op":"mkdir","path":"σ/x"}"#),
            &f.root,
        );
        assert_eq!(whys(&c), vec![Why::CaseClash("ς".into(), "σ".into())]);
        // Lower-casing: capital sharp s is `ß` on macOS, though NTFS keeps them apart.
        let c = check(
            &plan(r#"{"op":"mkdir","path":"ẞ"},{"op":"mkdir","path":"ß/x"}"#),
            &f.root,
        );
        assert_eq!(whys(&c), vec![Why::CaseClash("ẞ".into(), "ß".into())]);
        assert!(same_name("ß", "ß") && !same_name("ß", "ss") && !same_name("ß", "s"));
        // And against the disk.
        fs::write(f.root.join("ß.txt"), "s").unwrap();
        let c = check(
            &plan(r#"{"op":"copy","from":"docs/b.txt","to":"ẞ.txt"}"#),
            &f.root,
        );
        assert_eq!(
            whys(&c),
            vec![Why::CaseClash("ẞ.txt".into(), "ß.txt".into())]
        );
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_followed_or_changed() {
        let f = folder();
        let outside = f.root.parent().unwrap().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("v.txt"), "v").unwrap();
        std::os::unix::fs::symlink(&outside, f.root.join("out")).unwrap();
        std::os::unix::fs::symlink(f.root.join("a.txt"), f.root.join("l.txt")).unwrap();
        for (a, why) in [
            (
                r#"{"op":"move","from":"out/v.txt","to":"v.txt"}"#,
                Why::Link("out/v.txt".into()),
            ),
            (
                r#"{"op":"copy","from":"a.txt","to":"out/n.txt"}"#,
                Why::Link("out".into()),
            ),
            (r#"{"op":"mkdir","path":"out/n"}"#, Why::Link("out".into())),
            (
                r#"{"op":"trash","path":"l.txt"}"#,
                Why::Link("l.txt".into()),
            ),
            (r#"{"op":"trash","path":"out"}"#, Why::Link("out".into())),
            (
                r#"{"op":"move","from":"a.txt","to":"out"}"#,
                Why::Link("out".into()),
            ),
        ] {
            assert_eq!(whys(&check(&plan(a), &f.root)), vec![why], "{a}");
        }
        // A folder holding a link is not copied.
        fs::create_dir(f.root.join("holder")).unwrap();
        std::os::unix::fs::symlink(&outside, f.root.join("holder/o")).unwrap();
        let c = check(&plan(r#"{"op":"copy","from":"holder","to":"h2"}"#), &f.root);
        assert!(matches!(whys(&c)[..], [Why::Link(_)]), "{:?}", c.problems);
        assert!(outside.join("v.txt").exists());
    }

    #[test]
    fn plans_and_copies_are_capped() {
        let f = folder();
        let limits = Limits {
            actions: 2,
            copy_bytes: 3,
            copy_entries: 3,
        };
        let three = plan(&[r#"{"op":"mkdir","path":"x"}"#; 3].join(","));
        let c = check_with(&three, &f.root, limits);
        assert_eq!(whys(&c), vec![Why::TooManyActions(3)]);
        let two = plan(&[r#"{"op":"mkdir","path":"x"}"#; 2].join(","));
        assert!(check_with(&two, &f.root, limits).can_run());
        assert_eq!(
            whys(&check(&three, &f.root)),
            Vec::<Why>::new(),
            "within the real cap"
        );
        assert_eq!(whys(&check(&plan(""), &f.root)), vec![Why::NoActions]);
        let many = plan(&vec![r#"{"op":"mkdir","path":"x"}"#; MAX_ACTIONS + 1].join(","));
        assert_eq!(
            whys(&check(&many, &f.root)),
            vec![Why::TooManyActions(MAX_ACTIONS + 1)]
        );
        // Bytes: 1 + 1 + 1 fits, a fourth does not.
        let copies = |n: usize| {
            plan(
                &(0..n)
                    .map(|i| format!(r#"{{"op":"copy","from":"a.txt","to":"c{i}"}}"#))
                    .collect::<Vec<_>>()
                    .join(","),
            )
        };
        let big = Limits {
            actions: 10,
            copy_entries: 100,
            ..limits
        };
        assert!(check_with(&copies(3), &f.root, big).can_run());
        assert_eq!(
            whys(&check_with(&copies(4), &f.root, big)),
            vec![Why::CopyTooBig]
        );
        // Entries: `docs` is two (the folder and b.txt).
        let wide = Limits {
            actions: 10,
            copy_bytes: 100,
            copy_entries: 3,
        };
        let c = check_with(
            &plan(
                r#"{"op":"copy","from":"docs","to":"d1"},{"op":"copy","from":"a.txt","to":"d2"}"#,
            ),
            &f.root,
            wide,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        let c = check_with(
            &plan(r#"{"op":"copy","from":"docs","to":"d1"},{"op":"copy","from":"docs","to":"d2"}"#),
            &f.root,
            wide,
        );
        assert_eq!(whys(&c), vec![Why::CopyTooMany]);
    }

    #[test]
    fn the_hash_binds_the_plan_and_the_folder() {
        let f = folder();
        let other = f.root.join("docs");
        let a = plan(r#"{"op":"mkdir","path":"x"}"#);
        let b = plan(r#"{"op":"mkdir","path":"y"}"#);
        let spaced = a.replace(", ", ",   ");
        assert_eq!(check(&a, &f.root).hash, check(&spaced, &f.root).hash);
        assert_ne!(check(&a, &f.root).hash, check(&b, &f.root).hash);
        assert_ne!(check(&a, &f.root).hash, check(&a, &other).hash);
        assert_ne!(check(&a, &f.root).hash, [0; 32]);
    }

    #[test]
    fn a_plan_runs_and_undo_puts_everything_back() {
        let f = folder();
        let before = tree(&f.root);
        let c = check(
            &plan(
                r#"{"op":"mkdir","path":"keep/old"},{"op":"move","from":"a.txt","to":"keep/old/a.txt"},{"op":"rename","path":"docs/b.txt","name":"c.txt"},{"op":"copy","from":"docs","to":"keep/docs"},{"op":"trash","path":"docs"}"#,
            ),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        let out = run(&f, &c);
        assert_eq!(out.error, None);
        assert_eq!(out.done, 6);
        assert_eq!(
            tree(&f.root),
            vec![
                "keep/",
                "keep/docs/",
                "keep/docs/c.txt",
                "keep/old/",
                "keep/old/a.txt"
            ]
        );
        assert_eq!(read(out.run_dir.join("trash/5/docs/c.txt")), "b");
        let journal = script_runs::read_log(&out.run_dir.join("log.json")).unwrap();
        // Six steps (the copy as its folder and its file), and the intents of the
        // copy and the two new folders.
        assert_eq!(journal.entries.len(), 10);
        let undone = script_runs::undo(&out.run_dir, Language::Korean).unwrap();
        assert!(undone.complete, "{:?}", undone.skipped);
        assert_eq!(undone.restored, 7);
        assert_eq!(tree(&f.root), before);
        assert_eq!(read(f.root.join("docs/b.txt")), "b");
    }

    #[test]
    fn a_step_that_fails_rolls_back_what_was_done() {
        let f = folder();
        let before = tree(&f.root);
        let c = check(
            &plan(
                r#"{"op":"mkdir","path":"n"},{"op":"move","from":"a.txt","to":"n/a.txt"},{"op":"copy","from":"docs","to":"d2"}"#,
            ),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        // Something appears at a destination after the check: it is not overwritten.
        fs::write(f.root.join("d2"), "mine").unwrap();
        let out = run(&f, &c);
        assert!(out.error.is_some());
        assert_eq!(out.done, 2);
        assert!(out.rolled_back.as_ref().unwrap().complete);
        assert_eq!(read(f.root.join("d2")), "mine");
        fs::remove_file(f.root.join("d2")).unwrap();
        assert_eq!(tree(&f.root), before);
        assert!(out.log.notes[0].contains("3단계"), "{:?}", out.log.notes);
    }

    #[test]
    fn a_move_onto_something_that_appeared_fails_without_overwriting() {
        let f = folder();
        let c = check(
            &plan(r#"{"op":"move","from":"a.txt","to":"z.txt"}"#),
            &f.root,
        );
        fs::write(f.root.join("z.txt"), "mine").unwrap();
        let out = run(&f, &c);
        assert!(out.error.is_some());
        assert_eq!(read(f.root.join("z.txt")), "mine");
        assert_eq!(read(f.root.join("a.txt")), "a");
        // The same for a folder that appeared.
        let c = check(&plan(r#"{"op":"move","from":"docs","to":"d"}"#), &f.root);
        fs::create_dir(f.root.join("d")).unwrap();
        let out = run(&f, &c);
        assert!(out.error.is_some());
        assert!(f.root.join("docs/b.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_appears_after_the_check_is_not_followed() {
        let f = folder();
        let outside = f.root.parent().unwrap().join("outside");
        fs::create_dir_all(&outside).unwrap();
        let text = plan(r#"{"op":"move","from":"a.txt","to":"docs/a.txt"}"#);
        let c = check(&text, &f.root);
        assert!(c.can_run());
        // `docs` is swapped for a link between the check and the run.
        fs::rename(f.root.join("docs"), f.root.join("docs-real")).unwrap();
        std::os::unix::fs::symlink(&outside, f.root.join("docs")).unwrap();
        let out = run(&f, &c);
        assert!(
            out.error.as_deref().unwrap().contains("link"),
            "{:?}",
            out.error
        );
        assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
        assert_eq!(read(f.root.join("a.txt")), "a");
        // A source swapped for a link is not moved either.
        let c = check(
            &plan(r#"{"op":"move","from":"docs-real","to":"d"}"#),
            &f.root,
        );
        assert!(c.can_run());
        fs::rename(f.root.join("docs-real"), f.root.join("kept")).unwrap();
        std::os::unix::fs::symlink(&outside, f.root.join("docs-real")).unwrap();
        let out = run(&f, &c);
        assert!(
            out.error.as_deref().unwrap().contains("link"),
            "{:?}",
            out.error
        );
        assert!(!f.root.join("d").exists());
    }

    /// A link that turns up deep inside a folder being copied stops the copy: it is
    /// not followed, and nothing of the copy is left under any name.
    #[cfg(unix)]
    #[test]
    fn a_copy_refuses_a_link_inside_a_subfolder() {
        let f = folder();
        let outside = f.root.parent().unwrap().join("outside.txt");
        fs::write(&outside, "secret").unwrap();
        fs::create_dir(f.root.join("docs/sub")).unwrap();
        fs::write(f.root.join("docs/sub/c.txt"), "c").unwrap();
        let c = check(&plan(r#"{"op":"copy","from":"docs","to":"d"}"#), &f.root);
        assert!(c.can_run(), "{:?}", c.problems);
        // Put there after the review.
        let link = f.root.join("docs/sub/ln");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let out = run(&f, &c);
        let e = out.error.clone().unwrap();
        assert!(e.contains("link:") && e.contains("ln"), "{e}");
        assert_eq!(out.done, 0);
        assert!(out.rolled_back.unwrap().complete);
        assert!(!f.root.join("d").exists());
        let names: Vec<_> = fs::read_dir(&f.root)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert!(
            !names
                .iter()
                .any(|n| n.to_string_lossy().contains(".aifm-copy")),
            "{names:?}"
        );
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(read(outside.clone()), "secret");
        assert_eq!(read(f.root.join("docs/sub/c.txt")), "c");
    }

    #[test]
    fn run_time_paths_stay_under_the_resolved_folder() {
        let f = folder();
        assert_eq!(
            fresh(&f.root, &["docs".into(), "new".into()]).unwrap(),
            f.root.join("docs/new")
        );
        assert!(fresh(&f.root.join("docs"), &["b.txt".into()]).is_ok());
        // A root not written the way it resolves holds nothing.
        assert!(fresh(&f.root.join("docs/.."), &["a.txt".into()]).is_err());
    }

    #[test]
    fn a_stopped_run_rolls_back() {
        let f = folder();
        let before = tree(&f.root);
        let c = check(&plan(r#"{"op":"mkdir","path":"n"}"#), &f.root);
        let out = execute(&c, &f.runs, &AtomicBool::new(true), Language::English).unwrap();
        assert_eq!(out.done, 0);
        assert_eq!(out.error.as_deref(), Some("stopped"));
        assert_eq!(tree(&f.root), before);
    }

    #[test]
    fn a_copy_cut_short_is_taken_back() {
        let f = folder();
        let c = check(&plan(r#"{"op":"copy","from":"docs","to":"d2"}"#), &f.root);
        assert!(c.can_run());
        // The source loses a file after the check: the copy fails half way.
        fs::create_dir(f.root.join("docs/sub")).unwrap();
        let go = AtomicBool::new(false);
        let mut cp = Copying {
            budget: 0,
            cancel: &go,
            nonce: "",
            entries: COPY_ENTRY_LIMIT,
        };
        let r = copy_new(&f.root.join("docs"), &f.root.join("d3"), &mut cp);
        assert!(r.is_err());
        assert!(f.root.join("d3").exists());
        fs::remove_dir_all(f.root.join("d3")).unwrap();
        // Through execute, the journal takes it back.
        fs::write(f.root.join("docs/sub/x"), "x").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/etc", f.root.join("docs/sub/zz")).unwrap();
        let out = run(&f, &c);
        #[cfg(unix)]
        {
            assert!(out.error.is_some());
            assert!(!f.root.join("d2").exists());
        }
        #[cfg(not(unix))]
        assert!(out.error.is_none());
    }

    #[cfg(unix)]
    fn fifo(p: &Path) {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(p.as_os_str().as_bytes()).unwrap();
        // SAFETY: a NUL-terminated path that lives across the call.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0, "mkfifo");
    }

    /// #27: pipes, sockets and devices are refused by the check, with the reason,
    /// whether they are the copy source or inside it. Moving one is still fine.
    #[cfg(unix)]
    #[test]
    fn pipes_sockets_and_devices_are_not_copied() {
        let f = folder();
        fifo(&f.root.join("pipe"));
        fifo(&f.root.join("docs/deep_pipe"));
        let _sock = std::os::unix::net::UnixListener::bind(f.root.join("sock")).unwrap();
        for (a, why) in [
            (
                r#"{"op":"copy","from":"pipe","to":"p2"}"#,
                Why::Special("pipe".into()),
            ),
            (
                r#"{"op":"copy","from":"docs","to":"d2"}"#,
                Why::Special("docs/deep_pipe".into()),
            ),
            (
                r#"{"op":"copy","from":"sock","to":"s2"}"#,
                Why::Special("sock".into()),
            ),
        ] {
            assert_eq!(whys(&check(&plan(a), &f.root)), vec![why], "{a}");
        }
        assert!(Why::Special("p".into())
            .message(Language::Korean)
            .contains("파이프"));
        assert!(Why::Special("p".into())
            .message(Language::English)
            .contains("pipes"));
        let c = check(&plan(r#"{"op":"move","from":"pipe","to":"p3"}"#), &f.root);
        assert!(c.can_run(), "{:?}", c.problems);
    }

    /// #27: a pipe put in a checked copy source afterwards is not waited for (no writer
    /// ever comes): the copy fails, is taken back, and the pipe is left alone.
    #[cfg(unix)]
    #[test]
    fn a_pipe_put_there_after_the_check_is_not_waited_for() {
        use std::os::unix::fs::FileTypeExt;
        let f = folder();
        let c = check(&plan(r#"{"op":"copy","from":"docs","to":"d2"}"#), &f.root);
        assert!(c.can_run());
        fifo(&f.root.join("docs/late"));
        let root = f.root.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let out = run(&f, &c);
            let _ = tx.send((out.error.is_some(), f));
        });
        let (failed, _f) = rx
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("the copy waits for the pipe");
        assert!(failed);
        assert!(!root.join("d2").exists());
        assert!(fs::symlink_metadata(root.join("docs/late"))
            .unwrap()
            .file_type()
            .is_fifo());

        // Each place that reads a file refuses one the same way.
        let pipe = root.join("docs/late");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let go = AtomicBool::new(false);
            let cp = Copying {
                budget: 10,
                cancel: &go,
                nonce: "",
                entries: COPY_ENTRY_LIMIT,
            };
            let hashed = tree_hash(&pipe, &cp).is_err();
            let mut cp = cp;
            let copied = copy_new(&pipe, &pipe.with_extension("c"), &mut cp).is_err();
            let _ = tx.send((hashed, copied, open_file(&pipe).is_err()));
        });
        let got = rx
            .recv_timeout(std::time::Duration::from_secs(20))
            .expect("a read waits for the pipe");
        assert_eq!(got, (true, true, true));
        assert!(!root.join("docs/late.c").exists());
    }

    #[test]
    fn copies_keep_contents_and_do_not_overwrite() {
        let f = folder();
        let go = AtomicBool::new(false);
        let mut cp = Copying {
            budget: 10,
            cancel: &go,
            nonce: "",
            entries: COPY_ENTRY_LIMIT,
        };
        copy_new(&f.root.join("docs"), &f.root.join("d2"), &mut cp).unwrap();
        assert_eq!(cp.budget, 9);
        assert_eq!(read(f.root.join("d2/b.txt")), "b");
        let e = copy_new(&f.root.join("a.txt"), &f.root.join("d2/b.txt"), &mut cp);
        assert_eq!(e.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(read(f.root.join("d2/b.txt")), "b");
    }

    #[test]
    fn renames_never_replace() {
        let f = folder();
        let e = rename_new(&f.root.join("a.txt"), &f.root.join("docs/b.txt"));
        assert!(e.is_err());
        assert_eq!(read(f.root.join("docs/b.txt")), "b");
        rename_new(&f.root.join("a.txt"), &f.root.join("docs/a.txt")).unwrap();
        assert_eq!(read(f.root.join("docs/a.txt")), "a");
        let e = checked_rename(&f.root.join("docs/a.txt"), &f.root.join("docs/b.txt"));
        assert_eq!(e.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
    }

    #[test]
    fn every_problem_reads_in_both_languages() {
        let all = [
            Why::NotJson("e".into()),
            Why::TooLong,
            Why::NoActions,
            Why::TooManyActions(3),
            Why::Empty,
            Why::Absolute("p".into()),
            Why::Drive("p".into()),
            Why::DotPart("p".into()),
            Why::Reserved("p".into()),
            Why::EndsInDotOrSpace("p".into()),
            Why::BadChar("p".into()),
            Why::PathTooLong("p".into()),
            Why::BadName("p".into()),
            Why::Missing("p".into()),
            Why::Link("p".into()),
            Why::Special("p".into()),
            Why::Exists("p".into()),
            Why::CaseClash("p".into(), "q".into()),
            Why::NotAFolder("p".into()),
            Why::IntoItself("p".into()),
            Why::SameName("p".into()),
            Why::CopyTooBig,
            Why::CopyTooMany,
            Why::Unreadable("p".into(), "e".into()),
            Why::NoFolder("e".into()),
            Why::TrashOtherDrive("p".into()),
        ];
        for w in all {
            let (ko, en) = (w.message(Language::Korean), w.message(Language::English));
            assert!(!ko.is_empty() && !en.is_empty() && ko != en, "{w:?}");
        }
        let p = Problem {
            action: Some(2),
            why: Why::Empty,
        };
        assert!(p.message(Language::Korean).starts_with("2번째 작업"));
        assert!(p.message(Language::English).starts_with("Action 2"));
    }

    /// Hinata R06/R08/R09: the app data folder on another device, and a folder inside
    /// what goes to the trash that cannot be emptied. The plan is refused before it
    /// runs, and run anyway it stops before its first step; nothing moves.
    #[cfg(unix)]
    #[test]
    fn a_trash_to_another_drive_is_refused_and_moves_nothing() {
        let Some(other) = script_runs::other_volume_dir() else {
            crate::fs_safe::skip_environment("no second volume");
            return;
        };
        let f = folder();
        let runs = other.path().join("runs");
        let locked = f.root.join("docs/locked");
        fs::create_dir(&locked).unwrap();
        fs::write(locked.join("c.txt"), "c").unwrap();
        // The refusal is the other drive, checked before anything is moved.
        // A read-only folder is not what these assertions depend on.
        let before = tree(&f.root);
        let text = plan(r#"{"op":"mkdir","path":"n"},{"op":"trash","path":"docs"}"#);
        let c = check_in(&text, &f.root, Some(&runs));
        assert_eq!(
            c.problems,
            vec![Problem {
                action: Some(2),
                why: Why::TrashOtherDrive("docs".into()),
            }]
        );
        assert!(!c.can_run());
        // Without the trash, the same drives are fine, but what it makes stays.
        let c2 = check_in(&plan(r#"{"op":"mkdir","path":"n"}"#), &f.root, Some(&runs));
        assert!(c2.can_run(), "{:?}", c2.problems);
        assert!(c2.new_items_stay);
        assert!(c2.notes(Language::Korean)[0]
            .contains("새로 만든 항목(폴더·복사본)이 앱 데이터와 다른 드라이브"));
        let copy = plan(r#"{"op":"copy","from":"a.txt","to":"c.txt"}"#);
        assert!(check_in(&copy, &f.root, Some(&runs)).new_items_stay);
        let moves = plan(r#"{"op":"move","from":"a.txt","to":"c.txt"}"#);
        let c3 = check_in(&moves, &f.root, Some(&runs));
        assert!(!c3.new_items_stay && c3.notes(Language::Korean).is_empty());
        assert!(!check_in(&copy, &f.root, Some(&f.runs)).new_items_stay);
        // Checked without the run's folder, then run there: refused all the same.
        let c = check(&text, &f.root);
        assert!(c.can_run());
        let e = execute(&c, &runs, &AtomicBool::new(false), Language::English).unwrap_err();
        assert!(e.to_string().contains("another drive"), "{e}");
        assert_eq!(tree(&f.root), before);
        assert_eq!(read(f.root.join("docs/locked/c.txt")), "c");
        assert!(!runs.exists());
        // On one drive the same plan runs.
        let c = check_in(&text, &f.root, Some(&f.runs));
        assert!(c.can_run(), "{:?}", c.problems);
    }

    /// A rollback that cannot put everything back says so: here the copy it made
    /// cannot leave for the run's folder on another drive.
    #[cfg(unix)]
    #[test]
    fn a_rollback_left_unfinished_is_not_called_rolled_back() {
        let Some(other) = script_runs::other_volume_dir() else {
            crate::fs_safe::skip_environment("no second volume");
            return;
        };
        let f = folder();
        let runs = other.path().join("runs");
        let c = check_in(
            &plan(
                r#"{"op":"copy","from":"a.txt","to":"c.txt"},{"op":"move","from":"docs/b.txt","to":"b2.txt"}"#,
            ),
            &f.root,
            Some(&runs),
        );
        assert!(c.can_run(), "{:?}", c.problems);
        // Gone after the review: step 2 fails.
        fs::remove_file(f.root.join("docs/b.txt")).unwrap();
        let out = execute(&c, &runs, &AtomicBool::new(false), Language::Korean).unwrap();
        assert_eq!(out.done, 1);
        let u = out.rolled_back.unwrap();
        assert!(!u.complete && u.skipped.len() == 1, "{u:?}");
        // Told apart: it is on another drive, and trying again will not help.
        assert_eq!(u.other_drive, 1);
        assert!(u.skipped[0].contains("다른 드라이브"), "{u:?}");
        assert!(!out.log.undone);
        let note = out.log.notes.last().unwrap();
        assert!(note.contains("모두 되돌리지는 못했습니다"), "{note}");
        assert!(!note.contains("되돌렸습니다"), "{note}");
        assert_eq!(read(f.root.join("c.txt")), read(f.root.join("a.txt")));
    }

    /// A journal that can no longer be written still lets the run be taken back, from
    /// the log in memory. Here the step moves the folder the journal is in.
    #[test]
    fn a_journal_that_cannot_be_written_does_not_stop_the_rollback() {
        let f = folder();
        let runs = f.root.join("runs");
        fs::create_dir(&runs).unwrap();
        let c = check(&plan(r#"{"op":"move","from":"runs","to":"r2"}"#), &f.root);
        assert!(c.can_run(), "{:?}", c.problems);
        let out = execute(&c, &runs, &AtomicBool::new(false), Language::English).unwrap();
        assert!(out.error.is_some());
        assert!(out.rolled_back.unwrap().complete);
        assert!(runs.is_dir() && !f.root.join("r2").exists());
        assert!(out.log.undone);
    }

    /// A folder that turned up under the planned name after the review is not the
    /// run's: the step fails and the rollback leaves that folder alone.
    #[test]
    fn a_folder_made_by_someone_else_is_not_taken_back() {
        let f = folder();
        let c = check(&plan(r#"{"op":"mkdir","path":"n"}"#), &f.root);
        assert!(c.can_run(), "{:?}", c.problems);
        fs::create_dir(f.root.join("n")).unwrap();
        fs::write(f.root.join("n/theirs.txt"), "t").unwrap();
        let out = run(&f, &c);
        assert_eq!(out.done, 0);
        assert!(out.error.is_some());
        assert!(out.log.entries.is_empty(), "{:?}", out.log.entries);
        assert!(out.rolled_back.unwrap().complete);
        assert_eq!(read(f.root.join("n/theirs.txt")), "t");
    }

    /// Something that takes the planned name while the copy is written is not the
    /// run's: the copy fails, only the passing name is taken back, and the journal on
    /// disk does not name the other one, so no later undo moves it either.
    #[test]
    fn a_name_taken_while_copying_is_left_alone() {
        let f = folder();
        let c = check(
            &plan(r#"{"op":"copy","from":"a.txt","to":"c.txt"}"#),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        let to = f.root.join("c.txt");
        let theirs = to.clone();
        BEFORE_ACT.with(|h| {
            *h.borrow_mut() = Some(Box::new(move |_: &Path| {
                fs::write(&theirs, "theirs").unwrap();
            }))
        });
        let out = run(&f, &c);
        BEFORE_ACT.with(|h| *h.borrow_mut() = None);
        let e = out.error.clone().unwrap();
        assert!(
            e.contains("같은 이름이 이미 있습니다") && !e.contains("숨은"),
            "{e}"
        );
        assert!(out.rolled_back.unwrap().complete);
        assert_eq!(read(to.clone()), "theirs");
        assert_eq!(parts(&f.root), Vec::<String>::new());
        let on_disk = script_runs::read_log(&out.run_dir.join("log.json")).unwrap();
        assert!(
            !on_disk
                .entries
                .iter()
                .any(|e| matches!(e, Entry::Created { path, .. } if *path == to)),
            "{:?}",
            on_disk.entries
        );
        let _ = script_runs::undo(&out.run_dir, Language::Korean);
        assert_eq!(read(to), "theirs");
    }

    /// A copy stopped before it reached its name leaves what someone else put under
    /// that name meanwhile, a file or a folder, through the rollback and an undo.
    #[test]
    fn a_name_taken_before_a_stopped_copy_is_left_alone() {
        for (from, to) in [("a.txt", "c.txt"), ("docs", "d2")] {
            let f = folder();
            let c = check(
                &plan(&format!(r#"{{"op":"copy","from":"{from}","to":"{to}"}}"#)),
                &f.root,
            );
            assert!(c.can_run(), "{:?}", c.problems);
            let to = f.root.join(to);
            let theirs = to.clone();
            let stop = std::sync::Arc::new(AtomicBool::new(false));
            let asked = stop.clone();
            BEFORE_ACT.with(|h| {
                *h.borrow_mut() = Some(Box::new(move |_: &Path| {
                    fs::create_dir(&theirs).unwrap();
                    fs::write(theirs.join("mine"), "theirs").unwrap();
                    asked.store(true, Ordering::SeqCst);
                }))
            });
            let out = execute(&c, &f.runs, &stop, Language::Korean).unwrap();
            BEFORE_ACT.with(|h| *h.borrow_mut() = None);
            assert!(out.error.unwrap().contains("멈춤"));
            assert!(out.rolled_back.unwrap().complete);
            assert_eq!(read(to.join("mine")), "theirs");
            assert_eq!(parts(&f.root), Vec::<String>::new());
            let _ = script_runs::undo(&out.run_dir, Language::Korean);
            assert_eq!(read(to.join("mine")), "theirs");
        }
    }

    /// A crash right before a copy acts, with someone else's file made at the planned
    /// name: undo from the journal on disk takes back nothing of theirs.
    #[test]
    fn an_undo_after_a_crash_in_a_copy_leaves_their_name_alone() {
        for (from, to) in [("a.txt", "c.txt"), ("docs", "d2")] {
            let f = folder();
            let c = check(
                &plan(&format!(r#"{{"op":"copy","from":"{from}","to":"{to}"}}"#)),
                &f.root,
            );
            assert!(c.can_run(), "{:?}", c.problems);
            let to = f.root.join(to);
            let theirs = to.clone();
            BEFORE_ACT.with(|h| {
                *h.borrow_mut() = Some(Box::new(move |_: &Path| {
                    fs::write(&theirs, "theirs").unwrap();
                    panic!("crash");
                }))
            });
            let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&f, &c)));
            BEFORE_ACT.with(|h| *h.borrow_mut() = None);
            assert!(crashed.is_err());
            let run_dir = fs::read_dir(&f.runs)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            let u = script_runs::undo(&run_dir, Language::Korean).unwrap();
            assert!(u.complete, "{u:?}");
            assert_eq!(read(to), "theirs");
            assert_eq!(read(f.root.join("a.txt")), "a");
            assert_eq!(parts(&f.root), Vec::<String>::new());
        }
    }

    /// The app killed right before, and right after, each journal write in turn, and
    /// someone else then making every planned name the run had not made (folders with
    /// something in them for the folder steps): undo from the journal on disk leaves
    /// all of theirs, takes back every passing name, and puts back what was there.
    #[test]
    fn an_undo_after_a_kill_at_any_journal_write_takes_nothing_of_theirs() {
        let plan_text = r#"{"op":"mkdir","path":"n"},{"op":"copy","from":"a.txt","to":"c.txt"},{"op":"copy","from":"docs","to":"d2"},{"op":"move","from":"docs/b.txt","to":"b2.txt"},{"op":"trash","path":"a.txt"}"#;
        let made = ["n", "c.txt", "d2", "b2.txt"];
        let mut kills = 0;
        for (k, after) in [false, true]
            .into_iter()
            .flat_map(|after| (0..40).map(move |k| (k, after)))
        {
            let f = folder();
            let before: Vec<_> = tree(&f.root)
                .into_iter()
                .map(|p| {
                    let content = fs::read(f.root.join(&p)).ok();
                    (p, content)
                })
                .collect();
            let c = check(&plan(plan_text), &f.root);
            assert!(c.can_run(), "{:?}", c.problems);
            script_runs::KILL_AT_WRITE.with(|w| w.set(Some((k, after))));
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&f, &c)));
            script_runs::KILL_AT_WRITE.with(|w| w.set(None));
            if r.is_ok() {
                continue;
            }
            kills += 1;
            let k = format!("{k} after {after}");
            // Someone else takes every planned name that is free.
            let theirs: Vec<_> = made
                .iter()
                .map(|n| f.root.join(n))
                .filter(|p| !p.exists())
                .collect();
            let mine = |p: &Path| {
                if p.ends_with("n") || p.ends_with("d2") {
                    p.join("x")
                } else {
                    p.to_path_buf()
                }
            };
            for p in &theirs {
                if mine(p) != *p {
                    fs::create_dir(p).unwrap();
                }
                fs::write(mine(p), "theirs").unwrap();
            }
            let run_dir = fs::read_dir(&f.runs)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            if run_dir.join("log.json").exists() {
                let u = script_runs::undo(&run_dir, Language::Korean).unwrap();
                // A move journaled but not made, whose target someone else then
                // took, cannot be told from a move made and its source made again:
                // both are left and the undo says so.
                let move_left = u.skipped.len() == 1 && u.skipped[0].contains("docs/b.txt");
                assert!(u.complete || move_left, "kill {k}: {u:?}");
            }
            for p in &theirs {
                assert_eq!(read(mine(p)), "theirs", "kill {k}: {}", p.display());
            }
            assert_eq!(parts(&f.root), Vec::<String>::new(), "kill {k}");
            for (p, content) in &before {
                assert_eq!(
                    &fs::read(f.root.join(p)).ok(),
                    content,
                    "kill {k}: {p} not put back"
                );
            }
        }
        // Every write of the run: the first, one per step's record, the copies' own.
        assert!((18..80).contains(&kills), "{kills}");
    }

    /// A crash right before a new folder is made, with someone else's folder made at
    /// that name: undo from the journal on disk leaves it (and what is in it) alone.
    #[test]
    fn an_undo_after_a_crash_before_mkdir_leaves_their_folder_alone() {
        for text in [
            r#"{"op":"mkdir","path":"n"}"#,
            r#"{"op":"move","from":"a.txt","to":"a2.txt"},{"op":"mkdir","path":"n"}"#,
        ] {
            let f = folder();
            let c = check(&plan(text), &f.root);
            assert!(c.can_run(), "{:?}", c.problems);
            let n = f.root.join("n");
            let theirs = n.clone();
            BEFORE_ACT.with(|h| {
                *h.borrow_mut() = Some(Box::new(move |journal: &Path| {
                    let log = script_runs::read_log(journal).unwrap();
                    if matches!(log.entries.last(), Some(Entry::Intent { .. })) {
                        fs::create_dir(&theirs).unwrap();
                        fs::write(theirs.join("x"), "theirs").unwrap();
                        panic!("crash");
                    }
                }))
            });
            let crashed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&f, &c)));
            BEFORE_ACT.with(|h| *h.borrow_mut() = None);
            assert!(crashed.is_err(), "{text}");
            let run_dir = fs::read_dir(&f.runs)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            let u = script_runs::undo(&run_dir, Language::Korean).unwrap();
            assert!(u.complete, "{u:?}");
            assert_eq!(read(n.join("x")), "theirs", "{text}");
            assert_eq!(read(f.root.join("a.txt")), "a", "{text}");
        }
    }

    /// An undo takes back only what the journal names inside the folders the run
    /// made, deepest first, and removes a made folder only once it is empty. A folder
    /// with something else in it stays, with the folders above it, and the undo says
    /// it is not complete and what was kept.
    #[test]
    fn an_undo_keeps_a_made_folder_with_their_things_in_it() {
        let f = folder();
        let c = check(
            &plan(
                r#"{"op":"mkdir","path":"n"},{"op":"mkdir","path":"n/sub"},{"op":"mkdir","path":"n/empty"},
                {"op":"move","from":"a.txt","to":"n/sub/a.txt"},{"op":"copy","from":"docs/b.txt","to":"n/c.txt"}"#,
            ),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        let out = run(&f, &c);
        assert!(out.error.is_none(), "{:?}", out.error);
        let n = f.root.join("n");
        fs::write(n.join("sub/theirs.txt"), "theirs").unwrap();
        let u = script_runs::undo(&out.run_dir, Language::Korean).unwrap();
        assert!(!u.complete, "{u:?}");
        assert_eq!(read(n.join("sub/theirs.txt")), "theirs");
        assert_eq!(read(f.root.join("a.txt")), "a");
        assert!(!n.join("c.txt").exists() && !n.join("empty").exists());
        assert_eq!(tree(&n), vec!["sub/", "sub/theirs.txt"]);
        let kept = |p: &str| {
            u.skipped
                .iter()
                .any(|s| s.contains(&format!("{p}' 폴더는")))
        };
        assert!(kept("n/sub") && kept("n") && u.skipped.len() == 2, "{u:?}");
        assert!(
            u.skipped.iter().any(|s| s.ends_with(": theirs.txt")),
            "{u:?}"
        );
        assert!(u.skipped.iter().any(|s| s.ends_with(": sub")), "{u:?}");
        // Once theirs is gone, trying again finishes the undo.
        fs::remove_file(n.join("sub/theirs.txt")).unwrap();
        let u = script_runs::undo(&out.run_dir, Language::Korean).unwrap();
        assert!(u.complete, "{u:?}");
        assert!(!n.exists());
    }

    /// Issue #26: a copy moved on, and someone else's file put where the copy was.
    /// Undo leaves their file, waits with the copy's entry, and is not complete,
    /// again and again; once their file is gone, it finishes and only the copy goes.
    #[test]
    fn an_undo_waits_with_a_copy_whose_later_move_could_not_be_undone() {
        let f = folder();
        let c = check(
            &plan(
                r#"{"op":"copy","from":"a.txt","to":"b.txt"},{"op":"move","from":"b.txt","to":"c.txt"}"#,
            ),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        let out = run(&f, &c);
        assert!(out.error.is_none(), "{:?}", out.error);
        let (b, journal) = (f.root.join("b.txt"), out.run_dir.join("log.json"));
        fs::write(&b, "theirs").unwrap();
        for _ in 0..2 {
            let u = script_runs::undo(&out.run_dir, Language::Korean).unwrap();
            assert!(!u.complete && u.restored == 0, "{u:?}");
            // The copy waits on the move's path: one line names that path, both
            // steps are counted.
            assert!(u.left == 2 && u.skipped.len() == 1, "{u:?}");
            assert!(u.skipped[0].contains("c.txt"), "{u:?}");
            assert_eq!(read(b.clone()), "theirs");
            assert_eq!(read(f.root.join("c.txt")), "a");
            let on_disk = script_runs::read_log(&journal).unwrap();
            // Only the quiet intent (its passing name long gone) is done.
            assert!(!on_disk.undone && on_disk.done == [0], "{on_disk:?}");
        }
        fs::remove_file(&b).unwrap();
        let u = script_runs::undo(&out.run_dir, Language::Korean).unwrap();
        assert!(u.complete, "{u:?}");
        assert_eq!(tree(&f.root), vec!["a.txt", "docs/", "docs/b.txt"]);
        assert_eq!(read(f.root.join("a.txt")), "a");
        assert!(script_runs::read_log(&journal).unwrap().undone);
    }

    /// A step that waits holds every path it names: what came before it on its
    /// other path waits too, so a later undo finds the copy where it was made.
    #[test]
    fn an_undo_waits_along_a_chain_of_moves() {
        let f = folder();
        let before = tree(&f.root);
        let c = check(
            &plan(
                r#"{"op":"copy","from":"a.txt","to":"p.txt"},{"op":"move","from":"p.txt","to":"q.txt"},{"op":"move","from":"q.txt","to":"r.txt"}"#,
            ),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        let out = run(&f, &c);
        assert!(out.error.is_none(), "{:?}", out.error);
        let q = f.root.join("q.txt");
        fs::write(&q, "theirs").unwrap();
        let u = script_runs::undo(&out.run_dir, Language::Korean).unwrap();
        assert!(!u.complete && u.restored == 0, "{u:?}");
        fs::remove_file(&q).unwrap();
        let u = script_runs::undo(&out.run_dir, Language::Korean).unwrap();
        assert!(u.complete, "{u:?}");
        assert_eq!(tree(&f.root), before);
    }

    /// A folder moved away waits while a later step inside it could not be undone,
    /// so that step can still be undone once its name is free again.
    #[test]
    fn an_undo_waits_with_a_folder_a_later_step_reached_into() {
        let f = folder();
        let before = tree(&f.root);
        let c = check(
            &plan(
                r#"{"op":"move","from":"docs","to":"d2"},{"op":"move","from":"a.txt","to":"d2/a.txt"}"#,
            ),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        let out = run(&f, &c);
        assert!(out.error.is_none(), "{:?}", out.error);
        fs::write(f.root.join("a.txt"), "theirs").unwrap();
        let u = script_runs::undo(&out.run_dir, Language::Korean).unwrap();
        assert!(!u.complete && u.restored == 0, "{u:?}");
        assert_eq!(read(f.root.join("d2/a.txt")), "a");
        fs::remove_file(f.root.join("a.txt")).unwrap();
        let u = script_runs::undo(&out.run_dir, Language::Korean).unwrap();
        assert!(u.complete, "{u:?}");
        assert_eq!(tree(&f.root), before);
    }

    /// A made folder waits while a later step that goes back into it is left: once
    /// that is sorted out, undoing again finishes (it is not removed while empty).
    #[test]
    fn an_undo_keeps_a_made_folder_a_waiting_step_goes_back_into() {
        let f = folder();
        let before = tree(&f.root);
        let c = check(
            &plan(
                r#"{"op":"mkdir","path":"n"},{"op":"copy","from":"a.txt","to":"n/c.txt"},{"op":"move","from":"n/c.txt","to":"z.txt"}"#,
            ),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        let out = run(&f, &c);
        assert!(out.error.is_none(), "{:?}", out.error);
        let (z, z2) = (f.root.join("z.txt"), f.root.join("z2.txt"));
        fs::rename(&z, &z2).unwrap();
        let u = script_runs::undo(&out.run_dir, Language::Korean).unwrap();
        assert!(!u.complete && u.restored == 0 && u.left == 3, "{u:?}");
        assert!(f.root.join("n").is_dir(), "{u:?}");
        fs::rename(&z2, &z).unwrap();
        let u = script_runs::undo(&out.run_dir, Language::Korean).unwrap();
        assert!(u.complete, "{u:?}");
        assert_eq!(tree(&f.root), before);
    }

    /// A step inside a held path waits too: a copied folder moved on, with someone
    /// else's empty folder put where it was, is left whole, in one line per path.
    #[test]
    fn an_undo_waits_with_what_a_copy_made_inside_a_held_path() {
        let f = folder();
        fs::write(f.root.join("docs/e.txt"), "e").unwrap();
        fs::write(f.root.join("docs/g.txt"), "g").unwrap();
        let before = tree(&f.root);
        let c = check(
            &plan(r#"{"op":"copy","from":"docs","to":"d2"},{"op":"move","from":"d2","to":"d3"}"#),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        let out = run(&f, &c);
        assert!(out.error.is_none(), "{:?}", out.error);
        let d2 = f.root.join("d2");
        fs::create_dir(&d2).unwrap();
        let u = script_runs::undo(&out.run_dir, Language::Korean).unwrap();
        assert!(!u.complete && u.restored == 0, "{u:?}");
        // The move, three copied files and the copied folder.
        assert_eq!(u.left, 5, "{u:?}");
        assert!(d2.is_dir(), "their folder stays: {u:?}");
        assert_eq!(tree(&f.root.join("d3")), vec!["b.txt", "e.txt", "g.txt"]);
        assert_eq!(u.skipped.len(), 2, "{u:?}");
        assert!(u.skipped[1].contains("2건 더 미뤘습니다"), "{u:?}");
        fs::remove_dir(&d2).unwrap();
        let u = script_runs::undo(&out.run_dir, Language::Korean).unwrap();
        assert!(u.complete, "{u:?}");
        assert_eq!(tree(&f.root), before);
    }

    /// A made folder whose parent became a link out of the working folder is left,
    /// and so is the empty folder the link leads to.
    #[cfg(unix)]
    #[test]
    fn an_undo_does_not_follow_a_link_to_remove_a_made_folder() {
        let f = folder();
        let c = check(
            &plan(r#"{"op":"mkdir","path":"n"},{"op":"mkdir","path":"n/x"}"#),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        let out = run(&f, &c);
        assert!(out.error.is_none(), "{:?}", out.error);
        let outside = tempfile::tempdir().unwrap();
        fs::create_dir(outside.path().join("x")).unwrap();
        let n = f.root.join("n");
        fs::rename(&n, f.root.join("n_moved")).unwrap();
        std::os::unix::fs::symlink(outside.path(), &n).unwrap();
        let u = script_runs::undo(&out.run_dir, Language::Korean).unwrap();
        assert!(!u.complete, "{u:?}");
        assert!(outside.path().join("x").is_dir(), "{u:?}");
    }

    /// A move journaled but not made, with someone else's file at its target: the
    /// line names both, so the user knows which one is in the way.
    #[test]
    fn an_undone_move_that_is_left_names_both_paths() {
        let f = folder();
        let c = check(
            &plan(r#"{"op":"move","from":"a.txt","to":"m.txt"}"#),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        let out = run(&f, &c);
        assert!(out.error.is_none(), "{:?}", out.error);
        // As if the run stopped after the journal, before the move, and someone
        // else then wrote m.txt.
        fs::rename(f.root.join("m.txt"), f.root.join("a.txt")).unwrap();
        fs::write(f.root.join("m.txt"), "theirs").unwrap();
        let u = script_runs::undo(&out.run_dir, Language::Korean).unwrap();
        assert!(!u.complete && u.left == 1, "{u:?}");
        assert!(
            u.skipped[0].contains("a.txt") && u.skipped[0].contains("m.txt"),
            "{u:?}"
        );
        assert_eq!(read(f.root.join("m.txt")), "theirs");
        assert_eq!(read(f.root.join("a.txt")), "a");
    }

    /// A crash between making a folder (or renaming a copy into place) and its
    /// record leaves it behind: undo does not take it, but says it may be there.
    #[test]
    fn an_undo_after_a_crash_before_the_record_says_what_may_be_left() {
        for (acts, name) in [
            (r#"{"op":"mkdir","path":"n"}"#, "n"),
            (r#"{"op":"copy","from":"a.txt","to":"c.txt"}"#, "c.txt"),
        ] {
            let f = folder();
            let c = check(&plan(acts), &f.root);
            assert!(c.can_run(), "{:?}", c.problems);
            let out = run(&f, &c);
            assert!(out.error.is_none(), "{:?}", out.error);
            let journal = out.run_dir.join("log.json");
            let mut log = script_runs::read_log(&journal).unwrap();
            // Only the intent made it to the journal.
            log.entries.truncate(1);
            assert!(matches!(log.entries[0], Entry::Intent { .. }), "{log:?}");
            script_runs::write_log(&journal, &log).unwrap();
            let u = script_runs::undo(&out.run_dir, Language::Korean).unwrap();
            assert!(u.complete && u.restored == 0, "{u:?}");
            assert!(f.root.join(name).exists(), "{name}");
            assert_eq!(u.maybe_left.len(), 1, "{u:?}");
            assert!(u.maybe_left[0].contains("남았을 수 있습니다"), "{u:?}");
            assert!(u.maybe_left[0].contains(name), "{u:?}");
        }
    }

    /// A finished run leaves no such line.
    #[test]
    fn an_undo_of_a_finished_run_says_nothing_may_be_left() {
        let f = folder();
        let c = check(
            &plan(r#"{"op":"mkdir","path":"n"},{"op":"copy","from":"docs","to":"d2"}"#),
            &f.root,
        );
        let out = run(&f, &c);
        assert!(out.error.is_none(), "{:?}", out.error);
        let u = script_runs::undo(&out.run_dir, Language::Korean).unwrap();
        assert!(u.complete && u.maybe_left.is_empty(), "{u:?}");
    }

    /// A copied file that cannot be read is not said to have changed.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_copy_is_told_as_unreadable() {
        use std::os::unix::fs::PermissionsExt;
        let f = folder();
        let c = check(
            &plan(r#"{"op":"copy","from":"a.txt","to":"c.txt"}"#),
            &f.root,
        );
        let out = run(&f, &c);
        assert!(out.error.is_none(), "{:?}", out.error);
        let copy = f.root.join("c.txt");
        fs::set_permissions(&copy, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read(&copy).is_ok() {
            crate::fs_safe::skip_environment("files stay readable here (root?)");
            return;
        }
        let u = script_runs::undo(&out.run_dir, Language::Korean).unwrap();
        fs::set_permissions(&copy, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!u.complete, "{u:?}");
        assert!(u.skipped[0].contains("읽을 수 없어"), "{u:?}");
        assert!(!u.skipped[0].contains("바뀌어"), "{u:?}");
    }

    /// A copy moved on twice, and a folder copied and moved, undo whole.
    #[test]
    fn a_copy_moved_along_a_chain_is_undone() {
        let f = folder();
        let before = tree(&f.root);
        let c = check(
            &plan(
                r#"{"op":"copy","from":"a.txt","to":"b.txt"},{"op":"move","from":"b.txt","to":"c.txt"},{"op":"move","from":"c.txt","to":"docs/d.txt"},
                {"op":"copy","from":"docs","to":"e"},{"op":"move","from":"e","to":"g"}"#,
            ),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        let out = run(&f, &c);
        assert!(out.error.is_none(), "{:?}", out.error);
        assert_eq!(read(f.root.join("g/d.txt")), "a");
        let u = script_runs::undo(&out.run_dir, Language::Korean).unwrap();
        assert!(u.complete && u.skipped.is_empty(), "{u:?}");
        assert_eq!(tree(&f.root), before);
    }

    /// A copied folder is journaled file by file: undo takes back only the files
    /// still as copied and the folders left empty, keeps what someone else put in
    /// or changed, says so with the names, and finishes once those are gone.
    #[test]
    fn an_undo_takes_back_only_what_a_copy_made_as_it_made_it() {
        let f = folder();
        fs::create_dir(f.root.join("docs/sub")).unwrap();
        fs::write(f.root.join("docs/sub/s.txt"), "s").unwrap();
        fs::write(f.root.join("docs/e.txt"), "e").unwrap();
        let c = check(&plan(r#"{"op":"copy","from":"docs","to":"d2"}"#), &f.root);
        assert!(c.can_run(), "{:?}", c.problems);
        let out = run(&f, &c);
        assert!(out.error.is_none(), "{:?}", out.error);
        let d2 = f.root.join("d2");
        let journal = script_runs::read_log(&out.run_dir.join("log.json")).unwrap();
        assert!(
            journal.entries.contains(&Entry::Copied {
                path: d2.join("sub/s.txt"),
                len: 1,
                sha256: hex::encode(Sha256::digest(b"s")),
            }),
            "{:?}",
            journal.entries
        );
        fs::write(d2.join("sub/theirs.txt"), "theirs").unwrap();
        // Same length, other contents.
        fs::write(d2.join("e.txt"), "E").unwrap();
        let u = script_runs::undo(&out.run_dir, Language::Korean).unwrap();
        assert!(!u.complete, "{u:?}");
        assert_eq!(tree(&d2), vec!["e.txt", "sub/", "sub/theirs.txt"]);
        assert!(
            u.skipped
                .iter()
                .any(|s| s.contains("e.txt'은(는) 복사한 뒤 내용이 바뀌어")),
            "{u:?}"
        );
        assert!(
            u.skipped
                .iter()
                .any(|s| s.contains("sub' 폴더는") && s.ends_with(": theirs.txt")),
            "{u:?}"
        );
        fs::remove_file(d2.join("sub/theirs.txt")).unwrap();
        fs::remove_file(d2.join("e.txt")).unwrap();
        let u = script_runs::undo(&out.run_dir, Language::Korean).unwrap();
        assert!(u.complete, "{u:?}");
        assert!(!d2.exists());
        assert_eq!(read(f.root.join("docs/sub/s.txt")), "s");
    }

    /// A copied file that grew or became a folder is not the copy either.
    #[test]
    fn an_undo_leaves_a_copied_name_that_is_no_longer_the_file() {
        let f = folder();
        let c = check(
            &plan(
                r#"{"op":"copy","from":"a.txt","to":"b.txt"},{"op":"copy","from":"a.txt","to":"c.txt"}"#,
            ),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        let out = run(&f, &c);
        assert!(out.error.is_none(), "{:?}", out.error);
        fs::write(f.root.join("b.txt"), "ab").unwrap();
        fs::remove_file(f.root.join("c.txt")).unwrap();
        fs::create_dir(f.root.join("c.txt")).unwrap();
        let u = script_runs::undo(&out.run_dir, Language::Korean).unwrap();
        assert!(!u.complete && u.skipped.len() == 2, "{u:?}");
        // A folder is not called a changed copy: it is not the copy at all.
        assert!(
            u.skipped
                .iter()
                .any(|s| s.contains("c.txt'은(는) 되돌리지 못했습니다")),
            "{u:?}"
        );
        assert_eq!(read(f.root.join("b.txt")), "ab");
        assert!(f.root.join("c.txt").is_dir());
    }

    /// The run's copies make no more files and folders than may be journaled.
    #[test]
    fn copies_stop_at_the_count_of_files_and_folders() {
        let f = folder();
        let go = AtomicBool::new(false);
        let mut cp = Copying {
            budget: COPY_LIMIT,
            cancel: &go,
            nonce: "",
            entries: 2,
        };
        let made = copy_new(&f.root.join("docs"), &f.root.join("d2"), &mut cp).unwrap();
        assert_eq!(made.len(), 2);
        assert_eq!(cp.entries, 0);
        let e = copy_new(&f.root.join("a.txt"), &f.root.join("d3"), &mut cp).unwrap_err();
        assert!(e.to_string().contains("more than"), "{e}");
        // Told in the user's language, like the check's own reason.
        assert_eq!(
            in_words(&e, Language::Korean),
            Why::CopyTooMany.message(Language::Korean)
        );
        assert!(!f.root.join("d3").exists());
    }

    /// Without random numbers a run stops before it makes its folder: no empty run
    /// is left to be listed or undone.
    #[test]
    fn a_run_without_random_numbers_leaves_no_run_folder() {
        let f = folder();
        let c = check(
            &plan(r#"{"op":"copy","from":"a.txt","to":"c.txt"}"#),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        NO_RANDOM.with(|n| n.set(true));
        let out = execute(&c, &f.runs, &AtomicBool::new(false), Language::English);
        NO_RANDOM.with(|n| n.set(false));
        let Err(e) = out else {
            panic!("ran without random numbers");
        };
        assert!(e.to_string().contains("random"), "{e}");
        let runs = fs::read_dir(&f.runs).map(|d| d.count()).unwrap_or(0);
        assert_eq!(runs, 0);
        assert!(!f.root.join("c.txt").exists());
    }

    /// Each run picks its own random nonce (64 bits) and writes a copy under a
    /// passing name that carries it, as the intent says.
    #[test]
    fn each_run_names_its_passing_names_with_its_own_nonce() {
        let f = folder();
        let c = check(
            &plan(r#"{"op":"copy","from":"a.txt","to":"c.txt"}"#),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let s2 = seen.clone();
        BEFORE_ACT.with(|h| {
            *h.borrow_mut() = Some(Box::new(move |journal: &Path| {
                let log = script_runs::read_log(journal).unwrap();
                if let Some(Entry::Intent {
                    part: Some(part),
                    nonce: Some(nonce),
                    ..
                }) = log.entries.last()
                {
                    let run = journal.parent().unwrap().file_name().unwrap();
                    let want = format!(".aifm-copy-{}-0-{nonce}.part", run.to_string_lossy());
                    assert_eq!(part.file_name().unwrap().to_string_lossy(), want);
                    s2.borrow_mut().push(nonce.clone());
                }
            }))
        });
        for _ in 0..2 {
            let out = run(&f, &c);
            assert!(out.error.is_none(), "{:?}", out.error);
            script_runs::undo(&out.run_dir, Language::Korean).unwrap();
        }
        BEFORE_ACT.with(|h| *h.borrow_mut() = None);
        let seen = seen.borrow();
        assert_eq!(seen.len(), 2);
        assert_ne!(seen[0], seen[1]);
        for n in seen.iter() {
            assert!(
                n.len() >= 16 && n.bytes().all(|b| b.is_ascii_hexdigit()),
                "{n}"
            );
        }
    }

    /// The names under `dir` that look like a copy's passing name.
    fn parts(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with(".aifm-copy-"))
            .collect()
    }

    /// A passing name that is someone else's (made right before the copy: the name
    /// carries the run's id) is left alone with what is in it.
    #[test]
    fn a_passing_name_that_is_not_ours_is_left_alone() {
        let f = folder();
        let c = check(
            &plan(r#"{"op":"copy","from":"a.txt","to":"c.txt"}"#),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        let theirs = Rc::new(RefCell::new(PathBuf::new()));
        let t2 = theirs.clone();
        BEFORE_ACT.with(|h| {
            *h.borrow_mut() = Some(Box::new(move |journal: &Path| {
                let log = script_runs::read_log(journal).unwrap();
                let Some(Entry::Intent {
                    part: Some(part), ..
                }) = log.entries.last()
                else {
                    panic!("{log:?}")
                };
                fs::write(part, "theirs").unwrap();
                *t2.borrow_mut() = part.clone();
            }))
        });
        let out = run(&f, &c);
        BEFORE_ACT.with(|h| *h.borrow_mut() = None);
        let e = out.error.unwrap();
        assert!(e.contains("숨은 이름 '.aifm-copy-"), "{e}");
        assert!(
            e.contains("이미 있어 복사하지 않았습니다(이 프로그램이 만든 것이 아니라"),
            "{e}"
        );
        assert!(out.rolled_back.unwrap().complete);
        assert_eq!(read(theirs.borrow().clone()), "theirs");
        assert!(!f.root.join("c.txt").exists());
        let on_disk = script_runs::read_log(&out.run_dir.join("log.json")).unwrap();
        assert_eq!(on_disk.entries, vec![]);
    }

    /// A folder mounted inside the working folder is another drive too: making
    /// something there is told in the review.
    #[cfg(unix)]
    #[test]
    fn a_new_item_in_a_mounted_folder_is_told() {
        use std::os::unix::fs::MetadataExt;
        let dev = |p: &str| fs::metadata(p).map(|m| m.dev()).ok();
        // `/` holds the temp folder and has `/dev/shm` mounted inside it.
        let runs = tempfile::tempdir().unwrap();
        if dev("/dev/shm").is_none()
            || dev("/dev/shm") == dev("/")
            || dev("/") != dev(runs.path().to_str().unwrap())
        {
            crate::fs_safe::skip_environment("no mount inside /");
            return;
        }
        let name = format!("dev/shm/aifm-v13-{}", std::process::id());
        let mkdir = plan(&format!(r#"{{"op":"mkdir","path":"{name}"}}"#));
        let c = check_in(&mkdir, Path::new("/"), Some(runs.path()));
        assert!(c.can_run(), "{:?}", c.problems);
        assert!(c.new_items_stay);
        assert!(
            c.notes(Language::Korean)[0].contains("마운트된 폴더"),
            "{:?}",
            c.notes(Language::Korean)
        );
        // On the working folder's own drive, nothing to tell.
        let here = plan(r#"{"op":"mkdir","path":"tmp/aifm-v13-here"}"#);
        let c = check_in(&here, Path::new("/"), Some(runs.path()));
        assert!(c.can_run(), "{:?}", c.problems);
        assert!(!c.new_items_stay);
    }

    /// Long Windows paths get the `\\?\` form only when it means the same path.
    #[test]
    fn long_windows_paths_are_put_in_the_long_form_only_when_safe() {
        assert_eq!(
            verbatim(r"C:\work\a.txt").as_deref(),
            Some(r"\\?\C:\work\a.txt")
        );
        assert_eq!(
            verbatim(r"\\server\share\a.txt").as_deref(),
            Some(r"\\?\UNC\server\share\a.txt")
        );
        for left in [
            r"\\?\C:\work\a.txt",
            r"\\.\pipe\x",
            r"C:\work/a.txt",
            r"C:\work\..\a.txt",
            r"C:\work\.\a.txt",
            r"C:\work\\a.txt",
            r"C:\work\a.",
            r"C:\work\a ",
            r"C:\",
            r"C:a.txt",
            r"work\a.txt",
        ] {
            assert_eq!(verbatim(left), None, "{left}");
        }
    }

    /// A journal that still cannot be written after the rollback is told in the notes.
    #[test]
    fn a_journal_left_unwritable_is_told() {
        let f = folder();
        let c = check(
            &plan(
                r#"{"op":"move","from":"a.txt","to":"x.txt"},{"op":"move","from":"docs/b.txt","to":"b.txt"}"#,
            ),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        BEFORE_ACT.with(|h| {
            *h.borrow_mut() = Some(Box::new(|journal: &Path| {
                // From step 1 on, nothing can be written under that name.
                if journal.is_file() {
                    fs::remove_file(journal).unwrap();
                    fs::create_dir_all(journal.join("in-the-way")).unwrap();
                }
            }))
        });
        let out = run(&f, &c);
        BEFORE_ACT.with(|h| *h.borrow_mut() = None);
        // Step 1 moved, then could not record it as done.
        assert_eq!(out.done, 0, "{:?}", out.error);
        assert!(out.rolled_back.unwrap().complete);
        assert!(!f.root.join("x.txt").exists());
        assert_eq!(read(f.root.join("a.txt")), "a");
        assert_eq!(read(f.root.join("docs/b.txt")), "b");
        assert!(
            out.log.notes.iter().any(|n| n.starts_with("log.json: ")),
            "{:?}",
            out.log.notes
        );
    }

    /// A move is journaled before it runs. One that fails leaves no step to take back,
    /// and one journaled but never run (the app ended) is skipped by undo.
    #[test]
    fn a_move_is_journaled_before_it_runs() {
        let f = folder();
        let c = check(
            &plan(
                r#"{"op":"move","from":"docs/b.txt","to":"b.txt"},{"op":"move","from":"a.txt","to":"docs/a.txt"}"#,
            ),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        // Put there after the review: step 2 cannot move.
        fs::write(f.root.join("docs/a.txt"), "other").unwrap();
        let out = run(&f, &c);
        assert_eq!(out.done, 1);
        // In words, not the system's text and number.
        let e = out.error.clone().unwrap();
        assert!(
            e.contains("같은 이름이 이미 있습니다") && !e.contains("os error"),
            "{e}"
        );
        assert!(out.rolled_back.unwrap().complete);
        assert_eq!(read(f.root.join("a.txt")), "a");
        assert_eq!(read(f.root.join("docs/a.txt")), "other");
        assert_eq!(read(f.root.join("docs/b.txt")), "b");
        // Journaled, then the app ended before the rename.
        let dir = f.runs.join("crash");
        fs::create_dir_all(&dir).unwrap();
        let log = RunLog {
            root: f.root.clone(),
            entries: vec![Entry::Moved {
                from: f.root.join("a.txt"),
                to: f.root.join("z.txt"),
                dir: false,
            }],
            notes: Vec::new(),
            undone: false,
            done: Vec::new(),
        };
        script_runs::write_log(&dir.join("log.json"), &log).unwrap();
        assert!(script_runs::undo(&dir, Language::Korean).unwrap().complete);
        assert_eq!(read(f.root.join("a.txt")), "a");
    }

    /// A step runs only on the kind of thing it was approved for.
    #[test]
    fn a_file_that_became_a_folder_is_not_touched() {
        for op in [
            r#"{"op":"trash","path":"a.txt"}"#,
            r#"{"op":"move","from":"a.txt","to":"z.txt"}"#,
            r#"{"op":"copy","from":"a.txt","to":"z.txt"}"#,
        ] {
            let f = folder();
            let c = check(&plan(op), &f.root);
            assert!(c.can_run() && !c.steps[0].dir, "{:?}", c.problems);
            fs::remove_file(f.root.join("a.txt")).unwrap();
            fs::create_dir(f.root.join("a.txt")).unwrap();
            fs::write(f.root.join("a.txt/in.txt"), "in").unwrap();
            // A new check sees a different list, so the review asks again.
            assert_ne!(check(&plan(op), &f.root).steps, c.steps);
            let out = run(&f, &c);
            assert_eq!(out.done, 0, "{op}");
            assert!(out.error.is_some(), "{op}");
            assert_eq!(read(f.root.join("a.txt/in.txt")), "in");
            assert!(!f.root.join("z.txt").exists());
        }
        let f = folder();
        let c = check(&plan(r#"{"op":"mkdir","path":"n"}"#), &f.root);
        assert!(c.steps[0].dir);
    }

    /// A copy may read and write, never run, and the review says so.
    #[cfg(unix)]
    #[test]
    fn a_copy_does_not_keep_the_permission_to_run() {
        use std::os::unix::fs::PermissionsExt;
        let f = folder();
        let mode = |p: PathBuf| fs::metadata(p).unwrap().permissions().mode() & 0o7777;
        fs::write(f.root.join("run.sh"), "#!/bin/sh").unwrap();
        fs::set_permissions(f.root.join("run.sh"), fs::Permissions::from_mode(0o6755)).unwrap();
        fs::set_permissions(f.root.join("a.txt"), fs::Permissions::from_mode(0o640)).unwrap();
        let c = check(
            &plan(
                r#"{"op":"copy","from":"run.sh","to":"r2.sh"},{"op":"copy","from":"a.txt","to":"a2.txt"}"#,
            ),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        assert_eq!(c.exec_dropped, vec!["run.sh".to_string()]);
        assert_eq!(c.notes(Language::Korean).len(), 1);
        assert!(c.notes(Language::Korean)[0].contains("실행 권한 제거됨"));
        assert!(c.notes(Language::English)[0].contains("Execute permission removed"));
        let out = run(&f, &c);
        assert_eq!(out.done, 2, "{:?}", out.error);
        assert_eq!(mode(f.root.join("r2.sh")), 0o644);
        assert_eq!(mode(f.root.join("a2.txt")), 0o640);
        assert_eq!(mode(f.root.join("run.sh")), 0o6755);
        // A plain move keeps the file as it is and says nothing.
        let c = check(
            &plan(r#"{"op":"move","from":"run.sh","to":"m.sh"}"#),
            &f.root,
        );
        assert!(c.exec_dropped.is_empty() && c.notes(Language::Korean).is_empty());
    }

    /// A trash step whose move fails leaves nothing to undo: the rollback is complete
    /// and the file is where it was.
    #[cfg(unix)]
    #[test]
    fn a_trash_that_cannot_move_is_not_left_in_the_journal() {
        use std::os::unix::fs::PermissionsExt;
        let f = folder();
        let locked = f.root.join("docs");
        let c = check(&plan(r#"{"op":"trash","path":"docs/b.txt"}"#), &f.root);
        assert!(c.can_run(), "{:?}", c.problems);
        let Some(_readonly) = crate::test_perm::readonly_dir_or_skip(
            &locked,
            "a_trash_that_cannot_move_is_not_left_in_the_journal",
        ) else {
            return;
        };
        let out = run(&f, &c);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(out.done, 0);
        assert!(out.error.is_some());
        let undone = out.rolled_back.unwrap();
        assert!(undone.complete && undone.skipped.is_empty(), "{undone:?}");
        assert_eq!(read(f.root.join("docs/b.txt")), "b");
    }

    /// N20/N21/N21b: every step is in the journal on disk before it acts, so a crash
    /// at any point leaves a record that undo can follow.
    #[test]
    fn every_step_is_on_disk_in_the_journal_before_it_acts() {
        let f = folder();
        let c = check(
            &plan(
                r#"{"op":"mkdir","path":"n"},{"op":"copy","from":"a.txt","to":"n/c.txt"},{"op":"move","from":"docs/b.txt","to":"n/b.txt"},{"op":"trash","path":"a.txt"}"#,
            ),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let s2 = seen.clone();
        BEFORE_ACT.with(|h| {
            *h.borrow_mut() = Some(Box::new(move |journal: &Path| {
                let log = script_runs::read_log(journal).unwrap();
                // What the newest entry names is not changed yet.
                let state = match log.entries.last().unwrap() {
                    Entry::Created { path, .. } => ("created", path.exists()),
                    Entry::MadeDir { path } => ("made", path.exists()),
                    Entry::Copied { path, .. } => ("copied", path.exists()),
                    Entry::Intent { part, to, .. } => (
                        "intent",
                        part.as_ref().is_some_and(|p| p.exists()) || to.exists(),
                    ),
                    Entry::Moved { to, .. } => ("moved", to.exists()),
                    Entry::Trashed { original, .. } => ("trashed", !original.exists()),
                    Entry::BackedUp { .. } => ("backup", true),
                };
                s2.borrow_mut().push((log.entries.len(), state));
            }));
        });
        let out = run(&f, &c);
        BEFORE_ACT.with(|h| *h.borrow_mut() = None);
        assert_eq!(out.done, 4, "{:?}", out.error);
        assert_eq!(
            *seen.borrow(),
            vec![
                // The folder's and the copy's intents; their names are journaled
                // once they are there.
                (1, ("intent", false)),
                (3, ("intent", false)),
                (5, ("moved", false)),
                (6, ("trashed", false)),
            ]
        );
    }

    /// K1: a copy cut short leaves nothing under the planned name, and what it wrote
    /// is in the journal to be taken back.
    #[test]
    fn a_copy_cut_short_never_has_the_planned_name() {
        let f = folder();
        let c = check(
            &plan(r#"{"op":"copy","from":"a.txt","to":"c.txt"}"#),
            &f.root,
        );
        assert!(c.can_run(), "{:?}", c.problems);
        let run_dir = f.runs.join("r");
        fs::create_dir_all(&run_dir).unwrap();
        let journal = run_dir.join("log.json");
        let mut log = RunLog {
            root: c.root.clone(),
            entries: Vec::new(),
            notes: Vec::new(),
            undone: false,
            done: Vec::new(),
        };
        let stop = AtomicBool::new(false);
        // One byte over a budget of none: it fails after writing.
        let nonce = "0123456789abcdef";
        let mut cp = Copying {
            budget: 0,
            cancel: &stop,
            nonce,
            entries: COPY_ENTRY_LIMIT,
        };
        let e = run_step(&c, &c.steps[0], 0, &run_dir, &journal, &mut log, &mut cp);
        assert!(e.is_err());
        assert!(!f.root.join("c.txt").exists());
        let on_disk = script_runs::read_log(&journal).unwrap();
        // Only the intent: the planned name is never the run's until the copy is there.
        let part = match &on_disk.entries[..] {
            [Entry::Intent {
                part: Some(part),
                to,
                src_hash: Some(src_hash),
                src_len: Some(1),
                nonce: Some(n),
                ..
            }] => {
                assert_eq!(to, &f.root.join("c.txt"));
                assert_eq!(src_hash, &hex::encode(Sha256::digest(b"a")));
                assert_eq!(n, nonce);
                part.clone()
            }
            other => panic!("{other:?}"),
        };
        assert_eq!(part, f.root.join(format!(".aifm-copy-r-0-{nonce}.part")));
        assert!(part.exists());
        let mut log = on_disk;
        assert!(script_runs::undo_in(&run_dir, &mut log, Language::Korean).complete);
        assert!(!part.exists() && !f.root.join("c.txt").exists());
        // A whole copy keeps only its own name.
        let out = run(&f, &c);
        assert_eq!(out.done, 1, "{:?}", out.error);
        assert_eq!(read(f.root.join("c.txt")), "a");
        let names: Vec<_> = fs::read_dir(&f.root)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert!(
            !names.iter().any(|n| n.to_string_lossy().ends_with(".part")),
            "{names:?}"
        );
    }

    /// A stop request is seen inside a copy, not only between steps.
    #[test]
    fn a_copy_stops_when_asked() {
        let f = folder();
        let stop = AtomicBool::new(true);
        let mut cp = Copying {
            budget: COPY_LIMIT,
            cancel: &stop,
            nonce: "",
            entries: COPY_ENTRY_LIMIT,
        };
        let e = copy_new(&f.root.join("docs"), &f.root.join("d2"), &mut cp).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::Interrupted);
        assert!(!f.root.join("d2").exists());
        // A single file too.
        let e = copy_new(&f.root.join("a.txt"), &f.root.join("a2.txt"), &mut cp).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::Interrupted);
        assert!(!f.root.join("a2.txt").exists());
    }

    /// Hinata C01: a folder the plan made, or filled, is counted with what is in it
    /// at that point, so copies of it cannot pass the caps.
    #[test]
    fn copies_count_what_the_plan_put_in_a_folder() {
        let f = folder();
        let big = Limits {
            copy_entries: 100,
            ..LIMITS
        };
        // docs (2) into n, then n with docs in it (3).
        let nested = plan(
            r#"{"op":"mkdir","path":"n"},{"op":"copy","from":"docs","to":"n/d"},{"op":"copy","from":"n","to":"m"}"#,
        );
        let c = check_with(&nested, &f.root, big);
        assert!(c.can_run(), "{:?}", c.problems);
        assert_eq!(c.copy_bytes, 2);
        let four = Limits {
            copy_entries: 4,
            ..LIMITS
        };
        assert_eq!(
            whys(&check_with(&nested, &f.root, four)),
            vec![Why::CopyTooMany]
        );
        assert!(check_with(
            &plan(r#"{"op":"mkdir","path":"n"},{"op":"copy","from":"docs","to":"n/d"}"#),
            &f.root,
            four
        )
        .can_run());
        // Folders the plan made inside a new folder count too.
        let one = Limits {
            copy_entries: 1,
            ..LIMITS
        };
        let c = check_with(
            &plan(r#"{"op":"mkdir","path":"n/sub"},{"op":"copy","from":"n","to":"m"}"#),
            &f.root,
            one,
        );
        assert_eq!(whys(&c), vec![Why::CopyTooMany]);
        // A file moved into a folder on disk is copied with it; one moved out is not.
        let c = check(
            &plan(
                r#"{"op":"move","from":"a.txt","to":"docs/a.txt"},{"op":"copy","from":"docs","to":"d2"}"#,
            ),
            &f.root,
        );
        assert_eq!(c.copy_bytes, 2, "{:?}", c.problems);
        let c = check(
            &plan(
                r#"{"op":"move","from":"docs/b.txt","to":"b.txt"},{"op":"copy","from":"docs","to":"d2"}"#,
            ),
            &f.root,
        );
        assert_eq!(c.copy_bytes, 0, "{:?}", c.problems);
    }

    /// Drop writes the abandoned line on the lock handle only when the path
    /// is still that regular file. A symlink to the same inode is not
    /// followed (`O_NOFOLLOW`). A different regular file, including a hard
    /// link put at the lock name, fails the `(dev, ino)` check. Either miss
    /// leaves the hidden file on the public name and does not append
    /// `aifm-abandoned`.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn an_abandoned_mark_does_not_follow_a_lock_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let public = dir.join("notes.txt");
        let parent = ParentDir::open(&public).unwrap();
        let mut held = hold_secret(&parent).unwrap();
        let lock = secret_file(&parent.dir, held.name(), ".lock");
        let secret = secret_file(&parent.dir, held.name(), "");
        fs::write(&secret, b"hidden-bytes").unwrap();
        held.arm();
        let same = dir.join("same-inode");
        fs::hard_link(&lock, &same).unwrap();
        fs::remove_file(&lock).unwrap();
        std::os::unix::fs::symlink(&same, &lock).unwrap();
        drop(held);
        let marked = fs::read(&same).unwrap();
        assert!(
            !marked
                .windows(b"aifm-abandoned:".len())
                .any(|w| w == b"aifm-abandoned:"),
            "followed the lock symlink"
        );
        assert!(
            fs::symlink_metadata(&lock)
                .unwrap()
                .file_type()
                .is_symlink(),
            "replaced lock name was removed"
        );
        assert_eq!(fs::read(&public).unwrap(), b"hidden-bytes");

        let public = dir.join("other.txt");
        let parent = ParentDir::open(&public).unwrap();
        let mut held = hold_secret(&parent).unwrap();
        let lock = secret_file(&parent.dir, held.name(), ".lock");
        let secret = secret_file(&parent.dir, held.name(), "");
        fs::write(&secret, b"hidden-bytes").unwrap();
        held.arm();
        let original = dir.join("original-lock");
        fs::hard_link(&lock, &original).unwrap();
        fs::remove_file(&lock).unwrap();
        let user = dir.join("user-data.txt");
        let user_bytes = b"keep-these-bytes";
        fs::write(&user, user_bytes).unwrap();
        fs::hard_link(&user, &lock).unwrap();
        drop(held);
        assert_eq!(fs::read(&user).unwrap(), user_bytes);
        assert_eq!(
            fs::read(&lock).unwrap(),
            user_bytes,
            "replaced lock name was removed"
        );
        let marked = fs::read(&original).unwrap();
        assert!(
            !marked
                .windows(b"aifm-abandoned:".len())
                .any(|w| w == b"aifm-abandoned:"),
            "marked a different file"
        );
        assert_eq!(fs::read(&public).unwrap(), b"hidden-bytes");
    }

    /// The lock path is the only name of the user's bytes. A different
    /// `(dev, ino)` is not removed, so those bytes stay.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_replaced_lock_name_keeps_its_only_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let public = dir.join("notes.txt");
        let parent = ParentDir::open(&public).unwrap();
        let mut held = hold_secret(&parent).unwrap();
        let lock = secret_file(&parent.dir, held.name(), ".lock");
        let secret = secret_file(&parent.dir, held.name(), "");
        fs::write(&secret, b"hidden-bytes").unwrap();
        held.arm();
        fs::remove_file(&lock).unwrap();
        let user_bytes = b"only-copy";
        fs::write(&lock, user_bytes).unwrap();
        drop(held);
        assert_eq!(
            fs::read(&lock).unwrap(),
            user_bytes,
            "replaced lock name was removed"
        );
        assert_eq!(fs::read(&public).unwrap(), b"hidden-bytes");
    }

    /// `-2` through `-98` are taken, so the hidden bytes land on
    /// `{name}.aifm-linkkept-99`. Stopping the loop at 98 leaves them hidden.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_visible_place_uses_linkkept_99_when_earlier_names_are_taken() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let public = dir.join("notes.txt");
        fs::write(&public, b"public-taken").unwrap();
        fs::write(dir.join("notes.txt.aifm-linkkept"), b"linkkept-taken").unwrap();
        for n in 2..99u32 {
            fs::write(
                dir.join(format!("notes.txt.aifm-linkkept-{n}")),
                format!("taken-{n}"),
            )
            .unwrap();
        }
        let parent = ParentDir::open(&public).unwrap();
        let mut held = hold_secret(&parent).unwrap();
        let lock = secret_file(&parent.dir, held.name(), ".lock");
        let secret = secret_file(&parent.dir, held.name(), "");
        fs::write(&secret, b"hidden-bytes").unwrap();
        held.arm();
        let user = dir.join("user-data.txt");
        fs::write(&user, b"keep-these-bytes").unwrap();
        fs::remove_file(&lock).unwrap();
        std::os::unix::fs::symlink(&user, &lock).unwrap();
        drop(held);
        assert_eq!(
            fs::read(dir.join("notes.txt.aifm-linkkept-99")).unwrap(),
            b"hidden-bytes"
        );
        assert_eq!(fs::read(&public).unwrap(), b"public-taken");
        assert_eq!(
            fs::read(dir.join("notes.txt.aifm-linkkept")).unwrap(),
            b"linkkept-taken"
        );
        assert_eq!(
            fs::read(dir.join("notes.txt.aifm-linkkept-2")).unwrap(),
            b"taken-2"
        );
        assert_eq!(
            fs::read(dir.join("notes.txt.aifm-linkkept-98")).unwrap(),
            b"taken-98"
        );
        assert_eq!(fs::read(&user).unwrap(), b"keep-these-bytes");
    }

    /// A FIFO at the public name is present, and opening it does not wait
    /// for a writer. Without `O_NONBLOCK` this open blocks.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_fifo_public_name_is_present_and_does_not_block() {
        use std::os::unix::ffi::OsStrExt;
        let tmp = tempfile::tempdir().unwrap();
        let fifo = tmp.path().join("notes.txt");
        let path_c = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: `path_c` is NUL-terminated and lives across `mkfifo`.
        let rc = unsafe { libc::mkfifo(path_c.as_ptr(), 0o600) };
        assert_eq!(rc, 0, "{}", std::io::Error::last_os_error());
        let (tx, rx) = std::sync::mpsc::channel();
        let opened = fifo.clone();
        let handle = std::thread::spawn(move || {
            let parent = ParentDir::open(&opened).unwrap();
            let absent = name_absent(&parent, parent.name());
            let _ = tx.send(absent);
        });
        let result = rx.recv_timeout(std::time::Duration::from_secs(2));
        if result.is_err() {
            let _ = fs::OpenOptions::new().write(true).open(&fifo);
        }
        let _ = handle.join();
        match result {
            Ok(absent) => assert!(!absent, "a fifo was treated as absent"),
            Err(_) => panic!("opening the fifo blocked"),
        }
    }

    /// `O_NOFOLLOW` does not reject a pipe. `is_file` does. Without it the
    /// open returns the pipe.
    #[cfg(target_os = "linux")]
    #[test]
    fn open_lock_nofollow_rejects_a_fifo() {
        use std::os::unix::ffi::OsStrExt;
        let tmp = tempfile::tempdir().unwrap();
        let fifo = tmp.path().join("lock");
        let path_c = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: `path_c` is NUL-terminated and lives across `mkfifo`.
        let rc = unsafe { libc::mkfifo(path_c.as_ptr(), 0o600) };
        assert_eq!(rc, 0, "{}", std::io::Error::last_os_error());
        assert!(
            open_lock_nofollow(&fifo).is_err(),
            "a fifo was opened as a lock"
        );
        assert!(fs::symlink_metadata(&fifo).is_ok());
    }

    /// The private name has no original component. The intended name is only
    /// on the open lock handle. Replacing the lock path must not hide the
    /// secret or delete the user's only bytes.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_long_name_is_read_from_the_open_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let long = "a".repeat(240);
        let public = dir.join(&long);
        let parent = ParentDir::open(&public).unwrap();
        let mut held = hold_secret(&parent).unwrap();
        let private = held.name().to_string_lossy().into_owned();
        assert!(
            !private.contains(&long),
            "the long name was stored in the private name"
        );
        let lock = secret_file(&parent.dir, held.name(), ".lock");
        let secret = secret_file(&parent.dir, held.name(), "");
        fs::write(&secret, b"hidden-bytes").unwrap();
        held.arm();
        fs::remove_file(&lock).unwrap();
        fs::write(&lock, b"only-copy").unwrap();
        drop(held);
        assert_eq!(fs::read(&public).unwrap(), b"hidden-bytes");
        assert_eq!(fs::read(&lock).unwrap(), b"only-copy");
        assert!(!secret.exists(), "secret stayed hidden");
    }

    /// The public name through `.aifm-linkkept-99` are taken. The secret still
    /// moves to `aifm-reserve-kept`, and the user's only bytes at the lock
    /// path stay.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_full_visible_set_lands_on_reserve_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let public = dir.join("notes.txt");
        fs::write(&public, b"public-taken").unwrap();
        fs::write(dir.join("notes.txt.aifm-linkkept"), b"linkkept-taken").unwrap();
        for n in 2..100u32 {
            fs::write(
                dir.join(format!("notes.txt.aifm-linkkept-{n}")),
                format!("taken-{n}"),
            )
            .unwrap();
        }
        let parent = ParentDir::open(&public).unwrap();
        let mut held = hold_secret(&parent).unwrap();
        let lock = secret_file(&parent.dir, held.name(), ".lock");
        let secret = secret_file(&parent.dir, held.name(), "");
        fs::write(&secret, b"hidden-bytes").unwrap();
        held.arm();
        fs::remove_file(&lock).unwrap();
        fs::write(&lock, b"only-copy").unwrap();
        drop(held);
        assert_eq!(
            fs::read(dir.join("aifm-reserve-kept")).unwrap(),
            b"hidden-bytes"
        );
        assert_eq!(fs::read(&lock).unwrap(), b"only-copy");
        assert_eq!(fs::read(&public).unwrap(), b"public-taken");
        assert!(!secret.exists(), "secret stayed hidden");
    }

    /// Not armed yet. The lock name is the only link to the user's bytes.
    /// `remove_file` in this drop branch deletes them.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn an_unarmed_drop_keeps_a_replaced_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let public = tmp.path().join("notes.txt");
        let parent = ParentDir::open(&public).unwrap();
        let held = hold_secret(&parent).unwrap();
        let lock = secret_file(&parent.dir, held.name(), ".lock");
        fs::remove_file(&lock).unwrap();
        fs::write(&lock, b"only-copy").unwrap();
        drop(held);
        assert_eq!(fs::read(&lock).unwrap(), b"only-copy");
    }

    /// Armed, and the private name is already gone. The other drop branch
    /// still has to leave a replaced lock in place.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_missing_secret_drop_keeps_a_replaced_lock() {
        let tmp = tempfile::tempdir().unwrap();
        let public = tmp.path().join("notes.txt");
        let parent = ParentDir::open(&public).unwrap();
        let mut held = hold_secret(&parent).unwrap();
        held.arm();
        let lock = secret_file(&parent.dir, held.name(), ".lock");
        fs::remove_file(&lock).unwrap();
        fs::write(&lock, b"only-copy").unwrap();
        drop(held);
        assert_eq!(fs::read(&lock).unwrap(), b"only-copy");
    }

    /// The name changes after the identity check and before the unlink. The
    /// second stat leaves the planted file. `remove_file` deletes it.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn remove_lock_if_ours_leaves_a_file_swapped_before_unlink() {
        struct ClearSwap;
        impl Drop for ClearSwap {
            fn drop(&mut self) {
                LOCK_REMOVE_SWAP.with(|slot| slot.set(None));
            }
        }
        let _clear = ClearSwap;
        let tmp = tempfile::tempdir().unwrap();
        let lock = tmp.path().join("held.lock");
        fs::write(&lock, b"ours").unwrap();
        let file = fs::File::open(&lock).unwrap();
        let key = reservation_key(&file).unwrap();
        drop(file);
        fn swap(path: &Path) {
            let aside = path.with_file_name("original-lock");
            fs::rename(path, &aside).unwrap();
            fs::write(path, b"planted-user").unwrap();
        }
        LOCK_REMOVE_SWAP.with(|slot| slot.set(Some(swap)));
        remove_lock_if_ours(&lock, key);
        assert_eq!(fs::read(&lock).unwrap(), b"planted-user");
        assert_eq!(fs::read(tmp.path().join("original-lock")).unwrap(), b"ours");
    }

    /// The opened file is already a different inode. The reservation-key
    /// comparison returns before the second stat. The hook would put our
    /// file back, and the second stat would then unlink it. Removing only
    /// that comparison runs the hook.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_reservation_key_mismatch_returns_before_unlink() {
        struct ClearSwap;
        impl Drop for ClearSwap {
            fn drop(&mut self) {
                LOCK_REMOVE_SWAP.with(|slot| slot.set(None));
            }
        }
        let _clear = ClearSwap;
        let tmp = tempfile::tempdir().unwrap();
        let lock = tmp.path().join("held.lock");
        fs::write(&lock, b"ours").unwrap();
        let file = fs::File::open(&lock).unwrap();
        let key = reservation_key(&file).unwrap();
        drop(file);
        let aside = tmp.path().join("original-lock");
        fs::rename(&lock, &aside).unwrap();
        fs::write(&lock, b"planted-user").unwrap();
        fn put_ours_back(path: &Path) {
            let planted = path.with_file_name("planted-aside");
            fs::rename(path, &planted).unwrap();
            let aside = path.with_file_name("original-lock");
            fs::rename(&aside, path).unwrap();
        }
        LOCK_REMOVE_SWAP.with(|slot| slot.set(Some(put_ours_back)));
        remove_lock_if_ours(&lock, key);
        assert_eq!(fs::read(&lock).unwrap(), b"planted-user");
        assert_eq!(fs::read(&aside).unwrap(), b"ours");
    }
}
