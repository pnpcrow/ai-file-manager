use crate::ai_agent::LargeAiAgent;
use crate::ai_needle3::Needle3Engine;
use crate::config::{
    AppConfig, BuiltInMenuSection, CustomMenuCommandType, DockPosition, Language, LegacyKeyChoice,
    PaneOrientation, ToolbarActionKind,
};
use crate::file_clipboard::{self, ClipboardOp};
use crate::fs_engine::{
    combine_file_parts, compare_directories, compare_two_files, compute_checksums,
    copy_path_recursive, create_directory, create_empty_or_text_file, delete_path, format_bytes,
    kept_link_copy, list_available_drives, lost_link_copy, move_path, pack_to_zip, path_present,
    pick_listed_path, same_listed_entry, search_files_recursive, settled_kept_path,
    split_file_into_parts, unpack_zip, unused_zip_path, DirSyncEntry, FileCategory,
    FileChecksumInfo, FileCompareResult, FileEntry, LinkCopyReclaim, SearchResultItem, SyncStatus,
};
use crate::i18n::I18n;
use crate::image_editor::render_image_context_menu;
use crate::preview::QuickLookPreview;
use crate::tabs_windows::WindowManager;
use crate::theme::{ThemeEngine, ThemeLayoutEditorState};
use crate::tty::TtyManager;
use crate::ui_icons::{explorer_action_button, VectorIcon};
use eframe::egui;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// The kept-copy sentence. `reports` is what a refresh just reclaimed, so the
/// path is where the copy is now. An empty slice keeps the staged path.
fn link_copy_kept_text_at(i18n: &I18n, err: &str, reports: &[LinkCopyReclaim]) -> Option<String> {
    let kept = kept_link_copy(err)?;
    let staged = settled_kept_path(&kept, reports);
    Some(i18n.status_link_copy_kept(&staged.display().to_string(), &kept.link_name, &kept.target))
}

/// A kept copy, or a copy that stopped because its staging disappeared.
fn link_copy_status_text(i18n: &I18n, err: &str, reports: &[LinkCopyReclaim]) -> Option<String> {
    if let Some(text) = link_copy_kept_text_at(i18n, err, reports) {
        return Some(text);
    }
    lost_link_copy(err).map(|lost| i18n.status_link_copy_lost(&lost.link_name))
}

fn link_copy_reports(mgr: &WindowManager) -> Vec<LinkCopyReclaim> {
    let mut reports = Vec::new();
    for win in &mgr.windows {
        for pane in &win.panes {
            for tab in &pane.tabs {
                if let Some(report) = &tab.link_copy_note {
                    reports.push(report.clone());
                }
            }
        }
    }
    reports
}

/// Copies the selected sync rows. Errors are returned so a kept link copy
/// can be shown; other failures stay out of the synced count.
fn apply_directory_sync(
    entries: &[DirSyncEntry],
    left_dir: &Path,
    right_dir: &Path,
) -> (usize, Vec<crate::fs_engine::CopyReport>) {
    let mut synced = 0usize;
    let mut errors = Vec::new();
    for entry in entries {
        if !entry.selected_for_sync {
            continue;
        }
        let copied = match entry.status {
            SyncStatus::OnlyInLeft | SyncStatus::NewerInLeft => entry
                .left_path
                .as_ref()
                .map(|src| copy_path_recursive(src, &right_dir.join(&entry.file_name)).map(|_| ())),
            SyncStatus::OnlyInRight | SyncStatus::NewerInRight => entry
                .right_path
                .as_ref()
                .map(|src| copy_path_recursive(src, &left_dir.join(&entry.file_name)).map(|_| ())),
            _ => None,
        };
        match copied {
            Some(Ok(())) => synced += 1,
            Some(Err(err)) => errors.push(err),
            None => {}
        }
    }
    (synced, errors)
}

/// Where a delete confirmation was opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeleteOrigin {
    /// The context menu of one row, and that row is itself a target.
    /// Confirm deletes the stored path even when a refresh has taken it off the list.
    ContextRow,
    /// Keyboard, menu bar, toolbar, a menu of several files, or a menu opened
    /// on a row that is not a target (`..`). Confirm keeps only paths still on
    /// that tab's `actionable_paths`. A closed window deletes nothing.
    Selection,
}

/// Paths a delete confirmation will try, or why it will try none.
///
/// [`AiCommanderApp::delete_targets`] is the only place that decides this.
/// The question and the confirm button both read it, so they cannot disagree
/// about a file that left the list or a window that has already closed.
enum DeleteTargets {
    /// The opening window is closed (`open == false`) or its tab is gone.
    TabMissing,
    /// Nothing to try, and every stored target is already off disk.
    AlreadyGone,
    /// Nothing to try because a refresh took every target off the list.
    /// Those files may still be on disk, and this dialog does not delete them.
    LeftTheList,
    /// Still in reach, in the order `delete_path` will see them.
    Paths(Vec<PathBuf>),
}

/// The sentence a delete dialog shows: the question, or the line after confirm.
enum DeleteSentence {
    TabMissing,
    AlreadyGone,
    LeftTheList,
    Ask(usize),
    Deleted(usize),
    Failed(usize),
    Partial { deleted: usize, failed: usize },
}

fn delete_sentence(i18n: &I18n, sentence: DeleteSentence) -> String {
    match sentence {
        DeleteSentence::TabMissing => i18n.status_delete_tab_missing().to_string(),
        DeleteSentence::AlreadyGone => i18n.delete_already_gone().to_string(),
        DeleteSentence::LeftTheList => i18n.delete_no_longer_listed().to_string(),
        DeleteSentence::Ask(n) => i18n.dlg_delete_question(n),
        DeleteSentence::Deleted(n) => i18n.status_deleted(n),
        DeleteSentence::Failed(n) => i18n.status_delete_failed(n),
        DeleteSentence::Partial { deleted, failed } => i18n.status_delete_partial(deleted, failed),
    }
}

/// The question for `reach`. A non-empty list whose files are already gone
/// asks nothing: confirm will not count them as deleted.
fn delete_question(reach: &DeleteTargets) -> DeleteSentence {
    match reach {
        DeleteTargets::TabMissing => DeleteSentence::TabMissing,
        DeleteTargets::AlreadyGone => DeleteSentence::AlreadyGone,
        DeleteTargets::LeftTheList => DeleteSentence::LeftTheList,
        DeleteTargets::Paths(paths) => {
            let present = paths.iter().filter(|path| path_present(path)).count();
            if present == 0 {
                DeleteSentence::AlreadyGone
            } else {
                DeleteSentence::Ask(present)
            }
        }
    }
}

/// The red delete button is only for a list we will actually pass to
/// `delete_path`. An empty intersection, including a closed window, is not.
fn delete_is_offered(reach: &DeleteTargets) -> bool {
    matches!(reach, DeleteTargets::Paths(_))
}

/// What `delete_path` did. `Ok(false)` is a file that was already missing, so
/// it is neither a deletion nor a failure. Every call failing must not become
/// "deleted 0".
/// The list row `stored` names, if it is still in `tab`. Parent `..` is not a file.
fn listed_entry_path(tab: &crate::tabs_windows::TabState, stored: &Path) -> Option<PathBuf> {
    let listed: Vec<&Path> = tab
        .entries
        .iter()
        .filter(|entry| entry.category != FileCategory::ParentDir)
        .map(|entry| entry.path.as_path())
        .collect();
    // Exact spelling wins inside `pick_listed_path`. A case-only candidate is
    // returned only when that spelling is absent. On Unix it still has to be
    // the same entry, so a case-sensitive folder does not fold `A` into `a`.
    let picked = pick_listed_path(stored, &listed)?;
    same_listed_entry(stored, picked).then(|| picked.to_path_buf())
}

fn push_unique_path(out: &mut Vec<PathBuf>, path: PathBuf) {
    if !out.iter().any(|have| have == &path) {
        out.push(path);
    }
}

/// Whether the delete card should mark `stored` as already gone.
///
/// A spelling that resolves to a listed path uses that path. `a.txt/` does not
/// exist as a file, but the listed `a.txt` does, and confirm deletes that one.
fn delete_card_missing(stored: &Path, reach: &DeleteTargets) -> bool {
    match reach {
        DeleteTargets::Paths(paths) => {
            if let Some(resolved) = paths.iter().find(|path| same_listed_entry(stored, path)) {
                !path_present(resolved)
            } else {
                !path_present(stored)
            }
        }
        _ => !path_present(stored),
    }
}

struct TrashCounts {
    trashed: usize,
    failed: usize,
    untracked: usize,
    /// Still on disk because `renameat2` is not implemented here.
    /// The caller asks, then deletes them for good only on confirm.
    /// A refused trash is `failed`, not this list.
    no_bin: Vec<PathBuf>,
}

fn trash_status(i18n: &I18n, counts: TrashCounts) -> String {
    let mut text = if counts.failed == 0 && counts.trashed > 0 {
        i18n.status_trashed(counts.trashed)
    } else if counts.trashed == 0 && counts.failed > 0 {
        i18n.status_trash_failed(counts.failed)
    } else if counts.trashed > 0 {
        i18n.status_trash_partial(counts.trashed, counts.failed)
    } else {
        String::new()
    };
    if counts.untracked > 0 {
        let note = i18n.status_trash_untracked(counts.untracked);
        if text.is_empty() {
            text = note;
        } else {
            text.push(' ');
            text.push_str(&note);
        }
    }
    text
}

/// The same file after a canonical parent and, on Windows, case folding.
fn same_user_path(left: &Path, right: &Path) -> bool {
    fn norm(path: &Path) -> PathBuf {
        let Some(name) = path.file_name() else {
            return dunce::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        };
        let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        else {
            return path.to_path_buf();
        };
        dunce::canonicalize(parent)
            .unwrap_or_else(|_| parent.to_path_buf())
            .join(name)
    }
    let left = norm(left);
    let right = norm(right);
    #[cfg(windows)]
    {
        left.to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

/// One Ctrl+Z step. `Unrecorded` is a batch that reached the trash with no
/// record, so it must be consumed before an older batch.
struct TrashUndoBatch {
    seq: u64,
    kind: TrashUndoKind,
}

enum TrashUndoKind {
    Recorded(Vec<crate::trash::Trashed>),
    Unrecorded(usize),
}

/// The file at the first pending original, recorded when that question opens.
fn occupant_stamp(pending: &[crate::trash::Trashed]) -> Option<crate::fs_engine::EntryStamp> {
    pending
        .first()
        .and_then(|item| crate::fs_engine::EntryStamp::capture(&item.original))
}

/// Yes may delete `path` only when `stamp` still names that file and the
/// volume gave an id. Size and modified time are not enough.
fn confirmed_stamp_matches(stamp: Option<&crate::fs_engine::EntryStamp>, path: &Path) -> bool {
    stamp.is_some_and(|stamp| stamp.has_identity() && stamp.same_file(path))
}

fn attempted_sentence(deleted: usize, failed: usize) -> DeleteSentence {
    if deleted == 0 && failed == 0 {
        DeleteSentence::AlreadyGone
    } else if failed == 0 {
        DeleteSentence::Deleted(deleted)
    } else if deleted == 0 {
        DeleteSentence::Failed(failed)
    } else {
        DeleteSentence::Partial { deleted, failed }
    }
}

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
        /// Why the last name tried was refused; the dialog stays open.
        problem: Option<crate::fs_engine::RenameError>,
    },
    ConfirmDelete {
        targets: Vec<PathBuf>,
        /// A row's own menu deletes `targets` as stored. A keyboard, menu,
        /// toolbar, or `..` menu keeps only paths still actionable on the opening tab.
        source: DeleteOrigin,
        /// Window, pane, and tab that opened this dialog. Indexes move; these do not.
        window_id: usize,
        pane: usize,
        tab_id: u64,
    },
    /// Restoring from the trash found the original name taken.
    TrashRestore {
        pending: Vec<crate::trash::Trashed>,
        /// The place has no trash, so Replace asks before a permanent delete.
        ask_permanent: bool,
        /// The file at `pending[0].original` when this question opened.
        /// Replace and a permanent delete proceed only while this id is still there.
        occupant: Option<crate::fs_engine::EntryStamp>,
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
    OpenSourceNotices,
}

#[derive(Debug, Clone)]
enum DeferredPaneAction {
    Navigate(usize, usize, PathBuf),
    OpenPreview(FileEntry),
    OpenPreviewEdit(FileEntry),
    OpenTtyInDir(PathBuf),
    CopyToOpposite {
        win: usize,
        pane: usize,
        sources: Vec<PathBuf>,
    },
    MoveToOpposite {
        win: usize,
        pane: usize,
        sources: Vec<PathBuf>,
    },
    /// F5 / Ctrl+C. The paths are the selection from the click.
    CopyToClipboard {
        sources: Vec<PathBuf>,
    },
    /// F6 / Ctrl+X.
    CutToClipboard {
        sources: Vec<PathBuf>,
    },
    /// Ctrl+V. `dest` is the folder of the pane the menu was opened on.
    /// `opener` is that window, recorded if the paste opens the conflict list.
    PasteInto {
        dest: PathBuf,
        opener: usize,
    },
    StartRename(PathBuf, String),
    /// Menu Delete. One clicked row keeps that path. Several files, or `..`,
    /// recheck the list. A volume with a trash gets them with no dialog.
    Trash {
        targets: Vec<PathBuf>,
        window_id: usize,
        pane: usize,
        tab_id: u64,
        source: DeleteOrigin,
    },
    PackZip(PathBuf, Vec<PathBuf>),
    UnpackZip(PathBuf, PathBuf),
    ShowChecksums(Vec<PathBuf>),
    SplitFile(PathBuf),
    CombineParts(PathBuf),
    RefreshAll,
    StatusMessage(String),
    /// Go to a file's folder and select it.
    Reveal(usize, usize, PathBuf),
    OpenAiSettings,
}

pub struct AiCommanderApp {
    pub config: AppConfig,
    pub window_mgr: WindowManager,
    pub preview: QuickLookPreview,
    pub tty_mgr: TtyManager,
    pub needle3: Needle3Engine,
    pub large_ai: LargeAiAgent,
    pub ai_settings: crate::ai_settings::AiSettingsWindow,
    pub theme_editor: ThemeLayoutEditorState,
    pub modal: ModalDialog,
    pub available_drives: Vec<PathBuf>,
    pub status_text: String,
    pub fonts_initialized: bool,
    /// The AI panel is open. It opens only when an AI task is used and is not
    /// remembered: every launch starts as a plain file explorer.
    pub ai_panel_open: bool,
    /// The preview pane's picture of the selected file.
    pub thumbnails: crate::explorer_ui::Thumbnails,
    /// Searching folders by contents and meaning.
    pub content_search: crate::search_ui::ContentSearch,
    /// Why the font file of the settings is not used, after [`Self::apply_fonts`].
    pub font_error: Option<crate::fonts::FontError>,
    /// The plaintext API key from config.json could not be moved to the key store and
    /// the user has not chosen what to do with it yet.
    pub legacy_key_prompt_open: bool,
    /// The single-instance lock and channel: other launches ask for windows through it.
    /// `None` in emergency mode (and in tests).
    pub instance: Option<crate::instance::Primary>,
    /// Emergency mode (the instance lock could not be taken), with the reason.
    pub emergency: Option<String>,
    /// The window (by id) to bring to the front on its next frame.
    focus_window: Option<usize>,
    /// Restore that window too if it is minimized (after a click on the Dock icon).
    restore_window: bool,
    /// The index of the window used last; new windows open on its folder.
    last_active: usize,
    /// A dialog opened from a secondary window, while it is open (see [`DialogHandoff`]).
    dialog_handoff: Option<DialogHandoff>,
    /// AI answers the UI is waiting to show, each tagged with the window that asked.
    ai_flights: Vec<AiUiFlight>,
    /// Older `.{name}.aifm-linkcopy-N` names already shown this session. They
    /// stay on disk, so a refresh or a filter keystroke must not repeat them.
    announced_legacy_names: HashSet<PathBuf>,
    /// One-shot requests to bring a file-list row into view.
    /// Keyed by window id, pane, and tab, so a closed window or a new root
    /// cannot scroll a different list. Consumed when that list is drawn.
    scroll_reveal: HashMap<(usize, usize, u64), usize>,
    /// The file list's real [`egui::ScrollArea`] id and the viewport measured
    /// last frame. The id comes from [`egui::scroll_area::ScrollAreaOutput`].
    pane_list_view: HashMap<(usize, usize), PaneListView>,
    /// A cut paste opened the conflict list. Cleared when that list is applied
    /// if the clipboard still holds these paths and nothing failed.
    cut_clear_after_apply: Option<CutClear>,
    /// Primary-button drag on a file list. `None` when the button is up.
    /// A name drag selects and moves nothing. A rubber band selects rows.
    list_drag: Option<ListDrag>,
    /// The press that may become `list_drag`, or a touch scroll.
    /// Held until the button comes up so a long still press stays a click.
    list_press: Option<ListPress>,
    /// egui time of the latest primary press, per viewport. Later presses in
    /// the same frame sort after earlier ones. Kept after the release, so a
    /// later frame can tell which button went down first. `PointerGone` does
    /// not clear it. A secondary window does not share the root's times.
    primary_press_at: HashMap<egui::ViewportId, f64>,
    /// egui time of the latest secondary press, per viewport. Same ordering
    /// as [`Self::primary_press_at`].
    secondary_press_at: HashMap<egui::ViewportId, f64>,
    /// A refresh changed the list while the button was still down. Releasing
    /// must not apply the band or clear the restored selection.
    list_drag_cancelled: bool,
    /// `max_click_duration` from before a finger asked for the 2s menu.
    /// Restored when that touch ends, or when an abandoned touch passes
    /// [`ABANDONED_TOUCH_LIMIT`]. Until that limit, a focus loss keeps the
    /// wait at [`CLICK_WITHOUT_LONG_TOUCH`]. Cleared only when no viewport
    /// still needs that infinite click, so one window's restore cannot
    /// leave another at the 0.8s fallback.
    saved_click_duration: Option<f64>,
    /// Touch ids whose `Start` this viewport has seen and whose `End` or
    /// `Cancel` it has not. egui's touch set is private.
    live_touch_ids: HashMap<egui::ViewportId, BTreeSet<egui::TouchId>>,
    /// Ids moved out of [`Self::live_touch_ids`] when this viewport lost focus
    /// and the touch did not end. A later `Start` lifts an id only when it is
    /// one of these and the primary button is pressed on that frame.
    /// Cleared if `End` has not arrived within [`ABANDONED_TOUCH_LIMIT`].
    abandoned_touch_ids: HashMap<egui::ViewportId, BTreeSet<egui::TouchId>>,
    /// egui time when [`Self::abandoned_touch_ids`] last became non-empty.
    abandoned_since: HashMap<egui::ViewportId, f64>,
    /// The touch id the pointer follows: the `Start` that pressed the primary
    /// button. egui-winit presses only for that id. A press is a finger while
    /// this id is still in [`Self::live_touch_ids`].
    pointer_touch_ids: HashMap<egui::ViewportId, egui::TouchId>,
    /// Active pane at the end of the switch-key chain, before the second clamp.
    /// `None` when a text field ate the key. Tests read this.
    #[cfg(test)]
    pane_right_after_keys: Option<usize>,
    /// Active pane after the second clamp, before F5/F6 and before the draw.
    /// `None` when that clamp did not run. Tests read this.
    #[cfg(test)]
    pane_after_key_clamp: Option<usize>,
    /// The other-pane copy key passed. Tests read this. The copy itself may
    /// still return before touching a file.
    #[cfg(test)]
    key_asked_copy: bool,
    /// The other-pane move key passed. Tests read this.
    #[cfg(test)]
    key_asked_move: bool,
    /// Trash moves, newest last. Ctrl+Z restores the newest file operation.
    trash_undo: Vec<TrashUndoBatch>,
    /// The open delete dialog warns that these paths have no trash.
    no_bin_delete: bool,
    /// Paths that go to the trash if that warning is confirmed.
    pending_trash: Vec<PathBuf>,
    /// File id of each confirm-delete target, taken when the dialog opened.
    /// Yes deletes a path only when this id is still that file. A volume that
    /// gives no id, and a path with no stamp, are not deleted.
    confirm_ids: Vec<(PathBuf, Option<crate::fs_engine::EntryStamp>)>,
}

#[cfg(test)]
thread_local! {
    static COPY_OR_MOVE_CALLS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn copy_or_move_calls() -> u32 {
    COPY_OR_MOVE_CALLS.with(|calls| calls.get())
}

/// Paths of a cut that is waiting on the conflict list.
#[derive(Clone)]
struct CutClear {
    paths: Vec<PathBuf>,
    seen_applies: u64,
    seen_cancels: u64,
}

/// F5/F6 and the clipboard chords. `key_pressed` ignores modifiers, so Ctrl
/// is decided here and only one action is returned.
fn pressed_pane_action(input: &egui::InputState) -> Option<file_clipboard::PaneAction> {
    let mods = file_clipboard::KeyMods {
        ctrl: input.modifiers.ctrl,
        shift: input.modifiers.shift,
        alt: input.modifiers.alt,
    };
    let key = if input.key_pressed(egui::Key::F5) {
        file_clipboard::PaneKey::F5
    } else if input.key_pressed(egui::Key::F6) {
        file_clipboard::PaneKey::F6
    } else if input.key_pressed(egui::Key::C) {
        file_clipboard::PaneKey::C
    } else if input.key_pressed(egui::Key::X) {
        file_clipboard::PaneKey::X
    } else if input.key_pressed(egui::Key::V) {
        file_clipboard::PaneKey::V
    } else {
        return None;
    };
    file_clipboard::pane_action(key, mods)
}

/// The last frame's file-list viewport, used to page by the rows on screen
/// and to scroll a row into view once.
#[derive(Clone, Copy)]
struct PaneListView {
    scroll_id: egui::Id,
    /// Screen rect of the rows, excluding the scroll bar.
    viewport: egui::Rect,
    viewport_h: f32,
    row_h: f32,
}

/// How close the pointer has to be to the top or bottom of the file list
/// before a rubber band scrolls it, and how fast that scroll runs.
const LIST_DRAG_EDGE: f32 = 28.0;
const LIST_DRAG_SPEED: f32 = 720.0;

/// Same distance egui uses for `max_click_dist` (6px). A press that stays
/// inside it is a click no matter how long it is held. A mouse that leaves
/// it is a drag on that frame.
const LIST_CLICK_DISTANCE: f32 = 6.0;

/// A touch that moves before this scrolls. A touch that moves after it is a drag.
/// This is egui's default `max_click_duration` (0.8s). The mouse still uses that
/// default for its own click. A touch does not: while a finger is down,
/// [`AiCommanderApp::sync_touch_menu_delay`] sets the long-touch to
/// [`TOUCH_STILL_BEFORE_MENU`].
const TOUCH_HOLD_BEFORE_DRAG: f64 = 0.8;

/// A touch that stays still longer than this opens the row menu. egui treats a
/// long-touch as a secondary click when the hold exceeds `max_click_duration`
/// (`>`), so the menu appears on the first frame after 2.0s.
/// <https://learn.microsoft.com/en-us/previous-versions/windows/jj883710(v=win.10)>
const TOUCH_STILL_BEFORE_MENU: f64 = 2.0;

/// Click duration while a touch was left behind by a focus loss. egui's
/// long-touch is `any_touches && hold > max_click_duration`, and a hold is
/// never greater than infinity, so the leftover touch cannot open the menu.
/// A release is still a click (`press_duration < infinity`).
const CLICK_WITHOUT_LONG_TOUCH: f64 = f64::INFINITY;

/// How long an abandoned touch may keep that infinite click. Past this, `End`
/// is not coming: the saved duration returns, and a toolbar or dialog button
/// can time out. The wait is the touch menu ([`TOUCH_STILL_BEFORE_MENU`]).
/// A mouse click and a short drag after focus returns finish inside it.
/// The finite duration would let egui's long-touch open a menu on the next
/// press; [`AiCommanderApp::leftover_touch_blocks_menu`] keeps that closed
/// while `any_touches` is still true and the pointer is not a live finger.
const ABANDONED_TOUCH_LIMIT: f64 = TOUCH_STILL_BEFORE_MENU;

/// Which file list is on screen. Passed together so a paint call stays small.
#[derive(Clone, Copy, PartialEq, Eq)]
struct ListPlace {
    window_id: usize,
    pane_idx: usize,
    tab_id: u64,
}

/// Where the press landed. `on_name` is the icon plus the drawn file name.
#[derive(Clone, Copy)]
struct PressHit {
    index: usize,
    on_name: bool,
}

/// A primary press on a file list, before it is a drag or a touch scroll.
struct ListPress {
    place: ListPlace,
    origin: egui::Pos2,
    hit: Option<PressHit>,
    touch: bool,
    scrolling: bool,
    last: egui::Pos2,
    started: f64,
    snapshot: crate::tabs_windows::DragSnapshot,
    epoch: u64,
}

/// What [`advance_list_gesture`] did, so the pane can activate and the preview
/// can follow without that function borrowing the whole app.
enum GestureEffect {
    None,
    Activate,
    /// `click` is a long still release. A name drag leaves it false.
    Row {
        click: bool,
    },
}

/// The widget a press landed on. `row` is the entry index and its name hit.
struct PressTarget {
    rect: egui::Rect,
    row: Option<(usize, egui::Rect)>,
}

/// The drag fields [`advance_list_gesture`] needs. Split out so the call stays small.
struct ListGesture<'a> {
    press: &'a mut Option<ListPress>,
    drag: &'a mut Option<ListDrag>,
    cancelled: &'a mut bool,
    status: &'a mut String,
    language: crate::config::Language,
}

/// A primary-button drag that started on a file list.
enum ListDrag {
    /// Started on a file name. [`crate::tabs_windows::TabState::begin_row_drag`]
    /// already chose the selection. Further movement does not scroll or move files.
    Row { window_id: usize, pane_idx: usize },
    /// Started on empty space or on a row outside the name.
    RubberBand {
        window_id: usize,
        pane_idx: usize,
        tab_id: u64,
        press_screen: egui::Pos2,
        /// Press point in content space, once this list's viewport is known.
        origin: Option<egui::Pos2>,
        /// Selection at the moment the drag passed the movement threshold.
        base: HashSet<PathBuf>,
    },
}

/// A dialog opened from a secondary window. Dialogs are drawn in the main window
/// only, so the main window is brought forward; the opener shows a notice and gets
/// the focus back when the dialog closes. If the main window does not get the focus
/// within [`HANDOFF_FOCUS_TIMEOUT`] (the system refused it), the dialog is cancelled
/// rather than leaving every window inert.
struct DialogHandoff {
    /// The window (by id) the dialog was opened from.
    opener: usize,
    since: std::time::Instant,
    /// The main window had the focus at some point since.
    main_focused: bool,
}

/// How long the main window may take to get the focus for a handed-off dialog.
const HANDOFF_FOCUS_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(3);

/// An AI answer the UI is waiting to put on the screen.
///
/// Script, plan, and classify jobs carry the window id on the job. A finished
/// line that is only text (the status line or the notice queue) waits here.
#[cfg_attr(not(test), allow(dead_code))]
enum AiScreen {
    /// The bottom status line.
    Status(String),
    /// The notice queue the organize window already shows.
    Notice(String),
}

/// One in-flight AI answer, remembered with the window that asked for it.
struct AiUiFlight {
    window_id: usize,
    rx: std::sync::mpsc::Receiver<AiScreen>,
}

/// The notice a secondary window shows while a dialog is open in the main window.
fn handoff_notice(is_ko: bool) -> &'static str {
    if is_ko {
        "메인 창에서 확인하세요 (Esc: 취소)"
    } else {
        "Confirm in the main window (Esc: cancel)"
    }
}

impl AiCommanderApp {
    pub fn new(initial_dir: PathBuf) -> Self {
        Self::with_config(initial_dir, AppConfig::load())
    }

    /// The app on `config` (tests pass one that was not read from the user's files).
    pub fn with_config(initial_dir: PathBuf, mut config: AppConfig) -> Self {
        let mut needle3 = Needle3Engine::default();
        needle3.set_notice_path(config.notice_queue_path());
        needle3.set_notice_language(config.language == Language::Korean);
        if let Some(aside) = needle3.load_notice_file(&config.layout.notice_hide) {
            config.notices_corrupt = Some(aside);
        }
        if let Some(path) = needle3.unreadable_notice_file() {
            config.notices_unreadable = Some(path);
            config.notices_held_restored = needle3.held_notices_restored();
        }
        // These two are one-shot results of the notice file itself. The bottom
        // line also shows them until something else replaces that line. The
        // queue keeps them until the user closes them, including when the
        // organize window has not been opened yet.
        let is_ko = config.language == Language::Korean;
        if let Some(text) = config.notices_file_notice(is_ko) {
            needle3.announce_persisted_issue("store:corrupt", text);
        }
        if let Some(text) = config.notices_unreadable_notice(is_ko) {
            needle3.announce_persisted_issue("store:unreadable", text);
        }
        if let Some(text) = needle3.backup_failure_notice() {
            needle3.announce_persisted_issue("store:backup", text);
        }
        let status_text = match config.save_blocked_reason() {
            Some(reason) if config.language == Language::Korean => format!(
                "⚠ 설정 파일을 읽지 못했고 백업도 만들지 못해, 원본을 지키려고 이번 실행에서는 설정을 저장하지 않습니다. ({})",
                reason
            ),
            Some(reason) => format!(
                "⚠ Settings could not be loaded or backed up, so they will not be saved this session to protect the original. ({})",
                reason
            ),
            None => config
                .startup_notice(config.language == Language::Korean)
                .unwrap_or_default(),
        };
        let legacy_key_prompt_open = config.ai.needs_legacy_key_decision();
        let show_hidden = config.layout.show_hidden_files;
        let window_mgr = WindowManager::new(initial_dir.clone(), show_hidden);
        let tty_mgr = TtyManager::new(initial_dir);
        let available_drives = list_available_drives();
        // One health for both, so a connection that failed in one waits in the other.
        let large_ai = LargeAiAgent::default();
        needle3.health = large_ai.health.clone();

        Self {
            config,
            window_mgr,
            preview: QuickLookPreview::default(),
            tty_mgr,
            needle3,
            large_ai,
            ai_settings: Default::default(),
            theme_editor: ThemeLayoutEditorState::default(),
            modal: ModalDialog::None,
            available_drives,
            status_text,
            fonts_initialized: false,
            ai_panel_open: false,
            thumbnails: Default::default(),
            content_search: Default::default(),
            font_error: None,
            legacy_key_prompt_open,
            instance: None,
            emergency: None,
            focus_window: None,
            restore_window: false,
            last_active: 0,
            dialog_handoff: None,
            ai_flights: Vec::new(),
            announced_legacy_names: HashSet::new(),
            scroll_reveal: HashMap::new(),
            pane_list_view: HashMap::new(),
            cut_clear_after_apply: None,
            list_drag: None,
            list_press: None,
            primary_press_at: HashMap::new(),
            secondary_press_at: HashMap::new(),
            list_drag_cancelled: false,
            saved_click_duration: None,
            live_touch_ids: HashMap::new(),
            abandoned_touch_ids: HashMap::new(),
            abandoned_since: HashMap::new(),
            pointer_touch_ids: HashMap::new(),
            #[cfg(test)]
            pane_right_after_keys: None,
            #[cfg(test)]
            pane_after_key_clamp: None,
            #[cfg(test)]
            key_asked_copy: false,
            #[cfg(test)]
            key_asked_move: false,
            trash_undo: Vec::new(),
            no_bin_delete: false,
            pending_trash: Vec::new(),
            confirm_ids: Vec::new(),
        }
    }

    /// Installs the app's fonts: the font file of the settings when it is set and
    /// usable, else the embedded Pretendard. A font that cannot be used is reported in
    /// the status line and the settings keep it, so the user sees why and can change it.
    pub fn apply_fonts(&mut self, ctx: &egui::Context) {
        let lang = self.config.language;
        self.font_error = crate::fonts::install(ctx, self.config.ui_font.as_deref());
        if let Some(e) = &self.font_error {
            let failed = I18n::new(lang).font_failed();
            self.status_text = format!("⚠ {failed}: {}", e.message(lang));
        }
    }

    /// Switches to the font file `font` (`None`: Pretendard) and saves the setting.
    pub fn change_font(&mut self, ctx: &egui::Context, font: Option<PathBuf>) {
        if self.switch_font(ctx, font) {
            if let Err(e) = self.config.save() {
                self.status_text = e;
            }
        }
    }

    /// [`Self::change_font`] without saving; whether the setting changed. A file that
    /// cannot be used changes nothing: the font stays as it was and the settings
    /// window says why.
    ///
    /// A relative path is made absolute first (against the current folder), so the
    /// saved setting still finds the file when the app starts from another folder.
    fn switch_font(&mut self, ctx: &egui::Context, font: Option<PathBuf>) -> bool {
        let i18n = I18n::new(self.config.language);
        let font = font.map(|p| std::path::absolute(&p).unwrap_or(p));
        if let Some(path) = &font {
            if let Err(e) = crate::fonts::load_font_file(path) {
                let failed = i18n.font_failed();
                self.theme_editor.status_message = format!("⚠ {failed}: {}", e.message(i18n.lang));
                return false;
            }
        }
        self.config.ui_font = font;
        self.apply_fonts(ctx);
        if self.font_error.is_none() {
            self.theme_editor.status_message = i18n.font_applied().to_string();
        }
        true
    }

    /// Hands the app the single-instance lock (see [`crate::instance`]), or the reason
    /// for emergency mode when there is none.
    pub fn with_instance(
        mut self,
        instance: Option<crate::instance::Primary>,
        emergency: Option<String>,
    ) -> Self {
        self.instance = instance;
        self.emergency = emergency;
        self
    }

    /// Opens a new window and brings it to the front. Used by Ctrl/Cmd+N, the toolbar
    /// and other launches of the app. It shows `dir` when given, else the folder of
    /// window `from`. Two panes also open the other folder. One pane does not: the
    /// folder that is not on screen is not handed to the new window.
    pub fn open_window(&mut self, from: usize, dir: Option<PathBuf>) -> usize {
        let show_hidden = self.config.layout.show_hidden_files;
        let visible = dir.unwrap_or_else(|| self.active_dir(from));
        let right = self.target_dir(from).unwrap_or_else(|| visible.clone());
        let id = self.window_mgr.spawn_window(visible, right, show_hidden);
        self.focus_window = Some(id);
        self.window_mgr.windows.len() - 1
    }

    /// Opens the windows other launches asked for.
    pub fn poll_instance(&mut self) {
        let mut asked = Vec::new();
        if let Some(p) = &self.instance {
            while let Some(cmd) = p.try_recv() {
                asked.push(cmd);
            }
        }
        self.open_asked(asked);
    }

    /// Opens the folders macOS asked for (Finder, see [`crate::open_documents`]) the
    /// way other launches' windows are opened.
    pub fn poll_open_documents(&mut self) {
        let batch = crate::open_documents::take();
        if !batch.is_empty() {
            self.open_documents(batch);
        }
    }

    fn open_documents(&mut self, batch: crate::open_documents::Batch) {
        let is_ko = self.config.language == Language::Korean;
        if let Some(notice) = batch.notice(is_ko) {
            self.status_text = notice;
        }
        if batch.reopen {
            self.reopen();
        }
        self.open_asked(batch.commands());
    }

    /// A click on the Dock icon while the app runs (macOS "reopen"): the window used
    /// last comes to the front, restored if it is minimized. With no window open, a
    /// new one opens.
    fn reopen(&mut self) {
        let windows = &self.window_mgr.windows;
        let shown = windows
            .get(self.last_active)
            .filter(|w| w.open)
            .or_else(|| windows.iter().find(|w| w.open))
            .map(|w| w.window_id);
        match shown {
            Some(id) => {
                self.focus_window = Some(id);
                self.restore_window = true;
            }
            None => {
                self.open_window(0, None);
            }
        }
    }

    /// Brings the window `ctx` draws to the front (restoring it first after a Dock
    /// click) and clears the request.
    fn bring_forward(&mut self, ctx: &egui::Context) {
        if std::mem::take(&mut self.restore_window) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        self.focus_window = None;
    }

    /// Closes the open dialog as if Cancel was pressed: nothing it asks about is done.
    fn cancel_dialog(&mut self) {
        self.modal = ModalDialog::None;
        self.needle3.runtime.dialog = None;
    }

    /// A dialog was just opened from the secondary window `opener` (by id): bring the
    /// main window, which draws it, forward and restored.
    fn hand_dialog_to_main(&mut self, opener: usize) {
        self.dialog_handoff = Some(DialogHandoff {
            opener,
            since: std::time::Instant::now(),
            main_focused: false,
        });
        self.focus_window = Some(self.window_mgr.windows[0].window_id);
        self.restore_window = true;
    }

    /// Follows a handed-off dialog from the main window's frame: notes when the main
    /// window has the focus, cancels the dialog if it never got it in time, and gives
    /// the focus back to the opener once the dialog is closed.
    fn follow_dialog_handoff(&mut self, ctx: &egui::Context, now: std::time::Instant) {
        let Some(handoff) = &mut self.dialog_handoff else {
            return;
        };
        if ctx.input(|i| i.viewport().focused == Some(true)) {
            handoff.main_focused = true;
        }
        let (main_focused, since) = (handoff.main_focused, handoff.since);
        if self.modal_open() && !main_focused {
            let waited = now.saturating_duration_since(since);
            if waited < HANDOFF_FOCUS_TIMEOUT {
                ctx.request_repaint_after(HANDOFF_FOCUS_TIMEOUT - waited);
                return;
            }
            self.cancel_dialog();
            self.status_text = if self.config.language == Language::Korean {
                "메인 창을 앞으로 가져오지 못해 대화상자를 취소했어요. 아무것도 바뀌지 않았어요."
            } else {
                "The main window could not be brought forward, so the dialog was cancelled. Nothing was changed."
            }
            .to_string();
        }
        if self.modal_open() {
            return;
        }
        let Some(handoff) = self.dialog_handoff.take() else {
            return;
        };
        let opener_open = self
            .window_mgr
            .windows
            .iter()
            .any(|w| w.window_id == handoff.opener && w.open);
        if opener_open {
            self.focus_window = Some(handoff.opener);
            self.restore_window = false;
        }
    }

    fn open_asked(&mut self, asked: Vec<crate::instance::Command>) {
        for cmd in asked {
            if let crate::instance::Command::OpenWindow { dir, .. } = cmd {
                let from = self.last_active.min(self.window_mgr.windows.len() - 1);
                // A folder that does not exist opens the usual folders instead.
                self.open_window(from, dir.filter(|d| d.is_dir()));
            }
        }
    }

    /// Records `win_idx` as the window that is opening the organize modal.
    fn remember_modal_opener(&mut self, win_idx: usize) {
        if let Some(id) = self.window_mgr.windows.get(win_idx).map(|w| w.window_id) {
            self.needle3.note_modal_opener(id);
        }
    }

    /// The folder and listing the organize window plans from.
    ///
    /// That is the window that opened it. With no opener, it is the root
    /// window, which is what a plan opened from the root already used.
    fn organize_window_view(&self) -> (PathBuf, Vec<FileEntry>) {
        let from_opener = self.needle3.modal_opener().and_then(|opener| {
            self.window_mgr
                .windows
                .iter()
                .find(|win| win.open && win.window_id == opener)
                .map(|win| {
                    let tab = win.active_pane().active_tab();
                    (tab.current_dir.clone(), tab.entries.clone())
                })
        });
        if let Some(pair) = from_opener {
            return pair;
        }
        let tab = self.window_mgr.windows[0].active_pane().active_tab();
        (tab.current_dir.clone(), tab.entries.clone())
    }

    /// Drops a plan whose window is gone or whose folder is no longer active.
    /// Does not build a new plan for the folder that is active now.
    fn reconcile_organize_pin(&mut self) {
        let Some(opener) = self.needle3.modal_opener() else {
            return;
        };
        let Some(folder) = self
            .window_mgr
            .windows
            .iter()
            .find(|win| win.open && win.window_id == opener)
            .map(|win| win.active_pane().active_tab().current_dir.clone())
        else {
            self.needle3.drop_modal_for_closed_opener();
            return;
        };
        self.needle3.break_pin_if_folder_changed(opener, &folder);
    }

    /// A window closed later in this frame, after the plan was drawn.
    fn drop_organize_if_opener_gone(&mut self) {
        let Some(opener) = self.needle3.modal_opener() else {
            return;
        };
        let alive = self
            .window_mgr
            .windows
            .iter()
            .any(|win| win.open && win.window_id == opener);
        if !alive {
            self.needle3.drop_modal_for_closed_opener();
        }
    }

    pub fn active_dir(&self, win_idx: usize) -> PathBuf {
        self.window_mgr
            .windows
            .get(win_idx)
            .map(|w| w.active_pane().active_tab().current_dir.clone())
            .unwrap_or_else(|| PathBuf::from("."))
    }

    /// The other pane's folder, for a new window and the AI panel.
    /// One pane returns None: the folder that is not on screen is not a target,
    /// and it is not written into the prompt as an opposite folder.
    /// A new window uses the folder on screen instead. Copy and move do not use this.
    pub fn target_dir(&self, win_idx: usize) -> Option<PathBuf> {
        if self.config.layout.pane_orientation == PaneOrientation::SinglePane {
            return None;
        }
        self.window_mgr
            .windows
            .get(win_idx)
            .and_then(|w| w.target_pane(false))
            .map(|pane| pane.active_tab().current_dir.clone())
    }

    pub fn selected_entry(&self, win_idx: usize) -> Option<FileEntry> {
        self.window_mgr
            .windows
            .get(win_idx)
            .and_then(|w| w.active_pane().active_tab().selected_entry().cloned())
    }

    /// Quick Look was opened from `win_idx`. Later cursor keys move that window.
    fn remember_quick_look_opener(&mut self, win_idx: usize) {
        if let Some(id) = self.window_mgr.windows.get(win_idx).map(|w| w.window_id) {
            self.preview.opener = Some(id);
        }
    }

    /// The open window Quick Look was opened from.
    fn quick_look_opener_index(&self) -> Option<usize> {
        let opener = self.preview.opener?;
        self.window_mgr
            .windows
            .iter()
            .position(|w| w.open && w.window_id == opener)
    }

    /// Arrow keys in Quick Look move the opener's visible pane.
    /// One pane must not move the list that is not on screen.
    fn apply_quick_look_cursor(&mut self, ctx: &egui::Context) {
        if self.preview.pending_cursor_delta == 0 {
            return;
        }
        let delta = self.preview.pending_cursor_delta;
        self.preview.pending_cursor_delta = 0;
        if !self.preview.open {
            return;
        }
        let Some(idx) = self.quick_look_opener_index() else {
            return;
        };
        let single = self.config.layout.pane_orientation == PaneOrientation::SinglePane;
        let (window_id, pane_idx, tab_id, before, row) = {
            let window = &mut self.window_mgr.windows[idx];
            window.single_pane = single;
            let window_id = window.window_id;
            let (tab_id, before, row) = {
                let tab = window.active_pane_mut().active_tab_mut();
                let before = tab.selected_idx;
                let tab_id = tab.id;
                tab.move_cursor(delta);
                tab.select_only(tab.selected_idx);
                (tab_id, before, tab.selected_idx)
            };
            (window_id, window.active_pane, tab_id, before, row)
        };
        if row != before {
            self.scroll_reveal
                .insert((window_id, pane_idx, tab_id), row);
        }
        let current_sel = self.selected_entry(idx);
        self.preview.sync_with_selection(ctx, current_sel.as_ref());
    }

    /// The file Quick Look, F3, F4, and the docked preview follow.
    ///
    /// The focused row when it is in the selection. Otherwise the first
    /// selected file in display order. An empty selection is not a target, so
    /// Ctrl+arrow does not replace the preview with the unselected cursor.
    fn selection_preview_entry(&self, win_idx: usize) -> Option<FileEntry> {
        let tab = self
            .window_mgr
            .windows
            .get(win_idx)?
            .active_pane()
            .active_tab();
        if let Some(focus) = tab.selected_entry() {
            if focus.category != FileCategory::ParentDir && tab.marked_paths.contains(&focus.path) {
                return Some(focus.clone());
            }
        }
        let path = tab.actionable_paths().into_iter().next()?;
        tab.entries.iter().find(|entry| entry.path == path).cloned()
    }

    /// Space, or the Quick Look button: open it from this window, or close it.
    /// Closing forgets the opener and a cursor move that was waiting.
    /// Opening follows the selection, not an unselected cursor.
    fn toggle_quick_look(&mut self, ctx: &egui::Context, win_idx: usize) {
        let sel = self.selection_preview_entry(win_idx);
        if !self.preview.open && sel.is_none() {
            return;
        }
        self.preview.toggle(ctx, sel.as_ref());
        if self.preview.open {
            self.remember_quick_look_opener(win_idx);
        } else {
            self.preview.dismiss();
        }
    }

    /// Show `entry` in Quick Look, opened from `win_idx`.
    /// This records that window. A click that only moves a selection does not.
    /// `edit` starts the text editor, the same as F4.
    fn open_quick_look(
        &mut self,
        ctx: &egui::Context,
        win_idx: usize,
        entry: &FileEntry,
        edit: bool,
    ) {
        self.preview.open = true;
        self.preview.load_entry(ctx, entry, true);
        if edit {
            if let crate::preview::PreviewContent::TextOrCode { is_editing, .. } =
                &mut self.preview.content
            {
                *is_editing = true;
            }
        }
        self.remember_quick_look_opener(win_idx);
    }

    /// The window that opened Quick Look is gone, so the preview closes too.
    fn close_quick_look_if_opener_gone(&mut self) {
        let Some(opener) = self.preview.opener else {
            return;
        };
        let alive = self
            .window_mgr
            .windows
            .iter()
            .any(|w| w.open && w.window_id == opener);
        if alive {
            return;
        }
        self.preview.dismiss();
    }

    fn show_link_copy_note(&mut self, win_idx: usize, pane_idx: usize, i18n: &I18n) {
        let Some(mut report) = self.window_mgr.windows[win_idx].panes[pane_idx]
            .active_tab_mut()
            .link_copy_note
            .take()
        else {
            return;
        };
        let dir = self.window_mgr.windows[win_idx].panes[pane_idx]
            .active_tab()
            .current_dir
            .clone();
        report
            .legacy
            .retain(|name| self.announced_legacy_names.insert(dir.join(name)));
        let text = i18n.status_link_copy_reclaimed(&report);
        if text.is_empty() {
            return;
        }
        if self.status_text.is_empty() {
            self.status_text = text;
        } else {
            self.status_text.push(' ');
            self.status_text.push_str(&text);
        }
    }

    /// One pane is on screen. Window methods that only see `min(1)` use this.
    fn remember_single_pane(&mut self) {
        let single = self.config.layout.pane_orientation == PaneOrientation::SinglePane;
        for win in &mut self.window_mgr.windows {
            win.single_pane = single;
        }
    }

    /// A custom menu or toolbar entry that needs the other pane: copy, move,
    /// folder sync, or file compare. One pane leaves that entry off.
    fn custom_side_copy_disabled(&self, command: &CustomMenuCommandType) -> bool {
        self.config.layout.pane_orientation == PaneOrientation::SinglePane
            && matches!(
                command,
                CustomMenuCommandType::BuiltInAction(
                    ToolbarActionKind::Copy
                        | ToolbarActionKind::Move
                        | ToolbarActionKind::DirectorySync
                        | ToolbarActionKind::FileCompare
                )
            )
    }

    /// Folder sync and file compare read the pane that is not drawn. One pane
    /// closes those dialogs so a switch from two panes cannot leave them up.
    fn close_side_pair_dialogs(&mut self) {
        if self.config.layout.pane_orientation != PaneOrientation::SinglePane {
            return;
        }
        if matches!(
            self.modal,
            ModalDialog::DirectorySyncView { .. } | ModalDialog::FileCompareView { .. }
        ) {
            self.modal = ModalDialog::None;
        }
    }

    /// Runs the open folder-sync dialog. One pane copies nothing and closes it,
    /// so the hidden folder is not a destination.
    fn sync_open_directories(&mut self) -> bool {
        if self.config.layout.pane_orientation == PaneOrientation::SinglePane {
            self.close_side_pair_dialogs();
            return false;
        }
        let (left_dir, right_dir, entries) = match &self.modal {
            ModalDialog::DirectorySyncView {
                left_dir,
                right_dir,
                entries,
            } => (left_dir.clone(), right_dir.clone(), entries.clone()),
            _ => return false,
        };
        let (synced, errors) = apply_directory_sync(&entries, &left_dir, &right_dir);
        let show_hidden = self.config.layout.show_hidden_files;
        self.window_mgr.refresh_all_windows(show_hidden);
        let i18n = I18n::new(self.config.language);
        let reports = link_copy_reports(&self.window_mgr);
        let mut text = i18n.status_synced(synced);
        for err in &errors {
            if let Some(note) = link_copy_status_text(&i18n, err, &reports) {
                text.push(' ');
                text.push_str(&note);
            }
        }
        self.status_text = text;
        self.modal = ModalDialog::None;
        true
    }

    /// A right-click copy or move queued until the menu closed.
    /// One pane drops it, so the click does not activate the hidden pane.
    fn apply_opposite_copy(
        &mut self,
        win: usize,
        pane: usize,
        sources: Vec<PathBuf>,
        is_move: bool,
    ) {
        if self.config.layout.pane_orientation == PaneOrientation::SinglePane {
            return;
        }
        if let Some(window) = self.window_mgr.windows.get_mut(win) {
            window.active_pane = pane;
        }
        self.copy_or_move_sources(win, is_move, sources);
    }

    /// Puts the active pane back after the switch keys, before F5/F6.
    fn reclamp_after_keys(&mut self, win_idx: usize) {
        let single = self.config.layout.pane_orientation == PaneOrientation::SinglePane;
        let noted = if let Some(win) = self.window_mgr.windows.get_mut(win_idx) {
            win.clamp_active_pane(single);
            Some(win.active_pane)
        } else {
            None
        };
        #[cfg(test)]
        {
            self.pane_after_key_clamp = noted;
        }
        #[cfg(not(test))]
        {
            let _ = noted;
        }
    }

    /// Carries a tab to the other pane. One pane does not: the tab stays where it is.
    fn move_tab_to_other_pane(&mut self, win_idx: usize, pane_idx: usize, tab_idx: usize) {
        let single = self.config.layout.pane_orientation == PaneOrientation::SinglePane;
        if let Some(win) = self.window_mgr.windows.get_mut(win_idx) {
            win.single_pane = single;
        }
        let other_pane = if pane_idx == 0 { 1 } else { 0 };
        let show_hidden = self.config.layout.show_hidden_files;
        self.window_mgr
            .move_tab_between_panes(win_idx, pane_idx, tab_idx, other_pane, show_hidden);
    }

    /// Ctrl+F5 copies and Ctrl+F6 moves into the other pane.
    /// One pane does nothing: there is no pane beside it.
    /// A file that is already at the destination goes through conflict analysis.
    pub fn perform_copy_or_move(&mut self, win_idx: usize, is_move: bool) {
        #[cfg(test)]
        COPY_OR_MOVE_CALLS.with(|calls| calls.set(calls.get().saturating_add(1)));
        let Some(win) = self.window_mgr.windows.get(win_idx) else {
            return;
        };
        let sources = win.active_pane().active_tab().actionable_paths();
        self.copy_or_move_sources(win_idx, is_move, sources);
    }

    /// Copy or move `sources` from the active pane of `win_idx` to the other pane.
    /// One pane returns here, so nothing reaches the pane that is not on screen.
    /// `sources` is the set captured when the gesture started, not a later read.
    fn copy_or_move_sources(&mut self, win_idx: usize, is_move: bool, sources: Vec<PathBuf>) {
        let single = self.config.layout.pane_orientation == PaneOrientation::SinglePane;
        let Some(dst_dir) = self
            .window_mgr
            .windows
            .get(win_idx)
            .and_then(|win| win.target_pane(single))
            .map(|pane| pane.active_tab().current_dir.clone())
        else {
            return;
        };
        let opener = self
            .window_mgr
            .windows
            .get(win_idx)
            .map(|win| win.window_id);
        let _ = self.transfer_into(is_move, sources, dst_dir, opener);
    }

    /// F5 / Ctrl+C, or F6 / Ctrl+X. An empty selection leaves the clipboard as it is.
    fn put_selection_on_clipboard(&mut self, win_idx: usize, op: ClipboardOp) {
        let Some(win) = self.window_mgr.windows.get(win_idx) else {
            return;
        };
        let sources = win.active_pane().active_tab().actionable_paths();
        self.put_paths_on_clipboard(op, sources);
    }

    fn put_paths_on_clipboard(&mut self, op: ClipboardOp, sources: Vec<PathBuf>) {
        if sources.is_empty() {
            return;
        }
        let i18n = I18n::new(self.config.language);
        match file_clipboard::set_files(&sources, op) {
            Ok(()) => {
                self.status_text = match op {
                    ClipboardOp::Copy => i18n.status_clipboard_copied(sources.len()),
                    ClipboardOp::Cut => i18n.status_clipboard_cut(sources.len()),
                };
            }
            Err(_) => self.status_text = i18n.status_clipboard_failed().to_string(),
        }
    }

    /// Ctrl+V. Files land in the active pane's folder.
    fn paste_into_active(&mut self, win_idx: usize) {
        let Some((dest, opener)) = self.window_mgr.windows.get(win_idx).map(|win| {
            (
                win.active_pane().active_tab().current_dir.clone(),
                win.window_id,
            )
        }) else {
            return;
        };
        self.paste_into(dest, Some(opener));
    }

    fn paste_into(&mut self, dest: PathBuf, opener: Option<usize>) {
        let i18n = I18n::new(self.config.language);
        let files = match file_clipboard::files() {
            Ok(Some(files)) => files,
            Ok(None) => {
                self.status_text = i18n.status_clipboard_empty().to_string();
                return;
            }
            Err(_) => {
                self.status_text = i18n.status_clipboard_failed().to_string();
                return;
            }
        };
        let is_cut = files.op == ClipboardOp::Cut;
        let paths = files.paths.clone();
        let counts = self.transfer_into(is_cut, files.paths, dest, opener);
        match file_clipboard::cut_clipboard_after(is_cut, counts) {
            file_clipboard::CutClipboard::ClearNow => {
                self.cut_clear_after_apply = None;
                let _ = file_clipboard::clear_if_cut_is(&paths);
            }
            file_clipboard::CutClipboard::AfterConflicts => {
                self.cut_clear_after_apply = Some(CutClear {
                    paths,
                    seen_applies: self.needle3.conflict_applies(),
                    seen_cancels: self.needle3.conflict_cancels(),
                });
            }
            file_clipboard::CutClipboard::Keep => {}
        }
    }

    /// After the conflict list from a cut paste has been applied, drop that
    /// cut if the clipboard was not replaced and the apply did not fail.
    fn finish_cut_clipboard(&mut self) {
        self.finish_cut_clipboard_with(self.needle3.last_conflict_failures());
    }

    /// `failures` is the apply's failure count from before settle drops it.
    fn finish_cut_clipboard_with(&mut self, failures: usize) {
        let Some(pending) = self.cut_clear_after_apply.clone() else {
            return;
        };
        // Cancel and a finished skip both end the cut. Sources that were not
        // moved stay on disk, and this paste no longer carries them.
        if self.needle3.conflict_cancels() != pending.seen_cancels {
            self.cut_clear_after_apply = None;
            let _ = file_clipboard::clear_if_cut_is(&pending.paths);
            return;
        }
        if self.needle3.conflict_applies() == pending.seen_applies
            || !self.needle3.pending_conflicts.is_empty()
        {
            return;
        }
        self.cut_clear_after_apply = None;
        if failures == 0 {
            let _ = file_clipboard::clear_if_cut_is(&pending.paths);
        }
    }

    /// Copy or move `sources` into `dst_dir`. A name that is already there
    /// goes through the same conflict list as a direct pane transfer.
    fn transfer_into(
        &mut self,
        is_move: bool,
        sources: Vec<PathBuf>,
        dst_dir: PathBuf,
        opener: Option<usize>,
    ) -> file_clipboard::TransferCounts {
        let is_ko = self.config.language == Language::Korean;
        let plan = file_clipboard::paste_plan(&sources, &dst_dir);
        let mut conflicts = Vec::new();
        let mut completed = 0usize;
        let mut failed = 0usize;
        let mut nested = 0usize;
        let mut link_errs = Vec::new();
        let mut plain_errs = Vec::new();
        let i18n = I18n::new(self.config.language);

        for job in plan.jobs {
            if crate::fs_engine::destination_is_inside_source(&job.source, &job.dest) {
                nested += 1;
                continue;
            }
            if job.dest.exists() && self.config.ai.local_ai_auto_conflict_check {
                conflicts.push(Needle3Engine::analyze_conflict(
                    &job.source,
                    &job.dest,
                    is_move,
                    is_ko,
                ));
            } else {
                let res = if is_move {
                    move_path(&job.source, &job.dest)
                } else {
                    copy_path_recursive(&job.source, &job.dest).map(|_| ())
                };
                match res {
                    Ok(()) => completed += 1,
                    Err(err) => {
                        failed += 1;
                        if link_copy_status_text(&i18n, &err, &[]).is_some() {
                            link_errs.push(err);
                        } else {
                            plain_errs.push(i18n.copy_error(&err));
                        }
                    }
                }
            }
        }

        let queued = conflicts.len();
        if !conflicts.is_empty() {
            self.needle3.pending_conflicts = conflicts;
            if let Some(id) = opener {
                self.needle3.note_modal_opener(id);
            }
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
        if nested > 0 {
            let note = i18n.status_copy_into_itself();
            if completed == 0 && queued == 0 && link_errs.is_empty() && failed == 0 {
                self.status_text = note.to_string();
            } else if !self.status_text.contains(note) {
                if !self.status_text.is_empty() {
                    self.status_text.push(' ');
                }
                self.status_text.push_str(note);
            }
        }
        if !link_errs.is_empty() {
            let reports = if completed > 0 {
                link_copy_reports(&self.window_mgr)
            } else {
                Vec::new()
            };
            let notes = link_errs
                .iter()
                .filter_map(|err| link_copy_status_text(&i18n, err, &reports))
                .collect::<Vec<_>>()
                .join(" ");
            if !notes.is_empty() {
                if self.status_text.is_empty() {
                    self.status_text = notes;
                } else {
                    self.status_text.push(' ');
                    self.status_text.push_str(&notes);
                }
            }
        }
        if !plain_errs.is_empty() {
            let notes = plain_errs.join(" ");
            if self.status_text.is_empty() {
                self.status_text = notes;
            } else {
                self.status_text.push(' ');
                self.status_text.push_str(&notes);
            }
        }
        file_clipboard::TransferCounts {
            completed,
            conflicts: queued,
            // A folder refused as inside itself is a failed item. A cut that
            // moved something else must keep the clipboard.
            failed: failed + nested,
        }
    }

    /// Keys go to a text field, or a dialog covers the window: then the file pane
    /// takes no shortcuts (F8 must not open a delete confirmation under a modal).
    fn shortcuts_blocked(&self, ctx: &egui::Context) -> bool {
        ctx.wants_keyboard_input() || self.modal_open()
    }

    fn handle_keyboard_shortcuts(&mut self, ctx: &egui::Context, win_idx: usize) {
        self.handle_keyboard_shortcuts_inner(ctx, win_idx);
    }

    /// Opens a keyboard, menu, or toolbar delete for the tab active in `win_idx`.
    /// An empty list does not open a dialog.
    fn ask_selection_delete(&mut self, win_idx: usize, targets: Vec<PathBuf>) {
        if targets.is_empty() {
            return;
        }
        let Some(win) = self.window_mgr.windows.get(win_idx) else {
            return;
        };
        let pane = win.active_pane.min(1);
        let window_id = win.window_id;
        let tab_id = win.panes[pane].active_tab().id;
        self.no_bin_delete = false;
        self.pending_trash.clear();
        self.open_confirm_delete(targets, DeleteOrigin::Selection, window_id, pane, tab_id);
    }

    /// Opens the permanent-delete question and records each target's file id.
    /// Yes later deletes a path only when that id is still the file.
    fn open_confirm_delete(
        &mut self,
        targets: Vec<PathBuf>,
        source: DeleteOrigin,
        window_id: usize,
        pane: usize,
        tab_id: u64,
    ) {
        self.confirm_ids = targets
            .iter()
            .map(|path| (path.clone(), crate::fs_engine::EntryStamp::capture(path)))
            .collect();
        self.modal = ModalDialog::ConfirmDelete {
            targets,
            source,
            window_id,
            pane,
            tab_id,
        };
    }

    /// The file at `path` is still the one recorded when the dialog opened.
    /// No recorded id, or a volume that gives none, is not that file.
    fn confirmed_still_same(&self, path: &Path) -> bool {
        confirmed_stamp_matches(self.stamp_for(path), path)
    }

    fn stamp_for(&self, path: &Path) -> Option<&crate::fs_engine::EntryStamp> {
        self.confirm_ids
            .iter()
            .find(|(saved, _)| same_user_path(saved, path))
            .and_then(|(_, stamp)| stamp.as_ref())
    }

    /// Delete and the Delete menu. A volume with a trash gets the files with
    /// no dialog. A volume without one asks, then deletes those for good.
    fn trash_active_selection(&mut self, win_idx: usize) {
        let Some(win) = self.window_mgr.windows.get(win_idx) else {
            return;
        };
        let targets = win.active_pane().active_tab().actionable_paths();
        if targets.is_empty() {
            return;
        }
        let pane = win.active_pane.min(1);
        let window_id = win.window_id;
        let tab_id = win.panes[pane].active_tab().id;
        self.trash_from_origin(targets, DeleteOrigin::Selection, window_id, pane, tab_id);
    }

    fn trash_from_origin(
        &mut self,
        targets: Vec<PathBuf>,
        source: DeleteOrigin,
        window_id: usize,
        pane: usize,
        tab_id: u64,
    ) {
        let i18n = I18n::new(self.config.language);
        let reach = self.delete_targets(&targets, source, window_id, pane, tab_id);
        let DeleteTargets::Paths(paths) = reach else {
            self.status_text = delete_sentence(&i18n, delete_question(&reach));
            return;
        };
        let mut trashable = Vec::new();
        let mut no_bin = Vec::new();
        for path in paths {
            if !path_present(&path) {
                continue;
            }
            if crate::trash::has_bin(&path) {
                trashable.push(path);
            } else {
                no_bin.push(path);
            }
        }
        if trashable.is_empty() && no_bin.is_empty() {
            self.status_text = i18n.delete_already_gone().to_string();
            return;
        }
        if !no_bin.is_empty() {
            self.no_bin_delete = true;
            self.pending_trash = trashable;
            self.open_confirm_delete(no_bin, source, window_id, pane, tab_id);
            return;
        }
        let counts = self.commit_trash(&trashable);
        if !counts.no_bin.is_empty() {
            // `renameat2` is missing after `has_bin` said yes. Only that
            // `Unsupported` opens this dialog. A refused trash is a failure
            // and leaves the file. Cancel leaves this file too.
            self.no_bin_delete = true;
            self.pending_trash.clear();
            self.open_confirm_delete(counts.no_bin.clone(), source, window_id, pane, tab_id);
            if counts.trashed > 0 || counts.failed > 0 || counts.untracked > 0 {
                self.status_text = trash_status(&i18n, counts);
            }
            return;
        }
        self.status_text = trash_status(&i18n, counts);
    }

    /// Moves `paths` into the trash in one batch and remembers it for Ctrl+Z.
    /// An untracked batch is remembered too, so Ctrl+Z does not undo an older one.
    /// [`TrashError::Unsupported`] is not a failure count: the file is still
    /// there, and the caller opens the permanent-delete question. Every other
    /// error, including [`TrashError::Refused`] and [`TrashError::NoBin`],
    /// counts as a failure and leaves the file.
    fn commit_trash(&mut self, paths: &[PathBuf]) -> TrashCounts {
        let batch = crate::trash::trash_many(paths);
        // A path that left the folder, including an untracked move, clears a cut.
        let removed: Vec<_> = batch
            .recorded
            .iter()
            .map(|item| item.original.clone())
            .chain(batch.untracked.iter().cloned())
            .collect();
        let trashed = batch.recorded.len();
        let mut no_bin = Vec::new();
        let mut failed = 0usize;
        for (path, err) in batch.failed {
            if matches!(err, crate::trash::TrashError::Unsupported) && path_present(&path) {
                no_bin.push(path);
            } else {
                failed += 1;
            }
        }
        let untracked = batch.untracked.len();
        if !batch.recorded.is_empty() {
            self.trash_undo.push(TrashUndoBatch {
                seq: crate::fs_engine::next_undo_seq(),
                kind: TrashUndoKind::Recorded(batch.recorded),
            });
        } else if untracked > 0 {
            self.trash_undo.push(TrashUndoBatch {
                seq: crate::fs_engine::next_undo_seq(),
                kind: TrashUndoKind::Unrecorded(untracked),
            });
        }
        if !removed.is_empty() {
            self.clear_cut_if_removed(&removed);
            self.window_mgr
                .refresh_all_windows(self.config.layout.show_hidden_files);
        }
        TrashCounts {
            trashed,
            failed,
            untracked,
            no_bin,
        }
    }

    /// Any cut path that was trashed or deleted clears the whole cut.
    fn clear_cut_if_removed(&self, removed: &[PathBuf]) {
        let Ok(Some(files)) = file_clipboard::files() else {
            return;
        };
        if files.op != ClipboardOp::Cut {
            return;
        }
        if files
            .paths
            .iter()
            .any(|path| removed.iter().any(|got| same_user_path(got, path)))
        {
            let _ = file_clipboard::clear_if_cut_is(&files.paths);
        }
    }

    /// Ctrl+Z undoes the newest of trash, rename, and organize.
    fn undo_latest_file_op(&mut self) {
        let trash = self.trash_undo.last().map(|batch| batch.seq);
        let organize = self.needle3.latest_organize_seq();
        let rename = self.needle3.latest_rename_seq();
        let newest = [trash, organize, rename].into_iter().flatten().max();
        let Some(newest) = newest else {
            self.status_text = I18n::new(self.config.language)
                .status_nothing_to_undo()
                .to_string();
            return;
        };
        if trash == Some(newest) {
            self.undo_trash();
            return;
        }
        let is_ko = self.config.language == Language::Korean;
        let i18n = I18n::new(self.config.language);
        let restored = if organize == Some(newest) {
            self.needle3.undo_last_organize(is_ko)
        } else {
            self.needle3.undo_last_rename(is_ko)
        };
        let failed = self.needle3.last_undo_failures;
        self.status_text = if failed == 0 {
            i18n.status_restored(restored)
        } else if restored == 0 {
            i18n.status_restore_failed(failed)
        } else {
            format!(
                "{} {}",
                i18n.status_restored(restored),
                i18n.status_restore_failed(failed)
            )
        };
        if restored > 0 {
            self.window_mgr
                .refresh_all_windows(self.config.layout.show_hidden_files);
        }
    }

    /// Put the newest trash batch back. A taken name asks replace, skip, or
    /// cancel. Replace sends the file that is there to the trash first.
    fn undo_trash(&mut self) {
        let i18n = I18n::new(self.config.language);
        let Some(batch) = self.trash_undo.pop() else {
            self.status_text = i18n.status_nothing_to_undo().to_string();
            return;
        };
        let items = match batch.kind {
            TrashUndoKind::Unrecorded(n) => {
                self.status_text = i18n.status_trash_untracked(n);
                return;
            }
            TrashUndoKind::Recorded(items) => items,
        };
        let mut restored_paths = Vec::new();
        let mut retry = Vec::new();
        let mut conflicts = Vec::new();
        let mut failed = 0usize;
        let mut gone = 0usize;
        for item in items.into_iter().rev() {
            match crate::trash::restore(&item) {
                Ok(()) => restored_paths.push(item.original.clone()),
                Err(crate::trash::TrashError::Conflict) => conflicts.push(item),
                Err(crate::trash::TrashError::Gone) => gone += 1,
                Err(_) => {
                    failed += 1;
                    retry.push(item);
                }
            }
        }
        if !retry.is_empty() {
            self.trash_undo.push(TrashUndoBatch {
                seq: crate::fs_engine::next_undo_seq(),
                kind: TrashUndoKind::Recorded(retry),
            });
        }
        let restored = restored_paths.len();
        if !conflicts.is_empty() {
            self.modal = ModalDialog::TrashRestore {
                occupant: occupant_stamp(&conflicts),
                pending: conflicts.clone(),
                ask_permanent: false,
            };
            self.status_text = i18n.status_restore_blocked(conflicts.len());
        } else if failed == 0 && restored == 0 && gone > 0 {
            self.status_text = i18n.status_restore_already_gone().to_string();
        } else if failed == 0 && restored > 0 && gone > 0 {
            self.status_text = i18n.status_restored_some_gone(restored, gone);
        } else if failed == 0 {
            self.status_text = i18n.status_restored(restored);
        } else if restored == 0 && gone > 0 {
            self.status_text = i18n.status_restore_failed_some_gone(failed, gone);
        } else if restored == 0 {
            self.status_text = i18n.status_restore_failed(failed);
        } else if gone > 0 {
            self.status_text = i18n.status_restored_failed_some_gone(restored, failed, gone);
        } else {
            self.status_text = format!(
                "{} {}",
                i18n.status_restored(restored),
                i18n.status_restore_failed(failed)
            );
        }
        if restored > 0 {
            self.window_mgr
                .refresh_all_windows(self.config.layout.show_hidden_files);
            self.select_restored(&restored_paths);
        }
    }

    /// After a refresh, the restored names are the selection, like Explorer.
    fn select_restored(&mut self, paths: &[PathBuf]) {
        for win in &mut self.window_mgr.windows {
            for pane in &mut win.panes {
                let tab = pane.active_tab_mut();
                let hits: Vec<usize> = tab
                    .entries
                    .iter()
                    .enumerate()
                    .filter(|(_, entry)| paths.iter().any(|path| same_user_path(path, &entry.path)))
                    .map(|(index, _)| index)
                    .collect();
                if hits.is_empty() {
                    continue;
                }
                tab.selected_idx = hits[0];
                tab.select_only(hits[0]);
                for index in hits.iter().skip(1) {
                    if let Some(entry) = tab.entries.get(*index) {
                        tab.marked_paths.insert(entry.path.clone());
                    }
                }
            }
        }
    }

    /// Replace sends the file that is there to the trash, then restores.
    /// A volume with no trash does not delete until the caller has confirmed.
    /// `occupant` is the id recorded when the question opened. A different file,
    /// or a volume that gives no id, is left in place and is not restored over.
    fn restore_over(
        &mut self,
        item: &crate::trash::Trashed,
        permanent: bool,
        occupant: Option<&crate::fs_engine::EntryStamp>,
    ) -> RestoreOver {
        if path_present(&item.original) {
            if !confirmed_stamp_matches(occupant, &item.original) {
                return RestoreOver::Changed;
            }
            if !permanent && !crate::trash::has_bin(&item.original) {
                return RestoreOver::NeedPermanent;
            }
            if permanent {
                let removed = delete_path(&item.original).ok() == Some(true);
                if !removed && path_present(&item.original) {
                    return RestoreOver::Failed;
                }
                if removed {
                    self.clear_cut_if_removed(std::slice::from_ref(&item.original));
                }
            } else {
                let batch = crate::trash::trash_many(std::slice::from_ref(&item.original));
                let left = batch.recorded.is_empty() && batch.untracked.is_empty();
                if !batch.failed.is_empty() {
                    return RestoreOver::Failed;
                }
                if !batch.recorded.is_empty() {
                    self.trash_undo.push(TrashUndoBatch {
                        seq: crate::fs_engine::next_undo_seq(),
                        kind: TrashUndoKind::Recorded(batch.recorded),
                    });
                } else if !batch.untracked.is_empty() {
                    self.trash_undo.push(TrashUndoBatch {
                        seq: crate::fs_engine::next_undo_seq(),
                        kind: TrashUndoKind::Unrecorded(batch.untracked.len()),
                    });
                }
                if left && path_present(&item.original) {
                    return RestoreOver::Failed;
                }
            }
        }
        match crate::trash::restore(item) {
            Ok(()) => {
                self.window_mgr
                    .refresh_all_windows(self.config.layout.show_hidden_files);
                self.select_restored(std::slice::from_ref(&item.original));
                RestoreOver::Done
            }
            Err(_) => RestoreOver::Failed,
        }
    }

    /// The paths confirm may remove, using the same rule as the question.
    ///
    /// A context-menu delete is the stored row. A selection delete is the stored
    /// paths that are still on that tab's `actionable_paths`. A closed window
    /// (`open == false`) is not that tab, so the reach is empty.
    ///
    /// Comparison ignores a trailing separator and, on a case-insensitive
    /// volume, letter case. The path confirm deletes is the row's `entry.path`,
    /// not the spelling stored in the dialog. A symlink is matched by its own
    /// name and is not followed.
    fn delete_targets(
        &self,
        targets: &[PathBuf],
        source: DeleteOrigin,
        window_id: usize,
        pane: usize,
        tab_id: u64,
    ) -> DeleteTargets {
        let reached = match source {
            DeleteOrigin::ContextRow => {
                Some(self.context_row_paths(window_id, pane, tab_id, targets))
            }
            DeleteOrigin::Selection => self.selection_paths(window_id, pane, tab_id, targets),
        };
        match reached {
            None => DeleteTargets::TabMissing,
            Some(paths) if paths.is_empty() => {
                let gone = !targets.is_empty() && targets.iter().all(|path| !path_present(path));
                if gone {
                    DeleteTargets::AlreadyGone
                } else {
                    DeleteTargets::LeftTheList
                }
            }
            Some(paths) => DeleteTargets::Paths(paths),
        }
    }

    /// The tab that opened the dialog, while its window is still open.
    ///
    /// A secondary window that `close_window` has closed stays in the list with
    /// `open == false` until the frame drops it. That is the same as a root
    /// window, which is removed at once: the opening window is gone, so a
    /// selection delete removes nothing.
    fn opening_tab(
        &self,
        window_id: usize,
        pane: usize,
        tab_id: u64,
    ) -> Option<&crate::tabs_windows::TabState> {
        let window = self
            .window_mgr
            .windows
            .iter()
            .find(|window| window.window_id == window_id && window.open)?;
        window
            .panes
            .get(pane)?
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
    }

    /// A right-click deletes the stored row even after the window is gone.
    /// While the row is still listed, the path is that row's, not the spelling
    /// the dialog kept.
    fn context_row_paths(
        &self,
        window_id: usize,
        pane: usize,
        tab_id: u64,
        targets: &[PathBuf],
    ) -> Vec<PathBuf> {
        let Some(tab) = self.opening_tab(window_id, pane, tab_id) else {
            return targets.to_vec();
        };
        let mut out = Vec::new();
        for stored in targets {
            let path = listed_entry_path(tab, stored).unwrap_or_else(|| stored.clone());
            push_unique_path(&mut out, path);
        }
        out
    }

    /// Stored paths that are still actionable, as the list spells them.
    fn selection_paths(
        &self,
        window_id: usize,
        pane: usize,
        tab_id: u64,
        targets: &[PathBuf],
    ) -> Option<Vec<PathBuf>> {
        let tab = self.opening_tab(window_id, pane, tab_id)?;
        let actionable = tab.actionable_paths();
        let mut out = Vec::new();
        for stored in targets {
            let Some(path) = listed_entry_path(tab, stored) else {
                continue;
            };
            if actionable.iter().any(|item| item == &path) {
                push_unique_path(&mut out, path);
            }
        }
        Some(out)
    }

    /// A dialog of the app or of the installer hub is open. The rest of the UI is
    /// drawn inert meanwhile.
    fn modal_open(&self) -> bool {
        !matches!(self.modal, ModalDialog::None) || self.needle3.runtime.dialog_open()
    }

    /// Drop scroll requests and measurements for windows, panes, or tabs that
    /// are gone. A replaced root keeps its own id, so its list is left alone.
    fn prune_list_scroll(&mut self) {
        let mut panes = std::collections::HashSet::new();
        let mut tabs = std::collections::HashSet::new();
        for window in &self.window_mgr.windows {
            if !window.open {
                continue;
            }
            for (pane_idx, pane) in window.panes.iter().enumerate() {
                panes.insert((window.window_id, pane_idx));
                for tab in &pane.tabs {
                    tabs.insert((window.window_id, pane_idx, tab.id));
                }
            }
        }
        self.scroll_reveal.retain(|key, _| tabs.contains(key));
        self.pane_list_view.retain(|key, _| panes.contains(key));
    }

    /// PageUp/PageDown step: the rows that meet the viewport, from the last frame.
    fn rows_for_page(&self, ctx: &egui::Context, win_idx: usize) -> usize {
        let Some(window) = self.window_mgr.windows.get(win_idx) else {
            return 1;
        };
        let pane_idx = window.active_pane;
        let total = window.active_pane().active_tab().entries.len();
        let Some(view) = self.pane_list_view.get(&(window.window_id, pane_idx)) else {
            return 1;
        };
        let offset = egui::scroll_area::State::load(ctx, view.scroll_id)
            .map(|state| state.offset.y)
            .unwrap_or(0.0);
        rows_in_view(offset, view.viewport_h, view.row_h, total)
    }

    /// A selection drag whose folder listing changed is cancelled here, before
    /// keys and the toolbar read `actionable_paths`. The selection returns to
    /// the press, the band is dropped, and a later release does not apply it.
    /// A touch that is scrolling, and a press that has not become a drag, stay
    /// for the list to handle while it is drawn.
    fn settle_changed_listing(&mut self) {
        let Some(press) = self.list_press.as_ref() else {
            return;
        };
        if press.scrolling {
            return;
        }
        let place = press.place;
        let press_epoch = press.epoch;
        if !list_drag_is(&self.list_drag, place.window_id, place.pane_idx) {
            return;
        }
        let changed = self
            .window_mgr
            .windows
            .iter()
            .find(|win| win.window_id == place.window_id)
            .and_then(|win| win.panes.get(place.pane_idx))
            .and_then(|pane| pane.tabs.iter().find(|tab| tab.id == place.tab_id))
            .is_some_and(|tab| tab.listing_epoch != press_epoch);
        if !changed {
            return;
        }
        let Some(press) = self.list_press.take() else {
            return;
        };
        if let Some(tab) = self
            .window_mgr
            .windows
            .iter_mut()
            .find(|win| win.window_id == place.window_id)
            .and_then(|win| win.panes.get_mut(place.pane_idx))
            .and_then(|pane| pane.tabs.iter_mut().find(|tab| tab.id == place.tab_id))
        {
            tab.restore_drag(press.snapshot);
        }
        self.list_drag = None;
        self.list_drag_cancelled = true;
        self.status_text =
            crate::i18n::I18n::new(self.config.language).drag_cancelled_listing_changed();
    }

    fn handle_keyboard_shortcuts_inner(&mut self, ctx: &egui::Context, win_idx: usize) {
        #[cfg(test)]
        {
            self.pane_right_after_keys = None;
            self.pane_after_key_clamp = None;
            self.key_asked_copy = false;
            self.key_asked_move = false;
        }
        if self.shortcuts_blocked(ctx) {
            return;
        }
        self.remember_single_pane();
        let single = self.config.layout.pane_orientation == PaneOrientation::SinglePane;
        if let Some(win) = self.window_mgr.windows.get_mut(win_idx) {
            win.clamp_active_pane(single);
        }

        let show_hidden = self.config.layout.show_hidden_files;
        let mut file_action = None;
        let mut asked_copy = false;
        let mut asked_move = false;
        let mut pane_right_after_keys: Option<usize> = None;
        let mut trigger_mkdir = false;
        let mut trigger_new_tab = false;
        let mut trigger_new_win = false;
        let mut trigger_toggle_preview = false;
        let mut trigger_open_preview = false;
        let mut trigger_edit_preview = false;

        // One Space, Delete, F8, or Ctrl+Z for the whole frame. Embedded windows
        // share this input, so a later window must not act on the same press.
        let targets_ready = self
            .window_mgr
            .windows
            .get(win_idx)
            .is_some_and(|win| !win.active_pane().active_tab().actionable_paths().is_empty());
        let (space, trigger_trash, trigger_permanent, trigger_undo) = ctx.input_mut(|i| {
            let space = i.consume_key(egui::Modifiers::NONE, egui::Key::Space);
            // `consume_key` ignores an extra Shift, so Shift+Delete is checked
            // first. Alt stays out. A window with nothing to delete does not
            // take the key, so another window in the same frame still can.
            let allow = !i.modifiers.alt && targets_ready;
            let permanent = allow
                && (i.consume_key(egui::Modifiers::SHIFT, egui::Key::Delete)
                    || i.consume_key(egui::Modifiers::SHIFT, egui::Key::F8));
            let trash = allow
                && (i.consume_key(egui::Modifiers::NONE, egui::Key::Delete)
                    || i.consume_key(egui::Modifiers::NONE, egui::Key::F8));
            let undo = !i.modifiers.shift
                && !i.modifiers.alt
                && i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z);
            (space, trash, permanent, undo)
        });
        let page = self.rows_for_page(ctx, win_idx);
        ctx.input(|i| {
            if space {
                trigger_toggle_preview = true;
            }
            if i.key_pressed(egui::Key::F3) {
                trigger_open_preview = true;
            }
            if i.key_pressed(egui::Key::F4) {
                trigger_edit_preview = true;
            }
            if file_action.is_none() {
                file_action = pressed_pane_action(i);
                // Ctrl+F5 / Ctrl+F6 are the other-pane copy and move.
                // One pane has no other pane, so those keys do not count.
                match file_action {
                    Some(file_clipboard::PaneAction::CopyToOtherPane) if !single => {
                        asked_copy = true;
                    }
                    Some(file_clipboard::PaneAction::MoveToOtherPane) if !single => {
                        asked_move = true;
                    }
                    _ => {}
                }
            }
            if i.key_pressed(egui::Key::F7) {
                trigger_mkdir = true;
            }
            if i.modifiers.ctrl && i.key_pressed(egui::Key::T) {
                trigger_new_tab = true;
            }
            if i.modifiers.ctrl && i.key_pressed(egui::Key::N) {
                trigger_new_win = true;
            }

            if let Some(win) = self.window_mgr.windows.get_mut(win_idx) {
                let window_id = win.window_id;
                let pane_idx = win.active_pane;
                let tab = win.active_pane_mut().active_tab_mut();
                let tab_id = tab.id;
                let before = tab.selected_idx;
                let mut revealed: Option<usize> = None;
                // Plain movement selects only the landed row. Shift extends
                // from the anchor. Ctrl without Shift moves the focus and
                // leaves the selection. Left, right, and Tab switch panes
                // only when both panes are on screen.
                let shift = i.modifiers.shift;
                let primary = i.modifiers.command;
                let len = tab.entries.len();
                let step = |delta: isize| -> usize {
                    if len == 0 {
                        return 0;
                    }
                    let cursor = before.min(len - 1) as isize;
                    (cursor + delta).clamp(0, len as isize - 1) as usize
                };
                let land = |tab: &mut crate::tabs_windows::TabState, end: usize| {
                    tab.move_selection(end, shift, primary);
                };
                if i.key_pressed(egui::Key::ArrowDown) {
                    land(tab, step(1));
                    revealed = Some(tab.selected_idx);
                } else if i.key_pressed(egui::Key::ArrowUp) {
                    land(tab, step(-1));
                    revealed = Some(tab.selected_idx);
                } else if i.key_pressed(egui::Key::PageDown) {
                    land(tab, step(page as isize));
                    revealed = Some(tab.selected_idx);
                } else if i.key_pressed(egui::Key::PageUp) {
                    land(tab, step(-(page as isize)));
                    revealed = Some(tab.selected_idx);
                } else if i.key_pressed(egui::Key::Home) {
                    if len == 0 {
                        tab.selected_idx = 0;
                    } else {
                        land(tab, 0);
                    }
                    revealed = Some(tab.selected_idx);
                } else if i.key_pressed(egui::Key::End) && len > 0 {
                    land(tab, len - 1);
                    revealed = Some(tab.selected_idx);
                } else if i.key_pressed(egui::Key::Insert) {
                    tab.toggle_mark_current();
                    revealed = Some(tab.selected_idx);
                } else if primary && !shift && i.key_pressed(egui::Key::Space) {
                    tab.toggle_mark_at(tab.selected_idx);
                } else if primary && !shift && i.key_pressed(egui::Key::A) {
                    tab.select_all_files();
                } else if i.key_pressed(egui::Key::Backspace) {
                    tab.go_up(show_hidden);
                } else if i.key_pressed(egui::Key::ArrowLeft) {
                    if !single {
                        win.active_pane = 0;
                    }
                } else if i.key_pressed(egui::Key::ArrowRight) {
                    if !single {
                        win.active_pane = 1;
                    }
                } else if i.key_pressed(egui::Key::Tab) && !i.modifiers.ctrl {
                    if !single {
                        win.active_pane = (win.active_pane + 1) % 2;
                    }
                } else if i.key_pressed(egui::Key::Enter) {
                    if let Some(entry) = tab.selected_entry().cloned() {
                        if entry.is_dir {
                            tab.navigate_to(entry.path, show_hidden);
                        } else {
                            trigger_open_preview = true;
                        }
                    }
                }
                if let Some(row) = revealed.filter(|row| *row != before) {
                    self.scroll_reveal
                        .insert((window_id, pane_idx, tab_id), row);
                }
                pane_right_after_keys = Some(win.active_pane);
            }
        });
        #[cfg(test)]
        {
            self.pane_right_after_keys = pane_right_after_keys;
            self.key_asked_copy = asked_copy;
            self.key_asked_move = asked_move;
        }
        #[cfg(not(test))]
        {
            let _ = (pane_right_after_keys, asked_copy, asked_move);
        }

        // A pane switch in this same frame must not survive into F5/F6.
        self.reclamp_after_keys(win_idx);

        if trigger_toggle_preview {
            self.toggle_quick_look(ctx, win_idx);
        }
        if trigger_open_preview {
            if let Some(sel) = self.selection_preview_entry(win_idx) {
                self.open_quick_look(ctx, win_idx, &sel, false);
            }
        }
        if trigger_edit_preview {
            if let Some(sel) = self.selection_preview_entry(win_idx) {
                self.open_quick_look(ctx, win_idx, &sel, true);
            }
        }
        match file_action {
            Some(file_clipboard::PaneAction::Copy) => {
                self.put_selection_on_clipboard(win_idx, ClipboardOp::Copy);
            }
            Some(file_clipboard::PaneAction::Cut) => {
                self.put_selection_on_clipboard(win_idx, ClipboardOp::Cut);
            }
            Some(file_clipboard::PaneAction::Paste) => self.paste_into_active(win_idx),
            Some(file_clipboard::PaneAction::CopyToOtherPane) if !single => {
                self.perform_copy_or_move(win_idx, false);
            }
            Some(file_clipboard::PaneAction::MoveToOtherPane) if !single => {
                self.perform_copy_or_move(win_idx, true);
            }
            Some(
                file_clipboard::PaneAction::CopyToOtherPane
                | file_clipboard::PaneAction::MoveToOtherPane,
            ) => {}
            None => {}
        }
        if trigger_mkdir {
            self.modal = ModalDialog::CreateFolder {
                parent_dir: self.active_dir(win_idx),
                folder_name: "New_Folder".to_string(),
            };
        }
        if trigger_permanent {
            if let Some(win) = self.window_mgr.windows.get(win_idx) {
                let targets = win.active_pane().active_tab().actionable_paths();
                self.ask_selection_delete(win_idx, targets);
            }
        } else if trigger_trash {
            self.trash_active_selection(win_idx);
        }
        if trigger_undo {
            self.undo_latest_file_op();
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
            self.open_window(win_idx, None);
        }

        // While Quick Look is open, only the window that opened it may change the
        // file on show. Another window's keys must not replace that file.
        if !self.preview.open || self.quick_look_opener_index() == Some(win_idx) {
            let current_sel = self.selection_preview_entry(win_idx);
            self.preview.sync_with_selection(ctx, current_sel.as_ref());
        }
    }

    /// Windows whose results may still be shown.
    ///
    /// A child whose viewport asked to close in this frame is left out. That
    /// close is applied later, when the secondary windows are removed, so a
    /// result polled before then would otherwise land on a window that is
    /// already going. The root is not left out here: its close was already
    /// applied, and after a handover the viewport can still say
    /// `close_requested` while the new root is the window now at index 0.
    fn open_ids_for_ai(&self, ctx: &egui::Context) -> Vec<usize> {
        self.window_mgr
            .windows
            .iter()
            .enumerate()
            .filter(|(idx, window)| {
                window.open
                    && (*idx == 0
                        || !Self::viewport_close_requested(
                            ctx,
                            Self::secondary_viewport(window.window_id),
                        ))
            })
            .map(|(_, window)| window.window_id)
            .collect()
    }

    /// Remembers which windows are still open, then takes any AI answer that
    /// has arrived. A closed window's answer is discarded here. The request
    /// is not cancelled and the supervisor is not touched.
    fn poll_ai_results(&mut self, ctx: &egui::Context, entries: &[crate::fs_engine::FileEntry]) {
        let open = self.open_ids_for_ai(ctx);
        self.large_ai.set_open_windows(&open);
        self.needle3.set_open_windows(&open);
        let is_ko = self.config.language == Language::Korean;
        self.needle3.flush_held_results(ctx, entries, is_ko);
        self.large_ai.poll(&self.config.ai, is_ko);
        // A plan and a script can both be finished already. One call takes one.
        let mut finished = false;
        while self.large_ai.poll_execution(is_ko) {
            finished = true;
        }
        if finished {
            self.window_mgr
                .refresh_all_windows(self.config.layout.show_hidden_files);
        }
        self.poll_ai_flights(&open);
    }

    fn poll_ai_flights(&mut self, open: &[usize]) {
        let mut pending = Vec::new();
        for flight in std::mem::take(&mut self.ai_flights) {
            match flight.rx.try_recv() {
                Ok(update) => self.apply_ai_screen(flight.window_id, update, Some(open)),
                Err(std::sync::mpsc::TryRecvError::Empty) => pending.push(flight),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {}
            }
        }
        self.ai_flights = pending;
    }

    /// A result the test can deliver later, tagged with `window_id`.
    #[cfg(test)]
    fn begin_ai_result(&mut self, window_id: usize) -> std::sync::mpsc::Sender<AiScreen> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.ai_flights.push(AiUiFlight { window_id, rx });
        tx
    }

    /// Shows `update` for `window_id`, or drops it when that window is gone.
    /// The answer has already been taken off the channel.
    fn apply_ai_screen(&mut self, window_id: usize, update: AiScreen, open: Option<&[usize]>) {
        if !crate::ai_window::ai_result_visible(open, Some(window_id)) {
            return;
        }
        match update {
            AiScreen::Status(text) => self.status_text = text,
            AiScreen::Notice(text) => self.needle3.show_result_notice(text),
        }
    }

    fn execute_toolbar_action(
        &mut self,
        action: ToolbarActionKind,
        ctx: &egui::Context,
        win_idx: usize,
    ) {
        let is_ko = self.config.language == Language::Korean;
        let show_hidden = self.config.layout.show_hidden_files;
        if let Some(id) = self.window_mgr.windows.get(win_idx).map(|w| w.window_id) {
            self.needle3.set_origin(id);
            self.large_ai.set_origin(id);
        }

        match action {
            ToolbarActionKind::NewFolder => {
                self.modal = ModalDialog::CreateFolder {
                    parent_dir: self.active_dir(win_idx),
                    folder_name: "New_Folder".to_string(),
                };
            }
            ToolbarActionKind::NewFile => {
                self.modal = ModalDialog::CreateFile {
                    parent_dir: self.active_dir(win_idx),
                    file_name: "notes.txt".to_string(),
                    initial_content: String::new(),
                };
            }
            ToolbarActionKind::Copy => {
                self.put_selection_on_clipboard(win_idx, ClipboardOp::Copy);
            }
            ToolbarActionKind::Move => {
                self.perform_copy_or_move(win_idx, true);
            }
            ToolbarActionKind::Delete => {
                self.trash_active_selection(win_idx);
            }
            ToolbarActionKind::QuickPreview => {
                self.toggle_quick_look(ctx, win_idx);
            }
            ToolbarActionKind::SearchFiles => {
                self.modal = ModalDialog::FileSearchModal {
                    root_dir: self.active_dir(win_idx),
                    name_query: String::new(),
                    content_query: String::new(),
                    use_regex: false,
                    results: Vec::new(),
                };
            }
            ToolbarActionKind::PackZip => {
                let paths = self.window_mgr.windows[win_idx]
                    .active_pane()
                    .active_tab()
                    .actionable_paths();
                if !paths.is_empty() {
                    let out_zip = unused_zip_path(&self.active_dir(win_idx), "archive");
                    match pack_to_zip(&paths, &out_zip) {
                        Ok(cnt) => {
                            self.status_text =
                                format!("Packed {} files into {}", cnt, out_zip.display());
                            self.window_mgr.refresh_all_windows(show_hidden);
                        }
                        Err(err) => self.status_text = err,
                    }
                }
            }
            ToolbarActionKind::DirectorySync => {
                if self.config.layout.pane_orientation == PaneOrientation::SinglePane {
                    return;
                }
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
            }
            ToolbarActionKind::FileCompare => {
                if self.config.layout.pane_orientation == PaneOrientation::SinglePane {
                    return;
                }
                let one = |pane: usize| {
                    let paths = self.window_mgr.windows[win_idx].panes[pane]
                        .active_tab()
                        .actionable_paths();
                    if paths.len() == 1 {
                        paths.into_iter().next()
                    } else {
                        None
                    }
                };
                if let (Some(left), Some(right)) = (one(0), one(1)) {
                    if let Ok(result) = compare_two_files(&left, &right) {
                        self.modal = ModalDialog::FileCompareView { result };
                    }
                }
            }
            ToolbarActionKind::Checksum => {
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
            }
            ToolbarActionKind::AiOrganize => {
                // A held answer is about to be drawn on the current plan.
                // Opening organize from the toolbar or the sidebar would
                // rebuild that plan in the same gap execute is already blocked.
                if !self.needle3.organize_answer_held() {
                    self.remember_modal_opener(win_idx);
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
            }
            ToolbarActionKind::AiRename => {
                self.remember_modal_opener(win_idx);
                let entries = self.window_mgr.windows[win_idx]
                    .active_pane()
                    .active_tab()
                    .entries
                    .clone();
                self.needle3.generate_rename_plan(&entries, is_ko);
                self.needle3.open_modal = true;
                self.needle3.active_tab = 1;
            }
            ToolbarActionKind::AiConflict => {
                self.remember_modal_opener(win_idx);
                self.needle3.open_modal = true;
                self.needle3.active_tab = 2;
            }
            ToolbarActionKind::AiModelHub => {
                self.remember_modal_opener(win_idx);
                self.needle3.open_modal = true;
                self.needle3.active_tab = 3;
            }
            ToolbarActionKind::AiSidebarToggle => {
                if self.config.ai.large_ai_enabled {
                    self.ai_panel_open = !self.ai_panel_open;
                } else {
                    // Nothing to show yet: the AI settings say how to turn it on.
                    self.ai_settings.open = true;
                }
            }
            ToolbarActionKind::OpenTerminal => {
                let dir = self.active_dir(win_idx);
                self.tty_mgr.active_session_mut().set_cwd(&dir);
                self.config.layout.tty_position = match self.config.layout.tty_position {
                    DockPosition::Hidden => DockPosition::Bottom,
                    _ => DockPosition::Hidden,
                };
                let _ = self.config.save();
            }
            ToolbarActionKind::PaneModeToggle => {
                self.config.layout.pane_orientation = match self.config.layout.pane_orientation {
                    PaneOrientation::SinglePane => PaneOrientation::HorizontalDual,
                    _ => PaneOrientation::SinglePane,
                };
                let _ = self.config.save();
            }
            ToolbarActionKind::NewWindow => {
                self.open_window(win_idx, None);
            }
        }
    }

    fn execute_custom_command(
        &mut self,
        cmd: &CustomMenuCommandType,
        ctx: &egui::Context,
        win_idx: usize,
    ) {
        let show_hidden = self.config.layout.show_hidden_files;
        match cmd {
            CustomMenuCommandType::BuiltInAction(act) => {
                self.execute_toolbar_action(*act, ctx, win_idx);
            }
            CustomMenuCommandType::NavigateToPath(path_str) => {
                let target = PathBuf::from(path_str);
                if target.exists() {
                    self.window_mgr.windows[win_idx]
                        .active_pane_mut()
                        .active_tab_mut()
                        .navigate_to(target, show_hidden);
                }
            }
            CustomMenuCommandType::ShellCommand(shell_cmd) => {
                let dir = self.active_dir(win_idx);
                self.tty_mgr.active_session_mut().set_cwd(&dir);
                self.tty_mgr.active_session_mut().execute_command(shell_cmd);
                if self.config.layout.tty_position == DockPosition::Hidden {
                    self.config.layout.tty_position = DockPosition::Bottom;
                }
            }
        }
    }

    fn icon_for_toolbar_action(
        &self,
        action: ToolbarActionKind,
    ) -> (VectorIcon, Option<egui::Color32>, Option<bool>) {
        let accent = ThemeEngine::to_color32(self.config.theme.accent);
        let success = ThemeEngine::to_color32(self.config.theme.success);
        let warning = ThemeEngine::to_color32(self.config.theme.warning);
        let danger = ThemeEngine::to_color32(self.config.theme.danger);

        match action {
            ToolbarActionKind::NewFolder => (VectorIcon::NewFolder, Some(warning), None),
            ToolbarActionKind::NewFile => (VectorIcon::NewFile, None, None),
            ToolbarActionKind::Copy => (VectorIcon::Copy, None, None),
            ToolbarActionKind::Move => (VectorIcon::Move, None, None),
            ToolbarActionKind::Delete => (VectorIcon::Delete, Some(danger), None),
            ToolbarActionKind::QuickPreview => (
                VectorIcon::PreviewEye,
                Some(accent),
                Some(self.preview.open),
            ),
            ToolbarActionKind::SearchFiles => (VectorIcon::Search, None, None),
            ToolbarActionKind::PackZip => (VectorIcon::ArchiveZip, Some(warning), None),
            ToolbarActionKind::DirectorySync => (VectorIcon::SyncDirs, Some(accent), None),
            ToolbarActionKind::FileCompare => (VectorIcon::CompareDiff, None, None),
            ToolbarActionKind::Checksum => (VectorIcon::ChecksumHash, None, None),
            ToolbarActionKind::AiOrganize => (VectorIcon::AiOrganize, Some(success), None),
            ToolbarActionKind::AiRename => (VectorIcon::AiRename, Some(accent), None),
            ToolbarActionKind::AiConflict => (
                VectorIcon::AiConflict,
                Some(warning),
                Some(!self.needle3.pending_conflicts.is_empty()),
            ),
            ToolbarActionKind::AiModelHub => (VectorIcon::AiModelHub, Some(success), None),
            ToolbarActionKind::AiSidebarToggle => (
                VectorIcon::AiSidebar,
                Some(accent),
                Some(self.ai_panel_open),
            ),
            ToolbarActionKind::OpenTerminal => (
                VectorIcon::Terminal,
                None,
                Some(self.config.layout.tty_position != DockPosition::Hidden),
            ),
            ToolbarActionKind::PaneModeToggle => {
                let is_dual = self.config.layout.pane_orientation != PaneOrientation::SinglePane;
                (
                    if is_dual {
                        VectorIcon::DualPane
                    } else {
                        VectorIcon::SinglePane
                    },
                    None,
                    Some(is_dual),
                )
            }
            ToolbarActionKind::NewWindow => (VectorIcon::NewWindow, None, None),
        }
    }

    fn render_top_menu_and_toolbar(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        win_idx: usize,
    ) {
        let i18n = I18n::new(self.config.language);
        let show_hidden = self.config.layout.show_hidden_files;
        let sections_snapshot = self.config.menubar.sections.clone();
        let custom_entries_snapshot = self.config.menubar.custom_entries.clone();
        let mut pending_builtin_action: Option<ToolbarActionKind> = None;
        let mut pending_custom_cmd: Option<CustomMenuCommandType> = None;

        egui::menu::bar(ui, |ui| {
            crate::icon::draw_app_logo(ui, 20.0);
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
            ui.add_space(6.0);

            // Render user-configured Menu Bar sections in order
            for sec_item in &sections_snapshot {
                if !sec_item.visible {
                    continue;
                }
                match sec_item.section {
                    BuiltInMenuSection::File => {
                        ui.menu_button(sec_item.section.name(&i18n), |ui| {
                            ui.set_min_width(210.0);
                            if ui.button(i18n.menu_new_tab()).clicked() {
                                let dir = self.active_dir(win_idx);
                                let p = self.window_mgr.windows[win_idx].active_pane;
                                self.window_mgr
                                    .create_tab_in_window(win_idx, p, &dir, show_hidden);
                                ui.close_menu();
                            }
                            if ui.button(i18n.menu_new_window()).clicked() {
                                pending_builtin_action = Some(ToolbarActionKind::NewWindow);
                                ui.close_menu();
                            }
                            ui.separator();
                            if ui.button(i18n.fn_f7_mkdir()).clicked() {
                                pending_builtin_action = Some(ToolbarActionKind::NewFolder);
                                ui.close_menu();
                            }
                            if ui
                                .button(i18n.pick([
                                    "새 텍스트 파일 만들기 (Shift+F4)",
                                    "New Text File (Shift+F4)",
                                    "新しいテキストファイル (Shift+F4)",
                                    "新建文本文件 (Shift+F4)",
                                    "Nuevo archivo de texto (Shift+F4)",
                                    "Neue Textdatei (Shift+F4)",
                                ]))
                                .clicked()
                            {
                                pending_builtin_action = Some(ToolbarActionKind::NewFile);
                                ui.close_menu();
                            }
                            ui.separator();
                            if ui
                                .button(i18n.pick([
                                    "새로고침 (F2)",
                                    "Refresh All (F2)",
                                    "すべて更新 (F2)",
                                    "全部刷新 (F2)",
                                    "Actualizar todo (F2)",
                                    "Alles aktualisieren (F2)",
                                ]))
                                .clicked()
                            {
                                self.window_mgr.refresh_all_windows(show_hidden);
                                ui.close_menu();
                            }
                        });
                    }
                    BuiltInMenuSection::Edit => {
                        ui.menu_button(sec_item.section.name(&i18n), |ui| {
                            ui.set_min_width(280.0);
                            if ui.button(i18n.menu_copy()).clicked() {
                                pending_builtin_action = Some(ToolbarActionKind::Copy);
                                ui.close_menu();
                            }
                            if ui.button(i18n.menu_cut()).clicked() {
                                self.put_selection_on_clipboard(win_idx, ClipboardOp::Cut);
                                ui.close_menu();
                            }
                            if ui.button(i18n.menu_paste()).clicked() {
                                self.paste_into_active(win_idx);
                                ui.close_menu();
                            }
                            // The other tab is not there in one pane, so these stay off.
                            let side_copy =
                                self.config.layout.pane_orientation != PaneOrientation::SinglePane;
                            if ui
                                .add_enabled(
                                    side_copy,
                                    egui::Button::new(i18n.menu_copy_to_other_tab()),
                                )
                                .clicked()
                            {
                                self.perform_copy_or_move(win_idx, false);
                                ui.close_menu();
                            }
                            if ui
                                .add_enabled(
                                    side_copy,
                                    egui::Button::new(i18n.menu_move_to_other_tab()),
                                )
                                .clicked()
                            {
                                pending_builtin_action = Some(ToolbarActionKind::Move);
                                ui.close_menu();
                            }
                            if ui.button(i18n.fn_f8_delete()).clicked() {
                                pending_builtin_action = Some(ToolbarActionKind::Delete);
                                ui.close_menu();
                            }
                            ui.separator();
                            if ui
                                .button(i18n.pick([
                                    "전체 선택 (Ctrl+A)",
                                    "Select All (Ctrl+A)",
                                    "すべて選択 (Ctrl+A)",
                                    "全选 (Ctrl+A)",
                                    "Seleccionar todo (Ctrl+A)",
                                    "Alles auswählen (Strg+A)",
                                ]))
                                .clicked()
                            {
                                self.window_mgr.windows[win_idx]
                                    .active_pane_mut()
                                    .active_tab_mut()
                                    .select_all_files();
                                ui.close_menu();
                            }
                            if ui
                                .button(i18n.pick([
                                    "선택 반전 (Num*)",
                                    "Invert Selection (Num*)",
                                    "選択を反転 (Num*)",
                                    "反向选择 (Num*)",
                                    "Invertir selección (Num*)",
                                    "Auswahl umkehren (Num*)",
                                ]))
                                .clicked()
                            {
                                self.window_mgr.windows[win_idx]
                                    .active_pane_mut()
                                    .active_tab_mut()
                                    .invert_selection();
                                ui.close_menu();
                            }
                        });
                    }
                    BuiltInMenuSection::View => {
                        ui.menu_button(sec_item.section.name(&i18n), |ui| {
                            ui.set_min_width(240.0);
                            if ui
                                .button(i18n.pick([
                                    "Quick Look 미리보기 창 (Space)",
                                    "Quick Look Preview (Space)",
                                    "クイックルック プレビュー (Space)",
                                    "快速查看预览 (Space)",
                                    "Vista rápida (Espacio)",
                                    "Schnellansicht (Leertaste)",
                                ]))
                                .clicked()
                            {
                                pending_builtin_action = Some(ToolbarActionKind::QuickPreview);
                                ui.close_menu();
                            }
                            ui.separator();
                            let is_single =
                                self.config.layout.pane_orientation == PaneOrientation::SinglePane;
                            if ui
                                .selectable_label(
                                    is_single,
                                    i18n.pick([
                                        "일반 탐색기 모드 (단일 패널)",
                                        "Standard Explorer (Single Pane)",
                                        "標準エクスプローラー (シングルペイン)",
                                        "标准资源管理器 (单窗格)",
                                        "Explorador estándar (un panel)",
                                        "Standard-Explorer (ein Bereich)",
                                    ]),
                                )
                                .clicked()
                            {
                                self.config.layout.pane_orientation = PaneOrientation::SinglePane;
                                let _ = self.config.save();
                                ui.close_menu();
                            }
                            if ui
                                .selectable_label(
                                    !is_single,
                                    i18n.pick([
                                        "듀얼 커맨더 모드 (좌/우 2패널)",
                                        "Dual-Pane Commander Mode",
                                        "デュアルペイン コマンダーモード",
                                        "双窗格指挥官模式",
                                        "Modo Commander de dos paneles",
                                        "Zweifenster-Commander-Modus",
                                    ]),
                                )
                                .clicked()
                            {
                                self.config.layout.pane_orientation =
                                    PaneOrientation::HorizontalDual;
                                let _ = self.config.save();
                                ui.close_menu();
                            }
                            ui.separator();
                            if ui
                                .checkbox(
                                    &mut self.config.layout.show_button_labels,
                                    i18n.pick([
                                        "아이콘 옆에 텍스트 라벨 표시",
                                        "Show Button Text Labels",
                                        "ボタンにテキストラベルを表示",
                                        "按钮显示文字标签",
                                        "Mostrar etiquetas de texto en botones",
                                        "Textbeschriftungen an Schaltflächen",
                                    ]),
                                )
                                .changed()
                            {
                                let _ = self.config.save();
                            }
                            if ui
                                .checkbox(
                                    &mut self.config.layout.borderless_buttons,
                                    i18n.pick([
                                        "버튼 테두리 제거 (모던 플랫 스타일)",
                                        "Borderless Flat Buttons",
                                        "枠なしフラットボタン",
                                        "无边框扁平按钮",
                                        "Botones planos sin borde",
                                        "Flache Schaltflächen ohne Rahmen",
                                    ]),
                                )
                                .changed()
                            {
                                let _ = self.config.save();
                            }
                            ui.separator();
                            let _ = ui.checkbox(
                                &mut self.config.layout.show_toolbar,
                                i18n.pick([
                                    "빠른 실행 툴바 표시",
                                    "Show Action Toolbar",
                                    "アクションツールバーを表示",
                                    "显示操作工具栏",
                                    "Mostrar barra de acciones",
                                    "Aktionsleiste anzeigen",
                                ]),
                            );
                            let _ = ui.checkbox(
                                &mut self.config.layout.show_drive_bar,
                                i18n.pick([
                                    "드라이브/즐겨찾기 바 표시",
                                    "Show Drive Bar",
                                    "ドライブバーを表示",
                                    "显示驱动器栏",
                                    "Mostrar barra de unidades",
                                    "Laufwerksleiste anzeigen",
                                ]),
                            );
                            let _ = ui.checkbox(
                                &mut self.config.layout.show_breadcrumbs,
                                i18n.pick([
                                    "경로 브레드크럼 바 표시",
                                    "Show Breadcrumbs",
                                    "パンくずリストを表示",
                                    "显示路径导航",
                                    "Mostrar ruta de navegación",
                                    "Pfadleiste anzeigen",
                                ]),
                            );
                            let _ = ui.checkbox(
                                &mut self.config.layout.show_function_key_bar,
                                i18n.pick([
                                    "하단 기능키 바 (F3~F8) 표시",
                                    "Show Bottom Function Bar (F3-F8)",
                                    "下部ファンクションバーを表示 (F3-F8)",
                                    "显示底部功能键栏 (F3-F8)",
                                    "Mostrar barra de funciones inferior (F3-F8)",
                                    "Untere Funktionsleiste anzeigen (F3-F8)",
                                ]),
                            );
                            if ui
                                .checkbox(
                                    &mut self.config.layout.show_hidden_files,
                                    i18n.pick([
                                        "숨김 파일 표시",
                                        "Show Hidden Files",
                                        "隠しファイルを表示",
                                        "显示隐藏文件",
                                        "Mostrar archivos ocultos",
                                        "Versteckte Dateien anzeigen",
                                    ]),
                                )
                                .changed()
                            {
                                let sh = self.config.layout.show_hidden_files;
                                self.window_mgr.refresh_all_windows(sh);
                                let _ = self.config.save();
                            }
                            ui.separator();
                            if ui
                                .button(i18n.pick([
                                    "메뉴바 및 툴바 구성 편집...",
                                    "Customize Menu Bar & Toolbar...",
                                    "メニューバーとツールバーを編集...",
                                    "自定义菜单栏和工具栏...",
                                    "Personalizar barra de menús y herramientas...",
                                    "Menü- und Symbolleiste anpassen...",
                                ]))
                                .clicked()
                            {
                                self.theme_editor.open = true;
                                self.theme_editor.active_tab = 2;
                                ui.close_menu();
                            }
                        });
                    }
                    BuiltInMenuSection::Tools => {
                        ui.menu_button(sec_item.section.name(&i18n), |ui| {
                            ui.set_min_width(230.0);
                            if ui
                                .button(i18n.pick([
                                    "파일 및 본문 검색 (Alt+F7)",
                                    "Find Files & Content (Alt+F7)",
                                    "ファイルと内容を検索 (Alt+F7)",
                                    "查找文件和内容 (Alt+F7)",
                                    "Buscar archivos y contenido (Alt+F7)",
                                    "Dateien und Inhalte suchen (Alt+F7)",
                                ]))
                                .clicked()
                            {
                                pending_builtin_action = Some(ToolbarActionKind::SearchFiles);
                                ui.close_menu();
                            }
                            // Sync and file compare read the other pane. One pane leaves them off.
                            let both_panes =
                                self.config.layout.pane_orientation != PaneOrientation::SinglePane;
                            if ui
                                .add_enabled(
                                    both_panes,
                                    egui::Button::new(i18n.pick([
                                        "좌/우 폴더 비교 및 동기화",
                                        "Compare & Sync Directories",
                                        "フォルダーの比較と同期",
                                        "比较并同步文件夹",
                                        "Comparar y sincronizar carpetas",
                                        "Ordner vergleichen und synchronisieren",
                                    ])),
                                )
                                .clicked()
                            {
                                pending_builtin_action = Some(ToolbarActionKind::DirectorySync);
                                ui.close_menu();
                            }
                            if ui
                                .add_enabled(
                                    both_panes,
                                    egui::Button::new(i18n.pick([
                                        "좌/우 파일 상세 비교 (SHA-256 & Diff)",
                                        "Compare Left & Right File (Diff)",
                                        "左右のファイルを比較 (Diff)",
                                        "比较左右文件 (Diff)",
                                        "Comparar archivo izquierdo y derecho (Diff)",
                                        "Linke und rechte Datei vergleichen (Diff)",
                                    ])),
                                )
                                .clicked()
                            {
                                pending_builtin_action = Some(ToolbarActionKind::FileCompare);
                                ui.close_menu();
                            }
                            if ui
                                .button(i18n.pick([
                                    "SHA-256 / MD5 체크섬 계산",
                                    "Calculate SHA-256 / MD5 Checksums",
                                    "SHA-256 / MD5 チェックサムを計算",
                                    "计算 SHA-256 / MD5 校验和",
                                    "Calcular sumas SHA-256 / MD5",
                                    "SHA-256-/MD5-Prüfsummen berechnen",
                                ]))
                                .clicked()
                            {
                                pending_builtin_action = Some(ToolbarActionKind::Checksum);
                                ui.close_menu();
                            }
                            ui.separator();
                            if ui
                                .button(i18n.pick([
                                    "선택 항목 ZIP 압축 (Alt+F5)",
                                    "Pack Selected to ZIP (Alt+F5)",
                                    "選択項目を ZIP に圧縮 (Alt+F5)",
                                    "将所选项压缩为 ZIP (Alt+F5)",
                                    "Comprimir selección en ZIP (Alt+F5)",
                                    "Auswahl als ZIP packen (Alt+F5)",
                                ]))
                                .clicked()
                            {
                                pending_builtin_action = Some(ToolbarActionKind::PackZip);
                                ui.close_menu();
                            }
                            if ui
                                .button(i18n.pick([
                                    "현재 폴더에서 내장 터미널 열기",
                                    "Open Built-in Terminal Here",
                                    "ここで内蔵ターミナルを開く",
                                    "在此打开内置终端",
                                    "Abrir terminal integrado aquí",
                                    "Integriertes Terminal hier öffnen",
                                ]))
                                .clicked()
                            {
                                pending_builtin_action = Some(ToolbarActionKind::OpenTerminal);
                                ui.close_menu();
                            }
                        });
                    }
                    BuiltInMenuSection::AiAgents => {
                        ui.menu_button(sec_item.section.name(&i18n), |ui| {
                            ui.set_min_width(250.0);
                            ui.small(i18n.pick(["규칙 기반 정리 (로컬 모델 분류는 예정)", "Rule-based tools (local model classification planned)", "ルールベースのツール (ローカルモデル分類は予定)", "基于规则的工具 (本地模型分类计划中)", "Herramientas por reglas (clasificación con modelo local prevista)", "Regelbasierte Werkzeuge (Klassifizierung mit lokalem Modell geplant)"]));
                            let organize = if self.needle3.organize_answer_held() {
                                ui.add_enabled(
                                    false,
                                    egui::Button::new(i18n.needle3_auto_organize()),
                                )
                            } else {
                                ui.button(i18n.needle3_auto_organize())
                            };
                            if organize.clicked() {
                                pending_builtin_action = Some(ToolbarActionKind::AiOrganize);
                                ui.close_menu();
                            }
                            if ui.button(i18n.needle3_smart_rename()).clicked() {
                                pending_builtin_action = Some(ToolbarActionKind::AiRename);
                                ui.close_menu();
                            }
                            if ui.button(i18n.needle3_conflict_resolver()).clicked() {
                                pending_builtin_action = Some(ToolbarActionKind::AiConflict);
                                ui.close_menu();
                            }
                            if ui
                                .button(i18n.pick(["로컬 AI 모델 다운로드 (실행은 예정)", "Local AI Model Downloads (running planned)", "ローカル AI モデルのダウンロード (実行は予定)", "本地 AI 模型下载 (运行计划中)", "Descargas de modelos de IA local (ejecución prevista)", "Lokale KI-Modelle herunterladen (Ausführung geplant)"]))
                                .clicked()
                            {
                                pending_builtin_action = Some(ToolbarActionKind::AiModelHub);
                                ui.close_menu();
                            }
                            ui.separator();
                            ui.small(i18n.pick(["대형 AI 에이전트 & 스크립트 보안 게이트", "Large AI Agent & Script Security Gate", "大規模 AI エージェントとスクリプト安全ゲート", "大型 AI 代理与脚本安全关卡", "Agente de IA grande y control de seguridad de scripts", "Große KI und Skript-Sicherheitsprüfung"]));
                            if ui
                                .button(i18n.pick(["AI 프롬프트 사이드바 표시/숨기기", "Toggle Large AI Prompt Sidebar", "AI プロンプトサイドバーの表示切替", "显示/隐藏 AI 提示侧栏", "Mostrar u ocultar la barra lateral de IA", "KI-Seitenleiste ein-/ausblenden"]))
                                .clicked()
                            {
                                pending_builtin_action = Some(ToolbarActionKind::AiSidebarToggle);
                                ui.close_menu();
                            }
                            if ui
                                .button(i18n.pick(["AI 연결 설정...", "AI Connection Settings...", "AI 接続設定...", "AI 连接设置...", "Ajustes de conexión de IA...", "KI-Verbindungseinstellungen..."]))
                                .clicked()
                            {
                                self.ai_settings.open = true;
                                ui.close_menu();
                            }
                        });
                    }
                    BuiltInMenuSection::Bookmarks => {
                        ui.menu_button(sec_item.section.name(&i18n), |ui| {
                            ui.set_min_width(210.0);
                            let cur_dir = self.active_dir(win_idx);
                            let already = self.config.bookmarks.contains(&cur_dir);
                            if ui
                                .button(if already {
                                    i18n.pick([
                                        "현재 폴더 즐겨찾기 해제",
                                        "Remove Current Folder Bookmark",
                                        "現在のフォルダーのブックマークを解除",
                                        "取消收藏当前文件夹",
                                        "Quitar marcador de la carpeta actual",
                                        "Lesezeichen des aktuellen Ordners entfernen",
                                    ])
                                } else {
                                    i18n.pick([
                                        "+ 현재 폴더 즐겨찾기 추가",
                                        "+ Bookmark Current Folder",
                                        "+ 現在のフォルダーをブックマーク",
                                        "+ 收藏当前文件夹",
                                        "+ Marcar la carpeta actual",
                                        "+ Aktuellen Ordner merken",
                                    ])
                                })
                                .clicked()
                            {
                                if already {
                                    self.config.bookmarks.retain(|p| p != &cur_dir);
                                } else {
                                    self.config.bookmarks.push(cur_dir);
                                }
                                let _ = self.config.save();
                                ui.close_menu();
                            }
                            ui.separator();
                            for bm in self.config.bookmarks.clone() {
                                let label = bm.to_string_lossy().to_string();
                                if ui.button(label).clicked() {
                                    self.window_mgr.windows[win_idx]
                                        .active_pane_mut()
                                        .active_tab_mut()
                                        .navigate_to(bm, show_hidden);
                                    ui.close_menu();
                                }
                            }
                        });
                    }
                    BuiltInMenuSection::Terminal => {
                        ui.menu_button(sec_item.section.name(&i18n), |ui| {
                            ui.set_min_width(210.0);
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
                                .button(i18n.pick([
                                    "내장 터미널 표시/숨기기 토글",
                                    "Toggle Built-in TTY Dock",
                                    "内蔵ターミナルの表示切替",
                                    "显示/隐藏内置终端",
                                    "Mostrar u ocultar el terminal integrado",
                                    "Integriertes Terminal ein-/ausblenden",
                                ]))
                                .clicked()
                            {
                                pending_builtin_action = Some(ToolbarActionKind::OpenTerminal);
                                ui.close_menu();
                            }
                        });
                    }
                    BuiltInMenuSection::Settings => {
                        ui.menu_button(sec_item.section.name(&i18n), |ui| {
                            ui.set_min_width(230.0);
                            if ui
                                .button(i18n.pick([
                                    "메뉴바 및 툴바 구성 편집...",
                                    "Customize Menu Bar & Toolbar...",
                                    "メニューバーとツールバーを編集...",
                                    "自定义菜单栏和工具栏...",
                                    "Personalizar barra de menús y herramientas...",
                                    "Menü- und Symbolleiste anpassen...",
                                ]))
                                .clicked()
                            {
                                self.theme_editor.open = true;
                                self.theme_editor.active_tab = 2;
                                ui.close_menu();
                            }
                            if ui
                                .button(i18n.pick([
                                    "테마 및 레이아웃 스튜디오...",
                                    "Theme & Layout Studio...",
                                    "テーマとレイアウト スタジオ...",
                                    "主题与布局工作室...",
                                    "Estudio de tema y diseño...",
                                    "Design- und Layout-Studio...",
                                ]))
                                .clicked()
                            {
                                self.theme_editor.open = true;
                                self.theme_editor.active_tab = 0;
                                ui.close_menu();
                            }
                            ui.separator();
                            ui.menu_button(
                                i18n.pick([
                                    "테마 프리셋 변경",
                                    "Theme Presets",
                                    "テーマのプリセット",
                                    "主题预设",
                                    "Temas predefinidos",
                                    "Design-Vorlagen",
                                ]),
                                |ui| {
                                    if ui
                                        .selectable_label(
                                            self.config.theme_follows_system,
                                            i18n.theme_follow_system(),
                                        )
                                        .clicked()
                                    {
                                        self.config.theme_follows_system = true;
                                        let _ = self.config.save();
                                        ui.close_menu();
                                    }
                                    ui.separator();
                                    for preset in crate::config::ThemeColors::presets() {
                                        if ui
                                            .selectable_label(
                                                self.config.theme.name == preset.name,
                                                &preset.name,
                                            )
                                            .clicked()
                                        {
                                            self.choose_theme(ctx, preset);
                                            ui.close_menu();
                                        }
                                    }
                                },
                            );
                            ui.menu_button(i18n.menu_language(), |ui| {
                                for &lang in Language::all() {
                                    if ui
                                        .selectable_value(
                                            &mut self.config.language,
                                            lang,
                                            lang.display_name(),
                                        )
                                        .clicked()
                                    {
                                        let _ = self.config.save();
                                        ui.close_menu();
                                    }
                                }
                            });
                            ui.separator();
                            if ui.button(i18n.notices_menu()).clicked() {
                                self.modal = ModalDialog::OpenSourceNotices;
                                ui.close_menu();
                            }
                        });
                    }
                }
            }

            // Render user-created Custom Menu Bar items directly on the menu bar.
            // Copy and move need the other pane, so those entries stay off.
            for custom in &custom_entries_snapshot {
                if !custom.show_in_menubar {
                    continue;
                }
                let enabled = !self.custom_side_copy_disabled(&custom.command);
                if ui
                    .add_enabled(enabled, egui::Button::new(&custom.label))
                    .on_hover_text(&custom.tooltip)
                    .clicked()
                {
                    pending_custom_cmd = Some(custom.command.clone());
                }
            }

            // Quick "+" button right on the Menu Bar to add/hide menus
            if explorer_action_button(
                ui,
                VectorIcon::CustomizeSliders,
                i18n.pick([
                    "메뉴바 및 툴바 편집",
                    "Customize Menu Bar",
                    "メニューバーを編集",
                    "自定义菜单栏",
                    "Personalizar barra de menús",
                    "Menüleiste anpassen",
                ]),
                "",
                i18n.pick([
                    "상단 메뉴바의 메뉴와 툴바 아이콘을 추가·숨기기·순서 변경합니다",
                    "Add, hide, or reorder top menus and toolbar icons",
                    "上部メニューとツールバーのアイコンを追加・非表示・並べ替えします",
                    "添加、隐藏或重新排序顶部菜单和工具栏图标",
                    "Añade, oculta o reordena los menús y los iconos de la barra",
                    "Menüs und Symbolleisten-Symbole hinzufügen, ausblenden oder umsortieren",
                ]),
                false,
                true,
                Some(self.theme_editor.open && self.theme_editor.active_tab == 2),
                None,
            )
            .clicked()
            {
                self.theme_editor.open = true;
                self.theme_editor.active_tab = 2;
            }

            // Interactive Chromeless Titlebar Drag Area
            let drag_w = (ui.available_width() - 96.0).max(20.0);
            let (_, drag_resp) =
                ui.allocate_exact_size(egui::vec2(drag_w, 24.0), egui::Sense::click_and_drag());
            ThemeEngine::handle_titlebar_drag(ctx, &drag_resp);

            // Chromeless Window Controls (Minimize, Maximize/Restore, Close).
            // The glyph is the face; the tooltip is the name a screen reader hears.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let close_name =
                    i18n.pick(["닫기", "Close", "閉じる", "关闭", "Cerrar", "Schließen"]);
                let close = ui
                    .button(egui::RichText::new("✕").color(crate::ui_kit::Palette::of(ui).danger))
                    .on_hover_text(close_name);
                if crate::ui_kit::named(close, egui::WidgetType::Button, close_name, None).clicked()
                {
                    if win_idx == 0 {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    } else {
                        self.end_searches_in_window(win_idx);
                        if let Some(w) = self.window_mgr.windows.get_mut(win_idx) {
                            w.open = false;
                        }
                    }
                }
                let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                let max_name = i18n.pick([
                    "최대화 / 원래 크기로",
                    "Maximize / Restore",
                    "最大化 / 元に戻す",
                    "最大化 / 还原",
                    "Maximizar / Restaurar",
                    "Maximieren / Wiederherstellen",
                ]);
                let max = ui
                    .button(if is_max { "❐" } else { "□" })
                    .on_hover_text(max_name);
                if crate::ui_kit::named(max, egui::WidgetType::Button, max_name, None).clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!is_max));
                }
                let min_name = i18n.pick([
                    "최소화",
                    "Minimize",
                    "最小化",
                    "最小化",
                    "Minimizar",
                    "Minimieren",
                ]);
                let min = ui.button("─").on_hover_text(min_name);
                if crate::ui_kit::named(min, egui::WidgetType::Button, min_name, None).clicked() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                }
            });
        });

        // Modern Explorer Action Toolbar (Vector Icons, Borderless Option, Show/Hide Labels + Rich Hover Tooltips)
        if self.config.layout.show_toolbar {
            ui.add_space(1.0);
            let show_labels = self.config.layout.show_button_labels;
            let borderless = self.config.layout.borderless_buttons;
            let toolbar_snapshot = self.config.menubar.toolbar_items.clone();

            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 3.0;

                for item in &toolbar_snapshot {
                    if !item.visible {
                        continue;
                    }
                    let (icon, tint, active) = self.icon_for_toolbar_action(item.action);
                    let organize_held = item.action == ToolbarActionKind::AiOrganize
                        && self.needle3.organize_answer_held();
                    // Clipboard copy stays on. Move, folder sync, and file compare
                    // need the other pane, so one pane leaves those buttons off.
                    let side_copy_off = matches!(
                        item.action,
                        ToolbarActionKind::Move
                            | ToolbarActionKind::DirectorySync
                            | ToolbarActionKind::FileCompare
                    ) && self.config.layout.pane_orientation == PaneOrientation::SinglePane;
                    let clicked = if organize_held || side_copy_off {
                        ui.add_enabled_ui(false, |ui| {
                            explorer_action_button(
                                ui,
                                icon,
                                item.action.name(&i18n),
                                item.action.shortcut(),
                                item.action.describe(&i18n),
                                show_labels,
                                borderless,
                                active,
                                tint,
                            )
                        })
                        .inner
                        .clicked()
                    } else {
                        explorer_action_button(
                            ui,
                            icon,
                            item.action.name(&i18n),
                            item.action.shortcut(),
                            item.action.describe(&i18n),
                            show_labels,
                            borderless,
                            active,
                            tint,
                        )
                        .clicked()
                    };
                    if clicked {
                        pending_builtin_action = Some(item.action);
                    }
                }

                // User-added Custom Toolbar buttons. Copy and move stay off in one pane.
                for custom in &custom_entries_snapshot {
                    if !custom.show_in_toolbar {
                        continue;
                    }
                    let side_copy_off = self.custom_side_copy_disabled(&custom.command);
                    let tint = Some(ThemeEngine::to_color32(self.config.theme.accent));
                    let clicked = if side_copy_off {
                        ui.add_enabled_ui(false, |ui| {
                            explorer_action_button(
                                ui,
                                VectorIcon::CustomBolt,
                                &custom.label,
                                "Custom",
                                &custom.tooltip,
                                show_labels,
                                borderless,
                                None,
                                tint,
                            )
                        })
                        .inner
                        .clicked()
                    } else {
                        explorer_action_button(
                            ui,
                            VectorIcon::CustomBolt,
                            &custom.label,
                            "Custom",
                            &custom.tooltip,
                            show_labels,
                            borderless,
                            None,
                            tint,
                        )
                        .clicked()
                    };
                    if clicked {
                        pending_custom_cmd = Some(custom.command.clone());
                    }
                }

                // Right-side Quick View & Customization Controls
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 3.0;

                    if explorer_action_button(
                        ui,
                        VectorIcon::ThemePalette,
                        i18n.pick(["테마 및 레이아웃", "Theme & Layout", "テーマとレイアウト", "主题与布局", "Tema y diseño", "Design und Layout"]),
                        "",
                        i18n.pick(["색상 테마, 폰트 크기, 패널 레이아웃을 편집합니다", "Customize color theme, font size, and pane layout", "カラーテーマ、フォントサイズ、ペインのレイアウトを編集します", "自定义颜色主题、字体大小和窗格布局", "Personaliza el tema de color, el tamaño de letra y los paneles", "Farbdesign, Schriftgröße und Bereichslayout anpassen"]),
                        show_labels,
                        borderless,
                        Some(self.theme_editor.open && self.theme_editor.active_tab == 0),
                        None,
                    )
                    .clicked()
                    {
                        self.theme_editor.open = true;
                        self.theme_editor.active_tab = 0;
                    }

                    if explorer_action_button(
                        ui,
                        VectorIcon::CustomizeSliders,
                        i18n.pick(["메뉴/툴바 편집", "Customize UI", "UI を編集", "自定义界面", "Personalizar interfaz", "Oberfläche anpassen"]),
                        "",
                        i18n.pick(["메뉴바 및 툴바의 항목을 추가하거나 숨깁니다", "Add or hide menu bar and toolbar buttons", "メニューバーとツールバーのボタンを追加・非表示にします", "添加或隐藏菜单栏和工具栏按钮", "Añade u oculta botones de la barra de menús y de herramientas", "Schaltflächen der Menü- und Symbolleiste hinzufügen oder ausblenden"]),
                        show_labels,
                        borderless,
                        Some(self.theme_editor.open && self.theme_editor.active_tab == 2),
                        None,
                    )
                    .clicked()
                    {
                        self.theme_editor.open = true;
                        self.theme_editor.active_tab = 2;
                    }

                    if explorer_action_button(
                        ui,
                        VectorIcon::LabelsToggle,
                        i18n.pick(["아이콘 라벨 표시", "Button Labels", "ボタンラベル", "按钮标签", "Etiquetas de botones", "Schaltflächenbeschriftung"]),
                        "",
                        i18n.pick(["클릭하여 버튼의 텍스트 라벨을 숨기거나 표시합니다 (라벨 숨김 시 마우스 오버 툴팁으로 안내)", "Toggle text labels next to icons (tooltips always shown on hover)", "アイコン横のテキストラベルを切り替えます (ツールチップは常に表示)", "切换图标旁的文字标签 (悬停时始终显示提示)", "Muestra u oculta el texto junto a los iconos (la ayuda emergente siempre aparece)", "Text neben Symbolen ein-/ausblenden (Tooltips erscheinen immer)"]),
                        show_labels,
                        borderless,
                        Some(self.config.layout.show_button_labels),
                        None,
                    )
                    .clicked()
                    {
                        self.config.layout.show_button_labels =
                            !self.config.layout.show_button_labels;
                        let _ = self.config.save();
                    }
                });
            });
        }

        if let Some(act) = pending_builtin_action {
            self.execute_toolbar_action(act, ctx, win_idx);
        }
        if let Some(cmd) = pending_custom_cmd {
            self.execute_custom_command(&cmd, ctx, win_idx);
        }
    }

    fn render_bottom_bars(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, win_idx: usize) {
        let i18n = I18n::new(self.config.language);

        if crate::explorer_ui::fkey_bar_shown(
            self.config.layout.show_function_key_bar,
            self.config.layout.pane_orientation,
        ) {
            ui.horizontal_wrapped(|ui| {
                let btn_w = (ui.available_width() / 7.2).max(80.0);
                if ui
                    .add_sized([btn_w, 24.0], egui::Button::new(i18n.fn_preview()))
                    .clicked()
                {
                    self.toggle_quick_look(ctx, win_idx);
                }
                if ui
                    .add_sized([btn_w, 24.0], egui::Button::new(i18n.fn_f3_view()))
                    .clicked()
                {
                    if let Some(sel) = self.selection_preview_entry(win_idx) {
                        self.open_quick_look(ctx, win_idx, &sel, false);
                    }
                }
                if ui
                    .add_sized([btn_w, 24.0], egui::Button::new(i18n.fn_f4_edit()))
                    .clicked()
                {
                    if let Some(sel) = self.selection_preview_entry(win_idx) {
                        self.open_quick_look(ctx, win_idx, &sel, true);
                    }
                }
                if ui
                    .add_sized([btn_w, 24.0], egui::Button::new(i18n.fn_f5_copy()))
                    .clicked()
                {
                    self.put_selection_on_clipboard(win_idx, ClipboardOp::Copy);
                }
                if ui
                    .add_sized([btn_w, 24.0], egui::Button::new(i18n.fn_f6_cut()))
                    .clicked()
                {
                    self.put_selection_on_clipboard(win_idx, ClipboardOp::Cut);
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
                    self.trash_active_selection(win_idx);
                }
            });
        }

        if self.config.layout.show_status_bar {
            let p = crate::ui_kit::Palette::of(ui);
            let (items, selected, anchor) = self
                .window_mgr
                .windows
                .get(win_idx)
                .map(|w| {
                    let tab = w.active_pane().active_tab();
                    let items = tab
                        .entries
                        .iter()
                        .filter(|e| e.category != crate::fs_engine::FileCategory::ParentDir)
                        .count();
                    let anchor = tab.selection_anchor.as_ref().and_then(|path| {
                        tab.entries
                            .iter()
                            .find(|entry| {
                                entry.path == *path
                                    && entry.category != crate::fs_engine::FileCategory::ParentDir
                            })
                            .map(|entry| entry.name.clone())
                    });
                    (items, tab.marked_paths.len(), anchor)
                })
                .unwrap_or_default();
            ui.horizontal(|ui| {
                ui.set_min_height(22.0);
                let counts = if selected > 0 {
                    format!(
                        "{} {items} · {} {selected}",
                        i18n.status_items(),
                        i18n.status_selected()
                    )
                } else {
                    format!("{} {items}", i18n.status_items())
                };
                ui.label(egui::RichText::new(counts).small().color(p.text_2));
                ui.label(
                    egui::RichText::new(i18n.selection_keys_hint())
                        .small()
                        .color(p.text_3),
                );
                if let Some(name) = anchor {
                    ui.label(
                        egui::RichText::new(i18n.selection_anchor(&name))
                            .small()
                            .color(p.text_2),
                    );
                }
                if !self.status_text.is_empty() {
                    ui.label(egui::RichText::new("·").small().color(p.text_3));
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&self.status_text)
                                .small()
                                .color(p.text_2),
                        )
                        .truncate(),
                    );
                }
                let is_ko = self.config.language == Language::Korean;
                let (tone, runtime, passing) = crate::ai_runtime::runtime_status_line(
                    self.needle3.runtime.layout.as_ref(),
                    is_ko,
                );
                if passing {
                    ctx.request_repaint_after(std::time::Duration::from_millis(500));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let dark = self.config.theme.is_dark;
                    let toggle = crate::ui_icons::icon(
                        ui,
                        if dark {
                            VectorIcon::Sun
                        } else {
                            VectorIcon::Moon
                        },
                        14.0,
                        p.text_2,
                    )
                    .interact(egui::Sense::click());
                    crate::ui_kit::speak_as(
                        &toggle,
                        egui::WidgetType::Button,
                        i18n.theme_toggle(),
                        None,
                    );
                    let toggle = toggle.on_hover_text(i18n.theme_toggle());
                    if toggle.clicked() {
                        self.toggle_theme(ctx);
                    }
                    ui.label(
                        egui::RichText::new(self.config.language.code().to_uppercase())
                            .small()
                            .color(p.text_3),
                    );
                    if self.window_mgr.windows.len() > 1 {
                        ui.label(
                            egui::RichText::new(format!("▢ {}", self.window_mgr.windows.len()))
                                .small()
                                .color(p.text_3),
                        );
                    }
                    crate::ui_kit::toned(ui, runtime, tone);
                });
            });
        }
    }

    /// The side panels of window `win_idx`: navigation, the AI panel (main window,
    /// only while open) and the preview pane (explorer mode only).
    fn render_side_panels(&mut self, ctx: &egui::Context, win_idx: usize, inert: bool) {
        let palette = crate::ui_kit::Palette::of_ctx(ctx);
        let window_id = self.window_mgr.windows[win_idx].window_id;
        if self.config.layout.show_nav_sidebar {
            egui::SidePanel::left(chrome_id("nav", window_id))
                .resizable(!inert)
                .default_width(crate::explorer_ui::NAV_WIDTH)
                .min_width(crate::explorer_ui::NAV_MIN_WIDTH)
                .frame(
                    egui::Frame::none()
                        .fill(palette.bg_sidebar)
                        .inner_margin(egui::Margin::symmetric(10.0, 6.0))
                        .stroke(egui::Stroke::new(1.0_f32, palette.border)),
                )
                .show(ctx, |ui| {
                    crate::ui_kit::inert_behind_modal(ui, inert);
                    self.render_nav_sidebar(ui, ctx, win_idx);
                });
        }
        let ai_shown =
            win_idx == 0 && ai_panel_shown(self.ai_panel_open, self.config.ai.large_ai_enabled);
        if ai_shown {
            self.render_ai_panel(ctx, inert);
        }
        // What the preview may take beside the AI panel, keeping the file list usable.
        let room = ctx.available_rect().width() - crate::explorer_ui::LIST_MIN_WIDTH;
        if preview_pane_shown(
            self.config.layout.show_preview_pane,
            self.config.layout.pane_orientation,
            ai_shown,
            room,
        ) {
            let mut panel = egui::SidePanel::right(chrome_id("preview", window_id))
                .resizable(!inert)
                .default_width(crate::explorer_ui::PREVIEW_WIDTH)
                .min_width(crate::explorer_ui::PREVIEW_MIN_WIDTH);
            if ai_shown {
                panel = panel.max_width(room);
            }
            panel
                .frame(
                    egui::Frame::none()
                        .fill(palette.bg_surface)
                        .inner_margin(egui::Margin::symmetric(14.0, 6.0))
                        .stroke(egui::Stroke::new(1.0_f32, palette.border)),
                )
                .show(ctx, |ui| {
                    crate::ui_kit::inert_behind_modal(ui, inert);
                    self.render_preview_pane(ui, ctx, win_idx);
                });
        }
    }

    /// Quick access, drives, bookmarks and the AI tasks.
    fn render_nav_sidebar(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, win_idx: usize) {
        use crate::explorer_ui::{nav_item, quick_access, section_title};
        let i18n = I18n::new(self.config.language);
        let Some(window) = self.window_mgr.windows.get(win_idx) else {
            return;
        };
        let window_id = window.window_id;
        let current = window.active_pane().active_tab().current_dir.clone();
        let mut go: Option<PathBuf> = None;
        let mut action: Option<ToolbarActionKind> = None;
        let mut toggle_ai = false;
        egui::ScrollArea::vertical()
            .id_salt(chrome_id("nav_scroll", window_id))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                section_title(ui, i18n.nav_quick_access());
                for (icon, label, dir) in quick_access(&i18n) {
                    if nav_item(ui, icon, label, current == dir, None)
                        .on_hover_text(dir.display().to_string())
                        .clicked()
                    {
                        go = Some(dir);
                    }
                }
                section_title(ui, i18n.nav_drives());
                for drive in &self.available_drives {
                    let label = if drive.as_path() == std::path::Path::new("/") {
                        i18n.root_folder().to_string()
                    } else {
                        drive.display().to_string()
                    };
                    if nav_item(ui, VectorIcon::DriveDisk, &label, &current == drive, None)
                        .clicked()
                    {
                        go = Some(drive.clone());
                    }
                }
                section_title(ui, i18n.nav_bookmarks());
                if self.config.bookmarks.is_empty() {
                    let p = crate::ui_kit::Palette::of(ui);
                    ui.label(
                        egui::RichText::new(i18n.nav_no_bookmarks())
                            .small()
                            .color(p.text_3),
                    );
                }
                for bookmark in &self.config.bookmarks {
                    let name = bookmark
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| bookmark.display().to_string());
                    if nav_item(
                        ui,
                        VectorIcon::BookmarkStar,
                        &name,
                        &current == bookmark,
                        None,
                    )
                    .on_hover_text(bookmark.display().to_string())
                    .clicked()
                    {
                        go = Some(bookmark.clone());
                    }
                }
                section_title(ui, i18n.nav_ai_tasks());
                let classify_clicked = if self.needle3.organize_answer_held() {
                    ui.add_enabled_ui(false, |ui| {
                        nav_item(
                            ui,
                            VectorIcon::AiOrganize,
                            i18n.ai_task_classify(),
                            false,
                            None,
                        )
                    })
                    .inner
                    .clicked()
                } else {
                    nav_item(
                        ui,
                        VectorIcon::AiOrganize,
                        i18n.ai_task_classify(),
                        false,
                        None,
                    )
                    .clicked()
                };
                if classify_clicked {
                    action = Some(ToolbarActionKind::AiOrganize);
                }
                if nav_item(ui, VectorIcon::AiRename, i18n.ai_task_rename(), false, None).clicked()
                {
                    action = Some(ToolbarActionKind::AiRename);
                }
                let conflicts = self.needle3.pending_conflicts.len();
                let badge = (conflicts > 0).then(|| conflicts.to_string());
                if nav_item(
                    ui,
                    VectorIcon::AiConflict,
                    i18n.ai_task_duplicates(),
                    false,
                    badge.as_deref(),
                )
                .clicked()
                {
                    action = Some(ToolbarActionKind::AiConflict);
                }
                if nav_item(
                    ui,
                    VectorIcon::Script,
                    i18n.ai_task_script(),
                    self.ai_panel_open,
                    None,
                )
                .clicked()
                {
                    toggle_ai = true;
                }
            });
        if let Some(dir) = go {
            let show_hidden = self.config.layout.show_hidden_files;
            self.window_mgr.windows[win_idx]
                .active_pane_mut()
                .active_tab_mut()
                .navigate_to(dir, show_hidden);
        }
        if let Some(action) = action {
            self.execute_toolbar_action(action, ctx, win_idx);
        }
        if toggle_ai {
            self.execute_toolbar_action(ToolbarActionKind::AiSidebarToggle, ctx, win_idx);
        }
    }

    /// The AI panel (task script generation), opened from an AI task and closed
    /// with its X. It replaces the always-on AI sidebars.
    fn render_ai_panel(&mut self, ctx: &egui::Context, inert: bool) {
        let i18n = I18n::new(self.config.language);
        let show_hidden = self.config.layout.show_hidden_files;
        let palette = crate::ui_kit::Palette::of_ctx(ctx);
        let root_id = self.window_mgr.windows[0].window_id;
        // The panel is drawn for this window. A request it starts keeps this id
        // even if a later handover moves another window to index 0.
        self.large_ai.set_origin(root_id);
        let active_dir = self.active_dir(0);
        let target_dir = self.target_dir(0);
        let tab = self.window_mgr.windows[0].active_pane().active_tab();
        let selected_paths = tab.actionable_paths();
        let entries = tab.entries.clone();
        let mut ai_executed = false;
        let mut close = false;
        egui::SidePanel::right(chrome_id("ai_panel", root_id))
            .resizable(!inert)
            .default_width(self.config.layout.ai_sidebar_width)
            .min_width(300.0)
            .frame(
                egui::Frame::none()
                    .fill(palette.bg_surface)
                    .inner_margin(egui::Margin::symmetric(12.0, 8.0))
                    .stroke(egui::Stroke::new(1.0_f32, palette.border)),
            )
            .show(ctx, |ui| {
                crate::ui_kit::inert_behind_modal(ui, inert);
                ui.horizontal(|ui| {
                    crate::ui_icons::icon(ui, VectorIcon::Sparkles, 16.0, palette.accent);
                    ui.label(
                        egui::RichText::new(i18n.large_ai_panel_title())
                            .strong()
                            .color(palette.text),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let x = crate::ui_icons::icon(ui, VectorIcon::CloseX, 16.0, palette.text_2)
                            .interact(egui::Sense::click());
                        crate::ui_kit::speak_as(
                            &x,
                            egui::WidgetType::Button,
                            i18n.ai_panel_close(),
                            None,
                        );
                        if x.on_hover_text(i18n.ai_panel_close()).clicked() {
                            close = true;
                        }
                    });
                });
                ui.separator();
                ai_executed = self.large_ai.render_panel(
                    ui,
                    &mut self.config.ai,
                    &mut self.needle3.runtime,
                    &active_dir,
                    target_dir.as_deref(),
                    &selected_paths,
                    &entries,
                    &i18n,
                );
            });
        if close {
            self.ai_panel_open = false;
        }
        if ai_executed {
            self.window_mgr.refresh_all_windows(show_hidden);
        }
        if std::mem::take(&mut self.large_ai.show_settings_panel) {
            self.ai_settings.open = true;
        }
        if std::mem::take(&mut self.large_ai.save_requested) {
            if let Err(e) = self.config.save() {
                self.status_text = e;
            }
        }
    }

    /// The docked preview of the selected file.
    fn render_preview_pane(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, win_idx: usize) {
        let i18n = I18n::new(self.config.language);
        let entry = self.selection_preview_entry(win_idx);
        let kind = entry
            .as_ref()
            .map(|e| i18n.file_kind(e.category))
            .unwrap_or_default();
        let picture = entry
            .as_ref()
            .filter(|e| e.category == FileCategory::Image)
            .map(|e| self.thumbnails.get(ctx, &e.path));
        let window_id = self.window_mgr.windows[win_idx].window_id;
        let action = egui::ScrollArea::vertical()
            .id_salt(chrome_id("preview_scroll", window_id))
            .auto_shrink([false, false])
            .show(ui, |ui| {
                crate::explorer_ui::preview_pane(ui, entry.as_ref(), picture, kind, &i18n)
            })
            .inner;
        let (Some(action), Some(entry)) = (action, entry) else {
            return;
        };
        match action {
            crate::explorer_ui::PreviewAction::Open if entry.is_dir => {
                let show_hidden = self.config.layout.show_hidden_files;
                self.window_mgr.windows[win_idx]
                    .active_pane_mut()
                    .active_tab_mut()
                    .navigate_to(entry.path.clone(), show_hidden);
            }
            crate::explorer_ui::PreviewAction::Open => {
                if let Err(e) = crate::preview::open_with_system_default(&entry.path) {
                    self.status_text = e;
                }
            }
            crate::explorer_ui::PreviewAction::QuickLook => {
                self.open_quick_look(ctx, win_idx, &entry, false);
            }
            crate::explorer_ui::PreviewAction::CopyPath => {
                ctx.copy_text(entry.path.display().to_string());
                self.status_text = i18n.preview_path_copied().to_string();
            }
        }
    }

    /// Uses the theme preset the user picked, which stops following the system's
    /// light or dark setting.
    fn choose_theme(&mut self, ctx: &egui::Context, preset: crate::config::ThemeColors) {
        self.config.theme = preset;
        self.config.theme_follows_system = false;
        ThemeEngine::apply_theme(ctx, &self.config.theme);
        let _ = self.config.save();
    }

    /// Switches between the design's light and dark themes.
    fn toggle_theme(&mut self, ctx: &egui::Context) {
        self.config.theme_follows_system = false;
        self.config.theme = if self.config.theme.is_dark {
            crate::config::ThemeColors::default_light()
        } else {
            crate::config::ThemeColors::default_dark()
        };
        ThemeEngine::apply_theme(ctx, &self.config.theme);
        if let Err(e) = self.config.save() {
            self.status_text = e;
        }
    }

    fn render_commander_panes(&mut self, ui: &mut egui::Ui, ctx: &egui::Context, win_idx: usize) {
        let orientation = self.config.layout.pane_orientation;
        let single = orientation == PaneOrientation::SinglePane;
        self.window_mgr.windows[win_idx].clamp_active_pane(single);
        let avail = ui.available_size();

        match orientation {
            PaneOrientation::SinglePane => {
                self.render_single_pane(ui, ctx, win_idx, 0);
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
        }
    }

    fn render_single_pane(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        win_idx: usize,
        pane_idx: usize,
    ) {
        let window_id = self.window_mgr.windows[win_idx].window_id;
        let is_active_pane = self.window_mgr.windows[win_idx].active_pane == pane_idx;
        let accent = ThemeEngine::to_color32(self.config.theme.accent);
        let palette = crate::ui_kit::Palette::of(ui);
        let commander = self.config.layout.pane_orientation != PaneOrientation::SinglePane;
        let i18n = I18n::new(self.config.language);
        let is_ko = self.config.language == Language::Korean;
        let show_hidden = self.config.layout.show_hidden_files;
        self.show_link_copy_note(win_idx, pane_idx, &i18n);

        let mut deferred_actions: Vec<DeferredPaneAction> = Vec::new();
        let total_windows = self.window_mgr.windows.len();
        let window_titles: Vec<(usize, String)> = self
            .window_mgr
            .windows
            .iter()
            .enumerate()
            .map(|(idx, w)| (idx, w.title.clone()))
            .collect();

        // The explorer is one flat surface; Commander panes are cards with the
        // active one outlined in the accent colour.
        let frame = if commander {
            egui::Frame::none()
                .fill(palette.bg_surface)
                .rounding(egui::Rounding::same(10.0))
                .stroke(egui::Stroke::new(
                    1.0_f32,
                    if is_active_pane {
                        palette.accent
                    } else {
                        palette.border
                    },
                ))
                .inner_margin(egui::Margin::same(8.0))
        } else {
            egui::Frame::none()
                .fill(palette.bg_surface)
                .inner_margin(egui::Margin::symmetric(12.0, 8.0))
        };

        let show_labels = self.config.layout.show_button_labels;
        let borderless = self.config.layout.borderless_buttons;
        // egui still reports the touch that focus loss never ended. Once the
        // click duration is finite again, a held primary button is a long-touch
        // for one frame. That frame does not register a menu. A secondary
        // click still opens it, and a finger the pointer follows may open it.
        let block_leftover_touch_menu = self.leftover_touch_blocks_menu(ctx);

        frame.show(ui, |ui| {
            // 1. Material Filter Chips — Drive & Bookmark Bar
            if self.config.layout.show_drive_bar {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    for drv in &self.available_drives {
                        let label = drv.to_string_lossy().to_string();
                        if explorer_action_button(
                            ui,
                            VectorIcon::DriveDisk,
                            &label,
                            if is_ko {
                                "드라이브로 이동"
                            } else {
                                "Switch to drive"
                            },
                            "",
                            true,
                            borderless,
                            None,
                            None,
                        )
                        .clicked()
                        {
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
                        let full_bm = bm.display().to_string();
                        if explorer_action_button(
                            ui,
                            VectorIcon::BookmarkStar,
                            name,
                            &full_bm,
                            "",
                            true,
                            borderless,
                            None,
                            Some(accent),
                        )
                        .clicked()
                        {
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
                        egui::RichText::new(tab.title()).strong()
                    } else {
                        egui::RichText::new(tab.title())
                    };
                    let resp = ui
                        .selectable_label(is_cur_tab, tab_text)
                        .on_hover_text(tab.current_dir.display().to_string());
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
                    // A leftover touch is not a finger. Its long-touch frame does
                    // not register a menu: the popup would still be the top hit
                    // on the next frame and would swallow a real right-click.
                    // A secondary click still opens this menu.
                    if !Self::leftover_long_touch_without_click(
                        ui,
                        &resp,
                        block_leftover_touch_menu,
                    ) {
                        // 버려진 긴 터치 프레임은 바깥 가드가 메뉴 등록을 막는다.
                        resp.context_menu(|ui| {
                            // One pane has no other pane, so the item is not offered.
                            if self.config.layout.pane_orientation != PaneOrientation::SinglePane
                                && ui.button(i18n.move_tab_other_pane()).clicked()
                            {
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
                            if ui.button(i18n.menu_detach_tab()).clicked() {
                                detach_tab_new_win = Some(t_idx);
                                ui.close_menu();
                            }
                            ui.separator();
                            if ui.button(i18n.menu_duplicate_tab()).clicked() {
                                tab_to_duplicate = Some(tab.current_dir.clone());
                                ui.close_menu();
                            }
                            if ui
                                .button(if tab.locked {
                                    i18n.menu_unlock_tab()
                                } else {
                                    i18n.menu_lock_tab()
                                })
                                .clicked()
                            {
                                tab.locked = !tab.locked;
                                ui.close_menu();
                            }
                            if num_tabs > 1
                                && !tab.locked
                                && ui.button(i18n.menu_close_tab()).clicked()
                            {
                                tab_to_close = Some(t_idx);
                                ui.close_menu();
                            }
                        });
                    }
                }

                if explorer_action_button(
                    ui,
                    VectorIcon::Plus,
                    if is_ko { "새 탭" } else { "New Tab" },
                    i18n.menu_new_tab(),
                    "Ctrl+T",
                    show_labels,
                    borderless,
                    None,
                    Some(accent),
                )
                .clicked()
                {
                    create_new_tab = true;
                }
            });

            if let Some(c_idx) = tab_to_close {
                if let Some(closed) =
                    self.window_mgr.windows[win_idx].panes[pane_idx].close_tab(c_idx)
                {
                    self.content_search.end_tab(closed.id);
                }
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
                self.move_tab_to_other_pane(win_idx, pane_idx, t_idx);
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
            let modal_open = self.modal_open();
            // Read before `tab` borrows this window. A later press only needs the bool.
            let finger = self.live_finger(ui.ctx());
            let viewport = ui.ctx().viewport_id();
            let primary_press_at = self.primary_press_at.get(&viewport).copied();
            let secondary_press_at = self.secondary_press_at.get(&viewport).copied();
            let opener_id = self.window_mgr.windows[win_idx].window_id;
            let tab = self.window_mgr.windows[win_idx].panes[pane_idx].active_tab_mut();
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                if explorer_action_button(
                    ui,
                    VectorIcon::Back,
                    if is_ko { "뒤로" } else { "Back" },
                    if is_ko {
                        "이전 폴더로 이동"
                    } else {
                        "Go back to previous directory"
                    },
                    "Alt+Left",
                    show_labels,
                    borderless,
                    None,
                    None,
                )
                .clicked()
                {
                    tab.go_back(show_hidden);
                }
                if explorer_action_button(
                    ui,
                    VectorIcon::Forward,
                    if is_ko { "앞으로" } else { "Forward" },
                    if is_ko {
                        "다음 폴더로 이동"
                    } else {
                        "Go forward to next directory"
                    },
                    "Alt+Right",
                    show_labels,
                    borderless,
                    None,
                    None,
                )
                .clicked()
                {
                    tab.go_forward(show_hidden);
                }
                if explorer_action_button(
                    ui,
                    VectorIcon::UpDir,
                    if is_ko { "상위" } else { "Up" },
                    if is_ko {
                        "상위 폴더로 이동"
                    } else {
                        "Go to parent directory"
                    },
                    "Backspace",
                    show_labels,
                    borderless,
                    None,
                    None,
                )
                .clicked()
                {
                    tab.go_up(show_hidden);
                }
                if explorer_action_button(
                    ui,
                    VectorIcon::Refresh,
                    if is_ko { "새로고침" } else { "Refresh" },
                    if is_ko {
                        "폴더 목록 새로고침"
                    } else {
                        "Refresh folder contents"
                    },
                    "",
                    show_labels,
                    borderless,
                    None,
                    None,
                )
                .clicked()
                {
                    tab.refresh(show_hidden);
                }
                // The path shows as clickable folders; clicking beside them (or
                // turning breadcrumbs off) gives a field to type a path.
                let edit_id = egui::Id::new(("aifm-path-edit", window_id, pane_idx));
                let field_id = edit_id.with("field");
                let editing = !self.config.layout.show_breadcrumbs
                    || ui.data(|d| d.get_temp::<bool>(edit_id).unwrap_or(false));
                let path_w = (ui.available_width() - 190.0).max(90.0);
                if editing {
                    let path_resp = ui.add(
                        egui::TextEdit::singleline(&mut tab.path_input)
                            .id(field_id)
                            .desired_width(path_w)
                            .min_size(egui::vec2(0.0, 26.0)),
                    );
                    crate::ui_kit::name_if_empty(&path_resp, i18n.path_field());
                    if path_resp.lost_focus() {
                        if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            let target = PathBuf::from(tab.path_input.trim());
                            tab.navigate_to(target, show_hidden);
                        }
                        ui.data_mut(|d| d.insert_temp(edit_id, false));
                    }
                } else {
                    let (go, edit) = crate::explorer_ui::path_bar(
                        ui,
                        (window_id, pane_idx),
                        &tab.current_dir,
                        path_w,
                    );
                    if let Some(target) = go {
                        deferred_actions
                            .push(DeferredPaneAction::Navigate(win_idx, pane_idx, target));
                    }
                    if edit {
                        tab.path_input = tab.current_dir.display().to_string();
                        ui.data_mut(|d| d.insert_temp(edit_id, true));
                        ui.memory_mut(|m| m.request_focus(field_id));
                    }
                }
                if self
                    .content_search
                    .toggle(ui, tab.id, &tab.current_dir, &i18n)
                    && !tab.filter_query.is_empty()
                {
                    // Content search does not filter the list: the filter is cleared.
                    tab.filter_query.clear();
                    tab.refresh(show_hidden);
                }
                let field_w = ui.available_width().min(200.0);
                if self.content_search.is_on(tab.id) {
                    self.content_search
                        .field(ui, tab.id, field_w, &i18n, palette.text_3);
                } else {
                    let filter = ui.add(
                        egui::TextEdit::singleline(&mut tab.filter_query)
                            .desired_width(field_w)
                            .min_size(egui::vec2(0.0, 26.0))
                            .hint_text(
                                egui::RichText::new(i18n.search_in_folder()).color(palette.text_3),
                            ),
                    );
                    crate::ui_kit::name_if_empty(&filter, i18n.search_in_folder());
                    if filter.changed() {
                        tab.refresh(show_hidden);
                    }
                }
            });
            if self.content_search.is_on(tab.id) {
                match self
                    .content_search
                    .panel(ui, tab.id, &tab.current_dir, &i18n)
                {
                    Some(crate::search_ui::PanelAction::Reveal(path)) => {
                        deferred_actions.push(DeferredPaneAction::Reveal(win_idx, pane_idx, path))
                    }
                    Some(crate::search_ui::PanelAction::OpenSettings) => {
                        deferred_actions.push(DeferredPaneAction::OpenAiSettings)
                    }
                    None => {}
                }
            }
            ui.add_space(6.0);

            // 4. Sortable Column Headers
            let sort_spec = tab.sort;
            let columns = crate::explorer_ui::Columns {
                kind: self.config.layout.show_category_column,
                size: self.config.layout.show_size_column,
                date: self.config.layout.show_date_column,
            };
            if let Some(column) = crate::explorer_ui::header(
                ui,
                (window_id, pane_idx),
                columns,
                sort_spec,
                [
                    i18n.col_name(),
                    i18n.col_type(),
                    i18n.col_size(),
                    i18n.col_date(),
                ],
                i18n.sort_ascending(),
                i18n.sort_descending(),
            ) {
                tab.toggle_sort(column, show_hidden);
            }

            // 5. Scrollable File List with Icons, Badges, Selection & Context Menu
            let row_h = self.config.theme.row_height.max(20.0);

            let entries_snapshot = tab.entries.clone();
            let current_selected_idx = tab.selected_idx;
            let current_dir_clone = tab.current_dir.clone();
            let tab_id = tab.id;

            // Rows sit flush; `show_rows` counts this spacing per row.
            ui.spacing_mut().item_spacing.y = 0.0;
            let reveal_key = (window_id, pane_idx, tab_id);
            let pending_row = self.scroll_reveal.remove(&reveal_key);
            // A mouse drag selects. The wheel, the trackpad and the scroll bar
            // still scroll. A touch that moves before the long-press scrolls by
            // shifting this offset, because drag-to-scroll would also scroll a
            // mouse drag.
            let mut list_scroll = egui::ScrollArea::vertical()
                .id_salt(pane_scroll_salt(window_id, pane_idx))
                .auto_shrink([false, false])
                .drag_to_scroll(false);
            if let Some(row) = pending_row {
                list_scroll = aim_list_at_row(
                    &mut self.scroll_reveal,
                    &self.pane_list_view,
                    ui.ctx(),
                    list_scroll,
                    ListAim {
                        key: reveal_key,
                        row,
                        row_h,
                        total: entries_snapshot.len(),
                    },
                );
            }
            if let Some(offset) = self.list_drag.as_ref().and_then(|drag| {
                self.pane_list_view
                    .get(&(window_id, pane_idx))
                    .and_then(|view| {
                        rubber_band_autoscroll(
                            drag,
                            view,
                            ui.ctx(),
                            window_id,
                            pane_idx,
                            entries_snapshot.len(),
                            row_h,
                        )
                    })
            }) {
                list_scroll = list_scroll.vertical_scroll_offset(offset);
                ui.ctx().request_repaint();
            }
            let mut row_clicked = false;
            let list_shown =
                list_scroll.show_rows(ui, row_h, entries_snapshot.len(), |ui, row_range| {
                    for idx in row_range {
                        let Some(entry) = entries_snapshot.get(idx) else {
                            continue;
                        };
                        let is_selected = idx == current_selected_idx;
                        let is_marked = tab.marked_paths.contains(&entry.path);

                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            let row = crate::explorer_ui::Row {
                                entry,
                                kind_label: i18n.file_kind(entry.category),
                                size: if entry.is_dir {
                                    String::new()
                                } else {
                                    entry.formatted_size()
                                },
                                selected: is_selected,
                                marked: is_marked,
                                focused: is_active_pane,
                            };
                            let row_out =
                                crate::explorer_ui::file_row(ui, columns, row_h, &row, &i18n);
                            let resp = row_out.response;

                            // The name is reserved for a later OS file drag. This
                            // drag only selects. The rest of the row starts a band.
                            // Movement, not egui's 0.8s drag timeout, decides that.
                            if !modal_open {
                                note_list_press(
                                    &mut self.list_press,
                                    self.list_drag_cancelled,
                                    finger,
                                    ui,
                                    ListPlace {
                                        window_id,
                                        pane_idx,
                                        tab_id,
                                    },
                                    tab,
                                    PressTarget {
                                        rect: resp.rect,
                                        row: Some((idx, row_out.name_hit)),
                                    },
                                );
                            }

                            // Skip only a primary that went down before the secondary
                            // button. A primary press that starts afterwards is a
                            // new click, even while secondary stays down.
                            // `PointerGone` leaves egui's down flag set, so that
                            // flag alone cannot decide.
                            let older_primary = Self::primary_went_down_before_secondary(
                                ui,
                                primary_press_at,
                                secondary_press_at,
                            );
                            if resp.clicked() {
                                // The release hit this row. Leaving `row_clicked`
                                // false would clear the selection as a background click.
                                row_clicked = true;
                                activate_this_pane = true;
                                if !older_primary {
                                    let mods = ui.input(|i| i.modifiers);
                                    tab.click_row(idx, mods.shift, mods.command);
                                    // A click moves this window's selection. The open preview
                                    // follows only the window that opened it.
                                    // `opener` is already cleared on close; `open` stays so a close that
                                    // forgets the id still cannot load a file.
                                    if self.preview.open && self.preview.opener == Some(window_id) {
                                        self.preview.load_entry(ctx, entry, false);
                                    }
                                }
                            }

                            if resp.double_clicked() {
                                row_clicked = true;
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

                            // Right-Click Context Menu on File / Folder.
                            // A row already in the selection keeps the whole set.
                            // Any other row becomes the only selection, and every
                            // action below reads that same set.
                            // A drag does not open this menu. A still touch does, once egui's
                            // long-touch fires. That wait is 2s while a finger is down,
                            // and the menu's `prepare_context_row` selects an unselected row.
                            // A touch left behind by focus loss is not that finger. After
                            // the abandoned-touch limit the click duration is finite, and
                            // the next held frame is a long-touch. That frame does not
                            // register a menu: the popup would stay the top hit and the
                            // next right-click, with the primary button still down, would
                            // miss the row. A secondary click still opens this menu.
                            let menu_blocked = self.list_drag_cancelled
                                || list_drag_is(&self.list_drag, window_id, pane_idx);
                            let secondary_on_row = Self::secondary_click_this_frame(ui, &resp);
                            // A secondary click on another row is that row's click.
                            // Registering this menu would let this row take it.
                            let secondary_click = ui.input(|input| {
                                input.pointer.button_clicked(egui::PointerButton::Secondary)
                            });
                            let click_on_another_row = secondary_click && !secondary_on_row;
                            if !(menu_blocked
                                || Self::leftover_long_touch_without_click(
                                    ui,
                                    &resp,
                                    block_leftover_touch_menu,
                                )
                                || click_on_another_row)
                            {
                                // The guard above keeps the leftover long-touch frame
                                // from registering a menu.
                                resp.context_menu(|ui| {
                                    if secondary_on_row {
                                        // The right-click opened this menu while the
                                        // primary press was still a list gesture.
                                        // That press must not become a drag or a click.
                                        self.list_press = None;
                                    }
                                    tab.prepare_context_row(idx);
                                    // One menu for the selection. A folder in that set
                                    // drops file verbs, including when the pointer is on a file.
                                    let menu_targets = tab.actionable_paths();
                                    let selection_has_folder =
                                        crate::explorer_ui::selection_has_folder(
                                            &tab.entries,
                                            &menu_targets,
                                        );
                                    let clicked_can_edit = !entry.is_dir
                                        && matches!(
                                            entry.category,
                                            FileCategory::Text
                                                | FileCategory::Code
                                                | FileCategory::Document
                                        );
                                    ui.strong(format!(
                                        "{} {}",
                                        entry.category.icon_glyph(),
                                        entry.name
                                    ));
                                    ui.separator();

                                    if ui.button(i18n.fn_preview()).clicked() {
                                        deferred_actions
                                            .push(DeferredPaneAction::OpenPreview(entry.clone()));
                                        ui.close_menu();
                                    }

                                    if crate::explorer_ui::show_edit_verb(
                                        clicked_can_edit,
                                        selection_has_folder,
                                        menu_targets.len(),
                                    ) && ui.button(i18n.fn_f4_edit()).clicked()
                                    {
                                        deferred_actions.push(DeferredPaneAction::OpenPreviewEdit(
                                            entry.clone(),
                                        ));
                                        ui.close_menu();
                                    }

                                    // Image Quick Edit Menu directly inside the Right-Click Context Menu!
                                    // A folder in the selection makes this a file-only verb, so it
                                    // stays off whichever selected row was clicked.
                                    if crate::explorer_ui::show_file_only_verb(
                                        entry.category == FileCategory::Image,
                                        selection_has_folder,
                                    ) {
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
                                    if !menu_targets.is_empty()
                                        && ui.button(i18n.menu_copy()).clicked()
                                    {
                                        deferred_actions.push(
                                            DeferredPaneAction::CopyToClipboard {
                                                sources: menu_targets.clone(),
                                            },
                                        );
                                        ui.close_menu();
                                    }
                                    if !menu_targets.is_empty()
                                        && ui.button(i18n.menu_cut()).clicked()
                                    {
                                        deferred_actions.push(DeferredPaneAction::CutToClipboard {
                                            sources: menu_targets.clone(),
                                        });
                                        ui.close_menu();
                                    }
                                    if ui.button(i18n.menu_paste()).clicked() {
                                        deferred_actions.push(DeferredPaneAction::PasteInto {
                                            dest: current_dir_clone.clone(),
                                            opener: opener_id,
                                        });
                                        ui.close_menu();
                                    }
                                    let offer_side_copy = self.config.layout.pane_orientation
                                        != PaneOrientation::SinglePane;
                                    if offer_side_copy
                                        && !menu_targets.is_empty()
                                        && ui.button(i18n.menu_copy_to_other_tab()).clicked()
                                    {
                                        deferred_actions.push(DeferredPaneAction::CopyToOpposite {
                                            win: win_idx,
                                            pane: pane_idx,
                                            sources: menu_targets.clone(),
                                        });
                                        ui.close_menu();
                                    }
                                    if offer_side_copy
                                        && !menu_targets.is_empty()
                                        && ui.button(i18n.menu_move_to_other_tab()).clicked()
                                    {
                                        deferred_actions.push(DeferredPaneAction::MoveToOpposite {
                                            win: win_idx,
                                            pane: pane_idx,
                                            sources: menu_targets.clone(),
                                        });
                                        ui.close_menu();
                                    }
                                    // Rename edits one name. It is offered only when that
                                    // one file is the whole selection.
                                    if menu_targets.len() == 1
                                        && ui.button(i18n.dlg_rename()).clicked()
                                    {
                                        deferred_actions.push(DeferredPaneAction::StartRename(
                                            menu_targets[0].clone(),
                                            menu_targets[0]
                                                .file_name()
                                                .map(|name| name.to_string_lossy().into_owned())
                                                .unwrap_or_else(|| entry.name.clone()),
                                        ));
                                        ui.close_menu();
                                    }
                                    if !menu_targets.is_empty()
                                        && ui
                                            .button(
                                                egui::RichText::new(i18n.fn_f8_delete())
                                                    .color(crate::ui_kit::Palette::of(ui).danger),
                                            )
                                            .clicked()
                                    {
                                        // `..` is not a file. Its menu still offers the selection, and
                                        // even one file is a selection delete: a refresh that
                                        // drops that file must not delete the stored path.
                                        let clicked_is_target = entry.category
                                            != FileCategory::ParentDir
                                            && menu_targets.iter().any(|path| path == &entry.path);
                                        deferred_actions.push(DeferredPaneAction::Trash {
                                            targets: menu_targets.clone(),
                                            window_id,
                                            pane: pane_idx,
                                            tab_id,
                                            source: if clicked_is_target && menu_targets.len() == 1
                                            {
                                                DeleteOrigin::ContextRow
                                            } else {
                                                DeleteOrigin::Selection
                                            },
                                        });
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
                                        let packed = tab.actionable_paths();
                                        if !packed.is_empty()
                                            && ui.button(i18n.menu_zip()).clicked()
                                        {
                                            // One file keeps its own name. Several files are the
                                            // selection, so the archive is not named after the row
                                            // that happened to be clicked. An existing file is kept.
                                            let stem = if packed.len() == 1 {
                                                packed[0]
                                                    .file_name()
                                                    .map(|name| name.to_string_lossy().into_owned())
                                                    .unwrap_or_else(|| "selection".to_string())
                                            } else {
                                                "selection".to_string()
                                            };
                                            let zip_out =
                                                unused_zip_path(&current_dir_clone, &stem);
                                            deferred_actions
                                                .push(DeferredPaneAction::PackZip(zip_out, packed));
                                            ui.close_menu();
                                        }
                                        let sole = tab.actionable_paths();
                                        let this_only = sole.len() == 1 && sole[0] == entry.path;
                                        if this_only
                                            && entry.extension.eq_ignore_ascii_case("zip")
                                            && ui.button(i18n.menu_unzip()).clicked()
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
                                        if crate::explorer_ui::show_file_only_verb(
                                            !entry.is_dir,
                                            selection_has_folder,
                                        ) {
                                            if ui.button(i18n.tool_checksums()).clicked() {
                                                deferred_actions.push(
                                                    DeferredPaneAction::ShowChecksums(
                                                        tab.actionable_paths(),
                                                    ),
                                                );
                                                ui.close_menu();
                                            }
                                            if this_only && ui.button(i18n.tool_split()).clicked() {
                                                deferred_actions.push(
                                                    DeferredPaneAction::SplitFile(
                                                        entry.path.clone(),
                                                    ),
                                                );
                                                ui.close_menu();
                                            }
                                            if this_only
                                                && entry.name.ends_with(".001")
                                                && ui.button(i18n.menu_combine()).clicked()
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
                            }
                        });
                    }
                });
            let view = PaneListView {
                scroll_id: list_shown.id,
                viewport: list_shown.inner_rect,
                viewport_h: list_shown.inner_rect.height(),
                row_h,
            };
            self.pane_list_view.insert((window_id, pane_idx), view);
            // The gap under the last row is not a row. A drag there is a band.
            let content_bottom = list_shown.inner_rect.top()
                + (entries_snapshot.len() as f32 * row_h - list_shown.state.offset.y).max(0.0);
            let empty = egui::Rect::from_min_max(
                egui::pos2(
                    list_shown.inner_rect.left(),
                    content_bottom.min(list_shown.inner_rect.bottom()),
                ),
                list_shown.inner_rect.right_bottom(),
            );
            if empty.height() > 1.0 && !modal_open {
                let _empty_resp = ui.interact(
                    empty,
                    ui.id().with((window_id, pane_idx, "list-empty")),
                    egui::Sense::click_and_drag(),
                );
                note_list_press(
                    &mut self.list_press,
                    self.list_drag_cancelled,
                    finger,
                    ui,
                    ListPlace {
                        window_id,
                        pane_idx,
                        tab_id,
                    },
                    tab,
                    PressTarget {
                        rect: empty,
                        row: None,
                    },
                );
            }
            let place = ListPlace {
                window_id,
                pane_idx,
                tab_id,
            };
            let language = self.config.language;
            let effect = {
                let mut gesture = ListGesture {
                    press: &mut self.list_press,
                    drag: &mut self.list_drag,
                    cancelled: &mut self.list_drag_cancelled,
                    status: &mut self.status_text,
                    language,
                };
                advance_list_gesture(&mut gesture, tab, ui, &view, place)
            };
            match effect {
                GestureEffect::None => {}
                GestureEffect::Activate => {
                    activate_this_pane = true;
                }
                GestureEffect::Row { click } => {
                    activate_this_pane = true;
                    if click {
                        row_clicked = true;
                    }
                    if self.preview.open && self.preview.opener == Some(window_id) {
                        if let Some(entry) = tab.selected_entry().cloned() {
                            self.preview.load_entry(ctx, &entry, false);
                        }
                    }
                }
            }
            if let Some(band) = paint_list_rubber_band(
                &mut self.list_drag,
                tab,
                &view,
                list_shown.state.offset.y,
                ui,
                ListPlace {
                    window_id,
                    pane_idx,
                    tab_id,
                },
            ) {
                let accent = crate::ui_kit::Palette::of(ui).accent;
                ui.painter()
                    .rect_filled(band, 1.0_f32, accent.linear_multiply(0.18));
                ui.painter()
                    .rect_stroke(band, 1.0_f32, egui::Stroke::new(1.0_f32, accent));
            }
            // A plain click on the list background clears the selection.
            // A click that hit a row is consumed above. A rubber band or a name
            // drag on this list is not that click, even on the frame the button comes up.
            let dragging_this_list = match &self.list_drag {
                Some(ListDrag::Row {
                    window_id: drag_window,
                    pane_idx: drag_pane,
                })
                | Some(ListDrag::RubberBand {
                    window_id: drag_window,
                    pane_idx: drag_pane,
                    ..
                }) => *drag_window == window_id && *drag_pane == pane_idx,
                None => false,
            };
            if !row_clicked && !modal_open && !dragging_this_list && !self.list_drag_cancelled {
                let (clicked, shift, primary, pos) = ui.input(|i| {
                    (
                        i.pointer.primary_clicked(),
                        i.modifiers.shift,
                        i.modifiers.command,
                        i.pointer.interact_pos(),
                    )
                });
                if clicked && !shift && !primary {
                    if let Some(pos) = pos {
                        // A widget on another layer (a context-menu item) is not
                        // the list background, even when it sits over the list.
                        let on_list = ui.ctx().layer_id_at(pos) == Some(ui.layer_id());
                        if list_shown.inner_rect.contains(pos) && on_list {
                            tab.clear_selection();
                        }
                    }
                }
            }

            if activate_this_pane {
                self.window_mgr.windows[win_idx].active_pane = pane_idx;
            }
        });

        // Process Deferred Actions
        for act in deferred_actions {
            match act {
                DeferredPaneAction::Reveal(w, p, file) => {
                    let tab = self.window_mgr.windows[w].panes[p].active_tab_mut();
                    tab.filter_query.clear();
                    if let Some(dir) = file.parent() {
                        if tab.current_dir != dir {
                            tab.navigate_to(dir.to_path_buf(), show_hidden);
                        } else {
                            tab.refresh(show_hidden);
                        }
                    }
                    if let Some(i) = tab.entries.iter().position(|e| e.path == file) {
                        tab.selected_idx = i;
                        tab.select_only(i);
                    }
                }
                DeferredPaneAction::OpenAiSettings => self.ai_settings.open = true,
                DeferredPaneAction::Navigate(w, p, target) => {
                    self.window_mgr.windows[w].panes[p]
                        .active_tab_mut()
                        .navigate_to(target, show_hidden);
                }
                DeferredPaneAction::OpenPreview(entry) => {
                    self.open_quick_look(ctx, win_idx, &entry, false);
                }
                DeferredPaneAction::OpenPreviewEdit(entry) => {
                    self.open_quick_look(ctx, win_idx, &entry, true);
                }
                DeferredPaneAction::OpenTtyInDir(dir) => {
                    self.tty_mgr.open_new_session_in_dir(dir);
                    if self.config.layout.tty_position == DockPosition::Hidden {
                        self.config.layout.tty_position = DockPosition::Bottom;
                    }
                }
                DeferredPaneAction::CopyToOpposite { win, pane, sources } => {
                    self.apply_opposite_copy(win, pane, sources, false);
                }
                DeferredPaneAction::MoveToOpposite { win, pane, sources } => {
                    self.apply_opposite_copy(win, pane, sources, true);
                }
                DeferredPaneAction::CopyToClipboard { sources } => {
                    self.put_paths_on_clipboard(ClipboardOp::Copy, sources);
                }
                DeferredPaneAction::CutToClipboard { sources } => {
                    self.put_paths_on_clipboard(ClipboardOp::Cut, sources);
                }
                DeferredPaneAction::PasteInto { dest, opener } => {
                    self.paste_into(dest, Some(opener))
                }
                DeferredPaneAction::StartRename(path, name) => {
                    self.modal = ModalDialog::RenameSingle {
                        target_path: path,
                        new_name: name,
                        problem: None,
                    };
                }
                DeferredPaneAction::Trash {
                    targets,
                    window_id,
                    pane,
                    tab_id,
                    source,
                } => {
                    self.trash_from_origin(targets, source, window_id, pane, tab_id);
                }
                DeferredPaneAction::PackZip(out_zip, sources) => {
                    match pack_to_zip(&sources, &out_zip) {
                        Ok(cnt) => {
                            self.status_text =
                                format!("Packed {} files -> {}", cnt, out_zip.display());
                            self.window_mgr.refresh_all_windows(show_hidden);
                        }
                        Err(err) => self.status_text = err,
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
                        first_part.to_string_lossy().trim_end_matches(".001")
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

    /// Asks what to do with a plaintext API key that could not be moved to the key store.
    fn render_legacy_key_prompt(&mut self, ctx: &egui::Context) {
        self.legacy_key_prompt_open =
            legacy_key_prompt_stays_open(self.legacy_key_prompt_open, &self.config.ai);
        if !self.legacy_key_prompt_open {
            return;
        }
        let is_ko = self.config.language == Language::Korean;
        let mut choice = None;
        egui::Window::new(if is_ko {
            "🔑 API 키 저장"
        } else {
            "🔑 API key storage"
        })
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            if let Some(notice) = self.config.ai.key_notice(is_ko) {
                ui.label(notice);
            }
            ui.horizontal(|ui| {
                let this_run = if is_ko {
                    "이번 실행만 쓰고 파일에서 지우기(권장)"
                } else {
                    "Use it this run only and remove it from the file (recommended)"
                };
                if ui.button(this_run).clicked() {
                    choice = Some(LegacyKeyChoice::ThisRunOnly);
                }
                let later = if is_ko {
                    "나중에(파일에 그대로 두고 경고 계속 표시)"
                } else {
                    "Later (keep it in the file and keep warning)"
                };
                if ui.button(later).clicked() {
                    choice = Some(LegacyKeyChoice::Later);
                }
            });
        });
        if let Some(choice) = choice {
            self.config.ai.resolve_legacy_key(choice);
            self.legacy_key_prompt_open = false;
            if let Err(e) = self.config.save() {
                self.status_text = format!("⚠ {}", e);
            } else if let Some(notice) = self.config.ai.key_notice(is_ko) {
                self.status_text = notice;
            }
        }
    }

    fn render_modals(&mut self, ctx: &egui::Context) {
        self.close_side_pair_dialogs();
        let i18n = I18n::new(self.config.language);
        let show_hidden = self.config.layout.show_hidden_files;
        let mut close_modal = false;
        let mut navigate_to_found: Option<PathBuf> = None;
        let mut run_sync = false;

        let mut create_folder = false;
        match &mut self.modal {
            ModalDialog::None => {}
            ModalDialog::CreateFolder {
                parent_dir,
                folder_name,
            } => {
                let shown = crate::ui_kit::modal(ctx, "file_new_folder", 420.0, |ui| {
                    crate::ui_kit::title(ui, i18n.dlg_new_folder(), None);
                    crate::ui_kit::hint(ui, i18n.dlg_location(&parent_dir.display().to_string()));
                    ui.add_space(8.0);
                    let field = ui
                        .add(egui::TextEdit::singleline(folder_name).desired_width(f32::INFINITY));
                    field.request_focus();
                    ui.add_space(10.0);
                    dialog_buttons(
                        ui,
                        i18n.dlg_create(),
                        true,
                        None,
                        false,
                        i18n.common_cancel(),
                        false,
                    )
                });
                let entered = ctx.input(|i| i.key_pressed(egui::Key::Enter));
                match shown.inner.flatten() {
                    Some(DialogChoice::Confirm) => create_folder = true,
                    Some(DialogChoice::Cancel) => close_modal = true,
                    _ if entered => create_folder = true,
                    _ => {}
                }
                if create_folder {
                    let target = parent_dir.join(folder_name.trim());
                    if create_directory(&target).is_ok() {
                        self.status_text = i18n.status_created(&target.display().to_string());
                        self.window_mgr.refresh_all_windows(show_hidden);
                    }
                    close_modal = true;
                }
                if shown.dismissed {
                    close_modal = true;
                }
            }
            ModalDialog::CreateFile {
                parent_dir,
                file_name,
                initial_content,
            } => {
                let shown = crate::ui_kit::modal(ctx, "file_new_text", 520.0, |ui| {
                    crate::ui_kit::title(ui, i18n.dlg_new_file(), None);
                    crate::ui_kit::hint(ui, i18n.dlg_location(&parent_dir.display().to_string()));
                    ui.add_space(8.0);
                    ui.add(egui::TextEdit::singleline(file_name).desired_width(f32::INFINITY));
                    ui.add_space(6.0);
                    ui.add(
                        egui::TextEdit::multiline(initial_content)
                            .code_editor()
                            .desired_rows(6)
                            .desired_width(f32::INFINITY),
                    );
                    ui.add_space(10.0);
                    dialog_buttons(
                        ui,
                        i18n.dlg_save(),
                        true,
                        None,
                        false,
                        i18n.common_cancel(),
                        false,
                    )
                });
                match shown.inner.flatten() {
                    Some(DialogChoice::Confirm) => {
                        let target = parent_dir.join(file_name.trim());
                        if create_empty_or_text_file(&target, initial_content).is_ok() {
                            self.status_text = i18n.status_created(&target.display().to_string());
                            self.window_mgr.refresh_all_windows(show_hidden);
                        }
                        close_modal = true;
                    }
                    Some(DialogChoice::Cancel) => close_modal = true,
                    _ => {}
                }
                if shown.dismissed {
                    close_modal = true;
                }
            }
            ModalDialog::RenameSingle {
                target_path,
                new_name,
                problem,
            } => {
                let shown = crate::ui_kit::modal(ctx, "file_rename", 420.0, |ui| {
                    crate::ui_kit::title(ui, i18n.dlg_rename(), None);
                    ui.add_space(8.0);
                    let field =
                        ui.add(egui::TextEdit::singleline(new_name).desired_width(f32::INFINITY));
                    field.request_focus();
                    if field.changed() {
                        *problem = None;
                    }
                    // Warn while the name is typed (empty, taken, ...) and keep Rename
                    // off until it is usable; a refusal from the rename itself stays.
                    let live = crate::fs_engine::rename_problem(target_path, new_name);
                    if let Some(e) = live.as_ref().or(problem.as_ref()) {
                        let p = crate::ui_kit::Palette::of(ui);
                        ui.add_space(4.0);
                        ui.label(egui::RichText::new(i18n.rename_error(e)).color(p.danger));
                    }
                    ui.add_space(10.0);
                    dialog_buttons(
                        ui,
                        i18n.dlg_rename(),
                        live.is_none(),
                        None,
                        false,
                        i18n.common_cancel(),
                        false,
                    )
                });
                let entered = ctx.input(|i| i.key_pressed(egui::Key::Enter));
                let confirm = match shown.inner.flatten() {
                    Some(DialogChoice::Confirm) => true,
                    Some(DialogChoice::Cancel) => {
                        close_modal = true;
                        false
                    }
                    _ => entered,
                };
                if confirm {
                    // A refused name keeps the dialog open with the reason; nothing
                    // is ever merged into the parent or overwritten.
                    match crate::fs_engine::rename_entry(target_path, new_name) {
                        Ok(renamed) => {
                            if renamed.is_some() {
                                self.window_mgr.refresh_all_windows(show_hidden);
                            }
                            close_modal = true;
                        }
                        Err(e) => *problem = Some(e),
                    }
                }
                if shown.dismissed {
                    close_modal = true;
                }
            }
            ModalDialog::ConfirmDelete {
                targets,
                source,
                window_id,
                pane,
                tab_id,
            } => {
                let targets = targets.clone();
                let source = *source;
                let window_id = *window_id;
                let pane = *pane;
                let tab_id = *tab_id;
                // A dialog built without `open_confirm_delete` records ids on
                // the first frame, before the button is read. A later frame
                // does not record them again, so a swapped file is not the
                // one Yes deletes.
                if self.confirm_ids.is_empty() {
                    self.confirm_ids = targets
                        .iter()
                        .map(|path| (path.clone(), crate::fs_engine::EntryStamp::capture(path)))
                        .collect();
                }
                // Drawn from the same reach confirm uses below, including a
                // closed window (`open == false`), which is zero paths.
                let reach = self.delete_targets(&targets, source, window_id, pane, tab_id);
                let sentence = delete_question(&reach);
                let asking = matches!(&sentence, DeleteSentence::Ask(_));
                let question = if self.no_bin_delete {
                    if let DeleteSentence::Ask(n) = sentence {
                        i18n.dlg_no_bin_question(n, self.pending_trash.len())
                    } else {
                        delete_sentence(&i18n, sentence)
                    }
                } else {
                    delete_sentence(&i18n, sentence)
                };
                let offer_delete = delete_is_offered(&reach);
                let closed_status = (!asking).then(|| question.clone());
                // The card marks the path confirm will use, so `a.txt/` is not
                // "already gone" when the listed `a.txt` is still there.
                let missing_flags: Vec<bool> = targets
                    .iter()
                    .map(|path| delete_card_missing(path, &reach))
                    .collect();
                let shown = crate::ui_kit::modal(ctx, "file_delete", 460.0, |ui| {
                    let p = crate::ui_kit::Palette::of(ui);
                    ui.horizontal(|ui| {
                        crate::ui_icons::icon(ui, VectorIcon::Delete, 18.0, p.danger);
                        crate::ui_kit::title(ui, i18n.dlg_delete(), None);
                    });
                    crate::ui_kit::hint(ui, question);
                    ui.add_space(6.0);
                    crate::ui_kit::card(ui, |ui| {
                        for (t, missing) in targets.iter().take(10).zip(&missing_flags) {
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(t.to_string_lossy())
                                        .monospace()
                                        .small()
                                        .color(p.text_2),
                                );
                                if *missing {
                                    ui.label(
                                        egui::RichText::new(i18n.delete_already_missing())
                                            .small()
                                            .color(p.text_2),
                                    );
                                }
                            });
                        }
                        // The card draws the first ten paths and keeps that order.
                        // Paths after those still count when they are already gone.
                        if targets.len() > 10 {
                            let hidden = targets.len() - 10;
                            let missing =
                                missing_flags.iter().skip(10).filter(|flag| **flag).count();
                            crate::ui_kit::hint(ui, i18n.delete_hidden_rest(hidden, missing));
                        }
                    });
                    ui.add_space(10.0);
                    dialog_buttons(
                        ui,
                        if offer_delete {
                            i18n.dlg_delete_button()
                        } else {
                            i18n.common_close()
                        },
                        true,
                        Some("file_delete"),
                        offer_delete,
                        if offer_delete {
                            i18n.dlg_delete_no()
                        } else {
                            i18n.common_cancel()
                        },
                        offer_delete,
                    )
                });
                match shown.inner.flatten() {
                    Some(DialogChoice::Confirm) => {
                        // `reach` was chosen before the dialog drew, on this same
                        // frame, so the status names the reason the question named.
                        // The files waiting in the trash move only when this
                        // frame is still asking. A yes left over after those
                        // files vanished does not move them.
                        let extra = if self.no_bin_delete && asking {
                            std::mem::take(&mut self.pending_trash)
                        } else {
                            self.pending_trash.clear();
                            Vec::new()
                        };
                        match reach {
                            DeleteTargets::TabMissing => {
                                self.status_text =
                                    delete_sentence(&i18n, DeleteSentence::TabMissing);
                            }
                            DeleteTargets::AlreadyGone => {
                                self.status_text =
                                    delete_sentence(&i18n, DeleteSentence::AlreadyGone);
                            }
                            DeleteTargets::LeftTheList => {
                                self.status_text =
                                    delete_sentence(&i18n, DeleteSentence::LeftTheList);
                            }
                            DeleteTargets::Paths(paths) => {
                                let mut deleted = 0;
                                let mut failed = 0;
                                let mut skipped = 0;
                                let mut removed = Vec::new();
                                for path in &paths {
                                    // The id was taken when the dialog opened.
                                    // A different file at this path, or a volume
                                    // that gives no id, stays.
                                    if !self.confirmed_still_same(path) {
                                        if path_present(path) {
                                            skipped += 1;
                                        }
                                        continue;
                                    }
                                    match delete_path(path) {
                                        Ok(true) => {
                                            deleted += 1;
                                            removed.push(path.clone());
                                        }
                                        // Already missing: not deleted, and not a failure.
                                        Ok(false) => {}
                                        Err(_) => failed += 1,
                                    }
                                }
                                if !removed.is_empty() {
                                    self.clear_cut_if_removed(&removed);
                                }
                                self.status_text =
                                    delete_sentence(&i18n, attempted_sentence(deleted, failed));
                                if skipped > 0 {
                                    let note = i18n.status_delete_not_same(skipped);
                                    if deleted == 0 && failed == 0 {
                                        self.status_text = note;
                                    } else {
                                        self.status_text.push(' ');
                                        self.status_text.push_str(&note);
                                    }
                                }
                                if deleted > 0 {
                                    self.window_mgr.refresh_all_windows(show_hidden);
                                }
                            }
                        }
                        let mut still_no_bin = Vec::new();
                        if !extra.is_empty() {
                            if let DeleteTargets::Paths(more) =
                                self.delete_targets(&extra, source, window_id, pane, tab_id)
                            {
                                let counts = self.commit_trash(&more);
                                still_no_bin = counts.no_bin.clone();
                                if counts.trashed > 0 || counts.failed > 0 || counts.untracked > 0 {
                                    let note = trash_status(&i18n, counts);
                                    if self.status_text.is_empty() {
                                        self.status_text = note;
                                    } else {
                                        self.status_text.push(' ');
                                        self.status_text.push_str(&note);
                                    }
                                }
                            }
                        }
                        if still_no_bin.is_empty() {
                            self.no_bin_delete = false;
                            close_modal = true;
                        } else {
                            self.no_bin_delete = true;
                            self.pending_trash.clear();
                            self.open_confirm_delete(still_no_bin, source, window_id, pane, tab_id);
                        }
                    }
                    Some(DialogChoice::Cancel) => {
                        // Close on a dialog that is not asking. The waiting
                        // trash move is dropped. The status is the reason
                        // nothing was deleted.
                        if let Some(status) = closed_status {
                            self.status_text = status;
                        }
                        self.pending_trash.clear();
                        self.no_bin_delete = false;
                        close_modal = true;
                    }
                    _ => {}
                }
                if shown.dismissed {
                    close_modal = true;
                }
            }
            ModalDialog::TrashRestore { .. } => {
                let taken = std::mem::replace(&mut self.modal, ModalDialog::None);
                let ModalDialog::TrashRestore {
                    mut pending,
                    mut ask_permanent,
                    mut occupant,
                } = taken
                else {
                    self.modal = taken;
                    return;
                };
                // `return` above is only the unreachable else. The dialog body follows.
                if pending.is_empty() {
                    close_modal = true;
                } else {
                    let name = original_leaf(&pending[0].original);
                    let question = if ask_permanent {
                        i18n.trash_replace_no_bin(&name)
                    } else {
                        i18n.trash_replace_question(&name)
                    };
                    let shown = crate::ui_kit::modal(ctx, "trash_restore", 460.0, |ui| {
                        crate::ui_kit::title(ui, i18n.dlg_delete(), None);
                        crate::ui_kit::hint(ui, question);
                        ui.add_space(10.0);
                        if ask_permanent {
                            return dialog_buttons(
                                ui,
                                i18n.dlg_delete_button(),
                                true,
                                Some("trash_restore"),
                                true,
                                i18n.dlg_delete_no(),
                                true,
                            )
                            .map(|choice| match choice {
                                DialogChoice::Confirm => RestoreChoice::Replace,
                                DialogChoice::Cancel => RestoreChoice::Back,
                            });
                        }
                        let mut choice = None;
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let cancel = ui.add(
                                egui::Button::new(i18n.common_cancel())
                                    .rounding(7.0)
                                    .min_size(egui::vec2(0.0, 26.0)),
                            );
                            if cancel.clicked() {
                                choice = Some(RestoreChoice::Cancel);
                            }
                            let skip = ui.add(
                                egui::Button::new(i18n.trash_skip())
                                    .rounding(7.0)
                                    .min_size(egui::vec2(0.0, 26.0)),
                            );
                            if skip.clicked() {
                                choice = Some(RestoreChoice::Skip);
                            }
                            let replace = ui.add(
                                egui::Button::new(i18n.trash_replace())
                                    .rounding(7.0)
                                    .min_size(egui::vec2(0.0, 26.0)),
                            );
                            crate::ui_kit::focus_by_default(&replace, "trash_restore");
                            if replace.clicked() {
                                choice = Some(RestoreChoice::Replace);
                            }
                        });
                        choice
                    });
                    let picked = if shown.dismissed {
                        Some(RestoreChoice::Cancel)
                    } else {
                        shown.inner.flatten()
                    };
                    match picked {
                        Some(RestoreChoice::Replace) => {
                            let item = pending.remove(0);
                            match self.restore_over(&item, ask_permanent, occupant.as_ref()) {
                                RestoreOver::Done => {
                                    ask_permanent = false;
                                    occupant = occupant_stamp(&pending);
                                    self.status_text = i18n.status_restored(1);
                                }
                                RestoreOver::NeedPermanent => {
                                    pending.insert(0, item);
                                    ask_permanent = true;
                                    occupant = occupant_stamp(&pending);
                                }
                                RestoreOver::Changed => {
                                    pending.insert(0, item);
                                    // The name is a different file. Drop the
                                    // permanent question and the old id. Stamping
                                    // the new file would let the next Yes delete it.
                                    ask_permanent = false;
                                    occupant = None;
                                    self.status_text = i18n.status_delete_not_same(1);
                                }
                                RestoreOver::Failed => {
                                    pending.insert(0, item);
                                    self.status_text = i18n.status_restore_failed(1);
                                }
                            }
                        }
                        Some(RestoreChoice::Skip) => {
                            pending.remove(0);
                            ask_permanent = false;
                            occupant = occupant_stamp(&pending);
                        }
                        Some(RestoreChoice::Back) => ask_permanent = false,
                        Some(RestoreChoice::Cancel) => pending.clear(),
                        None => {}
                    }
                    if pending.is_empty() {
                        close_modal = true;
                    } else {
                        self.modal = ModalDialog::TrashRestore {
                            pending,
                            ask_permanent,
                            occupant,
                        };
                    }
                }
            }
            ModalDialog::OpenSourceNotices => {
                let shown = crate::ui_kit::modal(ctx, "open_source_notices", 600.0, |ui| {
                    let p = crate::ui_kit::Palette::of(ui);
                    ui.horizontal(|ui| {
                        crate::ui_icons::icon(ui, VectorIcon::Info, 18.0, p.accent_text);
                        crate::ui_kit::title(ui, i18n.notices_title(), None);
                    });
                    crate::ui_kit::hint(ui, i18n.notices_intro());
                    crate::ui_kit::hint(ui, i18n.screen_reader_notice());
                    ui.add_space(6.0);
                    egui::ScrollArea::vertical()
                        .max_height(420.0)
                        .min_scrolled_height(360.0)
                        .show(ui, |ui| {
                            for (i, notice) in crate::notices::NOTICES.iter().enumerate() {
                                crate::ui_kit::card(ui, |ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.strong(notice.name);
                                        crate::ui_kit::chip(
                                            ui,
                                            notice.license,
                                            crate::ui_kit::Tone::Neutral,
                                        );
                                    });
                                    crate::ui_kit::hint(ui, i18n.notices_used_for(i));
                                    ui.label(
                                        egui::RichText::new(notice.copyright)
                                            .small()
                                            .color(p.text_2),
                                    );
                                    ui.hyperlink(notice.url);
                                    egui::CollapsingHeader::new(i18n.notices_full_text())
                                        .id_salt(("notice_text", notice.name))
                                        .show(ui, |ui| {
                                            ui.label(
                                                egui::RichText::new(notice.text)
                                                    .monospace()
                                                    .small(),
                                            );
                                        });
                                });
                                ui.add_space(6.0);
                            }
                            crate::ui_kit::card(ui, |ui| {
                                ui.strong(i18n.notices_app_icon());
                                crate::ui_kit::hint(ui, i18n.notices_app_icon_line());
                            });
                            ui.add_space(6.0);
                            crate::ui_kit::card(ui, |ui| {
                                ui.strong(i18n.notices_rust_title());
                                crate::ui_kit::hint(
                                    ui,
                                    i18n.notices_rust_count(crate::notices::rust_crate_count()),
                                );
                                crate::ui_kit::hint(ui, i18n.notices_crates_line());
                                egui::CollapsingHeader::new(i18n.notices_full_text())
                                    .id_salt("notice_text_rust")
                                    .show(ui, |ui| {
                                        // About 20,000 lines: lay out only the visible rows.
                                        static LINES: std::sync::OnceLock<Vec<&'static str>> =
                                            std::sync::OnceLock::new();
                                        let lines = LINES.get_or_init(|| {
                                            crate::notices::RUST_LICENSES.lines().collect()
                                        });
                                        let row = ui.text_style_height(&egui::TextStyle::Monospace);
                                        egui::ScrollArea::both()
                                            .id_salt("notice_text_rust_rows")
                                            .max_height(320.0)
                                            .show_rows(ui, row, lines.len(), |ui, range| {
                                                for line in &lines[range] {
                                                    ui.add(
                                                        egui::Label::new(
                                                            egui::RichText::new(*line).monospace(),
                                                        )
                                                        .extend(),
                                                    );
                                                }
                                            });
                                    });
                            });
                        });
                    ui.add_space(10.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        crate::ui_kit::primary_button(ui, true, i18n.common_close()).clicked()
                    })
                    .inner
                });
                if shown.inner == Some(true) || shown.dismissed {
                    close_modal = true;
                }
            }
            ModalDialog::ChecksumsView { items } => {
                egui::Window::new(i18n.tool_checksums())
                    .default_size([620.0, 320.0])
                    .show(ctx, |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            for info in items.iter() {
                                egui::Frame::group(ui.style()).show(ui, |ui| {
                                    ui.strong(info.path.to_string_lossy());
                                    crate::ui_kit::hint(
                                        ui,
                                        i18n.tool_size(&format_bytes(info.size)),
                                    );
                                    ui.monospace(format!("SHA-256: {}", info.sha256));
                                    ui.monospace(format!("MD5:     {}", info.md5));
                                });
                            }
                        });
                        if ui.button(i18n.common_close()).clicked() {
                            close_modal = true;
                        }
                    });
            }
            ModalDialog::FileCompareView { result } => {
                egui::Window::new(i18n.tool_compare())
                    .default_size([680.0, 460.0])
                    .show(ctx, |ui| {
                        ui.label(format!(
                            "{}: {} ({})",
                            i18n.tool_left(),
                            result.left_path.display(),
                            format_bytes(result.left_size)
                        ));
                        ui.label(format!(
                            "{}: {} ({})",
                            i18n.tool_right(),
                            result.right_path.display(),
                            format_bytes(result.right_size)
                        ));
                        if result.identical {
                            crate::ui_kit::chip(
                                ui,
                                i18n.tool_identical(),
                                crate::ui_kit::Tone::Success,
                            );
                        } else {
                            crate::ui_kit::chip(
                                ui,
                                i18n.tool_different(),
                                crate::ui_kit::Tone::Danger,
                            );
                            egui::ScrollArea::vertical()
                                .max_height(280.0)
                                .show(ui, |ui| {
                                    for line in &result.diff_lines {
                                        let c = if line.starts_with('-') {
                                            crate::ui_kit::Palette::of(ui).danger
                                        } else {
                                            crate::ui_kit::Palette::of(ui).success
                                        };
                                        ui.colored_label(c, egui::RichText::new(line).monospace());
                                    }
                                });
                        }
                        if ui.button(i18n.common_close()).clicked() {
                            close_modal = true;
                        }
                    });
            }
            ModalDialog::DirectorySyncView {
                left_dir,
                right_dir,
                entries,
            } => {
                egui::Window::new(i18n.tool_sync())
                    .default_size([740.0, 480.0])
                    .show(ctx, |ui| {
                        ui.label(format!(
                            "{}: {}  ⇄  {}: {}",
                            i18n.tool_left(),
                            left_dir.display(),
                            i18n.tool_right(),
                            right_dir.display()
                        ));
                        if crate::ui_kit::primary_button(ui, true, i18n.tool_sync_selected())
                            .clicked()
                        {
                            run_sync = true;
                        }
                        ui.separator();
                        egui::ScrollArea::vertical()
                            .max_height(340.0)
                            .show(ui, |ui| {
                                for item in entries.iter_mut() {
                                    ui.horizontal(|ui| {
                                        let pick = ui.checkbox(&mut item.selected_for_sync, "");
                                        let _ = crate::ui_kit::named(
                                            pick,
                                            egui::WidgetType::Checkbox,
                                            &item.file_name,
                                            Some(item.selected_for_sync),
                                        );
                                        ui.monospace(format!("{:<28}", item.file_name));
                                        ui.label(format!("{:?}", item.status));
                                    });
                                }
                            });
                        if ui.button(i18n.common_close()).clicked() {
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
                egui::Window::new(i18n.tool_search())
                    .default_size([720.0, 500.0])
                    .show(ctx, |ui| {
                        crate::ui_kit::hint(ui, i18n.dlg_location(&root_dir.display().to_string()));
                        ui.horizontal(|ui| {
                            ui.label(i18n.tool_search_name());
                            ui.text_edit_singleline(name_query);
                            ui.checkbox(use_regex, i18n.tool_search_regex());
                        });
                        ui.horizontal(|ui| {
                            ui.label(i18n.tool_search_content());
                            ui.text_edit_singleline(content_query);
                            if crate::ui_kit::primary_button(ui, true, i18n.tool_search_now())
                                .clicked()
                            {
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
                                        if ui.small_button(i18n.tool_search_go()).clicked() {
                                            navigate_to_found = Some(r.path.clone());
                                        }
                                        ui.monospace(r.path.to_string_lossy());
                                        if let Some(line) = &r.matched_line {
                                            ui.small(line);
                                        }
                                    });
                                }
                            });
                        if ui.button(i18n.common_close()).clicked() {
                            close_modal = true;
                        }
                    });
            }
            ModalDialog::SplitFileModal {
                source_file,
                chunk_kb,
            } => {
                egui::Window::new(i18n.tool_split())
                    .collapsible(false)
                    .show(ctx, |ui| {
                        crate::ui_kit::hint(ui, source_file.display().to_string());
                        ui.horizontal(|ui| {
                            ui.label(i18n.tool_split_chunk());
                            ui.add(egui::DragValue::new(chunk_kb).range(1..=1_048_576));
                        });
                        ui.horizontal(|ui| {
                            if crate::ui_kit::primary_button(ui, true, i18n.tool_split_button())
                                .clicked()
                            {
                                if let Ok(parts) =
                                    split_file_into_parts(source_file, *chunk_kb * 1024)
                                {
                                    self.status_text = i18n.status_split(parts.len());
                                    self.window_mgr.refresh_all_windows(show_hidden);
                                }
                                close_modal = true;
                            }
                            if ui.button(i18n.common_cancel()).clicked() {
                                close_modal = true;
                            }
                        });
                    });
            }
        }

        if run_sync {
            self.sync_open_directories();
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
            if matches!(self.modal, ModalDialog::ConfirmDelete { .. }) {
                self.no_bin_delete = false;
                self.pending_trash.clear();
                self.confirm_ids.clear();
            }
            self.modal = ModalDialog::None;
        }
    }

    fn secondary_viewport(window_id: usize) -> egui::ViewportId {
        egui::ViewportId::from_hash_of(format!("commander_secondary_win_{}", window_id))
    }

    fn forget_viewport_touches(&mut self, viewport: egui::ViewportId) {
        self.live_touch_ids.remove(&viewport);
        self.abandoned_touch_ids.remove(&viewport);
        self.abandoned_since.remove(&viewport);
        self.pointer_touch_ids.remove(&viewport);
        self.primary_press_at.remove(&viewport);
        self.secondary_press_at.remove(&viewport);
    }

    /// Secondary viewports that are about to disappear: every closed child,
    /// and the first still-open child (it becomes the root viewport).
    fn forget_leaving_secondary_touches(&mut self) {
        let mut handed = false;
        let leaving: Vec<usize> = self
            .window_mgr
            .windows
            .iter()
            .skip(1)
            .filter(|win| {
                let leave = !win.open || !handed;
                if win.open {
                    handed = true;
                }
                leave
            })
            .map(|win| win.window_id)
            .collect();
        for window_id in leaving {
            self.forget_viewport_touches(Self::secondary_viewport(window_id));
        }
    }

    /// This frame's close for `id`, from the root pass's viewport map.
    /// `input_for` is the previous pass, so a close that arrived now is not in it.
    /// While a child is embedded, `viewport()` is the root, not that child.
    fn viewport_close_requested(ctx: &egui::Context, id: egui::ViewportId) -> bool {
        ctx.input(|i| {
            i.raw
                .viewports
                .get(&id)
                .is_some_and(|viewport| viewport.close_requested())
        })
    }

    /// Children the user closed in this same frame, marked before the root is handed
    /// over. `close_window` then skips a closed window when it picks the new root,
    /// and the app ends when none remain open.
    fn close_children_requested_this_frame(&mut self, ctx: &egui::Context) {
        let closing: Vec<usize> = (1..self.window_mgr.windows.len())
            .filter(|&idx| {
                let win = &self.window_mgr.windows[idx];
                win.open
                    && Self::viewport_close_requested(ctx, Self::secondary_viewport(win.window_id))
            })
            .collect();
        for idx in closing {
            self.end_searches_in_window(idx);
            self.window_mgr.close_window(idx);
        }
    }

    /// Search on every tab of this window is over (the window is closing).
    fn end_searches_in_window(&mut self, win_idx: usize) {
        let Some(win) = self.window_mgr.windows.get(win_idx) else {
            return;
        };
        let tabs: Vec<u64> = win
            .panes
            .iter()
            .flat_map(|pane| pane.tabs.iter().map(|tab| tab.id))
            .collect();
        for tab in tabs {
            self.content_search.end_tab(tab);
        }
    }

    /// The main viewport was asked to close. While other windows are open, the next
    /// one moves into it (with its position and size) instead, and the app keeps
    /// running; closing the last window ends the app.
    fn close_root(&mut self, ctx: &egui::Context) {
        use crate::tabs_windows::Closed;
        self.close_children_requested_this_frame(ctx);
        self.before_closing_root();
        self.end_searches_in_window(0);
        // The next open window leaves its secondary viewport, and closed
        // children are dropped. Forget those ids before the vec changes.
        self.forget_leaving_secondary_touches();
        if let Closed::RootHandedOver { new_root } = self.window_mgr.close_window(0) {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            let (outer, inner) = ctx.input_for(Self::secondary_viewport(new_root), |i| {
                (i.viewport().outer_rect, i.viewport().inner_rect)
            });
            if let Some(o) = outer {
                ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(o.min));
            }
            if let Some(r) = inner {
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(r.size()));
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(
                self.window_mgr.windows[0].title.clone(),
            ));
            self.last_active = 0;
        }
    }

    /// Before the main window closes: when it is the last one, from here other launches
    /// are told the app is closing (they wait and then start on their own). Windows
    /// asked for just before still open, and the closing window hands over to them.
    fn before_closing_root(&mut self) {
        let others = self.window_mgr.windows.iter().skip(1).any(|w| w.open);
        if others {
            return;
        }
        if let Some(p) = &self.instance {
            let left = p.begin_closing();
            if !left.is_empty() {
                p.cancel_closing();
                self.open_asked(left);
            }
        }
    }

    /// The app ends: other launches are told so, `end_ai` ends the local AI server,
    /// then the single-instance lock is given back. Windows asked for just before the
    /// end (accepted, so their launches already exited) go to `relaunch`, which starts
    /// the app again for them once the lock is free.
    fn finish_exit(&mut self, end_ai: impl FnOnce(), mut relaunch: impl FnMut(Option<PathBuf>)) {
        let n = self.window_mgr.windows.len();
        for idx in 0..n {
            self.end_searches_in_window(idx);
        }
        let left = match &self.instance {
            Some(p) => p.begin_closing(),
            None => Vec::new(),
        };
        end_ai();
        drop(self.instance.take());
        for cmd in left {
            if let crate::instance::Command::OpenWindow { dir, .. } = cmd {
                relaunch(dir);
            }
        }
    }

    fn render_secondary_windows(&mut self, ctx: &egui::Context) {
        if self.window_mgr.windows.len() <= 1 {
            return;
        }
        let show_hidden = self.config.layout.show_hidden_files;
        let inert = self.modal_open();

        for win_idx in 1..self.window_mgr.windows.len() {
            if !self.window_mgr.windows[win_idx].open {
                continue;
            }
            let vp_id = Self::secondary_viewport(self.window_mgr.windows[win_idx].window_id);
            let title = self.window_mgr.windows[win_idx].title.clone();
            let builder = egui::ViewportBuilder::default()
                .with_title(&title)
                .with_decorations(false)
                .with_inner_size([1150.0, 720.0])
                .with_icon(std::sync::Arc::new(crate::icon::build_app_icon_data()));

            let border_color = ThemeEngine::to_color32(self.config.theme.border);
            let window_id = self.window_mgr.windows[win_idx].window_id;
            let focus = self.focus_window == Some(window_id);
            let is_ko = self.config.language == Language::Korean;
            // The root already wrote its own delay. This viewport's begin_pass
            // copies whatever is current, so the child gets its own value here.
            self.sync_touch_menu_delay_for(ctx, vp_id);
            ctx.show_viewport_immediate(vp_id, builder, |ctx, _class| {
                // Focus can arrive in this pass, after the copy above.
                self.sync_touch_menu_delay(ctx);
                // This viewport's own input. The root pass already stored its
                // times and must not be the record this window judges with.
                self.note_pointer_press_times(ctx);
                if focus {
                    self.bring_forward(ctx);
                }
                // Dialogs are drawn in the main window; Esc here cancels the open one.
                if self.modal_open() && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                    self.cancel_dialog();
                }
                let dialog_was_open = self.modal_open();
                if ctx.input(|i| i.viewport().focused == Some(true)) {
                    self.last_active = win_idx;
                }
                if Self::viewport_close_requested(ctx, vp_id) {
                    self.end_searches_in_window(win_idx);
                    self.window_mgr.close_window(win_idx);
                }
                self.handle_keyboard_shortcuts(ctx, win_idx);

                egui::TopBottomPanel::top(chrome_id("top_bar_win", window_id)).show(ctx, |ui| {
                    crate::ui_kit::inert_behind_modal(ui, inert);
                    self.render_top_menu_and_toolbar(ui, ctx, win_idx);
                });
                egui::TopBottomPanel::bottom(chrome_id("bot_bar_win", window_id)).show(ctx, |ui| {
                    crate::ui_kit::inert_behind_modal(ui, inert);
                    self.render_bottom_bars(ui, ctx, win_idx);
                });
                self.render_side_panels(ctx, win_idx, inert);
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::ui_kit::inert_behind_modal(ui, inert);
                    self.render_commander_panes(ui, ctx, win_idx);
                });
                if !dialog_was_open && self.modal_open() {
                    self.hand_dialog_to_main(window_id);
                }
                if inert && self.modal_open() {
                    egui::Area::new(egui::Id::new(("dialog_handoff_notice", window_id)))
                        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                        .order(egui::Order::Foreground)
                        .interactable(false)
                        .show(ctx, |ui| {
                            egui::Frame::popup(ui.style()).show(ui, |ui| {
                                ui.label(egui::RichText::new(handoff_notice(is_ko)).strong());
                            });
                        });
                }
                ThemeEngine::render_chromeless_window_frame(ctx, border_color);
            });
        }

        // Clean up closed secondary windows (keep window 0 always)
        let mut idx = self.window_mgr.windows.len();
        while idx > 1 {
            idx -= 1;
            if !self.window_mgr.windows[idx].open {
                let window_id = self.window_mgr.windows[idx].window_id;
                self.forget_viewport_touches(Self::secondary_viewport(window_id));
                self.window_mgr.windows.remove(idx);
            }
        }
        let _ = show_hidden;
    }
}

/// A panel, scroll, or focus id for the window `window_id`.
/// The `Vec` index changes when a window closes or the root is handed over;
/// `window_id` stays with that window, so egui does not give its memory to another.
fn chrome_id(name: &str, window_id: usize) -> String {
    format!("{name}_{window_id}")
}

/// The file-list scroll id salt: `window_id`, then the pane.
fn pane_scroll_salt(window_id: usize, pane_idx: usize) -> String {
    format!("pane_scroll_{window_id}_{pane_idx}")
}

/// How many rows meet a viewport of `viewport_h` scrolled by `offset`.
/// At least one, so PageUp and PageDown still move when the list is shorter
/// than the window or the viewport is not known yet.
fn rows_in_view(offset: f32, viewport_h: f32, row_h: f32, total: usize) -> usize {
    if total == 0 || viewport_h <= 0.0 || row_h <= 0.0 {
        return 1;
    }
    let start = (offset / row_h).floor().max(0.0) as usize;
    let end = ((offset + viewport_h) / row_h).ceil().max(0.0) as usize;
    end.min(total).saturating_sub(start.min(total)).max(1)
}

/// The smallest offset that puts `index` fully inside the viewport.
/// A row already fully inside keeps `offset`. A row taller than the viewport
/// is aligned to the top.
fn reveal_row_offset(offset: f32, viewport_h: f32, row_h: f32, index: usize, total: usize) -> f32 {
    if total == 0 || viewport_h <= 0.0 || row_h <= 0.0 {
        return offset.max(0.0);
    }
    let index = index.min(total - 1);
    let top = index as f32 * row_h;
    let bottom = top + row_h;
    let view_bottom = offset + viewport_h;
    let max_offset = (total as f32 * row_h - viewport_h).max(0.0);
    let next = if top >= offset && bottom <= view_bottom {
        offset
    } else if row_h >= viewport_h || top < offset {
        top
    } else {
        bottom - viewport_h
    };
    next.clamp(0.0, max_offset)
}

/// One file list and the row a key asked to show.
struct ListAim {
    key: (usize, usize, u64),
    row: usize,
    row_h: f32,
    total: usize,
}

/// Apply a one-shot reveal, or put it back when this list has not been measured.
fn aim_list_at_row(
    reveal: &mut HashMap<(usize, usize, u64), usize>,
    views: &HashMap<(usize, usize), PaneListView>,
    ctx: &egui::Context,
    scroll: egui::ScrollArea,
    aim: ListAim,
) -> egui::ScrollArea {
    if aim.total == 0 {
        return scroll;
    }
    let row = aim.row.min(aim.total - 1);
    let Some(view) = views.get(&(aim.key.0, aim.key.1)).copied() else {
        reveal.insert(aim.key, row);
        return scroll;
    };
    if view.viewport_h <= 1.0 {
        reveal.insert(aim.key, row);
        return scroll;
    }
    let Some(state) = egui::scroll_area::State::load(ctx, view.scroll_id) else {
        reveal.insert(aim.key, row);
        return scroll;
    };
    let next = reveal_row_offset(state.offset.y, view.viewport_h, aim.row_h, row, aim.total);
    scroll.vertical_scroll_offset(next)
}

/// Screen point to content space. Y grows down the file list, including rows
/// that are scrolled above the viewport.
fn content_point(viewport: egui::Rect, offset_y: f32, screen: egui::Pos2) -> egui::Pos2 {
    egui::pos2(
        screen.x - viewport.left(),
        offset_y + (screen.y - viewport.top()),
    )
}

fn screen_point(viewport: egui::Rect, offset_y: f32, content: egui::Pos2) -> egui::Pos2 {
    egui::pos2(
        viewport.left() + content.x,
        viewport.top() + content.y - offset_y,
    )
}

fn list_drag_is(drag: &Option<ListDrag>, window_id: usize, pane_idx: usize) -> bool {
    match drag {
        Some(ListDrag::Row {
            window_id: drag_window,
            pane_idx: drag_pane,
        })
        | Some(ListDrag::RubberBand {
            window_id: drag_window,
            pane_idx: drag_pane,
            ..
        }) => *drag_window == window_id && *drag_pane == pane_idx,
        None => false,
    }
}

fn pointer_pos(ui: &egui::Ui) -> Option<egui::Pos2> {
    ui.input(|i| i.pointer.interact_pos().or(i.pointer.latest_pos()))
}

/// Records the press on this list. A later frame decides click, drag, or touch scroll.
fn note_list_press(
    press: &mut Option<ListPress>,
    cancelled: bool,
    finger: bool,
    ui: &egui::Ui,
    place: ListPlace,
    tab: &crate::tabs_windows::TabState,
    target: PressTarget,
) {
    if cancelled || press.is_some() || !ui.input(|i| i.pointer.primary_pressed()) {
        return;
    }
    let Some(pos) = pointer_pos(ui) else {
        return;
    };
    if !target.rect.contains(pos) {
        return;
    }
    // A popup (the row menu) sits on another layer. A click there is not a list press.
    if ui.ctx().layer_id_at(pos) != Some(ui.layer_id()) {
        return;
    }
    let hit = target.row.map(|(index, name)| PressHit {
        index,
        on_name: name.contains(pos),
    });
    *press = Some(ListPress {
        place,
        origin: pos,
        hit,
        // The pointer's live touch id is a finger, even if another id was
        // abandoned. An abandoned id alone is not: the mouse keeps the 6px drag.
        touch: finger,
        scrolling: false,
        last: pos,
        started: ui.input(|i| i.time),
        snapshot: tab.snapshot_drag(),
        epoch: tab.listing_epoch,
    });
}

/// Finger moving down (`dy` positive) follows the content, matching egui's
/// `offset -= pointer_delta`.
fn scroll_list_by(ctx: &egui::Context, view: &PaneListView, rows: usize, dy: f32) {
    if dy == 0.0 {
        return;
    }
    let Some(mut state) = egui::scroll_area::State::load(ctx, view.scroll_id) else {
        return;
    };
    let max = (rows as f32 * view.row_h - view.viewport_h).max(0.0_f32);
    state.offset.y = (state.offset.y - dy).clamp(0.0_f32, max);
    state.store(ctx, view.scroll_id);
}

fn advance_list_gesture(
    gesture: &mut ListGesture<'_>,
    tab: &mut crate::tabs_windows::TabState,
    ui: &egui::Ui,
    view: &PaneListView,
    place: ListPlace,
) -> GestureEffect {
    let Some(press_place) = gesture.press.as_ref().map(|press| press.place) else {
        return GestureEffect::None;
    };
    if press_place != place {
        return GestureEffect::None;
    }
    let epoch = gesture.press.as_ref().map(|press| press.epoch).unwrap_or(0);
    if epoch != tab.listing_epoch {
        let scrolling = gesture.press.as_ref().is_some_and(|press| press.scrolling);
        if list_drag_is(gesture.drag, place.window_id, place.pane_idx) {
            if let Some(press) = gesture.press.take() {
                tab.restore_drag(press.snapshot);
            }
            *gesture.drag = None;
            *gesture.cancelled = true;
            *gesture.status =
                crate::i18n::I18n::new(gesture.language).drag_cancelled_listing_changed();
            return GestureEffect::None;
        }
        if scrolling {
            if let Some(press) = gesture.press.as_mut() {
                press.epoch = tab.listing_epoch;
            }
        } else {
            *gesture.press = None;
            return GestureEffect::None;
        }
    }

    if gesture.press.as_ref().is_some_and(|press| press.scrolling) {
        if let Some(pos) = pointer_pos(ui) {
            if let Some(press) = gesture.press.as_mut() {
                let dy = pos.y - press.last.y;
                press.last = pos;
                scroll_list_by(ui.ctx(), view, tab.entries.len(), dy);
            }
        }
        return GestureEffect::None;
    }
    if list_drag_is(gesture.drag, place.window_id, place.pane_idx) {
        return GestureEffect::None;
    }
    let Some(pos) = pointer_pos(ui) else {
        return GestureEffect::None;
    };
    let (origin, touch, started, hit) = {
        let press = gesture.press.as_ref().expect("this list's press");
        (press.origin, press.touch, press.started, press.hit)
    };
    let dist = pos.distance(origin);
    let (down, released, clicked, time, shift, primary) = ui.input(|i| {
        (
            i.pointer.primary_down(),
            i.pointer.primary_released(),
            i.pointer.primary_clicked(),
            i.time,
            i.modifiers.shift,
            i.modifiers.command,
        )
    });
    // egui's own click (`clicked`) already ran on the row. This release is the
    // one that outlasted that click, which the one-second hold reaches: after
    // 0.8s `primary_clicked` is false. `!clicked` keeps a same-frame Ctrl
    // click from being applied twice.
    if !down && released && !clicked && !*gesture.cancelled && dist <= LIST_CLICK_DISTANCE {
        *gesture.press = None;
        return match hit {
            Some(hit) => {
                tab.click_row(hit.index, shift, primary);
                GestureEffect::Row { click: true }
            }
            None => {
                if !shift && !primary {
                    tab.clear_selection();
                }
                GestureEffect::Activate
            }
        };
    }
    if down && dist > LIST_CLICK_DISTANCE {
        if touch && time - started < TOUCH_HOLD_BEFORE_DRAG {
            if let Some(press) = gesture.press.as_mut() {
                press.scrolling = true;
                press.last = pos;
            }
            scroll_list_by(ui.ctx(), view, tab.entries.len(), pos.y - origin.y);
            ui.ctx().request_repaint();
            return GestureEffect::None;
        }
        return match hit {
            Some(hit) if hit.on_name => {
                tab.begin_row_drag(hit.index, shift, primary);
                *gesture.drag = Some(ListDrag::Row {
                    window_id: place.window_id,
                    pane_idx: place.pane_idx,
                });
                GestureEffect::Row { click: false }
            }
            _ => {
                *gesture.drag = Some(ListDrag::RubberBand {
                    window_id: place.window_id,
                    pane_idx: place.pane_idx,
                    tab_id: place.tab_id,
                    press_screen: origin,
                    origin: None,
                    base: tab.marked_paths.clone(),
                });
                GestureEffect::Activate
            }
        };
    }
    GestureEffect::None
}

/// The offset to apply before this list is drawn, when the pointer is held
/// in the top or bottom edge during a rubber band. `None` when this drag is
/// not that band, or when the offset would not change.
fn rubber_band_autoscroll(
    drag: &ListDrag,
    view: &PaneListView,
    ctx: &egui::Context,
    window_id: usize,
    pane_idx: usize,
    rows: usize,
    row_h: f32,
) -> Option<f32> {
    let ListDrag::RubberBand {
        window_id: drag_window,
        pane_idx: drag_pane,
        ..
    } = drag
    else {
        return None;
    };
    if *drag_window != window_id || *drag_pane != pane_idx || view.viewport.height() <= 1.0 {
        return None;
    }
    let pointer = ctx.input(|i| i.pointer.latest_pos())?;
    if !ctx.input(|i| i.pointer.primary_down()) {
        return None;
    }
    let state = egui::scroll_area::State::load(ctx, view.scroll_id)?;
    let dt = ctx.input(|i| i.stable_dt).min(0.1);
    let next = crate::selection::marquee_scroll_offset(crate::selection::MarqueeScroll {
        offset: state.offset.y,
        viewport_top: view.viewport.top(),
        viewport_h: view.viewport.height(),
        content_h: rows as f32 * row_h,
        pointer_y: pointer.y,
        edge: LIST_DRAG_EDGE,
        speed: LIST_DRAG_SPEED,
        dt,
    });
    ((next - state.offset.y).abs() > 0.1).then_some(next)
}

/// Applies the rubber band for this pane and returns the rectangle to paint,
/// clipped to the viewport. A name drag and a band on another pane do nothing.
fn paint_list_rubber_band(
    drag: &mut Option<ListDrag>,
    tab: &mut crate::tabs_windows::TabState,
    view: &PaneListView,
    offset_y: f32,
    ui: &egui::Ui,
    place: ListPlace,
) -> Option<egui::Rect> {
    let viewport = view.viewport;
    let row_h = view.row_h;
    let ListPlace {
        window_id,
        pane_idx,
        tab_id,
    } = place;
    let tab_went_away = matches!(
        drag,
        Some(ListDrag::RubberBand {
            window_id: drag_window,
            pane_idx: drag_pane,
            tab_id: drag_tab,
            ..
        }) if *drag_window == window_id && *drag_pane == pane_idx && *drag_tab != tab_id
    );
    if tab_went_away {
        *drag = None;
        return None;
    }
    let (origin, base) = match drag {
        Some(ListDrag::RubberBand {
            window_id: drag_window,
            pane_idx: drag_pane,
            press_screen,
            origin,
            base,
            ..
        }) if *drag_window == window_id && *drag_pane == pane_idx => {
            let origin =
                *origin.get_or_insert_with(|| content_point(viewport, offset_y, *press_screen));
            (origin, base.clone())
        }
        _ => return None,
    };
    let (pointer, shift, primary, down) = ui.input(|i| {
        (
            i.pointer.latest_pos(),
            i.modifiers.shift,
            i.modifiers.command,
            i.pointer.primary_down(),
        )
    });
    if !down {
        return None;
    }
    let pointer = pointer?;
    let current = content_point(viewport, offset_y, pointer);
    let band = crate::selection::BandRect::between(origin.x, origin.y, current.x, current.y);
    let hit =
        crate::selection::rows_touched_by_band(tab.entries.len(), row_h, viewport.width(), band);
    let selectable: Vec<usize> = hit
        .into_iter()
        .filter(|&index| {
            tab.entries
                .get(index)
                .is_some_and(|entry| entry.category != FileCategory::ParentDir)
        })
        .collect();
    let focus = crate::selection::focus_nearest_row(&selectable, current.y, row_h);
    tab.apply_marquee(
        &selectable,
        &base,
        crate::selection::Marquee::from_mods(crate::selection::Mods { shift, primary }),
        focus,
    );
    // The rows were painted before this update. One more frame shows the
    // selection while the pointer is held still.
    ui.ctx().request_repaint();
    let painted = egui::Rect::from_two_pos(
        screen_point(viewport, offset_y, origin),
        screen_point(viewport, offset_y, current),
    )
    .intersect(viewport);
    (painted.width() >= 1.0 || painted.height() >= 1.0).then_some(painted)
}

/// The preview pane belongs to the explorer (one pane). Beside the AI panel it shows
/// while `room` (the width left after the navigation and AI panels, less the file
/// list's minimum) fits its minimum width; in a narrower window the AI panel wins.
fn preview_pane_shown(enabled: bool, panes: PaneOrientation, ai_shown: bool, room: f32) -> bool {
    enabled
        && panes == PaneOrientation::SinglePane
        && (!ai_shown || room >= crate::explorer_ui::PREVIEW_MIN_WIDTH)
}

/// The button a file dialog's user pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DialogChoice {
    Confirm,
    Cancel,
}

/// One step of a trash restore that found the original name taken.
enum RestoreOver {
    Done,
    /// The place has no trash. Ask before deleting the file that is there.
    NeedPermanent,
    /// The name is a different file than the one this question recorded.
    /// Nothing was deleted and nothing was restored.
    Changed,
    Failed,
}

enum RestoreChoice {
    Replace,
    Skip,
    Cancel,
    /// Leave the permanent-delete question and return to replace / skip / cancel.
    Back,
}

/// The name the user knows. The stored trash path is never shown.
fn original_leaf(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// The right-aligned button row of a file dialog: the main action, off unless
/// `enabled`, and Cancel at the right end. `danger_in` names a modal whose Cancel
/// holds the focus when it opens. `danger` paints the main action red; a delete
/// that will remove nothing passes the focus id and `danger: false`, so that
/// button is only Close.
///
/// Cancel is made first, so it is the first Tab stop. `focus_confirm` puts the
/// keyboard on the main button when the dialog opens, so Enter confirms.
/// A delete dialog uses that. Other dialogs still open on Cancel.
fn dialog_buttons(
    ui: &mut egui::Ui,
    confirm: &str,
    enabled: bool,
    danger_in: Option<&str>,
    danger: bool,
    cancel: &str,
    focus_confirm: bool,
) -> Option<DialogChoice> {
    let p = crate::ui_kit::Palette::of(ui);
    let mut choice = None;
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        // The confirm button is created first when it should take Enter, so it
        // is the first Tab stop. Creating it second leaves focus on Cancel.
        let make_cancel = |ui: &mut egui::Ui| {
            ui.add(
                egui::Button::new(cancel)
                    .rounding(7.0)
                    .min_size(egui::vec2(0.0, 26.0)),
            )
        };
        let make_main = |ui: &mut egui::Ui| {
            if danger {
                ui.add_enabled(
                    enabled,
                    egui::Button::new(egui::RichText::new(confirm).color(egui::Color32::WHITE))
                        .fill(p.danger)
                        .rounding(7.0)
                        .min_size(egui::vec2(0.0, 26.0)),
                )
            } else if danger_in.is_some() {
                ui.add_enabled(
                    enabled,
                    egui::Button::new(confirm)
                        .rounding(7.0)
                        .min_size(egui::vec2(0.0, 26.0)),
                )
            } else {
                crate::ui_kit::primary_button(ui, enabled, confirm)
            }
        };
        if focus_confirm {
            let main = make_main(ui);
            if let Some(modal_id) = danger_in {
                crate::ui_kit::focus_by_default(&main, modal_id);
            }
            if main.clicked() {
                choice = Some(DialogChoice::Confirm);
            }
            let cancel = make_cancel(ui);
            if cancel.clicked() {
                choice = Some(DialogChoice::Cancel);
            }
            return;
        }
        let cancel = make_cancel(ui);
        if let Some(modal_id) = danger_in {
            crate::ui_kit::focus_by_default(&cancel, modal_id);
        }
        if cancel.clicked() {
            choice = Some(DialogChoice::Cancel);
        }
        let main = make_main(ui);
        if main.clicked() {
            // The delete dialog's Close button is this one: it is not
            // offering a delete, so Enter must not confirm one.
            let close_only = danger_in.is_some() && !danger;
            choice = Some(if close_only {
                DialogChoice::Cancel
            } else {
                DialogChoice::Confirm
            });
        }
    });
    choice
}

#[cfg(test)]
mod close_button_tests {
    use super::{dialog_buttons, DialogChoice};

    const SCREEN: egui::Vec2 = egui::vec2(800.0, 400.0);

    fn button_center(update: &egui::accesskit::TreeUpdate, name: &str) -> egui::Pos2 {
        update
            .nodes
            .iter()
            .find_map(|(_, node)| {
                if node.role() != egui::accesskit::Role::Button || node.name() != Some(name) {
                    return None;
                }
                let bounds = node.bounds()?;
                Some(egui::pos2(
                    ((bounds.x0 + bounds.x1) / 2.0) as f32,
                    ((bounds.y0 + bounds.y1) / 2.0) as f32,
                ))
            })
            .unwrap_or_else(|| panic!("no button named {name}"))
    }

    fn press_button(
        confirm: &str,
        danger_in: Option<&str>,
        danger: bool,
        focus_confirm: bool,
    ) -> Option<DialogChoice> {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
            predicted_dt: 1.0 / 60.0,
            ..Default::default()
        };
        let laid_out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = dialog_buttons(ui, confirm, true, danger_in, danger, "취소", focus_confirm);
            });
        });
        let at = button_center(
            laid_out
                .platform_output
                .accesskit_update
                .as_ref()
                .expect("AccessKit is on"),
            confirm,
        );
        let mut time = ctx.input(|input| input.time);
        let mut seen = None;
        for (step, pressed) in [None, Some(true), Some(false)].into_iter().enumerate() {
            time += if step == 0 { 0.5 } else { 0.05 };
            let mut events = vec![egui::Event::PointerMoved(at)];
            if let Some(pressed) = pressed {
                events.push(egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
                time: Some(time),
                predicted_dt: 1.0 / 60.0,
                events,
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(choice) =
                        dialog_buttons(ui, confirm, true, danger_in, danger, "취소", focus_confirm)
                    {
                        seen = Some(choice);
                    }
                });
            });
        }
        seen
    }

    /// The delete dialog's Close button is the main button. Its return value
    /// is Cancel. A dialog that is offering an action still returns Confirm.
    #[test]
    fn the_close_button_returns_cancel() {
        assert_eq!(
            press_button("닫기", Some("file_delete"), false, false),
            Some(DialogChoice::Cancel)
        );
        assert_eq!(
            press_button("예", None, false, true),
            Some(DialogChoice::Confirm)
        );
    }
}

/// The AI panel shows only while an AI task has it open and the AI agent is on.
fn ai_panel_shown(open: bool, large_ai_enabled: bool) -> bool {
    open && large_ai_enabled
}

impl eframe::App for AiCommanderApp {
    /// Ends the local AI server so none is left running after the app closes.
    /// Other launches meanwhile hear "closing" and wait for the lock, which is given
    /// back only after the server ended.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        // Unfinished failures stay in the notice file. Successes are dropped.
        // This writes the text of those notices; it does not rename or move files.
        let _ = self.needle3.write_notice_file();
        self.finish_exit(crate::llm::supervisor::shutdown_all, relaunch_for);
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.frame(ctx);
    }
}

impl AiCommanderApp {
    /// Tells the local runtime which model each purpose should start, and stops
    /// a running server whose purpose just changed model.
    fn publish_purpose_models(&self) {
        use crate::llm::launch::{PurposePrefs, Role};
        use crate::llm::supervisor::{self, PurposePrefChange};
        let change = supervisor::publish_purpose_prefs(PurposePrefs {
            active_models: self.config.ai.active_models.clone(),
            see_images: self.config.ai.classify_see_images,
        });
        if change == PurposePrefChange::default() {
            return;
        }
        let Some(root) = self.needle3.runtime.layout.as_ref().map(|l| l.root.clone()) else {
            return;
        };
        let Some(sup) = supervisor::existing(&root) else {
            return;
        };
        if change.classify {
            sup.model_changed(Role::Classify);
        }
        if change.vision {
            sup.model_changed(Role::Vision);
        }
        if change.script {
            sup.model_changed(Role::Script);
        }
    }

    /// egui turns a still touch into a secondary click when the hold exceeds
    /// `max_click_duration` (default 0.8s). A finger waits 2s for that menu and
    /// uses 0.8s only to choose scroll or drag, so the long-touch is delayed
    /// while a touch is down.
    ///
    /// The delay is per window. [`Options`](egui::Options) is one value for the
    /// whole context, and each viewport copies it at the start of its own pass.
    /// Call this for the viewport that is about to run, and again for the root
    /// after the children, so the next root pass does not keep a child's value.
    ///
    /// Losing focus does not deliver `TouchPhase::End` or `Cancel` (Windows
    /// leaves the touch up and drops a bare `POINTER_FLAG_CANCELED`). egui
    /// keeps that touch, so `any_touches` stays true. The app remembers the
    /// ids itself. On the frame focus is lost, and on `Cancel`, the primary
    /// button is released. Later frames leave the pointer alone, so a mouse
    /// press after the window returns is a real press. While an abandoned id
    /// remains, the click duration cannot long-touch.
    ///
    /// The abandoned id is dropped when that same id starts again and the
    /// primary button is pressed on that frame, or when [`ABANDONED_TOUCH_LIMIT`]
    /// passes with no `End`. egui-winit's `on_touch` presses the button only
    /// when `pointer_touch_id` is empty or is this touch's id, and a focus loss
    /// does not clear `pointer_touch_id`. A `Start` with any other id adds
    /// `Event::Touch` and does not press, so it must not lift the mark or
    /// bring back the 2s menu. That other id stays out of the live set while
    /// an abandoned id remains.
    ///
    /// A press is a finger when the id the pointer follows is in the live set
    /// and the primary button is down. Another abandoned id on the same
    /// viewport does not turn that finger into a mouse. The infinite click
    /// lasts only until the limit, so a toolbar or dialog button can time out
    /// once `End` has failed to arrive. The finite value would make the next
    /// held frame a long-touch, since `any_touches` stays true.
    /// That frame does not register a menu.
    /// A secondary click still opens the row and tab menus.
    ///
    /// The saved duration is one value. A viewport writes it back when it no
    /// longer needs the infinite click, and clears it only when no other
    /// viewport still has an abandoned touch. The first `Start` in a frame is
    /// the pointer id. If that id ends in the same frame, the next `Start`
    /// that is still down becomes the pointer. An id that ends in the frame
    /// is not written back.
    ///
    /// `PointerState::down` is private, so the press is dropped by replacing
    /// `input.pointer`. That also clears the pointer position. The next move
    /// brings the position back. This replacement runs only on the focus-loss
    /// frame and on `Cancel`.
    ///
    /// A pen is not a separate event. winit's `Touch` and egui's `Event::Touch`
    /// carry a device id, a touch id, a phase, a position and a force, and no
    /// tool kind. A pen the platform delivers as a touch takes this same path.
    /// A pen the platform delivers as a mouse does not. The value is read at
    /// the start of the next pass.
    fn sync_touch_menu_delay(&mut self, ctx: &egui::Context) {
        self.sync_touch_menu_delay_for(ctx, ctx.viewport_id());
    }

    /// The pointer's touch id is still live and the primary button is down.
    fn live_finger(&self, ctx: &egui::Context) -> bool {
        let viewport = ctx.viewport_id();
        let followed = self.pointer_touch_ids.get(&viewport).copied();
        let live = followed.is_some_and(|id| {
            self.live_touch_ids
                .get(&viewport)
                .is_some_and(|ids| ids.contains(&id))
        });
        live && ctx.input(|input| input.pointer.primary_down())
    }

    /// `any_touches` is still true, and the id the pointer follows is not a
    /// live finger. The long-touch frame of that leftover touch must not
    /// register `context_menu`. A real secondary click still does.
    fn leftover_touch_blocks_menu(&self, ctx: &egui::Context) -> bool {
        ctx.input(|input| input.any_touches()) && !self.live_finger(ctx)
    }

    /// The leftover long-touch frame, with no secondary click on it.
    ///
    /// Registering the menu on that frame builds a popup. egui hit-tests the
    /// widgets from the previous frame, so the popup is still on top when the
    /// primary button is held and the next frame right-clicks the same row.
    /// `button_clicked` covers a secondary release that did not set
    /// [`egui::Response::clicked`] on this widget.
    fn leftover_long_touch_without_click(
        ui: &egui::Ui,
        response: &egui::Response,
        blocked: bool,
    ) -> bool {
        blocked && response.long_touched() && !Self::secondary_click_this_frame(ui, response)
    }

    /// A secondary click on this row. A click on another row does not count.
    ///
    /// `clicked_by` misses a secondary release that did not set
    /// [`egui::Response::clicked`] on this widget. `button_clicked` covers
    /// that release only while the pointer is inside this row.
    fn secondary_click_this_frame(ui: &egui::Ui, response: &egui::Response) -> bool {
        let pointer_here = ui.input(|input| {
            input
                .pointer
                .interact_pos()
                .or_else(|| input.pointer.latest_pos())
                .is_some_and(|pos| response.rect.contains(pos))
        });
        if !pointer_here {
            return false;
        }
        response.clicked_by(egui::PointerButton::Secondary)
            || ui.input(|input| input.pointer.button_clicked(egui::PointerButton::Secondary))
    }

    /// Another viewport still uses the infinite click, so the saved duration
    /// has to stay for when that viewport expires.
    fn another_viewport_needs_infinite_click(&self, viewport: egui::ViewportId) -> bool {
        self.abandoned_touch_ids
            .iter()
            .any(|(id, ids)| *id != viewport && !ids.is_empty())
    }

    fn remember_click_duration(&mut self, current: f64) {
        if self.saved_click_duration.is_none()
            && current.is_finite()
            && current != TOUCH_STILL_BEFORE_MENU
        {
            self.saved_click_duration = Some(current);
        }
    }

    fn sync_touch_menu_delay_for(&mut self, ctx: &egui::Context, viewport: egui::ViewportId) {
        let (active, touching, primary_down, primary_pressed, time, touches) =
            ctx.input_for(viewport, |input| {
                let blurred = input
                    .events
                    .iter()
                    .any(|event| matches!(event, egui::Event::WindowFocused(false)));
                let active = input.focused && input.viewport().focused != Some(false) && !blurred;
                let touches = input
                    .events
                    .iter()
                    .filter_map(|event| match event {
                        egui::Event::Touch { id, phase, .. } => Some((*id, *phase)),
                        _ => None,
                    })
                    .collect::<Vec<_>>();
                (
                    active,
                    input.any_touches(),
                    input.pointer.primary_down(),
                    input.pointer.primary_pressed(),
                    input.time,
                    touches,
                )
            });
        let mut live = self.live_touch_ids.remove(&viewport).unwrap_or_default();
        let mut abandoned = self
            .abandoned_touch_ids
            .remove(&viewport)
            .unwrap_or_default();
        // Ids that were already down. A `Start` on this frame is not one of
        // them, so a new press is not treated as the focus-loss frame.
        let carried = live.clone();
        let mut cancelled = false;
        // The pointer id is the first `Start` that is still down at the end
        // of the frame. A later `Start` does not replace one that is still
        // down. If that id ends here, the next `Start` that does not end
        // takes its place: egui-winit follows the next `Start` when
        // `pointer_touch_id` is empty. An id that ends here is not written
        // back below.
        let mut followed = None;
        for (id, phase) in touches {
            match phase {
                egui::TouchPhase::Start => {
                    let can_follow = followed.is_none();
                    let same_id_pressed = abandoned.contains(&id) && primary_pressed && active;
                    if same_id_pressed {
                        abandoned.remove(&id);
                        live.insert(id);
                        if can_follow {
                            followed = Some(id);
                        }
                    } else if abandoned.is_empty() {
                        live.insert(id);
                        if can_follow && primary_pressed && active {
                            followed = Some(id);
                        }
                    }
                }
                egui::TouchPhase::End | egui::TouchPhase::Cancel => {
                    cancelled |= phase == egui::TouchPhase::Cancel;
                    live.remove(&id);
                    abandoned.remove(&id);
                    if followed == Some(id) {
                        followed = None;
                    }
                    if self.pointer_touch_ids.get(&viewport) == Some(&id) {
                        self.pointer_touch_ids.remove(&viewport);
                    }
                }
                egui::TouchPhase::Move => {}
            }
        }
        let mut release = cancelled && primary_down;
        if !touching {
            live.clear();
            abandoned.clear();
            followed = None;
            self.pointer_touch_ids.remove(&viewport);
        } else if !active {
            let mut lost = false;
            for id in carried {
                if live.remove(&id) {
                    abandoned.insert(id);
                    lost = true;
                }
            }
            if lost && primary_down {
                release = true;
            }
        }
        let mut expired = false;
        if abandoned.is_empty() {
            self.abandoned_since.remove(&viewport);
        } else {
            let since = *self.abandoned_since.entry(viewport).or_insert(time);
            if time - since >= ABANDONED_TOUCH_LIMIT {
                abandoned.clear();
                self.abandoned_since.remove(&viewport);
                expired = true;
            }
        }
        if self
            .pointer_touch_ids
            .get(&viewport)
            .is_some_and(|id| !live.contains(id))
        {
            self.pointer_touch_ids.remove(&viewport);
        }
        if let Some(id) = followed {
            self.pointer_touch_ids.insert(viewport, id);
        }
        let finger = active
            && primary_down
            && self
                .pointer_touch_ids
                .get(&viewport)
                .is_some_and(|id| live.contains(id));
        if !live.is_empty() {
            self.live_touch_ids.insert(viewport, live);
        }
        let phantom = !abandoned.is_empty();
        if phantom {
            self.abandoned_touch_ids.insert(viewport, abandoned);
        }
        // The button, not the whole pointer, is what has to come up. `down`
        // has no setter, so this is the whole pointer — and only on this frame.
        if release {
            ctx.input_mut_for(viewport, |input| {
                input.pointer = Default::default();
            });
        }
        ctx.options_mut(|options| {
            let current = options.input_options.max_click_duration;
            if finger {
                self.remember_click_duration(current);
                options.input_options.max_click_duration = TOUCH_STILL_BEFORE_MENU;
            } else if phantom {
                self.remember_click_duration(current);
                options.input_options.max_click_duration = CLICK_WITHOUT_LONG_TOUCH;
            } else if let Some(saved) = self.saved_click_duration {
                options.input_options.max_click_duration = saved;
                if !self.another_viewport_needs_infinite_click(viewport) {
                    self.saved_click_duration = None;
                }
            } else if expired {
                options.input_options.max_click_duration = TOUCH_HOLD_BEFORE_DRAG;
            }
        });
    }

    /// One frame of the app; [`eframe::App::update`] without the frame handle.
    /// Remember which button went down first, for this viewport only.
    /// A later press in this frame sorts after an earlier one. Release and
    /// `PointerGone` leave the times.
    fn note_pointer_press_times(&mut self, ctx: &egui::Context) {
        let viewport = ctx.viewport_id();
        let mut primary = self.primary_press_at.get(&viewport).copied();
        let mut secondary = self.secondary_press_at.get(&viewport).copied();
        ctx.input(|input| {
            let mut step = 0.0_f64;
            for event in &input.events {
                let egui::Event::PointerButton {
                    button,
                    pressed: true,
                    ..
                } = event
                else {
                    continue;
                };
                step += 1.0e-6;
                let at = input.time + step;
                match button {
                    egui::PointerButton::Primary => primary = Some(at),
                    egui::PointerButton::Secondary => secondary = Some(at),
                    _ => {}
                }
            }
        });
        if let Some(at) = primary {
            self.primary_press_at.insert(viewport, at);
        }
        if let Some(at) = secondary {
            self.secondary_press_at.insert(viewport, at);
        }
    }

    /// The primary button went down before the secondary button.
    /// A primary press that starts later is a new list click.
    ///
    /// `clicked()` is a primary click, and every primary press is recorded
    /// from the same events. A secondary press on this frame is already in
    /// the time comparison, so it is not a separate reason to skip the click.
    fn primary_went_down_before_secondary(
        ui: &egui::Ui,
        primary_press_at: Option<f64>,
        secondary_press_at: Option<f64>,
    ) -> bool {
        let secondary_involved = ui.input(|input| {
            input.pointer.button_pressed(egui::PointerButton::Secondary)
                || input.pointer.button_down(egui::PointerButton::Secondary)
        });
        if !secondary_involved {
            return false;
        }
        matches!(
            (primary_press_at, secondary_press_at),
            (Some(primary), Some(secondary)) if primary < secondary
        )
    }

    fn frame(&mut self, ctx: &egui::Context) {
        self.note_pointer_press_times(ctx);
        self.sync_touch_menu_delay(ctx);
        // The built-in light or dark theme follows the system's setting, if chosen.
        let system_change = crate::theme::system_theme_change(&self.config, ctx.system_theme());
        if let Some(theme) = system_change.clone() {
            self.config.theme = theme;
        }
        if !self.fonts_initialized || system_change.is_some() {
            ThemeEngine::apply_theme(ctx, &self.config.theme);
            self.fonts_initialized = true;
        }

        self.tty_mgr.poll_all(ctx);
        self.publish_purpose_models();
        self.content_search
            .sync(&self.config, &mut self.needle3.runtime);
        self.poll_instance();
        self.poll_open_documents();
        self.follow_dialog_handoff(ctx, std::time::Instant::now());
        if self.focus_window == Some(self.window_mgr.windows[0].window_id) {
            self.bring_forward(ctx);
        }
        if ctx.input(|i| i.viewport().focused == Some(true)) {
            self.last_active = 0;
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            self.close_root(ctx);
        }
        // The root may have been handed over. If it had opened Quick Look, that preview closes.
        self.close_quick_look_if_opener_gone();
        self.prune_list_scroll();
        self.remember_single_pane();
        // Open ids are known for a root close already applied above. A child
        // ✕ is not known yet: that button runs with the secondary windows.
        // Finished classify and image answers are held until then.
        {
            let open = self.open_ids_for_ai(ctx);
            self.large_ai.set_open_windows(&open);
            self.needle3.set_open_windows(&open);
            self.needle3.postpone_screen = true;
        }
        // The panes restore a drag only while they are drawn, which is after
        // this. F5, F6, F8 and the toolbar would otherwise act on the band and
        // the highlight would return to the pre-drag selection too late.
        self.settle_changed_listing();
        self.handle_keyboard_shortcuts(ctx, 0);
        // While a dialog is open, nothing behind it takes clicks, Tab or Enter.
        let inert = self.modal_open();
        let root_id = self.window_mgr.windows[0].window_id;
        if let Some(why) = &self.emergency {
            let text =
                crate::ai_runtime::emergency_message(why, self.config.language == Language::Korean);
            egui::TopBottomPanel::top(chrome_id("emergency_banner", root_id)).show(ctx, |ui| {
                ui.colored_label(crate::ui_kit::Palette::of(ui).warning, text);
            });
        }

        let i18n = I18n::new(self.config.language);
        let is_ko = self.config.language == Language::Korean;
        let show_hidden = self.config.layout.show_hidden_files;

        // Top Menu & Toolbar. The id follows the window now at index 0, so a handover
        // does not give that window the previous root's scroll and focus.
        egui::TopBottomPanel::top(chrome_id("main_top_panel", root_id)).show(ctx, |ui| {
            crate::ui_kit::inert_behind_modal(ui, inert);
            self.render_top_menu_and_toolbar(ui, ctx, 0);
        });

        // Bottom Status & Function Key Bar
        egui::TopBottomPanel::bottom(chrome_id("main_bottom_status_bar", root_id)).show(
            ctx,
            |ui| {
                crate::ui_kit::inert_behind_modal(ui, inert);
                self.render_bottom_bars(ui, ctx, 0);
            },
        );

        // Built-in TTY Terminal Dock (Bottom, Top, or Floating)
        // Uses .exact_height(self.config.layout.tty_height) when docked so the panel never auto-expands
        let active_dir_0 = self.active_dir(0);
        let mut tty_height = self.config.layout.tty_height.clamp(140.0, 520.0);
        match self.config.layout.tty_position {
            DockPosition::Bottom => {
                egui::TopBottomPanel::bottom(chrome_id("tty_bottom_dock", root_id))
                    .exact_height(tty_height)
                    .show(ctx, |ui| {
                        crate::ui_kit::inert_behind_modal(ui, inert);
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
                egui::TopBottomPanel::top(chrome_id("tty_top_dock", root_id))
                    .exact_height(tty_height)
                    .show(ctx, |ui| {
                        crate::ui_kit::inert_behind_modal(ui, inert);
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
                // One terminal for the app. Its id still follows the root window, so a
                // handover does not keep the old root's position and size.
                egui::Window::new(i18n.menu_terminal())
                    .id(egui::Id::new(chrome_id("tty_floating", root_id)))
                    .open(&mut open)
                    .resizable(true)
                    .default_size([720.0, 340.0])
                    .enabled(!inert)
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

        // Explorer side panels: navigation on the left; on the right the AI panel
        // (only while an AI task is open) and the preview of the selected file.
        self.render_side_panels(ctx, 0, inert);

        self.ai_settings.render(
            ctx,
            &mut self.config,
            &self.large_ai.health,
            &mut self.needle3.runtime,
            is_ko,
            inert,
        );
        if let Some(notice) = self.ai_settings.notice.take() {
            self.status_text = notice;
        }

        // Central Commander Panes
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::ui_kit::inert_behind_modal(ui, inert);
            self.render_commander_panes(ui, ctx, 0);
        });

        // macOS Finder-Style Quick Look Preview in a separate native OS Window (toggled via Space)
        if self.preview.render_window(
            ctx,
            &i18n,
            is_ko,
            &self.config.ai,
            &mut self.needle3.runtime,
            &self.needle3.health,
        ) {
            self.window_mgr.refresh_all_windows(show_hidden);
        }
        // Arrow keys in Quick Look move the window that opened it, and only
        // while the preview is still open. A move left over after it closes
        // is dropped. A preview opened from anywhere but the root leaves index 0 alone.
        self.apply_quick_look_cursor(ctx);

        // Local organize tools window (rule-based). The folder is the one
        // that opened the window, not whichever window is now at index 0.
        self.reconcile_organize_pin();
        let (organize_dir, organize_entries) = self.organize_window_view();
        if self.needle3.render_window(
            ctx,
            &organize_dir,
            &organize_entries,
            &mut self.config.ai,
            &mut self.config.search,
            &i18n,
            inert,
            &self.config.layout.notice_hide,
        ) {
            // Apply stores the failure count on `last_conflict`. Settle takes
            // that value, so read it first. A skip-all still has zero failures
            // and still clears the cut.
            let failures = self.needle3.last_conflict_failures();
            self.window_mgr.refresh_all_windows(show_hidden);
            let reports = link_copy_reports(&self.window_mgr);
            self.needle3.settle_conflict_link_notice(&i18n, &reports);
            self.finish_cut_clipboard_with(failures);
        } else {
            self.finish_cut_clipboard();
        }
        // A removal this frame may have cleared a saved model. Publish it before
        // the next launch, which can be this same frame's dialogs.
        self.publish_purpose_models();
        // The local AI's install consent and remove dialogs, over the whole window.
        self.needle3.runtime.render_dialogs(
            ctx,
            &i18n,
            &mut self.config.ai,
            &mut self.config.search,
        );

        // Live Theme & Layout Editor Studio
        let prev_show_hidden = self.config.layout.show_hidden_files;
        self.theme_editor.selected_file = self.selected_entry(0).map(|e| e.path);
        if self
            .theme_editor
            .render_window(ctx, &mut self.config, inert)
            && self.config.layout.show_hidden_files != prev_show_hidden
        {
            self.window_mgr
                .refresh_all_windows(self.config.layout.show_hidden_files);
        }
        if let Some(font) = self.theme_editor.font_request.take() {
            self.change_font(ctx, font);
        }

        // Commander Modal Dialogs
        self.render_modals(ctx);
        self.render_legacy_key_prompt(ctx);

        // Secondary Multi-Window Viewports
        self.render_secondary_windows(ctx);
        // A child pass copies this value for itself. Put the root's back, so
        // the next root pass does not keep the child's delay.
        self.sync_touch_menu_delay(ctx);
        // A child closed in that pass is gone now. If it opened Quick Look, close that too.
        self.close_quick_look_if_opener_gone();
        // The organize window's opener may be the child that just closed.
        self.drop_organize_if_opener_gone();
        // A result that arrived while that child was closing — by the window
        // chrome or by ✕, which only clears `open` — is judged now, after the
        // window is gone, and is not put on the screen. Records already made
        // by the run stay.
        self.poll_ai_results(ctx, &organize_entries);

        // Chromeless Window Outer Border & Edge/Corner Resize Handles
        ThemeEngine::render_chromeless_window_frame(
            ctx,
            ThemeEngine::to_color32(self.config.theme.border),
        );
        // The panes saw the drag, including on the frame the button comes up,
        // so a background click does not wipe the band. Drop it after that.
        if !ctx.input(|i| i.pointer.primary_down()) {
            self.list_drag = None;
            self.list_press = None;
            self.list_drag_cancelled = false;
        }
    }
}

/// Whether the plaintext-key dialog stays open this frame. It closes once nothing is left
/// to decide, for example after a different key was typed and saved.
fn legacy_key_prompt_stays_open(open: bool, ai: &crate::config::AiConfig) -> bool {
    open && ai.needs_legacy_key_decision()
}

/// Starts the app again to open a window on `dir` that was asked for while this one
/// was ending. The new process becomes the main one, or hands the window to whichever
/// launch did.
fn relaunch_for(dir: Option<PathBuf>) {
    let _ = relaunch(std::env::current_exe(), dir);
}

/// Starts the app at `exe` on `dir`; a failure is only logged, as the app is ending.
fn relaunch(exe: std::io::Result<PathBuf>, dir: Option<PathBuf>) -> Option<std::process::Child> {
    match exe.and_then(|exe| relaunch_command(exe, dir).spawn()) {
        Ok(child) => Some(child),
        Err(e) => {
            eprintln!(
                "Cannot start the app again for a window asked for at the end: {}",
                e
            );
            None
        }
    }
}

/// A selection-delete dialog opened on window 0's active tab.
#[cfg(test)]
fn selection_delete_dialog(app: &AiCommanderApp, targets: Vec<PathBuf>) -> ModalDialog {
    let win = &app.window_mgr.windows[0];
    let pane = win.active_pane.min(1);
    ModalDialog::ConfirmDelete {
        targets,
        source: DeleteOrigin::Selection,
        window_id: win.window_id,
        pane,
        tab_id: win.panes[pane].active_tab().id,
    }
}

/// The app at `exe`, opening a window on `dir` (or its usual folder).
fn relaunch_command(exe: PathBuf, dir: Option<PathBuf>) -> std::process::Command {
    let mut cmd = std::process::Command::new(exe);
    if let Some(d) = dir {
        cmd.arg(d);
    }
    cmd
}

#[cfg(test)]
mod instance_tests {
    use super::AiCommanderApp;
    use crate::config::AppConfig;
    use crate::instance::{self, Command, Start};
    use crate::llm::store::Layout;
    use eframe::egui::{self, ViewportCommand};
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    /// A window asked for at the end is opened by the app started again on its folder.
    #[test]
    fn the_app_is_started_again_on_the_folder_asked_for() {
        let exe = PathBuf::from("/opt/app/ai-file-manager");
        let dir = PathBuf::from("/data/photos");
        let cmd = super::relaunch_command(exe.clone(), Some(dir.clone()));
        assert_eq!(cmd.get_program(), exe.as_os_str());
        assert_eq!(cmd.get_args().collect::<Vec<_>>(), [dir.as_os_str()]);
        let cmd = super::relaunch_command(exe, None);
        assert_eq!(cmd.get_args().count(), 0);
    }

    /// The command really starts: `sh` stands in for the app and runs the "folder",
    /// a script that leaves a mark.
    #[cfg(unix)]
    #[test]
    fn the_app_started_again_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let mark = tmp.path().join("mark");
        let script = tmp.path().join("script");
        std::fs::write(&script, format!("echo started > '{}'\n", mark.display())).unwrap();
        let mut child = super::relaunch(Ok(PathBuf::from("/bin/sh")), Some(script)).unwrap();
        assert!(child.wait().unwrap().success());
        assert!(super::relaunch(Ok(tmp.path().join("missing")), None).is_none());
        assert_eq!(std::fs::read_to_string(&mark).unwrap(), "started\n");
    }

    /// The app with the single-instance lock of a fresh data folder, and a request
    /// for a window on `asked` that the channel accepted but the app did not take yet.
    fn app_with_a_request(asked: &std::path::Path) -> (tempfile::TempDir, Layout, AiCommanderApp) {
        let tmp = tempfile::tempdir().unwrap();
        let layout = Layout::new(tmp.path().join("data"));
        let Start::Primary(p) = instance::start(Some(&layout), &Command::Ping) else {
            panic!("not the main process");
        };
        let app = AiCommanderApp::with_config(tmp.path().to_path_buf(), AppConfig::default())
            .with_instance(Some(p), None);
        let cmd = Command::OpenWindow {
            dir: Some(asked.to_path_buf()),
            args: vec![],
        };
        assert!(matches!(
            instance::start(Some(&layout), &cmd),
            Start::Forwarded
        ));
        (tmp, layout, app)
    }

    fn shown(app: &AiCommanderApp) -> Vec<PathBuf> {
        (0..app.window_mgr.windows.len())
            .filter(|&i| app.window_mgr.windows[i].open)
            .map(|i| app.active_dir(i))
            .collect()
    }

    /// Closing the last window while a launch's window waits to be opened opens it,
    /// and the app keeps running and taking requests.
    #[test]
    fn closing_the_last_window_opens_one_asked_for_just_before() {
        let asked = tempfile::tempdir().unwrap();
        let (_tmp, layout, mut app) = app_with_a_request(asked.path());
        assert_eq!(shown(&app).len(), 1);
        app.before_closing_root();
        assert_eq!(shown(&app).len(), 2);
        assert_eq!(shown(&app)[1], asked.path());
        // Not closing after all: a later launch is taken at once.
        let t = Instant::now();
        let cmd = Command::OpenWindow {
            dir: None,
            args: vec![],
        };
        assert!(matches!(
            instance::start(Some(&layout), &cmd),
            Start::Forwarded
        ));
        assert!(t.elapsed() < Duration::from_secs(3));
    }

    /// Folders from Finder open through the handler for other launches: each once, a
    /// file is left out with a notice.
    #[test]
    fn folders_from_finder_open_like_a_second_launch() {
        let tmp = tempfile::tempdir().unwrap();
        let photos = tmp.path().join("사진");
        std::fs::create_dir(&photos).unwrap();
        let note = tmp.path().join("note.txt");
        std::fs::write(&note, "x").unwrap();
        let mut app = AiCommanderApp::with_config(tmp.path().to_path_buf(), AppConfig::default());
        let url = |p: &std::path::Path| url::Url::from_file_path(p).unwrap().to_string();
        let mut queue = crate::open_documents::OpenQueue::default();
        queue.push([url(&photos), url(&note), url(&photos)]);
        app.open_documents(queue.take(Instant::now()));
        assert_eq!(shown(&app), vec![tmp.path().to_path_buf(), photos]);
        assert!(app.status_text.contains(&note.display().to_string()));
    }

    fn dock_click() -> crate::open_documents::Batch {
        let mut queue = crate::open_documents::OpenQueue::default();
        queue.ask_reopen();
        queue.take(Instant::now())
    }

    /// The viewport commands of one frame, for every window.
    fn commands_of_a_frame(app: &mut AiCommanderApp, ctx: &egui::Context) -> Vec<ViewportCommand> {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 1000.0),
            )),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| app.frame(ctx));
        out.viewport_output
            .into_values()
            .flat_map(|v| v.commands)
            .collect()
    }

    /// A click on the Dock icon brings the window used last forward; if that one was
    /// closed, the first open one. No window is added.
    #[test]
    fn a_dock_click_brings_the_window_used_last_forward() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = AiCommanderApp::with_config(tmp.path().to_path_buf(), AppConfig::default());
        app.open_window(0, None);
        app.open_window(0, None);
        app.focus_window = None;
        app.last_active = 1;
        app.open_documents(dock_click());
        assert_eq!(shown(&app).len(), 3);
        assert_eq!(app.focus_window, Some(app.window_mgr.windows[1].window_id));
        assert!(app.restore_window);

        app.window_mgr.close_window(1);
        app.focus_window = None;
        app.open_documents(dock_click());
        assert_eq!(shown(&app).len(), 2);
        assert_eq!(app.focus_window, Some(app.window_mgr.windows[0].window_id));
    }

    /// With no window open, a click on the Dock icon opens one.
    #[test]
    fn a_dock_click_with_no_window_open_opens_one() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = AiCommanderApp::with_config(tmp.path().to_path_buf(), AppConfig::default());
        for w in app.window_mgr.windows.iter_mut() {
            w.open = false;
        }
        app.open_documents(dock_click());
        assert_eq!(app.window_mgr.windows.len(), 2);
        assert_eq!(shown(&app).len(), 1);
        assert_eq!(app.focus_window, Some(app.window_mgr.windows[1].window_id));
        assert!(!app.restore_window, "a new window is not minimized");
    }

    /// The window comes forward on the next frame, restored first if minimized, and
    /// only once. A new window (Ctrl/Cmd+N) is focused without the restore.
    #[test]
    fn the_window_is_restored_and_focused_on_the_next_frame() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = AiCommanderApp::with_config(tmp.path().to_path_buf(), AppConfig::default());
        let ctx = egui::Context::default();
        commands_of_a_frame(&mut app, &ctx);
        let restore = ViewportCommand::Minimized(false);
        for last in [0, 1] {
            if last == 1 {
                app.open_window(0, None);
                let cmds = commands_of_a_frame(&mut app, &ctx);
                assert!(cmds.contains(&ViewportCommand::Focus), "{cmds:?}");
                assert!(!cmds.contains(&restore), "{cmds:?}");
            }
            app.last_active = last;
            app.open_documents(dock_click());
            let cmds = commands_of_a_frame(&mut app, &ctx);
            let at = |c: &ViewportCommand| cmds.iter().position(|x| x == c);
            assert!(
                at(&restore) < at(&ViewportCommand::Focus),
                "{last}: {cmds:?}"
            );
            assert!(at(&restore).is_some(), "{last}: {cmds:?}");
            assert_eq!(app.focus_window, None);
            let cmds = commands_of_a_frame(&mut app, &ctx);
            assert!(!cmds.contains(&ViewportCommand::Focus), "{last}: {cmds:?}");
            assert!(!cmds.contains(&restore), "{last}: {cmds:?}");
        }
    }

    /// While other windows stay open, closing the main one is not the app's end.
    #[test]
    fn closing_the_main_window_with_others_open_takes_nothing() {
        let asked = tempfile::tempdir().unwrap();
        let (_tmp, _layout, mut app) = app_with_a_request(asked.path());
        app.open_window(0, None);
        app.before_closing_root();
        assert_eq!(shown(&app).len(), 2, "the request waits for the next frame");
        app.poll_instance();
        assert_eq!(shown(&app).len(), 3);
    }

    /// A window asked for while the app ends is not lost: once the AI server ended
    /// and the lock is free, the app is started again for it.
    #[test]
    fn a_window_asked_for_at_the_end_starts_the_app_again() {
        let asked = tempfile::tempdir().unwrap();
        let (_tmp, layout, mut app) = app_with_a_request(asked.path());
        let mut ended_ai = false;
        let mut relaunched = Vec::new();
        app.finish_exit(
            || ended_ai = true,
            |dir| {
                assert!(
                    instance::lock_given_back(&layout),
                    "the lock is given back first"
                );
                relaunched.push(dir);
            },
        );
        assert!(ended_ai);
        assert!(app.instance.is_none());
        assert_eq!(relaunched, vec![Some(asked.path().to_path_buf())]);
    }
}

#[cfg(test)]
mod shortcut_guard_tests {
    use super::{AiCommanderApp, ModalDialog};
    use crate::ai_runtime::{HubDialog, ModelInstallerHub};
    use crate::config::{AppConfig, PaneOrientation};
    use crate::llm::manifest::Feature;
    use crate::llm::store::Layout;
    use eframe::egui;
    use std::path::PathBuf;

    /// An app on a folder with three files, the middle one selected in the left
    /// pane, the right pane on another folder, and an installer hub on a fresh data
    /// folder.
    fn app_with_a_selected_file() -> (tempfile::TempDir, PathBuf, AiCommanderApp) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("files");
        let other = tmp.path().join("other");
        std::fs::create_dir(&dir).unwrap();
        std::fs::create_dir(&other).unwrap();
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        let file = dir.join("b.txt");
        let mut app = AiCommanderApp::with_config(dir, AppConfig::default());
        let data = Layout::new(tmp.path().join("data"));
        app.needle3.runtime = ModelInstallerHub::new(Some(data));
        let win = &mut app.window_mgr.windows[0];
        win.target_pane_mut(false)
            .expect("the other pane")
            .active_tab_mut()
            .navigate_to(other, false);
        let tab = win.active_pane_mut().active_tab_mut();
        let index = tab.entries.iter().position(|e| e.path == file).unwrap();
        tab.selected_idx = index;
        tab.select_only(index);
        (tmp, file, app)
    }

    /// One frame in which `keys` are pressed, given to the shortcut handler.
    fn press(app: &mut AiCommanderApp, keys: &[egui::Key]) {
        let ctx = egui::Context::default();
        let events = keys
            .iter()
            .map(|&key| egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            })
            .collect();
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.handle_keyboard_shortcuts(ctx, 0));
    }

    fn press_mods(app: &mut AiCommanderApp, key: egui::Key, modifiers: egui::Modifiers) {
        let ctx = egui::Context::default();
        // `InputState::modifiers` is the frame's modifier state, not the field
        // on the key event.
        let input = egui::RawInput {
            modifiers,
            events: vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers,
            }],
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.handle_keyboard_shortcuts(ctx, 0));
    }

    fn ctrl_key() -> egui::Modifiers {
        egui::Modifiers {
            alt: false,
            ctrl: true,
            shift: false,
            mac_cmd: false,
            command: false,
        }
    }

    fn open_consent(app: &mut AiCommanderApp) {
        app.needle3.runtime.ask_install(Feature::Classify);
        assert!(matches!(
            app.needle3.runtime.dialog,
            Some(HubDialog::Consent(_))
        ));
    }

    /// What a file-pane key can change, and the files on disk.
    fn snapshot(tmp: &tempfile::TempDir, app: &AiCommanderApp) -> String {
        let win = &app.window_mgr.windows[0];
        let tab = win.active_pane().active_tab();
        let mut files: Vec<_> = walkdir::WalkDir::new(tmp.path().join("files"))
            .into_iter()
            .chain(walkdir::WalkDir::new(tmp.path().join("other")))
            .filter_map(|e| e.ok())
            .map(|e| e.path().to_path_buf())
            .collect();
        files.sort();
        format!(
            "modal={:?} preview={} pane={} sel={} marked={} dir={:?} status={:?} windows={} \
             tabs={} files={files:?}",
            std::mem::discriminant(&app.modal),
            app.preview.open,
            win.active_pane,
            tab.selected_idx,
            tab.marked_paths.len(),
            app.active_dir(0),
            app.status_text,
            app.window_mgr.windows.len(),
            win.active_pane().tabs.len(),
        )
    }

    /// The keys the file pane takes. Each changes something without a dialog (see
    /// `each_file_pane_key_acts_without_a_dialog`).
    const PANE_KEYS: [egui::Key; 20] = {
        use egui::Key::*;
        [
            Space, F3, F4, F5, F6, F7, F8, Delete, Enter, ArrowDown, ArrowUp, PageDown, PageUp,
            Home, End, Insert, Backspace, ArrowLeft, ArrowRight, Tab,
        ]
    };

    /// The app for trying `key`: ArrowLeft starts in the right pane so that it
    /// has something to do.
    fn app_for(key: egui::Key) -> (tempfile::TempDir, AiCommanderApp) {
        let (tmp, _file, mut app) = app_with_a_selected_file();
        // F5, F6, Tab, and the arrows act on the other pane. One pane ignores them.
        app.config.layout.pane_orientation = PaneOrientation::HorizontalDual;
        if key == egui::Key::ArrowLeft {
            app.window_mgr.windows[0].active_pane = 1;
        }
        (tmp, app)
    }

    /// F5 puts the file on the clipboard. It does not write the other pane.
    #[test]
    fn f5_copies_to_the_clipboard_and_leaves_the_other_pane() {
        let (tmp, file, mut app) = app_with_a_selected_file();
        press(&mut app, &[egui::Key::F5]);
        assert!(
            !tmp.path().join("other").join("b.txt").exists(),
            "F5 copied the file into the other pane"
        );
        let clip = crate::file_clipboard::files().unwrap().unwrap();
        assert_eq!(clip.op, crate::file_clipboard::ClipboardOp::Copy);
        assert_eq!(clip.paths, vec![file]);
    }

    /// Ctrl+F5 is the direct copy F5 used to perform.
    #[test]
    fn ctrl_f5_copies_into_the_other_pane() {
        let (tmp, file, mut app) = app_with_a_selected_file();
        app.config.layout.pane_orientation = crate::config::PaneOrientation::HorizontalDual;
        press_mods(&mut app, egui::Key::F5, ctrl_key());
        assert!(tmp.path().join("other").join("b.txt").is_file());
        assert!(file.is_file());
    }

    /// F6 cuts. Ctrl+V in the other pane moves the file and clears the cut.
    #[test]
    fn f6_cuts_and_ctrl_v_moves_into_the_active_folder() {
        let (tmp, file, mut app) = app_with_a_selected_file();
        press(&mut app, &[egui::Key::F6]);
        let clip = crate::file_clipboard::files().unwrap().unwrap();
        assert_eq!(clip.op, crate::file_clipboard::ClipboardOp::Cut);
        assert_eq!(clip.paths, vec![file.clone()]);
        assert!(file.is_file(), "a cut must not move the file yet");
        app.config.layout.pane_orientation = crate::config::PaneOrientation::HorizontalDual;
        app.window_mgr.windows[0].active_pane = 1;
        press_mods(&mut app, egui::Key::V, ctrl_key());
        assert!(tmp.path().join("other").join("b.txt").is_file());
        assert!(!file.exists());
        assert!(crate::file_clipboard::files().unwrap().is_none());
    }

    /// Ctrl+C and Ctrl+V copy. The clipboard stays, so a copy can be pasted again.
    #[test]
    fn ctrl_c_and_ctrl_v_copy_into_the_active_folder() {
        let (tmp, file, mut app) = app_with_a_selected_file();
        press_mods(&mut app, egui::Key::C, ctrl_key());
        app.config.layout.pane_orientation = crate::config::PaneOrientation::HorizontalDual;
        app.window_mgr.windows[0].active_pane = 1;
        press_mods(&mut app, egui::Key::V, ctrl_key());
        assert!(tmp.path().join("other").join("b.txt").is_file());
        assert!(file.is_file());
        assert_eq!(
            crate::file_clipboard::files().unwrap().unwrap().op,
            crate::file_clipboard::ClipboardOp::Copy
        );
    }

    /// The same name still opens the conflict list instead of overwriting.
    #[test]
    fn pasting_onto_the_same_name_opens_the_conflict_list() {
        let (tmp, file, mut app) = app_with_a_selected_file();
        let existing = tmp.path().join("other").join("b.txt");
        std::fs::write(&existing, b"old").unwrap();
        app.config.ai.local_ai_auto_conflict_check = true;
        app.config.layout.pane_orientation = crate::config::PaneOrientation::HorizontalDual;
        press(&mut app, &[egui::Key::F6]);
        app.window_mgr.windows[0].active_pane = 1;
        press_mods(&mut app, egui::Key::V, ctrl_key());
        assert!(
            !app.needle3.pending_conflicts.is_empty(),
            "paste did not open the conflict list"
        );
        assert_eq!(std::fs::read(&existing).unwrap(), b"old");
        assert!(file.is_file());
        assert_eq!(
            crate::file_clipboard::files().unwrap().unwrap().op,
            crate::file_clipboard::ClipboardOp::Cut
        );
    }

    /// A cut that moved one file and refused a folder into itself stays on the clipboard.
    #[test]
    fn a_partial_cut_keeps_the_clipboard() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("files");
        let folder = dir.join("A");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(dir.join("note.txt"), b"move-me").unwrap();
        std::fs::write(folder.join("keep.txt"), b"keep").unwrap();
        let mut app = AiCommanderApp::with_config(dir.clone(), AppConfig::default());
        let _limit = crate::fs_engine::CopyDepthLimit::set(4);
        app.window_mgr.windows[0]
            .active_pane_mut()
            .active_tab_mut()
            .select_all_files();
        press(&mut app, &[egui::Key::F6]);
        app.window_mgr.windows[0]
            .active_pane_mut()
            .active_tab_mut()
            .navigate_to(folder.clone(), false);
        press_mods(&mut app, egui::Key::V, ctrl_key());
        assert_eq!(std::fs::read(folder.join("note.txt")).unwrap(), b"move-me");
        assert!(!dir.join("note.txt").exists());
        assert!(!folder.join("A").exists(), "the cut nested A inside A");
        assert_eq!(
            crate::file_clipboard::files().unwrap().unwrap().op,
            crate::file_clipboard::ClipboardOp::Cut
        );
    }

    /// A finished cut is not pasted a second time.
    #[test]
    fn pasting_a_cut_twice_does_not_move_again() {
        let (tmp, file, mut app) = app_with_a_selected_file();
        press(&mut app, &[egui::Key::F6]);
        app.config.layout.pane_orientation = crate::config::PaneOrientation::HorizontalDual;
        app.window_mgr.windows[0].active_pane = 1;
        press_mods(&mut app, egui::Key::V, ctrl_key());
        assert!(crate::file_clipboard::files().unwrap().is_none());
        press_mods(&mut app, egui::Key::V, ctrl_key());
        assert!(tmp.path().join("other").join("b.txt").is_file());
        assert!(!file.exists());
        assert!(crate::file_clipboard::files().unwrap().is_none());
    }

    /// The source was removed before paste. Nothing is written and the cut stays.
    #[test]
    fn pasting_a_cut_whose_source_is_gone_keeps_the_clipboard() {
        let (tmp, file, mut app) = app_with_a_selected_file();
        press(&mut app, &[egui::Key::F6]);
        std::fs::remove_file(&file).unwrap();
        app.config.layout.pane_orientation = crate::config::PaneOrientation::HorizontalDual;
        app.window_mgr.windows[0].active_pane = 1;
        press_mods(&mut app, egui::Key::V, ctrl_key());
        assert!(!tmp.path().join("other").join("b.txt").exists());
        assert_eq!(
            crate::file_clipboard::files().unwrap().unwrap().op,
            crate::file_clipboard::ClipboardOp::Cut
        );
    }

    /// Pasting folder A into A is refused for both a copy and a cut.
    #[test]
    fn pasting_a_folder_into_itself_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("files");
        std::fs::create_dir(&dir).unwrap();
        let folder = dir.join("A");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("note.txt"), b"keep").unwrap();
        let mut app = AiCommanderApp::with_config(dir, AppConfig::default());
        let _limit = crate::fs_engine::CopyDepthLimit::set(4);
        let select = |app: &mut AiCommanderApp| {
            let tab = app.window_mgr.windows[0].active_pane_mut().active_tab_mut();
            let index = tab
                .entries
                .iter()
                .position(|entry| entry.name == "A")
                .unwrap();
            tab.selected_idx = index;
            tab.select_only(index);
        };
        select(&mut app);
        press(&mut app, &[egui::Key::F5]);
        app.window_mgr.windows[0]
            .active_pane_mut()
            .active_tab_mut()
            .navigate_to(folder.clone(), false);
        press_mods(&mut app, egui::Key::V, ctrl_key());
        let note = crate::i18n::I18n::new(app.config.language).status_copy_into_itself();
        assert_eq!(app.status_text, note);
        assert!(!folder.join("A").exists(), "the copy nested A inside A");
        assert_eq!(std::fs::read(folder.join("note.txt")).unwrap(), b"keep");

        app.window_mgr.windows[0]
            .active_pane_mut()
            .active_tab_mut()
            .navigate_to(tmp.path().join("files"), false);
        select(&mut app);
        press(&mut app, &[egui::Key::F6]);
        app.window_mgr.windows[0]
            .active_pane_mut()
            .active_tab_mut()
            .navigate_to(folder.clone(), false);
        press_mods(&mut app, egui::Key::V, ctrl_key());
        assert_eq!(app.status_text, note);
        assert!(folder.join("note.txt").is_file(), "the cut removed A");
        assert!(!folder.join("A").exists(), "the cut nested A inside A");
        assert_eq!(
            crate::file_clipboard::files().unwrap().unwrap().op,
            crate::file_clipboard::ClipboardOp::Cut
        );
    }

    /// The in-process clipboard is shared by every window of this process.
    #[test]
    fn a_copy_in_one_window_pastes_into_another() {
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        std::fs::write(left.join("note.txt"), b"from-left").unwrap();
        std::fs::write(left.join("cut.txt"), b"to-move").unwrap();
        let mut app = AiCommanderApp::with_config(left.clone(), AppConfig::default());
        let select = |app: &mut AiCommanderApp, name: &str| {
            let tab = app.window_mgr.windows[0].active_pane_mut().active_tab_mut();
            let index = tab
                .entries
                .iter()
                .position(|entry| entry.name == name)
                .unwrap();
            tab.selected_idx = index;
            tab.select_only(index);
        };
        select(&mut app, "note.txt");
        press(&mut app, &[egui::Key::F5]);
        let other = app.open_window(0, Some(right.clone()));
        assert_eq!(other, 1);
        app.paste_into_active(other);
        assert_eq!(std::fs::read(right.join("note.txt")).unwrap(), b"from-left");
        assert_eq!(std::fs::read(left.join("note.txt")).unwrap(), b"from-left");

        select(&mut app, "cut.txt");
        press(&mut app, &[egui::Key::F6]);
        app.paste_into_active(other);
        assert_eq!(std::fs::read(right.join("cut.txt")).unwrap(), b"to-move");
        assert!(
            !left.join("cut.txt").exists(),
            "the cut stayed in the first window"
        );
        assert!(crate::file_clipboard::files().unwrap().is_none());
    }

    /// F8 sends the selected file to the trash. The frames above reach the handler.
    #[test]
    fn f8_asks_to_delete_the_selected_file() {
        let (_tmp, file, mut app) = app_with_a_selected_file();
        press(&mut app, &[egui::Key::F8]);
        assert!(matches!(app.modal, ModalDialog::None));
        assert!(!file.exists(), "F8 left the file in place");
        assert_eq!(
            app.status_text,
            crate::i18n::I18n::new(app.config.language).status_trashed(1)
        );
    }

    /// Shift+F8 asks, then deletes for good.
    #[test]
    fn shift_f8_asks_before_a_permanent_delete() {
        let (_tmp, file, mut app) = app_with_a_selected_file();
        press_mods(&mut app, egui::Key::F8, egui::Modifiers::SHIFT);
        assert!(file.exists(), "Shift+F8 removed the file before confirm");
        assert!(
            matches!(&app.modal, ModalDialog::ConfirmDelete { targets, .. } if *targets == vec![file.clone()])
        );
    }

    #[test]
    fn f8_does_nothing_while_the_install_consent_is_open() {
        let (_tmp, file, mut app) = app_with_a_selected_file();
        open_consent(&mut app);
        press(&mut app, &[egui::Key::F8]);
        press(&mut app, &[egui::Key::Delete]);
        assert!(matches!(app.modal, ModalDialog::None));
        assert!(file.exists());
    }

    #[test]
    fn f8_does_nothing_while_the_remove_files_dialog_is_open() {
        let (_tmp, _file, mut app) = app_with_a_selected_file();
        app.needle3.runtime.dialog = Some(HubDialog::Remove {
            feature: Feature::Classify,
            freed: 0,
            next: Vec::new(),
        });
        press(&mut app, &[egui::Key::F8]);
        assert!(matches!(app.modal, ModalDialog::None));
    }

    /// The control for the test below: every listed key does something.
    #[test]
    fn each_file_pane_key_acts_without_a_dialog() {
        for key in PANE_KEYS {
            let (tmp, mut app) = app_for(key);
            let before = snapshot(&tmp, &app);
            press(&mut app, &[key]);
            assert_ne!(snapshot(&tmp, &app), before, "{key:?} did nothing");
        }
    }

    /// No file-pane key acts under the install consent, each tried on its own.
    #[test]
    fn no_file_pane_key_acts_under_the_install_consent() {
        for key in PANE_KEYS {
            let (tmp, mut app) = app_for(key);
            open_consent(&mut app);
            let before = snapshot(&tmp, &app);
            press(&mut app, &[key]);
            assert_eq!(
                snapshot(&tmp, &app),
                before,
                "{key:?} acted under the modal"
            );
        }
    }

    /// The app's own dialogs keep the file pane's keys off as well. F8 under the
    /// checksum list must not swap it for a delete confirmation.
    #[test]
    fn no_file_pane_key_acts_under_an_app_dialog() {
        for key in PANE_KEYS {
            let (tmp, mut app) = app_for(key);
            app.modal = ModalDialog::ChecksumsView { items: Vec::new() };
            let before = snapshot(&tmp, &app);
            press(&mut app, &[key]);
            assert_eq!(
                snapshot(&tmp, &app),
                before,
                "{key:?} acted under the modal"
            );
        }
    }

    /// Once the dialog is closed the shortcuts work again.
    #[test]
    fn shortcuts_come_back_when_the_dialog_closes() {
        let (_tmp, file, mut app) = app_with_a_selected_file();
        open_consent(&mut app);
        press(&mut app, &[egui::Key::F8]);
        assert!(matches!(app.modal, ModalDialog::None));
        app.needle3.runtime.dialog = None;
        press(&mut app, &[egui::Key::F8]);
        assert!(matches!(app.modal, ModalDialog::None));
        assert!(
            !file.exists(),
            "F8 left the file in place after the dialog closed"
        );
    }
}

#[cfg(test)]
mod modal_focus_tests {
    use super::AiCommanderApp;
    use crate::ai_runtime::{HubDialog, ModelInstallerHub};
    use crate::config::{
        AppConfig, ConnectionPreset, DockPosition, Language, PaneOrientation, ToolbarActionKind,
    };
    use crate::llm::manifest::Feature;
    use crate::llm::store::Layout;
    use crate::secrets::{KeyStoreHandle, MemoryKeyStore};
    use crate::ui_kit;
    use eframe::egui;
    use std::sync::Arc;

    const CONSENT: &str = "ai_install_consent";

    /// The app in Korean with the terminal docked, one AI connection, and the AI
    /// settings window open, so that "연결 삭제" and the terminal's input are on
    /// screen.
    fn app() -> (tempfile::TempDir, AiCommanderApp) {
        app_in(DockPosition::Bottom, PaneOrientation::HorizontalDual, true)
    }

    /// [`app`] with the terminal at `tty`, `panes` and the AI panel open or not.
    fn app_in(
        tty: DockPosition,
        panes: PaneOrientation,
        ai_open: bool,
    ) -> (tempfile::TempDir, AiCommanderApp) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("files");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "x").unwrap();
        let mut cfg = AppConfig {
            language: Language::Korean,
            ..AppConfig::default()
        };
        cfg.layout.tty_position = tty;
        cfg.layout.pane_orientation = panes;
        cfg.ai.large_ai_enabled = true;
        cfg.layout.show_function_key_bar = true;
        cfg.ai.add_connection(ConnectionPreset::Ollama);
        cfg.key_store = KeyStoreHandle(Arc::new(MemoryKeyStore::new()));
        let mut app = AiCommanderApp::with_config(dir, cfg);
        let data = Layout::new(tmp.path().join("data"));
        app.needle3.runtime = ModelInstallerHub::new(Some(data));
        app.ai_settings.open = true;
        app.ai_panel_open = ai_open;
        (tmp, app)
    }

    fn run(app: &mut AiCommanderApp, ctx: &egui::Context, keys: &[egui::Key]) {
        run_at(app, ctx, keys, 1600.0);
    }

    /// [`run`] with a window `width` points wide.
    fn run_at(app: &mut AiCommanderApp, ctx: &egui::Context, keys: &[egui::Key], width: f32) {
        let events = keys
            .iter()
            .map(|&key| egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            })
            .collect();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, 1000.0),
            )),
            // Long frames, so windows finish fading in (and take input) at once.
            predicted_dt: 1.0,
            events,
            ..Default::default()
        };
        // Keeps the widgets' labels for `focusable` (debug builds only).
        ctx.style_mut(|s| s.debug.show_interactive_widgets = true);
        let _ = ctx.run(input, |ctx| app.frame(ctx));
    }

    fn open_consent(app: &mut AiCommanderApp) {
        app.needle3.runtime.ask_install(Feature::Classify);
        assert!(matches!(
            app.needle3.runtime.dialog,
            Some(HubDialog::Consent(_))
        ));
    }

    fn focused(ctx: &egui::Context) -> Option<(egui::Id, egui::LayerId)> {
        let id = ctx.memory(|m| m.focused())?;
        Some((id, ctx.read_response(id)?.layer_id))
    }

    /// A widget drawn in the last frame.
    #[derive(Debug)]
    struct Widget {
        id: egui::Id,
        layer: egui::LayerId,
        enabled: bool,
        label: Option<String>,
    }

    /// The widgets of the last frame that Tab can stop at.
    fn focusable(ctx: &egui::Context) -> Vec<Widget> {
        ctx.viewport(|vp| {
            // After `run`, `prev_pass` holds the frame that just ended.
            let w = &vp.prev_pass.widgets;
            w.layers()
                .flat_map(|(_, rects)| rects.iter())
                .filter(|r| r.sense.focusable)
                .map(|r| Widget {
                    id: r.id,
                    layer: r.layer_id,
                    enabled: r.enabled,
                    label: w.info(r.id).and_then(|i| i.label.clone()),
                })
                .collect()
        })
    }

    fn remove_button(ctx: &egui::Context) -> Widget {
        let mut found = focusable(ctx);
        found.retain(|w| w.label.as_deref() == Some("연결 삭제"));
        assert_eq!(found.len(), 1, "{found:?}");
        found.pop().unwrap()
    }

    /// Focuses the "연결 삭제" button and presses Enter on it.
    fn enter_on_remove(app: &mut AiCommanderApp, ctx: &egui::Context) -> Widget {
        let button = remove_button(ctx);
        ctx.memory_mut(|m| m.request_focus(button.id));
        run(app, ctx, &[egui::Key::Enter]);
        run(app, ctx, &[]);
        button
    }

    /// The control for the tests below: without a dialog the screen's widgets are
    /// enabled, and Enter on a focused "연결 삭제" removes the connection.
    #[test]
    fn without_a_dialog_enter_on_remove_removes_the_connection() {
        let (_tmp, mut app) = app();
        let ctx = egui::Context::default();
        run(&mut app, &ctx, &[]);
        run(&mut app, &ctx, &[]);
        let enabled = focusable(&ctx).iter().filter(|w| w.enabled).count();
        assert!(enabled > 20, "{enabled}");
        let button = enter_on_remove(&mut app, &ctx);
        assert!(button.enabled);
        assert!(app.config.ai.connections.is_empty());
    }

    /// Under the consent, every widget Tab could stop at outside the consent is
    /// disabled: in the second window as well, in the explorer and in Commander,
    /// with the terminal docked or floating, the AI panel open or closed, the other
    /// tool windows open, "연결 삭제", the terminal's input, the navigation sidebar,
    /// the preview pane and the function keys (F8 deletes) included.
    #[test]
    fn the_screen_behind_the_consent_is_inert() {
        use DockPosition::{Bottom, Floating, Hidden, Top};
        use PaneOrientation::{HorizontalDual, SinglePane, VerticalDual};
        for (tty, panes, ai) in [
            (Bottom, HorizontalDual, true),
            (Top, SinglePane, true),
            (Floating, VerticalDual, false),
            (Hidden, SinglePane, false),
        ] {
            let (_tmp, mut app) = app_in(tty, panes, ai);
            app.open_window(0, None);
            app.needle3.open_modal = true;
            app.theme_editor.open = true;
            let ctx = egui::Context::default();
            run(&mut app, &ctx, &[]);
            run(&mut app, &ctx, &[]);
            let before = focusable(&ctx);
            assert!(before.iter().filter(|w| w.enabled).count() > 40, "{tty:?}");
            open_consent(&mut app);
            run(&mut app, &ctx, &[]);
            run(&mut app, &ctx, &[]);
            let modal = ui_kit::modal_layer(CONSENT);
            let behind: Vec<Widget> = focusable(&ctx)
                .into_iter()
                .filter(|w| w.layer != modal)
                .collect();
            // Most are still drawn; resize handles and the like go.
            let (n, m) = (behind.len(), before.len());
            assert!(n * 4 > m * 3, "{tty:?}: {n} of {m}");
            let enabled: Vec<&Widget> = behind.iter().filter(|w| w.enabled).collect();
            assert!(enabled.is_empty(), "{tty:?}/{panes:?}/{ai}: {enabled:?}");
            assert!(!remove_button(&ctx).enabled);
        }
    }

    fn panel_shown(ctx: &egui::Context, id: &str) -> bool {
        egui::containers::panel::PanelState::load(ctx, egui::Id::new(id)).is_some()
    }

    /// The app starts as a plain explorer: navigation and preview, no AI panel.
    /// An AI task opens the panel; its toggle closes it again.
    #[test]
    fn the_ai_panel_appears_only_when_an_ai_task_opens_it() {
        let (_tmp, mut app) = app_in(DockPosition::Hidden, PaneOrientation::SinglePane, false);
        app.ai_settings.open = false;
        let ctx = egui::Context::default();
        run(&mut app, &ctx, &[]);
        assert!(panel_shown(&ctx, "nav_0"));
        assert!(panel_shown(&ctx, "preview_0"));
        assert!(!panel_shown(&ctx, "ai_panel_0"));
        app.execute_toolbar_action(ToolbarActionKind::AiSidebarToggle, &ctx, 0);
        assert!(app.ai_panel_open);
        let with_ai = egui::Context::default();
        run(&mut app, &with_ai, &[]);
        assert!(panel_shown(&with_ai, "ai_panel_0"));
        // A wide window shows the preview beside the AI panel.
        assert!(panel_shown(&with_ai, "preview_0"));
        app.execute_toolbar_action(ToolbarActionKind::AiSidebarToggle, &ctx, 0);
        assert!(!app.ai_panel_open);
        let fresh = egui::Context::default();
        run(&mut app, &fresh, &[]);
        assert!(!panel_shown(&fresh, "ai_panel_0"));
    }

    /// With the AI agent off, the AI task opens the AI settings instead of an empty
    /// panel.
    #[test]
    fn with_the_ai_agent_off_the_ai_task_opens_the_settings() {
        let (_tmp, mut app) = app_in(DockPosition::Hidden, PaneOrientation::SinglePane, false);
        app.ai_settings.open = false;
        app.config.ai.large_ai_enabled = false;
        let ctx = egui::Context::default();
        app.execute_toolbar_action(ToolbarActionKind::AiSidebarToggle, &ctx, 0);
        assert!(!app.ai_panel_open);
        assert!(app.ai_settings.open);
        app.ai_panel_open = true;
        run(&mut app, &ctx, &[]);
        assert!(!panel_shown(&ctx, "ai_panel_0"));
        // The preview follows the panel actually shown, not the open flag.
        assert!(panel_shown(&ctx, "preview_0"));
        let narrow = egui::Context::default();
        run_at(&mut app, &narrow, &[], 1000.0);
        assert!(panel_shown(&narrow, "preview_0"));
    }

    fn panel_width(ctx: &egui::Context, id: &str) -> Option<f32> {
        egui::containers::panel::PanelState::load(ctx, egui::Id::new(id)).map(|s| s.rect.width())
    }

    /// The preview stays beside the AI panel while the file list keeps its minimum
    /// width; in a narrow window only the AI panel is shown.
    #[test]
    fn the_preview_stays_beside_the_ai_panel_when_there_is_room() {
        use crate::explorer_ui::{LIST_MIN_WIDTH, PREVIEW_MIN_WIDTH};
        for (width, preview) in [
            (1600.0, true),
            (1280.0, true),
            (1100.0, false),
            (900.0, false),
        ] {
            let (_tmp, mut app) = app_in(DockPosition::Hidden, PaneOrientation::SinglePane, true);
            app.ai_settings.open = false;
            let ctx = egui::Context::default();
            run_at(&mut app, &ctx, &[], width);
            run_at(&mut app, &ctx, &[], width);
            assert!(panel_shown(&ctx, "ai_panel_0"), "{width}");
            assert_eq!(panel_shown(&ctx, "preview_0"), preview, "{width}");
            if preview {
                let used = panel_width(&ctx, "nav_0").unwrap()
                    + panel_width(&ctx, "ai_panel_0").unwrap()
                    + panel_width(&ctx, "preview_0").unwrap();
                assert!(used + LIST_MIN_WIDTH <= width + 1.0, "{width}: {used}");
                assert!(panel_width(&ctx, "preview_0").unwrap() >= PREVIEW_MIN_WIDTH - 1.0);
            }
        }
    }

    /// The delete dialog opens on 예, so Enter deletes. Escape still closes it.
    #[test]
    fn enter_confirms_the_delete_dialog_and_escape_closes_it() {
        let (tmp, mut app) = app_in(DockPosition::Hidden, PaneOrientation::SinglePane, false);
        app.ai_settings.open = false;
        let file = tmp.path().join("files").join("a.txt");
        app.window_mgr.windows[0]
            .active_pane_mut()
            .active_tab_mut()
            .marked_paths
            .insert(file.clone());
        let win = &app.window_mgr.windows[0];
        let pane = win.active_pane.min(1);
        let window_id = win.window_id;
        let tab_id = win.panes[pane].active_tab().id;
        let delete = || super::ModalDialog::ConfirmDelete {
            targets: vec![file.clone()],
            source: super::DeleteOrigin::Selection,
            window_id,
            pane,
            tab_id,
        };
        app.modal = delete();
        let ctx = egui::Context::default();
        run(&mut app, &ctx, &[]);
        assert!(matches!(
            app.modal,
            super::ModalDialog::ConfirmDelete { .. }
        ));
        run(&mut app, &ctx, &[egui::Key::Escape]);
        assert!(matches!(app.modal, super::ModalDialog::None));
        assert!(file.exists());
        app.modal = delete();
        run(&mut app, &ctx, &[]);
        run(&mut app, &ctx, &[egui::Key::Enter]);
        run(&mut app, &ctx, &[]);
        assert!(
            !file.exists(),
            "Enter on a new delete dialog did not delete"
        );
    }

    /// 예 is focused when the delete dialog opens. Enter or Space on it deletes.
    #[test]
    fn tab_then_enter_or_space_deletes() {
        use egui::Key::{Enter, Space};
        for press in [Enter, Space] {
            let (tmp, mut app) = app_in(DockPosition::Hidden, PaneOrientation::SinglePane, false);
            app.ai_settings.open = false;
            let file = tmp.path().join("files").join("a.txt");
            app.window_mgr.windows[0]
                .active_pane_mut()
                .active_tab_mut()
                .marked_paths
                .insert(file.clone());
            let dialog = super::selection_delete_dialog(&app, vec![file.clone()]);
            app.modal = dialog;
            let ctx = egui::Context::default();
            run(&mut app, &ctx, &[]);
            run(&mut app, &ctx, &[]);
            let delete = crate::i18n::I18n::new(app.config.language)
                .dlg_delete_button()
                .to_string();
            assert_eq!(focused_label(&ctx), Some(delete), "{press:?}");
            run(&mut app, &ctx, &[press]);
            for _ in 0..200 {
                if !file.exists() {
                    break;
                }
                run(&mut app, &ctx, &[]);
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(!file.exists(), "{press:?}");
            assert!(matches!(app.modal, super::ModalDialog::None));
        }
    }

    /// A pointer click on the red button deletes.
    #[test]
    fn a_pointer_click_on_the_red_button_deletes() {
        let (tmp, mut app) = app_in(DockPosition::Hidden, PaneOrientation::SinglePane, false);
        app.ai_settings.open = false;
        let file = tmp.path().join("files").join("a.txt");
        app.window_mgr.windows[0]
            .active_pane_mut()
            .active_tab_mut()
            .marked_paths
            .insert(file.clone());
        let dialog = super::selection_delete_dialog(&app, vec![file.clone()]);
        app.modal = dialog;
        let ctx = egui::Context::default();
        run(&mut app, &ctx, &[]);
        run(&mut app, &ctx, &[]);
        let id = ctx.memory(|m| m.focused()).unwrap();
        ctx.memory_mut(|m| m.surrender_focus(id));
        run(&mut app, &ctx, &[]);
        let id = ctx.memory(|m| m.focused()).unwrap();
        let at = ctx.read_response(id).unwrap().rect.center();
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        for (i, event) in [egui::Event::PointerMoved(at), button(true), button(false)]
            .into_iter()
            .enumerate()
        {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 1000.0),
                )),
                time: Some(100.0 + 0.05 * i as f64),
                events: vec![event],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| app.frame(ctx));
        }
        for _ in 0..200 {
            if !file.exists() {
                break;
            }
            run(&mut app, &ctx, &[]);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!file.exists());
        assert!(matches!(app.modal, super::ModalDialog::None));
    }

    /// The label of the widget that has the keyboard focus after the last frame.
    fn focused_label(ctx: &egui::Context) -> Option<String> {
        let id = ctx.memory(|m| m.focused())?;
        ctx.viewport(|vp| vp.prev_pass.widgets.info(id).and_then(|i| i.label.clone()))
    }

    /// The delete dialog opens with 예 focused. Tab reaches 아니요 and comes back.
    /// Enter or Space on 예 deletes.
    #[test]
    fn the_delete_dialog_opens_with_yes_focused() {
        use egui::Key::{Enter, Space, Tab};
        for press in [Enter, Space] {
            let (tmp, mut app) = app_in(DockPosition::Hidden, PaneOrientation::SinglePane, false);
            app.ai_settings.open = false;
            let file = tmp.path().join("files").join("a.txt");
            app.window_mgr.windows[0]
                .active_pane_mut()
                .active_tab_mut()
                .marked_paths
                .insert(file.clone());
            let dialog = super::selection_delete_dialog(&app, vec![file.clone()]);
            app.modal = dialog;
            let ctx = egui::Context::default();
            run(&mut app, &ctx, &[]);
            run(&mut app, &ctx, &[]);
            let yes = crate::i18n::I18n::new(app.config.language)
                .dlg_delete_button()
                .to_string();
            assert_eq!(focused_label(&ctx), Some(yes.clone()));
            run(&mut app, &ctx, &[Tab]);
            assert_ne!(focused_label(&ctx), Some(yes.clone()));
            run(&mut app, &ctx, &[Tab]);
            run(&mut app, &ctx, &[]);
            assert_eq!(focused_label(&ctx), Some(yes.clone()));
            let anchor = crate::ui_kit::modal_focus_anchor("file_delete");
            ctx.memory_mut(|m| m.request_focus(anchor));
            run(&mut app, &ctx, &[]);
            assert_eq!(focused_label(&ctx), Some(yes));
            run(&mut app, &ctx, &[press]);
            run(&mut app, &ctx, &[]);
            assert!(matches!(app.modal, super::ModalDialog::None), "{press:?}");
            assert!(!file.exists(), "{press:?} on 예 left the file");
        }
    }

    fn rename_with_enter(app: &mut AiCommanderApp, target: &std::path::Path, name: &str) {
        app.modal = super::ModalDialog::RenameSingle {
            target_path: target.to_path_buf(),
            new_name: name.to_string(),
            problem: None,
        };
        let ctx = egui::Context::default();
        run(app, &ctx, &[]);
        run(app, &ctx, &[egui::Key::Enter]);
    }

    /// A refused name keeps the rename dialog open with the reason, and nothing on
    /// disk changes: no merge into the parent, no overwrite.
    #[test]
    fn a_refused_rename_changes_nothing_and_says_why() {
        use crate::fs_engine::RenameError as E;
        for (name, why) in [
            ("", E::EmptyName),
            ("  ", E::EmptyName),
            ("..", E::DotName),
            ("x/y", E::HasSeparator),
            ("b.txt", E::Exists),
        ] {
            let (tmp, mut app) = app_in(DockPosition::Hidden, PaneOrientation::SinglePane, false);
            app.ai_settings.open = false;
            let files = tmp.path().join("files");
            let sub = files.join("sub");
            std::fs::create_dir(&sub).unwrap();
            std::fs::write(sub.join("a.txt"), "inner").unwrap();
            std::fs::write(files.join("b.txt"), "b").unwrap();
            let target = if why == E::Exists {
                files.join("a.txt")
            } else {
                sub.clone()
            };
            rename_with_enter(&mut app, &target, name);
            assert!(
                matches!(&app.modal, super::ModalDialog::RenameSingle { problem: Some(p), .. } if *p == why),
                "{name:?}: {:?}",
                app.modal
            );
            assert_eq!(std::fs::read_to_string(sub.join("a.txt")).unwrap(), "inner");
            assert_eq!(std::fs::read_to_string(files.join("a.txt")).unwrap(), "x");
            assert_eq!(std::fs::read_to_string(files.join("b.txt")).unwrap(), "b");
        }
    }

    /// A taken or empty name turns Rename off before anything is tried, and a free
    /// name turns it back on.
    #[test]
    fn rename_is_off_while_the_name_is_taken_or_empty() {
        let (tmp, mut app) = app_in(DockPosition::Hidden, PaneOrientation::SinglePane, false);
        app.ai_settings.open = false;
        let files = tmp.path().join("files");
        std::fs::write(files.join("b.txt"), "b").unwrap();
        let rename = crate::i18n::I18n::new(app.config.language)
            .dlg_rename()
            .to_string();
        let ctx = egui::Context::default();
        for (name, enabled) in [
            ("b.txt", false),
            ("", false),
            ("c.txt", true),
            ("a.txt", true),
        ] {
            app.modal = super::ModalDialog::RenameSingle {
                target_path: files.join("a.txt"),
                new_name: name.to_string(),
                problem: None,
            };
            run(&mut app, &ctx, &[]);
            run(&mut app, &ctx, &[]);
            let button: Vec<_> = focusable(&ctx)
                .into_iter()
                .filter(|w| w.label.as_deref() == Some(rename.as_str()))
                .collect();
            assert_eq!(button.len(), 1, "{name:?}: {button:?}");
            assert_eq!(button[0].enabled, enabled, "{name:?}");
        }
        assert_eq!(std::fs::read_to_string(files.join("a.txt")).unwrap(), "x");
        assert_eq!(std::fs::read_to_string(files.join("b.txt")).unwrap(), "b");
    }

    #[test]
    fn a_good_rename_closes_the_dialog() {
        let (tmp, mut app) = app_in(DockPosition::Hidden, PaneOrientation::SinglePane, false);
        app.ai_settings.open = false;
        let files = tmp.path().join("files");
        rename_with_enter(&mut app, &files.join("a.txt"), "c.txt");
        assert!(matches!(app.modal, super::ModalDialog::None));
        assert_eq!(std::fs::read_to_string(files.join("c.txt")).unwrap(), "x");
        assert!(!files.join("a.txt").exists());
    }

    /// The open-source notices window stays until Escape and keeps the screen inert.
    #[test]
    fn escape_closes_the_open_source_notices() {
        let (_tmp, mut app) = app_in(DockPosition::Hidden, PaneOrientation::SinglePane, false);
        app.ai_settings.open = false;
        app.modal = super::ModalDialog::OpenSourceNotices;
        let ctx = egui::Context::default();
        run(&mut app, &ctx, &[]);
        run(&mut app, &ctx, &[]);
        assert!(matches!(app.modal, super::ModalDialog::OpenSourceNotices));
        assert!(app.modal_open());
        run(&mut app, &ctx, &[egui::Key::Escape]);
        assert!(matches!(app.modal, super::ModalDialog::None));
    }

    /// Enter in the new-folder dialog makes the folder and closes the dialog.
    #[test]
    fn enter_creates_the_new_folder() {
        let (tmp, mut app) = app_in(DockPosition::Hidden, PaneOrientation::SinglePane, false);
        app.ai_settings.open = false;
        let parent = tmp.path().join("files");
        app.modal = super::ModalDialog::CreateFolder {
            parent_dir: parent.clone(),
            folder_name: "made".into(),
        };
        let ctx = egui::Context::default();
        run(&mut app, &ctx, &[]);
        assert!(!parent.join("made").exists());
        run(&mut app, &ctx, &[egui::Key::Enter]);
        assert!(parent.join("made").is_dir());
        assert!(matches!(app.modal, super::ModalDialog::None));
    }

    #[test]
    fn commander_has_no_preview_pane() {
        let (_tmp, mut app) = app_in(DockPosition::Hidden, PaneOrientation::HorizontalDual, false);
        let ctx = egui::Context::default();
        run(&mut app, &ctx, &[]);
        assert!(panel_shown(&ctx, "nav_0"));
        assert!(!panel_shown(&ctx, "preview_0"));
    }

    /// Enter on "연결 삭제" does nothing while the consent is open.
    #[test]
    fn enter_cannot_remove_a_connection_under_the_consent() {
        let (_tmp, mut app) = app();
        let ctx = egui::Context::default();
        run(&mut app, &ctx, &[]);
        open_consent(&mut app);
        run(&mut app, &ctx, &[]);
        enter_on_remove(&mut app, &ctx);
        assert_eq!(app.config.ai.connections.len(), 1);
        assert!(matches!(
            app.needle3.runtime.dialog,
            Some(HubDialog::Consent(_))
        ));
    }

    /// The consent takes the focus when it opens.
    #[test]
    fn the_consent_takes_the_focus_when_it_opens() {
        let (_tmp, mut app) = app();
        let ctx = egui::Context::default();
        run(&mut app, &ctx, &[]);
        open_consent(&mut app);
        run(&mut app, &ctx, &[]);
        let anchor = ui_kit::modal_focus_anchor(CONSENT);
        assert_eq!(ctx.memory(|m| m.focused()), Some(anchor));
    }

    /// Pressing Tab again and again keeps the focus in the consent, and it moves
    /// between the consent's own widgets. Enter on the way removes no connection.
    #[test]
    fn repeated_tab_never_leaves_the_consent() {
        let (_tmp, mut app) = app();
        let ctx = egui::Context::default();
        run(&mut app, &ctx, &[]);
        open_consent(&mut app);
        run(&mut app, &ctx, &[]);
        let modal = ui_kit::modal_layer(CONSENT);
        let anchor = ui_kit::modal_focus_anchor(CONSENT);
        let mut seen = Vec::new();
        for i in 0..120 {
            run(&mut app, &ctx, &[egui::Key::Tab]);
            let f = focused(&ctx);
            assert!(f.is_some_and(|(_, l)| l == modal), "Tab {i}: {f:?}");
            let (id, _) = f.unwrap();
            if !seen.contains(&id) {
                seen.push(id);
            }
            // Enter only on the anchor: on the consent's buttons it would install.
            if id == anchor {
                run(&mut app, &ctx, &[egui::Key::Enter]);
            }
        }
        assert!(seen.len() >= 3, "{seen:?}");
        assert_eq!(app.config.ai.connections.len(), 1);
        assert!(matches!(
            app.needle3.runtime.dialog,
            Some(HubDialog::Consent(_))
        ));
    }

    /// One frame of the running app: painted rows, the icon toolbar, window
    /// glyphs and the terminal's size buttons all have names.
    #[test]
    fn one_frame_names_the_explorer_for_a_screen_reader() {
        use egui::accesskit::Role;
        let (_tmp, mut app) = app();
        let ctx = egui::Context::default();
        run_at(&mut app, &ctx, &[], 1280.0);
        run_at(&mut app, &ctx, &[], 1280.0);
        let heard = ui_kit::heard(&ctx, |ctx| app.frame(ctx));
        let has = |role: Role, name: &str| {
            assert!(
                heard.iter().any(|(r, n, _)| *r == role && n == name),
                "{name} ({role:?}) missing: {heard:?}"
            );
        };
        has(Role::Button, "a.txt");
        has(Role::Button, "루트");
        has(Role::Button, "복사");
        has(Role::Button, "밝은/어두운 테마 바꾸기");
        has(Role::Button, "AI 패널 닫기");
        has(Role::Button, "AI 연결 설정");
        has(Role::Button, "닫기");
        has(Role::Button, "최소화");
        has(Role::Button, "최대화 / 원래 크기로");
        has(Role::Button, "터미널 높이 축소");
        has(Role::Button, "터미널 높이 확대");
        assert!(
            heard
                .iter()
                .any(|(r, n, _)| *r == Role::Button && n.starts_with("이름, ")),
            "column header: {heard:?}"
        );
        let unnamed = ui_kit::heard_unnamed(&ctx, |ctx| app.frame(ctx));
        assert!(unnamed.is_empty(), "unnamed: {unnamed:?}");
        for tab in 0..4 {
            app.theme_editor.open = true;
            app.theme_editor.active_tab = tab;
            run_at(&mut app, &ctx, &[], 1280.0);
            let unnamed = ui_kit::heard_unnamed(&ctx, |ctx| app.frame(ctx));
            assert!(unnamed.is_empty(), "theme {tab}: {unnamed:?}");
        }
    }
}

#[cfg(test)]
mod legacy_key_prompt_tests {
    use super::legacy_key_prompt_stays_open;
    use crate::config::AppConfig;
    use crate::secrets::{KeyStoreHandle, MemoryKeyStore};
    use std::sync::Arc;

    #[test]
    fn dialog_closes_once_a_new_key_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        let json = serde_json::json!({ "ai": {
            "large_ai_provider": "OpenAiApi",
            "endpoint_url": "https://api.openai.com/v1",
            "api_key": "sk-legacy-0123456789",
            "model_name": "g"
        }});
        std::fs::write(&path, json.to_string()).unwrap();
        let store = Arc::new(MemoryKeyStore::failing());
        let mut cfg = AppConfig::load_with_key_store(&path, KeyStoreHandle(store.clone()));

        assert!(legacy_key_prompt_stays_open(true, &cfg.ai));
        assert!(!legacy_key_prompt_stays_open(false, &cfg.ai), "reopened");

        store.set_failing(false);
        *cfg.ai.script_key_mut() = "sk-replacement-0123456789".into();
        cfg.save_with_key_store(&path).unwrap();
        assert!(!legacy_key_prompt_stays_open(true, &cfg.ai));
    }
}

#[cfg(test)]
mod dialog_handoff_tests {
    use super::{AiCommanderApp, ModalDialog, HANDOFF_FOCUS_TIMEOUT};
    use crate::config::AppConfig;
    use eframe::egui::{self, ViewportCommand};
    use std::path::PathBuf;

    /// The main window on an empty folder and a second window with `files/b.txt`
    /// selected, so that F8 asks to delete only from the second window.
    fn app_with_a_second_window() -> (tempfile::TempDir, PathBuf, AiCommanderApp) {
        let tmp = tempfile::tempdir().unwrap();
        let files = tmp.path().join("files");
        let empty = tmp.path().join("empty");
        std::fs::create_dir(&files).unwrap();
        std::fs::create_dir(&empty).unwrap();
        for name in ["a.txt", "b.txt"] {
            std::fs::write(files.join(name), "x").unwrap();
        }
        let file = files.join("b.txt");
        let mut app = AiCommanderApp::with_config(empty.clone(), AppConfig::default());
        for pane in &mut app.window_mgr.windows[0].panes {
            pane.active_tab_mut().navigate_to(empty.clone(), false);
        }
        let second = app.open_window(0, Some(files));
        let tab = app.window_mgr.windows[second]
            .active_pane_mut()
            .active_tab_mut();
        let index = tab.entries.iter().position(|e| e.path == file).unwrap();
        tab.selected_idx = index;
        tab.select_only(index);
        app.focus_window = None;
        (tmp, file, app)
    }

    /// One frame with `keys` pressed and the main window's focus as `focused`; the
    /// viewport commands it sent.
    fn frame(
        app: &mut AiCommanderApp,
        ctx: &egui::Context,
        keys: &[egui::Key],
        focused: bool,
    ) -> Vec<ViewportCommand> {
        frame_mods(app, ctx, keys, focused, egui::Modifiers::NONE)
    }

    fn frame_mods(
        app: &mut AiCommanderApp,
        ctx: &egui::Context,
        keys: &[egui::Key],
        focused: bool,
        modifiers: egui::Modifiers,
    ) -> Vec<ViewportCommand> {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 1000.0),
            )),
            modifiers,
            events: keys
                .iter()
                .map(|&key| egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                })
                .collect(),
            ..Default::default()
        };
        input
            .viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .focused = Some(focused);
        let out = ctx.run(input, |ctx| app.frame(ctx));
        out.viewport_output
            .into_values()
            .flat_map(|v| v.commands)
            .collect()
    }

    fn second_id(app: &AiCommanderApp) -> usize {
        app.window_mgr.windows[1].window_id
    }

    /// Shift+F8 in the second window opens the permanent-delete dialog. The main
    /// window, which draws the dialog, is restored and focused on the next frame.
    #[test]
    fn a_dialog_opened_in_a_second_window_brings_the_main_window_forward() {
        let (_tmp, file, mut app) = app_with_a_second_window();
        let ctx = egui::Context::default();
        frame(&mut app, &ctx, &[], false);
        frame_mods(
            &mut app,
            &ctx,
            &[egui::Key::F8],
            false,
            egui::Modifiers::SHIFT,
        );
        assert!(
            matches!(&app.modal, ModalDialog::ConfirmDelete { targets, .. } if *targets == vec![file])
        );
        assert_eq!(
            app.dialog_handoff.as_ref().map(|h| h.opener),
            Some(second_id(&app))
        );
        let cmds = frame(&mut app, &ctx, &[], false);
        let at = |c: &ViewportCommand| cmds.iter().position(|x| x == c);
        assert!(at(&ViewportCommand::Minimized(false)).is_some(), "{cmds:?}");
        assert!(
            at(&ViewportCommand::Minimized(false)) < at(&ViewportCommand::Focus),
            "{cmds:?}"
        );
    }

    /// A dialog opened in the main window is not handed off.
    #[test]
    fn a_dialog_opened_in_the_main_window_is_not_handed_off() {
        let (_tmp, _file, mut app) = app_with_a_second_window();
        let ctx = egui::Context::default();
        frame(&mut app, &ctx, &[], true);
        app.window_mgr.windows[1].open = false;
        frame(&mut app, &ctx, &[], true);
        let win = &mut app.window_mgr.windows[0];
        win.active_pane_mut()
            .active_tab_mut()
            .navigate_to(_tmp.path().join("files"), false);
        {
            let tab = win.active_pane_mut().active_tab_mut();
            tab.selected_idx = 1;
            tab.select_only(1);
        }
        frame_mods(
            &mut app,
            &ctx,
            &[egui::Key::F8],
            true,
            egui::Modifiers::SHIFT,
        );
        assert!(matches!(app.modal, ModalDialog::ConfirmDelete { .. }));
        assert!(app.dialog_handoff.is_none());
    }

    /// The second window shows where to look while the dialog is open.
    #[test]
    fn the_second_window_says_to_confirm_in_the_main_window() {
        let (_tmp, _file, mut app) = app_with_a_second_window();
        let ctx = egui::Context::default();
        let notice = egui::Id::new(("dialog_handoff_notice", second_id(&app)));
        frame(&mut app, &ctx, &[], false);
        assert!(ctx.memory(|m| m.area_rect(notice)).is_none());
        frame_mods(
            &mut app,
            &ctx,
            &[egui::Key::F8],
            false,
            egui::Modifiers::SHIFT,
        );
        frame(&mut app, &ctx, &[], false);
        assert!(ctx.memory(|m| m.area_rect(notice)).is_some());
        assert_eq!(
            super::handoff_notice(true),
            "메인 창에서 확인하세요 (Esc: 취소)"
        );
    }

    /// Once the dialog closes, the second window that opened it gets the focus back.
    #[test]
    fn the_focus_goes_back_to_the_opener_when_the_dialog_closes() {
        let (_tmp, file, mut app) = app_with_a_second_window();
        let ctx = egui::Context::default();
        frame(&mut app, &ctx, &[], false);
        frame_mods(
            &mut app,
            &ctx,
            &[egui::Key::F8],
            false,
            egui::Modifiers::SHIFT,
        );
        frame(&mut app, &ctx, &[], false);
        frame(&mut app, &ctx, &[], true);
        assert!(app.dialog_handoff.as_ref().unwrap().main_focused);
        frame(&mut app, &ctx, &[egui::Key::Escape], true);
        assert!(matches!(app.modal, ModalDialog::None));
        assert!(file.exists());
        // The next frame hands the focus to the opener, which takes it (without a
        // restore) in the same frame.
        let cmds = frame(&mut app, &ctx, &[], true);
        assert!(app.dialog_handoff.is_none());
        assert!(cmds.contains(&ViewportCommand::Focus), "{cmds:?}");
        assert!(
            !cmds.contains(&ViewportCommand::Minimized(false)),
            "{cmds:?}"
        );
        assert_eq!(app.focus_window, None);
        let cmds = frame(&mut app, &ctx, &[], true);
        assert!(!cmds.contains(&ViewportCommand::Focus), "{cmds:?}");
    }

    /// If the main window never gets the focus, the dialog is cancelled after the
    /// timeout: nothing is deleted and no window stays inert.
    #[test]
    fn the_dialog_is_cancelled_when_the_main_window_never_gets_the_focus() {
        let (_tmp, file, mut app) = app_with_a_second_window();
        let ctx = egui::Context::default();
        frame(&mut app, &ctx, &[], false);
        frame_mods(
            &mut app,
            &ctx,
            &[egui::Key::F8],
            false,
            egui::Modifiers::SHIFT,
        );
        frame(&mut app, &ctx, &[], false);
        // Before the timeout the dialog waits.
        frame(&mut app, &ctx, &[], false);
        assert!(matches!(app.modal, ModalDialog::ConfirmDelete { .. }));
        let h = app.dialog_handoff.as_mut().unwrap();
        h.since -= HANDOFF_FOCUS_TIMEOUT;
        let cmds = frame(&mut app, &ctx, &[], false);
        assert!(matches!(app.modal, ModalDialog::None));
        assert!(!app.modal_open());
        assert!(app.dialog_handoff.is_none());
        assert!(file.exists());
        assert!(app.status_text.contains("취소"), "{}", app.status_text);
        // The opener gets the focus back.
        assert!(cmds.contains(&ViewportCommand::Focus), "{cmds:?}");
        // Nothing is deleted on the frames after either.
        frame(&mut app, &ctx, &[egui::Key::Enter], false);
        assert!(file.exists());
    }

    /// The control: with the main window focused the dialog stays open past the
    /// timeout.
    #[test]
    fn the_dialog_stays_open_once_the_main_window_has_the_focus() {
        let (_tmp, _file, mut app) = app_with_a_second_window();
        let ctx = egui::Context::default();
        frame(&mut app, &ctx, &[], false);
        frame_mods(
            &mut app,
            &ctx,
            &[egui::Key::F8],
            false,
            egui::Modifiers::SHIFT,
        );
        frame(&mut app, &ctx, &[], true);
        let h = app.dialog_handoff.as_mut().unwrap();
        h.since -= HANDOFF_FOCUS_TIMEOUT * 2;
        frame(&mut app, &ctx, &[], false);
        assert!(matches!(app.modal, ModalDialog::ConfirmDelete { .. }));
    }

    /// Esc in a second window cancels a dialog that does not close on Esc itself;
    /// the control shows that with the main window alone it stays open.
    #[test]
    fn esc_in_a_second_window_cancels_the_dialog() {
        for second in [false, true] {
            let (_tmp, _file, mut app) = app_with_a_second_window();
            app.window_mgr.windows[1].open = second;
            let ctx = egui::Context::default();
            frame(&mut app, &ctx, &[], false);
            app.modal = ModalDialog::ChecksumsView { items: Vec::new() };
            frame(&mut app, &ctx, &[], false);
            frame(&mut app, &ctx, &[egui::Key::Escape], false);
            assert_eq!(
                matches!(app.modal, ModalDialog::None),
                second,
                "second window open: {second}"
            );
        }
    }

    /// Esc closes the delete confirmation like Cancel; the file stays.
    #[test]
    fn esc_closes_the_delete_confirmation() {
        let (_tmp, file, mut app) = app_with_a_second_window();
        app.window_mgr.windows[1].open = false;
        let ctx = egui::Context::default();
        frame(&mut app, &ctx, &[], true);
        let dialog = super::selection_delete_dialog(&app, vec![file.clone()]);
        app.modal = dialog;
        frame(&mut app, &ctx, &[], true);
        frame(&mut app, &ctx, &[egui::Key::Escape], true);
        assert!(matches!(app.modal, ModalDialog::None));
        assert!(file.exists());
    }
}

#[cfg(test)]
mod system_theme_tests {
    use super::AiCommanderApp;
    use crate::config::{AppConfig, ThemeColors};
    use eframe::egui;

    fn app(follows: bool) -> (tempfile::TempDir, AiCommanderApp) {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = AppConfig {
            theme_follows_system: follows,
            ..AppConfig::default()
        };
        let app = AiCommanderApp::with_config(tmp.path().to_path_buf(), cfg);
        (tmp, app)
    }

    fn frame(app: &mut AiCommanderApp, ctx: &egui::Context, system: Option<egui::Theme>) {
        let input = egui::RawInput {
            system_theme: system,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.frame(ctx));
    }

    /// A new install shows the system's light or dark theme and follows changes.
    #[test]
    fn the_default_theme_follows_the_system() {
        let (_tmp, mut app) = app(AppConfig::default().theme_follows_system);
        let ctx = egui::Context::default();
        frame(&mut app, &ctx, Some(egui::Theme::Dark));
        assert_eq!(app.config.theme.name, ThemeColors::default_dark().name);
        assert!(ctx.style().visuals.dark_mode);
        frame(&mut app, &ctx, Some(egui::Theme::Light));
        assert_eq!(app.config.theme.name, ThemeColors::default_light().name);
        assert!(!ctx.style().visuals.dark_mode);
        // Unknown: the theme stays.
        frame(&mut app, &ctx, None);
        assert!(!app.config.theme.is_dark);
    }

    /// A theme the user chose stays when the system's setting changes, and egui
    /// does not swap in its own style for the other setting.
    #[test]
    fn a_chosen_theme_stays_when_the_system_changes() {
        let (_tmp, mut app) = app(true);
        let ctx = egui::Context::default();
        frame(&mut app, &ctx, Some(egui::Theme::Light));
        app.toggle_theme(&ctx);
        assert!(!app.config.theme_follows_system);
        assert!(app.config.theme.is_dark);
        let panel = ctx.style().visuals.panel_fill;
        frame(&mut app, &ctx, Some(egui::Theme::Light));
        assert!(app.config.theme.is_dark);
        assert!(ctx.style().visuals.dark_mode);
        assert_eq!(ctx.style().visuals.panel_fill, panel);
    }

    /// A preset picked from the menu stays when the system's setting changes.
    #[test]
    fn a_picked_preset_stays_when_the_system_changes() {
        let (_tmp, mut app) = app(true);
        let ctx = egui::Context::default();
        frame(&mut app, &ctx, Some(egui::Theme::Light));
        let preset = ThemeColors::presets()
            .into_iter()
            .find(|p| p.is_dark && p.name != ThemeColors::default_dark().name)
            .expect("a dark preset besides the default");
        let name = preset.name.clone();
        app.choose_theme(&ctx, preset);
        assert!(!app.config.theme_follows_system);
        for system in [egui::Theme::Light, egui::Theme::Dark, egui::Theme::Light] {
            frame(&mut app, &ctx, Some(system));
            assert_eq!(app.config.theme.name, name, "{system:?}");
        }
    }

    /// Choosing "follow the system" again switches back at once.
    #[test]
    fn following_again_switches_at_the_next_frame() {
        let (_tmp, mut app) = app(false);
        let ctx = egui::Context::default();
        frame(&mut app, &ctx, Some(egui::Theme::Dark));
        assert!(!app.config.theme.is_dark);
        app.config.theme_follows_system = true;
        frame(&mut app, &ctx, Some(egui::Theme::Dark));
        assert!(app.config.theme.is_dark);
        assert!(ctx.style().visuals.dark_mode);
    }
}

#[cfg(test)]
mod font_setting_tests {
    use super::AiCommanderApp;
    use crate::config::AppConfig;
    use eframe::egui;

    fn app() -> (tempfile::TempDir, AiCommanderApp) {
        let tmp = tempfile::tempdir().unwrap();
        let app = AiCommanderApp::with_config(tmp.path().to_path_buf(), AppConfig::default());
        (tmp, app)
    }

    #[test]
    fn a_bad_font_file_changes_nothing() {
        let (tmp, mut app) = app();
        let ctx = egui::Context::default();
        let bad = tmp.path().join("bad.ttf");
        std::fs::write(&bad, b"not a font").unwrap();
        assert!(!app.switch_font(&ctx, Some(bad)));
        assert_eq!(app.config.ui_font, None);
        assert!(app.theme_editor.status_message.starts_with("⚠"));
    }

    #[test]
    fn a_good_font_file_is_kept_and_reset_goes_back() {
        let (tmp, mut app) = app();
        let ctx = egui::Context::default();
        let good = tmp.path().join("mine.otf");
        std::fs::write(&good, crate::fonts::PRETENDARD_SEMIBOLD).unwrap();
        assert!(app.switch_font(&ctx, Some(good.clone())));
        assert_eq!(app.config.ui_font, Some(good));
        assert_eq!(app.font_error, None);
        assert!(!app.theme_editor.status_message.starts_with("⚠"));
        assert!(app.switch_font(&ctx, None));
        assert_eq!(app.config.ui_font, None);
    }

    /// A relative font path is saved as an absolute one.
    #[test]
    fn a_relative_font_path_is_saved_absolute() {
        let (_tmp, mut app) = app();
        let ctx = egui::Context::default();
        let relative = std::path::Path::new("assets/fonts/Pretendard-Regular.otf");
        assert!(relative.is_file(), "tests run in the crate folder");
        assert!(app.switch_font(&ctx, Some(relative.to_path_buf())));
        let saved = app.config.ui_font.clone().unwrap();
        assert!(saved.is_absolute(), "{}", saved.display());
        assert_eq!(saved, std::env::current_dir().unwrap().join(relative));
    }

    #[test]
    fn font_files_are_known_by_their_extension() {
        use crate::theme::is_font_file_name as f;
        assert!(f("a.ttf".as_ref()) && f("B.OTF".as_ref()) && f("c.TtC".as_ref()));
        assert!(!f("a.woff2".as_ref()) && !f("ttf".as_ref()) && !f("a.ttf.zip".as_ref()));
    }

    /// A font file that went bad since it was saved is reported at start, and the
    /// app draws with Pretendard.
    #[test]
    fn a_saved_font_that_went_bad_is_reported_at_start() {
        let (tmp, mut app) = app();
        let gone = tmp.path().join("gone.ttf");
        app.config.ui_font = Some(gone);
        let ctx = egui::Context::default();
        app.apply_fonts(&ctx);
        assert!(matches!(
            app.font_error,
            Some(crate::fonts::FontError::Read(_))
        ));
        assert!(app.status_text.starts_with("⚠"), "{}", app.status_text);
    }
}

#[cfg(test)]
mod search_end_tests {
    use super::AiCommanderApp;
    use crate::config::AppConfig;
    use eframe::egui;

    /// Two windows on one folder, each with a search the engine holds.
    fn two_windows() -> (tempfile::TempDir, AiCommanderApp, u64, u64) {
        let tmp = tempfile::tempdir().unwrap();
        let docs = tmp.path().join("docs");
        let index = tmp.path().join("index");
        std::fs::create_dir(&docs).unwrap();
        std::fs::create_dir(&index).unwrap();
        let mut app = AiCommanderApp::with_config(docs, AppConfig::default());
        let root = app.window_mgr.windows[0].panes[0].tabs[0]
            .current_dir
            .clone();
        let first = app.window_mgr.windows[0].panes[0].tabs[0].id;
        let idx = app.open_window(0, Some(root.clone()));
        let second = app.window_mgr.windows[idx].panes[0].tabs[0].id;
        app.content_search
            .start_search_for_test(first, &root, &index);
        app.content_search
            .start_search_for_test(second, &root, &index);
        assert!(app.content_search.engine_holds(first));
        assert!(app.content_search.engine_holds(second));
        (tmp, app, first, second)
    }

    /// One frame of the file pane. This is the path that closes a tab.
    fn pane_frame(
        app: &mut AiCommanderApp,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        time: f64,
    ) {
        // Keeps widget labels, so the tab can be found after the frame.
        ctx.style_mut(|s| s.debug.show_interactive_widgets = true);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            time: Some(time),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                app.render_single_pane(ui, ctx, 0, 0);
            });
        });
    }

    /// Where a widget with this label was drawn in the last frame.
    fn labeled_rect(ctx: &egui::Context, title: &str) -> egui::Rect {
        let found: Vec<(String, egui::Rect)> = ctx.viewport(|vp| {
            let w = &vp.prev_pass.widgets;
            w.layers()
                .flat_map(|(_, rects)| rects.iter())
                .filter_map(|r| {
                    let label = w.info(r.id).and_then(|i| i.label.clone())?;
                    Some((label, r.rect))
                })
                .collect()
        });
        let hits: Vec<_> = found.iter().filter(|(label, _)| label == title).collect();
        assert_eq!(hits.len(), 1, "{title} among {found:?}");
        hits[0].1
    }

    /// Closing a file tab from the tab bar forgets that tab on the engine.
    /// The other tab's search stays.
    #[test]
    fn closing_a_file_tab_releases_its_search() {
        let tmp = tempfile::tempdir().unwrap();
        let keep = tmp.path().join("keep-open");
        let drop_dir = tmp.path().join("drop-tab");
        let index = tmp.path().join("index");
        std::fs::create_dir(&keep).unwrap();
        std::fs::create_dir(&drop_dir).unwrap();
        std::fs::create_dir(&index).unwrap();
        let mut cfg = AppConfig::default();
        cfg.layout.show_breadcrumbs = false;
        let mut app = AiCommanderApp::with_config(keep, cfg);
        app.window_mgr.create_tab_in_window(0, 0, &drop_dir, false);
        let (keep_id, drop_id, keep_root, drop_root) = {
            let pane = &app.window_mgr.windows[0].panes[0];
            let id_of = |title: &str| pane.tabs.iter().find(|t| t.title() == title).unwrap().id;
            let root_of = |id: u64| {
                pane.tabs
                    .iter()
                    .find(|t| t.id == id)
                    .unwrap()
                    .current_dir
                    .clone()
            };
            let keep_id = id_of("keep-open");
            let drop_id = id_of("drop-tab");
            (keep_id, drop_id, root_of(keep_id), root_of(drop_id))
        };
        app.content_search
            .start_search_for_test(keep_id, &keep_root, &index);
        app.content_search
            .start_search_for_test(drop_id, &drop_root, &index);
        assert!(app.content_search.engine_holds(drop_id));

        let ctx = egui::Context::default();
        pane_frame(&mut app, &ctx, vec![], 0.0);
        let at = labeled_rect(&ctx, "drop-tab").center();
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Middle,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        pane_frame(&mut app, &ctx, vec![egui::Event::PointerMoved(at)], 1.0);
        pane_frame(&mut app, &ctx, vec![button(true)], 1.1);
        pane_frame(&mut app, &ctx, vec![button(false)], 1.2);

        let still = app.window_mgr.windows[0].panes[0]
            .tabs
            .iter()
            .any(|t| t.id == drop_id);
        assert!(!still, "the file tab is still open");
        assert!(
            !app.content_search.engine_holds(drop_id),
            "the engine still holds the closed tab"
        );
        assert!(
            !app.content_search.keeps_tab(drop_id),
            "the closed tab stays in the map"
        );
        assert!(
            app.content_search.engine_holds(keep_id),
            "the other tab was forgotten"
        );
        assert!(app.content_search.keeps_tab(keep_id));
    }

    /// Ending searches in one window forgets that window's tab only.
    #[test]
    fn ending_searches_in_a_window_releases_that_windows_tabs() {
        let (_tmp, mut app, first, second) = two_windows();
        app.end_searches_in_window(1);
        assert!(
            !app.content_search.engine_holds(second),
            "the window's tab is still held"
        );
        assert!(
            !app.content_search.keeps_tab(second),
            "the window's tab stays in the map"
        );
        assert!(
            app.content_search.engine_holds(first),
            "the other window was forgotten"
        );
        assert!(app.content_search.keeps_tab(first));
    }

    /// Closing the main window forgets the search on the window that closed.
    /// The window that takes its place keeps its search.
    #[test]
    fn closing_the_root_window_releases_its_search() {
        let (_tmp, mut app, first, second) = two_windows();
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 600.0),
            )),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.close_root(ctx));
        assert!(
            !app.content_search.engine_holds(first),
            "the closed window's tab is still held"
        );
        assert!(!app.content_search.keeps_tab(first));
        assert!(
            app.content_search.engine_holds(second),
            "the window that stays was forgotten"
        );
        assert_eq!(
            app.window_mgr.windows[0].panes[0].tabs[0].id, second,
            "the next window did not become the main one"
        );
    }

    /// The app ending forgets the search in every window.
    #[test]
    fn finishing_the_app_releases_every_windows_search() {
        let (_tmp, mut app, first, second) = two_windows();
        app.finish_exit(|| {}, |_| {});
        assert!(
            !app.content_search.engine_holds(first),
            "the first window's tab is still held"
        );
        assert!(
            !app.content_search.engine_holds(second),
            "the second window's tab is still held"
        );
        assert!(!app.content_search.keeps_tab(first));
        assert!(!app.content_search.keeps_tab(second));
    }
}

#[cfg(test)]
mod notice_store_tests {
    use super::AiCommanderApp;
    use crate::config::AppConfig;

    /// A damaged notice file is set aside and named at startup. The folder's
    /// files stay where they are, and nothing is treated as already finished.
    #[test]
    fn a_damaged_notice_file_is_named_at_startup_and_files_stay() {
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("notes.txt");
        std::fs::write(&notes, b"KEEP").unwrap();
        let config = AppConfig {
            data_dir: Some(dir.path().to_path_buf()),
            ..Default::default()
        };
        let store = config.notice_queue_path().unwrap();
        std::fs::write(&store, b"{not json").unwrap();
        let mut app = AiCommanderApp::with_config(dir.path().to_path_buf(), config);
        assert!(app.status_text.contains("손상"), "{}", app.status_text);
        assert!(
            app.needle3
                .queued_notice_texts()
                .iter()
                .any(|text| text.contains("손상")),
            "the one-shot damage result stays in the queue before the window opens"
        );
        assert!(!app.needle3.front_notice_rendered());
        app.status_text = "Packed 1 files -> archive.zip".into();
        assert!(
            app.needle3
                .queued_notice_texts()
                .iter()
                .any(|text| text.contains("손상")),
            "replacing the bottom line does not drop the queued result"
        );
        assert_eq!(std::fs::read(&notes).unwrap(), b"KEEP");
        let aside = app.config.notices_corrupt.clone().unwrap();
        assert_eq!(std::fs::read(&aside).unwrap(), b"{not json");
        if store.exists() {
            let fresh = std::fs::read_to_string(&store).unwrap();
            assert!(fresh.contains("손상"), "{fresh}");
            assert!(!fresh.contains("{not json"));
        }
    }

    /// A notice file that cannot be read stays in place. Notices kept beside
    /// it are what startup says it loaded.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_notice_file_is_left_in_place_and_named_at_startup() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("notes.txt");
        std::fs::write(&notes, b"KEEP").unwrap();
        let config = AppConfig {
            data_dir: Some(dir.path().to_path_buf()),
            ..Default::default()
        };
        let store = config.notice_queue_path().unwrap();
        std::fs::write(&store, b"ORIGINAL").unwrap();
        let held = store.with_file_name("pending-notices.json.held");
        std::fs::write(
            &held,
            r#"{"version":1,"pending":[{"kind":"rename_apply","class":"attention","text":"could not move report.txt","dedup":["fail:report"]}]}"#,
        )
        .unwrap();
        let mut perms = std::fs::metadata(&store).unwrap().permissions();
        perms.set_mode(0o000);
        std::fs::set_permissions(&store, perms.clone()).unwrap();
        if !crate::test_perm::skip_unless_unreadable(
            &store,
            "an_unreadable_notice_file_is_left_in_place_and_named_at_startup",
        ) {
            perms.set_mode(0o600);
            std::fs::set_permissions(&store, perms).unwrap();
            return;
        }

        let app = AiCommanderApp::with_config(dir.path().to_path_buf(), config);
        assert!(
            app.status_text.contains("그대로 두었습니다"),
            "{}",
            app.status_text
        );
        assert!(
            app.status_text.contains("다시 불러왔습니다"),
            "{}",
            app.status_text
        );
        let queued = app.needle3.queued_notice_texts();
        assert!(
            app.needle3.status_line().unwrap().contains("읽지 못해"),
            "the read failure is in front, not behind the saved warning: {queued:?}"
        );
        assert!(
            queued
                .iter()
                .any(|text| text.contains("could not move report.txt")),
            "the warning kept only in the side file is still in the queue: {queued:?}"
        );
        assert!(!app.needle3.front_notice_rendered());
        perms.set_mode(0o600);
        std::fs::set_permissions(&store, perms).unwrap();
        assert_eq!(std::fs::read(&store).unwrap(), b"ORIGINAL");
        assert_eq!(std::fs::read(&notes).unwrap(), b"KEEP");
    }

    /// Startup queues the backup failure and saves what it can. The damaged
    /// original is not replaced by that sentence, and a later start still
    /// sees the same bytes.
    #[cfg(unix)]
    #[test]
    fn a_backup_failure_at_startup_does_not_rewrite_the_original() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let notes = dir.path().join("notes.txt");
        std::fs::write(&notes, b"KEEP").unwrap();
        let config = AppConfig {
            data_dir: Some(dir.path().to_path_buf()),
            ..Default::default()
        };
        let store = config.notice_queue_path().unwrap();
        let backup = dir.path().join("pending-notices.json.corrupt");
        std::fs::write(&store, b"ORIGINAL").unwrap();
        std::fs::write(&backup, b"KEEP-BACKUP").unwrap();
        let Some(_readonly) = crate::test_perm::readonly_dir_or_skip(
            dir.path(),
            "a_backup_failure_at_startup_does_not_rewrite_the_original",
        ) else {
            return;
        };
        let mut app = AiCommanderApp::with_config(dir.path().to_path_buf(), config);
        let queued = app.needle3.queued_notice_texts();
        assert!(
            queued.iter().any(|text| text.contains("덮지 않았습니다")),
            "{queued:?}"
        );
        assert!(!app.needle3.front_notice_rendered());
        assert!(app.needle3.write_notice_file().is_err());
        let mut frozen = std::fs::metadata(dir.path()).unwrap().permissions();
        frozen.set_mode(0o755);
        std::fs::set_permissions(dir.path(), frozen).unwrap();
        assert_eq!(std::fs::read(&store).unwrap(), b"ORIGINAL");
        assert_eq!(std::fs::read(&backup).unwrap(), b"KEEP-BACKUP");
        assert_eq!(std::fs::read(&notes).unwrap(), b"KEEP");
        assert!(!std::fs::read_to_string(&store).unwrap().contains("덮지"));

        let mut frozen = std::fs::metadata(dir.path()).unwrap().permissions();
        frozen.set_mode(0o555);
        std::fs::set_permissions(dir.path(), frozen.clone()).unwrap();
        let config = AppConfig {
            data_dir: Some(dir.path().to_path_buf()),
            ..Default::default()
        };
        let again = AiCommanderApp::with_config(dir.path().to_path_buf(), config);
        assert!(again
            .needle3
            .queued_notice_texts()
            .iter()
            .any(|text| text.contains("덮지 않았습니다")));
        frozen.set_mode(0o755);
        std::fs::set_permissions(dir.path(), frozen).unwrap();
        assert_eq!(std::fs::read(&store).unwrap(), b"ORIGINAL");
        assert_eq!(std::fs::read(&backup).unwrap(), b"KEEP-BACKUP");
    }
}

#[cfg(test)]
mod window_chrome_tests {
    use super::{chrome_id, pane_scroll_salt, AiCommanderApp};
    use crate::config::AppConfig;
    use eframe::egui::{self, ViewportCommand};

    fn app_with_windows(n: usize) -> (tempfile::TempDir, AiCommanderApp) {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = AiCommanderApp::with_config(tmp.path().to_path_buf(), AppConfig::default());
        for _ in 1..n {
            app.open_window(0, None);
        }
        (tmp, app)
    }

    fn window_ids(app: &AiCommanderApp) -> Vec<usize> {
        app.window_mgr.windows.iter().map(|w| w.window_id).collect()
    }

    /// One frame. `close` are viewports whose `RawInput.viewports` entry has
    /// `close_requested` for this pass. Viewports stay embedded (the default),
    /// so this does not open an OS window.
    fn run(
        app: &mut AiCommanderApp,
        ctx: &egui::Context,
        close: &[egui::ViewportId],
    ) -> Vec<ViewportCommand> {
        assert!(ctx.embed_viewports());
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 1000.0),
            )),
            ..Default::default()
        };
        for id in close {
            input
                .viewports
                .entry(*id)
                .or_default()
                .events
                .push(egui::ViewportEvent::Close);
        }
        let out = ctx.run(input, |ctx| app.frame(ctx));
        out.viewport_output
            .into_values()
            .flat_map(|viewport| viewport.commands)
            .collect()
    }

    /// The file-list scroll id, matching the central panel and the frames around the pane.
    fn pane_scroll_id(window_id: usize, pane_idx: usize) -> egui::Id {
        let mut id = egui::Id::new((egui::ViewportId::ROOT, "central_panel"));
        for _ in 0..3 {
            id = id.with(egui::Id::new("child"));
        }
        id.with(egui::Id::new(pane_scroll_salt(window_id, pane_idx)))
    }

    fn scroll_stored(ctx: &egui::Context, id: egui::Id) -> bool {
        egui::scroll_area::State::load(ctx, id).is_some()
    }

    fn forget_scroll(ctx: &egui::Context, id: egui::Id) {
        ctx.data_mut(|data| data.remove::<egui::scroll_area::State>(id));
    }

    /// Three windows, then the root closes. Each surviving pane scroll id carries
    /// that window's id. The old root index is not used.
    #[test]
    fn after_the_root_closes_pane_scroll_ids_follow_window_id() {
        let (_tmp, mut app) = app_with_windows(3);
        let ctx = egui::Context::default();
        let _ = run(&mut app, &ctx, &[]);
        let cmds = run(&mut app, &ctx, &[egui::ViewportId::ROOT]);
        assert!(
            cmds.contains(&ViewportCommand::CancelClose),
            "another window is open: {cmds:?}"
        );
        assert_eq!(window_ids(&app), vec![1, 2]);
        for window_id in 0..3 {
            forget_scroll(&ctx, pane_scroll_id(window_id, 0));
        }
        let _ = run(&mut app, &ctx, &[]);
        assert!(
            scroll_stored(&ctx, pane_scroll_id(1, 0)),
            "the new root's pane scroll id has its window id"
        );
        assert!(
            scroll_stored(&ctx, pane_scroll_id(2, 0)),
            "the other window's pane scroll id has its window id, not index 1"
        );
        assert!(
            !scroll_stored(&ctx, pane_scroll_id(0, 0)),
            "the old root index is not a pane scroll id"
        );
        assert!(
            egui::containers::panel::PanelState::load(
                &ctx,
                egui::Id::new(chrome_id("main_top_panel", 1))
            )
            .is_some(),
            "root chrome follows the window now at index 0"
        );
        assert!(
            egui::containers::panel::PanelState::load(&ctx, egui::Id::new("main_top_panel"))
                .is_none()
        );
    }

    fn panel_stored(ctx: &egui::Context, id: &str) -> bool {
        egui::containers::panel::PanelState::load(ctx, egui::Id::new(id)).is_some()
    }

    fn forget_panel(ctx: &egui::Context, id: &str) {
        ctx.data_mut(|data| data.remove::<egui::containers::panel::PanelState>(egui::Id::new(id)));
    }

    fn widget_drawn(ctx: &egui::Context, id: egui::Id) -> bool {
        ctx.viewport(|viewport| viewport.prev_pass.widgets.get(id).is_some())
    }

    fn path_id(window_id: usize, pane_idx: usize) -> egui::Id {
        egui::Id::new(("aifm-crumbs", (window_id, pane_idx)))
    }

    fn header_id(window_id: usize, pane_idx: usize) -> egui::Id {
        egui::Id::new(("aifm-col", (window_id, pane_idx)))
            .with(crate::fs_engine::SortColumn::Name as u8)
    }

    /// Shown on the last frame. A stored rect from an older root id does not count.
    fn area_shown(ctx: &egui::Context, id: egui::Id) -> bool {
        let layer = egui::LayerId::new(egui::Order::Middle, id);
        ctx.memory(|memory| memory.areas().visible_last_frame(&layer))
    }

    /// Three windows, then the root closes. Nav, preview, path, column header, and the
    /// secondary bars follow each surviving window. The new root's AI panel, emergency
    /// banner, dock, and floating terminal use its `window_id`, not the old root's.
    #[test]
    fn after_the_root_closes_the_other_chrome_follows_window_id() {
        use crate::config::DockPosition;
        let (_tmp, mut app) = app_with_windows(3);
        app.ai_panel_open = true;
        app.emergency = Some("banner".to_string());
        app.config.layout.tty_position = DockPosition::Bottom;
        let ctx = egui::Context::default();
        let _ = run(&mut app, &ctx, &[]);
        let _ = run(&mut app, &ctx, &[egui::ViewportId::ROOT]);
        assert_eq!(window_ids(&app), vec![1, 2]);
        let panels = [
            "nav",
            "preview",
            "top_bar_win",
            "bot_bar_win",
            "ai_panel",
            "emergency_banner",
            "tty_bottom_dock",
            "tty_top_dock",
            "main_top_panel",
            "main_bottom_status_bar",
        ];
        for name in panels {
            for window_id in 0..3 {
                forget_panel(&ctx, &chrome_id(name, window_id));
            }
            forget_panel(&ctx, name);
        }
        for window_id in 0..3 {
            forget_scroll(&ctx, pane_scroll_id(window_id, 0));
        }
        let _ = run(&mut app, &ctx, &[]);

        for (name, window_id) in [("nav", 1), ("nav", 2), ("preview", 1), ("preview", 2)] {
            assert!(
                panel_stored(&ctx, &chrome_id(name, window_id)),
                "{name} {window_id}"
            );
        }
        assert!(!panel_stored(&ctx, &chrome_id("nav", 0)));
        assert!(!panel_stored(&ctx, &chrome_id("preview", 0)));
        assert!(panel_stored(&ctx, &chrome_id("top_bar_win", 2)));
        assert!(panel_stored(&ctx, &chrome_id("bot_bar_win", 2)));
        for name in ["top_bar_win", "bot_bar_win"] {
            assert!(!panel_stored(&ctx, &chrome_id(name, 0)), "{name}");
            assert!(!panel_stored(&ctx, &chrome_id(name, 1)), "{name}");
        }
        assert!(widget_drawn(&ctx, path_id(1, 0)));
        assert!(widget_drawn(&ctx, path_id(2, 0)));
        assert!(!widget_drawn(&ctx, path_id(0, 0)));
        assert!(widget_drawn(&ctx, header_id(1, 0)));
        assert!(widget_drawn(&ctx, header_id(2, 0)));
        assert!(!widget_drawn(&ctx, header_id(0, 0)));
        assert!(scroll_stored(&ctx, pane_scroll_id(1, 0)));
        assert!(scroll_stored(&ctx, pane_scroll_id(2, 0)));
        assert!(!scroll_stored(&ctx, pane_scroll_id(0, 0)));
        for name in [
            "ai_panel",
            "emergency_banner",
            "tty_bottom_dock",
            "main_top_panel",
            "main_bottom_status_bar",
        ] {
            assert!(panel_stored(&ctx, &chrome_id(name, 1)), "{name}");
            assert!(!panel_stored(&ctx, &chrome_id(name, 0)), "{name}");
            assert!(!panel_stored(&ctx, name), "{name}");
        }
        assert!(!panel_stored(&ctx, &chrome_id("tty_top_dock", 0)));
        assert!(!panel_stored(&ctx, &chrome_id("tty_top_dock", 1)));

        app.config.layout.tty_position = DockPosition::Floating;
        let _ = run(&mut app, &ctx, &[]);
        let title = crate::i18n::I18n::new(app.config.language).menu_terminal();
        assert!(area_shown(
            &ctx,
            egui::Id::new(chrome_id("tty_floating", 1))
        ));
        assert!(!area_shown(
            &ctx,
            egui::Id::new(chrome_id("tty_floating", 0))
        ));
        assert!(!area_shown(&ctx, egui::Id::new(title)));
    }

    /// The root and the first child close in one pass. That child does not become
    /// the root; the later window does, and the close is cancelled.
    #[test]
    fn closing_the_root_and_the_first_child_together_skips_that_child() {
        let (_tmp, mut app) = app_with_windows(3);
        let first_child = app.window_mgr.windows[1].window_id;
        let ctx = egui::Context::default();
        let cmds = run(
            &mut app,
            &ctx,
            &[
                egui::ViewportId::ROOT,
                AiCommanderApp::secondary_viewport(first_child),
            ],
        );
        assert_ne!(app.window_mgr.windows[0].window_id, first_child);
        assert_eq!(window_ids(&app), vec![2]);
        assert!(cmds.contains(&ViewportCommand::CancelClose), "{cmds:?}");
    }

    /// The root and the only other window close together. That window is not kept
    /// as the root, and nothing cancels the close, so the app ends.
    #[test]
    fn closing_the_root_and_its_only_other_window_does_not_cancel_the_close() {
        let (_tmp, mut app) = app_with_windows(2);
        let child = app.window_mgr.windows[1].window_id;
        let ctx = egui::Context::default();
        let cmds = run(
            &mut app,
            &ctx,
            &[
                egui::ViewportId::ROOT,
                AiCommanderApp::secondary_viewport(child),
            ],
        );
        assert_eq!(app.window_mgr.windows[0].window_id, 0);
        assert_ne!(app.window_mgr.windows[0].window_id, child);
        assert!(!cmds.contains(&ViewportCommand::CancelClose), "{cmds:?}");
        assert!(!window_ids(&app).contains(&child));
    }
}

#[cfg(test)]
mod quick_look_cursor_tests {
    use super::AiCommanderApp;
    use crate::config::AppConfig;
    use eframe::egui;

    fn files_app(n: usize) -> (tempfile::TempDir, AiCommanderApp) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("files");
        std::fs::create_dir(&dir).unwrap();
        for name in ["a.txt", "b.txt", "c.txt"] {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let mut app = AiCommanderApp::with_config(dir, AppConfig::default());
        for _ in 1..n {
            app.open_window(0, None);
        }
        (tmp, app)
    }

    /// One embedded frame. `close` are viewports whose `RawInput` has `close_requested`.
    /// `embed_viewports` stays at the default, so this does not open an OS window.
    fn run(app: &mut AiCommanderApp, ctx: &egui::Context, close: &[egui::ViewportId]) {
        assert!(ctx.embed_viewports());
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 1000.0),
            )),
            ..Default::default()
        };
        for id in close {
            input
                .viewports
                .entry(*id)
                .or_default()
                .events
                .push(egui::ViewportEvent::Close);
        }
        let _ = ctx.run(input, |ctx| app.frame(ctx));
    }

    fn cursor(app: &AiCommanderApp, idx: usize) -> usize {
        app.window_mgr.windows[idx]
            .active_pane()
            .active_tab()
            .selected_idx
    }

    fn set_cursor(app: &mut AiCommanderApp, idx: usize, selected: usize) {
        let tab = app.window_mgr.windows[idx]
            .active_pane_mut()
            .active_tab_mut();
        assert!(
            selected + 1 < tab.entries.len(),
            "need room to move from {selected}, len {}",
            tab.entries.len()
        );
        tab.selected_idx = selected;
        tab.select_only(selected);
    }

    /// The original root has closed, so index 0 is `window_id` 1 and the other
    /// window is `window_id` 2. The id and the `Vec` index are not the same number.
    fn after_the_root_is_handed_over() -> (tempfile::TempDir, AiCommanderApp, egui::Context) {
        let (tmp, mut app) = files_app(3);
        let ctx = egui::Context::default();
        run(&mut app, &ctx, &[]);
        run(&mut app, &ctx, &[egui::ViewportId::ROOT]);
        assert_eq!(
            app.window_mgr
                .windows
                .iter()
                .map(|w| w.window_id)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
        (tmp, app, ctx)
    }

    /// Quick Look from a window that is not at index 0. The arrow key moves that
    /// window only.
    #[test]
    fn quick_look_from_another_window_moves_only_that_cursor() {
        let (_tmp, mut app, ctx) = after_the_root_is_handed_over();
        set_cursor(&mut app, 0, 1);
        set_cursor(&mut app, 1, 1);
        let opener = app.window_mgr.windows[1].window_id;
        assert_ne!(opener, app.window_mgr.windows[0].window_id);
        let entry = app.selected_entry(1).expect("a selected file");
        app.open_quick_look(&ctx, 1, &entry, false);
        assert_eq!(app.preview.opener, Some(opener));
        assert!(app.preview.open);
        app.preview.pending_cursor_delta = 1;

        run(&mut app, &ctx, &[]);

        assert_eq!(cursor(&app, 1), 2, "the opener's cursor moved");
        assert_eq!(cursor(&app, 0), 1, "window 0 stayed");
        assert_eq!(app.window_mgr.windows[1].window_id, opener);
        assert!(app.preview.open);
    }

    /// Closing the window that opened Quick Look closes the preview.
    /// The root cursor is left where it was.
    #[test]
    fn closing_the_window_that_opened_quick_look_closes_it() {
        let (_tmp, mut app, ctx) = after_the_root_is_handed_over();
        set_cursor(&mut app, 0, 1);
        set_cursor(&mut app, 1, 1);
        let opener = app.window_mgr.windows[1].window_id;
        let entry = app.selected_entry(1).expect("a selected file");
        app.open_quick_look(&ctx, 1, &entry, false);
        assert!(app.preview.open);

        run(
            &mut app,
            &ctx,
            &[AiCommanderApp::secondary_viewport(opener)],
        );

        assert!(!app.preview.open, "the preview closed with its window");
        assert!(app.preview.opener.is_none());
        assert_eq!(cursor(&app, 0), 1, "window 0 stayed");
        assert!(app.window_mgr.windows.iter().all(|w| w.window_id != opener));
    }

    /// Quick Look from the root still moves the root cursor, and not the other window.
    #[test]
    fn quick_look_from_the_root_moves_the_root_cursor() {
        let (_tmp, mut app, ctx) = after_the_root_is_handed_over();
        set_cursor(&mut app, 0, 1);
        set_cursor(&mut app, 1, 1);
        let root_id = app.window_mgr.windows[0].window_id;
        let entry = app.selected_entry(0).expect("a selected file");
        app.open_quick_look(&ctx, 0, &entry, false);
        assert_eq!(app.preview.opener, Some(root_id));
        app.preview.pending_cursor_delta = 1;

        run(&mut app, &ctx, &[]);

        assert_eq!(cursor(&app, 0), 2, "the root cursor moved");
        assert_eq!(cursor(&app, 1), 1, "the other window stayed");
        assert!(app.preview.open);
    }

    fn selected_path(app: &AiCommanderApp, idx: usize) -> std::path::PathBuf {
        app.selected_entry(idx).expect("a selected file").path
    }

    fn key(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// One embedded frame that also carries `events`.
    fn run_events(app: &mut AiCommanderApp, ctx: &egui::Context, events: Vec<egui::Event>) {
        assert!(ctx.embed_viewports());
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 1000.0),
            )),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.frame(ctx));
    }

    /// Space in one shared frame closes Quick Look and is not used again by a
    /// later window to open it. A delta left afterwards does not move a cursor.
    /// Three windows can finish closed without the key being consumed; the lock is
    /// `two_windows_do_not_reopen_quick_look_with_the_same_space`.
    #[test]
    fn space_closes_quick_look_and_drops_a_waiting_cursor_move() {
        let (_tmp, mut app) = files_app(3);
        let ctx = egui::Context::default();
        set_cursor(&mut app, 0, 1);
        set_cursor(&mut app, 1, 1);
        set_cursor(&mut app, 2, 1);
        let child = app.window_mgr.windows[1].window_id;
        let entry = app.selected_entry(1).expect("a selected file");
        app.open_quick_look(&ctx, 1, &entry, false);
        assert_eq!(app.preview.opener, Some(child));
        app.preview.pending_cursor_delta = 1;

        run_events(&mut app, &ctx, vec![key(egui::Key::Space)]);

        assert!(
            !app.preview.open,
            "Space closed Quick Look and another window did not open it again"
        );
        assert!(app.preview.opener.is_none());
        assert_eq!(app.preview.pending_cursor_delta, 0);
        assert_eq!(cursor(&app, 0), 1);
        assert_eq!(cursor(&app, 1), 1);
        assert_eq!(cursor(&app, 2), 1);

        app.preview.pending_cursor_delta = 1;
        run(&mut app, &ctx, &[]);
        assert_eq!(
            cursor(&app, 0),
            1,
            "a closed preview does not move window 0"
        );
        assert_eq!(
            cursor(&app, 1),
            1,
            "a closed preview does not move the window that had opened it"
        );
        assert_eq!(app.preview.pending_cursor_delta, 0);
        assert!(!app.preview.open);
    }

    /// The root is handed on while Quick Look is open. The preview stays only
    /// when the window that opened it is still there.
    #[test]
    fn handing_the_root_over_keeps_quick_look_only_while_its_window_remains() {
        let (_tmp, mut app) = files_app(3);
        let ctx = egui::Context::default();
        let child = app.window_mgr.windows[2].window_id;
        set_cursor(&mut app, 2, 1);
        let entry = app.selected_entry(2).expect("a selected file");
        app.open_quick_look(&ctx, 2, &entry, false);
        run(&mut app, &ctx, &[egui::ViewportId::ROOT]);
        assert!(
            app.preview.open,
            "Quick Look stays open: the child that opened it is still here"
        );
        assert_eq!(app.preview.opener, Some(child));
        assert!(app
            .window_mgr
            .windows
            .iter()
            .any(|w| w.open && w.window_id == child));

        let (_tmp, mut app) = files_app(2);
        let ctx = egui::Context::default();
        set_cursor(&mut app, 0, 1);
        set_cursor(&mut app, 1, 1);
        let root_id = app.window_mgr.windows[0].window_id;
        let entry = app.selected_entry(0).expect("a selected file");
        app.open_quick_look(&ctx, 0, &entry, false);
        app.preview.pending_cursor_delta = 1;
        run(&mut app, &ctx, &[egui::ViewportId::ROOT]);
        assert!(
            !app.preview.open,
            "Quick Look closes when the root that opened it is handed over"
        );
        assert!(app.preview.opener.is_none());
        assert_eq!(app.preview.pending_cursor_delta, 0);
        assert!(app
            .window_mgr
            .windows
            .iter()
            .all(|w| w.window_id != root_id));
        assert_eq!(cursor(&app, 0), 1, "the new root was not moved");
    }

    /// Quick Look opened from a non-root window keeps that window's file.
    /// The last child's selection does not replace it.
    #[test]
    fn quick_look_from_another_window_keeps_that_windows_file() {
        let (_tmp, mut app) = files_app(3);
        let ctx = egui::Context::default();
        assert!(ctx.embed_viewports());
        set_cursor(&mut app, 0, 1);
        set_cursor(&mut app, 1, 1);
        set_cursor(&mut app, 2, 1);
        let entry = app.selected_entry(1).expect("a selected file");
        app.open_quick_look(&ctx, 1, &entry, false);
        set_cursor(&mut app, 1, 2);
        let opener_file = selected_path(&app, 1);
        let last_file = selected_path(&app, 2);
        assert_ne!(opener_file, last_file);
        run(&mut app, &ctx, &[]);
        assert_eq!(
            app.preview.current_path.as_deref(),
            Some(opener_file.as_path())
        );
        assert_ne!(
            app.preview.current_path.as_deref(),
            Some(last_file.as_path())
        );
        assert!(app.preview.open);
    }

    /// Quick Look opened from the root keeps following the root selection.
    #[test]
    fn quick_look_from_the_root_keeps_the_root_file() {
        let (_tmp, mut app) = files_app(3);
        let ctx = egui::Context::default();
        set_cursor(&mut app, 0, 1);
        set_cursor(&mut app, 2, 1);
        let entry = app.selected_entry(0).expect("a selected file");
        app.open_quick_look(&ctx, 0, &entry, false);
        set_cursor(&mut app, 0, 2);
        let root_file = selected_path(&app, 0);
        let last_file = selected_path(&app, 2);
        assert_ne!(root_file, last_file);
        run(&mut app, &ctx, &[]);
        assert_eq!(
            app.preview.current_path.as_deref(),
            Some(root_file.as_path())
        );
        assert_ne!(
            app.preview.current_path.as_deref(),
            Some(last_file.as_path())
        );
    }

    fn open_from(app: &mut AiCommanderApp, ctx: &egui::Context, win_idx: usize) {
        set_cursor(app, win_idx, 1);
        let entry = app.selected_entry(win_idx).expect("a selected file");
        app.open_quick_look(ctx, win_idx, &entry, false);
        assert!(app.preview.open);
    }

    /// Escape in a frame closes Quick Look, forgets the opener, and leaves the
    /// file that was on show.
    #[test]
    fn escape_in_a_frame_closes_quick_look() {
        let (_tmp, mut app) = files_app(2);
        let ctx = egui::Context::default();
        open_from(&mut app, &ctx, 1);
        let shown = app.preview.current_path.clone();
        app.preview.pending_cursor_delta = 1;
        run_events(&mut app, &ctx, vec![key(egui::Key::Escape)]);
        assert!(!app.preview.open);
        assert!(app.preview.opener.is_none());
        assert_eq!(app.preview.pending_cursor_delta, 0);
        assert_eq!(app.preview.current_path, shown);
        assert_eq!(cursor(&app, 0), 0);
        assert_eq!(cursor(&app, 1), 1);
    }

    /// The preview's close button, pressed in a frame, closes Quick Look.
    #[test]
    fn the_close_button_in_a_frame_closes_quick_look() {
        let (_tmp, mut app) = files_app(2);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        open_from(&mut app, &ctx, 1);
        let shown = app.preview.current_path.clone();
        let out = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 1000.0),
                )),
                ..Default::default()
            },
            |ctx| app.frame(ctx),
        );
        let name = "닫기 (Space / Esc)";
        let id = out
            .platform_output
            .accesskit_update
            .expect("AccessKit is on")
            .nodes
            .into_iter()
            .find(|(_, node)| {
                node.role() == egui::accesskit::Role::Button
                    && node.name().map(|s| s.to_string()).as_deref() == Some(name)
            })
            .map(|(id, _)| id)
            .unwrap_or_else(|| panic!("no close button"));
        app.preview.pending_cursor_delta = 1;
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 1000.0),
                )),
                events: vec![egui::Event::AccessKitActionRequest(
                    egui::accesskit::ActionRequest {
                        action: egui::accesskit::Action::Default,
                        target: id,
                        data: None,
                    },
                )],
                ..Default::default()
            },
            |ctx| app.frame(ctx),
        );
        assert!(!app.preview.open, "the close button closed Quick Look");
        assert!(app.preview.opener.is_none());
        assert_eq!(app.preview.pending_cursor_delta, 0);
        assert_eq!(app.preview.current_path, shown);
        assert_eq!(cursor(&app, 1), 1);
    }

    /// Puts `embed_viewports` back. egui 0.29.1 can only replace the immediate
    /// renderer, not clear it, so the renderer itself lives on the test thread.
    struct RestoreEmbed(egui::Context);

    impl Drop for RestoreEmbed {
        fn drop(&mut self) {
            self.0.set_embed_viewports(true);
        }
    }

    /// A real (not embedded) Quick Look viewport whose own close was requested
    /// closes the preview. No OS window is opened: the test renderer only runs
    /// the viewport callback. The renderer is installed on a thread that ends
    /// with the test, including when the test panics.
    #[test]
    fn a_quick_look_viewport_close_request_closes_it() {
        let result = std::thread::spawn(close_quick_look_from_its_own_viewport).join();
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    fn close_quick_look_from_its_own_viewport() {
        let (_tmp, mut app) = files_app(2);
        let ctx = egui::Context::default();
        open_from(&mut app, &ctx, 0);
        let shown = app.preview.current_path.clone();
        app.preview.pending_cursor_delta = 1;
        let ql = egui::ViewportId::from_hash_of("macos_finder_quick_look_native_window");
        ctx.set_embed_viewports(false);
        let _restore_embed = RestoreEmbed(ctx.clone());
        egui::Context::set_immediate_viewport_renderer(move |ctx, mut viewport| {
            let mut input = egui::RawInput {
                viewport_id: viewport.ids.this,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(800.0, 600.0),
                )),
                ..Default::default()
            };
            let info = input.viewports.entry(viewport.ids.this).or_default();
            if viewport.ids.this == ql {
                info.events.push(egui::ViewportEvent::Close);
            }
            let _ = ctx.run(input, |ctx| (viewport.viewport_ui_cb)(ctx));
        });
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 1000.0),
            )),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.frame(ctx));
        assert!(!app.preview.open, "the viewport close closed Quick Look");
        assert!(app.preview.opener.is_none());
        assert_eq!(
            app.preview.pending_cursor_delta, 0,
            "the waiting cursor move is dropped with the preview"
        );
        assert_eq!(app.preview.current_path, shown);
    }

    /// Runs after the close-request test when tests share a thread. A renderer
    /// left behind would close this preview even though this frame installs none.
    #[test]
    fn the_next_frame_does_not_inherit_a_viewport_renderer() {
        let (_tmp, mut app) = files_app(1);
        let ctx = egui::Context::default();
        open_from(&mut app, &ctx, 0);
        ctx.set_embed_viewports(false);
        let _restore_embed = RestoreEmbed(ctx.clone());
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 1000.0),
            )),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.frame(ctx));
        assert!(
            app.preview.open,
            "a renderer left by another test closed Quick Look"
        );
    }

    /// After the root is handed over, a cursor move still applies to the child
    /// that opened Quick Look.
    #[test]
    fn after_handover_the_cursor_move_follows_the_child_that_opened_quick_look() {
        let (_tmp, mut app) = files_app(3);
        let ctx = egui::Context::default();
        set_cursor(&mut app, 0, 1);
        set_cursor(&mut app, 1, 1);
        open_from(&mut app, &ctx, 2);
        let child = app.window_mgr.windows[2].window_id;
        let next = app.window_mgr.windows[2].active_pane().active_tab().entries[2]
            .path
            .clone();
        app.preview.pending_cursor_delta = 1;
        run(&mut app, &ctx, &[egui::ViewportId::ROOT]);
        assert!(app.preview.open);
        assert_eq!(app.preview.opener, Some(child));
        assert_eq!(app.preview.pending_cursor_delta, 0, "the move was consumed");
        let child_at = app
            .window_mgr
            .windows
            .iter()
            .position(|w| w.window_id == child)
            .expect("the opener is still open");
        assert_ne!(child_at, 0, "the opener is not the new root");
        assert_eq!(cursor(&app, child_at), 2, "the opener's cursor moved");
        assert_eq!(cursor(&app, 0), 1, "the new root stayed");
        assert_eq!(
            app.preview.current_path.as_deref(),
            Some(next.as_path()),
            "the preview follows the opener's new selection"
        );
    }

    fn screen() -> egui::Rect {
        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 1000.0))
    }

    fn frame_output(
        app: &mut AiCommanderApp,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        ctx.run(
            egui::RawInput {
                screen_rect: Some(screen()),
                events,
                ..Default::default()
            },
            |ctx| app.frame(ctx),
        )
    }

    fn node_center(out: &egui::FullOutput, name: &str) -> egui::Pos2 {
        let bounds = out
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("AccessKit is on")
            .nodes
            .iter()
            .find(|(_, node)| node.name().map(|s| s.to_string()).as_deref() == Some(name))
            .and_then(|(_, node)| node.bounds())
            .unwrap_or_else(|| panic!("no bounds for {name}"));
        egui::pos2(
            ((bounds.x0 + bounds.x1) / 2.0) as f32,
            ((bounds.y0 + bounds.y1) / 2.0) as f32,
        )
    }

    /// Press and release at `at`, each in its own frame. This is a pointer
    /// click, not an AccessKit action.
    fn pointer_click(app: &mut AiCommanderApp, ctx: &egui::Context, at: egui::Pos2) {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        for (i, event) in [egui::Event::PointerMoved(at), button(true), button(false)]
            .into_iter()
            .enumerate()
        {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(screen()),
                    time: Some(100.0 + 0.05 * i as f64),
                    events: vec![event],
                    ..Default::default()
                },
                |ctx| app.frame(ctx),
            );
        }
    }

    /// Two windows share one Space. The root spends it to close Quick Look;
    /// the other window must not open it again. With the key left in the
    /// input, those two toggles would finish open.
    #[test]
    fn two_windows_do_not_reopen_quick_look_with_the_same_space() {
        let (_tmp, mut app) = files_app(2);
        let ctx = egui::Context::default();
        assert_eq!(app.window_mgr.windows.len(), 2);
        open_from(&mut app, &ctx, 1);
        let child = app.window_mgr.windows[1].window_id;
        let shown = app.preview.current_path.clone();
        app.preview.pending_cursor_delta = 1;
        run_events(&mut app, &ctx, vec![key(egui::Key::Space)]);
        assert!(
            !app.preview.open,
            "the second window reopened Quick Look with the same Space"
        );
        assert!(
            app.preview.opener.is_none(),
            "a reopen would record the later window, got {:?}",
            app.preview.opener
        );
        assert_ne!(app.preview.opener, Some(child));
        assert_eq!(app.preview.pending_cursor_delta, 0);
        assert_eq!(app.preview.current_path, shown);
    }

    /// A dialog blocks every window's shortcuts, so the root does not take
    /// Space. The preview's own key handling still closes it, and the child
    /// does not get that Space either.
    #[test]
    fn a_blocked_root_shortcut_does_not_let_the_child_reuse_space() {
        let (_tmp, mut app) = files_app(2);
        let ctx = egui::Context::default();
        open_from(&mut app, &ctx, 1);
        let shown = app.preview.current_path.clone();
        app.preview.pending_cursor_delta = 1;
        app.modal = super::ModalDialog::CreateFolder {
            parent_dir: app.active_dir(0),
            folder_name: "New_Folder".to_string(),
        };
        assert!(app.modal_open());
        run_events(&mut app, &ctx, vec![key(egui::Key::Space)]);
        assert!(
            app.modal_open(),
            "Space must not dismiss the dialog that blocks shortcuts"
        );
        assert!(
            !app.preview.open,
            "the preview's own Space handling should close Quick Look while shortcuts are blocked"
        );
        assert!(app.preview.opener.is_none());
        assert_eq!(app.preview.pending_cursor_delta, 0);
        assert_eq!(app.preview.current_path, shown);
    }

    /// The ✕ control is closed by a pointer click. The AccessKit action is a
    /// separate test.
    #[test]
    fn the_close_button_answers_a_pointer_click() {
        let (_tmp, mut app) = files_app(1);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        open_from(&mut app, &ctx, 0);
        let shown = app.preview.current_path.clone();
        let out = frame_output(&mut app, &ctx, vec![]);
        let at = node_center(&out, "닫기 (Space / Esc)");
        let _ = frame_output(&mut app, &ctx, vec![egui::Event::PointerMoved(at)]);
        app.preview.pending_cursor_delta = 1;
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = frame_output(&mut app, &ctx, vec![button(true), button(false)]);
        assert!(!app.preview.open, "the pointer click closed Quick Look");
        assert!(app.preview.opener.is_none());
        assert_eq!(app.preview.pending_cursor_delta, 0);
        assert_eq!(app.preview.current_path, shown);
    }

    fn entry_name(app: &AiCommanderApp, win_idx: usize) -> String {
        app.window_mgr.windows[win_idx]
            .active_pane()
            .active_tab()
            .selected_entry()
            .expect("selection")
            .name
            .clone()
    }

    fn row_not_under_quick_look(
        out: &egui::FullOutput,
        ctx: &egui::Context,
    ) -> (String, egui::Pos2) {
        let quick_look = egui::AreaState::load(
            ctx,
            egui::Id::new("macos_finder_quick_look_window_fallback"),
        )
        .map(|state| state.rect());
        let nodes = out
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("AccessKit is on");
        let mut found = None;
        for (_, node) in &nodes.nodes {
            let Some(name) = node.name().map(|s| s.to_string()) else {
                continue;
            };
            if !name.starts_with("row-") {
                continue;
            }
            let Some(bounds) = node.bounds() else {
                continue;
            };
            let at = egui::pos2(
                ((bounds.x0 + bounds.x1) / 2.0) as f32,
                ((bounds.y0 + bounds.y1) / 2.0) as f32,
            );
            if quick_look.is_some_and(|rect| rect.contains(at)) {
                continue;
            }
            found = Some((name, at));
            break;
        }
        found.expect("a file row that is not covered by Quick Look")
    }

    /// A pointer click on another window's row selects there and leaves Quick
    /// Look's file and opener alone. A click in the opener's list does change
    /// the file on show.
    #[test]
    fn a_pointer_click_on_a_row_follows_only_the_opener() {
        let (tmp, mut app) = files_app(2);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let other = tmp.path().join("other-window");
        std::fs::create_dir(&other).unwrap();
        for n in 0..40 {
            std::fs::write(other.join(format!("row-{n:02}.txt")), b"z").unwrap();
        }
        app.window_mgr.windows[1]
            .active_pane_mut()
            .active_tab_mut()
            .navigate_to(other, false);
        open_from(&mut app, &ctx, 0);
        let opener = app.window_mgr.windows[0].window_id;
        let shown = app.preview.current_path.clone().expect("preview file");
        let _ = frame_output(&mut app, &ctx, vec![]);
        let out = frame_output(&mut app, &ctx, vec![]);
        let (name, at) = row_not_under_quick_look(&out, &ctx);
        pointer_click(&mut app, &ctx, at);
        assert_eq!(
            entry_name(&app, 1),
            name,
            "the click selects in the other window"
        );
        assert_eq!(app.preview.current_path.as_ref(), Some(&shown));
        assert_eq!(app.preview.opener, Some(opener));
        assert!(app.preview.open);

        let (tmp, mut app) = files_app(2);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let folder = tmp.path().join("opener-window");
        std::fs::create_dir(&folder).unwrap();
        for n in 0..40 {
            std::fs::write(folder.join(format!("row-{n:02}.txt")), b"z").unwrap();
        }
        app.window_mgr.windows[1]
            .active_pane_mut()
            .active_tab_mut()
            .navigate_to(folder, false);
        open_from(&mut app, &ctx, 1);
        let opener = app.window_mgr.windows[1].window_id;
        let _ = frame_output(&mut app, &ctx, vec![]);
        let out = frame_output(&mut app, &ctx, vec![]);
        let (name, at) = row_not_under_quick_look(&out, &ctx);
        pointer_click(&mut app, &ctx, at);
        assert_eq!(entry_name(&app, 1), name);
        assert_eq!(
            app.preview
                .current_path
                .as_ref()
                .and_then(|path| path.file_name()),
            Some(std::ffi::OsStr::new(name.as_str()))
        );
        assert_eq!(app.preview.opener, Some(opener));
        assert!(app.preview.open);
    }
}

#[cfg(test)]
mod closed_window_ai_tests {
    use super::{AiCommanderApp, AiScreen};
    use crate::config::AppConfig;
    use crate::llm::launch::Role;
    use crate::llm::store::Layout;
    use crate::llm::supervisor::{self, SupervisorConfig};
    use eframe::egui;
    use std::sync::Arc;

    fn app_with_windows(n: usize) -> (tempfile::TempDir, AiCommanderApp) {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = AiCommanderApp::with_config(tmp.path().to_path_buf(), AppConfig::default());
        for _ in 1..n {
            app.open_window(0, None);
        }
        (tmp, app)
    }

    /// One embedded frame. `close` are viewports whose `RawInput` has `close_requested`.
    /// `embed_viewports` stays at the default, so this does not open an OS window.
    fn run(app: &mut AiCommanderApp, ctx: &egui::Context, close: &[egui::ViewportId]) {
        assert!(ctx.embed_viewports());
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 1000.0),
            )),
            ..Default::default()
        };
        for id in close {
            input
                .viewports
                .entry(*id)
                .or_default()
                .events
                .push(egui::ViewportEvent::Close);
        }
        let _ = ctx.run(input, |ctx| app.frame(ctx));
    }

    fn ids(app: &AiCommanderApp) -> Vec<usize> {
        app.window_mgr.windows.iter().map(|w| w.window_id).collect()
    }

    /// One request has been handed out and has not finished. Drop stops only this
    /// supervisor, after the assertions have read it.
    struct HeldRequest {
        root: std::path::PathBuf,
        sup: Arc<crate::llm::supervisor::RuntimeSupervisor>,
        endpoint: crate::llm::supervisor::LocalRuntimeEndpoint,
    }

    impl HeldRequest {
        fn start(root: std::path::PathBuf) -> Self {
            let sup = supervisor::register(SupervisorConfig::new(Layout::new(root.clone())));
            sup.ready_for_test(None, None);
            let endpoint = sup.endpoint(Role::Embed).expect("the test server is ready");
            assert_eq!(sup.status().in_flight, 1);
            Self {
                root,
                sup,
                endpoint,
            }
        }

        fn still_running(&self) {
            let _hold = &self.endpoint;
            assert_eq!(self.sup.status().in_flight, 1, "in_flight changed");
            assert!(
                supervisor::existing(&self.root).is_some(),
                "the supervisor was removed"
            );
            let (stops, unloads, closing, shut) = self.sup.test_stop_state();
            assert_eq!(
                (stops, unloads, closing, shut),
                (0, 0, false, false),
                "stop_all or shutdown_all ran"
            );
        }
    }

    impl Drop for HeldRequest {
        fn drop(&mut self) {
            self.sup.shutdown();
        }
    }

    fn has_notice(app: &AiCommanderApp, text: &str) -> bool {
        app.needle3.queued_notice_texts().iter().any(|t| t == text)
    }

    /// The script failure the planted request would write when the window is open.
    fn script_failure_shown(app: &AiCommanderApp) -> bool {
        app.large_ai
            .status_message
            .as_deref()
            .is_some_and(|text| text.contains("스크립트 생성 실패"))
    }

    /// A late answer for a window that has already closed does not change the
    /// status line, the notice queue, or the script panel. The channel is still
    /// taken, and the supervisor's in-flight count is the count from before the close.
    #[test]
    fn a_closed_windows_late_result_is_dropped_and_the_server_stays_up() {
        let (tmp, mut app) = app_with_windows(3);
        let held = HeldRequest::start(tmp.path().join("runtime"));
        let ctx = egui::Context::default();
        let closed = app.window_mgr.windows[1].window_id;
        run(&mut app, &ctx, &[]);
        held.still_running();
        run(
            &mut app,
            &ctx,
            &[AiCommanderApp::secondary_viewport(closed)],
        );
        assert!(!ids(&app).contains(&closed));
        held.still_running();

        app.status_text = "kept".into();
        let status = app.begin_ai_result(closed);
        let notice = app.begin_ai_result(closed);
        app.large_ai.plant_failed_script(closed);
        status.send(AiScreen::Status("FROM-CLOSED".into())).unwrap();
        notice.send(AiScreen::Notice("NOTE-CLOSED".into())).unwrap();
        run(&mut app, &ctx, &[]);

        assert_eq!(app.status_text, "kept");
        assert!(!has_notice(&app, "NOTE-CLOSED"));
        assert!(app.large_ai.status_message.is_none());
        assert!(!app.large_ai.can_retry);
        assert!(
            !app.large_ai.is_busy(),
            "the answer was left in the channel"
        );
        assert!(
            app.ai_flights.is_empty(),
            "a delivered flight for a closed window was kept"
        );
        held.still_running();
    }

    /// A window that is not the root still shows an answer that arrives late.
    #[test]
    fn a_living_non_root_window_still_shows_a_late_result() {
        let (_tmp, mut app) = app_with_windows(3);
        let ctx = egui::Context::default();
        run(&mut app, &ctx, &[]);
        let child = app.window_mgr.windows[2].window_id;
        assert_ne!(child, app.window_mgr.windows[0].window_id);
        app.status_text = "kept".into();
        let status = app.begin_ai_result(child);
        let notice = app.begin_ai_result(child);
        app.large_ai.plant_failed_script(child);
        status.send(AiScreen::Status("FROM-CHILD".into())).unwrap();
        notice.send(AiScreen::Notice("NOTE-CHILD".into())).unwrap();
        run(&mut app, &ctx, &[]);

        assert_eq!(app.status_text, "FROM-CHILD");
        assert!(has_notice(&app, "NOTE-CHILD"));
        assert!(script_failure_shown(&app));
        assert!(app.large_ai.can_retry);
        assert!(!app.large_ai.is_busy());
        assert_eq!(app.window_mgr.windows[2].window_id, child);
    }

    /// After the root is handed over, the surviving window is judged by its id.
    /// It is no longer at the index it had when the request started.
    #[test]
    fn a_result_after_root_handover_follows_window_id() {
        let (_tmp, mut app) = app_with_windows(3);
        let ctx = egui::Context::default();
        run(&mut app, &ctx, &[]);
        let survivor = app.window_mgr.windows[2].window_id;
        run(&mut app, &ctx, &[egui::ViewportId::ROOT]);
        assert_eq!(ids(&app), vec![1, 2]);
        assert_eq!(app.window_mgr.windows[1].window_id, survivor);
        assert_ne!(survivor, 1, "the id and the new index differ");

        app.status_text = "kept".into();
        let status = app.begin_ai_result(survivor);
        app.large_ai.plant_failed_script(survivor);
        status
            .send(AiScreen::Status("FROM-SURVIVOR".into()))
            .unwrap();
        run(&mut app, &ctx, &[]);

        assert_eq!(app.status_text, "FROM-SURVIVOR");
        assert!(script_failure_shown(&app));
        assert!(!app.large_ai.is_busy());
    }

    /// Closing one window leaves another window's in-flight answer on that window.
    /// The closed window's answer does not replace it.
    #[test]
    fn closing_one_window_keeps_the_other_windows_result() {
        let (_tmp, mut app) = app_with_windows(3);
        let ctx = egui::Context::default();
        run(&mut app, &ctx, &[]);
        let closed = app.window_mgr.windows[1].window_id;
        let other = app.window_mgr.windows[2].window_id;
        run(
            &mut app,
            &ctx,
            &[AiCommanderApp::secondary_viewport(closed)],
        );
        assert_eq!(ids(&app), vec![0, other]);
        assert_ne!(
            app.window_mgr
                .windows
                .iter()
                .position(|w| w.window_id == other),
            Some(other),
            "the other window's index changed"
        );

        app.status_text = "kept".into();
        let other_status = app.begin_ai_result(other);
        let closed_status = app.begin_ai_result(closed);
        let other_note = app.begin_ai_result(other);
        let closed_note = app.begin_ai_result(closed);
        app.large_ai.plant_failed_script(other);
        other_status
            .send(AiScreen::Status("FROM-OTHER".into()))
            .unwrap();
        closed_status
            .send(AiScreen::Status("FROM-CLOSED".into()))
            .unwrap();
        other_note
            .send(AiScreen::Notice("NOTE-OTHER".into()))
            .unwrap();
        closed_note
            .send(AiScreen::Notice("NOTE-CLOSED".into()))
            .unwrap();
        run(&mut app, &ctx, &[]);

        assert_eq!(app.status_text, "FROM-OTHER");
        assert!(has_notice(&app, "NOTE-OTHER"));
        assert!(!has_notice(&app, "NOTE-CLOSED"));
        assert!(script_failure_shown(&app));
        assert!(!app.large_ai.is_busy());
    }

    /// The root id dies in a handover. A script and a plan that were started
    /// there still finish: the delete reaches the run trash, `log.json` is
    /// written, and both `run_dir`s stay on the history. The progress line is
    /// cleared. The success line is not shown.
    #[test]
    fn a_run_started_by_the_old_root_still_finishes_after_handover() {
        let (tmp, mut app) = app_with_windows(2);
        let ctx = egui::Context::default();
        let work = tmp.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        run(&mut app, &ctx, &[]);
        run(&mut app, &ctx, &[egui::ViewportId::ROOT]);
        assert_eq!(ids(&app), vec![1]);
        assert!(!ids(&app).contains(&0));

        let run_dir = tmp.path().join("plan-run");
        app.large_ai.plant_finished_plan(0, &work, run_dir.clone());
        let file = app.large_ai.plant_finished_delete(0, &work);
        app.large_ai.status_message = Some("⏳ 승인한 스크립트를 실행하는 중입니다…".to_string());
        let status = app.begin_ai_result(0);
        status
            .send(AiScreen::Status("FROM-DEAD-ROOT".into()))
            .unwrap();
        run(&mut app, &ctx, &[]);

        assert!(
            !file.exists(),
            "finish did not move the delete to the trash"
        );
        assert!(
            app.large_ai
                .execution_history
                .iter()
                .any(|row| { row.run_dir.as_deref() == Some(run_dir.as_path()) }),
            "the plan's run_dir was not recorded: {:?}",
            app.large_ai
                .execution_history
                .iter()
                .map(|row| row.run_dir.clone())
                .collect::<Vec<_>>()
        );
        let script_dir = app
            .large_ai
            .execution_history
            .iter()
            .find_map(|row| row.run_dir.as_ref().filter(|dir| *dir != &run_dir))
            .expect("the script run was not recorded");
        assert!(
            script_dir.join("log.json").is_file(),
            "finish did not write log.json"
        );
        assert!(
            script_dir.join("trash").exists(),
            "the delete was not moved into the run trash"
        );
        assert_eq!(
            app.large_ai.status_message, None,
            "the progress line stayed"
        );
        assert_ne!(app.status_text, "FROM-DEAD-ROOT");
        assert!(app.ai_flights.is_empty());
        assert!(!app.large_ai.is_running());
    }

    /// A line another window wrote after the progress line is not cleared when
    /// the closed window's run finishes.
    #[test]
    fn finishing_a_closed_windows_run_keeps_another_windows_status_line() {
        let (tmp, mut app) = app_with_windows(2);
        let ctx = egui::Context::default();
        let work = tmp.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        run(&mut app, &ctx, &[]);
        run(&mut app, &ctx, &[egui::ViewportId::ROOT]);
        let file = app.large_ai.plant_finished_delete(0, &work);
        app.large_ai.status_message = Some("다른 창의 안내".to_string());
        run(&mut app, &ctx, &[]);

        assert!(!file.exists());
        assert_eq!(app.large_ai.execution_history.len(), 1);
        assert!(app.large_ai.execution_history[0].run_dir.is_some());
        assert_eq!(
            app.large_ai.status_message.as_deref(),
            Some("다른 창의 안내")
        );
    }

    /// The child closes in this same frame, and its classify and image answers
    /// are already in hand. They are taken off the slot and not drawn.
    #[test]
    fn a_child_closed_this_frame_does_not_show_a_result_already_in_hand() {
        let (_tmp, mut app) = app_with_windows(3);
        let ctx = egui::Context::default();
        run(&mut app, &ctx, &[]);
        let child = app.window_mgr.windows[2].window_id;
        let picture = std::path::PathBuf::from("/tmp/aifm-pr7-picture.png");
        app.needle3
            .plant_classify_answer(child, "FromAi", "AI-NOTE");
        app.needle3.plant_image_name(child, picture.clone(), "Cat");
        let status = app.begin_ai_result(child);
        status
            .send(AiScreen::Status("FROM-CLOSING".into()))
            .unwrap();
        app.status_text = "kept".into();

        run(&mut app, &ctx, &[AiCommanderApp::secondary_viewport(child)]);

        assert!(!ids(&app).contains(&child));
        assert_eq!(
            app.needle3.organize_proposals[0].target_subfolder, "Rules",
            "the classify answer was drawn for a window closing in this frame"
        );
        assert_eq!(app.needle3.organize_note, None);
        assert!(
            !app.needle3.organize_classifying(),
            "the classify result was left in the slot"
        );
        assert_eq!(app.needle3.image_name(&picture), None);
        assert!(!app.needle3.naming_images());
        assert_eq!(app.status_text, "kept");
        assert!(
            app.ai_flights.is_empty(),
            "a delivered flight for a window closing in this frame was kept"
        );
    }

    /// The window is already gone before the classify answer is polled. The
    /// slot is emptied and the plan is left on the rule folder.
    #[test]
    fn a_classify_result_for_a_window_already_closed_is_taken_and_not_shown() {
        let (_tmp, mut app) = app_with_windows(3);
        let ctx = egui::Context::default();
        run(&mut app, &ctx, &[]);
        let child = app.window_mgr.windows[1].window_id;
        run(&mut app, &ctx, &[AiCommanderApp::secondary_viewport(child)]);
        assert!(!ids(&app).contains(&child));
        app.needle3
            .plant_classify_answer(child, "FromAi", "AI-NOTE");
        run(&mut app, &ctx, &[]);

        assert_eq!(app.needle3.organize_proposals[0].target_subfolder, "Rules");
        assert_eq!(app.needle3.organize_note, None);
        assert!(
            !app.needle3.organize_classifying(),
            "the classify result was left in the slot"
        );
    }

    /// The window stays open. The answer is held until the child windows have
    /// been drawn, then the plan's folder becomes the AI folder.
    #[test]
    fn an_open_window_paints_a_classify_result_that_was_held_for_flush() {
        let (_tmp, mut app) = app_with_windows(2);
        let ctx = egui::Context::default();
        run(&mut app, &ctx, &[]);
        let child = app.window_mgr.windows[1].window_id;
        app.needle3
            .plant_classify_answer(child, "FromAi", "AI-NOTE");
        assert_eq!(app.needle3.organize_proposals[0].target_subfolder, "Rules");

        run(&mut app, &ctx, &[]);

        assert!(ids(&app).contains(&child), "the window was closed");
        assert_eq!(
            app.needle3.organize_proposals[0].target_subfolder, "FromAi",
            "flush did not draw the held classify answer onto the open window"
        );
        assert_eq!(
            app.needle3.organize_proposals[0].source,
            crate::classify::Source::D1Local
        );
        assert_eq!(app.needle3.organize_note.as_deref(), Some("AI-NOTE"));
        assert!(
            !app.needle3.organize_classifying(),
            "the held answer was not consumed"
        );
    }

    /// Moves a planted classify answer into `held_classify` without flushing it.
    fn hold_answer(app: &mut AiCommanderApp, ctx: &egui::Context, window_id: usize) {
        app.needle3.set_open_windows(&[window_id]);
        app.needle3.postpone_screen = true;
        app.needle3
            .plant_classify_answer(window_id, "FromAi", "AI-NOTE");
        let dir = app.active_dir(0);
        let notices = app.config.layout.notice_hide;
        let mut ai_cfg = app.config.ai.clone();
        let mut search = app.config.search.clone();
        let i18n = crate::i18n::I18n::new(app.config.language);
        let _ = ctx.run(screen_input(vec![]), |ctx| {
            let _ = app.needle3.render_window(
                ctx,
                &dir,
                &[],
                &mut ai_cfg,
                &mut search,
                &i18n,
                false,
                &notices,
            );
        });
        assert!(
            app.needle3.organize_answer_held(),
            "the classify answer was not held"
        );
        assert_eq!(app.needle3.organize_proposals[0].file_name, "a.txt");
        assert_eq!(app.needle3.organize_proposals[0].target_subfolder, "Rules");
    }

    /// While the answer is held, the toolbar and the sidebar cannot start a
    /// new organize plan. The template, strategy, and regenerate controls are
    /// read on a frame that draws them: the organize window's first frame only
    /// measures its size. Both windows are in the tree: the root and the
    /// secondary one.
    #[test]
    fn organize_entries_stay_off_while_a_classify_answer_is_held() {
        let (_tmp, mut app) = app_with_windows(2);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        run(&mut app, &ctx, &[]);
        let child = app.window_mgr.windows[1].window_id;
        // The first frame the window is open measures it. The next one draws
        // the controls, still with no answer held, so they are on.
        app.needle3
            .plant_classify_answer(child, "FromAi", "AI-NOTE");
        run(&mut app, &ctx, &[]);
        let drawn = ctx.run(screen_input(vec![]), |ctx| app.frame(ctx));
        let drawn_update = drawn
            .platform_output
            .accesskit_update
            .expect("AccessKit is on");
        let i18n = crate::i18n::I18n::new(app.config.language);
        // The window draws these catalogs. The labels are theirs, not a copy.
        let template_names: Vec<&str> = crate::ai_runtime::builtin_organize_templates()
            .iter()
            .map(|tpl| tpl.name(&i18n))
            .collect();
        let strategy_names = organize_strategy_names(&i18n);
        assert!(
            template_names.len() > 1,
            "the template catalog has nothing past the first entry"
        );
        assert!(
            strategy_names.len() > 1,
            "the strategy list has nothing past the first entry"
        );
        let mut control_names = template_names.clone();
        control_names.extend(strategy_names.iter().copied());
        control_names.push("현재 폴더 분석 및 분류 계획 생성");
        for needle in &control_names {
            let found = node_flags(&drawn_update, needle);
            assert!(
                !found.is_empty(),
                "{needle} was not drawn after the measuring frame"
            );
            assert!(
                found.iter().all(|(_, disabled)| !disabled),
                "{needle} was off before the answer was held: {found:?}"
            );
        }

        app.needle3
            .plant_classify_answer(child, "FromAi", "AI-NOTE");
        let laid_out = ctx.run(screen_input(vec![]), |ctx| app.frame(ctx));
        let update = laid_out
            .platform_output
            .accesskit_update
            .expect("AccessKit is on");
        let flags = |needle: &str| -> Vec<(u64, bool)> { node_flags(&update, needle) };
        // The root chrome is drawn before the answer is taken into `held`.
        // Nothing there can be off for that reason. The secondary window is
        // drawn after the hold, so exactly one copy is off.
        let expect_secondary_off = |needle: &str| {
            let found = flags(needle);
            assert!(
                found.len() >= 2,
                "{needle} appeared {} times, wanted the root and the secondary window",
                found.len()
            );
            let off = found.iter().filter(|(_, disabled)| *disabled).count();
            assert_eq!(
                off, 1,
                "{needle} should be off on the secondary window only, while the answer is held: {found:?}"
            );
        };
        let expect_all_off = |needle: &str| {
            let found = flags(needle);
            assert!(!found.is_empty(), "{needle} was not in the tree");
            assert!(
                found.iter().all(|(_, disabled)| *disabled),
                "{needle} stayed enabled while the answer was held: {found:?}"
            );
        };
        expect_secondary_off("자동 분류");
        expect_secondary_off("분류 제안");
        for name in &control_names {
            expect_all_off(name);
        }
    }

    /// Labels of every strategy the organize tab shows, from `OrganizeStrategy::name`.
    ///
    /// The tab walks [`OrganizeStrategy::ALL`] in this order.
    fn organize_strategy_names(i18n: &crate::i18n::I18n) -> Vec<&'static str> {
        use crate::ai_needle3::OrganizeStrategy;
        OrganizeStrategy::ALL
            .into_iter()
            .map(|strategy| strategy.name(i18n))
            .collect()
    }

    /// Each variant is named in the match, and each arm requires that variant in
    /// `OrganizeStrategy::ALL`. A new variant fails to compile. A variant left
    /// out of `ALL` fails here. The equality also rejects a reordered or
    /// repeated list, which `contains` alone would allow.
    fn organize_strategy_is_listed(strategy: crate::ai_needle3::OrganizeStrategy) -> bool {
        use crate::ai_needle3::OrganizeStrategy;
        match strategy {
            OrganizeStrategy::TemplateRules => {
                OrganizeStrategy::ALL.contains(&OrganizeStrategy::TemplateRules)
            }
            OrganizeStrategy::ByFileCategory => {
                OrganizeStrategy::ALL.contains(&OrganizeStrategy::ByFileCategory)
            }
            OrganizeStrategy::ByModifiedYearMonth => {
                OrganizeStrategy::ALL.contains(&OrganizeStrategy::ByModifiedYearMonth)
            }
            OrganizeStrategy::ByProjectPrefix => {
                OrganizeStrategy::ALL.contains(&OrganizeStrategy::ByProjectPrefix)
            }
        }
    }

    #[test]
    fn every_organize_strategy_is_listed_in_all() {
        use crate::ai_needle3::OrganizeStrategy;
        assert!(
            organize_strategy_is_listed(OrganizeStrategy::TemplateRules),
            "TemplateRules is missing from OrganizeStrategy::ALL"
        );
        assert!(
            organize_strategy_is_listed(OrganizeStrategy::ByFileCategory),
            "ByFileCategory is missing from OrganizeStrategy::ALL"
        );
        assert!(
            organize_strategy_is_listed(OrganizeStrategy::ByModifiedYearMonth),
            "ByModifiedYearMonth is missing from OrganizeStrategy::ALL"
        );
        assert!(
            organize_strategy_is_listed(OrganizeStrategy::ByProjectPrefix),
            "ByProjectPrefix is missing from OrganizeStrategy::ALL"
        );
        assert_eq!(
            OrganizeStrategy::ALL,
            [
                OrganizeStrategy::TemplateRules,
                OrganizeStrategy::ByFileCategory,
                OrganizeStrategy::ByModifiedYearMonth,
                OrganizeStrategy::ByProjectPrefix,
            ]
        );
    }

    fn node_flags(update: &egui::accesskit::TreeUpdate, needle: &str) -> Vec<(u64, bool)> {
        update
            .nodes
            .iter()
            .filter_map(|(id, node)| {
                node.name()
                    .filter(|name| name.contains(needle))
                    .map(|_| (id.0, node.is_disabled()))
            })
            .collect()
    }

    fn organize_menu_entries(update: &egui::accesskit::TreeUpdate) -> Vec<(u64, bool)> {
        update
            .nodes
            .iter()
            .filter_map(|(id, node)| {
                let menu_entry = node.role() == egui::accesskit::Role::Button
                    && node.name().map(|name| name.to_string()).as_deref()
                        == Some("자동 폴더 분류");
                menu_entry.then_some((id.0, node.is_disabled()))
            })
            .collect()
    }

    /// The command menu's organize entry is off while the answer is held.
    /// The popup's opening frame marks every row off, so the entry is read on
    /// the next frame, which actually draws it. The modal stays closed: its
    /// tab uses the same words and stays on.
    #[test]
    fn the_organize_menu_stays_off_while_a_classify_answer_is_held() {
        let (_tmp, mut app) = app_with_windows(2);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        run(&mut app, &ctx, &[]);
        let laid_out = ctx.run(screen_input(vec![]), |ctx| app.frame(ctx));
        let ai_menus: Vec<_> = laid_out
            .platform_output
            .accesskit_update
            .expect("AccessKit is on")
            .nodes
            .into_iter()
            .filter(|(_, node)| {
                node.role() == egui::accesskit::Role::Button
                    && node.name().map(|name| name.to_string()).as_deref() == Some("AI")
            })
            .map(|(id, _)| id)
            .collect();
        assert!(
            ai_menus.len() >= 2,
            "the AI menu was not in both windows ({})",
            ai_menus.len()
        );
        let _ = ctx.run(
            screen_input(
                ai_menus
                    .into_iter()
                    .map(|target| {
                        egui::Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
                            action: egui::accesskit::Action::Default,
                            target,
                            data: None,
                        })
                    })
                    .collect(),
            ),
            |ctx| app.frame(ctx),
        );
        // Opening frame only. The next one draws the rows, with no answer held.
        let drawn = ctx.run(screen_input(vec![]), |ctx| app.frame(ctx));
        let open_entries = organize_menu_entries(
            drawn
                .platform_output
                .accesskit_update
                .as_ref()
                .expect("AccessKit is on"),
        );
        assert!(
            open_entries.len() >= 2,
            "the organize menu entry was not drawn in both windows: {open_entries:?}"
        );
        assert!(
            open_entries.iter().all(|(_, disabled)| !disabled),
            "the organize menu entry was off before the answer was held: {open_entries:?}"
        );

        let child = app.window_mgr.windows[1].window_id;
        hold_answer(&mut app, &ctx, child);
        app.needle3.open_modal = false;
        let held_frame = ctx.run(screen_input(vec![]), |ctx| app.frame(ctx));
        let held_entries = organize_menu_entries(
            held_frame
                .platform_output
                .accesskit_update
                .as_ref()
                .expect("AccessKit is on"),
        );
        assert!(
            held_entries.len() >= 2,
            "the organize menu entry was not in both windows while the answer was held: {held_entries:?}"
        );
        assert!(
            held_entries.iter().all(|(_, disabled)| *disabled),
            "the organize menu entry stayed enabled while the answer was held: {held_entries:?}"
        );
    }

    /// The toolbar action that would open organize and rebuild the plan does
    /// not run while the answer is held. The plan, the tab, and the window
    /// stay as they were.
    #[test]
    fn starting_organize_does_not_rebuild_the_plan_while_a_classify_answer_is_held() {
        let (_tmp, mut app) = app_with_windows(2);
        let ctx = egui::Context::default();
        let child = app.window_mgr.windows[1].window_id;
        hold_answer(&mut app, &ctx, child);
        app.needle3.active_tab = 2;
        app.needle3.open_modal = false;
        app.execute_toolbar_action(crate::config::ToolbarActionKind::AiOrganize, &ctx, 0);
        assert_eq!(app.needle3.organize_proposals[0].file_name, "a.txt");
        assert_eq!(app.needle3.organize_proposals[0].target_subfolder, "Rules");
        assert!(app.needle3.organize_answer_held());
        assert_eq!(
            app.needle3.active_tab, 2,
            "organize switched tabs while the answer was held"
        );
        assert!(
            !app.needle3.open_modal,
            "organize opened the window while the answer was held"
        );
    }

    fn screen_input(events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 1000.0),
            )),
            events,
            ..Default::default()
        }
    }

    /// One frame that presses the ✕ found at `nth` among buttons named 닫기.
    /// The classify answer is planted in that same frame, before the press.
    fn press_nth_close(nth: usize) -> (Vec<usize>, String, String) {
        let (_tmp, mut app) = app_with_windows(2);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let child = app.window_mgr.windows[1].window_id;
        let laid_out = ctx.run(screen_input(vec![]), |ctx| app.frame(ctx));
        let closes: Vec<_> = laid_out
            .platform_output
            .accesskit_update
            .expect("AccessKit is on")
            .nodes
            .into_iter()
            .filter(|(_, node)| {
                node.role() == egui::accesskit::Role::Button
                    && node.name().map(|s| s.to_string()).as_deref() == Some("닫기")
            })
            .map(|(id, _)| id)
            .collect();
        let target = closes[nth];
        app.needle3
            .plant_classify_answer(child, "FromAi", "AI-NOTE");
        app.status_text = "kept".into();
        let status = app.begin_ai_result(child);
        status.send(AiScreen::Status("FROM-X".into())).unwrap();
        let _ = ctx.run(
            screen_input(vec![egui::Event::AccessKitActionRequest(
                egui::accesskit::ActionRequest {
                    action: egui::accesskit::Action::Default,
                    target,
                    data: None,
                },
            )]),
            |ctx| app.frame(ctx),
        );
        (
            ids(&app),
            app.needle3.organize_proposals[0].target_subfolder.clone(),
            app.status_text.clone(),
        )
    }

    /// ✕ on a child sets `open` false and does not ask the viewport to close.
    /// A classify answer already in hand in that same frame is not drawn.
    #[test]
    fn the_close_button_drops_a_result_that_arrived_in_that_frame() {
        let (_tmp, mut app) = app_with_windows(2);
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let _ = ctx.run(screen_input(vec![]), |ctx| app.frame(ctx));
        let child = app.window_mgr.windows[1].window_id;
        let laid_out = ctx.run(screen_input(vec![]), |ctx| app.frame(ctx));
        let closes: Vec<_> = laid_out
            .platform_output
            .accesskit_update
            .expect("AccessKit is on")
            .nodes
            .into_iter()
            .filter(|(_, node)| {
                node.role() == egui::accesskit::Role::Button
                    && node.name().map(|s| s.to_string()).as_deref() == Some("닫기")
            })
            .map(|(id, _)| id)
            .collect();
        assert!(
            closes.len() >= 2,
            "the child close button was not in the tree ({})",
            closes.len()
        );
        let mut found = None;
        for nth in 0..closes.len() {
            let (left, folder, status) = press_nth_close(nth);
            if !left.contains(&1) && left.first() == Some(&0) {
                found = Some((nth, folder, status));
                break;
            }
        }
        let Some((nth, folder, status)) = found else {
            panic!("no ✕ closed the child; {} buttons", closes.len());
        };
        assert_eq!(folder, "Rules", "✕ {nth} drew the classify answer");
        assert_eq!(status, "kept", "✕ {nth} drew the status line");
        let _ = (app, child);
    }
}

/// Keyboard movement should bring the selected file row into view.
///
/// The list is virtualized, so these tests read the scroll offset and the
/// scroll area's real viewport. They do not guess a parent id in the app;
/// the lookup below only observes egui's stored scroll state.
#[cfg(test)]
mod keyboard_scroll_tests {
    use super::{pane_scroll_salt, AiCommanderApp, ModalDialog};
    use crate::config::{AppConfig, PaneOrientation};
    use crate::fs_engine::SortColumn;
    use eframe::egui;

    const SCREEN: egui::Vec2 = egui::vec2(1100.0, 720.0);

    fn thousand(panes: PaneOrientation) -> (tempfile::TempDir, AiCommanderApp) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("files");
        std::fs::create_dir(&dir).unwrap();
        for i in 0..1000 {
            std::fs::write(dir.join(format!("{i:04}.txt")), b"x").unwrap();
        }
        let mut cfg = AppConfig::default();
        cfg.theme.row_height = 30.0;
        cfg.layout.pane_orientation = panes;
        cfg.layout.show_nav_sidebar = false;
        cfg.layout.show_preview_pane = false;
        let app = AiCommanderApp::with_config(dir, cfg);
        (tmp, app)
    }

    fn row_h(app: &AiCommanderApp) -> f32 {
        app.config.theme.row_height.max(20.0)
    }

    fn run(app: &mut AiCommanderApp, ctx: &egui::Context, keys: &[egui::Key]) {
        run_closing(app, ctx, keys, &[]);
    }

    fn run_closing(
        app: &mut AiCommanderApp,
        ctx: &egui::Context,
        keys: &[egui::Key],
        close: &[egui::ViewportId],
    ) {
        let events = keys
            .iter()
            .copied()
            .map(|key| egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            })
            .collect();
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
            predicted_dt: 1.0,
            events,
            ..Default::default()
        };
        for id in close {
            input
                .viewports
                .entry(*id)
                .or_default()
                .events
                .push(egui::ViewportEvent::Close);
        }
        let _ = ctx.run(input, |ctx| app.frame(ctx));
    }

    /// Deliver `key` to one window's shortcut handler, without painting.
    /// A following [`run`] applies a one-shot scroll for that window only.
    fn shortcuts_only(
        app: &mut AiCommanderApp,
        ctx: &egui::Context,
        win_idx: usize,
        key: egui::Key,
    ) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
            predicted_dt: 1.0,
            events: vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.handle_keyboard_shortcuts(ctx, win_idx));
    }

    fn scroll_id(
        viewport: egui::ViewportId,
        window_id: usize,
        pane_idx: usize,
        children: usize,
    ) -> egui::Id {
        let mut id = egui::Id::new((viewport, "central_panel"));
        for _ in 0..children {
            id = id.with(egui::Id::new("child"));
        }
        id.with(egui::Id::new(pane_scroll_salt(window_id, pane_idx)))
    }

    struct ListView {
        id: egui::Id,
        offset: f32,
        height: f32,
    }

    /// Viewport height of a file list.
    ///
    /// This list does not create the drag-to-scroll rect. The vertical bar's
    /// track is the inner viewport, so its height is how tall the visible rows are.
    fn viewport_height(
        ctx: &egui::Context,
        viewport: egui::ViewportId,
        scroll_id: egui::Id,
    ) -> Option<f32> {
        let height = ctx.viewport_for(viewport, |state| {
            state
                .prev_pass
                .widgets
                .get(scroll_id.with(1usize))
                .map(|widget| widget.rect.height())
        })?;
        (height > 1.0).then_some(height)
    }

    /// The file list's offset and viewport height, from the scroll state egui stored.
    fn find_list(
        ctx: &egui::Context,
        window_id: usize,
        pane_idx: usize,
        row_h: f32,
        total: usize,
    ) -> ListView {
        let viewports = [
            egui::ViewportId::ROOT,
            AiCommanderApp::secondary_viewport(window_id),
        ];
        let mut ready = Vec::new();
        for viewport in viewports {
            for children in 2..7 {
                let id = scroll_id(viewport, window_id, pane_idx, children);
                let Some(state) = egui::scroll_area::State::load(ctx, id) else {
                    continue;
                };
                let Some(height) = viewport_height(ctx, viewport, id) else {
                    continue;
                };
                ready.push(ListView {
                    id,
                    offset: state.offset.y,
                    height,
                });
            }
        }
        assert_eq!(
            ready.len(),
            1,
            "expected one file-list viewport for window {window_id} pane {pane_idx}, found {} (row_h {row_h}, rows {total})",
            ready.len()
        );
        ready.remove(0)
    }

    fn list_view(
        app: &AiCommanderApp,
        ctx: &egui::Context,
        window_id: usize,
        pane_idx: usize,
    ) -> ListView {
        let win_idx = app
            .window_mgr
            .windows
            .iter()
            .position(|window| window.window_id == window_id)
            .expect("window");
        let total = app.window_mgr.windows[win_idx].panes[pane_idx]
            .active_tab()
            .entries
            .len();
        find_list(ctx, window_id, pane_idx, row_h(app), total)
    }

    fn warm(app: &mut AiCommanderApp, ctx: &egui::Context, pane_idx: usize) -> ListView {
        let window_id = app.window_mgr.windows[0].window_id;
        let mut previous: Option<(f32, f32)> = None;
        let mut last = None;
        for _ in 0..8 {
            run(app, ctx, &[]);
            let view = list_view(app, ctx, window_id, pane_idx);
            if let Some((offset, height)) = previous {
                if (offset - view.offset).abs() < 0.5 && (height - view.height).abs() < 0.5 {
                    return view;
                }
            }
            previous = Some((view.offset, view.height));
            last = Some(view);
        }
        last.expect("the file list did not lay out")
    }

    /// Row `index` in content space intersects the viewport.
    fn on_screen(view: &ListView, row_h: f32, index: usize) -> bool {
        let top = index as f32 * row_h;
        let bottom = top + row_h;
        top < view.offset + view.height && bottom > view.offset
    }

    /// How many rows currently meet the viewport. This is the page size.
    fn rows_on_screen(view: &ListView, row_h: f32, total: usize) -> usize {
        (0..total)
            .filter(|&index| on_screen(view, row_h, index))
            .count()
    }

    fn selected(app: &AiCommanderApp, win_idx: usize) -> usize {
        app.window_mgr.windows[win_idx]
            .active_pane()
            .active_tab()
            .selected_idx
    }

    fn entry_count(app: &AiCommanderApp, win_idx: usize) -> usize {
        app.window_mgr.windows[win_idx]
            .active_pane()
            .active_tab()
            .entries
            .len()
    }

    fn same_offset(left: f32, right: f32) -> bool {
        (left - right).abs() < 0.5
    }

    /// The page size is the number of row rects that meet the viewport.
    #[test]
    fn visible_row_count_is_the_rows_that_meet_the_viewport() {
        let samples = [
            (0.0, 481.0, 30.0, 1001usize),
            (0.0, 481.0, 800.0, 1001),
            (100.0, 200.0, 30.0, 80),
            (0.0, 90.0, 30.0, 10),
        ];
        for (offset, height, row_h, total) in samples {
            let expected = (0..total)
                .filter(|&index| {
                    let top = index as f32 * row_h;
                    top < offset + height && top + row_h > offset
                })
                .count()
                .max(1);
            assert_eq!(
                super::rows_in_view(offset, height, row_h, total),
                expected,
                "offset {offset} height {height} row {row_h} total {total}"
            );
        }
        assert_eq!(super::rows_in_view(0.0, 10.0, 30.0, 0), 1);
    }

    /// 1000 files, then End. The last row's rect has to meet the viewport.
    #[test]
    fn end_brings_the_last_of_a_thousand_rows_into_view() {
        let (_tmp, mut app) = thousand(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        let _ = warm(&mut app, &ctx, 0);
        let last = entry_count(&app, 0) - 1;
        assert!(last >= 1000, "the list has {last} rows");
        run(&mut app, &ctx, &[egui::Key::End]);
        let view = list_view(&app, &ctx, app.window_mgr.windows[0].window_id, 0);
        assert_eq!(selected(&app, 0), last);
        assert!(
            on_screen(&view, row_h(&app), last),
            "End left row {last} outside the viewport (offset {}, height {})",
            view.offset,
            view.height
        );
    }

    /// End, then Home. The first row comes back, and the offset follows it up.
    #[test]
    fn home_brings_the_first_row_back_into_view() {
        let (_tmp, mut app) = thousand(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        let _ = warm(&mut app, &ctx, 0);
        run(&mut app, &ctx, &[egui::Key::End]);
        let at_end = list_view(&app, &ctx, app.window_mgr.windows[0].window_id, 0);
        let last = entry_count(&app, 0) - 1;
        assert!(
            on_screen(&at_end, row_h(&app), last),
            "End never reached row {last} (offset {})",
            at_end.offset
        );
        run(&mut app, &ctx, &[egui::Key::Home]);
        let view = list_view(&app, &ctx, app.window_mgr.windows[0].window_id, 0);
        assert_eq!(selected(&app, 0), 0);
        assert!(
            on_screen(&view, row_h(&app), 0),
            "Home left row 0 outside (offset {})",
            view.offset
        );
        assert!(
            view.offset < at_end.offset,
            "Home kept the end offset {} (now {})",
            at_end.offset,
            view.offset
        );
    }

    /// PageDown from the top moves by the number of rows the viewport shows,
    /// and that row was off screen before the key.
    #[test]
    fn page_down_moves_by_the_rows_on_screen() {
        let (_tmp, mut app) = thousand(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        let before = warm(&mut app, &ctx, 0);
        let total = entry_count(&app, 0);
        let visible = rows_on_screen(&before, row_h(&app), total);
        assert!(
            visible > 1 && visible != 12,
            "this window shows {visible} rows, so a fixed page of 12 would not be visible in the result"
        );
        assert!(
            !on_screen(&before, row_h(&app), visible),
            "row {visible} was already inside the viewport"
        );
        run(&mut app, &ctx, &[egui::Key::PageDown]);
        let after = list_view(&app, &ctx, app.window_mgr.windows[0].window_id, 0);
        assert_eq!(
            selected(&app, 0),
            visible,
            "PageDown moved by {} instead of the {visible} rows on screen",
            selected(&app, 0)
        );
        assert!(
            on_screen(&after, row_h(&app), visible),
            "PageDown left row {visible} outside (offset {}, height {})",
            after.offset,
            after.height
        );
    }

    /// From the end, PageUp moves back by the rows then on screen.
    #[test]
    fn page_up_from_the_end_moves_by_the_rows_on_screen() {
        let (_tmp, mut app) = thousand(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        let _ = warm(&mut app, &ctx, 0);
        run(&mut app, &ctx, &[egui::Key::End]);
        let before = list_view(&app, &ctx, app.window_mgr.windows[0].window_id, 0);
        let total = entry_count(&app, 0);
        let last = selected(&app, 0);
        assert!(
            on_screen(&before, row_h(&app), last),
            "End did not show the last row"
        );
        let visible = rows_on_screen(&before, row_h(&app), total);
        assert!(visible > 1 && visible != 12, "visible rows {visible}");
        let target = last - visible;
        assert!(
            !on_screen(&before, row_h(&app), target),
            "PageUp target {target} was already on screen"
        );
        run(&mut app, &ctx, &[egui::Key::PageUp]);
        let after = list_view(&app, &ctx, app.window_mgr.windows[0].window_id, 0);
        assert_eq!(
            selected(&app, 0),
            target,
            "PageUp moved by {} instead of {visible}",
            last - selected(&app, 0)
        );
        assert!(
            on_screen(&after, row_h(&app), target),
            "PageUp left row {target} outside (offset {}, height {})",
            after.offset,
            after.height
        );
    }

    /// Down from the first row stays inside the viewport, so the offset stays.
    #[test]
    fn moving_onto_a_row_already_on_screen_keeps_the_offset() {
        let (_tmp, mut app) = thousand(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        let before = warm(&mut app, &ctx, 0);
        assert!(on_screen(&before, row_h(&app), 0));
        assert!(on_screen(&before, row_h(&app), 1));
        run(&mut app, &ctx, &[egui::Key::ArrowDown]);
        let after = list_view(&app, &ctx, app.window_mgr.windows[0].window_id, 0);
        assert_eq!(selected(&app, 0), 1);
        assert!(
            same_offset(before.offset, after.offset),
            "offset moved from {} to {} for a row that was already visible",
            before.offset,
            after.offset
        );
    }

    /// After End, a wheel-like offset change must survive the next frame.
    #[test]
    fn the_next_frame_does_not_undo_a_wheel_scroll() {
        let (_tmp, mut app) = thousand(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        let _ = warm(&mut app, &ctx, 0);
        run(&mut app, &ctx, &[egui::Key::End]);
        run(&mut app, &ctx, &[]);
        let settled = list_view(&app, &ctx, app.window_mgr.windows[0].window_id, 0);
        let last = entry_count(&app, 0) - 1;
        assert!(
            on_screen(&settled, row_h(&app), last),
            "End did not settle on row {last} (offset {})",
            settled.offset
        );
        let parked = (settled.offset - 160.0).max(0.0);
        assert!(
            settled.offset - parked > 100.0,
            "offset {} has no room to park a wheel scroll",
            settled.offset
        );
        let mut state = egui::scroll_area::State::load(&ctx, settled.id).expect("scroll state");
        state.offset.y = parked;
        state.store(&ctx, settled.id);
        run(&mut app, &ctx, &[]);
        let after = list_view(&app, &ctx, app.window_mgr.windows[0].window_id, 0);
        assert!(
            same_offset(after.offset, parked),
            "the next frame pulled the offset from {parked} back to {}",
            after.offset
        );
    }

    /// End in the active pane leaves the other pane's offset alone.
    #[test]
    fn scrolling_one_pane_leaves_the_other_pane() {
        let (_tmp, mut app) = thousand(PaneOrientation::HorizontalDual);
        let files = app.window_mgr.windows[0].panes[0]
            .active_tab()
            .current_dir
            .clone();
        app.window_mgr.windows[0].panes[1]
            .active_tab_mut()
            .navigate_to(files, false);
        let ctx = egui::Context::default();
        let _ = warm(&mut app, &ctx, 0);
        let window_id = app.window_mgr.windows[0].window_id;
        let other_before = list_view(&app, &ctx, window_id, 1).offset;
        run(&mut app, &ctx, &[egui::Key::End]);
        let active = list_view(&app, &ctx, window_id, 0);
        let last = entry_count(&app, 0) - 1;
        assert!(
            on_screen(&active, row_h(&app), last),
            "the active pane did not show row {last}"
        );
        let other_after = list_view(&app, &ctx, window_id, 1).offset;
        assert!(
            same_offset(other_before, other_after),
            "the other pane moved from {other_before} to {other_after}"
        );
    }

    /// A cursor move in one window does not change the other window's offset.
    #[test]
    fn scrolling_one_window_leaves_the_other_window() {
        let (_tmp, mut app) = thousand(PaneOrientation::SinglePane);
        app.open_window(0, None);
        let ctx = egui::Context::default();
        let _ = warm(&mut app, &ctx, 0);
        let first = app.window_mgr.windows[0].window_id;
        let second = app.window_mgr.windows[1].window_id;
        let other_before = list_view(&app, &ctx, second, 0).offset;
        shortcuts_only(&mut app, &ctx, 0, egui::Key::End);
        run(&mut app, &ctx, &[]);
        let active = list_view(&app, &ctx, first, 0);
        let last = entry_count(&app, 0) - 1;
        assert_eq!(selected(&app, 0), last);
        assert!(
            on_screen(&active, row_h(&app), last),
            "window {first} left row {last} outside (offset {})",
            active.offset
        );
        let other_after = list_view(&app, &ctx, second, 0).offset;
        assert_eq!(selected(&app, 1), 0, "the other window's cursor moved");
        assert!(
            same_offset(other_before, other_after),
            "window {second} moved from {other_before} to {other_after}"
        );
    }

    /// End is queued for the root, then the root closes before the list paints.
    /// The surviving window keeps its own offset.
    #[test]
    fn a_closed_roots_pending_scroll_does_not_move_the_survivor() {
        let (_tmp, mut app) = thousand(PaneOrientation::SinglePane);
        app.open_window(0, None);
        let ctx = egui::Context::default();
        let _ = warm(&mut app, &ctx, 0);
        let survivor = app.window_mgr.windows[1].window_id;
        let before = list_view(&app, &ctx, survivor, 0).offset;
        shortcuts_only(&mut app, &ctx, 0, egui::Key::End);
        run_closing(&mut app, &ctx, &[], &[egui::ViewportId::ROOT]);
        assert_eq!(app.window_mgr.windows[0].window_id, survivor);
        assert_eq!(selected(&app, 0), 0);
        let after = list_view(&app, &ctx, survivor, 0).offset;
        assert!(
            same_offset(before, after),
            "the survivor scrolled from {before} to {after} when the root closed"
        );
    }

    /// A scroll request for a tab is dropped once that tab is closed.
    /// The request is still waiting when the tab goes away, so the next frame's
    /// prune has to remove it. Rendering the pane does not: the closed tab is
    /// no longer the one on screen.
    #[test]
    fn closing_a_tab_drops_its_pending_scroll() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("files");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        let mut app = AiCommanderApp::with_config(dir.clone(), AppConfig::default());
        app.window_mgr.create_tab_in_window(0, 0, &dir, false);
        let window_id = app.window_mgr.windows[0].window_id;
        let closed_id = app.window_mgr.windows[0].panes[0].tabs[1].id;
        let key = (window_id, 0, closed_id);
        app.scroll_reveal.insert(key, 4);
        assert!(
            app.scroll_reveal.contains_key(&key),
            "the request was not stored"
        );
        assert!(
            app.window_mgr.windows[0].panes[0].close_tab(1).is_some(),
            "the second tab did not close"
        );
        let ctx = egui::Context::default();
        run(&mut app, &ctx, &[]);
        assert!(
            !app.scroll_reveal.contains_key(&key),
            "closed tab {closed_id} still has a scroll request"
        );
    }

    /// The list shrinks under a reveal that still names a high index.
    #[test]
    fn a_shrinking_filter_keeps_the_scroll_inside_the_list() {
        let (_tmp, mut app) = thousand(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        let _ = warm(&mut app, &ctx, 0);
        let entry = app.window_mgr.windows[0]
            .active_pane()
            .active_tab()
            .entries
            .iter()
            .find(|entry| !entry.is_dir)
            .cloned()
            .expect("a file");
        app.open_quick_look(&ctx, 0, &entry, false);
        app.preview.pending_cursor_delta = 900;
        run(&mut app, &ctx, &[]);
        assert!(selected(&app, 0) > 100, "the opener cursor did not jump");
        let window_id = app.window_mgr.windows[0].window_id;
        let before = list_view(&app, &ctx, window_id, 0);
        {
            let tab = app.window_mgr.windows[0].active_pane_mut().active_tab_mut();
            tab.filter_query = "0000".to_string();
            tab.refresh(false);
        }
        run(&mut app, &ctx, &[]);
        let len = entry_count(&app, 0);
        assert!(len < 10, "the filter left {len} rows");
        assert!(selected(&app, 0) < len);
        let offset = egui::scroll_area::State::load(&ctx, before.id)
            .map(|state| state.offset.y)
            .expect("scroll state after the filter");
        let content = len as f32 * row_h(&app);
        let max_offset = (content - before.height).max(0.0);
        assert!(
            offset <= max_offset + 1.0,
            "offset {offset} is past the short list's max {max_offset}"
        );
    }

    /// No rows: movement keys do not panic and do not invent a selection.
    #[test]
    fn an_empty_list_accepts_movement_keys() {
        let (_tmp, mut app) = thousand(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        let _ = warm(&mut app, &ctx, 0);
        {
            let tab = app.window_mgr.windows[0].active_pane_mut().active_tab_mut();
            tab.entries.clear();
            tab.selected_idx = 0;
        }
        for key in [
            egui::Key::End,
            egui::Key::Home,
            egui::Key::ArrowDown,
            egui::Key::ArrowUp,
            egui::Key::PageDown,
            egui::Key::PageUp,
            egui::Key::Insert,
        ] {
            run(&mut app, &ctx, &[key]);
            assert!(
                app.window_mgr.windows[0]
                    .active_pane()
                    .active_tab()
                    .entries
                    .is_empty(),
                "{key:?} refilled the list"
            );
            assert_eq!(selected(&app, 0), 0, "{key:?} moved an empty list");
        }
    }

    /// A row taller than the viewport still has to meet it after End,
    /// and PageDown still moves by the visible count rather than 12.
    #[test]
    fn a_row_taller_than_the_viewport_still_comes_into_view() {
        let (_tmp, mut app) = thousand(PaneOrientation::SinglePane);
        app.config.theme.row_height = 800.0;
        let ctx = egui::Context::default();
        let before = warm(&mut app, &ctx, 0);
        let visible = rows_on_screen(&before, row_h(&app), entry_count(&app, 0));
        assert!(
            visible >= 1 && visible != 12,
            "a tall row still produced a page of {visible}"
        );
        assert!(
            before.height < row_h(&app),
            "the viewport is taller than one row"
        );
        run(&mut app, &ctx, &[egui::Key::PageDown]);
        assert_eq!(
            selected(&app, 0),
            visible,
            "PageDown moved by {} with {visible} tall rows on screen",
            selected(&app, 0)
        );
        run(&mut app, &ctx, &[egui::Key::End]);
        let after = list_view(&app, &ctx, app.window_mgr.windows[0].window_id, 0);
        let last = entry_count(&app, 0) - 1;
        assert_eq!(selected(&app, 0), last);
        assert!(
            on_screen(&after, row_h(&app), last),
            "End left the tall last row outside (offset {}, height {})",
            after.offset,
            after.height
        );
    }

    /// A focused path field owns the keyboard, so End does not move the list.
    #[test]
    fn editing_the_path_blocks_end() {
        let (_tmp, mut app) = thousand(PaneOrientation::SinglePane);
        app.config.layout.show_breadcrumbs = false;
        let ctx = egui::Context::default();
        let before = warm(&mut app, &ctx, 0);
        let window_id = app.window_mgr.windows[0].window_id;
        let field = egui::Id::new(("aifm-path-edit", window_id, 0)).with("field");
        ctx.memory_mut(|memory| memory.request_focus(field));
        run(&mut app, &ctx, &[egui::Key::End]);
        let after = list_view(&app, &ctx, window_id, 0);
        assert_eq!(
            selected(&app, 0),
            0,
            "End moved the cursor out of the path field"
        );
        assert!(
            same_offset(before.offset, after.offset),
            "End scrolled while the path field was focused"
        );
    }

    /// An open dialog blocks file-list keys.
    #[test]
    fn an_open_dialog_blocks_end() {
        let (_tmp, mut app) = thousand(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        let before = warm(&mut app, &ctx, 0);
        let dialog = super::selection_delete_dialog(&app, Vec::new());
        app.modal = dialog;
        run(&mut app, &ctx, &[egui::Key::End]);
        assert!(matches!(app.modal, ModalDialog::ConfirmDelete { .. }));
        assert_eq!(selected(&app, 0), 0);
        let id = before.id;
        let offset = egui::scroll_area::State::load(&ctx, id)
            .map(|state| state.offset.y)
            .expect("scroll state");
        assert!(
            same_offset(before.offset, offset),
            "End scrolled under a dialog ({before_offset} -> {offset})",
            before_offset = before.offset
        );
    }

    /// Arrow keys in Quick Look change the opener's cursor and scroll that list.
    #[test]
    fn quick_look_moves_scroll_the_opener_list() {
        let (_tmp, mut app) = thousand(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        let _ = warm(&mut app, &ctx, 0);
        let entry = app.window_mgr.windows[0]
            .active_pane()
            .active_tab()
            .entries
            .iter()
            .find(|entry| !entry.is_dir)
            .cloned()
            .expect("a file");
        app.open_quick_look(&ctx, 0, &entry, false);
        app.preview.pending_cursor_delta = 500;
        // The move is applied after the list paints, so the scroll lands next frame.
        run(&mut app, &ctx, &[]);
        assert_eq!(selected(&app, 0), 500);
        run(&mut app, &ctx, &[]);
        let view = list_view(&app, &ctx, app.window_mgr.windows[0].window_id, 0);
        assert_eq!(app.preview.pending_cursor_delta, 0);
        assert!(
            on_screen(&view, row_h(&app), 500),
            "Quick Look left row 500 outside (offset {}, height {})",
            view.offset,
            view.height
        );
    }

    /// Insert steps onto the first row below the viewport and brings it in.
    #[test]
    fn insert_brings_the_next_row_into_view() {
        let (_tmp, mut app) = thousand(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        let before = warm(&mut app, &ctx, 0);
        let hidden = (0..entry_count(&app, 0))
            .find(|&index| !on_screen(&before, row_h(&app), index))
            .expect("every row fit");
        assert!(hidden > 0);
        app.window_mgr.windows[0]
            .active_pane_mut()
            .active_tab_mut()
            .selected_idx = hidden - 1;
        run(&mut app, &ctx, &[egui::Key::Insert]);
        let after = list_view(&app, &ctx, app.window_mgr.windows[0].window_id, 0);
        assert_eq!(selected(&app, 0), hidden);
        assert!(
            on_screen(&after, row_h(&app), hidden),
            "Insert left row {hidden} outside (offset {}, height {})",
            after.offset,
            after.height
        );
    }

    /// Left and right change the active pane and leave both offsets alone.
    #[test]
    fn switching_panes_does_not_change_scroll_offsets() {
        let (_tmp, mut app) = thousand(PaneOrientation::HorizontalDual);
        let files = app.window_mgr.windows[0].panes[0]
            .active_tab()
            .current_dir
            .clone();
        app.window_mgr.windows[0].panes[1]
            .active_tab_mut()
            .navigate_to(files, false);
        let ctx = egui::Context::default();
        let _ = warm(&mut app, &ctx, 0);
        let window_id = app.window_mgr.windows[0].window_id;
        let left = list_view(&app, &ctx, window_id, 0).offset;
        let right = list_view(&app, &ctx, window_id, 1).offset;
        run(&mut app, &ctx, &[egui::Key::ArrowRight]);
        assert_eq!(app.window_mgr.windows[0].active_pane, 1);
        assert!(same_offset(
            left,
            list_view(&app, &ctx, window_id, 0).offset
        ));
        assert!(same_offset(
            right,
            list_view(&app, &ctx, window_id, 1).offset
        ));
        run(&mut app, &ctx, &[egui::Key::ArrowLeft]);
        assert_eq!(app.window_mgr.windows[0].active_pane, 0);
        assert!(same_offset(
            left,
            list_view(&app, &ctx, window_id, 0).offset
        ));
        assert!(same_offset(
            right,
            list_view(&app, &ctx, window_id, 1).offset
        ));
    }

    /// Sorting replaces the order, not the scroll id, and the cursor stays in range.
    #[test]
    fn changing_sort_keeps_the_cursor_inside_the_list() {
        let (_tmp, mut app) = thousand(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        let _ = warm(&mut app, &ctx, 0);
        app.window_mgr.windows[0]
            .active_pane_mut()
            .active_tab_mut()
            .toggle_sort(SortColumn::Size, false);
        run(&mut app, &ctx, &[]);
        let len = entry_count(&app, 0);
        assert!(selected(&app, 0) < len);
        let _ = list_view(&app, &ctx, app.window_mgr.windows[0].window_id, 0);
    }
}

/// Explorer selection: `marked_paths` is the highlight and the action target.
///
/// The cursor (`selected_idx`) is the focus. A plain arrow or click selects only
/// the landed file. Shift extends from the anchor. Ctrl+arrow moves the focus
/// and leaves the selection. Left and right still change the pane.
#[cfg(test)]
mod range_selection_tests {
    use super::{pane_scroll_salt, AiCommanderApp, ModalDialog};
    use crate::config::{AppConfig, PaneOrientation};
    use crate::fs_engine::SortColumn;
    use eframe::egui;

    const SCREEN: egui::Vec2 = egui::vec2(1200.0, 800.0);

    fn shift() -> egui::Modifiers {
        egui::Modifiers::SHIFT
    }

    fn primary() -> egui::Modifiers {
        egui::Modifiers {
            ctrl: true,
            command: true,
            ..egui::Modifiers::NONE
        }
    }

    fn primary_shift() -> egui::Modifiers {
        egui::Modifiers {
            shift: true,
            ..primary()
        }
    }

    fn sample(panes: PaneOrientation) -> (tempfile::TempDir, AiCommanderApp) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("files");
        std::fs::create_dir(&dir).unwrap();
        // Sizes are not name order, so a size sort moves the anchor's row.
        for (name, size) in [
            ("a.txt", 30usize),
            ("b.txt", 10),
            ("c.txt", 20),
            ("d.txt", 40),
            ("e.txt", 50),
        ] {
            std::fs::write(dir.join(name), vec![b'x'; size]).unwrap();
        }
        let mut cfg = AppConfig::default();
        cfg.theme.row_height = 30.0;
        cfg.layout.pane_orientation = panes;
        cfg.layout.show_nav_sidebar = false;
        cfg.layout.show_preview_pane = false;
        cfg.layout.show_function_key_bar = false;
        let app = AiCommanderApp::with_config(dir, cfg);
        (tmp, app)
    }

    fn many(count: usize) -> (tempfile::TempDir, AiCommanderApp) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("files");
        std::fs::create_dir(&dir).unwrap();
        for i in 0..count {
            std::fs::write(dir.join(format!("{i:04}.txt")), b"x").unwrap();
        }
        let mut cfg = AppConfig::default();
        cfg.theme.row_height = 30.0;
        cfg.layout.pane_orientation = PaneOrientation::SinglePane;
        cfg.layout.show_nav_sidebar = false;
        cfg.layout.show_preview_pane = false;
        cfg.layout.show_function_key_bar = false;
        let app = AiCommanderApp::with_config(dir, cfg);
        (tmp, app)
    }

    fn run(app: &mut AiCommanderApp, ctx: &egui::Context) {
        press(app, ctx, None, egui::Modifiers::NONE, false);
    }

    fn press(
        app: &mut AiCommanderApp,
        ctx: &egui::Context,
        key: Option<egui::Key>,
        modifiers: egui::Modifiers,
        repeat: bool,
    ) {
        let events = key
            .map(|key| egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat,
                modifiers,
            })
            .into_iter()
            .collect();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
            predicted_dt: 1.0 / 60.0,
            modifiers,
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.frame(ctx));
    }

    fn warm(app: &mut AiCommanderApp, ctx: &egui::Context) {
        for _ in 0..4 {
            run(app, ctx);
        }
    }

    fn tab(app: &AiCommanderApp, win: usize, pane: usize) -> &crate::tabs_windows::TabState {
        app.window_mgr.windows[win].panes[pane].active_tab()
    }

    fn tab_mut(
        app: &mut AiCommanderApp,
        win: usize,
        pane: usize,
    ) -> &mut crate::tabs_windows::TabState {
        app.window_mgr.windows[win].panes[pane].active_tab_mut()
    }

    fn names(app: &AiCommanderApp, win: usize, pane: usize) -> Vec<String> {
        tab(app, win, pane)
            .entries
            .iter()
            .map(|entry| entry.name.clone())
            .collect()
    }

    fn marked(app: &AiCommanderApp, win: usize, pane: usize) -> Vec<String> {
        let tab = tab(app, win, pane);
        tab.entries
            .iter()
            .filter(|entry| tab.marked_paths.contains(&entry.path))
            .map(|entry| entry.name.clone())
            .collect()
    }

    fn cursor(app: &AiCommanderApp, win: usize, pane: usize) -> String {
        tab(app, win, pane)
            .selected_entry()
            .map(|entry| entry.name.clone())
            .unwrap_or_default()
    }

    fn row_h(app: &AiCommanderApp) -> f32 {
        app.config.theme.row_height.max(20.0)
    }

    struct ListView {
        offset: f32,
        height: f32,
    }

    fn list_view(app: &AiCommanderApp, ctx: &egui::Context, win: usize, pane: usize) -> ListView {
        let window_id = app.window_mgr.windows[win].window_id;
        let total = app.window_mgr.windows[win].panes[pane]
            .active_tab()
            .entries
            .len();
        let viewports = [
            egui::ViewportId::ROOT,
            AiCommanderApp::secondary_viewport(window_id),
        ];
        let mut ready = Vec::new();
        for viewport in viewports {
            for children in 2..7 {
                let mut id = egui::Id::new((viewport, "central_panel"));
                for _ in 0..children {
                    id = id.with(egui::Id::new("child"));
                }
                id = id.with(egui::Id::new(pane_scroll_salt(window_id, pane)));
                let Some(state) = egui::scroll_area::State::load(ctx, id) else {
                    continue;
                };
                let Some(height) = ctx.viewport_for(viewport, |state| {
                    state
                        .prev_pass
                        .widgets
                        .get(id.with(1usize))
                        .map(|widget| widget.rect.height())
                }) else {
                    continue;
                };
                if height > 1.0 {
                    ready.push(ListView {
                        offset: state.offset.y,
                        height,
                    });
                }
            }
        }
        assert_eq!(
            ready.len(),
            1,
            "expected one list for window {window_id} pane {pane}, found {} (rows {total})",
            ready.len()
        );
        ready.remove(0)
    }

    fn on_screen(view: &ListView, row_h: f32, index: usize) -> bool {
        let top = index as f32 * row_h;
        let bottom = top + row_h;
        top < view.offset + view.height && bottom > view.offset
    }

    fn rows_on_screen(view: &ListView, row_h: f32, total: usize) -> usize {
        (0..total)
            .filter(|&index| on_screen(view, row_h, index))
            .count()
    }

    fn tree(app: &mut AiCommanderApp, ctx: &egui::Context) -> egui::accesskit::TreeUpdate {
        ctx.enable_accesskit();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
            predicted_dt: 1.0 / 60.0,
            ..Default::default()
        };
        ctx.run(input, |ctx| app.frame(ctx))
            .platform_output
            .accesskit_update
            .expect("AccessKit is on")
    }

    fn centers(
        update: &egui::accesskit::TreeUpdate,
        name: &str,
        role: egui::accesskit::Role,
    ) -> Vec<egui::Pos2> {
        update
            .nodes
            .iter()
            .filter_map(|(_, node)| {
                if node.role() != role || node.name() != Some(name) {
                    return None;
                }
                let bounds = node.bounds()?;
                Some(egui::pos2(
                    ((bounds.x0 + bounds.x1) / 2.0) as f32,
                    ((bounds.y0 + bounds.y1) / 2.0) as f32,
                ))
            })
            .collect()
    }

    fn click_at(
        app: &mut AiCommanderApp,
        ctx: &egui::Context,
        at: egui::Pos2,
        modifiers: egui::Modifiers,
    ) {
        pointer_click(app, ctx, at, egui::PointerButton::Primary, modifiers);
    }

    fn pointer_click(
        app: &mut AiCommanderApp,
        ctx: &egui::Context,
        at: egui::Pos2,
        button: egui::PointerButton,
        modifiers: egui::Modifiers,
    ) {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button,
            pressed,
            modifiers,
        };
        // The gap before the press is longer than egui's double-click window, so a
        // later click on another row is not a double-click that opens Quick Look.
        let mut time = ctx.input(|input| input.time);
        for (step, event) in [egui::Event::PointerMoved(at), button(true), button(false)]
            .into_iter()
            .enumerate()
        {
            time += if step == 0 { 0.5 } else { 0.05 };
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
                time: Some(time),
                predicted_dt: 1.0 / 60.0,
                modifiers,
                events: vec![event],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| app.frame(ctx));
        }
    }

    fn click_named(
        app: &mut AiCommanderApp,
        ctx: &egui::Context,
        name: &str,
        role: egui::accesskit::Role,
        modifiers: egui::Modifiers,
    ) {
        let update = tree(app, ctx);
        let mut at = centers(&update, name, role);
        assert!(!at.is_empty(), "no {role:?} named {name}");
        at.sort_by(|left, right| left.x.total_cmp(&right.x));
        click_at(app, ctx, at[0], modifiers);
    }

    fn click_row(
        app: &mut AiCommanderApp,
        ctx: &egui::Context,
        name: &str,
        modifiers: egui::Modifiers,
    ) {
        click_named(app, ctx, name, egui::accesskit::Role::Button, modifiers);
    }

    /// Repeated Shift+Down then Shift+Up matches the span a full recompute would mark.
    #[test]
    fn repeated_shift_down_then_up_matches_the_shorter_span() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::ArrowDown),
            egui::Modifiers::NONE,
            false,
        );
        for _ in 0..3 {
            press(&mut app, &ctx, Some(egui::Key::ArrowDown), shift(), false);
        }
        assert_eq!(marked(&app, 0, 0), ["a.txt", "b.txt", "c.txt", "d.txt"]);
        press(&mut app, &ctx, Some(egui::Key::ArrowUp), shift(), false);
        assert_eq!(marked(&app, 0, 0), ["a.txt", "b.txt", "c.txt"]);
        press(&mut app, &ctx, Some(egui::Key::ArrowUp), shift(), false);
        press(&mut app, &ctx, Some(egui::Key::ArrowUp), shift(), false);
        assert_eq!(cursor(&app, 0, 0), "a.txt");
        assert_eq!(marked(&app, 0, 0), ["a.txt"]);
        {
            let tab = tab_mut(&mut app, 0, 0);
            tab.clear_selection();
            tab.selected_idx = tab
                .entries
                .iter()
                .position(|entry| entry.name == "c.txt")
                .unwrap();
        }
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), shift(), false);
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), shift(), false);
        assert_eq!(marked(&app, 0, 0), ["c.txt", "d.txt", "e.txt"]);
        for _ in 0..4 {
            press(&mut app, &ctx, Some(egui::Key::ArrowUp), shift(), false);
        }
        assert_eq!(cursor(&app, 0, 0), "a.txt");
        assert_eq!(
            marked(&app, 0, 0),
            ["a.txt", "b.txt", "c.txt"],
            "walking back across the anchor keeps the same span"
        );
    }

    /// Shift+Down from the first file marks forward and leaves `..` out.
    #[test]
    fn shift_down_selects_forward_from_the_anchor() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        assert_eq!(
            names(&app, 0, 0),
            ["..", "a.txt", "b.txt", "c.txt", "d.txt", "e.txt"]
        );
        press(
            &mut app,
            &ctx,
            Some(egui::Key::ArrowDown),
            egui::Modifiers::NONE,
            false,
        );
        assert_eq!(cursor(&app, 0, 0), "a.txt");
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), shift(), false);
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), shift(), false);
        assert_eq!(cursor(&app, 0, 0), "c.txt");
        assert_eq!(marked(&app, 0, 0), ["a.txt", "b.txt", "c.txt"]);
        press(&mut app, &ctx, Some(egui::Key::Delete), shift(), false);
        match &app.modal {
            ModalDialog::ConfirmDelete { targets, .. } => {
                let got: Vec<_> = targets
                    .iter()
                    .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
                    .collect();
                assert_eq!(got, ["a.txt", "b.txt", "c.txt"]);
            }
            other => panic!("delete did not use the range: {other:?}"),
        }
    }

    /// Shift+Up grows back toward the anchor instead of only the last step.
    #[test]
    fn shift_up_selects_backward_from_the_anchor() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::End),
            egui::Modifiers::NONE,
            false,
        );
        assert_eq!(cursor(&app, 0, 0), "e.txt");
        press(&mut app, &ctx, Some(egui::Key::ArrowUp), shift(), false);
        press(&mut app, &ctx, Some(egui::Key::ArrowUp), shift(), false);
        assert_eq!(cursor(&app, 0, 0), "c.txt");
        assert_eq!(marked(&app, 0, 0), ["c.txt", "d.txt", "e.txt"]);
    }

    /// With no anchor, Shift starts at the cursor, not at the first row.
    #[test]
    fn shift_without_an_anchor_starts_at_the_cursor() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        for _ in 0..3 {
            press(
                &mut app,
                &ctx,
                Some(egui::Key::ArrowDown),
                egui::Modifiers::NONE,
                false,
            );
        }
        assert_eq!(cursor(&app, 0, 0), "c.txt");
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), shift(), false);
        assert_eq!(cursor(&app, 0, 0), "d.txt");
        assert_eq!(
            marked(&app, 0, 0),
            ["c.txt", "d.txt"],
            "a missing anchor must not mark from the top of the list"
        );
    }

    /// Repeated Shift+Down, including a key-repeat event, keeps the first anchor.
    #[test]
    fn repeated_shift_down_extends_one_range() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::ArrowDown),
            egui::Modifiers::NONE,
            false,
        );
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), shift(), false);
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), shift(), true);
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), shift(), true);
        assert_eq!(cursor(&app, 0, 0), "d.txt");
        assert_eq!(marked(&app, 0, 0), ["a.txt", "b.txt", "c.txt", "d.txt"]);
    }

    /// Shift+click forward and backward uses display order and skips `..`.
    #[test]
    fn shift_click_selects_forward_and_backward() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        click_row(&mut app, &ctx, "a.txt", egui::Modifiers::NONE);
        click_row(&mut app, &ctx, "d.txt", shift());
        assert_eq!(cursor(&app, 0, 0), "d.txt");
        assert_eq!(marked(&app, 0, 0), ["a.txt", "b.txt", "c.txt", "d.txt"]);
        click_row(&mut app, &ctx, "b.txt", shift());
        assert_eq!(cursor(&app, 0, 0), "b.txt");
        assert_eq!(marked(&app, 0, 0), ["a.txt", "b.txt"]);
        click_row(&mut app, &ctx, "상위 폴더", shift());
        assert_eq!(cursor(&app, 0, 0), "..");
        assert_eq!(
            marked(&app, 0, 0),
            ["a.txt"],
            "the parent row is inside the span and must stay unmarked"
        );
    }

    /// Ctrl+Shift+Down uses the keyboard path and keeps marks outside the span.
    #[test]
    fn ctrl_shift_down_adds_to_marks_outside_the_span() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        {
            let tab = tab_mut(&mut app, 0, 0);
            let anchor = tab
                .entries
                .iter()
                .find(|entry| entry.name == "c.txt")
                .unwrap()
                .path
                .clone();
            let outside = tab
                .entries
                .iter()
                .find(|entry| entry.name == "a.txt")
                .unwrap()
                .path
                .clone();
            tab.selected_idx = tab
                .entries
                .iter()
                .position(|entry| entry.name == "c.txt")
                .unwrap();
            tab.selection_anchor = Some(anchor.clone());
            tab.marked_paths.insert(anchor);
            tab.marked_paths.insert(outside);
        }
        press(
            &mut app,
            &ctx,
            Some(egui::Key::ArrowDown),
            primary_shift(),
            false,
        );
        assert_eq!(cursor(&app, 0, 0), "d.txt");
        assert_eq!(marked(&app, 0, 0), ["a.txt", "c.txt", "d.txt"]);
        assert_eq!(anchor_name(&app, 0, 0).as_deref(), Some("c.txt"));
    }

    /// Ctrl+Shift+click adds the span and keeps marks outside it.
    #[test]
    fn ctrl_shift_click_adds_a_range_to_existing_marks() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        click_row(&mut app, &ctx, "a.txt", primary());
        click_row(&mut app, &ctx, "c.txt", primary());
        assert_eq!(marked(&app, 0, 0), ["a.txt", "c.txt"]);
        click_row(&mut app, &ctx, "e.txt", primary_shift());
        assert_eq!(cursor(&app, 0, 0), "e.txt");
        assert_eq!(
            marked(&app, 0, 0),
            ["a.txt", "c.txt", "d.txt", "e.txt"],
            "a.txt stays, and the added span runs from the last toggle (c) through e"
        );
    }

    fn anchor_name(app: &AiCommanderApp, win: usize, pane: usize) -> Option<String> {
        let tab = tab(app, win, pane);
        tab.selection_anchor.as_ref().map(|path| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string())
        })
    }

    /// A plain click drops every mark, selects that file, and moves the anchor there.
    /// `..` clears the selection because it is not a file.
    #[test]
    fn a_plain_click_selects_only_that_file_and_moves_the_anchor() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        {
            let tab = tab_mut(&mut app, 0, 0);
            let keep: Vec<_> = tab
                .entries
                .iter()
                .filter(|entry| entry.name == "a.txt" || entry.name == "c.txt")
                .map(|entry| entry.path.clone())
                .collect();
            let anchor = keep
                .iter()
                .find(|path| path.file_name().and_then(|name| name.to_str()) == Some("a.txt"));
            tab.selection_anchor = anchor.cloned();
            for path in keep {
                tab.marked_paths.insert(path);
            }
        }
        assert_eq!(marked(&app, 0, 0), ["a.txt", "c.txt"]);
        click_row(&mut app, &ctx, "e.txt", egui::Modifiers::NONE);
        assert_eq!(cursor(&app, 0, 0), "e.txt");
        assert_eq!(marked(&app, 0, 0), ["e.txt"]);
        assert_eq!(anchor_name(&app, 0, 0).as_deref(), Some("e.txt"));
        click_row(&mut app, &ctx, "상위 폴더", egui::Modifiers::NONE);
        assert_eq!(cursor(&app, 0, 0), "..");
        assert!(marked(&app, 0, 0).is_empty());
        assert_eq!(anchor_name(&app, 0, 0), None);
    }

    /// Select-all keeps the anchor on the cursor when that file is part of the selection.
    /// From `..`, the anchor is the first real file.
    #[test]
    fn select_all_anchors_the_cursor_or_the_first_file() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        {
            let tab = tab_mut(&mut app, 0, 0);
            tab.selected_idx = tab
                .entries
                .iter()
                .position(|entry| entry.name == "c.txt")
                .unwrap();
            tab.select_all_files();
        }
        assert_eq!(
            marked(&app, 0, 0),
            ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"]
        );
        assert_eq!(anchor_name(&app, 0, 0).as_deref(), Some("c.txt"));
        {
            let tab = tab_mut(&mut app, 0, 0);
            tab.clear_selection();
            tab.selected_idx = 0;
            tab.select_all_files();
        }
        assert_eq!(anchor_name(&app, 0, 0).as_deref(), Some("a.txt"));
        assert!(!marked(&app, 0, 0).iter().any(|name| name == ".."));
    }

    /// Invert keeps the anchor on the cursor when that file is still marked.
    /// Otherwise the anchor becomes the first file that is marked.
    #[test]
    fn invert_moves_the_anchor_onto_a_file_that_stays_marked() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        {
            let tab = tab_mut(&mut app, 0, 0);
            tab.selected_idx = tab
                .entries
                .iter()
                .position(|entry| entry.name == "c.txt")
                .unwrap();
            tab.invert_selection();
        }
        assert_eq!(anchor_name(&app, 0, 0).as_deref(), Some("c.txt"));
        assert!(marked(&app, 0, 0).contains(&"c.txt".to_string()));
        {
            let tab = tab_mut(&mut app, 0, 0);
            tab.clear_selection();
            for name in ["a.txt", "c.txt"] {
                let path = tab
                    .entries
                    .iter()
                    .find(|entry| entry.name == name)
                    .unwrap()
                    .path
                    .clone();
                tab.marked_paths.insert(path);
            }
            tab.selected_idx = tab
                .entries
                .iter()
                .position(|entry| entry.name == "a.txt")
                .unwrap();
            tab.selection_anchor = Some(tab.entries[tab.selected_idx].path.clone());
            tab.invert_selection();
        }
        assert_eq!(marked(&app, 0, 0), ["b.txt", "d.txt", "e.txt"]);
        assert_eq!(anchor_name(&app, 0, 0).as_deref(), Some("b.txt"));
        {
            let tab = tab_mut(&mut app, 0, 0);
            tab.clear_selection();
        }
        assert!(marked(&app, 0, 0).is_empty());
        assert_eq!(anchor_name(&app, 0, 0), None);
    }

    /// Marks made by hand still drive file actions in display order.
    #[test]
    fn actionable_paths_keep_display_order_for_file_actions() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        {
            let tab = tab_mut(&mut app, 0, 0);
            let late = tab
                .entries
                .iter()
                .find(|entry| entry.name == "e.txt")
                .unwrap()
                .path
                .clone();
            let early = tab
                .entries
                .iter()
                .find(|entry| entry.name == "b.txt")
                .unwrap()
                .path
                .clone();
            tab.marked_paths.insert(late);
            tab.marked_paths.insert(early);
            let got: Vec<_> = tab
                .actionable_paths()
                .iter()
                .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
                .collect();
            assert_eq!(got, ["b.txt", "e.txt"]);
        }
        press(&mut app, &ctx, Some(egui::Key::Delete), shift(), false);
        match &app.modal {
            ModalDialog::ConfirmDelete { targets, .. } => {
                let got: Vec<_> = targets
                    .iter()
                    .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
                    .collect();
                assert_eq!(got, ["b.txt", "e.txt"]);
            }
            other => panic!("delete targets changed: {other:?}"),
        }
        app.modal = ModalDialog::None;
        {
            let tab = tab_mut(&mut app, 0, 0);
            tab.marked_paths.clear();
            tab.selected_idx = tab
                .entries
                .iter()
                .position(|entry| entry.name == "c.txt")
                .unwrap();
            assert!(
                tab.actionable_paths().is_empty(),
                "a focused file that is not selected is not a target"
            );
            tab.selected_idx = 0;
            assert!(
                tab.actionable_paths().is_empty(),
                "ParentDir is not a file action"
            );
        }
    }

    /// Insert toggles the focused file and steps down. That file is the anchor
    /// the next Shift uses. Ctrl+Down moves the focus without selecting.
    #[test]
    fn insert_toggles_the_focused_file_and_arms_the_anchor() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), primary(), false);
        assert_eq!(cursor(&app, 0, 0), "a.txt");
        assert!(marked(&app, 0, 0).is_empty());
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Insert),
            egui::Modifiers::NONE,
            false,
        );
        assert_eq!(marked(&app, 0, 0), ["a.txt"]);
        assert_eq!(cursor(&app, 0, 0), "b.txt");
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), shift(), false);
        assert_eq!(cursor(&app, 0, 0), "c.txt");
        assert_eq!(marked(&app, 0, 0), ["a.txt", "b.txt", "c.txt"]);
    }

    /// Click A, arrow to B: delete asks for B only.
    /// The old model kept A's mark, so F8/Delete removed A.
    #[test]
    fn an_arrow_replaces_the_mark_so_delete_follows_the_cursor() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        click_row(&mut app, &ctx, "a.txt", egui::Modifiers::NONE);
        assert_eq!(marked(&app, 0, 0), ["a.txt"]);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::ArrowDown),
            egui::Modifiers::NONE,
            false,
        );
        assert_eq!(cursor(&app, 0, 0), "b.txt");
        assert_eq!(marked(&app, 0, 0), ["b.txt"]);
        press(&mut app, &ctx, Some(egui::Key::Delete), shift(), false);
        match &app.modal {
            ModalDialog::ConfirmDelete { targets, .. } => {
                let got: Vec<_> = targets
                    .iter()
                    .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
                    .collect();
                assert_eq!(got, ["b.txt"]);
            }
            other => panic!("delete did not follow the arrow: {other:?}"),
        }
    }

    /// Ctrl+arrow keeps the selection, Ctrl+Space toggles the focus, Ctrl+A
    /// selects every file except `..`.
    #[test]
    fn ctrl_arrow_space_and_a_follow_the_explorer_selection() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), primary(), false);
        press(&mut app, &ctx, Some(egui::Key::Space), primary(), false);
        assert_eq!(cursor(&app, 0, 0), "a.txt");
        assert_eq!(marked(&app, 0, 0), ["a.txt"]);
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), primary(), false);
        assert_eq!(cursor(&app, 0, 0), "b.txt");
        assert_eq!(marked(&app, 0, 0), ["a.txt"]);
        press(&mut app, &ctx, Some(egui::Key::Space), primary(), false);
        assert_eq!(marked(&app, 0, 0), ["a.txt", "b.txt"]);
        assert_eq!(cursor(&app, 0, 0), "b.txt");
        press(&mut app, &ctx, Some(egui::Key::A), primary(), false);
        assert_eq!(
            marked(&app, 0, 0),
            ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"]
        );
    }

    /// The anchor is the path, so a size sort rebuilds the span in the new order.
    #[test]
    fn sorting_keeps_a_living_anchor_and_uses_display_order() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::ArrowDown),
            egui::Modifiers::NONE,
            false,
        );
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), shift(), false);
        assert_eq!(marked(&app, 0, 0), ["a.txt", "b.txt"]);
        app.window_mgr.windows[0]
            .active_pane_mut()
            .active_tab_mut()
            .toggle_sort(SortColumn::Size, false);
        assert_eq!(
            names(&app, 0, 0),
            ["..", "b.txt", "c.txt", "a.txt", "d.txt", "e.txt"]
        );
        press(&mut app, &ctx, Some(egui::Key::Home), shift(), false);
        assert_eq!(
            marked(&app, 0, 0),
            ["b.txt", "c.txt", "a.txt"],
            "the span follows a.txt in the new order, not its old index"
        );
        assert!(!marked(&app, 0, 0).iter().any(|name| name == ".."));
    }

    /// Hiding the anchor drops it, and bringing the file back does not restore it.
    #[test]
    fn a_filter_that_hides_the_anchor_clears_it() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::ArrowDown),
            egui::Modifiers::NONE,
            false,
        );
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), shift(), false);
        assert_eq!(marked(&app, 0, 0), ["a.txt", "b.txt"]);
        {
            let tab = tab_mut(&mut app, 0, 0);
            tab.filter_query = "e".to_string();
            tab.refresh(false);
        }
        assert_eq!(names(&app, 0, 0), ["..", "e.txt"]);
        {
            let tab = tab_mut(&mut app, 0, 0);
            tab.filter_query.clear();
            tab.refresh(false);
        }
        assert_eq!(names(&app, 0, 0)[1], "a.txt");
        click_row(&mut app, &ctx, "e.txt", egui::Modifiers::NONE);
        click_row(&mut app, &ctx, "e.txt", shift());
        assert_eq!(
            marked(&app, 0, 0),
            ["e.txt"],
            "the anchor must not come back with the file"
        );
    }

    /// Deleting the anchor file and recreating it does not revive the anchor.
    #[test]
    fn a_refresh_that_drops_the_anchor_file_clears_it() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::ArrowDown),
            egui::Modifiers::NONE,
            false,
        );
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), shift(), false);
        let file = tmp.path().join("files").join("a.txt");
        std::fs::remove_file(&file).unwrap();
        tab_mut(&mut app, 0, 0).refresh(false);
        assert!(!names(&app, 0, 0).iter().any(|name| name == "a.txt"));
        std::fs::write(&file, b"back").unwrap();
        tab_mut(&mut app, 0, 0).refresh(false);
        assert!(names(&app, 0, 0).iter().any(|name| name == "a.txt"));
        click_row(&mut app, &ctx, "e.txt", egui::Modifiers::NONE);
        click_row(&mut app, &ctx, "e.txt", shift());
        assert_eq!(marked(&app, 0, 0), ["e.txt"]);
    }

    fn stored_mark_names(app: &AiCommanderApp, win: usize, pane: usize) -> Vec<String> {
        let mut names: Vec<_> = tab(app, win, pane)
            .marked_paths
            .iter()
            .map(|path| {
                path.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string())
            })
            .collect();
        names.sort();
        names
    }

    /// A filter removes marks for paths that are no longer on screen.
    /// Clearing the filter does not bring those marks back.
    #[test]
    fn a_filter_drops_marks_for_files_that_leave_the_list() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        {
            let tab = tab_mut(&mut app, 0, 0);
            let keep: Vec<_> = tab
                .entries
                .iter()
                .filter(|entry| entry.name == "a.txt" || entry.name == "c.txt")
                .map(|entry| entry.path.clone())
                .collect();
            for path in keep {
                tab.marked_paths.insert(path);
            }
        }
        {
            let tab = tab_mut(&mut app, 0, 0);
            tab.filter_query = "e".to_string();
            tab.refresh(false);
        }
        assert_eq!(
            stored_mark_names(&app, 0, 0),
            Vec::<String>::new(),
            "hidden files must leave marked_paths"
        );
        {
            let tab = tab_mut(&mut app, 0, 0);
            tab.filter_query.clear();
            tab.refresh(false);
            tab.selected_idx = tab
                .entries
                .iter()
                .position(|entry| entry.name == "b.txt")
                .unwrap();
        }
        assert!(
            !stored_mark_names(&app, 0, 0)
                .iter()
                .any(|name| name == "a.txt"),
            "a.txt was marked again after the filter cleared"
        );
        assert!(
            tab(&app, 0, 0).actionable_paths().is_empty(),
            "the cursor on b.txt is not a selection"
        );
        press(&mut app, &ctx, Some(egui::Key::Delete), shift(), false);
        assert!(
            matches!(app.modal, ModalDialog::None),
            "delete used the unselected cursor: {:?}",
            app.modal
        );
    }

    /// Refresh drops a deleted file's mark, and recreating that name does not select it.
    #[test]
    fn a_refresh_drops_marks_for_a_file_that_was_recreated() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        {
            let tab = tab_mut(&mut app, 0, 0);
            let keep: Vec<_> = tab
                .entries
                .iter()
                .filter(|entry| entry.name == "a.txt" || entry.name == "b.txt")
                .map(|entry| entry.path.clone())
                .collect();
            for path in keep {
                tab.marked_paths.insert(path);
            }
        }
        let file = tmp.path().join("files").join("a.txt");
        std::fs::remove_file(&file).unwrap();
        tab_mut(&mut app, 0, 0).refresh(false);
        assert!(
            !stored_mark_names(&app, 0, 0)
                .iter()
                .any(|name| name == "a.txt"),
            "the deleted file is still marked"
        );
        assert!(stored_mark_names(&app, 0, 0)
            .iter()
            .any(|name| name == "b.txt"));
        std::fs::write(&file, b"back").unwrap();
        tab_mut(&mut app, 0, 0).refresh(false);
        assert!(
            !marked(&app, 0, 0).iter().any(|name| name == "a.txt"),
            "the recreated a.txt was selected"
        );
        assert_eq!(marked(&app, 0, 0), ["b.txt"]);
        press(&mut app, &ctx, Some(egui::Key::Delete), shift(), false);
        match &app.modal {
            ModalDialog::ConfirmDelete { targets, .. } => {
                let got: Vec<_> = targets
                    .iter()
                    .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
                    .collect();
                assert_eq!(got, ["b.txt"]);
            }
            other => panic!("delete targets changed: {other:?}"),
        }
    }

    /// Entering another folder clears the anchor, including after coming back.
    #[test]
    fn leaving_the_folder_clears_the_anchor() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::ArrowDown),
            egui::Modifiers::NONE,
            false,
        );
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), shift(), false);
        assert_eq!(marked(&app, 0, 0), ["a.txt", "b.txt"]);
        let other = tmp.path().join("other");
        std::fs::create_dir(&other).unwrap();
        tab_mut(&mut app, 0, 0).navigate_to(other, false);
        assert!(marked(&app, 0, 0).is_empty());
        tab_mut(&mut app, 0, 0).go_back(false);
        assert_eq!(names(&app, 0, 0)[1], "a.txt");
        assert!(marked(&app, 0, 0).is_empty());
        click_row(&mut app, &ctx, "e.txt", egui::Modifiers::NONE);
        click_row(&mut app, &ctx, "e.txt", shift());
        assert_eq!(marked(&app, 0, 0), ["e.txt"]);
    }

    fn confirm_delete(app: &mut AiCommanderApp, ctx: &egui::Context) {
        run(app, ctx);
        run(app, ctx);
        let yes = crate::i18n::I18n::new(app.config.language).dlg_delete_button();
        let update = tree(app, ctx);
        let mut places = centers(&update, yes, egui::accesskit::Role::Button);
        if let Some(at) = places.pop() {
            // 예 is the default on a real delete. Click it even if focus moved.
            click_at(app, ctx, at, egui::Modifiers::NONE);
        } else {
            // A dialog that removes nothing focuses the other button. One Tab
            // reaches Close, and Enter cancels. It does not move a file.
            press(app, ctx, Some(egui::Key::Tab), egui::Modifiers::NONE, false);
            press(
                app,
                ctx,
                Some(egui::Key::Enter),
                egui::Modifiers::NONE,
                false,
            );
        }
        run(app, ctx);
    }

    /// The label of the widget that has the keyboard focus after the last frame.
    fn focused_label(ctx: &egui::Context) -> Option<String> {
        let id = ctx.memory(|m| m.focused())?;
        ctx.viewport(|vp| vp.prev_pass.widgets.info(id).and_then(|i| i.label.clone()))
    }

    /// The delete dialog's confirm button. 예 is focused when the dialog will
    /// delete. A dialog that removes nothing focuses the other button, and one
    /// Tab lands on Close. That button's name is not the window chrome's Close.
    ///
    /// Widget labels are kept only while interactive widgets are shown, which
    /// is how the delete-button focus test reads them.
    fn confirm_button_label(app: &mut AiCommanderApp, ctx: &egui::Context) -> Option<String> {
        ctx.style_mut(|style| style.debug.show_interactive_widgets = true);
        run(app, ctx);
        run(app, ctx);
        press(app, ctx, Some(egui::Key::Tab), egui::Modifiers::NONE, false);
        focused_label(ctx)
    }

    /// The dialog keeps its original list, but confirm only deletes paths that are
    /// still actionable. A recreated file whose mark was cleared stays on disk.
    /// A file that is still marked is deleted.
    #[test]
    fn confirming_delete_leaves_a_recreated_file_whose_mark_is_gone() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        {
            let tab = tab_mut(&mut app, 0, 0);
            let keep: Vec<_> = tab
                .entries
                .iter()
                .filter(|entry| entry.name == "a.txt" || entry.name == "b.txt")
                .map(|entry| entry.path.clone())
                .collect();
            for path in keep {
                tab.marked_paths.insert(path);
            }
        }
        press(&mut app, &ctx, Some(egui::Key::Delete), shift(), false);
        match &app.modal {
            ModalDialog::ConfirmDelete { targets, .. } => {
                let got: Vec<_> = targets
                    .iter()
                    .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
                    .collect();
                assert_eq!(got, ["a.txt", "b.txt"]);
            }
            other => panic!("delete dialog did not open: {other:?}"),
        }
        let file = tmp.path().join("files").join("a.txt");
        let other = tmp.path().join("files").join("b.txt");
        std::fs::remove_file(&file).unwrap();
        tab_mut(&mut app, 0, 0).refresh(false);
        std::fs::write(&file, b"new").unwrap();
        tab_mut(&mut app, 0, 0).refresh(false);
        assert!(
            !stored_mark_names(&app, 0, 0)
                .iter()
                .any(|name| name == "a.txt"),
            "the recreated file is still marked"
        );
        assert!(stored_mark_names(&app, 0, 0)
            .iter()
            .any(|name| name == "b.txt"));
        confirm_delete(&mut app, &ctx);
        assert!(
            file.exists(),
            "confirm deleted the new a.txt that is no longer marked"
        );
        assert!(
            !other.exists(),
            "the file that stayed marked was not deleted"
        );
    }

    /// Marks that are still current are deleted when the dialog is confirmed.
    #[test]
    fn confirming_delete_removes_files_that_stay_marked() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        {
            let tab = tab_mut(&mut app, 0, 0);
            let path = tab
                .entries
                .iter()
                .find(|entry| entry.name == "a.txt")
                .unwrap()
                .path
                .clone();
            tab.marked_paths.insert(path);
        }
        press(&mut app, &ctx, Some(egui::Key::Delete), shift(), false);
        let file = tmp.path().join("files").join("a.txt");
        confirm_delete(&mut app, &ctx);
        assert!(!file.exists(), "a marked file survived confirm");
    }

    fn shown_text(app: &mut AiCommanderApp, ctx: &egui::Context) -> Vec<String> {
        tree(app, ctx)
            .nodes
            .iter()
            .filter_map(|(_, node)| node.name().map(|name| name.to_string()))
            .collect()
    }

    /// A path that is already gone is left out of the question and the success count.
    #[test]
    fn a_missing_file_is_not_counted_as_deleted() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt", "b.txt"]);
        press(&mut app, &ctx, Some(egui::Key::Delete), shift(), false);
        let gone = tmp.path().join("files").join("a.txt");
        let kept = tmp.path().join("files").join("b.txt");
        std::fs::remove_file(&gone).unwrap();
        let i18n = crate::i18n::I18n::new(app.config.language);
        let asked = shown_text(&mut app, &ctx);
        assert!(
            asked
                .iter()
                .any(|text| text == &i18n.dlg_delete_question(1)),
            "the question still counted a.txt, which is already gone: {asked:?}"
        );
        confirm_delete(&mut app, &ctx);
        assert!(!kept.exists(), "b.txt was not deleted");
        assert!(
            !gone.exists(),
            "confirm recreated the file that was already gone"
        );
        assert_eq!(
            app.status_text,
            i18n.status_deleted(1),
            "a file that was already gone was counted as deleted"
        );
    }

    fn open_marked_delete(app: &mut AiCommanderApp, ctx: &egui::Context, names: &[&str]) {
        mark_names(app, 0, 0, names);
        press(app, ctx, Some(egui::Key::Delete), shift(), false);
        assert!(
            matches!(app.modal, ModalDialog::ConfirmDelete { .. }),
            "delete dialog did not open"
        );
    }

    fn set_delete_target(app: &mut AiCommanderApp, path: std::path::PathBuf) {
        match &mut app.modal {
            ModalDialog::ConfirmDelete { targets, .. } => {
                assert_eq!(targets.len(), 1, "{targets:?}");
                targets[0] = path;
            }
            other => panic!("delete dialog is not open: {other:?}"),
        }
    }

    /// `a.txt/` compares equal to the listed `a.txt`, but deleting the stored
    /// spelling used to report success and leave the file. Confirm deletes the
    /// row's path, and the question counts that same path.
    #[test]
    fn a_trailing_slash_spelling_deletes_the_listed_file() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        open_marked_delete(&mut app, &ctx, &["a.txt"]);
        let file = tmp.path().join("files").join("a.txt");
        let slash = std::path::PathBuf::from(format!("{}/", file.display()));
        set_delete_target(&mut app, slash);
        let i18n = crate::i18n::I18n::new(app.config.language);
        let asked = shown_text(&mut app, &ctx);
        assert!(
            asked
                .iter()
                .any(|text| text == &i18n.dlg_delete_question(1)),
            "the question did not count the listed file: {asked:?}"
        );
        assert!(
            !asked
                .iter()
                .any(|text| text == i18n.delete_already_missing()),
            "the listed file was marked already gone: {asked:?}"
        );
        confirm_delete(&mut app, &ctx);
        assert!(!file.exists(), "the listed file was not deleted");
        assert!(tmp.path().join("files").join("b.txt").exists());
        assert_eq!(app.status_text, i18n.status_deleted(1));
    }

    /// The link is the row. Confirm removes the link and leaves the file it
    /// points at, including when the stored spelling has a trailing separator.
    #[cfg(unix)]
    #[test]
    fn a_file_symlink_is_deleted_and_its_target_stays() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let target = tmp.path().join("outside.txt");
        std::fs::write(&target, b"keep-target").unwrap();
        let link = tmp.path().join("files").join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        tab_mut(&mut app, 0, 0).refresh(false);
        open_marked_delete(&mut app, &ctx, &["link.txt"]);
        let slash = std::path::PathBuf::from(format!("{}/", link.display()));
        set_delete_target(&mut app, slash);
        let i18n = crate::i18n::I18n::new(app.config.language);
        let asked = shown_text(&mut app, &ctx);
        assert!(
            asked
                .iter()
                .any(|text| text == &i18n.dlg_delete_question(1)),
            "the link was left out of the question: {asked:?}"
        );
        confirm_delete(&mut app, &ctx);
        assert!(
            std::fs::symlink_metadata(&link).is_err(),
            "the link was not deleted"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"keep-target");
        assert!(tmp.path().join("files").join("a.txt").exists());
        assert_eq!(app.status_text, i18n.status_deleted(1));
    }

    /// The link was listed while its target existed. The target is then
    /// removed, so `exists` would call the link already gone. Confirm still
    /// counts the link and removes the link itself.
    #[cfg(unix)]
    #[test]
    fn a_dangling_symlink_is_deleted_and_counted() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let target = tmp.path().join("link-target.txt");
        std::fs::write(&target, b"gone-soon").unwrap();
        let link = tmp.path().join("files").join("dangling.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        tab_mut(&mut app, 0, 0).refresh(false);
        open_marked_delete(&mut app, &ctx, &["dangling.txt"]);
        std::fs::remove_file(&target).unwrap();
        assert!(!link.exists(), "exists followed the missing target");
        let i18n = crate::i18n::I18n::new(app.config.language);
        let asked = shown_text(&mut app, &ctx);
        assert!(
            asked
                .iter()
                .any(|text| text == &i18n.dlg_delete_question(1)),
            "the dangling link was not counted: {asked:?}"
        );
        assert!(
            !asked
                .iter()
                .any(|text| text == i18n.delete_already_missing()),
            "the dangling link was marked already gone: {asked:?}"
        );
        confirm_delete(&mut app, &ctx);
        assert!(
            std::fs::symlink_metadata(&link).is_err(),
            "the dangling link was not deleted"
        );
        assert_eq!(app.status_text, i18n.status_deleted(1));
        assert!(tmp.path().join("files").join("a.txt").exists());
    }

    /// The path of the file a link points at is not the link's row.
    #[cfg(unix)]
    #[test]
    fn a_symlink_target_path_is_not_treated_as_the_link() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let target = tmp.path().join("outside.txt");
        std::fs::write(&target, b"keep-target").unwrap();
        let link = tmp.path().join("files").join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        tab_mut(&mut app, 0, 0).refresh(false);
        open_marked_delete(&mut app, &ctx, &["link.txt"]);
        set_delete_target(&mut app, target.clone());
        let i18n = crate::i18n::I18n::new(app.config.language);
        let asked = shown_text(&mut app, &ctx);
        assert!(
            asked
                .iter()
                .any(|text| text == i18n.delete_no_longer_listed()),
            "the target path was treated as the link: {asked:?}"
        );
        confirm_delete(&mut app, &ctx);
        assert_eq!(app.status_text, i18n.delete_no_longer_listed());
        assert_ne!(app.status_text, i18n.status_deleted(1));
        assert!(
            std::fs::symlink_metadata(&link).is_ok(),
            "the link was deleted"
        );
        assert_eq!(std::fs::read(&target).unwrap(), b"keep-target");
        assert!(tmp.path().join("files").join("a.txt").exists());
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn a_case_only_spelling_deletes_the_listed_file() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        open_marked_delete(&mut app, &ctx, &["a.txt"]);
        let file = tmp.path().join("files").join("a.txt");
        set_delete_target(&mut app, file.with_file_name("A.TXT"));
        let i18n = crate::i18n::I18n::new(app.config.language);
        let asked = shown_text(&mut app, &ctx);
        assert!(
            asked
                .iter()
                .any(|text| text == &i18n.dlg_delete_question(1)),
            "a case-only spelling left the question: {asked:?}"
        );
        confirm_delete(&mut app, &ctx);
        assert!(!file.exists(), "the listed file was not deleted");
        assert_eq!(app.status_text, i18n.status_deleted(1));
    }

    /// Where the volume keeps case, `A.TXT` is not the listed `a.txt`.
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn a_case_only_spelling_does_not_delete_a_different_file() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        open_marked_delete(&mut app, &ctx, &["a.txt"]);
        let file = tmp.path().join("files").join("a.txt");
        set_delete_target(&mut app, file.with_file_name("A.TXT"));
        let i18n = crate::i18n::I18n::new(app.config.language);
        confirm_delete(&mut app, &ctx);
        assert!(file.exists(), "a different spelling was deleted");
        assert_ne!(app.status_text, i18n.status_deleted(1));
        assert_eq!(app.status_text, i18n.delete_already_gone());
    }

    fn mark_names(app: &mut AiCommanderApp, win: usize, pane: usize, names: &[&str]) {
        let tab = app.window_mgr.windows[win].panes[pane].active_tab_mut();
        for name in names {
            let path = tab
                .entries
                .iter()
                .find(|entry| entry.name == *name)
                .unwrap_or_else(|| panic!("{name} is not in window {win} pane {pane}"))
                .path
                .clone();
            tab.marked_paths.insert(path);
        }
    }

    fn right_click_row(app: &mut AiCommanderApp, ctx: &egui::Context, name: &str) {
        let update = tree(app, ctx);
        let at = centers(&update, name, egui::accesskit::Role::Button);
        assert_eq!(at.len(), 1, "row {name}");
        pointer_click(
            app,
            ctx,
            at[0],
            egui::PointerButton::Secondary,
            egui::Modifiers::NONE,
        );
    }

    /// A right-click delete sends that row to the trash when the marks and the
    /// cursor were elsewhere. The menu does not ask first.
    #[test]
    fn a_right_click_deletes_an_unmarked_row() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt", "b.txt"]);
        {
            let tab = tab_mut(&mut app, 0, 0);
            tab.selected_idx = tab
                .entries
                .iter()
                .position(|entry| entry.name == "c.txt")
                .unwrap();
        }
        assert_eq!(marked(&app, 0, 0), ["a.txt", "b.txt"]);
        assert_eq!(cursor(&app, 0, 0), "c.txt");
        right_click_row(&mut app, &ctx, "e.txt");
        assert_eq!(
            marked(&app, 0, 0),
            ["e.txt"],
            "right-click outside the selection replaces it"
        );
        let delete = crate::i18n::I18n::new(app.config.language).fn_f8_delete();
        click_named(
            &mut app,
            &ctx,
            delete,
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        let file = tmp.path().join("files").join("e.txt");
        assert!(matches!(app.modal, ModalDialog::None));
        assert!(!file.exists(), "the right-clicked row was not trashed");
        assert!(tmp.path().join("files").join("a.txt").exists());
        assert!(tmp.path().join("files").join("b.txt").exists());
        assert!(tmp.path().join("files").join("c.txt").exists());
        assert_eq!(
            app.status_text,
            crate::i18n::I18n::new(app.config.language).status_trashed(1)
        );
    }

    /// Right-click on a row that is already selected sends every selected file
    /// to the trash, not only the row under the pointer.
    #[test]
    fn a_right_click_on_a_selected_row_targets_the_whole_selection() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt", "c.txt", "e.txt"]);
        right_click_row(&mut app, &ctx, "c.txt");
        assert_eq!(marked(&app, 0, 0), ["a.txt", "c.txt", "e.txt"]);
        let delete = crate::i18n::I18n::new(app.config.language).fn_f8_delete();
        click_named(
            &mut app,
            &ctx,
            delete,
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        assert!(matches!(app.modal, ModalDialog::None));
        for name in ["a.txt", "c.txt", "e.txt"] {
            assert!(
                !tmp.path().join("files").join(name).exists(),
                "{name} was left out of the trash"
            );
        }
        assert!(tmp.path().join("files").join("b.txt").exists());
        assert!(tmp.path().join("files").join("d.txt").exists());
        assert_eq!(
            app.status_text,
            crate::i18n::I18n::new(app.config.language).status_trashed(3)
        );
    }

    /// A context menu that carries several files trashes that selection at once.
    /// Closing the window afterwards does not put the files back. A permanent
    /// delete that is confirmed after the window closes is the Shift+Delete case.
    #[test]
    fn a_context_menu_delete_of_several_files_does_nothing_after_its_window_closes() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt", "b.txt"]);
        right_click_row(&mut app, &ctx, "a.txt");
        let delete = crate::i18n::I18n::new(app.config.language).fn_f8_delete();
        click_named(
            &mut app,
            &ctx,
            delete,
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        let files = tmp.path().join("files");
        assert!(matches!(app.modal, ModalDialog::None));
        let i18n = crate::i18n::I18n::new(app.config.language);
        assert_eq!(app.status_text, i18n.status_trashed(2));
        assert!(!files.join("a.txt").exists());
        assert!(!files.join("b.txt").exists());
        assert!(files.join("c.txt").exists());
        let _ = app.open_window(0, Some(files.clone()));
        app.window_mgr.close_window(0);
        assert_eq!(app.status_text, i18n.status_trashed(2));
        assert!(!files.join("a.txt").exists());
        assert!(!files.join("b.txt").exists());
    }

    /// A refresh that drops a path from the list keeps that file. The menu
    /// reads the list when Delete is chosen, so only the paths still marked
    /// go to the trash.
    #[test]
    fn a_context_menu_delete_skips_a_file_a_refresh_dropped() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt", "b.txt"]);
        let file = tmp.path().join("files").join("a.txt");
        std::fs::remove_file(&file).unwrap();
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .refresh(false);
        std::fs::write(&file, b"new").unwrap();
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .refresh(false);
        right_click_row(&mut app, &ctx, "b.txt");
        let delete = crate::i18n::I18n::new(app.config.language).fn_f8_delete();
        click_named(
            &mut app,
            &ctx,
            delete,
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        assert_eq!(std::fs::read(&file).unwrap(), b"new");
        assert!(
            !tmp.path().join("files").join("b.txt").exists(),
            "b.txt stayed on the list and was not trashed"
        );
    }

    /// Delete on the `..` menu sends the selection to the trash. The parent row
    /// itself is not a file, so a refresh that already dropped the mark leaves
    /// the recreated file on disk.
    #[test]
    fn a_parent_menu_delete_keeps_a_file_a_refresh_dropped() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        click_row(&mut app, &ctx, "a.txt", egui::Modifiers::NONE);
        assert_eq!(marked(&app, 0, 0), ["a.txt"]);
        let file = tmp.path().join("files").join("a.txt");
        std::fs::remove_file(&file).unwrap();
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .refresh(false);
        std::fs::write(&file, b"still").unwrap();
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .refresh(false);
        right_click_row(&mut app, &ctx, "상위 폴더");
        let delete = crate::i18n::I18n::new(app.config.language).fn_f8_delete();
        let update = tree(&mut app, &ctx);
        let offered = update.nodes.iter().any(|(_, node)| {
            node.role() == egui::accesskit::Role::Button && node.name() == Some(delete)
        });
        assert!(
            !offered,
            "the parent menu still offered delete after the mark was dropped"
        );
        assert_eq!(std::fs::read(&file).unwrap(), b"still");
    }

    /// The copy item stores the selection from the click. A menu click must
    /// not be treated as a click on empty space, which would clear that selection.
    #[test]
    fn a_right_click_copy_uses_the_selection_from_the_click() {
        let (tmp, mut app) = sample(PaneOrientation::HorizontalDual);
        let ctx = egui::Context::default();
        app.config.layout.show_toolbar = false;
        warm(&mut app, &ctx);
        let dest = tmp.path().join("dest");
        std::fs::create_dir(&dest).unwrap();
        app.window_mgr.windows[0].panes[1]
            .active_tab_mut()
            .navigate_to(dest.clone(), false);
        click_row(&mut app, &ctx, "a.txt", egui::Modifiers::NONE);
        click_row(&mut app, &ctx, "b.txt", primary());
        assert_eq!(marked(&app, 0, 0), ["a.txt", "b.txt"]);
        right_click_row(&mut app, &ctx, "a.txt");
        let copy = crate::i18n::I18n::new(app.config.language).menu_copy_to_other_tab();
        click_named(
            &mut app,
            &ctx,
            copy,
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        assert!(
            dest.join("a.txt").is_file(),
            "the menu copy did not write a.txt"
        );
        assert!(
            dest.join("b.txt").is_file(),
            "the menu copy did not write b.txt"
        );
        assert_eq!(
            marked(&app, 0, 0),
            ["a.txt", "b.txt"],
            "the menu click was counted as a click on empty space"
        );
        assert!(tmp.path().join("files").join("a.txt").is_file());
        assert!(tmp.path().join("files").join("b.txt").is_file());
    }

    /// Move stores the same clicked selection and takes those files across.
    #[test]
    fn a_right_click_move_uses_the_selection_from_the_click() {
        let (tmp, mut app) = sample(PaneOrientation::HorizontalDual);
        let ctx = egui::Context::default();
        app.config.layout.show_toolbar = false;
        warm(&mut app, &ctx);
        let dest = tmp.path().join("dest");
        std::fs::create_dir(&dest).unwrap();
        app.window_mgr.windows[0].panes[1]
            .active_tab_mut()
            .navigate_to(dest.clone(), false);
        click_row(&mut app, &ctx, "c.txt", egui::Modifiers::NONE);
        click_row(&mut app, &ctx, "d.txt", primary());
        right_click_row(&mut app, &ctx, "c.txt");
        let mov = crate::i18n::I18n::new(app.config.language).menu_move_to_other_tab();
        click_named(
            &mut app,
            &ctx,
            mov,
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        assert!(dest.join("c.txt").is_file(), "the menu move left c.txt");
        assert!(dest.join("d.txt").is_file(), "the menu move left d.txt");
        assert!(!tmp.path().join("files").join("c.txt").exists());
        assert!(!tmp.path().join("files").join("d.txt").exists());
        assert!(tmp.path().join("files").join("a.txt").is_file());
    }

    fn row_menu_labels(
        app: &mut AiCommanderApp,
        ctx: &egui::Context,
    ) -> std::collections::BTreeSet<String> {
        let i18n = crate::i18n::I18n::new(app.config.language);
        let image = format!("🎨 {}", i18n.image_quick_edit());
        let wanted = [
            i18n.fn_preview().to_string(),
            i18n.fn_f4_edit().to_string(),
            i18n.menu_copy().to_string(),
            i18n.menu_cut().to_string(),
            i18n.menu_paste().to_string(),
            i18n.menu_copy_to_other_tab().to_string(),
            i18n.menu_move_to_other_tab().to_string(),
            i18n.dlg_rename().to_string(),
            i18n.fn_f8_delete().to_string(),
            i18n.tty_new_in_current_dir().to_string(),
            i18n.menu_zip().to_string(),
            i18n.menu_unzip().to_string(),
            i18n.menu_combine().to_string(),
            i18n.tool_checksums().to_string(),
            i18n.tool_split().to_string(),
            image,
        ];
        let update = tree(app, ctx);
        update
            .nodes
            .iter()
            .filter_map(|(_, node)| {
                if node.role() != egui::accesskit::Role::Button {
                    return None;
                }
                let name = node.name()?.to_string();
                wanted.iter().any(|item| item == &name).then_some(name)
            })
            .collect()
    }

    fn mark_only(app: &mut AiCommanderApp, names: &[&str]) {
        tab_mut(app, 0, 0).marked_paths.clear();
        mark_names(app, 0, 0, names);
    }

    fn close_row_menu(app: &mut AiCommanderApp, ctx: &egui::Context) {
        press(
            app,
            ctx,
            Some(egui::Key::Escape),
            egui::Modifiers::NONE,
            false,
        );
    }

    /// Files, folders, and a mix each keep their own row menu. A mix is the same
    /// menu on the file and on the folder: file-only commands stay off.
    #[test]
    fn row_menu_items_follow_files_folders_and_a_mix() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let files = tmp.path().join("files");
        std::fs::create_dir(files.join("sub")).unwrap();
        std::fs::write(files.join("pic.png"), b"png").unwrap();
        app.config.layout.show_toolbar = false;
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .refresh(false);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let i18n = crate::i18n::I18n::new(app.config.language);
        let image = format!("🎨 {}", i18n.image_quick_edit());
        let preview = i18n.fn_preview();
        let edit = i18n.fn_f4_edit();
        let copy = i18n.menu_copy();
        let cut = i18n.menu_cut();
        let paste = i18n.menu_paste();
        let rename = i18n.dlg_rename();
        let delete = i18n.fn_f8_delete();
        let terminal = i18n.tty_new_in_current_dir();
        let zip = i18n.menu_zip();
        let checksums = i18n.tool_checksums();
        let split = i18n.tool_split();

        let set = |names: &[&str]| -> std::collections::BTreeSet<String> {
            names.iter().map(|name| (*name).to_string()).collect()
        };
        let files_only = set(&[
            preview, edit, copy, cut, paste, rename, delete, terminal, zip, checksums, split,
        ]);
        let image_only = set(&[
            preview,
            image.as_str(),
            copy,
            cut,
            paste,
            rename,
            delete,
            terminal,
            zip,
            checksums,
            split,
        ]);
        let folders_only = set(&[preview, copy, cut, paste, rename, delete, terminal, zip]);
        let mixed = set(&[preview, copy, cut, paste, delete, terminal, zip]);

        mark_only(&mut app, &["a.txt"]);
        right_click_row(&mut app, &ctx, "a.txt");
        assert_eq!(row_menu_labels(&mut app, &ctx), files_only, "file menu");

        close_row_menu(&mut app, &ctx);
        mark_only(&mut app, &["pic.png"]);
        right_click_row(&mut app, &ctx, "pic.png");
        assert_eq!(row_menu_labels(&mut app, &ctx), image_only, "image menu");

        close_row_menu(&mut app, &ctx);
        mark_only(&mut app, &["sub"]);
        right_click_row(&mut app, &ctx, "sub");
        assert_eq!(row_menu_labels(&mut app, &ctx), folders_only, "folder menu");

        close_row_menu(&mut app, &ctx);
        mark_only(&mut app, &["a.txt", "sub"]);
        right_click_row(&mut app, &ctx, "a.txt");
        let from_file = row_menu_labels(&mut app, &ctx);
        assert_eq!(from_file, mixed, "mixed menu on the file");
        close_row_menu(&mut app, &ctx);
        right_click_row(&mut app, &ctx, "sub");
        let from_folder = row_menu_labels(&mut app, &ctx);
        assert_eq!(
            from_folder, mixed,
            "mixed menu on the folder differed from the file"
        );
        let mut kept = marked(&app, 0, 0);
        kept.sort();
        assert_eq!(kept, ["a.txt", "sub"]);

        close_row_menu(&mut app, &ctx);
        mark_only(&mut app, &["pic.png", "sub"]);
        right_click_row(&mut app, &ctx, "pic.png");
        assert_eq!(
            row_menu_labels(&mut app, &ctx),
            mixed,
            "mixed menu on the image"
        );
    }

    fn menu_button_count(app: &mut AiCommanderApp, ctx: &egui::Context, name: &str) -> usize {
        let update = tree(app, ctx);
        update
            .nodes
            .iter()
            .filter(|(_, node)| {
                node.role() == egui::accesskit::Role::Button && node.name() == Some(name)
            })
            .count()
    }

    /// Two panes offer the other-tab copy and move once, on a file row and on
    /// a folder row of the same mixed selection.
    #[test]
    fn a_mixed_selection_offers_the_same_other_tab_buttons_on_either_row() {
        let (tmp, mut app) = sample(PaneOrientation::HorizontalDual);
        let files = tmp.path().join("files");
        std::fs::create_dir(files.join("sub")).unwrap();
        let dest = tmp.path().join("dest");
        std::fs::create_dir(&dest).unwrap();
        app.window_mgr.windows[0].panes[1]
            .active_tab_mut()
            .navigate_to(dest, false);
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .refresh(false);
        app.config.layout.show_toolbar = false;
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let i18n = crate::i18n::I18n::new(app.config.language);
        let copy = i18n.menu_copy_to_other_tab();
        let mov = i18n.menu_move_to_other_tab();
        mark_only(&mut app, &["a.txt", "sub"]);
        right_click_row(&mut app, &ctx, "a.txt");
        let file_copy = menu_button_count(&mut app, &ctx, copy);
        let file_move = menu_button_count(&mut app, &ctx, mov);
        close_row_menu(&mut app, &ctx);
        right_click_row(&mut app, &ctx, "sub");
        let folder_copy = menu_button_count(&mut app, &ctx, copy);
        let folder_move = menu_button_count(&mut app, &ctx, mov);
        assert_eq!(
            (file_copy, file_move),
            (folder_copy, folder_move),
            "the other-tab buttons changed with the clicked row"
        );
        assert_eq!(
            (file_copy, file_move),
            (1, 1),
            "a mixed selection in two panes did not offer both other-tab buttons"
        );
    }

    /// A right-click outside the selection replaces it. Edit and checksums
    /// follow that one row, even when the old selection was a mix.
    #[test]
    fn a_right_click_outside_a_mix_uses_that_row_for_edit_and_checksums() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        std::fs::create_dir(tmp.path().join("files").join("sub")).unwrap();
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .refresh(false);
        app.config.layout.show_toolbar = false;
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let i18n = crate::i18n::I18n::new(app.config.language);
        let edit = i18n.fn_f4_edit();
        let checksums = i18n.tool_checksums();
        mark_only(&mut app, &["a.txt", "sub"]);
        right_click_row(&mut app, &ctx, "a.txt");
        let mixed = row_menu_labels(&mut app, &ctx);
        assert!(
            !mixed.contains(edit),
            "the mix still offered edit before the outside click"
        );
        assert!(
            !mixed.contains(checksums),
            "the mix still offered checksums before the outside click"
        );
        close_row_menu(&mut app, &ctx);
        right_click_row(&mut app, &ctx, "b.txt");
        assert_eq!(
            marked(&app, 0, 0),
            ["b.txt"],
            "the outside right-click kept the mixed selection"
        );
        let alone = row_menu_labels(&mut app, &ctx);
        assert!(
            alone.contains(edit),
            "edit did not come back for the one text file"
        );
        assert!(
            alone.contains(checksums),
            "checksums did not come back for the one file"
        );
    }

    /// Edit leaves the menu after 15 items, and stays at 15. Copy and delete stay.
    #[test]
    fn edit_leaves_the_row_menu_after_fifteen_files() {
        let edit_at = |count: usize| {
            let (_tmp, mut app) = many(count);
            app.config.layout.show_toolbar = false;
            let ctx = egui::Context::default();
            warm(&mut app, &ctx);
            let names: Vec<String> = tab(&app, 0, 0)
                .entries
                .iter()
                .filter(|entry| entry.name != "..")
                .map(|entry| entry.name.clone())
                .collect();
            let refs: Vec<&str> = names.iter().map(String::as_str).collect();
            mark_names(&mut app, 0, 0, &refs);
            right_click_row(&mut app, &ctx, "0000.txt");
            let labels = row_menu_labels(&mut app, &ctx);
            let i18n = crate::i18n::I18n::new(app.config.language);
            (
                labels.contains(i18n.fn_f4_edit()),
                labels.contains(i18n.menu_copy()),
                labels.contains(i18n.fn_f8_delete()),
                labels.contains(i18n.dlg_rename()),
            )
        };
        assert_eq!(edit_at(15), (true, true, true, false), "15 text files");
        assert_eq!(edit_at(16), (false, true, true, false), "16 text files");
    }

    /// Ctrl+click on `..` does not toggle or clear the selection, and the focus stays.
    #[test]
    fn ctrl_click_on_the_parent_keeps_the_selection() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        click_row(&mut app, &ctx, "a.txt", egui::Modifiers::NONE);
        click_row(&mut app, &ctx, "c.txt", primary());
        assert_eq!(marked(&app, 0, 0), ["a.txt", "c.txt"]);
        assert_eq!(cursor(&app, 0, 0), "c.txt");
        click_row(&mut app, &ctx, "상위 폴더", primary());
        assert_eq!(marked(&app, 0, 0), ["a.txt", "c.txt"]);
        assert_eq!(cursor(&app, 0, 0), "c.txt");
    }

    /// Right-click `..` and cancel the menu. The selection that was already there stays.
    #[test]
    fn cancelling_a_parent_menu_keeps_the_selection() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        click_row(&mut app, &ctx, "a.txt", egui::Modifiers::NONE);
        click_row(&mut app, &ctx, "c.txt", primary());
        right_click_row(&mut app, &ctx, "상위 폴더");
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Escape),
            egui::Modifiers::NONE,
            false,
        );
        assert_eq!(marked(&app, 0, 0), ["a.txt", "c.txt"]);
    }

    /// Shift from the initial parent row, with no click before it, starts a range there.
    #[test]
    fn shift_down_from_the_parent_starts_without_a_click() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        assert_eq!(cursor(&app, 0, 0), "..");
        assert!(marked(&app, 0, 0).is_empty());
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), shift(), false);
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), shift(), false);
        assert_eq!(cursor(&app, 0, 0), "b.txt");
        assert_eq!(marked(&app, 0, 0), ["a.txt", "b.txt"]);
    }

    /// Ctrl+Shift moved two or more rows adds that whole span and keeps a mark outside it.
    #[test]
    fn ctrl_shift_down_adds_a_span_longer_than_one_row() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        click_row(&mut app, &ctx, "e.txt", egui::Modifiers::NONE);
        click_row(&mut app, &ctx, "b.txt", primary());
        assert_eq!(marked(&app, 0, 0), ["b.txt", "e.txt"]);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::ArrowDown),
            primary_shift(),
            false,
        );
        press(
            &mut app,
            &ctx,
            Some(egui::Key::ArrowDown),
            primary_shift(),
            false,
        );
        assert_eq!(cursor(&app, 0, 0), "d.txt");
        assert_eq!(marked(&app, 0, 0), ["b.txt", "c.txt", "d.txt", "e.txt"]);
    }

    /// A sort moves the row. The next arrow starts from that same file.
    #[test]
    fn a_sort_keeps_the_cursor_on_the_same_file() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        click_row(&mut app, &ctx, "b.txt", egui::Modifiers::NONE);
        app.window_mgr.windows[0]
            .active_pane_mut()
            .active_tab_mut()
            .toggle_sort(SortColumn::Size, false);
        assert_eq!(
            names(&app, 0, 0),
            ["..", "b.txt", "c.txt", "a.txt", "d.txt", "e.txt"]
        );
        assert_eq!(cursor(&app, 0, 0), "b.txt");
        press(
            &mut app,
            &ctx,
            Some(egui::Key::ArrowDown),
            egui::Modifiers::NONE,
            false,
        );
        assert_eq!(cursor(&app, 0, 0), "c.txt");
        assert_eq!(marked(&app, 0, 0), ["c.txt"]);
    }

    /// Preview, F3, and F4 follow the selection. Ctrl+arrow does not point them
    /// at the unselected cursor.
    #[test]
    fn preview_and_f3_follow_the_selection_not_the_ctrl_cursor() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        click_row(&mut app, &ctx, "a.txt", egui::Modifiers::NONE);
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), primary(), false);
        assert_eq!(cursor(&app, 0, 0), "b.txt");
        assert_eq!(marked(&app, 0, 0), ["a.txt"]);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::F3),
            egui::Modifiers::NONE,
            false,
        );
        assert_eq!(
            app.preview
                .current_path
                .as_ref()
                .and_then(|path| path.file_name())
                .map(|name| name.to_string_lossy().into_owned())
                .as_deref(),
            Some("a.txt")
        );
        press(
            &mut app,
            &ctx,
            Some(egui::Key::F4),
            egui::Modifiers::NONE,
            false,
        );
        assert_eq!(
            app.preview
                .current_path
                .as_ref()
                .and_then(|path| path.file_name())
                .map(|name| name.to_string_lossy().into_owned())
                .as_deref(),
            Some("a.txt")
        );
    }

    /// Compare uses the one selected file on each pane, not the unselected cursor.
    #[test]
    fn file_compare_uses_the_one_selected_file_on_each_pane() {
        let (tmp, mut app) = sample(PaneOrientation::HorizontalDual);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let files = tmp.path().join("files");
        app.window_mgr.windows[0].panes[1]
            .active_tab_mut()
            .navigate_to(files, false);
        {
            let tab = tab_mut(&mut app, 0, 0);
            let path = tab
                .entries
                .iter()
                .find(|entry| entry.name == "a.txt")
                .unwrap()
                .path
                .clone();
            tab.marked_paths.insert(path);
            tab.selected_idx = tab
                .entries
                .iter()
                .position(|entry| entry.name == "b.txt")
                .unwrap();
        }
        {
            let tab = tab_mut(&mut app, 0, 1);
            let path = tab
                .entries
                .iter()
                .find(|entry| entry.name == "c.txt")
                .unwrap()
                .path
                .clone();
            tab.marked_paths.insert(path);
            tab.selected_idx = tab
                .entries
                .iter()
                .position(|entry| entry.name == "d.txt")
                .unwrap();
        }
        app.execute_toolbar_action(crate::config::ToolbarActionKind::FileCompare, &ctx, 0);
        match &app.modal {
            ModalDialog::FileCompareView { result } => {
                assert_eq!(
                    result.left_path.file_name().unwrap().to_string_lossy(),
                    "a.txt"
                );
                assert_eq!(
                    result.right_path.file_name().unwrap().to_string_lossy(),
                    "c.txt"
                );
            }
            other => panic!("compare did not use the selected files: {other:?}"),
        }
        app.modal = ModalDialog::None;
        mark_names(&mut app, 0, 0, &["b.txt"]);
        app.execute_toolbar_action(crate::config::ToolbarActionKind::FileCompare, &ctx, 0);
        assert!(
            matches!(app.modal, ModalDialog::None),
            "two selected files on the left are not one file to compare"
        );
    }

    /// Several selected files become `selection.zip`. An existing archive is kept
    /// and the new one takes the next free number.
    #[test]
    fn a_right_click_zip_names_the_selection_and_does_not_overwrite() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let files = tmp.path().join("files");
        let kept = files.join("selection.zip");
        std::fs::write(&kept, b"keep").unwrap();
        click_row(&mut app, &ctx, "a.txt", egui::Modifiers::NONE);
        click_row(&mut app, &ctx, "b.txt", primary());
        right_click_row(&mut app, &ctx, "a.txt");
        let zip = crate::i18n::I18n::new(app.config.language).menu_zip();
        click_named(
            &mut app,
            &ctx,
            zip,
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        assert_eq!(std::fs::read(&kept).unwrap(), b"keep");
        assert!(files.join("selection (2).zip").is_file());
        assert!(!files.join("a.txt.zip").exists());
    }

    /// The menu has already chosen `selection.zip`. A file that appears at that
    /// path before the write is not replaced.
    #[test]
    fn a_zip_name_taken_before_the_write_keeps_its_bytes() {
        struct Clear;
        impl Drop for Clear {
            fn drop(&mut self) {
                crate::fs_engine::clear_zip_test_hooks();
            }
        }
        let _clear = Clear;
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let files = tmp.path().join("files");
        click_row(&mut app, &ctx, "a.txt", egui::Modifiers::NONE);
        click_row(&mut app, &ctx, "b.txt", primary());
        right_click_row(&mut app, &ctx, "a.txt");
        crate::fs_engine::occupy_zip_before_create(b"keep");
        let zip = crate::i18n::I18n::new(app.config.language).menu_zip();
        click_named(
            &mut app,
            &ctx,
            zip,
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        let kept = files.join("selection.zip");
        assert_eq!(std::fs::read(&kept).unwrap(), b"keep");
        assert!(!files.join("selection (2).zip").exists());
        assert!(files.join("a.txt").is_file());
        assert!(files.join("b.txt").is_file());
    }

    /// A keyboard delete stays on the tab that opened it after focus moves,
    /// and still skips a path that tab no longer has marked.
    #[test]
    fn confirming_a_selection_delete_follows_the_tab_that_opened_it() {
        let (tmp, mut app) = sample(PaneOrientation::HorizontalDual);
        let ctx = egui::Context::default();
        let files = app.window_mgr.windows[0].panes[0]
            .active_tab()
            .current_dir
            .clone();
        app.window_mgr.windows[0].panes[1]
            .active_tab_mut()
            .navigate_to(files.clone(), false);
        let second = app.open_window(0, Some(files));
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt", "b.txt"]);
        mark_names(&mut app, 0, 1, &["e.txt"]);
        mark_names(&mut app, second, 0, &["c.txt"]);
        app.window_mgr.windows[0].active_pane = 0;
        app.last_active = 0;
        let opening = app.window_mgr.windows[0].panes[0].active_tab().id;
        press(&mut app, &ctx, Some(egui::Key::Delete), shift(), false);
        match &app.modal {
            ModalDialog::ConfirmDelete {
                targets,
                source,
                window_id,
                pane,
                tab_id,
            } => {
                assert_eq!(*source, super::DeleteOrigin::Selection);
                assert_eq!(*window_id, app.window_mgr.windows[0].window_id);
                assert_eq!(*pane, 0);
                assert_eq!(*tab_id, opening);
                let got: Vec<_> = targets
                    .iter()
                    .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
                    .collect();
                assert_eq!(got, ["a.txt", "b.txt"]);
            }
            other => panic!("delete did not open on the marked tab: {other:?}"),
        }
        let file = tmp.path().join("files").join("a.txt");
        std::fs::remove_file(&file).unwrap();
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .refresh(false);
        std::fs::write(&file, b"new").unwrap();
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .refresh(false);
        assert!(
            !stored_mark_names(&app, 0, 0)
                .iter()
                .any(|name| name == "a.txt"),
            "the recreated file is still marked on the opening tab"
        );
        app.window_mgr.windows[0].active_pane = 1;
        app.last_active = second;
        confirm_delete(&mut app, &ctx);
        assert!(
            file.exists(),
            "confirm deleted a.txt, which the opening tab no longer marks"
        );
        assert!(
            !tmp.path().join("files").join("b.txt").exists(),
            "b.txt stayed marked on the opening tab and was not deleted"
        );
        assert!(tmp.path().join("files").join("e.txt").exists());
        assert!(tmp.path().join("files").join("c.txt").exists());
    }

    /// Closing a secondary window leaves the object with `open == false`.
    /// Confirm of a selection delete opened there must delete nothing, before
    /// the frame drops that object. The root window is already removed, so it
    /// was already nothing; this matches that.
    #[test]
    fn confirming_a_selection_delete_after_its_window_closes_deletes_nothing() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let files = app.window_mgr.windows[0].panes[0]
            .active_tab()
            .current_dir
            .clone();
        let second = app.open_window(0, Some(files.clone()));
        warm(&mut app, &ctx);
        mark_names(&mut app, second, 0, &["a.txt", "b.txt"]);
        let delete = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
            modifiers: shift(),
            events: vec![egui::Event::Key {
                key: egui::Key::Delete,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: shift(),
            }],
            ..Default::default()
        };
        let _ = ctx.run(delete, |ctx| app.handle_keyboard_shortcuts(ctx, second));
        let window_id = app.window_mgr.windows[second].window_id;
        match &app.modal {
            ModalDialog::ConfirmDelete {
                source,
                window_id: opened,
                targets,
                ..
            } => {
                assert_eq!(*source, super::DeleteOrigin::Selection);
                assert_eq!(*opened, window_id);
                assert_eq!(targets.len(), 2);
            }
            other => panic!("selection delete did not open from the second window: {other:?}"),
        }
        // Focus the confirm button while the window is still open. The next
        // frame is the confirm itself: cleanup of a closed secondary window
        // runs after the dialog, so this Enter still sees `open == false`.
        run(&mut app, &ctx);
        run(&mut app, &ctx);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Tab),
            egui::Modifiers::NONE,
            false,
        );
        assert_eq!(
            app.window_mgr.close_window(second),
            crate::tabs_windows::Closed::Secondary
        );
        assert!(
            app.window_mgr
                .windows
                .iter()
                .any(|window| window.window_id == window_id && !window.open),
            "close_window must leave the secondary window in the list"
        );
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Enter),
            egui::Modifiers::NONE,
            false,
        );
        run(&mut app, &ctx);
        let i18n = crate::i18n::I18n::new(app.config.language);
        assert_eq!(app.status_text, i18n.status_delete_tab_missing());
        assert!(matches!(app.modal, ModalDialog::None));
        for name in ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"] {
            assert!(
                files.join(name).exists(),
                "{name} was deleted after its window closed"
            );
        }
    }

    /// Every stored target is already gone: the dialog and the status use a
    /// sentence, and confirm removes nothing else.
    #[test]
    fn deleting_only_missing_files_says_they_were_already_gone() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt", "b.txt"]);
        press(&mut app, &ctx, Some(egui::Key::Delete), shift(), false);
        let gone_a = tmp.path().join("files").join("a.txt");
        let gone_b = tmp.path().join("files").join("b.txt");
        std::fs::remove_file(&gone_a).unwrap();
        std::fs::remove_file(&gone_b).unwrap();
        let i18n = crate::i18n::I18n::new(app.config.language);
        let phrase = i18n.delete_already_gone();
        let asked = shown_text(&mut app, &ctx);
        assert!(
            asked.iter().any(|text| text == phrase),
            "the dialog still counted zero items: {asked:?}"
        );
        assert!(
            !asked
                .iter()
                .any(|text| text == &i18n.dlg_delete_question(0)),
            "the zero-count question is still shown: {asked:?}"
        );
        let before = std::fs::read_dir(tmp.path().join("files")).unwrap().count();
        confirm_delete(&mut app, &ctx);
        let after = std::fs::read_dir(tmp.path().join("files")).unwrap().count();
        assert_eq!(before, after, "confirm deleted a file that was still there");
        assert_eq!(app.status_text, phrase);
        assert_ne!(app.status_text, i18n.status_deleted(0));
        assert!(!gone_a.exists());
        assert!(!gone_b.exists());
        for name in ["c.txt", "d.txt", "e.txt"] {
            assert!(tmp.path().join("files").join(name).exists(), "{name}");
        }
    }

    /// A path that is already gone stays on the card, marked apart from the
    /// paths that are still there.
    #[test]
    fn a_missing_file_is_marked_on_the_delete_card() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt", "b.txt"]);
        press(&mut app, &ctx, Some(egui::Key::Delete), shift(), false);
        let gone = tmp.path().join("files").join("a.txt");
        let kept = tmp.path().join("files").join("b.txt");
        std::fs::remove_file(&gone).unwrap();
        let i18n = crate::i18n::I18n::new(app.config.language);
        let asked = shown_text(&mut app, &ctx);
        let marker = i18n.delete_already_missing();
        let gone_label = gone.to_string_lossy().into_owned();
        let kept_label = kept.to_string_lossy().into_owned();
        assert_eq!(
            asked.iter().filter(|text| text.as_str() == marker).count(),
            1,
            "the missing path should be marked once: {asked:?}"
        );
        assert!(
            asked.iter().any(|text| text == &gone_label),
            "the missing path was dropped from the card: {asked:?}"
        );
        assert!(
            asked.iter().any(|text| text == &kept_label),
            "the file that is still there is not on the card: {asked:?}"
        );
        assert!(
            asked
                .iter()
                .any(|text| text == &i18n.dlg_delete_question(1)),
            "a file that is still there was left out of the count: {asked:?}"
        );
    }

    /// The card draws ten paths. The overflow line names how many of the rest
    /// are already gone, and stays the plain count when none of them are.
    #[test]
    fn the_overflow_line_counts_hidden_paths_that_are_already_gone() {
        let (_tmp, mut app) = many(15);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        tab_mut(&mut app, 0, 0).select_all_files();
        press(&mut app, &ctx, Some(egui::Key::Delete), shift(), false);
        let targets = match &app.modal {
            ModalDialog::ConfirmDelete { targets, .. } => targets.clone(),
            other => panic!("delete dialog did not open: {other:?}"),
        };
        assert!(
            targets.len() > 10,
            "the card has no hidden tail: {}",
            targets.len()
        );
        let i18n = crate::i18n::I18n::new(app.config.language);
        let hidden = targets.len() - 10;
        let plain = shown_text(&mut app, &ctx);
        assert!(
            plain
                .iter()
                .any(|text| text == &i18n.delete_hidden_rest(hidden, 0)),
            "the overflow line changed while every hidden path is still there: {plain:?}"
        );
        let shown_missing = targets[0].clone();
        let hidden_missing: Vec<_> = targets.iter().skip(10).take(2).cloned().collect();
        std::fs::remove_file(&shown_missing).unwrap();
        for path in &hidden_missing {
            std::fs::remove_file(path).unwrap();
        }
        let asked = shown_text(&mut app, &ctx);
        let line = i18n.delete_hidden_rest(hidden, hidden_missing.len());
        assert!(
            asked.iter().any(|text| text == &line),
            "hidden missing paths were left off the overflow line: {asked:?}"
        );
        assert!(
            !asked
                .iter()
                .any(|text| text == &i18n.delete_hidden_rest(hidden, 0)),
            "the overflow line ignored the hidden missing paths: {asked:?}"
        );
        assert_eq!(
            asked
                .iter()
                .filter(|text| text.as_str() == i18n.delete_already_missing())
                .count(),
            1,
            "a hidden path was marked on its own row: {asked:?}"
        );
        let shown_label = shown_missing.to_string_lossy().into_owned();
        assert!(
            asked.iter().any(|text| text == &shown_label),
            "the drawn missing path left the card: {asked:?}"
        );
        for path in targets.iter().take(10) {
            let label = path.to_string_lossy().into_owned();
            assert!(
                asked.iter().any(|text| text == &label),
                "a drawn path left the card: {label}"
            );
        }
        for path in targets.iter().skip(10) {
            let label = path.to_string_lossy().into_owned();
            assert!(
                asked.iter().all(|text| text != &label),
                "a hidden path was drawn on the card: {label}"
            );
        }
        match &app.modal {
            ModalDialog::ConfirmDelete { targets: now, .. } => {
                assert_eq!(now, &targets, "the card reordered the paths");
            }
            other => panic!("the delete dialog closed: {other:?}"),
        }
    }

    /// An AI result or a saved preview refreshes the list while the dialog is
    /// open. Paths that are already gone leave the list, so the intersection
    /// is empty. Confirm says they were already gone, not that zero items
    /// were deleted, and does not remove a file that is still there.
    #[test]
    fn a_refresh_that_drops_missing_paths_says_they_were_already_gone() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt", "b.txt"]);
        press(&mut app, &ctx, Some(egui::Key::Delete), shift(), false);
        let files = tmp.path().join("files");
        std::fs::remove_file(files.join("a.txt")).unwrap();
        std::fs::remove_file(files.join("b.txt")).unwrap();
        app.window_mgr.refresh_all_windows(false);
        let actionable = tab(&app, 0, 0).actionable_paths();
        assert!(
            !actionable.iter().any(|path| {
                matches!(
                    path.file_name().and_then(|name| name.to_str()),
                    Some("a.txt" | "b.txt")
                )
            }),
            "the missing paths are still in the intersection: {actionable:?}"
        );
        let i18n = crate::i18n::I18n::new(app.config.language);
        let asked = shown_text(&mut app, &ctx);
        assert!(
            asked.iter().any(|text| text == i18n.delete_already_gone()),
            "the question did not say the files were already gone: {asked:?}"
        );
        confirm_delete(&mut app, &ctx);
        assert_eq!(app.status_text, i18n.delete_already_gone());
        assert_ne!(app.status_text, i18n.status_deleted(0));
        assert_ne!(app.status_text, i18n.delete_no_longer_listed());
        for name in ["c.txt", "d.txt", "e.txt"] {
            assert!(files.join(name).exists(), "{name} was deleted");
        }
        assert!(!files.join("a.txt").exists());
        assert!(!files.join("b.txt").exists());
    }

    /// The same refresh drops a path from the list while the file is still on
    /// disk, so the intersection is empty. Confirm must not delete it, and
    /// must not report a zero count or that it was already gone.
    #[test]
    fn a_refresh_that_drops_listed_paths_says_they_left_the_list() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        let secret = tmp.path().join("files").join(".secret");
        std::fs::write(&secret, b"x").unwrap();
        app.config.layout.show_hidden_files = true;
        app.window_mgr.refresh_all_windows(true);
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &[".secret"]);
        press(&mut app, &ctx, Some(egui::Key::Delete), shift(), false);
        match &app.modal {
            ModalDialog::ConfirmDelete { targets, .. } => {
                assert_eq!(targets.len(), 1);
                assert_eq!(targets[0], secret);
            }
            other => panic!("delete dialog did not open: {other:?}"),
        }
        app.config.layout.show_hidden_files = false;
        app.window_mgr.refresh_all_windows(false);
        assert!(
            tab(&app, 0, 0)
                .entries
                .iter()
                .all(|entry| entry.name != ".secret"),
            "the file is still shown"
        );
        assert!(
            tab(&app, 0, 0)
                .actionable_paths()
                .iter()
                .all(|path| path != &secret),
            "the file that left the list is still actionable"
        );
        assert!(secret.exists());
        let i18n = crate::i18n::I18n::new(app.config.language);
        confirm_delete(&mut app, &ctx);
        assert_eq!(app.status_text, i18n.delete_no_longer_listed());
        assert_ne!(app.status_text, i18n.delete_already_gone());
        assert_ne!(app.status_text, i18n.status_deleted(0));
        assert!(secret.exists(), "confirm deleted a file that left the list");
        for name in ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"] {
            assert!(
                tmp.path().join("files").join(name).exists(),
                "{name} was deleted"
            );
        }
    }

    /// The question uses the same reach as confirm. A file that left the list
    /// but is still on disk is not asked about as a delete, and confirming
    /// repeats that reason. The permanent-delete button is not offered.
    #[test]
    fn the_question_and_the_result_agree_when_files_leave_the_list() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        let secret = tmp.path().join("files").join(".secret");
        std::fs::write(&secret, b"x").unwrap();
        app.config.layout.show_hidden_files = true;
        app.window_mgr.refresh_all_windows(true);
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &[".secret"]);
        press(&mut app, &ctx, Some(egui::Key::Delete), shift(), false);
        app.config.layout.show_hidden_files = false;
        app.window_mgr.refresh_all_windows(false);
        assert!(secret.exists());
        assert!(tab(&app, 0, 0)
            .actionable_paths()
            .iter()
            .all(|path| path != &secret));
        let i18n = crate::i18n::I18n::new(app.config.language);
        let phrase = i18n.delete_no_longer_listed().to_string();
        let asked = shown_text(&mut app, &ctx);
        assert!(
            asked.iter().any(|text| text == &phrase),
            "the question did not say the file left the list: {asked:?}"
        );
        assert!(
            !asked
                .iter()
                .any(|text| text == &i18n.dlg_delete_question(1)),
            "the question still asked to delete a file that left the list: {asked:?}"
        );
        assert!(
            !asked.iter().any(|text| text == i18n.dlg_delete_button()),
            "an empty intersection still offered a permanent delete: {asked:?}"
        );
        // The window chrome is also named Close. This is the dialog's own
        // confirm button, the one Tab reaches after Cancel.
        assert_eq!(
            confirm_button_label(&mut app, &ctx).as_deref(),
            Some(i18n.common_close()),
            "the confirm button is not Close"
        );
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Enter),
            egui::Modifiers::NONE,
            false,
        );
        run(&mut app, &ctx);
        assert_eq!(app.status_text, phrase);
        assert_ne!(app.status_text, i18n.delete_already_gone());
        assert_ne!(app.status_text, i18n.status_deleted(0));
        assert!(secret.exists(), "confirm deleted a file that left the list");
    }

    /// Every target is already gone and a refresh dropped it from the list.
    /// The question, the button, and the status all say nothing was deleted
    /// because the files are gone — not that zero items were deleted.
    #[test]
    fn the_question_and_the_result_agree_when_every_file_is_already_gone() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt", "b.txt"]);
        press(&mut app, &ctx, Some(egui::Key::Delete), shift(), false);
        let files = tmp.path().join("files");
        std::fs::remove_file(files.join("a.txt")).unwrap();
        std::fs::remove_file(files.join("b.txt")).unwrap();
        app.window_mgr.refresh_all_windows(false);
        let i18n = crate::i18n::I18n::new(app.config.language);
        let phrase = i18n.delete_already_gone().to_string();
        let asked = shown_text(&mut app, &ctx);
        assert!(
            asked.iter().any(|text| text == &phrase),
            "the question did not say the files were already gone: {asked:?}"
        );
        assert!(
            !asked.iter().any(
                |text| text == &i18n.dlg_delete_question(0) || text == i18n.dlg_delete_button()
            ),
            "an empty intersection still looked like a delete: {asked:?}"
        );
        assert!(
            !asked
                .iter()
                .any(|text| text == i18n.delete_no_longer_listed()),
            "files that are gone were described as having left the list: {asked:?}"
        );
        confirm_delete(&mut app, &ctx);
        assert_eq!(app.status_text, phrase);
        assert_ne!(app.status_text, i18n.status_deleted(0));
        assert!(!files.join("a.txt").exists());
        assert!(!files.join("b.txt").exists());
        for name in ["c.txt", "d.txt", "e.txt"] {
            assert!(files.join(name).exists(), "{name} was deleted");
        }
    }

    /// A closed secondary window is zero paths. The question says the tab is
    /// gone, and confirm says the same thing and deletes nothing.
    #[test]
    fn the_question_and_the_result_agree_when_its_window_is_closed() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let files = app.window_mgr.windows[0].panes[0]
            .active_tab()
            .current_dir
            .clone();
        let second = app.open_window(0, Some(files.clone()));
        warm(&mut app, &ctx);
        mark_names(&mut app, second, 0, &["a.txt", "b.txt"]);
        let delete = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
            modifiers: shift(),
            events: vec![egui::Event::Key {
                key: egui::Key::Delete,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: shift(),
            }],
            ..Default::default()
        };
        let _ = ctx.run(delete, |ctx| app.handle_keyboard_shortcuts(ctx, second));
        assert!(matches!(app.modal, ModalDialog::ConfirmDelete { .. }));
        assert_eq!(
            app.window_mgr.close_window(second),
            crate::tabs_windows::Closed::Secondary
        );
        let i18n = crate::i18n::I18n::new(app.config.language);
        let phrase = i18n.status_delete_tab_missing().to_string();
        let asked = shown_text(&mut app, &ctx);
        assert!(
            asked.iter().any(|text| text == &phrase),
            "the question still asked to delete after the window closed: {asked:?}"
        );
        assert!(
            !asked.iter().any(|text| {
                text == &i18n.dlg_delete_question(2) || text == i18n.dlg_delete_button()
            }),
            "a closed window still looked like a delete: {asked:?}"
        );
        confirm_delete(&mut app, &ctx);
        assert_eq!(app.status_text, phrase);
        assert!(matches!(app.modal, ModalDialog::None));
        for name in ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"] {
            assert!(
                files.join(name).exists(),
                "{name} was deleted after its window closed"
            );
        }
    }

    /// Every `delete_path` fails. The status names that count, not "deleted 0".
    #[cfg(unix)]
    #[test]
    fn a_delete_that_fails_for_every_file_reports_the_failures() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt", "b.txt"]);
        press(&mut app, &ctx, Some(egui::Key::Delete), shift(), false);
        let files = tmp.path().join("files");
        let Some(_readonly) = crate::test_perm::readonly_dir_or_skip(
            &files,
            "a_delete_that_fails_for_every_file_reports_the_failures",
        ) else {
            return;
        };
        let i18n = crate::i18n::I18n::new(app.config.language);
        let asked = shown_text(&mut app, &ctx);
        assert!(
            asked
                .iter()
                .any(|text| text == &i18n.dlg_delete_question(2)),
            "the question changed before the delete was attempted: {asked:?}"
        );
        confirm_delete(&mut app, &ctx);
        assert_eq!(app.status_text, i18n.status_delete_failed(2));
        assert_ne!(app.status_text, i18n.status_deleted(0));
        assert_ne!(app.status_text, i18n.status_delete_partial(0, 2));
        assert!(files.join("a.txt").exists());
        assert!(files.join("b.txt").exists());
        for name in ["c.txt", "d.txt", "e.txt"] {
            assert!(files.join(name).exists(), "{name}");
        }
    }

    /// One path is deleted and one `delete_path` fails. The status names both.
    #[cfg(unix)]
    #[test]
    fn a_delete_that_fails_for_some_files_reports_both_counts() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let files = tmp.path().join("files");
        let locked = files.join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::write(locked.join("stuck.txt"), b"x").unwrap();
        app.window_mgr.refresh_all_windows(false);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt", "locked"]);
        press(&mut app, &ctx, Some(egui::Key::Delete), shift(), false);
        let Some(_readonly) = crate::test_perm::readonly_dir_or_skip(
            &locked,
            "a_delete_that_fails_for_some_files_reports_both_counts",
        ) else {
            return;
        };
        let i18n = crate::i18n::I18n::new(app.config.language);
        let asked = shown_text(&mut app, &ctx);
        assert!(
            asked
                .iter()
                .any(|text| text == &i18n.dlg_delete_question(2)),
            "the question did not count both paths: {asked:?}"
        );
        confirm_delete(&mut app, &ctx);
        assert_eq!(app.status_text, i18n.status_delete_partial(1, 1));
        assert_ne!(app.status_text, i18n.status_deleted(1));
        assert_ne!(app.status_text, i18n.status_deleted(0));
        assert_ne!(app.status_text, i18n.status_delete_failed(1));
        assert!(
            !files.join("a.txt").exists(),
            "the writable file was not deleted"
        );
        assert!(
            locked.join("stuck.txt").exists(),
            "the file in the locked directory was deleted"
        );
        for name in ["b.txt", "c.txt", "d.txt", "e.txt"] {
            assert!(files.join(name).exists(), "{name}");
        }
    }

    fn undo(app: &mut AiCommanderApp, ctx: &egui::Context) {
        press(app, ctx, Some(egui::Key::Z), primary(), false);
    }

    /// Delete moves the marked file to the trash with no dialog. Ctrl+Z puts
    /// the same bytes back.
    #[test]
    fn delete_sends_the_file_to_the_trash_and_undo_puts_it_back() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt"]);
        let file = tmp.path().join("files").join("a.txt");
        let bytes = std::fs::read(&file).unwrap();
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        assert!(matches!(app.modal, ModalDialog::None));
        assert!(!file.exists(), "Delete left the file in place");
        let i18n = crate::i18n::I18n::new(app.config.language);
        assert_eq!(app.status_text, i18n.status_trashed(1));
        undo(&mut app, &ctx);
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        assert_eq!(app.status_text, i18n.status_restored(1));
    }

    /// Several marked files go together, and one undo brings all of them back.
    #[test]
    fn delete_trashes_every_marked_file_and_undo_restores_them() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt", "c.txt", "e.txt"]);
        let files = tmp.path().join("files");
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        assert!(matches!(app.modal, ModalDialog::None));
        for name in ["a.txt", "c.txt", "e.txt"] {
            assert!(!files.join(name).exists(), "{name} stayed");
        }
        assert!(files.join("b.txt").exists());
        assert!(files.join("d.txt").exists());
        assert_eq!(
            app.status_text,
            crate::i18n::I18n::new(app.config.language).status_trashed(3)
        );
        undo(&mut app, &ctx);
        for name in ["a.txt", "c.txt", "e.txt", "b.txt", "d.txt"] {
            assert!(files.join(name).exists(), "{name} did not come back");
        }
    }

    /// A folder goes to the trash with what is inside it, and undo restores both.
    #[test]
    fn delete_trashes_a_folder_and_undo_restores_it() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let folder = tmp.path().join("files").join("pack");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("in.txt"), b"inside").unwrap();
        app.window_mgr.refresh_all_windows(false);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["pack"]);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        assert!(!folder.exists(), "the folder stayed");
        undo(&mut app, &ctx);
        assert_eq!(std::fs::read(folder.join("in.txt")).unwrap(), b"inside");
    }

    /// Shift+Delete asks, then deletes for good. Undo does not bring it back.
    #[test]
    fn shift_delete_asks_then_deletes_for_good() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt"]);
        let file = tmp.path().join("files").join("a.txt");
        press(&mut app, &ctx, Some(egui::Key::Delete), shift(), false);
        assert!(
            file.exists(),
            "Shift+Delete removed the file before confirm"
        );
        assert!(matches!(app.modal, ModalDialog::ConfirmDelete { .. }));
        let i18n = crate::i18n::I18n::new(app.config.language);
        let asked = shown_text(&mut app, &ctx);
        let permanent = i18n.dlg_delete_question(1);
        assert!(
            asked.iter().any(|text| text == &permanent),
            "the question is not the permanent-delete one: {asked:?}"
        );
        assert!(
            asked
                .iter()
                .all(|text| !text.contains("휴지통으로 보낼 수 없습니다")),
            "the no-trash sentence was shown for Shift+Delete: {asked:?}"
        );
        confirm_delete(&mut app, &ctx);
        assert!(!file.exists());
        assert_eq!(app.status_text, i18n.status_deleted(1));
        undo(&mut app, &ctx);
        assert!(!file.exists(), "undo restored a permanent delete");
        assert_eq!(
            app.status_text,
            i18n.status_nothing_to_undo(),
            "empty Ctrl+Z should name the trash, rename, and organize"
        );
    }

    /// F8 matches Delete: the file goes to the trash, and Shift+F8 asks first.
    #[test]
    fn f8_sends_the_file_to_the_trash_and_shift_f8_asks() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt"]);
        let file = tmp.path().join("files").join("a.txt");
        let bytes = std::fs::read(&file).unwrap();
        press(
            &mut app,
            &ctx,
            Some(egui::Key::F8),
            egui::Modifiers::NONE,
            false,
        );
        assert!(matches!(app.modal, ModalDialog::None));
        assert!(!file.exists(), "F8 left the file in place");
        undo(&mut app, &ctx);
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        mark_names(&mut app, 0, 0, &["a.txt"]);
        press(&mut app, &ctx, Some(egui::Key::F8), shift(), false);
        assert!(file.exists(), "Shift+F8 removed the file before confirm");
        assert!(matches!(app.modal, ModalDialog::ConfirmDelete { .. }));
        let asked = shown_text(&mut app, &ctx);
        assert!(
            asked
                .iter()
                .any(|text| text.contains("영구적으로 삭제하시겠습니까")),
            "Shift+F8 did not ask to delete permanently: {asked:?}"
        );
    }

    /// The bottom F8 button uses the same trash move as the key.
    #[test]
    fn the_f8_button_sends_the_selection_to_the_trash() {
        let (tmp, mut app) = sample(PaneOrientation::HorizontalDual);
        app.config.layout.show_function_key_bar = true;
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["b.txt"]);
        let label = crate::i18n::I18n::new(app.config.language).fn_f8_delete();
        assert!(label.contains("휴지통"), "{label}");
        click_named(
            &mut app,
            &ctx,
            label,
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        assert!(!tmp.path().join("files").join("b.txt").exists());
        assert!(tmp.path().join("files").join("a.txt").exists());
        assert!(matches!(app.modal, ModalDialog::None));
    }

    /// A volume with no trash asks, and Cancel leaves the file. Confirm then
    /// deletes it for good.
    #[test]
    fn a_volume_without_a_trash_asks_before_a_permanent_delete() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let root = tmp.path().join("no-bin");
        std::fs::create_dir(&root).unwrap();
        let _guard = crate::trash::override_bin(root, false);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt"]);
        let file = tmp.path().join("files").join("a.txt");
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        assert!(file.exists());
        let i18n = crate::i18n::I18n::new(app.config.language);
        let asked = shown_text(&mut app, &ctx);
        let question = i18n.dlg_no_bin_question(1, 0);
        assert!(
            asked.iter().any(|text| text == &question),
            "the no-trash question was not shown: {asked:?}"
        );
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Escape),
            egui::Modifiers::NONE,
            false,
        );
        assert!(file.exists(), "Cancel deleted the file");
        assert!(matches!(app.modal, ModalDialog::None));
        ctx.memory_mut(|mem| mem.stop_text_input());
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        confirm_delete(&mut app, &ctx);
        assert!(!file.exists(), "confirm left a file that has no trash");
        undo(&mut app, &ctx);
        assert!(!file.exists(), "undo restored a permanent delete");
    }

    /// `renameat2` reports `EINVAL` after the volume looked usable. Cancel
    /// deletes nothing. Confirm deletes the file for good.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_unsupported_rename_asks_before_a_permanent_delete() {
        struct RestoreEnv {
            previous: Option<std::ffi::OsString>,
        }
        impl Drop for RestoreEnv {
            fn drop(&mut self) {
                // SAFETY: `hold_xdg` keeps the other test that writes
                // `XDG_DATA_HOME` off this thread. The previous value is
                // restored before the lock drops.
                unsafe {
                    match self.previous.take() {
                        Some(value) => std::env::set_var("XDG_DATA_HOME", value),
                        None => std::env::remove_var("XDG_DATA_HOME"),
                    }
                }
            }
        }
        let _xdg = hold_xdg();
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let data = tmp.path().join("xdg");
        let restore = RestoreEnv {
            previous: std::env::var_os("XDG_DATA_HOME"),
        };
        // SAFETY: see `RestoreEnv`. The directory is empty and owned by this user.
        unsafe { std::env::set_var("XDG_DATA_HOME", &data) };
        let _system = crate::trash::use_system_trash();
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt"]);
        let file = tmp.path().join("files").join("a.txt");
        let bytes = std::fs::read(&file).unwrap();
        {
            let _inject = crate::trash::inject_rename_error(libc::EINVAL);
            press(
                &mut app,
                &ctx,
                Some(egui::Key::Delete),
                egui::Modifiers::NONE,
                false,
            );
        }
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        let i18n = crate::i18n::I18n::new(app.config.language);
        let asked = shown_text(&mut app, &ctx);
        let question = i18n.dlg_no_bin_question(1, 0);
        assert!(
            asked.iter().any(|text| text == &question),
            "an unsupported rename did not ask: {asked:?}"
        );
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Escape),
            egui::Modifiers::NONE,
            false,
        );
        assert_eq!(
            std::fs::read(&file).unwrap(),
            bytes,
            "Cancel deleted the file"
        );
        assert!(matches!(app.modal, ModalDialog::None));
        ctx.memory_mut(|mem| mem.stop_text_input());
        {
            let _inject = crate::trash::inject_rename_error(libc::EINVAL);
            press(
                &mut app,
                &ctx,
                Some(egui::Key::Delete),
                egui::Modifiers::NONE,
                false,
            );
        }
        confirm_delete(&mut app, &ctx);
        assert!(
            !file.exists(),
            "confirm left the file status={} modal={:?} ids={}",
            app.status_text,
            app.modal,
            app.confirm_ids.len()
        );
        undo(&mut app, &ctx);
        assert!(!file.exists(), "undo restored a permanent delete");
        drop(restore);
    }

    /// Yes deletes only the file whose id was recorded when the dialog opened.
    #[test]
    fn a_stamp_without_an_id_does_not_authorize_a_delete() {
        let (tmp, _app) = sample(PaneOrientation::SinglePane);
        let file = tmp.path().join("files").join("a.txt");
        let stamp = crate::fs_engine::EntryStamp::capture(&file).unwrap();
        assert!(super::confirmed_stamp_matches(Some(&stamp), &file));
        assert!(!super::confirmed_stamp_matches(
            Some(&stamp.clone().without_identity()),
            &file
        ));
        assert!(!super::confirmed_stamp_matches(None, &file));
        let aside = tmp.path().join("files").join("a-aside.txt");
        std::fs::rename(&file, &aside).unwrap();
        std::fs::write(&file, b"swapped").unwrap();
        assert!(!super::confirmed_stamp_matches(Some(&stamp), &file));
    }

    /// The no-bin question is already open. Replacing the file, then Yes,
    /// leaves the new file. A volume that gives no id is not deleted either.
    #[test]
    fn a_yes_after_the_file_is_replaced_does_not_delete_the_new_one() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let file = tmp.path().join("files").join("a.txt");
        let _no_bin = crate::trash::override_no_bin_under(file.clone());
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt"]);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        let aside = file.with_file_name("a-aside.txt");
        std::fs::rename(&file, &aside).unwrap();
        std::fs::write(&file, b"swapped").unwrap();
        confirm_delete(&mut app, &ctx);
        assert_eq!(std::fs::read(&file).unwrap(), b"swapped");
        let i18n = crate::i18n::I18n::new(app.config.language);
        assert_eq!(app.status_text, i18n.status_delete_not_same(1));
    }

    #[test]
    fn a_yes_without_a_file_id_does_not_delete() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let file = tmp.path().join("files").join("a.txt");
        let bytes = std::fs::read(&file).unwrap();
        let _no_bin = crate::trash::override_no_bin_under(file.clone());
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt"]);
        let _hide = crate::fs_engine::HideFileIds::arm();
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        confirm_delete(&mut app, &ctx);
        assert_eq!(std::fs::read(&file).unwrap(), bytes);
        let i18n = crate::i18n::I18n::new(app.config.language);
        assert_eq!(app.status_text, i18n.status_delete_not_same(1));
    }

    #[cfg(target_os = "linux")]
    fn swap_info_for_a_link(trash: &std::path::Path) {
        let info = trash.join("info");
        std::fs::rename(&info, trash.join("info-held")).unwrap();
        let elsewhere = trash.join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &info).unwrap();
    }

    #[cfg(target_os = "linux")]
    fn swap_files_for_a_link(trash: &std::path::Path) {
        let files = trash.join("files");
        std::fs::rename(&files, trash.join("files-held")).unwrap();
        let elsewhere = trash.join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &files).unwrap();
    }

    /// `XDG_DATA_HOME` is process-global. The two tests that set it take this.
    #[cfg(target_os = "linux")]
    fn hold_xdg() -> std::sync::MutexGuard<'static, ()> {
        static XDG: std::sync::Mutex<()> = std::sync::Mutex::new(());
        XDG.lock().unwrap_or_else(|err| err.into_inner())
    }

    #[cfg(target_os = "linux")]
    fn press_delete(app: &mut AiCommanderApp, ctx: &egui::Context) {
        ctx.memory_mut(|mem| mem.stop_text_input());
        press(
            app,
            ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
    }

    #[cfg(target_os = "linux")]
    fn assert_trash_refused(app: &AiCommanderApp, file: &std::path::Path, bytes: &[u8]) {
        assert!(
            matches!(app.modal, ModalDialog::None),
            "a refused trash opened a delete dialog: {:?}",
            app.modal
        );
        assert_eq!(std::fs::read(file).unwrap(), bytes);
        let i18n = crate::i18n::I18n::new(app.config.language);
        assert_eq!(app.status_text, i18n.status_trash_failed(1));
    }

    /// A link, another user's directory, a failed readiness check, a failed
    /// owner check, and a permission error leave the file and do not ask to
    /// delete it for good.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_refused_trash_does_not_ask_to_delete() {
        struct RestoreEnv {
            previous: Option<std::ffi::OsString>,
        }
        impl Drop for RestoreEnv {
            fn drop(&mut self) {
                // SAFETY: `hold_xdg` keeps the other test that writes
                // `XDG_DATA_HOME` off this thread. The previous value is
                // restored before the lock drops.
                unsafe {
                    match self.previous.take() {
                        Some(value) => std::env::set_var("XDG_DATA_HOME", value),
                        None => std::env::remove_var("XDG_DATA_HOME"),
                    }
                }
            }
        }
        struct WritableAgain(std::path::PathBuf);
        impl Drop for WritableAgain {
            fn drop(&mut self) {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
            }
        }
        let _xdg = hold_xdg();
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let restore = RestoreEnv {
            previous: std::env::var_os("XDG_DATA_HOME"),
        };
        let _system = crate::trash::use_system_trash();
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt"]);
        let file = tmp.path().join("files").join("a.txt");
        let bytes = std::fs::read(&file).unwrap();
        let xdg = |name: &str| {
            let data = tmp.path().join(name);
            std::fs::create_dir_all(&data).unwrap();
            // SAFETY: see `RestoreEnv`. Each directory is empty and owned here.
            unsafe { std::env::set_var("XDG_DATA_HOME", &data) };
            data
        };

        let data = xdg("xdg-link");
        let elsewhere = data.join("elsewhere");
        std::fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, data.join("Trash")).unwrap();
        press_delete(&mut app, &ctx);
        assert_trash_refused(&app, &file, &bytes);

        let _data = xdg("xdg-ready");
        {
            let _hook = crate::trash::before_place_rename(swap_info_for_a_link);
            press_delete(&mut app, &ctx);
        }
        assert_trash_refused(&app, &file, &bytes);

        let _data = xdg("xdg-files");
        {
            let _hook = crate::trash::after_place_ready(swap_files_for_a_link);
            press_delete(&mut app, &ctx);
        }
        assert_trash_refused(&app, &file, &bytes);

        let _data = xdg("xdg-fd");
        {
            let _hook = crate::trash::after_place_ready(crate::trash::mark_files_foreign);
            press_delete(&mut app, &ctx);
        }
        assert_trash_refused(&app, &file, &bytes);

        let _data = xdg("xdg-owner");
        {
            let _foreign = crate::trash::force_foreign_dir();
            press_delete(&mut app, &ctx);
        }
        assert_trash_refused(&app, &file, &bytes);

        let data = xdg("xdg-perm");
        let _mode = WritableAgain(data.clone());
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o555)).unwrap();
        press_delete(&mut app, &ctx);
        assert_trash_refused(&app, &file, &bytes);
        drop(restore);
    }

    /// One file can go to the trash and one cannot. Nothing moves until the
    /// warning is confirmed. Cancel keeps both. Confirm trashes one and
    /// deletes the other for good, and undo restores only the trashed file.
    #[test]
    fn a_mixed_selection_waits_for_the_no_trash_warning() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let files = tmp.path().join("files");
        let kept = files.join("a.txt");
        let permanent = files.join("b.txt");
        let _guard = crate::trash::override_no_bin_under(permanent.clone());
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt", "b.txt"]);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        assert!(kept.exists() && permanent.exists());
        let i18n = crate::i18n::I18n::new(app.config.language);
        let asked = shown_text(&mut app, &ctx);
        let question = i18n.dlg_no_bin_question(1, 1);
        assert!(
            asked.iter().any(|text| text == &question),
            "the mixed question was not shown: {asked:?}"
        );
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Escape),
            egui::Modifiers::NONE,
            false,
        );
        assert!(kept.exists() && permanent.exists(), "Cancel moved a file");
        ctx.memory_mut(|mem| mem.stop_text_input());
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        confirm_delete(&mut app, &ctx);
        assert!(!kept.exists(), "the file with a trash was not moved");
        assert!(
            !permanent.exists(),
            "the file without a trash was not deleted"
        );
        undo(&mut app, &ctx);
        assert!(kept.exists(), "undo did not restore the trashed file");
        assert!(
            !permanent.exists(),
            "undo restored a file that was permanently deleted"
        );
    }

    /// The no-bin file is deleted outside the app. Yes stays focused because
    /// the row is still listed, but it must not move the file that has a trash.
    #[test]
    fn a_yes_after_the_no_bin_file_vanishes_does_not_trash_the_other() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let files = tmp.path().join("files");
        let kept = files.join("a.txt");
        let permanent = files.join("b.txt");
        let bytes = std::fs::read(&kept).unwrap();
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let _guard = crate::trash::override_no_bin_under(permanent.clone());
        mark_names(&mut app, 0, 0, &["a.txt", "b.txt"]);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        std::fs::remove_file(&permanent).unwrap();
        confirm_delete(&mut app, &ctx);
        assert_eq!(std::fs::read(&kept).unwrap(), bytes);
        assert!(!permanent.exists());
        drop(_guard);
    }

    /// After a refresh the dialog is Close, not Yes. Close must not move the
    /// file that was waiting for a trash.
    #[test]
    fn a_close_after_the_no_bin_file_leaves_the_list_does_not_trash_the_other() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let files = tmp.path().join("files");
        let kept = files.join("a.txt");
        let permanent = files.join("b.txt");
        let bytes = std::fs::read(&kept).unwrap();
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let _guard = crate::trash::override_no_bin_under(permanent.clone());
        mark_names(&mut app, 0, 0, &["a.txt", "b.txt"]);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        std::fs::remove_file(&permanent).unwrap();
        tab_mut(&mut app, 0, 0).refresh(false);
        confirm_delete(&mut app, &ctx);
        assert_eq!(std::fs::read(&kept).unwrap(), bytes);
        drop(_guard);
    }

    /// The original name is taken again. Undo asks with that name, and does not
    /// open the conflict list or show the stored trash path.
    #[test]
    fn undo_asks_replace_skip_or_cancel_when_the_name_is_taken() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt"]);
        let file = tmp.path().join("files").join("a.txt");
        let original = std::fs::read(&file).unwrap();
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        std::fs::write(&file, b"new").unwrap();
        undo(&mut app, &ctx);
        assert_eq!(std::fs::read(&file).unwrap(), b"new");
        assert!(
            app.needle3.pending_conflicts.is_empty(),
            "a trash restore opened the conflict list"
        );
        assert!(matches!(app.modal, ModalDialog::TrashRestore { .. }));
        let asked = shown_text(&mut app, &ctx);
        assert!(
            asked.iter().any(|text| text.contains("a.txt")),
            "the question did not use the original name: {asked:?}"
        );
        assert!(
            asked.iter().all(|text| !text.contains("$R")),
            "the stored trash name was shown: {asked:?}"
        );
        click_named(
            &mut app,
            &ctx,
            "바꾸기",
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        assert_eq!(std::fs::read(&file).unwrap(), original);
        assert!(matches!(app.modal, ModalDialog::None));
        let Some(super::TrashUndoBatch {
            kind: super::TrashUndoKind::Recorded(items),
            ..
        }) = app.trash_undo.last()
        else {
            panic!("replace did not keep a trash undo for the file that was there");
        };
        assert_eq!(
            std::fs::read(&items[0].stored).unwrap(),
            b"new",
            "replace deleted the file that was there instead of trashing it"
        );
        assert_eq!(std::fs::read(&file).unwrap(), original);
    }

    /// Replace trashes the file that is there. When that trash fails and the
    /// name is already empty, the trash copy is not restored over it.
    #[test]
    fn a_failed_replace_does_not_restore_when_the_name_is_already_empty() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt"]);
        let file = tmp.path().join("files").join("a.txt");
        let original = std::fs::read(&file).unwrap();
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        std::fs::write(&file, b"new").unwrap();
        undo(&mut app, &ctx);
        assert!(matches!(app.modal, ModalDialog::TrashRestore { .. }));
        let _fail = crate::trash::override_fail_gone();
        click_named(
            &mut app,
            &ctx,
            "바꾸기",
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        drop(_fail);
        assert!(!file.exists(), "the failed trash left the occupant");
        assert_ne!(
            std::fs::read(&file).unwrap_or_default(),
            original,
            "restore continued after the trash of the occupant failed"
        );
    }

    /// The name this question recorded, replaced by a directory the dialog did
    /// not see. The directory keeps a child so a `remove_dir_all` is obvious.
    fn plant_unseen_folder(path: &std::path::Path) {
        let aside = path.with_extension("aside");
        std::fs::rename(path, &aside).unwrap();
        std::fs::create_dir(path).unwrap();
        std::fs::write(path.join("keep.txt"), b"folder").unwrap();
    }

    fn trash_copy(app: &AiCommanderApp) -> std::path::PathBuf {
        match &app.modal {
            ModalDialog::TrashRestore { pending, .. } => pending[0].stored.clone(),
            other => panic!("the restore question is not open: {other:?}"),
        }
    }

    /// The permanent-delete question is open. Replacing the name with a folder
    /// and pressing Yes leaves that folder and the trash copy.
    #[test]
    fn a_yes_after_the_restore_name_is_replaced_does_not_delete_the_new_one() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt"]);
        let file = tmp.path().join("files").join("a.txt");
        let original = std::fs::read(&file).unwrap();
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        std::fs::write(&file, b"occupant").unwrap();
        undo(&mut app, &ctx);
        let stored = trash_copy(&app);
        assert_eq!(std::fs::read(&stored).unwrap(), original);
        let _no_bin = crate::trash::override_no_bin_under(file.clone());
        click_named(
            &mut app,
            &ctx,
            "바꾸기",
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        match &app.modal {
            ModalDialog::TrashRestore { ask_permanent, .. } => {
                assert!(*ask_permanent, "the no-bin question did not open");
            }
            other => panic!("the restore question closed: {other:?}"),
        }
        plant_unseen_folder(&file);
        click_named(
            &mut app,
            &ctx,
            "예",
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        assert_eq!(std::fs::read(file.join("keep.txt")).unwrap(), b"folder");
        assert_eq!(std::fs::read(&stored).unwrap(), original);
        let i18n = crate::i18n::I18n::new(app.config.language);
        assert_eq!(app.status_text, i18n.status_delete_not_same(1));
    }

    /// Yes on a replaced name closes the permanent question and forgets the old
    /// id. A second confirm still does not delete the new folder.
    #[test]
    fn a_changed_restore_name_drops_the_permanent_question() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt"]);
        let file = tmp.path().join("files").join("a.txt");
        let original = std::fs::read(&file).unwrap();
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        std::fs::write(&file, b"occupant").unwrap();
        undo(&mut app, &ctx);
        let stored = trash_copy(&app);
        let _no_bin = crate::trash::override_no_bin_under(file.clone());
        click_named(
            &mut app,
            &ctx,
            "바꾸기",
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        plant_unseen_folder(&file);
        click_named(
            &mut app,
            &ctx,
            "예",
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        match &app.modal {
            ModalDialog::TrashRestore {
                ask_permanent,
                occupant,
                ..
            } => {
                assert!(
                    !ask_permanent,
                    "the permanent question stayed after the name changed"
                );
                assert!(
                    occupant.is_none(),
                    "the old file id stayed after the name changed"
                );
            }
            other => panic!("the restore question closed: {other:?}"),
        }
        assert_eq!(std::fs::read(file.join("keep.txt")).unwrap(), b"folder");
        assert_eq!(std::fs::read(&stored).unwrap(), original);
        click_named(
            &mut app,
            &ctx,
            "바꾸기",
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        assert_eq!(std::fs::read(file.join("keep.txt")).unwrap(), b"folder");
        assert_eq!(std::fs::read(&stored).unwrap(), original);
        match &app.modal {
            ModalDialog::TrashRestore {
                ask_permanent,
                occupant,
                ..
            } => {
                assert!(!ask_permanent, "the second confirm asked to delete");
                assert!(
                    occupant.is_none(),
                    "the second confirm recorded the new file"
                );
            }
            other => panic!("the restore question closed: {other:?}"),
        }
    }

    fn restore_queue(
        app: &AiCommanderApp,
    ) -> (
        bool,
        Option<crate::fs_engine::EntryStamp>,
        Vec<crate::trash::Trashed>,
    ) {
        match &app.modal {
            ModalDialog::TrashRestore {
                ask_permanent,
                occupant,
                pending,
            } => (*ask_permanent, occupant.clone(), pending.clone()),
            other => panic!("the restore question is not open: {other:?}"),
        }
    }

    /// Two names are waiting. The first name changes, then skip and cancel each
    /// leave that new file and its trash copy. After skip, replacing the next
    /// name does not touch the path that changed.
    #[test]
    fn a_changed_name_stays_when_the_queue_skips_or_cancels() {
        fn open_two(tmp: &std::path::Path, app: &mut AiCommanderApp, ctx: &egui::Context) {
            warm(app, ctx);
            mark_names(app, 0, 0, &["a.txt", "b.txt"]);
            press(
                app,
                ctx,
                Some(egui::Key::Delete),
                egui::Modifiers::NONE,
                false,
            );
            std::fs::write(tmp.join("files").join("a.txt"), b"occ-a").unwrap();
            std::fs::write(tmp.join("files").join("b.txt"), b"occ-b").unwrap();
            undo(app, ctx);
        }

        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        open_two(tmp.path(), &mut app, &ctx);
        let (_ask, _occupant, pending) = restore_queue(&app);
        assert_eq!(pending.len(), 2, "the queue did not hold both names");
        let first = pending[0].original.clone();
        let first_copy = pending[0].stored.clone();
        let first_bytes = std::fs::read(&first_copy).unwrap();
        let second = pending[1].original.clone();
        let second_bytes = std::fs::read(&pending[1].stored).unwrap();
        assert_ne!(first, second);
        plant_unseen_folder(&first);
        click_named(
            &mut app,
            &ctx,
            "바꾸기",
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        let (ask, occupant, pending) = restore_queue(&app);
        assert!(!ask, "the changed name kept the permanent question");
        assert!(occupant.is_none(), "the changed name kept the old id");
        assert_eq!(pending.len(), 2);
        assert_eq!(std::fs::read(first.join("keep.txt")).unwrap(), b"folder");
        assert_eq!(std::fs::read(&first_copy).unwrap(), first_bytes);
        click_named(
            &mut app,
            &ctx,
            "건너뛰기",
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        let (ask, _, pending) = restore_queue(&app);
        assert!(!ask);
        assert_eq!(pending.len(), 1, "skip did not move to the next name");
        assert_eq!(pending[0].original, second);
        assert_eq!(std::fs::read(first.join("keep.txt")).unwrap(), b"folder");
        assert_eq!(std::fs::read(&first_copy).unwrap(), first_bytes);
        click_named(
            &mut app,
            &ctx,
            "바꾸기",
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        assert_eq!(
            std::fs::read(&second).unwrap(),
            second_bytes,
            "the next replace did not put the second name back"
        );
        assert_eq!(
            std::fs::read(first.join("keep.txt")).unwrap(),
            b"folder",
            "the next replace touched the name that had changed"
        );
        assert_eq!(std::fs::read(&first_copy).unwrap(), first_bytes);

        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        open_two(tmp.path(), &mut app, &ctx);
        let (_, _, pending) = restore_queue(&app);
        let first = pending[0].original.clone();
        let first_copy = pending[0].stored.clone();
        let first_bytes = std::fs::read(&first_copy).unwrap();
        let second = pending[1].original.clone();
        let second_occupant = std::fs::read(&second).unwrap();
        plant_unseen_folder(&first);
        click_named(
            &mut app,
            &ctx,
            "바꾸기",
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        click_named(
            &mut app,
            &ctx,
            "취소",
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        assert!(
            matches!(app.modal, ModalDialog::None),
            "cancel left the restore question open"
        );
        assert_eq!(std::fs::read(first.join("keep.txt")).unwrap(), b"folder");
        assert_eq!(std::fs::read(&first_copy).unwrap(), first_bytes);
        assert_eq!(
            std::fs::read(&second).unwrap(),
            second_occupant,
            "cancel replaced the next name"
        );
    }

    /// Replace would trash whatever is at the name. A folder that appeared
    /// after the question opened stays, and so does the trash copy.
    #[test]
    fn a_replace_after_the_restore_name_is_replaced_does_not_trash_the_new_one() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt"]);
        let file = tmp.path().join("files").join("a.txt");
        let original = std::fs::read(&file).unwrap();
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        std::fs::write(&file, b"occupant").unwrap();
        undo(&mut app, &ctx);
        let stored = trash_copy(&app);
        assert_eq!(std::fs::read(&stored).unwrap(), original);
        plant_unseen_folder(&file);
        click_named(
            &mut app,
            &ctx,
            "바꾸기",
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        assert_eq!(std::fs::read(file.join("keep.txt")).unwrap(), b"folder");
        assert_eq!(std::fs::read(&stored).unwrap(), original);
        let i18n = crate::i18n::I18n::new(app.config.language);
        assert_eq!(app.status_text, i18n.status_delete_not_same(1));
        assert!(
            matches!(
                app.modal,
                ModalDialog::TrashRestore {
                    ask_permanent: false,
                    ..
                }
            ),
            "a changed name opened the permanent-delete question: {:?}",
            app.modal
        );
    }

    /// Every stored copy is already gone. Undo does not say zero items were restored.
    #[test]
    fn undo_of_a_missing_trash_copy_is_not_a_success() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt"]);
        let file = tmp.path().join("files").join("a.txt");
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        let Some(super::TrashUndoBatch {
            kind: super::TrashUndoKind::Recorded(items),
            ..
        }) = app.trash_undo.last_mut()
        else {
            panic!("the trash was not recorded");
        };
        std::fs::remove_file(&items[0].stored).unwrap();
        undo(&mut app, &ctx);
        let i18n = crate::i18n::I18n::new(app.config.language);
        assert_eq!(app.status_text, i18n.status_restore_already_gone());
        assert_ne!(app.status_text, i18n.status_restored(0));
        assert!(!file.exists());
    }

    /// One copy comes back and one is already gone. The status names both counts.
    #[test]
    fn undo_names_restored_and_gone_together() {
        use crate::config::Language;
        use crate::i18n::I18n;
        let lines = [
            (
                Language::Korean,
                "항목 1개를 원래 자리로 되돌렸고, 1개는 이미 없었습니다",
            ),
            (Language::English, "Restored 1 item(s), 1 were already gone"),
            (
                Language::Japanese,
                "1 件を元の場所に戻し、1 件はすでにありませんでした",
            ),
            (
                Language::ChineseSimplified,
                "已将 1 项还原到原位置，1 项已经不存在",
            ),
            (
                Language::Spanish,
                "1 elemento(s) restaurados, 1 ya no estaban",
            ),
            (
                Language::German,
                "1 Element(e) wiederhergestellt, 1 waren schon weg",
            ),
        ];
        for (language, line) in lines {
            assert_eq!(I18n::new(language).status_restored_some_gone(1, 1), line);
        }
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt", "b.txt"]);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        let Some(super::TrashUndoBatch {
            kind: super::TrashUndoKind::Recorded(items),
            ..
        }) = app.trash_undo.last_mut()
        else {
            panic!("the trash was not recorded");
        };
        assert_eq!(items.len(), 2, "both files should be one trash batch");
        std::fs::remove_file(&items[0].stored).unwrap();
        undo(&mut app, &ctx);
        let i18n = crate::i18n::I18n::new(app.config.language);
        assert_eq!(app.status_text, i18n.status_restored_some_gone(1, 1));
        let files = tmp.path().join("files");
        let back = ["a.txt", "b.txt"]
            .into_iter()
            .filter(|name| files.join(name).exists())
            .count();
        assert_eq!(back, 1);
    }

    /// A Windows `$I` record is not trashinfo text. Undo moves `$R` back.
    #[test]
    fn undo_of_a_recycle_info_record_puts_the_file_back() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let original = tmp.path().join("files").join("from-recycle.txt");
        let stored = tmp.path().join("$RABC.txt");
        let info = tmp.path().join("$IABC.txt");
        std::fs::write(&stored, b"body").unwrap();
        std::fs::write(&info, [0xff, 0xfe, 0x00, 0x01]).unwrap();
        app.trash_undo.push(super::TrashUndoBatch {
            seq: crate::fs_engine::next_undo_seq(),
            kind: super::TrashUndoKind::Recorded(vec![crate::trash::Trashed {
                original: original.clone(),
                stored,
                info: Some(info.clone()),
                record: crate::trash::TrashRecord::RecycleInfo,
            }]),
        });
        undo(&mut app, &ctx);
        assert_eq!(std::fs::read(&original).unwrap(), b"body");
        assert!(!info.exists());
    }

    /// A failed restore and an already-gone copy are both named.
    #[test]
    fn undo_names_failed_and_gone_together() {
        use crate::config::Language;
        use crate::i18n::I18n;
        let failed_gone = [
            (
                Language::Korean,
                "항목 1개를 되돌리지 못했고, 1개는 이미 없었습니다",
            ),
            (
                Language::English,
                "Could not restore 1 item(s), 1 were already gone",
            ),
            (
                Language::Japanese,
                "1 件を元に戻せませんでした。1 件はすでにありませんでした",
            ),
            (Language::ChineseSimplified, "未能还原 1 项，1 项已经不存在"),
            (
                Language::Spanish,
                "1 no se pudieron restaurar, 1 ya no estaban",
            ),
            (
                Language::German,
                "1 Element(e) konnten nicht wiederhergestellt werden, 1 waren schon weg",
            ),
        ];
        for (language, line) in failed_gone {
            assert_eq!(
                I18n::new(language).status_restore_failed_some_gone(1, 1),
                line
            );
        }
        let all_three = [
            (
                Language::Korean,
                "항목 1개를 원래 자리로 되돌렸고, 1개는 되돌리지 못했으며, 1개는 이미 없었습니다",
            ),
            (
                Language::English,
                "Restored 1 item(s), could not restore 1, 1 were already gone",
            ),
            (
                Language::Japanese,
                "1 件を元の場所に戻し、1 件は戻せませんでした。1 件はすでにありませんでした",
            ),
            (
                Language::ChineseSimplified,
                "已将 1 项还原到原位置，未能还原 1 项，1 项已经不存在",
            ),
            (
                Language::Spanish,
                "1 elemento(s) restaurados, 1 no se pudieron restaurar, 1 ya no estaban",
            ),
            (
                Language::German,
                "1 Element(e) wiederhergestellt, 1 konnten nicht wiederhergestellt werden, 1 waren schon weg",
            ),
        ];
        for (language, line) in all_three {
            assert_eq!(
                I18n::new(language).status_restored_failed_some_gone(1, 1, 1),
                line
            );
        }
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt", "b.txt"]);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        let Some(super::TrashUndoBatch {
            kind: super::TrashUndoKind::Recorded(items),
            ..
        }) = app.trash_undo.last_mut()
        else {
            panic!("the trash was not recorded");
        };
        std::fs::remove_file(&items[0].stored).unwrap();
        let bad = tmp.path().join("not-trashinfo");
        std::fs::write(&bad, [0xff, 0xfe]).unwrap();
        items[1].record = crate::trash::TrashRecord::TrashInfo;
        items[1].info = Some(bad);
        undo(&mut app, &ctx);
        let i18n = crate::i18n::I18n::new(app.config.language);
        assert_eq!(app.status_text, i18n.status_restore_failed_some_gone(1, 1));
    }

    #[test]
    fn an_empty_undo_names_trash_rename_and_organize_in_every_language() {
        use crate::config::Language;
        use crate::i18n::I18n;
        let lines = [
            (
                Language::Korean,
                "되돌릴 휴지통 항목, 이름 바꾸기, 정리가 없습니다",
            ),
            (
                Language::English,
                "Nothing to undo in the trash, renames, or organize",
            ),
            (
                Language::Japanese,
                "元に戻すごみ箱の項目、名前の変更、整理がありません",
            ),
            (
                Language::ChineseSimplified,
                "没有可撤销的回收站项目、重命名或整理",
            ),
            (
                Language::Spanish,
                "No hay nada que deshacer en la papelera, los cambios de nombre o la organización",
            ),
            (
                Language::German,
                "Nichts zum Rückgängigmachen im Papierkorb, bei Umbenennungen oder beim Aufräumen",
            ),
        ];
        for (lang, text) in lines {
            assert_eq!(I18n::new(lang).status_nothing_to_undo(), text);
        }
    }

    /// An untracked trash move is not a success, and Ctrl+Z does not undo an
    /// older batch while that move is the newest one.
    #[test]
    fn an_untracked_trash_is_not_a_success_and_blocks_older_undo() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt"]);
        let older = tmp.path().join("files").join("a.txt");
        let bytes = std::fs::read(&older).unwrap();
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        assert!(!older.exists());
        let _guard = crate::trash::override_untracked();
        mark_names(&mut app, 0, 0, &["b.txt"]);
        let newer = tmp.path().join("files").join("b.txt");
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        drop(_guard);
        assert!(!newer.exists());
        let i18n = crate::i18n::I18n::new(app.config.language);
        assert_eq!(app.status_text, i18n.status_trash_untracked(1));
        assert!(!app.status_text.contains("보냈습니다"));
        undo(&mut app, &ctx);
        assert!(!older.exists(), "Ctrl+Z undid an older batch");
        assert_eq!(app.status_text, i18n.status_trash_untracked(1));
        undo(&mut app, &ctx);
        assert_eq!(std::fs::read(&older).unwrap(), bytes);
    }

    /// One Delete or Ctrl+Z in a frame acts once when two windows both have files.
    #[test]
    fn one_key_acts_once_when_two_windows_have_files() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let other = tmp.path().join("more");
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join("z.txt"), b"z").unwrap();
        app.open_window(0, Some(other.clone()));
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt"]);
        let files = tmp.path().join("files");
        let second = other.join("z.txt");
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        let names = ["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"];
        let missing: Vec<_> = names
            .into_iter()
            .filter(|name| !files.join(name).exists())
            .collect();
        assert_eq!(
            missing.len(),
            1,
            "one Delete should remove one file from the first window"
        );
        assert!(
            second.exists(),
            "the same Delete also hit the second window"
        );
        {
            let win = &mut app.window_mgr.windows[1];
            win.active_pane = 0;
            let tab = win.panes[0].active_tab_mut();
            let index = tab
                .entries
                .iter()
                .position(|entry| entry.path == second)
                .expect("the second window is not showing z.txt");
            tab.selected_idx = index;
            tab.select_only(index);
        }
        app.trash_active_selection(1);
        assert!(!second.exists());
        undo(&mut app, &ctx);
        assert!(second.exists(), "Ctrl+Z restored the older window too");
        assert!(
            !files.join(missing[0]).exists(),
            "Ctrl+Z restored more than the newest batch"
        );
        mark_names(&mut app, 0, 0, &["b.txt"]);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::F8),
            egui::Modifiers::NONE,
            false,
        );
        assert!(
            !files.join("b.txt").exists(),
            "F8 did not stay in the first window"
        );
        assert!(
            second.exists(),
            "F8 in that frame also hit the second window"
        );
    }

    /// A cut file is still trashed by Delete, and the cut clipboard is cleared.
    #[test]
    fn delete_trashes_a_file_that_is_marked_cut() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt"]);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::F6),
            egui::Modifiers::NONE,
            false,
        );
        let clip = crate::file_clipboard::files().unwrap().unwrap();
        assert_eq!(clip.op, crate::file_clipboard::ClipboardOp::Cut);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        assert!(!tmp.path().join("files").join("a.txt").exists());
        assert!(crate::file_clipboard::files().unwrap().is_none());
    }

    /// Delete on the active pane leaves a file that only the other pane shows.
    #[test]
    fn delete_on_one_pane_leaves_the_other_panes_file() {
        let (tmp, mut app) = sample(PaneOrientation::HorizontalDual);
        let other = tmp.path().join("other");
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join("keep.txt"), b"keep").unwrap();
        app.window_mgr.windows[0].panes[1]
            .active_tab_mut()
            .navigate_to(other.clone(), false);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        app.window_mgr.windows[0].active_pane = 0;
        mark_names(&mut app, 0, 0, &["a.txt"]);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        assert!(!tmp.path().join("files").join("a.txt").exists());
        assert_eq!(std::fs::read(other.join("keep.txt")).unwrap(), b"keep");
    }

    /// Delete on the active tab leaves a file that only another tab shows.
    #[test]
    fn delete_on_one_tab_leaves_another_tabs_file() {
        let (tmp, mut app) = sample(PaneOrientation::SinglePane);
        let other = tmp.path().join("other");
        std::fs::create_dir(&other).unwrap();
        std::fs::write(other.join("keep.txt"), b"keep").unwrap();
        let dir = app.window_mgr.windows[0].panes[0]
            .active_tab()
            .current_dir
            .clone();
        app.window_mgr.create_tab_in_window(0, 0, &other, false);
        app.window_mgr.windows[0].panes[0].active_tab = 0;
        assert_eq!(
            app.window_mgr.windows[0].panes[0].active_tab().current_dir,
            dir
        );
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark_names(&mut app, 0, 0, &["a.txt"]);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Delete),
            egui::Modifiers::NONE,
            false,
        );
        assert!(!tmp.path().join("files").join("a.txt").exists());
        assert_eq!(std::fs::read(other.join("keep.txt")).unwrap(), b"keep");
    }

    /// Each tab keeps its own anchor. Switching tabs does not copy or wipe the other.
    #[test]
    fn switching_tabs_does_not_share_the_anchor() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        let dir = app.window_mgr.windows[0].panes[0]
            .active_tab()
            .current_dir
            .clone();
        app.window_mgr.create_tab_in_window(0, 0, &dir, false);
        app.window_mgr.windows[0].panes[0].active_tab = 0;
        warm(&mut app, &ctx);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::ArrowDown),
            egui::Modifiers::NONE,
            false,
        );
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), shift(), false);
        assert_eq!(marked(&app, 0, 0), ["a.txt", "b.txt"]);
        app.window_mgr.windows[0].panes[0].active_tab = 1;
        warm(&mut app, &ctx);
        assert!(marked(&app, 0, 0).is_empty());
        click_row(&mut app, &ctx, "e.txt", egui::Modifiers::NONE);
        click_row(&mut app, &ctx, "e.txt", shift());
        assert_eq!(
            marked(&app, 0, 0),
            ["e.txt"],
            "the other tab's anchor must not select a span here"
        );
        app.window_mgr.windows[0].panes[0].active_tab = 0;
        assert_eq!(marked(&app, 0, 0), ["a.txt", "b.txt"]);
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), shift(), false);
        assert_eq!(marked(&app, 0, 0), ["a.txt", "b.txt", "c.txt"]);
    }

    fn arm_middle_anchor(tab: &mut crate::tabs_windows::TabState) {
        let index = tab
            .entries
            .iter()
            .position(|entry| entry.name == "c.txt")
            .unwrap();
        tab.selected_idx = index;
        tab.selection_anchor = Some(tab.entries[index].path.clone());
        tab.marked_paths.clear();
    }

    /// Both panes start from the same middle file. A shift on one side
    /// does not move the other side's anchor or marks.
    #[test]
    fn two_panes_with_the_same_middle_anchor_stay_apart() {
        let (_tmp, mut app) = sample(PaneOrientation::HorizontalDual);
        let ctx = egui::Context::default();
        let files = app.window_mgr.windows[0].panes[0]
            .active_tab()
            .current_dir
            .clone();
        app.window_mgr.windows[0].panes[1]
            .active_tab_mut()
            .navigate_to(files, false);
        warm(&mut app, &ctx);
        arm_middle_anchor(app.window_mgr.windows[0].panes[0].active_tab_mut());
        arm_middle_anchor(app.window_mgr.windows[0].panes[1].active_tab_mut());
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), shift(), false);
        assert_eq!(marked(&app, 0, 0), ["c.txt", "d.txt"]);
        assert_eq!(anchor_name(&app, 0, 0).as_deref(), Some("c.txt"));
        assert!(marked(&app, 0, 1).is_empty());
        assert_eq!(anchor_name(&app, 0, 1).as_deref(), Some("c.txt"));
        assert_eq!(cursor(&app, 0, 1), "c.txt");
        press(
            &mut app,
            &ctx,
            Some(egui::Key::ArrowRight),
            egui::Modifiers::NONE,
            false,
        );
        press(&mut app, &ctx, Some(egui::Key::ArrowUp), shift(), false);
        assert_eq!(marked(&app, 0, 1), ["b.txt", "c.txt"]);
        assert_eq!(anchor_name(&app, 0, 1).as_deref(), Some("c.txt"));
        assert_eq!(marked(&app, 0, 0), ["c.txt", "d.txt"]);
        assert_eq!(anchor_name(&app, 0, 0).as_deref(), Some("c.txt"));
    }

    /// A range in one pane leaves the other pane's marks and cursor alone.
    #[test]
    fn two_panes_do_not_share_a_range() {
        let (_tmp, mut app) = sample(PaneOrientation::HorizontalDual);
        let ctx = egui::Context::default();
        let files = app.window_mgr.windows[0].panes[0]
            .active_tab()
            .current_dir
            .clone();
        app.window_mgr.windows[0].panes[1]
            .active_tab_mut()
            .navigate_to(files, false);
        warm(&mut app, &ctx);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::ArrowDown),
            egui::Modifiers::NONE,
            false,
        );
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), shift(), false);
        assert_eq!(marked(&app, 0, 0), ["a.txt", "b.txt"]);
        press(
            &mut app,
            &ctx,
            Some(egui::Key::ArrowRight),
            egui::Modifiers::NONE,
            false,
        );
        assert_eq!(app.window_mgr.windows[0].active_pane, 1);
        press(&mut app, &ctx, Some(egui::Key::End), shift(), false);
        assert_eq!(
            marked(&app, 0, 1).first().map(String::as_str),
            Some("a.txt")
        );
        assert!(!marked(&app, 0, 1).iter().any(|name| name == ".."));
        assert_eq!(marked(&app, 0, 0), ["a.txt", "b.txt"]);
        assert_eq!(cursor(&app, 0, 0), "b.txt");
    }

    /// Both windows are anchored on the same middle file. Each shift stays local.
    #[test]
    fn two_windows_with_the_same_middle_anchor_stay_apart() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let other = app.open_window(0, None);
        assert_eq!(other, 1);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        arm_middle_anchor(app.window_mgr.windows[0].active_pane_mut().active_tab_mut());
        arm_middle_anchor(app.window_mgr.windows[1].active_pane_mut().active_tab_mut());
        let down = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
            modifiers: shift(),
            events: vec![egui::Event::Key {
                key: egui::Key::ArrowDown,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: shift(),
            }],
            ..Default::default()
        };
        let _ = ctx.run(down, |ctx| app.handle_keyboard_shortcuts(ctx, 0));
        assert_eq!(marked(&app, 0, 0), ["c.txt", "d.txt"]);
        assert!(marked(&app, 1, 0).is_empty());
        assert_eq!(anchor_name(&app, 1, 0).as_deref(), Some("c.txt"));
        assert_eq!(cursor(&app, 1, 0), "c.txt");
        let up = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
            modifiers: shift(),
            events: vec![egui::Event::Key {
                key: egui::Key::ArrowUp,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: shift(),
            }],
            ..Default::default()
        };
        let _ = ctx.run(up, |ctx| app.handle_keyboard_shortcuts(ctx, 1));
        assert_eq!(marked(&app, 1, 0), ["b.txt", "c.txt"]);
        assert_eq!(anchor_name(&app, 1, 0).as_deref(), Some("c.txt"));
        assert_eq!(marked(&app, 0, 0), ["c.txt", "d.txt"]);
        assert_eq!(anchor_name(&app, 0, 0).as_deref(), Some("c.txt"));
    }

    /// A range in one window leaves the other window alone.
    ///
    /// Embedded test viewports share one egui input, so the key is given to one
    /// window id at a time. Native windows each have their own input.
    #[test]
    fn two_windows_do_not_share_a_range() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let other = app.open_window(0, None);
        assert_eq!(other, 1);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
            modifiers: shift(),
            events: vec![egui::Event::Key {
                key: egui::Key::End,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: shift(),
            }],
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.handle_keyboard_shortcuts(ctx, 0));
        let marked_root = marked(&app, 0, 0);
        assert!(marked_root.len() > 3, "root range was {marked_root:?}");
        assert!(!marked_root.iter().any(|name| name == ".."));
        assert!(
            marked(&app, 1, 0).is_empty(),
            "window 1 marks: {:?}",
            marked(&app, 1, 0)
        );
        assert_eq!(cursor(&app, 1, 0), "..");
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
            modifiers: shift(),
            events: vec![egui::Event::Key {
                key: egui::Key::ArrowDown,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: shift(),
            }],
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| app.handle_keyboard_shortcuts(ctx, 1));
        assert_eq!(marked(&app, 1, 0), ["a.txt"]);
        assert_eq!(marked(&app, 0, 0), marked_root);
        assert_eq!(cursor(&app, 0, 0), "e.txt");
    }

    /// Shift+End from the top marks every file except `..` and scrolls to the cursor.
    #[test]
    fn shift_end_skips_the_parent_and_scrolls_to_the_cursor() {
        let (_tmp, mut app) = many(40);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let window_id = app.window_mgr.windows[0].window_id;
        press(&mut app, &ctx, Some(egui::Key::End), shift(), false);
        let last = tab(&app, 0, 0).entries.len() - 1;
        assert_eq!(cursor(&app, 0, 0), "0039.txt");
        assert_eq!(marked(&app, 0, 0).len(), 40);
        assert!(!marked(&app, 0, 0).iter().any(|name| name == ".."));
        let view = list_view(&app, &ctx, 0, 0);
        assert!(
            on_screen(&view, row_h(&app), last),
            "Shift+End left row {last} outside (offset {}, height {}), window {window_id}",
            view.offset,
            view.height
        );
    }

    /// Shift+PageDown and Shift+Home follow the rows on screen and the anchor.
    #[test]
    fn shift_page_and_home_select_by_display_order() {
        let (_tmp, mut app) = many(40);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let before = list_view(&app, &ctx, 0, 0);
        let visible = rows_on_screen(&before, row_h(&app), 41);
        assert!(visible > 1 && visible != 12, "visible rows {visible}");
        press(&mut app, &ctx, Some(egui::Key::PageDown), shift(), false);
        assert_eq!(
            tab(&app, 0, 0).selected_idx,
            visible,
            "Shift+PageDown moved the cursor by a different step than PageDown"
        );
        let got = marked(&app, 0, 0);
        assert!(!got.iter().any(|name| name == ".."));
        assert_eq!(got.len(), visible, "marked {got:?}");
        let after = list_view(&app, &ctx, 0, 0);
        assert!(on_screen(&after, row_h(&app), visible));
        press(&mut app, &ctx, Some(egui::Key::Home), shift(), false);
        assert_eq!(cursor(&app, 0, 0), "..");
        assert_eq!(
            marked(&app, 0, 0),
            vec!["0000.txt".to_string()],
            "Home returns to the anchor, and `..` stays unmarked"
        );
    }

    /// The row's selected state is the mark. The cursor highlight is separate.
    #[test]
    fn the_screen_reader_selected_state_follows_marks() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        {
            let tab = tab_mut(&mut app, 0, 0);
            let marked_path = tab
                .entries
                .iter()
                .find(|entry| entry.name == "b.txt")
                .unwrap()
                .path
                .clone();
            tab.marked_paths.insert(marked_path);
            tab.selected_idx = tab
                .entries
                .iter()
                .position(|entry| entry.name == "c.txt")
                .unwrap();
        }
        let update = tree(&mut app, &ctx);
        let toggled = |name: &str| {
            update
                .nodes
                .iter()
                .filter_map(|(_, node)| {
                    (node.role() == egui::accesskit::Role::Button && node.name() == Some(name))
                        .then_some(node.toggled())
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            toggled("b.txt"),
            vec![Some(egui::accesskit::Toggled::True)],
            "a marked row that is not the cursor"
        );
        assert_eq!(
            toggled("c.txt"),
            vec![Some(egui::accesskit::Toggled::False)],
            "the cursor is not the multi-selection"
        );
        assert_eq!(
            toggled("상위 폴더"),
            vec![Some(egui::accesskit::Toggled::False)]
        );
    }

    /// The status bar names the gesture and, once a range exists, the anchor file.
    #[test]
    fn the_status_bar_names_the_anchor_and_the_gesture() {
        let (_tmp, mut app) = sample(PaneOrientation::SinglePane);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let update = tree(&mut app, &ctx);
        let names: Vec<_> = update
            .nodes
            .iter()
            .filter_map(|(_, node)| node.name().map(|name| name.to_string()))
            .collect();
        assert!(
            names.iter().any(|name| name.contains("Shift 범위")),
            "keys hint missing: {names:?}"
        );
        press(
            &mut app,
            &ctx,
            Some(egui::Key::ArrowDown),
            egui::Modifiers::NONE,
            false,
        );
        press(&mut app, &ctx, Some(egui::Key::ArrowDown), shift(), false);
        let update = tree(&mut app, &ctx);
        let names: Vec<_> = update
            .nodes
            .iter()
            .filter_map(|(_, node)| node.name().map(|name| name.to_string()))
            .collect();
        assert!(
            names.iter().any(|name| name.contains("기준: a.txt")),
            "anchor label missing: {names:?}"
        );
    }

    #[cfg(unix)]
    struct ClearDirRename;

    #[cfg(unix)]
    impl Drop for ClearDirRename {
        fn drop(&mut self) {
            crate::fs_engine::clear_directory_rename_hook();
        }
    }

    /// F5 shows the copy that was kept when a directory link cannot be restored.
    #[cfg(unix)]
    #[test]
    fn a_failed_link_restore_is_shown_for_a_copy() {
        let _clear = ClearDirRename;
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        std::fs::create_dir_all(left.join("src-dir")).unwrap();
        std::fs::write(left.join("src-dir").join("new.txt"), b"new-bytes").unwrap();
        std::fs::create_dir(&right).unwrap();
        std::os::unix::fs::symlink("missing-real", right.join("src-dir")).unwrap();
        let mut cfg = AppConfig::default();
        cfg.layout.pane_orientation = PaneOrientation::HorizontalDual;
        cfg.ai.local_ai_auto_conflict_check = false;
        cfg.layout.show_nav_sidebar = false;
        cfg.layout.show_preview_pane = false;
        let mut app = AiCommanderApp::with_config(left, cfg);
        app.window_mgr.windows[0].panes[1]
            .active_tab_mut()
            .navigate_to(right, true);
        {
            let tab = tab_mut(&mut app, 0, 0);
            let src = tab
                .entries
                .iter()
                .find(|entry| entry.name == "src-dir")
                .unwrap()
                .path
                .clone();
            tab.marked_paths.insert(src);
        }
        crate::fs_engine::fail_next_directory_rename(crate::fs_engine::block_dir_rename);
        app.perform_copy_or_move(0, false);
        let right_dir = app.window_mgr.windows[0].panes[1]
            .active_tab()
            .current_dir
            .clone();
        let staged = staged_link_copy(&right_dir, "src-dir");
        assert_eq!(std::fs::read(staged.join("new.txt")).unwrap(), b"new-bytes");
        let i18n = crate::i18n::I18n::new(app.config.language);
        let note =
            i18n.status_link_copy_kept(&staged.display().to_string(), "src-dir", "missing-real");
        assert!(app.status_text.contains(&note), "{}", app.status_text);
    }

    /// The folder-sync window's button writes the kept-copy sentence. Removing
    /// that sentence leaves only the synced count.
    #[cfg(unix)]
    #[test]
    fn a_failed_link_restore_is_shown_after_folder_sync() {
        let _clear = ClearDirRename;
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        std::fs::create_dir_all(left.join("src-dir")).unwrap();
        std::fs::write(left.join("src-dir").join("new.txt"), b"new-bytes").unwrap();
        std::fs::create_dir(&right).unwrap();
        std::os::unix::fs::symlink("missing-real", right.join("src-dir")).unwrap();
        let mut cfg = AppConfig::default();
        cfg.layout.pane_orientation = PaneOrientation::HorizontalDual;
        cfg.layout.show_nav_sidebar = false;
        cfg.layout.show_preview_pane = false;
        let mut app = AiCommanderApp::with_config(right.clone(), cfg);
        app.config.language = crate::config::Language::Korean;
        let right = tab(&app, 0, 0).current_dir.clone();
        let entry = crate::fs_engine::DirSyncEntry {
            file_name: "src-dir".to_string(),
            left_path: Some(left.join("src-dir")),
            right_path: None,
            left_size: 0,
            right_size: 0,
            status: crate::fs_engine::SyncStatus::OnlyInLeft,
            selected_for_sync: true,
        };
        app.modal = super::ModalDialog::DirectorySyncView {
            left_dir: left,
            right_dir: right.clone(),
            entries: vec![entry],
        };
        crate::fs_engine::fail_next_directory_rename(crate::fs_engine::block_dir_rename);
        let ctx = egui::Context::default();
        let label = crate::i18n::I18n::new(crate::config::Language::Korean).tool_sync_selected();
        click_named(
            &mut app,
            &ctx,
            label,
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        let aside = right.join("src-dir.aifm-linkkept");
        assert_eq!(std::fs::read(aside.join("new.txt")).unwrap(), b"new-bytes");
        let i18n = crate::i18n::I18n::new(crate::config::Language::Korean);
        let note =
            i18n.status_link_copy_kept(&aside.display().to_string(), "src-dir", "missing-real");
        assert!(app.status_text.contains(&note), "{}", app.status_text);
        assert!(
            app.status_text.contains(&i18n.status_synced(0)),
            "{}",
            app.status_text
        );
    }

    /// A refresh after the failure moves the copy aside, and the sentence
    /// names that later path.
    #[cfg(unix)]
    #[test]
    fn a_kept_link_copy_is_named_at_the_path_reclaim_leaves() {
        let _clear = ClearDirRename;
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        std::fs::create_dir_all(left.join("src-dir")).unwrap();
        std::fs::write(left.join("src-dir").join("new.txt"), b"new-bytes").unwrap();
        std::fs::create_dir(&right).unwrap();
        std::os::unix::fs::symlink("missing-real", right.join("src-dir")).unwrap();
        let mut cfg = AppConfig::default();
        cfg.layout.pane_orientation = PaneOrientation::SinglePane;
        cfg.layout.show_nav_sidebar = false;
        cfg.layout.show_preview_pane = false;
        let mut app = AiCommanderApp::with_config(right.clone(), cfg);
        let entry = crate::fs_engine::DirSyncEntry {
            file_name: "src-dir".to_string(),
            left_path: Some(left.join("src-dir")),
            right_path: None,
            left_size: 0,
            right_size: 0,
            status: crate::fs_engine::SyncStatus::OnlyInLeft,
            selected_for_sync: true,
        };
        crate::fs_engine::fail_next_directory_rename(crate::fs_engine::block_dir_rename);
        let (synced, errors) = super::apply_directory_sync(&[entry], &left, &right);
        assert_eq!(synced, 0);
        tab_mut(&mut app, 0, 0).refresh(true);
        let reports = super::link_copy_reports(&app.window_mgr);
        let i18n = crate::i18n::I18n::new(app.config.language);
        let note = super::link_copy_kept_text_at(
            &i18n,
            errors.first().expect("sync hid the error"),
            &reports,
        )
        .unwrap();
        let dir = app.window_mgr.windows[0].panes[0]
            .active_tab()
            .current_dir
            .clone();
        let aside = dir.join("src-dir.aifm-linkkept");
        assert_eq!(std::fs::read(aside.join("new.txt")).unwrap(), b"new-bytes");
        assert!(!std::fs::read_dir(&dir).unwrap().any(|entry| {
            entry
                .ok()
                .and_then(|entry| entry.file_name().into_string().ok())
                .is_some_and(|name| name.contains("aifm-linkcopy"))
        }));
        assert!(note.contains(&aside.display().to_string()), "{note}");
        assert!(note.contains("missing-real"), "{note}");
        assert_eq!(
            std::fs::read(dir.join("src-dir").join("busy.txt")).unwrap(),
            b"x"
        );
    }

    /// A reclaim note from the folder listing reaches the status line.
    #[test]
    fn a_reclaimed_link_copy_is_shown_on_the_status_line() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("files");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        let mut cfg = AppConfig::default();
        cfg.layout.pane_orientation = PaneOrientation::SinglePane;
        cfg.layout.show_nav_sidebar = false;
        cfg.layout.show_preview_pane = false;
        let mut app = AiCommanderApp::with_config(dir.clone(), cfg);
        std::fs::write(
            dir.join(crate::fs_engine::link_copy_leftover_name("notes.txt", 0)),
            b"hello",
        )
        .unwrap();
        tab_mut(&mut app, 0, 0).refresh(true);
        let i18n = crate::i18n::I18n::new(app.config.language);
        app.show_link_copy_note(0, 0, &i18n);
        assert_eq!(std::fs::read(dir.join("notes.txt")).unwrap(), b"hello");
        assert!(app.status_text.contains("notes.txt"), "{}", app.status_text);
        app.show_link_copy_note(0, 0, &i18n);
        assert!(
            !app.status_text.contains("notes.txtnotes"),
            "the note was shown twice"
        );
    }

    #[cfg(unix)]
    fn staged_link_copy(dir: &std::path::Path, base: &str) -> std::path::PathBuf {
        let prefix = format!(".{base}.aifm-linkcopy-aifmv1-");
        std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .find(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(&prefix) && !name.ends_with(".lock"))
            })
            .expect("staged link copy")
    }

    struct ClearNoreplaceFail;
    impl Drop for ClearNoreplaceFail {
        fn drop(&mut self) {
            crate::fs_engine::clear_noreplace_failure();
        }
    }

    /// A reclaim that cannot move the temp says so, and leaves the file.
    #[test]
    fn a_failed_link_copy_reclaim_is_shown_on_the_status_line() {
        let _clear = ClearNoreplaceFail;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("files");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        let mut cfg = AppConfig::default();
        cfg.layout.pane_orientation = PaneOrientation::SinglePane;
        cfg.layout.show_nav_sidebar = false;
        cfg.layout.show_preview_pane = false;
        let mut app = AiCommanderApp::with_config(dir.clone(), cfg);
        let name = crate::fs_engine::link_copy_leftover_name("notes.txt", 0);
        std::fs::write(dir.join(&name), b"hello").unwrap();
        crate::fs_engine::fail_link_renames();
        tab_mut(&mut app, 0, 0).refresh(true);
        let i18n = crate::i18n::I18n::new(app.config.language);
        app.show_link_copy_note(0, 0, &i18n);
        assert_eq!(std::fs::read(dir.join(&name)).unwrap(), b"hello");
        assert!(!dir.join("notes.txt").exists());
        assert!(app.status_text.contains(&name), "{}", app.status_text);
    }

    #[cfg(unix)]
    struct ClearStagingFill;
    #[cfg(unix)]
    impl Drop for ClearStagingFill {
        fn drop(&mut self) {
            crate::fs_engine::clear_staging_fill_hook();
        }
    }

    #[cfg(unix)]
    fn steal_link_staging(staged: &std::path::Path) {
        std::fs::rename(staged, staged.with_file_name("moved-staging")).unwrap();
    }

    /// F5 says the copy stopped when the staging disappears, and the link stays.
    #[cfg(unix)]
    #[test]
    fn a_lost_link_copy_is_shown_for_a_copy() {
        let _clear = ClearStagingFill;
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        std::fs::create_dir_all(left.join("src-dir")).unwrap();
        std::fs::write(left.join("src-dir").join("new.txt"), b"new-bytes").unwrap();
        std::fs::create_dir(&right).unwrap();
        std::os::unix::fs::symlink("missing-real", right.join("src-dir")).unwrap();
        let mut cfg = AppConfig::default();
        cfg.layout.pane_orientation = PaneOrientation::HorizontalDual;
        cfg.layout.show_nav_sidebar = false;
        cfg.layout.show_preview_pane = false;
        let mut app = AiCommanderApp::with_config(left, cfg);
        app.window_mgr.windows[0].panes[1]
            .active_tab_mut()
            .navigate_to(right, true);
        {
            let tab = tab_mut(&mut app, 0, 0);
            let src = tab
                .entries
                .iter()
                .find(|entry| entry.name == "src-dir")
                .unwrap()
                .path
                .clone();
            tab.marked_paths.insert(src);
        }
        crate::fs_engine::move_staging_on_fill(steal_link_staging);
        app.perform_copy_or_move(0, false);
        let right_dir = app.window_mgr.windows[0].panes[1]
            .active_tab()
            .current_dir
            .clone();
        let link = right_dir.join("src-dir");
        assert_eq!(
            std::fs::read_link(&link).unwrap(),
            std::path::Path::new("missing-real")
        );
        assert!(std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        let i18n = crate::i18n::I18n::new(app.config.language);
        assert!(
            app.status_text
                .contains(&i18n.status_link_copy_lost("src-dir")),
            "{}",
            app.status_text
        );
    }

    /// The folder-sync button says the copy stopped. Without that sentence the
    /// status is only the synced count.
    #[cfg(unix)]
    #[test]
    fn a_lost_link_copy_is_shown_after_folder_sync() {
        let _clear = ClearStagingFill;
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        std::fs::create_dir_all(left.join("src-dir")).unwrap();
        std::fs::write(left.join("src-dir").join("new.txt"), b"new-bytes").unwrap();
        std::fs::create_dir(&right).unwrap();
        std::os::unix::fs::symlink("missing-real", right.join("src-dir")).unwrap();
        let mut cfg = AppConfig::default();
        cfg.layout.pane_orientation = PaneOrientation::HorizontalDual;
        cfg.layout.show_nav_sidebar = false;
        cfg.layout.show_preview_pane = false;
        let mut app = AiCommanderApp::with_config(right.clone(), cfg);
        app.config.language = crate::config::Language::Korean;
        let right = tab(&app, 0, 0).current_dir.clone();
        app.modal = super::ModalDialog::DirectorySyncView {
            left_dir: left.clone(),
            right_dir: right.clone(),
            entries: vec![crate::fs_engine::DirSyncEntry {
                file_name: "src-dir".to_string(),
                left_path: Some(left.join("src-dir")),
                right_path: None,
                left_size: 0,
                right_size: 0,
                status: crate::fs_engine::SyncStatus::OnlyInLeft,
                selected_for_sync: true,
            }],
        };
        crate::fs_engine::move_staging_on_fill(steal_link_staging);
        let ctx = egui::Context::default();
        let label = crate::i18n::I18n::new(crate::config::Language::Korean).tool_sync_selected();
        click_named(
            &mut app,
            &ctx,
            label,
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        assert_eq!(
            std::fs::read_link(right.join("src-dir")).unwrap(),
            std::path::Path::new("missing-real")
        );
        let i18n = crate::i18n::I18n::new(crate::config::Language::Korean);
        assert!(
            app.status_text
                .contains(&i18n.status_link_copy_lost("src-dir")),
            "{}",
            app.status_text
        );
        assert!(
            app.status_text.contains(&i18n.status_synced(0)),
            "{}",
            app.status_text
        );
    }

    /// After the conflict window applies and the pane refreshes, the notice
    /// names the path that is still on disk.
    #[cfg(unix)]
    #[test]
    fn a_conflict_notice_names_the_link_copy_left_after_refresh() {
        let _clear = ClearDirRename;
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        std::fs::write(left.join("ok.txt"), b"source-ok").unwrap();
        std::fs::write(right.join("ok.txt"), b"dest-ok").unwrap();
        std::fs::create_dir(left.join("src-dir")).unwrap();
        std::fs::write(left.join("src-dir").join("new.txt"), b"new-bytes").unwrap();
        std::os::unix::fs::symlink("missing-real", right.join("src-dir")).unwrap();
        let mut cfg = AppConfig::default();
        cfg.layout.pane_orientation = PaneOrientation::SinglePane;
        cfg.layout.show_nav_sidebar = false;
        cfg.layout.show_preview_pane = false;
        let mut app = AiCommanderApp::with_config(right.clone(), cfg);
        app.config.language = crate::config::Language::Korean;
        let right = tab(&app, 0, 0).current_dir.clone();
        let left_ok = left.join("ok.txt");
        let right_ok = right.join("ok.txt");
        let left_dir = left.join("src-dir");
        let right_link = right.join("src-dir");
        let mut ok =
            crate::ai_needle3::Needle3Engine::analyze_conflict(&left_ok, &right_ok, false, true);
        ok.chosen_decision = crate::ai_needle3::ConflictDecision::OverwriteWithSource;
        let mut dir =
            crate::ai_needle3::Needle3Engine::analyze_conflict(&left_dir, &right_link, false, true);
        dir.chosen_decision = crate::ai_needle3::ConflictDecision::OverwriteWithSource;
        app.needle3.pending_conflicts = vec![ok, dir];
        app.needle3.open_modal = true;
        app.needle3.active_tab = 2;
        crate::fs_engine::fail_next_directory_rename(crate::fs_engine::block_dir_rename);
        let ctx = egui::Context::default();
        click_named(
            &mut app,
            &ctx,
            "결정 사항 일괄 적용 실행",
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        let aside = right.join("src-dir.aifm-linkkept");
        assert_eq!(std::fs::read(aside.join("new.txt")).unwrap(), b"new-bytes");
        assert_eq!(std::fs::read(&right_ok).unwrap(), b"source-ok");
        let notices = app.needle3.queued_notice_texts().join("\n");
        assert!(notices.contains(&aside.display().to_string()), "{notices}");
        assert!(!notices.contains("aifm-linkcopy"), "{notices}");
        assert!(notices.contains("missing-real"), "{notices}");
    }

    /// A conflict apply that only fails still refreshes, and the notice names
    /// the path left after that refresh.
    #[cfg(unix)]
    #[test]
    fn a_failed_conflict_apply_names_the_link_copy_left_after_refresh() {
        let _clear = ClearDirRename;
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        std::fs::create_dir(left.join("src-dir")).unwrap();
        std::fs::write(left.join("src-dir").join("new.txt"), b"new-bytes").unwrap();
        std::os::unix::fs::symlink("missing-real", right.join("src-dir")).unwrap();
        let mut cfg = AppConfig::default();
        cfg.layout.pane_orientation = PaneOrientation::SinglePane;
        cfg.layout.show_nav_sidebar = false;
        cfg.layout.show_preview_pane = false;
        let mut app = AiCommanderApp::with_config(right.clone(), cfg);
        app.config.language = crate::config::Language::Korean;
        let right = tab(&app, 0, 0).current_dir.clone();
        let left_dir = left.join("src-dir");
        let right_link = right.join("src-dir");
        let mut dir =
            crate::ai_needle3::Needle3Engine::analyze_conflict(&left_dir, &right_link, false, true);
        dir.chosen_decision = crate::ai_needle3::ConflictDecision::OverwriteWithSource;
        app.needle3.pending_conflicts = vec![dir];
        app.needle3.open_modal = true;
        app.needle3.active_tab = 2;
        crate::fs_engine::fail_next_directory_rename(crate::fs_engine::block_dir_rename);
        let ctx = egui::Context::default();
        click_named(
            &mut app,
            &ctx,
            "결정 사항 일괄 적용 실행",
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        let aside = right.join("src-dir.aifm-linkkept");
        assert_eq!(std::fs::read(aside.join("new.txt")).unwrap(), b"new-bytes");
        let notices = app.needle3.queued_notice_texts().join("\n");
        assert!(notices.contains(&aside.display().to_string()), "{notices}");
        assert!(!notices.contains("aifm-linkcopy"), "{notices}");
        assert!(notices.contains("missing-real"), "{notices}");
    }

    /// An older temp name is named on the status line and left in place.
    #[test]
    fn an_old_link_copy_name_is_reported_and_not_moved() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("files");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        let mut cfg = AppConfig::default();
        cfg.layout.pane_orientation = PaneOrientation::SinglePane;
        cfg.layout.show_nav_sidebar = false;
        cfg.layout.show_preview_pane = false;
        let mut app = AiCommanderApp::with_config(dir.clone(), cfg);
        std::fs::write(dir.join(".notes.txt.aifm-linkcopy-0"), b"mine").unwrap();
        tab_mut(&mut app, 0, 0).refresh(true);
        let i18n = crate::i18n::I18n::new(app.config.language);
        app.show_link_copy_note(0, 0, &i18n);
        assert_eq!(
            std::fs::read(dir.join(".notes.txt.aifm-linkcopy-0")).unwrap(),
            b"mine"
        );
        assert!(!dir.join("notes.txt").exists());
        assert!(
            app.status_text.contains(".notes.txt.aifm-linkcopy-0"),
            "{}",
            app.status_text
        );
        assert_eq!(
            app.status_text
                .matches(".notes.txt.aifm-linkcopy-0")
                .count(),
            1
        );
        let once = app.status_text.clone();
        tab_mut(&mut app, 0, 0).refresh(true);
        app.show_link_copy_note(0, 0, &i18n);
        assert_eq!(app.status_text, once);
        tab_mut(&mut app, 0, 0).filter_query = "n".to_string();
        tab_mut(&mut app, 0, 0).refresh(true);
        app.show_link_copy_note(0, 0, &i18n);
        assert_eq!(app.status_text, once);
        assert_eq!(
            std::fs::read(dir.join(".notes.txt.aifm-linkcopy-0")).unwrap(),
            b"mine"
        );
        assert!(!dir.join("notes.txt").exists());
    }

    fn ctrl() -> egui::Modifiers {
        egui::Modifiers {
            ctrl: true,
            ..egui::Modifiers::NONE
        }
    }

    fn all_names(update: &egui::accesskit::TreeUpdate) -> String {
        update
            .nodes
            .iter()
            .filter_map(|(_, node)| node.name().map(|name| name.to_string()))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Left pane on `left`, right pane on `right`, conflict checking on.
    fn panes_at(left: &std::path::Path, right: &std::path::Path) -> AiCommanderApp {
        let mut cfg = AppConfig::default();
        cfg.layout.pane_orientation = PaneOrientation::HorizontalDual;
        cfg.layout.show_nav_sidebar = false;
        cfg.layout.show_preview_pane = false;
        cfg.layout.show_breadcrumbs = false;
        cfg.ai.local_ai_auto_conflict_check = true;
        let mut app = AiCommanderApp::with_config(left.to_path_buf(), cfg);
        app.window_mgr.windows[0].panes[1]
            .active_tab_mut()
            .navigate_to(right.to_path_buf(), false);
        app
    }

    fn cut_everything_into_the_other_pane(app: &mut AiCommanderApp, ctx: &egui::Context) {
        tab_mut(app, 0, 0).select_all_files();
        press(app, ctx, Some(egui::Key::F6), egui::Modifiers::NONE, false);
        app.window_mgr.windows[0].active_pane = 1;
        press(app, ctx, Some(egui::Key::V), ctrl(), false);
    }

    /// Cancel drops the names still waiting. A file already moved stays.
    /// The window does not open again, and that cut is no longer a paste.
    #[test]
    fn cancel_drops_the_remaining_conflict_and_does_not_reopen() {
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        std::fs::write(left.join("free.txt"), b"free-src").unwrap();
        std::fs::write(left.join("clash.txt"), b"new-bytes").unwrap();
        std::fs::write(right.join("clash.txt"), b"old-bytes").unwrap();
        let mut app = panes_at(&left, &right);
        let ctx = egui::Context::default();
        cut_everything_into_the_other_pane(&mut app, &ctx);
        assert!(
            app.needle3.open_modal && !app.needle3.pending_conflicts.is_empty(),
            "the clash did not open the conflict window"
        );
        assert_eq!(std::fs::read(right.join("free.txt")).unwrap(), b"free-src");
        click_named(
            &mut app,
            &ctx,
            "취소",
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        assert!(!app.needle3.open_modal);
        assert!(app.needle3.pending_conflicts.is_empty());
        assert_eq!(
            std::fs::read(right.join("clash.txt")).unwrap(),
            b"old-bytes"
        );
        assert_eq!(std::fs::read(left.join("clash.txt")).unwrap(), b"new-bytes");
        assert_eq!(std::fs::read(right.join("free.txt")).unwrap(), b"free-src");
        assert!(crate::file_clipboard::files().unwrap().is_none());
        run(&mut app, &ctx);
        assert!(!app.needle3.open_modal, "the conflict window opened again");
        assert!(app.needle3.pending_conflicts.is_empty());
        press(&mut app, &ctx, Some(egui::Key::V), ctrl(), false);
        assert_eq!(
            std::fs::read(right.join("clash.txt")).unwrap(),
            b"old-bytes"
        );
        assert!(left.join("clash.txt").is_file());
        assert!(!app.needle3.open_modal);
    }

    /// Esc is the same as Cancel.
    #[test]
    fn escape_cancels_the_conflict_list() {
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        std::fs::write(left.join("clash.txt"), b"new-bytes").unwrap();
        std::fs::write(right.join("clash.txt"), b"old-bytes").unwrap();
        let mut app = panes_at(&left, &right);
        let ctx = egui::Context::default();
        cut_everything_into_the_other_pane(&mut app, &ctx);
        let shown = all_names(&tree(&mut app, &ctx));
        assert!(shown.contains("새 파일"), "{shown}");
        assert!(shown.contains("기존 파일"), "{shown}");
        assert!(shown.contains("만든 날짜"), "{shown}");
        assert!(shown.contains("수정한 날짜"), "{shown}");
        assert!(shown.contains("9 B"), "{shown}");
        assert!(shown.contains("clash.txt"), "{shown}");
        assert!(shown.contains("⏭ 건너뛰기"), "{shown}");
        assert!(shown.contains("새 파일로 덮어쓰기"), "{shown}");
        assert!(shown.contains("둘 다 남기기"), "{shown}");
        press(
            &mut app,
            &ctx,
            Some(egui::Key::Escape),
            egui::Modifiers::NONE,
            false,
        );
        assert!(!app.needle3.open_modal);
        assert!(app.needle3.pending_conflicts.is_empty());
        assert_eq!(
            std::fs::read(right.join("clash.txt")).unwrap(),
            b"old-bytes"
        );
        assert_eq!(std::fs::read(left.join("clash.txt")).unwrap(), b"new-bytes");
        assert!(crate::file_clipboard::files().unwrap().is_none());
        run(&mut app, &ctx);
        assert!(
            !app.needle3.open_modal,
            "Esc left the conflict window to reopen"
        );
    }

    fn decide_and_apply(
        app: &mut AiCommanderApp,
        ctx: &egui::Context,
        decision: crate::ai_needle3::ConflictDecision,
    ) {
        app.needle3.pending_conflicts[0].chosen_decision = decision;
        click_named(
            app,
            ctx,
            "결정 사항 일괄 적용 실행",
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
    }

    /// Skip finishes the cut. The files stay, and the cut is not pasted again.
    #[test]
    fn skip_all_leaves_the_files_and_clears_the_cut() {
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        std::fs::write(left.join("clash.txt"), b"new-bytes").unwrap();
        std::fs::write(right.join("clash.txt"), b"old-bytes").unwrap();
        let mut app = panes_at(&left, &right);
        let ctx = egui::Context::default();
        cut_everything_into_the_other_pane(&mut app, &ctx);
        decide_and_apply(&mut app, &ctx, crate::ai_needle3::ConflictDecision::Skip);
        assert_eq!(std::fs::read(left.join("clash.txt")).unwrap(), b"new-bytes");
        assert_eq!(
            std::fs::read(right.join("clash.txt")).unwrap(),
            b"old-bytes"
        );
        assert!(crate::file_clipboard::files().unwrap().is_none());
        press(&mut app, &ctx, Some(egui::Key::V), ctrl(), false);
        assert!(left.join("clash.txt").is_file());
        assert_eq!(
            std::fs::read(right.join("clash.txt")).unwrap(),
            b"old-bytes"
        );
        assert!(
            app.needle3.pending_conflicts.is_empty(),
            "skip left a conflict to apply again"
        );
    }

    /// Keep both stores the new file as `clash_1.txt`.
    #[test]
    fn keep_both_from_the_conflict_window_renames_the_new_file() {
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        std::fs::write(left.join("clash.txt"), b"new-bytes").unwrap();
        std::fs::write(right.join("clash.txt"), b"old-bytes").unwrap();
        let mut app = panes_at(&left, &right);
        let ctx = egui::Context::default();
        cut_everything_into_the_other_pane(&mut app, &ctx);
        decide_and_apply(
            &mut app,
            &ctx,
            crate::ai_needle3::ConflictDecision::KeepBothWithSuffix,
        );
        assert_eq!(
            std::fs::read(right.join("clash.txt")).unwrap(),
            b"old-bytes"
        );
        assert_eq!(
            std::fs::read(right.join("clash_1.txt")).unwrap(),
            b"new-bytes"
        );
        assert!(!left.join("clash.txt").exists());
        assert!(crate::file_clipboard::files().unwrap().is_none());
    }

    /// Overwrite replaces the existing file with the new one.
    #[test]
    fn overwrite_from_the_conflict_window_replaces_the_file() {
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        std::fs::write(left.join("clash.txt"), b"new-bytes").unwrap();
        std::fs::write(right.join("clash.txt"), b"old-bytes").unwrap();
        let mut app = panes_at(&left, &right);
        let ctx = egui::Context::default();
        cut_everything_into_the_other_pane(&mut app, &ctx);
        decide_and_apply(
            &mut app,
            &ctx,
            crate::ai_needle3::ConflictDecision::OverwriteWithSource,
        );
        assert_eq!(
            std::fs::read(right.join("clash.txt")).unwrap(),
            b"new-bytes"
        );
        assert!(!left.join("clash.txt").exists());
        assert!(!right.join("clash_1.txt").exists());
        assert!(crate::file_clipboard::files().unwrap().is_none());
    }

    fn set_mtime(path: &std::path::Path, secs: u64) {
        use std::time::{Duration, UNIX_EPOCH};
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_times(
            std::fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(secs)),
        )
        .unwrap();
    }

    /// The conflict-window button clears the list, parks the loser, and ends the cut.
    #[test]
    fn resolve_for_me_clears_the_list_the_cut_and_names_the_move() {
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        std::fs::write(left.join("clash.txt"), b"new-bytes").unwrap();
        std::fs::write(right.join("clash.txt"), b"old-bytes").unwrap();
        set_mtime(&left.join("clash.txt"), 1_800_000_000);
        set_mtime(&right.join("clash.txt"), 1_700_000_000);
        let mut app = panes_at(&left, &right);
        let ctx = egui::Context::default();
        cut_everything_into_the_other_pane(&mut app, &ctx);
        let shown = all_names(&tree(&mut app, &ctx));
        assert!(shown.contains("알아서 하기"), "{shown}");
        assert!(shown.contains(".conflicts 폴더로 옮깁니다"), "{shown}");
        click_named(
            &mut app,
            &ctx,
            "알아서 하기",
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        assert!(app.needle3.pending_conflicts.is_empty());
        assert_eq!(
            std::fs::read(right.join("clash.txt")).unwrap(),
            b"new-bytes"
        );
        assert!(!left.join("clash.txt").exists());
        let parked = std::fs::read_dir(right.join(".conflicts"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        assert_eq!(std::fs::read(&parked).unwrap(), b"old-bytes");
        let i18n = crate::i18n::I18n::new(crate::config::Language::Korean);
        let notices = app.needle3.queued_notice_texts().join("\n");
        assert!(
            notices.contains(&i18n.conflict_auto_moved_notice(1)),
            "{notices}"
        );
        assert!(crate::file_clipboard::files().unwrap().is_none());
        let shown = all_names(&tree(&mut app, &ctx));
        assert!(shown.contains(".conflicts 폴더 열기"), "{shown}");
        assert!(shown.contains("이전 충돌 정리 취소"), "{shown}");
        click_named(
            &mut app,
            &ctx,
            "이전 충돌 정리 취소",
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        assert_eq!(std::fs::read(left.join("clash.txt")).unwrap(), b"new-bytes");
        assert_eq!(
            std::fs::read(right.join("clash.txt")).unwrap(),
            b"old-bytes"
        );
        assert!(!right.join(".conflicts").exists());
        let notices = app.needle3.queued_notice_texts().join("\n");
        assert!(notices.contains(&i18n.conflict_undo_done(2)), "{notices}");
    }

    /// A place that fails puts the destination back and leaves the cut on the clipboard.
    #[test]
    fn a_failed_resolve_for_me_keeps_the_cut() {
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        std::fs::write(left.join("clash.txt"), b"new-bytes").unwrap();
        std::fs::write(right.join("clash.txt"), b"old-bytes").unwrap();
        set_mtime(&left.join("clash.txt"), 1_800_000_000);
        set_mtime(&right.join("clash.txt"), 1_700_000_000);
        let mut app = panes_at(&left, &right);
        let ctx = egui::Context::default();
        cut_everything_into_the_other_pane(&mut app, &ctx);
        let _fail = crate::conflict_auto::FailNextPlace::arm();
        click_named(
            &mut app,
            &ctx,
            "알아서 하기",
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        assert!(app.needle3.pending_conflicts.is_empty());
        assert_eq!(
            std::fs::read(right.join("clash.txt")).unwrap(),
            b"old-bytes"
        );
        assert_eq!(std::fs::read(left.join("clash.txt")).unwrap(), b"new-bytes");
        assert!(!right.join(".conflicts").exists());
        assert!(crate::file_clipboard::files().unwrap().is_some());
    }

    /// One failure in the list keeps the cut. The item that did land stays moved.
    #[test]
    fn a_partial_resolve_for_me_keeps_the_cut() {
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        for name in ["a.txt", "b.txt"] {
            std::fs::write(left.join(name), b"new-bytes").unwrap();
            std::fs::write(right.join(name), b"old-bytes").unwrap();
            set_mtime(&left.join(name), 1_800_000_000);
            set_mtime(&right.join(name), 1_700_000_000);
        }
        let mut app = panes_at(&left, &right);
        let ctx = egui::Context::default();
        cut_everything_into_the_other_pane(&mut app, &ctx);
        assert_eq!(app.needle3.pending_conflicts.len(), 2);
        let _fail = crate::conflict_auto::FailNextPlace::arm();
        click_named(
            &mut app,
            &ctx,
            "알아서 하기",
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        assert!(app.needle3.pending_conflicts.is_empty());
        let a_moved = !left.join("a.txt").exists();
        let b_moved = !left.join("b.txt").exists();
        assert!(
            a_moved != b_moved,
            "one place should fail and the other should land"
        );
        assert!(crate::file_clipboard::files().unwrap().is_some());
    }

    /// The same bytes are not a failure. The cut ends and the source file stays.
    #[test]
    fn a_same_content_resolve_for_me_clears_the_cut_and_leaves_the_source() {
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        std::fs::write(left.join("same.txt"), b"same-bytes").unwrap();
        std::fs::write(right.join("same.txt"), b"same-bytes").unwrap();
        set_mtime(&left.join("same.txt"), 1_700_000_000);
        set_mtime(&right.join("same.txt"), 1_700_000_000);
        let mut app = panes_at(&left, &right);
        let ctx = egui::Context::default();
        cut_everything_into_the_other_pane(&mut app, &ctx);
        click_named(
            &mut app,
            &ctx,
            "알아서 하기",
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        assert!(app.needle3.pending_conflicts.is_empty());
        assert_eq!(std::fs::read(left.join("same.txt")).unwrap(), b"same-bytes");
        assert_eq!(
            std::fs::read(right.join("same.txt")).unwrap(),
            b"same-bytes"
        );
        assert!(!right.join(".conflicts").exists());
        let i18n = crate::i18n::I18n::new(crate::config::Language::Korean);
        let notices = app.needle3.queued_notice_texts().join("\n");
        assert!(
            notices.contains(&i18n.conflict_auto_skipped_same(1)),
            "{notices}"
        );
        assert!(crate::file_clipboard::files().unwrap().is_none());
    }

    /// Choosing the created-date radio writes it, and a later load still has it.
    #[test]
    fn choosing_the_created_date_criterion_is_saved() {
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        std::fs::write(left.join("clash.txt"), b"new-bytes").unwrap();
        std::fs::write(right.join("clash.txt"), b"old-bytes").unwrap();
        let mut app = panes_at(&left, &right);
        let ctx = egui::Context::default();
        cut_everything_into_the_other_pane(&mut app, &ctx);
        click_named(
            &mut app,
            &ctx,
            "만든 날짜가 최신인 쪽",
            egui::accesskit::Role::RadioButton,
            egui::Modifiers::NONE,
        );
        assert_eq!(
            app.config.ai.conflict_auto_criterion,
            crate::config::ConflictCriterion::Created
        );
        let loaded = crate::config::AppConfig::load();
        assert_eq!(
            loaded.ai.conflict_auto_criterion,
            crate::config::ConflictCriterion::Created
        );
    }

    /// Puts write permission back so the temp directory can be removed.
    #[cfg(unix)]
    struct RestoreWrite {
        dir: std::path::PathBuf,
        file: std::path::PathBuf,
    }

    #[cfg(unix)]
    impl Drop for RestoreWrite {
        fn drop(&mut self) {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(meta) = std::fs::metadata(&self.dir) {
                let mut mode = meta.permissions();
                mode.set_mode(0o755);
                let _ = std::fs::set_permissions(&self.dir, mode);
            }
            if let Ok(meta) = std::fs::metadata(&self.file) {
                let mut mode = meta.permissions();
                mode.set_mode(0o644);
                let _ = std::fs::set_permissions(&self.file, mode);
            }
        }
    }

    /// An apply that fails leaves the cut, so it can be pasted again.
    #[cfg(unix)]
    #[test]
    fn a_failed_conflict_apply_keeps_the_cut() {
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        std::fs::write(left.join("clash.txt"), b"new-bytes").unwrap();
        std::fs::write(right.join("clash.txt"), b"old-bytes").unwrap();
        let mut app = panes_at(&left, &right);
        let ctx = egui::Context::default();
        cut_everything_into_the_other_pane(&mut app, &ctx);
        // Rename needs a writable directory. `fs::copy` writes the existing
        // file, so that file is not writable either. Root would ignore both.
        use std::os::unix::fs::PermissionsExt;
        let clash = right.join("clash.txt");
        let mut dir_mode = std::fs::metadata(&right).unwrap().permissions();
        dir_mode.set_mode(0o555);
        std::fs::set_permissions(&right, dir_mode).unwrap();
        let mut file_mode = std::fs::metadata(&clash).unwrap().permissions();
        file_mode.set_mode(0o444);
        std::fs::set_permissions(&clash, file_mode).unwrap();
        let restore = RestoreWrite {
            dir: right.clone(),
            file: clash.clone(),
        };
        app.needle3.pending_conflicts[0].chosen_decision =
            crate::ai_needle3::ConflictDecision::OverwriteWithSource;
        click_named(
            &mut app,
            &ctx,
            "결정 사항 일괄 적용 실행",
            egui::accesskit::Role::Button,
            egui::Modifiers::NONE,
        );
        drop(restore);
        assert_eq!(
            std::fs::read(right.join("clash.txt")).unwrap(),
            b"old-bytes"
        );
        assert_eq!(std::fs::read(left.join("clash.txt")).unwrap(), b"new-bytes");
        assert_eq!(
            crate::file_clipboard::files().unwrap().unwrap().op,
            crate::file_clipboard::ClipboardOp::Cut
        );
    }

    /// A copy that fails for a reason other than a link copy puts that reason
    /// on the status line. A count alone used to hide it.
    #[test]
    fn a_plain_copy_failure_names_the_reason() {
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        let src = left.join("note.txt");
        std::fs::write(&src, b"bytes").unwrap();
        let blocked = tmp.path().join("blocked");
        std::fs::write(&blocked, b"x").unwrap();
        let mut app = panes_at(&left, &right);
        app.status_text.clear();
        app.config.language = crate::config::Language::Korean;
        let counts = app.transfer_into(false, vec![src], blocked.clone(), None);
        assert_eq!(counts.completed, 0);
        assert_eq!(counts.failed, 1);
        let phrase = crate::i18n::I18n::new(crate::config::Language::Korean)
            .failed_to_create(&blocked.display().to_string());
        assert!(
            app.status_text.contains(&format!("{phrase}: ")),
            "{}",
            app.status_text
        );
        assert!(
            !app.status_text.contains("Failed to create"),
            "{}",
            app.status_text
        );
        assert!(app.status_text.contains("blocked"), "{}", app.status_text);
    }

    /// Ctrl+C, Ctrl+X, and Ctrl+V do nothing while a text field or a dialog has the keys.
    #[test]
    fn clipboard_keys_do_nothing_in_a_text_field_or_dialog() {
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let right = tmp.path().join("right");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&right).unwrap();
        std::fs::write(left.join("note.txt"), b"keep").unwrap();
        let mut app = panes_at(&left, &right);
        let ctx = egui::Context::default();
        tab_mut(&mut app, 0, 0).select_all_files();
        press(
            &mut app,
            &ctx,
            Some(egui::Key::F6),
            egui::Modifiers::NONE,
            false,
        );
        let before = crate::file_clipboard::files().unwrap().unwrap();
        let unchanged = |app: &AiCommanderApp| {
            assert_eq!(std::fs::read(left.join("note.txt")).unwrap(), b"keep");
            assert!(!right.join("note.txt").exists());
            let clip = crate::file_clipboard::files().unwrap().unwrap();
            assert_eq!(clip.op, before.op);
            assert_eq!(clip.paths, before.paths);
            assert!(app.needle3.pending_conflicts.is_empty());
        };
        let press_clipboard = |app: &mut AiCommanderApp, ctx: &egui::Context, key| {
            assert!(
                ctx.wants_keyboard_input() || app.modal_open(),
                "Ctrl+{key:?} was not aimed at a text field or a dialog"
            );
            // The cut names the left folder. Pasting there is the same place
            // and changes nothing, so the other pane is the paste target.
            // A shortcut that runs moves `note.txt`.
            app.window_mgr.windows[0].active_pane = 1;
            press(app, ctx, Some(key), ctrl(), false);
        };
        click_named(
            &mut app,
            &ctx,
            "이 폴더에서 찾기",
            egui::accesskit::Role::TextInput,
            egui::Modifiers::NONE,
        );
        press_clipboard(&mut app, &ctx, egui::Key::V);
        press_clipboard(&mut app, &ctx, egui::Key::C);
        press_clipboard(&mut app, &ctx, egui::Key::X);
        unchanged(&app);

        click_named(
            &mut app,
            &ctx,
            "경로",
            egui::accesskit::Role::TextInput,
            egui::Modifiers::NONE,
        );
        press_clipboard(&mut app, &ctx, egui::Key::V);
        unchanged(&app);

        app.modal = ModalDialog::RenameSingle {
            target_path: left.join("note.txt"),
            new_name: "note.txt".to_string(),
            problem: None,
        };
        press_clipboard(&mut app, &ctx, egui::Key::V);
        unchanged(&app);
        app.modal = ModalDialog::None;

        app.config
            .ai
            .add_connection(crate::config::ConnectionPreset::Ollama);
        app.ai_settings.open = true;
        // One frame lays the settings window out. The next click focuses the
        // window, and the one after focuses the address field.
        let _ = tree(&mut app, &ctx);
        click_named(
            &mut app,
            &ctx,
            "주소",
            egui::accesskit::Role::TextInput,
            egui::Modifiers::NONE,
        );
        click_named(
            &mut app,
            &ctx,
            "주소",
            egui::accesskit::Role::TextInput,
            egui::Modifiers::NONE,
        );
        press_clipboard(&mut app, &ctx, egui::Key::V);
        press_clipboard(&mut app, &ctx, egui::Key::X);
        unchanged(&app);
    }
}

/// A drag on the file list selects rows and does not scroll.
///
/// The list is long enough to scroll. The drag starts away from the top and
/// bottom edges, so the rubber band itself is not what would move the offset.
/// Re-enabling drag-to-scroll moves that offset. Removing the band leaves the
/// old selection in place.
#[cfg(test)]
mod drag_selection_tests {
    use super::{pane_scroll_salt, AiCommanderApp};
    use crate::config::AppConfig;
    use crate::explorer_ui::Columns;
    use eframe::egui;

    const SCREEN: egui::Vec2 = egui::vec2(1200.0, 800.0);
    /// Ten rows of 30px. `0011.txt` is then 60px below the top of the viewport,
    /// outside the 28px auto-scroll edge.
    const OFFSET: f32 = 300.0;

    fn sample(
        orientation: crate::config::PaneOrientation,
        count: usize,
    ) -> (tempfile::TempDir, AiCommanderApp) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("files");
        std::fs::create_dir(&dir).unwrap();
        for i in 0..count {
            std::fs::write(dir.join(format!("{i:04}.txt")), b"x").unwrap();
        }
        let mut cfg = AppConfig::default();
        cfg.theme.row_height = 30.0;
        cfg.layout.pane_orientation = orientation;
        cfg.layout.show_nav_sidebar = false;
        cfg.layout.show_preview_pane = false;
        cfg.layout.show_function_key_bar = false;
        let app = AiCommanderApp::with_config(dir, cfg);
        (tmp, app)
    }

    fn files() -> (tempfile::TempDir, AiCommanderApp) {
        sample(crate::config::PaneOrientation::SinglePane, 40)
    }

    fn input(events: Vec<egui::Event>, modifiers: egui::Modifiers, time: f64) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
            time: Some(time),
            predicted_dt: 1.0 / 60.0,
            modifiers,
            events,
            ..Default::default()
        }
    }

    fn frame(app: &mut AiCommanderApp, ctx: &egui::Context, modifiers: egui::Modifiers) {
        let time = ctx.input(|i| i.time) + 1.0 / 60.0;
        let _ = ctx.run(input(Vec::new(), modifiers, time), |ctx| app.frame(ctx));
    }

    fn warm(app: &mut AiCommanderApp, ctx: &egui::Context) {
        for _ in 0..4 {
            frame(app, ctx, egui::Modifiers::NONE);
        }
    }

    struct ListView {
        id: egui::Id,
        offset: f32,
    }

    fn list_view(app: &AiCommanderApp, ctx: &egui::Context) -> ListView {
        let window_id = app.window_mgr.windows[0].window_id;
        let mut ready = Vec::new();
        for children in 2..7 {
            let mut id = egui::Id::new((egui::ViewportId::ROOT, "central_panel"));
            for _ in 0..children {
                id = id.with(egui::Id::new("child"));
            }
            id = id.with(egui::Id::new(pane_scroll_salt(window_id, 0)));
            let Some(state) = egui::scroll_area::State::load(ctx, id) else {
                continue;
            };
            let Some(height) = ctx.viewport(|state| {
                state
                    .prev_pass
                    .widgets
                    .get(id.with(1usize))
                    .map(|widget| widget.rect.height())
            }) else {
                continue;
            };
            if height > 1.0 {
                ready.push(ListView {
                    id,
                    offset: state.offset.y,
                });
            }
        }
        assert_eq!(ready.len(), 1, "expected one file list");
        ready.remove(0)
    }

    fn scroll_to(app: &mut AiCommanderApp, ctx: &egui::Context, offset: f32) -> ListView {
        warm(app, ctx);
        let view = list_view(app, ctx);
        let mut state = egui::scroll_area::State::load(ctx, view.id).unwrap();
        state.offset.y = offset;
        state.store(ctx, view.id);
        frame(app, ctx, egui::Modifiers::NONE);
        let view = list_view(app, ctx);
        assert!(
            (view.offset - offset).abs() < 1.0,
            "scroll did not stay at {offset}, it is {}",
            view.offset
        );
        view
    }

    fn names(app: &AiCommanderApp) -> Vec<String> {
        app.window_mgr.windows[0].panes[0]
            .active_tab()
            .entries
            .iter()
            .map(|entry| entry.name.clone())
            .collect()
    }

    fn marked(app: &AiCommanderApp) -> Vec<String> {
        let tab = app.window_mgr.windows[0].panes[0].active_tab();
        tab.entries
            .iter()
            .filter(|entry| tab.marked_paths.contains(&entry.path))
            .map(|entry| entry.name.clone())
            .collect()
    }

    fn cursor(app: &AiCommanderApp) -> String {
        app.window_mgr.windows[0].panes[0]
            .active_tab()
            .selected_entry()
            .map(|entry| entry.name.clone())
            .unwrap_or_default()
    }

    fn row_rect(app: &mut AiCommanderApp, ctx: &egui::Context, name: &str) -> egui::Rect {
        ctx.enable_accesskit();
        let time = ctx.input(|i| i.time) + 1.0 / 60.0;
        let update = ctx
            .run(input(Vec::new(), egui::Modifiers::NONE, time), |ctx| {
                app.frame(ctx)
            })
            .platform_output
            .accesskit_update
            .expect("AccessKit is on");
        let mut rects = Vec::new();
        for (_, node) in &update.nodes {
            if node.role() != egui::accesskit::Role::Button || node.name() != Some(name) {
                continue;
            }
            let Some(bounds) = node.bounds() else {
                continue;
            };
            rects.push(egui::Rect::from_min_max(
                egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
                egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
            ));
        }
        assert_eq!(rects.len(), 1, "{name} bounds: {rects:?}");
        rects.remove(0)
    }

    fn columns() -> Columns {
        Columns {
            kind: true,
            size: true,
            date: true,
        }
    }

    /// Press, move in eight steps, and release. One more frame drops the drag.
    fn drag(
        app: &mut AiCommanderApp,
        ctx: &egui::Context,
        from: egui::Pos2,
        to: egui::Pos2,
        modifiers: egui::Modifiers,
    ) {
        let mut time = ctx.input(|i| i.time);
        let mut step = |events: Vec<egui::Event>, dt: f64| {
            time += dt;
            let _ = ctx.run(input(events, modifiers, time), |ctx| app.frame(ctx));
        };
        step(vec![egui::Event::PointerMoved(from)], 0.5);
        step(
            vec![egui::Event::PointerButton {
                pos: from,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers,
            }],
            0.05,
        );
        for i in 1..=8 {
            let t = i as f32 / 8.0;
            let pos = egui::pos2(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t);
            step(vec![egui::Event::PointerMoved(pos)], 0.05);
        }
        step(
            vec![egui::Event::PointerButton {
                pos: to,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers,
            }],
            0.05,
        );
        step(Vec::new(), 0.05);
    }

    fn date_center(row: egui::Rect) -> egui::Pos2 {
        columns().layout(row).date.expect("date column").center()
    }

    fn name_point(row: egui::Rect) -> egui::Pos2 {
        let name = columns().layout(row).name;
        egui::pos2(name.left() + 8.0, row.center().y)
    }

    fn primary() -> egui::Modifiers {
        egui::Modifiers {
            ctrl: true,
            command: true,
            ..egui::Modifiers::NONE
        }
    }

    fn shift() -> egui::Modifiers {
        egui::Modifiers::SHIFT
    }

    /// Dragging across the date column selects those rows and leaves the offset.
    #[test]
    fn a_drag_outside_the_name_selects_the_rows_and_does_not_scroll() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        let before = scroll_to(&mut app, &ctx, OFFSET);
        let drag_rect = before.id.with("area");
        let scrolls_by_drag =
            ctx.viewport(|state| state.prev_pass.widgets.get(drag_rect).is_some());
        assert!(
            !scrolls_by_drag,
            "the file list still has egui's drag-to-scroll rect"
        );
        assert_eq!(
            names(&app)[12..=15],
            [
                "0011.txt".to_string(),
                "0012.txt".to_string(),
                "0013.txt".to_string(),
                "0014.txt".to_string()
            ]
        );
        let from = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        let to = date_center(row_rect(&mut app, &ctx, "0014.txt"));
        drag(&mut app, &ctx, from, to, egui::Modifiers::NONE);
        assert_eq!(
            marked(&app),
            ["0011.txt", "0012.txt", "0013.txt", "0014.txt"]
        );
        assert_eq!(cursor(&app), "0014.txt");
        let after = list_view(&app, &ctx);
        assert!(
            (after.offset - before.offset).abs() < 1.0,
            "drag scrolled from {} to {}",
            before.offset,
            after.offset
        );
    }

    /// The wheel still scrolls after drag-to-scroll is turned off.
    #[test]
    fn the_wheel_still_scrolls_the_file_list() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        let before = scroll_to(&mut app, &ctx, OFFSET);
        let over = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        let time = ctx.input(|i| i.time) + 0.05;
        let _ = ctx.run(
            input(
                vec![
                    egui::Event::PointerMoved(over),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, -6.0),
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                egui::Modifiers::NONE,
                time,
            ),
            |ctx| app.frame(ctx),
        );
        let after = list_view(&app, &ctx);
        assert!(
            (after.offset - (before.offset + 6.0)).abs() < 1.0,
            "wheel moved the offset from {} to {}",
            before.offset,
            after.offset
        );
    }

    /// Ctrl toggles the rows under the band against the selection it started with.
    #[test]
    fn ctrl_drag_toggles_the_rows_under_the_band() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        let before = scroll_to(&mut app, &ctx, OFFSET);
        {
            let tab = app.window_mgr.windows[0].panes[0].active_tab_mut();
            let keep = tab
                .entries
                .iter()
                .position(|entry| entry.name == "0009.txt")
                .unwrap();
            let flip = tab
                .entries
                .iter()
                .position(|entry| entry.name == "0012.txt")
                .unwrap();
            tab.click_row(keep, false, false);
            tab.click_row(flip, false, true);
        }
        let from = date_center(row_rect(&mut app, &ctx, "0012.txt"));
        let to = date_center(row_rect(&mut app, &ctx, "0014.txt"));
        drag(&mut app, &ctx, from, to, primary());
        assert_eq!(marked(&app), ["0009.txt", "0013.txt", "0014.txt"]);
        assert_eq!(cursor(&app), "0014.txt");
        let after = list_view(&app, &ctx);
        assert!((after.offset - before.offset).abs() < 1.0);
    }

    /// Shift adds the rows under the band and keeps what was already selected.
    #[test]
    fn shift_drag_adds_the_rows_under_the_band() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        scroll_to(&mut app, &ctx, OFFSET);
        {
            let tab = app.window_mgr.windows[0].panes[0].active_tab_mut();
            let keep = tab
                .entries
                .iter()
                .position(|entry| entry.name == "0009.txt")
                .unwrap();
            tab.click_row(keep, false, false);
        }
        let from = date_center(row_rect(&mut app, &ctx, "0012.txt"));
        let to = date_center(row_rect(&mut app, &ctx, "0013.txt"));
        drag(&mut app, &ctx, from, to, shift());
        assert_eq!(marked(&app), ["0009.txt", "0012.txt", "0013.txt"]);
        assert_eq!(cursor(&app), "0013.txt");
    }

    /// A drag that starts on the icon keeps a selection that already contains
    /// that file, moves the focus, and does not scroll.
    #[test]
    fn a_drag_on_the_name_keeps_the_selection_and_does_not_scroll() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        let before = scroll_to(&mut app, &ctx, OFFSET);
        {
            let tab = app.window_mgr.windows[0].panes[0].active_tab_mut();
            let first = tab
                .entries
                .iter()
                .position(|entry| entry.name == "0011.txt")
                .unwrap();
            let focus = tab
                .entries
                .iter()
                .position(|entry| entry.name == "0009.txt")
                .unwrap();
            tab.click_row(first, false, false);
            tab.click_row(focus, false, true);
        }
        assert_eq!(cursor(&app), "0009.txt");
        let row = row_rect(&mut app, &ctx, "0011.txt");
        let from = name_point(row);
        let to = egui::pos2(from.x, from.y + 36.0);
        drag(&mut app, &ctx, from, to, egui::Modifiers::NONE);
        assert_eq!(marked(&app), ["0009.txt", "0011.txt"]);
        assert_eq!(cursor(&app), "0011.txt");
        let after = list_view(&app, &ctx);
        assert!(
            (after.offset - before.offset).abs() < 1.0,
            "name drag scrolled from {} to {}",
            before.offset,
            after.offset
        );
    }

    /// Holding the pointer on the bottom edge scrolls while it is not moving.
    /// A stationary pointer would not move the offset through drag-to-scroll.
    #[test]
    fn holding_the_pointer_on_the_bottom_edge_scrolls_the_list() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        scroll_to(&mut app, &ctx, OFFSET);
        let from = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        let window_id = app.window_mgr.windows[0].window_id;
        let bottom = app
            .pane_list_view
            .get(&(window_id, 0))
            .expect("list viewport")
            .viewport
            .bottom();
        let edge = egui::pos2(from.x, bottom - 2.0);
        let mut time = ctx.input(|i| i.time);
        let modifiers = egui::Modifiers::NONE;
        let mut deliver = |app: &mut AiCommanderApp, events: Vec<egui::Event>, dt: f64| {
            time += dt;
            let _ = ctx.run(input(events, modifiers, time), |ctx| app.frame(ctx));
        };
        deliver(&mut app, vec![egui::Event::PointerMoved(from)], 0.5);
        deliver(
            &mut app,
            vec![egui::Event::PointerButton {
                pos: from,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers,
            }],
            0.05,
        );
        deliver(&mut app, vec![egui::Event::PointerMoved(edge)], 0.05);
        let arrived = list_view(&app, &ctx).offset;
        for _ in 0..12 {
            deliver(&mut app, vec![egui::Event::PointerMoved(edge)], 1.0 / 60.0);
        }
        let held = list_view(&app, &ctx).offset;
        assert!(
            held > arrived + 40.0,
            "holding the edge did not scroll: arrived {arrived}, held {held}"
        );
        deliver(
            &mut app,
            vec![egui::Event::PointerButton {
                pos: edge,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers,
            }],
            0.05,
        );
    }

    /// A point on the row, outside the file name, in that pane's list.
    fn pane_row_point(
        app: &AiCommanderApp,
        ctx: &egui::Context,
        pane: usize,
        name: &str,
    ) -> egui::Pos2 {
        let window_id = app.window_mgr.windows[0].window_id;
        let view = app
            .pane_list_view
            .get(&(window_id, pane))
            .unwrap_or_else(|| panic!("pane {pane} has no file list"));
        let offset = egui::scroll_area::State::load(ctx, view.scroll_id)
            .unwrap_or_else(|| panic!("pane {pane} has no scroll state"))
            .offset
            .y;
        let index = entry_index(app, pane, name) as f32;
        egui::pos2(
            view.viewport.right() - 12.0,
            view.viewport.top() + (index * view.row_h - offset) + view.row_h * 0.5,
        )
    }

    fn marked_pane(app: &AiCommanderApp, pane: usize) -> Vec<String> {
        let tab = app.window_mgr.windows[0].panes[pane].active_tab();
        tab.entries
            .iter()
            .filter(|entry| tab.marked_paths.contains(&entry.path))
            .map(|entry| entry.name.clone())
            .collect()
    }

    fn entry_index(app: &AiCommanderApp, pane: usize, name: &str) -> usize {
        app.window_mgr.windows[0].panes[pane]
            .active_tab()
            .entries
            .iter()
            .position(|entry| entry.name == name)
            .unwrap_or_else(|| panic!("{name} is not in pane {pane}"))
    }

    fn click_once(app: &mut AiCommanderApp, ctx: &egui::Context, at: egui::Pos2) {
        let time = ctx.input(|i| i.time) + 0.5;
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = ctx.run(
            input(
                vec![egui::Event::PointerMoved(at), button(true), button(false)],
                egui::Modifiers::NONE,
                time,
            ),
            |ctx| app.frame(ctx),
        );
    }

    fn touch_at(phase: egui::TouchPhase, pos: egui::Pos2) -> egui::Event {
        touch_id(phase, pos, 0)
    }

    fn touch_id(phase: egui::TouchPhase, pos: egui::Pos2, id: u64) -> egui::Event {
        egui::Event::Touch {
            device_id: egui::TouchDeviceId(0),
            id: egui::TouchId(id),
            phase,
            pos,
            force: None,
        }
    }

    fn primary_button(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    fn secondary_button(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// Press, then move. The button stays down. `touch` sends [`egui::Event::Touch`]
    /// on the press and on every move. `hold` is how long the press sits still
    /// before the first move.
    fn press_toward(
        app: &mut AiCommanderApp,
        ctx: &egui::Context,
        from: egui::Pos2,
        to: egui::Pos2,
        touch: bool,
        hold: f64,
    ) -> f64 {
        let mut time = ctx.input(|i| i.time);
        let mut deliver = |events: Vec<egui::Event>, dt: f64| {
            time += dt;
            let _ = ctx.run(input(events, egui::Modifiers::NONE, time), |ctx| {
                app.frame(ctx)
            });
        };
        let mut approach = vec![egui::Event::PointerMoved(from)];
        if touch {
            approach.push(touch_at(egui::TouchPhase::Start, from));
        }
        deliver(approach, 0.5);
        let mut press = vec![primary_button(from, true)];
        if touch {
            press.insert(0, touch_at(egui::TouchPhase::Start, from));
        }
        deliver(press, 0.05);
        let mut waited = 0.0;
        while waited < hold {
            let step = (hold - waited).min(0.5);
            waited += step;
            let mut still = vec![egui::Event::PointerMoved(from)];
            if touch {
                still.push(touch_at(egui::TouchPhase::Move, from));
            }
            deliver(still, step);
        }
        for i in 1..=8 {
            let t = i as f32 / 8.0;
            let pos = egui::pos2(from.x + (to.x - from.x) * t, from.y + (to.y - from.y) * t);
            let mut moved = vec![egui::Event::PointerMoved(pos)];
            if touch {
                moved.push(touch_at(egui::TouchPhase::Move, pos));
            }
            deliver(moved, 0.05);
        }
        time
    }

    fn release_at(app: &mut AiCommanderApp, ctx: &egui::Context, at: egui::Pos2, touch: bool) {
        let time = ctx.input(|i| i.time) + 0.05;
        let mut events = vec![primary_button(at, false)];
        if touch {
            events.push(touch_at(egui::TouchPhase::End, at));
        }
        let _ = ctx.run(input(events, egui::Modifiers::NONE, time), |ctx| {
            app.frame(ctx)
        });
        frame(app, ctx, egui::Modifiers::NONE);
    }

    /// `between(0, 42, 100, 15)` is the frame case: 0014.txt up to 0011.txt.
    #[test]
    fn a_drag_upward_selects_those_rows_and_focuses_the_top() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        let before = scroll_to(&mut app, &ctx, OFFSET);
        let from = date_center(row_rect(&mut app, &ctx, "0014.txt"));
        let to = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        drag(&mut app, &ctx, from, to, egui::Modifiers::NONE);
        assert_eq!(
            marked(&app),
            ["0011.txt", "0012.txt", "0013.txt", "0014.txt"]
        );
        assert_eq!(cursor(&app), "0011.txt");
        let after = list_view(&app, &ctx);
        assert!(
            (after.offset - before.offset).abs() < 1.0,
            "upward drag scrolled from {} to {}",
            before.offset,
            after.offset
        );
    }

    /// Starting a drag on the pane that is not active makes it the active pane.
    #[test]
    fn a_drag_on_the_left_or_right_pane_activates_that_pane() {
        let (_tmp, mut app) = sample(crate::config::PaneOrientation::HorizontalDual, 40);
        let ctx = egui::Context::default();
        // The right pane opens on the home folder. Point it at the same files.
        let dir = app.window_mgr.windows[0].panes[0]
            .active_tab()
            .current_dir
            .clone();
        let show_hidden = app.config.layout.show_hidden_files;
        app.window_mgr.windows[0].panes[1]
            .active_tab_mut()
            .navigate_to(dir, show_hidden);
        warm(&mut app, &ctx);
        assert_eq!(app.window_mgr.windows[0].active_pane, 0);
        let right_from = pane_row_point(&app, &ctx, 1, "0001.txt");
        let right_to = pane_row_point(&app, &ctx, 1, "0003.txt");
        let left_from = pane_row_point(&app, &ctx, 0, "0001.txt");
        let left_to = pane_row_point(&app, &ctx, 0, "0003.txt");
        assert!(left_from.x < right_from.x);
        drag(&mut app, &ctx, right_from, right_to, egui::Modifiers::NONE);
        assert_eq!(app.window_mgr.windows[0].active_pane, 1);
        assert_eq!(marked_pane(&app, 1), ["0001.txt", "0002.txt", "0003.txt"]);
        assert_eq!(marked_pane(&app, 0), Vec::<String>::new());
        drag(&mut app, &ctx, left_from, left_to, egui::Modifiers::NONE);
        assert_eq!(app.window_mgr.windows[0].active_pane, 0);
        assert_eq!(marked_pane(&app, 0), ["0001.txt", "0002.txt", "0003.txt"]);
    }

    /// One frame, no movement. The background clears. A name leaves that file only.
    #[test]
    fn a_still_click_in_one_frame_clears_the_background_and_selects_the_name() {
        let (_tmp, mut app) = sample(crate::config::PaneOrientation::SinglePane, 3);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let first = entry_index(&app, 0, "0000.txt");
        let second = entry_index(&app, 0, "0001.txt");
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .click_row(first, false, false);
        assert_eq!(marked(&app), ["0000.txt"]);
        let last = row_rect(&mut app, &ctx, "0002.txt");
        let empty = egui::pos2(last.center().x, last.bottom() + 24.0);
        click_once(&mut app, &ctx, empty);
        assert_eq!(marked(&app), Vec::<String>::new());
        {
            let tab = app.window_mgr.windows[0].panes[0].active_tab_mut();
            tab.click_row(first, false, false);
            tab.click_row(second, false, true);
        }
        assert_eq!(marked(&app), ["0000.txt", "0001.txt"]);
        let name = name_point(row_rect(&mut app, &ctx, "0001.txt"));
        click_once(&mut app, &ctx, name);
        assert_eq!(marked(&app), ["0001.txt"]);
        assert_eq!(cursor(&app), "0001.txt");
    }

    /// Held past egui's 0.8s click timeout, without leaving the click distance.
    /// The name is a click, so the other selected file is dropped.
    #[test]
    fn a_mouse_held_still_for_a_second_is_still_a_click() {
        let (_tmp, mut app) = sample(crate::config::PaneOrientation::SinglePane, 3);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let first = entry_index(&app, 0, "0000.txt");
        let second = entry_index(&app, 0, "0001.txt");
        {
            let tab = app.window_mgr.windows[0].panes[0].active_tab_mut();
            tab.click_row(first, false, false);
            tab.click_row(second, false, true);
        }
        let name = name_point(row_rect(&mut app, &ctx, "0001.txt"));
        let mut time = ctx.input(|i| i.time);
        let mut deliver = |events: Vec<egui::Event>, dt: f64| {
            time += dt;
            let _ = ctx.run(input(events, egui::Modifiers::NONE, time), |ctx| {
                app.frame(ctx)
            });
        };
        deliver(vec![egui::Event::PointerMoved(name)], 0.5);
        deliver(vec![primary_button(name, true)], 0.05);
        let mut waited = 0.0;
        while waited < 1.0 {
            waited += 0.25;
            deliver(vec![egui::Event::PointerMoved(name)], 0.25);
        }
        deliver(vec![primary_button(name, false)], 0.05);
        frame(&mut app, &ctx, egui::Modifiers::NONE);
        assert_eq!(marked(&app), ["0001.txt"]);
        assert_eq!(cursor(&app), "0001.txt");
    }

    /// The mouse does not wait out the touch hold. The first move is the drag.
    #[test]
    fn a_mouse_drag_starts_on_the_first_move() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        let before = scroll_to(&mut app, &ctx, OFFSET);
        let from = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        let to = egui::pos2(from.x, from.y + 40.0);
        press_toward(&mut app, &ctx, from, to, false, 0.0);
        assert_eq!(marked(&app), ["0011.txt", "0012.txt"]);
        assert_eq!(cursor(&app), "0012.txt");
        let after = list_view(&app, &ctx);
        assert!(
            (after.offset - before.offset).abs() < 1.0,
            "mouse drag scrolled from {} to {}",
            before.offset,
            after.offset
        );
    }

    /// A touch that moves at once scrolls. A touch held past the 0.8s hold, then
    /// moved, is a drag and the list does not scroll.
    #[test]
    fn a_touch_that_moves_at_once_scrolls_and_after_the_hold_drags() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        let before = scroll_to(&mut app, &ctx, OFFSET);
        let from = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        let to = egui::pos2(from.x, from.y + 40.0);
        press_toward(&mut app, &ctx, from, to, true, 0.0);
        let scrolled = list_view(&app, &ctx);
        assert!(
            (scrolled.offset - (before.offset - 40.0)).abs() < 1.0,
            "immediate touch moved the offset from {} to {}",
            before.offset,
            scrolled.offset
        );
        assert_eq!(marked(&app), Vec::<String>::new());
        release_at(&mut app, &ctx, to, true);
        assert_eq!(marked(&app), Vec::<String>::new());

        let again = scroll_to(&mut app, &ctx, OFFSET);
        let from = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        let to = egui::pos2(from.x, from.y + 40.0);
        press_toward(&mut app, &ctx, from, to, true, 1.0);
        let held = list_view(&app, &ctx);
        assert!(
            (held.offset - again.offset).abs() < 1.0,
            "a 1s touch scrolled from {} to {}",
            again.offset,
            held.offset
        );
        assert_eq!(marked(&app), ["0011.txt", "0012.txt"]);
        assert_eq!(cursor(&app), "0012.txt");
    }

    /// A touch held for the 2s menu wait, then moved, is a drag.
    #[test]
    fn a_touch_held_for_two_seconds_then_moved_selects() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        let before = scroll_to(&mut app, &ctx, OFFSET);
        let from = date_center(row_rect(&mut app, &ctx, "0014.txt"));
        let to = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        press_toward(&mut app, &ctx, from, to, true, 2.0);
        assert_eq!(
            marked(&app),
            ["0011.txt", "0012.txt", "0013.txt", "0014.txt"]
        );
        assert_eq!(cursor(&app), "0011.txt");
        let after = list_view(&app, &ctx);
        assert!(
            (after.offset - before.offset).abs() < 1.0,
            "held touch scrolled from {} to {}",
            before.offset,
            after.offset
        );
    }

    /// The same paths in the same order do not cancel the drag.
    #[test]
    fn a_refresh_with_the_same_listing_keeps_the_drag() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        scroll_to(&mut app, &ctx, OFFSET);
        let from = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        let middle = date_center(row_rect(&mut app, &ctx, "0012.txt"));
        press_toward(&mut app, &ctx, from, middle, false, 0.0);
        assert_eq!(marked(&app), ["0011.txt", "0012.txt"]);
        let show_hidden = app.config.layout.show_hidden_files;
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .refresh(show_hidden);
        let end = date_center(row_rect(&mut app, &ctx, "0014.txt"));
        let time = ctx.input(|i| i.time) + 0.05;
        let _ = ctx.run(
            input(
                vec![egui::Event::PointerMoved(end)],
                egui::Modifiers::NONE,
                time,
            ),
            |ctx| app.frame(ctx),
        );
        release_at(&mut app, &ctx, end, false);
        assert_eq!(
            marked(&app),
            ["0011.txt", "0012.txt", "0013.txt", "0014.txt"]
        );
        assert_ne!(
            app.status_text,
            "폴더 목록이 바뀌어 드래그 선택을 취소했습니다"
        );
    }

    /// Size and modified time are not part of the listing epoch. The drag goes on.
    #[test]
    fn a_refresh_that_changes_only_size_and_mtime_keeps_the_drag() {
        let (tmp, mut app) = files();
        let ctx = egui::Context::default();
        scroll_to(&mut app, &ctx, OFFSET);
        let from = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        let middle = date_center(row_rect(&mut app, &ctx, "0012.txt"));
        press_toward(&mut app, &ctx, from, middle, false, 0.0);
        assert_eq!(marked(&app), ["0011.txt", "0012.txt"]);
        let path = tmp.path().join("files").join("0011.txt");
        std::fs::write(&path, b"much-longer-than-x").unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(
                std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000),
            )
            .unwrap();
        let show_hidden = app.config.layout.show_hidden_files;
        let epoch = app.window_mgr.windows[0].panes[0]
            .active_tab()
            .listing_epoch;
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .refresh(show_hidden);
        assert_eq!(
            app.window_mgr.windows[0].panes[0]
                .active_tab()
                .listing_epoch,
            epoch
        );
        let end = date_center(row_rect(&mut app, &ctx, "0014.txt"));
        let time = ctx.input(|i| i.time) + 0.05;
        let _ = ctx.run(
            input(
                vec![egui::Event::PointerMoved(end)],
                egui::Modifiers::NONE,
                time,
            ),
            |ctx| app.frame(ctx),
        );
        release_at(&mut app, &ctx, end, false);
        assert_eq!(
            marked(&app),
            ["0011.txt", "0012.txt", "0013.txt", "0014.txt"]
        );
        assert_eq!(cursor(&app), "0014.txt");
        assert_ne!(
            app.status_text,
            "폴더 목록이 바뀌어 드래그 선택을 취소했습니다"
        );
    }

    /// A new file during the drag restores the selection from before the press.
    #[test]
    fn a_refresh_that_changes_the_list_cancels_the_drag() {
        let (tmp, mut app) = files();
        let ctx = egui::Context::default();
        scroll_to(&mut app, &ctx, OFFSET);
        let keep = entry_index(&app, 0, "0009.txt");
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .click_row(keep, false, false);
        assert_eq!(marked(&app), ["0009.txt"]);
        let from = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        let to = date_center(row_rect(&mut app, &ctx, "0013.txt"));
        press_toward(&mut app, &ctx, from, to, false, 0.0);
        assert_eq!(marked(&app), ["0011.txt", "0012.txt", "0013.txt"]);
        std::fs::write(tmp.path().join("files").join("0099.txt"), b"x").unwrap();
        let show_hidden = app.config.layout.show_hidden_files;
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .refresh(show_hidden);
        let time = ctx.input(|i| i.time) + 0.05;
        let _ = ctx.run(
            input(
                vec![egui::Event::PointerMoved(to)],
                egui::Modifiers::NONE,
                time,
            ),
            |ctx| app.frame(ctx),
        );
        assert_eq!(
            app.status_text,
            "폴더 목록이 바뀌어 드래그 선택을 취소했습니다"
        );
        assert_eq!(marked(&app), ["0009.txt"]);
        release_at(&mut app, &ctx, to, false);
        assert_eq!(marked(&app), ["0009.txt"]);
        assert_eq!(cursor(&app), "0009.txt");
        assert_eq!(
            app.status_text,
            "폴더 목록이 바뀌어 드래그 선택을 취소했습니다"
        );
    }

    /// The secondary button does not open the row menu while the band is down.
    #[test]
    fn a_right_click_during_a_drag_does_not_open_the_menu() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        scroll_to(&mut app, &ctx, OFFSET);
        let from = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        let to = date_center(row_rect(&mut app, &ctx, "0014.txt"));
        press_toward(&mut app, &ctx, from, to, false, 0.0);
        assert_eq!(
            marked(&app),
            ["0011.txt", "0012.txt", "0013.txt", "0014.txt"]
        );
        ctx.enable_accesskit();
        let time = ctx.input(|i| i.time) + 0.05;
        let secondary = |pressed| egui::Event::PointerButton {
            pos: to,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let update = ctx
            .run(
                input(
                    vec![
                        egui::Event::PointerMoved(to),
                        secondary(true),
                        secondary(false),
                    ],
                    egui::Modifiers::NONE,
                    time,
                ),
                |ctx| app.frame(ctx),
            )
            .platform_output
            .accesskit_update
            .expect("AccessKit is on");
        let delete = crate::i18n::I18n::new(app.config.language).fn_f8_delete();
        let opened = update
            .nodes
            .iter()
            .any(|(_, node)| node.name() == Some(delete));
        assert!(!opened, "the row menu opened during the drag");
        assert_eq!(
            marked(&app),
            ["0011.txt", "0012.txt", "0013.txt", "0014.txt"]
        );
    }

    #[test]
    fn the_cancel_notice_is_written_in_every_language() {
        use crate::config::Language::{
            ChineseSimplified, English, German, Japanese, Korean, Spanish,
        };
        let texts = [
            (Korean, "폴더 목록이 바뀌어 드래그 선택을 취소했습니다"),
            (
                English,
                "The folder listing changed, so the drag selection was canceled",
            ),
            (
                Japanese,
                "フォルダーの一覧が変わったため、ドラッグ選択を取り消しました",
            ),
            (ChineseSimplified, "文件夹列表已变化，拖动选择已取消"),
            (
                Spanish,
                "La lista de la carpeta cambió y se canceló la selección por arrastre",
            ),
            (
                German,
                "Der Ordnerinhalt hat sich geändert, die Zieh-Auswahl wurde abgebrochen",
            ),
        ];
        for (language, text) in texts {
            assert_eq!(
                crate::i18n::I18n::new(language).drag_cancelled_listing_changed(),
                text
            );
        }
    }

    fn deliver(app: &mut AiCommanderApp, ctx: &egui::Context, events: Vec<egui::Event>, time: f64) {
        let _ = ctx.run(input(events, egui::Modifiers::NONE, time), |ctx| {
            app.frame(ctx)
        });
    }

    fn deliver_focused(
        app: &mut AiCommanderApp,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        time: f64,
        focused: bool,
    ) {
        let _ = ctx.run(input_focused(events, time, focused), |ctx| app.frame(ctx));
    }

    fn key_down(key: egui::Key) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// Ctrl+F6 on the frame the listing changed moves the pre-press file, not the band.
    /// F6 is the clipboard cut, so the move this test locks is Ctrl+F6.
    /// F8 on that same kind of frame sends only the pre-press file to the trash.
    #[test]
    fn an_f6_on_the_changed_frame_keeps_the_dragged_files() {
        let (tmp, mut app) = sample(crate::config::PaneOrientation::HorizontalDual, 40);
        let src = tmp.path().join("files");
        let dest = tmp.path().join("other");
        std::fs::create_dir(&dest).unwrap();
        let show_hidden = app.config.layout.show_hidden_files;
        app.window_mgr.windows[0].panes[1]
            .active_tab_mut()
            .navigate_to(dest.clone(), show_hidden);
        assert_eq!(
            app.window_mgr.windows[0].panes[1].active_tab().current_dir,
            dest
        );
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let keep = entry_index(&app, 0, "0009.txt");
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .click_row(keep, false, false);
        let from = pane_row_point(&app, &ctx, 0, "0011.txt");
        let to = pane_row_point(&app, &ctx, 0, "0013.txt");
        press_toward(&mut app, &ctx, from, to, false, 0.0);
        assert_eq!(marked_pane(&app, 0), ["0011.txt", "0012.txt", "0013.txt"]);
        std::fs::write(src.join("0099.txt"), b"x").unwrap();
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .refresh(show_hidden);
        let time = ctx.input(|i| i.time) + 0.05;
        let ctrl = egui::Modifiers {
            alt: false,
            ctrl: true,
            shift: false,
            mac_cmd: false,
            command: false,
        };
        let mut move_key = key_down(egui::Key::F6);
        if let egui::Event::Key { modifiers, .. } = &mut move_key {
            *modifiers = ctrl;
        }
        let _ = ctx.run(
            input(vec![egui::Event::PointerMoved(to), move_key], ctrl, time),
            |ctx| app.frame(ctx),
        );
        assert!(src.join("0011.txt").is_file());
        assert!(src.join("0012.txt").is_file());
        assert!(src.join("0013.txt").is_file());
        assert!(!dest.join("0011.txt").exists());
        assert!(!dest.join("0012.txt").exists());
        assert!(!dest.join("0013.txt").exists());
        assert!(dest.join("0009.txt").is_file());
        assert!(!src.join("0009.txt").exists());
        assert_eq!(
            app.status_text,
            format!("Moved 1 item(s) to {}", dest.display())
        );
        assert!(matches!(app.modal, super::ModalDialog::None));

        let (tmp, mut app) = sample(crate::config::PaneOrientation::HorizontalDual, 40);
        let src = tmp.path().join("files");
        let show_hidden = app.config.layout.show_hidden_files;
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let keep = entry_index(&app, 0, "0009.txt");
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .click_row(keep, false, false);
        let from = pane_row_point(&app, &ctx, 0, "0011.txt");
        let to = pane_row_point(&app, &ctx, 0, "0013.txt");
        press_toward(&mut app, &ctx, from, to, false, 0.0);
        std::fs::write(src.join("0099.txt"), b"x").unwrap();
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .refresh(show_hidden);
        let time = ctx.input(|i| i.time) + 0.05;
        deliver(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(to), key_down(egui::Key::F8)],
            time,
        );
        assert!(matches!(app.modal, super::ModalDialog::None));
        assert!(
            !src.join("0009.txt").exists(),
            "F8 did not trash the file that was marked before the drag"
        );
        assert!(src.join("0011.txt").is_file());
        assert!(src.join("0012.txt").is_file());
        assert!(src.join("0013.txt").is_file());
        assert_eq!(
            app.status_text,
            crate::i18n::I18n::new(app.config.language).status_trashed(1)
        );
    }

    /// F6 on that same frame is a clipboard cut of the restored file, not the band.
    /// `settle_changed_listing` puts the pre-press selection back before the key.
    #[test]
    fn an_f6_cut_on_the_changed_frame_puts_only_the_pre_press_file_on_the_clipboard() {
        let (tmp, mut app) = sample(crate::config::PaneOrientation::HorizontalDual, 40);
        let src = tmp.path().join("files");
        let dest = tmp.path().join("other");
        std::fs::create_dir(&dest).unwrap();
        let show_hidden = app.config.layout.show_hidden_files;
        app.window_mgr.windows[0].panes[1]
            .active_tab_mut()
            .navigate_to(dest.clone(), show_hidden);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let keep = entry_index(&app, 0, "0009.txt");
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .click_row(keep, false, false);
        let from = pane_row_point(&app, &ctx, 0, "0011.txt");
        let to = pane_row_point(&app, &ctx, 0, "0013.txt");
        press_toward(&mut app, &ctx, from, to, false, 0.0);
        assert_eq!(marked_pane(&app, 0), ["0011.txt", "0012.txt", "0013.txt"]);
        std::fs::write(src.join("0099.txt"), b"x").unwrap();
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .refresh(show_hidden);
        let time = ctx.input(|i| i.time) + 0.05;
        deliver(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(to), key_down(egui::Key::F6)],
            time,
        );
        let clip = crate::file_clipboard::files()
            .unwrap()
            .expect("F6 put nothing on the clipboard");
        assert_eq!(clip.op, crate::file_clipboard::ClipboardOp::Cut);
        assert_eq!(clip.paths, vec![src.join("0009.txt")]);
        assert!(src.join("0011.txt").is_file());
        assert!(src.join("0012.txt").is_file());
        assert!(src.join("0013.txt").is_file());
        assert!(!dest.join("0011.txt").exists());
        assert!(!dest.join("0012.txt").exists());
        assert!(!dest.join("0013.txt").exists());
        let _ = tmp;
    }

    /// Moving on after the cancel does not paint a new band or apply it on release.
    #[test]
    fn a_move_after_the_cancel_does_not_build_another_band() {
        let (tmp, mut app) = files();
        let ctx = egui::Context::default();
        scroll_to(&mut app, &ctx, OFFSET);
        let keep = entry_index(&app, 0, "0009.txt");
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .click_row(keep, false, false);
        let from = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        let to = date_center(row_rect(&mut app, &ctx, "0013.txt"));
        let further = date_center(row_rect(&mut app, &ctx, "0014.txt"));
        press_toward(&mut app, &ctx, from, to, false, 0.0);
        assert_eq!(marked(&app), ["0011.txt", "0012.txt", "0013.txt"]);
        std::fs::write(tmp.path().join("files").join("0099.txt"), b"x").unwrap();
        let show_hidden = app.config.layout.show_hidden_files;
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .refresh(show_hidden);
        let time = ctx.input(|i| i.time) + 0.05;
        deliver(&mut app, &ctx, vec![egui::Event::PointerMoved(to)], time);
        assert_eq!(marked(&app), ["0009.txt"]);
        assert_eq!(
            app.status_text,
            "폴더 목록이 바뀌어 드래그 선택을 취소했습니다"
        );
        let time = ctx.input(|i| i.time) + 0.05;
        deliver(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(further)],
            time,
        );
        assert_eq!(marked(&app), ["0009.txt"]);
        assert_eq!(cursor(&app), "0009.txt");
        release_at(&mut app, &ctx, further, false);
        assert_eq!(marked(&app), ["0009.txt"]);
        assert_eq!(cursor(&app), "0009.txt");
        assert_eq!(
            app.status_text,
            "폴더 목록이 바뀌어 드래그 선택을 취소했습니다"
        );
    }

    /// The file that was marked before the press, and is gone at restore, leaves
    /// the set. The cursor moves to a file that is still marked.
    #[test]
    fn a_vanished_pre_press_file_drops_out_and_the_cursor_moves() {
        let (tmp, mut app) = files();
        let ctx = egui::Context::default();
        scroll_to(&mut app, &ctx, OFFSET);
        let kept = entry_index(&app, 0, "0008.txt");
        let gone = entry_index(&app, 0, "0009.txt");
        {
            let tab = app.window_mgr.windows[0].panes[0].active_tab_mut();
            tab.click_row(kept, false, false);
            tab.click_row(gone, false, true);
        }
        assert_eq!(marked(&app), ["0008.txt", "0009.txt"]);
        assert_eq!(cursor(&app), "0009.txt");
        let from = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        let to = date_center(row_rect(&mut app, &ctx, "0013.txt"));
        press_toward(&mut app, &ctx, from, to, false, 0.0);
        std::fs::remove_file(tmp.path().join("files").join("0009.txt")).unwrap();
        let show_hidden = app.config.layout.show_hidden_files;
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .refresh(show_hidden);
        let time = ctx.input(|i| i.time) + 0.05;
        deliver(&mut app, &ctx, vec![egui::Event::PointerMoved(to)], time);
        assert_eq!(marked(&app), ["0008.txt"]);
        assert_eq!(
            app.window_mgr.windows[0].panes[0]
                .active_tab()
                .marked_paths
                .len(),
            1
        );
        assert_eq!(cursor(&app), "0008.txt");
    }

    fn press_then_shift(
        app: &mut AiCommanderApp,
        ctx: &egui::Context,
        from: egui::Pos2,
        dy: f32,
        touch: bool,
        elapsed: f64,
    ) {
        let time = ctx.input(|i| i.time);
        let mut press = vec![egui::Event::PointerMoved(from), primary_button(from, true)];
        if touch {
            press.insert(0, touch_at(egui::TouchPhase::Start, from));
        }
        deliver(app, ctx, press, time + 0.05);
        let moved = egui::pos2(from.x, from.y + dy);
        let mut events = vec![egui::Event::PointerMoved(moved)];
        if touch {
            events.push(touch_at(egui::TouchPhase::Move, moved));
        }
        deliver(app, ctx, events, time + 0.05 + elapsed);
    }

    /// Six pixels is still inside the click distance. The selection stays.
    #[test]
    fn a_mouse_move_of_six_pixels_is_not_a_drag_yet() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        scroll_to(&mut app, &ctx, OFFSET);
        let keep = entry_index(&app, 0, "0009.txt");
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .click_row(keep, false, false);
        let from = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        press_then_shift(&mut app, &ctx, from, 6.0, false, 0.05);
        assert_eq!(marked(&app), ["0009.txt"]);
        assert_eq!(cursor(&app), "0009.txt");
    }

    /// The next fraction of a pixel starts the band. The row under the pointer is selected.
    #[test]
    fn a_mouse_move_just_past_six_pixels_starts_the_drag() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        let before = scroll_to(&mut app, &ctx, OFFSET);
        let keep = entry_index(&app, 0, "0009.txt");
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .click_row(keep, false, false);
        let from = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        press_then_shift(&mut app, &ctx, from, 6.1, false, 0.05);
        assert_eq!(marked(&app), ["0011.txt"]);
        assert_eq!(cursor(&app), "0011.txt");
        let after = list_view(&app, &ctx);
        assert!((after.offset - before.offset).abs() < 1.0);
    }

    /// 0.79s after the touch press is still a scroll.
    #[test]
    fn a_touch_move_just_before_the_hold_scrolls() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        let before = scroll_to(&mut app, &ctx, OFFSET);
        let from = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        press_then_shift(&mut app, &ctx, from, 40.0, true, 0.79);
        let scrolled = list_view(&app, &ctx);
        assert!((scrolled.offset - (before.offset - 40.0)).abs() < 1.0);
        assert_eq!(marked(&app), Vec::<String>::new());
    }

    /// 0.81s after the touch press the same move is a drag.
    #[test]
    fn a_touch_move_just_after_the_hold_starts_the_drag() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        let before = scroll_to(&mut app, &ctx, OFFSET);
        let from = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        press_then_shift(&mut app, &ctx, from, 40.0, true, 0.81);
        assert_eq!(marked(&app), ["0011.txt", "0012.txt"]);
        assert_eq!(cursor(&app), "0012.txt");
        let after = list_view(&app, &ctx);
        assert!((after.offset - before.offset).abs() < 1.0);
    }

    /// A press that has not crossed 6px is forgotten when the listing changes.
    /// No notice, and the later move does not select.
    #[test]
    fn a_press_that_is_not_a_drag_yet_is_dropped_without_a_notice() {
        let (tmp, mut app) = files();
        let ctx = egui::Context::default();
        scroll_to(&mut app, &ctx, OFFSET);
        let keep = entry_index(&app, 0, "0009.txt");
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .click_row(keep, false, false);
        let from = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        let to = date_center(row_rect(&mut app, &ctx, "0014.txt"));
        let time = ctx.input(|i| i.time);
        deliver(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(from), primary_button(from, true)],
            time + 0.05,
        );
        assert_eq!(marked(&app), ["0009.txt"]);
        std::fs::write(tmp.path().join("files").join("0099.txt"), b"x").unwrap();
        let show_hidden = app.config.layout.show_hidden_files;
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .refresh(show_hidden);
        deliver(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(to)],
            time + 0.2,
        );
        assert_eq!(marked(&app), ["0009.txt"]);
        assert_eq!(cursor(&app), "0009.txt");
        assert_ne!(
            app.status_text,
            "폴더 목록이 바뀌어 드래그 선택을 취소했습니다"
        );
    }

    /// A touch that is already scrolling updates its epoch and keeps scrolling.
    #[test]
    fn a_touch_scroll_keeps_going_when_the_listing_changes() {
        let (tmp, mut app) = files();
        let ctx = egui::Context::default();
        let before = scroll_to(&mut app, &ctx, OFFSET);
        let from = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        let to = egui::pos2(from.x, from.y + 40.0);
        press_toward(&mut app, &ctx, from, to, true, 0.0);
        let scrolled = list_view(&app, &ctx);
        assert!((scrolled.offset - (before.offset - 40.0)).abs() < 1.0);
        assert_eq!(marked(&app), Vec::<String>::new());
        std::fs::write(tmp.path().join("files").join("0099.txt"), b"x").unwrap();
        let show_hidden = app.config.layout.show_hidden_files;
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .refresh(show_hidden);
        let next = egui::pos2(to.x, to.y + 40.0);
        let time = ctx.input(|i| i.time) + 0.05;
        deliver(
            &mut app,
            &ctx,
            vec![
                egui::Event::PointerMoved(next),
                touch_at(egui::TouchPhase::Move, next),
            ],
            time,
        );
        let again = list_view(&app, &ctx);
        assert!((again.offset - (before.offset - 80.0)).abs() < 1.0);
        assert_eq!(marked(&app), Vec::<String>::new());
        assert_ne!(
            app.status_text,
            "폴더 목록이 바뀌어 드래그 선택을 취소했습니다"
        );
    }

    /// A same-frame Ctrl click toggles once. The long-release path must not run too.
    #[test]
    fn a_ctrl_click_in_one_frame_selects_that_file_once() {
        let (_tmp, mut app) = sample(crate::config::PaneOrientation::SinglePane, 3);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let name = name_point(row_rect(&mut app, &ctx, "0001.txt"));
        let time = ctx.input(|i| i.time) + 0.5;
        let button = |pressed| egui::Event::PointerButton {
            pos: name,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: primary(),
        };
        let _ = ctx.run(
            input(
                vec![egui::Event::PointerMoved(name), button(true), button(false)],
                primary(),
                time,
            ),
            |ctx| app.frame(ctx),
        );
        assert_eq!(marked(&app), ["0001.txt"]);
        assert_eq!(cursor(&app), "0001.txt");
    }

    /// Escape does not cancel the band. A later move still extends it.
    #[test]
    fn escape_leaves_the_band_in_place() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        scroll_to(&mut app, &ctx, OFFSET);
        let from = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        let mid = date_center(row_rect(&mut app, &ctx, "0012.txt"));
        let end = date_center(row_rect(&mut app, &ctx, "0014.txt"));
        press_toward(&mut app, &ctx, from, mid, false, 0.0);
        assert_eq!(marked(&app), ["0011.txt", "0012.txt"]);
        let time = ctx.input(|i| i.time) + 0.05;
        deliver(
            &mut app,
            &ctx,
            vec![egui::Event::PointerMoved(mid), key_down(egui::Key::Escape)],
            time,
        );
        assert_eq!(marked(&app), ["0011.txt", "0012.txt"]);
        let time = ctx.input(|i| i.time) + 0.05;
        deliver(&mut app, &ctx, vec![egui::Event::PointerMoved(end)], time);
        assert_eq!(
            marked(&app),
            ["0011.txt", "0012.txt", "0013.txt", "0014.txt"]
        );
        assert_eq!(cursor(&app), "0014.txt");
        assert_ne!(
            app.status_text,
            "폴더 목록이 바뀌어 드래그 선택을 취소했습니다"
        );
    }

    fn menu_names(app: &AiCommanderApp, update: &egui::accesskit::TreeUpdate) -> (bool, bool) {
        let i18n = crate::i18n::I18n::new(app.config.language);
        let delete = i18n.fn_f8_delete();
        let rename = i18n.dlg_rename();
        let mut has_delete = false;
        let mut has_rename = false;
        for (_, node) in &update.nodes {
            has_delete |= node.name() == Some(delete);
            has_rename |= node.name() == Some(rename);
        }
        (has_delete, has_rename)
    }

    /// A still touch selects an unselected file and opens its menu after 2s.
    /// The next frame, with the finger still down, keeps that menu and that file.
    #[test]
    fn a_still_touch_opens_the_menu_after_two_seconds_and_keeps_it() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let at = name_point(row_rect(&mut app, &ctx, "0001.txt"));
        ctx.enable_accesskit();
        let mut time = ctx.input(|i| i.time);
        let mut step = |app: &mut AiCommanderApp, events: Vec<egui::Event>, dt: f64| {
            time += dt;
            let update = ctx
                .run(input(events, egui::Modifiers::NONE, time), |ctx| {
                    app.frame(ctx)
                })
                .platform_output
                .accesskit_update
                .expect("AccessKit is on");
            let (delete, rename) = menu_names(app, &update);
            (delete, rename, marked(app), cursor(app))
        };
        let still = vec![
            touch_at(egui::TouchPhase::Move, at),
            egui::Event::PointerMoved(at),
        ];
        step(
            &mut app,
            vec![
                touch_at(egui::TouchPhase::Start, at),
                egui::Event::PointerMoved(at),
                primary_button(at, true),
            ],
            0.05,
        );
        let early = step(&mut app, still.clone(), 1.9);
        assert!(!early.0 && !early.1, "menu opened before 2s: {early:?}");
        assert_eq!(early.2, Vec::<String>::new());
        let opened = step(&mut app, still.clone(), 0.2);
        assert!(opened.0, "delete is missing after 2s: {opened:?}");
        assert!(opened.1, "rename is missing after 2s: {opened:?}");
        assert_eq!(opened.2, ["0001.txt"]);
        assert_eq!(opened.3, "0001.txt");
        let next = step(&mut app, still, 0.05);
        assert!(next.0 && next.1, "menu closed on the next frame: {next:?}");
        assert_eq!(next.2, ["0001.txt"]);
        assert_eq!(next.3, "0001.txt");
    }

    /// A still touch on a file that is already selected keeps the whole set.
    #[test]
    fn a_still_touch_on_a_selected_file_keeps_the_set() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        let first = entry_index(&app, 0, "0000.txt");
        let second = entry_index(&app, 0, "0001.txt");
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .click_row(first, false, false);
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .click_row(second, false, true);
        assert_eq!(marked(&app), ["0000.txt", "0001.txt"]);
        let at = name_point(row_rect(&mut app, &ctx, "0001.txt"));
        ctx.enable_accesskit();
        let mut time = ctx.input(|i| i.time);
        let press = vec![
            touch_at(egui::TouchPhase::Start, at),
            egui::Event::PointerMoved(at),
            primary_button(at, true),
        ];
        time += 0.05;
        let _ = ctx.run(input(press, egui::Modifiers::NONE, time), |ctx| {
            app.frame(ctx)
        });
        time += 2.1;
        let update = ctx
            .run(
                input(
                    vec![
                        touch_at(egui::TouchPhase::Move, at),
                        egui::Event::PointerMoved(at),
                    ],
                    egui::Modifiers::NONE,
                    time,
                ),
                |ctx| app.frame(ctx),
            )
            .platform_output
            .accesskit_update
            .expect("AccessKit is on");
        let (delete, rename) = menu_names(&app, &update);
        assert!(delete, "the set's menu has no delete");
        assert!(!rename, "rename is for one file");
        assert_eq!(marked(&app), ["0000.txt", "0001.txt"]);
        assert_eq!(cursor(&app), "0001.txt");
    }

    /// Once the touch drag has started, waiting past 2s does not open the menu.
    #[test]
    fn a_touch_drag_does_not_open_the_menu_after_two_seconds() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        scroll_to(&mut app, &ctx, OFFSET);
        let from = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        press_then_shift(&mut app, &ctx, from, 40.0, true, 0.81);
        assert_eq!(marked(&app), ["0011.txt", "0012.txt"]);
        ctx.enable_accesskit();
        let at = egui::pos2(from.x, from.y + 40.0);
        let time = ctx.input(|i| i.time) + 1.5;
        let update = ctx
            .run(
                input(
                    vec![
                        egui::Event::PointerMoved(at),
                        touch_at(egui::TouchPhase::Move, at),
                    ],
                    egui::Modifiers::NONE,
                    time,
                ),
                |ctx| app.frame(ctx),
            )
            .platform_output
            .accesskit_update
            .expect("AccessKit is on");
        let (delete, rename) = menu_names(&app, &update);
        assert!(!delete && !rename, "menu opened after the drag");
        assert_eq!(marked(&app), ["0011.txt", "0012.txt"]);
        assert_eq!(cursor(&app), "0012.txt");
    }

    fn click_duration(ctx: &egui::Context) -> f64 {
        ctx.options(|options| options.input_options.max_click_duration)
    }

    /// `focused` is both [`egui::RawInput::focused`] and the viewport flag.
    /// A blur also sends [`egui::Event::WindowFocused`].
    fn input_focused(events: Vec<egui::Event>, time: f64, focused: bool) -> egui::RawInput {
        let mut raw = input(events, egui::Modifiers::NONE, time);
        raw.focused = focused;
        raw.viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .focused = Some(focused);
        if !focused {
            raw.events.push(egui::Event::WindowFocused(false));
        }
        raw
    }

    /// Focus loss does not deliver touch-up. The click duration returns to the
    /// value from before the finger, and the stuck press does not open a menu.
    #[test]
    fn losing_focus_during_a_touch_restores_the_saved_click_duration() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.55);
        warm(&mut app, &ctx);
        assert_eq!(click_duration(&ctx), 0.55);
        let at = name_point(row_rect(&mut app, &ctx, "0001.txt"));
        ctx.enable_accesskit();
        let mut time = ctx.input(|i| i.time);
        let mut step =
            |app: &mut AiCommanderApp, events: Vec<egui::Event>, dt: f64, focused: bool| {
                time += dt;
                let update = ctx
                    .run(input_focused(events, time, focused), |ctx| app.frame(ctx))
                    .platform_output
                    .accesskit_update
                    .expect("AccessKit is on");
                let (delete, _) = menu_names(app, &update);
                delete
            };
        let still = vec![
            touch_at(egui::TouchPhase::Move, at),
            egui::Event::PointerMoved(at),
        ];
        step(
            &mut app,
            vec![
                touch_at(egui::TouchPhase::Start, at),
                egui::Event::PointerMoved(at),
                primary_button(at, true),
            ],
            0.05,
            true,
        );
        let early = step(&mut app, still, 1.0, true);
        assert!(!early, "menu opened at 1s");
        assert_eq!(click_duration(&ctx), super::TOUCH_STILL_BEFORE_MENU);
        assert!(ctx.input(|i| i.pointer.primary_down()));
        // No touch-up. Windows does not send Cancelled for a focus loss.
        let blurred = step(&mut app, Vec::new(), 0.2, false);
        assert!(!blurred, "menu opened when focus left");
        assert_eq!(
            click_duration(&ctx),
            super::CLICK_WITHOUT_LONG_TOUCH,
            "focus loss left the 2s click duration in place"
        );
        assert!(
            !ctx.input(|i| i.pointer.any_down()),
            "the primary button stayed down after focus loss"
        );
        assert!(ctx.input(|i| i.any_touches()));
        assert_eq!(marked(&app), Vec::<String>::new());
        let later = step(&mut app, Vec::new(), 3.0, true);
        assert!(!later, "the leftover touch opened the menu");
        assert_eq!(
            click_duration(&ctx),
            0.55,
            "the abandoned touch kept the infinite click past the limit"
        );
        assert!(
            app.abandoned_touch_ids
                .get(&egui::ViewportId::ROOT)
                .is_none_or(|ids| ids.is_empty()),
            "the abandoned touch was still marked after the limit"
        );
        assert_eq!(marked(&app), Vec::<String>::new());
        // The saved 0.55 is already back. Ending the touch keeps it.
        let ended = step(
            &mut app,
            vec![touch_at(egui::TouchPhase::End, at)],
            0.05,
            true,
        );
        assert!(!ended, "ending the abandoned touch opened the menu");
        assert_eq!(
            click_duration(&ctx),
            0.55,
            "ending the abandoned touch did not restore the saved click duration"
        );
        assert!(!ctx.input(|i| i.any_touches()));
    }

    /// Focus has returned and the abandoned touch never ended. A mouse drag
    /// selects. It does not get its press deleted, and it does not scroll.
    #[test]
    fn a_mouse_drag_after_focus_returns_selects_and_does_not_scroll() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        scroll_to(&mut app, &ctx, OFFSET);
        let from = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        let before = list_view(&app, &ctx);
        let mut time = ctx.input(|i| i.time);
        let mut step =
            |app: &mut AiCommanderApp, events: Vec<egui::Event>, dt: f64, focused: bool| {
                time += dt;
                deliver_focused(app, &ctx, events, time, focused);
            };
        step(
            &mut app,
            vec![
                touch_at(egui::TouchPhase::Start, from),
                egui::Event::PointerMoved(from),
                primary_button(from, true),
            ],
            0.05,
            true,
        );
        step(&mut app, Vec::new(), 0.2, false);
        assert!(
            !ctx.input(|i| i.pointer.any_down()),
            "the primary button stayed down after focus loss"
        );
        assert!(ctx.input(|i| i.any_touches()), "the abandoned touch ended");
        step(&mut app, Vec::new(), 0.05, true);
        let to = egui::pos2(from.x, from.y + 40.0);
        step(
            &mut app,
            vec![egui::Event::PointerMoved(from), primary_button(from, true)],
            0.05,
            true,
        );
        step(&mut app, vec![egui::Event::PointerMoved(to)], 0.05, true);
        assert_eq!(
            marked(&app),
            ["0011.txt", "0012.txt"],
            "the mouse drag after focus returned did not select"
        );
        let after = list_view(&app, &ctx);
        assert!(
            (after.offset - before.offset).abs() < 1.0,
            "the mouse drag after focus returned scrolled: {} -> {}",
            before.offset,
            after.offset
        );
    }

    /// The same touch id, pressed again, is a finger: 2s, then the menu.
    #[test]
    fn the_same_touch_id_pressed_again_opens_the_menu_at_two_seconds() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.55);
        warm(&mut app, &ctx);
        let at = name_point(row_rect(&mut app, &ctx, "0001.txt"));
        ctx.enable_accesskit();
        let mut time = ctx.input(|i| i.time);
        let mut step =
            |app: &mut AiCommanderApp, events: Vec<egui::Event>, dt: f64, focused: bool| {
                time += dt;
                let update = ctx
                    .run(input_focused(events, time, focused), |ctx| app.frame(ctx))
                    .platform_output
                    .accesskit_update
                    .expect("AccessKit is on");
                let (delete, _) = menu_names(app, &update);
                delete
            };
        step(
            &mut app,
            vec![
                touch_at(egui::TouchPhase::Start, at),
                egui::Event::PointerMoved(at),
                primary_button(at, true),
            ],
            0.05,
            true,
        );
        step(&mut app, Vec::new(), 0.2, false);
        assert_eq!(click_duration(&ctx), super::CLICK_WITHOUT_LONG_TOUCH);
        let again = step(
            &mut app,
            vec![
                touch_id(egui::TouchPhase::Start, at, 0),
                egui::Event::PointerMoved(at),
                primary_button(at, true),
            ],
            0.05,
            true,
        );
        assert!(!again, "the menu opened on the same-id press");
        assert_eq!(
            click_duration(&ctx),
            super::TOUCH_STILL_BEFORE_MENU,
            "pressing the same touch id did not restore the 2s click"
        );
        let early = step(
            &mut app,
            vec![
                touch_at(egui::TouchPhase::Move, at),
                egui::Event::PointerMoved(at),
            ],
            1.9,
            true,
        );
        assert!(!early, "the same touch id opened the menu before 2s");
        assert_eq!(marked(&app), Vec::<String>::new());
        let opened = step(
            &mut app,
            vec![
                touch_at(egui::TouchPhase::Move, at),
                egui::Event::PointerMoved(at),
            ],
            0.4,
            true,
        );
        assert!(opened, "the same touch id had no menu at 2.3s");
        assert_eq!(marked(&app), ["0001.txt"]);
        assert_eq!(cursor(&app), "0001.txt");
    }

    /// A different touch id does not press the button and does not lift the
    /// abandoned touch. The mouse stays a mouse: an 0.8s click, a 6px drag,
    /// and no menu on a long hold.
    #[test]
    fn a_different_touch_id_leaves_the_mouse_on_a_click_and_a_drag() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.8);
        scroll_to(&mut app, &ctx, OFFSET);
        let date = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        let name = name_point(row_rect(&mut app, &ctx, "0013.txt"));
        let before = list_view(&app, &ctx);
        ctx.enable_accesskit();
        let mut time = ctx.input(|i| i.time);
        let mut step =
            |app: &mut AiCommanderApp, events: Vec<egui::Event>, dt: f64, focused: bool| {
                time += dt;
                let update = ctx
                    .run(input_focused(events, time, focused), |ctx| app.frame(ctx))
                    .platform_output
                    .accesskit_update
                    .expect("AccessKit is on");
                let (delete, _) = menu_names(app, &update);
                delete
            };
        step(
            &mut app,
            vec![
                touch_at(egui::TouchPhase::Start, date),
                egui::Event::PointerMoved(date),
                primary_button(date, true),
            ],
            0.05,
            true,
        );
        step(&mut app, Vec::new(), 0.2, false);
        let foreign = step(
            &mut app,
            vec![touch_id(egui::TouchPhase::Start, date, 7)],
            0.05,
            true,
        );
        assert!(!foreign, "a different touch id opened the menu");
        assert!(ctx.input(|i| i.any_touches()));
        assert!(
            !ctx.input(|i| i.pointer.primary_down()),
            "a different touch id pressed the primary button"
        );
        assert_eq!(
            click_duration(&ctx),
            super::CLICK_WITHOUT_LONG_TOUCH,
            "a different touch id restored the 2s click"
        );
        let dragged = egui::pos2(date.x, date.y + 6.1);
        step(
            &mut app,
            vec![egui::Event::PointerMoved(date), primary_button(date, true)],
            0.05,
            true,
        );
        let drag_menu = step(
            &mut app,
            vec![egui::Event::PointerMoved(dragged)],
            0.05,
            true,
        );
        assert!(!drag_menu, "the 6px mouse drag opened the menu");
        assert_eq!(
            marked(&app),
            ["0011.txt"],
            "the 6px mouse drag after a different touch id did not select"
        );
        let after = list_view(&app, &ctx);
        assert!(
            (after.offset - before.offset).abs() < 1.0,
            "the 6px mouse drag scrolled: {} -> {}",
            before.offset,
            after.offset
        );
        step(&mut app, vec![primary_button(dragged, false)], 0.05, true);
        step(
            &mut app,
            vec![egui::Event::PointerMoved(name), primary_button(name, true)],
            0.05,
            true,
        );
        let click_menu = step(&mut app, vec![egui::Event::PointerMoved(name)], 0.8, true);
        assert!(!click_menu, "the 0.8s mouse hold opened the menu");
        step(&mut app, vec![primary_button(name, false)], 0.05, true);
        step(&mut app, Vec::new(), 0.05, true);
        assert_eq!(
            marked(&app),
            ["0013.txt"],
            "the 0.8s mouse hold was not a click"
        );
        assert_eq!(cursor(&app), "0013.txt");
        step(
            &mut app,
            vec![egui::Event::PointerMoved(name), primary_button(name, true)],
            0.05,
            true,
        );
        let held = step(&mut app, vec![egui::Event::PointerMoved(name)], 2.2, true);
        assert!(
            !held,
            "the mouse held for 2.2s opened the menu after a different touch id"
        );
        assert_eq!(marked(&app), ["0013.txt"]);
        assert_ne!(click_duration(&ctx), super::TOUCH_STILL_BEFORE_MENU);
    }

    /// Past the abandoned-touch limit the infinite click is gone. A press that
    /// started while the mark was up and lasted 3.5s is not a click.
    #[test]
    fn an_abandoned_touch_stops_the_infinite_click_after_two_seconds() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.55);
        warm(&mut app, &ctx);
        let at = egui::pos2(4.0, 4.0);
        let mut time = ctx.input(|i| i.time);
        let mut step =
            |app: &mut AiCommanderApp, events: Vec<egui::Event>, dt: f64, focused: bool| {
                time += dt;
                deliver_focused(app, &ctx, events, time, focused);
            };
        step(
            &mut app,
            vec![
                touch_at(egui::TouchPhase::Start, at),
                egui::Event::PointerMoved(at),
                primary_button(at, true),
            ],
            0.05,
            true,
        );
        step(&mut app, Vec::new(), 0.2, false);
        step(
            &mut app,
            vec![egui::Event::PointerMoved(at), primary_button(at, true)],
            0.05,
            true,
        );
        // 0.95 + 1.05 + 1.5 = 3.5s from this press to the release.
        step(&mut app, vec![egui::Event::PointerMoved(at)], 0.95, true);
        assert_eq!(
            click_duration(&ctx),
            super::CLICK_WITHOUT_LONG_TOUCH,
            "the infinite click ended before the limit"
        );
        step(&mut app, vec![egui::Event::PointerMoved(at)], 1.05, true);
        assert_eq!(
            click_duration(&ctx),
            0.55,
            "the abandoned touch kept the infinite click past the limit"
        );
        assert!(
            app.abandoned_touch_ids
                .get(&egui::ViewportId::ROOT)
                .is_none_or(|ids| ids.is_empty()),
            "the abandoned touch was still marked after the limit"
        );
        step(&mut app, vec![primary_button(at, false)], 1.5, true);
        assert!(
            !ctx.input(|input| input.pointer.primary_clicked()),
            "a 3.5s press was still a click"
        );
    }

    /// One finger is abandoned. The finger the pointer follows is still live,
    /// so it scrolls before 0.8s and opens the menu at 2s.
    #[test]
    fn a_live_finger_beside_an_abandoned_id_keeps_the_touch_rules() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        let before = scroll_to(&mut app, &ctx, OFFSET);
        let from = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        let mut time = ctx.input(|i| i.time);
        let mut step =
            |app: &mut AiCommanderApp, events: Vec<egui::Event>, dt: f64, focused: bool| {
                time += dt;
                deliver_focused(app, &ctx, events, time, focused);
            };
        step(
            &mut app,
            vec![
                touch_id(egui::TouchPhase::Start, from, 0),
                egui::Event::PointerMoved(from),
                primary_button(from, true),
            ],
            0.05,
            true,
        );
        step(
            &mut app,
            vec![touch_id(egui::TouchPhase::Start, from, 1)],
            0.05,
            true,
        );
        step(&mut app, Vec::new(), 0.2, false);
        step(
            &mut app,
            vec![
                touch_id(egui::TouchPhase::Start, from, 0),
                egui::Event::PointerMoved(from),
                primary_button(from, true),
            ],
            0.05,
            true,
        );
        assert_eq!(click_duration(&ctx), super::TOUCH_STILL_BEFORE_MENU);
        assert!(
            app.live_touch_ids
                .get(&egui::ViewportId::ROOT)
                .is_some_and(|ids| ids.contains(&egui::TouchId(0))),
            "the pointer's touch id was not live"
        );
        assert!(
            app.abandoned_touch_ids
                .get(&egui::ViewportId::ROOT)
                .is_some_and(|ids| ids.contains(&egui::TouchId(1))),
            "the other touch id was not abandoned"
        );
        let to = egui::pos2(from.x, from.y + 40.0);
        step(
            &mut app,
            vec![
                egui::Event::PointerMoved(to),
                touch_id(egui::TouchPhase::Move, to, 0),
            ],
            0.79,
            true,
        );
        let scrolled = list_view(&app, &ctx);
        assert!(
            (scrolled.offset - (before.offset - 40.0)).abs() < 1.0,
            "the live finger did not scroll: {} -> {}",
            before.offset,
            scrolled.offset
        );
        assert_eq!(marked(&app), Vec::<String>::new());

        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.55);
        warm(&mut app, &ctx);
        let at = name_point(row_rect(&mut app, &ctx, "0001.txt"));
        ctx.enable_accesskit();
        let mut time = ctx.input(|i| i.time);
        let mut step =
            |app: &mut AiCommanderApp, events: Vec<egui::Event>, dt: f64, focused: bool| {
                time += dt;
                let update = ctx
                    .run(input_focused(events, time, focused), |ctx| app.frame(ctx))
                    .platform_output
                    .accesskit_update
                    .expect("AccessKit is on");
                let (delete, _) = menu_names(app, &update);
                delete
            };
        step(
            &mut app,
            vec![
                touch_id(egui::TouchPhase::Start, at, 0),
                egui::Event::PointerMoved(at),
                primary_button(at, true),
            ],
            0.05,
            true,
        );
        step(
            &mut app,
            vec![touch_id(egui::TouchPhase::Start, at, 1)],
            0.05,
            true,
        );
        step(&mut app, Vec::new(), 0.2, false);
        let pressed = step(
            &mut app,
            vec![
                touch_id(egui::TouchPhase::Start, at, 0),
                egui::Event::PointerMoved(at),
                primary_button(at, true),
            ],
            0.05,
            true,
        );
        assert!(!pressed, "the live finger opened the menu on press");
        assert_eq!(click_duration(&ctx), super::TOUCH_STILL_BEFORE_MENU);
        let early = step(
            &mut app,
            vec![
                touch_id(egui::TouchPhase::Move, at, 0),
                egui::Event::PointerMoved(at),
            ],
            1.9,
            true,
        );
        assert!(!early, "the live finger opened the menu before 2s");
        let opened = step(
            &mut app,
            vec![
                touch_id(egui::TouchPhase::Move, at, 0),
                egui::Event::PointerMoved(at),
            ],
            0.4,
            true,
        );
        assert!(opened, "the live finger had no menu at 2s");
        assert_eq!(marked(&app), ["0001.txt"]);
    }

    /// Closing a secondary window, and handing the root to one, drops that
    /// window's secondary viewport from both touch maps.
    #[test]
    fn closing_a_window_forgets_its_secondary_touch_ids() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        let plant = |app: &mut AiCommanderApp, viewport: egui::ViewportId| {
            app.live_touch_ids.insert(
                viewport,
                std::collections::BTreeSet::from([egui::TouchId(4)]),
            );
            app.abandoned_touch_ids.insert(
                viewport,
                std::collections::BTreeSet::from([egui::TouchId(9)]),
            );
        };
        app.open_window(0, None);
        let closed_id = app.window_mgr.windows[1].window_id;
        let closed_vp = AiCommanderApp::secondary_viewport(closed_id);
        plant(&mut app, closed_vp);
        app.window_mgr.close_window(1);
        frame(&mut app, &ctx, egui::Modifiers::NONE);
        assert_eq!(app.window_mgr.windows.len(), 1);
        assert!(
            !app.live_touch_ids.contains_key(&closed_vp),
            "closing a secondary window left its live touch ids"
        );
        assert!(
            !app.abandoned_touch_ids.contains_key(&closed_vp),
            "closing a secondary window left its abandoned touch ids"
        );

        app.open_window(0, None);
        app.open_window(0, None);
        let new_root = app.window_mgr.windows[1].window_id;
        let stays = app.window_mgr.windows[2].window_id;
        let new_root_vp = AiCommanderApp::secondary_viewport(new_root);
        let stays_vp = AiCommanderApp::secondary_viewport(stays);
        plant(&mut app, new_root_vp);
        plant(&mut app, stays_vp);
        app.close_root(&ctx);
        assert_eq!(app.window_mgr.windows[0].window_id, new_root);
        assert!(
            !app.live_touch_ids.contains_key(&new_root_vp),
            "handing over the root left the new root's live touch ids"
        );
        assert!(
            !app.abandoned_touch_ids.contains_key(&new_root_vp),
            "handing over the root left the new root's abandoned touch ids"
        );
        assert!(
            app.live_touch_ids.contains_key(&stays_vp),
            "the window that stayed secondary lost its live touch ids"
        );
        assert!(
            app.abandoned_touch_ids.contains_key(&stays_vp),
            "the window that stayed secondary lost its abandoned touch ids"
        );
    }

    /// winit's touch cancel sends `PointerGone` and does not release the button.
    #[test]
    fn a_touch_cancel_releases_the_primary_button_and_restores_the_click_duration() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.55);
        warm(&mut app, &ctx);
        let at = name_point(row_rect(&mut app, &ctx, "0001.txt"));
        let mut time = ctx.input(|i| i.time);
        time += 0.05;
        let _ = ctx.run(
            input_focused(
                vec![
                    touch_at(egui::TouchPhase::Start, at),
                    egui::Event::PointerMoved(at),
                    primary_button(at, true),
                ],
                time,
                true,
            ),
            |ctx| app.frame(ctx),
        );
        time += 0.4;
        let _ = ctx.run(
            input_focused(
                vec![
                    touch_at(egui::TouchPhase::Move, at),
                    egui::Event::PointerMoved(at),
                ],
                time,
                true,
            ),
            |ctx| app.frame(ctx),
        );
        assert_eq!(click_duration(&ctx), super::TOUCH_STILL_BEFORE_MENU);
        assert!(ctx.input(|i| i.pointer.primary_down()));
        time += 0.05;
        let _ = ctx.run(
            input_focused(
                vec![
                    touch_at(egui::TouchPhase::Cancel, at),
                    egui::Event::PointerGone,
                ],
                time,
                true,
            ),
            |ctx| app.frame(ctx),
        );
        assert!(
            !ctx.input(|i| i.pointer.any_down()),
            "cancel left the primary button down"
        );
        assert_eq!(click_duration(&ctx), 0.55);
        assert!(!ctx.input(|i| i.any_touches()));
    }

    /// The frame after the abandoned-touch limit used to open the row menu.
    /// egui's `any_touches` stays true, the click duration is finite again, and
    /// a held primary button is a long-touch. The selection must stay put.
    #[test]
    fn a_mouse_held_past_the_abandoned_limit_does_not_open_the_menu() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.8);
        warm(&mut app, &ctx);
        let name = name_point(row_rect(&mut app, &ctx, "0001.txt"));
        ctx.enable_accesskit();
        let mut time = ctx.input(|i| i.time);
        let mut step =
            |app: &mut AiCommanderApp, events: Vec<egui::Event>, dt: f64, focused: bool| {
                time += dt;
                let update = ctx
                    .run(input_focused(events, time, focused), |ctx| app.frame(ctx))
                    .platform_output
                    .accesskit_update
                    .expect("AccessKit is on");
                let (delete, _) = menu_names(app, &update);
                delete
            };
        step(
            &mut app,
            vec![
                touch_at(egui::TouchPhase::Start, name),
                egui::Event::PointerMoved(name),
                primary_button(name, true),
            ],
            0.05,
            true,
        );
        step(&mut app, Vec::new(), 0.2, false);
        step(
            &mut app,
            vec![egui::Event::PointerMoved(name), primary_button(name, true)],
            0.05,
            true,
        );
        assert_eq!(marked(&app), Vec::<String>::new());
        // 0.05 after the blur, plus 2.05, is past the 2s limit. This frame's
        // pass still has the previous duration. The next frame is finite.
        let cap = step(&mut app, vec![egui::Event::PointerMoved(name)], 2.05, true);
        assert!(!cap, "the abandoned-touch limit frame opened the menu");
        assert_eq!(marked(&app), Vec::<String>::new());
        let next = step(&mut app, vec![egui::Event::PointerMoved(name)], 0.05, true);
        assert!(
            !next,
            "the frame after the abandoned-touch limit opened the menu"
        );
        assert_eq!(
            marked(&app),
            Vec::<String>::new(),
            "the frame after the abandoned-touch limit changed the selection"
        );
    }

    /// Two starts in one frame: the pointer follows the first id. Ending the
    /// later id keeps the 2s menu. When that first id also ends in the frame,
    /// the next start that is still down becomes the pointer, so its move
    /// before 0.8s scrolls.
    #[test]
    fn the_first_touch_id_in_a_frame_keeps_the_menu_wait() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.55);
        warm(&mut app, &ctx);
        let at = egui::pos2(4.0, 4.0);
        let mut time = ctx.input(|i| i.time);
        let mut step = |app: &mut AiCommanderApp, events: Vec<egui::Event>, dt: f64| {
            time += dt;
            deliver_focused(app, &ctx, events, time, true);
        };
        step(
            &mut app,
            vec![
                touch_id(egui::TouchPhase::Start, at, 0),
                touch_id(egui::TouchPhase::Start, at, 1),
                egui::Event::PointerMoved(at),
                primary_button(at, true),
            ],
            0.05,
        );
        assert_eq!(
            app.pointer_touch_ids.get(&egui::ViewportId::ROOT).copied(),
            Some(egui::TouchId(0)),
            "the later touch id in the frame became the pointer"
        );
        assert_eq!(click_duration(&ctx), super::TOUCH_STILL_BEFORE_MENU);
        step(&mut app, vec![touch_id(egui::TouchPhase::End, at, 1)], 0.05);
        assert_eq!(
            app.pointer_touch_ids.get(&egui::ViewportId::ROOT).copied(),
            Some(egui::TouchId(0)),
            "ending the later touch id dropped the pointer"
        );
        assert_eq!(
            click_duration(&ctx),
            super::TOUCH_STILL_BEFORE_MENU,
            "ending the later touch id shortened the menu wait"
        );
        step(
            &mut app,
            vec![
                touch_id(egui::TouchPhase::End, at, 0),
                primary_button(at, false),
                egui::Event::PointerGone,
            ],
            0.05,
        );
        let before = scroll_to(&mut app, &ctx, OFFSET);
        let from = date_center(row_rect(&mut app, &ctx, "0011.txt"));
        let mut later = ctx.input(|i| i.time);
        later += 0.05;
        deliver_focused(
            &mut app,
            &ctx,
            vec![
                touch_id(egui::TouchPhase::Start, from, 5),
                touch_id(egui::TouchPhase::End, from, 5),
                touch_id(egui::TouchPhase::Start, from, 6),
                egui::Event::PointerMoved(from),
                primary_button(from, true),
            ],
            later,
            true,
        );
        assert_eq!(
            app.pointer_touch_ids.get(&egui::ViewportId::ROOT).copied(),
            Some(egui::TouchId(6)),
            "the next touch id was not the pointer"
        );
        assert_eq!(
            click_duration(&ctx),
            super::TOUCH_STILL_BEFORE_MENU,
            "the next touch id shortened the menu wait"
        );
        let moved = egui::pos2(from.x, from.y + 40.0);
        later += 0.5;
        deliver_focused(
            &mut app,
            &ctx,
            vec![
                egui::Event::PointerMoved(moved),
                touch_id(egui::TouchPhase::Move, moved, 6),
            ],
            later,
            true,
        );
        let scrolled = list_view(&app, &ctx);
        assert!(
            (scrolled.offset - (before.offset - 40.0)).abs() < 1.0,
            "the move before 0.8s did not scroll: {} -> {}",
            before.offset,
            scrolled.offset
        );
        assert_eq!(
            marked(&app),
            Vec::<String>::new(),
            "the move before 0.8s changed the selection"
        );
    }

    fn secondary_click(pos: egui::Pos2) -> Vec<egui::Event> {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        vec![egui::Event::PointerMoved(pos), button(true), button(false)]
    }

    fn top_named(app: &mut AiCommanderApp, ctx: &egui::Context, name: &str) -> egui::Pos2 {
        ctx.enable_accesskit();
        let time = ctx.input(|i| i.time) + 1.0 / 60.0;
        let update = ctx
            .run(input(Vec::new(), egui::Modifiers::NONE, time), |ctx| {
                app.frame(ctx)
            })
            .platform_output
            .accesskit_update
            .expect("AccessKit is on");
        let mut best: Option<egui::Pos2> = None;
        for (_, node) in &update.nodes {
            if node.name() != Some(name) {
                continue;
            }
            let Some(bounds) = node.bounds() else {
                continue;
            };
            let point = egui::pos2(
                ((bounds.x0 + bounds.x1) / 2.0) as f32,
                ((bounds.y0 + bounds.y1) / 2.0) as f32,
            );
            best = Some(match best {
                Some(prev) if prev.y <= point.y => prev,
                _ => point,
            });
        }
        best.unwrap_or_else(|| panic!("no node named {name}"))
    }

    /// After the abandoned-touch limit, egui still has the touch. A right-click
    /// opens the row menu and the tab menu. The held primary button stays closed.
    #[test]
    fn a_right_click_after_the_abandoned_limit_opens_the_row_and_tab_menus() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.8);
        warm(&mut app, &ctx);
        let row = name_point(row_rect(&mut app, &ctx, "0001.txt"));
        let tab = top_named(&mut app, &ctx, "files");
        ctx.enable_accesskit();
        let i18n = crate::i18n::I18n::new(app.config.language);
        // One pane does not offer a move to the other pane. Detach is still
        // on the tab menu, so it shows that the menu opened.
        let tab_menu = i18n.menu_detach_tab();
        let mut time = ctx.input(|i| i.time);
        let mut step =
            |app: &mut AiCommanderApp, events: Vec<egui::Event>, dt: f64, focused: bool| {
                time += dt;
                let update = ctx
                    .run(input_focused(events, time, focused), |ctx| app.frame(ctx))
                    .platform_output
                    .accesskit_update
                    .expect("AccessKit is on");
                let (delete, _) = menu_names(app, &update);
                let tab_open = update
                    .nodes
                    .iter()
                    .any(|(_, node)| node.name() == Some(tab_menu));
                (delete, tab_open)
            };
        step(
            &mut app,
            vec![
                touch_at(egui::TouchPhase::Start, row),
                egui::Event::PointerMoved(row),
                primary_button(row, true),
            ],
            0.05,
            true,
        );
        step(&mut app, Vec::new(), 0.2, false);
        step(&mut app, Vec::new(), 2.3, true);
        assert!(
            ctx.input(|input| input.any_touches()),
            "the leftover touch was cleared before the right-click"
        );
        assert!(!ctx.input(|input| input.pointer.primary_down()));
        let (row_open, _) = step(&mut app, secondary_click(row), 0.05, true);
        let (_, tab_open) = step(&mut app, secondary_click(tab), 0.05, true);
        assert!(
            ctx.input(|input| input.any_touches()),
            "the right-click cleared the leftover touch"
        );
        assert!(
            row_open && tab_open,
            "right-click after the abandoned-touch limit left the menus closed: row {row_open}, tab {tab_open}"
        );
    }

    /// After the abandoned-touch limit the primary button is still down on the
    /// same row. A right-click opens that row's menu and keeps it open. The
    /// leftover long-touch frame itself stays closed, and the hold does not
    /// select the row before the click.
    #[test]
    fn a_right_click_while_primary_is_held_after_the_abandoned_limit_opens_the_row_menu() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.8);
        warm(&mut app, &ctx);
        let name = name_point(row_rect(&mut app, &ctx, "0001.txt"));
        ctx.enable_accesskit();
        let mut time = ctx.input(|i| i.time);
        let mut step =
            |app: &mut AiCommanderApp, events: Vec<egui::Event>, dt: f64, focused: bool| {
                time += dt;
                let update = ctx
                    .run(input_focused(events, time, focused), |ctx| app.frame(ctx))
                    .platform_output
                    .accesskit_update
                    .expect("AccessKit is on");
                let (delete, _) = menu_names(app, &update);
                delete
            };
        step(
            &mut app,
            vec![
                touch_at(egui::TouchPhase::Start, name),
                egui::Event::PointerMoved(name),
                primary_button(name, true),
            ],
            0.05,
            true,
        );
        step(&mut app, Vec::new(), 0.2, false);
        step(
            &mut app,
            vec![egui::Event::PointerMoved(name), primary_button(name, true)],
            0.05,
            true,
        );
        let cap = step(&mut app, vec![egui::Event::PointerMoved(name)], 2.05, true);
        assert!(!cap, "the abandoned-touch limit frame opened the menu");
        let next = step(&mut app, vec![egui::Event::PointerMoved(name)], 0.05, true);
        assert!(
            !next,
            "the frame after the abandoned-touch limit opened the menu"
        );
        assert_eq!(marked(&app), Vec::<String>::new());
        assert!(
            ctx.input(|input| input.pointer.primary_down()),
            "the primary button came up before the right-click"
        );
        assert!(
            ctx.input(|input| input.any_touches()),
            "the leftover touch was cleared before the right-click"
        );
        let opened = step(&mut app, secondary_click(name), 0.05, true);
        assert!(
            opened,
            "right-click while primary is held left the row menu closed"
        );
        assert_eq!(marked(&app), vec!["0001.txt".to_string()]);
        assert!(
            ctx.input(|input| input.pointer.primary_down()),
            "the right-click released the primary button"
        );
        let kept = step(&mut app, vec![egui::Event::PointerMoved(name)], 0.05, true);
        assert!(
            kept,
            "the row menu closed on the frame after the right-click"
        );
        assert_eq!(marked(&app), vec!["0001.txt".to_string()]);
    }

    /// Hold past the abandoned-touch limit with the primary button still down,
    /// then right-click `name`. The menu is open and that row is selected.
    fn open_row_menu_after_abandoned_hold(
        app: &mut AiCommanderApp,
        ctx: &egui::Context,
        name: egui::Pos2,
    ) -> f64 {
        ctx.enable_accesskit();
        let mut time = ctx.input(|i| i.time);
        let mut step =
            |app: &mut AiCommanderApp, events: Vec<egui::Event>, dt: f64, focused: bool| {
                time += dt;
                let update = ctx
                    .run(input_focused(events, time, focused), |ctx| app.frame(ctx))
                    .platform_output
                    .accesskit_update
                    .expect("AccessKit is on");
                let (delete, _) = menu_names(app, &update);
                delete
            };
        step(
            app,
            vec![
                touch_at(egui::TouchPhase::Start, name),
                egui::Event::PointerMoved(name),
                primary_button(name, true),
            ],
            0.05,
            true,
        );
        step(app, Vec::new(), 0.2, false);
        step(
            app,
            vec![egui::Event::PointerMoved(name), primary_button(name, true)],
            0.05,
            true,
        );
        let cap = step(app, vec![egui::Event::PointerMoved(name)], 2.05, true);
        assert!(!cap, "the abandoned-touch limit frame opened the menu");
        let next = step(app, vec![egui::Event::PointerMoved(name)], 0.05, true);
        assert!(
            !next,
            "the frame after the abandoned-touch limit opened the menu"
        );
        let opened = step(app, secondary_click(name), 0.05, true);
        assert!(
            opened,
            "right-click while primary is held left the row menu closed"
        );
        time
    }

    /// The menu is open and the primary button is still down. Moving past the
    /// click distance does not start a drag, and the menu stays.
    #[test]
    fn a_move_after_the_abandoned_menu_does_not_start_a_drag() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.8);
        warm(&mut app, &ctx);
        let first = entry_index(&app, 0, "0000.txt");
        let second = entry_index(&app, 0, "0001.txt");
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .click_row(first, false, false);
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .click_row(second, false, true);
        let name = name_point(row_rect(&mut app, &ctx, "0001.txt"));
        let mut time = open_row_menu_after_abandoned_hold(&mut app, &ctx, name);
        assert_eq!(marked(&app), ["0000.txt", "0001.txt"]);
        let moved = egui::pos2(name.x + 8.0, name.y + 8.0);
        time += 0.05;
        let update = ctx
            .run(
                input_focused(vec![egui::Event::PointerMoved(moved)], time, true),
                |ctx| app.frame(ctx),
            )
            .platform_output
            .accesskit_update
            .expect("AccessKit is on");
        let (delete, _) = menu_names(&app, &update);
        assert!(delete, "the move past 6px closed the row menu");
        assert!(
            app.list_drag.is_none(),
            "the move past 6px started a list drag"
        );
        assert_eq!(marked(&app), ["0000.txt", "0001.txt"]);
        // The drag blocks the menu on the next frame. That frame stays open too.
        time += 0.05;
        let update = ctx
            .run(input_focused(Vec::new(), time, true), |ctx| app.frame(ctx))
            .platform_output
            .accesskit_update
            .expect("AccessKit is on");
        let (delete, _) = menu_names(&app, &update);
        assert!(delete, "the frame after the move closed the row menu");
        assert!(app.list_drag.is_none(), "the next frame kept a list drag");
    }

    /// Releasing inside the click distance does not reduce the selection the
    /// right-click kept.
    ///
    /// The frame after the right-click still reports `primary_clicked`: the
    /// secondary press reset egui's click timer, so that release never reaches
    /// `click_row`. The release that does is the one past the click duration,
    /// still without leaving the 6px. A new press starts that duration, and
    /// the primary button comes up on the same frame it runs out, so the
    /// long-touch does not land first.
    #[test]
    fn a_release_after_the_abandoned_menu_keeps_the_selection() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.8);
        warm(&mut app, &ctx);
        let first = entry_index(&app, 0, "0000.txt");
        let second = entry_index(&app, 0, "0001.txt");
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .click_row(first, false, false);
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .click_row(second, false, true);
        let name = name_point(row_rect(&mut app, &ctx, "0001.txt"));
        let mut time = open_row_menu_after_abandoned_hold(&mut app, &ctx, name);
        assert_eq!(marked(&app), ["0000.txt", "0001.txt"]);
        time += 0.05;
        let _ = ctx.run(
            input_focused(
                vec![egui::Event::PointerButton {
                    pos: name,
                    button: egui::PointerButton::Secondary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                }],
                time,
                true,
            ),
            |ctx| app.frame(ctx),
        );
        assert_eq!(
            marked(&app),
            ["0000.txt", "0001.txt"],
            "pressing again reduced the selection"
        );
        time += 1.0;
        let _ = ctx.run(
            input_focused(vec![primary_button(name, false)], time, true),
            |ctx| app.frame(ctx),
        );
        assert_eq!(
            marked(&app),
            ["0000.txt", "0001.txt"],
            "releasing inside 6px reduced the selection"
        );
        assert!(app.list_drag.is_none(), "the release started a list drag");
    }

    /// Two selected files, primary still down, past the abandoned-touch limit.
    /// The row menu stays closed. Returns the clock and the point on `0001.txt`.
    fn two_files_held_past_the_abandoned_limit(
        app: &mut AiCommanderApp,
        ctx: &egui::Context,
    ) -> (f64, egui::Pos2) {
        let first = entry_index(app, 0, "0000.txt");
        let second = entry_index(app, 0, "0001.txt");
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .click_row(first, false, false);
        app.window_mgr.windows[0].panes[0]
            .active_tab_mut()
            .click_row(second, false, true);
        let name = name_point(row_rect(app, ctx, "0001.txt"));
        ctx.enable_accesskit();
        let mut time = ctx.input(|i| i.time);
        let mut step =
            |app: &mut AiCommanderApp, events: Vec<egui::Event>, dt: f64, focused: bool| {
                time += dt;
                let update = ctx
                    .run(input_focused(events, time, focused), |ctx| app.frame(ctx))
                    .platform_output
                    .accesskit_update
                    .expect("AccessKit is on");
                menu_names(app, &update).0
            };
        step(
            app,
            vec![
                touch_at(egui::TouchPhase::Start, name),
                egui::Event::PointerMoved(name),
                primary_button(name, true),
            ],
            0.05,
            true,
        );
        step(app, Vec::new(), 0.2, false);
        step(
            app,
            vec![egui::Event::PointerMoved(name), primary_button(name, true)],
            0.05,
            true,
        );
        let cap = step(app, vec![egui::Event::PointerMoved(name)], 2.05, true);
        assert!(!cap, "the abandoned-touch limit frame opened the menu");
        let next = step(app, vec![egui::Event::PointerMoved(name)], 0.05, true);
        assert!(
            !next,
            "the frame after the abandoned-touch limit opened the menu"
        );
        assert_eq!(marked(app), ["0000.txt", "0001.txt"]);
        (time, name)
    }

    /// Press only the secondary button, then release primary on the next frame.
    /// The two-file selection stays, and the menu stays closed.
    #[test]
    fn a_secondary_press_then_primary_release_keeps_both_files() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.8);
        warm(&mut app, &ctx);
        let (mut time, name) = two_files_held_past_the_abandoned_limit(&mut app, &ctx);
        let mut step = |app: &mut AiCommanderApp, events: Vec<egui::Event>| {
            time += 0.05;
            let update = ctx
                .run(input_focused(events, time, true), |ctx| app.frame(ctx))
                .platform_output
                .accesskit_update
                .expect("AccessKit is on");
            menu_names(app, &update).0
        };
        let pressed = step(&mut app, vec![secondary_button(name, true)]);
        assert!(!pressed, "pressing secondary opened the row menu");
        assert_eq!(marked(&app), ["0000.txt", "0001.txt"]);
        let released = step(&mut app, vec![primary_button(name, false)]);
        assert!(
            !released,
            "releasing primary on the next frame opened the row menu"
        );
        assert_eq!(
            marked(&app),
            ["0000.txt", "0001.txt"],
            "releasing primary on the next frame reduced the selection"
        );
    }

    /// Secondary press and primary release in one frame. The selection stays
    /// two files, and the menu stays closed.
    #[test]
    fn a_secondary_press_and_primary_release_on_one_frame_keeps_both_files() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.8);
        warm(&mut app, &ctx);
        let (mut time, name) = two_files_held_past_the_abandoned_limit(&mut app, &ctx);
        time += 0.05;
        let update = ctx
            .run(
                input_focused(
                    vec![secondary_button(name, true), primary_button(name, false)],
                    time,
                    true,
                ),
                |ctx| app.frame(ctx),
            )
            .platform_output
            .accesskit_update
            .expect("AccessKit is on");
        let (delete, _) = menu_names(&app, &update);
        assert!(
            !delete,
            "pressing secondary and releasing primary opened the row menu"
        );
        assert_eq!(
            marked(&app),
            ["0000.txt", "0001.txt"],
            "pressing secondary and releasing primary reduced the selection"
        );
    }

    /// A right-click and the primary release in one frame. The menu opens and
    /// the two-file selection stays.
    #[test]
    fn a_right_click_then_primary_release_on_one_frame_keeps_both_files() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.8);
        warm(&mut app, &ctx);
        let (mut time, name) = two_files_held_past_the_abandoned_limit(&mut app, &ctx);
        time += 0.05;
        let mut events = secondary_click(name);
        events.push(primary_button(name, false));
        let update = ctx
            .run(input_focused(events, time, true), |ctx| app.frame(ctx))
            .platform_output
            .accesskit_update
            .expect("AccessKit is on");
        let (delete, _) = menu_names(&app, &update);
        assert!(
            delete,
            "the right-click and primary release left the row menu closed"
        );
        assert_eq!(
            marked(&app),
            ["0000.txt", "0001.txt"],
            "the right-click and primary release reduced the selection"
        );
    }

    /// Secondary stays down. A later left click on another row selects that row.
    #[test]
    fn a_left_click_while_secondary_is_held_selects_that_row() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.8);
        warm(&mut app, &ctx);
        let other = name_point(row_rect(&mut app, &ctx, "0000.txt"));
        let (mut time, name) = two_files_held_past_the_abandoned_limit(&mut app, &ctx);
        time += 0.05;
        let _ = ctx.run(
            input_focused(vec![secondary_button(name, true)], time, true),
            |ctx| app.frame(ctx),
        );
        time += 0.05;
        let update = ctx
            .run(
                input_focused(vec![primary_button(name, false)], time, true),
                |ctx| app.frame(ctx),
            )
            .platform_output
            .accesskit_update
            .expect("AccessKit is on");
        assert!(
            !menu_names(&app, &update).0,
            "releasing the older primary opened the row menu"
        );
        assert_eq!(marked(&app), ["0000.txt", "0001.txt"]);
        time += 0.05;
        let update = ctx
            .run(
                input_focused(
                    vec![
                        egui::Event::PointerMoved(other),
                        primary_button(other, true),
                        primary_button(other, false),
                    ],
                    time,
                    true,
                ),
                |ctx| app.frame(ctx),
            )
            .platform_output
            .accesskit_update
            .expect("AccessKit is on");
        assert!(
            !menu_names(&app, &update).0,
            "the left click while secondary was held opened the row menu"
        );
        assert_eq!(
            marked(&app),
            ["0000.txt"],
            "the left click while secondary was held left the old selection"
        );
    }

    fn mark_two_on(app: &mut AiCommanderApp, window: usize) {
        let tab = app.window_mgr.windows[window].panes[0].active_tab_mut();
        let first = tab
            .entries
            .iter()
            .position(|entry| entry.name == "0000.txt")
            .expect("0000.txt");
        let second = tab
            .entries
            .iter()
            .position(|entry| entry.name == "0001.txt")
            .expect("0001.txt");
        tab.click_row(first, false, false);
        tab.click_row(second, false, true);
    }

    /// Secondary press, then the primary that was already down comes up.
    /// The two-file selection in that window stays.
    #[test]
    fn a_secondary_window_keeps_both_files_when_the_older_primary_comes_up() {
        let result = std::thread::spawn(|| {
            let _guard = secondary_viewport_test_lock();
            secondary_window_keeps_both_files();
        })
        .join();
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    fn secondary_window_keeps_both_files() {
        use std::sync::{Arc, Mutex};
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.8);
        app.open_window(0, None);
        let probe = Arc::new(Mutex::new(ChildProbe {
            events: Vec::new(),
            time: 0.0,
            focused: true,
            has_delete: false,
            has_tab_menu: false,
            any_touches: false,
            tab_at: None,
            pass_duration: 0.0,
            click_duration: 0.0,
        }));
        let delete = crate::i18n::I18n::new(app.config.language)
            .fn_f8_delete()
            .to_string();
        ctx.set_embed_viewports(false);
        struct RestoreEmbed(egui::Context);
        impl Drop for RestoreEmbed {
            fn drop(&mut self) {
                self.0.set_embed_viewports(true);
            }
        }
        let _restore = RestoreEmbed(ctx.clone());
        install_child_probe(&probe, delete, String::new());
        let mut root_time = 1.0;
        let mut child_time = 1.0;
        for _ in 0..4 {
            child_step(
                &mut app,
                &ctx,
                &probe,
                &mut root_time,
                &mut child_time,
                Vec::new(),
            );
        }
        mark_two_on(&mut app, 1);
        let at = child_row_point(&app, &ctx, "0001.txt");
        child_step(
            &mut app,
            &ctx,
            &probe,
            &mut root_time,
            &mut child_time,
            vec![egui::Event::PointerMoved(at), primary_button(at, true)],
        );
        child_step(
            &mut app,
            &ctx,
            &probe,
            &mut root_time,
            &mut child_time,
            vec![secondary_button(at, true)],
        );
        child_step(
            &mut app,
            &ctx,
            &probe,
            &mut root_time,
            &mut child_time,
            vec![primary_button(at, false)],
        );
        assert!(
            !probe.lock().expect("child probe").has_delete,
            "releasing the older primary in the secondary window opened the menu"
        );
        assert_eq!(
            marked_window(&app, 1),
            ["0000.txt", "0001.txt"],
            "the secondary window shrank the selection when primary came up"
        );
    }

    /// A primary-before-secondary record on the root does not block a new
    /// left click in the secondary window.
    #[test]
    fn a_root_press_order_does_not_block_a_secondary_window_click() {
        let result = std::thread::spawn(|| {
            let _guard = secondary_viewport_test_lock();
            root_order_does_not_block_the_child();
        })
        .join();
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    fn root_order_does_not_block_the_child() {
        use std::sync::{Arc, Mutex};
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.8);
        app.open_window(0, None);
        let probe = Arc::new(Mutex::new(ChildProbe {
            events: Vec::new(),
            time: 0.0,
            focused: true,
            has_delete: false,
            has_tab_menu: false,
            any_touches: false,
            tab_at: None,
            pass_duration: 0.0,
            click_duration: 0.0,
        }));
        let delete = crate::i18n::I18n::new(app.config.language)
            .fn_f8_delete()
            .to_string();
        ctx.set_embed_viewports(false);
        struct RestoreEmbed(egui::Context);
        impl Drop for RestoreEmbed {
            fn drop(&mut self) {
                self.0.set_embed_viewports(true);
            }
        }
        let _restore = RestoreEmbed(ctx.clone());
        install_child_probe(&probe, delete, String::new());
        let mut root_time = 1.0;
        let mut child_time = 1.0;
        for _ in 0..4 {
            child_step(
                &mut app,
                &ctx,
                &probe,
                &mut root_time,
                &mut child_time,
                Vec::new(),
            );
        }
        let root_at = name_point(row_rect(&mut app, &ctx, "0001.txt"));
        root_step_events(
            &mut app,
            &ctx,
            &probe,
            &mut root_time,
            &mut child_time,
            vec![
                egui::Event::PointerMoved(root_at),
                primary_button(root_at, true),
            ],
        );
        root_step_events(
            &mut app,
            &ctx,
            &probe,
            &mut root_time,
            &mut child_time,
            vec![secondary_button(root_at, true)],
        );
        root_step_events(
            &mut app,
            &ctx,
            &probe,
            &mut root_time,
            &mut child_time,
            vec![
                primary_button(root_at, false),
                secondary_button(root_at, false),
            ],
        );
        let child_at = child_row_point(&app, &ctx, "0000.txt");
        child_step(
            &mut app,
            &ctx,
            &probe,
            &mut root_time,
            &mut child_time,
            vec![secondary_button(child_at, true)],
        );
        child_step(
            &mut app,
            &ctx,
            &probe,
            &mut root_time,
            &mut child_time,
            vec![
                egui::Event::PointerMoved(child_at),
                primary_button(child_at, true),
                primary_button(child_at, false),
            ],
        );
        assert_eq!(
            marked_window(&app, 1),
            ["0000.txt"],
            "the root press order blocked the secondary window's left click"
        );
    }

    /// A primary-before-secondary record in the secondary window does not
    /// block the root, and does not move the root's own press times.
    #[test]
    fn a_secondary_window_press_order_does_not_block_the_root() {
        let result = std::thread::spawn(|| {
            let _guard = secondary_viewport_test_lock();
            child_order_does_not_block_the_root();
        })
        .join();
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    fn child_order_does_not_block_the_root() {
        use std::sync::{Arc, Mutex};
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.8);
        app.open_window(0, None);
        let probe = Arc::new(Mutex::new(ChildProbe {
            events: Vec::new(),
            time: 0.0,
            focused: true,
            has_delete: false,
            has_tab_menu: false,
            any_touches: false,
            tab_at: None,
            pass_duration: 0.0,
            click_duration: 0.0,
        }));
        let delete = crate::i18n::I18n::new(app.config.language)
            .fn_f8_delete()
            .to_string();
        ctx.set_embed_viewports(false);
        struct RestoreEmbed(egui::Context);
        impl Drop for RestoreEmbed {
            fn drop(&mut self) {
                self.0.set_embed_viewports(true);
            }
        }
        let _restore = RestoreEmbed(ctx.clone());
        install_child_probe(&probe, delete, String::new());
        let mut root_time = 1.0;
        let mut child_time = 1.0;
        for _ in 0..4 {
            child_step(
                &mut app,
                &ctx,
                &probe,
                &mut root_time,
                &mut child_time,
                Vec::new(),
            );
        }
        mark_two_on(&mut app, 0);
        let root_at = name_point(row_rect(&mut app, &ctx, "0001.txt"));
        root_step_events(
            &mut app,
            &ctx,
            &probe,
            &mut root_time,
            &mut child_time,
            vec![
                egui::Event::PointerMoved(root_at),
                primary_button(root_at, true),
            ],
        );
        root_step_events(
            &mut app,
            &ctx,
            &probe,
            &mut root_time,
            &mut child_time,
            vec![secondary_button(root_at, true)],
        );
        let child_at = child_row_point(&app, &ctx, "0000.txt");
        child_step(
            &mut app,
            &ctx,
            &probe,
            &mut root_time,
            &mut child_time,
            vec![
                egui::Event::PointerMoved(child_at),
                primary_button(child_at, true),
                primary_button(child_at, false),
            ],
        );
        assert_eq!(
            marked_window(&app, 1),
            ["0000.txt"],
            "the secondary window did not take its own left click"
        );
        assert_eq!(marked(&app), ["0000.txt", "0001.txt"]);
        root_step_events(
            &mut app,
            &ctx,
            &probe,
            &mut root_time,
            &mut child_time,
            vec![primary_button(root_at, false)],
        );
        assert_eq!(
            marked(&app),
            ["0000.txt", "0001.txt"],
            "the secondary window's press moved the root's press times"
        );
    }

    fn child_step(
        app: &mut AiCommanderApp,
        ctx: &egui::Context,
        probe: &std::sync::Mutex<ChildProbe>,
        root_time: &mut f64,
        child_time: &mut f64,
        events: Vec<egui::Event>,
    ) {
        *root_time += 0.05;
        *child_time += 0.05;
        {
            let mut slot = probe.lock().expect("child probe");
            slot.time = *child_time;
            slot.focused = true;
            slot.events = events;
        }
        let _ = ctx.run(input_focused(Vec::new(), *root_time, true), |ctx| {
            app.frame(ctx)
        });
    }

    fn root_step_events(
        app: &mut AiCommanderApp,
        ctx: &egui::Context,
        probe: &std::sync::Mutex<ChildProbe>,
        root_time: &mut f64,
        child_time: &mut f64,
        root_events: Vec<egui::Event>,
    ) {
        *root_time += 0.05;
        *child_time += 0.05;
        {
            let mut slot = probe.lock().expect("child probe");
            slot.time = *child_time;
            slot.focused = true;
            slot.events.clear();
        }
        let _ = ctx.run(input_focused(root_events, *root_time, true), |ctx| {
            app.frame(ctx)
        });
    }

    /// A secondary click on the row above does not count as this row's click.
    /// The press is 1px inside this row. The click is 6px higher, on the row
    /// above, still inside egui's click distance. egui would still hand the
    /// click to this row. The pointer is outside this row, so this row does
    /// not take it.
    #[test]
    fn a_secondary_click_on_another_row_does_not_use_this_rows_exception() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.8);
        warm(&mut app, &ctx);
        let row = row_rect(&mut app, &ctx, "0001.txt");
        let name = egui::pos2(name_point(row).x, row.top() + 1.0);
        let other = egui::pos2(name.x, name.y - 6.0);
        ctx.enable_accesskit();
        let mut time = ctx.input(|i| i.time);
        let mut step =
            |app: &mut AiCommanderApp, events: Vec<egui::Event>, dt: f64, focused: bool| {
                time += dt;
                let update = ctx
                    .run(input_focused(events, time, focused), |ctx| app.frame(ctx))
                    .platform_output
                    .accesskit_update
                    .expect("AccessKit is on");
                menu_names(app, &update).0
            };
        step(
            &mut app,
            vec![
                touch_at(egui::TouchPhase::Start, name),
                egui::Event::PointerMoved(name),
                primary_button(name, true),
            ],
            0.05,
            true,
        );
        step(&mut app, Vec::new(), 0.2, false);
        step(
            &mut app,
            vec![egui::Event::PointerMoved(name), primary_button(name, true)],
            0.05,
            true,
        );
        let cap = step(&mut app, vec![egui::Event::PointerMoved(name)], 2.05, true);
        assert!(!cap, "the abandoned-touch limit frame opened the menu");
        let mut click = secondary_click(other);
        click.insert(0, touch_at(egui::TouchPhase::Move, other));
        let opened = step(&mut app, click, 0.05, true);
        assert!(
            !opened,
            "this row opened its menu for a secondary click on the row above"
        );
        assert!(
            marked(&app).is_empty(),
            "this row took the click that was on the row above: {:?}",
            marked(&app)
        );
    }

    /// A `Start` the app does not follow stays in egui. A right-click still
    /// opens the row menu.
    #[test]
    fn a_different_touch_id_still_opens_the_menu_on_right_click() {
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.8);
        warm(&mut app, &ctx);
        let row = name_point(row_rect(&mut app, &ctx, "0001.txt"));
        ctx.enable_accesskit();
        let mut time = ctx.input(|i| i.time);
        let mut step =
            |app: &mut AiCommanderApp, events: Vec<egui::Event>, dt: f64, focused: bool| {
                time += dt;
                let update = ctx
                    .run(input_focused(events, time, focused), |ctx| app.frame(ctx))
                    .platform_output
                    .accesskit_update
                    .expect("AccessKit is on");
                let (delete, _) = menu_names(app, &update);
                delete
            };
        step(
            &mut app,
            vec![
                touch_at(egui::TouchPhase::Start, row),
                egui::Event::PointerMoved(row),
                primary_button(row, true),
            ],
            0.05,
            true,
        );
        step(&mut app, Vec::new(), 0.2, false);
        step(
            &mut app,
            vec![touch_id(egui::TouchPhase::Start, row, 7)],
            0.05,
            true,
        );
        assert_ne!(
            app.pointer_touch_ids.get(&egui::ViewportId::ROOT).copied(),
            Some(egui::TouchId(7)),
            "the app followed the other touch id"
        );
        assert!(ctx.input(|input| input.any_touches()));
        assert!(!ctx.input(|input| input.pointer.primary_down()));
        let row_open = step(&mut app, secondary_click(row), 0.05, true);
        assert!(
            ctx.input(|input| input.any_touches()),
            "the right-click cleared the other touch id"
        );
        assert!(row_open, "a different touch id kept the row menu closed");
    }

    struct ChildFeed {
        events: Vec<egui::Event>,
        time: f64,
        focused: bool,
        frames: u32,
        has_delete: bool,
        primary_clicked: bool,
    }

    fn child_row_point(app: &AiCommanderApp, ctx: &egui::Context, name: &str) -> egui::Pos2 {
        let window = &app.window_mgr.windows[1];
        let view = app
            .pane_list_view
            .get(&(window.window_id, 0))
            .expect("the secondary window has no file list");
        let offset = egui::scroll_area::State::load(ctx, view.scroll_id)
            .map(|state| state.offset.y)
            .unwrap_or(0.0);
        let index = window.panes[0]
            .active_tab()
            .entries
            .iter()
            .position(|entry| entry.name == name)
            .unwrap_or_else(|| panic!("{name} is not in the secondary window"))
            as f32;
        egui::pos2(
            view.viewport.left() + 80.0,
            view.viewport.top() + (index * view.row_h - offset) + view.row_h * 0.5,
        )
    }

    fn marked_window(app: &AiCommanderApp, index: usize) -> Vec<String> {
        let tab = app.window_mgr.windows[index].panes[0].active_tab();
        tab.entries
            .iter()
            .filter(|entry| tab.marked_paths.contains(&entry.path))
            .map(|entry| entry.name.clone())
            .collect()
    }

    /// The secondary viewport is a real pass, not an embedded one. Its still
    /// touch waits 2s. A mouse there stays at 0.8s while the root has a finger.
    #[test]
    fn a_secondary_viewport_has_its_own_click_duration() {
        let result = std::thread::spawn(|| {
            let _guard = secondary_viewport_test_lock();
            secondary_viewport_click_duration();
        })
        .join();
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    fn secondary_viewport_test_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|err| err.into_inner())
    }

    struct ChildProbe {
        events: Vec<egui::Event>,
        time: f64,
        focused: bool,
        has_delete: bool,
        has_tab_menu: bool,
        any_touches: bool,
        tab_at: Option<egui::Pos2>,
        /// `max_click_duration` after the pre-pass sync, which this pass copies.
        pass_duration: f64,
        click_duration: f64,
    }

    fn install_child_probe(
        probe: &std::sync::Arc<std::sync::Mutex<ChildProbe>>,
        delete: String,
        tab_menu: String,
    ) {
        use std::sync::Arc;
        let probe = Arc::clone(probe);
        egui::Context::set_immediate_viewport_renderer(move |ctx, mut viewport| {
            let (events, time, focused) = {
                let slot = probe.lock().expect("child probe");
                (slot.events.clone(), slot.time, slot.focused)
            };
            let mut raw = egui::RawInput {
                viewport_id: viewport.ids.this,
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
                time: Some(time),
                predicted_dt: 1.0 / 60.0,
                focused,
                events,
                ..Default::default()
            };
            raw.viewports.entry(viewport.ids.this).or_default().focused = Some(focused);
            ctx.enable_accesskit();
            let pass_duration = ctx.options(|options| options.input_options.max_click_duration);
            let mut click_duration = 0.0;
            let mut any_touches = false;
            let output = ctx.run(raw, |ctx| {
                (viewport.viewport_ui_cb)(ctx);
                any_touches = ctx.input(|input| input.any_touches());
                click_duration = ctx.options(|options| options.input_options.max_click_duration);
            });
            let (has_delete, has_tab_menu, tab_at) = output
                .platform_output
                .accesskit_update
                .map(|update| {
                    let mut has_delete = false;
                    let mut has_tab_menu = false;
                    let mut tab_at: Option<egui::Pos2> = None;
                    for (_, node) in &update.nodes {
                        has_delete |= node.name() == Some(delete.as_str());
                        has_tab_menu |= node.name() == Some(tab_menu.as_str());
                        if node.name() != Some("files") {
                            continue;
                        }
                        let Some(bounds) = node.bounds() else {
                            continue;
                        };
                        let point = egui::pos2(
                            ((bounds.x0 + bounds.x1) / 2.0) as f32,
                            ((bounds.y0 + bounds.y1) / 2.0) as f32,
                        );
                        tab_at = Some(match tab_at {
                            Some(prev) if prev.y <= point.y => prev,
                            _ => point,
                        });
                    }
                    (has_delete, has_tab_menu, tab_at)
                })
                .unwrap_or((false, false, None));
            let mut slot = probe.lock().expect("child probe");
            slot.has_delete = has_delete;
            slot.has_tab_menu = has_tab_menu;
            slot.any_touches = any_touches;
            if tab_at.is_some() {
                slot.tab_at = tab_at;
            }
            slot.pass_duration = pass_duration;
            slot.click_duration = click_duration;
        });
    }

    fn root_step(app: &mut AiCommanderApp, ctx: &egui::Context, time: f64, focused: bool) {
        let _ = ctx.run(input_focused(Vec::new(), time, focused), |ctx| {
            app.frame(ctx)
        });
    }

    /// The secondary window's sync runs before its pass, so the finite click
    /// duration is already in force on the limit frame. One more held frame
    /// must not open the menu or change the selection either.
    #[test]
    fn a_secondary_mouse_held_past_the_abandoned_limit_does_not_open_the_menu() {
        let result = std::thread::spawn(|| {
            let _guard = secondary_viewport_test_lock();
            secondary_mouse_held_past_the_limit();
        })
        .join();
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    fn secondary_mouse_held_past_the_limit() {
        use std::sync::{Arc, Mutex};
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.8);
        app.open_window(0, None);
        let probe = Arc::new(Mutex::new(ChildProbe {
            events: Vec::new(),
            time: 0.0,
            focused: true,
            has_delete: false,
            has_tab_menu: false,
            any_touches: false,
            tab_at: None,
            pass_duration: 0.0,
            click_duration: 0.0,
        }));
        let delete = crate::i18n::I18n::new(app.config.language)
            .fn_f8_delete()
            .to_string();
        ctx.set_embed_viewports(false);
        struct RestoreEmbed(egui::Context);
        impl Drop for RestoreEmbed {
            fn drop(&mut self) {
                self.0.set_embed_viewports(true);
            }
        }
        let _restore = RestoreEmbed(ctx.clone());
        install_child_probe(&probe, delete, String::new());
        let mut root_time = 1.0;
        for _ in 0..4 {
            {
                let mut slot = probe.lock().expect("child probe");
                slot.time = root_time;
                slot.events.clear();
                slot.focused = true;
            }
            root_time += 0.05;
            root_step(&mut app, &ctx, root_time, true);
        }
        let at = child_row_point(&app, &ctx, "0001.txt");
        let child_time = root_time;
        {
            let mut slot = probe.lock().expect("child probe");
            slot.time = child_time;
            slot.focused = true;
            slot.events = vec![
                touch_at(egui::TouchPhase::Start, at),
                egui::Event::PointerMoved(at),
                primary_button(at, true),
            ];
        }
        root_time += 0.05;
        root_step(&mut app, &ctx, root_time, true);
        {
            let mut slot = probe.lock().expect("child probe");
            slot.time = child_time + 0.2;
            slot.focused = false;
            slot.events.clear();
        }
        root_time += 0.05;
        root_step(&mut app, &ctx, root_time, true);
        {
            let mut slot = probe.lock().expect("child probe");
            slot.time = child_time + 0.25;
            slot.focused = true;
            slot.events = vec![egui::Event::PointerMoved(at), primary_button(at, true)];
        }
        root_time += 0.05;
        root_step(&mut app, &ctx, root_time, true);
        assert_eq!(marked_window(&app, 1), Vec::<String>::new());
        {
            let mut slot = probe.lock().expect("child probe");
            slot.time = child_time + 2.30;
            slot.focused = true;
            slot.events = vec![egui::Event::PointerMoved(at)];
        }
        root_time += 0.05;
        root_step(&mut app, &ctx, root_time, true);
        // The time has crossed the limit, but this pass still copied the
        // previous input's duration. The inner sync makes the next pass finite.
        assert!(
            !probe.lock().expect("child probe").has_delete,
            "the secondary window opened the menu before the finite pass"
        );
        assert_eq!(marked_window(&app, 1), Vec::<String>::new());
        {
            let mut slot = probe.lock().expect("child probe");
            slot.time = child_time + 2.35;
            slot.events = vec![egui::Event::PointerMoved(at)];
        }
        root_time += 0.05;
        root_step(&mut app, &ctx, root_time, true);
        // Pre-sync runs before this pass, so the cap frame is already finite.
        assert!(
            !probe.lock().expect("child probe").has_delete,
            "the secondary limit frame opened the menu"
        );
        assert_eq!(
            marked_window(&app, 1),
            Vec::<String>::new(),
            "the secondary limit frame changed the selection"
        );
        {
            let mut slot = probe.lock().expect("child probe");
            slot.time = child_time + 2.40;
            slot.events = vec![egui::Event::PointerMoved(at)];
        }
        root_time += 0.05;
        root_step(&mut app, &ctx, root_time, true);
        assert!(
            !probe.lock().expect("child probe").has_delete,
            "the frame after the secondary abandoned-touch limit opened the menu"
        );
        assert_eq!(
            marked_window(&app, 1),
            Vec::<String>::new(),
            "the frame after the secondary abandoned-touch limit changed the selection"
        );
    }

    /// The secondary window keeps the touch egui never ended. After the limit,
    /// a right-click opens the row menu and the tab menu.
    #[test]
    fn a_secondary_right_click_after_the_abandoned_limit_opens_the_menus() {
        let result = std::thread::spawn(|| {
            let _guard = secondary_viewport_test_lock();
            secondary_right_click_after_the_limit();
        })
        .join();
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    fn secondary_right_click_after_the_limit() {
        use std::sync::{Arc, Mutex};
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.8);
        app.open_window(0, None);
        let i18n = crate::i18n::I18n::new(app.config.language);
        let probe = Arc::new(Mutex::new(ChildProbe {
            events: Vec::new(),
            time: 0.0,
            focused: true,
            has_delete: false,
            has_tab_menu: false,
            any_touches: false,
            tab_at: None,
            pass_duration: 0.0,
            click_duration: 0.0,
        }));
        ctx.set_embed_viewports(false);
        struct RestoreEmbed(egui::Context);
        impl Drop for RestoreEmbed {
            fn drop(&mut self) {
                self.0.set_embed_viewports(true);
            }
        }
        let _restore = RestoreEmbed(ctx.clone());
        install_child_probe(
            &probe,
            i18n.fn_f8_delete().to_string(),
            i18n.menu_detach_tab().to_string(),
        );
        let mut root_time = 1.0;
        for _ in 0..4 {
            {
                let mut slot = probe.lock().expect("child probe");
                slot.time = root_time;
                slot.events.clear();
                slot.focused = true;
            }
            root_time += 0.05;
            root_step(&mut app, &ctx, root_time, true);
        }
        let row = child_row_point(&app, &ctx, "0001.txt");
        let tab = probe
            .lock()
            .expect("child probe")
            .tab_at
            .expect("the secondary window has no tab named files");
        let child_time = root_time;
        {
            let mut slot = probe.lock().expect("child probe");
            slot.time = child_time;
            slot.focused = true;
            slot.events = vec![
                touch_at(egui::TouchPhase::Start, row),
                egui::Event::PointerMoved(row),
                primary_button(row, true),
            ];
        }
        root_time += 0.05;
        root_step(&mut app, &ctx, root_time, true);
        {
            let mut slot = probe.lock().expect("child probe");
            slot.time = child_time + 0.2;
            slot.focused = false;
            slot.events.clear();
        }
        root_time += 0.05;
        root_step(&mut app, &ctx, root_time, true);
        {
            let mut slot = probe.lock().expect("child probe");
            slot.time = child_time + 2.40;
            slot.focused = true;
            slot.events = secondary_click(row);
        }
        root_time += 0.05;
        root_step(&mut app, &ctx, root_time, true);
        let row_open = {
            let slot = probe.lock().expect("child probe");
            assert!(
                slot.any_touches,
                "the secondary right-click cleared the leftover touch"
            );
            slot.has_delete
        };
        {
            let mut slot = probe.lock().expect("child probe");
            slot.time = child_time + 2.50;
            slot.events = secondary_click(tab);
        }
        root_time += 0.05;
        root_step(&mut app, &ctx, root_time, true);
        let tab_open = {
            let slot = probe.lock().expect("child probe");
            assert!(slot.any_touches);
            slot.has_tab_menu
        };
        assert!(
            row_open && tab_open,
            "right-click after the secondary abandoned-touch limit left the menus closed: row {row_open}, tab {tab_open}"
        );
    }

    /// A `Start` the secondary window does not follow stays in egui. A
    /// right-click still opens the row menu.
    #[test]
    fn a_secondary_different_touch_id_still_opens_the_menu_on_right_click() {
        let result = std::thread::spawn(|| {
            let _guard = secondary_viewport_test_lock();
            secondary_different_touch_id_opens_on_right_click();
        })
        .join();
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    fn secondary_different_touch_id_opens_on_right_click() {
        use std::sync::{Arc, Mutex};
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.8);
        app.open_window(0, None);
        let window_id = app.window_mgr.windows[1].window_id;
        let probe = Arc::new(Mutex::new(ChildProbe {
            events: Vec::new(),
            time: 0.0,
            focused: true,
            has_delete: false,
            has_tab_menu: false,
            any_touches: false,
            tab_at: None,
            pass_duration: 0.0,
            click_duration: 0.0,
        }));
        let delete = crate::i18n::I18n::new(app.config.language)
            .fn_f8_delete()
            .to_string();
        ctx.set_embed_viewports(false);
        struct RestoreEmbed(egui::Context);
        impl Drop for RestoreEmbed {
            fn drop(&mut self) {
                self.0.set_embed_viewports(true);
            }
        }
        let _restore = RestoreEmbed(ctx.clone());
        install_child_probe(&probe, delete, String::new());
        let mut root_time = 1.0;
        for _ in 0..4 {
            {
                let mut slot = probe.lock().expect("child probe");
                slot.time = root_time;
                slot.events.clear();
                slot.focused = true;
            }
            root_time += 0.05;
            root_step(&mut app, &ctx, root_time, true);
        }
        let row = child_row_point(&app, &ctx, "0001.txt");
        let child_time = root_time;
        {
            let mut slot = probe.lock().expect("child probe");
            slot.time = child_time;
            slot.focused = true;
            slot.events = vec![
                touch_at(egui::TouchPhase::Start, row),
                egui::Event::PointerMoved(row),
                primary_button(row, true),
            ];
        }
        root_time += 0.05;
        root_step(&mut app, &ctx, root_time, true);
        {
            let mut slot = probe.lock().expect("child probe");
            slot.time = child_time + 0.2;
            slot.focused = false;
            slot.events.clear();
        }
        root_time += 0.05;
        root_step(&mut app, &ctx, root_time, true);
        {
            let mut slot = probe.lock().expect("child probe");
            slot.time = child_time + 0.4;
            slot.focused = true;
            slot.events = vec![touch_id(egui::TouchPhase::Start, row, 7)];
        }
        root_time += 0.05;
        root_step(&mut app, &ctx, root_time, true);
        let viewport = AiCommanderApp::secondary_viewport(window_id);
        assert_ne!(
            app.pointer_touch_ids.get(&viewport).copied(),
            Some(egui::TouchId(7)),
            "the secondary window followed the other touch id"
        );
        assert!(probe.lock().expect("child probe").any_touches);
        {
            let mut slot = probe.lock().expect("child probe");
            slot.time = child_time + 0.5;
            slot.events = secondary_click(row);
        }
        root_time += 0.05;
        root_step(&mut app, &ctx, root_time, true);
        let slot = probe.lock().expect("child probe");
        assert!(
            slot.any_touches,
            "the secondary right-click cleared the other touch id"
        );
        assert!(
            slot.has_delete,
            "a different touch id kept the secondary row menu closed"
        );
    }

    /// The root's closing sync must not drop the saved duration while the
    /// secondary window still needs the infinite click. Expiring that window
    /// restores 0.55, including when both windows expire on one frame.
    #[test]
    fn a_secondary_window_restores_the_saved_click_duration() {
        let result = std::thread::spawn(|| {
            let _guard = secondary_viewport_test_lock();
            secondary_window_restores_saved_click_duration();
        })
        .join();
        if let Err(panic) = result {
            std::panic::resume_unwind(panic);
        }
    }

    fn secondary_window_restores_saved_click_duration() {
        use std::sync::{Arc, Mutex};
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.55);
        app.open_window(0, None);
        let probe = Arc::new(Mutex::new(ChildProbe {
            events: Vec::new(),
            time: 0.0,
            focused: true,
            has_delete: false,
            has_tab_menu: false,
            any_touches: false,
            tab_at: None,
            pass_duration: 0.0,
            click_duration: 0.0,
        }));
        ctx.set_embed_viewports(false);
        struct RestoreEmbed(egui::Context);
        impl Drop for RestoreEmbed {
            fn drop(&mut self) {
                self.0.set_embed_viewports(true);
            }
        }
        let _restore = RestoreEmbed(ctx.clone());
        install_child_probe(&probe, String::new(), String::new());
        let mut root_time = 5.0;
        for _ in 0..3 {
            {
                let mut slot = probe.lock().expect("child probe");
                slot.time = root_time;
                slot.events.clear();
                slot.focused = true;
            }
            root_time += 0.05;
            root_step(&mut app, &ctx, root_time, true);
        }
        let at = egui::pos2(4.0, 4.0);
        let child_time = 10.0;
        {
            let mut slot = probe.lock().expect("child probe");
            slot.time = child_time;
            slot.focused = true;
            slot.events = vec![
                touch_at(egui::TouchPhase::Start, at),
                egui::Event::PointerMoved(at),
                primary_button(at, true),
            ];
        }
        root_time += 0.05;
        root_step(&mut app, &ctx, root_time, true);
        {
            let mut slot = probe.lock().expect("child probe");
            slot.time = child_time + 0.2;
            slot.focused = false;
            slot.events.clear();
        }
        root_time += 0.05;
        root_step(&mut app, &ctx, root_time, true);
        // The blur frame's root sync would take the saved 0.55. Pull the
        // child's mark back so the next pre-pass sync is the one that expires.
        let child_vp = AiCommanderApp::secondary_viewport(app.window_mgr.windows[1].window_id);
        app.abandoned_since.insert(child_vp, 0.0);
        {
            let mut slot = probe.lock().expect("child probe");
            slot.time = child_time + 0.25;
            slot.focused = false;
            slot.events.clear();
        }
        root_time += 0.05;
        root_step(&mut app, &ctx, root_time, true);
        assert_eq!(
            probe.lock().expect("child probe").pass_duration,
            0.55,
            "the secondary window restored 0.8 instead of the saved click duration"
        );

        // Both windows cross the limit on one frame. The later restore must
        // still be 0.55, not the 0.8 fallback.
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.55);
        app.open_window(0, None);
        ctx.set_embed_viewports(false);
        let _restore = RestoreEmbed(ctx.clone());
        let mut root_time = 30.0;
        for _ in 0..3 {
            {
                let mut slot = probe.lock().expect("child probe");
                slot.time = root_time;
                slot.events.clear();
                slot.focused = true;
            }
            root_time += 0.05;
            root_step(&mut app, &ctx, root_time, true);
        }
        let root_at = egui::pos2(8.0, 8.0);
        {
            let mut slot = probe.lock().expect("child probe");
            slot.time = 40.0;
            slot.focused = true;
            slot.events = vec![
                touch_at(egui::TouchPhase::Start, at),
                egui::Event::PointerMoved(at),
                primary_button(at, true),
            ];
        }
        root_time += 0.05;
        let _ = ctx.run(
            input_focused(
                vec![
                    touch_at(egui::TouchPhase::Start, root_at),
                    egui::Event::PointerMoved(root_at),
                    primary_button(root_at, true),
                ],
                root_time,
                true,
            ),
            |ctx| app.frame(ctx),
        );
        {
            let mut slot = probe.lock().expect("child probe");
            slot.time = 40.2;
            slot.focused = false;
            slot.events.clear();
        }
        root_time += 0.2;
        let _ = ctx.run(input_focused(Vec::new(), root_time, false), |ctx| {
            app.frame(ctx)
        });
        // Both marks are already past the limit. The root sync runs first and
        // must leave the saved 0.55 for the secondary sync in this same frame.
        app.saved_click_duration = Some(0.55);
        app.abandoned_since.insert(egui::ViewportId::ROOT, 0.0);
        let child_vp = AiCommanderApp::secondary_viewport(app.window_mgr.windows[1].window_id);
        app.abandoned_since.insert(child_vp, 0.0);
        {
            let mut slot = probe.lock().expect("child probe");
            slot.time = 40.25;
            slot.focused = false;
            slot.events.clear();
        }
        root_time += 0.05;
        let _ = ctx.run(input_focused(Vec::new(), root_time, false), |ctx| {
            app.frame(ctx)
        });
        assert_eq!(
            probe.lock().expect("child probe").pass_duration,
            0.55,
            "the later viewport overwrote the saved click duration with 0.8"
        );
    }

    fn secondary_viewport_click_duration() {
        use std::sync::{Arc, Mutex};
        let (_tmp, mut app) = files();
        let ctx = egui::Context::default();
        ctx.options_mut(|options| options.input_options.max_click_duration = 0.8);
        app.open_window(0, None);
        let feed = Arc::new(Mutex::new(ChildFeed {
            events: Vec::new(),
            time: 0.0,
            focused: true,
            frames: 0,
            has_delete: false,
            primary_clicked: false,
        }));
        let renderer_feed = Arc::clone(&feed);
        let delete = crate::i18n::I18n::new(app.config.language)
            .fn_f8_delete()
            .to_string();
        ctx.set_embed_viewports(false);
        struct RestoreEmbed(egui::Context);
        impl Drop for RestoreEmbed {
            fn drop(&mut self) {
                self.0.set_embed_viewports(true);
            }
        }
        let _restore = RestoreEmbed(ctx.clone());
        egui::Context::set_immediate_viewport_renderer(move |ctx, mut viewport| {
            let (events, time, focused) = {
                let slot = renderer_feed.lock().expect("child feed");
                (slot.events.clone(), slot.time, slot.focused)
            };
            let mut input = egui::RawInput {
                viewport_id: viewport.ids.this,
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
                time: Some(time),
                predicted_dt: 1.0 / 60.0,
                focused,
                events,
                ..Default::default()
            };
            input
                .viewports
                .entry(viewport.ids.this)
                .or_default()
                .focused = Some(focused);
            ctx.enable_accesskit();
            let mut primary_clicked = false;
            let output = ctx.run(input, |ctx| {
                (viewport.viewport_ui_cb)(ctx);
                // `run` pops the viewport before it returns, so the child's
                // click has to be read here, inside its own pass.
                primary_clicked = ctx.input(|i| i.pointer.primary_clicked());
            });
            let has_delete = output
                .platform_output
                .accesskit_update
                .is_some_and(|update| {
                    update
                        .nodes
                        .iter()
                        .any(|(_, node)| node.name() == Some(delete.as_str()))
                });
            let mut slot = renderer_feed.lock().expect("child feed");
            slot.frames += 1;
            slot.has_delete = has_delete;
            slot.primary_clicked = primary_clicked;
        });

        let mut root_time = 1.0;
        let root = |app: &mut AiCommanderApp, events: Vec<egui::Event>, time: f64| {
            let _ = ctx.run(input(events, egui::Modifiers::NONE, time), |ctx| {
                app.frame(ctx)
            });
        };
        for _ in 0..3 {
            feed.lock().expect("child feed").time = root_time;
            root_time += 0.05;
            root(&mut app, Vec::new(), root_time);
        }
        assert!(
            feed.lock().expect("child feed").frames >= 1,
            "the secondary viewport never ran"
        );
        let at = child_row_point(&app, &ctx, "0001.txt");
        let press_time = root_time;
        {
            let mut slot = feed.lock().expect("child feed");
            slot.time = press_time;
            slot.events = vec![
                touch_at(egui::TouchPhase::Start, at),
                egui::Event::PointerMoved(at),
                primary_button(at, true),
            ];
        }
        root_time += 0.05;
        root(&mut app, Vec::new(), root_time);
        {
            let mut slot = feed.lock().expect("child feed");
            slot.time = press_time + 0.9;
            slot.events = vec![
                touch_at(egui::TouchPhase::Move, at),
                egui::Event::PointerMoved(at),
            ];
        }
        root_time += 0.05;
        root(&mut app, Vec::new(), root_time);
        assert!(
            !feed.lock().expect("child feed").has_delete,
            "the secondary window opened its menu at 0.9s"
        );
        assert_eq!(marked_window(&app, 1), Vec::<String>::new());
        {
            let mut slot = feed.lock().expect("child feed");
            slot.time = press_time + 2.2;
            slot.events = vec![
                touch_at(egui::TouchPhase::Move, at),
                egui::Event::PointerMoved(at),
            ];
        }
        root_time += 0.05;
        root(&mut app, Vec::new(), root_time);
        assert!(
            feed.lock().expect("child feed").has_delete,
            "the secondary window had no menu after 2s"
        );
        assert_eq!(marked_window(&app, 1), ["0001.txt"]);

        // Lift the child finger, then hold the root while the child uses a mouse.
        {
            let mut slot = feed.lock().expect("child feed");
            slot.time = press_time + 2.3;
            slot.events = vec![
                touch_at(egui::TouchPhase::End, at),
                primary_button(at, false),
                egui::Event::PointerGone,
            ];
        }
        let root_at = egui::pos2(4.0, 4.0);
        root(
            &mut app,
            vec![
                touch_at(egui::TouchPhase::Start, root_at),
                egui::Event::PointerMoved(root_at),
                primary_button(root_at, true),
            ],
            {
                root_time += 0.05;
                root_time
            },
        );
        let mouse_at = child_row_point(&app, &ctx, "0002.txt");
        let mouse_time = press_time + 2.4;
        {
            let mut slot = feed.lock().expect("child feed");
            slot.time = mouse_time;
            slot.events = vec![
                egui::Event::PointerMoved(mouse_at),
                primary_button(mouse_at, true),
            ];
        }
        root(
            &mut app,
            vec![
                touch_at(egui::TouchPhase::Move, root_at),
                egui::Event::PointerMoved(root_at),
            ],
            {
                root_time += 0.05;
                root_time
            },
        );
        {
            let mut slot = feed.lock().expect("child feed");
            slot.time = mouse_time + 0.9;
            slot.events = vec![
                egui::Event::PointerMoved(mouse_at),
                primary_button(mouse_at, false),
            ];
        }
        root(
            &mut app,
            vec![
                touch_at(egui::TouchPhase::Move, root_at),
                egui::Event::PointerMoved(root_at),
            ],
            {
                root_time += 0.05;
                root_time
            },
        );
        assert!(
            !feed.lock().expect("child feed").primary_clicked,
            "the secondary mouse inherited the root finger's 2s click"
        );
        assert_eq!(click_duration(&ctx), super::TOUCH_STILL_BEFORE_MENU);
    }
}

/// One pane keeps the active pane on 0, and copy or move never touches the
/// pane that is not on screen.
#[cfg(test)]
mod single_pane_copy_tests {
    use super::AiCommanderApp;
    use crate::config::{
        AppConfig, CustomMenuCommandType, CustomMenuEntry, PaneOrientation, ToolbarActionKind,
    };
    use crate::i18n::I18n;
    use eframe::egui;

    const SCREEN: egui::Vec2 = egui::vec2(1200.0, 800.0);

    fn app_in(panes: PaneOrientation) -> (tempfile::TempDir, AiCommanderApp) {
        let tmp = tempfile::tempdir().unwrap();
        let files = tmp.path().join("files");
        let hidden = tmp.path().join("hidden");
        std::fs::create_dir(&files).unwrap();
        std::fs::create_dir(&hidden).unwrap();
        std::fs::write(files.join("a.txt"), b"visible").unwrap();
        std::fs::write(hidden.join("secret.txt"), b"hidden").unwrap();
        let mut cfg = AppConfig::default();
        cfg.layout.pane_orientation = panes;
        cfg.layout.show_nav_sidebar = false;
        cfg.layout.show_preview_pane = false;
        cfg.layout.show_function_key_bar = false;
        cfg.layout.show_toolbar = true;
        cfg.theme.row_height = 30.0;
        cfg.ai.local_ai_auto_conflict_check = false;
        let mut app = AiCommanderApp::with_config(files, cfg);
        app.window_mgr.windows[0].panes[1]
            .active_tab_mut()
            .navigate_to(hidden, false);
        (tmp, app)
    }

    fn mark(app: &mut AiCommanderApp, pane: usize, name: &str) {
        let tab = app.window_mgr.windows[0].panes[pane].active_tab_mut();
        let index = tab
            .entries
            .iter()
            .position(|entry| entry.name == name)
            .unwrap_or_else(|| panic!("{name} is not in pane {pane}"));
        tab.selected_idx = index;
        tab.select_only(index);
    }

    fn keys(keys: &[egui::Key]) -> Vec<egui::Event> {
        keys.iter()
            .copied()
            .map(|key| egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            })
            .collect()
    }

    fn input(events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, SCREEN)),
            predicted_dt: 1.0 / 60.0,
            events,
            ..Default::default()
        }
    }

    /// One `frame()` with these keys pressed together.
    fn frame(app: &mut AiCommanderApp, ctx: &egui::Context, pressed: &[egui::Key]) {
        let _ = ctx.run(input(keys(pressed)), |ctx| app.frame(ctx));
    }

    /// Key handling only, so a later draw cannot put the pane back.
    fn shortcuts(app: &mut AiCommanderApp, ctx: &egui::Context, pressed: &[egui::Key]) {
        let _ = ctx.run(input(keys(pressed)), |ctx| {
            app.handle_keyboard_shortcuts(ctx, 0);
        });
    }

    fn warm(app: &mut AiCommanderApp, ctx: &egui::Context) {
        for _ in 0..3 {
            frame(app, ctx, &[]);
        }
    }

    fn tree(app: &mut AiCommanderApp, ctx: &egui::Context) -> egui::accesskit::TreeUpdate {
        ctx.enable_accesskit();
        ctx.run(input(Vec::new()), |ctx| app.frame(ctx))
            .platform_output
            .accesskit_update
            .expect("AccessKit is on")
    }

    fn buttons<'a>(
        update: &'a egui::accesskit::TreeUpdate,
        name: &str,
    ) -> Vec<&'a egui::accesskit::Node> {
        update
            .nodes
            .iter()
            .filter_map(|(_, node)| {
                if node.role() == egui::accesskit::Role::Button && node.name() == Some(name) {
                    Some(node)
                } else {
                    None
                }
            })
            .collect()
    }

    fn centers(update: &egui::accesskit::TreeUpdate, name: &str) -> Vec<egui::Pos2> {
        buttons(update, name)
            .into_iter()
            .filter_map(|node| {
                let bounds = node.bounds()?;
                Some(egui::pos2(
                    ((bounds.x0 + bounds.x1) / 2.0) as f32,
                    ((bounds.y0 + bounds.y1) / 2.0) as f32,
                ))
            })
            .collect()
    }

    fn click_at(app: &mut AiCommanderApp, ctx: &egui::Context, at: egui::Pos2) {
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let mut time = ctx.input(|input| input.time);
        for (step, event) in [egui::Event::PointerMoved(at), button(true), button(false)]
            .into_iter()
            .enumerate()
        {
            time += if step == 0 { 0.5 } else { 0.05 };
            let mut raw = input(vec![event]);
            raw.time = Some(time);
            let _ = ctx.run(raw, |ctx| app.frame(ctx));
        }
    }

    fn click_named(app: &mut AiCommanderApp, ctx: &egui::Context, name: &str) {
        let update = tree(app, ctx);
        let mut at = centers(&update, name);
        assert!(!at.is_empty(), "no button named {name}");
        at.sort_by(|left, right| left.x.total_cmp(&right.x));
        click_at(app, ctx, at[0]);
    }

    /// Clicks the first accessible node with this name, not only buttons.
    fn click_labeled(app: &mut AiCommanderApp, ctx: &egui::Context, name: &str) {
        let update = tree(app, ctx);
        let mut at: Vec<egui::Pos2> = update
            .nodes
            .iter()
            .filter_map(|(_, node)| {
                if node.name() != Some(name) {
                    return None;
                }
                let bounds = node.bounds()?;
                Some(egui::pos2(
                    ((bounds.x0 + bounds.x1) / 2.0) as f32,
                    ((bounds.y0 + bounds.y1) / 2.0) as f32,
                ))
            })
            .collect();
        assert!(!at.is_empty(), "no control named {name}");
        at.sort_by(|left, right| left.x.total_cmp(&right.x));
        click_at(app, ctx, at[0]);
    }

    /// Right-clicks the topmost button of this name. A tab and a breadcrumb can
    /// share the folder name; the tab bar is the one higher on the screen.
    fn right_click_top(app: &mut AiCommanderApp, ctx: &egui::Context, name: &str) {
        let update = tree(app, ctx);
        let mut at = centers(&update, name);
        assert!(!at.is_empty(), "no button named {name}");
        at.sort_by(|left, right| left.y.total_cmp(&right.y).then(left.x.total_cmp(&right.x)));
        let at = at[0];
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let mut time = ctx.input(|input| input.time);
        for (step, event) in [egui::Event::PointerMoved(at), button(true), button(false)]
            .into_iter()
            .enumerate()
        {
            time += if step == 0 { 0.5 } else { 0.05 };
            let mut raw = input(vec![event]);
            raw.time = Some(time);
            let _ = ctx.run(raw, |ctx| app.frame(ctx));
        }
    }

    fn right_click_row(app: &mut AiCommanderApp, ctx: &egui::Context, name: &str) {
        let update = tree(app, ctx);
        let at = centers(&update, name);
        assert_eq!(at.len(), 1, "row {name}");
        let at = at[0];
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let mut time = ctx.input(|input| input.time);
        for (step, event) in [egui::Event::PointerMoved(at), button(true), button(false)]
            .into_iter()
            .enumerate()
        {
            time += if step == 0 { 0.5 } else { 0.05 };
            let mut raw = input(vec![event]);
            raw.time = Some(time);
            let _ = ctx.run(raw, |ctx| app.frame(ctx));
        }
    }

    fn files_stay(tmp: &tempfile::TempDir) {
        let files = tmp.path().join("files");
        let hidden = tmp.path().join("hidden");
        assert!(
            files.join("a.txt").is_file(),
            "a.txt left the visible folder"
        );
        assert!(
            !files.join("secret.txt").exists(),
            "secret.txt was copied into the visible folder"
        );
        assert!(
            hidden.join("secret.txt").is_file(),
            "secret.txt left the hidden folder"
        );
        assert!(
            !hidden.join("a.txt").exists(),
            "a.txt was copied into the hidden folder"
        );
    }

    fn ready(panes: PaneOrientation) -> (tempfile::TempDir, AiCommanderApp, egui::Context) {
        let (tmp, mut app) = app_in(panes);
        let ctx = egui::Context::default();
        warm(&mut app, &ctx);
        mark(&mut app, 0, "a.txt");
        mark(&mut app, 1, "secret.txt");
        app.window_mgr.windows[0].active_pane = 0;
        (tmp, app, ctx)
    }

    /// `2` and `5` are outside `0..=1`. The expected numbers are written out,
    /// not taken from `min`.
    #[test]
    fn clamp_active_pane_pins_two_and_five_and_a_drawn_frame() {
        let (_tmp, mut app) = app_in(PaneOrientation::HorizontalDual);
        let win = &mut app.window_mgr.windows[0];
        win.active_pane = 2;
        win.clamp_active_pane(false);
        assert_eq!(win.active_pane, 1);
        win.active_pane = 5;
        win.clamp_active_pane(false);
        assert_eq!(win.active_pane, 1);
        win.active_pane = 2;
        win.clamp_active_pane(true);
        assert_eq!(win.active_pane, 0);
        win.active_pane = 5;
        win.clamp_active_pane(true);
        assert_eq!(win.active_pane, 0);

        let ctx = egui::Context::default();
        app.config.layout.pane_orientation = PaneOrientation::HorizontalDual;
        app.window_mgr.windows[0].active_pane = 2;
        frame(&mut app, &ctx, &[]);
        assert_eq!(app.window_mgr.windows[0].active_pane, 1);
        app.window_mgr.windows[0].active_pane = 5;
        frame(&mut app, &ctx, &[]);
        assert_eq!(app.window_mgr.windows[0].active_pane, 1);

        app.config.layout.pane_orientation = PaneOrientation::SinglePane;
        app.window_mgr.windows[0].active_pane = 2;
        frame(&mut app, &ctx, &[]);
        assert_eq!(app.window_mgr.windows[0].active_pane, 0);
        app.window_mgr.windows[0].active_pane = 5;
        frame(&mut app, &ctx, &[]);
        assert_eq!(app.window_mgr.windows[0].active_pane, 0);
    }

    /// Tab, ←, and → in one pane. The active pane is read twice: at the end of
    /// the key chain, and again after the clamp that runs before F5/F6. Both
    /// reads happen before the draw. A focused search field eats Tab, so that
    /// frame never reaches the key chain.
    #[test]
    fn one_pane_switch_keys_are_read_before_the_draw_clamp() {
        let (tmp, mut app, ctx) = ready(PaneOrientation::SinglePane);
        ctx.memory_mut(|mem| mem.stop_text_input());
        assert!(
            !ctx.wants_keyboard_input(),
            "a text field already has the key"
        );

        for key in [egui::Key::Tab, egui::Key::ArrowRight, egui::Key::ArrowLeft] {
            app.window_mgr.windows[0].active_pane = 0;
            shortcuts(&mut app, &ctx, &[key]);
            assert_eq!(
                app.pane_right_after_keys,
                Some(0),
                "{key:?} changed the pane before the clamp"
            );
            assert_eq!(
                app.pane_after_key_clamp,
                Some(0),
                "{key:?} was not clamped after the keys"
            );
            assert!(
                !ctx.wants_keyboard_input(),
                "{key:?} left a text field focused"
            );
        }

        app.window_mgr.windows[0].active_pane = 0;
        frame(&mut app, &ctx, &[egui::Key::Tab, egui::Key::F5]);
        assert_eq!(
            app.pane_right_after_keys,
            Some(0),
            "Tab+F5 changed the pane"
        );
        assert_eq!(app.pane_after_key_clamp, Some(0), "Tab+F5 was not clamped");
        files_stay(&tmp);

        ctx.memory_mut(|mem| mem.stop_text_input());
        app.window_mgr.windows[0].active_pane = 0;
        frame(&mut app, &ctx, &[egui::Key::ArrowRight, egui::Key::F6]);
        assert_eq!(
            app.pane_right_after_keys,
            Some(0),
            "ArrowRight+F6 changed the pane"
        );
        assert_eq!(
            app.pane_after_key_clamp,
            Some(0),
            "ArrowRight+F6 was not clamped"
        );
        files_stay(&tmp);

        // The same clamp, when the hidden pane is already active.
        app.window_mgr.windows[0].active_pane = 1;
        app.reclamp_after_keys(0);
        assert_eq!(
            app.window_mgr.windows[0].active_pane, 0,
            "reclamp left the hidden pane active"
        );
        assert_eq!(app.pane_after_key_clamp, Some(0));

        let i18n = I18n::new(app.config.language);
        let search = i18n.search_in_folder();
        click_labeled(&mut app, &ctx, search);
        assert!(
            ctx.wants_keyboard_input(),
            "the search field did not take the key"
        );
        // The click's frame left the field focused. Tab in the next frame is
        // eaten before the pane keys. A key-only pass is separate: ending a
        // frame without drawing the field drops the focus.
        app.window_mgr.windows[0].active_pane = 0;
        frame(&mut app, &ctx, &[egui::Key::Tab]);
        assert!(
            app.pane_right_after_keys.is_none(),
            "a focused frame still handled Tab"
        );
        assert_eq!(app.window_mgr.windows[0].active_pane, 0);
        click_labeled(&mut app, &ctx, search);
        assert!(
            ctx.wants_keyboard_input(),
            "the search field did not take the key again"
        );
        shortcuts(&mut app, &ctx, &[egui::Key::Tab]);
        assert!(
            app.pane_right_after_keys.is_none(),
            "a focused search field still handled Tab"
        );
        assert!(
            app.pane_after_key_clamp.is_none(),
            "a focused search field still clamped after keys"
        );
        files_stay(&tmp);
    }

    /// The clamp before the panes are drawn. A focused search field makes the
    /// key path return first, so only this call puts the pane back.
    #[test]
    fn one_pane_draw_clamp_runs_while_search_has_focus() {
        let (_tmp, mut app, ctx) = ready(PaneOrientation::SinglePane);
        let search = I18n::new(app.config.language).search_in_folder();
        click_labeled(&mut app, &ctx, search);
        assert!(
            ctx.wants_keyboard_input(),
            "the search field did not take the key"
        );
        app.window_mgr.windows[0].active_pane = 1;
        frame(&mut app, &ctx, &[]);
        assert!(ctx.wants_keyboard_input(), "the search field lost the key");
        assert!(
            app.pane_after_key_clamp.is_none(),
            "the key clamp ran while search had focus"
        );
        assert_eq!(
            app.window_mgr.windows[0].active_pane, 0,
            "the draw clamp left the hidden pane active"
        );
    }

    /// F5, F6, and a direct copy or move leave both folders as they were.
    #[test]
    fn one_pane_f5_and_f6_do_not_move_a_file() {
        let (tmp, mut app, ctx) = ready(PaneOrientation::SinglePane);
        frame(&mut app, &ctx, &[egui::Key::F5]);
        assert!(!app.key_asked_copy, "F5 asked to copy in one pane");
        files_stay(&tmp);
        frame(&mut app, &ctx, &[egui::Key::F6]);
        assert!(!app.key_asked_move, "F6 asked to move in one pane");
        files_stay(&tmp);
        app.perform_copy_or_move(0, false);
        files_stay(&tmp);
        app.perform_copy_or_move(0, true);
        files_stay(&tmp);
        assert!(app.window_mgr.windows[0].target_pane(true).is_none());
        assert!(app.window_mgr.windows[0].target_pane(false).is_some());
    }

    /// Clipboard copy, cut, and paste stay. Copy and move to the other tab are off.
    #[test]
    fn one_pane_edit_menu_leaves_the_other_tab_off() {
        let (tmp, mut app, ctx) = ready(PaneOrientation::SinglePane);
        let i18n = I18n::new(app.config.language);
        let menu = i18n.pick(["편집", "Edit", "編集", "编辑", "Editar", "Bearbeiten"]);
        click_named(&mut app, &ctx, menu);
        let update = tree(&mut app, &ctx);
        for name in [i18n.menu_copy(), i18n.menu_cut(), i18n.menu_paste()] {
            let found = buttons(&update, name);
            assert_eq!(found.len(), 1, "edit menu {name}");
            assert!(!found[0].is_disabled(), "edit menu {name} is off");
        }
        let copy_tab = i18n.menu_copy_to_other_tab();
        let move_tab = i18n.menu_move_to_other_tab();
        for name in [copy_tab, move_tab] {
            let found = buttons(&update, name);
            assert_eq!(found.len(), 1, "edit menu {name}");
            assert!(found[0].is_disabled(), "edit menu {name} is still enabled");
        }
        click_named(&mut app, &ctx, copy_tab);
        files_stay(&tmp);
        frame(&mut app, &ctx, &[egui::Key::Escape]);
        click_named(&mut app, &ctx, menu);
        click_named(&mut app, &ctx, move_tab);
        files_stay(&tmp);
    }

    /// Clipboard copy stays. Move, which needs the other pane, stays off.
    #[test]
    fn one_pane_toolbar_move_stays_off_and_copy_does_not_move_a_file() {
        let (tmp, mut app, ctx) = ready(PaneOrientation::SinglePane);
        let i18n = I18n::new(app.config.language);
        let copy = ToolbarActionKind::Copy.name(&i18n);
        let mov = ToolbarActionKind::Move.name(&i18n);
        let update = tree(&mut app, &ctx);
        let copy_buttons = buttons(&update, copy);
        assert_eq!(copy_buttons.len(), 1, "toolbar {copy}");
        assert!(!copy_buttons[0].is_disabled(), "toolbar copy is off");
        let move_buttons = buttons(&update, mov);
        assert_eq!(move_buttons.len(), 1, "toolbar {mov}");
        assert!(
            move_buttons[0].is_disabled(),
            "toolbar move is still enabled"
        );
        click_named(&mut app, &ctx, copy);
        files_stay(&tmp);
        click_named(&mut app, &ctx, mov);
        files_stay(&tmp);
    }

    /// The right-click menu keeps clipboard paste and hides the other tab.
    #[test]
    fn one_pane_right_click_has_no_other_tab_copy_or_move() {
        let (tmp, mut app, ctx) = ready(PaneOrientation::SinglePane);
        right_click_row(&mut app, &ctx, "a.txt");
        let update = tree(&mut app, &ctx);
        let i18n = I18n::new(app.config.language);
        assert_eq!(buttons(&update, i18n.menu_copy()).len(), 1);
        assert_eq!(buttons(&update, i18n.menu_paste()).len(), 1);
        assert!(
            buttons(&update, i18n.menu_copy_to_other_tab()).is_empty(),
            "right-click still offers copy to the other tab"
        );
        assert!(
            buttons(&update, i18n.menu_move_to_other_tab()).is_empty(),
            "right-click still offers move to the other tab"
        );
        files_stay(&tmp);
    }

    /// F6 is cut. One pane does not count it as the other-pane copy or move,
    /// and the function-key cut button is absent even when that bar is on.
    /// Two panes still show the button, so an empty tree does not pass.
    #[test]
    fn one_pane_does_not_count_cut() {
        let (tmp, mut app, ctx) = ready(PaneOrientation::SinglePane);
        let calls = super::copy_or_move_calls();
        frame(&mut app, &ctx, &[egui::Key::F6]);
        assert_eq!(
            super::copy_or_move_calls(),
            calls,
            "F6 cut was counted as an other-pane copy or move"
        );
        assert!(!app.key_asked_copy, "F6 cut asked to copy");
        assert!(!app.key_asked_move, "F6 cut asked to move");
        files_stay(&tmp);
        app.config.layout.show_function_key_bar = true;
        let i18n = I18n::new(app.config.language);
        let update = tree(&mut app, &ctx);
        assert!(
            buttons(&update, i18n.fn_f6_cut()).is_empty(),
            "one pane counted the cut key"
        );

        let (_dual_tmp, mut dual, dual_ctx) = ready(PaneOrientation::HorizontalDual);
        dual.config.layout.show_function_key_bar = true;
        let update = tree(&mut dual, &dual_ctx);
        let i18n = I18n::new(dual.config.language);
        assert_eq!(
            buttons(&update, i18n.fn_f6_cut()).len(),
            1,
            "two panes hid the cut key"
        );
    }

    /// The key handler does not enter the other-pane copy while one pane is on screen.
    #[test]
    fn one_pane_ctrl_f5_does_not_enter_the_other_pane_copy() {
        let (tmp, mut app, ctx) = ready(PaneOrientation::SinglePane);
        let calls = super::copy_or_move_calls();
        frame_mods(&mut app, &ctx, egui::Key::F5, ctrl_key());
        assert_eq!(
            super::copy_or_move_calls(),
            calls,
            "Ctrl+F5 entered the other-pane copy"
        );
        frame_mods(&mut app, &ctx, egui::Key::F6, ctrl_key());
        assert_eq!(super::copy_or_move_calls(), calls);
        assert_eq!(app.window_mgr.windows[0].active_pane, 0);
        files_stay(&tmp);
        assert!(crate::file_clipboard::files().unwrap().is_none());
    }

    /// `target_pane(true)` is not a destination, even when the copy is called.
    #[test]
    fn one_pane_target_pane_is_not_a_copy_destination() {
        let (tmp, mut app, _ctx) = ready(PaneOrientation::SinglePane);
        let win = &app.window_mgr.windows[0];
        assert!(win.target_pane(true).is_none());
        assert!(win.target_pane(false).is_some());
        let calls = super::copy_or_move_calls();
        app.perform_copy_or_move(0, false);
        assert_eq!(super::copy_or_move_calls(), calls + 1);
        files_stay(&tmp);
        app.perform_copy_or_move(0, true);
        files_stay(&tmp);
    }

    /// One pane does not name an opposite folder. The new window uses the folder
    /// on screen. Two panes still name the other pane. The hidden folder is not
    /// passed as a target. `target_dir` stays `None`.
    #[test]
    fn one_pane_ai_target_is_none() {
        let (tmp, mut app, _ctx) = ready(PaneOrientation::SinglePane);
        let visible = app.window_mgr.windows[0].panes[0]
            .active_tab()
            .current_dir
            .clone();
        let hidden = app.window_mgr.windows[0].panes[1]
            .active_tab()
            .current_dir
            .clone();
        assert_ne!(visible, hidden);
        app.window_mgr.windows[0].active_pane = 1;
        assert!(
            app.target_dir(0).is_none(),
            "one pane named a folder: {:?}",
            app.target_dir(0)
        );
        let script = script_for(&app, &visible);
        assert!(
            script.contains(&visible.display().to_string()),
            "the script did not name the visible folder: {script}"
        );
        assert!(
            !script.contains(&hidden.display().to_string()),
            "the script named the hidden folder: {script}"
        );
        assert!(
            !script.contains("$TargetPaneDir"),
            "one pane still names a target folder: {script}"
        );
        let plan = crate::ai_agent::ScriptPayload::new(
            crate::ai_agent::Ask::Plan,
            "hello",
            &visible,
            app.target_dir(0).as_deref(),
            &[],
        )
        .system;
        assert!(!plan.contains(&hidden.display().to_string()), "{plan}");
        assert!(!plan.contains("Opposite"), "{plan}");
        app.window_mgr.windows[0].active_pane = 0;
        let spawned = app.open_window(0, None);
        let win = app
            .window_mgr
            .windows
            .iter()
            .find(|win| win.window_id == spawned)
            .unwrap();
        assert_eq!(win.panes[0].active_tab().current_dir, visible);
        assert_eq!(win.panes[1].active_tab().current_dir, visible);

        app.config.layout.pane_orientation = PaneOrientation::HorizontalDual;
        app.window_mgr.windows[0].active_pane = 0;
        assert_eq!(app.target_dir(0).as_deref(), Some(hidden.as_path()));
        let other = script_for(&app, &visible);
        assert!(
            other.contains(&hidden.display().to_string()),
            "two panes dropped the other folder: {other}"
        );
        assert!(
            other.contains("$TargetPaneDir"),
            "two panes dropped the target folder: {other}"
        );
        app.window_mgr.windows[0].active_pane = 1;
        assert_eq!(app.target_dir(0).as_deref(), Some(visible.as_path()));
        let _ = tmp;
    }

    fn script_for(app: &AiCommanderApp, active: &std::path::Path) -> String {
        let mut agent = crate::ai_agent::LargeAiAgent::default();
        agent.prompt_input = "hello there".to_string();
        let target = app.target_dir(0);
        agent.request_script_generation(&app.config.ai, active, target.as_deref(), &[], &[], true);
        agent.pending_review.unwrap().script_code
    }

    fn ctrl_key() -> egui::Modifiers {
        egui::Modifiers {
            alt: false,
            ctrl: true,
            shift: false,
            mac_cmd: false,
            command: false,
        }
    }

    fn frame_mods(
        app: &mut AiCommanderApp,
        ctx: &egui::Context,
        key: egui::Key,
        modifiers: egui::Modifiers,
    ) {
        let mut raw = input(vec![egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }]);
        raw.modifiers = modifiers;
        let _ = ctx.run(raw, |ctx| app.frame(ctx));
    }

    /// A queued right-click copy, aimed at the hidden pane, does not run.
    #[test]
    fn one_pane_queued_copy_does_not_move_a_file_or_the_active_pane() {
        let (tmp, mut app, _ctx) = ready(PaneOrientation::SinglePane);
        let sources = vec![tmp.path().join("files").join("a.txt")];
        app.apply_opposite_copy(0, 1, sources.clone(), false);
        assert_eq!(
            app.window_mgr.windows[0].active_pane, 0,
            "queued copy activated the hidden pane"
        );
        files_stay(&tmp);
        app.apply_opposite_copy(0, 1, sources, true);
        assert_eq!(
            app.window_mgr.windows[0].active_pane, 0,
            "queued move activated the hidden pane"
        );
        files_stay(&tmp);
    }

    /// A custom menu and toolbar Copy or Move stay off. Another custom command stays on.
    #[test]
    fn one_pane_custom_copy_and_move_stay_off() {
        let (tmp, mut app, ctx) = ready(PaneOrientation::SinglePane);
        let copy = custom_entry("옆칸으로복사", ToolbarActionKind::Copy);
        let mov = custom_entry("옆칸으로이동", ToolbarActionKind::Move);
        let other = custom_entry("그냥새폴더", ToolbarActionKind::NewFolder);
        app.config.menubar.custom_entries.extend([copy, mov, other]);
        for name in ["옆칸으로복사", "옆칸으로이동"] {
            let update = tree(&mut app, &ctx);
            let found = buttons(&update, name);
            assert_eq!(found.len(), 2, "{name} on the menu bar and the toolbar");
            assert!(
                found.iter().all(|node| node.is_disabled()),
                "{name} is still enabled"
            );
            click_named(&mut app, &ctx, name);
            files_stay(&tmp);
        }
        let update = tree(&mut app, &ctx);
        let found = buttons(&update, "그냥새폴더");
        assert_eq!(found.len(), 2, "그냥새폴더");
        assert!(
            found.iter().all(|node| !node.is_disabled()),
            "a custom command that is not copy or move was turned off"
        );

        app.config.layout.pane_orientation = PaneOrientation::HorizontalDual;
        let update = tree(&mut app, &ctx);
        let found = buttons(&update, "옆칸으로복사");
        assert_eq!(found.len(), 2, "옆칸으로복사 in two panes");
        assert!(
            found.iter().all(|node| !node.is_disabled()),
            "two panes still disable custom copy"
        );
    }

    /// One pane does not move a tab onto the hidden pane. A following Quick Look
    /// key must not change the hidden pane's cursor.
    #[test]
    fn one_pane_tab_move_and_quick_look_stay_on_the_visible_pane() {
        let (_tmp, mut app, ctx) = ready(PaneOrientation::SinglePane);
        // A drawn frame already stored the flag. Clear it so this call has to
        // set it again before it decides whether the tab can move.
        app.window_mgr.windows[0].single_pane = false;
        app.move_tab_to_other_pane(0, 0, 0);
        assert_eq!(
            app.window_mgr.windows[0].panes[0].tabs.len(),
            1,
            "the tab left the visible pane"
        );
        assert_eq!(
            app.window_mgr.windows[0].panes[1].tabs.len(),
            1,
            "the tab moved onto the hidden pane"
        );
        assert_eq!(
            app.window_mgr.windows[0].active_pane, 0,
            "moving a tab left the hidden pane active"
        );

        let hidden_before = app.window_mgr.windows[0].panes[1].active_tab().selected_idx;
        assert!(
            hidden_before > 0,
            "the hidden cursor is already on the first row"
        );
        app.window_mgr.windows[0].single_pane = false;
        app.window_mgr.windows[0].active_pane = 1;
        app.preview.open = true;
        app.preview.opener = Some(app.window_mgr.windows[0].window_id);
        app.preview.pending_cursor_delta = -1;
        app.apply_quick_look_cursor(&ctx);
        assert_eq!(
            app.window_mgr.windows[0].active_pane, 0,
            "quick look left the hidden pane active"
        );
        assert_eq!(
            app.window_mgr.windows[0].panes[1].active_tab().selected_idx,
            hidden_before,
            "quick look moved the hidden pane"
        );
    }

    /// The tools menu, a custom button, and the toolbar do not offer folder sync
    /// or file compare in one pane. Two panes still do.
    #[test]
    fn one_pane_tools_do_not_offer_folder_sync_or_file_compare() {
        let (_tmp, mut app, ctx) = ready(PaneOrientation::SinglePane);
        let i18n = I18n::new(app.config.language);
        let menu = i18n.pick([
            "도구",
            "Tools",
            "ツール",
            "工具",
            "Herramientas",
            "Werkzeuge",
        ]);
        let sync = i18n.pick([
            "좌/우 폴더 비교 및 동기화",
            "Compare & Sync Directories",
            "フォルダーの比較と同期",
            "比较并同步文件夹",
            "Comparar y sincronizar carpetas",
            "Ordner vergleichen und synchronisieren",
        ]);
        let compare = i18n.pick([
            "좌/우 파일 상세 비교 (SHA-256 & Diff)",
            "Compare Left & Right File (Diff)",
            "左右のファイルを比較 (Diff)",
            "比较左右文件 (Diff)",
            "Comparar archivo izquierdo y derecho (Diff)",
            "Linke und rechte Datei vergleichen (Diff)",
        ]);
        click_named(&mut app, &ctx, menu);
        let update = tree(&mut app, &ctx);
        for name in [sync, compare] {
            let found = buttons(&update, name);
            assert_eq!(found.len(), 1, "tools menu {name}");
            assert!(found[0].is_disabled(), "{name} is still enabled");
        }

        let custom_sync = custom_entry("폴더동기화", ToolbarActionKind::DirectorySync);
        let custom_compare = custom_entry("파일비교", ToolbarActionKind::FileCompare);
        app.config
            .menubar
            .custom_entries
            .extend([custom_sync, custom_compare]);
        for item in &mut app.config.menubar.toolbar_items {
            if matches!(
                item.action,
                ToolbarActionKind::DirectorySync | ToolbarActionKind::FileCompare
            ) {
                item.visible = true;
            }
        }
        frame(&mut app, &ctx, &[egui::Key::Escape]);
        for name in ["폴더동기화", "파일비교"] {
            let update = tree(&mut app, &ctx);
            let found = buttons(&update, name);
            assert_eq!(found.len(), 2, "{name} on the menu bar and the toolbar");
            assert!(
                found.iter().all(|node| node.is_disabled()),
                "{name} is still enabled"
            );
        }
        for action in [
            ToolbarActionKind::DirectorySync,
            ToolbarActionKind::FileCompare,
        ] {
            let name = action.name(&i18n);
            let update = tree(&mut app, &ctx);
            let found = buttons(&update, name);
            assert_eq!(found.len(), 1, "toolbar {name}");
            assert!(found[0].is_disabled(), "toolbar {name} is still enabled");
        }

        app.config.layout.pane_orientation = PaneOrientation::HorizontalDual;
        click_named(&mut app, &ctx, menu);
        let update = tree(&mut app, &ctx);
        for name in [sync, compare] {
            let found = buttons(&update, name);
            assert_eq!(found.len(), 1, "two panes {name}");
            assert!(!found[0].is_disabled(), "two panes still disable {name}");
        }
    }

    /// Opening sync or compare, and running an already-open sync, does not copy
    /// into the folder that is not on screen. Two panes still open the dialog.
    #[test]
    fn one_pane_folder_sync_does_not_copy_into_the_hidden_folder() {
        let (tmp, mut app, ctx) = ready(PaneOrientation::SinglePane);
        let files = tmp.path().join("files");
        let hidden = tmp.path().join("hidden");
        app.execute_toolbar_action(ToolbarActionKind::DirectorySync, &ctx, 0);
        assert!(
            matches!(app.modal, super::ModalDialog::None),
            "sync dialog opened in one pane"
        );
        app.execute_toolbar_action(ToolbarActionKind::FileCompare, &ctx, 0);
        assert!(
            matches!(app.modal, super::ModalDialog::None),
            "file compare opened in one pane"
        );
        app.modal = super::ModalDialog::DirectorySyncView {
            left_dir: files.clone(),
            right_dir: hidden.clone(),
            entries: vec![crate::fs_engine::DirSyncEntry {
                file_name: "a.txt".to_string(),
                left_path: Some(files.join("a.txt")),
                right_path: None,
                left_size: 7,
                right_size: 0,
                status: crate::fs_engine::SyncStatus::OnlyInLeft,
                selected_for_sync: true,
            }],
        };
        assert!(!app.sync_open_directories(), "one pane ran the folder sync");
        files_stay(&tmp);
        assert!(
            matches!(app.modal, super::ModalDialog::None),
            "one pane left the sync dialog open"
        );

        app.modal = super::ModalDialog::DirectorySyncView {
            left_dir: files.clone(),
            right_dir: hidden.clone(),
            entries: Vec::new(),
        };
        frame(&mut app, &ctx, &[]);
        assert!(
            matches!(app.modal, super::ModalDialog::None),
            "the sync dialog stayed open in one pane"
        );
        app.modal = super::ModalDialog::FileCompareView {
            result: crate::fs_engine::FileCompareResult {
                left_path: files.join("a.txt"),
                right_path: hidden.join("secret.txt"),
                identical: false,
                left_size: 7,
                right_size: 6,
                left_sha256: String::new(),
                right_sha256: String::new(),
                diff_lines: Vec::new(),
            },
        };
        frame(&mut app, &ctx, &[]);
        assert!(
            matches!(app.modal, super::ModalDialog::None),
            "the file compare dialog stayed open in one pane"
        );
        files_stay(&tmp);

        app.config.layout.pane_orientation = PaneOrientation::HorizontalDual;
        app.execute_toolbar_action(ToolbarActionKind::DirectorySync, &ctx, 0);
        assert!(
            matches!(app.modal, super::ModalDialog::DirectorySyncView { .. }),
            "two panes did not open folder sync"
        );
        app.modal = super::ModalDialog::None;
        files_stay(&tmp);
    }

    /// The tab menu does not offer a move to the other pane, and a direct move
    /// stays on the visible pane. Two panes still offer it and still move.
    #[test]
    fn one_pane_does_not_move_a_tab_to_the_hidden_pane() {
        let (_tmp, mut app, ctx) = ready(PaneOrientation::SinglePane);
        let i18n = I18n::new(app.config.language);
        let title = app.window_mgr.windows[0].panes[0].active_tab().title();
        let item = i18n.move_tab_other_pane();
        right_click_top(&mut app, &ctx, &title);
        let update = tree(&mut app, &ctx);
        assert!(
            buttons(&update, item).is_empty(),
            "the other-pane tab item is still there"
        );

        app.window_mgr.windows[0].single_pane = true;
        let moved = app.window_mgr.move_tab_between_panes(0, 0, 0, 1, false);
        assert!(!moved, "the tab moved onto the hidden pane");
        assert_eq!(
            app.window_mgr.windows[0].panes[0].tabs.len(),
            1,
            "the tab left the visible pane"
        );
        assert_eq!(
            app.window_mgr.windows[0].panes[1].tabs.len(),
            1,
            "the tab moved onto the hidden pane"
        );

        app.config.layout.pane_orientation = PaneOrientation::HorizontalDual;
        app.window_mgr.windows[0].single_pane = false;
        right_click_top(&mut app, &ctx, &title);
        let update = tree(&mut app, &ctx);
        assert_eq!(
            buttons(&update, item).len(),
            1,
            "two panes hid the other-pane tab item"
        );
        app.move_tab_to_other_pane(0, 0, 0);
        assert_eq!(
            app.window_mgr.windows[0].panes[1].tabs.len(),
            2,
            "two panes did not move the tab"
        );
    }

    /// Names drawn while the AI panel is open. The preview is one of them.
    fn panel_text(app: &mut AiCommanderApp, ctx: &egui::Context) -> String {
        app.ai_panel_open = true;
        tree(app, ctx)
            .nodes
            .iter()
            .filter_map(|(_, node)| node.name().map(|name| name.to_string()))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// A new window, the AI prompt, and the script target use only the folder
    /// on screen. Two panes still pass the other folder.
    #[test]
    fn one_pane_does_not_hand_the_hidden_folder_onward() {
        let (tmp, mut app, ctx) = ready(PaneOrientation::SinglePane);
        let hidden = app.window_mgr.windows[0].panes[1]
            .active_tab()
            .current_dir
            .clone();
        let visible = app.active_dir(0);
        let hidden_text = hidden.display().to_string();
        assert_ne!(hidden, visible);
        assert!(
            app.target_dir(0).is_none(),
            "one pane still names the hidden folder"
        );

        let opened = app.open_window(0, None);
        let new_win = &app.window_mgr.windows[opened];
        for pane in &new_win.panes {
            assert_ne!(
                pane.active_tab().current_dir,
                hidden,
                "the new window got the hidden folder"
            );
            assert_eq!(
                pane.active_tab().current_dir,
                visible,
                "the new window did not use the visible folder"
            );
        }

        let script = crate::ai_agent::ScriptPayload::new(
            crate::ai_agent::Ask::Script,
            "p",
            &visible,
            app.target_dir(0).as_deref(),
            &[],
        )
        .system;
        assert!(
            !script.contains(&hidden_text),
            "the AI prompt names the hidden folder"
        );
        assert!(
            !script.contains("Opposite"),
            "the AI prompt mentions the opposite folder"
        );
        let plan = crate::ai_agent::ScriptPayload::new(
            crate::ai_agent::Ask::Plan,
            "p",
            &visible,
            app.target_dir(0).as_deref(),
            &[],
        )
        .system;
        assert!(
            !plan.contains(&hidden_text),
            "the AI plan names the hidden folder"
        );
        assert!(
            !plan.contains("Opposite"),
            "the AI plan mentions the opposite folder"
        );
        let (_, code) = crate::ai_agent::synthesize_local_agent_script(
            "안녕",
            &visible,
            app.target_dir(0).as_deref(),
            &[],
            &[],
            true,
        );
        assert!(
            !code.contains(&hidden_text),
            "the script names the hidden folder"
        );
        assert!(
            !code.contains("$TargetPaneDir"),
            "the script still names a target folder"
        );

        // The strings above are built by the test. The panel is the path that
        // actually sends them: `render_ai_panel` passes `target_dir` in.
        let id = app
            .config
            .ai
            .add_connection(crate::config::ConnectionPreset::Ollama);
        app.config.ai.set_route(
            crate::ai_connection::AiFeature::Script,
            crate::config::FeatureRoute::External(id.clone()),
        );
        app.large_ai.prompt_input = "정리해 줘".to_string();
        app.ai_panel_open = true;
        let preview = I18n::new(app.config.language).ai_preview_sent();
        click_labeled(&mut app, &ctx, preview);
        let plan_text = panel_text(&mut app, &ctx);
        assert!(
            plan_text.contains("Working folder:"),
            "the open AI panel did not show the plan"
        );
        assert!(
            !plan_text.contains(&hidden_text),
            "the open AI panel names the hidden folder"
        );
        assert!(
            !plan_text.contains("Opposite"),
            "the open AI panel mentions the opposite folder"
        );
        app.config.ai.script_execution_experimental = true;
        let script_text = panel_text(&mut app, &ctx);
        assert!(
            script_text.contains("Active Pane Directory:"),
            "the open AI panel did not show the script prompt"
        );
        assert!(
            !script_text.contains(&hidden_text),
            "the open AI panel script names the hidden folder"
        );
        assert!(
            !script_text.contains("Opposite"),
            "the open AI panel script mentions the opposite folder"
        );
        app.config.ai.script_execution_experimental = false;
        app.config.ai.set_route(
            crate::ai_connection::AiFeature::Script,
            crate::config::FeatureRoute::Off,
        );
        app.large_ai.prompt_input = "안녕".to_string();
        app.large_ai.pending_review = None;
        let generate = I18n::new(app.config.language).ai_generate_script_btn();
        click_named(&mut app, &ctx, generate);
        let template = app
            .large_ai
            .pending_review
            .as_ref()
            .expect("the open AI panel did not write a rule template")
            .script_code
            .clone();
        assert!(
            template.contains("$ActiveDir"),
            "the open AI panel did not write a rule template"
        );
        assert!(
            !template.contains(&hidden_text),
            "the open AI panel template names the hidden folder"
        );
        assert!(
            !template.contains("$TargetPaneDir"),
            "the open AI panel template names a target folder"
        );

        app.config.layout.pane_orientation = PaneOrientation::HorizontalDual;
        assert_eq!(
            app.target_dir(0).as_deref(),
            Some(hidden.as_path()),
            "two panes did not name the other folder"
        );
        let script = crate::ai_agent::ScriptPayload::new(
            crate::ai_agent::Ask::Script,
            "p",
            &visible,
            app.target_dir(0).as_deref(),
            &[],
        )
        .system;
        assert!(
            script.contains(&hidden_text),
            "two panes left the other folder out of the AI prompt"
        );
        assert!(
            script.contains("Opposite Target Pane Directory"),
            "two panes left the opposite folder out of the AI prompt"
        );
        // The script strings above are built here. The plan is what the open
        // panel draws: `render_ai_panel` passes `target_dir` into that preview.
        app.config.ai.set_route(
            crate::ai_connection::AiFeature::Script,
            crate::config::FeatureRoute::External(id),
        );
        app.config.ai.script_execution_experimental = false;
        app.large_ai.prompt_input = "정리해 줘".to_string();
        let two_pane = panel_text(&mut app, &ctx);
        assert!(
            two_pane.contains("Working folder:"),
            "the open AI panel did not show the two-pane plan"
        );
        // The other pane's tab also names its folder, so the path is read on
        // the preview line, not anywhere in the window.
        let plan_line = two_pane
            .lines()
            .find(|line| line.contains("Opposite pane folder"))
            .unwrap_or("");
        assert!(
            plan_line.contains(&hidden_text),
            "the open AI panel left the other folder out of the plan"
        );
        assert!(
            two_pane.contains("Opposite pane folder"),
            "the open AI panel left the opposite folder out of the plan"
        );
        let (_, code) = crate::ai_agent::synthesize_local_agent_script(
            "안녕",
            &visible,
            app.target_dir(0).as_deref(),
            &[],
            &[],
            true,
        );
        assert!(
            code.contains(&hidden_text),
            "two panes left the other folder out of the script"
        );
        assert!(
            code.contains("$TargetPaneDir"),
            "two panes left the target folder out of the script"
        );
        let opened = app.open_window(0, None);
        assert_eq!(
            app.window_mgr.windows[opened].panes[1]
                .active_tab()
                .current_dir,
            hidden,
            "two panes did not give the new window the other folder"
        );
        let _ = tmp;
    }

    fn custom_entry(label: &str, action: ToolbarActionKind) -> CustomMenuEntry {
        CustomMenuEntry {
            id: label.to_string(),
            label: label.to_string(),
            tooltip: String::new(),
            show_in_menubar: true,
            show_in_toolbar: true,
            command: CustomMenuCommandType::BuiltInAction(action),
        }
    }
}

#[cfg(test)]
mod organize_window_pin_tests {
    use super::AiCommanderApp;
    use crate::config::{AppConfig, PaneOrientation, ToolbarActionKind};
    use eframe::egui;
    use std::path::{Path, PathBuf};

    struct Folders {
        tmp: tempfile::TempDir,
        root: PathBuf,
        a: PathBuf,
        b: PathBuf,
    }

    fn folders() -> Folders {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("root");
        let a = tmp.path().join("folder-a");
        let b = tmp.path().join("folder-b");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        std::fs::write(root.join("root.txt"), b"root").unwrap();
        std::fs::write(a.join("a.txt"), b"a").unwrap();
        std::fs::write(b.join("b.txt"), b"b").unwrap();
        Folders { tmp, root, a, b }
    }

    /// Two panes, so the child can show folder A and folder B.
    fn dual(folders: &Folders) -> AiCommanderApp {
        let mut config = AppConfig::default();
        config.layout.pane_orientation = PaneOrientation::HorizontalDual;
        let mut app = AiCommanderApp::with_config(folders.root.clone(), config);
        let child = app.open_window(0, Some(folders.a.clone()));
        assert_eq!(child, 1);
        {
            let win = &mut app.window_mgr.windows[child];
            win.single_pane = false;
            win.active_pane = 0;
            win.panes[1]
                .active_tab_mut()
                .navigate_to(folders.b.clone(), false);
        }
        app
    }

    fn run(app: &mut AiCommanderApp, ctx: &egui::Context, close: &[egui::ViewportId]) {
        assert!(ctx.embed_viewports());
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 1000.0),
            )),
            ..Default::default()
        };
        for id in close {
            input
                .viewports
                .entry(*id)
                .or_default()
                .events
                .push(egui::ViewportEvent::Close);
        }
        let _ = ctx.run(input, |ctx| app.frame(ctx));
    }

    fn organize_names(app: &AiCommanderApp) -> Vec<String> {
        app.needle3
            .organize_proposals
            .iter()
            .map(|p| p.file_name.clone())
            .collect()
    }

    fn pane_dir(app: &AiCommanderApp, window: usize, pane: usize) -> PathBuf {
        app.window_mgr.windows[window].panes[pane]
            .active_tab()
            .current_dir
            .clone()
    }

    fn under(path: &Path, folder: &Path) -> bool {
        path.starts_with(folder)
    }

    /// Folder A on the child. The root's file is not in the plan, including
    /// after a frame that draws the organize window.
    #[test]
    fn organize_opened_from_a_child_does_not_list_the_root() {
        let folders = folders();
        let mut app = dual(&folders);
        let ctx = egui::Context::default();
        run(&mut app, &ctx, &[]);
        let child_id = app.window_mgr.windows[1].window_id;
        app.execute_toolbar_action(ToolbarActionKind::AiOrganize, &ctx, 1);
        run(&mut app, &ctx, &[]);

        let names = organize_names(&app);
        assert!(names.iter().any(|name| name == "a.txt"), "{names:?}");
        assert!(
            !names.iter().any(|name| name == "root.txt"),
            "root entries entered the child's plan: {names:?}"
        );
        let a = pane_dir(&app, 1, 0);
        assert!(
            app.needle3
                .organize_proposals
                .iter()
                .all(|p| { under(&p.source_path, &a) && under(&p.target_path, &a) }),
            "a plan entry is outside {a:?}"
        );
        assert_eq!(app.needle3.modal_opener(), Some(child_id));
        assert_eq!(app.needle3.plan_pin(), Some((child_id, a)));
        assert_eq!(app.window_mgr.windows[1].window_id, child_id);
        let _ = folders.tmp;
    }

    /// The active pane leaves folder A. The old plan is dropped and folder B
    /// is not written into it. The window stays open.
    #[test]
    fn switching_the_openers_pane_clears_the_plan_and_leaves_b_out() {
        let folders = folders();
        let mut app = dual(&folders);
        let ctx = egui::Context::default();
        run(&mut app, &ctx, &[]);
        app.execute_toolbar_action(ToolbarActionKind::AiOrganize, &ctx, 1);
        run(&mut app, &ctx, &[]);
        assert!(!app.needle3.organize_proposals.is_empty());

        app.window_mgr.windows[1].active_pane = 1;
        let b = pane_dir(&app, 1, 1);
        run(&mut app, &ctx, &[]);

        assert!(
            app.needle3.organize_proposals.is_empty(),
            "the plan still names {}",
            organize_names(&app).join(", ")
        );
        assert!(app
            .needle3
            .organize_proposals
            .iter()
            .all(|p| !under(&p.source_path, &b) && !under(&p.target_path, &b)));
        assert!(
            app.needle3.open_modal,
            "the organize window closed when the pane changed"
        );
        assert_eq!(
            app.needle3.modal_opener(),
            Some(app.window_mgr.windows[1].window_id)
        );
        assert!(app.needle3.plan_pin().is_none());
        assert_eq!(app.window_mgr.windows[1].active_pane, 1);
    }

    /// Generate again after the pane change. The plan's targets are under B,
    /// which is the opener's folder, not the root.
    #[test]
    fn generating_again_pins_the_openers_new_folder() {
        let folders = folders();
        let mut app = dual(&folders);
        let ctx = egui::Context::default();
        run(&mut app, &ctx, &[]);
        app.execute_toolbar_action(ToolbarActionKind::AiOrganize, &ctx, 1);
        run(&mut app, &ctx, &[]);
        app.window_mgr.windows[1].active_pane = 1;
        run(&mut app, &ctx, &[]);

        // What the in-window button plans from: the folder `render_window`
        // is given, which is the opener's active folder.
        let (dir, entries) = app.organize_window_view();
        app.needle3.generate_organize_plan(&dir, &entries, true);
        run(&mut app, &ctx, &[]);

        let b = pane_dir(&app, 1, 1);
        assert!(
            !app.needle3.organize_proposals.is_empty(),
            "generate produced no rows"
        );
        assert!(
            app.needle3
                .organize_proposals
                .iter()
                .all(|p| under(&p.target_path, &b)),
            "targets are not under {b:?}: {:?}",
            app.needle3
                .organize_proposals
                .iter()
                .map(|p| p.target_path.clone())
                .collect::<Vec<_>>()
        );
        assert!(organize_names(&app).iter().any(|name| name == "b.txt"));
        assert!(!organize_names(&app).iter().any(|name| name == "root.txt"));
        assert_eq!(
            app.needle3.plan_pin(),
            Some((app.window_mgr.windows[1].window_id, b))
        );
    }

    /// Closing the window that opened organize drops the plan, the classify
    /// job, and the modal. Undo and the notice queue stay.
    #[test]
    fn closing_the_opener_clears_the_plan_the_classify_job_and_the_modal() {
        let folders = folders();
        let mut app = dual(&folders);
        let ctx = egui::Context::default();
        run(&mut app, &ctx, &[]);
        let child_id = app.window_mgr.windows[1].window_id;
        app.execute_toolbar_action(ToolbarActionKind::AiOrganize, &ctx, 1);
        app.needle3
            .organize_undo_stack
            .push(vec![(folders.a.join("a.txt"), folders.a.join("a.txt"))]);
        app.needle3.show_result_notice("KEEP-NOTICE".into());
        app.needle3
            .plant_classify_answer(child_id, "FromAi", "AI-NOTE");
        assert!(app.needle3.organize_classifying());

        run(
            &mut app,
            &ctx,
            &[AiCommanderApp::secondary_viewport(child_id)],
        );

        assert!(
            app.needle3.organize_proposals.is_empty(),
            "proposals stayed: {}",
            organize_names(&app).join(", ")
        );
        assert!(
            !app.needle3.organize_classifying(),
            "the classify job was still running"
        );
        assert!(app.needle3.organize_note.is_none());
        assert!(!app.needle3.open_modal, "the modal stayed open");
        assert!(app.needle3.modal_opener().is_none());
        assert!(app.needle3.plan_pin().is_none());
        run(&mut app, &ctx, &[]);
        assert!(
            app.needle3.organize_proposals.is_empty(),
            "the next frame put the plan back"
        );
        assert!(!app.needle3.open_modal, "the next frame reopened the modal");
        assert!(app
            .window_mgr
            .windows
            .iter()
            .all(|w| w.window_id != child_id));
        assert_eq!(
            app.needle3.organize_undo_stack.len(),
            1,
            "closing the opener cleared organize undo"
        );
        assert!(
            app.needle3
                .queued_notice_texts()
                .iter()
                .any(|text| text == "KEEP-NOTICE"),
            "closing the opener dropped a notice: {:?}",
            app.needle3.queued_notice_texts()
        );
    }

    /// Rename is pinned to the same window and folder as organize.
    #[test]
    fn rename_uses_the_same_window_pin() {
        let folders = folders();
        let mut app = dual(&folders);
        let ctx = egui::Context::default();
        run(&mut app, &ctx, &[]);
        app.execute_toolbar_action(ToolbarActionKind::AiRename, &ctx, 1);
        run(&mut app, &ctx, &[]);

        let a = pane_dir(&app, 1, 0);
        let root = pane_dir(&app, 0, 0);
        assert!(!app.needle3.rename_proposals.is_empty());
        assert!(
            app.needle3
                .rename_proposals
                .iter()
                .all(|p| under(&p.original_path, &a)),
            "rename was not folder A"
        );
        assert!(
            app.needle3
                .rename_proposals
                .iter()
                .all(|p| !under(&p.original_path, &root)),
            "rename listed the root"
        );

        app.window_mgr.windows[1].active_pane = 1;
        run(&mut app, &ctx, &[]);
        assert!(
            app.needle3.rename_proposals.is_empty(),
            "the pane change left the rename plan"
        );
        assert!(app.needle3.organize_proposals.is_empty());

        app.execute_toolbar_action(ToolbarActionKind::AiRename, &ctx, 1);
        run(&mut app, &ctx, &[]);
        let b = pane_dir(&app, 1, 1);
        assert!(
            app.needle3
                .rename_proposals
                .iter()
                .any(|p| p.original_name == "b.txt"),
            "rename did not list B"
        );
        assert!(
            app.needle3
                .rename_proposals
                .iter()
                .all(|p| under(&p.original_path, &b)),
            "rename targets left folder B"
        );
        assert!(app
            .needle3
            .rename_proposals
            .iter()
            .all(|p| !under(&p.original_path, &root)));
        assert_eq!(
            app.needle3.plan_pin(),
            Some((app.window_mgr.windows[1].window_id, b))
        );
        assert_eq!(
            app.needle3.modal_opener(),
            Some(app.window_mgr.windows[1].window_id)
        );
    }

    /// The root window is the opener. A later frame does not retarget or close it.
    #[test]
    fn organize_opened_from_the_root_still_plans_the_root() {
        let folders = folders();
        let mut config = AppConfig::default();
        config.layout.pane_orientation = PaneOrientation::HorizontalDual;
        let mut app = AiCommanderApp::with_config(folders.root.clone(), config);
        let ctx = egui::Context::default();
        app.execute_toolbar_action(ToolbarActionKind::AiOrganize, &ctx, 0);
        run(&mut app, &ctx, &[]);

        let root = pane_dir(&app, 0, 0);
        let names = organize_names(&app);
        assert!(names.iter().any(|name| name == "root.txt"), "{names:?}");
        assert!(app.needle3.open_modal);
        assert!(app
            .needle3
            .organize_proposals
            .iter()
            .all(|p| under(&p.target_path, &root)));

        run(&mut app, &ctx, &[]);
        let names = organize_names(&app);
        assert!(names.iter().any(|name| name == "root.txt"), "{names:?}");
        assert!(app.needle3.open_modal);
        assert!(app
            .needle3
            .organize_proposals
            .iter()
            .all(|p| under(&p.target_path, &root)));
    }

    /// Opening the same modal from another window drops the previous plan.
    #[test]
    fn opening_from_another_window_drops_the_previous_plan() {
        let folders = folders();
        let mut app = dual(&folders);
        let ctx = egui::Context::default();
        app.execute_toolbar_action(ToolbarActionKind::AiOrganize, &ctx, 1);
        assert!(organize_names(&app).iter().any(|name| name == "a.txt"));

        app.execute_toolbar_action(ToolbarActionKind::AiConflict, &ctx, 0);
        assert!(
            app.needle3.organize_proposals.is_empty(),
            "the child's plan stayed after the root opened the modal: {}",
            organize_names(&app).join(", ")
        );
        assert!(app.needle3.rename_proposals.is_empty());
        assert!(app.needle3.open_modal);
        assert_eq!(app.needle3.active_tab, 2);
    }
}
