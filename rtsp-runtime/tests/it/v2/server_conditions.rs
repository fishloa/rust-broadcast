//! Conditional requests (RFC 7826 §4.6, §16.1.3, §16.1.4, §17.3.5, §17.4.11, §18.24 to §18.27, §18.31):
//! what [`Server`](rtsp_runtime::v2::Server) makes of the answer of its host, and what the client of this
//! crate sends and reads.

use rtsp_runtime::StatusCode;
use rtsp_runtime::v2::{
    ClientError, Conditions, Date, DescribeAnswer, DescribeRequest, ErrorAnswer, Event, IfMatch,
    IfNoneMatch, MessageTag, ParameterAnswer, ParameterName, ServerAnswer, ServerEvent,
    SessionState, SetupRequest, TextParameter, TextParameters, Validators,
};

use super::bench::{Bench, Got, MOVIE, set_up, ticket, track, uri};
use super::server_model::Pair;

const NOON: &str = "2026-12-24T12:00:00Z";
const BEFORE: &str = "Thu, 24 Dec 2026 10:59:59 +0000";
const CHANGED: &str = "Thu, 24 Dec 2026 11:00:00 +0000";
const AFTER: &str = "Thu, 24 Dec 2026 11:00:01 +0000";
const TCP: &str = "RTP/AVP/TCP;unicast;interleaved=0-1";

fn tag(text: &str) -> MessageTag {
    MessageTag::new(text).unwrap()
}

fn date(text: &str) -> Date {
    Date::new(text.parse().unwrap()).unwrap()
}

fn version(tag: MessageTag) -> Validators {
    Validators::new()
        .with_tag(tag)
        .with_last_modified(date("2026-12-24T11:00:00Z"))
}

fn with_clock() -> Bench {
    let mut bench = Bench::connected();
    let now = bench.now;
    bench.server.set_wall_clock(NOON.parse().unwrap(), now);
    bench
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum What {
    Describe,
    Setup,
    Parameter,
}

fn conditions(event: &ServerEvent) -> &Conditions {
    match event {
        ServerEvent::Describe { conditions, .. }
        | ServerEvent::Setup { conditions, .. }
        | ServerEvent::GetParameter { conditions, .. } => conditions,
        other => panic!("{other:?}"),
    }
}

fn volume() -> TextParameters {
    let name = ParameterName::try_from("volume").unwrap();
    TextParameters::new([TextParameter::new(name, "7").unwrap()])
}

fn answer(event: &ServerEvent, version: &Validators) -> ServerAnswer {
    match event {
        ServerEvent::Describe { .. } => DescribeAnswer::new("application/sdp", "v=0\r\n")
            .unwrap()
            .with_validators(version.clone())
            .into(),
        ServerEvent::Setup { offers, .. } => {
            set_up(&offers[0]).with_validators(version.clone()).into()
        }
        ServerEvent::GetParameter { .. } => ParameterAnswer::new()
            .with_parameters(volume())
            .with_validators(version.clone())
            .into(),
        other => panic!("{other:?}"),
    }
}

/// Sends the request with `more` headers and answers it with `version`.
fn exchange(
    bench: &mut Bench,
    what: What,
    more: &str,
    version: &Validators,
) -> (Got, Vec<ServerEvent>) {
    let more = more.replace('\n', "\r\n");
    let text = match what {
        What::Describe => format!("DESCRIBE {MOVIE} RTSP/2.0\r\nCSeq: 4\r\n{more}\r\n"),
        What::Setup => format!(
            "SETUP {} RTSP/2.0\r\nCSeq: 4\r\nTransport: {TCP}\r\nAccept-Ranges: npt\r\n{more}\r\n",
            track(1)
        ),
        What::Parameter => format!(
            "GET_PARAMETER {MOVIE} RTSP/2.0\r\nCSeq: 4\r\nContent-Type: text/parameters\r\n\
             Content-Length: 8\r\n{more}\r\nvolume\r\n"
        ),
    };
    bench.feed(1, text.as_bytes());
    let mut events = bench.events();
    if let Some(at) = events.iter().position(|event| ticket(event).is_some()) {
        let question = events.remove(at);
        let expected = conditions(&question).unmet(version);
        let answer = answer(&question, version);
        let now = bench.now;
        bench
            .server
            .respond(ticket(&question).unwrap(), answer, now)
            .unwrap();
        let mut got = bench.responses(1);
        assert_eq!(got.len(), 1);
        assert_eq!(
            got[0].status,
            expected.map_or(200, StatusCode::code),
            "{more}"
        );
        events.extend(bench.events());
        return (got.remove(0), events);
    }
    let mut got = bench.responses(1);
    assert_eq!(got.len(), 1);
    (got.remove(0), events)
}

/// Every condition, with what a DESCRIBE, a SETUP and a GET_PARAMETER get for it while the version is
/// `"now"`, changed at eleven.
#[test]
fn the_engine_decides_what_the_conditions_are_worth() {
    let since = |time: &str| format!("If-Modified-Since: {time}\n");
    let rows: Vec<(String, [u16; 3])> = vec![
        (String::new(), [200, 200, 200]),
        // §18.24, for SETUP only.
        ("If-Match: \"now\"\n".into(), [200, 200, 200]),
        ("If-Match: \"old\", \"now\"\n".into(), [200, 200, 200]),
        (
            "If-Match: \"old\"\nIf-Match: \"now\"\n".into(),
            [200, 200, 200],
        ),
        ("If-Match: *\n".into(), [200, 200, 200]),
        ("If-Match: \"old\"\n".into(), [200, 412, 200]),
        ("If-Match: \"NOW\"\n".into(), [200, 412, 200]),
        ("If-Match: W/\"now\"\n".into(), [200, 412, 200]),
        // §18.26. Weak tags match in a DESCRIBE only (§16.1.3).
        ("If-None-Match: \"now\"\n".into(), [304, 412, 412]),
        ("If-None-Match: \"a,b\", \"now\"\n".into(), [304, 412, 412]),
        ("If-None-Match: *\n".into(), [304, 412, 412]),
        ("If-None-Match: W/\"now\"\n".into(), [304, 200, 200]),
        ("If-None-Match: \"old\"\n".into(), [200, 200, 200]),
        // §18.25, for DESCRIBE and SETUP. A GET_PARAMETER is not refused for a date alone.
        (since(CHANGED), [304, 304, 200]),
        (since(AFTER), [304, 304, 200]),
        (since(BEFORE), [200, 200, 200]),
        // Both (§16.1.4, §18.26): the dates count only when a tag matches, and against the 304.
        (
            "If-None-Match: \"now\"\n".to_owned() + &since(AFTER),
            [304, 412, 412],
        ),
        (
            "If-None-Match: \"now\"\n".to_owned() + &since(BEFORE),
            [200, 200, 200],
        ),
        (
            "If-None-Match: \"old\"\n".to_owned() + &since(AFTER),
            [200, 200, 200],
        ),
        (
            "If-Match: \"now\"\n".to_owned() + &since(AFTER),
            [304, 304, 200],
        ),
        (
            "If-Match: \"old\"\n".to_owned() + &since(AFTER),
            [304, 412, 200],
        ),
        // §18.26: "MUST be considered an illegal request".
        (
            "If-Match: \"now\"\nIf-None-Match: \"old\"\n".into(),
            [400, 400, 400],
        ),
        ("If-Match: now\n".into(), [400, 400, 400]),
        ("If-None-Match: \"now\n".into(), [400, 400, 400]),
        ("If-Modified-Since: yesterday\n".into(), [400, 400, 400]),
    ];
    for (headers, statuses) in rows {
        for (what, status) in [What::Describe, What::Setup, What::Parameter]
            .into_iter()
            .zip(statuses)
        {
            let mut bench = with_clock();
            let (got, events) = exchange(&mut bench, what, &headers, &version(tag("now")));
            assert_eq!(got.status, status, "{what:?} {headers}");
            let sessions = bench.server.sessions().count();
            assert_eq!(
                sessions,
                usize::from(what == What::Setup && status == 200),
                "{headers}"
            );
            if status == 400 {
                assert!(
                    matches!(&events[..], [ServerEvent::Refused { .. }]),
                    "{events:?}"
                );
                continue;
            }
            // §17.3.5: `Date`, and the tag as in a 200.
            assert_eq!(got.header("MTag"), Some("\"now\""));
            assert_eq!(got.header("Last-Modified"), Some(CHANGED));
            assert_eq!(got.header("Date"), Some("Thu, 24 Dec 2026 12:00:00 +0000"));
            assert_eq!(got.body.is_empty(), status != 200 || what == What::Setup);
            assert_eq!(
                got.header("Transport").is_some(),
                what == What::Setup && status == 200
            );
            // The host undoes a stream that is not to be.
            let is_undone = matches!(&events[..], [ServerEvent::Cancelled(_)]);
            assert_eq!(
                is_undone,
                what == What::Setup && status != 200,
                "{events:?}"
            );
        }
    }
}

/// A resource without a tag or a date is none that the client could name, but it is there.
#[test]
fn an_unknown_version_matches_nothing_but_any() {
    let rows = [
        ("If-Match: \"now\"\n", [200, 412]),
        ("If-Match: *\n", [200, 200]),
        ("If-None-Match: \"now\"\n", [200, 200]),
        ("If-None-Match: *\n", [304, 412]),
        (
            "If-None-Match: *\nIf-Modified-Since: Thu, 24 Dec 2026 11:00:00 +0000\n",
            [200, 200],
        ),
        (
            "If-Modified-Since: Thu, 24 Dec 2026 11:00:00 +0000\n",
            [200, 200],
        ),
    ];
    for (headers, statuses) in rows {
        for (what, status) in [What::Describe, What::Setup].into_iter().zip(statuses) {
            let mut bench = with_clock();
            let (got, _) = exchange(&mut bench, what, headers, &Validators::new());
            assert_eq!(got.status, status, "{what:?} {headers}");
            assert_eq!(
                (got.header("MTag"), got.header("Last-Modified")),
                (None, None)
            );
        }
    }
    let mut bench = with_clock();
    let weak = version(tag("now").into_weak());
    let (got, _) = exchange(
        &mut bench,
        What::Describe,
        "If-None-Match: \"now\"\n",
        &weak,
    );
    assert_eq!((got.status, got.header("MTag")), (304, Some("W/\"now\"")));
    let (got, _) = exchange(&mut bench, What::Setup, "If-Match: \"now\"\n", &weak);
    assert_eq!(got.status, 412, "§16.1.3: neither may be weak");
}

/// §18.26: a condition does not change an answer that is no success.
#[test]
fn an_error_stays_what_it_is() {
    let mut bench = with_clock();
    bench.send(
        1,
        &format!("DESCRIBE {MOVIE} RTSP/2.0\nCSeq: 4\nIf-None-Match: *\n"),
    );
    let question = ticket(&bench.events()[0]).unwrap();
    let gone = ErrorAnswer::new(StatusCode::NotFound).unwrap();
    let now = bench.now;
    bench.server.respond(question, gone, now).unwrap();
    assert_eq!(bench.responses(1)[0].status, 404);
}

/// §18.27: "MUST NOT send a Last-Modified date that is later than the server's time of message
/// origination".
#[test]
fn a_change_in_the_future_was_now() {
    let later = Validators::new().with_last_modified(date("2026-12-24T12:00:01Z"));
    let mut bench = with_clock();
    let (got, _) = exchange(&mut bench, What::Describe, "", &later);
    assert_eq!(got.header("Last-Modified"), got.header("Date"));
    assert!(got.header("Date").is_some());
    // Without a clock nobody knows.
    let mut bench = Bench::connected();
    let (got, _) = exchange(&mut bench, What::Describe, "", &later);
    assert_eq!(
        (got.header("Last-Modified"), got.header("Date")),
        (None, None)
    );
}

/// A stream that is not added leaves its session as it is, and the channels free.
#[test]
fn a_session_stays_as_it_was_without_the_stream() {
    let mut bench = with_clock();
    let (session, id) = bench.ready(1, 1);
    let more = format!("Session: {id}\nIf-Match: \"old\"\n");
    let text = |more: &str| {
        let url = track(2);
        format!(
            "SETUP {url} RTSP/2.0\nCSeq: 4\nTransport: RTP/AVP/TCP;unicast;interleaved=2-3\nAccept-Ranges: npt\n{more}"
        )
    };
    for (more, status) in [(more, 412), (format!("Session: {id}\n"), 200)] {
        bench.send(1, &text(&more));
        let question = bench.events().remove(0);
        let answer = answer(&question, &version(tag("now")));
        let now = bench.now;
        bench
            .server
            .respond(ticket(&question).unwrap(), answer, now)
            .unwrap();
        let got = bench.responses(1).remove(0);
        assert_eq!((got.status, got.session()), (status, Some(&*id)));
        assert_eq!(bench.server.state(session), Some(SessionState::Ready));
        let streams = bench.server.streams(session).len();
        assert_eq!(streams, if status == 200 { 2 } else { 1 });
        assert_eq!(bench.events().len(), usize::from(status != 200));
    }
}

/// The engines of this crate with each other: the client asks for what it has, and gets it as typed.
#[test]
fn the_client_sends_and_reads_them() {
    let mut pair = Pair::new(super::bench::config());
    let now = pair.bench.now;
    pair.bench.server.set_wall_clock(NOON.parse().unwrap(), now);
    let mut describe = |request: DescribeRequest| {
        pair.client.describe(&uri(MOVIE), request, now).unwrap();
        pair.flow(usize::MAX);
        let question = pair.open.pop().unwrap();
        let answer = answer(&question, &version(tag("a \"quoted\" one")));
        pair.bench
            .server
            .respond(ticket(&question).unwrap(), answer, now)
            .unwrap();
        pair.flow(usize::MAX);
        let mut events = pair.events.drain(..);
        let answer = events.find_map(|event| match event {
            Event::Response { answer, .. } => Some(answer),
            _ => None,
        });
        answer.unwrap()
    };
    let first = describe(DescribeRequest::new());
    assert_eq!(first.status(), StatusCode::Ok);
    let known = first.mtag().unwrap().clone();
    assert_eq!(known.opaque(), "a \"quoted\" one");
    let known = IfNoneMatch::new([known]).unwrap();
    let again = describe(DescribeRequest::new().with_if_none_match(known));
    assert_eq!(
        (again.status(), again.body()),
        (StatusCode::NotModified, &b""[..])
    );
    assert!(!again.is_redirect());
    assert_eq!(again.mtag(), first.mtag());
    let since = first.last_modified().unwrap();
    let again = describe(DescribeRequest::new().with_if_modified_since(since));
    assert_eq!(
        (again.status(), again.last_modified()),
        (StatusCode::NotModified, Some(since))
    );
}

/// §16.1.3: "Clients MUST NOT use weak validators in other forms of requests" than DESCRIBE. §18.26: not
/// both headers.
#[test]
fn a_setup_has_one_condition_on_tags_and_a_strong_one() {
    let offer = rtsp_runtime::v2::TransportSpec::interleaved(
        rtsp_runtime::v2::RtpProfile::Avp,
        rtsp_runtime::v2::InterleavedChannels::new(0, 1).unwrap(),
    );
    let offer = rtsp_runtime::v2::TransportOffer::new([offer]).unwrap();
    let request = || SetupRequest::new(offer.clone(), super::bench::npt());
    let weak = || tag("x").into_weak();
    let refused = [
        request().with_if_match(IfMatch::new([tag("y"), weak()]).unwrap()),
        request().with_if_none_match(IfNoneMatch::new([weak()]).unwrap()),
    ];
    assert!(
        refused
            .iter()
            .all(|refused| matches!(refused, Err(ClientError::Header(_))))
    );
    let mut pair = Pair::new(super::bench::config());
    let now = pair.bench.now;
    let both = request()
        .with_if_none_match(IfNoneMatch::any())
        .unwrap()
        .with_if_match(IfMatch::new([tag("y")]).unwrap())
        .unwrap()
        .with_if_modified_since(date(NOON));
    let session = pair
        .client
        .open(rtsp_runtime::v2::Startup::Pipelined)
        .unwrap();
    pair.client
        .setup(session, &uri(&track(1)), both, now)
        .unwrap();
    pair.flow(usize::MAX);
    let question = pair.open.pop().unwrap();
    let conditions = conditions(&question);
    assert_eq!(
        conditions.if_match(),
        Some(&IfMatch::new([tag("y")]).unwrap())
    );
    assert_eq!(conditions.if_none_match(), None);
    assert_eq!(conditions.if_modified_since().unwrap().date(), date(NOON));
}
