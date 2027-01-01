//! One “resolve for me” pass, and putting that pass back.
//!
//! The conflict window calls [`apply_one`] for each name still waiting.
//! Folders are merged the way Explorer merges them: a file that is not
//! already in the destination is copied or moved, and a file that is there
//! is handed to [`crate::conflict_resolve::decide`]. The loser is moved into
//! that file's own folder `.conflicts`, never deleted.
//!
//! A directory named `.conflicts` (any ASCII case) is not opened for that
//! decision, whether it is the conflict item itself or a child of a merge.
//! If the destination has no such directory, the whole tree is copied or
//! moved as one item. If it already has one, the incoming tree is kept under
//! the same `name_1` suffix as Keep both, and the files inside neither tree
//! are compared. Children with that name are applied after the other names
//! in the same folder, so a loser parked into `.conflicts` this pass is not
//! inside the snapshot of a tree this pass also moved. A symlink, and on
//! Windows any reparse point, is not passed to `decide` and is not followed:
//! the link itself is created again at the new path. A dangling link is
//! still only a link. If the link cannot be created, the source stays and
//! the pair fails.
//!
//! A cut whose source file loses moves that source into the destination
//! folder's `.conflicts`. A copy whose source loses does nothing. When the
//! source wins, the destination file is parked first and the copy or move
//! runs second. If the second step fails, the parked file is renamed back
//! onto its old name before the error is returned.
//!
//! Same-second identical files are left where they are, including on a cut:
//! the source file is not removed. After a cut merge, a source folder that
//! has nothing left in it is removed. A folder that still has a skipped file
//! stays. The pinned merge removes that empty folder through the pin
//! directory handle (`unlinkat` with `AT_REMOVEDIR`, or a Windows file id
//! and `FILE_DISPOSITION_INFO`). It does not call `remove_dir_all`. A link
//! on any component of that delete is refused.

use crate::conflict_resolve::{
    decide, decide_open, metadata_is_link, metadata_is_real_dir, move_into_conflicts,
    transfer_no_replace, AutoOutcome, AutoWinner, CONFLICTS_DIR_NAME,
};
use crate::fs_engine::{
    destination_is_inside_source, lexical_destination_inside_source, CopyReport, EntryStamp,
    COPIED_INTO_ITSELF,
};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// How many file pairs took each automatic outcome. A file that was simply
/// copied or moved, because the destination did not have that name, is not
/// counted here.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Counts {
    pub moved: usize,
    pub skipped_same: usize,
    pub kept_both: usize,
    pub created_fallback: usize,
}

/// What one pass changed, so a later undo can put it back.
#[derive(Debug, Default)]
pub(crate) struct AutoUndo {
    placed: Vec<Placed>,
    parked: Vec<Parked>,
    /// `.conflicts` directories this pass created. An empty one is removed
    /// on undo. A directory that was already there is not in this list.
    created_conflicts_dirs: Vec<MadeDir>,
}

/// A directory created under the pin. `pin` is set when the directory was
/// made through the pin handle. Undo removes it through that handle.
#[derive(Debug)]
struct MadeDir {
    path: PathBuf,
    pin: Option<PinAnchor>,
}

/// Where a pinned write lives, relative to the pin folder.
#[derive(Clone, Debug)]
struct PinAnchor {
    folder: PathBuf,
    steps: Vec<crate::pinned_write::RelStep>,
}

#[derive(Debug)]
struct Placed {
    path: PathBuf,
    stamp: Option<EntryStamp>,
    kind: PlacedKind,
    /// Set when this file was written through the pin handle.
    pin: Option<PinAnchor>,
    /// Move back onto this pin name instead of `restore_to`.
    restore_pin: Option<PinAnchor>,
}

#[derive(Debug)]
enum PlacedKind {
    /// A file or a link. `restore_to` is the cut's old path. A copy has none
    /// and undo deletes the file when it is still the one that was written.
    File { restore_to: Option<PathBuf> },
    /// A directory copied or moved as one tree.
    Tree {
        restore_to: Option<PathBuf>,
        nodes: Vec<(PathBuf, EntryStamp)>,
        /// Child stamps taken from pin handles. Undo checks each one before
        /// moving the tree. Empty when the tree was not placed through a pin.
        pin_nodes: Vec<(Vec<crate::pinned_write::RelStep>, EntryStamp)>,
        file_count: usize,
    },
}

#[derive(Debug)]
struct Parked {
    path: PathBuf,
    original: PathBuf,
    stamp: Option<EntryStamp>,
    pin: Option<PinAnchor>,
    original_pin: Option<PinAnchor>,
}

/// Counts, the undo record, and the `.conflicts` folders this pass used.
#[derive(Debug, Default)]
pub(crate) struct Book {
    pub counts: Counts,
    pub undo: AutoUndo,
    /// The first destination folder, in the order pairs were applied, whose
    /// `.conflicts` received a loser.
    pub conflicts_dir: Option<PathBuf>,
    /// Every `.conflicts` folder that received a loser, first one first.
    pub conflicts_dirs: Vec<PathBuf>,
}

/// Park failed, so the destination file was left where it was.
pub(crate) const PARK_FAILED: &str = "the existing file could not be parked in .conflicts";

/// Result of undoing one pass.
#[derive(Debug)]
pub(crate) struct UndoOutcome {
    pub restored: usize,
    pub skipped_names: Vec<String>,
    pub retry: Option<AutoUndo>,
}

impl AutoUndo {
    pub(crate) fn has_work(&self) -> bool {
        !self.placed.is_empty()
            || !self.parked.is_empty()
            || !self.created_conflicts_dirs.is_empty()
    }
}

/// Apply one conflict. Folders are merged. Files are decided by modified time,
/// or by creation time when `use_created` is set.
pub(crate) fn apply_one(
    source: &Path,
    dest: &Path,
    is_move: bool,
    use_created: bool,
    book: &mut Book,
) -> Result<(), CopyReport> {
    if destination_is_inside_source(source, dest) {
        return Err(CopyReport::from(COPIED_INTO_ITSELF));
    }
    let src_meta = symlink_meta(source)?;
    let dst_meta = symlink_meta(dest)?;
    // The item itself may be named `.conflicts`. That is the same opaque
    // tree as a child of that name: never open it and judge the files inside.
    let name = source.file_name().unwrap_or_default();
    if is_conflicts_dir_name(name) && is_real_dir(&src_meta) {
        return transfer_opaque(source, dest, is_move, book);
    }
    if is_real_dir(&src_meta) && is_real_dir(&dst_meta) {
        return merge_dirs(source, dest, is_move, use_created, book);
    }
    // A folder against a file cannot share a name, and a link or a Windows
    // reparse point must not be followed. Keep the incoming item beside the
    // one that is already there.
    if is_real_dir(&src_meta)
        || is_real_dir(&dst_meta)
        || is_link_like(&src_meta)
        || is_link_like(&dst_meta)
    {
        return keep_both(source, dest, is_move, book);
    }
    resolve_files(source, dest, is_move, use_created, book)
}

/// Manual Replace of two plain files. The source always wins. The destination
/// file is moved into its own folder's `.conflicts` first, the same park
/// [`source_wins`] uses, and the undo record is the same [`Book`].
pub(crate) fn overwrite_plain_file(
    source: &Path,
    dest: &Path,
    is_move: bool,
    book: &mut Book,
) -> Result<(), CopyReport> {
    if destination_is_inside_source(source, dest) {
        return Err(CopyReport::from(COPIED_INTO_ITSELF));
    }
    source_wins(source, dest, is_move, book)
}

/// Park a destination file that a folder merge is about to replace.
/// The parked path is returned so a failed place can put it back.
pub(crate) fn park_replaced(dest: &Path, book: &mut Book) -> Result<PathBuf, CopyReport> {
    let parent = parent_of(dest)?;
    park_loser(dest, &parent, book)
}

/// Record a name that landed at `dest` during a manual overwrite or merge.
/// `restore_to` is the cut's old path. A copy has none.
pub(crate) fn note_placed(book: &mut Book, dest: &Path, restore_to: Option<PathBuf>) {
    remember_placed(book, dest, restore_to);
}

/// After a parked destination was replaced, remember the `.conflicts` folder
/// the open button uses.
pub(crate) fn note_parked_replace(book: &mut Book, dest: &Path, restore_to: Option<PathBuf>) {
    remember_placed(book, dest, restore_to);
    if let Ok(parent) = parent_of(dest) {
        remember_conflicts(book, &parent);
    }
}

/// The destination is already in `.conflicts` and the place failed. Put the
/// parked file back when the old name is free. The returned report is the
/// one the caller shows.
pub(crate) fn abandon_parked(
    book: &mut Book,
    parked: &Path,
    original: &Path,
    err: CopyReport,
) -> CopyReport {
    let parent = original
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(original);
    abandon_place(book, parent, parked, original, err)
}

/// Manual Replace while the pin directory handle stays open. A destination
/// file is parked through that handle before the source is placed. A
/// directory destination stays the refusal [`crate::pinned_write::PinnedWrite::commit`]
/// already returned.
pub(crate) fn overwrite_pinned(
    write: crate::pinned_write::PinnedWrite,
    source: &Path,
    source_steps: Option<Vec<crate::pinned_write::RelStep>>,
    dest: &Path,
    is_move: bool,
    book: &mut Book,
) -> Result<(), CopyReport> {
    crate::pinned_write::take_pinned_gap();
    if lexical_destination_inside_source(source, dest) {
        return Err(CopyReport::from(COPIED_INTO_ITSELF));
    }
    let (session, steps) = write.into_session();
    overwrite_pinned_file(
        &session,
        source,
        source_steps.as_deref(),
        dest,
        &steps,
        is_move,
        book,
    )
    .map_err(fail_report)
}

fn overwrite_pinned_file(
    session: &crate::pinned_write::PinSession,
    source: &Path,
    source_steps: Option<&[crate::pinned_write::RelStep]>,
    dest: &Path,
    dest_steps: &[crate::pinned_write::RelStep],
    is_move: bool,
    book: &mut Book,
) -> Result<(), crate::pinned_write::Fail> {
    use crate::pinned_write::{Fail, Node};
    let source_is_file = if let Some(steps) = source_steps {
        match session.classify(steps)? {
            Node::Link => return Err(Fail::Link),
            Node::File => true,
            Node::Dir | Node::Missing => false,
        }
    } else {
        if parent_has_link(source) {
            return Err(Fail::Link);
        }
        let meta = fs::symlink_metadata(source).map_err(|err| Fail::Copy(io_report(err)))?;
        if is_link_like(&meta) {
            return Err(Fail::Link);
        }
        meta.is_file()
    };
    if !source_is_file {
        return Err(Fail::Unreadable);
    }
    match session.classify(dest_steps)? {
        Node::Link => Err(Fail::Link),
        Node::Dir => Err(Fail::Unreadable),
        Node::Missing => {
            place_and_remember(
                session,
                source,
                source_steps,
                dest,
                dest_steps,
                is_move,
                book,
            )?;
            Ok(())
        }
        Node::File => {
            let parked = park_pinned(session, dest, dest_steps, book)?;
            if fail_place_now(dest) {
                let err = Fail::Copy(CopyReport::from("could not put the winning file in place"));
                return Err(restore_pinned_park(session, book, &parked, dest_steps, err));
            }
            if let Err(err) = place_and_remember(
                session,
                source,
                source_steps,
                dest,
                dest_steps,
                is_move,
                book,
            ) {
                return Err(restore_pinned_park(session, book, &parked, dest_steps, err));
            }
            Ok(())
        }
    }
}

pub(crate) fn undo_pass(bundle: AutoUndo) -> UndoOutcome {
    let mut restored = 0usize;
    let mut skipped_names = Vec::new();
    let mut skipped_placed = Vec::new();
    let mut skipped_parked = Vec::new();
    let parked_records = bundle.parked;
    let mut held_copies = Vec::new();
    for placed in bundle.placed {
        // A copy occupies the name the parked file must take back. If that
        // parked file is gone, deleting the copy would leave the name empty.
        if copy_parked_backup_missing(&placed, &parked_records) {
            skipped_names.push(file_name(&placed.path));
            held_copies.push(placed.path.clone());
            skipped_placed.push(placed);
            continue;
        }
        match undo_placed(&placed) {
            Ok(n) => restored += n,
            Err(()) => {
                skipped_names.push(file_name(&placed.path));
                skipped_placed.push(placed);
            }
        }
    }
    for parked in parked_records {
        if held_copies.iter().any(|path| path == &parked.original)
            && fs::symlink_metadata(&parked.path).is_err()
        {
            skipped_parked.push(parked);
            continue;
        }
        match undo_parked(&parked) {
            Ok(()) => restored += 1,
            Err(()) => {
                skipped_names.push(file_name(&parked.path));
                skipped_parked.push(parked);
            }
        }
    }
    let mut kept_dirs = Vec::new();
    for dir in bundle.created_conflicts_dirs.into_iter().rev() {
        let removed = if let Some(pin) = &dir.pin {
            remove_pinned_dir(pin)
        } else {
            remove_if_empty_dir(&dir.path)
        };
        if !removed && dir_exists(&dir.path) {
            kept_dirs.push(dir);
        }
    }
    let retry = if skipped_placed.is_empty() && skipped_parked.is_empty() {
        None
    } else {
        Some(AutoUndo {
            placed: skipped_placed,
            parked: skipped_parked,
            created_conflicts_dirs: kept_dirs,
        })
    };
    UndoOutcome {
        restored,
        skipped_names,
        retry,
    }
}

fn merge_dirs(
    source: &Path,
    dest: &Path,
    is_move: bool,
    use_created: bool,
    book: &mut Book,
) -> Result<(), CopyReport> {
    for child in read_children(source)? {
        let name = child.file_name().unwrap_or_default();
        let dest_child = dest.join(name);
        let meta = symlink_meta(&child)?;
        if is_conflicts_dir_name(name) && is_real_dir(&meta) {
            transfer_opaque(&child, &dest_child, is_move, book)?;
            continue;
        }
        match fs::symlink_metadata(&dest_child) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                transfer_new(&child, &dest_child, is_move, book)?;
            }
            Err(err) => return Err(io_report(err)),
            Ok(dst_meta) => {
                if is_real_dir(&meta) && is_real_dir(&dst_meta) {
                    merge_dirs(&child, &dest_child, is_move, use_created, book)?;
                } else if is_real_dir(&meta)
                    || is_real_dir(&dst_meta)
                    || is_link_like(&meta)
                    || is_link_like(&dst_meta)
                {
                    keep_both(&child, &dest_child, is_move, book)?;
                } else {
                    resolve_files(&child, &dest_child, is_move, use_created, book)?;
                }
            }
        }
    }
    if is_move {
        remove_if_empty_dir(source);
    }
    Ok(())
}

/// `.conflicts` is one item. Its contents are not passed to `decide`.
fn transfer_opaque(
    source: &Path,
    dest: &Path,
    is_move: bool,
    book: &mut Book,
) -> Result<(), CopyReport> {
    if fs::symlink_metadata(dest).is_err() {
        transfer_new(source, dest, is_move, book)
    } else {
        keep_both(source, dest, is_move, book)
    }
}

fn resolve_files(
    source: &Path,
    dest: &Path,
    is_move: bool,
    use_created: bool,
    book: &mut Book,
) -> Result<(), CopyReport> {
    let outcome =
        decide(source, dest, use_created).map_err(|err| CopyReport::from(err.to_string()))?;
    if fallback_of(outcome) {
        book.counts.created_fallback += 1;
    }
    match outcome {
        AutoOutcome::Winner {
            winner: AutoWinner::Source,
            ..
        } => source_wins(source, dest, is_move, book),
        AutoOutcome::Winner {
            winner: AutoWinner::Dest,
            ..
        } => dest_wins(source, dest, is_move, book),
        AutoOutcome::SameSkip { .. } => {
            book.counts.skipped_same += 1;
            Ok(())
        }
        AutoOutcome::KeepBoth { .. } => keep_both(source, dest, is_move, book),
    }
}

fn source_wins(
    source: &Path,
    dest: &Path,
    is_move: bool,
    book: &mut Book,
) -> Result<(), CopyReport> {
    let parent = parent_of(dest)?;
    let parked = park_loser(dest, &parent, book)?;
    if fail_place_now(dest) {
        return Err(abandon_place(
            book,
            &parent,
            &parked,
            dest,
            CopyReport::from("could not put the winning file in place"),
        ));
    }
    let placed = place(source, dest, is_move);
    if let Err(err) = placed {
        return Err(abandon_place(book, &parent, &parked, dest, err));
    }
    remember_placed(book, dest, is_move.then(|| source.to_path_buf()));
    remember_conflicts(book, &parent);
    book.counts.moved += 1;
    Ok(())
}

fn dest_wins(source: &Path, dest: &Path, is_move: bool, book: &mut Book) -> Result<(), CopyReport> {
    if !is_move {
        return Ok(());
    }
    let parent = parent_of(dest)?;
    park_loser(source, &parent, book)?;
    remember_conflicts(book, &parent);
    book.counts.moved += 1;
    Ok(())
}

fn keep_both(source: &Path, dest: &Path, is_move: bool, book: &mut Book) -> Result<(), CopyReport> {
    let unique = unique_name(dest)?;
    transfer_new(source, &unique, is_move, book)?;
    book.counts.kept_both += 1;
    Ok(())
}

fn transfer_new(
    source: &Path,
    dest: &Path,
    is_move: bool,
    book: &mut Book,
) -> Result<(), CopyReport> {
    place(source, dest, is_move)?;
    remember_placed(book, dest, is_move.then(|| source.to_path_buf()));
    Ok(())
}

/// The destination file is already in `.conflicts`. Put it back, or leave it
/// there when the old name cannot be taken. The place error is what the
/// caller reports when the restore works.
fn abandon_place(
    book: &mut Book,
    parent: &Path,
    parked: &Path,
    original: &Path,
    err: CopyReport,
) -> CopyReport {
    match restore_over_partial(parked, original) {
        Ok(()) => {
            forget_park(book, parked);
            err
        }
        Err(restore) => {
            remember_conflicts(book, parent);
            book.counts.moved += 1;
            CopyReport::from(format!("{err}; {restore}"))
        }
    }
}

fn park_loser(loser: &Path, dest_dir: &Path, book: &mut Book) -> Result<PathBuf, CopyReport> {
    let conflicts = dest_dir.join(CONFLICTS_DIR_NAME);
    let created = fs::symlink_metadata(&conflicts).is_err();
    let parked = match move_into_conflicts(loser, dest_dir) {
        Ok(parked) => parked,
        Err(_) => {
            if created {
                let _ = remove_if_empty_dir(&conflicts);
            }
            return Err(CopyReport::from(PARK_FAILED));
        }
    };
    if created {
        book.undo.created_conflicts_dirs.push(MadeDir {
            path: conflicts,
            pin: None,
        });
    }
    book.undo.parked.push(Parked {
        path: parked.clone(),
        original: loser.to_path_buf(),
        stamp: EntryStamp::capture(&parked),
        pin: None,
        original_pin: None,
    });
    Ok(parked)
}

fn forget_park(book: &mut Book, parked: &Path) {
    if book
        .undo
        .parked
        .last()
        .is_some_and(|item| item.path == parked)
    {
        book.undo.parked.pop();
    } else {
        book.undo.parked.retain(|item| item.path != parked);
    }
    if let Some(dir) = parked.parent() {
        if book
            .undo
            .created_conflicts_dirs
            .iter()
            .any(|made| made.path == dir)
            && remove_if_empty_dir(dir)
        {
            book.undo
                .created_conflicts_dirs
                .retain(|made| made.path != dir);
        }
    }
}

fn remember_conflicts(book: &mut Book, parent: &Path) {
    remember_conflicts_path(book, parent);
}

fn remember_placed(book: &mut Book, path: &Path, restore_to: Option<PathBuf>) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if is_real_dir(&meta) {
        let nodes = snapshot_tree(path);
        let file_count = nodes
            .iter()
            .filter(|(node, _)| fs::symlink_metadata(node).is_ok_and(|meta| !is_real_dir(&meta)))
            .count();
        book.undo.placed.push(Placed {
            path: path.to_path_buf(),
            stamp: EntryStamp::capture(path),
            kind: PlacedKind::Tree {
                restore_to,
                nodes,
                pin_nodes: Vec::new(),
                file_count,
            },
            pin: None,
            restore_pin: None,
        });
    } else {
        book.undo.placed.push(Placed {
            path: path.to_path_buf(),
            stamp: EntryStamp::capture(path),
            kind: PlacedKind::File { restore_to },
            pin: None,
            restore_pin: None,
        });
    }
}

fn copy_parked_backup_missing(placed: &Placed, parked: &[Parked]) -> bool {
    let copy = matches!(&placed.kind, PlacedKind::File { restore_to: None })
        && placed.restore_pin.is_none();
    copy && parked
        .iter()
        .any(|item| item.original == placed.path && fs::symlink_metadata(&item.path).is_err())
}

fn undo_placed(placed: &Placed) -> Result<usize, ()> {
    if placed.pin.is_some() {
        return undo_placed_pin(placed);
    }
    match &placed.kind {
        PlacedKind::File { restore_to } => {
            if !unchanged(placed.stamp.as_ref(), &placed.path) {
                return Err(());
            }
            match restore_to {
                Some(origin) => {
                    move_onto_free(&placed.path, origin)?;
                    Ok(1)
                }
                None => {
                    // A copy occupies the name the parked file must take back.
                    // `remove_copy` does not look at parents. Deleting through
                    // a symlink or a reparse point, then skipping the restore
                    // in `move_onto_free`, would leave that name empty.
                    if parent_has_link(&placed.path) {
                        return Err(());
                    }
                    remove_copy(&placed.path)?;
                    Ok(1)
                }
            }
        }
        PlacedKind::Tree {
            restore_to,
            nodes,
            pin_nodes: _,
            file_count,
        } => {
            if !tree_intact(placed.stamp.as_ref(), &placed.path, nodes) {
                return Err(());
            }
            match restore_to {
                Some(origin) => move_onto_free(&placed.path, origin)?,
                None => {
                    if parent_has_link(&placed.path) {
                        return Err(());
                    }
                    let mut deleted = false;
                    crate::conflict_resolve::remove_tree(&placed.path, &mut deleted)
                        .map_err(|_| ())?;
                }
            }
            Ok((*file_count).max(1))
        }
    }
}

fn undo_parked(parked: &Parked) -> Result<(), ()> {
    if parked.pin.is_some() {
        return undo_parked_pin(parked);
    }
    if !unchanged(parked.stamp.as_ref(), &parked.path) {
        return Err(());
    }
    move_onto_free(&parked.path, &parked.original)
}

fn open_pin(anchor: &PinAnchor) -> Result<crate::pinned_write::PinSession, ()> {
    crate::pinned_write::PinSession::open(&anchor.folder).map_err(|_| ())
}

fn stamp_matches(stamp: Option<&EntryStamp>, file: &std::fs::File) -> bool {
    stamp.is_some_and(|stamp| stamp.matches_handle(file))
}

fn undo_placed_pin(placed: &Placed) -> Result<usize, ()> {
    let pin = placed.pin.as_ref().ok_or(())?;
    let session = open_pin(pin)?;
    let file = session.open_leaf(&pin.steps).map_err(|_| ())?;
    if !stamp_matches(placed.stamp.as_ref(), &file) {
        return Err(());
    }
    drop(file);
    if let PlacedKind::Tree { pin_nodes, .. } = &placed.kind {
        for (steps, stamp) in pin_nodes {
            let child = session.open_leaf(steps).map_err(|_| ())?;
            if !stamp.matches_handle(&child) {
                return Err(());
            }
        }
    }
    let moved_back = if let Some(back) = &placed.restore_pin {
        session.move_name(&pin.steps, &back.steps).map_err(|_| ())?;
        true
    } else if let Some(origin) = restore_path(&placed.kind) {
        if fs::symlink_metadata(origin).is_ok() {
            return Err(());
        }
        let moved = session.rename_out(&pin.steps, origin).map_err(|_| ())?;
        if !moved {
            return Err(());
        }
        true
    } else {
        false
    };
    if moved_back {
        return Ok(file_count_of(&placed.kind));
    }
    match &placed.kind {
        PlacedKind::File { .. } => {
            session.remove_file(&pin.steps).map_err(|_| ())?;
            Ok(1)
        }
        // A copied tree is recorded as its files, so this arm is a move that
        // had nowhere to return. Removing the directory through a path is
        // not a fallback.
        PlacedKind::Tree { .. } => Err(()),
    }
}

fn restore_path(kind: &PlacedKind) -> Option<&Path> {
    match kind {
        PlacedKind::File { restore_to } | PlacedKind::Tree { restore_to, .. } => {
            restore_to.as_deref()
        }
    }
}

fn file_count_of(kind: &PlacedKind) -> usize {
    match kind {
        PlacedKind::File { .. } => 1,
        PlacedKind::Tree { file_count, .. } => *file_count,
    }
}

fn undo_parked_pin(parked: &Parked) -> Result<(), ()> {
    let pin = parked.pin.as_ref().ok_or(())?;
    let session = open_pin(pin)?;
    let file = session.open_leaf(&pin.steps).map_err(|_| ())?;
    if !stamp_matches(parked.stamp.as_ref(), &file) {
        return Err(());
    }
    drop(file);
    if let Some(original) = &parked.original_pin {
        session
            .move_name(&pin.steps, &original.steps)
            .map_err(|_| ())
    } else if fs::symlink_metadata(&parked.original).is_ok() {
        Err(())
    } else {
        let moved = session
            .rename_out(&pin.steps, &parked.original)
            .map_err(|_| ())?;
        if moved {
            Ok(())
        } else {
            Err(())
        }
    }
}

fn remove_pinned_dir(pin: &PinAnchor) -> bool {
    let Ok(session) = open_pin(pin) else {
        return false;
    };
    session.remove_empty_dir(&pin.steps).is_ok()
}

fn unchanged(stamp: Option<&EntryStamp>, path: &Path) -> bool {
    stamp.is_some_and(|stamp| stamp.unchanged(path))
}

fn tree_intact(
    root_stamp: Option<&EntryStamp>,
    root: &Path,
    nodes: &[(PathBuf, EntryStamp)],
) -> bool {
    if !unchanged(root_stamp, root) {
        return false;
    }
    let now = snapshot_tree(root);
    if now.len() != nodes.len() {
        return false;
    }
    nodes.iter().all(|(path, stamp)| stamp.unchanged(path))
}

fn move_onto_free(src: &Path, dst: &Path) -> Result<(), ()> {
    if fs::symlink_metadata(dst).is_ok() {
        return Err(());
    }
    // `create_dir_all` follows a symlink or a junction that replaced a parent
    // after the pass. A link anywhere on the way is a skip, not a write
    // through that link.
    if parent_has_link(dst) {
        return Err(());
    }
    if let Some(parent) = dst.parent() {
        if !parent.as_os_str().is_empty() && fs::symlink_metadata(parent).is_err() {
            fs::create_dir_all(parent).map_err(|_| ())?;
        }
    }
    transfer_no_replace(src, dst, true).map_err(|_| ())
}

fn parent_has_link(dst: &Path) -> bool {
    let Some(parent) = dst.parent() else {
        return false;
    };
    let mut acc = PathBuf::new();
    for comp in parent.components() {
        match comp {
            std::path::Component::Prefix(_) | std::path::Component::RootDir => {
                acc.push(comp);
                continue;
            }
            std::path::Component::CurDir => continue,
            _ => acc.push(comp),
        }
        if fs::symlink_metadata(&acc).is_ok_and(|meta| is_link_like(&meta)) {
            return true;
        }
    }
    false
}

fn remove_copy(path: &Path) -> Result<(), ()> {
    let meta = fs::symlink_metadata(path).map_err(|_| ())?;
    if is_real_dir(&meta) {
        return Err(());
    }
    let mut deleted = false;
    crate::conflict_resolve::remove_tree(path, &mut deleted).map_err(|_| ())
}

/// Put the parked file back when `original` is free.
///
/// A partial file this call created with `create_new` is removed by that
/// copy before this runs. A name that is already taken — including a file
/// that appeared from outside, which is `AlreadyExists` — is not deleted
/// and not overwritten. A parent that is a symlink, a junction, or another
/// reparse point is the same refusal: the restore does not follow it. The
/// parked file stays in `.conflicts` and the error is the one
/// [`abandon_place`] already reports.
fn restore_over_partial(parked: &Path, original: &Path) -> Result<(), CopyReport> {
    // A symlink, junction, or other reparse point anywhere above `original`
    // is not a place to write. `symlink_metadata` follows those parents, so
    // the occupied check below would look inside the link target and a later
    // create would too. Refuse before either of those.
    if parent_has_link(original) || name_is_taken(original) {
        return Err(CopyReport::from(format!(
            "{} is in the way",
            original.display()
        )));
    }
    // The second free check. A name that appears after this is the
    // transfer's `AlreadyExists`, which must not delete that file.
    if parent_has_link(original) || name_is_taken(original) {
        return Err(CopyReport::from(format!(
            "{} is in the way",
            original.display()
        )));
    }
    #[cfg(test)]
    if let Some(hook) = BEFORE_RESTORE_TRANSFER.with(|slot| slot.take()) {
        hook(original);
    }
    // The hook sits after both free checks. `transfer_no_replace` must still
    // refuse `AlreadyExists` without deleting or overwriting that name.
    transfer_no_replace(parked, original, true).map_err(|err| {
        CopyReport::from(format!(
            "could not restore {} to {}: {err}",
            parked.display(),
            original.display()
        ))
    })
}

fn name_is_taken(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn place(source: &Path, dest: &Path, is_move: bool) -> Result<(), CopyReport> {
    transfer_no_replace(source, dest, is_move).map_err(|err| CopyReport::from(err.to_string()))
}

/// `stem_N.ext`, the same shape as `ensure_unique_destination`. Occupancy is
/// the directory entry itself, so a dangling link still counts as taken.
pub(crate) fn unique_name(dest: &Path) -> Result<PathBuf, CopyReport> {
    if fs::symlink_metadata(dest).is_err() {
        return Ok(dest.to_path_buf());
    }
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    // `OsStr`, not `to_str`: a name that is not UTF-8 must keep its bytes.
    let stem = dest
        .file_stem()
        .unwrap_or_else(|| std::ffi::OsStr::new("file"));
    let ext = dest.extension();
    for i in 1..10_000 {
        let mut name = OsString::from(stem);
        name.push("_");
        name.push(i.to_string());
        if let Some(ext) = ext {
            name.push(".");
            name.push(ext);
        }
        let candidate = parent.join(&name);
        if fs::symlink_metadata(&candidate).is_err() {
            return Ok(candidate);
        }
    }
    Err(CopyReport::from(format!(
        "No free name beside {}",
        dest.display()
    )))
}

fn snapshot_tree(root: &Path) -> Vec<(PathBuf, EntryStamp)> {
    let mut nodes = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(read) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if let Some(stamp) = EntryStamp::capture(&path) {
                nodes.push((path.clone(), stamp));
            }
            if is_real_dir(&meta) {
                stack.push(path);
            }
        }
    }
    nodes.sort_by(|left, right| left.0.cmp(&right.0));
    nodes
}

fn read_children(dir: &Path) -> Result<Vec<PathBuf>, CopyReport> {
    let mut children = Vec::new();
    for entry in fs::read_dir(dir).map_err(io_report)? {
        children.push(entry.map_err(io_report)?.path());
    }
    // `.conflicts` last. Parking a loser creates that folder; doing it before
    // this pass moves a source `.conflicts` keeps the parked file out of the
    // moved tree's undo snapshot, so one undo can put both back.
    children.sort_by(|left, right| {
        let left_name = left.file_name().unwrap_or_default();
        let right_name = right.file_name().unwrap_or_default();
        is_conflicts_dir_name(left_name)
            .cmp(&is_conflicts_dir_name(right_name))
            .then_with(|| left.cmp(right))
    });
    Ok(children)
}

fn parent_of(path: &Path) -> Result<PathBuf, CopyReport> {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .ok_or_else(|| CopyReport::from(format!("no folder for {}", path.display())))
}

fn symlink_meta(path: &Path) -> Result<fs::Metadata, CopyReport> {
    fs::symlink_metadata(path).map_err(io_report)
}

fn is_real_dir(meta: &fs::Metadata) -> bool {
    metadata_is_real_dir(meta)
}

fn is_link_like(meta: &fs::Metadata) -> bool {
    metadata_is_link(meta)
}

/// `apply_pinned` reports this when a pin link was not followed.
/// Auto-resolve counts that as a link refusal, not as a failed copy.
pub(crate) const PIN_LINK_NOT_FOLLOWED: &str = "a link under the pin was not followed";

/// Resolve one item while the pin directory handle stays open. Every name
/// under the pin is written, renamed, or removed through that handle.
pub(crate) fn apply_pinned(
    write: crate::pinned_write::PinnedWrite,
    source: &Path,
    source_steps: Option<Vec<crate::pinned_write::RelStep>>,
    dest: &Path,
    is_move: bool,
    use_created: bool,
    book: &mut Book,
) -> Result<(), CopyReport> {
    crate::pinned_write::take_pinned_gap();
    // Fold `.` and `..` only. `destination_is_inside_source` canonicalizes
    // and follows a link, which this pin path does not do.
    if lexical_destination_inside_source(source, dest) {
        return Err(CopyReport::from(COPIED_INTO_ITSELF));
    }
    let (session, steps) = write.into_session();
    apply_with_session(
        &session,
        source,
        source_steps.as_deref(),
        dest,
        &steps,
        is_move,
        use_created,
        book,
    )
    .map_err(fail_report)
}

fn fail_report(err: crate::pinned_write::Fail) -> CopyReport {
    match err {
        crate::pinned_write::Fail::Link => CopyReport::from(PIN_LINK_NOT_FOLLOWED),
        crate::pinned_write::Fail::Unreadable => {
            CopyReport::from("the pin folder could not be used")
        }
        crate::pinned_write::Fail::NotEmpty => CopyReport::from("the directory was not empty"),
        crate::pinned_write::Fail::Copy(err) => err,
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_with_session(
    session: &crate::pinned_write::PinSession,
    source: &Path,
    source_steps: Option<&[crate::pinned_write::RelStep]>,
    dest: &Path,
    dest_steps: &[crate::pinned_write::RelStep],
    is_move: bool,
    use_created: bool,
    book: &mut Book,
) -> Result<(), crate::pinned_write::Fail> {
    use crate::pinned_write::{Fail, Node};
    // A source that lives in the pin is classified through the pin handle.
    // `symlink_metadata` follows a link that replaced an ancestor.
    let source_is_dir = if let Some(steps) = source_steps {
        match session.classify(steps)? {
            Node::Link => return Err(Fail::Link),
            Node::Missing => return Err(Fail::Unreadable),
            Node::Dir => true,
            Node::File => false,
        }
    } else {
        if parent_has_link(source) {
            return Err(Fail::Link);
        }
        let src_meta = fs::symlink_metadata(source).map_err(|err| Fail::Copy(io_report(err)))?;
        if is_link_like(&src_meta) {
            return Err(Fail::Link);
        }
        is_real_dir(&src_meta)
    };
    let node = session.classify(dest_steps)?;
    if node == Node::Link {
        return Err(Fail::Link);
    }
    let source_name = source.file_name().unwrap_or_default();
    if is_conflicts_dir_name(source_name) && source_is_dir {
        return deliver_opaque(session, source, source_steps, dest_steps, is_move, book);
    }
    if source_is_dir && node == Node::Dir {
        merge_pinned(
            session,
            source,
            source_steps,
            dest,
            dest_steps,
            is_move,
            use_created,
            book,
        )?;
        return Ok(());
    }
    if source_is_dir || node == Node::Dir {
        return keep_both_pinned(session, source, source_steps, dest_steps, is_move, book);
    }
    match node {
        Node::Missing => {
            deliver_entry(
                session,
                source,
                source_steps,
                dest,
                dest_steps,
                is_move,
                book,
            )?;
            book.counts.moved += 1;
            Ok(())
        }
        Node::File => resolve_pinned(
            session,
            source,
            source_steps,
            dest,
            dest_steps,
            is_move,
            use_created,
            book,
        ),
        Node::Dir | Node::Link => Err(Fail::Unreadable),
    }
}

#[allow(clippy::too_many_arguments)]
fn resolve_pinned(
    session: &crate::pinned_write::PinSession,
    source: &Path,
    source_steps: Option<&[crate::pinned_write::RelStep]>,
    dest: &Path,
    dest_steps: &[crate::pinned_write::RelStep],
    is_move: bool,
    use_created: bool,
    book: &mut Book,
) -> Result<(), crate::pinned_write::Fail> {
    use crate::pinned_write::Fail;
    let outcome = if let Some(steps) = source_steps {
        let mut src = session.open_leaf(steps)?;
        let mut dst = session.open_leaf(dest_steps)?;
        decide_open(&mut src, &mut dst, use_created)
            .map_err(|err| Fail::Copy(CopyReport::from(err.to_string())))?
    } else {
        if parent_has_link(source) {
            return Err(Fail::Link);
        }
        decide(source, dest, use_created)
            .map_err(|err| Fail::Copy(CopyReport::from(err.to_string())))?
    };
    if fallback_of(outcome) {
        book.counts.created_fallback += 1;
    }
    match outcome {
        AutoOutcome::Winner {
            winner: AutoWinner::Source,
            ..
        } => source_wins_pinned(
            session,
            source,
            source_steps,
            dest,
            dest_steps,
            is_move,
            book,
        ),
        AutoOutcome::Winner {
            winner: AutoWinner::Dest,
            ..
        } => dest_wins_pinned(session, source, source_steps, dest_steps, is_move, book),
        AutoOutcome::SameSkip { .. } => {
            book.counts.skipped_same += 1;
            Ok(())
        }
        AutoOutcome::KeepBoth { .. } => {
            keep_both_pinned(session, source, source_steps, dest_steps, is_move, book)
        }
    }
}

fn source_wins_pinned(
    session: &crate::pinned_write::PinSession,
    source: &Path,
    source_steps: Option<&[crate::pinned_write::RelStep]>,
    dest: &Path,
    dest_steps: &[crate::pinned_write::RelStep],
    is_move: bool,
    book: &mut Book,
) -> Result<(), crate::pinned_write::Fail> {
    use crate::pinned_write::Fail;
    let parked = park_pinned(session, dest, dest_steps, book)?;
    if fail_place_now(dest) {
        let err = Fail::Copy(CopyReport::from("could not put the winning file in place"));
        let err = restore_pinned_park(session, book, &parked, dest_steps, err);
        if matches!(&err, Fail::Copy(report) if report.contains("in the way")) {
            book.counts.moved += 1;
        }
        return Err(err);
    }
    if let Err(err) = place_and_remember(
        session,
        source,
        source_steps,
        dest,
        dest_steps,
        is_move,
        book,
    ) {
        return Err(restore_pinned_park(session, book, &parked, dest_steps, err));
    }
    book.counts.moved += 1;
    Ok(())
}

fn dest_wins_pinned(
    session: &crate::pinned_write::PinSession,
    source: &Path,
    source_steps: Option<&[crate::pinned_write::RelStep]>,
    dest_steps: &[crate::pinned_write::RelStep],
    is_move: bool,
    book: &mut Book,
) -> Result<(), crate::pinned_write::Fail> {
    if !is_move {
        return Ok(());
    }
    park_outside_pinned(session, source, source_steps, dest_steps, book)?;
    book.counts.moved += 1;
    Ok(())
}

fn keep_both_pinned(
    session: &crate::pinned_write::PinSession,
    source: &Path,
    source_steps: Option<&[crate::pinned_write::RelStep]>,
    dest_steps: &[crate::pinned_write::RelStep],
    is_move: bool,
    book: &mut Book,
) -> Result<(), crate::pinned_write::Fail> {
    let parent = parent_steps(dest_steps).ok_or(crate::pinned_write::Fail::Unreadable)?;
    let name = final_name(dest_steps).ok_or(crate::pinned_write::Fail::Unreadable)?;
    let unique = free_child(session, &parent, name)?;
    let mut steps = parent;
    steps.push(crate::pinned_write::RelStep::Name(unique));
    let dest = joined(session, &steps);
    deliver_entry(session, source, source_steps, &dest, &steps, is_move, book)?;
    book.counts.kept_both += 1;
    Ok(())
}

fn deliver_opaque(
    session: &crate::pinned_write::PinSession,
    source: &Path,
    source_steps: Option<&[crate::pinned_write::RelStep]>,
    dest_steps: &[crate::pinned_write::RelStep],
    is_move: bool,
    book: &mut Book,
) -> Result<(), crate::pinned_write::Fail> {
    use crate::pinned_write::Node;
    let steps = if session.classify(dest_steps)? == Node::Missing {
        dest_steps.to_vec()
    } else {
        let parent = parent_steps(dest_steps).ok_or(crate::pinned_write::Fail::Unreadable)?;
        let name = final_name(dest_steps).ok_or(crate::pinned_write::Fail::Unreadable)?;
        let unique = free_child(session, &parent, name)?;
        let mut steps = parent;
        steps.push(crate::pinned_write::RelStep::Name(unique));
        steps
    };
    deliver_tree(session, source, source_steps, &steps, is_move, book)
}

fn deliver_entry(
    session: &crate::pinned_write::PinSession,
    source: &Path,
    source_steps: Option<&[crate::pinned_write::RelStep]>,
    dest: &Path,
    dest_steps: &[crate::pinned_write::RelStep],
    is_move: bool,
    book: &mut Book,
) -> Result<(), crate::pinned_write::Fail> {
    use crate::pinned_write::{Fail, Node};
    let is_dir = if let Some(steps) = source_steps {
        match session.classify(steps)? {
            Node::Link => return Err(Fail::Link),
            Node::Dir => true,
            Node::File => false,
            Node::Missing => return Err(Fail::Unreadable),
        }
    } else {
        if parent_has_link(source) {
            return Err(Fail::Link);
        }
        let meta = fs::symlink_metadata(source).map_err(|err| Fail::Copy(io_report(err)))?;
        if is_link_like(&meta) {
            return Err(Fail::Link);
        }
        is_real_dir(&meta)
    };
    if is_dir {
        deliver_tree(session, source, source_steps, dest_steps, is_move, book)
    } else {
        place_and_remember(
            session,
            source,
            source_steps,
            dest,
            dest_steps,
            is_move,
            book,
        )
    }
}

fn deliver_tree(
    session: &crate::pinned_write::PinSession,
    source: &Path,
    source_steps: Option<&[crate::pinned_write::RelStep]>,
    dest_steps: &[crate::pinned_write::RelStep],
    is_move: bool,
    book: &mut Book,
) -> Result<(), crate::pinned_write::Fail> {
    if is_move {
        if let Some(steps) = source_steps {
            session.move_name(steps, dest_steps)?;
            remember_moved_tree(session, source, steps, dest_steps, book)?;
            return Ok(());
        }
        if session.rename_in(source, dest_steps)? {
            remember_moved_tree(session, source, &[], dest_steps, book)?;
            return Ok(());
        }
    }
    copy_tree(session, source, source_steps, dest_steps, book)?;
    if is_move {
        remove_copied_source(session, source)?;
    }
    Ok(())
}

fn copy_tree(
    session: &crate::pinned_write::PinSession,
    source: &Path,
    source_steps: Option<&[crate::pinned_write::RelStep]>,
    dest_steps: &[crate::pinned_write::RelStep],
    book: &mut Book,
) -> Result<(), crate::pinned_write::Fail> {
    use crate::pinned_write::{Fail, Node, RelStep};
    if session.make_dir(dest_steps)? {
        book.undo.created_conflicts_dirs.push(MadeDir {
            path: joined(session, dest_steps),
            pin: Some(anchor(session, dest_steps)),
        });
    }
    if let Some(steps) = source_steps {
        for (name, node) in session.list_children(steps)? {
            let mut child_src = steps.to_vec();
            child_src.push(RelStep::Name(name.clone()));
            let mut child_dst = dest_steps.to_vec();
            child_dst.push(RelStep::Name(name));
            match node {
                Node::Link => return Err(Fail::Link),
                Node::Missing => {}
                Node::Dir => {
                    copy_tree(
                        session,
                        &joined(session, &child_src),
                        Some(&child_src),
                        &child_dst,
                        book,
                    )?;
                }
                Node::File => {
                    let dest = joined(session, &child_dst);
                    place_and_remember(
                        session,
                        &joined(session, &child_src),
                        Some(&child_src),
                        &dest,
                        &child_dst,
                        false,
                        book,
                    )?;
                }
            }
        }
        return Ok(());
    }
    if parent_has_link(source) {
        return Err(Fail::Link);
    }
    for child in read_children(source).map_err(Fail::Copy)? {
        let name = child.file_name().unwrap_or_default().to_os_string();
        let meta = fs::symlink_metadata(&child).map_err(|err| Fail::Copy(io_report(err)))?;
        if is_link_like(&meta) {
            return Err(Fail::Link);
        }
        let mut child_steps = dest_steps.to_vec();
        child_steps.push(crate::pinned_write::RelStep::Name(name));
        if is_real_dir(&meta) {
            copy_tree(session, &child, None, &child_steps, book)?;
        } else {
            let dest = joined(session, &child_steps);
            place_and_remember(session, &child, None, &dest, &child_steps, false, book)?;
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn merge_pinned(
    session: &crate::pinned_write::PinSession,
    source: &Path,
    source_steps: Option<&[crate::pinned_write::RelStep]>,
    _dest: &Path,
    dest_steps: &[crate::pinned_write::RelStep],
    is_move: bool,
    use_created: bool,
    book: &mut Book,
) -> Result<(), crate::pinned_write::Fail> {
    use crate::pinned_write::{Fail, Node, RelStep};
    let listed = if let Some(steps) = source_steps {
        let mut listed = Vec::new();
        for (name, node) in session.list_children(steps)? {
            let is_dir = match node {
                Node::Link => return Err(Fail::Link),
                Node::Missing => continue,
                Node::Dir => true,
                Node::File => false,
            };
            let mut child_src = steps.to_vec();
            child_src.push(RelStep::Name(name.clone()));
            listed.push((name, is_dir, joined(session, &child_src), Some(child_src)));
        }
        listed
    } else {
        if parent_has_link(source) {
            return Err(Fail::Link);
        }
        let mut listed = Vec::new();
        for child in read_children(source).map_err(Fail::Copy)? {
            let name = child.file_name().unwrap_or_default().to_os_string();
            let meta = fs::symlink_metadata(&child).map_err(|err| Fail::Copy(io_report(err)))?;
            if is_link_like(&meta) {
                return Err(Fail::Link);
            }
            listed.push((name, is_real_dir(&meta), child, None));
        }
        listed
    };
    for (name, is_dir, child, child_source) in listed {
        let mut child_steps = dest_steps.to_vec();
        child_steps.push(RelStep::Name(name.clone()));
        let child_dest = joined(session, &child_steps);
        let node = session.classify(&child_steps)?;
        if node == Node::Link {
            return Err(Fail::Link);
        }
        if is_conflicts_dir_name(&name) && is_dir {
            deliver_opaque(
                session,
                &child,
                child_source.as_deref(),
                &child_steps,
                is_move,
                book,
            )?;
            continue;
        }
        if is_dir && node == Node::Dir {
            merge_pinned(
                session,
                &child,
                child_source.as_deref(),
                &child_dest,
                &child_steps,
                is_move,
                use_created,
                book,
            )?;
            continue;
        }
        if is_dir || node == Node::Dir {
            keep_both_pinned(
                session,
                &child,
                child_source.as_deref(),
                &child_steps,
                is_move,
                book,
            )?;
            continue;
        }
        match node {
            Node::Missing => {
                deliver_entry(
                    session,
                    &child,
                    child_source.as_deref(),
                    &child_dest,
                    &child_steps,
                    is_move,
                    book,
                )?;
                if !is_dir {
                    book.counts.moved += 1;
                }
            }
            Node::File => resolve_pinned(
                session,
                &child,
                child_source.as_deref(),
                &child_dest,
                &child_steps,
                is_move,
                use_created,
                book,
            )?,
            Node::Dir | Node::Link => return Err(Fail::Unreadable),
        }
    }
    if is_move {
        remove_emptied_source(session, source, source_steps)?;
    }
    Ok(())
}

fn place_and_remember(
    session: &crate::pinned_write::PinSession,
    source: &Path,
    source_steps: Option<&[crate::pinned_write::RelStep]>,
    dest: &Path,
    dest_steps: &[crate::pinned_write::RelStep],
    is_move: bool,
    book: &mut Book,
) -> Result<(), crate::pinned_write::Fail> {
    deliver_one(session, source, source_steps, dest_steps, is_move)?;
    let leaf = session.open_leaf(dest_steps)?;
    let stamp = EntryStamp::from_open_file(&leaf);
    drop(leaf);
    let restore_pin = if is_move {
        source_steps.map(|steps| anchor(session, steps))
    } else {
        None
    };
    let restore_to = if is_move && restore_pin.is_none() {
        Some(source.to_path_buf())
    } else {
        None
    };
    book.undo.placed.push(Placed {
        path: dest.to_path_buf(),
        stamp,
        kind: PlacedKind::File { restore_to },
        pin: Some(anchor(session, dest_steps)),
        restore_pin,
    });
    Ok(())
}

fn deliver_one(
    session: &crate::pinned_write::PinSession,
    source: &Path,
    source_steps: Option<&[crate::pinned_write::RelStep]>,
    dest_steps: &[crate::pinned_write::RelStep],
    is_move: bool,
) -> Result<(), crate::pinned_write::Fail> {
    use crate::pinned_write::Fail;
    if is_move {
        if let Some(steps) = source_steps {
            return session.move_name(steps, dest_steps);
        }
        if session.rename_in(source, dest_steps)? {
            return Ok(());
        }
    }
    if let Some(steps) = source_steps {
        session.copy_between(steps, dest_steps)?;
        if is_move {
            session.remove_file(steps)?;
        }
        return Ok(());
    }
    if parent_has_link(source) {
        return Err(Fail::Link);
    }
    session.place_file(source, dest_steps, false)?;
    if is_move && source_steps.is_none() {
        let meta = fs::symlink_metadata(source).map_err(|err| Fail::Copy(io_report(err)))?;
        if is_link_like(&meta) {
            return Err(Fail::Link);
        }
        fs::remove_file(source).map_err(|err| Fail::Copy(io_report(err)))?;
    }
    Ok(())
}

fn park_pinned(
    session: &crate::pinned_write::PinSession,
    dest: &Path,
    steps: &[crate::pinned_write::RelStep],
    book: &mut Book,
) -> Result<Vec<crate::pinned_write::RelStep>, crate::pinned_write::Fail> {
    use crate::pinned_write::{Fail, Node, RelStep};
    let parent = parent_steps(steps).ok_or(Fail::Unreadable)?;
    let name = final_name(steps).ok_or(Fail::Unreadable)?;
    let mut conflicts = parent.clone();
    conflicts.push(RelStep::Name(std::ffi::OsString::from(CONFLICTS_DIR_NAME)));
    let mut created = false;
    match session.classify(&conflicts)? {
        Node::Missing => {
            if session.make_dir(&conflicts)? {
                created = true;
                book.undo.created_conflicts_dirs.push(MadeDir {
                    path: joined(session, &conflicts),
                    pin: Some(anchor(session, &conflicts)),
                });
            }
        }
        Node::Dir => {}
        Node::Link => return Err(Fail::Link),
        Node::File => return Err(Fail::Copy(CopyReport::from(PARK_FAILED))),
    }
    let parked_name = match free_child(session, &conflicts, name) {
        Ok(name) => name,
        Err(err) => {
            drop_created_conflicts(session, book, &conflicts, created);
            return Err(err);
        }
    };
    let mut parked = conflicts.clone();
    parked.push(RelStep::Name(parked_name));
    if let Err(err) = session.move_name(steps, &parked) {
        drop_created_conflicts(session, book, &conflicts, created);
        return Err(match err {
            Fail::Copy(_) | Fail::Unreadable => Fail::Copy(CopyReport::from(PARK_FAILED)),
            other => other,
        });
    }
    let leaf = session.open_leaf(&parked)?;
    let stamp = EntryStamp::from_open_file(&leaf);
    drop(leaf);
    book.undo.parked.push(Parked {
        path: joined(session, &parked),
        original: dest.to_path_buf(),
        stamp,
        pin: Some(anchor(session, &parked)),
        original_pin: Some(anchor(session, steps)),
    });
    remember_conflicts_path(book, &joined(session, &parent));
    Ok(parked)
}

/// After a failed place, put the parked file back. A restore that works
/// drops the park record and a `.conflicts` folder this pass created if it
/// is empty. A restore that cannot take the old name leaves the parked file.
fn restore_pinned_park(
    session: &crate::pinned_write::PinSession,
    book: &mut Book,
    parked: &[crate::pinned_write::RelStep],
    dest_steps: &[crate::pinned_write::RelStep],
    err: crate::pinned_write::Fail,
) -> crate::pinned_write::Fail {
    if session.move_name(parked, dest_steps).is_ok() {
        forget_park_pinned(session, book, parked);
        return err;
    }
    if let Some(parent) = parent_steps(dest_steps) {
        remember_conflicts_path(book, &joined(session, &parent));
    }
    err
}

fn forget_park_pinned(
    session: &crate::pinned_write::PinSession,
    book: &mut Book,
    parked: &[crate::pinned_write::RelStep],
) {
    let path = joined(session, parked);
    if book
        .undo
        .parked
        .last()
        .is_some_and(|item| item.path == path)
    {
        book.undo.parked.pop();
    } else {
        book.undo.parked.retain(|item| item.path != path);
    }
    let Some(dir_steps) = parent_steps(parked) else {
        return;
    };
    let dir = joined(session, &dir_steps);
    if book
        .undo
        .created_conflicts_dirs
        .iter()
        .any(|made| made.path == dir)
        && session.remove_empty_dir(&dir_steps).is_ok()
    {
        book.undo
            .created_conflicts_dirs
            .retain(|made| made.path != dir);
    }
}

fn drop_created_conflicts(
    session: &crate::pinned_write::PinSession,
    book: &mut Book,
    conflicts: &[crate::pinned_write::RelStep],
    created: bool,
) {
    if !created {
        return;
    }
    let dir = joined(session, conflicts);
    if session.remove_empty_dir(conflicts).is_ok() {
        book.undo
            .created_conflicts_dirs
            .retain(|made| made.path != dir);
    }
}

fn park_outside_pinned(
    session: &crate::pinned_write::PinSession,
    source: &Path,
    source_steps: Option<&[crate::pinned_write::RelStep]>,
    dest_steps: &[crate::pinned_write::RelStep],
    book: &mut Book,
) -> Result<(), crate::pinned_write::Fail> {
    use crate::pinned_write::{Fail, Node, RelStep};
    let parent = parent_steps(dest_steps).ok_or(Fail::Unreadable)?;
    let name = source.file_name().ok_or(Fail::Unreadable)?;
    let mut conflicts = parent.clone();
    conflicts.push(RelStep::Name(std::ffi::OsString::from(CONFLICTS_DIR_NAME)));
    match session.classify(&conflicts)? {
        Node::Missing => {
            if session.make_dir(&conflicts)? {
                book.undo.created_conflicts_dirs.push(MadeDir {
                    path: joined(session, &conflicts),
                    pin: Some(anchor(session, &conflicts)),
                });
            }
        }
        Node::Dir => {}
        Node::Link => return Err(Fail::Link),
        Node::File => return Err(Fail::Copy(CopyReport::from(PARK_FAILED))),
    }
    let parked_name = free_child(session, &conflicts, name)?;
    let mut parked = conflicts;
    parked.push(RelStep::Name(parked_name));
    deliver_one(session, source, source_steps, &parked, true)?;
    let leaf = session.open_leaf(&parked)?;
    let stamp = EntryStamp::from_open_file(&leaf);
    drop(leaf);
    book.undo.parked.push(Parked {
        path: joined(session, &parked),
        original: source.to_path_buf(),
        stamp,
        pin: Some(anchor(session, &parked)),
        original_pin: source_steps.map(|steps| anchor(session, steps)),
    });
    remember_conflicts_path(book, &joined(session, &parent));
    Ok(())
}

fn remember_moved_tree(
    session: &crate::pinned_write::PinSession,
    source: &Path,
    source_steps: &[crate::pinned_write::RelStep],
    dest_steps: &[crate::pinned_write::RelStep],
    book: &mut Book,
) -> Result<(), crate::pinned_write::Fail> {
    let leaf = session.open_leaf(dest_steps)?;
    let stamp = EntryStamp::from_open_file(&leaf);
    drop(leaf);
    let nodes = snapshot_tree(&joined(session, dest_steps));
    let file_count = nodes
        .iter()
        .filter(|(node, _)| fs::symlink_metadata(node).is_ok_and(|meta| !is_real_dir(&meta)))
        .count();
    let restore_pin = if source_steps.is_empty() {
        None
    } else {
        Some(anchor(session, source_steps))
    };
    // The directory is already at the destination. A child snapshot that
    // fails (a link, or a handle that will not stamp) must not drop this
    // record: undo is the only way back. Children that were not stamped are
    // absent. Undo still moves the directory when the root stamp matches.
    let pin_nodes = snapshot_pin(session, dest_steps).unwrap_or_default();
    book.undo.placed.push(Placed {
        path: joined(session, dest_steps),
        stamp,
        kind: PlacedKind::Tree {
            restore_to: restore_pin.is_none().then(|| source.to_path_buf()),
            nodes,
            pin_nodes,
            file_count,
        },
        pin: Some(anchor(session, dest_steps)),
        restore_pin,
    });
    Ok(())
}

/// Stamps of every child, taken from the pin handle. A link is a failure.
fn snapshot_pin(
    session: &crate::pinned_write::PinSession,
    steps: &[crate::pinned_write::RelStep],
) -> Result<Vec<(Vec<crate::pinned_write::RelStep>, EntryStamp)>, crate::pinned_write::Fail> {
    use crate::pinned_write::{Fail, Node, RelStep};
    let mut out = Vec::new();
    for (name, node) in session.list_children(steps)? {
        let mut child_steps = steps.to_vec();
        child_steps.push(RelStep::Name(name));
        match node {
            Node::Link => return Err(Fail::Link),
            Node::Missing => {}
            Node::File | Node::Dir => {
                let file = session.open_leaf(&child_steps)?;
                let stamp = EntryStamp::from_open_file(&file).ok_or(Fail::Unreadable)?;
                drop(file);
                out.push((child_steps.clone(), stamp));
                if node == Node::Dir {
                    out.extend(snapshot_pin(session, &child_steps)?);
                }
            }
        }
    }
    Ok(out)
}

/// After a cut merge, drop `source` only when it is an empty directory.
/// A pin path is removed through the pin handle. A link on the way is
/// refused, and `remove_dir_all` is not used.
fn remove_emptied_source(
    session: &crate::pinned_write::PinSession,
    source: &Path,
    source_steps: Option<&[crate::pinned_write::RelStep]>,
) -> Result<(), crate::pinned_write::Fail> {
    use crate::pinned_write::Fail;
    take_before_pin_remove();
    if let Some(steps) = source_steps {
        return remove_empty_through_pin(session, steps);
    }
    if under_pin(session, source) {
        return Err(Fail::Unreadable);
    }
    crate::pinned_write::remove_empty_nofollow(source).map(|_| ())
}

/// A directory that still has a skipped file stays (`Ok`). A link is `Err`.
fn remove_empty_through_pin(
    session: &crate::pinned_write::PinSession,
    steps: &[crate::pinned_write::RelStep],
) -> Result<(), crate::pinned_write::Fail> {
    use crate::pinned_write::{Fail, Node};
    match session.classify(steps)? {
        Node::Link => Err(Fail::Link),
        Node::Missing => Ok(()),
        Node::File => Err(Fail::Unreadable),
        Node::Dir => match session.remove_empty_dir(steps) {
            Ok(()) => Ok(()),
            // A directory that still has children is left. Any other error,
            // including one that is not "not empty", stays an error.
            Err(Fail::NotEmpty) => Ok(()),
            Err(other) => Err(other),
        },
    }
}

/// The copy of an outside tree succeeded, so the source tree goes too.
/// The walk opens each component with `O_NOFOLLOW` and refuses a link.
/// A path under the pin is not deleted from here.
fn remove_copied_source(
    session: &crate::pinned_write::PinSession,
    source: &Path,
) -> Result<(), crate::pinned_write::Fail> {
    use crate::pinned_write::Fail;
    take_before_pin_remove();
    if under_pin(session, source) {
        return Err(Fail::Unreadable);
    }
    crate::pinned_write::remove_tree_nofollow(source)
}

fn under_pin(session: &crate::pinned_write::PinSession, path: &Path) -> bool {
    path.starts_with(session.folder())
}

fn take_before_pin_remove() {
    #[cfg(test)]
    if let Some(hook) = BEFORE_PIN_REMOVE.with(|slot| slot.take()) {
        hook();
    }
}

#[cfg(test)]
thread_local! {
    static BEFORE_PIN_REMOVE: std::cell::Cell<Option<fn()>> = const { std::cell::Cell::new(None) };
}

/// Runs once, after a cut merge has finished its children and before the
/// source directory is removed. Tests swap an ancestor for a link there.
#[cfg(test)]
pub(crate) fn arm_before_pin_remove(hook: fn()) {
    BEFORE_PIN_REMOVE.with(|slot| slot.set(Some(hook)));
}

#[cfg(test)]
pub(crate) fn clear_before_pin_remove() {
    BEFORE_PIN_REMOVE.with(|slot| slot.set(None));
}

fn free_child(
    session: &crate::pinned_write::PinSession,
    dir: &[crate::pinned_write::RelStep],
    name: &std::ffi::OsStr,
) -> Result<std::ffi::OsString, crate::pinned_write::Fail> {
    use crate::pinned_write::{Node, RelStep};
    let mut plain = dir.to_vec();
    plain.push(RelStep::Name(name.to_os_string()));
    if session.classify(&plain)? == Node::Missing {
        return Ok(name.to_os_string());
    }
    let stem = Path::new(name).file_stem().unwrap_or(name);
    let ext = Path::new(name).extension();
    for n in 1..10_000 {
        let mut candidate = stem.to_os_string();
        candidate.push(format!("_{n}"));
        if let Some(ext) = ext {
            candidate.push(".");
            candidate.push(ext);
        }
        let mut steps = dir.to_vec();
        steps.push(RelStep::Name(candidate.clone()));
        if session.classify(&steps)? == Node::Missing {
            return Ok(candidate);
        }
    }
    Err(crate::pinned_write::Fail::Unreadable)
}

fn anchor(
    session: &crate::pinned_write::PinSession,
    steps: &[crate::pinned_write::RelStep],
) -> PinAnchor {
    PinAnchor {
        folder: session.folder().to_path_buf(),
        steps: steps.to_vec(),
    }
}

fn joined(
    session: &crate::pinned_write::PinSession,
    steps: &[crate::pinned_write::RelStep],
) -> PathBuf {
    let mut path = session.folder().to_path_buf();
    for step in steps {
        if let crate::pinned_write::RelStep::Name(name) = step {
            path.push(name);
        }
    }
    path
}

fn parent_steps(
    steps: &[crate::pinned_write::RelStep],
) -> Option<Vec<crate::pinned_write::RelStep>> {
    let mut parent = steps.to_vec();
    if !matches!(parent.pop(), Some(crate::pinned_write::RelStep::Name(_))) {
        return None;
    }
    Some(parent)
}

fn final_name(steps: &[crate::pinned_write::RelStep]) -> Option<&std::ffi::OsStr> {
    match steps.last() {
        Some(crate::pinned_write::RelStep::Name(name)) => Some(name),
        _ => None,
    }
}

fn remember_conflicts_path(book: &mut Book, parent: &Path) {
    let dir = parent.join(CONFLICTS_DIR_NAME);
    if !book.conflicts_dirs.iter().any(|seen| seen == &dir) {
        book.conflicts_dirs.push(dir.clone());
    }
    if book.conflicts_dir.is_none() {
        book.conflicts_dir = Some(dir);
    }
}

pub(crate) fn is_conflicts_dir_name(name: &std::ffi::OsStr) -> bool {
    name.to_string_lossy()
        .eq_ignore_ascii_case(CONFLICTS_DIR_NAME)
}

fn fallback_of(outcome: AutoOutcome) -> bool {
    match outcome {
        AutoOutcome::Winner {
            used_modified_fallback,
            ..
        }
        | AutoOutcome::SameSkip {
            used_modified_fallback,
        }
        | AutoOutcome::KeepBoth {
            used_modified_fallback,
        } => used_modified_fallback,
    }
}

fn remove_if_empty_dir(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if !is_real_dir(&meta) {
        return false;
    }
    let Ok(mut read) = fs::read_dir(path) else {
        return false;
    };
    if read.next().is_some() {
        return false;
    }
    fs::remove_dir(path).is_ok()
}

fn dir_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| is_real_dir(&meta))
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn io_report(err: io::Error) -> CopyReport {
    CopyReport::from(err.to_string())
}

/// The next source-win place fails once, after the loser is parked.
///
/// The failure creates its partial with `create_new` and removes that file
/// only while the path still names it, so the parked loser can return.
/// [`FailNextPlace::arm_with_outside_file`] writes a different file first.
/// That file is not this call's, and the place must leave it alone.
#[cfg(test)]
pub struct FailNextPlace {
    _private: (),
}

#[cfg(test)]
thread_local! {
    static FAIL_PLACE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static PLANT_OUTSIDE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Runs once, after the free-name check and before the parked file is
    /// moved back. A test uses it to put another file on that name.
    static BEFORE_RESTORE_TRANSFER: std::cell::Cell<Option<fn(&Path)>> =
        const { std::cell::Cell::new(None) };
}

#[cfg(test)]
impl FailNextPlace {
    pub fn arm() -> Self {
        FAIL_PLACE.with(|slot| slot.set(true));
        Self { _private: () }
    }

    /// Plant a file this call did not create, then fail the place.
    pub fn arm_with_outside_file() -> Self {
        PLANT_OUTSIDE.with(|slot| slot.set(true));
        Self::arm()
    }
}

#[cfg(test)]
impl Drop for FailNextPlace {
    fn drop(&mut self) {
        FAIL_PLACE.with(|slot| slot.set(false));
        PLANT_OUTSIDE.with(|slot| slot.set(false));
    }
}

pub(crate) fn fail_place_now(dest: &Path) -> bool {
    #[cfg(test)]
    {
        FAIL_PLACE.with(|slot| {
            if !slot.get() {
                return false;
            }
            slot.set(false);
            if PLANT_OUTSIDE.with(std::cell::Cell::get) {
                PLANT_OUTSIDE.with(|slot| slot.set(false));
                // Not `create_new`: this is someone else's file.
                let _ = fs::write(dest, b"from-outside");
            }
            // Our own partial, if the name was free, is created and removed
            // here. `AlreadyExists` does not delete the file above.
            let _ = crate::conflict_resolve::discard_new_file(dest);
            true
        })
    }
    #[cfg(not(test))]
    {
        let _ = dest;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::time::{Duration, UNIX_EPOCH};

    fn set_mtime(path: &Path, secs: u64) {
        let file = OpenOptions::new().write(true).open(path).unwrap();
        file.set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(secs)))
            .unwrap();
    }

    fn write_at(path: &Path, body: &[u8], secs: u64) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, body).unwrap();
        set_mtime(path, secs);
    }

    fn pair(
        dir: &Path,
        source_body: &[u8],
        source_secs: u64,
        dest_body: &[u8],
        dest_secs: u64,
    ) -> (PathBuf, PathBuf) {
        let source = dir.join("src").join("note.txt");
        let dest = dir.join("dst").join("note.txt");
        write_at(&source, source_body, source_secs);
        write_at(&dest, dest_body, dest_secs);
        (source, dest)
    }

    fn run(source: &Path, dest: &Path, is_move: bool, use_created: bool) -> Book {
        let mut book = Book::default();
        apply_one(source, dest, is_move, use_created, &mut book).unwrap();
        book
    }

    fn conflicts_body(dir: &Path) -> Vec<u8> {
        let conflicts = dir.join(CONFLICTS_DIR_NAME);
        let mut files: Vec<_> = fs::read_dir(&conflicts)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1, "{files:?}");
        files.sort();
        fs::read(&files[0]).unwrap()
    }

    #[test]
    fn modified_source_wins_on_copy_and_on_cut() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, dest) = pair(tmp.path(), b"newer", 1_800_000_000, b"older", 1_700_000_000);
        let book = run(&source, &dest, false, false);
        assert_eq!(book.counts.moved, 1);
        assert_eq!(fs::read(&source).unwrap(), b"newer");
        assert_eq!(fs::read(&dest).unwrap(), b"newer");
        assert_eq!(conflicts_body(dest.parent().unwrap()), b"older");
        assert_eq!(
            book.conflicts_dir.as_deref(),
            Some(dest.parent().unwrap().join(CONFLICTS_DIR_NAME).as_path())
        );

        let (source, dest) = pair(
            &tmp.path().join("cut"),
            b"newer",
            1_800_000_000,
            b"older",
            1_700_000_000,
        );
        let book = run(&source, &dest, true, false);
        assert_eq!(book.counts.moved, 1);
        assert!(!source.exists());
        assert_eq!(fs::read(&dest).unwrap(), b"newer");
        assert_eq!(conflicts_body(dest.parent().unwrap()), b"older");
    }

    #[test]
    fn modified_dest_wins_on_copy_does_nothing_and_on_cut_parks_the_source() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, dest) = pair(tmp.path(), b"older", 1_700_000_000, b"newer", 1_800_000_000);
        let book = run(&source, &dest, false, false);
        assert_eq!(book.counts, Counts::default());
        assert!(book.conflicts_dir.is_none());
        assert_eq!(fs::read(&source).unwrap(), b"older");
        assert_eq!(fs::read(&dest).unwrap(), b"newer");
        assert!(!dest.parent().unwrap().join(CONFLICTS_DIR_NAME).exists());

        let (source, dest) = pair(
            &tmp.path().join("cut"),
            b"older",
            1_700_000_000,
            b"newer",
            1_800_000_000,
        );
        let book = run(&source, &dest, true, false);
        assert_eq!(book.counts.moved, 1);
        assert!(!source.exists());
        assert_eq!(fs::read(&dest).unwrap(), b"newer");
        assert_eq!(conflicts_body(dest.parent().unwrap()), b"older");
    }

    fn born_pair(dir: &Path, older_name: &str, younger_name: &str) -> (PathBuf, PathBuf) {
        let older = dir.join(older_name);
        let younger = dir.join(younger_name);
        fs::create_dir_all(dir).unwrap();
        // Each final name is created once. Deleting it and creating the same
        // name again makes NTFS return the old creation time from its tunnel
        // cache, so both files stay in the same second.
        fs::write(&older, b"born-first").unwrap();
        fs::write(&younger, b"born-later").unwrap();
        #[cfg(windows)]
        {
            // Modified time says the opposite of the birth order.
            stamp_birth(&older, 1_600_000_000, 1_900_000_000);
            stamp_birth(&younger, 1_700_000_000, 1_600_000_000);
            assert!(
                fs::metadata(&younger).unwrap().created().unwrap()
                    > fs::metadata(&older).unwrap().created().unwrap()
            );
        }
        #[cfg(not(windows))]
        {
            let born_secs = fs::metadata(&older)
                .unwrap()
                .created()
                .expect("this volume keeps a creation time")
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let later = fs::metadata(&younger).unwrap().created().unwrap();
            if later.duration_since(UNIX_EPOCH).unwrap().as_secs() <= born_secs {
                let deadline = std::time::Instant::now() + Duration::from_secs(3);
                let mut n = 0u32;
                loop {
                    let scratch = dir.join(format!(".born-{n}"));
                    fs::write(&scratch, b"born-later").unwrap();
                    let created = fs::metadata(&scratch).unwrap().created().unwrap();
                    if created.duration_since(UNIX_EPOCH).unwrap().as_secs() > born_secs {
                        fs::rename(&scratch, &younger).unwrap();
                        break;
                    }
                    n += 1;
                    assert!(
                        std::time::Instant::now() < deadline,
                        "creation times stayed in the same second"
                    );
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
            set_mtime(&older, 1_900_000_000);
            set_mtime(&younger, 1_600_000_000);
        }
        (older, younger)
    }

    /// Creation time and modified time in one `SetFileTime`. A later
    /// modified-only update is not used: the birth time is the value under test.
    #[cfg(windows)]
    fn stamp_birth(path: &Path, born_secs: u64, modified_secs: u64) {
        use std::os::windows::fs::FileTimesExt;
        let file = OpenOptions::new().write(true).open(path).unwrap();
        file.set_times(
            fs::FileTimes::new()
                .set_created(UNIX_EPOCH + Duration::from_secs(born_secs))
                .set_modified(UNIX_EPOCH + Duration::from_secs(modified_secs)),
        )
        .unwrap();
    }

    #[test]
    fn created_time_source_wins_on_copy_and_on_cut() {
        let tmp = tempfile::tempdir().unwrap();
        // Wine often cannot report a creation time, or replaces it when the
        // modified time is written, so birth order cannot be told from mtime.
        // The test stays enabled: a real Windows volume keeps the creation
        // time, and these checks run there.
        if !crate::conflict_resolve::volume_keeps_creation_time(tmp.path()) {
            crate::fs_safe::skip_environment(
                "skipped: this volume does not keep a creation time apart from the modified time",
            );
            return;
        }
        let (older, younger) = born_pair(tmp.path(), "older.txt", "younger.txt");
        // The later birth is the source, and its modified time is the earlier one.
        let source = tmp.path().join("src").join("note.txt");
        let dest = tmp.path().join("dst").join("note.txt");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::rename(&younger, &source).unwrap();
        fs::rename(&older, &dest).unwrap();
        let book = run(&source, &dest, false, true);
        assert_eq!(book.counts.created_fallback, 0);
        assert_eq!(book.counts.moved, 1);
        assert_eq!(fs::read(&dest).unwrap(), b"born-later");
        assert_eq!(conflicts_body(dest.parent().unwrap()), b"born-first");

        let (older, younger) = born_pair(&tmp.path().join("cut"), "older.txt", "younger.txt");
        let source = tmp.path().join("cut").join("src").join("note.txt");
        let dest = tmp.path().join("cut").join("dst").join("note.txt");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::rename(&younger, &source).unwrap();
        fs::rename(&older, &dest).unwrap();
        let book = run(&source, &dest, true, true);
        assert_eq!(book.counts.moved, 1);
        assert!(!source.exists());
        assert_eq!(fs::read(&dest).unwrap(), b"born-later");
        assert_eq!(conflicts_body(dest.parent().unwrap()), b"born-first");
    }

    #[test]
    fn created_time_dest_wins_on_copy_and_on_cut() {
        let tmp = tempfile::tempdir().unwrap();
        // Wine often cannot report a creation time, or replaces it when the
        // modified time is written, so birth order cannot be told from mtime.
        // The test stays enabled: a real Windows volume keeps the creation
        // time, and these checks run there.
        if !crate::conflict_resolve::volume_keeps_creation_time(tmp.path()) {
            crate::fs_safe::skip_environment(
                "skipped: this volume does not keep a creation time apart from the modified time",
            );
            return;
        }
        let (older, younger) = born_pair(tmp.path(), "older.txt", "younger.txt");
        let source = tmp.path().join("src").join("note.txt");
        let dest = tmp.path().join("dst").join("note.txt");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::rename(&older, &source).unwrap();
        fs::rename(&younger, &dest).unwrap();
        let book = run(&source, &dest, false, true);
        assert_eq!(book.counts, Counts::default());
        assert_eq!(fs::read(&source).unwrap(), b"born-first");
        assert_eq!(fs::read(&dest).unwrap(), b"born-later");
        assert!(!dest.parent().unwrap().join(CONFLICTS_DIR_NAME).exists());

        let (older, younger) = born_pair(&tmp.path().join("cut"), "older.txt", "younger.txt");
        let source = tmp.path().join("cut").join("src").join("note.txt");
        let dest = tmp.path().join("cut").join("dst").join("note.txt");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::rename(&older, &source).unwrap();
        fs::rename(&younger, &dest).unwrap();
        let book = run(&source, &dest, true, true);
        assert_eq!(book.counts.moved, 1);
        assert_eq!(book.counts.created_fallback, 0);
        assert!(!source.exists());
        assert_eq!(fs::read(&dest).unwrap(), b"born-later");
        assert_eq!(conflicts_body(dest.parent().unwrap()), b"born-first");
    }

    #[test]
    fn a_missing_creation_time_is_counted_as_a_modified_fallback() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, dest) = pair(tmp.path(), b"newer", 1_800_000_000, b"older", 1_700_000_000);
        let _hidden = crate::conflict_resolve::HideCreationTime::both();
        let book = run(&source, &dest, true, true);
        assert_eq!(book.counts.created_fallback, 1);
        assert_eq!(book.counts.moved, 1);
        assert_eq!(fs::read(&dest).unwrap(), b"newer");
        assert_eq!(conflicts_body(dest.parent().unwrap()), b"older");
    }

    #[test]
    fn the_same_second_and_the_same_bytes_skip_even_on_a_cut() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, dest) = pair(tmp.path(), b"same", 1_700_000_100, b"same", 1_700_000_100);
        let book = run(&source, &dest, true, false);
        assert_eq!(
            book.counts,
            Counts {
                skipped_same: 1,
                ..Counts::default()
            }
        );
        assert!(!book.undo.has_work());
        assert_eq!(fs::read(&source).unwrap(), b"same");
        assert_eq!(fs::read(&dest).unwrap(), b"same");
        assert!(!dest.parent().unwrap().join(CONFLICTS_DIR_NAME).exists());
    }

    #[test]
    fn the_same_second_and_different_bytes_keeps_both_with_the_suffix() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, dest) = pair(tmp.path(), b"source", 1_700_000_100, b"dest", 1_700_000_100);
        let book = run(&source, &dest, true, false);
        assert_eq!(book.counts.kept_both, 1);
        assert_eq!(book.counts.moved, 0);
        assert_eq!(fs::read(&dest).unwrap(), b"dest");
        assert_eq!(
            fs::read(dest.with_file_name("note_1.txt")).unwrap(),
            b"source"
        );
        assert!(!source.exists());
        assert!(!dest.parent().unwrap().join(CONFLICTS_DIR_NAME).exists());
    }

    #[test]
    fn a_folder_merge_decides_each_file_and_removes_an_empty_source() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("src").join("box");
        let dest = tmp.path().join("dst").join("box");
        write_at(&source.join("a.txt"), b"new-a", 1_800_000_000);
        write_at(&dest.join("a.txt"), b"old-a", 1_700_000_000);
        write_at(&source.join("only.txt"), b"only", 1_700_000_000);
        write_at(&source.join("sub").join("c.txt"), b"old-c", 1_700_000_000);
        write_at(&dest.join("sub").join("c.txt"), b"new-c", 1_800_000_000);
        write_at(&dest.join("stay.txt"), b"stay", 1_700_000_000);
        let book = run(&source, &dest, true, false);
        assert_eq!(book.counts.moved, 2);
        assert_eq!(fs::read(dest.join("a.txt")).unwrap(), b"new-a");
        assert_eq!(conflicts_body(&dest), b"old-a");
        assert_eq!(fs::read(dest.join("only.txt")).unwrap(), b"only");
        assert_eq!(fs::read(dest.join("sub").join("c.txt")).unwrap(), b"new-c");
        assert_eq!(conflicts_body(&dest.join("sub")), b"old-c");
        assert_eq!(fs::read(dest.join("stay.txt")).unwrap(), b"stay");
        assert!(
            !source.exists(),
            "the emptied source folder was left behind"
        );
        assert_eq!(
            book.conflicts_dir.as_deref(),
            Some(dest.join(CONFLICTS_DIR_NAME).as_path())
        );
    }

    #[test]
    fn a_conflicts_directory_is_not_opened_for_another_decision() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("src").join("box");
        let dest = tmp.path().join("dst").join("box");
        // The source loser is newer. Merging inside `.conflicts` would replace
        // the destination file. It must stay, and the incoming directory is
        // kept beside it.
        write_at(
            &source.join(CONFLICTS_DIR_NAME).join("a.txt"),
            b"newer-secret",
            1_800_000_000,
        );
        write_at(
            &dest.join(CONFLICTS_DIR_NAME).join("a.txt"),
            b"older-secret",
            1_700_000_000,
        );
        write_at(&source.join("plain.txt"), b"plain", 1_700_000_000);
        let book = run(&source, &dest, true, false);
        assert_eq!(
            fs::read(dest.join(CONFLICTS_DIR_NAME).join("a.txt")).unwrap(),
            b"older-secret"
        );
        let kept = dest.join(".conflicts_1").join("a.txt");
        assert_eq!(fs::read(&kept).unwrap(), b"newer-secret");
        assert_eq!(fs::read(dest.join("plain.txt")).unwrap(), b"plain");
        assert_eq!(book.counts.kept_both, 1);
        assert_eq!(book.counts.moved, 0);
        assert!(!source.exists());
    }

    #[test]
    fn a_file_and_a_folder_of_the_same_name_are_both_kept() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("src").join("box");
        let dest = tmp.path().join("dst").join("box");
        fs::create_dir_all(&dest).unwrap();
        write_at(&source, b"a-file", 1_800_000_000);
        let book = run(&source, &dest, true, false);
        assert_eq!(book.counts.kept_both, 1);
        assert!(dest.is_dir());
        assert_eq!(fs::read(dest.with_file_name("box_1")).unwrap(), b"a-file");
        assert!(!source.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_is_kept_beside_the_file_and_its_target_stays() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("src").join("note.txt");
        let dest = tmp.path().join("dst").join("note.txt");
        let target = tmp.path().join("dst").join("other.txt");
        write_at(&source, b"incoming", 1_800_000_000);
        write_at(&target, b"target-bytes", 1_600_000_000);
        symlink("other.txt", &dest).unwrap();
        let book = run(&source, &dest, true, false);
        assert_eq!(book.counts.kept_both, 1);
        assert_eq!(fs::read_link(&dest).unwrap(), Path::new("other.txt"));
        assert_eq!(fs::read(&target).unwrap(), b"target-bytes");
        assert_eq!(
            fs::read(dest.with_file_name("note_1.txt")).unwrap(),
            b"incoming"
        );
        assert!(!source.exists());
    }

    #[test]
    fn a_failed_second_step_puts_the_destination_back() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, dest) = pair(tmp.path(), b"newer", 1_800_000_000, b"older", 1_700_000_000);
        let _fail = FailNextPlace::arm();
        let mut book = Book::default();
        let err = apply_one(&source, &dest, true, false, &mut book).unwrap_err();
        assert!(
            err.contains("could not put the winning file in place"),
            "{err}"
        );
        assert_eq!(book.counts.moved, 0);
        assert!(!book.undo.has_work());
        assert_eq!(fs::read(&source).unwrap(), b"newer");
        assert_eq!(fs::read(&dest).unwrap(), b"older");
        assert!(
            !dest.parent().unwrap().join(CONFLICTS_DIR_NAME).exists(),
            "the empty .conflicts folder was left behind"
        );
    }

    /// A file that appears on the old name from outside is not this call's
    /// partial. It stays, and the winning file is not moved away.
    #[test]
    fn an_outside_file_at_the_original_name_is_kept_and_the_winner_stays() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, dest) = pair(tmp.path(), b"newer", 1_800_000_000, b"older", 1_700_000_000);
        let _fail = FailNextPlace::arm_with_outside_file();
        let mut book = Book::default();
        let err = apply_one(&source, &dest, true, false, &mut book).unwrap_err();
        assert!(err.contains("in the way"), "{err}");
        assert_eq!(fs::read(&source).unwrap(), b"newer");
        assert_eq!(fs::read(&dest).unwrap(), b"from-outside");
        assert_eq!(conflicts_body(dest.parent().unwrap()), b"older");
        assert!(book.undo.has_work());
    }

    struct ClearRestoreHook;
    impl Drop for ClearRestoreHook {
        fn drop(&mut self) {
            BEFORE_RESTORE_TRANSFER.with(|slot| slot.set(None));
        }
    }

    fn plant_restore_blocker(path: &Path) {
        fs::write(path, b"from-outside").unwrap();
    }

    /// A file appears on the old name after the free check and before the
    /// move back. `AlreadyExists` must not delete it.
    #[test]
    fn an_outside_file_planted_before_restore_is_not_deleted() {
        let _clear = ClearRestoreHook;
        let tmp = tempfile::tempdir().unwrap();
        let parked = tmp.path().join("parked.txt");
        let original = tmp.path().join("note.txt");
        fs::write(&parked, b"winner").unwrap();
        BEFORE_RESTORE_TRANSFER.with(|slot| slot.set(Some(plant_restore_blocker)));
        let err = restore_over_partial(&parked, &original).unwrap_err();
        assert!(
            err.contains("already exists") || err.contains("in the way"),
            "{err}"
        );
        assert_eq!(fs::read(&original).unwrap(), b"from-outside");
        assert_eq!(fs::read(&parked).unwrap(), b"winner");
    }

    /// The same gap with file ids hidden. The hook runs after the second
    /// free check, so `transfer_no_replace` is what refuses the outside file.
    #[test]
    fn a_restore_with_no_file_id_does_not_delete_an_outside_file() {
        let _clear = ClearRestoreHook;
        let _ids = crate::fs_engine::HideFileIds::arm();
        let tmp = tempfile::tempdir().unwrap();
        let parked = tmp.path().join("parked.txt");
        let original = tmp.path().join("note.txt");
        fs::write(&parked, b"winner").unwrap();
        BEFORE_RESTORE_TRANSFER.with(|slot| slot.set(Some(plant_restore_blocker)));
        let err = restore_over_partial(&parked, &original).unwrap_err();
        assert!(err.contains("already exists"), "{err}");
        assert_eq!(fs::read(&original).unwrap(), b"from-outside");
        assert_eq!(fs::read(&parked).unwrap(), b"winner");
    }

    /// `AlreadyExists` is not turned into a delete or an overwrite.
    #[test]
    fn transfer_no_replace_leaves_an_existing_name() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src.txt");
        let dst = tmp.path().join("dst.txt");
        fs::write(&src, b"new").unwrap();
        fs::write(&dst, b"keep").unwrap();
        let err = crate::conflict_resolve::transfer_no_replace(&src, &dst, true).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&dst).unwrap(), b"keep");
        assert_eq!(fs::read(&src).unwrap(), b"new");
    }

    #[cfg(unix)]
    #[test]
    fn restore_does_not_write_through_a_parent_symlink() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        fs::create_dir(&real).unwrap();
        let parked = tmp.path().join("parked.txt");
        fs::write(&parked, b"winner").unwrap();
        let link = tmp.path().join("link");
        symlink(&real, &link).unwrap();
        let original = link.join("note.txt");
        let err = restore_over_partial(&parked, &original).unwrap_err();
        assert!(err.contains("in the way"), "{err}");
        assert!(
            !real.join("note.txt").exists(),
            "the restore followed the parent symlink"
        );
        assert_eq!(fs::read(&parked).unwrap(), b"winner");

        fs::write(real.join("note.txt"), b"keep").unwrap();
        let err = restore_over_partial(&parked, &original).unwrap_err();
        assert!(err.contains("in the way"), "{err}");
        assert_eq!(fs::read(real.join("note.txt")).unwrap(), b"keep");
        assert_eq!(fs::read(&parked).unwrap(), b"winner");
    }

    /// The copy is `create_new`, then the length check fails. That partial
    /// is this call's file, so it is removed and the parked loser returns.
    #[test]
    fn a_partial_file_this_call_created_is_removed_after_the_copy_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, dest) = pair(tmp.path(), b"newer", 1_800_000_000, b"older", 1_700_000_000);
        let _cross = crate::conflict_resolve::ForceCrossVolume::arm();
        let _len = crate::conflict_resolve::FailCopyLengthAfter::successes(1);
        let mut book = Book::default();
        let err = apply_one(&source, &dest, true, false, &mut book).unwrap_err();
        assert!(err.to_string().contains("size"), "{err}");
        assert_eq!(fs::read(&source).unwrap(), b"newer");
        assert_eq!(fs::read(&dest).unwrap(), b"older");
        assert!(
            !dest.parent().unwrap().join(CONFLICTS_DIR_NAME).exists(),
            "the partial copy was left behind"
        );
        assert!(!book.undo.has_work());
    }

    /// The length check fails after another inode has taken the partial's name.
    /// That file stays. The loser stays in `.conflicts`. The winner stays put.
    #[test]
    fn a_swapped_partial_stays_when_the_length_check_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, dest) = pair(tmp.path(), b"newer", 1_800_000_000, b"older", 1_700_000_000);
        let _cross = crate::conflict_resolve::ForceCrossVolume::arm();
        let _len = crate::conflict_resolve::FailCopyLengthAfter::successes(1);
        let _swap = crate::conflict_resolve::SwapBeforeLengthFail::arm(swap_partial_for_outside);
        let mut book = Book::default();
        let err = apply_one(&source, &dest, true, false, &mut book).unwrap_err();
        assert!(err.contains("in the way"), "{err}");
        assert_eq!(fs::read(&source).unwrap(), b"newer");
        assert_eq!(fs::read(&dest).unwrap(), b"from-outside");
        assert_eq!(conflicts_body(dest.parent().unwrap()), b"older");
    }

    fn swap_partial_for_outside(path: &Path) {
        // Rename keeps the original inode, so the new file cannot reuse it
        // and look like the partial `create_new` opened.
        let aside = path.with_file_name("partial-swapped-aside");
        fs::rename(path, &aside).unwrap();
        fs::write(path, b"from-outside").unwrap();
    }

    #[test]
    fn undo_restores_a_cut_and_removes_the_conflicts_folder_it_created() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, dest) = pair(tmp.path(), b"newer", 1_800_000_000, b"older", 1_700_000_000);
        let book = run(&source, &dest, true, false);
        let outcome = undo_pass(book.undo);
        assert_eq!(outcome.restored, 2);
        assert!(outcome.skipped_names.is_empty());
        assert!(outcome.retry.is_none());
        assert_eq!(fs::read(&source).unwrap(), b"newer");
        assert_eq!(fs::read(&dest).unwrap(), b"older");
        assert!(!dest.parent().unwrap().join(CONFLICTS_DIR_NAME).exists());
    }

    #[test]
    fn undo_of_a_copy_removes_the_copy_and_restores_the_parked_file() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, dest) = pair(tmp.path(), b"newer", 1_800_000_000, b"older", 1_700_000_000);
        let book = run(&source, &dest, false, false);
        let outcome = undo_pass(book.undo);
        assert_eq!(outcome.restored, 2);
        assert_eq!(fs::read(&source).unwrap(), b"newer");
        assert_eq!(fs::read(&dest).unwrap(), b"older");
        assert!(!dest.parent().unwrap().join(CONFLICTS_DIR_NAME).exists());
    }

    #[test]
    fn undo_skips_a_changed_copy_and_a_changed_parked_file() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, dest) = pair(tmp.path(), b"newer", 1_800_000_000, b"older", 1_700_000_000);
        let copied = run(&source, &dest, false, false);
        fs::write(&dest, b"user-edited-the-copy").unwrap();
        let outcome = undo_pass(copied.undo);
        assert_eq!(outcome.restored, 0);
        assert_eq!(
            outcome.skipped_names.len(),
            2,
            "{:?}",
            outcome.skipped_names
        );
        assert_eq!(fs::read(&dest).unwrap(), b"user-edited-the-copy");
        assert_eq!(conflicts_body(dest.parent().unwrap()), b"older");
        assert!(dest.parent().unwrap().join(CONFLICTS_DIR_NAME).is_dir());

        let (source, dest) = pair(
            &tmp.path().join("park"),
            b"newer",
            1_800_000_000,
            b"older",
            1_700_000_000,
        );
        let parked = run(&source, &dest, true, false);
        let conflicts = dest.parent().unwrap().join(CONFLICTS_DIR_NAME);
        let parked_file = fs::read_dir(&conflicts)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        fs::write(&parked_file, b"user-edited-the-loser").unwrap();
        let outcome = undo_pass(parked.undo);
        // The winning file can go back. The edited loser stays in `.conflicts`.
        assert_eq!(outcome.restored, 1);
        assert_eq!(outcome.skipped_names.len(), 1);
        assert_eq!(fs::read(&source).unwrap(), b"newer");
        assert!(!dest.exists(), "the edited loser was written over the name");
        assert_eq!(fs::read(&parked_file).unwrap(), b"user-edited-the-loser");
        assert!(outcome.retry.is_some());
    }

    #[test]
    fn undo_does_not_overwrite_a_file_that_appeared_at_the_old_name() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, dest) = pair(tmp.path(), b"newer", 1_800_000_000, b"older", 1_700_000_000);
        let book = run(&source, &dest, true, false);
        write_at(&source, b"someone-else", 1_800_000_050);
        let outcome = undo_pass(book.undo);
        assert!(outcome.restored < 2);
        assert!(!outcome.skipped_names.is_empty());
        assert_eq!(fs::read(&source).unwrap(), b"someone-else");
        assert_eq!(conflicts_body(dest.parent().unwrap()), b"older");
    }

    #[test]
    fn undo_leaves_a_conflicts_folder_that_was_already_there() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, dest) = pair(tmp.path(), b"newer", 1_800_000_000, b"older", 1_700_000_000);
        let conflicts = dest.parent().unwrap().join(CONFLICTS_DIR_NAME);
        fs::create_dir(&conflicts).unwrap();
        fs::write(conflicts.join("keeper.txt"), b"keep-me").unwrap();
        let book = run(&source, &dest, true, false);
        let outcome = undo_pass(book.undo);
        assert_eq!(outcome.restored, 2);
        assert_eq!(fs::read(&source).unwrap(), b"newer");
        assert_eq!(fs::read(&dest).unwrap(), b"older");
        assert_eq!(fs::read(conflicts.join("keeper.txt")).unwrap(), b"keep-me");
        assert!(conflicts.is_dir());
    }

    #[test]
    fn a_conflicts_folder_that_is_the_item_is_not_merged() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("src").join(".conflicts");
        let dest = tmp.path().join("dst").join(".conflicts");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&dest).unwrap();
        fs::write(source.join("secret.txt"), b"incoming").unwrap();
        fs::write(dest.join("secret.txt"), b"stay").unwrap();
        let book = run(&source, &dest, true, false);
        assert_eq!(book.counts.kept_both, 1);
        assert_eq!(book.counts.moved, 0);
        assert_eq!(fs::read(dest.join("secret.txt")).unwrap(), b"stay");
        assert_eq!(
            fs::read(dest.with_file_name(".conflicts_1").join("secret.txt")).unwrap(),
            b"incoming"
        );
        assert!(!source.exists());
    }

    #[test]
    fn conflicts_moved_in_the_same_pass_undo_together() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("src").join("box");
        let dest = tmp.path().join("dst").join("box");
        write_at(&source.join("a.txt"), b"new-a", 1_800_000_000);
        write_at(
            &source.join(CONFLICTS_DIR_NAME).join("old.txt"),
            b"kept-aside",
            1_500_000_000,
        );
        write_at(&dest.join("a.txt"), b"old-a", 1_700_000_000);
        let book = run(&source, &dest, true, false);
        assert_eq!(fs::read(dest.join("a.txt")).unwrap(), b"new-a");
        assert_eq!(
            fs::read(dest.join(".conflicts_1").join("old.txt")).unwrap(),
            b"kept-aside"
        );
        let outcome = undo_pass(book.undo);
        assert!(
            outcome.skipped_names.is_empty(),
            "{:?}",
            outcome.skipped_names
        );
        assert_eq!(fs::read(source.join("a.txt")).unwrap(), b"new-a");
        assert_eq!(
            fs::read(source.join(CONFLICTS_DIR_NAME).join("old.txt")).unwrap(),
            b"kept-aside"
        );
        assert_eq!(fs::read(dest.join("a.txt")).unwrap(), b"old-a");
        assert!(!dest.join(".conflicts_1").exists());
        assert!(!dest.join(CONFLICTS_DIR_NAME).exists());
    }

    #[test]
    fn a_cross_volume_place_checks_length_and_does_not_replace() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src.txt");
        let dst = tmp.path().join("dst.txt");
        fs::write(&src, b"new-bytes").unwrap();
        fs::write(&dst, b"keep-bytes").unwrap();
        let _cross = crate::conflict_resolve::ForceCrossVolume::arm();
        let err = transfer_no_replace(&src, &dst, true).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&src).unwrap(), b"new-bytes");
        assert_eq!(fs::read(&dst).unwrap(), b"keep-bytes");

        let (source, dest) = pair(
            &tmp.path().join("win"),
            b"newer",
            1_800_000_000,
            b"older",
            1_700_000_000,
        );
        let _len = crate::conflict_resolve::FailCopyLengthAfter::successes(1);
        let mut book = Book::default();
        let err = apply_one(&source, &dest, true, false, &mut book).unwrap_err();
        assert!(err.to_string().contains("size"), "{err}");
        assert_eq!(fs::read(&source).unwrap(), b"newer");
        assert_eq!(fs::read(&dest).unwrap(), b"older");
        assert!(
            !dest.parent().unwrap().join(CONFLICTS_DIR_NAME).exists(),
            "the parked file was not put back"
        );
        assert!(!book.undo.has_work());
    }

    #[test]
    fn a_cross_volume_merge_that_fails_midway_undoes_the_part_that_landed() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("src").join("box");
        let dest = tmp.path().join("dst").join("box");
        write_at(&source.join("a.txt"), b"first", 1_600_000_000);
        write_at(&source.join("b.txt"), b"second", 1_600_000_000);
        fs::create_dir_all(&dest).unwrap();
        let book = {
            let _cross = crate::conflict_resolve::ForceCrossVolume::arm();
            let _len = crate::conflict_resolve::FailCopyLengthAfter::successes(1);
            let mut book = Book::default();
            let err = apply_one(&source, &dest, true, false, &mut book).unwrap_err();
            assert!(err.to_string().contains("size"), "{err}");
            assert_eq!(fs::read(dest.join("a.txt")).unwrap(), b"first");
            assert!(!source.join("a.txt").exists());
            assert_eq!(fs::read(source.join("b.txt")).unwrap(), b"second");
            assert!(!dest.join("b.txt").exists());
            book
        };
        let outcome = undo_pass(book.undo);
        assert!(
            outcome.skipped_names.is_empty(),
            "{:?}",
            outcome.skipped_names
        );
        assert_eq!(fs::read(source.join("a.txt")).unwrap(), b"first");
        assert!(!dest.join("a.txt").exists());
        assert_eq!(fs::read(source.join("b.txt")).unwrap(), b"second");
    }

    #[test]
    fn a_cross_volume_undo_that_fails_its_length_check_keeps_the_files() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, dest) = pair(tmp.path(), b"newer", 1_800_000_000, b"older", 1_700_000_000);
        let book = run(&source, &dest, true, false);
        assert!(!source.exists());
        let outcome = {
            let _cross = crate::conflict_resolve::ForceCrossVolume::arm();
            let _len = crate::conflict_resolve::FailCopyLengthAfter::successes(0);
            undo_pass(book.undo)
        };
        assert!(!outcome.skipped_names.is_empty());
        assert_eq!(fs::read(&dest).unwrap(), b"newer");
        assert!(!source.exists());
        assert_eq!(conflicts_body(dest.parent().unwrap()), b"older");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_is_cut_and_copied_as_a_link_even_when_it_is_dangling() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("src").join("note.txt");
        let dest = tmp.path().join("dst").join("note.txt");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        symlink("missing-target", &source).unwrap();
        fs::write(&dest, b"real").unwrap();
        let mut book = Book::default();
        apply_one(&source, &dest, true, false, &mut book).unwrap();
        assert!(fs::symlink_metadata(&source).is_err());
        let kept = dest.with_file_name("note_1.txt");
        assert_eq!(fs::read_link(&kept).unwrap(), Path::new("missing-target"));
        assert_eq!(fs::read(&dest).unwrap(), b"real");
        assert_eq!(book.counts.kept_both, 1);

        let source = tmp.path().join("copy").join("note.txt");
        let dest = tmp.path().join("copy-dst").join("note.txt");
        let target = tmp.path().join("copy").join("other.txt");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::write(&target, b"secret").unwrap();
        symlink("other.txt", &source).unwrap();
        fs::write(&dest, b"real").unwrap();
        let mut book = Book::default();
        apply_one(&source, &dest, false, false, &mut book).unwrap();
        let kept = dest.with_file_name("note_1.txt");
        assert!(fs::symlink_metadata(&kept)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_link(&kept).unwrap(), Path::new("other.txt"));
        assert_eq!(fs::read(&target).unwrap(), b"secret");
        assert!(fs::symlink_metadata(&source)
            .unwrap()
            .file_type()
            .is_symlink());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_that_cannot_be_created_leaves_the_source() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("src").join("note.txt");
        let dest = tmp.path().join("dst").join("note.txt");
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        symlink("missing-target", &source).unwrap();
        fs::write(&dest, b"real").unwrap();
        let mut mode = fs::metadata(dest.parent().unwrap()).unwrap().permissions();
        mode.set_mode(0o555);
        fs::set_permissions(dest.parent().unwrap(), mode).unwrap();
        let mut book = Book::default();
        let err = apply_one(&source, &dest, true, false, &mut book);
        let mut mode = fs::metadata(dest.parent().unwrap()).unwrap().permissions();
        mode.set_mode(0o755);
        fs::set_permissions(dest.parent().unwrap(), mode).unwrap();
        assert!(err.is_err());
        assert!(fs::symlink_metadata(&source)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_link(&source).unwrap(), Path::new("missing-target"));
        assert_eq!(fs::read(&dest).unwrap(), b"real");
        assert!(!book.undo.has_work());
    }

    #[cfg(unix)]
    #[test]
    fn undo_skips_a_parent_that_became_a_symlink() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("src").join("sub").join("note.txt");
        let dest = tmp.path().join("dst").join("note.txt");
        write_at(&source, b"newer", 1_800_000_000);
        write_at(&dest, b"older", 1_700_000_000);
        let book = run(&source, &dest, true, false);
        let parent = source.parent().unwrap();
        fs::remove_dir(parent).unwrap();
        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir(&elsewhere).unwrap();
        symlink(&elsewhere, parent).unwrap();
        let outcome = undo_pass(book.undo);
        assert!(!outcome.skipped_names.is_empty());
        assert!(!elsewhere.join("note.txt").exists());
        assert_eq!(fs::read(&dest).unwrap(), b"newer");
        assert_eq!(conflicts_body(dest.parent().unwrap()), b"older");
    }

    /// A copy's undo deletes the winner, then puts the parked file back on
    /// that name. If the destination parent is now a symlink, both steps
    /// must skip. Deleting the winner first would leave the name empty.
    #[cfg(unix)]
    #[test]
    fn undo_of_a_copy_keeps_the_winner_when_its_parent_is_a_symlink() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let (source, dest) = pair(tmp.path(), b"newer", 1_800_000_000, b"older", 1_700_000_000);
        let book = run(&source, &dest, false, false);
        let parent = dest.parent().unwrap();
        let held = tmp.path().join("held");
        fs::rename(parent, &held).unwrap();
        symlink(&held, parent).unwrap();
        let outcome = undo_pass(book.undo);
        assert!(
            !outcome.skipped_names.is_empty(),
            "{:?}",
            outcome.skipped_names
        );
        assert!(outcome.retry.is_some());
        assert_eq!(fs::read(held.join("note.txt")).unwrap(), b"newer");
        assert_eq!(conflicts_body(&held), b"older");
        assert_eq!(fs::read(&source).unwrap(), b"newer");
    }

    #[cfg(unix)]
    #[test]
    fn a_non_utf8_name_keeps_its_bytes_when_both_stay() {
        use std::os::unix::ffi::OsStringExt;
        let tmp = tempfile::tempdir().unwrap();
        let name = OsString::from_vec(b"caf\xff.txt".to_vec());
        let source = tmp.path().join("src").join(&name);
        let dest = tmp.path().join("dst").join(&name);
        write_at(&source, b"newer", 1_700_000_000);
        write_at(&dest, b"older-different", 1_700_000_000);
        let book = run(&source, &dest, true, false);
        assert_eq!(book.counts.kept_both, 1);
        let mut kept_name = OsString::from_vec(b"caf\xff".to_vec());
        kept_name.push("_1.txt");
        let kept = dest.parent().unwrap().join(kept_name);
        assert_eq!(fs::read(&kept).unwrap(), b"newer");
        assert_eq!(fs::read(&dest).unwrap(), b"older-different");
        assert!(!kept.ends_with("file_1"));
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_is_kept_beside_and_its_target_is_not_entered() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("target");
        fs::create_dir(&target).unwrap();
        fs::write(target.join("secret.txt"), b"do-not-merge").unwrap();
        let source = tmp.path().join("src").join("box");
        let dest = tmp.path().join("dst").join("box");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("secret.txt"), b"incoming").unwrap();
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        // Wine returns error 50 for the mount-point ioctl and does not keep a
        // directory symlink either. The assertions below run when a link was
        // actually created, which is a normal Windows volume.
        let linked = match create_junction(&dest, &target) {
            Ok(()) => true,
            Err(err) if err.raw_os_error() == Some(50) => {
                let _ = fs::remove_dir(&dest);
                std::os::windows::fs::symlink_dir(&target, &dest).is_ok()
                    && fs::symlink_metadata(&dest).is_ok()
            }
            Err(err) => panic!("junction: {err}"),
        };
        if !linked {
            crate::fs_safe::skip_link("skipped: this environment cannot create a junction");
            return;
        }
        let meta = fs::symlink_metadata(&dest).unwrap();
        assert!(
            crate::conflict_resolve::metadata_is_link(&meta),
            "the junction was not a reparse point"
        );
        let book = run(&source, &dest, true, false);
        assert_eq!(book.counts.kept_both, 1);
        assert_eq!(
            fs::read(target.join("secret.txt")).unwrap(),
            b"do-not-merge"
        );
        assert!(!target.join("secret_1.txt").exists());
        let kept = dest.with_file_name("box_1");
        assert_eq!(fs::read(kept.join("secret.txt")).unwrap(), b"incoming");
    }

    /// A directory with a mount-point reparse tag. `mklink /J` under wine
    /// reports success and does not create the name, so the test writes the
    /// reparse point itself. No new dependency: the ioctl code is a number.
    #[cfg(windows)]
    fn create_junction(link: &Path, target: &Path) -> io::Result<()> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_WRITE, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        };
        use windows_sys::Win32::System::IO::DeviceIoControl;

        fs::create_dir(link)?;
        let absolute = fs::canonicalize(target)?;
        let text = absolute.to_string_lossy();
        let bare = text.strip_prefix(r"\\?\").unwrap_or(text.as_ref());
        let substitute: Vec<u16> = format!(r"\??\{bare}").encode_utf16().collect();
        let print: Vec<u16> = bare.encode_utf16().collect();
        let mut path_buf = substitute.clone();
        path_buf.push(0);
        let print_offset = u16::try_from(path_buf.len() * 2).unwrap();
        path_buf.extend_from_slice(&print);
        path_buf.push(0);
        let sub_len = u16::try_from(substitute.len() * 2).unwrap();
        let print_len = u16::try_from(print.len() * 2).unwrap();
        let path_bytes = u16::try_from(path_buf.len() * 2).unwrap();
        let data_len = 8u16 + path_bytes;
        let mut buf = Vec::with_capacity(8 + path_buf.len() * 2);
        buf.extend_from_slice(&0xA000_0003u32.to_le_bytes());
        buf.extend_from_slice(&data_len.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&sub_len.to_le_bytes());
        buf.extend_from_slice(&print_offset.to_le_bytes());
        buf.extend_from_slice(&print_len.to_le_bytes());
        for unit in &path_buf {
            buf.extend_from_slice(&unit.to_le_bytes());
        }

        let mut link_w: Vec<u16> = link.as_os_str().encode_wide().collect();
        link_w.push(0);
        let handle = unsafe {
            CreateFileW(
                link_w.as_ptr(),
                GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                589988,
                buf.as_ptr().cast(),
                u32::try_from(buf.len()).unwrap(),
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        unsafe { CloseHandle(handle) };
        if ok == 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_conflicts_name_matches_without_regard_to_case() {
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("src").join(".Conflicts");
        let dest = tmp.path().join("dst").join(".conflicts");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&dest).unwrap();
        fs::write(source.join("secret.txt"), b"incoming").unwrap();
        fs::write(dest.join("secret.txt"), b"stay").unwrap();
        let book = run(&source, &dest, true, false);
        assert_eq!(book.counts.kept_both, 1);
        assert_eq!(fs::read(dest.join("secret.txt")).unwrap(), b"stay");
        let kept = fs::read_dir(dest.parent().unwrap())
            .unwrap()
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .find(|path| path != &dest && path.is_dir())
            .expect("the incoming tree beside .conflicts");
        assert_eq!(fs::read(kept.join("secret.txt")).unwrap(), b"incoming");
    }

    fn symlink_dir(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_dir(target, link).is_ok()
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (target, link);
            false
        }
    }

    /// Wine can report that a directory symlink was created and then fail the
    /// next lstat, or leave a name that is neither a symlink nor a reparse
    /// point. That is not a link this test can use.
    fn dir_link_visible(path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok_and(|meta| {
            meta.file_type().is_symlink() || {
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    (meta.file_attributes() & 0x400) != 0
                }
                #[cfg(not(windows))]
                {
                    false
                }
            }
        })
    }

    fn pinned_cut(
        pin: &Path,
        source: &Path,
        dest: &Path,
        source_rel: &[&str],
        dest_rel: &[&str],
    ) -> Result<Book, CopyReport> {
        use crate::pinned_write::{PinnedWrite, RelStep};
        let steps = |names: &[&str]| -> Vec<RelStep> {
            names
                .iter()
                .map(|name| RelStep::Name(std::ffi::OsString::from(*name)))
                .collect()
        };
        let write = PinnedWrite::open(pin, dest, steps(dest_rel)).map_err(fail_report)?;
        let mut book = Book::default();
        apply_pinned(
            write,
            source,
            Some(steps(source_rel)),
            dest,
            true,
            false,
            &mut book,
        )?;
        Ok(book)
    }

    /// A cut merge that skips an identical file must leave that file in the
    /// source. Deleting the source tree with `remove_dir_all` would remove it.
    #[test]
    fn a_pinned_cut_merge_keeps_a_skipped_same_file() {
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        let source = pin.join("src").join("box");
        let dest = pin.join("dst").join("box");
        write_at(&source.join("same.txt"), b"same", 1_700_000_100);
        write_at(&dest.join("same.txt"), b"same", 1_700_000_100);
        let book = pinned_cut(&pin, &source, &dest, &["src", "box"], &["dst", "box"]).unwrap();
        assert_eq!(book.counts.skipped_same, 1);
        assert_eq!(
            fs::read(source.join("same.txt")).unwrap(),
            b"same",
            "the skipped source file was removed"
        );
        assert!(
            source.is_dir(),
            "the source folder still held the skipped file"
        );
    }

    /// A cut that moves the only file removes the empty source directory
    /// through the pin handle.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "wine이 핀 디렉터리를 만들지 못하면 이 시험은 건너뛴다"
    )]
    fn a_pinned_cut_merge_removes_an_empty_source_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        let source = pin.join("src").join("box");
        let dest = pin.join("dst").join("box");
        write_at(&source.join("note.txt"), b"note", 1_700_000_100);
        fs::create_dir_all(&dest).unwrap();
        let book = pinned_cut(&pin, &source, &dest, &["src", "box"], &["dst", "box"]);
        if fs::read(dest.join("note.txt")).ok().as_deref() != Some(&b"note"[..]) {
            panic!("the pin handle could not move the file");
        }
        book.unwrap();
        assert!(
            !source.exists(),
            "the emptied source folder was left behind"
        );
    }

    /// Swapping an ancestor of the source for a link must not delete the
    /// directory that link points at.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "wine이 조상 디렉터리 링크를 만든 뒤 상태를 읽지 못한다"
    )]
    fn a_pinned_cut_merge_does_not_delete_through_an_ancestor_link() {
        thread_local! {
            static SLOT: std::cell::RefCell<Option<(PathBuf, PathBuf)>> =
                const { std::cell::RefCell::new(None) };
        }
        fn plant() {
            SLOT.with(|slot| {
                let (hold, outside) = slot.borrow().clone().expect("ancestor paths");
                let moved = hold.with_file_name("hold-real");
                if fs::rename(&hold, &moved).is_err() {
                    return;
                }
                if !symlink_dir(&outside, &hold) {
                    let _ = fs::rename(&moved, &hold);
                }
            });
        }
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        let hold = pin.join("hold");
        let source = hold.join("box");
        let dest = pin.join("dst").join("box");
        let outside = tmp.path().join("outside");
        let secret = outside.join("box").join("secret.txt");
        write_at(&source.join("same.txt"), b"same", 1_700_000_100);
        write_at(&dest.join("same.txt"), b"same", 1_700_000_100);
        write_at(&secret, b"secret", 1_700_000_100);
        let probe = tmp.path().join("probe-link");
        if !symlink_dir(&outside, &probe) || !dir_link_visible(&probe) {
            panic!("a directory symlink could not be created");
        }
        let _ = fs::remove_file(&probe);
        SLOT.with(|slot| slot.replace(Some((hold.clone(), outside))));
        arm_before_pin_remove(plant);
        let applied = pinned_cut(&pin, &source, &dest, &["hold", "box"], &["dst", "box"]);
        clear_before_pin_remove();
        let linked = fs::symlink_metadata(&hold)
            .map(|meta| meta.file_type().is_symlink())
            .unwrap_or(false);
        if !linked {
            panic!("the ancestor directory was not replaced with a link");
        }
        assert!(
            matches!(applied, Err(ref report) if report == super::PIN_LINK_NOT_FOLLOWED),
            "the cut did not refuse the ancestor link: {applied:?}"
        );
        assert_eq!(
            fs::read(&secret).unwrap(),
            b"secret",
            "the merge deleted through the ancestor link"
        );
        assert!(
            fs::symlink_metadata(&secret).unwrap().is_file(),
            "the link target was emptied"
        );
    }

    /// `remove_dir_all` follows an ancestor symlink and deletes the target.
    /// Opening each component without following it must refuse instead.
    #[test]
    #[cfg_attr(windows, ignore = "wine이 디렉터리 링크를 만든 뒤 상태를 읽지 못한다")]
    fn removing_a_tree_does_not_follow_an_ancestor_link() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        let secret = real.join("box").join("secret.txt");
        write_at(&secret, b"secret", 1_700_000_100);
        let link = tmp.path().join("link");
        if !symlink_dir(&real, &link) || !dir_link_visible(&link) {
            panic!("a directory symlink could not be created");
        }
        let err = crate::pinned_write::remove_tree_nofollow(&link.join("box"));
        assert!(
            matches!(err, Err(crate::pinned_write::Fail::Link)),
            "an ancestor link was not refused"
        );
        assert_eq!(
            fs::read(&secret).unwrap(),
            b"secret",
            "the delete followed the ancestor link"
        );
    }

    #[test]
    fn removing_a_tree_without_a_link_removes_that_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("box");
        write_at(&dir.join("a.txt"), b"a", 1_700_000_100);
        write_at(&dir.join("sub").join("b.txt"), b"b", 1_700_000_100);
        let removed = crate::pinned_write::remove_tree_nofollow(&dir);
        assert!(
            removed.is_ok(),
            "the real directory was not removed: {removed:?}"
        );
        assert!(!dir.exists(), "the real directory was left behind");
        assert!(tmp.path().exists());
    }

    fn symlink_file(target: &Path, link: &Path) -> bool {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
        #[cfg(windows)]
        {
            std::os::windows::fs::symlink_file(target, link).is_ok()
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = (target, link);
            false
        }
    }

    /// `..` is handed to the walk without folding. Opening that step writes
    /// the file that now sits beside the directory the hook moved.
    #[test]
    fn a_parent_step_is_refused_without_being_folded() {
        thread_local! {
            static SLOT: std::cell::RefCell<Option<(PathBuf, PathBuf)>> =
                const { std::cell::RefCell::new(None) };
        }
        fn plant() {
            SLOT.with(|slot| {
                let (sub, outside) = slot.borrow().clone().expect("parent step paths");
                fs::rename(&sub, outside.join("moved")).unwrap();
            });
        }
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        let sub = pin.join("sub");
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(pin.join("escaped.txt"), b"old").unwrap();
        fs::write(outside.join("escaped.txt"), b"safe").unwrap();
        let src = tmp.path().join("src.txt");
        fs::write(&src, b"NEW").unwrap();
        SLOT.with(|slot| slot.replace(Some((sub, outside.clone()))));
        crate::pinned_write::arm_before_parent_open(plant);
        let write = crate::pinned_write::PinnedWrite::open(
            &pin,
            &outside.join("escaped.txt"),
            vec![
                crate::pinned_write::RelStep::Name("sub".into()),
                crate::pinned_write::RelStep::Up,
                crate::pinned_write::RelStep::Name("escaped.txt".into()),
            ],
        )
        .unwrap();
        let err = write.commit(&src, false);
        assert!(
            matches!(err, Err(crate::pinned_write::Fail::Unreadable)),
            "a parent step was opened"
        );
        assert_eq!(fs::read(outside.join("escaped.txt")).unwrap(), b"safe");
        assert_eq!(fs::read(pin.join("escaped.txt")).unwrap(), b"old");
    }

    /// A destination that folds into the source with `..` is refused. The
    /// fold does not follow the symlink, so the file outside the source is
    /// not created.
    #[test]
    #[cfg_attr(windows, ignore = "wine이 디렉터리 링크를 만든 뒤 경로를 접지 못한다")]
    fn a_pin_copy_refuses_a_path_that_folds_into_the_source() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = tmp.path().join("tree");
        let elsewhere = tmp.path().join("elsewhere");
        fs::create_dir_all(tree.join("sub")).unwrap();
        fs::create_dir(&elsewhere).unwrap();
        fs::write(tree.join("file.txt"), b"inside").unwrap();
        assert!(
            symlink_dir(&elsewhere, &tree.join("sub").join("link")),
            "a directory symlink is required"
        );
        let dest = tree.join("sub").join("link").join("..").join("nested.txt");
        let write = crate::pinned_write::PinnedWrite::open(
            &tree,
            &dest,
            vec![crate::pinned_write::RelStep::Name("nested.txt".into())],
        )
        .unwrap();
        let mut book = Book::default();
        let err = apply_pinned(write, &tree, None, &dest, false, false, &mut book).unwrap_err();
        assert!(
            err == crate::fs_engine::COPIED_INTO_ITSELF,
            "the folded path was copied: {err}"
        );
        assert!(
            !tmp.path().join("nested.txt").exists(),
            "the copy followed the symlink out of the source"
        );
    }

    /// The source is read through the pin handle. A symlink planted on the
    /// source directory after the pin is open must not supply the bytes.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "wine이 원본 디렉터리 링크를 만든 뒤 상태를 읽지 못한다"
    )]
    fn a_pinned_source_is_read_through_the_open_handle() {
        thread_local! {
            static SLOT: std::cell::RefCell<Option<(PathBuf, PathBuf)>> =
                const { std::cell::RefCell::new(None) };
        }
        fn plant() {
            SLOT.with(|slot| {
                let (sub, outside) = slot.borrow().clone().expect("source paths");
                let real = sub.parent().unwrap().join("sub-real");
                fs::rename(&sub, &real).unwrap();
                assert!(
                    symlink_dir(&outside, &sub),
                    "the source directory was not replaced"
                );
            });
        }
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        let sub = pin.join("sub");
        let outside = tmp.path().join("outside");
        write_at(&sub.join("a.txt"), b"original", 1_800_000_000);
        write_at(&outside.join("a.txt"), b"other", 1_800_000_000);
        write_at(&pin.join("b.txt"), b"old", 1_700_000_000);
        let write = crate::pinned_write::PinnedWrite::open(
            &pin,
            &pin.join("b.txt"),
            vec![crate::pinned_write::RelStep::Name("b.txt".into())],
        )
        .unwrap();
        SLOT.with(|slot| slot.replace(Some((sub.clone(), outside))));
        crate::pinned_write::arm_pinned_write_gap(plant);
        let mut book = Book::default();
        let _ = apply_pinned(
            write,
            &sub.join("a.txt"),
            Some(vec![
                crate::pinned_write::RelStep::Name("sub".into()),
                crate::pinned_write::RelStep::Name("a.txt".into()),
            ]),
            &pin.join("b.txt"),
            false,
            false,
            &mut book,
        );
        assert_ne!(
            fs::read(pin.join("b.txt")).unwrap(),
            b"other",
            "the source was read through the planted link"
        );
    }

    /// `renameat` without a no-replace flag overwrites a name that appears
    /// after the missing check. The planted bytes must stay.
    #[test]
    fn a_pin_rename_does_not_replace_a_name_that_appears() {
        thread_local! {
            static SLOT: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
        }
        fn plant() {
            SLOT.with(|slot| {
                let dest = slot.borrow().clone().expect("dest path");
                fs::write(dest, b"planted").unwrap();
            });
        }
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        fs::create_dir(&pin).unwrap();
        fs::write(pin.join("a.txt"), b"mine").unwrap();
        let dest = pin.join("b.txt");
        SLOT.with(|slot| slot.replace(Some(dest.clone())));
        crate::pinned_write::arm_before_rename(plant);
        let session = crate::pinned_write::PinSession::open(&pin).unwrap();
        let err = session.move_name(
            &[crate::pinned_write::RelStep::Name("a.txt".into())],
            &[crate::pinned_write::RelStep::Name("b.txt".into())],
        );
        assert!(err.is_err(), "the name that appeared was replaced");
        assert_eq!(fs::read(pin.join("a.txt")).unwrap(), b"mine");
        assert_eq!(fs::read(&dest).unwrap(), b"planted");
    }

    /// The destination id is read, then the test plants a different inode,
    /// then the rename runs. The planted bytes must stay. Removing the
    /// recheck after the hook replaces them with the source.
    #[test]
    #[cfg(unix)]
    fn a_move_does_not_replace_an_inode_planted_after_the_id_check() {
        thread_local! {
            static SLOT: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
        }
        fn plant() {
            SLOT.with(|slot| {
                let dest = slot.borrow().clone().expect("dest");
                fs::remove_file(&dest).unwrap();
                fs::write(&dest, b"planted").unwrap();
            });
        }
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        fs::create_dir(&pin).unwrap();
        let dest = pin.join("b.txt");
        fs::write(&dest, b"original").unwrap();
        let source = tmp.path().join("src.txt");
        fs::write(&source, b"moving").unwrap();
        SLOT.with(|slot| slot.replace(Some(dest.clone())));
        crate::pinned_write::arm_before_rename(plant);
        let write = crate::pinned_write::PinnedWrite::open(
            &pin,
            &dest,
            vec![crate::pinned_write::RelStep::Name("b.txt".into())],
        )
        .unwrap();
        let err = write.commit(&source, true);
        assert!(err.is_err(), "the planted inode was replaced: {err:?}");
        assert_eq!(fs::read(&dest).unwrap(), b"planted");
        assert_eq!(fs::read(&source).unwrap(), b"moving");
    }

    /// The directory fd is already open. Swapping its path for a symlink
    /// must not make the rename follow that link.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "wine이 이동 직전 디렉터리 링크를 만든 뒤 상태를 읽지 못한다"
    )]
    fn a_pin_move_uses_the_open_directory() {
        thread_local! {
            static SLOT: std::cell::RefCell<Option<(PathBuf, PathBuf)>> =
                const { std::cell::RefCell::new(None) };
        }
        fn plant() {
            SLOT.with(|slot| {
                let (sub, outside) = slot.borrow().clone().expect("move paths");
                let real = sub.parent().unwrap().join("sub-real");
                fs::rename(&sub, &real).unwrap();
                assert!(symlink_dir(&outside, &sub), "the parent was not replaced");
            });
        }
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        let sub = pin.join("sub");
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&sub).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(sub.join("secret"), b"mine").unwrap();
        fs::write(outside.join("secret"), b"safe").unwrap();
        SLOT.with(|slot| slot.replace(Some((sub.clone(), outside.clone()))));
        crate::pinned_write::arm_before_rename(plant);
        let session = crate::pinned_write::PinSession::open(&pin).unwrap();
        session
            .move_name(
                &[
                    crate::pinned_write::RelStep::Name("sub".into()),
                    crate::pinned_write::RelStep::Name("secret".into()),
                ],
                &[
                    crate::pinned_write::RelStep::Name("sub".into()),
                    crate::pinned_write::RelStep::Name("other".into()),
                ],
            )
            .unwrap();
        assert_eq!(fs::read(outside.join("secret")).unwrap(), b"safe");
        assert_eq!(
            fs::read(pin.join("sub-real").join("other")).unwrap(),
            b"mine"
        );
    }

    /// Open a directory so its modified time can be set. Windows `File::open`
    /// does not pass `FILE_FLAG_BACKUP_SEMANTICS`, and the stamp needs
    /// `FILE_WRITE_ATTRIBUTES`.
    fn open_directory_for_stamp(path: &Path) -> fs::File {
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_WRITE_ATTRIBUTES,
            };
            fs::OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(path)
                .unwrap()
        }
        #[cfg(not(windows))]
        {
            fs::File::open(path).unwrap()
        }
    }

    /// Changing a child, then putting the directory mtime back, must still
    /// refuse the undo. The root stamp alone would allow it.
    #[test]
    fn a_changed_child_blocks_undo_of_a_moved_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        fs::create_dir_all(pin.join("src")).unwrap();
        fs::write(pin.join("src").join("child.txt"), b"old").unwrap();
        let dest = pin.join("dst");
        let write = crate::pinned_write::PinnedWrite::open(
            &pin,
            &dest,
            vec![crate::pinned_write::RelStep::Name("dst".into())],
        )
        .unwrap();
        let mut book = Book::default();
        apply_pinned(
            write,
            &pin.join("src"),
            Some(vec![crate::pinned_write::RelStep::Name("src".into())]),
            &dest,
            true,
            false,
            &mut book,
        )
        .unwrap();
        let dir_time = fs::metadata(&dest).unwrap().modified().unwrap();
        fs::write(dest.join("child.txt"), b"changed").unwrap();
        // `File::open` on Windows opens a directory without
        // `FILE_FLAG_BACKUP_SEMANTICS` and returns access denied (os error 5).
        // The stamp is written through a handle that has that flag and
        // `FILE_WRITE_ATTRIBUTES`, which `SetFileTime` requires.
        let dir = open_directory_for_stamp(&dest);
        dir.set_modified(dir_time).unwrap();
        let outcome = undo_pass(book.undo);
        assert_eq!(outcome.restored, 0, "the changed tree was moved back");
        assert!(!outcome.skipped_names.is_empty());
        assert_eq!(fs::read(dest.join("child.txt")).unwrap(), b"changed");
    }

    /// Two names of one pin file. Dropping the read-before-truncate branch
    /// empties that inode and copies the emptiness back.
    #[test]
    fn a_same_inode_copy_reads_the_bytes_before_it_truncates() {
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        fs::create_dir(&pin).unwrap();
        let a = pin.join("a.txt");
        let b = pin.join("b.txt");
        fs::write(&a, b"kept-bytes").unwrap();
        #[cfg(unix)]
        fs::hard_link(&a, &b).unwrap();
        #[cfg(not(unix))]
        if fs::hard_link(&a, &b).is_err() {
            crate::fs_safe::skip_link("skipped: hard links are not available");
            return;
        }
        let session = crate::pinned_write::PinSession::open(&pin).unwrap();
        session
            .copy_between(
                &[crate::pinned_write::RelStep::Name("a.txt".into())],
                &[crate::pinned_write::RelStep::Name("b.txt".into())],
            )
            .unwrap();
        assert_eq!(fs::read(&a).unwrap(), b"kept-bytes");
        assert_eq!(fs::read(&b).unwrap(), b"kept-bytes");
    }

    /// The directory was renamed before the child snapshot. A link inside it
    /// makes that snapshot fail, and the undo record still has to be there.
    #[test]
    fn a_moved_tree_keeps_its_undo_when_the_child_snapshot_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        let src = pin.join("src");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("child.txt"), b"old").unwrap();
        if !symlink_file(Path::new("child.txt"), &src.join("link")) {
            crate::fs_safe::skip_link("skipped: this environment cannot create a file symlink");
            return;
        }
        let dest = pin.join("dst");
        let write = crate::pinned_write::PinnedWrite::open(
            &pin,
            &dest,
            vec![crate::pinned_write::RelStep::Name("dst".into())],
        )
        .unwrap();
        let mut book = Book::default();
        apply_pinned(
            write,
            &src,
            Some(vec![crate::pinned_write::RelStep::Name("src".into())]),
            &dest,
            true,
            false,
            &mut book,
        )
        .unwrap();
        assert!(
            book.undo.has_work(),
            "the moved tree left no undo after the child snapshot failed"
        );
        assert!(!src.exists(), "the directory was not moved");
        assert_eq!(fs::read(dest.join("child.txt")).unwrap(), b"old");
        let outcome = undo_pass(book.undo);
        assert!(outcome.restored > 0, "undo did not put the tree back");
        assert_eq!(fs::read(src.join("child.txt")).unwrap(), b"old");
        assert!(!dest.exists(), "the destination was left behind");
    }

    /// A directory this pass created is undo work even when no file was
    /// placed. A directory that was already there is not removed.
    #[test]
    #[cfg_attr(windows, ignore = "wine에서 파일 심볼릭 링크를 만들지 못한다")]
    fn a_directory_created_for_a_failed_copy_is_removed_on_undo() {
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        let src = pin.join("src");
        fs::create_dir_all(&src).unwrap();
        assert!(symlink_file(Path::new("missing"), &src.join("link")));
        let created = pin.join("created");
        let write = crate::pinned_write::PinnedWrite::open(
            &pin,
            &created,
            vec![crate::pinned_write::RelStep::Name("created".into())],
        )
        .unwrap();
        let mut book = Book::default();
        let err = apply_pinned(
            write,
            &src,
            Some(vec![crate::pinned_write::RelStep::Name("src".into())]),
            &created,
            false,
            false,
            &mut book,
        );
        assert!(err.is_err(), "the link child was copied");
        assert!(book.undo.has_work(), "the new directory was not undo work");
        undo_pass(book.undo);
        assert!(
            !created.exists(),
            "the directory created this pass was left"
        );

        let existing = pin.join("existing");
        fs::create_dir(&existing).unwrap();
        let write = crate::pinned_write::PinnedWrite::open(
            &pin,
            &existing,
            vec![crate::pinned_write::RelStep::Name("existing".into())],
        )
        .unwrap();
        let mut book = Book::default();
        let _ = apply_pinned(
            write,
            &src,
            Some(vec![crate::pinned_write::RelStep::Name("src".into())]),
            &existing,
            false,
            false,
            &mut book,
        );
        assert!(
            !book.undo.has_work(),
            "a directory that already existed was recorded"
        );
        assert!(existing.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_non_utf8_name_is_numbered_without_replacement_characters() {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        fs::create_dir(&pin).unwrap();
        let raw = std::ffi::OsString::from_vec(b"caf\xff.txt".to_vec());
        fs::write(pin.join(&raw), b"x").unwrap();
        let session = crate::pinned_write::PinSession::open(&pin).unwrap();
        let numbered = free_child(&session, &[], &raw).unwrap();
        let bytes = numbered.as_bytes();
        assert!(
            bytes.windows(4).any(|window| window == b"caf\xff"),
            "the name lost a byte: {bytes:?}"
        );
    }

    /// Moving a pin file out refuses a symlink on the way to the new parent.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "wine이 핀 밖 부모 링크를 만든 뒤 상태를 읽지 못한다"
    )]
    fn a_rename_out_refuses_a_link_on_the_way_to_the_parent() {
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        fs::create_dir(&pin).unwrap();
        fs::write(pin.join("a.txt"), b"a").unwrap();
        let outside = tmp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        let via = tmp.path().join("via");
        assert!(symlink_dir(&outside, &via));
        let session = crate::pinned_write::PinSession::open(&pin).unwrap();
        let err = session.rename_out(
            &[crate::pinned_write::RelStep::Name("a.txt".into())],
            &via.join("a.txt"),
        );
        assert!(matches!(err, Err(crate::pinned_write::Fail::Link)));
        assert_eq!(fs::read(pin.join("a.txt")).unwrap(), b"a");
        assert!(!outside.join("a.txt").exists());
    }

    /// After `kind` says this is a directory, replacing it with a symlink
    /// must not let the delete open the link target.
    #[cfg(unix)]
    #[test]
    fn a_directory_replaced_after_kind_is_not_followed() {
        thread_local! {
            static SLOT: std::cell::RefCell<Option<(PathBuf, PathBuf)>> =
                const { std::cell::RefCell::new(None) };
        }
        fn plant(name: &std::ffi::OsStr) {
            if name != "mid" {
                return;
            }
            crate::pinned_write::disarm_after_directory_kind();
            SLOT.with(|slot| {
                let (mid, outside) = slot.borrow().clone().expect("mid paths");
                let real = mid.parent().unwrap().join("mid-real");
                fs::rename(&mid, &real).unwrap();
                std::os::unix::fs::symlink(&outside, &mid).unwrap();
            });
        }
        let tmp = tempfile::tempdir().unwrap();
        let mid = tmp.path().join("hold").join("mid");
        fs::create_dir_all(mid.join("box")).unwrap();
        fs::write(mid.join("box").join("keep.txt"), b"keep").unwrap();
        let outside = tmp.path().join("outside");
        fs::create_dir_all(outside.join("box")).unwrap();
        fs::write(outside.join("box").join("secret"), b"secret").unwrap();
        SLOT.with(|slot| slot.replace(Some((mid.clone(), outside.clone()))));
        crate::pinned_write::arm_after_directory_kind(plant);
        let err = crate::pinned_write::remove_tree_nofollow(&mid.join("box"));
        assert!(
            matches!(err, Err(crate::pinned_write::Fail::Link)),
            "opening the replaced directory did not refuse the link: {err:?}"
        );
        assert!(
            fs::symlink_metadata(outside.join("box").join("secret"))
                .unwrap()
                .is_file(),
            "without O_NOFOLLOW the open follows the link and removes the target"
        );
        assert_eq!(
            fs::read(outside.join("box").join("secret")).unwrap(),
            b"secret"
        );
        assert_eq!(
            fs::read(
                tmp.path()
                    .join("hold")
                    .join("mid-real")
                    .join("box")
                    .join("keep.txt")
            )
            .unwrap(),
            b"keep"
        );
    }

    /// A link anywhere in the tree refuses the delete before any sibling goes.
    #[test]
    #[cfg_attr(windows, ignore = "wine에서 파일 심볼릭 링크를 만들지 못한다")]
    fn a_tree_with_a_link_is_not_deleted() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("box");
        write_at(&dir.join("a.txt"), b"a", 1_700_000_100);
        write_at(&dir.join("b.txt"), b"b", 1_700_000_100);
        let outside = tmp.path().join("out");
        write_at(&outside.join("secret"), b"secret", 1_700_000_100);
        assert!(symlink_file(&outside.join("secret"), &dir.join("link")));
        let err = crate::pinned_write::remove_tree_nofollow(&dir);
        assert!(matches!(err, Err(crate::pinned_write::Fail::Link)));
        assert_eq!(fs::read(dir.join("a.txt")).unwrap(), b"a");
        assert_eq!(fs::read(dir.join("b.txt")).unwrap(), b"b");
        assert_eq!(fs::read(outside.join("secret")).unwrap(), b"secret");
    }

    #[cfg(unix)]
    #[test]
    fn an_access_error_is_not_a_full_directory() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        let empty = pin.join("empty");
        fs::create_dir_all(&empty).unwrap();
        let session = crate::pinned_write::PinSession::open(&pin).unwrap();
        let mut perms = fs::metadata(&pin).unwrap().permissions();
        perms.set_mode(0o555);
        fs::set_permissions(&pin, perms.clone()).unwrap();
        let err = session.remove_empty_dir(&[crate::pinned_write::RelStep::Name("empty".into())]);
        perms.set_mode(0o755);
        fs::set_permissions(&pin, perms).unwrap();
        assert!(matches!(err, Err(crate::pinned_write::Fail::Unreadable)));
        assert!(empty.exists());
        fs::write(empty.join("x"), b"x").unwrap();
        let err = session.remove_empty_dir(&[crate::pinned_write::RelStep::Name("empty".into())]);
        assert!(matches!(err, Err(crate::pinned_write::Fail::NotEmpty)));
        assert!(empty.join("x").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn copying_a_symlink_onto_its_target_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        fs::create_dir(&pin).unwrap();
        let target = pin.join("target.txt");
        fs::write(&target, b"hello").unwrap();
        let link = pin.join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let before = fs::metadata(&target).unwrap().modified().unwrap();
        let write = crate::pinned_write::PinnedWrite::open(
            &pin,
            &target,
            vec![crate::pinned_write::RelStep::Name("target.txt".into())],
        )
        .unwrap();
        let err = write.commit(&link, false).unwrap_err();
        assert!(
            matches!(err, crate::pinned_write::Fail::Copy(ref report) if report == crate::fs_engine::COPIED_INTO_ITSELF)
        );
        assert_eq!(fs::metadata(&target).unwrap().modified().unwrap(), before);
        assert_eq!(fs::read(&target).unwrap(), b"hello");
    }

    #[cfg(unix)]
    #[test]
    fn moving_a_symlink_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        fs::create_dir(&pin).unwrap();
        let target = pin.join("target.txt");
        fs::write(&target, b"hello").unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let write = crate::pinned_write::PinnedWrite::open(
            &pin,
            &target,
            vec![crate::pinned_write::RelStep::Name("target.txt".into())],
        )
        .unwrap();
        let err = write.commit(&link, true).unwrap_err();
        assert!(matches!(err, crate::pinned_write::Fail::Link));
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read(&target).unwrap(), b"hello");
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_keeps_the_source_mode() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        fs::create_dir(&pin).unwrap();
        let src = tmp.path().join("src.txt");
        fs::write(&src, b"body").unwrap();
        let mut perms = fs::metadata(&src).unwrap().permissions();
        perms.set_mode(0o600);
        fs::set_permissions(&src, perms).unwrap();
        let dest = pin.join("dst.txt");
        let write = crate::pinned_write::PinnedWrite::open(
            &pin,
            &dest,
            vec![crate::pinned_write::RelStep::Name("dst.txt".into())],
        )
        .unwrap();
        write.commit(&src, false).unwrap();
        let mode = fs::metadata(&dest).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    /// The wrapper must not turn an access error into success. `NotEmpty` is
    /// the only error it treats as "leave the directory".
    #[cfg(unix)]
    #[test]
    fn a_pin_wrapper_does_not_swallow_an_access_error() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        let empty = pin.join("empty");
        fs::create_dir_all(&empty).unwrap();
        let session = crate::pinned_write::PinSession::open(&pin).unwrap();
        let mut perms = fs::metadata(&pin).unwrap().permissions();
        perms.set_mode(0o555);
        fs::set_permissions(&pin, perms.clone()).unwrap();
        let err = super::remove_empty_through_pin(
            &session,
            &[crate::pinned_write::RelStep::Name("empty".into())],
        );
        perms.set_mode(0o755);
        fs::set_permissions(&pin, perms).unwrap();
        assert!(
            matches!(err, Err(crate::pinned_write::Fail::Unreadable)),
            "an access error was treated as an empty directory: {err:?}"
        );
        assert!(empty.exists(), "the directory was removed");
    }

    /// Mode is applied before the existing bytes are discarded. Discarding
    /// the mode error still fails this test, because the old bytes are gone.
    #[cfg(unix)]
    #[test]
    fn a_mode_failure_leaves_the_existing_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        fs::create_dir(&pin).unwrap();
        let src = tmp.path().join("src.txt");
        fs::write(&src, b"new").unwrap();
        let dest = pin.join("dst.txt");
        fs::write(&dest, b"old").unwrap();
        crate::pinned_write::arm_fail_next_mode();
        let write = crate::pinned_write::PinnedWrite::open(
            &pin,
            &dest,
            vec![crate::pinned_write::RelStep::Name("dst.txt".into())],
        )
        .unwrap();
        let err = write.commit(&src, false);
        assert!(err.is_err(), "the mode failure was ignored");
        assert_eq!(
            fs::read(&dest).unwrap(),
            b"old",
            "the destination was truncated before the mode failed"
        );
    }

    /// A new file is created on the directory handle that is already open.
    /// Swapping an ancestor for a link after that open must not create the
    /// file in the link target.
    #[test]
    #[cfg_attr(
        windows,
        ignore = "wine이 조상 디렉터리 링크를 만든 뒤 상태를 읽지 못한다"
    )]
    fn a_new_file_is_created_on_the_open_directory() {
        thread_local! {
            static SLOT: std::cell::RefCell<Option<(PathBuf, PathBuf)>> =
                const { std::cell::RefCell::new(None) };
        }
        fn plant() {
            SLOT.with(|slot| {
                let (hold, outside) = slot.borrow().clone().expect("create paths");
                let real = hold.with_file_name("hold-real");
                fs::rename(&hold, &real).unwrap();
                if !symlink_dir(&outside, &hold) {
                    let _ = fs::rename(&real, &hold);
                }
            });
        }
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        let hold = pin.join("hold");
        fs::create_dir_all(hold.join("box")).unwrap();
        let outside = tmp.path().join("outside");
        fs::create_dir_all(outside.join("box")).unwrap();
        SLOT.with(|slot| slot.replace(Some((hold.clone(), outside.clone()))));
        crate::pinned_write::arm_before_create(plant);
        let session = crate::pinned_write::PinSession::open(&pin).unwrap();
        let err = session.write_bytes(
            &[
                crate::pinned_write::RelStep::Name("hold".into()),
                crate::pinned_write::RelStep::Name("box".into()),
                crate::pinned_write::RelStep::Name("new.txt".into()),
            ],
            b"new",
        );
        let linked = dir_link_visible(&hold);
        if !linked {
            panic!("the ancestor directory was not replaced with a link");
        }
        assert!(
            err.is_ok(),
            "creating on the open directory failed: {err:?}"
        );
        assert!(
            !outside.join("box").join("new.txt").exists(),
            "the new file was created through the ancestor link"
        );
        assert_eq!(
            fs::read(pin.join("hold-real").join("box").join("new.txt")).unwrap(),
            b"new"
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_directory_record_name_past_the_buffer_is_unreadable() {
        assert!(crate::pinned_write::directory_record_past_the_buffer_is_rejected());
    }

    /// A directory entry with no file id is not opened or deleted by its path.
    #[cfg(windows)]
    #[test]
    fn a_directory_entry_without_a_file_id_is_not_opened_by_path() {
        assert!(crate::pinned_write::directory_without_a_file_id_is_not_opened_by_path());
    }

    /// The parent handle could not be walked (no drive root). The path open
    /// that used to run instead would still move the file.
    #[cfg(windows)]
    #[test]
    fn a_rename_out_does_not_fall_back_to_a_path_open() {
        struct RemoveDir(PathBuf);
        impl Drop for RemoveDir {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let name = format!(
            "aifm-rel-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let rel = PathBuf::from(&name);
        fs::create_dir(&rel).unwrap();
        let _cleanup = RemoveDir(rel.clone());
        let tmp = tempfile::tempdir().unwrap();
        let pin = tmp.path().join("pin");
        fs::create_dir(&pin).unwrap();
        fs::write(pin.join("a.txt"), b"a").unwrap();
        let session = crate::pinned_write::PinSession::open(&pin).unwrap();
        let err = session.rename_out(
            &[crate::pinned_write::RelStep::Name("a.txt".into())],
            &rel.join("a.txt"),
        );
        assert!(err.is_err(), "the path open moved the file: {err:?}");
        assert_eq!(fs::read(pin.join("a.txt")).unwrap(), b"a");
        assert!(!rel.join("a.txt").exists());
    }
}
