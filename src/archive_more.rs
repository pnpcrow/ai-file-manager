//! 7z, bzip2, zstd, cabinet, and ISO listings.
//!
//! xz and rar stay unsupported: xz2 is LGPL and rar is not an approved crate.
//! Every decoder stops at [`MAX_MEMBERS`] and [`MAX_UNCOMPRESSED`].

use crate::archive_list::{safe_store_name, ListError, Listed, MAX_MEMBERS, MAX_UNCOMPRESSED};
#[cfg(test)]
use std::io::Write;
use std::io::{Cursor, Read};

pub(crate) fn list_7z(bytes: &[u8]) -> Result<Vec<Listed>, ListError> {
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

/// A zstd frame whose window or declared size is over the preview cap is
/// refused before the decoder allocates that window.
fn reject_huge_zstd_window(bytes: &[u8]) -> Result<(), ListError> {
    if bytes.len() < 6 || &bytes[0..4] != [0x28, 0xb5, 0x2f, 0xfd] {
        return Ok(());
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
    let fcs_flag = descriptor >> 6;
    let fcs_len = match (fcs_flag, single) {
        (0, true) => 1,
        (0, false) => 0,
        (1, _) => 2,
        (2, _) => 4,
        _ => 8,
    };
    if fcs_len == 0 {
        return Ok(());
    }
    let end = offset
        .checked_add(fcs_len)
        .ok_or_else(|| ListError::Broken("zstd header is short".into()))?;
    if end > bytes.len() {
        return Err(ListError::Broken("zstd header is short".into()));
    }
    let mut size = 0u64;
    for (index, byte) in bytes[offset..end].iter().enumerate() {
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
    Ok(())
}

#[cfg(test)]
pub(crate) fn sample_bzip2(plain: &[u8]) -> Vec<u8> {
    let mut encoder = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
    encoder.write_all(plain).expect("bz2");
    encoder.finish().expect("bz2")
}

#[cfg(test)]
pub(crate) fn sample_7z(name: &str, plain: &[u8]) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    let mut writer = sevenz_rust::SevenZWriter::new(&mut cursor).expect("7z");
    let mut entry = sevenz_rust::SevenZArchiveEntry::new();
    entry.name = name.to_string();
    entry.has_stream = true;
    writer
        .push_archive_entry(entry, Some(Cursor::new(plain)))
        .expect("7z entry");
    writer.finish().expect("7z finish");
    cursor.into_inner()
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

        let mut cursor = Cursor::new(Vec::new());
        let mut writer = sevenz_rust::SevenZWriter::new(&mut cursor).unwrap();
        for index in 0..MAX_MEMBERS + 1 {
            let mut entry = sevenz_rust::SevenZArchiveEntry::new();
            entry.name = format!("f{index}.txt");
            entry.has_stream = true;
            writer
                .push_archive_entry(entry, Some(Cursor::new(b"a".as_slice())))
                .unwrap();
        }
        writer.finish().unwrap();
        let listed = list_named("many.7z", &cursor.into_inner()).unwrap();
        assert_eq!(listed.len(), MAX_MEMBERS);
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
        assert!(
            err.to_string().contains("limit") || matches!(err, ListError::Broken(_)),
            "{err}"
        );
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
