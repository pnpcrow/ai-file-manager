//! PDF and docx text is read in a child process: the app's own program started again
//! with [`WORKER_ARG`]. Whatever a file does to the reader (crash, run out of memory or
//! stack, hang) ends only the child; the file is then found by name only.
//!
//! The child gets the file's kind, its timeout and its bytes on stdin. Once it has
//! them it writes [`READY_MARK`], and only then does the timeout start: loading the
//! program is not the document hanging. It writes its answer on stdout after
//! [`ANSWER_MARK`]. It may use at most [`CHILD_MEMORY`] of address space (unix:
//! `RLIMIT_AS`, which macOS does not enforce; Windows: a job object's process memory
//! limit), and is killed after the timeout it is given. It also ends itself after
//! three times that, and on Linux when the thread that started it ends, in case
//! nobody is left to kill it. It gets only the environment that loading the program
//! may need ([`KEPT_ENV`]).

use super::extract::{ExtractError, Kind, MAX_CHARS, MAX_DOC_BYTES};
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// The first argument that makes the program read one document and exit.
pub const WORKER_ARG: &str = "--extract-worker";
/// What comes before the child's answer, so other output is never taken for one.
const ANSWER_MARK: &[u8] = b"\0AIFM-EXTRACT-ANSWER-1\0";
/// What the child writes once it has the document and is about to read it.
const READY_MARK: &[u8] = b"\0AIFM-EXTRACT-READY-1\0";
/// How long the child may take to start and write [`READY_MARK`]. A short document
/// timeout must not run out while the program is still being loaded (the test
/// harness, under a busy machine). Past this the child is killed like a hang.
pub(crate) const CHILD_STARTUP: Duration = Duration::from_secs(60);
/// Most address space the child may use.
pub const CHILD_MEMORY: u64 = 2 << 30;
/// Longest answer read from the child: [`MAX_CHARS`] characters as JSON.
const MAX_ANSWER_BYTES: u64 = (MAX_CHARS as u64) * 4 * 6 + 1024;
/// Variables the child keeps (where they are set): those that finding the
/// program's libraries may need. Nothing else of the app's environment reaches the
/// code that reads untrusted files.
const KEPT_ENV: [&str; 5] = [
    "PATH",
    "LD_LIBRARY_PATH",
    "DYLD_LIBRARY_PATH",
    "SystemRoot",
    "windir",
];
/// How often a wait for a child looks whether the search was closed.
const STOP_CHECK: Duration = Duration::from_millis(50);

/// How many times its timeout a child lives at most, killed or not.
const SELF_EXIT_TIMES: u32 = 3;

/// In `main`, before anything else: when started as a reader, reads one document and
/// exits.
pub fn run_if_asked() {
    if std::env::args_os().nth(1).is_some_and(|a| a == WORKER_ARG) {
        serve();
        std::process::exit(0);
    }
}

fn kind_byte(kind: Kind) -> u8 {
    match kind {
        Kind::Text => 0,
        Kind::Pdf => 1,
        Kind::Docx => 2,
    }
}

fn kind_of_byte(b: u8) -> Option<Kind> {
    match b {
        0 => Some(Kind::Text),
        1 => Some(Kind::Pdf),
        2 => Some(Kind::Docx),
        _ => None,
    }
}

/// What comes before the file's bytes: its kind and the timeout in milliseconds.
fn header(kind: Kind, timeout: Duration) -> [u8; 5] {
    let ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX);
    let mut h = [kind_byte(kind), 0, 0, 0, 0];
    h[1..].copy_from_slice(&ms.to_le_bytes());
    h
}

/// The child: reads the kind, the timeout and the bytes, writes the answer.
fn serve() {
    let mut head = [0u8; 5];
    if std::io::stdin().lock().read_exact(&mut head).is_err() {
        return;
    }
    let ms = u32::from_le_bytes([head[1], head[2], head[3], head[4]]);
    // Ends itself if the app is gone and nobody kills it.
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(ms.into()) * SELF_EXIT_TIMES);
        std::process::exit(2);
    });
    let mut input = vec![head[0]];
    let read = std::io::stdin()
        .lock()
        .take(MAX_DOC_BYTES + 1)
        .read_to_end(&mut input);
    // The parent starts the document timeout when it sees this, not at spawn.
    {
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(READY_MARK);
        let _ = out.flush();
    }
    #[cfg(test)]
    tests::act_up(&input);
    let answer = match (read, input.split_first()) {
        (Ok(_), Some((&k, bytes))) => match kind_of_byte(k) {
            Some(kind) => {
                let bytes = bytes.to_vec();
                drop(input);
                std::panic::catch_unwind(move || super::extract::read_document(kind, bytes))
                    .unwrap_or_else(|_| Err(ExtractError::Unreadable("the reader failed".into())))
            }
            None => Err(ExtractError::Io("unknown kind".into())),
        },
        (Ok(_), None) => Err(ExtractError::Io("nothing to read".into())),
        (Err(e), _) => Err(ExtractError::Io(e.to_string())),
    };
    let Ok(json) = serde_json::to_vec(&answer) else {
        return;
    };
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(ANSWER_MARK);
    let _ = out.write_all(&json);
    let _ = out.flush();
}

/// The program to start as a reader: this one. On Linux `/proc/self/exe`, which
/// still starts it after its file was deleted or replaced (an update while the app
/// runs), where [`std::env::current_exe`] names a path that is gone.
fn program() -> std::io::Result<std::path::PathBuf> {
    #[cfg(test)]
    if let Some(p) = tests::PROGRAM.with_borrow(|p| p.clone()) {
        return Ok(p);
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let me = std::path::Path::new("/proc/self/exe");
        if me.exists() {
            return Ok(me.into());
        }
    }
    std::env::current_exe()
}

/// The command that starts a child reader.
fn child_command() -> std::io::Result<Command> {
    let mut cmd = Command::new(program()?);
    cmd.env_clear();
    for name in KEPT_ENV {
        if let Some(v) = std::env::var_os(name) {
            cmd.env(name, v);
        }
    }
    #[cfg(not(test))]
    cmd.arg(WORKER_ARG);
    // Tests run in the test program: its test `child_entry` serves.
    #[cfg(test)]
    cmd.args([
        "search::worker::tests::child_entry",
        "--exact",
        "--ignored",
        "--nocapture",
        "--test-threads=1",
        "-q",
    ])
    .env(tests::CHILD_ENV, "1");
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // A test tells the hanging child where to say it has reached its loop.
    #[cfg(test)]
    if let Some(path) = tests::READY_PATH.with(|p| p.borrow().clone()) {
        cmd.env(tests::READY_ENV, path);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Captured before the fork: in the child, `getppid` is this or, once the
        // parent is gone, whoever inherited the child.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let parent_pid = std::process::id() as libc::pid_t;
        // SAFETY: runs in the child between fork and exec and only calls
        // async-signal-safe functions. `spawn` returns at the fork, so the parent
        // may already be dead; the death signal is not delivered backwards.
        unsafe {
            cmd.pre_exec(move || {
                let limit = libc::rlimit {
                    rlim_cur: CHILD_MEMORY as libc::rlim_t,
                    rlim_max: CHILD_MEMORY as libc::rlim_t,
                };
                libc::setrlimit(libc::RLIMIT_AS, &limit);
                // Ends with the thread that started it (the search worker).
                #[cfg(any(target_os = "linux", target_os = "android"))]
                {
                    if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::getppid() != parent_pid {
                        libc::_exit(1);
                    }
                }
                Ok(())
            });
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    Ok(cmd)
}

/// What the thread reading the child's stdout reports.
enum ChildOut {
    /// [`READY_MARK`] has been seen; the document timeout starts.
    Ready,
    /// The child closed its stdout, or the answer cap was reached.
    Done(Vec<u8>),
}

/// The text of a PDF or docx, read by a child process that is given at most `timeout`.
/// A child that ends without an answer (a crash, out of memory or stack) gives
/// [`ExtractError::Unreadable`]; one that takes too long is killed and gives
/// [`ExtractError::TimedOut`]. Setting `stop` (the search closing) kills it at once
/// and gives [`ExtractError::NoReader`], so the file is read again another time.
/// The timeout starts when the child writes [`READY_MARK`], not when it is spawned.
pub fn read_in_child(
    kind: Kind,
    bytes: Vec<u8>,
    timeout: Duration,
    stop: &AtomicBool,
) -> Result<String, ExtractError> {
    #[cfg(test)]
    tests::clear_wait_after_ready();
    let no_reader = |e: std::io::Error| ExtractError::NoReader(e.to_string());
    let mut child = child_command()
        .map_err(no_reader)?
        .spawn()
        .map_err(no_reader)?;
    #[cfg(windows)]
    let _job = win::limit(&child);
    let (Some(mut stdin), Some(mut stdout)) = (child.stdin.take(), child.stdout.take()) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(ExtractError::NoReader("no pipe to the reader".into()));
    };
    let writer = std::thread::spawn(move || {
        // A child that stopped reading makes this fail; its answer tells why.
        let _ = stdin
            .write_all(&header(kind, timeout))
            .and_then(|()| stdin.write_all(&bytes));
    });
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        let mut saw_ready = false;
        loop {
            if out.len() as u64 >= MAX_ANSWER_BYTES {
                break;
            }
            let room = (MAX_ANSWER_BYTES as usize).saturating_sub(out.len());
            let cap = buf.len().min(room);
            let n = match stdout.read(&mut buf[..cap]) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            let from = out.len().saturating_sub(READY_MARK.len());
            out.extend_from_slice(&buf[..n]);
            if !saw_ready
                && out[from..]
                    .windows(READY_MARK.len())
                    .any(|w| w == READY_MARK)
            {
                saw_ready = true;
                let _ = tx.send(ChildOut::Ready);
            }
        }
        let _ = tx.send(ChildOut::Done(out));
    });
    // `Err(true)` is the search closing; `Err(false)` is a timeout.
    let startup_end = Instant::now() + CHILD_STARTUP;
    let mut ready_at: Option<Instant> = None;
    let out = loop {
        if stop.load(Ordering::SeqCst) {
            break Err(true);
        }
        let deadline = match ready_at {
            Some(t) => t + timeout,
            None => startup_end,
        };
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            // An answer that arrived as the clock ran out is still that answer.
            match rx.try_recv() {
                Ok(ChildOut::Ready) => {
                    ready_at = Some(Instant::now());
                    continue;
                }
                Ok(ChildOut::Done(buf)) => break Ok(buf),
                Err(_) => break Err(false),
            }
        }
        match rx.recv_timeout(left.min(STOP_CHECK)) {
            Ok(ChildOut::Ready) => ready_at = Some(Instant::now()),
            Ok(ChildOut::Done(buf)) => break Ok(buf),
            Err(_) => {}
        }
    };
    if out.is_err() {
        let _ = child.kill();
    }
    let status = child.wait();
    let _ = writer.join();
    let _ = reader.join();
    #[cfg(test)]
    if let Some(t) = ready_at {
        tests::note_wait_after_ready(t.elapsed());
    }
    let out = match out {
        Ok(out) => out,
        Err(true) => return Err(ExtractError::NoReader("the search was closed".into())),
        Err(false) => return Err(ExtractError::TimedOut),
    };
    answer(&out).unwrap_or_else(|| {
        let how = match status {
            Ok(s) => s.to_string(),
            Err(e) => e.to_string(),
        };
        Err(ExtractError::Unreadable(format!(
            "the reader stopped without an answer ({how})"
        )))
    })
}

/// The answer after the last [`ANSWER_MARK`] in the child's output.
fn answer(out: &[u8]) -> Option<Result<String, ExtractError>> {
    let at = out
        .windows(ANSWER_MARK.len())
        .rposition(|w| w == ANSWER_MARK)?;
    serde_json::from_slice(&out[at + ANSWER_MARK.len()..]).ok()
}

#[cfg(windows)]
mod win {
    use super::CHILD_MEMORY;
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
    };

    /// A job holding one child: closing it ends the child.
    pub struct Job(HANDLE);

    impl Drop for Job {
        fn drop(&mut self) {
            // SAFETY: our open handle, closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    /// Puts `child` in a job of its own with the memory limit. None if that fails:
    /// the child then has only the timeout.
    pub fn limit(child: &Child) -> Option<Job> {
        // SAFETY: no name and default security; the handle is checked.
        let h = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if h.is_null() {
            return None;
        }
        let job = Job(h);
        // SAFETY: all-zero is a valid JOBOBJECT_EXTENDED_LIMIT_INFORMATION.
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_PROCESS_MEMORY;
        info.ProcessMemoryLimit = CHILD_MEMORY as usize;
        // SAFETY: `info` is the structure the class names, with its size.
        let set = unsafe {
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        // SAFETY: both handles are open; the child's is owned by `child`.
        let ok = set != 0
            && unsafe { AssignProcessToJobObject(job.0, child.as_raw_handle() as HANDLE) } != 0;
        ok.then_some(job)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Set for a test program started as a child reader.
    pub const CHILD_ENV: &str = "AIFM_EXTRACT_CHILD";
    /// Set (to its own path) for a test program that deletes itself, then reads.
    const DELETED_ENV: &str = "AIFM_EXTRACT_DELETED";
    /// Set to a path the hanging child creates once it is in its loop.
    pub const READY_ENV: &str = "AIFM_EXTRACT_READY";

    thread_local! {
        /// The program [`read_in_child`] starts on this thread, when a test sets one.
        pub static PROGRAM: std::cell::RefCell<Option<std::path::PathBuf>> =
            const { std::cell::RefCell::new(None) };
        /// Passed to the child as [`READY_ENV`] when a test sets one.
        pub static READY_PATH: std::cell::RefCell<Option<std::path::PathBuf>> =
            const { std::cell::RefCell::new(None) };
        /// How long the last [`read_in_child`] waited after [`READY_MARK`].
        static WAIT_AFTER_READY: std::cell::Cell<Option<Duration>> = const { std::cell::Cell::new(None) };
    }

    pub(super) fn clear_wait_after_ready() {
        WAIT_AFTER_READY.with(|w| w.set(None));
    }

    pub(super) fn note_wait_after_ready(waited: Duration) {
        WAIT_AFTER_READY.with(|w| w.set(Some(waited)));
    }

    fn wait_after_ready() -> Option<Duration> {
        WAIT_AFTER_READY.with(|w| w.get())
    }

    /// The child side of [`read_in_child`] in tests: the test program started again
    /// runs only this test.
    #[test]
    #[ignore = "run by read_in_child as a child process"]
    fn child_entry() {
        if std::env::var_os(CHILD_ENV).is_some() {
            serve();
            std::process::exit(0);
        }
    }

    /// Files whose bytes start with `%TEST-` make the child misbehave.
    pub fn act_up(input: &[u8]) {
        let Some(what) = input.get(1..).and_then(|b| b.strip_prefix(b"%TEST-")) else {
            return;
        };
        if what.starts_with(b"ABORT") {
            std::process::abort();
        } else if what.starts_with(b"OOM") {
            // More than the child may use: the allocation fails and the child aborts.
            // Without the limit it would not (pages are only reserved): then answer.
            let mut v: Vec<u8> = Vec::new();
            if v.try_reserve_exact((CHILD_MEMORY + (1 << 30)) as usize)
                .is_ok()
            {
                let mut out = std::io::stdout().lock();
                let _ = out.write_all(ANSWER_MARK);
                let _ = out.write_all(br#"{"Ok":"no memory limit"}"#);
                let _ = out.flush();
                std::process::exit(0);
            }
            std::alloc::handle_alloc_error(std::alloc::Layout::new::<[u8; 1 << 20]>());
        } else if what.starts_with(b"STACK") {
            fn deeper(n: u64) -> u64 {
                if n == u64::MAX {
                    return 0;
                }
                let pad = std::hint::black_box([n; 64]);
                deeper(n + 1) + pad[0]
            }
            std::hint::black_box(deeper(0));
        } else if what.starts_with(b"HANG") {
            // After the harness has finished writing, so a later broken pipe is not
            // what ends this process.
            if let Some(path) = std::env::var_os(READY_ENV) {
                let _ = std::fs::write(path, b"1");
            }
            loop {
                std::thread::sleep(Duration::from_secs(1));
            }
        } else if what.starts_with(b"PANIC") {
            panic!("a reader bug");
        } else if what.starts_with(b"BIG") {
            // An answer longer than any real one: not taken.
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(ANSWER_MARK);
            let _ = out.write_all(br#"{"Ok":""#);
            let _ = out.write_all(&vec![b'a'; MAX_ANSWER_BYTES as usize]);
            let _ = out.write_all(br#""}"#);
            let _ = out.flush();
            std::process::exit(0);
        } else if what.starts_with(b"ENV") {
            let names: Vec<String> = std::env::vars_os()
                .map(|(k, _)| k.to_string_lossy().into_owned())
                .collect();
            let json = serde_json::to_vec(&Ok::<_, ExtractError>(names.join(" "))).unwrap();
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(ANSWER_MARK);
            let _ = out.write_all(&json);
            let _ = out.flush();
            std::process::exit(0);
        }
    }

    fn read(bytes: &[u8]) -> Result<String, ExtractError> {
        read_in_child(
            Kind::Pdf,
            bytes.to_vec(),
            Duration::from_secs(2),
            &AtomicBool::new(false),
        )
    }

    #[test]
    fn a_child_that_dies_gives_an_error_not_a_crash() {
        // Only Linux enforces the memory limit the "OOM" child runs into.
        let kinds: &[&str] = if cfg!(any(target_os = "linux", target_os = "android")) {
            &["ABORT", "OOM", "STACK", "PANIC"]
        } else {
            &["ABORT", "STACK", "PANIC"]
        };
        for what in kinds {
            let r = read(format!("%TEST-{what}").as_bytes());
            assert!(
                matches!(&r, Err(ExtractError::Unreadable(e)) if e.contains("without an answer")),
                "{what}: {r:?}"
            );
        }
        assert_eq!(read(b"%TEST-HANG"), Err(ExtractError::TimedOut));
        // From when the child had the document, not from spawn: loading the test
        // harness under load is not the reader hanging. Self-exit is three times
        // the timeout; ten seconds is still that timeout, not the self-exit.
        let waited = wait_after_ready();
        assert!(
            waited.is_some_and(|d| d < Duration::from_secs(10)),
            "the hang was not cut off at its timeout ({waited:?})"
        );
    }

    /// Closing the search kills a child still reading, without waiting for its
    /// timeout (#32 Q1).
    #[test]
    fn a_closed_search_kills_its_reader_at_once() {
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let started = std::time::Instant::now();
        let t = std::thread::spawn(move || {
            read_in_child(
                Kind::Pdf,
                b"%TEST-HANG".to_vec(),
                Duration::from_secs(60),
                &s,
            )
        });
        std::thread::sleep(Duration::from_millis(300));
        stop.store(true, Ordering::SeqCst);
        let r = t.join().unwrap();
        assert!(matches!(r, Err(ExtractError::NoReader(_))), "{r:?}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn an_answer_too_long_is_not_taken() {
        let r = read(b"%TEST-BIG");
        assert!(
            matches!(&r, Err(ExtractError::Unreadable(e)) if e.contains("without an answer")),
            "{:?}",
            r.as_ref().map(|t| t.len())
        );
    }

    #[test]
    fn the_child_gets_only_what_loading_needs() {
        let Ok(names) = read(b"%TEST-ENV") else {
            panic!("no answer");
        };
        assert!(std::env::var_os("HOME")
            .or(std::env::var_os("USERPROFILE"))
            .is_some());
        for name in names.split(' ').filter(|n| !n.is_empty()) {
            assert!(
                KEPT_ENV.contains(&name) || name == CHILD_ENV,
                "{name} reached the child: {names}"
            );
        }
    }

    /// Starts a child that hangs, with `timeout`, and nobody to kill it.
    fn hanging_child(timeout: Duration) -> std::process::Child {
        let mut child = child_command().unwrap().spawn().unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(&header(Kind::Pdf, timeout)).unwrap();
        stdin.write_all(b"%TEST-HANG").unwrap();
        drop(stdin);
        child
    }

    /// A child nobody kills ends itself after three times its timeout.
    #[test]
    fn a_child_left_alone_ends_itself() {
        let timeout = Duration::from_millis(400);
        let mut child = hanging_child(timeout);
        let started = std::time::Instant::now();
        let ended = loop {
            if let Some(s) = child.try_wait().unwrap() {
                break Some(s);
            }
            if started.elapsed() > timeout * SELF_EXIT_TIMES + Duration::from_secs(5) {
                break None;
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        if ended.is_none() {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert_eq!(ended.and_then(|s| s.code()), Some(2), "{ended:?}");
        assert!(started.elapsed() >= timeout * (SELF_EXIT_TIMES - 1));
    }

    /// Set for a test program that starts a hanging child, says its pid and waits to
    /// be killed.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    const PARENT_ENV: &str = "AIFM_EXTRACT_PARENT";

    /// State and start time (clock ticks since boot) from `/proc`, when `pid` is
    /// that same process. A reused pid has another start time.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn proc_born(pid: u32) -> Option<(char, u64)> {
        let text = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let rest = text.rsplit_once(')')?.1;
        let state = rest.split_whitespace().next()?.chars().next()?;
        // Field 22 is starttime; 19 tokens after the state token.
        let start = rest.split_whitespace().nth(19)?.parse().ok()?;
        Some((state, start))
    }

    /// On Linux a child whose app dies (killed, so it cannot clean up) is ended at
    /// once, not left until it ends itself.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn a_child_ends_with_its_app() {
        use std::io::BufRead;
        let ready_dir = tempfile::tempdir().unwrap();
        let ready = ready_dir.path().join("hanging");
        let mut parent = Command::new(std::env::current_exe().unwrap())
            .args([
                "search::worker::tests::parent_entry",
                "--exact",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
                "-q",
            ])
            .env(PARENT_ENV, "1")
            .env(READY_ENV, &ready)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (line_tx, line_rx) = mpsc::channel();
        let mut out = std::io::BufReader::new(parent.stdout.take().unwrap());
        std::thread::spawn(move || {
            let mut line = String::new();
            loop {
                line.clear();
                if out.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                if line.starts_with("CHILD ") {
                    let _ = line_tx.send(line);
                    break;
                }
            }
        });
        let line = line_rx
            .recv_timeout(CHILD_STARTUP)
            .expect("the child pid was not reported");
        let pid: u32 = line.trim().strip_prefix("CHILD ").unwrap().parse().unwrap();
        let born = proc_born(pid).map(|(_, start)| start);
        // The same process, and not a zombie left for its parent to collect.
        let alive = || matches!(proc_born(pid), Some((state, start)) if Some(start) == born && state != 'Z');
        assert!(alive(), "the child runs");
        // In the hang, the harness has stopped writing. Dying then is the death
        // signal, not a broken pipe from those lines. The deadline is the startup
        // budget: a fixed second is not enough when the machine is busy.
        let until = Instant::now() + CHILD_STARTUP;
        while !ready.exists() && Instant::now() < until {
            assert!(alive(), "the child died before it hung");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(ready.exists(), "the child never started hanging");
        assert!(alive(), "the child hangs");
        parent.kill().unwrap();
        parent.wait().unwrap();
        // Well under the child's own timeout (60s, and three times that to end
        // itself). A child the death signal does not reach is still here.
        let until = Instant::now() + Duration::from_secs(30);
        while alive() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!alive(), "the child outlived its app");
    }

    /// The other side of [`a_child_ends_with_its_app`].
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    #[ignore = "run by a_child_ends_with_its_app"]
    fn parent_entry() {
        if std::env::var_os(PARENT_ENV).is_none() {
            return;
        }
        if let Some(path) = std::env::var_os(READY_ENV) {
            READY_PATH.with(|p| *p.borrow_mut() = Some(path.into()));
        }
        // Long enough that only the app's death can end the child in the test's time.
        // Never waited for: this process is killed, and the child with it.
        #[allow(clippy::zombie_processes)]
        let child = hanging_child(Duration::from_secs(60));
        println!("CHILD {}", child.id());
        let _ = std::io::stdout().flush();
        loop {
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    #[test]
    fn a_child_reads_a_pdf_and_a_docx() {
        let pdf = super::super::extract::tests::tiny_pdf("child budget");
        let no = AtomicBool::new(false);
        let text = read_in_child(Kind::Pdf, pdf, Duration::from_secs(20), &no).unwrap();
        assert!(text.contains("child budget"), "{text:?}");
        let r = read_in_child(
            Kind::Docx,
            b"not a zip".to_vec(),
            Duration::from_secs(20),
            &no,
        );
        assert!(matches!(r, Err(ExtractError::Unreadable(_))), "{r:?}");
    }

    #[test]
    fn a_program_that_cannot_start_is_no_reader() {
        PROGRAM.set(Some("/nonexistent/aifm-reader".into()));
        let r = read(b"%PDF-1.4");
        PROGRAM.set(None);
        assert!(matches!(r, Err(ExtractError::NoReader(_))), "{r:?}");
    }

    /// The app's file deleted or replaced while it runs (an update): readers still
    /// start. The test program, linked under another name, deletes that name and
    /// reads a PDF.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    #[test]
    fn a_deleted_program_still_starts_readers() {
        let exe = std::env::current_exe().unwrap();
        let dir = tempfile::Builder::new()
            .prefix(".aifm-deleted-")
            .tempdir_in(exe.parent().unwrap())
            .unwrap();
        let copy = dir.path().join("aifm-deleted");
        if std::fs::hard_link(&exe, &copy).is_err() {
            std::fs::copy(&exe, &copy).unwrap();
        }
        let out = Command::new(&copy)
            .args([
                "search::worker::tests::deleted_entry",
                "--exact",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
                "-q",
            ])
            .env(DELETED_ENV, &copy)
            .stderr(Stdio::inherit())
            .output()
            .unwrap();
        let out = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.contains("DELETED-READ Ok(") && out.contains("child budget"),
            "{out}"
        );
    }

    /// The other side of [`a_deleted_program_still_starts_readers`].
    #[test]
    #[ignore = "run by a_deleted_program_still_starts_readers"]
    fn deleted_entry() {
        let Some(me) = std::env::var_os(DELETED_ENV) else {
            return;
        };
        std::fs::remove_file(&me).unwrap();
        let named = std::env::current_exe().unwrap();
        assert!(!named.exists(), "{named:?}");
        let pdf = super::super::extract::tests::tiny_pdf("child budget");
        let r = read_in_child(
            Kind::Pdf,
            pdf,
            Duration::from_secs(20),
            &AtomicBool::new(false),
        );
        println!("DELETED-READ {r:?}");
    }

    #[test]
    fn only_the_last_mark_starts_the_answer() {
        let mut out = b"running 1 test\n".to_vec();
        out.extend_from_slice(ANSWER_MARK);
        out.extend_from_slice(b"junk");
        out.extend_from_slice(ANSWER_MARK);
        out.extend_from_slice(br#"{"Ok":"text"}"#);
        assert_eq!(answer(&out), Some(Ok("text".into())));
        assert_eq!(answer(b"no mark"), None);
    }
}
