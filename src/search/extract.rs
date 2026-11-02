//! Text of the files search reads: plain text and Markdown, PDF and docx.
//!
//! Limits (PR 11): text files up to [`MAX_TEXT_BYTES`], PDF and docx up to
//! [`MAX_DOC_BYTES`], and at most [`MAX_CHARS`] characters kept per file. PDF and
//! docx are read in a child process (see [`super::worker`]): one that crashes, runs
//! out of memory or takes longer than [`PDF_TIMEOUT`] gives an error, and the file is
//! still found by name. A PDF whose compressed streams unpack to more than
//! [`MAX_PDF_UNPACKED_BYTES`], or that draws too much, is refused before reading.

use std::cell::Cell;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::time::Duration;

/// Characters kept per file (about 100 pages of text).
pub const MAX_CHARS: usize = 200_000;
/// Largest plain-text or Markdown file read.
pub const MAX_TEXT_BYTES: u64 = 10 * 1024 * 1024;
/// Largest PDF or docx file read.
pub const MAX_DOC_BYTES: u64 = 50 * 1024 * 1024;
/// Most bytes read out of a docx's `word/document.xml` (guards against zip bombs).
pub const MAX_DOCX_XML_BYTES: u64 = 64 * 1024 * 1024;
/// Most bytes the packed streams of one PDF may unpack to, all together, counting
/// every filter layer (FlateDecode, LZWDecode, ASCII85Decode). The PDF reader unpacks
/// them with no limit, and running out of memory ends the app rather than the
/// reading thread, so this is counted first. Encrypted PDFs, whose streams cannot be
/// counted before they are decrypted, are not read.
pub const MAX_PDF_UNPACKED_BYTES: u64 = 128 * 1024 * 1024;
/// Longest reading a single PDF or docx may take, child process included.
pub const PDF_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Pdf,
    Docx,
}

/// Bumped when extraction changes, so files are read again.
pub const EXTRACTOR_VERSION: u32 = 3;

/// The kind of file search reads the text of, by extension.
pub fn kind_of(path: &Path) -> Option<Kind> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "txt" | "md" | "markdown" => Some(Kind::Text),
        "pdf" => Some(Kind::Pdf),
        "docx" => Some(Kind::Docx),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ExtractError {
    TooLarge(u64),
    Io(String),
    Unreadable(String),
    TimedOut,
    /// The PDF's compressed streams unpack to more than this many bytes.
    UnpacksTooLarge(u64),
    /// The child process that reads PDF and docx text could not be started: says
    /// nothing about the file, so it is read again later.
    NoReader(String),
    /// The system ran out of open files: says nothing about the file either, so it
    /// is read again later.
    NoHandles(String),
}

impl std::fmt::Display for ExtractError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExtractError::TooLarge(n) => write!(f, "file too large ({n} bytes)"),
            ExtractError::Io(e) => write!(f, "cannot read: {e}"),
            ExtractError::Unreadable(e) => write!(f, "cannot read the text: {e}"),
            ExtractError::TimedOut => write!(f, "reading the text took too long"),
            ExtractError::UnpacksTooLarge(n) => {
                write!(f, "the file unpacks to more than {n} bytes")
            }
            ExtractError::NoReader(e) => write!(f, "cannot start the reader: {e}"),
            ExtractError::NoHandles(e) => write!(f, "too many files open: {e}"),
        }
    }
}

/// The error for `e`, met opening or reading a file: [`ExtractError::NoHandles`] when
/// the process or the system has too many files open, else [`ExtractError::Io`].
pub fn io_error(e: &std::io::Error) -> ExtractError {
    #[cfg(unix)]
    let out = matches!(e.raw_os_error(), Some(libc::EMFILE | libc::ENFILE));
    #[cfg(windows)]
    let out =
        e.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_TOO_MANY_OPEN_FILES as i32);
    #[cfg(not(any(unix, windows)))]
    let out = false;
    if out {
        ExtractError::NoHandles(e.to_string())
    } else {
        ExtractError::Io(e.to_string())
    }
}

/// The text of `path`, at most [`MAX_CHARS`] characters. `None` for kinds search does
/// not read.
pub fn extract(path: &Path) -> Option<Result<String, ExtractError>> {
    let kind = kind_of(path)?;
    Some(
        fs::File::open(path)
            .map_err(|e| io_error(&e))
            .and_then(|f| extract_kind(f, kind)),
    )
}

/// The text of `file`, an open file named `path` (which gives its kind); for a caller
/// that checked the file it opened.
pub fn extract_file(file: fs::File, path: &Path) -> Option<Result<String, ExtractError>> {
    start_file(file, path).map(Reading::finish)
}

/// Reading a file's text: done, or left to a child process that may take a while.
pub enum Reading {
    Done(Result<String, ExtractError>),
    InChild(ChildRead),
}

impl Reading {
    /// The text, waiting for the child process when there is one.
    pub fn finish(self) -> Result<String, ExtractError> {
        match self {
            Reading::Done(r) => r,
            Reading::InChild(c) => c.run(),
        }
    }
}

/// A PDF or docx read, to be done in a child process by [`ChildRead::run`].
pub struct ChildRead {
    kind: Kind,
    bytes: Vec<u8>,
}

impl ChildRead {
    /// Reads the text in a child process: waits up to [`PDF_TIMEOUT`].
    pub fn run(self) -> Result<String, ExtractError> {
        self.run_until(&std::sync::atomic::AtomicBool::new(false))
    }

    /// Like [`run`](Self::run), but setting `stop` kills the child at once.
    pub fn run_until(self, stop: &std::sync::atomic::AtomicBool) -> Result<String, ExtractError> {
        let timeout = timeout_for(&self.bytes);
        super::worker::read_in_child(self.kind, self.bytes, timeout, stop)
    }
}

/// Starts reading `file`, an open file named `path` (which gives its kind): a text
/// file is read now; a PDF or docx is loaded and left for a child process.
pub fn start_file(file: fs::File, path: &Path) -> Option<Reading> {
    let kind = kind_of(path)?;
    Some(start_kind(file, kind))
}

fn extract_kind(file: fs::File, kind: Kind) -> Result<String, ExtractError> {
    start_kind(file, kind).finish()
}

fn start_kind(file: fs::File, kind: Kind) -> Reading {
    match load(file, kind) {
        Err(e) => Reading::Done(Err(e)),
        Ok(bytes) => match kind {
            Kind::Text => Reading::Done(Ok(cap_chars(decode_text(&bytes), MAX_CHARS))),
            Kind::Pdf | Kind::Docx => Reading::InChild(ChildRead { kind, bytes }),
        },
    }
}

/// The bytes of `file`, within the size limit for its kind.
fn load(file: fs::File, kind: Kind) -> Result<Vec<u8>, ExtractError> {
    let limit = match kind {
        Kind::Text => MAX_TEXT_BYTES,
        Kind::Pdf | Kind::Docx => MAX_DOC_BYTES,
    };
    let len = file.metadata().map_err(|e| io_error(&e))?.len();
    if len > limit {
        return Err(ExtractError::TooLarge(len));
    }
    read_at_most(file, limit)
}

/// [`PDF_TIMEOUT`]; tests stand in for a reader that hangs with a short one.
fn timeout_for(_bytes: &[u8]) -> Duration {
    #[cfg(test)]
    if _bytes.starts_with(b"%TEST-") {
        return Duration::from_secs(2);
    }
    PDF_TIMEOUT
}

/// The text of a PDF or docx, at most [`MAX_CHARS`] characters, read in this process:
/// what the child process runs (see [`super::worker`]).
pub(crate) fn read_document(kind: Kind, bytes: Vec<u8>) -> Result<String, ExtractError> {
    let text = match kind {
        Kind::Text => decode_text(&bytes),
        Kind::Pdf => pdf_text(bytes)?,
        Kind::Docx => docx_text(&bytes)?,
    };
    Ok(cap_chars(text, MAX_CHARS))
}

fn read_at_most(f: fs::File, limit: u64) -> Result<Vec<u8>, ExtractError> {
    let mut bytes = Vec::new();
    f.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| io_error(&e))?;
    if bytes.len() as u64 > limit {
        return Err(ExtractError::TooLarge(bytes.len() as u64));
    }
    Ok(bytes)
}

/// UTF-8 (with or without a BOM), UTF-16 with a BOM, or else the Korean legacy
/// encoding (CP949), which Windows Notepad wrote by default.
pub fn decode_text(bytes: &[u8]) -> String {
    if let Some((enc, bom)) = encoding_rs::Encoding::for_bom(bytes) {
        return enc
            .decode_without_bom_handling(&bytes[bom..])
            .0
            .into_owned();
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => encoding_rs::EUC_KR
            .decode_without_bom_handling(bytes)
            .0
            .into_owned(),
    }
}

/// `text` cut to at most `max` characters.
pub fn cap_chars(mut text: String, max: usize) -> String {
    if let Some((at, _)) = text.char_indices().nth(max) {
        text.truncate(at);
    }
    text
}

/// Counts the bytes it passes on, into a total shared by every layer.
struct Counted<'a, R> {
    inner: R,
    total: &'a Cell<u64>,
}

impl<R: Read> Read for Counted<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.total.set(self.total.get() + n as u64);
        Ok(n)
    }
}

/// A filter the PDF reader (lopdf 0.42, through pdf-extract) unpacks. It stops at the
/// first filter of a stream's `/Filter` list that is not one of these, so those
/// cannot make the stream bigger.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum PdfFilter {
    Flate,
    Lzw,
    Ascii85,
}

/// The filters of a stream, as the reader applies them: the decodable start of the
/// list, plus the LZW `/EarlyChange` setting and the predictor row length.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct PdfChain {
    filters: Vec<PdfFilter>,
    early_change: bool,
    /// Bytes in a row of the PNG predictor the reader undoes after each Flate and LZW
    /// layer; 0 when there is none.
    row: u64,
}

/// Why a PDF's unpacked size cannot be counted; such a PDF is not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Uncountable {
    Encrypted,
    TooComplex,
}

/// Most filters in one stream's chain counted.
const MAX_PDF_FILTERS: usize = 8;
/// Deepest nesting of arrays and dictionaries parsed.
const MAX_PDF_DEPTH: u32 = 32;
/// Longest PNG predictor row allowed. The reader sets up two rows before it reads any
/// data, so a few bytes asking for huge rows would take gigabytes; real rows are far
/// shorter (a 100,000-pixel-wide 16-bit RGBA image has 800 KB rows).
const MAX_PDF_ROW_BYTES: u64 = 4 * 1024 * 1024;
/// Parsing work allowed, in bytes stepped over per byte of the file.
const PDF_PARSE_WORK_PER_BYTE: u64 = 64;

/// A PDF value, only as far as the counting needs it.
#[derive(Debug)]
enum PdfValue {
    Name(Vec<u8>),
    Array(Vec<PdfValue>),
    Dict(Vec<(Vec<u8>, PdfValue)>),
    Int(i64),
    Other,
}

impl PdfValue {
    /// The value of `key`; the last one when the key is repeated, as the reader keeps.
    fn get(&self, key: &[u8]) -> Option<&PdfValue> {
        match self {
            PdfValue::Dict(d) => d.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
}

/// PDF syntax read the way lopdf 0.42 reads it, with a budget of steps.
struct PdfParser<'a> {
    b: &'a [u8],
    i: usize,
    work: &'a Cell<u64>,
    budget: u64,
    encrypted: bool,
}

/// The parse failed (not PDF syntax here) or ran out of budget or depth.
#[derive(Debug, PartialEq, Eq)]
enum ParseStop {
    NotSyntax,
    Limit,
}

fn pdf_white(c: u8) -> bool {
    matches!(c, b' ' | b'\t' | b'\r' | b'\n' | 0x0C | 0)
}

fn pdf_delimiter(c: u8) -> bool {
    matches!(
        c,
        b'(' | b')' | b'<' | b'>' | b'[' | b']' | b'{' | b'}' | b'/' | b'%'
    )
}

impl PdfParser<'_> {
    fn step(&mut self) -> Result<(), ParseStop> {
        self.work.set(self.work.get() + 1);
        if self.work.get() > self.budget {
            return Err(ParseStop::Limit);
        }
        self.i += 1;
        Ok(())
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    /// White space and comments; a comment must end with an end of line.
    fn space(&mut self) -> Result<(), ParseStop> {
        while let Some(c) = self.peek() {
            if pdf_white(c) {
                self.step()?;
            } else if c == b'%' {
                loop {
                    match self.peek() {
                        None => return Err(ParseStop::NotSyntax),
                        Some(b'\r' | b'\n') => break,
                        Some(_) => self.step()?,
                    }
                }
            } else {
                break;
            }
        }
        Ok(())
    }

    fn name(&mut self) -> Result<Vec<u8>, ParseStop> {
        self.step()?; // the '/'
        let mut name = Vec::new();
        while let Some(c) = self.peek() {
            if pdf_white(c) || pdf_delimiter(c) {
                break;
            }
            self.step()?;
            let hex = |c: u8| (c as char).to_digit(16);
            if c == b'#' {
                let hi = self.peek().and_then(hex);
                let lo = self.b.get(self.i + 1).copied().and_then(hex);
                if let (Some(hi), Some(lo)) = (hi, lo) {
                    self.step()?;
                    self.step()?;
                    name.push((hi * 16 + lo) as u8);
                    continue;
                }
            }
            name.push(c);
        }
        Ok(name)
    }

    fn literal_string(&mut self) -> Result<(), ParseStop> {
        self.step()?; // the '('
        let mut open = 1u32;
        loop {
            match self.peek() {
                None => return Err(ParseStop::NotSyntax),
                Some(b'\\') => {
                    self.step()?;
                    if self.peek().is_some() {
                        self.step()?;
                    }
                }
                Some(b'(') => {
                    open += 1;
                    self.step()?;
                }
                Some(b')') => {
                    self.step()?;
                    open -= 1;
                    if open == 0 {
                        return Ok(());
                    }
                }
                Some(_) => self.step()?,
            }
        }
    }

    fn hex_string(&mut self) -> Result<(), ParseStop> {
        self.step()?; // the '<'
        loop {
            match self.peek() {
                Some(b'>') => return self.step(),
                Some(c) if c.is_ascii_hexdigit() || pdf_white(c) => self.step()?,
                _ => return Err(ParseStop::NotSyntax),
            }
        }
    }

    /// A number, or an indirect reference `n g R` (given as [`PdfValue::Other`]).
    fn number(&mut self) -> Result<PdfValue, ParseStop> {
        let start = self.i;
        while matches!(self.peek(), Some(b'0'..=b'9' | b'+' | b'-' | b'.')) {
            self.step()?;
        }
        let text = &self.b[start..self.i];
        if text.is_empty() {
            return Err(ParseStop::NotSyntax);
        }
        let int = std::str::from_utf8(text).ok().and_then(|t| t.parse().ok());
        // `n g R`: look ahead without moving on when it is not one.
        if let Some(n) = int {
            let back = self.i;
            if self.space().is_ok() && matches!(self.peek(), Some(b'0'..=b'9')) {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.step()?;
                }
                if self.space().is_ok() && self.peek() == Some(b'R') {
                    let after = self.b.get(self.i + 1).copied();
                    if after.is_none_or(|c| pdf_white(c) || pdf_delimiter(c)) {
                        self.step()?;
                        return Ok(PdfValue::Other);
                    }
                }
            }
            self.i = back;
            return Ok(PdfValue::Int(n));
        }
        Ok(PdfValue::Other)
    }

    fn value(&mut self, depth: u32) -> Result<PdfValue, ParseStop> {
        if depth > MAX_PDF_DEPTH {
            return Err(ParseStop::Limit);
        }
        match self.peek() {
            Some(b'/') => Ok(PdfValue::Name(self.name()?)),
            Some(b'<') if self.b.get(self.i + 1) == Some(&b'<') => self.dict(depth + 1),
            Some(b'<') => self.hex_string().map(|()| PdfValue::Other),
            Some(b'(') => self.literal_string().map(|()| PdfValue::Other),
            Some(b'[') => {
                self.step()?;
                let mut items = Vec::new();
                loop {
                    self.space()?;
                    if self.peek() == Some(b']') {
                        self.step()?;
                        return Ok(PdfValue::Array(items));
                    }
                    items.push(self.value(depth + 1)?);
                }
            }
            Some(b'0'..=b'9' | b'+' | b'-' | b'.') => self.number(),
            Some(c) if c.is_ascii_alphabetic() => {
                // true, false, null, and other keywords.
                while matches!(self.peek(), Some(c) if c.is_ascii_alphabetic()) {
                    self.step()?;
                }
                Ok(PdfValue::Other)
            }
            _ => Err(ParseStop::NotSyntax),
        }
    }

    /// A dictionary starting at `<<`.
    fn dict(&mut self, depth: u32) -> Result<PdfValue, ParseStop> {
        if depth > MAX_PDF_DEPTH {
            return Err(ParseStop::Limit);
        }
        self.step()?;
        self.step()?;
        let mut entries = Vec::new();
        loop {
            self.space()?;
            match self.peek() {
                Some(b'>') if self.b.get(self.i + 1) == Some(&b'>') => {
                    self.step()?;
                    self.step()?;
                    return Ok(PdfValue::Dict(entries));
                }
                Some(b'/') => {
                    let key = self.name()?;
                    self.space()?;
                    let value = self.value(depth)?;
                    if key == b"Encrypt" {
                        self.encrypted = true;
                    }
                    entries.push((key, value));
                }
                _ => return Err(ParseStop::NotSyntax),
            }
        }
    }
}

/// The chain a stream dictionary asks for, as `Stream::filters` and
/// `decompressed_content` in lopdf 0.42 read it, with `/EarlyChange` and the PNG
/// predictor (`/Predictor` 10 to 15, `/Columns`, `/Colors`, `/BitsPerComponent`) from
/// the `/DecodeParms` dictionary. `None` when `/Filter` is neither a name nor an array
/// of names (a reference, say): the reader would not unpack it, but it is not counted
/// on that, and the PDF is not read. `None` too when a predictor row is longer than
/// [`MAX_PDF_ROW_BYTES`].
fn pdf_chain(dict: &PdfValue) -> Option<PdfChain> {
    let names: Vec<&[u8]> = match dict.get(b"Filter") {
        None => Vec::new(),
        Some(PdfValue::Name(n)) => vec![n],
        Some(PdfValue::Array(items)) => items
            .iter()
            .map(|v| match v {
                PdfValue::Name(n) => Some(n.as_slice()),
                _ => None,
            })
            .collect::<Option<_>>()?,
        Some(_) => return None,
    };
    let filters = names
        .iter()
        .map_while(|n| match *n {
            b"FlateDecode" => Some(PdfFilter::Flate),
            b"LZWDecode" => Some(PdfFilter::Lzw),
            b"ASCII85Decode" => Some(PdfFilter::Ascii85),
            _ => None,
        })
        .collect();
    let params = dict.get(b"DecodeParms");
    let int = |key: &[u8]| match params.and_then(|p| p.get(key)) {
        Some(PdfValue::Int(n)) => Some(*n),
        _ => None,
    };
    let early_change = int(b"EarlyChange").is_none_or(|n| n != 0);
    // As `decompress_predictor`: other predictors, TIFF's 2 among them, are ignored.
    let row = if (10..=15).contains(&int(b"Predictor").unwrap_or(1)) {
        let columns = int(b"Columns").unwrap_or(1).max(1) as u64;
        let colors = int(b"Colors").unwrap_or(1).max(1) as u64;
        let bits = int(b"BitsPerComponent").unwrap_or(8).max(8) as u64;
        let row = (colors.checked_mul(bits)? / 8).checked_mul(columns)?;
        if row > MAX_PDF_ROW_BYTES {
            return None;
        }
        row
    } else {
        0
    };
    Some(PdfChain {
        filters,
        early_change,
        row,
    })
}

/// Every stream of a PDF: where its data starts and the chains its dictionary may
/// ask for. Each `<<` in the file is tried as the start of a stream dictionary, so a
/// dictionary hidden in a string or a comment of another is found too, and a stream
/// with more than one reading counts each reading.
fn pdf_streams(bytes: &[u8]) -> Result<Vec<(usize, Vec<PdfChain>)>, Uncountable> {
    let work = Cell::new(0u64);
    let budget = (bytes.len() as u64 + 1) * PDF_PARSE_WORK_PER_BYTE;
    let mut streams: std::collections::BTreeMap<usize, Vec<PdfChain>> = Default::default();
    let mut encrypted = false;
    // The reader takes `/Encrypt` only from a trailer: the dictionary after a
    // `trailer` keyword, or a cross-reference stream's dictionary.
    let mut trailers = std::collections::BTreeSet::new();
    for at in memchr_all(bytes, b"trailer") {
        let mut p = PdfParser {
            b: bytes,
            i: at + 7,
            work: &work,
            budget,
            encrypted: false,
        };
        match p.space() {
            Ok(()) if bytes[p.i..].starts_with(b"<<") => {
                trailers.insert(p.i);
            }
            Ok(()) | Err(ParseStop::NotSyntax) => {}
            Err(ParseStop::Limit) => return Err(Uncountable::TooComplex),
        }
    }
    for at in memchr_all(bytes, b"<<") {
        let mut p = PdfParser {
            b: bytes,
            i: at,
            work: &work,
            budget,
            encrypted: false,
        };
        let dict = match p.dict(1) {
            Ok(d) => d,
            Err(ParseStop::NotSyntax) => continue,
            Err(ParseStop::Limit) => return Err(Uncountable::TooComplex),
        };
        // lopdf: dictionary, space, `stream`, spaces or tabs, end of line.
        let stream = p.space().is_ok() && bytes[p.i..].starts_with(b"stream");
        encrypted |= p.encrypted && (stream || trailers.contains(&at));
        if !stream {
            continue;
        }
        let mut start = p.i + 6;
        while matches!(bytes.get(start), Some(b' ' | b'\t')) {
            start += 1;
        }
        if bytes[start..].starts_with(b"\r\n") {
            start += 2;
        } else if matches!(bytes.get(start), Some(b'\n' | b'\r')) {
            start += 1;
        } else {
            continue;
        }
        let chain = pdf_chain(&dict).ok_or(Uncountable::TooComplex)?;
        if chain.filters.len() > MAX_PDF_FILTERS {
            return Err(Uncountable::TooComplex);
        }
        let chains = streams.entry(start).or_default();
        if !chains.contains(&chain) {
            chains.push(chain);
        }
    }
    if encrypted {
        return Err(Uncountable::Encrypted);
    }
    Ok(streams.into_iter().collect())
}

/// Every place `needle` starts in `hay`.
fn memchr_all<'a>(hay: &'a [u8], needle: &'a [u8]) -> impl Iterator<Item = usize> + 'a {
    hay.windows(needle.len())
        .enumerate()
        .filter(move |(_, w)| *w == needle)
        .map(|(i, _)| i)
}

/// A reader of the output of `filters` applied to `data` in order, each layer's output
/// counted into `total`; twice for a Flate or LZW layer with a predictor, as the
/// reader holds both the layer's output and the rows it undoes the predictor into.
fn pdf_layers<'a>(
    data: &'a [u8],
    filters: &'a [PdfFilter],
    chain: &'a PdfChain,
    total: &'a Cell<u64>,
) -> Box<dyn Read + 'a> {
    let Some((last, upstream)) = filters.split_last() else {
        return Box::new(data);
    };
    let early_change = chain.early_change;
    let input = pdf_layers(data, upstream, chain, total);
    let layer: Box<dyn Read + 'a> = match last {
        PdfFilter::Flate => Box::new(FlateLayer {
            state: FlateState::Zlib(flate2::read::ZlibDecoder::new(input), false),
            reopen: Box::new(move || pdf_layers(data, upstream, chain, total)),
        }),
        PdfFilter::Lzw => Box::new(LzwLayer::new(input, early_change)),
        PdfFilter::Ascii85 => Box::new(Ascii85Layer::new(input)),
    };
    let layer: Box<dyn Read + 'a> = if chain.row > 0 && *last != PdfFilter::Ascii85 {
        Box::new(Counted {
            inner: layer,
            total,
        })
    } else {
        layer
    };
    Box::new(Counted {
        inner: layer,
        total,
    })
}

enum FlateState<'a> {
    /// Unpacking as zlib; whether any byte came out yet.
    Zlib(flate2::read::ZlibDecoder<Box<dyn Read + 'a>>, bool),
    Raw(flate2::read::DeflateDecoder<Box<dyn Read + 'a>>),
    Done,
}

/// FlateDecode as lopdf 0.42 `decompress_zlib` does it: zlib, and when that fails
/// before any output, raw deflate from the third byte. Output before an error is kept.
struct FlateLayer<'a> {
    state: FlateState<'a>,
    reopen: Box<dyn Fn() -> Box<dyn Read + 'a> + 'a>,
}

impl Read for FlateLayer<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            let r = match &mut self.state {
                FlateState::Zlib(z, produced) => match z.read(buf) {
                    Ok(n) => {
                        *produced |= n > 0;
                        Ok(n)
                    }
                    Err(_) if !*produced => {
                        let mut input = (self.reopen)();
                        let mut head = [0u8; 2];
                        if input.read_exact(&mut head).is_err() {
                            self.state = FlateState::Done;
                            return Ok(0);
                        }
                        self.state = FlateState::Raw(flate2::read::DeflateDecoder::new(input));
                        continue;
                    }
                    Err(e) => Err(e),
                },
                FlateState::Raw(d) => d.read(buf),
                FlateState::Done => Ok(0),
            };
            return match r {
                Ok(n) => Ok(n),
                Err(_) => {
                    self.state = FlateState::Done;
                    Ok(0)
                }
            };
        }
    }
}

/// LZWDecode as lopdf 0.42 runs it through weezl 0.1 (MSB first, 8-bit symbols,
/// `/EarlyChange` 1 by default): codes widen from 9 to 12 bits one code early when
/// `early_change`, the table holds 4096 entries, and output before a bad code is kept.
struct LzwLayer<'a> {
    input: Box<dyn Read + 'a>,
    early_change: bool,
    bits: u32,
    nbits: u32,
    size: u32,
    next: u16,
    prev: Option<u16>,
    prefix: Vec<u16>,
    last: Vec<u8>,
    first: Vec<u8>,
    word: Vec<u8>,
    at: usize,
    done: bool,
}

const LZW_CLEAR: u16 = 256;
const LZW_END: u16 = 257;
const LZW_ENTRIES: usize = 4096;

impl<'a> LzwLayer<'a> {
    fn new(input: Box<dyn Read + 'a>, early_change: bool) -> Self {
        let mut l = LzwLayer {
            input: Box::new(std::io::BufReader::new(input)),
            early_change,
            bits: 0,
            nbits: 0,
            size: 9,
            next: 258,
            prev: None,
            prefix: vec![0; LZW_ENTRIES],
            last: (0..LZW_ENTRIES).map(|c| c as u8).collect(),
            first: (0..LZW_ENTRIES).map(|c| c as u8).collect(),
            word: Vec::with_capacity(LZW_ENTRIES),
            at: 0,
            done: false,
        };
        l.reset();
        l
    }

    fn reset(&mut self) {
        self.size = 9;
        self.next = 258;
        self.prev = None;
    }

    fn code(&mut self) -> Option<u16> {
        while self.nbits < self.size {
            let mut b = [0u8; 1];
            match self.input.read(&mut b) {
                Ok(1) => {
                    self.bits = (self.bits << 8) | u32::from(b[0]);
                    self.nbits += 8;
                }
                _ => return None,
            }
        }
        self.nbits -= self.size;
        let code = (self.bits >> self.nbits) & ((1 << self.size) - 1);
        self.bits &= (1 << self.nbits) - 1;
        Some(code as u16)
    }

    /// The word of `code` into `self.word`.
    fn spell(&mut self, mut code: u16) {
        self.word.clear();
        while code > LZW_END {
            self.word.push(self.last[usize::from(code)]);
            code = self.prefix[usize::from(code)];
        }
        self.word.push(code as u8);
        self.word.reverse();
    }

    /// The next word into `self.word`; false at the end or on a bad code.
    fn decode_one(&mut self) -> bool {
        loop {
            let Some(code) = self.code() else {
                return false;
            };
            if code == LZW_CLEAR {
                self.reset();
                continue;
            }
            if code == LZW_END {
                return false;
            }
            let Some(prev) = self.prev else {
                if code >= self.next {
                    return false;
                }
                self.spell(code);
                self.prev = Some(code);
                return true;
            };
            if code > self.next {
                return false;
            }
            if code == self.next {
                self.spell(prev);
                let f = self.first[usize::from(prev)];
                self.word.push(f);
            } else {
                self.spell(code);
            }
            if usize::from(self.next) < LZW_ENTRIES {
                let n = usize::from(self.next);
                self.prefix[n] = prev;
                self.last[n] = self.word[0];
                self.first[n] = self.first[usize::from(prev)];
                let max_code = (1u32 << self.size) - 1;
                if u32::from(self.next) >= max_code - u32::from(self.early_change) && self.size < 12
                {
                    self.size += 1;
                }
                self.next += 1;
            }
            self.prev = Some(code);
            return true;
        }
    }
}

impl Read for LzwLayer<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.at == self.word.len() {
            if self.done || !self.decode_one() {
                self.done = true;
                return Ok(0);
            }
            self.at = 0;
        }
        let n = buf.len().min(self.word.len() - self.at);
        buf[..n].copy_from_slice(&self.word[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// ASCII85Decode as lopdf 0.42 `decode_ascii85` does it: white space skipped, `z`
/// for four zero bytes between groups, a short last group padded, and the end at the
/// first byte outside `!`..`u`. An error (a `z` inside a group, a group past 32 bits)
/// ends the output there.
struct Ascii85Layer<'a> {
    input: std::io::BufReader<Box<dyn Read + 'a>>,
    out: [u8; 4],
    len: usize,
    at: usize,
    done: bool,
}

impl<'a> Ascii85Layer<'a> {
    fn new(input: Box<dyn Read + 'a>) -> Self {
        Ascii85Layer {
            input: std::io::BufReader::new(input),
            out: [0; 4],
            len: 0,
            at: 0,
            done: false,
        }
    }

    /// The next group into `self.out`; false at the end.
    fn group(&mut self) -> bool {
        let mut digits = [0u8; 5];
        let mut count = 0;
        loop {
            let mut b = [0u8; 1];
            let c = match self.input.read(&mut b) {
                Ok(1) => b[0],
                _ => break,
            };
            if c == b'z' {
                if count != 0 {
                    return false;
                }
                self.out = [0; 4];
                self.len = 4;
                return true;
            }
            if c.is_ascii_whitespace() {
                continue;
            }
            if !(b'!'..=b'u').contains(&c) {
                break;
            }
            digits[count] = c - b'!';
            count += 1;
            if count == 5 {
                return self.emit(digits, 4);
            }
        }
        if count == 0 {
            return false;
        }
        for d in &mut digits[count..] {
            *d = b'u' - b'!';
        }
        self.done = true;
        self.emit(digits, count - 1)
    }

    fn emit(&mut self, digits: [u8; 5], len: usize) -> bool {
        let mut v: u32 = 0;
        for d in digits {
            // lopdf checks the multiplication only; the addition wraps (release).
            match v.checked_mul(85) {
                Some(n) => v = n.wrapping_add(u32::from(d)),
                None => return false,
            }
        }
        self.out = v.to_be_bytes();
        self.len = len;
        true
    }
}

impl Read for Ascii85Layer<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while self.at == self.len {
            if self.done || !self.group() {
                self.done = true;
                self.len = 0;
                self.at = 0;
                return Ok(0);
            }
            self.at = 0;
        }
        let n = buf.len().min(self.len - self.at);
        buf[..n].copy_from_slice(&self.out[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// Bytes the streams of a PDF unpack to, counted as they are unpacked and not kept,
/// following each stream's filter chain the way the PDF reader does; every layer of
/// a chain counts, as the reader holds each. Counting stops once past `cap`.
fn pdf_unpacked_size(bytes: &[u8], cap: u64) -> Result<u64, Uncountable> {
    let mut sum = 0u64;
    let mut buf = vec![0u8; 64 * 1024];
    for (start, chains) in pdf_streams(bytes)? {
        let mut most = 0u64;
        for chain in &chains {
            // The two predictor rows of each layer that has them.
            let predicted = chain
                .filters
                .iter()
                .filter(|f| **f != PdfFilter::Ascii85)
                .count() as u64;
            let total = Cell::new(predicted * 2 * chain.row);
            let mut r = pdf_layers(&bytes[start..], &chain.filters, chain, &total);
            while sum + total.get() <= cap {
                match r.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
            drop(r);
            most = most.max(total.get());
        }
        sum += most;
        if sum > cap {
            break;
        }
    }
    Ok(sum)
}

/// PDF text, after checks that refuse what would take too much memory or time.
fn pdf_text(bytes: Vec<u8>) -> Result<String, ExtractError> {
    match pdf_unpacked_size(&bytes, MAX_PDF_UNPACKED_BYTES) {
        Ok(n) if n > MAX_PDF_UNPACKED_BYTES => {
            return Err(ExtractError::UnpacksTooLarge(MAX_PDF_UNPACKED_BYTES));
        }
        Ok(_) => {}
        Err(Uncountable::Encrypted) => {
            return Err(ExtractError::Unreadable("the PDF is encrypted".into()));
        }
        Err(Uncountable::TooComplex) => {
            return Err(ExtractError::Unreadable(
                "the PDF is too complex to check before reading".into(),
            ));
        }
    }
    // As `pdf_extract::extract_text_from_mem`, with the drawing checked first.
    let read = || -> Result<String, String> {
        let doc = pdf_extract::Document::load_mem(&bytes).map_err(|e| e.to_string())?;
        pdf_drawing_fits(&doc)?;
        let mut text = String::new();
        let mut out = pdf_extract::PlainTextOutput::new(&mut text);
        pdf_extract::output_doc(&doc, &mut out).map_err(|e| e.to_string())?;
        Ok(text)
    };
    read().map_err(ExtractError::Unreadable)
}

/// Most `Do` (draw an object) steps the reader may take in a PDF, counted through
/// every object drawn by one drawn.
const MAX_PDF_DRAWS: u64 = 100_000;
/// Deepest nesting of objects drawn by objects drawn: the reader goes one level
/// deeper on its stack each time.
const MAX_PDF_DRAW_DEPTH: usize = 32;
/// Most bytes of drawing instructions the reader may go through, counting an object
/// drawn many times each time: one big object drawn again and again takes time,
/// though not memory.
const MAX_PDF_DRAWN_BYTES: u64 = 4 * MAX_PDF_UNPACKED_BYTES;
/// Most words (numbers, names, operators) in the drawing instructions the reader
/// holds at once, a page's and those of the objects it is drawing. The reader keeps
/// about 120 bytes for each: 6 million is about 720 MB, under the child process's
/// memory limit even while its list grows. (Real slides with 2.5 million words on a
/// page are read.)
const MAX_PDF_WORDS: u64 = 6_000_000;
/// Longest chain of `/Parent` links from a page that the reader follows.
const MAX_PDF_PAGE_DEPTH: usize = 64;

/// What the reader does with one piece of drawing instructions, roughly: its length,
/// the words it parses them into, and the names it may draw (only when it has a
/// `Do`), with how many times each appears.
struct Drawing {
    len: u64,
    words: u64,
    draws: std::collections::HashMap<Vec<u8>, u64>,
}

/// Counts the words in drawing instructions, and the names in them when a `Do` is
/// among them. Strings are not told apart, so words and names in them count too:
/// this counts more than the reader parses, never less.
fn drawing(content: &[u8]) -> Drawing {
    let mut words = 0u64;
    let mut names: std::collections::HashMap<Vec<u8>, u64> = Default::default();
    let mut does = false;
    let mut i = 0;
    while i < content.len() {
        let c = content[i];
        if pdf_white(c) {
            i += 1;
            continue;
        }
        words += 1;
        if c == b'/' {
            let start = i + 1;
            i = start;
            while i < content.len() && !pdf_white(content[i]) && !pdf_delimiter(content[i]) {
                i += 1;
            }
            *names.entry(pdf_name(&content[start..i])).or_default() += 1;
        } else if pdf_delimiter(c) {
            i += 1;
        } else {
            let start = i;
            while i < content.len() && !pdf_white(content[i]) && !pdf_delimiter(content[i]) {
                i += 1;
            }
            // The reader splits glued words, `0Do` or `0-0`, as below.
            let run = &content[start..i];
            let mut j = 0;
            while j < run.len() {
                let len = pdf_word_len(&run[j..]);
                does |= &run[j..j + len] == b"Do";
                j += len;
                // The first word is counted above.
                if j < run.len() {
                    words += 1;
                }
            }
        }
    }
    if !does {
        names.clear();
    }
    Drawing {
        len: content.len() as u64,
        words,
        draws: names,
    }
}

/// Length of the word at the start of `run` (no space or delimiter in it), split as
/// the reader splits: a number (`-1.5`), an operator (`Do`, `T*`) or one other byte.
fn pdf_word_len(run: &[u8]) -> usize {
    let operator = |c: u8| c.is_ascii_alphabetic() || matches!(c, b'*' | b'\'' | b'"');
    let digit = |c: u8| c.is_ascii_digit() || c == b'.';
    match run.first() {
        None => 0,
        Some(b'+' | b'-') => 1 + run[1..].iter().take_while(|&&c| digit(c)).count(),
        Some(&c) if digit(c) => run.iter().take_while(|&&c| digit(c)).count(),
        Some(&c) if operator(c) => run.iter().take_while(|&&c| operator(c)).count(),
        Some(_) => 1,
    }
}

/// A name with its `#xx` escapes undone, as the reader reads it.
fn pdf_name(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let hex = raw
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok());
        match (raw[i], hex.and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'#', Some(b)) => {
                out.push(b);
                i += 3;
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

/// Whether pdf-extract can draw the pages of `doc` without running out of stack,
/// memory or time: it follows `/Parent` links up from each page and draws an object
/// for each `Do` with no limit of its own, so a loop of either would never end and a
/// big object drawn many times would take very long. Walks every page the way the
/// reader will, counting more than it does where unsure.
fn pdf_drawing_fits(doc: &pdf_extract::Document) -> Result<(), String> {
    use pdf_extract::{Dictionary, Object, ObjectId};
    let deref = |o: &'_ Object| -> Option<Object> {
        match o {
            Object::Reference(id) => doc.get_object(*id).ok().cloned(),
            o => Some(o.clone()),
        }
    };
    struct Walk<'a> {
        doc: &'a pdf_extract::Document,
        cache: std::collections::HashMap<ObjectId, std::rc::Rc<Drawing>>,
        draws: u64,
        bytes: u64,
        stack: Vec<ObjectId>,
        words: u64,
    }
    const TOO_COMPLEX: &str = "the PDF draws too much to read";
    impl Walk<'_> {
        fn draw(
            &mut self,
            d: &Drawing,
            resources: &Dictionary,
            times: u64,
            deref: &dyn Fn(&Object) -> Option<Object>,
        ) -> Result<(), String> {
            self.bytes = self.bytes.saturating_add(d.len.saturating_mul(times));
            self.words += d.words;
            if self.bytes > MAX_PDF_DRAWN_BYTES || self.words > MAX_PDF_WORDS {
                return Err(TOO_COMPLEX.into());
            }
            let xobjects = resources
                .get(b"XObject")
                .ok()
                .and_then(deref)
                .and_then(|x| x.as_dict().ok().cloned());
            if let Some(xobjects) = xobjects.filter(|_| !d.draws.is_empty()) {
                for (name, target) in xobjects.iter() {
                    let Some(&n) = d.draws.get(name) else {
                        continue;
                    };
                    let Object::Reference(id) = target else {
                        continue;
                    };
                    let Ok(stream) = self.doc.get_object(*id).and_then(Object::as_stream) else {
                        continue;
                    };
                    if self.stack.contains(id) || self.stack.len() >= MAX_PDF_DRAW_DEPTH {
                        return Err(TOO_COMPLEX.into());
                    }
                    let times = times.saturating_mul(n);
                    self.draws = self.draws.saturating_add(times);
                    if self.draws > MAX_PDF_DRAWS {
                        return Err(TOO_COMPLEX.into());
                    }
                    let inner = match self.cache.get(id) {
                        Some(d) => d.clone(),
                        None => {
                            let content = if stream.filters().is_ok() {
                                stream
                                    .decompressed_content()
                                    .unwrap_or_else(|_| stream.content.clone())
                            } else {
                                stream.content.clone()
                            };
                            let d = std::rc::Rc::new(drawing(&content));
                            self.cache.insert(*id, d.clone());
                            d
                        }
                    };
                    let own = stream
                        .dict
                        .get(b"Resources")
                        .ok()
                        .and_then(deref)
                        .and_then(|r| r.as_dict().ok().cloned());
                    self.stack.push(*id);
                    self.draw(&inner, own.as_ref().unwrap_or(resources), times, deref)?;
                    self.stack.pop();
                }
            }
            self.words -= d.words;
            Ok(())
        }
    }
    let mut walk = Walk {
        doc,
        cache: Default::default(),
        draws: 0,
        bytes: 0,
        stack: Vec::new(),
        words: 0,
    };
    let empty = Dictionary::new();
    for (_, page) in doc.get_pages() {
        // Up the `/Parent` links, as the reader looks for `/Resources` and `/MediaBox`.
        let mut seen = vec![page];
        let mut resources = None;
        let mut at = doc.get_dictionary(page).ok();
        while let Some(dict) = at {
            if resources.is_none() {
                resources = dict
                    .get(b"Resources")
                    .ok()
                    .and_then(deref)
                    .and_then(|r| r.as_dict().ok().cloned());
            }
            let parent = dict.get(b"Parent").and_then(Object::as_reference).ok();
            if let Some(id) = parent {
                if seen.contains(&id) || seen.len() > MAX_PDF_PAGE_DEPTH {
                    return Err("the PDF's pages link in a loop".into());
                }
                seen.push(id);
            }
            at = parent.and_then(|id| doc.get_dictionary(id).ok());
        }
        let Ok(content) = doc.get_page_content(page) else {
            continue;
        };
        let d = drawing(&content);
        drop(content);
        walk.draw(&d, resources.as_ref().unwrap_or(&empty), 1, &deref)?;
    }
    Ok(())
}

/// The text of a docx: `w:t` runs, with tabs, line breaks and a line per paragraph.
pub fn docx_text(bytes: &[u8]) -> Result<String, ExtractError> {
    let bad = |e: &dyn std::fmt::Display| ExtractError::Unreadable(e.to_string());
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| bad(&e))?;
    let entry = zip.by_name("word/document.xml").map_err(|e| bad(&e))?;
    let mut xml = Vec::new();
    entry
        .take(MAX_DOCX_XML_BYTES + 1)
        .read_to_end(&mut xml)
        .map_err(|e| bad(&e))?;
    if xml.len() as u64 > MAX_DOCX_XML_BYTES {
        return Err(ExtractError::TooLarge(xml.len() as u64));
    }
    docx_xml_text(&xml).map_err(|e| bad(&e))
}

fn docx_xml_text(xml: &[u8]) -> Result<String, quick_xml::Error> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_reader(xml);
    let mut buf = Vec::new();
    let mut out = String::new();
    let mut in_text = false;
    loop {
        match reader.read_event_into(&mut buf)? {
            Event::Start(e) if e.name().as_ref() == b"w:t" => in_text = true,
            Event::End(e) => match e.name().as_ref() {
                b"w:t" => in_text = false,
                b"w:p" => out.push('\n'),
                _ => {}
            },
            Event::Empty(e) => match e.name().as_ref() {
                b"w:tab" => out.push('\t'),
                b"w:br" | b"w:cr" => out.push('\n'),
                b"w:p" => out.push('\n'),
                _ => {}
            },
            Event::Text(t) if in_text => out.push_str(&t.decode().unwrap_or_default()),
            Event::GeneralRef(r) if in_text => {
                if let Ok(Some(c)) = r.resolve_char_ref() {
                    out.push(c);
                } else {
                    match r.decode().unwrap_or_default().as_ref() {
                        "amp" => out.push('&'),
                        "lt" => out.push('<'),
                        "gt" => out.push('>'),
                        "quot" => out.push('"'),
                        "apos" => out.push('\''),
                        _ => {}
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
        if out.len() > MAX_CHARS * 4 {
            break;
        }
        buf.clear();
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    /// Too many open files is told apart from other errors on each system.
    #[test]
    fn too_many_open_files_is_its_own_error() {
        use std::io::Error;
        #[cfg(unix)]
        let codes = [libc::EMFILE, libc::ENFILE];
        #[cfg(windows)]
        let codes = [windows_sys::Win32::Foundation::ERROR_TOO_MANY_OPEN_FILES as i32];
        for code in codes {
            let e = io_error(&Error::from_raw_os_error(code));
            assert!(matches!(e, ExtractError::NoHandles(_)), "{e:?}");
        }
        let e = io_error(&Error::from(std::io::ErrorKind::PermissionDenied));
        assert!(matches!(e, ExtractError::Io(_)), "{e:?}");
    }

    use super::*;
    use std::io::Write;

    fn docx(document_xml: &str) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        w.start_file("word/document.xml", opts).unwrap();
        w.write_all(document_xml.as_bytes()).unwrap();
        w.finish().unwrap().into_inner()
    }

    #[test]
    fn kinds_by_extension() {
        assert_eq!(kind_of(Path::new("a/메모.TXT")), Some(Kind::Text));
        assert_eq!(kind_of(Path::new("readme.md")), Some(Kind::Text));
        assert_eq!(kind_of(Path::new("x.Pdf")), Some(Kind::Pdf));
        assert_eq!(kind_of(Path::new("x.docx")), Some(Kind::Docx));
        assert_eq!(kind_of(Path::new("x.doc")), None);
        assert_eq!(kind_of(Path::new("noext")), None);
    }

    #[test]
    fn text_in_utf8_utf16_and_cp949() {
        assert_eq!(decode_text("계약서".as_bytes()), "계약서");
        assert_eq!(decode_text(b"\xEF\xBB\xBFabc"), "abc");
        let utf16: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain("한글".encode_utf16().flat_map(|u| u.to_le_bytes()))
            .collect();
        assert_eq!(decode_text(&utf16), "한글");
        let (cp949, _, _) = encoding_rs::EUC_KR.encode("견적서 보고");
        assert_eq!(decode_text(&cp949), "견적서 보고");
    }

    #[test]
    fn characters_are_capped_on_a_boundary() {
        assert_eq!(cap_chars("가나다라".into(), 2), "가나");
        assert_eq!(cap_chars("ab".into(), 5), "ab");
    }

    #[test]
    fn docx_paragraphs_tabs_breaks_and_entities() {
        let xml = r#"<?xml version="1.0"?><w:document><w:body>
            <w:p><w:r><w:t>분기</w:t></w:r><w:r><w:tab/><w:t xml:space="preserve">보고 &amp; 계획</w:t></w:r></w:p>
            <w:p><w:r><w:t>둘째</w:t><w:br/><w:t>&#54620;줄</w:t></w:r></w:p>
            <w:p><w:r><w:instrText>HIDDEN</w:instrText></w:r></w:p>
            </w:body></w:document>"#;
        let text = docx_text(&docx(xml)).unwrap();
        assert_eq!(text, "분기\t보고 & 계획\n둘째\n한줄\n\n");
    }

    #[test]
    fn long_text_keeps_only_the_first_characters() {
        let dir = tempfile::tempdir().unwrap();
        let long = dir.path().join("long.txt");
        fs::write(&long, "가".repeat(MAX_CHARS + 10)).unwrap();
        let text = extract(&long).unwrap().unwrap();
        assert_eq!(text.chars().count(), MAX_CHARS);
    }

    #[test]
    fn a_docx_with_too_much_xml_is_not_read() {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        w.start_file("word/document.xml", opts).unwrap();
        let chunk = vec![b' '; 1024 * 1024];
        for _ in 0..MAX_DOCX_XML_BYTES / chunk.len() as u64 {
            w.write_all(&chunk).unwrap();
        }
        w.write_all(b" ").unwrap();
        let big = w.finish().unwrap().into_inner();
        assert_eq!(
            docx_text(&big),
            Err(ExtractError::TooLarge(MAX_DOCX_XML_BYTES + 1))
        );
    }

    #[test]
    fn a_broken_docx_is_an_error_not_a_panic() {
        assert!(matches!(
            docx_text(b"not a zip"),
            Err(ExtractError::Unreadable(_))
        ));
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        w.start_file("other.xml", zip::write::SimpleFileOptions::default())
            .unwrap();
        let no_doc = w.finish().unwrap().into_inner();
        assert!(docx_text(&no_doc).is_err());
    }

    #[test]
    fn files_over_the_limit_are_not_read() {
        let dir = tempfile::tempdir().unwrap();
        let big = dir.path().join("big.txt");
        let f = fs::File::create(&big).unwrap();
        f.set_len(MAX_TEXT_BYTES + 1).unwrap();
        assert_eq!(
            extract(&big),
            Some(Err(ExtractError::TooLarge(MAX_TEXT_BYTES + 1)))
        );
        let ok = dir.path().join("ok.md");
        fs::write(&ok, "# 제목\n본문").unwrap();
        assert_eq!(extract(&ok), Some(Ok("# 제목\n본문".to_string())));
        assert_eq!(extract(&dir.path().join("x.png")), None);
    }

    #[test]
    fn a_broken_pdf_is_an_error_not_a_panic() {
        let r = pdf_text(b"%PDF-1.4 garbage".to_vec());
        assert!(matches!(r, Err(ExtractError::Unreadable(_))), "{r:?}");
    }

    #[test]
    fn a_real_pdf_gives_its_text() {
        let pdf = tiny_pdf("Quarterly budget");
        let text = pdf_text(pdf).unwrap();
        assert!(text.contains("Quarterly budget"), "{text:?}");
    }

    fn zlib(data: &[u8]) -> Vec<u8> {
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    /// A one-page PDF whose page shows `text` followed by `spaces` spaces, packed with
    /// FlateDecode once, or twice when `twice`.
    fn packed_pdf(text: &str, spaces: usize, twice: bool) -> Vec<u8> {
        use lopdf::{dictionary, Document, Object, Stream};
        let mut content = format!("BT /F1 24 Tf 72 700 Td ({text}) Tj ET").into_bytes();
        content.resize(content.len() + spaces, b' ');
        let mut data = zlib(&content);
        drop(content);
        let mut filter: Object = "FlateDecode".into();
        if twice {
            data = zlib(&data);
            filter = vec!["FlateDecode".into(), "FlateDecode".into()].into();
        }
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        });
        let resources_id = doc.add_object(dictionary! {
            "Font" => dictionary! { "F1" => font_id },
        });
        let mut stream = Stream::new(dictionary! { "Filter" => filter }, data);
        stream.allows_compression = false;
        let content_id = doc.add_object(stream);
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages_id, "Contents" => content_id,
        });
        let pages = dictionary! {
            "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1,
            "Resources" => resources_id, "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        };
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", catalog_id);
        let mut out = Vec::new();
        doc.save_to(&mut out).unwrap();
        out
    }

    #[test]
    fn packed_streams_are_counted_once_per_level() {
        let pdf = packed_pdf("Quarterly budget", 1 << 20, false);
        let page = ("BT /F1 24 Tf 72 700 Td (Quarterly budget) Tj ET".len() + (1 << 20)) as u64;
        assert_eq!(pdf_unpacked_size(&pdf, u64::MAX), Ok(page));
        // Twice packed: both levels count.
        let twice = packed_pdf("Quarterly budget", 1 << 20, true);
        let size = pdf_unpacked_size(&twice, u64::MAX).unwrap();
        assert!(size > page && size < page + page / 50, "{size}");
        // Counting stops soon after the cap.
        assert!(pdf_unpacked_size(&pdf, 1000).unwrap() < 100_000);
        // Unpacked PDFs and files without streams count nothing.
        assert_eq!(pdf_unpacked_size(&tiny_pdf("x"), u64::MAX), Ok(0));
        assert_eq!(
            pdf_unpacked_size(b"endstream stream\nx\x9c", u64::MAX),
            Ok(0)
        );
        // Under the cap the text is read.
        let text = pdf_text(pdf).unwrap();
        assert!(text.contains("Quarterly budget"), "{text:?}");
    }

    #[test]
    fn a_pdf_that_unpacks_past_the_cap_is_not_read() {
        let over = MAX_PDF_UNPACKED_BYTES as usize + 1024;
        for twice in [false, true] {
            let bomb = packed_pdf("bomb", over, twice);
            assert!(bomb.len() < 2 * 1024 * 1024, "{}", bomb.len());
            let t0 = std::time::Instant::now();
            assert_eq!(
                pdf_text(bomb),
                Err(ExtractError::UnpacksTooLarge(MAX_PDF_UNPACKED_BYTES))
            );
            assert!(t0.elapsed() < Duration::from_secs(10), "{:?}", t0.elapsed());
        }
    }

    /// A one-page PDF written byte by byte (own xref), its page content one stream
    /// with `dict` entries, `sep` after the `stream` keyword, and `data`.
    fn raw_pdf(dict: &str, sep: &str, data: &[u8], trailer: &str) -> Vec<u8> {
        let mut content = format!("<< /Length {} {dict} >>\nstream{sep}", data.len()).into_bytes();
        content.extend_from_slice(data);
        content.extend_from_slice(b"\nendstream");
        let objs: Vec<Vec<u8>> = vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
            b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] \
              /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>"
                .to_vec(),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
            content,
        ];
        let mut out = b"%PDF-1.5\n".to_vec();
        let mut offsets = Vec::new();
        for (i, o) in objs.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            out.extend_from_slice(o);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref = out.len();
        out.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes(),
        );
        for o in offsets {
            out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R {trailer} >>\nstartxref\n{xref}\n%%EOF\n",
                objs.len() + 1
            )
            .as_bytes(),
        );
        out
    }

    const PAGE: &str = "BT /F1 12 Tf 72 700 Td (bombmarker) Tj ET ";

    /// `PAGE` and then `spaces` spaces.
    fn page_with(spaces: usize) -> Vec<u8> {
        let mut page = PAGE.as_bytes().to_vec();
        page.resize(page.len() + spaces, b' ');
        page
    }

    fn deflate(data: &[u8]) -> Vec<u8> {
        let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    /// ASCII85 of `d`, with `z` for zero groups and the `~>` end mark.
    fn a85(d: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for chunk in d.chunks(4) {
            let mut b = [0u8; 4];
            b[..chunk.len()].copy_from_slice(chunk);
            let mut v = u32::from_be_bytes(b);
            if chunk.len() == 4 && v == 0 {
                out.push(b'z');
                continue;
            }
            let mut digits = [0u8; 5];
            for k in (0..5).rev() {
                digits[k] = (v % 85) as u8 + b'!';
                v /= 85;
            }
            out.extend_from_slice(&digits[..chunk.len() + 1]);
        }
        out.extend_from_slice(b"~>");
        out
    }

    /// LZW as PDF writes it (MSB first, clear code first, end code last), widening
    /// codes one early when `early_change`, as libtiff does.
    fn lzw(data: &[u8], early_change: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let (mut acc, mut nacc) = (0u64, 0u32);
        let mut put = |code: u32, width: u32, out: &mut Vec<u8>| {
            acc = (acc << width) | u64::from(code);
            nacc += width;
            while nacc >= 8 {
                nacc -= 8;
                out.push((acc >> nacc) as u8);
            }
        };
        let mut table = std::collections::HashMap::<(u32, u8), u32>::new();
        let (mut width, mut free) = (9u32, 258u32);
        put(256, width, &mut out);
        let mut word: Option<u32> = None;
        for &c in data {
            let Some(w) = word else {
                word = Some(u32::from(c));
                continue;
            };
            if let Some(&x) = table.get(&(w, c)) {
                word = Some(x);
                continue;
            }
            put(w, width, &mut out);
            table.insert((w, c), free);
            free += 1;
            if free == 4094 {
                put(256, width, &mut out);
                table.clear();
                (width, free) = (9, 258);
            } else if free > (1 << width) - 1 + u32::from(!early_change) {
                width += 1;
            }
            word = Some(u32::from(c));
        }
        if let Some(w) = word {
            put(w, width, &mut out);
        }
        put(257, width, &mut out);
        put(0, 7, &mut out);
        out
    }

    /// The re-review's three ways past the old count, and LZW, are counted to the
    /// byte, and the reader reads the same streams (the marker text comes out).
    #[test]
    fn every_way_the_reader_unpacks_a_stream_is_counted() {
        let n = 3 << 20;
        let page = page_with(n);
        let len = page.len() as u64;
        let packed = zlib(&page);
        // Spaces or a tab before the end of line.
        for sep in [" \n", "\t\r\n", " \t \r"] {
            let pdf = raw_pdf("/Filter /FlateDecode", sep, &packed, "");
            assert_eq!(pdf_unpacked_size(&pdf, u64::MAX), Ok(len), "{sep:?}");
        }
        // Two bytes that are not a zlib header, then raw deflate.
        let mut raw = b"\0\0".to_vec();
        raw.extend(deflate(&page));
        let pdf = raw_pdf("/Filter /FlateDecode", "\n", &raw, "");
        assert_eq!(pdf_unpacked_size(&pdf, u64::MAX), Ok(len));
        // ASCII85 then Flate: both layers count.
        let pdf = raw_pdf(
            "/Filter [/ASCII85Decode /FlateDecode]",
            "\n",
            &a85(&packed),
            "",
        );
        assert_eq!(
            pdf_unpacked_size(&pdf, u64::MAX),
            Ok(packed.len() as u64 + len)
        );
        // LZW, with either code-width switch.
        let pdf = raw_pdf("/Filter /LZWDecode", "\n", &lzw(&page, true), "");
        assert_eq!(pdf_unpacked_size(&pdf, u64::MAX), Ok(len));
        let late = "/Filter /LZWDecode /DecodeParms << /EarlyChange 0 >>";
        let pdf = raw_pdf(late, "\n", &lzw(&page, false), "");
        assert_eq!(pdf_unpacked_size(&pdf, u64::MAX), Ok(len));
        let wrong = raw_pdf(late, "\n", &lzw(&page, true), "");
        assert_ne!(pdf_unpacked_size(&wrong, u64::MAX), Ok(len));
        // Flate five times over (the old count followed four).
        let mut deep = page.clone();
        for _ in 0..5 {
            deep = zlib(&deep);
        }
        let chain = "/Filter [/FlateDecode /FlateDecode /FlateDecode /FlateDecode /FlateDecode]";
        let pdf = raw_pdf(chain, "\n", &deep, "");
        assert!(pdf_unpacked_size(&pdf, u64::MAX).unwrap() > len);
        // Past the cap, counting stops soon after it.
        let pdf = raw_pdf("/Filter /LZWDecode", "\n", &lzw(&page, true), "");
        let over = pdf_unpacked_size(&pdf, 1 << 20).unwrap();
        assert!(over > 1 << 20 && over < 2 << 20, "{over}");

        // The reader reads each of these the same way.
        let small = page_with(1000);
        let packed = zlib(&small);
        let mut raw = b"\0\0".to_vec();
        raw.extend(deflate(&small));
        let late_small = lzw(&page_with(300_000), false);
        for pdf in [
            raw_pdf("/Filter /FlateDecode", " \t\n", &packed, ""),
            raw_pdf("/Filter /FlateDecode", "\n", &raw, ""),
            raw_pdf(
                "/Filter [/ASCII85Decode /FlateDecode]",
                "\n",
                &a85(&packed),
                "",
            ),
            raw_pdf("/Filter /LZWDecode", "\n", &lzw(&small, true), ""),
            raw_pdf(late, "\n", &late_small, ""),
        ] {
            let text = pdf_text(pdf).unwrap();
            assert!(text.contains("bombmarker"), "{text:?}");
        }
    }

    #[test]
    fn a_stream_dictionary_hidden_in_another_is_counted() {
        let page = page_with(1 << 20);
        let len = page.len() as u64;
        // The real dictionary has a comment; a shorter one inside it ends at the same
        // place. Both readings are tried, the larger counts.
        let pdf = raw_pdf("/Filter /FlateDecode % << /A 1\n", "\n", &zlib(&page), "");
        assert_eq!(pdf_unpacked_size(&pdf, u64::MAX), Ok(len));
        // A name spelled with # escapes.
        let pdf = raw_pdf("/Filter /Flate#44ecode", "\n", &zlib(&page), "");
        assert_eq!(pdf_unpacked_size(&pdf, u64::MAX), Ok(len));
        // Filters the reader does not unpack, and no filter, count nothing.
        let pdf = raw_pdf("/Filter /DCTDecode", "\n", &zlib(&page), "");
        assert_eq!(pdf_unpacked_size(&pdf, u64::MAX), Ok(0));
        let pdf = raw_pdf("/Filter [/FlateDecode /DCTDecode]", "\n", &zlib(&page), "");
        assert_eq!(pdf_unpacked_size(&pdf, u64::MAX), Ok(len));
        // `stream` without a dictionary, or with no end of line, is not a stream.
        assert_eq!(pdf_unpacked_size(b"stream\nx\x9c", u64::MAX), Ok(0));
        let mut pdf = b"<< /Filter /FlateDecode >>\nstream ".to_vec();
        pdf.extend(zlib(&page));
        assert_eq!(pdf_unpacked_size(&pdf, u64::MAX), Ok(0));
    }

    /// PNG predictor rows: the reader sets up two before reading, so rows too long
    /// are refused before anything is unpacked, through Flate or LZW alike; rows that
    /// fit are counted with the copy the reader makes.
    #[test]
    fn predictor_rows_are_counted_and_huge_ones_refused() {
        // 0x08000000 columns: 2 x 128 MiB rows from a stream of a few bytes.
        let tiny = zlib(b"\0");
        for dict in [
            "/Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns 134217728 >>",
            "/Filter /LZWDecode /DecodeParms << /Predictor 15 /Columns 134217728 >>",
            "/Filter /FlateDecode /DecodeParms << /Predictor 10 /Columns 1048577 /Colors 4 >>",
            "/Filter /FlateDecode /DecodeParms << /Predictor 11 /Columns 262145 \
             /BitsPerComponent 128 >>",
            // Fewer than 8 bits are read as 8.
            "/Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns 4194305 \
             /BitsPerComponent 1 >>",
            "/Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns 2 \
             /Colors 4611686018427387904 /BitsPerComponent 8 >>",
        ] {
            let pdf = raw_pdf(dict, "\n", &tiny, "");
            assert_eq!(
                pdf_unpacked_size(&pdf, u64::MAX),
                Err(Uncountable::TooComplex),
                "{dict}"
            );
            assert!(matches!(pdf_text(pdf), Err(ExtractError::Unreadable(_))));
        }
        // Rows at the limit are allowed.
        let at_limit = format!(
            "/Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns {} >>",
            MAX_PDF_ROW_BYTES
        );
        let pdf = raw_pdf(&at_limit, "\n", &tiny, "");
        assert_eq!(
            pdf_unpacked_size(&pdf, u64::MAX),
            Ok(2 * MAX_PDF_ROW_BYTES + 2)
        );
        // Not a PNG predictor, or rows the reader takes as one column: no rows.
        for dict in [
            "/Filter /FlateDecode /DecodeParms << /Predictor 2 /Columns 134217728 >>",
            "/Filter /FlateDecode /DecodeParms << /Predictor 16 /Columns 134217728 >>",
            "/Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns 9 0 R >>",
            "/Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns -5 >>",
        ] {
            let pdf = raw_pdf(dict, "\n", &tiny, "");
            let want = if dict.contains("Predictor 12") {
                2 + 2
            } else {
                1
            };
            assert_eq!(pdf_unpacked_size(&pdf, u64::MAX), Ok(want), "{dict}");
        }
        // A real predicted page: rows of 100 bytes, each after a filter byte 0.
        let mut page = page_with(1000);
        page.resize(page.len().div_ceil(100) * 100, b' ');
        let mut rows = Vec::new();
        for row in page.chunks(100) {
            rows.push(0);
            rows.extend_from_slice(row);
        }
        let dict = "/Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns 100 >>";
        let pdf = raw_pdf(dict, "\n", &zlib(&rows), "");
        assert_eq!(
            pdf_unpacked_size(&pdf, u64::MAX),
            Ok(2 * 100 + 2 * rows.len() as u64)
        );
        let text = pdf_text(pdf).unwrap();
        assert!(text.contains("bombmarker"), "{text:?}");
    }

    /// Only a trailer makes a PDF encrypted for the reader: `/Encrypt` in a page's
    /// text does not, after `trailer` (comments or no space between) or in a
    /// cross-reference stream it does.
    #[test]
    fn only_a_trailer_makes_a_pdf_encrypted() {
        let text = b"BT /F1 12 Tf 72 700 Td (see << /Encrypt 5 0 R >> here) Tj ET";
        let pdf = raw_pdf("", "\n", text, "");
        assert_eq!(pdf_unpacked_size(&pdf, u64::MAX), Ok(0));
        let read = pdf_text(pdf).unwrap();
        assert!(read.contains("here"), "{read:?}");
        let packed = zlib(&page_with(10));
        let pdf = raw_pdf("/Filter /FlateDecode", "\n", &packed, "");
        let at = pdf.windows(9).position(|w| w == b"trailer\n<").unwrap();
        let with = |head: &[u8]| [&pdf[..at], head, &pdf[at + 10..]].concat();
        let commented = with(b"trailer %note\n<< /Encrypt 9 0 R ");
        let tight = with(b"trailer<</Encrypt 9 0 R ");
        for pdf in [commented, tight] {
            assert_eq!(
                pdf_unpacked_size(&pdf, u64::MAX),
                Err(Uncountable::Encrypted)
            );
        }
        let xref = raw_pdf(
            "/Type /XRef /Encrypt 9 0 R /Filter /FlateDecode",
            "\n",
            &packed,
            "",
        );
        assert_eq!(
            pdf_unpacked_size(&xref, u64::MAX),
            Err(Uncountable::Encrypted)
        );
    }

    /// A one-page PDF whose page draws `page` with the forms in `forms`: name, own
    /// form names (`None`: no resources of its own), and drawing instructions. Forms
    /// are numbered from 10 in order; a form's own names point at forms by index.
    fn forms_pdf(page: &[u8], page_forms: &[(&str, usize)], forms: &[FormSpec]) -> Vec<u8> {
        use lopdf::{dictionary, Document, Object, Stream};
        let mut doc = Document::with_version("1.5");
        let ids: Vec<lopdf::ObjectId> = (0..forms.len()).map(|i| (10 + i as u32, 0)).collect();
        doc.max_id = 10 + forms.len() as u32;
        let names = |list: &[(&str, usize)]| {
            let mut d = lopdf::Dictionary::new();
            for (n, i) in list {
                d.set(*n, Object::Reference(ids[*i]));
            }
            d
        };
        let font = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        });
        for (i, f) in forms.iter().enumerate() {
            let mut dict = dictionary! {
                "Type" => "XObject", "Subtype" => "Form",
                "BBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            };
            if let Some(own) = f.own {
                dict.set(
                    "Resources",
                    dictionary! { "XObject" => names(own), "Font" => dictionary! { "F1" => font } },
                );
            }
            doc.objects.insert(
                ids[i],
                Object::Stream(Stream::new(dict, f.content.to_vec())),
            );
        }
        let pages = doc.new_object_id();
        let content = doc.add_object(Stream::new(dictionary! {}, page.to_vec()));
        let page = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => content,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
            "Resources" => dictionary! {
                "Font" => dictionary! { "F1" => font },
                "XObject" => names(page_forms),
            },
        });
        doc.objects.insert(
            pages,
            Object::Dictionary(dictionary! {
                "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1,
            }),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", catalog);
        let mut out = Vec::new();
        doc.save_to(&mut out).unwrap();
        out
    }

    /// PDFs that break the reader (a form drawing itself with glued words, a font
    /// mapping four billion codes) give an error for that file only; this process
    /// goes on, and reads the next file.
    #[test]
    fn pdfs_that_break_the_reader_give_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let itself = forms_pdf(
            b"BT /F1 12 Tf 72 700 Td (recurpage) Tj ET /Fm1 Do",
            &[("Fm1", 0)],
            &[FormSpec {
                own: Some(&[("Fm1", 0)]),
                content: b"/Fm1 0Do",
            }],
        );
        let cmap = b"begincmap\n1 begincodespacerange <00000000> <FFFFFFFF> endcodespacerange\n\
            1 beginbfrange\n<00000000> <FFFFFFFF> <00000000>\nendbfrange\nendcmap\n";
        let codes = tiny_pdf_with("tumarker", Some(cmap));
        for (name, pdf) in [("itself.pdf", itself), ("codes.pdf", codes)] {
            let path = dir.path().join(name);
            fs::write(&path, pdf).unwrap();
            let r = extract(&path).unwrap();
            assert!(
                matches!(r, Err(ExtractError::Unreadable(_) | ExtractError::TimedOut)),
                "{name}: {r:?}"
            );
        }
        let ok = dir.path().join("ok.pdf");
        fs::write(&ok, tiny_pdf("still reading")).unwrap();
        assert!(extract(&ok).unwrap().unwrap().contains("still reading"));
    }

    /// Words are split where the reader splits them.
    #[test]
    fn glued_words_are_split_as_the_reader_splits_them() {
        let d = drawing(b"0-0-.5 0q0q T*1.5Tc");
        assert_eq!(d.words, 10);
        assert!(d.draws.is_empty(), "no Do");
        let d = drawing(b"/Fm1 0Do");
        assert_eq!(d.words, 3);
        assert_eq!(d.draws.get(b"Fm1".as_slice()), Some(&1));
        let d = drawing(b"/Fm1 Do0");
        assert_eq!(d.draws.get(b"Fm1".as_slice()), Some(&1));
        assert!(drawing(b"/Fm1 Don").draws.is_empty(), "Don is not Do");
    }

    struct FormSpec<'a> {
        own: Option<&'a [(&'a str, usize)]>,
        content: &'a [u8],
    }

    /// Drawing loops, deep nesting, one object drawn too often and too many words
    /// are refused before the reader starts; forms drawn a few times, and names used
    /// again inside a form for another form, are read.
    #[test]
    fn pdfs_that_draw_too_much_are_not_read() {
        let text = b"BT /F1 12 Tf 72 700 Td (formmarker) Tj ET".as_slice();
        let refused = |pdf: Vec<u8>, why: &str| {
            let started = std::time::Instant::now();
            let r = pdf_text(pdf);
            assert!(
                matches!(&r, Err(ExtractError::Unreadable(e)) if e.contains("draws too much")),
                "{why}: {r:?}"
            );
            assert!(started.elapsed() < Duration::from_secs(10), "{why}");
        };
        // A form drawing itself through the page's names, and two drawing each other.
        let me = FormSpec {
            own: None,
            content: b"/Fm1 Do",
        };
        refused(forms_pdf(b"/Fm1 Do", &[("Fm1", 0)], &[me]), "itself");
        let a = FormSpec {
            own: Some(&[("B", 1)]),
            content: b"/B Do",
        };
        let b = FormSpec {
            own: Some(&[("A", 0)]),
            content: b"/A Do",
        };
        refused(forms_pdf(b"/A Do", &[("A", 0)], &[a, b]), "each other");
        // An escaped name is the same name.
        let me = FormSpec {
            own: Some(&[("Fm1", 0)]),
            content: b"/F#6d1 Do",
        };
        refused(forms_pdf(b"/Fm1 Do", &[("Fm1", 0)], &[me]), "escaped");
        // Forty forms each drawing the next.
        let deep: Vec<(String, usize)> = (0..40).map(|i| (format!("N{}", i + 1), i + 1)).collect();
        let own: Vec<Vec<(&str, usize)>> =
            deep.iter().map(|(n, i)| vec![(n.as_str(), *i)]).collect();
        let contents: Vec<String> = deep.iter().map(|(n, _)| format!("/{n} Do")).collect();
        let mut forms: Vec<FormSpec> = (0..40)
            .map(|i| FormSpec {
                own: Some(&own[i]),
                content: contents[i].as_bytes(),
            })
            .collect();
        forms.push(FormSpec {
            own: None,
            content: text,
        });
        refused(forms_pdf(b"/N0 Do", &[("N0", 0)], &forms), "deep");
        // One 1 MiB form drawn 600 times.
        let big = vec![b' '; 1 << 20];
        let page = b"/Big Do\n".repeat(600);
        let f = FormSpec {
            own: None,
            content: &big,
        };
        refused(forms_pdf(&page, &[("Big", 0)], &[f]), "drawn often");
        // Two forms drawing each other 400 times, three levels deep: 64 million draws.
        let fan = b"/X Do ".repeat(400);
        let leaf = FormSpec {
            own: None,
            content: text,
        };
        let mid = FormSpec {
            own: Some(&[("X", 0)]),
            content: &fan,
        };
        let top = FormSpec {
            own: Some(&[("X", 1)]),
            content: &fan,
        };
        refused(forms_pdf(&fan, &[("X", 2)], &[leaf, mid, top]), "fan");
        // An empty form drawn 400 x 400 times: little to read, but too many draws.
        let empty = FormSpec {
            own: None,
            content: b"",
        };
        let mid = FormSpec {
            own: Some(&[("E", 0)]),
            content: &b"/E Do ".repeat(400),
        };
        let page = b"/M Do ".repeat(400);
        refused(forms_pdf(&page, &[("M", 1)], &[empty, mid]), "many draws");
        // Too many words on one page.
        let words = b"0 ".repeat(MAX_PDF_WORDS as usize + 1);
        refused(forms_pdf(&words, &[], &[]), "words");
        // Words glued together count one by one.
        let glued = b"0-".repeat(MAX_PDF_WORDS as usize + 1);
        refused(forms_pdf(&glued, &[], &[]), "glued numbers");
        let glued = b"0q".repeat(MAX_PDF_WORDS as usize / 2 + 1);
        refused(forms_pdf(&glued, &[], &[]), "glued operators");
        let me = FormSpec {
            own: Some(&[("Fm1", 0)]),
            content: b"/Fm1 0Do",
        };
        refused(forms_pdf(b"/Fm1 0Do", &[("Fm1", 0)], &[me]), "glued draw");

        // Read: a form drawn three times, holding a form of its own under a name the
        // page uses for it.
        let outer = FormSpec {
            own: Some(&[("Fm1", 1)]),
            content: b"/Fm1 Do",
        };
        let inner = FormSpec {
            own: Some(&[]),
            content: text,
        };
        let pdf = forms_pdf(b"/Fm1 Do /Fm1 Do /Fm1 Do", &[("Fm1", 0)], &[outer, inner]);
        let read = pdf_text(pdf).unwrap();
        assert_eq!(read.matches("formmarker").count(), 3, "{read:?}");
    }

    /// Pages whose `/Parent` links loop: the reader would follow them for ever
    /// looking for `/Resources`.
    #[test]
    fn pages_whose_parents_loop_are_not_read() {
        use lopdf::{dictionary, Document, Object, Stream};
        let mut doc = Document::with_version("1.5");
        let pages = doc.new_object_id();
        let content = doc.add_object(Stream::new(dictionary! {}, b"BT ET".to_vec()));
        let page = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => content,
        });
        doc.objects.insert(
            pages,
            Object::Dictionary(dictionary! {
                "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1, "Parent" => pages,
            }),
        );
        let catalog = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
        doc.trailer.set("Root", catalog);
        let mut pdf = Vec::new();
        doc.save_to(&mut pdf).unwrap();
        let r = pdf_text(pdf);
        assert!(
            matches!(&r, Err(ExtractError::Unreadable(e)) if e.contains("loop")),
            "{r:?}"
        );
    }

    #[test]
    fn pdfs_that_cannot_be_counted_are_not_read() {
        let packed = zlib(&page_with(10));
        for (dict, trailer, want) in [
            (
                "/Filter /FlateDecode",
                "/Encrypt 9 0 R",
                Uncountable::Encrypted,
            ),
            (
                "/Filter /FlateDecode",
                "/Encr#79pt 9 0 R",
                Uncountable::Encrypted,
            ),
            ("/Filter 9 0 R", "", Uncountable::TooComplex),
            ("/Filter [/FlateDecode 9 0 R]", "", Uncountable::TooComplex),
            (
                "/Filter [/FlateDecode /FlateDecode /FlateDecode /FlateDecode /FlateDecode \
                 /FlateDecode /FlateDecode /FlateDecode /FlateDecode]",
                "",
                Uncountable::TooComplex,
            ),
        ] {
            let pdf = raw_pdf(dict, "\n", &packed, trailer);
            assert_eq!(
                pdf_unpacked_size(&pdf, u64::MAX),
                Err(want),
                "{dict} {trailer}"
            );
            assert!(matches!(pdf_text(pdf), Err(ExtractError::Unreadable(_))));
        }
        // Nesting past the limit.
        let deep = format!("/A {}{}", "[".repeat(40), "]".repeat(40));
        let pdf = raw_pdf(&deep, "\n", &packed, "");
        assert_eq!(
            pdf_unpacked_size(&pdf, u64::MAX),
            Err(Uncountable::TooComplex)
        );
        // Eight filters are counted.
        let mut deep = page_with(10);
        for _ in 0..8 {
            deep = zlib(&deep);
        }
        let chain = format!("/Filter [{}]", "/FlateDecode ".repeat(8));
        let pdf = raw_pdf(&chain, "\n", &deep, "");
        assert!(pdf_unpacked_size(&pdf, u64::MAX).unwrap() > page_with(10).len() as u64);
        // Parsing that would take too long: each unclosed string runs to the end.
        let mut slow = Vec::new();
        for _ in 0..300 {
            slow.extend_from_slice(b"<< /A (");
            slow.extend(std::iter::repeat_n(b'a', 500));
        }
        assert_eq!(
            pdf_unpacked_size(&slow, u64::MAX),
            Err(Uncountable::TooComplex)
        );
    }

    /// ASCII85 is counted as the PDF reader reads it: white space is skipped, and a
    /// `z` inside a group ends the stream.
    #[test]
    fn ascii85_is_counted_the_way_the_reader_reads_it() {
        let count = |data: &str| {
            let pdf = raw_pdf("/Filter /ASCII85Decode", "\n", data.as_bytes(), "");
            pdf_unpacked_size(&pdf, u64::MAX)
        };
        let zs = "z".repeat(1000);
        assert_eq!(count(&format!("{zs}~>")), Ok(4000));
        let spaced: String = zs.chars().map(|c| format!("{c} \n\t")).collect();
        assert_eq!(count(&format!("{spaced}~>")), Ok(4000));
        assert_eq!(count(&format!("!!z{zs}~>")), Ok(0));
    }

    /// A one-page PDF with `text` in Helvetica, built with lopdf.
    pub(crate) fn tiny_pdf(text: &str) -> Vec<u8> {
        tiny_pdf_with(text, None)
    }

    /// [`tiny_pdf`], its font mapped to Unicode by `to_unicode` when given.
    fn tiny_pdf_with(text: &str, to_unicode: Option<&[u8]>) -> Vec<u8> {
        use lopdf::content::{Content, Operation};
        use lopdf::{dictionary, Document, Object, Stream};
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let mut font = dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        };
        if let Some(cmap) = to_unicode {
            let id = doc.add_object(Stream::new(dictionary! {}, cmap.to_vec()));
            font.set("ToUnicode", id);
        }
        let font_id = doc.add_object(font);
        let resources_id = doc.add_object(dictionary! {
            "Font" => dictionary! { "F1" => font_id },
        });
        let content = Content {
            operations: vec![
                Operation::new("BT", vec![]),
                Operation::new("Tf", vec!["F1".into(), 24.into()]),
                Operation::new("Td", vec![72.into(), 700.into()]),
                Operation::new("Tj", vec![Object::string_literal(text)]),
                Operation::new("ET", vec![]),
            ],
        };
        let content_id = doc.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages_id, "Contents" => content_id,
        });
        let pages = dictionary! {
            "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1,
            "Resources" => resources_id, "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        };
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let catalog_id = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        doc.trailer.set("Root", catalog_id);
        let mut out = Vec::new();
        doc.save_to(&mut out).unwrap();
        out
    }
}
