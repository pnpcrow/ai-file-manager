//! Drag and drop the way Explorer does it.
//!
//! No modifier moves on the same volume and copies across volumes. Ctrl copies.
//! Shift moves. Alt, or Ctrl+Shift, writes a shortcut. A shortcut is a Shell
//! Link (`.lnk`), which is the file Explorer writes for that gesture.

use eframe::egui;
use std::path::{Path, PathBuf};

/// Ctrl copies. On macOS, Command counts as Ctrl. Elsewhere Command does not,
/// even where a toolkit aliases `command` to Ctrl.
pub fn copy_key(ctrl: bool, command: bool) -> bool {
    if cfg!(target_os = "macos") {
        ctrl || command
    } else {
        ctrl
    }
}

/// Shift, Ctrl, and Alt while the button is down.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

/// What releasing the drag does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    Copy,
    Move,
    /// Write a `.lnk` that points at the source. The source stays where it is.
    Link,
}

/// Explorer's modifier table. Alt wins, then Ctrl+Shift (also a shortcut),
/// then Ctrl (copy), then Shift (move). With no modifier the volume decides.
pub fn effect(mods: Mods, same_volume: bool) -> Effect {
    if mods.alt || (mods.ctrl && mods.shift) {
        Effect::Link
    } else if mods.ctrl {
        Effect::Copy
    } else if mods.shift || same_volume {
        Effect::Move
    } else {
        Effect::Copy
    }
}

/// OLE `MODIFIERKEYS_FLAGS` bits. `MK_SHIFT` is 4, `MK_CONTROL` is 8, and
/// `MK_ALT` is `0x20`. The volume is decided by the caller.
pub fn effect_from_ole_keys(keys: u32, same_volume: bool) -> Effect {
    effect(
        Mods {
            ctrl: keys & 0x0008 != 0,
            shift: keys & 0x0004 != 0,
            alt: keys & 0x0020 != 0,
        },
        same_volume,
    )
}

/// Same volume without resolving a link. Unix compares device ids from a
/// no-follow stat. Windows compares the drive or UNC share written in the path.
pub fn same_volume(left: &Path, right: &Path) -> bool {
    match (
        crate::nofollow::device_id(left),
        crate::nofollow::device_id(right),
    ) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

/// `CoInitializeEx` succeeded, or this thread was already in an OLE apartment.
/// Any other code is a failure and the window stays unregistered so a later
/// frame can try again. `0` is `S_OK`, `1` is `S_FALSE`, `0x80010106` is
/// `RPC_E_CHANGED_MODE`.
pub fn com_init_ready(code: u32) -> bool {
    code == 0 || code == 1 || code == 0x8001_0106
}

/// `true` when `hwnd` still needs `RegisterDragDrop`. Zero is not a window.
/// A hwnd already recorded is the one that succeeded earlier.
pub fn drop_target_pending(hwnd: isize, installed: &std::collections::BTreeSet<isize>) -> bool {
    hwnd != 0 && !installed.contains(&hwnd)
}

/// Remember a window whose drop target was registered.
pub fn remember_drop_hwnd(hwnd: isize, installed: &mut std::collections::BTreeSet<isize>) {
    if hwnd != 0 {
        installed.insert(hwnd);
    }
}

/// Run an OLE callback. A panic becomes `Err` so the caller can return
/// `E_UNEXPECTED` (`0x8000FFFF`) instead of aborting the process.
/// The error carries no payload: the HRESULT is the whole report.
#[allow(clippy::result_unit_err)]
pub fn catch_com<T>(body: impl FnOnce() -> T + std::panic::UnwindSafe) -> Result<T, ()> {
    std::panic::catch_unwind(body).map_err(|_| ())
}

/// HRESULT stored when [`catch_com`] catches a panic.
pub const COM_PANIC_HRESULT: u32 = 0x8000_FFFF;

/// A drop that would write through a link is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refuse {
    Link(PathBuf),
    /// The path could not be stated. This is not a link.
    Unreadable(PathBuf),
    Empty,
    /// Empty, `.`, or any other path that is not absolute.
    NotAbsolute,
}

/// One file the drop will copy, move, or link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    pub source: PathBuf,
    pub dest: PathBuf,
    pub effect: Effect,
}

/// The jobs for dropping `sources` onto `dest_dir`.
pub fn plan(sources: &[PathBuf], dest_dir: &Path, mods: Mods) -> Result<Vec<Job>, Refuse> {
    if !dest_dir.is_absolute() {
        return Err(Refuse::NotAbsolute);
    }
    if sources.is_empty() {
        return Err(Refuse::Empty);
    }
    if crate::nofollow::refuse_link_overwrite(dest_dir) {
        return Err(Refuse::Link(dest_dir.to_path_buf()));
    }
    let mut jobs = Vec::new();
    for source in sources {
        let Some(name) = source.file_name() else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let same = same_volume(source, dest_dir);
        let effect = effect(mods, same);
        let dest = match effect {
            Effect::Link => unused_shortcut_beside(dest_dir, name, source)
                .unwrap_or_else(|| dest_dir.join(shortcut_name(name))),
            Effect::Copy | Effect::Move => dest_dir.join(name),
        };
        match crate::nofollow::walk(&dest) {
            crate::nofollow::Walk::Link if effect == Effect::Link => {
                // The first shortcut name is a link. The next free name is used
                // when one exists; a full list is reported by the drop itself.
            }
            crate::nofollow::Walk::Link => {
                eprintln!(
                    "ai-file-manager: refused overwrite through a link: {}",
                    dest.display()
                );
                return Err(Refuse::Link(dest));
            }
            crate::nofollow::Walk::Io(err) => {
                eprintln!(
                    "ai-file-manager: refused overwrite because the path could not be opened: {} ({err})",
                    dest.display()
                );
                return Err(Refuse::Unreadable(dest));
            }
            crate::nofollow::Walk::Clear => {}
        }
        jobs.push(Job {
            source: source.clone(),
            dest,
            effect,
        });
    }
    if jobs.is_empty() {
        Err(Refuse::Empty)
    } else {
        Ok(jobs)
    }
}

fn shortcut_name(name: &std::ffi::OsStr) -> std::ffi::OsString {
    let mut out = name.to_os_string();
    out.push(".lnk");
    out
}

/// A Shell Link whose local path is `target`. Explorer writes this file for a
/// link drop. The header class id is the documented Shell Link CLSID.
pub fn shell_link(target: &Path) -> Vec<u8> {
    let path = target.to_string_lossy();
    let path_bytes = path.as_bytes();
    let header_size = 0x1cu32;
    let volume = volume_id();
    let volume_offset = header_size;
    let local_offset = volume_offset + volume.len() as u32;
    let suffix_offset = local_offset + path_bytes.len() as u32 + 1;
    let info_size = suffix_offset + 1;
    let mut link_info = Vec::new();
    link_info.extend_from_slice(&info_size.to_le_bytes());
    link_info.extend_from_slice(&header_size.to_le_bytes());
    link_info.extend_from_slice(&1u32.to_le_bytes());
    link_info.extend_from_slice(&volume_offset.to_le_bytes());
    link_info.extend_from_slice(&local_offset.to_le_bytes());
    link_info.extend_from_slice(&0u32.to_le_bytes());
    link_info.extend_from_slice(&suffix_offset.to_le_bytes());
    link_info.extend_from_slice(&volume);
    link_info.extend_from_slice(path_bytes);
    link_info.push(0);
    link_info.push(0);

    let mut header = vec![0u8; 0x4c];
    header[0..4].copy_from_slice(&0x4cu32.to_le_bytes());
    header[4..20].copy_from_slice(&SHELL_LINK_CLSID);
    header[20..24].copy_from_slice(&0x02u32.to_le_bytes()); // HasLinkInfo
    header[24..28].copy_from_slice(&0x80u32.to_le_bytes()); // FILE_ATTRIBUTE_NORMAL
    header[60..64].copy_from_slice(&1u32.to_le_bytes()); // SW_SHOWNORMAL
    let mut out = header;
    out.extend_from_slice(&link_info);
    out
}

fn volume_id() -> Vec<u8> {
    let mut volume = Vec::new();
    volume.extend_from_slice(&0x11u32.to_le_bytes()); // size
    volume.extend_from_slice(&3u32.to_le_bytes()); // DRIVE_FIXED
    volume.extend_from_slice(&0u32.to_le_bytes());
    volume.extend_from_slice(&0x10u32.to_le_bytes()); // label offset
    volume.push(0); // empty label
    volume
}

const SHELL_LINK_CLSID: [u8; 16] = [
    0x01, 0x14, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46,
];

/// The local path stored in a link this module wrote.
pub fn shell_link_target(bytes: &[u8]) -> Option<PathBuf> {
    if bytes.len() < 0x4c || bytes[4..20] != SHELL_LINK_CLSID {
        return None;
    }
    let flags = u32::from_le_bytes(bytes[20..24].try_into().ok()?);
    if flags & 0x02 == 0 {
        return None;
    }
    let info = 0x4c;
    if bytes.len() < info + 28 {
        return None;
    }
    let local = u32::from_le_bytes(bytes[info + 16..info + 20].try_into().ok()?) as usize;
    let at = info + local;
    let end = bytes[at..].iter().position(|byte| *byte == 0)?;
    let text = std::str::from_utf8(&bytes[at..at + end]).ok()?;
    Some(PathBuf::from(text))
}

/// Where a drag may land inside one window.
///
/// `window_id` keeps a row from another window out of the hit test. Both
/// windows number their coordinates from their own top-left, so a rect alone
/// can belong to the wrong window.
#[derive(Debug, Clone, PartialEq)]
pub struct Spot {
    pub rect: egui::Rect,
    pub dest: PathBuf,
    pub window_id: usize,
}

pub fn spot_at(spots: &[Spot], window_id: usize, pos: egui::Pos2) -> Option<&Spot> {
    spots
        .iter()
        .rev()
        .find(|spot| spot.window_id == window_id && spot.rect.contains(pos))
}

/// Screen pixels (`POINTL`) into this viewport's points.
///
/// `origin` is the viewport's top-left in points. `pixels_per_point` is egui's
/// scale. A scale that is not a positive finite number is treated as 1.
pub fn client_point(px: (i32, i32), origin: egui::Pos2, pixels_per_point: f32) -> egui::Pos2 {
    let scale = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
        pixels_per_point
    } else {
        1.0
    };
    egui::pos2(
        px.0 as f32 / scale - origin.x,
        px.1 as f32 / scale - origin.y,
    )
}

/// Where an in-window drag would land if the button came up now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InWindowTarget {
    /// Not over a folder row, a tab, or the empty part of a folder.
    /// Releasing changes nothing.
    Empty,
    /// A settings tab, a path that is not absolute, or another refusal.
    Refused,
    /// Over a folder. `same_folder` means every source already lives there,
    /// so a move would leave the files where they are and a copy would write
    /// `이름 - 복사본`. A tab, a folder row, and the empty part of a list
    /// all use this same value.
    Folder { same_folder: bool },
}

/// The folder under the pointer, whether that spot is a tab, a folder row,
/// or the empty part of a list. A path that is not absolute is refused.
pub fn folder_drop_target(dest: &Path, sources: &[PathBuf]) -> InWindowTarget {
    if !dest.is_absolute() {
        return InWindowTarget::Refused;
    }
    let same_folder = sources.iter().all(|source| {
        source
            .file_name()
            .is_some_and(|name| crate::fs_engine::same_copy_place(&dest.join(name), source))
    });
    InWindowTarget::Folder { same_folder }
}

/// The cursor for a drag that is still inside the window that started it.
///
/// The icon is the operation [`effect`] would perform. A release that changes
/// nothing is [`egui::CursorIcon::NoDrop`]: empty space, a refused target, or
/// a move into the folder the files already occupy. A copy into that folder
/// writes a new name, so it stays [`egui::CursorIcon::Copy`].
pub fn in_window_drag_cursor(
    target: InWindowTarget,
    mods: Mods,
    same_volume: bool,
) -> egui::CursorIcon {
    let InWindowTarget::Folder { same_folder } = target else {
        return egui::CursorIcon::NoDrop;
    };
    let effect = effect(mods, same_volume);
    if same_folder && effect == Effect::Move {
        return egui::CursorIcon::NoDrop;
    }
    match effect {
        Effect::Copy => egui::CursorIcon::Copy,
        Effect::Move => egui::CursorIcon::Move,
        Effect::Link => egui::CursorIcon::Alias,
    }
}

/// Where the pointer is, for deciding whether a drag has left the window.
///
/// `screen_outside` is `GetCursorPos` compared with the native window.
/// `None` means that point is not available. It is used only when egui has
/// already dropped the pointer (`hover_gone`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointerPlace {
    pub hover_inside: bool,
    pub hover_outside: bool,
    pub hover_gone: bool,
    pub screen_outside: Option<bool>,
}

/// The pointer has left the window: egui reports it outside, or it is gone
/// and the screen point is not still inside. A hover that is still inside
/// has not left, even if another flag says otherwise.
pub fn pointer_left_window(place: PointerPlace) -> bool {
    if place.hover_inside {
        return false;
    }
    let screen = if place.hover_gone {
        place.screen_outside
    } else {
        None
    };
    place.hover_outside || screen == Some(true) || (place.hover_gone && screen != Some(false))
}

/// `cursor` and `origin` are screen pixels. `size` is the window in pixels.
/// A size that is not positive is not a window, so the cursor is not outside.
pub fn screen_point_outside(cursor: (i32, i32), origin: (i32, i32), size: (i32, i32)) -> bool {
    if size.0 <= 0 || size.1 <= 0 {
        return false;
    }
    let right = origin.0.saturating_add(size.0);
    let bottom = origin.1.saturating_add(size.1);
    cursor.0 < origin.0 || cursor.1 < origin.1 || cursor.0 >= right || cursor.1 >= bottom
}

/// Facts for offering the drag to another window. The pointer position is
/// [`PointerPlace`]; the rest are the reasons a drag must stay inside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExternalDragFacts {
    pub row_drag: bool,
    pub primary_down: bool,
    pub focused: bool,
    pub overlay_open: bool,
    pub pointer: PointerPlace,
}

/// Start an OS drag when a file-row drag is still held and the pointer has
/// left this window. A dialog, menu, or popup, a drag that is not a file row,
/// a window that lost focus, and a button that is up all stay inside.
pub fn should_offer_external_drag(facts: ExternalDragFacts) -> bool {
    facts.row_drag
        && facts.primary_down
        && facts.focused
        && !facts.overlay_open
        && pointer_left_window(facts.pointer)
}

/// A short name for a diagnostic `drag_cursor` line.
pub fn cursor_name(icon: egui::CursorIcon) -> &'static str {
    match icon {
        egui::CursorIcon::Move => "Move",
        egui::CursorIcon::Copy => "Copy",
        egui::CursorIcon::Alias => "Alias",
        egui::CursorIcon::NoDrop => "NoDrop",
        _ => "Other",
    }
}

/// A short name for a diagnostic `drag_cursor` line.
pub fn in_window_target_name(target: InWindowTarget) -> &'static str {
    match target {
        InWindowTarget::Empty => "empty",
        InWindowTarget::Refused => "refused",
        InWindowTarget::Folder { same_folder: true } => "same-folder",
        InWindowTarget::Folder { same_folder: false } => "folder",
    }
}

/// `DROPEFFECT_NONE`. A refused drop tells the source nothing was done.
pub const OLE_DROPEFFECT_NONE: u32 = 0;
/// `DROPEFFECT_COPY`. The source keeps the file. The app copies or moves later.
pub const OLE_DROPEFFECT_COPY: u32 = 1;
/// `DROPEFFECT_MOVE`. Explorer may delete the source when a drop returns this.
pub const OLE_DROPEFFECT_MOVE: u32 = 2;

/// The effect `IDropTarget::Drop` reports to the source.
///
/// The app moves or copies on a later frame, after the destination folder is
/// known. Reporting move here would let Explorer delete the source first.
/// An accepted drop is therefore always copy. A drop the window will not
/// handle is none. `keys` still travel with the queued drop; they do not
/// change this value.
pub fn ole_drop_effect_out(keys: u32, accepted: bool) -> u32 {
    let _ = keys;
    if accepted {
        OLE_DROPEFFECT_COPY
    } else {
        OLE_DROPEFFECT_NONE
    }
}

/// `DROPEFFECT` bits in the form `0x80000002(scroll+move)`.
pub fn ole_effect_text(effect: u32) -> String {
    let mut parts = Vec::new();
    if effect & 0x8000_0000 != 0 {
        parts.push("scroll");
    }
    if effect & 1 != 0 {
        parts.push("copy");
    }
    if effect & 2 != 0 {
        parts.push("move");
    }
    if effect & 4 != 0 {
        parts.push("link");
    }
    if parts.is_empty() {
        parts.push("none");
    }
    format!("0x{effect:x}({})", parts.join("+"))
}

/// `notes.txt` becomes `notes - 복사본.txt`.
pub fn copy_beside_leaf(file_name: &std::ffi::OsStr) -> std::ffi::OsString {
    let text = file_name.to_string_lossy();
    let (stem, ext) = leaf_stem_ext(&text);
    std::ffi::OsString::from(format!("{stem} - 복사본{ext}"))
}

/// How many `이름 - 복사본 (n)` spellings to try after the unmarked name.
/// `2` tries only `이름 - 복사본`. Tests lower this so a full list is small.
const COPY_BESIDE_LIMIT: u32 = 10_000;

#[cfg(test)]
std::thread_local! {
    static COPY_BESIDE_LIMIT_OVERRIDE: std::cell::Cell<Option<u32>> =
        const { std::cell::Cell::new(None) };
}

/// Puts the copy-name search back to [`COPY_BESIDE_LIMIT`] when dropped.
#[cfg(test)]
pub struct CopyBesideLimitGuard;

/// Tries copy names only up to `limit`, exclusive, until this value is dropped.
#[cfg(test)]
pub fn set_copy_beside_limit(limit: u32) -> CopyBesideLimitGuard {
    COPY_BESIDE_LIMIT_OVERRIDE.with(|cell| cell.set(Some(limit)));
    CopyBesideLimitGuard
}

#[cfg(test)]
impl Drop for CopyBesideLimitGuard {
    fn drop(&mut self) {
        COPY_BESIDE_LIMIT_OVERRIDE.with(|cell| cell.set(None));
    }
}

/// How many `이름 (n).lnk` spellings to try after `이름.lnk`.
const SHORTCUT_BESIDE_LIMIT: u32 = 10_000;

/// A free shortcut path in `dir`. The first name is [`shortcut_name`].
/// The next free name is `이름 (2).lnk`.
///
/// `None` when every name through the limit is taken, or would be `source`
/// itself. The caller does not write a link, so the original file stays.
pub fn unused_shortcut_beside(
    dir: &Path,
    file_name: &std::ffi::OsStr,
    source: &Path,
) -> Option<PathBuf> {
    unused_shortcut_beside_within(dir, file_name, source, SHORTCUT_BESIDE_LIMIT)
}

/// Same search as [`unused_shortcut_beside`], with an exclusive end on `(n)`.
pub fn unused_shortcut_beside_within(
    dir: &Path,
    file_name: &std::ffi::OsStr,
    source: &Path,
    limit: u32,
) -> Option<PathBuf> {
    let last = limit.max(2);
    for n in 1..last {
        let candidate = if n == 1 {
            dir.join(shortcut_name(file_name))
        } else {
            let text = file_name.to_string_lossy();
            dir.join(format!("{text} ({n}).lnk"))
        };
        if crate::fs_engine::same_copy_place(&candidate, source) {
            continue;
        }
        if std::fs::symlink_metadata(&candidate).is_err() {
            return Some(candidate);
        }
    }
    None
}

fn copy_beside_limit() -> u32 {
    #[cfg(test)]
    {
        COPY_BESIDE_LIMIT_OVERRIDE.with(|cell| cell.get().unwrap_or(COPY_BESIDE_LIMIT))
    }
    #[cfg(not(test))]
    {
        COPY_BESIDE_LIMIT
    }
}

/// A free `이름 - 복사본` path in `dir`. The next free name is `이름 - 복사본 (2)`.
///
/// `None` when every name through the limit is already there. The caller does
/// not copy, so the existing file is left as it is.
pub fn unused_copy_beside(dir: &Path, file_name: &std::ffi::OsStr) -> Option<PathBuf> {
    unused_copy_beside_within(dir, file_name, copy_beside_limit())
}

/// Same search as [`unused_copy_beside`], with an exclusive end on the `(n)` suffix.
pub fn unused_copy_beside_within(
    dir: &Path,
    file_name: &std::ffi::OsStr,
    limit: u32,
) -> Option<PathBuf> {
    let text = file_name.to_string_lossy();
    let (stem, ext) = leaf_stem_ext(&text);
    let first = dir.join(format!("{stem} - 복사본{ext}"));
    if std::fs::symlink_metadata(&first).is_err() {
        return Some(first);
    }
    let last = limit.max(2);
    for n in 2..last {
        let candidate = dir.join(format!("{stem} - 복사본 ({n}){ext}"));
        if std::fs::symlink_metadata(&candidate).is_err() {
            return Some(candidate);
        }
    }
    None
}

/// Copies `src` onto a name that must not exist yet.
///
/// A regular file is created with [`crate::nofollow::create_new`], so a name
/// that appears after the search is not truncated. Anything else uses the
/// recursive copy, and only when the destination is still absent.
pub fn copy_beside_exclusive(src: &Path, dst: &Path) -> Result<(), String> {
    if std::fs::symlink_metadata(dst).is_ok() {
        return Err(format!("name is taken: {}", dst.display()));
    }
    let meta = std::fs::symlink_metadata(src).map_err(|err| err.to_string())?;
    if meta.is_file() {
        let mut input = crate::nofollow::open_read(src).map_err(|err| err.to_string())?;
        let mut output = crate::nofollow::create_new(dst).map_err(|err| err.to_string())?;
        if let Err(err) = std::io::copy(&mut input, &mut output) {
            drop(output);
            let _ = std::fs::remove_file(dst);
            return Err(err.to_string());
        }
        let _ = output.sync_all();
        return Ok(());
    }
    if std::fs::symlink_metadata(dst).is_ok() {
        return Err(format!("name is taken: {}", dst.display()));
    }
    crate::fs_engine::copy_path_recursive(src, dst)
        .map(|_| ())
        .map_err(|err| err.to_string())
}

fn leaf_stem_ext(text: &str) -> (&str, &str) {
    const MULTI: &[&str] = &[".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst"];
    for ext in MULTI {
        if let Some(stem) = text.strip_suffix(ext) {
            if !stem.is_empty() {
                return (stem, ext);
            }
        }
    }
    match text.rfind('.') {
        Some(idx) if idx > 0 => (&text[..idx], &text[idx..]),
        _ => (text, ""),
    }
}

/// One operating-system drop waiting for a window that can receive it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedDrop {
    pub paths: Vec<PathBuf>,
    pub mods: Mods,
    /// Screen pixels. `None` when the drop did not carry a point.
    pub screen_px: Option<(i32, i32)>,
    /// Virtual files are always copied, whatever the keys say.
    pub copy_only: bool,
    /// The window that received the drop. `None` when the drop did not name one.
    pub hwnd: Option<isize>,
}

fn queued_drops() -> &'static std::sync::Mutex<Vec<QueuedDrop>> {
    static QUEUE: std::sync::OnceLock<std::sync::Mutex<Vec<QueuedDrop>>> =
        std::sync::OnceLock::new();
    QUEUE.get_or_init(|| std::sync::Mutex::new(Vec::new()))
}

#[cfg(test)]
fn queue_owner() -> &'static std::sync::Mutex<Option<std::thread::ThreadId>> {
    static OWNER: std::sync::OnceLock<std::sync::Mutex<Option<std::thread::ThreadId>>> =
        std::sync::OnceLock::new();
    OWNER.get_or_init(|| std::sync::Mutex::new(None))
}

/// Holds the process-wide drop queue so another test's frame cannot take it.
#[cfg(test)]
pub struct QueueLease;

/// Other threads wait in [`take_queued_drop`] until this value is dropped.
#[cfg(test)]
pub fn lease_drop_queue() -> QueueLease {
    loop {
        let mut owner = queue_owner().lock().unwrap_or_else(|err| err.into_inner());
        if owner.is_none() {
            *owner = Some(std::thread::current().id());
            return QueueLease;
        }
        drop(owner);
        std::thread::yield_now();
    }
}

#[cfg(test)]
impl Drop for QueueLease {
    fn drop(&mut self) {
        let mut owner = queue_owner().lock().unwrap_or_else(|err| err.into_inner());
        if *owner == Some(std::thread::current().id()) {
            *owner = None;
        }
    }
}

fn queue_gate() {
    #[cfg(test)]
    loop {
        let owner = queue_owner().lock().unwrap_or_else(|err| err.into_inner());
        match *owner {
            None => return,
            Some(id) if id == std::thread::current().id() => return,
            Some(_) => {
                drop(owner);
                std::thread::yield_now();
            }
        }
    }
}

/// Puts `drop` at the back. [`take_queued_drop`] pops from the back, so this
/// is the next drop a window will see.
pub fn push_queued_drop(drop: QueuedDrop) {
    queue_gate();
    let mut queue = queued_drops().lock().unwrap_or_else(|err| err.into_inner());
    queue.push(drop);
}

/// The newest queued drop, if one is waiting.
pub fn take_queued_drop() -> Option<QueuedDrop> {
    take_queued_drop_for(None)
}

/// The newest drop for `hwnd`. A drop that named no window is taken by the
/// first caller. A drop for another window stays queued.
pub fn take_queued_drop_for(hwnd: Option<isize>) -> Option<QueuedDrop> {
    queue_gate();
    let mut queue = queued_drops().lock().unwrap_or_else(|err| err.into_inner());
    let index = match hwnd {
        None => queue.len().checked_sub(1),
        Some(hwnd) => queue
            .iter()
            .rposition(|drop| drop.hwnd.is_none() || drop.hwnd == Some(hwnd)),
    }?;
    Some(queue.remove(index))
}

/// Puts a drop back. [`take_queued_drop`] pops from the back, so this is the
/// next drop the window will see.
pub fn restore_queued_drop(drop: QueuedDrop) {
    push_queued_drop(drop);
}

fn repaint_slot() -> &'static std::sync::OnceLock<egui::Context> {
    static CTX: std::sync::OnceLock<egui::Context> = std::sync::OnceLock::new();
    &CTX
}

/// Remember the app context so an OLE drop can ask for another frame.
pub fn remember_repaint_context(ctx: &egui::Context) {
    let _ = repaint_slot().set(ctx.clone());
}

/// Ask the UI to run again after a drop landed on the OLE thread's call.
pub fn request_drop_repaint() {
    if let Some(ctx) = repaint_slot().get() {
        ctx.request_repaint();
    }
}

/// One queued operating-system drop, after it has been taken off the queue.
#[derive(Debug, PartialEq, Eq)]
pub enum OsDrop<T> {
    /// Nothing was queued.
    Idle,
    /// No folder yet. The caller must put `item` back, or the drop is gone.
    Keep(T),
    /// Land `item` in `dest`.
    Apply { item: T, dest: PathBuf },
}

/// Pairs a drop that [`crate::ole_drag::take_incoming_for`] already removed with the
/// folder under the pointer.
///
/// A missing folder is [`OsDrop::Keep`]. The caller puts the paths back on the
/// queue. Returning without the paths is how a drop used to disappear: the
/// queue had already been popped, and the early return dropped the values.
pub fn claim_os_drop<T>(queued: Option<T>, dest: Option<PathBuf>) -> OsDrop<T> {
    match (queued, dest) {
        (None, _) => OsDrop::Idle,
        (Some(item), None) => OsDrop::Keep(item),
        (Some(item), Some(dest)) => OsDrop::Apply { item, dest },
    }
}

/// What [`accept_queued`] did with a drop that was already off the queue.
#[derive(Debug, PartialEq, Eq)]
pub enum Accepted<T> {
    /// Nothing was queued.
    Idle,
    /// No folder yet. `restore` was called with the drop.
    Kept,
    /// Land the drop in `dest`.
    Apply { item: T, dest: PathBuf },
}

/// Applies a queued drop, or hands it back when there is no folder yet.
///
/// `Kept` means `restore` ran. Dropping the value instead is how a drop used
/// to disappear after it had already been popped. The caller stops there:
/// a kept drop is not also taken from the toolkit.
pub fn accept_queued<T>(
    queued: Option<T>,
    dest: Option<PathBuf>,
    restore: impl FnOnce(T),
) -> Accepted<T> {
    match claim_os_drop(queued, dest) {
        OsDrop::Idle => Accepted::Idle,
        OsDrop::Apply { item, dest } => Accepted::Apply { item, dest },
        OsDrop::Keep(item) => {
            restore(item);
            Accepted::Kept
        }
    }
}

/// The folder a drop uses. A row or a tab wins. Otherwise the active folder,
/// so a drop on the rest of the window is not thrown away.
pub fn destination_for_os_drop(spot: Option<PathBuf>, active: Option<PathBuf>) -> Option<PathBuf> {
    spot.or(active)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_window_can_be_a_drop_target_and_a_com_panic_is_contained() {
        use std::collections::BTreeSet;
        let mut installed = BTreeSet::new();
        assert!(!drop_target_pending(0, &installed));
        assert!(drop_target_pending(11, &installed));
        assert!(drop_target_pending(22, &installed));
        remember_drop_hwnd(11, &mut installed);
        assert!(!drop_target_pending(11, &installed));
        assert!(drop_target_pending(22, &installed));
        assert!(com_init_ready(0));
        assert!(com_init_ready(1));
        assert!(com_init_ready(0x8001_0106));
        assert!(!com_init_ready(0x8000_4005));
        assert!(catch_com(|| ()).is_ok());
        assert!(catch_com(|| panic!("ole callback")).is_err());
        assert_eq!(COM_PANIC_HRESULT, 0x8000_FFFF);
    }

    #[test]
    fn ole_keys_match_explorer() {
        assert_eq!(effect_from_ole_keys(0, true), Effect::Move);
        assert_eq!(effect_from_ole_keys(0, false), Effect::Copy);
        assert_eq!(effect_from_ole_keys(0x0008, true), Effect::Copy);
        assert_eq!(effect_from_ole_keys(0x0004, false), Effect::Move);
        assert_eq!(effect_from_ole_keys(0x0020, true), Effect::Link);
        assert_eq!(effect_from_ole_keys(0x0008 | 0x0004, false), Effect::Link);
    }

    #[test]
    fn copy_key_is_ctrl_only_off_macos() {
        if cfg!(target_os = "macos") {
            assert!(copy_key(false, true));
        } else {
            assert!(!copy_key(false, true));
            assert!(copy_key(true, false));
        }
    }

    #[test]
    fn modifiers_match_explorer() {
        let same = true;
        let other = false;
        assert_eq!(effect(Mods::default(), same), Effect::Move);
        assert_eq!(effect(Mods::default(), other), Effect::Copy);
        assert_eq!(
            effect(
                Mods {
                    ctrl: true,
                    ..Mods::default()
                },
                same
            ),
            Effect::Copy
        );
        assert_eq!(
            effect(
                Mods {
                    shift: true,
                    ..Mods::default()
                },
                other
            ),
            Effect::Move
        );
        assert_eq!(
            effect(
                Mods {
                    alt: true,
                    ..Mods::default()
                },
                same
            ),
            Effect::Link
        );
        assert_eq!(
            effect(
                Mods {
                    ctrl: true,
                    shift: true,
                    alt: false
                },
                other
            ),
            Effect::Link
        );
    }

    #[test]
    fn a_shortcut_records_the_path_and_a_link_drop_is_refused() {
        let target = Path::new("/tmp/aifm/notes.txt");
        let bytes = shell_link(target);
        assert_eq!(shell_link_target(&bytes).unwrap(), target);
        assert_eq!(&bytes[4..20], &SHELL_LINK_CLSID);

        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        std::fs::create_dir(&real).unwrap();
        #[cfg(unix)]
        {
            let link = tmp.path().join("link");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            let source = tmp.path().join("note.txt");
            std::fs::write(&source, b"x").unwrap();
            let err = plan(&[source], &link, Mods::default()).unwrap_err();
            assert!(matches!(err, Refuse::Link(_)));
            assert!(std::fs::read_dir(&real).unwrap().next().is_none());
        }
    }

    #[test]
    fn a_drop_onto_an_empty_or_dot_folder_is_refused() {
        let source = if cfg!(windows) {
            PathBuf::from(r"C:\notes.txt")
        } else {
            PathBuf::from("/tmp/notes.txt")
        };
        for dest in [Path::new(""), Path::new("."), Path::new("right")] {
            let err = plan(std::slice::from_ref(&source), dest, Mods::default()).unwrap_err();
            assert!(matches!(err, Refuse::NotAbsolute), "{dest:?} {err:?}");
        }
    }

    #[test]
    fn a_drop_with_no_folder_is_not_thrown_away() {
        let clip = PathBuf::from("/clip.mp4");
        match claim_os_drop(Some(clip.clone()), None) {
            OsDrop::Keep(path) => assert_eq!(path, clip),
            other => panic!("the drop was lost: {other:?}"),
        }
        let dest = PathBuf::from("/inbox");
        match claim_os_drop(Some(clip.clone()), Some(dest.clone())) {
            OsDrop::Apply { item, dest: got } => {
                assert_eq!(item, clip);
                assert_eq!(got, dest);
            }
            other => panic!("a folder did not receive the drop: {other:?}"),
        }
        assert!(matches!(claim_os_drop::<PathBuf>(None, None), OsDrop::Idle));
        let mut restored = None;
        let applied = accept_queued(Some(clip.clone()), None, |item| restored = Some(item));
        assert_eq!(applied, Accepted::Kept);
        assert_eq!(
            restored,
            Some(clip.clone()),
            "a drop with no folder was not handed back"
        );
        let mut restored = Some(PathBuf::from("untouched"));
        let applied = accept_queued(Some(clip.clone()), Some(dest.clone()), |item| {
            restored = Some(item);
        });
        assert_eq!(
            applied,
            Accepted::Apply {
                item: clip,
                dest: dest.clone(),
            }
        );
        assert_eq!(restored.as_deref(), Some(Path::new("untouched")));
        assert!(matches!(
            accept_queued(None::<PathBuf>, None, |_| panic!("idle called restore")),
            Accepted::Idle
        ));
        assert_eq!(
            destination_for_os_drop(None, Some(PathBuf::from("/active"))),
            Some(PathBuf::from("/active"))
        );
    }

    #[test]
    fn the_spot_under_the_pointer_is_the_drop_target() {
        let spots = vec![
            Spot {
                rect: egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(40.0, 20.0)),
                dest: PathBuf::from("/inbox"),
                window_id: 1,
            },
            Spot {
                rect: egui::Rect::from_min_max(egui::pos2(0.0, 20.0), egui::pos2(40.0, 40.0)),
                dest: PathBuf::from("/later"),
                window_id: 1,
            },
        ];
        assert_eq!(
            spot_at(&spots, 1, egui::pos2(10.0, 30.0)).unwrap().dest,
            PathBuf::from("/later")
        );
        assert!(spot_at(&spots, 1, egui::pos2(80.0, 30.0)).is_none());
    }

    #[test]
    fn a_drop_spot_from_another_window_is_not_used() {
        let spots = vec![
            Spot {
                rect: egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(40.0, 40.0)),
                dest: PathBuf::from("/other-window"),
                window_id: 2,
            },
            Spot {
                rect: egui::Rect::from_min_max(egui::pos2(0.0, 20.0), egui::pos2(40.0, 40.0)),
                dest: PathBuf::from("/this-window"),
                window_id: 1,
            },
        ];
        let pos = egui::pos2(10.0, 30.0);
        assert_eq!(
            spot_at(&spots, 1, pos).unwrap().dest,
            PathBuf::from("/this-window")
        );
        assert_eq!(
            spot_at(&spots, 2, pos).unwrap().dest,
            PathBuf::from("/other-window")
        );
    }

    #[test]
    fn client_point_converts_screen_pixels_at_one_and_one_and_a_half() {
        let at_one = client_point((110, 70), egui::pos2(10.0, 20.0), 1.0);
        assert_eq!(at_one, egui::pos2(100.0, 50.0));
        let at_half = client_point((150, 75), egui::pos2(0.0, 0.0), 1.5);
        assert_eq!(at_half, egui::pos2(100.0, 50.0));
        let shifted = client_point((165, 105), egui::pos2(10.0, 20.0), 1.5);
        assert_eq!(shifted, egui::pos2(100.0, 50.0));
        let negative = client_point((-15, 30), egui::pos2(0.0, 0.0), 1.5);
        assert_eq!(negative, egui::pos2(-10.0, 20.0));
    }

    #[test]
    fn an_in_window_drag_cursor_matches_the_drop_that_would_happen() {
        let folder = InWindowTarget::Folder { same_folder: false };
        let same = InWindowTarget::Folder { same_folder: true };
        let ctrl = Mods {
            ctrl: true,
            shift: false,
            alt: false,
        };
        let alt = Mods {
            ctrl: false,
            shift: false,
            alt: true,
        };
        let shift = Mods {
            ctrl: false,
            shift: true,
            alt: false,
        };
        let link = Mods {
            ctrl: true,
            shift: true,
            alt: false,
        };
        assert_eq!(
            in_window_drag_cursor(folder, Mods::default(), true),
            egui::CursorIcon::Move
        );
        assert_eq!(
            in_window_drag_cursor(folder, ctrl, true),
            egui::CursorIcon::Copy
        );
        assert_eq!(
            in_window_drag_cursor(folder, alt, true),
            egui::CursorIcon::Alias
        );
        assert_eq!(
            in_window_drag_cursor(folder, shift, false),
            egui::CursorIcon::Move
        );
        assert_eq!(
            in_window_drag_cursor(folder, link, true),
            egui::CursorIcon::Alias
        );
        assert_eq!(
            in_window_drag_cursor(folder, Mods::default(), false),
            egui::CursorIcon::Copy
        );
        assert_eq!(
            in_window_drag_cursor(InWindowTarget::Empty, Mods::default(), true),
            egui::CursorIcon::NoDrop
        );
        assert_eq!(
            in_window_drag_cursor(InWindowTarget::Empty, ctrl, true),
            egui::CursorIcon::NoDrop
        );
        assert_eq!(
            in_window_drag_cursor(InWindowTarget::Refused, shift, true),
            egui::CursorIcon::NoDrop
        );
        assert_eq!(
            in_window_drag_cursor(same, Mods::default(), true),
            egui::CursorIcon::NoDrop
        );
        assert_eq!(
            in_window_drag_cursor(same, shift, false),
            egui::CursorIcon::NoDrop
        );
        assert_eq!(
            in_window_drag_cursor(same, ctrl, true),
            egui::CursorIcon::Copy
        );
        assert_eq!(
            in_window_drag_cursor(same, alt, true),
            egui::CursorIcon::Alias
        );
        assert_eq!(
            in_window_drag_cursor(same, Mods::default(), false),
            egui::CursorIcon::Copy
        );
        assert_ne!(
            in_window_drag_cursor(folder, Mods::default(), true),
            egui::CursorIcon::Grabbing
        );
    }

    #[test]
    fn a_same_folder_copy_is_named_with_the_copy_mark() {
        use std::ffi::OsStr;
        assert_eq!(
            copy_beside_leaf(OsStr::new("note.txt")),
            OsStr::new("note - 복사본.txt")
        );
        assert_eq!(
            copy_beside_leaf(OsStr::new("photos")),
            OsStr::new("photos - 복사본")
        );
        assert_eq!(
            copy_beside_leaf(OsStr::new("notes.tar.gz")),
            OsStr::new("notes - 복사본.tar.gz")
        );
    }

    #[test]
    fn a_finished_ole_drop_never_tells_the_source_to_move() {
        let cases = [
            (0u32, true, OLE_DROPEFFECT_COPY),
            (0x0004, true, OLE_DROPEFFECT_COPY),
            (0x0008, true, OLE_DROPEFFECT_COPY),
            (0, false, OLE_DROPEFFECT_NONE),
            (0x0004, false, OLE_DROPEFFECT_NONE),
            (0x0008, false, OLE_DROPEFFECT_NONE),
        ];
        for (keys, accepted, want) in cases {
            let got = ole_drop_effect_out(keys, accepted);
            assert_ne!(
                got, OLE_DROPEFFECT_MOVE,
                "keys={keys:#x} accepted={accepted}"
            );
            assert_eq!(got, want, "keys={keys:#x} accepted={accepted}");
        }
    }

    #[test]
    fn a_drop_onto_another_volume_is_a_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("note.txt");
        std::fs::write(&file, b"x").unwrap();
        // Wine lists /proc as a directory on another volume, but Windows does
        // not treat a path without a drive letter as absolute. `plan` then
        // refuses it. Skip those candidates and, when none remain, the host.
        let foreign = ["/proc", "/sys", "/dev", "/dev/shm"]
            .into_iter()
            .map(Path::new)
            .find(|dir| dir.is_absolute() && dir.is_dir() && !same_volume(&file, dir));
        let Some(foreign) = foreign else {
            crate::fs_safe::skip_environment("no absolute directory on another volume");
            return;
        };
        let jobs = plan(std::slice::from_ref(&file), foreign, Mods::default()).expect("plan");
        assert_eq!(jobs[0].effect, Effect::Copy);
        let shifted = plan(
            &[file],
            foreign,
            Mods {
                ctrl: false,
                shift: true,
                alt: false,
            },
        )
        .expect("shift plan");
        assert_eq!(shifted[0].effect, Effect::Move);
    }

    #[test]
    fn a_full_copy_name_list_is_not_reused() {
        use std::ffi::OsStr;
        let tmp = tempfile::tempdir().unwrap();
        let kept = tmp.path().join("note - 복사본.txt");
        std::fs::write(&kept, b"old").unwrap();
        assert_eq!(
            unused_copy_beside(tmp.path(), OsStr::new("note.txt")).unwrap(),
            tmp.path().join("note - 복사본 (2).txt")
        );
        std::fs::write(tmp.path().join("note - 복사본 (2).txt"), b"old-2").unwrap();
        assert_eq!(
            unused_copy_beside_within(tmp.path(), OsStr::new("note.txt"), 3),
            None
        );
        assert_eq!(std::fs::read(&kept).unwrap(), b"old");
        assert_eq!(
            std::fs::read(tmp.path().join("note - 복사본 (2).txt")).unwrap(),
            b"old-2"
        );
    }

    #[test]
    fn an_ole_effect_names_scroll_and_move() {
        assert_eq!(ole_effect_text(0x8000_0002), "0x80000002(scroll+move)");
        assert_eq!(ole_effect_text(1), "0x1(copy)");
        assert_eq!(ole_effect_text(0), "0x0(none)");
    }

    #[cfg(windows)]
    #[test]
    fn a_kept_drop_is_put_back_on_the_ole_queue() {
        let path = PathBuf::from(format!(r"C:\aifm-restore-{}", std::process::id()));
        let mods = Mods {
            ctrl: true,
            shift: false,
            alt: true,
        };
        let item = QueuedDrop {
            paths: vec![path.clone()],
            mods,
            screen_px: Some((3, 4)),
            copy_only: false,
            hwnd: None,
        };
        let applied = accept_queued(Some(item.clone()), None, restore_queued_drop);
        assert_eq!(applied, Accepted::Kept);
        let got = take_queued_drop().expect("the drop was not restored");
        assert_eq!(got.paths, vec![path]);
        assert_eq!(got.mods, mods);
        assert_eq!(got.screen_px, Some((3, 4)));
    }

    #[test]
    fn a_drop_for_another_window_stays_queued() {
        let _gate = lease_drop_queue();
        push_queued_drop(QueuedDrop {
            paths: vec![PathBuf::from("a")],
            mods: Mods::default(),
            screen_px: None,
            copy_only: false,
            hwnd: Some(11),
        });
        push_queued_drop(QueuedDrop {
            paths: vec![PathBuf::from("b")],
            mods: Mods::default(),
            screen_px: None,
            copy_only: false,
            hwnd: Some(22),
        });
        let got = take_queued_drop_for(Some(11)).expect("window 11");
        assert_eq!(got.paths, vec![PathBuf::from("a")]);
        let rest = take_queued_drop_for(Some(22)).expect("window 22");
        assert_eq!(rest.paths, vec![PathBuf::from("b")]);
    }

    #[test]
    fn a_folder_and_a_name_without_an_extension_get_copy_names() {
        use std::ffi::OsStr;
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir(tmp.path().join("docs")).unwrap();
        std::fs::create_dir(tmp.path().join("docs - 복사본")).unwrap();
        assert_eq!(
            unused_copy_beside(tmp.path(), OsStr::new("docs")).unwrap(),
            tmp.path().join("docs - 복사본 (2)")
        );
        std::fs::write(tmp.path().join("README"), b"x").unwrap();
        std::fs::write(tmp.path().join("README - 복사본"), b"y").unwrap();
        assert_eq!(
            unused_copy_beside(tmp.path(), OsStr::new("README")).unwrap(),
            tmp.path().join("README - 복사본 (2)")
        );
    }

    fn outside_pointer() -> PointerPlace {
        PointerPlace {
            hover_inside: false,
            hover_outside: true,
            hover_gone: false,
            screen_outside: None,
        }
    }

    fn gone_pointer(screen_outside: Option<bool>) -> PointerPlace {
        PointerPlace {
            hover_inside: false,
            hover_outside: false,
            hover_gone: true,
            screen_outside,
        }
    }

    fn offer_facts(pointer: PointerPlace) -> ExternalDragFacts {
        ExternalDragFacts {
            row_drag: true,
            primary_down: true,
            focused: true,
            overlay_open: false,
            pointer,
        }
    }

    #[test]
    fn an_external_drag_starts_only_when_the_pointer_has_left() {
        assert!(should_offer_external_drag(offer_facts(outside_pointer())));
        assert!(should_offer_external_drag(offer_facts(gone_pointer(None))));
        assert!(should_offer_external_drag(offer_facts(gone_pointer(Some(
            true
        )))));
        assert!(!should_offer_external_drag(offer_facts(gone_pointer(
            Some(false)
        ))));
        assert!(!should_offer_external_drag(offer_facts(PointerPlace {
            hover_inside: true,
            hover_outside: false,
            hover_gone: false,
            screen_outside: Some(true),
        })));
        let mut rubber = offer_facts(outside_pointer());
        rubber.row_drag = false;
        assert!(!should_offer_external_drag(rubber));
        let mut dialog = offer_facts(gone_pointer(None));
        dialog.overlay_open = true;
        assert!(!should_offer_external_drag(dialog));
        let mut away = offer_facts(gone_pointer(None));
        away.focused = false;
        assert!(!should_offer_external_drag(away));
        let mut released = offer_facts(outside_pointer());
        released.primary_down = false;
        assert!(!should_offer_external_drag(released));
    }

    #[test]
    fn a_screen_point_outside_the_window_is_outside() {
        assert!(screen_point_outside((0, 10), (10, 10), (100, 50)));
        assert!(screen_point_outside((120, 10), (10, 10), (100, 50)));
        assert!(!screen_point_outside((10, 10), (10, 10), (100, 50)));
        assert!(!screen_point_outside((109, 59), (10, 10), (100, 50)));
        assert!(!screen_point_outside((0, 0), (0, 0), (0, 10)));
    }

    #[test]
    fn a_tab_and_a_folder_row_share_the_same_folder_rule() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("note.txt");
        std::fs::write(&file, b"x").unwrap();
        let sources = [file];
        let on_tab = folder_drop_target(tmp.path(), &sources);
        let on_row = folder_drop_target(tmp.path(), &sources);
        assert_eq!(on_tab, on_row);
        assert_eq!(on_tab, InWindowTarget::Folder { same_folder: true });
        let inbox = tmp.path().join("inbox");
        std::fs::create_dir(&inbox).unwrap();
        assert_eq!(
            folder_drop_target(&inbox, &sources),
            InWindowTarget::Folder { same_folder: false }
        );
        assert_eq!(
            folder_drop_target(Path::new("relative"), &sources),
            InWindowTarget::Refused
        );
        let ctrl = Mods {
            ctrl: true,
            shift: false,
            alt: false,
        };
        let alt = Mods {
            ctrl: false,
            shift: false,
            alt: true,
        };
        let shift = Mods {
            ctrl: false,
            shift: true,
            alt: false,
        };
        assert_eq!(
            in_window_drag_cursor(on_tab, Mods::default(), true),
            egui::CursorIcon::NoDrop
        );
        assert_eq!(
            in_window_drag_cursor(on_tab, ctrl, true),
            egui::CursorIcon::Copy
        );
        assert_eq!(
            in_window_drag_cursor(on_tab, alt, true),
            egui::CursorIcon::Alias
        );
        assert_eq!(
            in_window_drag_cursor(on_tab, shift, true),
            egui::CursorIcon::NoDrop
        );
    }

    #[test]
    fn a_shortcut_name_skips_the_original_and_a_taken_name() {
        use std::ffi::OsStr;
        let tmp = tempfile::tempdir().unwrap();
        let source = tmp.path().join("note.txt");
        std::fs::write(&source, b"x").unwrap();
        let first =
            unused_shortcut_beside_within(tmp.path(), OsStr::new("note.txt"), &source, 4).unwrap();
        assert_eq!(first, tmp.path().join("note.txt.lnk"));
        std::fs::write(&first, b"taken").unwrap();
        let second =
            unused_shortcut_beside_within(tmp.path(), OsStr::new("note.txt"), &source, 4).unwrap();
        assert_eq!(second, tmp.path().join("note.txt (2).lnk"));
        std::fs::write(&second, b"taken").unwrap();
        assert_eq!(
            unused_shortcut_beside_within(tmp.path(), OsStr::new("note.txt"), &source, 3),
            None
        );
        assert_eq!(std::fs::read(&source).unwrap(), b"x");
        assert_eq!(std::fs::read(&first).unwrap(), b"taken");
    }
}
