//! Capture facts from a JPEG, TIFF, or HEIC file.
//!
//! The TIFF IFD parser is local: no extra crate is linked. Offsets stay inside
//! the bytes that were read, IFD chains are bounded, and a cycle or a short
//! buffer is "no facts" rather than a panic. The file is read with
//! [`crate::fs_safe::read_capped`] on a worker.

use std::path::Path;

/// How many leading bytes one photo read may copy.
pub const READ_CAP: u64 = 1024 * 1024;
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
    let capped = crate::fs_safe::read_capped(path, READ_CAP, true).ok()?;
    parse_exif(&capped.bytes)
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

struct Cursor<'a> {
    buf: &'a [u8],
    be: bool,
}

impl<'a> Cursor<'a> {
    fn new(buf: &'a [u8]) -> Option<Self> {
        let be = match buf.get(..2)? {
            b"II" => false,
            b"MM" => true,
            _ => return None,
        };
        let mark = read_u16(buf, 2, be)?;
        if mark != 42 {
            return None;
        }
        Some(Self { buf, be })
    }

    fn u16(&self, at: usize) -> Option<u16> {
        read_u16(self.buf, at, self.be)
    }

    fn u32(&self, at: usize) -> Option<u32> {
        read_u32(self.buf, at, self.be)
    }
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
    walk_ifd(&cur, root, &mut seen, &mut facts, false, true);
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
    if at >= cur.buf.len() || seen.len() >= MAX_IFDS || seen.contains(&at) {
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
        .map(|end| end > cur.buf.len())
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
        EXIF_IFD | GPS_IFD => {
            if kind == 4 && n == 1 {
                nested.push((raw as usize, tag == GPS_IFD));
            }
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

fn payload<'a>(cur: &'a Cursor<'a>, kind: u16, n: u32, raw: u32) -> Option<&'a [u8]> {
    let unit = unit_size(kind)?;
    let len = n.checked_mul(unit)?;
    if len <= 4 {
        return None;
    }
    let start = raw as usize;
    let end = start.checked_add(len as usize)?;
    cur.buf.get(start..end)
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
        payload(cur, kind, n, raw)?.to_vec()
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
    let slice = cur.buf.get(start..start.checked_add(bytes)?)?;
    let mut out = Vec::new();
    for i in 0..n as usize {
        let num = read_u32(slice, i * 8, cur.be)?;
        let den = read_u32(slice, i * 8 + 4, cur.be)?;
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
}
