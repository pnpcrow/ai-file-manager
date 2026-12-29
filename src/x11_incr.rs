//! X11 selection send, including ICCCM INCR for a payload that does not fit
//! in one request.
//!
//! A `text/uri-list` of a very large selection used to be written with one
//! `ChangeProperty`. When that request was longer than the server accepts,
//! the write failed and the drop arrived short, or not at all. This module
//! sends the whole payload in INCR chunks, and refuses a payload past
//! [`SELECTION_CAP`] instead of cutting the list.

#[cfg(not(test))]
use std::sync::Mutex;
use std::time::{Duration, Instant};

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

#[cfg(not(test))]
static NOTICE: Mutex<Option<&'static str>> = Mutex::new(None);

// Tests run in parallel, and every app frame reads the notice. A process-wide
// slot would let one test take another test's refusal.
#[cfg(test)]
thread_local! {
    static NOTICE: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}

/// A clipboard or drag INCR send that the peer never finishes is dropped
/// after this, so copies do not sit for the rest of the session.
pub const INCR_SEND_LIMIT: Duration = Duration::from_secs(30);

/// The last refusal, if a send was past [`SELECTION_CAP`].
pub fn take_notice() -> Option<&'static str> {
    #[cfg(test)]
    {
        NOTICE.with(|slot| slot.take())
    }
    #[cfg(not(test))]
    {
        NOTICE.lock().unwrap_or_else(|e| e.into_inner()).take()
    }
}

fn note_refusal() {
    #[cfg(test)]
    {
        NOTICE.with(|slot| {
            slot.set(Some(
                "the file list is larger than 16 MiB, so the drag was not sent",
            ));
        });
    }
    #[cfg(not(test))]
    {
        *NOTICE.lock().unwrap_or_else(|e| e.into_inner()) =
            Some("the file list is larger than 16 MiB, so the drag was not sent");
    }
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

struct Pending {
    requestor: Window,
    property: Atom,
    kind: Atom,
    data: Vec<u8>,
    offset: usize,
    chunk: usize,
    started: bool,
    started_at: Instant,
}

/// INCR transfers this selection owner still owes.
#[derive(Default)]
pub struct IncrOut {
    pending: Vec<Pending>,
    /// Tests only: this sender uses INCR for every non-empty payload.
    /// Other senders and [`send_plan`] stay unchanged.
    #[cfg(test)]
    force_incr: bool,
}

impl IncrOut {
    pub fn busy(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Sends every later non-empty payload from this instance through INCR.
    #[cfg(test)]
    pub fn force_incr(&mut self) {
        self.force_incr = true;
    }

    fn plan_for(&self, len: usize, max_request: usize) -> SendPlan {
        let plan = send_plan(len, max_request);
        #[cfg(test)]
        if self.force_incr && len > 0 && plan != SendPlan::Refuse {
            return SendPlan::Incr;
        }
        plan
    }

    /// Drops an earlier transfer for the same requestor and property.
    /// [`Self::put`] calls this before it records the new transfer.
    pub fn replace_same(&mut self, requestor: Window, property: Atom) {
        self.pending
            .retain(|item| item.requestor != requestor || item.property != property);
    }

    /// Drops transfers the peer has not finished within [`INCR_SEND_LIMIT`].
    pub fn expire(&mut self) {
        let now = Instant::now();
        self.pending
            .retain(|item| now.saturating_duration_since(item.started_at) < INCR_SEND_LIMIT);
    }

    /// Writes `data` for one selection request. `Ok(false)` means the
    /// requestor should see a failed conversion: the payload was refused.
    /// `notice_on_refuse` records the drag status-line notice. Clipboard
    /// sends pass false so a clipboard refusal does not look like a drag.
    pub fn put(
        &mut self,
        conn: &RustConnection,
        requestor: Window,
        property: Atom,
        kind: Atom,
        data: &[u8],
        notice_on_refuse: bool,
    ) -> Result<bool, String> {
        self.expire();
        match self.plan_for(data.len(), conn.maximum_request_bytes()) {
            SendPlan::Refuse => {
                if notice_on_refuse {
                    note_refusal();
                }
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
                self.replace_same(requestor, property);
                self.pending.push(Pending {
                    requestor,
                    property,
                    kind,
                    data: data.to_vec(),
                    offset: 0,
                    chunk: chunk_len(conn.maximum_request_bytes()),
                    started: false,
                    started_at: Instant::now(),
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
    incr.expire();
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

    fn pending(requestor: Window, property: Atom, age: Duration) -> Pending {
        Pending {
            requestor,
            property,
            kind: 1,
            data: vec![1, 2, 3],
            offset: 0,
            chunk: 1,
            started: false,
            started_at: Instant::now() - age,
        }
    }

    #[test]
    fn a_pending_incr_send_expires_after_the_time_limit() {
        let mut incr = IncrOut::default();
        incr.pending
            .push(pending(7, 9, INCR_SEND_LIMIT + Duration::from_secs(1)));
        incr.pending.push(pending(8, 9, Duration::from_secs(1)));
        incr.expire();
        assert_eq!(incr.pending.len(), 1);
        assert_eq!(incr.pending[0].requestor, 8);
    }

    #[test]
    fn a_new_incr_send_replaces_the_same_requestor_and_property() {
        let mut incr = IncrOut::default();
        incr.pending.push(pending(7, 9, Duration::from_secs(0)));
        incr.pending.push(pending(7, 10, Duration::from_secs(0)));
        incr.replace_same(7, 9);
        incr.pending.push(pending(7, 9, Duration::from_secs(0)));
        assert_eq!(incr.pending.len(), 2);
        assert_eq!(
            incr.pending
                .iter()
                .filter(|item| item.requestor == 7 && item.property == 9)
                .count(),
            1
        );
    }

    #[test]
    fn forcing_incr_on_one_sender_does_not_change_send_plan() {
        let mut forced = IncrOut::default();
        forced.force_incr();
        assert_eq!(send_plan(100, 256 * 1024), SendPlan::Direct);
        assert_eq!(forced.plan_for(100, 256 * 1024), SendPlan::Incr);
        assert_eq!(
            forced.plan_for(SELECTION_CAP + 1, 256 * 1024),
            SendPlan::Refuse
        );
        let other = IncrOut::default();
        assert_eq!(other.plan_for(100, 256 * 1024), SendPlan::Direct);
    }
}
