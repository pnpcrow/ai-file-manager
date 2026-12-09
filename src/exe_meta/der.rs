//! A small definite-length DER reader.
//!
//! Indefinite BER lengths are rejected. A length that runs past the buffer
//! is rejected. Nesting stops at [`MAX_DEPTH`] so a chain of empty sequences
//! cannot recurse without bound.

use super::read::{slice_at, MetaError};

pub const MAX_DEPTH: usize = 32;

pub struct Tlv<'a> {
    pub tag: u8,
    pub body: &'a [u8],
}

pub fn tlv(data: &[u8], depth: usize) -> Result<(Tlv<'_>, &[u8]), MetaError> {
    if depth > MAX_DEPTH {
        return Err(MetaError::limit());
    }
    if data.is_empty() {
        return Err(MetaError::truncated());
    }
    let tag = data[0];
    // High-tag-number form is not needed for the certificates we read.
    if tag & 0x1f == 0x1f {
        return Err(MetaError::format());
    }
    let (len, rest) = der_len(&data[1..])?;
    if rest.len() < len {
        return Err(MetaError::truncated());
    }
    let (body, after) = rest.split_at(len);
    Ok((Tlv { tag, body }, after))
}

fn der_len(data: &[u8]) -> Result<(usize, &[u8]), MetaError> {
    if data.is_empty() {
        return Err(MetaError::truncated());
    }
    let first = data[0];
    if first == 0x80 {
        // Indefinite BER. Not accepted.
        return Err(MetaError::format());
    }
    if first < 0x80 {
        return Ok((first as usize, &data[1..]));
    }
    let nbytes = (first & 0x7f) as usize;
    if nbytes == 0 || nbytes > 4 {
        return Err(MetaError::limit());
    }
    // DER requires the shortest length form.
    if data.len() < 1 + nbytes {
        return Err(MetaError::truncated());
    }
    let mut value: usize = 0;
    for byte in &data[1..1 + nbytes] {
        value = value
            .checked_shl(8)
            .ok_or_else(MetaError::limit)?
            .checked_add(*byte as usize)
            .ok_or_else(MetaError::limit)?;
    }
    if value < 0x80 || (nbytes > 1 && data[1] == 0) {
        return Err(MetaError::format());
    }
    Ok((value, &data[1 + nbytes..]))
}

pub fn expect(data: &[u8], tag: u8, depth: usize) -> Result<(&[u8], &[u8]), MetaError> {
    let (item, rest) = tlv(data, depth)?;
    if item.tag != tag {
        return Err(MetaError::format());
    }
    Ok((item.body, rest))
}

pub fn sequence(data: &[u8], depth: usize) -> Result<(&[u8], &[u8]), MetaError> {
    expect(data, 0x30, depth)
}

/// Elements of a constructed value, in order, stopping at [`max`] items.
pub fn items(mut body: &[u8], depth: usize, max: usize) -> Result<Vec<Tlv<'_>>, MetaError> {
    let mut out = Vec::new();
    while !body.is_empty() {
        if out.len() >= max {
            return Err(MetaError::limit());
        }
        let (item, rest) = tlv(body, depth)?;
        out.push(item);
        body = rest;
    }
    Ok(out)
}

pub fn oid_is(body: &[u8], oid: &[u8]) -> bool {
    body == oid
}

pub const OID_SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x02];
pub const OID_CN: &[u8] = &[0x55, 0x04, 0x03];
pub const OID_O: &[u8] = &[0x55, 0x04, 0x0a];

/// `CN=…, O=…` from an X.509 Name, in the order the certificate stores them.
pub fn directory_name(body: &[u8], depth: usize) -> Result<String, MetaError> {
    let rdns = items(body, depth + 1, 32)?;
    let mut parts = Vec::new();
    for rdn in rdns {
        if rdn.tag != 0x31 {
            continue;
        }
        let atvs = items(rdn.body, depth + 2, 8)?;
        for atv in atvs {
            if atv.tag != 0x30 {
                continue;
            }
            let pair = items(atv.body, depth + 3, 4)?;
            if pair.len() < 2 || pair[0].tag != 0x06 {
                continue;
            }
            let label = if oid_is(pair[0].body, OID_CN) {
                "CN"
            } else if oid_is(pair[0].body, OID_O) {
                "O"
            } else {
                continue;
            };
            let text = string_value(pair[1].tag, pair[1].body)?;
            if !text.is_empty() {
                parts.push(format!("{label}={text}"));
            }
        }
    }
    Ok(parts.join(", "))
}

fn string_value(tag: u8, body: &[u8]) -> Result<String, MetaError> {
    let text = match tag {
        0x0c | 0x13 | 0x16 | 0x14 => String::from_utf8_lossy(body).into_owned(),
        0x1e => utf16be(body),
        _ => return Err(MetaError::format()),
    };
    Ok(super::read::clean(&text))
}

fn utf16be(body: &[u8]) -> String {
    let units: Vec<u16> = body
        .chunks(2)
        .filter(|chunk| chunk.len() == 2)
        .map(|chunk| u16::from_be_bytes([chunk[0], chunk[1]]))
        .collect();
    super::read::clean(&String::from_utf16_lossy(&units))
}

pub fn time_text(tag: u8, body: &[u8]) -> Result<String, MetaError> {
    let raw = std::str::from_utf8(body).map_err(|_| MetaError::format())?;
    let digits: String = raw.chars().filter(|ch| ch.is_ascii_digit()).collect();
    let (year, rest) = if tag == 0x17 {
        if digits.len() < 6 {
            return Err(MetaError::format());
        }
        let yy: u32 = digits[..2].parse().map_err(|_| MetaError::format())?;
        let year = if yy >= 50 { 1900 + yy } else { 2000 + yy };
        (year, &digits[2..])
    } else if tag == 0x18 {
        if digits.len() < 8 {
            return Err(MetaError::format());
        }
        let year: u32 = digits[..4].parse().map_err(|_| MetaError::format())?;
        (year, &digits[4..])
    } else {
        return Err(MetaError::format());
    };
    if rest.len() < 4 {
        return Err(MetaError::format());
    }
    let month = &rest[..2];
    let day = &rest[2..4];
    Ok(format!("{year:04}-{month}-{day}"))
}

/// Signer and issuer names, plus the certificate's notBefore~notAfter.
pub struct CertNames {
    pub signer: String,
    pub issuer: String,
    pub validity: String,
}

/// Read the first signer certificate out of a PKCS#7 SignedData blob.
pub fn signed_data_signer(pkcs7: &[u8]) -> Result<CertNames, MetaError> {
    let (content, _) = sequence(pkcs7, 0)?;
    let fields = items(content, 1, 8)?;
    if fields.len() < 2 || fields[0].tag != 0x06 || !oid_is(fields[0].body, OID_SIGNED_DATA) {
        return Err(MetaError::format());
    }
    // [0] EXPLICIT SignedData.
    if fields[1].tag != 0xa0 {
        return Err(MetaError::format());
    }
    let (signed, _) = sequence(fields[1].body, 2)?;
    let signed_fields = items(signed, 3, 8)?;
    let mut certs: Vec<&[u8]> = Vec::new();
    let mut signer_infos: &[u8] = &[];
    for field in &signed_fields {
        match field.tag {
            0xa0 => certs.extend(certificate_bodies(field.body)?),
            0x31 if signer_infos.is_empty() && certs.is_empty() => {}
            0x31 => signer_infos = field.body,
            _ => {}
        }
    }
    // The SET after the certificates is signerInfos. If the tag walk above
    // grabbed the digest-algorithm SET, prefer the last SET.
    for field in signed_fields.iter().rev() {
        if field.tag == 0x31 {
            signer_infos = field.body;
            break;
        }
    }
    if certs.is_empty() {
        return Err(MetaError::format());
    }
    let wanted = first_signer_id(signer_infos)?;
    let cert = if let Some((issuer, serial)) = wanted {
        certs
            .iter()
            .copied()
            .find(|body| cert_id_matches(body, issuer, serial).unwrap_or(false))
            .unwrap_or(certs[0])
    } else {
        certs[0]
    };
    cert_names(cert)
}

fn certificate_bodies(set_body: &[u8]) -> Result<Vec<&[u8]>, MetaError> {
    let mut out = Vec::new();
    for item in items(set_body, 4, 32)? {
        if item.tag == 0x30 {
            out.push(item.body);
        }
    }
    Ok(out)
}

type SignerId<'a> = (&'a [u8], &'a [u8]);

fn first_signer_id(set_body: &[u8]) -> Result<Option<SignerId<'_>>, MetaError> {
    if set_body.is_empty() {
        return Ok(None);
    }
    let infos = items(set_body, 4, 8)?;
    let Some(info) = infos.first() else {
        return Ok(None);
    };
    if info.tag != 0x30 {
        return Ok(None);
    }
    let fields = items(info.body, 5, 12)?;
    // version, issuerAndSerialNumber, ...
    let Some(sid) = fields.get(1).filter(|item| item.tag == 0x30) else {
        return Ok(None);
    };
    let pair = items(sid.body, 6, 4)?;
    if pair.len() < 2 || pair[0].tag != 0x30 || pair[1].tag != 0x02 {
        return Ok(None);
    }
    Ok(Some((pair[0].body, pair[1].body)))
}

fn cert_id_matches(cert_body: &[u8], issuer: &[u8], serial: &[u8]) -> Result<bool, MetaError> {
    let tbs = tbs_fields(cert_body)?;
    let mut index = 0;
    if tbs.first().is_some_and(|item| item.tag == 0xa0) {
        index = 1;
    }
    if tbs.len() < index + 4 {
        return Ok(false);
    }
    let cert_serial = tbs[index].body;
    let cert_issuer = tbs[index + 2].body;
    Ok(cert_serial == serial && cert_issuer == issuer)
}

fn tbs_fields(cert_body: &[u8]) -> Result<Vec<Tlv<'_>>, MetaError> {
    let fields = items(cert_body, 4, 8)?;
    let Some(tbs) = fields.first().filter(|item| item.tag == 0x30) else {
        return Err(MetaError::format());
    };
    items(tbs.body, 5, 16)
}

fn cert_names(cert_body: &[u8]) -> Result<CertNames, MetaError> {
    let tbs = tbs_fields(cert_body)?;
    let mut index = 0;
    if tbs.first().is_some_and(|item| item.tag == 0xa0) {
        index = 1;
    }
    if tbs.len() < index + 5 {
        return Err(MetaError::format());
    }
    let issuer = directory_name(tbs[index + 2].body, 6)?;
    let subject = directory_name(tbs[index + 4].body, 6)?;
    let validity = items(tbs[index + 3].body, 6, 4)?;
    if validity.len() < 2 {
        return Err(MetaError::format());
    }
    let from = time_text(validity[0].tag, validity[0].body)?;
    let to = time_text(validity[1].tag, validity[1].body)?;
    let _ = slice_at(cert_body, 0, 0);
    Ok(CertNames {
        signer: subject,
        issuer,
        validity: format!("{from} ~ {to}"),
    })
}
