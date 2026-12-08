//! Every chunk and AMF0 bound is the caller's: each is enforced at the small value given, and no
//! limits type has a library default.

use broadcast_core::ParseWith;
use broadcast_core::Serialize;
use rtmp_runtime::RtmpError;
use rtmp_runtime::amf0::{Amf0Limits, Amf0Value, Command, marker};
use rtmp_runtime::chunk::{ChunkAssembler, ChunkLimits, ChunkWriter, Message};
use rtmp_runtime::ids::{ChunkStreamId, MessageStreamId, Timestamp};
use rtmp_runtime::message::MessageTypeId;

const ROOMY: ChunkLimits = ChunkLimits::for_profile(broadcast_core::Profile::Headend)
    .with_max_chunk_size(1 << 20)
    .with_max_message_len(1 << 20)
    .with_max_csids(64)
    .with_max_in_progress_bytes(1 << 24);

fn message(csid: u32, len: usize) -> Message {
    Message {
        chunk_stream_id: ChunkStreamId::new(csid),
        timestamp: Timestamp::from_millis(0),
        message_type_id: MessageTypeId::Video,
        message_stream_id: MessageStreamId::new(1),
        payload: vec![0xAB; len],
    }
}

fn wire(msg: &Message) -> Vec<u8> {
    ChunkWriter::new().write(msg).expect("writes")
}

#[test]
fn the_message_length_limit_is_the_callers() {
    let limits = ROOMY.with_max_message_len(100);
    let mut at = ChunkAssembler::new(limits);
    assert_eq!(
        at.push(&wire(&message(4, 100))).expect("at the cap").len(),
        1
    );
    let mut over = ChunkAssembler::new(limits);
    assert!(
        over.push(&wire(&message(4, 101)))
            .expect("skipped")
            .is_empty()
    );
    assert_eq!(over.take_damage().len(), 1);
}

#[test]
fn the_chunk_stream_limit_is_the_callers() {
    let mut a = ChunkAssembler::new(ROOMY.with_max_csids(2));
    a.push(&wire(&message(4, 1))).expect("first");
    a.push(&wire(&message(5, 1))).expect("second");
    let err = a.push(&wire(&message(6, 1))).expect_err("third");
    assert!(
        matches!(err, RtmpError::TooManyChunkStreams { max: 2, .. }),
        "{err:?}"
    );
}

#[test]
fn the_in_progress_byte_limit_is_the_callers() {
    let mut a = ChunkAssembler::new(ROOMY.with_max_in_progress_bytes(64));
    assert!(a.push(&wire(&message(4, 70))).expect("skipped").is_empty());
    assert_eq!(a.take_damage().len(), 1);
}

fn nested(depth: usize) -> Vec<u8> {
    let mut bytes = Vec::new();
    for _ in 0..depth {
        bytes.push(marker::STRICT_ARRAY);
        bytes.extend(1u32.to_be_bytes());
    }
    bytes.push(marker::NULL);
    bytes
}

#[test]
fn the_amf0_depth_limit_is_the_callers() {
    let limits = Amf0Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_depth(3)
        .with_max_values(1000);
    assert!(Amf0Value::parse_with(&nested(3), &limits).is_ok());
    let err = Amf0Value::parse_with(&nested(4), &limits).expect_err("too deep");
    assert!(
        matches!(err, RtmpError::Amf0DepthExceeded { max: 3, .. }),
        "{err:?}"
    );
}

#[test]
fn the_amf0_value_limit_is_the_callers() {
    let limits = Amf0Limits::for_profile(broadcast_core::Profile::Headend)
        .with_max_depth(8)
        .with_max_values(5);
    let array = |n: usize| {
        let mut b = vec![marker::STRICT_ARRAY];
        b.extend(u32::try_from(n).expect("fits").to_be_bytes());
        b.extend(core::iter::repeat_n(marker::NULL, n));
        b
    };
    assert!(Amf0Value::parse_with(&array(4), &limits).is_ok());
    let err = Amf0Value::parse_with(&array(5), &limits).expect_err("too wide");
    assert!(
        matches!(err, RtmpError::Amf0TooManyValues { max: 5, .. }),
        "{err:?}"
    );

    let mut command = Amf0Value::String("connect".into()).try_to_bytes().unwrap();
    command.extend(Amf0Value::Number(1.0).try_to_bytes().unwrap());
    command.extend(array(5));
    let err = Command::parse_with(&command, &limits).expect_err("command too wide");
    assert!(
        matches!(err, RtmpError::Amf0TooManyValues { max: 5, .. }),
        "{err:?}"
    );
}

#[test]
fn no_limits_type_has_a_default() {
    trait AmbiguousIfDefault<A> {
        fn some_item() {}
    }
    impl<T> AmbiguousIfDefault<()> for T {}
    impl<T: Default> AmbiguousIfDefault<u8> for T {}
    <ChunkLimits as AmbiguousIfDefault<_>>::some_item();
    <Amf0Limits as AmbiguousIfDefault<_>>::some_item();
}
