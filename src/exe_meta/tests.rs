//! Synthetic executables from `tests/fixtures/preview/exe`.
//!
//! The fixtures are bytes, not real programs. These tests never spawn them.

use super::*;
use crate::config::Language;
use crate::diag;
use crate::fs_engine::FileEntry;
use crate::i18n::{ExeLabel, I18n};
use crate::preview::{PreviewContent, QuickLookPreview};
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/preview/exe")
}

fn fixture(name: &str) -> PathBuf {
    root().join(name)
}

fn ko() -> I18n {
    I18n::new(Language::Korean)
}

fn rows(meta: &ExeMeta) -> HashMap<String, String> {
    meta.lines(&ko()).into_iter().collect()
}

fn value(meta: &ExeMeta, label: ExeLabel) -> Option<String> {
    rows(meta).get(ko().exe_label(label)).cloned()
}

fn must(meta: &ExeMeta, label: ExeLabel) -> String {
    value(meta, label).unwrap_or_else(|| panic!("missing {}", ko().exe_label(label)))
}

fn inspect_ok(name: &str) -> ExeMeta {
    let path = fixture(name);
    inspect(&path).unwrap_or_else(|err| panic!("{}: {err:?}", path.display()))
}

fn inspect_err(name: &str) -> Fail {
    let path = fixture(name);
    inspect(&path)
        .err()
        .unwrap_or_else(|| panic!("{} parsed", path.display()))
        .fail
}

#[test]
fn the_fixture_hashes_match() {
    let sums = std::fs::read_to_string(root().join("SHA256SUMS")).unwrap();
    let mut seen = 0usize;
    for line in sums.lines() {
        let (hash, name) = line.split_once("  ").unwrap();
        let bytes = std::fs::read(root().join(name)).unwrap();
        let digest = sha256(&bytes);
        assert_eq!(digest, hash, "{name}");
        seen += 1;
    }
    assert!(seen > 20);
}

#[test]
fn the_windows_trust_features_stay_off() {
    let cargo = include_str!("../../Cargo.toml");
    let windows = cargo.split("windows-sys").next().unwrap_or(cargo);
    assert!(!windows.contains("Win32_Security_WinTrust"));
    assert!(!windows.contains("Win32_Security_Cryptography"));
    assert!(!windows.contains("Win32_Storage_FileSystem"));
}

#[test]
fn an_unsigned_pe_shows_the_korean_version_block_and_no_embedded_signature() {
    let meta = inspect_ok("pe-unsigned.exe");
    assert_eq!(meta.format, Format::Pe32Plus);
    assert_eq!(meta.signature, Signature::NoEmbedded);
    assert_eq!(meta.verify, Verify::NotThisBuild);
    assert_eq!(must(&meta, ExeLabel::Architecture), "x86-64");
    assert_eq!(must(&meta, ExeLabel::Kind), "EXE (console)");
    assert_eq!(must(&meta, ExeLabel::VersionBlock), "041204B0");
    assert_eq!(must(&meta, ExeLabel::ProductName), "한글 제품");
    assert_eq!(must(&meta, ExeLabel::FileDescription), "파일 설명");
    assert_eq!(must(&meta, ExeLabel::FileVersion), "1.2.3");
    assert_eq!(must(&meta, ExeLabel::ProductVersion), "1.2.3");
    assert_eq!(must(&meta, ExeLabel::Company), "예시 회사");
    assert_eq!(must(&meta, ExeLabel::OriginalFilename), "sample.exe");
    assert_eq!(must(&meta, ExeLabel::FixedFileVersion), "9.9.9.9");
    assert_eq!(meta.version.as_deref(), Some("1.2.3"));
    assert_eq!(
        meta.app_name(Language::Korean).as_deref(),
        Some("한글 제품")
    );
    assert_eq!(must(&meta, ExeLabel::Signature), "내장 서명 없음");
    let verify = must(&meta, ExeLabel::Verify);
    assert!(verify.contains("검증 안 함(이 빌드에서는 확인 못 함)"));
    assert!(verify.contains("인증서 폐기 여부는 확인 안 함"));
    assert!(meta.hex_prefix.starts_with(b"MZ"));
    assert!(meta.hex_prefix.len() <= 4096);
}

#[test]
fn missing_version_fields_are_omitted_and_controls_are_stripped() {
    let meta = inspect_ok("pe-missing-fields.exe");
    assert_eq!(must(&meta, ExeLabel::ProductName), "부분제품");
    assert_eq!(must(&meta, ExeLabel::FileVersion), "1.0.0.0");
    assert!(value(&meta, ExeLabel::Company).is_none());
    assert!(value(&meta, ExeLabel::FileDescription).is_none());
    assert!(value(&meta, ExeLabel::OriginalFilename).is_none());
    assert!(value(&meta, ExeLabel::FixedFileVersion).is_none());
    assert!(value(&meta, ExeLabel::VersionBlock).is_none());
    assert_eq!(meta.signature, Signature::NoEmbedded);
}

#[test]
fn a_pe_without_resources_still_names_the_machine() {
    let meta = inspect_ok("pe-no-version.exe");
    assert_eq!(must(&meta, ExeLabel::Architecture), "x86-64");
    assert!(value(&meta, ExeLabel::ProductName).is_none());
    assert!(meta.app_name(Language::Korean).is_none());
    assert!(meta.version.is_none());
    assert_eq!(must(&meta, ExeLabel::Signature), "내장 서명 없음");
}

#[test]
fn a_hand_built_certificate_is_named_without_being_verified() {
    let meta = inspect_ok("pe-signed.exe");
    assert_eq!(meta.signature, Signature::Present);
    assert_eq!(must(&meta, ExeLabel::Signature), "서명 있음");
    assert_eq!(must(&meta, ExeLabel::Signer), "CN=Example, O=Test Org");
    assert_eq!(must(&meta, ExeLabel::Issuer), "CN=Example CA, O=Test CA");
    assert_eq!(must(&meta, ExeLabel::Validity), "2020-01-01 ~ 2030-01-01");
    assert_eq!(meta.verify, Verify::NotThisBuild);
    let tampered = inspect_ok("pe-tampered-signed.exe");
    assert_eq!(must(&tampered, ExeLabel::Signer), "CN=Example, O=Test Org");
    assert_eq!(tampered.verify, Verify::NotThisBuild);
}

#[test]
fn a_broken_or_deep_certificate_keeps_the_pe_rows() {
    let broken = inspect_ok("pe-broken-cert.exe");
    assert_eq!(broken.signature, Signature::Present);
    assert_eq!(must(&broken, ExeLabel::SignatureInfo), "읽지 못함");
    assert!(value(&broken, ExeLabel::Signer).is_none());
    let deep = inspect_ok("pe-deep-der.exe");
    assert_eq!(deep.signature, Signature::Present);
    assert_eq!(must(&deep, ExeLabel::SignatureInfo), "읽지 못함");
}

#[test]
fn hostile_pe_and_truncated_files_fail_closed() {
    assert_eq!(inspect_err("pe-bad-lfanew.exe"), Fail::Format);
    assert_eq!(inspect_err("pe-huge-sections.exe"), Fail::Limit);
    assert_eq!(inspect_err("truncated.exe"), Fail::Format);
    assert_eq!(inspect_err("elf-truncated"), Fail::Format);
    assert_eq!(inspect_err("java-class.class"), Fail::Format);
}

#[test]
fn elf_headers_cover_class_endian_interpreter_build_id_and_needed() {
    let meta = inspect_ok("elf64-linux");
    assert_eq!(meta.format, Format::Elf);
    assert_eq!(meta.signature, Signature::None);
    assert_eq!(must(&meta, ExeLabel::Class), "ELF64");
    assert_eq!(must(&meta, ExeLabel::Endian), "little");
    assert_eq!(must(&meta, ExeLabel::OsAbi), "Linux");
    assert_eq!(must(&meta, ExeLabel::ElfType), "EXEC");
    assert_eq!(must(&meta, ExeLabel::Machine), "x86-64");
    assert_eq!(
        must(&meta, ExeLabel::Interpreter),
        "/lib64/ld-linux-x86-64.so.2"
    );
    assert_eq!(must(&meta, ExeLabel::BuildId), "11".repeat(20));
    assert_eq!(must(&meta, ExeLabel::Needed), "libc.so.6");
    assert_eq!(must(&meta, ExeLabel::Signature), "서명 없음");
    let verify = must(&meta, ExeLabel::Verify);
    assert!(verify.starts_with("검증 안 함."));
    assert!(verify.contains("인증서 폐기 여부는 확인 안 함"));
    assert!(!verify.contains("이 빌드"));

    let elf32 = inspect_ok("elf32");
    assert_eq!(must(&elf32, ExeLabel::Class), "ELF32");
    assert_eq!(must(&elf32, ExeLabel::Machine), "i386");
    assert_eq!(must(&elf32, ExeLabel::Interpreter), "/lib/ld-linux.so.2");

    let big = inspect_ok("elf-be");
    assert_eq!(must(&big, ExeLabel::Endian), "big");
    assert_eq!(must(&big, ExeLabel::Machine), "PowerPC64");
    assert_eq!(must(&big, ExeLabel::Interpreter), "/lib64/ld64.so.2");
}

#[test]
fn a_huge_program_header_count_does_not_read_the_table() {
    let meta = inspect_ok("elf-hostile");
    assert_eq!(must(&meta, ExeLabel::Machine), "x86-64");
    assert!(value(&meta, ExeLabel::Interpreter).is_none());
}

#[test]
fn macho_signatures_distinguish_certificate_adhoc_and_none() {
    let meta = inspect_ok("macho64");
    assert_eq!(meta.format, Format::MachO);
    assert_eq!(meta.signature, Signature::Certificate);
    assert_eq!(must(&meta, ExeLabel::Signature), "인증서 서명 있음");
    assert_eq!(must(&meta, ExeLabel::Architecture), "x86-64");
    assert_eq!(must(&meta, ExeLabel::Kind), "EXECUTE");
    assert_eq!(must(&meta, ExeLabel::Class), "64-bit");
    assert_eq!(must(&meta, ExeLabel::Identifier), "com.example.sample");
    assert_eq!(must(&meta, ExeLabel::TeamId), "ABCDE12345");
    assert_eq!(meta.verify, Verify::NotChecked);
    assert_eq!(
        meta.app_name(Language::English).as_deref(),
        Some("com.example.sample")
    );

    let adhoc = inspect_ok("macho-adhoc");
    assert_eq!(adhoc.signature, Signature::AdHoc);
    assert_eq!(must(&adhoc, ExeLabel::Signature), "ad-hoc 서명");
    assert_eq!(must(&adhoc, ExeLabel::TeamId), "TEAMADHOC1");
}

#[test]
fn a_fat_macho_names_every_slice_and_reads_the_first() {
    let meta = inspect_ok("macho-fat");
    assert_eq!(must(&meta, ExeLabel::FatArch), "x86-64, ARM64");
    assert_eq!(must(&meta, ExeLabel::Architecture), "x86-64");
    assert_eq!(must(&meta, ExeLabel::TeamId), "ABCDE12345");
    assert_eq!(meta.signature, Signature::Certificate);
    assert!(!must(&meta, ExeLabel::Identifier).contains("adhoc"));
}

#[test]
fn a_desktop_file_keeps_exec_as_text_and_prefers_korean() {
    let meta = inspect_ok("app.desktop");
    assert_eq!(meta.format, Format::Desktop);
    assert_eq!(meta.signature, Signature::None);
    assert_eq!(must(&meta, ExeLabel::DesktopType), "Application");
    assert_eq!(must(&meta, ExeLabel::DesktopName), "한글 앱");
    assert_eq!(must(&meta, ExeLabel::Exec), "sample --flag %f");
    assert_eq!(must(&meta, ExeLabel::Terminal), "false");
    assert_eq!(meta.version.as_deref(), Some("1.0"));
    assert_eq!(meta.app_name(Language::Korean).as_deref(), Some("한글 앱"));
    assert_eq!(
        meta.app_name(Language::English).as_deref(),
        Some("English App")
    );
    assert_eq!(must(&meta, ExeLabel::Signature), "서명 없음");
}

#[test]
fn an_appimage_reads_desktop_and_appstream_from_squashfs() {
    for name in ["appimage2-stub.AppImage", "appimage2-gzip.AppImage"] {
        let meta = inspect_ok(name);
        assert_eq!(meta.format, Format::AppImage, "{name}");
        assert_eq!(must(&meta, ExeLabel::AppImageKind), "type 2 (SquashFS)");
        assert_eq!(must(&meta, ExeLabel::Machine), "x86-64");
        assert_eq!(must(&meta, ExeLabel::DesktopName), "한글 앱");
        assert_eq!(must(&meta, ExeLabel::Exec), "sample --flag %f");
        assert_eq!(must(&meta, ExeLabel::AppStreamName), "스트림 앱");
        assert_eq!(meta.version.as_deref(), Some("2.5"));
        assert_eq!(
            meta.app_name(Language::Korean).as_deref(),
            Some("스트림 앱")
        );
        assert_eq!(meta.signature, Signature::AppImageBlock);
        assert_eq!(must(&meta, ExeLabel::Signature), "AppImage 서명 블록 있음");
        assert!(value(&meta, ExeLabel::ArchiveInfo).is_none(), "{name}");
        assert_eq!(meta.verify, Verify::NotChecked);
    }
}

#[test]
fn appimage_type1_and_unsupported_compression_stay_partial() {
    let type1 = inspect_ok("appimage1-stub.AppImage");
    assert_eq!(must(&type1, ExeLabel::AppImageKind), "type 1 (ISO9660)");
    assert_eq!(type1.signature, Signature::None);
    assert!(type1.version.is_none());
    assert!(value(&type1, ExeLabel::ArchiveInfo).is_none());

    let lzma = inspect_ok("appimage-lzma.AppImage");
    assert_eq!(must(&lzma, ExeLabel::Compression), "lzma");
    assert_eq!(lzma.signature, Signature::AppImageBlock);
    assert!(lzma.app_name(Language::Korean).is_none());

    let hostile = inspect_ok("appimage-hostile.AppImage");
    assert_eq!(must(&hostile, ExeLabel::ArchiveInfo), "읽지 못함");
    assert_eq!(must(&hostile, ExeLabel::Machine), "x86-64");
    assert_eq!(hostile.signature, Signature::None);
}

#[test]
fn an_app_bundle_reads_plist_and_the_main_macho_without_leaving_the_bundle() {
    let meta = inspect_ok("Sample.app");
    assert_eq!(meta.format, Format::AppBundle);
    assert_eq!(must(&meta, ExeLabel::BundleName), "Sample");
    assert_eq!(must(&meta, ExeLabel::BundleId), "com.example.sample");
    assert_eq!(must(&meta, ExeLabel::ShortVersion), "1.2.3");
    assert_eq!(must(&meta, ExeLabel::BundleVersion), "456");
    assert_eq!(must(&meta, ExeLabel::MainExecutable), "Sample");
    assert_eq!(meta.version.as_deref(), Some("1.2.3"));
    assert_eq!(meta.signature, Signature::Certificate);
    assert_eq!(must(&meta, ExeLabel::TeamId), "ABCDE12345");
    assert_eq!(must(&meta, ExeLabel::Identifier), "com.example.sample");

    let binary = inspect_ok("SampleBinaryPlist.app");
    assert_eq!(must(&binary, ExeLabel::BundleName), "Binary Sample");
    assert_eq!(must(&binary, ExeLabel::ShortVersion), "3.4.5");
    assert_eq!(binary.signature, Signature::AdHoc);
    assert_eq!(must(&binary, ExeLabel::TeamId), "TEAMADHOC1");
}

#[test]
fn hostile_plists_and_escaped_executables_are_not_followed() {
    assert_eq!(inspect_err("HostilePlist.app"), Fail::Limit);
    assert_eq!(inspect_err("Doctype.app"), Fail::Format);
    escaped_executables();
}

#[cfg(unix)]
fn escaped_executables() {
    let tmp = tempfile::tempdir().unwrap();
    let outside = tmp.path().join("outside.exe");
    std::fs::copy(fixture("pe-signed.exe"), &outside).unwrap();
    let bundle = tmp.path().join("Escape.app");
    let contents = bundle.join("Contents");
    std::fs::create_dir_all(contents.join("MacOS")).unwrap();
    let plist = format!(
        r#"<?xml version="1.0"?>
<plist><dict>
<key>CFBundleName</key><string>Escape</string>
<key>CFBundleExecutable</key><string>../{}</string>
</dict></plist>"#,
        outside.file_name().unwrap().to_string_lossy()
    );
    std::fs::write(contents.join("Info.plist"), plist).unwrap();
    let meta = inspect(&bundle).unwrap();
    assert!(must(&meta, ExeLabel::MainExecutable).contains('/'));
    assert_eq!(meta.signature, Signature::None);

    let linked = tmp.path().join("Linked.app");
    let linked_contents = linked.join("Contents");
    let macos = linked_contents.join("MacOS");
    std::fs::create_dir_all(&macos).unwrap();
    std::fs::write(
        linked_contents.join("Info.plist"),
        br#"<?xml version="1.0"?>
<plist><dict>
<key>CFBundleName</key><string>Linked</string>
<key>CFBundleExecutable</key><string>Sample</string>
</dict></plist>"#,
    )
    .unwrap();
    std::os::unix::fs::symlink(&outside, macos.join("Sample")).unwrap();
    let meta = inspect(&linked).unwrap();
    assert_eq!(meta.signature, Signature::None);
    assert_eq!(must(&meta, ExeLabel::BundleName), "Linked");

    let via = tmp.path().join("Via.app");
    std::fs::create_dir_all(&via).unwrap();
    std::os::unix::fs::symlink(&contents, via.join("Contents")).unwrap();
    assert!(!looks_like_app(&via));
}

#[cfg(not(unix))]
fn escaped_executables() {}

#[test]
fn a_past_deadline_rejects_a_real_executable() {
    let past = std::time::Instant::now()
        .checked_sub(Duration::from_secs(30))
        .expect("clock");
    let err = inspect_deadline(&fixture("pe-unsigned.exe"), past).unwrap_err();
    assert_eq!(err.fail, Fail::Time);
}

#[test]
fn quick_look_shows_hex_until_the_metadata_arrives_and_drops_a_stale_generation() {
    let tmp = tempfile::tempdir().unwrap();
    let fresh = tmp.path().join("fresh.exe");
    std::fs::copy(fixture("pe-unsigned.exe"), &fresh).unwrap();
    let other = tmp.path().join("other.exe");
    std::fs::copy(fixture("pe-missing-fields.exe"), &other).unwrap();
    let ctx = egui::Context::default();
    let mut preview = QuickLookPreview::default();
    let entry = FileEntry::from_path(fresh.clone()).unwrap();
    preview.load_entry(&ctx, &entry, true);
    assert!(
        matches!(preview.content, PreviewContent::BinaryHex { .. }),
        "the first paint is the hex page"
    );
    let gen_fresh = preview.meta_gen;
    let other_entry = FileEntry::from_path(other.clone()).unwrap();
    preview.load_entry(&ctx, &other_entry, true);
    assert_ne!(preview.meta_gen, gen_fresh);
    assert!(!same_watch(preview.meta_gen, &other, gen_fresh, &fresh));
    assert!(matches!(preview.content, PreviewContent::BinaryHex { .. }));
    let mut became = false;
    for _ in 0..300 {
        preview.tick_motion(&ctx, 20);
        if let PreviewContent::ExecutableMeta(view) = &preview.content {
            assert_eq!(
                view.meta.app_name(Language::Korean).as_deref(),
                Some("부분제품")
            );
            assert!(view.head_bytes <= 4096);
            assert!(!view.hex_dump.is_empty());
            became = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(became, "metadata replaced the hex page");
}

#[test]
fn a_script_stays_hex_and_an_app_keeps_the_folder_summary() {
    let tmp = tempfile::tempdir().unwrap();
    let script = tmp.path().join("run.bat");
    std::fs::write(&script, b"@echo off\r\n").unwrap();
    let ctx = egui::Context::default();
    let mut preview = QuickLookPreview::default();
    let entry = FileEntry::from_path(script).unwrap();
    preview.load_entry(&ctx, &entry, true);
    for _ in 0..100 {
        if !matches!(preview.content, PreviewContent::BinaryHex { .. }) {
            break;
        }
        if preview.meta_watch.is_none() {
            break;
        }
        preview.tick_motion(&ctx, 20);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(matches!(preview.content, PreviewContent::BinaryHex { .. }));

    let app = fixture("Sample.app");
    let entry = FileEntry::from_path(app).unwrap();
    assert!(entry.is_dir);
    preview.load_entry(&ctx, &entry, true);
    let mut saw_folder = false;
    for _ in 0..300 {
        preview.tick_motion(&ctx, 20);
        if let PreviewContent::ExecutableMeta(view) = &preview.content {
            let folder = view.folder.as_ref().expect("folder summary");
            assert!(folder.folder_count >= 1);
            assert_eq!(view.meta.bundle_name.as_deref(), Some("Sample"));
            saw_folder = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(saw_folder);
}

#[test]
fn the_diagnostic_line_names_exe_meta_and_keeps_a_script_on_hex() {
    let line = diag::report_line(&fixture("pe-unsigned.exe"));
    assert!(line.contains("body=exe_meta"), "{line}");
    assert!(line.contains("content=ExecutableMeta"), "{line}");
    assert!(line.contains("rule_gap=ok"), "{line}");
    let tmp = tempfile::tempdir().unwrap();
    let script = tmp.path().join("tool.cmd");
    std::fs::write(&script, b"rem hello\r\n").unwrap();
    let line = diag::report_line(&script);
    assert!(line.contains("body=hex"), "{line}");
    assert!(line.contains("rule_gap=ok"), "{line}");
}

#[test]
fn the_same_cache_serves_the_docked_brief() {
    let path = fixture("pe-signed.exe");
    let entry = FileEntry::from_path(path.clone()).unwrap();
    let mut poll = poll_entry(&entry);
    for _ in 0..300 {
        if poll != Poll::Pending {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
        poll = poll_entry(&entry);
    }
    assert_eq!(poll, Poll::Ready);
    let brief = cached(&path).unwrap().brief(&ko());
    assert_eq!(brief.app_name.as_deref(), Some("한글 제품"));
    assert_eq!(brief.version.as_deref(), Some("1.2.3"));
    assert_eq!(brief.signature, "서명 있음");
    let again = cached(&path).unwrap();
    assert_eq!(again.signature, Signature::Present);
}

#[test]
fn caps_match_the_plan() {
    assert_eq!(TOTAL_READ, 16 * 1024 * 1024);
    assert_eq!(TABLE_CAP, 1024 * 1024);
    assert_eq!(BLOB_CAP, 4 * 1024 * 1024);
    assert_eq!(super::read::TEXT_CAP, 1024 * 1024);
    assert_eq!(super::read::DESKTOP_CAP, 256 * 1024);
    assert_eq!(super::read::TIME_LIMIT_SECS, 3);
    assert_eq!(super::read::VALUE_CHARS, 256);
}

fn sha256(bytes: &[u8]) -> String {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(tmp.path(), bytes).unwrap();
    let output = std::process::Command::new("sha256sum")
        .arg(tmp.path())
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_string()
}
