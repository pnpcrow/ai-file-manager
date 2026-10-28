//! Unpacks a verified runtime archive into `runtime/<name>/`.
//!
//! The archive is unpacked into a fresh `runtime/.staging-<random>/` folder. Entry
//! names that are absolute or contain `..` (zip-slip) stop the whole unpack, as do
//! hard links, devices and symbolic links that point anywhere but a file name in the
//! same folder. The total size is capped at the size the manifest records. Only after
//! `llama-server --version` reports the pinned build is the folder renamed into place.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use super::manifest::{ArchiveKind, RuntimeSpec};

/// Slack over the measured unpacked size before an archive counts as too big.
const SIZE_SLACK: u64 = 1024 * 1024;
const VERSION_TIMEOUT: Duration = Duration::from_secs(30);
const RENAME_TRIES: u32 = 4;

/// Runs the unpacked server's version check. Production uses [`run_version_check`];
/// tests pass their own.
pub type VersionCheck<'a> = &'a dyn Fn(&Path, &RuntimeSpec) -> Result<String, String>;

/// Unpacks `archive` (already verified) and moves it to `runtime/<spec.dir_name()>`.
/// Returns that folder. On any error `runtime/` is left as it was (a copy in the way is
/// put back); only an emptied `.staging-*` or `.old-*` folder may remain, which the
/// next cleanup removes.
pub fn install_runtime(
    archive: &Path,
    spec: &RuntimeSpec,
    runtime_root: &Path,
    check: VersionCheck<'_>,
) -> Result<PathBuf, String> {
    fs::create_dir_all(runtime_root)
        .map_err(|e| format!("Cannot create {}: {}", runtime_root.display(), e))?;
    let staging = tempfile::Builder::new()
        .prefix(".staging-")
        .tempdir_in(runtime_root)
        .map_err(|e| format!("Cannot create a staging folder: {}", e))?;
    let limit = spec.unpacked_size + SIZE_SLACK;
    match spec.archive_kind {
        ArchiveKind::Zip => unpack_zip(archive, staging.path(), limit)?,
        ArchiveKind::TarGz => unpack_tar_gz(archive, staging.path(), limit)?,
    }
    let exe = staging.path().join(rel_path(&spec.exe_rel_path)?);
    match fs::symlink_metadata(&exe) {
        Ok(m) if m.is_file() => {}
        _ => return Err(format!("The archive has no {} file", spec.exe_rel_path)),
    }
    check(&exe, spec)?;

    let target = runtime_root.join(spec.dir_name());
    let staged = staging.keep();
    // A damaged copy in the way is moved aside (a folder cannot be renamed onto an
    // existing one on every system), the new one moved in, and only then is the old
    // one deleted. If the move in fails, the old copy is put back.
    let aside = if fs::symlink_metadata(&target).is_ok() {
        let aside = runtime_root.join(format!(
            ".old-{}",
            staged
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|n| n.strip_prefix(".staging-"))
                .unwrap_or("runtime")
        ));
        if let Err(e) = rename_with_retry(&target, &aside) {
            let _ = fs::remove_dir_all(&staged);
            return Err(format!("Cannot move the old runtime aside: {}", e));
        }
        Some(aside)
    } else {
        None
    };
    if let Err(e) = rename_with_retry(&staged, &target) {
        let _ = fs::remove_dir_all(&staged);
        if let Some(aside) = &aside {
            let _ = rename_with_retry(aside, &target);
        }
        return Err(format!("Cannot move the runtime into place: {}", e));
    }
    if let Some(aside) = aside {
        let _ = fs::remove_dir_all(aside);
    }
    Ok(target)
}

/// `fs::rename`, tried again a few times over about a second: on Windows a virus
/// scanner or indexer briefly holding a fresh file makes a folder rename fail.
fn rename_with_retry(from: &Path, to: &Path) -> io::Result<()> {
    let mut last = None;
    for i in 0..RENAME_TRIES {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if cfg!(windows) && e.kind() == io::ErrorKind::PermissionDenied => {
                last = Some(e);
                if i + 1 < RENAME_TRIES {
                    std::thread::sleep(Duration::from_millis(100 * (i as u64 + 1)));
                }
            }
            Err(e) => return Err(e),
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("rename failed")))
}

/// A relative path made only of normal components.
fn rel_path(name: &str) -> Result<PathBuf, String> {
    let p = Path::new(name);
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::Normal(s) => out.push(s),
            Component::CurDir => {}
            _ => return Err(format!("Unsafe path in archive: {}", name)),
        }
    }
    if out.as_os_str().is_empty() {
        return Err(format!("Empty path in archive: {:?}", name));
    }
    Ok(out)
}

fn copy_limited<R: Read>(
    src: &mut R,
    dst: &Path,
    used: &mut u64,
    limit: u64,
) -> Result<(), String> {
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dst)
        .map_err(|e| format!("Cannot create {}: {}", dst.display(), e))?;
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = match src.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("Cannot read the archive: {}", e)),
        };
        *used += n as u64;
        if *used > limit {
            return Err(format!(
                "The archive unpacks to more than the expected {} bytes",
                limit
            ));
        }
        out.write_all(&buf[..n])
            .map_err(|e| format!("Cannot write {}: {}", dst.display(), e))?;
    }
    out.sync_all()
        .map_err(|e| format!("Cannot write {}: {}", dst.display(), e))
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    // Keep only rwx bits; never setuid, setgid or sticky.
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o755));
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) {}

fn create_parent(dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Cannot create {}: {}", parent.display(), e))?;
    }
    Ok(())
}

fn unpack_zip(archive: &Path, dest: &Path, limit: u64) -> Result<(), String> {
    let file = File::open(archive).map_err(|e| format!("Cannot open the archive: {}", e))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("Bad zip archive: {}", e))?;
    let mut used = 0u64;
    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| format!("Bad zip entry: {}", e))?;
        let Some(rel) = entry.enclosed_name() else {
            return Err(format!("Unsafe path in archive: {}", entry.name()));
        };
        let rel = rel_path(&rel.to_string_lossy())?;
        let dst = dest.join(&rel);
        if entry.is_dir() {
            fs::create_dir_all(&dst)
                .map_err(|e| format!("Cannot create {}: {}", dst.display(), e))?;
            continue;
        }
        if entry.is_symlink() {
            return Err(format!("Symbolic link in zip archive: {}", entry.name()));
        }
        create_parent(&dst)?;
        copy_limited(&mut entry, &dst, &mut used, limit)?;
        if let Some(mode) = entry.unix_mode() {
            set_mode(&dst, mode);
        }
    }
    Ok(())
}

fn unpack_tar_gz(archive: &Path, dest: &Path, limit: u64) -> Result<(), String> {
    let file = File::open(archive).map_err(|e| format!("Cannot open the archive: {}", e))?;
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let mut used = 0u64;
    let mut links: Vec<(PathBuf, String)> = Vec::new();
    let entries = tar
        .entries()
        .map_err(|e| format!("Bad tar archive: {}", e))?;
    for entry in entries {
        let mut entry = entry.map_err(|e| format!("Bad tar entry: {}", e))?;
        let name = entry
            .path()
            .map_err(|e| format!("Bad tar entry name: {}", e))?
            .to_string_lossy()
            .into_owned();
        let rel = rel_path(&name)?;
        let dst = dest.join(&rel);
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            fs::create_dir_all(&dst)
                .map_err(|e| format!("Cannot create {}: {}", dst.display(), e))?;
        } else if kind.is_file() {
            create_parent(&dst)?;
            copy_limited(&mut entry, &dst, &mut used, limit)?;
            if let Ok(mode) = entry.header().mode() {
                set_mode(&dst, mode);
            }
        } else if kind.is_symlink() {
            let target = entry
                .link_name()
                .map_err(|e| format!("Bad link in archive: {}", e))?
                .map(|t| t.to_string_lossy().into_owned())
                .unwrap_or_default();
            // Only `libfoo.so -> libfoo.so.0` style links: a plain name in the same folder.
            if !is_plain_file_name(&target) {
                return Err(format!("Unsafe link in archive: {} -> {}", name, target));
            }
            links.push((dst, target));
        } else {
            return Err(format!("Unsupported entry in archive: {}", name));
        }
    }
    // Links last, so they never become a path that a later entry writes through.
    for (dst, target) in links {
        create_parent(&dst)?;
        let dir = dst.parent().expect("has a parent");
        make_link(dir, &target, &dst)?;
    }
    Ok(())
}

fn is_plain_file_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains(':')
}

#[cfg(unix)]
fn make_link(_dir: &Path, target: &str, dst: &Path) -> Result<(), String> {
    std::os::unix::fs::symlink(target, dst)
        .map_err(|e| format!("Cannot create link {}: {}", dst.display(), e))
}

#[cfg(not(unix))]
fn make_link(dir: &Path, target: &str, dst: &Path) -> Result<(), String> {
    fs::copy(dir.join(target), dst)
        .map(|_| ())
        .map_err(|e| format!("Cannot copy {}: {}", dst.display(), e))
}

/// Runs `<exe> --version` and checks that it exits normally and names the pinned build
/// (`build 11945` for tag `b11945`). Gives up after 30 seconds.
pub fn run_version_check(exe: &Path, spec: &RuntimeSpec) -> Result<String, String> {
    let mut cmd = Command::new(exe);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = exe.parent() {
        cmd.current_dir(dir);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Cannot run {}: {}", exe.display(), e))?;
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if started.elapsed() < VERSION_TIMEOUT => {
                std::thread::sleep(Duration::from_millis(50))
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err("llama-server --version did not finish in 30 seconds".to_string());
            }
            Err(e) => return Err(format!("Cannot wait for llama-server: {}", e)),
        }
    };
    let mut text = String::new();
    if let Some(mut o) = child.stdout.take() {
        let _ = o.read_to_string(&mut text);
    }
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut text);
    }
    if !status.success() {
        return Err(format!("llama-server --version failed ({})", status));
    }
    check_version_text(&text, &spec.tag)
}

/// The `version:` line, if it names build `<tag without b>`.
pub fn check_version_text(text: &str, tag: &str) -> Result<String, String> {
    let build = tag.trim_start_matches('b');
    let want = format!("build {},", build);
    let want_end = format!("build {})", build);
    match text
        .lines()
        .find(|l| l.trim_start().starts_with("version:"))
    {
        Some(line) if line.contains(&want) || line.contains(&want_end) => {
            Ok(line.trim().to_string())
        }
        Some(line) => Err(format!(
            "llama-server reports another build: {}",
            line.trim()
        )),
        None => Err("llama-server --version printed no version".to_string()),
    }
}
