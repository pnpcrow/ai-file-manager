//! One status slot, many notices.
//!
//! The organize window used to keep a single string. A later result replaced
//! that string, so the earlier one was gone even when nobody had seen it.
//! This queue shows one notice at a time, in the order they happened, and
//! keeps the rest until the user closes them or a plain success closes itself.
//!
//! Three moments stay distinct:
//!
//! - **Accepted.** The notice is in the queue. Inserting it is not showing it
//!   and not finishing it. A duplicate of a result already accepted is refused
//!   here; that memory is "this result already has a notice", not "the user
//!   saw it".
//! - **Shown.** The notice was the one actually painted. Notices waiting
//!   behind it, and frames that never painted, are not shown.
//! - **Done.** Close, Next, or the success timer ran on a notice that had
//!   been shown. Only then is it finished.
//!
//! Hiding a kind is the user's setting. The notice stays in the queue, is not
//! marked shown or done, and is painted again when the setting is cleared.
//!
//! On exit, a plain success is dropped. A failure or other notice that still
//! needs the user, and has not been finished, is written out. Loading that
//! file puts the text back in the queue. It does not move, rename, or undo
//! any file.

use crate::config::{write_file_atomically, NoticeHide};
use crate::i18n::I18n;
use crate::ui_kit::{self, Tone};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a plain success stays once it has actually been painted.
/// A failure, a refused action, or anything the user still has to look at
/// never uses this timer.
pub const SUCCESS_HOLD: Duration = Duration::from_secs(8);

/// Which status line this is. Only some kinds can be hidden, and only some
/// are worth keeping across a restart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    OrganizeBlocked,
    OrganizeDone,
    OrganizeUndo,
    RenameStepLimit,
    RenameApply,
    RenameUndo,
    ConflictTemplate,
    ConflictScan,
    ConflictResolved,
    RenameOrphan,
    /// The notice file itself could not be saved. Shown this session.
    /// Not a failed move or rename, and not written out: the write is what failed.
    NoticeStore,
}

impl NoticeKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::OrganizeBlocked => "organize_blocked",
            Self::OrganizeDone => "organize_done",
            Self::OrganizeUndo => "organize_undo",
            Self::RenameStepLimit => "rename_step_limit",
            Self::RenameApply => "rename_apply",
            Self::RenameUndo => "rename_undo",
            Self::ConflictTemplate => "conflict_template",
            Self::ConflictScan => "conflict_scan",
            Self::ConflictResolved => "conflict_resolved",
            Self::RenameOrphan => "rename_orphan",
            Self::NoticeStore => "notice_store",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "organize_blocked" => Self::OrganizeBlocked,
            "organize_done" => Self::OrganizeDone,
            "organize_undo" => Self::OrganizeUndo,
            "rename_step_limit" => Self::RenameStepLimit,
            "rename_apply" => Self::RenameApply,
            "rename_undo" => Self::RenameUndo,
            "conflict_template" => Self::ConflictTemplate,
            "conflict_scan" => Self::ConflictScan,
            "conflict_resolved" => Self::ConflictResolved,
            "rename_orphan" => Self::RenameOrphan,
            "notice_store" => Self::NoticeStore,
            _ => return None,
        })
    }

    /// Disk outcomes that are still true after a restart may be written out.
    ///
    /// These three are attention while the process is running, and they are
    /// omitted on exit because the thing they describe is gone:
    ///
    /// - [`Self::OrganizeBlocked`] is "run it after classification ends". The
    ///   classification job lives only in this process. No file has been
    ///   moved; the call returns before `move_path`. After a restart there
    ///   is no job to wait for.
    /// - [`Self::RenameStepLimit`] is "the 11th step was not added". The
    ///   stack is memory. The disk is unchanged. After a restart the stack
    ///   is empty, so the refusal has no step left to point at.
    /// - [`Self::ConflictScan`] says how many pairs the scan found. Those
    ///   rows live in `pending_conflicts`, which is not saved. A move that
    ///   fails while resolving conflicts is [`Self::ConflictResolved`] and
    ///   does persist. The scan line itself never moves a file.
    ///
    /// [`Self::NoticeStore`] may be written when the caller asks. That is the
    /// one-shot "the notice file was damaged" or "it could not be read"
    /// result, which must stay until the user closes it. The warning that
    /// this very save failed is posted with `persist: false`, so it is not
    /// written by the save that just failed.
    fn may_persist(self) -> bool {
        matches!(
            self,
            Self::OrganizeDone
                | Self::OrganizeUndo
                | Self::RenameApply
                | Self::RenameUndo
                | Self::ConflictResolved
                | Self::RenameOrphan
                | Self::NoticeStore
        )
    }

    fn hidden_by(self, hide: &NoticeHide) -> bool {
        matches!(self, Self::RenameOrphan) && hide.rename_orphan
    }
}

/// Plain success may close itself and is dropped on exit.
/// Attention stays until the user closes it, and is kept on exit when the
/// kind is one that still means something next launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeClass {
    Success,
    Attention,
}

impl NoticeClass {
    fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Attention => "attention",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "success" => Some(Self::Success),
            "attention" => Some(Self::Attention),
            _ => None,
        }
    }
}

/// How a new notice relates to one already accepted.
#[derive(Debug, Clone)]
pub enum Dedup {
    /// Always queue it.
    None,
    /// Skip when the same kind and the same text are already in the queue
    /// (including one the user has hidden). After it is finished, the same
    /// text can be queued again.
    WhileSameText,
    /// Skip when every key was already accepted this process, even if that
    /// notice was finished. Used for one reclaim of the same temp. Accepting
    /// the key is not the same as painting or finishing the notice.
    Lifetime(Vec<String>),
}

/// One notice to queue.
pub struct Post {
    pub kind: NoticeKind,
    pub class: NoticeClass,
    pub persist: bool,
    pub text: String,
    pub dedup: Dedup,
    /// The hide setting at the moment the notice is accepted. Paint applies
    /// the setting again, so a later change shows or hides it.
    pub suppress: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Item {
    kind: NoticeKind,
    class: NoticeClass,
    persist: bool,
    text: String,
    /// Lifetime keys accepted with this notice. Written out with it so the
    /// next launch still treats that result as already having a notice.
    keys: Vec<String>,
    /// Painted as the visible notice at least once.
    rendered: bool,
    rendered_at: Option<Instant>,
    /// Hidden by the user's setting. Not shown, not finished.
    suppressed: bool,
}

/// What a test (or a log) can see without touching the queue's storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeView {
    pub text: String,
    pub kind: NoticeKind,
    pub class: NoticeClass,
    pub rendered: bool,
    pub suppressed: bool,
    pub persist: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Stored {
    kind: String,
    class: String,
    text: String,
    #[serde(default)]
    dedup: Vec<String>,
}

/// One committed snapshot of the notice file.
///
/// `generation` increases on every successful write. `absorbed_held` is the
/// newest `.held` generation this primary snapshot already accounts for.
/// A `.held` file at or below that generation is stale: its notices were
/// either saved into this snapshot or deliberately left out (resolved or
/// closed). A newer `.held` generation still has warnings the primary commit
/// does not, and those are merged. `retired` is the set of identities this
/// snapshot has dropped, so a stale side file cannot bring them back.
///
/// `absorbed_zero` records that a generation-0 side file, the shape written
/// before generations existed, was already considered by this commit. A
/// later leftover of that same file is not merged again. Open warnings from
/// it were copied into the commit first; this flag does not drop a side
/// file this commit has never seen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreSnapshot {
    pub generation: u64,
    pub absorbed_held: u64,
    pub absorbed_zero: bool,
    pub retired: Vec<String>,
    pub notices: Vec<StoredNotice>,
}

impl StoreSnapshot {
    pub fn empty() -> Self {
        Self {
            generation: 0,
            absorbed_held: 0,
            absorbed_zero: false,
            retired: Vec::new(),
            notices: Vec::new(),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct StoreFile {
    version: u32,
    #[serde(default)]
    generation: u64,
    #[serde(default)]
    absorbed_held: u64,
    /// A generation-0 side file was already folded into this commit.
    #[serde(default)]
    absorbed_zero: bool,
    #[serde(default)]
    retired: Vec<String>,
    pending: Vec<Stored>,
}

const STORE_VERSION: u32 = 1;
/// A damaged or enormous file is set aside instead of being parsed.
const STORE_MAX_BYTES: u64 = 256 * 1024;

/// What reading the exit file did. A file that cannot be trusted is never
/// applied, and it is not overwritten with an empty list.
#[derive(Debug)]
pub enum NoticeLoad {
    Missing,
    /// Parsed. The caller decides what is still worth showing.
    Ready(StoreSnapshot),
    /// The file is there but could not be read. Do not replace it.
    Unreadable,
    /// Not valid. Moved aside. Nothing in it was queued, and no file
    /// operation was run.
    Corrupt {
        aside: PathBuf,
    },
    /// Not valid, and it could not be moved aside. `path` is still the
    /// original. Callers must not replace or delete it.
    CorruptUnmoved {
        path: PathBuf,
        error: String,
    },
}

/// One notice restored from disk. Text and dedup keys only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredNotice {
    pub kind: NoticeKind,
    pub class: NoticeClass,
    pub text: String,
    pub dedup: Vec<String>,
}

#[derive(Debug, Default)]
pub struct NoticeQueue {
    items: Vec<Item>,
    /// Lifetime keys already accepted. Not a "shown" or "done" set.
    seen: HashSet<String>,
    /// How many notices were finished by close, next, or the success timer.
    completed: usize,
    /// How many failure notices a later outcome of the same temp replaced.
    /// This is not [`Self::completed`]: the user did not close them.
    resolved: usize,
    /// `fail:` keys a later `ok:` outcome has already answered. A new failure
    /// of the same temp clears its key here, so a retry that fails again is
    /// a current notice.
    resolved_keys: HashSet<String>,
}

impl NoticeQueue {
    pub fn accept(&mut self, post: Post) -> bool {
        if let Dedup::Lifetime(keys) = &post.dedup {
            // A later success answers the failure for that same temp even
            // when this success is itself a duplicate and is not queued.
            self.resolve_failures_for_ok(keys);
            for key in keys {
                self.resolved_keys.remove(key);
            }
        }
        if let Dedup::WhileSameText = post.dedup {
            if self
                .items
                .iter()
                .any(|item| item.kind == post.kind && item.text == post.text)
            {
                return false;
            }
        }
        let keys = match &post.dedup {
            Dedup::Lifetime(keys) if !keys.is_empty() => {
                if keys.iter().all(|key| self.seen.contains(key)) {
                    return false;
                }
                keys.clone()
            }
            Dedup::Lifetime(_) | Dedup::None | Dedup::WhileSameText => Vec::new(),
        };
        for key in &keys {
            self.seen.insert(key.clone());
        }
        let persist =
            post.persist && post.class == NoticeClass::Attention && post.kind.may_persist();
        // A notice-file failure is shown before an ordinary success so it is
        // not stuck behind one. The success stays in the queue, still not
        // finished, and still not shown if it has not been painted.
        let urgent = post.kind == NoticeKind::NoticeStore && post.class == NoticeClass::Attention;
        let item = Item {
            kind: post.kind,
            class: post.class,
            persist,
            text: post.text,
            keys,
            rendered: false,
            rendered_at: None,
            suppressed: post.suppress
                && post.kind.hidden_by(&NoticeHide {
                    rename_orphan: true,
                }),
        };
        if urgent {
            self.items.insert(0, item);
        } else {
            self.items.push(item);
        }
        true
    }

    /// The hide setting is applied as it is now. A hidden notice is not
    /// marked shown or done. Clearing the setting makes it visible again,
    /// still unpainted if it was never painted.
    pub fn apply_hide(&mut self, hide: &NoticeHide) {
        for item in &mut self.items {
            item.suppressed = item.kind.hidden_by(hide);
        }
    }

    /// The notice the slot would paint, if any. Waiting behind another, or
    /// hidden, does not count.
    /// Replaces the text of the latest notice of `kind`.
    pub fn rewrite_kind(&mut self, kind: NoticeKind, text: String) -> bool {
        let Some(index) = self.items.iter().rposition(|item| item.kind == kind) else {
            return false;
        };
        self.items[index].text = text;
        true
    }

    pub fn front_text(&self) -> Option<&str> {
        self.front_index()
            .map(|index| self.items[index].text.as_str())
    }

    /// `1/3` among the notices the user can page through. Hidden ones are
    /// not in that count: they are not in the sequence until the setting
    /// shows them again.
    pub fn place(&self) -> Option<(usize, usize)> {
        let visible = self.visible_indices();
        let front = self.front_index()?;
        let position = visible.iter().position(|index| *index == front)? + 1;
        Some((position, visible.len()))
    }

    pub fn visible_len(&self) -> usize {
        self.visible_indices().len()
    }

    pub fn front_rendered(&self) -> bool {
        self.front_index()
            .is_some_and(|index| self.items[index].rendered)
    }

    pub fn front_rendered_at(&self) -> Option<Instant> {
        self.front_index()
            .and_then(|index| self.items[index].rendered_at)
    }

    pub fn completed_count(&self) -> usize {
        self.completed
    }

    /// Failures a later outcome of the same temp answered. Close, Next, and
    /// the success timer do not increment this.
    pub fn resolved_count(&self) -> usize {
        self.resolved
    }

    pub fn views(&self) -> Vec<NoticeView> {
        self.items
            .iter()
            .map(|item| NoticeView {
                text: item.text.clone(),
                kind: item.kind,
                class: item.class,
                rendered: item.rendered,
                suppressed: item.suppressed,
                persist: item.persist,
            })
            .collect()
    }

    /// Close or Next. Does nothing when the front notice has not been
    /// painted: a click that never happened, and a frame that never drew,
    /// do not finish it.
    pub fn complete_front(&mut self) -> bool {
        let Some(index) = self.front_index() else {
            return false;
        };
        if !self.items[index].rendered {
            return false;
        }
        self.finish_at(index);
        true
    }

    /// How long until the painted success in front should close itself.
    /// `None` when the front notice is not a painted success, so an
    /// important notice never schedules its own close. The organize window
    /// asks egui to wake after this, with no pointer or key required.
    pub fn success_repaint_after(&self, now: Instant) -> Option<Duration> {
        let index = self.front_index()?;
        let item = &self.items[index];
        if item.class != NoticeClass::Success || !item.rendered {
            return None;
        }
        let at = item.rendered_at?;
        let elapsed = now.saturating_duration_since(at);
        if elapsed >= SUCCESS_HOLD {
            Some(Duration::ZERO)
        } else {
            Some(SUCCESS_HOLD.saturating_sub(elapsed))
        }
    }

    /// Closes a painted plain success whose hold has elapsed. Does not paint
    /// anything, and does not finish a notice that is hidden or still waiting
    /// behind another.
    pub fn close_elapsed(&mut self, now: Instant) -> bool {
        let Some(index) = self.front_index() else {
            return false;
        };
        if !self.hold_elapsed(index, now) {
            return false;
        }
        self.finish_at(index);
        true
    }

    /// Paint the front notice and, if its hold has elapsed, finish it first.
    /// Returns whether a line was drawn, and whether the set that would be
    /// written on exit changed.
    pub fn paint(
        &mut self,
        ui: &mut egui::Ui,
        now: Instant,
        i18n: &I18n,
        hide: &NoticeHide,
    ) -> PaintOutcome {
        let before = self.for_exit();
        self.apply_hide(hide);
        self.close_elapsed(now);
        let Some(index) = self.front_index() else {
            return PaintOutcome {
                drew: false,
                persist_changed: self.for_exit() != before,
            };
        };
        if self.items[index].rendered_at.is_none() {
            self.items[index].rendered_at = Some(now);
        }
        self.items[index].rendered = true;
        let text = self.items[index].text.clone();
        let class = self.items[index].class;
        let (position, total) = self.place().unwrap_or((1, 1));
        let tone = match class {
            NoticeClass::Attention => Tone::Warning,
            NoticeClass::Success => Tone::Accent,
        };
        let close = i18n.pick(["닫기", "Close", "閉じる", "关闭", "Cerrar", "Schließen"]);
        let next = i18n.pick(["다음", "Next", "次へ", "下一个", "Siguiente", "Weiter"]);
        let mut finish = false;
        ui.horizontal_wrapped(|ui| {
            ui.label(format!("{position}/{total}"));
            ui_kit::toned(ui, text, tone);
            finish |= ui.small_button(close).clicked();
            if total > 1 {
                finish |= ui.small_button(next).clicked();
            }
        });
        if finish {
            // The line above was painted, so this close is a real one.
            if let Some(front) = self.front_index() {
                self.finish_at(front);
            }
        }
        PaintOutcome {
            drew: true,
            persist_changed: self.for_exit() != before,
        }
    }

    /// Attention notices that still need the user. A plain success is left
    /// out, finished or not. Hidden is not finished: a hidden attention
    /// notice is still here.
    pub fn for_exit(&self) -> Vec<StoredNotice> {
        self.items
            .iter()
            .filter(|item| item.persist && item.class == NoticeClass::Attention)
            .map(|item| StoredNotice {
                kind: item.kind,
                class: item.class,
                text: item.text.clone(),
                dedup: item.keys.clone(),
            })
            .collect()
    }

    /// Puts saved notices back as not painted and not finished. `hide` is
    /// the user's current setting. Nothing on disk is moved.
    pub fn restore(&mut self, saved: &[StoredNotice], hide: &NoticeHide) {
        for notice in saved {
            if notice.class != NoticeClass::Attention || !notice.kind.may_persist() {
                continue;
            }
            let keys = notice.dedup.clone();
            // A failure this process already answered stays answered. That
            // skip is not a user close: `completed` does not change.
            if keys.iter().any(|key| self.resolved_keys.contains(key))
                && keys
                    .iter()
                    .all(|key| self.resolved_keys.contains(key) || !key.starts_with("fail:"))
            {
                continue;
            }
            if !keys.is_empty() && keys.iter().all(|key| self.seen.contains(key)) {
                continue;
            }
            for key in &keys {
                self.seen.insert(key.clone());
            }
            self.items.push(Item {
                kind: notice.kind,
                class: notice.class,
                persist: true,
                text: notice.text.clone(),
                keys,
                rendered: false,
                rendered_at: None,
                suppressed: notice.kind.hidden_by(hide),
            });
        }
    }

    fn visible_indices(&self) -> Vec<usize> {
        self.items
            .iter()
            .enumerate()
            .filter(|(_, item)| !item.suppressed)
            .map(|(index, _)| index)
            .collect()
    }

    fn front_index(&self) -> Option<usize> {
        self.visible_indices().into_iter().next()
    }

    fn hold_elapsed(&self, index: usize, now: Instant) -> bool {
        let item = &self.items[index];
        if item.class != NoticeClass::Success || !item.rendered {
            return false;
        }
        item.rendered_at
            .is_some_and(|at| now.saturating_duration_since(at) >= SUCCESS_HOLD)
    }

    fn finish_at(&mut self, index: usize) {
        self.items.remove(index);
        self.completed = self.completed.saturating_add(1);
    }

    /// `ok:{fingerprint}` answers `fail:{fingerprint}` for that temp.
    /// The failure leaves the queue. `completed` stays as it was.
    fn resolve_failures_for_ok(&mut self, ok_keys: &[String]) {
        let fail_keys: HashSet<String> = ok_keys
            .iter()
            .filter_map(|key| key.strip_prefix("ok:"))
            .map(|rest| format!("fail:{rest}"))
            .collect();
        if fail_keys.is_empty() {
            return;
        }
        let mut kept = Vec::with_capacity(self.items.len());
        for mut item in self.items.drain(..) {
            let matched: Vec<String> = item
                .keys
                .iter()
                .filter(|key| fail_keys.contains(*key))
                .cloned()
                .collect();
            if matched.is_empty() {
                kept.push(item);
                continue;
            }
            for key in &matched {
                self.seen.remove(key);
                self.resolved_keys.insert(key.clone());
            }
            item.keys.retain(|key| !fail_keys.contains(key));
            let still_failed = item.keys.iter().any(|key| key.starts_with("fail:"));
            if still_failed {
                kept.push(item);
            } else {
                self.resolved = self.resolved.saturating_add(1);
            }
        }
        self.items = kept;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaintOutcome {
    pub drew: bool,
    pub persist_changed: bool,
}

/// Reads the exit file. A missing file is empty. A file that is not valid
/// JSON of version 1 is moved aside and not applied. A file that cannot be
/// read is left where it is.
pub fn load_store(path: &Path) -> NoticeLoad {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return NoticeLoad::Missing,
        Err(_) => return NoticeLoad::Unreadable,
    };
    if !meta.is_file() || meta.len() > STORE_MAX_BYTES {
        return unreadable_or_aside(path);
    }
    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(_) => return NoticeLoad::Unreadable,
    };
    let parsed = serde_json::from_slice::<StoreFile>(&data)
        .ok()
        .filter(|file| file.version == STORE_VERSION);
    let Some(file) = parsed else {
        return unreadable_or_aside(path);
    };
    let mut notices = Vec::new();
    for stored in file.pending {
        let Some(kind) = NoticeKind::parse(&stored.kind) else {
            continue;
        };
        let Some(class) = NoticeClass::parse(&stored.class) else {
            continue;
        };
        // A success does not survive exit. One written by hand is ignored,
        // not treated as finished.
        if class != NoticeClass::Attention || !kind.may_persist() {
            continue;
        }
        if stored.text.is_empty() {
            continue;
        }
        notices.push(StoredNotice {
            kind,
            class,
            text: stored.text,
            dedup: stored.dedup,
        });
    }
    NoticeLoad::Ready(StoreSnapshot {
        generation: file.generation,
        absorbed_held: file.absorbed_held,
        absorbed_zero: file.absorbed_zero,
        retired: file.retired,
        notices,
    })
}

/// How to rebuild the queue from a primary file and a side file.
///
/// The primary snapshot is authoritative for everything it lists and
/// everything it has retired. A `.held` file is merged only when its
/// generation is newer than `absorbed_held`: those are warnings saved
/// because the primary write did not commit them. An older `.held` file
/// is left on disk and not merged, so a resolved failure in it does not
/// come back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestorePlan {
    pub notices: Vec<StoredNotice>,
    pub primary_generation: u64,
    pub absorbed_held: u64,
    pub held_generation: u64,
    pub retired: Vec<String>,
    /// A newer `.held` file contributed at least one notice.
    pub held_contributed: bool,
    /// The primary file could not be read. It must not be replaced, and the
    /// startup line for this case is the read-failure sentence.
    pub primary_unreadable: bool,
    /// The primary file must not be replaced or deleted. This is a file that
    /// could not be read, or a damaged file that could not be moved aside.
    /// A successful aside is not this: that path is free for a new file.
    pub primary_protected: bool,
    /// This commit already folded in a generation-0 side file.
    pub absorbed_zero: bool,
    /// This load saw a generation-0 side file. A successful save records
    /// that on [`StoreSnapshot::absorbed_zero`]. Seeing the file is not
    /// itself a save.
    pub saw_generation_zero_held: bool,
}

pub fn plan_restore(primary: &NoticeLoad, held: &NoticeLoad) -> RestorePlan {
    let mut plan = RestorePlan {
        notices: Vec::new(),
        primary_generation: 0,
        absorbed_held: 0,
        held_generation: 0,
        retired: Vec::new(),
        held_contributed: false,
        primary_unreadable: matches!(primary, NoticeLoad::Unreadable),
        // Unreadable and "damaged but still at the original path" both refuse
        // a later write. A file that was moved aside does not: its path is free.
        primary_protected: matches!(
            primary,
            NoticeLoad::Unreadable | NoticeLoad::CorruptUnmoved { .. }
        ),
        absorbed_zero: false,
        saw_generation_zero_held: false,
    };
    if let NoticeLoad::Ready(snapshot) = primary {
        plan.primary_generation = snapshot.generation;
        plan.absorbed_held = snapshot.absorbed_held;
        plan.absorbed_zero = snapshot.absorbed_zero;
        plan.retired = snapshot.retired.clone();
        plan.notices = snapshot.notices.clone();
    }
    let Some(held_snapshot) = (match held {
        NoticeLoad::Ready(snapshot) => Some(snapshot),
        _ => None,
    }) else {
        return plan;
    };
    plan.held_generation = held_snapshot.generation;
    if held_snapshot.generation == 0 {
        plan.saw_generation_zero_held = true;
    }
    if plan.primary_protected {
        // No usable primary snapshot. The side file is the only readable
        // copy of notices saved while the original could not be written.
        plan.notices = held_snapshot.notices.clone();
        plan.retired = held_snapshot.retired.clone();
        plan.absorbed_zero = held_snapshot.absorbed_zero;
        plan.held_contributed = !held_snapshot.notices.is_empty();
        return plan;
    }
    // A generation-0 side file has no ordering of its own. Once a commit has
    // recorded that it folded that file in, merging it again would bring
    // back a failure that commit already resolved. Open warnings were copied
    // into the commit before the flag was written. A commit that has not
    // seen the file still takes identities it does not already have.
    if held_snapshot.generation == 0 && plan.absorbed_zero {
        return plan;
    }
    let stale = held_snapshot.generation > 0 && held_snapshot.generation <= plan.absorbed_held;
    if stale {
        return plan;
    }
    if held_snapshot.generation > plan.absorbed_held {
        // A newer side file is the commit the primary write did not finish.
        // Its retired set drops what that commit resolved, including a copy
        // that is still open in the older primary. Its pending set is kept,
        // even when the older primary had retired the same identity.
        apply_newer_held(&mut plan, held_snapshot);
        return plan;
    }
    add_missing(&mut plan, held_snapshot);
    plan
}

/// Adds side-file notices whose identities are not already open or retired.
fn add_missing(plan: &mut RestorePlan, held: &StoreSnapshot) {
    let mut pending_ids = identities_of(&plan.notices);
    let retired: HashSet<&str> = plan.retired.iter().map(String::as_str).collect();
    for notice in &held.notices {
        let ids = notice_identities(notice);
        let already = ids
            .iter()
            .all(|id| pending_ids.contains(id) || retired.contains(id.as_str()));
        if already {
            continue;
        }
        for id in &ids {
            pending_ids.insert(id.clone());
        }
        plan.notices.push(notice.clone());
        plan.held_contributed = true;
    }
}

/// Applies a newer side-file commit on top of a readable primary.
fn apply_newer_held(plan: &mut RestorePlan, held: &StoreSnapshot) {
    let held_pending = identities_of(&held.notices);
    let held_retired: HashSet<&str> = held.retired.iter().map(String::as_str).collect();
    plan.notices.retain(|notice| {
        let ids = notice_identities(notice);
        let covered = ids.iter().all(|id| held_retired.contains(id.as_str()));
        let reopened = ids.iter().any(|id| held_pending.contains(id));
        !covered || reopened
    });
    let mut retired: HashSet<String> = plan.retired.drain(..).collect();
    for id in &held.retired {
        if !held_pending.contains(id) {
            retired.insert(id.clone());
        }
    }
    for id in &held_pending {
        retired.remove(id);
    }
    plan.retired = retired.into_iter().collect();
    plan.retired.sort();
    add_missing(plan, held);
}

/// Identities of one notice: its dedup keys, or the kind and text when it
/// has none. A later snapshot uses these to tell "still open" from "dropped".
pub fn notice_identities(notice: &StoredNotice) -> Vec<String> {
    if notice.dedup.is_empty() {
        vec![format!("text:{}:{}", notice.kind.as_str(), notice.text)]
    } else {
        notice.dedup.clone()
    }
}

fn identities_of(notices: &[StoredNotice]) -> HashSet<String> {
    notices.iter().flat_map(notice_identities).collect()
}

/// `loaded` were restored. `pending` are still open. Identities that left
/// the queue are retired; identities that are open again are not.
pub fn retire_between(
    already_retired: &[String],
    loaded: &[StoredNotice],
    pending: &[StoredNotice],
) -> Vec<String> {
    let pending_ids = identities_of(pending);
    let mut retired: HashSet<String> = already_retired.iter().cloned().collect();
    for id in identities_of(loaded) {
        if !pending_ids.contains(&id) {
            retired.insert(id);
        }
    }
    for id in &pending_ids {
        retired.remove(id);
    }
    let mut out: Vec<String> = retired.into_iter().collect();
    out.sort();
    out
}

/// Writes the notices that must survive exit. An empty pending list is
/// still written when it records a generation or retired identities, so
/// deleting the file cannot forget that a failure was resolved.
/// A completely empty snapshot removes the file. A failure leaves the
/// previous file as it was.
pub fn write_store(path: &Path, snapshot: &StoreSnapshot) -> Result<(), String> {
    let pending: Vec<Stored> = snapshot
        .notices
        .iter()
        .filter(|notice| notice.class == NoticeClass::Attention && notice.kind.may_persist())
        .map(|notice| Stored {
            kind: notice.kind.as_str().to_string(),
            class: notice.class.as_str().to_string(),
            text: notice.text.clone(),
            dedup: notice.dedup.clone(),
        })
        .collect();
    let remember = snapshot.generation > 0
        || snapshot.absorbed_held > 0
        || snapshot.absorbed_zero
        || !snapshot.retired.is_empty();
    if pending.is_empty() && !remember {
        if path.exists() {
            std::fs::remove_file(path).map_err(|err| err.to_string())?;
        }
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|err| err.to_string())?;
    }
    let file = StoreFile {
        version: STORE_VERSION,
        generation: snapshot.generation,
        absorbed_held: snapshot.absorbed_held,
        absorbed_zero: snapshot.absorbed_zero,
        retired: snapshot.retired.clone(),
        pending,
    };
    let json = serde_json::to_string_pretty(&file).map_err(|err| err.to_string())?;
    write_file_atomically(path, json.as_bytes())
}

/// Where notices go when `pending-notices.json` itself cannot be read.
/// A different file, so writing it does not replace the original.
pub fn held_store_path(primary: &Path) -> PathBuf {
    let name = primary
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("pending-notices.json");
    let parent = primary
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    parent.join(format!("{name}.held"))
}

/// A free name for a damaged notice file.
///
/// `n == 0` is `{file}.corrupt`. Later tries are `{file}.{n}.corrupt`.
/// The number is a counter, not a clock, so two tries in the same second
/// do not share a path. Callers skip a name that already exists.
fn aside_name(path: &Path, n: u32) -> PathBuf {
    let name = path
        .file_name()
        .and_then(|file| file.to_str())
        .unwrap_or("notices");
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    if n == 0 {
        parent.join(format!("{name}.corrupt"))
    } else {
        // The counter, not the clock, keeps two copies from sharing a path.
        // A burst in the same second still gets a new name for each try.
        parent.join(format!("{name}.{n}.corrupt"))
    }
}

fn unreadable_or_aside(path: &Path) -> NoticeLoad {
    match set_aside(path) {
        Ok(aside) => NoticeLoad::Corrupt { aside },
        Err(error) => NoticeLoad::CorruptUnmoved {
            path: path.to_path_buf(),
            error,
        },
    }
}

/// Copies a damaged notice file to a new name, in 64KiB pieces, so a file
/// larger than [`STORE_MAX_BYTES`] is not loaded whole. An existing aside is
/// never opened. If no name can be taken, or the copy fails, the original
/// path is left as it was and the error is returned. The original path is
/// never returned as a successful aside.
fn set_aside(path: &Path) -> Result<PathBuf, String> {
    let mut last_error = String::from("no free aside name");
    for n in 0..10_000u32 {
        let aside = aside_name(path, n);
        if aside == path || aside.exists() {
            last_error = format!("aside name is already in use: {}", aside.display());
            continue;
        }
        match copy_new(path, &aside) {
            Ok(()) => {
                // The copy is durable. Removing the original is best effort:
                // if it fails, both copies exist and nothing was overwritten.
                let _ = std::fs::remove_file(path);
                return Ok(aside);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                last_error = err.to_string();
                continue;
            }
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(format!(
                    "permission denied while setting {} aside: {err}",
                    path.display()
                ));
            }
            Err(err) => {
                return Err(format!("could not set {} aside: {err}", path.display()));
            }
        }
    }
    Err(format!(
        "could not set {} aside after 10000 names: {last_error}",
        path.display()
    ))
}

/// Copies `src` to a new file `dest`. At most 64KiB is in memory at once.
/// `dest` is created only if it is absent. On failure the partial file is
/// removed and `src` is not.
fn copy_new(src: &Path, dest: &Path) -> std::io::Result<()> {
    use std::io::{Read, Write};
    let mut input = std::fs::File::open(src)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut output = options.open(dest)?;
    let mut buf = [0u8; 64 * 1024];
    let copied = loop {
        let n = match input.read(&mut buf) {
            Ok(0) => break Ok(()),
            Ok(n) => n,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => break Err(err),
        };
        if let Err(err) = output.write_all(&buf[..n]) {
            break Err(err);
        }
    };
    if let Err(err) = copied.and_then(|_| output.sync_all()) {
        drop(output);
        let _ = std::fs::remove_file(dest);
        return Err(err);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn success(text: &str) -> Post {
        Post {
            kind: NoticeKind::OrganizeDone,
            class: NoticeClass::Success,
            persist: false,
            text: text.to_string(),
            dedup: Dedup::None,
            suppress: false,
        }
    }

    fn attention(text: &str) -> Post {
        Post {
            kind: NoticeKind::RenameApply,
            class: NoticeClass::Attention,
            persist: true,
            text: text.to_string(),
            dedup: Dedup::None,
            suppress: false,
        }
    }

    fn orphan(text: &str, keys: &[&str], suppress: bool, attention_line: bool) -> Post {
        Post {
            kind: NoticeKind::RenameOrphan,
            class: if attention_line {
                NoticeClass::Attention
            } else {
                NoticeClass::Success
            },
            persist: attention_line,
            text: text.to_string(),
            dedup: Dedup::Lifetime(keys.iter().map(|key| (*key).to_string()).collect()),
            suppress,
        }
    }

    fn hide_orphan(on: bool) -> NoticeHide {
        NoticeHide { rename_orphan: on }
    }

    fn at(secs: u64) -> Instant {
        Instant::now() + Duration::from_secs(secs)
    }

    #[test]
    fn notices_stay_in_order_with_a_place_in_the_sequence() {
        let mut queue = NoticeQueue::default();
        assert!(queue.accept(success("first")));
        assert!(queue.accept(success("second")));
        assert!(queue.accept(attention("third")));
        assert_eq!(queue.place(), Some((1, 3)));
        assert_eq!(queue.front_text(), Some("first"));
        assert!(!queue.front_rendered());
        assert_eq!(queue.completed_count(), 0);

        let shown = at(10);
        assert_eq!(queue.paint_front_for_test(shown), Some("first".to_string()));
        assert!(queue.front_rendered());
        assert!(!queue.views()[1].rendered);
        assert!(!queue.views()[2].rendered);
        assert!(queue.complete_front());
        assert_eq!(queue.place(), Some((1, 2)));
        assert_eq!(queue.front_text(), Some("second"));
        assert!(!queue.front_rendered(), "the next one has not been painted");
        assert_eq!(queue.completed_count(), 1);
    }

    #[test]
    fn a_frame_that_does_not_paint_does_not_show_or_finish() {
        let mut queue = NoticeQueue::default();
        queue.accept(success("done"));
        assert!(!queue.complete_front());
        assert_eq!(queue.front_text(), Some("done"));
        assert!(!queue.close_elapsed(at(10_000)));
        assert!(!queue.front_rendered());
        assert_eq!(queue.completed_count(), 0);
        assert_eq!(queue.visible_len(), 1);
    }

    #[test]
    fn a_notice_waiting_behind_another_is_not_shown_or_closed() {
        let mut queue = NoticeQueue::default();
        queue.accept(success("front"));
        queue.accept(success("behind"));
        let shown = at(1);
        queue.paint_front_for_test(shown);
        assert!(!queue.views()[1].rendered);
        assert!(!queue.close_elapsed(shown + Duration::from_secs(7)));
        assert!(queue.close_elapsed(shown + SUCCESS_HOLD));
        assert_eq!(queue.front_text(), Some("behind"));
        assert!(!queue.front_rendered());
        assert_eq!(queue.completed_count(), 1);
        assert!(!queue.close_elapsed(shown + Duration::from_secs(10_000)));
    }

    #[test]
    fn attention_does_not_auto_close_and_a_success_waits_out_its_hold() {
        let mut queue = NoticeQueue::default();
        queue.accept(attention("failed"));
        let shown = at(3);
        queue.paint_front_for_test(shown);
        assert!(!queue.close_elapsed(shown + Duration::from_secs(3600)));
        assert_eq!(queue.front_text(), Some("failed"));
        assert_eq!(queue.completed_count(), 0);

        let mut queue = NoticeQueue::default();
        queue.accept(success("ok"));
        let shown = at(3);
        queue.paint_front_for_test(shown);
        assert!(!queue.close_elapsed(shown + Duration::from_secs(7)));
        assert!(queue.close_elapsed(shown + SUCCESS_HOLD));
        assert!(queue.front_text().is_none());
        assert_eq!(queue.completed_count(), 1);
    }

    #[test]
    fn hiding_is_not_a_shown_record_and_clearing_it_brings_the_notice_back() {
        let mut queue = NoticeQueue::default();
        assert!(queue.accept(orphan("restored notes", &["ok:1"], true, false)));
        assert!(queue.front_text().is_none());
        assert!(!queue.views()[0].rendered);
        assert_eq!(queue.completed_count(), 0);
        assert!(!queue.accept(orphan("restored notes", &["ok:1"], true, false)));
        assert_eq!(
            queue.views().len(),
            1,
            "the same result is not queued twice"
        );

        queue.apply_hide(&hide_orphan(false));
        assert_eq!(queue.front_text(), Some("restored notes"));
        assert!(!queue.front_rendered());
        assert_eq!(queue.completed_count(), 0);

        queue.paint_front_for_test(at(1));
        queue.apply_hide(&hide_orphan(true));
        assert!(queue.front_text().is_none());
        assert_eq!(queue.completed_count(), 0);
        assert!(queue.views()[0].rendered, "it really was painted before");
        queue.apply_hide(&hide_orphan(false));
        assert_eq!(queue.front_text(), Some("restored notes"));
        assert!(queue.front_rendered());
    }

    #[test]
    fn a_different_result_is_not_the_same_notice() {
        let mut queue = NoticeQueue::default();
        assert!(queue.accept(orphan("here", &["ok:here"], false, true)));
        assert!(queue.accept(orphan("there", &["ok:there"], false, true)));
        assert_eq!(queue.visible_len(), 2);
        assert_eq!(queue.place(), Some((1, 2)));
    }

    #[test]
    fn the_same_text_is_not_stacked_while_it_is_still_open() {
        let mut queue = NoticeQueue::default();
        let wait = || Post {
            kind: NoticeKind::OrganizeBlocked,
            class: NoticeClass::Attention,
            persist: false,
            text: "wait".into(),
            dedup: Dedup::WhileSameText,
            suppress: false,
        };
        assert!(queue.accept(wait()));
        assert!(!queue.accept(wait()));
        queue.paint_front_for_test(at(1));
        assert!(queue.complete_front());
        assert!(queue.accept(wait()));
    }

    #[test]
    fn exit_keeps_unfinished_attention_and_drops_success() {
        let mut queue = NoticeQueue::default();
        queue.accept(success("ok"));
        queue.accept(attention("could not rename"));
        queue.accept(orphan("aside", &["ok:q"], true, true));
        queue.accept(Post {
            kind: NoticeKind::RenameStepLimit,
            class: NoticeClass::Attention,
            persist: true,
            text: "11th".into(),
            dedup: Dedup::None,
            suppress: false,
        });
        queue.paint_front_for_test(at(1));
        assert!(
            queue.complete_front(),
            "the success was painted, then closed"
        );
        let kept = queue.for_exit();
        assert_eq!(kept.len(), 2);
        assert!(kept.iter().any(|n| n.text == "could not rename"));
        assert!(kept
            .iter()
            .any(|n| n.text == "aside" && n.dedup == vec!["ok:q"]));
        assert!(kept.iter().all(|n| n.class == NoticeClass::Attention));

        let mut again = NoticeQueue::default();
        again.restore(&kept, &hide_orphan(true));
        assert_eq!(again.front_text(), Some("could not rename"));
        assert!(again.views().iter().all(|view| !view.rendered));
        assert!(again
            .views()
            .iter()
            .any(|view| view.text == "aside" && view.suppressed));
        assert_eq!(again.completed_count(), 0);
        again.apply_hide(&hide_orphan(false));
        assert_eq!(again.front_text(), Some("could not rename"));
        assert_eq!(again.place(), Some((1, 2)));
        assert!(!again.accept(orphan("aside", &["ok:q"], false, true)));
    }

    #[test]
    fn a_finished_attention_notice_is_not_what_exit_writes() {
        let mut queue = NoticeQueue::default();
        queue.accept(attention("failed once"));
        queue.paint_front_for_test(at(1));
        assert!(queue.complete_front());
        assert!(queue.for_exit().is_empty());
        let mut again = NoticeQueue::default();
        again.restore(&[], &NoticeHide::default());
        assert!(again.front_text().is_none());
    }

    #[test]
    fn the_painted_line_shows_its_place_and_the_buttons() {
        let ctx = egui::Context::default();
        let mut queue = NoticeQueue::default();
        queue.accept(attention("needs you"));
        queue.accept(success("later"));
        let i18n = I18n::new(crate::config::Language::English);
        let heard = crate::ui_kit::heard(&ctx, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                queue.paint(ui, at(1), &i18n, &NoticeHide::default());
            });
        });
        let names: Vec<&str> = heard.iter().map(|(_, name, _)| name.as_str()).collect();
        assert!(names.contains(&"1/2"), "{names:?}");
        assert!(names.iter().any(|n| n.contains("needs you")), "{names:?}");
        assert!(names.contains(&"Close"), "{names:?}");
        assert!(names.contains(&"Next"), "{names:?}");
        assert!(queue.front_rendered());
        assert!(!queue.views()[1].rendered);
    }

    #[test]
    fn closing_from_the_button_finishes_only_the_painted_notice() {
        let ctx = egui::Context::default();
        let mut queue = NoticeQueue::default();
        queue.accept(success("one"));
        queue.accept(attention("two"));
        let i18n = I18n::new(crate::config::Language::Korean);
        let paint = |queue: &mut NoticeQueue, ctx: &egui::Context, events: Vec<egui::Event>| {
            let _ = ctx.run(frame_input(events), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    queue.paint(ui, at(1), &i18n, &NoticeHide::default());
                });
            });
        };
        paint(&mut queue, &ctx, Vec::new());
        let mut rects = Vec::new();
        for _ in 0..6 {
            paint(
                &mut queue,
                &ctx,
                vec![egui::Event::Key {
                    key: egui::Key::Tab,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: Default::default(),
                }],
            );
            if let Some(rect) = ctx
                .memory(|memory| memory.focused())
                .and_then(|id| ctx.read_response(id))
                .filter(|response| response.sense.click)
                .map(|response| response.rect)
            {
                if !rects.contains(&rect) {
                    rects.push(rect);
                }
            }
        }
        assert!(rects.len() >= 2, "close and next: {rects:?}");
        let pos = rects[0].center();
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        for event in [egui::Event::PointerMoved(pos), button(true), button(false)] {
            paint(&mut queue, &ctx, vec![event]);
        }
        assert_eq!(queue.front_text(), Some("two"));
        assert!(!queue.front_rendered(), "next has not been painted yet");
        assert_eq!(queue.completed_count(), 1);
        assert_eq!(queue.for_exit().len(), 1);
    }

    #[test]
    fn a_damaged_store_is_set_aside_and_a_success_in_it_is_not_restored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pending-notices.json");
        std::fs::write(&path, b"{not json").unwrap();
        let loaded = load_store(&path);
        let aside = match loaded {
            NoticeLoad::Corrupt { aside } => {
                assert_eq!(std::fs::read(&aside).unwrap(), b"{not json");
                assert!(!path.exists());
                aside
            }
            other => panic!("expected corrupt, got {other:?}"),
        };
        std::fs::write(&path, b"[1, 2").unwrap();
        let again = load_store(&path);
        match &again {
            NoticeLoad::Corrupt { aside: second } => {
                assert_ne!(second, &aside);
                assert_eq!(std::fs::read(&aside).unwrap(), b"{not json");
                assert_eq!(std::fs::read(second).unwrap(), b"[1, 2");
            }
            other => panic!("expected the second file set aside, got {other:?}"),
        }

        let good = r#"{"version":1,"pending":[
            {"kind":"rename_apply","class":"success","text":"ok","dedup":["ok:1"]},
            {"kind":"rename_apply","class":"attention","text":"left in place","dedup":["fail:2"]},
            {"kind":"nope","class":"attention","text":"ignored","dedup":[]},
            {"kind":"rename_step_limit","class":"attention","text":"11th","dedup":[]}
        ]}"#;
        std::fs::write(&path, good).unwrap();
        let NoticeLoad::Ready(snapshot) = load_store(&path) else {
            panic!("expected a readable file");
        };
        assert_eq!(snapshot.notices.len(), 1);
        assert_eq!(snapshot.notices[0].text, "left in place");
        let mut queue = NoticeQueue::default();
        let dir_files = std::fs::read_dir(dir.path()).unwrap().count();
        queue.restore(&snapshot.notices, &NoticeHide::default());
        assert_eq!(queue.front_text(), Some("left in place"));
        assert!(!queue.front_rendered());
        assert_eq!(
            std::fs::read_dir(dir.path()).unwrap().count(),
            dir_files,
            "restoring a notice does not create or move files"
        );
        write_store(
            &path,
            &StoreSnapshot {
                notices: queue.for_exit(),
                ..StoreSnapshot::empty()
            },
        )
        .unwrap();
        let round = std::fs::read_to_string(&path).unwrap();
        assert!(round.contains("left in place"));
        assert!(!round.contains("\"success\""));
        write_store(&path, &StoreSnapshot::empty()).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn three_damaged_copies_in_the_same_second_keep_every_byte() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pending-notices.json");
        let mut kept = Vec::new();
        for n in 0..4 {
            let body = format!("body-{n}");
            std::fs::write(&path, body.as_bytes()).unwrap();
            let NoticeLoad::Corrupt { aside } = load_store(&path) else {
                panic!("copy {n} was not set aside");
            };
            assert_eq!(std::fs::read(&aside).unwrap(), body.as_bytes(), "{aside:?}");
            assert!(!kept.contains(&aside), "reused {aside:?}");
            kept.push(aside);
        }
        assert!(kept.len() >= 3);
        for (n, aside) in kept.iter().enumerate() {
            assert_eq!(
                std::fs::read(aside).unwrap(),
                format!("body-{n}").into_bytes(),
                "an earlier aside was overwritten: {aside:?}"
            );
        }
        for n in 0..3u32 {
            let seeded = aside_name(&path, n);
            std::fs::write(&seeded, format!("seed-{n}")).unwrap();
        }
        std::fs::write(&path, b"fresh").unwrap();
        let NoticeLoad::Corrupt { aside } = load_store(&path) else {
            panic!("the fresh copy was not set aside");
        };
        assert_eq!(std::fs::read(&aside).unwrap(), b"fresh");
        for n in 0..3u32 {
            let seeded = aside_name(&path, n);
            assert_eq!(
                std::fs::read(&seeded).unwrap(),
                format!("seed-{n}").into_bytes(),
                "{seeded:?}"
            );
            assert_ne!(aside, seeded);
        }
    }

    #[test]
    fn a_later_success_answers_that_temps_failure_without_closing_it() {
        let mut queue = NoticeQueue::default();
        assert!(queue.accept(success("plain")));
        assert!(queue.accept(orphan("could not move a", &["fail:a"], false, true)));
        assert!(queue.accept(orphan("could not move b", &["fail:b"], false, true)));
        queue.paint_front_for_test(at(1));
        assert!(queue.complete_front());
        assert_eq!(queue.completed_count(), 1);
        assert_eq!(queue.resolved_count(), 0);

        assert!(queue.accept(orphan("restored a", &["ok:a"], false, false)));
        assert_eq!(queue.resolved_count(), 1);
        assert_eq!(
            queue.completed_count(),
            1,
            "answering a failure is not a user close"
        );
        let texts: Vec<String> = queue.views().into_iter().map(|view| view.text).collect();
        assert!(
            !texts.iter().any(|text| text.contains("could not move a")),
            "{texts:?}"
        );
        assert!(
            texts.iter().any(|text| text.contains("could not move b")),
            "{texts:?}"
        );
        assert!(queue
            .for_exit()
            .iter()
            .all(|notice| notice.text != "could not move a"));

        let saved = queue.for_exit();
        let mut again = NoticeQueue::default();
        again.restore(&saved, &NoticeHide::default());
        let restored: Vec<String> = again.views().into_iter().map(|view| view.text).collect();
        assert!(!restored
            .iter()
            .any(|text| text.contains("could not move a")));
        assert!(restored
            .iter()
            .any(|text| text.contains("could not move b")));
        assert_eq!(again.completed_count(), 0);

        assert!(queue.accept(orphan("could not move a again", &["fail:a"], false, true)));
        assert!(queue.views().iter().any(|view| view.text.contains("again")));
        assert_eq!(queue.completed_count(), 1);
    }

    #[test]
    fn a_second_failure_of_the_same_temp_keeps_the_open_failure() {
        let mut queue = NoticeQueue::default();
        assert!(queue.accept(orphan("could not move a", &["fail:a"], false, true)));
        assert!(!queue.accept(orphan("could not move a", &["fail:a"], false, true)));
        assert_eq!(queue.visible_len(), 1);
        assert_eq!(queue.completed_count(), 0);
        assert_eq!(queue.resolved_count(), 0);
    }

    /// Classification-still-running, the 11th rename step, and "found N
    /// conflicts" describe objects that exist only in this process. A failed
    /// move does not use those kinds: it stays in the exit file.
    #[test]
    fn session_only_attention_is_omitted_and_a_failed_move_is_not() {
        let mut queue = NoticeQueue::default();
        for (kind, text) in [
            (NoticeKind::OrganizeBlocked, "wait for classify"),
            (NoticeKind::RenameStepLimit, "11th was not added"),
            (NoticeKind::ConflictScan, "found 3 pairs"),
        ] {
            assert!(queue.accept(Post {
                kind,
                class: NoticeClass::Attention,
                persist: true,
                text: text.into(),
                dedup: Dedup::None,
                suppress: false,
            }));
        }
        // The save-failure warning asks not to be written: the write just failed.
        assert!(queue.accept(Post {
            kind: NoticeKind::NoticeStore,
            class: NoticeClass::Attention,
            persist: false,
            text: "could not save notices".into(),
            dedup: Dedup::None,
            suppress: false,
        }));
        assert!(queue.accept(Post {
            kind: NoticeKind::OrganizeDone,
            class: NoticeClass::Attention,
            persist: true,
            text: "could not move notes.txt".into(),
            dedup: Dedup::None,
            suppress: false,
        }));
        assert!(queue.accept(Post {
            kind: NoticeKind::ConflictResolved,
            class: NoticeClass::Attention,
            persist: true,
            text: "could not finish report.txt".into(),
            dedup: Dedup::None,
            suppress: false,
        }));
        let kept: Vec<String> = queue
            .for_exit()
            .into_iter()
            .map(|notice| notice.text)
            .collect();
        assert_eq!(
            kept,
            vec![
                "could not move notes.txt".to_string(),
                "could not finish report.txt".to_string(),
            ],
            "{kept:?}"
        );
    }

    fn snap(
        generation: u64,
        absorbed: u64,
        retired: &[&str],
        notices: Vec<StoredNotice>,
    ) -> StoreSnapshot {
        StoreSnapshot {
            generation,
            absorbed_held: absorbed,
            absorbed_zero: false,
            retired: retired.iter().map(|s| (*s).to_string()).collect(),
            notices,
        }
    }

    fn noted(text: &str, key: &str) -> StoredNotice {
        StoredNotice {
            kind: NoticeKind::RenameApply,
            class: NoticeClass::Attention,
            text: text.into(),
            dedup: vec![key.into()],
        }
    }

    #[test]
    fn a_newer_held_file_keeps_its_unique_warning_and_a_stale_one_does_not() {
        let primary = snap(
            2,
            1,
            &["fail:a"],
            vec![noted("still open other", "fail:other")],
        );
        let stale = snap(
            1,
            0,
            &[],
            vec![
                noted("could not move a", "fail:a"),
                noted("still open other", "fail:other"),
            ],
        );
        let planned = plan_restore(
            &NoticeLoad::Ready(primary.clone()),
            &NoticeLoad::Ready(stale),
        );
        let texts: Vec<&str> = planned.notices.iter().map(|n| n.text.as_str()).collect();
        assert_eq!(texts, vec!["still open other"]);
        assert!(!planned.held_contributed);

        let newer = snap(3, 0, &[], vec![noted("new warning", "fail:new")]);
        let planned = plan_restore(&NoticeLoad::Ready(primary), &NoticeLoad::Ready(newer));
        let texts: Vec<&str> = planned.notices.iter().map(|n| n.text.as_str()).collect();
        assert!(texts.contains(&"still open other"), "{texts:?}");
        assert!(texts.contains(&"new warning"), "{texts:?}");
        assert!(!texts.contains(&"could not move a"), "{texts:?}");
        assert!(planned.held_contributed);

        let only_held = snap(4, 0, &[], vec![noted("only beside", "fail:beside")]);
        let planned = plan_restore(&NoticeLoad::Unreadable, &NoticeLoad::Ready(only_held));
        assert!(planned.primary_unreadable);
        assert!(planned.primary_protected);
        assert_eq!(planned.notices[0].text, "only beside");
        assert!(planned.held_contributed);
    }

    #[test]
    fn a_damaged_file_left_in_place_is_protected_without_a_read_failure() {
        let held = snap(2, 0, &[], vec![noted("kept beside", "fail:beside")]);
        let planned = plan_restore(
            &NoticeLoad::CorruptUnmoved {
                path: PathBuf::from("pending-notices.json"),
                error: "could not set aside".into(),
            },
            &NoticeLoad::Ready(held),
        );
        assert!(planned.primary_protected);
        assert!(
            !planned.primary_unreadable,
            "failing to move a damaged file is not a read failure"
        );
        assert_eq!(planned.notices[0].text, "kept beside");
    }

    #[test]
    fn a_generation_zero_side_file_keeps_a_new_warning_until_it_is_absorbed() {
        let primary = snap(0, 0, &[], vec![noted("still open other", "fail:other")]);
        let held = snap(
            0,
            0,
            &[],
            vec![
                noted("could not move a", "fail:a"),
                noted("kept only in the side file", "fail:unique"),
            ],
        );
        let planned = plan_restore(
            &NoticeLoad::Ready(primary.clone()),
            &NoticeLoad::Ready(held.clone()),
        );
        let texts: Vec<&str> = planned.notices.iter().map(|n| n.text.as_str()).collect();
        assert!(texts.contains(&"still open other"), "{texts:?}");
        assert!(texts.contains(&"could not move a"), "{texts:?}");
        assert!(texts.contains(&"kept only in the side file"), "{texts:?}");
        assert!(planned.saw_generation_zero_held);
        assert!(!planned.absorbed_zero);

        let mut absorbed = primary.clone();
        absorbed.generation = 1;
        absorbed.absorbed_zero = true;
        absorbed.retired = vec!["fail:a".into()];
        absorbed.notices = vec![
            noted("still open other", "fail:other"),
            noted("kept only in the side file", "fail:unique"),
        ];
        let planned = plan_restore(&NoticeLoad::Ready(absorbed), &NoticeLoad::Ready(held));
        let texts: Vec<&str> = planned.notices.iter().map(|n| n.text.as_str()).collect();
        assert!(!texts.contains(&"could not move a"), "{texts:?}");
        assert!(texts.contains(&"still open other"), "{texts:?}");
        assert!(texts.contains(&"kept only in the side file"), "{texts:?}");
        assert_eq!(
            texts
                .iter()
                .filter(|text| text.contains("kept only"))
                .count(),
            1,
            "{texts:?}"
        );
    }

    #[test]
    fn a_newer_side_file_drops_a_failure_the_primary_still_has_open() {
        let primary = snap(
            1,
            0,
            &[],
            vec![
                noted("could not move a", "fail:a"),
                noted("still open other", "fail:other"),
            ],
        );
        let held = snap(
            2,
            0,
            &["fail:a"],
            vec![
                noted("still open other", "fail:other"),
                noted("could not move c", "fail:c"),
            ],
        );
        let planned = plan_restore(&NoticeLoad::Ready(primary), &NoticeLoad::Ready(held));
        let texts: Vec<&str> = planned.notices.iter().map(|n| n.text.as_str()).collect();
        assert!(!texts.contains(&"could not move a"), "{texts:?}");
        assert!(texts.contains(&"still open other"), "{texts:?}");
        assert!(texts.contains(&"could not move c"), "{texts:?}");
        assert!(planned.retired.iter().any(|id| id == "fail:a"));
    }

    #[test]
    fn a_directory_where_the_store_should_be_is_not_applied() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pending-notices.json");
        std::fs::create_dir(&path).unwrap();
        assert!(
            matches!(load_store(&path), NoticeLoad::CorruptUnmoved { .. }),
            "a directory is not moved or parsed as notices"
        );
        assert!(path.is_dir());
    }

    #[test]
    fn exhausted_aside_names_leave_the_original_and_every_backup() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pending-notices.json");
        for n in 0..10_000u32 {
            std::fs::write(aside_name(&path, n), format!("seed-{n}")).unwrap();
        }
        std::fs::write(&path, b"ORIGINAL").unwrap();
        match load_store(&path) {
            NoticeLoad::CorruptUnmoved { path: left, error } => {
                assert_eq!(left, path);
                assert!(
                    error.contains("10000"),
                    "the failure says the names ran out: {error}"
                );
            }
            other => panic!("expected an explicit aside failure, got {other:?}"),
        }
        assert_eq!(std::fs::read(&path).unwrap(), b"ORIGINAL");
        assert_eq!(std::fs::read(aside_name(&path, 0)).unwrap(), b"seed-0");
        assert_eq!(
            std::fs::read(aside_name(&path, 9_999)).unwrap(),
            b"seed-9999"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_permission_error_does_not_replace_the_original_or_an_existing_backup() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pending-notices.json");
        let backup = aside_name(&path, 0);
        std::fs::write(&backup, b"KEEP-BACKUP").unwrap();
        std::fs::write(&path, b"ORIGINAL").unwrap();
        let Some(_readonly) = crate::test_perm::readonly_dir_or_skip(
            dir.path(),
            "a_permission_error_does_not_replace_the_original_or_an_existing_backup",
        ) else {
            return;
        };
        let loaded = load_store(&path);
        let mut frozen = std::fs::metadata(dir.path()).unwrap().permissions();
        frozen.set_mode(0o755);
        std::fs::set_permissions(dir.path(), frozen).unwrap();
        match loaded {
            NoticeLoad::CorruptUnmoved { path: left, error } => {
                assert_eq!(left, path);
                assert!(
                    error.contains("permission"),
                    "the failure names the permission error: {error}"
                );
            }
            other => panic!("expected a permission failure, got {other:?}"),
        }
        assert_eq!(std::fs::read(&path).unwrap(), b"ORIGINAL");
        assert_eq!(std::fs::read(&backup).unwrap(), b"KEEP-BACKUP");
    }

    #[test]
    fn an_oversized_notice_file_is_copied_aside_without_being_parsed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pending-notices.json");
        let mut body = vec![b'x'; STORE_MAX_BYTES as usize + 1];
        body[0] = b'{';
        std::fs::write(&path, &body).unwrap();
        let NoticeLoad::Corrupt { aside } = load_store(&path) else {
            panic!("the oversized file should be set aside, not parsed");
        };
        assert_eq!(std::fs::read(&aside).unwrap(), body);
        assert!(!path.exists());
    }

    #[test]
    fn a_store_failure_is_shown_before_a_success_and_does_not_finish_it() {
        let mut queue = NoticeQueue::default();
        assert!(queue.accept(success("organized fine")));
        queue.paint_front_for_test(at(1));
        assert!(queue.accept(Post {
            kind: NoticeKind::NoticeStore,
            class: NoticeClass::Attention,
            persist: false,
            text: "could not write the notice file".into(),
            dedup: Dedup::WhileSameText,
            suppress: false,
        }));
        assert_eq!(queue.front_text(), Some("could not write the notice file"));
        let texts: Vec<String> = queue.views().into_iter().map(|view| view.text).collect();
        assert_eq!(
            texts,
            vec![
                "could not write the notice file".to_string(),
                "organized fine".to_string(),
            ]
        );
        assert!(queue.views()[1].rendered, "the success was already painted");
        assert_eq!(queue.completed_count(), 0);
        queue.apply_hide(&hide_orphan(true));
        assert_eq!(queue.front_text(), Some("could not write the notice file"));
        assert!(!queue.close_elapsed(at(10_000)));
        assert_eq!(queue.completed_count(), 0);
        assert!(queue
            .views()
            .iter()
            .any(|view| view.text == "organized fine"));
    }

    impl NoticeQueue {
        fn paint_front_for_test(&mut self, now: Instant) -> Option<String> {
            self.apply_hide(&NoticeHide::default());
            let index = self.front_index()?;
            if self.items[index].rendered_at.is_none() {
                self.items[index].rendered_at = Some(now);
            }
            self.items[index].rendered = true;
            Some(self.items[index].text.clone())
        }
    }

    fn frame_input(events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 400.0),
            )),
            events,
            ..Default::default()
        }
    }
}
