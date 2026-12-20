//! Running an approved script so it can be undone.
//!
//! Before the script runs, [`prepare`] copies every file it will overwrite into a
//! folder of its own under `script-runs/`. The script runs without its delete lines
//! ([`without_deletes`]); after it ends well, [`finish`] moves the paths it would
//! have deleted into that folder's `trash/` instead and writes `log.json`. [`undo`]
//! reads the log back in reverse order. Nothing here deletes a file: what undo takes
//! away goes to the run's `undo/` folder.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::config::Language;
use crate::script_safety::{within, ChangeKind, Plan};

/// One sentence in Korean, English, Japanese, Simplified Chinese, Spanish, German.
/// Each arm is a real format string, so `{name}` placeholders stay as written.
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

/// The most the backups of one run may take.
pub const BACKUP_LIMIT: u64 = 1 << 30;

/// One thing the app did or saw during a run, in the order it happened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Entry {
    /// A path the script would have deleted, moved here instead.
    Trashed {
        original: PathBuf,
        stored: PathBuf,
        dir: bool,
    },
    /// A copy of what the script was about to overwrite.
    BackedUp {
        original: PathBuf,
        stored: PathBuf,
        dir: bool,
    },
    /// A path that was not there before the script ran.
    Created { path: PathBuf, dir: bool },
    /// A folder the run made empty, or one a copy made. Only what the journal names
    /// inside it is the run's: its own entries, later in the journal, are taken back
    /// first, and the folder is removed only once it is empty. Anything else in it
    /// keeps it.
    MadeDir { path: PathBuf },
    /// A file a copy made, `len` bytes with SHA-256 `sha256`. It is taken back only
    /// while it is still that file: one changed or put there by someone else stays.
    Copied {
        path: PathBuf,
        len: u64,
        sha256: String,
    },
    /// A new folder about to be made at `to`, or a copy about to be written under the
    /// passing name `part` and renamed to `to`. Only `part` is the run's, and only
    /// while its name carries the run's random `nonce` and it is no larger than the
    /// source was (`src_len` bytes): `to` is the run's once a `Created` entry says
    /// so. `src_hash` (SHA-256 of a copy's source) is a clue for finding a copy a
    /// crash left at `to`, not a claim to it.
    Intent {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        part: Option<PathBuf>,
        to: PathBuf,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        src_hash: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        src_len: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        nonce: Option<String>,
        dir: bool,
    },
    /// A path that was at `from` before the script ran, and is now at `to`.
    Moved {
        from: PathBuf,
        to: PathBuf,
        dir: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunLog {
    pub root: PathBuf,
    pub entries: Vec<Entry>,
    /// What could not be done, in the words of the run.
    pub notes: Vec<String>,
    /// Every entry was undone.
    pub undone: bool,
    /// The entries undone so far.
    #[serde(default)]
    pub done: Vec<usize>,
}

/// A run between [`prepare`] and [`finish`].
#[derive(Debug)]
pub struct Run {
    pub dir: PathBuf,
    log: RunLog,
    /// For each change of the plan: did its destination and its source exist before.
    existed: Vec<(bool, bool)>,
}

impl Run {
    pub fn log_path(&self) -> PathBuf {
        self.dir.join("log.json")
    }
}

/// Makes the run's folder under `runs_root` and backs up what the script will
/// overwrite.
pub fn prepare(plan: &Plan, root: &Path, runs_root: &Path) -> io::Result<Run> {
    let mut run = Run {
        dir: new_run_dir(runs_root)?,
        log: RunLog {
            root: root.to_path_buf(),
            entries: Vec::new(),
            notes: Vec::new(),
            undone: false,
            done: Vec::new(),
        },
        existed: Vec::new(),
    };
    let mut budget = BACKUP_LIMIT;
    for (i, c) in plan.changes.iter().enumerate() {
        let to_existed = fs::symlink_metadata(&c.to).is_ok();
        let from_existed = c
            .from
            .as_deref()
            .is_some_and(|f| fs::symlink_metadata(f).is_ok());
        run.existed.push((to_existed, from_existed));
        let overwrites = matches!(
            c.kind,
            ChangeKind::Write | ChangeKind::Copy | ChangeKind::Move
        );
        if overwrites && to_existed && !backed_up(&run.log, &c.to) {
            let stored = slot(&run.dir.join("backup"), i, &c.to);
            copy_tree(&c.to, &stored, &mut budget)?;
            run.log.entries.push(Entry::BackedUp {
                original: c.to.clone(),
                dir: is_dir(&stored),
                stored,
            });
        }
    }
    write_log(&run.log_path(), &run.log)?;
    Ok(run)
}

/// A new folder for one run under `runs_root`, named after the time.
pub(crate) fn new_run_dir(runs_root: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(runs_root)?;
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let mut dir = runs_root.join(&stamp);
    let mut n = 1;
    while let Err(e) = fs::create_dir(&dir) {
        if e.kind() != io::ErrorKind::AlreadyExists {
            return Err(e);
        }
        n += 1;
        dir = runs_root.join(format!("{stamp}-{n}"));
    }
    Ok(dir)
}

fn backed_up(log: &RunLog, p: &Path) -> bool {
    log.entries
        .iter()
        .any(|e| matches!(e, Entry::BackedUp { original, .. } if original == p))
}

/// `<base>/<i>/<file name of p>`.
pub(crate) fn slot(base: &Path, i: usize, p: &Path) -> PathBuf {
    let name = p
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| "item".into());
    base.join(i.to_string()).join(name)
}

/// `script` with the plan's delete lines turned into comments: the app does those
/// after the script.
pub fn without_deletes(script: &str, plan: &Plan) -> String {
    let lines = plan.delete_lines();
    script
        .lines()
        .enumerate()
        .map(|(i, l)| {
            if lines.contains(&(i + 1)) {
                format!("# (moved to the app trash after the script) {l}")
            } else {
                l.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Records what the script changed and, if it ended well, moves the paths it would
/// have deleted into the run's trash. Writes `log.json`.
pub fn finish(mut run: Run, plan: &Plan, ended_well: bool, lang: Language) -> RunLog {
    let moved = tracks(plan, &run.existed);
    run.log.entries.extend(moved);
    let deletes = plan
        .changes
        .iter()
        .enumerate()
        .filter(|(_, c)| c.kind == ChangeKind::Delete);
    for (i, c) in deletes {
        if !ended_well {
            run.log.notes.push(say!(
                lang,
                [
                    "스크립트가 실패해서 '{}'은(는) 지우지 않았습니다.",
                    "The script failed, so '{}' was not deleted.",
                    "スクリプトが失敗したので '{}' は削除しませんでした。",
                    "脚本失败，因此没有删除 '{}'。",
                    "El script falló, así que '{}' no se eliminó.",
                    "Das Skript ist fehlgeschlagen, daher wurde '{}' nicht gelöscht.",
                ],
                c.to.display(),
            ));
            continue;
        }
        if fs::symlink_metadata(&c.to).is_err() {
            continue;
        }
        let stored = slot(&run.dir.join("trash"), i, &c.to);
        match trash(&c.to, &stored, &run.log.root) {
            Ok(()) => run.log.entries.push(Entry::Trashed {
                original: c.to.clone(),
                dir: is_dir(&stored),
                stored,
            }),
            Err(e) => run.log.notes.push(say!(
                lang,
                [
                    "'{}'을(를) 휴지통으로 옮기지 못했습니다: {}",
                    "Could not move '{}' to the trash: {}",
                    "'{}' をゴミ箱へ移せませんでした: {}",
                    "未能把 '{}' 移到回收站: {}",
                    "No se pudo mover '{}' a la papelera: {}",
                    "'{}' konnte nicht in den Papierkorb verschoben werden: {}",
                ],
                c.to.display(),
                explain(&e, lang),
            )),
        }
    }
    if let Err(e) = write_log(&run.log_path(), &run.log) {
        run.log.notes.push(format!("log.json: {e}"));
    }
    run.log
}

/// One path the script made or moved, through every place the plan puts it.
struct Track {
    /// Where it was before the script ran; `None` when the script made it.
    origin: Option<PathBuf>,
    /// `(path, index of the change that put it there, something was there before)`.
    places: Vec<(PathBuf, usize, bool)>,
}

/// What the script made and moved, followed through moves of moves and moves of
/// what it made, as entries in the order of the change that last touched each.
fn tracks(plan: &Plan, existed: &[(bool, bool)]) -> Vec<Entry> {
    let mut tracks: Vec<Track> = Vec::new();
    // The track whose current place is `p`, or holds `p`. Something moved out of a
    // moved folder goes back into that folder where it is then, before it moves back.
    let find = |tracks: &[Track], p: &Path| -> Option<(usize, Option<PathBuf>)> {
        tracks.iter().enumerate().rev().find_map(|(t, track)| {
            let (now, _, _) = track.places.last()?;
            p.starts_with(now)
                .then(|| (t, track.origin.as_ref().map(|_| p.to_path_buf())))
        })
    };
    for (i, c) in plan.changes.iter().enumerate() {
        let (to_existed, from_existed) = existed.get(i).copied().unwrap_or((true, true));
        match c.kind {
            ChangeKind::Delete => {}
            ChangeKind::Move => {
                let from = c.from.clone().unwrap_or_default();
                // What the script put inside a folder moves with it.
                for track in &mut tracks {
                    let inside = track.places.last().and_then(|(now, _, _)| {
                        let rel = now.strip_prefix(&from).ok()?;
                        (!rel.as_os_str().is_empty()).then(|| c.to.join(rel))
                    });
                    if let Some(p) = inside {
                        track.places.push((p, i, false));
                    }
                }
                let place = (c.to.clone(), i, to_existed);
                match find(&tracks, &from) {
                    Some((t, _)) if tracks[t].places.last().is_some_and(|l| l.0 == from) => {
                        tracks[t].places.push(place)
                    }
                    Some((_, origin)) => tracks.push(Track {
                        origin,
                        places: vec![(from, i, true), place],
                    }),
                    None => tracks.push(Track {
                        origin: from_existed.then(|| from.clone()),
                        places: vec![(from, i, true), place],
                    }),
                }
            }
            _ if !to_existed && find(&tracks, &c.to).is_none() => tracks.push(Track {
                origin: None,
                places: vec![(c.to.clone(), i, false)],
            }),
            _ => {}
        }
    }
    let mut found: Vec<((usize, usize), Entry)> = Vec::new();
    for track in tracks {
        // The last place it got to: what was there before is not it.
        let Some((place, at, _)) = track
            .places
            .iter()
            .rev()
            .find(|(p, _, before)| !before && fs::symlink_metadata(p).is_ok())
        else {
            continue;
        };
        let dir = is_dir(place);
        let entry = match track.origin {
            None => Entry::Created {
                path: place.clone(),
                dir,
            },
            Some(from) if fs::symlink_metadata(&from).is_err() => Entry::Moved {
                from,
                to: place.clone(),
                dir,
            },
            Some(_) => continue,
        };
        found.push(((*at, place.components().count()), entry));
    }
    // Undo goes from the end: what is inside a folder comes back before the folder.
    found.sort_by_key(|(key, _)| *key);
    found.into_iter().map(|(_, e)| e).collect()
}

/// Something of that kind (folder or not, not a link) is at `p`.
fn kind_is(p: &Path, dir: bool) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir() == dir)
}

fn is_dir(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| m.is_dir())
}

/// `p`'s folder is inside `root`, after links.
fn parent_inside(p: &Path, root: &Path) -> bool {
    let Some(parent) = p.parent() else {
        return false;
    };
    match (dunce::canonicalize(parent), dunce::canonicalize(root)) {
        (Ok(parent), Ok(root)) => within(&parent, &root),
        _ => false,
    }
}

/// Moves `p` to `stored`, checking again that it is inside `root`.
fn trash(p: &Path, stored: &Path, root: &Path) -> io::Result<()> {
    if !parent_inside(p, root) {
        return Err(io::Error::other("outside the working folder"));
    }
    move_path(p, stored)
}

/// A rename, and nothing else: links are not followed. Across volumes it fails and
/// leaves `from` as it was. A copy and remove there could stop halfway, after part of
/// `from` is gone and before the log holds where it went.
pub(crate) fn move_path(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    if fs::symlink_metadata(to).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "already there",
        ));
    }
    fs::rename(from, to)
}

/// An error from moving or copying, in words for the user: the kind for the common
/// cases, not the system's text and number.
pub fn explain(e: &io::Error, lang: Language) -> String {
    use io::ErrorKind as K;
    let known = match e.kind() {
        // Either side may be a mount, inside the working folder or not.
        K::CrossesDevices => lang.pick([
            "다른 드라이브(또는 마운트된 폴더)로 넘어가야 해서 옮길 수 없습니다. 같은 드라이브 안에서만 옮깁니다",
            "it would cross to another drive (or a mounted folder); moves stay within one drive",
            "別のドライブ（またはマウントされたフォルダー）へ越えることになるので移せません。移動は同じドライブ内だけです",
            "因为要跨到另一个驱动器（或已挂载的文件夹），所以无法移动。移动只在同一驱动器内进行",
            "tendría que pasar a otra unidad (o una carpeta montada); los movimientos se quedan en una sola unidad",
            "es würde auf ein anderes Laufwerk (oder einen eingebundenen Ordner) wechseln; Verschieben bleibt innerhalb eines Laufwerks",
        ]),
        K::AlreadyExists => lang.pick([
            "같은 이름이 이미 있습니다",
            "something with that name is already there",
            "同じ名前がすでにあります",
            "已有同名项",
            "ya hay algo con ese nombre",
            "etwas mit diesem Namen ist bereits vorhanden",
        ]),
        K::NotFound => lang.pick([
            "찾을 수 없습니다",
            "it is not there",
            "見つかりません",
            "找不到",
            "no está",
            "es ist nicht vorhanden",
        ]),
        K::PermissionDenied => lang.pick([
            "권한이 없습니다",
            "permission denied",
            "権限がありません",
            "没有权限",
            "permiso denegado",
            "Zugriff verweigert",
        ]),
        K::DirectoryNotEmpty => lang.pick([
            "폴더가 비어 있지 않습니다",
            "the folder is not empty",
            "フォルダーが空ではありません",
            "文件夹不是空的",
            "la carpeta no está vacía",
            "der Ordner ist nicht leer",
        ]),
        // Also what renaming a folder another drive is mounted on gives (EBUSY).
        K::ResourceBusy => lang.pick([
            "사용 중이거나 다른 드라이브가 연결된 폴더입니다",
            "it is in use, or another drive is mounted on that folder",
            "使用中か、別のドライブが接続されたフォルダーです",
            "正在使用，或该文件夹上挂载了另一个驱动器",
            "está en uso, o hay otra unidad montada en esa carpeta",
            "es wird verwendet, oder ein anderes Laufwerk ist in diesem Ordner eingehängt",
        ]),
        K::StorageFull => lang.pick([
            "저장 공간이 부족합니다",
            "the disk is full",
            "保存容量が足りません",
            "存储空间不足",
            "no queda espacio de almacenamiento",
            "der Speicher ist voll",
        ]),
        K::Interrupted => lang.pick([
            "멈춤",
            "stopped",
            "停止",
            "已停止",
            "detenido",
            "angehalten",
        ]),
        _ => {
            // The system's own words, without "(os error N)".
            let text = e.to_string();
            return match text.rfind(" (os error ") {
                Some(i) if text.ends_with(')') => text[..i].to_string(),
                _ => text,
            };
        }
    };
    known.to_string()
}

/// The deepest part of `p` that is there, resolved.
fn existing(p: &Path) -> io::Result<PathBuf> {
    let mut cur = p;
    loop {
        match dunce::canonicalize(cur) {
            Ok(c) => return Ok(c),
            Err(e) => cur = cur.parent().ok_or(e)?,
        }
    }
}

/// `a` and `b` (or the deepest parts of them that are there) are on one volume, so a
/// rename moves between them. When it cannot tell, it says no.
pub fn same_volume(a: &Path, b: &Path) -> bool {
    let (Ok(a), Ok(b)) = (existing(a), existing(b)) else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (fs::metadata(&a), fs::metadata(&b)) {
            (Ok(x), Ok(y)) => x.dev() == y.dev(),
            _ => false,
        }
    }
    #[cfg(not(unix))]
    {
        // The drive or share: `C:`, `\\server\share`. A folder mounted inside a
        // drive is missed here; the rename then fails and nothing moves.
        let prefix = |p: &Path| {
            p.components()
                .next()
                .map(|c| c.as_os_str().to_string_lossy().to_uppercase())
        };
        prefix(&a).is_some() && prefix(&a) == prefix(&b)
    }
}

/// Copies a file or folder, refusing links, within `budget` bytes.
fn copy_tree(from: &Path, to: &Path, budget: &mut u64) -> io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        return Err(io::Error::other(format!("link: {}", from.display())));
    }
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    if meta.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()), budget)?;
        }
        return Ok(());
    }
    if meta.len() > *budget {
        return Err(io::Error::other("backups would be larger than 1 GiB"));
    }
    *budget -= meta.len();
    fs::copy(from, to).map(|_| ())
}

#[cfg(test)]
thread_local! {
    /// The app is killed at the journal write after this many more: right before it,
    /// or (`true`) right after it is on disk.
    pub(crate) static KILL_AT_WRITE: std::cell::Cell<Option<(usize, bool)>> = const { std::cell::Cell::new(None) };
}

/// Writes the journal whole or not at all: under `log.json.tmp`, synced, then renamed
/// over the old one and the folder synced. A write that fails or is cut short leaves
/// the old journal as it was; a `.tmp` left behind is never read.
pub(crate) fn write_log(path: &Path, log: &RunLog) -> io::Result<()> {
    use io::Write;
    #[cfg(test)]
    let kill_after = KILL_AT_WRITE.with(|k| match k.get() {
        Some((0, false)) => panic!("killed before a journal write"),
        Some((0, true)) => true,
        n => {
            k.set(n.map(|(n, after)| (n - 1, after)));
            false
        }
    });
    let json = serde_json::to_string_pretty(log).map_err(io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    let mut f = fs::File::create(&tmp)?;
    f.write_all(json.as_bytes())?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, path)?;
    sync_parent(path);
    #[cfg(test)]
    if kill_after {
        panic!("killed right after a journal write");
    }
    Ok(())
}

/// Makes a rename in `p`'s folder last through a crash, where the system allows it.
pub(crate) fn sync_parent(p: &Path) {
    #[cfg(unix)]
    if let Some(dir) = p.parent() {
        let _ = fs::File::open(dir).and_then(|d| d.sync_all());
    }
    #[cfg(not(unix))]
    let _ = p;
}

pub fn read_log(path: &Path) -> io::Result<RunLog> {
    let text = fs::read_to_string(path)?;
    serde_json::from_str(&text).map_err(io::Error::other)
}

/// What [`undo`] did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Undone {
    pub restored: usize,
    /// Steps left alone because something else is in the way.
    pub skipped: Vec<String>,
    /// Every step of the run is undone now.
    pub complete: bool,
    /// Of `left`, those that would have to cross drives: trying again does not help.
    pub other_drive: usize,
    /// How many steps are left undone. `skipped` can say several of them in one line.
    pub left: usize,
    /// What a run stopped short of recording may have left behind (a folder made or
    /// a copy renamed just before a crash). It is not undone: it may not be the run's.
    pub maybe_left: Vec<String>,
}

/// Puts back what the run in `run_dir` changed, newest first. What the run created
/// goes to `run_dir/undo/`.
pub fn undo(run_dir: &Path, lang: Language) -> io::Result<Undone> {
    let path = run_dir.join("log.json");
    let mut log = read_log(&path)?;
    if log.undone {
        return Err(io::Error::other(lang.pick([
            "이미 되돌렸습니다",
            "Already undone",
            "すでに元に戻しました",
            "已经撤销过了",
            "Ya se deshizo",
            "Bereits rückgängig gemacht",
        ])));
    }
    let out = undo_in(run_dir, &mut log, lang);
    write_log(&path, &log)?;
    Ok(out)
}

/// [`undo`] of a log held in memory. The caller writes it back: a log that cannot be
/// written does not keep what it did from being undone.
pub(crate) fn undo_in(run_dir: &Path, log: &mut RunLog, lang: Language) -> Undone {
    let away = run_dir.join("undo");
    let root = log.root.clone();
    let mut out = Undone::default();
    // Undo touches only paths inside the working folder, of the kind it left there.
    let ours = |p: &Path, dir: bool| -> bool {
        parent_inside(p, &root) && fs::symlink_metadata(p).is_ok_and(|m| m.is_dir() == dir)
    };
    let free = |p: &Path| parent_inside(p, &root) && fs::symlink_metadata(p).is_err();
    // Paths of later entries left undone: an earlier entry on one of them (or
    // inside or above one) waits for them, so it never acts on what is there now
    // and is not counted done while a later step still needs its path.
    let mut held: Vec<PathBuf> = Vec::new();
    // One line per held path for the steps waiting on it: (that path, the line,
    // how many more wait on it).
    let mut waiting: Vec<(PathBuf, usize, usize)> = Vec::new();
    // Paths a step that could not be undone already named: one waiting on the same
    // path adds no line of its own.
    let mut named: Vec<PathBuf> = Vec::new();
    for (i, e) in log.entries.iter().enumerate().rev() {
        if log.done.contains(&i) {
            continue;
        }
        let paths = touched(e);
        // A made folder above a held path waits too: removing it (once empty)
        // would take away the place the later step goes back to.
        let holder = paths.iter().find_map(|p| {
            held.iter()
                .find(|h| under(p, h, FOLD_CASE) || under(h, p, FOLD_CASE))
                .cloned()
        });
        if let Some(h) = holder {
            held.extend(paths.iter().map(|p| p.to_path_buf()));
            out.left += 1;
            let at = paths[0];
            if named.iter().any(|n| same_path(n, at)) {
                continue;
            }
            if let Some(w) = waiting.iter_mut().find(|w| same_path(&w.0, &h)) {
                w.2 += 1;
                continue;
            }
            waiting.push((h, out.skipped.len(), 0));
            let at = crate::script_safety::shown(at, &root);
            out.skipped.push(match e {
                Entry::MadeDir { path } => say!(
                    lang,
                    [
                        "'{at}' 폴더는 안에서 뒤 단계를 되돌리지 못해 미뤘습니다. 그 단계를 정리한 뒤 다시 되돌려 주세요: {}",
                        "Left the folder '{at}' for later: a later step in it could not be undone. Undo again once that is sorted out: {}",
                        "フォルダー '{at}' は、中の後の段階を元に戻せなかったので後回しにしました。その段階を片付けてから、もう一度元に戻してください: {}",
                        "文件夹 '{at}' 因为里面后面的步骤没能撤销而推迟了。请先处理那些步骤，然后再撤销: {}",
                        "Se dejó la carpeta '{at}' para más tarde: un paso posterior dentro de ella no se pudo deshacer. Deshaga otra vez cuando eso esté resuelto: {}",
                        "Der Ordner '{at}' wurde zurückgestellt: ein späterer Schritt darin konnte nicht rückgängig gemacht werden. Machen Sie ihn rückgängig, sobald das geklärt ist: {}",
                    ],
                    left_in(path).join(", "),
                ),
                _ => say!(
                    lang,
                    [
                        "'{at}'은(는) 같은 경로의 뒤 단계를 되돌리지 못해 미뤘습니다. 그 단계를 정리한 뒤 다시 되돌려 주세요",
                        "Left '{at}' for later: a later step on the same path could not be undone. Undo again once that is sorted out",
                        "'{at}' は同じパスの後の段階を元に戻せなかったので後回しにしました。その段階を片付けてから、もう一度元に戻してください",
                        "'{at}' 因为同一路径上后面的步骤没能撤销而推迟了。请先处理那些步骤，然后再撤销",
                        "Se dejó '{at}' para más tarde: un paso posterior en la misma ruta no se pudo deshacer. Deshaga otra vez cuando eso esté resuelto",
                        "'{at}' wurde zurückgestellt: ein späterer Schritt auf demselben Pfad konnte nicht rückgängig gemacht werden. Machen Sie ihn rückgängig, sobald das geklärt ist",
                    ]
                ),
            });
            continue;
        }
        // A rename that fails because it would cross drives is told apart.
        let mut crossed = false;
        // A made folder kept for what is left in it, and those names.
        let mut kept: Option<Vec<String>> = None;
        // A copied file left because it is no longer what the copy wrote, or
        // because it cannot be read to tell.
        let mut changed = false;
        let mut unreadable = false;
        let mut mv = |from: &Path, to: &Path| match move_path(from, to) {
            Ok(()) => true,
            Err(e) => {
                crossed |= e.kind() == io::ErrorKind::CrossesDevices;
                false
            }
        };
        // An intent with no passing name there (a folder's, or a copy's renamed or
        // never made) is not a step of its own to count.
        let quiet = matches!(e, Entry::Intent { part, .. }
            if part.as_ref().is_none_or(|p| fs::symlink_metadata(p).is_err()));
        let done = match e {
            Entry::Trashed {
                original,
                stored,
                dir,
            } => {
                // Journaled before the move: if it never happened, nothing is to undo.
                let never = fs::symlink_metadata(stored).is_err() && kind_is(original, *dir);
                never || (is_dir(stored) == *dir && free(original) && mv(stored, original))
            }
            Entry::Moved { from, to, dir } => {
                let never = fs::symlink_metadata(to).is_err() && kind_is(from, *dir);
                never || (ours(to, *dir) && free(from) && mv(to, from))
            }
            Entry::Created { path, dir } => match fs::symlink_metadata(path) {
                Err(_) => true,
                Ok(_) => ours(path, *dir) && mv(path, &slot(&away, i, path)),
            },
            Entry::Intent {
                part: Some(path),
                dir,
                src_len,
                nonce,
                ..
            } => match fs::symlink_metadata(path) {
                Err(_) => true,
                Ok(_) => {
                    part_is_ours(run_dir, path, nonce.as_deref(), *src_len)
                        && ours(path, *dir)
                        && mv(path, &slot(&away, i, path))
                }
            },
            Entry::Copied { path, len, sha256 } => match fs::symlink_metadata(path) {
                Err(_) => true,
                Ok(m) if !parent_inside(path, &root) || !m.is_file() => false,
                Ok(m) if m.len() != *len => {
                    changed = true;
                    false
                }
                Ok(_) => match file_sha256(path) {
                    Ok(h) if h == *sha256 => mv(path, &slot(&away, i, path)),
                    Ok(_) => {
                        changed = true;
                        false
                    }
                    Err(_) => {
                        unreadable = true;
                        false
                    }
                },
            },
            // Whatever is at `to` is not the run's without a `Created` entry.
            Entry::Intent { part: None, .. } => true,
            // Removed only when empty: what is left in it is not the run's.
            Entry::MadeDir { path } => match fs::symlink_metadata(path) {
                Err(_) => true,
                Ok(_) if !ours(path, true) => false,
                Ok(_) => match fs::remove_dir(path) {
                    Ok(()) => true,
                    Err(_) => {
                        kept = Some(left_in(path));
                        false
                    }
                },
            },
            Entry::BackedUp {
                original,
                stored,
                dir,
            } => {
                let cleared = if free(original) {
                    true
                } else {
                    parent_inside(original, &root) && mv(original, &slot(&away, i, original))
                };
                let mut budget = BACKUP_LIMIT;
                is_dir(stored) == *dir
                    && cleared
                    && copy_tree(stored, original, &mut budget).is_ok()
            }
        };
        let at = match e {
            Entry::Trashed { original, .. } | Entry::BackedUp { original, .. } => original,
            Entry::Moved { from, .. } => from,
            Entry::Created { path, .. }
            | Entry::MadeDir { path }
            | Entry::Copied { path, .. }
            | Entry::Intent {
                part: Some(path), ..
            } => path,
            Entry::Intent { to, .. } => to,
        };
        if done {
            out.restored += usize::from(!quiet);
            log.done.push(i);
            continue;
        }
        held.extend(paths.iter().map(|p| p.to_path_buf()));
        named.extend(paths.iter().map(|p| p.to_path_buf()));
        out.left += 1;
        let shown = crate::script_safety::shown(at, &root);
        if let Some(names) = kept {
            out.skipped.push(say!(
                lang,
                [
                    "'{}' 폴더는 안에 남은 것이 있어 그 위 폴더와 함께 남겨 두었습니다: {}",
                    "Kept the folder '{}' and the folders above it: these are still in it: {}",
                    "フォルダー '{}' は中に残っているものがあるので、その上のフォルダーと一緒に残しました: {}",
                    "文件夹 '{}' 里还有东西，因此连同其上级文件夹一起保留: {}",
                    "Se conservó la carpeta '{}' y las carpetas por encima: aún hay esto dentro: {}",
                    "Der Ordner '{}' und die Ordner darüber wurden behalten: darin ist noch Folgendes: {}",
                ],
                shown,
                names.join(", "),
            ));
        } else if unreadable {
            out.skipped.push(say!(
                lang,
                [
                    "'{}'은(는) 읽을 수 없어 복사한 그대로인지 알 수 없으므로 남겨 두었습니다",
                    "Kept '{}': it cannot be read to tell whether it is still as copied",
                    "'{}' は読めないのでコピーしたままかどうか分からず、残しました",
                    "'{}' 无法读取，不能判断是否仍与复制时相同，因此保留了它",
                    "Se conservó '{}': no se puede leer para saber si sigue como se copió",
                    "'{}' wurde behalten: es kann nicht gelesen werden, um zu prüfen, ob es noch so ist wie kopiert",
                ],
                shown,
            ));
        } else if changed {
            out.skipped.push(say!(
                lang,
                [
                    "'{}'은(는) 복사한 뒤 내용이 바뀌어 남겨 두었습니다",
                    "Kept '{}': it changed after it was copied",
                    "'{}' はコピーしたあと内容が変わったので残しました",
                    "'{}' 在复制之后内容已改变，因此保留了它",
                    "Se conservó '{}': cambió después de copiarse",
                    "'{}' wurde behalten: es hat sich nach dem Kopieren geändert",
                ],
                shown,
            ));
        } else if crossed {
            out.other_drive += 1;
            out.skipped.push(say!(
                lang,
                [
                    "'{}'은(는) 되돌리기 보관 폴더와 다른 드라이브에 있어 옮길 수 없습니다. 다시 시도해도 같으니, 필요하면 직접 정리해 주세요",
                    "'{}' is on another drive than the undo folder and cannot be moved there. Trying again will not help; tidy it up yourself if needed",
                    "'{}' は元に戻す保管フォルダーと別のドライブにあるので移せません。やり直しても同じなので、必要なら自分で片付けてください",
                    "'{}' 与撤销存放文件夹不在同一驱动器上，无法移过去。再试也会一样，必要时请自行整理",
                    "'{}' está en otra unidad que la carpeta de deshacer y no se puede mover allí. Volver a intentarlo no servirá; ordénelo usted si hace falta",
                    "'{}' liegt auf einem anderen Laufwerk als der Rückgängig-Ordner und kann nicht dorthin verschoben werden. Ein erneuter Versuch hilft nicht; räumen Sie es bei Bedarf selbst auf",
                ],
                shown,
            ));
        } else if let Entry::Moved { to, .. } = e {
            // Both names: what is in the way may be at either.
            out.skipped.push(say!(
                lang,
                [
                    "'{}'은(는) 되돌리지 못했습니다('{}'에서 되돌려 옮길 수 없음): 다른 것이 있거나 종류가 바뀌었거나 작업 폴더 밖입니다",
                    "Could not undo '{}' (moving it back from '{}'): something else is there, its kind changed, or it is outside the working folder",
                    "'{}' を元に戻せませんでした（'{}' から戻して移せません）: 別のものがあるか、種類が変わったか、作業フォルダーの外です",
                    "未能撤销 '{}'（无法从 '{}' 移回）: 已有其他内容，或类型已改变，或在工作文件夹之外",
                    "No se pudo deshacer '{}' (no se puede mover de vuelta desde '{}'): hay otra cosa, cambió su tipo o está fuera de la carpeta de trabajo",
                    "'{}' konnte nicht rückgängig gemacht werden (Zurückverschieben von '{}' nicht möglich): etwas anderes ist dort, die Art hat sich geändert oder es liegt außerhalb des Arbeitsordners",
                ],
                shown,
                to.display(),
            ));
        } else {
            out.skipped.push(say!(
                lang,
                [
                    "'{}'은(는) 되돌리지 못했습니다: 다른 것이 있거나 종류가 바뀌었거나 작업 폴더 밖입니다",
                    "Could not undo '{}': something else is there, its kind changed, or it is outside the working folder",
                    "'{}' を元に戻せませんでした: 別のものがあるか、種類が変わったか、作業フォルダーの外です",
                    "未能撤销 '{}': 已有其他内容，或类型已改变，或在工作文件夹之外",
                    "No se pudo deshacer '{}': hay otra cosa, cambió su tipo o está fuera de la carpeta de trabajo",
                    "'{}' konnte nicht rückgängig gemacht werden: etwas anderes ist dort, die Art hat sich geändert oder es liegt außerhalb des Arbeitsordners",
                ],
                shown,
            ));
        }
    }
    for (_, line, more) in waiting {
        if more > 0 {
            out.skipped[line].push_str(&say!(
                lang,
                [
                    " (같은 이유로 {more}건 더 미뤘습니다)",
                    " ({more} more left for later the same way)",
                    " （同じ理由であと {more} 件後回しにしました）",
                    " （因同样原因又推迟了 {more} 项）",
                    " ({more} más dejados para más tarde por el mismo motivo)",
                    " ({more} weitere aus demselben Grund zurückgestellt)",
                ]
            ));
        }
    }
    out.maybe_left = maybe_left(log, &root, lang);
    out.complete = log.done.len() == log.entries.len();
    log.undone = out.complete;
    out
}

/// Lines for what a crash between an act and its record may have left: a folder
/// made, or a copy renamed into place, with no entry saying so. Whatever is there
/// may be someone else's, so it is only told, never taken back.
fn maybe_left(log: &RunLog, root: &Path, lang: Language) -> Vec<String> {
    let mut lines = Vec::new();
    for (i, e) in log.entries.iter().enumerate() {
        let Entry::Intent { to, .. } = e else {
            continue;
        };
        let recorded = log.entries[i + 1..].iter().any(|later| match later {
            Entry::Created { path, .. } | Entry::MadeDir { path } | Entry::Copied { path, .. } => {
                path == to
            }
            _ => false,
        });
        if recorded || !parent_inside(to, root) || fs::symlink_metadata(to).is_err() {
            continue;
        }
        lines.push(say!(
            lang,
            [
                "'{}'은(는) 작업이 기록을 남기기 전에 멈춰 남았을 수 있습니다. 이번 작업이 만든 것인지 확인하고 필요하면 직접 정리해 주세요",
                "'{}' may have been left behind: the run stopped before recording it. Check whether the run made it and tidy it up yourself if needed",
                "'{}' は作業が記録を残す前に止まったため残っているかもしれません。今回の作業が作ったものか確認し、必要なら自分で片付けてください",
                "'{}' 可能是作业在写下记录之前停下而留下的。请确认是否为本作业所创建，必要时请自行整理",
                "'{}' puede haber quedado: la ejecución se detuvo antes de registrarlo. Compruebe si lo creó esta ejecución y ordénelo usted si hace falta",
                "'{}' könnte zurückgeblieben sein: der Lauf stoppte, bevor er es aufgezeichnet hat. Prüfen Sie, ob der Lauf es angelegt hat, und räumen Sie es bei Bedarf selbst auf",
            ],
            to.display(),
        ));
    }
    lines
}

/// Whether names differing only in case are one file: on Windows and macOS (as their
/// usual file systems are set up), not on Linux. A file system set up the other way
/// (a case-sensitive APFS volume, a case-insensitive folder on Linux) is not told.
const FOLD_CASE: bool = cfg!(any(windows, target_os = "macos"));

/// Whether `a` is `b` or inside it, without regard to case when `fold`.
fn under(a: &Path, b: &Path, fold: bool) -> bool {
    if !fold {
        return a.starts_with(b);
    }
    let lower = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
    lower(a).starts_with(lower(b))
}

/// Whether `a` and `b` name the same path, as this system compares names.
fn same_path(a: &Path, b: &Path) -> bool {
    under(a, b, FOLD_CASE) && under(b, a, FOLD_CASE)
}

/// The paths in the working folder an entry's undo acts on.
fn touched(e: &Entry) -> Vec<&Path> {
    match e {
        Entry::Trashed { original, .. } | Entry::BackedUp { original, .. } => vec![original],
        Entry::Moved { from, to, .. } => vec![from, to],
        Entry::Created { path, .. }
        | Entry::MadeDir { path }
        | Entry::Copied { path, .. }
        | Entry::Intent {
            part: Some(path), ..
        } => vec![path],
        Entry::Intent { part: None, .. } => Vec::new(),
    }
}

/// SHA-256 of the file `p`'s contents, in hex.
pub(crate) fn file_sha256(p: &Path) -> io::Result<String> {
    let mut h = Sha256::new();
    io::copy(&mut fs::File::open(p)?, &mut h)?;
    Ok(hex::encode(h.finalize()))
}

/// Bytes in the files under `p` (or of the file `p`), links not followed.
pub(crate) fn tree_len(p: &Path) -> io::Result<u64> {
    let meta = fs::symlink_metadata(p)?;
    if !meta.is_dir() {
        return Ok(meta.len());
    }
    let mut n = 0u64;
    for e in fs::read_dir(p)? {
        n = n.saturating_add(tree_len(&e?.path())?);
    }
    Ok(n)
}

/// The shortest random nonce a passing name is taken back with: 64 bits in hex.
pub(crate) const NONCE_HEX: usize = 16;

/// A copy's passing name is taken back only when its name is the run's exactly
/// (`.aifm-copy-<run>-<step>-<nonce>.part`, with the journaled random nonce) and it
/// is no larger than the source was: anything else there is not the copy the run
/// started, and is left.
fn part_is_ours(run_dir: &Path, part: &Path, nonce: Option<&str>, src_len: Option<u64>) -> bool {
    let (Some(nonce), Some(src_len)) = (nonce, src_len) else {
        return false;
    };
    let run = run_dir.file_name().unwrap_or_default().to_string_lossy();
    let name = part.file_name().unwrap_or_default().to_string_lossy();
    let step = name
        .strip_prefix(&format!(".aifm-copy-{run}-"))
        .and_then(|r| r.strip_suffix(&format!("-{nonce}.part")));
    nonce.len() >= NONCE_HEX
        && nonce.bytes().all(|b| b.is_ascii_hexdigit())
        && step.is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        && tree_len(part).is_ok_and(|n| n <= src_len)
}

/// The names left in a folder, a few of them and how many more.
fn left_in(dir: &Path) -> Vec<String> {
    const SHOWN: usize = 10;
    let mut names: Vec<String> = fs::read_dir(dir)
        .map(|r| {
            r.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    let more = names.len().saturating_sub(SHOWN);
    names.truncate(SHOWN);
    if more > 0 {
        names.push(format!("+{more}"));
    }
    names
}

/// A folder on another volume than the system temp folder (`/dev/shm`), when there is
/// one: for tests of what happens across drives.
#[cfg(all(test, unix))]
pub(crate) fn other_volume_dir() -> Option<tempfile::TempDir> {
    let shm = Path::new("/dev/shm");
    let tmp = tempfile::tempdir_in(shm).ok()?;
    // Not by `same_volume`, which the tests that use this check.
    use std::os::unix::fs::MetadataExt;
    let dev = |p: &Path| fs::metadata(p).map(|m| m.dev()).ok();
    (dev(tmp.path())? != dev(&std::env::temp_dir())?).then_some(tmp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Language;

    /// A copy's passing name is taken back only by its exact name (the run's id and
    /// the journaled nonce) and while no larger than the source: any other is left.
    #[test]
    fn a_passing_name_is_taken_back_only_by_its_nonce_and_size() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("work");
        let run_dir = tmp.path().join("runs/r1");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&run_dir).unwrap();
        let n = "0123456789abcdef";
        let intent = |name: &str, body: &str, len: u64, nonce: Option<&str>| {
            let part = root.join(name);
            fs::write(&part, body).unwrap();
            Entry::Intent {
                part: Some(part),
                to: root.join("c.txt"),
                src_hash: None,
                src_len: Some(len),
                nonce: nonce.map(str::to_string),
                dir: false,
            }
        };
        let entries = vec![
            intent(&format!(".aifm-copy-r1-0-{n}.part"), "abc", 3, Some(n)),
            intent(".aifm-copy-r1-1-fedcba9876543210.part", "abc", 3, Some(n)),
            intent(&format!(".aifm-copy-r1-2-{n}.part"), "abcd", 3, Some(n)),
            intent(&format!(".aifm-copy-r1-3-{n}.part"), "ab", 2, None),
            intent(&format!(".aifm-copy-r2-4-{n}.part"), "ab", 2, Some(n)),
            intent(".aifm-copy-r1-5-abcd.part", "ab", 2, Some("abcd")),
            intent(&format!(".aifm-copy-r1-x-{n}.part"), "ab", 2, Some(n)),
        ];
        let mut log = RunLog {
            root: root.clone(),
            entries,
            notes: Vec::new(),
            undone: false,
            done: Vec::new(),
        };
        let u = undo_in(&run_dir, &mut log, Language::Korean);
        assert_eq!((u.restored, u.skipped.len()), (1, 6), "{u:?}");
        assert!(!root.join(format!(".aifm-copy-r1-0-{n}.part")).exists());
        let mut left: Vec<String> = fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        assert_eq!(left.len(), 6, "{left:?}");
    }

    /// A journal write that fails leaves the old journal whole, and a `.tmp` left
    /// behind is not what is read.
    #[test]
    fn a_failed_journal_write_leaves_the_old_one() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("log.json");
        let mut log = RunLog {
            root: tmp.path().to_path_buf(),
            entries: Vec::new(),
            notes: vec!["old".into()],
            undone: false,
            done: Vec::new(),
        };
        write_log(&path, &log).unwrap();
        // Something in the way of the passing name: the write fails.
        let stale = tmp.path().join("log.json.tmp");
        fs::create_dir(&stale).unwrap();
        log.notes = vec!["new".into()];
        assert!(write_log(&path, &log).is_err());
        assert_eq!(read_log(&path).unwrap().notes, vec!["old".to_string()]);
        // A half-written one left behind is never read, and the next write replaces it.
        fs::remove_dir(&stale).unwrap();
        fs::write(&stale, "{\"cut").unwrap();
        assert_eq!(read_log(&path).unwrap().notes, vec!["old".to_string()]);
        write_log(&path, &log).unwrap();
        assert_eq!(read_log(&path).unwrap().notes, vec!["new".to_string()]);
        assert!(!stale.exists());
    }
    use crate::script_safety::{plan, Shell};

    struct Folder {
        _tmp: tempfile::TempDir,
        root: PathBuf,
        runs: PathBuf,
    }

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

    #[cfg(unix)]
    fn read(p: PathBuf) -> String {
        fs::read_to_string(p).unwrap()
    }

    /// Runs `script` (sh) the way the app does, with `ok` as its ending.
    #[cfg(unix)]
    fn run(f: &Folder, script: &str, ok: bool) -> (Plan, PathBuf, RunLog) {
        let p = plan(script, &f.root, Shell::Sh);
        assert!(p.can_run(), "{:?}", p.problems);
        let r = prepare(&p, &f.root, &f.runs).unwrap();
        let dir = r.dir.clone();
        let shown = without_deletes(script, &p);
        let status = std::process::Command::new("sh")
            .arg("-c")
            .arg(&shown)
            .current_dir(&f.root)
            .status()
            .unwrap();
        assert!(status.success(), "{shown}");
        let log = finish(r, &p, ok, Language::Korean);
        (p, dir, log)
    }

    #[test]
    fn delete_lines_are_taken_out_of_the_script() {
        let f = folder();
        let p = plan("echo hi\nrm a.txt\ntouch n.txt", &f.root, Shell::Sh);
        assert_eq!(
            without_deletes("echo hi\nrm a.txt\ntouch n.txt", &p),
            "echo hi\n# (moved to the app trash after the script) rm a.txt\ntouch n.txt"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_delete_goes_to_the_trash_and_comes_back_on_undo() {
        let f = folder();
        let (_, dir, log) = run(&f, "rm -r docs", true);
        assert!(!f.root.join("docs").exists());
        assert_eq!(read(dir.join("trash/0/docs/b.txt")), "b");
        assert_eq!(
            log.entries,
            vec![Entry::Trashed {
                original: f.root.join("docs"),
                stored: dir.join("trash/0/docs"),
                dir: true,
            }]
        );
        assert_eq!(read_log(&dir.join("log.json")).unwrap(), log);
        let u = undo(&dir, Language::Korean).unwrap();
        assert_eq!(
            u,
            Undone {
                restored: 1,
                skipped: vec![],
                complete: true,
                ..Default::default()
            }
        );
        assert_eq!(read(f.root.join("docs/b.txt")), "b");
        // Once only.
        assert!(undo(&dir, Language::Korean).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_script_deletes_nothing() {
        let f = folder();
        let (_, _, log) = run(&f, "rm a.txt", false);
        assert!(f.root.join("a.txt").exists());
        assert_eq!(log.entries, vec![]);
        assert!(
            log.notes[0].contains("지우지 않았습니다"),
            "{:?}",
            log.notes
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_overwritten_file_is_backed_up_and_restored() {
        let f = folder();
        let (_, dir, log) = run(&f, "echo new > a.txt\ncp docs/b.txt c.txt\nmkdir out", true);
        assert_eq!(read(f.root.join("a.txt")), "new\n");
        assert_eq!(
            log.entries,
            vec![
                Entry::BackedUp {
                    original: f.root.join("a.txt"),
                    stored: dir.join("backup/0/a.txt"),
                    dir: false,
                },
                Entry::Created {
                    path: f.root.join("c.txt"),
                    dir: false,
                },
                Entry::Created {
                    path: f.root.join("out"),
                    dir: true,
                },
            ]
        );
        let u = undo(&dir, Language::English).unwrap();
        assert_eq!(u.restored, 3, "{u:?}");
        assert_eq!(read(f.root.join("a.txt")), "a");
        assert!(!f.root.join("c.txt").exists() && !f.root.join("out").exists());
        // Undo deletes nothing: what it took away is in `undo/`.
        assert_eq!(read(dir.join("undo/1/c.txt")), "b");
        assert_eq!(read(dir.join("undo/0/a.txt")), "new\n");
    }

    #[cfg(unix)]
    #[test]
    fn a_move_is_moved_back() {
        let f = folder();
        let (_, dir, log) = run(&f, "mv a.txt docs", true);
        assert_eq!(
            log.entries,
            vec![Entry::Moved {
                from: f.root.join("a.txt"),
                to: f.root.join("docs/a.txt"),
                dir: false,
            }]
        );
        undo(&dir, Language::Korean).unwrap();
        assert_eq!(read(f.root.join("a.txt")), "a");
        assert!(!f.root.join("docs/a.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn moves_of_moves_and_of_what_the_script_made_are_undone() {
        let f = folder();
        let (_, dir, log) = run(
            &f,
            "mv a.txt b.txt\nmv b.txt c.txt\ntouch n.txt\nmv n.txt docs\nmv docs d2\nmv d2/b.txt top.txt",
            true,
        );
        assert_eq!(
            log.entries,
            vec![
                Entry::Moved {
                    from: f.root.join("a.txt"),
                    to: f.root.join("c.txt"),
                    dir: false,
                },
                Entry::Moved {
                    from: f.root.join("docs"),
                    to: f.root.join("d2"),
                    dir: true,
                },
                Entry::Created {
                    path: f.root.join("d2/n.txt"),
                    dir: false,
                },
                Entry::Moved {
                    from: f.root.join("d2/b.txt"),
                    to: f.root.join("top.txt"),
                    dir: false,
                },
            ]
        );
        let u = undo(&dir, Language::Korean).unwrap();
        assert_eq!((u.restored, u.complete), (4, true), "{u:?}");
        assert_eq!(read(f.root.join("a.txt")), "a");
        assert_eq!(read(f.root.join("docs/b.txt")), "b");
        for gone in ["c.txt", "d2", "top.txt", "docs/n.txt", "n.txt"] {
            assert!(!f.root.join(gone).exists(), "{gone}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn undo_refuses_a_path_whose_kind_changed_and_can_finish_later() {
        let f = folder();
        let (_, dir, _) = run(&f, "mv a.txt x\nmkdir out", true);
        fs::remove_file(f.root.join("x")).unwrap();
        fs::create_dir(f.root.join("x")).unwrap();
        let u = undo(&dir, Language::Korean).unwrap();
        assert_eq!((u.restored, u.complete), (1, false), "{u:?}");
        assert!(!f.root.join("a.txt").exists());
        assert!(!read_log(&dir.join("log.json")).unwrap().undone);
        // Put right, the rest is undone; what was undone is not done again.
        fs::remove_dir(f.root.join("x")).unwrap();
        fs::write(f.root.join("x"), "a").unwrap();
        let u = undo(&dir, Language::Korean).unwrap();
        assert_eq!((u.restored, u.complete), (1, true), "{u:?}");
        assert_eq!(read(f.root.join("a.txt")), "a");
        assert!(undo(&dir, Language::Korean).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn undo_does_not_reach_outside_the_folder() {
        let f = folder();
        let (_, dir, _) = run(&f, "mv a.txt docs/x", true);
        let away = f.runs.parent().unwrap().join("away");
        fs::create_dir(&away).unwrap();
        fs::write(away.join("x"), "outside").unwrap();
        fs::rename(f.root.join("docs"), f.root.join("docs-old")).unwrap();
        std::os::unix::fs::symlink(&away, f.root.join("docs")).unwrap();
        let u = undo(&dir, Language::Korean).unwrap();
        assert_eq!((u.restored, u.complete), (0, false), "{u:?}");
        assert_eq!(read(away.join("x")), "outside");
        assert!(!f.root.join("a.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn undo_puts_nothing_outside_the_folder_whatever_the_log_says() {
        let f = folder();
        let (_, dir, _) = run(&f, "mv a.txt docs/x", true);
        let away = f.runs.parent().unwrap().join("away");
        fs::create_dir(&away).unwrap();
        let path = dir.join("log.json");
        let mut log = read_log(&path).unwrap();
        let Entry::Moved { from, .. } = &mut log.entries[0] else {
            panic!("{:?}", log.entries)
        };
        *from = away.join("x");
        write_log(&path, &log).unwrap();
        let u = undo(&dir, Language::Korean).unwrap();
        assert_eq!((u.restored, u.complete), (0, false), "{u:?}");
        assert!(!away.join("x").exists());
        assert_eq!(read(f.root.join("docs/x")), "a");
    }

    /// Paths are held as the system compares names: without regard to case on
    /// Windows and macOS, exactly on Linux (#30).
    #[test]
    fn held_paths_compare_as_the_system_does() {
        let (a, b) = (Path::new("/w/Docs/x.txt"), Path::new("/w/docs"));
        assert!(under(a, b, true));
        assert!(!under(a, b, false));
        assert!(under(a, Path::new("/w/Docs"), false));
        assert!(!under(Path::new("/w/docsx"), b, true));
        assert_eq!(FOLD_CASE, cfg!(any(windows, target_os = "macos")));
        assert_eq!(same_path(a, Path::new("/w/docs/X.TXT")), FOLD_CASE);
    }

    /// On Linux a copy named like a held one but for case is another file, and is
    /// undone.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_path_differing_in_case_is_not_held_on_linux() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("work");
        let run_dir = tmp.path().join("runs/r1");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&run_dir).unwrap();
        let (upper, lower) = (root.join("A.txt"), root.join("a.txt"));
        fs::write(&upper, "x").unwrap();
        fs::write(&lower, "y").unwrap();
        let copied = |p: &Path| Entry::Copied {
            path: p.to_path_buf(),
            len: 1,
            sha256: file_sha256(p).unwrap(),
        };
        let mut log = RunLog {
            root,
            entries: vec![copied(&upper), copied(&lower)],
            notes: Vec::new(),
            undone: false,
            done: Vec::new(),
        };
        fs::write(&lower, "changed").unwrap();
        let u = undo_in(&run_dir, &mut log, Language::English);
        assert!(!upper.exists(), "{u:?}");
        assert_eq!(fs::read_to_string(&lower).unwrap(), "changed");
    }

    #[test]
    fn a_copied_file_outside_the_folder_is_left_whatever_the_log_says() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("work");
        let run_dir = tmp.path().join("runs/r1");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&run_dir).unwrap();
        let outside = tmp.path().join("x.txt");
        fs::write(&outside, "x").unwrap();
        let mut log = RunLog {
            root,
            entries: vec![Entry::Copied {
                path: outside.clone(),
                len: 1,
                sha256: file_sha256(&outside).unwrap(),
            }],
            notes: Vec::new(),
            undone: false,
            done: Vec::new(),
        };
        let u = undo_in(&run_dir, &mut log, Language::Korean);
        assert_eq!((u.restored, u.complete), (0, false), "{u:?}");
        assert_eq!(fs::read_to_string(outside).unwrap(), "x");
    }

    #[cfg(unix)]
    #[test]
    fn undo_leaves_alone_what_is_in_the_way() {
        let f = folder();
        let (_, dir, _) = run(&f, "rm a.txt", true);
        fs::write(f.root.join("a.txt"), "someone else's").unwrap();
        let u = undo(&dir, Language::Korean).unwrap();
        assert_eq!(u.restored, 0);
        assert_eq!(u.skipped.len(), 1);
        assert_eq!(read(f.root.join("a.txt")), "someone else's");
        assert_eq!(read(dir.join("trash/0/a.txt")), "a");
    }

    #[cfg(unix)]
    #[test]
    fn the_trash_refuses_a_path_that_left_the_folder() {
        let f = folder();
        let p = plan("rm docs/b.txt", &f.root, Shell::Sh);
        let r = prepare(&p, &f.root, &f.runs).unwrap();
        // Between the review and the end of the script, `docs` became a link out.
        let away = f.runs.parent().unwrap().join("away");
        fs::create_dir(&away).unwrap();
        fs::write(away.join("b.txt"), "outside").unwrap();
        fs::rename(f.root.join("docs"), f.root.join("docs-old")).unwrap();
        std::os::unix::fs::symlink(&away, f.root.join("docs")).unwrap();
        let log = finish(r, &p, true, Language::English);
        assert_eq!(log.entries, vec![]);
        assert!(
            log.notes[0].contains("outside the working folder"),
            "{:?}",
            log.notes
        );
        assert_eq!(read(away.join("b.txt")), "outside");
    }

    /// Hinata R06/R08/R09: the app data folder is on another drive and a folder inside
    /// what is deleted cannot be emptied. The trash refuses, and nothing is lost.
    #[cfg(unix)]
    #[test]
    fn the_trash_does_not_cross_drives_and_leaves_the_original_whole() {
        let Some(other) = other_volume_dir() else {
            crate::fs_safe::skip_environment("no second volume");
            return;
        };
        let f = folder();
        let runs = other.path().join("runs");
        let locked = f.root.join("docs/locked");
        fs::create_dir(&locked).unwrap();
        fs::write(locked.join("c.txt"), "c").unwrap();
        // Rename onto another drive fails and leaves the source. The folder
        // mode is not what keeps the original whole.
        assert!(!same_volume(&f.root, &runs));
        let p = plan("rm -r docs", &f.root, Shell::Sh);
        let r = prepare(&p, &f.root, &runs).unwrap();
        let dir = r.dir.clone();
        let log = finish(r, &p, true, Language::English);
        assert_eq!(log.entries, vec![]);
        assert!(log.notes[0].contains("another drive"), "{:?}", log.notes);
        assert!(!log.notes[0].contains("app data"), "{:?}", log.notes);
        assert_eq!(read(f.root.join("docs/b.txt")), "b");
        assert_eq!(read(f.root.join("docs/locked/c.txt")), "c");
        assert!(!dir.join("trash/0/docs").exists());
    }

    #[test]
    fn same_volume_sees_drives_and_paths_not_made_yet() {
        let f = folder();
        assert!(same_volume(&f.root, &f.runs.join("not/yet")));
        #[cfg(unix)]
        if let Some(other) = other_volume_dir() {
            assert!(!same_volume(&f.root, other.path()));
            assert!(!same_volume(&f.root, &other.path().join("not/yet")));
        }
    }

    /// Found whenever `/dev/shm` is another volume than the temp folder, so the
    /// cross-drive tests do not pass by quietly skipping.
    #[cfg(unix)]
    #[test]
    fn other_volume_dir_is_found_when_there_is_one() {
        use std::os::unix::fs::MetadataExt;
        let dev = |p: &Path| fs::metadata(p).map(|m| m.dev()).ok();
        let tmp = std::env::temp_dir();
        let shm = Path::new("/dev/shm");
        let differs = dev(shm).is_some_and(|d| Some(d) != dev(&tmp));
        let got = other_volume_dir();
        assert_eq!(
            got.is_some(),
            differs,
            "/dev/shm: {:?}, temp: {:?}",
            dev(shm),
            dev(&tmp)
        );
        if let Some(d) = got {
            assert_ne!(dev(d.path()), dev(&tmp));
            assert!(!same_volume(d.path(), &tmp));
        }
    }

    #[test]
    fn errors_are_put_in_words() {
        let cross = io::Error::from(io::ErrorKind::CrossesDevices);
        let ko = explain(&cross, Language::Korean);
        assert!(
            ko.contains("다른 드라이브") && ko.contains("마운트"),
            "{ko}"
        );
        // Not blamed on the app data folder: the mount may be in the working folder.
        assert!(!ko.contains("앱 데이터"), "{ko}");
        assert!(!explain(&cross, Language::English).contains("app data"));
        assert_eq!(
            explain(
                &io::Error::from(io::ErrorKind::AlreadyExists),
                Language::Korean
            ),
            "같은 이름이 이미 있습니다"
        );
        assert_eq!(
            explain(
                &io::Error::from(io::ErrorKind::Interrupted),
                Language::Korean
            ),
            "멈춤"
        );
        assert_eq!(
            explain(
                &io::Error::from(io::ErrorKind::ResourceBusy),
                Language::Korean
            ),
            "사용 중이거나 다른 드라이브가 연결된 폴더입니다"
        );
        // Others keep the system's words, without the number.
        let other = explain(&io::Error::from_raw_os_error(5), Language::English);
        assert!(!other.contains("os error") && !other.is_empty(), "{other}");
    }

    /// A step journaled before it ran counts as undone only when the original is
    /// still there as it was; if both places are empty, something is missing.
    #[test]
    fn a_journaled_step_with_nothing_on_either_side_is_not_undone() {
        let f = folder();
        let dir = f.runs.join("r");
        fs::create_dir_all(&dir).unwrap();
        for entry in [
            Entry::Moved {
                from: f.root.join("gone.txt"),
                to: f.root.join("z.txt"),
                dir: false,
            },
            Entry::Trashed {
                original: f.root.join("gone.txt"),
                stored: dir.join("trash/gone.txt"),
                dir: false,
            },
            // The same name is there, but a folder where a file was.
            Entry::Moved {
                from: f.root.join("docs"),
                to: f.root.join("z.txt"),
                dir: false,
            },
        ] {
            let mut log = RunLog {
                root: f.root.clone(),
                entries: vec![entry],
                notes: Vec::new(),
                undone: false,
                done: Vec::new(),
            };
            let out = undo_in(&dir, &mut log, Language::English);
            assert!(!out.complete && out.skipped.len() == 1, "{:?}", log.entries);
        }
    }

    #[cfg(unix)]
    #[test]
    fn links_are_not_followed_into_a_backup_or_the_trash() {
        let f = folder();
        let away = f.runs.parent().unwrap().join("away.txt");
        fs::write(&away, "outside").unwrap();
        std::os::unix::fs::symlink(&away, f.root.join("docs/link")).unwrap();
        let mut budget = u64::MAX;
        let e = copy_tree(&f.root.join("docs"), &f.runs.join("x"), &mut budget).unwrap_err();
        assert!(e.to_string().starts_with("link: "), "{e}");
        assert!(!f.runs.join("x/link").exists());
    }

    #[cfg(unix)]
    #[test]
    fn undo_goes_back_from_the_last_change() {
        let f = folder();
        let (_, dir, _) = run(&f, "mkdir out\nmv a.txt out", true);
        let u = undo(&dir, Language::Korean).unwrap();
        assert_eq!(u.restored, 2, "{u:?}");
        assert_eq!(read(f.root.join("a.txt")), "a");
        assert!(!f.root.join("out").exists());
    }

    #[test]
    fn backups_over_the_limit_stop_the_run() {
        let mut budget = 0;
        let f = folder();
        let e = copy_tree(&f.root.join("docs"), &f.runs.join("x"), &mut budget).unwrap_err();
        assert!(e.to_string().contains("1 GiB"));
    }
}
