//! File clipboard for F5, F6, Ctrl+C, Ctrl+X, and Ctrl+V.
//!
//! Windows places `CF_HDROP` and `Preferred DropEffect` on the shell clipboard,
//! so Explorer can paste a copy or a cut from this app and this app can paste
//! one from Explorer. Linux keeps the same list inside the process, shared by
//! every window and tab. [`ClipboardBackend`] is the seam for a later X11
//! backend (`text/uri-list` plus `x-special/gnome-copied-files`) or a Wayland
//! backend (`wl-clipboard`). Those crates are not dependencies yet.

use std::path::{Path, PathBuf};

/// `CF_HDROP`. The shell clipboard format that carries a [`DROPFILES`](https://learn.microsoft.com/windows/win32/api/shlobj_core/ns-shlobj_core-dropfiles) list.
pub const CF_HDROP: u32 = 15;

/// One format `EnumFormatEtc` offers for a drag out. `DATADIR_GET` is 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DragOutFormat {
    pub id: u16,
    pub name: &'static str,
}

const DRAG_OUT_FORMATS: [DragOutFormat; 2] = [
    DragOutFormat {
        id: CF_HDROP as u16,
        name: "CF_HDROP",
    },
    DragOutFormat {
        id: 0,
        name: PREFERRED_DROP_EFFECT,
    },
];

/// Formats a drag offers when the direction is `DATADIR_GET` (1).
/// `DATADIR_SET` (2) is not implemented.
pub fn enumerate_drag_formats(direction: u32) -> Option<&'static [DragOutFormat]> {
    if direction == 1 {
        Some(&DRAG_OUT_FORMATS)
    } else {
        None
    }
}

/// Clipboard format name the shell reads to tell a copy from a cut.
pub const PREFERRED_DROP_EFFECT: &str = "Preferred DropEffect";

/// Bytes in the `DROPFILES` header: `pFiles`, `POINT` (x, y), `fNC`, `fWide`.
pub const HDROP_HEADER_LEN: usize = 20;

/// `DROPEFFECT_COPY`. Written for a copy.
pub const DROP_EFFECT_COPY: u32 = 1;

/// `DROPEFFECT_MOVE`. Written for a cut.
pub const DROP_EFFECT_MOVE: u32 = 2;

/// `DROPEFFECT_COPY | DROPEFFECT_LINK`. Explorer writes this for a copy.
pub const DROP_EFFECT_EXPLORER_COPY: u32 = 5;

/// A copy stays on the clipboard. A cut is cleared after a finished paste.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClipboardOp {
    Copy,
    Cut,
}

impl ClipboardOp {
    /// The dword this app writes into `Preferred DropEffect`.
    pub const fn dword(self) -> u32 {
        match self {
            Self::Copy => DROP_EFFECT_COPY,
            Self::Cut => DROP_EFFECT_MOVE,
        }
    }

    /// Little-endian dword, the bytes `SetClipboardData` stores.
    pub const fn effect_bytes(self) -> [u8; 4] {
        self.dword().to_le_bytes()
    }

    /// Reads a `Preferred DropEffect` dword.
    ///
    /// A cut is the move bit without the copy bit (`2`). A copy is the copy
    /// bit (`1`, and Explorer's `5` which is copy|link). Anything else,
    /// including a bare link, is not a paste this app performs.
    pub const fn from_dword(value: u32) -> Option<Self> {
        if value & DROP_EFFECT_MOVE == DROP_EFFECT_MOVE && value & DROP_EFFECT_COPY == 0 {
            Some(Self::Cut)
        } else if value & DROP_EFFECT_COPY == DROP_EFFECT_COPY {
            Some(Self::Copy)
        } else {
            None
        }
    }
}

/// What one file-pane shortcut does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneAction {
    /// F5 or Ctrl+C. Put the selection on the clipboard as a copy.
    Copy,
    /// F6 or Ctrl+X. Put the selection on the clipboard as a cut.
    Cut,
    /// Ctrl+V. Paste into the active folder.
    Paste,
    /// Ctrl+F5. Copy straight into the other pane's folder.
    CopyToOtherPane,
    /// Ctrl+F6. Move straight into the other pane's folder.
    MoveToOtherPane,
}

/// The keys that map onto a [`PaneAction`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneKey {
    F5,
    F6,
    C,
    X,
    V,
}

/// Modifiers that choose between a clipboard chord and a direct transfer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct KeyMods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

/// F5 copies and F6 cuts. Ctrl+F5 / Ctrl+F6 keep the old direct transfer.
/// Shift or Alt on these keys is left alone (Alt+F5 is the zip label).
pub fn pane_action(key: PaneKey, mods: KeyMods) -> Option<PaneAction> {
    if mods.shift || mods.alt {
        return None;
    }
    match (key, mods.ctrl) {
        (PaneKey::F5, false) => Some(PaneAction::Copy),
        (PaneKey::F6, false) => Some(PaneAction::Cut),
        (PaneKey::F5, true) => Some(PaneAction::CopyToOtherPane),
        (PaneKey::F6, true) => Some(PaneAction::MoveToOtherPane),
        (PaneKey::C, true) => Some(PaneAction::Copy),
        (PaneKey::X, true) => Some(PaneAction::Cut),
        (PaneKey::V, true) => Some(PaneAction::Paste),
        (PaneKey::C | PaneKey::X | PaneKey::V, false) => None,
    }
}

/// One file a paste will copy or move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteTarget {
    pub source: PathBuf,
    pub dest: PathBuf,
}

/// Where a paste puts each path. `same_place` is skipped, matching a copy
/// onto itself.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PastePlan {
    pub jobs: Vec<PasteTarget>,
    pub same_place: Vec<PathBuf>,
    /// The destination was empty, `.`, or another relative path. Nothing was planned.
    pub refused: bool,
}

/// `dest_dir` joined with each source's file name. A source with no file
/// name is dropped. A source that already is that path is `same_place`.
pub fn paste_plan(sources: &[PathBuf], dest_dir: &Path) -> PastePlan {
    if !dest_dir.is_absolute() {
        return PastePlan {
            refused: true,
            ..PastePlan::default()
        };
    }
    let mut plan = PastePlan::default();
    for source in sources {
        let Some(name) = source.file_name() else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        let dest = dest_dir.join(name);
        if crate::fs_engine::same_copy_place(&dest, source) {
            plan.same_place.push(source.clone());
        } else {
            plan.jobs.push(PasteTarget {
                source: source.clone(),
                dest,
            });
        }
    }
    plan
}

/// How many paths a transfer finished, queued, or refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TransferCounts {
    pub completed: usize,
    pub conflicts: usize,
    pub failed: usize,
}

/// Whether a cut paste should empty the clipboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutClipboard {
    /// A copy, a failed move, or a paste that moved nothing.
    Keep,
    /// Every item moved. Empty the clipboard, as Explorer does after a cut.
    ClearNow,
    /// Names collided. Empty it after that list is applied without a failure.
    AfterConflicts,
}

/// Explorer clears a cut once the move has been accepted. A failure leaves
/// the clipboard so the paste can be tried again. A copy is never cleared.
pub fn cut_clipboard_after(is_cut: bool, counts: TransferCounts) -> CutClipboard {
    if !is_cut || counts.failed > 0 || counts.completed + counts.conflicts == 0 {
        CutClipboard::Keep
    } else if counts.conflicts > 0 {
        CutClipboard::AfterConflicts
    } else {
        CutClipboard::ClearNow
    }
}

/// Files currently on the clipboard, and whether they were copied or cut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardFiles {
    pub paths: Vec<PathBuf>,
    pub op: ClipboardOp,
    /// File URIs dropped because percent-decoding produced `.` or `..`.
    pub rejected: usize,
}

/// Why the clipboard could not be read or written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardError(String);

impl std::fmt::Display for ClipboardError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ClipboardError {}

impl ClipboardError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// A clipboard that can be swapped without changing the paste path.
///
/// [`MemoryClipboard`] is the Linux backend in this change. A later change
/// adds an X11 or Wayland type with the same three methods and selects it
/// where the release build currently picks the in-process list or the
/// Windows shell clipboard.
pub trait ClipboardBackend {
    fn set_files(&mut self, paths: &[PathBuf], op: ClipboardOp) -> Result<(), ClipboardError>;
    fn files(&mut self) -> Result<Option<ClipboardFiles>, ClipboardError>;
    fn clear(&mut self) -> Result<(), ClipboardError>;
}

/// Process-local file clipboard. Every window and tab of this process sees it.
#[derive(Debug, Default, Clone)]
pub struct MemoryClipboard {
    files: Option<ClipboardFiles>,
}

impl ClipboardBackend for MemoryClipboard {
    fn set_files(&mut self, paths: &[PathBuf], op: ClipboardOp) -> Result<(), ClipboardError> {
        self.files = Some(ClipboardFiles {
            paths: paths.to_vec(),
            op,
            rejected: 0,
        });
        Ok(())
    }

    fn files(&mut self) -> Result<Option<ClipboardFiles>, ClipboardError> {
        Ok(self.files.clone())
    }

    fn clear(&mut self) -> Result<(), ClipboardError> {
        self.files = None;
        Ok(())
    }
}

/// `DROPFILES` with `fWide = 1`, then UTF-16LE paths, each ending in a wide
/// NUL, and one extra wide NUL after the last path.
pub fn encode_hdrop(paths: &[PathBuf]) -> Vec<u8> {
    let mut out = hdrop_header(true);
    for path in paths {
        for unit in wide_units(path) {
            out.extend(unit.to_le_bytes());
        }
        out.extend(0u16.to_le_bytes());
    }
    out.extend(0u16.to_le_bytes());
    out
}

fn hdrop_header(wide: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(HDROP_HEADER_LEN);
    out.extend((HDROP_HEADER_LEN as u32).to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend(0u32.to_le_bytes());
    out.extend(u32::from(wide).to_le_bytes());
    out
}

fn wide_units(path: &Path) -> Vec<u16> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str().encode_wide().collect()
    }
    #[cfg(not(windows))]
    {
        path.to_string_lossy().encode_utf16().collect()
    }
}

/// Why `CF_HDROP` bytes are not a file list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HdropError {
    /// Shorter than the 20-byte header.
    Truncated,
    /// `pFiles` points past the buffer.
    BadOffset,
    /// A wide list has a trailing odd byte.
    OddWideLength,
    /// A wide path is not UTF-16.
    BadUtf16,
}

/// Reads a `DROPFILES` blob. Wide paths are UTF-16LE. Narrow paths are one
/// byte per character, mapped to U+0000..=U+00FF. Explorer writes wide lists.
pub fn decode_hdrop(bytes: &[u8]) -> Result<Vec<PathBuf>, HdropError> {
    if bytes.len() < HDROP_HEADER_LEN {
        return Err(HdropError::Truncated);
    }
    let offset = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    // `pFiles` points at the first path. A value inside the header is not a list.
    if offset < HDROP_HEADER_LEN {
        return Ok(Vec::new());
    }
    if offset > bytes.len() {
        return Err(HdropError::BadOffset);
    }
    let wide = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) != 0;
    let mut payload = &bytes[offset..];
    // `GlobalSize` can round a clipboard block up. A trailing zero is padding,
    // and a wide list has to stay an even number of bytes.
    if wide && !payload.len().is_multiple_of(2) && payload.last() == Some(&0) {
        payload = &payload[..payload.len() - 1];
    }
    if wide {
        decode_wide(payload)
    } else {
        decode_narrow(payload)
    }
}

fn decode_wide(data: &[u8]) -> Result<Vec<PathBuf>, HdropError> {
    if !data.len().is_multiple_of(2) {
        return Err(HdropError::OddWideLength);
    }
    let mut units = Vec::with_capacity(data.len() / 2);
    for chunk in data.as_chunks::<2>().0 {
        units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
    }
    let mut paths = Vec::new();
    let mut start = 0;
    for (index, unit) in units.iter().enumerate() {
        if *unit != 0 {
            continue;
        }
        if index == start {
            break;
        }
        paths.push(path_from_wide(&units[start..index])?);
        start = index + 1;
    }
    Ok(paths)
}

fn path_from_wide(units: &[u16]) -> Result<PathBuf, HdropError> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        Ok(PathBuf::from(std::ffi::OsString::from_wide(units)))
    }
    #[cfg(not(windows))]
    {
        let text = String::from_utf16(units).map_err(|_| HdropError::BadUtf16)?;
        Ok(PathBuf::from(text))
    }
}

/// Narrow `CF_HDROP`: bytes until a NUL, then another NUL ends the list.
/// Windows decodes each path with the ANSI code page (`GetACP`). Other
/// builds map each byte to U+0000..=U+00FF. Explorer writes wide lists.
fn decode_narrow(data: &[u8]) -> Result<Vec<PathBuf>, HdropError> {
    let mut paths = Vec::new();
    let mut start = 0;
    for (index, byte) in data.iter().enumerate() {
        if *byte != 0 {
            continue;
        }
        if index == start {
            break;
        }
        paths.push(narrow_path(&data[start..index]));
        start = index + 1;
    }
    Ok(paths)
}

/// Latin-1: each byte is U+0000..=U+00FF, including bytes at least `0x80`.
fn latin1_path(bytes: &[u8]) -> PathBuf {
    PathBuf::from(bytes.iter().copied().map(char::from).collect::<String>())
}

fn narrow_path(bytes: &[u8]) -> PathBuf {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        use windows_sys::Win32::Globalization::{GetACP, MultiByteToWideChar};
        if bytes.is_empty() {
            return PathBuf::new();
        }
        // SAFETY: `bytes` is the path's bytes and the first call only asks for
        // the wide length. The second writes into `wide`, which has that length.
        let wide = unsafe {
            let acp = GetACP();
            let needed = MultiByteToWideChar(
                acp,
                0,
                bytes.as_ptr(),
                bytes.len() as i32,
                std::ptr::null_mut(),
                0,
            );
            if needed <= 0 {
                return latin1_path(bytes);
            }
            let mut wide = vec![0u16; needed as usize];
            let wrote = MultiByteToWideChar(
                acp,
                0,
                bytes.as_ptr(),
                bytes.len() as i32,
                wide.as_mut_ptr(),
                needed,
            );
            if wrote <= 0 {
                return latin1_path(bytes);
            }
            wide.truncate(wrote as usize);
            wide
        };
        PathBuf::from(std::ffi::OsString::from_wide(&wide))
    }
    #[cfg(not(windows))]
    {
        latin1_path(bytes)
    }
}

/// The operation stored in a `Preferred DropEffect` blob, if it is one.
pub fn op_from_effect_bytes(bytes: &[u8]) -> Option<ClipboardOp> {
    if bytes.len() < 4 {
        return None;
    }
    ClipboardOp::from_dword(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

/// Puts `paths` on the clipboard this process uses.
pub fn set_files(paths: &[PathBuf], op: ClipboardOp) -> Result<(), ClipboardError> {
    with_backend(|backend| backend.set_files(paths, op))
}

/// The files on that clipboard, if it holds a file list.
pub fn files() -> Result<Option<ClipboardFiles>, ClipboardError> {
    with_backend(|backend| backend.files())
}

/// Empties the file clipboard.
pub fn clear() -> Result<(), ClipboardError> {
    with_backend(|backend| backend.clear())
}

/// Empties the clipboard only when it is still this cut. A newer copy is left
/// alone. That is what a finished cut paste does.
pub fn clear_if_cut_is(paths: &[PathBuf]) -> Result<(), ClipboardError> {
    with_backend(|backend| {
        let Some(files) = backend.files()? else {
            return Ok(());
        };
        if files.op == ClipboardOp::Cut && files.paths == paths {
            backend.clear()?;
        }
        Ok(())
    })
}

/// Paths the clipboard currently holds as a cut.
///
/// Empty when the clipboard is a copy, is empty, or cannot be read. The
/// dimming pass can call this without taking the clipboard itself.
pub fn current_cut_paths() -> Vec<PathBuf> {
    match files() {
        Ok(Some(files)) if files.op == ClipboardOp::Cut => files.paths,
        _ => Vec::new(),
    }
}

/// `"windows"` on Windows. On Linux, `"wayland"` when `WAYLAND_DISPLAY` is
/// set, `"x11"` when `DISPLAY` is set, and `"memory"` when neither is.
/// macOS stays `"memory"`.
pub fn production_backend_name() -> &'static str {
    #[cfg(windows)]
    {
        "windows"
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        crate::os_clipboard::backend_name()
    }
    #[cfg(target_os = "macos")]
    {
        "memory"
    }
}

fn with_backend<R>(f: impl FnOnce(&mut dyn ClipboardBackend) -> R) -> R {
    // Tests keep a per-thread list so they do not share the OS clipboard or
    // another test's files. The release build uses [`with_production_backend`].
    #[cfg(test)]
    {
        THREAD_CLIPBOARD.with(|slot| f(&mut *slot.borrow_mut()))
    }
    #[cfg(not(test))]
    {
        with_production_backend(f)
    }
}

fn with_production_backend<R>(f: impl FnOnce(&mut dyn ClipboardBackend) -> R) -> R {
    #[cfg(windows)]
    {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = LOCK.lock().unwrap_or_else(|err| err.into_inner());
        let mut backend = WindowsClipboard;
        f(&mut backend)
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        match crate::os_clipboard::backend_name() {
            "memory" => {
                static SLOT: std::sync::Mutex<MemoryClipboard> =
                    std::sync::Mutex::new(MemoryClipboard { files: None });
                let mut guard = SLOT.lock().unwrap_or_else(|err| err.into_inner());
                f(&mut *guard)
            }
            _ => {
                let _session = crate::os_clipboard::session_lock();
                crate::os_clipboard::with_backend(f)
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        static SLOT: std::sync::Mutex<MemoryClipboard> =
            std::sync::Mutex::new(MemoryClipboard { files: None });
        let mut guard = SLOT.lock().unwrap_or_else(|err| err.into_inner());
        f(&mut *guard)
    }
}

#[cfg(test)]
thread_local! {
    static THREAD_CLIPBOARD: std::cell::RefCell<MemoryClipboard> =
        const { std::cell::RefCell::new(MemoryClipboard { files: None }) };
}

#[cfg(windows)]
struct WindowsClipboard;

#[cfg(windows)]
impl ClipboardBackend for WindowsClipboard {
    fn set_files(&mut self, paths: &[PathBuf], op: ClipboardOp) -> Result<(), ClipboardError> {
        let hdrop = encode_hdrop(paths);
        let effect = op.effect_bytes();
        let _opened = ClipboardSession::open()?;
        empty_clipboard()?;
        put_format(CF_HDROP, &hdrop)?;
        put_format(preferred_format()?, &effect)?;
        Ok(())
    }

    fn files(&mut self) -> Result<Option<ClipboardFiles>, ClipboardError> {
        let _opened = ClipboardSession::open()?;
        if !format_available(CF_HDROP) {
            return Ok(None);
        }
        let hdrop = read_format(CF_HDROP)?;
        let paths = decode_hdrop(&hdrop)
            .map_err(|_| ClipboardError::new("clipboard: the file list is not a DROPFILES blob"))?;
        if paths.is_empty() {
            return Ok(None);
        }
        let effect_format = preferred_format()?;
        let op = if format_available(effect_format) {
            let bytes = read_format(effect_format)?;
            let Some(op) = op_from_effect_bytes(&bytes) else {
                return Ok(None);
            };
            op
        } else {
            ClipboardOp::Copy
        };
        Ok(Some(ClipboardFiles {
            paths,
            op,
            rejected: 0,
        }))
    }

    fn clear(&mut self) -> Result<(), ClipboardError> {
        let _opened = ClipboardSession::open()?;
        empty_clipboard()
    }
}

#[cfg(windows)]
struct ClipboardSession;

#[cfg(windows)]
impl ClipboardSession {
    fn open() -> Result<Self, ClipboardError> {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::System::DataExchange::OpenClipboard;
        // SAFETY: a null owner opens the clipboard for this thread. Drop closes it.
        unsafe { OpenClipboard(HWND(std::ptr::null_mut())) }
            .map_err(|err| ClipboardError::new(format!("clipboard: {err}")))?;
        Ok(Self)
    }
}

#[cfg(windows)]
impl Drop for ClipboardSession {
    fn drop(&mut self) {
        use windows::Win32::System::DataExchange::CloseClipboard;
        // SAFETY: this session opened the clipboard on this thread.
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

#[cfg(windows)]
fn empty_clipboard() -> Result<(), ClipboardError> {
    use windows::Win32::System::DataExchange::EmptyClipboard;
    // SAFETY: the clipboard is open on this thread.
    unsafe { EmptyClipboard() }.map_err(|err| ClipboardError::new(format!("clipboard: {err}")))
}

#[cfg(windows)]
fn preferred_format() -> Result<u32, ClipboardError> {
    use windows::core::PCWSTR;
    use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
    let mut wide: Vec<u16> = PREFERRED_DROP_EFFECT.encode_utf16().collect();
    wide.push(0);
    // SAFETY: `wide` is NUL-terminated UTF-16 and outlives the call.
    let format = unsafe { RegisterClipboardFormatW(PCWSTR(wide.as_ptr())) };
    if format == 0 {
        Err(ClipboardError::new(
            "clipboard: Preferred DropEffect was not registered",
        ))
    } else {
        Ok(format)
    }
}

#[cfg(windows)]
fn format_available(format: u32) -> bool {
    use windows::Win32::System::DataExchange::IsClipboardFormatAvailable;
    // SAFETY: the clipboard is open on this thread.
    unsafe { IsClipboardFormatAvailable(format) }.is_ok()
}

#[cfg(windows)]
fn put_format(format: u32, bytes: &[u8]) -> Result<(), ClipboardError> {
    use windows::Win32::Foundation::{GlobalFree, HANDLE};
    use windows::Win32::System::DataExchange::SetClipboardData;
    let global = global_copy(bytes)?;
    let handle = HANDLE(global.0);
    // SAFETY: the clipboard is open. On success it owns `handle`. On failure
    // we still own it and GlobalFree releases it.
    match unsafe { SetClipboardData(format, handle) } {
        Ok(_) => Ok(()),
        Err(err) => {
            // SAFETY: SetClipboardData did not take ownership.
            unsafe {
                let _ = GlobalFree(global);
            }
            Err(ClipboardError::new(format!("clipboard: {err}")))
        }
    }
}

/// Unlocks a `GlobalLock` when dropped, including after a panic.
#[cfg(windows)]
struct UnlockOnDrop(windows::Win32::Foundation::HGLOBAL);

#[cfg(windows)]
impl Drop for UnlockOnDrop {
    fn drop(&mut self) {
        // SAFETY: this guard exists only while `global` is locked. FALSE from
        // GlobalUnlock means the lock count hit zero, which is success.
        unsafe {
            let _ = windows::Win32::System::Memory::GlobalUnlock(self.0);
        }
    }
}

#[cfg(windows)]
fn lock_global(
    global: windows::Win32::Foundation::HGLOBAL,
) -> Result<(*mut core::ffi::c_void, UnlockOnDrop), ClipboardError> {
    // SAFETY: `global` is a moveable allocation. A null return does not lock it.
    let ptr = unsafe { windows::Win32::System::Memory::GlobalLock(global) };
    if ptr.is_null() {
        return Err(ClipboardError::new("clipboard: the file list is locked"));
    }
    Ok((ptr, UnlockOnDrop(global)))
}

#[cfg(windows)]
fn read_format(format: u32) -> Result<Vec<u8>, ClipboardError> {
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::DataExchange::GetClipboardData;
    use windows::Win32::System::Memory::GlobalSize;
    // SAFETY: the clipboard is open and this format was reported available.
    let handle = unsafe { GetClipboardData(format) }
        .map_err(|err| ClipboardError::new(format!("clipboard: {err}")))?;
    let global = HGLOBAL(handle.0);
    // SAFETY: `global` is the handle GetClipboardData just returned.
    let size = unsafe { GlobalSize(global) };
    if size == 0 {
        return Err(ClipboardError::new("clipboard: empty file list"));
    }
    let (ptr, _guard) = lock_global(global)?;
    // SAFETY: `ptr` addresses `size` bytes of the locked block. The copy
    // finishes before `_guard` unlocks.
    let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, size) }.to_vec();
    Ok(bytes)
}

#[cfg(windows)]
fn global_copy(bytes: &[u8]) -> Result<windows::Win32::Foundation::HGLOBAL, ClipboardError> {
    use windows::Win32::Foundation::GlobalFree;
    use windows::Win32::System::Memory::{GlobalAlloc, GMEM_MOVEABLE, GMEM_ZEROINIT};
    // SAFETY: the size is the byte length of the blob copied below.
    let global = unsafe { GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes.len()) }
        .map_err(|err| ClipboardError::new(format!("clipboard: {err}")))?;
    let lock = lock_global(global);
    let (ptr, guard) = match lock {
        Ok(locked) => locked,
        Err(err) => {
            // SAFETY: the allocation was not locked, so GlobalFree can release it.
            unsafe {
                let _ = GlobalFree(global);
            }
            return Err(err);
        }
    };
    // SAFETY: `ptr` is locked memory of at least `bytes.len()`, zero-filled.
    unsafe {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
    }
    drop(guard);
    Ok(global)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f5_copies_and_ctrl_f5_copies_to_the_other_pane() {
        let plain = KeyMods::default();
        let ctrl = KeyMods {
            ctrl: true,
            ..KeyMods::default()
        };
        assert_eq!(pane_action(PaneKey::F5, plain), Some(PaneAction::Copy));
        assert_eq!(pane_action(PaneKey::F6, plain), Some(PaneAction::Cut));
        assert_eq!(pane_action(PaneKey::C, ctrl), Some(PaneAction::Copy));
        assert_eq!(pane_action(PaneKey::X, ctrl), Some(PaneAction::Cut));
        assert_eq!(pane_action(PaneKey::V, ctrl), Some(PaneAction::Paste));
        assert_eq!(
            pane_action(PaneKey::F5, ctrl),
            Some(PaneAction::CopyToOtherPane)
        );
        assert_eq!(
            pane_action(PaneKey::F6, ctrl),
            Some(PaneAction::MoveToOtherPane)
        );
        // F5 used to copy straight across. That mapping has to fail here.
        assert_ne!(
            pane_action(PaneKey::F5, plain),
            Some(PaneAction::CopyToOtherPane)
        );
        assert_ne!(
            pane_action(PaneKey::F6, plain),
            Some(PaneAction::MoveToOtherPane)
        );
        assert_eq!(
            pane_action(
                PaneKey::F5,
                KeyMods {
                    shift: true,
                    ..KeyMods::default()
                }
            ),
            None
        );
        assert_eq!(
            pane_action(
                PaneKey::F5,
                KeyMods {
                    alt: true,
                    ..KeyMods::default()
                }
            ),
            None
        );
        assert_eq!(pane_action(PaneKey::C, plain), None);
        assert_eq!(pane_action(PaneKey::V, plain), None);
        assert_eq!(
            pane_action(
                PaneKey::V,
                KeyMods {
                    ctrl: true,
                    shift: true,
                    alt: false,
                }
            ),
            None
        );
    }

    #[test]
    fn drop_effect_copy_is_1_and_cut_is_2() {
        assert_eq!(ClipboardOp::Copy.dword(), 1);
        assert_eq!(ClipboardOp::Cut.dword(), 2);
        assert_eq!(ClipboardOp::Copy.effect_bytes(), [1, 0, 0, 0]);
        assert_eq!(ClipboardOp::Cut.effect_bytes(), [2, 0, 0, 0]);
        assert_eq!(DROP_EFFECT_COPY, 1);
        assert_eq!(DROP_EFFECT_MOVE, 2);
        assert_eq!(DROP_EFFECT_EXPLORER_COPY, 5);
        assert_eq!(CF_HDROP, 15);
        assert_eq!(PREFERRED_DROP_EFFECT, "Preferred DropEffect");
        let offered = enumerate_drag_formats(1).unwrap();
        assert_eq!(offered.len(), 2);
        assert_eq!(offered[0].id, 15);
        assert_eq!(offered[0].name, "CF_HDROP");
        assert_eq!(offered[1].name, "Preferred DropEffect");
        assert!(enumerate_drag_formats(2).is_none());
        assert_eq!(op_from_effect_bytes(&[1, 0, 0, 0]), Some(ClipboardOp::Copy));
        assert_eq!(op_from_effect_bytes(&[2, 0, 0, 0]), Some(ClipboardOp::Cut));
        // Explorer's copy is copy|link. The copy bit still means copy.
        assert_eq!(op_from_effect_bytes(&[5, 0, 0, 0]), Some(ClipboardOp::Copy));
        assert_eq!(op_from_effect_bytes(&[0, 0, 0, 0]), None);
        assert_eq!(op_from_effect_bytes(&[4, 0, 0, 0]), None);
        assert_eq!(op_from_effect_bytes(&[1, 0]), None);
    }

    #[test]
    fn hdrop_lists_two_wide_paths_after_a_20_byte_header() {
        let paths = [PathBuf::from(r"C:\a.txt"), PathBuf::from(r"D:\b.txt")];
        let expected: &[u8] = &[
            20, 0, 0, 0, // pFiles
            0, 0, 0, 0, // x
            0, 0, 0, 0, // y
            0, 0, 0, 0, // fNC
            1, 0, 0, 0, // fWide
            b'C', 0, b':', 0, b'\\', 0, b'a', 0, b'.', 0, b't', 0, b'x', 0, b't', 0, 0, 0, b'D', 0,
            b':', 0, b'\\', 0, b'b', 0, b'.', 0, b't', 0, b'x', 0, b't', 0, 0, 0, 0, 0,
        ];
        assert_eq!(encode_hdrop(&paths), expected);
        assert_eq!(
            decode_hdrop(expected).unwrap(),
            vec![PathBuf::from(r"C:\a.txt"), PathBuf::from(r"D:\b.txt")]
        );
        let mut padded = expected.to_vec();
        padded.push(0);
        assert_eq!(
            decode_hdrop(&padded).unwrap(),
            vec![PathBuf::from(r"C:\a.txt"), PathBuf::from(r"D:\b.txt")]
        );
    }

    #[test]
    fn hdrop_encodes_a_non_ascii_name_as_utf16() {
        let paths = [PathBuf::from("C:\\가.txt")];
        let expected: &[u8] = &[
            20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, b'C', 0, b':', 0, b'\\',
            0, 0x00, 0xAC, // U+AC00 가
            b'.', 0, b't', 0, b'x', 0, b't', 0, 0, 0, 0, 0,
        ];
        assert_eq!(encode_hdrop(&paths), expected);
        assert_eq!(
            decode_hdrop(expected).unwrap(),
            vec![PathBuf::from("C:\\가.txt")]
        );
    }

    #[test]
    fn a_narrow_hdrop_is_read_as_bytes() {
        let bytes: &[u8] = &[
            20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // fWide = 0
            b'C', b':', b'\\', b'a', b'.', b't', b'x', b't', 0, 0,
        ];
        assert_eq!(
            decode_hdrop(bytes).unwrap(),
            vec![PathBuf::from(r"C:\a.txt")]
        );
    }

    /// A narrow list keeps a byte at least `0x80`. Dropping it would yield `a.txt`.
    #[test]
    fn a_narrow_hdrop_keeps_a_byte_at_least_0x80() {
        let bytes: &[u8] = &[
            20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // fWide = 0
            0x80, b'a', b'.', b't', b'x', b't', 0, 0xFF, b'.', b't', b'x', b't', 0, 0,
        ];
        let paths = decode_hdrop(bytes).unwrap();
        assert_eq!(paths.len(), 2, "{paths:?}");
        for path in &paths {
            let text = path.to_string_lossy();
            assert!(
                text.chars().any(|ch| (ch as u32) >= 0x80),
                "a byte at least 0x80 was dropped: {text}"
            );
            assert!(!text.contains('\u{0}'));
        }
    }

    /// The fallback used when the ANSI code page cannot decode the bytes.
    #[test]
    fn narrow_latin1_fallback_maps_bytes_at_least_0x80() {
        assert_eq!(
            latin1_path(&[0x80, b'.', b't', b'x', b't']),
            PathBuf::from("\u{0080}.txt")
        );
        assert_eq!(
            latin1_path(&[0xFF, b'.', b't', b'x', b't']),
            PathBuf::from("\u{00FF}.txt")
        );
        #[cfg(not(windows))]
        {
            let bytes: &[u8] = &[
                20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xC0, b'.', b't',
                b'x', b't', 0, 0,
            ];
            assert_eq!(
                decode_hdrop(bytes).unwrap(),
                vec![PathBuf::from("\u{00C0}.txt")]
            );
        }
    }

    #[test]
    fn an_hdrop_whose_offset_is_inside_the_header_is_empty() {
        // pFiles = 4, which is less than the 20-byte DROPFILES header.
        // Without that check the narrow list starting at byte 4 is "A".
        let bytes: &[u8] = &[
            4, 0, 0, 0, // pFiles
            b'A', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // fWide = 0
        ];
        assert_eq!(decode_hdrop(bytes).unwrap(), Vec::<PathBuf>::new());
    }

    #[test]
    fn an_hdrop_offset_past_the_buffer_is_rejected() {
        let mut bytes = vec![0u8; HDROP_HEADER_LEN];
        bytes[0] = 40;
        assert_eq!(decode_hdrop(&bytes), Err(HdropError::BadOffset));
    }

    #[test]
    fn an_odd_wide_hdrop_is_rejected() {
        let mut bytes = vec![0u8; HDROP_HEADER_LEN + 1];
        bytes[0] = HDROP_HEADER_LEN as u8;
        bytes[16] = 1;
        bytes[HDROP_HEADER_LEN] = b'A';
        assert_eq!(decode_hdrop(&bytes), Err(HdropError::OddWideLength));
    }

    #[test]
    fn a_wide_list_that_is_only_one_nul_is_empty() {
        let mut bytes = vec![0u8; HDROP_HEADER_LEN + 2];
        bytes[0] = HDROP_HEADER_LEN as u8;
        bytes[16] = 1;
        assert_eq!(decode_hdrop(&bytes).unwrap(), Vec::<PathBuf>::new());
    }

    #[test]
    fn paste_joins_the_folder_and_skips_the_same_path() {
        let tmp = tempfile::tempdir().unwrap();
        let left = tmp.path().join("left");
        let dest = tmp.path().join("right");
        std::fs::create_dir(&left).unwrap();
        std::fs::create_dir(&dest).unwrap();
        let sources = [left.join("notes.txt"), left.join("pics")];
        let plan = paste_plan(&sources, &dest);
        assert!(!plan.refused);
        assert_eq!(
            plan.jobs,
            vec![
                PasteTarget {
                    source: left.join("notes.txt"),
                    dest: dest.join("notes.txt"),
                },
                PasteTarget {
                    source: left.join("pics"),
                    dest: dest.join("pics"),
                },
            ]
        );
        assert_eq!(plan.same_place, Vec::<PathBuf>::new());

        let same = dest.join("notes.txt");
        let plan = paste_plan(std::slice::from_ref(&same), &dest);
        assert_eq!(plan.jobs, Vec::<PasteTarget>::new());
        assert_eq!(plan.same_place, vec![same]);

        let plan = paste_plan(&[PathBuf::new()], &dest);
        assert_eq!(plan.jobs, Vec::<PasteTarget>::new());
        assert_eq!(plan.same_place, Vec::<PathBuf>::new());

        let dotted = left.join(".").join("notes.txt");
        let plan = paste_plan(std::slice::from_ref(&dotted), &left);
        assert!(!plan.refused);
        assert_eq!(plan.jobs, Vec::<PasteTarget>::new());
        assert_eq!(plan.same_place, vec![dotted]);
    }

    #[test]
    fn paste_refuses_an_empty_or_relative_destination() {
        let source = if cfg!(windows) {
            PathBuf::from(r"C:\notes.txt")
        } else {
            PathBuf::from("/tmp/notes.txt")
        };
        for dest in [PathBuf::new(), PathBuf::from("."), PathBuf::from("right")] {
            let plan = paste_plan(std::slice::from_ref(&source), &dest);
            assert!(plan.refused, "{}", dest.display());
            assert!(plan.jobs.is_empty(), "{}", dest.display());
        }
    }

    #[test]
    fn a_finished_cut_clears_and_a_copy_does_not() {
        let moved = TransferCounts {
            completed: 2,
            conflicts: 0,
            failed: 0,
        };
        let queued = TransferCounts {
            completed: 1,
            conflicts: 1,
            failed: 0,
        };
        let failed = TransferCounts {
            completed: 0,
            conflicts: 0,
            failed: 1,
        };
        let nothing = TransferCounts::default();
        assert_eq!(cut_clipboard_after(true, moved), CutClipboard::ClearNow);
        assert_eq!(
            cut_clipboard_after(true, queued),
            CutClipboard::AfterConflicts
        );
        assert_eq!(cut_clipboard_after(true, failed), CutClipboard::Keep);
        assert_eq!(cut_clipboard_after(true, nothing), CutClipboard::Keep);
        assert_eq!(cut_clipboard_after(false, moved), CutClipboard::Keep);
    }

    #[test]
    fn the_memory_backend_returns_cut_paths_until_it_is_cleared() {
        let mut clip = MemoryClipboard::default();
        let path = PathBuf::from("notes.txt");
        clip.set_files(std::slice::from_ref(&path), ClipboardOp::Cut)
            .unwrap();
        let got = clip.files().unwrap().unwrap();
        assert_eq!(got.op, ClipboardOp::Cut);
        assert_eq!(got.paths, vec![path.clone()]);
        clip.set_files(std::slice::from_ref(&path), ClipboardOp::Copy)
            .unwrap();
        assert_eq!(clip.files().unwrap().unwrap().op, ClipboardOp::Copy);
        clip.clear().unwrap();
        assert_eq!(clip.files().unwrap(), None);
    }

    #[test]
    fn current_cut_paths_is_empty_for_a_copy() {
        let path = PathBuf::from("kept.txt");
        set_files(std::slice::from_ref(&path), ClipboardOp::Copy).unwrap();
        assert_eq!(current_cut_paths(), Vec::<PathBuf>::new());
        set_files(std::slice::from_ref(&path), ClipboardOp::Cut).unwrap();
        assert_eq!(current_cut_paths(), vec![path.clone()]);
        clear_if_cut_is(&[PathBuf::from("other.txt")]).unwrap();
        assert_eq!(current_cut_paths(), vec![path]);
        clear_if_cut_is(&current_cut_paths()).unwrap();
        assert_eq!(current_cut_paths(), Vec::<PathBuf>::new());
    }

    #[test]
    fn production_uses_the_shell_clipboard_only_on_windows() {
        let expected = if cfg!(windows) {
            "windows"
        } else if cfg!(target_os = "macos") {
            "memory"
        } else if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            "wayland"
        } else if std::env::var_os("DISPLAY").is_some() {
            "x11"
        } else {
            "memory"
        };
        assert_eq!(production_backend_name(), expected);
    }

    #[test]
    fn the_production_list_round_trips_once() {
        #[cfg(windows)]
        let _lock = shell_lock();
        with_production_backend(|clip| {
            let path = PathBuf::from("notes.txt");
            clip.set_files(std::slice::from_ref(&path), ClipboardOp::Copy)
                .unwrap();
            let got = clip.files().unwrap().unwrap();
            assert_eq!(got.op, ClipboardOp::Copy);
            assert_eq!(got.paths, vec![path]);
            clip.clear().unwrap();
            assert_eq!(clip.files().unwrap(), None);
        });
    }

    #[cfg(windows)]
    fn shell_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|err| err.into_inner())
    }

    #[cfg(windows)]
    fn put_shell_hdrop(paths: &[PathBuf], effect: Option<u32>) {
        let _opened = ClipboardSession::open().unwrap();
        empty_clipboard().unwrap();
        put_format(CF_HDROP, &encode_hdrop(paths)).unwrap();
        if let Some(dword) = effect {
            put_format(preferred_format().unwrap(), &dword.to_le_bytes()).unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    fn the_shell_clipboard_round_trips_a_copy_and_a_cut() {
        let _lock = shell_lock();
        let mut clip = WindowsClipboard;
        let path = PathBuf::from(r"C:\temp\aifm-clip.txt");
        clip.set_files(std::slice::from_ref(&path), ClipboardOp::Copy)
            .unwrap();
        let got = clip.files().unwrap().unwrap();
        assert_eq!(got.op, ClipboardOp::Copy);
        assert_eq!(got.paths, vec![path.clone()]);
        clip.set_files(std::slice::from_ref(&path), ClipboardOp::Cut)
            .unwrap();
        let got = clip.files().unwrap().unwrap();
        assert_eq!(got.op, ClipboardOp::Cut);
        assert_eq!(got.paths, vec![path]);
        clip.clear().unwrap();
        assert_eq!(clip.files().unwrap(), None);
    }

    /// No Preferred DropEffect, and Explorer's dword 5, are both a copy.
    /// The paste leaves the source in place.
    #[cfg(windows)]
    #[test]
    fn a_shell_list_without_an_effect_or_with_dword_5_pastes_as_a_copy() {
        let _lock = shell_lock();
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("note.txt");
        let dest_dir = tmp.path().join("dest");
        std::fs::write(&src, b"keep").unwrap();
        std::fs::create_dir(&dest_dir).unwrap();
        for effect in [None, Some(DROP_EFFECT_EXPLORER_COPY)] {
            put_shell_hdrop(std::slice::from_ref(&src), effect);
            let mut clip = WindowsClipboard;
            let got = clip.files().unwrap().unwrap();
            assert_eq!(got.op, ClipboardOp::Copy, "effect {effect:?}");
            assert_eq!(got.paths, vec![src.clone()]);
            let dest = dest_dir.join("note.txt");
            let _ = std::fs::remove_file(&dest);
            match got.op {
                ClipboardOp::Copy => {
                    crate::fs_engine::copy_path_recursive(&src, &dest).unwrap();
                }
                ClipboardOp::Cut => {
                    crate::fs_engine::move_path(&src, &dest).unwrap();
                }
            }
            assert_eq!(std::fs::read(&src).unwrap(), b"keep", "effect {effect:?}");
            assert_eq!(std::fs::read(&dest).unwrap(), b"keep");
        }
        WindowsClipboard.clear().unwrap();
    }
}
