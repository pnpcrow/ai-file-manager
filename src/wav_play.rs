//! Play uncompressed WAV audio.
//!
//! The samples are the file, not a bitrate guess. On Linux the bytes are
//! handed to PulseAudio's simple API when that library is on the system. On
//! Windows they are wrapped back into a WAV and handed to `PlaySoundW`.
//! MP3, FLAC, and video need a decoder this binary does not link.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// A preview will not decode more channels than a 7.1 file.
pub const MAX_CHANNELS: u16 = 8;

/// 192 kHz is the highest rate a tick will plan for.
pub const MAX_RATE: u32 = 192_000;

/// One UI tick asks for at most this much audio, even if the frame was late.
pub const MAX_TICK_MS: u32 = 50;

/// `MAX_RATE` for [`MAX_TICK_MS`].
pub const MAX_TICK_FRAMES: usize = (MAX_RATE as usize) * (MAX_TICK_MS as usize) / 1000;

/// Frames to pull for one tick. The rate and the elapsed time are both capped,
/// so `u32::MAX` cannot ask for hundreds of megabytes.
pub fn tick_frames(rate: u32, dt_ms: u32) -> usize {
    let rate = u64::from(rate.clamp(1, MAX_RATE));
    let dt = u64::from(dt_ms.min(MAX_TICK_MS));
    let frames = (rate * dt / 1000).max(1);
    (frames as usize).min(MAX_TICK_FRAMES)
}

/// `frames * channels` when both are inside the tick cap.
pub fn sample_count(frames: usize, channels: u16) -> Option<usize> {
    if channels == 0 || channels > MAX_CHANNELS {
        return None;
    }
    frames
        .min(MAX_TICK_FRAMES)
        .checked_mul(usize::from(channels))
}

/// Interleaved little-endian PCM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pcm {
    pub rate: u32,
    pub channels: u16,
    pub samples: Vec<i16>,
}

impl Pcm {
    pub fn duration(&self) -> Duration {
        let frames = self.frames();
        if self.rate == 0 {
            return Duration::ZERO;
        }
        Duration::from_secs_f64(frames as f64 / f64::from(self.rate))
    }

    pub fn frames(&self) -> usize {
        let channels = usize::from(self.channels.max(1));
        self.samples.len() / channels
    }
}

/// Read a PCM WAV. Compressed WAV (`format` other than 1) is not decoded.
pub fn decode_wav(bytes: &[u8]) -> Option<Pcm> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut offset = 12;
    let mut format = 0u16;
    let mut channels = 0u16;
    let mut rate = 0u32;
    let mut bits = 0u16;
    let mut data: &[u8] = &[];
    while offset + 8 <= bytes.len() {
        let kind = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().ok()?) as usize;
        let body = offset + 8;
        if body + size > bytes.len() {
            return None;
        }
        if kind == b"fmt " && size >= 16 {
            format = u16::from_le_bytes(bytes[body..body + 2].try_into().ok()?);
            channels = u16::from_le_bytes(bytes[body + 2..body + 4].try_into().ok()?);
            rate = u32::from_le_bytes(bytes[body + 4..body + 8].try_into().ok()?);
            bits = u16::from_le_bytes(bytes[body + 14..body + 16].try_into().ok()?);
        } else if kind == b"data" {
            data = &bytes[body..body + size];
        }
        offset = body + size + (size % 2);
    }
    if format != 1
        || channels == 0
        || channels > MAX_CHANNELS
        || rate == 0
        || rate > MAX_RATE
        || data.is_empty()
    {
        return None;
    }
    let samples = match bits {
        8 => data
            .iter()
            .map(|byte| (i16::from(*byte) - 128) << 8)
            .collect(),
        16 => {
            if !data.len().is_multiple_of(2) {
                return None;
            }
            data.as_chunks::<2>()
                .0
                .iter()
                .map(|chunk| i16::from_le_bytes([chunk[0], chunk[1]]))
                .collect()
        }
        _ => return None,
    };
    Some(Pcm {
        rate,
        channels,
        samples,
    })
}

/// Playback position. `pull` returns the file's samples and moves the cursor
/// only while playing. A paused pull is silence and does not move.
#[derive(Debug, Clone)]
pub struct Transport {
    pcm: Pcm,
    frame: usize,
    playing: bool,
}

impl Transport {
    pub fn new(pcm: Pcm) -> Self {
        Self {
            pcm,
            frame: 0,
            playing: false,
        }
    }

    pub fn play(&mut self) {
        self.playing = true;
    }

    pub fn pause(&mut self) {
        self.playing = false;
    }

    pub fn stop(&mut self) {
        self.playing = false;
        self.frame = 0;
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn duration(&self) -> Duration {
        self.pcm.duration()
    }

    pub fn position(&self) -> Duration {
        if self.pcm.rate == 0 {
            return Duration::ZERO;
        }
        Duration::from_secs_f64(self.frame as f64 / f64::from(self.pcm.rate))
    }

    pub fn seek(&mut self, at: Duration) {
        let frames = (at.as_secs_f64() * f64::from(self.pcm.rate)).round() as usize;
        self.frame = frames.min(self.pcm.frames());
    }

    /// The next `frames` of audio, interleaved. Playing past the end stops.
    pub fn pull(&mut self, frames: usize) -> Vec<i16> {
        let Some(n) = sample_count(frames, self.pcm.channels) else {
            return Vec::new();
        };
        let channels = usize::from(self.pcm.channels);
        let frames = n / channels;
        let mut out = vec![0i16; n];
        if !self.playing {
            return out;
        }
        let available = self.pcm.frames().saturating_sub(self.frame);
        let take = frames.min(available);
        let start = self.frame * channels;
        let end = (self.frame + take) * channels;
        out[..take * channels].copy_from_slice(&self.pcm.samples[start..end]);
        self.frame += take;
        if self.frame >= self.pcm.frames() {
            self.playing = false;
        }
        out
    }

    pub fn pcm(&self) -> &Pcm {
        &self.pcm
    }
}

/// Little-endian bytes a device consumes.
pub fn s16le(samples: &[i16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for sample in samples {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

/// A WAV file wrapping `pcm`, which is what `PlaySoundW` plays from memory.
pub fn wrap_wav(pcm: &Pcm) -> Vec<u8> {
    let data = s16le(&pcm.samples);
    let channels = pcm.channels.max(1);
    let byte_rate = pcm.rate * u32::from(channels) * 2;
    let block = channels * 2;
    let mut out = Vec::with_capacity(44 + data.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&pcm.rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&data);
    out
}

/// Plays until `stop` is set or the samples run out. The frame cursor is published
/// so the preview can draw the playhead from the samples that were actually written.
pub struct Speaker {
    stop: Arc<AtomicBool>,
    frame: Arc<AtomicU64>,
    failed: Arc<AtomicBool>,
}

impl Speaker {
    pub fn start(pcm: Pcm, from_frame: usize) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let frame = Arc::new(AtomicU64::new(from_frame as u64));
        let failed = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let frame_flag = Arc::clone(&frame);
        let failed_flag = Arc::clone(&failed);
        std::thread::spawn(move || {
            play_thread(pcm, from_frame, stop_flag, frame_flag, failed_flag)
        });
        Self {
            stop,
            frame,
            failed,
        }
    }

    pub fn frame(&self) -> u64 {
        self.frame.load(Ordering::Relaxed)
    }

    /// `true` after the Windows playback call reported failure.
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        self.stop();
    }
}

fn rodio_play(
    pcm: &Pcm,
    samples: &[i16],
    stop: &AtomicBool,
    frame: &AtomicU64,
    from_frame: usize,
) -> bool {
    let Ok(channels) = std::num::NonZero::try_from(pcm.channels) else {
        return false;
    };
    let Ok(rate) = std::num::NonZero::try_from(pcm.rate) else {
        return false;
    };
    let Ok(sink) = rodio::DeviceSinkBuilder::open_default_sink() else {
        return false;
    };
    let floats = samples
        .iter()
        .map(|sample| f32::from(*sample) / f32::from(i16::MAX))
        .collect::<Vec<_>>();
    let buffer = rodio::buffer::SamplesBuffer::new(channels, rate, floats);
    let player = rodio::Player::connect_new(sink.mixer());
    player.append(buffer);
    while !stop.load(Ordering::Relaxed) && !player.empty() {
        std::thread::sleep(std::time::Duration::from_millis(20));
        let played = samples.len() / usize::from(pcm.channels.max(1));
        frame.store((from_frame + played) as u64, Ordering::Relaxed);
    }
    true
}

fn play_thread(
    pcm: Pcm,
    from_frame: usize,
    stop: Arc<AtomicBool>,
    frame: Arc<AtomicU64>,
    failed: Arc<AtomicBool>,
) {
    let channels = usize::from(pcm.channels.max(1));
    let start = from_frame.min(pcm.frames()) * channels;
    let samples = pcm.samples[start..].to_vec();
    if samples.is_empty() {
        return;
    }
    if rodio_play(&pcm, &samples, &stop, &frame, from_frame) {
        return;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = pulse_play(&pcm, &samples, &stop, &frame, from_frame);
    }
    #[cfg(windows)]
    {
        let channels = usize::from(pcm.channels.max(1));
        let played = samples.len() / channels;
        let ok = windows_play(&pcm, from_frame, &stop);
        record_windows_play(
            ok,
            stop.load(Ordering::Relaxed),
            &failed,
            &frame,
            from_frame as u64,
            from_frame as u64 + played as u64,
        );
    }
    // macOS has no in-process device here. Tests use [`Transport`].
    #[cfg(not(any(windows, all(unix, not(target_os = "macos")))))]
    {
        let _ = (samples, pcm.rate, stop, frame, from_frame);
    }
    #[cfg(not(windows))]
    let _ = failed;
}

#[cfg(all(unix, not(target_os = "macos")))]
fn pulse_play(
    pcm: &Pcm,
    samples: &[i16],
    stop: &AtomicBool,
    frame: &AtomicU64,
    from_frame: usize,
) -> bool {
    let Some(pulse) = Pulse::open(pcm.rate, pcm.channels) else {
        return false;
    };
    let channels = usize::from(pcm.channels.max(1));
    let chunk = pcm.rate.max(1) as usize / 20;
    let mut offset = 0;
    while offset < samples.len() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let end = (offset + chunk * channels).min(samples.len());
        let bytes = s16le(&samples[offset..end]);
        if !pulse.write(&bytes) {
            break;
        }
        offset = end;
        frame.store((from_frame + offset / channels) as u64, Ordering::Relaxed);
    }
    true
}

#[cfg(all(unix, not(target_os = "macos")))]
struct Pulse {
    simple: *mut libc::c_void,
    write: unsafe extern "C" fn(*mut libc::c_void, *const libc::c_void, usize, *mut i32) -> i32,
    free: unsafe extern "C" fn(*mut libc::c_void),
    library: *mut libc::c_void,
}

#[cfg(all(unix, not(target_os = "macos")))]
unsafe impl Send for Pulse {}

#[cfg(all(unix, not(target_os = "macos")))]
impl Drop for Pulse {
    fn drop(&mut self) {
        unsafe {
            (self.free)(self.simple);
            libc::dlclose(self.library);
        }
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
impl Pulse {
    fn open(rate: u32, channels: u16) -> Option<Self> {
        unsafe {
            let library = libc::dlopen(c"libpulse-simple.so.0".as_ptr(), libc::RTLD_LAZY);
            if library.is_null() {
                return None;
            }
            let new = libc::dlsym(library, c"pa_simple_new".as_ptr());
            let write = libc::dlsym(library, c"pa_simple_write".as_ptr());
            let free = libc::dlsym(library, c"pa_simple_free".as_ptr());
            if new.is_null() || write.is_null() || free.is_null() {
                libc::dlclose(library);
                return None;
            }
            type NewFn = unsafe extern "C" fn(
                *const libc::c_char,
                *const libc::c_char,
                i32,
                *const libc::c_char,
                *const libc::c_char,
                *const SampleSpec,
                *const libc::c_void,
                *const libc::c_void,
                *mut i32,
            ) -> *mut libc::c_void;
            let new: NewFn = std::mem::transmute(new);
            let spec = SampleSpec {
                format: 3, // PA_SAMPLE_S16LE
                rate,
                channels: channels.max(1) as u8,
            };
            let mut error = 0i32;
            let name = c"ai-file-manager".as_ptr();
            let simple = new(
                std::ptr::null(),
                name,
                1, // PA_STREAM_PLAYBACK
                std::ptr::null(),
                name,
                &spec,
                std::ptr::null(),
                std::ptr::null(),
                &mut error,
            );
            if simple.is_null() {
                libc::dlclose(library);
                return None;
            }
            Some(Self {
                simple,
                write: std::mem::transmute::<
                    *mut libc::c_void,
                    unsafe extern "C" fn(
                        *mut libc::c_void,
                        *const libc::c_void,
                        usize,
                        *mut i32,
                    ) -> i32,
                >(write),
                free: std::mem::transmute::<
                    *mut libc::c_void,
                    unsafe extern "C" fn(*mut libc::c_void),
                >(free),
                library,
            })
        }
    }

    fn write(&self, bytes: &[u8]) -> bool {
        let mut error = 0i32;
        // SAFETY: `simple` came from `pa_simple_new` and `bytes` is the PCM block.
        let rc = unsafe {
            (self.write)(
                self.simple,
                bytes.as_ptr() as *const libc::c_void,
                bytes.len(),
                &mut error,
            )
        };
        rc == 0
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
#[repr(C)]
struct SampleSpec {
    format: i32,
    rate: u32,
    channels: u8,
}

/// Remember whether `windows_play` actually played. A failure sets `failed`
/// and leaves the frame cursor where playback was asked to start, so the
/// preview does not treat the samples as heard.
#[cfg(any(windows, test))]
pub fn record_windows_play(
    ok: bool,
    stopped: bool,
    failed: &AtomicBool,
    frame: &AtomicU64,
    from_frame: u64,
    end_frame: u64,
) {
    if ok && !stopped {
        frame.store(end_frame, Ordering::Relaxed);
    } else if !ok {
        failed.store(true, Ordering::Relaxed);
        frame.store(from_frame, Ordering::Relaxed);
    }
}

/// `PlaySound` and `FreeLibrary` both have to return non-zero.
///
/// Stopping is `PlaySound(NULL, NULL, 0)`. Microsoft documents `SND_PURGE` as
/// not supported, so that call's return value is not part of this check.
pub fn release_succeeded(play_rc: i32, free_rc: i32) -> bool {
    play_rc != 0 && free_rc != 0
}

#[cfg(windows)]
fn windows_play(pcm: &Pcm, from_frame: usize, stop: &AtomicBool) -> bool {
    let channels = usize::from(pcm.channels.max(1));
    let start = from_frame.min(pcm.frames()) * channels;
    let partial = Pcm {
        rate: pcm.rate,
        channels: pcm.channels,
        samples: pcm.samples[start..].to_vec(),
    };
    let wav = wrap_wav(&partial);
    unsafe {
        type PlaySound = unsafe extern "system" fn(*const u8, *mut std::ffi::c_void, u32) -> i32;
        #[link(name = "kernel32")]
        extern "system" {
            fn LoadLibraryA(name: *const u8) -> *mut std::ffi::c_void;
            fn GetProcAddress(
                module: *mut std::ffi::c_void,
                name: *const u8,
            ) -> *mut std::ffi::c_void;
            fn FreeLibrary(module: *mut std::ffi::c_void) -> i32;
        }
        let module = LoadLibraryA(c"winmm.dll".as_ptr().cast());
        if module.is_null() {
            return false;
        }
        let symbol = GetProcAddress(module, c"PlaySoundA".as_ptr().cast());
        if symbol.is_null() {
            let freed = FreeLibrary(module);
            return release_succeeded(0, freed);
        }
        let play: PlaySound = std::mem::transmute(symbol);
        // SND_ASYNC (1) | SND_MEMORY (4) | SND_NODEFAULT (2).
        let played = play(wav.as_ptr(), std::ptr::null_mut(), 1 | 4 | 2);
        let frames = partial.frames();
        let rate = u64::from(partial.rate.max(1));
        let duration = std::time::Duration::from_millis(frames as u64 * 1000 / rate + 50);
        let started = std::time::Instant::now();
        while played != 0 && !stop.load(Ordering::Relaxed) && started.elapsed() < duration {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        if played != 0 {
            // Flags 0. SND_PURGE (0x40) is documented as not supported, and
            // its return value is not a success condition.
            let _ = play(std::ptr::null(), std::ptr::null_mut(), 0);
        }
        let freed = FreeLibrary(module);
        release_succeeded(played, freed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_windows_play_is_not_treated_as_heard() {
        let failed = AtomicBool::new(false);
        let frame = AtomicU64::new(4);
        record_windows_play(false, false, &failed, &frame, 4, 20);
        assert!(failed.load(Ordering::Relaxed));
        assert_eq!(frame.load(Ordering::Relaxed), 4);
        let failed = AtomicBool::new(false);
        let frame = AtomicU64::new(4);
        record_windows_play(true, false, &failed, &frame, 4, 20);
        assert!(!failed.load(Ordering::Relaxed));
        assert_eq!(frame.load(Ordering::Relaxed), 20);
        let failed = AtomicBool::new(false);
        let frame = AtomicU64::new(4);
        record_windows_play(true, true, &failed, &frame, 4, 20);
        assert!(!failed.load(Ordering::Relaxed));
        assert_eq!(frame.load(Ordering::Relaxed), 4);
    }

    #[test]
    fn a_windows_release_needs_play_and_free() {
        assert!(release_succeeded(1, 1));
        assert!(!release_succeeded(1, 0));
        assert!(!release_succeeded(0, 1));
    }

    #[test]
    fn playback_returns_the_files_samples_and_not_silence() {
        let pcm = Pcm {
            rate: 4,
            channels: 1,
            samples: vec![0, 1000, -1000, 500],
        };
        assert_eq!(pcm.duration(), Duration::from_millis(1000));
        let mut transport = Transport::new(pcm);
        let silent = transport.pull(2);
        assert_eq!(silent, vec![0, 0]);
        assert_eq!(transport.position(), Duration::ZERO);
        transport.play();
        let heard = transport.pull(2);
        assert_eq!(heard, vec![0, 1000]);
        assert_eq!(transport.position(), Duration::from_millis(500));
        let rest = transport.pull(4);
        assert_eq!(&rest[..2], &[1000u16.wrapping_neg() as i16, 500][..]);
        // -1000 was stored; the second pull starts at the third sample.
        assert_eq!(rest[0], -1000);
        assert_eq!(rest[1], 500);
        assert!(!transport.is_playing());
        let wrapped = decode_wav(&wrap_wav(transport.pcm())).unwrap();
        assert_eq!(wrapped.samples, vec![0, 1000, -1000, 500]);
        assert_eq!(wrapped.rate, 4);
    }

    #[test]
    fn a_wav_header_is_the_duration_not_a_bitrate_guess() {
        let pcm = Pcm {
            rate: 8000,
            channels: 1,
            samples: vec![1; 4000],
        };
        let bytes = wrap_wav(&pcm);
        let decoded = decode_wav(&bytes).unwrap();
        assert_eq!(decoded.duration(), Duration::from_millis(500));
        assert_eq!(decoded.samples.len(), 4000);
    }

    #[test]
    fn a_huge_rate_or_channel_count_does_not_allocate_the_tick() {
        let mut header = wrap_wav(&Pcm {
            rate: 8000,
            channels: 1,
            samples: vec![1],
        });
        header[24..28].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(decode_wav(&header).is_none());
        header[24..28].copy_from_slice(&8000u32.to_le_bytes());
        header[22..24].copy_from_slice(&u16::MAX.to_le_bytes());
        assert!(decode_wav(&header).is_none());

        let pcm = Pcm {
            rate: u32::MAX,
            channels: u16::MAX,
            samples: vec![1],
        };
        let mut transport = Transport::new(pcm);
        transport.play();
        let frames = (u64::from(u32::MAX) * u64::from(50u32) / 1000) as usize;
        let out = transport.pull(frames);
        assert!(out.len() <= MAX_TICK_FRAMES * usize::from(MAX_CHANNELS));
        assert!(tick_frames(u32::MAX, 1_000) <= MAX_TICK_FRAMES);
        assert_eq!(
            tick_frames(u32::MAX, 1_000),
            MAX_TICK_FRAMES.min(MAX_RATE as usize * 50 / 1000)
        );
    }
}
