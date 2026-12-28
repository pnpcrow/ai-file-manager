//! 7z, bzip2, zstd, cabinet, and ISO listings.
//!
//! rar stays unsupported. xz is listed in `archive_list` through the system
//! the pure-Rust xz decoder, not the LGPL xz2 crate.
//! Every decoder stops at [`MAX_MEMBERS`] and [`MAX_UNCOMPRESSED`].

use crate::archive_list::{safe_store_name, ListError, Listed, MAX_MEMBERS, MAX_UNCOMPRESSED};
#[cfg(test)]
use std::io::Write;
use std::io::{Cursor, Read};

/// Next-header bytes `sevenz-rust` would allocate before it looks at the file.
/// Larger than this, or larger than the file, is refused first.
const MAX_7Z_HEADER: u64 = 256 * 1024;

/// LZMA dictionary the header decoder may allocate. The same 8 MiB preview cap.
const MAX_7Z_DICT: u32 = MAX_UNCOMPRESSED as u32;

pub(crate) fn list_7z(bytes: &[u8]) -> Result<Vec<Listed>, ListError> {
    admit_7z(bytes)?;
    let reader = sevenz_rust::SevenZReader::new(
        Cursor::new(bytes),
        bytes.len() as u64,
        sevenz_rust::Password::empty(),
    )
    .map_err(|err| ListError::Broken(format!("7z: {err}")))?;
    let mut listed = Vec::new();
    for entry in reader.archive().files.iter().take(MAX_MEMBERS) {
        let name = entry.name().to_string();
        listed.push(listed_row(&name, entry.is_directory(), entry.size()));
    }
    Ok(listed)
}

/// Refuse a start header whose `next_header_size` would allocate past the file
/// or past [`MAX_7Z_HEADER`], and a `num_files` past [`MAX_MEMBERS`].
///
/// `sevenz-rust` allocates `next_header_size` and then `num_files` entries
/// before any of this crate's caps run. The start header is read here first.
/// A plain header's file count is read from those bytes. An encoded header is
/// decoded with the same caps (unpack size, dictionary, file count) and
/// rejected when those cannot be proved. The crate is not called on a header
/// this function cannot bound. Chosen instead of a child process: the bound
/// is in this process, and a header we cannot prove stays an error.
pub(crate) fn admit_7z(bytes: &[u8]) -> Result<(), ListError> {
    if bytes.len() < 32 || bytes[0..6] != [b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C] || bytes[6] != 0 {
        return Err(ListError::Broken("7z: broken header".into()));
    }
    let stated = u32::from_le_bytes(bytes[8..12].try_into().unwrap());
    let crc_ok = stated == crc32(&bytes[12..32]);
    if !crc_ok && bytes.len() as u64 > MAX_7Z_HEADER {
        return Err(ListError::Broken(
            "7z header is over the preview limit".into(),
        ));
    }
    let offset = u64::from_le_bytes(bytes[12..20].try_into().unwrap());
    let size = u64::from_le_bytes(bytes[20..28].try_into().unwrap());
    // A bad start-header CRC, including an all-zero header, still has to bound
    // `next_header_size` before `sevenz-rust` can allocate it.
    if size > MAX_7Z_HEADER || size > bytes.len() as u64 {
        return Err(ListError::Broken(
            "7z header is over the preview limit".into(),
        ));
    }
    let start = 32u64
        .checked_add(offset)
        .ok_or_else(|| ListError::Broken("7z header is over the preview limit".into()))?;
    let end = start
        .checked_add(size)
        .ok_or_else(|| ListError::Broken("7z header is over the preview limit".into()))?;
    if end > bytes.len() as u64 {
        return Err(ListError::Broken(
            "7z header is over the preview limit".into(),
        ));
    }
    if !crc_ok {
        return Ok(());
    }
    let body = &bytes[start as usize..end as usize];
    let plain = match body.first().copied() {
        Some(0x01) => body.to_vec(),
        Some(0x17) => decode_encoded_header(bytes, body)?,
        _ => return Err(ListError::Broken("7z: broken header".into())),
    };
    let count = file_count(&plain)?;
    if count > MAX_MEMBERS {
        return Err(ListError::Broken("7z has too many entries".into()));
    }
    Ok(())
}

fn decode_encoded_header(file: &[u8], body: &[u8]) -> Result<Vec<u8>, ListError> {
    let mut cur = Cur::new(body);
    if cur.u8()? != 0x17 || cur.u8()? != 0x06 {
        return Err(ListError::Broken("7z: broken header".into()));
    }
    let pack_pos = cur.u64()?;
    let streams = cur.u64()?;
    if streams != 1 {
        return Err(ListError::Broken(
            "7z header is over the preview limit".into(),
        ));
    }
    if cur.u8()? != 0x09 {
        return Err(ListError::Broken("7z: broken header".into()));
    }
    let pack_size = cur.u64()?;
    if pack_size > MAX_7Z_HEADER {
        return Err(ListError::Broken(
            "7z header is over the preview limit".into(),
        ));
    }
    // 7-Zip writes the pack CRC only sometimes. `-mhc=on` ends PackInfo at
    // `0x00` with no `0x0A`. A CRC, when present, is still read.
    let mut nid = cur.u8()?;
    if nid == 0x0A {
        cur.bits_or_crcs(1)?;
        nid = cur.u8()?;
    }
    if nid != 0x00 {
        return Err(ListError::Broken("7z: broken header".into()));
    }
    let (method, props, unpack) = one_coder(&mut cur)?;
    // Substreams and the encoded-header end. They are not the file count.
    let _ = cur;
    let at = 32u64
        .checked_add(pack_pos)
        .ok_or_else(|| ListError::Broken("7z header is over the preview limit".into()))?;
    let pack_end = at
        .checked_add(pack_size)
        .ok_or_else(|| ListError::Broken("7z header is over the preview limit".into()))?;
    if pack_end > file.len() as u64 {
        return Err(ListError::Broken(
            "7z header is over the preview limit".into(),
        ));
    }
    let packed = &file[at as usize..pack_end as usize];
    let plain = match method.as_slice() {
        [0x03, 0x01, 0x01] => decode_lzma(packed, &props, unpack)?,
        [0x21] => decode_lzma2(packed, &props, unpack)?,
        [0x00] => {
            if packed.len() as u64 != unpack {
                return Err(ListError::Broken("7z: broken header".into()));
            }
            packed.to_vec()
        }
        _ => return Err(ListError::Broken("7z: broken header".into())),
    };
    if plain.first().copied() != Some(0x01) {
        return Err(ListError::Broken("7z: broken header".into()));
    }
    Ok(plain)
}

fn one_coder(cur: &mut Cur<'_>) -> Result<(Vec<u8>, Vec<u8>, u64), ListError> {
    if cur.u8()? != 0x07 || cur.u8()? != 0x0B {
        return Err(ListError::Broken("7z: broken header".into()));
    }
    let folders = cur.u64()?;
    if folders != 1 || cur.u8()? != 0 {
        return Err(ListError::Broken(
            "7z header is over the preview limit".into(),
        ));
    }
    let coders = cur.u64()?;
    if coders != 1 {
        return Err(ListError::Broken(
            "7z header is over the preview limit".into(),
        ));
    }
    let bits = cur.u8()?;
    let id_size = (bits & 0x0F) as usize;
    if bits & 0x80 != 0 || id_size == 0 || id_size > 8 {
        return Err(ListError::Broken("7z: broken header".into()));
    }
    let method = cur.take(id_size)?.to_vec();
    let simple = bits & 0x10 == 0;
    if !simple {
        let incoming = cur.u64()?;
        let outgoing = cur.u64()?;
        if incoming != 1 || outgoing != 1 {
            return Err(ListError::Broken("7z: broken header".into()));
        }
    }
    let props = if bits & 0x20 != 0 {
        let len = cur.u64()?;
        if len > 16 {
            return Err(ListError::Broken(
                "7z header is over the preview limit".into(),
            ));
        }
        cur.take(len as usize)?.to_vec()
    } else {
        Vec::new()
    };
    if cur.u8()? != 0x0C {
        return Err(ListError::Broken("7z: broken header".into()));
    }
    let unpack = cur.u64()?;
    if unpack > MAX_7Z_HEADER {
        return Err(ListError::Broken(
            "7z header is over the preview limit".into(),
        ));
    }
    let nid = cur.u8()?;
    if nid == 0x0A {
        cur.bits_or_crcs(1)?;
        if cur.u8()? != 0x00 {
            return Err(ListError::Broken("7z: broken header".into()));
        }
    } else if nid != 0x00 {
        return Err(ListError::Broken("7z: broken header".into()));
    }
    Ok((method, props, unpack))
}

fn decode_lzma(packed: &[u8], props: &[u8], unpack: u64) -> Result<Vec<u8>, ListError> {
    if props.len() < 5 {
        return Err(ListError::Broken("7z: broken header".into()));
    }
    let dict = u32::from_le_bytes(props[1..5].try_into().unwrap());
    if dict > MAX_7Z_DICT {
        return Err(ListError::Broken(
            "7z header is over the preview limit".into(),
        ));
    }
    let mut reader = sevenz_rust::lzma::LZMAReader::new_with_props(
        Cursor::new(packed),
        unpack,
        props[0],
        dict,
        None,
    )
    .map_err(|err| ListError::Broken(format!("7z: {err}")))?;
    read_exact_capped(&mut reader, unpack as usize)
}

fn decode_lzma2(packed: &[u8], props: &[u8], unpack: u64) -> Result<Vec<u8>, ListError> {
    if props.is_empty() {
        return Err(ListError::Broken("7z: broken header".into()));
    }
    let dict = lzma2_dict(props[0])?;
    if dict > MAX_7Z_DICT {
        return Err(ListError::Broken(
            "7z header is over the preview limit".into(),
        ));
    }
    let mut reader = sevenz_rust::lzma::LZMA2Reader::new(Cursor::new(packed), dict, None);
    read_exact_capped(&mut reader, unpack as usize)
}

fn lzma2_dict(bits: u8) -> Result<u32, ListError> {
    let bits = u32::from(bits);
    if bits & !0x3F != 0 || bits > 40 {
        return Err(ListError::Broken("7z: broken header".into()));
    }
    if bits == 40 {
        return Err(ListError::Broken(
            "7z header is over the preview limit".into(),
        ));
    }
    Ok((2 | (bits & 1)) << (bits / 2 + 11))
}

fn read_exact_capped(reader: &mut impl Read, max: usize) -> Result<Vec<u8>, ListError> {
    if max > MAX_7Z_HEADER as usize {
        return Err(ListError::Broken(
            "7z header is over the preview limit".into(),
        ));
    }
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|err| ListError::Broken(format!("7z: {err}")))?;
        if n == 0 {
            return Ok(out);
        }
        if out.len().saturating_add(n) > max {
            return Err(ListError::Broken(
                "7z header is over the preview limit".into(),
            ));
        }
        out.extend_from_slice(&buf[..n]);
    }
}

fn file_count(header: &[u8]) -> Result<usize, ListError> {
    let mut cur = Cur::new(header);
    if cur.u8()? != 0x01 {
        return Err(ListError::Broken("7z: broken header".into()));
    }
    loop {
        match cur.u8()? {
            0x00 => return Ok(0),
            0x02 => skip_properties(&mut cur)?,
            0x04 => skip_streams(&mut cur)?,
            0x05 => {
                let count = cur.u64()?;
                if count > MAX_MEMBERS as u64 {
                    return Err(ListError::Broken("7z has too many entries".into()));
                }
                return Ok(count as usize);
            }
            _ => return Err(ListError::Broken("7z: broken header".into())),
        }
    }
}

fn skip_properties(cur: &mut Cur<'_>) -> Result<(), ListError> {
    loop {
        let nid = cur.u8()?;
        if nid == 0x00 {
            return Ok(());
        }
        let size = cur.u64()?;
        if size > MAX_7Z_HEADER {
            return Err(ListError::Broken(
                "7z header is over the preview limit".into(),
            ));
        }
        let _ = cur.take(size as usize)?;
    }
}

fn skip_streams(cur: &mut Cur<'_>) -> Result<(), ListError> {
    let mut folder_crc: Option<Vec<bool>> = None;
    loop {
        match cur.u8()? {
            0x00 => return Ok(()),
            0x06 => skip_pack(cur)?,
            0x07 => folder_crc = Some(skip_unpack(cur)?),
            0x08 => {
                let crc = folder_crc
                    .as_deref()
                    .ok_or_else(|| ListError::Broken("7z: broken header".into()))?;
                skip_substreams(cur, crc)?;
            }
            _ => return Err(ListError::Broken("7z: broken header".into())),
        }
    }
}

fn skip_pack(cur: &mut Cur<'_>) -> Result<(), ListError> {
    let _pos = cur.u64()?;
    let streams = cur.u64()?;
    if streams > MAX_MEMBERS as u64 {
        return Err(ListError::Broken("7z has too many entries".into()));
    }
    let mut nid = cur.u8()?;
    if nid == 0x09 {
        for _ in 0..streams {
            let _size = cur.u64()?;
        }
        nid = cur.u8()?;
    }
    if nid == 0x0A {
        cur.bits_or_crcs(streams)?;
        nid = cur.u8()?;
    }
    if nid != 0x00 {
        return Err(ListError::Broken("7z: broken header".into()));
    }
    Ok(())
}

fn skip_unpack(cur: &mut Cur<'_>) -> Result<Vec<bool>, ListError> {
    if cur.u8()? != 0x0B {
        return Err(ListError::Broken("7z: broken header".into()));
    }
    let folders = cur.u64()?;
    if folders > MAX_MEMBERS as u64 {
        return Err(ListError::Broken("7z has too many entries".into()));
    }
    if cur.u8()? != 0 {
        return Err(ListError::Broken("7z: broken header".into()));
    }
    let mut outputs = Vec::new();
    for _ in 0..folders {
        outputs.push(skip_folder(cur)?);
    }
    if cur.u8()? != 0x0C {
        return Err(ListError::Broken("7z: broken header".into()));
    }
    for outs in outputs {
        for _ in 0..outs {
            let _ = cur.u64()?;
        }
    }
    let mut has_crc = vec![false; folders as usize];
    let nid = cur.u8()?;
    if nid == 0x0A {
        let defined = cur.defined_flags(folders)?;
        for (on, slot) in defined.into_iter().zip(has_crc.iter_mut()) {
            if on {
                *slot = true;
                let _ = cur.u32()?;
            }
        }
        if cur.u8()? != 0x00 {
            return Err(ListError::Broken("7z: broken header".into()));
        }
    } else if nid != 0x00 {
        return Err(ListError::Broken("7z: broken header".into()));
    }
    Ok(has_crc)
}

fn skip_folder(cur: &mut Cur<'_>) -> Result<u64, ListError> {
    let coders = cur.u64()?;
    if coders == 0 || coders > 8 {
        return Err(ListError::Broken(
            "7z header is over the preview limit".into(),
        ));
    }
    let mut outs = 0u64;
    let mut ins = 0u64;
    for _ in 0..coders {
        let bits = cur.u8()?;
        let id_size = (bits & 0x0F) as usize;
        if bits & 0x80 != 0 || id_size > 8 {
            return Err(ListError::Broken("7z: broken header".into()));
        }
        let _ = cur.take(id_size)?;
        if bits & 0x10 == 0 {
            ins += 1;
            outs += 1;
        } else {
            ins = ins.saturating_add(cur.u64()?);
            outs = outs.saturating_add(cur.u64()?);
        }
        if bits & 0x20 != 0 {
            let len = cur.u64()?;
            if len > 64 {
                return Err(ListError::Broken(
                    "7z header is over the preview limit".into(),
                ));
            }
            let _ = cur.take(len as usize)?;
        }
        if ins > 64 || outs > 64 {
            return Err(ListError::Broken(
                "7z header is over the preview limit".into(),
            ));
        }
    }
    if outs == 0 || ins + 1 < outs {
        return Err(ListError::Broken("7z: broken header".into()));
    }
    let binds = outs - 1;
    for _ in 0..binds {
        let _ = cur.u64()?;
        let _ = cur.u64()?;
    }
    let packed = ins - binds;
    if packed != 1 {
        for _ in 0..packed {
            let _ = cur.u64()?;
        }
    }
    Ok(outs)
}

fn skip_substreams(cur: &mut Cur<'_>, has_crc: &[bool]) -> Result<(), ListError> {
    let mut nid = cur.u8()?;
    let mut num_streams = vec![1u64; has_crc.len()];
    if nid == 0x0D {
        for slot in &mut num_streams {
            *slot = cur.u64()?;
            if *slot > MAX_MEMBERS as u64 {
                return Err(ListError::Broken("7z has too many entries".into()));
            }
        }
        let total = num_streams
            .iter()
            .fold(0u64, |sum, n| sum.saturating_add(*n));
        if total > MAX_MEMBERS as u64 {
            return Err(ListError::Broken("7z has too many entries".into()));
        }
        nid = cur.u8()?;
    }
    if nid == 0x09 {
        for n in &num_streams {
            if *n == 0 {
                continue;
            }
            for _ in 0..*n - 1 {
                let _ = cur.u64()?;
            }
        }
        nid = cur.u8()?;
    }
    let mut num_digests = 0u64;
    for (n, crc) in num_streams.iter().zip(has_crc.iter()) {
        if *n != 1 || !crc {
            num_digests = num_digests.saturating_add(*n);
        }
    }
    if num_digests > MAX_MEMBERS as u64 {
        return Err(ListError::Broken("7z has too many entries".into()));
    }
    if nid == 0x0A {
        cur.bits_or_crcs(num_digests)?;
        nid = cur.u8()?;
    }
    if nid != 0x00 {
        return Err(ListError::Broken("7z: broken header".into()));
    }
    Ok(())
}

struct Cur<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Cur<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }

    fn u8(&mut self) -> Result<u8, ListError> {
        let byte = *self
            .data
            .get(self.at)
            .ok_or_else(|| ListError::Broken("7z: broken header".into()))?;
        self.at += 1;
        Ok(byte)
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], ListError> {
        let end = self
            .at
            .checked_add(len)
            .ok_or_else(|| ListError::Broken("7z header is over the preview limit".into()))?;
        if end > self.data.len() {
            return Err(ListError::Broken("7z: broken header".into()));
        }
        let slice = &self.data[self.at..end];
        self.at = end;
        Ok(slice)
    }

    fn u64(&mut self) -> Result<u64, ListError> {
        let first = u64::from(self.u8()?);
        let mut mask = 0x80u64;
        let mut value = 0u64;
        for i in 0..8 {
            if first & mask == 0 {
                return Ok(value | ((first & (mask - 1)) << (8 * i)));
            }
            let byte = u64::from(self.u8()?);
            value |= byte << (8 * i);
            mask >>= 1;
        }
        Ok(value)
    }

    fn u32(&mut self) -> Result<u32, ListError> {
        let bytes = self.take(4)?;
        Ok(u32::from_le_bytes(bytes.try_into().unwrap()))
    }

    /// A 7z "all defined" byte, or a bit set, followed by the defined CRCs.
    fn defined_flags(&mut self, count: u64) -> Result<Vec<bool>, ListError> {
        if count > MAX_MEMBERS as u64 {
            return Err(ListError::Broken("7z has too many entries".into()));
        }
        let all = self.u8()?;
        if all != 0 {
            return Ok(vec![true; count as usize]);
        }
        let bytes = (count as usize).div_ceil(8);
        let bits = self.take(bytes)?;
        let mut out = Vec::with_capacity(count as usize);
        for index in 0..count as usize {
            let byte = bits[index / 8];
            out.push(byte & (0x80 >> (index % 8)) != 0);
        }
        Ok(out)
    }

    fn bits_or_crcs(&mut self, count: u64) -> Result<(), ListError> {
        let defined = self.defined_flags(count)?;
        for on in defined {
            if on {
                let _ = self.u32()?;
            }
        }
        Ok(())
    }
}

fn crc32(data: &[u8]) -> u32 {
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

pub(crate) fn list_bzip2(name: &str, bytes: &[u8]) -> Result<Vec<Listed>, ListError> {
    let plain = decode_bzip2(bytes)?;
    if name.ends_with(".tbz2") || name.ends_with(".tar.bz2") {
        return crate::archive_list::list_tar_bytes(&plain);
    }
    let shown = name.strip_suffix(".bz2").unwrap_or("member").to_string();
    Ok(vec![listed_row(&shown, false, plain.len() as u64)])
}

pub(crate) fn list_zstd(name: &str, bytes: &[u8]) -> Result<Vec<Listed>, ListError> {
    reject_huge_zstd_window(bytes)?;
    let plain = decode_zstd(bytes)?;
    if name.ends_with(".tzst") || name.ends_with(".tar.zst") {
        return crate::archive_list::list_tar_bytes(&plain);
    }
    let shown = name.strip_suffix(".zst").unwrap_or("member").to_string();
    Ok(vec![listed_row(&shown, false, plain.len() as u64)])
}

pub(crate) fn list_cab(bytes: &[u8]) -> Result<Vec<Listed>, ListError> {
    let cabinet =
        cab::Cabinet::new(Cursor::new(bytes)).map_err(|err| ListError::Broken(err.to_string()))?;
    let mut listed = Vec::new();
    for folder in cabinet.folder_entries() {
        for file in folder.file_entries() {
            if listed.len() >= MAX_MEMBERS {
                return Ok(listed);
            }
            let name = file.name().to_string();
            listed.push(listed_row(
                &name,
                false,
                u64::from(file.uncompressed_size()),
            ));
        }
    }
    let _ = cabinet;
    Ok(listed)
}

pub(crate) fn list_iso(bytes: &[u8]) -> Result<Vec<Listed>, ListError> {
    let image = hadris_iso::IsoImage::open(Cursor::new(bytes))
        .map_err(|err| ListError::Broken(err.to_string()))?;
    let mut listed = Vec::new();
    let root = image.root_dir().iter(&image);
    collect_iso(&image, &root, "", &mut listed)?;
    Ok(listed)
}

fn collect_iso<T: std::io::Read + std::io::Seek>(
    image: &hadris_iso::IsoImage<T>,
    dir: &hadris_iso::read::IsoDir<'_, T>,
    prefix: &str,
    listed: &mut Vec<Listed>,
) -> Result<(), ListError> {
    for entry in dir.entries() {
        if listed.len() >= MAX_MEMBERS {
            return Ok(());
        }
        let entry = entry.map_err(|err| ListError::Broken(err.to_string()))?;
        let display = entry.display_name();
        let display = display.trim_end_matches('\0');
        // ISO 9660 stores `NAME.EXT;version`. The version is not part of the name.
        let display = display.split(';').next().unwrap_or(display);
        if display.is_empty() || display == "." || display == ".." || display == "\u{1}" {
            continue;
        }
        let name = if prefix.is_empty() {
            display.to_string()
        } else {
            format!("{prefix}/{display}")
        };
        if entry.is_directory() {
            listed.push(listed_row(&name, true, 0));
            if listed.len() >= MAX_MEMBERS {
                return Ok(());
            }
            let child = entry
                .as_dir_ref(image)
                .map_err(|err| ListError::Broken(err.to_string()))?;
            let nested = image.open_dir(child);
            collect_iso(image, &nested, &name, listed)?;
        } else {
            listed.push(listed_row(&name, false, entry.total_size()));
        }
    }
    Ok(())
}

fn listed_row(name: &str, is_dir: bool, size: u64) -> Listed {
    Listed {
        store_name: safe_store_name(name),
        name: name.to_string(),
        is_dir,
        size,
    }
}

fn decode_bzip2(bytes: &[u8]) -> Result<Vec<u8>, ListError> {
    let mut decoder = bzip2::read::BzDecoder::new(Cursor::new(bytes));
    read_capped(&mut decoder)
}

fn decode_zstd(bytes: &[u8]) -> Result<Vec<u8>, ListError> {
    let mut decoder = ruzstd::decoding::StreamingDecoder::new(Cursor::new(bytes))
        .map_err(|err| ListError::Broken(err.to_string()))?;
    read_capped(&mut decoder)
}

fn read_capped(reader: &mut impl Read) -> Result<Vec<u8>, ListError> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|err| ListError::Broken(err.to_string()))?;
        if n == 0 {
            return Ok(out);
        }
        let next = out.len().checked_add(n).ok_or_else(|| {
            ListError::Broken("uncompressed archive is over the preview limit".into())
        })?;
        if next > MAX_UNCOMPRESSED {
            return Err(ListError::Broken(
                "uncompressed archive is over the preview limit".into(),
            ));
        }
        out.extend_from_slice(&buf[..n]);
    }
}

/// Every zstd frame, not only the first, is refused when its window or
/// declared size is over the preview cap. `ruzstd` has no window setter, so
/// the cap is this walk: a later frame is reached by skipping block payloads,
/// and the decoder is not started when any window is over 8 MiB.
fn reject_huge_zstd_window(bytes: &[u8]) -> Result<(), ListError> {
    let mut offset = 0usize;
    while offset + 4 <= bytes.len() {
        let magic = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        if (0x184D_2A50..=0x184D_2A5F).contains(&magic) {
            if offset + 8 > bytes.len() {
                return Err(ListError::Broken("zstd header is short".into()));
            }
            let skip =
                u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap()) as usize;
            offset = offset
                .checked_add(8)
                .and_then(|next| next.checked_add(skip))
                .ok_or_else(|| ListError::Broken("zstd header is short".into()))?;
            if offset > bytes.len() {
                return Err(ListError::Broken("zstd header is short".into()));
            }
            continue;
        }
        if bytes[offset..offset + 4] != [0x28, 0xb5, 0x2f, 0xfd] {
            if offset == 0 {
                return Ok(());
            }
            return Err(ListError::Broken("zstd header is short".into()));
        }
        offset = offset
            .checked_add(zstd_frame_len(&bytes[offset..])?)
            .ok_or_else(|| ListError::Broken("zstd header is short".into()))?;
    }
    Ok(())
}

fn zstd_frame_len(bytes: &[u8]) -> Result<usize, ListError> {
    if bytes.len() < 6 {
        return Err(ListError::Broken("zstd header is short".into()));
    }
    let descriptor = bytes[4];
    if descriptor & 0x08 != 0 {
        return Err(ListError::Broken("zstd reserved bit is set".into()));
    }
    let single = descriptor & 0x20 != 0;
    let mut offset = 5usize;
    if !single {
        if offset >= bytes.len() {
            return Err(ListError::Broken("zstd header is short".into()));
        }
        let window = bytes[offset];
        offset = offset
            .checked_add(1)
            .ok_or_else(|| ListError::Broken("zstd header is short".into()))?;
        let exponent = usize::from(window >> 3);
        let mantissa = usize::from(window & 7);
        let base = 1usize
            .checked_shl(10 + exponent as u32)
            .ok_or_else(|| ListError::Broken("zstd window is over the preview limit".into()))?;
        let window_size = base
            .checked_add(base / 8 * mantissa)
            .ok_or_else(|| ListError::Broken("zstd window is over the preview limit".into()))?;
        if window_size > MAX_UNCOMPRESSED {
            return Err(ListError::Broken(
                "zstd window is over the preview limit".into(),
            ));
        }
    }
    let dict_len = match descriptor & 0x03 {
        0 => 0,
        1 => 1,
        2 => 2,
        _ => 4,
    };
    offset = offset
        .checked_add(dict_len)
        .ok_or_else(|| ListError::Broken("zstd header is short".into()))?;
    let fcs_flag = descriptor >> 6;
    let fcs_len = match (fcs_flag, single) {
        (0, true) => 1,
        (0, false) => 0,
        (1, _) => 2,
        (2, _) => 4,
        _ => 8,
    };
    let fcs_end = offset
        .checked_add(fcs_len)
        .ok_or_else(|| ListError::Broken("zstd header is short".into()))?;
    if fcs_end > bytes.len() {
        return Err(ListError::Broken("zstd header is short".into()));
    }
    if fcs_len != 0 {
        let mut size = 0u64;
        for (index, byte) in bytes[offset..fcs_end].iter().enumerate() {
            size |= u64::from(*byte) << (8 * index);
        }
        if fcs_len == 2 {
            size = size.saturating_add(256);
        }
        if size > MAX_UNCOMPRESSED as u64 {
            return Err(ListError::Broken(
                "zstd frame is over the preview limit".into(),
            ));
        }
    }
    let mut at = fcs_end;
    loop {
        if at + 3 > bytes.len() {
            return Err(ListError::Broken("zstd header is short".into()));
        }
        let header = u32::from(bytes[at])
            | (u32::from(bytes[at + 1]) << 8)
            | (u32::from(bytes[at + 2]) << 16);
        let last = header & 1 != 0;
        let kind = (header >> 1) & 3;
        let size = (header >> 3) as usize;
        at += 3;
        let payload = match kind {
            0 | 2 => size,
            1 => 1,
            _ => return Err(ListError::Broken("zstd header is short".into())),
        };
        at = at
            .checked_add(payload)
            .ok_or_else(|| ListError::Broken("zstd header is short".into()))?;
        if at > bytes.len() {
            return Err(ListError::Broken("zstd header is short".into()));
        }
        if last {
            break;
        }
    }
    if descriptor & 0x04 != 0 {
        at = at
            .checked_add(4)
            .ok_or_else(|| ListError::Broken("zstd header is short".into()))?;
        if at > bytes.len() {
            return Err(ListError::Broken("zstd header is short".into()));
        }
    }
    Ok(at)
}

#[cfg(test)]
pub(crate) fn sample_bzip2(plain: &[u8]) -> Vec<u8> {
    let mut encoder = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
    encoder.write_all(plain).expect("bz2");
    encoder.finish().expect("bz2")
}

#[cfg(test)]
pub(crate) fn sample_7z(name: &str, plain: &[u8]) -> Vec<u8> {
    match (name, plain) {
        ("hello.txt", bytes) if bytes == b"abc" => {
            include_bytes!("../tests/fixtures/hello.7z").to_vec()
        }
        ("../etc/passwd", bytes) if bytes == b"x" => {
            include_bytes!("../tests/fixtures/dotdot.7z").to_vec()
        }
        _ => panic!("no stored 7z fixture for {name}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive_list::list_named;

    #[test]
    fn a_bzip2_member_is_listed_and_a_bomb_is_capped() {
        let bytes = sample_bzip2(b"hello");
        let listed = list_named("note.txt.bz2", &bytes).unwrap();
        assert_eq!(listed[0].name, "note.txt");
        assert_eq!(listed[0].size, 5);
        let bomb = sample_bzip2(&vec![0u8; MAX_UNCOMPRESSED + 1]);
        assert!(bomb.len() < MAX_UNCOMPRESSED / 8, "{}", bomb.len());
        let err = list_named("bomb.bz2", &bomb).unwrap_err();
        assert!(err.to_string().contains("limit"), "{err}");
    }

    #[test]
    fn a_7z_lists_the_stored_name_and_stops_at_the_member_cap() {
        let bytes = sample_7z("hello.txt", b"abc");
        let listed = list_named("notes.7z", &bytes).unwrap();
        assert_eq!(listed[0].name, "hello.txt");
        assert_eq!(listed[0].store_name.as_deref(), Some("hello.txt"));
        let hostile = sample_7z("../etc/passwd", b"x");
        let listed = list_named("bad.7z", &hostile).unwrap();
        assert_eq!(listed[0].name, "../etc/passwd");
        assert!(listed[0].store_name.is_none());

        let bomb = seven_z_with_next_header_size(256 * 1024 * 1024);
        assert_eq!(bomb.len(), 32, "{}", bomb.len());
        let err = list_named("bomb.7z", &bomb).unwrap_err();
        assert!(err.to_string().contains("limit"), "{err}");
        let many = seven_z_with_file_count(100_000);
        let err = list_named("many.7z", &many).unwrap_err();
        assert!(err.to_string().contains("too many"), "{err}");

        let mut bad_crc = seven_z_with_next_header_size(256 * 1024 * 1024);
        bad_crc[8] ^= 0xff;
        assert!(bad_crc.len() as u64 <= MAX_7Z_HEADER);
        let err = admit_7z(&bad_crc).unwrap_err();
        assert!(err.to_string().contains("limit"), "{err}");

        let mut zeros = vec![b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C, 0, 0];
        zeros.extend_from_slice(&[0u8; 24]);
        zeros.extend_from_slice(&[0u8; 64]);
        admit_7z(&zeros).expect("all-zero start header stays inside the size bound");

        let mut huge_zero_crc = vec![b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C, 0, 0];
        huge_zero_crc.extend_from_slice(&[0u8; 4]);
        huge_zero_crc.extend_from_slice(&0u64.to_le_bytes());
        huge_zero_crc.extend_from_slice(&(256 * 1024 * 1024u64).to_le_bytes());
        huge_zero_crc.extend_from_slice(&0u32.to_le_bytes());
        let err = admit_7z(&huge_zero_crc).unwrap_err();
        assert!(err.to_string().contains("limit"), "{err}");
        let three = include_bytes!("../tests/fixtures/three.7z");
        match list_named("three.7z", three) {
            Ok(rows) => assert_eq!(rows.len(), 3, "{rows:?}"),
            Err(err) => panic!("three: {err}"),
        }
        let listed = list_named("three.7z", three).unwrap();
        assert_eq!(listed.len(), 3, "{listed:?}");
    }

    #[test]
    fn a_broken_zstd_or_cab_or_iso_is_not_an_empty_archive() {
        let err = list_named("a.zst", b"not zstd").unwrap_err();
        assert!(matches!(err, ListError::Broken(_)), "{err}");
        let err = list_named("a.cab", b"MSCF truncated").unwrap_err();
        assert!(matches!(err, ListError::Broken(_)), "{err}");
        let err = list_named("a.iso", b"not an iso").unwrap_err();
        assert!(matches!(err, ListError::Broken(_)), "{err}");
        let mut huge = vec![0x28, 0xb5, 0x2f, 0xfd, 0x00, 0xff];
        huge.extend_from_slice(&[0u8; 8]);
        let err = list_named("huge.zst", &huge).unwrap_err();
        assert!(err.to_string().contains("limit"), "{err}");
        let mut later = raw_zstd_frame(b"hi");
        later.extend_from_slice(&[0x28, 0xb5, 0x2f, 0xfd, 0x00, 0xff]);
        let err = list_named("later.zst", &later).unwrap_err();
        assert!(err.to_string().contains("limit"), "{err}");
        let mut skipped = vec![0x50, 0x2A, 0x4D, 0x18, 0, 0, 0, 0];
        skipped.extend_from_slice(&[0x28, 0xb5, 0x2f, 0xfd, 0x00, 0xff]);
        let err = list_named("skip.zst", &skipped).unwrap_err();
        assert!(err.to_string().contains("limit"), "{err}");
    }

    #[test]
    fn a_raw_zstd_frame_and_a_cabinet_and_an_iso_list_their_member() {
        let frame = raw_zstd_frame(b"hi");
        let listed = list_named("note.txt.zst", &frame).unwrap();
        assert_eq!(listed[0].name, "note.txt");
        assert_eq!(listed[0].size, 2);

        let cab = sample_cab("hello.txt", b"yo");
        let listed = list_named("files.cab", &cab).unwrap();
        assert_eq!(listed[0].name, "hello.txt");
        assert_eq!(listed[0].size, 2);

        let iso = sample_iso("hello.txt", b"yo");
        let listed = list_named("disc.iso", &iso).unwrap();
        assert!(
            listed
                .iter()
                .any(|row| row.name.eq_ignore_ascii_case("hello.txt")),
            "{listed:?}"
        );
    }

    fn raw_zstd_frame(plain: &[u8]) -> Vec<u8> {
        assert!(plain.len() < 256);
        let mut out = vec![0x28, 0xb5, 0x2f, 0xfd, 0x20, plain.len() as u8];
        let header = 1u32 | ((plain.len() as u32) << 3);
        out.extend_from_slice(&header.to_le_bytes()[..3]);
        out.extend_from_slice(plain);
        out
    }

    fn sample_cab(name: &str, plain: &[u8]) -> Vec<u8> {
        let mut builder = cab::CabinetBuilder::new();
        builder
            .add_folder(cab::CompressionType::None)
            .add_file(name);
        let cursor = Cursor::new(Vec::new());
        let mut writer = builder.build(cursor).unwrap();
        {
            let mut file = writer.next_file().unwrap().unwrap();
            file.write_all(plain).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn seven_z_with_next_header_size(size: u64) -> Vec<u8> {
        let mut bytes = vec![b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C, 0, 2];
        bytes.extend_from_slice(&[0u8; 4]);
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.extend_from_slice(&size.to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        let sum = crc32(&bytes[12..32]);
        bytes[8..12].copy_from_slice(&sum.to_le_bytes());
        bytes
    }

    fn seven_z_with_file_count(count: u64) -> Vec<u8> {
        let mut body = vec![0x01, 0x05];
        write_7z_u64(&mut body, count);
        let mut bytes = vec![b'7', b'z', 0xBC, 0xAF, 0x27, 0x1C, 0, 2];
        bytes.extend_from_slice(&[0u8; 4]);
        bytes.extend_from_slice(&0u64.to_le_bytes());
        bytes.extend_from_slice(&(body.len() as u64).to_le_bytes());
        bytes.extend_from_slice(&crc32(&body).to_le_bytes());
        let sum = crc32(&bytes[12..32]);
        bytes[8..12].copy_from_slice(&sum.to_le_bytes());
        bytes.extend_from_slice(&body);
        bytes
    }

    fn write_7z_u64(out: &mut Vec<u8>, mut value: u64) {
        let mut first = 0u64;
        let mut mask = 0x80u64;
        let mut extra = 0;
        while extra < 8 {
            if value < (1u64 << (7 * (extra + 1))) {
                first |= value >> (8 * extra);
                break;
            }
            first |= mask;
            mask >>= 1;
            extra += 1;
        }
        out.push(first as u8);
        for _ in 0..extra {
            out.push((value & 0xff) as u8);
            value >>= 8;
        }
    }

    fn sample_iso(name: &str, plain: &[u8]) -> Vec<u8> {
        let tree = hadris_iso::write::InputTree {
            path_separator: hadris_iso::read::PathSeparator::ForwardSlash,
            entries: vec![hadris_iso::write::InputEntry::file(name, plain.to_vec())],
        };
        let cursor = Cursor::new(Vec::new());
        hadris_iso::write::IsoImageWriter::create(
            cursor,
            tree,
            hadris_iso::write::options::IsoFormatOptions {
                volume_name: "PREVIEW".into(),
                system_id: None,
                volume_set_id: None,
                publisher_id: None,
                preparer_id: None,
                application_id: None,
                sector_size: 2048,
                path_separator: hadris_iso::read::PathSeparator::ForwardSlash,
                features: hadris_iso::write::options::CreationFeatures::default(),
                strict_charset: false,
            },
        )
        .unwrap()
        .into_inner()
    }
}
