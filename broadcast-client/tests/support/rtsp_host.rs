use std::cell::{Cell, RefCell};
use url::Url;

use broadcast_auth::{AuthResult, RequestContext, Verifier};
use broadcast_client::{Action, Config, ConnId, Event, Session};
use broadcast_core::Serialize;
use broadcast_core::stage::Instant;
use rtp_packet::rtcp::SenderReport;
use rtsp_runtime::transport::{Transport, TransportSpec};
use rtsp_types::{Message, StatusCode, Version, headers};
use transmux::pipeline::CodecConfig;
use transmux::rtp::RtpMediaKind;
use transmux::{RtpPacketiserStage, Sample};

/// The harness's microsecond clock as the session's `now`.
fn ts(us: u64) -> Instant {
    Instant::from_micros(us)
}

pub const SEC: u64 = 1_000_000;
pub const BASE_URL: &str = "rtsp://cam.test/live/";
pub const DESCRIBE: &str = "DESCRIBE";
pub const SETUP: &str = "SETUP";
pub const PLAY: &str = "PLAY";
/// What a server advertised (`Public`, RFC 2326 §12.28) that implements the
/// keepalive answers `OPTIONS` with. With it the keepalive is
/// `GET_PARAMETER`; a server that lists anything else, or sends no `Public`,
/// gets `OPTIONS` keepalives.
pub const OPTIONS: &str = "OPTIONS";
pub const TEARDOWN: &str = "TEARDOWN";
const FIXTURE: &str = "ts/h264-aac.ts";
const MTU: usize = 1400;
const SSRC: u32 = 0x1234_5678;
const SESSION_ID: &str = "A1B2C3D4";
const INTERLEAVED_MAGIC: u8 = 0x24;
const CHANNEL_STEP: u8 = 2;
const RUNAWAY_LIMIT: usize = 2_000;
const UDP_TRANSPORT: &str = "RTP/AVP;unicast;client_port=5000-5001;server_port=6000-6001";
pub const RTCP_PT_SR: u8 = 200;

pub struct TrackFixture {
    pub kind: RtpMediaKind,
    pub packets: Vec<Vec<u8>>,
    pub samples: Vec<Sample>,
}

pub struct MediaFixture {
    pub sdp: String,
    pub tracks: Vec<TrackFixture>,
}

/// Packetise every track of `media` with the RTP packetiser stage, one track at
/// a time, rebuilding each track's packet list and SDP media section.
fn packetise(
    media: &test_harness::collect::Collected,
) -> (Vec<RtpRunStream>, Vec<broadcast_common::sdp::SdpMedia>) {
    use broadcast_core::stage::{Instant, Stage};
    use transmux::mux_stage::{MuxInput, MuxOutput};
    let mut streams: Vec<RtpRunStream> = Vec::new();
    let mut medias: Vec<broadcast_common::sdp::SdpMedia> = Vec::new();
    for track in &media.tracks {
        let kind = match &track.spec.config {
            CodecConfig::Avc { .. } => RtpMediaKind::H264,
            CodecConfig::Hevc { .. } => RtpMediaKind::H265,
            _ => RtpMediaKind::Aac,
        };
        let mut stage = RtpPacketiserStage::new(MTU)
            .with_ssrc(SSRC)
            .with_stap_a_parameter_sets(false);
        stage
            .feed(MuxInput::Track(Box::new(track.spec.clone())), Instant::ZERO)
            .expect("announce track");
        let mut packets: Vec<Vec<u8>> = Vec::new();
        let drain = |stage: &mut RtpPacketiserStage, packets: &mut Vec<Vec<u8>>| {
            while let Some(MuxOutput::Bytes(bytes)) = stage.poll() {
                packets.push(bytes.to_vec());
            }
        };
        drain(&mut stage, &mut packets);
        for sample in &track.samples {
            stage
                .feed(
                    MuxInput::Sample {
                        track: track.spec.track_id,
                        sample: sample.clone(),
                    },
                    Instant::ZERO,
                )
                .expect("feed sample");
            drain(&mut stage, &mut packets);
        }
        let pt = packets
            .first()
            .and_then(|p| p.get(1))
            .map(|byte| byte & 0x7F)
            .unwrap_or(transmux::DEFAULT_VIDEO_PT);
        if let Ok(media) = transmux::sdp_media(&track.spec, pt) {
            medias.push(media);
        }
        streams.push(RtpRunStream { kind, packets });
    }
    (streams, medias)
}

fn track_kind(config: &CodecConfig) -> RtpMediaKind {
    match config {
        CodecConfig::Avc { .. } => RtpMediaKind::H264,
        CodecConfig::Hevc { .. } => RtpMediaKind::H265,
        _ => RtpMediaKind::Aac,
    }
}

/// One track's packetised RTP packets.
struct RtpRunStream {
    kind: RtpMediaKind,
    packets: Vec<Vec<u8>>,
}

impl MediaFixture {
    pub fn load() -> Self {
        Self::from_media(&Self::demux())
    }

    pub fn demux() -> test_harness::collect::Collected {
        let data = test_fixtures::read(FIXTURE);
        test_harness::collect::media_from_ts(&data[..]).expect("demux fixture")
    }

    pub fn from_media(media: &test_harness::collect::Collected) -> Self {
        let (streams, medias) = packetise(media);
        let mut medias = medias;
        for (n, m) in medias.iter_mut().enumerate() {
            m.add_attribute_with_value("control", format!("trackID={}", n + 1));
        }
        let loopback = std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
        let sdp = rtsp_runtime::sdp::session_description(
            "broadcast-client RTSP fixture",
            &rtsp_runtime::sdp::SessionOrigin::new(0, 0, loopback),
            loopback,
            &medias,
        )
        .expect("write sdp")
        .into_bytes();
        let tracks = streams
            .iter()
            .map(|stream| {
                let original = media
                    .tracks
                    .iter()
                    .find(|t| track_kind(&t.spec.config) == stream.kind)
                    .expect("matching original track");
                TrackFixture {
                    kind: stream.kind,
                    packets: stream.packets.clone(),
                    samples: original.samples.clone(),
                }
            })
            .collect();
        Self {
            sdp: String::from_utf8(sdp).expect("utf8 sdp"),
            tracks,
        }
    }

    /// The real H.265 capture (`fixtures/rtp/hevc`): the DESCRIBE SDP as the
    /// document names it, and the captured RTP packets, one interleaved frame
    /// per packet on channel 0.
    pub fn hevc_capture() -> Self {
        let Some(dump) = test_fixtures::require_bytes(
            "rtp/hevc/ffmpeg-hevc-bframes.rtpdump",
            "rtsp_host::MediaFixture::hevc_capture",
        ) else {
            return Self {
                sdp: String::new(),
                tracks: Vec::new(),
            };
        };
        let sdp = String::from_utf8(
            test_fixtures::require_bytes("rtp/hevc/ffmpeg-hevc-bframes.sdp", "rtsp_host")
                .expect("hevc sdp"),
        )
        .expect("utf8 sdp");
        let mut packets = Vec::new();
        let mut at = 0;
        while at < dump.len() {
            let len = usize::from(u16::from_be_bytes([dump[at], dump[at + 1]]));
            packets.push(dump[at + 2..at + 2 + len].to_vec());
            at += 2 + len;
        }
        Self {
            sdp,
            tracks: vec![TrackFixture {
                kind: RtpMediaKind::H265,
                packets,
                samples: Vec::new(),
            }],
        }
    }

    pub fn frames(&self) -> Vec<Vec<u8>> {
        let longest = self
            .tracks
            .iter()
            .map(|t| t.packets.len())
            .max()
            .unwrap_or(0);
        let mut frames = Vec::new();
        for i in 0..longest {
            for (n, track) in self.tracks.iter().enumerate() {
                if let Some(packet) = track.packets.get(i) {
                    frames.push(interleaved(channel_of(n), packet));
                }
            }
        }
        frames
    }
}

pub fn channel_of(track_index: usize) -> u8 {
    u8::try_from(track_index).expect("small index") * CHANNEL_STEP
}

pub fn interleaved(channel: u8, payload: &[u8]) -> Vec<u8> {
    let len = u16::try_from(payload.len()).expect("frame fits u16");
    let mut out = vec![INTERLEAVED_MAGIC, channel];
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

pub fn sender_report_frame(channel: u8, ssrc: u32, rtp_timestamp: u32) -> Vec<u8> {
    let sr = SenderReport::new(
        rtp_packet::Ssrc::new(ssrc),
        3_900_000_000,
        0,
        rtp_timestamp,
        10,
        1000,
        Vec::new(),
    );
    let mut buf = vec![0u8; sr.serialized_len()];
    let n = sr.serialize_into(&mut buf).expect("serialize sr");
    buf.truncate(n);
    assert_eq!(buf[1], RTCP_PT_SR);
    interleaved(channel, &buf)
}

const NTP_FRACTION: f64 = 4_294_967_296.0;

pub fn sender_report_at(channel: u8, ssrc: u32, ntp_seconds: f64, rtp_timestamp: u32) -> Vec<u8> {
    let whole = ntp_seconds.trunc();
    let msw = whole as u32;
    let lsw = ((ntp_seconds - whole) * NTP_FRACTION) as u32;
    let sr = SenderReport::new(
        rtp_packet::Ssrc::new(ssrc),
        msw,
        lsw,
        rtp_timestamp,
        10,
        1000,
        Vec::new(),
    );
    let mut buf = vec![0u8; sr.serialized_len()];
    let n = sr.serialize_into(&mut buf).expect("serialize sr");
    buf.truncate(n);
    interleaved(channel, &buf)
}

#[derive(Debug, Clone)]
pub struct ReqRec {
    pub method: String,
    pub uri: String,
    pub cseq: u32,
    pub headers: Vec<(String, String)>,
    pub authorized: Option<bool>,
}

impl ReqRec {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    pub fn interleaved(&self) -> Option<(u8, u8)> {
        let value = self.header("transport")?;
        Transport::parse(value).ok()?.first()?.interleaved
    }
}

#[derive(Debug, Clone, Copy)]
pub enum SetupReply {
    Echo,
    NoTransport,
    Fixed(u8, u8),
}

pub struct Server {
    inbound: Vec<u8>,
    pub content_base: Option<String>,
    pub setup_reply: Option<Box<dyn Fn(usize) -> SetupReply>>,
    pub rotate_options_nonce: bool,
    nonce_counter: Cell<u32>,
    pending_nonce: RefCell<Option<String>>,
    pub log: Vec<ReqRec>,
    pub sdp: Vec<u8>,
    pub session_timeout: Option<u32>,
    pub auth: Option<Verifier>,
    pub describe_status: Option<u16>,
    pub describe_location: Option<String>,
    pub setup_status: Option<u16>,
    /// Media-section indices (by their order among the `SETUP`s) answered
    /// with this status instead of a transport, so one section can be refused
    /// while the others set up.
    pub setup_refuse: Vec<(usize, u16)>,
    pub play_status: Option<u16>,
    pub options_status: u16,
    /// The `Public` header an `OPTIONS` success answer carries (RFC 2326
    /// §12.28); `None` sends no `Public`.
    pub options_public: Option<String>,
    pub udp_transport: bool,
    pub rtp_info: Option<String>,
}

impl Server {
    pub fn new(sdp: &str) -> Self {
        Self {
            inbound: Vec::new(),
            content_base: None,
            setup_reply: None,
            rotate_options_nonce: false,
            nonce_counter: Cell::new(0),
            pending_nonce: RefCell::new(None),
            log: Vec::new(),
            sdp: sdp.as_bytes().to_vec(),
            session_timeout: None,
            auth: None,
            describe_status: None,
            describe_location: None,
            setup_status: None,
            setup_refuse: Vec::new(),
            play_status: None,
            options_status: 200,
            options_public: None,
            udp_transport: false,
            rtp_info: None,
        }
    }

    pub fn count(&self, method: &str) -> usize {
        self.log.iter().filter(|r| r.method == method).count()
    }

    pub fn methods(&self) -> Vec<&str> {
        self.log.iter().map(|r| r.method.as_str()).collect()
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        self.inbound.extend_from_slice(bytes);
        let mut out = Vec::new();
        loop {
            let parsed = Message::<Vec<u8>>::parse(&self.inbound);
            let Ok((message, consumed)) = parsed else {
                break;
            };
            self.inbound.drain(..consumed);
            if let Message::Request(req) = message {
                let method = <&str>::from(req.method()).to_string();
                let uri = req
                    .request_uri()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                let cseq = req
                    .header(&headers::CSEQ)
                    .and_then(|v| v.as_str().trim().parse().ok())
                    .expect("request carries CSeq");
                let hdrs: Vec<(String, String)> = req
                    .headers()
                    .map(|(n, v)| (n.to_string(), v.as_str().to_string()))
                    .collect();
                let mut rec = ReqRec {
                    method,
                    uri,
                    cseq,
                    headers: hdrs,
                    authorized: None,
                };
                let response = self.answer(&mut rec);
                self.log.push(rec);
                out.push(response);
            }
        }
        out
    }

    fn answer(&self, rec: &mut ReqRec) -> Vec<u8> {
        if let Some(verifier) = &self.auth {
            let header = rec.header("authorization").map(str::to_string);
            let pairs: Vec<(&str, &str)> = header
                .iter()
                .map(|h| ("authorization", h.as_str()))
                .collect();
            let ctx = RequestContext::new(&rec.method, &rec.uri).with_headers(&pairs);
            let ok = verifier.verify(&ctx) == AuthResult::Ok;
            rec.authorized = Some(ok);
            if !ok {
                return respond(
                    rec.cseq,
                    401,
                    vec![(headers::WWW_AUTHENTICATE, verifier.challenge_for(&ctx))],
                    Vec::new(),
                );
            }
        }
        match rec.method.as_str() {
            DESCRIBE => match self.describe_status {
                Some(status) => {
                    let extra = self
                        .describe_location
                        .iter()
                        .map(|l| (headers::LOCATION, l.clone()))
                        .collect();
                    respond(rec.cseq, status, extra, Vec::new())
                }
                None => {
                    let mut extra = vec![(headers::CONTENT_TYPE, "application/sdp".to_string())];
                    if let Some(base) = &self.content_base {
                        extra.push((headers::CONTENT_BASE, base.clone()));
                    }
                    respond(rec.cseq, 200, extra, self.sdp.clone())
                }
            },
            SETUP => match self
                .setup_refuse
                .iter()
                .find(|(index, _)| *index == self.count(SETUP))
                .map(|(_, status)| *status)
                .or(self.setup_status)
            {
                Some(status) => respond(rec.cseq, status, Vec::new(), Vec::new()),
                None => {
                    let reply = self
                        .setup_reply
                        .as_ref()
                        .map_or(SetupReply::Echo, |f| f(self.count(SETUP)));
                    let interleaved = |lo, hi| {
                        Transport::single(TransportSpec::rtp_avp_tcp_interleaved(lo, hi))
                            .to_header_value()
                            .expect("transport header")
                    };
                    let transport = if self.udp_transport {
                        Some(UDP_TRANSPORT.to_string())
                    } else {
                        match reply {
                            SetupReply::Echo => {
                                let (lo, hi) = rec.interleaved().expect("interleaved SETUP");
                                Some(interleaved(lo, hi))
                            }
                            SetupReply::NoTransport => None,
                            SetupReply::Fixed(lo, hi) => Some(interleaved(lo, hi)),
                        }
                    };
                    let mut extra = Vec::new();
                    if let Some(transport) = transport {
                        extra.push((headers::TRANSPORT, transport));
                    }
                    extra.push((headers::SESSION, self.session_value()));
                    respond(rec.cseq, 200, extra, Vec::new())
                }
            },
            PLAY => match self.play_status {
                Some(status) => respond(rec.cseq, status, Vec::new(), Vec::new()),
                None => {
                    let mut extra = vec![(headers::SESSION, SESSION_ID.to_string())];
                    if let Some(info) = &self.rtp_info {
                        extra.push((headers::RTP_INFO, info.clone()));
                    }
                    respond(rec.cseq, 200, extra, Vec::new())
                }
            },
            "OPTIONS" if self.rotate_options_nonce => self.answer_options_rotating(rec),
            "OPTIONS" | "GET_PARAMETER" => {
                let extra = match &self.options_public {
                    Some(list) => vec![(headers::PUBLIC, list.clone())],
                    None => Vec::new(),
                };
                respond(rec.cseq, self.options_status, extra, Vec::new())
            }
            _ => respond(rec.cseq, 200, Vec::new(), Vec::new()),
        }
    }

    fn answer_options_rotating(&self, rec: &ReqRec) -> Vec<u8> {
        let presented = rec.header("authorization").and_then(|h| {
            let (_, rest) = h.split_once("nonce=\"")?;
            rest.split_once('"').map(|(n, _)| n.to_string())
        });
        let mut pending = self.pending_nonce.borrow_mut();
        if presented.is_some() && presented == *pending {
            *pending = None;
            return respond(rec.cseq, 200, Vec::new(), Vec::new());
        }
        let n = self.nonce_counter.get() + 1;
        self.nonce_counter.set(n);
        let nonce = format!("nonce{n}");
        let challenge = format!("Digest realm=\"cam\", nonce=\"{nonce}\", qop=\"auth\"");
        *pending = Some(nonce);
        respond(
            rec.cseq,
            401,
            vec![(headers::WWW_AUTHENTICATE, challenge)],
            Vec::new(),
        )
    }

    fn session_value(&self) -> String {
        match self.session_timeout {
            Some(t) => format!("{SESSION_ID};timeout={t}"),
            None => SESSION_ID.to_string(),
        }
    }
}

pub fn session_id() -> &'static str {
    SESSION_ID
}

fn respond(
    cseq: u32,
    status: u16,
    extra: Vec<(rtsp_types::HeaderName, String)>,
    body: Vec<u8>,
) -> Vec<u8> {
    let mut builder = rtsp_types::Response::builder(Version::V1_0, StatusCode::from(status))
        .header(headers::CSEQ, cseq.to_string());
    for (name, value) in extra {
        builder = builder.header(name, value);
    }
    let response = builder.build(body);
    let mut out = Vec::new();
    Message::from(response)
        .write(&mut out)
        .expect("write response");
    out
}

#[derive(Clone)]
pub enum Chunking {
    Whole,
    Cycle(Vec<usize>),
}

pub struct Host {
    pub session: Session,
    pub server: Server,
    pub now: u64,
    pub conn: Option<ConnId>,
    pub actions: Vec<Action>,
    pub history: Vec<Event>,
    pub chunking: Chunking,
    pub silent: bool,
    pub recorded: Vec<u8>,
    cycle_pos: usize,
}

impl Host {
    pub fn new(url: &str, config: Config, server: Server) -> Self {
        let session =
            Session::open(Url::parse(url).unwrap(), config, ts(0)).expect("open rtsp session");
        Self {
            session,
            server,
            now: 0,
            conn: None,
            actions: Vec::new(),
            history: Vec::new(),
            chunking: Chunking::Whole,
            silent: false,
            recorded: Vec::new(),
            cycle_pos: 0,
        }
    }

    pub fn drain(&mut self) {
        let mut steps = 0usize;
        while let Some(action) = self.session.poll(ts(self.now)) {
            steps += 1;
            assert!(
                steps < RUNAWAY_LIMIT,
                "runaway action loop: the session keeps producing actions"
            );
            self.actions.push(action.clone());
            match action {
                Action::TcpConnect { conn, .. } => self.conn = Some(conn),
                Action::Send { conn, bytes } if self.conn == Some(conn) && !self.silent => {
                    for response in self.server.feed(&bytes) {
                        self.deliver(&response);
                    }
                }
                Action::Close { conn } if self.conn == Some(conn) => self.conn = None,
                _ => {}
            }
        }
    }

    pub fn connect(&mut self) {
        self.drain();
        let conn = self.conn.expect("a TcpConnect was requested");
        self.session.on_connected(conn, ts(self.now));
        self.drain();
    }

    pub fn advance(&mut self, delta_us: u64) {
        self.now += delta_us;
        self.drain();
    }

    pub fn advance_to(&mut self, now_us: u64) {
        self.now = now_us;
        self.drain();
    }

    pub fn deliver(&mut self, bytes: &[u8]) {
        self.recorded.extend_from_slice(bytes);
        let conn = self.conn.expect("a live connection");
        match self.chunking.clone() {
            Chunking::Whole => self.session.on_data(conn, bytes, ts(self.now)),
            Chunking::Cycle(sizes) => {
                let mut rest = bytes;
                while !rest.is_empty() {
                    let size = sizes[self.cycle_pos % sizes.len()].max(1).min(rest.len());
                    self.cycle_pos += 1;
                    let (head, tail) = rest.split_at(size);
                    self.session.on_data(conn, head, ts(self.now));
                    rest = tail;
                }
            }
        }
    }

    pub fn deliver_all(&mut self, frames: &[Vec<u8>]) {
        for frame in frames {
            self.deliver(frame);
            self.drain();
        }
    }

    pub fn events(&mut self) -> Vec<Event> {
        let mut fresh = Vec::new();
        while let Some(e) = self.session.next_event() {
            fresh.push(e);
        }
        self.history.extend(fresh.iter().cloned());
        fresh
    }

    pub fn sent_methods(&self) -> Vec<String> {
        self.actions
            .iter()
            .filter_map(|a| match a {
                Action::Send { bytes, .. } => {
                    let line = String::from_utf8_lossy(bytes);
                    line.split_whitespace().next().map(str::to_string)
                }
                _ => None,
            })
            .collect()
    }

    pub fn count_actions(&self, pred: impl Fn(&Action) -> bool) -> usize {
        self.actions.iter().filter(|a| pred(a)).count()
    }

    pub fn clear_actions(&mut self) {
        self.actions.clear();
    }
}

pub fn connects(actions: &[Action]) -> Vec<&Action> {
    actions
        .iter()
        .filter(|a| matches!(a, Action::TcpConnect { .. }))
        .collect()
}

pub fn wakes(actions: &[Action]) -> Vec<u64> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::WakeAt(t) => Some(t.as_nanos().div_ceil(1_000)),
            _ => None,
        })
        .collect()
}

pub fn samples_of(events: &[Event]) -> Vec<(u32, Sample)> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Sample { track, sample, .. } => Some((track.value(), sample.clone())),
            _ => None,
        })
        .collect()
}

pub fn quiet_config() -> Config {
    let mut config = test_harness::client::config();
    config.ts_http.start_timeout = std::time::Duration::from_secs(24 * 3_600);
    config.ts_http.stall_notice = std::time::Duration::from_secs(24 * 3_600);
    config.ts_http.stall_reconnect = std::time::Duration::from_secs(48 * 3_600);
    config
}
