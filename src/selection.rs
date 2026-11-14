//! Explorer selection over a list of rows.
//!
//! The highlight, the selection, and the file-action target are the same set.
//! `focus` is only the cursor: a plain move puts that one row in the set, and
//! Ctrl+move leaves the set alone. A row with `selectable == false` (`..`) is
//! never part of the set.

use std::collections::BTreeSet;

/// Shift and the primary modifier (Ctrl on Windows and Linux).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    pub primary: bool,
}

impl Mods {
    pub fn plain() -> Self {
        Self {
            shift: false,
            primary: false,
        }
    }

    pub fn shift() -> Self {
        Self {
            shift: true,
            primary: false,
        }
    }

    pub fn primary() -> Self {
        Self {
            shift: false,
            primary: true,
        }
    }

    pub fn primary_shift() -> Self {
        Self {
            shift: true,
            primary: true,
        }
    }
}

/// Selection state for one list. Indices are positions in that list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub focus: usize,
    pub selected: BTreeSet<usize>,
    pub anchor: Option<usize>,
    /// Far end of the last Shift range. The next Shift edits only the rows
    /// between this end and the new focus when the gesture continues.
    pub(crate) shift_end: Option<usize>,
    pub(crate) shift_additive: bool,
}

impl Selection {
    pub fn new() -> Self {
        Self {
            focus: 0,
            selected: BTreeSet::new(),
            anchor: None,
            shift_end: None,
            shift_additive: false,
        }
    }

    /// Selected rows in display order. The focus is not included on its own.
    pub fn targets(&self, rows: &[bool]) -> Vec<usize> {
        self.selected
            .iter()
            .copied()
            .filter(|index| rows.get(*index) == Some(&true))
            .collect()
    }

    /// Arrow, Home, End, Page Up, or Page Down landing on `index`.
    ///
    /// `origin` is the focus before the key. Shift grows from the anchor.
    /// Primary without Shift moves the focus and leaves the selection.
    /// Neither replaces the selection with the landed row.
    pub fn jump_to(&mut self, rows: &[bool], index: usize, mods: Mods, origin: Option<usize>) {
        if rows.is_empty() || index >= rows.len() {
            return;
        }
        let origin = origin.unwrap_or(self.focus);
        self.focus = index;
        if mods.shift {
            self.select_range_to(rows, index, mods.primary, Some(origin));
        } else if mods.primary {
            // Focus only.
        } else {
            self.select_only(rows, index);
        }
    }

    pub fn move_by(&mut self, rows: &[bool], delta: isize, mods: Mods) {
        if rows.is_empty() {
            return;
        }
        let before = self.focus.min(rows.len() - 1);
        let end = (before as isize + delta).clamp(0, rows.len() as isize - 1) as usize;
        self.jump_to(rows, end, mods, Some(before));
    }

    /// Click, Ctrl+click, Shift+click, or Ctrl+Shift+click.
    pub fn click(&mut self, rows: &[bool], index: usize, mods: Mods) {
        if index >= rows.len() {
            return;
        }
        let origin = self.focus.min(rows.len().saturating_sub(1));
        if mods.shift {
            self.select_range_to(rows, index, mods.primary, Some(origin));
        } else if mods.primary {
            // Ctrl+click on `..` changes nothing: not the set, the anchor, or the focus.
            if !rows[index] {
                return;
            }
            self.toggle_at(rows, index);
        } else {
            self.select_only(rows, index);
        }
        self.focus = index;
    }

    /// Right-click. A row already selected keeps the whole set. Any other file
    /// becomes the only selection. `..` is not a file: the set stays, so
    /// cancelling its menu leaves the selection that was already there.
    pub fn context_click(&mut self, rows: &[bool], index: usize) {
        if index >= rows.len() {
            return;
        }
        if !rows[index] {
            self.focus = index;
            return;
        }
        if !self.selected.contains(&index) {
            self.select_only(rows, index);
        }
        self.focus = index;
    }

    /// Ctrl+Space: toggle the focused row and leave the focus where it is.
    pub fn toggle_focus(&mut self, rows: &[bool]) -> bool {
        if rows.is_empty() {
            return false;
        }
        self.toggle_at(rows, self.focus.min(rows.len() - 1))
    }

    /// Insert: toggle the focused row, then move the focus down one row.
    pub fn insert_toggle(&mut self, rows: &[bool]) {
        if rows.is_empty() {
            return;
        }
        let focus = self.focus.min(rows.len() - 1);
        if !self.toggle_at(rows, focus) {
            return;
        }
        if self.focus + 1 < rows.len() {
            self.focus += 1;
        }
    }

    pub fn select_all(&mut self, rows: &[bool]) {
        self.selected
            .retain(|index| rows.get(*index) == Some(&true));
        for (index, selectable) in rows.iter().enumerate() {
            if *selectable {
                self.selected.insert(index);
            }
        }
        self.anchor_inside(rows);
    }

    pub fn invert(&mut self, rows: &[bool]) {
        self.selected
            .retain(|index| rows.get(*index) == Some(&true));
        for (index, selectable) in rows.iter().enumerate() {
            if !selectable {
                continue;
            }
            if !self.selected.remove(&index) {
                self.selected.insert(index);
            }
        }
        self.anchor_inside(rows);
    }

    pub fn clear(&mut self) {
        self.selected.clear();
        self.anchor = None;
        self.shift_end = None;
    }

    /// The selection becomes this row. `..` clears it. The focus stays put.
    pub fn select_only(&mut self, rows: &[bool], index: usize) {
        self.selected.clear();
        self.shift_end = None;
        if rows.get(index) != Some(&true) {
            self.anchor = None;
            return;
        }
        self.selected.insert(index);
        self.anchor = Some(index);
    }

    pub fn toggle_at(&mut self, rows: &[bool], index: usize) -> bool {
        if rows.get(index) != Some(&true) {
            return false;
        }
        if !self.selected.remove(&index) {
            self.selected.insert(index);
        }
        self.anchor = Some(index);
        self.shift_end = None;
        true
    }

    /// Marks the span from the anchor through `target`.
    ///
    /// `add` keeps rows outside the span. Otherwise the selection becomes the
    /// span. `origin` is the focus before this gesture, used only when there
    /// is no anchor yet.
    pub fn select_range_to(
        &mut self,
        rows: &[bool],
        target: usize,
        add: bool,
        origin: Option<usize>,
    ) {
        if rows.get(target).is_none() {
            return;
        }
        if self
            .anchor
            .is_some_and(|index| rows.get(index) != Some(&true))
        {
            self.anchor = None;
            self.shift_end = None;
        }
        let continued = self.continue_shift_range(rows, target, add, origin);
        if !continued {
            let start = if self
                .anchor
                .is_some_and(|index| rows.get(index) == Some(&true))
            {
                self.anchor.unwrap()
            } else if let Some(origin) = origin {
                self.remember_anchor(rows, origin, target);
                origin
            } else {
                self.remember_anchor(rows, target, target);
                target
            };
            let Some(span) = indices_between(rows, start, target) else {
                return;
            };
            if span.is_empty() {
                return;
            }
            if add {
                self.selected.extend(span);
            } else {
                self.selected = span.into_iter().collect();
            }
        }
        self.shift_end = Some(target);
        self.shift_additive = add;
    }

    fn continue_shift_range(
        &mut self,
        rows: &[bool],
        target: usize,
        add: bool,
        origin: Option<usize>,
    ) -> bool {
        let Some(origin) = origin else {
            return false;
        };
        let Some(anchor) = self.anchor else {
            return false;
        };
        if rows.get(anchor) != Some(&true) {
            return false;
        }
        let Some(end) = self.shift_end else {
            return false;
        };
        if self.shift_additive != add || origin != end || origin >= rows.len() {
            return false;
        }
        self.extend_shift_range(rows, anchor, origin, target, add);
        true
    }

    fn extend_shift_range(
        &mut self,
        rows: &[bool],
        anchor: usize,
        old_end: usize,
        new_end: usize,
        add: bool,
    ) {
        if old_end == new_end || rows.is_empty() {
            return;
        }
        self.retouch_row(rows, old_end, anchor, old_end, new_end, add);
        let step: isize = if new_end > old_end { 1 } else { -1 };
        let mut index = old_end as isize;
        let last = new_end as isize;
        loop {
            index += step;
            self.retouch_row(rows, index as usize, anchor, old_end, new_end, add);
            if index == last {
                break;
            }
        }
    }

    fn retouch_row(
        &mut self,
        rows: &[bool],
        index: usize,
        anchor: usize,
        old_end: usize,
        new_end: usize,
        add: bool,
    ) {
        if rows.get(index) != Some(&true) {
            return;
        }
        let in_new = index_in_span(anchor, new_end, index);
        let in_old = index_in_span(anchor, old_end, index);
        if in_new && !in_old {
            self.selected.insert(index);
        } else if in_old && !in_new && !add {
            self.selected.remove(&index);
        }
    }

    fn remember_anchor(&mut self, rows: &[bool], origin: usize, target: usize) {
        if self
            .anchor
            .is_some_and(|index| rows.get(index) == Some(&true))
        {
            return;
        }
        if rows.get(origin) == Some(&true) {
            self.anchor = Some(origin);
            return;
        }
        let (lo, hi) = if origin <= target {
            (origin, target)
        } else {
            (target, origin)
        };
        let hi = hi.min(rows.len().saturating_sub(1));
        self.anchor = (lo..=hi).find(|index| rows.get(*index) == Some(&true));
    }

    fn anchor_inside(&mut self, rows: &[bool]) {
        let focus = self.focus.min(rows.len().saturating_sub(1));
        if rows.get(focus) == Some(&true) && self.selected.contains(&focus) {
            self.anchor = Some(focus);
            self.shift_end = None;
            return;
        }
        self.shift_end = None;
        self.anchor = rows.iter().enumerate().find_map(|(index, selectable)| {
            (*selectable && self.selected.contains(&index)).then_some(index)
        });
    }
}

impl Default for Selection {
    fn default() -> Self {
        Self::new()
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

fn indices_between(rows: &[bool], start: usize, end: usize) -> Option<Vec<usize>> {
    if rows.is_empty() {
        return None;
    }
    let (lo, mut hi) = if start <= end {
        (start, end)
    } else {
        (end, start)
    };
    hi = hi.min(rows.len() - 1);
    if lo > hi || lo >= rows.len() {
        return None;
    }
    Some((lo..=hi).filter(|index| rows[*index]).collect())
}

#[cfg(test)]
mod tests {
    use super::{Mods, Selection};

    /// `..`, then a, b, c, d, e.
    fn rows() -> Vec<bool> {
        vec![false, true, true, true, true, true]
    }

    fn at(sel: &Selection) -> (usize, Vec<usize>, Option<usize>) {
        (sel.focus, sel.targets(&rows()), sel.anchor)
    }

    /// Mark A, then a plain arrow to B. The action target must be B alone.
    /// The previous model left A marked and used A for F8.
    #[test]
    fn plain_arrow_replaces_the_selection_so_the_target_follows_the_cursor() {
        let rows = rows();
        let mut sel = Selection::new();
        sel.click(&rows, 1, Mods::plain());
        assert_eq!(at(&sel), (1, vec![1], Some(1)));
        sel.move_by(&rows, 1, Mods::plain());
        assert_eq!(
            at(&sel),
            (2, vec![2], Some(2)),
            "moving from a marked row must drop that mark"
        );
        sel.move_by(&rows, -1, Mods::plain());
        assert_eq!(at(&sel), (1, vec![1], Some(1)));
    }

    #[test]
    fn an_unselected_cursor_is_not_a_target() {
        let rows = rows();
        let mut sel = Selection::new();
        sel.focus = 2;
        assert!(sel.targets(&rows).is_empty());
        sel.click(&rows, 1, Mods::plain());
        sel.move_by(&rows, 1, Mods::primary());
        assert_eq!(at(&sel), (2, vec![1], Some(1)));
    }

    #[test]
    fn shift_arrow_selects_the_anchor_span_and_shrinks_it() {
        let rows = rows();
        let mut sel = Selection::new();
        sel.click(&rows, 1, Mods::plain());
        sel.move_by(&rows, 1, Mods::shift());
        sel.move_by(&rows, 1, Mods::shift());
        sel.move_by(&rows, 1, Mods::shift());
        assert_eq!(at(&sel), (4, vec![1, 2, 3, 4], Some(1)));
        sel.move_by(&rows, -1, Mods::shift());
        sel.move_by(&rows, -1, Mods::shift());
        assert_eq!(at(&sel), (2, vec![1, 2], Some(1)));
        sel.move_by(&rows, -1, Mods::shift());
        sel.move_by(&rows, -1, Mods::shift());
        assert_eq!(at(&sel), (0, vec![1], Some(1)));
    }

    #[test]
    fn shift_from_a_missing_anchor_starts_at_the_focus() {
        let rows = rows();
        let mut sel = Selection::new();
        sel.focus = 3;
        sel.move_by(&rows, 1, Mods::shift());
        assert_eq!(at(&sel), (4, vec![3, 4], Some(3)));
    }

    #[test]
    fn ctrl_shift_arrow_keeps_rows_outside_the_span() {
        let rows = rows();
        let mut sel = Selection::new();
        sel.click(&rows, 1, Mods::plain());
        sel.click(&rows, 3, Mods::primary());
        assert_eq!(sel.targets(&rows), vec![1, 3]);
        sel.move_by(&rows, 1, Mods::primary_shift());
        assert_eq!(at(&sel), (4, vec![1, 3, 4], Some(3)));
    }

    #[test]
    fn ctrl_arrow_moves_the_focus_and_ctrl_space_toggles_it() {
        let rows = rows();
        let mut sel = Selection::new();
        sel.click(&rows, 1, Mods::plain());
        sel.click(&rows, 3, Mods::primary());
        sel.move_by(&rows, 1, Mods::primary());
        assert_eq!(at(&sel), (4, vec![1, 3], Some(3)));
        assert!(sel.toggle_focus(&rows));
        assert_eq!(at(&sel), (4, vec![1, 3, 4], Some(4)));
        assert!(sel.toggle_focus(&rows));
        assert_eq!(at(&sel), (4, vec![1, 3], Some(4)));
        assert!(!sel.toggle_focus(&rows[..1]));
    }

    #[test]
    fn ctrl_a_selects_every_file_and_skips_the_parent() {
        let rows = rows();
        let mut sel = Selection::new();
        sel.focus = 3;
        sel.select_all(&rows);
        assert_eq!(sel.targets(&rows), vec![1, 2, 3, 4, 5]);
        assert_eq!(sel.anchor, Some(3));
        sel.focus = 0;
        sel.clear();
        sel.select_all(&rows);
        assert_eq!(sel.anchor, Some(1));
        assert!(!sel.targets(&rows).contains(&0));
    }

    #[test]
    fn click_ctrl_click_and_shift_click_share_one_set() {
        let rows = rows();
        let mut sel = Selection::new();
        sel.click(&rows, 1, Mods::plain());
        sel.click(&rows, 3, Mods::primary());
        assert_eq!(at(&sel), (3, vec![1, 3], Some(3)));
        sel.click(&rows, 5, Mods::shift());
        assert_eq!(at(&sel), (5, vec![3, 4, 5], Some(3)));
        sel.click(&rows, 2, Mods::primary());
        sel.click(&rows, 4, Mods::primary_shift());
        // Ctrl+Shift adds 2..=4 and keeps 5, which sits outside that span.
        assert_eq!(at(&sel), (4, vec![2, 3, 4, 5], Some(2)));
        sel.click(&rows, 5, Mods::plain());
        assert_eq!(at(&sel), (5, vec![5], Some(5)));
        sel.click(&rows, 0, Mods::plain());
        assert_eq!(at(&sel), (0, vec![], None));
    }

    #[test]
    fn shift_click_through_the_parent_does_not_select_it() {
        let rows = rows();
        let mut sel = Selection::new();
        sel.click(&rows, 2, Mods::plain());
        sel.click(&rows, 0, Mods::shift());
        // The span runs through the file between the anchor and `..`.
        assert_eq!(at(&sel), (0, vec![1, 2], Some(2)));
    }

    #[test]
    fn a_right_click_keeps_or_replaces_the_selection() {
        let rows = rows();
        let mut sel = Selection::new();
        sel.click(&rows, 1, Mods::plain());
        sel.click(&rows, 3, Mods::primary());
        sel.context_click(&rows, 1);
        assert_eq!(
            at(&sel),
            (1, vec![1, 3], Some(3)),
            "a selected row keeps the whole set"
        );
        assert_eq!(sel.targets(&rows), vec![1, 3]);
        sel.context_click(&rows, 5);
        assert_eq!(
            at(&sel),
            (5, vec![5], Some(5)),
            "a row outside the set becomes the only target"
        );
        sel.context_click(&rows, 0);
        assert_eq!(
            at(&sel),
            (0, vec![5], Some(5)),
            "right-click on .. keeps the selection so a cancelled menu can leave it"
        );
    }

    #[test]
    fn ctrl_click_on_the_parent_keeps_the_selection_and_the_focus() {
        let rows = rows();
        let mut sel = Selection::new();
        sel.click(&rows, 2, Mods::plain());
        sel.click(&rows, 4, Mods::primary());
        let before = at(&sel);
        sel.click(&rows, 0, Mods::primary());
        assert_eq!(at(&sel), before);
    }

    #[test]
    fn a_right_click_on_the_parent_keeps_the_selection() {
        let rows = rows();
        let mut sel = Selection::new();
        sel.click(&rows, 2, Mods::plain());
        sel.click(&rows, 4, Mods::primary());
        sel.context_click(&rows, 0);
        assert_eq!(at(&sel), (0, vec![2, 4], Some(4)));
    }

    #[test]
    fn insert_toggles_the_focus_and_steps_down() {
        let rows = rows();
        let mut sel = Selection::new();
        sel.move_by(&rows, 1, Mods::primary());
        assert_eq!(at(&sel), (1, vec![], None));
        sel.insert_toggle(&rows);
        assert_eq!(at(&sel), (2, vec![1], Some(1)));
        sel.insert_toggle(&rows);
        assert_eq!(at(&sel), (3, vec![1, 2], Some(2)));
        sel.focus = 1;
        sel.insert_toggle(&rows);
        assert_eq!(at(&sel), (2, vec![2], Some(1)));
        sel.focus = 0;
        sel.insert_toggle(&rows);
        assert_eq!(sel.focus, 0, "Insert on .. does not move");
    }

    #[test]
    fn home_end_and_page_use_the_same_move_rules() {
        let rows = rows();
        let mut sel = Selection::new();
        sel.jump_to(&rows, 5, Mods::plain(), Some(0));
        assert_eq!(at(&sel), (5, vec![5], Some(5)));
        sel.jump_to(&rows, 2, Mods::shift(), Some(5));
        assert_eq!(at(&sel), (2, vec![2, 3, 4, 5], Some(5)));
        sel.jump_to(&rows, 0, Mods::primary(), Some(2));
        assert_eq!(at(&sel), (0, vec![2, 3, 4, 5], Some(5)));
        sel.jump_to(&rows, 0, Mods::plain(), Some(0));
        assert_eq!(at(&sel), (0, vec![], None));
    }

    #[test]
    fn clear_drops_the_set_and_leaves_the_focus() {
        let rows = rows();
        let mut sel = Selection::new();
        sel.click(&rows, 2, Mods::plain());
        sel.clear();
        assert_eq!(at(&sel), (2, vec![], None));
    }
}
