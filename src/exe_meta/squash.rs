//! A read-only squashfs 4 reader for the inside of a type 2 AppImage.
//!
//! Only the root `.desktop`, `usr/share/metainfo/*.xml`, and the superblock
//! are visited. Metadata blocks stay at the format's 8 KiB uncompressed
//! size. gzip and zstd use the crates already linked; xz uses the process's
//! `liblzma`. lzma, lzo, and lz4 are reported as unsupported. The image is
//! not mounted and no helper program is started.

use super::read::{ru16, ru32, ru64, MetaError, Reader, TEXT_CAP};

const META_SIZE: usize = 8192;
const MAX_BLOCKS: usize = 64;
const MAX_INODES: usize = 4096;
const MAX_DIR_ENTRIES: usize = 4096;
const MAX_DEPTH: usize = 8;
const MAX_BLOCK: usize = 1024 * 1024;
const INVALID_FRAG: u32 = 0xffff_ffff;

const GZIP: u16 = 1;
const LZMA: u16 = 2;
const LZO: u16 = 3;
const XZ: u16 = 4;
const LZ4: u16 = 5;
const ZSTD: u16 = 6;

pub struct Found {
    pub desktop: Option<Vec<u8>>,
    pub metainfo: Option<Vec<u8>>,
}

struct Super {
    be: bool,
    block_size: u32,
    compression: u16,
    inodes: u32,
    root: u64,
    inode_table: u64,
    dir_table: u64,
    frag_table: u64,
    base: u64,
}

pub fn compression_name(reader: &mut Reader, start: u64) -> Result<String, MetaError> {
    let superblock = read_super(reader, start)?;
    Ok(match superblock.compression {
        GZIP => "gzip",
        LZMA => "lzma",
        LZO => "lzo",
        XZ => "xz",
        LZ4 => "lz4",
        ZSTD => "zstd",
        other => return Ok(format!("0x{other:X}")),
    }
    .to_string())
}

pub fn read_appimage(reader: &mut Reader, start: u64) -> Result<Found, MetaError> {
    let superblock = read_super(reader, start)?;
    if superblock.inodes > 10_000_000 {
        return Err(MetaError::limit());
    }
    if !supported(superblock.compression) {
        return Err(MetaError::unsupported());
    }
    let mut walk = Walk {
        reader,
        superblock,
        seen: 0,
    };
    let root = walk.inode_from_ref(walk.superblock.root)?;
    let mut found = Found {
        desktop: None,
        metainfo: None,
    };
    walk.directory(&root, 0, &mut found, &[])?;
    Ok(found)
}

fn interesting(path: &[&str], name: &str) -> bool {
    match path {
        [] => name.ends_with(".desktop") || name == "usr",
        ["usr"] => name == "share",
        ["usr", "share"] => name == "metainfo",
        ["usr", "share", "metainfo"] => name.ends_with(".xml"),
        _ => false,
    }
}

fn supported(id: u16) -> bool {
    matches!(id, GZIP | XZ | ZSTD)
}

fn read_super(reader: &mut Reader, start: u64) -> Result<Super, MetaError> {
    let buf = reader.read_at(start, 96, 96)?;
    let be = match &buf[..4] {
        b"hsqs" => false,
        b"sqsh" => true,
        _ => return Err(MetaError::format()),
    };
    let block_size = ru32(&buf, 12, be)?;
    if block_size == 0 || block_size as usize > MAX_BLOCK || !block_size.is_power_of_two() {
        return Err(MetaError::limit());
    }
    let major = ru16(&buf, 28, be)?;
    if major != 4 {
        return Err(MetaError::format());
    }
    Ok(Super {
        be,
        block_size,
        compression: ru16(&buf, 20, be)?,
        inodes: ru32(&buf, 4, be)?,
        root: ru64(&buf, 32, be)?,
        inode_table: table_at(start, ru64(&buf, 64, be)?)?,
        dir_table: table_at(start, ru64(&buf, 72, be)?)?,
        frag_table: table_at(start, ru64(&buf, 80, be)?)?,
        base: start,
    })
}

/// `u64::MAX` is the unused-table marker. Adding it to the image base would
/// overflow, and the table is only touched if a file actually needs it.
fn table_at(start: u64, offset: u64) -> Result<u64, MetaError> {
    if offset == u64::MAX {
        return Ok(u64::MAX);
    }
    start.checked_add(offset).ok_or_else(MetaError::limit)
}

struct Inode {
    kind: u16,
    start_block: u64,
    offset: u32,
    file_size: u64,
    fragment: u32,
    frag_offset: u32,
    blocks: Vec<u32>,
}

struct Walk<'a> {
    reader: &'a mut Reader,
    superblock: Super,
    seen: usize,
}

impl Walk<'_> {
    fn directory(
        &mut self,
        inode: &Inode,
        depth: usize,
        found: &mut Found,
        path: &[&str],
    ) -> Result<(), MetaError> {
        if depth > MAX_DEPTH {
            return Err(MetaError::limit());
        }
        if inode.kind != 1 && inode.kind != 8 {
            return Err(MetaError::format());
        }
        let listing = self.dir_bytes(inode)?;
        let entries = dir_entries(&listing, self.superblock.be)?;
        let names: Vec<String> = entries.iter().map(|entry| entry.name.clone()).collect();
        for (entry, name) in entries.iter().zip(names.iter()) {
            if !interesting(path, name) || !matches!(entry.kind, 1 | 2 | 8 | 9) {
                continue;
            }
            self.seen += 1;
            if self.seen > MAX_INODES {
                return Err(MetaError::limit());
            }
            let child = self.inode_at(entry.block, entry.offset)?;
            if matches!(child.kind, 2 | 9) {
                if path.is_empty() && name.ends_with(".desktop") && found.desktop.is_none() {
                    found.desktop = Some(self.file_bytes(&child, TEXT_CAP)?);
                }
                if path == ["usr", "share", "metainfo"]
                    && name.ends_with(".xml")
                    && found.metainfo.is_none()
                {
                    found.metainfo = Some(self.file_bytes(&child, TEXT_CAP)?);
                }
            } else if matches!(child.kind, 1 | 8) {
                let mut next = [""; 8];
                let next_len = path.len() + 1;
                if next_len > MAX_DEPTH {
                    return Err(MetaError::limit());
                }
                next[..path.len()].copy_from_slice(path);
                next[path.len()] = name;
                self.directory(&child, depth + 1, found, &next[..next_len])?;
            }
            if found.desktop.is_some() && found.metainfo.is_some() {
                return Ok(());
            }
        }
        Ok(())
    }

    fn dir_bytes(&mut self, inode: &Inode) -> Result<Vec<u8>, MetaError> {
        let size = inode.file_size;
        if size < 3 || size > TEXT_CAP as u64 {
            return Err(MetaError::limit());
        }
        let want = (size - 3) as usize;
        self.meta_bytes(
            self.superblock.dir_table,
            inode.start_block,
            inode.offset,
            want,
        )
    }

    fn inode_from_ref(&mut self, reference: u64) -> Result<Inode, MetaError> {
        let block = reference >> 16;
        let offset = (reference & 0xffff) as u32;
        self.inode_at(block, offset)
    }

    fn inode_at(&mut self, block: u64, offset: u32) -> Result<Inode, MetaError> {
        let be = self.superblock.be;
        let block_size = self.superblock.block_size;
        let table = self.superblock.inode_table;
        let head = self.meta_bytes(table, block, offset, 16)?;
        let kind = ru16(&head, 0, be)?;
        let header = match kind {
            1 => 32,
            8 => 40,
            2 => 32,
            9 => 56,
            _ => return Err(MetaError::format()),
        };
        let mut bytes = self.meta_bytes(table, block, offset, header)?;
        if matches!(kind, 2 | 9) {
            let (file_size, fragment) = if kind == 9 {
                (ru64(&bytes, 24, be)?, ru32(&bytes, 44, be)?)
            } else {
                (u64::from(ru32(&bytes, 28, be)?), ru32(&bytes, 20, be)?)
            };
            let extra = block_count(file_size, fragment, block_size)? * 4;
            bytes = self.meta_bytes(table, block, offset, header + extra)?;
        }
        parse_inode(&bytes, be, block_size)
    }

    fn file_bytes(&mut self, inode: &Inode, cap: usize) -> Result<Vec<u8>, MetaError> {
        if !matches!(inode.kind, 2 | 9) {
            return Err(MetaError::format());
        }
        if inode.file_size > cap as u64 {
            return Err(MetaError::limit());
        }
        let block_size = self.superblock.block_size as usize;
        let file_size = inode.file_size as usize;
        let full = if inode.fragment == INVALID_FRAG {
            if file_size == 0 {
                0
            } else {
                file_size.div_ceil(block_size)
            }
        } else {
            file_size / block_size
        };
        if full > inode.blocks.len() || full > MAX_BLOCKS {
            return Err(MetaError::limit());
        }
        let mut out = Vec::with_capacity(file_size);
        let mut cursor = self
            .superblock
            .base
            .checked_add(inode.start_block)
            .ok_or_else(MetaError::limit)?;
        for raw in inode.blocks.iter().copied().take(full) {
            self.reader.check()?;
            if out.len() >= file_size {
                break;
            }
            if raw == 0 {
                let hole = block_size.min(file_size - out.len());
                out.extend(std::iter::repeat_n(0u8, hole));
                continue;
            }
            let uncompressed = raw & (1 << 24) != 0;
            let stored = (raw & 0x00ff_ffff) as usize;
            if stored == 0 || stored > MAX_BLOCK {
                return Err(MetaError::limit());
            }
            let packed = self.reader.read_at(cursor, stored, MAX_BLOCK)?;
            cursor = cursor.saturating_add(stored as u64);
            let plain = if uncompressed {
                packed
            } else {
                decompress(
                    &packed,
                    self.superblock.compression,
                    block_size,
                    self.reader,
                )?
            };
            let room = file_size - out.len();
            out.extend(plain.into_iter().take(room));
        }
        if inode.fragment != INVALID_FRAG && out.len() < file_size {
            let tail = self.fragment_tail(inode)?;
            let room = file_size - out.len();
            out.extend(tail.into_iter().take(room));
        }
        if out.len() != file_size {
            return Err(MetaError::truncated());
        }
        Ok(out)
    }

    fn fragment_tail(&mut self, inode: &Inode) -> Result<Vec<u8>, MetaError> {
        let index = inode.fragment as usize;
        if index > 100_000 {
            return Err(MetaError::limit());
        }
        let per = META_SIZE / 16;
        let block = index / per;
        let inner = (index % per) * 16;
        let loc_off = self
            .superblock
            .frag_table
            .checked_add((block * 8) as u64)
            .ok_or_else(MetaError::limit)?;
        let loc = ru64(&self.reader.read_at(loc_off, 8, 8)?, 0, self.superblock.be)?;
        let meta_at = self
            .superblock
            .base
            .checked_add(loc)
            .ok_or_else(MetaError::limit)?;
        let meta = self.meta_block(meta_at)?;
        if inner + 16 > meta.len() {
            return Err(MetaError::truncated());
        }
        let start = ru64(&meta, inner, self.superblock.be)?;
        let size = ru32(&meta, inner + 8, self.superblock.be)?;
        let uncompressed = size & (1 << 24) != 0;
        let stored = (size & 0x00ff_ffff) as usize;
        if stored == 0 || stored > MAX_BLOCK {
            return Err(MetaError::limit());
        }
        let packed = self.reader.read_at(
            self.superblock
                .base
                .checked_add(start)
                .ok_or_else(MetaError::limit)?,
            stored,
            MAX_BLOCK,
        )?;
        let plain = if uncompressed {
            packed
        } else {
            decompress(
                &packed,
                self.superblock.compression,
                self.superblock.block_size as usize,
                self.reader,
            )?
        };
        let begin = inode.frag_offset as usize;
        let need = (inode.file_size as usize) % (self.superblock.block_size as usize);
        let end = begin.checked_add(need).ok_or_else(MetaError::limit)?;
        if end > plain.len() {
            return Err(MetaError::truncated());
        }
        Ok(plain[begin..end].to_vec())
    }

    fn meta_bytes(
        &mut self,
        table: u64,
        block: u64,
        offset: u32,
        want: usize,
    ) -> Result<Vec<u8>, MetaError> {
        if want > TEXT_CAP {
            return Err(MetaError::limit());
        }
        let mut out = Vec::with_capacity(want);
        let mut index = block;
        let mut skip = offset as usize;
        let mut guard = 0usize;
        while out.len() < want {
            if guard >= MAX_BLOCKS {
                return Err(MetaError::limit());
            }
            guard += 1;
            let data = self.meta_block_index(table, index)?;
            if skip >= data.len() {
                return Err(MetaError::truncated());
            }
            let take = (want - out.len()).min(data.len() - skip);
            out.extend_from_slice(&data[skip..skip + take]);
            skip = 0;
            index = index.saturating_add(1);
        }
        Ok(out)
    }

    fn meta_block_index(&mut self, table: u64, index: u64) -> Result<Vec<u8>, MetaError> {
        if index > MAX_BLOCKS as u64 {
            return Err(MetaError::limit());
        }
        let mut at = table;
        for _ in 0..index {
            let hdr = ru16(&self.reader.read_at(at, 2, 2)?, 0, self.superblock.be)?;
            let size = (hdr & 0x7fff) as u64;
            if size == 0 {
                return Err(MetaError::format());
            }
            at = at.checked_add(2 + size).ok_or_else(MetaError::limit)?;
        }
        self.meta_block(at)
    }

    fn meta_block(&mut self, at: u64) -> Result<Vec<u8>, MetaError> {
        let hdr = ru16(&self.reader.read_at(at, 2, 2)?, 0, self.superblock.be)?;
        let stored = (hdr & 0x7fff) as usize;
        if stored == 0 || stored > META_SIZE {
            return Err(MetaError::limit());
        }
        let packed = self.reader.read_at(at + 2, stored, META_SIZE)?;
        if hdr & 0x8000 != 0 {
            return Ok(packed);
        }
        decompress(&packed, self.superblock.compression, META_SIZE, self.reader)
    }
}

struct DirEntry {
    block: u64,
    offset: u32,
    kind: u16,
    name: String,
}

fn dir_entries(buf: &[u8], be: bool) -> Result<Vec<DirEntry>, MetaError> {
    let mut at = 0usize;
    let mut out = Vec::new();
    while at + 12 <= buf.len() {
        let count = (ru32(buf, at, be)? as usize)
            .checked_add(1)
            .ok_or_else(MetaError::limit)?;
        let start_block = u64::from(ru32(buf, at + 4, be)?);
        let inode_base = ru32(buf, at + 8, be)? as i64;
        at += 12;
        if count > MAX_DIR_ENTRIES {
            return Err(MetaError::limit());
        }
        for _ in 0..count {
            if at + 8 > buf.len() {
                return Err(MetaError::truncated());
            }
            let offset = u32::from(ru16(buf, at, be)?);
            let delta = ru16(buf, at + 2, be)? as i16 as i64;
            let kind = ru16(buf, at + 4, be)?;
            let name_len = ru16(buf, at + 6, be)? as usize + 1;
            at += 8;
            if name_len > 256 || at + name_len > buf.len() {
                return Err(MetaError::limit());
            }
            let name = super::read::clean_bytes(&buf[at..at + name_len]);
            at += name_len;
            let inode_number = inode_base + delta;
            if inode_number < 0 {
                return Err(MetaError::format());
            }
            out.push(DirEntry {
                block: start_block,
                offset,
                kind,
                name,
            });
            if out.len() > MAX_DIR_ENTRIES {
                return Err(MetaError::limit());
            }
        }
    }
    Ok(out)
}

fn parse_inode(buf: &[u8], be: bool, block_size: u32) -> Result<Inode, MetaError> {
    if buf.len() < 16 {
        return Err(MetaError::truncated());
    }
    let kind = ru16(buf, 0, be)?;
    match kind {
        1 => {
            if buf.len() < 32 {
                return Err(MetaError::truncated());
            }
            Ok(Inode {
                kind,
                start_block: u64::from(ru32(buf, 16, be)?),
                offset: u32::from(ru16(buf, 26, be)?),
                file_size: u64::from(ru16(buf, 24, be)?),
                fragment: INVALID_FRAG,
                frag_offset: 0,
                blocks: Vec::new(),
            })
        }
        8 => {
            if buf.len() < 40 {
                return Err(MetaError::truncated());
            }
            Ok(Inode {
                kind,
                start_block: u64::from(ru32(buf, 24, be)?),
                offset: u32::from(ru16(buf, 34, be)?),
                file_size: u64::from(ru32(buf, 20, be)?),
                fragment: INVALID_FRAG,
                frag_offset: 0,
                blocks: Vec::new(),
            })
        }
        2 => reg_inode(buf, be, kind, false, block_size),
        9 => reg_inode(buf, be, kind, true, block_size),
        _ => Err(MetaError::format()),
    }
}

fn reg_inode(
    buf: &[u8],
    be: bool,
    kind: u16,
    extended: bool,
    block_size: u32,
) -> Result<Inode, MetaError> {
    let (start_block, file_size, fragment, frag_offset, list_at) = if extended {
        if buf.len() < 56 {
            return Err(MetaError::truncated());
        }
        (
            ru64(buf, 16, be)?,
            ru64(buf, 24, be)?,
            ru32(buf, 44, be)?,
            ru32(buf, 48, be)?,
            56usize,
        )
    } else {
        if buf.len() < 32 {
            return Err(MetaError::truncated());
        }
        (
            u64::from(ru32(buf, 16, be)?),
            u64::from(ru32(buf, 28, be)?),
            ru32(buf, 20, be)?,
            ru32(buf, 24, be)?,
            32usize,
        )
    };
    let blocks_n = block_count(file_size, fragment, block_size)?;
    let mut blocks = Vec::with_capacity(blocks_n);
    let mut at = list_at;
    for _ in 0..blocks_n {
        if at + 4 > buf.len() {
            return Err(MetaError::truncated());
        }
        blocks.push(ru32(buf, at, be)?);
        at += 4;
    }
    Ok(Inode {
        kind,
        start_block,
        offset: 0,
        file_size,
        fragment,
        frag_offset,
        blocks,
    })
}

fn block_count(file_size: u64, fragment: u32, block_size: u32) -> Result<usize, MetaError> {
    if block_size == 0 || file_size > TEXT_CAP as u64 {
        return Err(MetaError::limit());
    }
    let count = if fragment == INVALID_FRAG {
        if file_size == 0 {
            0
        } else {
            file_size.div_ceil(u64::from(block_size))
        }
    } else {
        file_size / u64::from(block_size)
    };
    if count > MAX_BLOCKS as u64 {
        return Err(MetaError::limit());
    }
    Ok(count as usize)
}

fn decompress(packed: &[u8], id: u16, cap: usize, clock: &Reader) -> Result<Vec<u8>, MetaError> {
    match id {
        GZIP => inflate(packed, cap, clock),
        ZSTD => zstd(packed, cap, clock),
        XZ => xz(packed, cap, clock),
        _ => Err(MetaError::unsupported()),
    }
}

fn inflate(packed: &[u8], cap: usize, clock: &Reader) -> Result<Vec<u8>, MetaError> {
    let mut decoder = flate2::read::ZlibDecoder::new(packed);
    read_capped(&mut decoder, cap, clock)
}

fn zstd(packed: &[u8], cap: usize, clock: &Reader) -> Result<Vec<u8>, MetaError> {
    use std::io::Cursor;
    let mut decoder = ruzstd::decoding::StreamingDecoder::new(Cursor::new(packed))
        .map_err(|_| MetaError::format())?;
    read_capped(&mut decoder, cap, clock)
}

fn xz(packed: &[u8], cap: usize, clock: &Reader) -> Result<Vec<u8>, MetaError> {
    use std::io::Cursor;
    let mut decoder = crate::xz_decode::XzDecoder::open(Cursor::new(packed))
        .map_err(|_| MetaError::unsupported())?;
    read_capped(&mut decoder, cap, clock)
}

fn read_capped(
    reader: &mut impl std::io::Read,
    cap: usize,
    clock: &Reader,
) -> Result<Vec<u8>, MetaError> {
    let mut out = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        clock.check()?;
        let n = reader.read(&mut buf).map_err(|_| MetaError::format())?;
        if n == 0 {
            return Ok(out);
        }
        if out.len().saturating_add(n) > cap {
            return Err(MetaError::limit());
        }
        out.extend_from_slice(&buf[..n]);
    }
}
