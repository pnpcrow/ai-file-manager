//! Thin and fat Mach-O headers, plus the embedded code signature.
//!
//! A fat header shares its magic with a Java class file. A file is accepted
//! only when the first slice begins with a Mach-O magic. Signature blobs are
//! big-endian. The slice is not executed, and the signature is not verified.

use super::read::{self, ru32, ru64, MetaError, Reader, BLOB_CAP, TABLE_CAP};
use super::{ExeMeta, Format, Row, Signature, Verify};

const MAX_CMDS: usize = 4096;
const MAX_FAT: usize = 16;
const MAX_BLOBS: usize = 64;
const LC_CODE_SIGNATURE: u32 = 0x1d;
const CSMAGIC_EMBEDDED: u32 = 0xfade_0cc0;
const CSMAGIC_CODEDIRECTORY: u32 = 0xfade_0c02;
const CSSLOT_CODEDIRECTORY: u32 = 0;
const CSSLOT_SIGNATURE: u32 = 0x10000;
const CS_ADHOC: u32 = 0x2;

struct Mach {
    be: bool,
    class64: bool,
    cpu: i32,
    filetype: u32,
    ncmds: u32,
    sizeofcmds: u32,
    header: usize,
}

pub fn parse(reader: &mut Reader, head: &[u8]) -> Result<ExeMeta, MetaError> {
    if head.len() >= 4 && is_fat_magic(u32::from_be_bytes([head[0], head[1], head[2], head[3]])) {
        return parse_fat(reader);
    }
    let mach = mach_at(reader, 0)?;
    let mut meta = base_meta(&mach);
    apply_signature(reader, 0, &mach, &mut meta)?;
    Ok(meta)
}

fn parse_fat(reader: &mut Reader) -> Result<ExeMeta, MetaError> {
    let head = reader.read_at(0, 8, 8)?;
    let magic = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
    let be = matches!(magic, 0xCAFE_BABE | 0xCAFE_BABF);
    let fat64 = matches!(magic, 0xCAFE_BABF | 0xBFBA_FECA);
    let count = ru32(&head, 4, be)? as usize;
    if count == 0 || count > MAX_FAT {
        return Err(MetaError::format());
    }
    let entsize = if fat64 { 32 } else { 20 };
    let table = reader.read_at(8, count * entsize, TABLE_CAP)?;
    let mut slices = Vec::with_capacity(count);
    for index in 0..count {
        let at = index * entsize;
        let cpu = ru32(&table, at, be)? as i32;
        let (offset, size) = if fat64 {
            (ru64(&table, at + 8, be)?, ru64(&table, at + 16, be)?)
        } else {
            (
                u64::from(ru32(&table, at + 8, be)?),
                u64::from(ru32(&table, at + 12, be)?),
            )
        };
        let end = offset.checked_add(size).ok_or_else(MetaError::limit)?;
        if size < 4 || end > reader.len() {
            return Err(MetaError::format());
        }
        slices.push((cpu, offset));
    }
    let magic_bytes = reader.read_at(slices[0].1, 4, 4)?;
    if !is_macho_magic(&magic_bytes) {
        // Java class files start with the same 4 bytes as a fat header.
        return Err(MetaError::format());
    }
    let mach = mach_at(reader, slices[0].1)?;
    let mut meta = base_meta(&mach);
    let names: Vec<String> = slices.iter().map(|(cpu, _)| cpu_name(*cpu)).collect();
    meta.row(Row::FatArch, names.join(", "));
    apply_signature(reader, slices[0].1, &mach, &mut meta)?;
    Ok(meta)
}

fn base_meta(mach: &Mach) -> ExeMeta {
    let mut meta = ExeMeta::new(Format::MachO, Signature::None, Verify::NotChecked);
    meta.row(Row::Architecture, cpu_name(mach.cpu));
    meta.row(Row::Kind, file_kind(mach.filetype));
    meta.row(
        Row::Class,
        if mach.class64 { "64-bit" } else { "32-bit" }.to_string(),
    );
    meta
}

fn mach_at(reader: &mut Reader, base: u64) -> Result<Mach, MetaError> {
    let head = reader.read_at(base, 32, 32)?;
    if !is_macho_magic(&head) {
        return Err(MetaError::format());
    }
    let magic = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
    let (be, class64) = match magic {
        0xFEED_FACE => (true, false),
        0xCEFA_EDFE => (false, false),
        0xFEED_FACF => (true, true),
        0xCFFA_EDFE => (false, true),
        _ => return Err(MetaError::format()),
    };
    // The magic word was read as big-endian bytes. A little-endian Mach-O
    // stores the other fields little-endian; `be` selects that.
    let header = if class64 { 32 } else { 28 };
    if !class64 && head.len() < 28 {
        return Err(MetaError::truncated());
    }
    let ncmds = ru32(&head, 16, be)?;
    let sizeofcmds = ru32(&head, 20, be)?;
    if ncmds as usize > MAX_CMDS || sizeofcmds as usize > TABLE_CAP {
        return Err(MetaError::limit());
    }
    Ok(Mach {
        be,
        class64,
        cpu: ru32(&head, 4, be)? as i32,
        filetype: ru32(&head, 12, be)?,
        ncmds,
        sizeofcmds,
        header,
    })
}

/// The next command offset. A wrapping `at + cmdsize` on 32-bit is truncated.
pub(crate) fn command_end(at: usize, cmdsize: usize) -> Result<usize, MetaError> {
    at.checked_add(8).ok_or_else(MetaError::truncated)?;
    let next = at.checked_add(cmdsize).ok_or_else(MetaError::truncated)?;
    if cmdsize < 8 {
        return Err(MetaError::truncated());
    }
    Ok(next)
}

fn apply_signature(
    reader: &mut Reader,
    base: u64,
    mach: &Mach,
    meta: &mut ExeMeta,
) -> Result<(), MetaError> {
    let bytes = mach.sizeofcmds as usize;
    if bytes == 0 {
        return Ok(());
    }
    let cmds_at = base
        .checked_add(mach.header as u64)
        .ok_or_else(MetaError::limit)?;
    let cmds = reader.read_at(cmds_at, bytes, TABLE_CAP)?;
    let mut at = 0usize;
    let mut seen = 0usize;
    while seen < mach.ncmds as usize {
        let header_end = at.checked_add(8).ok_or_else(MetaError::truncated)?;
        if header_end > cmds.len() {
            return Err(MetaError::truncated());
        }
        seen += 1;
        let cmd = ru32(&cmds, at, mach.be)?;
        let cmdsize = ru32(&cmds, at + 4, mach.be)? as usize;
        let next = command_end(at, cmdsize)?;
        if next > cmds.len() {
            return Err(MetaError::truncated());
        }
        if cmd == LC_CODE_SIGNATURE && cmdsize >= 16 {
            let dataoff = ru32(&cmds, at + 8, mach.be)? as u64;
            let datasize = ru32(&cmds, at + 12, mach.be)? as usize;
            // A broken blob keeps the header rows. Only the signature line fails.
            match base.checked_add(dataoff) {
                Some(at_blob) => {
                    if read_superblob(reader, at_blob, datasize, meta).is_err() {
                        meta.unread(Row::SignatureInfo);
                    }
                }
                None => meta.unread(Row::SignatureInfo),
            }
            return Ok(());
        }
        at = next;
    }
    Ok(())
}

fn read_superblob(
    reader: &mut Reader,
    at: u64,
    size: usize,
    meta: &mut ExeMeta,
) -> Result<(), MetaError> {
    if !(12..=BLOB_CAP).contains(&size) {
        return Err(MetaError::limit());
    }
    let blob = reader.read_at(at, size, BLOB_CAP)?;
    let magic = ru32(&blob, 0, true)?;
    if magic != CSMAGIC_EMBEDDED {
        return Err(MetaError::format());
    }
    let length = ru32(&blob, 4, true)? as usize;
    let count = ru32(&blob, 8, true)? as usize;
    if length > blob.len() || count > MAX_BLOBS {
        return Err(MetaError::limit());
    }
    let mut code_dir: Option<(usize, usize)> = None;
    let mut cms_len = 0usize;
    for index in 0..count {
        let pos = 12 + index * 8;
        if pos + 8 > length {
            return Err(MetaError::truncated());
        }
        let kind = ru32(&blob, pos, true)?;
        let offset = ru32(&blob, pos + 4, true)? as usize;
        if offset >= length || offset + 8 > length {
            continue;
        }
        let slot_len = ru32(&blob, offset + 4, true)? as usize;
        if kind == CSSLOT_CODEDIRECTORY {
            code_dir = Some((offset, slot_len.min(length - offset)));
        } else if kind == CSSLOT_SIGNATURE {
            cms_len = slot_len;
        }
    }
    let mut ad_hoc = false;
    if let Some((offset, len)) = code_dir {
        let dir = read::slice_at(&blob, offset, len.min(blob.len() - offset))?;
        if ru32(dir, 0, true)? != CSMAGIC_CODEDIRECTORY {
            return Err(MetaError::format());
        }
        let version = ru32(dir, 8, true)?;
        let flags = ru32(dir, 12, true)?;
        if flags & CS_ADHOC != 0 {
            ad_hoc = true;
        }
        let ident_off = ru32(dir, 20, true)? as usize;
        if let Some(text) = string_at(dir, ident_off) {
            if !text.is_empty() {
                meta.identifier = Some(text.clone());
                meta.row(Row::Identifier, text);
            }
        }
        if version >= 0x20200 && dir.len() >= 52 {
            let team_off = ru32(dir, 48, true)? as usize;
            if let Some(text) = string_at(dir, team_off) {
                if !text.is_empty() {
                    meta.row(Row::TeamId, text);
                }
            }
        }
    }
    if ad_hoc {
        meta.signature = Signature::AdHoc;
    } else if cms_len > 8 {
        meta.signature = Signature::Certificate;
    } else {
        // An empty CMS slot is not an ad-hoc signature.
        meta.signature = Signature::None;
        meta.unread(Row::SignatureInfo);
    }
    Ok(())
}

fn string_at(buf: &[u8], offset: usize) -> Option<String> {
    let rest = buf.get(offset..)?;
    let text = read::c_string(rest);
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn is_fat_magic(magic: u32) -> bool {
    matches!(magic, 0xCAFE_BABE | 0xCAFE_BABF | 0xBEBA_FECA | 0xBFBA_FECA)
}

pub fn is_macho_magic(head: &[u8]) -> bool {
    if head.len() < 4 {
        return false;
    }
    let magic = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
    matches!(magic, 0xFEED_FACE | 0xCEFA_EDFE | 0xFEED_FACF | 0xCFFA_EDFE)
}

fn cpu_name(cpu: i32) -> String {
    let cpu = cpu as u32;
    let name = match cpu {
        7 => "i386",
        0x0100_0007 => "x86-64",
        12 => "ARM",
        0x0100_000c => "ARM64",
        18 => "PowerPC",
        0x0100_0012 => "PowerPC64",
        _ => return format!("0x{cpu:08X}"),
    };
    name.to_string()
}

fn file_kind(filetype: u32) -> String {
    match filetype {
        2 => "EXECUTE",
        6 => "DYLIB",
        8 => "BUNDLE",
        _ => return format!("0x{filetype:X}"),
    }
    .to_string()
}
