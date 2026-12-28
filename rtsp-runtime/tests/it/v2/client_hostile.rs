//! `v2::Client` fed what a broken or hostile server may send.

use rtsp_runtime::v2::{
    Action, Client, ClientConfig, Disconnect, Event, PlayRequest, Rtsp2Timings, Security,
    SessionState, Startup,
};

use super::host::{Host, SERVER, answer, limits, setup_headers, uri};

const ID: &str = "abcdefgh";
const MAX_HEAD: usize = 4 << 10;
const MAX_INBOUND: usize = 16 << 10;
const FLOOD: usize = 500;

/// A client with SETUP, SETUP, PLAY and an OPTIONS sent.
fn host() -> Host {
    let transport = limits()
        .transport
        .with_max_head_bytes(MAX_HEAD)
        .with_max_inbound_bytes(MAX_INBOUND);
    let bounds = limits()
        .with_transport(transport)
        .with_max_unwritten_answers_per_session(FLOOD);
    let config = ClientConfig::new(&uri(SERVER), bounds, Rtsp2Timings::rfc7826()).unwrap();
    let mut host = Host::new(config);
    host.connect(Security::Plain);
    let session = host.client.open(Startup::Pipelined).unwrap();
    host.setup(session, 0);
    host.setup(session, 1);
    host.client
        .play(session, &uri(SERVER), PlayRequest::new(), host.now)
        .unwrap();
    host.client.options(None, &uri(SERVER), host.now).unwrap();
    host.actions();
    host
}

/// Everything the client says about `wire`, cut at `cuts`, and then everything it does.
fn outcome(wire: &[u8], cuts: &[usize]) -> Vec<String> {
    let mut host = host();
    let mut lines = Vec::new();
    let mut done = Vec::new();
    let mut from = 0;
    for &to in cuts.iter().chain([&wire.len()]) {
        let fed = host.client.on_data(&wire[from..to], host.now);
        from = to;
        lines.extend(host.events().iter().map(|event| format!("{event:?}")));
        done.extend(host.actions().into_iter().map(|action| match action {
            Action::Send(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            other => format!("{other:?}"),
        }));
        if fed.is_err() {
            lines.push("the connection failed".to_owned());
        }
        if !host.client.is_connected() {
            break;
        }
    }
    lines.append(&mut done);
    lines.push(format!("{:?}", host.client.next_deadline()));
    let states = host.client.sessions().map(|session| {
        let state = host.client.state(session);
        format!("{state:?} {:?}", host.client.streams(session))
    });
    lines.extend(states.collect::<Vec<_>>());
    lines
}

fn session_wire() -> Vec<u8> {
    let mut wire = answer(0, 200, &setup_headers(ID, 0));
    wire.extend_from_slice(b"\r\n");
    wire.extend(answer(
        1,
        200,
        &format!("{}\nFold: a\r\n  b", setup_headers(ID, 2)),
    ));
    wire.extend_from_slice(b"leftover=1\r\n");
    wire.extend(answer(2, 100, ""));
    wire.extend_from_slice(b"$\0\0\x04RTP!$\x01\0\0");
    wire.extend_from_slice(
        b"SET_PARAMETER rtsp://example.com/movie/ RTSP/2.0\nCSeq: 7\nSession: abcdefgh\n\n\
          REDIRECT * RTSP/2.0\r\nCSeq: 8\r\nLocation: rtsp://b.example.com\r\n\
          Date: Fri, 20 Dec 2013 10:20:32 GMT\r\n\
          Terminate-Reason: Server-Admin;time=20131220T102037Z\r\n\r\n\
          TEARDOWN * RTSP/2.0\nCSeq: 9\nSession: hijklmno\n\n",
    );
    wire.extend_from_slice(b"\0\x01\x02 junk");
    wire.extend(answer(
        2,
        200,
        "Session: abcdefgh\nRange: npt=now-\nRTP-Info: url=x;seq=1",
    ));
    wire.extend_from_slice(
        b"RTSP/2.0 200 OK\r\nCSeq: 3\r\nPublic: OPTIONS\r\nContent-Length: 5\r\n\r\na\r\n\nb",
    );
    wire.extend_from_slice(
        b"PLAY_NOTIFY rtsp://example.com/movie/ RTSP/2.0\r\nCSeq: 9\r\nSession: abcdefgh\r\n\
          Notify-Reason: end-of-stream\r\nRequest-Status: cseq=2 status=200 reason=\"OK\"\r\n\
          Range: npt=-7\r\nRTP-Info: url=\"track0\" ssrc=0000000A:seq=9\r\n\r\n",
    );
    wire.extend_from_slice(b"$\x02\0\x02hi");
    wire
}

#[test]
fn every_split_gives_the_same_events_and_output() {
    let wire = session_wire();
    let whole = outcome(&wire, &[]);
    assert_eq!(
        whole.iter().filter(|l| l.starts_with("Response")).count(),
        4
    );
    assert_eq!(whole.iter().filter(|l| l.starts_with("Media")).count(), 3);
    assert_eq!(
        whole
            .iter()
            .filter(|l| l.contains("Resynchronised"))
            .count(),
        2
    );
    for (what, count) in [
        (" 501 ", 1),
        (" 454 ", 1),
        ("Redirected", 1),
        ("Notified", 1),
    ] {
        assert_eq!(whole.iter().filter(|l| l.contains(what)).count(), count);
    }
    let redirected = whole.iter().any(|line| line == "Some(Instant(6000000000))");
    assert!(redirected, "five seconds from now: {whole:#?}");
    assert!(whole.last().unwrap().contains("Play"));
    for cut in 1..wire.len() {
        assert_eq!(outcome(&wire, &[cut]), whole, "cut at {cut}");
    }
    let every: Vec<_> = (1..wire.len()).collect();
    assert_eq!(outcome(&wire, &every), whole, "byte by byte");
}

struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % limit as u64).unwrap()
    }
}

/// Damaged streams: never a panic, and the split still makes no difference.
#[test]
fn damaged_streams_split_anywhere() {
    let mut random = Random(0x7826_7826_7826_7826);
    for round in 0..3_000 {
        let mut wire = session_wire();
        for _ in 0..=random.below(4) {
            let at = random.below(wire.len());
            match random.below(3) {
                0 => wire[at] = u8::try_from(random.below(256)).unwrap(),
                1 => {
                    wire.remove(at);
                }
                _ => wire.insert(at, b"\r\n$:;, "[random.below(7)]),
            }
        }
        let whole = outcome(&wire, &[]);
        let mut cuts: Vec<_> = (0..5).map(|_| 1 + random.below(wire.len() - 1)).collect();
        cuts.sort_unstable();
        cuts.dedup();
        let cut = outcome(&wire, &cuts);
        let differs = cut.iter().zip(&whole).find(|(cut, whole)| cut != whole);
        assert_eq!(differs, None, "round {round}, cuts {cuts:?}");
        assert_eq!(cut.len(), whole.len(), "round {round}, cuts {cuts:?}");
    }
}

/// The host after `wire`, and the events it has left: the last of them is the `Disconnected`
/// event whose reason holds the error, and the caller takes it out.
fn failure(wire: &[u8]) -> (Host, Vec<Event>) {
    let mut host = host();
    host.receive(wire);
    assert!(!host.client.is_connected());
    assert_eq!(
        host.client.next_deadline(),
        None,
        "nothing is due; the close is polled"
    );
    let events = host.events();
    (host, events)
}

#[test]
fn received_bytes_are_bounded_by_the_caller() {
    let limit_of = |events: Vec<Event>| match events.last() {
        Some(Event::Disconnected(Disconnect::Limit(limit))) => {
            (limit.what, limit.limit, limit.value)
        }
        other => panic!("a head over the caller's limit is Disconnect::Limit: {other:?}"),
    };
    let (_, events) = failure(&[b"RTSP/2.0 200 OK\r\nX: ".as_slice(), &[b'a'; MAX_HEAD]].concat());
    let (what, limit, value) = limit_of(events);
    assert_eq!(what, "head bytes");
    assert_eq!(limit, u64::try_from(MAX_HEAD).unwrap());
    assert!(value > limit, "{value}");

    let endless = format!(
        "RTSP/2.0 200 OK\r\nCSeq: 0\r\nContent-Length: {}\r\n\r\n",
        u64::MAX
    );
    let mut wire = endless.into_bytes();
    wire.resize(MAX_INBOUND + 1, b'x');
    let (mut host, events) = failure(&wire);
    // The four requests are lost, and the client can go on with a new connection.
    let mut earlier = 0;
    let mut last = None;
    for event in events {
        match event {
            Event::Lost { .. } if last.is_none() => earlier += 1,
            Event::Disconnected(Disconnect::Limit(limit)) => last = Some(limit),
            other => panic!("{other:?}"),
        }
    }
    let Some(limit) = last else {
        panic!("a backlog over the caller's limit is Disconnect::Limit");
    };
    assert_eq!(limit.what, "inbound bytes");
    assert_eq!(limit.limit, u64::try_from(MAX_INBOUND).unwrap());
    assert!(limit.value > limit.limit, "{}", limit.value);
    assert_eq!(earlier, 4);
    host.connect(Security::Plain);

    let (_, events) = failure(&[0; MAX_HEAD + 1]);
    let (what, limit, _) = limit_of(events);
    assert_eq!(what, "head bytes");
    assert_eq!(limit, u64::try_from(MAX_HEAD).unwrap());

    // What cannot be parsed is Unreadable, not a limit.
    let (_, events) = failure(b"RTSP/9.9 OK\r\n\r\n");
    assert!(
        matches!(
            events.last(),
            Some(Event::Disconnected(Disconnect::Unreadable(_)))
        ),
        "a message that cannot be parsed is not a limit"
    );
}

#[test]
fn a_flood_of_answers_requests_and_frames_leaves_nothing_behind() {
    let mut host = host();
    let mut wire = Vec::new();
    for number in 0..u32::try_from(FLOOD).unwrap() {
        wire.extend(answer(100 + number, 200, &setup_headers("hostile", 0)));
        wire.extend_from_slice(b"PLAY_NOTIFY * RTSP/2.0\r\nCSeq: 1\r\n\r\n$\x07\0\0");
    }
    let sessions = host.client.sessions().count();
    let deadline = host.client.next_deadline();
    host.receive(&wire);
    assert_eq!(host.client.sessions().count(), sessions);
    assert_eq!(host.client.next_deadline(), deadline);
    assert_eq!(host.actions().len(), FLOOD);
    assert_eq!(host.events().len(), 3 * FLOOD);
    assert_eq!(host.client.channel_owner(0), None);
}

/// Values at the edges of what the grammar allows, and beyond.
#[test]
fn strange_values_in_good_messages() {
    for headers in [
        "Session: abcdefgh;timeout=9999999999999999999",
        "Session: abcdefgh;timeout=0",
        "Session: abcdefgh;timeout=99999999999999999999",
        "Session:",
        "Session: a, b",
        "Session: \u{fc}ber",
        "Transport: RTP/AVP/TCP;unicast;interleaved=255",
        "Transport: RTP/AVP/TCP;unicast;interleaved=255-256",
        "Transport: ,,,",
        "Retry-After: 9999999999999999999",
        "Retry-After: Fri, 31 Dec 9999 23:59:59 +0000",
        "Location: ::::",
        "Public: ,,;;,\"",
        "Connection: ,",
        "Date: 60",
    ] {
        for status in [100, 200, 302, 401, 454, 503, 999] {
            for cseq in 0..4 {
                let mut host = host();
                host.receive(answer(cseq, status, headers));
                host.events();
                host.actions();
                let _ = host.client.next_deadline();
            }
        }
    }
}

/// The time an answer takes grows with its size, not with its square.
#[test]
fn a_header_with_many_elements_is_refused_by_its_limit() {
    let mut host = host();
    let public = format!("Public: {}", "A,".repeat(1000));
    host.receive(answer(3, 200, &public));
    let events = host.events();
    let [Event::Damage(_), Event::Response { answer, .. }] = &events[..] else {
        panic!("{events:?}");
    };
    assert_eq!(answer.public(), []);
}

/// Work per byte: sixteen times the messages take about sixteen times as long.
#[test]
fn many_small_messages_in_one_read_take_linear_work() {
    test_harness::growth::assert_linear(
        "answers in one read",
        2_500,
        |count| {
            let mut client = Client::new(super::host::config(SERVER));
            let now = broadcast_core::stage::Instant::from_millis(1);
            client.on_connected(Security::Plain, now).unwrap();
            let wire = "RTSP/2.0 200 OK\nCSeq: 1\n\n".repeat(count);
            (client, wire, count, now)
        },
        |(mut client, wire, count, now)| {
            client.on_data(wire.as_bytes(), now).unwrap();
            assert_eq!(core::iter::from_fn(|| client.next_event()).count(), count);
        },
    );
}

#[test]
fn a_session_in_play_survives_a_stream_that_cannot_be_followed() {
    let mut host = Host::connected();
    let session = host.ready(ID, 1);
    host.receive(b"RTSP/9.9 OK\r\n\r\n");
    assert!(!host.client.is_connected(), "the stream cannot be followed");
    assert_eq!(host.client.state(session), Some(SessionState::Ready));
}
