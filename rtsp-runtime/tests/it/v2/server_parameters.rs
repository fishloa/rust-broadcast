//! GET_PARAMETER and SET_PARAMETER with parameters in the body (RFC 7826 §13.8, §13.9, App. F): what
//! [`Server`](rtsp_runtime::v2::Server) refuses, asks the host and writes, and the same with the client
//! of this crate at the other end.

use broadcast_core::Profile;
use rtsp_runtime::StatusCode;
use rtsp_runtime::v2::{
    AnswerError, ErrorAnswer, Event, HeaderName, ParameterAnswer, ParameterLimits, ParameterName,
    ParameterRequest, PlayErrorAnswer, RangeFormat, Rtsp2ServerTimings, ServerAnswer, ServerConfig,
    ServerError, ServerEvent, SetParameterAnswer, TextParameter, TextParameters, Ticket,
};

use super::bench::{Bench, Got, MOVIE, from_npt, limits, position, ticket, uri, whole};
use super::server_model::Pair;

const TEXT: &str = "text/parameters";

fn name(text: &str) -> ParameterName {
    text.try_into().unwrap()
}

fn value(text: &str, value: &str) -> TextParameter {
    TextParameter::new(name(text), value).unwrap()
}

fn with_body(method: &str, more: &str, body: &str) -> String {
    format!(
        "{method} {MOVIE} RTSP/2.0\r\nCSeq: 7\r\n{more}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

fn in_text(method: &str, body: &str) -> String {
    with_body(method, &format!("Content-Type: {TEXT}\r\n"), body)
}

/// The question the server has after `text`, which is the only event.
fn question(bench: &mut Bench, text: &str) -> (Ticket, ServerEvent) {
    bench.feed(1, text.as_bytes());
    let mut events = bench.events();
    assert_eq!(events.len(), 1, "{events:?}");
    let event = events.remove(0);
    (ticket(&event).expect("a question"), event)
}

fn one(bench: &mut Bench) -> Got {
    let mut got = bench.responses(1);
    assert_eq!(got.len(), 1, "{got:#?}");
    got.remove(0)
}

fn respond(bench: &mut Bench, ticket: Ticket, answer: impl Into<ServerAnswer>) -> Got {
    bench.server.respond(ticket, answer, bench.now).unwrap();
    one(bench)
}

/// What the server answers by itself, and that nobody is asked.
fn refused(bench: &mut Bench, text: &str) -> Got {
    bench.feed(1, text.as_bytes());
    let events = bench.events();
    assert!(
        matches!(&events[..], [ServerEvent::Refused { .. }]),
        "{events:?}"
    );
    one(bench)
}

/// The exchange of §13.8, here from the client to the server.
#[test]
fn values_are_asked_by_name() {
    let mut bench = Bench::connected();
    let (session, id) = bench.ready(1, 1);
    let more = format!("Session: {id}\r\nContent-Type: {TEXT}\r\n");
    let text = with_body("GET_PARAMETER", &more, "packets_received\r\njitter\r\n");
    let (ticket, event) = question(&mut bench, &text);
    let ServerEvent::GetParameter {
        session: of,
        queries,
        format,
        parameters,
        ..
    } = event
    else {
        panic!("{event:?}")
    };
    assert_eq!((of, queries), (Some(session), vec![]));
    assert_eq!(format, Some(RangeFormat::Npt));
    assert_eq!(parameters, [name("packets_received"), name("jitter")]);

    let refused = |bench: &mut Bench, answer: ServerAnswer| match bench
        .server
        .respond(ticket, answer, bench.now)
    {
        Err(ServerError::Answer(error)) => error,
        other => panic!("{other:?}"),
    };
    let told = |entries: Vec<TextParameter>| {
        ParameterAnswer::new().with_parameters(TextParameters::new(entries))
    };
    let received = value("packets_received", "10");
    let jitter = value("jitter", "0.3838");
    let without = told(vec![received.clone()]);
    let no_jitter = AnswerError::NoValue(name("jitter"));
    assert_eq!(refused(&mut bench, without.into()), no_jitter);
    let named = told(vec![received.clone(), TextParameter::query(name("jitter"))]);
    assert_eq!(refused(&mut bench, named.into()), no_jitter);
    let more = told(vec![received.clone(), jitter.clone(), value("loss", "0")]);
    let not_asked = AnswerError::NotAsked(name("loss"));
    assert_eq!(refused(&mut bench, more.into()), not_asked);
    let set = SetParameterAnswer::new();
    assert_eq!(refused(&mut bench, set.into()), AnswerError::WrongKind);

    let got = respond(&mut bench, ticket, told(vec![received, jitter]));
    assert_eq!((got.status, got.session()), (200, Some(&*id)));
    assert_eq!(got.header("Content-Type"), Some(TEXT));
    assert_eq!(got.header("Content-Length"), Some("38"));
    assert_eq!(got.body, b"packets_received: 10\r\njitter: 0.3838\r\n");
}

/// §13.8: names in the body and headers in one request, which are both answered.
#[test]
fn names_and_headers_go_together() {
    let mut bench = Bench::connected();
    let more = format!("Media-Range:\r\nContent-Type: {TEXT}\r\n");
    let text = with_body("GET_PARAMETER", &more, "volume: 9\r\n");
    let (ticket, event) = question(&mut bench, &text);
    let ServerEvent::GetParameter {
        queries,
        parameters,
        format: None,
        ..
    } = event
    else {
        panic!("{event:?}")
    };
    assert_eq!(queries, [HeaderName::MediaRange]);
    assert_eq!(
        parameters,
        [name("volume")],
        "a value in a query says nothing"
    );
    let half = ParameterAnswer::new().with_parameters(TextParameters::new([value("volume", "3")]));
    let missing = bench.server.respond(ticket, half.clone(), bench.now);
    assert!(matches!(
        missing,
        Err(ServerError::Answer(AnswerError::Missing(
            HeaderName::MediaRange
        )))
    ));
    let got = respond(&mut bench, ticket, half.with_media_range(whole()));
    assert_eq!((got.status, &*got.body), (200, &b"volume: 3\r\n"[..]));
    assert!(got.header("Media-Range").is_some());
}

/// §13.9: a success has no body, and an error "MUST contain only the parameters that have errors".
#[test]
fn all_parameters_are_set_or_none() {
    let mut bench = Bench::connected();
    let text = in_text("SET_PARAMETER", "a: 1\r\nb:\r\nc\r\n");
    let (ticket, event) = question(&mut bench, &text);
    let ServerEvent::SetParameter {
        session: None,
        parameters,
        uri,
        ..
    } = event
    else {
        panic!("{event:?}")
    };
    assert_eq!(uri.as_str(), MOVIE);
    let entries = [
        value("a", "1"),
        value("b", ""),
        TextParameter::query(name("c")),
    ];
    assert_eq!(parameters.entries(), entries);
    let got = respond(&mut bench, ticket, SetParameterAnswer::new());
    assert_eq!((got.status, &*got.body), (200, &b""[..]));
    assert_eq!(got.header("Content-Type"), None);

    let not_understood = |names: &[&str]| {
        ErrorAnswer::parameters_not_understood(names.iter().map(|n| name(n))).unwrap()
    };
    let read_only =
        |names: &[&str]| ErrorAnswer::parameters_read_only(names.iter().map(|n| name(n))).unwrap();
    for (answer, status, body) in [
        (not_understood(&["c", "a"]), 451, "c\r\na\r\n"),
        (read_only(&["b"]), 458, "b\r\n"),
        (ErrorAnswer::new(StatusCode::Forbidden).unwrap(), 403, ""),
    ] {
        let (ticket, _) = question(&mut bench, &text);
        let got = respond(&mut bench, ticket, answer);
        assert_eq!((got.status, &*got.body), (status, body.as_bytes()));
        let content_type = got.header("Content-Type");
        assert_eq!(content_type, (!body.is_empty()).then_some(TEXT));
    }

    // What says something else than which parameters are wrong is not sent.
    let (ticket, _) = question(&mut bench, &text);
    let with_text = |answer: ErrorAnswer| answer.with_body("text/plain", "because").unwrap();
    let wrong: [(ServerAnswer, AnswerError); 6] = [
        (
            not_understood(&["a", "d"]).into(),
            AnswerError::NotAsked(name("d")),
        ),
        (read_only(&["d"]).into(), AnswerError::NotAsked(name("d"))),
        (
            ErrorAnswer::new(StatusCode::ParameterNotUnderstood)
                .unwrap()
                .into(),
            AnswerError::ParameterBody,
        ),
        (
            with_text(ErrorAnswer::new(StatusCode::Forbidden).unwrap()).into(),
            AnswerError::ParameterBody,
        ),
        (
            with_text(not_understood(&["a"])).into(),
            AnswerError::ParameterBody,
        ),
        (ParameterAnswer::new().into(), AnswerError::WrongKind),
    ];
    for (answer, wanted) in wrong {
        match bench.server.respond(ticket, answer, bench.now) {
            Err(ServerError::Answer(error)) => assert_eq!(error, wanted),
            other => panic!("{wanted}: {other:?}"),
        }
    }
    assert_eq!(
        respond(&mut bench, ticket, not_understood(&["a"])).status,
        451
    );
}

/// An error about parameters answers a request about parameters.
#[test]
fn no_other_request_has_wrong_parameters() {
    let wrong = || ErrorAnswer::parameters_not_understood([name("a")]).unwrap();
    let mut bench = Bench::connected();
    let (_, id) = bench.ready(1, 1);
    let (describe, _) = question(
        &mut bench,
        &format!("DESCRIBE {MOVIE} RTSP/2.0\r\nCSeq: 1\r\n\r\n"),
    );
    let refused = bench.server.respond(describe, wrong(), bench.now);
    let not_asked = |refused: Result<(), ServerError>| match refused {
        Err(ServerError::Answer(AnswerError::NotAsked(of))) => of == name("a"),
        other => panic!("{other:?}"),
    };
    assert!(not_asked(refused));
    let fine = ErrorAnswer::new(StatusCode::NotFound).unwrap();
    respond(&mut bench, describe, fine);
    let (play, _) = question(
        &mut bench,
        &format!("PLAY {MOVIE} RTSP/2.0\r\nCSeq: 1\r\nSession: {id}\r\n\r\n"),
    );
    let refused = PlayErrorAnswer::new(wrong(), position());
    assert!(not_asked(bench.server.respond(play, refused, bench.now)));
    assert!(ErrorAnswer::parameters_not_understood([]).is_err());
    assert!(ErrorAnswer::parameters_read_only([]).is_err());
    let status = AnswerError::Status(StatusCode::ParameterIsReadOnly);
    let bare = ErrorAnswer::new(StatusCode::ParameterIsReadOnly);
    assert_eq!(bare.unwrap_err(), status);
}

/// 415 for a format or a coding nobody has (§13.8, §18.15), 400 for a body that is not what it says, 413
/// for one over the caller's limits. The refusal of a SET_PARAMETER has no text of its own.
#[test]
fn bodies_that_cannot_be_used() {
    for method in ["SET_PARAMETER", "GET_PARAMETER"] {
        let small = limits()
            .parameters
            .with_max_bytes(20)
            .with_max_parameters(2);
        let config = limits().with_parameters(small);
        let config = ServerConfig::new(config, Rtsp2ServerTimings::rfc7826()).unwrap();
        let mut bench = Bench::new(super::bench::counted(config));
        bench.accept(1);
        let (_, id) = bench.ready(1, 1);
        let session = format!("Session: {id}\r\n");
        let typed = format!("{session}Content-Type: {TEXT}\r\n");
        let of = |content_type: &str| format!("{session}Content-Type: {content_type}\r\n");
        for (more, body, status) in [
            (of("text/plain"), "a: 1\r\n", 415),
            (of("application/json"), "{}", 415),
            (session.clone(), "a: 1\r\n", 415),
            (format!("{typed}Content-Type: a/b\r\n"), "a: 1\r\n", 415),
            (
                format!("{typed}Content-Encoding: gzip\r\n"),
                "a: 1\r\n",
                415,
            ),
            (typed.clone(), "a: 1", 400),
            (typed.clone(), "a: 1\n", 400),
            (typed.clone(), "\r\n", 400),
            (typed.clone(), "a b: 1\r\n", 400),
            (typed.clone(), "a\r\nb\r\nc\r\n", 413),
            (typed.clone(), "a: 12345678901234567890\r\n", 413),
        ] {
            let got = refused(&mut bench, &with_body(method, &more, body));
            assert_eq!(got.status, status, "{method} {more} {body}");
            assert_eq!((got.session(), &*got.body), (Some(&*id), &b""[..]));
        }
        for more in [
            of("TEXT/Parameters ; charset=utf-8"),
            format!("{typed}Content-Encoding: Identity\r\n"),
        ] {
            let text = with_body(method, &more, "a: 1\r\nb: 2\r\n");
            let (ticket, _) = question(&mut bench, &text);
            let answer = ErrorAnswer::new(StatusCode::Forbidden).unwrap();
            assert_eq!(respond(&mut bench, ticket, answer).status, 403);
        }
        // No body at all is a keep-alive, whatever type it is said to have.
        bench.feed(1, with_body(method, &typed, "").as_bytes());
        assert_eq!((bench.events(), one(&mut bench).status), (vec![], 200));
    }
    let preset = ParameterLimits::for_profile(Profile::Server);
    assert_eq!((preset.max_bytes, preset.max_parameters), (64 << 10, 256));
}

/// A `Range` that is asked for beside a parameter has the format of the request.
#[test]
fn a_position_beside_parameters_is_checked() {
    let mut bench = Bench::connected();
    let (_, id) = bench.ready(1, 1);
    let more = format!("Session: {id}\r\nRange: npt\r\nContent-Type: {TEXT}\r\n");
    let (ticket, _) = question(&mut bench, &with_body("GET_PARAMETER", &more, "a\r\n"));
    let values = TextParameters::new([value("a", "1")]);
    let answer = ParameterAnswer::new()
        .with_parameters(values)
        .with_range(from_npt(3))
        .unwrap();
    let got = respond(&mut bench, ticket, answer);
    assert_eq!(got.header("Range"), Some("npt=3-"));
    assert_eq!(got.body, b"a: 1\r\n");
}

/// Both engines: the request the client builds is the one the server reads, and back.
#[test]
fn the_client_and_the_server_understand_each_other() {
    let mut pair = super::server_model::Pair::new(super::bench::config());
    let now = pair.bench.now;
    let uri = super::bench::uri(MOVIE);
    let limits = ParameterLimits::for_profile(Profile::Device);
    let get = ParameterRequest::new().with_names([name("volume")]);
    let set = |parameter: &str| {
        ParameterRequest::new().with_parameters(&TextParameters::new([value(parameter, "3")]))
    };
    pair.client.get_parameter(None, &uri, get, now).unwrap();
    for parameter in ["volume", "length", "colour"] {
        let request = set(parameter);
        pair.client.set_parameter(None, &uri, request, now).unwrap();
    }
    pair.settle();
    let answers: Vec<_> = pair
        .events
        .iter()
        .map(|event| match event {
            rtsp_runtime::v2::Event::Response { answer, .. } => {
                let parameters = answer.parameters(&limits).map(|parameters| {
                    let (parameters, reports) = parameters.unwrap().into_parts();
                    assert_eq!(reports, []);
                    parameters.to_string()
                });
                (answer.status().code(), parameters)
            }
            other => panic!("{other:?}"),
        })
        .collect();
    let told = |text: &str| Some(text.to_owned());
    let wanted = [
        (200, told("volume: 3\r\n")),
        (200, None),
        (458, told("length\r\n")),
        (451, told("colour\r\n")),
    ];
    assert_eq!(answers, wanted);
}

/// What a parameter is worth may be a secret, and so may any body.
#[test]
fn no_debug_output_has_a_value_or_a_body() {
    const SECRET: &str = "hunter2";
    let known = || value("password", SECRET);
    let mut bench = Bench::connected();
    bench.feed(
        1,
        in_text("SET_PARAMETER", "password: hunter2\r\n").as_bytes(),
    );
    let events = bench.events();
    assert!(
        matches!(&events[..], [ServerEvent::SetParameter { parameters, .. }]
        if parameters.get("password") == Some(SECRET))
    );
    let mut printed = format!("{events:?} {:?}", bench.server);
    let parameters = || TextParameters::new([known()]);
    let body = "the password is hunter2";
    printed.push_str(&format!(
        "{:?} {:?} {:?} {:?} {:?} {:?}",
        parameters(),
        ParameterAnswer::new().with_parameters(parameters()),
        ErrorAnswer::new(StatusCode::Forbidden)
            .unwrap()
            .with_body("text/plain", body),
        rtsp_runtime::v2::DescribeAnswer::new("text/plain", body),
        ParameterRequest::new().with_parameters(&parameters()),
        ParameterRequest::new().with_body("text/plain", body),
    ));
    let mut pair = Pair::new(super::bench::config());
    let now = pair.bench.now;
    let asked = ParameterRequest::new().with_names([name("volume")]);
    pair.client
        .get_parameter(None, &uri(MOVIE), asked, now)
        .unwrap();
    pair.flow(usize::MAX);
    let question = pair.open.pop().unwrap();
    let answer =
        ParameterAnswer::new().with_parameters(TextParameters::new([value("volume", SECRET)]));
    pair.bench
        .server
        .respond(ticket(&question).unwrap(), answer, now)
        .unwrap();
    pair.flow(usize::MAX);
    let is_answer = |event: &Event| {
        matches!(event, Event::Response { answer, .. }
        if answer.body() == b"volume: hunter2\r\n")
    };
    assert!(pair.events.iter().any(is_answer), "{:?}", pair.events);
    printed.push_str(&format!("{:?} {:?}", pair.events, pair.client));
    assert!(!printed.contains(SECRET), "{printed}");
}
