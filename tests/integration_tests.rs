use ai_file_manager::ai_agent::{audit_script_security, LargeAiAgent, SecurityRiskLevel};
use ai_file_manager::ai_needle3::{
    ConflictDecision, Needle3Engine, OrganizeStrategy, SmartRenameMode,
};
use ai_file_manager::ai_runtime::{
    builtin_agent_prompt_templates, builtin_conflict_templates, builtin_organize_templates,
    builtin_rename_templates, AiModelRuntimeManager,
};
use ai_file_manager::config::{AiConfig, AppConfig, Language, ThemeColors};
use ai_file_manager::fs_engine::{
    combine_file_parts, compare_directories, compare_two_files, compute_checksums,
    copy_path_recursive, create_directory, create_empty_or_text_file, delete_path,
    inspect_zip_archive, move_path, pack_to_zip, read_directory_entries, search_files_recursive,
    split_file_into_parts, unpack_zip, FileCategory, SortColumn, SortSpec, SyncStatus,
};
use ai_file_manager::i18n::I18n;
use ai_file_manager::image_editor::{apply_image_operation, ImageEditOp, SaveTargetMode};
use ai_file_manager::preview::{PreviewContent, QuickLookPreview};
use ai_file_manager::tabs_windows::WindowManager;
use ai_file_manager::tty::{parse_ansi_spans, TtyManager};
use eframe::egui;
use image::{GenericImageView, ImageBuffer, Rgba};
use std::fs;
use tempfile::tempdir;

#[test]
fn test_file_categories_and_commander_operations() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    let img_path = root.join("photo.png");
    let vid_path = root.join("movie.mp4");
    let aud_path = root.join("song.mp3");
    let pdf_path = root.join("manual.pdf");
    let txt_path = root.join("readme.txt");
    let code_path = root.join("lib.rs");
    let zip_path = root.join("bundle.zip");

    create_empty_or_text_file(&txt_path, "Hello AI Commander\nLine 2").unwrap();
    create_empty_or_text_file(&code_path, "fn main() {}").unwrap();
    create_empty_or_text_file(&pdf_path, "%PDF-1.7 (Sample PDF text)").unwrap();
    create_empty_or_text_file(&vid_path, "0000ftypmp42").unwrap();
    create_empty_or_text_file(&aud_path, "ID3\x03\x00").unwrap();

    assert_eq!(FileCategory::from_path(&img_path, false), FileCategory::Image);
    assert_eq!(FileCategory::from_path(&vid_path, false), FileCategory::Video);
    assert_eq!(FileCategory::from_path(&aud_path, false), FileCategory::Audio);
    assert_eq!(FileCategory::from_path(&pdf_path, false), FileCategory::Pdf);
    assert_eq!(FileCategory::from_path(&txt_path, false), FileCategory::Text);
    assert_eq!(FileCategory::from_path(&code_path, false), FileCategory::Code);
    assert_eq!(
        FileCategory::from_path(&zip_path, false),
        FileCategory::Archive
    );

    // Directory listing and sorting
    let entries = read_directory_entries(
        root,
        SortSpec {
            column: SortColumn::Name,
            ascending: true,
        },
        "",
        false,
    )
    .unwrap();
    assert!(entries.len() >= 5);

    // Copy, Move, Checksum, Compare
    let sub = root.join("subdir");
    create_directory(&sub).unwrap();
    let copied_txt = sub.join("readme_copy.txt");
    copy_path_recursive(&txt_path, &copied_txt).unwrap();

    let cmp_identical = compare_two_files(&txt_path, &copied_txt).unwrap();
    assert!(cmp_identical.identical);
    assert_eq!(cmp_identical.left_sha256, cmp_identical.right_sha256);

    let chk = compute_checksums(&txt_path).unwrap();
    assert!(!chk.sha256.is_empty());
    assert!(!chk.md5.is_empty());

    // ZIP Pack, Inspect, Unpack
    let archive_file = root.join("packed.zip");
    let packed_cnt = pack_to_zip(&[txt_path.clone(), code_path.clone()], &archive_file).unwrap();
    assert_eq!(packed_cnt, 2);

    let inspected = inspect_zip_archive(&archive_file).unwrap();
    assert_eq!(inspected.len(), 2);

    let unpacked_dir = root.join("unpacked_out");
    let unpacked_cnt = unpack_zip(&archive_file, &unpacked_dir).unwrap();
    assert_eq!(unpacked_cnt, 2);
    assert!(unpacked_dir.join("readme.txt").exists());

    // Recursive Search (Name & Content)
    let search_hits = search_files_recursive(root, "readme", "Commander", false, 50);
    assert!(!search_hits.is_empty());

    // Split & Combine
    let big_file = root.join("bigdata.bin");
    let payload = vec![42u8; 5000];
    fs::write(&big_file, &payload).unwrap();
    let parts = split_file_into_parts(&big_file, 2048).unwrap();
    assert_eq!(parts.len(), 3);
    let combined_file = root.join("bigdata_restored.bin");
    let total_restored = combine_file_parts(&parts[0], &combined_file).unwrap();
    assert_eq!(total_restored, 5000);

    // Directory Sync Comparison
    let sync_items = compare_directories(root, &unpacked_dir).unwrap();
    assert!(sync_items
        .iter()
        .any(|i| i.file_name == "readme.txt" && i.status == SyncStatus::Identical));

    // Delete & Move
    let moved_code = sub.join("lib_moved.rs");
    move_path(&code_path, &moved_code).unwrap();
    assert!(moved_code.exists());
    delete_path(&moved_code).unwrap();
    assert!(!moved_code.exists());
}

#[test]
fn test_multi_window_and_cross_window_tab_transfers() {
    let tmp = tempdir().unwrap();
    let dir_a = tmp.path().join("dir_a");
    let dir_b = tmp.path().join("dir_b");
    let dir_c = tmp.path().join("dir_c");
    fs::create_dir_all(&dir_a).unwrap();
    fs::create_dir_all(&dir_b).unwrap();
    fs::create_dir_all(&dir_c).unwrap();

    let mut wm = WindowManager::new(dir_a.clone(), false);
    assert_eq!(wm.windows.len(), 1);

    // Add a second tab in Window 0, Left Pane (pane 0)
    wm.create_tab_in_window(0, 0, &dir_b, false);
    assert_eq!(wm.windows[0].panes[0].tabs.len(), 2);

    // Move tab 1 from Left Pane (0) to Right Pane (1)
    assert!(wm.move_tab_between_panes(0, 0, 1, 1, false));
    assert_eq!(wm.windows[0].panes[0].tabs.len(), 1);
    assert_eq!(wm.windows[0].panes[1].tabs.len(), 2);

    // Spawn Window 1
    wm.spawn_window(dir_c.clone(), dir_a.clone(), false);
    assert_eq!(wm.windows.len(), 2);

    // Move tab from Window 0 Right Pane to Window 1 Left Pane
    assert!(wm.move_tab_to_window(0, 1, 1, 1, 0, false));
    assert_eq!(wm.windows[0].panes[1].tabs.len(), 1);
    assert_eq!(wm.windows[1].panes[0].tabs.len(), 2);

    // Detach tab into a brand new Window 2
    let new_win = wm.detach_tab_to_new_window(1, 0, 1, false);
    assert!(new_win.is_some());
    assert_eq!(wm.windows.len(), 3);
}

#[test]
fn test_image_quick_editor_rotate_resize_and_convert() {
    let tmp = tempdir().unwrap();
    let img_path = tmp.path().join("sample.png");

    // Create a 40x20 test RGBA image
    let img: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::from_fn(40, 20, |x, y| {
        Rgba([(x * 5) as u8, (y * 10) as u8, 128, 255])
    });
    img.save(&img_path).unwrap();

    // 1. Rotate 90 CW In-Place -> dimensions should become 20x40
    let out_rot = apply_image_operation(
        &img_path,
        &ImageEditOp::Rotate90Cw,
        SaveTargetMode::OverwriteInPlace,
    )
    .unwrap();
    assert_eq!(out_rot, img_path);
    let loaded = image::open(&img_path).unwrap();
    assert_eq!(loaded.dimensions(), (20, 40));

    // 2. Resize 50% as Copy -> dimensions should become 10x20
    let out_resized = apply_image_operation(
        &img_path,
        &ImageEditOp::ResizePercent(50),
        SaveTargetMode::SaveAsCopy,
    )
    .unwrap();
    assert!(out_resized.exists());
    let loaded_res = image::open(&out_resized).unwrap();
    assert_eq!(loaded_res.dimensions(), (10, 20));

    // 3. Convert format to BMP
    let out_bmp = apply_image_operation(
        &img_path,
        &ImageEditOp::ConvertFormat("bmp".to_string()),
        SaveTargetMode::SaveAsCopy,
    )
    .unwrap();
    assert!(out_bmp.exists());
    assert_eq!(out_bmp.extension().and_then(|e| e.to_str()), Some("bmp"));
}

#[test]
fn test_needle3_local_ai_organize_rename_and_conflict_resolution() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();

    let f1 = dir.join("Copy of IMG_20261020_vacation (1).png");
    let f2 = dir.join("invoice_2026_october.pdf");
    let f3 = dir.join("main_service.rs");
    fs::write(&f1, b"fake_png_bytes").unwrap();
    fs::write(&f2, b"%PDF-1.7 invoice").unwrap();
    fs::write(&f3, b"pub fn run() {}").unwrap();

    let entries = read_directory_entries(dir, SortSpec::default(), "", false).unwrap();
    let mut needle3 = Needle3Engine::default();

    // 1. Smart Batch Rename + Undo
    needle3.rename_mode = SmartRenameMode::SnakeCase;
    needle3.generate_rename_plan(&entries, true);
    assert!(!needle3.rename_proposals.is_empty());
    let renamed_cnt = needle3.execute_rename_plan(true);
    assert!(renamed_cnt >= 1);
    let reverted_cnt = needle3.undo_last_rename(true);
    assert_eq!(reverted_cnt, renamed_cnt);
    assert!(f1.exists());

    // 2. Auto Folder Classification + Undo
    let entries = read_directory_entries(dir, SortSpec::default(), "", false).unwrap();
    needle3.organize_strategy = OrganizeStrategy::TemplateRules;
    needle3.generate_organize_plan(dir, &entries, true);
    assert_eq!(needle3.organize_proposals.len(), 3);
    let org_cnt = needle3.execute_organize_plan(true);
    assert_eq!(org_cnt, 3);
    let undo_org_cnt = needle3.undo_last_organize(true);
    assert_eq!(undo_org_cnt, 3);
    assert!(f1.exists() && f2.exists() && f3.exists());

    // 3. Conflict Resolution Analysis
    let dup_same = dir.join("main_service_identical.rs");
    fs::write(&dup_same, b"pub fn run() {}").unwrap();
    let analysis_identical = Needle3Engine::analyze_conflict(&f3, &dup_same, false, true);
    assert!(analysis_identical.exact_sha256_match);
    assert_eq!(analysis_identical.recommended_decision, ConflictDecision::Skip);

    let different_file = dir.join("completely_different.rs");
    fs::write(
        &different_file,
        b"struct DatabaseConnectionPool { url: String, max_conns: usize }",
    )
    .unwrap();
    let analysis_diff = Needle3Engine::analyze_conflict(&f3, &different_file, false, true);
    assert!(!analysis_diff.exact_sha256_match);
    assert_eq!(
        analysis_diff.recommended_decision,
        ConflictDecision::KeepBothWithSuffix
    );
}

#[test]
fn test_large_ai_agent_and_script_security_gate() {
    let tmp = tempdir().unwrap();
    let ws = tmp.path();

    // 1. Safe read-only script
    let safe_script = "Get-ChildItem -LiteralPath '.' | Format-Table";
    let audit_safe = audit_script_security(safe_script, ws, true, true);
    assert_eq!(audit_safe.overall_risk, SecurityRiskLevel::LowSafe);
    assert!(!audit_safe.blocked_by_policy);

    // 2. Critical recursive forced delete
    let dangerous_script = "Remove-Item -Path './*' -Recurse -Force";
    let audit_crit = audit_script_security(dangerous_script, ws, true, true);
    assert_eq!(audit_crit.overall_risk, SecurityRiskLevel::CriticalDanger);
    assert!(!audit_crit.findings.is_empty());

    // 3. Outside workspace access blocked by policy
    let outside_script = "Get-ChildItem C:\\Windows\\System32";
    let audit_out = audit_script_security(outside_script, ws, true, true);
    assert!(audit_out.touches_outside_workspace);
    assert!(audit_out.blocked_by_policy);

    // 4. End-to-end Script Generation into Pending Review Gate
    let cfg = AppConfig::default();
    let mut agent = LargeAiAgent::default();
    agent.prompt_input = "현재 폴더의 확장자별 통계를 보여줘".to_string();
    agent.request_script_generation(&cfg.ai, ws, ws, &[], &[], true);
    assert!(agent.pending_review.is_some());
    let rev = agent.pending_review.as_ref().unwrap();
    assert_eq!(rev.audit.overall_risk, SecurityRiskLevel::LowSafe);
}

#[test]
fn test_tty_ansi_parser_and_session_management() {
    let spans = parse_ansi_spans(
        "\x1b[32mSUCCESS:\x1b[0m Build finished",
        egui::Color32::WHITE,
    );
    assert_eq!(spans.len(), 2);
    assert_eq!(spans[0].text, "SUCCESS:");
    assert_eq!(spans[1].text, " Build finished");

    let tmp = tempdir().unwrap();
    let sample_file = tmp.path().join("tty_test_한글파일.txt");
    fs::write(&sample_file, "hello tty").unwrap();

    let mut tty = TtyManager::new(tmp.path().to_path_buf());
    assert_eq!(tty.sessions.len(), 1);
    tty.open_new_session_in_dir(tmp.path().to_path_buf());
    assert_eq!(tty.sessions.len(), 2);

    // Execute 'dir' in the active session and wait for completion
    let session = tty.active_session_mut();
    let initial_lines = session.lines.len();
    session.execute_command("dir");
    for _ in 0..100 {
        session.poll_output();
        if !session.is_running {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(session.lines.len() > initial_lines + 1);
    let combined_out: String = session
        .lines
        .iter()
        .flat_map(|l| l.spans.iter().map(|s| s.text.as_str()))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(combined_out.contains("tty_test_한글파일.txt"));
}

#[test]
fn test_i18n_and_theme_presets() {
    for &lang in Language::all() {
        let tr = I18n::new(lang);
        assert!(!tr.app_title().is_empty());
        assert!(!tr.fn_preview().is_empty());
        assert!(!tr.needle3_auto_organize().is_empty());
    }
    let presets = ThemeColors::presets();
    assert!(presets.len() >= 5);
}

#[test]
fn test_quick_look_preview_modes_and_selection_sync() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();

    let txt_file = root.join("doc.txt");
    let pdf_file = root.join("sample.pdf");
    let media_file = root.join("clip.mp4");
    fs::write(&txt_file, "Quick Look Text Line 1\nLine 2").unwrap();
    fs::write(&pdf_file, b"%PDF-1.7 (Hello PDF Preview World)").unwrap();
    fs::write(&media_file, b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42isom").unwrap();

    let entries = read_directory_entries(root, SortSpec::default(), "", false).unwrap();
    let ctx = egui::Context::default();
    let mut preview = QuickLookPreview::default();

    let txt_entry = entries.iter().find(|e| e.name == "doc.txt").unwrap();
    preview.toggle(&ctx, Some(txt_entry));
    assert!(preview.open);
    assert!(matches!(preview.content, PreviewContent::TextOrCode { .. }));

    // Simulate navigating with Arrow keys or Mouse Click to PDF file -> preview automatically updates
    let pdf_entry = entries.iter().find(|e| e.name == "sample.pdf").unwrap();
    preview.sync_with_selection(&ctx, Some(pdf_entry));
    assert!(matches!(preview.content, PreviewContent::PdfDocument { .. }));

    // Simulate navigating to Media (MP4) file -> preview automatically updates to Media player
    let media_entry = entries.iter().find(|e| e.name == "clip.mp4").unwrap();
    preview.sync_with_selection(&ctx, Some(media_entry));
    assert!(matches!(preview.content, PreviewContent::Media { .. }));
}

#[test]
fn test_material_app_icon_generation() {
    let icon_data = ai_file_manager::icon::build_app_icon_data();
    assert_eq!(icon_data.width, 64);
    assert_eq!(icon_data.height, 64);
    assert_eq!(icon_data.rgba.len(), 64 * 64 * 4);

    let assets_dir = std::path::Path::new("assets");
    ai_file_manager::icon::save_app_icon_assets(assets_dir).unwrap();
    assert!(assets_dir.join("app_icon.png").exists());
    assert!(assets_dir.join("app_icon.ico").exists());
}

#[test]
fn test_builtin_templates_and_rule_classification() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();

    // 3. Verify built-in templates cover all scenarios
    assert!(builtin_organize_templates().len() >= 5);
    assert!(builtin_rename_templates().len() >= 6);
    assert!(builtin_conflict_templates().len() >= 4);
    assert!(builtin_agent_prompt_templates().len() >= 6);

    // 4. Test rule classification across all scenario conditions + built-in templates
    let f_invoice = dir.join("2026_세금계산서_invoice.pdf");
    let f_screenshot = dir.join("스크린샷_2026-10-21.png");
    let f_code = dir.join("engine_runtime.rs");
    let f_dup = dir.join("2026_세금계산서_invoice (1).pdf");
    fs::write(&f_invoice, b"%PDF-1.7 tax invoice").unwrap();
    fs::write(&f_screenshot, b"png_data").unwrap();
    fs::write(&f_code, b"pub struct Engine;").unwrap();
    fs::write(&f_dup, b"%PDF-1.7 tax invoice").unwrap();
    // Two files no template keyword matches; they go through the file-kind rule.
    fs::write(dir.join("sample_tiny.gguf"), b"GGUF\x03\x00\x00\x00").unwrap();
    fs::write(dir.join("weights_0001.bin"), [0u8; 16]).unwrap();

    let entries = read_directory_entries(dir, SortSpec::default(), "", false).unwrap();
    let mut needle3 = Needle3Engine::default();

    // Test every built-in organize template
    for tpl_idx in 0..builtin_organize_templates().len() {
        needle3.organize_strategy = OrganizeStrategy::TemplateRules;
        needle3.active_organize_template_idx = tpl_idx;
        needle3.generate_organize_plan(dir, &entries, true);
        assert_eq!(needle3.organize_proposals.len(), 6);
        // Every result is rule-based and says which rule matched.
        for p in &needle3.organize_proposals {
            assert!(p.reason.contains("규칙:"), "{}: {}", p.file_name, p.reason);
            assert!(!p.reason.contains("신경망"), "{}", p.reason);
        }
    }

    // Standard template: keyword rule for the screenshot, extension rule for the code file.
    needle3.active_organize_template_idx = 0;
    needle3.generate_organize_plan(dir, &entries, true);
    let find = |name: &str| {
        needle3
            .organize_proposals
            .iter()
            .find(|p| p.file_name == name)
            .unwrap()
            .clone()
    };
    let shot = find("스크린샷_2026-10-21.png");
    assert_eq!(shot.target_subfolder, "Media/Screenshots");
    assert!(shot.reason.contains("'스크린샷'"), "{}", shot.reason);
    let code = find("engine_runtime.rs");
    assert_eq!(code.target_subfolder, "Source_Code");
    assert!(code.reason.contains("확장자 .rs"), "{}", code.reason);

    // Test SemanticTaggedClean rename mode from built-in rename templates
    needle3.rename_mode = SmartRenameMode::SemanticTaggedClean;
    needle3.generate_rename_plan(&entries, true);
    assert!(needle3
        .rename_proposals
        .iter()
        .any(|p| p.proposed_name.starts_with("[Finance]_") || p.proposed_name.starts_with("[Screenshot]_")));

    // The date + tag template adds a real keyword tag after the date, not a fixed marker.
    needle3.rename_mode = SmartRenameMode::DateTaggedClean;
    needle3.rename_custom_prefix.clear();
    needle3.generate_rename_plan(&entries, true);
    assert!(!needle3.rename_proposals.is_empty());
    for p in &needle3.rename_proposals {
        let name = &p.proposed_name;
        let date_ok = name.len() > 12
            && name.as_bytes()[4] == b'-'
            && name.as_bytes()[7] == b'-'
            && &name[10..12] == "_[";
        assert!(date_ok, "{}", name);
        assert!(!name.contains("Needle3"), "{}", name);
    }
    assert!(needle3
        .rename_proposals
        .iter()
        .any(|p| p.proposed_name.contains("_[Finance]_")
            || p.proposed_name.contains("_[Screenshot]_")));

    // Test folder conflict scanner and built-in conflict templates
    needle3.scan_folder_for_conflicts(&entries, true);
    assert!(!needle3.pending_conflicts.is_empty());
    for c_idx in 0..builtin_conflict_templates().len() {
        needle3.apply_conflict_template(c_idx, true);
    }
}

#[test]
fn test_explorer_ui_and_menubar_customization() {
    use ai_file_manager::config::{BuiltInMenuSection, CustomMenuCommandType, CustomMenuEntry};

    let mut cfg = AppConfig::default();

    // 1. Default Explorer UI settings: borderless icon buttons with labels hidden (shown via tooltip)
    assert!(!cfg.layout.show_button_labels);
    assert!(cfg.layout.borderless_buttons);

    // 2. Standard File Explorer menu sections are present and customizable
    assert_eq!(cfg.menubar.sections.len(), 8);
    assert_eq!(cfg.menubar.sections[0].section, BuiltInMenuSection::File);
    assert_eq!(cfg.menubar.sections[1].section, BuiltInMenuSection::Edit);
    assert_eq!(cfg.menubar.sections[2].section, BuiltInMenuSection::View);
    assert!(cfg.menubar.sections[0].visible);
    assert!(cfg.menubar.sections[1].visible);
    assert!(cfg.menubar.sections[2].visible);

    // 3. Every toolbar action has valid label and tooltip description in Korean and English
    for item in &cfg.menubar.toolbar_items {
        assert!(!item.action.label(true).is_empty());
        assert!(!item.action.label(false).is_empty());
        assert!(!item.action.description(true).is_empty());
        assert!(!item.action.description(false).is_empty());
    }

    // 4. Customize: hide Tools menu, toggle button labels ON, add a custom menu/toolbar item
    let initial_custom_len = cfg.menubar.custom_entries.len();
    cfg.menubar.sections[3].visible = false;
    cfg.layout.show_button_labels = true;
    cfg.menubar.custom_entries.push(CustomMenuEntry {
        id: "custom-git-status".to_string(),
        label: "Git Status".to_string(),
        tooltip: "Run git status in integrated TTY".to_string(),
        show_in_menubar: true,
        show_in_toolbar: true,
        command: CustomMenuCommandType::ShellCommand("git status".to_string()),
    });
    let second_action = cfg.menubar.toolbar_items[1].action;
    cfg.menubar.toolbar_items.swap(0, 1);

    // Round-trip JSON serialization
    let json = serde_json::to_string_pretty(&cfg).unwrap();
    let restored: AppConfig = serde_json::from_str(&json).unwrap();
    assert!(!restored.menubar.sections[3].visible);
    assert!(restored.layout.show_button_labels);
    assert_eq!(restored.menubar.custom_entries.len(), initial_custom_len + 1);
    assert_eq!(
        restored.menubar.custom_entries.last().unwrap().label,
        "Git Status"
    );
    assert_eq!(restored.menubar.toolbar_items[0].action, second_action);
}


#[test]
fn test_download_catalog_pins_and_safe_model_paths() {
    use ai_file_manager::ai_runtime::catalog_lightweight_models;
    use ai_file_manager::model_download::{normalize_file_name, require_https, validate_file_name};

    let catalog = catalog_lightweight_models();
    assert!(!catalog.is_empty());
    for spec in &catalog {
        validate_file_name(spec.file_name).unwrap();
        // The UI compares catalog names with names on disk; both must already be NFC.
        assert_eq!(
            normalize_file_name(spec.file_name).unwrap(),
            spec.file_name,
            "{} file name is not normalized",
            spec.id
        );
        require_https(spec.download_url).unwrap();
        assert!(
            !spec.download_url.contains("/resolve/main/"),
            "{} must be pinned to a commit",
            spec.id
        );
        assert!(spec.download_url.ends_with(spec.file_name));
        assert!(spec.file_name.ends_with(".gguf"), "{}", spec.id);
        assert_eq!(spec.format, "GGUF");
        assert!(spec.expected_size > 0, "{} has no pinned size", spec.id);
        assert_eq!(spec.expected_sha256.len(), 64, "{}", spec.id);
        assert!(spec
            .expected_sha256
            .chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
    }

    let tmp = tempdir().unwrap();
    let rt = AiModelRuntimeManager::new(tmp.path().join("models"));
    assert!(rt.model_file_path("../escape.gguf").is_err());
    assert!(rt.model_file_path("..\\escape.gguf").is_err());
    assert!(rt.model_file_path("C:\\escape.gguf").is_err());
    assert!(rt.model_file_path("CON.gguf").is_err());
    let ok = rt.model_file_path("model.gguf").unwrap();
    assert!(ok.is_absolute());
    assert_eq!(
        ok.parent().unwrap(),
        dunce::canonicalize(&rt.models_dir).unwrap()
    );

    // A file with the wrong size is not reported as downloaded.
    let smol = catalog.iter().find(|m| m.id == "smollm2-135m-q4").unwrap();
    let path = rt.model_file_path(smol.file_name).unwrap();
    fs::write(&path, b"GGUF not the real model").unwrap();
    assert!(!rt.is_model_installed(smol));
}

/// Downloads the real 105 MB SmolLM2 file from its pinned URL and checks size + SHA-256.
/// Network-dependent, so it only runs with `cargo test -- --ignored`.
#[test]
#[ignore]
fn test_real_pinned_download_smollm2() {
    use ai_file_manager::ai_runtime::catalog_lightweight_models;
    use ai_file_manager::model_download::{download_verified, DownloadProgress};
    use std::sync::atomic::{AtomicBool, AtomicU64};

    let catalog = catalog_lightweight_models();
    let spec = catalog.iter().find(|m| m.id == "smollm2-135m-q4").unwrap();
    let tmp = tempdir().unwrap();
    let target = tmp.path().join(spec.file_name);
    let (done, total, cancel) = (AtomicU64::new(0), AtomicU64::new(0), AtomicBool::new(false));
    let noop = || {};
    let path = download_verified(
        spec.download_url,
        &target,
        spec.expected_file(),
        &DownloadProgress {
            downloaded_bytes: &done,
            total_bytes: &total,
            cancel_flag: &cancel,
            on_chunk: &noop,
        },
    )
    .unwrap();
    assert_eq!(fs::metadata(path).unwrap().len(), spec.expected_size);
}

fn temp_files_in(dir: &std::path::Path) -> usize {
    fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(ai_file_manager::model_download::TEMP_PREFIX)
        })
        .count()
}

/// Drives the real download thread body (`run_download_job`, which `start_model_download`
/// spawns) with a fetch function that panics halfway through writing the temp file.
#[test]
fn test_download_thread_panic_still_finishes_task() {
    use ai_file_manager::ai_runtime::{catalog_lightweight_models, run_download_job};
    use ai_file_manager::model_download::write_file_via_temp;
    use std::io::Write;

    let tmp = tempdir().unwrap();
    let mut rt = AiModelRuntimeManager::new(tmp.path().join("models"));
    let catalog = catalog_lightweight_models();
    let spec = &catalog[0];
    let target = rt.model_file_path(spec.file_name).unwrap();
    let job = rt.begin_download(spec, target.clone(), None);
    let finished = std::sync::Arc::clone(&rt.active_download.as_ref().unwrap().finished);

    let joined = std::thread::spawn(move || {
        run_download_job(job, |_url, target, _expected, progress| {
            write_file_via_temp(target, |f| {
                f.write_all(b"partial model bytes").unwrap();
                (progress.on_chunk)();
                panic!("simulated crash in the download thread");
            })
        })
    })
    .join();
    assert!(joined.is_err());
    assert!(finished.load(std::sync::atomic::Ordering::Acquire));

    rt.poll_download(false);
    assert!(rt.active_download.is_none(), "UI must not stay stuck");
    let banner = rt.status_banner.clone().unwrap_or_default();
    assert!(banner.contains("crashed"), "{}", banner);
    assert!(!target.exists());
    assert_eq!(temp_files_in(&rt.models_dir), 0, "temp file left behind");
}

#[test]
fn test_download_job_success_reports_verified_without_activation() {
    use ai_file_manager::ai_runtime::{catalog_lightweight_models, run_download_job};
    use ai_file_manager::model_download::write_bytes_via_temp;

    let tmp = tempdir().unwrap();
    let mut rt = AiModelRuntimeManager::new(tmp.path().join("models"));
    let catalog = catalog_lightweight_models();
    let spec = &catalog[0];
    let target = rt.model_file_path(spec.file_name).unwrap();
    let job = rt.begin_download(spec, target.clone(), None);
    std::thread::spawn(move || {
        run_download_job(job, |_url, target, _expected, _progress| {
            write_bytes_via_temp(target, b"GGUF\x03\x00\x00\x00")
        })
    })
    .join()
    .unwrap();
    rt.poll_download(true);
    assert!(rt.active_download.is_none());
    let banner = rt.status_banner.clone().unwrap_or_default();
    assert!(banner.contains("검증 완료"), "{}", banner);
    assert!(target.exists());
}

#[test]
fn test_stale_temp_cleanup_skips_while_downloading() {
    use ai_file_manager::ai_runtime::catalog_lightweight_models;
    use ai_file_manager::model_download::{TEMP_PREFIX, TEMP_SUFFIX};

    let tmp = tempdir().unwrap();
    let models = tmp.path().join("models");
    fs::create_dir_all(&models).unwrap();
    let stale = models.join(format!("{}crash{}", TEMP_PREFIX, TEMP_SUFFIX));
    fs::write(&stale, b"left by a crash").unwrap();
    fs::File::options()
        .write(true)
        .open(&stale)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600))
        .unwrap();

    let mut rt = AiModelRuntimeManager::new(models.clone());
    let catalog = catalog_lightweight_models();
    let job = rt.begin_download(&catalog[0], models.join(catalog[0].file_name), None);
    assert_eq!(rt.cleanup_stale_downloads(), 0, "a download is in progress");
    assert!(stale.exists());

    drop(job);
    rt.active_download = None;
    assert_eq!(rt.cleanup_stale_downloads(), 1);
    assert!(!stale.exists());
}

#[test]
fn test_is_model_installed_does_not_touch_disk_layout() {
    let tmp = tempdir().unwrap();
    let models = tmp.path().join("not-created-yet");
    let rt = AiModelRuntimeManager::new(models.clone());
    let catalog = ai_file_manager::ai_runtime::catalog_lightweight_models();
    for spec in &catalog {
        assert!(!rt.is_model_installed(spec));
    }
    assert!(
        !models.exists(),
        "a per-frame check must not create directories"
    );

    // Results are cached until invalidated. A sparse file of the pinned size counts as
    // downloaded (the SHA-256 is checked while downloading).
    let smol = catalog.iter().find(|m| m.id == "smollm2-135m-q4").unwrap();
    fs::create_dir_all(&models).unwrap();
    fs::File::create(models.join(smol.file_name))
        .unwrap()
        .set_len(smol.expected_size)
        .unwrap();
    assert!(!rt.is_model_installed(smol), "cached answer expected");
    rt.invalidate_install_cache();
    assert!(rt.is_model_installed(smol));
}

#[cfg(unix)]
#[test]
fn test_symlinked_model_file_is_not_installed() {
    let tmp = tempdir().unwrap();
    let models = tmp.path().join("models");
    fs::create_dir_all(&models).unwrap();
    let catalog = ai_file_manager::ai_runtime::catalog_lightweight_models();
    let smol = catalog.iter().find(|m| m.id == "smollm2-135m-q4").unwrap();
    let outside = tmp.path().join("outside.gguf");
    fs::File::create(&outside)
        .unwrap()
        .set_len(smol.expected_size)
        .unwrap();
    std::os::unix::fs::symlink(&outside, models.join(smol.file_name)).unwrap();
    let rt = AiModelRuntimeManager::new(models);
    assert!(!rt.is_model_installed(smol));
}

#[cfg(unix)]
#[test]
fn test_download_job_replaces_preplanted_hardlink() {
    use ai_file_manager::ai_runtime::run_download_job;
    use ai_file_manager::model_download::write_bytes_via_temp;
    use std::os::unix::fs::MetadataExt;

    let tmp = tempdir().unwrap();
    let models = tmp.path().join("models");
    fs::create_dir_all(&models).unwrap();
    let victim = tmp.path().join("victim.txt");
    fs::write(&victim, b"do not touch").unwrap();
    let catalog = ai_file_manager::ai_runtime::catalog_lightweight_models();
    let spec = &catalog[0];
    let target = models.join(spec.file_name);
    fs::hard_link(&victim, &target).unwrap();

    let mut rt = AiModelRuntimeManager::new(models.clone());
    let path = rt.model_file_path(spec.file_name).unwrap();
    let job = rt.begin_download(spec, path, None);
    std::thread::spawn(move || {
        run_download_job(job, |_url, target, _expected, _progress| {
            write_bytes_via_temp(target, b"GGUF new model")
        })
    })
    .join()
    .unwrap();
    rt.poll_download(false);
    assert!(rt.active_download.is_none());
    assert_eq!(fs::read(&victim).unwrap(), b"do not touch");
    let meta = fs::symlink_metadata(&target).unwrap();
    assert!(meta.file_type().is_file());
    assert_eq!(meta.nlink(), 1);
    assert_eq!(fs::read(&target).unwrap(), b"GGUF new model");
    assert_eq!(temp_files_in(&models), 0);
}

#[test]
fn test_legacy_config_with_needle3_fields_loads_and_keeps_settings() {
    use ai_file_manager::config::LargeAiProviderType;

    let mut cfg = AppConfig::default();
    cfg.language = Language::English;
    cfg.layout.show_button_labels = !cfg.layout.show_button_labels;
    let show_labels = cfg.layout.show_button_labels;
    cfg.theme.name = "Legacy Custom Theme".to_string();
    cfg.theme.bg_primary = [1, 2, 3];
    let mut value = serde_json::to_value(&cfg).unwrap();
    // `ai` exactly as written by the previous release, minus `temperature` (older file).
    value["ai"] = serde_json::json!({
        "needle3_enabled": false,
        "needle3_mode": "HybridEnsemble",
        "needle3_weights_path": "models/needle3-mini-q4.onnx",
        "needle3_confidence_threshold": 0.8,
        "needle3_auto_conflict_check": false,
        "large_ai_enabled": true,
        "large_ai_provider": "LocalOllama",
        "endpoint_url": "http://localhost:11434",
        "api_key": "",
        "model_name": "qwen2.5-coder:7b",
        "require_script_review": true,
        "block_outside_workspace": false
    });
    let json = serde_json::to_string_pretty(&value).unwrap();

    let restored: AppConfig = serde_json::from_str(&json).expect("legacy config must load");
    assert_eq!(restored.language, Language::English);
    assert_eq!(restored.layout.show_button_labels, show_labels);
    assert_eq!(restored.theme.name, "Legacy Custom Theme");
    assert_eq!(restored.theme.bg_primary, [1, 2, 3]);
    assert!(!restored.ai.local_ai_enabled);
    assert!((restored.ai.local_ai_confidence_threshold - 0.8).abs() < f32::EPSILON);
    assert!(!restored.ai.local_ai_auto_conflict_check);
    assert_eq!(
        restored.ai.large_ai_provider,
        LargeAiProviderType::LocalOllama
    );
    assert!(!restored.ai.block_outside_workspace);
    assert!((restored.ai.temperature - AppConfig::default().ai.temperature).abs() < f32::EPSILON);

    // Saved again, only the new names remain.
    let saved = serde_json::to_string(&restored).unwrap();
    assert!(!saved.contains("needle3"), "{}", saved);
    assert!(saved.contains("local_ai_enabled"));
}

/// An AI config whose scripts go to an OpenAI-compatible server at `base`.
fn script_connection_config(base: &str, consent: bool) -> AiConfig {
    use ai_file_manager::ai_connection::AiFeature;
    use ai_file_manager::config::{ConnectionPreset, FeatureRoute};

    let mut ai = AppConfig::default().ai;
    let id = ai.add_connection(ConnectionPreset::Custom);
    let conn = ai.connection_mut(&id).unwrap();
    conn.base_url = base.to_string();
    conn.model = "m-1".to_string();
    conn.timeout_secs = 5;
    ai.set_route(AiFeature::Script, FeatureRoute::External(id.clone()));
    if consent {
        let origin = ai.connection(&id).unwrap().origin();
        assert!(ai.grant_consent(&id, AiFeature::Script, &origin));
    }
    ai
}

/// A server that answers every request with `body` (status 200) and counts them.
fn counting_server(body: &'static str) -> (String, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let count = std::sync::Arc::new(AtomicUsize::new(0));
    let seen = count.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            seen.fetch_add(1, Ordering::SeqCst);
            let mut reader = BufReader::new(stream);
            let mut len = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap_or(0);
                }
                if line == "\r\n" {
                    break;
                }
            }
            let mut buf = vec![0u8; len];
            let _ = reader.read_exact(&mut buf);
            let mut stream = reader.into_inner();
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
        }
    });
    (base, count)
}

#[test]
fn test_external_ai_failure_does_not_fall_back_to_rule_template() {
    let tmp = tempdir().unwrap();
    // Nothing listens on the discard port, so the request fails fast.
    let ai_cfg = script_connection_config("http://127.0.0.1:9/v1", true);
    let mut agent = LargeAiAgent::default();
    agent.prompt_input = "Move all PDFs into a Documents folder".to_string();
    agent.request_script_generation(&ai_cfg, tmp.path(), tmp.path(), &[], &[], false);
    assert!(agent.is_busy(), "the request runs in the background");
    agent.wait(&ai_cfg, false, std::time::Duration::from_secs(20));
    assert!(
        agent.pending_review.is_none(),
        "must not produce a script on failure"
    );
    let msg = agent.status_message.clone().unwrap_or_default();
    assert!(msg.contains("failed"), "{}", msg);
    assert!(agent.can_retry, "a failure offers 'try again'");

    // There is no built-in script model: Local is an error, not the rule template.
    let mut ai_cfg = AppConfig::default().ai;
    ai_cfg.set_route(
        ai_file_manager::ai_connection::AiFeature::Script,
        ai_file_manager::config::FeatureRoute::Local,
    );
    let mut agent = LargeAiAgent::default();
    agent.prompt_input = "Move all PDFs into a Documents folder".to_string();
    agent.request_script_generation(&ai_cfg, tmp.path(), tmp.path(), &[], &[], false);
    assert!(agent.pending_review.is_none());
    assert!(agent.can_retry);

    // The rule template script runs only when explicitly selected, and says so.
    let ai_cfg = AppConfig::default().ai;
    let mut agent = LargeAiAgent::default();
    agent.prompt_input = "Move all PDFs into a Documents folder".to_string();
    agent.request_script_generation(&ai_cfg, tmp.path(), tmp.path(), &[], &[], true);
    let review = agent.pending_review.expect("rule template script expected");
    assert_eq!(review.provider_used, "Rule template script");
    assert!(review.explanation.starts_with("[규칙 템플릿]"));
}

#[test]
fn test_external_ai_error_text_never_shows_api_key() {
    const SECRET: &str = "sk-TESTSECRET-0123456789";
    let tmp = tempdir().unwrap();
    // The transport error echoes this URL, which carries the key twice.
    let mut ai_cfg = script_connection_config(
        &format!("http://127.0.0.1:9/v1?key={0}&token={0}", SECRET),
        true,
    );
    *ai_cfg.script_key_mut() = SECRET.into();
    let mut agent = LargeAiAgent::default();
    agent.prompt_input = "List files".to_string();
    agent.request_script_generation(&ai_cfg, tmp.path(), tmp.path(), &[], &[], false);
    agent.wait(&ai_cfg, false, std::time::Duration::from_secs(20));
    let msg = agent.status_message.unwrap_or_default();
    assert!(msg.contains("failed"), "{}", msg);
    assert!(
        msg.contains("127.0.0.1"),
        "error detail should stay: {}",
        msg
    );
    assert!(!msg.contains(SECRET), "key leaked: {}", msg);
}

#[test]
fn test_nothing_is_sent_before_consent() {
    use std::sync::atomic::Ordering;

    let tmp = tempdir().unwrap();
    let (base, count) = counting_server(
        r#"{"choices":[{"message":{"role":"assistant","content":"```powershell\n# list\nGet-ChildItem\n```"}}]}"#,
    );
    // A server on this computer is never asked about; the test server stands in for an
    // external one.
    let _external = ai_file_manager::ai_connection::treat_as_external_for_tests("127.0.0.1");
    let mut ai_cfg = script_connection_config(&base, false);
    let mut agent = LargeAiAgent::default();
    agent.prompt_input = "List files".to_string();
    agent.request_script_generation(&ai_cfg, tmp.path(), tmp.path(), &[], &[], true);
    let ask = agent.pending_consent.clone().expect("consent asked first");
    assert_eq!(ask.origin, base.trim_end_matches("/v1"));
    assert!(!agent.is_busy());
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(count.load(Ordering::SeqCst), 0, "sent before consent");

    // Declining sends nothing.
    assert!(!agent.answer_consent(&mut ai_cfg, false, true));
    assert!(agent.pending_consent.is_none());
    agent.request_script_generation(&ai_cfg, tmp.path(), tmp.path(), &[], &[], true);
    assert!(agent.pending_consent.is_some());
    assert_eq!(count.load(Ordering::SeqCst), 0, "sent after a no");

    // After agreeing, the script comes from the server and goes to review.
    assert!(agent.answer_consent(&mut ai_cfg, true, true));
    assert!(agent.save_requested);
    agent.request_script_generation(&ai_cfg, tmp.path(), tmp.path(), &[], &[], true);
    agent.wait(&ai_cfg, true, std::time::Duration::from_secs(20));
    assert_eq!(count.load(Ordering::SeqCst), 1);
    let review = agent.pending_review.take().expect("script for review");
    assert_eq!(review.script_code, "# list\nGet-ChildItem");
    assert!(
        review.provider_used.contains("m-1"),
        "{}",
        review.provider_used
    );

    // Taking consent back stops sending again.
    ai_cfg.revoke_consent(&ask.connection_id, ask.feature);
    agent.request_script_generation(&ai_cfg, tmp.path(), tmp.path(), &[], &[], true);
    assert!(agent.pending_consent.is_some());
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[test]
fn test_an_address_without_a_scheme_is_reported_before_consent() {
    use std::sync::atomic::Ordering;

    let tmp = tempdir().unwrap();
    let (base, count) = counting_server(r#"{"choices":[]}"#);
    // Without `http://`, `127.0.0.1:<port>/v1` does not parse as a URL and
    // `localhost:8080/v1` parses with the scheme `localhost`; to the app neither is on
    // this computer, so consent would be asked.
    let bare = base.trim_start_matches("http://").to_string();
    // Consent cannot be recorded for such an address (it has no origin), so the
    // question would come back forever.
    for addr in [bare, "localhost:8080/v1".to_string()] {
        let ai_cfg = script_connection_config(&addr, false);
        for is_ko in [true, false] {
            let mut agent = LargeAiAgent::default();
            agent.prompt_input = "List files".to_string();
            agent.request_script_generation(&ai_cfg, tmp.path(), tmp.path(), &[], &[], is_ko);
            assert!(
                agent.pending_consent.is_none(),
                "{} asked for consent",
                addr
            );
            assert!(!agent.is_busy());
            assert!(agent.pending_review.is_none());
            let msg = agent.status_message.clone().unwrap_or_default();
            let want = if is_ko {
                "http:// 또는 https://로 시작해야"
            } else {
                "must start with http:// or https://"
            };
            assert!(msg.contains(want), "{}", msg);
        }
    }
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(count.load(Ordering::SeqCst), 0);
}

#[test]
fn test_a_changed_address_asks_for_consent_again() {
    use ai_file_manager::ai_connection::AiFeature;

    let tmp = tempdir().unwrap();
    // Nothing is sent in this test: every request stops at the consent question.
    let mut ai_cfg = script_connection_config("https://llm.example.invalid/v1", false);
    let mut agent = LargeAiAgent::default();
    agent.prompt_input = "List files".to_string();
    let ask_again = |agent: &mut LargeAiAgent, ai_cfg: &AiConfig| {
        agent.request_script_generation(ai_cfg, tmp.path(), tmp.path(), &[], &[], false);
        assert!(!agent.is_busy());
        agent.pending_consent.clone().expect("asked")
    };
    let ask = ask_again(&mut agent, &ai_cfg);
    assert_eq!(ask.origin, "https://llm.example.invalid:443");
    let id = ask.connection_id.clone();

    // The address moves while the question is open (same host, http instead of
    // https); the user agrees in the panel: nothing is recorded, they are asked again.
    for moved in [
        "http://llm.example.invalid/v1",
        "http://llm.example.invalid:8080/v1",
        "https://other.example.invalid/v1",
    ] {
        ai_cfg.connection_mut(&id).unwrap().base_url = moved.to_string();
        agent.save_requested = false;
        assert!(agent.answer_consent(&mut ai_cfg, true, false), "sent again");
        assert!(!agent.save_requested, "{}", moved);
        assert!(
            ai_cfg.connection(&id).unwrap().consent.is_empty(),
            "{}",
            moved
        );
        let ask = ask_again(&mut agent, &ai_cfg);
        assert_eq!(ask.origin, ai_cfg.connection(&id).unwrap().origin());
    }

    // Agreed for the current address, then the port changes: asked again. Another
    // path on the same origin keeps the consent.
    assert!(agent.answer_consent(&mut ai_cfg, true, false));
    assert!(agent.save_requested);
    let conn = ai_cfg.connection_mut(&id).unwrap();
    assert!(conn.has_consent(AiFeature::Script));
    conn.base_url = "https://other.example.invalid:443/api/v1".into();
    assert!(conn.has_consent(AiFeature::Script), "same origin");
    conn.base_url = "https://other.example.invalid:8443/v1".into();
    let ask = ask_again(&mut agent, &ai_cfg);
    assert_eq!(ask.origin, "https://other.example.invalid:8443");
}

#[test]
fn test_a_server_on_this_computer_is_used_without_a_consent_question() {
    use std::sync::atomic::Ordering;

    let tmp = tempdir().unwrap();
    let (base, count) = counting_server(
        r#"{"choices":[{"message":{"role":"assistant","content":"Get-ChildItem"}}]}"#,
    );
    let ai_cfg = script_connection_config(&base, false);
    let mut agent = LargeAiAgent::default();
    agent.prompt_input = "List files".to_string();
    agent.request_script_generation(&ai_cfg, tmp.path(), tmp.path(), &[], &[], false);
    assert!(agent.pending_consent.is_none());
    agent.wait(&ai_cfg, false, std::time::Duration::from_secs(20));
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert!(agent.pending_review.is_some());
}

#[test]
fn test_only_the_first_connection_takes_over_scripts() {
    use ai_file_manager::ai_connection::AiFeature;
    use ai_file_manager::ai_settings::add_connection;
    use ai_file_manager::config::{ConnectionPreset, FeatureRoute};

    let mut app = AppConfig::default();
    assert_eq!(app.ai.routes.script, FeatureRoute::Off);
    let notice = add_connection(&mut app, ConnectionPreset::Ollama, false).expect("notice");
    let cfg = &app.ai;
    let first = cfg.connections[0].id.clone();
    assert_eq!(cfg.routes.script, FeatureRoute::External(first.clone()));
    assert!(notice.contains(&cfg.connections[0].name), "{}", notice);
    let ko = {
        let mut c = AppConfig::default();
        add_connection(&mut c, ConnectionPreset::Ollama, true).unwrap()
    };
    assert!(ko.contains("스크립트"), "{}", ko);

    // A second connection changes nothing and says nothing.
    assert_eq!(
        add_connection(&mut app, ConnectionPreset::OpenAi, false),
        None
    );
    assert_eq!(app.ai.routes.script, FeatureRoute::External(first));

    // Scripts were turned off on purpose while a connection exists: left off.
    app.ai.set_route(AiFeature::Script, FeatureRoute::Off);
    assert_eq!(
        add_connection(&mut app, ConnectionPreset::LmStudio, false),
        None
    );
    assert_eq!(app.ai.routes.script, FeatureRoute::Off);
}

#[test]
fn test_config_with_both_old_and_new_ai_field_names_loads() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("config.json");
    let defaults = AppConfig::default();
    let cfg = AppConfig {
        language: Language::English,
        ai: AiConfig {
            local_ai_enabled: false,
            local_ai_confidence_threshold: 0.9,
            ..defaults.ai.clone()
        },
        ..defaults
    };
    let mut json: serde_json::Value = serde_json::to_value(&cfg).unwrap();
    // A file written by a mixed/old build: old names next to the new ones.
    let ai = json["ai"].as_object_mut().unwrap();
    ai.insert("needle3_enabled".into(), serde_json::json!(true));
    ai.insert(
        "needle3_confidence_threshold".into(),
        serde_json::json!(0.1),
    );
    ai.insert(
        "needle3_auto_conflict_check".into(),
        serde_json::json!(false),
    );
    ai.remove("local_ai_auto_conflict_check");
    fs::write(&path, serde_json::to_string_pretty(&json).unwrap()).unwrap();

    let loaded = AppConfig::load_from(&path);
    assert_eq!(loaded.language, Language::English, "settings were reset");
    assert!(!loaded.ai.local_ai_enabled, "new field must win");
    assert_eq!(loaded.ai.local_ai_confidence_threshold, 0.9);
    // Only the old name is present for this one, so it is used.
    assert!(!loaded.ai.local_ai_auto_conflict_check);
    assert!(
        !tmp.path().join("config.json.bak").exists(),
        "a valid file must not be backed up"
    );
}

#[test]
fn test_unparseable_config_is_backed_up_before_defaults() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("config.json");

    // Missing file: defaults, no backup.
    let _ = AppConfig::load_from(&path);
    assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 0);

    // Broken file: defaults, original copied byte for byte, original left in place.
    let broken = br#"{"language":"English","ai":{"temperature":"hot"}"#;
    fs::write(&path, broken).unwrap();
    let cfg = AppConfig::load_from(&path);
    assert_eq!(cfg.language, AppConfig::default().language);
    let bak = tmp.path().join("config.json.bak");
    assert_eq!(fs::read(&bak).unwrap(), broken);
    assert_eq!(fs::read(&path).unwrap(), broken);

    // The next save overwrites config.json but the backup survives.
    cfg.save_to(&path).unwrap();
    assert_eq!(fs::read(&bak).unwrap(), broken);

    // A second failure never overwrites the first backup.
    let broken2 = b"not json at all";
    fs::write(&path, broken2).unwrap();
    let _ = AppConfig::load_from(&path);
    assert_eq!(fs::read(&bak).unwrap(), broken);
    let extra: Vec<_> = fs::read_dir(tmp.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("config.json.") && n.ends_with(".bak") && n != "config.json.bak")
        .collect();
    assert_eq!(extra.len(), 1, "{:?}", extra);
    assert_eq!(fs::read(tmp.path().join(&extra[0])).unwrap(), broken2);
}

fn config_backups(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("config.json.") && n.ends_with(".bak"))
        .collect();
    names.sort();
    names
}

#[test]
fn test_same_broken_config_is_backed_up_only_once() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("config.json");
    let broken = b"{ broken";
    fs::write(&path, broken).unwrap();
    for _ in 0..5 {
        let cfg = AppConfig::load_from(&path);
        assert!(cfg.save_blocked_reason().is_none());
    }
    let expected = vec!["config.json.bak".to_string()];
    assert_eq!(config_backups(tmp.path()), expected);
    let bak = fs::read(tmp.path().join("config.json.bak")).unwrap();
    assert_eq!(bak, broken);
}

#[test]
fn test_config_backups_are_capped_and_first_is_kept() {
    use ai_file_manager::config::MAX_TIMESTAMPED_CONFIG_BACKUPS;

    let tmp = tempdir().unwrap();
    let path = tmp.path().join("config.json");
    let total = MAX_TIMESTAMPED_CONFIG_BACKUPS + 4;
    for i in 0..total {
        fs::write(&path, format!("broken #{}", i)).unwrap();
        let _ = AppConfig::load_from(&path);
    }
    let backups = config_backups(tmp.path());
    let kept = MAX_TIMESTAMPED_CONFIG_BACKUPS + 1;
    assert_eq!(backups.len(), kept, "{:?}", backups);
    // The first backup is never pruned.
    assert_eq!(
        fs::read_to_string(tmp.path().join("config.json.bak")).unwrap(),
        "broken #0"
    );
    // The newest broken file is among the kept backups; the oldest stamped ones are gone.
    let contents: Vec<String> = backups
        .iter()
        .map(|n| fs::read_to_string(tmp.path().join(n)).unwrap())
        .collect();
    let newest = format!("broken #{}", total - 1);
    assert!(contents.contains(&newest), "{:?}", contents);
    let pruned = "broken #1".to_string();
    assert!(!contents.contains(&pruned), "{:?}", contents);
}

#[test]
fn test_concurrent_loads_never_delete_each_others_backup() {
    use std::sync::{Arc, Barrier};

    let broken: &[u8] = b"{ broken config shared by two app instances";
    for round in 0..300 {
        let tmp = tempdir().unwrap();
        let path = tmp.path().join("config.json");
        fs::write(&path, broken).unwrap();

        let barrier = Arc::new(Barrier::new(2));
        let handles: Vec<_> = (0..2)
            .map(|_| {
                let barrier = Arc::clone(&barrier);
                let path = path.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    AppConfig::load_from(&path)
                })
            })
            .collect();
        let configs: Vec<AppConfig> = handles.into_iter().map(|h| h.join().unwrap()).collect();

        // Loading never touches the original.
        assert_eq!(fs::read(&path).unwrap(), broken, "round {}", round);
        let has_backup = || {
            config_backups(tmp.path())
                .iter()
                .any(|n| fs::read(tmp.path().join(n)).unwrap() == broken)
        };
        for cfg in &configs {
            if cfg.save_blocked_reason().is_none() {
                // An instance that may save must leave a full backup behind.
                assert!(
                    has_backup(),
                    "round {}: {:?}",
                    round,
                    config_backups(tmp.path())
                );
                cfg.save_to(&path).unwrap();
                assert!(has_backup(), "round {}", round);
            } else {
                assert!(cfg.save_to(&path).is_err(), "round {}", round);
            }
        }
    }
}

#[test]
fn test_config_save_replaces_file_atomically() {
    let tmp = tempdir().unwrap();
    let path = tmp.path().join("config.json");
    fs::write(&path, b"{ \"old\": true }").unwrap();

    let cfg = AppConfig {
        language: Language::English,
        ..AppConfig::default()
    };
    cfg.save_to(&path).unwrap();
    let saved = AppConfig::load_from(&path);
    assert_eq!(saved.language, Language::English);
    // Only the config is left: no temporary file stays next to it.
    let names: Vec<String> = fs::read_dir(tmp.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["config.json".to_string()]);

    // If the replace step fails, the old file is untouched and the temp file is gone.
    // (A directory in the way makes the rename fail on every platform.)
    let blocked = tmp.path().join("blocked.json");
    fs::create_dir(&blocked).unwrap();
    fs::write(blocked.join("keep.txt"), b"user data").unwrap();
    assert!(cfg.save_to(&blocked).is_err());
    assert_eq!(fs::read(blocked.join("keep.txt")).unwrap(), b"user data");
    let leftovers: Vec<_> = fs::read_dir(tmp.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "{:?}", leftovers);
}

#[test]
fn test_config_save_keeps_read_only_file_and_symlink() {
    let tmp = tempdir().unwrap();
    let cfg = AppConfig::default();

    // A read-only config is not replaced, as a plain write would not have replaced it.
    let ro = tmp.path().join("ro.json");
    fs::write(&ro, b"{ \"mine\": 1 }").unwrap();
    let mut perms = fs::metadata(&ro).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&ro, perms).unwrap();
    let err = cfg.save_to(&ro).unwrap_err();
    assert!(err.contains("read-only"), "{}", err);
    assert_eq!(fs::read(&ro).unwrap(), b"{ \"mine\": 1 }");

    // A symlinked config (e.g. from a dotfiles repo) stays a link; its target is updated.
    #[cfg(unix)]
    {
        let real = tmp.path().join("real.json");
        fs::write(&real, b"{}").unwrap();
        let link = tmp.path().join("config.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        cfg.save_to(&link).unwrap();
        let meta = fs::symlink_metadata(&link).unwrap();
        assert!(meta.file_type().is_symlink());
        assert!(fs::read_to_string(&real).unwrap().contains("\"language\""));
    }
}

#[test]
fn test_config_is_not_overwritten_when_backup_fails() {
    let tmp = tempdir().unwrap();
    // `config.json` is a directory: it exists but cannot be read, so it cannot be backed up.
    let path = tmp.path().join("config.json");
    fs::create_dir(&path).unwrap();
    fs::write(path.join("keep.txt"), b"user data").unwrap();

    let cfg = AppConfig::load_from(&path);
    assert!(cfg.save_blocked_reason().is_some());
    assert!(cfg.save_to(&path).is_err());
    assert!(path.is_dir());
    assert_eq!(fs::read(path.join("keep.txt")).unwrap(), b"user data");
    assert!(config_backups(tmp.path()).is_empty());

    // Saving somewhere else is still allowed.
    let other = tmp.path().join("other.json");
    cfg.save_to(&other).unwrap();
    assert!(other.is_file());

    // The guard itself: a blocked path keeps its bytes even when it is a writable file.
    let file = tmp.path().join("settings.json");
    fs::write(&file, b"{ user's broken but only copy").unwrap();
    let blocked = AppConfig {
        save_blocked_for: Some(file.clone()),
        ..AppConfig::default()
    };
    let err = blocked.save_to(&file).unwrap_err();
    assert!(err.contains("not overwriting"), "{}", err);
    assert_eq!(fs::read(&file).unwrap(), b"{ user's broken but only copy");
}

#[test]
fn test_user_visible_ai_text_makes_no_inflated_claims() {
    use ai_file_manager::ai_runtime::catalog_lightweight_models;
    use ai_file_manager::config::{BuiltInMenuSection, ToolbarActionKind};

    let mut texts: Vec<String> = Vec::new();
    for is_ko in [true, false] {
        for s in [
            OrganizeStrategy::TemplateRules,
            OrganizeStrategy::ByFileCategory,
            OrganizeStrategy::ByModifiedYearMonth,
            OrganizeStrategy::ByProjectPrefix,
        ] {
            texts.push(s.label(is_ko).to_string());
        }
        for m in [
            SmartRenameMode::AutoClean,
            SmartRenameMode::DatePrefixedClean,
            SmartRenameMode::SemanticTaggedClean,
            SmartRenameMode::DateTaggedClean,
            SmartRenameMode::SnakeCase,
            SmartRenameMode::KebabCase,
            SmartRenameMode::TitleCase,
            SmartRenameMode::SequentialNumbered,
        ] {
            texts.push(m.label(is_ko).to_string());
        }
        for kind in ToolbarActionKind::all() {
            texts.push(kind.label(is_ko).to_string());
            texts.push(kind.description(is_ko).to_string());
        }
        texts.push(BuiltInMenuSection::AiAgents.label(is_ko).to_string());
        texts.push(BuiltInMenuSection::AiAgents.description(is_ko).to_string());
    }
    for t in builtin_organize_templates() {
        texts.extend([t.name_ko, t.name_en, t.desc_ko, t.desc_en].map(String::from));
    }
    for t in builtin_rename_templates() {
        texts.extend([t.name_ko, t.name_en, t.desc_ko, t.desc_en, t.prefix].map(String::from));
    }
    for t in builtin_conflict_templates() {
        texts.extend([t.name_ko, t.name_en, t.desc_ko, t.desc_en].map(String::from));
    }
    for m in catalog_lightweight_models() {
        texts.extend([m.tier_label_ko, m.tier_label_en, m.desc_ko, m.desc_en].map(String::from));
    }
    for lang in Language::all() {
        let i18n = I18n::new(*lang);
        texts.extend(
            [
                i18n.needle3_title(),
                i18n.needle3_auto_organize(),
                i18n.needle3_smart_rename(),
                i18n.needle3_conflict_resolver(),
            ]
            .map(String::from),
        );
    }

    let banned = [
        "Needle3",
        "신경망",
        "Neural",
        "neural",
        "Int8",
        "앙상블",
        "Ensemble",
        "0ms",
        "초고속",
        "Ultra-fast",
        "Embedded",
        "내장 AI",
        "시맨틱",
        "Semantic",
        "의사결정",
        "지능형",
        "실행할 수 있는",
    ];
    for text in &texts {
        for word in banned {
            assert!(!text.contains(word), "{:?} contains {:?}", text, word);
        }
    }
}
