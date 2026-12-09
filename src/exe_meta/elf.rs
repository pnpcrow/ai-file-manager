//! ELF headers, the interpreter, the build id, and dynamic dependencies.
//!
//! An AppImage is an ELF whose `e_ident[8..11]` is `AI\x01` or `AI\x02`.
//! Type 2 carries a squashfs image after the section header table. The image
//! is read, never mounted, and never executed.

use super::desktop::{self, Desktop};
use super::read::{self, ru16, ru32, ru64, MetaError, Reader, TABLE_CAP};
use super::squash;
use super::{ExeMeta, Format, Row, Signature, Verify};

const MAX_PHDR: usize = 512;
const MAX_SHDR: usize = 512;
const MAX_NEEDED: usize = 64;
const NOTE_CAP: usize = 64 * 1024;

struct Header {
    class64: bool,
    be: bool,
    osabi: u8,
    appimage: Option<u8>,
    kind: u16,
    machine: u16,
    phoff: u64,
    shoff: u64,
    phentsize: u16,
    phnum: u16,
    shentsize: u16,
    shnum: u16,
    shstrndx: u16,
}

pub fn parse(reader: &mut Reader, head: &[u8]) -> Result<ExeMeta, MetaError> {
    let header = header(head, reader.len())?;
    let mut meta = ExeMeta::new(
        if header.appimage.is_some() {
            Format::AppImage
        } else {
            Format::Elf
        },
        Signature::None,
        Verify::NotChecked,
    );
    meta.row(
        Row::Class,
        if header.class64 { "ELF64" } else { "ELF32" }.to_string(),
    );
    meta.row(
        Row::Endian,
        if header.be {
            "big".to_string()
        } else {
            "little".to_string()
        },
    );
    meta.row(Row::OsAbi, osabi_name(header.osabi));
    meta.row(Row::ElfType, type_name(header.kind));
    meta.row(Row::Machine, machine_name(header.machine));
    if let Some(kind) = header.appimage {
        meta.row(
            Row::AppImageKind,
            if kind == 1 {
                "type 1 (ISO9660)".to_string()
            } else {
                "type 2 (SquashFS)".to_string()
            },
        );
    }
    if let Err(_err) = programs(reader, &header, &mut meta) {
        // The header rows stay. A broken program header is not a hex fallback
        // once the file is clearly an ELF.
    }
    if header.appimage == Some(2) {
        attach_appimage(reader, &header, &mut meta);
    } else if header.appimage.is_none() {
        let _ = signature_sections(reader, &header, &mut meta, false);
    }
    Ok(meta)
}

fn header(head: &[u8], len: u64) -> Result<Header, MetaError> {
    if head.len() < 16 || &head[..4] != b"\x7fELF" {
        return Err(MetaError::format());
    }
    let class = head[4];
    let data = head[5];
    if !matches!(class, 1 | 2) || !matches!(data, 1 | 2) {
        return Err(MetaError::format());
    }
    let class64 = class == 2;
    let be = data == 2;
    let need = if class64 { 64 } else { 52 };
    if head.len() < need || len < need as u64 {
        return Err(MetaError::truncated());
    }
    let appimage = match &head[8..11] {
        b"AI\x01" => Some(1u8),
        b"AI\x02" => Some(2u8),
        _ => None,
    };
    let kind = ru16(head, 16, be)?;
    let machine = ru16(head, 18, be)?;
    let (phoff, shoff, phentsize, phnum, shentsize, shnum, shstrndx) = if class64 {
        (
            ru64(head, 32, be)?,
            ru64(head, 40, be)?,
            ru16(head, 54, be)?,
            ru16(head, 56, be)?,
            ru16(head, 58, be)?,
            ru16(head, 60, be)?,
            ru16(head, 62, be)?,
        )
    } else {
        (
            u64::from(ru32(head, 28, be)?),
            u64::from(ru32(head, 32, be)?),
            ru16(head, 42, be)?,
            ru16(head, 44, be)?,
            ru16(head, 46, be)?,
            ru16(head, 48, be)?,
            ru16(head, 50, be)?,
        )
    };
    Ok(Header {
        class64,
        be,
        osabi: head[7],
        appimage,
        kind,
        machine,
        phoff,
        shoff,
        phentsize,
        phnum,
        shentsize,
        shnum,
        shstrndx,
    })
}

struct Phdr {
    kind: u32,
    offset: u64,
    vaddr: u64,
    filesz: u64,
}

fn programs(reader: &mut Reader, header: &Header, meta: &mut ExeMeta) -> Result<(), MetaError> {
    let count = header.phnum as usize;
    if count == 0 {
        return Ok(());
    }
    if count > MAX_PHDR {
        return Err(MetaError::limit());
    }
    let entsize = header.phentsize as usize;
    let expect = if header.class64 { 56 } else { 32 };
    if entsize < expect {
        return Err(MetaError::format());
    }
    let bytes = count.checked_mul(entsize).ok_or_else(MetaError::limit)?;
    let table = reader.read_at(header.phoff, bytes, TABLE_CAP)?;
    let mut phdrs = Vec::with_capacity(count);
    for index in 0..count {
        let at = index * entsize;
        let item = if header.class64 {
            Phdr {
                kind: ru32(&table, at, header.be)?,
                offset: ru64(&table, at + 8, header.be)?,
                vaddr: ru64(&table, at + 16, header.be)?,
                filesz: ru64(&table, at + 32, header.be)?,
            }
        } else {
            Phdr {
                kind: ru32(&table, at, header.be)?,
                offset: u64::from(ru32(&table, at + 4, header.be)?),
                vaddr: u64::from(ru32(&table, at + 8, header.be)?),
                filesz: u64::from(ru32(&table, at + 16, header.be)?),
            }
        };
        phdrs.push(item);
    }
    for phdr in &phdrs {
        if phdr.kind == 3 && phdr.filesz > 0 && phdr.filesz <= 4096 {
            if let Ok(buf) = reader.read_at(phdr.offset, phdr.filesz as usize, 4096) {
                let text = read::c_string(&buf);
                if !text.is_empty() {
                    meta.row(Row::Interpreter, text);
                }
            }
        } else if phdr.kind == 4 && phdr.filesz > 0 && phdr.filesz <= NOTE_CAP as u64 {
            if let Ok(buf) = reader.read_at(phdr.offset, phdr.filesz as usize, NOTE_CAP) {
                if let Some(id) = build_id(&buf, header.class64, header.be) {
                    meta.row(Row::BuildId, id);
                }
            }
        }
    }
    if let Some(needed) = needed_names(reader, header, &phdrs) {
        if !needed.is_empty() {
            meta.row(Row::Needed, needed.join(", "));
        }
    }
    Ok(())
}

fn build_id(buf: &[u8], class64: bool, be: bool) -> Option<String> {
    let mut at = 0usize;
    let align = if class64 { 8 } else { 4 };
    while at + 12 <= buf.len() {
        let namesz = ru32(buf, at, be).ok()? as usize;
        let descsz = ru32(buf, at + 4, be).ok()? as usize;
        let kind = ru32(buf, at + 8, be).ok()?;
        let name_at = at + 12;
        let name_end = name_at.checked_add(namesz)?;
        let desc_at = align_up(name_end, align);
        let desc_end = desc_at.checked_add(descsz)?;
        if desc_end > buf.len() || namesz > 256 || descsz > 64 {
            return None;
        }
        let name = &buf[name_at..name_end];
        if kind == 3 && name.starts_with(b"GNU") && descsz > 0 {
            return Some(
                buf[desc_at..desc_end]
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect(),
            );
        }
        at = align_up(desc_end, align);
    }
    None
}

fn align_up(value: usize, align: usize) -> usize {
    value.saturating_add(align - 1) / align * align
}

fn needed_names(reader: &mut Reader, header: &Header, phdrs: &[Phdr]) -> Option<Vec<String>> {
    let dynamic = phdrs.iter().find(|phdr| phdr.kind == 2)?;
    if dynamic.filesz == 0 || dynamic.filesz > TABLE_CAP as u64 {
        return None;
    }
    let buf = reader
        .read_at(dynamic.offset, dynamic.filesz as usize, TABLE_CAP)
        .ok()?;
    let step = if header.class64 { 16 } else { 8 };
    let mut strtab_vaddr = None;
    let mut strsz = None;
    let mut needs = Vec::new();
    let mut at = 0usize;
    while at + step <= buf.len() {
        let (tag, val) = if header.class64 {
            (
                ru64(&buf, at, header.be).ok()?,
                ru64(&buf, at + 8, header.be).ok()?,
            )
        } else {
            (
                u64::from(ru32(&buf, at, header.be).ok()?),
                u64::from(ru32(&buf, at + 4, header.be).ok()?),
            )
        };
        if tag == 0 {
            break;
        }
        if tag == 5 {
            strtab_vaddr = Some(val);
        } else if tag == 10 {
            strsz = Some(val);
        } else if tag == 1 {
            needs.push(val);
        }
        at += step;
        if needs.len() > MAX_NEEDED {
            break;
        }
    }
    let vaddr = strtab_vaddr?;
    let size = strsz.unwrap_or(0).min(256 * 1024);
    if size == 0 {
        return None;
    }
    let load = phdrs.iter().find(|phdr| {
        phdr.kind == 1 && vaddr >= phdr.vaddr && vaddr.saturating_sub(phdr.vaddr) < phdr.filesz
    })?;
    let delta = vaddr.checked_sub(load.vaddr)?;
    let off = load.offset.checked_add(delta)?;
    let bytes = reader.read_at(off, size as usize, 256 * 1024).ok()?;
    let mut names = Vec::new();
    for need in needs.into_iter().take(MAX_NEEDED) {
        let start = need as usize;
        if start >= bytes.len() {
            continue;
        }
        let end = bytes[start..]
            .iter()
            .position(|byte| *byte == 0)
            .map(|pos| start + pos)
            .unwrap_or(bytes.len());
        let name = read::clean_bytes(&bytes[start..end]);
        if !name.is_empty() {
            names.push(name);
        }
    }
    Some(names)
}

fn attach_appimage(reader: &mut Reader, header: &Header, meta: &mut ExeMeta) {
    let signed = signature_sections(reader, header, meta, true).unwrap_or(false);
    if signed {
        meta.signature = Signature::AppImageBlock;
    }
    let shnum = header.shnum as u64;
    let shentsize = header.shentsize as u64;
    let Some(start) = header.shoff.checked_add(shentsize.saturating_mul(shnum)) else {
        meta.unread(Row::ArchiveInfo);
        return;
    };
    match squash::read_appimage(reader, start) {
        Ok(found) => {
            if let Some(desktop) = found.desktop {
                apply_desktop(&desktop, meta);
            }
            if let Some(info) = found.metainfo {
                if let Ok(stream) = desktop::appstream(&info) {
                    meta.appstream_name = stream.names;
                    if let Some(version) = stream.version {
                        meta.version = Some(version);
                    }
                }
            }
        }
        Err(err) if err.fail == super::read::Fail::Unsupported => {
            meta.row(Row::Compression, found_compression(reader, start));
        }
        Err(_) => meta.unread(Row::ArchiveInfo),
    }
}

fn found_compression(reader: &mut Reader, start: u64) -> String {
    squash::compression_name(reader, start).unwrap_or_else(|_| "unknown".to_string())
}

fn apply_desktop(bytes: &[u8], meta: &mut ExeMeta) {
    let Ok(parsed) = desktop::parse_bytes(bytes) else {
        meta.unread(Row::ArchiveInfo);
        return;
    };
    push_desktop(meta, &parsed);
}

pub fn push_desktop(meta: &mut ExeMeta, parsed: &Desktop) {
    meta.desktop_name = parsed.name.clone();
    if meta.version.is_none() {
        meta.version = parsed.version.clone();
    }
    push_opt(meta, Row::DesktopType, &parsed.kind);
    push_opt(meta, Row::GenericName, &parsed.generic);
    push_opt(meta, Row::Comment, &parsed.comment);
    push_opt(meta, Row::Exec, &parsed.exec);
    push_opt(meta, Row::Icon, &parsed.icon);
    push_opt(meta, Row::Categories, &parsed.categories);
    push_opt(meta, Row::Terminal, &parsed.terminal);
    push_opt(meta, Row::DesktopVersion, &parsed.version);
}

fn push_opt(meta: &mut ExeMeta, row: Row, value: &Option<String>) {
    if let Some(value) = value {
        if !value.is_empty() {
            meta.row(row, value.clone());
        }
    }
}

fn signature_sections(
    reader: &mut Reader,
    header: &Header,
    meta: &mut ExeMeta,
    appimage: bool,
) -> Result<bool, MetaError> {
    if header.shoff == 0 || header.shnum == 0 {
        return Ok(false);
    }
    let count = header.shnum as usize;
    if count > MAX_SHDR {
        return Err(MetaError::limit());
    }
    let entsize = header.shentsize as usize;
    let expect = if header.class64 { 64 } else { 40 };
    if entsize < expect {
        return Err(MetaError::format());
    }
    let bytes = count.checked_mul(entsize).ok_or_else(MetaError::limit)?;
    let table = reader.read_at(header.shoff, bytes, TABLE_CAP)?;
    let strndx = header.shstrndx as usize;
    if strndx >= count {
        return Ok(false);
    }
    let (off, size) = section_loc(&table, strndx, entsize, header)?;
    if size == 0 || size > 64 * 1024 {
        return Ok(false);
    }
    let strings = reader.read_at(off, size as usize, 64 * 1024)?;
    let mut signed = false;
    for index in 0..count {
        let name_off = ru32(&table, index * entsize, header.be)? as usize;
        let name = read::c_string(strings.get(name_off..).unwrap_or(&[]));
        let named = name == ".sha256_sig" || name == ".sig_key";
        if appimage && named && section_has_bytes(reader, &table, index, entsize, header) {
            signed = true;
        }
        let _ = meta;
    }
    Ok(signed)
}

/// A named signature section counts only when it holds a non-zero byte.
/// An empty section, or one filled with zeros, is not a signature block.
fn section_has_bytes(
    reader: &mut Reader,
    table: &[u8],
    index: usize,
    entsize: usize,
    header: &Header,
) -> bool {
    let Ok((off, size)) = section_loc(table, index, entsize, header) else {
        return false;
    };
    if size == 0 || size > 64 * 1024 {
        return false;
    }
    let Ok(body) = reader.read_at(off, size as usize, 64 * 1024) else {
        return false;
    };
    body.iter().any(|byte| *byte != 0)
}

fn section_loc(
    table: &[u8],
    index: usize,
    entsize: usize,
    header: &Header,
) -> Result<(u64, u64), MetaError> {
    let at = index * entsize;
    if header.class64 {
        Ok((
            ru64(table, at + 24, header.be)?,
            ru64(table, at + 32, header.be)?,
        ))
    } else {
        Ok((
            u64::from(ru32(table, at + 16, header.be)?),
            u64::from(ru32(table, at + 20, header.be)?),
        ))
    }
}

fn osabi_name(abi: u8) -> String {
    match abi {
        0 => "SYSV",
        3 => "Linux",
        _ => return format!("0x{abi:02X}"),
    }
    .to_string()
}

fn type_name(kind: u16) -> String {
    match kind {
        1 => "REL",
        2 => "EXEC",
        3 => "DYN",
        4 => "CORE",
        _ => return format!("0x{kind:04X}"),
    }
    .to_string()
}

fn machine_name(machine: u16) -> String {
    match machine {
        3 => "i386",
        62 => "x86-64",
        183 => "AArch64",
        40 => "ARM",
        20 => "PowerPC",
        21 => "PowerPC64",
        _ => return format!("0x{machine:04X}"),
    }
    .to_string()
}
