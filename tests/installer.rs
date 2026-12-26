//! The on-demand installer: pinned manifest, resumable verified downloads, runtime
//! unpacking, reference counted deletion, updates and roll back. Downloads go to a
//! local fake server; nothing here touches the network.

use ai_file_manager::llm::fake_http::{range_start, serve, Reply};
use ai_file_manager::llm::fetch::{self, Control, FetchError, Fetcher};
use ai_file_manager::llm::installer::{
    self, Blocked, FeatureStatus, InstallOutcome, FREE_SPACE_MARGIN,
};
use ai_file_manager::llm::legacy::find_legacy_model_dirs;
use ai_file_manager::llm::lock::{self, InstallLock};
use ai_file_manager::llm::manifest::{
    hf_url, ArchiveKind, Artifact, ArtifactKind, Feature, Manifest, Platform, RuntimeSpec,
    RUNTIME_TAG,
};
use ai_file_manager::llm::store::{FileSet, InstalledState, Layout};
use ai_file_manager::llm::unpack::{check_version_text, install_runtime};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::Ordering;
use tempfile::tempdir;

mod common;
use common::*;

// ---------------------------------------------------------------------------
// The pinned manifest
// ---------------------------------------------------------------------------

#[test]
fn every_pinned_file_is_https_commit_pinned_and_hashed() {
    for platform in Platform::ALL {
        let m = Manifest::pinned_for(Some(platform));
        let rt = m.runtime.as_ref().unwrap();
        assert_eq!(rt.tag, RUNTIME_TAG);
        assert!(rt.archive.url.starts_with(&format!(
            "https://github.com/ggml-org/llama.cpp/releases/download/{RUNTIME_TAG}/"
        )));
        assert!(rt.unpacked_size > rt.archive.size);
        let mut all: Vec<&Artifact> = vec![&rt.archive];
        for f in &m.features {
            all.extend(&f.files);
        }
        for a in all {
            assert!(a.url.starts_with("https://"), "{}", a.url);
            assert!(!a.url.contains("/resolve/main/"), "{}", a.url);
            assert!(
                a.url.ends_with(a.name.split(' ').next().unwrap()),
                "{}",
                a.url
            );
            assert!(a.size > 0);
            assert_eq!(a.sha256.len(), 64);
            assert!(a
                .sha256
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
            if let Some(pin) = &a.hf {
                assert_eq!(pin.revision.len(), 40, "{}", a.name);
                assert!(a.url.contains(&format!("/resolve/{}/", pin.revision)));
                match a.kind {
                    // LFS files: the linked ETag is the SHA-256 itself.
                    ArtifactKind::Model => assert_eq!(pin.linked_etag, a.sha256),
                    // Small git files: the git blob id (40 hex), not the SHA-256.
                    ArtifactKind::License => assert_eq!(pin.linked_etag.len(), 40),
                    ArtifactKind::RuntimeArchive => panic!("runtime has no HF pin"),
                }
            }
        }
    }
    assert!(Manifest::pinned_for(None).runtime.is_none());
    assert_eq!(
        hf_url("o/r", REV, "f.gguf"),
        format!("https://huggingface.co/o/r/resolve/{REV}/f.gguf")
    );
}

#[test]
fn each_feature_needs_its_model_and_a_license() {
    let m = Manifest::pinned_for(Some(Platform::LinuxX64));
    let names = |f: Feature| -> Vec<String> {
        m.feature(f)
            .unwrap()
            .files
            .iter()
            .map(|a| a.name.clone())
            .collect()
    };
    let models = |f: Feature| {
        m.feature(f)
            .unwrap()
            .files
            .iter()
            .filter(|a| a.kind == ArtifactKind::Model)
            .count()
    };
    for f in Feature::ALL {
        assert_eq!(Feature::from_id(f.id()), Some(f));
        let spec = m.feature(f).unwrap();
        assert_eq!(
            spec.files
                .iter()
                .filter(|a| a.kind == ArtifactKind::License)
                .count(),
            // The Qwen repository has no LICENSE file (Apache-2.0 on its model card).
            usize::from(f.is_lfm_licensed()),
            "{f:?}"
        );
    }
    assert_eq!(models(Feature::EmbedGemma2), 1);
    assert_eq!(models(Feature::EmbedQwen3), 1);
    assert_eq!(models(Feature::EmbedLfm), 1);
    assert_eq!(models(Feature::QueryQwen3), 1);
    assert_eq!(models(Feature::QueryGemma4), 1);
    assert_eq!(models(Feature::Classify), 1);
    assert_eq!(models(Feature::ClassifyImages), 2);
    assert_eq!(models(Feature::Vision), 2);
    assert_eq!(models(Feature::Script), 1);
    assert!(names(Feature::ClassifyImages)
        .iter()
        .any(|n| n.contains("mmproj")));
    assert!(names(Feature::Vision).iter().any(|n| n.contains("mmproj")));
    // Image classification only adds the projector to plain classification.
    let c = InstalledState::wanted(&m, Feature::Classify).unwrap();
    let ci = InstalledState::wanted(&m, Feature::ClassifyImages).unwrap();
    assert!(c.blobs.iter().all(|b| ci.blobs.contains(b)));
    assert_eq!(c.runtime, ci.runtime);
    assert_eq!(c.runtime.as_deref(), Some("llama-b11945-ubuntu-vulkan-x64"));
}

// ---------------------------------------------------------------------------
// Downloads
// ---------------------------------------------------------------------------

#[test]
fn a_redirected_download_is_verified_and_moved_into_blobs() {
    let data = body(50_000, 1);
    let d = data.clone();
    let srv = serve(move |req, _| match req.path.as_str() {
        "/model.gguf" => hf_redirect(&d),
        "/cdn/file" => Reply::new(200, d.clone()).header("ETag", "\"e1\""),
        _ => Reply::new(404, vec![]),
    });
    let tmp = tempdir().unwrap();
    let layout = Layout::new(tmp.path().to_path_buf());
    let a = art(&srv.base, "/model.gguf", &data, true);
    let ctl = Control::default();
    let path = fetcher().fetch(&layout, &a, "classify", &ctl).unwrap();
    assert_eq!(path, layout.blob(&a.sha256));
    assert_eq!(fs::read(&path).unwrap(), data);
    assert!(!layout.part(&a.sha256).exists());
    assert!(!layout.part_meta(&a.sha256).exists());
    assert_eq!(count(&srv.seen), 2);
    assert_eq!(ctl.downloaded.load(Ordering::Relaxed), data.len() as u64);

    // A verified file is not downloaded again.
    fetcher().fetch(&layout, &a, "classify", &ctl).unwrap();
    assert_eq!(count(&srv.seen), 2);
}

#[test]
fn a_dropped_connection_resumes_with_range_and_if_range() {
    let data = body(80_000, 2);
    let d = data.clone();
    let srv = serve(move |req, n| {
        if n == 0 {
            let mut r = Reply::new(200, d.clone()).header("ETag", "\"v1\"");
            r.cut_after = Some(30_000);
            return r;
        }
        let start = range_start(req).expect("resume must send Range") as usize;
        assert_eq!(req.header("if-range"), Some("\"v1\""));
        Reply::new(206, d[start..].to_vec())
            .header("ETag", "\"v1\"")
            .header(
                "Content-Range",
                &format!("bytes {}-{}/{}", start, d.len() - 1, d.len()),
            )
    });
    let tmp = tempdir().unwrap();
    let layout = Layout::new(tmp.path().to_path_buf());
    let a = art(&srv.base, "/m.gguf", &data, false);
    let path = fetcher()
        .fetch(&layout, &a, "script", &Control::default())
        .unwrap();
    assert_eq!(fs::read(path).unwrap(), data);
    let seen = srv.seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(range_start(&seen[1]), Some(30_000));
}

#[test]
fn pausing_then_resuming_sends_a_range_request() {
    let data = body(80_000, 11);
    let d = data.clone();
    let srv = serve(move |req, n| {
        if n == 0 {
            let mut r = Reply::new(200, d.clone()).header("ETag", "\"v1\"");
            r.pace_chunk = 4_096;
            r.pace_ms = 20;
            return r;
        }
        let start = range_start(req).expect("resume after pause must send Range") as usize;
        assert_eq!(req.header("if-range"), Some("\"v1\""));
        Reply::new(206, d[start..].to_vec())
            .header("ETag", "\"v1\"")
            .header(
                "Content-Range",
                &format!("bytes {}-{}/{}", start, d.len() - 1, d.len()),
            )
    });
    let tmp = tempdir().unwrap();
    let layout = Layout::new(tmp.path().to_path_buf());
    let a = art(&srv.base, "/m.gguf", &data, false);
    let ctl = std::sync::Arc::new(Control::default());
    let worker_ctl = std::sync::Arc::clone(&ctl);
    let worker_layout = layout.clone();
    let worker_art = a.clone();
    let worker = std::thread::spawn(move || {
        fetcher().fetch(&worker_layout, &worker_art, "script", &worker_ctl)
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let got = ctl.downloaded.load(Ordering::Relaxed);
        if got > 0 && got < data.len() as u64 {
            break;
        }
        if std::time::Instant::now() > deadline {
            panic!("download did not start: {got}");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    ctl.stop.store(fetch::PAUSE, Ordering::Relaxed);
    assert_eq!(worker.join().unwrap(), Err(FetchError::Stopped));
    let kept = fs::metadata(layout.part(&a.sha256)).unwrap().len();
    assert!(kept > 0 && kept < data.len() as u64, "kept {kept}");
    ctl.stop.store(fetch::RUN, Ordering::Relaxed);
    let path = fetcher().fetch(&layout, &a, "script", &ctl).unwrap();
    assert_eq!(fs::read(path).unwrap(), data);
    let seen = srv.seen.lock().unwrap();
    assert!(
        seen.iter().skip(1).any(|r| range_start(r) == Some(kept)),
        "resume must ask for the bytes already kept ({kept}): {seen:?}"
    );
}

#[test]
fn a_server_that_ignores_range_restarts_from_zero() {
    let data = body(40_000, 3);
    let d = data.clone();
    let srv = serve(move |_req, n| {
        let mut r = Reply::new(200, d.clone());
        if n == 0 {
            r.cut_after = Some(10_000);
        }
        r
    });
    let tmp = tempdir().unwrap();
    let layout = Layout::new(tmp.path().to_path_buf());
    let a = art(&srv.base, "/m.gguf", &data, false);
    let path = fetcher()
        .fetch(&layout, &a, "script", &Control::default())
        .unwrap();
    assert_eq!(
        fs::read(path).unwrap(),
        data,
        "the 200 body must replace the part"
    );
    assert_eq!(range_start(&srv.seen.lock().unwrap()[1]), Some(10_000));
}

#[test]
fn a_resume_at_the_wrong_offset_starts_over() {
    let data = body(40_000, 4);
    let d = data.clone();
    let srv = serve(move |_req, n| match n {
        0 => {
            let mut r = Reply::new(200, d.clone());
            r.cut_after = Some(10_000);
            r
        }
        1 => Reply::new(206, d[5..].to_vec()).header(
            "Content-Range",
            &format!("bytes 5-{}/{}", d.len() - 1, d.len()),
        ),
        _ => Reply::new(200, d.clone()),
    });
    let tmp = tempdir().unwrap();
    let layout = Layout::new(tmp.path().to_path_buf());
    let a = art(&srv.base, "/m.gguf", &data, false);
    let path = fetcher()
        .fetch(&layout, &a, "script", &Control::default())
        .unwrap();
    assert_eq!(fs::read(path).unwrap(), data);
    let seen = srv.seen.lock().unwrap();
    assert_eq!(seen.len(), 3);
    assert_eq!(
        range_start(&seen[2]),
        None,
        "the bad part must have been deleted"
    );
}

#[test]
fn a_wrong_hash_deletes_the_partial_file() {
    let data = body(20_000, 5);
    let mut evil = data.clone();
    evil[100] ^= 1;
    let srv = serve(move |_, _| Reply::new(200, evil.clone()));
    let tmp = tempdir().unwrap();
    let layout = Layout::new(tmp.path().to_path_buf());
    let a = art(&srv.base, "/m.gguf", &data, false);
    let err = fetcher()
        .fetch(&layout, &a, "script", &Control::default())
        .unwrap_err();
    assert!(
        matches!(&err, FetchError::Failed(m) if m.contains("SHA-256")),
        "{err:?}"
    );
    assert!(!layout.part(&a.sha256).exists());
    assert!(!layout.blob(&a.sha256).exists());
    assert_eq!(count(&srv.seen), 1, "a hash mismatch is not retried");
}

#[test]
fn a_changed_hugging_face_source_is_refused_before_the_body() {
    let data = body(10_000, 6);
    let d = data.clone();
    for (header, value) in [
        ("x-linked-etag", format!("\"{}\"", sha(b"other"))),
        ("x-repo-commit", "f".repeat(40)),
        ("x-linked-size", "1".to_string()),
    ] {
        let d = d.clone();
        let (h, v) = (header.to_string(), value.clone());
        let srv = serve(move |req, _| match req.path.as_str() {
            "/m.gguf" => {
                let mut r = hf_redirect(&d);
                r.headers.retain(|(k, _)| *k != h);
                r.header(&h, &v)
            }
            _ => Reply::new(200, d.clone()),
        });
        let tmp = tempdir().unwrap();
        let layout = Layout::new(tmp.path().to_path_buf());
        let a = art(&srv.base, "/m.gguf", &data, true);
        let err = fetcher()
            .fetch(&layout, &a, "script", &Control::default())
            .unwrap_err();
        assert!(
            matches!(&err, FetchError::Failed(m) if m.contains(header)),
            "{header}: {err:?}"
        );
        assert_eq!(
            count(&srv.seen),
            1,
            "{header}: the body must not be requested"
        );
    }
}

#[test]
fn more_bytes_than_pinned_are_refused() {
    let data = body(10_000, 7);
    let mut long = data.clone();
    long.extend_from_slice(&[0; 100]);
    // Without Content-Length the size is only known while reading.
    let srv = serve(move |_, _| {
        let mut r = Reply::new(200, long.clone());
        r.no_length = true;
        r
    });
    let tmp = tempdir().unwrap();
    let layout = Layout::new(tmp.path().to_path_buf());
    let a = art(&srv.base, "/m.gguf", &data, false);
    let err = fetcher()
        .fetch(&layout, &a, "script", &Control::default())
        .unwrap_err();
    assert!(
        matches!(&err, FetchError::Failed(m) if m.contains("more than")),
        "{err:?}"
    );
    assert!(!layout.part(&a.sha256).exists());

    // With a wrong Content-Length nothing is written.
    let d2 = data.clone();
    let srv2 = serve(move |_, _| Reply::new(200, [d2.clone(), vec![1]].concat()));
    let a2 = art(&srv2.base, "/m.gguf", &data, false);
    let err = fetcher()
        .fetch(&layout, &a2, "script", &Control::default())
        .unwrap_err();
    assert!(
        matches!(&err, FetchError::Failed(m) if m.contains("reports")),
        "{err:?}"
    );
}

#[test]
fn repeated_server_errors_pause_and_keep_the_partial_file() {
    let data = body(30_000, 8);
    let d = data.clone();
    let srv = serve(move |_, n| {
        if n == 0 {
            let mut r = Reply::new(200, d.clone());
            r.cut_after = Some(12_345);
            r
        } else {
            Reply::new(503, vec![])
        }
    });
    let tmp = tempdir().unwrap();
    let layout = Layout::new(tmp.path().to_path_buf());
    let a = art(&srv.base, "/m.gguf", &data, false);
    let f = fetcher();
    let err = f
        .fetch(&layout, &a, "script", &Control::default())
        .unwrap_err();
    assert!(matches!(err, FetchError::Paused(_)), "{err:?}");
    // The cut answer counts as the first of max_failures failures in a row.
    assert_eq!(count(&srv.seen), f.max_failures as usize);
    assert_eq!(fs::metadata(layout.part(&a.sha256)).unwrap().len(), 12_345);
    let meta = fetch::read_meta(&layout.part_meta(&a.sha256)).unwrap();
    assert_eq!(
        (meta.feature.as_str(), meta.size),
        ("script", data.len() as u64)
    );
}

#[test]
fn the_production_fetcher_refuses_plain_http() {
    let data = body(100, 9);
    let srv = serve(|_, _| Reply::new(200, vec![]));
    let tmp = tempdir().unwrap();
    let layout = Layout::new(tmp.path().to_path_buf());
    let a = art(&srv.base, "/m.gguf", &data, false);
    let err = Fetcher::new()
        .fetch(&layout, &a, "script", &Control::default())
        .unwrap_err();
    assert!(
        matches!(&err, FetchError::Failed(m) if m.contains("https")),
        "{err:?}"
    );
    assert_eq!(count(&srv.seen), 0);
}

#[test]
fn pause_and_cancel_stop_before_the_next_request() {
    let data = body(100, 10);
    let srv = serve(|_, _| Reply::new(200, vec![]));
    let tmp = tempdir().unwrap();
    let layout = Layout::new(tmp.path().to_path_buf());
    let a = art(&srv.base, "/m.gguf", &data, false);
    let ctl = Control::default();
    ctl.stop.store(fetch::PAUSE, Ordering::Relaxed);
    assert_eq!(
        fetcher().fetch(&layout, &a, "x", &ctl),
        Err(FetchError::Stopped)
    );
    assert_eq!(count(&srv.seen), 0);
}

// ---------------------------------------------------------------------------
// Runtime unpacking
// ---------------------------------------------------------------------------

#[test]
fn a_good_tar_gz_runtime_is_unpacked_with_its_library_links() {
    let tmp = tempdir().unwrap();
    let archive = tmp.path().join("rt.tar.gz");
    tar_gz(
        &archive,
        &[
            Entry::File("llama-b1/llama-server", b"#!/bin/sh\n", 0o4755),
            Entry::File("llama-b1/libggml.so.0", b"lib", 0o644),
            Entry::Link("llama-b1/libggml.so", "libggml.so.0"),
        ],
    );
    let spec = spec_for(&archive, ArchiveKind::TarGz, "llama-b1/llama-server", 100);
    let root = tmp.path().join("runtime");
    let dir = install_runtime(&archive, &spec, &root, &ok_check).unwrap();
    assert_eq!(dir, root.join("llama-b1-test-x64"));
    assert_eq!(
        fs::read(dir.join("llama-b1/llama-server")).unwrap(),
        b"#!/bin/sh\n"
    );
    assert_eq!(fs::read(dir.join("llama-b1/libggml.so")).unwrap(), b"lib");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(dir.join("llama-b1/llama-server"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o7777, 0o755, "setuid must be dropped");
    }
    assert_eq!(
        names_in(&root),
        vec!["llama-b1-test-x64"],
        "no staging folder left"
    );

    // Installing again replaces the folder.
    install_runtime(&archive, &spec, &root, &ok_check).unwrap();
    assert_eq!(names_in(&root), vec!["llama-b1-test-x64"]);
}

#[test]
fn unsafe_archives_are_refused_and_leave_nothing() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("runtime");
    let big = vec![0u8; 2 * 1024 * 1024];
    let cases: Vec<(&str, Vec<Entry>)> = vec![
        (
            "dotdot",
            vec![Entry::File("llama-b1/../../evil", b"x", 0o644)],
        ),
        ("absolute", vec![Entry::File("/tmp/evil-aifm", b"x", 0o644)]),
        ("link-out", vec![Entry::Link("llama-b1/x", "../../evil")]),
        ("link-abs", vec![Entry::Link("llama-b1/x", "/etc/passwd")]),
        ("link-sub", vec![Entry::Link("llama-b1/x", "sub/lib.so")]),
        (
            "hardlink",
            vec![Entry::Hard("llama-b1/x", "llama-b1/llama-server")],
        ),
        // More than the pinned unpacked size (0 here) plus the 1 MiB slack.
        ("too-big", vec![Entry::File("llama-b1/big", &big, 0o644)]),
    ];
    for (what, entries) in cases {
        let archive = tmp.path().join(format!("{what}.tar.gz"));
        let mut all = vec![Entry::File("llama-b1/llama-server", b"s", 0o755)];
        all.extend(entries);
        tar_gz(&archive, &all);
        let spec = spec_for(&archive, ArchiveKind::TarGz, "llama-b1/llama-server", 0);
        assert!(
            install_runtime(&archive, &spec, &root, &ok_check).is_err(),
            "{what} must be refused"
        );
        assert!(
            names_in(&root).is_empty(),
            "{}: left {:?}",
            what,
            names_in(&root)
        );
    }
    assert!(!tmp.path().join("evil").exists());
    assert!(!Path::new("/tmp/evil-aifm").exists());

    // zip: `..` names are refused by enclosed_name.
    let z = tmp.path().join("slip.zip");
    zip_file(&z, &[("llama-server.exe", b"s"), ("../evil.dll", b"x")]);
    let spec = spec_for(&z, ArchiveKind::Zip, "llama-server.exe", 100);
    assert!(install_runtime(&z, &spec, &root, &ok_check).is_err());
    assert!(names_in(&root).is_empty());
    assert!(!tmp.path().join("evil.dll").exists());
}

#[test]
fn a_runtime_that_fails_its_version_check_is_not_installed() {
    let tmp = tempdir().unwrap();
    let z = tmp.path().join("rt.zip");
    zip_file(&z, &[("llama-server.exe", b"s"), ("ggml.dll", b"d")]);
    let spec = spec_for(&z, ArchiveKind::Zip, "llama-server.exe", 100);
    let root = tmp.path().join("runtime");
    let bad = |_: &Path, _: &RuntimeSpec| -> Result<String, String> { Err("wrong build".into()) };
    assert_eq!(
        install_runtime(&z, &spec, &root, &bad),
        Err("wrong build".to_string())
    );
    assert!(names_in(&root).is_empty());
    // And a missing executable is caught before running anything.
    let spec = spec_for(&z, ArchiveKind::Zip, "other.exe", 100);
    assert!(install_runtime(&z, &spec, &root, &ok_check).is_err());
    assert!(names_in(&root).is_empty());
}

#[test]
fn the_version_line_must_name_the_pinned_build() {
    let out = "ggml_vulkan: no devices\nversion: 0.7.0-dev (build 11945, commit d05706b4f)\nbuilt with GNU";
    assert_eq!(
        check_version_text(out, "b11945").unwrap(),
        "version: 0.7.0-dev (build 11945, commit d05706b4f)"
    );
    assert!(check_version_text(out, "b1194").is_err());
    assert!(check_version_text("version: 1 (build 119450, commit x)", "b11945").is_err());
    assert!(check_version_text("no version here", "b11945").is_err());
}

// ---------------------------------------------------------------------------
// Install, remove, update, roll back
// ---------------------------------------------------------------------------

#[test]
fn installing_records_the_feature_only_after_everything_is_verified() {
    let w = world(1);
    let plan = installer::plan_install(
        &w.layout,
        &w.manifest,
        Ok(&InstalledState::default()),
        Feature::Classify,
    );
    assert_eq!(plan.files.len(), 2);
    assert!(plan.runtime.is_some());
    let rt = w.manifest.runtime.as_ref().unwrap();
    assert_eq!(plan.download_bytes, 3000 + 12 + rt.archive.size);
    assert_eq!(plan.disk_bytes, plan.download_bytes + 100);
    assert_eq!(plan.blocked, None);
    assert!(!w.layout.root.exists(), "planning writes nothing");

    assert_eq!(install(&w, Feature::Classify), InstallOutcome::Installed);
    let st = InstalledState::load(&w.layout).unwrap();
    assert_eq!(
        installer::feature_status(&w.layout, &w.manifest, &st, Feature::Classify),
        FeatureStatus::Installed
    );
    assert_eq!(
        blob_count(&w.layout),
        2,
        "the runtime archive is deleted after unpacking"
    );
    assert_eq!(
        names_in(&w.layout.runtime_root()),
        vec!["llama-b1-test-x64"]
    );
    assert!(names_in(&w.layout.downloads_dir()).is_empty());

    // The second feature shares the license and the runtime: only its model is fetched.
    let before = count(&w.seen);
    let plan = installer::plan_install(&w.layout, &w.manifest, Ok(&st), Feature::Script);
    assert!(plan.runtime.is_none());
    assert_eq!(plan.download_bytes, 2000);
    assert_eq!(install(&w, Feature::Script), InstallOutcome::Installed);
    assert_eq!(count(&w.seen) - before, 1);
}

#[test]
fn a_failed_install_records_nothing() {
    let mut w = world(2);
    // Break the hash of the second file of the feature.
    w.manifest.features[0].files[1].sha256 = sha(b"not the license");
    match install(&w, Feature::Classify) {
        InstallOutcome::Failed(m) => assert!(m.contains("SHA-256"), "{}", m),
        o => panic!("{o:?}"),
    }
    assert!(!w.layout.state_file().exists());
    let st = InstalledState::load(&w.layout).unwrap();
    assert_eq!(
        installer::feature_status(&w.layout, &w.manifest, &st, Feature::Classify),
        FeatureStatus::NotInstalled
    );
}

#[test]
fn removing_keeps_what_another_feature_uses() {
    let w = world(3);
    install(&w, Feature::Classify);
    install(&w, Feature::Script);
    assert_eq!(blob_count(&w.layout), 3);
    let st = InstalledState::load(&w.layout).unwrap();
    assert_eq!(
        installer::bytes_freed_by_removing(&w.layout, &w.manifest, &st, Feature::Classify),
        3000
    );

    // Turning off without deleting keeps every file.
    installer::remove_feature(&w.layout, Feature::Classify, false).unwrap();
    assert_eq!(blob_count(&w.layout), 3);
    install(&w, Feature::Classify);

    assert_eq!(
        installer::remove_feature(&w.layout, Feature::Classify, true).unwrap(),
        3000
    );
    assert_eq!(blob_count(&w.layout), 2, "the shared license stays");
    assert_eq!(
        names_in(&w.layout.runtime_root()),
        vec!["llama-b1-test-x64"]
    );

    installer::remove_feature(&w.layout, Feature::Script, true).unwrap();
    assert_eq!(blob_count(&w.layout), 0);
    assert!(
        names_in(&w.layout.runtime_root()).is_empty(),
        "the last user takes the runtime"
    );
}

#[test]
fn nothing_is_deleted_when_the_install_record_is_unreadable() {
    let w = world(4);
    install(&w, Feature::Classify);
    fs::write(w.layout.state_file(), b"{ broken").unwrap();
    assert!(installer::remove_feature(&w.layout, Feature::Classify, true).is_err());
    assert!(installer::roll_back(&w.layout, Feature::Classify).is_err());
    assert!(installer::on_app_start(&w.layout).is_err());
    assert_eq!(blob_count(&w.layout), 2);
    assert_eq!(fs::read(w.layout.state_file()).unwrap(), b"{ broken");
    let plan = installer::plan_install(&w.layout, &w.manifest, Err("broken"), Feature::Script);
    assert_eq!(plan.blocked, Some(Blocked::StateUnreadable));
}

#[test]
fn garbage_collection_only_touches_installer_names() {
    let w = world(5);
    install(&w, Feature::Classify);
    let mine = w.layout.blobs_dir().join("notes.txt");
    fs::write(&mine, b"user file").unwrap();
    let foreign_rt = w.layout.runtime_root().join("my-own-tools");
    fs::create_dir_all(&foreign_rt).unwrap();
    let st = InstalledState::default();
    let keep: std::collections::BTreeSet<String> = [sha(&body(3000, 5))].into_iter().collect();
    let lock = InstallLock::try_acquire(&w.layout).unwrap();
    installer::collect_garbage(&w.layout, &lock, &st, &keep).unwrap();
    assert!(mine.exists());
    assert!(foreign_rt.exists());
    assert_eq!(blob_count(&w.layout), 2, "the kept file and notes.txt");
    assert!(!w.layout.runtime_root().join("llama-b1-test-x64").exists());
}

#[test]
fn garbage_collection_needs_the_lock_of_its_own_folder() {
    let w = world(6);
    install(&w, Feature::Classify);
    let other = tempdir().unwrap();
    let other_layout = Layout::new(other.path().to_path_buf());
    let wrong = InstallLock::try_acquire(&other_layout).unwrap();
    assert_eq!(wrong.root(), other_layout.root.as_path());
    let st = InstalledState::default();
    let err = installer::collect_garbage(&w.layout, &wrong, &st, &Default::default());
    assert!(err.is_err(), "{err:?}");
    assert_eq!(blob_count(&w.layout), 2, "nothing deleted");
}

#[test]
fn an_update_keeps_the_previous_version_for_one_more_launch_and_can_roll_back() {
    let w1 = world(6);
    install(&w1, Feature::Classify);
    // The next app version pins another model file, served from the same paths.
    let mut w2 = world(7);
    let old_model = w1.manifest.features[0].files[0].sha256.clone();
    w2.layout = w1.layout.clone();
    let st = InstalledState::load(&w2.layout).unwrap();
    assert_eq!(
        installer::feature_status(&w2.layout, &w2.manifest, &st, Feature::Classify),
        FeatureStatus::UpdateAvailable
    );
    let plan = installer::plan_install(&w2.layout, &w2.manifest, Ok(&st), Feature::Classify);
    assert!(plan.is_update);
    assert_eq!(install(&w2, Feature::Classify), InstallOutcome::Installed);
    let st = InstalledState::load(&w2.layout).unwrap();
    let rec = st.record(Feature::Classify).unwrap();
    assert!(rec
        .previous
        .as_ref()
        .unwrap()
        .blobs
        .iter()
        .any(|b| b.sha256 == old_model));
    assert!(w2.layout.blob(&old_model).exists());

    // Roll back: the old files become current, the new model is deleted.
    assert!(installer::roll_back(&w2.layout, Feature::Classify).unwrap());
    let st = InstalledState::load(&w2.layout).unwrap();
    let rec = st.record(Feature::Classify).unwrap();
    assert!(rec.current.blobs.iter().any(|b| b.sha256 == old_model));
    assert!(rec.previous.is_none());
    let new_model = &w2.manifest.features[0].files[0].sha256;
    assert!(!w2.layout.blob(new_model).exists());

    // Update again, then start the app twice: the previous version is dropped on the
    // second start, not the first.
    install(&w2, Feature::Classify);
    installer::on_app_start(&w2.layout).unwrap();
    assert!(w2.layout.blob(&old_model).exists());
    installer::on_app_start(&w2.layout).unwrap();
    let st = InstalledState::load(&w2.layout).unwrap();
    assert!(st.record(Feature::Classify).unwrap().previous.is_none());
    assert!(!w2.layout.blob(&old_model).exists());
}

/// The old LFM2-350M-Extract question reader (`query-extract`) is no longer a
/// feature: its record is dropped at start and its file deleted; other files stay.
#[test]
fn a_retired_question_reader_is_removed_at_start() {
    let w = world(8);
    install(&w, Feature::Classify);
    let kept = w.manifest.features[0].files[0].sha256.clone();
    let old_sha = format!("{:064x}", 7);
    fs::write(w.layout.blob(&old_sha), b"old reader").unwrap();
    let mut st = InstalledState::load(&w.layout).unwrap();
    let mut rec = st.record(Feature::Classify).unwrap().clone();
    rec.current = FileSet {
        blobs: vec![ai_file_manager::llm::store::BlobRef {
            sha256: old_sha.clone(),
            size: 10,
            name: "LFM2-350M-Extract-Q8_0.gguf".into(),
        }],
        runtime: None,
    };
    rec.previous = None;
    st.features.insert("query-extract".into(), rec);
    st.save(&w.layout).unwrap();
    installer::on_app_start(&w.layout).unwrap();
    let st = InstalledState::load(&w.layout).unwrap();
    assert!(!st.features.contains_key("query-extract"));
    assert!(!w.layout.blob(&old_sha).exists());
    assert!(st.record(Feature::Classify).is_some());
    assert!(w.layout.blob(&kept).exists());
}

#[test]
fn startup_checks_sizes_and_reverify_hashes() {
    let w = world(8);
    install(&w, Feature::Classify);
    let model = w.manifest.features[0].files[0].clone();
    let st = InstalledState::load(&w.layout).unwrap();

    // Same size, different bytes: only the full check notices.
    let mut bytes = fs::read(w.layout.blob(&model.sha256)).unwrap();
    bytes[0] ^= 1;
    fs::write(w.layout.blob(&model.sha256), &bytes).unwrap();
    assert_eq!(
        installer::feature_status(&w.layout, &w.manifest, &st, Feature::Classify),
        FeatureStatus::Installed
    );
    assert_eq!(
        installer::reverify(&w.layout, &st, Feature::Classify),
        Ok(vec![model.name.clone()])
    );
    assert!(!w.layout.blob(&model.sha256).exists());
    assert_eq!(
        installer::feature_status(&w.layout, &w.manifest, &st, Feature::Classify),
        FeatureStatus::Damaged(model.name.clone())
    );

    // Reinstalling downloads only the deleted file.
    let before = count(&w.seen);
    assert_eq!(install(&w, Feature::Classify), InstallOutcome::Installed);
    assert_eq!(count(&w.seen) - before, 1);
}

#[test]
fn cancel_deletes_partial_files_and_pause_keeps_them() {
    let w = world(9);
    let model = w.manifest.features[0].files[0].clone();
    fs::create_dir_all(w.layout.downloads_dir()).unwrap();
    // Leave a half download as an earlier paused install would.
    let ctl = Control::default();
    let data = body(3000, 9);
    let srv = serve(move |_, _| {
        let mut r = Reply::new(200, data.clone());
        r.cut_after = Some(1000);
        r
    });
    let mut f = fetcher();
    f.max_failures = 1;
    let a = Artifact {
        url: format!("{}/a.gguf", srv.base),
        ..model.clone()
    };
    assert!(matches!(
        f.fetch(&w.layout, &a, Feature::Classify.id(), &ctl),
        Err(FetchError::Paused(_))
    ));
    assert_eq!(installer::partial_downloads(&w.layout).len(), 1);
    let plan = installer::plan_install(
        &w.layout,
        &w.manifest,
        Ok(&InstalledState::default()),
        Feature::Classify,
    );
    assert_eq!(
        plan.files[0].partial, 1000,
        "partial bytes are left out of the download"
    );

    let ctl = Control::default();
    ctl.stop.store(fetch::PAUSE, Ordering::Relaxed);
    let out = installer::run_install(
        &w.layout,
        &w.manifest,
        Feature::Classify,
        &fetcher(),
        &ok_check,
        &ctl,
    );
    assert!(matches!(out, InstallOutcome::Paused(_)));
    assert!(w.layout.part(&model.sha256).exists());

    ctl.stop.store(fetch::CANCEL, Ordering::Relaxed);
    let out = installer::run_install(
        &w.layout,
        &w.manifest,
        Feature::Classify,
        &fetcher(),
        &ok_check,
        &ctl,
    );
    assert_eq!(out, InstallOutcome::Cancelled);
    assert!(!w.layout.part(&model.sha256).exists());
    assert!(installer::partial_downloads(&w.layout).is_empty());
}

#[test]
fn cancel_during_a_download_in_progress_stops_the_install() {
    let w = world(41);
    let model = w.manifest.features[0].files[0].clone();
    let data = body(model.size as usize, 41);
    assert_eq!(data.len() as u64, model.size);
    let srv = serve(move |_, _| {
        let mut reply = Reply::new(200, data.clone());
        reply.pace_chunk = 256;
        reply.pace_ms = 15;
        reply
    });
    let mut manifest = w.manifest.clone();
    manifest.features[0].files[0].url = format!("{}/a.gguf", srv.base);
    let ctl = std::sync::Arc::new(Control::default());
    let layout = w.layout.clone();
    let worker_ctl = std::sync::Arc::clone(&ctl);
    let worker = std::thread::spawn(move || {
        installer::run_install(
            &layout,
            &manifest,
            Feature::Classify,
            &fetcher(),
            &ok_check,
            &worker_ctl,
        )
    });
    let part = w.layout.part(&model.sha256);
    let started = std::time::Instant::now();
    loop {
        let got = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        if got > 0 && got < model.size {
            break;
        }
        if started.elapsed() > std::time::Duration::from_secs(5) {
            panic!("download did not start");
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    ctl.stop.store(fetch::CANCEL, Ordering::Relaxed);
    let out = worker.join().expect("install thread");
    assert_eq!(out, InstallOutcome::Cancelled);
    assert!(
        !part.exists(),
        "cancel during the download deletes this install's partial"
    );
}

#[test]
fn clean_partial_downloads_only_removes_downloads() {
    let tmp = tempdir().unwrap();
    let layout = Layout::new(tmp.path().to_path_buf());
    fs::create_dir_all(layout.downloads_dir()).unwrap();
    let h = sha(b"x");
    fs::write(layout.part(&h), b"12345").unwrap();
    fs::write(layout.part_meta(&h), b"{}").unwrap();
    let other = layout.downloads_dir().join("keep.txt");
    fs::write(&other, b"not ours").unwrap();
    assert_eq!(installer::partial_downloads(&layout).len(), 1);
    assert_eq!(installer::clear_partial_downloads(&layout), Ok(7));
    assert!(other.exists());
    assert!(installer::partial_downloads(&layout).is_empty());
}

#[test]
fn not_enough_free_space_blocks_the_install() {
    let mut w = world(10);
    w.manifest.features[0].files[0].size = u64::MAX / 4;
    let plan = installer::plan_install(
        &w.layout,
        &w.manifest,
        Ok(&InstalledState::default()),
        Feature::Classify,
    );
    match plan.blocked {
        Some(Blocked::NotEnoughSpace { needed, free }) => {
            assert_eq!(needed, plan.disk_bytes + FREE_SPACE_MARGIN);
            assert!(free < needed);
        }
        other => panic!("{:?} (free {:?})", other, plan.free_bytes),
    }
    assert!(plan.free_bytes.is_some());
    // Without a pinned runtime nothing can be installed.
    w.manifest.runtime = None;
    let plan = installer::plan_install(
        &w.layout,
        &w.manifest,
        Ok(&InstalledState::default()),
        Feature::Classify,
    );
    assert_eq!(plan.blocked, Some(Blocked::UnsupportedPlatform));
}

#[test]
fn installed_state_is_written_atomically_and_checked_when_read() {
    let tmp = tempdir().unwrap();
    let layout = Layout::new(tmp.path().to_path_buf());
    let mut st = InstalledState::default();
    st.set_current(
        Feature::Script,
        FileSet {
            blobs: vec![],
            runtime: Some("llama-b1-x".into()),
        },
    );
    st.save(&layout).unwrap();
    assert_eq!(InstalledState::load(&layout).unwrap(), st);
    assert_eq!(
        names_in(layout.state_file().parent().unwrap()),
        vec!["installed.json"]
    );

    for bad in [
        r#"{"version": 99}"#,
        r#"{"version": 1, "runtimes": {}, "features": {"script": {"current": {"blobs": [{"sha256": "../../x", "size": 1, "name": "x"}]}}}}"#,
        r#"{"version": 1, "features": {"script": {"current": {"blobs": [], "runtime": "../.."}}}}"#,
    ] {
        fs::write(layout.state_file(), bad).unwrap();
        assert!(InstalledState::load(&layout).is_err(), "{}", bad);
    }
}

// ---------------------------------------------------------------------------
// Review follow-ups: more edges of fetch, unpack and cleanup
// ---------------------------------------------------------------------------

/// Writes a `.part` of `bytes` with a matching `.part.json`, as a paused download would.
fn leave_part(layout: &Layout, a: &Artifact, bytes: &[u8]) {
    fs::create_dir_all(layout.downloads_dir()).unwrap();
    fs::write(layout.part(&a.sha256), bytes).unwrap();
    let meta = fetch::PartMeta {
        feature: "classify".to_string(),
        name: a.name.clone(),
        size: a.size,
        sha256: a.sha256.clone(),
        revision: None,
        etag: None,
    };
    fs::write(
        layout.part_meta(&a.sha256),
        serde_json::to_vec(&meta).unwrap(),
    )
    .unwrap();
}

#[test]
fn a_refused_resume_range_deletes_the_partial_file_and_starts_over() {
    let data = body(5000, 21);
    let d = data.clone();
    let srv = serve(move |req, _| match range_start(req) {
        Some(_) => Reply::new(416, vec![]),
        None => Reply::new(200, d.clone()),
    });
    let tmp = tempdir().unwrap();
    let layout = Layout::new(tmp.path().to_path_buf());
    let a = art(&srv.base, "/m.gguf", &data, false);
    leave_part(&layout, &a, &data[..100]);
    fetcher()
        .fetch(&layout, &a, "classify", &Control::default())
        .unwrap();
    let seen = srv.seen.lock().unwrap();
    assert_eq!(seen.len(), 2, "one refused resume, then one full download");
    assert_eq!(range_start(&seen[0]), Some(100));
    assert_eq!(range_start(&seen[1]), None);
    assert_eq!(fs::read(layout.blob(&a.sha256)).unwrap(), data);
}

#[test]
fn a_partial_file_longer_than_the_pinned_size_is_deleted_first() {
    let data = body(5000, 22);
    let d = data.clone();
    let srv = serve(move |req, _| match range_start(req) {
        Some(_) => Reply::new(416, vec![]),
        None => Reply::new(200, d.clone()),
    });
    let tmp = tempdir().unwrap();
    let layout = Layout::new(tmp.path().to_path_buf());
    let a = art(&srv.base, "/m.gguf", &data, false);
    leave_part(&layout, &a, &[7u8; 5010]);
    fetcher()
        .fetch(&layout, &a, "classify", &Control::default())
        .unwrap();
    let seen = srv.seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "no resume is tried past the end");
    assert_eq!(range_start(&seen[0]), None);
    assert_eq!(fs::read(layout.blob(&a.sha256)).unwrap(), data);
}

#[cfg(unix)]
#[test]
fn a_partial_file_that_is_a_link_is_never_written_through() {
    let data = body(5000, 23);
    let d = data.clone();
    let srv = serve(move |req, _| match range_start(req) {
        Some(s) => Reply::new(206, d[s as usize..].to_vec()).header(
            "Content-Range",
            &format!("bytes {}-{}/{}", s, d.len() - 1, d.len()),
        ),
        None => Reply::new(200, d.clone()),
    });
    let tmp = tempdir().unwrap();
    let layout = Layout::new(tmp.path().join("data"));
    let a = art(&srv.base, "/m.gguf", &data, false);
    leave_part(&layout, &a, &data[..100]);
    let outside = tmp.path().join("outside.txt");

    // A symbolic link: replaced, the file it points to stays as it was.
    fs::write(&outside, &data[..100]).unwrap();
    fs::remove_file(layout.part(&a.sha256)).unwrap();
    std::os::unix::fs::symlink(&outside, layout.part(&a.sha256)).unwrap();
    fetcher()
        .fetch(&layout, &a, "classify", &Control::default())
        .unwrap();
    assert_eq!(fs::read(&outside).unwrap(), &data[..100]);
    assert_eq!(fs::read(layout.blob(&a.sha256)).unwrap(), data);

    // A hard link to a file outside: also replaced, not appended to.
    fs::remove_file(layout.blob(&a.sha256)).unwrap();
    leave_part(&layout, &a, &data[..100]);
    fs::remove_file(layout.part(&a.sha256)).unwrap();
    fs::hard_link(&outside, layout.part(&a.sha256)).unwrap();
    fetcher()
        .fetch(&layout, &a, "classify", &Control::default())
        .unwrap();
    assert_eq!(fs::read(&outside).unwrap(), &data[..100]);
    assert_eq!(fs::read(layout.blob(&a.sha256)).unwrap(), data);
    let seen = srv.seen.lock().unwrap();
    assert!(
        seen.iter().all(|r| range_start(r).is_none()),
        "a linked partial file is never resumed"
    );
}

#[test]
fn a_status_check_notices_a_file_of_the_wrong_size() {
    let w = world(24);
    assert_eq!(install(&w, Feature::Classify), InstallOutcome::Installed);
    let st = InstalledState::load(&w.layout).unwrap();
    let model = &w.manifest.features[0].files[0];
    let mut f = fs::OpenOptions::new()
        .append(true)
        .open(w.layout.blob(&model.sha256))
        .unwrap();
    f.write_all(b"x").unwrap();
    drop(f);
    assert_eq!(
        installer::feature_status(&w.layout, &w.manifest, &st, Feature::Classify),
        FeatureStatus::Damaged(model.name.clone())
    );
}

#[test]
fn cancel_keeps_a_shared_partial_file_another_feature_started() {
    let w = world(25);
    let model = w.manifest.features[0].files[0].clone();
    let license = w.manifest.features[0].files[1].clone();
    leave_part(&w.layout, &model, &[1; 10]);
    leave_part(&w.layout, &license, &[1; 5]);
    let mut meta = fetch::read_meta(&w.layout.part_meta(&license.sha256)).unwrap();
    meta.feature = Feature::Script.id().to_string();
    fs::write(
        w.layout.part_meta(&license.sha256),
        serde_json::to_vec(&meta).unwrap(),
    )
    .unwrap();
    let ctl = Control::default();
    ctl.stop.store(fetch::CANCEL, Ordering::Relaxed);
    let out = installer::run_install(
        &w.layout,
        &w.manifest,
        Feature::Classify,
        &fetcher(),
        &ok_check,
        &ctl,
    );
    assert_eq!(out, InstallOutcome::Cancelled);
    assert!(!w.layout.part(&model.sha256).exists(), "its own is deleted");
    assert!(
        w.layout.part(&license.sha256).exists(),
        "the other feature's is kept"
    );
}

#[test]
fn cleanup_removes_leftover_staging_and_old_runtime_folders() {
    let w = world(26);
    assert_eq!(install(&w, Feature::Classify), InstallOutcome::Installed);
    let rt = w.layout.runtime_root();
    for d in [".staging-abc", ".old-def", "staging-mine", "old-mine"] {
        fs::create_dir_all(rt.join(d).join("sub")).unwrap();
        fs::write(rt.join(d).join("sub/f"), b"1234").unwrap();
    }
    let st = InstalledState::load(&w.layout).unwrap();
    let lock = InstallLock::try_acquire(&w.layout).unwrap();
    let freed = installer::collect_garbage(&w.layout, &lock, &st, &Default::default()).unwrap();
    assert_eq!(freed, 8);
    assert_eq!(
        names_in(&rt),
        vec!["llama-b1-test-x64", "old-mine", "staging-mine"]
    );
}

#[test]
fn zip_links_dot_dot_inside_names_and_a_missing_server_file_are_refused() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("runtime");

    // A symbolic link entry.
    let z = tmp.path().join("link.zip");
    let mut zw = zip::ZipWriter::new(fs::File::create(&z).unwrap());
    let opts = zip::write::SimpleFileOptions::default();
    zw.start_file("llama-server.exe", opts).unwrap();
    zw.write_all(b"s").unwrap();
    zw.add_symlink("ggml.dll", "llama-server.exe", opts)
        .unwrap();
    zw.finish().unwrap();
    let spec = spec_for(&z, ArchiveKind::Zip, "llama-server.exe", 100);
    let err = install_runtime(&z, &spec, &root, &ok_check).unwrap_err();
    assert!(err.contains("Symbolic link"), "{}", err);
    assert!(names_in(&root).is_empty());

    // `sub/../x` stays inside the folder, so zip's own check lets it through; the
    // second check refuses every `..`.
    let z = tmp.path().join("dotdot-inside.zip");
    zip_file(&z, &[("llama-server.exe", b"s"), ("sub/../x.dll", b"x")]);
    let spec = spec_for(&z, ArchiveKind::Zip, "llama-server.exe", 100);
    let err = install_runtime(&z, &spec, &root, &ok_check).unwrap_err();
    assert!(err.contains("Unsafe path"), "{}", err);
    assert!(names_in(&root).is_empty());

    // The server path names a folder, not a file.
    let z = tmp.path().join("dir.zip");
    zip_file(&z, &[("bin/llama-server.exe/readme.txt", b"s")]);
    let spec = spec_for(&z, ArchiveKind::Zip, "bin/llama-server.exe", 100);
    let check_ran = std::cell::Cell::new(false);
    let check = |_: &Path, _: &RuntimeSpec| {
        check_ran.set(true);
        Ok("x".to_string())
    };
    let err = install_runtime(&z, &spec, &root, &check).unwrap_err();
    assert!(err.contains("has no"), "{}", err);
    assert!(!check_ran.get(), "nothing is run");
    assert!(names_in(&root).is_empty());
}

#[test]
fn a_failed_move_into_place_puts_the_old_runtime_back() {
    let tmp = tempdir().unwrap();
    let z = tmp.path().join("rt.zip");
    zip_file(&z, &[("llama-server.exe", b"new")]);
    let spec = spec_for(&z, ArchiveKind::Zip, "llama-server.exe", 100);
    let root = tmp.path().join("runtime");
    let target = install_runtime(&z, &spec, &root, &ok_check).unwrap();
    fs::write(target.join("llama-server.exe"), b"old").unwrap();

    // The check deletes the staging folder, so the move into place fails.
    let sabotage = |exe: &Path, _: &RuntimeSpec| {
        fs::remove_dir_all(exe.parent().unwrap()).unwrap();
        Ok("x".to_string())
    };
    let err = install_runtime(&z, &spec, &root, &sabotage).unwrap_err();
    assert!(err.contains("into place"), "{}", err);
    assert_eq!(fs::read(target.join("llama-server.exe")).unwrap(), b"old");
    assert_eq!(names_in(&root), vec!["llama-b1-test-x64"]);

    // A normal replace leaves only the new copy.
    install_runtime(&z, &spec, &root, &ok_check).unwrap();
    assert_eq!(fs::read(target.join("llama-server.exe")).unwrap(), b"new");
    assert_eq!(names_in(&root), vec!["llama-b1-test-x64"]);
}

// ---------------------------------------------------------------------------
// One lock across windows and processes
// ---------------------------------------------------------------------------

#[test]
fn files_that_vanish_before_recording_fail_the_install() {
    let w = world(27);
    let model = w.manifest.features[0].files[0].clone();
    let layout = w.layout.clone();
    let check = move |_: &Path, _: &RuntimeSpec| {
        fs::remove_file(layout.blob(&model.sha256)).unwrap();
        Ok("x".to_string())
    };
    let out = installer::run_install(
        &w.layout,
        &w.manifest,
        Feature::Classify,
        &fetcher(),
        &check,
        &Control::default(),
    );
    assert!(
        matches!(&out, InstallOutcome::Failed(m) if m.contains("disappeared")),
        "{out:?}"
    );
    assert!(!w.layout.state_file().exists(), "nothing is recorded");
}

#[test]
fn every_change_waits_for_the_one_lock() {
    let w = world(28);
    assert_eq!(install(&w, Feature::Classify), InstallOutcome::Installed);
    let st = InstalledState::load(&w.layout).unwrap();
    let held = InstallLock::try_acquire(&w.layout).unwrap();
    let busy = Err(lock::BUSY.to_string());
    assert_eq!(InstallLock::try_acquire(&w.layout).map(|_| ()), busy);
    assert_eq!(
        install(&w, Feature::Script),
        InstallOutcome::Paused(lock::BUSY.to_string())
    );
    assert_eq!(
        installer::remove_feature(&w.layout, Feature::Classify, true),
        busy.clone().map(|()| 0)
    );
    assert_eq!(
        installer::roll_back(&w.layout, Feature::Classify),
        busy.clone().map(|()| false)
    );
    assert_eq!(
        installer::reverify(&w.layout, &st, Feature::Classify),
        busy.clone().map(|()| vec![])
    );
    fs::create_dir_all(w.layout.downloads_dir()).unwrap();
    assert_eq!(
        installer::clear_partial_downloads(&w.layout),
        busy.clone().map(|()| 0)
    );
    let before = fs::read(w.layout.state_file()).unwrap();
    assert_eq!(installer::on_app_start(&w.layout), busy, "counted later");
    assert_eq!(fs::read(w.layout.state_file()).unwrap(), before);
    assert_eq!(blob_count(&w.layout), 2);
    drop(held);
    assert!(InstallLock::try_acquire(&w.layout).is_ok(), "free again");
    assert_eq!(installer::on_app_start(&w.layout), Ok(()));
    assert_eq!(
        InstalledState::load(&w.layout).unwrap().launches,
        st.launches + 1,
        "the launch is counted once the lock is free"
    );
    assert_eq!(
        lock::localize(lock::BUSY, ai_file_manager::config::Language::Korean),
        lock::busy_message(ai_file_manager::config::Language::Korean)
    );
    assert_eq!(
        lock::localize("other", ai_file_manager::config::Language::Korean),
        "other"
    );
}

/// A window that opens while another one installs counts its launch once the other
/// one is done.
#[test]
fn a_launch_during_another_install_is_counted_later() {
    use ai_file_manager::ai_runtime::ModelInstallerHub;
    use eframe::egui;
    let w = world(29);
    assert_eq!(install(&w, Feature::Classify), InstallOutcome::Installed);
    let launches = || InstalledState::load(&w.layout).unwrap().launches;
    let before = launches();
    let mut hub = ModelInstallerHub::new(Some(w.layout.clone()));
    let ctx = egui::Context::default();
    let mut draw = || {
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut ai = ai_file_manager::config::AiConfig::default();
                let mut search = ai_file_manager::search::models::SearchConfig::default();
                hub.render(
                    ui,
                    ctx,
                    &ai_file_manager::i18n::I18n::new(ai_file_manager::config::Language::Korean),
                    &mut ai,
                    &mut search,
                )
            });
        });
    };
    let held = InstallLock::try_acquire(&w.layout).unwrap();
    draw();
    assert_eq!(launches(), before, "not counted while the lock is held");
    drop(held);
    draw();
    assert_eq!(launches(), before, "tried again only after a pause");
    std::thread::sleep(std::time::Duration::from_millis(2100));
    draw();
    assert_eq!(launches(), before + 1);
    std::thread::sleep(std::time::Duration::from_millis(2100));
    draw();
    assert_eq!(launches(), before + 1, "counted once");
}

// ---------------------------------------------------------------------------
// Old model folders
// ---------------------------------------------------------------------------

#[test]
fn old_model_folders_are_found_and_left_alone() {
    let tmp = tempdir().unwrap();
    let cwd = tmp.path().join("cwd");
    let exe = tmp.path().join("exe");
    let data = tmp.path().join("data");
    fs::create_dir_all(cwd.join("models")).unwrap();
    fs::create_dir_all(exe.join("models")).unwrap();
    fs::create_dir_all(data.join("models")).unwrap();
    fs::write(cwd.join("models/old.gguf"), b"12345").unwrap();
    fs::write(cwd.join("models/x.N3M"), b"1").unwrap();
    fs::write(exe.join("models/readme.txt"), b"not a model").unwrap();
    fs::write(data.join("models/.aifm-dl-1.part"), b"12").unwrap();

    let found = find_legacy_model_dirs(Some(&cwd), Some(&exe), Some(&data));
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!((found[0].files, found[0].bytes), (2, 6));
    assert_eq!((found[1].files, found[1].bytes), (1, 2));
    // The same folder reached twice is listed once.
    assert_eq!(
        find_legacy_model_dirs(Some(&cwd), Some(&cwd), None).len(),
        1
    );
    assert!(cwd.join("models/old.gguf").exists());
    assert!(find_legacy_model_dirs(None, None, Some(&tmp.path().join("missing"))).is_empty());
}

/// Downloads the pinned 10 KB LICENSE files from Hugging Face with the production
/// fetcher (https only, header checks on every redirect). Needs the network:
/// `cargo test --test installer -- --ignored`.
#[test]
#[ignore]
fn the_real_pinned_license_files_download() {
    let m = Manifest::pinned_for(Some(Platform::LinuxX64));
    let tmp = tempdir().unwrap();
    let layout = Layout::new(tmp.path().to_path_buf());
    for f in &m.features {
        for a in f.files.iter().filter(|a| a.kind == ArtifactKind::License) {
            let p = Fetcher::new()
                .fetch(&layout, a, f.feature.id(), &Control::default())
                .unwrap_or_else(|e| panic!("{}: {:?}", a.name, e));
            assert_eq!(sha(&fs::read(p).unwrap()), a.sha256);
        }
    }
}
