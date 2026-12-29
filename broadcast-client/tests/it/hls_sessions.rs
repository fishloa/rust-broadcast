//! Recorded behaviour of the HLS source: for a series of real sessions, what the session does at
//! every step, as the code is today. Every action and every event the session surfaces is timed
//! with the host clock it came out at (`@<microseconds> ...`), and the recording lives in
//! `golden/client/hls-sessions.txt`. A change to the source shows here.
//! `REGENERATE_CLIENT_SESSIONS=1` rewrites the file (never in CI).

use crate::support;

use core::time::Duration;
use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;

use broadcast_client::{Action, Config, ConnId, Event, Session, Status, TransportError};
use broadcast_core::stage::Instant;
use support::hls_host::hls_config;
use url::Url;

const GOLDEN: &str = "golden/client/hls-sessions.txt";
const REGENERATE_ENV: &str = "REGENERATE_CLIENT_SESSIONS";
const ORIGIN: &str = "http://origin.test";
const TS_VOD_URL: &str = "http://origin.test/t/index.m3u8";
const FMP4_URL: &str = "http://origin.test/c/index.m3u8";
const FMP4_INIT_URL: &str = "http://origin.test/c/init.mp4";
const MASTER_URL: &str = "http://origin.test/m/master.m3u8";

fn at(us: u64) -> Instant {
    Instant::from_micros(us)
}

fn is_ended(e: &Event) -> bool {
    matches!(e, Event::Status(Status::Ended))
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
    StatusHeaders(u16, Vec<(&'static str, String)>),
    Redirect(u16, String),
    Reset,
    Stall(Vec<u8>),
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

fn with<const N: usize>(
    headers: [(&'static str, String); N],
    name: &'static str,
    value: &str,
) -> Vec<(&'static str, String)> {
    let mut all: Vec<(&'static str, String)> = headers.into();
    all.push((name, value.to_string()));
    all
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
}

impl World {
    fn body(path: &str) -> Vec<u8> {
        test_fixtures::read(path)
    }

    fn add(&mut self, url: &str, reply: Reply) {
        self.routes.entry(url.to_string()).or_default().push(reply);
    }

    fn ok(&mut self, url: &str, body: &str) {
        self.add(url, text(body));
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

    fn deliver(&mut self, session: &mut Session, item: &Ordered, reply: &Reply) {
        let conn = item.conn;
        let t = self.now_instant();
        let code = |c: u16| http::StatusCode::from_u16(c).expect("code");
        let empty = http::HeaderMap::new();
        match reply {
            Reply::Ok(body) => {
                session.on_response(conn, code(200), &empty, t);
                session.on_data(conn, body, t);
                session.on_closed(conn, None, t);
            }
            Reply::OkHeaders(body, h) => {
                session.on_response(conn, code(200), &Self::header_text(h), t);
                session.on_data(conn, body, t);
                session.on_closed(conn, None, t);
            }
            Reply::Status(c) => {
                session.on_response(conn, code(*c), &empty, t);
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
                session.on_response(conn, code(200), &empty, t);
                if !body.is_empty() {
                    session.on_data(conn, body, t);
                }
                self.stalled.insert(conn, body.clone());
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
        let cookie = headers.contains_key(http::header::COOKIE);
        let range = byte_range.map(|r| format!(" range={}+{}", r.offset(), r.len()));
        let _ = writeln!(
            self.out,
            "@{} http {conn:?} {method} {url} headers={names:?} auth={auth:?} cookie={cookie}{}",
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
                    let pick = self.answer(&url);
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

    fn answer_reversed(&mut self, session: &mut Session) {
        let mut items: Vec<Ordered> = self.held.drain(..).collect();
        items.reverse();
        for item in items {
            self.answer_item(session, item);
        }
    }

    fn stalled_events(&mut self, session: &mut Session) {
        let stalled: Vec<ConnId> = self.stalled.keys().copied().collect();
        for conn in stalled {
            let Some(prefix) = self.stalled.remove(&conn) else {
                continue;
            };
            let url = self
                .held
                .iter()
                .find(|o| o.conn == conn)
                .map(|o| o.url.clone())
                .unwrap_or_default();
            let item = Ordered {
                conn,
                url,
                pick: Reply::Hang,
            };
            if let Some(pos) = self.resume_range.iter().position(|c| *c == conn) {
                self.resume_range.remove(pos);
                let total = prefix.len() + self.partial.len();
                let reply = Reply::OkHeaders(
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
        self.pump(session);
        self.stalled_events(session);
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
        self.pump(session);
    }
}

fn base_config() -> Config {
    let mut config = hls_config();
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
    let mut world = World::default();
    setup(&mut world);
    let _ = writeln!(world.out, "## {name}");
    let mut session = Session::open(Url::parse(url).expect("url"), config, at(0)).expect("open");
    world.pump(&mut session);
    drive(&mut world, &mut session);
    let _ = writeln!(world.out, "## end");
    world.out
}

fn fmp4_playlist() -> String {
    format!(
        "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n\
         #EXT-X-MAP:URI=\"{FMP4_INIT_URL}\"\n#EXTINF:1.0,\nindex0.m4s\n#EXTINF:1.0,\nindex1.m4s\n\
         #EXTINF:1.0,\nindex2.m4s\n#EXT-X-ENDLIST\n"
    )
}

fn fmp4_bodies(w: &mut World) {
    w.ok(FMP4_URL, &fmp4_playlist());
    w.bytes(FMP4_INIT_URL, "hls/cmaf-fmp4/init.mp4");
    for n in 0..3 {
        w.bytes(
            &format!("{ORIGIN}/c/index{n}.m4s"),
            &format!("hls/cmaf-fmp4/index{n}.m4s"),
        );
    }
}

fn ts_vod(w: &mut World) {
    w.bytes(TS_VOD_URL, "hls/recording/index.m3u8");
    w.bytes(&format!("{ORIGIN}/t/index0.ts"), "hls/recording/index0.ts");
    w.bytes(&format!("{ORIGIN}/t/index1.ts"), "hls/recording/index1.ts");
}

fn media_playlist(msn: u64, segs: &[&str], end: bool) -> String {
    let mut text = format!(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:{msn}\n"
    );
    for s in segs {
        text.push_str(&format!("#EXTINF:1.0,\n{s}\n"));
    }
    if end {
        text.push_str("#EXT-X-ENDLIST\n");
    }
    text
}

/// Segment `n` of the recording's continuing TS timeline: the real two-second `index0.ts`, the
/// real one-second `index1.ts`, then one-second slices of the real forty-second capture.
fn ts_seg(n: u64) -> Reply {
    if n == 0 {
        return ok(&World::body("hls/recording/index0.ts"));
    }
    if n == 1 {
        return ok(&World::body("hls/recording/index1.ts"));
    }
    let long = World::body("ts/h264-aac-40s.ts");
    let slice = 188 * 167;
    let start = usize::try_from(n - 2).unwrap_or(0) * slice;
    if start >= long.len() {
        return ok(&World::body("hls/recording/index1.ts"));
    }
    let end = (start + slice).min(long.len());
    Reply::Ok(long[start..end].to_vec())
}

const TO_END_STEPS: usize = 200;

/// A playlist fetch that never arrives, then the playlist.
fn hang_playlist(w: &mut World) {
    w.routes.insert(FMP4_URL.into(), Vec::new());
    w.add(FMP4_URL, Reply::Hang);
    w.ok(FMP4_URL, &fmp4_playlist());
}

fn scenario_ts_vod() -> String {
    record(
        "ts vod to the end",
        TS_VOD_URL,
        base_config(),
        ts_vod,
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_ended), TO_END_STEPS);
        },
    )
}

fn scenario_fmp4_vod() -> String {
    record(
        "fmp4 vod to the end",
        FMP4_URL,
        base_config(),
        fmp4_bodies,
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_ended), TO_END_STEPS);
        },
    )
}

fn scenario_live_ts() -> String {
    record(
        "live ts: three windows over ts and the end",
        "http://origin.test/li/live.m3u8",
        base_config(),
        |w| {
            let base = "http://origin.test/li/live.m3u8";
            w.add(
                base,
                text(&media_playlist(0, &["s0.ts", "s1.ts", "s2.ts"], false)),
            );
            w.add(
                base,
                text(&media_playlist(1, &["s1.ts", "s2.ts", "s3.ts"], false)),
            );
            w.add(
                base,
                text(&media_playlist(2, &["s2.ts", "s3.ts", "s4.ts"], false)),
            );
            w.add(
                base,
                text(&media_playlist(3, &["s3.ts", "s4.ts", "s5.ts"], true)),
            );
            for n in 0..6 {
                w.add(&format!("{ORIGIN}/li/s{n}.ts"), ts_seg(n));
            }
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_ended), 400);
        },
    )
}

fn scenario_reverse_order() -> String {
    record(
        "fmp4 vod answered newest first",
        FMP4_URL,
        base_config(),
        fmp4_bodies,
        |w, s| {
            for _ in 0..20 {
                w.answer_reversed(s);
                if w.events.iter().any(is_ended) {
                    break;
                }
                if !w.step_wake(s) {
                    break;
                }
            }
        },
    )
}

fn scenario_segment_404_then_ok() -> String {
    let mut cfg = base_config();
    cfg.max_segment_failures = 2;
    record(
        "fmp4 vod: segment 1 answers 404 twice, then arrives",
        FMP4_URL,
        cfg,
        |w| {
            fmp4_bodies(w);
            let seg = format!("{ORIGIN}/c/index1.m4s");
            w.routes.remove(&seg);
            w.add(&seg, status(404));
            w.add(&seg, status(404));
            w.bytes(&seg, "hls/cmaf-fmp4/index1.m4s");
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_ended), TO_END_STEPS);
        },
    )
}

fn scenario_segment_given_up() -> String {
    let mut cfg = base_config();
    cfg.max_segment_failures = 2;
    record(
        "fmp4 vod: segment 1 always answers 410, given up after 2 tries",
        FMP4_URL,
        cfg,
        |w| {
            fmp4_bodies(w);
            let seg = format!("{ORIGIN}/c/index1.m4s");
            w.routes.remove(&seg);
            w.add(&seg, status(410));
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_fatal), 100);
        },
    )
}

fn scenario_playlist_refused() -> String {
    let mut cfg = base_config();
    cfg.hls_bounds =
        cfg.hls_bounds
            .with_max_playlist_failures(broadcast_net::backoff::RetryLimit::AtMost(
                core::num::NonZeroU32::new(3).expect("non-zero"),
            ));
    record(
        "vod playlist: 503 Retry-After 7, 429 Retry-After HTTP-date, then ok",
        FMP4_URL,
        cfg,
        |w| {
            w.add(
                FMP4_URL,
                Reply::StatusHeaders(503, with([], "retry-after", "7")),
            );
            w.add(
                FMP4_URL,
                Reply::StatusHeaders(
                    429,
                    vec![
                        ("retry-after", "Mon, 26 Oct 2026 08:39:34 GMT".to_string()),
                        ("date", "Mon, 26 Oct 2026 08:39:04 GMT".to_string()),
                    ],
                ),
            );
            fmp4_bodies(w);
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_ended), TO_END_STEPS);
        },
    )
}

fn scenario_playlist_fatal() -> String {
    let mut cfg = base_config();
    cfg.hls_bounds =
        cfg.hls_bounds
            .with_max_playlist_failures(broadcast_net::backoff::RetryLimit::AtMost(
                core::num::NonZeroU32::new(2).expect("non-zero"),
            ));
    record(
        "vod playlist: 403 twice, given up",
        FMP4_URL,
        cfg,
        |w| {
            w.add(FMP4_URL, status(403));
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_fatal), 20);
        },
    )
}

fn scenario_init_failures() -> String {
    record(
        "fmp4 vod: init 403, 500, transport reset, then arrives",
        FMP4_URL,
        base_config(),
        |w| {
            fmp4_bodies(w);
            w.routes.insert(FMP4_INIT_URL.into(), Vec::new());
            w.add(FMP4_INIT_URL, status(403));
            w.add(FMP4_INIT_URL, status(500));
            w.add(FMP4_INIT_URL, Reply::Reset);
            w.bytes(FMP4_INIT_URL, "hls/cmaf-fmp4/init.mp4");
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_ended), TO_END_STEPS);
        },
    )
}

fn key_playlist(segments: &[&str], end: bool) -> String {
    let mut text = String::from(
        "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n\
         #EXT-X-KEY:METHOD=AES-128,URI=\"/k/key.bin\"\n",
    );
    for s in segments {
        text.push_str(&format!("#EXTINF:2.0,\n/k/{s}\n"));
    }
    if end {
        text.push_str("#EXT-X-ENDLIST\n");
    }
    text
}

fn key_setup(w: &mut World, segments: &[&str], end: bool) {
    w.ok("http://origin.test/k/p.m3u8", &key_playlist(segments, end));
    w.bytes("http://origin.test/k/seg0.bin", "hls/recording/seg0.bin");
    w.bytes("http://origin.test/k/seg1.bin", "hls/recording/seg1.bin");
}

fn scenario_key_ok() -> String {
    record(
        "key: AES-128 segments decrypted against the openssl fixture",
        "http://origin.test/k/p.m3u8",
        base_config(),
        |w| {
            key_setup(w, &["seg0.bin", "seg1.bin"], true);
            w.bytes("http://origin.test/k/key.bin", "hls/recording/key.bin");
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_ended), TO_END_STEPS);
        },
    )
}

fn scenario_key_wrong_length() -> String {
    let mut cfg = base_config();
    cfg.max_key_failures = 2;
    record(
        "key: 15-byte body is a bad key; the next reload asks again and the right key decrypts",
        "http://origin.test/k/p.m3u8",
        cfg,
        |w| {
            key_setup(w, &["seg0.bin"], true);
            w.add("http://origin.test/k/key.bin", ok(&[7u8; 15]));
            w.bytes("http://origin.test/k/key.bin", "hls/recording/key.bin");
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_ended), TO_END_STEPS);
        },
    )
}

fn scenario_key_403() -> String {
    let mut cfg = base_config();
    cfg.max_key_failures = 3;
    record(
        "key: 403 keeps failing and ends the session",
        "http://origin.test/k/p.m3u8",
        cfg,
        |w| {
            key_setup(w, &["seg0.bin"], true);
            w.add("http://origin.test/k/key.bin", status(403));
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_fatal), 100);
        },
    )
}

fn scenario_key_refused_then_ok() -> String {
    let mut cfg = base_config();
    cfg.max_key_failures = 2;
    record(
        "key: first key fetch answers 500, next playlist requests again",
        "http://origin.test/k/p.m3u8",
        cfg,
        |w| {
            key_setup(w, &["seg0.bin", "seg1.bin"], true);
            w.add("http://origin.test/k/key.bin", status(500));
            w.bytes("http://origin.test/k/key.bin", "hls/recording/key.bin");
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_ended), TO_END_STEPS);
        },
    )
}

fn scenario_timeout_playlist() -> String {
    record(
        "playlist request hangs past the 20 s request timeout, then answers",
        FMP4_URL,
        base_config(),
        |w| {
            hang_playlist(w);
            w.bytes(FMP4_INIT_URL, "hls/cmaf-fmp4/init.mp4");
            for n in 0..3 {
                w.bytes(
                    &format!("{ORIGIN}/c/index{n}.m4s"),
                    &format!("hls/cmaf-fmp4/index{n}.m4s"),
                );
            }
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_ended), TO_END_STEPS);
        },
    )
}

fn scenario_timeout_segment() -> String {
    record(
        "fmp4 vod: segment 0 hangs past its timeouts, then arrives",
        FMP4_URL,
        base_config(),
        |w| {
            fmp4_bodies(w);
            let seg = format!("{ORIGIN}/c/index0.m4s");
            w.routes.remove(&seg);
            w.add(&seg, Reply::Hang);
            w.bytes(&seg, "hls/cmaf-fmp4/index0.m4s");
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_ended), TO_END_STEPS);
        },
    )
}

fn scenario_stall_full() -> String {
    record(
        "fmp4 vod: segment 1 stalls 10 s after 100 bytes, retried whole",
        FMP4_URL,
        base_config(),
        |w| {
            fmp4_bodies(w);
            let seg = World::body("hls/cmaf-fmp4/index1.m4s");
            let url = format!("{ORIGIN}/c/index1.m4s");
            w.routes.insert(url.clone(), Vec::new());
            w.add(&url, Reply::Stall(seg[..100].to_vec()));
            w.add(&url, Reply::Ok(seg));
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_ended), TO_END_STEPS);
        },
    )
}

fn scenario_stall_resumed() -> String {
    let seg = World::body("hls/cmaf-fmp4/index1.m4s");
    let mut world = World {
        partial: seg[100..].to_vec(),
        ..World::default()
    };
    fmp4_bodies(&mut world);
    let url = format!("{ORIGIN}/c/index1.m4s");
    world.routes.insert(url.clone(), Vec::new());
    world.add(&url, Reply::Stall(seg[..100].to_vec()));
    let _ = writeln!(
        world.out,
        "## fmp4 vod: segment 1 stalls after 100 bytes, resumed with Range"
    );
    let mut session =
        Session::open(Url::parse(FMP4_URL).expect("url"), base_config(), at(0)).expect("open");
    world.pump(&mut session);
    world.answer_in_order(&mut session);
    world
        .resume_range
        .extend(world.stalled.keys().copied().collect::<Vec<_>>());
    world.run_until(
        &mut session,
        |w| w.events.iter().any(is_ended),
        TO_END_STEPS,
    );
    let _ = writeln!(world.out, "## end");
    world.out
}

fn scenario_redirect_credentials() -> String {
    let url = "http://origin.test/r/p.m3u8";
    let mut cfg = base_config();
    cfg.initial_cookies = vec![("token".to_string(), "v1".to_string())];
    let mut world = World::default();
    let _ = writeln!(
        world.out,
        "## redirect: same origin keeps the cookie, the other origin loses it, a 302 to a new path carries the Range"
    );
    world.add(
        "http://origin.test/r/p.m3u8",
        Reply::Redirect(302, "/r/p2.m3u8".into()),
    );
    world.add(
        "http://origin.test/r/p2.m3u8",
        Reply::Redirect(302, "http://cdn.test/r/p.m3u8".into()),
    );
    world.add(
        "http://cdn.test/r/p.m3u8",
        text(&media_playlist(0, &["http://cdn.test/r/s0.ts"], true)),
    );
    world.add("http://cdn.test/r/s0.ts", ts_seg(0));
    let mut session = Session::open(Url::parse(url).expect("url"), cfg, at(0)).expect("open");
    world.pump(&mut session);
    world.run_until(&mut session, |w| w.events.iter().any(is_ended), 50);
    let _ = writeln!(world.out, "## end");
    world.out
}

fn scenario_redirect_loop() -> String {
    let mut cfg = base_config();
    cfg.max_redirects = 2;
    cfg.hls_bounds =
        cfg.hls_bounds
            .with_max_playlist_failures(broadcast_net::backoff::RetryLimit::AtMost(
                core::num::NonZeroU32::new(2).expect("non-zero"),
            ));
    record(
        "redirect: a loop ends in playlist failure",
        FMP4_URL,
        cfg,
        |w| {
            w.add(
                FMP4_URL,
                Reply::Redirect(301, "http://origin.test/c/other.m3u8".into()),
            );
            w.add(
                "http://origin.test/c/other.m3u8",
                Reply::Redirect(301, "http://origin.test/c/other.m3u8".into()),
            );
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_fatal), 10);
        },
    )
}

fn scenario_byte_ranges() -> String {
    let raw = World::body("hls/recording/index0.ts");
    let split = 188 * 100;
    record(
        "byte ranges: one resource as two sub-ranges of a TS playlist",
        "http://origin.test/br/p.m3u8",
        base_config(),
        |w| {
            w.ok(
                "http://origin.test/br/p.m3u8",
                "#EXTM3U\n#EXT-X-VERSION:4\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n\
                 #EXTINF:1.0,\n#EXT-X-BYTERANGE:18800@0\nall.ts\n#EXTINF:1.0,\n#EXT-X-BYTERANGE:18800\nall.ts\n#EXT-X-ENDLIST\n",
            );
            w.add(
                "http://origin.test/br/all.ts",
                Reply::Ok(raw[..split].to_vec()),
            );
            w.add(
                "http://origin.test/br/all.ts",
                Reply::Ok(raw[split..split * 2].to_vec()),
            );
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_ended), TO_END_STEPS);
        },
    )
}

fn scenario_gap() -> String {
    record(
        "EXT-X-GAP: a gapped segment is passed over, its discontinuity holds for the next",
        "http://origin.test/li/g.m3u8",
        base_config(),
        |w| {
            w.ok(
                "http://origin.test/li/g.m3u8",
                "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n\
                 #EXTINF:1.0,\ns0.ts\n#EXT-X-DISCONTINUITY\n#EXTINF:1.0,\n#EXT-X-GAP\ngap.ts\n#EXTINF:1.0,\ns1.ts\n#EXT-X-ENDLIST\n",
            );
            w.add("http://origin.test/li/s0.ts", ts_seg(0));
            w.add("http://origin.test/li/s1.ts", ts_seg(1));
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_ended), TO_END_STEPS);
        },
    )
}

fn scenario_origin_restart() -> String {
    record(
        "live ts: origin restarts at msn 0 with different segments, then ends",
        "http://origin.test/li/r.m3u8",
        base_config(),
        |w| {
            let base = "http://origin.test/li/r.m3u8";
            w.add(
                base,
                text(&media_playlist(10, &["a10.ts", "a11.ts", "a12.ts"], false)),
            );
            w.add(
                base,
                text(&media_playlist(11, &["a11.ts", "a12.ts", "a13.ts"], false)),
            );
            w.add(
                base,
                text(&media_playlist(0, &["b0.ts", "b1.ts", "b2.ts"], false)),
            );
            w.add(
                base,
                text(&media_playlist(1, &["b1.ts", "b2.ts", "b3.ts"], true)),
            );
            for n in 0..4 {
                w.add(&format!("{ORIGIN}/li/a{}.ts", 10 + n), ts_seg(n));
                w.add(&format!("{ORIGIN}/li/b{}.ts", n), ts_seg(n + 1));
            }
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_ended), 400);
        },
    )
}

fn scenario_window_moved_past() -> String {
    let mut cfg = base_config();
    cfg.max_inflight_segments = 1;
    record(
        "live ts: window moves past a segment still in flight, held bodies are dropped",
        "http://origin.test/li/m.m3u8",
        cfg,
        |w| {
            let base = "http://origin.test/li/m.m3u8";
            w.add(
                base,
                text(&media_playlist(10, &["s10.ts", "s11.ts"], false)),
            );
            w.add(
                base,
                text(&media_playlist(12, &["s12.ts", "s13.ts"], false)),
            );
            w.add(base, text(&media_playlist(14, &["s14.ts", "s15.ts"], true)));
            for n in 10..16 {
                w.add(&format!("{ORIGIN}/li/s{n}.ts"), ts_seg(n));
            }
        },
        |w, s| {
            for _ in 0..60 {
                w.answer_in_order(s);
                if w.events.iter().any(is_ended) {
                    break;
                }
                if !w.step_wake(s) {
                    break;
                }
            }
        },
    )
}

fn scenario_ll_parts() -> String {
    let reg = World::body("hls/cmaf-fmp4/index0.m4s");
    let half = reg.len() / 2;
    let base = "http://origin.test/ll/live.m3u8";
    let head = "#EXTM3U\n#EXT-X-VERSION:9\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n\
        #EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=1.0\n#EXT-X-PART-INF:PART-TARGET=0.5\n\
        #EXT-X-MAP:URI=\"/ll/init.mp4\"\n";
    let parts_0_1_2 = "#EXT-X-PART:DURATION=0.5,URI=\"/ll/p0.m4s\",BYTERANGE=\"784@0\"\n\
        #EXT-X-PART:DURATION=0.5,URI=\"/ll/p0.m4s\",BYTERANGE=\"784\"\n\
        #EXT-X-PART:DURATION=0.5,URI=\"/ll/p1.m4s\"\n";
    let parts_all = "#EXT-X-PART:DURATION=0.5,URI=\"/ll/p0.m4s\",BYTERANGE=\"784@0\"\n\
        #EXT-X-PART:DURATION=0.5,URI=\"/ll/p0.m4s\",BYTERANGE=\"784\"\n\
        #EXT-X-PART:DURATION=0.5,URI=\"/ll/p1.m4s\"\n\
        #EXT-X-PART:DURATION=0.5,URI=\"/ll/p2.m4s\"\n\
        #EXT-X-PART:DURATION=0.5,URI=\"/ll/p3.m4s\"\n";
    let p0 = format!("{head}{parts_0_1_2}#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"/ll/p2.m4s\"\n");
    let p1 = format!("{head}{parts_all}#EXT-X-PRELOAD-HINT:TYPE=PART,URI=\"/ll/p3.m4s\"\n");
    let p2 = format!(
        "{head}{parts_0_1_2}#EXT-X-PART:DURATION=0.5,URI=\"/ll/p2.m4s\"\n#EXTINF:2.0,\nseg0.done\n"
    );
    let p3 = format!("{head}{parts_all}#EXTINF:2.0,\nseg0.done\n#EXT-X-ENDLIST\n");
    let mut cfg = base_config();
    cfg.max_segment_failures = 4;
    record(
        "ll-hls: parts of an open segment, preload hints, blocking reloads, close and end",
        base,
        cfg,
        |w| {
            w.bytes(&format!("{ORIGIN}/ll/init.mp4"), "hls/cmaf-fmp4/init.mp4");
            w.add(
                &format!("{ORIGIN}/ll/p0.m4s"),
                Reply::Ok(reg[..half].to_vec()),
            );
            w.add(
                &format!("{ORIGIN}/ll/p1.m4s"),
                Reply::Ok(reg[..half].to_vec()),
            );
            w.add(
                &format!("{ORIGIN}/ll/p2.m4s"),
                Reply::Ok(reg[half..].to_vec()),
            );
            w.add(
                &format!("{ORIGIN}/ll/p3.m4s"),
                Reply::Ok(reg[half..].to_vec()),
            );
            w.add(
                &format!("{ORIGIN}/ll/seg0.done"),
                Reply::Ok(reg[half..].to_vec()),
            );
            w.add(base, text(&p0));
            w.add(&format!("{base}?_HLS_msn=0&_HLS_part=3"), text(&p1));
            w.add(&format!("{base}?_HLS_msn=0&_HLS_part=5"), text(&p2));
            w.add(&format!("{base}?_HLS_msn=1&_HLS_part=0"), text(&p3));
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_ended), 200);
        },
    )
}

fn scenario_delta() -> String {
    let mut cfg = base_config();
    cfg.max_inflight_segments = 1;
    record(
        "delta playlist: good delta merged, html answer refused, unmergeable delta, then end",
        "http://origin.test/d/live.m3u8",
        cfg,
        |w| {
            let base = "http://origin.test/d/live.m3u8";
            let full = "#EXTM3U\n#EXT-X-VERSION:9\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:0\n\
                #EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,CAN-SKIP-UNTIL=12.0\n\
                #EXTINF:2.0,\ns0.ts\n#EXTINF:2.0,\ns1.ts\n#EXTINF:2.0,\ns2.ts\n";
            let delta = "#EXTM3U\n#EXT-X-VERSION:9\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:1\n\
                #EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,CAN-SKIP-UNTIL=12.0\n\
                #EXT-X-SKIP:SKIPPED-SEGMENTS=1\n#EXTINF:2.0,\ns1.ts\n#EXTINF:2.0,\ns2.ts\n#EXTINF:2.0,\ns3.ts\n";
            let html = "<!DOCTYPE html><html><body>rate limited</body></html>";
            let bad = "#EXTM3U\n#EXT-X-VERSION:9\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:5\n\
                #EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,CAN-SKIP-UNTIL=12.0\n\
                #EXT-X-SKIP:SKIPPED-SEGMENTS=10\n#EXTINF:2.0,\ns5.ts\n";
            let end = "#EXTM3U\n#EXT-X-VERSION:9\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:3\n\
                #EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,CAN-SKIP-UNTIL=12.0\n\
                #EXT-X-SKIP:SKIPPED-SEGMENTS=1\n#EXTINF:2.0,\ns3.ts\n#EXTINF:2.0,\ns4.ts\n#EXT-X-ENDLIST\n";
            for n in 0..5 {
                w.add(&format!("{ORIGIN}/d/s{n}.ts"), ts_seg(n));
            }
            w.add(base, text(full));
            w.add(base, text(delta));
            w.add(base, text(html));
            w.add(base, text(bad));
            w.add(base, text(end));
        },
        |w, s| {
            for _ in 0..60 {
                w.answer_in_order(s);
                if w.events.iter().any(is_ended) {
                    break;
                }
                if !w.step_wake(s) {
                    break;
                }
            }
        },
    )
}

const VIDEO_P: &str = "http://origin.test/m/video.m3u8";
const AUDIO_EN: &str = "http://origin.test/m/en.m3u8";
const AUDIO_DE: &str = "http://origin.test/m/de.m3u8";

fn master_audio_body() -> String {
    "#EXTM3U\n\
     #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"English\",LANGUAGE=\"en\",DEFAULT=YES,AUTOSELECT=YES,URI=\"/m/en.m3u8\"\n\
     #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"Deutsch\",LANGUAGE=\"de\",DEFAULT=NO,AUTOSELECT=YES,URI=\"/m/de.m3u8\"\n\
     #EXT-X-STREAM-INF:BANDWIDTH=100000,AUDIO=\"a\"\n/m/video.m3u8\n"
        .to_string()
}

fn master_audio_setup(w: &mut World, end: bool) {
    w.add(MASTER_URL, text(&master_audio_body()));
    for (url, segs) in [
        (VIDEO_P, ["/m/vs0.ts", "/m/vs1.ts"]),
        (AUDIO_EN, ["/m/as0.ts", "/m/as1.ts"]),
        (AUDIO_DE, ["/m/ds0.ts", "/m/ds1.ts"]),
    ] {
        w.add(url, text(&media_playlist(0, &segs, end)));
    }
    for n in 0..6 {
        let name = ["vs0", "vs1", "as0", "as1", "ds0", "ds1"][n];
        w.add(&format!("{ORIGIN}/m/{name}.ts"), ts_seg(n as u64));
    }
}

fn scenario_audio_language() -> String {
    let mut cfg = base_config();
    cfg.preferred_audio_language = Some("de".to_string());
    record(
        "separate audio: chosen by preferred language de; both end together",
        MASTER_URL,
        cfg,
        |w| master_audio_setup(w, true),
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_ended), TO_END_STEPS);
        },
    )
}

fn scenario_audio_host_choice() -> String {
    record(
        "separate audio: default en, host selects none then de",
        MASTER_URL,
        base_config(),
        |w| master_audio_setup(w, false),
        |w, s| {
            w.answer_in_order(s);
            w.advance_to(s, 500_000);
            w.pump(s);
            let t = at(w.now);
            let _ = s.select_audio_rendition(None, t);
            w.pump(s);
            w.answer_in_order(s);
            let t = at(w.now);
            let _ = s.select_audio_rendition(Some(1), t);
            w.pump(s);
            w.advance_to(s, 1_500_000);
            w.pump(s);
        },
    )
}

fn scenario_audio_playlist_fails() -> String {
    let mut cfg = base_config();
    cfg.hls_bounds =
        cfg.hls_bounds
            .with_max_playlist_failures(broadcast_net::backoff::RetryLimit::AtMost(
                core::num::NonZeroU32::new(2).expect("non-zero"),
            ));
    record(
        "separate audio: the audio playlist answers 404 for good",
        MASTER_URL,
        cfg,
        |w| {
            master_audio_setup(w, true);
            w.routes.insert(AUDIO_EN.into(), Vec::new());
            w.add(AUDIO_EN, status(404));
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_fatal), 100);
        },
    )
}

fn scenario_audio_ends_early() -> String {
    record(
        "separate audio: audio ends before the live video, then video ends",
        MASTER_URL,
        base_config(),
        |w| {
            w.add(MASTER_URL, text(&master_audio_body()));
            w.add(
                VIDEO_P,
                text(&media_playlist(0, &["/m/vs0.ts", "/m/vs1.ts"], false)),
            );
            w.add(
                VIDEO_P,
                text(&media_playlist(2, &["/m/vs1.ts", "/m/vs3.ts"], true)),
            );
            w.add(AUDIO_EN, text(&media_playlist(0, &["/m/as0.ts"], true)));
            for n in 0..4 {
                let name = ["vs0", "vs1", "as0", "vs3"][n];
                w.add(&format!("{ORIGIN}/m/{name}.ts"), ts_seg(n as u64));
            }
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_ended), TO_END_STEPS);
        },
    )
}

fn scenario_audio_discontinuity() -> String {
    record(
        "separate audio: discontinuity at the same instant reported once",
        MASTER_URL,
        base_config(),
        |w| {
            w.add(MASTER_URL, text(&master_audio_body()));
            w.add(
                VIDEO_P,
                text("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:1.0,\n/vs0.ts\n#EXT-X-DISCONTINUITY\n#EXTINF:1.0,\n/vs1.ts\n#EXT-X-ENDLIST\n"),
            );
            w.add(
                AUDIO_EN,
                text("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:1.0,\n/as0.ts\n#EXT-X-DISCONTINUITY\n#EXTINF:1.0,\n/as1.ts\n#EXT-X-ENDLIST\n"),
            );
            for (n, name) in ["vs0", "vs1", "as0", "as1"].into_iter().enumerate() {
                w.add(&format!("{ORIGIN}/m/{name}.ts"), ts_seg(n as u64));
            }
        },
        |w, s| {
            w.run_until(s, |w| w.events.iter().any(is_ended), TO_END_STEPS);
        },
    )
}

fn scenario_select_variant() -> String {
    record(
        "select_variant to another variant, then select_variant out of range",
        MASTER_URL,
        base_config(),
        |w| {
            w.add(
                MASTER_URL,
                text("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=2000000\n/v0.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=800000\n/v1.m3u8\n"),
            );
            w.add(
                "http://origin.test/v0.m3u8",
                text(&media_playlist(0, &["/vs0.ts"], true)),
            );
            w.add(
                "http://origin.test/v1.m3u8",
                text(&media_playlist(0, &["/vs1.ts"], true)),
            );
            w.add("http://origin.test/vs0.ts", ts_seg(0));
            w.add("http://origin.test/vs1.ts", ts_seg(1));
        },
        |w, s| {
            w.answer_in_order(s);
            let t = at(w.now);
            let a = s.select_variant(1, t).is_ok();
            let b = s.select_variant(2, t).is_ok();
            w.pump(s);
            let _ = writeln!(
                w.out,
                "@{} select_variant ok={a} out_of_range_ok={b}",
                w.now
            );
            w.advance_to(s, 500_000);
            w.pump(s);
            w.answer_in_order(s);
        },
    )
}

fn scenario_reconnect() -> String {
    record(
        "live ts: host reconnect mid-stream, then ends",
        "http://origin.test/li/rc.m3u8",
        base_config(),
        |w| {
            let base = "http://origin.test/li/rc.m3u8";
            w.add(base, text(&media_playlist(0, &["s0.ts", "s1.ts"], false)));
            w.add(base, text(&media_playlist(2, &["s2.ts", "s3.ts"], false)));
            w.add(base, text(&media_playlist(4, &["s4.ts", "s5.ts"], true)));
            for n in 0..6 {
                w.add(&format!("{ORIGIN}/li/s{n}.ts"), ts_seg(n));
            }
        },
        |w, s| {
            w.answer_in_order(s);
            let t = at(w.now);
            s.reconnect(t);
            w.pump(s);
            w.run_until(s, |w| w.events.iter().any(is_ended), 200);
        },
    )
}

fn scenario_read_ahead_pause() -> String {
    let mut cfg = base_config();
    cfg.max_inflight_segments = 1;
    cfg.ts_http = cfg
        .ts_http
        .with_read_ahead(broadcast_client::ReadAhead::time(Duration::from_millis(
            1500,
        )));
    record(
        "read-ahead: a ts source pauses fetching, a playback position releases it",
        "http://origin.test/li/ra.m3u8",
        cfg,
        |w| {
            w.ok(
                "http://origin.test/li/ra.m3u8",
                &media_playlist(0, &["s0.ts", "s1.ts", "s2.ts", "s3.ts"], true),
            );
            for n in 0..4 {
                w.add(&format!("{ORIGIN}/li/s{n}.ts"), ts_seg(n));
            }
        },
        |w, s| {
            w.answer_in_order(s);
            w.advance_to(s, 200_000);
            w.pump(s);
            let _ = writeln!(w.out, "@{} playback position 0", w.now);
            s.on_playback_position(
                Some(broadcast_common::clock33::Clock27::from_27mhz_wrapping(0)),
                at(w.now),
            );
            w.pump(s);
            w.advance_to(s, 1_000_000);
            w.pump(s);
        },
    )
}

fn scenario_close() -> String {
    record(
        "close: the session is closed while requests are in flight",
        FMP4_URL,
        base_config(),
        fmp4_bodies,
        |w, s| {
            if let Some(held) = w.held.pop_front() {
                w.answer_item(s, held);
            }
            s.close(w.now_instant());
            w.pump(s);
        },
    )
}

fn scenario_content_encoding() -> String {
    record(
        "fmp4 vod: a gzip Content-Encoding is refused",
        FMP4_URL,
        base_config(),
        |w| {
            fmp4_bodies(w);
            w.routes.insert(
                FMP4_URL.into(),
                vec![Reply::OkHeaders(
                    fmp4_playlist().into_bytes(),
                    with([], "content-encoding", "gzip"),
                )],
            );
        },
        |w, s| {
            w.run_until(s, |w| w.wake.is_none() && w.held.is_empty(), 4);
        },
    )
}

fn build() -> String {
    let scenarios: Vec<fn() -> String> = vec![
        scenario_ts_vod,
        scenario_fmp4_vod,
        scenario_live_ts,
        scenario_reverse_order,
        scenario_segment_404_then_ok,
        scenario_segment_given_up,
        scenario_playlist_refused,
        scenario_playlist_fatal,
        scenario_init_failures,
        scenario_key_ok,
        scenario_key_wrong_length,
        scenario_key_403,
        scenario_key_refused_then_ok,
        scenario_timeout_playlist,
        scenario_timeout_segment,
        scenario_stall_full,
        scenario_stall_resumed,
        scenario_redirect_credentials,
        scenario_redirect_loop,
        scenario_byte_ranges,
        scenario_gap,
        scenario_origin_restart,
        scenario_window_moved_past,
        scenario_ll_parts,
        scenario_delta,
        scenario_audio_language,
        scenario_audio_host_choice,
        scenario_audio_playlist_fails,
        scenario_audio_ends_early,
        scenario_audio_discontinuity,
        scenario_select_variant,
        scenario_reconnect,
        scenario_read_ahead_pause,
        scenario_close,
        scenario_content_encoding,
    ];
    let mut out = String::new();
    for f in scenarios {
        out.push_str(&f());
        out.push('\n');
    }
    out
}

#[test]
fn recorded_hls_sessions() {
    let rendered = build();
    let path = test_fixtures::path(GOLDEN);
    if std::env::var(REGENERATE_ENV).ok().as_deref() == Some("1") {
        std::fs::write(&path, &rendered).expect("write golden");
        return;
    }
    let expected = std::fs::read_to_string(&path).expect("golden file is committed");
    assert_eq!(rendered, expected, "{GOLDEN} differs");
}
