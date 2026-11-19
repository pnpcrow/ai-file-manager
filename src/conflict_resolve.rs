//! Automatic choice between two files that share a name, and a place to keep
//! the one that loses.
//!
//! [`decide`] compares modified times, or creation times when asked. The
//! caller merges folders itself and calls [`decide`] for each file inside.
//! A folder passed to [`decide`] is an error.
//!
//! The loser is never deleted. [`move_into_conflicts`] moves it into
//! `<dest folder>/.conflicts/`. Which loser to move is the caller's choice:
//! a cut whose source loses moves that source; a copy whose source loses
//! does not call this, because the source is still the only copy. A losing
//! file that already sits in the destination is moved in either operation.

use chrono::{DateTime, Local};
use std::cmp::Ordering;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Directory name under the destination folder. An ordinary directory: the
/// Windows hidden attribute is not set.
pub const CONFLICTS_DIR_NAME: &str = ".conflicts";

/// How many stamped names to try before giving up on a free one.
const MAX_STAMP_TRIES: u32 = 100_000;

/// Which of the two paths is newer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoWinner {
    Source,
    Dest,
}

/// What to do with one pair of files.
///
/// `used_modified_fallback` is set when creation time was requested and at
/// least one path had none, so modified time stood in for that path. A tie
/// records it too: the substitute happened even when it did not pick a winner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutoOutcome {
    /// One clock is later by at least a whole second.
    Winner {
        winner: AutoWinner,
        used_modified_fallback: bool,
    },
    /// Same second, and the same size and bytes. Nothing is moved.
    SameSkip { used_modified_fallback: bool },
    /// Same second, but the size or the bytes differ. Both files stay.
    KeepBoth { used_modified_fallback: bool },
}

#[derive(Clone, Copy)]
struct Clock {
    at: SystemTime,
    substituted: bool,
}

#[derive(Clone, Copy)]
enum Side {
    Source,
    Dest,
}

/// `use_created` is false for modified time. It is true for creation time,
/// and a path whose creation time cannot be read uses its modified time.
pub fn decide(source: &Path, dest: &Path, use_created: bool) -> io::Result<AutoOutcome> {
    let source_meta = require_file(source)?;
    let dest_meta = require_file(dest)?;
    let source_clock = clock(&source_meta, use_created, Side::Source)?;
    let dest_clock = clock(&dest_meta, use_created, Side::Dest)?;
    let same_file = source_meta.len() == dest_meta.len();
    judge(source_clock, dest_clock, || {
        Ok(same_file && same_bytes(source, dest)?)
    })
}

/// A free path inside `conflicts_dir` for `original`.
///
/// The name is `stem (YYYY-MM-DD HHmmss).ext` in the local time of `now`.
/// A file with no extension, including a dotfile such as `.gitignore`, is
/// `name (YYYY-MM-DD HHmmss)`. Only the part after the last dot is the
/// extension, so `archive.tar.gz` becomes `archive.tar (YYYY-MM-DD HHmmss).gz`.
/// When that path is already taken, ` (2)`, ` (3)`, … is inserted after the
/// clock and before the extension.
///
/// `now` is an argument so a test can pin the clock. This function does not
/// create the directory or the file.
pub fn conflicts_path_for(original: &Path, conflicts_dir: &Path, now: DateTime<Local>) -> PathBuf {
    let file_name = original.file_name().unwrap_or_else(|| OsStr::new("file"));
    let (stem, ext) = stem_and_extension(file_name);
    let stamp = now.format("%Y-%m-%d %H%M%S").to_string();
    for n in 1..MAX_STAMP_TRIES {
        let path = conflicts_dir.join(stamped_name(stem, &stamp, duplicate_of(n), ext));
        if !path_occupied(&path) {
            return path;
        }
    }
    conflicts_dir.join(stamped_name(stem, &stamp, Some(MAX_STAMP_TRIES), ext))
}

/// Creates `dest_dir/.conflicts` when it is missing and moves `path` into it.
/// Returns the path the file now has.
///
/// Same volume: rename onto a name that is not already there. Another volume:
/// copy, check that the copy's length matches the original, then delete the
/// original. Any failure leaves `path` where it was. A partial copy is
/// removed. The directory is not marked hidden on Windows.
pub fn move_into_conflicts(path: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
    require_file(path).map_err(|err| err.to_string())?;
    let conflicts_dir = dest_dir.join(CONFLICTS_DIR_NAME);
    ensure_conflicts_dir(&conflicts_dir)?;
    let now = Local::now();
    let mut previous = None;
    for _ in 0..64 {
        let dest = conflicts_path_for(path, &conflicts_dir, now);
        if previous.as_ref() == Some(&dest) {
            break;
        }
        match relocate_file(path, &dest) {
            Ok(()) => return Ok(dest),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => previous = Some(dest),
            Err(err) => {
                return Err(format!(
                    "could not move {} into {}: {err}",
                    path.display(),
                    conflicts_dir.display()
                ));
            }
        }
    }
    Err(format!(
        "no free name for {} in {}",
        path.display(),
        conflicts_dir.display()
    ))
}

/// Unix time truncated to a whole second, toward −∞.
///
/// The two clocks are equal when they fall in the same Unix second. Volumes
/// do not agree below that: ext4, APFS and NTFS keep a fraction of a second,
/// and a copy onto FAT or exFAT keeps two-second steps and drops the rest.
/// A gap that is only a fraction of a second must not crown a winner, or the
/// result would be which volume rounded the stamp. A full second still
/// counts, including a one-second gap stored on NTFS or ext4.
///
/// FAT can round to an even second, so two edits one second apart may look
/// two seconds apart, or land on the same even second. The window is not
/// widened to two seconds: on a volume that stores a real second, that gap
/// is a later save.
fn whole_seconds(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_secs()).unwrap_or(i64::MAX),
        Err(earlier) => {
            let before = earlier.duration();
            let secs = i64::try_from(before.as_secs()).unwrap_or(i64::MAX);
            let partial = i64::from(before.subsec_nanos() != 0);
            secs.saturating_add(partial).saturating_neg()
        }
    }
}

fn clock(meta: &fs::Metadata, use_created: bool, side: Side) -> io::Result<Clock> {
    if !use_created {
        return Ok(Clock {
            at: meta.modified()?,
            substituted: false,
        });
    }
    match creation_time(meta, side) {
        Ok(at) => Ok(Clock {
            at,
            substituted: false,
        }),
        // Only an error counts as "no creation time". A stamp at the epoch
        // is that time, not a missing one.
        Err(_) => Ok(Clock {
            at: meta.modified()?,
            substituted: true,
        }),
    }
}

fn creation_time(meta: &fs::Metadata, side: Side) -> io::Result<SystemTime> {
    #[cfg(test)]
    if created_forced_missing(side) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "creation time is not available",
        ));
    }
    #[cfg(not(test))]
    {
        let _ = side;
    }
    meta.created()
}

fn judge(
    source: Clock,
    dest: Clock,
    tied_same: impl FnOnce() -> io::Result<bool>,
) -> io::Result<AutoOutcome> {
    let substituted = source.substituted || dest.substituted;
    match whole_seconds(source.at).cmp(&whole_seconds(dest.at)) {
        Ordering::Greater => Ok(AutoOutcome::Winner {
            winner: AutoWinner::Source,
            used_modified_fallback: substituted,
        }),
        Ordering::Less => Ok(AutoOutcome::Winner {
            winner: AutoWinner::Dest,
            used_modified_fallback: substituted,
        }),
        Ordering::Equal => {
            if tied_same()? {
                Ok(AutoOutcome::SameSkip {
                    used_modified_fallback: substituted,
                })
            } else {
                Ok(AutoOutcome::KeepBoth {
                    used_modified_fallback: substituted,
                })
            }
        }
    }
}

fn require_file(path: &Path) -> io::Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() && !meta.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("a folder is not a file conflict: {}", path.display()),
        ));
    }
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("not a regular file: {}", path.display()),
        ));
    }
    Ok(meta)
}

fn stem_and_extension(file_name: &OsStr) -> (&OsStr, Option<&OsStr>) {
    let path = Path::new(file_name);
    match path.file_stem() {
        Some(stem) => (stem, path.extension()),
        None => (file_name, None),
    }
}

fn duplicate_of(n: u32) -> Option<u32> {
    (n > 1).then_some(n)
}

fn stamped_name(
    stem: &OsStr,
    stamp: &str,
    duplicate: Option<u32>,
    ext: Option<&OsStr>,
) -> OsString {
    let mut name = std::ffi::OsString::from(stem);
    name.push(" (");
    name.push(stamp);
    name.push(")");
    if let Some(n) = duplicate {
        name.push(" (");
        name.push(n.to_string());
        name.push(")");
    }
    if let Some(ext) = ext {
        name.push(".");
        name.push(ext);
    }
    name
}

fn path_occupied(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// `.conflicts` is a normal directory. Dot-name hiding on Unix is just the
/// name; nothing here sets the Windows hidden attribute.
fn ensure_conflicts_dir(dir: &Path) -> Result<(), String> {
    match fs::create_dir(dir) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => match fs::symlink_metadata(dir) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => Ok(()),
            Ok(_) => Err(format!("{} exists and is not a folder", dir.display())),
            Err(err) => Err(format!("could not open {}: {err}", dir.display())),
        },
        Err(err) => Err(format!("could not create {}: {err}", dir.display())),
    }
}

fn relocate_file(src: &Path, dst: &Path) -> io::Result<()> {
    // `same_volume` says no when it cannot tell. Copying then is safe.
    // A rename that still crosses a mount (a folder mounted inside a drive)
    // falls through to the copy path; the failed rename has not moved `src`.
    if crate::script_runs::same_volume(src, dst) {
        match crate::action_plan::rename_new(src, dst) {
            Err(err) if err.kind() == io::ErrorKind::CrossesDevices => copy_verify_delete(src, dst),
            other => other,
        }
    } else {
        copy_verify_delete(src, dst)
    }
}

/// `fs_engine::move_path` renames over an existing file and does not check
/// the copied length, so a conflict move does not use it.
fn copy_verify_delete(src: &Path, dst: &Path) -> io::Result<()> {
    let src_len = fs::symlink_metadata(src)?.len();
    let copied = copy_exclusive(src, dst)?;
    let dst_len = match fs::symlink_metadata(dst) {
        Ok(meta) => meta.len(),
        Err(err) => return rollback_copy(dst, err),
    };
    if !lengths_match(src_len, copied, dst_len) {
        return rollback_copy(
            dst,
            io::Error::other(format!(
                "copied size does not match the original (original {src_len} bytes, wrote {copied}, copy is {dst_len})"
            )),
        );
    }
    match fs::remove_file(src) {
        Ok(()) => Ok(()),
        // Already gone: the checked copy is the file now.
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => rollback_copy(dst, err),
    }
}

fn copy_exclusive(src: &Path, dst: &Path) -> io::Result<u64> {
    let mut input = File::open(src)?;
    // `create_new` fails without replacing a name that appeared after the
    // free-path check. Only a file this call created is removed below.
    let mut output = OpenOptions::new().write(true).create_new(true).open(dst)?;
    let copied = (|| {
        let n = io::copy(&mut input, &mut output)?;
        output.sync_all()?;
        Ok(n)
    })();
    if copied.is_err() {
        drop(output);
        let _ = fs::remove_file(dst);
    }
    copied
}

fn lengths_match(src_len: u64, copied: u64, dst_len: u64) -> bool {
    #[cfg(test)]
    if size_check_forced_bad() {
        return false;
    }
    copied == src_len && dst_len == src_len
}

fn rollback_copy(dst: &Path, err: io::Error) -> io::Result<()> {
    match fs::remove_file(dst) {
        Ok(()) => Err(err),
        Err(cleanup) => Err(io::Error::other(format!(
            "{err}; also could not remove the incomplete copy {}: {cleanup}",
            dst.display()
        ))),
    }
}

fn same_bytes(left: &Path, right: &Path) -> io::Result<bool> {
    let mut a = File::open(left)?;
    let mut b = File::open(right)?;
    let mut buf_a = [0u8; 64 * 1024];
    let mut buf_b = [0u8; 64 * 1024];
    loop {
        let n = read_chunk(&mut a, &mut buf_a)?;
        if n == 0 {
            return Ok(read_chunk(&mut b, &mut buf_b)? == 0);
        }
        match b.read_exact(&mut buf_b[..n]) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(false),
            Err(err) => return Err(err),
        }
        if buf_a[..n] != buf_b[..n] {
            return Ok(false);
        }
    }
}

fn read_chunk(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(filled)
}

#[cfg(test)]
thread_local! {
    /// Bit 0: pretend the source has no creation time. Bit 1: the destination.
    static MISSING_CREATED: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    static FORCE_SIZE_MISMATCH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn created_forced_missing(side: Side) -> bool {
    let mask = match side {
        Side::Source => 1,
        Side::Dest => 2,
    };
    MISSING_CREATED.with(|slot| slot.get()) & mask != 0
}

#[cfg(test)]
fn size_check_forced_bad() -> bool {
    FORCE_SIZE_MISMATCH.with(std::cell::Cell::get)
}

/// Pretend a path has no creation time, so [`decide`] falls back to modified time.
///
/// Bit 0 is the source and bit 1 is the destination. Dropping the guard clears it.
#[cfg(test)]
pub struct HideCreationTime {
    _private: (),
}

#[cfg(test)]
impl HideCreationTime {
    pub fn source() -> Self {
        Self::bits(1)
    }

    pub fn dest() -> Self {
        Self::bits(2)
    }

    pub fn both() -> Self {
        Self::bits(3)
    }

    fn bits(bits: u8) -> Self {
        MISSING_CREATED.with(|slot| slot.set(bits));
        Self { _private: () }
    }
}

#[cfg(test)]
impl Drop for HideCreationTime {
    fn drop(&mut self) {
        MISSING_CREATED.with(|slot| slot.set(0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use std::time::Duration;

    const STAMP_TEXT: &str = "2026-11-19 205700";

    struct MissingCreated;
    impl MissingCreated {
        fn source() -> Self {
            Self::set(1)
        }
        fn both() -> Self {
            Self::set(3)
        }
        fn set(bits: u8) -> Self {
            MISSING_CREATED.with(|slot| slot.set(bits));
            Self
        }
    }
    impl Drop for MissingCreated {
        fn drop(&mut self) {
            MISSING_CREATED.with(|slot| slot.set(0));
        }
    }

    struct ForceSizeMismatch;
    impl ForceSizeMismatch {
        fn on() -> Self {
            FORCE_SIZE_MISMATCH.with(|slot| slot.set(true));
            Self
        }
    }
    impl Drop for ForceSizeMismatch {
        fn drop(&mut self) {
            FORCE_SIZE_MISMATCH.with(|slot| slot.set(false));
        }
    }

    fn fixed_now() -> DateTime<Local> {
        Local.with_ymd_and_hms(2026, 11, 19, 20, 57, 0).unwrap()
    }

    fn set_mtime(path: &Path, time: SystemTime) {
        let file = OpenOptions::new().write(true).open(path).unwrap();
        file.set_times(fs::FileTimes::new().set_modified(time))
            .unwrap();
    }

    fn at_secs(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(secs)
    }

    fn pair(dir: &Path, source_body: &[u8], dest_body: &[u8]) -> (PathBuf, PathBuf) {
        let source = dir.join("source.txt");
        let dest = dir.join("dest.txt");
        fs::write(&source, source_body).unwrap();
        fs::write(&dest, dest_body).unwrap();
        (source, dest)
    }

    #[test]
    fn modified_time_newer_source_wins() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, dest) = pair(tmp.path(), b"source-bytes", b"dest-bytes");
        set_mtime(&source, at_secs(1_800_000_000));
        set_mtime(&dest, at_secs(1_700_000_000));
        assert_eq!(
            decide(&source, &dest, false).unwrap(),
            AutoOutcome::Winner {
                winner: AutoWinner::Source,
                used_modified_fallback: false,
            }
        );
    }

    #[test]
    fn modified_time_newer_destination_wins() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, dest) = pair(tmp.path(), b"source-bytes", b"dest-bytes");
        set_mtime(&source, at_secs(1_700_000_000));
        set_mtime(&dest, at_secs(1_800_000_000));
        assert_eq!(
            decide(&source, &dest, false).unwrap(),
            AutoOutcome::Winner {
                winner: AutoWinner::Dest,
                used_modified_fallback: false,
            }
        );
    }

    #[test]
    fn creation_time_newer_file_wins_even_when_it_was_modified_earlier() {
        let tmp = tempfile::tempdir().unwrap();
        let older = tmp.path().join("older.txt");
        let newer = tmp.path().join("newer.txt");
        fs::write(&older, b"born-first").unwrap();
        let born = fs::metadata(&older)
            .unwrap()
            .created()
            .expect("this volume keeps a creation time");
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            fs::write(&newer, b"born-later").unwrap();
            let later = fs::metadata(&newer).unwrap().created().unwrap();
            if whole_seconds(later) > whole_seconds(born) {
                break;
            }
            fs::remove_file(&newer).unwrap();
            assert!(
                std::time::Instant::now() < deadline,
                "creation times stayed in the same second"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        // Modified time says the opposite of the birth order.
        set_mtime(&older, at_secs(1_900_000_000));
        set_mtime(&newer, at_secs(1_600_000_000));
        assert_eq!(
            decide(&older, &newer, false).unwrap(),
            AutoOutcome::Winner {
                winner: AutoWinner::Source,
                used_modified_fallback: false,
            }
        );
        assert_eq!(
            decide(&older, &newer, true).unwrap(),
            AutoOutcome::Winner {
                winner: AutoWinner::Dest,
                used_modified_fallback: false,
            }
        );
    }

    #[test]
    fn missing_creation_time_falls_back_to_modified_for_that_file_only() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, dest) = pair(tmp.path(), b"src", b"dst");
        // Source creation time is missing, so its modified time (two years
        // ahead) is compared with the destination's real creation time
        // (about now). The destination's modified time is later still.
        // Falling back on both sides would let the destination win.
        let ahead = SystemTime::now() + Duration::from_secs(60 * 60 * 24 * 366 * 2);
        let further = SystemTime::now() + Duration::from_secs(60 * 60 * 24 * 366 * 4);
        set_mtime(&source, ahead);
        set_mtime(&dest, further);
        let _missing = MissingCreated::source();
        assert_eq!(
            decide(&source, &dest, true).unwrap(),
            AutoOutcome::Winner {
                winner: AutoWinner::Source,
                used_modified_fallback: true,
            }
        );
        drop(_missing);
        // Modified time was requested, so a missing creation time is not a
        // substitute and the later modified time wins.
        let _missing = MissingCreated::source();
        assert_eq!(
            decide(&source, &dest, false).unwrap(),
            AutoOutcome::Winner {
                winner: AutoWinner::Dest,
                used_modified_fallback: false,
            }
        );
        drop(_missing);

        set_mtime(&source, at_secs(1_700_000_000));
        set_mtime(&dest, at_secs(1_800_000_000));
        let _both = MissingCreated::both();
        assert_eq!(
            decide(&source, &dest, true).unwrap(),
            AutoOutcome::Winner {
                winner: AutoWinner::Dest,
                used_modified_fallback: true,
            }
        );
    }

    #[test]
    fn same_second_and_same_bytes_skip() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, dest) = pair(tmp.path(), b"same", b"same");
        let when = at_secs(1_700_000_100);
        set_mtime(&source, when);
        set_mtime(&dest, when);
        assert_eq!(
            decide(&source, &dest, false).unwrap(),
            AutoOutcome::SameSkip {
                used_modified_fallback: false,
            }
        );
        let (empty_a, empty_b) = pair(tmp.path(), b"", b"");
        // `pair` writes source.txt and dest.txt again.
        set_mtime(&empty_a, when);
        set_mtime(&empty_b, when);
        assert_eq!(
            decide(&empty_a, &empty_b, false).unwrap(),
            AutoOutcome::SameSkip {
                used_modified_fallback: false,
            }
        );
    }

    #[test]
    fn same_second_and_different_bytes_keeps_both() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, dest) = pair(tmp.path(), b"aaa", b"bbb");
        let when = at_secs(1_700_000_100);
        set_mtime(&source, when);
        set_mtime(&dest, when);
        assert_eq!(
            decide(&source, &dest, false).unwrap(),
            AutoOutcome::KeepBoth {
                used_modified_fallback: false,
            }
        );
    }

    #[test]
    fn same_second_and_different_size_keeps_both() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, dest) = pair(tmp.path(), b"short", b"a longer body");
        let when = at_secs(1_700_000_100);
        set_mtime(&source, when);
        set_mtime(&dest, when);
        assert_eq!(
            decide(&source, &dest, false).unwrap(),
            AutoOutcome::KeepBoth {
                used_modified_fallback: false,
            }
        );
    }

    #[test]
    fn fractions_inside_one_second_do_not_pick_a_winner() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, dest) = pair(tmp.path(), b"same", b"same");
        let base = at_secs(1_700_000_000);
        set_mtime(&source, base + Duration::from_millis(100));
        set_mtime(&dest, base + Duration::from_millis(800));
        let source_mtime = fs::metadata(&source).unwrap().modified().unwrap();
        let dest_mtime = fs::metadata(&dest).unwrap().modified().unwrap();
        assert_eq!(
            whole_seconds(source_mtime),
            whole_seconds(dest_mtime),
            "the volume split one second into two: {source_mtime:?} vs {dest_mtime:?}"
        );
        assert_ne!(
            source_mtime, dest_mtime,
            "the volume dropped the fraction, so this does not show a sub-second tie"
        );
        assert_eq!(
            decide(&source, &dest, false).unwrap(),
            AutoOutcome::SameSkip {
                used_modified_fallback: false,
            }
        );
    }

    #[test]
    fn a_folder_is_not_a_file_conflict() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join("folder");
        fs::create_dir(&folder).unwrap();
        let file = tmp.path().join("file.txt");
        fs::write(&file, b"x").unwrap();
        for (left, right) in [(&folder, &file), (&file, &folder), (&folder, &folder)] {
            let err = decide(left, right, false).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{err}");
            assert!(err.to_string().contains("folder"), "{err}");
        }
        let err = move_into_conflicts(&folder, tmp.path()).unwrap_err();
        assert!(err.contains("folder"), "{err}");
        assert!(folder.is_dir());
    }

    #[test]
    fn stamped_names_keep_the_extension_the_dotfile_and_extra_dots() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("conflicts");
        let now = fixed_now();
        let name_of = |file: &str| {
            conflicts_path_for(Path::new(file), &dir, now)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        };
        assert_eq!(name_of("a.txt"), format!("a ({STAMP_TEXT}).txt"));
        assert_eq!(name_of("README"), format!("README ({STAMP_TEXT})"));
        assert_eq!(name_of(".gitignore"), format!(".gitignore ({STAMP_TEXT})"));
        assert_eq!(name_of(".a.txt"), format!(".a ({STAMP_TEXT}).txt"));
        assert_eq!(
            name_of("archive.tar.gz"),
            format!("archive.tar ({STAMP_TEXT}).gz")
        );
        assert_eq!(name_of("a.b.c"), format!("a.b ({STAMP_TEXT}).c"));
        assert!(!dir.exists(), "naming a path must not create it");
    }

    #[test]
    fn an_existing_stamp_gains_a_numeric_suffix() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("conflicts");
        fs::create_dir(&dir).unwrap();
        let now = fixed_now();
        let base = dir.join(format!("a ({STAMP_TEXT}).txt"));
        fs::create_dir(&base).unwrap();
        let second = dir.join(format!("a ({STAMP_TEXT}) (2).txt"));
        fs::write(&second, b"taken").unwrap();
        assert_eq!(
            conflicts_path_for(Path::new("a.txt"), &dir, now),
            dir.join(format!("a ({STAMP_TEXT}) (3).txt"))
        );

        let dot = dir.join(format!(".gitignore ({STAMP_TEXT})"));
        fs::write(&dot, b"taken").unwrap();
        assert_eq!(
            conflicts_path_for(Path::new(".gitignore"), &dir, now),
            dir.join(format!(".gitignore ({STAMP_TEXT}) (2)"))
        );
        let tar = dir.join(format!("archive.tar ({STAMP_TEXT}).gz"));
        fs::write(&tar, b"taken").unwrap();
        assert_eq!(
            conflicts_path_for(Path::new("archive.tar.gz"), &dir, now),
            dir.join(format!("archive.tar ({STAMP_TEXT}) (2).gz"))
        );
    }

    #[test]
    fn move_creates_conflicts_and_leaves_the_source_path_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("dest");
        fs::create_dir(&dest).unwrap();
        let source = tmp.path().join("note.txt");
        fs::write(&source, b"body").unwrap();
        assert!(!dest.join(CONFLICTS_DIR_NAME).exists());
        let moved = move_into_conflicts(&source, &dest).unwrap();
        assert!(
            fs::symlink_metadata(&source).is_err(),
            "the source path still has an entry"
        );
        assert_eq!(fs::read(&moved).unwrap(), b"body");
        assert_eq!(moved.parent().unwrap(), dest.join(CONFLICTS_DIR_NAME));
        assert!(dest.join(CONFLICTS_DIR_NAME).is_dir());
        let file_name = moved.file_name().unwrap().to_string_lossy();
        let pattern = regex::Regex::new(r"^note \(\d{4}-\d{2}-\d{2} \d{6}\)\.txt$").unwrap();
        assert!(pattern.is_match(&file_name), "{file_name}");

        let again = tmp.path().join("other").join("note.txt");
        fs::create_dir(again.parent().unwrap()).unwrap();
        fs::write(&again, b"second").unwrap();
        let moved_again = move_into_conflicts(&again, &dest).unwrap();
        assert!(fs::symlink_metadata(&again).is_err());
        assert_eq!(fs::read(&moved_again).unwrap(), b"second");
        assert_ne!(moved, moved_again);
    }

    #[test]
    fn a_refused_move_leaves_the_source_in_place() {
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("dest");
        fs::create_dir(&dest).unwrap();
        // A file where the folder should be: creating it fails, and the
        // source is not renamed or copied.
        fs::write(dest.join(CONFLICTS_DIR_NAME), b"not a folder").unwrap();
        let source = tmp.path().join("a.txt");
        fs::write(&source, b"stay").unwrap();
        let err = move_into_conflicts(&source, &dest).unwrap_err();
        assert!(err.contains("not a folder"), "{err}");
        assert_eq!(fs::read(&source).unwrap(), b"stay");
        assert_eq!(
            fs::read(dest.join(CONFLICTS_DIR_NAME)).unwrap(),
            b"not a folder"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_readonly_conflicts_folder_leaves_the_source() {
        use std::os::unix::fs::PermissionsExt;
        struct Restore<'a>(&'a Path);
        impl Drop for Restore<'_> {
            fn drop(&mut self) {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(self.0, fs::Permissions::from_mode(0o755));
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        let dest = tmp.path().join("dest");
        let conflicts = dest.join(CONFLICTS_DIR_NAME);
        fs::create_dir_all(&conflicts).unwrap();
        let _restore = Restore(&conflicts);
        fs::set_permissions(&conflicts, fs::Permissions::from_mode(0o555)).unwrap();
        let source = tmp.path().join("a.txt");
        fs::write(&source, b"stay").unwrap();
        let err = move_into_conflicts(&source, &dest);
        assert!(
            err.is_err(),
            "a folder that cannot be written still accepted the file"
        );
        assert_eq!(fs::read(&source).unwrap(), b"stay");
        assert!(fs::read_dir(&conflicts).unwrap().next().is_none());
    }

    #[cfg(unix)]
    #[test]
    fn move_across_volumes_checks_the_size_and_removes_the_source() {
        let Some(other) = crate::script_runs::other_volume_dir() else {
            eprintln!("no second volume; skipped");
            return;
        };
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("a.txt");
        fs::write(&source, b"cross-volume").unwrap();
        assert!(
            !crate::script_runs::same_volume(&source, other.path()),
            "the fixture is not a second volume"
        );
        let moved = move_into_conflicts(&source, other.path()).unwrap();
        assert!(fs::symlink_metadata(&source).is_err());
        assert_eq!(fs::read(&moved).unwrap(), b"cross-volume");
        assert_eq!(
            moved.parent().unwrap(),
            other.path().join(CONFLICTS_DIR_NAME)
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_size_check_across_volumes_leaves_the_source() {
        let Some(other) = crate::script_runs::other_volume_dir() else {
            eprintln!("no second volume; skipped");
            return;
        };
        let _bad = ForceSizeMismatch::on();
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("a.txt");
        fs::write(&source, b"abcdef").unwrap();
        let err = move_into_conflicts(&source, other.path()).unwrap_err();
        assert!(err.contains("size"), "{err}");
        assert_eq!(fs::read(&source).unwrap(), b"abcdef");
        let conflicts = other.path().join(CONFLICTS_DIR_NAME);
        if conflicts.is_dir() {
            assert!(
                fs::read_dir(&conflicts).unwrap().next().is_none(),
                "the failed copy was left in .conflicts"
            );
        }
    }

    #[test]
    fn whole_seconds_floor_across_the_epoch() {
        let inside = UNIX_EPOCH + Duration::new(5, 900_000_000);
        assert_eq!(whole_seconds(inside), 5);
        assert_eq!(whole_seconds(UNIX_EPOCH + Duration::from_secs(6)), 6);
        let just_before = UNIX_EPOCH - Duration::new(1, 1);
        assert_eq!(whole_seconds(just_before), -2);
        assert_eq!(whole_seconds(UNIX_EPOCH - Duration::from_secs(1)), -1);
        assert_eq!(whole_seconds(UNIX_EPOCH), 0);
    }
}
