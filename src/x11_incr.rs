//! X11 selection send, including ICCCM INCR for a payload that does not fit
//! in one request.
//!
//! A `text/uri-list` of a very large selection used to be written with one
//! `ChangeProperty`. When that request was longer than the server accepts,
//! the write failed and the drop arrived short, or not at all. This module
//! sends the whole payload in INCR chunks, and refuses a payload past
//! [`SELECTION_CAP`] instead of cutting the list.

use std::sync::Mutex;

use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::xproto::{
    Atom, ChangeWindowAttributesAux, ConnectionExt, EventMask, PropMode, PropertyNotifyEvent,
    Window,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

/// Largest selection this process will send. Past this the transfer is
/// refused and the caller is told, so a drop does not arrive with items
/// quietly missing.
pub const SELECTION_CAP: usize = 16 * 1024 * 1024;

/// Bytes left for the `ChangeProperty` header inside one request.
const REQUEST_SLACK: usize = 64;

static NOTICE: Mutex<Option<&'static str>> = Mutex::new(None);

#[cfg(test)]
static FORCE_INCR: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The last refusal, if a send was past [`SELECTION_CAP`].
pub fn take_notice() -> Option<&'static str> {
    NOTICE.lock().unwrap_or_else(|e| e.into_inner()).take()
}

fn note_refusal() {
    *NOTICE.lock().unwrap_or_else(|e| e.into_inner()) =
        Some("the file list is larger than 16 MiB, so the drag was not sent");
}

/// Records the cap notice before a drag starts, so the list is not sent short.
pub fn refuse_over_cap() {
    note_refusal();
}

/// How a payload of `len` bytes is sent when one request can carry `max_request`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendPlan {
    Direct,
    Incr,
    Refuse,
}

pub fn send_plan(len: usize, max_request: usize) -> SendPlan {
    if len > SELECTION_CAP {
        return SendPlan::Refuse;
    }
    #[cfg(test)]
    if FORCE_INCR.load(std::sync::atomic::Ordering::SeqCst) && len > 0 {
        return SendPlan::Incr;
    }
    if len + REQUEST_SLACK >= max_request.max(REQUEST_SLACK + 1) {
        SendPlan::Incr
    } else {
        SendPlan::Direct
    }
}

pub fn chunk_len(max_request: usize) -> usize {
    max_request
        .saturating_sub(REQUEST_SLACK)
        .clamp(1, 64 * 1024)
}

/// Tests force every non-empty payload through INCR.
#[cfg(test)]
pub fn force_incr(on: bool) {
    FORCE_INCR.store(on, std::sync::atomic::Ordering::SeqCst);
}

struct Pending {
    requestor: Window,
    property: Atom,
    kind: Atom,
    data: Vec<u8>,
    offset: usize,
    chunk: usize,
    started: bool,
}

/// INCR transfers this selection owner still owes.
#[derive(Default)]
pub struct IncrOut {
    pending: Vec<Pending>,
}

impl IncrOut {
    pub fn busy(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Writes `data` for one selection request. `Ok(false)` means the
    /// requestor should see a failed conversion: the payload was refused.
    pub fn put(
        &mut self,
        conn: &RustConnection,
        requestor: Window,
        property: Atom,
        kind: Atom,
        data: &[u8],
    ) -> Result<bool, String> {
        match send_plan(data.len(), conn.maximum_request_bytes()) {
            SendPlan::Refuse => {
                note_refusal();
                Ok(false)
            }
            SendPlan::Direct => {
                conn.change_property8(PropMode::REPLACE, requestor, property, kind, data)
                    .map_err(|err| err.to_string())?;
                Ok(true)
            }
            SendPlan::Incr => {
                // ICCCM: the owner watches the requestor delete the property.
                // Add PropertyChange to the requestor's mask. Replacing the
                // mask would drop events that client already selected.
                let current = conn
                    .get_window_attributes(requestor)
                    .map_err(|err| err.to_string())?
                    .reply()
                    .map_err(|err| err.to_string())?;
                let mask = current.your_event_mask | EventMask::PROPERTY_CHANGE;
                conn.change_window_attributes(
                    requestor,
                    &ChangeWindowAttributesAux::new().event_mask(mask),
                )
                .map_err(|err| err.to_string())?;
                let incr = intern(conn, b"INCR")?;
                let size = u32::try_from(data.len()).unwrap_or(u32::MAX);
                conn.change_property32(PropMode::REPLACE, requestor, property, incr, &[size])
                    .map_err(|err| err.to_string())?;
                self.pending.push(Pending {
                    requestor,
                    property,
                    kind,
                    data: data.to_vec(),
                    offset: 0,
                    chunk: chunk_len(conn.maximum_request_bytes()),
                    started: false,
                });
                Ok(true)
            }
        }
    }

    /// Continues an INCR transfer when the requestor deletes the property.
    pub fn on_event(&mut self, conn: &RustConnection, event: &Event) -> Result<(), String> {
        let Event::PropertyNotify(PropertyNotifyEvent {
            window,
            atom,
            state,
            ..
        }) = event
        else {
            return Ok(());
        };
        if *state != x11rb::protocol::xproto::Property::DELETE {
            return Ok(());
        }
        let Some(index) = self
            .pending
            .iter()
            .position(|item| item.requestor == *window && item.property == *atom)
        else {
            return Ok(());
        };
        self.write_next(conn, index)
    }

    fn write_next(&mut self, conn: &RustConnection, index: usize) -> Result<(), String> {
        let item = &mut self.pending[index];
        item.started = true;
        if item.offset >= item.data.len() {
            // A zero-length property ends the transfer.
            conn.change_property8(
                PropMode::REPLACE,
                item.requestor,
                item.property,
                item.kind,
                &[],
            )
            .map_err(|err| err.to_string())?;
            self.pending.remove(index);
            conn.flush().map_err(|err| err.to_string())?;
            return Ok(());
        }
        let end = (item.offset + item.chunk).min(item.data.len());
        conn.change_property8(
            PropMode::REPLACE,
            item.requestor,
            item.property,
            item.kind,
            &item.data[item.offset..end],
        )
        .map_err(|err| err.to_string())?;
        item.offset = end;
        conn.flush().map_err(|err| err.to_string())?;
        Ok(())
    }
}

fn intern(conn: &RustConnection, name: &[u8]) -> Result<Atom, String> {
    Ok(conn
        .intern_atom(false, name)
        .map_err(|err| err.to_string())?
        .reply()
        .map_err(|err| err.to_string())?
        .atom)
}

/// Drains events that belong to an INCR send. Other events are returned.
pub fn take_property_events(
    conn: &RustConnection,
    incr: &mut IncrOut,
) -> Result<Vec<Event>, String> {
    let mut rest = Vec::new();
    while let Some(event) = conn.poll_for_event().map_err(|err| err.to_string())? {
        if matches!(event, Event::PropertyNotify(_)) {
            incr.on_event(conn, &event)?;
        } else {
            rest.push(event);
        }
    }
    Ok(rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_list_is_sent_directly_and_a_huge_list_is_refused() {
        assert_eq!(send_plan(100, 256 * 1024), SendPlan::Direct);
        assert_eq!(send_plan(300_000, 256 * 1024), SendPlan::Incr);
        assert_eq!(send_plan(SELECTION_CAP + 1, 256 * 1024), SendPlan::Refuse);
        assert!(chunk_len(256 * 1024) <= 64 * 1024);
        assert!(chunk_len(256 * 1024) > 0);
    }

    #[test]
    fn refusing_a_list_past_the_cap_leaves_a_notice() {
        let _ = take_notice();
        note_refusal();
        let note = take_notice().expect("notice");
        assert!(note.contains("16 MiB"), "{note}");
        assert!(take_notice().is_none());
    }
}
