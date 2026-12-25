//! RFC 7826 App. B, row by row: what a server answers in each state, to what the tables allow and to
//! what they leave out. The rows are written from Tables 9 to 12 and the sections they summarise
//! (§13.3 to §13.9, §17.4.18 to §17.4.24), not from the engine.

use core::ops::RangeInclusive;

use rtsp_runtime::v2::{
    ErrorAnswer, RedirectAnswer, Redirection, ServerEvent, SessionEnd, SessionState,
};

use super::bench::{Bench, MOVIE, from_npt, rtp_info, set_up, setup, ticket, uri};

use SessionState::{Init, Play, Ready};

#[derive(Debug, Clone, Copy, PartialEq)]
enum At {
    /// The aggregate control URI.
    Prs,
    /// A media URI of the session.
    Md,
    /// A URI that is not in the session.
    New,
}

/// A mandatory header, or the absence of one the RFC forbids.
#[derive(Debug, Clone, Copy)]
enum Has {
    Some(&'static str),
    None(&'static str),
}
use Has::{None as No, Some as Yes};

struct Row {
    table: &'static str,
    state: SessionState,
    /// NRM before.
    streams: RangeInclusive<u8>,
    method: &'static str,
    at: At,
    more: &'static str,
    status: u16,
    headers: &'static [Has],
    after: SessionState,
    /// NRM after, less NRM before; `None` when the session is over.
    change: Option<i8>,
}

const SETUP: &[Has] = &[
    Yes("Session"),
    Yes("Transport"),
    Yes("Accept-Ranges"),
    Yes("Media-Properties"),
];
const PLAY: &[Has] = &[Yes("Session"), Yes("Range"), Yes("Seek-Style")];
const PAUSE: &[Has] = &[Yes("Session"), Yes("Range")];
/// §17.4.19: "The response MUST contain an Allow header".
const NOT_VALID: &[Has] = &[Yes("Session"), Yes("Allow")];
/// §13.4.1: every error response to a PLAY has the position, and `Media-Range` for retained media.
const PLAY_ERROR: &[Has] = &[Yes("Session"), Yes("Range"), Yes("Media-Range")];
const GONE: &[Has] = &[No("Session")];
const KEPT: &[Has] = &[Yes("Session")];

macro_rules! row {
    ($table:literal $state:ident $streams:expr, $method:literal $at:ident $more:literal
     => $status:literal $headers:ident $after:ident $change:expr) => {
        Row {
            table: $table,
            state: $state,
            streams: $streams,
            method: $method,
            at: At::$at,
            more: $more,
            status: $status,
            headers: $headers,
            after: $after,
            change: $change,
        }
    };
}

const RANGE: &str = "Range: npt=5-";

const ROWS: &[Row] = &[
    // Table 10, Init. §17.4.18: 454 when the Session header is missing.
    row!("10" Init 0..=0, "SETUP" New "" => 200 SETUP Ready Some(1)),
    row!("10-" Init 0..=0, "PLAY" Prs "" => 454 GONE Init None),
    row!("10-" Init 0..=0, "PLAY" New "" => 454 GONE Init None),
    row!("10-" Init 0..=0, "PAUSE" Prs "" => 454 GONE Init None),
    row!("10-" Init 0..=0, "TEARDOWN" Prs "" => 454 GONE Init None),
    row!("10-" Init 0..=0, "TEARDOWN" New "" => 454 GONE Init None),
    // Table 11, Ready.
    row!("11" Ready 1..=3, "SETUP" New "" => 200 SETUP Ready Some(1)),
    row!("11" Ready 1..=3, "SETUP" Md "" => 200 SETUP Ready Some(0)),
    row!("11" Ready 1..=3, "TEARDOWN" Prs "" => 200 GONE Init None),
    row!("11" Ready 1..=1, "TEARDOWN" Md "" => 200 GONE Init None),
    row!("11" Ready 2..=3, "TEARDOWN" Md "" => 200 KEPT Ready Some(-1)),
    row!("11" Ready 1..=3, "PLAY" Prs "" => 200 PLAY Play Some(0)),
    row!("11" Ready 1..=3, "PLAY" Prs "Range: npt=5-" => 200 PLAY Play Some(0)),
    row!("11" Ready 1..=1, "PLAY" Md "Range: npt=5-" => 200 PLAY Play Some(0)),
    row!("11" Ready 1..=1, "PLAY" Md "" => 200 PLAY Play Some(0)),
    row!("11" Ready 1..=3, "PAUSE" Prs "" => 200 PAUSE Ready Some(0)),
    // What Table 11 leaves out. §13.4.2: "MUST respond with a 460 error"; §13.6 the same.
    row!("11-" Ready 2..=3, "PLAY" Md "" => 460 PLAY_ERROR Ready Some(0)),
    row!("11-" Ready 2..=3, "PLAY" Md "Range: npt=5-" => 460 PLAY_ERROR Ready Some(0)),
    row!("11-" Ready 2..=3, "PAUSE" Md "" => 460 KEPT Ready Some(0)),
    row!("11-" Ready 1..=1, "PAUSE" Md "" => 200 PAUSE Ready Some(0)),
    // §13.3, §17.4.23: SETUP is for a media URI.
    row!("11-" Ready 1..=3, "SETUP" Prs "" => 459 KEPT Ready Some(0)),
    // §17.4.5: nothing matches the URI.
    row!("11-" Ready 1..=3, "PLAY" New "" => 404 PLAY_ERROR Ready Some(0)),
    row!("11-" Ready 1..=3, "PAUSE" New "" => 404 KEPT Ready Some(0)),
    row!("11-" Ready 1..=3, "TEARDOWN" New "" => 404 KEPT Ready Some(0)),
    // Table 12, Play.
    row!("12" Play 1..=3, "PAUSE" Prs "" => 200 PAUSE Ready Some(0)),
    row!("12" Play 1..=3, "PLAY" Prs "" => 200 PLAY Play Some(0)),
    row!("12" Play 1..=3, "PLAY" Prs "Range: npt=5-" => 200 PLAY Play Some(0)),
    row!("12" Play 1..=3, "SETUP" New "" => 455 NOT_VALID Play Some(0)),
    row!("12" Play 1..=3, "SETUP" Md "" => 455 NOT_VALID Play Some(0)),
    row!("12" Play 1..=3, "TEARDOWN" Prs "" => 200 GONE Init None),
    row!("12" Play 1..=1, "TEARDOWN" Md "" => 200 GONE Init None),
    row!("12" Play 2..=3, "TEARDOWN" Md "" => 455 NOT_VALID Play Some(0)),
    // What Table 12 leaves out: with one stream the URIs are equal (App. B.4), with several 460.
    row!("12-" Play 1..=1, "PAUSE" Md "" => 200 PAUSE Ready Some(0)),
    row!("12-" Play 1..=1, "PLAY" Md "" => 200 PLAY Play Some(0)),
    row!("12-" Play 2..=3, "PAUSE" Md "" => 460 KEPT Play Some(0)),
    row!("12-" Play 2..=3, "PLAY" Md "" => 460 PLAY_ERROR Play Some(0)),
    row!("12-" Play 1..=3, "PLAY" New "" => 404 PLAY_ERROR Play Some(0)),
    row!("12-" Play 1..=3, "PAUSE" New "" => 404 KEPT Play Some(0)),
    row!("12-" Play 1..=3, "TEARDOWN" New "" => 404 KEPT Play Some(0)),
];

struct Case {
    bench: Bench,
    session: Option<(rtsp_runtime::v2::SessionHandle, String)>,
}

fn case(state: SessionState, streams: u8) -> Case {
    let mut bench = Bench::connected();
    let session = match state {
        Ready => Some(bench.ready(1, streams)),
        Play => Some(bench.playing(1, streams)),
        _ => None,
    };
    Case { bench, session }
}

fn request(method: &str, at: At, more: &str, id: Option<&str>) -> String {
    let uri = match at {
        At::Prs => MOVIE.to_owned(),
        At::Md => super::bench::track(0),
        At::New => super::bench::track(9),
    };
    let mut text = format!("{method} {uri} RTSP/2.0\nCSeq: 77\n");
    if let Some(id) = id {
        text.push_str(&format!("Session: {id}\n"));
    }
    if method == "SETUP" {
        text.push_str("Transport: RTP/AVP/TCP;unicast;interleaved=8-9\nAccept-Ranges: npt\n");
    }
    if !more.is_empty() {
        text.push_str(&format!("{more}\n"));
    }
    text
}

#[test]
fn every_row_of_the_state_tables_and_every_gap_in_them() {
    let mut checked = 0;
    for row in ROWS {
        for streams in row.streams.clone() {
            let Case { mut bench, session } = case(row.state, streams);
            let id = session.as_ref().map(|(_, id)| id.as_str());
            let text = request(row.method, row.at, row.more, id);
            let got = bench.ask(1, &text);
            let what = format!("table {} NRM={streams} {text}", row.table);
            assert_eq!(got.status, row.status, "{what}{got:#?}");
            assert_eq!(got.cseq(), 77, "{what}");
            for header in row.headers {
                match header {
                    Yes(name) => assert!(got.header(name).is_some(), "{what}{name}: {got:#?}"),
                    No(name) => assert_eq!(got.header(name), None, "{what}{name}"),
                }
            }
            if let (Some(id), Some(named)) = (id, got.session()) {
                assert_eq!(named, id, "{what}");
            }
            // §18, Figure 2: `Allow` is not applicable to the others.
            assert_eq!(got.header("Allow").is_some(), row.status == 455, "{what}");
            if row.status == 455 {
                // "to make error recovery possible": not the method that was refused, and PAUSE,
                // which leads to the state where it works.
                let allow = got.list("Allow");
                assert!(!allow.contains(row.method), "{what}{allow:?}");
                assert!(allow.contains("PAUSE"), "{what}{allow:?}");
                assert!(!allow.contains("SETUP"), "not in Play: {what}{allow:?}");
            }
            let session = match session {
                Some((session, _)) => session,
                None => match bench.server.sessions().next() {
                    Some(session) => session,
                    None => {
                        assert_eq!((row.after, row.change), (Init, None), "{what}");
                        checked += 1;
                        continue;
                    }
                },
            };
            let after = bench.server.state(session);
            assert_eq!(after.unwrap_or(Init), row.after, "{what}");
            let left = bench.server.streams(session).len();
            let wanted = row
                .change
                .map_or(0, |change| i16::from(streams) + i16::from(change));
            assert_eq!(left, usize::try_from(wanted).unwrap(), "{what}");
            let ended = bench.seen.iter().any(|event| {
                matches!(event, ServerEvent::SessionEnded { reason, .. }
                    if *reason == SessionEnd::TornDown)
            });
            assert_eq!(ended, row.state != Init && row.after == Init, "{what}");
            checked += 1;
        }
    }
    let rows = ROWS.iter().map(|row| row.streams.clone().count());
    assert_eq!(checked, rows.sum::<usize>());
}

#[test]
fn a_range_in_the_table_is_the_range_the_host_gets() {
    let mut bench = Bench::connected();
    let (_, id) = bench.ready(1, 2);
    bench.ask(1, &request("PLAY", At::Prs, RANGE, Some(&id)));
    let Some(ServerEvent::Play { range, state, .. }) = bench.seen.first() else {
        panic!("{:?}", bench.seen)
    };
    assert_eq!((range, *state), (&Some(from_npt(5)), Ready));
}

/// Table 9: in any state, with and without a session, and nothing changes.
#[test]
fn the_events_that_do_not_change_the_state() {
    for (state, streams) in [(Init, 0), (Ready, 1), (Ready, 2), (Play, 1), (Play, 2)] {
        for method in ["OPTIONS", "DESCRIBE", "SET_PARAMETER", "GET_PARAMETER"] {
            for named in [true, false] {
                let Case { mut bench, session } = case(state, streams);
                let id = session
                    .as_ref()
                    .map(|(_, id)| id.as_str())
                    .filter(|_| named);
                let got = bench.ask(1, &request(method, At::Prs, "", id));
                let what = format!("{method} in {state}, {id:?}");
                assert_eq!(got.status, 200, "{what}: {got:#?}");
                // §18.49: named in the response when the request named it, and never by DESCRIBE.
                let wanted = id.filter(|_| method != "DESCRIBE");
                assert_eq!(got.session(), wanted, "{what}");
                assert_eq!(
                    got.header("Public").is_some(),
                    method == "OPTIONS",
                    "{what}"
                );
                assert_eq!(!got.body.is_empty(), method == "DESCRIBE", "{what}");
                let after = session.and_then(|(session, _)| bench.server.state(session));
                assert_eq!(after.unwrap_or(Init), state, "{what}");
            }
        }
    }
}

/// Tables 9 and 10 "Needs Redirect", and App. B.4: "a response code of 3rr will result in that the
/// session being ended".
#[test]
fn a_redirection_ends_the_session_and_makes_none() {
    let redirect = || {
        let there = uri("rtsp://s2.example.com:8001/fizzle/foo");
        RedirectAnswer::new(Redirection::Found, there).unwrap()
    };
    for (state, method) in [
        (Init, "DESCRIBE"),
        (Init, "SETUP"),
        (Ready, "SETUP"),
        (Ready, "PLAY"),
        (Play, "PAUSE"),
        (Play, "PLAY"),
    ] {
        let Case { mut bench, session } = case(state, 2);
        let id = session.as_ref().map(|(_, id)| id.as_str());
        let at = if method == "SETUP" { At::New } else { At::Prs };
        bench.send(1, &request(method, at, "", id));
        let request = ticket(&bench.events()[0]).unwrap();
        bench
            .server
            .respond(request, redirect(), bench.now)
            .unwrap();
        let got = &bench.responses(1)[0];
        assert_eq!(got.status, 302);
        assert_eq!(
            got.header("Location"),
            Some("rtsp://s2.example.com:8001/fizzle/foo")
        );
        assert_eq!(got.header("Session"), None, "{method} in {state}");
        assert_eq!(bench.server.sessions().count(), 0, "{method} in {state}");
        let ended = bench.events();
        match session {
            Some((session, _)) => assert!(
                matches!(&ended[..], [ServerEvent::SessionEnded { session: gone, reason, .. }]
                    if *gone == session && *reason == SessionEnd::Redirected),
                "{ended:?}"
            ),
            None => assert_eq!(ended, []),
        }
    }
}

/// Table 12 "SETUP md URI, IFI", with the headers §13.3.1 makes mandatory.
#[test]
fn a_transport_may_change_while_playing_if_the_host_does_that() {
    let mut bench = Bench::connected();
    let (session, id) = bench.playing(1, 2);
    bench.send(1, &request("SETUP", At::Md, "", Some(&id)));
    let events = bench.events();
    let [
        ServerEvent::Setup {
            request,
            change: Some(Play),
            offers,
            ..
        },
    ] = &events[..]
    else {
        panic!("{events:?}")
    };
    let answer = set_up(&offers[0]);
    let refused = bench.server.respond(*request, answer.clone(), bench.now);
    assert!(refused.is_err(), "without Range and RTP-Info");
    let foreign = answer.clone();
    let foreign = foreign.with_change_point(from_npt(9), rtp_info(&super::bench::track(9)));
    let refused = bench.server.respond(*request, foreign.unwrap(), bench.now);
    assert!(
        refused.is_err(),
        "the RTP-Info of a stream it does not have"
    );
    let answer = answer
        .with_change_point(from_npt(9), rtp_info(&super::bench::track(0)))
        .unwrap();
    bench.server.respond(*request, answer, bench.now).unwrap();
    let got = &bench.responses(1)[0];
    assert_eq!((got.status, got.session()), (200, Some(&*id)));
    assert_eq!(got.header("Range"), Some("npt=9-"));
    assert!(got.header("RTP-Info").is_some());
    let transport = got.header("Transport").unwrap();
    assert!(transport.contains("interleaved=8-9"), "{transport}");
    assert_eq!(bench.server.state(session), Some(Play));
    assert_eq!(bench.server.streams(session).len(), 2);
}

/// A 455 of the host's tells what its state allows, too.
#[test]
fn a_455_of_the_host_has_the_methods_of_the_state() {
    for (state, setup) in [(Ready, true), (Play, false)] {
        let Case { mut bench, session } = case(state, 1);
        let id = session.map(|(_, id)| id);
        bench.send(1, &request("PAUSE", At::Prs, "", id.as_deref()));
        let ticket = ticket(&bench.events()[0]).unwrap();
        let status = rtsp_runtime::StatusCode::MethodNotValidInThisState;
        let error = ErrorAnswer::new(status).unwrap();
        bench.server.respond(ticket, error, bench.now).unwrap();
        let allow = bench.responses(1)[0].list("Allow");
        assert_eq!(allow.contains("SETUP"), setup, "{state}");
        assert!(allow.contains("TEARDOWN") && !allow.contains("PAUSE"));
    }
}

/// §13.3: "If a SETUP request on a session fails for any reason, the session state, as well as
/// transport and other parameters for associated streams, MUST remain unchanged".
#[test]
fn a_setup_that_fails_changes_nothing() {
    let mut bench = Bench::connected();
    let (session, id) = bench.ready(1, 2);
    let stream = bench.server.streams(session)[0].0;
    let before = bench.server.transport(stream).cloned();
    for at in [At::Md, At::New] {
        bench.send(1, &request("SETUP", at, "", Some(&id)));
        let request = ticket(&bench.events()[0]).unwrap();
        let error = ErrorAnswer::new(rtsp_runtime::StatusCode::NotEnoughBandwidth).unwrap();
        bench.server.respond(request, error, bench.now).unwrap();
        assert_eq!(bench.responses(1)[0].status, 453);
        assert_eq!(bench.server.state(session), Some(Ready));
        assert_eq!(bench.server.streams(session).len(), 2);
        assert_eq!(bench.server.transport(stream).cloned(), before);
    }
    // And one that would have made a session.
    bench.send(1, &setup(5, "RTP/AVP/TCP;unicast;interleaved=8-9"));
    let request = ticket(&bench.events()[0]).unwrap();
    let error = ErrorAnswer::new(rtsp_runtime::StatusCode::NotFound).unwrap();
    bench.server.respond(request, error, bench.now).unwrap();
    assert_eq!(bench.responses(1)[0].header("Session"), None);
    assert_eq!(bench.server.sessions().count(), 1);
}

/// §13.3, §17.4.23: a server without aggregated control for a stream answers 459 to another one.
#[test]
fn a_session_without_an_aggregate_takes_one_stream() {
    let mut bench = Bench::connected();
    bench.send(1, &setup(0, "RTP/AVP/TCP;unicast;interleaved=0-1"));
    let ServerEvent::Setup {
        request, offers, ..
    } = &bench.events()[0]
    else {
        panic!()
    };
    let alone = rtsp_runtime::v2::SetupAnswer::new(
        offers[0].clone(),
        super::bench::npt(),
        super::bench::stored(),
        rtsp_runtime::v2::MediaExtent::Unchanged,
    );
    bench
        .server
        .respond(*request, alone.unwrap(), bench.now)
        .unwrap();
    let id = bench.responses(1)[0].session().unwrap().to_owned();
    let got = bench.ask(1, &request_new(&id));
    assert_eq!((got.status, got.session()), (459, Some(&*id)));
    assert_eq!(bench.seen.len(), 1, "the host is told, not asked");
}

fn request_new(id: &str) -> String {
    request("SETUP", At::New, "", Some(id))
}
