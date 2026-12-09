//! `Info.plist` as XML or as `bplist00`.
//!
//! A document type or entity declaration is rejected. Binary objects are
//! walked with a stack so a dictionary that points at itself cannot loop,
//! and the object count is capped.

use super::read::{self, MetaError, TEXT_CAP};
use std::collections::{BTreeMap, HashSet};

const MAX_OBJECTS: usize = 100_000;
const MAX_DEPTH: usize = 32;

pub fn parse(bytes: &[u8]) -> Result<BTreeMap<String, String>, MetaError> {
    if bytes.len() > TEXT_CAP {
        return Err(MetaError::limit());
    }
    if bytes.starts_with(b"bplist00") {
        binary(bytes)
    } else {
        xml(bytes)
    }
}

fn xml(bytes: &[u8]) -> Result<BTreeMap<String, String>, MetaError> {
    let lower = bytes.to_ascii_lowercase();
    if lower.windows(9).any(|window| window == b"<!doctype")
        || lower.windows(8).any(|window| window == b"<!entity")
    {
        return Err(MetaError::format());
    }
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_reader(bytes);
    let mut buf = Vec::new();
    let mut map = BTreeMap::new();
    let mut depth = 0usize;
    let mut capture: Option<Capture> = None;
    let mut text = String::new();
    let mut pending: Option<String> = None;
    loop {
        if depth > MAX_DEPTH {
            return Err(MetaError::limit());
        }
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(event)) => {
                let tag = local_owned(event.name().as_ref());
                if tag == b"dict" || tag == b"array" {
                    depth += 1;
                } else if tag == b"key" && depth == 1 {
                    capture = Some(Capture::Key);
                    text.clear();
                } else if (tag == b"string" || tag == b"integer") && depth == 1 && pending.is_some()
                {
                    capture = Some(Capture::Value);
                    text.clear();
                }
            }
            Ok(Event::Empty(event)) => {
                let tag = local_owned(event.name().as_ref());
                if depth == 1 {
                    if let Some(key) = pending.take() {
                        let value = if tag == b"true" {
                            "true"
                        } else if tag == b"false" {
                            "false"
                        } else {
                            ""
                        };
                        if !value.is_empty() {
                            map.insert(key, value.to_string());
                        }
                    }
                }
            }
            Ok(Event::Text(chunk)) if capture.is_some() => {
                text.push_str(&chunk.decode().unwrap_or_default());
            }
            Ok(Event::End(event)) => {
                let tag = local_owned(event.name().as_ref());
                if tag == b"dict" || tag == b"array" {
                    depth = depth.saturating_sub(1);
                } else if tag == b"key" && capture == Some(Capture::Key) {
                    let key = read::clean(&text);
                    pending = if key.is_empty() { None } else { Some(key) };
                    capture = None;
                } else if (tag == b"string" || tag == b"integer") && capture == Some(Capture::Value)
                {
                    if let Some(key) = pending.take() {
                        let value = read::clean(&text);
                        if !value.is_empty() {
                            map.insert(key, value);
                        }
                    }
                    capture = None;
                }
            }
            Ok(Event::Eof) => break,
            Ok(Event::DocType(_)) => return Err(MetaError::format()),
            Ok(_) => {}
            Err(_) => return Err(MetaError::format()),
        }
        buf.clear();
    }
    Ok(map)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Capture {
    Key,
    Value,
}

fn local_owned(name: &[u8]) -> Vec<u8> {
    name.rsplit(|byte| *byte == b':')
        .next()
        .unwrap_or(name)
        .to_vec()
}

fn binary(bytes: &[u8]) -> Result<BTreeMap<String, String>, MetaError> {
    if bytes.len() < 40 {
        return Err(MetaError::truncated());
    }
    let trailer = &bytes[bytes.len() - 32..];
    let offset_size = trailer[6] as usize;
    let ref_size = trailer[7] as usize;
    if !matches!(offset_size, 1 | 2 | 4 | 8) || !matches!(ref_size, 1 | 2 | 4 | 8) {
        return Err(MetaError::format());
    }
    let count = be_int(&trailer[8..16])?;
    let top = be_int(&trailer[16..24])?;
    let table = be_int(&trailer[24..32])?;
    if count == 0 || count > MAX_OBJECTS || top >= count {
        return Err(MetaError::limit());
    }
    let table_bytes = count
        .checked_mul(offset_size)
        .ok_or_else(MetaError::limit)?;
    let table_end = table
        .checked_add(table_bytes)
        .ok_or_else(MetaError::limit)?;
    if table_end > bytes.len() - 32 {
        return Err(MetaError::truncated());
    }
    let mut ctx = Bin {
        bytes,
        offset_size,
        ref_size,
        count,
        table,
        stack: HashSet::new(),
    };
    let mut map = BTreeMap::new();
    ctx.dict_into(top, &mut map, 0)?;
    Ok(map)
}

struct Bin<'a> {
    bytes: &'a [u8],
    offset_size: usize,
    ref_size: usize,
    count: usize,
    table: usize,
    stack: HashSet<usize>,
}

impl Bin<'_> {
    fn dict_into(
        &mut self,
        index: usize,
        map: &mut BTreeMap<String, String>,
        depth: usize,
    ) -> Result<(), MetaError> {
        if depth > MAX_DEPTH {
            return Err(MetaError::limit());
        }
        if !self.stack.insert(index) {
            return Err(MetaError::limit());
        }
        let (marker, mut at) = self.object(index)?;
        let kind = marker >> 4;
        let size = self.count_of(marker, &mut at)?;
        if kind != 0xD {
            self.stack.remove(&index);
            return Err(MetaError::format());
        }
        if size > 4096 {
            return Err(MetaError::limit());
        }
        let mut keys = Vec::with_capacity(size);
        for _ in 0..size {
            keys.push(self.ref_at(&mut at)?);
        }
        let mut values = Vec::with_capacity(size);
        for _ in 0..size {
            values.push(self.ref_at(&mut at)?);
        }
        for (key_i, value_i) in keys.into_iter().zip(values) {
            let Some(key) = self.as_string(key_i)? else {
                continue;
            };
            if let Some(value) = self.as_string(value_i)? {
                if !value.is_empty() {
                    map.insert(key, value);
                }
            }
        }
        self.stack.remove(&index);
        Ok(())
    }

    fn as_string(&mut self, index: usize) -> Result<Option<String>, MetaError> {
        if !self.stack.insert(index) {
            return Err(MetaError::limit());
        }
        let (marker, mut at) = self.object(index)?;
        let kind = marker >> 4;
        let size = self.count_of(marker, &mut at)?;
        let text = match kind {
            0x1 => Some(self.int_text(size, at)?),
            0x5 => {
                let raw = self.take(at, size)?;
                Some(read::clean_bytes(raw))
            }
            0x6 => {
                let raw = self.take(at, size.checked_mul(2).ok_or_else(MetaError::limit)?)?;
                let units: Vec<u16> = raw
                    .chunks(2)
                    .filter(|chunk| chunk.len() == 2)
                    .map(|chunk| u16::from_be_bytes([chunk[0], chunk[1]]))
                    .collect();
                Some(read::clean(&String::from_utf16_lossy(&units)))
            }
            _ => None,
        };
        self.stack.remove(&index);
        Ok(text.filter(|value| !value.is_empty()))
    }

    fn int_text(&self, size: usize, at: usize) -> Result<String, MetaError> {
        let raw = self.take(at, size)?;
        let mut value: u64 = 0;
        for byte in raw {
            value = value
                .checked_shl(8)
                .ok_or_else(MetaError::limit)?
                .checked_add(u64::from(*byte))
                .ok_or_else(MetaError::limit)?;
        }
        Ok(value.to_string())
    }

    fn object(&self, index: usize) -> Result<(u8, usize), MetaError> {
        if index >= self.count {
            return Err(MetaError::limit());
        }
        let slot = self
            .table
            .checked_add(
                index
                    .checked_mul(self.offset_size)
                    .ok_or_else(MetaError::limit)?,
            )
            .ok_or_else(MetaError::limit)?;
        let off = self.sized_int(slot, self.offset_size)?;
        if off >= self.bytes.len() {
            return Err(MetaError::truncated());
        }
        Ok((self.bytes[off], off + 1))
    }

    fn count_of(&self, marker: u8, at: &mut usize) -> Result<usize, MetaError> {
        let low = marker & 0x0f;
        let n = if low == 0x0f {
            if *at >= self.bytes.len() {
                return Err(MetaError::truncated());
            }
            let marker = self.bytes[*at];
            *at += 1;
            if marker >> 4 != 0x1 {
                return Err(MetaError::format());
            }
            let size = 1usize << (marker & 0x0f);
            let value = self.sized_int(*at, size)?;
            *at += size;
            value
        } else if marker >> 4 == 0x1 {
            1usize << low
        } else {
            low as usize
        };
        if n > TEXT_CAP {
            return Err(MetaError::limit());
        }
        Ok(n)
    }

    fn ref_at(&self, at: &mut usize) -> Result<usize, MetaError> {
        let value = self.sized_int(*at, self.ref_size)?;
        *at += self.ref_size;
        Ok(value)
    }

    fn sized_int(&self, at: usize, size: usize) -> Result<usize, MetaError> {
        let raw = self.take(at, size)?;
        let mut value: usize = 0;
        for byte in raw {
            value = value
                .checked_shl(8)
                .ok_or_else(MetaError::limit)?
                .checked_add(*byte as usize)
                .ok_or_else(MetaError::limit)?;
        }
        Ok(value)
    }

    fn take(&self, at: usize, n: usize) -> Result<&[u8], MetaError> {
        let end = at.checked_add(n).ok_or_else(MetaError::limit)?;
        self.bytes.get(at..end).ok_or_else(MetaError::truncated)
    }
}

fn be_int(bytes: &[u8]) -> Result<usize, MetaError> {
    if bytes.len() != 8 {
        return Err(MetaError::format());
    }
    let value = u64::from_be_bytes(bytes.try_into().map_err(|_| MetaError::format())?);
    usize::try_from(value).map_err(|_| MetaError::limit())
}
