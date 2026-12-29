//! Recorded sessions of the DASH and Smooth pulls: for each situation a host drives a real
//! [`Session`] on a simulated clock and logs what comes out of it: every action the session
//! surfaces, every event with the time it was read. The recording lives in
//! `golden/client/pull-sessions.txt`. `REGENERATE_PULL_SESSIONS=1` rewrites the file (never in CI).
//! Each line is `@<microseconds> <what>`, as in `hls_sessions.rs`: actions the session gave the
//! host, the closes it gave, and the events it told.

use core::time::Duration;
use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;

use broadcast_client::{Action, Config, ConnId, Event, Session, SourceKind, TransportError};
use broadcast_core::stage::Instant;
use url::Url;

const GOLDEN: &str = "golden/client/pull-sessions.txt";
const REGENERATE_ENV: &str = "REGENERATE_PULL_SESSIONS";
const SEC: u64 = 1_000_000;

fn at(us: u64) -> Instant {
    Instant::from_micros(us)
}

fn is_ended(e: &Event) -> bool {
    matches!(e, Event::Status(broadcast_client::Status::Ended))
}

fn is_fatal(e: &Event) -> bool {
    matches!(e, Event::Error { fatal: true, .. })
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[derive(Clone)]
enum Reply {
    Ok(Vec<u8>),
    OkHeaders(Vec<u8>, Vec<(&'static str, String)>),
    Status(u16),
    Full(u16, Vec<u8>, Vec<(&'static str, String)>),
    StatusHeaders(u16, Vec<(&'static str, String)>),
    Redirect(u16, String),
    Reset,
    Stall(Vec<u8>),
    StallHeaders(Vec<u8>, Vec<(&'static str, String)>),
    Hang,
}

fn ok(bytes: &[u8]) -> Reply {
    Reply::Ok(bytes.to_vec())
}

fn text(body: &str) -> Reply {
    Reply::Ok(body.as_bytes().to_vec())
}

fn status(code: u16) -> Reply {
    Reply::Status(code)
}

#[derive(Clone)]
struct Ordered {
    conn: ConnId,
    url: String,
    pick: Reply,
}

#[derive(Default)]
struct World {
    routes: HashMap<String, Vec<Reply>>,
    hits: HashMap<String, usize>,
    held: VecDeque<Ordered>,
    now: u64,
    out: String,
    events: Vec<Event>,
    wake: Option<u64>,
    stalled: HashMap<ConnId, Vec<u8>>,
    resume_range: Vec<ConnId>,
    partial: Vec<u8>,
    headers: HashMap<String, Vec<(&'static str, String)>>,
    /// The wall clock the session is told at `now`: the live manifests start at `WALL_LIVE_US`.
    wall_origin: Option<i64>,
    /// URLs whose answers carry an `ETag`, and whose conditional re-request is answered `304`.
    etag: HashMap<String, String>,
    /// URLs whose stalled body is resumed with its remaining bytes when it leaves.
    resume: std::collections::HashSet<String>,
    /// `url -> (prefix length, remaining bytes)` of a resumed request: a ranged request for `url`
    /// is answered `206` with those remaining bytes.
    resumed: HashMap<String, (usize, Vec<u8>)>,
}

impl World {
    fn body(path: &str) -> Vec<u8> {
        test_fixtures::read(path)
    }

    fn add(&mut self, url: &str, reply: Reply) {
        self.routes.entry(url.to_string()).or_default().push(reply);
    }

    fn bytes(&mut self, url: &str, path: &str) {
        self.add(url, ok(&Self::body(path)));
    }

    fn header_text(pairs: &[(&'static str, String)]) -> http::HeaderMap {
        let mut h = http::HeaderMap::new();
        for (n, v) in pairs {
            h.append(
                http::HeaderName::from_bytes(n.as_bytes()).expect("name"),
                http::HeaderValue::from_str(v).expect("value"),
            );
        }
        h
    }

    fn answer(&self, url: &str) -> Reply {
        let n = self.hits[url] - 1;
        match self.routes.get(url) {
            Some(replies) if !replies.is_empty() => replies[n.min(replies.len() - 1)].clone(),
            _ => status(404),
        }
    }

    fn now_instant(&self) -> Instant {
        at(self.now)
    }

    fn tick_wall(&self, session: &mut Session) {
        if let Some(origin) = self.wall_origin {
            let unix = origin + i64::try_from(self.now).unwrap_or(i64::MAX);
            session.set_wall_clock(
                jiff::Timestamp::from_microsecond(unix).expect("a valid timestamp"),
                at(self.now),
            );
        }
    }

    fn deliver(&mut self, session: &mut Session, item: &Ordered, reply: &Reply) {
        let conn = item.conn;
        let t = self.now_instant();
        let code = |c: u16| http::StatusCode::from_u16(c).expect("code");
        let base = self.headers.get(&item.url).cloned().unwrap_or_default();
        match reply {
            Reply::Ok(body) => {
                session.on_response(conn, code(200), &Self::header_text(&base), t);
                session.on_data(conn, body, t);
                session.on_closed(conn, None, t);
            }
            Reply::OkHeaders(body, h) => {
                session.on_response(conn, code(200), &Self::header_text(h), t);
                session.on_data(conn, body, t);
                session.on_closed(conn, None, t);
            }
            Reply::Status(c) => {
                session.on_response(conn, code(*c), &Self::header_text(&base), t);
                session.on_closed(conn, None, t);
            }
            Reply::Full(c, body, h) => {
                session.on_response(conn, code(*c), &Self::header_text(h), t);
                session.on_data(conn, body, t);
                session.on_closed(conn, None, t);
            }
            Reply::StatusHeaders(c, h) => {
                session.on_response(conn, code(*c), &Self::header_text(h), t);
                session.on_closed(conn, None, t);
            }
            Reply::Redirect(c, loc) => {
                let mut h = http::HeaderMap::new();
                h.insert(
                    http::header::LOCATION,
                    http::HeaderValue::from_str(loc).expect("location"),
                );
                session.on_response(conn, code(*c), &h, t);
                session.on_closed(conn, None, t);
            }
            Reply::Reset => {
                session.on_closed(conn, Some(TransportError::other("reset".to_string())), t);
            }
            Reply::Stall(body) => {
                session.on_response(conn, code(200), &Self::header_text(&base), t);
                if !body.is_empty() {
                    session.on_data(conn, body, t);
                }
                self.stalled.insert(conn, body.clone());
            }
            Reply::StallHeaders(body, h) => {
                session.on_response(conn, code(200), &Self::header_text(h), t);
                if !body.is_empty() {
                    session.on_data(conn, body, t);
                }
                self.stalled.insert(conn, body.clone());
                if self.resume.contains(&item.url) {
                    self.resume_range.push(conn);
                }
            }
            Reply::Hang => {}
        }
    }

    fn write_http(
        &mut self,
        conn: ConnId,
        method: &str,
        url: &str,
        headers: &http::HeaderMap,
        byte_range: Option<broadcast_core::range::ByteRange>,
    ) {
        let mut names: Vec<&str> = headers.keys().map(|k| k.as_str()).collect();
        names.sort_unstable();
        let auth: Vec<String> = headers
            .get_all(http::header::AUTHORIZATION)
            .iter()
            .map(|v| {
                let t = String::from_utf8_lossy(v.as_bytes()).into_owned();
                t.split(' ').next().unwrap_or("").to_string()
            })
            .collect();
        let range = byte_range.map(|r| format!(" range={}+{}", r.offset(), r.len()));
        let _ = writeln!(
            self.out,
            "@{} http {conn:?} {method} {url} headers={names:?} auth={auth:?}{}",
            self.now,
            range.unwrap_or_default()
        );
    }

    fn pump(&mut self, session: &mut Session) {
        while let Some(action) = session.poll(self.now_instant()) {
            match &action {
                Action::HttpRequest {
                    conn,
                    method,
                    url,
                    headers,
                    byte_range,
                    ..
                } => {
                    let url = url.to_string();
                    self.write_http(*conn, method.as_str(), &url, headers, *byte_range);
                    *self.hits.entry(url.clone()).or_insert(0) += 1;
                    let names_etag = headers
                        .get(http::header::IF_NONE_MATCH)
                        .and_then(|v| v.to_str().ok())
                        .is_some_and(|v| self.etag.get(&url).is_some_and(|e| e == v));
                    let ranged = headers.contains_key(http::header::RANGE);
                    let pick = if names_etag {
                        Reply::Status(304)
                    } else if ranged && let Some((prefix, rest)) = self.resumed.get(&url) {
                        let first = *prefix;
                        let last = first + rest.len() - 1;
                        let total = first + rest.len();
                        Reply::Full(
                            206,
                            rest.clone(),
                            vec![
                                ("content-range", format!("bytes {first}-{last}/{total}")),
                                ("etag", "\"v1\"".to_string()),
                                ("content-length", rest.len().to_string()),
                            ],
                        )
                    } else {
                        self.answer(&url)
                    };
                    let extra = self.etag.get(&url).cloned();
                    if let Some(etag) = extra {
                        self.headers
                            .entry(url.clone())
                            .or_default()
                            .push(("etag", etag));
                    }
                    self.held.push_back(Ordered {
                        conn: *conn,
                        url,
                        pick,
                    });
                }
                Action::Close { conn } => {
                    let _ = writeln!(self.out, "@{} close {conn:?}", self.now);
                    self.held.retain(|o| o.conn != *conn);
                    self.stalled.remove(conn);
                }
                Action::WakeAt(t) => {
                    let us = t.as_nanos().div_ceil(1_000);
                    if us > self.now {
                        self.wake = Some(self.wake.map_or(us, |w| w.min(us)));
                    }
                }
                other => {
                    let _ = writeln!(self.out, "@{} {other:?}", self.now);
                }
            }
        }
        self.drain_events(session);
    }

    /// One line per run of samples of the same track sharing dts, pts, flags and join, so a long
    /// recording stays readable; the run's body is the digest of its sample bodies.
    fn drain_events(&mut self, session: &mut Session) {
        let mut run: Option<(String, Vec<u8>)> = None;
        while let Some(e) = session.next_event() {
            if let Event::Sample {
                track,
                sample,
                join,
            } = &e
            {
                let head = format!(
                    "sample track={} dts={:?} pts={:?} sync={} join={}",
                    track.value(),
                    sample.timing.and_then(|t| t.dts()),
                    sample.timing.and_then(|t| t.pts()),
                    sample.flags.is_sync,
                    join.is_some()
                );
                match &mut run {
                    Some((h, data)) if *h == head => data.extend_from_slice(&sample.data),
                    _ => {
                        self.flush_run(&mut run);
                        run = Some((head, sample.data.to_vec()));
                    }
                }
                self.events.push(e);
                continue;
            }
            self.flush_run(&mut run);
            self.render_event(&e);
            self.events.push(e);
        }
        self.flush_run(&mut run);
    }

    fn flush_run(&mut self, run: &mut Option<(String, Vec<u8>)>) {
        if let Some((head, data)) = run.take() {
            let _ = writeln!(
                self.out,
                "@{} event {head} n={} fnv={:016x}",
                self.now,
                data.len(),
                fnv(&data)
            );
        }
    }

    fn render_event(&mut self, e: &Event) {
        let line = match e {
            Event::Sample { .. } => return,
            Event::Tracks(specs) => {
                let ids: Vec<u32> = specs.iter().map(|s| s.track_id.value()).collect();
                let configs: Vec<String> = specs
                    .iter()
                    .map(|s| format!("{:016x}", fnv(format!("{:?}", s.config).as_bytes())))
                    .collect();
                format!("tracks ids={ids:?} configs={configs:?}")
            }
            Event::Variants(sel) => format!(
                "variants chosen={} count={} renditions={:?}",
                sel.chosen,
                sel.variants.len(),
                sel.renditions
                    .iter()
                    .map(|r| format!("{:?}:{:?}:{:?}", r.group_id, r.name, r.language))
                    .collect::<Vec<_>>()
            ),
            Event::AudioRendition {
                index,
                name,
                language,
            } => format!("audio index={index:?} name={name:?} language={language:?}"),
            Event::DisplayChanged { .. } => "display-changed".to_string(),
            Event::Damage(d) => format!(
                "damage kind={:?} severity={:?} what={:?}",
                d.kind(),
                d.severity(),
                d.what()
            ),
            Event::Error { kind, fatal } => format!(
                "error fatal={fatal} kind={} detail={:016x}",
                kind.name(),
                fnv(format!("{kind:?}").as_bytes())
            ),
            other => format!("{other:?}"),
        };
        let _ = writeln!(self.out, "@{} event {line}", self.now);
    }

    fn answer_item(&mut self, session: &mut Session, item: Ordered) {
        let reply = item.pick.clone();
        self.deliver(session, &item, &reply);
        self.pump(session);
    }

    fn answer_in_order(&mut self, session: &mut Session) {
        while let Some(item) = self.held.pop_front() {
            self.answer_item(session, item);
        }
    }

    /// The stalled requests are closed as inactive, or resumed with their remaining bytes when
    /// their connection is in `resume_range`.
    fn stalled_events(&mut self, session: &mut Session) {
        let stalled: Vec<ConnId> = self.stalled.keys().copied().collect();
        for conn in stalled {
            let Some(prefix) = self.stalled.remove(&conn) else {
                continue;
            };
            let item = self
                .held
                .iter()
                .find(|o| o.conn == conn)
                .cloned()
                .unwrap_or(Ordered {
                    conn,
                    url: String::new(),
                    pick: Reply::Hang,
                });
            if let Some(pos) = self.resume_range.iter().position(|c| *c == conn) {
                self.resume_range.remove(pos);
                let total = prefix.len() + self.partial.len();
                let reply = Reply::Full(
                    206,
                    self.partial.clone(),
                    vec![
                        (
                            "content-range",
                            format!("bytes {}-{total}/{total}", prefix.len()),
                        ),
                        ("content-length", self.partial.len().to_string()),
                        ("etag", "\"v1\"".to_string()),
                        ("accept-ranges", "bytes".to_string()),
                    ],
                );
                self.deliver(session, &item, &reply);
            } else {
                session.on_closed(
                    conn,
                    Some(TransportError::other("inactive".to_string())),
                    self.now_instant(),
                );
            }
            self.pump(session);
        }
    }

    fn step_wake(&mut self, session: &mut Session) -> bool {
        let Some(next) = self.wake.take() else {
            return false;
        };
        if next <= self.now {
            return false;
        }
        self.now = next;
        self.tick_wall(session);
        self.pump(session);
        self.stalled_events(session);
        self.answer_in_order(session);
        self.pump(session);
        self.answer_in_order(session);
        true
    }

    fn run_until(&mut self, session: &mut Session, stop: impl Fn(&World) -> bool, steps: usize) {
        for _ in 0..steps {
            self.answer_in_order(session);
            if stop(self) {
                return;
            }
            if !self.step_wake(session) {
                return;
            }
        }
    }

    fn advance_to(&mut self, session: &mut Session, us: u64) {
        if us < self.now {
            return;
        }
        self.now = us;
        self.wake = None;
        self.tick_wall(session);
        self.pump(session);
    }
}

const TO_END_STEPS: usize = 2000;
const TO_FATAL_STEPS: usize = 300;

fn base_config(kind: SourceKind) -> Config {
    let mut config = test_harness::client::config();
    config.kind = kind;
    config.backoff.steps = vec![Duration::from_secs(1)];
    config.backoff.cap = Duration::from_secs(1);
    config
}

fn record(
    name: &str,
    url: &str,
    config: Config,
    setup: impl FnOnce(&mut World),
    drive: impl FnOnce(&mut World, &mut Session),
) -> String {
    record_with_wall(name, url, config, false, setup, drive)
}

/// The wall clock starts at the availability start time of the live DASH manifests (2023-11-14T22:13:20Z).
const WALL_START_US: i64 = 1_700_000_000 * 1_000_000;
/// The live manifests' segments become available thirty seconds after the availability start
/// time; the wall clock starts there.
const WALL_LIVE_US: i64 = WALL_START_US + 30 * 1_000_000;

fn record_with_wall(
    name: &str,
    url: &str,
    config: Config,
    wall: bool,
    setup: impl FnOnce(&mut World),
    drive: impl FnOnce(&mut World, &mut Session),
) -> String {
    let mut world = World::default();
    if wall {
        world.wall_origin = Some(WALL_LIVE_US);
    }
    setup(&mut world);
    let _ = writeln!(world.out, "## {name}");
    let mut session = Session::open(Url::parse(url).expect("url"), config, at(0)).expect("open");
    world.tick_wall(&mut session);
    world.pump(&mut session);
    drive(&mut world, &mut session);
    let _ = writeln!(world.out, "## end");
    world.out
}

fn to_end(w: &mut World, s: &mut Session) {
    w.run_until(s, |w| w.events.iter().any(is_ended), TO_END_STEPS);
}

const DASH_HOST: &str = "http://dash.test";
const DASH_VOD: &str = "http://dash.test/vod/manifest.mpd";
const DASH_LIVE: &str = "http://dash.test/live/manifest.mpd";
const SMOOTH: &str = "http://origin.test/Manifest";
const VIDEO0: &str = "http://origin.test/QualityLevels(64528)/Fragments(video=0)";
const VIDEO1: &str = "http://origin.test/QualityLevels(64528)/Fragments(video=10000000)";
const AUDIO0: &str = "http://origin.test/QualityLevels(98429)/Fragments(audio=0)";

fn dash_vod_manifest() -> String {
    let text = String::from(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
         <MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"static\" mediaPresentationDuration=\"PT3.0S\" minBufferTime=\"PT2S\">\n\
         <Period id=\"0\" start=\"PT0S\">\n\
         <AdaptationSet id=\"0\" contentType=\"video\" mimeType=\"video/mp4\">\n\
         <Representation id=\"0\" mimeType=\"video/mp4\" codecs=\"avc1.4d400d\" bandwidth=\"58141\" width=\"320\" height=\"240\">\n\
         <SegmentTemplate timescale=\"90000\" duration=\"90000\" startNumber=\"1\" initialization=\"init-stream$RepresentationID$.m4s\" media=\"chunk-stream$RepresentationID$-$Number%05d$.m4s\"/>\n\
         </Representation></AdaptationSet>\n\
         <AdaptationSet id=\"1\" contentType=\"audio\" mimeType=\"audio/mp4\">\n\
         <Representation id=\"1\" mimeType=\"audio/mp4\" codecs=\"mp4a.40.2\" bandwidth=\"96014\" audioSamplingRate=\"44100\">\n\
         <SegmentTemplate timescale=\"44100\" duration=\"44100\" startNumber=\"1\" initialization=\"init-stream$RepresentationID$.m4s\" media=\"chunk-stream$RepresentationID$-$Number%05d$.m4s\"/>\n\
         </Representation></AdaptationSet></Period></MPD>\n",
    );
    text
}

fn dash_vod_setup(w: &mut World) {
    w.add(DASH_VOD, text(&dash_vod_manifest()));
    for n in 0..2 {
        w.bytes(
            &format!("{DASH_HOST}/vod/init-stream{n}.m4s"),
            &format!("dash/init-stream{n}.m4s"),
        );
    }
    for n in 1..=3 {
        w.bytes(
            &format!("{DASH_HOST}/vod/chunk-stream0-{n:05}.m4s"),
            &format!("dash/chunk-stream0-{n:05}.m4s"),
        );
    }
    for n in 1..=4 {
        w.bytes(
            &format!("{DASH_HOST}/vod/chunk-stream1-{n:05}.m4s"),
            &format!("dash/chunk-stream1-{n:05}.m4s"),
        );
    }
}

#[derive(Clone, Copy)]
enum Addressing {
    Number,
    Time,
}

const LIVE_FIRST_NUMBER: u64 = 13;
const LIVE_EDGE: u64 = 25;
const TIMELINE_SEGMENTS: u64 = 8;

fn live_manifest(addressing: Addressing, utc: Option<(&str, &str)>) -> String {
    let mut text = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
         <MPD xmlns=\"urn:mpeg:dash:schema:mpd:2011\" type=\"dynamic\" availabilityStartTime=\"2023-11-14T22:13:20Z\" minimumUpdatePeriod=\"PT2S\" timeShiftBufferDepth=\"PT30S\" minBufferTime=\"PT2S\" suggestedPresentationDelay=\"PT6S\">\n",
    );
    if let Some((scheme, value)) = utc {
        let _ = writeln!(
            text,
            "<UTCTiming schemeIdUri=\"urn:mpeg:dash:utc:{scheme}:2014\" value=\"{value}\"/>"
        );
    }
    text.push_str("<Period id=\"0\" start=\"PT0S\">\n");
    for (id, kind, timescale, ticks) in [
        ("0", "video", 90000u64, 180000u64),
        ("1", "audio", 44100, 88200),
    ] {
        let mime = if kind == "video" {
            "video/mp4"
        } else {
            "audio/mp4"
        };
        let codecs = if kind == "video" {
            "avc1.4d400d"
        } else {
            "mp4a.40.2"
        };
        let _ = writeln!(
            text,
            "<AdaptationSet contentType=\"{kind}\" mimeType=\"{mime}\"><Representation id=\"{id}\" mimeType=\"{mime}\" codecs=\"{codecs}\" bandwidth=\"100000\">"
        );
        let media = match addressing {
            Addressing::Number => "seg/$RepresentationID$/$Number$.m4s".to_string(),
            Addressing::Time => "seg/$RepresentationID$/$Time$.m4s".to_string(),
        };
        match addressing {
            Addressing::Number => {
                let start_number = LIVE_FIRST_NUMBER;
                let _ = writeln!(
                    text,
                    "<SegmentTemplate timescale=\"{timescale}\" duration=\"{ticks}\" startNumber=\"{start_number}\" media=\"{media}\" initialization=\"seg/$RepresentationID$/init.mp4\"/>"
                );
            }
            Addressing::Time => {
                let mut s = format!(
                    "<SegmentTemplate timescale=\"{timescale}\" startNumber=\"1\" media=\"{media}\" initialization=\"seg/$RepresentationID$/init.mp4\"><SegmentTimeline>"
                );
                for n in 0..TIMELINE_SEGMENTS {
                    let t = (LIVE_FIRST_NUMBER + n - 1) * ticks;
                    let _ = write!(s, "<S t=\"{t}\" d=\"{ticks}\"/>");
                }
                s.push_str("</SegmentTimeline></SegmentTemplate>");
                let _ = writeln!(text, "{s}");
            }
        }
        text.push_str("</Representation></AdaptationSet>");
    }
    text.push_str("</Period></MPD>\n");
    text
}

fn live_setup_timeline(w: &mut World) {
    w.add(DASH_LIVE, text(&live_manifest(Addressing::Time, None)));
    for n in 0..2 {
        w.bytes(
            &format!("{DASH_HOST}/live/seg/{n}/init.mp4"),
            &format!("dash/init-stream{n}.m4s"),
        );
    }
    for (stream, ticks, stem, n_mod) in [
        (0usize, 180000u64, "chunk-stream0", 3u64),
        (1, 88200, "chunk-stream1", 4),
    ] {
        for n in 0..TIMELINE_SEGMENTS {
            let t = (LIVE_FIRST_NUMBER + n - 1) * ticks;
            let file = format!("{DASH_HOST}/live/seg/{stream}/{t}.m4s");
            w.bytes(&file, &format!("dash/{stem}-{:05}.m4s", (n % n_mod) + 1));
        }
    }
}

fn live_setup(w: &mut World, addressing: Addressing, utc: Option<(&str, &str)>) {
    w.add(DASH_LIVE, text(&live_manifest(addressing, utc)));
    let dir = format!("{DASH_HOST}/live/seg");
    let _ = dir;
    for n in 0..2 {
        w.bytes(
            &format!("{DASH_HOST}/live/seg/{n}/init.mp4"),
            &format!("dash/init-stream{n}.m4s"),
        );
    }
    for n in LIVE_FIRST_NUMBER..=LIVE_FIRST_NUMBER + 28 {
        w.bytes(
            &format!("{DASH_HOST}/live/seg/0/{n}.m4s"),
            &format!(
                "dash/chunk-stream0-{:05}.m4s",
                (n - LIVE_FIRST_NUMBER) % 3 + 1
            ),
        );
        w.bytes(
            &format!("{DASH_HOST}/live/seg/1/{n}.m4s"),
            &format!(
                "dash/chunk-stream1-{:05}.m4s",
                (n - LIVE_FIRST_NUMBER) % 4 + 1
            ),
        );
    }
}

fn smooth_bodies(w: &mut World) {
    w.bytes(SMOOTH, "smooth/av/Manifest");
    w.bytes(VIDEO0, "smooth/av/QualityLevels(64528)/Fragments(video=0)");
    w.bytes(
        VIDEO1,
        "smooth/av/QualityLevels(64528)/Fragments(video=10000000)",
    );
    w.bytes(AUDIO0, "smooth/av/QualityLevels(98429)/Fragments(audio=0)");
    w.bytes(
        "http://origin.test/QualityLevels(64528)/Fragments(video=20000000)",
        "smooth/av/QualityLevels(64528)/Fragments(video=20000000)",
    );
    w.bytes(
        "http://origin.test/QualityLevels(98429)/Fragments(audio=10214580)",
        "smooth/av/QualityLevels(98429)/Fragments(audio=10214580)",
    );
    w.bytes(
        "http://origin.test/QualityLevels(98429)/Fragments(audio=20199161)",
        "smooth/av/QualityLevels(98429)/Fragments(audio=20199161)",
    );
}

fn utc_answer(w: &mut World, url: &str, mode: &str) {
    let xsd = "2023-11-14T22:13:50.000Z";
    match mode {
        "http-xsdate" => {
            w.add(url, text(xsd));
        }
        "http-head" => {
            w.add(
                url,
                Reply::OkHeaders(
                    Vec::new(),
                    vec![("date", "Tue, 14 Nov 2023 22:13:50 GMT".to_string())],
                ),
            );
        }
        _ => {}
    }
}

fn dash_scenarios() -> Vec<String> {
    let dash = || base_config(SourceKind::Dash);
    let mut out = Vec::new();
    out.push(record(
        "dash vod: plays to the end",
        DASH_VOD,
        dash(),
        dash_vod_setup,
        to_end,
    ));
    out.push(record_with_wall(
        "dash live: plays updates until the host closes",
        DASH_LIVE,
        dash(),
        true,
        |w| live_setup(w, Addressing::Number, None),
        |w, s| {
            w.run_until(s, |w| w.now >= 6 * SEC, 60);
            s.close(w.now_instant());
            w.pump(s);
        },
    ));
    out.push(record_with_wall(
        "dash live number: a segment answers 404 twice, then arrives",
        DASH_LIVE,
        {
            let mut c = dash();
            c.max_segment_failures = 4;
            c
        },
        true,
        |w| {
            live_setup(w, Addressing::Number, None);
            let seg = format!("{DASH_HOST}/live/seg/0/{LIVE_EDGE}.m4s");
            w.routes.remove(&seg);
            w.add(&seg, status(404));
            w.add(&seg, status(404));
            w.bytes(&seg, "dash/chunk-stream0-00001.m4s");
        },
        |w, s| {
            w.run_until(s, |w| w.now >= 4 * SEC, 80);
            s.close(w.now_instant());
            w.pump(s);
        },
    ));
    out.push(record_with_wall(
        "dash live timeline: plays updates until the host closes",
        DASH_LIVE,
        dash(),
        true,
        |w| live_setup_timeline(w),
        |w, s| {
            w.run_until(s, |w| w.now >= 6 * SEC, 60);
            s.close(w.now_instant());
            w.pump(s);
        },
    ));
    out.push(record(
        "dash vod: init 403, 500, reset, then arrives",
        DASH_VOD,
        dash(),
        |w| {
            dash_vod_setup(w);
            let init = format!("{DASH_HOST}/vod/init-stream0.m4s");
            w.routes.remove(&init);
            w.add(&init, status(403));
            w.add(&init, status(500));
            w.add(&init, Reply::Reset);
            w.bytes(&init, "dash/init-stream0.m4s");
        },
        to_end,
    ));
    out.push(record(
        "dash vod: a segment always 410 is given up at the failure limit",
        DASH_VOD,
        {
            let mut c = dash();
            c.max_segment_failures = 2;
            c
        },
        |w| {
            dash_vod_setup(w);
            let seg = format!("{DASH_HOST}/vod/chunk-stream0-00002.m4s");
            w.routes.remove(&seg);
            w.add(&seg, status(410));
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_fatal), TO_FATAL_STEPS);
        },
    ));
    out.push(record(
        "dash vod: MPD redirects same origin then the other, segment redirect",
        DASH_VOD,
        dash(),
        |w| {
            dash_vod_setup(w);
            let old = format!("{DASH_HOST}/vod/old.mpd");
            let moved = format!("{DASH_HOST}/vod/moved.mpd");
            let mpd = dash_vod_manifest();
            w.add(&old, Reply::Redirect(302, moved.clone()));
            w.add(&moved, text(&mpd));
            w.add(
                &format!("{DASH_HOST}/vod/chunk-stream0-00001.m4s"),
                Reply::Redirect(302, "http://cdn.test/c0.m4s".to_string()),
            );
            w.bytes("http://cdn.test/c0.m4s", "dash/chunk-stream0-00001.m4s");
        },
        to_end,
    ));
    out.push(record(
        "dash vod: 503 Retry-After 7, 429 Retry-After HTTP-date, then ok",
        DASH_VOD,
        {
            let mut c = dash();
            c.ts_http.max_retry_after = Duration::from_secs(30);
            c
        },
        |w| {
            dash_vod_setup(w);
            w.routes.remove(DASH_VOD);
            w.add(
                DASH_VOD,
                Reply::StatusHeaders(503, vec![("retry-after", "7".to_string())]),
            );
            w.add(
                DASH_VOD,
                Reply::StatusHeaders(
                    429,
                    vec![
                        ("retry-after", "Tue, 14 Nov 2023 22:14:04 GMT".to_string()),
                        ("date", "Tue, 14 Nov 2023 22:13:34 GMT".to_string()),
                    ],
                ),
            );
        },
        |w, s| {
            w.run_until(s, |w| w.now >= 12 * SEC, 200);
            w.answer_in_order(s);
            w.run_until(s, |w| w.now >= 25 * SEC, 200);
        },
    ));
    out.push(record(
        "dash vod: MPD 403 twice then 404, given up at key failures",
        DASH_VOD,
        {
            let mut c = dash();
            c.max_key_failures = 3;
            c
        },
        |w| {
            dash_vod_setup(w);
            w.routes.remove(DASH_VOD);
            w.add(DASH_VOD, status(403));
            w.add(DASH_VOD, status(403));
            w.add(DASH_VOD, status(404));
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_fatal), TO_FATAL_STEPS);
        },
    ));
    out.push(record_with_wall(
        "dash live: 304 unchanged on the second MPD",
        DASH_LIVE,
        dash(),
        true,
        |w| {
            live_setup(w, Addressing::Number, None);
            w.etag
                .insert(DASH_LIVE.to_string(), "\"mpd-1\"".to_string());
        },
        |w, s| {
            w.run_until(s, |w| w.now >= 6 * SEC, 30);
            s.close(w.now_instant());
            w.pump(s);
        },
    ));
    out.push(record(
        "dash vod: segment body stalls after 100 bytes, resumed with Range",
        DASH_VOD,
        dash(),
        |w| {
            dash_vod_setup(w);
            let seg = format!("{DASH_HOST}/vod/chunk-stream0-00002.m4s");
            let body = World::body("dash/chunk-stream0-00002.m4s");
            w.partial = body[100..].to_vec();
            w.resume.insert(seg.clone());
            w.routes.remove(&seg);
            w.add(
                &seg,
                Reply::StallHeaders(
                    body[..100].to_vec(),
                    vec![
                        ("etag", "\"v1\"".to_string()),
                        ("accept-ranges", "bytes".to_string()),
                    ],
                ),
            );
            w.resumed.insert(seg.clone(), (100, body[100..].to_vec()));
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_ended), TO_END_STEPS);
        },
    ));
    out.push(record(
        "dash vod: stalled segment body retried whole without validator",
        DASH_VOD,
        dash(),
        |w| {
            dash_vod_setup(w);
            let seg = format!("{DASH_HOST}/vod/chunk-stream0-00002.m4s");
            let body = World::body("dash/chunk-stream0-00002.m4s");
            w.routes.remove(&seg);
            w.add(&seg, Reply::Stall(body[..100].to_vec()));
            w.bytes(&seg, "dash/chunk-stream0-00002.m4s");
        },
        to_end,
    ));
    out.push(record(
        "dash vod: segment body over Content-Length cap refused at its head",
        DASH_VOD,
        {
            let mut c = dash();
            c.max_segment_bytes = 1000;
            c
        },
        |w| {
            dash_vod_setup(w);
            let seg = format!("{DASH_HOST}/vod/chunk-stream0-00001.m4s");
            w.routes.remove(&seg);
            w.add(
                &seg,
                Reply::OkHeaders(
                    Vec::new(),
                    vec![
                        ("content-length", "9000".to_string()),
                        ("content-type", "video/mp4".to_string()),
                    ],
                ),
            );
        },
        |w, s| {
            w.run_until(s, |w| w.now >= 4 * SEC, 50);
            s.close(w.now_instant());
            w.pump(s);
        },
    ));
    out.push(record(
        "dash live: UTCTiming http-head read by HEAD, then one update",
        DASH_LIVE,
        dash(),
        |w| {
            live_setup(
                w,
                Addressing::Number,
                Some(("http-head", "http://utc.test/head")),
            );
            utc_answer(w, "http://utc.test/head", "http-head");
        },
        |w, s| {
            w.run_until(s, |w| w.now >= 2 * SEC, 30);
            s.close(w.now_instant());
            w.pump(s);
        },
    ));
    out.push(record(
        "dash live: UTCTiming http-xsdate read by GET, then one update",
        DASH_LIVE,
        dash(),
        |w| {
            live_setup(
                w,
                Addressing::Number,
                Some(("http-xsdate", "http://utc.test/xsdate")),
            );
            utc_answer(w, "http://utc.test/xsdate", "http-xsdate");
        },
        |w, s| {
            w.run_until(s, |w| w.now >= 2 * SEC, 30);
            s.close(w.now_instant());
            w.pump(s);
        },
    ));
    out.push(record(
        "dash vod: segment body over cap on the way in without Content-Length",
        DASH_VOD,
        {
            let mut c = dash();
            c.max_segment_bytes = 1000;
            c
        },
        |w| {
            dash_vod_setup(w);
            let seg = format!("{DASH_HOST}/vod/chunk-stream0-00001.m4s");
            w.routes.remove(&seg);
            w.add(&seg, Reply::Stall(vec![0u8; 1200]));
        },
        |w, s| {
            w.run_until(s, |w| w.now >= 4 * SEC, 50);
            s.close(w.now_instant());
            w.pump(s);
        },
    ));
    out
}

fn smooth_scenarios() -> Vec<String> {
    let smooth = || base_config(SourceKind::Smooth);
    let mut out = Vec::new();
    out.push(record(
        "smooth vod: plays to the end",
        SMOOTH,
        smooth(),
        smooth_bodies,
        to_end,
    ));
    out.push(record(
        "smooth vod: manifest 404 twice then arrives",
        SMOOTH,
        {
            let mut c = smooth();
            c.max_key_failures = 4;
            c
        },
        |w| {
            smooth_bodies(w);
            w.routes.remove(SMOOTH);
            w.add(SMOOTH, status(404));
            w.add(SMOOTH, status(404));
            w.bytes(SMOOTH, "smooth/av/Manifest");
        },
        to_end,
    ));
    out.push(record(
        "smooth vod: manifest 429 Retry-After 5, then arrives",
        SMOOTH,
        {
            let mut c = smooth();
            c.ts_http.max_retry_after = Duration::from_secs(30);
            c
        },
        |w| {
            smooth_bodies(w);
            w.routes.remove(SMOOTH);
            w.add(
                SMOOTH,
                Reply::StatusHeaders(429, vec![("retry-after", "5".to_string())]),
            );
            w.bytes(SMOOTH, "smooth/av/Manifest");
        },
        to_end,
    ));
    out.push(record(
        "smooth vod: a fragment 503 Retry-After 5, then arrives",
        SMOOTH,
        {
            let mut c = smooth();
            c.ts_http.max_retry_after = Duration::from_secs(30);
            c
        },
        |w| {
            smooth_bodies(w);
            w.routes.remove(VIDEO0);
            w.add(
                VIDEO0,
                Reply::StatusHeaders(503, vec![("retry-after", "5".to_string())]),
            );
            w.bytes(VIDEO0, "smooth/av/QualityLevels(64528)/Fragments(video=0)");
        },
        to_end,
    ));
    out.push(record(
        "smooth vod: a fragment 500 twice then arrives",
        SMOOTH,
        smooth(),
        |w| {
            smooth_bodies(w);
            w.routes.remove(VIDEO0);
            w.add(VIDEO0, status(500));
            w.add(VIDEO0, status(500));
            w.bytes(VIDEO0, "smooth/av/QualityLevels(64528)/Fragments(video=0)");
        },
        to_end,
    ));
    out.push(record(
        "smooth vod: a fragment resets, then arrives",
        SMOOTH,
        smooth(),
        |w| {
            smooth_bodies(w);
            w.routes.remove(VIDEO0);
            w.add(VIDEO0, Reply::Reset);
            w.bytes(VIDEO0, "smooth/av/QualityLevels(64528)/Fragments(video=0)");
        },
        to_end,
    ));
    out.push(record(
        "smooth vod: select_variant out of range and a reconnect",
        SMOOTH,
        smooth(),
        smooth_bodies,
        |w, s| {
            let t = at(w.now);
            let _ = s.select_variant(7, t);
            w.answer_in_order(s);
            w.advance_to(s, 500_000);
            w.pump(s);
            s.reconnect(at(w.now));
            w.pump(s);
            w.run_until(s, |w| w.events.iter().any(is_ended), TO_END_STEPS);
        },
    ));
    out.push(record(
        "smooth vod: close while the first fragment is in flight",
        SMOOTH,
        smooth(),
        smooth_bodies,
        |w, s| {
            if let Some(held) = w.held.pop_front() {
                w.answer_item(s, held);
            }
            s.close(w.now_instant());
            w.pump(s);
        },
    ));
    out
}

fn build() -> String {
    let mut out = String::new();
    for section in dash_scenarios().into_iter().chain(smooth_scenarios()) {
        out.push_str(&section);
        out.push('\n');
    }
    out
}

#[test]
fn recorded_pull_sessions() {
    let rendered = build();
    let path = test_fixtures::path(GOLDEN);
    if std::env::var(REGENERATE_ENV).ok().as_deref() == Some("1") {
        std::fs::write(&path, &rendered).expect("write golden");
        return;
    }
    let expected = std::fs::read_to_string(&path).expect("golden file is committed");
    assert_eq!(rendered, expected, "{GOLDEN} differs");
}
