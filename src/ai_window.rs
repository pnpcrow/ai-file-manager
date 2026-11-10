//! Which window an AI result still belongs to.
//!
//! The supervisor runs one `llama-server` for every window and does not record
//! who asked. The UI remembers the window id on the request it is waiting for.
//! When the answer arrives, it is shown only if that window is still open.
//! The HTTP call is left to finish: `ureq` 2 has no cancel token, and stopping
//! the server would drop every other window's request. Closing a window does
//! not change the supervisor's in-flight count; that count falls when the
//! request itself ends, as it does today.

use crate::tabs_windows::CommanderWindow;

/// Ids of windows that are still open, in their current order.
///
/// The id is the window's own `window_id`, not its position in `windows`.
/// A handover moves a window to index 0 and leaves the id unchanged.
pub fn open_window_ids(windows: &[CommanderWindow]) -> Vec<usize> {
    windows
        .iter()
        .filter(|window| window.open)
        .map(|window| window.window_id)
        .collect()
}

/// Whether a result for `window_id` still has a window to land on.
///
/// `open` is `None` when the caller is not a windowed frame (a unit test
/// that drives the agent on its own). A request that was not tagged with a
/// window is shown, which is that same case. A tagged request is shown only
/// when its id is one of the open ids.
pub fn ai_result_visible(open: Option<&[usize]>, window_id: Option<usize>) -> bool {
    let (Some(open), Some(window_id)) = (open, window_id) else {
        return true;
    };
    open.contains(&window_id)
}
