//! RFC 7826 App. B as the client sees it: every request of Tables 9 to 12 in every state, sent and
//! accepted, or refused before it is sent. Written from the tables.

use rtsp_runtime::v2::SessionState::{self, Init, Play, Ready};
use rtsp_runtime::v2::{
    ClientError, Event, ParameterRequest, PlayRequest, RequestId, SessionEnd, SessionKey, Startup,
};

use super::host::{Host, SERVER, interleaved, setup_headers, track, uri};

const ID: &str = "abcdefgh";

#[derive(Debug, Clone, Copy, PartialEq)]
enum Request {
    Options,
    SetParameter,
    GetParameter,
    SetupNew,
    SetupAgain,
    PlayAggregate,
    PlayStream,
    PauseAggregate,
    PauseStream,
    TeardownAggregate,
    TeardownStream,
}
use Request::*;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Then {
    /// Sent; after a 200 the session is in this state with this many streams.
    Is(SessionState, usize),
    /// Sent; the 200 ends the session.
    Ends,
    /// Not sent, because the server would answer with this status.
    Not(u16),
}
use Then::*;

/// State, streams in the session, request, outcome.
const ROWS: &[(SessionState, u8, Request, Then)] = &[
    // Table 10, and Table 9 without a session.
    (Init, 0, SetupNew, Is(Ready, 1)),
    (Init, 0, PlayAggregate, Not(454)),
    (Init, 0, PlayStream, Not(454)),
    (Init, 0, PauseAggregate, Not(454)),
    (Init, 0, PauseStream, Not(454)),
    (Init, 0, TeardownAggregate, Not(454)),
    (Init, 0, TeardownStream, Not(454)),
    (Init, 0, Options, Not(454)),
    (Init, 0, SetParameter, Not(454)),
    (Init, 0, GetParameter, Not(454)),
    // Table 9.
    (Ready, 1, Options, Is(Ready, 1)),
    (Ready, 2, SetParameter, Is(Ready, 2)),
    (Ready, 2, GetParameter, Is(Ready, 2)),
    (Play, 1, Options, Is(Play, 1)),
    (Play, 2, SetParameter, Is(Play, 2)),
    (Play, 2, GetParameter, Is(Play, 2)),
    // Table 11.
    (Ready, 1, SetupNew, Is(Ready, 2)),
    (Ready, 2, SetupNew, Is(Ready, 3)),
    (Ready, 1, SetupAgain, Is(Ready, 1)),
    (Ready, 2, SetupAgain, Is(Ready, 2)),
    (Ready, 1, TeardownAggregate, Ends),
    (Ready, 3, TeardownAggregate, Ends),
    (Ready, 1, TeardownStream, Ends),
    (Ready, 2, TeardownStream, Is(Ready, 1)),
    (Ready, 3, TeardownStream, Is(Ready, 2)),
    (Ready, 1, PlayAggregate, Is(Play, 1)),
    (Ready, 2, PlayAggregate, Is(Play, 2)),
    (Ready, 1, PlayStream, Is(Play, 1)),
    (Ready, 2, PlayStream, Not(460)),
    (Ready, 1, PauseAggregate, Is(Ready, 1)),
    (Ready, 2, PauseAggregate, Is(Ready, 2)),
    (Ready, 1, PauseStream, Is(Ready, 1)),
    (Ready, 2, PauseStream, Not(460)),
    // Table 12.
    (Play, 1, PauseAggregate, Is(Ready, 1)),
    (Play, 2, PauseAggregate, Is(Ready, 2)),
    (Play, 1, PauseStream, Is(Ready, 1)),
    (Play, 2, PauseStream, Not(460)),
    (Play, 1, PlayAggregate, Is(Play, 1)),
    (Play, 2, PlayAggregate, Is(Play, 2)),
    (Play, 1, PlayStream, Is(Play, 1)),
    (Play, 2, PlayStream, Not(460)),
    (Play, 1, SetupNew, Not(455)),
    (Play, 2, SetupNew, Not(455)),
    // The server may allow this one ("IFI"), so the client asks.
    (Play, 1, SetupAgain, Is(Play, 1)),
    (Play, 2, SetupAgain, Is(Play, 2)),
    (Play, 1, TeardownAggregate, Ends),
    (Play, 2, TeardownAggregate, Ends),
    (Play, 1, TeardownStream, Ends),
    (Play, 2, TeardownStream, Not(455)),
];

/// A session in `state`, everything read.
fn session_in(state: SessionState, streams: u8) -> (Host, SessionKey) {
    let mut host = Host::connected();
    let session = host.ready(ID, streams);
    if state == Play {
        host.client
            .play(session, &uri(SERVER), PlayRequest::new(), host.now)
            .unwrap();
        let cseq = host.sent_one().cseq();
        host.answer(
            cseq,
            200,
            &format!("Session: {ID}\nRange: npt=0-\nSeek-Style: RAP"),
        );
        host.events();
    }
    assert_eq!(host.client.state(session), Some(state));
    assert_eq!(host.client.streams(session).len(), usize::from(streams));
    (host, session)
}

fn make(
    host: &mut Host,
    session: SessionKey,
    streams: u8,
    request: Request,
) -> Result<RequestId, ClientError> {
    let (now, aggregate, stream) = (host.now, uri(SERVER), track(0));
    let client = &mut host.client;
    let none = ParameterRequest::new;
    match request {
        Options => client.options(Some(session), &aggregate, now),
        SetParameter => client.set_parameter(Some(session), &aggregate, none(), now),
        GetParameter => client.get_parameter(Some(session), &aggregate, none(), now),
        SetupNew => client.setup(session, &track(streams), interleaved(20), now),
        SetupAgain => client.setup(session, &stream, interleaved(20), now),
        PlayAggregate => client.play(session, &aggregate, PlayRequest::new(), now),
        PlayStream => client.play(session, &stream, PlayRequest::new(), now),
        PauseAggregate => client.pause(session, &aggregate, now),
        PauseStream => client.pause(session, &stream, now),
        TeardownAggregate => client.teardown(session, &aggregate, now),
        TeardownStream => client.teardown(session, &stream, now),
    }
}

/// The headers of a good answer. `Session` is there exactly when the session is (§13.7.1).
fn success(request: Request, then: Then) -> String {
    let headers = match request {
        SetupNew | SetupAgain => return setup_headers(ID, 20),
        Options => "Public: OPTIONS\n",
        PlayAggregate | PlayStream => "Range: npt=0-\nSeek-Style: RAP\n",
        PauseAggregate | PauseStream => "Range: npt=0-\n",
        _ => "",
    };
    match then {
        Ends => headers.to_owned(),
        _ => format!("{headers}Session: {ID}"),
    }
}

#[test]
fn every_request_in_every_state() {
    for &(state, streams, request, then) in ROWS {
        let case = format!("{state} with {streams}: {request:?}");
        let (mut host, session) = session_in(state, streams);
        let made = make(&mut host, session, streams, request);
        if let Not(status) = then {
            let Err(ClientError::NotAllowed {
                refusal,
                state: told,
                ..
            }) = made
            else {
                panic!("{case}: {made:?}");
            };
            assert_eq!((refusal.status().code(), told), (status, state), "{case}");
            assert_eq!(host.actions(), [], "{case}: nothing is sent");
            assert_eq!(host.events(), [], "{case}");
            continue;
        }
        made.unwrap_or_else(|error| panic!("{case}: {error}"));
        let cseq = host.sent_one().cseq();
        assert_eq!(host.client.state(session), Some(state), "{case}: not yet");
        host.answer(cseq, 200, &success(request, then));
        let events = host.events();
        assert!(
            !events.iter().any(|event| matches!(event, Event::Damage(_))),
            "{case}: {events:?}"
        );
        match then {
            Is(state, streams) => {
                assert_eq!(host.client.state(session), Some(state), "{case}");
                assert_eq!(host.client.streams(session).len(), streams, "{case}");
                assert_eq!(events.len(), 1, "{case}: {events:?}");
            }
            _ => {
                assert_eq!(host.client.state(session), None, "{case}");
                assert!(
                    matches!(events[..], [Event::Response { .. }, Event::SessionEnded {
                        session: ended, reason: SessionEnd::TornDown, ..
                    }] if ended == session),
                    "{case}: {events:?}"
                );
            }
        }
    }
}

/// "If the response code is a 4xx, the session state is unchanged"; so is it by a 5xx and by 304.
#[test]
fn a_refused_request_changes_nothing() {
    for &(state, streams, request, then) in ROWS {
        if matches!(then, Not(_)) {
            continue;
        }
        for status in [304, 400, 455, 460, 461, 500, 503, 551] {
            let (mut host, session) = session_in(state, streams);
            make(&mut host, session, streams, request).unwrap();
            let cseq = host.sent_one().cseq();
            host.answer(cseq, status, &format!("Session: {ID}"));
            let case = format!("{state} with {streams}: {request:?}, {status}");
            assert_eq!(host.client.state(session), Some(state), "{case}");
            assert_eq!(
                host.client.streams(session).len(),
                usize::from(streams),
                "{case}"
            );
            assert_eq!(host.news().len(), 1, "{case}");
        }
    }
}

/// 3rr, whatever the number (§8.1.1), and 454 end the session in every state that has one.
#[test]
fn a_redirection_and_a_454_end_the_session() {
    for (state, streams) in [(Ready, 1), (Ready, 2), (Play, 1), (Play, 2)] {
        for (status, reason) in [
            (301, SessionEnd::Redirected),
            (302, SessionEnd::Redirected),
            (399, SessionEnd::Redirected),
            (454, SessionEnd::NotFound),
        ] {
            let (mut host, session) = session_in(state, streams);
            host.client.pause(session, &uri(SERVER), host.now).unwrap();
            let cseq = host.sent_one().cseq();
            host.answer(cseq, status, "Location: rtsp://other.example/movie");
            let news = host.news();
            assert!(
                matches!(&news[..], [Event::Response { .. }, Event::SessionEnded { reason: told, .. }]
                    if *told == reason),
                "{status}: {news:?}"
            );
            assert_eq!(host.client.state(session), None);
            // §17.3: a redirected session SHOULD be torn down. One the server does not know is not.
            let left = host.sent();
            if reason == SessionEnd::Redirected {
                assert_eq!(left.len(), 1);
                assert_eq!(left[0].method, "TEARDOWN");
                let aggregate = uri(SERVER);
                let expected = if state == Play { aggregate } else { track(0) };
                assert_eq!(left[0].uri, expected.as_str());
                assert_eq!(left[0].header("Session"), Some(ID));
                host.answer(left[0].cseq(), 200, "");
                assert_eq!(host.events(), [], "nobody asked for that TEARDOWN");
            } else {
                assert_eq!(left, []);
            }
        }
    }
}

/// Before there is a session, a redirected SETUP leaves the state at Init and the session usable.
#[test]
fn a_redirected_setup_in_init() {
    let mut host = Host::connected();
    let session = host.client.open(Startup::Sequential).unwrap();
    host.setup(session, 0);
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 302, "Location: rtsp://example.com/movie/elsewhere");
    let [Event::Response { answer, .. }] = &host.events()[..] else {
        panic!("one answer");
    };
    assert!(answer.is_redirect());
    assert_eq!(
        answer.location().unwrap().as_str(),
        "rtsp://example.com/movie/elsewhere"
    );
    assert_eq!(host.client.state(session), Some(Init));
    assert_eq!(host.sent(), []);
    host.setup(session, 0);
}
