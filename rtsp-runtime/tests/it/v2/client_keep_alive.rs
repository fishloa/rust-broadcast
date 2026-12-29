//! Keep-alive (RFC 7826 §10.5, §13.9, §18.49), with the clock moved by hand.

use core::time::Duration;

use broadcast_core::stage::Instant;
use rtsp_runtime::StatusCode;
use rtsp_runtime::v2::{
    Event, PlayRequest, Rtsp2Timings, Security, SessionKey, SessionState, Startup,
};

use super::host::{Host, SERVER, config, limits, setup_headers, track, uri};

const ID: &str = "abcdefgh";
const TIMEOUT: Duration = Duration::from_secs(20);
const HALF: Duration = Duration::from_secs(10);

/// A session with a timeout of 20 seconds, set up now, on a connection that waits long for answers.
fn session() -> (Host, SessionKey) {
    let timings = Rtsp2Timings::rfc7826().with_response_timeout(Duration::from_secs(3600));
    let config = rtsp_runtime::v2::ClientConfig::new(&uri(SERVER), limits(), timings).unwrap();
    let mut host = Host::new(config);
    host.connect(Security::Plain);
    let session = host.ready(&format!("{ID};timeout=20"), 2);
    (host, session)
}

fn after(host: &Host, time: Duration) -> Option<Instant> {
    host.now.checked_add(time)
}

#[test]
fn half_the_timeout_after_the_last_request_a_set_parameter_without_a_body() {
    let (mut host, session) = session();
    assert_eq!(host.client.next_deadline(), after(&host, HALF));
    host.wait(HALF - Duration::from_nanos(1));
    host.client.on_deadline(host.now);
    assert_eq!(host.sent(), []);
    host.wait(Duration::from_nanos(1));
    host.client.on_deadline(host.now);
    let sent = host.sent_one();
    assert_eq!(sent.method, "SET_PARAMETER");
    assert_eq!(sent.uri, track(0).as_str(), "no aggregate was used yet");
    assert_eq!(sent.header("Session"), Some(ID));
    assert_eq!(sent.body, b"");
    for absent in ["Content-Type", "Content-Length", "Pipelined-Requests"] {
        assert_eq!(sent.header(absent), None);
    }
    assert_eq!(host.client.next_deadline(), after(&host, HALF));
    host.answer(sent.cseq(), 200, &format!("Session: {ID}"));
    assert!(host.events().is_empty(), "nobody asked for it");

    // The aggregate URI once a PLAY with it has succeeded.
    host.client
        .play(session, &uri(SERVER), PlayRequest::new(), host.now)
        .unwrap();
    let cseq = host.sent_one().cseq();
    host.answer(
        cseq,
        200,
        &format!("Session: {ID}\nRange: npt=0-\nSeek-Style: RAP"),
    );
    host.wait(HALF);
    host.client.on_deadline(host.now);
    assert_eq!(host.sent_one().uri, SERVER);
}

#[test]
fn a_request_of_the_session_puts_it_off_and_nothing_else_does() {
    let (mut host, session) = session();
    let start = host.now;
    let due = after(&host, HALF);
    host.wait(Duration::from_secs(4));

    // Media, a frame of ours, a request outside the session.
    host.receive(b"$\0\0\x01x");
    host.client.send_frame(1, b"rtcp").unwrap();
    host.client.options(None, &uri(SERVER), host.now).unwrap();
    assert_eq!(host.client.next_deadline(), due);
    host.actions();

    host.client
        .play(session, &uri(SERVER), PlayRequest::new(), host.now)
        .unwrap();
    let put_off = after(&host, HALF);
    assert_ne!(put_off, due);
    assert_eq!(host.client.next_deadline(), put_off);

    // The answer comes later and is no sign of life of ours (#5140).
    let cseq = host.sent_one().cseq();
    host.wait(Duration::from_secs(5));
    host.answer(
        cseq,
        200,
        &format!("Session: {ID}\nRange: npt=0-\nSeek-Style: RAP"),
    );
    assert_eq!(host.client.next_deadline(), put_off);
    assert_eq!(start.checked_add(Duration::from_secs(14)), put_off);
}

/// The identifier becomes known by an answer, but the time counts from the request.
#[test]
fn a_late_answer_to_the_first_setup_leaves_less_time() {
    let mut host = Host::connected();
    let session = host.client.open(Startup::Pipelined).unwrap();
    host.setup(session, 0);
    let cseq = host.sent_one().cseq();
    let due = after(&host, HALF);
    host.wait(Duration::from_secs(7));
    host.answer(cseq, 200, &setup_headers(&format!("{ID};timeout=20"), 0));
    assert_eq!(host.client.next_deadline(), due);
}

#[test]
fn a_deadline_stays_until_it_is_dealt_with() {
    let (mut host, _) = session();
    let due = host.client.next_deadline().unwrap();
    host.wait(HALF + Duration::from_secs(3));
    for _ in 0..3 {
        assert_eq!(host.client.next_deadline(), Some(due));
        host.receive(b"$\0\0\x01x");
        host.events();
    }
    host.client.on_deadline(host.now);
    assert_eq!(host.sent().len(), 1);
    assert_eq!(host.client.next_deadline(), after(&host, HALF));
}

struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % limit
    }
}

/// A host that is late by up to 9.9 of the 10 seconds there are, answers that take up to 60 seconds,
/// and a server that ends the session at its timeout: over 20 000 keep-alives it never does. The same
/// run with a host as late as 12 seconds does lose the session, so the server here does its part.
#[test]
fn no_wake_is_lost_over_a_long_run_with_random_delays() {
    assert_eq!(expiries(9_900), 0);
    assert!(expiries(12_000) > 0);
}

fn expiries(latest_millis: u64) -> usize {
    const STEPS: usize = 20_000;
    let (mut host, session) = session();
    let mut random = Random(0x5140_5140_dead_beef);
    let mut seen_by_server = host.now;
    let mut answers: Vec<(Instant, u32)> = Vec::new();
    let mut expired = 0;
    for step in 0..STEPS {
        let due = host.client.next_deadline().expect("always one deadline");
        // Answers that arrive before the host wakes, each at its own time.
        let wake = due
            .checked_add(Duration::from_millis(random.below(latest_millis)))
            .unwrap();
        answers.sort_unstable();
        while let Some(&(at, cseq)) = answers.first().filter(|(at, _)| *at <= wake) {
            answers.remove(0);
            host.now = host.now.max(at);
            host.answer(cseq, 200, &format!("Session: {ID}"));
        }
        host.now = host.now.max(wake);
        host.client.on_deadline(host.now);
        let sent = host.sent();
        assert_eq!(sent.len(), 1, "step {step}: due and not sent");
        let gap = host.now.checked_duration_since(seen_by_server).unwrap();
        expired += usize::from(gap >= TIMEOUT);
        seen_by_server = host.now;
        let latency = Duration::from_millis(random.below(60_000));
        answers.push((host.now.checked_add(latency).unwrap(), sent[0].cseq()));
    }
    assert_eq!(host.client.state(session), Some(SessionState::Ready));
    expired
}

#[test]
fn each_session_has_its_own_time_and_the_earliest_counts() {
    let (mut host, _) = session();
    let first_due = host.client.next_deadline();
    host.wait(Duration::from_secs(3));
    let short = host.ready("shortone;timeout=4", 1);
    let short_due = after(&host, Duration::from_secs(2));
    assert_eq!(host.client.next_deadline(), short_due);
    host.wait(Duration::from_secs(2));
    host.client.on_deadline(host.now);
    assert_eq!(host.sent_one().header("Session"), Some("shortone"));
    host.client.forget(short, host.now).unwrap();
    assert_eq!(host.client.next_deadline(), first_due);
}

#[test]
fn the_default_timeout_and_one_beyond_the_clock() {
    let mut host = Host::connected();
    host.ready(ID, 1);
    assert_eq!(
        host.client.next_deadline(),
        after(&host, Duration::from_secs(30))
    );
    let mut host = Host::connected();
    host.ready(&format!("{ID};timeout=9999999999999999999"), 1);
    assert_eq!(host.client.next_deadline(), None);
}

/// §10.5: a server MUST support SET_PARAMETER. One that does not gets OPTIONS at once, since a refused
/// request is no sign of life (§13.9), and from then on.
#[test]
fn options_with_the_session_is_the_fallback() {
    for status in [400, 405, 451, 501, 551] {
        let (mut host, session) = session();
        host.wait(HALF);
        host.client.on_deadline(host.now);
        let cseq = host.sent_one().cseq();
        host.answer(cseq, status, "Allow: OPTIONS\nUnsupported: x");
        let sent = host.sent_one();
        assert_eq!(
            (sent.method.as_str(), sent.header("Session")),
            ("OPTIONS", Some(ID))
        );
        assert!(matches!(
            host.news()[..],
            [Event::KeepAliveRefused { session: told, status: with, .. }]
                if told == session && with.code() == status
        ));
        host.answer(sent.cseq(), 200, "Public: OPTIONS");
        host.wait(HALF);
        host.client.on_deadline(host.now);
        let sent = host.sent_one();
        assert_eq!(sent.method, "OPTIONS");
        host.answer(sent.cseq(), 405, "Allow: PLAY");
        assert_eq!(host.sent(), [], "there is no third method");
        assert_eq!(host.news().len(), 1);
    }
}

#[test]
fn a_server_error_does_not_change_the_method() {
    let (mut host, _) = session();
    host.wait(HALF);
    host.client.on_deadline(host.now);
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 500, "");
    assert_eq!(host.sent(), []);
    host.wait(HALF);
    host.client.on_deadline(host.now);
    assert_eq!(host.sent_one().method, "SET_PARAMETER");
}

/// §10.7 and §17.5.4: a server that is asked to be left alone is, but waiting past the moment the
/// session expires has no purpose, so the keep-alive is still sent in time for it to arrive.
#[test]
fn an_overloaded_server_is_left_alone_but_not_past_the_session_timeout() {
    for retry_after in [
        "Retry-After: 45",
        "Retry-After: 99999999",
        "Date: Fri, 20 Dec 2013 10:20:00 +0000\nRetry-After: Fri, 31 Dec 9999 23:59:59 +0000",
    ] {
        let (mut host, _) = session();
        host.wait(HALF);
        host.client.on_deadline(host.now);
        let cseq = host.sent_one().cseq();
        host.answer(cseq, 503, retry_after);
        assert!(matches!(
            host.news()[..],
            [Event::KeepAliveRefused {
                status: StatusCode::ServiceUnavailable,
                ..
            }]
        ));
        let retry = after(&host, TIMEOUT / 4);
        assert_eq!(host.client.next_deadline(), retry, "{retry_after}");
        assert!(retry < after(&host, TIMEOUT - HALF));
        host.wait(TIMEOUT / 4);
        host.client.on_deadline(host.now);
        assert_eq!(host.sent_one().method, "SET_PARAMETER");
    }
}

/// Two sessions on a new connection with room for one request: the first keep-alive is written.
fn crowded() -> (Host, [SessionKey; 2]) {
    let bounds = limits().with_transport(limits().transport.with_max_pending_requests(1));
    let timings = Rtsp2Timings::rfc7826();
    let config = rtsp_runtime::v2::ClientConfig::new(&uri(SERVER), bounds, timings).unwrap();
    let mut host = Host::new(config);
    host.connect(Security::Plain);
    let first = host.ready("first;timeout=20", 1);
    let second = host.ready("second;timeout=20", 1);
    host.client.on_closed(host.now);
    host.connect(Security::Plain);
    (host, [first, second])
}

/// §10.4: a keep-alive is for a session "if no other request will be sent".
#[test]
fn a_request_of_the_session_announces_it_too() {
    let (mut host, [_, second]) = crowded();
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 200, "");
    host.client
        .play(second, &uri(SERVER), PlayRequest::new(), host.now)
        .unwrap();
    let play = host.sent_one();
    host.answer(
        play.cseq(),
        200,
        "Session: second\nRange: npt=0-\nSeek-Style: RAP",
    );
    assert_eq!(host.client.next_deadline(), after(&host, HALF));
}

/// With no room for another request the keep-alive waits, without a deadline that would spin.
#[test]
fn a_keep_alive_waits_for_room() {
    let (mut host, _) = crowded();
    let first = host.sent_one();
    let answer_due = after(&host, Duration::from_secs(10));
    assert_eq!(
        host.client.next_deadline(),
        answer_due,
        "only the answer is waited for"
    );
    host.answer(first.cseq(), 200, "");
    assert!(host.client.next_deadline() <= Some(host.now));
    host.client.on_deadline(host.now);
    let second = host.sent_one();
    assert_ne!(first.header("Session"), second.header("Session"));
}

#[test]
fn a_new_connection_announces_a_session_once() {
    let (mut host, _) = session();
    host.client.on_closed(host.now);
    host.wait(Duration::from_secs(2));
    host.connect(Security::Plain);
    assert_eq!(host.sent().len(), 1);
    assert_eq!(host.client.next_deadline(), after(&host, HALF));
    let _ = config(SERVER);
}

/// The caller does not see the answer to a keep-alive, so the event says where the session went.
#[test]
fn a_redirected_keep_alive_says_where_to() {
    let (mut host, session) = session();
    host.wait(HALF);
    host.client.on_deadline(host.now);
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 302, "Location: rtsp://other.example/movie");
    let news = host.news();
    let [
        Event::SessionEnded {
            session: ended,
            location: Some(location),
            ..
        },
    ] = &news[..]
    else {
        panic!("{news:?}");
    };
    assert_eq!(*ended, session);
    assert_eq!(location.as_str(), "rtsp://other.example/movie");
    assert_eq!(host.sent_one().method, "TEARDOWN");
}

/// Answers that come in another order than the requests were sent do not move the last sign of life
/// back: the session lives from the later request.
#[test]
fn a_late_answer_to_an_earlier_request_does_not_move_the_sign_of_life_back() {
    let (mut host, session) = session();
    host.wait(Duration::from_secs(2));
    host.client
        .options(Some(session), &uri(SERVER), host.now)
        .unwrap();
    let earlier = host.sent_one();
    host.wait(Duration::from_secs(3));
    host.client
        .options(Some(session), &uri(SERVER), host.now)
        .unwrap();
    let later = host.sent_one();
    let alive = after(&host, HALF);
    host.answer(later.cseq(), 200, &format!("Session: {ID}"));
    host.answer(earlier.cseq(), 200, &format!("Session: {ID}"));
    assert_eq!(host.client.next_deadline(), alive);
}
