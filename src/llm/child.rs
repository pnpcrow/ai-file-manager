//! Starting `llama-server` so that it does not outlive the app, and ending servers a
//! crashed run left behind.
//!
//! - Windows: every server joins one Job object created with
//!   `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`; when the app ends in any way the job handle
//!   closes and the system ends the servers. No console window is opened.
//! - Linux: the server gets `PR_SET_PDEATHSIG = SIGKILL`. The signal fires when the
//!   *thread* that started it ends, so servers are only started from the supervisor's
//!   thread, which lives as long as the app.
//! - macOS has neither. A server left by a crash is found next time through
//!   `state/runtime.pids` and ended.
//!
//! On every platform the holder of the runtime lock writes `state/runtime.pids`, and on
//! taking the lock ends what is listed there: a process with that pid whose program is
//! the recorded `llama-server` from this data folder.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::lock::RuntimeLock;
use super::store::Layout;

/// One running server, as written to `state/runtime.pids`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PidRecord {
    pub pid: u32,
    /// The server program, with links resolved.
    pub exe: PathBuf,
    /// When it was started, in seconds since 1970, for the log.
    pub started_unix: u64,
}

impl PidRecord {
    pub fn new(pid: u32, exe: &Path) -> Self {
        Self {
            pid,
            exe: resolved(exe),
            started_unix: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
        }
    }
}

/// `path` with links resolved, in the form the system reports a process's program.
pub fn resolved(path: &Path) -> PathBuf {
    dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Starts `cmd` so that it ends with the app (see the module comment). On Linux the
/// caller's thread must live as long as the server should.
pub fn spawn_guarded(cmd: &mut Command) -> io::Result<Child> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        let parent = std::process::id() as libc::pid_t;
        // SAFETY: the closure runs in the child between fork and exec and only calls
        // async-signal-safe functions.
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                    return Err(io::Error::last_os_error());
                }
                // The app may have ended before the signal was set.
                if libc::getppid() != parent {
                    libc::_exit(1);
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
    let child = cmd.spawn()?;
    #[cfg(windows)]
    if let Err(e) = win::adopt(&child) {
        // Keep the server: the pid record still ends it on the next run.
        eprintln!("llama-server not in the job object: {}", e);
    }
    Ok(child)
}

/// Ends `child`: on Unix `SIGTERM` first and `SIGKILL` after `grace`; on Windows at
/// once. Waits for it, so no zombie is left.
pub fn stop(child: &mut Child, grace: Duration) {
    if let Ok(Some(_)) = child.try_wait() {
        return;
    }
    #[cfg(unix)]
    {
        // SAFETY: plain kill(2) on our own child, which has not been waited for, so
        // its pid is not reused yet.
        unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
        let until = std::time::Instant::now() + grace;
        while std::time::Instant::now() < until {
            if let Ok(Some(_)) = child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    #[cfg(not(unix))]
    let _ = grace;
    let _ = child.kill();
    let _ = child.wait();
}

/// The servers recorded by the last holder of the runtime lock; empty when there is
/// no file or it cannot be read.
pub fn read_records(layout: &Layout) -> Vec<PidRecord> {
    fs::read(layout.runtime_pids_file())
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Replaces `state/runtime.pids` (written to a temporary file, then renamed). Only the
/// holder of the runtime lock writes it.
pub fn write_records(
    layout: &Layout,
    records: &[PidRecord],
    _held: &RuntimeLock,
) -> io::Result<()> {
    let path = layout.runtime_pids_file();
    if records.is_empty() {
        return match fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    }
    let dir = path.parent().expect("state folder");
    fs::create_dir_all(dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut tmp, records)?;
    tmp.as_file().sync_all()?;
    tmp.persist(&path).map_err(|e| e.error)?;
    Ok(())
}

/// Ends the servers a previous holder of the runtime lock recorded and left running,
/// then clears the record. A pid is ended only if its program is still the recorded
/// one, so a reused pid is never touched. Returns the pids ended.
pub fn clean_stale(layout: &Layout, held: &RuntimeLock) -> Vec<u32> {
    let mut ended = Vec::new();
    for rec in read_records(layout) {
        if rec.pid == std::process::id() {
            continue;
        }
        if process_exe(rec.pid).is_some_and(|exe| exe == rec.exe) && kill(rec.pid) {
            ended.push(rec.pid);
        }
    }
    let _ = write_records(layout, &[], held);
    ended
}

/// The program a running process was started from, links resolved; `None` when there
/// is no such process or it cannot be inspected.
#[cfg(target_os = "linux")]
pub fn process_exe(pid: u32) -> Option<PathBuf> {
    fs::read_link(format!("/proc/{}/exe", pid)).ok()
}

#[cfg(target_os = "macos")]
pub fn process_exe(pid: u32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: `buf` is writable for the size passed.
    let n = unsafe {
        libc::proc_pidpath(
            pid as libc::c_int,
            buf.as_mut_ptr() as *mut libc::c_void,
            buf.len() as u32,
        )
    };
    if n <= 0 {
        return None;
    }
    buf.truncate(n as usize);
    Some(resolved(Path::new(std::ffi::OsStr::from_bytes(&buf))))
}

#[cfg(windows)]
pub fn process_exe(pid: u32) -> Option<PathBuf> {
    win::process_exe(pid).map(|p| resolved(&p))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub fn process_exe(_pid: u32) -> Option<PathBuf> {
    None
}

#[cfg(unix)]
fn kill(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: plain kill(2); the caller checked the pid runs our server.
    unsafe { libc::kill(pid, libc::SIGKILL) == 0 }
}

#[cfg(windows)]
fn kill(pid: u32) -> bool {
    win::kill(pid)
}

#[cfg(not(any(unix, windows)))]
fn kill(_pid: u32) -> bool {
    false
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::io;
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;
    use std::path::PathBuf;
    use std::process::Child;
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, TerminateProcess, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    };

    /// The job handle, kept open for the life of the app; 0 if it could not be made.
    static JOB: OnceLock<usize> = OnceLock::new();

    fn job() -> Option<HANDLE> {
        let h = *JOB.get_or_init(|| {
            // SAFETY: no name and default security; the handle is checked.
            let h = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if h.is_null() {
                return 0;
            }
            // SAFETY: all-zero is a valid JOBOBJECT_EXTENDED_LIMIT_INFORMATION.
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // SAFETY: `info` is the structure the class names, with its size.
            let ok = unsafe {
                SetInformationJobObject(
                    h,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const c_void,
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if ok == 0 {
                // SAFETY: `h` is our open handle.
                unsafe { CloseHandle(h) };
                return 0;
            }
            h as usize
        });
        (h != 0).then_some(h as HANDLE)
    }

    pub fn adopt(child: &Child) -> io::Result<()> {
        let Some(job) = job() else {
            return Err(io::Error::other("no job object"));
        };
        // SAFETY: both handles are open; the child's is owned by `child`.
        if unsafe { AssignProcessToJobObject(job, child.as_raw_handle() as HANDLE) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub fn process_exe(pid: u32) -> Option<PathBuf> {
        // SAFETY: the handle is checked and closed below.
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if h.is_null() {
            return None;
        }
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        // SAFETY: `buf` is writable for `len` characters.
        let ok = unsafe {
            QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len)
        };
        // SAFETY: `h` is our open handle.
        unsafe { CloseHandle(h) };
        if ok == 0 {
            return None;
        }
        buf.truncate(len as usize);
        Some(PathBuf::from(std::ffi::OsString::from_wide(&buf)))
    }

    pub fn kill(pid: u32) -> bool {
        // SAFETY: the handle is checked and closed below.
        let h = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
        if h.is_null() {
            return false;
        }
        // SAFETY: `h` is open with PROCESS_TERMINATE.
        let ok = unsafe { TerminateProcess(h, 1) } != 0;
        // SAFETY: `h` is our open handle.
        unsafe { CloseHandle(h) };
        ok
    }
}
