//! The two segment-pull session cores (HLS and DASH) behind one interface, so the session drives
//! either through the same callbacks.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use http::{HeaderMap, StatusCode};

use crate::ConnId;
use crate::error::{Error, TransportError};
use crate::events::{Action, Event};
use crate::playout::Source as PlayoutSource;
use crate::source::api::{Arrived, Facts, Source};
use crate::source::dash::DashSource;
use crate::source::hls_session::HlsSession;
use crate::source::smooth::SmoothSource;
use broadcast_auth::AuthState;
use broadcast_core::stage::Instant;
use broadcast_net::mono_utc::MonoUtc;

pub(crate) enum Adaptive {
    Hls(Box<HlsSession>),
    Dash(Box<DashSource>),
    Smooth(Box<SmoothSource>),
}

impl Source for Adaptive {
    fn facts(&self) -> Facts {
        Facts {
            segments: true,
            paced: true,
        }
    }

    fn poll(&mut self, now: Instant, auth: &mut AuthState) {
        match self {
            Self::Hls(s) => s.poll(now, auth),
            Self::Dash(s) => s.poll(now, auth),
            Self::Smooth(s) => s.poll(now, auth),
        }
    }

    fn take_actions(&mut self) -> VecDeque<Action> {
        match self {
            Self::Hls(s) => s.take_actions(),
            Self::Dash(s) => s.take_actions(),
            Self::Smooth(s) => s.take_actions(),
        }
    }

    fn take_events(&mut self) -> VecDeque<Event> {
        match self {
            Self::Hls(s) => s.take_events(),
            Self::Dash(s) => s.take_events(),
            Self::Smooth(s) => s.take_events(),
        }
    }

    fn conns(&self) -> Vec<ConnId> {
        match self {
            Self::Hls(s) => s.conns(),
            Self::Dash(s) => s.conns(),
            Self::Smooth(s) => s.conns(),
        }
    }

    fn set_read_paused(&mut self, paused: bool, _now: Instant) {
        match self {
            Self::Hls(s) => s.set_read_paused(paused),
            Self::Dash(s) => s.set_read_paused(paused),
            Self::Smooth(s) => s.set_read_paused(paused),
        }
    }

    fn on_response(
        &mut self,
        conn: ConnId,
        status: StatusCode,
        headers: &HeaderMap,
        now: Instant,
        wall: Option<&MonoUtc>,
        auth: &mut AuthState,
    ) {
        match self {
            Self::Hls(s) => s.on_response(conn, status, headers, now, wall, auth),
            Self::Dash(s) => s.on_response(conn, status, headers, now, wall, auth),
            Self::Smooth(s) => s.on_response(conn, status, headers, now, wall, auth),
        }
    }

    fn on_data(
        &mut self,
        conn: ConnId,
        bytes: &[u8],
        now: Instant,
        auth: &mut AuthState,
    ) -> Arrived {
        match self {
            Self::Hls(s) => s.on_data(conn, bytes, now, auth),
            Self::Dash(s) => s.on_data(conn, bytes, now, auth),
            Self::Smooth(s) => s.on_data(conn, bytes, now, auth),
        }
        Arrived {
            payload: bytes.len(),
            ..Arrived::default()
        }
    }

    fn on_closed(
        &mut self,
        conn: ConnId,
        error: Option<&TransportError>,
        now: Instant,
        auth: &mut AuthState,
    ) -> bool {
        match self {
            Self::Hls(s) => s.on_closed(conn, error, now, auth),
            Self::Dash(s) => s.on_closed(conn, error, now, auth),
            Self::Smooth(s) => s.on_closed(conn, error, now, auth),
        }
        false
    }

    fn on_credentials(&mut self, now: Instant, auth: &mut AuthState, was_waiting: bool) {
        if !was_waiting {
            return;
        }
        match self {
            Self::Hls(s) => s.resume(now, auth),
            Self::Dash(s) => s.resume(now, auth),
            Self::Smooth(s) => s.resume(now, auth),
        }
    }

    fn reconnect(&mut self, now: Instant, auth: &mut AuthState) {
        match self {
            Self::Hls(s) => s.reconnect(now, auth),
            Self::Dash(s) => s.reconnect(now, auth),
            Self::Smooth(s) => s.reconnect(now, auth),
        }
    }

    fn playout_source(&self) -> Option<PlayoutSource> {
        Some(match self {
            Self::Hls(s) => s.playout_source(),
            Self::Dash(s) => s.playout_source(),
            Self::Smooth(s) => s.playout_source(),
        })
    }

    fn media_bytes_in_flight(&self) -> u64 {
        match self {
            Self::Hls(s) => s.media_bytes_in_flight(),
            Self::Dash(s) => s.media_bytes_in_flight(),
            Self::Smooth(s) => s.media_bytes_in_flight(),
        }
    }

    fn select_variant(
        &mut self,
        index: usize,
        now: Instant,
        auth: &mut AuthState,
    ) -> Result<bool, Error> {
        let ended = self.is_ended();
        match self {
            Self::Hls(s) => s.select_variant(index, now, auth)?,
            Self::Dash(s) => s.select_variant(index, now, auth)?,
            Self::Smooth(s) => s.select_variant(index, now, auth)?,
        }
        Ok(!ended && matches!(self, Self::Hls(_)))
    }

    fn select_audio(
        &mut self,
        choice: Option<usize>,
        now: Instant,
        auth: &mut AuthState,
    ) -> Result<(), Error> {
        match self {
            Self::Hls(s) => s.select_audio(choice, now, auth),
            Self::Dash(s) => s.select_audio(choice, now, auth),
            Self::Smooth(s) => s.select_audio(choice, now, auth),
        }
    }

    fn set_cmcd(
        &mut self,
        session: Option<String>,
        values: Option<dash_runtime::cmcd::CmcdPayload>,
    ) {
        if let Self::Dash(s) = self {
            s.set_cmcd(session, values);
        }
    }

    fn set_wall_clock(&mut self, now: Instant, unix: jiff::Timestamp) {
        match self {
            Self::Dash(s) => s.set_wall_clock(now, unix),
            Self::Smooth(s) => s.set_wall_clock(
                now,
                u64::try_from(unix.as_microsecond()).unwrap_or(u64::MAX),
            ),
            Self::Hls(_) => {}
        }
    }
}

impl Adaptive {
    fn is_ended(&self) -> bool {
        match self {
            Self::Hls(s) => s.is_ended(),
            Self::Dash(s) => s.is_ended(),
            Self::Smooth(s) => s.is_ended(),
        }
    }
}
