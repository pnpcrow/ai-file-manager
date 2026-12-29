//! Folders that macOS asks the running app to open: a folder dropped on the Dock icon,
//! Finder's "Open With", or `open -a "AI File Manager" <folder>`.
//!
//! macOS does not pass these as program arguments. It sends an "open documents" Apple
//! Event to the running process, also right after it starts. The event's file URLs are
//! queued here, checked, and handed to the app as the same
//! [`Command::OpenWindow`](crate::instance::Command) a second launch sends, so both go
//! through one handler.
//!
//! The queue keeps events that arrive before the app exists and gives them out once,
//! in order, when the app takes them on its first frame. Only an existing folder that
//! the app can list is opened. Anything else (a file, a missing or unreadable folder,
//! a URL that is not a local `file://` URL) is left out with a reason.
//!
//! A click on the Dock icon while the app runs comes the same way, as a "reopen"
//! Apple Event; the app then brings a window forward, or opens one if none is open.
//!
//! Only the macOS part (`mac`) talks to the system; the rest is the same on every OS
//! and is tested on Linux.

use crate::instance::Command;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use unicode_normalization::UnicodeNormalization;

/// How long after the app first takes the queue the folder it was started on still
/// counts: Finder can name that folder both as an argument and in the event.
pub const LAUNCH_BURST: Duration = Duration::from_secs(2);

/// Why an asked-for item is not opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejected {
    /// Not a URL, or a URL with another scheme than `file`.
    NotFileUrl,
    /// A `file://` URL that does not name a path on this computer (for example one
    /// with a host).
    NotLocal,
    Missing,
    /// It exists but is not a folder. Files are not opened, and neither is their
    /// folder: the app does not open documents.
    NotFolder,
    /// The folder exists but the app may not list it.
    Unreadable,
}

impl Rejected {
    pub fn reason(self, lang: crate::config::Language) -> &'static str {
        lang.pick(match self {
            Rejected::NotFileUrl => [
                "파일 주소가 아님",
                "not a file address",
                "ファイルアドレスではない",
                "不是文件地址",
                "no es una dirección de archivo",
                "keine Dateiadresse",
            ],
            Rejected::NotLocal => [
                "이 컴퓨터의 경로가 아님",
                "not a path on this computer",
                "このコンピュータのパスではない",
                "不是这台电脑上的路径",
                "no es una ruta de este equipo",
                "kein Pfad auf diesem Computer",
            ],
            Rejected::Missing => [
                "없음",
                "not found",
                "ない",
                "不存在",
                "no encontrado",
                "nicht gefunden",
            ],
            Rejected::NotFolder => [
                "폴더가 아님",
                "not a folder",
                "フォルダーではない",
                "不是文件夹",
                "no es una carpeta",
                "kein Ordner",
            ],
            Rejected::Unreadable => [
                "읽을 권한 없음",
                "no permission to read",
                "読み取り権限がない",
                "没有读取权限",
                "sin permiso de lectura",
                "keine Leseberechtigung",
            ],
        })
    }
}

/// The local path a `file://` URL names, with percent-encoding decoded.
pub fn path_from_url(url: &str) -> Result<PathBuf, Rejected> {
    let parsed = url::Url::parse(url).map_err(|_| Rejected::NotFileUrl)?;
    if parsed.scheme() != "file" {
        return Err(Rejected::NotFileUrl);
    }
    // `file://server/share/a` is a UNC path. Windows `to_file_path` accepts it;
    // a host other than localhost is not a local file.
    match parsed.host_str() {
        None | Some("") | Some("localhost") => {}
        Some(_) => return Err(Rejected::NotLocal),
    }
    parsed.to_file_path().map_err(|_| Rejected::NotLocal)
}

/// Ok when `path` is a folder the app can list.
pub fn check_folder(path: &Path) -> Result<(), Rejected> {
    match std::fs::metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(Rejected::Missing),
        Err(_) => Err(Rejected::Unreadable),
        Ok(m) if !m.is_dir() => Err(Rejected::NotFolder),
        Ok(_) => std::fs::read_dir(path)
            .map(|_| ())
            .map_err(|_| Rejected::Unreadable),
    }
}

/// What two names of one folder have in common: the same parts, in the same Unicode
/// form. Finder names Korean folders in decomposed form (NFD), a shell argument is
/// usually composed (NFC).
fn same_folder_key(path: &Path) -> String {
    let parts: PathBuf = path.components().collect();
    parts.to_string_lossy().nfc().collect()
}

/// What the app takes from the queue at once.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Batch {
    /// Folders to open, in the order asked, each once.
    pub folders: Vec<PathBuf>,
    /// Items left out: what was asked (a path when the URL named one) and why.
    pub rejected: Vec<(String, Rejected)>,
    /// The Dock icon was clicked while the app runs (one or more times).
    pub reopen: bool,
}

impl Batch {
    pub fn is_empty(&self) -> bool {
        self.folders.is_empty() && self.rejected.is_empty() && !self.reopen
    }

    /// The commands for [`crate::app::AiCommanderApp`]'s handler, the same a second
    /// launch on these folders sends.
    pub fn commands(&self) -> Vec<Command> {
        self.folders
            .iter()
            .map(|d| Command::OpenWindow {
                dir: Some(d.clone()),
                args: vec![],
                activation: None,
            })
            .collect()
    }

    /// One status-bar line about the items left out, if any.
    pub fn notice(&self, lang: crate::config::Language) -> Option<String> {
        let (first, why) = self.rejected.first()?;
        let more = self.rejected.len() - 1;
        let reason = why.reason(lang);
        Some(if more == 0 {
            crate::config::fill(
                lang,
                [
                    "Finder에서 연 항목을 열지 못했습니다: {} ({})",
                    "Could not open the item from Finder: {} ({})",
                    "Finder から開いた項目を開けませんでした: {} ({})",
                    "无法打开从 Finder 打开的项目: {} ({})",
                    "No se pudo abrir el elemento de Finder: {} ({})",
                    "Das aus dem Finder geöffnete Element konnte nicht geöffnet werden: {} ({})",
                ],
                &[&first, &reason],
            )
        } else {
            crate::config::fill(lang, [
                    "Finder에서 연 항목을 열지 못했습니다: {} ({}) 외 {}개",
                    "Could not open the item from Finder: {} ({}) and {} more",
                    "Finder から開いた項目を開けませんでした: {} ({})、ほか {} 件",
                    "无法打开从 Finder 打开的项目: {} ({})，另有 {} 个",
                    "No se pudo abrir el elemento de Finder: {} ({}) y {} más",
                    "Das aus dem Finder geöffnete Element konnte nicht geöffnet werden: {} ({}) und {} weitere",
                ], &[&first, &reason, &more])
        })
    }
}

/// The waiting file URLs and who to wake when one arrives.
#[derive(Default)]
pub struct OpenQueue {
    pending: Vec<String>,
    waker: Option<Box<dyn Fn() + Send>>,
    /// The folder the first window shows, from the program arguments.
    started_on: Option<String>,
    /// When the app first took the queue.
    first_taken: Option<Instant>,
    /// A "reopen" came since the app last took the queue.
    reopen: bool,
}

impl OpenQueue {
    /// Keeps `urls` for the app and wakes it, if it is there yet.
    pub fn push(&mut self, urls: impl IntoIterator<Item = String>) {
        let before = self.pending.len();
        self.pending.extend(urls);
        if self.pending.len() > before {
            if let Some(wake) = &self.waker {
                wake();
            }
        }
    }

    /// Notes a click on the Dock icon for the app and wakes it, if it is there yet.
    pub fn ask_reopen(&mut self) {
        self.reopen = true;
        if let Some(wake) = &self.waker {
            wake();
        }
    }

    /// The app's first window shows `dir` (named on the command line).
    pub fn started_on(&mut self, dir: &Path) {
        self.started_on = Some(same_folder_key(dir));
    }

    /// Called once the app can take the queue: it wakes the app for later events.
    pub fn set_waker(&mut self, wake: impl Fn() + Send + 'static) {
        self.waker = Some(Box::new(wake));
    }

    /// Everything that arrived since the last call, checked, each folder once. While
    /// the launch lasts, the folder the app was started on is not opened again.
    pub fn take(&mut self, now: Instant) -> Batch {
        let first = *self.first_taken.get_or_insert(now);
        let mut seen: Vec<String> = Vec::new();
        if now.duration_since(first) <= LAUNCH_BURST {
            seen.extend(self.started_on.clone());
        }
        let mut batch = Batch {
            reopen: std::mem::take(&mut self.reopen),
            ..Batch::default()
        };
        for url in std::mem::take(&mut self.pending) {
            match path_from_url(&url) {
                Err(why) => batch.rejected.push((url, why)),
                Ok(path) => match check_folder(&path) {
                    Err(why) => batch.rejected.push((path.display().to_string(), why)),
                    Ok(()) => {
                        let key = same_folder_key(&path);
                        if !seen.contains(&key) {
                            seen.push(key);
                            batch.folders.push(path);
                        }
                    }
                },
            }
        }
        batch
    }
}

fn queue() -> std::sync::MutexGuard<'static, OpenQueue> {
    static QUEUE: OnceLock<Mutex<OpenQueue>> = OnceLock::new();
    QUEUE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Queues file URLs from the system for the app.
pub fn deliver(urls: Vec<String>) {
    queue().push(urls);
}

/// See [`OpenQueue::ask_reopen`].
pub fn reopen() {
    queue().ask_reopen();
}

/// See [`OpenQueue::started_on`].
pub fn started_on(dir: &Path) {
    queue().started_on(dir);
}

/// See [`OpenQueue::set_waker`].
pub fn set_waker(wake: impl Fn() + Send + 'static) {
    queue().set_waker(wake);
}

/// See [`OpenQueue::take`].
pub fn take() -> Batch {
    queue().take(Instant::now())
}

/// Starts listening for the system's "open documents" and "reopen" events. Call it on the main
/// thread before the event loop runs. Does nothing outside macOS.
pub fn install() {
    #[cfg(target_os = "macos")]
    mac::install();
}

/// The macOS part: Apple Event handlers for "open documents" and "reopen".
///
/// winit (under eframe) owns the application delegate and does not forward
/// `application:openURLs:`, so the app does not touch the delegate. It installs its own
/// handler with `NSAppleEventManager`, the public API AppKit itself uses for this event.
/// AppKit puts its default handlers in place while launching, so the handler is
/// installed (again) on `NSApplicationWillFinishLaunchingNotification`, which comes
/// after that and before the launch's own "open documents" event.
///
/// "Reopen" (`kAEReopenApplication`) is what AppKit's default handler turns into
/// `applicationShouldHandleReopen:hasVisibleWindows:` on the delegate, which winit does
/// not answer. The app's own handler replaces that default.
#[cfg(target_os = "macos")]
mod mac {
    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, NSObject, Sel};
    use objc2::{define_class, msg_send, sel, AllocAnyThread, MainThreadMarker};
    use objc2_foundation::{
        NSAppleEventDescriptor, NSAppleEventManager, NSInteger, NSNotification,
        NSNotificationCenter, NSString,
    };

    // Four-character codes from the Apple Event Manager (AppleEvents.h, AEDataModel.h).
    const CORE_EVENT_CLASS: u32 = u32::from_be_bytes(*b"aevt");
    const OPEN_DOCUMENTS: u32 = u32::from_be_bytes(*b"odoc");
    const REOPEN_APPLICATION: u32 = u32::from_be_bytes(*b"rapp");
    const DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");
    /// The value of AppKit's `NSApplicationWillFinishLaunchingNotification` (its name),
    /// so that the app does not need AppKit bindings for one string.
    const WILL_FINISH_LAUNCHING: &str = "NSApplicationWillFinishLaunchingNotification";

    define_class!(
        #[unsafe(super(NSObject))]
        #[name = "AiFileManagerOpenDocuments"]
        struct Handler;

        impl Handler {
            #[unsafe(method(willFinishLaunching:))]
            fn will_finish_launching(&self, _note: &NSNotification) {
                install_event_handler(self);
            }

            #[unsafe(method(openDocuments:withReplyEvent:))]
            fn open_documents(
                &self,
                event: &NSAppleEventDescriptor,
                _reply: &NSAppleEventDescriptor,
            ) {
                super::deliver(file_urls(event));
            }

            #[unsafe(method(reopenApplication:withReplyEvent:))]
            fn reopen_application(
                &self,
                _event: &NSAppleEventDescriptor,
                _reply: &NSAppleEventDescriptor,
            ) {
                super::reopen();
            }
        }
    );

    fn install_event_handler(handler: &Handler) {
        let manager = NSAppleEventManager::sharedAppleEventManager();
        let target: &AnyObject = handler.as_ref();
        let events: [(Sel, u32); 2] = [
            (sel!(openDocuments:withReplyEvent:), OPEN_DOCUMENTS),
            (sel!(reopenApplication:withReplyEvent:), REOPEN_APPLICATION),
        ];
        for (selector, event) in events {
            // SAFETY: `handler` lives for the rest of the process (see `install`) and
            // implements `selector` with the signature the manager calls.
            unsafe {
                let _: () = msg_send![
                    &manager,
                    setEventHandler: target,
                    andSelector: selector,
                    forEventClass: CORE_EVENT_CLASS,
                    andEventID: event
                ];
            }
        }
    }

    /// The `file://` URLs in the event's direct object: a list, or a single item.
    fn file_urls(event: &NSAppleEventDescriptor) -> Vec<String> {
        // SAFETY: `paramDescriptorForKeyword:` takes an `AEKeyword` (a `u32`).
        let direct: Option<Retained<NSAppleEventDescriptor>> =
            unsafe { msg_send![event, paramDescriptorForKeyword: DIRECT_OBJECT] };
        let Some(direct) = direct else {
            return Vec::new();
        };
        let count: NSInteger = direct.numberOfItems();
        let items: Vec<Retained<NSAppleEventDescriptor>> = if count == 0 {
            vec![direct]
        } else {
            (1..=count)
                .filter_map(|i| direct.descriptorAtIndex(i))
                .collect()
        };
        items
            .iter()
            .filter_map(|d| d.fileURLValue())
            .filter_map(|u| u.absoluteString())
            .map(|s| s.to_string())
            .collect()
    }

    pub fn install() {
        if MainThreadMarker::new().is_none() {
            return;
        }
        // SAFETY: plain `init` of an `NSObject` subclass without fields.
        let handler: Retained<Handler> = unsafe { msg_send![Handler::alloc(), init] };
        install_event_handler(&handler);
        let name = NSString::from_str(WILL_FINISH_LAUNCHING);
        // SAFETY: the observer is kept alive below and implements the selector.
        unsafe {
            NSNotificationCenter::defaultCenter().addObserver_selector_name_object(
                handler.as_ref(),
                sel!(willFinishLaunching:),
                Some(&name),
                None,
            );
        }
        // The event manager and the notification center do not keep their target
        // alive; the handler is needed until the process ends.
        std::mem::forget(handler);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn url_of(dir: &Path) -> String {
        url::Url::from_directory_path(dir).unwrap().to_string()
    }

    #[cfg(unix)]
    #[test]
    fn file_urls_decode_to_paths() {
        assert_eq!(
            path_from_url("file:///tmp/My%20Folder").unwrap(),
            PathBuf::from("/tmp/My Folder")
        );
        // "사진" (photos), percent-encoded as Finder sends it.
        assert_eq!(
            path_from_url("file:///Users/me/%EC%82%AC%EC%A7%84/").unwrap(),
            PathBuf::from("/Users/me/사진")
        );
        assert_eq!(
            path_from_url("file://localhost/tmp/a").unwrap(),
            PathBuf::from("/tmp/a")
        );
    }

    #[test]
    fn only_local_file_urls_are_taken() {
        assert_eq!(
            path_from_url("https://example.com/a"),
            Err(Rejected::NotFileUrl)
        );
        assert_eq!(path_from_url("/tmp/a"), Err(Rejected::NotFileUrl));
        assert_eq!(path_from_url("not a url"), Err(Rejected::NotFileUrl));
        assert_eq!(
            path_from_url("file://server/share/a"),
            Err(Rejected::NotLocal)
        );
    }

    #[test]
    fn only_folders_the_app_can_list_are_opened() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(check_folder(tmp.path()), Ok(()));
        let file = tmp.path().join("note.txt");
        std::fs::write(&file, "x").unwrap();
        assert_eq!(check_folder(&file), Err(Rejected::NotFolder));
        assert_eq!(
            check_folder(&tmp.path().join("gone")),
            Err(Rejected::Missing)
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_without_read_permission_is_not_opened() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let locked = tmp.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let can_list_anyway = std::fs::read_dir(&locked).is_ok(); // root
        let got = check_folder(&locked);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        if !can_list_anyway {
            assert_eq!(got, Err(Rejected::Unreadable));
        }
    }

    /// Events before the app is there wait, then come out once, in order.
    #[test]
    fn events_wait_for_the_app_and_come_out_once_in_order() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let mut q = OpenQueue::default();
        q.push([url_of(b.path()), url_of(a.path())]);
        let woken = Arc::new(AtomicUsize::new(0));
        let w = woken.clone();
        q.set_waker(move || {
            w.fetch_add(1, Ordering::SeqCst);
        });
        assert_eq!(woken.load(Ordering::SeqCst), 0);
        let now = Instant::now();
        let batch = q.take(now);
        assert_eq!(batch.folders, vec![b.path(), a.path()]);
        assert!(q.take(now).is_empty(), "nothing is given twice");

        q.push([url_of(a.path())]);
        assert_eq!(
            woken.load(Ordering::SeqCst),
            1,
            "a later event wakes the app"
        );
        assert_eq!(q.take(now).folders, vec![a.path()]);
        q.push(Vec::new());
        assert_eq!(woken.load(Ordering::SeqCst), 1);
    }

    /// A Dock click wakes the app and is taken once; clicks before the app takes the
    /// queue are one.
    #[test]
    fn a_dock_click_wakes_the_app_and_is_taken_once() {
        let mut q = OpenQueue::default();
        q.ask_reopen();
        let woken = Arc::new(AtomicUsize::new(0));
        let w = woken.clone();
        q.set_waker(move || {
            w.fetch_add(1, Ordering::SeqCst);
        });
        let now = Instant::now();
        let batch = q.take(now);
        assert!(batch.reopen && !batch.is_empty(), "{batch:?}");
        assert!(batch.folders.is_empty() && batch.commands().is_empty());
        assert!(q.take(now).is_empty(), "nothing is given twice");

        q.ask_reopen();
        q.ask_reopen();
        assert_eq!(woken.load(Ordering::SeqCst), 2);
        let batch = q.take(now);
        assert!(batch.reopen);
        assert!(!q.take(now).reopen);
    }

    #[test]
    fn one_folder_asked_twice_at_once_opens_once() {
        let a = tempfile::tempdir().unwrap();
        let mut q = OpenQueue::default();
        let plain = url::Url::from_file_path(a.path()).unwrap().to_string();
        q.push([url_of(a.path()), plain, url_of(a.path())]);
        assert_eq!(q.take(Instant::now()).folders, vec![a.path()]);
    }

    /// Finder can name the folder in the arguments and in the event: while the launch
    /// lasts that is one window, later it is a new one, as for a second launch.
    #[test]
    fn the_folder_the_app_started_on_is_not_opened_again_at_launch() {
        let tmp = tempfile::tempdir().unwrap();
        let photos = tmp.path().join("사진");
        std::fs::create_dir(&photos).unwrap();
        let mut q = OpenQueue::default();
        q.started_on(&photos);
        let t0 = Instant::now();
        q.push([url_of(&photos)]);
        assert!(q.take(t0).folders.is_empty());
        q.push([url_of(&photos)]);
        assert!(q.take(t0 + LAUNCH_BURST).folders.is_empty());
        q.push([url_of(&photos)]);
        assert_eq!(
            q.take(t0 + LAUNCH_BURST + Duration::from_millis(1)).folders,
            vec![photos.clone()]
        );
    }

    #[test]
    fn decomposed_and_composed_korean_names_are_one_folder() {
        let nfc = "/Users/me/사진";
        let nfd: String = nfc.nfd().collect();
        assert_ne!(nfc, nfd);
        assert_eq!(
            same_folder_key(Path::new(nfc)),
            same_folder_key(Path::new(&nfd))
        );
        assert_eq!(
            same_folder_key(Path::new("/a/b/")),
            same_folder_key(Path::new("/a/b"))
        );
        assert_ne!(
            same_folder_key(Path::new("/a/b")),
            same_folder_key(Path::new("/a/c"))
        );
    }

    #[test]
    fn items_left_out_are_listed_with_a_reason() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("note.txt");
        std::fs::write(&file, "x").unwrap();
        let mut q = OpenQueue::default();
        q.push([
            url::Url::from_file_path(&file).unwrap().to_string(),
            "https://example.com/".to_string(),
            url_of(tmp.path()),
        ]);
        let batch = q.take(Instant::now());
        assert_eq!(batch.folders, vec![tmp.path()]);
        assert_eq!(
            batch.rejected,
            vec![
                (file.display().to_string(), Rejected::NotFolder),
                ("https://example.com/".to_string(), Rejected::NotFileUrl),
            ]
        );
        assert_eq!(
            batch.notice(crate::config::Language::Korean).unwrap(),
            format!(
                "Finder에서 연 항목을 열지 못했습니다: {} (폴더가 아님) 외 1개",
                file.display()
            )
        );
        assert_eq!(
            batch.notice(crate::config::Language::English).unwrap(),
            format!(
                "Could not open the item from Finder: {} (not a folder) and 1 more",
                file.display()
            )
        );
        assert_eq!(
            Batch::default().notice(crate::config::Language::Korean),
            None
        );
    }

    /// The commands are the ones a second launch on these folders sends.
    #[test]
    fn folders_become_the_second_launch_command() {
        let batch = Batch {
            folders: vec![PathBuf::from("/a"), PathBuf::from("/b")],
            ..Batch::default()
        };
        let want: Vec<Command> = ["/a", "/b"]
            .iter()
            .map(|d| Command::OpenWindow {
                dir: Some(PathBuf::from(d)),
                args: vec![],
                activation: None,
            })
            .collect();
        assert_eq!(batch.commands(), want);
    }
}
