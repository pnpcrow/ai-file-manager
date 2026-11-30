//! xz through the system `liblzma.so.5`, opened while the program runs.
//!
//! FFmpeg's `.tar.xz` unpack and the archive preview share this decoder.
//! No xz crate is linked. A missing library is [`XzError::NoDecoder`].
//! Windows does not open `liblzma`; preview stays on that error.

use std::io::Read;

/// Decoder memory for the pinned FFmpeg archive. `xz -lvv` on that file
/// reports 9 MiB for its 8 MiB dictionary. 64 MiB is the headroom above
/// that, and it is far below the ~256 MiB a hostile dictionary would ask for.
pub const MEM_LIMIT: u64 = 64 * 1024 * 1024;

const INPUT: usize = 64 * 1024;

#[cfg(test)]
std::thread_local! {
    static FORCE_NO_DECODER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// While this lives, [`XzDecoder::open`] reports a missing decoder on this
/// thread, even when `liblzma.so.5` is installed.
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
    /// `liblzma.so.5` is not there, or this platform does not open it.
    NoDecoder,
    /// A stream liblzma refused. Only produced where liblzma is opened.
    #[cfg_attr(not(unix), allow(dead_code))]
    Broken(String),
}

impl std::fmt::Display for XzError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoDecoder => write!(f, "liblzma.so.5 is not installed"),
            Self::Broken(msg) => write!(f, "{msg}"),
        }
    }
}

#[cfg(unix)]
type LzmaCode = unsafe extern "C" fn(*mut LzmaStream, u32) -> u32;
#[cfg(unix)]
type LzmaEnd = unsafe extern "C" fn(*mut LzmaStream);
#[cfg(unix)]
type LzmaStreamDecoder = unsafe extern "C" fn(*mut LzmaStream, u64, u32) -> u32;

#[cfg(unix)]
#[repr(C)]
struct LzmaStream {
    next_in: *const u8,
    avail_in: usize,
    total_in: u64,
    next_out: *mut u8,
    avail_out: usize,
    total_out: u64,
    allocator: *mut libc::c_void,
    internal: *mut libc::c_void,
    reserved_ptr1: *mut libc::c_void,
    reserved_ptr2: *mut libc::c_void,
    reserved_ptr3: *mut libc::c_void,
    reserved_ptr4: *mut libc::c_void,
    reserved_int1: u64,
    reserved_int2: u64,
    reserved_int3: usize,
    reserved_int4: usize,
    reserved_enum1: u32,
    reserved_enum2: u32,
}

/// An xz stream. Drop ends the liblzma stream and closes the library.
pub struct XzDecoder<R: Read> {
    #[cfg(unix)]
    inner: R,
    #[cfg(unix)]
    stream: LzmaStream,
    #[cfg(unix)]
    code: LzmaCode,
    #[cfg(unix)]
    end: LzmaEnd,
    #[cfg(unix)]
    library: *mut libc::c_void,
    #[cfg(unix)]
    input: Vec<u8>,
    #[cfg(unix)]
    in_pos: usize,
    #[cfg(unix)]
    in_len: usize,
    #[cfg(unix)]
    eof: bool,
    #[cfg(unix)]
    finished: bool,
    #[cfg(not(unix))]
    _inner: std::marker::PhantomData<R>,
}

impl<R: Read> XzDecoder<R> {
    /// Open `inner` with [`MEM_LIMIT`]. `LZMA_CONCATENATED` is on, so a
    /// stream of more than one xz member still decodes.
    pub fn open(inner: R) -> Result<Self, XzError> {
        if forced_no_decoder() {
            return Err(XzError::NoDecoder);
        }
        #[cfg(not(unix))]
        {
            // The same caps as the Linux decoder. This platform does not open
            // liblzma, so the preview stays on "no decoder".
            let _ = (inner, MEM_LIMIT, INPUT);
            Err(XzError::NoDecoder)
        }
        #[cfg(unix)]
        {
            if std::mem::size_of::<LzmaStream>() != 136 {
                return Err(XzError::Broken("liblzma ABI does not match".into()));
            }
            // Before the decoder, so a later panic cannot skip `lzma_end`.
            let input = vec![0u8; INPUT];
            unsafe {
                // SAFETY: `liblzma.so.5` is opened by SONAME. `RTLD_LAZY`
                // resolves symbols on use. A null handle means it is not
                // installed, and liblzma has not allocated a stream.
                let library = libc::dlopen(c"liblzma.so.5".as_ptr(), libc::RTLD_LAZY);
                if library.is_null() {
                    return Err(XzError::NoDecoder);
                }
                // SAFETY: the C names are `lzma_stream_decoder`, `lzma_code`,
                // and `lzma_end`. A null result is a missing symbol. The
                // handle is closed on that path, and no stream exists yet.
                let decoder = libc::dlsym(library, c"lzma_stream_decoder".as_ptr());
                let code = libc::dlsym(library, c"lzma_code".as_ptr());
                let end = libc::dlsym(library, c"lzma_end".as_ptr());
                if decoder.is_null() || code.is_null() || end.is_null() {
                    libc::dlclose(library);
                    return Err(XzError::Broken("liblzma.so.5 is missing a symbol".into()));
                }
                // SAFETY: each symbol was non-null. The C types are
                // `lzma_ret lzma_stream_decoder(lzma_stream *, uint64_t, uint32_t)`,
                // `lzma_ret lzma_code(lzma_stream *, lzma_action)`, and
                // `void lzma_end(lzma_stream *)`. `LzmaStream` is 136 bytes,
                // which was checked above and is the x86_64 layout of
                // `lzma_stream`.
                let decoder: LzmaStreamDecoder = std::mem::transmute(decoder);
                let code: LzmaCode = std::mem::transmute(code);
                let end: LzmaEnd = std::mem::transmute(end);
                // SAFETY: a zeroed `lzma_stream` is the documented
                // `LZMA_STREAM_INIT`. The flags word `0x08` is
                // `LZMA_CONCATENATED`. On failure, `lzma_end` frees anything
                // the call allocated, then the library is closed. The memory
                // cap is `MEM_LIMIT`, not "unlimited".
                let mut stream = std::mem::zeroed::<LzmaStream>();
                let ret = decoder(&mut stream, MEM_LIMIT, 0x08);
                if ret != 0 {
                    end(&mut stream);
                    libc::dlclose(library);
                    return Err(XzError::Broken(format!(
                        "liblzma refused the stream ({ret})"
                    )));
                }
                // The stream is live. `input` is already allocated, so this
                // move does not allocate between success and the `Drop` that
                // calls `lzma_end`.
                Ok(Self {
                    inner,
                    stream,
                    code,
                    end,
                    library,
                    input,
                    in_pos: 0,
                    in_len: 0,
                    eof: false,
                    finished: false,
                })
            }
        }
    }
}

#[cfg(unix)]
impl<R: Read> Read for XzDecoder<R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if out.is_empty() || self.finished {
            return Ok(0);
        }
        loop {
            if self.in_pos >= self.in_len && !self.eof {
                let n = self.inner.read(&mut self.input)?;
                self.in_pos = 0;
                self.in_len = n;
                if n == 0 {
                    self.eof = true;
                }
            }
            let action = if self.eof { 3 } else { 0 }; // LZMA_FINISH or LZMA_RUN
            let produced = unsafe {
                // SAFETY: `code` is `lzma_code`. `next_in` points into
                // `input`, which this value owns and which outlives the call.
                // `next_out` points at the caller's `out` buffer, which is
                // valid for the call. `action` is `LZMA_RUN` (0) or
                // `LZMA_FINISH` (3).
                self.stream.next_in = self.input[self.in_pos..self.in_len].as_ptr();
                self.stream.avail_in = self.in_len - self.in_pos;
                self.stream.next_out = out.as_mut_ptr();
                self.stream.avail_out = out.len();
                let before_in = self.stream.avail_in;
                let before_out = self.stream.avail_out;
                let ret = (self.code)(&mut self.stream, action);
                self.in_pos += before_in - self.stream.avail_in;
                let produced = before_out - self.stream.avail_out;
                match ret {
                    0 | 2 | 3 | 4 => produced,
                    1 => {
                        self.finished = true;
                        produced
                    }
                    // LZMA_MEMLIMIT_ERROR. The dictionary does not fit the cap.
                    6 => {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            "liblzma memory limit",
                        ));
                    }
                    other => {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            format!("liblzma failed ({other})"),
                        ));
                    }
                }
            };
            if produced > 0 || self.finished {
                return Ok(produced);
            }
            if self.eof && self.in_pos >= self.in_len {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "xz stream ended early",
                ));
            }
        }
    }
}

#[cfg(not(unix))]
impl<R: Read> Read for XzDecoder<R> {
    fn read(&mut self, _out: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "liblzma.so.5 is not installed",
        ))
    }
}

#[cfg(unix)]
impl<R: Read> Drop for XzDecoder<R> {
    fn drop(&mut self) {
        unsafe {
            // SAFETY: `end` is `lzma_end` for the stream `open` created, and
            // `library` is that `dlopen` handle. `Drop` runs once.
            (self.end)(&mut self.stream);
            libc::dlclose(self.library);
        }
    }
}
