//! A scripted RTSP 2.0 server over a [`Session`], with the clock moved by hand: each request is
//! answered, ignored, or met by a closed connection, as the script says, and the test can push
//! requests and media of its own.

use std::collections::BTreeMap;

use broadcast_client::{Action, Config, ConnId, Event, Session};
use broadcast_core::stage::Instant;
use url::Url;

use super::rtsp_host::MediaFixture;

const RUNAWAY_LIMIT: usize = 10_000;
pub const SESSION: &str = "peer-session";
pub const BASE: &str = "rtsp://peer.test:8554/live/";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Answer,
    Silent,
    Close,
    Status(u16),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Req {
    pub method: String,
    pub uri: String,
    pub cseq: u32,
    pub head: String,
}

pub struct Peer {
    inbound: Vec<u8>,
    pub sdp: String,
    pub script: BTreeMap<String, Act>,
    pub log: Vec<Req>,
    pub rtsp1: bool,
    pub challenge: Option<String>,
    pub reject_auth: bool,
    pub fixed_channels: Option<(u8, u8)>,
    pub redirect: Option<String>,
    pub replies: Vec<String>,
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        401 => "Unauthorized",
        404 => "Not Found",
        454 => "Session Not Found",
        302 => "Moved Temporarily",
        505 => "RTSP Version Not Supported",
        _ => "Status",
    }
}

impl Peer {
    pub fn new(sdp: &str) -> Self {
        Self {
            inbound: Vec::new(),
            sdp: sdp.to_owned(),
            script: BTreeMap::new(),
            log: Vec::new(),
            rtsp1: false,
            challenge: None,
            reject_auth: false,
            fixed_channels: None,
            redirect: None,
            replies: Vec::new(),
        }
    }

    pub fn methods(&self) -> Vec<&str> {
        self.log.iter().map(|r| r.method.as_str()).collect()
    }

    pub fn count(&self, method: &str) -> usize {
        self.log.iter().filter(|r| r.method == method).count()
    }

    fn message(&self, status: u16, cseq: u32, headers: &[String], body: &str) -> Vec<u8> {
        let version = if self.rtsp1 { "RTSP/1.0" } else { "RTSP/2.0" };
        let mut text = format!("{version} {status} {}\r\nCSeq: {cseq}\r\n", reason(status));
        for header in headers {
            text.push_str(header);
            text.push_str("\r\n");
        }
        if !body.is_empty() {
            text.push_str(&format!("Content-Length: {}\r\n", body.len()));
        }
        text.push_str("\r\n");
        text.push_str(body);
        text.into_bytes()
    }

    fn channels(head: &str) -> (u8, u8) {
        let transport = head
            .lines()
            .find_map(|line| line.strip_prefix("Transport: "))
            .unwrap_or_default();
        let range = transport
            .split(';')
            .find_map(|part| part.trim().strip_prefix("interleaved="))
            .unwrap_or("0-1");
        let (low, high) = range.split_once('-').unwrap_or((range, range));
        (low.parse().unwrap_or(0), high.parse().unwrap_or(1))
    }

    fn answer(&self, request: &Req) -> Vec<u8> {
        let cseq = request.cseq;
        let session = format!("Session: {SESSION};timeout=60");
        match request.method.as_str() {
            "OPTIONS" => self.message(
                200,
                cseq,
                &["Public: OPTIONS, DESCRIBE, SETUP, PLAY, PAUSE, TEARDOWN, GET_PARAMETER, SET_PARAMETER".to_owned()],
                "",
            ),
            "DESCRIBE" => {
                if let Some(location) = &self.redirect {
                    return self.message(302, cseq, &[format!("Location: {location}")], "");
                }
                if let Some(challenge) = &self.challenge
                    && (self.reject_auth || !request.head.contains("Authorization:"))
                {
                    return self.message(401, cseq, &[format!("WWW-Authenticate: {challenge}")], "");
                }
                self.message(
                    200,
                    cseq,
                    &[
                        format!("Content-Base: {BASE}"),
                        "Content-Type: application/sdp".to_owned(),
                    ],
                    &self.sdp,
                )
            }
            "SETUP" => {
                let (rtp, rtcp) = self
                    .fixed_channels
                    .unwrap_or_else(|| Self::channels(&request.head));
                self.message(
                    200,
                    cseq,
                    &[
                        format!("Transport: RTP/AVP/TCP;unicast;interleaved={rtp}-{rtcp}"),
                        session,
                        "Accept-Ranges: npt".to_owned(),
                        "Media-Properties: No-Seeking, Time-Progressing, Time-Duration=0.0".to_owned(),
                    ],
                    "",
                )
            }
            "PLAY" => self.message(
                200,
                cseq,
                &[session, "Range: npt=0.000-".to_owned()],
                "",
            ),
            "TEARDOWN" => self.message(200, cseq, &[], ""),
            _ => self.message(200, cseq, &[session], ""),
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) -> (Vec<Vec<u8>>, bool) {
        self.inbound.extend_from_slice(bytes);
        let mut out = Vec::new();
        let mut close = false;
        while let Some(end) = self.inbound.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&self.inbound[..end]).into_owned();
            self.inbound.drain(..end + 4);
            let first = head.lines().next().unwrap_or_default().to_owned();
            if first.starts_with("RTSP/") {
                self.replies.push(first);
                continue;
            }
            let mut words = first.split_whitespace();
            let method = words.next().unwrap_or_default().to_owned();
            let uri = words.next().unwrap_or_default().to_owned();
            let cseq = head
                .lines()
                .find_map(|l| l.strip_prefix("CSeq: "))
                .and_then(|v| v.trim().parse().ok())
                .unwrap_or(0);
            let request = Req {
                method: method.clone(),
                uri,
                cseq,
                head,
            };
            self.log.push(request.clone());
            match self.script.get(&method).copied().unwrap_or(Act::Answer) {
                Act::Answer => out.push(self.answer(&request)),
                Act::Status(status) => out.push(self.message(status, cseq, &[], "")),
                Act::Silent => {}
                Act::Close => {
                    close = true;
                    break;
                }
            }
        }
        (out, close)
    }
}

pub struct Host2 {
    pub session: Session,
    pub peer: Peer,
    pub now: u64,
    pub conn: Option<ConnId>,
    pub actions: Vec<Action>,
    pub events: Vec<Event>,
    pub connects: usize,
    pub open_connection: bool,
    /// How long a connect takes, in microseconds.
    pub connect_takes: u64,
}

pub fn ts(us: u64) -> Instant {
    Instant::from_micros(us)
}

impl Host2 {
    pub fn new(config: Config, fixture: &MediaFixture) -> Self {
        let session = Session::open(
            Url::parse("rtsp://peer.test:8554/live").expect("url"),
            config,
            ts(0),
        )
        .expect("open");
        Self {
            session,
            peer: Peer::new(&fixture.sdp),
            now: 0,
            conn: None,
            actions: Vec::new(),
            events: Vec::new(),
            connects: 0,
            open_connection: false,
            connect_takes: 0,
        }
    }

    pub fn on_data(&mut self, bytes: &[u8]) {
        let conn = self.conn.expect("a connection");
        self.session.on_data(conn, bytes, ts(self.now));
    }

    pub fn drain(&mut self) {
        let mut steps = 0;
        while let Some(action) = self.session.poll(ts(self.now)) {
            steps += 1;
            assert!(steps < RUNAWAY_LIMIT, "runaway action loop");
            self.actions.push(action.clone());
            match action {
                Action::TcpConnect { conn, .. } => {
                    self.conn = Some(conn);
                    self.connects += 1;
                    self.open_connection = false;
                    self.now += self.connect_takes;
                    self.session.on_connected(conn, ts(self.now));
                    self.open_connection = true;
                }
                Action::Send { conn, bytes } if self.conn == Some(conn) && self.open_connection => {
                    let (replies, close) = self.peer.feed(&bytes);
                    for reply in replies {
                        self.on_data(&reply);
                    }
                    if close {
                        self.peer_closes();
                    }
                }
                Action::Close { conn } if self.conn == Some(conn) => {
                    self.conn = None;
                    self.open_connection = false;
                }
                _ => {}
            }
        }
        self.collect();
    }

    pub fn peer_closes(&mut self) {
        if let Some(conn) = self.conn.take() {
            self.open_connection = false;
            self.session.on_closed(conn, None, ts(self.now));
        }
    }

    pub fn collect(&mut self) {
        while let Some(event) = self.session.next_event() {
            self.events.push(event);
        }
    }

    pub fn run_for(&mut self, us: u64) {
        let end = self.now + us;
        let step = 100_000;
        while self.now < end {
            self.now = (self.now + step).min(end);
            self.drain();
        }
    }

    pub fn send_to_session(&mut self, bytes: &[u8]) {
        self.on_data(bytes);
        self.drain();
    }

    pub fn names(&self) -> Vec<&'static str> {
        self.events
            .iter()
            .filter_map(|e| match e {
                Event::Error { kind, .. } => Some(kind.name()),
                _ => None,
            })
            .collect()
    }
}
