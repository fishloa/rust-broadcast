//! The one interface the session drives every source through.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use http::{HeaderMap, StatusCode};

use crate::ConnId;
use crate::error::{Error, TransportError};
use crate::events::{Action, Event};
use crate::playout::Source as PlayoutSource;
use broadcast_auth::AuthState;
use broadcast_core::stage::Instant;
use broadcast_net::mono_utc::MonoUtc;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Facts {
    pub segments: bool,
    pub paced: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Arrived {
    pub payload: usize,
    pub media: usize,
    pub chunk: usize,
    pub lost: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RtpCounts {
    pub loss: u64,
    pub malformed: u64,
    pub rtcp: u64,
    pub rtcp_rejected: u64,
}

pub(crate) trait Source: Send {
    fn facts(&self) -> Facts;
    fn poll(&mut self, now: Instant, auth: &mut AuthState);
    fn take_actions(&mut self) -> VecDeque<Action>;
    fn take_events(&mut self) -> VecDeque<Event>;
    fn conns(&self) -> Vec<ConnId>;
    fn media_conn(&self) -> Option<ConnId> {
        None
    }
    fn set_read_paused(&mut self, paused: bool, now: Instant);
    fn on_connected(&mut self, _conn: ConnId, _now: Instant) {}
    fn on_response(
        &mut self,
        _conn: ConnId,
        _status: StatusCode,
        _headers: &HeaderMap,
        _now: Instant,
        _wall: Option<&MonoUtc>,
        _auth: &mut AuthState,
    ) {
    }
    fn on_data(
        &mut self,
        conn: ConnId,
        bytes: &[u8],
        now: Instant,
        auth: &mut AuthState,
    ) -> Arrived;
    fn on_closed(
        &mut self,
        conn: ConnId,
        error: Option<&TransportError>,
        now: Instant,
        auth: &mut AuthState,
    ) -> bool;
    fn on_credentials(&mut self, _now: Instant, _auth: &mut AuthState, _was_waiting: bool) {}
    fn reconnect(&mut self, now: Instant, auth: &mut AuthState);
    fn close(&mut self) -> VecDeque<Action> {
        VecDeque::new()
    }
    fn sync_wake(&mut self, _now: Instant) {}
    fn playout_source(&self) -> Option<PlayoutSource> {
        None
    }
    fn media_bytes_in_flight(&self) -> u64 {
        0
    }
    fn rtp_counts(&self) -> RtpCounts {
        RtpCounts::default()
    }
    fn select_variant(
        &mut self,
        _index: usize,
        _now: Instant,
        _auth: &mut AuthState,
    ) -> Result<bool, Error> {
        Err(Error::NotHls)
    }
    fn select_audio(
        &mut self,
        _choice: Option<usize>,
        _now: Instant,
        _auth: &mut AuthState,
    ) -> Result<(), Error> {
        Err(Error::NotHls)
    }
    fn set_wall_clock(&mut self, _now: Instant, _unix: jiff::Timestamp) {}
    fn set_cmcd(
        &mut self,
        _session: Option<alloc::string::String>,
        _values: Option<dash_runtime::cmcd::CmcdPayload>,
    ) {
    }
}
