//! Animated pictures for the preview.
//!
//! GIF and APNG are decoded here and played frame by frame. A delay of 0 is
//! 100 ms, which is what Explorer uses for a GIF frame that forgot its delay.
//! Animated WebP is recognised and refused: showing its first frame would look
//! like a still picture. A still PNG, JPEG, or WebP stays a single image.

use image::ImageDecoder;
use std::io::{Cursor, Read};
use std::time::Duration;

/// One full canvas, top to bottom, 8-bit RGBA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub delay_ms: u32,
}

/// What the preview should do with these bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Picture {
    /// One image. The caller decodes it with the `image` crate.
    Still,
    /// Two or more frames. The first frame alone is not the preview.
    Animation(Vec<Frame>),
    /// Animated WebP. There is no decoder in the crates this binary already links.
    AnimatedWebp,
}

/// Classify `bytes` for `ext` (`gif`, `png`, `webp`, …).
pub fn classify(bytes: &[u8], ext: &str) -> Result<Picture, String> {
    let ext = ext.to_ascii_lowercase();
    if ext == "webp" || is_webp(bytes) && ext != "gif" && ext != "png" {
        return if is_animated_webp(bytes) {
            match crate::picture_webp::decode(bytes) {
                Ok(frames) if !frames.is_empty() => Ok(animation_or_still(frames)),
                _ => Ok(Picture::AnimatedWebp),
            }
        } else {
            Ok(Picture::Still)
        };
    }
    if ext == "gif" || bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        let frames = decode_gif(bytes)?;
        return Ok(animation_or_still(frames));
    }
    if ext == "png" || bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        if !is_apng(bytes) {
            return Ok(Picture::Still);
        }
        let frames = decode_apng(bytes)?;
        return Ok(animation_or_still(frames));
    }
    Ok(Picture::Still)
}

fn animation_or_still(frames: Vec<Frame>) -> Picture {
    if frames.len() >= 2 {
        Picture::Animation(frames)
    } else {
        Picture::Still
    }
}

/// One side of a preview picture. 4000×4000 is 64MB and is redrawn on the UI thread.
pub const MAX_EDGE: u32 = 2048;

/// RGBA bytes a preview will allocate for one frame, and for every frame of
/// one animation added together.
pub const MAX_RGBA: usize = 8 * 1024 * 1024;

/// Frames kept from one GIF or APNG. Past this the rest are not decoded.
pub const MAX_PICTURE_FRAMES: usize = 64;

/// `width * height * 4`, or `None` when that overflows or passes the preview cap.
pub fn rgba_bytes(width: u32, height: u32) -> Option<usize> {
    if width == 0 || height == 0 || width > MAX_EDGE || height > MAX_EDGE {
        return None;
    }
    let pixels = (width as usize).checked_mul(height as usize)?;
    let bytes = pixels.checked_mul(4)?;
    if bytes > MAX_RGBA {
        None
    } else {
        Some(bytes)
    }
}

/// Explorer shows a 0-delay GIF frame for a tenth of a second.
pub fn explorer_delay_ms(delay_ms: u32) -> u32 {
    if delay_ms == 0 {
        100
    } else {
        delay_ms
    }
}

/// The frame on screen after `elapsed_ms`, looping. Pausing is the caller's job:
/// it stops adding time. One frame never advances.
pub fn frame_at(delays_ms: &[u32], elapsed_ms: u32) -> usize {
    if delays_ms.len() <= 1 {
        return 0;
    }
    let mut total = 0u64;
    for delay in delays_ms {
        total = total.saturating_add(u64::from(explorer_delay_ms(*delay)));
    }
    if total == 0 {
        return 0;
    }
    let mut left = u64::from(elapsed_ms) % total;
    for (index, delay) in delays_ms.iter().copied().map(explorer_delay_ms).enumerate() {
        let delay = u64::from(delay);
        if left < delay {
            return index;
        }
        left -= delay;
    }
    0
}

fn decode_gif(bytes: &[u8]) -> Result<Vec<Frame>, String> {
    let (width, height) = gif_logical_screen(bytes)?;
    if rgba_bytes(width, height).is_none() {
        return Err("image is too large".into());
    }
    let mut decoder = image::codecs::gif::GifDecoder::new(Cursor::new(bytes)).map_err(image_err)?;
    decoder.set_limits(preview_limits()).map_err(image_err)?;
    let sequence = image::AnimationDecoder::into_frames(decoder);
    let mut out = Vec::new();
    let mut total = 0usize;
    for frame in sequence {
        if out.len() >= MAX_PICTURE_FRAMES {
            return Err("image is too large".into());
        }
        let frame = frame.map_err(image_err)?;
        let (numer, denom) = frame.delay().numer_denom_ms();
        let delay = if denom == 0 { 0 } else { numer / denom.max(1) };
        let buffer = frame.into_buffer();
        let (width, height) = buffer.dimensions();
        let rgba = buffer.into_raw();
        total = total
            .checked_add(rgba.len())
            .filter(|next| *next <= MAX_RGBA)
            .ok_or_else(|| "image is too large".to_string())?;
        out.push(Frame {
            width,
            height,
            rgba,
            delay_ms: explorer_delay_ms(delay),
        });
    }
    Ok(out)
}

/// Logical screen size from the 10-byte GIF header. This runs before
/// `GifDecoder::new`, which starts with no allocation limit.
fn gif_logical_screen(bytes: &[u8]) -> Result<(u32, u32), String> {
    if bytes.len() < 10 || !(bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return Err("the gif header is short".into());
    }
    let width = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
    let height = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
    Ok((width, height))
}

fn preview_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_EDGE);
    limits.max_image_height = Some(MAX_EDGE);
    limits.max_alloc = Some(MAX_RGBA as u64);
    limits
}

fn image_err(err: image::ImageError) -> String {
    match err {
        image::ImageError::Limits(_) => "image is too large".into(),
        other => other.to_string(),
    }
}

/// A still picture, refused when either edge passes [`MAX_EDGE`] or the
/// decoded buffer would pass [`MAX_RGBA`].
pub fn load_still(bytes: &[u8]) -> Result<image::DynamicImage, String> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|err| err.to_string())?;
    reader.limits(preview_limits());
    reader.decode().map_err(image_err)
}

fn is_webp(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP"
}

/// VP8X animation flag. A still WebP has no VP8X chunk, or that bit is clear.
pub fn is_animated_webp(bytes: &[u8]) -> bool {
    if !is_webp(bytes) {
        return false;
    }
    let mut offset = 12;
    while offset + 8 <= bytes.len() {
        let kind = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
        let data = offset + 8;
        if kind == b"VP8X" && data < bytes.len() && bytes[data] & 0x02 != 0 {
            return true;
        }
        offset = data + size + (size % 2);
    }
    false
}

fn is_apng(bytes: &[u8]) -> bool {
    chunk_types(bytes).any(|kind| kind == *b"acTL")
}

fn chunk_types(bytes: &[u8]) -> impl Iterator<Item = [u8; 4]> + '_ {
    let mut offset = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        8
    } else {
        usize::MAX
    };
    std::iter::from_fn(move || {
        if offset + 8 > bytes.len() {
            return None;
        }
        let len = u32::from_be_bytes(bytes[offset..offset + 4].try_into().ok()?) as usize;
        let mut kind = [0u8; 4];
        kind.copy_from_slice(&bytes[offset + 4..offset + 8]);
        offset = offset.checked_add(12 + len)?;
        Some(kind)
    })
}

fn decode_apng(bytes: &[u8]) -> Result<Vec<Frame>, String> {
    let mut offset = 8;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut color = 0u8;
    let mut palette: Vec<u8> = Vec::new();
    let mut transparency: Vec<u8> = Vec::new();
    let mut canvas: Vec<u8> = Vec::new();
    let mut previous: Vec<u8> = Vec::new();
    let mut frames = Vec::new();
    let mut idat = Vec::new();
    let mut frame_w = 0u32;
    let mut frame_h = 0u32;
    let mut frame_x = 0u32;
    let mut frame_y = 0u32;
    let mut delay_ms = 100u32;
    let mut dispose = 0u8;
    let mut blend = 0u8;
    let mut have_control = false;
    while offset + 8 <= bytes.len() {
        let len = u32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap()) as usize;
        let kind = &bytes[offset + 4..offset + 8];
        let data_at = offset + 8;
        let Some(end) = data_at.checked_add(len).and_then(|end| end.checked_add(4)) else {
            return Err("truncated png".into());
        };
        if end > bytes.len() {
            return Err("truncated png".into());
        }
        let data = &bytes[data_at..data_at + len];
        offset = data_at + len + 4;
        match kind {
            b"IHDR" if data.len() >= 13 => {
                width = u32::from_be_bytes(data[0..4].try_into().unwrap());
                height = u32::from_be_bytes(data[4..8].try_into().unwrap());
                let depth = data[8];
                color = data[9];
                if data[12] != 0 {
                    return Err("interlaced png is not a preview".into());
                }
                if depth != 8 {
                    return Err("only 8-bit apng frames are decoded".into());
                }
                let Some(bytes) = rgba_bytes(width, height) else {
                    return Err("image is too large".into());
                };
                canvas = vec![0u8; bytes];
            }
            b"PLTE" => palette = data.to_vec(),
            b"tRNS" => transparency = data.to_vec(),
            b"fcTL" if data.len() >= 26 => {
                if have_control && !idat.is_empty() {
                    push_apng_frame(
                        &mut frames,
                        &mut canvas,
                        &mut previous,
                        &idat,
                        width,
                        height,
                        frame_w,
                        frame_h,
                        frame_x,
                        frame_y,
                        delay_ms,
                        dispose,
                        blend,
                        color,
                        &palette,
                        &transparency,
                    )?;
                    idat.clear();
                }
                frame_w = u32::from_be_bytes(data[4..8].try_into().unwrap());
                frame_h = u32::from_be_bytes(data[8..12].try_into().unwrap());
                frame_x = u32::from_be_bytes(data[12..16].try_into().unwrap());
                frame_y = u32::from_be_bytes(data[16..20].try_into().unwrap());
                let numer = u16::from_be_bytes(data[20..22].try_into().unwrap());
                let denom = u16::from_be_bytes(data[22..24].try_into().unwrap());
                delay_ms = apng_delay(numer, denom);
                dispose = data[24];
                blend = data[25];
                have_control = true;
            }
            b"IDAT" => idat.extend_from_slice(data),
            b"fdAT" if data.len() >= 4 => idat.extend_from_slice(&data[4..]),
            b"IEND" => break,
            _ => {}
        }
    }
    if have_control && !idat.is_empty() {
        push_apng_frame(
            &mut frames,
            &mut canvas,
            &mut previous,
            &idat,
            width,
            height,
            frame_w,
            frame_h,
            frame_x,
            frame_y,
            delay_ms,
            dispose,
            blend,
            color,
            &palette,
            &transparency,
        )?;
    }
    if frames.is_empty() {
        return Err("apng had no frames".into());
    }
    Ok(frames)
}

fn apng_delay(numer: u16, denom: u16) -> u32 {
    let denom = if denom == 0 { 100 } else { u32::from(denom) };
    let ms = (u32::from(numer) * 1000) / denom;
    explorer_delay_ms(ms)
}

#[allow(clippy::too_many_arguments)]
fn push_apng_frame(
    frames: &mut Vec<Frame>,
    canvas: &mut [u8],
    previous: &mut Vec<u8>,
    compressed: &[u8],
    canvas_w: u32,
    canvas_h: u32,
    frame_w: u32,
    frame_h: u32,
    frame_x: u32,
    frame_y: u32,
    delay_ms: u32,
    dispose: u8,
    blend: u8,
    color: u8,
    palette: &[u8],
    transparency: &[u8],
) -> Result<(), String> {
    if frames.len() >= MAX_PICTURE_FRAMES {
        return Err("image is too large".into());
    }
    let one = rgba_bytes(canvas_w, canvas_h).ok_or_else(|| "image is too large".to_string())?;
    let total = frames
        .len()
        .saturating_add(1)
        .checked_mul(one)
        .filter(|bytes| *bytes <= MAX_RGBA)
        .ok_or_else(|| "image is too large".to_string())?;
    let _ = total;
    let channels = png_channels(color)?;
    let limit = raw_byte_limit(frame_w, frame_h, channels)?;
    let raw = inflate(compressed, limit)?;
    if raw.len() > limit {
        return Err("inflated past the frame".into());
    }
    let pixels = unfilter(&raw, frame_w, frame_h, color, palette, transparency)?;
    if dispose == 2 {
        previous.clone_from(&canvas.to_vec());
    }
    composite(
        canvas, canvas_w, &pixels, frame_w, frame_h, frame_x, frame_y, blend,
    );
    frames.push(Frame {
        width: canvas_w,
        height: canvas_h,
        rgba: canvas.to_vec(),
        delay_ms,
    });
    match dispose {
        1 => clear_rect(canvas, canvas_w, frame_x, frame_y, frame_w, frame_h),
        2 => canvas.copy_from_slice(previous),
        _ => {}
    }
    let _ = canvas_h;
    Ok(())
}

fn inflate(data: &[u8], max: usize) -> Result<Vec<u8>, String> {
    let mut decoder = flate2::read::ZlibDecoder::new(data);
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = decoder.read(&mut buf).map_err(|err| err.to_string())?;
        if n == 0 {
            return Ok(out);
        }
        if out.len().saturating_add(n) > max {
            return Err("inflated past the frame".into());
        }
        out.extend_from_slice(&buf[..n]);
    }
}

fn png_channels(color: u8) -> Result<usize, String> {
    match color {
        0 | 3 => Ok(1),
        2 => Ok(3),
        4 => Ok(2),
        6 => Ok(4),
        other => Err(format!("png color type {other}")),
    }
}

/// PNG raw size: one filter byte per row, then `width * channels`.
/// The pixel payload `width * height * channels` has to fit the preview cap.
fn raw_byte_limit(width: u32, height: u32, channels: usize) -> Result<usize, String> {
    if width == 0 || height == 0 || width > MAX_EDGE || height > MAX_EDGE || channels == 0 {
        return Err("image is too large".into());
    }
    let row = (width as usize)
        .checked_mul(channels)
        .ok_or("image is too large")?;
    let pixels = (height as usize)
        .checked_mul(row)
        .ok_or("image is too large")?;
    if pixels > MAX_RGBA {
        return Err("image is too large".into());
    }
    (height as usize)
        .checked_mul(row + 1)
        .ok_or("image is too large".into())
}

fn unfilter(
    raw: &[u8],
    width: u32,
    height: u32,
    color: u8,
    palette: &[u8],
    transparency: &[u8],
) -> Result<Vec<u8>, String> {
    let channels = png_channels(color)?;
    let row_len = (width as usize)
        .checked_mul(channels)
        .ok_or("image is too large")?;
    let stride = row_len.checked_add(1).ok_or("image is too large")?;
    let rows = height as usize;
    let need = rows.checked_mul(stride).ok_or("image is too large")?;
    if need > raw.len() {
        return Err("short png frame".into());
    }
    let decoded_len = rows.checked_mul(row_len).ok_or("image is too large")?;
    if decoded_len > MAX_RGBA {
        return Err("image is too large".into());
    }
    let mut decoded = vec![0u8; decoded_len];
    for row in 0..height as usize {
        let filter = raw[row * stride];
        let src = &raw[row * stride + 1..row * stride + 1 + row_len];
        let dest_at = row * row_len;
        for col in 0..row_len {
            let left = if col >= channels {
                decoded[dest_at + col - channels]
            } else {
                0
            };
            let up = if row > 0 {
                decoded[(row - 1) * row_len + col]
            } else {
                0
            };
            let up_left = if row > 0 && col >= channels {
                decoded[(row - 1) * row_len + col - channels]
            } else {
                0
            };
            let value = match filter {
                0 => src[col],
                1 => src[col].wrapping_add(left),
                2 => src[col].wrapping_add(up),
                3 => src[col].wrapping_add(((u16::from(left) + u16::from(up)) / 2) as u8),
                4 => src[col].wrapping_add(paeth(left, up, up_left)),
                other => return Err(format!("png filter {other}")),
            };
            decoded[dest_at + col] = value;
        }
    }
    let rgba_len = rgba_bytes(width, height).ok_or("image is too large")?;
    let mut rgba = vec![0u8; rgba_len];
    for (index, pixel) in decoded.chunks(channels).enumerate() {
        let (r, g, b, a) = match color {
            0 => (pixel[0], pixel[0], pixel[0], 255),
            2 => (pixel[0], pixel[1], pixel[2], 255),
            4 => (pixel[0], pixel[0], pixel[0], pixel[1]),
            6 => (pixel[0], pixel[1], pixel[2], pixel[3]),
            3 => {
                let entry = pixel[0] as usize;
                let r = *palette.get(entry * 3).unwrap_or(&0);
                let g = *palette.get(entry * 3 + 1).unwrap_or(&0);
                let b = *palette.get(entry * 3 + 2).unwrap_or(&0);
                let a = *transparency.get(entry).unwrap_or(&255);
                (r, g, b, a)
            }
            _ => (0, 0, 0, 255),
        };
        let at = index * 4;
        rgba[at] = r;
        rgba[at + 1] = g;
        rgba[at + 2] = b;
        rgba[at + 3] = a;
    }
    Ok(rgba)
}

fn paeth(left: u8, up: u8, up_left: u8) -> u8 {
    let a = i16::from(left);
    let b = i16::from(up);
    let c = i16::from(up_left);
    let p = a + b - c;
    let pa = (p - a).abs();
    let pb = (p - b).abs();
    let pc = (p - c).abs();
    if pa <= pb && pa <= pc {
        left
    } else if pb <= pc {
        up
    } else {
        up_left
    }
}

#[allow(clippy::too_many_arguments)]
fn composite(
    canvas: &mut [u8],
    canvas_w: u32,
    frame: &[u8],
    frame_w: u32,
    frame_h: u32,
    origin_x: u32,
    origin_y: u32,
    blend: u8,
) {
    for y in 0..frame_h {
        for x in 0..frame_w {
            let src = ((y as usize * frame_w as usize) + x as usize) * 4;
            if src + 3 >= frame.len() {
                continue;
            }
            let dx = origin_x + x;
            let dy = origin_y + y;
            let dest = ((dy as usize * canvas_w as usize) + dx as usize) * 4;
            if dest + 3 >= canvas.len() {
                continue;
            }
            if blend == 0 || frame[src + 3] == 255 {
                canvas[dest..dest + 4].copy_from_slice(&frame[src..src + 4]);
            } else if frame[src + 3] > 0 {
                let sa = u32::from(frame[src + 3]);
                let da = u32::from(canvas[dest + 3]);
                let out_a = sa
                    .checked_add(da.saturating_mul(255 - sa) / 255)
                    .unwrap_or(255);
                for channel in 0..3 {
                    let src_c = u32::from(frame[src + channel]);
                    let dst_c = u32::from(canvas[dest + channel]);
                    let mixed = if out_a == 0 {
                        0
                    } else {
                        (src_c * sa + dst_c * da * (255 - sa) / 255) / out_a
                    };
                    canvas[dest + channel] = mixed as u8;
                }
                canvas[dest + 3] = out_a as u8;
            }
        }
    }
}

fn clear_rect(canvas: &mut [u8], canvas_w: u32, x: u32, y: u32, w: u32, h: u32) {
    for row in y..y + h {
        for col in x..x + w {
            let dest = ((row as usize * canvas_w as usize) + col as usize) * 4;
            if dest + 3 < canvas.len() {
                canvas[dest..dest + 4].fill(0);
            }
        }
    }
}

/// A minimal animated WebP header. It is not a picture; it only sets the animation bit.
pub fn animated_webp_header() -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&18u32.to_le_bytes());
    bytes.extend_from_slice(b"WEBP");
    bytes.extend_from_slice(b"VP8X");
    bytes.extend_from_slice(&10u32.to_le_bytes());
    bytes.push(0x02);
    bytes.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0, 0, 0]);
    bytes
}

/// Two solid frames, for tests. `second` replaces the canvas.
pub fn sample_gif(first: [u8; 4], second: [u8; 4], delay: Duration) -> Vec<u8> {
    use image::codecs::gif::{GifEncoder, Repeat};
    use image::{Delay, Frame as GifFrame, RgbaImage};
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut encoder = GifEncoder::new(&mut cursor);
        encoder.set_repeat(Repeat::Infinite).expect("repeat");
        for color in [first, second] {
            let image = RgbaImage::from_pixel(2, 2, image::Rgba(color));
            let frame = GifFrame::from_parts(image, 0, 0, Delay::from_saturating_duration(delay));
            encoder.encode_frame(frame).expect("frame");
        }
    }
    cursor.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_gif_plays_both_frames_and_a_zero_delay_is_a_tenth_of_a_second() {
        let bytes = sample_gif([255, 0, 0, 255], [0, 0, 255, 255], Duration::from_millis(0));
        let Picture::Animation(frames) = classify(&bytes, "gif").unwrap() else {
            panic!("a two-frame gif was shown as a still");
        };
        assert_eq!(frames.len(), 2);
        assert_eq!(&frames[0].rgba[..4], &[255, 0, 0, 255]);
        assert_eq!(&frames[1].rgba[..4], &[0, 0, 255, 255]);
        assert_eq!(frames[0].delay_ms, 100);
        assert_eq!(frame_at(&[100, 100], 0), 0);
        assert_eq!(frame_at(&[100, 100], 100), 1);
        assert_eq!(frame_at(&[100, 100], 200), 0);
        assert_ne!(frames[0].rgba, frames[1].rgba);
    }

    #[test]
    fn an_apng_plays_the_second_frame_instead_of_stopping_on_the_first() {
        let bytes = sample_apng([255, 0, 0], [0, 0, 255]);
        let Picture::Animation(frames) = classify(&bytes, "png").unwrap() else {
            panic!("an apng was shown as a still");
        };
        assert!(frames.len() >= 2, "frames {}", frames.len());
        assert_eq!(&frames[0].rgba[..3], &[255, 0, 0], "first");
        assert_eq!(&frames[1].rgba[..3], &[0, 0, 255], "second");
        assert_ne!(frames[0].rgba, frames[1].rgba);
    }

    #[test]
    fn animated_webp_is_not_a_still_image() {
        let bytes = animated_webp_header();
        assert!(is_animated_webp(&bytes));
        assert_eq!(classify(&bytes, "webp").unwrap(), Picture::AnimatedWebp);
        let still = {
            let mut bytes = animated_webp_header();
            // Clear the animation bit in the VP8X flags.
            let flags = bytes.iter().position(|byte| *byte == 0x02).unwrap();
            bytes[flags] = 0;
            bytes
        };
        assert!(!is_animated_webp(&still));
        assert_eq!(classify(&still, "webp").unwrap(), Picture::Still);
    }

    #[test]
    fn a_huge_ihdr_is_rejected_before_it_allocates() {
        let err = classify(&png_ihdr(0x8000_0000, 0x8000_0000), "png").unwrap_err();
        assert!(err.contains("too large"), "{err}");
        let err = classify(&png_ihdr(4000, 4000), "png").unwrap_err();
        assert!(err.contains("too large"), "{err}");
        assert!(rgba_bytes(0x8000_0000, 0x8000_0000).is_none());
        assert!(rgba_bytes(4000, 4000).is_none());
        assert_eq!(rgba_bytes(2, 2), Some(16));
    }

    #[test]
    fn a_truncated_chunk_is_an_error_and_a_zlib_bomb_is_not_kept() {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.extend(chunk(b"IHDR", &ihdr_bytes(1, 1)));
        png.extend(chunk(b"acTL", &{
            let mut data = Vec::new();
            data.extend_from_slice(&1u32.to_be_bytes());
            data.extend_from_slice(&0u32.to_be_bytes());
            data
        }));
        png.extend_from_slice(&1000u32.to_be_bytes());
        png.extend_from_slice(b"IDAT");
        png.extend_from_slice(&[1, 2, 3, 4]);
        let err = classify(&png, "png").unwrap_err();
        assert!(err.contains("truncated"), "{err}");

        let mut bomb = Vec::new();
        bomb.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        bomb.extend(chunk(b"IHDR", &ihdr_bytes(1, 1)));
        let mut actl = Vec::new();
        actl.extend_from_slice(&1u32.to_be_bytes());
        actl.extend_from_slice(&0u32.to_be_bytes());
        bomb.extend(chunk(b"acTL", &actl));
        let mut fctl = Vec::new();
        fctl.extend_from_slice(&0u32.to_be_bytes());
        fctl.extend_from_slice(&1u32.to_be_bytes());
        fctl.extend_from_slice(&1u32.to_be_bytes());
        fctl.extend_from_slice(&0u32.to_be_bytes());
        fctl.extend_from_slice(&0u32.to_be_bytes());
        fctl.extend_from_slice(&1u16.to_be_bytes());
        fctl.extend_from_slice(&100u16.to_be_bytes());
        fctl.push(0);
        fctl.push(0);
        bomb.extend(chunk(b"fcTL", &fctl));
        bomb.extend(chunk(b"IDAT", &zlib_zeros(64 * 1024)));
        bomb.extend(chunk(b"IEND", &[]));
        let err = classify(&bomb, "png").unwrap_err();
        assert!(
            err.contains("inflated") || err.contains("too large"),
            "{err}"
        );
    }

    #[test]
    fn frame_delays_do_not_wrap_the_sum() {
        let delay = 0x8000_0000;
        assert_eq!(frame_at(&[delay, delay, delay], delay), 1);
        assert_eq!(frame_at(&[u32::MAX, u32::MAX], 0), 0);
    }

    #[test]
    fn a_43_byte_gif_with_an_8000_pixel_screen_is_refused() {
        let mut bytes = vec![0u8; 43];
        bytes[..6].copy_from_slice(b"GIF89a");
        bytes[6..8].copy_from_slice(&8000u16.to_le_bytes());
        bytes[8..10].copy_from_slice(&8000u16.to_le_bytes());
        bytes[42] = 0x3B;
        assert_eq!(bytes.len(), 43);
        let err = classify(&bytes, "gif").unwrap_err();
        assert!(err.contains("too large"), "{err}");
    }

    #[test]
    fn a_gif_or_apng_stops_at_the_frame_cap_and_the_byte_cap() {
        let err = classify(&many_gif(MAX_PICTURE_FRAMES + 1), "gif").unwrap_err();
        assert!(err.contains("too large"), "{err}");
        assert!(classify(&many_gif(2), "gif").is_ok());

        let err = classify(&many_apng(1, 1, MAX_PICTURE_FRAMES + 1), "png").unwrap_err();
        assert!(err.contains("too large"), "{err}");
        let err = classify(&many_apng(1000, 1000, 3), "png").unwrap_err();
        assert!(err.contains("too large"), "{err}");
    }

    #[test]
    fn a_still_png_uses_the_same_edge_and_byte_cap() {
        let err = load_still(&still_png(8000, 8000)).unwrap_err();
        assert!(err.contains("too large"), "{err}");
        let image = load_still(&still_png(2, 2)).unwrap();
        assert_eq!(image.width(), 2);
        assert_eq!(image.height(), 2);
    }

    fn many_gif(count: usize) -> Vec<u8> {
        use image::codecs::gif::{GifEncoder, Repeat};
        use image::{Delay, Frame as GifFrame, RgbaImage};
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut encoder = GifEncoder::new(&mut cursor);
            encoder.set_repeat(Repeat::Infinite).expect("repeat");
            for _ in 0..count {
                let image = RgbaImage::from_pixel(1, 1, image::Rgba([1, 2, 3, 255]));
                let frame = GifFrame::from_parts(image, 0, 0, Delay::from_numer_denom_ms(10, 1));
                encoder.encode_frame(frame).expect("frame");
            }
        }
        cursor.into_inner()
    }

    fn many_apng(width: u32, height: u32, count: usize) -> Vec<u8> {
        fn zlib(scanlines: &[u8]) -> Vec<u8> {
            use std::io::Write;
            let mut encoder =
                flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
            encoder.write_all(scanlines).unwrap();
            encoder.finish().unwrap()
        }
        let mut raw = Vec::new();
        for _ in 0..height {
            raw.push(0);
            raw.extend(std::iter::repeat_n(0u8, (width as usize) * 3));
        }
        let compressed = zlib(&raw);
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        let mut actl = Vec::new();
        actl.extend_from_slice(&(count as u32).to_be_bytes());
        actl.extend_from_slice(&0u32.to_be_bytes());
        let fctl = |seq: u32| {
            let mut data = Vec::new();
            data.extend_from_slice(&seq.to_be_bytes());
            data.extend_from_slice(&width.to_be_bytes());
            data.extend_from_slice(&height.to_be_bytes());
            data.extend_from_slice(&0u32.to_be_bytes());
            data.extend_from_slice(&0u32.to_be_bytes());
            data.extend_from_slice(&10u16.to_be_bytes());
            data.extend_from_slice(&1000u16.to_be_bytes());
            data.push(1);
            data.push(0);
            data
        };
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend(chunk(b"IHDR", &ihdr));
        png.extend(chunk(b"acTL", &actl));
        png.extend(chunk(b"fcTL", &fctl(0)));
        png.extend(chunk(b"IDAT", &compressed));
        for seq in 1..count {
            let mut fdat = Vec::new();
            fdat.extend_from_slice(&(seq as u32).to_be_bytes());
            fdat.extend_from_slice(&compressed);
            png.extend(chunk(b"fcTL", &fctl(seq as u32)));
            png.extend(chunk(b"fdAT", &fdat));
        }
        png.extend(chunk(b"IEND", &[]));
        png
    }

    fn still_png(width: u32, height: u32) -> Vec<u8> {
        fn zlib(scanlines: &[u8]) -> Vec<u8> {
            use std::io::Write;
            let mut encoder =
                flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
            encoder.write_all(scanlines).unwrap();
            encoder.finish().unwrap()
        }
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend(chunk(b"IHDR", &ihdr));
        if width <= 8 && height <= 8 {
            let mut raw = Vec::new();
            for _ in 0..height {
                raw.push(0);
                raw.extend(std::iter::repeat_n(0u8, (width as usize) * 3));
            }
            png.extend(chunk(b"IDAT", &zlib(&raw)));
        }
        png.extend(chunk(b"IEND", &[]));
        png
    }

    fn ihdr_bytes(width: u32, height: u32) -> Vec<u8> {
        let mut data = Vec::new();
        data.extend_from_slice(&width.to_be_bytes());
        data.extend_from_slice(&height.to_be_bytes());
        data.extend_from_slice(&[8, 2, 0, 0, 0]);
        data
    }

    fn png_ihdr(width: u32, height: u32) -> Vec<u8> {
        let mut actl = Vec::new();
        actl.extend_from_slice(&2u32.to_be_bytes());
        actl.extend_from_slice(&0u32.to_be_bytes());
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend(chunk(b"IHDR", &ihdr_bytes(width, height)));
        png.extend(chunk(b"acTL", &actl));
        png
    }

    fn zlib_zeros(len: usize) -> Vec<u8> {
        use std::io::Write;
        let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(&vec![0u8; len]).unwrap();
        encoder.finish().unwrap()
    }

    fn crc(data: &[u8]) -> u32 {
        let mut crc = 0xffff_ffffu32;
        for byte in data {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xedb8_8320 & mask);
            }
        }
        !crc
    }

    fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(data);
        let mut hashed = kind.to_vec();
        hashed.extend_from_slice(data);
        out.extend_from_slice(&crc(&hashed).to_be_bytes());
        out
    }

    fn sample_apng(first: [u8; 3], second: [u8; 3]) -> Vec<u8> {
        fn crc(data: &[u8]) -> u32 {
            let mut crc = 0xffff_ffffu32;
            for byte in data {
                crc ^= u32::from(*byte);
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xedb8_8320 & mask);
                }
            }
            !crc
        }
        fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
            let mut out = Vec::new();
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(kind);
            out.extend_from_slice(data);
            let mut hashed = kind.to_vec();
            hashed.extend_from_slice(data);
            out.extend_from_slice(&crc(&hashed).to_be_bytes());
            out
        }
        fn zlib(scanlines: &[u8]) -> Vec<u8> {
            use std::io::Write;
            let mut encoder =
                flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
            encoder.write_all(scanlines).unwrap();
            encoder.finish().unwrap()
        }
        fn rgb(color: [u8; 3]) -> Vec<u8> {
            let mut raw = Vec::new();
            for _ in 0..2 {
                raw.push(0);
                raw.extend_from_slice(&color);
                raw.extend_from_slice(&color);
            }
            zlib(&raw)
        }
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&2u32.to_be_bytes());
        ihdr.extend_from_slice(&2u32.to_be_bytes());
        ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
        let mut actl = Vec::new();
        actl.extend_from_slice(&2u32.to_be_bytes());
        actl.extend_from_slice(&0u32.to_be_bytes());
        let fctl = |seq: u32, delay: u16| {
            let mut data = Vec::new();
            data.extend_from_slice(&seq.to_be_bytes());
            data.extend_from_slice(&2u32.to_be_bytes());
            data.extend_from_slice(&2u32.to_be_bytes());
            data.extend_from_slice(&0u32.to_be_bytes());
            data.extend_from_slice(&0u32.to_be_bytes());
            data.extend_from_slice(&delay.to_be_bytes());
            data.extend_from_slice(&1000u16.to_be_bytes());
            data.push(1); // dispose to background
            data.push(0); // source blend
            data
        };
        let mut fdat = Vec::new();
        fdat.extend_from_slice(&2u32.to_be_bytes());
        fdat.extend_from_slice(&rgb(second));
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        png.extend(chunk(b"IHDR", &ihdr));
        png.extend(chunk(b"acTL", &actl));
        png.extend(chunk(b"fcTL", &fctl(0, 100)));
        png.extend(chunk(b"IDAT", &rgb(first)));
        png.extend(chunk(b"fcTL", &fctl(1, 100)));
        png.extend(chunk(b"fdAT", &fdat));
        png.extend(chunk(b"IEND", &[]));
        png
    }
}
