//! Free space on the drive that holds a folder.

use std::io;
use std::path::{Path, PathBuf};

/// Total and free bytes on the drive of `path`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Volume {
    pub total: u64,
    pub free: u64,
}

/// Bytes available to this user on the drive of `path`. `path` need not exist yet: the
/// nearest existing parent is asked.
pub fn available_space(path: &Path) -> io::Result<u64> {
    Ok(volume_space(path)?.free)
}

/// Total and free bytes on the drive of `path`.
pub fn volume_space(path: &Path) -> io::Result<Volume> {
    let existing = nearest_existing(path)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no existing parent folder"))?;
    imp::volume(&existing)
}

/// `used / total` in `0.0..=1.0`. An unknown or empty total is `0.0`.
pub fn used_fraction(total: u64, free: u64) -> f32 {
    if total == 0 {
        return 0.0;
    }
    let used = total.saturating_sub(free.min(total));
    ((used as f64) / (total as f64)).clamp(0.0, 1.0) as f32
}

/// Decimal gigabytes, truncated, as `212GB`. Smaller amounts use MB, KB, or B.
pub fn compact_bytes(bytes: u64) -> String {
    const GB: u64 = 1_000_000_000;
    const MB: u64 = 1_000_000;
    const KB: u64 = 1_000;
    if bytes >= GB {
        format!("{}GB", bytes / GB)
    } else if bytes >= MB {
        format!("{}MB", bytes / MB)
    } else if bytes >= KB {
        format!("{}KB", bytes / KB)
    } else {
        format!("{bytes}B")
    }
}

/// A short drive name for the status bar. Windows uses the drive letter.
pub fn drive_label(path: &Path) -> String {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        let bytes: Vec<u16> = text.encode_utf16().take(2).collect();
        if bytes.len() >= 2 && bytes[1] == b':' as u16 {
            return format!("{}:", char::from_u32(bytes[0] as u32).unwrap_or('?'));
        }
    }
    if path == Path::new("/") {
        "/".to_string()
    } else {
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| path.display().to_string())
    }
}

fn nearest_existing(path: &Path) -> Option<PathBuf> {
    let mut p = Some(path);
    while let Some(cur) = p {
        if cur.exists() {
            return Some(cur.to_path_buf());
        }
        p = cur.parent();
    }
    None
}

#[cfg(unix)]
mod imp {
    use std::ffi::CString;
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    pub fn volume(path: &Path) -> io::Result<super::Volume> {
        let c = CString::new(path.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path has a NUL byte"))?;
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        // SAFETY: `c` is a valid NUL-terminated path and `st` is a writable statvfs.
        let rc = unsafe { libc::statvfs(c.as_ptr(), &mut st) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        let unit = widen(st.f_frsize);
        Ok(super::Volume {
            total: widen(st.f_blocks).saturating_mul(unit),
            free: widen(st.f_bavail).saturating_mul(unit),
        })
    }

    fn widen(v: impl Into<u128>) -> u64 {
        u64::try_from(v.into()).unwrap_or(u64::MAX)
    }
}

#[cfg(windows)]
mod imp {
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    pub fn volume(path: &Path) -> io::Result<super::Volume> {
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut free_to_caller: u64 = 0;
        let mut total: u64 = 0;
        // SAFETY: `wide` is NUL-terminated; the out pointers are valid or null.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free_to_caller,
                &mut total,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(super::Volume {
            total,
            free: free_to_caller,
        })
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use std::io;
    use std::path::Path;

    pub fn volume(_path: &Path) -> io::Result<super::Volume> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "free space unknown",
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn used_fraction_stays_in_range_and_212gb_is_truncated() {
        assert_eq!(used_fraction(0, 0), 0.0);
        assert_eq!(used_fraction(0, 5), 0.0);
        assert_eq!(used_fraction(100, 150), 0.0);
        assert!((used_fraction(100, 40) - 0.6).abs() < 0.001);
        assert_eq!(used_fraction(100, 0), 1.0);
        assert_eq!(compact_bytes(212_400_000_000), "212GB");
        assert_eq!(compact_bytes(1_000_000_000), "1GB");
        assert_eq!(compact_bytes(999_000_000), "999MB");
    }
}
