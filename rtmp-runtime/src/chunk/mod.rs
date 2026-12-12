//! RTMP chunk stream — basic header, message header, extended timestamp
//! (Adobe RTMP 1.0 §5.3).
//!
//! See `private/specs-verified/rtmp/rtmp-runtime/rtmp.md` §3 (RTMP Chunk Stream) for the wire
//! layout: chunk format (§5.3.1), basic header (§5.3.1.1), the four message
//! header `fmt` variants (§5.3.1.2), and extended timestamp (§5.3.1.3).
//!
//! This module implements the chunk **header** wire types (`BasicHeader`,
//! `MessageHeader`) and the stateful reassembly engine built on top of them:
//! [`ChunkAssembler`] (inbound, tracks prior-chunk state per csid so `fmt`
//! 1/2/3 headers can inherit the fields they omit, and reassembles chunked
//! payload back into whole [`Message`]s) and [`ChunkWriter`] (outbound,
//! splits a [`Message`] into `fmt` 0 + 3 chunks at the configured chunk
//! size).

use alloc::collections::BTreeMap;
use broadcast_core::len::{need_in, need_out};
use core::time::Duration;

use broadcast_core::wire::{Reader, Writer};
use broadcast_core::{Parse, Serialize};

use crate::RtmpError;
use crate::ids::{ChunkStreamId, MessageStreamId, Timestamp};
use crate::message::ChunkSize;
use crate::message::MessageTypeId;
use alloc::vec::Vec;

#[cfg(test)]
use crate::test_support::TEST_CHUNK_LIMITS;

type Result<T> = core::result::Result<T, RtmpError>;

/// Default chunk size (§5.3, §5.4.1): 128 bytes, in effect until a Set Chunk
/// Size protocol control message changes it.
pub const DEFAULT_CHUNK_SIZE_VALUE: u32 = 128;
/// [`DEFAULT_CHUNK_SIZE_VALUE`] as an adopted size.
pub const DEFAULT_CHUNK_SIZE: ChunkSize = ChunkSize::new_unchecked(DEFAULT_CHUNK_SIZE_VALUE);

/// The four bounds [`ChunkAssembler`] holds a peer to, all chosen by the caller: the crate
/// supplies none of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ChunkLimits {
    /// Largest chunk size the peer may announce with Set Chunk Size (§5.4.1). The wire field is
    /// a 31-bit value, so a caller's ceiling is a policy about how much one chunk may hold;
    /// an announcement above it is refused by [`ChunkAssembler::adopt_peer_chunk_size`] rather
    /// than adopted at a smaller size, because parsing at any size but the announced one
    /// mis-frames every later chunk boundary.
    pub max_chunk_size: u32,
    /// Largest `message_length` (§5.3.1.2) buffered for one reassembled message; a larger one is
    /// consumed without being buffered and reported through [`ChunkAssembler::take_damage`].
    pub max_message_len: u32,
    /// Most distinct chunk stream ids tracked at once.
    pub max_csids: usize,
    /// Total payload bytes buffered across every in-progress message (#1108/RTMP-W1).
    pub max_in_progress_bytes: usize,
}

/// The 24-bit sentinel value that, in a Type 0/1/2 message header's
/// `timestamp`/`timestamp delta` field, signals that the field does not carry
/// the real value: the full 32-bit value instead follows in a 4-byte
/// Extended Timestamp (§5.3.1.3). Per §5.3.1.2.1, any real timestamp/delta
/// `>= EXTENDED_TIMESTAMP_MARKER` is encoded this way.
pub const EXTENDED_TIMESTAMP_MARKER: u32 = 0x00FF_FFFF;

// ── fmt (chunk type) ────────────────────────────────────────────────────

/// The 2-bit `fmt` field selecting one of the 4 Chunk Message Header formats
/// (§5.3.1.1, §5.3.1.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Fmt {
    /// Type 0 (§5.3.1.2.1): the full 11-byte header.
    Type0,
    /// Type 1 (§5.3.1.2.2): 7-byte header, inherits `message stream id`.
    Type1,
    /// Type 2 (§5.3.1.2.3): 3-byte header, inherits length/type/stream id.
    Type2,
    /// Type 3 (§5.3.1.2.4): no header, inherits everything.
    Type3,
}

impl Fmt {
    /// The spec token for this `fmt` value.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Fmt::Type0 => "type 0",
            Fmt::Type1 => "type 1",
            Fmt::Type2 => "type 2",
            Fmt::Type3 => "type 3",
        }
    }

    /// Decode the 2-bit wire value (0..=3) into a [`Fmt`].
    ///
    /// # Errors
    /// [`RtmpError::ChunkStreamState`] if `bits` is not in `0..=3`.
    pub const fn from_bits(bits: u8) -> core::result::Result<Self, RtmpError> {
        match bits {
            0 => Ok(Fmt::Type0),
            1 => Ok(Fmt::Type1),
            2 => Ok(Fmt::Type2),
            3 => Ok(Fmt::Type3),
            _ => Err(RtmpError::Malformed {
                what: "chunk fmt (must be 0..=3)",
            }),
        }
    }

    /// Encode this `fmt` back to its 2-bit wire value (0..=3).
    #[must_use]
    pub const fn to_bits(self) -> u8 {
        match self {
            Fmt::Type0 => 0,
            Fmt::Type1 => 1,
            Fmt::Type2 => 2,
            Fmt::Type3 => 3,
        }
    }
}

broadcast_core::impl_spec_display!(Fmt);

// ── Message (the assembled unit) ────────────────────────────────────────

/// One fully reassembled RTMP message: the payload of a single message
/// stream at a single (resolved, absolute) timestamp (§6.1). Produced by
/// [`ChunkAssembler::push`] and consumed by [`ChunkWriter::write`].
///
/// The message type id is the typed [`MessageTypeId`] (`message.rs`); the
/// payload stays opaque here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// Chunk stream id this message was carried on.
    pub chunk_stream_id: ChunkStreamId,
    /// Absolute timestamp (already resolved from any timestamp delta /
    /// Extended Timestamp — never a delta).
    pub timestamp: Timestamp,
    /// Message type id (§6/§7.1).
    pub message_type_id: MessageTypeId,
    /// Message stream id.
    pub message_stream_id: MessageStreamId,
    /// The whole message payload (reassembled across every chunk it was
    /// split into).
    pub payload: Vec<u8>,
}

mod assembler;
mod header;
mod writer;

pub use self::assembler::*;
pub use self::header::*;
pub use self::writer::*;

#[cfg(test)]
mod tests;
