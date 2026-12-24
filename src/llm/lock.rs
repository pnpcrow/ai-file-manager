//! Exclusive locks shared by every window and process of the app.
//!
//! - `state/install.lock` ([`InstallLock`]): installing, removing, rolling back,
//!   verifying again, cleaning downloads and the start-up cleanup each run only while
//!   holding it, so one window's cleanup never deletes files another window's install
//!   has verified but not recorded yet.
//! - `state/runtime.lock` ([`RuntimeLock`]): held while this process runs a local
//!   `llama-server` or changes its files, so at most one runs per data folder. Only
//!   its holder starts servers and reads or rewrites `state/runtime.pids`. Inside one
//!   process the lock is shared: taking it again while this process holds it succeeds
//!   (the supervisor and a file change are kept apart by
//!   [`super::supervisor::RuntimeSupervisor::pause`]). The holder writes its pid and
//!   instance id to `state/runtime.owner`, so a refused process can say who has it.
//!
//! When both are needed the runtime lock is taken first. Locks are taken without
//! waiting: a second taker gets [`BUSY`] or [`RUNTIME_BUSY`] at once. The operating
//! system drops a lock when its holder exits, also after a crash.

use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use serde::{Deserialize, Serialize};

use super::store::Layout;

/// The error text when another window holds the lock. Shown translated by
/// [`localize`].
pub const BUSY: &str = "Another window of the app is installing or cleaning up";

/// The pause reason stored by the installer. Shown with the same word as the
/// pause button.
pub const PAUSED: &str = "Paused";

/// [`PAUSED`] for the UI.
pub fn paused_message(lang: crate::config::Language) -> &'static str {
    lang.pick(["일시 정지", "Pause", "一時停止", "暂停", "Pausar", "Pause"])
}

/// [`BUSY`], [`PAUSED`] and [`RUNTIME_BUSY`] for the UI; other texts are returned unchanged.
pub fn localize(error: &str, lang: crate::config::Language) -> String {
    if error == BUSY {
        busy_message(lang).to_string()
    } else if error == PAUSED {
        paused_message(lang).to_string()
    } else if let Some(rest) = error.strip_prefix(RUNTIME_BUSY) {
        let pid = rest
            .strip_prefix(" (pid ")
            .and_then(|r| r.strip_suffix(')'))
            .and_then(|p| p.parse::<u32>().ok());
        let who = pid.map(|p| format!(" (pid {p})")).unwrap_or_default();
        crate::config::fill(lang, [
                "이 앱의 다른 실행본{}이 같은 데이터 폴더에서 로컬 AI를 쓰고 있습니다(예: 다른 버전의 앱). 그 앱에서 \"지금 모두 내리기\"를 누르거나 그 앱을 닫은 뒤 다시 시도하세요.",
                "Another running copy of the app{} uses the local AI of this data folder (for example another version of the app). Press \"Unload all now\" there, or close it, and try again.",
                "このアプリの別の実行{}が同じデータフォルダーでローカル AI を使っています（例: 別バージョンのアプリ）。そちらで「今すぐすべて降ろす」を押すか、そのアプリを閉じてからもう一度試してください。",
                "本应用的另一个进程{}正在同一数据文件夹使用本地 AI（例如另一个版本）。请在那边按“立即全部卸载”，或关闭它后再试。",
                "Otra copia en ejecución{} usa la IA local de esta carpeta de datos (por ejemplo otra versión). Pulse allí «Descargar todo ahora» o ciérrela e inténtelo de nuevo.",
                "Eine andere laufende Kopie der App{} benutzt die lokale KI dieses Datenordners (zum Beispiel eine andere Version). Drücken Sie dort „Jetzt alles entladen“ oder schließen Sie sie und versuchen Sie es erneut.",
            ], &[&who])
    } else if let Some(rest) = error.strip_prefix(RUNTIME_NOT_STOPPED) {
        // " (after S s, N requests running)"
        let mut nums = rest
            .split(|c: char| !c.is_ascii_digit())
            .filter_map(|n| n.parse::<u64>().ok());
        let secs = nums.next().unwrap_or(0);
        let running = nums.next().unwrap_or(0);
        if running == 0 {
            crate::config::fill(lang, [
                    "로컬 AI 서버가 {}초 안에 멈추지 않아 파일을 바꾸지 않았습니다. 잠시 뒤 다시 시도하거나, [로컬 AI]에서 \"지금 모두 내리기\"를 먼저 누르세요.",
                    "The local AI server did not stop within {} s, so no files were changed. Try again in a moment, or press \"Unload all now\" under [Local AI] first.",
                    "ローカル AI サーバーが {} 秒以内に止まらなかったため、ファイルは変更していません。しばらくしてからもう一度試すか、先に [ローカル AI] で「今すぐすべて降ろす」を押してください。",
                    "本地 AI 服务器在 {} 秒内没有停止，因此没有改动文件。请稍后再试，或先在 [本地 AI] 中按“立即全部卸载”。",
                    "El servidor de IA local no se detuvo en {} s, así que no se cambió ningún archivo. Inténtelo de nuevo dentro de un momento o pulse primero «Descargar todo ahora» en [IA local].",
                    "Der lokale KI-Server ist nicht innerhalb von {} s stehen geblieben, daher wurde keine Datei geändert. Versuchen Sie es gleich noch einmal oder drücken Sie zuerst „Jetzt alles entladen“ unter [Lokale KI].",
                ], &[&secs])
        } else {
            use crate::config::Language;
            match lang {
                Language::Korean => format!("로컬 AI 서버가 처리 중인 요청 {running}개 때문에 {secs}초 안에 멈추지 않아 파일을 바꾸지 않았습니다. 요청이 끝난 뒤 다시 시도하거나, [로컬 AI]에서 \"지금 모두 내리기\"를 먼저 누르세요."),
                Language::English => format!("The local AI server did not stop within {secs} s because {running} request(s) were still running, so no files were changed. Try again when they have finished, or press \"Unload all now\" under [Local AI] first."),
                Language::Japanese => format!("ローカル AI サーバーが処理中の要求 {running} 件のため {secs} 秒以内に止まらず、ファイルは変更していません。要求が終わってからもう一度試すか、先に [ローカル AI] で「今すぐすべて降ろす」を押してください。"),
                Language::ChineseSimplified => format!("本地 AI 服务器因为还有 {running} 个请求在处理，{secs} 秒内没有停止，因此没有改动文件。请等请求结束后再试，或先在 [本地 AI] 中按“立即全部卸载”。"),
                Language::Spanish => format!("El servidor de IA local no se detuvo en {secs} s porque aún había {running} solicitudes, así que no se cambió ningún archivo. Inténtelo cuando terminen o pulse primero «Descargar todo ahora» en [IA local]."),
                Language::German => format!("Der lokale KI-Server ist nicht innerhalb von {secs} s stehen geblieben, weil noch {running} Anfragen liefen, daher wurde keine Datei geändert. Versuchen Sie es nach deren Ende erneut oder drücken Sie zuerst „Jetzt alles entladen“ unter [Lokale KI]."),
            }
        }
    } else {
        error.to_string()
    }
}

pub fn busy_message(lang: crate::config::Language) -> &'static str {
    lang.pick([
        "다른 앱 창에서 설치나 정리를 하고 있습니다. 끝난 뒤 다시 시도하세요.",
        "Another window of the app is installing or cleaning up. Try again when it is done.",
        "別のウィンドウがインストールまたは片付けをしています。終わってからもう一度試してください。",
        "另一个窗口正在安装或清理。结束后再试。",
        "Otra ventana de la aplicación está instalando o limpiando. Inténtelo cuando termine.",
        "Ein anderes Fenster der App installiert oder räumt auf. Versuchen Sie es, wenn das fertig ist.",
    ])
}

/// Held while it lives; dropping it releases the lock.
#[derive(Debug)]
pub struct InstallLock {
    _file: File,
    /// `Layout::root` of the folder this lock guards.
    root: PathBuf,
}

impl InstallLock {
    /// Takes the lock, or returns `Err(BUSY)` if another holder has it. Creates
    /// `state/` and the lock file when missing.
    pub fn try_acquire(layout: &Layout) -> Result<InstallLock, String> {
        let file = lock_file(&layout.lock_file(), BUSY)?;
        Ok(InstallLock {
            _file: file,
            root: layout.root.clone(),
        })
    }

    /// Whether this lock guards `layout`'s folder.
    ///
    /// Compares the paths as given, without resolving links, `..` or letter case. Every
    /// caller builds its `Layout` the same way, so the paths match; if they ever did not,
    /// cleanup would be refused, which is the safe direction.
    pub fn guards(&self, layout: &Layout) -> bool {
        self.root == layout.root
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

/// The error text when another process of the app runs the local AI. A known holder's
/// pid follows as " (pid N)"; [`localize`] handles both.
pub const RUNTIME_BUSY: &str = "Another app process is running the local AI";

/// The start of the error text when this process's own server did not stop in time for
/// a change; [`runtime_not_stopped`] adds how long it waited and how many requests ran.
pub const RUNTIME_NOT_STOPPED: &str = "The local AI server did not stop in time";

/// [`RUNTIME_NOT_STOPPED`] after waiting `waited` with `running` requests still running.
pub fn runtime_not_stopped(waited: std::time::Duration, running: usize) -> String {
    format!(
        "{} (after {} s, {} requests running)",
        RUNTIME_NOT_STOPPED,
        waited.as_secs().max(1),
        running
    )
}

/// [`RUNTIME_BUSY`] naming `owner` when known.
pub fn runtime_busy(owner: Option<&RuntimeOwner>) -> String {
    match owner {
        Some(o) => format!("{} (pid {})", RUNTIME_BUSY, o.pid),
        None => RUNTIME_BUSY.to_string(),
    }
}

/// This process's id for lock owners: random, made once per process. Unlike a pid it
/// is never reused by a later process.
pub fn instance_id() -> &'static str {
    static ID: OnceLock<String> = OnceLock::new();
    ID.get_or_init(|| {
        let mut b = [0u8; 16];
        if getrandom::getrandom(&mut b).is_err() {
            // Unique enough within this machine for a label.
            let t = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            b[..8].copy_from_slice(&(t as u64).to_le_bytes());
            b[8..12].copy_from_slice(&std::process::id().to_le_bytes());
        }
        hex::encode(b)
    })
}

/// Who holds a runtime lock; stored in `state/runtime.owner`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeOwner {
    pub pid: u32,
    pub instance: String,
}

#[derive(Debug)]
struct RuntimeHeld {
    _file: File,
    path: PathBuf,
    owner: RuntimeOwner,
}

/// The runtime locks this process holds, by lock file path.
static RUNTIME_HELD: Mutex<Vec<Weak<RuntimeHeld>>> = Mutex::new(Vec::new());

/// Held while this process may run `llama-server` or change its files. Clones of one
/// hold share the lock; it is released when the last one is dropped.
#[derive(Debug, Clone)]
pub struct RuntimeLock {
    held: Arc<RuntimeHeld>,
}

impl RuntimeLock {
    /// Takes the lock, or shares it if this process instance already holds it.
    /// Returns [`runtime_busy`] if another process holds it.
    pub fn try_acquire(layout: &Layout) -> Result<RuntimeLock, String> {
        let path = layout.runtime_lock_file();
        let mut held = RUNTIME_HELD.lock().unwrap_or_else(|e| e.into_inner());
        held.retain(|w| w.strong_count() > 0);
        if let Some(h) = held
            .iter()
            .filter_map(Weak::upgrade)
            // Every entry is this process's own: the list lives in its memory.
            .find(|h| h.path == path)
        {
            return Ok(RuntimeLock { held: h });
        }
        let file = match lock_file(&path, RUNTIME_BUSY) {
            Ok(f) => f,
            Err(e) if e == RUNTIME_BUSY => {
                return Err(runtime_busy(Self::owner_of(layout).as_ref()))
            }
            Err(e) => return Err(e),
        };
        let owner = RuntimeOwner {
            pid: std::process::id(),
            instance: instance_id().to_string(),
        };
        // Only a label for messages; the lock works without it.
        let _ = write_owner(&layout.runtime_owner_file(), &owner);
        let h = Arc::new(RuntimeHeld {
            _file: file,
            path,
            owner,
        });
        held.push(Arc::downgrade(&h));
        Ok(RuntimeLock { held: h })
    }

    pub fn owner(&self) -> &RuntimeOwner {
        &self.held.owner
    }

    /// The last holder written to `state/runtime.owner`; it may have exited since.
    pub fn owner_of(layout: &Layout) -> Option<RuntimeOwner> {
        let text = fs::read_to_string(layout.runtime_owner_file()).ok()?;
        serde_json::from_str(&text).ok()
    }

    /// Whether this process holds the lock of `layout` (tests use it to see that it was
    /// given back).
    #[doc(hidden)]
    pub fn held_in_process(layout: &Layout) -> bool {
        let path = layout.runtime_lock_file();
        RUNTIME_HELD
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter_map(Weak::upgrade)
            .any(|h| h.path == path)
    }
}

fn write_owner(path: &Path, owner: &RuntimeOwner) -> std::io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(serde_json::to_string(owner)?.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Opens (creating it and its folder when missing) and locks `path`; `busy` is the
/// error when another holder has it.
fn lock_file(path: &Path, busy: &str) -> Result<File, String> {
    try_lock_path(path)?.ok_or_else(|| busy.to_string())
}

/// Opens (creating it and its folder when missing) and locks `path`: `Ok(None)` when
/// another holder has it, `Err` when it cannot be locked at all. The file is opened
/// close-on-exec (Unix) and not inheritable (Windows), so child processes never hold
/// the lock.
pub(crate) fn try_lock_path(path: &Path) -> Result<Option<File>, String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("Cannot create {}: {}", dir.display(), e))?;
    }
    let file = match OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
    {
        Ok(f) => f,
        // A file this user may not write (read-only, or left by a run with other
        // rights): the lock needs only an open file, so read-only does.
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => OpenOptions::new()
            .read(true)
            .open(path)
            .map_err(|e| cannot_open(path, &e))?,
        Err(e) => return Err(cannot_open(path, &e)),
    };
    match imp::try_lock(&file) {
        Ok(true) => Ok(Some(file)),
        Ok(false) => Ok(None),
        Err(e) => Err(format!("Cannot lock {}: {}", path.display(), e)),
    }
}

/// Names the file, and on Unix its owner when that is another user (a run with `sudo`
/// can leave such a file).
fn cannot_open(path: &Path, e: &std::io::Error) -> String {
    let text = format!("Cannot open {}: {}", path.display(), e);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(m) = fs::symlink_metadata(path) {
            // SAFETY: geteuid has no preconditions.
            let me = unsafe { libc::geteuid() };
            return owner_note(text, m.uid(), me);
        }
    }
    text
}

#[cfg(unix)]
fn owner_note(text: String, owner: u32, me: u32) -> String {
    if owner == me {
        format!("{text}. Check its permissions, or remove it.")
    } else {
        format!(
            "{text}. It belongs to user id {owner}, not this user (id {me}), for example after a run with sudo. Remove it if no such run is open."
        )
    }
}

#[cfg(unix)]
mod imp {
    use std::fs::File;
    use std::io;
    use std::os::unix::io::AsRawFd;

    /// `flock` belongs to the open file, so two opens conflict even in one process.
    pub fn try_lock(file: &File) -> io::Result<bool> {
        // SAFETY: the descriptor is owned by `file` and open.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc == 0 {
            return Ok(true);
        }
        let e = io::Error::last_os_error();
        if e.kind() == io::ErrorKind::WouldBlock {
            Ok(false)
        } else {
            Err(e)
        }
    }
}

#[cfg(windows)]
mod imp {
    use std::fs::File;
    use std::io;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;
    use windows_sys::Win32::Storage::FileSystem::{
        LockFileEx, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;

    /// `LockFileEx` belongs to the handle, so two opens conflict even in one process.
    pub fn try_lock(file: &File) -> io::Result<bool> {
        // SAFETY: an all-zero OVERLAPPED is valid (offset 0, no event).
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        // SAFETY: the handle is owned by `file` and open; `ov` outlives the call,
        // which does not wait because of LOCKFILE_FAIL_IMMEDIATELY.
        let ok = unsafe {
            LockFileEx(
                file.as_raw_handle() as _,
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                1,
                0,
                &mut ov,
            )
        };
        if ok != 0 {
            return Ok(true);
        }
        let e = io::Error::last_os_error();
        if e.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) {
            Ok(false)
        } else {
            Err(e)
        }
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use std::fs::File;
    use std::io;

    pub fn try_lock(_file: &File) -> io::Result<bool> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "no file locks"))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_server_not_stopped_says_how_long_and_why() {
        let busy = runtime_not_stopped(std::time::Duration::from_secs(10), 2);
        assert!(busy.starts_with(RUNTIME_NOT_STOPPED), "{busy}");
        let en = localize(&busy, crate::config::Language::English);
        assert!(en.contains("within 10 s because 2 request(s)"), "{en}");
        let ko = localize(&busy, crate::config::Language::Korean);
        assert!(ko.contains("요청 2개 때문에 10초 안에 멈추지 않아"), "{ko}");
        let idle = localize(
            &runtime_not_stopped(std::time::Duration::from_millis(300), 0),
            crate::config::Language::English,
        );
        assert!(idle.contains("within 1 s, so no files"), "{idle}");
    }

    #[test]
    fn a_lock_file_of_another_user_is_named_as_such() {
        let theirs = owner_note("Cannot open x".into(), 0, 1000);
        assert!(
            theirs.contains("user id 0, not this user (id 1000)"),
            "{theirs}"
        );
        assert!(theirs.contains("sudo"), "{theirs}");
        let mine = owner_note("Cannot open x".into(), 1000, 1000);
        assert!(mine.contains("Check its permissions"), "{mine}");
        assert!(!mine.contains("sudo"), "{mine}");
    }
}
