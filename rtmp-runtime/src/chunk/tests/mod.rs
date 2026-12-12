use crate::test_support::MAX_CHUNK_SIZE;
use broadcast_core::error::BufferTooShort;
use broadcast_core::wire::U24_LEN;

use super::*;

const MAX_MESSAGE_LEN: u32 = 8 * 1024 * 1024;
const MAX_CSIDS: usize = 64;

pub(super) fn msg(
    csid: u32,
    timestamp_millis: u32,
    type_id: MessageTypeId,
    stream_id: u32,
    payload: Vec<u8>,
) -> Message {
    Message {
        chunk_stream_id: ChunkStreamId::new(csid),
        timestamp: Timestamp::from_millis(timestamp_millis),
        message_type_id: type_id,
        message_stream_id: MessageStreamId::new(stream_id),
        payload,
    }
}

mod assembler;
mod header;
mod writer;
