//! Exclusive locks shared by every window and process of the app.
//!
//! - `state/install.lock` ([`InstallLock`]): installing, removing, rolling back,
//!   verifying again, cleaning downloads and the start-up cleanup each run only while
//!   holding it, so one window's cleanup never deletes files another window's install
//!   has verified but not recorded yet.
//! - `state/runtime.lock` ([`RuntimeLock`]): held while this process runs a local
//!   `llama-server`, so at most one runs per data folder. Only its holder starts
//!   servers and reads or rewrites `state/runtime.pids`.
//!
//! When both are needed the runtime lock is taken first. Locks are taken without
//! waiting: a second taker gets [`BUSY`] or [`RUNTIME_BUSY`] at once. The operating
//! system drops a lock when its holder exits, also after a crash.

use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};

use super::store::Layout;

/// The error text when another window holds the lock. Shown translated by
/// [`localize`].
pub const BUSY: &str = "Another window of the app is installing or cleaning up";

/// [`BUSY`] and [`RUNTIME_BUSY`] for the UI; other texts are returned unchanged.
pub fn localize(error: &str, is_ko: bool) -> String {
    if error == BUSY {
        busy_message(is_ko).to_string()
    } else if error == RUNTIME_BUSY {
        if is_ko {
            "다른 앱 창(프로세스)에서 로컬 AI를 실행하고 있습니다. 그 창을 닫거나 그 창에서 \"지금 모두 내리기\"를 누른 뒤 다시 시도하세요.".to_string()
        } else {
            "Another app window (process) is running the local AI. Close it, or press \"Unload all now\" there, and try again.".to_string()
        }
    } else {
        error.to_string()
    }
}

pub fn busy_message(is_ko: bool) -> &'static str {
    if is_ko {
        "다른 앱 창에서 설치나 정리를 하고 있습니다. 끝난 뒤 다시 시도하세요."
    } else {
        "Another window of the app is installing or cleaning up. Try again when it is done."
    }
}

/// Held while it lives; dropping it releases the lock.
#[derive(Debug)]
pub struct InstallLock {
    _file: File,
    /// `Layout::root` of the folder this lock guards.
    root: PathBuf,
}

impl InstallLock {
    /// Takes the lock, or returns `Err(BUSY)` if another holder has it. Creates
    /// `state/` and the lock file when missing.
    pub fn try_acquire(layout: &Layout) -> Result<InstallLock, String> {
        let file = lock_file(&layout.lock_file(), BUSY)?;
        Ok(InstallLock {
            _file: file,
            root: layout.root.clone(),
        })
    }

    /// Whether this lock guards `layout`'s folder.
    ///
    /// Compares the paths as given, without resolving links, `..` or letter case. Every
    /// caller builds its `Layout` the same way, so the paths match; if they ever did not,
    /// cleanup would be refused, which is the safe direction.
    pub fn guards(&self, layout: &Layout) -> bool {
        self.root == layout.root
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

/// The error text when another process of the app runs the local AI.
pub const RUNTIME_BUSY: &str = "Another app process is running the local AI";

/// Held while this process may run `llama-server`; dropping it releases the lock.
#[derive(Debug)]
pub struct RuntimeLock {
    _file: File,
}

impl RuntimeLock {
    /// Takes the lock, or returns `Err(RUNTIME_BUSY)` if another holder has it.
    pub fn try_acquire(layout: &Layout) -> Result<RuntimeLock, String> {
        let file = lock_file(&layout.runtime_lock_file(), RUNTIME_BUSY)?;
        Ok(RuntimeLock { _file: file })
    }
}

/// Opens (creating it and its folder when missing) and locks `path`; `busy` is the
/// error when another holder has it.
fn lock_file(path: &Path, busy: &str) -> Result<File, String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("Cannot create {}: {}", dir.display(), e))?;
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .map_err(|e| format!("Cannot open {}: {}", path.display(), e))?;
    match imp::try_lock(&file) {
        Ok(true) => Ok(file),
        Ok(false) => Err(busy.to_string()),
        Err(e) => Err(format!("Cannot lock {}: {}", path.display(), e)),
    }
}

#[cfg(unix)]
mod imp {
    use std::fs::File;
    use std::io;
    use std::os::unix::io::AsRawFd;

    /// `flock` belongs to the open file, so two opens conflict even in one process.
    pub fn try_lock(file: &File) -> io::Result<bool> {
        // SAFETY: the descriptor is owned by `file` and open.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            return Ok(true);
        }
        let e = io::Error::last_os_error();
        if e.kind() == io::ErrorKind::WouldBlock {
            Ok(false)
        } else {
            Err(e)
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::fs::File;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;
    use windows_sys::Win32::Storage::FileSystem::{
        LockFileEx, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;

    /// `LockFileEx` belongs to the handle, so two opens conflict even in one process.
    pub fn try_lock(file: &File) -> io::Result<bool> {
        // SAFETY: an all-zero OVERLAPPED is valid (offset 0, no event).
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        // SAFETY: the handle is owned by `file` and open; `ov` outlives the call,
        // which does not wait because of LOCKFILE_FAIL_IMMEDIATELY.
        let ok = unsafe {
            LockFileEx(
                file.as_raw_handle() as _,
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                1,
                0,
                &mut ov,
            )
        };
        if ok != 0 {
            return Ok(true);
        }
        let e = io::Error::last_os_error();
        if e.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) {
            Ok(false)
        } else {
            Err(e)
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use std::fs::File;
    use std::io;

    pub fn try_lock(_file: &File) -> io::Result<bool> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "no file locks"))
    }
}
