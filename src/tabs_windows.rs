use crate::fs_engine::{
    read_directory_entries, reclaim_link_copies_in, FileCategory, FileEntry, LinkCopyReclaim,
    SortColumn, SortSpec,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct TabState {
    pub id: u64,
    pub current_dir: PathBuf,
    pub path_input: String,
    pub entries: Vec<FileEntry>,
    pub selected_idx: usize,
    pub marked_paths: HashSet<PathBuf>,
    /// Path where a Shift range starts. An index would name a different file
    /// after a sort. `None` until a mark gesture sets it. `..` is never stored.
    pub selection_anchor: Option<PathBuf>,
    /// Far end of the last Shift range. The next arrow edits only the rows
    /// between this end and the new cursor, instead of rebuilding the span.
    shift_range_end: Option<PathBuf>,
    shift_range_additive: bool,
    pub sort: SortSpec,
    pub filter_query: String,
    pub history_back: Vec<PathBuf>,
    pub history_forward: Vec<PathBuf>,
    pub locked: bool,
    pub last_error: Option<String>,
    /// A link-copy temp this refresh put back or moved aside. The pane shows it once.
    pub link_copy_note: Option<LinkCopyReclaim>,
}

impl TabState {
    pub fn new(id: u64, initial_dir: PathBuf, show_hidden: bool) -> Self {
        let dir = if initial_dir.exists() && initial_dir.is_dir() {
            initial_dir
        } else {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        };
        let path_input = dir.to_string_lossy().to_string();
        let mut tab = Self {
            id,
            current_dir: dir,
            path_input,
            entries: Vec::new(),
            selected_idx: 0,
            marked_paths: HashSet::new(),
            selection_anchor: None,
            shift_range_end: None,
            shift_range_additive: false,
            sort: SortSpec::default(),
            filter_query: String::new(),
            history_back: Vec::new(),
            history_forward: Vec::new(),
            locked: false,
            last_error: None,
            link_copy_note: None,
        };
        tab.refresh(show_hidden);
        tab
    }

    pub fn title(&self) -> String {
        let base = self
            .current_dir
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| self.current_dir.to_string_lossy().to_string());
        if self.locked {
            format!("🔒 {}", base)
        } else {
            base
        }
    }

    pub fn refresh(&mut self, show_hidden: bool) {
        let report = reclaim_link_copies_in(&self.current_dir);
        if !report.is_empty() {
            self.link_copy_note = Some(report);
        }
        match read_directory_entries(
            &self.current_dir,
            self.sort,
            &self.filter_query,
            show_hidden,
        ) {
            Ok(list) => {
                self.entries = list;
                if self.entries.is_empty() {
                    self.selected_idx = 0;
                } else if self.selected_idx >= self.entries.len() {
                    self.selected_idx = self.entries.len() - 1;
                }
                self.retain_visible_marks();
                self.reconcile_anchor();
                // Sort and filter replace indexes. The incremental end is an old index.
                self.forget_shift_range();
                self.last_error = None;
            }
            Err(e) => {
                self.last_error = Some(e);
            }
        }
    }

    pub fn navigate_to(&mut self, target_dir: PathBuf, show_hidden: bool) {
        if !target_dir.exists() || !target_dir.is_dir() {
            self.last_error = Some(format!("Directory not found: {}", target_dir.display()));
            return;
        }
        let canonical = std::fs::canonicalize(&target_dir).unwrap_or(target_dir);
        let cleaned = strip_windows_unc_prefix(canonical);
        if cleaned != self.current_dir {
            self.history_back.push(self.current_dir.clone());
            self.history_forward.clear();
            self.current_dir = cleaned;
            self.path_input = self.current_dir.to_string_lossy().to_string();
            self.selected_idx = 0;
            self.marked_paths.clear();
            self.selection_anchor = None;
            self.refresh(show_hidden);
        }
    }

    pub fn go_back(&mut self, show_hidden: bool) {
        if let Some(prev) = self.history_back.pop() {
            self.history_forward.push(self.current_dir.clone());
            self.current_dir = prev;
            self.path_input = self.current_dir.to_string_lossy().to_string();
            self.selected_idx = 0;
            self.marked_paths.clear();
            self.selection_anchor = None;
            self.refresh(show_hidden);
        }
    }

    pub fn go_forward(&mut self, show_hidden: bool) {
        if let Some(next) = self.history_forward.pop() {
            self.history_back.push(self.current_dir.clone());
            self.current_dir = next;
            self.path_input = self.current_dir.to_string_lossy().to_string();
            self.selected_idx = 0;
            self.marked_paths.clear();
            self.selection_anchor = None;
            self.refresh(show_hidden);
        }
    }

    pub fn go_up(&mut self, show_hidden: bool) {
        if let Some(parent) = self.current_dir.parent().map(|p| p.to_path_buf()) {
            self.navigate_to(parent, show_hidden);
        }
    }

    pub fn selected_entry(&self) -> Option<&FileEntry> {
        self.entries.get(self.selected_idx)
    }

    pub fn move_cursor(&mut self, delta: isize) -> Option<PathBuf> {
        if self.entries.is_empty() {
            return None;
        }
        let len = self.entries.len() as isize;
        let next = (self.selected_idx as isize + delta).clamp(0, len - 1) as usize;
        self.selected_idx = next;
        self.selected_entry().map(|e| e.path.clone())
    }

    pub fn toggle_mark_current(&mut self) {
        let Some(entry) = self.entries.get(self.selected_idx).cloned() else {
            return;
        };
        if entry.category == FileCategory::ParentDir {
            return;
        }
        if !self.marked_paths.remove(&entry.path) {
            self.marked_paths.insert(entry.path.clone());
        }
        self.selection_anchor = Some(entry.path);
        self.forget_shift_range();
        if self.selected_idx + 1 < self.entries.len() {
            self.selected_idx += 1;
        }
    }

    /// Toggles the mark on one row and makes that row the Shift anchor.
    /// `..` cannot be marked. Returns whether the row was a real item.
    pub fn toggle_mark_at(&mut self, index: usize) -> bool {
        let Some(entry) = self.entries.get(index).cloned() else {
            return false;
        };
        if entry.category == FileCategory::ParentDir {
            return false;
        }
        if !self.marked_paths.remove(&entry.path) {
            self.marked_paths.insert(entry.path.clone());
        }
        self.selection_anchor = Some(entry.path);
        self.forget_shift_range();
        true
    }

    /// A plain click: the marks become this file, and the anchor moves here.
    /// `..` is not a file, so the selection and the anchor are cleared.
    pub fn select_only(&mut self, index: usize) {
        self.marked_paths.clear();
        self.forget_shift_range();
        let Some(entry) = self.entries.get(index) else {
            self.selection_anchor = None;
            return;
        };
        if entry.category == FileCategory::ParentDir {
            self.selection_anchor = None;
            return;
        }
        let path = entry.path.clone();
        self.marked_paths.insert(path.clone());
        self.selection_anchor = Some(path);
    }

    /// Sets one mark the way the row checkbox does, and moves the anchor there.
    pub fn set_marked(&mut self, path: &Path, marked: bool) {
        if self
            .entries
            .iter()
            .any(|entry| entry.path == path && entry.category == FileCategory::ParentDir)
        {
            return;
        }
        if marked {
            self.marked_paths.insert(path.to_path_buf());
        } else {
            self.marked_paths.remove(path);
        }
        self.selection_anchor = Some(path.to_path_buf());
        self.forget_shift_range();
    }

    /// Marks the display-order span from the anchor through `target`.
    ///
    /// `add` keeps marks outside the span. Otherwise the marks become the span.
    /// `origin` is the cursor before this gesture, used only when there is no
    /// anchor yet. `..` is never marked and never becomes the anchor.
    pub fn select_range_to(&mut self, target: usize, add: bool, origin: Option<usize>) {
        if self.entries.get(target).is_none() {
            return;
        }
        if self.selection_anchor.is_some() && self.anchor_index().is_none() {
            self.selection_anchor = None;
            self.forget_shift_range();
        }
        let continued = self.continue_shift_range(target, add, origin);
        if !continued {
            let start = if let Some(index) = self.anchor_index() {
                index
            } else if let Some(origin) = origin {
                self.remember_anchor(origin, target);
                origin
            } else {
                self.remember_anchor(target, target);
                target
            };
            let Some(paths) = self.paths_between(start, target) else {
                return;
            };
            if paths.is_empty() {
                return;
            }
            if add {
                self.marked_paths.extend(paths);
            } else {
                self.marked_paths = paths.into_iter().collect();
            }
        }
        self.shift_range_end = self.entries.get(target).map(|entry| entry.path.clone());
        self.shift_range_additive = add;
    }

    /// When the previous Shift ended on the cursor we are leaving, edit only
    /// the rows between that end and `target`.
    fn continue_shift_range(&mut self, target: usize, add: bool, origin: Option<usize>) -> bool {
        let Some(origin) = origin else {
            return false;
        };
        let Some(anchor) = self.anchor_index() else {
            return false;
        };
        let Some(end_path) = self.shift_range_end.clone() else {
            return false;
        };
        if self.shift_range_additive != add {
            return false;
        }
        let Some(entry) = self.entries.get(origin) else {
            return false;
        };
        if entry.path != end_path {
            return false;
        }
        self.extend_shift_range(anchor, origin, target, add);
        true
    }

    fn extend_shift_range(&mut self, anchor: usize, old_end: usize, new_end: usize, add: bool) {
        if old_end == new_end || self.entries.is_empty() {
            return;
        }
        // The walk starts past the old end, so the end itself is updated here.
        self.retouch_row(old_end, anchor, old_end, new_end, add);
        let step: isize = if new_end > old_end { 1 } else { -1 };
        let mut index = old_end as isize;
        let last = new_end as isize;
        loop {
            index += step;
            self.retouch_row(index as usize, anchor, old_end, new_end, add);
            if index == last {
                break;
            }
        }
    }

    fn retouch_row(
        &mut self,
        index: usize,
        anchor: usize,
        old_end: usize,
        new_end: usize,
        add: bool,
    ) {
        let in_new = Self::index_in_span(anchor, new_end, index);
        let in_old = Self::index_in_span(anchor, old_end, index);
        let Some(entry) = self.entries.get(index) else {
            return;
        };
        if entry.category == FileCategory::ParentDir {
            return;
        }
        let path = entry.path.clone();
        if in_new && !in_old {
            self.marked_paths.insert(path);
        } else if in_old && !in_new && !add {
            self.marked_paths.remove(&path);
        }
    }

    fn index_in_span(anchor: usize, end: usize, index: usize) -> bool {
        let (lo, hi) = if anchor <= end {
            (anchor, end)
        } else {
            (end, anchor)
        };
        index >= lo && index <= hi
    }

    fn forget_shift_range(&mut self) {
        self.shift_range_end = None;
    }

    /// Drops marks whose paths are not in the list on screen.
    /// A file that comes back later, even with the same name, stays unmarked.
    fn retain_visible_marks(&mut self) {
        let before = self.marked_paths.len();
        self.marked_paths.retain(|path| {
            self.entries
                .iter()
                .any(|entry| entry.category != FileCategory::ParentDir && entry.path == *path)
        });
        if self.marked_paths.len() != before {
            self.forget_shift_range();
        }
    }

    /// Drops the anchor when its file is no longer in the displayed list.
    pub fn reconcile_anchor(&mut self) {
        if self.selection_anchor.is_some() && self.anchor_index().is_none() {
            self.selection_anchor = None;
            self.forget_shift_range();
        }
    }

    fn anchor_index(&self) -> Option<usize> {
        let path = self.selection_anchor.as_ref()?;
        self.entries
            .iter()
            .position(|entry| entry.category != FileCategory::ParentDir && entry.path == *path)
    }

    fn remember_anchor(&mut self, origin: usize, target: usize) {
        if self.anchor_index().is_some() {
            return;
        }
        let (lo, hi) = if origin <= target {
            (origin, target)
        } else {
            (target, origin)
        };
        let path = self
            .entries
            .get(origin)
            .filter(|entry| entry.category != FileCategory::ParentDir)
            .map(|entry| entry.path.clone())
            .or_else(|| {
                self.entries.get(lo..=hi)?.iter().find_map(|entry| {
                    (entry.category != FileCategory::ParentDir).then(|| entry.path.clone())
                })
            });
        self.selection_anchor = path;
    }

    fn paths_between(&self, start: usize, end: usize) -> Option<Vec<PathBuf>> {
        if self.entries.is_empty() {
            return None;
        }
        let (lo, hi) = if start <= end {
            (start, end)
        } else {
            (end, start)
        };
        let hi = hi.min(self.entries.len() - 1);
        if lo > hi || lo >= self.entries.len() {
            return None;
        }
        Some(
            self.entries[lo..=hi]
                .iter()
                .filter(|entry| entry.category != FileCategory::ParentDir)
                .map(|entry| entry.path.clone())
                .collect(),
        )
    }

    pub fn select_all_files(&mut self) {
        self.retain_visible_marks();
        for e in &self.entries {
            if e.category != FileCategory::ParentDir {
                self.marked_paths.insert(e.path.clone());
            }
        }
        self.anchor_inside_marks();
    }

    pub fn invert_selection(&mut self) {
        self.retain_visible_marks();
        for e in &self.entries {
            if e.category == FileCategory::ParentDir {
                continue;
            }
            if !self.marked_paths.remove(&e.path) {
                self.marked_paths.insert(e.path.clone());
            }
        }
        self.anchor_inside_marks();
    }

    pub fn clear_selection(&mut self) {
        self.marked_paths.clear();
        self.selection_anchor = None;
        self.forget_shift_range();
    }

    /// After a bulk change, the next Shift should start on a file that is marked.
    /// The cursor wins when it is one of those files, so the keyboard user stays put.
    /// Otherwise the anchor is the first marked file in display order, or nothing.
    fn anchor_inside_marks(&mut self) {
        if let Some(entry) = self.selected_entry() {
            if entry.category != FileCategory::ParentDir && self.marked_paths.contains(&entry.path)
            {
                self.selection_anchor = Some(entry.path.clone());
                self.forget_shift_range();
                return;
            }
        }
        self.forget_shift_range();
        self.selection_anchor = self
            .entries
            .iter()
            .find(|entry| {
                entry.category != FileCategory::ParentDir && self.marked_paths.contains(&entry.path)
            })
            .map(|entry| entry.path.clone());
    }

    pub fn actionable_paths(&self) -> Vec<PathBuf> {
        if !self.marked_paths.is_empty() {
            self.entries
                .iter()
                .filter(|e| self.marked_paths.contains(&e.path))
                .map(|e| e.path.clone())
                .collect()
        } else if let Some(entry) = self.selected_entry() {
            if entry.category != FileCategory::ParentDir {
                vec![entry.path.clone()]
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        }
    }

    pub fn toggle_sort(&mut self, col: SortColumn, show_hidden: bool) {
        if self.sort.column == col {
            self.sort.ascending = !self.sort.ascending;
        } else {
            self.sort.column = col;
            self.sort.ascending = true;
        }
        self.refresh(show_hidden);
    }
}

pub fn strip_windows_unc_prefix(path: PathBuf) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(stripped) = s.strip_prefix("\\\\?\\") {
        PathBuf::from(stripped)
    } else {
        path
    }
}

#[derive(Debug, Clone)]
pub struct PaneState {
    pub tabs: Vec<TabState>,
    pub active_tab: usize,
}

impl PaneState {
    pub fn new(initial_tab: TabState) -> Self {
        Self {
            tabs: vec![initial_tab],
            active_tab: 0,
        }
    }

    pub fn active_tab(&self) -> &TabState {
        let idx = self.active_tab.min(self.tabs.len().saturating_sub(1));
        &self.tabs[idx]
    }

    pub fn active_tab_mut(&mut self) -> &mut TabState {
        let idx = self.active_tab.min(self.tabs.len().saturating_sub(1));
        self.active_tab = idx;
        &mut self.tabs[idx]
    }

    pub fn add_tab(&mut self, tab: TabState) {
        self.tabs.push(tab);
        self.active_tab = self.tabs.len() - 1;
    }

    pub fn close_tab(&mut self, idx: usize) -> Option<TabState> {
        if self.tabs.len() <= 1 || idx >= self.tabs.len() {
            return None;
        }
        if self.tabs[idx].locked {
            return None;
        }
        let removed = self.tabs.remove(idx);
        if self.active_tab >= self.tabs.len() {
            self.active_tab = self.tabs.len() - 1;
        }
        Some(removed)
    }
}

#[derive(Debug, Clone)]
pub struct CommanderWindow {
    pub window_id: usize,
    pub title: String,
    pub panes: [PaneState; 3], // 0: Left, 1: Right, 2: Third (for TriplePane mode)
    pub active_pane: usize,    // 0, 1, or 2
    pub open: bool,
}

impl CommanderWindow {
    pub fn new(
        window_id: usize,
        title: String,
        left_tab: TabState,
        right_tab: TabState,
        third_tab: TabState,
    ) -> Self {
        Self {
            window_id,
            title,
            panes: [
                PaneState::new(left_tab),
                PaneState::new(right_tab),
                PaneState::new(third_tab),
            ],
            active_pane: 0,
            open: true,
        }
    }

    pub fn active_pane(&self) -> &PaneState {
        &self.panes[self.active_pane.min(2)]
    }

    pub fn active_pane_mut(&mut self) -> &mut PaneState {
        let idx = self.active_pane.min(2);
        &mut self.panes[idx]
    }

    pub fn target_pane(&self) -> &PaneState {
        let target_idx = if self.active_pane == 0 { 1 } else { 0 };
        &self.panes[target_idx]
    }

    pub fn target_pane_mut(&mut self) -> &mut PaneState {
        let target_idx = if self.active_pane == 0 { 1 } else { 0 };
        &mut self.panes[target_idx]
    }

    pub fn refresh_all(&mut self, show_hidden: bool) {
        for pane in &mut self.panes {
            for tab in &mut pane.tabs {
                tab.refresh(show_hidden);
            }
        }
    }
}

/// The result of [`WindowManager::close_window`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Closed {
    Secondary,
    /// The root window closed; the window with this id is now at index 0.
    RootHandedOver {
        new_root: usize,
    },
    /// It was the last open window: the app should end.
    LastWindow,
}

pub struct WindowManager {
    pub windows: Vec<CommanderWindow>,
    next_tab_id: u64,
    next_window_id: usize,
}

impl WindowManager {
    pub fn new(initial_dir: PathBuf, show_hidden: bool) -> Self {
        let clean_dir = strip_windows_unc_prefix(
            std::fs::canonicalize(&initial_dir).unwrap_or(initial_dir),
        );
        let second_dir = dirs::home_dir().unwrap_or_else(|| clean_dir.clone());
        let mut mgr = Self {
            windows: Vec::new(),
            next_tab_id: 1,
            next_window_id: 0,
        };
        mgr.spawn_window(clean_dir, second_dir, show_hidden);
        mgr
    }

    /// Closes window `idx`. Closing the root window (index 0, drawn in the app's main
    /// viewport) while others are open hands the root over: the next open window moves
    /// into index 0, so the app keeps running. Only the last window ends the app.
    pub fn close_window(&mut self, idx: usize) -> Closed {
        if idx != 0 {
            if let Some(w) = self.windows.get_mut(idx) {
                w.open = false;
            }
            return Closed::Secondary;
        }
        if !self.windows.iter().skip(1).any(|w| w.open) {
            return Closed::LastWindow;
        }
        self.windows.remove(0);
        while !self.windows[0].open {
            self.windows.remove(0);
        }
        Closed::RootHandedOver {
            new_root: self.windows[0].window_id,
        }
    }

    pub fn alloc_tab_id(&mut self) -> u64 {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        id
    }

    pub fn spawn_window(
        &mut self,
        left_dir: PathBuf,
        right_dir: PathBuf,
        show_hidden: bool,
    ) -> usize {
        let win_id = self.next_window_id;
        self.next_window_id += 1;
        let t1 = TabState::new(self.alloc_tab_id(), left_dir.clone(), show_hidden);
        let t2 = TabState::new(self.alloc_tab_id(), right_dir, show_hidden);
        let t3 = TabState::new(self.alloc_tab_id(), left_dir, show_hidden);
        let title = if win_id == 0 {
            "AI Commander - Main Window".to_string()
        } else {
            format!("AI Commander - Window #{}", win_id + 1)
        };
        self.windows
            .push(CommanderWindow::new(win_id, title, t1, t2, t3));
        win_id
    }

    pub fn create_tab_in_window(
        &mut self,
        win_idx: usize,
        pane_idx: usize,
        dir: &Path,
        show_hidden: bool,
    ) {
        let tab_id = self.alloc_tab_id();
        if let Some(win) = self.windows.get_mut(win_idx) {
            if let Some(pane) = win.panes.get_mut(pane_idx) {
                pane.add_tab(TabState::new(tab_id, dir.to_path_buf(), show_hidden));
            }
        }
    }

    pub fn move_tab_between_panes(
        &mut self,
        win_idx: usize,
        from_pane: usize,
        tab_idx: usize,
        to_pane: usize,
        show_hidden: bool,
    ) -> bool {
        if from_pane == to_pane {
            return false;
        }
        let fallback_tab_id = self.alloc_tab_id();
        let Some(win) = self.windows.get_mut(win_idx) else {
            return false;
        };
        if from_pane >= 3 || to_pane >= 3 || tab_idx >= win.panes[from_pane].tabs.len() {
            return false;
        }

        let current_dir = win.panes[from_pane].tabs[tab_idx].current_dir.clone();
        let moved_tab = win.panes[from_pane].tabs.remove(tab_idx);
        if win.panes[from_pane].tabs.is_empty() {
            win.panes[from_pane]
                .tabs
                .push(TabState::new(fallback_tab_id, current_dir, show_hidden));
            win.panes[from_pane].active_tab = 0;
        } else if win.panes[from_pane].active_tab >= win.panes[from_pane].tabs.len() {
            win.panes[from_pane].active_tab = win.panes[from_pane].tabs.len() - 1;
        }

        win.panes[to_pane].add_tab(moved_tab);
        win.active_pane = to_pane;
        true
    }

    pub fn move_tab_to_window(
        &mut self,
        from_win_idx: usize,
        from_pane: usize,
        tab_idx: usize,
        to_win_idx: usize,
        to_pane: usize,
        show_hidden: bool,
    ) -> bool {
        if from_win_idx == to_win_idx {
            return self.move_tab_between_panes(
                from_win_idx,
                from_pane,
                tab_idx,
                to_pane,
                show_hidden,
            );
        }
        if from_win_idx >= self.windows.len() || to_win_idx >= self.windows.len() {
            return false;
        }
        if from_pane >= 3
            || to_pane >= 3
            || tab_idx >= self.windows[from_win_idx].panes[from_pane].tabs.len()
        {
            return false;
        }

        let fallback_tab_id = self.alloc_tab_id();
        let fallback_dir =
            self.windows[from_win_idx].panes[from_pane].tabs[tab_idx].current_dir.clone();
        let moved_tab = self.windows[from_win_idx].panes[from_pane]
            .tabs
            .remove(tab_idx);

        if self.windows[from_win_idx].panes[from_pane].tabs.is_empty() {
            self.windows[from_win_idx].panes[from_pane].tabs.push(
                TabState::new(fallback_tab_id, fallback_dir, show_hidden),
            );
            self.windows[from_win_idx].panes[from_pane].active_tab = 0;
        } else if self.windows[from_win_idx].panes[from_pane].active_tab
            >= self.windows[from_win_idx].panes[from_pane].tabs.len()
        {
            self.windows[from_win_idx].panes[from_pane].active_tab =
                self.windows[from_win_idx].panes[from_pane].tabs.len() - 1;
        }

        self.windows[to_win_idx].panes[to_pane].add_tab(moved_tab);
        self.windows[to_win_idx].active_pane = to_pane;
        true
    }

    pub fn detach_tab_to_new_window(
        &mut self,
        from_win_idx: usize,
        from_pane: usize,
        tab_idx: usize,
        show_hidden: bool,
    ) -> Option<usize> {
        if from_win_idx >= self.windows.len()
            || from_pane >= 3
            || tab_idx >= self.windows[from_win_idx].panes[from_pane].tabs.len()
        {
            return None;
        }
        let dir = self.windows[from_win_idx].panes[from_pane].tabs[tab_idx]
            .current_dir
            .clone();
        let new_win_id = self.spawn_window(dir.clone(), dir, show_hidden);
        let new_win_idx = self.windows.len() - 1;
        let _ = self.move_tab_to_window(from_win_idx, from_pane, tab_idx, new_win_idx, 0, show_hidden);
        // Remove the initial placeholder tab 0 in the new window so the detached tab is the primary one
        if self.windows[new_win_idx].panes[0].tabs.len() > 1 {
            self.windows[new_win_idx].panes[0].tabs.remove(0);
            self.windows[new_win_idx].panes[0].active_tab = 0;
        }
        Some(new_win_id)
    }

    pub fn refresh_all_windows(&mut self, show_hidden: bool) {
        for win in &mut self.windows {
            win.refresh_all(show_hidden);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager(n: usize) -> (tempfile::TempDir, WindowManager) {
        let tmp = tempfile::tempdir().unwrap();
        let mut m = WindowManager::new(tmp.path().to_path_buf(), false);
        for _ in 1..n {
            m.spawn_window(tmp.path().to_path_buf(), tmp.path().to_path_buf(), false);
        }
        (tmp, m)
    }

    fn ids(m: &WindowManager) -> Vec<usize> {
        m.windows.iter().map(|w| w.window_id).collect()
    }

    #[test]
    fn closing_the_root_window_hands_it_to_the_next_open_one() {
        let (_tmp, mut m) = manager(3);
        assert_eq!(m.close_window(1), Closed::Secondary);
        assert!(!m.windows[1].open);
        // Window 1 is closed but not yet removed: window 2 becomes the root.
        assert_eq!(m.close_window(0), Closed::RootHandedOver { new_root: 2 });
        assert_eq!(ids(&m), vec![2]);
        assert_eq!(m.close_window(0), Closed::LastWindow);
        assert_eq!(
            ids(&m),
            vec![2],
            "the last window is left for the app to end"
        );
    }

    fn folder_with(files: &[&str]) -> (tempfile::TempDir, TabState) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("files");
        std::fs::create_dir(&dir).unwrap();
        for name in files {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
        let tab = TabState::new(1, dir, false);
        (tmp, tab)
    }

    /// A path that is not on screen must not survive Select all.
    #[test]
    fn select_all_forgets_a_mark_that_is_not_in_the_folder() {
        let (tmp, mut tab) = folder_with(&["a.txt", "b.txt"]);
        let ghost = tmp.path().join("files").join("gone.txt");
        tab.marked_paths.insert(ghost.clone());
        tab.select_all_files();
        assert!(
            !tab.marked_paths.contains(&ghost),
            "select all kept a path that is not on screen"
        );
        let names: Vec<_> = tab
            .entries
            .iter()
            .filter(|entry| tab.marked_paths.contains(&entry.path))
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(names, ["a.txt", "b.txt"]);
    }

    /// A path that is not on screen must not survive Invert.
    #[test]
    fn invert_forgets_a_mark_that_is_not_in_the_folder() {
        let (tmp, mut tab) = folder_with(&["a.txt", "b.txt"]);
        let ghost = tmp.path().join("files").join("gone.txt");
        let marked = tab
            .entries
            .iter()
            .find(|entry| entry.name == "a.txt")
            .unwrap()
            .path
            .clone();
        tab.marked_paths.insert(ghost.clone());
        tab.marked_paths.insert(marked);
        tab.invert_selection();
        assert!(
            !tab.marked_paths.contains(&ghost),
            "invert kept a path that is not on screen"
        );
        let names: Vec<_> = tab
            .entries
            .iter()
            .filter(|entry| tab.marked_paths.contains(&entry.path))
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(names, ["b.txt"]);
    }

    /// `..` only: select all marks nothing, so the anchor is cleared.
    #[test]
    fn select_all_on_parent_only_clears_the_anchor() {
        let (_tmp, mut tab) = folder_with(&[]);
        assert_eq!(tab.entries.len(), 1);
        assert_eq!(tab.entries[0].name, "..");
        tab.selection_anchor = Some(tab.current_dir.join("nope.txt"));
        tab.select_all_files();
        assert!(tab.marked_paths.is_empty());
        assert!(tab.selection_anchor.is_none());
    }

    /// Inverting a selection that covers every file leaves no mark and no anchor.
    #[test]
    fn invert_that_clears_every_mark_clears_the_anchor() {
        let (_tmp, mut tab) = folder_with(&["a.txt"]);
        tab.select_all_files();
        assert!(tab.selection_anchor.is_some());
        tab.invert_selection();
        assert!(tab.marked_paths.is_empty());
        assert!(tab.selection_anchor.is_none());
    }

    #[test]
    fn a_single_window_is_the_last_one() {
        let (_tmp, mut m) = manager(1);
        assert_eq!(m.close_window(0), Closed::LastWindow);
        let (_tmp2, mut m) = manager(2);
        assert_eq!(m.close_window(0), Closed::RootHandedOver { new_root: 1 });
        assert_eq!(ids(&m), vec![1]);
    }

    fn marked_in_order(tab: &TabState) -> Vec<PathBuf> {
        tab.entries
            .iter()
            .filter(|entry| tab.marked_paths.contains(&entry.path))
            .map(|entry| entry.path.clone())
            .collect()
    }

    fn index_of(tab: &TabState, name: &str) -> usize {
        tab.entries
            .iter()
            .position(|entry| entry.name == name)
            .unwrap_or_else(|| panic!("{name} missing"))
    }

    /// Name order b..=d, then size sort. `d` stays at the same index.
    /// One Shift step must match [`TabState::paths_between`], not the old indexes.
    fn shift_after_size_sort(sizes: &[(&str, usize)], delta: isize) -> (Vec<String>, Vec<String>) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("files");
        std::fs::create_dir(&dir).unwrap();
        for (name, size) in sizes {
            std::fs::write(dir.join(name), vec![b'x'; *size]).unwrap();
        }
        let mut tab = TabState::new(1, dir, false);
        let origin_b = index_of(&tab, "b.txt");
        let end_d = index_of(&tab, "d.txt");
        tab.selected_idx = origin_b;
        tab.select_range_to(end_d, false, Some(origin_b));
        tab.selected_idx = end_d;
        let before = marked_in_order(&tab);
        let before_names: Vec<_> = before
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(before_names, ["b.txt", "c.txt", "d.txt"]);
        tab.toggle_sort(crate::fs_engine::SortColumn::Size, false);
        assert_eq!(
            tab.entries[tab.selected_idx].name, "d.txt",
            "the range end moved indexes, so this layout does not exercise the cache"
        );
        let anchor = tab.anchor_index().expect("anchor b");
        let origin = tab.selected_idx;
        let next = (origin as isize + delta).clamp(0, tab.entries.len() as isize - 1) as usize;
        let expected = tab.paths_between(anchor, next).unwrap();
        tab.select_range_to(next, false, Some(origin));
        let got = marked_in_order(&tab);
        let names = |paths: &[PathBuf]| {
            paths
                .iter()
                .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            got,
            expected,
            "sizes {sizes:?} delta {delta}: {}",
            names(&got).join(",")
        );
        (names(&got), names(&expected))
    }

    /// Name order marks b,c,d. After size order `.. c b a d e`, Shift+Up is b,a
    /// and Shift+Down is b,a,d,e. A stale end index yields c,b or keeps c.
    #[test]
    fn a_size_sort_then_one_shift_matches_a_full_recompute() {
        let sizes = [
            ("a.txt", 30usize),
            ("b.txt", 20),
            ("c.txt", 10),
            ("d.txt", 40),
            ("e.txt", 50),
        ];
        let (up, _) = shift_after_size_sort(&sizes, -1);
        assert_eq!(up, ["b.txt", "a.txt"]);
        let (down, _) = shift_after_size_sort(&sizes, 1);
        assert_eq!(down, ["b.txt", "a.txt", "d.txt", "e.txt"]);
    }

    /// Sizes of a,b,c,d,e. `d` is 40, so exactly three of the others are smaller
    /// and `d` stays at the same index. All 24 orders of {10, 20, 30, 50}.
    fn end_index_layouts() -> [[usize; 5]; 24] {
        [
            [10, 20, 30, 40, 50],
            [10, 20, 50, 40, 30],
            [10, 30, 20, 40, 50],
            [10, 30, 50, 40, 20],
            [10, 50, 20, 40, 30],
            [10, 50, 30, 40, 20],
            [20, 10, 30, 40, 50],
            [20, 10, 50, 40, 30],
            [20, 30, 10, 40, 50],
            [20, 30, 50, 40, 10],
            [20, 50, 10, 40, 30],
            [20, 50, 30, 40, 10],
            [30, 10, 20, 40, 50],
            [30, 10, 50, 40, 20],
            [30, 20, 10, 40, 50],
            [30, 20, 50, 40, 10],
            [30, 50, 10, 40, 20],
            [30, 50, 20, 40, 10],
            [50, 10, 20, 40, 30],
            [50, 10, 30, 40, 20],
            [50, 20, 10, 40, 30],
            [50, 20, 30, 40, 10],
            [50, 30, 10, 40, 20],
            [50, 30, 20, 40, 10],
        ]
    }

    /// Every size order that leaves d at the same index, both directions.
    /// Fixing e as the largest only covers 6 of these 24.
    #[test]
    fn every_size_order_that_keeps_the_end_index_matches_a_full_recompute() {
        let layouts = end_index_layouts();
        assert_eq!(layouts.len(), 24);
        assert!(layouts.contains(&[10, 20, 50, 40, 30]));
        for sizes in layouts {
            let layout = [
                ("a.txt", sizes[0]),
                ("b.txt", sizes[1]),
                ("c.txt", sizes[2]),
                ("d.txt", sizes[3]),
                ("e.txt", sizes[4]),
            ];
            shift_after_size_sort(&layout, -1);
            shift_after_size_sort(&layout, 1);
        }
    }

    /// The next listing of this folder puts a leftover copy back and remembers
    /// a note. A copy in a child folder waits until that folder is listed.
    #[test]
    fn refresh_restores_a_link_copy_in_this_folder_only() {
        let tmp = tempfile::tempdir().unwrap();
        let mut tab = TabState::new(1, tmp.path().to_path_buf(), true);
        std::fs::write(
            tmp.path()
                .join(crate::fs_engine::link_copy_leftover_name("notes.txt", 0)),
            b"hello",
        )
        .unwrap();
        let nested = tmp.path().join("sub");
        std::fs::create_dir(&nested).unwrap();
        std::fs::write(
            nested.join(crate::fs_engine::link_copy_leftover_name("other.txt", 1)),
            b"stay",
        )
        .unwrap();
        tab.refresh(true);
        assert_eq!(
            std::fs::read(tmp.path().join("notes.txt")).unwrap(),
            b"hello"
        );
        assert_eq!(
            std::fs::read(nested.join(crate::fs_engine::link_copy_leftover_name("other.txt", 1,)))
                .unwrap(),
            b"stay"
        );
        let note = tab.link_copy_note.expect("the listing kept a reclaim note");
        assert_eq!(note.restored, vec!["notes.txt".to_string()]);
        assert!(note.aside.is_empty());
    }
}
