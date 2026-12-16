use rtmp_runtime::amf0::{Amf0Value, Command};
use rtmp_runtime::chunk::{ChunkWriter, Message};
use rtmp_runtime::ids::{ChunkStreamId, MessageStreamId, Timestamp};
use rtmp_runtime::message::MessageTypeId;
use rtmp_runtime::server::{RtmpServerConfig, ServerEvent, ServerSession};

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

/// The post-handshake RTMP entry point (#4944): one mode byte, then the
/// publisher's chunk stream. Both the fuzz target and the crate test drive this
/// exact function; the returned events let the test assert what was reached.
pub fn drive(data: &[u8], config: RtmpServerConfig) -> Vec<ServerEvent> {
    let Some((&mode, rest)) = data.split_first() else {
        return Vec::new();
    };
    let mut session = ServerSession::new(config);
    let mut handshake = vec![3u8];
    handshake.extend(std::iter::repeat_n(0u8, 1536 * 2));
    if session.handle_data(&handshake).is_err() {
        return Vec::new();
    }
    let mut events = Vec::new();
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
            return events;
        }
        let create_stream = command(0, "createStream", 2.0, vec![Amf0Value::Null]);
        match session.handle_data(&create_stream) {
            Ok((_, batch)) => events.extend(batch),
            Err(_) => return events,
        }
        let publish = command(
            1,
            "publish",
            3.0,
            vec![
                Amf0Value::Null,
                Amf0Value::String("k".into()),
                Amf0Value::String("live".into()),
            ],
        );
        match session.handle_data(&publish) {
            Ok((_, batch)) => events.extend(batch),
            Err(_) => return events,
        }
    }
    let split = (mode >> 1) as usize + 1;
    for piece in rest.chunks(split * 7) {
        match session.handle_data(piece) {
            Ok((_, batch)) => events.extend(batch),
            Err(_) => break,
        }
    }
    events
}
