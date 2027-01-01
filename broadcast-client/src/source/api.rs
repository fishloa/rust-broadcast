//! What the session drives every source through: inputs, then what the source says until `None`.

use alloc::collections::{BTreeSet, VecDeque};
use alloc::vec::Vec;

use http::{HeaderMap, StatusCode};

use broadcast_auth::AuthState;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::Instant;
use broadcast_net::mono_utc::MonoUtc;
use buffering_runtime::Hint;

use crate::ConnId;
use crate::error::{Error, TransportError};
use crate::events::{Action, Event, Status};
use crate::playout::Liveness;
use crate::source::ts_http_hold::StreamKind;
use crate::source::wake::WakeSlot;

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
    Playout(Liveness),
    /// Bytes of the media requests in flight.
    InFlight(u64),
    /// The media starts over at the caller's wish.
    Restarted,
    /// The demuxer's clock jumped.
    ClockJump,
    /// One track's timeline was re-anchored: re-arm its join without a clock jump.
    Rejoin(TrackId),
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

impl Said {
    /// An event of a source that reads from a connection: a new connection is more than an
    /// event, the session starts its tracking afresh.
    pub(crate) fn on_connection(event: Event) -> Self {
        match event {
            Event::Status(Status::Establishing) => Self::Connected,
            event => Self::Event(event),
        }
    }

    /// The connection ended: with a transport error it failed, without one it finished.
    pub(crate) fn ended(error: Option<&TransportError>) -> Self {
        Self::Hint(match error {
            Some(_) => Hint::SourceError,
            None => Hint::SourceEnded,
        })
    }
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
    /// The read-ahead gate closed or opened. A source that reads from a connection says
    /// `Action::PauseRead` or `Action::ResumeRead` for it (none when it has no connection); a
    /// source that pulls segments holds or issues its media requests.
    fn set_read_paused(&mut self, _paused: bool, _cx: &mut Cx<'_>) {}
    /// What is sent before the session closes the connections.
    fn farewell(&mut self, _now: Instant) -> Vec<Action> {
        Vec::new()
    }
    /// What the source says next, one step per call, until `None`: the session hears each step
    /// before asking again, and after a report its policy refused asks no more.
    fn next(&mut self, cx: &mut Cx<'_>) -> Option<Said>;
    fn select_variant(&mut self, _index: usize, _cx: &mut Cx<'_>) -> Result<(), Error> {
        Err(Error::NotHls)
    }
    fn select_audio(&mut self, _choice: Option<usize>, _cx: &mut Cx<'_>) -> Result<(), Error> {
        Err(Error::NotHls)
    }
}

/// What a source with its own engine has queued to say, and the wake it last armed: an earlier
/// wake that is still to fire is not repeated.
#[derive(Default)]
pub(crate) struct Out {
    pub(crate) read: Option<Said>,
    pub(crate) events: VecDeque<Event>,
    pub(crate) actions: VecDeque<Action>,
    pub(crate) after: VecDeque<Said>,
    pub(crate) wake: WakeSlot,
}

impl Out {
    /// The next thing to say: the read, then the events, then the actions (the wake for
    /// `deadline` among them), then what comes after.
    pub(crate) fn next(&mut self, now: Instant, deadline: Option<Instant>) -> Option<Said> {
        if let Some(read) = self.read.take() {
            return Some(read);
        }
        if let Some(event) = self.events.pop_front() {
            return Some(Said::on_connection(event));
        }
        if let Some(deadline) = deadline
            && let Some(wake) = self.wake.arm(now, deadline)
        {
            self.actions.push_back(wake);
        }
        let action = self.actions.pop_front().map(Said::Do);
        action.or_else(|| self.after.pop_front())
    }
}

/// What a pull of segments last said about its playout and its requests.
#[derive(Default)]
pub(crate) struct Told {
    read: Option<Said>,
    playout: Option<Liveness>,
    in_flight: u64,
}

impl Told {
    /// Bytes of a response body arrived: said before anything else, none of them media.
    pub(crate) fn read(&mut self, payload: usize) {
        self.read = Some(Said::Bytes { payload, media: 0 });
    }

    /// The pull restarted its playlists: said before anything else.
    pub(crate) fn restarted(&mut self) {
        self.read = Some(Said::Restarted);
    }

    /// The next thing a pull says: its playout and what is in flight before its events.
    pub(crate) fn next(
        &mut self,
        playout: Liveness,
        in_flight: u64,
        actions: &mut VecDeque<Action>,
        events: &mut VecDeque<Event>,
    ) -> Option<Said> {
        if let Some(read) = self.read.take() {
            return Some(read);
        }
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
