//! Whose a session is (RFC 7826 §21.1), what a client may hold before the server knows it, how many
//! sessions a connection answers for, and which of them are alive.

use core::time::Duration;

use broadcast_auth::{Credentials, Verifier};
use rtsp_runtime::v2::{
    ErrorAnswer, Rtsp2ServerTimings, Security, ServerConfig, ServerEvent, SessionAccess,
    SessionHandle, SessionState, StreamHandle,
};
use rtsp_runtime::{InterleavedFrame, StatusCode};

use super::bench::{
    Bench, Got, MOVIE, PEER, SDP, config, conn, counted, limits, movie, setup, ticket, track,
};

const TCP: &str = "RTP/AVP/TCP;unicast;interleaved=0-1";

/// A server behind a proxy that has authenticated the users.
fn by_user() -> ServerConfig {
    let trusted = vec!["192.0.2.0/24".parse().unwrap()];
    config().with_verifier(Verifier::forwarded_from("X-User", None, trusted))
}

fn as_user(user: &str, text: &str) -> String {
    format!("{}\nX-User: {user}\n", text.trim_end())
}

fn request(method: &str, id: &str) -> String {
    format!("{method} {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}")
}

const IN_SESSION: [&str; 6] = [
    "OPTIONS",
    "PLAY",
    "PAUSE",
    "GET_PARAMETER",
    "SET_PARAMETER",
    "TEARDOWN",
];

/// §21.1: "only allow the authenticated client creating the session to access that session", and
/// nobody else learns that there is one.
#[test]
fn a_session_belongs_to_the_user_who_made_it() {
    let mut bench = Bench::new(by_user());
    bench.accept(1);
    bench.accept(2);
    let made = bench.ask(1, &as_user("alice", &setup(0, TCP)));
    let id = made.session().unwrap().to_owned();
    let session = bench.server.sessions().next().unwrap();
    assert_eq!(
        bench
            .ask(1, &as_user("alice", &request("PLAY", &id)))
            .status,
        200
    );
    let heard = bench.server.last_heard(session);
    bench.wait(Duration::from_secs(1));
    bench.seen.clear();
    let again = format!("{}Session: {id}", setup(1, TCP));
    let mut texts: Vec<_> = IN_SESSION.map(|method| request(method, &id)).into();
    texts.push(again);
    // From another connection, and from the one that Alice uses too.
    for number in [1, 2] {
        for text in &texts {
            let known = bench.ask(number, &as_user("bob", text));
            let unknown = bench.ask(number, &as_user("bob", &text.replace(&id, "never")));
            assert_eq!(known.status, 454, "{text}");
            assert_eq!(known, unknown, "{text}");
        }
    }
    let only_refused = |event: &ServerEvent| matches!(event, ServerEvent::Refused { .. });
    assert!(bench.seen.iter().all(only_refused), "{:?}", bench.seen);
    assert_eq!(bench.server.state(session), Some(SessionState::Play));
    assert_eq!(bench.server.connection(session), Some(conn(1)));
    assert_eq!(bench.server.last_heard(session), heard);
    // Alice may come from anywhere.
    let pause = bench.ask(2, &as_user("alice", &request("PAUSE", &id)));
    assert_eq!(pause.status, 200);
}

/// The first request of a pipeline may be Alice's and the second Bob's when a proxy puts them on one
/// connection.
#[test]
fn a_pipeline_belongs_to_a_user() {
    let mut bench = Bench::new(by_user());
    bench.accept(1);
    let first = format!("{}Pipelined-Requests: 7", setup(0, TCP));
    let play = format!("PLAY {MOVIE} RTSP/2.0\nCSeq: 1\nPipelined-Requests: 7");
    let alice = bench.ask(1, &as_user("alice", &first));
    assert_eq!(bench.ask(1, &as_user("bob", &play)).status, 454);
    let bob = bench.ask(1, &as_user("bob", &first));
    assert_ne!(alice.session(), bob.session());
    for (user, of) in [("alice", &alice), ("bob", &bob)] {
        let got = bench.ask(1, &as_user(user, &play));
        assert_eq!((got.status, got.session()), (200, of.session()), "{user}");
    }
    // The end of one leaves the other's binding.
    let teardown = request("TEARDOWN", alice.session().unwrap());
    assert_eq!(bench.ask(1, &as_user("alice", &teardown)).status, 200);
    assert_eq!(bench.ask(1, &as_user("alice", &play)).status, 454);
    assert_eq!(bench.ask(1, &as_user("bob", &play)).status, 200);
}

/// Every question says who asks.
#[test]
fn the_host_knows_who_asks() {
    let mut bench = Bench::new(by_user());
    bench.accept(1);
    let made = bench.ask(1, &as_user("alice", &setup(0, TCP)));
    let id = made.session().unwrap().to_owned();
    for text in [
        &*format!("OPTIONS {MOVIE} RTSP/2.0\nCSeq: 1"),
        &*format!("DESCRIBE {MOVIE} RTSP/2.0\nCSeq: 1"),
        &*request("PLAY", &id),
        &*(request("PLAY", &id) + "\nRequire: a.b"),
        &*request("PAUSE", &id),
        &*(request("GET_PARAMETER", &id) + "\nMedia-Range:"),
    ] {
        bench.ask(1, &as_user("alice", text));
    }
    let mut asked = 0;
    for event in &bench.seen {
        let from = match event {
            ServerEvent::Options { from, .. }
            | ServerEvent::Describe { from, .. }
            | ServerEvent::Setup { from, .. }
            | ServerEvent::Play { from, .. }
            | ServerEvent::PlayRefused { from, .. }
            | ServerEvent::Pause { from, .. }
            | ServerEvent::GetParameter { from, .. } => from,
            other => panic!("{other:?}"),
        };
        assert_eq!(from.user(), Some("alice"));
        assert_eq!(from.peer(), PEER.parse().unwrap());
        asked += 1;
    }
    assert_eq!(asked, 7);
    let session = bench.server.sessions().next().unwrap();
    assert_eq!(bench.server.owner(session).unwrap().user(), Some("alice"));
    // A request that is refused has at least an address.
    bench.seen.clear();
    bench.ask(1, "OPTIONS * RTSP/2.0\nCSeq: 1");
    let [ServerEvent::Refused { peer, status, .. }] = &bench.seen[..] else {
        panic!("{:?}", bench.seen)
    };
    assert_eq!((*peer, status.code()), (PEER.parse().unwrap(), 401));
}

/// Without a verifier whoever knows the identifier has the session, unless it is tied to an address,
/// or the host minds.
#[test]
fn without_users_the_identifier_or_the_address_decides() {
    let elsewhere = "192.0.2.54:40000";
    let mapped = "[::ffff:192.0.2.53]:50000";
    for (access, wanted) in [
        (SessionAccess::AnyAddress, 200),
        (SessionAccess::SameAddress, 454),
    ] {
        let mut bench = Bench::new(config().with_session_access(access));
        bench.accept(1);
        bench.accept_from(2, elsewhere, Security::Plain);
        bench.accept_from(3, mapped, Security::Plain);
        let (session, id) = bench.ready(1, 1);
        assert_eq!(bench.server.owner(session).unwrap().user(), None);
        for method in ["PLAY", "PAUSE"] {
            let got = bench.ask(2, &request(method, &id));
            assert_eq!(got.status, wanted, "{access} {method}");
        }
        // The same address, another port, written another way.
        assert_eq!(bench.ask(3, &request("PLAY", &id)).status, 200);
        assert_eq!(bench.ask(2, &request("TEARDOWN", &id)).status, wanted);
    }
    // The host sees the peer beside the owner, and can refuse by itself.
    let mut bench = Bench::connected();
    bench.accept_from(2, elsewhere, Security::Plain);
    let (session, id) = bench.playing(1, 1);
    bench.send(2, &request("PAUSE", &id));
    let event = bench.next_event().unwrap();
    let ServerEvent::Pause { from, .. } = &event else {
        panic!("{event:?}")
    };
    assert_ne!(
        from.peer().ip(),
        bench.server.owner(session).unwrap().peer().ip()
    );
    let refusal = ErrorAnswer::new(StatusCode::Forbidden).unwrap();
    let request = ticket(&event).unwrap();
    bench.server.respond(request, refusal, bench.now).unwrap();
    assert_eq!(bench.responses(2)[0].status, 403);
    assert_eq!(bench.server.state(session), Some(SessionState::Play));
}

/// All who have the token are one user.
#[test]
fn a_bearer_token_names_nobody() {
    let token = Verifier::new(Credentials::bearer("token"), "movies").unwrap();
    let mut bench = Bench::new(config().with_verifier(token));
    bench.accept_from(1, PEER, Security::Tls);
    bench.accept_from(2, "192.0.2.54:1", Security::Tls);
    let with = |text: &str| format!("{}\nAuthorization: Bearer token\n", text.trim_end());
    let made = bench.ask(1, &with(&setup(0, TCP)));
    let play = request("PLAY", made.session().unwrap());
    assert_eq!(bench.ask(2, &with(&play)).status, 200);
    let session = bench.server.sessions().next().unwrap();
    assert_eq!(bench.server.owner(session).unwrap().user(), None);
}

// --- How many ---------------------------------------------------------------

fn at_most(per_connection: usize) -> ServerConfig {
    let bounds = limits()
        .with_engine(limits().engine.with_max_sessions(20))
        .with_max_sessions_per_connection(per_connection);
    counted(ServerConfig::new(bounds, Rtsp2ServerTimings::rfc7826()).unwrap())
}

/// A second connection that names the sessions of the first takes their control, not their weight.
#[test]
fn naming_a_session_elsewhere_makes_no_room() {
    let mut bench = Bench::new(at_most(2));
    bench.accept(1);
    bench.accept(2);
    let mut ids = Vec::new();
    for _ in 0..2 {
        let (session, id) = bench.ready(1, 1);
        assert_eq!(bench.ask(2, &request("PLAY", &id)).status, 200);
        assert_eq!(bench.server.connection(session), Some(conn(2)));
        ids.push(id);
    }
    // The first made two, the second has two.
    assert_eq!(bench.ask(1, &setup(0, TCP)).status, 503);
    assert_eq!(bench.ask(2, &setup(0, TCP)).status, 503);
    // One that a connection both made and controls counts once.
    assert_eq!(bench.ask(1, &request("PLAY", &ids[0])).status, 200);
    assert_eq!(bench.ask(1, &setup(0, TCP)).status, 503);
    assert_eq!(bench.ask(2, &setup(0, TCP)).status, 200);
    // Whoever ends a session makes room at both.
    assert_eq!(bench.ask(2, &request("TEARDOWN", &ids[0])).status, 200);
    assert_eq!(bench.ask(1, &setup(0, TCP)).status, 200);
    assert_eq!(bench.server.sessions().count(), 3);
}

/// A client that comes back over a new connection can have its sessions, more of them than it could
/// make there.
#[test]
fn taking_over_a_session_is_never_refused() {
    let mut bench = Bench::new(at_most(1));
    (1..=3).for_each(|number| bench.accept(number));
    let ids = [bench.ready(1, 1).1, bench.ready(2, 1).1];
    for number in [1, 2] {
        bench.server.on_closed(conn(number), bench.now).unwrap();
    }
    for id in &ids {
        assert_eq!(bench.ask(3, &request("PAUSE", id)).status, 200);
    }
    assert_eq!(bench.ask(3, &setup(0, TCP)).status, 503);
}

// --- Which are alive --------------------------------------------------------

fn stream_of(bench: &Bench, session: SessionHandle) -> StreamHandle {
    bench.server.streams(session)[0].0
}

#[test]
fn the_server_knows_when_it_heard_of_a_session() {
    let mut bench = Bench::connected();
    let (session, id) = bench.ready(1, 1);
    bench.accept(2);
    let made = bench.now;
    assert_eq!(bench.server.last_heard(session), Some(made));
    let mut heard_after = |act: &dyn Fn(&mut Bench)| {
        bench.wait(Duration::from_secs(1));
        act(&mut bench);
        bench.serve();
        let heard = bench.server.last_heard(session).unwrap();
        bench.now.saturating_duration_since(heard) == Duration::ZERO
    };
    let frame = |channel: u8| {
        let frame = InterleavedFrame {
            channel,
            payload: vec![0; 8].into(),
        };
        frame.to_bytes().unwrap()
    };
    // §10.5: a request that names the session, RTCP, and nothing else.
    assert!(heard_after(&|bench| {
        bench.send(1, &request("PLAY", &id));
    }));
    assert!(heard_after(&|bench| {
        bench.send(2, &(request("GET_PARAMETER", &id) + "\nRequire: a.b"));
    }));
    assert!(heard_after(&|bench| bench.feed(1, &frame(1))));
    assert!(!heard_after(&|bench| bench.feed(1, &frame(0))), "RTP");
    assert!(!heard_after(&|bench| bench.feed(1, &frame(9))));
    assert!(!heard_after(&|bench| bench.feed(2, &frame(1))));
    assert!(!heard_after(
        &|bench| bench.send(1, "OPTIONS * RTSP/2.0\nCSeq: 1")
    ));
    assert!(!heard_after(&|bench| {
        let stream = stream_of(bench, session);
        bench.server.send_rtp(stream, b"media").unwrap();
    }));
    assert!(heard_after(&|bench| {
        let now = bench.now;
        bench.server.mark_alive(session, now).unwrap();
    }));
    let now = bench.now;
    bench.server.forget(session, now).unwrap();
    assert_eq!(bench.server.last_heard(session), None);
    assert!(bench.server.mark_alive(session, now).is_err());
}

// --- Before the server knows the client -------------------------------------

/// The head is enough for a refusal, and the body behind it is passed over.
#[test]
fn a_stranger_is_refused_by_the_head() {
    let mut bench = Bench::new(by_user());
    bench.accept(1);
    let body = 100_000;
    let head = format!(
        "SET_PARAMETER {MOVIE} RTSP/2.0\r\nCSeq: 1\r\nContent-Length: {body}\r\n\
         Content-Type: text/parameters\r\n\r\n"
    );
    bench.feed(1, head.as_bytes());
    let got = bench.responses(1);
    assert_eq!(got.iter().map(|got| got.status).collect::<Vec<_>>(), [401]);
    // What looks like a request in the body is none, and the next message is found.
    let decoy = "OPTIONS * RTSP/2.0\r\nCSeq: 2\r\nX-User: alice\r\n\r\n";
    let mut rest = decoy.repeat(body / decoy.len()).into_bytes();
    rest.resize(body, b'x');
    for piece in rest.chunks(1000) {
        bench.feed(1, piece);
        assert_eq!(bench.responses(1), []);
    }
    let next = bench.ask(1, "OPTIONS * RTSP/2.0\nCSeq: 3\nX-User: alice");
    assert_eq!((next.status, next.cseq()), (200, 3));
}

/// The same body from somebody the server knows is read before the answer.
#[test]
fn a_known_client_is_answered_after_the_body() {
    let mut bench = Bench::new(by_user());
    bench.accept(1);
    let head = format!(
        "DESCRIBE {MOVIE} RTSP/2.0\r\nCSeq: 1\r\nX-User: alice\r\nContent-Length: 4\r\n\r\n"
    );
    bench.feed(1, head.as_bytes());
    assert!(bench.events().is_empty());
    bench.feed(1, b"body");
    bench.serve();
    let got = bench.responses(1);
    assert_eq!((got[0].status, &*got[0].body), (200, SDP.as_bytes()));
}

/// §18.53: a delay and a time, and no more than that comes back.
#[test]
fn a_timestamp_is_a_number() {
    let mut bench = Bench::connected();
    let ask = |bench: &mut Bench, value: &str| {
        bench.ask(
            1,
            &format!("OPTIONS * RTSP/2.0\nCSeq: 1\nTimestamp: {value}"),
        )
    };
    let got = ask(&mut bench, "12.5");
    assert_eq!((got.status, got.header("Timestamp")), (200, Some("12.5")));
    for wrong in ["x", "1.2.3", &"9".repeat(40_000)] {
        let got = ask(&mut bench, wrong);
        assert_eq!((got.status, got.header("Timestamp")), (400, None));
    }
}

/// While the host does not write what there is, there is no more of the same.
#[test]
fn a_slow_host_gets_one_100() {
    let mut bench = Bench::connected();
    for cseq in 1..=3 {
        bench.send(1, &format!("DESCRIBE {MOVIE} RTSP/2.0\nCSeq: {cseq}"));
    }
    for _ in 0..100 {
        bench.wait(Duration::from_secs(5));
    }
    let numbers = |got: Vec<Got>| {
        assert!(got.iter().all(|got| got.status == 100));
        got.iter().map(Got::cseq).collect::<Vec<_>>()
    };
    assert_eq!(numbers(bench.responses(1)), [1, 2, 3]);
    // It is up to date again, so the next ones go out.
    bench.wait(Duration::from_secs(5));
    assert_eq!(numbers(bench.responses(1)), [1, 2, 3]);
}

/// Some of them are written: the rest is still to come, and no more.
#[test]
fn a_host_that_is_half_way_gets_no_more() {
    let mut bench = Bench::connected();
    for cseq in 1..=3 {
        bench.send(1, &format!("DESCRIBE {MOVIE} RTSP/2.0\nCSeq: {cseq}"));
    }
    bench.wait(Duration::from_secs(5));
    assert!(bench.server.poll(bench.now).is_some());
    bench.wait(Duration::from_secs(5));
    assert_eq!(bench.responses(1).len(), 2);
}

/// §18.51 and §18.33: what goes into a final answer has no place in a 100.
#[test]
fn a_100_has_nothing_but_its_number_and_the_time() {
    let mut bench = Bench::connected();
    bench.send(
        1,
        &format!(
            "{}Supported: play.basic\nProxy-Supported: a.b\nPipelined-Requests: 5\nTimestamp: 1\n",
            setup(0, TCP)
        ),
    );
    bench.wait(Duration::from_secs(5));
    let got = bench.responses(1).remove(0);
    let mut names: Vec<_> = got.headers.iter().map(|(name, _)| &**name).collect();
    names.sort_unstable();
    names.retain(|name| !matches!(*name, "Date" | "Server" | "Content-Length"));
    assert_eq!((got.status, &*names), (100, &["CSeq", "Timestamp"][..]));
    bench.serve();
    let got = bench.responses(1).remove(0);
    for name in ["Supported", "Proxy-Supported", "Pipelined-Requests"] {
        assert!(got.header(name).is_some(), "{name}: {got:?}");
    }
}

// --- What an event shows ----------------------------------------------------

/// The query of a signed URL is a credential.
#[test]
fn an_event_does_not_print_a_query() {
    let mut bench = Bench::connected();
    let signed = |uri: &str| format!("{uri}?exp=1&sig=c2VjcmV0");
    let text = setup(0, TCP).replace(&track(0), &signed(&track(0)));
    bench.send(1, &text);
    bench.send(1, &format!("DESCRIBE {} RTSP/2.0\nCSeq: 1", signed(MOVIE)));
    bench.send(1, &format!("OPTIONS {} RTSP/2.0\nCSeq: 1", signed(MOVIE)));
    let text = format!(
        "GET_PARAMETER {} RTSP/2.0\nCSeq: 1\nMedia-Range:",
        signed(MOVIE)
    );
    bench.send(1, &text);
    let mut seen = 0;
    while let Some(event) = bench.next_event() {
        let printed = format!("{event:?}");
        assert!(!printed.contains("c2VjcmV0"), "{printed}");
        assert!(printed.contains("example.com/movie/"), "{printed}");
        let (ServerEvent::Setup { uri: of, .. }
        | ServerEvent::Describe { uri: of, .. }
        | ServerEvent::Options { uri: of, .. }
        | ServerEvent::GetParameter { uri: of, .. }) = &event
        else {
            panic!("{event:?}")
        };
        assert_eq!(of.query(), Some("exp=1&sig=c2VjcmV0"));
        assert_eq!(of.url(), &of.clone().into_url());
        seen += 1;
        let (request, answer) = movie(&bench.server, &event).unwrap();
        bench.server.respond(request, answer, bench.now).unwrap();
    }
    assert_eq!(seen, 4);
}
