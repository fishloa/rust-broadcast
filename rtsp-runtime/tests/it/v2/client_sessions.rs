//! Pipelining, the pairing of answers, and what an answer says about its session
//! (RFC 7826 §12, §13.7.1, §18.20, §18.33, §18.49, §18.54).

use broadcast_core::damage::{Damage, DamageKind, DamagePolicy, Disposition};
use rtsp_runtime::v2::{
    CSeq, ClientError, Event, HeaderName, ParameterRequest, PipelineId, PlayRequest, RequestId,
    Security, SessionEnd, SessionKey, SessionState, Startup,
};
use rtsp_runtime::{Method, StatusCode};

use super::host::{
    Host, SERVER, Sent, answer, config, interleaved, limits, setup_headers, track, uri,
};

const ID: &str = "abcdefgh";
const PLAYING: &str = "Session: abcdefgh\nRange: npt=0-\nSeek-Style: RAP";

fn play(host: &mut Host, session: SessionKey) -> RequestId {
    host.client
        .play(session, &uri(SERVER), PlayRequest::new(), host.now)
        .unwrap()
}

/// SETUP, SETUP, PLAY without an answer: the session, the requests, and what was written.
fn pipeline(host: &mut Host) -> (SessionKey, [RequestId; 3], Vec<Sent>) {
    let session = host.client.open(Startup::Pipelined).unwrap();
    let requests = [
        host.setup(session, 0),
        host.setup(session, 1),
        play(host, session),
    ];
    let sent = host.sent();
    (session, requests, sent)
}

fn answered(event: &Event) -> (RequestId, u16) {
    let Event::Response {
        request, answer, ..
    } = event
    else {
        panic!("{event:?}");
    };
    (*request, answer.status().code())
}

fn damage(events: &[Event]) -> Vec<(DamageKind, &'static str)> {
    let reports = events.iter().filter_map(|event| match event {
        Event::Damage(damage) => Some((damage.kind(), damage.what())),
        _ => None,
    });
    reports.collect()
}

const SESSION: (DamageKind, &str) = (DamageKind::MetadataSkipped, "Session");
const UNPAIRED: (DamageKind, &str) = (DamageKind::MetadataSkipped, "RTSP response");
const NO_TRANSPORT: (DamageKind, &str) = (DamageKind::TrackDropped, "Transport");

#[test]
fn a_pipeline_has_one_identifier_and_every_pipeline_another() {
    let mut host = Host::connected();
    let mut identifiers = Vec::new();
    for _ in 0..3 {
        let (_, _, sent) = pipeline(&mut host);
        let ids: Vec<_> = sent
            .iter()
            .map(|r| r.header("Pipelined-Requests"))
            .collect();
        assert!(
            ids[0].is_some() && ids.iter().all(|id| *id == ids[0]),
            "{ids:?}"
        );
        assert!(
            sent.iter()
                .all(|request| request.header("Session").is_none())
        );
        identifiers.push(ids[0].unwrap().to_owned());
    }
    identifiers.dedup();
    assert_eq!(identifiers.len(), 3);
}

#[test]
fn numbers_grow_by_one_and_start_again_on_a_new_connection() {
    let config = config(SERVER)
        .with_first_cseq(CSeq::new(40).unwrap())
        .with_first_pipeline_id(PipelineId::new(7).unwrap());
    let mut host = Host::new(config);
    for _ in 0..2 {
        host.connect(Security::Plain);
        let (_, _, sent) = pipeline(&mut host);
        let cseqs: Vec<_> = sent.iter().map(Sent::cseq).collect();
        assert_eq!(cseqs, [40, 41, 42]);
        assert_eq!(sent[0].header("Pipelined-Requests"), Some("7"));
        host.client.on_closed().unwrap();
    }
}

#[test]
fn the_session_header_replaces_the_pipeline_once_the_identifier_is_known() {
    let mut host = Host::connected();
    let (session, _, sent) = pipeline(&mut host);
    host.answer(sent[0].cseq(), 200, &setup_headers(ID, 0));
    assert_eq!(host.client.session_id(session).unwrap().as_str(), ID);
    host.client.pause(session, &uri(SERVER), host.now).unwrap();
    let pause = host.sent_one();
    assert_eq!(pause.header("Session"), Some(ID));
    assert_eq!(pause.header("Pipelined-Requests"), None);
}

#[test]
fn a_failed_setup_in_a_pipeline_leaves_the_play_and_says_what_became_of_each() {
    let mut host = Host::connected();
    let (session, requests, sent) = pipeline(&mut host);
    host.answer(sent[0].cseq(), 200, &setup_headers(ID, 0));
    host.answer(sent[1].cseq(), 461, &format!("Session: {ID}"));
    host.answer(sent[2].cseq(), 200, PLAYING);
    let told: Vec<_> = host.news().iter().map(answered).collect();
    assert_eq!(
        told,
        [(requests[0], 200), (requests[1], 461), (requests[2], 200)]
    );
    assert_eq!(host.client.state(session), Some(SessionState::Play));
    assert_eq!(host.client.streams(session), [track(0)]);
    assert_eq!(host.sent(), [], "no PAUSE of its own accord");
}

/// The first SETUP fails, and the second one creates the session (§18.33).
#[test]
fn the_first_successful_setup_names_the_session() {
    let mut host = Host::connected();
    let (session, _, sent) = pipeline(&mut host);
    host.answer(sent[0].cseq(), 404, "");
    assert_eq!(host.client.session_id(session), None);
    host.answer(sent[1].cseq(), 200, &setup_headers(ID, 2));
    host.answer(sent[2].cseq(), 200, PLAYING);
    assert_eq!(host.client.session_id(session).unwrap().as_str(), ID);
    assert_eq!(host.client.streams(session), [track(1)]);
    assert_eq!(host.client.state(session), Some(SessionState::Play));
}

/// Without any successful SETUP the PLAY gets a 454, which is not about a session of ours.
#[test]
fn a_pipeline_of_failures_can_be_tried_again() {
    let mut host = Host::connected();
    let (session, _, sent) = pipeline(&mut host);
    host.answer(sent[0].cseq(), 404, "");
    host.answer(sent[1].cseq(), 404, "");
    host.answer(sent[2].cseq(), 454, "");
    assert_eq!(host.news().len(), 3, "and no SessionEnded");
    assert_eq!(host.client.state(session), Some(SessionState::Init));
    host.setup(session, 0);
    assert!(host.sent_one().header("Pipelined-Requests").is_some());
}

/// A server works in the order of the requests, so the order of the answers makes no difference
/// (§12, §18.20).
#[test]
fn answers_in_any_order_give_the_same_session() {
    let orders = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    for order in orders {
        let mut host = Host::connected();
        let (session, requests, sent) = pipeline(&mut host);
        for index in order {
            let headers = match index {
                0 => setup_headers(ID, 0),
                1 => setup_headers(ID, 2),
                _ => PLAYING.to_owned(),
            };
            host.answer(sent[index].cseq(), 200, &headers);
        }
        let events = host.events();
        let told: Vec<_> = events.iter().map(answered).collect();
        let expected = order.map(|index| (requests[index], 200));
        assert_eq!(told, expected, "{order:?}");
        assert_eq!(
            host.client.state(session),
            Some(SessionState::Play),
            "{order:?}"
        );
        assert_eq!(
            host.client.streams(session),
            [track(0), track(1)],
            "{order:?}"
        );
    }
}

/// PLAY then PAUSE, answered the other way round: the PAUSE was carried out last.
#[test]
fn the_last_request_sent_decides_the_state() {
    let mut host = Host::connected();
    let session = host.ready(ID, 1);
    play(&mut host, session);
    host.client.pause(session, &uri(SERVER), host.now).unwrap();
    let sent = host.sent();
    host.answer(
        sent[1].cseq(),
        200,
        &format!("Session: {ID}\nRange: npt=0-"),
    );
    host.answer(sent[0].cseq(), 200, PLAYING);
    assert_eq!(host.client.state(session), Some(SessionState::Ready));
}

#[test]
fn an_unknown_a_second_and_a_missing_number_are_reported_and_change_nothing() {
    let mut host = Host::connected();
    let session = host.ready(ID, 1);
    play(&mut host, session);
    let cseq = host.sent_one().cseq();
    host.answer(cseq + 1, 200, PLAYING);
    assert_eq!(damage(&host.events()), [UNPAIRED]);
    assert_eq!(host.client.state(session), Some(SessionState::Ready));
    host.receive("RTSP/2.0 200 OK\r\n\r\n");
    host.receive("RTSP/2.0 200 OK\r\nCSeq: soon\r\n\r\n");
    assert_eq!(damage(&host.events()), [UNPAIRED, UNPAIRED]);

    host.answer(cseq, 200, PLAYING);
    assert_eq!(host.events().len(), 1);
    host.answer(cseq, 454, "");
    assert_eq!(damage(&host.events()), [UNPAIRED]);
    assert_eq!(host.client.state(session), Some(SessionState::Play));
}

#[test]
fn an_interim_answer_is_not_the_answer() {
    let mut host = Host::connected();
    let session = host.ready(ID, 1);
    let request = play(&mut host, session);
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 100, "");
    host.answer(cseq, 100, "");
    host.answer(cseq, 200, PLAYING);
    let events = host.events();
    assert!(
        matches!(&events[..], [
            Event::Interim { request: a, status: StatusCode::Continue, .. },
            Event::Interim { request: b, .. },
            Event::Response { request: c, .. },
        ] if [a, b, c] == [&request; 3]),
        "{events:?}"
    );
}

#[test]
fn a_sequential_session_waits_for_its_identifier() {
    let mut host = Host::connected();
    let session = host.client.open(Startup::Sequential).unwrap();
    host.setup(session, 0);
    let second = host
        .client
        .setup(session, &track(1), interleaved(2), host.now);
    assert!(matches!(second, Err(ClientError::SessionIdPending)));
    let sent = host.sent_one();
    assert_eq!(sent.header("Pipelined-Requests"), None);
    host.answer(sent.cseq(), 404, "");
    host.setup(session, 1);
}

#[test]
fn an_answer_without_a_session_ends_it_only_after_a_teardown() {
    let mut host = Host::connected();
    let session = host.ready(ID, 2);
    play(&mut host, session);
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 200, "Range: npt=0-\nSeek-Style: RAP");
    assert_eq!(damage(&host.events()), [SESSION]);
    assert_eq!(host.client.state(session), Some(SessionState::Play));
}

/// §13.7.1: the answer says whether the session is left, even where the tables expect it to be.
#[test]
fn a_stream_teardown_without_a_session_in_the_answer_ends_the_session() {
    let mut host = Host::connected();
    let session = host.ready(ID, 2);
    host.client.teardown(session, &track(0), host.now).unwrap();
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 200, "");
    assert!(matches!(
        host.news()[..],
        [
            Event::Response { .. },
            Event::SessionEnded {
                reason: SessionEnd::TornDown,
                ..
            }
        ]
    ));
}

/// The other way round, as GStreamer does it: a successful TEARDOWN of the whole session destroys it
/// (§13.7.1), whatever the answer names.
#[test]
fn a_session_in_the_answer_does_not_keep_what_was_torn_down() {
    let mut host = Host::connected();
    let session = host.ready(ID, 2);
    host.client
        .teardown(session, &uri(SERVER), host.now)
        .unwrap();
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 200, &format!("Session: {ID}"));
    let events = host.events();
    assert_eq!(damage(&events), [SESSION]);
    assert!(matches!(events.last(), Some(Event::SessionEnded { .. })));
    assert!(matches!(
        host.client.pause(session, &uri(SERVER), host.now),
        Err(ClientError::UnknownSession(ended)) if ended == session
    ));
}

#[test]
fn a_stream_torn_down_gives_its_channels_back() {
    let mut host = Host::connected();
    let session = host.ready(ID, 2);
    host.client.teardown(session, &track(0), host.now).unwrap();
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 200, &format!("Session: {ID}"));
    assert_eq!(host.client.streams(session), [track(1)]);
    assert_eq!(host.client.channel_owner(0), None);
    assert_eq!(host.client.channel_owner(1), None);
    assert_eq!(host.client.channel_owner(2).unwrap().uri(), &track(1));
}

/// A second SETUP that the server puts into a session of its own is no stream of this one.
#[test]
fn an_answer_that_names_another_session_is_not_taken_for_ours() {
    let mut host = Host::connected();
    let (session, _, sent) = pipeline(&mut host);
    host.answer(sent[0].cseq(), 200, &setup_headers(ID, 0));
    host.answer(sent[1].cseq(), 200, &setup_headers("somebody", 2));
    let events = host.events();
    assert_eq!(damage(&events), [SESSION]);
    assert_eq!(events.len(), 3);
    assert_eq!(host.client.session_id(session).unwrap().as_str(), ID);
    assert_eq!(host.client.streams(session), [track(0)]);
    assert_eq!(host.client.channel_owner(2), None);
}

#[test]
fn a_changed_timeout_is_reported_and_ignored() {
    let mut host = Host::connected();
    let session = host.ready(&format!("{ID};timeout=30"), 1);
    host.setup(session, 1);
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 200, &setup_headers(&format!("{ID};timeout=90"), 2));
    assert_eq!(damage(&host.events()), [SESSION]);
    assert_eq!(host.client.session_timeout(session).unwrap().as_secs(), 30);
}

/// The transport of the second answer, and the reports about it.
fn second_setup(transport: &str) -> (Option<String>, Vec<(DamageKind, &'static str)>, Host) {
    let mut host = Host::connected();
    let session = host.ready(ID, 1);
    host.setup(session, 1);
    let cseq = host.sent_one().cseq();
    let properties = "Accept-Ranges: npt\nMedia-Properties: No-Seeking, Immutable, Unlimited";
    host.answer(
        cseq,
        200,
        &format!("Session: {ID}\n{transport}{properties}"),
    );
    // Whatever the header, the server has the stream.
    assert_eq!(host.client.streams(session), [track(0), track(1)]);
    let events = host.events();
    let transport = events.iter().find_map(|event| match event {
        Event::Response { answer, .. } => Some(answer.transport().map(ToString::to_string)),
        _ => None,
    });
    (transport.unwrap(), damage(&events), host)
}

/// §18.54: "The transport protocol identifier, and all parameters, need to be understood [...] if not,
/// the transport specification MUST be ignored."
#[test]
fn a_transport_with_an_unknown_parameter_is_ignored() {
    let (transport, reports, host) =
        second_setup("Transport: RTP/AVP/TCP;unicast;interleaved=2-3;server_port=9\n");
    assert_eq!((transport, reports), (None, vec![NO_TRANSPORT]));
    assert_eq!(host.client.channel_owner(2), None);
}

#[test]
fn a_transport_with_a_broken_known_parameter_is_kept_without_it() {
    let (transport, reports, host) =
        second_setup("Transport: RTP/AVP/TCP;unicast;interleaved=2-3;ssrc=xyz\n");
    assert_eq!(
        transport.as_deref(),
        Some("RTP/AVP/TCP;unicast;interleaved=2-3")
    );
    assert_eq!(reports, [(DamageKind::MetadataSkipped, "Transport")]);
    assert_eq!(host.client.channel_owner(3).unwrap().uri(), &track(1));
}

#[test]
fn a_transport_that_was_not_offered_or_is_missing_cannot_be_received() {
    let (transport, reports, _) = second_setup("Transport: RTP/AVP;unicast;src_addr=\":9\"\n");
    assert_eq!((transport, reports), (None, vec![NO_TRANSPORT]));
    let (transport, reports, _) = second_setup("");
    assert_eq!((transport, reports), (None, vec![NO_TRANSPORT]));
}

#[test]
fn a_channel_in_use_is_not_given_away() {
    let (_, reports, host) = second_setup("Transport: RTP/AVP/TCP;unicast;interleaved=1-2\n");
    assert_eq!(reports, [(DamageKind::TrackDropped, "interleaved channel")]);
    assert_eq!(host.client.channel_owner(1).unwrap().uri(), &track(0));
    assert_eq!(host.client.channel_owner(2).unwrap().uri(), &track(1));
}

/// What the RFC makes mandatory in an answer and is not there is one report each, and playback goes on.
#[test]
fn missing_headers_are_reported() {
    type Make = fn(&mut Host, SessionKey);
    let setup: Make = |host, session| {
        host.setup(session, 1);
    };
    let play: Make = |host, session| {
        play(host, session);
    };
    let pause: Make = |host, session| {
        host.client.pause(session, &uri(SERVER), host.now).unwrap();
    };
    let options: Make = |host, session| {
        let made = host.client.options(Some(session), &uri(SERVER), host.now);
        made.unwrap();
    };
    let transport = "Transport: RTP/AVP/TCP;unicast;interleaved=2-3";
    let live = format!(
        "{transport}\nAccept-Ranges: npt\nMedia-Properties: No-Seeking, Time-Progressing, Time-Duration=0"
    );
    let cases: [(Make, u16, &str, &[&str]); 10] = [
        (
            setup,
            200,
            transport,
            &["Accept-Ranges", "Media-Properties"],
        ),
        (setup, 200, &live, &["Media-Range"]),
        (play, 200, "", &["Range", "Seek-Style"]),
        (pause, 200, "", &["Range"]),
        (options, 200, "", &["Public"]),
        (play, 455, "", &["Allow"]),
        (play, 405, "Allow: PAUSE", &[]),
        (play, 551, "", &["Unsupported"]),
        (play, 302, "", &["Location"]),
        (play, 304, "", &[]),
    ];
    for (make, status, headers, missing) in cases {
        let mut host = Host::connected();
        let session = host.ready(ID, 1);
        make(&mut host, session);
        let cseq = host.sent_one().cseq();
        host.answer(cseq, status, &format!("Session: {ID}\n{headers}"));
        let events = host.events();
        let want: Vec<_> = missing
            .iter()
            .map(|what| (DamageKind::MetadataSkipped, *what))
            .collect();
        assert_eq!(damage(&events), want, "{status} {headers}");
        assert!(events.iter().any(|e| matches!(e, Event::Response { .. })));
    }
}

#[test]
fn requests_the_client_does_not_have_between_two_answers() {
    let mut host = Host::connected();
    let (session, _, sent) = pipeline(&mut host);
    let mut wire = answer(sent[0].cseq(), 200, &setup_headers(ID, 0));
    wire.extend_from_slice(
        b"GET_PARAMETER rtsp://example.com/movie/ RTSP/2.0\r\nCSeq: 5\r\nSession: abcdefgh\r\n\r\n\
          OPTIONS * RTSP/2.0\r\n\r\n",
    );
    wire.extend(answer(sent[1].cseq(), 200, &setup_headers(ID, 2)));
    wire.extend(answer(sent[2].cseq(), 200, PLAYING));
    host.receive(wire);
    let written: Vec<_> = host
        .actions()
        .into_iter()
        .map(|action| match action {
            rtsp_runtime::v2::Action::Write(bytes) => {
                String::from_utf8(bytes.into_bytes()).unwrap()
            }
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(
        written,
        [
            "RTSP/2.0 501 Not Implemented\r\nCSeq: 5\r\nPublic: OPTIONS, PLAY_NOTIFY, REDIRECT, TEARDOWN\r\n\
             Session: abcdefgh\r\nUser-Agent: rtsp-runtime\r\n\r\n",
            "RTSP/2.0 400 Bad Request\r\nUser-Agent: rtsp-runtime\r\n\r\n",
        ]
    );
    let request = (DamageKind::MetadataSkipped, "RTSP request from the server");
    assert_eq!(damage(&host.events()), [request, request]);
    assert_eq!(host.client.state(session), Some(SessionState::Play));
}

#[test]
fn an_answer_in_rtsp_1_0_is_told_apart() {
    let mut host = Host::connected();
    let session = host.client.open(Startup::Pipelined).unwrap();
    let request = host.setup(session, 0);
    let cseq = host.sent_one().cseq();
    host.receive(format!(
        "RTSP/1.0 505 RTSP Version not supported\r\nCSeq: {cseq}\r\n\r\n"
    ));
    assert!(matches!(
        host.events()[..],
        [Event::AnsweredInRtsp1 { request: told, status: StatusCode::RTSPVersionNotSupported, .. }]
            if told == request
    ));
    assert_eq!(host.client.state(session), Some(SessionState::Init));
}

#[test]
fn parameters_in_headers_and_in_a_body() {
    let mut host = Host::connected();
    let session = host.ready(ID, 1);
    let query = ParameterRequest::new()
        .with_query(HeaderName::MediaRange)
        .unwrap()
        .with_query(HeaderName::Range)
        .unwrap();
    host.client
        .get_parameter(Some(session), &uri(SERVER), query, host.now)
        .unwrap();
    let sent = host.sent_one();
    assert_eq!(sent.method, "GET_PARAMETER");
    assert_eq!(sent.header("Media-Range").map(str::trim), Some(""));
    assert_eq!(sent.header("Range").map(str::trim), Some(""));
    assert_eq!(sent.header("Content-Type"), None);
    assert!(
        ParameterRequest::new()
            .with_query(HeaderName::Session)
            .is_err()
    );

    let body = ParameterRequest::new()
        .with_body("text/parameters", "volume: 7\r\n")
        .unwrap();
    host.client
        .set_parameter(None, &uri(SERVER), body, host.now)
        .unwrap();
    let sent = host.sent_one();
    assert_eq!(sent.body, b"volume: 7\r\n");
    assert_eq!(sent.header("Content-Type"), Some("text/parameters"));
    assert_eq!(sent.header("Content-Length"), Some("11"));
    assert_eq!(sent.header("Session"), None);
}

#[test]
fn options_announces_the_configured_features() {
    use rtsp_runtime::v2::{FeatureTag, Supported};
    let tags = Supported::new([FeatureTag::PlayScale]).unwrap();
    let mut host = Host::new(config(SERVER).with_supported(tags));
    host.connect(Security::Plain);
    host.client.options(None, &uri(SERVER), host.now).unwrap();
    let sent = host.sent_one();
    assert_eq!(sent.header("Supported"), Some("play.scale"));
    host.answer(
        sent.cseq(),
        200,
        "Public: OPTIONS, PLAY\nSupported: play.basic",
    );
    let [Event::Response { answer, method, .. }] = &host.events()[..] else {
        panic!("one answer");
    };
    assert_eq!(*method, Method::Options);
    assert_eq!(answer.public(), [Method::Options, Method::Play]);
    assert_eq!(answer.supported().unwrap().tags(), [FeatureTag::PlayBasic]);
}

/// Every bound is the caller's, and a request over it is not sent.
#[test]
fn the_limits_on_sessions_streams_and_requests() {
    let bounds = limits()
        .with_max_sessions(2)
        .with_max_streams(2)
        .with_transport(limits().transport.with_max_pending_requests(3));
    let config = rtsp_runtime::v2::ClientConfig::new(
        &uri(SERVER),
        bounds,
        rtsp_runtime::v2::Rtsp2Timings::rfc7826(),
    );
    let mut host = Host::new(config.unwrap());
    host.connect(Security::Plain);
    let session = host.client.open(Startup::Pipelined).unwrap();
    let other = host.client.open(Startup::Pipelined).unwrap();
    let over = |error: ClientError| match error {
        ClientError::Limit(limit) => (limit.what, limit.limit, limit.value),
        other => panic!("{other:?}"),
    };
    let third = host.client.open(Startup::Pipelined).unwrap_err();
    assert_eq!(over(third), ("sessions", 2, 3));
    host.client.forget(other, host.now).unwrap();
    host.client.open(Startup::Pipelined).unwrap();

    host.setup(session, 0);
    host.setup(session, 1);
    let stream = host
        .client
        .setup(session, &track(2), interleaved(4), host.now);
    assert_eq!(over(stream.unwrap_err()), ("streams in a session", 2, 3));
    play(&mut host, session);
    let fourth = host.client.options(None, &uri(SERVER), host.now);
    assert_eq!(over(fourth.unwrap_err()), ("unanswered requests", 3, 4));
    assert_eq!(host.sent().len(), 3);
}

/// Found by the fuzz target `rtsp2_client`: the room a TEARDOWN makes is there once it has succeeded.
#[test]
fn a_teardown_that_may_fail_makes_no_room_for_a_stream() {
    let most = limits().max_streams;
    let mut host = Host::connected();
    let session = host.ready(ID, u8::try_from(most).unwrap());
    host.client.teardown(session, &track(0), host.now).unwrap();
    let another = |host: &mut Host| {
        host.client
            .setup(session, &track(200), interleaved(100), host.now)
    };
    assert!(matches!(another(&mut host), Err(ClientError::Limit(_))));
    // One that is in the session already takes no room.
    host.client
        .setup(session, &track(1), interleaved(2), host.now)
        .unwrap();
    let sent = host.sent();
    host.answer(sent[0].cseq(), 500, &format!("Session: {ID}"));
    host.answer(sent[1].cseq(), 200, &setup_headers(ID, 2));
    assert_eq!(host.client.streams(session).len(), most);

    host.client.teardown(session, &track(0), host.now).unwrap();
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 200, &format!("Session: {ID}"));
    another(&mut host).unwrap();
}

/// The answer is told even when the policy makes a report about it fatal, and what was not answered
/// is told to be lost.
#[test]
fn a_fatal_report_does_not_swallow_the_answer() {
    let policy = DamagePolicy::default().with_kind(DamageKind::MetadataSkipped, Disposition::Fail);
    let mut host = Host::new(config(SERVER).with_damage_policy(policy));
    host.connect(Security::Plain);
    let (session, requests, sent) = pipeline(&mut host);
    let wire = answer(sent[0].cseq(), 200, &format!("Session: {ID}"));
    let error = host.client.on_data(&wire, host.now).unwrap_err();
    assert!(matches!(
        error,
        ClientError::Connection(rtsp_runtime::Error::Damage(_))
    ));
    let events = host.news();
    assert_eq!(answered(&events[0]), (requests[0], 200));
    let lost: Vec<_> = events[1..]
        .iter()
        .map(|event| match event {
            Event::Lost { request, .. } => *request,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(lost, requests[1..]);
    assert_eq!(host.client.state(session), Some(SessionState::Ready));
    assert!(!host.client.is_connected());
}

#[test]
fn a_damage_report_names_its_cause() {
    let mut host = Host::connected();
    let session = host.ready(ID, 1);
    play(&mut host, session);
    let cseq = host.sent_one().cseq();
    host.answer(
        cseq,
        200,
        &format!("Session: {ID}\nRange: npt=0-\nSeek-Style: R A P"),
    );
    let causes: Vec<_> = host
        .events()
        .into_iter()
        .filter_map(|event| match event {
            Event::Damage(damage) => Damage::cause(&damage).map(|cause| cause.to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(causes.len(), 1, "broken is not also missing: {causes:?}");
}

#[test]
fn a_new_transport_gives_the_old_channels_back() {
    let mut host = Host::connected();
    let session = host.ready(ID, 1);
    host.client
        .setup(session, &track(0), interleaved(6), host.now)
        .unwrap();
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 200, &setup_headers(ID, 6));
    assert_eq!(host.client.streams(session), [track(0)]);
    assert_eq!(host.client.channel_owner(6).unwrap().uri(), &track(0));
    assert_eq!(host.client.channel_owner(0), None);
}

#[test]
fn a_header_with_nothing_usable_is_reported_once_per_element() {
    let mut host = Host::connected();
    let session = host.ready(ID, 1);
    play(&mut host, session);
    let cseq = host.sent_one().cseq();
    host.answer(
        cseq,
        200,
        &format!("{PLAYING}\nRTP-Info: url=a;seq=1, url=b;seq=2"),
    );
    let info = (DamageKind::MetadataSkipped, "RTP-Info");
    assert_eq!(damage(&host.events()), [info, info]);
}

/// A server that gives a second session the identifier of the first has one session, whatever the
/// client calls them: ending one of them on the server ends both, so the client does not keep two. The
/// SETUP that asks for another is refused its identifier, and said so.
#[test]
fn an_identifier_in_use_is_not_given_to_a_second_session() {
    let mut host = Host::connected();
    let first = host.ready(ID, 1);
    let second = host.client.open(Startup::Sequential).unwrap();
    host.setup(second, 1);
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 200, &setup_headers(ID, 2));
    let events = host.events();
    let said = events
        .iter()
        .any(|event| matches!(event, Event::Damage(damage) if damage.what() == "Session"));
    assert!(said, "{events:#?}");
    assert_eq!(
        host.client
            .session_id(first)
            .map(ToString::to_string)
            .as_deref(),
        Some(ID)
    );
    assert_eq!(host.client.session_id(second), None);
    assert_eq!(host.client.state(second), Some(SessionState::Init));
}

#[test]
fn rtp_info_in_the_form_of_1_0_is_read_beside_the_typed_one() {
    const V1: &str = "url=rtsp://example.com/movie/track1?key=hunter2;seq=11156;rtptime=1352206500, \
                      url=rtsp://example.com/movie/track2;seq=7027;rtptime=194161541";
    const V2: &str = "url=\"rtsp://example.com/movie/track1\" ssrc=0A13C760:seq=1;rtptime=2";
    for (value, typed, entries) in [(V1, false, 2), (V2, true, 0), ("junk", false, 0)] {
        let mut host = Host::connected();
        let session = host.ready("abcdefgh12", 2);
        host.events();
        host.client
            .play(session, &uri(SERVER), PlayRequest::new(), host.now)
            .unwrap();
        let cseq = host.sent_one().cseq();
        host.answer(
            cseq,
            200,
            &format!("Session: abcdefgh12\nRTP-Info: {value}"),
        );
        let events = host.events();
        let is_report = |e: &Event| matches!(e, Event::Damage(d) if d.what() == "RTP-Info");
        assert_eq!(events.iter().any(is_report), value == "junk", "{value}");
        let answer = events.into_iter().find_map(|event| match event {
            Event::Response { answer, .. } => Some(answer),
            _ => None,
        });
        let answer = answer.unwrap();
        assert_eq!(answer.rtp_info().is_some(), typed, "{value}");
        assert!(!format!("{answer:?}").contains("hunter2"), "{value}");
        let read = answer.rtp_info_1_0();
        assert_eq!(read.len(), entries, "{value}");
        if let [first, second] = read {
            assert_eq!(
                (first.seq, first.rtptime),
                (Some(11156), Some(1_352_206_500))
            );
            assert_eq!(second.uri, "rtsp://example.com/movie/track2");
        }
    }
}

#[test]
fn rtp_info_in_the_form_of_1_0_is_held_to_the_limits_as_the_typed_one_is() {
    let most = limits().header.max_list_items;
    let streams = |count: usize| {
        let entries =
            (0..count).map(|n| format!("url=rtsp://example.com/movie/t{n};seq={n};rtptime=1"));
        entries.collect::<Vec<_>>().join(", ")
    };
    for (count, kept) in [(most, most), (most + 1, 0)] {
        let mut host = Host::connected();
        let session = host.ready("abcdefgh12", 2);
        host.events();
        host.client
            .play(session, &uri(SERVER), PlayRequest::new(), host.now)
            .unwrap();
        let cseq = host.sent_one().cseq();
        let value = streams(count);
        host.answer(
            cseq,
            200,
            &format!("Session: abcdefgh12\nRTP-Info: {value}"),
        );
        let events = host.events();
        let is_report = |e: &Event| matches!(e, Event::Damage(d) if d.what() == "RTP-Info");
        assert_eq!(events.iter().any(is_report), kept == 0, "{count} streams");
        let answer = events.into_iter().find_map(|event| match event {
            Event::Response { answer, .. } => Some(answer),
            _ => None,
        });
        assert_eq!(
            answer.unwrap().rtp_info_1_0().len(),
            kept,
            "{count} streams"
        );
    }
}
