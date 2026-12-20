//! Recursive folder totals for Quick Look and the docked pane.
//!
//! The walk runs on a worker. Directory symlinks and other directory reparse
//! points are not entered ([`crate::search::index::linked_dir`]). A file link
//! counts as its own length. A child that cannot be listed increments the
//! unread count. The selected folder's own listing error is returned as text.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

#[cfg(test)]
use std::cell::Cell;

/// A cached total is reused only for this long, and only while the folder's
/// own mtime is unchanged. A child edit that does not touch that mtime is
/// counted again once the wait has passed.
const CACHE_TTL: Duration = Duration::from_secs(2);

/// Counts gathered so far. `error` is set only when the selected folder itself
/// cannot be listed. `stopped` means the cancel flag ended the walk early.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tally {
    pub folders: u64,
    pub files: u64,
    pub bytes: u64,
    pub unread: u64,
    pub error: Option<String>,
    pub stopped: bool,
}

impl Tally {
    fn empty() -> Self {
        Self {
            folders: 0,
            files: 0,
            bytes: 0,
            unread: 0,
            error: None,
            stopped: false,
        }
    }
}

#[derive(Clone)]
struct Cached {
    mtime: Option<SystemTime>,
    at: Instant,
    tally: Tally,
}

fn cache() -> &'static Mutex<Vec<(PathBuf, Cached)>> {
    static CACHE: OnceLock<Mutex<Vec<(PathBuf, Cached)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

fn folder_mtime(path: &Path) -> Option<SystemTime> {
    fs::symlink_metadata(path).ok()?.modified().ok()
}

fn cached(path: &Path) -> Option<Tally> {
    let mtime = folder_mtime(path);
    let guard = cache().lock().unwrap_or_else(|p| p.into_inner());
    guard.iter().find_map(|(key, hit)| {
        (key == path && hit.mtime == mtime && hit.at.elapsed() < CACHE_TTL)
            .then(|| hit.tally.clone())
    })
}

fn store(path: &Path, tally: &Tally) {
    let mtime = folder_mtime(path);
    let mut guard = cache().lock().unwrap_or_else(|p| p.into_inner());
    let hit = Cached {
        mtime,
        at: Instant::now(),
        tally: tally.clone(),
    };
    if let Some(slot) = guard.iter_mut().find(|(key, _)| key == path) {
        slot.1 = hit;
    } else {
        if guard.len() >= 32 {
            guard.remove(0);
        }
        guard.push((path.to_path_buf(), hit));
    }
}

/// Test hook: the next [`begin`] recounts even if the folder mtime is unchanged.
#[cfg(test)]
fn expire_cache() {
    let mut guard = cache().lock().unwrap_or_else(|p| p.into_inner());
    for (_, hit) in guard.iter_mut() {
        hit.at = Instant::now() - CACHE_TTL - Duration::from_secs(1);
    }
}

#[cfg(test)]
thread_local! {
    static PANIC_WALK: Cell<bool> = const { Cell::new(false) };
}

/// Test hook: the next [`begin`] on this thread panics once inside its worker.
#[cfg(test)]
fn panic_next_walk() {
    PANIC_WALK.with(|flag| flag.set(true));
}

/// A message from the worker. `Started` names the thread that walks.
pub enum Msg {
    Started(std::thread::ThreadId),
    Progress(Tally),
    Done(Tally),
}

pub struct Job {
    pub rx: std::sync::mpsc::Receiver<Msg>,
    pub cancel: Arc<AtomicBool>,
}

/// Starts the walk on a thread named `folder-scan` and returns at once.
pub fn begin(path: PathBuf) -> Job {
    let cancel = Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel();
    let flag = Arc::clone(&cancel);
    #[cfg(test)]
    let panic_this = PANIC_WALK.with(|slot| slot.replace(false));
    let spawned = std::thread::Builder::new()
        .name("folder-scan".into())
        .spawn(move || {
            let _ = tx.send(Msg::Started(std::thread::current().id()));
            if let Some(hit) = cached(&path) {
                let _ = tx.send(Msg::Done(hit));
                return;
            }
            let walked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                #[cfg(test)]
                if panic_this {
                    panic!("folder scan test panic");
                }
                let mut sent = 0u64;
                walk(&path, &flag, |so_far| {
                    sent = sent.saturating_add(1);
                    if sent == 1 || sent.is_multiple_of(32) {
                        let _ = tx.send(Msg::Progress(so_far.clone()));
                    }
                })
            }));
            let tally = match walked {
                Ok(tally) => tally,
                Err(_) => {
                    let mut failed = Tally::empty();
                    failed.error = Some("the folder count stopped".into());
                    failed
                }
            };
            if !tally.stopped && tally.error.is_none() {
                store(&path, &tally);
            }
            let _ = tx.send(Msg::Done(tally));
        });
    if spawned.is_err() {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut failed = Tally::empty();
        failed.error = Some("folder scan did not start".into());
        let _ = tx.send(Msg::Done(failed));
        return Job { rx, cancel };
    }
    Job { rx, cancel }
}

/// Walks `path` on this thread. Tests use this to check the totals and the
/// cancel flag. The window uses [`begin`].
pub fn walk(path: &Path, cancel: &AtomicBool, mut on_progress: impl FnMut(&Tally)) -> Tally {
    let mut tally = Tally::empty();
    visit(path, 0, cancel, &mut tally, &mut on_progress);
    tally
}

fn visit(
    path: &Path,
    depth: usize,
    cancel: &AtomicBool,
    tally: &mut Tally,
    on_progress: &mut impl FnMut(&Tally),
) {
    if cancel.load(Ordering::Relaxed) {
        tally.stopped = true;
        return;
    }
    if depth > 64 {
        tally.unread = tally.unread.saturating_add(1);
        return;
    }
    if depth == 0 && crate::search::index::linked_dir(path) {
        if let Ok(meta) = fs::symlink_metadata(path) {
            tally.bytes = tally.bytes.saturating_add(meta.len());
        }
        on_progress(tally);
        return;
    }
    let rd = match fs::read_dir(path) {
        Ok(rd) => rd,
        Err(err) => {
            if depth == 0 {
                tally.error = Some(io_reason(&err));
            } else {
                tally.unread = tally.unread.saturating_add(1);
            }
            return;
        }
    };
    for item in rd {
        if cancel.load(Ordering::Relaxed) {
            tally.stopped = true;
            return;
        }
        let Ok(item) = item else {
            tally.unread = tally.unread.saturating_add(1);
            continue;
        };
        let child = item.path();
        let meta = match fs::symlink_metadata(&child) {
            Ok(meta) => meta,
            Err(_) => {
                tally.unread = tally.unread.saturating_add(1);
                continue;
            }
        };
        if crate::search::index::linked_dir(&child) {
            tally.folders = tally.folders.saturating_add(1);
        } else if meta.file_type().is_symlink() {
            tally.files = tally.files.saturating_add(1);
            tally.bytes = tally.bytes.saturating_add(meta.len());
        } else if meta.is_dir() {
            tally.folders = tally.folders.saturating_add(1);
            visit(&child, depth + 1, cancel, tally, on_progress);
            if tally.stopped {
                return;
            }
        } else {
            tally.files = tally.files.saturating_add(1);
            tally.bytes = tally.bytes.saturating_add(meta.len());
        }
        on_progress(tally);
    }
}

fn io_reason(err: &io::Error) -> String {
    let text = err.to_string();
    if text.is_empty() {
        "unreadable".to_string()
    } else {
        text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn dir_with(files: &[(&str, &[u8])]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for (name, bytes) in files {
            let path = dir.path().join(name);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(path, bytes).unwrap();
        }
        dir
    }

    #[test]
    fn a_nested_folder_sums_every_descendant() {
        let dir = dir_with(&[
            ("a.txt", b"0123456789"),
            ("sub/b.txt", b"01234567890123456789"),
        ]);
        let tally = walk(dir.path(), &AtomicBool::new(false), |_| {});
        assert_eq!(tally.files, 2);
        assert_eq!(tally.folders, 1);
        assert_eq!(tally.bytes, 30);
        assert_eq!(tally.unread, 0);
        assert!(tally.error.is_none());
        assert!(!tally.stopped);
    }

    fn try_dir_link(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(target, link).is_ok()
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (target, link);
            false
        }
    }

    fn try_file_link(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_file(target, link).is_ok()
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (target, link);
            false
        }
    }

    #[test]
    fn a_directory_symlink_is_not_followed_even_when_it_loops() {
        let dir = dir_with(&[("a.txt", &[1, 2, 3, 4])]);
        let sub = dir.path().join("sub");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("b.txt"), [9, 9]).unwrap();
        let loop_link = sub.join("loop");
        let file_link = dir.path().join("file.link");
        if !try_dir_link(dir.path(), &loop_link) || !try_file_link(&sub.join("b.txt"), &file_link) {
            crate::fs_safe::skip_environment("a directory or file symlink could not be created");
            return;
        }
        let link_len = match fs::symlink_metadata(&file_link) {
            Ok(meta) => meta.len(),
            Err(err) => {
                crate::fs_safe::skip_environment(&format!(
                    "the file symlink is not visible: {err}"
                ));
                return;
            }
        };
        let tally = walk(dir.path(), &AtomicBool::new(false), |_| {});
        assert!(tally.bytes < 100, "followed the loop: {tally:?}");
        assert_eq!(tally.bytes, 4 + 2 + link_len);
        assert!(!tally.stopped);
    }

    #[test]
    fn a_selected_directory_link_is_not_entered() {
        let dir = dir_with(&[("a.txt", &[1, 2, 3, 4, 5, 6, 7, 8])]);
        let link = dir.path().with_file_name("via-link");
        if !try_dir_link(dir.path(), &link) {
            crate::fs_safe::skip_environment("a directory symlink could not be created");
            return;
        }
        let meta = match fs::symlink_metadata(&link) {
            Ok(meta) => meta,
            Err(err) => {
                crate::fs_safe::skip_environment(&format!(
                    "the directory symlink is not visible: {err}"
                ));
                return;
            }
        };
        let tally = walk(&link, &AtomicBool::new(false), |_| {});
        assert_eq!(tally.files, 0, "{tally:?}");
        assert_eq!(tally.folders, 0, "{tally:?}");
        assert_eq!(tally.bytes, meta.len(), "{tally:?}");
        assert_ne!(tally.bytes, 8, "followed the directory link: {tally:?}");
    }

    #[test]
    fn the_cancel_flag_stops_the_walk() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..40 {
            fs::write(dir.path().join(format!("f{i}.bin")), [1u8; 8]).unwrap();
        }
        let cancel = AtomicBool::new(false);
        let mut steps = 0u32;
        let tally = walk(dir.path(), &cancel, |_| {
            steps = steps.saturating_add(1);
            if steps >= 3 {
                cancel.store(true, Ordering::Relaxed);
            }
        });
        assert!(tally.stopped, "{tally:?}");
        assert!(tally.files < 40, "{tally:?}");
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_child_is_counted() {
        use std::os::unix::fs::PermissionsExt;
        let dir = dir_with(&[("ok.txt", b"hi")]);
        let secret = dir.path().join("secret");
        fs::create_dir(&secret).unwrap();
        fs::write(secret.join("hidden.txt"), b"no").unwrap();
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o0)).unwrap();
        let opened = fs::read_dir(&secret);
        if opened.is_ok() {
            let _ = fs::set_permissions(&secret, fs::Permissions::from_mode(0o755));
            crate::fs_safe::skip_environment("mode 000 did not hide the folder");
            return;
        }
        let tally = walk(dir.path(), &AtomicBool::new(false), |_| {});
        let _ = fs::set_permissions(&secret, fs::Permissions::from_mode(0o755));
        assert_eq!(tally.unread, 1, "{tally:?}");
        assert_eq!(tally.files, 1, "{tally:?}");
        assert!(tally.error.is_none(), "{tally:?}");
    }

    #[test]
    fn the_top_folder_error_is_the_reason() {
        let missing = tempfile::tempdir().unwrap().path().join("gone");
        let tally = walk(&missing, &AtomicBool::new(false), |_| {});
        assert!(tally.error.as_ref().is_some_and(|e| !e.is_empty()));
        assert_eq!(tally.files, 0);
    }

    #[test]
    fn the_walk_does_not_run_on_the_caller_thread() {
        let dir = dir_with(&[("a.txt", b"z")]);
        let job = begin(dir.path().to_path_buf());
        let msg = job.rx.recv_timeout(Duration::from_secs(2)).unwrap();
        let Msg::Started(id) = msg else {
            panic!("the worker did not name its thread");
        };
        assert_ne!(id, std::thread::current().id());
        let _ = job.rx.recv_timeout(Duration::from_secs(2));
    }

    #[test]
    fn a_changed_mtime_is_counted_again() {
        let dir = dir_with(&[("a.txt", b"12345")]);
        let first = begin(dir.path().to_path_buf());
        let mut done = None;
        while let Ok(msg) = first.rx.recv_timeout(Duration::from_secs(2)) {
            if let Msg::Done(tally) = msg {
                done = Some(tally);
            }
        }
        assert_eq!(done.unwrap().bytes, 5);
        fs::write(dir.path().join("b.txt"), b"123456789").unwrap();
        let file = match fs::File::open(dir.path()) {
            Ok(file) => file,
            Err(err) => {
                crate::fs_safe::skip_environment(&format!(
                    "cannot open the folder to set its time: {err}"
                ));
                return;
            }
        };
        if let Err(err) = file.set_modified(SystemTime::now() + Duration::from_secs(2)) {
            crate::fs_safe::skip_environment(&format!("cannot set the folder time: {err}"));
            return;
        }
        drop(file);
        let second = begin(dir.path().to_path_buf());
        let mut again = None;
        while let Ok(msg) = second.rx.recv_timeout(Duration::from_secs(2)) {
            if let Msg::Done(tally) = msg {
                again = Some(tally);
            }
        }
        assert_eq!(again.unwrap().bytes, 14);
    }

    #[test]
    fn a_child_edit_is_counted_again_after_the_cache_expires() {
        let dir = dir_with(&[("a.txt", b"12345")]);
        let first = begin(dir.path().to_path_buf());
        let mut done = None;
        while let Ok(msg) = first.rx.recv_timeout(Duration::from_secs(2)) {
            if let Msg::Done(tally) = msg {
                done = Some(tally);
            }
        }
        assert_eq!(done.unwrap().bytes, 5);
        fs::write(dir.path().join("a.txt"), b"123456789").unwrap();
        expire_cache();
        let second = begin(dir.path().to_path_buf());
        let mut again = None;
        while let Ok(msg) = second.rx.recv_timeout(Duration::from_secs(2)) {
            if let Msg::Done(tally) = msg {
                again = Some(tally);
            }
        }
        assert_eq!(again.unwrap().bytes, 9);
    }

    #[test]
    fn a_panic_in_the_walk_still_sends_done() {
        let dir = dir_with(&[("a.txt", b"z")]);
        panic_next_walk();
        let job = begin(dir.path().to_path_buf());
        let mut done = None;
        while let Ok(msg) = job.rx.recv_timeout(Duration::from_secs(2)) {
            if let Msg::Done(tally) = msg {
                done = Some(tally);
            }
        }
        let tally = done.expect("done");
        assert!(tally.error.is_some(), "{tally:?}");
        assert!(!tally.stopped);
    }
}
