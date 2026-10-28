//! Helpers shared by the installer test binaries: a fake server with a small
//! manifest, archives and file checks.
#![allow(dead_code)]

use ai_file_manager::llm::fake_http::{serve, Reply, SeenRequest};
use ai_file_manager::llm::fetch::{Control, Fetcher};
use ai_file_manager::llm::installer::{self, InstallOutcome};
use ai_file_manager::llm::manifest::{
    ArchiveKind, Artifact, ArtifactKind, Feature, FeatureSpec, HfPin, Manifest, RuntimeSpec,
};
use ai_file_manager::llm::store::Layout;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::path::Path;
use tempfile::tempdir;

pub const REV: &str = "0123456789abcdef0123456789abcdef01234567";

pub fn sha(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

pub fn body(n: usize, seed: u8) -> Vec<u8> {
    (0..n)
        .map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

pub fn art(base: &str, path: &str, data: &[u8], hf: bool) -> Artifact {
    Artifact {
        name: path.trim_start_matches('/').to_string(),
        url: format!("{}{}", base, path),
        size: data.len() as u64,
        sha256: sha(data),
        hf: hf.then(|| HfPin {
            revision: REV.to_string(),
            linked_etag: sha(data),
        }),
        kind: ArtifactKind::Model,
    }
}

pub fn fetcher() -> Fetcher {
    Fetcher::allowing_plain_http_for_tests()
}

pub fn count(seen: &std::sync::Arc<std::sync::Mutex<Vec<SeenRequest>>>) -> usize {
    seen.lock().unwrap().len()
}

pub fn hf_redirect(data: &[u8]) -> Reply {
    Reply::redirect(302, "/cdn/file")
        .header("x-repo-commit", REV)
        .header("x-linked-size", &data.len().to_string())
        .header("x-linked-etag", &format!("\"{}\"", sha(data)))
}

pub fn spec_for(archive: &Path, kind: ArchiveKind, exe: &str, unpacked: u64) -> RuntimeSpec {
    let data = fs::read(archive).unwrap();
    RuntimeSpec {
        tag: "b1".to_string(),
        platform: "test-x64".to_string(),
        archive: Artifact {
            name: "rt".to_string(),
            url: "https://example.invalid/rt".to_string(),
            size: data.len() as u64,
            sha256: sha(&data),
            hf: None,
            kind: ArtifactKind::RuntimeArchive,
        },
        archive_kind: kind,
        exe_rel_path: exe.to_string(),
        unpacked_size: unpacked,
    }
}

pub enum Entry<'a> {
    File(&'a str, &'a [u8], u32),
    Link(&'a str, &'a str),
    Hard(&'a str, &'a str),
}

pub fn tar_gz(path: &Path, entries: &[Entry]) {
    let gz =
        flate2::write::GzEncoder::new(fs::File::create(path).unwrap(), flate2::Compression::fast());
    let mut b = tar::Builder::new(gz);
    for e in entries {
        let mut h = tar::Header::new_gnu();
        match e {
            Entry::File(name, data, mode) => {
                h.set_size(data.len() as u64);
                h.set_mode(*mode);
                h.set_entry_type(tar::EntryType::Regular);
                // set_path refuses `..`, so write the raw name for the zip-slip cases.
                let raw = &mut h.as_old_mut().name;
                raw[..name.len()].copy_from_slice(name.as_bytes());
                h.set_cksum();
                b.append(&h, *data).unwrap();
            }
            Entry::Link(name, target) | Entry::Hard(name, target) => {
                h.set_size(0);
                h.set_mode(0o777);
                h.set_entry_type(if matches!(e, Entry::Link(..)) {
                    tar::EntryType::Symlink
                } else {
                    tar::EntryType::Link
                });
                let raw = &mut h.as_old_mut().name;
                raw[..name.len()].copy_from_slice(name.as_bytes());
                let raw = &mut h.as_old_mut().linkname;
                raw[..target.len()].copy_from_slice(target.as_bytes());
                h.set_cksum();
                b.append(&h, &[][..]).unwrap();
            }
        }
    }
    b.into_inner().unwrap().finish().unwrap();
}

pub fn zip_file(path: &Path, entries: &[(&str, &[u8])]) {
    let mut z = zip::ZipWriter::new(fs::File::create(path).unwrap());
    for (name, data) in entries {
        z.start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        z.write_all(data).unwrap();
    }
    z.finish().unwrap();
}

pub fn ok_check(_: &Path, _: &RuntimeSpec) -> Result<String, String> {
    Ok("version: test".to_string())
}

pub fn names_in(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(dir)
        .map(|r| {
            r.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

pub struct World {
    pub _tmp: tempfile::TempDir,
    pub layout: Layout,
    pub manifest: Manifest,
    pub seen: std::sync::Arc<std::sync::Mutex<Vec<SeenRequest>>>,
}

/// A manifest with two features that share a license file and the runtime, served by
/// a fake server.
pub fn world(model_seed: u8) -> World {
    let tmp = tempdir().unwrap();
    let rt_tar = tmp.path().join("rt.tar.gz");
    tar_gz(
        &rt_tar,
        &[Entry::File("llama-b1/llama-server", b"server", 0o755)],
    );
    let rt_bytes = fs::read(&rt_tar).unwrap();
    let a = body(3000, model_seed);
    let b = body(2000, model_seed.wrapping_add(100));
    let lic = b"license text".to_vec();
    let files: Vec<(String, Vec<u8>)> = vec![
        ("/a.gguf".into(), a.clone()),
        ("/b.gguf".into(), b.clone()),
        ("/LICENSE".into(), lic.clone()),
        ("/rt.tar.gz".into(), rt_bytes.clone()),
    ];
    let served = files.clone();
    let srv = serve(
        move |req, _| match served.iter().find(|(p, _)| *p == req.path) {
            Some((_, d)) => Reply::new(200, d.clone()),
            None => Reply::new(404, vec![]),
        },
    );
    let mut license = art(&srv.base, "/LICENSE", &lic, false);
    license.kind = ArtifactKind::License;
    let manifest = Manifest {
        runtime: Some(RuntimeSpec {
            archive: Artifact {
                kind: ArtifactKind::RuntimeArchive,
                ..art(&srv.base, "/rt.tar.gz", &rt_bytes, false)
            },
            ..spec_for(&rt_tar, ArchiveKind::TarGz, "llama-b1/llama-server", 100)
        }),
        features: vec![
            FeatureSpec {
                feature: Feature::Classify,
                files: vec![art(&srv.base, "/a.gguf", &a, false), license.clone()],
            },
            FeatureSpec {
                feature: Feature::Script,
                files: vec![art(&srv.base, "/b.gguf", &b, false), license],
            },
        ],
    };
    World {
        layout: Layout::new(tmp.path().join("data")),
        _tmp: tmp,
        manifest,
        seen: srv.seen,
    }
}

pub fn install(w: &World, f: Feature) -> InstallOutcome {
    installer::run_install(
        &w.layout,
        &w.manifest,
        f,
        &fetcher(),
        &ok_check,
        &Control::default(),
    )
}

pub fn blob_count(l: &Layout) -> usize {
    names_in(&l.blobs_dir()).len()
}
