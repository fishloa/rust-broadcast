use rtmp_runtime::amf0::{Amf0Value, Command};
use rtmp_runtime::chunk::{ChunkWriter, Message};
use rtmp_runtime::ids::{ChunkStreamId, MessageStreamId, Timestamp};
use rtmp_runtime::message::MessageTypeId;
use rtmp_runtime::server::{ServerEvent, ServerSession};

use crate::support;

fn command(stream: u32, name: &str, txn: f64, args: Vec<Amf0Value>) -> Vec<u8> {
    let payload = Command {
        name: name.into(),
        transaction_id: txn,
        arguments: args,
    }
    .to_body()
    .expect("command body");
    ChunkWriter::new()
        .write(&Message {
            chunk_stream_id: ChunkStreamId::new(3),
            timestamp: Timestamp::ZERO,
            message_type_id: MessageTypeId::CommandAmf0,
            message_stream_id: MessageStreamId::new(stream),
            payload,
        })
        .expect("chunked command")
}

fn play_post_handshake(rest: &[u8], mode: u8) -> Vec<ServerEvent> {
    let mut session = ServerSession::new(support::server_config());
    let mut handshake = vec![3u8];
    handshake.extend(std::iter::repeat_n(0u8, 1536 * 2));
    let mut events = Vec::new();
    let (_, batch) = session
        .handle_data(&handshake)
        .expect("simple handshake completes");
    events.extend(batch);

    if mode & 1 != 0 {
        let connect = command(
            0,
            "connect",
            1.0,
            vec![Amf0Value::Object(vec![(
                "app".into(),
                Amf0Value::String("live".into()),
            )])],
        );
        session.handle_data(&connect).expect("connect");
        events.extend(
            session
                .handle_data(&command(0, "createStream", 2.0, vec![Amf0Value::Null]))
                .expect("createStream")
                .1,
        );
        events.extend(
            session
                .handle_data(&command(
                    1,
                    "publish",
                    3.0,
                    vec![
                        Amf0Value::Null,
                        Amf0Value::String("k".into()),
                        Amf0Value::String("live".into()),
                    ],
                ))
                .expect("publish")
                .1,
        );
    }

    let split = (mode >> 1) as usize + 1;
    for piece in rest.chunks(split * 7) {
        match session.handle_data(piece) {
            Ok((_, mut batch)) => events.append(&mut batch),
            Err(_) => break,
        }
    }
    events
}

#[test]
fn post_handshake_entry_reaches_publish_state() {
    let events = play_post_handshake(b"", 1);
    assert!(
        events.iter().any(|event| matches!(
            event,
            ServerEvent::Publish {
                stream_key, ..
            } if stream_key == "k"
        )),
        "post-handshake command routing must reach publish"
    );

    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/..");
    assert!(
        std::path::Path::new(root)
            .join("fuzz/fuzz_targets/sec_rtmp_server_post_hs.rs")
            .is_file(),
        "post-handshake fuzz target must exist"
    );
    assert!(
        std::path::Path::new(root)
            .join("fuzz/dictionaries/dict.rtmp")
            .is_file(),
        "post-handshake fuzz dictionary must exist"
    );
}

#[test]
fn post_handshake_entry_accepts_arbitrary_fuzz_bytes() {
    let bytes: Vec<u8> = (0..256).map(|index| (index * 31) as u8).collect();
    for mode in 0..16 {
        let _ = play_post_handshake(&bytes, mode);
    }
}
