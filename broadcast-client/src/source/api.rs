//! What the session drives every source through: inputs, then what the source says until `None`.

use alloc::collections::{BTreeSet, VecDeque};
use alloc::vec::Vec;

use http::{HeaderMap, StatusCode};

use broadcast_auth::AuthState;
use broadcast_core::stage::Instant;
use broadcast_net::mono_utc::MonoUtc;
use buffering_runtime::Hint;

use crate::ConnId;
use crate::error::{Error, TransportError};
use crate::events::{Action, Event};
use crate::playout::Source as Playout;
use crate::source::ts_http_hold::StreamKind;

pub(crate) struct Cx<'a> {
    pub(crate) now: Instant,
    pub(crate) auth: &'a mut AuthState,
    pub(crate) wall: Option<&'a MonoUtc>,
}

pub(crate) enum Said {
    Do(Action),
    Event(Event),
    /// A new connection carries the media from here on.
    Connected,
    /// The media is a file or segments: the playout gate serves it, not the buffer controller.
    Playout(Playout),
    /// Bytes of the media requests in flight.
    InFlight(u64),
    /// The media starts over at the caller's wish.
    Restarted,
    /// The demuxer's clock jumped.
    ClockJump,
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
    /// Streams the PMT declares that have no track yet; whether samples wait for them.
    Undeclared {
        kinds: BTreeSet<StreamKind>,
        held: bool,
    },
    Hint(Hint),
}

pub(crate) trait Source: Send {
    fn on_connected(&mut self, _conn: ConnId, _cx: &mut Cx<'_>) {}
    fn on_response(
        &mut self,
        _conn: ConnId,
        _status: StatusCode,
        _headers: &HeaderMap,
        _cx: &mut Cx<'_>,
    ) {
    }
    fn on_data(&mut self, conn: ConnId, bytes: &[u8], cx: &mut Cx<'_>);
    fn on_closed(&mut self, conn: ConnId, error: Option<&TransportError>, cx: &mut Cx<'_>);
    fn on_deadline(&mut self, cx: &mut Cx<'_>);
    fn on_credentials(&mut self, _cx: &mut Cx<'_>) {}
    fn reconnect(&mut self, _cx: &mut Cx<'_>) {}
    fn set_read_paused(&mut self, _paused: bool, _cx: &mut Cx<'_>) {}
    /// What is sent before the session closes the connections.
    fn farewell(&mut self, _now: Instant) -> Vec<Action> {
        Vec::new()
    }
    fn next(&mut self, cx: &mut Cx<'_>) -> Option<Said>;
    fn select_variant(&mut self, _index: usize, _cx: &mut Cx<'_>) -> Result<(), Error> {
        Err(Error::NotHls)
    }
    fn select_audio(&mut self, _choice: Option<usize>, _cx: &mut Cx<'_>) -> Result<(), Error> {
        Err(Error::NotHls)
    }
}

/// What a pull of segments last said about its playout and its requests.
#[derive(Default)]
pub(crate) struct Told {
    playout: Option<Playout>,
    in_flight: u64,
}

impl Told {
    /// The next thing a pull says: its playout and what is in flight before its events.
    pub(crate) fn next(
        &mut self,
        playout: Playout,
        in_flight: u64,
        actions: &mut VecDeque<Action>,
        events: &mut VecDeque<Event>,
    ) -> Option<Said> {
        if self.playout != Some(playout) {
            self.playout = Some(playout);
            return Some(Said::Playout(playout));
        }
        if self.in_flight != in_flight {
            self.in_flight = in_flight;
            return Some(Said::InFlight(in_flight));
        }
        let action = actions.pop_front().map(Said::Do);
        action.or_else(|| events.pop_front().map(Said::Event))
    }
}

#[cfg(test)]
pub(crate) struct Probe(AuthState);

#[cfg(test)]
impl Probe {
    pub(crate) fn new() -> Self {
        Self(AuthState::new(
            url::Url::parse("http://probe.test/").expect("URL"),
            Vec::new(),
            crate::test_support::config().auth_limits,
        ))
    }

    pub(crate) fn at(&mut self, now: Instant) -> Cx<'_> {
        Cx {
            now,
            auth: &mut self.0,
            wall: None,
        }
    }
}
