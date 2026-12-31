//! Recorded behaviour of the TS-over-HTTP, UDP, RTP and SRT sources: for a series of real
//! sessions, what the session does at every step, as the code is today. Every action and every
//! event the session surfaces is timed with the host clock it came out at (`@<microseconds>
//! ...`), and at the end of each scenario the payload byte counter and the source counters are
//! written down; the recording lives in `golden/client/ts-sources-sessions.txt`. A change to a
//! source shows here, and each difference that is an improvement is written down in the report
//! with its reason. `REGENERATE_CLIENT_TS_SESSIONS=1` rewrites the file (never in CI).

use crate::support::srt_peer::{Cipher, SrtPeer};
use crate::support::srt_sim::SEED;

use core::time::Duration;
use std::fmt::Write as _;

use broadcast_auth::Credentials;
use broadcast_client::{
    Action, Config, ConnId, Event, ReadAhead, Session, SourceKind, SrtEncryption, SrtEntropySeed,
    SrtKeyLength, TransportError,
};
use broadcast_common::clock33::{Clock27, PCR_HZ};
use broadcast_core::Serialize;
use broadcast_core::stage::Instant;
use rtp_packet::{RtpPacket, Ssrc};
use url::Url;

const GOLDEN: &str = "golden/client/ts-sources-sessions.txt";
const REGENERATE_ENV: &str = "REGENERATE_CLIENT_TS_SESSIONS";

const SEC: u64 = 1_000_000;
const MS: u64 = 1_000;
const RUNAWAY_LIMIT: usize = 20_000;
const DIGESTED_TRACKS: u32 = 2;
const HTTP_URL: &str = "http://example.test/live.ts";
const UDP_URL: &str = "udp://127.0.0.1:5004";
const RTP_URL: &str = "rtp://127.0.0.1:5006";
const SRT_URL: &str = "srt://127.0.0.1:9000";
const SRT_PASS: &str = "correct horse battery";
const LATENCY_MS: u16 = 120;
const ONE_WAY_US: u64 = 2_000;
const SRT_TICK_US: u64 = 1_000;
const DATA_STEP_US: u64 = 2_000;
const SSRC: u32 = 0x0A0B_0C0D;
const RTP_TS_STEP: u32 = 90;
const SDP_H264: &str = "v=0\r\no=- 0 0 IN IP4 127.0.0.1\r\ns=-\r\nt=0 0\r\nm=video 0 RTP/AVP 96\r\n\
a=rtpmap:96 H264/90000\r\na=fmtp:96 packetization-mode=1;sprop-parameter-sets=Z0IAKeKQFAe2AtwEBAaQeJEV,aM48gA==\r\n";
const H264_PAYLOAD_TYPE: u8 = 96;
const MP2T_PAYLOAD_TYPE: u8 = 33;

fn at(us: u64) -> Instant {
    Instant::from_micros(us)
}

fn small() -> Vec<u8> {
    test_fixtures::read("ts/h264-aac.ts")
}

fn long() -> Vec<u8> {
    test_fixtures::read("ts/h264-aac-40s.ts")
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn mask_digest(text: &str) -> String {
    const RANDOM: [&str; 4] = [" nonce=\"", "cnonce=\"", "response=\"", "opaque=\""];
    let mut out = String::new();
    let mut rest = text;
    while let Some(offset) = RANDOM
        .iter()
        .filter_map(|name| Some(rest.find(name)? + name.len()))
        .min()
    {
        out.push_str(&rest[..offset]);
        out.push('*');
        rest = &rest[offset..];
        if let Some(close) = rest.find('"') {
            rest = &rest[close..];
        }
    }
    out + rest
}

struct Rec {
    out: String,
}

impl Rec {
    fn new() -> Self {
        Self { out: String::new() }
    }

    fn line(&mut self, now: u64, text: &str) {
        let _ = writeln!(self.out, "@{now} {text}");
    }

    fn action(&mut self, now: u64, action: &Action) {
        match action {
            Action::HttpRequest {
                conn,
                method,
                url,
                headers,
                byte_range,
                ..
            } => {
                let mut names: Vec<&str> = headers.keys().map(|k| k.as_str()).collect();
                names.sort_unstable();
                self.line(
                    now,
                    &format!("http {conn:?} {method} {url} headers={names:?} range={byte_range:?}"),
                );
                for name in ["accept-encoding", "authorization", "cookie", "range"] {
                    for value in headers.get_all(name) {
                        let text = String::from_utf8_lossy(value.as_bytes());
                        let shown = if text.starts_with("Digest ") {
                            "Digest *".to_owned()
                        } else {
                            text.to_string()
                        };
                        self.line(now, &format!("http-{name} {}", mask_digest(&shown)));
                    }
                }
            }
            Action::UdpBind {
                conn,
                addr,
                options,
            } => {
                self.line(
                    now,
                    &format!(
                        "UdpBind {{ conn: {conn:?}, addr: {addr:?}, join: {} }}",
                        options.join.is_some()
                    ),
                );
            }
            Action::UdpConnect {
                conn,
                host,
                port,
                options,
            } => {
                self.line(
                    now,
                    &format!(
                        "UdpConnect {{ conn: {conn:?}, host: {host:?}, port: {port}, join: {} }}",
                        options.join.is_some()
                    ),
                );
            }
            Action::Send { conn, bytes } => {
                self.line(
                    now,
                    &format!("send {conn:?} len={} fnv={:016x}", bytes.len(), fnv(bytes)),
                );
            }
            other => self.line(now, &format!("{other:?}")),
        }
    }

    fn event(&mut self, now: u64, event: &Event) {
        match event {
            Event::Sample { track, sample, .. } => {
                let identity = if track.value() <= DIGESTED_TRACKS {
                    format!("fnv={:016x}", fnv(&sample.data))
                } else {
                    format!("len={}", sample.data.len())
                };
                self.line(
                    now,
                    &format!(
                        "sample track={} dts={:?} pts={:?} {identity} sync={}",
                        track.value(),
                        sample.timing.and_then(|t| t.dts()),
                        sample.timing.and_then(|t| t.pts()),
                        sample.flags.is_sync,
                    ),
                );
            }
            Event::Tracks(specs) => {
                let ids: Vec<u32> = specs.iter().map(|s| s.track_id.value()).collect();
                self.line(now, &format!("tracks ids={ids:?}"));
            }
            Event::DisplayChanged { track, pts, .. } => {
                self.line(now, &format!("display track={} pts={pts:?}", track.value()));
            }
            Event::Damage(damage) => {
                self.line(
                    now,
                    &format!(
                        "damage kind={:?} severity={:?} what={:?}",
                        damage.kind(),
                        damage.severity(),
                        damage.what()
                    ),
                );
            }
            Event::Buffer(buffer) => {
                let text = format!("{buffer:?}");
                self.line(now, &format!("buffer {text}"));
            }
            Event::Error { kind, fatal } => {
                self.line(
                    now,
                    &format!(
                        "error kind={} fatal={fatal} detail={:?}",
                        kind.name(),
                        mask_digest(&format!("{kind:?}"))
                    ),
                );
            }
            other => {
                self.line(
                    now,
                    &format!("event {}", mask_digest(&format!("{other:?}"))),
                );
            }
        }
    }
}

#[derive(Clone)]
enum Reply {
    Answer {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
        open: bool,
    },
    Silent,
}

fn answer(status: u16, headers: &[(&str, &str)]) -> ReplyBuilder {
    ReplyBuilder {
        status,
        headers: headers
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
        body: Vec::new(),
        open: false,
    }
}

struct ReplyBuilder {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    open: bool,
}

impl ReplyBuilder {
    fn body(mut self, body: &[u8]) -> Self {
        self.body = body.to_vec();
        self
    }

    fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    fn open(mut self) -> Self {
        self.open = true;
        self
    }

    fn build(self) -> Reply {
        Reply::Answer {
            status: self.status,
            headers: self.headers,
            body: self.body,
            open: self.open,
        }
    }
}

type Script = Box<dyn FnMut(usize, &str) -> Reply>;

struct HttpHost {
    session: Session,
    now: u64,
    rec: Rec,
    conns: Vec<ConnId>,
    polls: usize,
    paused: Vec<ConnId>,
    held: Vec<(ConnId, Vec<u8>)>,
    script: Script,
    log: Vec<Event>,
}

fn parse_status(status: u16) -> http::StatusCode {
    http::StatusCode::from_u16(status).expect("a status code")
}

impl HttpHost {
    fn open(config: Config, script: impl FnMut(usize, &str) -> Reply + 'static) -> Self {
        let session =
            Session::open(Url::parse(HTTP_URL).expect("url"), config, at(0)).expect("open");
        let mut host = Self {
            session,
            now: 0,
            rec: Rec::new(),
            conns: Vec::new(),
            polls: 0,
            paused: Vec::new(),
            held: Vec::new(),
            script: Box::new(script),
            log: Vec::new(),
        };
        host.settle();
        host
    }

    fn settle(&mut self) {
        let mut steps = 0usize;
        loop {
            steps += 1;
            assert!(steps < RUNAWAY_LIMIT, "runaway loop at {}", self.now);
            let mut progress = false;
            let mut actions = Vec::new();
            while let Some(action) = self.session.poll(at(self.now)) {
                progress = true;
                self.rec.action(self.now, &action);
                actions.push(action);
            }
            while let Some(event) = self.session.next_event() {
                progress = true;
                self.rec.event(self.now, &event);
                self.log.push(event);
            }
            for action in actions {
                progress |= self.apply(action);
            }
            if !progress {
                break;
            }
        }
    }

    fn apply(&mut self, action: Action) -> bool {
        match action {
            Action::HttpRequest { conn, url, .. } => {
                if self.conns.last() == Some(&conn) {
                    return false;
                }
                self.conns.push(conn);
                self.polls += 1;
                let reply = (self.script)(self.polls, url.as_str());
                self.answer(conn, reply);
                true
            }
            Action::Close { conn } if self.conns.contains(&conn) => {
                self.paused.retain(|c| *c != conn);
                true
            }
            Action::PauseRead { conn } => {
                if !self.paused.contains(&conn) {
                    self.paused.push(conn);
                }
                true
            }
            Action::ResumeRead { conn } => {
                let was = self.paused.contains(&conn);
                self.paused.retain(|c| *c != conn);
                let mut keep = Vec::new();
                let mut out = Vec::new();
                for (c, bytes) in core::mem::take(&mut self.held) {
                    if c == conn {
                        out.push(bytes);
                    } else {
                        keep.push((c, bytes));
                    }
                }
                self.held = keep;
                for bytes in out {
                    self.session.on_data(conn, &bytes, at(self.now));
                }
                was
            }
            _ => false,
        }
    }

    fn answer(&mut self, conn: ConnId, reply: Reply) {
        match reply {
            Reply::Silent => {}
            Reply::Answer {
                status,
                headers,
                body,
                open,
            } => {
                let mut map = http::HeaderMap::new();
                for (name, value) in &headers {
                    let name = http::HeaderName::from_bytes(name.as_bytes()).expect("name");
                    let value = http::HeaderValue::from_str(value).expect("value");
                    map.append(name, value);
                }
                self.session
                    .on_response(conn, parse_status(status), &map, at(self.now));
                self.settle();
                if !body.is_empty() {
                    self.deliver(conn, &body);
                    self.settle();
                }
                if !open {
                    self.session.on_closed(conn, None, at(self.now));
                    self.settle();
                }
            }
        }
    }

    fn deliver(&mut self, conn: ConnId, bytes: &[u8]) {
        if self.paused.contains(&conn) {
            self.held.push((conn, bytes.to_vec()));
            return;
        }
        self.session.on_data(conn, bytes, at(self.now));
    }

    fn advance_to(&mut self, us: u64) {
        assert!(us >= self.now, "clock goes back at {us} from {}", self.now);
        self.now = us;
        self.settle();
    }

    fn advance_by(&mut self, us: u64) {
        self.advance_to(self.now + us);
    }

    fn feed(&mut self, bytes: &[u8]) {
        let conn = *self.conns.last().expect("a connection");
        self.deliver(conn, bytes);
        self.settle();
    }

    fn feed_in(&mut self, bytes: &[u8], chunk: usize, step: u64) {
        let conn = *self.conns.last().expect("a connection");
        for part in bytes.chunks(chunk) {
            self.now += step;
            self.deliver(conn, part);
            self.settle();
        }
    }

    fn close_peer(&mut self) {
        let conn = *self.conns.last().expect("a connection");
        self.session.on_closed(conn, None, at(self.now));
        self.settle();
    }

    fn close_peer_error(&mut self) {
        let conn = *self.conns.last().expect("a connection");
        self.session.on_closed(
            conn,
            Some(TransportError::other("connection reset".to_owned())),
            at(self.now),
        );
        self.settle();
    }

    fn reconnect(&mut self) {
        self.session.reconnect(at(self.now));
        self.settle();
    }

    fn close(&mut self) {
        self.session.close(at(self.now));
        self.settle();
    }

    fn creds(&mut self) {
        self.session
            .set_credentials(Credentials::new("admin", "s3cret"), at(self.now))
            .expect("credentials");
        self.settle();
    }

    fn counters(&mut self) {
        let stats = self.session.datagram_stats();
        self.rec.line(
            self.now,
            &format!(
                "counters payload_bytes={} stale={} dropped_events={} datagrams={} malformed={} lost={} late={} duplicates={} reordered={} resyncs={}",
                self.session.payload_bytes(),
                self.session.stale_samples_dropped(),
                self.session.dropped_events(),
                stats.datagrams,
                stats.malformed,
                stats.lost,
                stats.late,
                stats.duplicates,
                stats.reordered,
                stats.resyncs,
            ),
        );
    }
}

fn config() -> Config {
    test_harness::client::config()
}

fn scenario(name: &str, out: &mut String, rec: Rec) {
    let _ = writeln!(out, "## {name}");
    out.push_str(&rec.out);
    let _ = writeln!(out, "## end\n");
}

fn http_scenario(
    name: &str,
    cfg: Config,
    script: impl FnMut(usize, &str) -> Reply + 'static,
    out: &mut String,
    run: impl FnOnce(&mut HttpHost),
) {
    let mut host = HttpHost::open(cfg, script);
    run(&mut host);
    host.counters();
    scenario(name, out, host.rec);
}

struct UdpHost {
    session: Session,
    now: u64,
    rec: Rec,
    conn: Option<ConnId>,
    answer_connect: bool,
}

impl UdpHost {
    fn open(url: &str, config: Config) -> Self {
        let session = Session::open(Url::parse(url).expect("url"), config, at(0)).expect("open");
        let mut host = Self {
            session,
            now: 0,
            rec: Rec::new(),
            conn: None,
            answer_connect: true,
        };
        host.settle();
        host
    }

    fn settle(&mut self) {
        let mut steps = 0usize;
        loop {
            steps += 1;
            assert!(steps < RUNAWAY_LIMIT, "runaway loop at {}", self.now);
            let mut progress = false;
            let mut actions = Vec::new();
            while let Some(action) = self.session.poll(at(self.now)) {
                progress = true;
                self.rec.action(self.now, &action);
                actions.push(action);
            }
            while let Some(event) = self.session.next_event() {
                progress = true;
                self.rec.event(self.now, &event);
            }
            for action in actions {
                progress |= self.apply(action);
            }
            if !progress {
                break;
            }
        }
    }

    fn apply(&mut self, action: Action) -> bool {
        match action {
            Action::UdpBind { conn, .. } | Action::UdpConnect { conn, .. } => {
                self.conn = Some(conn);
                if self.answer_connect {
                    self.session.on_connected(conn, at(self.now));
                }
                true
            }
            _ => false,
        }
    }

    fn advance_to(&mut self, us: u64) {
        assert!(us >= self.now, "clock goes back at {us} from {}", self.now);
        self.now = us;
        self.settle();
    }

    fn advance_by(&mut self, us: u64) {
        self.advance_to(self.now + us);
    }

    fn datagram(&mut self, bytes: &[u8]) {
        let Some(conn) = self.conn else {
            return;
        };
        self.session.on_data(conn, bytes, at(self.now));
        self.settle();
    }

    fn close(&mut self) {
        self.session.close(at(self.now));
        self.settle();
    }

    fn counters(&mut self) {
        let stats = self.session.datagram_stats();
        self.rec.line(
            self.now,
            &format!(
                "counters payload_bytes={} stale={} dropped_events={} datagrams={} malformed={} lost={} late={} duplicates={} reordered={} resyncs={}",
                self.session.payload_bytes(),
                self.session.stale_samples_dropped(),
                self.session.dropped_events(),
                stats.datagrams,
                stats.malformed,
                stats.lost,
                stats.late,
                stats.duplicates,
                stats.reordered,
                stats.resyncs,
            ),
        );
    }
}

fn udp_scenario(
    name: &str,
    url: &str,
    config: Config,
    out: &mut String,
    run: impl FnOnce(&mut UdpHost),
) {
    let mut host = UdpHost::open(url, config);
    run(&mut host);
    host.counters();
    scenario(name, out, host.rec);
}

fn udp_packets(bytes: &[u8], packet_size: usize, per: usize) -> Vec<Vec<u8>> {
    let whole = &bytes[..bytes.len() / packet_size * packet_size];
    whole
        .chunks(per * packet_size)
        .map(<[u8]>::to_vec)
        .collect()
}

fn rtp_datagram(seq: u16, ssrc: u32, payload_type: u8, payload: &[u8]) -> Vec<u8> {
    let pkt = RtpPacket {
        marker: false,
        payload_type,
        sequence_number: seq.into(),
        timestamp: u32::from(seq) * RTP_TS_STEP,
        ssrc: Ssrc::new(ssrc),
        csrc: Vec::new(),
        extension: None,
        padding: None,
        payload,
    };
    let mut buf = vec![0u8; pkt.serialized_len()];
    pkt.serialize_into(&mut buf).unwrap();
    buf
}

fn srt_config() -> Config {
    let mut c = config();
    c.srt.entropy_seed = Some(SrtEntropySeed::new(SEED));
    c
}

struct SrtHost {
    session: Session,
    peers: Vec<SrtPeer>,
    now: u64,
    rec: Rec,
    conn: Option<ConnId>,
    inflight: Vec<(u64, bool, Vec<u8>)>,
    connected_to: usize,
    deliver_to_peer: bool,
}

impl SrtHost {
    fn open(url: &str, config: Config, peers: Vec<SrtPeer>) -> Self {
        let session = Session::open(Url::parse(url).expect("url"), config, at(0)).expect("open");
        let mut host = Self {
            session,
            peers,
            now: 0,
            rec: Rec::new(),
            conn: None,
            inflight: Vec::new(),
            connected_to: 0,
            deliver_to_peer: true,
        };
        host.settle();
        host
    }

    fn peer(&mut self) -> &mut SrtPeer {
        let i = self
            .connected_to
            .saturating_sub(1)
            .min(self.peers.len() - 1);
        &mut self.peers[i]
    }

    fn settle(&mut self) {
        let mut steps = 0usize;
        loop {
            steps += 1;
            assert!(steps < RUNAWAY_LIMIT, "runaway loop at {}", self.now);
            let mut progress = false;
            let mut actions = Vec::new();
            while let Some(action) = self.session.poll(at(self.now)) {
                progress = true;
                self.rec.action(self.now, &action);
                actions.push(action);
            }
            while let Some(event) = self.session.next_event() {
                progress = true;
                self.rec.event(self.now, &event);
            }
            for action in actions {
                progress |= self.apply(action);
            }
            if !progress {
                break;
            }
        }
    }

    fn apply(&mut self, action: Action) -> bool {
        match action {
            Action::UdpConnect { conn, .. } | Action::UdpBind { conn, .. } => {
                self.conn = Some(conn);
                self.connected_to += 1;
                self.session.on_connected(conn, at(self.now));
                true
            }
            Action::Send { bytes, .. } => {
                if self.deliver_to_peer {
                    self.inflight.push((self.now + ONE_WAY_US, true, bytes));
                }
                true
            }
            Action::Close { .. } => true,
            _ => false,
        }
    }

    fn advance_to(&mut self, us: u64) {
        assert!(us >= self.now, "clock goes back");
        while self.now < us {
            self.now = (self.now + SRT_TICK_US).min(us);
            self.deliver_due();
            self.settle();
        }
    }

    fn advance_by(&mut self, us: u64) {
        self.advance_to(self.now + us);
    }

    fn deliver_due(&mut self) {
        let now = self.now;
        let mut due = Vec::new();
        self.inflight.retain(|item| {
            if item.0 <= now {
                due.push(item.clone());
                false
            } else {
                true
            }
        });
        due.sort_by_key(|d| d.0);
        for (_, to_peer, bytes) in due {
            if to_peer {
                let now = self.now;
                let replies = self.peer().on_datagram(&bytes, now);
                for reply in replies {
                    self.inflight.push((self.now + ONE_WAY_US, false, reply));
                }
            } else if let Some(conn) = self.conn {
                self.session.on_data(conn, &bytes, at(self.now));
            }
            self.settle();
        }
    }

    fn send_data(&mut self, payload: &[u8]) {
        let now = self.now;
        let d = self.peer().data(payload, now);
        self.inflight.push((self.now + ONE_WAY_US, false, d));
    }

    fn raw_to_session(&mut self, bytes: Vec<u8>) {
        self.inflight.push((self.now + ONE_WAY_US, false, bytes));
    }

    fn shutdown(&mut self) {
        let now = self.now;
        let bye = self.peer().shutdown(now);
        self.raw_to_session(bye);
    }

    fn close(&mut self) {
        self.session.close(at(self.now));
        self.settle();
    }

    fn counters(&mut self) {
        let stats = self.session.datagram_stats();
        self.rec.line(
            self.now,
            &format!(
                "counters payload_bytes={} stale={} dropped_events={} datagrams={} malformed={} lost={} late={} duplicates={} reordered={} resyncs={}",
                self.session.payload_bytes(),
                self.session.stale_samples_dropped(),
                self.session.dropped_events(),
                stats.datagrams,
                stats.malformed,
                stats.lost,
                stats.late,
                stats.duplicates,
                stats.reordered,
                stats.resyncs,
            ),
        );
    }
}

fn srt_scenario(
    name: &str,
    config: Config,
    peers: impl FnOnce() -> Vec<SrtPeer>,
    out: &mut String,
    run: impl FnOnce(&mut SrtHost),
) {
    let mut host = SrtHost::open(SRT_URL, config, peers());
    run(&mut host);
    host.counters();
    scenario(name, out, host.rec);
}

fn http_play(out: &mut String) {
    http_scenario(
        "ts over http: play a finite stream to its end",
        config(),
        |_, _| {
            answer(200, &[("content-type", "video/MP2T")])
                .body(&small())
                .build()
        },
        out,
        |h| {
            h.feed(&small());
            h.advance_by(5 * SEC);
        },
    );
    http_scenario(
        "ts over http: a live body arrives in chunks over time",
        config(),
        |_, _| {
            answer(200, &[("content-type", "video/MP2T")])
                .open()
                .build()
        },
        out,
        |h| {
            let bytes = long();
            h.feed_in(&bytes[..bytes.len() / 4], 188 * 7, 50 * MS);
            h.now = h.now.max(3 * SEC);
            h.settle();
            h.close_peer();
            h.advance_by(SEC);
            h.feed(&small());
            h.advance_by(2 * SEC);
        },
    );
}

fn http_not_found(out: &mut String) {
    http_scenario(
        "ts over http: 404",
        config(),
        |_, _| {
            answer(404, &[("content-type", "text/plain; charset=utf-8")])
                .body(b"channel 'no-such-channel-xyz' not found or not yet ready")
                .build()
        },
        out,
        |h| {
            h.advance_to(3 * SEC);
            h.advance_to(5 * SEC);
        },
    );
}

fn http_unauthorized(out: &mut String) {
    let script = |poll: usize, _url: &str| {
        if poll == 1 {
            answer(401, &[("www-authenticate", "Basic realm=\"live\"")]).build()
        } else {
            answer(200, &[("content-type", "video/MP2T")])
                .body(&small())
                .build()
        }
    };
    http_scenario(
        "ts over http: 401 without credentials, then 200 once credentials are set",
        config(),
        script,
        out,
        |h| {
            h.advance_to(100 * MS);
            h.advance_to(3 * SEC);
            h.creds();
            h.advance_to(4 * SEC);
            h.feed(&small());
            h.advance_by(2 * SEC);
        },
    );
    http_scenario(
        "ts over http: 401 with credentials at once",
        config(),
        script,
        out,
        |h| {
            h.creds();
            h.advance_to(100 * MS);
            h.advance_to(3 * SEC);
            h.feed(&small());
            h.advance_by(SEC);
        },
    );
}

fn http_refused(out: &mut String) {
    http_scenario(
        "ts over http: 429 with a text body and Retry-After, then 200",
        config(),
        |poll, _| {
            if poll == 1 {
                answer(429, &[("content-type", "text/plain; charset=utf-8")])
                    .header("retry-after", "3")
                    .header("content-length", "11")
                    .body(b"slow down!\n")
                    .build()
            } else {
                answer(200, &[("content-type", "video/MP2T")])
                    .body(&small())
                    .build()
            }
        },
        out,
        |h| {
            h.advance_to(4 * SEC);
            h.feed(&small());
            h.advance_by(2 * SEC);
        },
    );
    http_scenario(
        "ts over http: 503 with a long text body and no Retry-After, then 200",
        config(),
        |poll, _| {
            if poll == 1 {
                answer(503, &[("content-type", "text/plain")])
                    .header("content-length", "300")
                    .body(&vec![b'x'; 300])
                    .build()
            } else {
                answer(200, &[("content-type", "video/MP2T")])
                    .body(&small())
                    .build()
            }
        },
        out,
        |h| {
            h.advance_to(4 * SEC);
            h.advance_to(8 * SEC);
            h.feed(&small());
            h.advance_by(2 * SEC);
        },
    );
}

fn http_redirect(out: &mut String) {
    http_scenario(
        "ts over http: 302 redirect to another URL",
        config(),
        |poll, url| {
            if poll == 1 {
                answer(302, &[("location", "http://moved.test/elsewhere.ts")]).build()
            } else if url == "http://moved.test/elsewhere.ts" {
                answer(200, &[("content-type", "video/MP2T")])
                    .body(&small())
                    .build()
            } else {
                answer(404, &[]).build()
            }
        },
        out,
        |h| {
            h.feed(&small());
            h.advance_by(2 * SEC);
        },
    );
}

fn http_encoding(out: &mut String) {
    http_scenario(
        "ts over http: gzip content-encoding with gzip bytes",
        config(),
        |_, _| {
            answer(200, &[("content-type", "video/MP2T")])
                .header("content-encoding", "gzip")
                .body(&[0x1f, 0x8b, 0x08, 0x00, 0x01, 0x02, 0x03])
                .build()
        },
        out,
        |h| {
            h.advance_to(2 * SEC);
            h.advance_to(4 * SEC);
        },
    );
    http_scenario(
        "ts over http: gzip content-encoding with plain TS (a decoding host)",
        config(),
        |_, _| {
            answer(200, &[("content-type", "video/MP2T")])
                .header("content-encoding", "gzip")
                .body(&small())
                .build()
        },
        out,
        |h| {
            h.advance_to(2 * SEC);
            h.advance_to(4 * SEC);
        },
    );
    http_scenario(
        "ts over http: unknown content-encoding with non-media bytes",
        config(),
        |_, _| {
            answer(200, &[("content-type", "video/MP2T")])
                .header("content-encoding", "br")
                .body(b"not media at all, just text")
                .build()
        },
        out,
        |h| {
            h.advance_to(2 * SEC);
            h.advance_to(4 * SEC);
        },
    );
}

fn http_close_mid_body(out: &mut String) {
    http_scenario(
        "ts over http: close in mid-body",
        config(),
        |poll, _| {
            if poll == 1 {
                answer(200, &[("content-type", "video/MP2T")])
                    .open()
                    .build()
            } else {
                answer(200, &[("content-type", "video/MP2T")])
                    .body(&small())
                    .build()
            }
        },
        out,
        |h| {
            let bytes = small();
            h.feed(&bytes[..bytes.len() / 2]);
            h.advance_to(100 * MS);
            h.close_peer_error();
            h.advance_to(3 * SEC);
            h.feed(&small());
            h.advance_by(2 * SEC);
        },
    );
}

fn http_empty_body(out: &mut String) {
    http_scenario(
        "ts over http: empty body",
        config(),
        |_, _| {
            answer(200, &[("content-type", "video/MP2T")])
                .header("content-length", "0")
                .open()
                .build()
        },
        out,
        |h| {
            h.advance_to(100 * MS);
            h.close_peer();
            h.advance_to(3 * SEC);
        },
    );
}

fn http_no_answer(out: &mut String) {
    http_scenario(
        "ts over http: no answer",
        config(),
        |_, _| Reply::Silent,
        out,
        |h| {
            h.advance_to(5 * SEC);
            h.advance_to(15 * SEC);
            h.advance_to(16 * SEC);
            h.advance_to(20 * SEC);
        },
    );
}

fn http_stall(out: &mut String) {
    let mut cfg = config();
    cfg.ts_http = cfg
        .ts_http
        .clone()
        .with_stall_notice(Duration::from_secs(2))
        .with_stall_reconnect(Duration::from_secs(4));
    http_scenario(
        "ts over http: stall notice, then reconnect with backoff",
        cfg,
        |poll, _| {
            if poll == 1 {
                answer(200, &[("content-type", "video/MP2T")])
                    .open()
                    .build()
            } else {
                answer(200, &[("content-type", "video/MP2T")])
                    .body(&small())
                    .build()
            }
        },
        out,
        |h| {
            let bytes = small();
            for part in [
                &bytes[..188 * 10],
                &bytes[188 * 10..188 * 20],
                &bytes[188 * 20..188 * 30],
            ] {
                h.now += 100 * MS;
                h.feed(part);
                h.now += 100 * MS;
                h.settle();
            }
            for at in [1, 2, 3, 4, 5, 6, 7, 8, 9, 10] {
                h.advance_to(at * SEC);
            }
            h.feed(&bytes);
            h.advance_by(4 * SEC);
        },
    );
}

#[derive(Default)]
struct MediaEnd {
    timescales: std::collections::BTreeMap<u64, u64>,
    latest_end: Option<u128>,
}

impl MediaEnd {
    fn observe_event(&mut self, event: &Event) {
        match event {
            Event::Tracks(specs) => {
                for spec in specs {
                    self.timescales.insert(
                        u64::from(spec.track_id.value()),
                        u64::from(spec.timescale.get()),
                    );
                }
            }
            Event::Sample { track, sample, .. } => {
                let Some(timescale) = self.timescales.get(&u64::from(track.value())).copied()
                else {
                    return;
                };
                let Some(pts) = sample.timing.and_then(|t| t.pts()) else {
                    return;
                };
                let duration = i64::from(sample.timing.and_then(|t| t.duration()).unwrap_or(0));
                let end = u128::try_from(i128::from(pts.saturating_add(duration))).unwrap_or(0)
                    * u128::from(PCR_HZ)
                    / u128::from(timescale);
                self.latest_end = Some(self.latest_end.map_or(end, |l| l.max(end)));
            }
            _ => {}
        }
    }
}

fn http_read_ahead(out: &mut String) {
    let mut cfg = config();
    cfg.ts_http = cfg
        .ts_http
        .clone()
        .with_read_ahead(ReadAhead::time(Duration::from_secs(5)));
    http_scenario(
        "ts over http: read-ahead pause and resume",
        cfg,
        |_, _| {
            answer(200, &[("content-type", "video/MP2T")])
                .open()
                .build()
        },
        out,
        |h| {
            let bytes = long();
            let conn = *h.conns.last().expect("a connection");
            h.session
                .on_playback_position(Some(Clock27::from_27mhz_wrapping(0)), at(h.now));
            let chunks: Vec<&[u8]> = bytes.chunks(64 * 1024).collect();
            let mut index = 0usize;
            while index < chunks.len() {
                h.session.on_data(conn, chunks[index], at(h.now));
                h.settle();
                index += 1;
                if !h.paused.is_empty() {
                    break;
                }
            }
            h.rec.line(
                h.now,
                &format!("paused={} chunks={index}", !h.paused.is_empty()),
            );
            let mut media = MediaEnd::default();
            for event in h.log.iter() {
                media.observe_event(event);
            }
            let end = media.latest_end.unwrap_or(0);
            h.rec.line(
                h.now,
                &format!(
                    "media_end={} timescales={:?}",
                    end / u128::from(PCR_HZ),
                    media.timescales
                ),
            );
            h.now += 100 * MS;
            h.settle();
            let mut held = 4 * u128::from(PCR_HZ);
            loop {
                let position = u64::try_from(end.saturating_sub(held)).unwrap_or(u64::MAX);
                h.session
                    .on_playback_position(Some(Clock27::from_27mhz_wrapping(position)), at(h.now));
                h.settle();
                h.rec.line(
                    h.now,
                    &format!(
                        "held={} paused={}",
                        held / u128::from(PCR_HZ),
                        !h.paused.is_empty()
                    ),
                );
                if h.paused.is_empty() || held == 0 {
                    break;
                }
                h.now += 100 * MS;
                h.settle();
                held = held.saturating_sub(u128::from(PCR_HZ) / 4);
            }
            h.advance_to(h.now + 2 * SEC);
        },
    );
}

fn http_reconnect_and_close(out: &mut String) {
    http_scenario(
        "ts over http: reconnect() then close()",
        config(),
        |_, _| {
            answer(200, &[("content-type", "video/MP2T")])
                .open()
                .build()
        },
        out,
        |h| {
            let bytes = small();
            h.feed(&bytes[..188 * 12]);
            h.advance_to(100 * MS);
            h.reconnect();
            h.advance_to(200 * MS);
            h.feed(&bytes);
            h.advance_to(300 * MS);
            h.close();
            h.advance_to(400 * MS);
        },
    );
    http_scenario(
        "ts over http: close() while playing",
        config(),
        |_, _| {
            answer(200, &[("content-type", "video/MP2T")])
                .open()
                .build()
        },
        out,
        |h| {
            let bytes = small();
            h.feed(&bytes[..188 * 12]);
            h.advance_by(100 * MS);
            h.close();
            h.advance_by(100 * MS);
        },
    );
}

fn udp_scenarios(out: &mut String) {
    udp_scenario(
        "udp: TS datagrams played to the end",
        UDP_URL,
        config(),
        out,
        |h| {
            for packet in udp_packets(&small(), 188, 7) {
                h.advance_by(MS);
                h.datagram(&packet);
            }
            h.advance_to(2 * SEC);
            h.close();
        },
    );
    udp_scenario(
        "udp: damaged datagrams mixed into TS",
        UDP_URL,
        config(),
        out,
        |h| {
            let packets = udp_packets(&small(), 188, 7);
            for (i, packet) in packets.iter().enumerate() {
                h.advance_by(MS);
                if i == 1 {
                    h.datagram(b"not a transport stream datagram");
                }
                h.datagram(packet);
            }
            h.advance_to(2 * SEC);
        },
    );
    udp_scenario(
        "udp: silence after a bound socket",
        UDP_URL,
        config(),
        out,
        |h| {
            h.advance_to(10 * SEC);
            h.close();
        },
    );
    let mut host = UdpHost {
        answer_connect: false,
        ..UdpHost::open(UDP_URL, config())
    };
    host.advance_by(100 * MS);
    host.session.close(at(host.now));
    host.settle();
    scenario(
        "udp: socket opened slowly, close() before on_connected",
        out,
        host.rec,
    );
    let mut host = UdpHost::open(UDP_URL, config());
    host.advance_to(100 * MS);
    host.close();
    host.advance_to(200 * MS);
    host.counters();
    scenario("udp: close() right after the bind", out, host.rec);
}

fn rtp_scenarios(out: &mut String) {
    let datagrams = |bytes: &[u8]| -> Vec<Vec<u8>> {
        udp_packets(bytes, 188, 7)
            .iter()
            .enumerate()
            .map(|(i, payload)| rtp_datagram(i as u16, SSRC, MP2T_PAYLOAD_TYPE, payload))
            .collect()
    };
    let mut cfg = config();
    cfg.kind = SourceKind::Rtp;
    udp_scenario(
        "rtp: MP2T payload played in order",
        RTP_URL,
        cfg.clone(),
        out,
        |h| {
            let packets = datagrams(&small());
            for packet in &packets {
                h.advance_by(MS);
                h.datagram(packet);
            }
            h.advance_to(2 * SEC);
        },
    );
    udp_scenario(
        "rtp: reordered, duplicated and lost packets",
        RTP_URL,
        cfg.clone(),
        out,
        |h| {
            let packets = datagrams(&small());
            for (i, packet) in packets.iter().enumerate() {
                h.advance_by(MS);
                match i {
                    2 => {
                        h.datagram(&packets[3]);
                        h.datagram(&packets[2]);
                        continue;
                    }
                    3 | 5 => continue,
                    7 => {
                        h.datagram(packet);
                        h.datagram(packet);
                        h.datagram(b"garbage");
                        continue;
                    }
                    _ => {}
                }
                h.datagram(packet);
            }
            h.advance_to(2 * SEC);
        },
    );
    let mut sdp_cfg = cfg;
    sdp_cfg.udp.sdp = Some(SDP_H264.to_string());
    udp_scenario(
        "rtp: with an H264 SDP, access units announced",
        RTP_URL,
        sdp_cfg,
        out,
        |h| {
            let packet = |seq: u16, timestamp: u32, marker: bool, nal: &[u8]| {
                let pkt = RtpPacket {
                    marker,
                    payload_type: H264_PAYLOAD_TYPE,
                    sequence_number: seq.into(),
                    timestamp,
                    ssrc: Ssrc::new(SSRC),
                    csrc: Vec::new(),
                    extension: None,
                    padding: None,
                    payload: nal,
                };
                let mut buf = vec![0u8; pkt.serialized_len()];
                pkt.serialize_into(&mut buf).unwrap();
                buf
            };
            h.advance_by(MS);
            h.datagram(&packet(1, 1000, true, &[0x65, 0xAA, 0xBB]));
            for n in 1..=10u16 {
                h.advance_by(MS);
                h.datagram(&packet(
                    1 + n,
                    1000 + u32::from(n) * 3000,
                    true,
                    &[0x41, 0xAA, 0xBB, n as u8],
                ));
            }
            h.advance_to(2 * SEC);
            h.close();
        },
    );
}

fn srt_scenarios(out: &mut String) {
    srt_scenario(
        "srt: handshake, play, peer shutdown",
        srt_config(),
        || vec![SrtPeer::new(Cipher::Clear, None, LATENCY_MS)],
        out,
        |h| {
            h.advance_by(100_000);
            for d in udp_packets(&small(), 188, 7) {
                h.send_data(&d);
                h.advance_by(DATA_STEP_US);
            }
            h.advance_by(SEC);
            h.shutdown();
            h.advance_by(100 * MS);
            h.advance_by(SEC);
        },
    );
    srt_scenario(
        "srt: wrong passphrase on an encrypted link",
        {
            let mut c = srt_config();
            c.srt.encryption = Some(SrtEncryption::new(
                "wrong passphrase!",
                SrtKeyLength::Aes128,
            ));
            c
        },
        || vec![SrtPeer::new(Cipher::Aes128, Some(SRT_PASS), LATENCY_MS)],
        out,
        |h| {
            h.advance_by(100_000);
            h.advance_by(3 * SEC);
            h.advance_by(5 * SEC);
            h.close();
            h.advance_by(500 * MS);
        },
    );
    srt_scenario(
        "srt: close() while connected",
        srt_config(),
        || vec![SrtPeer::new(Cipher::Clear, None, LATENCY_MS)],
        out,
        |h| {
            h.advance_by(100_000);
            for d in udp_packets(&small(), 188, 7).into_iter().take(3) {
                h.send_data(&d);
                h.advance_by(DATA_STEP_US);
            }
            h.advance_by(100 * MS);
            h.close();
            h.advance_by(100 * MS);
        },
    );
    srt_scenario(
        "srt: silent peer",
        srt_config(),
        || vec![SrtPeer::new(Cipher::Clear, None, LATENCY_MS)],
        out,
        |h| {
            h.deliver_to_peer = false;
            h.advance_by(200_000);
            h.advance_by(3 * SEC);
            h.close();
            h.advance_by(100 * MS);
        },
    );
}

fn transcript() -> String {
    let mut out = String::new();
    http_play(&mut out);
    http_not_found(&mut out);
    http_unauthorized(&mut out);
    http_refused(&mut out);
    http_redirect(&mut out);
    http_encoding(&mut out);
    http_close_mid_body(&mut out);
    http_empty_body(&mut out);
    http_no_answer(&mut out);
    http_stall(&mut out);
    http_read_ahead(&mut out);
    http_reconnect_and_close(&mut out);
    udp_scenarios(&mut out);
    rtp_scenarios(&mut out);
    srt_scenarios(&mut out);
    out
}

#[test]
fn recorded() {
    let rendered = transcript();
    let path = test_fixtures::path(GOLDEN);
    if std::env::var(REGENERATE_ENV).ok().as_deref() == Some("1") {
        assert!(
            std::env::var("CI").is_err(),
            "refuse to regenerate a recording in CI"
        );
        std::fs::write(&path, &rendered).expect("write the recording");
        return;
    }
    let expected = std::fs::read_to_string(&path).expect("read the recording");
    assert_eq!(rendered, expected, "{GOLDEN} differs");
}
