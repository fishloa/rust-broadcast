//! What the session drives every source through: inputs, then what the source says until `None`.

use alloc::vec::Vec;

use broadcast_auth::AuthState;
use broadcast_core::stage::Instant;
use buffering_runtime::Hint;

use crate::ConnId;
use crate::error::TransportError;
use crate::events::{Action, Event};

pub(crate) struct Cx<'a> {
    pub(crate) now: Instant,
    pub(crate) auth: &'a mut AuthState,
}

pub(crate) enum Said {
    Do(Action),
    Event(Event),
    /// A new connection carries the media from here on.
    Connected,
    /// Bytes accepted, before what they gave.
    Bytes {
        payload: usize,
        media: usize,
    },
    /// The end of one read.
    Chunk {
        len: usize,
        pcrs: Vec<u64>,
    },
    Hint(Hint),
}

pub(crate) trait Source: Send {
    fn on_connected(&mut self, conn: ConnId, cx: &mut Cx<'_>);
    fn on_data(&mut self, conn: ConnId, bytes: &[u8], cx: &mut Cx<'_>);
    fn on_closed(&mut self, conn: ConnId, error: Option<&TransportError>, cx: &mut Cx<'_>);
    fn on_deadline(&mut self, cx: &mut Cx<'_>);
    fn on_credentials(&mut self, _cx: &mut Cx<'_>) {}
    fn reconnect(&mut self, cx: &mut Cx<'_>);
    /// What is sent before the session closes the connections.
    fn farewell(&mut self, _now: Instant) -> Vec<Action> {
        Vec::new()
    }
    fn next(&mut self, cx: &mut Cx<'_>) -> Option<Said>;
}
