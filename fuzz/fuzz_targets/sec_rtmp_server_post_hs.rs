#![no_main]

use libfuzzer_sys::fuzz_target;
use rtmp_runtime::amf0::{Amf0Value, Command};
use rtmp_runtime::chunk::{ChunkWriter, Message};
use rtmp_runtime::ids::{ChunkStreamId, MessageStreamId, Timestamp};
use rtmp_runtime::message::MessageTypeId;
use rtmp_runtime::server::ServerSession;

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

fuzz_target!(|data: &[u8]| {
    let Some((&mode, rest)) = data.split_first() else {
        return;
    };
    let mut session = ServerSession::new(test_harness::rtmp_server_config());
    let mut handshake = vec![3u8];
    handshake.extend(std::iter::repeat_n(0u8, 1536 * 2));
    if session.handle_data(&handshake).is_err() {
        return;
    }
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
        if session.handle_data(&connect).is_err() {
            return;
        }
        if session
            .handle_data(&command(0, "createStream", 2.0, vec![Amf0Value::Null]))
            .is_err()
        {
            return;
        }
        if session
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
            .is_err()
        {
            return;
        }
    }
    let split = (mode >> 1) as usize + 1;
    for piece in rest.chunks(split * 7) {
        if session.handle_data(piece).is_err() {
            return;
        }
    }
});
