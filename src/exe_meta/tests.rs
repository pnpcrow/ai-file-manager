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

fn assert_pe_not_trusted_here(meta: &ExeMeta) {
    #[cfg(not(windows))]
    assert_eq!(meta.verify, Verify::NotThisBuild);
    #[cfg(windows)]
    assert_eq!(meta.verify, Verify::NoEmbedded);
}

fn assert_verify_sentence_for_this_build(verify: &str) {
    #[cfg(not(windows))]
    assert!(verify.contains("검증 안 함(이 빌드에서는 확인 못 함)"));
    #[cfg(windows)]
    {
        assert!(verify.starts_with("검증 안 함(내장 서명 없음)"));
        assert!(!verify.contains("이 빌드에서는 확인 못 함"));
    }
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
    assert_eq!(
        sha256(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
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
fn the_windows_trust_features_are_enabled() {
    let cargo = include_str!("../../Cargo.toml");
    let windows = cargo
        .split("windows = { version = \"0.58\"")
        .nth(1)
        .expect("windows 0.58 dependency");
    let block = windows.split('}').next().unwrap_or("");
    assert!(block.contains("Win32_Security_WinTrust"));
    assert!(block.contains("Win32_Security_Cryptography"));
    assert!(block.contains("Win32_Storage_FileSystem"));
}

#[test]
fn an_unsigned_pe_shows_the_korean_version_block_and_no_embedded_signature() {
    let meta = inspect_ok("pe-unsigned.exe");
    assert_eq!(meta.format, Format::Pe32Plus);
    assert_eq!(meta.signature, Signature::NoEmbedded);
    assert_pe_not_trusted_here(&meta);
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
    assert_verify_sentence_for_this_build(&verify);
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
    assert_eq!(must(&meta, ExeLabel::Signature), "서명 있음(검증 아님)");
    assert_eq!(must(&meta, ExeLabel::Signer), "CN=Example, O=Test Org");
    assert_eq!(must(&meta, ExeLabel::Issuer), "CN=Example CA, O=Test CA");
    assert_eq!(must(&meta, ExeLabel::Validity), "2020-01-01 ~ 2030-01-01");
    #[cfg(not(windows))]
    assert_eq!(meta.verify, Verify::NotThisBuild);
    let tampered = inspect_ok("pe-tampered-signed.exe");
    assert_eq!(must(&tampered, ExeLabel::Signer), "CN=Example, O=Test Org");
    #[cfg(not(windows))]
    assert_eq!(tampered.verify, Verify::NotThisBuild);
}

#[test]
fn a_broken_or_deep_certificate_keeps_the_pe_rows() {
    let broken = inspect_ok("pe-broken-cert.exe");
    assert_eq!(broken.signature, Signature::Unreadable);
    assert_eq!(
        must(&broken, ExeLabel::Signature),
        "서명 블록 있음, 인증서 읽기 실패"
    );
    assert_eq!(must(&broken, ExeLabel::SignatureInfo), "읽지 못함");
    assert!(value(&broken, ExeLabel::Signer).is_none());
    let deep = inspect_ok("pe-deep-der.exe");
    assert_eq!(deep.signature, Signature::Unreadable);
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
    preview.finish_read(&ctx);
    assert!(
        matches!(preview.content, PreviewContent::BinaryHex { .. }),
        "the first paint is the hex page"
    );
    let gen_fresh = preview.meta_gen;
    let other_entry = FileEntry::from_path(other.clone()).unwrap();
    preview.load_entry(&ctx, &other_entry, true);
    preview.finish_read(&ctx);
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
    preview.finish_read(&ctx);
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
    assert!(
        matches!(preview.content, PreviewContent::TextOrCode { .. }),
        "a text batch file stays text: {:?}",
        preview.content
    );

    let app = fixture("Sample.app");
    let entry = FileEntry::from_path(app).unwrap();
    assert!(entry.is_dir);
    preview.load_entry(&ctx, &entry, true);
    preview.finish_read(&ctx);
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
    assert!(line.contains("body=text"), "{line}");
    assert!(line.contains("content=TextOrCode"), "{line}");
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
    assert_eq!(brief.signature, "서명 있음(검증 아님)");
    assert_eq!(brief.publisher.as_deref(), Some("CN=Example, O=Test Org"));
    assert!(brief.verify.contains("인증서 폐기 여부는 확인 안 함"));
    #[cfg(not(windows))]
    assert!(brief
        .verify
        .contains("검증 안 함(이 빌드에서는 확인 못 함)"));
    let again = cached(&path).unwrap();
    assert_eq!(again.signature, Signature::Present);
}

#[test]
fn present_is_worded_as_unverified_in_every_language() {
    let meta = inspect_ok("pe-signed.exe");
    let english = I18n::new(Language::English);
    let german = I18n::new(Language::German);
    assert_eq!(meta.signature.text(&english), "Signature present");
    assert_eq!(meta.signature.text(&german), "Signatur vorhanden");
    for lang in [
        Language::Korean,
        Language::English,
        Language::Japanese,
        Language::ChineseSimplified,
        Language::Spanish,
        Language::German,
    ] {
        let i18n = I18n::new(lang);
        let verify = meta.verify.text(&i18n);
        assert!(verify.contains(i18n.exe_label(ExeLabel::RevokeSkip)));
        let brief = meta.brief(&i18n);
        assert_eq!(brief.verify, verify);
        assert_eq!(brief.signature, meta.signature.text(&i18n));
    }
}

#[test]
fn wintrust_status_words_cover_every_language() {
    let cases = [
        (0, ExeLabel::VerifyTrusted),
        (trust::TRUST_E_NOSIGNATURE, ExeLabel::VerifyUnchecked),
        (trust::TRUST_E_PROVIDER_UNKNOWN, ExeLabel::VerifyUnchecked),
        (trust::CRYPT_E_FILE_ERROR, ExeLabel::VerifyUnchecked),
        (trust::TRUST_E_BAD_DIGEST, ExeLabel::VerifyMismatch),
        (trust::TRUST_E_CERT_SIGNATURE, ExeLabel::VerifyMismatch),
        (trust::NTE_BAD_SIGNATURE, ExeLabel::VerifyMismatch),
        (trust::CERT_E_UNTRUSTEDROOT, ExeLabel::VerifyUntrustedRoot),
        (trust::CERT_E_UNTRUSTEDCA, ExeLabel::VerifyUntrustedRoot),
        (trust::CERT_E_EXPIRED, ExeLabel::VerifyExpired),
        (trust::CERT_E_CHAINING, ExeLabel::VerifyChain),
        (trust::TRUST_E_EXPLICIT_DISTRUST, ExeLabel::VerifyDistrusted),
        (
            trust::TRUST_E_SUBJECT_NOT_TRUSTED,
            ExeLabel::VerifyDistrusted,
        ),
        (trust::CERT_E_REVOKED, ExeLabel::VerifyFailed),
        (0x8009_0001u32 as i32, ExeLabel::VerifyFailed),
    ];
    let languages = [
        Language::Korean,
        Language::English,
        Language::Japanese,
        Language::ChineseSimplified,
        Language::Spanish,
        Language::German,
    ];
    for (status, label) in cases {
        let verify = trust::classify(status);
        for lang in languages {
            let i18n = I18n::new(lang);
            let text = verify.text(&i18n);
            let head = i18n.exe_label(label);
            assert!(
                text.starts_with(head),
                "status {status:#x} {lang:?}: {text}"
            );
            assert!(text.contains(i18n.exe_label(ExeLabel::RevokeSkip)));
            assert!(text.contains(". "));
        }
    }
    assert_eq!(trust::classify(0), Verify::Trusted);
    assert_eq!(
        trust::classify(trust::TRUST_E_BAD_DIGEST),
        Verify::Failed(TrustFail::Mismatch)
    );
    assert_eq!(
        trust::classify(trust::CERT_E_REVOKED),
        Verify::Failed(TrustFail::Other)
    );
}

#[cfg(windows)]
#[test]
fn windows_header_codes_match_the_preview_constants() {
    use windows::Win32::Foundation::{
        CERT_E_CHAINING, CERT_E_EXPIRED, CERT_E_REVOKED, CERT_E_UNTRUSTEDCA, CERT_E_UNTRUSTEDROOT,
        CRYPT_E_FILE_ERROR, NTE_BAD_SIGNATURE, TRUST_E_BAD_DIGEST, TRUST_E_CERT_SIGNATURE,
        TRUST_E_EXPLICIT_DISTRUST, TRUST_E_NOSIGNATURE, TRUST_E_PROVIDER_UNKNOWN,
        TRUST_E_SUBJECT_NOT_TRUSTED,
    };
    assert_eq!(trust::TRUST_E_NOSIGNATURE, TRUST_E_NOSIGNATURE.0);
    assert_eq!(trust::TRUST_E_PROVIDER_UNKNOWN, TRUST_E_PROVIDER_UNKNOWN.0);
    assert_eq!(trust::CRYPT_E_FILE_ERROR, CRYPT_E_FILE_ERROR.0);
    assert_eq!(trust::TRUST_E_BAD_DIGEST, TRUST_E_BAD_DIGEST.0);
    assert_eq!(trust::TRUST_E_CERT_SIGNATURE, TRUST_E_CERT_SIGNATURE.0);
    assert_eq!(trust::NTE_BAD_SIGNATURE, NTE_BAD_SIGNATURE.0);
    assert_eq!(trust::CERT_E_UNTRUSTEDROOT, CERT_E_UNTRUSTEDROOT.0);
    assert_eq!(trust::CERT_E_UNTRUSTEDCA, CERT_E_UNTRUSTEDCA.0);
    assert_eq!(trust::CERT_E_EXPIRED, CERT_E_EXPIRED.0);
    assert_eq!(trust::CERT_E_CHAINING, CERT_E_CHAINING.0);
    assert_eq!(
        trust::TRUST_E_EXPLICIT_DISTRUST,
        TRUST_E_EXPLICIT_DISTRUST.0
    );
    assert_eq!(
        trust::TRUST_E_SUBJECT_NOT_TRUSTED,
        TRUST_E_SUBJECT_NOT_TRUSTED.0
    );
    assert_eq!(trust::CERT_E_REVOKED, CERT_E_REVOKED.0);
}

#[test]
fn an_empty_certificate_table_parses_and_stays_unreadable() {
    let meta = inspect_ok("pe-empty-cert.exe");
    assert_eq!(meta.format, Format::Pe32Plus);
    assert_eq!(meta.signature, Signature::Unreadable);
    assert_eq!(
        must(&meta, ExeLabel::Signature),
        "서명 블록 있음, 인증서 읽기 실패"
    );
    assert_eq!(must(&meta, ExeLabel::SignatureInfo), "읽지 못함");
    assert_eq!(must(&meta, ExeLabel::Architecture), "x86-64");
    assert!(value(&meta, ExeLabel::Signer).is_none());
    assert!(meta.brief(&ko()).publisher.is_none());
    let mut empty_signer = ExeMeta::new(Format::Pe32, Signature::None, Verify::NoEmbedded);
    empty_signer.unread(ExeLabel::Signer);
    assert!(empty_signer.brief(&ko()).publisher.is_none());
    let verify = must(&meta, ExeLabel::Verify);
    assert!(verify.contains("인증서 폐기 여부는 확인 안 함"));
    #[cfg(not(windows))]
    {
        assert_eq!(meta.verify, Verify::NotThisBuild);
        assert!(verify.contains("검증 안 함(이 빌드에서는 확인 못 함)"));
    }
    #[cfg(windows)]
    {
        assert!(!matches!(
            meta.verify,
            Verify::Trusted | Verify::NoEmbedded | Verify::NotThisBuild
        ));
    }
}

#[test]
fn a_missing_embedded_signature_is_worded_apart_from_unchecked() {
    let heads = [
        (Language::Korean, "검증 안 함(내장 서명 없음)"),
        (Language::English, "Not checked (no embedded signature)"),
        (Language::Japanese, "未検証（埋め込み署名なし）"),
        (Language::ChineseSimplified, "未验证（无内置签名）"),
        (Language::Spanish, "Sin comprobar (sin firma incrustada)"),
        (
            Language::German,
            "Nicht geprüft (keine eingebettete Signatur)",
        ),
    ];
    for (lang, head) in heads {
        let i18n = I18n::new(lang);
        let text = Verify::NoEmbedded.text(&i18n);
        assert!(text.starts_with(head), "{lang:?}: {text}");
        assert!(text.contains(i18n.exe_label(ExeLabel::RevokeSkip)));
        let unchecked = i18n.exe_label(ExeLabel::VerifyUnchecked);
        assert!(!text.starts_with(unchecked), "{lang:?}: {text}");
    }
}

#[test]
fn every_fixture_these_tests_name_is_on_disk() {
    for name in [
        "pe-unsigned.exe",
        "pe-missing-fields.exe",
        "pe-no-version.exe",
        "pe-signed.exe",
        "pe-tampered-signed.exe",
        "pe-broken-cert.exe",
        "pe-deep-der.exe",
        "pe-bad-lfanew.exe",
        "pe-huge-sections.exe",
        "pe-empty-cert.exe",
        "truncated.exe",
        "elf64-linux",
        "elf32",
        "elf-be",
        "elf-hostile",
        "elf-truncated",
        "java-class.class",
        "macho64",
        "macho-adhoc",
        "macho-fat",
        "app.desktop",
        "appimage2-stub.AppImage",
        "appimage2-gzip.AppImage",
        "appimage1-stub.AppImage",
        "appimage-lzma.AppImage",
        "appimage-hostile.AppImage",
        "appimage-empty-sig.AppImage",
        "appimage-zero-sig.AppImage",
        "Sample.app",
        "SampleBinaryPlist.app",
        "HostilePlist.app",
        "Doctype.app",
    ] {
        assert!(fixture(name).exists(), "{name}");
    }
}

#[cfg(windows)]
#[test]
fn windows_unsigned_pe_is_not_trusted_and_keeps_the_revocation_sentence() {
    let unsigned = inspect_ok("pe-unsigned.exe");
    assert_eq!(unsigned.signature, Signature::NoEmbedded);
    assert_eq!(unsigned.verify, Verify::NoEmbedded);
    let signed = inspect_ok("pe-signed.exe");
    assert_eq!(signed.signature, Signature::Present);
    assert!(!matches!(signed.verify, Verify::NoEmbedded));
    let empty = inspect_ok("pe-empty-cert.exe");
    assert_eq!(empty.signature, Signature::Unreadable);
    assert!(!matches!(
        empty.verify,
        Verify::Trusted | Verify::NoEmbedded
    ));
    for meta in [&unsigned, &signed, &empty] {
        for lang in [
            Language::Korean,
            Language::English,
            Language::Japanese,
            Language::ChineseSimplified,
            Language::Spanish,
            Language::German,
        ] {
            let i18n = I18n::new(lang);
            let text = meta.verify.text(&i18n);
            assert!(
                text.contains(i18n.exe_label(ExeLabel::RevokeSkip)),
                "{lang:?}: {text}"
            );
        }
    }
}

#[test]
fn an_empty_or_zero_appimage_signature_section_is_not_a_block() {
    for name in ["appimage-empty-sig.AppImage", "appimage-zero-sig.AppImage"] {
        let meta = inspect_ok(name);
        assert_eq!(meta.format, Format::AppImage, "{name}");
        assert_eq!(meta.signature, Signature::None, "{name}");
        assert_eq!(must(&meta, ExeLabel::Signature), "서명 없음");
    }
}

#[test]
fn a_wrapping_load_offset_does_not_panic_or_stick_pending() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("overflow.elf");
    let mut bytes = std::fs::read(fixture("elf64-linux")).unwrap();
    let phoff = u64::from_le_bytes(bytes[32..40].try_into().unwrap()) as usize;
    let at = phoff + 8;
    bytes[at..at + 8].copy_from_slice(&(u64::MAX - 10).to_le_bytes());
    std::fs::write(&path, &bytes).unwrap();
    let meta = inspect(&path).expect("a wrapping load offset must not panic");
    assert_eq!(must(&meta, ExeLabel::Machine), "x86-64");
    assert!(value(&meta, ExeLabel::Needed).is_none());
    let entry = FileEntry::from_path(path).unwrap();
    let mut poll = poll_entry(&entry);
    for _ in 0..300 {
        if poll != Poll::Pending {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
        poll = poll_entry(&entry);
    }
    assert_eq!(poll, Poll::Ready);
}

#[test]
fn a_max_fragment_location_is_a_limit_not_a_panic() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("frag.AppImage");
    let bytes = std::fs::read(fixture("appimage2-gzip.AppImage")).unwrap();
    let squash = bytes
        .windows(4)
        .position(|window| window == b"hsqs")
        .expect("squash");
    let rel = u64::from_le_bytes(bytes[squash + 80..squash + 88].try_into().unwrap());
    assert!(rel < u64::MAX - 8);
    let loc_at = squash + rel as usize;
    let mut patched = bytes;
    patched[loc_at..loc_at + 8].copy_from_slice(&u64::MAX.to_le_bytes());
    std::fs::write(&path, &patched).unwrap();
    let meta = inspect(&path).expect("a max fragment location must not panic");
    assert_eq!(must(&meta, ExeLabel::Machine), "x86-64");
    assert_eq!(must(&meta, ExeLabel::ArchiveInfo), "읽지 못함");
    assert_eq!(meta.format, Format::AppImage);
}

#[test]
fn an_empty_cms_is_not_ad_hoc_and_a_broken_blob_keeps_the_architecture() {
    let tmp = tempfile::tempdir().unwrap();
    let empty = tmp.path().join("empty-cms");
    std::fs::write(&empty, macho_cms(0, 8)).unwrap();
    let meta = inspect(&empty).unwrap();
    assert_eq!(meta.signature, Signature::None);
    assert_eq!(must(&meta, ExeLabel::Signature), "서명 없음");
    assert_eq!(must(&meta, ExeLabel::SignatureInfo), "읽지 못함");
    assert_eq!(must(&meta, ExeLabel::Architecture), "x86-64");

    let broken = tmp.path().join("broken-blob");
    std::fs::write(&broken, macho_broken_blob()).unwrap();
    let meta = inspect(&broken).unwrap();
    assert_eq!(meta.format, Format::MachO);
    assert_eq!(must(&meta, ExeLabel::Architecture), "x86-64");
    assert_eq!(must(&meta, ExeLabel::Class), "64-bit");
    assert_eq!(meta.signature, Signature::None);
    assert_eq!(must(&meta, ExeLabel::SignatureInfo), "읽지 못함");
}

#[test]
fn a_wrapping_macho_command_size_is_truncated() {
    let err = macho::command_end(usize::MAX - 4, 16).unwrap_err();
    assert_eq!(err.fail, Fail::Truncated);
    let err = macho::command_end(usize::MAX - 20, 32).unwrap_err();
    assert_eq!(err.fail, Fail::Truncated);
    assert_eq!(macho::command_end(0, 16).unwrap(), 16);
}

#[test]
fn a_desktop_name_drops_bidi_isolates_and_marks() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("marks.desktop");
    let name = "A\u{200E}B\u{200F}C\u{061C}D";
    let body = format!("[Desktop Entry]\nType=Application\nName={name}\nExec=sample\n");
    std::fs::write(&path, body).unwrap();
    let meta = inspect(&path).unwrap();
    assert_eq!(must(&meta, ExeLabel::DesktopName), "ABCD");
}

#[test]
fn the_ui_keeps_a_ready_result_after_the_file_is_removed() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("gone.exe");
    std::fs::copy(fixture("pe-no-version.exe"), &path).unwrap();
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
    let stamped = cached_len(&path).expect("worker stored the length");
    assert!(stamped > 0);
    std::fs::remove_file(&path).unwrap();
    assert_eq!(poll_path(&path), Poll::Ready);
    assert!(cached(&path).is_some());
    assert_eq!(cached_len(&path), Some(stamped));
}

#[cfg(unix)]
#[test]
fn a_fifo_fails_quickly_and_four_of_them_do_not_block_a_real_executable() {
    let tmp = tempfile::tempdir().unwrap();
    let fifo = tmp.path().join("block.exe");
    make_fifo(&fifo);
    let entry = FileEntry::from_path(fifo.clone()).unwrap();
    let started = std::time::Instant::now();
    let mut poll = poll_entry(&entry);
    for _ in 0..50 {
        if poll != Poll::Pending {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
        poll = poll_entry(&entry);
    }
    assert_eq!(poll, Poll::Failed);
    assert!(started.elapsed() < Duration::from_secs(2));

    let mut queued = Vec::new();
    for index in 0..4 {
        let path = tmp.path().join(format!("queue-{index}.exe"));
        make_fifo(&path);
        let _ = poll_path(&path);
        queued.push(path);
    }
    let elf = tmp.path().join("still-ready.elf");
    std::fs::copy(fixture("elf64-linux"), &elf).unwrap();
    let mut poll = poll_path(&elf);
    for _ in 0..300 {
        if poll != Poll::Pending {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
        poll = poll_path(&elf);
    }
    assert_eq!(poll, Poll::Ready, "a fifo must not pin every worker");
    for path in &queued {
        let mut state = poll_path(path);
        for _ in 0..50 {
            if state != Poll::Pending {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
            state = poll_path(path);
        }
        assert_eq!(state, Poll::Failed);
    }
}

#[cfg(unix)]
fn make_fifo(path: &std::path::Path) {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: `name` is a NUL-terminated path. `mkfifo` creates the node and
    // does not open it, so this test does not wait for a writer.
    let rc = unsafe { libc::mkfifo(name.as_ptr(), 0o644) };
    assert_eq!(rc, 0, "{}", std::io::Error::last_os_error());
}

#[test]
fn exe_meta_workers_stay_within_the_cap() {
    let tmp = tempfile::tempdir().unwrap();
    let mut paths = Vec::new();
    for index in 0..8 {
        let path = tmp.path().join(format!("worker-{index}.exe"));
        std::fs::copy(fixture("pe-no-version.exe"), &path).unwrap();
        paths.push(path);
    }
    for path in &paths {
        let _ = poll_path(path);
        assert!(running_workers() <= 4);
    }
    for path in &paths {
        for _ in 0..400 {
            if poll_path(path) != Poll::Pending {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let poll = poll_path(path);
        assert!(
            matches!(poll, Poll::Ready | Poll::Failed),
            "{} stayed pending",
            path.display()
        );
    }
    assert!(running_workers() <= 4);
}

fn macho_cms(flags: u32, cms_len: usize) -> Vec<u8> {
    let ident = b"com.example.empty\0";
    let ident_off = 52usize;
    let cd_len = ident_off + ident.len();
    let mut cd = Vec::new();
    cd.extend_from_slice(&0xfade_0c02u32.to_be_bytes());
    cd.extend_from_slice(&(cd_len as u32).to_be_bytes());
    cd.extend_from_slice(&0x2_0400u32.to_be_bytes());
    cd.extend_from_slice(&flags.to_be_bytes());
    cd.extend_from_slice(&(cd_len as u32).to_be_bytes());
    cd.extend_from_slice(&(ident_off as u32).to_be_bytes());
    cd.extend_from_slice(&0u32.to_be_bytes());
    cd.extend_from_slice(&0u32.to_be_bytes());
    cd.extend_from_slice(&0u32.to_be_bytes());
    cd.extend_from_slice(&[32, 2, 0, 12]);
    cd.extend_from_slice(&0u32.to_be_bytes());
    cd.extend_from_slice(&0u32.to_be_bytes());
    cd.extend_from_slice(&(cd_len as u32).to_be_bytes());
    cd.extend_from_slice(ident);
    assert_eq!(cd.len(), cd_len);
    let mut cms = Vec::new();
    cms.extend_from_slice(&0xfade_0b01u32.to_be_bytes());
    cms.extend_from_slice(&(cms_len as u32).to_be_bytes());
    cms.resize(cms_len, 0);
    let cd_at = 12 + 16;
    let cms_at = cd_at + cd.len();
    let mut index = Vec::new();
    index.extend_from_slice(&0u32.to_be_bytes());
    index.extend_from_slice(&(cd_at as u32).to_be_bytes());
    index.extend_from_slice(&0x1_0000u32.to_be_bytes());
    index.extend_from_slice(&(cms_at as u32).to_be_bytes());
    let super_len = cms_at + cms.len();
    let mut blob = Vec::new();
    blob.extend_from_slice(&0xfade_0cc0u32.to_be_bytes());
    blob.extend_from_slice(&(super_len as u32).to_be_bytes());
    blob.extend_from_slice(&2u32.to_be_bytes());
    blob.extend_from_slice(&index);
    blob.extend_from_slice(&cd);
    blob.extend_from_slice(&cms);
    let dataoff = 32 + 16;
    let mut cmd = Vec::new();
    for value in [0x1du32, 16, dataoff as u32, blob.len() as u32] {
        cmd.extend_from_slice(&value.to_le_bytes());
    }
    let mut header = Vec::new();
    for value in [0xFEED_FACFu32, 0x0100_0007, 0, 2, 1, 16, 0, 0] {
        header.extend_from_slice(&value.to_le_bytes());
    }
    let mut out = header;
    out.extend_from_slice(&cmd);
    out.extend_from_slice(&blob);
    out
}

fn macho_broken_blob() -> Vec<u8> {
    let mut header = Vec::new();
    for value in [0xFEED_FACFu32, 0x0100_0007, 0, 2, 1, 16, 0, 0] {
        header.extend_from_slice(&value.to_le_bytes());
    }
    let mut cmd = Vec::new();
    for value in [0x1du32, 16, 48, 16] {
        cmd.extend_from_slice(&value.to_le_bytes());
    }
    let mut out = header;
    out.extend_from_slice(&cmd);
    out.extend_from_slice(&[0u8; 16]);
    out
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
    sha256_bytes(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn sha256_bytes(message: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (message.len() as u64).wrapping_mul(8);
    let mut data = message.to_vec();
    data.push(0x80);
    while data.len() % 64 != 56 {
        data.push(0);
    }
    data.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in data.as_chunks::<64>().0 {
        let mut words = [0u32; 64];
        for (index, lane) in words.iter_mut().take(16).enumerate() {
            let start = index * 4;
            *lane = u32::from_be_bytes(chunk[start..start + 4].try_into().unwrap());
        }
        for index in 16..64 {
            let s0 = words[index - 15].rotate_right(7)
                ^ words[index - 15].rotate_right(18)
                ^ (words[index - 15] >> 3);
            let s1 = words[index - 2].rotate_right(17)
                ^ words[index - 2].rotate_right(19)
                ^ (words[index - 2] >> 10);
            words[index] = words[index - 16]
                .wrapping_add(s0)
                .wrapping_add(words[index - 7])
                .wrapping_add(s1);
        }
        let mut a = state[0];
        let mut b = state[1];
        let mut c = state[2];
        let mut d = state[3];
        let mut e = state[4];
        let mut f = state[5];
        let mut g = state[6];
        let mut h = state[7];
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let choose = (e & f) ^ ((!e) & g);
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(choose)
                .wrapping_add(K[index])
                .wrapping_add(words[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let majority = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(majority);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }
    let mut out = [0u8; 32];
    for (index, word) in state.iter().enumerate() {
        out[index * 4..index * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}
