//! What a request has to look like, and what each response has: RFC 7826 §4, §5, §7, §11, §13, §17,
//! §18 and App. H.

use core::time::Duration;

use rtsp_runtime::v2::{
    AcceptRanges, AnswerError, ConnectionEnd, ContentModification, DeltaSeconds, DescribeAnswer,
    ErrorAnswer, FeatureTag, HeaderFault, HeaderName, Interval, MediaExtent, MediaProperties,
    MediaRange, NptTime, OptionsAnswer, ParameterAnswer, PauseAnswer, PlayAnswer, PlayErrorAnswer,
    Position, RandomAccess, RangeFormat, RedirectAnswer, Redirection, Retention, RtpInfo,
    Rtsp2ServerTimings, Scale, SeekStyle, ServerAnswer, ServerConfig, ServerError, ServerEvent,
    SetupAnswer, Speed, SsrcInfo, StreamInfo, Supported, TimeRange, Unsupported,
};
use rtsp_runtime::{Method, StatusCode};

use super::bench::{
    Bench, Got, MOVIE, config, conn, from_npt, limits, npt, play, position, rtp_info, set_up,
    setup, stored, ticket, track, uri, whole,
};

const TCP: &str = "RTP/AVP/TCP;unicast;interleaved=0-1";
const ALL_METHODS: &str =
    "DESCRIBE, GET_PARAMETER, OPTIONS, PAUSE, PLAY, SET_PARAMETER, SETUP, TEARDOWN";

fn one(got: Vec<Got>) -> Got {
    assert_eq!(got.len(), 1, "{got:#?}");
    got.into_iter().next().unwrap()
}

fn sent(text: &str) -> (Bench, Got) {
    let mut bench = Bench::connected();
    let got = bench.ask(1, text);
    (bench, got)
}

/// The end of the connection that comes with a message whose end is in doubt.
fn ends_unreadable(bench: &mut Bench) -> bool {
    bench.responses(1);
    let events = bench.events();
    let ended = bench.seen.iter().chain(&events).any(|event| {
        matches!(
            event,
            ServerEvent::Disconnected {
                reason: ConnectionEnd::Unreadable,
                ..
            }
        )
    });
    assert_eq!(ended, bench.closed.contains(&conn(1)));
    ended
}

// --- Versions ---------------------------------------------------------------

#[test]
fn another_version_is_505_and_the_connection_goes_on() {
    for (version, answered_in) in [
        ("RTSP/1.0", rtsp_types::Version::V1_0),
        ("RTSP/1.7", rtsp_types::Version::V1_0),
        ("RTSP/3.0", rtsp_types::Version::V2_0),
        ("RTSP/12.3", rtsp_types::Version::V2_0),
    ] {
        let mut bench = Bench::connected();
        let body = "\nContent-Length: 4\n\nabcd";
        bench.feed(
            1,
            format!("DESCRIBE {MOVIE} {version}\nCSeq: 7{body}OPTIONS * RTSP/2.0\nCSeq: 8\n\n")
                .replace('\n', "\r\n")
                .as_bytes(),
        );
        let got = bench.responses(1);
        // App. H: "MUST NOT respond to an RTSP 1.0 request with an RTSP 2.0 response".
        assert_eq!((got[0].status, got[0].version), (505, answered_in));
        assert_eq!(got[0].cseq(), 7);
        // §17.5.6: "SHOULD contain a message body describing why".
        assert!(String::from_utf8_lossy(&got[0].body).contains("RTSP/2.0"));
        assert_eq!((got[1].status, got[1].cseq()), (200, 8));
        assert!(bench.closed.is_empty());
        assert_eq!(bench.server.sessions().count(), 0);
    }
}

/// §4.1: a higher minor number is the same protocol, and leading zeros are ignored.
#[test]
fn a_version_of_the_same_major_number_is_served() {
    for version in ["RTSP/2.0", "RTSP/2.13", "RTSP/02.00", "rtsp/2.0"] {
        let (_, got) = sent(&format!("OPTIONS * {version}\nCSeq: 1"));
        assert_eq!(
            (got.status, got.version),
            (200, rtsp_types::Version::V2_0),
            "{version}"
        );
    }
}

// --- What cannot be read ----------------------------------------------------

/// Two readers of these bytes could find different messages in them, so nothing after them is read.
#[test]
fn a_message_whose_end_is_in_doubt_is_the_last() {
    const INNER: &str = "OPTIONS * RTSP/2.0\r\nCSeq: 99\r\n\r\n";
    let long = INNER.len();
    let cases = [
        format!(
            "SET_PARAMETER {MOVIE} RTSP/2.0\r\nCSeq: 1\r\nContent-Length: 0\r\nContent-Length: {long}\r\n\r\n"
        ),
        format!(
            "SET_PARAMETER {MOVIE} RTSP/2.0\r\nCSeq: 1\r\nContent-Length: {long}\r\ncontent-length: {long}\r\n\r\n"
        ),
        format!("SET_PARAMETER {MOVIE} RTSP/2.0\r\nCSeq: 1\r\nContent-Length: +{long}\r\n\r\n"),
        format!(
            "SET_PARAMETER {MOVIE} RTSP/2.0\r\nCSeq: 1\r\nContent-Length: {long}, {long}\r\n\r\n"
        ),
        format!("SET_PARAMETER {MOVIE} RTSP/2.0\r\nCSeq: 1\r\nContent-Length: 0x{long}\r\n\r\n"),
        format!("SET_PARAMETER {MOVIE} RTSP/2.0\r\nCSeq: 1\r\nContent-Length: -1\r\n\r\n"),
        format!("SET_PARAMETER {MOVIE} RTSP/2.0\r\nCSeq: 1\r\nContent-Length:\r\n\r\n"),
        format!("SET_PARAMETER {MOVIE} RTSP/2.0\r\nCSeq: 1\r\nContent-Length: 1 0\r\n\r\n"),
        // Line ends that some take for one and some do not, §5.
        format!(
            "SET_PARAMETER {MOVIE} RTSP/2.0\r\nCSeq: 1\r\nX: a\nContent-Length: {long}\r\n\r\n"
        ),
        format!(
            "SET_PARAMETER {MOVIE} RTSP/2.0\r\nCSeq: 1\r\nX: a\rContent-Length: {long}\r\n\r\n"
        ),
        format!("SET_PARAMETER {MOVIE} RTSP/2.0\r\nCSeq: 1\r\nX: a\n\r\n"),
        format!("SET_PARAMETER {MOVIE} RTSP/2.0\nCSeq: 1\n\n"),
        // Lines that are no header to one reader and one to another.
        format!("SET_PARAMETER {MOVIE} RTSP/2.0\r\n Content-Length: {long}\r\nCSeq: 1\r\n\r\n"),
        format!("SET_PARAMETER {MOVIE} RTSP/2.0\r\nCSeq: 1\r\nContent-Length {long}\r\n\r\n"),
        format!("SET_PARAMETER {MOVIE} RTSP/2.0\r\nCSeq: 1\r\nContent-Length\x0b: {long}\r\n\r\n"),
        format!("SET_PARAMETER {MOVIE} RTSP/2.0\r\nCSeq: 1\r\nContent Length: {long}\r\n\r\n"),
        format!("SET_PARAMETER {MOVIE} RTSP/2.0\r\nCSeq: 1\r\n: {long}\r\n\r\n"),
        "GET / HTTP/1.1\r\nHost: example.com\r\n\r\n".to_owned(),
        "\x16\x03\x01\r\n\r\n".to_owned(),
    ];
    for head in cases {
        let mut bench = Bench::connected();
        bench.feed(1, (head.clone() + INNER).as_bytes());
        let got = bench.responses(1);
        assert_eq!(got.len(), 1, "{head:?}: {got:#?}");
        assert_eq!(got[0].status, 400, "{head:?}");
        assert_eq!(got[0].header("Connection"), Some("close"), "{head:?}");
        assert!(ends_unreadable(&mut bench), "{head:?}");
    }
}

/// §5.1: any number of empty lines before a request, and between two.
#[test]
fn empty_lines_between_messages_are_ignored() {
    let mut bench = Bench::connected();
    let options = "OPTIONS * RTSP/2.0\r\nCSeq: 1\r\n\r\n";
    bench.feed(
        1,
        format!("\r\n\r\n\r\n{options}\r\n{options}\r\n").as_bytes(),
    );
    assert_eq!(bench.responses(1).len(), 2);
}

/// §20.1 allows white space before the colon and a value on several lines.
#[test]
fn a_header_may_be_folded_and_have_space_before_its_colon() {
    let text = "SET_PARAMETER rtsp://example.com/movie RTSP/2.0\r\nCSeq :\r\n  12\r\n\
        content-length\t:\r\n\t 3\r\n\r\nabcOPTIONS * RTSP/2.0\r\nCSeq: 13\r\n\r\n";
    let mut bench = Bench::connected();
    bench.feed(1, text.as_bytes());
    let got: Vec<_> = bench.responses(1).iter().map(Got::cseq).collect();
    assert_eq!(got, [12, 13]);
}

#[test]
fn a_request_that_is_wrong_and_whole_does_not_end_the_connection() {
    for (text, status, cseq) in [
        // §17.4.1: no CSeq in the response if there is none in the request.
        ("OPTIONS * RTSP/2.0\nX: 1", 400, None),
        ("OPTIONS * RTSP/2.0\nCSeq: x", 400, None),
        ("OPTIONS * RTSP/2.0\nCSeq: 1234567890", 400, None),
        ("OPTIONS * RTSP/2.0\nCSeq: 1\nCSeq: 2", 400, None),
        ("OPTIONS * RTSP/2.0\nCSeq: 1\nConnection: ;", 400, Some(1)),
        ("OPTIONS  * RTSP/2.0\nCSeq: 1", 400, Some(1)),
        ("OPTIONS\t*\tRTSP/2.0\nCSeq: 1", 400, Some(1)),
        ("OPT;IONS * RTSP/2.0\nCSeq: 1", 400, Some(1)),
        (
            "DESCRIBE rtsp://example.com/mo\tvie RTSP/2.0\nCSeq: 1",
            400,
            Some(1),
        ),
        (
            "DESCRIBE rtsp://example.com/mo\x01vie RTSP/2.0\nCSeq: 1",
            400,
            Some(1),
        ),
        ("OPTIONS rtsp://[::1 RTSP/2.0\nCSeq: 1", 400, Some(1)),
        ("OPTIONS /movie RTSP/2.0\nCSeq: 1", 400, Some(1)),
        (
            "OPTIONS http://example.com/movie RTSP/2.0\nCSeq: 1",
            400,
            Some(1),
        ),
        ("OPTIONS rtsp:/movie RTSP/2.0\nCSeq: 1", 400, Some(1)),
        // §7.1: `*` only where the method does not need a resource.
        ("DESCRIBE * RTSP/2.0\nCSeq: 1", 400, Some(1)),
        ("SETUP * RTSP/2.0\nCSeq: 1", 400, Some(1)),
        ("SET_PARAMETER * RTSP/2.0\nCSeq: 1", 400, Some(1)),
        // §4.2.
        (
            "OPTIONS rtspu://example.com/movie RTSP/2.0\nCSeq: 1",
            501,
            Some(1),
        ),
        (
            "SETUP rtsp://example.com/movie/track0 RTSP/2.0\nCSeq: 1\nAccept-Ranges: npt",
            400,
            Some(1),
        ),
        (
            "SETUP rtsp://example.com/movie/track0 RTSP/2.0\nCSeq: 1\nTransport: RTP/AVP/TCP;unicast;interleaved=0-1",
            400,
            Some(1),
        ),
        (
            "SETUP rtsp://example.com/movie/track0 RTSP/2.0\nCSeq: 1\nAccept-Ranges: npt\nTransport: RTP/AVP/TCP;unicast;interleaved=\"0",
            400,
            Some(1),
        ),
    ] {
        let (mut bench, got) = sent(text);
        assert_eq!(got.status, status, "{text}: {got:#?}");
        let named = got.header("CSeq").map(|cseq| cseq.parse().unwrap());
        assert_eq!(named, cseq, "{text}");
        assert_eq!(got.header("Connection"), None, "{text}");
        assert!(!ends_unreadable(&mut bench), "{text}");
        assert!(
            matches!(&bench.seen[..], [ServerEvent::Refused { status: told, .. }] if told.code() == status),
            "{text}: {:?}",
            bench.seen
        );
        assert_eq!(bench.ask(1, "OPTIONS * RTSP/2.0\nCSeq: 5").status, 200);
    }
}

#[test]
fn a_method_of_another_time_is_501_with_public() {
    // RTSP 1.0's, the server's own, and one nobody knows. §13: names are case-sensitive.
    for method in [
        "ANNOUNCE",
        "RECORD",
        "PLAY_NOTIFY",
        "REDIRECT",
        "X-FLY",
        "options",
    ] {
        let (_, got) = sent(&format!("{method} {MOVIE} RTSP/2.0\nCSeq: 1"));
        assert_eq!(got.status, 501, "{method}");
        assert_eq!(got.header("Public"), Some(ALL_METHODS), "{method}");
    }
}

#[test]
fn a_header_that_may_be_there_once_is_refused_twice() {
    let mut bench = Bench::connected();
    let (_, id) = bench.ready(1, 1);
    let base = format!("PLAY {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}\n");
    for (header, status) in [
        ("Range: npt=1-\nRange: npt=2-", 400),
        ("Scale: 1\nScale: 2", 400),
        ("Seek-Style: RAP\nSeek-Style: Next", 400),
        // §17.4.18: an identifier that is not one of the server's.
        (&*format!("Session: {id}"), 454),
        // Lists are joined, §5.2.
        ("Require: play.a\nRequire: play.b", 551),
        ("X: 1\nX: 2", 200),
    ] {
        let got = bench.ask(1, &format!("{base}{header}\n"));
        assert_eq!(got.status, status, "{header}");
        if status == 551 {
            assert_eq!(got.header("Unsupported"), Some("play.a, play.b"));
        }
    }
}

// --- What every response has ------------------------------------------------

/// §18.45: "this URI MUST be the same as used in the SETUP request for this media stream", relative to the
/// request URI or not, and "if the server is in another state, no values are included".
#[test]
fn an_rtp_info_is_about_the_streams_of_the_session() {
    let mut bench = Bench::connected();
    let (_, id) = bench.ready(1, 2);
    let info = |url: &str| {
        let source = SsrcInfo::new(1, 2, 3);
        RtpInfo::new([StreamInfo::from_reference(url, source).unwrap()])
    };
    let of = |method: &str, more: &str| {
        format!("{method} {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}\n{more}")
    };
    let query = of("GET_PARAMETER", "Range: npt\nRTP-Info:\n");
    let told = |info| {
        let answer = ParameterAnswer::new().with_range(from_npt(7)).unwrap();
        answer.with_rtp_info(info)
    };
    let refused = |bench: &mut Bench, text: &str, wrong: Vec<ServerAnswer>, right: ServerAnswer| {
        bench.send(1, text);
        let request = ticket(&bench.events()[0]).unwrap();
        for wrong in wrong {
            let refused = bench.server.respond(request, wrong, bench.now);
            assert!(
                matches!(refused, Err(ServerError::Answer(AnswerError::RtpInfo(_)))),
                "{refused:?}"
            );
        }
        bench.server.respond(request, right, bench.now).unwrap();
        let got = one(bench.responses(1));
        assert_eq!(got.status, 200);
        got.header("RTP-Info").map(str::to_owned)
    };
    // In Ready.
    let ready = refused(
        &mut bench,
        &query,
        vec![told(info(&track(0))).into()],
        told(RtpInfo::query()).into(),
    );
    assert_eq!(ready.as_deref(), Some(""));
    let foreign = [
        "rtsp://elsewhere.example.com/movie/track0",
        "track7",
        "/track0",
        "",
    ];
    let foreign = || foreign.map(info).into_iter();
    let plays = refused(
        &mut bench,
        &of("PLAY", ""),
        foreign()
            .map(|info| play().with_rtp_info(info).into())
            .collect(),
        play().with_rtp_info(info("track1")).into(),
    );
    assert!(plays.unwrap().starts_with("url=\"track1\""));
    let playing = refused(
        &mut bench,
        &query,
        foreign().map(|info| told(info).into()).collect(),
        told(info(&track(0))).into(),
    );
    assert!(playing.is_some());
    // Without a session there is nothing to compare it with.
    let nobody = query.replace(&format!("Session: {id}\n"), "");
    refused(&mut bench, &nobody, vec![], told(info("track7")).into());
}

#[test]
fn the_common_headers() {
    let supported = Supported::new([FeatureTag::PlayScale]).unwrap();
    let config = config().with_supported(supported);
    let mut bench = Bench::new(config.with_server_header("Pattern/2").unwrap());
    bench.accept(1);
    // §18.21: no Date without a clock.
    let got = bench.ask(1, "OPTIONS * RTSP/2.0\nCSeq: 1");
    let names: Vec<_> = got.headers.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["CSeq", "Public", "Server"]);
    assert_eq!(got.header("Server"), Some("Pattern/2"));

    let noon = "2026-12-24T12:00:00Z".parse().unwrap();
    bench.server.set_wall_clock(noon, bench.now);
    bench.wait(Duration::from_secs(5));
    let more = "Timestamp:  17.25 \nSupported: a.b\nProxy-Supported: c.d\nProxy-Supported: e.f\n\
        Proxy-Require: g.h\nRequire: play.scale";
    // Successes and errors alike (§18.51: "also included in 4xx and 5xx responses").
    for (line, status) in [
        ("OPTIONS * RTSP/2.0", 200),
        ("BAD * RTSP/2.0", 400),
        ("PLAY rtsp://example.com/ RTSP/2.0", 454),
        ("OPTIONS * RTSP/3.0", 505),
    ] {
        let got = bench.ask(1, &format!("{line}\nCSeq: 2\n{more}"));
        assert_eq!(got.status, status, "{line}");
        assert_eq!(
            got.header("Date"),
            Some("Thu, 24 Dec 2026 12:00:05 +0000"),
            "{line}"
        );
        assert_eq!(got.header("Timestamp"), Some("17.25"), "{line}");
        assert_eq!(
            got.header("Supported"),
            Some("play.basic, play.scale"),
            "{line}"
        );
        assert_eq!(got.header("Proxy-Supported"), Some("c.d, e.f"), "{line}");
        // §18.37: what is in Proxy-Require does not apply to the endpoint.
        assert_eq!(got.header("Unsupported"), None, "{line}");
        assert_eq!(got.body.is_empty(), got.header("Content-Type").is_none());
    }
}

#[test]
fn a_session_timeout_is_told_in_setup_only() {
    let timeout = DeltaSeconds::new(90).unwrap();
    let mut bench = Bench::new(config().with_session_timeout(timeout).unwrap());
    bench.accept(1);
    let first = bench.ask(1, &setup(0, TCP));
    let id = first.session().unwrap().to_owned();
    let named = format!("Session: {id}\n");
    assert_eq!(first.header("Session"), Some(&*format!("{id};timeout=90")));
    let second = bench.ask(1, &(setup(1, TCP) + &named));
    assert_eq!(second.header("Session"), Some(&*format!("{id};timeout=90")));
    let got = bench.ask(1, &format!("PLAY {MOVIE} RTSP/2.0\nCSeq: 1\n{named}"));
    assert_eq!(got.header("Session"), Some(&*id));
    assert!(
        config()
            .with_session_timeout(DeltaSeconds::new(0).unwrap())
            .is_err()
    );
}

#[test]
fn a_config_refuses_what_no_server_can_run_with() {
    let timings = Rtsp2ServerTimings::rfc7826();
    let zero = Duration::ZERO;
    for timings in [
        timings.with_continue_interval(zero),
        timings.with_message_timeout(zero),
        timings.with_linger(zero),
    ] {
        assert!(ServerConfig::new(limits(), timings).is_err());
    }
    for limits in [
        limits().with_max_connections(0),
        limits().with_max_sessions_per_connection(0),
        limits().with_max_queued_requests(0),
        limits().with_engine(limits().engine.with_max_sessions(0)),
    ] {
        assert!(ServerConfig::new(limits, timings).is_err());
    }
    assert!(config().with_server_header("a\r\nb").is_err());
}

/// The numbers of the presets, and what RFC 7826 §10.3 and §10.4 give.
#[test]
fn the_presets() {
    use broadcast_core::Profile;
    use rtsp_runtime::v2::{Rtsp2Limits, Rtsp2ServerLimits};
    let caps = Profile::ALL.map(|profile| {
        let limits = Rtsp2ServerLimits::for_profile(profile);
        let engine = limits.engine;
        let client = Rtsp2Limits::for_profile(profile);
        assert_eq!(engine.header, client.header);
        assert_eq!(engine.max_streams, client.max_streams);
        [
            limits.max_connections,
            engine.max_sessions,
            limits.max_sessions_per_connection,
            limits.max_queued_requests,
            engine.transport.max_head_bytes >> 10,
            engine.transport.max_message_bytes >> 10,
            engine.transport.max_inbound_bytes >> 10,
        ]
    });
    let wanted = [
        [8, 16, 2, 5, 16, 32, 64],
        [32, 64, 4, 10, 64, 128, 256],
        [1024, 2048, 8, 20, 64, 128, 256],
        [4096, 8192, 16, 64, 64, 256, 512],
    ];
    assert_eq!(caps, wanted);
    for [connections, sessions, of_one, ..] in caps {
        // A few connections do not take all the sessions there are.
        assert!(
            sessions / of_one >= connections / 8,
            "{sessions} by {of_one}"
        );
    }
    let timings = Rtsp2ServerTimings::rfc7826();
    assert_eq!(timings.continue_interval, Duration::from_secs(5));
    assert_eq!(timings.message_timeout, Duration::from_secs(10));
    assert_eq!(timings.linger, Duration::from_secs(10));
}

// --- OPTIONS and parameters -------------------------------------------------

#[test]
fn options_about_the_server_and_about_a_resource() {
    let mut bench = Bench::connected();
    for uri in ["*", "rtsp://example.com", "rtsp://example.com/"] {
        let got = bench.ask(1, &format!("OPTIONS {uri} RTSP/2.0\nCSeq: 1"));
        assert_eq!((got.status, got.header("Public")), (200, Some(ALL_METHODS)));
        assert_eq!(got.header("Allow"), None);
        assert_eq!(bench.seen, [], "the host is not asked about {uri}");
    }
    let got = bench.ask(1, "OPTIONS rtsp://example.com/other RTSP/2.0\nCSeq: 1");
    assert_eq!(got.status, 404);

    // §13.1: Allow "unless the set of methods completely matches the set in the Public header".
    use Method::{Describe, GetParameter, Options, Pause, Play, SetParameter, Setup, Teardown};
    let all = [
        Teardown,
        Setup,
        SetParameter,
        Play,
        Pause,
        Options,
        GetParameter,
        Describe,
    ];
    for (methods, allow) in [
        (&all[..], None),
        (&all[6..], Some("GET_PARAMETER, DESCRIBE")),
    ] {
        bench.send(1, &format!("OPTIONS {MOVIE} RTSP/2.0\nCSeq: 1"));
        let request = ticket(&bench.events()[0]).unwrap();
        let answer = OptionsAnswer::new()
            .with_allow(methods.iter().cloned())
            .unwrap();
        bench.server.respond(request, answer, bench.now).unwrap();
        let got = one(bench.responses(1));
        assert_eq!((got.status, got.header("Allow")), (200, allow));
        assert_eq!(got.header("Public"), Some(ALL_METHODS));
    }
    // A sign of life for a session does not bother the host.
    let (_, id) = bench.ready(1, 2);
    for uri in [MOVIE.to_owned(), track(1)] {
        let got = bench.ask(
            1,
            &format!("OPTIONS {uri} RTSP/2.0\nCSeq: 1\nSession: {id}"),
        );
        assert_eq!((got.status, got.session()), (200, Some(&*id)));
        assert_eq!(bench.seen, []);
    }
}

#[test]
fn a_session_nobody_knows_is_454_for_every_method_but_describe() {
    for method in [
        "OPTIONS",
        "SETUP",
        "PLAY",
        "PAUSE",
        "TEARDOWN",
        "SET_PARAMETER",
        "GET_PARAMETER",
    ] {
        for id in ["0123456789abcdef", "not ok", "", "a;b;;", "x\nSession: y"] {
            let (bench, got) = sent(&format!(
                "{method} {} RTSP/2.0\nCSeq: 1\nSession: {id}\nTransport: {TCP}\nAccept-Ranges: npt",
                track(0)
            ));
            assert_eq!((got.status, got.session()), (454, None), "{method} {id}");
            assert_eq!(bench.server.sessions().count(), 0, "{method} {id}");
        }
    }
    let (_, got) = sent(&format!(
        "DESCRIBE {MOVIE} RTSP/2.0\nCSeq: 1\nSession: nobody"
    ));
    assert_eq!((got.status, got.session()), (200, None));
}

/// The bodies of GET_PARAMETER and SET_PARAMETER are in `server_parameters`.
#[test]
fn a_body_where_none_belongs_is_discarded() {
    let mut bench = Bench::connected();
    let body = "Content-Type: text/parameters\r\nContent-Length: 8\r\n\r\njitter\r\n";
    let head = format!("DESCRIBE {MOVIE} RTSP/2.0\r\nCSeq: 1\r\n");
    bench.feed(1, (head + body).as_bytes());
    bench.serve();
    assert_eq!(one(bench.responses(1)).status, 200);
}

#[test]
fn the_values_of_headers_can_be_asked_for() {
    let mut bench = Bench::connected();
    let (session, id) = bench.ready(1, 1);
    let base = format!("GET_PARAMETER {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}\n");
    bench.send(
        1,
        &format!("{base}Media-Range:\nMedia-Properties:\nRTP-Info:\nAccept-Ranges: npt"),
    );
    let events = bench.events();
    let ServerEvent::GetParameter {
        request,
        session: named,
        queries,
        // Nobody asked for one, so it is that of the session.
        format: Some(RangeFormat::Npt),
        ..
    } = &events[0]
    else {
        panic!("{events:?}")
    };
    assert_eq!(*named, Some(session));
    // §18.45: RTP-Info goes with Range.
    let mut wanted = [
        HeaderName::MediaRange,
        HeaderName::MediaProperties,
        HeaderName::RtpInfo,
        HeaderName::AcceptRanges,
        HeaderName::Range,
    ];
    let mut queries = queries.clone();
    wanted.sort_by_key(HeaderName::name);
    queries.sort_by_key(HeaderName::name);
    assert_eq!(queries, wanted);

    // The answer has to hold them all.
    let mut answer = ParameterAnswer::new();
    let refuse = |bench: &mut Bench, answer: &ParameterAnswer, missing| {
        let refused = bench.server.respond(*request, answer.clone(), bench.now);
        let Err(ServerError::Answer(AnswerError::Missing(header))) = refused else {
            panic!("{refused:?}")
        };
        assert_eq!(header, missing);
    };
    refuse(&mut bench, &answer, HeaderName::AcceptRanges);
    answer = answer
        .with_accept_ranges(npt())
        .with_media_range(MediaRange::query());
    refuse(&mut bench, &answer, HeaderName::MediaRange);
    answer = answer.with_media_range(whole());
    refuse(&mut bench, &answer, HeaderName::MediaProperties);
    answer = answer.with_media_properties(stored());
    refuse(&mut bench, &answer, HeaderName::RtpInfo);
    answer = answer.with_rtp_info(RtpInfo::query());
    refuse(&mut bench, &answer, HeaderName::Range);
    let answer = answer
        .with_range(from_npt(3))
        .unwrap()
        .with_scale(Scale::NORMAL);
    bench.server.respond(*request, answer, bench.now).unwrap();
    let got = one(bench.responses(1));
    assert_eq!((got.status, got.session()), (200, Some(&*id)));
    assert_eq!(got.header("Range"), Some("npt=3-"));
    assert_eq!(got.header("Media-Range"), Some("npt=0-600"));
    assert_eq!(got.header("Accept-Ranges"), Some("npt"));
    assert_eq!(got.header("RTP-Info").map(str::trim), Some(""));
    assert!(got.header("Media-Properties").is_some() && got.header("Scale").is_some());

    // The format of the Range is part of the question, and one the media does not have is 456.
    bench.send(1, &format!("{base}Range: npt"));
    let events = bench.events();
    assert!(
        matches!(&events[0], ServerEvent::GetParameter { format: Some(RangeFormat::Npt), queries, .. }
            if *queries == [HeaderName::Range]),
        "{events:?}"
    );
    let answer = ParameterAnswer::new().with_range(from_npt(0)).unwrap();
    bench
        .server
        .respond(ticket(&events[0]).unwrap(), answer, bench.now)
        .unwrap();
    bench.responses(1);
    let got = bench.ask(1, &format!("{base}Range: clock"));
    assert_eq!(
        (got.status, got.header("Accept-Ranges")),
        (456, Some("npt"))
    );
}

// --- PLAY -------------------------------------------------------------------

/// §13.4.1, §18.40, §17.4.20.
#[test]
fn the_time_format_of_a_play() {
    let mut bench = Bench::connected();
    let formats = "npt, clock";
    bench.send(
        1,
        &setup(0, TCP).replace("Accept-Ranges: npt", &format!("Accept-Ranges: {formats}")),
    );
    let events = bench.events();
    let ServerEvent::Setup {
        request,
        offers,
        accept_ranges,
        ..
    } = &events[0]
    else {
        panic!()
    };
    assert_eq!(accept_ranges.to_string(), formats);
    bench
        .server
        .respond(*request, set_up(&offers[0]), bench.now)
        .unwrap();
    let id = one(bench.responses(1)).session().unwrap().to_owned();
    let play_it = |range: &str| {
        let range = if range.is_empty() {
            String::new()
        } else {
            format!("Range: {range}\n")
        };
        format!("PLAY {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}\n{range}")
    };

    let got = bench.ask(1, &play_it("clock=20261224T120000Z-"));
    assert_eq!(
        (got.status, got.header("Accept-Ranges")),
        (456, Some("npt"))
    );
    assert_eq!(
        got.header("Range"),
        Some("npt=7-"),
        "§13.4.1: every error to a PLAY"
    );
    for wrong in ["npt", "npt=-", "npt=x-", "npt=1:2-"] {
        assert_eq!(bench.ask(1, &play_it(wrong)).status, 400, "{wrong}");
    }
    // The answer has the format of the request.
    bench.send(1, &play_it("npt=3-"));
    let event = bench.events().pop().unwrap();
    let clock = |text: &str| {
        let time = rtsp_runtime::v2::UtcTime::new(text.parse().unwrap()).unwrap();
        TimeRange::Clock(Interval::From(time))
    };
    let other = PlayAnswer::new(
        clock("2026-12-24T12:00:00Z"),
        SeekStyle::Rap,
        MediaExtent::Unchanged,
    );
    let refused = bench
        .server
        .respond(ticket(&event).unwrap(), other.unwrap(), bench.now);
    assert!(matches!(
        refused,
        Err(ServerError::Answer(AnswerError::RangeFormat))
    ));
    bench
        .server
        .respond(ticket(&event).unwrap(), play(), bench.now)
        .unwrap();
    bench.responses(1);
    // Without a Range it is that of the last PLAY.
    bench.send(1, &play_it(""));
    let event = bench.events().pop().unwrap();
    assert!(matches!(
        event,
        ServerEvent::Play {
            format: RangeFormat::Npt,
            range: None,
            ..
        }
    ));
}

#[test]
fn a_play_without_a_range_gets_a_format_both_sides_have() {
    use RangeFormat::{Clock, Npt, Smpte};
    let formats = |formats: &[RangeFormat]| AcceptRanges::new(formats.iter().cloned()).unwrap();
    for (theirs, ours, wanted) in [
        ("clock, npt", formats(&[Clock, Npt]), Npt),
        ("smpte, clock", formats(&[Npt, Clock, Smpte]), Clock),
        ("smpte", formats(&[Npt, Smpte]), Smpte),
    ] {
        let mut bench = Bench::connected();
        let text = setup(0, TCP).replace("Accept-Ranges: npt", &format!("Accept-Ranges: {theirs}"));
        bench.send(1, &text);
        let events = bench.events();
        let ServerEvent::Setup {
            request, offers, ..
        } = &events[0]
        else {
            panic!()
        };
        let answer =
            SetupAnswer::new(offers[0].clone(), ours, stored(), MediaExtent::Unchanged).unwrap();
        bench.server.respond(*request, answer, bench.now).unwrap();
        let id = one(bench.responses(1)).session().unwrap().to_owned();
        bench.send(
            1,
            &format!("PLAY {} RTSP/2.0\nCSeq: 1\nSession: {id}", track(0)),
        );
        let events = bench.events();
        let ServerEvent::Play { format, .. } = &events[0] else {
            panic!("{events:?}")
        };
        assert_eq!(*format, wanted, "{theirs}");
    }
}

/// A session of one stream that `answer` sets up, with the time formats the client names.
fn set_up_with(
    bench: &mut Bench,
    more: &str,
    stream: u8,
    formats: &str,
    answer: impl FnOnce(rtsp_runtime::v2::TransportSpec) -> SetupAnswer,
) -> String {
    let text =
        setup(stream, TCP).replace("Accept-Ranges: npt", &format!("Accept-Ranges: {formats}"));
    bench.send(1, &format!("{text}{more}"));
    let events = bench.events();
    let ServerEvent::Setup {
        request, offers, ..
    } = &events[0]
    else {
        panic!("{events:?}")
    };
    let answer = answer(offers[0].clone()).with_aggregate(uri(MOVIE));
    bench.server.respond(*request, answer, bench.now).unwrap();
    one(bench.responses(1)).session().unwrap().to_owned()
}

fn clock() -> TimeRange {
    let noon = "2026-12-24T12:00:00Z".parse().unwrap();
    TimeRange::Clock(Interval::From(
        rtsp_runtime::v2::UtcTime::new(noon).unwrap(),
    ))
}

fn npt_and_clock() -> AcceptRanges {
    AcceptRanges::new([RangeFormat::Npt, RangeFormat::Clock]).unwrap()
}

/// §18.5: `Accept-Ranges` of the SETUP says what the client can read "in PLAY and PAUSE responses".
#[test]
fn no_answer_has_a_time_the_client_cannot_read() {
    let mut bench = Bench::connected();
    let id = set_up_with(&mut bench, "", 0, "npt", |transport| {
        SetupAnswer::new(transport, npt_and_clock(), stored(), MediaExtent::Unchanged).unwrap()
    });
    let both = || MediaRange::new([from_npt(0), clock()]);
    let request = |method: &str, more: &str| {
        format!("{method} {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}\n{more}")
    };
    let position = || Position::new(clock(), both()).unwrap();
    let error = || ErrorAnswer::new(StatusCode::Forbidden).unwrap();
    let extent = MediaExtent::Unchanged;
    let play = PlayAnswer::new(clock(), SeekStyle::Rap, extent.clone()).unwrap();
    let pause = PauseAnswer::new(clock(), extent.clone()).unwrap();
    let change = |transport: rtsp_runtime::v2::TransportSpec| {
        let answer = SetupAnswer::new(transport, npt(), stored(), extent.clone()).unwrap();
        answer
            .with_change_point(clock(), rtp_info(&track(0)))
            .unwrap()
    };
    let refuse = |bench: &mut Bench, text: &str, wrong: ServerAnswer| {
        bench.send(1, text);
        let event = bench.events().pop().unwrap();
        let request = ticket(&event).unwrap();
        let refused = bench.server.respond(request, wrong, bench.now);
        assert!(
            matches!(refused, Err(ServerError::Answer(AnswerError::RangeFormat))),
            "{text}: {refused:?}"
        );
        let (request, answer) = super::bench::movie(&bench.server, &event).unwrap();
        bench.server.respond(request, answer, bench.now).unwrap();
        bench.responses(1);
    };
    refuse(&mut bench, &request("PLAY", ""), play.into());
    refuse(
        &mut bench,
        &request("PLAY", ""),
        PlayErrorAnswer::new(error(), position()).into(),
    );
    refuse(
        &mut bench,
        &request("PLAY", "Require: a.b"),
        position().into(),
    );
    let channels = rtsp_runtime::v2::InterleavedChannels::new(0, 1).unwrap();
    let transport =
        rtsp_runtime::v2::TransportSpec::interleaved(rtsp_runtime::v2::RtpProfile::Avp, channels);
    let again = format!("{}Session: {id}\n", setup(0, TCP));
    refuse(&mut bench, &again, change(transport).into());
    refuse(&mut bench, &request("PAUSE", ""), pause.into());
}

/// §13.4.1: a PLAY without a Range goes on in the format of the last one. That a client uses a format
/// tells that it can read it, also when its SETUP did not say so.
#[test]
fn the_format_the_server_asks_for_is_one_it_takes() {
    let mut bench = Bench::connected();
    let id = set_up_with(&mut bench, "", 0, "npt", |transport| {
        SetupAnswer::new(transport, npt_and_clock(), stored(), MediaExtent::Unchanged).unwrap()
    });
    let request = |method: &str, more: &str| {
        format!("{method} {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}\n{more}")
    };
    let range = "Range: clock=20261224T110000Z-";
    let error = || ErrorAnswer::new(StatusCode::Forbidden).unwrap();
    let both = || MediaRange::new([from_npt(0), clock()]);
    let position = || Position::new(clock(), both()).unwrap();
    let play = || PlayAnswer::new(clock(), SeekStyle::Rap, MediaExtent::Unchanged).unwrap();
    // Each answer has the time in the format the event names.
    let steps: [(String, ServerAnswer); 6] = [
        // On the first PLAY nothing but its own Range speaks for the format.
        (
            request("PLAY", range),
            PlayErrorAnswer::new(error(), position()).into(),
        ),
        (
            request("PLAY", &format!("{range}\nRequire: a.b")),
            position().into(),
        ),
        (request("PLAY", range), play().into()),
        (request("PLAY", ""), play().into()),
        (request("PLAY", "Require: a.b"), position().into()),
        (
            request("PAUSE", ""),
            PauseAnswer::new(clock(), MediaExtent::Unchanged)
                .unwrap()
                .into(),
        ),
    ];
    for (text, answer) in steps {
        bench.send(1, &text);
        let event = bench.events().pop().unwrap();
        let (ServerEvent::Play { format, .. }
        | ServerEvent::PlayRefused { format, .. }
        | ServerEvent::Pause { format, .. }) = &event
        else {
            panic!("{event:?}")
        };
        assert_eq!(*format, RangeFormat::Clock, "{text}");
        if let ServerEvent::PlayRefused { formats, .. } = &event {
            assert_eq!(*formats, npt_and_clock());
        }
        let request = ticket(&event).unwrap();
        bench.server.respond(request, answer, bench.now).unwrap();
        let got = one(bench.responses(1));
        assert!(got.header("Range").unwrap().starts_with("clock="), "{text}");
    }
}

/// §13.3: the point at which a transport changes, in a format the client reads and the media has.
#[test]
fn a_change_point_is_in_a_format_of_the_new_setup() {
    let mut bench = Bench::connected();
    let id = set_up_with(&mut bench, "", 0, "npt", |transport| {
        SetupAnswer::new(transport, npt_and_clock(), stored(), MediaExtent::Unchanged).unwrap()
    });
    let text =
        format!("PLAY {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}\nRange: clock=20261224T110000Z-");
    bench.send(1, &text);
    let request = ticket(&bench.events()[0]).unwrap();
    let play = PlayAnswer::new(clock(), SeekStyle::Rap, MediaExtent::Unchanged).unwrap();
    bench.server.respond(request, play, bench.now).unwrap();
    bench.responses(1);
    bench.send(1, &format!("{}Session: {id}\n", setup(0, TCP)));
    let events = bench.events();
    let ServerEvent::Setup {
        request, offers, ..
    } = &events[0]
    else {
        panic!("{events:?}")
    };
    let answer = |formats| {
        SetupAnswer::new(offers[0].clone(), formats, stored(), MediaExtent::Unchanged)
            .unwrap()
            .with_change_point(clock(), rtp_info(&track(0)))
            .unwrap()
    };
    let refused = bench.server.respond(*request, answer(npt()), bench.now);
    assert!(matches!(
        refused,
        Err(ServerError::Answer(AnswerError::RangeFormat))
    ));
    // The client names NPT alone, and has played by the clock.
    let both = answer(npt_and_clock());
    bench.server.respond(*request, both, bench.now).unwrap();
    assert_eq!(one(bench.responses(1)).status, 200);
}

/// Media that lost the format of the last PLAY goes on in another.
#[test]
fn a_format_the_media_has_lost_is_not_asked_for() {
    let mut bench = Bench::connected();
    let answer = |formats: AcceptRanges| {
        move |transport| {
            SetupAnswer::new(transport, formats, stored(), MediaExtent::Unchanged).unwrap()
        }
    };
    let id = set_up_with(&mut bench, "", 0, "npt, clock", answer(npt_and_clock()));
    let named = format!("Session: {id}\n");
    let text = format!("PLAY {MOVIE} RTSP/2.0\nCSeq: 1\n{named}Range: clock=20261224T110000Z-");
    bench.send(1, &text);
    let request = ticket(&bench.events()[0]).unwrap();
    let play = PlayAnswer::new(clock(), SeekStyle::Rap, MediaExtent::Unchanged).unwrap();
    bench.server.respond(request, play, bench.now).unwrap();
    bench.responses(1);
    let paused = bench.ask(
        1,
        &format!("GET_PARAMETER {MOVIE} RTSP/2.0\nCSeq: 1\n{named}Scale:"),
    );
    assert_eq!(paused.status, 200);
    bench.send(1, &format!("PAUSE {MOVIE} RTSP/2.0\nCSeq: 1\n{named}"));
    let request = ticket(&bench.events()[0]).unwrap();
    let pause = PauseAnswer::new(clock(), MediaExtent::Unchanged).unwrap();
    bench.server.respond(request, pause, bench.now).unwrap();
    bench.responses(1);
    set_up_with(&mut bench, &named, 1, "npt", answer(npt()));
    bench.send(1, &format!("PLAY {MOVIE} RTSP/2.0\nCSeq: 1\n{named}"));
    let events = bench.events();
    let ServerEvent::Play { format, .. } = &events[0] else {
        panic!("{events:?}")
    };
    assert_eq!(*format, RangeFormat::Npt);
}

/// What the last SETUP says of the media and of the client holds for the session (§18.29).
#[test]
fn a_later_setup_brings_the_session_up_to_date() {
    let mut bench = Bench::connected();
    let id = set_up_with(&mut bench, "", 0, "npt", |transport| {
        SetupAnswer::new(transport, npt(), stored(), MediaExtent::Unchanged).unwrap()
    });
    let only_clock = || AcceptRanges::new([RangeFormat::Clock]).unwrap();
    let extent = || MediaExtent::Now(MediaRange::new([clock()]));
    let named = format!("Session: {id}\n");
    set_up_with(&mut bench, &named, 1, "clock", |transport| {
        SetupAnswer::new(transport, only_clock(), progressing(), extent()).unwrap()
    });
    let request = |more: &str| format!("PLAY {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}\n{more}");
    bench.send(1, &request("Range: npt=0-"));
    let event = bench.events().pop().unwrap();
    assert!(
        matches!(&event, ServerEvent::PlayRefused { status, .. } if status.code() == 456),
        "{event:?}"
    );
    let position = Position::new(clock(), MediaRange::new([clock()])).unwrap();
    bench
        .server
        .respond(ticket(&event).unwrap(), position, bench.now)
        .unwrap();
    assert_eq!(
        one(bench.responses(1)).header("Accept-Ranges"),
        Some("clock")
    );

    bench.send(1, &request(""));
    let event = bench.events().pop().unwrap();
    assert!(matches!(
        event,
        ServerEvent::Play {
            format: RangeFormat::Clock,
            ..
        }
    ));
    let play = |extent| PlayAnswer::new(clock(), SeekStyle::Next, extent).unwrap();
    let request = ticket(&event).unwrap();
    let stale = bench
        .server
        .respond(request, play(MediaExtent::Unchanged), bench.now);
    let missing = |refused: &Result<(), ServerError>| {
        matches!(
            refused,
            Err(ServerError::Answer(AnswerError::Missing(
                HeaderName::MediaRange
            )))
        )
    };
    assert!(missing(&stale), "{stale:?}");
    // In every format the media has.
    let other = bench
        .server
        .respond(request, play(MediaExtent::Now(whole())), bench.now);
    assert!(missing(&other), "{other:?}");
    bench
        .server
        .respond(request, play(extent()), bench.now)
        .unwrap();
}

/// §18.29 again: `Media-Properties` in the answer to a PLAY.
#[test]
fn a_play_answer_may_change_the_properties() {
    let mut bench = Bench::connected();
    let (_, id) = bench.ready(1, 1);
    bench.send(1, &format!("PLAY {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}"));
    let request = ticket(&bench.events()[0]).unwrap();
    let live = play().with_media_properties(progressing());
    let refused = bench.server.respond(request, live, bench.now);
    assert!(refused.is_err(), "live media without a Media-Range");
    let extent = MediaExtent::Now(whole());
    let live = PlayAnswer::new(from_npt(0), SeekStyle::Next, extent).unwrap();
    let live = live.with_media_properties(progressing());
    bench.server.respond(request, live, bench.now).unwrap();
    let got = one(bench.responses(1));
    assert!(
        got.header("Media-Properties")
            .unwrap()
            .contains("Time-Progressing")
    );
    bench.send(
        1,
        &format!("PAUSE {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}"),
    );
    let request = ticket(&bench.events()[0]).unwrap();
    let stale = bench
        .server
        .respond(request, super::bench::paused(), bench.now);
    assert!(stale.is_err(), "it is live now");
}

/// §13.4.1: "the format used in any previous PLAY request within the session SHOULD be used".
#[test]
fn the_format_of_the_last_play_goes_on() {
    let mut bench = Bench::connected();
    let id = set_up_with(&mut bench, "", 0, "npt, clock", |transport| {
        SetupAnswer::new(transport, npt_and_clock(), stored(), MediaExtent::Unchanged).unwrap()
    });
    let play = PlayAnswer::new(clock(), SeekStyle::Rap, MediaExtent::Unchanged).unwrap();
    for more in ["Range: clock=20261224T120000Z-", ""] {
        bench.send(
            1,
            &format!("PLAY {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}\n{more}"),
        );
        let event = bench.events().pop().unwrap();
        assert!(
            matches!(
                event,
                ServerEvent::Play {
                    format: RangeFormat::Clock,
                    ..
                }
            ),
            "{event:?}"
        );
        let request = ticket(&event).unwrap();
        bench
            .server
            .respond(request, play.clone(), bench.now)
            .unwrap();
    }
}

/// The host sees a URI without what is not the resource's, and every media type there is.
#[test]
fn what_the_host_sees_of_a_describe() {
    let mut bench = Bench::connected();
    bench.send(
        1,
        "DESCRIBE rtsp://alice:hunter2@example.com/movie?a=b#part RTSP/2.0\nCSeq: 1\n\
         Accept: application/sdp;q=0.5\nAccept: application/example",
    );
    let events = bench.events();
    let ServerEvent::Describe { uri, accept, .. } = &events[0] else {
        panic!("{events:?}")
    };
    assert_eq!(uri.as_str(), "rtsp://example.com/movie?a=b");
    let accept = accept.as_deref();
    assert_eq!(accept, Some("application/sdp;q=0.5, application/example"));
    // A query names a resource, at the root as well.
    let mut bench = Bench::connected();
    bench.send(1, "OPTIONS rtsp://example.com/?camera=2 RTSP/2.0\nCSeq: 1");
    assert!(matches!(bench.events()[0], ServerEvent::Options { .. }));
}

/// §4.2: 554 for `rtsp` and 322 for `rtsps`.
#[test]
fn a_port_that_is_the_schemes_own_may_be_left_out() {
    for (scheme, own, other) in [("rtsp", 554, 322), ("rtsps", 322, 554)] {
        let mut bench = Bench::connected();
        let secure = |text: &str| text.replace("rtsp://", &format!("{scheme}://"));
        bench.send(1, &secure(&setup(0, TCP)));
        let events = bench.events();
        let ServerEvent::Setup {
            request, offers, ..
        } = &events[0]
        else {
            panic!()
        };
        let answer = set_up(&offers[0]).with_aggregate(uri(&secure(MOVIE)));
        bench.server.respond(*request, answer, bench.now).unwrap();
        let id = one(bench.responses(1)).session().unwrap().to_owned();
        for (port, status) in [(own, 200), (other, 404)] {
            let there = secure(MOVIE).replace("example.com", &format!("example.com:{port}"));
            let got = bench.ask(
                1,
                &format!("PAUSE {there} RTSP/2.0\nCSeq: 1\nSession: {id}"),
            );
            assert_eq!(got.status, status, "{there}");
        }
    }
}

#[test]
fn a_play_event_has_what_the_client_asked_for() {
    let mut bench = Bench::connected();
    let (_, id) = bench.ready(1, 1);
    bench.send(1, &format!(
        "PLAY {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}\nRange: npt=1-2\nScale: -2\nSpeed: 1-2.5\nSeek-Style: Fly"
    ));
    let events = bench.events();
    let ServerEvent::Play {
        range,
        scale,
        speed,
        seek_style,
        ..
    } = &events[0]
    else {
        panic!("{events:?}")
    };
    let print = |value: Option<String>| value.unwrap();
    assert_eq!(print(range.as_ref().map(ToString::to_string)), "npt=1-2");
    assert_eq!(print(scale.map(|v| v.to_string())), "-2");
    assert_eq!(print(speed.map(|v| v.to_string())), "1-2.5");
    // §18.47: an unknown policy is ignored, by the host.
    assert_eq!(print(seek_style.as_ref().map(ToString::to_string)), "Fly");
}

/// §18.46, §18.50: a server that has the feature "MUST always" tell the value in use.
#[test]
fn scale_and_speed_are_told_by_a_server_that_has_them() {
    use FeatureTag::{PlayScale, PlaySpeed};
    let supported = Supported::new([PlayScale, PlaySpeed]).unwrap();
    let mut bench = Bench::new(config().with_supported(supported));
    bench.accept(1);
    let (_, id) = bench.ready(1, 1);
    let base = format!("PLAY {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}\n");
    bench.send(
        1,
        &format!("{base}Scale: 2\nSpeed: 1-2\nRequire: play.scale, play.speed"),
    );
    let request = ticket(&bench.events()[0]).unwrap();
    let missing = |refused| match refused {
        Err(ServerError::Answer(AnswerError::Missing(header))) => header,
        other => panic!("{other:?}"),
    };
    let speed: Speed = Speed::new(
        rtsp_runtime::v2::Decimal::ONE,
        rtsp_runtime::v2::Decimal::ONE,
    )
    .unwrap();
    let respond = |bench: &mut Bench, answer| bench.server.respond(request, answer, bench.now);
    assert_eq!(missing(respond(&mut bench, play())), HeaderName::Scale);
    let scaled = play().with_scale(Scale::NORMAL);
    assert_eq!(
        missing(respond(&mut bench, scaled.clone())),
        HeaderName::Speed
    );
    respond(&mut bench, scaled.with_speed(speed)).unwrap();
    let got = one(bench.responses(1));
    assert_eq!(
        (got.header("Scale"), got.header("Speed")),
        (Some("1"), Some("1-1"))
    );
    // Nobody asked.
    assert_eq!(bench.ask(1, &base).status, 200);

    // §18.46: a server without the feature "will not return a Scale header", and only what it lacks is
    // unsupported.
    let mut bench = Bench::new(config().with_supported(Supported::new([PlaySpeed]).unwrap()));
    bench.accept(1);
    let (_, id) = bench.ready(1, 1);
    let base = format!("PLAY {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}\n");
    let got = bench.ask(1, &format!("{base}Scale: 2"));
    assert_eq!((got.status, got.header("Scale")), (200, None));
    let got = bench.ask(1, &format!("{base}Require: play.speed, play.scale"));
    assert_eq!(
        (got.status, got.header("Unsupported")),
        (551, Some("play.scale"))
    );
}

#[test]
fn an_error_to_a_play_has_the_position_of_the_host() {
    let mut bench = Bench::connected();
    let (session, id) = bench.playing(1, 1);
    bench.send(
        1,
        &format!("PLAY {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}\nRange: npt=900-"),
    );
    let request = ticket(&bench.events()[0]).unwrap();
    let error = ErrorAnswer::invalid_range(whole()).unwrap();
    let bare = bench.server.respond(request, error.clone(), bench.now);
    assert!(matches!(
        bare,
        Err(ServerError::Answer(AnswerError::WrongKind))
    ));
    let error = PlayErrorAnswer::new(error, position());
    bench.server.respond(request, error, bench.now).unwrap();
    let got = one(bench.responses(1));
    assert_eq!((got.status, got.session()), (457, Some(&*id)));
    assert_eq!(got.header("Range"), Some("npt=7-"));
    assert_eq!(got.header("Media-Range"), Some("npt=0-600"));
    assert_eq!(
        bench.server.state(session),
        Some(rtsp_runtime::v2::SessionState::Play)
    );
}

/// A refusal of the engine tells the position too, and nothing but one answers the event.
#[test]
fn a_refused_play_asks_for_the_position_only() {
    let mut bench = Bench::connected();
    let (session, id) = bench.ready(1, 2);
    bench.send(
        1,
        &format!("PLAY {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}\nRequire: a.b"),
    );
    let events = bench.events();
    let [
        ServerEvent::PlayRefused {
            request,
            session: of,
            state,
            status,
            ..
        },
    ] = &events[..]
    else {
        panic!("{events:?}")
    };
    assert_eq!(
        (*of, *state, status.code()),
        (session, rtsp_runtime::v2::SessionState::Ready, 551)
    );
    let location = uri("rtsp://example.com/else");
    let others: [ServerAnswer; 3] = [
        play().into(),
        ErrorAnswer::new(StatusCode::NotFound).unwrap().into(),
        RedirectAnswer::new(Redirection::Found, location)
            .unwrap()
            .into(),
    ];
    for other in others {
        let refused = bench.server.respond(*request, other, bench.now);
        assert!(matches!(
            refused,
            Err(ServerError::Answer(AnswerError::WrongKind))
        ));
    }
    bench
        .server
        .respond(*request, position(), bench.now)
        .unwrap();
    let got = one(bench.responses(1));
    assert_eq!((got.status, got.header("Unsupported")), (551, Some("a.b")));
    assert_eq!(
        (got.header("Range"), got.session()),
        (Some("npt=7-"), Some(&*id))
    );
    assert_eq!(
        bench.server.state(session),
        Some(rtsp_runtime::v2::SessionState::Ready)
    );
}

// --- Answers that cannot be built -------------------------------------------

fn progressing() -> MediaProperties {
    MediaProperties::new(
        RandomAccess::NoSeeking,
        ContentModification::TimeProgressing,
        Retention::TimeDuration(rtsp_runtime::v2::Decimal::ZERO),
    )
}

#[test]
fn an_answer_without_its_mandatory_headers_cannot_be_built() {
    let transport = || {
        let channels = rtsp_runtime::v2::InterleavedChannels::new(0, 1).unwrap();
        rtsp_runtime::v2::TransportSpec::interleaved(rtsp_runtime::v2::RtpProfile::Avp, channels)
    };
    let missing = |header| AnswerError::Missing(header);
    let both = AcceptRanges::new([RangeFormat::Npt, RangeFormat::Clock]).unwrap();
    let setup = |formats, properties, extent| {
        SetupAnswer::new(transport(), formats, properties, extent).map(drop)
    };
    use MediaExtent::{Now, Unchanged};
    for (answer, wanted) in [
        (
            setup(npt(), MediaProperties::query(), Unchanged),
            HeaderName::MediaProperties,
        ),
        (
            setup(npt(), progressing(), Unchanged),
            HeaderName::MediaRange,
        ),
        (
            setup(npt(), progressing(), Now(MediaRange::query())),
            HeaderName::MediaRange,
        ),
        // §18.30: "MUST include range specifications for all time formats supported".
        (
            setup(both, progressing(), Now(whole())),
            HeaderName::MediaRange,
        ),
    ] {
        assert_eq!(answer, Err(missing(wanted)));
    }
    assert_eq!(setup(npt(), progressing(), Now(whole())), Ok(()));

    let now = TimeRange::Npt(Interval::From(NptTime::Now));
    let to_30 = TimeRange::Npt(Interval::Until(
        NptTime::at(Duration::from_secs(30)).unwrap(),
    ));
    for range in [now, to_30, TimeRange::Npt(Interval::Query)] {
        let implicit = Err(AnswerError::ImplicitStart);
        let extent = Unchanged;
        let play = PlayAnswer::new(range.clone(), SeekStyle::Rap, extent.clone());
        assert_eq!(play.map(drop), implicit, "{range}");
        assert_eq!(PauseAnswer::new(range.clone(), extent).map(drop), implicit);
        assert_eq!(Position::new(range.clone(), whole()).map(drop), implicit);
        assert_eq!(ParameterAnswer::new().with_range(range).map(drop), implicit);
    }
    // Other formats have an open start as well, and a list may hold a format without a value.
    let smpte = rtsp_runtime::v2::SmpteRange::new(
        rtsp_runtime::v2::SmpteRate::Unnamed,
        Interval::Until(rtsp_runtime::v2::SmpteTime::new(0, 1, 0).unwrap()),
    );
    let noon = rtsp_runtime::v2::UtcTime::new("2026-12-24T12:00:00Z".parse().unwrap()).unwrap();
    for range in [
        TimeRange::Smpte(smpte.unwrap()),
        TimeRange::Clock(Interval::Until(noon)),
        TimeRange::Extension(rtsp_runtime::v2::ExtensionRange::new("frames", None).unwrap()),
    ] {
        let pause = PauseAnswer::new(range.clone(), Unchanged).map(drop);
        assert_eq!(pause, Err(AnswerError::ImplicitStart), "{range}");
    }
    let half = MediaRange::new([from_npt(0), TimeRange::Npt(Interval::Query)]);
    let half = PauseAnswer::new(from_npt(0), Now(half)).map(drop);
    assert_eq!(half, Err(missing(HeaderName::MediaRange)));

    let empty = Now(MediaRange::query());
    let no_range = Err(missing(HeaderName::MediaRange));
    let play = PlayAnswer::new(from_npt(0), SeekStyle::Rap, empty.clone());
    assert_eq!(play.map(drop), no_range);
    assert_eq!(PauseAnswer::new(from_npt(0), empty).map(drop), no_range);
    let position = Position::new(from_npt(0), MediaRange::query());
    assert_eq!(position.map(drop), no_range);
    let invalid = ErrorAnswer::invalid_range(MediaRange::query());
    assert_eq!(invalid.map(drop), no_range);
    let changed = set_up(&transport()).with_change_point(from_npt(0), RtpInfo::query());
    assert_eq!(changed.map(drop), Err(missing(HeaderName::RtpInfo)));

    let empty = Err(AnswerError::Header(HeaderFault::Empty));
    assert_eq!(DescribeAnswer::new("application/sdp", "").map(drop), empty);
    assert_eq!(DescribeAnswer::new(" ", "v=0").map(drop), empty);
    assert_eq!(ErrorAnswer::method_not_allowed([]).map(drop), empty);
    assert_eq!(OptionsAnswer::new().with_allow([]).map(drop), empty);
    let forged = DescribeAnswer::new("text/plain\r\nX: y", "v=0").map(drop);
    assert_eq!(
        forged,
        Err(AnswerError::Header(HeaderFault::ControlCharacter))
    );
}

/// §17: a status that needs a header is built with it, and one the host has no business with is not.
#[test]
fn an_error_has_the_header_its_status_needs() {
    for status in [
        200, 100, 302, 401, 405, 407, 456, 457, 465, 470, 471, 472, 501, 505, 551, 553,
    ] {
        let status = StatusCode::from_code(status).unwrap();
        assert_eq!(
            ErrorAnswer::new(status).map(drop),
            Err(AnswerError::Status(status))
        );
    }
    let feature = Unsupported::new([FeatureTag::PlayScale]).unwrap();
    for (answer, status, header, value) in [
        (
            ErrorAnswer::method_not_allowed([Method::Describe]).unwrap(),
            405,
            "Allow",
            "DESCRIBE",
        ),
        (
            ErrorAnswer::range_format(&npt()),
            456,
            "Accept-Ranges",
            "npt",
        ),
        (
            ErrorAnswer::invalid_range(whole()).unwrap(),
            457,
            "Media-Range",
            "npt=0-600",
        ),
        (
            ErrorAnswer::unsupported(&feature),
            551,
            "Unsupported",
            "play.scale",
        ),
        (
            ErrorAnswer::unavailable(DeltaSeconds::new(9).unwrap()),
            503,
            "Retry-After",
            "9",
        ),
    ] {
        let mut bench = Bench::connected();
        bench.send(1, &format!("DESCRIBE {MOVIE} RTSP/2.0\nCSeq: 1"));
        let request = ticket(&bench.events()[0]).unwrap();
        let answer = answer.with_body("text/plain", "because").unwrap();
        bench.server.respond(request, answer, bench.now).unwrap();
        let got = one(bench.responses(1));
        assert_eq!((got.status, got.header(header)), (status, Some(value)));
        assert_eq!(got.body, b"because");
        assert_eq!(got.header("Content-Type"), Some("text/plain"));
        assert_eq!(got.header("Content-Length"), Some("7"));
    }
}

/// §17.3: "it MUST contain an absolute URI pointing out the media resource [...] MUST NOT only contain
/// the hostname"; the proxy of a 305 is a host.
#[test]
fn a_redirection_leads_to_a_resource() {
    let wrong = |kind, text: &str| RedirectAnswer::new(kind, uri(text)).map(drop);
    use Redirection::{Found, MovedPermanently, UseProxy};
    let refused = Err(AnswerError::Location);
    for kind in [Found, MovedPermanently] {
        assert_eq!(wrong(kind, "rtsp://example.com"), refused);
        assert_eq!(wrong(kind, "rtsp://example.com/"), refused);
        assert_eq!(wrong(kind, "rtsp://example.com/a"), Ok(()));
    }
    assert_eq!(wrong(UseProxy, "rtsp://example.com"), Ok(()));
    assert_eq!(wrong(Found, "rtsp:/a"), refused);
    for (kind, status) in [(MovedPermanently, 301), (Found, 302), (UseProxy, 305)] {
        let mut bench = Bench::connected();
        bench.send(1, &format!("DESCRIBE {MOVIE} RTSP/2.0\nCSeq: 1"));
        let request = ticket(&bench.events()[0]).unwrap();
        let wait = rtsp_runtime::v2::RetryAfter::In(DeltaSeconds::new(3).unwrap());
        let answer = RedirectAnswer::new(kind, uri("rtsp://h/a")).unwrap();
        bench
            .server
            .respond(request, answer.with_retry_after(wait), bench.now)
            .unwrap();
        let got = one(bench.responses(1));
        assert_eq!(
            (got.status, got.header("Location")),
            (status, Some("rtsp://h/a"))
        );
        assert_eq!((got.header("Retry-After"), got.body.len()), (Some("3"), 0));
    }
}

/// Media that progresses needs its range in every answer to PLAY and PAUSE too (§18.30).
#[test]
fn a_live_session_wants_the_media_range_each_time() {
    let mut bench = Bench::connected();
    bench.send(1, &setup(0, TCP));
    let events = bench.events();
    let ServerEvent::Setup {
        request, offers, ..
    } = &events[0]
    else {
        panic!()
    };
    let now = MediaExtent::Now(whole());
    let answer = SetupAnswer::new(offers[0].clone(), npt(), progressing(), now.clone()).unwrap();
    bench.server.respond(*request, answer, bench.now).unwrap();
    let got = one(bench.responses(1));
    assert_eq!(got.header("Media-Range"), Some("npt=0-600"));
    let id = got.session().unwrap().to_owned();
    for method in ["PLAY", "PAUSE"] {
        bench.send(
            1,
            &format!("{method} {} RTSP/2.0\nCSeq: 1\nSession: {id}", track(0)),
        );
        let request = ticket(&bench.events()[0]).unwrap();
        let answer = |extent: MediaExtent| -> ServerAnswer {
            match method {
                "PLAY" => PlayAnswer::new(from_npt(5), SeekStyle::Next, extent)
                    .unwrap()
                    .into(),
                _ => PauseAnswer::new(from_npt(5), extent).unwrap().into(),
            }
        };
        let refused = bench
            .server
            .respond(request, answer(MediaExtent::Unchanged), bench.now);
        assert!(
            matches!(
                refused,
                Err(ServerError::Answer(AnswerError::Missing(
                    HeaderName::MediaRange
                )))
            ),
            "{refused:?}"
        );
        bench
            .server
            .respond(request, answer(now.clone()), bench.now)
            .unwrap();
        let got = one(bench.responses(1));
        assert_eq!(
            (got.status, got.header("Media-Range")),
            (200, Some("npt=0-600"))
        );
    }
}

/// §13.3: a client that cannot read the media's time gets 456.
#[test]
fn a_setup_without_a_common_time_format() {
    let mut bench = Bench::connected();
    bench.send(1, &setup(0, TCP).replace("npt", "clock"));
    let events = bench.events();
    let ServerEvent::Setup {
        request, offers, ..
    } = &events[0]
    else {
        panic!()
    };
    let refused = bench
        .server
        .respond(*request, set_up(&offers[0]), bench.now);
    assert!(matches!(
        refused,
        Err(ServerError::Answer(AnswerError::NoCommonFormat))
    ));
    assert_eq!(bench.server.sessions().count(), 0);
    bench
        .server
        .respond(*request, ErrorAnswer::range_format(&npt()), bench.now)
        .unwrap();
    let got = one(bench.responses(1));
    assert_eq!(
        (got.status, got.header("Accept-Ranges")),
        (456, Some("npt"))
    );
}

#[test]
fn an_aggregate_is_the_same_for_the_whole_session() {
    let mut bench = Bench::connected();
    let (session, id) = bench.ready(1, 1);
    bench.send(1, &format!("{}Session: {id}\n", setup(1, TCP)));
    let events = bench.events();
    let ServerEvent::Setup {
        request, offers, ..
    } = &events[0]
    else {
        panic!()
    };
    let other = set_up(&offers[0]).with_aggregate(uri("rtsp://example.com/other/"));
    let refused = bench.server.respond(*request, other, bench.now);
    assert!(matches!(
        refused,
        Err(ServerError::Answer(AnswerError::Aggregate))
    ));
    // Two spellings of one URI, §4.2.
    let same = set_up(&offers[0]).with_aggregate(uri("RTSP://EXAMPLE.com:554/movie/"));
    bench.server.respond(*request, same, bench.now).unwrap();
    bench.responses(1);
    let play_it = format!("PLAY rtsp://Example.COM:554/movie/ RTSP/2.0\nCSeq: 1\nSession: {id}");
    assert_eq!(bench.ask(1, &play_it).status, 200);
    assert_eq!(
        bench.server.state(session),
        Some(rtsp_runtime::v2::SessionState::Play)
    );
    // A fragment of the aggregate names no other resource.
    let more = format!("{}Session: {id}\n", setup(2, TCP));
    bench.ask(
        1,
        &format!("PAUSE {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}"),
    );
    bench.send(1, &more);
    let events = bench.events();
    let ServerEvent::Setup {
        request, offers, ..
    } = &events[0]
    else {
        panic!()
    };
    let part = set_up(&offers[0]).with_aggregate(uri("rtsp://example.com/movie/#part"));
    bench.server.respond(*request, part, bench.now).unwrap();
    bench.responses(1);
    // The path is case-sensitive, and another port is another server.
    for other in [
        "rtsp://example.com/Movie/",
        "rtsp://example.com:8554/movie/",
        "rtsps://example.com/movie/",
    ] {
        let got = bench.ask(
            1,
            &format!("PAUSE {other} RTSP/2.0\nCSeq: 1\nSession: {id}"),
        );
        assert_eq!(got.status, 404, "{other}");
    }
}

/// App. A.6: the URI of the only stream may be the aggregate too, and then no other fits in.
#[test]
fn a_session_whose_aggregate_is_its_stream_stays_alone() {
    let mut bench = Bench::connected();
    bench.send(1, &setup(0, TCP));
    let events = bench.events();
    let ServerEvent::Setup {
        request, offers, ..
    } = &events[0]
    else {
        panic!()
    };
    let answer = set_up(&offers[0]).with_aggregate(uri(&track(0)));
    bench.server.respond(*request, answer, bench.now).unwrap();
    let id = one(bench.responses(1)).session().unwrap().to_owned();
    let got = bench.ask(1, &format!("{}Session: {id}\n", setup(1, TCP)));
    assert_eq!(got.status, 459);
    let got = bench.ask(
        1,
        &format!("PLAY {} RTSP/2.0\nCSeq: 1\nSession: {id}", track(0)),
    );
    assert_eq!(got.status, 200);
}

/// An answer to another question, or to none.
#[test]
fn an_answer_has_to_fit_its_request() {
    let mut bench = Bench::connected();
    bench.send(1, &format!("DESCRIBE {MOVIE} RTSP/2.0\nCSeq: 1"));
    let request = ticket(&bench.events()[0]).unwrap();
    for other in [
        ServerAnswer::from(OptionsAnswer::new()),
        play().into(),
        position().into(),
    ] {
        let refused = bench.server.respond(request, other, bench.now);
        assert!(matches!(
            refused,
            Err(ServerError::Answer(AnswerError::WrongKind))
        ));
    }
    assert_eq!(bench.responses(1), []);
    let answer = DescribeAnswer::new("application/sdp", "v=0").unwrap();
    let answer = answer.with_allow([Method::Describe]).unwrap();
    bench.server.respond(request, answer, bench.now).unwrap();
    let got = one(bench.responses(1));
    assert_eq!((got.status, got.header("Allow")), (200, Some("DESCRIBE")));
}

/// A response cannot be one to a request of the server, which sends none yet.
#[test]
fn a_response_is_passed_over_and_told() {
    let mut bench = Bench::connected();
    bench.feed(1, b"RTSP/2.0 200 OK\r\nCSeq: 1\r\nContent-Length: 2\r\n\r\nabOPTIONS * RTSP/2.0\r\nCSeq: 1\r\n\r\n");
    assert_eq!(one(bench.responses(1)).status, 200);
    let events = bench.events();
    assert!(
        matches!(&events[..], [ServerEvent::Damage { .. }]),
        "{events:?}"
    );
}
