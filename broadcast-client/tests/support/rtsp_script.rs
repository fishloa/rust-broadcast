//! A scripted RTSP peer for any number of hosts: one closure sees every request with the host it went
//! to, and gives back the bytes of the answer and whether the connection closes. The host honours
//! `PauseRead` as a real one does, by leaving what arrives unread.

use broadcast_client::{Action, Config, ConnId, Event, Session, Status};
use broadcast_core::stage::Instant;
use url::Url;

use super::rtsp_host::MediaFixture;

pub const SEC: u64 = 1_000_000;
pub const V1: &str = "RTSP/1.0";
pub const V2: &str = "RTSP/2.0";
pub const URL: &str = "rtsp://a.test:8554/live";
const STEP: u64 = 100_000;
/// How much a host reads from a connection at once.
const READ: usize = 64 * 1024;
const RUNAWAY_LIMIT: usize = 100_000;
const MAX_CONNECTS: usize = 500;

pub struct Request {
    /// When the host sent it, in microseconds.
    pub at: u64,
    pub host: String,
    pub connection: usize,
    pub head: String,
}

impl Request {
    pub fn is(&self, method: &str) -> bool {
        self.head.split(' ').next() == Some(method)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().find_map(|line| {
            let (found, value) = line.split_once(':')?;
            found.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }

    pub fn cseq(&self) -> &str {
        self.header("CSeq").expect("every request has a CSeq")
    }

    pub fn uri(&self) -> &str {
        self.head.split(' ').nth(1).expect("a request line")
    }

    pub fn is_2_0(&self) -> bool {
        self.head
            .lines()
            .next()
            .is_some_and(|line| line.ends_with(V2))
    }
}

#[derive(Default)]
pub struct Reply {
    pub bytes: Vec<u8>,
    pub close: bool,
}

impl From<Vec<u8>> for Reply {
    fn from(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            close: false,
        }
    }
}

pub fn closing(bytes: Vec<u8>) -> Reply {
    Reply { bytes, close: true }
}

/// An answer with a status, and `headers` as whole lines.
pub fn status(version: &str, code: u16, request: &Request, headers: &str) -> Vec<u8> {
    format!(
        "{version} {code} X\r\nCSeq: {}\r\n{headers}\r\n",
        request.cseq()
    )
    .into_bytes()
}

/// The answer of a server that plays `sdp`.
pub fn ok(version: &str, request: &Request, sdp: &str) -> Vec<u8> {
    const SESSION: &str = "Session: abcdefgh12;timeout=60\r\n";
    let (headers, body) = match request.head.split(' ').next().unwrap_or_default() {
        "OPTIONS" => (
            "Public: OPTIONS, DESCRIBE, SETUP, PLAY, TEARDOWN, SET_PARAMETER\r\n".to_owned(),
            "",
        ),
        "DESCRIBE" => (
            format!(
                "Content-Base: {}/\r\nContent-Type: application/sdp\r\nContent-Length: {}\r\n",
                request.uri().trim_end_matches('/'),
                sdp.len()
            ),
            sdp,
        ),
        "SETUP" => {
            let transport = request.header("Transport").expect("an offer");
            let channels = transport
                .split(';')
                .find_map(|part| part.trim_matches('"').strip_prefix("interleaved="))
                .expect("interleaved channels");
            (setup_headers(channels), "")
        }
        "PLAY" => (format!("{SESSION}Range: npt=0.000-\r\n"), ""),
        _ => (String::new(), ""),
    };
    let mut answer = status(version, 200, request, &headers);
    answer.extend(body.bytes());
    answer
}

pub fn setup_headers(channels: &str) -> String {
    format!(
        "Transport: RTP/AVP/TCP;unicast;interleaved={channels}\r\nSession: abcdefgh12;timeout=60\r\n\
         Accept-Ranges: npt\r\nMedia-Properties: No-Seeking, Time-Progressing, Time-Duration=0.0\r\n"
    )
}

/// Track, DTS, PTS, bytes, and whether it is a key frame.
pub type Stamp = (u32, Option<i64>, Option<i64>, usize, bool);

pub type Script<'s> = &'s mut dyn FnMut(&Request) -> Reply;

pub struct Player {
    pub session: Session,
    pub now: u64,
    pub conn: Option<ConnId>,
    pub connects: Vec<(String, u64)>,
    /// Every action the session asked for, in order, as polled by [`Player::drain`].
    pub actions: Vec<Action>,
    pub log: Vec<Request>,
    pub events: Vec<Event>,
    pub paused: bool,
    host: String,
    inbound: Vec<u8>,
    unread: Vec<u8>,
}

pub fn ts(us: u64) -> Instant {
    Instant::from_micros(us)
}

impl Player {
    pub fn new(config: Config, url: &str) -> Self {
        let url = Url::parse(url).expect("a URL");
        Self {
            session: Session::open(url, config, ts(0)).expect("the session opens"),
            now: 0,
            conn: None,
            connects: Vec::new(),
            actions: Vec::new(),
            log: Vec::new(),
            events: Vec::new(),
            paused: false,
            host: String::new(),
            inbound: Vec::new(),
            unread: Vec::new(),
        }
    }

    pub fn give(&mut self, bytes: &[u8]) {
        if self.paused {
            self.unread.extend_from_slice(bytes);
        } else if let Some(conn) = self.conn {
            self.session.on_data(conn, bytes, ts(self.now));
        }
    }

    pub fn server_closes(&mut self) {
        if let Some(conn) = self.conn.take() {
            self.session.on_closed(conn, None, ts(self.now));
        }
    }

    fn sent(&mut self, bytes: &[u8], script: Script) {
        self.inbound.extend_from_slice(bytes);
        while let Some(end) = self.inbound.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&self.inbound[..end]).into_owned();
            self.inbound.drain(..end + 4);
            let request = Request {
                at: self.now,
                host: self.host.clone(),
                connection: self.connects.len(),
                head,
            };
            let reply = if request.head.starts_with("RTSP/") {
                Reply::default()
            } else {
                script(&request)
            };
            self.log.push(request);
            self.give(&reply.bytes);
            if reply.close {
                self.server_closes();
            }
        }
    }

    pub fn drain(&mut self, script: Script) {
        let mut steps = 0;
        while let Some(action) = self.session.poll(ts(self.now)) {
            steps += 1;
            assert!(steps < RUNAWAY_LIMIT, "runaway actions");
            self.actions.push(action.clone());
            match action {
                Action::TcpConnect { conn, host, .. } => {
                    self.connects.push((host.clone(), self.now));
                    assert!(self.connects.len() < MAX_CONNECTS, "runaway connections");
                    self.conn = Some(conn);
                    self.host = host;
                    self.paused = false;
                    self.inbound.clear();
                    self.unread.clear();
                    self.session.on_connected(conn, ts(self.now));
                }
                Action::Send { conn, bytes } if self.conn == Some(conn) => {
                    self.sent(&bytes, script);
                }
                Action::Close { conn } if self.conn == Some(conn) => self.conn = None,
                Action::PauseRead { .. } => self.paused = true,
                Action::ResumeRead { .. } => {
                    self.paused = false;
                    let unread = std::mem::take(&mut self.unread);
                    let mut pieces = unread.chunks(READ);
                    while let Some(piece) = pieces.next() {
                        if self.paused {
                            self.unread.extend_from_slice(piece);
                            pieces.for_each(|rest| self.unread.extend_from_slice(rest));
                            break;
                        }
                        self.give(piece);
                    }
                }
                _ => {}
            }
        }
        while let Some(event) = self.session.next_event() {
            self.events.push(event);
        }
    }

    pub fn run(&mut self, us: u64, script: Script) {
        let end = self.now + us;
        while self.now < end {
            self.now += STEP;
            self.drain(script);
        }
    }

    pub fn play(&mut self, frames: &[Vec<u8>], script: Script) {
        for frame in frames {
            self.give(frame);
            self.drain(script);
        }
    }

    pub fn samples(&self) -> usize {
        let is_sample = |e: &&Event| matches!(e, Event::Sample { .. });
        self.events.iter().filter(is_sample).count()
    }

    pub fn stamps(&self) -> Vec<Stamp> {
        self.events
            .iter()
            .filter_map(|e| match e {
                Event::Sample { track, sample, .. } => Some((
                    track.value(),
                    sample.timing.and_then(|t| t.dts()),
                    sample.timing.and_then(|t| t.pts()),
                    sample.data.len(),
                    sample.flags.is_sync,
                )),
                _ => None,
            })
            .collect()
    }

    pub fn errors(&self) -> Vec<(&'static str, bool)> {
        self.events
            .iter()
            .filter_map(|e| match e {
                Event::Error { kind, fatal } => Some((kind.name(), *fatal)),
                _ => None,
            })
            .collect()
    }

    pub fn reconnects(&self) -> usize {
        let told = |e: &&Event| matches!(e, Event::Status(Status::Reconnecting { .. }));
        self.events.iter().filter(told).count()
    }

    pub fn count(&self, method: &str) -> usize {
        self.log.iter().filter(|r| r.is(method)).count()
    }
}

pub fn fixture() -> (String, Vec<Vec<u8>>) {
    let fixture = MediaFixture::load();
    let frames = fixture.frames();
    (fixture.sdp, frames)
}
