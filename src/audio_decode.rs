//! MP3, FLAC, and Ogg Vorbis for the preview. The bytes come from a no-follow read.
//! Decoded samples stop at [`MAX_SAMPLES`]. A file that claims more is an error.

use std::io::Cursor;

/// Interleaved samples the preview will keep. 192 kHz, 8 channels, about two
/// seconds. Longer audio is not pulled into the process.
pub const MAX_SAMPLES: usize = 192_000 * 8 * 2;

pub const MAX_CHANNELS: u16 = 8;
pub const MAX_RATE: u32 = 192_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clip {
    pub rate: u32,
    pub channels: u16,
    pub samples: Vec<i16>,
}

/// Decode an MP3, FLAC, or Ogg Vorbis file. `ext` is `mp3`, `flac`, or `ogg`.
pub fn decode(bytes: &[u8], ext: &str) -> Result<Clip, String> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::DecoderOptions;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let stream = MediaSourceStream::new(Box::new(Cursor::new(bytes.to_vec())), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(ext);
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            stream,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|err| err.to_string())?;
    let mut format = probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|track| track.codec_params.codec != symphonia::core::codecs::CODEC_TYPE_NULL)
        .ok_or_else(|| "the audio file has no stream".to_string())?;
    let track_id = track.id;
    let params = track.codec_params.clone();
    let rate = params.sample_rate.unwrap_or(0);
    let channels = params.channels.map(|set| set.count()).unwrap_or(0);
    if rate == 0 || rate > MAX_RATE || channels == 0 || channels > usize::from(MAX_CHANNELS) {
        return Err("the audio rate or channel count is over the preview limit".into());
    }
    let mut decoder = symphonia::default::get_codecs()
        .make(&params, &DecoderOptions::default())
        .map_err(|err| err.to_string())?;
    let mut samples = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(symphonia::core::errors::Error::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(symphonia::core::errors::Error::ResetRequired) => break,
            Err(err) => return Err(err.to_string()),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = decoder.decode(&packet).map_err(|err| err.to_string())?;
        let duration = decoded.capacity() as u64;
        let channels = decoded.spec().channels.count();
        admit_sample_buffer(duration, channels)?;
        let mut buffer = SampleBuffer::<i16>::new(duration, *decoded.spec());
        buffer.copy_interleaved_ref(decoded);
        let next = samples
            .len()
            .checked_add(buffer.samples().len())
            .ok_or_else(|| "audio is over the preview limit".to_string())?;
        if next > MAX_SAMPLES {
            return Err("audio is over the preview limit".into());
        }
        samples.extend_from_slice(buffer.samples());
    }
    if samples.is_empty() {
        return Err("the audio file has no samples".into());
    }
    Ok(Clip {
        rate,
        channels: channels as u16,
        samples,
    })
}

/// `SampleBuffer::new` asserts when `duration * channels` does not fit, and
/// allocates that many `i16`s. Refuse before that allocation.
fn admit_sample_buffer(duration: u64, channels: usize) -> Result<(), String> {
    if channels == 0 {
        return Err("the audio rate or channel count is over the preview limit".into());
    }
    let channel_count = channels as u64;
    let samples = duration
        .checked_mul(channel_count)
        .filter(|samples| *samples <= MAX_SAMPLES as u64)
        .filter(|samples| *samples <= (usize::MAX / std::mem::size_of::<i16>()) as u64)
        .ok_or_else(|| "audio is over the preview limit".to_string())?;
    let _ = samples;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broken_mp3_or_flac_is_an_error() {
        assert!(decode(b"not mp3", "mp3").is_err());
        assert!(decode(b"fLaC", "flac").is_err());
        assert!(decode(&[], "flac").is_err());
    }

    #[test]
    fn a_sample_buffer_past_the_cap_is_refused_before_it_allocates() {
        assert!(admit_sample_buffer(10, 2).is_ok());
        assert!(admit_sample_buffer(u64::MAX, 2).is_err());
        assert!(admit_sample_buffer(MAX_SAMPLES as u64, 2).is_err());
        assert!(admit_sample_buffer((usize::MAX / 2) as u64, 2).is_err());
    }
}
