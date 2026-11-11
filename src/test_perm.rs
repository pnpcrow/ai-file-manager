//! Test-only helper for a directory whose mode is `0o555`.
//!
//! Root, and anyone else with `CAP_DAC_OVERRIDE`, ignores that mode and can
//! still unlink. Callers lock, then skip when the probe file disappears.
//! The probe is removed before the rest of the test runs, and again from
//! `Drop` after write permission is restored, so a normal account does not
//! leave `.unlink-probe` in the temporary directory.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    let mut perms = std::fs::metadata(path)?.permissions();
    perms.set_mode(mode);
    std::fs::set_permissions(path, perms)
}

/// `probe` was created inside a directory that is now mode `0o555`.
/// True only when removing it is refused and the file is still there.
fn unlink_is_blocked(probe: &Path) -> bool {
    std::fs::remove_file(probe).is_err() && probe.exists()
}

/// Puts `path` into mode `0o555` until dropped, so a change inside it fails
/// and the temporary directory can still be removed afterwards.
pub struct ReadonlyDir {
    path: PathBuf,
    probe: PathBuf,
}

impl ReadonlyDir {
    /// Locks `dir` at `0o555` when unlink inside it is actually refused.
    ///
    /// Returns `None` when this process can still unlink. The mode is restored
    /// and the probe is gone. Returns `Some` when unlink is refused: the probe
    /// is deleted (write permission is put back just long enough) and the
    /// directory is `0o555` again, without the probe.
    fn lock_if_unlink_blocked(dir: &Path) -> Option<Self> {
        let path = dir.to_path_buf();
        let probe = path.join(".unlink-probe");
        std::fs::write(&probe, b"p").unwrap();
        set_mode(&path, 0o555).unwrap();
        let guard = Self { path, probe };
        if !unlink_is_blocked(&guard.probe) {
            return None;
        }
        guard.remove_probe();
        Some(guard)
    }

    /// Unlink is refused, so the probe is still there. Restore write, delete
    /// it, and lock again. `Drop` deletes it if this removal fails.
    fn remove_probe(&self) {
        set_mode(&self.path, 0o755).unwrap();
        if self.probe.exists() {
            std::fs::remove_file(&self.probe).unwrap();
        }
        set_mode(&self.path, 0o555).unwrap();
    }
}

impl Drop for ReadonlyDir {
    fn drop(&mut self) {
        let _ = set_mode(&self.path, 0o755);
        let _ = std::fs::remove_file(&self.probe);
    }
}

/// Locks `dir` at `0o555`, or skips `test` when that mode does not stop unlink.
///
/// `None` means the caller should return. The reason is already on stderr.
/// `Some` keeps the directory read-only until dropped, with no probe file left
/// inside it.
pub fn readonly_dir_or_skip(dir: &Path, test: &str) -> Option<ReadonlyDir> {
    match ReadonlyDir::lock_if_unlink_blocked(dir) {
        Some(guard) => Some(guard),
        None => {
            eprintln!("skipping {test}: mode 0o555 did not stop unlink");
            None
        }
    }
}

/// True when opening `path` for reading is refused.
///
/// Mode `0o000` does not stop root. Callers that expect a read to fail should
/// skip when this is false.
pub fn read_is_blocked(path: &Path) -> bool {
    std::fs::File::open(path).is_err()
}

/// Continues when `path` cannot be read. Otherwise prints why and returns false
/// so the caller can restore the mode and skip the assertions that need it.
pub fn skip_unless_unreadable(path: &Path, test: &str) -> bool {
    if read_is_blocked(path) {
        true
    } else {
        eprintln!("skipping {test}: mode 0o000 did not stop read");
        false
    }
}
