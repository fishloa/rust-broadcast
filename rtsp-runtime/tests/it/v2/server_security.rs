//! Who may do what: transports and destinations (RFC 7826 §18.54, §21.2.1), session identifiers (§4.3,
//! §21.1), authentication (§19.1), and what a hostile client can make the server hold.

use core::time::Duration;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use broadcast_auth::{Authenticator, Credentials, DigestLimits, RequestContext, Verifier};
use broadcast_core::Profile;
use rtsp_runtime::v2::{
    Address, AddressPair, AnswerError, Delivery, FeatureTag, Host, Route, Rtsp2ServerTimings,
    Security, Server, ServerConfig, ServerError, ServerEvent, Supported, TransportSpec,
};

use super::bench::{
    Bench, Got, MOVIE, PEER, complete, config, conn, counted, limits, movie, set_up, setup, ticket,
};

const TCP: &str = "RTP/AVP/TCP;unicast;interleaved=0-1";
const PASSWORD: &str = "correct horse";

fn offers_of(bench: &mut Bench, transport: &str) -> Result<Vec<TransportSpec>, u16> {
    bench.send(1, &setup(0, transport));
    let events = bench.events();
    if let Some(ServerEvent::Setup { offers, .. }) = events.first() {
        return Ok(offers.clone());
    }
    let got = bench.responses(1);
    assert_eq!(got[0].header("Transport"), None);
    Err(got[0].status)
}

fn offered(transport: &str) -> Result<Vec<String>, u16> {
    let offers = offers_of(&mut Bench::connected(), transport)?;
    Ok(offers.iter().map(ToString::to_string).collect())
}

// --- Destinations -----------------------------------------------------------

#[test]
fn media_goes_to_the_client_or_the_setup_is_463() {
    let ours = "RTP/AVP/UDP;unicast;dest_addr=\"192.0.2.53:4588\"/\"192.0.2.53:4589\"";
    for own in [
        "RTP/AVP;unicast;dest_addr=\":4588\"/\":4589\"",
        "RTP/AVP;unicast;dest_addr=\"192.0.2.53:4588\"/\":4589\"",
        "RTP/AVP;unicast;dest_addr=\"[::ffff:192.0.2.53]:4588\"/\":4589\"",
    ] {
        let got = offered(own).unwrap();
        assert_eq!(got.len(), 1, "{own}");
        assert!(got[0] == ours || own.contains("ffff"), "{got:?}");
    }
    let foreign = [
        "192.0.2.54:4588",
        "example.com:4588",
        "192.0.2.53.example.com:4588",
        "0.0.0.0:4588",
        "255.255.255.255:4588",
        "127.0.0.1:4588",
        "224.1.1.1:4588",
        "[::1]:4588",
        "[2001:db8::1]:1",
    ];
    for address in foreign {
        for transport in [
            format!("RTP/AVP;unicast;dest_addr=\"{address}\"/\":4589\""),
            // The RTCP address as well.
            format!("RTP/AVP;unicast;dest_addr=\":4588\"/\"{address}\""),
            // §18.54: "MUST return 463", whatever else there is to choose from.
            format!("{TCP},RTP/AVP;unicast;dest_addr=\"{address}\""),
        ] {
            assert_eq!(offered(&transport), Err(463), "{transport}");
        }
    }
    // A group is a group.
    for address in [
        "192.0.2.53:1",
        "192.0.2.54:1",
        "example.com:1",
        "[2001:db8::1]:1",
    ] {
        let transport = format!("RTP/AVP;multicast;dest_addr=\"{address}\"");
        assert_eq!(offered(&transport), Err(463), "{transport}");
    }
}

#[test]
fn an_ipv6_client_is_known_by_its_address() {
    for (peer, own, foreign) in [
        ("[2001:db8::7]:4000", "[2001:db8:0::7]", "[2001:db8::8]"),
        // An IPv4 client at a socket for both.
        ("[::ffff:192.0.2.9]:4000", "192.0.2.9", "192.0.2.53"),
    ] {
        let status = |address: &str| {
            let mut bench = Bench::new(config());
            bench.accept_from(1, peer, Security::Plain);
            offers_of(
                &mut bench,
                &format!("RTP/AVP;unicast;dest_addr=\"{address}:4588\""),
            )
        };
        assert_eq!(status(own).map(|offers| offers.len()), Ok(1), "{peer}");
        assert_eq!(status(foreign), Err(463), "{peer}");
    }
}

/// What an offer says besides the address reaches the host.
#[test]
fn an_offer_keeps_its_profile_and_its_multicast_scope() {
    let group =
        "RTP/AVPF/UDP;multicast;dest_addr=\"[ff15::9]:3456\"/\"[ff15::9]:3457\";ttl=16;layers=3";
    for transport in [
        group,
        "RTP/AVPF/TCP;unicast;interleaved=2-3",
        "RTP/AVPF/UDP;unicast;dest_addr=\"192.0.2.53:4588\"",
        "RTP/AVP/UDP;multicast",
    ] {
        assert_eq!(offered(transport), Ok(vec![transport.to_owned()]));
    }
    // An address that only has a port is that of the client in unicast, and of nobody here.
    for addresses in [
        "\"233.252.0.54:1\"/\"192.0.2.9:2\"",
        "\":5000\"",
        "\"233.252.0.54:1\"/\":2\"",
    ] {
        let transport = format!("RTP/AVP;multicast;dest_addr={addresses}");
        assert_eq!(offered(&transport), Err(463), "{transport}");
    }
}

/// The host cannot send media elsewhere either.
#[test]
fn an_answer_keeps_to_the_offer() {
    let ports = |host: &str| {
        let address = |port| Address::new(Host::try_from(host).unwrap(), port);
        AddressPair::new(address(4588), address(4589))
    };
    let mut bench = Bench::connected();
    let udp = "RTP/AVP;unicast;dest_addr=\":4588\"/\":4589\"";
    let text = setup(
        0,
        &format!("{udp},{TCP},RTP/AVP;multicast;dest_addr=\"233.252.0.54:3456\";ttl=16"),
    );
    bench.send(1, &text);
    let events = bench.events();
    let ServerEvent::Setup {
        request, offers, ..
    } = &events[0]
    else {
        panic!()
    };
    let [udp, tcp, multicast] = &offers[..] else {
        panic!("{offers:?}")
    };
    let elsewhere = complete(udp).with_dest(ports("192.0.2.99")).unwrap();
    let other_ports = complete(udp).with_dest(AddressPair::single(Address::new(
        Host::try_from("192.0.2.53").unwrap(),
        25,
    )));
    let channels = rtsp_runtime::v2::InterleavedChannels::new(7, 8).unwrap();
    let wrong = [
        elsewhere,
        other_ports.unwrap(),
        udp.clone(),
        TransportSpec::interleaved(tcp.profile(), channels),
        TransportSpec::unicast(udp.profile(), None),
        TransportSpec::multicast(udp.profile(), Some(ports("192.0.2.53"))),
        TransportSpec::multicast(udp.profile(), None),
        TransportSpec::multicast(
            udp.profile(),
            Some(AddressPair::new(
                Address::new(Host::try_from("233.252.0.1").unwrap(), 1),
                Address::new(Host::try_from("192.0.2.9").unwrap(), 2),
            )),
        ),
        tcp.clone().with_rtcp_mux(),
        TransportSpec::interleaved(
            rtsp_runtime::v2::RtpProfile::Avpf,
            *match tcp.route() {
                Route::Interleaved(channels) => channels,
                other => panic!("{other:?}"),
            },
        ),
    ];
    for wrong in wrong {
        let answer = rtsp_runtime::v2::SetupAnswer::new(
            wrong.clone(),
            super::bench::npt(),
            super::bench::stored(),
            rtsp_runtime::v2::MediaExtent::Unchanged,
        );
        let refused = bench.server.respond(*request, answer.unwrap(), bench.now);
        assert!(
            matches!(refused, Err(ServerError::Answer(AnswerError::Transport(_)))),
            "{wrong}"
        );
    }
    // The host's own group and time-to-live, as in App. A.6.
    assert_eq!(
        (multicast.delivery(), multicast.ttl()),
        (Delivery::Multicast, Some(16))
    );
    let group = TransportSpec::multicast(udp.profile(), Some(ports("233.252.0.1")));
    let answer = rtsp_runtime::v2::SetupAnswer::new(
        group.with_ttl(1).unwrap(),
        super::bench::npt(),
        super::bench::stored(),
        rtsp_runtime::v2::MediaExtent::Unchanged,
    );
    bench
        .server
        .respond(*request, answer.unwrap(), bench.now)
        .unwrap();
    let got = bench.responses(1);
    let transport = got[0].header("Transport").unwrap();
    assert!(
        transport.contains("233.252.0.1:4588") && transport.contains("ttl=1"),
        "{transport}"
    );
}

/// A client that names no port gets an answer that does.
#[test]
fn a_unicast_offer_without_an_address() {
    let mut bench = Bench::connected();
    bench.send(1, &setup(0, "RTP/AVP;unicast"));
    let events = bench.events();
    let ServerEvent::Setup {
        request, offers, ..
    } = &events[0]
    else {
        panic!()
    };
    assert!(matches!(offers[0].route(), Route::Udp { dest: None, .. }));
    let own = Address::new(Host::try_from("192.0.2.53").unwrap(), 6970);
    let offer = offers[0]
        .clone()
        .with_dest(AddressPair::single(own))
        .unwrap();
    bench
        .server
        .respond(*request, set_up(&offer), bench.now)
        .unwrap();
    assert_eq!(bench.responses(1)[0].status, 200);
}

/// §18.54: what is not understood is ignored, and nothing left is 461.
#[test]
fn unusable_transports_are_passed_over() {
    assert_eq!(
        offered(&format!("RTP/SAVP;unicast;dest_addr=\":1\",{TCP}"))
            .unwrap()
            .len(),
        1
    );
    for transport in [
        "RTP/SAVP;unicast;dest_addr=\":1\"",
        "RTP/AVP/TCP;unicast;dest_addr=\":1\";setup=active",
        "RTP/AVP/TCP;unicast;interleaved=0-1;fly=high",
        "RTP/AVP/TCP;unicast;interleaved=0-1;mode=\"RECORD\"",
        "RAW/RAW/UDP;unicast;interleaved=0-1",
        "RTP/AVP/TCP;unicast;interleaved=0;RTCP-mux",
    ] {
        assert_eq!(offered(transport), Err(461), "{transport}");
    }
    // RTCP-mux is for a server that has it (App. C.1.6.4).
    let supported = Supported::new([FeatureTag::SetupRtpRtcpMux]).unwrap();
    let mut bench = Bench::new(config().with_supported(supported));
    bench.accept(1);
    let offers = offers_of(&mut bench, "RTP/AVP/TCP;unicast;interleaved=0;RTCP-mux").unwrap();
    assert!(offers[0].rtcp_mux());
    let events = {
        bench.send(1, "OPTIONS * RTSP/2.0\nCSeq: 1");
        bench.events()
    };
    assert_eq!(events, [], "the SETUP is first");
}

#[test]
fn rtcp_shares_the_channel_when_it_is_multiplexed() {
    let supported = Supported::new([FeatureTag::SetupRtpRtcpMux]).unwrap();
    let mut bench = Bench::new(config().with_supported(supported));
    bench.accept(1);
    let got = bench.ask(1, &setup(0, "RTP/AVP/TCP;unicast;interleaved=4;RTCP-mux"));
    assert!(got.header("Transport").unwrap().contains("RTCP-mux"));
    let session = bench.server.sessions().next().unwrap();
    let stream = bench.server.streams(session)[0].0;
    bench.server.send_rtcp(stream, b"r").unwrap();
    assert_eq!(bench.received(1).1, [(4, b"r".to_vec())]);
    // What comes back on it may be RTCP, which tells that the client is there.
    bench.wait(core::time::Duration::from_secs(1));
    bench.feed(1, b"$\x04\x00\x01r");
    assert_eq!(bench.server.last_heard(session), Some(bench.now));
}

/// Every channel of a connection is taken.
#[test]
fn a_connection_without_a_free_channel_gives_461() {
    let engine = limits().engine.with_max_streams(200);
    let config = ServerConfig::new(limits().with_engine(engine), Rtsp2ServerTimings::rfc7826());
    let mut bench = Bench::new(counted(config.unwrap()));
    bench.accept(1);
    let (_, id) = bench.ready(1, 128);
    let session = format!("Session: {id}\n");
    let next = |transport| setup(200, transport) + &session;
    assert_eq!(bench.ask(1, &next(TCP)).status, 461);
    assert_eq!(
        bench
            .ask(1, &next("RTP/AVP/TCP;unicast;interleaved=9"))
            .status,
        461
    );
    assert_eq!(
        bench
            .ask(1, &next("RTP/AVP;unicast;dest_addr=\":1\"/\":2\""))
            .status,
        200
    );
}

#[test]
fn the_last_channel_can_be_had() {
    let engine = limits().engine.with_max_streams(300);
    let config = ServerConfig::new(limits().with_engine(engine), Rtsp2ServerTimings::rfc7826());
    let mut bench = Bench::new(counted(config.unwrap()));
    bench.accept(1);
    let mut session = String::new();
    let lone = "RTP/AVP/TCP;unicast;interleaved=0";
    for stream in 0..=255 {
        let got = bench.ask(1, &format!("{}{session}", setup(stream, lone)));
        let transport = got.header("Transport").unwrap();
        assert!(
            transport.contains(&format!("interleaved={stream};")),
            "{transport}"
        );
        session = format!("Session: {}\n", got.session().unwrap());
    }
    let more = setup(0, lone).replace("track0", "track256");
    assert_eq!(bench.ask(1, &format!("{more}{session}")).status, 461);
}

// --- Session identifiers ----------------------------------------------------

#[test]
fn identifiers_have_128_random_bits_and_come_from_the_server_only() {
    let config = || ServerConfig::new(limits(), Rtsp2ServerTimings::rfc7826()).unwrap();
    let mut seen = BTreeSet::new();
    for _ in 0..64 {
        let mut bench = Bench::new(config());
        bench.accept(1);
        let id = bench.ask(1, &setup(0, TCP)).session().unwrap().to_owned();
        // §4.3: 8 to 128 characters.
        assert_eq!(id.len(), 32);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(seen.insert(id));
    }
    // No bit stands still.
    for digit in 0..32 {
        let values: BTreeSet<_> = seen.iter().map(|id| id.as_bytes()[digit]).collect();
        assert!(values.len() > 8, "digit {digit}: {values:?}");
    }
}

/// A client cannot choose the identifier (fixation), nor use one again that is over.
#[test]
fn an_identifier_is_good_for_one_session() {
    let mut bench = Bench::connected();
    let chosen = "0123456789abcdef0123456789abcdef";
    let got = bench.ask(1, &format!("{}Session: {chosen}\n", setup(0, TCP)));
    assert_eq!(got.status, 454);
    let (_, id) = bench.ready(1, 1);
    let teardown = format!("TEARDOWN {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}\n");
    // Identifiers are case-sensitive.
    let shouted = teardown.replace(&id, &id.to_uppercase());
    let is_same = id == id.to_uppercase();
    assert!(is_same || bench.ask(1, &shouted).status == 454);
    assert_eq!(
        bench
            .ask(1, &teardown.replace(&id, &format!("{id}0")))
            .status,
        454
    );
    assert_eq!(bench.ask(1, &teardown.replace(&id, &id[1..])).status, 454);
    assert_eq!(bench.ask(1, &teardown).status, 200);
    let again = format!("{}Session: {id}\n", setup(0, TCP));
    assert_eq!(bench.ask(1, &again).status, 454);
    assert_eq!(bench.server.sessions().count(), 0);
}

/// §21.1 leaves the identifier as the one key of a session: another address may use it, as a client
/// that moves does, but cannot have the media sent to where the first one was.
#[test]
fn another_peer_with_the_identifier_gets_media_for_itself_only() {
    let mut bench = Bench::connected();
    let (_, id) = bench.ready(1, 1);
    bench.accept_from(2, "203.0.113.9:5000", Security::Plain);
    let udp = |host: &str| {
        let transport = format!("RTP/AVP;unicast;dest_addr=\"{host}:4588\"/\"{host}:4589\"");
        format!("{}Session: {id}\n", setup(0, &transport))
    };
    assert_eq!(bench.ask(2, &udp("192.0.2.53")).status, 463);
    assert_eq!(bench.ask(2, &udp("203.0.113.9")).status, 200);
}

#[test]
fn no_identifier_no_session() {
    let calls = Arc::new(AtomicU64::new(0));
    let count = Arc::clone(&calls);
    let config = config().with_entropy(move |bytes| match count.fetch_add(1, Ordering::Relaxed) {
        0 => Err(rtsp_runtime::Error::RandomSource),
        // A source that repeats itself.
        1..=3 => {
            bytes.fill(7);
            Ok(())
        }
        n => {
            bytes.fill(n as u8);
            Ok(())
        }
    });
    let mut bench = Bench::new(config);
    bench.accept(1);
    let respond = |bench: &mut Bench, event: &ServerEvent| {
        let (ticket, answer) = movie(&bench.server, event).unwrap();
        bench.server.respond(ticket, answer, bench.now)
    };
    bench.send(1, &setup(0, TCP));
    let event = bench.events().pop().unwrap();
    let failed = respond(&mut bench, &event);
    assert!(matches!(
        failed,
        Err(ServerError::Engine(rtsp_runtime::Error::RandomSource))
    ));
    assert_eq!(
        (bench.server.sessions().count(), bench.responses(1).len()),
        (0, 0)
    );
    respond(&mut bench, &event).unwrap();
    bench.send(1, &setup(1, TCP));
    let event = bench.events().pop().unwrap();
    assert!(
        respond(&mut bench, &event).is_err(),
        "the identifier exists"
    );
    assert!(respond(&mut bench, &event).is_err());
    assert_eq!(bench.server.sessions().count(), 1);
    respond(&mut bench, &event).unwrap();
    assert_eq!(bench.server.sessions().count(), 2);
}

// --- Authentication ---------------------------------------------------------

fn digest() -> Verifier {
    let limits = DigestLimits::for_profile(Profile::Device);
    let clock = || "2026-12-24T12:00:00Z".parse().unwrap();
    Verifier::digest("alice", PASSWORD, "movies", limits, clock).unwrap()
}

fn guarded(verifier: Verifier, security: Security) -> Bench {
    let mut bench = Bench::new(config().with_verifier(verifier));
    bench.accept_from(1, PEER, security);
    bench
}

struct Alice(Authenticator);

impl Alice {
    fn new(challenge: &str, password: &str) -> Self {
        let credentials = Credentials::new("alice", password);
        Self(Authenticator::from_challenge(challenge, credentials).unwrap())
    }

    /// The request with credentials.
    fn sign(&mut self, text: &str) -> String {
        let mut line = text.split(' ');
        let (method, uri) = (line.next().unwrap(), line.next().unwrap());
        let value = self
            .0
            .authorization(&RequestContext::new(method, uri))
            .unwrap();
        format!("{}\nAuthorization: {value}\n", text.trim_end())
    }
}

#[test]
fn every_request_needs_credentials() {
    let mut bench = guarded(digest(), Security::Plain);
    let describe = format!("DESCRIBE {MOVIE} RTSP/2.0\nCSeq: 1");
    for text in [
        &*describe,
        "OPTIONS * RTSP/2.0\nCSeq: 1",
        &setup(0, TCP),
        "FLY * RTSP/2.0\nCSeq: 1\nRequire: a.b",
        "PLAY rtsp://example.com/movie/ RTSP/2.0\nCSeq: 1\nSession: guess\nRequire: a.b",
    ] {
        let got = bench.ask(1, text);
        assert_eq!(
            got.status,
            if text.starts_with("FLY") { 400 } else { 401 },
            "{text}"
        );
        assert_eq!(got.header("WWW-Authenticate").is_some(), got.status == 401);
        // Nothing about sessions, methods or features.
        for name in ["Session", "Public", "Unsupported", "Allow"] {
            assert_eq!(got.header(name), None, "{text}");
        }
    }
    assert!(
        bench
            .seen
            .iter()
            .all(|event| matches!(event, ServerEvent::Refused { .. }))
    );
    // Before that comes only what has no credentials to look at.
    assert_eq!(bench.ask(1, "OPTIONS * RTSP/2.0\nX: 1").status, 400);
    assert_eq!(bench.ask(1, "OPTIONS * RTSP/1.0\nCSeq: 1").status, 505);

    let challenge = bench.ask(1, &describe);
    let challenge = challenge.header("WWW-Authenticate").unwrap().to_owned();
    let mut alice = Alice::new(&challenge, PASSWORD);
    let signed = alice.sign(&describe);
    assert_eq!(bench.ask(1, &signed).status, 200);
    assert_eq!(bench.ask(1, &signed).status, 401, "a replay");
    // The credentials of one request are not those of another.
    let moved = alice.sign(&describe).replace("DESCRIBE", "OPTIONS");
    assert_eq!(bench.ask(1, &moved).status, 401);
    let mut mallory = Alice::new(&challenge, "guess");
    assert_eq!(bench.ask(1, &mallory.sign(&describe)).status, 401);
    let once = alice.sign(&describe);
    let twice = alice.sign(&once);
    assert_eq!(bench.ask(1, &twice).status, 400);
    let wild = alice.sign("OPTIONS * RTSP/2.0\nCSeq: 1");
    assert_eq!(bench.ask(1, &wild).status, 200);
}

/// The use of a nonce is counted once, also for a request that waits for its session.
#[test]
fn a_request_that_waits_is_not_taken_for_a_replay() {
    let mut bench = guarded(digest(), Security::Plain);
    bench.accept(2);
    let challenge = bench.ask(1, "OPTIONS * RTSP/2.0\nCSeq: 1");
    let mut alice = Alice::new(challenge.header("WWW-Authenticate").unwrap(), PASSWORD);
    let id = bench.ask(1, &alice.sign(&setup(0, TCP)));
    let id = id.session().unwrap().to_owned();
    let of = |method: &str| format!("{method} {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}");
    bench.send(1, &alice.sign(&of("PLAY")));
    bench.send(2, &alice.sign(&of("PAUSE")));
    bench.serve();
    let status = |got: Vec<Got>| got.iter().map(|got| got.status).collect::<Vec<_>>();
    assert_eq!(status(bench.responses(1)), [200]);
    assert_eq!(status(bench.responses(2)), [200]);
}

/// A proxy that has authenticated the client says who it is, and only from its own address.
#[test]
fn a_verifier_sees_the_address_of_the_peer() {
    let options = "OPTIONS * RTSP/2.0\nCSeq: 1\nX-Forwarded-User: alice";
    for (peer, status) in [("192.0.2.53:1", 200), ("192.0.2.54:1", 401)] {
        let trusted = vec!["192.0.2.53/32".parse().unwrap()];
        let verifier = Verifier::forwarded_from("X-Forwarded-User", None, trusted);
        let mut bench = Bench::new(config().with_verifier(verifier));
        bench.accept_from(1, peer, Security::Plain);
        assert_eq!(bench.ask(1, options).status, status, "{peer}");
    }
}

/// §19.1: Basic "MUST be using a TLS connection".
#[test]
fn basic_and_bearer_are_for_tls() {
    let basic = || {
        Verifier::new(
            Credentials::Basic {
                username: "alice".into(),
                password: PASSWORD.into(),
            },
            "movies",
        )
        .unwrap()
    };
    let bearer = || Verifier::new(Credentials::bearer("t0ken"), "movies").unwrap();
    let options = "OPTIONS * RTSP/2.0\nCSeq: 1";
    let by_basic = "Basic YWxpY2U6Y29ycmVjdCBob3JzZQ==";
    for (verifier, value) in [
        (&basic as &dyn Fn() -> Verifier, by_basic),
        (&bearer, "Bearer t0ken"),
    ] {
        let signed = format!("{options}\nAuthorization: {value}");
        let mut bench = guarded(verifier(), Security::Tls);
        assert_eq!(bench.ask(1, options).status, 401);
        assert_eq!(bench.ask(1, &signed).status, 200);
        let mut bench = guarded(verifier(), Security::Plain);
        for text in [options, &signed] {
            let got = bench.ask(1, text);
            assert_eq!((got.status, got.header("WWW-Authenticate")), (403, None));
        }
    }
}

#[test]
fn nothing_secret_is_printed() {
    let mut bench = guarded(digest(), Security::Plain);
    let first = bench.ask(1, "OPTIONS * RTSP/2.0\nCSeq: 1");
    let mut alice = Alice::new(first.header("WWW-Authenticate").unwrap(), PASSWORD);
    let signed = alice.sign(&setup(0, TCP).replace("rtsp://", "rtsp://alice:hunter2@"));
    let response = signed.split("response=\"").nth(1).unwrap()[..32].to_owned();
    bench.send(1, &signed);
    let mut printed = format!("{:?}", bench.server);
    let events = bench.events();
    printed.push_str(&format!("{events:?}"));
    let (request, answer) = movie(&bench.server, &events[0]).expect("a SETUP");
    bench.server.respond(request, answer, bench.now).unwrap();
    let session = bench.server.sessions().next().unwrap();
    let id = bench.server.session_id(session).unwrap().to_string();
    printed.push_str(&format!("{:?}", bench.server));
    while let Some(action) = bench.server.poll(bench.now) {
        printed.push_str(&format!("{action:?}"));
    }
    bench.send(1, &format!("PLAY {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}"));
    bench.send(
        1,
        &alice.sign(&format!("PAUSE {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}")),
    );
    let events = bench.events();
    printed.push_str(&format!("{events:?}"));
    let again = bench
        .server
        .respond(request, set_up_any(&bench.server), bench.now);
    let again = again.unwrap_err();
    printed.push_str(&format!("{again:?} {again}"));
    printed.push_str(&format!("{:?}", config().with_verifier(digest())));
    for secret in [PASSWORD, "hunter2", &*id, &*response, "Authorization"] {
        assert!(!printed.contains(secret), "{secret} in {printed}");
    }
}

fn set_up_any(_: &Server) -> rtsp_runtime::v2::OptionsAnswer {
    rtsp_runtime::v2::OptionsAnswer::new()
}

// --- Limits -----------------------------------------------------------------

#[test]
fn every_limit_is_the_callers_and_holds() {
    let engine = limits().engine.with_max_sessions(3).with_max_streams(2);
    let bounds = limits()
        .with_engine(engine)
        .with_max_connections(3)
        .with_max_sessions_per_connection(2);
    let config = ServerConfig::new(bounds, Rtsp2ServerTimings::rfc7826()).unwrap();
    let mut bench = Bench::new(counted(config));
    (1..=3).for_each(|number| bench.accept(number));
    let refused =
        bench
            .server
            .on_accept(conn(4), PEER.parse().unwrap(), Security::Plain, bench.now);
    assert!(matches!(refused, Err(ServerError::Limit(_))));

    let (_, id) = bench.ready(1, 2);
    let named = format!("Session: {id}\n");
    let third = bench.ask(1, &(setup(2, TCP) + &named));
    assert_eq!((third.status, third.session()), (503, Some(&*id)));
    // A stream that is there may still change.
    assert_eq!(bench.ask(1, &(setup(1, TCP) + &named)).status, 200);
    bench.ready(1, 1);
    let got = bench.ask(1, &setup(0, TCP));
    assert_eq!((got.status, got.session()), (503, None));
    bench.ready(2, 1);
    assert_eq!(bench.ask(2, &setup(0, TCP)).status, 503, "three in all");
    assert_eq!(bench.server.sessions().count(), 3);
    // A session counts until it is over, wherever its connection is.
    bench.server.on_closed(conn(1), bench.now).unwrap();
    assert_eq!(bench.ask(2, &setup(0, TCP)).status, 503);
    let teardown = format!("TEARDOWN {MOVIE} RTSP/2.0\nCSeq: 1\n{named}");
    assert_eq!(bench.ask(2, &teardown).status, 200);
    assert_eq!(bench.ask(2, &setup(0, TCP)).status, 200);
    bench.accept(4);
}

/// A session that the host has still to agree to has its place among the others.
#[test]
fn sessions_in_the_making_count() {
    let engine = limits().engine.with_max_sessions(2);
    let config = ServerConfig::new(limits().with_engine(engine), Rtsp2ServerTimings::rfc7826());
    let mut bench = Bench::new(counted(config.unwrap()));
    (1..=5).for_each(|number| bench.accept(number));
    let status = |bench: &mut Bench, number| {
        let got = bench.responses(number);
        got.first().map(|got| got.status)
    };
    bench.ready(1, 1);
    bench.send(2, &setup(0, TCP));
    bench.send(3, &setup(0, TCP));
    assert_eq!(
        (status(&mut bench, 2), status(&mut bench, 3)),
        (None, Some(503))
    );
    // The place is free again when nothing comes of it: with its connection, or refused.
    bench.server.on_closed(conn(2), bench.now).unwrap();
    bench.events();
    bench.send(4, &setup(0, TCP).replace("movie", "other"));
    bench.send(3, &setup(0, TCP));
    assert_eq!(status(&mut bench, 3), Some(503));
    bench.serve();
    assert_eq!(status(&mut bench, 4), Some(404));
    assert_eq!(bench.ask(3, &setup(0, TCP)).status, 200);
    assert_eq!(bench.ask(5, &setup(0, TCP)).status, 503);
    assert_eq!(bench.server.sessions().count(), 2);
}

fn small() -> Bench {
    let transport = limits()
        .engine
        .transport
        .with_max_head_bytes(200)
        .with_max_message_bytes(300);
    let bounds = limits().with_engine(limits().engine.with_transport(transport));
    let config = ServerConfig::new(bounds, Rtsp2ServerTimings::rfc7826()).unwrap();
    let mut bench = Bench::new(counted(config));
    bench.accept(1);
    bench
}

/// What a message over a limit is answered with, at the size that is just too large.
#[test]
fn heads_and_bodies_have_their_size() {
    let head = |len: usize| {
        let base = "OPTIONS * RTSP/2.0\r\nCSeq: 1\r\nX: \r\n\r\n";
        base.replace("X: ", &format!("X: {}", "x".repeat(len - base.len())))
    };
    let body = |total: usize| {
        let base = format!("DESCRIBE {MOVIE} RTSP/2.0\r\nCSeq: 1\r\nContent-Length: 100\r\n\r\n");
        let len = total - base.len();
        base.replace("100", &format!("{len:0>3}")) + &"b".repeat(len)
    };
    let line = |len: usize| format!("OPTIONS rtsp://h/{}", "u".repeat(len - 17));
    for (bytes, status) in [
        (head(200), 200),
        (head(201), 400),
        (body(300), 200),
        (body(301), 413),
        (line(201), 414),
        ("x".repeat(5000), 414),
        (
            format!("OPTIONS * RTSP/2.0\r\n{}", "X: y\r\n".repeat(1000)),
            400,
        ),
        // Refused as soon as the length is known, without the body.
        (
            "DESCRIBE * RTSP/2.0\r\nCSeq: 1\r\nContent-Length: 99999999999999999999\r\n\r\n".into(),
            400,
        ),
        (
            "DESCRIBE * RTSP/2.0\r\nCSeq: 1\r\nContent-Length: 9999999999999999999\r\n\r\n".into(),
            413,
        ),
    ] {
        for piece in [1, 7, bytes.len()] {
            let mut bench = small();
            for piece in bytes.as_bytes().chunks(piece) {
                bench.feed(1, piece);
            }
            bench.serve();
            let got = bench.responses(1);
            assert_eq!(got.len(), 1, "{} bytes, {status}", bytes.len());
            assert_eq!(got[0].status, status, "{} bytes by {piece}", bytes.len());
            assert_eq!(bench.closed.is_empty(), status == 200);
        }
    }
    let mut bench = small();
    bench.feed(1, line(200).as_bytes());
    assert!(bench.responses(1).is_empty() && bench.closed.is_empty());
}

/// One request costs as much as its size, however it is made up and cut.
#[test]
fn the_work_is_proportional_to_the_input() {
    let time = |make: &dyn Fn(usize) -> Vec<u8>, size: usize, piece: usize| {
        let input = make(size);
        let mut best = Duration::MAX;
        for _ in 0..3 {
            let mut bench = Bench::connected();
            let start = std::time::Instant::now();
            for piece in input.chunks(piece) {
                if bench.server.on_data(conn(1), piece, bench.now).is_err() {
                    break;
                }
                bench.serve();
            }
            best = best.min(start.elapsed());
            bench.received(1);
        }
        best
    };
    let head = |line: &'static str| {
        move |size: usize| {
            let lines = line.repeat(size / line.len());
            format!("OPTIONS * RTSP/2.0\r\nCSeq: 1\r\n{lines}\r\n").into_bytes()
        }
    };
    let folded = |size: usize| {
        let folds = " a\r\n".repeat(size / 4);
        format!("OPTIONS * RTSP/2.0\r\nCSeq: 1\r\nX: a\r\n{folds}\r\n").into_bytes()
    };
    let requests = |size: usize| {
        "OPTIONS * RTSP/2.0\r\nCSeq: 1\r\n\r\n"
            .repeat(size / 34)
            .into_bytes()
    };
    let frames = |size: usize| b"$\x00\x00\x00".repeat(size / 4);
    let blank = |size: usize| b"\r\n".repeat(size / 2);
    let body = |size: usize| {
        let mut input = format!("OPTIONS * RTSP/2.0\r\nCSeq: 1\r\nContent-Length: {size}\r\n\r\n");
        input.push_str(&"b".repeat(size));
        input.into_bytes()
    };
    const SIZE: usize = 20_000;
    const GROWTH: usize = 16;
    /// Between linear (16 times) and quadratic (256 times) cost, with room for a busy machine.
    const LIMIT: u32 = 64;
    type Make<'a> = &'a dyn Fn(usize) -> Vec<u8>;
    let makers: [(&str, Make<'_>); 9] = [
        ("short headers", &head("a:\r\n")),
        ("Require", &head("Require: a\r\n")),
        ("Session", &head("Session: a\r\n")),
        ("Supported", &head("Proxy-Supported: a\r\n")),
        ("folds", &folded),
        ("requests", &requests),
        ("frames", &frames),
        ("blank lines", &blank),
        ("a body", &body),
    ];
    for (what, make) in makers {
        for piece in [64, 1 << 20] {
            let (one, many) = (time(make, SIZE, piece), time(make, GROWTH * SIZE, piece));
            let grace = Duration::from_millis(30);
            assert!(
                many < one * LIMIT + grace,
                "{what} by {piece}: {one:?}, then {many:?}"
            );
        }
    }
}

/// Whatever a client sends, the server neither panics nor keeps more than it may.
#[test]
fn a_client_that_never_reads_or_finishes_holds_a_bounded_queue() {
    let mut bench = Bench::connected();
    let describe = format!("DESCRIBE {MOVIE} RTSP/2.0\r\nCSeq: 1\r\n\r\n");
    bench.feed(1, describe.repeat(5000).as_bytes());
    assert_eq!(bench.pending(), 1);
    bench.responses(1);
    assert!(bench.stopped.contains(&conn(1)));
    bench.server.on_closed(conn(1), bench.now).unwrap();
    let cancelled = bench
        .events()
        .iter()
        .filter(|event| matches!(event, ServerEvent::Cancelled(_)))
        .count();
    assert_eq!(cancelled, 1, "only what the host knows of");
}

/// Many connections that wait for one session, each to close with its request: the chain is worked
/// off in a loop.
#[test]
fn a_long_chain_of_waiting_connections_does_not_recurse() {
    const WAITING: u64 = 4000;
    let bounds = limits().with_max_connections(5000);
    let config = ServerConfig::new(bounds, Rtsp2ServerTimings::rfc7826()).unwrap();
    let mut bench = Bench::new(counted(config));
    bench.accept(1);
    let (_, id) = bench.ready(1, 1);
    let play_it = format!("PLAY {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}\n");
    bench.send(1, &play_it);
    let request = ticket(&bench.events()[0]).unwrap();
    for number in 2..WAITING {
        bench.accept(number);
        let text =
            format!("SET_PARAMETER {MOVIE} RTSP/2.0\nCSeq: 1\nSession: {id}\nConnection: close\n");
        bench.send(number, &text);
    }
    bench
        .server
        .respond(request, super::bench::play(), bench.now)
        .unwrap();
    bench.responses(1);
    assert_eq!(bench.closed.len() as u64, WAITING - 2);
}
