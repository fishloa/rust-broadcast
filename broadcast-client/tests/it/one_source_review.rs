//! Behaviour the review of the one source shape (#5334) found by random programmes, as single cases.

use core::time::Duration;

use broadcast_auth::Credentials;
use broadcast_client::{
    Action, Config, ConnId, Event, ReadAhead, Session, SourceKind, Status, TransportError,
};
use broadcast_common::clock33::Clock27;
use broadcast_core::stage::Instant;
use url::Url;

const MS: u64 = 1_000;
const SEC: u64 = 1_000_000;
const POLL_BOUND: usize = 1_000;
const CHUNK: usize = 7 * 188;

fn at(us: u64) -> Instant {
    Instant::from_micros(us)
}

fn turn(session: &mut Session, now: u64) -> (Vec<Action>, Vec<Event>) {
    let actions = core::iter::from_fn(|| session.poll(at(now)))
        .take(POLL_BOUND)
        .collect();
    let events = core::iter::from_fn(|| session.next_event()).collect();
    (actions, events)
}

fn requests(actions: &[Action]) -> Vec<(ConnId, String)> {
    actions
        .iter()
        .filter_map(|action| match action {
            Action::HttpRequest { conn, url, .. } => Some((*conn, url.path().to_owned())),
            _ => None,
        })
        .collect()
}

fn answer(session: &mut Session, conn: ConnId, status: u16, body: &[u8], now: u64) {
    let headers = if status == 401 {
        crate::support::headers(&[("www-authenticate", "Basic realm=\"r\"")])
    } else {
        http::HeaderMap::new()
    };
    session.on_response(conn, crate::support::status(status), &headers, at(now));
    if !body.is_empty() {
        session.on_data(conn, body, at(now));
    }
    session.on_closed(conn, None, at(now));
}

fn ts_session(config: impl FnOnce(&mut Config)) -> (Session, ConnId) {
    let mut c = test_harness::client::config();
    c.kind = SourceKind::TsHttp;
    config(&mut c);
    let url = Url::parse("http://o.test/a.ts").expect("URL");
    let mut session = Session::open(url, c, at(0)).expect("session");
    let (actions, _) = turn(&mut session, 0);
    let conn = requests(&actions).first().expect("a request").0;
    session.on_response(
        conn,
        crate::support::status(200),
        &http::HeaderMap::new(),
        at(0),
    );
    (session, conn)
}

/// The next request the session makes after the loss, and when.
fn reopened(session: &mut Session, from: u64) -> (ConnId, u64) {
    (from..from + 20 * SEC)
        .step_by(usize::try_from(10 * MS).expect("a step"))
        .find_map(|now| {
            let (actions, _) = turn(session, now);
            requests(&actions).first().map(|(conn, _)| (*conn, now))
        })
        .expect("a second request")
}

const MASTER: &[u8] = b"#EXTM3U\n\
    #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"en\",DEFAULT=YES,AUTOSELECT=YES,URI=\"en.m3u8\"\n\
    #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"fr\",URI=\"fr.m3u8\"\n\
    #EXT-X-STREAM-INF:BANDWIDTH=200000,AUDIO=\"a\"\nmain.m3u8\n";

/// The request that waits belongs to the audio playlist; choosing another rendition drops that
/// playlist and its request with it. The credentials still start the main playlist afresh.
#[test]
fn credentials_restart_the_retries_after_the_waiting_audio_playlist_was_replaced() {
    let mut config = test_harness::client::config();
    config.kind = SourceKind::Hls;
    config.auto_select_audio = true;
    let url = Url::parse("http://o.test/master.m3u8").expect("URL");
    let mut session = Session::open(url, config, at(0)).expect("session");
    let (actions, _) = turn(&mut session, 0);
    answer(&mut session, requests(&actions)[0].0, 200, MASTER, 0);
    let (actions, _) = turn(&mut session, 0);
    let asked = requests(&actions);
    let conn_of = |asked: &[(ConnId, String)], path: &str| {
        asked
            .iter()
            .find(|(_, asked)| asked == path)
            .map(|(conn, _)| *conn)
    };
    let main = conn_of(&asked, "/main.m3u8").expect("the main playlist");
    let audio = conn_of(&asked, "/en.m3u8").expect("the audio playlist");
    answer(&mut session, main, 500, b"", 0);
    answer(&mut session, audio, 401, b"", 0);
    let (_, events) = turn(&mut session, 0);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Status(Status::Reconnecting { attempt: 1 })))
    );
    session
        .select_audio_rendition(Some(1), at(SEC))
        .expect("the second rendition");
    turn(&mut session, SEC);
    session
        .set_credentials(Credentials::new("u", "p"), at(2 * SEC))
        .expect("credentials");
    let mut attempts = Vec::new();
    for now in (2 * SEC..10 * SEC).step_by(100_000) {
        let (actions, events) = turn(&mut session, now);
        attempts.extend(events.iter().filter_map(|e| match e {
            Event::Status(Status::Reconnecting { attempt }) => Some(*attempt),
            _ => None,
        }));
        if let Some(conn) = conn_of(&requests(&actions), "/main.m3u8") {
            answer(&mut session, conn, 500, b"", now);
            let (_, events) = turn(&mut session, now);
            attempts.extend(events.iter().filter_map(|e| match e {
                Event::Status(Status::Reconnecting { attempt }) => Some(*attempt),
                _ => None,
            }));
            break;
        }
    }
    assert_eq!(attempts, [1], "the first failure after new credentials");
}

const TWO_SEGMENTS: &[u8] = b"#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\ns0.ts\n#EXTINF:2,\n\
    s1.ts\n#EXT-X-ENDLIST\n";

/// One request waits for new credentials, another is answered with the old ones: the first is
/// asked for again when the credentials come.
#[test]
fn a_request_that_waits_is_resumed_though_another_one_got_through() {
    let mut config = test_harness::client::config();
    config.kind = SourceKind::Hls;
    let url = Url::parse("http://o.test/live.m3u8").expect("URL");
    let mut session = Session::open(url, config, at(0)).expect("session");
    session
        .set_credentials(Credentials::new("u", "p"), at(0))
        .expect("credentials");
    let (actions, _) = turn(&mut session, 0);
    answer(&mut session, requests(&actions)[0].0, 200, TWO_SEGMENTS, 0);
    let segments = requests(&turn(&mut session, 0).0);
    let [(first, path), (second, _)] = segments.as_slice() else {
        panic!("two segments: {segments:?}");
    };
    answer(&mut session, *first, 401, b"", 0);
    let signed = requests(&turn(&mut session, 0).0);
    answer(&mut session, signed[0].0, 401, b"", 0);
    answer(&mut session, *second, 401, b"", 0);
    turn(&mut session, 0);
    session
        .set_credentials(Credentials::new("u", "q"), at(SEC))
        .expect("credentials");
    let asked = requests(&turn(&mut session, SEC).0);
    assert!(
        asked.iter().any(|(_, asked)| asked == path),
        "{path} is not asked for again: {asked:?}"
    );
}

/// Media whose tracks are still held when the connection is lost comes out when the hold is over,
/// also while the next request waits for credentials.
#[test]
fn a_hold_that_ends_while_the_session_waits_for_credentials_gives_its_media() {
    let data = test_fixtures::read("ts/france-pcr-discontinuity.ts");
    let (mut session, conn) = ts_session(|_| {});
    session.on_data(conn, &data[..200 * CHUNK], at(100 * MS));
    let (_, events) = turn(&mut session, 100 * MS);
    assert!(
        !events.iter().any(|e| matches!(e, Event::Tracks(_))),
        "the tracks are held"
    );
    session.reconnect(at(200 * MS));
    let (next, now) = reopened(&mut session, 200 * MS);
    answer(&mut session, next, 401, b"", now);
    let mut events = Vec::new();
    for now in (now..now + 3 * SEC).step_by(100_000) {
        events.extend(turn(&mut session, now).1);
    }
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Event::Status(Status::WaitingForCredentials)))
    );
    assert!(
        events.iter().any(|e| matches!(e, Event::Tracks(_))),
        "the held media waits for a password it does not need: {events:?}"
    );
}

/// Held samples that come out after their connection ended close no read-ahead gate: the next
/// connection is not told to go on reading when it was never told to stop.
#[test]
fn media_released_after_the_connection_ended_pauses_no_later_connection() {
    let data = test_fixtures::read("ts/france-pcr-discontinuity.ts");
    let (mut session, conn) = ts_session(|c| {
        c.ts_http.read_ahead = ReadAhead::time(Duration::from_millis(100));
    });
    session.on_data(conn, &data, at(100 * MS));
    let (mut actions, _) = turn(&mut session, 100 * MS);
    session.on_closed(conn, Some(TransportError::from("reset")), at(200 * MS));
    let (more, events) = turn(&mut session, 200 * MS);
    actions.extend(more);
    let last = events
        .iter()
        .filter_map(|e| match e {
            Event::Sample { sample, .. } => sample.timing.and_then(|t| t.pts()),
            _ => None,
        })
        .max()
        .expect("the held samples come out with the end");
    let (next, now) = reopened(&mut session, 200 * MS);
    let end = u64::try_from(last).expect("a positive time") * 300;
    session.on_playback_position(Some(Clock27::from_27mhz_wrapping(end)), at(now));
    actions.extend(turn(&mut session, now).0);
    assert!(
        !actions
            .iter()
            .any(|a| matches!(a, Action::PauseRead { .. } | Action::ResumeRead { .. })),
        "no connection was being read: {next:?} {:?}",
        actions
            .iter()
            .filter(|a| matches!(a, Action::PauseRead { .. } | Action::ResumeRead { .. }))
            .collect::<Vec<_>>()
    );
}
