use ai_file_manager::ai_agent::{audit_script_security, LargeAiAgent, SecurityRiskLevel};
use ai_file_manager::ai_needle3::{
    ConflictDecision, Needle3Engine, OrganizeStrategy, SmartRenameMode,
};
use ai_file_manager::ai_runtime::{
    builtin_agent_prompt_templates, builtin_conflict_templates, builtin_organize_templates,
    builtin_rename_templates, inspect_model_file, AiModelRuntimeManager, Needle3QuantizedModel,
};
use ai_file_manager::config::{AppConfig, Language, ThemeColors};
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
    needle3.organize_strategy = OrganizeStrategy::Needle3Semantic;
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
fn test_embedded_needle3_runtime_and_model_packs() {
    let tmp = tempdir().unwrap();
    let dir = tmp.path();

    // 1. Verify embedded core Int8 model forward pass and N3M binary round-trip
    let core_model = Needle3QuantizedModel::embedded_core_v3_2();
    assert!(core_model.parameter_count() > 1000);
    let n3m_bytes = core_model.to_n3m_bytes().unwrap();
    assert_eq!(&n3m_bytes[0..4], b"N3M\x03");

    let n3m_path = dir.join("needle3_test.n3m");
    fs::write(&n3m_path, &n3m_bytes).unwrap();
    let inspected_n3m = inspect_model_file(&n3m_path).unwrap();
    assert!(inspected_n3m.format.starts_with("N3M"));
    assert!(inspected_n3m.valid);

    let restored = Needle3QuantizedModel::from_n3m_bytes(&n3m_bytes).unwrap();
    assert_eq!(restored.model_id, core_model.model_id);
    assert_eq!(restored.parameter_count(), core_model.parameter_count());

    // 2. Verify GGUF binary header inspection
    let gguf_path = dir.join("sample_tiny.gguf");
    let mut gguf_header = Vec::new();
    gguf_header.extend_from_slice(b"GGUF");
    gguf_header.extend_from_slice(&3u32.to_le_bytes()); // version 3
    gguf_header.extend_from_slice(&48u64.to_le_bytes()); // tensor_count = 48
    gguf_header.extend_from_slice(&12u64.to_le_bytes()); // kv_count = 12
    fs::write(&gguf_path, &gguf_header).unwrap();
    let inspected_gguf = inspect_model_file(&gguf_path).unwrap();
    assert_eq!(inspected_gguf.format, "GGUF v3");
    assert_eq!(inspected_gguf.tensor_count, 48);
    assert!(inspected_gguf.valid);

    // 3. Verify built-in templates cover all scenarios
    assert!(builtin_organize_templates().len() >= 5);
    assert!(builtin_rename_templates().len() >= 6);
    assert!(builtin_conflict_templates().len() >= 4);
    assert!(builtin_agent_prompt_templates().len() >= 6);

    // 4. Test Needle3 classification across all scenario conditions + built-in templates
    let f_invoice = dir.join("2026_세금계산서_invoice.pdf");
    let f_screenshot = dir.join("스크린샷_2026-10-21.png");
    let f_code = dir.join("engine_runtime.rs");
    let f_dup = dir.join("2026_세금계산서_invoice (1).pdf");
    fs::write(&f_invoice, b"%PDF-1.7 tax invoice").unwrap();
    fs::write(&f_screenshot, b"png_data").unwrap();
    fs::write(&f_code, b"pub struct Engine;").unwrap();
    fs::write(&f_dup, b"%PDF-1.7 tax invoice").unwrap();

    let entries = read_directory_entries(dir, SortSpec::default(), "", false).unwrap();
    let mut needle3 = Needle3Engine::default();

    // Test every built-in organize template
    for tpl_idx in 0..builtin_organize_templates().len() {
        needle3.organize_strategy = OrganizeStrategy::Needle3Semantic;
        needle3.active_organize_template_idx = tpl_idx;
        needle3.generate_organize_plan(dir, &entries, true);
        assert_eq!(needle3.organize_proposals.len(), 6);
    }

    // Test SemanticTaggedClean rename mode from built-in rename templates
    needle3.rename_mode = SmartRenameMode::SemanticTaggedClean;
    needle3.generate_rename_plan(&entries, true);
    assert!(needle3
        .rename_proposals
        .iter()
        .any(|p| p.proposed_name.starts_with("[Finance]_") || p.proposed_name.starts_with("[Screenshot]_")));

    // Test folder conflict scanner and built-in conflict templates
    needle3.scan_folder_for_conflicts(&entries, true);
    assert!(!needle3.pending_conflicts.is_empty());
    for c_idx in 0..builtin_conflict_templates().len() {
        needle3.apply_conflict_template(c_idx, true);
    }

    // 5. Test downloading/activating lightweight model pack in AiModelRuntimeManager
    let mut rt = AiModelRuntimeManager::default();
    rt.models_dir = dir.join("models");
    let catalog = ai_file_manager::ai_runtime::catalog_lightweight_models();
    let pro_pack = catalog
        .iter()
        .find(|m| m.id == "needle3-pro-v3.5")
        .unwrap();
    let ctx = egui::Context::default();
    let mut ai_cfg = AppConfig::default().ai;
    rt.start_model_download(pro_pack, &ctx);
    for _ in 0..50 {
        rt.poll_download(&mut ai_cfg, true);
        if rt.active_download.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(rt.is_model_installed(pro_pack));
    assert_eq!(rt.active_needle3_model.model_id, "needle3-pro-v3.5");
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
    use ai_file_manager::model_download::{require_https, validate_file_name};

    for spec in catalog_lightweight_models() {
        validate_file_name(spec.file_name).unwrap();
        if spec.is_remote() {
            require_https(spec.download_url).unwrap();
            assert!(
                !spec.download_url.contains("/resolve/main/"),
                "{} must be pinned to a commit",
                spec.id
            );
            assert!(spec.download_url.ends_with(spec.file_name));
            assert!(spec.expected_size > 0, "{} has no pinned size", spec.id);
            assert_eq!(spec.expected_sha256.len(), 64, "{}", spec.id);
            assert!(spec
                .expected_sha256
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        } else {
            assert!(spec.expected_file().is_none());
        }
    }

    let tmp = tempdir().unwrap();
    let mut rt = AiModelRuntimeManager {
        models_dir: tmp.path().join("models"),
        ..Default::default()
    };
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

    // A remote file with the wrong size is not reported as installed, and activation
    // re-verifies the pinned SHA-256 instead of trusting the file.
    let catalog = catalog_lightweight_models();
    let smol = catalog.iter().find(|m| m.id == "smollm2-135m-q4").unwrap();
    let path = rt.model_file_path(smol.file_name).unwrap();
    fs::write(&path, b"GGUF not the real model").unwrap();
    assert!(!rt.is_model_installed(smol));
    let mut ai_cfg = AppConfig::default().ai;
    let err = rt
        .activate_catalog_model(smol, &mut ai_cfg, false)
        .unwrap_err();
    assert!(err.contains("Size mismatch"), "{}", err);
    assert!(rt.active_gguf_path.is_none());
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
        spec.expected_file().unwrap(),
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

#[test]
fn test_download_thread_panic_still_finishes_task() {
    use ai_file_manager::ai_runtime::{DownloadFinishGuard, DownloadTaskState};
    use std::sync::atomic::{AtomicBool, AtomicU64};
    use std::sync::{Arc, Mutex};

    let finished = Arc::new(AtomicBool::new(false));
    let result_msg = Arc::new(Mutex::new(None));
    let mut rt = AiModelRuntimeManager {
        active_download: Some(DownloadTaskState {
            model_id: "x".to_string(),
            file_name: "x.gguf".to_string(),
            downloaded_bytes: Arc::new(AtomicU64::new(0)),
            total_bytes: Arc::new(AtomicU64::new(0)),
            cancel_flag: Arc::new(AtomicBool::new(false)),
            finished: Arc::clone(&finished),
            result_msg: Arc::clone(&result_msg),
        }),
        ..Default::default()
    };
    let (f, r) = (Arc::clone(&finished), Arc::clone(&result_msg));
    let joined = std::thread::spawn(move || {
        let _guard = DownloadFinishGuard {
            finished: f,
            result_msg: r,
            on_finish: None,
        };
        panic!("simulated crash in the download thread");
    })
    .join();
    assert!(joined.is_err());
    assert!(finished.load(std::sync::atomic::Ordering::Acquire));

    let mut ai_cfg = AppConfig::default().ai;
    rt.poll_download(&mut ai_cfg, false);
    assert!(rt.active_download.is_none(), "UI must not stay stuck");
    let banner = rt.status_banner.clone().unwrap_or_default();
    assert!(banner.contains("crashed"), "{}", banner);
}

#[test]
fn test_is_model_installed_does_not_touch_disk_layout() {
    let tmp = tempdir().unwrap();
    let models = tmp.path().join("not-created-yet");
    let rt = AiModelRuntimeManager {
        models_dir: models.clone(),
        ..Default::default()
    };
    let catalog = ai_file_manager::ai_runtime::catalog_lightweight_models();
    for spec in &catalog {
        if !spec.is_builtin_embedded {
            assert!(!rt.is_model_installed(spec));
        }
    }
    assert!(
        !models.exists(),
        "a per-frame check must not create directories"
    );

    // Results are cached until invalidated.
    let pro = catalog.iter().find(|m| m.id == "needle3-pro-v3.5").unwrap();
    fs::create_dir_all(&models).unwrap();
    fs::write(models.join(pro.file_name), vec![1u8; 128]).unwrap();
    assert!(!rt.is_model_installed(pro), "cached answer expected");
    rt.invalidate_install_cache();
    assert!(rt.is_model_installed(pro));
}

#[cfg(unix)]
#[test]
fn test_symlinked_model_file_is_not_installed() {
    let tmp = tempdir().unwrap();
    let models = tmp.path().join("models");
    fs::create_dir_all(&models).unwrap();
    let outside = tmp.path().join("outside.n3m");
    fs::write(&outside, vec![1u8; 128]).unwrap();
    let catalog = ai_file_manager::ai_runtime::catalog_lightweight_models();
    let pro = catalog.iter().find(|m| m.id == "needle3-pro-v3.5").unwrap();
    std::os::unix::fs::symlink(&outside, models.join(pro.file_name)).unwrap();
    let rt = AiModelRuntimeManager {
        models_dir: models,
        ..Default::default()
    };
    assert!(!rt.is_model_installed(pro));
}

#[cfg(unix)]
#[test]
fn test_builtin_pack_install_replaces_preplanted_hardlink() {
    use std::os::unix::fs::MetadataExt;

    let tmp = tempdir().unwrap();
    let models = tmp.path().join("models");
    fs::create_dir_all(&models).unwrap();
    let victim = tmp.path().join("victim.txt");
    fs::write(&victim, b"do not touch").unwrap();
    let catalog = ai_file_manager::ai_runtime::catalog_lightweight_models();
    let pro = catalog.iter().find(|m| m.id == "needle3-pro-v3.5").unwrap();
    let target = models.join(pro.file_name);
    fs::hard_link(&victim, &target).unwrap();
    fs::hard_link(&victim, models.join(format!("{}.part", pro.file_name))).unwrap();

    let mut rt = AiModelRuntimeManager {
        models_dir: models.clone(),
        ..Default::default()
    };
    let ctx = egui::Context::default();
    let mut ai_cfg = AppConfig::default().ai;
    rt.start_model_download(pro, &ctx);
    for _ in 0..100 {
        rt.poll_download(&mut ai_cfg, false);
        if rt.active_download.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(rt.active_download.is_none());
    assert_eq!(fs::read(&victim).unwrap(), b"do not touch");
    let meta = fs::symlink_metadata(&target).unwrap();
    assert!(meta.file_type().is_file());
    assert_eq!(meta.nlink(), 1);
    assert!(rt.is_model_installed(pro));
    let leftovers = fs::read_dir(&models)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(ai_file_manager::model_download::TEMP_PREFIX)
        })
        .count();
    assert_eq!(leftovers, 0);
}
