//! The Korean dictionary (lindera ko-dic, from mecab-ko-dic, Apache-2.0), downloaded
//! from the settings into the model store and unpacked next to the models. Without it
//! Korean is indexed as character pairs only.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use crate::llm::fetch::{Control, Fetcher};
use crate::llm::manifest::{Artifact, ArtifactKind};
use crate::llm::store::Layout;

pub const VERSION: &str = "6.2.0";
pub const ZIP_NAME: &str = "lindera-ko-dic-6.2.0.zip";
pub const ZIP_SIZE: u64 = 19_876_022;
pub const ZIP_SHA256: &str = "3458c54ce21618693221ad9af2a49f547b40f0e50a7e19ca20cfa781673f3ed0";
/// Sum of the file sizes in the archive.
pub const UNPACKED_SIZE: u64 = 85_610_469;
/// The folder every file of the archive is in.
const PREFIX: &str = "lindera-ko-dic/";
/// The files lindera reads; all must be there.
pub const FILES: [&str; 10] = [
    "NOTICE.txt",
    "metadata.json",
    "dict.trie",
    "dict.wordsidx",
    "char_def.bin",
    "matrix.mtx",
    "dict.vals",
    "unk.bin",
    "dict.valsidx",
    "dict.words",
];
const DONE_MARK: &str = ".complete";

pub fn artifact() -> Artifact {
    Artifact {
        name: ZIP_NAME.into(),
        url: format!("https://github.com/lindera/lindera/releases/download/v{VERSION}/{ZIP_NAME}"),
        size: ZIP_SIZE,
        sha256: ZIP_SHA256.into(),
        hf: None,
        kind: ArtifactKind::Model,
    }
}

pub fn dir(layout: &Layout) -> PathBuf {
    layout
        .root
        .join("dict")
        .join(format!("lindera-ko-dic-{VERSION}"))
}

/// The unpacked dictionary, when it is complete.
pub fn installed(layout: &Layout) -> Option<PathBuf> {
    let d = dir(layout);
    let complete = d.join(DONE_MARK).is_file() && FILES.iter().all(|f| d.join(f).is_file());
    complete.then_some(d)
}

/// Downloads (resuming a partial download), checks the SHA-256, unpacks, and deletes
/// the archive. Runs on a worker thread. Holds the install lock, so the model
/// store's clean-up (which deletes files no model uses) waits until it is done;
/// refused with `lock::BUSY` while a model is being installed.
pub fn install(layout: &Layout, fetcher: &Fetcher, ctl: &Control) -> Result<PathBuf, String> {
    if let Some(d) = installed(layout) {
        return Ok(d);
    }
    let _lock = crate::llm::lock::InstallLock::try_acquire(layout)?;
    let zip = fetcher
        .fetch(layout, &artifact(), "ko-dic", ctl)
        .map_err(|e| e.message())?;
    let d = unpack(&zip, &dir(layout))?;
    let _ = fs::remove_file(&zip);
    Ok(d)
}

pub fn remove(layout: &Layout) -> Result<(), String> {
    match fs::remove_dir_all(dir(layout)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

/// Unpacks the archive into `dest` through a temporary folder next to it, so `dest`
/// is either complete or absent. Only the known files directly in the archive's
/// folder are taken, and no more than [`UNPACKED_SIZE`] bytes in all.
pub fn unpack(zip_path: &Path, dest: &Path) -> Result<PathBuf, String> {
    let parent = dest.parent().ok_or("no folder")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let tmp = tempfile::Builder::new()
        .prefix(".ko-dic-")
        .tempdir_in(parent)
        .map_err(|e| e.to_string())?;
    let file = fs::File::open(zip_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    let mut total: u64 = 0;
    let mut seen = std::collections::BTreeSet::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let name = entry.name().to_string();
        if entry.is_dir() {
            continue;
        }
        let Some(base) = name.strip_prefix(PREFIX).filter(|b| FILES.contains(b)) else {
            return Err(format!("unexpected file {name} in the dictionary"));
        };
        if !seen.insert(base.to_string()) {
            return Err(format!("{name} is in the dictionary twice"));
        }
        let mut out = fs::File::create(tmp.path().join(base)).map_err(|e| e.to_string())?;
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = entry.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > UNPACKED_SIZE {
                return Err("the dictionary is larger than expected".into());
            }
            out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        }
        out.sync_all().map_err(|e| e.to_string())?;
    }
    if let Some(missing) = FILES.iter().find(|f| !seen.contains(**f)) {
        return Err(format!("{missing} is missing from the dictionary"));
    }
    fs::write(tmp.path().join(DONE_MARK), VERSION).map_err(|e| e.to_string())?;
    let _ = fs::remove_dir_all(dest);
    let kept = tmp.keep();
    fs::rename(&kept, dest).map_err(|e| {
        let _ = fs::remove_dir_all(&kept);
        e.to_string()
    })?;
    Ok(dest.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        w.add_directory(PREFIX, opts).unwrap();
        for (name, data) in files {
            w.start_file(*name, opts).unwrap();
            w.write_all(data).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    fn full() -> Vec<(String, Vec<u8>)> {
        FILES
            .iter()
            .map(|f| (format!("{PREFIX}{f}"), f.as_bytes().to_vec()))
            .collect()
    }

    fn write_zip(dir: &Path, files: &[(String, Vec<u8>)]) -> PathBuf {
        let list: Vec<(&str, &[u8])> = files
            .iter()
            .map(|(n, d)| (n.as_str(), d.as_slice()))
            .collect();
        let p = dir.join("d.zip");
        fs::write(&p, zip_of(&list)).unwrap();
        p
    }

    #[test]
    fn a_complete_archive_is_unpacked_and_marked() {
        let t = tempfile::tempdir().unwrap();
        let layout = Layout::new(t.path().join("models"));
        assert_eq!(installed(&layout), None);
        let z = write_zip(t.path(), &full());
        let d = unpack(&z, &dir(&layout)).unwrap();
        assert_eq!(installed(&layout), Some(d.clone()));
        assert_eq!(fs::read(d.join("dict.trie")).unwrap(), b"dict.trie");
        // Only the dictionary folder is left next to it.
        let names: Vec<_> = fs::read_dir(d.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 1, "{names:?}");
        // Unpacking again replaces it.
        unpack(&z, &dir(&layout)).unwrap();
        fs::remove_file(d.join("unk.bin")).unwrap();
        assert_eq!(
            installed(&layout),
            None,
            "a missing file means not installed"
        );
        remove(&layout).unwrap();
        remove(&layout).unwrap();
        assert!(!d.exists());
    }

    #[test]
    fn odd_archives_are_refused_and_leave_nothing() {
        let t = tempfile::tempdir().unwrap();
        let dest = t.path().join("dict").join("ko");
        let mut missing = full();
        missing.pop();
        let mut extra = full();
        extra.push((format!("{PREFIX}../escape"), b"x".to_vec()));
        let mut outside = full();
        outside.push(("other/dict.trie".into(), b"x".to_vec()));
        let mut big = full();
        big[2].1 = vec![0; UNPACKED_SIZE as usize + 1];
        for (what, files) in [
            ("missing", missing),
            ("extra", extra),
            ("outside", outside),
            ("big", big),
        ] {
            let z = write_zip(t.path(), &files);
            assert!(unpack(&z, &dest).is_err(), "{what}");
            assert!(!dest.exists(), "{what}");
            let left: Vec<_> = fs::read_dir(dest.parent().unwrap()).unwrap().collect();
            assert!(left.is_empty(), "{what}: {left:?}");
        }
        fs::write(t.path().join("bad.zip"), b"not a zip").unwrap();
        assert!(unpack(&t.path().join("bad.zip"), &dest).is_err());
    }

    #[test]
    fn the_pinned_archive_is_the_release_asset() {
        let a = artifact();
        assert!(a
            .url
            .starts_with("https://github.com/lindera/lindera/releases/download/v6.2.0/"));
        assert!(crate::llm::store::is_sha256_hex(&a.sha256));
        assert_eq!(a.size, ZIP_SIZE);
    }

    /// With `AIFM_KO_DIC_ZIP` set to the real archive: it unpacks and lindera loads it.
    #[test]
    fn the_real_archive_unpacks_into_a_loadable_dictionary() {
        let Some(zip) = std::env::var_os("AIFM_KO_DIC_ZIP") else {
            return;
        };
        let t = tempfile::tempdir().unwrap();
        let layout = Layout::new(t.path().join("models"));
        // A finished download is a verified file in the store; install unpacks it
        // and deletes it.
        let blob = layout.blob(ZIP_SHA256);
        fs::create_dir_all(blob.parent().unwrap()).unwrap();
        fs::copy(&zip, &blob).unwrap();
        let d = install(&layout, &Fetcher::new(), &Control::default()).unwrap();
        assert!(!blob.exists());
        assert_eq!(installed(&layout), Some(d.clone()));
        let m = super::super::tokenize::Morph::load(&d).unwrap();
        assert!(m.words("계약서를").iter().any(|w| w.text == "계약서"));
    }
}
