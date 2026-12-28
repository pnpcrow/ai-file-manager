//! Capture facts from a JPEG, TIFF, or HEIC file.
//!
//! The TIFF IFD parser is local: no extra crate is linked. Offsets stay inside
//! the bytes that were read, IFD chains are bounded, and a cycle or a short
//! buffer is "no facts" rather than a panic. The file is opened with
//! [`crate::fs_safe::open_regular`] on a worker.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// How many leading bytes one photo read may copy.
pub const READ_CAP: u64 = 1024 * 1024;
/// JPEG segments or HEIF boxes one scan may visit.
const MAX_SCAN_PARTS: usize = 4096;
/// Largest Exif block copied into memory.
const MAX_EXIF_BLOCK: u64 = READ_CAP;
/// How far into the file a scan may look.
const MAX_SCAN_BYTES: u64 = 64 * 1024 * 1024;
const MAX_IFDS: usize = 16;
const MAX_ENTRIES: usize = 256;

const MAKE: u16 = 0x010F;
const MODEL: u16 = 0x0110;
const WIDTH: u16 = 0x0100;
const HEIGHT: u16 = 0x0101;
const EXIF_IFD: u16 = 0x8769;
const GPS_IFD: u16 = 0x8825;
const DATE_ORIGINAL: u16 = 0x9003;
const DATE_DIGITIZED: u16 = 0x9004;
const DATE_TIME: u16 = 0x0132;
const PIXEL_X: u16 = 0xA002;
const PIXEL_Y: u16 = 0xA003;
const LAT_REF: u16 = 1;
const LAT: u16 = 2;
const LON_REF: u16 = 3;
const LON: u16 = 4;

/// Rows the pane shows. Missing facts are `None` and the row is left out.
#[derive(Debug, Clone, PartialEq)]
pub struct PhotoInfo {
    pub taken: Option<String>,
    pub camera: Option<String>,
    pub resolution: Option<String>,
    pub location: Option<String>,
}

impl PhotoInfo {
    fn any(&self) -> bool {
        self.taken.is_some()
            || self.camera.is_some()
            || self.resolution.is_some()
            || self.location.is_some()
    }
}

/// Reads `path` off the caller and returns the facts, or nothing.
pub fn read_photo(path: &Path) -> Option<PhotoInfo> {
    let mut file = crate::fs_safe::open_regular(path, true).ok()?;
    let mut magic = [0u8; 12];
    let n = file.read(&mut magic).ok()?;
    file.seek(SeekFrom::Start(0)).ok()?;
    if n >= 2 && magic[0] == 0xFF && magic[1] == 0xD8 {
        return jpeg_exif(&mut file).and_then(|bytes| parse_exif(&bytes));
    }
    if n >= 4 && is_tiff(&magic[..n.min(4)]) {
        return tiff_exif(&mut file);
    }
    if n >= 12 && &magic[4..8] == b"ftyp" {
        if let Some(bytes) = heif_exif(&mut file) {
            return parse_exif(&bytes);
        }
    }
    file.seek(SeekFrom::Start(0)).ok()?;
    let mut bytes = Vec::new();
    file.take(READ_CAP).read_to_end(&mut bytes).ok()?;
    parse_exif(&bytes)
}

fn read_at(file: &mut (impl Read + Seek), at: u64, len: usize) -> Option<Vec<u8>> {
    let end = at.checked_add(len as u64)?;
    if at > MAX_SCAN_BYTES || end > MAX_SCAN_BYTES {
        return None;
    }
    file.seek(SeekFrom::Start(at)).ok()?;
    let mut buf = vec![0u8; len];
    file.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn jpeg_exif(file: &mut (impl Read + Seek)) -> Option<Vec<u8>> {
    file.seek(SeekFrom::Start(2)).ok()?;
    let mut scanned = 2u64;
    for _ in 0..MAX_SCAN_PARTS {
        if scanned >= MAX_SCAN_BYTES {
            return None;
        }
        let mut marker = [0u8; 1];
        loop {
            if scanned >= MAX_SCAN_BYTES {
                return None;
            }
            file.read_exact(&mut marker).ok()?;
            scanned += 1;
            if marker[0] != 0xFF {
                return None;
            }
            if scanned >= MAX_SCAN_BYTES {
                return None;
            }
            file.read_exact(&mut marker).ok()?;
            scanned += 1;
            if marker[0] != 0xFF {
                break;
            }
        }
        let code = marker[0];
        if code == 0xDA || code == 0xD9 {
            return None;
        }
        if code == 0x01 || (0xD0..=0xD8).contains(&code) {
            continue;
        }
        if scanned.saturating_add(2) > MAX_SCAN_BYTES {
            return None;
        }
        let mut len_bytes = [0u8; 2];
        file.read_exact(&mut len_bytes).ok()?;
        scanned += 2;
        let len = u16::from_be_bytes(len_bytes) as u64;
        if len < 2 {
            return None;
        }
        let payload = len - 2;
        if scanned.saturating_add(payload) > MAX_SCAN_BYTES {
            return None;
        }
        if code == 0xE1 && payload >= 6 {
            let take = payload.min(MAX_EXIF_BLOCK) as usize;
            let mut body = vec![0u8; take];
            file.read_exact(&mut body).ok()?;
            if body.starts_with(b"Exif\0\0") {
                let mut out = b"Exif\0\0".to_vec();
                out.extend_from_slice(&body[6..]);
                return Some(out);
            }
            if payload > take as u64 {
                file.seek(SeekFrom::Current((payload - take as u64) as i64))
                    .ok()?;
            }
        } else {
            file.seek(SeekFrom::Current(payload as i64)).ok()?;
        }
        scanned += payload;
    }
    None
}

fn tiff_exif(file: &mut (impl Read + Seek)) -> Option<PhotoInfo> {
    let header = read_at(file, 0, 8)?;
    if !is_tiff(&header) {
        return None;
    }
    let be = header.starts_with(b"MM");
    let ifd0 = read_u32(&header, 4, be)? as u64;
    let mut ranges = vec![(0u64, 8u64)];
    let mut seen = Vec::new();
    collect_ifd_ranges(file, ifd0, be, &mut ranges, &mut seen, true)?;
    let pieces = read_ranges(file, &ranges)?;
    parse_tiff_pieces(&pieces)
}

fn collect_ifd_ranges(
    file: &mut (impl Read + Seek),
    at: u64,
    be: bool,
    ranges: &mut Vec<(u64, u64)>,
    seen: &mut Vec<u64>,
    main: bool,
) -> Option<()> {
    // A pointer back to an IFD already read is a cycle. Stop, as `walk_ifd` does.
    if seen.contains(&at) {
        return Some(());
    }
    if ranges.len() > MAX_SCAN_PARTS || at > MAX_SCAN_BYTES {
        return None;
    }
    // The visit cap stops further IFDs and keeps the ranges already collected,
    // the same way `walk_ifd` keeps facts already read.
    if seen.len() >= MAX_IFDS {
        return Some(());
    }
    seen.push(at);
    let count_bytes = read_at(file, at, 2)?;
    let count = read_u16(&count_bytes, 0, be)? as usize;
    if count > MAX_ENTRIES {
        return None;
    }
    let table_len = 2 + count as u64 * 12 + 4;
    ranges.push((at, table_len));
    let table = read_at(file, at, table_len as usize)?;
    let mut nested = Vec::new();
    for i in 0..count {
        let entry = 2 + i * 12;
        let tag = read_u16(&table, entry, be)?;
        let kind = read_u16(&table, entry + 2, be)?;
        let n = read_u32(&table, entry + 4, be)?;
        let raw = read_u32(&table, entry + 8, be)?;
        if let Some(unit) = unit_size(kind) {
            let len = n.saturating_mul(unit) as u64;
            if len > 4 {
                ranges.push((raw as u64, len.min(MAX_EXIF_BLOCK)));
            }
        }
        if main && (tag == EXIF_IFD || tag == GPS_IFD) && kind == 4 && n == 1 {
            nested.push((raw as u64, tag == GPS_IFD));
        }
    }
    for (off, gps) in nested {
        collect_ifd_ranges(file, off, be, ranges, seen, main && !gps)?;
    }
    Some(())
}

fn read_ranges(
    file: &mut (impl Read + Seek),
    ranges: &[(u64, u64)],
) -> Option<Vec<(u64, Vec<u8>)>> {
    let mut pieces = Vec::new();
    for (at, len) in ranges {
        let stop = at.checked_add(*len)?;
        if stop > MAX_SCAN_BYTES {
            return None;
        }
        pieces.push((*at, read_at(file, *at, *len as usize)?));
    }
    (!pieces.is_empty()).then_some(pieces)
}

fn heif_exif(file: &mut (impl Read + Seek)) -> Option<Vec<u8>> {
    let mut at = 0u64;
    let mut meta = None;
    for _ in 0..MAX_SCAN_PARTS {
        if at >= MAX_SCAN_BYTES {
            break;
        }
        let head = read_at(file, at, 8)?;
        let mut size = u32::from_be_bytes(head[0..4].try_into().ok()?) as u64;
        let kind = &head[4..8];
        let mut header = 8u64;
        if size == 1 {
            let wide = read_at(file, at + 8, 8)?;
            size = u64::from_be_bytes(wide.try_into().ok()?);
            header = 16;
        } else if size == 0 {
            // ISO BMFF: size 0 means the box runs to the end of the file.
            size = file.seek(SeekFrom::End(0)).ok()?.checked_sub(at)?;
        }
        if size < header {
            return None;
        }
        if kind == b"meta" {
            meta = Some((at + header, size - header));
            break;
        }
        at = at.checked_add(size)?;
    }
    let (meta_at, meta_len) = meta?;
    if meta_at > MAX_SCAN_BYTES || meta_len > MAX_SCAN_BYTES {
        return None;
    }
    // meta is a FullBox: version and flags, then child boxes.
    let body_at = meta_at.checked_add(4)?;
    let body_len = meta_len.checked_sub(4)?;
    let body_end = body_at.checked_add(body_len)?;
    if body_end > MAX_SCAN_BYTES {
        return None;
    }
    // Walk child boxes in the file. Do not copy the whole meta body.
    let mut iinf = None;
    let mut iloc = None;
    let mut at = body_at;
    for _ in 0..MAX_SCAN_PARTS {
        if at + 8 > body_end || at >= MAX_SCAN_BYTES {
            break;
        }
        let (size, header, kind) = heif_box_header(file, at, body_end)?;
        let payload_at = at.checked_add(header)?;
        let payload_len = size.checked_sub(header)?;
        if payload_len > MAX_SCAN_BYTES {
            return None;
        }
        if kind == *b"iinf" {
            iinf = Some(read_at(file, payload_at, payload_len as usize)?);
        } else if kind == *b"iloc" {
            iloc = Some(read_at(file, payload_at, payload_len as usize)?);
        }
        if iinf.is_some() && iloc.is_some() {
            break;
        }
        at = at.checked_add(size)?;
    }
    let iinf = iinf?;
    let iloc = iloc?;
    let (exif_id, _) = heif_exif_item_from_iinf(&iinf)?;
    let (offset, length) = heif_iloc_extent_from_iloc(&iloc, exif_id)?;
    let end = offset.checked_add(length)?;
    if length == 0 || length > MAX_EXIF_BLOCK || end > MAX_SCAN_BYTES {
        return None;
    }
    read_at(file, offset, length as usize)
}

fn heif_box_header(
    file: &mut (impl Read + Seek),
    at: u64,
    limit: u64,
) -> Option<(u64, u64, [u8; 4])> {
    let head = read_at(file, at, 8)?;
    let mut size = u32::from_be_bytes(head[0..4].try_into().ok()?) as u64;
    let kind = head[4..8].try_into().ok()?;
    let mut header = 8u64;
    if size == 1 {
        let wide = read_at(file, at + 8, 8)?;
        size = u64::from_be_bytes(wide.try_into().ok()?);
        header = 16;
    } else if size == 0 {
        size = limit.checked_sub(at)?;
    }
    if size < header || at.checked_add(size)? > limit {
        return None;
    }
    Some((size, header, kind))
}

fn heif_boxes(body: &[u8]) -> Vec<(usize, &[u8], &[u8])> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + 8 <= body.len() && out.len() < MAX_SCAN_PARTS {
        let mut size = u32::from_be_bytes(body[at..at + 4].try_into().unwrap()) as usize;
        let mut header = 8usize;
        if size == 1 {
            let Some(wide_end) = at.checked_add(16) else {
                break;
            };
            if wide_end > body.len() {
                break;
            }
            let wide = u64::from_be_bytes(body[at + 8..wide_end].try_into().unwrap());
            if wide > usize::MAX as u64 {
                break;
            }
            size = wide as usize;
            header = 16;
        } else if size == 0 {
            size = body.len() - at;
        }
        let Some(end) = at.checked_add(size) else {
            break;
        };
        if size < header || end > body.len() {
            break;
        }
        out.push((at, &body[at + 4..at + 8], &body[at + header..end]));
        at = end;
    }
    out
}

fn heif_exif_item_from_iinf(iinf: &[u8]) -> Option<(u32, ())> {
    if iinf.len() < 6 {
        return None;
    }
    let version = iinf[0];
    let mut at = 4usize;
    let count = if version == 0 {
        let n = u16::from_be_bytes(iinf.get(at..at + 2)?.try_into().ok()?) as usize;
        at += 2;
        n
    } else {
        let n = u32::from_be_bytes(iinf.get(at..at + 4)?.try_into().ok()?) as usize;
        at += 4;
        n
    };
    let rest = iinf.get(at..)?;
    for (_, kind, payload) in heif_boxes(rest).into_iter().take(count.min(MAX_SCAN_PARTS)) {
        if kind != b"infe" || payload.len() < 8 {
            continue;
        }
        let ver = payload[0];
        if ver >= 2 {
            let id = if ver == 2 {
                u16::from_be_bytes(payload.get(4..6)?.try_into().ok()?) as u32
            } else {
                u32::from_be_bytes(payload.get(4..8)?.try_into().ok()?)
            };
            let type_at = if ver == 2 { 8 } else { 10 };
            if payload.get(type_at..type_at + 4) == Some(b"Exif") {
                return Some((id, ()));
            }
        }
    }
    None
}

fn heif_iloc_extent_from_iloc(iloc: &[u8], want: u32) -> Option<(u64, u64)> {
    if iloc.len() < 8 {
        return None;
    }
    let version = iloc[0];
    let offset_size = iloc[4] >> 4;
    let length_size = iloc[4] & 0x0F;
    let base_size = iloc[5] >> 4;
    let index_size = if version == 1 || version == 2 {
        iloc[5] & 0x0F
    } else {
        0
    };
    let mut at = 6usize;
    let count = if version < 2 {
        let n = u16::from_be_bytes(iloc.get(at..at + 2)?.try_into().ok()?) as usize;
        at += 2;
        n
    } else {
        let n = u32::from_be_bytes(iloc.get(at..at + 4)?.try_into().ok()?) as usize;
        at += 4;
        n
    };
    for _ in 0..count.min(MAX_SCAN_PARTS) {
        let id = if version < 2 {
            let id = u16::from_be_bytes(iloc.get(at..at + 2)?.try_into().ok()?) as u32;
            at += 2;
            id
        } else {
            let id = u32::from_be_bytes(iloc.get(at..at + 4)?.try_into().ok()?);
            at += 4;
            id
        };
        if version == 1 || version == 2 {
            at += 2;
        }
        at += 2; // data_reference_index
        let base = read_var(iloc, &mut at, base_size)?;
        let extents = u16::from_be_bytes(iloc.get(at..at + 2)?.try_into().ok()?) as usize;
        at += 2;
        for _ in 0..extents.min(8) {
            if index_size > 0 {
                at += index_size as usize;
            }
            let offset = read_var(iloc, &mut at, offset_size)?;
            let length = read_var(iloc, &mut at, length_size)?;
            if id == want {
                return Some((base.saturating_add(offset), length));
            }
        }
    }
    None
}

fn read_var(buf: &[u8], at: &mut usize, size: u8) -> Option<u64> {
    let size = size as usize;
    if size == 0 {
        return Some(0);
    }
    let slice = buf.get(*at..*at + size)?;
    *at += size;
    let mut value = 0u64;
    for byte in slice {
        value = (value << 8) | u64::from(*byte);
    }
    Some(value)
}

pub struct Job {
    pub rx: std::sync::mpsc::Receiver<Option<PhotoInfo>>,
}

/// Starts the read on a worker and returns at once.
pub fn begin(path: std::path::PathBuf) -> Job {
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("photo-info".into())
        .spawn(move || {
            let _ = tx.send(read_photo(&path));
        });
    if spawned.is_err() {
        let (tx, rx) = std::sync::mpsc::channel();
        let _ = tx.send(None);
        return Job { rx };
    }
    Job { rx }
}

/// Facts in `bytes`, which may be a JPEG, a TIFF, or a container with an
/// `Exif` box. Hostile input returns `None`.
pub fn parse_exif(bytes: &[u8]) -> Option<PhotoInfo> {
    let tiff = tiff_bytes(bytes)?;
    let info = parse_tiff(tiff)?;
    info.any().then_some(info)
}

fn tiff_bytes(bytes: &[u8]) -> Option<&[u8]> {
    if let Some(at) = find_sub(bytes, b"Exif\0\0") {
        let rest = bytes.get(at + 6..)?;
        if is_tiff(rest) {
            return Some(rest);
        }
    }
    is_tiff(bytes).then_some(bytes)
}

fn is_tiff(bytes: &[u8]) -> bool {
    matches!(bytes.get(..4), Some(b"II*\0") | Some(b"MM\0*"))
}

fn find_sub(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

enum Source<'a> {
    Flat(&'a [u8]),
    Pieces(&'a [(u64, Vec<u8>)]),
}

impl Source<'_> {
    fn span(&self) -> usize {
        match self {
            Self::Flat(buf) => buf.len(),
            Self::Pieces(pieces) => pieces
                .iter()
                .map(|(at, bytes)| (*at as usize).saturating_add(bytes.len()))
                .max()
                .unwrap_or(0),
        }
    }

    fn copy(&self, at: usize, len: usize) -> Option<Vec<u8>> {
        match self {
            Self::Flat(buf) => buf.get(at..at.checked_add(len)?).map(|s| s.to_vec()),
            Self::Pieces(pieces) => {
                let start = at as u64;
                let end = start.checked_add(len as u64)?;
                for (piece_at, bytes) in *pieces {
                    let piece_end = piece_at.checked_add(bytes.len() as u64)?;
                    if start >= *piece_at && end <= piece_end {
                        let off = (start - *piece_at) as usize;
                        return Some(bytes[off..off + len].to_vec());
                    }
                }
                None
            }
        }
    }
}

struct Cursor<'a> {
    source: Source<'a>,
    be: bool,
}

impl<'a> Cursor<'a> {
    fn new(buf: &'a [u8]) -> Option<Self> {
        Self::from_source(Source::Flat(buf))
    }

    fn from_pieces(pieces: &'a [(u64, Vec<u8>)]) -> Option<Self> {
        Self::from_source(Source::Pieces(pieces))
    }

    fn from_source(source: Source<'a>) -> Option<Self> {
        let head = source.copy(0, 4)?;
        let be = match head.get(..2)? {
            b"II" => false,
            b"MM" => true,
            _ => return None,
        };
        let mark = read_u16(&head, 2, be)?;
        if mark != 42 {
            return None;
        }
        Some(Self { source, be })
    }

    fn bytes(&self, at: usize, len: usize) -> Option<Vec<u8>> {
        self.source.copy(at, len)
    }

    fn u16(&self, at: usize) -> Option<u16> {
        let bytes = self.bytes(at, 2)?;
        read_u16(&bytes, 0, self.be)
    }

    fn u32(&self, at: usize) -> Option<u32> {
        let bytes = self.bytes(at, 4)?;
        read_u32(&bytes, 0, self.be)
    }
}

fn parse_tiff_pieces(pieces: &[(u64, Vec<u8>)]) -> Option<PhotoInfo> {
    let cur = Cursor::from_pieces(pieces)?;
    parse_tiff_cursor(&cur)
}

fn read_u16(buf: &[u8], at: usize, be: bool) -> Option<u16> {
    let b = buf.get(at..at + 2)?;
    Some(if be {
        u16::from_be_bytes([b[0], b[1]])
    } else {
        u16::from_le_bytes([b[0], b[1]])
    })
}

fn read_u32(buf: &[u8], at: usize, be: bool) -> Option<u32> {
    let b = buf.get(at..at + 4)?;
    Some(if be {
        u32::from_be_bytes([b[0], b[1], b[2], b[3]])
    } else {
        u32::from_le_bytes([b[0], b[1], b[2], b[3]])
    })
}

struct Facts {
    taken: Option<String>,
    make: Option<String>,
    model: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    lat: Option<f64>,
    lon: Option<f64>,
    lat_south: bool,
    lon_west: bool,
}

fn parse_tiff(buf: &[u8]) -> Option<PhotoInfo> {
    let cur = Cursor::new(buf)?;
    parse_tiff_cursor(&cur)
}

fn parse_tiff_cursor(cur: &Cursor<'_>) -> Option<PhotoInfo> {
    let mut facts = Facts {
        taken: None,
        make: None,
        model: None,
        width: None,
        height: None,
        lat: None,
        lon: None,
        lat_south: false,
        lon_west: false,
    };
    let mut seen = Vec::new();
    let root = cur.u32(4)? as usize;
    walk_ifd(cur, root, &mut seen, &mut facts, false, true);
    if facts.taken.is_none()
        && facts.make.is_none()
        && facts.model.is_none()
        && facts.width.is_none()
        && facts.height.is_none()
        && facts.lat.is_none()
        && facts.lon.is_none()
    {
        return None;
    }
    let camera = match (facts.make.as_deref(), facts.model.as_deref()) {
        (Some(make), Some(model)) => Some(format!("{make} {model}")),
        (Some(make), None) => Some(make.to_string()),
        (None, Some(model)) => Some(model.to_string()),
        (None, None) => None,
    };
    let resolution = match (facts.width, facts.height) {
        (Some(w), Some(h)) if w > 0 && h > 0 => Some(format!("{w}×{h}")),
        _ => None,
    };
    let location = match (facts.lat, facts.lon) {
        (Some(lat), Some(lon)) => {
            let lat = if facts.lat_south {
                -lat.abs()
            } else {
                lat.abs()
            };
            let lon = if facts.lon_west {
                -lon.abs()
            } else {
                lon.abs()
            };
            Some(format!("{lat:.5}, {lon:.5}"))
        }
        _ => None,
    };
    Some(PhotoInfo {
        taken: facts.taken,
        camera,
        resolution,
        location,
    })
}

/// One IFD. A broken IFD is skipped. Facts already gathered stay.
/// `main` is IFD0 and the Exif IFD. The next IFD (the thumbnail) is not main,
/// so its width and height are not the photo's resolution.
fn walk_ifd(
    cur: &Cursor<'_>,
    at: usize,
    seen: &mut Vec<usize>,
    facts: &mut Facts,
    gps: bool,
    main: bool,
) {
    if at >= cur.source.span() || seen.len() >= MAX_IFDS || seen.contains(&at) {
        return;
    }
    seen.push(at);
    let Some(count) = cur.u16(at) else {
        return;
    };
    let count = count as usize;
    if count > MAX_ENTRIES {
        return;
    }
    let Some(table) = at.checked_add(2) else {
        return;
    };
    let Some(bytes) = count.checked_mul(12) else {
        return;
    };
    let Some(next_at) = table.checked_add(bytes) else {
        return;
    };
    if next_at
        .checked_add(4)
        .map(|end| end > cur.source.span())
        .unwrap_or(true)
    {
        return;
    }
    let mut nested = Vec::new();
    for i in 0..count {
        let entry = table + i * 12;
        let Some(tag) = cur.u16(entry) else {
            return;
        };
        let Some(kind) = cur.u16(entry + 2) else {
            return;
        };
        let Some(n) = cur.u32(entry + 4) else {
            return;
        };
        let Some(raw) = cur.u32(entry + 8) else {
            return;
        };
        if gps {
            read_gps(cur, tag, kind, n, raw, facts);
        } else {
            read_main(
                cur,
                IfdEntry {
                    tag,
                    kind,
                    count: n,
                    raw,
                },
                facts,
                main,
                &mut nested,
            );
        }
    }
    for (off, is_gps) in nested {
        walk_ifd(cur, off, seen, facts, is_gps, main && !is_gps);
    }
    if main {
        if let Some(next) = cur.u32(next_at).filter(|next| *next != 0) {
            walk_ifd(cur, next as usize, seen, facts, false, false);
        }
    }
}

struct IfdEntry {
    tag: u16,
    kind: u16,
    count: u32,
    raw: u32,
}

fn read_main(
    cur: &Cursor<'_>,
    entry: IfdEntry,
    facts: &mut Facts,
    main: bool,
    nested: &mut Vec<(usize, bool)>,
) {
    let IfdEntry {
        tag,
        kind,
        count: n,
        raw,
    } = entry;
    match tag {
        MAKE => facts.make = ascii_value(cur, kind, n, raw),
        MODEL => facts.model = ascii_value(cur, kind, n, raw),
        DATE_ORIGINAL => facts.taken = ascii_value(cur, kind, n, raw),
        DATE_DIGITIZED | DATE_TIME if facts.taken.is_none() => {
            facts.taken = ascii_value(cur, kind, n, raw);
        }
        WIDTH | PIXEL_X if main => {
            facts.width = facts.width.or_else(|| int_value(cur, kind, n, raw));
        }
        HEIGHT | PIXEL_Y if main => {
            facts.height = facts.height.or_else(|| int_value(cur, kind, n, raw));
        }
        EXIF_IFD | GPS_IFD if kind == 4 && n == 1 => {
            nested.push((raw as usize, tag == GPS_IFD));
        }
        _ => {}
    }
}

fn read_gps(cur: &Cursor<'_>, tag: u16, kind: u16, n: u32, raw: u32, facts: &mut Facts) {
    match tag {
        LAT_REF => {
            if let Some(text) = ascii_value(cur, kind, n, raw) {
                facts.lat_south = text.eq_ignore_ascii_case("S");
            }
        }
        LON_REF => {
            if let Some(text) = ascii_value(cur, kind, n, raw) {
                facts.lon_west = text.eq_ignore_ascii_case("W");
            }
        }
        LAT if kind == 5 && n == 3 => {
            if let Some(v) = rationals(cur, raw, 3) {
                facts.lat = Some(dms(&v));
            }
        }
        LON if kind == 5 && n == 3 => {
            if let Some(v) = rationals(cur, raw, 3) {
                facts.lon = Some(dms(&v));
            }
        }
        _ => {}
    }
}

fn dms(v: &[f64]) -> f64 {
    let d = v.first().copied().unwrap_or(0.0);
    let m = v.get(1).copied().unwrap_or(0.0);
    let s = v.get(2).copied().unwrap_or(0.0);
    d + m / 60.0 + s / 3600.0
}

fn unit_size(kind: u16) -> Option<u32> {
    Some(match kind {
        1 | 2 | 6 | 7 => 1,
        3 | 8 => 2,
        4 | 9 | 11 => 4,
        5 | 10 | 12 => 8,
        _ => return None,
    })
}

fn payload(cur: &Cursor<'_>, kind: u16, n: u32, raw: u32) -> Option<Vec<u8>> {
    let unit = unit_size(kind)?;
    let len = n.checked_mul(unit)?;
    if len <= 4 {
        return None;
    }
    cur.bytes(raw as usize, len as usize)
}

fn ascii_value(cur: &Cursor<'_>, kind: u16, n: u32, raw: u32) -> Option<String> {
    if kind != 2 || n == 0 || n > 256 {
        return None;
    }
    let bytes = if n <= 4 {
        let packed = if cur.be {
            raw.to_be_bytes()
        } else {
            raw.to_le_bytes()
        };
        let take = (n as usize).min(4);
        packed[..take].to_vec()
    } else {
        payload(cur, kind, n, raw)?
    };
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    let text = String::from_utf8_lossy(&bytes[..end]).trim().to_string();
    (!text.is_empty()).then_some(text)
}

fn int_value(cur: &Cursor<'_>, kind: u16, n: u32, raw: u32) -> Option<u32> {
    if n != 1 {
        return None;
    }
    match kind {
        3 => Some(if cur.be { raw >> 16 } else { raw & 0xffff }),
        4 => Some(raw),
        _ => None,
    }
}

fn rationals(cur: &Cursor<'_>, at: u32, n: u32) -> Option<Vec<f64>> {
    let start = at as usize;
    let bytes = (n as usize).checked_mul(8)?;
    let slice = cur.bytes(start, bytes)?;
    let mut out = Vec::new();
    for i in 0..n as usize {
        let num = read_u32(&slice, i * 8, cur.be)?;
        let den = read_u32(&slice, i * 8 + 4, cur.be)?;
        if den == 0 {
            return None;
        }
        out.push(f64::from(num) / f64::from(den));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageEncoder;

    fn put_u16(buf: &mut Vec<u8>, v: u16, be: bool) {
        buf.extend_from_slice(&if be { v.to_be_bytes() } else { v.to_le_bytes() });
    }
    fn put_u32(buf: &mut Vec<u8>, v: u32, be: bool) {
        buf.extend_from_slice(&if be { v.to_be_bytes() } else { v.to_le_bytes() });
    }

    /// One IFD entry. `data` longer than 4 bytes is stored at `data_at`.
    fn entry(buf: &mut Vec<u8>, tag: u16, kind: u16, n: u32, value: u32, be: bool) {
        put_u16(buf, tag, be);
        put_u16(buf, kind, be);
        put_u32(buf, n, be);
        put_u32(buf, value, be);
    }

    fn sample_tiff(be: bool) -> Vec<u8> {
        // Layout: header, IFD0 (4 entries), Exif IFD (3), GPS IFD (4), then strings and rationals.
        let mut buf = Vec::new();
        buf.extend_from_slice(if be { b"MM\0*" } else { b"II*\0" });
        put_u32(&mut buf, 8, be);
        // IFD0 at 8: Make, Model, ExifIFD, GPS. Sorted by tag.
        put_u16(&mut buf, 4, be);
        // Offsets filled after we know where the strings live. Placeholders first.
        let ifd0 = buf.len();
        for _ in 0..4 {
            entry(&mut buf, 0, 0, 0, 0, be);
        }
        put_u32(&mut buf, 0, be);
        let exif_at = buf.len();
        put_u16(&mut buf, 3, be);
        let exif_entries = buf.len();
        for _ in 0..3 {
            entry(&mut buf, 0, 0, 0, 0, be);
        }
        put_u32(&mut buf, 0, be);
        let gps_at = buf.len();
        put_u16(&mut buf, 4, be);
        let gps_entries = buf.len();
        for _ in 0..4 {
            entry(&mut buf, 0, 0, 0, 0, be);
        }
        put_u32(&mut buf, 0, be);
        let make_at = buf.len();
        buf.extend_from_slice(b"Canon\0");
        let model_at = buf.len();
        buf.extend_from_slice(b"EOS R\0");
        let date_at = buf.len();
        buf.extend_from_slice(b"2024:05:06 07:08:09\0");
        let lat_at = buf.len();
        // 37 deg, 30 min, 0 sec
        for (num, den) in [(37u32, 1u32), (30, 1), (0, 1)] {
            put_u32(&mut buf, num, be);
            put_u32(&mut buf, den, be);
        }
        let lon_at = buf.len();
        for (num, den) in [(127u32, 1u32), (0, 1), (0, 1)] {
            put_u32(&mut buf, num, be);
            put_u32(&mut buf, den, be);
        }

        let mut ifd = Vec::new();
        entry(&mut ifd, MAKE, 2, 6, make_at as u32, be);
        entry(&mut ifd, MODEL, 2, 6, model_at as u32, be);
        entry(&mut ifd, EXIF_IFD, 4, 1, exif_at as u32, be);
        entry(&mut ifd, GPS_IFD, 4, 1, gps_at as u32, be);
        buf[ifd0..ifd0 + ifd.len()].copy_from_slice(&ifd);

        let mut exif = Vec::new();
        entry(&mut exif, DATE_ORIGINAL, 2, 20, date_at as u32, be);
        entry(&mut exif, PIXEL_X, 4, 1, 4000, be);
        entry(&mut exif, PIXEL_Y, 4, 1, 3000, be);
        buf[exif_entries..exif_entries + exif.len()].copy_from_slice(&exif);

        let mut gps = Vec::new();
        // "N" fits in the value field.
        let n_ref = if be {
            u32::from(b'N') << 24
        } else {
            u32::from(b'N')
        };
        let e_ref = if be {
            u32::from(b'E') << 24
        } else {
            u32::from(b'E')
        };
        entry(&mut gps, LAT_REF, 2, 2, n_ref, be);
        entry(&mut gps, LAT, 5, 3, lat_at as u32, be);
        entry(&mut gps, LON_REF, 2, 2, e_ref, be);
        entry(&mut gps, LON, 5, 3, lon_at as u32, be);
        buf[gps_entries..gps_entries + gps.len()].copy_from_slice(&gps);
        buf
    }

    fn jpeg_with(exif: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 90);
        enc.set_exif_metadata(exif.to_vec()).unwrap();
        enc.write_image(&[255, 0, 0], 1, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        bytes
    }

    #[test]
    fn both_endians_yield_date_camera_and_gps() {
        for be in [false, true] {
            let tiff = sample_tiff(be);
            let jpeg = jpeg_with(&tiff);
            let info = parse_exif(&jpeg).unwrap_or_else(|| panic!("endian {be}"));
            assert_eq!(info.taken.as_deref(), Some("2024:05:06 07:08:09"));
            assert_eq!(info.camera.as_deref(), Some("Canon EOS R"));
            assert_eq!(info.resolution.as_deref(), Some("4000×3000"));
            let loc = info.location.unwrap();
            assert!(loc.starts_with("37.5"), "{loc}");
            assert!(loc.contains("127."), "{loc}");
        }
    }

    #[test]
    fn truncated_cyclic_and_wild_offsets_are_absent() {
        let short = b"II*\0\x08\x00\x00\x00\x10\x00";
        assert!(parse_exif(short).is_none());
        // IFD at 8 points its next offset back at 8.
        let mut cycle = Vec::new();
        cycle.extend_from_slice(b"II*\0");
        put_u32(&mut cycle, 8, false);
        put_u16(&mut cycle, 0, false);
        put_u32(&mut cycle, 8, false);
        assert!(parse_exif(&cycle).is_none());
        let mut wild = Vec::new();
        wild.extend_from_slice(b"II*\0");
        put_u32(&mut wild, 0x00ff_0000, false);
        assert!(parse_exif(&wild).is_none());
        assert!(parse_exif(&[]).is_none());
        assert!(parse_exif(b"not exif").is_none());
    }

    #[test]
    fn a_temp_jpeg_is_read_with_the_capped_reader() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("shot.jpg");
        std::fs::write(&path, jpeg_with(&sample_tiff(false))).unwrap();
        let info = read_photo(&path).expect("photo");
        assert_eq!(info.camera.as_deref(), Some("Canon EOS R"));
        assert!(info.location.is_some());
    }

    fn tiff_with_ifd0(entries: &[(u16, u16, u32, u32)], next: u32) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"II*\0");
        put_u32(&mut buf, 8, false);
        put_u16(&mut buf, entries.len() as u16, false);
        for (tag, kind, n, value) in entries {
            entry(&mut buf, *tag, *kind, *n, *value, false);
        }
        put_u32(&mut buf, next, false);
        buf
    }

    #[test]
    fn a_broken_later_ifd_keeps_the_main_facts() {
        let make = u32::from_le_bytes(*b"Can\0");
        let mut buf = tiff_with_ifd0(&[(MAKE, 2, 4, make)], 0);
        let next = buf.len() as u32;
        let next_at = buf.len() - 4;
        buf[next_at..next_at + 4].copy_from_slice(&next.to_le_bytes());
        put_u16(&mut buf, 40, false);
        let info = parse_exif(&buf).expect("main facts");
        assert_eq!(info.camera.as_deref(), Some("Can"));
    }

    #[test]
    fn a_thumbnail_ifd_does_not_supply_the_resolution() {
        let make = u32::from_le_bytes(*b"Can\0");
        let mut buf = tiff_with_ifd0(&[(MAKE, 2, 4, make)], 0);
        let thumb = buf.len() as u32;
        let next_at = buf.len() - 4;
        buf[next_at..next_at + 4].copy_from_slice(&thumb.to_le_bytes());
        put_u16(&mut buf, 2, false);
        entry(&mut buf, WIDTH, 4, 1, 160, false);
        entry(&mut buf, HEIGHT, 4, 1, 120, false);
        put_u32(&mut buf, 0, false);
        let info = parse_exif(&buf).expect("camera");
        assert_eq!(info.camera.as_deref(), Some("Can"));
        assert!(info.resolution.is_none(), "{info:?}");
    }

    #[test]
    fn an_ifd_over_the_entry_cap_is_not_read() {
        let make = u32::from_le_bytes(*b"Can\0");
        let mut buf = Vec::new();
        buf.extend_from_slice(b"II*\0");
        put_u32(&mut buf, 8, false);
        put_u16(&mut buf, (MAX_ENTRIES + 1) as u16, false);
        entry(&mut buf, MAKE, 2, 4, make, false);
        for _ in 1..=MAX_ENTRIES {
            entry(&mut buf, 0, 0, 0, 0, false);
        }
        put_u32(&mut buf, 0, false);
        assert!(
            parse_exif(&buf).is_none(),
            "MAX_ENTRIES no longer stops the IFD"
        );
    }

    fn jpeg_after_padding(exif_jpeg: &[u8], pad: usize) -> Vec<u8> {
        let mut out = vec![0xFF, 0xD8];
        let mut left = pad;
        while left > 0 {
            let payload = left.min(65_533);
            let len = (payload + 2) as u16;
            out.extend_from_slice(&[0xFF, 0xE2]);
            out.extend_from_slice(&len.to_be_bytes());
            out.resize(out.len() + payload, 0);
            left -= payload;
        }
        out.extend_from_slice(&exif_jpeg[2..]);
        out
    }

    #[test]
    fn a_jpeg_with_exif_past_one_mib_still_shows_capture_facts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("late.jpg");
        let jpeg = jpeg_after_padding(&jpeg_with(&sample_tiff(false)), 1_500_000);
        std::fs::write(&path, jpeg).unwrap();
        let info = read_photo(&path).expect("late jpeg");
        assert_eq!(info.taken.as_deref(), Some("2024:05:06 07:08:09"));
        assert_eq!(info.camera.as_deref(), Some("Canon EOS R"));
        assert_eq!(info.resolution.as_deref(), Some("4000×3000"));
        assert!(info.location.is_some());
    }

    fn tiff_with_exif_ifd_at(at: u32) -> Vec<u8> {
        let mut buf = vec![0u8; at as usize];
        buf[0..4].copy_from_slice(b"II*\0");
        buf[4..8].copy_from_slice(&8u32.to_le_bytes());
        buf[8..10].copy_from_slice(&1u16.to_le_bytes());
        entry_at(&mut buf, 10, EXIF_IFD, 4, 1, at, false);
        buf[22..26].copy_from_slice(&0u32.to_le_bytes());
        let date_at = at + 2 + 3 * 12 + 4;
        let mut exif = Vec::new();
        put_u16(&mut exif, 3, false);
        entry(&mut exif, DATE_ORIGINAL, 2, 20, date_at, false);
        entry(&mut exif, PIXEL_X, 4, 1, 4000, false);
        entry(&mut exif, PIXEL_Y, 4, 1, 3000, false);
        put_u32(&mut exif, 0, false);
        exif.extend_from_slice(b"2024:05:06 07:08:09\0");
        buf.extend_from_slice(&exif);
        buf
    }

    fn entry_at(buf: &mut [u8], at: usize, tag: u16, kind: u16, n: u32, value: u32, be: bool) {
        let mut tmp = Vec::new();
        entry(&mut tmp, tag, kind, n, value, be);
        buf[at..at + 12].copy_from_slice(&tmp);
    }

    fn cyclic_tiff(exif_at: u32, nested_back: Option<u32>) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"II*\0");
        put_u32(&mut buf, 8, false);
        put_u16(&mut buf, 1, false);
        entry(&mut buf, EXIF_IFD, 4, 1, exif_at, false);
        put_u32(&mut buf, 0, false);
        if let Some(back) = nested_back {
            put_u16(&mut buf, 1, false);
            entry(&mut buf, GPS_IFD, 4, 1, back, false);
            put_u32(&mut buf, 0, false);
        }
        buf
    }

    fn photo_info_reply(path: &std::path::Path) -> Option<PhotoInfo> {
        let job = begin(path.to_path_buf());
        job.rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("photo-info reply")
    }

    #[test]
    fn a_cyclic_tiff_does_not_overflow_the_photo_info_stack() {
        let dir = tempfile::tempdir().unwrap();
        let self_exif = dir.path().join("self-exif.tif");
        let self_gps = dir.path().join("self-gps.tif");
        let mutual = dir.path().join("mutual.tif");
        std::fs::write(&self_exif, cyclic_tiff(8, None)).unwrap();
        let mut gps = cyclic_tiff(8, None);
        gps[10..12].copy_from_slice(&GPS_IFD.to_le_bytes());
        std::fs::write(&self_gps, gps).unwrap();
        // IFD0 at 8 points at the Exif IFD at 26, which points back at IFD0.
        std::fs::write(&mutual, cyclic_tiff(26, Some(8))).unwrap();

        for path in [&self_exif, &self_gps, &mutual] {
            assert!(photo_info_reply(path).is_none(), "{}", path.display());
            let small = path.clone();
            let finished = std::thread::Builder::new()
                .name("photo-info-small".into())
                .stack_size(512 * 1024)
                .spawn(move || read_photo(&small))
                .unwrap()
                .join()
                .expect("small stack finished");
            assert!(finished.is_none(), "{}", path.display());
        }

        let sample = dir.path().join("sample.tif");
        std::fs::write(&sample, sample_tiff(false)).unwrap();
        let info = photo_info_reply(&sample).expect("sample tiff");
        assert_eq!(info.camera.as_deref(), Some("Canon EOS R"));
        assert_eq!(info.taken.as_deref(), Some("2024:05:06 07:08:09"));
    }

    #[test]
    fn a_tiff_with_the_exif_ifd_past_one_mib_still_shows_capture_facts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("late.tif");
        std::fs::write(&path, tiff_with_exif_ifd_at(1_500_000)).unwrap();
        let info = read_photo(&path).expect("late tiff");
        assert_eq!(info.taken.as_deref(), Some("2024:05:06 07:08:09"));
        assert_eq!(info.resolution.as_deref(), Some("4000×3000"));
    }

    fn box_with(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&((8 + body.len()) as u32).to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }

    fn heic_with_exif_at(exif_at: u32, tiff: &[u8]) -> Vec<u8> {
        let mut infe = vec![2, 0, 0, 0];
        infe.extend_from_slice(&1u16.to_be_bytes());
        infe.extend_from_slice(&0u16.to_be_bytes());
        infe.extend_from_slice(b"Exif");
        infe.push(0);
        let mut iinf = vec![0, 0, 0, 0];
        iinf.extend_from_slice(&1u16.to_be_bytes());
        iinf.extend_from_slice(&box_with(b"infe", &infe));
        let mut iloc = vec![0, 0, 0, 0, 0x44, 0x00];
        iloc.extend_from_slice(&1u16.to_be_bytes());
        iloc.extend_from_slice(&1u16.to_be_bytes());
        iloc.extend_from_slice(&0u16.to_be_bytes());
        iloc.extend_from_slice(&1u16.to_be_bytes());
        iloc.extend_from_slice(&exif_at.to_be_bytes());
        iloc.extend_from_slice(&(tiff.len() as u32).to_be_bytes());
        let mut meta_body = vec![0, 0, 0, 0];
        meta_body.extend_from_slice(&box_with(b"iinf", &iinf));
        meta_body.extend_from_slice(&box_with(b"iloc", &iloc));
        let mut file = Vec::new();
        file.extend_from_slice(&box_with(b"ftyp", b"heic\0\0\0\0heic"));
        let meta = box_with(b"meta", &meta_body);
        let pad_to = exif_at as usize;
        file.extend_from_slice(&meta);
        if file.len() < pad_to {
            let pad = pad_to - file.len();
            file.extend_from_slice(&box_with(b"free", &vec![0u8; pad.saturating_sub(8)]));
        }
        if file.len() < pad_to {
            file.resize(pad_to, 0);
        }
        file.extend_from_slice(tiff);
        file
    }

    #[test]
    fn a_heic_with_the_exif_item_past_one_mib_still_shows_capture_facts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("late.heic");
        let tiff = sample_tiff(false);
        let bytes = heic_with_exif_at(1_500_000, &tiff);
        std::fs::write(&path, bytes).unwrap();
        let info = read_photo(&path).expect("late heic");
        assert_eq!(info.camera.as_deref(), Some("Canon EOS R"));
        assert_eq!(info.taken.as_deref(), Some("2024:05:06 07:08:09"));
    }

    fn heic_with_iinf_after(pad: usize, tiff: &[u8]) -> Vec<u8> {
        let mut infe = vec![2, 0, 0, 0];
        infe.extend_from_slice(&1u16.to_be_bytes());
        infe.extend_from_slice(&0u16.to_be_bytes());
        infe.extend_from_slice(b"Exif");
        infe.push(0);
        let mut iinf = vec![0, 0, 0, 0];
        iinf.extend_from_slice(&1u16.to_be_bytes());
        iinf.extend_from_slice(&box_with(b"infe", &infe));
        let mut meta_body = vec![0, 0, 0, 0];
        meta_body.extend_from_slice(&box_with(b"free", &vec![0u8; pad]));
        meta_body.extend_from_slice(&box_with(b"iinf", &iinf));
        let ftyp = box_with(b"ftyp", b"heic\0\0\0\0heic");
        // iloc body is 22 bytes, so the box is 30. The Exif item starts after meta.
        let iloc_box_len = 30usize;
        let exif_at = (ftyp.len() + 8 + meta_body.len() + iloc_box_len) as u32;
        let mut iloc = vec![0, 0, 0, 0, 0x44, 0x00];
        iloc.extend_from_slice(&1u16.to_be_bytes());
        iloc.extend_from_slice(&1u16.to_be_bytes());
        iloc.extend_from_slice(&0u16.to_be_bytes());
        iloc.extend_from_slice(&1u16.to_be_bytes());
        iloc.extend_from_slice(&exif_at.to_be_bytes());
        iloc.extend_from_slice(&(tiff.len() as u32).to_be_bytes());
        let iloc_box = box_with(b"iloc", &iloc);
        assert_eq!(iloc_box.len(), iloc_box_len);
        meta_body.extend_from_slice(&iloc_box);
        let mut file = ftyp;
        file.extend_from_slice(&box_with(b"meta", &meta_body));
        assert_eq!(file.len(), exif_at as usize);
        file.extend_from_slice(tiff);
        file
    }

    #[test]
    fn a_heic_with_iinf_past_one_mib_still_shows_capture_facts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("late-iinf.heic");
        let tiff = sample_tiff(false);
        let bytes = heic_with_iinf_after(1_100_000, &tiff);
        std::fs::write(&path, bytes).unwrap();
        let info = read_photo(&path).expect("iinf past 1 MiB");
        assert_eq!(info.camera.as_deref(), Some("Canon EOS R"));
        assert_eq!(info.taken.as_deref(), Some("2024:05:06 07:08:09"));
    }

    #[test]
    fn a_jpeg_scan_stops_at_sos_and_bounds_segments() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sos.jpg");
        let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xDA, 0x00, 0x02];
        bytes.extend_from_slice(&jpeg_with(&sample_tiff(false))[2..]);
        std::fs::write(&path, bytes).unwrap();
        assert!(read_photo(&path).is_none());

        let many = dir.path().join("many.jpg");
        let mut packed = vec![0xFF, 0xD8];
        for _ in 0..5000 {
            packed.extend_from_slice(&[0xFF, 0xE2, 0x00, 0x02]);
        }
        packed.extend_from_slice(&jpeg_with(&sample_tiff(false))[2..]);
        std::fs::write(&many, packed).unwrap();
        assert!(read_photo(&many).is_none());
    }

    struct FillJpeg {
        pos: u64,
        len: u64,
    }

    impl Read for FillJpeg {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.pos >= self.len || buf.is_empty() {
                return Ok(0);
            }
            let n = buf.len().min((self.len - self.pos) as usize);
            for (i, slot) in buf.iter_mut().take(n).enumerate() {
                let at = self.pos + i as u64;
                *slot = if at == 1 { 0xD8 } else { 0xFF };
            }
            self.pos += n as u64;
            Ok(n)
        }
    }

    impl Seek for FillJpeg {
        fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
            let next = match from {
                SeekFrom::Start(at) => at as i64,
                SeekFrom::Current(delta) => self.pos as i64 + delta,
                SeekFrom::End(delta) => self.len as i64 + delta,
            };
            if next < 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "seek before start",
                ));
            }
            self.pos = next as u64;
            Ok(self.pos)
        }
    }

    #[test]
    fn a_wide_heif_box_after_another_box_does_not_overflow() {
        let mut body = Vec::new();
        body.extend_from_slice(&8u32.to_be_bytes());
        body.extend_from_slice(b"free");
        body.extend_from_slice(&1u32.to_be_bytes());
        body.extend_from_slice(b"free");
        body.extend_from_slice(&u64::MAX.to_be_bytes());
        let boxes = heif_boxes(&body);
        assert_eq!(boxes.len(), 1);
        assert_eq!(boxes[0].1, b"free");
    }

    #[test]
    fn a_heic_meta_box_with_size_zero_still_shows_capture_facts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("zero-meta.heic");
        let tiff = sample_tiff(false);
        let mut bytes = heic_with_iinf_after(0, &tiff);
        let ftyp_len = u32::from_be_bytes(bytes[0..4].try_into().unwrap()) as usize;
        assert_eq!(&bytes[ftyp_len + 4..ftyp_len + 8], b"meta");
        bytes[ftyp_len..ftyp_len + 4].copy_from_slice(&0u32.to_be_bytes());
        std::fs::write(&path, bytes).unwrap();
        let info = read_photo(&path).expect("size-zero meta");
        assert_eq!(info.camera.as_deref(), Some("Canon EOS R"));
        assert_eq!(info.taken.as_deref(), Some("2024:05:06 07:08:09"));
    }

    struct CapJpeg {
        pos: u64,
        max_read: u64,
    }

    impl Read for CapJpeg {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            let n = buf.len();
            for (i, slot) in buf.iter_mut().enumerate() {
                let at = self.pos + i as u64;
                *slot = if at == 0 {
                    0xFF
                } else if at == 1 {
                    0xD8
                } else if at + 2 == MAX_SCAN_BYTES {
                    0xE1
                } else {
                    0xFF
                };
            }
            self.pos += n as u64;
            self.max_read = self.max_read.max(self.pos);
            Ok(n)
        }
    }

    impl Seek for CapJpeg {
        fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
            let next = match from {
                SeekFrom::Start(at) => at as i64,
                SeekFrom::Current(delta) => self.pos as i64 + delta,
                SeekFrom::End(delta) => MAX_SCAN_BYTES as i64 + 64 + delta,
            };
            if next < 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "seek before start",
                ));
            }
            self.pos = next as u64;
            Ok(self.pos)
        }
    }

    #[test]
    fn a_jpeg_length_read_stops_at_the_scan_cap() {
        let mut file = CapJpeg {
            pos: 0,
            max_read: 0,
        };
        assert!(jpeg_exif(&mut file).is_none());
        assert!(
            file.max_read <= MAX_SCAN_BYTES,
            "length read passed the scan cap: {}",
            file.max_read
        );
    }

    #[test]
    fn a_jpeg_fill_run_stops_at_the_scan_cap() {
        let mut file = FillJpeg {
            pos: 0,
            len: MAX_SCAN_BYTES + 64,
        };
        assert!(jpeg_exif(&mut file).is_none());
        assert!(
            file.pos <= MAX_SCAN_BYTES + 8,
            "fill scan read past the cap: {}",
            file.pos
        );
    }

    #[test]
    fn read_at_rejects_a_range_that_ends_past_the_scan_cap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cap.bin");
        std::fs::write(&path, vec![0u8; 32]).unwrap();
        let mut file = std::fs::File::open(&path).unwrap();
        assert!(read_at(&mut file, MAX_SCAN_BYTES - 2, 8).is_none());
        assert!(read_at(&mut file, 0, 8).is_some());
    }

    #[test]
    fn a_tiff_ifd_chain_past_the_visit_cap_keeps_the_main_facts() {
        let make = u32::from_le_bytes(*b"Can\0");
        let mut buf = tiff_with_ifd0(&[(MAKE, 2, 4, make), (EXIF_IFD, 4, 1, 0)], 0);
        // Each following IFD is main and points at one more Exif IFD.
        let mut slots = Vec::new();
        for _ in 0..MAX_IFDS {
            let at = buf.len() as u32;
            slots.push(at);
            put_u16(&mut buf, 1, false);
            entry(&mut buf, EXIF_IFD, 4, 1, 0, false);
            put_u32(&mut buf, 0, false);
        }
        let first = slots[0];
        buf[22..26].copy_from_slice(&first.to_le_bytes());
        for i in 0..slots.len() - 1 {
            let value_at = slots[i] as usize + 2 + 8;
            buf[value_at..value_at + 4].copy_from_slice(&slots[i + 1].to_le_bytes());
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("many-ifd.tif");
        std::fs::write(&path, &buf).unwrap();
        let info = read_photo(&path).expect("facts before the cap");
        assert_eq!(info.camera.as_deref(), Some("Can"));
    }

    #[test]
    fn a_gps_ifd_nested_under_the_exif_ifd_is_still_read() {
        // IFD0 points at the Exif IFD, and that IFD points at GPS. The Exif IFD
        // is main, so the GPS ranges are collected and the location is kept.
        let mut buf = Vec::new();
        buf.extend_from_slice(b"II*\0");
        put_u32(&mut buf, 8, false);
        put_u16(&mut buf, 2, false);
        entry(&mut buf, MAKE, 2, 4, u32::from_le_bytes(*b"Can\0"), false);
        let exif_slot = buf.len() + 8;
        entry(&mut buf, EXIF_IFD, 4, 1, 0, false);
        put_u32(&mut buf, 0, false);
        let exif_at = buf.len() as u32;
        buf[exif_slot..exif_slot + 4].copy_from_slice(&exif_at.to_le_bytes());
        put_u16(&mut buf, 1, false);
        let gps_slot = buf.len() + 8;
        entry(&mut buf, GPS_IFD, 4, 1, 0, false);
        put_u32(&mut buf, 0, false);
        let gps_at = buf.len() as u32;
        buf[gps_slot..gps_slot + 4].copy_from_slice(&gps_at.to_le_bytes());
        put_u16(&mut buf, 4, false);
        let n_ref = u32::from(b'N');
        let e_ref = u32::from(b'E');
        entry(&mut buf, LAT_REF, 2, 2, n_ref, false);
        let lat_slot = buf.len() + 8;
        entry(&mut buf, LAT, 5, 3, 0, false);
        entry(&mut buf, LON_REF, 2, 2, e_ref, false);
        let lon_slot = buf.len() + 8;
        entry(&mut buf, LON, 5, 3, 0, false);
        put_u32(&mut buf, 0, false);
        let lat_at = buf.len() as u32;
        buf[lat_slot..lat_slot + 4].copy_from_slice(&lat_at.to_le_bytes());
        for (num, den) in [(37u32, 1u32), (30, 1), (0, 1)] {
            put_u32(&mut buf, num, false);
            put_u32(&mut buf, den, false);
        }
        let lon_at = buf.len() as u32;
        buf[lon_slot..lon_slot + 4].copy_from_slice(&lon_at.to_le_bytes());
        for (num, den) in [(127u32, 1u32), (0, 1), (0, 1)] {
            put_u32(&mut buf, num, false);
            put_u32(&mut buf, den, false);
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested-gps.tif");
        std::fs::write(&path, buf).unwrap();
        let info = read_photo(&path).expect("nested gps");
        assert_eq!(info.camera.as_deref(), Some("Can"));
        let loc = info.location.expect("location");
        assert!(loc.starts_with("37.5"), "{loc}");
    }

    fn wide_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(&(16 + body.len() as u64).to_be_bytes());
        out.extend_from_slice(body);
        out
    }

    fn open_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }

    #[test]
    fn heif_inner_boxes_accept_wide_and_open_sizes() {
        let tiff = sample_tiff(false);
        let mut infe = vec![2, 0, 0, 0];
        infe.extend_from_slice(&1u16.to_be_bytes());
        infe.extend_from_slice(&0u16.to_be_bytes());
        infe.extend_from_slice(b"Exif");
        infe.push(0);
        let mut iinf = vec![0, 0, 0, 0];
        iinf.extend_from_slice(&1u16.to_be_bytes());
        iinf.extend_from_slice(&wide_box(b"infe", &infe));
        let iinf_box = wide_box(b"iinf", &iinf);

        let ftyp = box_with(b"ftyp", b"heic\0\0\0\0heic");
        // meta header 8 + fullbox 4 + iinf + iloc open box. Exif follows meta.
        let iloc_body_len = 22usize;
        let meta_len = 8 + 4 + iinf_box.len() + 8 + iloc_body_len;
        let exif_at = (ftyp.len() + meta_len) as u32;
        let mut iloc = vec![0, 0, 0, 0, 0x44, 0x00];
        iloc.extend_from_slice(&1u16.to_be_bytes());
        iloc.extend_from_slice(&1u16.to_be_bytes());
        iloc.extend_from_slice(&0u16.to_be_bytes());
        iloc.extend_from_slice(&1u16.to_be_bytes());
        iloc.extend_from_slice(&exif_at.to_be_bytes());
        iloc.extend_from_slice(&(tiff.len() as u32).to_be_bytes());
        let mut meta_body = vec![0, 0, 0, 0];
        meta_body.extend_from_slice(&iinf_box);
        meta_body.extend_from_slice(&open_box(b"iloc", &iloc));
        let mut file = ftyp;
        file.extend_from_slice(&box_with(b"meta", &meta_body));
        assert_eq!(file.len(), exif_at as usize);
        file.extend_from_slice(&tiff);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wide.heic");
        std::fs::write(&path, file).unwrap();
        let info = read_photo(&path).expect("wide heic boxes");
        assert_eq!(info.camera.as_deref(), Some("Canon EOS R"));
    }

    #[test]
    fn a_sparse_tiff_does_not_need_the_gap_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sparse.tif");
        std::fs::write(&path, tiff_with_exif_ifd_at(1_500_000)).unwrap();
        let info = read_photo(&path).expect("sparse tiff");
        assert_eq!(info.taken.as_deref(), Some("2024:05:06 07:08:09"));
        // The ranges cover the header, IFD0, and the Exif IFD. The 1.5 MiB gap
        // is not copied into one buffer.
        let mut file = std::fs::File::open(&path).unwrap();
        let pieces = {
            let header = read_at(&mut file, 0, 8).unwrap();
            let ifd0 = read_u32(&header, 4, false).unwrap() as u64;
            let mut ranges = vec![(0u64, 8u64)];
            let mut seen = Vec::new();
            collect_ifd_ranges(&mut file, ifd0, false, &mut ranges, &mut seen, true).unwrap();
            read_ranges(&mut file, &ranges).unwrap()
        };
        let copied: usize = pieces.iter().map(|(_, bytes)| bytes.len()).sum();
        assert!(copied < 4096, "copied {copied} bytes");
    }
}
