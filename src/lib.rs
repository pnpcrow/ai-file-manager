#[cfg(test)]
mod eframe_child_accesskit;
#[cfg(test)]
#[path = "../vendor/eframe-0.29.1-patched/src/native/child_accesskit.rs"]
mod eframe_child_decision;

pub mod action_plan;
pub mod ai_agent;
pub mod ai_connection;
pub mod ai_needle3;
pub mod ai_runtime;
pub mod ai_settings;
pub mod ai_window;
pub mod app;
pub mod archive_extract;
pub mod archive_list;
mod archive_more;
mod audio_decode;
pub mod chrome;
pub mod classify;
pub mod config;
pub mod conflict_auto;
pub mod conflict_resolve;
pub mod design;
pub mod diag;
pub mod drive_space;
pub mod exe_meta;
pub mod exif_info;
pub mod explorer_ui;
pub mod ffmpeg_fetch;
pub mod file_clipboard;
pub mod file_drag;
pub mod folder_scan;
pub mod fonts;
pub mod fs_engine;
pub mod fs_safe;
pub mod gguf;
pub mod i18n;
pub mod icon;
pub mod image_editor;
pub mod instance;
pub mod llm;
pub mod lucide;
pub mod markdown_view;
mod menu_key;
pub mod model_download;
pub mod nofollow;
pub mod notice_queue;
pub mod notices;
#[cfg(windows)]
mod ole_drag;
pub mod open_documents;
#[cfg(all(unix, not(target_os = "macos")))]
pub mod os_clipboard;
pub mod os_drag;
pub mod pane_facts;
pub mod picture_frames;
mod picture_webp;
mod pinned_write;
pub mod preview;
pub mod reveal_os;
pub mod script_runs;
pub mod script_safety;
pub mod search;
pub mod search_ui;
pub mod secrets;
pub mod selection;
pub mod svg_draw;
mod svg_resvg;
pub mod tabs_windows;
#[cfg(all(test, unix))]
mod test_perm;
pub mod theme;
pub mod trash;
pub mod tty;
pub mod ui_icons;
pub mod ui_kit;
mod video_play;
pub mod virtual_files;
pub mod vision;
pub mod wav_play;
mod win_drag_cursor;
#[cfg(all(unix, not(target_os = "macos")))]
pub mod x11_incr;
mod xz_decode;
