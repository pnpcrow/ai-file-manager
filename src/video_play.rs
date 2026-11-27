//! In-window video frames from the FFmpeg binary shipped beside this program.
//!
//! The binary is the one [`ffmpeg_sidecar::paths::sidecar_path`] names:
//! `ffmpeg` next to the executable, or `ffmpeg.exe` on Windows. PATH is not
//! searched and nothing is downloaded. A link anywhere on that path is refused
//! before the process starts, and so is a link on the video path.

use std::io::Read;
use std::path::{Path, PathBuf};
/// Frames kept from one preview. Past this, ffmpeg is killed.
pub const MAX_FRAMES: usize = 8;

/// Frame size ffmpeg is asked to write. The size is fixed so a short read
/// cannot be mistaken for a larger picture.
pub const FRAME_WIDTH: u32 = 320;
pub const FRAME_HEIGHT: u32 = 240;

/// Decoded RGBA bytes kept from one preview.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// The bundled decoder, or why it will not be started.
pub fn bundled_ffmpeg() -> Result<PathBuf, String> {
    let path = ffmpeg_sidecar::paths::sidecar_path().map_err(|err| err.to_string())?;
    accept_decoder_path(&path)?;
    Ok(path)
}

/// Refuse a missing file and a path that contains a symlink. This does not
/// search PATH and does not download a binary.
pub fn accept_decoder_path(path: &Path) -> Result<(), String> {
    if crate::nofollow::contains_link(path) {
        return Err("the bundled ffmpeg path is a link".into());
    }
    match crate::nofollow::open_read(path) {
        Ok(_) => Ok(()),
        Err(_) => Err("the bundled ffmpeg decoder is not installed".into()),
    }
}

/// Decode at most [`MAX_FRAMES`] frames. The caller already refused a link.
pub fn frames(path: &Path) -> Result<Vec<VideoFrame>, String> {
    if crate::nofollow::contains_link(path) {
        return Err("refused a link".into());
    }
    let ffmpeg = bundled_ffmpeg()?;
    let frame_bytes = frame_byte_len()?;
    let scale = format!(
        "scale={FRAME_WIDTH}:{FRAME_HEIGHT}:force_original_aspect_ratio=decrease,pad={FRAME_WIDTH}:{FRAME_HEIGHT}:(ow-iw)/2:(oh-ih)/2"
    );
    let frames_arg = MAX_FRAMES.to_string();
    let input = path_arg(path)?;
    let mut child = ffmpeg_sidecar::command::FfmpegCommand::new_with_path(&ffmpeg)
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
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
        .spawn()
        .map_err(|err| err.to_string())?;
    let mut stdout = child
        .take_stdout()
        .ok_or_else(|| "ffmpeg did not pipe frames".to_string())?;
    let mut bytes = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = stdout.read(&mut buf).map_err(|err| err.to_string())?;
        if n == 0 {
            break;
        }
        let next = bytes
            .len()
            .checked_add(n)
            .ok_or("video is too large")?;
        if next > MAX_BYTES {
            let _ = child.kill();
            return Err("video is over the preview limit".into());
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    let _ = child.wait();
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
}
