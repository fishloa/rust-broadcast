//! Sessions, connections and requests in flight: RFC 7826 §10.2 to §10.4, §12, §14 and §18.33.

use core::time::Duration;

use rtsp_runtime::StatusCode;
use rtsp_runtime::v2::{
    ConnectionEnd, ErrorAnswer, Rtsp2ServerTimings, Security, ServerConfig, ServerError,
    ServerEvent, SessionState,
};

use super::bench::{
    Bench, MOVIE, PEER, conn, counted, limits, movie, paused, play, set_up, setup, ticket, track,
    wire,
};

const TCP: &str = "RTP/AVP/TCP;unicast;interleaved=0-1";

fn request(method: &str, uri: &str, cseq: u32, id: &str) -> String {
    format!("{method} {uri} RTSP/2.0\nCSeq: {cseq}\nSession: {id}\n")
}

/// Answers the first question there is.
fn answer_one(bench: &mut Bench) -> ServerEvent {
    loop {
        let event = bench.next_event().expect("a question");
        if let Some((ticket, answer)) = movie(&bench.server, &event) {
            bench.server.respond(ticket, answer, bench.now).unwrap();
            return event;
        }
    }
}

// --- One session, several connections ---------------------------------------

#[test]
fn a_session_goes_on_over_a_second_connection_when_the_first_is_gone() {
    let mut bench = Bench::connected();
    let (session, id) = bench.playing(1, 2);
    let streams = bench.server.streams(session);
    bench.accept(2);
    assert_eq!(bench.server.connection(session), Some(conn(1)));
    let got = bench.ask(2, &request("SET_PARAMETER", MOVIE, 1, &id));
    assert_eq!((got.status, got.session()), (200, Some(&*id)));
    assert_eq!(bench.server.connection(session), Some(conn(2)));

    // The media still goes where it was set up, §14.
    bench.server.send_rtp(streams[0].0, b"rtp").unwrap();
    assert_eq!(bench.received(1).1, [(0, b"rtp".to_vec())]);
    assert_eq!(bench.received(2).1, []);

    bench.server.on_closed(conn(1), bench.now).unwrap();
    let detached = bench.events();
    let wanted: Vec<_> = streams.iter().map(|(stream, _)| *stream).collect();
    let lost: Vec<_> = detached
        .iter()
        .map(|event| match event {
            ServerEvent::StreamDetached {
                session: of,
                stream,
                ..
            } if *of == session => *stream,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(lost, wanted);
    assert_eq!(bench.server.state(session), Some(SessionState::Play));
    for (stream, _) in &streams {
        let nowhere = bench.server.send_rtp(*stream, b"rtp");
        assert!(matches!(nowhere, Err(ServerError::NoChannel(of)) if of == *stream));
    }

    // §17.4.28: no way for the media until the client sets one up.
    let got = bench.ask(2, &request("PLAY", MOVIE, 2, &id));
    assert_eq!(got.status, 464);
    assert!(got.header("Range").is_some() && got.header("Media-Range").is_some());
    assert_eq!(bench.ask(2, &request("PAUSE", MOVIE, 3, &id)).status, 200);
    for stream in 0..2 {
        assert_eq!(bench.ask(2, &request("PLAY", MOVIE, 4, &id)).status, 464);
        let text = format!("{}Session: {id}\n", setup(stream, TCP));
        let got = bench.ask(2, &text);
        assert_eq!(got.status, 200);
    }
    assert_eq!(bench.server.streams(session), streams, "the same streams");
    assert_eq!(bench.ask(2, &request("PLAY", MOVIE, 5, &id)).status, 200);
    bench.server.send_rtp(streams[1].0, b"more").unwrap();
    bench.server.send_rtcp(streams[1].0, b"report").unwrap();
    let frames = bench.received(2).1;
    assert_eq!(frames, [(2, b"more".to_vec()), (3, b"report".to_vec())]);
    assert_eq!(
        bench.ask(2, &request("TEARDOWN", MOVIE, 6, &id)).status,
        200
    );
}

#[test]
fn only_the_streams_of_the_connection_that_ended_are_detached() {
    let mut bench = Bench::connected();
    let (session, id) = bench.ready(1, 1);
    bench.accept(2);
    let got = bench.ask(2, &format!("{}Session: {id}\n", setup(1, TCP)));
    assert!(got.header("Transport").unwrap().contains("interleaved=0-1"));
    let udp = "RTP/AVP;unicast;dest_addr=\":4588\"/\":4589\"";
    bench.ask(2, &format!("{}Session: {id}\n", setup(2, udp)));
    let streams = bench.server.streams(session);
    bench.seen.clear();
    bench.server.on_closed(conn(1), bench.now).unwrap();
    let events = bench.events();
    assert!(
        matches!(&events[..], [ServerEvent::StreamDetached { stream, .. }] if *stream == streams[0].0),
        "{events:?}"
    );
    // The control connection is still the second one, and it is not idle.
    assert_eq!(bench.server.connection(session), Some(conn(2)));
    bench.server.on_closed(conn(2), bench.now).unwrap();
    assert_eq!(bench.events().len(), 1, "UDP does not depend on it");
    assert_eq!(bench.server.connection(session), None);
    assert_eq!(bench.server.state(session), Some(SessionState::Ready));
}

/// The transport of a stream moves, and its old channels are free again.
#[test]
fn a_transport_change_frees_the_old_channels() {
    let mut bench = Bench::connected();
    let (session, id) = bench.ready(1, 2);
    let first = bench.server.streams(session)[0].0;
    let udp = "RTP/AVP;unicast;dest_addr=\":4588\"/\":4589\"";
    bench.ask(1, &format!("{}Session: {id}\n", setup(0, udp)));
    assert!(matches!(
        bench.server.send_rtcp(first, b"x"),
        Err(ServerError::NoChannel(_))
    ));
    let got = bench.ask(1, &format!("{}Session: {id}\n", setup(2, TCP)));
    assert!(got.header("Transport").unwrap().contains("interleaved=0-1"));
    bench.feed(1, b"$\x00\x00\x01a$\x02\x00\x01b$\x09\x00\x01c");
    bench.serve();
    let streams = bench.server.streams(session);
    let owners: Vec<_> = bench
        .seen
        .iter()
        .filter_map(|event| match event {
            ServerEvent::Media { stream, frame, .. } => Some((frame.channel, *stream)),
            _ => None,
        })
        .collect();
    assert_eq!(
        owners,
        [(0, Some(streams[2].0)), (2, Some(streams[1].0)), (9, None)]
    );
}

#[test]
fn channels_do_not_clash_whatever_the_clients_ask_for() {
    let mut bench = Bench::connected();
    // Every client asks for 0-1, in one session after another.
    let mut seen = std::collections::BTreeSet::new();
    for session in 0..4 {
        let (_, _) = bench.ready(1, 2);
        let handle = bench.server.sessions().last().unwrap();
        for (stream, _) in bench.server.streams(handle) {
            let transport = bench.server.transport(stream).unwrap().to_string();
            assert!(seen.insert(transport.clone()), "{session}: {transport}");
        }
    }
    // §14: RTCP on the first free channel above RTP, on this connection alone.
    bench.accept(2);
    let lone = bench.ask(2, &setup(0, "RTP/AVP/TCP;unicast;interleaved=5"));
    assert!(lone.header("Transport").unwrap().contains("interleaved=5;"));
    let id = lone.session().unwrap().to_owned();
    let next = |bench: &mut Bench, stream, wanted: &str| {
        let transport = format!("RTP/AVP/TCP;unicast;interleaved={wanted}");
        let got = bench.ask(2, &format!("{}Session: {id}\n", setup(stream, &transport)));
        let transport = got.header("Transport").unwrap().to_owned();
        let channels = transport.split("interleaved=").nth(1).unwrap();
        channels.split(';').next().unwrap().to_owned()
    };
    assert_eq!(next(&mut bench, 1, "4-5"), "4-6");
    assert_eq!(next(&mut bench, 2, "5-6"), "0-1");
    assert_eq!(next(&mut bench, 3, "255"), "255");
    assert_eq!(
        next(&mut bench, 4, "254-255"),
        "2-3",
        "254 has none above it"
    );
    // Its own channels are free for a stream that is set up again.
    assert_eq!(next(&mut bench, 1, "4-6"), "4-6");
}

// --- Order ------------------------------------------------------------------

#[test]
fn answers_come_in_the_order_of_the_requests_while_the_host_takes_its_time() {
    let mut bench = Bench::connected();
    let uri = MOVIE.trim_end_matches('/');
    bench.send(
        1,
        &format!("DESCRIBE {uri} RTSP/2.0\nCSeq: 1\n\nOPTIONS * RTSP/2.0\nCSeq: 2\n\nBAD {uri} RTSP/2.0\nCSeq: 3\n\nDESCRIBE {uri} RTSP/2.0\nCSeq: 4"),
    );
    // The host sees one question at a time, and nothing overtakes it.
    let events = bench.events();
    assert_eq!(events.len(), 1);
    assert_eq!(bench.responses(1), []);
    bench.wait(Duration::from_secs(1));
    assert_eq!(bench.responses(1), []);
    let (request, answer) = movie(&bench.server, &events[0]).unwrap();
    bench
        .server
        .respond(request, answer.clone(), bench.now)
        .unwrap();
    let got = bench.responses(1);
    let got: Vec<_> = got.iter().map(|got| (got.cseq(), got.status)).collect();
    assert_eq!(got, [(1, 200), (2, 200), (3, 501)]);
    // One answer for each request.
    let again = bench.server.respond(request, answer, bench.now);
    assert!(matches!(again, Err(ServerError::UnknownRequest(of)) if of == request));
    answer_one(&mut bench);
    assert_eq!(bench.responses(1)[0].cseq(), 4);
}

fn small(inbound: usize, queued: usize) -> ServerConfig {
    let transport = limits().engine.transport.with_max_inbound_bytes(inbound);
    let engine = limits().engine.with_transport(transport);
    let bounds = limits()
        .with_engine(engine)
        .with_max_queued_requests(queued);
    counted(ServerConfig::new(bounds, Rtsp2ServerTimings::rfc7826()).unwrap())
}

/// Three requests are taken up, the others wait among the bytes received, and the reading stops when
/// these are as many as may be.
#[test]
fn the_reading_stops_at_the_byte_limit_and_an_answer_resumes_it() {
    let describe = |cseq: u32| format!("DESCRIBE {MOVIE} RTSP/2.0\r\nCSeq: {cseq}\r\n\r\n");
    let one = describe(1).len();
    let mut bench = Bench::new(small(6 * one, 3));
    bench.accept(1);
    let first: String = (1..=5).map(describe).collect();
    bench.feed(1, first.as_bytes());
    assert_eq!(bench.responses(1), []);
    assert!(bench.stopped.is_empty(), "there is room for one more");
    bench.feed(1, (describe(6) + &describe(7)).as_bytes());
    bench.responses(1);
    assert!(bench.stopped.contains(&conn(1)));
    // What was read already is not lost.
    let mut answered = Vec::new();
    for left in (1..=7).rev() {
        assert_eq!(bench.stopped.contains(&conn(1)), left >= 6, "{left}");
        answer_one(&mut bench);
        answered.extend(bench.responses(1).iter().map(super::bench::Got::cseq));
    }
    assert_eq!(answered, [1, 2, 3, 4, 5, 6, 7]);
    assert!(bench.stopped.is_empty());
}

#[test]
fn a_host_that_reads_on_all_the_same_loses_the_connection_at_twice_the_limit() {
    let mut bench = Bench::new(small(1000, 1));
    bench.accept(1);
    let describe = format!("DESCRIBE {MOVIE} RTSP/2.0\r\nCSeq: 1\r\n\r\n");
    bench.feed(1, describe.as_bytes());
    bench.feed(1, &vec![b'x'; 2000 - describe.len()]);
    bench.responses(1);
    assert!(bench.closed.is_empty() && bench.stopped.contains(&conn(1)));
    bench.feed(1, b"x");
    bench.responses(1);
    assert!(bench.closed.contains(&conn(1)));
    let events = bench.events();
    assert!(
        matches!(
            &events[..],
            [
                ServerEvent::Describe { .. },
                ServerEvent::Cancelled(_),
                ServerEvent::Disconnected {
                    reason: ConnectionEnd::Overrun,
                    ..
                }
            ]
        ),
        "{events:?}"
    );
}

/// The bytes of queued requests count as well as their number.
#[test]
fn a_few_large_requests_fill_the_queue_too() {
    let transport = limits().engine.transport.with_max_inbound_bytes(1000);
    let engine = limits().engine.with_transport(transport);
    let config = ServerConfig::new(limits().with_engine(engine), Rtsp2ServerTimings::rfc7826());
    let mut bench = Bench::new(counted(config.unwrap()));
    bench.accept(1);
    let describe = |cseq: u32| {
        let filler = "x".repeat(400);
        format!("DESCRIBE {MOVIE} RTSP/2.0\r\nCSeq: {cseq}\r\nX: {filler}\r\n\r\n")
    };
    bench.feed(1, (describe(1) + &describe(2)).as_bytes());
    bench.responses(1);
    assert!(bench.stopped.is_empty());
    bench.feed(1, describe(3).as_bytes());
    bench.responses(1);
    assert!(bench.stopped.contains(&conn(1)));
    for cseq in 1..=3 {
        answer_one(&mut bench);
        assert_eq!(bench.responses(1)[0].cseq(), cseq);
    }
    assert!(bench.stopped.is_empty());
}

/// §12 across connections: "the processing of the request MUST also have been finished before
/// processing the next request from the same agent".
#[test]
fn requests_in_one_session_wait_for_each_other_over_two_connections() {
    let mut bench = Bench::connected();
    let (session, id) = bench.ready(1, 2);
    bench.accept(2);
    bench.accept(3);
    bench.send(1, &request("PLAY", MOVIE, 1, &id));
    bench.send(2, &request("PAUSE", MOVIE, 2, &id));
    bench.send(3, &request("TEARDOWN", MOVIE, 3, &id));
    // Another session, and a request in none, do not wait.
    assert_eq!(bench.pending(), 1);
    bench.accept(4);
    bench.send(4, "OPTIONS * RTSP/2.0\nCSeq: 5");
    assert_eq!(bench.responses(4)[0].status, 200);

    let ServerEvent::Play { .. } = answer_one(&mut bench) else {
        panic!("PLAY first")
    };
    assert_eq!(bench.responses(1)[0].status, 200);
    assert_eq!(bench.server.state(session), Some(SessionState::Play));
    assert_eq!((bench.responses(2), bench.responses(3)), (vec![], vec![]));
    let ServerEvent::Pause { state, .. } = answer_one(&mut bench) else {
        panic!("then PAUSE")
    };
    assert_eq!(state, SessionState::Play);
    assert_eq!(bench.responses(2)[0].status, 200);
    assert_eq!(bench.responses(3)[0].status, 200);
    assert_eq!(bench.server.state(session), None);
}

#[test]
fn the_end_of_a_connection_lets_the_next_request_in_the_session_go_on() {
    let mut bench = Bench::connected();
    let (session, id) = bench.ready(1, 2);
    bench.accept(2);
    bench.send(1, &request("PLAY", MOVIE, 1, &id));
    bench.send(2, &request("PAUSE", MOVIE, 2, &id));
    let events = bench.events();
    let request = ticket(&events[0]).unwrap();
    bench.server.on_closed(conn(1), bench.now).unwrap();
    // The PLAY has not happened.
    let late = bench.server.respond(request, play(), bench.now);
    assert!(matches!(late, Err(ServerError::UnknownRequest(_))));
    let events = bench.events();
    assert!(
        matches!(events[0], ServerEvent::Cancelled(of) if of == request),
        "{events:?}"
    );
    let pause = events.iter().find_map(|event| match event {
        ServerEvent::Pause { request, state, .. } => Some((*request, *state)),
        _ => None,
    });
    let (pause, state) = pause.expect("the PAUSE has its turn");
    assert_eq!(state, SessionState::Ready);
    bench.server.respond(pause, paused(), bench.now).unwrap();
    assert_eq!(bench.responses(2)[0].status, 200);
    assert_eq!(bench.server.state(session), Some(SessionState::Ready));
}

/// Whatever ends the connection that has the turn: the host, too much input, or time.
#[test]
fn the_turn_passes_on_however_a_connection_ends() {
    for reason in [
        ConnectionEnd::Host,
        ConnectionEnd::Overrun,
        ConnectionEnd::Incomplete,
    ] {
        let mut bench = Bench::new(small(1000, 2));
        bench.accept(1);
        let (_, id) = bench.ready(1, 1);
        bench.accept(2);
        bench.send(1, &request("PLAY", MOVIE, 1, &id));
        bench.send(2, &request("TEARDOWN", MOVIE, 2, &id));
        assert_eq!(bench.responses(2), []);
        match reason {
            ConnectionEnd::Host => bench.server.disconnect(conn(1), bench.now).unwrap(),
            ConnectionEnd::Overrun => {
                bench.send(1, "OPTIONS * RTSP/2.0\nCSeq: 3");
                bench.feed(1, &[b'x'; 2001]);
            }
            _ => {
                bench.feed(1, b"OPT");
                bench.wait(Duration::from_secs(10));
            }
        }
        let got = bench.responses(2);
        assert_eq!(got.last().map(|got| got.status), Some(200), "{reason}");
        let ended = bench.events().into_iter().find_map(|event| match event {
            ServerEvent::Disconnected { reason, .. } => Some(reason),
            _ => None,
        });
        assert_eq!(ended, Some(reason));
    }
}

/// A client that keeps one connection busy does not keep another one from its turn.
#[test]
fn a_waiting_connection_goes_before_the_next_request_of_the_first() {
    let mut bench = Bench::connected();
    let (session, id) = bench.ready(1, 1);
    bench.accept(2);
    for cseq in 1..=3 {
        bench.send(1, &request("PLAY", MOVIE, cseq, &id));
    }
    bench.send(2, &request("TEARDOWN", MOVIE, 9, &id));
    answer_one(&mut bench);
    assert_eq!(bench.server.state(session), None);
    let first: Vec<_> = bench.responses(1).iter().map(|got| got.status).collect();
    assert_eq!(first, [200, 454, 454]);
    assert_eq!(bench.responses(2)[0].status, 200);
}

#[test]
fn a_cancelled_first_setup_makes_no_session() {
    let mut bench = Bench::connected();
    bench.send(1, &setup(0, TCP));
    let events = bench.events();
    let ServerEvent::Setup {
        request, offers, ..
    } = &events[0]
    else {
        panic!()
    };
    bench.server.disconnect(conn(1), bench.now).unwrap();
    let late = bench
        .server
        .respond(*request, set_up(&offers[0]), bench.now);
    assert!(matches!(late, Err(ServerError::UnknownRequest(_))));
    assert_eq!(bench.server.sessions().count(), 0);
    let events = bench.events();
    assert!(
        matches!(
            &events[..],
            [
                ServerEvent::Cancelled(_),
                ServerEvent::Disconnected {
                    reason: ConnectionEnd::Host,
                    ..
                }
            ]
        ),
        "{events:?}"
    );
}

/// Both sides send as much as they may before they read, over pipes that hold little. The server's
/// answers do not wait behind its reading, so both come to an end.
#[test]
fn two_peers_with_full_queues_and_narrow_pipes_make_progress() {
    const PIPE: usize = 60;
    const REQUESTS: u32 = 40;
    let bounds = limits().with_max_queued_requests(2);
    let config = ServerConfig::new(bounds, Rtsp2ServerTimings::rfc7826()).unwrap();
    let mut bench = Bench::new(counted(config));
    bench.accept(1);
    let mut to_server: Vec<u8> = (1..=REQUESTS)
        .flat_map(|cseq| format!("DESCRIBE {MOVIE} RTSP/2.0\r\nCSeq: {cseq}\r\n\r\n").into_bytes())
        .collect();
    let mut on_the_way = Vec::new();
    let mut read = Vec::new();
    let mut turns = 0;
    while !to_server.is_empty() || bench.pending() > 0 || !on_the_way.is_empty() {
        turns += 1;
        assert!(
            turns < 100_000,
            "stuck with {} bytes to send",
            to_server.len()
        );
        // The client writes only while the server reads.
        if !bench.stopped.contains(&conn(1)) {
            let count = to_server.len().min(PIPE);
            let piece: Vec<_> = to_server.drain(..count).collect();
            bench.feed(1, &piece);
        }
        // The host answers one request at a time, and only once the pipe took the last answer.
        if on_the_way.is_empty() && bench.pending() > 0 {
            answer_one(&mut bench);
        }
        bench.responses_into(1, &mut on_the_way);
        let count = on_the_way.len().min(PIPE);
        read.extend(on_the_way.drain(..count));
    }
    let answered: Vec<_> = super::bench::read_all(&read).0;
    let answered: Vec<_> = answered.iter().map(super::bench::Got::cseq).collect();
    assert_eq!(answered, (1..=REQUESTS).collect::<Vec<_>>());
}

// --- Pipelined-Requests, §18.33 ---------------------------------------------

fn pipelined(text: &str, number: &str) -> String {
    format!("{text}Pipelined-Requests: {number}\n")
}

#[test]
fn a_pipeline_is_bound_by_the_setup_that_makes_the_session() {
    let mut bench = Bench::connected();
    let play_it = format!("PLAY {MOVIE} RTSP/2.0\nCSeq: 5\n");
    let all = [setup(0, TCP), setup(1, TCP), play_it.clone()];
    let all: String = all
        .iter()
        .map(|one| pipelined(one, "7654") + "\n")
        .collect();
    bench.send(1, all.trim_end_matches('\n'));
    bench.serve();
    let got = bench.responses(1);
    let id = got[0].session().unwrap().to_owned();
    for got in &got {
        assert_eq!((got.status, got.session()), (200, Some(&*id)));
        assert_eq!(got.header("Pipelined-Requests"), Some("7654"));
    }
    assert_eq!(bench.server.sessions().count(), 1);
    assert_eq!(
        bench
            .server
            .streams(bench.server.sessions().next().unwrap())
            .len(),
        2
    );

    // The binding is that of one connection.
    bench.accept(2);
    assert_eq!(bench.ask(2, &pipelined(&play_it, "7654")).status, 454);
    // Another number is another context.
    assert_eq!(bench.ask(1, &pipelined(&play_it, "7655")).status, 454);
    // A Session header beside it wins, right or wrong, and the number is ignored.
    let both = pipelined(&request("PLAY", MOVIE, 6, "nobody"), "7654");
    assert_eq!(bench.ask(1, &both).status, 454);
    let both = pipelined(&request("PLAY", MOVIE, 6, &id), "1");
    let got = bench.ask(1, &both);
    assert_eq!((got.status, got.header("Pipelined-Requests")), (200, None));

    // "A server MUST delete the identifier and its binding upon the termination of that session."
    let teardown = format!("TEARDOWN {MOVIE} RTSP/2.0\nCSeq: 7\n");
    assert_eq!(bench.ask(1, &pipelined(&teardown, "7654")).status, 200);
    assert_eq!(bench.ask(1, &pipelined(&play_it, "7654")).status, 454);
    let got = bench.ask(1, &pipelined(&setup(0, TCP), "7654"));
    assert_eq!(got.status, 200);
    assert_ne!(got.session(), Some(&*id), "a new session");
}

/// The number of a connection may come again, and the same identifier on it is another binding.
#[test]
fn a_binding_goes_with_its_connection() {
    let mut bench = Bench::connected();
    let id = bench.ask(1, &pipelined(&setup(0, TCP), "5"));
    let id = id.session().unwrap().to_owned();
    bench.server.on_closed(conn(1), bench.now).unwrap();
    bench.accept(1);
    let other = bench.ask(1, &pipelined(&setup(0, TCP), "5"));
    let other = other.session().unwrap().to_owned();
    assert_ne!(other, id);
    bench.ask(1, &request("TEARDOWN", MOVIE, 1, &id));
    let got = bench.ask(
        1,
        &pipelined(&format!("PLAY {MOVIE} RTSP/2.0\nCSeq: 2\n"), "5"),
    );
    assert_eq!((got.status, got.session()), (200, Some(&*other)));
}

/// "A binding MUST NOT be created, if the request failed to create an RTSP session."
#[test]
fn a_pipeline_whose_setup_fails_has_no_session() {
    let mut bench = Bench::connected();
    let elsewhere = setup(0, TCP).replace("example.com/movie", "example.com/other");
    let play_it = format!("PLAY {MOVIE} RTSP/2.0\nCSeq: 5\n");
    let all: String = [elsewhere, play_it, setup(1, TCP)]
        .iter()
        .map(|one| pipelined(one, "1") + "\n")
        .collect();
    bench.send(1, all.trim_end_matches('\n'));
    bench.serve();
    let got = bench.responses(1);
    let status: Vec<_> = got.iter().map(|got| got.status).collect();
    assert_eq!(status, [404, 454, 200]);
    assert_eq!(got[1].session(), None);
}

/// §20.2.3 has at most 8 digits, and GStreamer 1.28.10 sends 9 or 10: the number is only compared.
#[test]
fn a_pipeline_number_of_a_real_client_is_taken() {
    let mut bench = Bench::connected();
    let got = bench.ask(1, &pipelined(&setup(0, TCP), "745133822"));
    assert_eq!(got.status, 200);
    let play_it = format!("PLAY {MOVIE} RTSP/2.0\nCSeq: 5\n");
    assert_eq!(bench.ask(1, &pipelined(&play_it, "0745133822")).status, 200);
    for bad in ["-1", "x", "", "1, 2", "99999999999999999999"] {
        assert_eq!(
            bench.ask(1, &pipelined(&play_it, bad)).status,
            400,
            "{bad:?}"
        );
    }
    let twice = pipelined(&pipelined(&play_it, "745133822"), "745133822");
    assert_eq!(bench.ask(1, &twice).status, 400);
}

// --- Time -------------------------------------------------------------------

#[test]
fn a_100_goes_out_every_five_seconds_for_each_request_that_waits() {
    let mut bench = Bench::connected();
    let describe = |cseq: u32| format!("DESCRIBE {MOVIE} RTSP/2.0\nCSeq: {cseq}\nTimestamp: 1.5");
    bench.send(1, &describe(1));
    bench.wait(Duration::from_secs(2));
    bench.send(1, &describe(2));
    let continued = |bench: &mut Bench| {
        let got = bench.responses(1);
        assert!(got.iter().all(|got| got.status == 100));
        assert!(got.iter().all(|got| got.header("Timestamp") == Some("1.5")));
        got.iter().map(super::bench::Got::cseq).collect::<Vec<_>>()
    };
    bench.wait(Duration::from_millis(2_999));
    assert_eq!(continued(&mut bench), [] as [u32; 0]);
    bench.wait(Duration::from_millis(1));
    assert_eq!(continued(&mut bench), [1]);
    bench.wait(Duration::from_secs(2));
    assert_eq!(continued(&mut bench), [2]);
    bench.wait(Duration::from_secs(3));
    assert_eq!(continued(&mut bench), [1]);
    // A host that comes late sends one, not one for each interval.
    bench.wait(Duration::from_secs(60));
    assert_eq!(continued(&mut bench), [1, 2]);
    bench.serve();
    let got = bench.responses(1);
    assert_eq!((got[0].cseq(), got[1].cseq()), (1, 2));
    assert!(got.iter().all(|got| got.status == 200));
}

/// While a stream plays the host always has something to take. That is no reason to leave a client
/// without its 100, and one 100 it has not taken is a reason not to add another.
#[test]
fn media_that_waits_to_be_written_does_not_hold_back_a_100() {
    let mut bench = Bench::connected();
    let (session, _) = bench.playing(1, 1);
    let stream = bench.server.streams(session)[0].0;
    bench.send(1, &format!("DESCRIBE {MOVIE} RTSP/2.0\nCSeq: 20"));
    let mut continued = 0;
    for _ in 0..600 {
        bench.server.send_rtp(stream, b"packet").unwrap();
        bench.wait(Duration::from_millis(20));
        let (responses, frames) = bench.received(1);
        assert_eq!(frames.len(), 1);
        assert!(responses.iter().all(|got| got.status == 100));
        continued += responses.len();
    }
    assert_eq!(continued, 2, "12 seconds, one every 5");

    for _ in 0..600 {
        bench.server.send_rtp(stream, b"packet").unwrap();
        bench.wait(Duration::from_millis(20));
    }
    let (responses, frames) = bench.received(1);
    assert_eq!((responses.len(), frames.len()), (1, 600));
}

/// A request that is refused by its head waits for its turn like any other, and what the server keeps
/// of it counts.
#[test]
fn refused_requests_count_against_the_bytes_a_connection_may_hold() {
    for refused in ["DESCRIBE x://h/ RTSP/2.0", "DESCRIBE rtsp://h/ RTSP/3.0"] {
        let mut bench = Bench::connected();
        let transport = limits().engine.transport;
        bench.send(1, &format!("DESCRIBE {MOVIE} RTSP/2.0\nCSeq: 1"));
        let filler = "a".repeat(transport.max_head_bytes / 2);
        let one = wire(&format!("{refused}\nCSeq: 2\nProxy-Supported: {filler}"));
        let mut fed = 0;
        for piece in one.repeat(40).as_bytes().chunks(4096) {
            if bench.stopped.contains(&conn(1)) {
                break;
            }
            bench.feed(1, piece);
            assert_eq!(bench.responses(1), []);
            fed += piece.len();
        }
        assert!(
            bench.stopped.contains(&conn(1)),
            "{refused}: {fed} bytes in"
        );
        assert!(
            fed <= transport.max_inbound_bytes + one.len(),
            "{refused}: {fed} bytes held"
        );
    }
}

/// A 100 is in RTSP 2.0 and has a CSeq, so a request in 1.0 and one without a number get none.
#[test]
fn a_100_is_for_requests_that_can_have_one() {
    let mut bench = Bench::connected();
    for text in [
        &*format!("DESCRIBE {MOVIE} RTSP/2.0\nCSeq: 1"),
        "OPTIONS * RTSP/1.0\nCSeq: 2",
        "OPTIONS * RTSP/2.0\nX: 3",
        "OPTIONS * RTSP/3.0\nCSeq: 4",
    ] {
        bench.send(1, text);
    }
    bench.wait(Duration::from_secs(5));
    let got: Vec<_> = bench
        .responses(1)
        .iter()
        .map(super::bench::Got::cseq)
        .collect();
    assert_eq!(got, [1, 4]);
    bench.serve();
    let got: Vec<_> = bench.responses(1).iter().map(|got| got.status).collect();
    assert_eq!(got, [200, 505, 400, 505]);
}

/// What follows the last request of a connection is not looked at while that waits.
#[test]
fn nothing_behind_the_last_request_is_read() {
    let mut bench = Bench::connected();
    let describe = format!("DESCRIBE {MOVIE} RTSP/2.0\r\nCSeq: 1\r\n");
    for (first, second, answers) in [
        ("\r\n", "OPTIONS * RTSP/2.0\nX: y\r\n\r\n", 2),
        ("Connection: close\r\n\r\n", "", 1),
    ] {
        let options = "OPTIONS * RTSP/2.0\r\nCSeq: 2\r\n\r\n".repeat(20);
        let all = format!("{describe}{first}{second}$\0\0\x01a{options}");
        bench.feed(1, all.as_bytes());
        assert_eq!(bench.pending(), 1);
        assert_eq!(bench.responses(1), []);
        assert!(bench.stopped.is_empty());
        bench.serve();
        assert_eq!(bench.responses(1).len(), answers);
        assert!(bench.closed.remove(&conn(1)));
        bench.accept(1);
    }
}

#[test]
fn a_connection_with_a_session_is_never_idle_and_one_without_ends() {
    let mut bench = Bench::connected();
    let (_, id) = bench.ready(1, 1);
    bench.wait(Duration::from_secs(3600));
    bench.responses(1);
    assert!(bench.closed.is_empty());
    // §10.3: at least 10 seconds after the TEARDOWN of the last session.
    bench.ask(1, &request("TEARDOWN", MOVIE, 1, &id));
    bench.wait(Duration::from_millis(9_999));
    assert_eq!(bench.responses(1), []);
    assert!(bench.closed.is_empty());
    // A sign of life starts it again.
    bench.ask(1, "OPTIONS * RTSP/2.0\nCSeq: 2");
    bench.wait(Duration::from_millis(9_999));
    assert!(bench.responses(1).is_empty() && bench.closed.is_empty());
    bench.wait(Duration::from_millis(1));
    bench.responses(1);
    assert!(bench.closed.contains(&conn(1)));
    let last = bench.events().pop();
    assert!(
        matches!(
            last,
            Some(ServerEvent::Disconnected {
                reason: ConnectionEnd::Idle,
                ..
            })
        ),
        "{last:?}"
    );
    assert_eq!(bench.server.next_deadline(), None);
}

/// The time runs from the answer, however long that took, and nothing read is no sign of life.
#[test]
fn an_idle_connection_has_its_time_from_the_last_answer() {
    let mut bench = Bench::connected();
    bench.send(1, &format!("DESCRIBE {MOVIE} RTSP/2.0\nCSeq: 1"));
    bench.wait(Duration::from_secs(60));
    answer_one(&mut bench);
    bench.responses(1);
    bench.wait(Duration::from_secs(5));
    bench.feed(1, b"");
    bench.wait(Duration::from_millis(4_999));
    bench.responses(1);
    assert!(bench.closed.is_empty());
    bench.wait(Duration::from_millis(1));
    bench.responses(1);
    assert!(bench.closed.contains(&conn(1)));
}

/// The session leaves a connection by a request over another.
#[test]
fn a_connection_that_lost_its_session_to_another_ends() {
    let mut bench = Bench::connected();
    let (session, id) = bench.ready(1, 1);
    bench.wait(Duration::from_secs(59));
    bench.accept(2);
    bench.ask(2, &request("SET_PARAMETER", MOVIE, 1, &id));
    bench.wait(Duration::from_millis(9_999));
    bench.responses(1);
    assert!(bench.closed.is_empty());
    bench.wait(Duration::from_millis(1));
    bench.responses(1);
    assert_eq!(bench.closed.iter().copied().collect::<Vec<_>>(), [conn(1)]);
    assert_eq!(bench.server.state(session), Some(SessionState::Ready));
}

#[test]
fn a_message_that_stops_half_way_ends_the_connection() {
    let mut bench = Bench::connected();
    bench.ready(1, 1);
    for part in ["OPTIONS * RTS", "P/2.0\r\n", "CSeq: 4\r\n"] {
        bench.feed(1, part.as_bytes());
        bench.wait(Duration::from_millis(9_999));
        assert!(bench.responses(1).is_empty() && bench.closed.is_empty());
    }
    bench.feed(1, b"\r\n");
    assert_eq!(bench.responses(1)[0].cseq(), 4);
    bench.wait(Duration::from_secs(1000));
    assert!(bench.responses(1).is_empty() && bench.closed.is_empty());
    bench.feed(1, b"$\x00\x00\x05abc");
    bench.wait(Duration::from_secs(10));
    bench.responses(1);
    assert!(bench.closed.contains(&conn(1)));
    let events = bench.events();
    assert!(
        events.iter().any(|event| matches!(
            event,
            ServerEvent::Disconnected {
                reason: ConnectionEnd::Incomplete,
                ..
            }
        )),
        "{events:?}"
    );
}

/// A head whose body does not come is no better, and neither is the rest of a body nobody wants.
#[test]
fn a_body_that_does_not_come_ends_the_connection() {
    for (text, status) in [("CSeq: 1", None), ("X: 1", Some(400))] {
        for part in ["", "ab"] {
            let mut bench = Bench::connected();
            let head = format!("OPTIONS * RTSP/2.0\r\n{text}\r\nContent-Length: 3\r\n\r\n{part}");
            bench.feed(1, head.as_bytes());
            let got = bench.responses(1);
            assert_eq!(got.first().map(|got| got.status), status);
            bench.wait(Duration::from_millis(9_999));
            assert!(bench.responses(1).is_empty() && bench.closed.is_empty());
            bench.wait(Duration::from_millis(1));
            bench.responses(1);
            assert!(bench.closed.contains(&conn(1)), "{text} {part}");
            let is_incomplete = |event: &ServerEvent| {
                let ServerEvent::Disconnected { reason, .. } = event else {
                    return false;
                };
                *reason == ConnectionEnd::Incomplete
            };
            assert!(bench.events().iter().any(is_incomplete), "{text} {part}");
        }
    }
}

/// Nothing is read behind the last request, so the reading does not go on for it either.
#[test]
fn the_reading_does_not_resume_for_a_connection_that_ends() {
    let describe = |more: &str| format!("DESCRIBE {MOVIE} RTSP/2.0\r\nCSeq: 1\r\n{more}\r\n");
    let input = describe("").repeat(2) + &describe("Connection: close\r\n");
    let mut bench = Bench::new(small(input.len(), 2));
    bench.accept(1);
    bench.feed(1, input.as_bytes());
    for _ in 0..3 {
        bench.responses(1);
        assert!(bench.stopped.contains(&conn(1)));
        answer_one(&mut bench);
    }
    assert_eq!(bench.responses(1).len(), 1);
    assert!(bench.closed.contains(&conn(1)));
}

/// One message may be larger than what may wait, when nothing waits.
#[test]
fn a_large_message_does_not_stop_the_reading() {
    let mut bench = Bench::new(small(1000, 3));
    bench.accept(1);
    bench.feed(
        1,
        b"OPTIONS * RTSP/2.0\r\nCSeq: 1\r\nContent-Length: 3000\r\n\r\n",
    );
    for _ in 0..3 {
        assert_eq!(bench.responses(1), []);
        assert!(bench.stopped.is_empty());
        bench.feed(1, &[b'x'; 1000]);
    }
    assert_eq!(bench.responses(1)[0].status, 200);
}

/// The turn that comes to a connection is for one request. The next one has to wait again.
#[test]
fn a_turn_is_for_one_request() {
    let mut bench = Bench::connected();
    (2..=3).for_each(|number| bench.accept(number));
    let (_, id) = bench.ready(1, 1);
    bench.send(1, &request("PLAY", MOVIE, 1, &id));
    bench.send(2, &request("SET_PARAMETER", MOVIE, 2, &id));
    bench.send(2, &request("PAUSE", MOVIE, 3, &id));
    bench.send(3, &request("PAUSE", MOVIE, 4, &id));
    let mut asked = Vec::new();
    while bench.pending() > 0 {
        let event = answer_one(&mut bench);
        asked.push(super::bench::ticket(&event).unwrap().connection());
    }
    assert_eq!(asked, [conn(1), conn(3), conn(2)]);
}

/// What came after the last request is nobody's message, so nothing of it is late.
#[test]
fn bytes_behind_the_last_request_do_not_end_the_connection() {
    let mut bench = Bench::connected();
    let last = format!("DESCRIBE {MOVIE} RTSP/2.0\r\nCSeq: 1\r\nConnection: close\r\n\r\n");
    bench.feed(1, format!("{last}OPTIONS").as_bytes());
    bench.wait(Duration::from_secs(60));
    bench.serve();
    let got: Vec<_> = bench.responses(1).iter().map(|got| got.status).collect();
    assert_eq!(got, [100, 200]);
}

/// A message on its way is a sign of life, however short a silence may be.
#[test]
fn a_connection_is_not_idle_in_the_middle_of_a_message() {
    let timings = Rtsp2ServerTimings::rfc7826().with_linger(Duration::from_secs(1));
    let mut bench = Bench::new(counted(ServerConfig::new(limits(), timings).unwrap()));
    bench.accept(1);
    bench.feed(1, b"OPTIONS * RT");
    bench.wait(Duration::from_secs(9));
    bench.feed(1, b"SP/2.0\r\nCSeq: 1\r\n\r\n");
    assert_eq!(bench.responses(1)[0].status, 200);
    assert!(bench.closed.is_empty());
    bench.wait(Duration::from_secs(1));
    bench.responses(1);
    assert!(bench.closed.contains(&conn(1)));
}

/// The linger of a connection without a session counts from its last request that was let in, so a
/// byte or a refused request now and then does not hold its place.
#[test]
fn a_connection_without_a_session_is_not_kept_by_bytes_or_refused_requests() {
    for sign in [&b"\r\n"[..], b"NOT A REQUEST\r\n\r\n"] {
        let mut bench = Bench::connected();
        for _ in 0..4 {
            bench.wait(Duration::from_secs(9));
            if bench.closed.contains(&conn(1)) {
                break;
            }
            bench.feed(1, sign);
            bench.responses(1);
        }
        assert!(bench.closed.contains(&conn(1)), "{sign:?}");
    }
}

/// A request that is let in counts, and one whose pieces each come within the message timeout is
/// served however long the whole takes (bounded by the head limit and `max_inbound_bytes`).
#[test]
fn a_slow_request_within_the_limits_is_served_after_more_than_the_linger() {
    let mut bench = Bench::connected();
    bench.feed(1, b"OPTIONS * RTSP/2.0\r\nCSeq: 1\r\n");
    for number in 0..6 {
        bench.wait(Duration::from_secs(9));
        bench.feed(1, format!("X-Slow-{number}: a\r\n").as_bytes());
    }
    bench.feed(1, b"\r\n");
    assert_eq!(bench.responses(1).last().unwrap().status, 200);
    assert!(bench.closed.is_empty());
    bench.wait(Duration::from_secs(9));
    bench.feed(1, b"OPTIONS * RTSP/2.0\r\nCSeq: 2\r\n\r\n");
    assert_eq!(bench.responses(1).last().unwrap().status, 200);
    assert!(bench.closed.is_empty());
}

/// A valid head sent a byte at a time, each within the message timeout, still ends: a connection without
/// a session has a limit on the whole message (RFC 7826 §10.3), so every slot comes free.
#[test]
fn a_dripped_message_on_a_connection_without_a_session_ends_at_the_message_limit() {
    const CONNECTIONS: u64 = 1024;
    const PACE: Duration = Duration::from_secs(9);
    let timings = Rtsp2ServerTimings::rfc7826();
    let config =
        ServerConfig::new(limits().with_max_connections(CONNECTIONS as usize), timings).unwrap();
    let mut bench = Bench::new(counted(config));
    for number in 1..=CONNECTIONS {
        bench.accept(number);
    }
    let padding = "X-Padding: abcdefghijklmnopqrstuvwxyz\r\n".repeat(20);
    let head = format!("OPTIONS * RTSP/2.0\r\nCSeq: 1\r\n{padding}\r\n").into_bytes();
    let drip_time = PACE * u32::try_from(head.len()).unwrap();
    assert!(drip_time > timings.message_limit);
    let mut elapsed = Duration::ZERO;
    for sent in 0..head.len() {
        bench.wait(PACE);
        elapsed += PACE;
        bench.responses(1);
        if elapsed <= timings.message_limit {
            assert!(bench.closed.is_empty(), "closed at {elapsed:?}");
        }
        for number in 1..=CONNECTIONS {
            if !bench.closed.contains(&conn(number)) {
                bench.feed(number, &head[sent..=sent]);
            }
        }
    }
    assert!(elapsed > timings.message_limit);
    bench.wait(PACE);
    bench.responses(1);
    assert_eq!(bench.closed.len(), CONNECTIONS as usize);
    bench.accept(CONNECTIONS + 1);
}

/// While the server does not read, the rest of a message cannot come.
#[test]
fn a_message_is_not_late_while_the_reading_is_stopped() {
    let bounds = limits().with_max_queued_requests(1);
    let config = ServerConfig::new(bounds, Rtsp2ServerTimings::rfc7826()).unwrap();
    let mut bench = Bench::new(counted(config));
    bench.accept(1);
    let describe = format!("DESCRIBE {MOVIE} RTSP/2.0\r\nCSeq: 1\r\n\r\n");
    bench.feed(1, format!("{describe}OPTIONS * RT").as_bytes());
    bench.wait(Duration::from_secs(60));
    bench.serve();
    assert_eq!(bench.responses(1).last().unwrap().status, 200);
    assert!(bench.closed.is_empty() && bench.stopped.is_empty());
    bench.wait(Duration::from_millis(9_999));
    assert!(bench.responses(1).is_empty() && bench.closed.is_empty());
    bench.wait(Duration::from_millis(1));
    bench.responses(1);
    assert!(bench.closed.contains(&conn(1)));
}

#[test]
fn a_connection_ends_after_the_answer_to_a_request_that_says_so() {
    let mut bench = Bench::connected();
    let (session, id) = bench.ready(1, 1);
    let last = request("PLAY", MOVIE, 1, &id) + "Connection: close\n";
    bench.send(1, &last);
    bench.send(1, "OPTIONS * RTSP/2.0\nCSeq: 2");
    bench.serve();
    let got = bench.responses(1);
    assert_eq!(got.len(), 1, "nothing after it is read");
    assert_eq!(
        (got[0].status, got[0].header("Connection")),
        (200, Some("close"))
    );
    assert!(bench.closed.contains(&conn(1)));
    assert_eq!(bench.server.state(session), Some(SessionState::Play));
    assert!(bench.seen.iter().any(|event| matches!(
        event,
        ServerEvent::Disconnected {
            reason: ConnectionEnd::ClientCloses,
            ..
        }
    )));
}

#[test]
fn a_connection_is_over_once_and_its_number_is_free_again() {
    let mut bench = Bench::connected();
    let taken = bench
        .server
        .on_accept(conn(1), PEER.parse().unwrap(), Security::Plain, bench.now);
    assert!(matches!(taken, Err(ServerError::ConnectionInUse(_))));
    bench.server.disconnect(conn(1), bench.now).unwrap();
    // The host has not seen the Close yet: what it says about the connection is late, not wrong.
    bench
        .server
        .on_data(conn(1), b"OPTIONS", bench.now)
        .unwrap();
    bench.server.on_closed(conn(1), bench.now).unwrap();
    bench.server.disconnect(conn(1), bench.now).unwrap();
    let taken = bench
        .server
        .on_accept(conn(1), PEER.parse().unwrap(), Security::Plain, bench.now);
    assert!(matches!(taken, Err(ServerError::ConnectionInUse(_))));
    bench.responses(1);
    assert!(bench.closed.remove(&conn(1)));
    for refused in [
        bench.server.on_data(conn(1), b"x", bench.now),
        bench.server.on_closed(conn(1), bench.now),
        bench.server.disconnect(conn(1), bench.now),
    ] {
        assert!(matches!(refused, Err(ServerError::UnknownConnection(_))));
    }
    bench.accept(1);
    assert_eq!(bench.ask(1, "OPTIONS * RTSP/2.0\nCSeq: 2").status, 200);
}

/// What was to be written to a connection that ended is not handed out any more.
#[test]
fn a_closed_connection_gets_no_actions() {
    let mut bench = Bench::connected();
    bench.accept(2);
    for number in [1, 2] {
        bench.send(number, "OPTIONS * RTSP/2.0\nCSeq: 2");
    }
    bench.server.on_closed(conn(1), bench.now).unwrap();
    assert_eq!(bench.responses(2).len(), 1);
    assert_eq!(bench.responses(1), []);
}

#[test]
fn a_forgotten_session_answers_454_and_its_open_request_too() {
    let mut bench = Bench::connected();
    let (session, id) = bench.playing(1, 2);
    bench.accept(2);
    bench.send(1, &request("PAUSE", MOVIE, 1, &id));
    bench.send(2, &request("PAUSE", MOVIE, 2, &id));
    let pause = ticket(&bench.events()[0]).unwrap();
    bench.server.forget(session, bench.now).unwrap();
    for number in [1, 2] {
        let got = bench.responses(number);
        assert_eq!((got[0].status, got[0].session()), (454, None));
    }
    assert!(matches!(bench.events()[0], ServerEvent::Cancelled(of) if of == pause));
    let late = bench.server.respond(pause, paused(), bench.now);
    assert!(matches!(late, Err(ServerError::UnknownRequest(_))));
    let twice = bench.server.forget(session, bench.now);
    assert!(matches!(twice, Err(ServerError::UnknownSession(_))));
    // What waited behind that request has its turn.
    let (session, id) = bench.ready(1, 1);
    bench.send(1, &request("PAUSE", MOVIE, 1, &id));
    bench.send(1, "OPTIONS * RTSP/2.0\nCSeq: 2");
    bench.server.forget(session, bench.now).unwrap();
    let got: Vec<_> = bench.responses(1).iter().map(|got| got.status).collect();
    assert_eq!(got, [454, 200]);
    bench.events();
    // Its channels are free.
    assert_eq!(bench.ask(1, "OPTIONS * RTSP/2.0\nCSeq: 2").status, 200);
    let got = bench.ask(1, &setup(0, TCP));
    assert!(got.header("Transport").unwrap().contains("interleaved=0-1"));
}

#[test]
fn media_goes_out_in_play_only_and_on_channels_that_exist() {
    let mut bench = Bench::connected();
    let (session, id) = bench.ready(1, 1);
    let stream = bench.server.streams(session)[0].0;
    let refused = bench.server.send_rtp(stream, b"x");
    assert!(matches!(refused, Err(ServerError::NotPlaying(of)) if of == stream));
    bench.server.send_rtcp(stream, b"bye").unwrap();
    assert_eq!(bench.received(1).1, [(1, b"bye".to_vec())]);
    bench.ask(1, &request("PLAY", MOVIE, 1, &id));
    bench.server.send_rtp(stream, b"x").unwrap();
    assert!(matches!(
        bench.server.send_rtp(stream, &vec![0; 65_536]),
        Err(ServerError::Engine(_))
    ));
    assert_eq!(bench.received(1).1, [(0, b"x".to_vec())]);
    bench.ask(1, &request("TEARDOWN", MOVIE, 2, &id));
    let refused = bench.server.send_rtp(stream, b"x");
    assert!(matches!(refused, Err(ServerError::UnknownStream(_))));
    // One channel, and RTCP not multiplexed: the client does not want RTCP.
    bench.ask(1, &setup(0, "RTP/AVP/TCP;unicast;interleaved=4"));
    let session = bench.server.sessions().next().unwrap();
    let stream = bench.server.streams(session)[0].0;
    let refused = bench.server.send_rtcp(stream, b"x");
    assert!(matches!(refused, Err(ServerError::NoChannel(_))));
}

#[test]
fn a_stream_that_was_taken_out_can_come_back() {
    let mut bench = Bench::connected();
    let (session, id) = bench.ready(1, 2);
    let before = bench.server.streams(session);
    bench.ask(1, &request("TEARDOWN", &track(0), 1, &id));
    let removed = bench.seen.pop();
    assert!(
        matches!(removed, Some(ServerEvent::StreamRemoved { stream, .. }) if stream == before[0].0)
    );
    assert_eq!(bench.server.transport(before[0].0), None);
    bench.seen.clear();
    let got = bench.ask(1, &format!("{}Session: {id}\n", setup(0, TCP)));
    assert!(got.header("Transport").unwrap().contains("interleaved=0-1"));
    let after = bench.server.streams(session);
    assert_eq!(after.len(), 2);
    assert_ne!(after[1].0, before[0].0, "a handle is used once");
}

#[test]
fn a_host_error_needs_no_session() {
    let mut bench = Bench::connected();
    bench.send(
        1,
        &format!("GET_PARAMETER {MOVIE} RTSP/2.0\nCSeq: 1\nMedia-Range:"),
    );
    let request = ticket(&bench.events()[0]).unwrap();
    let error = ErrorAnswer::new(StatusCode::NotFound).unwrap();
    bench.server.respond(request, error, bench.now).unwrap();
    let got = &bench.responses(1)[0];
    assert_eq!((got.status, got.session()), (404, None));
}
