//! The RTMP engines of `rtmp_runtime::engine` on the engine contract: driven in memory, against
//! the present sessions and against the async adapter, with the timers the caller gives.

use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use rtmp_runtime::amf0::Amf0Value;
use rtmp_runtime::client::ClientSession;
use rtmp_runtime::engine::{Bounds, Client, ClientEvent, Disconnect, EngineError, Server, Timings};
use rtmp_runtime::ids::Timestamp;
use rtmp_runtime::server::ServerSession;

use crate::support;

fn client(app: &str, key: &str) -> Client {
    let mut cfg = support::client_config();
    cfg.app = app.to_string();
    cfg.stream_key = key.to_string();
    cfg.tc_url = Some(format!("rtmp://example.test:1935/{app}"));
    Client::new(
        cfg,
        Timings::for_profile(broadcast_core::Profile::Server),
        Bounds::for_profile(broadcast_core::Profile::Server),
    )
}

fn server_engine() -> Server {
    Server::new(
        support::server_config(),
        Timings::for_profile(broadcast_core::Profile::Server),
        Bounds::for_profile(broadcast_core::Profile::Server),
    )
}

fn at(ms: u64) -> Instant {
    Instant::from_millis(ms)
}

/// The driver loop of the contract: events first, then what to write, then the wait.
fn drain<C: Connection>(
    conn: &mut C,
    now: Instant,
    out: &mut Vec<u8>,
    events: &mut Vec<C::Event>,
) -> bool {
    while let Some(event) = conn.next_event() {
        events.push(event);
    }
    let mut closed = false;
    while let Some(action) = conn.poll(now) {
        match action {
            Action::Send(bytes) => out.extend_from_slice(bytes.as_ref()),
            Action::Close => {
                closed = true;
                break;
            }
            _ => {}
        }
    }
    while let Some(event) = conn.next_event() {
        events.push(event);
    }
    closed
}

/// A scripted publishing session: the client and server engines pump each other until the
/// client publishes.
fn publish_until_ready(
    client: &mut Client,
    server: &mut Server,
    now: Instant,
) -> (Vec<u8>, Vec<u8>, Vec<(String, String)>) {
    let (mut client_bytes, mut server_bytes, mut log) = (Vec::new(), Vec::new(), Vec::new());
    client.on_connected(now).unwrap();
    server.on_connected(now).unwrap();
    drain(client, now, &mut client_bytes, &mut Vec::new());
    for _ in 0..8 {
        if client_bytes.is_empty() && !client.is_publishing() {
            break;
        }
        let to_server = std::mem::take(&mut client_bytes);
        server.on_data(&to_server, now).unwrap();
        let mut server_events = Vec::new();
        drain(server, now, &mut server_bytes, &mut server_events);
        for event in server_events {
            log.push(("server".to_string(), event.name().to_string()));
        }
        let to_client = std::mem::take(&mut server_bytes);
        client.on_data(&to_client, now).unwrap();
        let mut client_events = Vec::new();
        drain(client, now, &mut client_bytes, &mut client_events);
        for event in client_events {
            log.push(("client".to_string(), event.name().to_string()));
        }
        if client.is_publishing() && client_bytes.is_empty() {
            break;
        }
    }
    (client_bytes, server_bytes, log)
}

#[test]
fn a_client_engine_publishes_through_a_server_engine() {
    let now = at(0);
    let mut client = client("live", "key");
    let mut server = server_engine();
    let (_, _, log) = publish_until_ready(&mut client, &mut server, now);
    assert!(client.is_publishing(), "client reached Publishing");
    let client_events: Vec<&str> = log
        .iter()
        .filter(|(side, _)| side == "client")
        .map(|(_, name)| name.as_str())
        .collect();
    assert!(client_events.contains(&"connected"), "{client_events:?}");
    assert!(client_events.contains(&"publishing"), "{client_events:?}");
    let server_events: Vec<&str> = log
        .iter()
        .filter(|(side, _)| side == "server")
        .map(|(_, name)| name.as_str())
        .collect();
    assert!(server_events.contains(&"publish"), "{server_events:?}");
}

#[test]
fn the_engine_bytes_equal_the_present_client_and_server_sessions() {
    let app = "live";
    let key = "key";
    let mut cfg = support::client_config();
    cfg.app = app.into();
    cfg.stream_key = key.into();
    cfg.tc_url = Some(format!("rtmp://example.test:1935/{app}"));
    let mut present_client = ClientSession::new(cfg.clone());
    let mut present_server = ServerSession::new(support::server_config());
    let mut engine_client = Client::new(
        cfg,
        Timings::for_profile(broadcast_core::Profile::Server),
        Bounds::for_profile(broadcast_core::Profile::Server),
    );
    let mut engine_server = server_engine();

    let now = at(0);
    engine_client.on_connected(now).unwrap();
    engine_server.on_connected(now).unwrap();

    let mut from_client = present_client.start();
    let mut engine_client_out = Vec::new();
    drain(
        &mut engine_client,
        now,
        &mut engine_client_out,
        &mut Vec::new(),
    );
    assert_eq!(engine_client_out, from_client, "C0+C1");

    let mut engine_server_out = Vec::new();
    for _ in 0..8 {
        let (reply, _) = present_server.handle_data(&from_client).unwrap();
        engine_server.on_data(&from_client, now).unwrap();
        engine_server_out.clear();
        drain(
            &mut engine_server,
            now,
            &mut engine_server_out,
            &mut Vec::new(),
        );
        assert_eq!(engine_server_out, reply, "server reply");
        let (next, _) = present_client.handle_data(&engine_server_out).unwrap();
        engine_client.on_data(&engine_server_out, now).unwrap();
        engine_client_out.clear();
        drain(
            &mut engine_client,
            now,
            &mut engine_client_out,
            &mut Vec::new(),
        );
        assert_eq!(engine_client_out, next, "client reply");
        from_client = next;
        if present_client.is_publishing() {
            break;
        }
    }
    assert!(engine_client.is_publishing());
    assert!(present_client.is_publishing());

    for (timestamp, payload) in [
        (40u32, vec![0xAF, 0x01, 0x11, 0x22]),
        (80, vec![0x17, 0x01, 0, 0, 0, 0x33]),
    ] {
        let ts = Timestamp::from_millis(timestamp);
        let expected = if payload[0] == 0x17 {
            present_client.send_video(ts, &payload).unwrap()
        } else {
            present_client.send_audio(ts, &payload).unwrap()
        };
        engine_client_out.clear();
        if payload[0] == 0x17 {
            engine_client.send_video(ts, &payload, now).unwrap();
        } else {
            engine_client.send_audio(ts, &payload, now).unwrap();
        }
        drain(
            &mut engine_client,
            now,
            &mut engine_client_out,
            &mut Vec::new(),
        );
        assert_eq!(engine_client_out, expected, "media bytes");
    }

    let metadata = [("width".to_string(), Amf0Value::Number(1280.0))];
    let expected = present_client.send_metadata(&metadata).unwrap();
    engine_client.send_metadata(&metadata, now).unwrap();
    engine_client_out.clear();
    drain(
        &mut engine_client,
        now,
        &mut engine_client_out,
        &mut Vec::new(),
    );
    assert_eq!(engine_client_out, expected, "metadata bytes");
}

#[test]
fn a_disconnected_connection_tells_once_and_closes_last() {
    let now = at(0);
    let mut client = client("live", "key");
    client.on_connected(now).unwrap();
    let mut bytes = Vec::new();
    let mut events = Vec::new();
    assert!(!drain(&mut client, now, &mut bytes, &mut events));
    assert!(!bytes.is_empty());
    // The host closed the connection itself: no Close and no Send follow, the end is told
    // once.
    client.on_closed(now);
    let mut after = Vec::new();
    let closed = drain(&mut client, now, &mut after, &mut events);
    assert!(!closed, "the host closed it, so no Close action");
    assert!(after.is_empty(), "nothing is sent on a closed connection");
    assert!(matches!(
        events.last(),
        Some(ClientEvent::Disconnected(Disconnect::Closed))
    ));
    assert!(client.poll(now).is_none());
}

#[test]
fn the_engine_ending_tells_once_and_closes_after_the_event() {
    let now = at(0);
    let timings = Timings::for_profile(broadcast_core::Profile::Server)
        .with_handshake(core::time::Duration::from_secs(10))
        .with_read_idle(core::time::Duration::from_millis(500));
    let mut client = Client::new(
        {
            let mut cfg = support::client_config();
            cfg.app = "live".into();
            cfg.stream_key = "key".into();
            cfg
        },
        timings,
        Bounds::for_profile(broadcast_core::Profile::Server),
    );
    client.on_connected(now).unwrap();
    let mut out = Vec::new();
    let mut events = Vec::new();
    drain(&mut client, now, &mut out, &mut events);
    client.on_deadline(at(500));
    assert!(
        client.poll(now).is_none(),
        "Close waits for the event to be read"
    );
    // Input after the end, before Close is taken, was already on its way: Ok and ignored.
    assert!(client.on_data(b"garbage", now).is_ok());
    out.clear();
    let closed = drain(&mut client, now, &mut out, &mut events);
    assert!(closed, "Close comes after the last event");
    assert!(matches!(
        events.last(),
        Some(ClientEvent::Disconnected(Disconnect::Timeout {
            what: "read"
        }))
    ));
    // After Close is taken it is a mistake.
    assert!(client.on_data(b"garbage", now).is_err());
    assert!(client.poll(now).is_none());
}

#[test]
fn the_commands_refuse_a_mistake_of_the_caller() {
    let now = at(0);
    let mut client = client("live", "key");
    client.on_connected(now).unwrap();
    let error = client
        .send_audio(Timestamp::from_millis(0), &[1, 2, 3], now)
        .unwrap_err();
    assert!(matches!(error, EngineError::NotAllowed { .. }), "{error:?}");
    // Connecting twice is a caller mistake.
    assert!(matches!(
        client.on_connected(now),
        Err(EngineError::NotAllowed { .. })
    ));
}

#[test]
fn queued_bytes_over_the_bound_refuse_media_but_not_answers() {
    let now = at(0);
    let mut cfg = support::client_config();
    cfg.app = "live".into();
    cfg.stream_key = "key".into();
    cfg.tc_url = Some("rtmp://example.test:1935/live".into());
    let small_bound =
        Bounds::for_profile(broadcast_core::Profile::Server).with_max_queued_bytes(32);
    let mut client = Client::new(
        cfg,
        Timings::for_profile(broadcast_core::Profile::Server),
        small_bound,
    );
    let mut server = server_engine();
    client.on_connected(now).unwrap();
    server.on_connected(now).unwrap();
    for _ in 0..16 {
        let mut from_client = Vec::new();
        drain(&mut client, now, &mut from_client, &mut Vec::new());
        if !from_client.is_empty() {
            server.on_data(&from_client, now).unwrap();
        }
        let mut from_server = Vec::new();
        drain(&mut server, now, &mut from_server, &mut Vec::new());
        if !from_server.is_empty() {
            client.on_data(&from_server, now).unwrap();
        }
        if client.is_publishing() && from_client.is_empty() && from_server.is_empty() {
            break;
        }
    }
    assert!(
        client.is_publishing(),
        "the small bound must not block the publish answers"
    );
    // Empty the queue first: the publish answers already went out.
    let mut out = Vec::new();
    drain(&mut client, now, &mut out, &mut Vec::new());
    // 200 bytes of video plus its chunk headers is over the 32-byte bound.
    let error = client
        .send_video(Timestamp::from_millis(0), &[0x17; 200], now)
        .unwrap_err();
    assert!(
        matches!(error, EngineError::QueueFull { limit: 32, .. }),
        "{error:?}"
    );
    // A few bytes fit.
    client
        .send_audio(Timestamp::from_millis(0), &[0xAF, 0x01], now)
        .unwrap();
    // Polling frees the room again.
    let mut out = Vec::new();
    drain(&mut client, now, &mut out, &mut Vec::new());
    assert!(!out.is_empty());
    client
        .send_video(Timestamp::from_millis(0), &[0x17; 200], now)
        .unwrap_err();
}

#[test]
fn a_silent_peer_ends_with_timeout_read() {
    let now = at(0);
    let timings = Timings::for_profile(broadcast_core::Profile::Server)
        .with_handshake(core::time::Duration::from_secs(10))
        .with_read_idle(core::time::Duration::from_millis(500));
    let mut client = Client::new(
        {
            let mut cfg = support::client_config();
            cfg.app = "live".into();
            cfg.stream_key = "key".into();
            cfg
        },
        timings,
        Bounds::for_profile(broadcast_core::Profile::Server),
    );
    client.on_connected(now).unwrap();
    let mut out = Vec::new();
    let mut events = Vec::new();
    drain(&mut client, now, &mut out, &mut events);
    let deadline = client.next_deadline().expect("a deadline");
    assert_eq!(deadline, at(500), "the read idle deadline");
    client.on_data(&[], at(100)).unwrap();
    let deadline = client.next_deadline().expect("a deadline");
    assert_eq!(
        deadline,
        at(600),
        "an empty input is a sign of the peer? no: rearm"
    );
    client.on_deadline(at(599));
    drain(&mut client, at(599), &mut out, &mut events);
    assert!(events.is_empty(), "not yet");
    client.on_deadline(at(600));
    drain(&mut client, at(600), &mut out, &mut events);
    assert!(matches!(
        events.last(),
        Some(ClientEvent::Disconnected(Disconnect::Timeout {
            what: "read"
        }))
    ));
}

/// One FLV tag read back from `ServerEvent::Media` runs.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Tag {
    kind: u8,
    timestamp: u32,
    payload: Vec<u8>,
}

/// Parses the FLV bytes of the server engine's `Media` events (the first carries the FLV file
/// header).
fn flv_tags(events: &[rtmp_runtime::engine::ServerEvent]) -> Vec<Tag> {
    let mut bytes = Vec::new();
    for event in events {
        if let rtmp_runtime::engine::ServerEvent::Session(
            rtmp_runtime::server::ServerEvent::Media { flv },
        ) = event
        {
            bytes.extend_from_slice(flv);
        }
    }
    let mut at = if bytes.starts_with(b"FLV") { 13 } else { 0 };
    let mut tags = Vec::new();
    while at + 11 <= bytes.len() {
        let kind = bytes[at];
        let size = usize::from(bytes[at + 1]) << 16
            | usize::from(bytes[at + 2]) << 8
            | usize::from(bytes[at + 3]);
        let timestamp =
            u32::from_be_bytes([bytes[at + 7], bytes[at + 4], bytes[at + 5], bytes[at + 6]]);
        let payload = bytes[at + 11..at + 11 + size].to_vec();
        tags.push(Tag {
            kind,
            timestamp,
            payload,
        });
        at += 11 + size + 4;
    }
    tags
}

/// Pumps a fresh client engine and the new server engine against each other until the client
/// publishes; returns both.
fn publishing_pair(now: Instant, bounds: Bounds) -> (Client, Server) {
    let mut cfg = support::client_config();
    cfg.app = "live".into();
    cfg.stream_key = "key".into();
    cfg.tc_url = Some("rtmp://example.test:1935/live".into());
    let mut client = Client::new(
        cfg,
        Timings::for_profile(broadcast_core::Profile::Server),
        bounds,
    );
    let mut server = server_engine();
    client.on_connected(now).unwrap();
    server.on_connected(now).unwrap();
    for _ in 0..16 {
        let mut from_client = Vec::new();
        drain(&mut client, now, &mut from_client, &mut Vec::new());
        if !from_client.is_empty() {
            server.on_data(&from_client, now).unwrap();
        }
        let mut from_server = Vec::new();
        drain(&mut server, now, &mut from_server, &mut Vec::new());
        if !from_server.is_empty() {
            client.on_data(&from_server, now).unwrap();
        }
        if client.is_publishing() && from_client.is_empty() && from_server.is_empty() {
            break;
        }
    }
    assert!(client.is_publishing());
    (client, server)
}

#[test]
fn a_refused_message_leaves_the_session_as_it_was() {
    let now = at(0);
    let bound = 200usize;
    let bounds = Bounds::for_profile(broadcast_core::Profile::Server).with_max_queued_bytes(bound);
    let (mut client, mut server) = publishing_pair(now, bounds);
    let mut out = Vec::new();
    drain(&mut client, now, &mut out, &mut Vec::new());
    assert!(out.is_empty(), "the queue is empty after publishing");

    let mut accepted: Vec<(u32, Vec<u8>)> = Vec::new();
    let mut refused = 0usize;
    let mut server_events = Vec::new();
    for step in 0..40u32 {
        let payload: Vec<u8> = (0..40u8).map(|i| i.wrapping_add(step as u8)).collect();
        let timestamp = step * 20;
        match client.send_audio(Timestamp::from_millis(timestamp), &payload, now) {
            Ok(()) => {}
            Err(EngineError::QueueFull { .. }) => {
                refused += 1;
                // What is queued goes out, and the very same message is accepted then.
                let mut bytes = Vec::new();
                drain(&mut client, now, &mut bytes, &mut Vec::new());
                server.on_data(&bytes, now).unwrap();
                drain(&mut server, now, &mut Vec::new(), &mut server_events);
                client
                    .send_audio(Timestamp::from_millis(timestamp), &payload, now)
                    .expect("the room was freed by polling");
            }
            Err(other) => panic!("unexpected: {other:?}"),
        }
        accepted.push((timestamp, payload));
    }
    assert!(refused > 0, "the bound was reached at least once");
    let mut bytes = Vec::new();
    drain(&mut client, now, &mut bytes, &mut Vec::new());
    if !bytes.is_empty() {
        server.on_data(&bytes, now).unwrap();
    }
    drain(&mut server, now, &mut Vec::new(), &mut server_events);
    let got: Vec<(u32, Vec<u8>)> = flv_tags(&server_events)
        .into_iter()
        .filter(|tag| tag.kind == 8)
        .map(|tag| (tag.timestamp, tag.payload))
        .collect();
    assert_eq!(
        got, accepted,
        "every accepted message arrived exactly, in order"
    );
}

#[test]
fn a_refused_close_publish_leaves_the_session_publishing() {
    let now = at(0);
    // Big enough for the publishing exchange, too small for the two closing commands after a
    // message fills the queue.
    let bound = 140usize;
    let bounds = Bounds::for_profile(broadcast_core::Profile::Server).with_max_queued_bytes(bound);
    let (mut client, mut server) = publishing_pair(now, bounds);
    let mut out = Vec::new();
    drain(&mut client, now, &mut out, &mut Vec::new());
    assert!(out.is_empty());

    // Fill the queue with audio messages until close_publish does not fit.
    let mut messages = 0usize;
    let payload = vec![0xAB; 30];
    loop {
        match client.send_audio(Timestamp::from_millis(messages as u32 * 20), &payload, now) {
            Ok(()) => messages += 1,
            Err(EngineError::QueueFull { .. }) => break,
            Err(other) => panic!("unexpected: {other:?}"),
        }
        assert!(messages < 100, "the bound never fills");
    }
    assert!(
        matches!(
            client.close_publish(now),
            Err(EngineError::QueueFull { .. })
        ),
        "close_publish did not fit"
    );
    assert!(
        client.is_publishing(),
        "the refused close left it publishing"
    );

    // Poll the queue (the server reads the audio), then the closing commands go out and the
    // server sees the end.
    let mut bytes = Vec::new();
    drain(&mut client, now, &mut bytes, &mut Vec::new());
    server.on_data(&bytes, now).unwrap();
    let mut server_events = Vec::new();
    drain(&mut server, now, &mut Vec::new(), &mut server_events);
    let mut events = Vec::new();
    client.close_publish(now).expect("the room is free");
    assert!(!client.is_publishing(), "closing makes it not publishing");
    let mut bytes = Vec::new();
    drain(&mut client, now, &mut bytes, &mut events);
    server.on_data(&bytes, now).unwrap();
    drain(&mut server, now, &mut Vec::new(), &mut server_events);
    assert!(
        server_events.iter().any(|event| event.name() == "eof"),
        "the server saw the end: {server_events:?}"
    );
    let tags: Vec<Tag> = flv_tags(&server_events)
        .into_iter()
        .filter(|tag| tag.kind == 8)
        .collect();
    assert_eq!(
        tags.len(),
        messages,
        "every message before the close arrived"
    );
}

/// Server bytes of a connect / createStream / publish attempt refused with BadName (the
/// server expects another stream key), from the present sessions.
fn refused_publish_server_bytes() -> Vec<u8> {
    let mut cfg = support::client_config();
    cfg.app = "live".into();
    cfg.stream_key = "key".into();
    cfg.tc_url = Some("rtmp://example.test:1935/live".into());
    let mut client = ClientSession::new(cfg);
    let mut server = ServerSession::new(
        support::server_config().with_expected_stream_key(Some("other".to_string())),
    );
    let mut out = Vec::new();
    let mut to_server = client.start();
    for _ in 0..16 {
        let (reply, _) = server.handle_data(&to_server).expect("server");
        out.extend_from_slice(&reply);
        let (next, events) = client.handle_data(&reply).expect("client");
        let done = events.iter().any(|event| {
            matches!(
                event,
                rtmp_runtime::client::ClientEvent::Error { .. }
                    | rtmp_runtime::client::ClientEvent::Publishing
            )
        });
        to_server = next;
        if done {
            break;
        }
    }
    out
}

#[test]
fn a_batch_of_events_comes_through_whole_and_the_same_cut_into_bytes() {
    let server_bytes = refused_publish_server_bytes();
    let run = |chunk: usize| -> Vec<String> {
        let now = at(0);
        let mut cfg = support::client_config();
        cfg.app = "live".into();
        cfg.stream_key = "key".into();
        cfg.tc_url = Some("rtmp://example.test:1935/live".into());
        let mut client = Client::new(
            cfg,
            Timings::for_profile(broadcast_core::Profile::Server),
            Bounds::for_profile(broadcast_core::Profile::Server),
        );
        client.on_connected(now).unwrap();
        let mut out = Vec::new();
        let mut events = Vec::new();
        drain(&mut client, now, &mut out, &mut Vec::new());
        for piece in server_bytes.chunks(chunk) {
            client.on_data(piece, now).unwrap();
            drain(&mut client, now, &mut out, &mut events);
        }
        events
            .iter()
            .map(|event| event.name().to_string())
            .collect()
    };
    let whole = run(server_bytes.len());
    assert_eq!(
        whole,
        vec!["connected", "stream created", "error"],
        "the three events of the batch, in order"
    );
    for chunk in [1usize, 2, 3, 7, 64] {
        assert_eq!(run(chunk), whole, "the same events cut into {chunk}");
    }
}

#[test]
fn a_reconnect_request_is_an_event_and_the_connection_goes_on() {
    let now = at(0);
    let mut client = client("live", "key");
    let mut server = server_engine();
    let (_, _, _) = publish_until_ready(&mut client, &mut server, now);
    assert!(client.is_publishing());
    let mut out = Vec::new();
    drain(&mut client, now, &mut out, &mut Vec::new());
    out.clear();

    // The server asks the client to reconnect (E-RTMP v2 "Reconnect Request").
    let request = rtmp_runtime::ertmp::ReconnectRequest::new();
    server.reconnect_request(&request, now).unwrap();
    let mut to_client = Vec::new();
    drain(&mut server, now, &mut to_client, &mut Vec::new());
    let mut events = Vec::new();
    client.on_data(&to_client, now).unwrap();
    drain(&mut client, now, &mut out, &mut events);
    assert!(
        events.iter().any(|event| matches!(
            event,
            ClientEvent::Session(rtmp_runtime::client::ClientEvent::ReconnectRequest(_))
        )),
        "the request is told: {events:?}"
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, ClientEvent::Disconnected(_))),
        "the connection goes on"
    );
    // It still works: a message goes out.
    client
        .send_audio(Timestamp::from_millis(20), &[0xAF, 0x01, 0x11], now)
        .unwrap();
}

#[test]
fn after_the_engine_ended_on_closed_only_cancels_close() {
    let now = at(0);
    let timings = Timings::for_profile(broadcast_core::Profile::Server)
        .with_handshake(core::time::Duration::from_secs(10))
        .with_read_idle(core::time::Duration::from_millis(500));
    let mut client = Client::new(
        {
            let mut cfg = support::client_config();
            cfg.app = "live".into();
            cfg.stream_key = "key".into();
            cfg
        },
        timings,
        Bounds::for_profile(broadcast_core::Profile::Server),
    );
    client.on_connected(now).unwrap();
    let mut out = Vec::new();
    let mut events = Vec::new();
    drain(&mut client, now, &mut out, &mut events);
    client.on_deadline(at(500));
    // The engine gave up; the host says the connection is closed now: no Close, the end event
    // stays.
    client.on_closed(at(500));
    let closed = drain(&mut client, now, &mut out, &mut events);
    assert!(!closed, "Close was cancelled");
    assert!(
        matches!(
            events.as_slice(),
            [ClientEvent::Disconnected(Disconnect::Timeout {
                what: "read"
            })]
        ),
        "the end was told once: {events:?}"
    );
    assert!(client.poll(now).is_none());
}
