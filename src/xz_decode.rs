//! xz through the pure-Rust `lzma-rust2` decoder.
//!
//! FFmpeg's `.tar.xz` unpack and the archive preview share this decoder.
//! The same [`MEM_LIMIT`] applies on Linux and Windows. Concatenated xz
//! members are accepted. [`ForceNoDecoder`] still reports [`XzError::NoDecoder`]
//! so the preview notice can be tested.

use std::io::Read;

/// Decoder memory for the pinned FFmpeg archive. `xz -lvv` on that file
/// reports 9 MiB for its 8 MiB dictionary. 64 MiB is the headroom above
/// that, and it is far below the ~256 MiB a hostile dictionary would ask for.
pub const MEM_LIMIT: u64 = 64 * 1024 * 1024;

/// `lzma-rust2` takes the limit in KiB.
const MEM_LIMIT_KB: u32 = (MEM_LIMIT / 1024) as u32;

#[cfg(test)]
std::thread_local! {
    static FORCE_NO_DECODER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// While this lives, [`XzDecoder::open`] reports a missing decoder on this
/// thread.
#[cfg(test)]
pub struct ForceNoDecoder {
    _priv: (),
}

#[cfg(test)]
impl ForceNoDecoder {
    pub fn arm() -> Self {
        FORCE_NO_DECODER.with(|flag| flag.set(true));
        Self { _priv: () }
    }
}

#[cfg(test)]
impl Drop for ForceNoDecoder {
    fn drop(&mut self) {
        FORCE_NO_DECODER.with(|flag| flag.set(false));
    }
}

fn forced_no_decoder() -> bool {
    #[cfg(test)]
    {
        FORCE_NO_DECODER.with(|flag| flag.get())
    }
    #[cfg(not(test))]
    {
        false
    }
}

/// Why an xz stream was not decoded.
#[derive(Debug, PartialEq, Eq)]
pub enum XzError {
    /// The decoder was turned off for a test.
    NoDecoder,
}

impl std::fmt::Display for XzError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoDecoder => write!(f, "xz decoder is not available"),
        }
    }
}

/// `lzma-rust2` reports a dictionary or decoder past the cap as
/// [`std::io::ErrorKind::OutOfMemory`], and the xz reader also uses the
/// exact text `needed memory too big for mem_limit_kb`.
fn memory_cap_error(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::OutOfMemory
        || err
            .to_string()
            .contains("needed memory too big for mem_limit_kb")
}

/// An xz stream.
pub struct XzDecoder<R: Read> {
    inner: lzma_rust2::XzReader<R>,
}

impl<R: Read> XzDecoder<R> {
    /// Open `inner` with [`MEM_LIMIT`]. Concatenated streams stay on, so a
    /// file of more than one xz member still decodes.
    pub fn open(inner: R) -> Result<Self, XzError> {
        if forced_no_decoder() {
            return Err(XzError::NoDecoder);
        }
        Ok(Self {
            inner: lzma_rust2::XzReader::new_mem_limit(inner, true, MEM_LIMIT_KB),
        })
    }
}

impl<R: Read> Read for XzDecoder<R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(out).map_err(|err| {
            if memory_cap_error(&err) {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("xz memory limit: {err}"),
                )
            } else {
                err
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fixture_xz_stream_decodes_on_every_platform() {
        let packed = include_bytes!("../tests/fixtures/hi.xz");
        let mut dec = XzDecoder::open(&packed[..]).unwrap();
        let mut out = Vec::new();
        dec.read_to_end(&mut out).unwrap();
        assert_eq!(out, b"hi");
    }

    #[test]
    fn a_dictionary_past_the_memory_cap_is_refused() {
        let packed = include_bytes!("../tests/fixtures/dict256m.tar.xz");
        let mut dec = XzDecoder::open(&packed[..]).unwrap();
        let mut out = Vec::new();
        let err = dec.read_to_end(&mut out).unwrap_err();
        let text = err.to_string().to_ascii_lowercase();
        assert!(text.contains("memory") || text.contains("mem"), "{err}");
    }

    #[test]
    fn only_an_out_of_memory_or_the_cap_message_is_a_memory_limit() {
        let cap = std::io::Error::new(
            std::io::ErrorKind::OutOfMemory,
            "dictionary allocation too large",
        );
        assert!(memory_cap_error(&cap));
        let exact = std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "needed memory too big for mem_limit_kb",
        );
        assert!(memory_cap_error(&exact));
        let other = std::io::Error::new(std::io::ErrorKind::InvalidData, "remember the member");
        assert!(!memory_cap_error(&other));
    }

    #[test]
    fn force_no_decoder_still_reports_no_decoder() {
        let _guard = ForceNoDecoder::arm();
        let packed = include_bytes!("../tests/fixtures/hi.xz");
        match XzDecoder::open(&packed[..]) {
            Err(err) => assert_eq!(err, XzError::NoDecoder),
            Ok(_) => panic!("the forced-missing decoder opened a stream"),
        }
    }
}
