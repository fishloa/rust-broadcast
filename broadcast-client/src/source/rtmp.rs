//! RTMP pull source: `rtmp://` and `rtmps://` play over one TCP connection the host opens, on
//! `rtmp-runtime`'s engine `rtmp_runtime::engine::Client` in play mode (Adobe RTMP 1.0 7.2.1.1
//! `connect`, 7.2.1.3 `createStream`, 7.2.2.1 `play`), driven through the engine contract
//! (`broadcast_net::connection`).
//!
//! No RTMP wire format is written here: the client returns FLV tags, which
//! [`transmux::StreamingFlvDemux`] turns into tracks and samples. The start, stall, backoff and
//! reconnect rules are those of [`crate::tshttp::TsHttpPolicy`], the demux-free policy core of the
//! TS-over-HTTP source: `Open` becomes a `TcpConnect`, a connected socket plays the part of the
//! `200` response, `Abort` becomes a `Close` and `Reconnect` a `WakeAt`.
//!
//! Spec: `private/specs-verified/rtmp/rtmp-runtime/rtmp.md` (sections 7.1 to 7.2.1 for the command
//! flow, 6.7 for the user control events the client answers).

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::time::Duration;

use http::{HeaderMap, StatusCode};

use crate::bounds::RtmpPlayBounds;
use crate::tshttp::TsHttpConfig as TsConfig;
use crate::tshttp::TsHttpPolicy;
use broadcast_core::ids::TrackId;
use rtmp_runtime::client::{ClientEvent, ClientMode, RtmpClientConfig};
use rtmp_runtime::target::RtmpTarget;
use transmux::{DemuxEvent, StreamingFlvDemux, TrackSpec};
use url::{Host, Url};

use broadcast_net::connection::{Action as EngineAction, Connection};
use rtmp_runtime::engine::{
    Bounds as EngineBounds, Client as Engine, ClientEvent as EngineEvent,
    Disconnect as EngineDisconnect, Timings,
};

use crate::ConnId;
use crate::error::{Error, TransportError};
use crate::events::{Action, ErrorKind, Event, Status};
use crate::source::api::{Arrived, Facts, Source};
use crate::source::fetch::deadline;
use broadcast_auth::AuthState;
use broadcast_core::stage::Instant;

pub(crate) const SCHEME_RTMP: &str = "rtmp";
pub(crate) const SCHEME_RTMPS: &str = "rtmps";
const FIRST_CONN_ID: u32 = 1;
const STATUS_STREAM_NOT_FOUND: &str = "NetStream.Play.StreamNotFound";

/// The parsed target: [`rtmp_runtime::target::RtmpTarget`] (which owns the RTMP URL grammar:
/// `rtmp`/`rtmps`, default ports, percent-decoding) with the host as the text a connect
/// action carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Target {
    pub(crate) host: String,
    pub(crate) port: u16,
    pub(crate) tls: bool,
    pub(crate) app: String,
    pub(crate) stream: String,
    pub(crate) tc_url: String,
}

pub(crate) fn parse_target(url: &Url) -> Result<Target, Error> {
    let target = RtmpTarget::parse(url.as_str()).map_err(|e| Error::InvalidUrl(e.to_string()))?;
    let host = match &target.host {
        Host::Domain(d) => d.clone(),
        Host::Ipv4(a) => a.to_string(),
        Host::Ipv6(a) => a.to_string(),
    };
    let tc_url = target.tc_url().to_owned();
    Ok(Target {
        host,
        port: target.port,
        tls: target.tls,
        app: target.app,
        stream: target.stream_key,
        tc_url,
    })
}

fn sanitize_code(code: &str, max_bytes: usize) -> String {
    let mut out = String::new();
    for ch in code.chars().filter(|c| !c.is_control()) {
        if out.len() + ch.len_utf8() > max_bytes {
            break;
        }
        out.push(ch);
    }
    out
}

pub(crate) struct RtmpSource {
    target: Target,
    policy: TsHttpPolicy,
    demux: StreamingFlvDemux,
    client: Option<Engine>,
    conn: Option<ConnId>,
    next_conn: u32,
    recorded: bool,
    media_mark: u64,
    demux_fed: bool,
    tracks: BTreeMap<TrackId, TrackSpec>,
    tracks_dirty: bool,
    seen_first_sample: bool,
    connection_count: u32,
    stalled: bool,
    failure_announced: bool,
    ended: bool,
    closed: bool,
    wake_pending: Option<Instant>,
    now: Instant,
    actions: VecDeque<Action>,
    events: VecDeque<Event>,
    /// What each report from the RTMP session means (the one policy every
    /// source is configured from).
    max_refused_reason_bytes: usize,
    play: RtmpPlayBounds,
    profile: broadcast_core::Profile,
}

impl RtmpSource {
    pub(crate) fn new(
        url: &Url,
        cfg: &TsConfig,
        play: RtmpPlayBounds,
        profile: broadcast_core::Profile,
        now: Instant,
    ) -> Result<Self, Error> {
        let target = parse_target(url)?;
        let policy = TsHttpPolicy::new(url.as_str(), cfg.clone(), now)
            .map_err(|e| Error::InvalidConfig(crate::error::ConfigField::TsHttp(e)))?;
        let mut source = Self {
            target,
            policy,
            demux: StreamingFlvDemux::new(play.flv.with_amf0(play.limits.amf0)),
            play,
            profile,
            client: None,
            conn: None,
            next_conn: FIRST_CONN_ID,
            recorded: false,
            media_mark: 0,
            demux_fed: false,
            tracks: BTreeMap::new(),
            tracks_dirty: false,
            seen_first_sample: false,
            connection_count: 0,
            stalled: false,
            failure_announced: false,
            ended: false,
            closed: false,
            wake_pending: None,
            now,
            actions: VecDeque::new(),
            events: VecDeque::new(),
            max_refused_reason_bytes: cfg.max_refused_reason_bytes,
        };
        source.pump_policy(now);
        Ok(source)
    }

    /// Drains the RTMP engine on `conn`: the bytes it queued, then its events.
    fn pump_engine(&mut self, conn: ConnId, now: Instant) {
        loop {
            let Some(client) = self.client.as_mut() else {
                return;
            };
            while let Some(action) = Connection::poll(client, now) {
                if let EngineAction::Send(bytes) = action {
                    self.actions.push_back(Action::Send { conn, bytes });
                }
            }
            let Some(event) = Connection::next_event(client) else {
                break;
            };
            let connected = match event {
                EngineEvent::Session(event) => Ok(self.on_client_event(event, now)),
                EngineEvent::Disconnected(reason) => {
                    Err(!matches!(reason, EngineDisconnect::Closed))
                }
                _ => Ok(true),
            };
            match connected {
                Ok(true) => {}
                Ok(false) => return,
                Err(error) => {
                    self.engine_ended(conn, error, now);
                    return;
                }
            }
        }
    }

    /// The engine ended the connection itself: close it and take it from there as a lost one.
    fn engine_ended(&mut self, conn: ConnId, error: bool, now: Instant) {
        if self.conn != Some(conn) {
            return;
        }
        self.conn = None;
        self.client = None;
        self.actions.push_back(Action::Close { conn });
        self.flush_demux(now);
        if error {
            self.policy.on_failure(now);
        } else {
            self.policy.on_eof(now);
        }
        self.pump_policy(now);
    }

    /// One event of the RTMP session. `false` when it ended the connection.
    fn on_client_event(&mut self, event: ClientEvent, now: Instant) -> bool {
        match event {
            ClientEvent::Playing { recorded } => self.recorded = recorded,
            ClientEvent::Media { flv } => {
                self.demux_fed = true;
                if self.demux.feed(&flv).is_err() {
                    self.lose_connection(true, now);
                    return false;
                }
            }
            ClientEvent::Error { code, .. } => {
                self.refused(&code, now);
                return false;
            }
            ClientEvent::StreamEnded => {
                self.stream_ended(now);
                return false;
            }
            ClientEvent::Damage(damage) => self.events.push_back(Event::Damage(*damage)),
            _ => {}
        }
        true
    }

    fn client_config(&self) -> RtmpClientConfig {
        let mut config = RtmpClientConfig::for_profile(self.profile)
            .with_limits(self.play.limits)
            .with_chunk_size(self.play.chunk_size)
            .with_window_ack_size(self.play.window_ack_size)
            .with_play_buffer(self.play.play_buffer)
            .with_enhanced(Some(transmux::flv_reader_caps()));
        config.mode = ClientMode::Play;
        config.app.clone_from(&self.target.app);
        config.stream_key.clone_from(&self.target.stream);
        config.tc_url = Some(self.target.tc_url.clone());
        config
    }

    fn alloc_conn(&mut self) -> ConnId {
        loop {
            let candidate = self.next_conn;
            self.next_conn = candidate.checked_add(1).unwrap_or(FIRST_CONN_ID);
            if Some(ConnId::new(candidate)) != self.conn {
                return ConnId::new(candidate);
            }
        }
    }

    fn drop_connection(&mut self) {
        if let Some(conn) = self.conn.take() {
            self.actions.push_back(Action::Close { conn });
        }
        self.client = None;
    }

    fn flush_demux(&mut self, now: Instant) {
        if self.demux_fed
            && let Err(error) = self.demux.finish()
        {
            self.events.push_back(Event::Status(Status::DemuxError {
                reason: error.to_string(),
            }));
        }
        if self.drain_demux() {
            self.policy.on_sample(now);
        }
    }

    fn drain_demux(&mut self) -> bool {
        let mut sampled = false;
        while let Some(ev) = self.demux.poll_event() {
            sampled |= matches!(ev, DemuxEvent::Sample { .. });
            self.policy
                .push_event(crate::tshttp::Event::Demux(Box::new(ev)));
        }
        sampled
    }

    fn lose_connection(&mut self, error: bool, now: Instant) {
        self.drop_connection();
        self.flush_demux(now);
        if error {
            self.policy.on_failure(now);
        } else {
            self.policy.on_eof(now);
        }
        self.pump_policy(now);
    }

    fn refused(&mut self, code: &str, now: Instant) {
        if code == STATUS_STREAM_NOT_FOUND {
            self.events.push_back(Event::Status(Status::NotFound));
        } else {
            self.events.push_back(Event::Error {
                kind: ErrorKind::RtmpStatus {
                    code: sanitize_code(code, self.max_refused_reason_bytes),
                },
                fatal: false,
            });
        }
        self.lose_connection(true, now);
    }

    fn stream_ended(&mut self, now: Instant) {
        if !self.recorded {
            self.lose_connection(false, now);
            return;
        }
        self.drop_connection();
        self.flush_demux(now);
        self.pump_policy(now);
        self.drain_pending_tracks();
        self.events.push_back(Event::Status(Status::Ended));
        self.ended = true;
    }

    fn drain_pending_tracks(&mut self) {
        if self.tracks_dirty {
            self.announce_tracks();
        }
    }

    fn announce_tracks(&mut self) {
        let specs: Vec<TrackSpec> = self.tracks.values().cloned().collect();
        self.events.push_back(Event::Tracks(specs));
        self.tracks_dirty = false;
    }

    fn pump_policy(&mut self, now: Instant) {
        loop {
            let mut progressed = false;
            while let Some(event) = self.policy.next_event() {
                progressed = true;
                self.map_event(event);
            }
            while let Some(action) = self.policy.poll() {
                progressed = true;
                self.map_action(action, now);
            }
            if !progressed {
                break;
            }
        }
    }

    fn map_action(&mut self, action: crate::tshttp::Action, now: Instant) {
        match action {
            crate::tshttp::Action::Open { .. } => {
                self.drop_connection();
                self.demux = StreamingFlvDemux::new(self.play.flv.with_amf0(self.play.limits.amf0));
                self.demux_fed = false;
                self.recorded = false;
                self.client = None;
                let conn = self.alloc_conn();
                self.conn = Some(conn);
                self.actions.push_back(Action::TcpConnect {
                    conn,
                    host: self.target.host.clone(),
                    port: self.target.port,
                    tls: self.target.tls,
                    identity: None,
                });
            }
            crate::tshttp::Action::Abort => self.drop_connection(),
            crate::tshttp::Action::Reconnect { after } => {
                if self.failure_announced {
                    self.failure_announced = false;
                } else {
                    self.events
                        .push_back(Event::Status(Status::Reconnecting { attempt: 0 }));
                }
                // A deadline past the end of the clock can never be reached: no wake for it.
                if let Some(at) = deadline(now, after) {
                    self.actions.push_back(Action::WakeAt(at));
                }
            }
        }
    }

    fn map_event(&mut self, event: crate::tshttp::Event) {
        match event {
            crate::tshttp::Event::Connected => {
                self.tracks.clear();
                self.tracks_dirty = true;
                self.connection_count = self.connection_count.saturating_add(1);
                if self.connection_count > 1 {
                    self.events.push_back(Event::Discontinuity);
                }
                self.events.push_back(Event::Status(Status::Establishing));
                self.seen_first_sample = false;
                self.stalled = false;
            }
            crate::tshttp::Event::Demux(ev) => match *ev {
                DemuxEvent::TrackAdded(spec) | DemuxEvent::TrackUpdated(spec) => {
                    self.tracks.insert(spec.track_id, spec);
                    self.tracks_dirty = true;
                }
                DemuxEvent::Damage(damage) => self.events.push_back(Event::Damage(damage)),
                DemuxEvent::TrackRemoved { track_id, .. } => {
                    self.tracks.remove(&track_id);
                    self.tracks_dirty = true;
                }
                DemuxEvent::Sample {
                    track_id, sample, ..
                } => {
                    if !self.seen_first_sample {
                        self.seen_first_sample = true;
                        if self.tracks_dirty {
                            self.announce_tracks();
                        }
                        self.events.push_back(Event::Status(Status::Live));
                    } else if self.tracks_dirty {
                        self.announce_tracks();
                    }
                    if self.stalled {
                        self.stalled = false;
                        self.events.push_back(Event::Status(Status::Live));
                    }
                    self.events.push_back(Event::Sample {
                        track: track_id,
                        sample,
                        join: None,
                    });
                }
                DemuxEvent::DisplayChanged {
                    track_id,
                    display,
                    pts,
                    ..
                } => {
                    if self.tracks_dirty {
                        self.announce_tracks();
                    }
                    self.events.push_back(Event::DisplayChanged {
                        track: track_id,
                        pts,
                        display,
                    });
                }
                _ => {}
            },
            crate::tshttp::Event::StallNotice { stalled } => {
                self.events
                    .push_back(Event::Status(Status::Stalled { stalled }));
                self.stalled = true;
            }
            crate::tshttp::Event::ConnectionLost { cause } => {
                self.events.push_back(Event::ConnectionLost { cause });
            }
            crate::tshttp::Event::Reconnecting { attempt } => {
                self.failure_announced = true;
                self.events
                    .push_back(Event::Status(Status::Reconnecting { attempt }));
            }
            crate::tshttp::Event::NotFound => {
                self.events.push_back(Event::Status(Status::NotFound));
            }
            crate::tshttp::Event::Starved(kind) => {
                self.events.push_back(Event::Starved(kind));
            }
            crate::tshttp::Event::GaveUp { attempts } => {
                self.events.push_back(Event::Error {
                    kind: crate::ErrorKind::ReconnectAttemptsExhausted { attempts },
                    fatal: true,
                });
            }
            _ => {}
        }
    }
}

impl Source for RtmpSource {
    fn facts(&self) -> Facts {
        Facts {
            segments: false,
            paced: false,
        }
    }

    fn set_read_paused(&mut self, _paused: bool, _now: Instant) {}

    fn take_actions(&mut self) -> VecDeque<Action> {
        core::mem::take(&mut self.actions)
    }

    fn take_events(&mut self) -> VecDeque<Event> {
        core::mem::take(&mut self.events)
    }

    fn conns(&self) -> Vec<ConnId> {
        self.conn.into_iter().collect()
    }

    fn poll(&mut self, now: Instant, _auth: &mut AuthState) {
        if self.closed || self.ended {
            return;
        }
        self.now = now;
        let demux = &mut self.demux;
        let mut finish_error = None;
        let fed = self.demux_fed;
        self.policy.on_deadline_with(now, |events| {
            if fed && let Err(error) = demux.finish() {
                finish_error = Some(error.to_string());
            }
            let mut sampled = false;
            while let Some(ev) = demux.poll_event() {
                sampled |= matches!(ev, DemuxEvent::Sample { .. });
                events.push_back(crate::tshttp::Event::Demux(Box::new(ev)));
            }
            sampled
        });
        if let Some(reason) = finish_error {
            self.events
                .push_back(Event::Status(Status::DemuxError { reason }));
        }
        self.pump_policy(now);
    }

    fn on_connected(&mut self, conn: ConnId, now: Instant) {
        if self.closed || self.ended || self.conn != Some(conn) || self.client.is_some() {
            return;
        }
        self.now = now;
        // The engine's own timers are off: the start, stall and reconnect timers are the policy's.
        let mut client = Engine::new(
            self.client_config(),
            Timings::for_profile(self.profile)
                .with_handshake(Duration::ZERO)
                .with_read_idle(Duration::ZERO),
            EngineBounds::for_profile(self.profile),
        )
        .with_mode(ClientMode::Play);
        if client.on_connected(now).is_err() {
            return;
        }
        self.client = Some(client);
        self.policy
            .on_response(StatusCode::OK, &HeaderMap::new(), now);
        self.pump_engine(conn, now);
        self.pump_policy(now);
    }

    fn on_data(
        &mut self,
        conn: ConnId,
        bytes: &[u8],
        now: Instant,
        _auth: &mut AuthState,
    ) -> Arrived {
        let arrived = Arrived {
            chunk: bytes.len(),
            ..Arrived::default()
        };
        if self.closed || self.ended || self.conn != Some(conn) {
            return arrived;
        }
        self.now = now;
        let Some(client) = self.client.as_mut() else {
            return arrived;
        };
        Connection::on_data(client, bytes, now);
        self.pump_engine(conn, now);
        if self.client.is_none() {
            return arrived;
        }
        let sampled = self.drain_demux();
        let media_bytes = self
            .client
            .as_ref()
            .map_or(self.media_mark, |c| c.session().media_bytes_received());
        let progressed = media_bytes > self.media_mark;
        self.media_mark = media_bytes;
        if progressed || sampled {
            self.policy.on_bytes(bytes.len(), now, sampled);
        }
        self.pump_policy(now);
        arrived
    }

    /// Whether the live connection ended and the next connection's media will be preceded by
    /// [`Event::Discontinuity`].
    fn on_closed(
        &mut self,
        conn: ConnId,
        error: Option<&TransportError>,
        now: Instant,
        _auth: &mut AuthState,
    ) -> bool {
        if self.closed || self.ended || self.conn != Some(conn) {
            return false;
        }
        self.now = now;
        self.conn = None;
        self.client = None;
        self.flush_demux(now);
        if error.is_some() {
            self.policy.on_failure(now);
        } else {
            self.policy.on_eof(now);
        }
        self.pump_policy(now);
        self.connection_count > 0
    }

    fn reconnect(&mut self, now: Instant, _auth: &mut AuthState) {
        if self.closed {
            return;
        }
        self.now = now;
        self.ended = false;
        self.flush_demux(now);
        self.policy.reconnect(now);
        self.pump_policy(now);
    }

    fn close(&mut self) -> VecDeque<Action> {
        if !self.closed {
            self.closed = true;
            self.drop_connection();
        }
        VecDeque::new()
    }

    fn sync_wake(&mut self, now: Instant) {
        if self.closed || self.ended {
            return;
        }
        let Some(deadline) = self.policy.next_deadline() else {
            return;
        };
        let outstanding = self
            .wake_pending
            .is_some_and(|w| w == deadline || (w > now && w < deadline));
        if !outstanding {
            self.actions.push_back(Action::WakeAt(deadline));
            self.wake_pending = Some(deadline);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tshttp::Event as TsEvent;
    use test_harness::collect::Collected as Media;
    use transmux::EventProvenance;

    fn at(us: u64) -> Instant {
        Instant::from_micros(us)
    }

    fn auth() -> AuthState {
        AuthState::new(
            Url::parse("rtmp://origin.test/live/cam1").expect("url"),
            Vec::new(),
            crate::test_support::config().auth_limits,
        )
    }

    fn rtmp_source() -> RtmpSource {
        let url = Url::parse("rtmp://origin.test/live/cam1").expect("url");
        RtmpSource::new(
            &url,
            &crate::test_support::ts_http_config(),
            crate::test_support::rtmp_play_bounds(),
            broadcast_core::Profile::Headend,
            at(0),
        )
        .expect("source")
    }

    fn trailer_spec() -> TrackSpec {
        let data = test_fixtures::read("flv/av.flv");
        let media: Media = test_harness::collect::media_from_flv(&data[..]).expect("direct demux");
        media.tracks[0].spec.clone()
    }

    #[test]
    fn on_connected_from_another_connection_or_a_repeat_is_ignored() {
        let mut source = rtmp_source();
        let conn = source.conn.expect("a connecting socket");
        source.take_actions();
        source.on_connected(ConnId::new(conn.0 + 1), at(0));
        assert!(
            source.take_actions().is_empty(),
            "another connection must not start a handshake"
        );
        source.on_connected(conn, at(0));
        assert!(
            !source.take_actions().is_empty(),
            "the connecting socket sends the handshake"
        );
        source.on_connected(conn, at(0));
        assert!(
            source.take_actions().is_empty(),
            "a repeated on_connected is ignored once the handshake is under way"
        );
    }

    #[test]
    fn on_data_and_on_closed_from_another_connection_are_ignored() {
        let mut source = rtmp_source();
        let conn = source.conn.expect("a connecting socket");
        source.on_connected(conn, at(0));
        source.take_actions();
        source.on_data(ConnId::new(conn.0 + 1), &[0xFF; 8], at(0), &mut auth());
        assert!(
            source.take_actions().is_empty(),
            "another connection's bytes"
        );
        assert_eq!(source.conn, Some(conn));
        source.on_closed(ConnId::new(conn.0 + 1), None, at(0), &mut auth());
        assert_eq!(source.conn, Some(conn), "another connection's close");
    }

    #[test]
    fn events_after_the_stream_ended_are_ignored() {
        let mut source = rtmp_source();
        let conn = source.conn.expect("a connecting socket");
        source.ended = true;
        source.client = None;
        source.take_actions();
        source.on_connected(conn, at(0));
        assert!(
            source.take_actions().is_empty(),
            "an ended stream starts no handshake"
        );

        let mut source = rtmp_source();
        let conn = source.conn.expect("a connecting socket");
        source.on_connected(conn, at(0));
        source.take_actions();
        source.ended = true;
        source.now = Instant::ZERO;
        source.on_data(conn, &[0xFF; 8], at(12_345), &mut auth());
        assert_eq!(source.now, Instant::ZERO, "an ended stream ignores bytes");

        let mut source = rtmp_source();
        let conn = source.conn.expect("a connecting socket");
        source.ended = true;
        assert!(!source.on_closed(conn, None, at(0), &mut auth()));
        assert_eq!(source.conn, Some(conn), "an ended stream keeps no close");
    }

    #[test]
    fn on_closed_reports_established_only_after_a_connection_completed() {
        let mut source = rtmp_source();
        let conn = source.conn.expect("a connecting socket");
        assert!(
            !source.on_closed(conn, None, at(0), &mut auth()),
            "nothing established yet"
        );
        let mut source = rtmp_source();
        let conn = source.conn.expect("a connecting socket");
        source.map_event(TsEvent::Connected);
        assert!(
            source.on_closed(conn, None, at(0), &mut auth()),
            "a completed connection ended"
        );
    }

    #[test]
    fn a_removed_track_leaves_the_announced_set() {
        let mut source = rtmp_source();
        source.take_events();
        let spec = trailer_spec();
        let track = spec.track_id;
        source.tracks.insert(track, spec);
        source.tracks_dirty = false;
        source.map_event(TsEvent::Demux(Box::new(DemuxEvent::track_removed(
            track,
            EventProvenance::default(),
        ))));
        assert!(source.tracks.is_empty(), "the removed track is gone");
        assert!(source.tracks_dirty, "the set must be re-announced");
    }

    #[test]
    fn a_display_size_change_reaches_the_host() {
        use std::sync::Arc;
        use transmux::{DisplayChangeSet, DisplayInfo};

        let mut source = rtmp_source();
        source.take_events();
        let track = TrackId::new(1);
        source.map_event(TsEvent::Demux(Box::new(DemuxEvent::display_changed(
            track,
            Arc::new(DisplayInfo::new(None)),
            DisplayChangeSet::default(),
            None,
            Some(42),
            true,
            EventProvenance::default(),
        ))));
        assert!(source.take_events().iter().any(|e| matches!(
            e,
            Event::DisplayChanged { track: t, pts: Some(42), .. } if *t == track
        )));
    }

    #[test]
    fn drain_pending_tracks_announces_tracks_learned_just_before_the_end() {
        let mut source = rtmp_source();
        source.take_events();
        source
            .tracks
            .insert(trailer_spec().track_id, trailer_spec());
        source.tracks_dirty = true;
        source.drain_pending_tracks();
        let events = source.take_events();
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::Tracks(specs) if !specs.is_empty())),
            "the pending tracks are announced"
        );
        assert!(!source.tracks_dirty);
    }

    fn wakes(source: &mut RtmpSource) -> Vec<Instant> {
        source
            .take_actions()
            .iter()
            .filter_map(|a| match a {
                Action::WakeAt(t) => Some(*t),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn sync_wake_arms_once_and_keeps_the_earlier_deadline() {
        let mut source = rtmp_source();
        source.take_actions();
        let deadline = source.policy.next_deadline().expect("a deadline");
        source.wake_pending = None;
        source.sync_wake(at(0));
        assert_eq!(wakes(&mut source), vec![deadline]);
        source.sync_wake(at(0));
        assert!(
            wakes(&mut source).is_empty(),
            "an outstanding wake is not re-armed"
        );
        source.wake_pending = deadline.checked_add(Duration::from_secs(1));
        source.sync_wake(at(0));
        assert_eq!(
            wakes(&mut source),
            vec![deadline],
            "an earlier deadline replaces the later outstanding one"
        );
        source.wake_pending = Some(Instant::ZERO);
        source.sync_wake(at(0));
        assert_eq!(
            wakes(&mut source),
            vec![deadline],
            "a wake at the current instant is not outstanding"
        );
        source.wake_pending = Some(Instant::from_micros(5));
        source.sync_wake(at(10));
        assert_eq!(
            wakes(&mut source),
            vec![deadline],
            "a wake already in the past is not outstanding"
        );
        source.wake_pending = deadline.checked_sub(Duration::from_nanos(1));
        source.sync_wake(at(0));
        assert!(
            wakes(&mut source).is_empty(),
            "an outstanding wake before the deadline is not re-armed"
        );
    }

    #[test]
    fn sync_wake_emits_nothing_after_the_source_closed() {
        let mut source = rtmp_source();
        source.take_actions();
        source.closed = true;
        source.wake_pending = None;
        source.sync_wake(at(0));
        assert!(wakes(&mut source).is_empty(), "a closed source never wakes");
    }

    #[test]
    fn an_exhausted_reconnect_budget_is_a_fatal_error() {
        let mut source = rtmp_source();
        source.take_events();
        source.map_event(TsEvent::GaveUp { attempts: 2 });
        assert!(source.take_events().iter().any(|e| matches!(
            e,
            Event::Error {
                kind: ErrorKind::ReconnectAttemptsExhausted { attempts: 2 },
                fatal: true,
            }
        )));
    }
}
