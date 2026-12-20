//! Animated WebP frames. A still WebP stays with the `image` crate.
//! Frame count, edge length, and byte size stop before the buffer is allocated.

use std::io::Cursor;

use crate::picture_frames::{rgba_bytes, Frame, MAX_EDGE};

/// Frames kept from one animation.
pub const MAX_FRAMES: usize = 64;

pub fn decode(bytes: &[u8]) -> Result<Vec<Frame>, String> {
    let mut decoder =
        image_webp::WebPDecoder::new(Cursor::new(bytes)).map_err(|err| err.to_string())?;
    if !decoder.is_animated() {
        return Err("not an animated webp".into());
    }
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || width > MAX_EDGE || height > MAX_EDGE {
        return Err("webp is too large".into());
    }
    let need = decoder
        .output_buffer_size()
        .ok_or_else(|| "webp is too large".to_string())?;
    let rgba_len = rgba_bytes(width, height).ok_or_else(|| "webp is too large".to_string())?;
    if need > rgba_len.saturating_mul(2) {
        return Err("webp is too large".into());
    }
    let count = usize::try_from(decoder.num_frames()).unwrap_or(usize::MAX);
    if count == 0 {
        return Err("webp has no frames".into());
    }
    let count = count.min(MAX_FRAMES);
    let mut frames = Vec::with_capacity(count);
    for _ in 0..count {
        let mut buf = vec![0u8; need];
        let delay = decoder
            .read_frame(&mut buf)
            .map_err(|err| err.to_string())?;
        let rgba = if decoder.has_alpha() {
            if buf.len() != rgba_len {
                return Err("webp frame size changed".into());
            }
            buf
        } else {
            rgb_to_rgba(&buf, rgba_len)?
        };
        frames.push(Frame {
            width,
            height,
            rgba,
            delay_ms: delay.max(100),
        });
    }
    Ok(frames)
}

fn rgb_to_rgba(rgb: &[u8], rgba_len: usize) -> Result<Vec<u8>, String> {
    if rgb.len().checked_mul(4).map(|n| n / 3) != Some(rgba_len) && rgb.len() / 3 * 4 != rgba_len {
        return Err("webp frame size changed".into());
    }
    let mut rgba = Vec::with_capacity(rgba_len);
    for pixel in rgb.as_chunks::<3>().0 {
        rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
    }
    if rgba.len() != rgba_len {
        return Err("webp frame size changed".into());
    }
    Ok(rgba)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broken_webp_is_an_error_and_not_a_panic() {
        let err = decode(b"RIFF").unwrap_err();
        assert!(!err.is_empty());
        let mut header = b"RIFF\x00\x00\x00\x00WEBPVP8X".to_vec();
        header.extend_from_slice(&[0u8; 64]);
        assert!(decode(&header).is_err());
    }
}
