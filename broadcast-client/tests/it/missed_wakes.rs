use crate::support;

use std::time::Duration;
use url::Url;

use broadcast_client::{Action, ConnId, Event, ResumeMode, Session, SourceKind, Status};
use broadcast_core::stage::Instant;
use support::rtsp_host::{BASE_URL, Server, TEARDOWN};

const SEC: u64 = 1_000_000;
const START_TIMEOUT: u64 = 10 * SEC;
const SESSION_TIMEOUT_S: u32 = 4;
const OPTIONS_LIST: &str = "OPTIONS, DESCRIBE, SETUP, PLAY, GET_PARAMETER, TEARDOWN";
const DRAIN_BOUND: usize = 64;

fn ts(us: u64) -> Instant {
    Instant::from_micros(us)
}

/// Polls the session only at `0` and at the wakes it announced, as a host that sleeps does.
struct WakeHost {
    session: Session,
    now: u64,
    wakes: Vec<Instant>,
    conn: Option<ConnId>,
    sent: Vec<(u64, String)>,
    closed_at: Vec<u64>,
    events: Vec<(u64, Event)>,
}

impl WakeHost {
    fn new(session: Session) -> Self {
        Self {
            session,
            now: 0,
            wakes: Vec::new(),
            conn: None,
            sent: Vec::new(),
            closed_at: Vec::new(),
            events: Vec::new(),
        }
    }

    fn poll_now(&mut self, mut on_send: impl FnMut(&mut Session, u64, ConnId, &[u8])) {
        let mut steps = 0;
        while let Some(action) = self.session.poll(ts(self.now)) {
            steps += 1;
            assert!(steps < DRAIN_BOUND, "runaway poll");
            match action {
                Action::WakeAt(at) => self.wakes.push(at),
                Action::TcpConnect { conn, .. } => self.conn = Some(conn),
                Action::Send { conn, bytes } => {
                    let line = String::from_utf8_lossy(&bytes);
                    let method = line.split_whitespace().next().unwrap_or("").to_string();
                    self.sent.push((self.now, method));
                    on_send(&mut self.session, self.now, conn, &bytes);
                }
                Action::Close { .. } => self.closed_at.push(self.now),
                _ => {}
            }
        }
        while let Some(event) = self.session.next_event() {
            self.events.push((self.now, event));
        }
    }

    fn run_to(&mut self, until: u64, mut on_send: impl FnMut(&mut Session, u64, ConnId, &[u8])) {
        self.poll_now(&mut on_send);
        loop {
            let next = self
                .wakes
                .iter()
                .map(|w| w.as_nanos().div_ceil(1_000))
                .filter(|&us| us > self.now)
                .min();
            let Some(next) = next else { return };
            if next > until {
                return;
            }
            self.now = next;
            self.wakes.retain(|w| w.as_nanos().div_ceil(1_000) > next);
            self.poll_now(&mut on_send);
        }
    }

    fn sent_at(&self, method: &str) -> Vec<u64> {
        self.sent
            .iter()
            .filter(|(_, m)| m == method)
            .map(|(t, _)| *t)
            .collect()
    }
}

fn rtsp_session() -> Session {
    let mut config = test_harness::client::config();
    config.ts_http.start_timeout = Duration::from_micros(START_TIMEOUT);
    config.ts_http.stall_notice = Duration::from_secs(3_600);
    config.ts_http.stall_reconnect = Duration::from_secs(7_200);
    Session::open(Url::parse(BASE_URL).unwrap(), config, ts(0)).expect("open rtsp")
}

fn rtsp_server() -> Server {
    let fixture = support::rtsp_host::MediaFixture::load();
    let mut server = Server::new(&fixture.sdp);
    server.session_timeout = Some(SESSION_TIMEOUT_S);
    server.options_public = Some(OPTIONS_LIST.to_string());
    server
}

fn answer_rtsp(
    server: &mut Server,
    drop_play: bool,
) -> impl FnMut(&mut Session, u64, ConnId, &[u8]) + '_ {
    hold_play(server, drop_play, None)
}

fn hold_play<'a>(
    server: &'a mut Server,
    drop_play: bool,
    mut held: Option<&'a mut Vec<Vec<u8>>>,
) -> impl FnMut(&mut Session, u64, ConnId, &[u8]) + 'a {
    move |session, now, conn, bytes| {
        let play = bytes.starts_with(b"PLAY");
        for response in server.feed(bytes) {
            if play && drop_play {
                continue;
            }
            if play && let Some(held) = held.as_deref_mut() {
                held.push(response);
                continue;
            }
            session.on_data(conn, &response, ts(now));
        }
    }
}

fn connect(host: &mut WakeHost, server: &mut Server, drop_play: bool) {
    host.poll_now(answer_rtsp(server, drop_play));
    let conn = host.conn.expect("tcp connect requested");
    host.session.on_connected(conn);
}

#[test]
fn a_server_that_never_answers_play_is_given_up_on_at_the_start_timeout() {
    let mut server = rtsp_server();
    let mut host = WakeHost::new(rtsp_session());
    connect(&mut host, &mut server, true);
    host.run_to(START_TIMEOUT + SEC, answer_rtsp(&mut server, true));
    assert_eq!(server.count("PLAY"), 1);
    assert_eq!(host.closed_at, vec![START_TIMEOUT], "sent {:?}", host.sent);
    assert_eq!(host.sent_at(TEARDOWN), vec![START_TIMEOUT]);
    assert!(host.events.iter().any(
        |(t, e)| *t == START_TIMEOUT && matches!(e, Event::Status(Status::Reconnecting { .. }))
    ));
}

#[test]
fn a_play_answered_after_the_keepalive_deadline_is_kept_alive_two_seconds_after_the_answer() {
    let mut server = rtsp_server();
    let mut late = Vec::new();
    let mut host = WakeHost::new(rtsp_session());
    host.poll_now(hold_play(&mut server, false, Some(&mut late)));
    let conn = host.conn.expect("tcp connect requested");
    host.session.on_connected(conn);
    host.run_to(3 * SEC, hold_play(&mut server, false, Some(&mut late)));
    assert!(host.sent_at("GET_PARAMETER").is_empty());
    host.now = 3 * SEC;
    for response in late.drain(..) {
        host.session.on_data(conn, &response, ts(host.now));
    }
    host.run_to(9 * SEC, hold_play(&mut server, false, Some(&mut late)));
    let keepalives: Vec<u64> = host
        .sent
        .iter()
        .filter(|(_, m)| m == "OPTIONS" || m == "GET_PARAMETER")
        .map(|(t, _)| *t)
        .collect();
    assert_eq!(
        keepalives,
        vec![5 * SEC, 7 * SEC, 9 * SEC],
        "sent {:?}",
        host.sent
    );
}

const INACTIVITY: u64 = 4 * SEC;
const CHUNK_GAP: u64 = 3 * SEC;
const CHUNKS: u64 = 3;
const MANIFEST_URL: &str = "http://origin.test/Manifest";

fn smooth_session() -> Session {
    let mut config = test_harness::client::config();
    config.kind = SourceKind::Smooth;
    config.segment_inactivity_timeout = Duration::from_micros(INACTIVITY);
    config.request_timeout = Duration::from_secs(3_600);
    config.segment_timeout = Duration::from_secs(3_600);
    Session::open(Url::parse(MANIFEST_URL).unwrap(), config, ts(0)).expect("open smooth")
}

const ORIGIN: &str = "http://origin.test/";
const FIXTURE_DIR: &str = "smooth/av/";

struct Smooth {
    session: Session,
    wakes: Vec<Instant>,
    stalling: Option<ConnId>,
}

impl Smooth {
    fn poll(&mut self, now: u64) {
        let ok = http::StatusCode::OK;
        let no_headers = http::HeaderMap::new();
        while let Some(action) = self.session.poll(ts(now)) {
            match action {
                Action::WakeAt(at) => self.wakes.push(at),
                Action::HttpRequest { conn, url, .. } => {
                    let url = url.to_string();
                    self.session.on_response(conn, ok, &no_headers, ts(now));
                    if self.stalling.is_none() && url.contains("Fragments(") {
                        self.stalling = Some(conn);
                        continue;
                    }
                    let rel = url.strip_prefix(ORIGIN).expect("origin url");
                    let body = test_fixtures::read(&format!("{FIXTURE_DIR}{rel}"));
                    self.session.on_data(conn, &body, ts(now));
                    self.session.on_closed(conn, None, ts(now));
                }
                _ => {}
            }
        }
    }
}

fn micros(at: Instant) -> u64 {
    at.as_nanos().div_ceil(1_000)
}

fn next_wake(wakes: &[Instant], after: u64) -> Option<u64> {
    wakes
        .iter()
        .map(|w| micros(*w))
        .filter(|&us| us > after)
        .min()
}

#[test]
fn a_smooth_fragment_that_stops_partway_is_reported_stalled_a_timeout_after_its_last_byte() {
    let mut smooth = Smooth {
        session: smooth_session(),
        wakes: Vec::new(),
        stalling: None,
    };
    let mut now = 0;
    smooth.poll(now);
    let conn = smooth.stalling.expect("a fragment request is left open");
    let mut last_byte = now;
    let mut stalled_at = None;
    let mut chunks_left = CHUNKS;
    loop {
        let data_at = (chunks_left > 0).then(|| last_byte + CHUNK_GAP);
        let wake = next_wake(&smooth.wakes, now);
        let step = match (wake, data_at) {
            (Some(w), Some(d)) if w < d => w,
            (_, Some(d)) => d,
            (Some(w), None) => w,
            (None, None) => break,
        };
        if step > 100 * SEC {
            break;
        }
        now = step;
        if Some(step) == data_at && wake != Some(step) {
            smooth.session.on_data(conn, &[0u8; 64], ts(now));
            last_byte = now;
            chunks_left -= 1;
        } else {
            smooth.wakes.retain(|w| micros(*w) > step);
            smooth.poll(now);
        }
        while let Some(event) = smooth.session.next_event() {
            if matches!(
                event,
                Event::Status(Status::RequestStalled {
                    resume: ResumeMode::Full
                })
            ) {
                stalled_at.get_or_insert(now);
            }
        }
        if stalled_at.is_some() {
            break;
        }
    }
    assert_eq!(stalled_at, Some(last_byte + INACTIVITY));
}

const RTMP_URL: &str = "rtmp://origin.test/live/cam1";
const SUB_MICROSECOND: Duration = Duration::from_nanos(500);

#[test]
fn an_rtmp_deadline_between_two_microseconds_fires_at_the_next_wake() {
    let mut config = support::rtmp_host::rtmp_config();
    config.ts_http.start_timeout = Duration::from_secs(5) + SUB_MICROSECOND;
    let session = Session::open(Url::parse(RTMP_URL).unwrap(), config, ts(0)).expect("open rtmp");
    let mut host = WakeHost::new(session);
    host.run_to(8 * SEC, |_, _, _, _| {});
    let reconnecting = host
        .events
        .iter()
        .find(|(_, e)| matches!(e, Event::Status(Status::Reconnecting { .. })))
        .map(|(t, _)| *t);
    assert_eq!(reconnecting, Some(5 * SEC + 1), "events {:?}", host.events);
}
