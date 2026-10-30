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

use crate::script_safety::{within, ChangeKind, Plan};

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
    },
    /// A copy of what the script was about to overwrite.
    BackedUp {
        original: PathBuf,
        stored: PathBuf,
    },
    /// A path that was not there before the script ran.
    Created {
        path: PathBuf,
    },
    Moved {
        from: PathBuf,
        to: PathBuf,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunLog {
    pub root: PathBuf,
    pub entries: Vec<Entry>,
    /// What could not be done, in the words of the run.
    pub notes: Vec<String>,
    pub undone: bool,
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
    let mut run = Run {
        dir,
        log: RunLog {
            root: root.to_path_buf(),
            entries: Vec::new(),
            notes: Vec::new(),
            undone: false,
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
                stored,
            });
        }
    }
    write_log(&run.log_path(), &run.log)?;
    Ok(run)
}

fn backed_up(log: &RunLog, p: &Path) -> bool {
    log.entries
        .iter()
        .any(|e| matches!(e, Entry::BackedUp { original, .. } if original == p))
}

/// `<base>/<i>/<file name of p>`.
fn slot(base: &Path, i: usize, p: &Path) -> PathBuf {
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
pub fn finish(mut run: Run, plan: &Plan, ended_well: bool, is_ko: bool) -> RunLog {
    for (i, c) in plan.changes.iter().enumerate() {
        let (to_existed, from_existed) = run.existed.get(i).copied().unwrap_or((true, true));
        let to_now = fs::symlink_metadata(&c.to).is_ok();
        match c.kind {
            ChangeKind::Delete => {}
            ChangeKind::Move => {
                let from = c.from.clone().unwrap_or_default();
                if from_existed && fs::symlink_metadata(&from).is_err() && to_now {
                    run.log.entries.push(Entry::Moved {
                        from,
                        to: c.to.clone(),
                    });
                }
            }
            _ if !to_existed && to_now => {
                run.log.entries.push(Entry::Created { path: c.to.clone() })
            }
            _ => {}
        }
    }
    let deletes = plan
        .changes
        .iter()
        .enumerate()
        .filter(|(_, c)| c.kind == ChangeKind::Delete);
    for (i, c) in deletes {
        if !ended_well {
            run.log.notes.push(if is_ko {
                format!(
                    "스크립트가 실패해서 '{}'은(는) 지우지 않았습니다.",
                    c.to.display()
                )
            } else {
                format!(
                    "The script failed, so '{}' was not deleted.",
                    c.to.display()
                )
            });
            continue;
        }
        if fs::symlink_metadata(&c.to).is_err() {
            continue;
        }
        let stored = slot(&run.dir.join("trash"), i, &c.to);
        match trash(&c.to, &stored, &run.log.root) {
            Ok(()) => run.log.entries.push(Entry::Trashed {
                original: c.to.clone(),
                stored,
            }),
            Err(e) => run.log.notes.push(if is_ko {
                format!(
                    "'{}'을(를) 휴지통으로 옮기지 못했습니다: {e}",
                    c.to.display()
                )
            } else {
                format!("Could not move '{}' to the trash: {e}", c.to.display())
            }),
        }
    }
    if let Err(e) = write_log(&run.log_path(), &run.log) {
        run.log.notes.push(format!("log.json: {e}"));
    }
    run.log
}

/// Moves `p` to `stored`, checking again that it is inside `root`.
fn trash(p: &Path, stored: &Path, root: &Path) -> io::Result<()> {
    let parent = p
        .parent()
        .ok_or_else(|| io::Error::other("no parent folder"))?;
    let inside = match (dunce::canonicalize(parent), dunce::canonicalize(root)) {
        (Ok(parent), Ok(root)) => within(&parent, &root),
        _ => false,
    };
    if !inside {
        return Err(io::Error::other("outside the working folder"));
    }
    move_path(p, stored)
}

/// A rename, or a copy and remove across drives (links are not followed).
fn move_path(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    if fs::symlink_metadata(to).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "already there",
        ));
    }
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    let mut budget = u64::MAX;
    copy_tree(from, to, &mut budget)?;
    if fs::symlink_metadata(from)?.is_dir() {
        fs::remove_dir_all(from)
    } else {
        fs::remove_file(from)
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

fn write_log(path: &Path, log: &RunLog) -> io::Result<()> {
    let json = serde_json::to_string_pretty(log).map_err(io::Error::other)?;
    fs::write(path, json)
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
}

/// Puts back what the run in `run_dir` changed, newest first. What the run created
/// goes to `run_dir/undo/`.
pub fn undo(run_dir: &Path, is_ko: bool) -> io::Result<Undone> {
    let path = run_dir.join("log.json");
    let mut log = read_log(&path)?;
    if log.undone {
        return Err(io::Error::other(if is_ko {
            "이미 되돌렸습니다"
        } else {
            "Already undone"
        }));
    }
    let away = run_dir.join("undo");
    let mut out = Undone::default();
    let skip = |out: &mut Undone, p: &Path| {
        out.skipped.push(if is_ko {
            format!("'{}' 자리에 다른 것이 있어 그대로 두었습니다", p.display())
        } else {
            format!("Left '{}' alone: something else is there", p.display())
        })
    };
    for (i, e) in log.entries.iter().enumerate().rev() {
        let done = match e {
            Entry::Trashed { original, stored } => {
                fs::symlink_metadata(original).is_err() && move_path(stored, original).is_ok()
            }
            Entry::Moved { from, to } => {
                fs::symlink_metadata(from).is_err() && move_path(to, from).is_ok()
            }
            Entry::Created { path } => match fs::symlink_metadata(path) {
                Err(_) => true,
                Ok(_) => move_path(path, &slot(&away, i, path)).is_ok(),
            },
            Entry::BackedUp { original, stored } => {
                let cleared = match fs::symlink_metadata(original) {
                    Err(_) => true,
                    Ok(_) => move_path(original, &slot(&away, i, original)).is_ok(),
                };
                let mut budget = u64::MAX;
                cleared && copy_tree(stored, original, &mut budget).is_ok()
            }
        };
        let at = match e {
            Entry::Trashed { original, .. } | Entry::BackedUp { original, .. } => original,
            Entry::Moved { from, .. } => from,
            Entry::Created { path } => path,
        };
        if done {
            out.restored += 1;
        } else {
            skip(&mut out, at);
        }
    }
    log.undone = true;
    write_log(&path, &log)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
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

    fn read(p: PathBuf) -> String {
        fs::read_to_string(p).unwrap()
    }

    /// Runs `script` (sh) the way the app does, with `ok` as its ending.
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
        let log = finish(r, &p, ok, true);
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
            }]
        );
        assert_eq!(read_log(&dir.join("log.json")).unwrap(), log);
        let u = undo(&dir, true).unwrap();
        assert_eq!(
            u,
            Undone {
                restored: 1,
                skipped: vec![]
            }
        );
        assert_eq!(read(f.root.join("docs/b.txt")), "b");
        // Once only.
        assert!(undo(&dir, true).is_err());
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
                },
                Entry::Created {
                    path: f.root.join("c.txt")
                },
                Entry::Created {
                    path: f.root.join("out")
                },
            ]
        );
        let u = undo(&dir, false).unwrap();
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
            }]
        );
        undo(&dir, true).unwrap();
        assert_eq!(read(f.root.join("a.txt")), "a");
        assert!(!f.root.join("docs/a.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn undo_leaves_alone_what_is_in_the_way() {
        let f = folder();
        let (_, dir, _) = run(&f, "rm a.txt", true);
        fs::write(f.root.join("a.txt"), "someone else's").unwrap();
        let u = undo(&dir, true).unwrap();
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
        let log = finish(r, &p, true, false);
        assert_eq!(log.entries, vec![]);
        assert!(
            log.notes[0].contains("outside the working folder"),
            "{:?}",
            log.notes
        );
        assert_eq!(read(away.join("b.txt")), "outside");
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
        let u = undo(&dir, true).unwrap();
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
