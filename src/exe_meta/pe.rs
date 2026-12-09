//! PE images: headers, VERSIONINFO, and the Authenticode certificate table.
//!
//! Resources are walked as bytes. `LoadLibrary` and `GetFileVersionInfo` are
//! not called, so a DLL is never mapped as code. The certificate table is a
//! file offset (data directory 4), not an RVA.

use super::der::{self, CertNames};
use super::read::{self, ru16, ru32, MetaError, Reader, BLOB_CAP, TABLE_CAP};
use super::{ExeMeta, Format, Row, Signature, Verify};

const DIR_RESOURCE: usize = 2;
const DIR_SECURITY: usize = 4;
const RT_VERSION: u32 = 16;
const MAX_SECTIONS: usize = 96;
const MAX_RES_ENTRIES: usize = 256;
const MAX_VERSION_DEPTH: usize = 12;

struct Section {
    va: u32,
    vsize: u32,
    raw: u32,
    raw_size: u32,
}

pub fn parse(reader: &mut Reader, head: &[u8]) -> Result<ExeMeta, MetaError> {
    if head.len() < 0x40 || &head[..2] != b"MZ" {
        return Err(MetaError::format());
    }
    let lfanew = ru32(head, 0x3c, false)?;
    if lfanew < 0x40 || u64::from(lfanew) > reader.len().saturating_sub(4) {
        return Err(MetaError::format());
    }
    if lfanew as usize > TABLE_CAP {
        return Err(MetaError::limit());
    }
    let pe_off = lfanew as u64;
    let coff = reader.read_at(pe_off, 24, TABLE_CAP)?;
    if &coff[..4] != b"PE\0\0" {
        return Err(MetaError::format());
    }
    let machine = ru16(&coff, 4, false)?;
    let section_count = ru16(&coff, 6, false)? as usize;
    let opt_size = ru16(&coff, 20, false)? as usize;
    let characteristics = ru16(&coff, 22, false)?;
    if section_count > MAX_SECTIONS || opt_size > TABLE_CAP {
        return Err(MetaError::limit());
    }
    let opt = reader.read_at(pe_off + 24, opt_size, TABLE_CAP)?;
    if opt.len() < 2 {
        return Err(MetaError::truncated());
    }
    let magic = ru16(&opt, 0, false)?;
    let (format, dd_at) = match magic {
        0x10b => (Format::Pe32, 96usize),
        0x20b => (Format::Pe32Plus, 112usize),
        _ => return Err(MetaError::format()),
    };
    if opt.len() < dd_at {
        return Err(MetaError::truncated());
    }
    let dd_count = ru32(&opt, dd_at - 4, false)? as usize;
    if dd_count > 32 {
        return Err(MetaError::limit());
    }
    let subsystem = if opt.len() >= 70 {
        ru16(&opt, 68, false).unwrap_or(0)
    } else {
        0
    };
    let mut meta = ExeMeta::new(format, Signature::NoEmbedded, Verify::NotThisBuild);
    meta.row(Row::Architecture, machine_name(machine));
    meta.row(Row::Kind, kind_name(characteristics, subsystem));

    let sections = read_sections(reader, pe_off + 24 + opt_size as u64, section_count)?;
    if let Some(dir) = data_dir(&opt, dd_at, dd_count, DIR_RESOURCE) {
        if dir.size > 0 && read_version(reader, &sections, dir, &mut meta).is_err() {
            meta.unread(Row::VersionInfo);
        }
    }
    if let Some(dir) = data_dir(&opt, dd_at, dd_count, DIR_SECURITY) {
        if dir.size > 0 {
            if read_certificate(reader, dir, &mut meta).is_err() {
                meta.signature = Signature::Unreadable;
                meta.unread(Row::SignatureInfo);
            } else {
                meta.signature = Signature::Present;
            }
        }
    }
    let _ = authenticode_verify();
    Ok(meta)
}

/// `WinVerifyTrust` is not called in this build.
///
/// The call needs the `windows` 0.58 features `Win32_Security_WinTrust`,
/// `Win32_Security_Cryptography`, and `Win32_Storage_FileSystem`. Those
/// features are not enabled, so this function does not load wintrust.dll and
/// does not contact a certificate server. The preview says the build cannot
/// check the signature.
fn authenticode_verify() -> Verify {
    Verify::NotThisBuild
}

struct DataDir {
    addr: u32,
    size: u32,
}

fn data_dir(opt: &[u8], dd_at: usize, count: usize, index: usize) -> Option<DataDir> {
    if index >= count {
        return None;
    }
    let at = dd_at.checked_add(index.checked_mul(8)?)?;
    let addr = ru32(opt, at, false).ok()?;
    let size = ru32(opt, at + 4, false).ok()?;
    Some(DataDir { addr, size })
}

fn read_sections(reader: &mut Reader, at: u64, count: usize) -> Result<Vec<Section>, MetaError> {
    if count == 0 {
        return Ok(Vec::new());
    }
    let bytes = count.checked_mul(40).ok_or_else(MetaError::limit)?;
    let buf = reader.read_at(at, bytes, TABLE_CAP)?;
    let mut out = Vec::with_capacity(count);
    for index in 0..count {
        let base = index * 40;
        out.push(Section {
            vsize: ru32(&buf, base + 8, false)?,
            va: ru32(&buf, base + 12, false)?,
            raw_size: ru32(&buf, base + 16, false)?,
            raw: ru32(&buf, base + 20, false)?,
        });
    }
    Ok(out)
}

fn rva_to_off(sections: &[Section], rva: u32, span: u32) -> Result<u64, MetaError> {
    let end = rva.checked_add(span).ok_or_else(MetaError::limit)?;
    for section in sections {
        let cover = section.vsize.max(section.raw_size);
        let sec_end = section.va.checked_add(cover).ok_or_else(MetaError::limit)?;
        if rva >= section.va && end <= sec_end {
            let delta = rva - section.va;
            if delta > section.raw_size || span > section.raw_size - delta {
                return Err(MetaError::truncated());
            }
            return Ok(u64::from(section.raw) + u64::from(delta));
        }
    }
    Err(MetaError::format())
}

fn read_version(
    reader: &mut Reader,
    sections: &[Section],
    dir: DataDir,
    meta: &mut ExeMeta,
) -> Result<(), MetaError> {
    if dir.size as usize > BLOB_CAP {
        return Err(MetaError::limit());
    }
    let root_off = rva_to_off(sections, dir.addr, 16)?;
    let data_rva = find_version_leaf(reader, sections, root_off, dir.addr)?;
    let data_off = rva_to_off(sections, data_rva, 16)?;
    let data = reader.read_at(data_off, 16, BLOB_CAP)?;
    let blob_rva = ru32(&data, 0, false)?;
    let blob_size = ru32(&data, 4, false)? as usize;
    if blob_size == 0 || blob_size > BLOB_CAP {
        return Err(MetaError::limit());
    }
    let blob_off = rva_to_off(sections, blob_rva, blob_size as u32)?;
    let blob = reader.read_at(blob_off, blob_size, BLOB_CAP)?;
    apply_version(&blob, meta)
}

fn find_version_leaf(
    reader: &mut Reader,
    sections: &[Section],
    root_off: u64,
    root_rva: u32,
) -> Result<u32, MetaError> {
    let type_dir = read_res_dir(reader, sections, root_off)?;
    let type_entry = type_dir
        .into_iter()
        .find(|entry| entry.id == RT_VERSION && entry.directory)
        .ok_or_else(MetaError::format)?;
    let name_off = res_child_off(sections, root_rva, root_off, type_entry.offset)?;
    let name_dir = read_res_dir(reader, sections, name_off)?;
    let name_entry = name_dir
        .into_iter()
        .find(|entry| entry.directory)
        .ok_or_else(MetaError::format)?;
    let lang_off = res_child_off(sections, root_rva, root_off, name_entry.offset)?;
    let lang_dir = read_res_dir(reader, sections, lang_off)?;
    let lang_entry = lang_dir
        .into_iter()
        .find(|entry| !entry.directory)
        .ok_or_else(MetaError::format)?;
    root_rva
        .checked_add(lang_entry.offset)
        .ok_or_else(MetaError::limit)
}

struct ResEntry {
    id: u32,
    offset: u32,
    directory: bool,
}

fn read_res_dir(
    reader: &mut Reader,
    sections: &[Section],
    off: u64,
) -> Result<Vec<ResEntry>, MetaError> {
    let head = reader.read_at(off, 16, BLOB_CAP)?;
    let named = ru16(&head, 12, false)? as usize;
    let ids = ru16(&head, 14, false)? as usize;
    let count = named.checked_add(ids).ok_or_else(MetaError::limit)?;
    if count > MAX_RES_ENTRIES {
        return Err(MetaError::limit());
    }
    if count == 0 {
        return Ok(Vec::new());
    }
    let body = reader.read_at(off + 16, count * 8, BLOB_CAP)?;
    let mut out = Vec::with_capacity(count);
    for index in 0..count {
        let base = index * 8;
        let id_raw = ru32(&body, base, false)?;
        let off_raw = ru32(&body, base + 4, false)?;
        // Named entries are skipped: VERSIONINFO is an integer id.
        if id_raw & 0x8000_0000 != 0 {
            continue;
        }
        out.push(ResEntry {
            id: id_raw,
            offset: off_raw & 0x7fff_ffff,
            directory: off_raw & 0x8000_0000 != 0,
        });
    }
    let _ = sections;
    Ok(out)
}

fn res_child_off(
    sections: &[Section],
    root_rva: u32,
    root_off: u64,
    child: u32,
) -> Result<u64, MetaError> {
    // A subdirectory offset is relative to the resource directory root.
    let rva = root_rva.checked_add(child).ok_or_else(MetaError::limit)?;
    let _ = root_off;
    rva_to_off(sections, rva, 16)
}

fn apply_version(blob: &[u8], meta: &mut ExeMeta) -> Result<(), MetaError> {
    let root = parse_node(blob, 0, 0)?;
    if root.key != "VS_VERSION_INFO" {
        return Err(MetaError::format());
    }
    let fixed = fixed_version(&root.value);
    let mut tables = Vec::new();
    let mut translation: Option<(u16, u16)> = None;
    for child in &root.children {
        if child.key == "StringFileInfo" {
            for table in &child.children {
                let mut pairs = Vec::new();
                for string in &table.children {
                    if string.key.is_empty() {
                        continue;
                    }
                    let value = utf16(&string.value);
                    if !value.is_empty() {
                        pairs.push((string.key.clone(), value));
                    }
                }
                tables.push((table.key.clone(), pairs));
            }
        } else if child.key == "VarFileInfo" {
            for var in &child.children {
                if var.key == "Translation" && var.value.len() >= 4 {
                    let lang = ru16(&var.value, 0, false)?;
                    let codepage = ru16(&var.value, 2, false)?;
                    translation = Some((lang, codepage));
                }
            }
        }
    }
    if tables.is_empty() && fixed.is_none() {
        return Err(MetaError::format());
    }
    let wanted = translation.map(|(lang, cp)| format!("{lang:04X}{cp:04X}"));
    let chosen_index = wanted
        .as_ref()
        .and_then(|id| {
            tables
                .iter()
                .position(|(key, _)| key.eq_ignore_ascii_case(id))
        })
        .unwrap_or(0);
    if tables.len() > 1 {
        if let Some((id, _)) = tables.get(chosen_index) {
            meta.row(Row::VersionBlock, id.clone());
        }
    }
    if let Some((_, pairs)) = tables.get(chosen_index) {
        for (key, value) in pairs {
            if let Some(row) = version_row(key) {
                meta.row(row, value.clone());
                if key == "ProductName" {
                    meta.product_name = Some(value.clone());
                } else if key == "FileDescription" && meta.file_description.is_none() {
                    meta.file_description = Some(value.clone());
                } else if (key == "FileVersion" || key == "ProductVersion")
                    && meta.version.is_none()
                {
                    meta.version = Some(value.clone());
                }
            }
        }
    }
    if let Some(fixed) = fixed {
        let same = meta.version.as_deref() == Some(fixed.as_str());
        if !same {
            meta.row(Row::FixedFileVersion, fixed.clone());
        }
        if meta.version.is_none() {
            meta.version = Some(fixed);
        }
    }
    Ok(())
}

fn version_row(key: &str) -> Option<Row> {
    Some(match key {
        "ProductName" => Row::ProductName,
        "FileDescription" => Row::FileDescription,
        "FileVersion" => Row::FileVersion,
        "ProductVersion" => Row::ProductVersion,
        "CompanyName" => Row::Company,
        "OriginalFilename" => Row::OriginalFilename,
        _ => return None,
    })
}

struct Node {
    key: String,
    value: Vec<u8>,
    children: Vec<Node>,
}

fn parse_node(blob: &[u8], offset: usize, depth: usize) -> Result<Node, MetaError> {
    if depth > MAX_VERSION_DEPTH {
        return Err(MetaError::limit());
    }
    if offset.checked_add(6).ok_or_else(MetaError::limit)? > blob.len() {
        return Err(MetaError::truncated());
    }
    let w_length = ru16(blob, offset, false)? as usize;
    let w_value = ru16(blob, offset + 2, false)? as usize;
    let w_type = ru16(blob, offset + 4, false)?;
    if w_length < 6 || offset + w_length > blob.len() {
        return Err(MetaError::truncated());
    }
    let node_end = offset + w_length;
    let (key, mut cursor) = read_utf16_z(blob, offset + 6, node_end)?;
    cursor = align4(offset, cursor).min(node_end);
    let value_len = if w_type == 1 {
        w_value.saturating_mul(2)
    } else {
        w_value
    };
    let value_len = if cursor + value_len > node_end && w_type == 1 && cursor + w_value <= node_end
    {
        // A few writers store the text length in bytes. Accept that form.
        w_value
    } else {
        value_len
    };
    if cursor + value_len > node_end {
        return Err(MetaError::truncated());
    }
    let value = blob[cursor..cursor + value_len].to_vec();
    cursor = align4(offset, cursor + value_len).min(node_end);
    let mut children = Vec::new();
    while cursor + 6 <= node_end {
        let child_len = ru16(blob, cursor, false)? as usize;
        if child_len < 6 || cursor + child_len > node_end {
            break;
        }
        children.push(parse_node(blob, cursor, depth + 1)?);
        cursor = align4(offset, cursor + child_len).min(node_end);
        if children.len() > 64 {
            return Err(MetaError::limit());
        }
    }
    Ok(Node {
        key,
        value,
        children,
    })
}

fn align4(base: usize, pos: usize) -> usize {
    let rel = pos.saturating_sub(base);
    let pad = (4 - rel % 4) % 4;
    pos + pad
}

fn read_utf16_z(blob: &[u8], mut at: usize, end: usize) -> Result<(String, usize), MetaError> {
    let mut units = Vec::new();
    loop {
        if at + 2 > end {
            return Err(MetaError::truncated());
        }
        let unit = ru16(blob, at, false)?;
        at += 2;
        if unit == 0 {
            break;
        }
        units.push(unit);
        if units.len() > read::VALUE_CHARS {
            return Err(MetaError::limit());
        }
    }
    Ok((read::clean(&String::from_utf16_lossy(&units)), at))
}

fn utf16(bytes: &[u8]) -> String {
    let units: Vec<u16> = bytes
        .chunks(2)
        .filter(|chunk| chunk.len() == 2)
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
        .take_while(|unit| *unit != 0)
        .collect();
    read::clean(&String::from_utf16_lossy(&units))
}

fn fixed_version(value: &[u8]) -> Option<String> {
    if value.len() < 16 {
        return None;
    }
    let sig = u32::from_le_bytes(value[0..4].try_into().ok()?);
    if sig != 0xFEEF_04BD {
        return None;
    }
    let ms = u32::from_le_bytes(value[8..12].try_into().ok()?);
    let ls = u32::from_le_bytes(value[12..16].try_into().ok()?);
    Some(format!(
        "{}.{}.{}.{}",
        ms >> 16,
        ms & 0xffff,
        ls >> 16,
        ls & 0xffff
    ))
}

fn read_certificate(
    reader: &mut Reader,
    dir: DataDir,
    meta: &mut ExeMeta,
) -> Result<(), MetaError> {
    let size = dir.size as usize;
    if !(8..=BLOB_CAP).contains(&size) {
        return Err(MetaError::limit());
    }
    // The security directory's address is a file offset, not an RVA.
    let buf = reader.read_at(u64::from(dir.addr), size, BLOB_CAP)?;
    let dw_length = ru32(&buf, 0, false)? as usize;
    if dw_length < 8 || dw_length > buf.len() {
        return Err(MetaError::truncated());
    }
    let cert_type = ru16(&buf, 6, false)?;
    if cert_type != 2 {
        return Err(MetaError::format());
    }
    let pkcs7 = &buf[8..dw_length];
    let names: CertNames = der::signed_data_signer(pkcs7)?;
    if !names.signer.is_empty() {
        meta.row(Row::Signer, names.signer);
    }
    if !names.issuer.is_empty() {
        meta.row(Row::Issuer, names.issuer);
    }
    if !names.validity.is_empty() {
        meta.row(Row::Validity, names.validity);
    }
    Ok(())
}

fn machine_name(machine: u16) -> String {
    let name = match machine {
        0x014c => "i386",
        0x8664 => "x86-64",
        0x01c0 => "ARM",
        0xaa64 => "AArch64",
        0x01c4 => "ARMv7",
        _ => return format!("0x{machine:04X}"),
    };
    name.to_string()
}

fn kind_name(characteristics: u16, subsystem: u16) -> String {
    let dll = characteristics & 0x2000 != 0;
    let base = if dll { "DLL" } else { "EXE" };
    let sub = match subsystem {
        1 => "native",
        2 => "gui",
        3 => "console",
        _ => "",
    };
    if sub.is_empty() {
        base.to_string()
    } else {
        format!("{base} ({sub})")
    }
}
