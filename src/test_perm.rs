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
///
/// `Ok` means this process removed it, so the mode did not hold. A permission
/// refusal (`EACCES` or `EPERM`) means it held and the probe is still there.
/// Any other error, including a probe that is already gone, is a broken check.
fn unlink_is_blocked(probe: &Path) -> bool {
    match std::fs::remove_file(probe) {
        Ok(()) => false,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
            if !probe.exists() {
                panic!(
                    "unlink of {} was refused but the probe is gone",
                    probe.display()
                );
            }
            true
        }
        Err(err) => panic!("unlink probe {}: {err}", probe.display()),
    }
}

/// `Ok` is not blocked. Permission denied is blocked. Anything else is a broken check.
fn denied(result: std::io::Result<()>, path: &Path, what: &str) -> bool {
    match result {
        Ok(()) => false,
        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => true,
        Err(err) => panic!("{what} {}: {err}", path.display()),
    }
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
            crate::fs_safe::skip_environment(&format!(
                "skipping {test}: mode 0o555 did not stop unlink"
            ));
            None
        }
    }
}

/// True when opening `path` for reading is refused.
///
/// Mode `0o000` does not stop root. Callers that expect a read to fail should
/// skip when this is false.
pub fn read_is_blocked(path: &Path) -> bool {
    denied(std::fs::File::open(path).map(|_| ()), path, "reading")
}

/// True when opening `path` for writing is refused.
///
/// Mode `0o444` does not stop root. A read-only file is only that when this is true.
pub fn write_is_blocked(path: &Path) -> bool {
    denied(
        std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .map(|_| ()),
        path,
        "writing",
    )
}

/// Continues when `path` cannot be read. Otherwise prints why and returns false
/// so the caller can restore the mode and skip the assertions that need it.
pub fn skip_unless_unreadable(path: &Path, test: &str) -> bool {
    if read_is_blocked(path) {
        true
    } else {
        crate::fs_safe::skip_environment(&format!("skipping {test}: mode 0o000 did not stop read"));
        false
    }
}

/// Continues when `path` cannot be opened for writing. Otherwise prints why.
pub fn skip_unless_unwritable(path: &Path, test: &str) -> bool {
    if write_is_blocked(path) {
        true
    } else {
        crate::fs_safe::skip_environment(&format!(
            "skipping {test}: mode 0o444 did not stop write"
        ));
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A helper that always said "not blocked" would skip every permission test
    /// and stay green. On an account that cannot unlink, the probe is still
    /// there, so that answer fails here. Root really can unlink, so the same
    /// answer is the true one and this test passes there.
    #[test]
    fn a_refused_unlink_stays_blocked_and_a_removed_probe_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let probe = dir.path().join(".unlink-probe");
        std::fs::write(&probe, b"p").unwrap();
        set_mode(dir.path(), 0o555).unwrap();
        let blocked = unlink_is_blocked(&probe);
        set_mode(dir.path(), 0o755).unwrap();
        if blocked {
            assert!(probe.exists(), "a blocked unlink must leave the probe");
        } else {
            assert!(
                !probe.exists(),
                "an allowed unlink must remove the probe; a helper that always says not blocked leaves it"
            );
        }
    }

    #[test]
    #[should_panic(expected = "unlink probe")]
    fn a_missing_probe_is_not_an_allowed_unlink() {
        let dir = tempfile::tempdir().unwrap();
        let _ = unlink_is_blocked(&dir.path().join(".unlink-probe"));
    }
}
