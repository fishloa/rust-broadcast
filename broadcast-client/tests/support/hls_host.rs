use std::collections::{BTreeSet, HashMap, VecDeque};
use url::Url;

use broadcast_client::{Action, Config, ConnId, Event, Session, SourceKind, TransportError};
use broadcast_core::stage::Instant;

/// The harness's microsecond clock as the session's `now`.
fn ts(us: u64) -> Instant {
    Instant::from_micros(us)
}

pub const ORIGIN: &str = "http://origin.test";
pub const TS_PLAYLIST_URL: &str = "http://origin.test/hls/index.m3u8";
pub const TS_SEG0_URL: &str = "http://origin.test/hls/index0.ts";
pub const TS_SEG1_URL: &str = "http://origin.test/hls/index1.ts";
pub const MS: u64 = 1_000;
pub const SEC: u64 = 1_000_000;
pub const BASE_DATE: &str = "Mon, 26 Oct 2026 08:39:04 GMT";
pub const PLUS_30S: &str = "Mon, 26 Oct 2026 08:39:34 GMT";
pub const PLUS_1H: &str = "Mon, 26 Oct 2026 09:39:04 GMT";

const TS_FIXTURE_DIR: &str = "../fixtures/hls/ts-hls";
const CMAF_FIXTURE_DIR: &str = "hls/cmaf-fmp4";

pub fn ts_playlist() -> Vec<u8> {
    test_fixtures::read(&format!("{TS_FIXTURE_DIR}/index.m3u8"))
}

pub fn ts_segment(n: usize) -> Vec<u8> {
    test_fixtures::read(&format!("{TS_FIXTURE_DIR}/index{n}.ts"))
}

pub fn cmaf_init() -> Vec<u8> {
    test_fixtures::read(&format!("{CMAF_FIXTURE_DIR}/init.mp4"))
}

pub fn cmaf_segment(n: usize) -> Vec<u8> {
    test_fixtures::read(&format!("{CMAF_FIXTURE_DIR}/index{n}.m4s"))
}

pub fn cmaf_playlist_text() -> String {
    "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n\
     #EXT-X-PLAYLIST-TYPE:VOD\n#EXT-X-MAP:URI=\"init.mp4\"\n\
     #EXTINF:1.000,\nindex0.m4s\n#EXTINF:1.000,\nindex1.m4s\n#EXTINF:1.000,\nindex2.m4s\n\
     #EXT-X-ENDLIST\n"
        .to_string()
}

pub fn master_text(variant_uri: &str) -> String {
    format!(
        "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360,CODECS=\"avc1.4d400d,mp4a.40.2\"\n{variant_uri}\n"
    )
}

pub fn two_variant_master_text() -> String {
    "#EXTM3U\n\
     #EXT-X-STREAM-INF:BANDWIDTH=200000,RESOLUTION=320x180\nlow/index.m3u8\n\
     #EXT-X-STREAM-INF:BANDWIDTH=900000,RESOLUTION=1280x720\nhigh/index.m3u8\n"
        .to_string()
}

pub fn live_playlist_text(msn: u64, segments: &[&str]) -> String {
    let mut s = format!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:{msn}\n"
    );
    for seg in segments {
        s.push_str(&format!("#EXTINF:2.000,\n{seg}\n"));
    }
    s
}

pub fn hls_config() -> Config {
    {
        let mut new_config = test_harness::client::config();
        new_config.kind = SourceKind::Hls;
        new_config
    }
}

pub fn full(code: u16, body: Vec<u8>, headers: http::HeaderMap) -> Reply {
    Reply::Full(super::status(code), body, headers)
}

/// A status-only reply from a numeric code.
pub fn status_only(code: u16) -> Reply {
    Reply::Status(super::status(code))
}

/// A statused reply with headers from a numeric code.
pub fn status_with(code: u16, headers: http::HeaderMap) -> Reply {
    Reply::StatusHeaders(super::status(code), headers)
}

#[derive(Debug, Clone)]
pub enum Reply {
    Ok(Vec<u8>),
    OkHeaders(Vec<u8>, http::HeaderMap),
    Full(http::StatusCode, Vec<u8>, http::HeaderMap),
    Status(http::StatusCode),
    StatusHeaders(http::StatusCode, http::HeaderMap),
    Redirect(String),
    TransportError,
    ResetMid(Vec<u8>),
    StallWith(http::StatusCode, Vec<u8>, http::HeaderMap),
    Hang,
}

#[derive(Debug, Clone)]
pub struct Seen {
    pub conn: ConnId,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub at_us: u64,
}

impl Seen {
    pub fn authorization(&self) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
            .map(|(_, v)| v.as_str())
    }
}

pub struct Host {
    pub session: Session,
    pub now: u64,
    pub chunk: usize,
    pub events: Vec<Event>,
    pub seen: Vec<Seen>,
    pub closes: Vec<ConnId>,
    pub wakes: BTreeSet<u64>,
    routes: HashMap<String, Vec<Reply>>,
    hits: HashMap<String, usize>,
    inflight: VecDeque<Seen>,
    hung: Vec<Seen>,
    pub hold_events: bool,
}

impl Host {
    pub fn new(url: &str, config: Config) -> Self {
        let session = Session::open(Url::parse(url).unwrap(), config, ts(0)).expect("open");
        Self {
            session,
            now: 0,
            chunk: 65_536,
            events: Vec::new(),
            seen: Vec::new(),
            closes: Vec::new(),
            wakes: BTreeSet::new(),
            routes: HashMap::new(),
            hits: HashMap::new(),
            inflight: VecDeque::new(),
            hung: Vec::new(),
            hold_events: false,
        }
    }

    pub fn route(&mut self, url: &str, replies: Vec<Reply>) -> &mut Self {
        self.routes.insert(url.to_string(), replies);
        self
    }

    pub fn ok(&mut self, url: &str, body: Vec<u8>) -> &mut Self {
        self.route(url, vec![Reply::Ok(body)])
    }

    pub fn hits(&self, url: &str) -> usize {
        self.hits.get(url).copied().unwrap_or(0)
    }

    pub fn hung(&self) -> &[Seen] {
        &self.hung
    }

    pub fn requests_to(&self, url: &str) -> Vec<&Seen> {
        self.seen.iter().filter(|s| s.url == url).collect()
    }

    pub fn collect(&mut self) {
        while let Some(action) = self.session.poll(ts(self.now)) {
            match action {
                Action::HttpRequest {
                    conn, url, headers, ..
                } => {
                    let seen = Seen {
                        conn,
                        url: url.to_string(),
                        headers: headers
                            .iter()
                            .map(|(n, v)| {
                                (n.as_str().to_string(), v.to_str().unwrap_or("").to_string())
                            })
                            .collect(),
                        at_us: self.now,
                    };
                    self.seen.push(seen.clone());
                    self.inflight.push_back(seen);
                }
                Action::Close { conn } => {
                    self.closes.push(conn);
                    self.inflight.retain(|s| s.conn != conn);
                    self.hung.retain(|s| s.conn != conn);
                }
                Action::WakeAt(t) if t.as_nanos().div_ceil(1_000) > self.now => {
                    self.wakes.insert(t.as_nanos().div_ceil(1_000));
                }
                _ => {}
            }
        }
        while !self.hold_events
            && let Some(e) = self.session.next_event()
        {
            self.events.push(e);
        }
    }

    fn reply_for(&mut self, url: &str) -> Reply {
        let n = self.hits.entry(url.to_string()).or_insert(0);
        let idx = *n;
        *n += 1;
        match self.routes.get(url) {
            Some(replies) if !replies.is_empty() => replies[idx.min(replies.len() - 1)].clone(),
            _ => Reply::Status(http::StatusCode::NOT_FOUND),
        }
    }

    fn respond(&mut self, req: Seen) {
        let reply = self.reply_for(&req.url);
        let conn = req.conn;
        match reply {
            Reply::Ok(body) => {
                self.session.on_response(
                    conn,
                    http::StatusCode::OK,
                    &http::HeaderMap::new(),
                    ts(self.now),
                );
                for chunk in body.chunks(self.chunk.max(1)) {
                    self.session.on_data(conn, chunk, ts(self.now));
                }
                self.session.on_closed(conn, None, ts(self.now));
            }
            Reply::OkHeaders(body, headers) => {
                self.session
                    .on_response(conn, http::StatusCode::OK, &headers, ts(self.now));
                for chunk in body.chunks(self.chunk.max(1)) {
                    self.session.on_data(conn, chunk, ts(self.now));
                }
                self.session.on_closed(conn, None, ts(self.now));
            }
            Reply::Full(code, body, headers) => {
                self.session.on_response(conn, code, &headers, ts(self.now));
                for chunk in body.chunks(self.chunk.max(1)) {
                    self.session.on_data(conn, chunk, ts(self.now));
                }
                self.session.on_closed(conn, None, ts(self.now));
            }
            Reply::Status(code) => {
                self.session
                    .on_response(conn, code, &http::HeaderMap::new(), ts(self.now));
                self.session.on_closed(conn, None, ts(self.now));
            }
            Reply::StatusHeaders(code, headers) => {
                self.session.on_response(conn, code, &headers, ts(self.now));
                self.session.on_closed(conn, None, ts(self.now));
            }
            Reply::Redirect(loc) => {
                let mut headers = http::HeaderMap::new();
                headers.insert(
                    http::header::LOCATION,
                    http::HeaderValue::from_str(&loc).expect("a test writes a valid location"),
                );
                self.session
                    .on_response(conn, http::StatusCode::FOUND, &headers, ts(self.now));
            }
            Reply::TransportError => {
                self.session.on_closed(
                    conn,
                    Some(TransportError::other("reset".to_string())),
                    ts(self.now),
                );
            }
            Reply::ResetMid(partial) => {
                self.session.on_response(
                    conn,
                    http::StatusCode::OK,
                    &http::HeaderMap::new(),
                    ts(self.now),
                );
                self.session.on_data(conn, &partial, ts(self.now));
                self.session.on_closed(
                    conn,
                    Some(TransportError::other("reset".to_string())),
                    ts(self.now),
                );
            }
            Reply::StallWith(status, body, headers) => {
                self.session
                    .on_response(conn, status, &headers, ts(self.now));
                for chunk in body.chunks(self.chunk.max(1)) {
                    self.session.on_data(conn, chunk, ts(self.now));
                }
            }
            Reply::Hang => self.hung.push(req),
        }
    }

    pub fn step(&mut self) -> bool {
        self.collect();
        if let Some(req) = self.inflight.pop_front() {
            self.respond(req);
            return true;
        }
        if let Some(t) = self.wakes.range((self.now + 1)..).next().copied() {
            self.wakes.remove(&t);
            self.now = t;
            return true;
        }
        false
    }

    pub fn run_until(&mut self, stop: impl Fn(&[Event]) -> bool, max_steps: usize) {
        for _ in 0..max_steps {
            self.collect();
            if stop(&self.events) {
                return;
            }
            if !self.step() {
                self.collect();
                return;
            }
        }
        self.collect();
    }

    pub fn run_to_end(&mut self) {
        self.run_until(|evs| evs.iter().any(is_ended), 10_000);
    }

    pub fn samples(&self) -> usize {
        self.events
            .iter()
            .filter(|e| matches!(e, Event::Sample { .. }))
            .count()
    }
}

pub fn is_ended(e: &Event) -> bool {
    matches!(e, Event::Status(broadcast_client::Status::Ended))
}

pub fn drain_actions(session: &mut Session, now: u64) -> Vec<Action> {
    let mut out = Vec::new();
    while let Some(a) = session.poll(ts(now)) {
        out.push(a);
    }
    out
}

pub fn drain_events(session: &mut Session) -> Vec<Event> {
    let mut out = Vec::new();
    while let Some(e) = session.next_event() {
        out.push(e);
    }
    out
}

pub fn http_requests(actions: &[Action]) -> Vec<(ConnId, String)> {
    actions
        .iter()
        .filter_map(|a| match a {
            Action::HttpRequest { conn, url, .. } => Some((*conn, url.to_string())),
            _ => None,
        })
        .collect()
}

pub fn oracle_events(playlist_url: &str, bodies: &HashMap<String, Vec<u8>>) -> Vec<Event> {
    use hls_runtime::client::{Action as HlsAction, HlsClient, Output};
    let mut client = HlsClient::new(
        hls_runtime::client::HlsClientConfig::new(
            url::Url::parse(playlist_url).expect("URL"),
            test_harness::collect::ts_limits(),
            test_harness::limits::hls(),
            test_harness::client::DEFAULT_HLS_BOUNDS,
            test_harness::isobmff_limits(),
        )
        .with_max_queued_output_bytes(core::num::NonZeroUsize::MAX),
    );
    let mut out = Vec::new();
    let mut joins: HashMap<broadcast_core::ids::TrackId, transmux::LiveJoin> = HashMap::new();
    for _ in 0..10_000 {
        while let Some(o) = client.next_output() {
            match o {
                Output::Tracks(t) => {
                    for spec in &t {
                        if let Some(j) = transmux::LiveJoin::for_config(&spec.config) {
                            joins.entry(spec.track_id).or_insert(j);
                        }
                    }
                    out.push(Event::Tracks(t));
                }
                Output::Samples { track_id, samples } => {
                    for sample in samples {
                        let join = joins.get_mut(&track_id).map(|j| j.push(&sample));
                        out.push(Event::Sample {
                            track: track_id,
                            sample,
                            join,
                        });
                    }
                }
                Output::DisplayChanged {
                    track_id,
                    pts,
                    display,
                } => out.push(Event::DisplayChanged {
                    track: track_id,
                    pts,
                    display,
                }),
                Output::Discontinuity => {
                    joins.values_mut().for_each(transmux::LiveJoin::rejoin);
                    out.push(Event::Discontinuity);
                }
                Output::EndOfStream => return out,
                _ => {}
            }
        }
        match client.poll() {
            Some(a @ HlsAction::FetchPlaylist { .. }) => {
                let url = a.playlist_request_url().expect("playlist url");
                client
                    .on_playlist(bodies.get(url.as_str()).expect("oracle playlist body"))
                    .expect("oracle playlist");
            }
            Some(HlsAction::FetchResource { id, url, .. }) => {
                client
                    .on_resource(id, bodies.get(url.as_str()).expect("oracle resource body"))
                    .expect("oracle resource");
            }
            Some(_) => {}
            None => break,
        }
    }
    out
}

pub fn data_events(events: &[Event]) -> Vec<Event> {
    events
        .iter()
        .filter(|e| {
            matches!(
                e,
                Event::Tracks(_)
                    | Event::Sample { .. }
                    | Event::DisplayChanged { .. }
                    | Event::Discontinuity
            )
        })
        .cloned()
        .collect()
}

pub fn statuses(events: &[Event]) -> Vec<broadcast_client::Status> {
    events
        .iter()
        .filter_map(|e| match e {
            Event::Status(s) => Some(s.clone()),
            _ => None,
        })
        .collect()
}

pub fn ts_bodies() -> HashMap<String, Vec<u8>> {
    let mut m = HashMap::new();
    m.insert(TS_PLAYLIST_URL.to_string(), ts_playlist());
    m.insert(TS_SEG0_URL.to_string(), ts_segment(0));
    m.insert(TS_SEG1_URL.to_string(), ts_segment(1));
    m
}

pub fn host_with(bodies: &HashMap<String, Vec<u8>>, url: &str, config: Config) -> Host {
    let mut h = Host::new(url, config);
    for (u, b) in bodies {
        h.ok(u, b.clone());
    }
    h
}

pub const CMAF_BASE: &str = "http://origin.test/c";
pub const CMAF_PLAYLIST_URL: &str = "http://origin.test/c/index.m3u8";

pub fn cmaf_bodies() -> HashMap<String, Vec<u8>> {
    let mut m = HashMap::new();
    m.insert(
        CMAF_PLAYLIST_URL.to_string(),
        cmaf_playlist_text().into_bytes(),
    );
    m.insert(format!("{CMAF_BASE}/init.mp4"), cmaf_init());
    for i in 0..3 {
        m.insert(format!("{CMAF_BASE}/index{i}.m4s"), cmaf_segment(i));
    }
    m
}
