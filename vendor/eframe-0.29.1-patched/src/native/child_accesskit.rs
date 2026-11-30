//! Whether a viewport that is about to be created should get an AccessKit
//! adapter before it is shown.
//!
//! `None`: the root (its adapter is attached in `init_run_state`, while the
//! window is still hidden), or the event-loop proxy is not ready yet.
//! `Some(visible)`: create the window hidden, call `init_accesskit` once,
//! then `set_visible(true)` only when the builder asked for a visible window.
//!
//! `pub(crate)` is enough. The app test compiles this file directly because
//! the vendored crate is not a workspace member and its own tests never run.

use egui::ViewportId;

pub(crate) fn child_viewport_show_after_accesskit(
    viewport_id: ViewportId,
    intended_visible: bool,
    proxy_ready: bool,
) -> Option<bool> {
    if viewport_id == ViewportId::ROOT || !proxy_ready {
        None
    } else {
        Some(intended_visible)
    }
}
