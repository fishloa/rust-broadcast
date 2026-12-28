//! Five-minute streams of the RTMP engines with their timers: a playing client receiving media
//! from a scripted server, and the server and client engines against each other. The clock is
//! an argument, so the span costs nothing.

use broadcast_core::stage::Instant;
use broadcast_net::connection::{Action, Connection};
use rtmp_runtime::amf0::{Amf0Value, Command};
use rtmp_runtime::chunk::{ChunkWriter, Message};
use rtmp_runtime::client::{ClientMode, ClientSession};
use rtmp_runtime::engine::{Bounds, Client, ClientEvent, Server, Timings};
use rtmp_runtime::handshake::Handshake;
use rtmp_runtime::ids::{ChunkStreamId, MessageStreamId, Timestamp};
use rtmp_runtime::message::MessageTypeId;

use crate::support;

const COMMAND_CSID: u32 = 3;
const MEDIA_CSID: u32 = 4;

fn at(ms: u64) -> Instant {
    Instant::from_millis(ms)
}

fn command_bytes(command: &Command, stream: u32) -> Vec<u8> {
    let msg = Message {
        chunk_stream_id: ChunkStreamId::new(COMMAND_CSID),
        timestamp: Timestamp::ZERO,
        message_type_id: MessageTypeId::CommandAmf0,
        message_stream_id: MessageStreamId::new(stream),
        payload: command.to_body().expect("a command body"),
    };
    ChunkWriter::new().write(&msg).expect("a command message")
}

fn connect_result(transaction_id: f64) -> Command {
    Command {
        name: "_result".to_string(),
        transaction_id,
        arguments: vec![Amf0Value::Object(vec![(
            "fmsVer".to_string(),
            Amf0Value::String("FMS/3,5,3,888".to_string()),
        )])],
    }
}

fn create_stream_result(transaction_id: f64, stream_id: f64) -> Command {
    Command {
        name: "_result".to_string(),
        transaction_id,
        arguments: vec![Amf0Value::Null, Amf0Value::Number(stream_id)],
    }
}

fn play_start() -> Command {
    Command {
        name: "onStatus".to_string(),
        transaction_id: 0.0,
        arguments: vec![
            Amf0Value::Null,
            Amf0Value::Object(vec![
                ("level".to_string(), Amf0Value::String("status".to_string())),
                (
                    "code".to_string(),
                    Amf0Value::String("NetStream.Play.Start".to_string()),
                ),
                (
                    "description".to_string(),
                    Amf0Value::String("started".to_string()),
                ),
            ]),
        ],
    }
}

fn audio_bytes(timestamp: u32, payload: &[u8]) -> Vec<u8> {
    let msg = Message {
        chunk_stream_id: ChunkStreamId::new(MEDIA_CSID),
        timestamp: Timestamp::from_millis(timestamp),
        message_type_id: MessageTypeId::Audio,
        message_stream_id: MessageStreamId::new(1),
        payload: payload.to_vec(),
    };
    ChunkWriter::new().write(&msg).expect("an audio message")
}

#[test]
fn a_playing_client_engine_receives_media_for_five_minutes() {
    let start = at(0);
    let mut cfg = support::client_config();
    cfg.app = "live".into();
    cfg.stream_key = "key".into();
    cfg.tc_url = Some("rtmp://example.test:1935/live".into());
    let mut client = Client::new(
        cfg,
        Timings::for_profile(broadcast_core::Profile::Server),
        Bounds::for_profile(broadcast_core::Profile::Server),
    );
    client = client.with_mode(ClientMode::Play);
    client.on_connected(start).unwrap();
    let mut out = Vec::new();
    let mut events = Vec::new();
    drain(&mut client, start, &mut out, &mut events);
    // The handshake: S0+S1+S2 from a server handshake.
    let mut server_handshake = Handshake::new();
    let (s0s1s2, consumed, _done) = server_handshake.read(&out).expect("server handshake");
    assert_eq!(consumed, out.len());
    out.clear();
    client.on_data(&s0s1s2, start).unwrap();
    drain(&mut client, start, &mut out, &mut events);
    assert!(!out.is_empty(), "C2 and connect");
    out.clear();

    // connect -> createStream -> play.
    client
        .on_data(&command_bytes(&connect_result(1.0), 0), start)
        .unwrap();
    drain(&mut client, start, &mut out, &mut events);
    out.clear();
    client
        .on_data(&command_bytes(&create_stream_result(2.0, 1.0), 0), start)
        .unwrap();
    drain(&mut client, start, &mut out, &mut events);
    out.clear();
    client
        .on_data(&command_bytes(&play_start(), 1), start)
        .unwrap();
    drain(&mut client, start, &mut out, &mut events);
    assert!(
        events.iter().any(|event| matches!(
            event,
            ClientEvent::Session(rtmp_runtime::client::ClientEvent::Playing { .. })
        )),
        "playing: {events:?}"
    );
    events.clear();

    // Five minutes: an audio message every second, as a live server sends.
    let mut media = 0usize;
    for second in 1..=300u32 {
        let now = at(u64::from(second) * 1_000);
        let payload = [0xAF, 0x01, (second & 0xFF) as u8, 0x22];
        client
            .on_data(&audio_bytes(second * 1_000, &payload), now)
            .unwrap();
        events.clear();
        drain(&mut client, now, &mut out, &mut events);
        for event in &events {
            if let ClientEvent::Disconnected(reason) = event {
                panic!("the client ended at {now:?}: {}", reason.name());
            }
            if event.name() == "media" {
                media += 1;
            }
        }
        if second < 4 || second > 29 {
            eprintln!(
                "second {second}: events {events:?} deadline {:?}",
                client.next_deadline()
            );
        }
        if client.next_deadline().is_some_and(|due| due <= now) {
            client.on_deadline(now);
        }
    }
    assert_eq!(media, 300, "every audio message was media");
    assert_eq!(client.is_connected(), true);
}

/// The driver loop of the contract.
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

#[test]
fn a_server_engine_ingests_media_for_five_minutes() {
    let start = at(0);
    // The publisher is the present client session (it has no timers of its own).
    let mut cfg = support::client_config();
    cfg.app = "live".into();
    cfg.stream_key = "key".into();
    cfg.tc_url = Some("rtmp://example.test:1935/live".into());
    let mut publisher = ClientSession::new(cfg);
    let mut server = Server::new(
        support::server_config(),
        Timings::for_profile(broadcast_core::Profile::Server),
        Bounds::for_profile(broadcast_core::Profile::Server),
    );
    server.on_connected(start).unwrap();

    let step = |server: &mut Server, from_client: &[u8], now: Instant| -> (Vec<u8>, usize) {
        server.on_data(from_client, now).unwrap();
        let mut out = Vec::new();
        let mut events = Vec::new();
        drain(server, now, &mut out, &mut events);
        for event in &events {
            if let rtmp_runtime::engine::ServerEvent::Disconnected(reason) = event {
                panic!("the server ended at {now:?}: {}", reason.name());
            }
        }
        let media = events
            .iter()
            .filter(|event| event.name() == "media")
            .count();
        (out, media)
    };
    let mut media = 0usize;
    let mut to_server = publisher.start();
    let (mut to_client, n) = step(&mut server, &to_server, start);
    media += n;
    for _ in 0..16 {
        let (next, _) = publisher.handle_data(&to_client).expect("publisher");
        to_server = next;
        let (reply, n) = step(&mut server, &to_server, start);
        media += n;
        to_client = reply;
        if publisher.is_publishing() && to_client.is_empty() && to_server.is_empty() {
            break;
        }
    }
    assert!(publisher.is_publishing(), "publishing");

    // Five minutes: the publisher sends an audio message every second.
    for second in 1..=300u32 {
        let now = at(u64::from(second) * 1_000);
        let payload = [0xAF, 0x01, (second & 0xFF) as u8, 0x22];
        let from_client = publisher
            .send_audio(Timestamp::from_millis(second * 1_000), &payload)
            .expect("audio");
        let (reply, n) = step(&mut server, &from_client, now);
        media += n;
        if !reply.is_empty() {
            let _ = publisher.handle_data(&reply).expect("publisher reads");
        }
        if server.next_deadline().is_some_and(|due| due <= now) {
            server.on_deadline(now);
            let mut out = Vec::new();
            let mut events = Vec::new();
            drain(&mut server, now, &mut out, &mut events);
            for event in &events {
                if let rtmp_runtime::engine::ServerEvent::Disconnected(reason) = event {
                    panic!("the server ended at {now:?}: {}", reason.name());
                }
            }
        }
    }
    let _ = &mut media;
    assert!(
        media >= 300,
        "every audio message reached the server: {media}"
    );
    assert!(server.session().media_bytes_received() > 0);
}
