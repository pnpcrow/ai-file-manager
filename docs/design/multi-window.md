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

`InstanceInfo` carries protocol `v` (`PROTOCOL` is 1 in the tree today),
pid, start time, exe path, a new 32-byte token (`getrandom`, hex), the
endpoint, and `privilege`. Follow-up PR 6 sets `PROTOCOL` to 2. Section 1.4
says why a new field on version 1 is not enough.

Each message is one JSON line, at most `MAX_LINE` (64 KiB). The request is
`Command::OpenWindow { dir, args }` or `Command::Ping`. The answer is
`Reply` (`ok`, optional `error`, `v`). A bad token, a bad version, a line
that is too long, or a folder that is not absolute is refused
(`parse_request`). The token compare does not stop at the first different
byte (`same_token`).

The server thread is `instance-channel`. An accepted `OpenWindow` is sent on
an `mpsc` channel and then answered with `Reply::ok` (`Serve::answer`,
`src/instance.rs`). `Primary::set_waker` runs
`egui::Context::request_repaint` so the UI thread wakes.
`AiCommanderApp::poll_instance` drains the channel each frame. A `Ping` is
answered and not queued.

Delivery is at-most-once. The client exits when it sees `ok`. The command
lives only in that `mpsc` queue until `poll_instance` or `begin_closing`
takes it. If the primary dies after the reply and before that take, the
queue dies with it. The next primary does not read it, and the client does
not send it again. A clean exit is the exception already in `finish_exit`:
`begin_closing` drains the queue and `relaunch_for` starts the app for those
folders. A crash skips `on_exit`, so those folders are not relaunched. This
design does not add a journal or a retry. The user starts the app again.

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
3. `$TMPDIR/ai-file-manager-<euid>/instance-<tag>.sock`.

`socket_path_in` walks that list and uses the first path that fits in
`MAX_SOCKET_PATH` (100 bytes) and whose directory passes `private_dir`. The
temp directory is not only for a long path. It is also the next try when
`private_dir` fails on an earlier directory (not a private folder, a
symlink, or owned by someone else). Another user can create
`$TMPDIR/ai-file-manager-<our euid>` first, owned by them. `private_dir`
then refuses it (`meta.uid() != euid()`, and a symlink is refused too). If
every candidate fails, `listen` fails, `Primary.channel_error` is set, and
a second launch reports `NotAnswering`. That is a denial of the channel.
The code does not follow the other user's directory, so they do not get the
socket.

The directory that is used is created `0700` and tightened to `0700` if it
was looser. The socket itself is `0600`. On accept, `peer_uid` must report
this process's euid. On Linux that read is `SO_PEERCRED` via `getsockopt`.
The other Unix branch of the same function uses `getpeereid`. Any other uid
is dropped with no answer.

The endpoint stored in `instance.json` is `path.display().to_string()`
(`imp::listen` in `src/instance.rs`). `display` replaces bytes that are not
UTF-8 with U+FFFD. The client connects to that string, not to the path that
was bound. A data folder that is not UTF-8, with no usable
`XDG_RUNTIME_DIR`, makes the primary listen on the real socket and the
second launch wait out `FORWARD_WAIT` and return `NotAnswering` while the
primary is alive. Follow-up PR 6 stores a Unix socket path as hex of
`std::os::unix::ffi::OsStrExt::as_bytes` and connects with
`OsStrExt::from_bytes`. Both are safe. `OsStr::from_encoded_bytes` is not
in std (the only decode is the unsafe `from_encoded_bytes_unchecked`, and
its docs forbid bytes that came from a file or from the network). A UTF-8
path can stay in the `endpoint` string. This encoding is Unix-only. Windows
pipe names are ASCII (`instance.rs` 1121-1125: a fixed prefix, the hex
`folder_tag`, and `random_hex`), so `display` does not change them and the
endpoint string stays as it is.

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

`forward_once` maps `PermissionDenied` while reading `instance.json` to
`Refusal::OtherPrivileges` and stops. On Unix that read fails when another
user, or a mode of `000`, owns the file. The unit test
`an_unreadable_instance_file_is_another_users` locks that in, and it stays.

On Windows the same `ErrorKind` is also what a delete-pending file returns.
The primary deletes `instance.json` with `remove_file` before it listens
(`Primary::open`, `src/instance.rs` 481) and again in `Drop` (594). A
reader that still has the file open, or a launch that opens it in that
gap, gets `ERROR_ACCESS_DENIED`. The rename inside `write_private` is not
what marks the file delete-pending. Treating the error as
`OtherPrivileges` ends the launch at once, inside the window where this
design already retries a missing file and a `BAD_TOKEN`. That is the wrong
result for this user. Follow-up PR 6: on Windows, `PermissionDenied` for
`instance.json` is `Attempt::Again` for the whole `FORWARD_WAIT`, then
`NotAnswering` if it never becomes readable. `OtherPrivileges` on Windows
stays the `privilege` field (`elevated` against `standard`) once the file
is read. It is not inferred from `PermissionDenied` alone.

A pipe whose server pid does not match is a different error. `exchange`
returns `PermissionDenied` (`src/instance.rs` 1186-1191) and `forward_once`
turns every exchange error into `Attempt::Again` (301-304). After
`FORWARD_WAIT` that is `NotAnswering`, not `OtherPrivileges`. PR 6 leaves
that path as it is.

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

`request_line` builds the JSON with `serde_json::to_value(cmd).unwrap_or_default()`
(`src/instance.rs`). `serde_json` refuses a `PathBuf` that is not UTF-8, the
`Err` becomes JSON `null`, and `parse_request` sees no `"v"` field, so it
answers `BAD_VERSION` ("other protocol version"). The reply's `v` is still
this build's `PROTOCOL`, so the client reports
`Refusal::Rejected("other protocol version")`, not
`Refusal::OtherVersion`. A folder whose name is the byte string
`b"/tmp/caf\xe9"` is refused that way in under a second.

Follow-up PR 6 bumps `PROTOCOL` from 1 to 2 and sends a lossless path.
`OsStr::from_encoded_bytes` does not exist in std. On 1.88 and on 1.99 the
call is `E0599`. The only decode in std is the unsafe
`from_encoded_bytes_unchecked`, and the std docs forbid using it on bytes
that arrived over the network or from a file. On Windows, feeding arbitrary
hex to that function is undefined behavior, so `BAD_PATH` could not be
implemented on top of it. The encoding below uses only safe `OsStr` traits.
The `hex` crate already in `Cargo.toml` encodes the bytes. No new crate.

- A path whose bytes are Unicode stays in `dir`.
- Any other path omits `dir` and sets `dir_hex`.
- Unix: `dir_hex` is the hex of `OsStrExt::as_bytes`
  (`std::os::unix::ffi`). `parse_request` rebuilds it with
  `OsStrExt::from_bytes`. Any byte string that `hex` 0.4.3 decodes is a
  path, including an odd number of bytes.
- Windows: `dir_hex` is the hex of `OsStrExt::encode_wide`
  (`std::os::windows::ffi`), each `u16` stored little-endian. `parse_request`
  rebuilds it with `OsStringExt::from_wide`. After a successful decode, an
  odd byte count is `BAD_PATH` (a `u16` was split). That even-byte rule is
  Windows only. `from_wide` accepts the unpaired surrogates a Windows path
  can hold. It does not invoke undefined behavior.
- On both platforms, `hex::decode` of an odd number of hex digits returns
  `hex::FromHexError::OddLength` (hex 0.4.3). That error, and any other
  decode error, is `BAD_PATH`. It is not a path with a missing nibble.
- The two sides of one launch are the same operating system, so one field
  carries either encoding. A Linux process does not send `dir_hex` to a
  Windows pipe.
- The absolute-path check runs on the decoded path.
- `to_value` is not replaced with `null`. If the line still cannot be built,
  the launch stops locally with a path error. It does not tell the user the
  other process speaks another protocol.
- A line the server cannot decode as a path is `BAD_PATH` ("the folder path
  could not be read"), with `v` still this build's `PROTOCOL`. It is not
  `BAD_VERSION`.

`PROTOCOL` becomes 2 so an old primary cannot ignore `dir_hex`. A v=1
`Command` has no `dir_hex` field (`src/instance.rs` 52-65). An old primary
would skip the unknown field, see `dir: None`, and open the last window's
folder with `ok`. The launch would exit believing the folder was opened.

A v=1 client does not get that far against a v=2 primary. It reads
`instance.json` and `forward_once` returns `Refusal::OtherVersion` at once
(`src/instance.rs` 283-286), before it sends a line. A v=2 client does the
same when the file still says `"v": 1`. Neither side opens a window.

`parse_request` answering `BAD_VERSION` is the race: the file's `v` matched
this process when it was read, and the line's `v` does not, because the
file was replaced between the read and the exchange. That is not the
steady meeting of a v=1 client and a v=2 primary.

PR 6 also stops hard-coding the number 2 as "the other version". After the
bump, 2 is the current protocol, so these would assert the wrong outcome:

- `another_protocol_version_is_reported_at_once` writes `"v":2` and expects
  `OtherVersion { theirs: 2 }` (`src/instance.rs` 1390-1400).
- `a_reply_in_another_version_is_reported` feeds a reply `"v":2` and expects
  the same (`src/instance.rs` 1772-1781).
- `requests_are_checked` uses `"v":1` as success and `"v":2` as
  `BAD_VERSION` (`src/instance.rs` 1272-1303).
- The module note shows the example lines with `"v":1` (`src/instance.rs`
  18-20).

Those tests use `PROTOCOL` for this build and `PROTOCOL + 1` for the other
one. The example in the module note shows version 2, or names `PROTOCOL`
instead of a fixed digit.

Rejecting a non-UTF-8 folder outright would also be honest, and Linux file
names do not have to be UTF-8, so the wire format keeps the bytes. The clear
error is only for hex that does not decode, and on Windows for a byte length
that is not a whole number of `u16`s.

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

`Start::Unlocked` is every `Err` from `try_lock_path`, not only a failure to
open the file. Opening fails when there is no data folder, the lock path is
a directory, or the mode is `000` (`cannot_open`). Locking itself fails the
same way: `flock` or `LockFileEx` returns an error other than "busy"
(`src/llm/lock.rs`, the `Err` arm that formats `Cannot lock`). NFS
`ENOLCK` is that case. The launch does not wait and does not become a
second main process. It enters emergency mode.

The app still opens. `turn_off_local_ai` makes `default_layout` return
`None` for the rest of the process, so this process does not start
`llama-server` and does not install. The banner is the top panel
`emergency_banner` in `AiCommanderApp::frame`.

Nothing stops the next launch. Each one also fails the lock and also stays
up, so emergency processes pile up for as long as the volume returns
`ENOLCK` or the file stays unopenable.

Those processes share the data folder without the instance lock:

- `config.json` saves stay allowed. There is one writer only while the
  instance lock is held. In emergency mode each process can `save`, and
  the last rename wins. That can replace theme, routes, and other
  settings another emergency process just wrote. This design does not
  block `AppConfig::save` in that mode. The local AI stays off, so the
  clash does not start a second `llama-server`.
- Search still opens an index. `ContentSearch` uses `NoModels` when there
  is no layout, and `Engine` still calls `FolderIndex::open`. The full-text
  index takes Tantivy's writer lock. A second process retries in
  `Worker::open` (`src/search/engine.rs`) for 30 seconds and then returns
  the error. The file list next to it, `files.json` (`STATE_FILE` in
  `src/search/index.rs`), is read in `FolderIndex::open` and written in
  `commit` with no OS lock of its own. This design does not add one.
  Emergency mode stays "the window opens and the local AI stays off". It
  does not make a second process a safe writer of the index.

## 2. What each window owns

`CommanderWindow` (`src/tabs_windows.rs`) is the per-window data: two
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
| Terminal dock | one `TtyManager` per window, keyed by `window_id`. The root's dock is `tty_mgr`. Every other open window keeps its dock in `child_terminals` | A terminal opened in a window starts in that window's active folder, or in the folder that was clicked. Input, output, focus, and dock height stay on that window. Closing the window drops its dock and reaps its shells. Dock position (bottom, top, floating, hidden) stays one layout setting. |
| Dialogs | `modal` and the installer dialog | Drawn in the root viewport. A dialog opened from another window uses `DialogHandoff`. |
| AI settings | one window | Drawn in the root frame. Opening from a child raises the root (PR 4). It does not choose a folder and it does not move files. |
| Theme editor | one window, opener recorded when it is opened | Drawn in the root frame. "Use selected font" (`theme.rs` 504) reads the selection of the window that opened it, not `selected_entry(0)` (`app.rs` 4049). |
| Organize, rename, conflict scan, image names | one window. The opener is stored when `open_modal` becomes true, and `(window_id, folder)` is pinned when a plan or a scan is made | Drawn in the root frame. Opens that only set `open_modal` (conflict tab, model hub, a copy/move conflict, `render_window` at 1352) still record the opener, so a later scan is not the root. `generate_organize_plan`, `generate_rename_plan`, `scan_folder_for_conflicts`, and `drive_image_names` use that pair. If the window is gone, or the active folder is no longer that folder, those results are dropped. Copy and move conflicts (`app.rs` 479) already carry their own paths and are not pinned. |
| Status line | `status_text` | One string, shown from each window's bottom bar. |
| Legacy key prompt | `legacy_key_prompt_open` | One prompt, drawn in the root frame. |
| Instance lock and channel | `instance: Option<Primary>` | None in emergency mode and in tests. |

Each window has its own terminal dock. The root's dock is `tty_mgr`, created
with the window. `open_window` creates the new window's dock on that
window's folder. A menu, a toolbar toggle, a shell command, and "open
terminal here" all use the window they were clicked in. The dock is drawn
in that window's viewport, and its widget ids include `window_id`.

Height is per window. The root still reads and writes
`config.layout.tty_height`, so one window behaves as before, and the theme
editor's height still applies to the root and to a window opened afterwards.
A child keeps the height it was given. Resizing it does not change the
root. Dock position stays the one layout value: Explorer has no dock, and
the position is the existing preference, not a per-window session.

Closing a child drops its dock. On Unix that signals the shell's process
group once, before the leader is waited for, and only processes still in
that group. A process that called `setsid` and left the group is not
signalled, and the old pgid is not signalled again after the group is
empty. The wait runs off the UI thread. If the app is killed outright,
`PR_SET_PDEATHSIG` ends the shell only; the group is reaped on a normal
Drop or window close, not on that path. On Windows the shell is started
suspended and placed in its own job with `KILL_ON_JOB_CLOSE`, so
descendants that stay in the job end when the handle closes, including
after the shell itself has exited. A process that broke away from the job
is not included. If the shell cannot be placed in a job, the fallback is
`taskkill /T` on a background thread. Another window's dock is not
signalled. On root handover the promoted window's dock replaces `tty_mgr`
and its height becomes `tty_height`. The closed root's shells are reaped
then.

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

`Engine::search` (`src/search/engine.rs`) stores the latest search id of each
tab. A tab replaces only its own id. An older id of that tab is not read by
the model, and the answer already sent is sent again with `reading` cleared.
Another tab's search waits: its model read is not skipped, and its result is
not replaced. The index stays shared. The single runtime still runs one model
read at a time, because there is one server.

Those engines do not block each other. `ContentSearch` holds them in a `Vec`
(`src/search_ui.rs`, the `engines` field around line 118, and
`ContentSearch::engine` around line 183, which opens another folder without
waiting on one that is already running). Inside one worker, a question
vector and a file vector are not embedded while that worker's own read is
in flight. The worker does not know about another worker's read. Engine B's
embed asks the supervisor for the embed role. The supervisor lets engine A's
in-flight requests finish for at most `swap_wait` (120 seconds) and then
stops the server. A's question read is allowed `READER_ANSWER` (15 seconds),
which fits inside that wait. A read held longer than `swap_wait` can still
be cut. Taking turns belongs in the supervisor, which is the one place that
sees every request, not in one `Worker`.

### AI requests

`for_layout` returns one `Arc<RuntimeSupervisor>` per data folder for this
process (`src/llm/supervisor.rs`). The comment on that function says every
window shares it.

The supervisor thread runs one `llama-server`. A request asks
`endpoint` / `endpoint_within` for a role. That queues `Cmd::Ensure`. If the
running server is another role, `wait_for_requests` lets `in_flight` reach
zero, at most `swap_wait` (120 seconds), then `child::stop` and a new start.
`closing` or "unload now" ends that wait immediately.

Windows do not get a private queue and do not get a private server. Two
windows that need two roles take turns on the one server. The 120 second
`swap_wait` is the bound.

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

AI settings and the theme editor are one each, drawn in the root frame.
`render_secondary_windows` runs at the end of `frame`, and an immediate
child runs there, inside the root's `update`, before eframe paints the root.
`ai_settings.render` and `theme_editor.render_window` have already run for
this frame, so a flag set by the child shows on the next root frame.
Follow-up PR 4 raises the root for those two (`DialogHandoff`, cancel if
the root never comes forward within `HANDOFF_FOCUS_TIMEOUT`, 3 seconds).
They do not move files. Focus is enough for the settings window.

The theme editor is the exception inside that pair. It is drawn in the root
frame, and it does not move files, but "Use selected font" (`theme.rs`
around 504, `font_use_selected`) reads `theme_editor.selected_file`.
`frame` assigns that from `selected_entry(0)` every pass (`app.rs` 4049),
so a child that opened the editor still offers the root window's selection.
PR 4 stores the opener at every production site that sets
`theme_editor.open = true`. All six are in `render_top_menu_and_toolbar`,
which already has `win_idx`. Checked against `src/app.rs`:

| Line | What the user clicked | Tab |
|---|---|---|
| 1207 | Menu "Customize Menu Bar & Toolbar..." | 2 |
| 1438 | The same customize item in the other menu copy | 2 |
| 1453 | Menu "Theme & Layout Studio..." | 0 |
| 1561 | Title-bar button for menu and toolbar editing | 2 |
| 1688 | Explorer button "Theme & Layout" | 0 |
| 1705 | Explorer button "Customize UI" | 2 |

Assignments in tests (`app.rs` 4717 and 5211) set the flag with no window.
They are not openers. Each frame, `selected_file` is that window's
selection. If that window is gone, `selected_file` is `None`. Reopening
from another window replaces the opener. It does not keep serving the
previous window's file.

The organize and rename window is drawn in that same root frame, and focus
does not fix its data. The toolbar (`ToolbarActionKind::AiOrganize` and
`AiRename` in `src/app.rs`) builds the first plan from `win_idx`, so a child
can open it on the child's folder. Every later frame, `frame` calls
`Needle3Engine::render_window` with `active_dir_0` and `windows[0]`'s
entries (`app.rs` 3927 and 4028-4043). `render_organize_tab`
(`src/ai_needle3.rs`, from `render_window`) rebuilds the plan from those
arguments: a template click and "현재 폴더 분석 및 분류 계획 생성" call
`generate_organize_plan(current_dir, entries)`. `execute_organize_plan`
then `move_path`s `source_path` to `target_path` (around `ai_needle3.rs`
643). Rename apply does the same with its own pairs (around 969). The
conflict tab's "현재 폴더 내 중복/유사 충돌 파일 스캔" calls
`scan_folder_for_conflicts(entries)` (`ai_needle3.rs` 2058, the function
at 1258) with those same entries. `drive_image_names` (`ai_needle3.rs`
1346) does too, and when image-name answers arrive it calls
`generate_rename_plan(entries)` (796). After a scan or a regenerate, those
paths are the root window's files, including when the user opened the
window from a child. `apply_conflict_resolutions` (1158-1190) then applies
`OverwriteWithSource` with `copy_path_recursive` when the item is not a
move. That copy has no undo.

The opener is recorded when the window opens, before any plan exists.
`AiOrganize` (766) and `AiRename` (776) already build a plan in the same
arm. `AiConflict` (779-781), `AiModelHub` (782-785), and a copy or move
that found a clash (480) set only `open_modal`. The menu at 1316 and the
sidebar at 2045 are the same `AiConflict` arm: both call
`execute_toolbar_action` with that window's `win_idx`. `render_window`
also sets `open_modal` when `pending_conflicts` is already non-empty
(`ai_needle3.rs` 1352) and has no `win_idx` of its own. At every site
that sets `open_modal` true (766, 776, 780, 784, 480), store `win_idx` as
the opener; reopening from another window replaces the opener and clears
the previous pair's results. The value kept is
`windows[win_idx].window_id`, because the `Vec` index changes when the
root is handed over. Line 1352 keeps the opener already stored. It does
not substitute `windows[0]`. A scan at 2058 with no opener does not run.

PR 4 then stores the pair when any of the four run, using that opener:
`window_id`, and the folder they were built from (the active tab's
`current_dir` at that click). `generate_organize_plan`,
`generate_rename_plan`, `scan_folder_for_conflicts`, and
`drive_image_names` all take the pinned folder's entries, not
`render_window`'s live argument when that argument is the root. Apply
`move_path`s or `copy_path_recursive`s only paths from that pair. A late
image-name result whose pair no longer matches is dropped, and it does
not call `generate_rename_plan` on the new entries.

The folder hint (`ai_needle3.rs` 1377) and `render_image_names_bar`
(1839, the `images_to_name` count) are display-only and use the same
pinned folder and entries. They do not show `active_dir_0`.

The undo stacks carry their own paths. `undo_last_organize` (661) and
`undo_last_rename` (987) pop pairs that apply pushed. Breaking the pin
does not clear those stacks.

Conflicts raised while copying or moving are not in that set.
`perform_copy_or_move` builds each one with `analyze_conflict(&src, &dst)`
(`app.rs` 464-479) and stores those paths on the item. They already name
the files of that operation, from whichever window ran it. They need no
pin. `ConflictItemAnalysis` (`ai_needle3.rs` 284-299) does not say which
path created the item, and a scan item can have `is_move_op == false`,
the same as a copy. `scan_folder_for_conflicts` begins with
`pending_conflicts.clear()` (1259), which would wipe copy and move items
along with the previous scan. PR 4 marks each item `Scan` or `CopyMove`,
or keeps the two in separate lists. The clear at 1259, and the clear when
the pin breaks, remove `Scan` items only. Copy and move items stay.

Passing the window's live active folder on every later frame is not enough.
The same window has two panes. Switching the active pane, or another tab
in the same pane, makes `active_dir` a different folder. A regenerate that
followed the new pane would retarget the plan, and apply would move files
there. If the open pair no longer matches an open window whose active
folder is still that path, the plan is cleared, `cancel_organize_classify`
and `cancel_image_names` run, the proposals stay empty, and a scan's
`pending_conflicts` that are tagged `Scan` are cleared with them. Items
tagged `CopyMove` stay, which the untagged `clear()` at 1259 does not do
today.
The organize window stays up so the user can generate or scan again. A new
generate or scan pins the new pair. It does not rewrite the old plan onto
the new folder. Closing
the owner window does the same clear and also sets `open_modal` false.
The plan is never filled from `active_dir_0` unless that window is the
owner and its active folder is the pinned one.

Raising the root still happens, so the user can see the window. Focus is
not the source of the folder.

PR 3 is the same class of mistake for Quick Look only: `pending_cursor_delta`
moves `windows[0]`. It stores the preview's opener id and does not change
the organize plan.

Modals already use `hand_dialog_to_main` and `follow_dialog_handoff`.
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
lock and the runtime stay. The closed window's terminal dock is dropped
with it, and that window's shells are reaped. Another window's dock stays.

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

`close_root` runs at the start of `frame`, before
`render_secondary_windows`. A child's `close_requested` is read only inside
its `show_viewport_immediate` callback (`app.rs` around 3741). The cleanup
that drops `open == false` windows (`app.rs` 3777-3784) never touches index
0. So when the root and the window that would be promoted close in the same
frame, the handover runs first, that window becomes index 0, and its
callback is not run. Its close is discarded and its contents stay as the
new root. A later sibling is still visited and can still close.

That loss is not the intended result. The user closed both windows. PR 1
marks those children closed before `close_window(0)`. The read is

`ctx.input(|i| i.raw.viewports.get(&id).map(|v| v.close_requested()))`

for each secondary viewport id. `ctx.input_for(child)` is the previous
pass's input, so a `Close` from this frame is not in it. eframe copies
every viewport's current info into the root pass's `RawInput.viewports`
before `App::update`, which is why the raw map has this frame's close.
`close_window` already skips a closed window while choosing the new root.
If none remain open, the result is `LastWindow` and the app exits. A child
that stays secondary still records its close in the callback, as today.

The root is not hidden with `ViewportCommand::Visible(false)`. A hidden root
can stop being painted, and an immediate child is painted only from the
parent's frame (section 5).

On Wayland, `OuterPosition` is often ignored by winit 0.30. The handover
still swaps the contents. The root window may stay where it was. A second
launch's `ViewportCommand::Focus` can also fail. This design forwards an
`XDG_ACTIVATION_TOKEN` after checking it, but eframe 0.29 does not expose
`xdg-activation-v1` on winit's Wayland connection, and this build does not
add a Wayland crate or patch `vendor/`. The window still opens, and
`ViewportCommand::Focus` is the raise this stack can do.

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
| Child commander window | The vendored glow patch attaches an adapter before the first show. |
| Quick Look viewport | Same path. `show_viewport_immediate` creates a child window, and that patch attaches the adapter. |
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
UI Automation on Windows). With the vendored patch, a child window's file
list is in that window's own tree, not only on screen.

Dialogs stay in the root so the destructive confirm (delete) remains in the
tree a screen reader can reach. The child shows `handoff_notice` ("메인 창에서
확인하세요" / "Confirm in the main window"). That notice is drawn in the
child, so it is in the child tree, not the root tree. The dialog itself
stays on the root. Keyboard focus moving to the root, which already happens,
is what puts the reader on the dialog.

This includes the copy and move name-conflict dialog. A clash found in a
secondary window is queued on the main window, and the secondary window
shows `handoff_notice`. The conflict dialog is not drawn in the secondary
window. That split is the intended behavior: the dialog stays in the root
tree a screen reader can reach, and the secondary window tells the user to
confirm in the main window. The notice is drawn from the waiting copy or
move rows. `modal_open()` stays limited to app dialogs and the installer
hub, so the conflict window does not take over Escape, shortcuts, focus
handoff, or the inert flag used by those dialogs.

Child windows and Quick Look get their own adapters. That is a decision,
not a limit we keep. The app cannot call `init_accesskit` itself: the
`egui_winit::State` lives inside eframe. The vendored patch
`vendor/eframe-0.29.1-patched` does the hide, `init_accesskit`, then show
steps on glow. The reader-id set described further down is not in that patch.
`AccessibilityDeactivated` still turns tree generation off for the whole
shared context.

### How a child window gets a tree

The line numbers in this subsection are upstream eframe 0.29.1. The vendored
copy follows the chosen split below, so `initialize_window` there hides a
new child, calls `init_accesskit`, then shows it.

`egui_winit::State::init_accesskit` (`crates/egui-winit/src/lib.rs` in
0.29.1, around line 163) builds `accesskit_winit::Adapter` for one window.
`handle_platform_output` (around line 874) pushes
`platform_output.accesskit_update` only when that field is `Some`.
`State::new` (glow `initialize_window`, line 1123) leaves it `None`.
eframe's glow backend fills it in one place, and only for the root:
`glow_integration.rs` around 266-278, on `ViewportId::ROOT`, after the
root `State` exists. `GlutinWindowContext::initialize_window` (around
1083) creates a child `State` and does not call `init_accesskit`.

The adapter has to exist before the window is shown the first time.
`accesskit_winit` 0.22.4 says so (`lib.rs` 132-135): create the window
invisible, create the adapter, then show it. On Windows,
`accesskit_windows` 0.23.2 subclasses the window in
`SubclassingAdapter::new` (`subclass.rs` 146), and that subclass must be
in place before the first show or focus. The root window is created
hidden (`glow_integration.rs` 159, `with_visible(false)`), so attaching
the adapter afterwards still beats the first show. A child window is
created visible: `egui_winit` `create_winit_window_attributes` uses
`with_visible(visible.unwrap_or(true))` (egui-winit `lib.rs` 1615).
Calling `init_accesskit` at the end of `initialize_window`, after that
show, can leave a Windows reader unable to reach the child's tree.

`GlutinWindowContext` (glow `glow_integration.rs` 86-101) has no
event-loop proxy. `init_accesskit` needs one. The root call clones
`repaint_proxy` from `GlowWinitApp`, which `initialize_window` cannot
see. The patch adds that proxy as a field on `GlutinWindowContext`
(set when the context is built) so the window setup can pass it in.
That field is part of the patch, not a follow-up.

`Cargo.toml` line 12 enables glow and not wgpu. This app's patch edits
the glow backend only. The same root-only call exists in eframe's wgpu
file. That half is upstream-only: the PR sent to `emilk/egui` includes
it, and this repo does not patch a backend it does not compile.

`winit_integration.rs` `on_accesskit_window_event` (around 126-154) turns
`InitialTreeRequested` into `Context::enable_accesskit` and
`AccessibilityDeactivated` into `Context::disable_accesskit`. Both flags
are on the one shared `Context`.

The root window is not created in `initialize_window`.
`GlutinWindowContext::new` builds it with `DisplayBuilder` (glow 941-952)
and stores it on the root viewport with `egui_winit: None` (1038-1039).
`initialize_window(ROOT)` at 1061 therefore takes the branch where
`viewport.window` is already `Some`. A `created` flag set only in the
`else` at 1096-1117 is false for that call. Putting `State::new` inside
`if created` would skip the root, and the root would have no `State`.

`State::new` stays unconditional, in `get_or_insert_with` (1121), as it
is today. The first `initialize_window(ROOT)` builds the root `State`
even though it did not create the window. A later call finds the `State`
and does not build another.

`initialize_window` also runs on later frames. `handle_viewport_output`
calls `initialize_all_windows` (1316) from the frame path at 719, from
immediate viewports at 1415 and again at 1525, and from `resumed` at 403.
Those calls must not show or hide a window that already exists.

Chosen split, not the alternative of keying the adapter on "this call
created the `State`":

1. Child windows only, and only in the creation branch (1096-1117, where
   `window` is `None`): create the native window hidden. Non-root builders
   ask to be visible (`unwrap_or(true)` above). Override that to hidden
   before `finalize_window`. Remember the builder's own visible value.
   Set `created` there. The root does not take this branch on desktop.
2. `State::new` (line 1123) runs for every viewport whose `egui_winit` is
   still `None`, root included. It is not inside `if created`.
3. The root's adapter stays in the existing block at 266-278. That runs
   after `initialize_window(ROOT)` has built the `State`, while the root
   is still hidden (`with_visible(false)` at 159), and before
   `post_rendering` (`epi_integration.rs` 308-312) shows it. Step 4, show
   per builder, does not apply to the root. The root is shown only by
   that first-frame `post_rendering`.
4. For a child, still inside `if created` and immediately after its
   `State` exists: call `init_accesskit` once, then
   `Window::set_visible` from the builder. A later `initialize_window`
   does not call `set_visible`, so a child hidden with
   `ViewportCommand::Visible(false)` stays hidden, and the root stays
   shown after `post_rendering`. Calling `set_visible(builder.visible)`
   on every `initialize_window` would hide the root again (its builder
   is `visible: false`) and would show that child again.

Readers are a set of viewport ids, not a counter. `InitialTreeRequested`
can arrive more than once for one window, so a counter climbs and may
never return to zero. Windows sends no deactivation event, so a
decrement never comes from there. On Unix, activation and deactivation
are per AT-SPI bus and cover the windows together, so counting each
window's events does not mean "no reader left". Insert the viewport id
on `InitialTreeRequested`. Remove it on `AccessibilityDeactivated`.
Call `enable_accesskit` when the set becomes non-empty, and
`disable_accesskit` only when it becomes empty.
`GlutinWindowContext::remove_viewports_not_in` (glow line 1249) removes
closed viewport ids from that set too, and disables generation if none
remain. Closing a child therefore leaves the root in the set.

Once a child has an adapter, its file list and Quick Look text join the
exposure the README already states for the root (AT-SPI on Linux, UI
Automation on Windows). No new crate. `accesskit`, `accesskit_winit`,
`accesskit_unix`, and `accesskit_windows` are already in `Cargo.lock`
through eframe's `accesskit` feature. eframe, egui, and egui-winit are
MIT OR Apache-2.0, which this app already depends on. A patched copy
keeps those licence files.

### Which way to carry the patch

Checked upstream glow backends, not a changelog claim alone. In 0.31.1,
0.32.0, 0.33.2, and 0.37.0, `init_accesskit` is still only on
`ViewportId::ROOT` (0.37.0 `glow_integration.rs` around line 392, the
comment is still "we always have a root"). The 0.37 changelog adds
AccessKit roles, scroll, and `SetValue`. It does not add an adapter per
viewport. From 0.34.0 the viewport callback is handed a `&mut Ui`
instead of `Context` (egui changelog 0.34.0, "Viewports: give the caller
a `Ui` instead of `Context`"). 0.31 still passes `Context`. A bump to
0.34 or later rewrites this app's viewport code and still leaves child
windows silent.

| Option | What changes | Cost |
|---|---|---|
| Upgrade eframe/egui | Move off 0.29.1 onto a release that already inits child adapters | No such release through 0.37.0. The bump rewrites viewports, moves the MSRV, and rewrites `Cargo.lock`. It does not fix the bug. |
| Minimal patch of 0.29.1 | `[patch.crates-io]` or a vendored `eframe` path. Glow only: `State::new` stays unconditional. Root adapter in the existing 266-278 block. Child show only in the window-creation branch. Plus the proxy field and the reader set | No new crate. `Cargo.lock` records the patched eframe instead of the registry crate. Wgpu is not in this patch. Rebase it when eframe is bumped. |
| Upstream only | A PR to `emilk/egui` | The right long-term home. Current master still has the root-only call, and the 0.29 line will not gain it. The app would ship the bug until a release this repo can use. |

Recommendation: the minimal patch, and send that same diff upstream so a
later bump can delete it. Do not upgrade eframe for this. PR 7 is that
patch alone.

Tests. `ui_kit::heard` stays the headless check that names and roles are
in one tree. It does not open an OS window. On a machine, once, with Orca
on Linux and NVDA and Narrator on Windows:

- A second window and Quick Look are announced. On Windows this is the
  check that the adapter existed before the first show.
- Closing a child window keeps the root readable.
- Turning the reader off stops tree generation. On Unix that is the bus
  deactivation removing every id. Windows has no deactivation event, so
  this check is Unix. After it, generation stays off until a new
  `InitialTreeRequested`.

CI does not run those readers.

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
- **Wayland focus and position.** Accepted. A second launch can open a
  window that does not come forward. Root handover can keep the old
  position. No Wayland crate. Section 3.
- **One GL context.** A viewport created off the main thread does not paint.
  All current callbacks run on the UI thread.
- **Widget ids follow the index.** Scroll and focus can jump when windows
  are reordered. PR 1.
- **One model read at a time per folder.** Each tab keeps its own latest
  search. A second window does not cancel the first window's model read.
  The two reads share one server, so the second waits.
- **Quick Look cursor.** Keys in the preview move window 0. PR 3.
- **Shared settings UI.** It opens on the root without raising it. PR 4.
- **AI result after close.** The server keeps the request. The UI must drop
  a late result. PR 5. Killing the server would cancel every window.
- **Role swap.** Two windows that need two roles wait up to 120 seconds and
  then reload the model. That is the cost of one server.
- **Engines do not block each other.** One folder's embed can swap the server
  out from under another folder's question read. The swap waits 120 seconds
  and the read is allowed 15. A read held longer than that wait can still
  be cut. Search index.
- **Quit blocks the UI thread.** `on_exit` joins the supervisor and waits out
  `grace` (3 seconds) if the server ignores `SIGTERM`. The instance lock is
  held until that ends.
- **`channel_error`.** If the socket or the info file cannot be created, the
  process is still primary and a second launch reports "does not answer".
  Today that cause is an `eprintln` in `main`. A root-owned `state/` (a
  previous `sudo` run) is the known case. Fixing the message is a separate
  small change and is not required to explain this design.
- **Emergency mode has no lock.** A failed `flock` (`ENOLCK`) and a file
  that cannot be opened both take this path, and every later launch stays
  up too. Saves of `config.json` stay allowed: the last rename wins, so
  one emergency process can overwrite another's settings. They also
  contend for one search index: the second `FolderIndex::open` fails
  after 30 seconds, and `files.json` has no lock of its own (section 1.5).
- **Same-frame close.** Until PR 1, closing the root and the window that
  would replace it in one frame keeps that window's contents. Section 3.
- **Screen readers and child windows.** Fixed by PR 7, a patch of eframe
  0.29.1. Until that PR, a child window is not an accessible window. The
  delete dialog stays on the root, where a reader can already reach it.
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
| PR 1 | Open three windows, close the root, and check that the surviving window's pane scroll id contains its `window_id` and not the old index. In one `Context::run`, put `close_requested` on the root and on the first child inside that pass's `RawInput.viewports` (the map `ctx.input` reads). That child's `window_id` is not the new root. If it was the only other window, `CancelClose` is not sent. |
| PR 2 | `two_tabs_one_engine_the_first_search_is_still_read`: two tabs, one engine, two `search` calls. The first id is still read by the model after the second is issued. A third call with the first tab's id replaced does skip the model. |
| PR 3 | Quick Look opened from a non-root window: `pending_cursor_delta` changes that window's `selected_idx` and leaves window 0's. Closing the opener closes the preview. |
| PR 4 | Organize opened from a child on folder A stores `(window_id, A)`. The root folder's entries are not in `organize_proposals`. Switching that window's active pane to folder B clears the proposals and does not put B's paths into the plan. A new generate then pins `(window_id, B)` and the plan's `target_path`s are under B. Closing the opener clears the proposals, cancels the classify job, and sets `open_modal` false. Conflict scan from that child: folder A holds a colliding pair, the root folder holds a different pair, and `scan_folder_for_conflicts` records only A's paths. `OverwriteWithSource` on that item names A's files. Open only via `AiConflict` from that child (no generate), then scan: the opener is already that child, and the scan records A's paths, not the root's. A copy or move conflict from `perform_copy_or_move` is tagged `CopyMove` and keeps its `src` and `dst` after a scan's `clear` and after the pin breaks. The organize undo stack still has the pairs apply pushed. Theme editor opened from a child whose selection is a font file: "Use selected font" takes that file, and the root window's selection is not written into `selected_file`. A separate case: AI settings opened from a child still sends `Focus` for the root, as in `a_dialog_opened_in_a_second_window_brings_the_main_window_forward`. |
| PR 5 | A fake in-flight request whose window id was closed does not change `status_text`. `shutdown_all` is not called. The supervisor's `in_flight` count is unchanged by the close. |
| PR 6 | A folder argument `b"/tmp/caf\xe9"` is `Forwarded` to a v=2 primary and `OpenWindow.dir` equals that path. Today's failure, kept as a named case until the bump, is `Refusal::Rejected("other protocol version")`, not `Refusal::OtherVersion`. A v=1 `instance.json` makes the v=2 launch `Refusal::OtherVersion` and opens no window. A non-UTF-8 data directory on Unix still connects: the second launch is `Forwarded` while the primary is alive. On Unix, mode `000` on `instance.json` stays `OtherPrivileges` at once (`an_unreadable_instance_file_is_another_users`). The Windows delete-pending retry is not asserted on Unix, where `PermissionDenied` is final. It is a unit test of the function that classifies that error: Windows `PermissionDenied` is `Attempt::Again`, Unix `PermissionDenied` is `Final(OtherPrivileges)`. A `#[cfg(windows)]` test can also show a file that is unreadable and then readable ending as `Forwarded`. |
| PR 7 | On a machine, with Orca, NVDA, and Narrator: the root window's own tree is announced (its adapter was attached in the 266-278 block, before `post_rendering` showed it). A second window and Quick Look are announced (on Windows, the child adapter was attached before the first show). Closing a child window keeps the root readable. Turning the reader off stops tree generation (Unix; Windows has no deactivation event). The root stays shown across later frames. A child hidden with `Visible(false)` stays hidden on the next frame. `ui_kit::heard` still checks one tree and does not replace that pass. |
| PR 8 | A terminal opened from a child starts in that child's folder and does not add a session to the root dock. Typing in one window's command field does not change the other window's input, history, or output. Closing the child reaps only its shells. With one window, a new terminal still lands on `tty_mgr` and a height change is still saved. Handing over the root keeps the survivor's shell and reaps the old root's. |

On a machine, once, not in CI: Linux (X11 and a Wayland session) and Windows.
Launch twice with a folder argument. The second process exits and one new
window shows that folder. Close the root while another window is open: the
app stays, one OS window remains. Close the last window: `llama-server`
exits, then a third launch becomes the main process. A screen reader on the
root reads the delete dialog. Before PR 7 the same reader does not see the
child window's file list. After PR 7 it does. Section 4.

Windows DACL and `GetNamedPipeServerProcessId` are compiled here and checked
on a Windows machine. The unit tests that need a pipe do not run on Linux.

## 8. Follow-up PRs

Each one is a behavior change on top of this design. None of them adds a
crate. None of them replaces `instance::start` or switches to deferred
viewports. PRs 1-6 and 8 do not edit `Cargo.lock`. PR 7 may, because a
patched eframe is no longer the registry crate.

| PR | Suggested message | Change |
|---|---|---|
| 1 | `fix(ui): key window chrome by window id` | Panel, scroll, and focus ids in `render_secondary_windows` and the root chrome use `window_id`. Before root handover, read `ctx.input(|i| i.raw.viewports.get(&id).map(|v| v.close_requested()))` and mark that child closed. `input_for` is the previous pass and does not see this frame's close (section 3). |
| 2 | `fix(search): let two windows search one folder` | `Engine` keeps the latest search id per tab. One engine per folder stays. A tab cancels only its own id. |
| 3 | `fix(preview): move the cursor in the window that opened Quick Look` | Store the opener `window_id` when Quick Look opens. `pending_cursor_delta` moves that window, not index 0 (`app.rs` around 4018-4024). Closing the opener closes the preview. This PR does not change the organize plan. |
| 4 | `fix(app): bind the organize window to the window that opened it` | At every site that sets `open_modal` true (766, 776, 780, 784, 480), store `win_idx` as the opener; reopening from another window replaces the opener and clears the previous pair's results. The menu (1316) and the sidebar (2045) reach 780 with that `win_idx`. `render_window` at 1352 does not pick `windows[0]`. The four callers `generate_organize_plan`, `generate_rename_plan`, `scan_folder_for_conflicts` (`ai_needle3.rs` 1258 and 2058), and `drive_image_names` (1346) then pin `(window_id, folder)` and use it, including the hint at 1377 and `render_image_names_bar` at 1839. `OverwriteWithSource` from a scan uses `copy_path_recursive` and has no undo (`apply_conflict_resolutions`, 1158-1190). Scan items and copy/move items need a `Scan` / `CopyMove` tag (or separate lists), because `ConflictItemAnalysis` (284-299) has neither and `clear()` at 1259 would wipe both. The undo stacks (661, 987) keep their own paths and are not cleared. The theme editor stores the same kind of opener and reads that window's selection for "Use selected font", not `selected_entry(0)` (`app.rs` 4049). AI settings only raise the root (`DialogHandoff`). |
| 5 | `fix(ai): drop a result for a window that has closed` | Remember the window id on the UI side of a request. Ignore the result when that window is gone. Do not call `stop_all` or `shutdown_all`. The HTTP call runs to the end. `ureq` 2 has no cancel token, and killing `llama-server` would cancel every window. This is the chosen behavior. |
| 6 | `fix(instance): round-trip a non-UTF-8 path` | `PROTOCOL` becomes 2. Unix `dir_hex` is hex of `OsStrExt::as_bytes`, decoded with `from_bytes`. Windows `dir_hex` is hex of little-endian `encode_wide` units, decoded with `from_wide`. `hex::decode`'s `OddLength` is `BAD_PATH` on both platforms. An odd byte count after a successful decode is `BAD_PATH` on Windows only. Tests and the module note (`src/instance.rs` 18-20, 1272-1303, 1390-1400, 1772-1781) use `PROTOCOL` and `PROTOCOL + 1`, not a hard-coded 2 as the other version. The Unix socket endpoint uses the same byte hex. The Windows pipe name stays the ASCII string in `instance.rs` 1121-1125. On Windows, `PermissionDenied` while reading `instance.json` retries. A pid mismatch stays `Again` (`src/instance.rs` 301-304), then `NotAnswering`. |
| 7 | `fix(a11y): attach AccessKit to every viewport` | Patch eframe 0.29.1 glow only (`Cargo.toml` line 12). `State::new` stays unconditional in `get_or_insert_with` (1121). The root window already exists when `initialize_window(ROOT)` runs (1038-1039, call at 1061), so `created` is false and must not gate `State::new`. The root adapter stays in the block at 266-278, before `post_rendering` (312) shows the root. Child windows: creation branch 1096-1117 only, hidden create, then one `init_accesskit`, then `set_visible` from the builder. Later calls (719, 1316, 1415, 1525, 403) do not call `set_visible`. Step 4 does not apply to the root. Add the event-loop proxy to `GlutinWindowContext` (fields at 86-101 have none). Track readers as a set of viewport ids, and drop closed ids in `remove_viewports_not_in` (1249). Wgpu is upstream-only. No new crate. `Cargo.lock` may record the patched eframe. Section 4. Do not upgrade eframe for this. |
| 8 | `feat(tty): draw a terminal dock in each window` | One `TtyManager` per `window_id`. The root's is `tty_mgr`; the others live in `child_terminals` until that window is closed or becomes the root. Opening a terminal uses that window's active folder, or the clicked folder. Input, output, focus, and height do not cross windows. Closing the window reaps its shells. Dock position stays one layout setting. |

Not scheduled:

- Applying a Wayland activation token to the live surface. The token is
  checked and forwarded; eframe 0.29 cannot pass it to winit. Focus and
  position limits in section 3 stay.
- Refusing `config.save` in emergency mode. Saves stay allowed. Section 1.5.

## 9. Decisions

The five questions that were open are decided:

1. **Child-window screen readers.** Fix them. Recommended path: a minimal
   patch of eframe 0.29.1 (PR 7), not an upgrade. No release through
   eframe 0.37.0 attaches AccessKit to a child viewport. Section 4.
2. **Wayland.** Known limitation. A new window may not come forward, and
   root handover may not move. No extra crate. Section 3.
3. **Emergency mode and `config.json`.** Saves are allowed. Two such
   processes can overwrite each other's settings. The last rename wins.
   The local AI stays off. Section 1.5.
4. **A model call after its window closes.** Drop the UI result and let
   the HTTP call finish. Do not stop `llama-server`. PR 5.
5. **Terminal dock.** One dock per window, keyed by `window_id`. Sessions,
   input, output, focus, and height do not cross windows. Closing a window
   reaps that window's shells that are still in the shell's process group
   (Unix) or job (Windows). A process that left the group, or broke away
   from the job, is not reaped. The group is reaped on a normal close, not
   when the app is killed outright. Dock position stays a single layout
   setting. Section 2.

Nothing in that list adds a crate. The channel, the lock, the viewports,
and AccessKit for the root window are already in the dependency set. PR 7
patches eframe. It does not add one.

Two review questions are decided:

- **Same-frame close.** Not intended. The close of the window that handover
  would promote is kept. If it was the last other window, the app exits.
  Section 3 and PR 1.
- **Windows delete-pending `instance.json`.** In scope. `remove_file`
  (not the rename) causes it. `PermissionDenied` on that read is a retry
  on Windows, not `OtherPrivileges`. A pipe pid mismatch stays
  `NotAnswering`. Section 1.1 and PR 6. Unix mode `000` stays
  `OtherPrivileges` at once.
- **Organize folder pin.** The opener is stored when `open_modal` is set,
  including opens that do not generate. A pane change invalidates the
  organize plan, the rename plan, a conflict scan, and image-name results.
  Copy and move conflicts are tagged and keep the paths they were given.
  The theme editor uses the selection of the window that opened it.
  Section 2 and PR 4.

## 10. Preview and the system file manager

Quick Look, a drag that leaves the window, and “open in the file manager”
do not canonicalise a path. A symlink, including one that replaced an
ancestor, is not opened and is not overwritten. `TabState::navigate_to`
and `destination_is_inside_source` still canonicalise, so `link/../secret`
is the target’s sibling on those two older paths. The refusal from a
preview or a drag is printed to stderr.

| | Linux (X11) | Linux (Wayland) | Windows | macOS |
|---|---|---|---|---|
| GIF, APNG | Played frame by frame. A delay of 0 is 100 ms. Pause holds the frame. | Same. | Same. | Same. |
| Animated WebP | Played with `image-webp`, up to 64 frames and a 2048-pixel edge. A header that does not decode is not drawn as a still. | Same. | Same. | Same. |
| SVG | `resvg` 0.50 rasterises one state. Static CSS is `usvg`. SMIL `animate` is applied by rewriting the attribute at that time, then one raster. CSS `@keyframes` are not a player. Text uses the built-in font, not a font file. | Same. | Same. | Same. |
| Markdown | Rendered subset (headings, lists, code, quotes, rules). The source is what an edit saves. | Same. | Same. | Same. |
| Archives | zip, tar, tar.gz, tgz, gzip, 7z, bzip2, zstd, cabinet, and ISO are listed. Names are shown as stored, including `..`. xz and rar say the decoder is not linked. | Same. | Same. | Same. |
| Audio | WAV, MP3, and FLAC are decoded. Playback uses `rodio`. On Linux, Pulse is still the fallback when `rodio` cannot open a device. | Same. | `rodio`, then `PlaySound` from `winmm` if that open fails. | `rodio`. |
| Video | Up to 8 frames, scaled to 320×240, from the FFmpeg binary placed next to this program. PATH is not searched and nothing is downloaded. A missing binary is an error. stderr is discarded, the decode stops after 8 seconds, and it does not run on the UI thread. | Same. | `ffmpeg.exe` next to this program, same caps. | Same caps. `ffmpeg` next to this program. |
| Clipboard | `text/uri-list` and `x-special/gnome-copied-files` on the CLIPBOARD selection. | `wl-clipboard-rs` offers and reads those two types. The read stops after 1 MiB or 2 seconds. | `CF_HDROP` and Preferred DropEffect, already in the tree. | In-process list. |
| Drop inside the window | Onto a folder row or a tab. No modifier moves on the same volume and copies across volumes. Ctrl copies. Shift moves. Alt, or Ctrl+Shift, writes a Shell Link (`.lnk`). | Same. | Same. The volume is the drive or UNC share written in the path. | Same, when a device id is available. |
| Drop from another program | `egui` dropped paths, with the same modifiers. | Same. | `IDropTarget` reads `CF_HDROP` and the OLE key bits, then the same modifier table. The cursor during the drag assumes the same volume. | Same as X11. |
| Drag out of the window | Xdnd. The offer is Move when the source has a device id and no modifier, because the destination path is not known until the other program answers. The `XdndSelection` serves the same two mime types. | Not offered. A second Wayland client cannot use this window's `wl_surface`. | `DoDragDrop` offers copy, move, and link together, so Explorer picks from the keys. | Not offered. |
| Open in the file manager | `dbus-send` to `org.freedesktop.FileManager1`. A file uses `ShowItems`. A folder uses `ShowFolders`. The path is the one that was clicked. | Same. | `explorer.exe /select,<path>` for a file, and the folder path for a folder. | `open -R <path>` for a file and `open <path>` for a folder. |

xz stays “decoder not linked”. `xz2` is LGPL, and the pure-Rust candidate `lzma-rs` 0.3.0 (MIT, LZMA/LZMA2 and a subset of `.xz`) was not taken in this round. rar stays “decoder not linked” because no rar crate was approved. Cabinet listing reads names and sizes only; Quantum-compressed cabinets are not decoded by `cab` 0.6.
