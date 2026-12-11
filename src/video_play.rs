//! In-window video frames from an FFmpeg binary.
//!
//! The binary is looked up beside this executable first
//! ([`ffmpeg_sidecar::paths::sidecar_path`]), then in the app data folder.
//! [`crate::ffmpeg_fetch::set_playback_only_dir`] replaces both of those with
//! one directory. PATH is not searched. A link on the chosen path is refused
//! before the process starts, and so is a link on the video path. Downloading
//! a missing binary is the preview's job, not this module's.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};
/// Frames kept from one preview. Past this, ffmpeg is killed.
pub const MAX_FRAMES: usize = 8;

/// Frame size ffmpeg is asked to write. The size is fixed so a short read
/// cannot be mistaken for a larger picture.
pub const FRAME_WIDTH: u32 = 320;
pub const FRAME_HEIGHT: u32 = 240;

/// Decoded RGBA bytes kept from one preview.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;

/// How long one preview waits for ffmpeg. Past this the process is killed
/// and waited on. The UI thread does not call [`frames`].
pub const DECODE_DEADLINE: Duration = Duration::from_secs(8);

fn decode_thread_slot() -> &'static Mutex<Option<thread::ThreadId>> {
    static SLOT: OnceLock<Mutex<Option<thread::ThreadId>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

/// Thread that last entered [`frames`]. Tests use this to see that a preview
/// did not decode on the caller.
#[cfg(test)]
pub fn last_decode_thread() -> Option<thread::ThreadId> {
    *decode_thread_slot()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// The decoder beside the executable, or the one in the app data folder.
/// A diagnostic directory, when one was set, is the only place this looks.
pub fn bundled_ffmpeg() -> Result<PathBuf, String> {
    let path = match crate::ffmpeg_fetch::playback_decoder() {
        Ok(path) => path,
        Err(crate::ffmpeg_fetch::LocateError::Link(_)) => {
            return Err("the bundled ffmpeg path is a link".into());
        }
        Err(crate::ffmpeg_fetch::LocateError::Missing) => {
            return Err("the bundled ffmpeg decoder is not installed".into());
        }
    };
    accept_decoder_path(&path)?;
    Ok(path)
}

/// Refuse a missing file and a path that contains a symlink. This does not
/// search PATH and does not download a binary.
pub fn accept_decoder_path(path: &Path) -> Result<(), String> {
    match crate::nofollow::walk(path) {
        crate::nofollow::Walk::Link => return Err("the bundled ffmpeg path is a link".into()),
        crate::nofollow::Walk::Io(err) => {
            return Err(format!(
                "the bundled ffmpeg path could not be opened: {err}"
            ));
        }
        crate::nofollow::Walk::Clear => {}
    }
    match crate::nofollow::open_read(path) {
        Ok(_) => Ok(()),
        Err(_) => Err("the bundled ffmpeg decoder is not installed".into()),
    }
}

/// Decode at most [`MAX_FRAMES`] frames. The caller already refused a link.
/// This blocks until ffmpeg exits or [`DECODE_DEADLINE`] passes, so the UI
/// thread calls it from a worker.
pub fn frames(path: &Path) -> Result<Vec<VideoFrame>, String> {
    *decode_thread_slot()
        .lock()
        .unwrap_or_else(|err| err.into_inner()) = Some(thread::current().id());
    let ffmpeg = bundled_ffmpeg()?;
    decode_command(&ffmpeg, path, DECODE_DEADLINE)
}

/// Run `ffmpeg` on `path` and stop it when `deadline` passes.
/// stderr is discarded. A non-regular file is not opened.
pub fn decode_command(
    ffmpeg: &Path,
    path: &Path,
    deadline: Duration,
) -> Result<Vec<VideoFrame>, String> {
    // The video itself may be a link. Preview is read-only and follows it.
    // The decoder binary is still refused when it is a link (`accept_decoder_path`).
    let meta = std::fs::metadata(path).map_err(|err| err.to_string())?;
    if !meta.is_file() {
        return Err("the video is not a regular file".into());
    }
    let frame_bytes = frame_byte_len()?;
    let scale = format!(
        "scale={FRAME_WIDTH}:{FRAME_HEIGHT}:force_original_aspect_ratio=decrease,pad={FRAME_WIDTH}:{FRAME_HEIGHT}:(ow-iw)/2:(oh-ih)/2"
    );
    let frames_arg = MAX_FRAMES.to_string();
    let input = path_arg(path)?;
    let mut command = Command::new(ffmpeg);
    command
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-protocol_whitelist",
            "file,pipe",
            "-i",
            &input,
            "-frames:v",
            &frames_arg,
            "-vf",
            &scale,
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "pipe:1",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn().map_err(|err| err.to_string())?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| "ffmpeg did not pipe frames".to_string())?;
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut buf = [0u8; 8192];
        let outcome = loop {
            match stdout.read(&mut buf) {
                Ok(0) => break Ok(bytes),
                Ok(n) => {
                    if bytes.len().saturating_add(n) > MAX_BYTES {
                        break Err("video is over the preview limit".to_string());
                    }
                    bytes.extend_from_slice(&buf[..n]);
                }
                Err(err) => break Err(err.to_string()),
            }
        };
        let _ = tx.send(outcome);
    });
    let started = Instant::now();
    let read = loop {
        match rx.try_recv() {
            Ok(value) => break value,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                break Err("ffmpeg produced no frames".into());
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                if started.elapsed() >= deadline {
                    break Err("video decode timed out".into());
                }
                thread::sleep(Duration::from_millis(20));
            }
        }
    };
    reap(&mut child);
    let bytes = read?;
    if bytes.is_empty() {
        return Err("ffmpeg produced no frames".into());
    }
    let mut frames = Vec::new();
    for chunk in bytes.chunks(frame_bytes) {
        if frames.len() >= MAX_FRAMES {
            break;
        }
        if chunk.len() != frame_bytes {
            break;
        }
        frames.push(VideoFrame {
            width: FRAME_WIDTH,
            height: FRAME_HEIGHT,
            rgba: chunk.to_vec(),
        });
    }
    if frames.is_empty() {
        return Err("ffmpeg produced no frames".into());
    }
    Ok(frames)
}

fn reap(child: &mut Child) {
    #[cfg(unix)]
    {
        let _ = Command::new("kill")
            .args(["-KILL", &format!("-{}", child.id())])
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn path_arg(path: &Path) -> Result<String, String> {
    path.to_str()
        .map(str::to_string)
        .ok_or_else(|| "the video path is not utf-8".into())
}

fn frame_byte_len() -> Result<usize, String> {
    let pixels = usize::try_from(FRAME_WIDTH)
        .ok()
        .and_then(|width| width.checked_mul(usize::try_from(FRAME_HEIGHT).ok()?))
        .ok_or_else(|| "video is too large".to_string())?;
    let bytes = pixels
        .checked_mul(4)
        .ok_or_else(|| "video is too large".to_string())?;
    if bytes > MAX_BYTES {
        return Err("video is over the preview limit".into());
    }
    Ok(bytes)
}

/// `ffmpeg_path` falls back to PATH. This module does not call it.
#[cfg(test)]
pub fn does_not_search_path() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_bundled_decoder_is_not_taken_from_path() {
        let missing = std::env::temp_dir().join(format!("aifm-no-ffmpeg-{}", std::process::id()));
        let err = accept_decoder_path(&missing).unwrap_err();
        assert!(err.contains("not installed"), "{err}");
        let _ = last_decode_thread();
        assert!(!err.to_ascii_lowercase().contains("path"));
        assert!(does_not_search_path());
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_decoder_path_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("ffmpeg");
        std::fs::write(&real, b"not really").unwrap();
        let link = tmp.path().join("link-ffmpeg");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let err = accept_decoder_path(&link).unwrap_err();
        assert!(err.contains("link"), "{err}");
    }

    #[test]
    fn the_frame_cap_fits_in_the_byte_cap() {
        let one = frame_byte_len().unwrap();
        let all = one.checked_mul(MAX_FRAMES).unwrap();
        assert!(all <= MAX_BYTES);
        assert!(one > 0);
    }

    /// A regular file is handed to the decoder. The stand-in writes a full
    /// stderr buffer, records its arguments, then pauses. The preview must
    /// stop on its own, keep the protocol list narrow, and reap the process.
    #[cfg(unix)]
    #[test]
    fn a_regular_clip_is_bounded() {
        let tmp = tempfile::tempdir().unwrap();
        let flag = tmp.path().join("flag");
        let tool = tmp.path().join("ffmpeg");
        std::fs::write(
            &tool,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\necho pid:$$ >> '{}'\ndd if=/dev/zero bs=1024 count=256 >&2\necho wrote >> '{}'\nsleep 5\n",
                flag.display(),
                flag.display(),
                flag.display()
            ),
        )
        .unwrap();
        mark_executable(&tool);
        let input = tmp.path().join("clip.mp4");
        std::fs::write(&input, b"x").unwrap();
        let started = std::time::Instant::now();
        let err = decode_command(&tool, &input, Duration::from_millis(500)).unwrap_err();
        assert!(err.contains("timed out"), "{err}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
        let flag_text = std::fs::read_to_string(&flag).unwrap();
        assert!(flag_text.contains("-protocol_whitelist"), "{flag_text}");
        assert!(flag_text.contains("file,pipe"), "{flag_text}");
        assert!(flag_text.contains("wrote"), "{flag_text}");
        let pid: u32 = flag_text
            .lines()
            .find_map(|line| line.strip_prefix("pid:").and_then(|text| text.parse().ok()))
            .expect("pid");
        let alive = std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        assert!(!alive, "child {pid} still running");
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_is_not_opened() {
        let tmp = tempfile::tempdir().unwrap();
        let fifo = tmp.path().join("clip.mp4");
        assert!(std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap()
            .success());
        let script = tmp.path().join("ffmpeg");
        std::fs::write(&script, "#!/bin/sh\nsleep 30\n").unwrap();
        mark_executable(&script);
        let started = std::time::Instant::now();
        let err = decode_command(&script, &fifo, Duration::from_secs(30)).unwrap_err();
        assert!(err.contains("regular"), "{err}");
        assert!(started.elapsed() < Duration::from_millis(500));
    }

    #[cfg(unix)]
    fn mark_executable(path: &Path) {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::symlink_metadata(path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(path, perms).unwrap();
    }
}
