//! A read-only squashfs 4 reader for the inside of a type 2 AppImage.
//!
//! Only the root `.desktop`, `usr/share/metainfo/*.xml`, and the superblock
//! are visited. Metadata blocks stay at the format's 8 KiB uncompressed
//! size. gzip and zstd use the crates already linked; xz uses the process's
//! the pure-Rust xz decoder. lzma, lzo, and lz4 are reported as unsupported. The image is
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

#[derive(Debug)]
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
        follows: 0,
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
    number: u32,
    start_block: u64,
    offset: u32,
    file_size: u64,
    fragment: u32,
    frag_offset: u32,
    blocks: Vec<u32>,
    /// Target of a symlink inode. Empty for every other kind.
    target: String,
}

struct Walk<'a> {
    reader: &'a mut Reader,
    superblock: Super,
    seen: usize,
    follows: usize,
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
        let mut skipped: Option<MetaError> = None;
        for (entry, name) in entries.iter().zip(names.iter()) {
            if !interesting(path, name) || !matches!(entry.kind, 1 | 2 | 3 | 8 | 9 | 10) {
                continue;
            }
            self.seen += 1;
            if self.seen > MAX_INODES {
                return Err(MetaError::limit());
            }
            let mut child = match self.inode_at(entry.block, entry.offset) {
                Ok(inode) => inode,
                Err(err) => {
                    skipped = Some(err);
                    continue;
                }
            };
            if matches!(child.kind, 3 | 10) {
                let mut hops = Vec::new();
                match self.resolve_link(&child, path, &mut hops) {
                    Ok(resolved) => child = resolved,
                    Err(err) => {
                        skipped = Some(err);
                        continue;
                    }
                }
            }
            if matches!(child.kind, 2 | 9) {
                let bytes = match self.file_bytes(&child, TEXT_CAP) {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        skipped = Some(err);
                        continue;
                    }
                };
                if path.is_empty() && name.ends_with(".desktop") && found.desktop.is_none() {
                    found.desktop = Some(bytes);
                } else if path == ["usr", "share", "metainfo"]
                    && name.ends_with(".xml")
                    && found.metainfo.is_none()
                {
                    found.metainfo = Some(bytes);
                }
            } else if matches!(child.kind, 1 | 8) {
                let mut next = [""; 8];
                let next_len = path.len() + 1;
                if next_len > MAX_DEPTH {
                    continue;
                }
                next[..path.len()].copy_from_slice(path);
                next[path.len()] = name;
                if let Err(err) = self.directory(&child, depth + 1, found, &next[..next_len]) {
                    skipped = Some(err);
                    continue;
                }
            }
            if found.desktop.is_some() && found.metainfo.is_some() {
                return Ok(());
            }
        }
        if found.desktop.is_none() && found.metainfo.is_none() {
            if let Some(err) = skipped {
                return Err(err);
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

    fn resolve_link(
        &mut self,
        link: &Inode,
        dir: &[&str],
        hops: &mut Vec<u32>,
    ) -> Result<Inode, MetaError> {
        if self.follows >= 32 || hops.len() >= MAX_DEPTH || hops.contains(&link.number) {
            return Err(MetaError::limit());
        }
        self.follows += 1;
        hops.push(link.number);
        let parts = resolve_components(dir, &link.target)?;
        let mut inode = self.lookup(&parts, hops)?;
        if matches!(inode.kind, 3 | 10) {
            let mut parent = parts;
            parent.pop();
            let refs: Vec<&str> = parent.iter().map(String::as_str).collect();
            inode = self.resolve_link(&inode, &refs, hops)?;
        }
        Ok(inode)
    }

    fn lookup(&mut self, parts: &[String], hops: &mut Vec<u32>) -> Result<Inode, MetaError> {
        let mut inode = self.inode_from_ref(self.superblock.root)?;
        if parts.is_empty() {
            return Ok(inode);
        }
        if parts.len() > MAX_DEPTH {
            return Err(MetaError::limit());
        }
        for (index, name) in parts.iter().enumerate() {
            if !matches!(inode.kind, 1 | 8) {
                return Err(MetaError::format());
            }
            let listing = self.dir_bytes(&inode)?;
            let entries = dir_entries(&listing, self.superblock.be)?;
            let Some(entry) = entries.iter().find(|entry| &entry.name == name) else {
                return Err(MetaError::format());
            };
            self.seen += 1;
            if self.seen > MAX_INODES {
                return Err(MetaError::limit());
            }
            let mut child = self.inode_at(entry.block, entry.offset)?;
            if matches!(child.kind, 3 | 10) {
                let so_far: Vec<&str> = parts[..index].iter().map(String::as_str).collect();
                child = self.resolve_link(&child, &so_far, hops)?;
            }
            inode = child;
        }
        Ok(inode)
    }

    fn inode_at(&mut self, block: u64, offset: u32) -> Result<Inode, MetaError> {
        let be = self.superblock.be;
        let block_size = self.superblock.block_size;
        let table = self.superblock.inode_table;
        let head = self.meta_bytes(table, block, offset, 16)?;
        let kind = ru16(&head, 0, be)?;
        if matches!(kind, 3 | 10) {
            let head24 = self.meta_bytes(table, block, offset, 24)?;
            let size = ru32(&head24, 20, be)? as usize;
            if size > 4096 {
                return Err(MetaError::limit());
            }
            let bytes = self.meta_bytes(table, block, offset, 24 + size)?;
            return parse_inode(&bytes, be, block_size);
        }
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
                number: ru32(buf, 12, be)?,
                start_block: u64::from(ru32(buf, 16, be)?),
                offset: u32::from(ru16(buf, 26, be)?),
                file_size: u64::from(ru16(buf, 24, be)?),
                fragment: INVALID_FRAG,
                frag_offset: 0,
                blocks: Vec::new(),
                target: String::new(),
            })
        }
        8 => {
            if buf.len() < 40 {
                return Err(MetaError::truncated());
            }
            Ok(Inode {
                kind,
                number: ru32(buf, 12, be)?,
                start_block: u64::from(ru32(buf, 24, be)?),
                offset: u32::from(ru16(buf, 34, be)?),
                file_size: u64::from(ru32(buf, 20, be)?),
                fragment: INVALID_FRAG,
                frag_offset: 0,
                blocks: Vec::new(),
                target: String::new(),
            })
        }
        3 | 10 => {
            if buf.len() < 24 {
                return Err(MetaError::truncated());
            }
            let size = ru32(buf, 20, be)? as usize;
            let end = 24usize.checked_add(size).ok_or_else(MetaError::limit)?;
            if end > buf.len() {
                return Err(MetaError::truncated());
            }
            Ok(Inode {
                kind,
                number: ru32(buf, 12, be)?,
                start_block: 0,
                offset: 0,
                file_size: 0,
                fragment: INVALID_FRAG,
                frag_offset: 0,
                blocks: Vec::new(),
                target: super::read::clean_bytes(&buf[24..end]),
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
        number: ru32(buf, 12, be)?,
        start_block,
        offset: 0,
        file_size,
        fragment,
        frag_offset,
        blocks,
        target: String::new(),
    })
}

fn resolve_components(dir: &[&str], target: &str) -> Result<Vec<String>, MetaError> {
    if target.is_empty() || target.as_bytes().contains(&0) {
        return Err(MetaError::limit());
    }
    let mut parts: Vec<String> = if target.starts_with('/') {
        Vec::new()
    } else {
        dir.iter().map(|part| (*part).to_string()).collect()
    };
    for comp in target.split(['/', '\\']) {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp == ".." {
            if parts.pop().is_none() {
                return Err(MetaError::limit());
            }
            continue;
        }
        if comp.len() > 256 {
            return Err(MetaError::limit());
        }
        parts.push(comp.to_string());
        if parts.len() > MAX_DEPTH {
            return Err(MetaError::limit());
        }
    }
    Ok(parts)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn meta(payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let hdr = (payload.len() as u16) | 0x8000;
        out.extend_from_slice(&hdr.to_le_bytes());
        out.extend_from_slice(payload);
        out
    }

    fn dir_inode(number: u32, offset: u16, listing_len: usize) -> Vec<u8> {
        let mut buf = vec![0u8; 32];
        buf[0..2].copy_from_slice(&1u16.to_le_bytes());
        buf[12..16].copy_from_slice(&number.to_le_bytes());
        buf[20..24].copy_from_slice(&2u32.to_le_bytes());
        let size = (listing_len + 3) as u16;
        buf[24..26].copy_from_slice(&size.to_le_bytes());
        buf[26..28].copy_from_slice(&offset.to_le_bytes());
        buf
    }

    fn file_inode(number: u32, size: u32) -> Vec<u8> {
        let mut buf = vec![0u8; 36];
        buf[0..2].copy_from_slice(&2u16.to_le_bytes());
        buf[12..16].copy_from_slice(&number.to_le_bytes());
        buf[20..24].copy_from_slice(&0xffff_ffffu32.to_le_bytes());
        buf[28..32].copy_from_slice(&size.to_le_bytes());
        let block = (1u32 << 24) | size;
        buf[32..36].copy_from_slice(&block.to_le_bytes());
        buf
    }

    fn link_inode(number: u32, target: &str) -> Vec<u8> {
        let mut buf = vec![0u8; 24 + target.len()];
        buf[0..2].copy_from_slice(&3u16.to_le_bytes());
        buf[12..16].copy_from_slice(&number.to_le_bytes());
        buf[16..20].copy_from_slice(&1u32.to_le_bytes());
        buf[20..24].copy_from_slice(&(target.len() as u32).to_le_bytes());
        buf[24..].copy_from_slice(target.as_bytes());
        buf
    }

    struct Ent {
        offset: u16,
        number: u32,
        kind: u16,
        name: &'static str,
    }

    fn listing(entries: &[Ent]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&(entries.len() as u32 - 1).to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());
        let base = entries.iter().map(|e| e.number).min().unwrap();
        buf.extend_from_slice(&base.to_le_bytes());
        for entry in entries {
            buf.extend_from_slice(&entry.offset.to_le_bytes());
            let delta = entry.number as i32 - base as i32;
            buf.extend_from_slice(&(delta as i16).to_le_bytes());
            buf.extend_from_slice(&entry.kind.to_le_bytes());
            let name = entry.name.as_bytes();
            buf.extend_from_slice(&((name.len() - 1) as u16).to_le_bytes());
            buf.extend_from_slice(name);
        }
        buf
    }

    fn assemble(inodes: &[Vec<u8>], dirs: &[Vec<u8>], files: &[(usize, Vec<u8>)]) -> Vec<u8> {
        let mut inodes = inodes.to_vec();
        let inode_len: usize = inodes.iter().map(Vec::len).sum();
        let dir_len: usize = dirs.iter().map(Vec::len).sum();
        let mut data_at = (96 + 2 + inode_len + 2 + dir_len) as u32;
        let mut data = Vec::new();
        for (index, bytes) in files {
            inodes[*index][16..20].copy_from_slice(&data_at.to_le_bytes());
            data_at += bytes.len() as u32;
            data.extend_from_slice(bytes);
        }
        let inode_meta = meta(&inodes.concat());
        let dir_meta = meta(&dirs.concat());
        let mut image = vec![0u8; 96];
        image[0..4].copy_from_slice(b"hsqs");
        image[4..8].copy_from_slice(&8u32.to_le_bytes());
        image[12..16].copy_from_slice(&4096u32.to_le_bytes());
        image[20..22].copy_from_slice(&1u16.to_le_bytes());
        image[28..30].copy_from_slice(&4u16.to_le_bytes());
        image[64..72].copy_from_slice(&96u64.to_le_bytes());
        let dir_at = 96u64 + inode_meta.len() as u64;
        image[72..80].copy_from_slice(&dir_at.to_le_bytes());
        image[80..88].copy_from_slice(&u64::MAX.to_le_bytes());
        image.extend_from_slice(&inode_meta);
        image.extend_from_slice(&dir_meta);
        image.extend_from_slice(&data);
        image
    }

    fn read(bytes: &[u8]) -> Result<Found, MetaError> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("image.squash");
        std::fs::write(&path, bytes).unwrap();
        let mut reader =
            Reader::open(&path, false, Instant::now() + Duration::from_secs(3)).unwrap();
        read_appimage(&mut reader, 0)
    }

    #[test]
    fn a_symlink_desktop_and_metainfo_are_read_inside_the_image() {
        let desktop = b"[Desktop Entry]\nName=Linked App\nVersion=1.2.3\n";
        let xml = b"<component><releases><release version=\"9.9.9\"/></releases></component>";
        let root = dir_inode(1, 0, 0);
        let app = link_inode(2, "body.desktop");
        let body = file_inode(3, desktop.len() as u32);
        let usr = dir_inode(4, 0, 0);
        let share = dir_inode(5, 0, 0);
        let meta = dir_inode(6, 0, 0);
        let xml_link = link_inode(7, "/body.xml");
        let xml_file = file_inode(8, xml.len() as u32);
        let mut inodes = vec![root, app, body, usr, share, meta, xml_link, xml_file];
        let mut at = 0u16;
        let mut offs = Vec::new();
        for inode in &inodes {
            offs.push(at);
            at += inode.len() as u16;
        }
        let root_list = listing(&[
            Ent {
                offset: offs[1],
                number: 2,
                kind: 3,
                name: "app.desktop",
            },
            Ent {
                offset: offs[2],
                number: 3,
                kind: 2,
                name: "body.desktop",
            },
            Ent {
                offset: offs[3],
                number: 4,
                kind: 1,
                name: "usr",
            },
            Ent {
                offset: offs[7],
                number: 8,
                kind: 2,
                name: "body.xml",
            },
        ]);
        let usr_list = listing(&[Ent {
            offset: offs[4],
            number: 5,
            kind: 1,
            name: "share",
        }]);
        let share_list = listing(&[Ent {
            offset: offs[5],
            number: 6,
            kind: 1,
            name: "metainfo",
        }]);
        let meta_list = listing(&[Ent {
            offset: offs[6],
            number: 7,
            kind: 3,
            name: "app.xml",
        }]);
        let dirs = [root_list, usr_list, share_list, meta_list];
        let mut dir_at = 0u16;
        let mut dir_offs = Vec::new();
        for dir in &dirs {
            dir_offs.push(dir_at);
            dir_at += dir.len() as u16;
        }
        // Dir inodes are 0, 3, 4, 5 in `inodes`.
        for (slot, off, list) in [
            (0, dir_offs[0], &dirs[0]),
            (3, dir_offs[1], &dirs[1]),
            (4, dir_offs[2], &dirs[2]),
            (5, dir_offs[3], &dirs[3]),
        ] {
            let size = (list.len() + 3) as u16;
            inodes[slot][24..26].copy_from_slice(&size.to_le_bytes());
            inodes[slot][26..28].copy_from_slice(&off.to_le_bytes());
        }
        let image = assemble(&inodes, &dirs, &[(2, desktop.to_vec()), (7, xml.to_vec())]);
        let found = read(&image).unwrap();
        let parsed = super::super::desktop::parse_bytes(found.desktop.as_deref().unwrap()).unwrap();
        assert_eq!(parsed.name.plain.as_deref(), Some("Linked App"));
        let stream = super::super::desktop::appstream(found.metainfo.as_deref().unwrap()).unwrap();
        assert_eq!(stream.version.as_deref(), Some("9.9.9"));
    }

    #[test]
    fn a_symlink_cycle_and_an_escape_are_limit_errors() {
        let root = dir_inode(1, 0, 0);
        let a = link_inode(2, "b.desktop");
        let b = link_inode(3, "a.desktop");
        let inodes = vec![root, a, b];
        let list = listing(&[
            Ent {
                offset: 32,
                number: 2,
                kind: 3,
                name: "a.desktop",
            },
            Ent {
                offset: 32 + inodes[1].len() as u16,
                number: 3,
                kind: 3,
                name: "b.desktop",
            },
        ]);
        let mut inodes = inodes;
        let size = (list.len() + 3) as u16;
        inodes[0][24..26].copy_from_slice(&size.to_le_bytes());
        let image = assemble(&inodes, &[list], &[]);
        let err = read(&image).unwrap_err();
        assert_eq!(err.fail, super::super::read::Fail::Limit);

        let root = dir_inode(1, 0, 0);
        let link = link_inode(2, "../outside");
        let inodes = vec![root, link];
        let list = listing(&[Ent {
            offset: 32,
            number: 2,
            kind: 3,
            name: "app.desktop",
        }]);
        let mut inodes = inodes;
        let size = (list.len() + 3) as u16;
        inodes[0][24..26].copy_from_slice(&size.to_le_bytes());
        let image = assemble(&inodes, &[list], &[]);
        let err = read(&image).unwrap_err();
        assert_eq!(err.fail, super::super::read::Fail::Limit);
    }

    #[test]
    fn a_broken_child_is_skipped_and_the_next_desktop_is_still_read() {
        let desktop = b"[Desktop Entry]\nName=Kept App\n";
        let root = dir_inode(1, 0, 0);
        let body = file_inode(2, desktop.len() as u32);
        let mut inodes = vec![root, body];
        let list = listing(&[
            Ent {
                offset: 60_000,
                number: 9,
                kind: 2,
                name: "gone.desktop",
            },
            Ent {
                offset: inodes[0].len() as u16,
                number: 2,
                kind: 2,
                name: "app.desktop",
            },
        ]);
        let size = (list.len() + 3) as u16;
        inodes[0][24..26].copy_from_slice(&size.to_le_bytes());
        let image = assemble(&inodes, &[list], &[(1, desktop.to_vec())]);
        let found = read(&image).unwrap();
        let parsed = super::super::desktop::parse_bytes(found.desktop.as_deref().unwrap()).unwrap();
        assert_eq!(parsed.name.plain.as_deref(), Some("Kept App"));
    }
}
