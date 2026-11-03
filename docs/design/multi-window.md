# Multi-window support

Design for item S11. This document does not change the app. It records the
process model the owner fixed, how that model already sits in the tree at
`34d6121`, and the small follow-up changes still open.

Line numbers below are for `34d6121`.

## Decision

One main process per data folder. One local AI runtime (`llama-server`) for
that folder. Many windows, all inside the main process.

A second launch of the app does not stay running. It asks the main process to
open a window, then exits with success. If the main process is closing, the
new launch waits and becomes the main process only after the lock is free.

The sketch of a tray process that owns the data, with one UI subprocess per
window, is not this design. That sketch would run more than one UI process
and a second IPC for every click.

No new crate. The channel is `std::os::unix::net` on Linux and the `windows-sys`
0.59 the repo already uses on Windows. `eframe` 0.29.1 already has viewports
and AccessKit. The `interprocess` crate stays out: it would add dependencies
and it does not change the protocol.

## What the tree already does

The single-instance channel, the window list, and the exit order are in the
tree. Later PRs should extend them, not replace them.

| Piece | Where |
|---|---|
| Second launch | `main` in `src/main.rs`, `instance::start` in `src/instance.rs` |
| Lock | `try_lock_path` in `src/llm/lock.rs`, file from `Layout::instance_lock_file` |
| Windows | `WindowManager` in `src/tabs_windows.rs`, drawn by `AiCommanderApp::render_secondary_windows` |
| One runtime | `llm::supervisor::for_layout`, stopped by `shutdown_all` |
| Real-process tests | `tests/instance_process.rs` |

## 1. One main process

`main` calls `instance::start` before it reads settings or writes files
(`src/main.rs`). The result is one of four:

| Result | What the launch does |
|---|---|
| `Start::Primary` | This process is the main one. It keeps the lock until it exits. |
| `Start::Forwarded` | The main process accepted the request. This process returns. |
| `Start::Refused` | A small window shows `Refusal::message` in Korean and English, then the process returns. It does not become a second main process. |
| `Start::Unlocked` | The lock file could not be opened at all. `installer::turn_off_local_ai` runs, the window still opens, and a banner shows `ai_runtime::emergency_message`. |

The lock file is `<data folder>/state/instance.lock`. A file sitting there
means nothing. Only the operating-system lock does. `try_lock_path` opens the
file (read-only if it is not writable) and takes it without waiting:

- Linux: `flock(LOCK_EX|LOCK_NB)` on the fd (`src/llm/lock.rs`, Unix `imp::try_lock`).
- Windows: `LockFileEx` with `LOCKFILE_EXCLUSIVE_LOCK|LOCKFILE_FAIL_IMMEDIATELY` on one byte.

`std` opens the file close-on-exec on Unix and non-inheritable on Windows, so
a child of the app does not keep the lock after `exec`. The gap between
`fork` and `exec` can still make a second launch see the lock as busy. That
launch retries. It does not start a second main process. The process test
`after_a_crash_the_next_launch_is_the_main_process_even_with_a_child_left`
covers a parent that `abort`s while a long-lived child is still alive.

Lock order, for the whole app: instance, then runtime, then install
(`src/instance.rs` module note, `src/llm/lock.rs`). The instance lock is held
for the life of the main process. The runtime lock is held while this process
runs `llama-server` or changes its files. The install lock is held only for
an install or a cleanup.

### 1.1 Channel

After the lock is held, `Primary::open` deletes `state/instance.json` first,
then listens, then writes a new file. A crashed process's file cannot point
a new launch at a dead pid while this process has no channel. The file is
replaced by a temp file in the same directory (`write_private`), mode `0600`
on Unix.

`InstanceInfo` carries protocol `v` (`PROTOCOL` = 1), pid, start time, exe
path, a new 32-byte token (`getrandom`, hex), the endpoint, and `privilege`.

Each message is one JSON line, at most `MAX_LINE` (64 KiB). The request is
`Command::OpenWindow { dir, args }` or `Command::Ping`. The answer is
`Reply` (`ok`, optional `error`, `v`). A bad token, a bad version, a line
that is too long, or a folder that is not absolute is refused
(`parse_request`). The token compare does not stop at the first different
byte (`same_token`).

The server thread is `instance-channel`. A accepted `OpenWindow` is sent on
an `mpsc` channel. `Primary::set_waker` runs `egui::Context::request_repaint`
so the UI thread wakes. `AiCommanderApp::poll_instance` drains the channel
each frame. A `Ping` is answered and not queued.

One connection has `ANSWER_LIMIT` (2 seconds) for the whole exchange. On
Linux the socket read and write timeouts enforce it. On Windows a helper
thread calls `CancelSynchronousIo` when the limit passes, because a pipe
read has no timeout.

#### Linux

A filesystem Unix socket. Abstract-namespace sockets are not used: they
cannot take a mode.

`imp::socket_path` tries, in order:

1. `$XDG_RUNTIME_DIR/ai-file-manager/instance-<tag>.sock` when
   `XDG_RUNTIME_DIR` is set. `<tag>` is 6 bytes of SHA-256 of the data-folder
   path (`folder_tag`), so two data folders do not share a socket.
2. `<data folder>/state/ipc/instance.sock`.
3. `$TMPDIR/ai-file-manager-<euid>/instance-<tag>.sock` when the path would
   be longer than 100 bytes (`MAX_SOCKET_PATH`).

The directory is created `0700` and tightened to `0700` if it was looser. A
symlink is refused (`private_dir`). The socket itself is `0600`. On accept,
`SO_PEERCRED` (`getsockopt`) must report this process's euid
(`imp::peer_uid`). Any other uid is dropped with no answer.

A leftover socket at that path is removed only when it is a socket. Anything
else is left in place and `Primary.channel_error` is set. This process is
still the main process (it holds the lock). A second launch then waits and
reports `Refusal::NotAnswering`.

#### Windows

A named pipe, a new name every run:

`\\.\pipe\ai-file-manager-<tag>-<8 random bytes>`

The random part is not the token. The name cannot be reserved by another
process before this run, because it did not exist.

`CreateNamedPipeW` uses:

- `FILE_FLAG_FIRST_PIPE_INSTANCE` on the first handle.
- `PIPE_REJECT_REMOTE_CLIENTS`.
- A DACL built from SDDL `D:P(A;;GA;;;<current user SID>)`, so only this user
  has access (`OnlyMe` in `src/instance.rs`).

The client opens the pipe, then `GetNamedPipeServerProcessId` must equal the
pid in `instance.json`. A pipe that some other process bound, or a stale
name, is rejected. Before writing the request the client calls
`AllowSetForegroundWindow` with that pid, so the main process is allowed to
raise the new window.

`privilege()` is `uid <euid>` on Unix and `elevated` or `standard` on Windows
(`TokenElevation`). `forward_once` refuses at once with
`Refusal::OtherPrivileges` when the recorded privilege differs. A normal
process must not open an elevated pipe and then start a second main process,
and the reverse is the same rule.

### 1.2 A crashed main process

The kernel drops `flock` and `LockFileEx` when the holder exits, including
after a crash. The next launch that gets the lock is the main process. It
deletes `instance.json` before it listens, and it replaces a leftover socket
only after it holds the lock. The pipe name was random, so a dead pipe name
is simply unused. `Primary`'s `Drop` removes the info file it wrote and, on
Unix, the socket.

There is no pid-file lock and no code that kills a process found in
`instance.json`.

### 1.3 Two launches at the same time

`try_lock_path` does not wait. Exactly one launch gets `Ok(Some(file))` and
becomes `Primary`. Every other launch enters `forward_once` and, while the
winner is still starting, retries every `RETRY_EVERY` (100 ms) until
`FORWARD_WAIT` (3 seconds).

During that window `instance.json` may be missing, half-written, or carrying
the previous run's token. A missing file, bad JSON, or `BAD_TOKEN` is
`Attempt::Again`, not a final refusal. A different protocol version or a
different privilege is final (`Refusal::OtherVersion`,
`Refusal::OtherPrivileges`).

The process test `of_eight_launches_at_once_one_is_the_main_process_and_gets_all_others`
starts eight processes. One is primary. The other seven are forwarded, and
the primary receives every folder.

If the holder never answers, the waiter returns `Refusal::NotAnswering` and
shows the small message window. It does not take the lock and it does not
kill the holder (`a_main_process_that_does_not_answer_is_reported_and_not_replaced`).

If the holder has called `Primary::begin_closing`, the answer is
`CLOSING` (`"busy, closing"`). The waiter keeps trying for `CLOSING_WAIT`
(10 seconds). When the lock comes free it becomes the main process
(`a_launch_during_the_end_of_the_app_waits_and_becomes_the_main_process`).
If the holder is still there after that, the result is `Refusal::StillClosing`.

### 1.4 The folder on the command line

`folder_argument` (`src/main.rs`) takes the first argument that does not
start with `-`, and joins it to the current directory. Rust's `Path::join`
keeps an absolute path as it is, so an absolute folder stays absolute and a
relative one becomes absolute before it is sent.

`main` sends `Command::OpenWindow { dir: folder, args: vec![] }`. The `args`
field is part of the protocol and is empty today. `parse_request` rejects a
`dir` that is present and not absolute.

`AiCommanderApp::open_asked` opens a window for each `OpenWindow`. A `dir`
that is not an existing directory is dropped, and the new window uses the
folders of the last active window (`open_window`). A real directory becomes
the left pane. The right pane is the target pane of the window the request
is based on (`target_dir`).

The same `open_asked` path is used for folders macOS Finder delivers
(`open_documents::Batch::commands`). That path is already in the tree. This
design does not add a second handler for it.

Ctrl/Cmd+N (`handle_keyboard_shortcuts`) and the toolbar call `open_window`
directly. They do not go through the socket. The new window is focused with
`ViewportCommand::Focus` on its next frame (`bring_forward`).

### 1.5 Emergency mode

`Start::Unlocked` means this user could not open the lock file (no data
folder, a lock path that is a directory, a mode of `000`, and so on). The
app still opens. `turn_off_local_ai` makes `default_layout` return `None`
for the rest of the process, so this process does not start `llama-server`
and does not install. The banner is the top panel `emergency_banner` in
`AiCommanderApp::frame`.

Two processes can be in emergency mode at once, because neither holds the
lock. That is the case the lock exists to prevent, and it remains only when
the lock cannot be taken. See open question 3.

## 2. What each window owns

`CommanderWindow` (`src/tabs_windows.rs`) is the per-window data: three
panes, each with tabs, the active pane, and `open`. `TabState` holds the
folder, the path text, the entries, `selected_idx`, `marked_paths`, sort,
filter, and back/forward history.

`windows[0]` is drawn in the root viewport. Every later open window is an
immediate child viewport. The id is
`ViewportId::from_hash_of(format!("commander_secondary_win_{}", window_id))`
(`AiCommanderApp::secondary_viewport`). The id follows `window_id`, which
`WindowManager` never reuses, so a window keeps its OS window when another
window closes.

`show_viewport_immediate` is called every frame the window is open, with
`with_decorations(false)` and the same chromeless frame as the root
(`ThemeEngine::render_chromeless_window_frame`). The builder asks for an
inner size of 1150×720. `ViewportBuilder::patch` in egui 0.29.1 emits
`InnerSize` only when that value changes, so a size the user set is kept.

### Shared by every window

One `AiCommanderApp` value. The child viewport callback borrows it on the UI
thread. There is no second copy and no message bus inside the process.

| State | Where | What a change does |
|---|---|---|
| Settings | `AppConfig` on the app | The next frame of every window reads the same value. `config.save` writes one file. |
| Theme and fonts | one `egui::Context` | `ThemeEngine::apply_theme` and `fonts::install` run on that context. Child viewports share it. |
| File lists after a copy, move, or delete | `WindowManager::refresh_all_windows` | Every pane of every window re-reads. |
| Hidden-file flag | `config.layout.show_hidden_files` | A change refreshes every window. |
| Drives | `available_drives` | One list. |
| Local AI | `llm::supervisor::for_layout` | One supervisor, one `llama-server`. |
| Installs | `ModelInstallerHub` and `state/install.lock` | One install at a time. |
| Search indexes | `ContentSearch.engines` | One engine per folder, at most `MAX_ENGINES` (3). |
| Search UI | `ContentSearch.tabs`, keyed by tab id | The question, chips, and answer belong to the tab. Tab ids are process-wide (`alloc_tab_id`). |
| Quick Look | one `QuickLookPreview` | One extra viewport, id hashed from `"macos_finder_quick_look_native_window"` (`src/preview.rs`). |
| Terminal | one `TtyManager` | The dock is drawn in the root frame only. Sessions are a list on that manager. |
| Dialogs | `modal` and the installer dialog | Drawn in the root viewport. A dialog opened from another window uses `DialogHandoff`. |
| AI settings, theme editor, organize window | one of each | Drawn in the root frame (`frame`), even when a child window set `open`. |
| Status line | `status_text` | One string, shown from each window's bottom bar. |
| Legacy key prompt | `legacy_key_prompt_open` | One prompt, drawn in the root frame. |
| Instance lock and channel | `instance: Option<Primary>` | None in emergency mode and in tests. |

The terminal stays one dock on the root window. A child window can still
point the active session at a folder (`tty_mgr` from the child callback).
A terminal per window would be more PTY processes. This design keeps the
one manager.

Quick Look stays one viewport. Arrow keys inside it currently move the
selection of `windows[0]` only (`frame`, `pending_cursor_delta`). Follow-up
PR 3 points that at the window that was active.

### Search index

`ContentSearch::engine` (`src/search_ui.rs`) keeps one `search::engine::Engine`
per folder root. The index files live under `<data folder>/search`
(`search_root`). Two windows opened on the same folder share that engine.
The least recently used engine is dropped when a fourth folder is opened.
Dropping an engine does not stop `llama-server`. The embed role stays the
supervisor's.

Each tab has its own `TabSearch`: the question, the folder it was turned on
for, and `current`, the id of the search it is waiting on. `sync` delivers
an answer to the tab whose `current` equals that id.

`Engine::search` (`src/search/engine.rs`) also stores one `latest` id for the
whole engine. `is_latest` skips the model read for any older id. A second
window searching the same folder therefore drops the first window's model
read. The index stays shared. The follow-up is to treat `latest` per tab:
a tab replaces only its own search. Another tab's search waits. The single
runtime still runs one model read at a time, because there is one server.

### AI requests

`for_layout` returns one `Arc<RuntimeSupervisor>` per data folder for this
process (`src/llm/supervisor.rs`). The comment on that function says every
window shares it.

The supervisor thread runs one `llama-server`. A request asks
`endpoint` / `endpoint_within` for a role. That queues `Cmd::Ensure`. If the
running server is another role, `wait_for_requests` lets `in_flight` reach
zero, at most `swap_wait` (10 seconds), then `child::stop` and a new start.
`closing` or "unload now" ends that wait immediately.

Windows do not get a private queue and do not get a private server. Two
windows that need two roles take turns on the one server. The 10 second cap
is the bound.

Nothing in the supervisor records which window asked. Closing a window does
not call `stop_all` and does not kill the server. A result that arrives
after the window is gone has nowhere to go. Follow-up PR 5 makes the UI
ignore a result whose window is gone. It does not add a cancel token to the
HTTP call. `ureq` 2, already a dependency, does not expose one. Aborting the
server to cancel one window would break the other windows.

`stop_all` ("Unload all now") fails requests that are running. That stays a
user action, not a window-close action.

The last window is the exception: `on_exit` runs `shutdown_all`, which sets
`closing`, sends `Cmd::Shutdown`, and joins the supervisor thread.
`child::stop` sends `SIGTERM` and, after `grace` (3 seconds), `SIGKILL` on
Unix. On Windows it stops the process at once. The runtime lock is released
with the supervisor. Orphan protection stays what it is today: Linux
`PR_SET_PDEATHSIG` in `llm::child::spawn_expecting_parent`, and the Windows
job object around the child.

### Settings

There is no settings broadcast message. `AppConfig` is one field. A child
viewport callback that changes it changes the value the root frame reads on
the next pass. Theme and fonts go through the shared context, so they show
up in every viewport without a second write.

`AppConfig::save` / `save_to` replace `config.json` by a temp file and a
rename. With one main process there is one writer. The old "two processes
take turns overwriting `config.json`" case does not happen while the
instance lock is held.

File operations already call `refresh_all_windows`, so a folder both windows
show is re-read after a copy, move, or delete.

AI settings, the theme editor, and the organize window are one each, and
they are drawn only in the root frame. A child window can set them open.
The child callback runs after the root has painted that frame
(`render_secondary_windows` is at the end of `frame`), so the window appears
on the next root frame, on the root viewport, with no focus move. Follow-up
PR 4 uses the same handoff as a modal: focus the root, and cancel if the
root never comes forward (`HANDOFF_FOCUS_TIMEOUT`, 3 seconds).

Modals already do this (`hand_dialog_to_main`, `follow_dialog_handoff`).
The delete confirmation stays in the root viewport on purpose. See section 4.

## 3. Window lifetime

### Opening

`WindowManager::spawn_window` appends a `CommanderWindow`. The next frame of
`render_secondary_windows` calls `show_viewport_immediate`. egui requires
that call on every frame the viewport should exist. When the call stops,
eframe drops the OS window (`used` is cleared at the end of the pass in
egui 0.29.1).

`focus_window` sends `ViewportCommand::Focus` once, from inside that
viewport's callback (`bring_forward`). A Dock reopen on macOS also sends
`Minimized(false)` first. Linux and Windows second launches send `Focus`
only.

### Closing a child window

The callback sees `viewport().close_requested()` and calls
`WindowManager::close_window`. For an index other than 0 that marks `open`
false (`Closed::Secondary`). After the callbacks, closed child windows are
removed from the `Vec`. The next frame does not call
`show_viewport_immediate` for them, so the OS window goes away. The instance
lock and the runtime stay.

### Closing the root window

egui 0.29.1 documents the root viewport as the one that cannot close without
closing the application (`egui::viewport` module docs). eframe's glow backend
turns `CloseRequested` on `ViewportId::ROOT` into `EventResult::Exit` when
the close is not cancelled.

`close_root` therefore:

1. Calls `before_closing_root`. If any other window is open, that returns
   immediately. If this is the last window, `Primary::begin_closing` drains
   requests already queued. A non-empty drain means a launch already exited
   after being told the window would open, so `cancel_closing` runs and
   those windows open. The root is no longer the last window.
2. Calls `WindowManager::close_window(0)`.
   - `Closed::RootHandedOver { new_root }`: send `ViewportCommand::CancelClose`,
     move `windows[1]` (skipping any already closed) into index 0, copy the
     child viewport's outer position and inner size onto the root, set the
     root title, and set `last_active` to 0. The child viewport id stops
     being shown, so that OS window closes.
   - `Closed::LastWindow`: send nothing. The close proceeds.

The root is not hidden with `ViewportCommand::Visible(false)`. A hidden root
can stop being painted, and an immediate child is painted only from the
parent's frame (section 5).

On Wayland, `OuterPosition` is often ignored by winit 0.30. The handover
still swaps the contents. The root window may stay where it was. That is
open question 2.

### The last window

`eframe::App::on_exit` calls `finish_exit`:

1. `begin_closing` again, and take whatever is still queued.
2. `shutdown_all`: stop `llama-server`, join the supervisor, drop the
   runtime lock.
3. `drop` the `Primary`: stop the channel thread, delete `instance.json`,
   delete the socket, drop the instance lock.
4. For each drained `OpenWindow`, `relaunch_for` starts this executable
   again with that folder as the argument. The new process takes the lock,
   or forwards if another launch already did.

The lock is released only after the server has stopped. A launch during
step 2 hears `CLOSING` and waits, so it cannot start a second
`llama-server`. `grace` is 3 seconds and `CLOSING_WAIT` is 10, so a server
that dies on `SIGTERM` or `SIGKILL` finishes inside the wait. A supervisor
thread that never returns is `Refusal::StillClosing` for the waiter. This
process does not kill that waiter and does not start a second server.

## 4. AccessKit and screen readers

`Cargo.toml` enables eframe's `accesskit` feature. `Cargo.lock` already has
`accesskit` 0.16.3, `accesskit_winit` 0.22.4, `accesskit_unix`, and
`accesskit_windows`. Nothing new is added for screen readers.

egui builds one accessibility tree per viewport pass, from the widgets drawn
in that pass (`Context::enable_accesskit` is a flag on the shared context).
The OS adapter is separate. In eframe 0.29.1's glow backend,
`init_accesskit` runs only for `ViewportId::ROOT`, when the root window is
created. A child viewport's `egui_winit::State` is constructed with no
adapter. `handle_platform_output` updates AccessKit only when that adapter
is present, so a child window's tree is discarded.

What a screen reader sees:

| Window | Tree |
|---|---|
| Root viewport | Yes, once a screen reader asks. `InitialTreeRequested` calls `enable_accesskit` on the shared context. |
| Child commander window | No adapter, so Orca, NVDA, and Narrator do not get that window's tree. |
| Quick Look viewport | Same as a child: drawn with `show_viewport_immediate`, no adapter. |
| Delete and other modals | Drawn in the root, so they are in the one tree that exists. |

`AccessibilityDeactivated` calls `disable_accesskit` on the whole context.
A screen reader leaving the root window turns tree generation off for every
viewport, not only the root.

The headless helper `ui_kit::heard` calls `enable_accesskit` and reads
`platform_output.accesskit_update` from one `Context::run`. Those tests
check names and roles. They do not open a second OS window and they do not
show that a child viewport has an adapter.

The README already says that, with screen-reader support on, other programs
in the same desktop session can see paths and preview text (AT-SPI on Linux,
UI Automation on Windows). That exposure is the root window's tree. A child
window's file list is on screen and is not in that tree.

Dialogs stay in the root so the destructive confirm (delete) remains in the
tree a screen reader can reach. The child shows `handoff_notice` ("메인 창에서
확인하세요" / "Confirm in the main window"). That notice is drawn in the
child, so it is not in the root tree either. Keyboard focus moving to the
root, which already happens, is what puts the reader on the dialog.

Giving each OS window its own adapter means calling `init_accesskit` from
eframe when the child window is created. The app cannot reach that
`egui_winit::State`. It is inside eframe's glow viewport. This design does
not fork eframe and does not bump it. Open question 1.

## 5. eframe 0.29.1 and egui 0.29.1

`Cargo.lock`: `eframe` 0.29.1, `egui` 0.29.1, `egui-winit` 0.29.1, `winit`
0.30.13. The native backend in this app is glow (`Cargo.toml` features
`default_fonts`, `glow`, `accesskit`). The web backend does not create real
viewports. This app is native only.

egui offers two ways to open a window (`egui::viewport` in 0.29.1):

| | Immediate | Deferred |
|---|---|---|
| API | `Context::show_viewport_immediate` | `Context::show_viewport_deferred` |
| Callback | `FnMut`, run now, on the thread that called it | `Fn + Send + Sync + 'static`, run later by eframe |
| State | May borrow `AiCommanderApp` | The state has to live in `Arc<Mutex<…>>` or a channel |
| Repaint | A child repaint is turned into a parent repaint | The child repaints on its own |

`AiCommanderApp` owns `TtyManager`, the preview, and the search UI, and the
viewport callback uses `&mut self`. That is not `Send`. Deferred viewports
would wrap the whole app in `Arc<Mutex<…>>` and would re-enter that mutex
from the parent's frame and the child's frame. This design keeps immediate
viewports.

eframe's glow `run_ui_and_paint` treats a non-root viewport with no deferred
callback as immediate. It does not run that window's UI. It schedules a
repaint of the parent window. The parent pass calls
`show_viewport_immediate`, and the immediate renderer runs `Context::run`
for the child and swaps that child's GL surface. One GL context is current
on one surface at a time. The child callback has to run on the main thread.
eframe logs an error if it does not.

Cost: every root frame runs every open child. N windows do N UI passes.
egui's module docs state that, and they also contain a sentence on
`show_viewport_immediate` that says the opposite ("the child viewport will
not be repainted when the parent is"). The glow code matches the module
docs, not that sentence. A file manager can live with the extra passes.
An animation in one window repaints the others too, because the child wake
wakes the root.

`Context::embed_viewports` defaults to true. eframe sets it false on a
platform that can open windows. Tests that call `ctx.run` on a fresh
`Context` therefore run child callbacks as `ViewportClass::Embedded`, inside
the parent, with no OS window. That is how `dialog_handoff_tests` and
`instance_tests` in `src/app.rs` drive two windows. `ViewportClass::Embedded`
means the callback must draw an `egui::Window` or the UI is stacked in the
parent. The production callback does not check the class. Under
`embed_viewports` the child chrome is drawn in the root pass. That is
acceptable for tests and wrong for a real session. Shipping builds keep
eframe's `false`.

Other limits that bind this app:

- The root close ends the process unless `CancelClose` is sent in that pass.
- `ViewportCommand::Focus` is a request. On X11 it usually works, after the
  Windows client has called `AllowSetForegroundWindow`. On Wayland, winit
  0.30 has no activation token from the second process, so the new window
  can open behind the current one.
- `OuterPosition` during root handover has the same Wayland limit.
- A minimized root may not be asked to paint. Child windows then stop
  updating until the root paints again. This is why the root is swapped
  rather than hidden.
- Widget ids inside a child currently use the `Vec` index
  (`top_bar_win_{win_idx}` in `render_secondary_windows`). The viewport id
  uses `window_id`. After a close or a root handover, egui's scroll and
  focus memory can follow the index onto a different window. Follow-up PR 1
  keys those ids by `window_id`. The root's own ids (`main_top_panel`, and
  so on) stay on the root viewport, so after a handover the new root
  contents inherit the old root's scroll memory. PR 1 scopes the root chrome
  by the `window_id` now at index 0.

## 6. Risks

- **N UI passes.** Immediate viewports repaint together. Many windows on a
  large folder make the root frame slower. Accepted for this design.
- **Minimized root.** Child windows stall until the root paints. Hiding the
  root is not the mitigation.
- **Wayland focus and position.** A second launch can open a window that
  does not come forward. Root handover can keep the old position. Open
  question 2.
- **One GL context.** A viewport created off the main thread does not paint.
  All current callbacks run on the UI thread.
- **Widget ids follow the index.** Scroll and focus can jump when windows
  are reordered. PR 1.
- **One `latest` search per folder.** The second window cancels the first
  window's model read. PR 2.
- **Quick Look cursor.** Keys in the preview move window 0. PR 3.
- **Shared settings UI.** It opens on the root without raising it. PR 4.
- **AI result after close.** The server keeps the request. The UI must drop
  a late result. PR 5. Killing the server would cancel every window.
- **Role swap.** Two windows that need two roles wait up to 10 seconds and
  then reload the model. That is the cost of one server.
- **Quit blocks the UI thread.** `on_exit` joins the supervisor and waits out
  `grace` (3 seconds) if the server ignores `SIGTERM`. The instance lock is
  held until that ends.
- **`channel_error`.** If the socket or the info file cannot be created, the
  process is still primary and a second launch reports "does not answer".
  Today that cause is an `eprintln` in `main`. A root-owned `state/` (a
  previous `sudo` run) is the known case. Fixing the message is a separate
  small change and is not required to explain this design.
- **Emergency mode has no lock.** Two such processes can both save
  `config.json`. The last rename wins. Open question 3.
- **Screen readers and child windows.** A child window is not an accessible
  window on eframe 0.29.1. The delete dialog is kept on the root so it stays
  reachable. Open question 1.
- **AccessKit exposure.** The root tree includes paths and preview text, as
  the README states. Child windows do not add a second tree until an eframe
  change creates their adapters.

## 7. Test plan

These already exist and should stay green. They do not need a new run for
this document.

| Test | What it locks |
|---|---|
| `src/instance.rs` unit tests | Protocol, token, version, absolute path, line limit, permissions `0600`/`0700`, stale socket, closing, privilege, a full listen queue, a client that dribbles bytes. |
| `tests/instance_process.rs` | Run one at a time (`ONE_AT_A_TIME`). Second launch forwards a folder and exits. Eight launches at once: one primary, seven forwarded, every folder received. Crash with a live child: the next launch is primary and the child does not hold the lock. A holder that never answers is reported. A launch during close waits and then becomes primary. |
| `src/tabs_windows.rs` | Closing the root hands it to the next open window. The last window returns `Closed::LastWindow` and is left in the `Vec` for the app to exit. |
| `src/app.rs` `instance_tests` | A request queued at the moment of close opens a window instead of exiting. A request that arrives after `begin_closing` in `finish_exit` relaunches the exe with that folder, and the lock is already free. Finder folders use `open_asked`. |
| `src/app.rs` `dialog_handoff_tests` | Embedded viewports (`Context` default). A dialog from window 2 focuses the root, Esc cancels, focus returns, and a root that never focuses cancels after the timeout. |

Follow-up PRs add the tests below. They stay on `Context::run` with
`embed_viewports` left at its default, so they do not open OS windows.
`tests/instance_process.rs` stays the only place that spawns processes, and
it stays serial.

| Follow-up | Test |
|---|---|
| PR 1 | Open three windows, close the root, and check that the surviving window's pane scroll id contains its `window_id` and not the old index. |
| PR 2 | Two tabs, one engine, two `search` calls. The first id is still read by the model after the second is issued. A third call with the first tab's id replaced does skip the model. |
| PR 3 | `pending_cursor_delta` moves the window in `last_active`, and leaves window 0 alone when `last_active` is the other one. |
| PR 4 | Opening AI settings from the child sends `Focus` for the root id, the same shape as `a_dialog_opened_in_a_second_window_brings_the_main_window_forward`. |
| PR 5 | A fake in-flight request whose window id was closed does not change `status_text`. `shutdown_all` is not called. The supervisor's `in_flight` count is unchanged by the close. |

On a machine, once, not in CI: Linux (X11 and a Wayland session) and Windows.
Launch twice with a folder argument. The second process exits and one new
window shows that folder. Close the root while another window is open: the
app stays, one OS window remains. Close the last window: `llama-server`
exits, then a third launch becomes the main process. A screen reader on the
root reads the delete dialog. The same reader does not see the child
window's file list. That last check is the AccessKit limit, not a failure
of the launch.

Windows DACL and `GetNamedPipeServerProcessId` are compiled here and checked
on a Windows machine. The unit tests that need a pipe do not run on Linux.

## 8. Follow-up PRs

Each one is a behavior change on top of this design. None of them adds a
crate or edits `Cargo.lock`. None of them replaces `instance::start` or
switches to deferred viewports.

| PR | Suggested message | Change |
|---|---|---|
| 1 | `fix(ui): key window chrome by window id` | Panel, scroll, and focus ids in `render_secondary_windows` and the root chrome use `window_id`. |
| 2 | `fix(search): let two windows search one folder` | `Engine`'s single `latest` stops covering every tab. One engine per folder stays. A tab cancels only its own id. |
| 3 | `fix(preview): move the cursor in the window that opened Quick Look` | `pending_cursor_delta` uses `last_active` instead of index 0. |
| 4 | `fix(app): raise the root for shared settings windows` | AI settings, the theme editor, and the organize window use `DialogHandoff` when opened from a child. |
| 5 | `fix(ai): drop a result for a window that has closed` | Remember the window id on the UI side of a request. Ignore the result when that window is gone. Do not call `stop_all` or `shutdown_all`. |

Work that is explicitly not a PR until an open question is answered:

- An eframe bump or a patch so child viewports call `init_accesskit`.
- A Wayland activation token passed from the second process.
- A terminal dock per window.
- Blocking `config.save` in emergency mode.

## 9. Open questions

1. **Child-window screen readers.** eframe 0.29.1's glow backend calls
   `init_accesskit` only for the root. Fixing it is an eframe change, not a
   new crate (`accesskit_winit` is already in the lock through eframe). Until
   that change, child windows and Quick Look are not exposed to Orca, NVDA,
   or Narrator. The delete dialog stays on the root so it is exposed. Is
   that limit accepted on 0.29.1?

2. **Wayland.** winit 0.30.13 does not apply `OuterPosition` reliably, and
   the second process does not hand the main process an xdg-activation
   token. A new window can open without coming forward, and a root handover
   can keep the old position. No Wayland crate is proposed. Is that limit
   accepted? A crate added later has to be named with its licence and its
   size before it is depended on.

3. **Emergency mode and `config.json`.** If the lock cannot be taken, two
   processes can run and both can save. The last rename wins. The local AI
   stays off in that mode, so this does not start two runtimes. Should
   emergency mode also refuse `config.save`?

4. **Cancelling one window's model call.** The design drops a late UI result
   and leaves the HTTP call running until the server finishes or the role
   swaps. `ureq` 2 has no cancel token. Cancelling by killing `llama-server`
   would cancel every window. Is dropping the result enough?

5. **One terminal dock.** `TtyManager` is one, drawn on the root. A child
   window can retarget the active session. A dock inside every window is
   more PTY processes and is not part of the follow-up list. Is one dock the
   right call?

No question on this list is resolved by adding a crate. The channel, the
lock, the viewports, and AccessKit for the root window are already in the
dependency set.
