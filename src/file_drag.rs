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
    let same = same_volume(&sources[0], dest_dir);
    let effect = effect(mods, same);
    let mut jobs = Vec::new();
    for source in sources {
        let Some(name) = source.file_name() else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let dest = match effect {
            Effect::Link => dest_dir.join(shortcut_name(name)),
            Effect::Copy | Effect::Move => dest_dir.join(name),
        };
        match crate::nofollow::walk(&dest) {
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

/// Where a drag may land inside the window.
#[derive(Debug, Clone, PartialEq)]
pub struct Spot {
    pub rect: egui::Rect,
    pub dest: PathBuf,
}

pub fn spot_at(spots: &[Spot], pos: egui::Pos2) -> Option<&Spot> {
    spots.iter().rev().find(|spot| spot.rect.contains(pos))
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

/// Pairs a drop that [`crate::ole_drag::take_incoming`] already removed with the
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
            let err = plan(&[source.clone()], dest, Mods::default()).unwrap_err();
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
            },
            Spot {
                rect: egui::Rect::from_min_max(egui::pos2(0.0, 20.0), egui::pos2(40.0, 40.0)),
                dest: PathBuf::from("/later"),
            },
        ];
        assert_eq!(
            spot_at(&spots, egui::pos2(10.0, 30.0)).unwrap().dest,
            PathBuf::from("/later")
        );
        assert!(spot_at(&spots, egui::pos2(80.0, 30.0)).is_none());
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
        let applied = accept_queued(Some((vec![path.clone()], mods)), None, |(paths, mods)| {
            crate::ole_drag::restore_incoming(paths, mods)
        });
        assert_eq!(applied, Accepted::Kept);
        let (got, got_mods) = crate::ole_drag::take_incoming().expect("the drop was not restored");
        assert_eq!(got, vec![path]);
        assert_eq!(got_mods, mods);
    }
}
