//! Text of the files search reads: plain text and Markdown, PDF and docx.
//!
//! Limits (PR 11): text files up to [`MAX_TEXT_BYTES`], PDF and docx up to
//! [`MAX_DOC_BYTES`], and at most [`MAX_CHARS`] characters kept per file. A PDF that
//! makes the extractor panic, takes longer than [`PDF_TIMEOUT`], or whose compressed
//! streams unpack to more than [`MAX_PDF_UNPACKED_BYTES`], gives an error instead;
//! the file is still found by name.

use std::cell::Cell;
use std::fs;
use std::io::{BufRead, Read};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

/// Characters kept per file (about 100 pages of text).
pub const MAX_CHARS: usize = 200_000;
/// Largest plain-text or Markdown file read.
pub const MAX_TEXT_BYTES: u64 = 10 * 1024 * 1024;
/// Largest PDF or docx file read.
pub const MAX_DOC_BYTES: u64 = 50 * 1024 * 1024;
/// Most bytes read out of a docx's `word/document.xml` (guards against zip bombs).
pub const MAX_DOCX_XML_BYTES: u64 = 64 * 1024 * 1024;
/// Most bytes the compressed (FlateDecode) streams of one PDF may unpack to, all
/// together. The PDF reader unpacks them with no limit, and running out of memory
/// ends the app rather than the reading thread, so this is counted first.
pub const MAX_PDF_UNPACKED_BYTES: u64 = 128 * 1024 * 1024;
/// Compressed streams inside compressed streams followed, at most.
const MAX_PDF_NESTING: u32 = 4;
/// Longest a single PDF may take.
pub const PDF_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Text,
    Pdf,
    Docx,
}

/// Bumped when extraction changes, so files are read again.
pub const EXTRACTOR_VERSION: u32 = 1;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractError {
    TooLarge(u64),
    Io(String),
    Unreadable(String),
    TimedOut,
    /// The PDF's compressed streams unpack to more than this many bytes.
    UnpacksTooLarge(u64),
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
        }
    }
}

/// The text of `path`, at most [`MAX_CHARS`] characters. `None` for kinds search does
/// not read.
pub fn extract(path: &Path) -> Option<Result<String, ExtractError>> {
    let kind = kind_of(path)?;
    Some(extract_kind(path, kind))
}

fn extract_kind(path: &Path, kind: Kind) -> Result<String, ExtractError> {
    let limit = match kind {
        Kind::Text => MAX_TEXT_BYTES,
        Kind::Pdf | Kind::Docx => MAX_DOC_BYTES,
    };
    let len = fs::metadata(path)
        .map_err(|e| ExtractError::Io(e.to_string()))?
        .len();
    if len > limit {
        return Err(ExtractError::TooLarge(len));
    }
    let bytes = read_at_most(path, limit)?;
    let text = match kind {
        Kind::Text => decode_text(&bytes),
        Kind::Pdf => pdf_text(bytes, PDF_TIMEOUT)?,
        Kind::Docx => docx_text(&bytes)?,
    };
    Ok(cap_chars(text, MAX_CHARS))
}

fn read_at_most(path: &Path, limit: u64) -> Result<Vec<u8>, ExtractError> {
    let f = fs::File::open(path).map_err(|e| ExtractError::Io(e.to_string()))?;
    let mut bytes = Vec::new();
    f.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| ExtractError::Io(e.to_string()))?;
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

/// Counts the bytes it passes on, into a total shared by every level.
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

/// Whether `b` starts like a zlib stream (RFC 1950: deflate, header check).
fn zlib_header(b: &[u8]) -> bool {
    b.len() >= 2 && b[0] & 0x0F == 8 && (u16::from(b[0]) << 8 | u16::from(b[1])) % 31 == 0
}

/// Reads `r` to its end, following zlib streams inside it, until `total` passes `cap`.
fn drain(r: &mut dyn BufRead, total: &Cell<u64>, cap: u64, depth: u32) {
    while total.get() <= cap {
        let buf = match r.fill_buf() {
            Ok(b) if !b.is_empty() => b,
            _ => return,
        };
        if depth < MAX_PDF_NESTING && zlib_header(buf) {
            let inner = flate2::bufread::ZlibDecoder::new(&mut *r);
            let mut inner = std::io::BufReader::new(Counted { inner, total });
            let before = total.get();
            drain(&mut inner, total, cap, depth + 1);
            if total.get() == before {
                // Not zlib after all: count it as plain bytes.
                let n = r.fill_buf().map_or(0, |b| b.len().min(2));
                r.consume(n);
            }
            continue;
        }
        let n = buf.len();
        r.consume(n);
    }
}

/// Bytes the zlib (FlateDecode) streams of a PDF unpack to, counted as they are
/// unpacked and not kept; counting stops once past `cap`.
fn pdf_unpacked_size(bytes: &[u8], cap: u64) -> u64 {
    let total = Cell::new(0u64);
    let mut at = 0;
    while let Some(i) = bytes[at..].windows(6).position(|w| w == b"stream") {
        let mut start = at + i + 6;
        at = start;
        if bytes[..start - 6].ends_with(b"end") {
            continue;
        }
        // The data starts after the end of line that follows the keyword.
        if bytes.get(start) == Some(&b'\r') {
            start += 1;
        }
        if bytes.get(start) == Some(&b'\n') {
            start += 1;
        }
        if start == at || !zlib_header(&bytes[start..]) {
            continue;
        }
        let mut src = &bytes[start..];
        let decoder = flate2::bufread::ZlibDecoder::new(&mut src);
        let mut level = std::io::BufReader::new(Counted {
            inner: decoder,
            total: &total,
        });
        drain(&mut level, &total, cap, 1);
        drop(level);
        if total.get() > cap {
            break;
        }
        // Past the compressed data: it is not PDF syntax.
        at = (bytes.len() - src.len()).max(start + 1);
    }
    total.get()
}

/// PDF text on its own thread: a panic or a hang in the extractor gives an error.
fn pdf_text(bytes: Vec<u8>, timeout: Duration) -> Result<String, ExtractError> {
    let unpacked = pdf_unpacked_size(&bytes, MAX_PDF_UNPACKED_BYTES);
    if unpacked > MAX_PDF_UNPACKED_BYTES {
        return Err(ExtractError::UnpacksTooLarge(MAX_PDF_UNPACKED_BYTES));
    }
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("search-pdf".into())
        .spawn(move || {
            let r = std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(&bytes));
            let _ = tx.send(r);
        })
        .map_err(|e| ExtractError::Io(e.to_string()))?;
    match rx.recv_timeout(timeout) {
        Ok(Ok(Ok(text))) => Ok(text),
        Ok(Ok(Err(e))) => Err(ExtractError::Unreadable(e.to_string())),
        Ok(Err(_)) => Err(ExtractError::Unreadable("the PDF reader failed".into())),
        Err(_) => Err(ExtractError::TimedOut),
    }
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
        let r = pdf_text(b"%PDF-1.4 garbage".to_vec(), PDF_TIMEOUT);
        assert!(matches!(r, Err(ExtractError::Unreadable(_))), "{r:?}");
    }

    #[test]
    fn a_real_pdf_gives_its_text() {
        let pdf = tiny_pdf("Quarterly budget");
        let text = pdf_text(pdf, PDF_TIMEOUT).unwrap();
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
        assert_eq!(pdf_unpacked_size(&pdf, u64::MAX), page);
        // Twice packed: both levels count.
        let twice = packed_pdf("Quarterly budget", 1 << 20, true);
        let size = pdf_unpacked_size(&twice, u64::MAX);
        assert!(size > page && size < page + page / 50, "{size}");
        // Counting stops soon after the cap.
        assert!(pdf_unpacked_size(&pdf, 1000) < 100_000);
        // Unpacked PDFs and files without streams count nothing.
        assert_eq!(pdf_unpacked_size(&tiny_pdf("x"), u64::MAX), 0);
        assert_eq!(pdf_unpacked_size(b"endstream stream\nx\x9c", u64::MAX), 0);
        // Under the cap the text is read.
        let text = pdf_text(pdf, PDF_TIMEOUT).unwrap();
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
                pdf_text(bomb, PDF_TIMEOUT),
                Err(ExtractError::UnpacksTooLarge(MAX_PDF_UNPACKED_BYTES))
            );
            assert!(t0.elapsed() < Duration::from_secs(10), "{:?}", t0.elapsed());
        }
    }

    /// A one-page PDF with `text` in Helvetica, built with lopdf.
    pub(crate) fn tiny_pdf(text: &str) -> Vec<u8> {
        use lopdf::content::{Content, Operation};
        use lopdf::{dictionary, Document, Object, Stream};
        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        });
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
