use crate::ai_agent::LargeAiAgent;
use crate::ai_needle3::Needle3Engine;
use crate::config::{AppConfig, DockPosition, Language, PaneOrientation};
use crate::fs_engine::{
    combine_file_parts, compare_directories, compare_two_files, compute_checksums,
    copy_path_recursive, create_directory, create_empty_or_text_file, delete_path, format_bytes,
    list_available_drives, move_path, pack_to_zip, render_file_icon_badge, search_files_recursive,
    split_file_into_parts, unpack_zip, DirSyncEntry, FileCategory, FileChecksumInfo,
    FileCompareResult, FileEntry, SearchResultItem, SortColumn, SyncStatus,
};
use crate::i18n::I18n;
use crate::image_editor::render_image_context_menu;
use crate::preview::QuickLookPreview;
use crate::tabs_windows::WindowManager;
use crate::theme::{ThemeEngine, ThemeLayoutEditorState};
use crate::tty::TtyManager;
use eframe::egui;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub enum ModalDialog {
    None,
    CreateFolder {
        parent_dir: PathBuf,
        folder_name: String,
    },
    CreateFile {
        parent_dir: PathBuf,
        file_name: String,
        initial_content: String,
    },
    RenameSingle {
        target_path: PathBuf,
        new_name: String,
    },
    ConfirmDelete {
        targets: Vec<PathBuf>,
    },
    ChecksumsView {
        items: Vec<FileChecksumInfo>,
    },
    FileCompareView {
        result: FileCompareResult,
    },
    DirectorySyncView {
        left_dir: PathBuf,
        right_dir: PathBuf,
        entries: Vec<DirSyncEntry>,
    },
    FileSearchModal {
        root_dir: PathBuf,
        name_query: String,
        content_query: String,
        use_regex: bool,
        results: Vec<SearchResultItem>,
    },
    SplitFileModal {
        source_file: PathBuf,
        chunk_kb: u64,
    },
}

#[derive(Debug, Clone)]
enum DeferredPaneAction {
    Navigate(usize, usize, PathBuf),
    OpenPreview(FileEntry),
    OpenPreviewEdit(FileEntry),
    OpenTtyInDir(PathBuf),
    CopyToOpposite(usize, usize),
    MoveToOpposite(usize, usize),
    StartRename(PathBuf, String),
    ConfirmDelete(Vec<PathBuf>),
    PackZip(PathBuf, Vec<PathBuf>),
    UnpackZip(PathBuf, PathBuf),
    ShowChecksums(Vec<PathBuf>),
    SplitFile(PathBuf),
    CombineParts(PathBuf),
    RefreshAll,
    StatusMessage(String),
}

pub struct AiCommanderApp {
    pub config: AppConfig,
    pub window_mgr: WindowManager,
    pub preview: QuickLookPreview,
    pub tty_mgr: TtyManager,
    pub needle3: Needle3Engine,
    pub large_ai: LargeAiAgent,
    pub theme_editor: ThemeLayoutEditorState,
    pub modal: ModalDialog,
    pub available_drives: Vec<PathBuf>,
    pub status_text: String,
    pub fonts_initialized: bool,
}

impl AiCommanderApp {
    pub fn new(initial_dir: PathBuf) -> Self {
        let config = AppConfig::load();
        let show_hidden = config.layout.show_hidden_files;
        let window_mgr = WindowManager::new(initial_dir.clone(), show_hidden);
        let tty_mgr = TtyManager::new(initial_dir);
        let available_drives = list_available_drives();

        Self {
            config,
            window_mgr,
            preview: QuickLookPreview::default(),
            tty_mgr,
            needle3: Needle3Engine::default(),
            large_ai: LargeAiAgent::default(),
            theme_editor: ThemeLayoutEditorState::default(),
            modal: ModalDialog::None,
            available_drives,
            status_text: "Ready — Press [Space] for Quick Look Preview, [F5] Copy, [F6] Move, [F7] Mkdir, [F8] Delete".to_string(),
            fonts_initialized: false,
        }
    }

    pub fn active_dir(&self, win_idx: usize) -> PathBuf {
        self.window_mgr
            .windows
            .get(win_idx)
            .map(|w| w.active_pane().active_tab().current_dir.clone())
            .unwrap_or_else(|| PathBuf::from("."))
    }

    pub fn target_dir(&self, win_idx: usize) -> PathBuf {
        self.window_mgr
            .windows
            .get(win_idx)
            .map(|w| w.target_pane().active_tab().current_dir.clone())
            .unwrap_or_else(|| PathBuf::from("."))
    }

    pub fn selected_entry(&self, win_idx: usize) -> Option<FileEntry> {
        self.window_mgr
            .windows
            .get(win_idx)
            .and_then(|w| w.active_pane().active_tab().selected_entry().cloned())
    }

    /// Executes Copy (F5) or Move (F6) from `win_idx`/`pane_idx` to the opposite pane,
    /// automatically invoking Needle3 Conflict Analysis if destination files already exist!
    pub fn perform_copy_or_move(&mut self, win_idx: usize, is_move: bool) {
        let is_ko = self.config.language == Language::Korean;
        let Some(win) = self.window_mgr.windows.get(win_idx) else {
            return;
        };
        let sources = win.active_pane().active_tab().actionable_paths();
        let dst_dir = win.target_pane().active_tab().current_dir.clone();
        if sources.is_empty() {
            return;
        }

        let mut conflicts = Vec::new();
        let mut completed = 0usize;

        for src in sources {
            let Some(fname) = src.file_name() else {
                continue;
            };
            let dst = dst_dir.join(fname);
            if src == dst {
                continue;
            }
            if dst.exists() && self.config.ai.needle3_auto_conflict_check {
                conflicts.push(Needle3Engine::analyze_conflict(&src, &dst, is_move, is_ko));
            } else {
                let res = if is_move {
                    move_path(&src, &dst)
                } else {
                    copy_path_recursive(&src, &dst).map(|_| ())
                };
                if res.is_ok() {
                    completed += 1;
                }
            }
        }

        if !conflicts.is_empty() {
            self.needle3.pending_conflicts = conflicts;
            self.needle3.open_modal = true;
            self.needle3.active_tab = 2;
        }

        if completed > 0 {
            self.status_text = if is_move {
                format!("Moved {} item(s) to {}", completed, dst_dir.display())
            } else {
                format!("Copied {} item(s) to {}", completed, dst_dir.display())
            };
            self.window_mgr
                .refresh_all_windows(self.config.layout.show_hidden_files);
        }
    }

    fn handle_keyboard_shortcuts(&mut self, ctx: &egui::Context, win_idx: usize) {
        if ctx.wants_keyboard_input() || !matches!(self.modal, ModalDialog::None) {
            return;
        }

        let show_hidden = self.config.layout.show_hidden_files;
        let mut trigger_copy = false;
        let mut trigger_move = false;
        let mut trigger_mkdir = false;
        let mut trigger_delete = false;
        let mut trigger_new_tab = false;
        let mut trigger_new_win = false;
        let mut trigger_toggle_preview = false;
        let mut trigger_open_preview = false;
        let mut trigger_edit_preview = false;

        ctx.input(|i| {
            if i.key_pressed(egui::Key::Space) {
                trigger_toggle_preview = true;
            }
            if i.key_pressed(egui::Key::F3) {
                trigger_open_preview = true;
            }
            if i.key_pressed(egui::Key::F4) {
                trigger_edit_preview = true;
            }
            if i.key_pressed(egui::Key::F5) {
                trigger_copy = true;
            }
            if i.key_pressed(egui::Key::F6) {
                trigger_move = true;
            }
            if i.key_pressed(egui::Key::F7) {
                trigger_mkdir = true;
            }
            if i.key_pressed(egui::Key::F8) || i.key_pressed(egui::Key::Delete) {
                trigger_delete = true;
            }
            if i.modifiers.ctrl && i.key_pressed(egui::Key::T) {
                trigger_new_tab = true;
            }
            if i.modifiers.ctrl && i.key_pressed(egui::Key::N) {
                trigger_new_win = true;
            }

            if let Some(win) = self.window_mgr.windows.get_mut(win_idx) {
                let tab = win.active_pane_mut().active_tab_mut();
                if i.key_pressed(egui::Key::ArrowDown) {
                    tab.move_cursor(1);
                } else if i.key_pressed(egui::Key::ArrowUp) {
                    tab.move_cursor(-1);
                } else if i.key_pressed(egui::Key::PageDown) {
                    tab.move_cursor(12);
                } else if i.key_pressed(egui::Key::PageUp) {
                    tab.move_cursor(-12);
                } else if i.key_pressed(egui::Key::Home) {
                    tab.selected_idx = 0;
                } else if i.key_pressed(egui::Key::End) && !tab.entries.is_empty() {
                    tab.selected_idx = tab.entries.len() - 1;
                } else if i.key_pressed(egui::Key::Insert) {
                    tab.toggle_mark_current();
                } else if i.key_pressed(egui::Key::Backspace) {
                    tab.go_up(show_hidden);
                } else if i.key_pressed(egui::Key::ArrowLeft) {
                    win.active_pane = 0;
                } else if i.key_pressed(egui::Key::ArrowRight) {
                    win.active_pane = 1;
                } else if i.key_pressed(egui::Key::Tab) && !i.modifiers.ctrl {
                    win.active_pane = (win.active_pane + 1) % 2;
                } else if i.key_pressed(egui::Key::Enter) {
                    if let Some(entry) = tab.selected_entry().cloned() {
                        if entry.is_dir {
                            tab.navigate_to(entry.path, show_hidden);
                        } else {
                            trigger_open_preview = true;
                        }
                    }
                }
            }
        });

        if trigger_toggle_preview {
            let sel = self.selected_entry(win_idx);
            self.preview.toggle(ctx, sel.as_ref());
        }
        if trigger_open_preview {
            if let Some(sel) = self.selected_entry(win_idx) {
                self.preview.open = true;
                self.preview.load_entry(ctx, &sel, true);
            }
        }
        if trigger_edit_preview {
            if let Some(sel) = self.selected_entry(win_idx) {
                self.preview.open = true;
                self.preview.load_entry(ctx, &sel, true);
                if let crate::preview::PreviewContent::TextOrCode { is_editing, .. } =
                    &mut self.preview.content
                {
                    *is_editing = true;
                }
            }
        }
        if trigger_copy {
            self.perform_copy_or_move(win_idx, false);
        }
        if trigger_move {
            self.perform_copy_or_move(win_idx, true);
        }
        if trigger_mkdir {
            self.modal = ModalDialog::CreateFolder {
                parent_dir: self.active_dir(win_idx),
                folder_name: "New_Folder".to_string(),
            };
        }
        if trigger_delete {
            if let Some(win) = self.window_mgr.windows.get(win_idx) {
                let targets = win.active_pane().active_tab().actionable_paths();
                if !targets.is_empty() {
                    self.modal = ModalDialog::ConfirmDelete { targets };
                }
            }
        }
        if trigger_new_tab {
            let dir = self.active_dir(win_idx);
            let active_pane = self
                .window_mgr
                .windows
                .get(win_idx)
                .map(|w| w.active_pane)
                .unwrap_or(0);
            self.window_mgr
                .create_tab_in_window(win_idx, active_pane, &dir, show_hidden);
        }
        if trigger_new_win {
            let l_dir = self.active_dir(win_idx);
            let r_dir = self.target_dir(win_idx);
            self.window_mgr.spawn_window(l_dir, r_dir, show_hidden);
        }

        // Always keep Quick Look Preview synchronized with the currently selected file/folder!
        let current_sel = self.selected_entry(win_idx);
        self.preview.sync_with_selection(ctx, current_sel.as_ref());
    }

    fn render_top_menu_and_toolbar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, win_idx: usize) {
        let i18n = I18n::new(self.config.language);
        let is_ko = self.config.language == Language::Korean;
        let show_hidden = self.config.layout.show_hidden_files;

        egui::menu::bar(ui, |ui| {
            crate::icon::draw_material_app_logo(ui, 22.0);
            ui.add_space(4.0);
            let title_resp = ui.add(
                egui::Label::new(
                    egui::RichText::new(i18n.app_title())
                        .strong()
                        .color(ThemeEngine::to_color32(self.config.theme.accent)),
                )
                .sense(egui::Sense::click_and_drag()),
            );
            ThemeEngine::handle_titlebar_drag(ctx, &title_resp);
            ui.separator();

            // 1. File Menu
            ui.menu_button(format!("📁 {}", i18n.menu_file()), |ui| {
                if ui.button(i18n.menu_new_window()).clicked() {
                    let l = self.active_dir(win_idx);
                    let r = self.target_dir(win_idx);
                    self.window_mgr.spawn_window(l, r, show_hidden);
                    ui.close_menu();
                }
                if ui.button(i18n.menu_new_tab()).clicked() {
                    let dir = self.active_dir(win_idx);
                    let p = self.window_mgr.windows[win_idx].active_pane;
                    self.window_mgr
                        .create_tab_in_window(win_idx, p, &dir, show_hidden);
                    ui.close_menu();
                }
                ui.separator();
                if ui
                    .button(if is_ko {
                        "📄 새 텍스트 파일 만들기 (Shift+F4)"
                    } else {
                        "📄 New Text File (Shift+F4)"
                    })
                    .clicked()
                {
                    self.modal = ModalDialog::CreateFile {
                        parent_dir: self.active_dir(win_idx),
                        file_name: "notes.txt".to_string(),
                        initial_content: String::new(),
                    };
                    ui.close_menu();
                }
                if ui.button(i18n.fn_f7_mkdir()).clicked() {
                    self.modal = ModalDialog::CreateFolder {
                        parent_dir: self.active_dir(win_idx),
                        folder_name: "New_Folder".to_string(),
                    };
                    ui.close_menu();
                }
                ui.separator();
                if ui
                    .button(if is_ko {
                        "🔄 전체 새로고침 (F2)"
                    } else {
                        "🔄 Refresh All (F2)"
                    })
                    .clicked()
                {
                    self.window_mgr.refresh_all_windows(show_hidden);
                    ui.close_menu();
                }
            });

            // 2. Commander Tools Menu
            ui.menu_button(format!("🛠 {}", i18n.menu_commander()), |ui| {
                if ui
                    .button(if is_ko {
                        "🔍 파일 및 본문 검색 (Alt+F7)"
                    } else {
                        "🔍 Find Files & Content (Alt+F7)"
                    })
                    .clicked()
                {
                    self.modal = ModalDialog::FileSearchModal {
                        root_dir: self.active_dir(win_idx),
                        name_query: String::new(),
                        content_query: String::new(),
                        use_regex: false,
                        results: Vec::new(),
                    };
                    ui.close_menu();
                }
                if ui
                    .button(if is_ko {
                        "🔄 좌/우 폴더 비교 및 동기화 (Directory Sync)"
                    } else {
                        "🔄 Compare & Sync Left/Right Directories"
                    })
                    .clicked()
                {
                    let left_dir = self.window_mgr.windows[win_idx].panes[0]
                        .active_tab()
                        .current_dir
                        .clone();
                    let right_dir = self.window_mgr.windows[win_idx].panes[1]
                        .active_tab()
                        .current_dir
                        .clone();
                    if let Ok(entries) = compare_directories(&left_dir, &right_dir) {
                        self.modal = ModalDialog::DirectorySyncView {
                            left_dir,
                            right_dir,
                            entries,
                        };
                    }
                    ui.close_menu();
                }
                if ui
                    .button(if is_ko {
                        "⚖ 좌/우 선택된 두 파일 상세 비교 (SHA-256 & Diff)"
                    } else {
                        "⚖ Compare Selected Left & Right File (Diff)"
                    })
                    .clicked()
                {
                    let l_sel = self.window_mgr.windows[win_idx].panes[0]
                        .active_tab()
                        .selected_entry()
                        .cloned();
                    let r_sel = self.window_mgr.windows[win_idx].panes[1]
                        .active_tab()
                        .selected_entry()
                        .cloned();
                    if let (Some(l), Some(r)) = (l_sel, r_sel) {
                        if let Ok(result) = compare_two_files(&l.path, &r.path) {
                            self.modal = ModalDialog::FileCompareView { result };
                        }
                    }
                    ui.close_menu();
                }
                if ui
                    .button(if is_ko {
                        "🔢 SHA-256 / MD5 체크섬 계산"
                    } else {
                        "🔢 Calculate SHA-256 / MD5 Checksums"
                    })
                    .clicked()
                {
                    let paths = self.window_mgr.windows[win_idx]
                        .active_pane()
                        .active_tab()
                        .actionable_paths();
                    let items: Vec<FileChecksumInfo> = paths
                        .iter()
                        .filter_map(|p| compute_checksums(p).ok())
                        .collect();
                    if !items.is_empty() {
                        self.modal = ModalDialog::ChecksumsView { items };
                    }
                    ui.close_menu();
                }
                ui.separator();
                if ui
                    .button(if is_ko {
                        "📦 선택 항목 ZIP 압축 (Alt+F5)"
                    } else {
                        "📦 Pack Selected to ZIP (Alt+F5)"
                    })
                    .clicked()
                {
                    let paths = self.window_mgr.windows[win_idx]
                        .active_pane()
                        .active_tab()
                        .actionable_paths();
                    if !paths.is_empty() {
                        let out_zip = self.active_dir(win_idx).join("archive.zip");
                        if let Ok(cnt) = pack_to_zip(&paths, &out_zip) {
                            self.status_text = format!("Packed {} files into {}", cnt, out_zip.display());
                            self.window_mgr.refresh_all_windows(show_hidden);
                        }
                    }
                    ui.close_menu();
                }
                if ui
                    .button(if is_ko {
                        "✅ 전체 선택 (Ctrl+A / Num+)"
                    } else {
                        "✅ Select All (Ctrl+A)"
                    })
                    .clicked()
                {
                    self.window_mgr.windows[win_idx]
                        .active_pane_mut()
                        .active_tab_mut()
                        .select_all_files();
                    ui.close_menu();
                }
                if ui
                    .button(if is_ko {
                        "🔀 선택 반전 (Num*)"
                    } else {
                        "🔀 Invert Selection (Num*)"
                    })
                    .clicked()
                {
                    self.window_mgr.windows[win_idx]
                        .active_pane_mut()
                        .active_tab_mut()
                        .invert_selection();
                    ui.close_menu();
                }
            });

            // 3. AI Agents Menu (Tier 1 Needle3 + Tier 2 Large LLM)
            ui.menu_button(format!("🧠 {}", i18n.menu_ai_agents()), |ui| {
                ui.label(
                    egui::RichText::new("Tier 1: Needle3 Local Micro-Model")
                        .small()
                        .strong(),
                );
                if ui
                    .button(format!("📂 {}", i18n.needle3_auto_organize()))
                    .clicked()
                {
                    let dir = self.active_dir(win_idx);
                    let entries = self.window_mgr.windows[win_idx]
                        .active_pane()
                        .active_tab()
                        .entries
                        .clone();
                    self.needle3.generate_organize_plan(&dir, &entries, is_ko);
                    self.needle3.open_modal = true;
                    self.needle3.active_tab = 0;
                    ui.close_menu();
                }
                if ui
                    .button(format!("✨ {}", i18n.needle3_smart_rename()))
                    .clicked()
                {
                    let entries = self.window_mgr.windows[win_idx]
                        .active_pane()
                        .active_tab()
                        .entries
                        .clone();
                    self.needle3.generate_rename_plan(&entries, is_ko);
                    self.needle3.open_modal = true;
                    self.needle3.active_tab = 1;
                    ui.close_menu();
                }
                if ui
                    .button(format!("⚖ {}", i18n.needle3_conflict_resolver()))
                    .clicked()
                {
                    self.needle3.open_modal = true;
                    self.needle3.active_tab = 2;
                    ui.close_menu();
                }
                if ui
                    .button(if is_ko {
                        "⚡ 내장 AI 런타임 & 경량 모델 다운로드 허브 (Model Hub)"
                    } else {
                        "⚡ Embedded AI Runtime & Model Download Hub"
                    })
                    .clicked()
                {
                    self.needle3.open_modal = true;
                    self.needle3.active_tab = 3;
                    ui.close_menu();
                }

                ui.separator();
                ui.label(
                    egui::RichText::new("Tier 2: Large AI Agent + Script Security Gate")
                        .small()
                        .strong(),
                );
                if ui
                    .button(if is_ko {
                        "🤖 대형 AI 프롬프트 패널 토글"
                    } else {
                        "🤖 Toggle Large AI Prompt Sidebar"
                    })
                    .clicked()
                {
                    self.config.layout.ai_sidebar_position =
                        match self.config.layout.ai_sidebar_position {
                            DockPosition::Hidden => DockPosition::Right,
                            _ => DockPosition::Hidden,
                        };
                    let _ = self.config.save();
                    ui.close_menu();
                }
                if ui
                    .button(if is_ko {
                        "⚙ 로컬 LLM (Ollama) / AI API 설정"
                    } else {
                        "⚙ Configure Local LLM & Cloud AI API"
                    })
                    .clicked()
                {
                    if self.config.layout.ai_sidebar_position == DockPosition::Hidden {
                        self.config.layout.ai_sidebar_position = DockPosition::Right;
                    }
                    self.large_ai.show_settings_panel = true;
                    ui.close_menu();
                }
            });

            // 4. Built-in Terminal (TTY) Menu
            ui.menu_button(format!("💻 {}", i18n.menu_terminal()), |ui| {
                if ui.button(i18n.tty_new_in_current_dir()).clicked() {
                    let dir = self.active_dir(win_idx);
                    self.tty_mgr.open_new_session_in_dir(dir);
                    if self.config.layout.tty_position == DockPosition::Hidden {
                        self.config.layout.tty_position = DockPosition::Bottom;
                    }
                    ui.close_menu();
                }
                if ui.button(i18n.tty_sync_dir()).clicked() {
                    let dir = self.active_dir(win_idx);
                    self.tty_mgr.active_session_mut().set_cwd(&dir);
                    ui.close_menu();
                }
                if ui
                    .button(if is_ko {
                        "🗔 내장 터미널 표시/숨기기 토글"
                    } else {
                        "🗔 Toggle Built-in TTY Dock"
                    })
                    .clicked()
                {
                    self.config.layout.tty_position = match self.config.layout.tty_position {
                        DockPosition::Hidden => DockPosition::Bottom,
                        _ => DockPosition::Hidden,
                    };
                    let _ = self.config.save();
                    ui.close_menu();
                }
            });

            // 5. Theme & Layout Menu
            ui.menu_button(format!("🎨 {}", i18n.menu_theme_layout()), |ui| {
                if ui
                    .button(if is_ko {
                        "🎨 테마 및 레이아웃 편집 스튜디오 열기..."
                    } else {
                        "🎨 Open Theme & Layout Studio..."
                    })
                    .clicked()
                {
                    self.theme_editor.open = true;
                    ui.close_menu();
                }
                ui.separator();
                for preset in crate::config::ThemeColors::presets() {
                    if ui
                        .selectable_label(self.config.theme.name == preset.name, &preset.name)
                        .clicked()
                    {
                        self.config.theme = preset;
                        ThemeEngine::apply_theme(ctx, &self.config.theme);
                        let _ = self.config.save();
                        ui.close_menu();
                    }
                }
            });

            // 6. Language Menu
            ui.menu_button(format!("🌐 {}", i18n.menu_language()), |ui| {
                for &lang in Language::all() {
                    if ui
                        .selectable_value(&mut self.config.language, lang, lang.display_name())
                        .clicked()
                    {
                        let _ = self.config.save();
                        ui.close_menu();
                    }
                }
            });

            // Interactive Chromeless Titlebar Drag Area
            let drag_w = (ui.available_width() - 96.0).max(20.0);
            let (_, drag_resp) =
                ui.allocate_exact_size(egui::vec2(drag_w, 24.0), egui::Sense::click_and_drag());
            ThemeEngine::handle_titlebar_drag(ctx, &drag_resp);

            // Chromeless Window Controls (Minimize, Maximize/Restore, Close)
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .button(
                        egui::RichText::new("✕").color(egui::Color32::from_rgb(248, 113, 113)),
                    )
                    .on_hover_text(if is_ko { "닫기" } else { "Close" })
                    .clicked()
                {
                    if win_idx == 0 {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    } else if let Some(w) = self.window_mgr.windows.get_mut(win_idx) {
                        w.open = false;
                    }
                }
                let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                if ui
                    .button(if is_max { "❐" } else { "□" })
                    .on_hover_text(if is_ko {
                        "최대화 / 원래 크기로"
                    } else {
                        "Maximize / Restore"
                    })
                    .clicked()
                {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                }
                if ui
                    .button("─")
                    .on_hover_text(if is_ko { "최소화" } else { "Minimize" })
                    .clicked()
                {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }
            });
        });

        // Quick Action Toolbar
        if self.config.layout.show_toolbar {
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if ui.button(format!("👁 {}", i18n.fn_preview())).clicked() {
                    let sel = self.selected_entry(win_idx);
                    self.preview.toggle(ctx, sel.as_ref());
                }
                if ui
                    .button(format!("📂 {}", i18n.needle3_auto_organize()))
                    .clicked()
                {
                    let dir = self.active_dir(win_idx);
                    let entries = self.window_mgr.windows[win_idx]
                        .active_pane()
                        .active_tab()
                        .entries
                        .clone();
                    self.needle3.generate_organize_plan(&dir, &entries, is_ko);
                    self.needle3.open_modal = true;
                    self.needle3.active_tab = 0;
                }
                if ui
                    .button(format!("✨ {}", i18n.needle3_smart_rename()))
                    .clicked()
                {
                    let entries = self.window_mgr.windows[win_idx]
                        .active_pane()
                        .active_tab()
                        .entries
                        .clone();
                    self.needle3.generate_rename_plan(&entries, is_ko);
                    self.needle3.open_modal = true;
                    self.needle3.active_tab = 1;
                }
                if ui.button(format!("💻 {}", i18n.tty_new_in_current_dir())).clicked() {
                    let dir = self.active_dir(win_idx);
                    self.tty_mgr.open_new_session_in_dir(dir);
                    if self.config.layout.tty_position == DockPosition::Hidden {
                        self.config.layout.tty_position = DockPosition::Bottom;
                    }
                }
                if ui.button(format!("🗔 {}", i18n.menu_new_window())).clicked() {
                    let l = self.active_dir(win_idx);
                    let r = self.target_dir(win_idx);
                    self.window_mgr.spawn_window(l, r, show_hidden);
                }
                if ui.button("🔍 Search").clicked() {
                    self.modal = ModalDialog::FileSearchModal {
                        root_dir: self.active_dir(win_idx),
                        name_query: String::new(),
                        content_query: String::new(),
                        use_regex: false,
                        results: Vec::new(),
                    };
                }
                if ui.button("🎨 Theme/Layout").clicked() {
                    self.theme_editor.open = true;
                }
            });
        }
    }

    fn render_bottom_bars(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, win_idx: usize) {
        let i18n = I18n::new(self.config.language);

        if self.config.layout.show_function_key_bar {
            ui.horizontal_wrapped(|ui| {
                let btn_w = (ui.available_width() / 7.2).max(80.0);
                if ui
                    .add_sized([btn_w, 24.0], egui::Button::new(i18n.fn_preview()))
                    .clicked()
                {
                    let sel = self.selected_entry(win_idx);
                    self.preview.toggle(ctx, sel.as_ref());
                }
                if ui
                    .add_sized([btn_w, 24.0], egui::Button::new(i18n.fn_f3_view()))
                    .clicked()
                {
                    if let Some(sel) = self.selected_entry(win_idx) {
                        self.preview.open = true;
                        self.preview.load_entry(ctx, &sel, true);
                    }
                }
                if ui
                    .add_sized([btn_w, 24.0], egui::Button::new(i18n.fn_f4_edit()))
                    .clicked()
                {
                    if let Some(sel) = self.selected_entry(win_idx) {
                        self.preview.open = true;
                        self.preview.load_entry(ctx, &sel, true);
                        if let crate::preview::PreviewContent::TextOrCode { is_editing, .. } =
                            &mut self.preview.content
                        {
                            *is_editing = true;
                        }
                    }
                }
                if ui
                    .add_sized([btn_w, 24.0], egui::Button::new(i18n.fn_f5_copy()))
                    .clicked()
                {
                    self.perform_copy_or_move(win_idx, false);
                }
                if ui
                    .add_sized([btn_w, 24.0], egui::Button::new(i18n.fn_f6_move()))
                    .clicked()
                {
                    self.perform_copy_or_move(win_idx, true);
                }
                if ui
                    .add_sized([btn_w, 24.0], egui::Button::new(i18n.fn_f7_mkdir()))
                    .clicked()
                {
                    self.modal = ModalDialog::CreateFolder {
                        parent_dir: self.active_dir(win_idx),
                        folder_name: "New_Folder".to_string(),
                    };
                }
                if ui
                    .add_sized([btn_w, 24.0], egui::Button::new(i18n.fn_f8_delete()))
                    .clicked()
                {
                    if let Some(win) = self.window_mgr.windows.get(win_idx) {
                        let targets = win.active_pane().active_tab().actionable_paths();
                        if !targets.is_empty() {
                            self.modal = ModalDialog::ConfirmDelete { targets };
                        }
                    }
                }
            });
        }

        if self.config.layout.show_status_bar {
            ui.separator();
            ui.horizontal(|ui| {
                ui.small(&self.status_text);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.small(format!(
                        "Windows: {} | Language: {} | Theme: {}",
                        self.window_mgr.windows.len(),
                        self.config.language.code().to_uppercase(),
                        self.config.theme.name
                    ));
                });
            });
        }
    }

    fn render_commander_panes(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, win_idx: usize) {
        let orientation = self.config.layout.pane_orientation;
        let avail = ui.available_size();

        match orientation {
            PaneOrientation::SinglePane => {
                let active_pane = self.window_mgr.windows[win_idx].active_pane.min(1);
                self.render_single_pane(ui, ctx, win_idx, active_pane);
            }
            PaneOrientation::HorizontalDual => {
                ui.columns(2, |cols| {
                    self.render_single_pane(&mut cols[0], ctx, win_idx, 0);
                    self.render_single_pane(&mut cols[1], ctx, win_idx, 1);
                });
            }
            PaneOrientation::VerticalDual => {
                let half_h = (avail.y * 0.5 - 6.0).max(160.0);
                ui.allocate_ui(egui::vec2(avail.x, half_h), |ui| {
                    self.render_single_pane(ui, ctx, win_idx, 0);
                });
                ui.separator();
                ui.allocate_ui(egui::vec2(avail.x, half_h), |ui| {
                    self.render_single_pane(ui, ctx, win_idx, 1);
                });
            }
            PaneOrientation::TriplePane => {
                ui.columns(3, |cols| {
                    self.render_single_pane(&mut cols[0], ctx, win_idx, 0);
                    self.render_single_pane(&mut cols[1], ctx, win_idx, 1);
                    self.render_single_pane(&mut cols[2], ctx, win_idx, 2);
                });
            }
        }
    }

    fn render_single_pane(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        win_idx: usize,
        pane_idx: usize,
    ) {
        let is_active_pane = self.window_mgr.windows[win_idx].active_pane == pane_idx;
        let accent = ThemeEngine::to_color32(self.config.theme.accent);
        let border_color = if is_active_pane {
            accent
        } else {
            ThemeEngine::to_color32(self.config.theme.border)
        };
        let i18n = I18n::new(self.config.language);
        let is_ko = self.config.language == Language::Korean;
        let show_hidden = self.config.layout.show_hidden_files;

        let mut deferred_actions: Vec<DeferredPaneAction> = Vec::new();
        let total_windows = self.window_mgr.windows.len();
        let window_titles: Vec<(usize, String)> = self
            .window_mgr
            .windows
            .iter()
            .enumerate()
            .map(|(idx, w)| (idx, w.title.clone()))
            .collect();

        let card_radius = (self.config.theme.corner_radius + 3.0).min(16.0);
        let frame = egui::Frame::group(ui.style())
            .fill(ThemeEngine::to_color32(self.config.theme.bg_primary))
            .rounding(egui::Rounding::same(card_radius))
            .stroke(egui::Stroke::new(
                if is_active_pane { 1.6_f32 } else { 0.9_f32 },
                border_color,
            ))
            .inner_margin(egui::Margin::same(10.0));

        frame.show(ui, |ui| {
            // 1. Material Filter Chips — Drive & Bookmark Bar
            if self.config.layout.show_drive_bar {
                ui.horizontal_wrapped(|ui| {
                    for drv in &self.available_drives {
                        let label = drv.to_string_lossy().to_string();
                        if ui.small_button(format!("💾 {}", label)).clicked() {
                            self.window_mgr.windows[win_idx].active_pane = pane_idx;
                            deferred_actions.push(DeferredPaneAction::Navigate(
                                win_idx,
                                pane_idx,
                                drv.clone(),
                            ));
                        }
                    }
                    for bm in &self.config.bookmarks {
                        let name = bm
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("Bookmark");
                        if ui.small_button(format!("★ {}", name)).clicked() {
                            self.window_mgr.windows[win_idx].active_pane = pane_idx;
                            deferred_actions.push(DeferredPaneAction::Navigate(
                                win_idx,
                                pane_idx,
                                bm.clone(),
                            ));
                        }
                    }
                });
                ui.add_space(2.0);
            }

            // 2. Material 3 Multi-Tab Bar with Active Indicator Line & Cross-Window Context Menu
            let mut tab_to_close: Option<usize> = None;
            let mut tab_to_duplicate: Option<PathBuf> = None;
            let mut move_tab_other_pane: Option<usize> = None;
            let mut move_tab_target_win: Option<(usize, usize)> = None;
            let mut detach_tab_new_win: Option<usize> = None;
            let mut create_new_tab = false;
            let mut activate_this_pane = false;

            ui.horizontal_wrapped(|ui| {
                let pane = &mut self.window_mgr.windows[win_idx].panes[pane_idx];
                let num_tabs = pane.tabs.len();
                for (t_idx, tab) in pane.tabs.iter_mut().enumerate() {
                    let is_cur_tab = t_idx == pane.active_tab;
                    let tab_text = if is_cur_tab {
                        egui::RichText::new(format!("📁 {}", tab.title())).strong()
                    } else {
                        egui::RichText::new(tab.title())
                    };
                    let resp = ui.selectable_label(is_cur_tab, tab_text);
                    if is_cur_tab {
                        // Material 3 Active Tab Bottom Indicator Pill
                        let r = resp.rect;
                        ui.painter().hline(
                            (r.left() + 4.0)..=(r.right() - 4.0),
                            r.bottom() - 1.0,
                            egui::Stroke::new(2.4_f32, accent),
                        );
                    }
                    if resp.clicked() {
                        pane.active_tab = t_idx;
                        activate_this_pane = true;
                    }
                    if resp.middle_clicked() && num_tabs > 1 && !tab.locked {
                        tab_to_close = Some(t_idx);
                    }

                    // Tab Right-Click Context Menu (Move Tab between Panes / Windows!)
                    resp.context_menu(|ui| {
                        let other_pane = if pane_idx == 0 { 1 } else { 0 };
                        if ui.button(i18n.move_tab_other_pane()).clicked() {
                            move_tab_other_pane = Some(t_idx);
                            ui.close_menu();
                        }
                        if total_windows > 1 {
                            ui.menu_button(i18n.move_tab_to_window(), |ui| {
                                for (w_i, w_title) in &window_titles {
                                    if *w_i != win_idx && ui.button(w_title).clicked() {
                                        move_tab_target_win = Some((t_idx, *w_i));
                                        ui.close_menu();
                                    }
                                }
                            });
                        }
                        if ui
                            .button(if is_ko {
                                "🗗 이 탭을 새 윈도우로 분리"
                            } else {
                                "🗗 Detach Tab to New Window"
                            })
                            .clicked()
                        {
                            detach_tab_new_win = Some(t_idx);
                            ui.close_menu();
                        }
                        ui.separator();
                        if ui
                            .button(if is_ko { "📑 탭 복제" } else { "📑 Duplicate Tab" })
                            .clicked()
                        {
                            tab_to_duplicate = Some(tab.current_dir.clone());
                            ui.close_menu();
                        }
                        if ui
                            .button(if tab.locked {
                                "🔓 탭 잠금 해제 (Unlock)"
                            } else {
                                "🔒 탭 잠금 (Lock Tab)"
                            })
                            .clicked()
                        {
                            tab.locked = !tab.locked;
                            ui.close_menu();
                        }
                        if num_tabs > 1 && !tab.locked && ui.button("✖ Close Tab").clicked() {
                            tab_to_close = Some(t_idx);
                            ui.close_menu();
                        }
                        let _ = other_pane;
                    });
                }

                if ui.small_button("➕").on_hover_text(i18n.menu_new_tab()).clicked() {
                    create_new_tab = true;
                }
            });

            if let Some(c_idx) = tab_to_close {
                self.window_mgr.windows[win_idx].panes[pane_idx].close_tab(c_idx);
            }
            if let Some(dup_dir) = tab_to_duplicate {
                self.window_mgr
                    .create_tab_in_window(win_idx, pane_idx, &dup_dir, show_hidden);
            }
            if create_new_tab {
                let cur = self.window_mgr.windows[win_idx].panes[pane_idx]
                    .active_tab()
                    .current_dir
                    .clone();
                self.window_mgr
                    .create_tab_in_window(win_idx, pane_idx, &cur, show_hidden);
            }
            if let Some(t_idx) = move_tab_other_pane {
                let other_pane = if pane_idx == 0 { 1 } else { 0 };
                self.window_mgr.move_tab_between_panes(
                    win_idx,
                    pane_idx,
                    t_idx,
                    other_pane,
                    show_hidden,
                );
            }
            if let Some((t_idx, target_win)) = move_tab_target_win {
                self.window_mgr.move_tab_to_window(
                    win_idx,
                    pane_idx,
                    t_idx,
                    target_win,
                    0,
                    show_hidden,
                );
            }
            if let Some(t_idx) = detach_tab_new_win {
                self.window_mgr
                    .detach_tab_to_new_window(win_idx, pane_idx, t_idx, show_hidden);
            }

            // 3. Navigation, Breadcrumbs & Filter Bar
            let tab = self.window_mgr.windows[win_idx].panes[pane_idx].active_tab_mut();
            ui.horizontal(|ui| {
                if ui.small_button("◀").on_hover_text("Back").clicked() {
                    tab.go_back(show_hidden);
                }
                if ui.small_button("▶").on_hover_text("Forward").clicked() {
                    tab.go_forward(show_hidden);
                }
                if ui.small_button("⬆").on_hover_text("Parent Directory").clicked() {
                    tab.go_up(show_hidden);
                }
                let path_resp = ui.add(
                    egui::TextEdit::singleline(&mut tab.path_input)
                        .desired_width((ui.available_width() - 130.0).max(100.0)),
                );
                if path_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    let target = PathBuf::from(tab.path_input.trim());
                    tab.navigate_to(target, show_hidden);
                }
                ui.label("🔍");
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut tab.filter_query)
                            .desired_width(90.0)
                            .hint_text("Filter..."),
                    )
                    .changed()
                {
                    tab.refresh(show_hidden);
                }
            });

            if self.config.layout.show_breadcrumbs {
                let ancestors: Vec<PathBuf> = tab
                    .current_dir
                    .ancestors()
                    .map(|p| p.to_path_buf())
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                ui.horizontal_wrapped(|ui| {
                    for (i, anc) in ancestors.iter().enumerate() {
                        let seg = anc
                            .file_name()
                            .and_then(|n| n.to_str())
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| anc.to_string_lossy().to_string());
                        if ui.small_button(seg).clicked() {
                            deferred_actions.push(DeferredPaneAction::Navigate(
                                win_idx,
                                pane_idx,
                                anc.clone(),
                            ));
                        }
                        if i + 1 < ancestors.len() {
                            ui.small("›");
                        }
                    }
                });
            }

            ui.separator();

            // 4. Sortable Column Headers
            let sort_spec = tab.sort;
            ui.horizontal(|ui| {
                let arrow = |col: SortColumn| -> &'static str {
                    if sort_spec.column == col {
                        if sort_spec.ascending {
                            " ▲"
                        } else {
                            " ▼"
                        }
                    } else {
                        ""
                    }
                };
                if ui
                    .button(format!("{}{}", i18n.col_name(), arrow(SortColumn::Name)))
                    .clicked()
                {
                    tab.toggle_sort(SortColumn::Name, show_hidden);
                }
                if self.config.layout.show_ext_column
                    && ui
                        .button(format!(
                            "{}{}",
                            i18n.col_ext(),
                            arrow(SortColumn::Extension)
                        ))
                        .clicked()
                {
                    tab.toggle_sort(SortColumn::Extension, show_hidden);
                }
                if self.config.layout.show_category_column
                    && ui
                        .button(format!(
                            "{}{}",
                            i18n.col_type(),
                            arrow(SortColumn::Category)
                        ))
                        .clicked()
                {
                    tab.toggle_sort(SortColumn::Category, show_hidden);
                }
                if self.config.layout.show_size_column
                    && ui
                        .button(format!("{}{}", i18n.col_size(), arrow(SortColumn::Size)))
                        .clicked()
                {
                    tab.toggle_sort(SortColumn::Size, show_hidden);
                }
                if self.config.layout.show_date_column
                    && ui
                        .button(format!(
                            "{}{}",
                            i18n.col_date(),
                            arrow(SortColumn::Modified)
                        ))
                        .clicked()
                {
                    tab.toggle_sort(SortColumn::Modified, show_hidden);
                }
            });

            ui.separator();

            // 5. Scrollable File List with Icons, Badges, Selection & Context Menu
            let row_h = self.config.theme.row_height;
            let icon_scale = self.config.theme.icon_scale;
            let show_ext = self.config.layout.show_ext_column;
            let show_cat = self.config.layout.show_category_column;
            let show_size = self.config.layout.show_size_column;
            let show_date = self.config.layout.show_date_column;

            let entries_snapshot = tab.entries.clone();
            let current_selected_idx = tab.selected_idx;
            let current_dir_clone = tab.current_dir.clone();

            egui::ScrollArea::vertical()
                .id_salt(format!("pane_scroll_{}_{}", win_idx, pane_idx))
                .auto_shrink([false, false])
                .show_rows(ui, row_h, entries_snapshot.len(), |ui, row_range| {
                    for idx in row_range {
                        let Some(entry) = entries_snapshot.get(idx) else {
                            continue;
                        };
                        let is_selected = idx == current_selected_idx;
                        let is_marked = tab.marked_paths.contains(&entry.path);

                        ui.horizontal(|ui| {
                            // Mark checkbox (except for "..")
                            if entry.category != FileCategory::ParentDir {
                                let mut marked = is_marked;
                                if ui.checkbox(&mut marked, "").changed() {
                                    if marked {
                                        tab.marked_paths.insert(entry.path.clone());
                                    } else {
                                        tab.marked_paths.remove(&entry.path);
                                    }
                                }
                            } else {
                                ui.add_space(22.0);
                            }

                            // Vector colored File Category Badge + Icon
                            render_file_icon_badge(ui, entry.category, icon_scale);

                            let name_color = if is_marked {
                                egui::Color32::from_rgb(250, 204, 21)
                            } else if entry.is_dir {
                                egui::Color32::from_rgb(125, 211, 252)
                            } else {
                                ThemeEngine::to_color32(self.config.theme.text_primary)
                            };

                            let row_label = format!(
                                "{} {}",
                                entry.category.icon_glyph(),
                                entry.name
                            );
                            let resp = ui.selectable_label(
                                is_selected,
                                egui::RichText::new(row_label).color(name_color),
                            );

                            if resp.clicked() {
                                tab.selected_idx = idx;
                                activate_this_pane = true;
                                // If Quick Look Preview Window is open, clicking immediately updates it!
                                if self.preview.open {
                                    self.preview.load_entry(ctx, entry, false);
                                }
                            }

                            if resp.double_clicked() {
                                activate_this_pane = true;
                                if entry.is_dir {
                                    deferred_actions.push(DeferredPaneAction::Navigate(
                                        win_idx,
                                        pane_idx,
                                        entry.path.clone(),
                                    ));
                                } else {
                                    deferred_actions
                                        .push(DeferredPaneAction::OpenPreview(entry.clone()));
                                }
                            }

                            // Right-Click Context Menu on File / Folder
                            resp.context_menu(|ui| {
                                ui.strong(format!(
                                    "{} {}",
                                    entry.category.icon_glyph(),
                                    entry.name
                                ));
                                ui.separator();

                                if ui.button(format!("👁 {}", i18n.fn_preview())).clicked() {
                                    deferred_actions
                                        .push(DeferredPaneAction::OpenPreview(entry.clone()));
                                    ui.close_menu();
                                }

                                if !entry.is_dir
                                    && matches!(
                                        entry.category,
                                        FileCategory::Text
                                            | FileCategory::Code
                                            | FileCategory::Document
                                    )
                                    && ui.button(format!("✏ {}", i18n.fn_f4_edit())).clicked()
                                {
                                    deferred_actions
                                        .push(DeferredPaneAction::OpenPreviewEdit(entry.clone()));
                                    ui.close_menu();
                                }

                                // Image Quick Edit Menu directly inside the Right-Click Context Menu!
                                if entry.category == FileCategory::Image {
                                    if let Some(edit_res) =
                                        render_image_context_menu(ui, &entry.path, &i18n, is_ko)
                                    {
                                        match edit_res {
                                            Ok(out_path) => {
                                                deferred_actions.push(
                                                    DeferredPaneAction::StatusMessage(format!(
                                                        "✅ Image edited: {}",
                                                        out_path.display()
                                                    )),
                                                );
                                                deferred_actions
                                                    .push(DeferredPaneAction::RefreshAll);
                                            }
                                            Err(err) => {
                                                deferred_actions.push(
                                                    DeferredPaneAction::StatusMessage(format!(
                                                        "❌ Image edit error: {}",
                                                        err
                                                    )),
                                                );
                                            }
                                        }
                                    }
                                }

                                ui.separator();
                                if ui.button(i18n.fn_f5_copy()).clicked() {
                                    tab.selected_idx = idx;
                                    deferred_actions.push(DeferredPaneAction::CopyToOpposite(
                                        win_idx, pane_idx,
                                    ));
                                    ui.close_menu();
                                }
                                if ui.button(i18n.fn_f6_move()).clicked() {
                                    tab.selected_idx = idx;
                                    deferred_actions.push(DeferredPaneAction::MoveToOpposite(
                                        win_idx, pane_idx,
                                    ));
                                    ui.close_menu();
                                }
                                if entry.category != FileCategory::ParentDir
                                    && ui
                                        .button(if is_ko {
                                            "✏ 이름 바꾸기 (Rename)"
                                        } else {
                                            "✏ Rename"
                                        })
                                        .clicked()
                                {
                                    deferred_actions.push(DeferredPaneAction::StartRename(
                                        entry.path.clone(),
                                        entry.name.clone(),
                                    ));
                                    ui.close_menu();
                                }
                                if entry.category != FileCategory::ParentDir
                                    && ui
                                        .button(
                                            egui::RichText::new(i18n.fn_f8_delete())
                                                .color(egui::Color32::from_rgb(248, 113, 113)),
                                        )
                                        .clicked()
                                {
                                    deferred_actions.push(DeferredPaneAction::ConfirmDelete(vec![
                                        entry.path.clone(),
                                    ]));
                                    ui.close_menu();
                                }

                                ui.separator();
                                let tty_dir = if entry.is_dir {
                                    entry.path.clone()
                                } else {
                                    current_dir_clone.clone()
                                };
                                if ui.button(i18n.tty_new_in_current_dir()).clicked() {
                                    deferred_actions
                                        .push(DeferredPaneAction::OpenTtyInDir(tty_dir));
                                    ui.close_menu();
                                }

                                if entry.category != FileCategory::ParentDir {
                                    if ui
                                        .button(if is_ko {
                                            "📦 ZIP으로 압축"
                                        } else {
                                            "📦 Compress to ZIP"
                                        })
                                        .clicked()
                                    {
                                        let zip_out = current_dir_clone
                                            .join(format!("{}.zip", entry.name));
                                        deferred_actions.push(DeferredPaneAction::PackZip(
                                            zip_out,
                                            vec![entry.path.clone()],
                                        ));
                                        ui.close_menu();
                                    }
                                    if entry.extension.eq_ignore_ascii_case("zip")
                                        && ui
                                            .button(if is_ko {
                                                "📂 여기에 ZIP 압축 풀기"
                                            } else {
                                                "📂 Extract ZIP Here"
                                            })
                                            .clicked()
                                    {
                                        let stem = entry
                                            .path
                                            .file_stem()
                                            .and_then(|s| s.to_str())
                                            .unwrap_or("extracted");
                                        let dest = current_dir_clone.join(stem);
                                        deferred_actions.push(DeferredPaneAction::UnpackZip(
                                            entry.path.clone(),
                                            dest,
                                        ));
                                        ui.close_menu();
                                    }
                                    if !entry.is_dir {
                                        if ui
                                            .button("🔢 SHA-256 / MD5 Checksum")
                                            .clicked()
                                        {
                                            deferred_actions.push(
                                                DeferredPaneAction::ShowChecksums(vec![
                                                    entry.path.clone(),
                                                ]),
                                            );
                                            ui.close_menu();
                                        }
                                        if ui
                                            .button(if is_ko {
                                                "✂ 파일 분할 (Split File)"
                                            } else {
                                                "✂ Split File into Parts"
                                            })
                                            .clicked()
                                        {
                                            deferred_actions.push(DeferredPaneAction::SplitFile(
                                                entry.path.clone(),
                                            ));
                                            ui.close_menu();
                                        }
                                        if entry.name.ends_with(".001")
                                            && ui
                                                .button(if is_ko {
                                                    "🔗 분할 파일 합치기 (.001 Combine)"
                                                } else {
                                                    "🔗 Combine Split Parts (.001)"
                                                })
                                                .clicked()
                                        {
                                            deferred_actions.push(
                                                DeferredPaneAction::CombineParts(
                                                    entry.path.clone(),
                                                ),
                                            );
                                            ui.close_menu();
                                        }
                                    }
                                }
                            });

                            // Right-aligned metadata columns
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if show_date && !entry.modified_str.is_empty() {
                                        ui.monospace(
                                            egui::RichText::new(&entry.modified_str)
                                                .small()
                                                .color(ThemeEngine::to_color32(
                                                    self.config.theme.text_secondary,
                                                )),
                                        );
                                        ui.add_space(6.0);
                                    }
                                    if show_size {
                                        ui.monospace(
                                            egui::RichText::new(entry.formatted_size()).small(),
                                        );
                                        ui.add_space(6.0);
                                    }
                                    if show_cat {
                                        ui.colored_label(
                                            entry.category.badge_color(),
                                            egui::RichText::new(entry.category.label(is_ko))
                                                .small(),
                                        );
                                        ui.add_space(6.0);
                                    }
                                    if show_ext && !entry.extension.is_empty() {
                                        ui.small(format!(".{}", entry.extension));
                                    }
                                },
                            );
                        });
                    }
                });

            if activate_this_pane {
                self.window_mgr.windows[win_idx].active_pane = pane_idx;
            }
        });

        // Process Deferred Actions
        for act in deferred_actions {
            match act {
                DeferredPaneAction::Navigate(w, p, target) => {
                    self.window_mgr.windows[w].panes[p]
                        .active_tab_mut()
                        .navigate_to(target, show_hidden);
                }
                DeferredPaneAction::OpenPreview(entry) => {
                    self.preview.open = true;
                    self.preview.load_entry(ctx, &entry, true);
                }
                DeferredPaneAction::OpenPreviewEdit(entry) => {
                    self.preview.open = true;
                    self.preview.load_entry(ctx, &entry, true);
                    if let crate::preview::PreviewContent::TextOrCode { is_editing, .. } =
                        &mut self.preview.content
                    {
                        *is_editing = true;
                    }
                }
                DeferredPaneAction::OpenTtyInDir(dir) => {
                    self.tty_mgr.open_new_session_in_dir(dir);
                    if self.config.layout.tty_position == DockPosition::Hidden {
                        self.config.layout.tty_position = DockPosition::Bottom;
                    }
                }
                DeferredPaneAction::CopyToOpposite(w, p) => {
                    self.window_mgr.windows[w].active_pane = p;
                    self.perform_copy_or_move(w, false);
                }
                DeferredPaneAction::MoveToOpposite(w, p) => {
                    self.window_mgr.windows[w].active_pane = p;
                    self.perform_copy_or_move(w, true);
                }
                DeferredPaneAction::StartRename(path, name) => {
                    self.modal = ModalDialog::RenameSingle {
                        target_path: path,
                        new_name: name,
                    };
                }
                DeferredPaneAction::ConfirmDelete(targets) => {
                    self.modal = ModalDialog::ConfirmDelete { targets };
                }
                DeferredPaneAction::PackZip(out_zip, sources) => {
                    if let Ok(cnt) = pack_to_zip(&sources, &out_zip) {
                        self.status_text = format!("Packed {} files -> {}", cnt, out_zip.display());
                        self.window_mgr.refresh_all_windows(show_hidden);
                    }
                }
                DeferredPaneAction::UnpackZip(zip_file, dest) => {
                    if let Ok(cnt) = unpack_zip(&zip_file, &dest) {
                        self.status_text = format!("Extracted {} files -> {}", cnt, dest.display());
                        self.window_mgr.refresh_all_windows(show_hidden);
                    }
                }
                DeferredPaneAction::ShowChecksums(paths) => {
                    let items: Vec<FileChecksumInfo> = paths
                        .iter()
                        .filter_map(|p| compute_checksums(p).ok())
                        .collect();
                    if !items.is_empty() {
                        self.modal = ModalDialog::ChecksumsView { items };
                    }
                }
                DeferredPaneAction::SplitFile(src) => {
                    self.modal = ModalDialog::SplitFileModal {
                        source_file: src,
                        chunk_kb: 1024,
                    };
                }
                DeferredPaneAction::CombineParts(first_part) => {
                    let out = PathBuf::from(format!(
                        "{}_combined",
                        first_part
                            .to_string_lossy()
                            .trim_end_matches(".001")
                    ));
                    if let Ok(bytes) = combine_file_parts(&first_part, &out) {
                        self.status_text =
                            format!("Combined {} into {}", format_bytes(bytes), out.display());
                        self.window_mgr.refresh_all_windows(show_hidden);
                    }
                }
                DeferredPaneAction::RefreshAll => {
                    self.window_mgr.refresh_all_windows(show_hidden);
                    self.preview.force_reload(ctx);
                }
                DeferredPaneAction::StatusMessage(msg) => {
                    self.status_text = msg;
                }
            }
        }
    }

    fn render_modals(&mut self, ctx: &egui::Context) {
        let is_ko = self.config.language == Language::Korean;
        let show_hidden = self.config.layout.show_hidden_files;
        let mut close_modal = false;
        let mut navigate_to_found: Option<PathBuf> = None;

        match &mut self.modal {
            ModalDialog::None => {}
            ModalDialog::CreateFolder {
                parent_dir,
                folder_name,
            } => {
                egui::Window::new(if is_ko {
                    "📁 새 폴더 만들기 (F7)"
                } else {
                    "📁 Create New Folder (F7)"
                })
                .collapsible(false)
                .resizable(false)
                .show(ctx, |ui| {
                    ui.label(format!("Parent: {}", parent_dir.display()));
                    ui.text_edit_singleline(folder_name);
                    ui.horizontal(|ui| {
                        if ui.button("✅ Create").clicked()
                            || ui.input(|i| i.key_pressed(egui::Key::Enter))
                        {
                            let target = parent_dir.join(folder_name.trim());
                            if create_directory(&target).is_ok() {
                                self.status_text = format!("Created folder {}", target.display());
                                self.window_mgr.refresh_all_windows(show_hidden);
                            }
                            close_modal = true;
                        }
                        if ui.button("✖ Cancel").clicked() {
                            close_modal = true;
                        }
                    });
                });
            }
            ModalDialog::CreateFile {
                parent_dir,
                file_name,
                initial_content,
            } => {
                egui::Window::new(if is_ko {
                    "📄 새 텍스트 파일 만들기"
                } else {
                    "📄 Create New Text File"
                })
                .collapsible(false)
                .show(ctx, |ui| {
                    ui.label(format!("Directory: {}", parent_dir.display()));
                    ui.text_edit_singleline(file_name);
                    ui.add(
                        egui::TextEdit::multiline(initial_content)
                            .code_editor()
                            .desired_rows(6),
                    );
                    ui.horizontal(|ui| {
                        if ui.button("✅ Save").clicked() {
                            let target = parent_dir.join(file_name.trim());
                            if create_empty_or_text_file(&target, initial_content).is_ok() {
                                self.status_text = format!("Created file {}", target.display());
                                self.window_mgr.refresh_all_windows(show_hidden);
                            }
                            close_modal = true;
                        }
                        if ui.button("✖ Cancel").clicked() {
                            close_modal = true;
                        }
                    });
                });
            }
            ModalDialog::RenameSingle {
                target_path,
                new_name,
            } => {
                egui::Window::new(if is_ko {
                    "✏ 이름 바꾸기"
                } else {
                    "✏ Rename Item"
                })
                .collapsible(false)
                .show(ctx, |ui| {
                    ui.text_edit_singleline(new_name);
                    ui.horizontal(|ui| {
                        if ui.button("✅ Rename").clicked()
                            || ui.input(|i| i.key_pressed(egui::Key::Enter))
                        {
                            if let Some(parent) = target_path.parent() {
                                let dst = parent.join(new_name.trim());
                                if move_path(target_path, &dst).is_ok() {
                                    self.window_mgr.refresh_all_windows(show_hidden);
                                }
                            }
                            close_modal = true;
                        }
                        if ui.button("✖ Cancel").clicked() {
                            close_modal = true;
                        }
                    });
                });
            }
            ModalDialog::ConfirmDelete { targets } => {
                egui::Window::new(if is_ko {
                    "🗑 삭제 확인 (F8)"
                } else {
                    "🗑 Confirm Delete (F8)"
                })
                .collapsible(false)
                .show(ctx, |ui| {
                    ui.colored_label(
                        egui::Color32::from_rgb(248, 113, 113),
                        format!("Are you sure you want to delete {} item(s)?", targets.len()),
                    );
                    for t in targets.iter().take(10) {
                        ui.monospace(t.to_string_lossy());
                    }
                    ui.horizontal(|ui| {
                        if ui
                            .button(
                                egui::RichText::new("🗑 Delete Permanently")
                                    .color(egui::Color32::from_rgb(248, 113, 113)),
                            )
                            .clicked()
                        {
                            let mut deleted = 0;
                            for t in targets.iter() {
                                if delete_path(t).is_ok() {
                                    deleted += 1;
                                }
                            }
                            self.status_text = format!("Deleted {} item(s)", deleted);
                            self.window_mgr.refresh_all_windows(show_hidden);
                            close_modal = true;
                        }
                        if ui.button("✖ Cancel").clicked() {
                            close_modal = true;
                        }
                    });
                });
            }
            ModalDialog::ChecksumsView { items } => {
                egui::Window::new("🔢 SHA-256 & MD5 Checksums")
                    .default_size([620.0, 320.0])
                    .show(ctx, |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            for info in items.iter() {
                                egui::Frame::group(ui.style()).show(ui, |ui| {
                                    ui.strong(info.path.to_string_lossy());
                                    ui.label(format!("Size: {}", format_bytes(info.size)));
                                    ui.monospace(format!("SHA-256: {}", info.sha256));
                                    ui.monospace(format!("MD5:     {}", info.md5));
                                });
                            }
                        });
                        if ui.button("Close").clicked() {
                            close_modal = true;
                        }
                    });
            }
            ModalDialog::FileCompareView { result } => {
                egui::Window::new("⚖ File Comparison (SHA-256 & Diff)")
                    .default_size([680.0, 460.0])
                    .show(ctx, |ui| {
                        ui.label(format!("Left:  {} ({})", result.left_path.display(), format_bytes(result.left_size)));
                        ui.label(format!("Right: {} ({})", result.right_path.display(), format_bytes(result.right_size)));
                        if result.identical {
                            ui.colored_label(
                                egui::Color32::from_rgb(52, 211, 153),
                                "✅ Files are 100% IDENTICAL (SHA-256 match)",
                            );
                        } else {
                            ui.colored_label(
                                egui::Color32::from_rgb(248, 113, 113),
                                "⚠ Files are DIFFERENT",
                            );
                            egui::ScrollArea::vertical()
                                .max_height(280.0)
                                .show(ui, |ui| {
                                    for line in &result.diff_lines {
                                        let c = if line.starts_with('-') {
                                            egui::Color32::from_rgb(248, 113, 113)
                                        } else {
                                            egui::Color32::from_rgb(52, 211, 153)
                                        };
                                        ui.colored_label(c, egui::RichText::new(line).monospace());
                                    }
                                });
                        }
                        if ui.button("Close").clicked() {
                            close_modal = true;
                        }
                    });
            }
            ModalDialog::DirectorySyncView {
                left_dir,
                right_dir,
                entries,
            } => {
                egui::Window::new("🔄 Directory Compare & Synchronize")
                    .default_size([740.0, 480.0])
                    .show(ctx, |ui| {
                        ui.label(format!(
                            "Left: {}   <===>   Right: {}",
                            left_dir.display(),
                            right_dir.display()
                        ));
                        if ui
                            .button("✅ Synchronize Selected Items (Left <-> Right)")
                            .clicked()
                        {
                            let mut synced = 0;
                            for e in entries.iter() {
                                if !e.selected_for_sync {
                                    continue;
                                }
                                match e.status {
                                    SyncStatus::OnlyInLeft | SyncStatus::NewerInLeft => {
                                        if let Some(lp) = &e.left_path {
                                            let dst = right_dir.join(&e.file_name);
                                            if copy_path_recursive(lp, &dst).is_ok() {
                                                synced += 1;
                                            }
                                        }
                                    }
                                    SyncStatus::OnlyInRight | SyncStatus::NewerInRight => {
                                        if let Some(rp) = &e.right_path {
                                            let dst = left_dir.join(&e.file_name);
                                            if copy_path_recursive(rp, &dst).is_ok() {
                                                synced += 1;
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                            }
                            self.status_text = format!("Synchronized {} files", synced);
                            self.window_mgr.refresh_all_windows(show_hidden);
                            close_modal = true;
                        }
                        ui.separator();
                        egui::ScrollArea::vertical()
                            .max_height(340.0)
                            .show(ui, |ui| {
                                for item in entries.iter_mut() {
                                    ui.horizontal(|ui| {
                                        ui.checkbox(&mut item.selected_for_sync, "");
                                        ui.monospace(format!("{:<28}", item.file_name));
                                        ui.label(format!("{:?}", item.status));
                                    });
                                }
                            });
                        if ui.button("Close").clicked() {
                            close_modal = true;
                        }
                    });
            }
            ModalDialog::FileSearchModal {
                root_dir,
                name_query,
                content_query,
                use_regex,
                results,
            } => {
                egui::Window::new("🔍 Commander File & Content Search (Alt+F7)")
                    .default_size([720.0, 500.0])
                    .show(ctx, |ui| {
                        ui.label(format!("Root: {}", root_dir.display()));
                        ui.horizontal(|ui| {
                            ui.label("Filename:");
                            ui.text_edit_singleline(name_query);
                            ui.checkbox(use_regex, "Regex");
                        });
                        ui.horizontal(|ui| {
                            ui.label("Content text:");
                            ui.text_edit_singleline(content_query);
                            if ui.button("🔍 Search Now").clicked() {
                                *results = search_files_recursive(
                                    root_dir,
                                    name_query,
                                    content_query,
                                    *use_regex,
                                    250,
                                );
                            }
                        });
                        ui.separator();
                        egui::ScrollArea::vertical()
                            .max_height(320.0)
                            .show(ui, |ui| {
                                for r in results.iter() {
                                    ui.horizontal(|ui| {
                                        if ui.small_button("📂 Go").clicked() {
                                            navigate_to_found = Some(r.path.clone());
                                        }
                                        ui.monospace(r.path.to_string_lossy());
                                        if let Some(line) = &r.matched_line {
                                            ui.small(line);
                                        }
                                    });
                                }
                            });
                        if ui.button("Close").clicked() {
                            close_modal = true;
                        }
                    });
            }
            ModalDialog::SplitFileModal {
                source_file,
                chunk_kb,
            } => {
                egui::Window::new("✂ Split File into Parts")
                    .collapsible(false)
                    .show(ctx, |ui| {
                        ui.label(format!("File: {}", source_file.display()));
                        ui.horizontal(|ui| {
                            ui.label("Chunk Size (KB):");
                            ui.add(egui::DragValue::new(chunk_kb).range(1..=1_048_576));
                        });
                        ui.horizontal(|ui| {
                            if ui.button("✅ Split").clicked() {
                                if let Ok(parts) =
                                    split_file_into_parts(source_file, *chunk_kb * 1024)
                                {
                                    self.status_text = format!("Created {} split parts", parts.len());
                                    self.window_mgr.refresh_all_windows(show_hidden);
                                }
                                close_modal = true;
                            }
                            if ui.button("✖ Cancel").clicked() {
                                close_modal = true;
                            }
                        });
                    });
            }
        }

        if let Some(found_path) = navigate_to_found {
            let dir = if found_path.is_dir() {
                found_path
            } else {
                found_path
                    .parent()
                    .map(|p| p.to_path_buf())
                    .unwrap_or_else(|| PathBuf::from("."))
            };
            self.window_mgr.windows[0]
                .active_pane_mut()
                .active_tab_mut()
                .navigate_to(dir, show_hidden);
            close_modal = true;
        }
        if close_modal {
            self.modal = ModalDialog::None;
        }
    }

    fn render_secondary_windows(&mut self, ctx: &egui::Context) {
        if self.window_mgr.windows.len() <= 1 {
            return;
        }
        let show_hidden = self.config.layout.show_hidden_files;

        for win_idx in 1..self.window_mgr.windows.len() {
            if !self.window_mgr.windows[win_idx].open {
                continue;
            }
            let vp_id = egui::ViewportId::from_hash_of(format!(
                "commander_secondary_win_{}",
                self.window_mgr.windows[win_idx].window_id
            ));
            let title = self.window_mgr.windows[win_idx].title.clone();
            let builder = egui::ViewportBuilder::default()
                .with_title(&title)
                .with_decorations(false)
                .with_inner_size([1150.0, 720.0])
                .with_icon(std::sync::Arc::new(crate::icon::build_app_icon_data()));

            let border_color = ThemeEngine::to_color32(self.config.theme.border);
            ctx.show_viewport_immediate(vp_id, builder, |ctx, _class| {
                if ctx.input(|i| i.viewport().close_requested()) {
                    self.window_mgr.windows[win_idx].open = false;
                }
                self.handle_keyboard_shortcuts(ctx, win_idx);

                egui::TopBottomPanel::top(format!("top_bar_win_{}", win_idx)).show(ctx, |ui| {
                    self.render_top_menu_and_toolbar(ui, ctx, win_idx);
                });
                egui::TopBottomPanel::bottom(format!("bot_bar_win_{}", win_idx)).show(ctx, |ui| {
                    self.render_bottom_bars(ui, ctx, win_idx);
                });
                egui::CentralPanel::default().show(ctx, |ui| {
                    self.render_commander_panes(ui, ctx, win_idx);
                });
                ThemeEngine::render_chromeless_window_frame(ctx, border_color);
            });
        }

        // Clean up closed secondary windows (keep window 0 always)
        let mut idx = self.window_mgr.windows.len();
        while idx > 1 {
            idx -= 1;
            if !self.window_mgr.windows[idx].open {
                self.window_mgr.windows.remove(idx);
            }
        }
        let _ = show_hidden;
    }
}

impl eframe::App for AiCommanderApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.fonts_initialized {
            ThemeEngine::apply_theme(ctx, &self.config.theme);
            self.fonts_initialized = true;
        }

        self.tty_mgr.poll_all(ctx);
        self.handle_keyboard_shortcuts(ctx, 0);

        let i18n = I18n::new(self.config.language);
        let is_ko = self.config.language == Language::Korean;
        let show_hidden = self.config.layout.show_hidden_files;

        // Top Menu & Toolbar
        egui::TopBottomPanel::top("main_top_panel").show(ctx, |ui| {
            self.render_top_menu_and_toolbar(ui, ctx, 0);
        });

        // Bottom Status & Function Key Bar
        egui::TopBottomPanel::bottom("main_bottom_status_bar").show(ctx, |ui| {
            self.render_bottom_bars(ui, ctx, 0);
        });

        // Built-in TTY Terminal Dock (Bottom, Top, or Floating)
        // Uses .exact_height(self.config.layout.tty_height) when docked so the panel never auto-expands
        let active_dir_0 = self.active_dir(0);
        let mut tty_height = self.config.layout.tty_height.clamp(140.0, 520.0);
        match self.config.layout.tty_position {
            DockPosition::Bottom => {
                egui::TopBottomPanel::bottom("tty_bottom_dock")
                    .exact_height(tty_height)
                    .show(ctx, |ui| {
                        self.tty_mgr.render_ui(
                            ui,
                            &active_dir_0,
                            &mut tty_height,
                            true,
                            &i18n,
                            is_ko,
                        );
                    });
            }
            DockPosition::Top => {
                egui::TopBottomPanel::top("tty_top_dock")
                    .exact_height(tty_height)
                    .show(ctx, |ui| {
                        self.tty_mgr.render_ui(
                            ui,
                            &active_dir_0,
                            &mut tty_height,
                            true,
                            &i18n,
                            is_ko,
                        );
                    });
            }
            DockPosition::Floating => {
                let mut open = true;
                egui::Window::new(format!("💻 {}", i18n.menu_terminal()))
                    .open(&mut open)
                    .resizable(true)
                    .default_size([720.0, 340.0])
                    .show(ctx, |ui| {
                        self.tty_mgr.render_ui(
                            ui,
                            &active_dir_0,
                            &mut tty_height,
                            false,
                            &i18n,
                            is_ko,
                        );
                    });
                if !open {
                    self.config.layout.tty_position = DockPosition::Hidden;
                }
            }
            _ => {}
        }
        self.config.layout.tty_height = tty_height;

        // Tier 2 Large AI Agent Prompt Sidebar & Script Security Gate
        if self.config.ai.large_ai_enabled {
            let target_dir_0 = self.target_dir(0);
            let selected_paths = self.window_mgr.windows[0]
                .active_pane()
                .active_tab()
                .actionable_paths();
            let entries_0 = self.window_mgr.windows[0]
                .active_pane()
                .active_tab()
                .entries
                .clone();
            let mut ai_executed = false;

            match self.config.layout.ai_sidebar_position {
                DockPosition::Right => {
                    egui::SidePanel::right("large_ai_right_sidebar")
                        .resizable(true)
                        .default_width(self.config.layout.ai_sidebar_width)
                        .min_width(280.0)
                        .show(ctx, |ui| {
                            ai_executed = self.large_ai.render_panel(
                                ui,
                                &mut self.config.ai,
                                &active_dir_0,
                                &target_dir_0,
                                &selected_paths,
                                &entries_0,
                                &i18n,
                                is_ko,
                            );
                        });
                }
                DockPosition::Left => {
                    egui::SidePanel::left("large_ai_left_sidebar")
                        .resizable(true)
                        .default_width(self.config.layout.ai_sidebar_width)
                        .min_width(280.0)
                        .show(ctx, |ui| {
                            ai_executed = self.large_ai.render_panel(
                                ui,
                                &mut self.config.ai,
                                &active_dir_0,
                                &target_dir_0,
                                &selected_paths,
                                &entries_0,
                                &i18n,
                                is_ko,
                            );
                        });
                }
                DockPosition::Floating => {
                    let mut open = true;
                    egui::Window::new(format!("🤖 {}", i18n.large_ai_panel_title()))
                        .open(&mut open)
                        .resizable(true)
                        .default_size([480.0, 560.0])
                        .show(ctx, |ui| {
                            ai_executed = self.large_ai.render_panel(
                                ui,
                                &mut self.config.ai,
                                &active_dir_0,
                                &target_dir_0,
                                &selected_paths,
                                &entries_0,
                                &i18n,
                                is_ko,
                            );
                        });
                    if !open {
                        self.config.layout.ai_sidebar_position = DockPosition::Hidden;
                    }
                }
                _ => {}
            }

            if ai_executed {
                self.window_mgr.refresh_all_windows(show_hidden);
            }
        }

        // Central Commander Panes
        egui::CentralPanel::default().show(ctx, |ui| {
            self.render_commander_panes(ui, ctx, 0);
        });

        // macOS Finder-Style Quick Look Preview in a separate native OS Window (toggled via Space)
        if self.preview.render_window(ctx, &i18n, is_ko) {
            self.window_mgr.refresh_all_windows(show_hidden);
        }
        if self.preview.pending_cursor_delta != 0 {
            let delta = self.preview.pending_cursor_delta;
            self.preview.pending_cursor_delta = 0;
            if let Some(win) = self.window_mgr.windows.get_mut(0) {
                win.active_pane_mut().active_tab_mut().move_cursor(delta);
            }
            let current_sel = self.selected_entry(0);
            self.preview.sync_with_selection(ctx, current_sel.as_ref());
        }

        // Tier 1 Local AI ("Needle3") Studio Window
        let entries_snapshot = self.window_mgr.windows[0]
            .active_pane()
            .active_tab()
            .entries
            .clone();
        if self.needle3.render_window(
            ctx,
            &active_dir_0,
            &entries_snapshot,
            &mut self.config.ai,
            &i18n,
            is_ko,
        ) {
            self.window_mgr.refresh_all_windows(show_hidden);
        }

        // Live Theme & Layout Editor Studio
        let prev_show_hidden = self.config.layout.show_hidden_files;
        if self.theme_editor.render_window(ctx, &mut self.config)
            && self.config.layout.show_hidden_files != prev_show_hidden
        {
            self.window_mgr
                .refresh_all_windows(self.config.layout.show_hidden_files);
        }

        // Commander Modal Dialogs
        self.render_modals(ctx);

        // Secondary Multi-Window Viewports
        self.render_secondary_windows(ctx);

        // Chromeless Window Outer Border & Edge/Corner Resize Handles
        ThemeEngine::render_chromeless_window_frame(
            ctx,
            ThemeEngine::to_color32(self.config.theme.border),
        );
    }
}
