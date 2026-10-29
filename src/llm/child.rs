//! Starting `llama-server` so that it does not outlive the app, and ending servers a
//! crashed run left behind.
//!
//! - Windows: every server joins one Job object created with
//!   `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`; when the app ends in any way the job handle
//!   closes and the system ends the servers. The server is started suspended, put in the
//!   job, and only then resumed, so it cannot start a process outside the job first. No
//!   console window is opened.
//! - Linux: the server gets `PR_SET_PDEATHSIG = SIGKILL`. The signal fires when the
//!   *thread* that started it ends, so servers are only started from the supervisor's
//!   thread, which lives as long as the app.
//! - macOS has neither. A server left by a crash is found next time through
//!   `state/runtime.pids` and ended.
//!
//! On every platform the holder of the runtime lock writes `state/runtime.pids`, and on
//! taking the lock ends what is listed there: a process with that pid whose program is
//! the recorded `llama-server` from this data folder and whose start time is the
//! recorded one, so a reused pid is not touched:
//!
//! - Linux: the process is pinned with `pidfd_open` first; the checks read the pinned
//!   process and `pidfd_send_signal` can only reach it.
//! - Windows: one handle is used for the checks and for `TerminateProcess`.
//! - macOS: no start time is read; only the program is compared (a limitation).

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
    /// The system's start time of the process ([`process_start_id`]); with the pid it
    /// names one process even after the pid is reused.
    #[serde(default)]
    pub start_id: Option<u64>,
}

impl PidRecord {
    /// For the running process `pid` (call it while the child is not yet waited for).
    pub fn new(pid: u32, exe: &Path) -> Self {
        Self {
            pid,
            exe: resolved(exe),
            started_unix: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            start_id: process_start_id(pid),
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
    return spawn_expecting_parent(cmd, std::process::id());
    #[cfg(not(target_os = "linux"))]
    {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            use windows_sys::Win32::System::Threading::{CREATE_NO_WINDOW, CREATE_SUSPENDED};
            // Suspended: it runs no code (and starts no process) until it is in the job.
            cmd.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
        }
        #[allow(unused_mut)]
        let mut child = cmd.spawn()?;
        #[cfg(windows)]
        if let Err(e) = win::adopt(&child).and_then(|()| win::resume(&child)) {
            // Without the job the server could outlive the app: do not use it.
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::Error::other(format!(
                "cannot tie llama-server to the app (job object): {}",
                e
            )));
        }
        Ok(child)
    }
}

/// [`spawn_guarded`] on Linux. The child exits with status 1 before running the program
/// when its parent is not `parent`: the app may have ended before the death signal was
/// set. Public only so a test can pass a wrong parent.
#[cfg(target_os = "linux")]
#[doc(hidden)]
pub fn spawn_expecting_parent(cmd: &mut Command, parent: u32) -> io::Result<Child> {
    use std::os::unix::process::CommandExt;
    let parent = parent as libc::pid_t;
    // SAFETY: the closure runs in the child between fork and exec and only calls
    // async-signal-safe functions.
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                libc::_exit(1);
            }
            Ok(())
        });
    }
    cmd.spawn()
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
/// then clears the record. A pid is ended only if its program and start time are still
/// the recorded ones, so a reused pid is never touched. Returns the pids ended.
///
/// A record without a start time (written before start times were recorded) cannot
/// tell its server from a later process with the same pid. Where the system reports
/// start times (Linux, Windows) it is therefore never ended, only cleared; there the
/// server ended with the app anyway (parent-death signal, job object). On macOS no
/// start times exist, so the program alone decides, as for every record there.
pub fn clean_stale(layout: &Layout, held: &RuntimeLock) -> Vec<u32> {
    let mut ended = Vec::new();
    for rec in read_records(layout) {
        if rec.pid != std::process::id() && end_if_recorded(&rec) {
            ended.push(rec.pid);
        }
    }
    let _ = write_records(layout, &[], held);
    ended
}

/// Whether `pid` still runs the process `rec` describes.
#[cfg(not(windows))]
fn is_recorded(pid: u32, rec: &PidRecord) -> bool {
    process_exe(pid).is_some_and(|exe| exe == rec.exe) && process_start_id(pid) == rec.start_id
}

#[cfg(target_os = "linux")]
fn end_if_recorded(rec: &PidRecord) -> bool {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    let Ok(pid) = libc::pid_t::try_from(rec.pid) else {
        return false;
    };
    // SAFETY: pidfd_open(2) takes a pid and flags and returns a new descriptor or -1.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    if fd < 0 {
        if pidfd_unavailable(io::Error::last_os_error().raw_os_error()) {
            return is_recorded(rec.pid, rec) && kill(rec.pid);
        }
        return false;
    }
    // SAFETY: `fd` is a new descriptor that nothing else owns.
    let fd = unsafe { OwnedFd::from_raw_fd(fd as libc::c_int) };
    // From here the pid cannot name another process while `fd` is open: if this one
    // ends, the pid stays taken until it is reaped, and the signal below fails.
    if !is_recorded(rec.pid, rec) {
        return false;
    }
    // SAFETY: pidfd_send_signal(2) on our open pidfd, no siginfo, no flags.
    let sent = unsafe {
        libc::syscall(
            libc::SYS_pidfd_send_signal,
            fd.as_raw_fd(),
            libc::SIGKILL,
            std::ptr::null::<libc::siginfo_t>(),
            0,
        )
    };
    sent == 0
}

/// Whether pidfd_open failed because pidfds cannot be used here, rather than because of
/// the pid: ENOSYS on kernels before 5.3, EPERM where a seccomp filter (some container
/// runtimes) blocks the call. Then the check is followed by a plain kill.
#[cfg(target_os = "linux")]
fn pidfd_unavailable(errno: Option<i32>) -> bool {
    matches!(errno, Some(libc::ENOSYS) | Some(libc::EPERM))
}

#[cfg(windows)]
fn end_if_recorded(rec: &PidRecord) -> bool {
    win::end_if(rec.pid, |exe, start| {
        resolved(&exe) == rec.exe && Some(start) == rec.start_id
    })
}

#[cfg(not(any(target_os = "linux", windows)))]
fn end_if_recorded(rec: &PidRecord) -> bool {
    is_recorded(rec.pid, rec) && kill(rec.pid)
}

/// When the process started, in the system's own units (Linux: clock ticks since boot
/// from `/proc/<pid>/stat`; Windows: the creation `FILETIME`); `None` when it cannot be
/// read, and always on macOS.
#[cfg(target_os = "linux")]
pub fn process_start_id(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{}/stat", pid)).ok()?;
    // The name (field 2) is in parentheses and may hold spaces; start time is field 22.
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(19)?.parse().ok()
}

#[cfg(windows)]
pub fn process_start_id(pid: u32) -> Option<u64> {
    win::start_id(pid)
}

#[cfg(not(any(target_os = "linux", windows)))]
pub fn process_start_id(_pid: u32) -> Option<u64> {
    None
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
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Thread32First, Thread32Next, TH32CS_SNAPTHREAD, THREADENTRY32,
    };
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, OpenThread, QueryFullProcessImageNameW, ResumeThread,
        TerminateProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
        THREAD_SUSPEND_RESUME,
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

    /// Resumes the threads of `child`, which was started suspended (it has one: its
    /// main thread). Fails when no thread could be resumed.
    pub fn resume(child: &Child) -> io::Result<()> {
        let pid = child.id();
        // SAFETY: plain snapshot call; the handle is checked and closed below.
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snap == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let snap = Handle(snap);
        // SAFETY: all-zero is a valid THREADENTRY32; dwSize is set as required.
        let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        let mut resumed = 0;
        // SAFETY: `entry` is writable and sized; `snap` is open.
        let mut more = unsafe { Thread32First(snap.0, &mut entry) } != 0;
        while more {
            if entry.th32OwnerProcessID == pid {
                // SAFETY: plain OpenThread; the handle is checked.
                let t = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
                if !t.is_null() {
                    let t = Handle(t);
                    // SAFETY: `t` is open with THREAD_SUSPEND_RESUME.
                    if unsafe { ResumeThread(t.0) } != u32::MAX {
                        resumed += 1;
                    }
                }
            }
            // SAFETY: as above.
            more = unsafe { Thread32Next(snap.0, &mut entry) } != 0;
        }
        if resumed == 0 {
            return Err(io::Error::other("could not resume the started server"));
        }
        Ok(())
    }

    /// An open handle, closed on drop.
    struct Handle(HANDLE);

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: our open handle.
            unsafe { CloseHandle(self.0) };
        }
    }

    /// An open process handle, closed on drop.
    struct Process(HANDLE);

    impl Process {
        fn open(pid: u32, access: u32) -> Option<Process> {
            // SAFETY: plain OpenProcess; the handle is checked.
            let h = unsafe { OpenProcess(access, 0, pid) };
            (!h.is_null()).then_some(Process(h))
        }

        fn exe(&self) -> Option<PathBuf> {
            let mut buf = vec![0u16; 32768];
            let mut len = buf.len() as u32;
            // SAFETY: `buf` is writable for `len` characters.
            let ok = unsafe {
                QueryFullProcessImageNameW(self.0, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len)
            };
            if ok == 0 {
                return None;
            }
            buf.truncate(len as usize);
            Some(PathBuf::from(std::ffi::OsString::from_wide(&buf)))
        }

        fn start_id(&self) -> Option<u64> {
            let zero = FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            };
            let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
            // SAFETY: four writable FILETIMEs.
            let ok = unsafe {
                GetProcessTimes(self.0, &mut created, &mut exited, &mut kernel, &mut user)
            };
            (ok != 0).then(|| {
                (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime)
            })
        }
    }

    impl Drop for Process {
        fn drop(&mut self) {
            // SAFETY: our open handle.
            unsafe { CloseHandle(self.0) };
        }
    }

    pub fn process_exe(pid: u32) -> Option<PathBuf> {
        Process::open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?.exe()
    }

    pub fn start_id(pid: u32) -> Option<u64> {
        Process::open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?.start_id()
    }

    /// Ends `pid` if `ours(program, start id)` says it is ours. The handle that is
    /// checked is the one terminated: while it is open the pid cannot be reused.
    pub fn end_if(pid: u32, ours: impl Fn(PathBuf, u64) -> bool) -> bool {
        let Some(p) = Process::open(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE)
        else {
            return false;
        };
        let (Some(exe), Some(start)) = (p.exe(), p.start_id()) else {
            return false;
        };
        // SAFETY: `p` is open with PROCESS_TERMINATE.
        ours(exe, start) && unsafe { TerminateProcess(p.0, 1) } != 0
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn blocked_or_missing_pidfds_fall_back_to_a_checked_kill() {
        assert!(pidfd_unavailable(Some(libc::ENOSYS)));
        assert!(pidfd_unavailable(Some(libc::EPERM)));
        // The pid is gone, or the call was wrong: nothing to end.
        assert!(!pidfd_unavailable(Some(libc::ESRCH)));
        assert!(!pidfd_unavailable(Some(libc::EINVAL)));
        assert!(!pidfd_unavailable(None));
    }
}
