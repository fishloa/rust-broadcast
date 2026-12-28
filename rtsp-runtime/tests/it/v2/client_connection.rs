//! What happens to requests and sessions when a connection ends, and on the next one
//! (RFC 7826 §10.1, §10.3, §10.4, §18.12).

use core::time::Duration;

use broadcast_core::damage::DamageKind;
use rtsp_runtime::Method;
use rtsp_runtime::v2::{
    Action, ClientError, Disconnect, Event, InterleavedChannels, PlayRequest, RequestId, Security,
    SessionState, Startup,
};

use super::host::{Host, SERVER, config, setup_headers, track, uri};

const ID: &str = "abcdefgh";
const OTHER: &str = "ijklmnop";
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(10);

fn lost(events: &[Event]) -> Vec<(RequestId, Method)> {
    let lost = events.iter().filter_map(|event| match event {
        Event::Lost {
            request, method, ..
        } => Some((*request, method.clone())),
        _ => None,
    });
    lost.collect()
}

#[test]
fn nothing_is_sent_without_a_connection() {
    let mut host = Host::new(config(SERVER));
    let session = host.client.open(Startup::Pipelined).unwrap();
    let options = host.client.options(None, &uri(SERVER), host.now);
    assert!(matches!(options, Err(ClientError::NotConnected)));
    assert!(matches!(
        host.client.send_frame(1, b"rtcp"),
        Err(ClientError::NotConnected)
    ));
    assert!(matches!(
        host.client.on_data(b"$", host.now),
        Err(ClientError::NotConnected)
    ));
    assert_eq!(host.client.next_deadline(), None);
    assert_eq!(host.client.state(session), Some(SessionState::Init));
    host.client.on_closed(host.now);
    host.connect(Security::Plain);
    assert!(matches!(
        host.client.on_connected(Security::Plain, host.now),
        Err(ClientError::AlreadyConnected)
    ));
}

/// §19.3.1: what is about a session made over TLS goes over TLS, whatever the scheme of the server, and
/// the client begins with a keep-alive that names it.
#[test]
fn a_session_made_over_tls_goes_on_over_tls() {
    let mut host = Host::new(config(SERVER));
    host.connect(Security::Tls);
    let session = host.ready(ID, 1);
    host.client.on_closed(host.now);
    for _ in 0..2 {
        let refused = host.client.on_connected(Security::Plain, host.now);
        assert!(matches!(refused, Err(ClientError::TlsRequired)));
        assert!(!host.client.is_connected());
        assert_eq!(host.sent(), []);
    }
    host.connect(Security::Tls);
    assert_eq!(host.sent_one().header("Session"), Some(ID));
    host.client.on_closed(host.now);
    host.client.forget(session, host.now).unwrap();
    // One that was made without may move to TLS and back.
    host.connect(Security::Plain);
    host.ready(OTHER, 1);
    for security in [Security::Tls, Security::Plain] {
        host.client.on_closed(host.now);
        host.connect(security);
        assert_eq!(host.sent_one().header("Session"), Some(OTHER));
    }
}

#[test]
fn sessions_survive_and_unanswered_requests_are_lost_for_good() {
    let mut host = Host::connected();
    let first = host.ready(ID, 2);
    let second = host.ready(OTHER, 1);
    let play = host
        .client
        .play(first, &uri(SERVER), PlayRequest::new(), host.now)
        .unwrap();
    let describe = host
        .client
        .describe(&uri(SERVER), Default::default(), host.now)
        .unwrap();
    host.sent();
    host.client.on_closed(host.now);
    let events = host.events();
    assert_eq!(
        lost(&events),
        [(play, Method::Play), (describe, Method::Describe)]
    );
    assert_eq!(
        events.len(),
        3,
        "the lost requests, and the end of the connection"
    );
    assert!(matches!(events[2], Event::Disconnected(Disconnect::Closed)));
    assert_eq!(host.client.next_deadline(), None);
    assert_eq!(host.client.state(first), Some(SessionState::Ready));
    assert_eq!(host.client.streams(first).len(), 2);

    // One keep-alive per session, and not the PLAY or the DESCRIBE.
    host.wait(Duration::from_secs(1));
    host.connect(Security::Plain);
    let sent = host.sent();
    let mut ids: Vec<_> = sent.iter().map(|r| r.header("Session").unwrap()).collect();
    ids.sort_unstable();
    assert_eq!(ids, [ID, OTHER]);
    assert!(sent.iter().all(|request| request.method == "SET_PARAMETER"));
    for request in &sent {
        host.answer(request.cseq(), 200, "");
    }
    assert!(host.events().is_empty());
    assert_eq!(host.sent(), []);

    // Both go on where they were.
    for session in [first, second] {
        host.client
            .play(session, &uri(SERVER), PlayRequest::new(), host.now)
            .unwrap();
    }
}

#[test]
fn a_session_that_is_gone_is_found_out_by_the_keep_alive() {
    let mut host = Host::connected();
    let session = host.ready(ID, 1);
    host.client.on_closed(host.now);
    let events = host.events();
    assert!(
        matches!(&events[..], [Event::Disconnected(Disconnect::Closed)]),
        "the end of the old connection is its last event: {events:#?}"
    );
    // The session is told on the next connection, which is when the keep-alive finds it gone.
    host.connect(Security::Plain);
    let cseq = host.sent_one().cseq();
    host.answer(cseq, 454, "");
    assert!(matches!(
        host.events()[..],
        [Event::SessionEnded { session: ended, .. }] if ended == session
    ));
}

/// Its pipeline identifier meant something on the old connection only (§18.33).
#[test]
fn a_session_without_an_identifier_begins_anew() {
    let mut host = Host::connected();
    let session = host.client.open(Startup::Pipelined).unwrap();
    host.setup(session, 0);
    host.client
        .play(session, &uri(SERVER), PlayRequest::new(), host.now)
        .unwrap();
    host.sent();
    host.client.on_closed(host.now);
    assert_eq!(lost(&host.events()).len(), 2);
    assert_eq!(host.client.state(session), Some(SessionState::Init));
    host.connect(Security::Plain);
    assert_eq!(host.sent(), [], "there is nothing to keep alive");
    host.setup(session, 0);
    let sent = host.sent_one();
    host.answer(sent.cseq(), 200, &setup_headers(ID, 0));
    assert_eq!(host.client.session_id(session).unwrap().as_str(), ID);
}

#[test]
fn channels_belong_to_the_connection() {
    let mut host = Host::connected();
    host.ready(ID, 1);
    assert_eq!(host.client.channel_owner(0).unwrap().uri(), &track(0));
    host.client.on_closed(host.now);
    host.connect(Security::Plain);
    assert_eq!(host.client.channel_owner(0), None);
}

/// What was written for the old connection is not written to the new one.
#[test]
fn unwritten_requests_do_not_move_to_the_next_connection() {
    let mut host = Host::connected();
    host.client.options(None, &uri(SERVER), host.now).unwrap();
    host.client.on_closed(host.now);
    host.connect(Security::Plain);
    assert_eq!(host.actions(), []);
    assert_eq!(lost(&host.events()).len(), 1);
}

#[test]
fn a_request_without_an_answer_ends_the_connection() {
    let mut host = Host::connected();
    let session = host.ready(ID, 1);
    let request = host.client.options(None, &uri(SERVER), host.now).unwrap();
    host.sent();
    let due = host.now.checked_add(RESPONSE_TIMEOUT).unwrap();
    assert_eq!(host.client.next_deadline(), Some(due));

    host.wait(RESPONSE_TIMEOUT - Duration::from_nanos(1));
    host.client.on_deadline(host.now);
    assert_eq!(host.actions(), []);
    host.wait(Duration::from_nanos(1));
    host.client.on_deadline(host.now);
    let events = host.events();
    assert_eq!(host.actions(), [Action::Close]);
    assert_eq!(lost(&events), [(request, Method::Options)]);
    assert!(matches!(
        events.last(),
        Some(Event::Disconnected(Disconnect::Unresponsive))
    ));
    assert_eq!(host.client.next_deadline(), None);
    assert_eq!(host.client.state(session), Some(SessionState::Ready));
    host.client.on_closed(host.now);
    assert!(host.events().is_empty());
}

/// §10.4: "After receiving a 100 response, the requester SHOULD continue waiting".
#[test]
fn an_interim_answer_starts_the_wait_again() {
    let mut host = Host::connected();
    host.client.options(None, &uri(SERVER), host.now).unwrap();
    let cseq = host.sent_one().cseq();
    for _ in 0..5 {
        host.wait(RESPONSE_TIMEOUT - Duration::from_secs(1));
        host.answer(cseq, 100, "");
        host.client.on_deadline(host.now);
        assert!(host.client.is_connected());
    }
    host.wait(RESPONSE_TIMEOUT);
    host.client.on_deadline(host.now);
    assert!(!host.client.is_connected());
}

#[test]
fn an_answer_that_closes_ends_the_connection_after_it_is_told() {
    let mut host = Host::connected();
    let session = host.ready(ID, 1);
    let play = host
        .client
        .play(session, &uri(SERVER), PlayRequest::new(), host.now)
        .unwrap();
    let options = host.client.options(None, &uri(SERVER), host.now).unwrap();
    let sent = host.sent();
    let mut wire = super::host::answer(
        sent[0].cseq(),
        500,
        &format!("Session: {ID}\nConnection: CLOSE"),
    );
    wire.extend_from_slice(b"$\0\0\x01x");
    host.receive(wire);
    let events = host.events();
    assert!(matches!(&events[0], Event::Response { request, .. } if *request == play));
    assert_eq!(lost(&events[1..]), [(options, Method::Options)]);
    assert!(matches!(
        events[2],
        Event::Disconnected(Disconnect::ServerCloses)
    ));
    assert_eq!(events.len(), 3, "nothing after the end counts: {events:?}");
    assert_eq!(host.actions(), [Action::Close]);
}

/// What was to be written still is, in front of the close.
#[test]
fn giving_up_keeps_the_order_of_the_actions() {
    let mut host = Host::connected();
    host.client.options(None, &uri(SERVER), host.now).unwrap();
    // The timer of the answer starts when the host takes the request to write it (§10.4).
    host.sent_one();
    host.client.send_frame(1, b"rtcp").unwrap();
    host.wait(RESPONSE_TIMEOUT);
    host.client.on_deadline(host.now);
    host.events();
    assert!(matches!(
        host.actions()[..],
        [Action::Send(_), Action::Close]
    ));
}

#[test]
fn an_old_close_does_not_close_the_new_connection() {
    let mut host = Host::connected();
    host.client.options(None, &uri(SERVER), host.now).unwrap();
    host.sent_one();
    host.wait(RESPONSE_TIMEOUT);
    host.client.on_deadline(host.now);
    host.connect(Security::Plain);
    assert_eq!(host.actions(), []);
}

#[test]
fn a_message_cut_off_by_the_end_is_reported() {
    let mut host = Host::connected();
    host.receive("RTSP/2.0 200 OK\r\nCS");
    assert!(host.events().is_empty());
    host.client.on_closed(host.now);
    let events = host.events();
    let [Event::Damage(damage), Event::Disconnected(expected)] = &events[..] else {
        panic!("one report, and the end of the connection: {events:?}");
    };
    assert_eq!(damage.kind(), DamageKind::InputTruncated);
    assert!(matches!(expected, Disconnect::Closed));
}

#[test]
fn numbers_run_out_with_an_error_and_a_new_connection_has_all_of_them() {
    use rtsp_runtime::v2::{CSeq, PipelineId};
    let config = config(SERVER)
        .with_first_cseq(CSeq::new(999_999_998).unwrap())
        .with_first_pipeline_id(PipelineId::new(99_999_999).unwrap());
    let mut host = Host::new(config);
    host.connect(Security::Plain);
    let first = host.client.open(Startup::Pipelined).unwrap();
    let second = host.client.open(Startup::Pipelined).unwrap();
    host.setup(first, 0);
    let channels = InterleavedChannels::new(2, 3).unwrap();
    assert_eq!(channels.rtp(), 2);
    let refused = host
        .client
        .setup(second, &track(1), super::host::interleaved(2), host.now);
    assert!(matches!(
        refused,
        Err(ClientError::NumbersUsedUp("Pipelined-Requests"))
    ));
    host.client.options(None, &uri(SERVER), host.now).unwrap();
    let refused = host.client.options(None, &uri(SERVER), host.now);
    assert!(matches!(refused, Err(ClientError::NumbersUsedUp("CSeq"))));
    assert_eq!(host.sent().len(), 2);
    host.client.on_closed(host.now);
    host.connect(Security::Plain);
    host.setup(second, 0);
    assert_eq!(host.sent_one().cseq(), 999_999_998);
}

#[test]
fn a_frame_goes_out_between_the_messages() {
    let mut host = Host::connected();
    host.client.options(None, &uri(SERVER), host.now).unwrap();
    host.client.send_frame(1, b"rtcp").unwrap();
    host.client.options(None, &uri(SERVER), host.now).unwrap();
    let actions = host.actions();
    let Action::Send(frame) = &actions[1] else {
        panic!("a write");
    };
    assert_eq!(frame.as_slice(), b"$\x01\0\x04rtcp");
    assert_eq!(actions.len(), 3);
    assert!(host.client.send_frame(1, &[0; 65_536]).is_err());
}

/// A SETUP that succeeded without naming the session leaves nothing the next connection can use.
#[test]
fn a_session_the_server_never_named_does_not_outlive_the_connection() {
    let mut host = Host::connected();
    let session = host.client.open(Startup::Pipelined).unwrap();
    host.setup(session, 0);
    let cseq = host.sent_one().cseq();
    let nameless = setup_headers(ID, 0).replace(&format!("Session: {ID}\n"), "");
    host.answer(cseq, 200, &nameless);
    assert_eq!(host.client.state(session), Some(SessionState::Ready));
    host.client.on_closed(host.now);
    assert_eq!(host.client.state(session), Some(SessionState::Init));
    assert!(host.client.streams(session).is_empty());
}

/// The keep-alive in front of it is the client's own business, the request behind it is not.
#[test]
fn a_request_behind_a_keep_alive_is_lost_and_told() {
    let mut host = Host::connected();
    host.ready(ID, 1);
    host.wait(Duration::from_secs(30));
    host.client.on_deadline(host.now);
    let options = host.client.options(None, &uri(SERVER), host.now).unwrap();
    assert_eq!(host.sent().len(), 2);
    host.client.on_closed(host.now);
    let events = host.events();
    assert_eq!(lost(&events), [(options, Method::Options)]);
    assert_eq!(
        events.len(),
        2,
        "the lost request, and the end of the connection"
    );
    assert!(matches!(events[1], Event::Disconnected(Disconnect::Closed)));
}
