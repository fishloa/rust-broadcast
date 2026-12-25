//! The two segment-pull session cores (HLS and DASH) behind one interface, so the session drives
//! either through the same callbacks.

use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::time::Duration;

use http::{HeaderMap, StatusCode};

use crate::ConnId;
use crate::error::{Error, TransportError};
use crate::events::{Action, Event};
use crate::playout::Source;
use crate::source::dash::DashSource;
use crate::source::hls_session::HlsSession;
use crate::source::smooth::SmoothSource;
use broadcast_auth::AuthState;
use broadcast_core::stage::Instant;
use broadcast_net::mono_utc::MonoUtc;

/// Segment durations between two live segments: one to produce the next, one to list it.
const LIVE_SEGMENT_DURATIONS: u32 = 2;

pub(crate) enum Adaptive {
    Hls(Box<HlsSession>),
    Dash(Box<DashSource>),
    Smooth(Box<SmoothSource>),
}

impl Adaptive {
    pub(crate) fn playout_source(&self) -> Source {
        match self {
            Self::Hls(s) => s.playout_source(),
            Self::Dash(s) => s.playout_source(),
            Self::Smooth(s) => s.playout_source(),
        }
    }

    pub(crate) fn take_actions(&mut self) -> VecDeque<Action> {
        match self {
            Self::Hls(s) => s.take_actions(),
            Self::Dash(s) => s.take_actions(),
            Self::Smooth(s) => s.take_actions(),
        }
    }

    pub(crate) fn take_events(&mut self) -> VecDeque<Event> {
        match self {
            Self::Hls(s) => s.take_events(),
            Self::Dash(s) => s.take_events(),
            Self::Smooth(s) => s.take_events(),
        }
    }

    pub(crate) fn conns(&self) -> Vec<ConnId> {
        match self {
            Self::Hls(s) => s.conns(),
            Self::Dash(s) => s.conns(),
            Self::Smooth(s) => s.conns(),
        }
    }

    pub(crate) fn poll(&mut self, now: u64, auth: &mut AuthState) {
        match self {
            Self::Hls(s) => s.poll(now, auth),
            Self::Dash(s) => s.poll(now, auth),
            Self::Smooth(s) => s.poll(now, auth),
        }
    }

    pub(crate) fn on_response(
        &mut self,
        conn: ConnId,
        status: StatusCode,
        headers: &HeaderMap,
        now: u64,
        wall: Option<&MonoUtc>,
        auth: &mut AuthState,
    ) {
        match self {
            Self::Hls(s) => s.on_response(conn, status, headers, now, wall, auth),
            Self::Dash(s) => s.on_response(conn, status, headers, now, wall, auth),
            Self::Smooth(s) => s.on_response(conn, status, headers, now, wall, auth),
        }
    }

    pub(crate) fn on_data(&mut self, conn: ConnId, bytes: &[u8], now: u64, auth: &mut AuthState) {
        match self {
            Self::Hls(s) => s.on_data(conn, bytes, now, auth),
            Self::Dash(s) => s.on_data(conn, bytes, now, auth),
            Self::Smooth(s) => s.on_data(conn, bytes, now, auth),
        }
    }

    pub(crate) fn on_closed(
        &mut self,
        conn: ConnId,
        error: Option<&TransportError>,
        now: u64,
        auth: &mut AuthState,
    ) {
        match self {
            Self::Hls(s) => s.on_closed(conn, error, now, auth),
            Self::Dash(s) => s.on_closed(conn, error, now, auth),
            Self::Smooth(s) => s.on_closed(conn, error, now, auth),
        }
    }

    pub(crate) fn resume(&mut self, now: u64, auth: &mut AuthState) {
        match self {
            Self::Hls(s) => s.resume(now, auth),
            Self::Dash(s) => s.resume(now, auth),
            Self::Smooth(s) => s.resume(now, auth),
        }
    }

    pub(crate) fn reconnect(&mut self, now: u64, auth: &mut AuthState) {
        match self {
            Self::Hls(s) => s.reconnect(now, auth),
            Self::Dash(s) => s.reconnect(now, auth),
            Self::Smooth(s) => s.reconnect(now, auth),
        }
    }

    /// Hold or release new segment/fragment fetches for the read-ahead gate. A request already in
    /// flight completes; the session's next poll of the source issues the held ones.
    pub(crate) fn set_read_paused(&mut self, paused: bool) {
        match self {
            Self::Hls(s) => s.set_read_paused(paused),
            Self::Dash(s) => s.set_read_paused(paused),
            Self::Smooth(s) => s.set_read_paused(paused),
        }
    }

    /// Bytes held of media segments whose samples are still to come: the bodies arriving now, and
    /// the finished ones that wait for them. Zero when no media request is in flight, so that
    /// bytes which wait for a request the gate itself holds back never keep it closed.
    pub(crate) fn media_bytes_in_flight(&self) -> u64 {
        match self {
            Self::Hls(s) => s.media_bytes_in_flight(),
            Self::Dash(s) => s.media_bytes_in_flight(),
            Self::Smooth(s) => s.media_bytes_in_flight(),
        }
    }

    /// Whether `conn` is delivering the body of a media segment, part or fragment.
    pub(crate) fn delivers_payload(&self, conn: ConnId) -> bool {
        match self {
            Self::Hls(s) => s.delivers_payload(conn),
            Self::Dash(s) => s.delivers_payload(conn),
            Self::Smooth(s) => s.delivers_payload(conn),
        }
    }

    /// Whether a manifest, playlist, initialization segment, index, key or clock body is arriving.
    pub(crate) fn control_body_open(&self) -> bool {
        match self {
            Self::Hls(s) => s.control_body_open(),
            Self::Dash(s) => s.control_body_open(),
            Self::Smooth(s) => s.control_body_open(),
        }
    }

    /// How long after one live segment the next one is due: it is produced in one segment
    /// duration, and listed by the manifest reloads in at most another (RFC 8216 section 6.3.4
    /// reloads an unchanged playlist after half the Target Duration).
    pub(crate) fn segment_gap(&self) -> Duration {
        let stated = match self.playout_source() {
            Source::Live {
                target_duration_secs,
            } => target_duration_secs.map(|secs| Duration::from_secs(secs.into())),
            Source::Vod => return Duration::ZERO,
        };
        let fragment = match self {
            Self::Smooth(s) => s.fragment_duration(),
            _ => None,
        };
        stated
            .or(fragment)
            .unwrap_or_default()
            .saturating_mul(LIVE_SEGMENT_DURATIONS)
    }

    pub(crate) fn is_ended(&self) -> bool {
        match self {
            Self::Hls(s) => s.is_ended(),
            Self::Dash(s) => s.is_ended(),
            Self::Smooth(s) => s.is_ended(),
        }
    }

    pub(crate) fn select_variant(
        &mut self,
        index: usize,
        now: u64,
        auth: &mut AuthState,
    ) -> Result<(), Error> {
        match self {
            Self::Hls(s) => s.select_variant(index, now, auth),
            Self::Dash(s) => s.select_variant(index, now, auth),
            Self::Smooth(s) => s.select_variant(index, now, auth),
        }
    }

    pub(crate) fn select_audio(
        &mut self,
        choice: Option<usize>,
        now: u64,
        auth: &mut AuthState,
    ) -> Result<(), Error> {
        match self {
            Self::Hls(s) => s.select_audio(choice, now, auth),
            Self::Dash(s) => s.select_audio(choice, now, auth),
            Self::Smooth(s) => s.select_audio(choice, now, auth),
        }
    }

    pub(crate) fn variant_switch_restarts_playout(&self) -> bool {
        matches!(self, Self::Hls(_))
    }

    pub(crate) fn set_cmcd(
        &mut self,
        session: Option<String>,
        values: Option<dash_runtime::cmcd::CmcdPayload>,
    ) {
        if let Self::Dash(s) = self {
            s.set_cmcd(session, values);
        }
    }

    pub(crate) fn set_wall_clock(&mut self, now: Instant, unix: jiff::Timestamp) {
        match self {
            Self::Dash(s) => s.set_wall_clock(now, unix),
            Self::Smooth(s) => s.set_wall_clock(
                now.as_micros(),
                u64::try_from(unix.as_microsecond()).unwrap_or(u64::MAX),
            ),
            _ => {}
        }
    }
}
