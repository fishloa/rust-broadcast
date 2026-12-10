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

/// Byte width of the Extended Timestamp field (§5.3.1.3).
const EXTENDED_TIMESTAMP_LEN: usize = 4;

/// Byte width of a Type 0 message header (§5.3.1.2.1), excluding any
/// Extended Timestamp.
const TYPE0_LEN: usize = 11;
/// Byte width of a Type 1 message header (§5.3.1.2.2), excluding any
/// Extended Timestamp.
const TYPE1_LEN: usize = 7;
/// Byte width of a Type 2 message header (§5.3.1.2.3), excluding any
/// Extended Timestamp.
const TYPE2_LEN: usize = 3;
/// Byte width of a Type 3 message header (§5.3.1.2.4): always empty.
const TYPE3_LEN: usize = 0;

/// Chunk stream id (csid) offset added back on the 2-/3-byte basic header
/// forms (§5.3.1.1): both forms carry `csid - 64`.
const BASIC_HEADER_CSID_OFFSET: u32 = 64;
/// The 2-byte basic header form's marker value in byte 0's low 6 bits.
const BASIC_HEADER_2BYTE_MARKER: u8 = 0;
/// The 3-byte basic header form's marker value in byte 0's low 6 bits.
const BASIC_HEADER_3BYTE_MARKER: u8 = 1;
/// Bit shift of the 2-bit `fmt` field within basic header byte 0.
const BASIC_HEADER_FMT_SHIFT: u8 = 6;

/// Mask of the 2-bit `fmt` field in the basic header's first byte (§5.3.1.1).
const BASIC_HEADER_FMT_MASK: u8 = 0x03;

/// Total lengths of the basic header's 2-byte and 3-byte forms.
const BASIC_HEADER_2BYTE_LEN: usize = 2;
const BASIC_HEADER_3BYTE_LEN: usize = 3;

/// Radix of the little-endian `csid - 64` high byte in the 3-byte form.
const CSID_HIGH_BYTE_RADIX: u32 = 256;
/// Mask for the low 6 bits of basic header byte 0 (the 1-byte csid, or the
/// 2-/3-byte form marker).
const BASIC_HEADER_MARKER_MASK: u8 = 0x3F;

/// Smallest csid encodable in the basic header's 1-byte form (§5.3.1.1).
/// Csid values 0 and 1 are reserved as the 2-/3-byte form markers and so can
/// never appear as a literal 1-byte-form csid; csid 2 is additionally
/// reserved by the spec for low-level protocol control messages/commands but
/// remains structurally encodable.
const BASIC_HEADER_1BYTE_MIN_CSID: u32 = 2;
/// Largest csid encodable in the basic header's 1-byte form.
const BASIC_HEADER_1BYTE_MAX_CSID: u32 = 63;
/// Smallest csid encodable in the basic header's 2-byte form.
const BASIC_HEADER_2BYTE_MIN_CSID: u32 = 64;
/// Largest csid encodable in the basic header's 2-byte form (csids 64-319
/// are also representable in the 3-byte form; 2-byte is the minimal one).
const BASIC_HEADER_2BYTE_MAX_CSID: u32 = 319;
/// Smallest csid that requires the basic header's 3-byte form.
const BASIC_HEADER_3BYTE_MIN_CSID: u32 = 320;
/// Largest csid the protocol supports at all (§5.3.1.1: "up to 65597 chunk
/// streams, IDs 3-65599" — the 3-byte form's 16-bit `csid - 64` field tops
/// out here).
const BASIC_HEADER_3BYTE_MAX_CSID: u32 = 65599;

/// Byte shift of a multi-byte field's second byte.
const BYTE_SHIFT: u32 = 8;

/// Drop the consumed prefix once it is more than this fraction of `pending`.
const COMPACT_PREFIX_DIVISOR: usize = 2;

/// Factor giving the not-yet-parsed `pending` budget its backstop.
const PENDING_BUDGET_FACTOR: usize = 2;

/// Capacity slack over a Type 0 message's payload for its header and an
/// Extended Timestamp.
const TYPE0_CAPACITY_SLACK: usize = 16;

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

// ── Basic Header (§5.3.1.1) ─────────────────────────────────────────────

/// One of the three basic header forms, chosen purely by csid range
/// (§5.3.1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BasicHeaderForm {
    One,
    Two,
    Three,
}

/// The minimal basic-header form that can encode `csid`.
fn basic_header_form(csid: u32) -> Result<BasicHeaderForm> {
    match csid {
        BASIC_HEADER_1BYTE_MIN_CSID..=BASIC_HEADER_1BYTE_MAX_CSID => Ok(BasicHeaderForm::One),
        BASIC_HEADER_2BYTE_MIN_CSID..=BASIC_HEADER_2BYTE_MAX_CSID => Ok(BasicHeaderForm::Two),
        BASIC_HEADER_3BYTE_MIN_CSID..=BASIC_HEADER_3BYTE_MAX_CSID => Ok(BasicHeaderForm::Three),
        _ => Err(RtmpError::Malformed {
            what: "chunk stream id (must be 2..=65599)",
        }),
    }
}

/// Chunk Basic Header (§5.3.1.1): 1 to 3 bytes encoding the 2-bit `fmt` and
/// the chunk stream id (csid). Length depends only on the csid value; the
/// implementation SHOULD (and this [`Serialize`] impl does) use the smallest
/// form that holds the id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BasicHeader {
    /// Selects which of the 4 Chunk Message Header formats follows.
    pub fmt: Fmt,
    /// Chunk stream id. Valid range 2..=65599 on the wire (0/1 are the
    /// 2-/3-byte form markers, not real ids; 2 is further reserved by the
    /// spec for low-level protocol control messages/commands but is still a
    /// structurally valid basic-header value).
    pub chunk_stream_id: ChunkStreamId,
}

impl<'a> Parse<'a> for BasicHeader {
    type Error = RtmpError;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, 1, "chunk basic header")?;
        let byte0 = bytes[0];
        let fmt = Fmt::from_bits((byte0 >> BASIC_HEADER_FMT_SHIFT) & BASIC_HEADER_FMT_MASK)?;
        let marker = byte0 & BASIC_HEADER_MARKER_MASK;

        let chunk_stream_id = ChunkStreamId::new(match marker {
            BASIC_HEADER_2BYTE_MARKER => {
                need_in(
                    bytes,
                    BASIC_HEADER_2BYTE_LEN,
                    "chunk basic header (2-byte form)",
                )?;
                u32::from(bytes[1]) + BASIC_HEADER_CSID_OFFSET
            }
            BASIC_HEADER_3BYTE_MARKER => {
                need_in(
                    bytes,
                    BASIC_HEADER_3BYTE_LEN,
                    "chunk basic header (3-byte form)",
                )?;
                // §5.3.1.1: csid = (byte2 * 256) + byte1 + 64 — byte 1 is
                // the low byte, byte 2 the high byte (little-endian).
                u32::from(bytes[1])
                    + u32::from(bytes[BASIC_HEADER_2BYTE_LEN]) * CSID_HIGH_BYTE_RADIX
                    + BASIC_HEADER_CSID_OFFSET
            }
            literal => u32::from(literal),
        });

        Ok(BasicHeader {
            fmt,
            chunk_stream_id,
        })
    }
}

impl Serialize for BasicHeader {
    type Error = RtmpError;

    fn serialized_len(&self) -> usize {
        match basic_header_form(self.chunk_stream_id.get()) {
            Ok(BasicHeaderForm::One) => 1,
            Ok(BasicHeaderForm::Two) => BASIC_HEADER_2BYTE_LEN,
            Ok(BasicHeaderForm::Three) => BASIC_HEADER_3BYTE_LEN,
            // Out-of-range csid: nominal upper bound. `serialize_into`
            // performs the real validation and returns the error.
            Err(_) => BASIC_HEADER_3BYTE_LEN,
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let form = basic_header_form(self.chunk_stream_id.get())?;
        let fmt_bits = self.fmt.to_bits() << BASIC_HEADER_FMT_SHIFT;

        match form {
            BasicHeaderForm::One => {
                need_out(buf, 1, "BasicHeader")?;
                buf[0] = fmt_bits | (self.chunk_stream_id.get() as u8);
                Ok(1)
            }
            BasicHeaderForm::Two => {
                need_out(buf, BASIC_HEADER_2BYTE_LEN, "BasicHeader")?;
                buf[0] = fmt_bits | BASIC_HEADER_2BYTE_MARKER;
                buf[1] = (self.chunk_stream_id.get() - BASIC_HEADER_CSID_OFFSET) as u8;
                Ok(BASIC_HEADER_2BYTE_LEN)
            }
            BasicHeaderForm::Three => {
                need_out(buf, BASIC_HEADER_3BYTE_LEN, "BasicHeader")?;
                buf[0] = fmt_bits | BASIC_HEADER_3BYTE_MARKER;
                let rel = self.chunk_stream_id.get() - BASIC_HEADER_CSID_OFFSET;
                buf[1] = rel as u8;
                buf[BASIC_HEADER_2BYTE_LEN] = (rel >> BYTE_SHIFT) as u8;
                Ok(BASIC_HEADER_3BYTE_LEN)
            }
        }
    }
}

// ── Message Header (§5.3.1.2) ───────────────────────────────────────────

/// Whether `field` (a 24-bit `timestamp`/`timestamp delta`) needs the 4-byte
/// Extended Timestamp (§5.3.1.3): any value `>= EXTENDED_TIMESTAMP_MARKER`.
fn needs_extended_timestamp(field: u32) -> bool {
    field >= EXTENDED_TIMESTAMP_MARKER
}

/// Chunk Message Header: one of 4 formats selected by [`Fmt`] (§5.3.1.2),
/// carrying decreasing field sets — each format after Type 0 inherits the
/// fields it omits from the preceding chunk on the same chunk stream.
///
/// Reassembling that "preceding chunk" state (so Type 1/2/3 headers can be
/// resolved to absolute values) is a stateful job for the chunk-stream
/// reassembler (#738 Task 4), not this header type. In particular, a Type 3
/// header carrying zero bytes here does *not* by itself tell you whether an
/// Extended Timestamp follows it on the wire: per §5.3.1.3, a Type 3 chunk
/// carries the 4-byte Extended Timestamp when — and only when — the most
/// recent Type 0/1/2 chunk on the same csid itself used one. Deciding that
/// requires exactly that per-csid state, so [`MessageHeader::parse`] never
/// consumes an Extended Timestamp for `Fmt::Type3`; the reassembler must
/// apply this rule itself once it is tracking that state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MessageHeader {
    /// Type 0 (§5.3.1.2.1, 11 bytes on the wire before any Extended
    /// Timestamp). MUST be used at the start of a chunk stream and whenever
    /// the stream timestamp goes backward.
    Type0 {
        /// Absolute timestamp of the message (already resolved from any
        /// Extended Timestamp).
        timestamp: Timestamp,
        /// Length in bytes of the whole message (not the chunk payload).
        message_length: u32,
        /// Message type id (§6/§7.1).
        message_type_id: MessageTypeId,
        /// Message stream id. The wire encoding of this field alone is
        /// little-endian (§5.3.1.2.1).
        message_stream_id: MessageStreamId,
    },
    /// Type 1 (§5.3.1.2.2, 7 bytes before any Extended Timestamp). No
    /// message stream id — inherits the preceding chunk's.
    Type1 {
        /// Delta from the previous chunk's timestamp on this csid (already
        /// resolved from any Extended Timestamp).
        timestamp_delta: Duration,
        /// Length in bytes of the whole message.
        message_length: u32,
        /// Message type id (§6/§7.1).
        message_type_id: MessageTypeId,
    },
    /// Type 2 (§5.3.1.2.3, 3 bytes before any Extended Timestamp). Neither
    /// stream id nor message length included — both inherited.
    Type2 {
        /// Delta from the previous chunk's timestamp on this csid (already
        /// resolved from any Extended Timestamp).
        timestamp_delta: Duration,
    },
    /// Type 3 (§5.3.1.2.4, 0 bytes). Stream id, message length, message type
    /// id, and timestamp delta are all inherited from the preceding chunk on
    /// the same csid.
    Type3,
}

impl MessageHeader {
    /// Parse the message header that follows a [`BasicHeader`] carrying
    /// `fmt`. Returns the parsed variant and the number of bytes consumed
    /// from `bytes` — the fixed per-`fmt` header length, plus 4 more if a
    /// Type 0/1/2 field's 24-bit value read exactly [`EXTENDED_TIMESTAMP_MARKER`]
    /// (in which case the real, unresolved value is read from the following
    /// 4-byte big-endian Extended Timestamp — see §5.3.1.3).
    ///
    /// # Errors
    /// [`RtmpError::BufferTooShort`] if `bytes` does not hold the full fixed
    /// header (and, when signalled, the Extended Timestamp).
    pub fn parse(fmt: Fmt, bytes: &[u8]) -> Result<(Self, usize)> {
        match fmt {
            Fmt::Type0 => {
                need_in(bytes, TYPE0_LEN, "type 0 message header")?;
                let mut r = Reader::new(bytes);
                let raw_timestamp = r.u24("type 0 message header")?;
                let message_length = r.u24("type 0 message header")?;
                let message_type_id = MessageTypeId::from_u8(r.u8("type 0 message header")?);
                let message_stream_id = MessageStreamId::new(r.u32_le("type 0 message header")?);

                let (timestamp, consumed) = resolve_extended(raw_timestamp, bytes, TYPE0_LEN)?;

                Ok((
                    MessageHeader::Type0 {
                        timestamp,
                        message_length,
                        message_type_id,
                        message_stream_id,
                    },
                    consumed,
                ))
            }
            Fmt::Type1 => {
                need_in(bytes, TYPE1_LEN, "type 1 message header")?;
                let mut r = Reader::new(bytes);
                let raw_delta = r.u24("type 1 message header")?;
                let message_length = r.u24("type 1 message header")?;
                let message_type_id = MessageTypeId::from_u8(r.u8("type 1 message header")?);

                let (timestamp_delta, consumed) = resolve_delta(raw_delta, bytes, TYPE1_LEN)?;

                Ok((
                    MessageHeader::Type1 {
                        timestamp_delta,
                        message_length,
                        message_type_id,
                    },
                    consumed,
                ))
            }
            Fmt::Type2 => {
                need_in(bytes, TYPE2_LEN, "type 2 message header")?;
                let raw_delta = Reader::new(bytes).u24("type 2 message header")?;
                let (timestamp_delta, consumed) = resolve_delta(raw_delta, bytes, TYPE2_LEN)?;

                Ok((MessageHeader::Type2 { timestamp_delta }, consumed))
            }
            Fmt::Type3 => Ok((MessageHeader::Type3, TYPE3_LEN)),
        }
    }
}

/// Shared tail of Type 0/1/2 parsing: given the 24-bit field already read at
/// `bytes[..3]`, resolve it to its real value (reading the trailing 4-byte
/// Extended Timestamp if the field read the sentinel), and return
/// `(value, total_consumed)` where `total_consumed = fixed_len (+4)`.
fn resolve_extended(raw: u32, bytes: &[u8], fixed_len: usize) -> Result<(Timestamp, usize)> {
    if raw == EXTENDED_TIMESTAMP_MARKER {
        let need = fixed_len + EXTENDED_TIMESTAMP_LEN;
        need_in(bytes, need, "extended timestamp")?;
        let ext = Reader::at(bytes, fixed_len).u32("extended timestamp")?;
        Ok((Timestamp::from_millis(ext), need))
    } else {
        Ok((Timestamp::from_millis(raw), fixed_len))
    }
}

/// Shared tail of Type 1/2 parsing: resolve the 24-bit `timestamp delta`
/// field (plus its Extended Timestamp when the field read the sentinel) into
/// the span it stands for.
fn resolve_delta(raw: u32, bytes: &[u8], fixed_len: usize) -> Result<(Duration, usize)> {
    resolve_extended(raw, bytes, fixed_len).map(|(ts, n)| (ts.span(), n))
}

impl Serialize for MessageHeader {
    type Error = RtmpError;

    fn serialized_len(&self) -> usize {
        match self {
            MessageHeader::Type0 { timestamp, .. } => TYPE0_LEN + extended_len(timestamp.millis()),
            MessageHeader::Type1 {
                timestamp_delta, ..
            } => TYPE1_LEN + extended_len(delta_millis(*timestamp_delta)),
            MessageHeader::Type2 { timestamp_delta } => {
                TYPE2_LEN + extended_len(delta_millis(*timestamp_delta))
            }
            MessageHeader::Type3 => TYPE3_LEN,
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match *self {
            MessageHeader::Type0 {
                timestamp,
                message_length,
                message_type_id,
                message_stream_id,
            } => {
                let millis = timestamp.millis();
                let extended = needs_extended_timestamp(millis);
                let written = TYPE0_LEN + if extended { EXTENDED_TIMESTAMP_LEN } else { 0 };
                need_out(buf, written, "MessageHeader")?;
                let field = if extended {
                    EXTENDED_TIMESTAMP_MARKER
                } else {
                    millis
                };
                let mut w = Writer::new(buf);
                w.u24::<RtmpError>(field, "timestamp")?;
                w.u24::<RtmpError>(message_length, "message length")?;
                w.u8(message_type_id.to_u8(), "RTMP chunk header message type id")?;
                w.u32_le(
                    message_stream_id.get(),
                    "RTMP chunk header message stream id",
                )?;
                if extended {
                    w.u32(millis, "RTMP chunk header extended timestamp")?;
                }
                Ok(written)
            }
            MessageHeader::Type1 {
                timestamp_delta,
                message_length,
                message_type_id,
            } => {
                let millis = delta_millis(timestamp_delta);
                let extended = needs_extended_timestamp(millis);
                let written = TYPE1_LEN + if extended { EXTENDED_TIMESTAMP_LEN } else { 0 };
                need_out(buf, written, "MessageHeader")?;
                let field = if extended {
                    EXTENDED_TIMESTAMP_MARKER
                } else {
                    millis
                };
                let mut w = Writer::new(buf);
                w.u24::<RtmpError>(field, "timestamp")?;
                w.u24::<RtmpError>(message_length, "message length")?;
                w.u8(message_type_id.to_u8(), "RTMP chunk header message type id")?;
                if extended {
                    w.u32(millis, "RTMP chunk header extended timestamp")?;
                }
                Ok(written)
            }
            MessageHeader::Type2 { timestamp_delta } => {
                let millis = delta_millis(timestamp_delta);
                let extended = needs_extended_timestamp(millis);
                let written = TYPE2_LEN + if extended { EXTENDED_TIMESTAMP_LEN } else { 0 };
                need_out(buf, written, "MessageHeader")?;
                let field = if extended {
                    EXTENDED_TIMESTAMP_MARKER
                } else {
                    millis
                };
                let mut w = Writer::new(buf);
                w.u24::<RtmpError>(field, "timestamp")?;
                if extended {
                    w.u32(millis, "RTMP chunk header extended timestamp")?;
                }
                Ok(written)
            }
            MessageHeader::Type3 => Ok(0),
        }
    }
}

/// The 32-bit wire value a timestamp delta stands for (a span is rounded down
/// to the whole millisecond the field carries, §5.3.1.2).
fn delta_millis(delta: Duration) -> u32 {
    u32::try_from(delta.as_millis()).unwrap_or(u32::MAX)
}

/// Extra bytes (0 or 4) [`Serialize`] will write for a 24-bit
/// `timestamp`/`timestamp delta` value.
fn extended_len(field: u32) -> usize {
    if needs_extended_timestamp(field) {
        EXTENDED_TIMESTAMP_LEN
    } else {
        0
    }
}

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

// ── ChunkAssembler (stateful inbound reassembly, §5.3) ──────────────────

/// Per-csid reassembly state: the most recently resolved header fields (used
/// by `fmt` 1/2/3 to inherit the fields they omit) plus the payload
/// accumulated so far for the message currently in progress on this csid.
#[derive(Debug, Clone, Default)]
struct CsidState {
    /// Absolute timestamp of the current/most recent message on this csid.
    timestamp: Timestamp,
    /// Delta most recently applied to reach `timestamp` — re-applied
    /// unchanged when a Type 3 chunk begins a new message (inherits the
    /// prior delta). Per §3.1.2 Type 3: when a Type 3 chunk immediately
    /// follows a Type 0 chunk with no intervening Type 1/2, its implied
    /// delta equals the Type 0 chunk's own absolute timestamp — so a Type 0
    /// chunk seeds this field with its `timestamp`, not `0`.
    timestamp_delta: Duration,
    /// Total length in bytes of the current/most recent message.
    message_length: u32,
    /// Message type id of the current/most recent message. `None` until the
    /// first Type 0/1 header on this csid, since a Type 3 chunk inherits it.
    message_type_id: Option<MessageTypeId>,
    /// Message stream id of the current/most recent message.
    message_stream_id: MessageStreamId,
    /// Whether the most recent Type 0/1/2 header on this csid used the
    /// Extended Timestamp (§5.3.1.3) — a Type 3 chunk then also carries (and
    /// must consume) that 4-byte field, per csid, until the next Type 0/1/2
    /// changes the flag.
    extended: bool,
    /// Whether a Type 0/1/2 header has ever been seen on this csid (Type
    /// 1/2/3 headers inherit from it; nothing to inherit before the first
    /// Type 0).
    initialized: bool,
    /// Whether a message is currently mid-accumulation on this csid (a
    /// prior chunk started it but its `message_length` bytes are not all
    /// in yet). Distinguishes, for a Type 3 chunk, a **continuation** of
    /// that in-progress message (`true`) from the **start of a new**
    /// message reusing the prior header (`false`, at a message boundary) —
    /// `payload.len()` alone can't tell them apart once a message has
    /// completed and `payload` was reset to empty for the next one.
    in_progress: bool,
    /// Payload bytes accumulated so far for the message in progress
    /// (`message_length` total once complete). Reset to empty once a
    /// message completes.
    payload: Vec<u8>,
    /// The #1108/RTMP-W1 aggregate-budget reservation currently held by
    /// this csid's in-progress message (its full declared
    /// `message_length`, charged when the message opened — see
    /// [`ChunkAssembler::in_progress_bytes`]). `None` when no message is
    /// in progress on this csid (the reservation was released when the
    /// message completed, or there never was one). The authoritative copy
    /// of the amount to credit back on completion, overwrite, or abort.
    reserved: Option<u32>,
    /// Bytes still to consume of an over-limit message being discarded
    /// rather than buffered (see [`ChunkAssembler::take_damage`]). Non-zero
    /// only while such a message is in flight; its payload bytes are never
    /// accumulated, so a peer cannot hold this session's buffer open with a
    /// header it will not fill.
    discarding: u32,
}

/// Stateful inbound chunk reassembler (§5.3): feed inbound bytes, get back
/// each complete [`Message`] as soon as its last chunk arrives.
///
/// Maintains per-`chunk_stream_id` state, so multiple chunk streams may be
/// interleaved on the same connection (as the wire format requires) and are
/// each reassembled independently.
#[derive(Debug)]
pub struct ChunkAssembler {
    chunk_size: ChunkSize,
    csids: BTreeMap<ChunkStreamId, CsidState>,
    /// Bytes carried over from input that did not yet form a complete
    /// chunk (partial basic header, message header, extended timestamp, or
    /// payload slice). The consumed prefix stays in place until
    /// [`Self::compact`] drops it.
    pending: Vec<u8>,
    /// How many bytes at the front of `pending` have already been consumed
    /// by chunks parsed by earlier [`Self::next_message`] calls but not yet
    /// physically dropped. Dropping the prefix is deferred until it is at
    /// least half of `pending` or input is fed again, so a burst of small
    /// messages costs one memmove instead of one per message (see
    /// [`Self::compact`]).
    cursor: usize,
    /// Total payload bytes currently reserved across all in-progress
    /// (incomplete) messages — #1108/RTMP-W1. A new message reserves its
    /// full declared `message_length` the moment its header validates, so
    /// the ceiling bounds what a peer can *hold open*, not just what it
    /// has paid for in bytes sent (a header alone can declare 8 MiB).
    /// Maintained incrementally (updated in [`Self::try_parse_one`]
    /// wherever a message opens, completes, or aborts) rather than
    /// recomputed per chunk, and checked against `max_in_progress_bytes`
    /// before any reservation is made.
    in_progress_bytes: usize,
    /// Payload bytes of a discarded chunk that have not arrived yet: the chunk was framed (its
    /// header consumed) but its payload is dropped as it comes, never buffered.
    skip: usize,
    /// The caller's bounds, `max_in_progress_bytes` being the ceiling for `in_progress_bytes`.
    limits: ChunkLimits,
    /// Reports for content this assembler skipped, in the order the skips
    /// happened. The caller drains them with [`Self::take_damage`] after
    /// each parse and hands each to its own policy: reassembly itself never
    /// decides what a skip means.
    damage: Vec<broadcast_core::damage::Damage>,
}

impl ChunkAssembler {
    /// New assembler, chunk size at the §5.3 default (128 bytes), held to the caller's `limits`.
    #[must_use]
    pub fn new(limits: ChunkLimits) -> Self {
        Self {
            chunk_size: DEFAULT_CHUNK_SIZE,
            csids: BTreeMap::new(),
            pending: Vec::new(),
            cursor: 0,
            in_progress_bytes: 0,
            skip: 0,
            limits,
            damage: Vec::new(),
        }
    }

    /// Bytes held by the payload buffers of in-progress messages, counted by capacity. An
    /// aborted, interrupted or discarded message gives its allocation back, so this tracks what a
    /// peer can make the connection keep and stays within what [`ChunkLimits`] admits (the
    /// receive buffer has its own backstop in [`Self::next_message`]).
    #[must_use]
    pub fn retained_payload_bytes(&self) -> usize {
        self.csids
            .values()
            .map(|state| state.payload.capacity())
            .sum()
    }

    /// Reports for the content skipped since the last call: a message an
    /// interrupting header or an `Abort` discarded, a message above the
    /// length ceiling consumed without being buffered, and a message the
    /// caller's in-progress budget refused. Each is a
    /// [`broadcast_core::damage::Damage`] for the session to publish through
    /// its event channel.
    pub fn take_damage(&mut self) -> Vec<broadcast_core::damage::Damage> {
        core::mem::take(&mut self.damage)
    }

    /// The timestamp of the message in progress on `csid`, if any — the
    /// media time a report about that message names.
    fn in_progress_timestamp(&self, csid: ChunkStreamId) -> Option<u32> {
        self.csids
            .get(&csid)
            .filter(|state| state.in_progress)
            .map(|state| state.timestamp.millis())
    }

    /// Set the ceiling on total payload bytes buffered across all
    /// in-progress messages (#1108/RTMP-W1).
    #[must_use]
    pub fn with_max_in_progress_bytes(mut self, max_in_progress_bytes: usize) -> Self {
        self.limits.max_in_progress_bytes = max_in_progress_bytes;
        self
    }

    /// Builder form of [`Self::set_chunk_size`].
    #[must_use]
    pub fn with_chunk_size(mut self, chunk_size: ChunkSize) -> Self {
        self.set_chunk_size(chunk_size);
        self
    }

    /// Update the chunk size in effect for subsequent chunks (called on
    /// receipt of a Set Chunk Size protocol control message, §5.4.1). Per
    /// `private/specs-verified/rtmp/rtmp-runtime/rtmp.md` §3's transcription of §5.4.1 ("Default max chunk size
    /// is 128; SHOULD be ≥ 128, MUST be ≥ 1"), 128 is only a `SHOULD` for a
    /// *sender* choosing what to announce — a peer that announces (and
    /// then frames its own chunks at) a smaller value is still wire-legal,
    /// and this side must parse at whatever size the peer actually
    /// announced or every later chunk boundary is misparsed. So any
    /// validated [`ChunkSize`] is adopted verbatim; it is never clamped to
    /// a different size, since parsing at any size but the announced one
    /// mis-frames the stream silently.
    pub fn set_chunk_size(&mut self, chunk_size: ChunkSize) {
        self.chunk_size = chunk_size;
    }

    /// Adopt the chunk size the peer announced with Set Chunk Size (§5.4.1), unless it is above
    /// the caller's [`ChunkLimits::max_chunk_size`].
    ///
    /// # Errors
    /// [`RtmpError::ChunkSizeOutOfRange`] for an announcement above the ceiling; the size in
    /// effect is left unchanged.
    pub fn adopt_peer_chunk_size(&mut self, chunk_size: ChunkSize) -> Result<()> {
        if chunk_size.value() > self.limits.max_chunk_size {
            return Err(RtmpError::chunk_size_out_of_range(chunk_size.value()));
        }
        self.chunk_size = chunk_size;
        Ok(())
    }

    /// Discard any partially-received message on `csid` (§5.4.2 Abort
    /// Message). A no-op if `csid` has no in-progress message.
    ///
    /// #1108/RTMP-W2: without this, `Abort` was accepted and silently
    /// ignored, so `in_progress` stayed `true` and the next Type 3 chunk
    /// that actually starts a *new* message on that csid was instead
    /// appended to the aborted payload as a continuation — `message_length`
    /// bytes later, a corrupted merged message came out.
    ///
    /// The discarded message is reported through [`Self::take_damage`]: the
    /// sender told the session to drop it, so the report is informational,
    /// but a viewer never sees that content and a host that counts losses
    /// must be able to count this one.
    pub fn abort(&mut self, csid: ChunkStreamId) {
        let aborted = self.in_progress_timestamp(csid);
        if let Some(state) = self.csids.get_mut(&csid) {
            if state.in_progress {
                let released = state.reserved.take().unwrap_or(0) as usize;
                self.in_progress_bytes = self.in_progress_bytes.saturating_sub(released);
            }
            state.payload = Vec::new();
            state.in_progress = false;
            state.discarding = 0;
        }
        if let Some(timestamp) = aborted {
            self.damage.push(crate::damage::message_aborted(timestamp));
        }
    }

    /// Feed inbound bytes; returns each complete [`Message`] decoded from
    /// the buffer (in arrival order), leaving any trailing partial chunk or
    /// partial message buffered internally for the next call.
    ///
    /// Callers that need to react to a message's side effects (e.g. a Set
    /// Chunk Size protocol control message, §5.4.1) **before** parsing the
    /// bytes that follow it in the same input — because the sender may
    /// switch to the new chunk size for its very next chunk — should use the
    /// crate-internal incremental `feed`/`next_message` pair instead,
    /// dispatching each message immediately. `push` collects every message
    /// from `input` under a single, unchanging `chunk_size`, which
    /// misparses a buffer that itself contains a Set Chunk Size followed by
    /// chunks already framed at the new size (see
    /// [`ServerSession`](crate::server::ServerSession), which uses the
    /// incremental form for exactly this reason).
    ///
    /// # Errors
    /// [`RtmpError::Malformed`] on structurally invalid input (e.g. a Type
    /// 1/2/3 chunk on a csid that has never seen a Type 0). Never errors
    /// merely because the input ends mid-chunk — that is buffered, not an
    /// error.
    pub fn push(&mut self, input: &[u8]) -> Result<Vec<Message>> {
        self.feed(input);
        let mut out = Vec::new();
        while let Some(msg) = match self.next_message() {
            Ok(Some(msg)) => Some(msg),
            Ok(None) => return Ok(out),
            Err(e) => return Err(e),
        } {
            out.push(msg);
        }
        Ok(out)
    }

    /// Buffer inbound bytes without parsing them yet. Pair with repeated
    /// calls to [`next_message`](Self::next_message) to parse and dispatch
    /// one message at a time (see [`push`](Self::push)'s docs for why this
    /// matters for Set Chunk Size).
    ///
    /// Nothing is parsed here, so this never fails: an incomplete chunk or
    /// message stays buffered until more bytes arrive.
    pub fn feed(&mut self, input: &[u8]) {
        self.compact();
        self.pending.extend_from_slice(input);
    }

    /// Bytes [`feed`](Self::feed)ed that [`next_message`](Self::next_message)
    /// has not yet consumed. A caller that feeds one input slice at a time
    /// pairs this with [`swap_pending`](Self::swap_pending) to recover how
    /// much of that slice has been parsed.
    #[must_use]
    pub fn pending_len(&self) -> usize {
        self.pending.len() - self.cursor
    }

    /// Replace the bytes [`feed`](Self::feed)ed so far with `now`, returning
    /// what was there: the bytes a caller fed that are still unparsed. A
    /// caller that has the original input still in hand (the common case:
    /// one `on_bytes` call) passes what remains after its own offset and
    /// gets back exactly the bytes it fed that never formed a chunk — no
    /// re-derivation from byte counts, and nothing parsed at a stale chunk
    /// size.
    pub fn swap_pending(&mut self, now: &[u8]) -> Vec<u8> {
        let consumed = self.cursor;
        let previous = core::mem::replace(&mut self.pending, Vec::from(now));
        self.cursor = 0;
        previous.get(consumed..).unwrap_or_default().to_vec()
    }

    /// Parse and return the next complete [`Message`] out of the
    /// previously-[`feed`](Self::feed) bytes, or `Ok(None)` if what remains
    /// buffered isn't (yet) a complete message. Internally keeps parsing
    /// individual chunks — which may belong to other interleaved csids, or
    /// be a non-final chunk of the same in-progress message — until either a
    /// full message is assembled or the buffered bytes run out.
    ///
    /// Each chunk's payload bytes are appended in place to that csid's own
    /// persistent `CsidState::payload` buffer (never cloned), and the
    /// consumed prefix of `pending` is only physically dropped once it is
    /// more than half the buffer (or the next `feed` arrives), not once per
    /// message. A burst of small messages in one buffer therefore costs one
    /// memmove instead of one per message, while a message split across many
    /// small chunks (e.g. an 8 MiB message at a 1-byte chunk size) costs
    /// O(`message_length`) overall.
    ///
    /// Because each call stops at one message, the caller can apply that
    /// message's effect on the chunk stream (a Set Chunk Size, §5.4.1) with
    /// [`set_chunk_size`](Self::set_chunk_size) before the next call parses
    /// the bytes that follow it. When the buffered bytes and the caller's
    /// input overlap (one input buffer carries the control message and the
    /// chunks framed after it), [`swap_pending`](Self::swap_pending) hands
    /// back what was fed but never parsed, so the caller can re-feed exactly
    /// those bytes and nothing is parsed twice or at the old size:
    ///
    /// ```
    /// use rtmp_runtime::chunk::{ChunkAssembler, ChunkLimits, ChunkWriter, Message};
    /// use rtmp_runtime::ids::{ChunkStreamId, MessageStreamId, Timestamp};
    /// use rtmp_runtime::message::{ChunkSize, MessageTypeId, ProtocolControl};
    ///
    /// let mut writer = ChunkWriter::new();
    /// let mut wire = Vec::new();
    /// let control = ProtocolControl::SetChunkSize(ChunkSize::new(4096).unwrap()).to_message();
    /// wire.extend_from_slice(&writer.write(&control)?);
    /// writer.set_chunk_size(ChunkSize::new(4096)?);
    /// let media = Message {
    ///     chunk_stream_id: ChunkStreamId::new(4),
    ///     timestamp: Timestamp::from_millis(0),
    ///     message_type_id: MessageTypeId::Audio,
    ///     message_stream_id: MessageStreamId::new(1),
    ///     payload: vec![0u8; 5000],
    /// };
    /// wire.extend_from_slice(&writer.write(&media)?);
    ///
    /// let mut assembler = ChunkAssembler::new(ChunkLimits::for_profile(broadcast_core::Profile::Server)
    ///     .with_max_chunk_size(1 << 20)
    ///     .with_max_message_len(1 << 20)
    ///     .with_max_csids(64)
    ///     .with_max_in_progress_bytes(1 << 22));
    /// let mut rest: &[u8] = &wire;
    /// let mut sizes = Vec::new();
    /// assembler.feed(&wire);
    /// loop {
    ///     let message = match assembler.next_message()? {
    ///         Some(message) => message,
    ///         None => break,
    ///     };
    ///     if message.message_type_id == MessageTypeId::SetChunkSize {
    ///         if let Some(ProtocolControl::SetChunkSize(size)) =
    ///             ProtocolControl::from_message(&message)?
    ///         {
    ///             let boundary = rest.len() - assembler.pending_len();
    ///             assembler.set_chunk_size(size);
    ///             rest = rest.get(boundary..).unwrap_or_default();
    ///             assembler.swap_pending(rest);
    ///         }
    ///         continue;
    ///     }
    ///     sizes.push(message.payload.len());
    /// }
    /// # assert_eq!(sizes, vec![5000]);
    /// # Ok::<(), rtmp_runtime::RtmpError>(())
    /// ```
    ///
    /// # Errors
    /// Same as [`push`](Self::push).
    pub fn next_message(&mut self) -> Result<Option<Message>> {
        let limits = self.limits;
        let max_in_progress_bytes = limits.max_in_progress_bytes;
        // #1108/RTMP-W1 defence-in-depth: cap the not-yet-parsed `pending`
        // receive buffer at twice the in-progress budget. The primary bound
        // is in `try_parse_one` below, which never buffers more than the
        // budget for a message and consumes an over-limit one without
        // holding it; this backstop covers the residual slack of bytes that
        // belong to no reserved message (a caller that keeps feeding
        // unparsed input despite errors) plus at most one unreserved
        // in-flight header's worth.
        let pending_ceiling = max_in_progress_bytes.saturating_mul(PENDING_BUDGET_FACTOR);
        if self.pending.len() - self.cursor > pending_ceiling {
            return Err(RtmpError::InputBudgetExceeded {
                max: pending_ceiling,
            });
        }
        {
            // Disjoint field borrows: the parse input is a slice of
            // `pending` while the commit target is `csids`, so `pending`
            // is briefly moved out to satisfy the borrow checker. Every
            // return path below restores it with the cursor still in
            // place; compaction is deferred until the caller has enough
            // unconsumed bytes to make the memmove worthwhile.
            let pending = core::mem::take(&mut self.pending);
            let mut cursor = self.cursor;
            let outcome = loop {
                let dropped = self.skip.min(pending.len() - cursor);
                cursor += dropped;
                self.skip -= dropped;
                if self.skip != 0 {
                    break Ok(None);
                }
                let rest = &pending[cursor..];
                match Self::try_parse_one(
                    rest,
                    &mut self.csids,
                    self.chunk_size,
                    &mut self.in_progress_bytes,
                    &mut self.skip,
                    limits,
                    &mut self.damage,
                ) {
                    Ok(Some(parsed)) => {
                        cursor += parsed.consumed;
                        if parsed.discarded {
                            // A chunk of a message consumed without being
                            // buffered: there is no message to hand back,
                            // so keep looking for one that can be.
                            continue;
                        }
                        // `try_parse_one` commits (inserts or updates)
                        // `parsed.csid`'s entry before returning `Ok(Some(_))`,
                        // so the entry exists; guard the borrow the same way
                        // the message-type-id field is below.
                        let state = self.csids.get_mut(&parsed.csid).ok_or(
                            RtmpError::ChunkStreamState {
                                chunk_stream_id: parsed.csid.get(),
                                what: "chunk committed but its csid entry is missing",
                            },
                        )?;
                        if state.payload.len() as u32 != state.message_length {
                            // This chunk only partially filled its message
                            // (or belongs to a different, interleaved csid)
                            // — keep looping to try the next chunk already
                            // in `pending`.
                            continue;
                        }
                        state.in_progress = false;
                        // #1108/RTMP-W1: a completed message's reservation
                        // (its declared length, charged when it opened)
                        // leaves the budget the moment it is handed over.
                        let released = state.reserved.take().unwrap_or(0) as usize;
                        self.in_progress_bytes = self.in_progress_bytes.saturating_sub(released);
                        let msg = Message {
                            chunk_stream_id: parsed.csid,
                            timestamp: state.timestamp,
                            message_type_id: state.message_type_id.ok_or(
                                RtmpError::ChunkStreamState {
                                    chunk_stream_id: parsed.csid.get(),
                                    what: "completed message has no message type id",
                                },
                            )?,
                            message_stream_id: state.message_stream_id,
                            payload: core::mem::take(&mut state.payload),
                        };
                        break Ok(Some((msg, cursor)));
                    }
                    Ok(None) => break Ok(None),
                    Err(e) => break Err(e),
                }
            };
            self.pending = pending;
            self.cursor = cursor;
            match outcome {
                Ok(Some((msg, cursor))) => {
                    self.cursor = cursor;
                    if self.cursor > self.pending.len() / COMPACT_PREFIX_DIVISOR {
                        self.compact();
                    }
                    Ok(Some(msg))
                }
                Ok(None) => {
                    self.compact();
                    Ok(None)
                }
                Err(e) => {
                    // A framing error leaves the parse cursor exactly where
                    // the failing chunk began: re-parsing the same bytes
                    // would fail identically, so never resume consuming
                    // after one — the caller must treat it as terminal (the
                    // chunk stream can no longer be framed, so no later
                    // message can be located).
                    self.compact();
                    Err(e)
                }
            }
        }
    }

    /// Physically drop the front `self.cursor` bytes of `pending` (the
    /// prefix already consumed by chunks parsed by earlier calls) and
    /// reset the cursor to 0. Once a message is returned, the caller may
    /// defer this until the prefix is more than half the buffer or until
    /// more input is fed, so a burst of small messages costs one memmove
    /// instead of one per message. `next_message` still calls this when it
    /// runs out of input or hits a framing error.
    ///
    /// A caller that switches chunk size between messages with
    /// [`set_chunk_size`](Self::set_chunk_size) calls this once first, so
    /// the bytes still buffered at the old size are re-fed and parsed at
    /// the new one.
    pub fn compact(&mut self) {
        if self.cursor > 0 {
            self.pending.drain(..self.cursor);
            self.cursor = 0;
        }
    }

    /// Attempt to parse exactly one chunk (basic header + message header +
    /// any extended timestamp + its payload slice) from the front of `buf`,
    /// committing its resolved header fields and payload bytes directly into
    /// the owning csid's entry in `states`. Returns:
    /// - `Ok(Some(_))` — a full chunk was parsed and committed; `consumed`
    ///   bytes should be dropped from the front of the caller's buffer
    ///   (batched — see [`Self::compact`] — not per chunk).
    /// - `Ok(None)` — not enough bytes yet for a full chunk (structurally
    ///   plausible so far); caller should wait for more input. `states` is
    ///   left untouched.
    /// - `Err(_)` — structurally invalid input. `states` is left untouched.
    fn try_parse_one(
        buf: &[u8],
        states: &mut BTreeMap<ChunkStreamId, CsidState>,
        chunk_size: ChunkSize,
        in_progress_bytes: &mut usize,
        skip: &mut usize,
        limits: ChunkLimits,
        damage: &mut Vec<broadcast_core::damage::Damage>,
    ) -> Result<Option<ParsedChunk>> {
        let max_in_progress_bytes = limits.max_in_progress_bytes;
        let bh = match BasicHeader::parse(buf) {
            Ok(bh) => bh,
            Err(RtmpError::BufferTooShort(..)) => return Ok(None),
            Err(e) => return Err(e),
        };
        // `BasicHeader::parse` having succeeded means `buf` holds at least
        // as many bytes as this form needs; re-derive that count from the
        // marker bits actually on the wire (not from `basic_header_form`,
        // which reflects the *minimal* form for the csid and may disagree
        // with a wire that legally used a longer form for a csid in the
        // 64..=319 overlap range).
        let marker = buf[0] & BASIC_HEADER_MARKER_MASK;
        let header_len = match marker {
            BASIC_HEADER_2BYTE_MARKER => 2,
            BASIC_HEADER_3BYTE_MARKER => 3,
            _ => 1,
        };

        // Extract just the small, `Copy` header-inheritance fields (never
        // the payload itself — that would clone the whole accumulated
        // buffer just to *read* it) so this immutable peek at `states` ends
        // before the mutable commit further down needs it.
        let existing = states.get(&bh.chunk_stream_id).map(|s| ExistingHeader {
            timestamp: s.timestamp,
            timestamp_delta: s.timestamp_delta,
            message_length: s.message_length,
            message_type_id: s.message_type_id,
            message_stream_id: s.message_stream_id,
            extended: s.extended,
            in_progress: s.in_progress,
            accumulated_len: s.payload.len(),
            discarding: s.discarding,
        });

        // Remote-DoS guard: a flood of chunks opening distinct, previously
        // unseen csids would otherwise grow `states` without bound (one
        // `CsidState`, each with its own payload buffer, per bogus csid).
        // Reject before the caller ever inserts a new entry for this csid.
        if existing.is_none() && states.len() >= limits.max_csids {
            return Err(RtmpError::TooManyChunkStreams {
                max: limits.max_csids,
            });
        }

        let rest = &buf[header_len..];
        let (mh, mh_consumed) = match MessageHeader::parse(bh.fmt, rest) {
            Ok(v) => v,
            Err(RtmpError::BufferTooShort(..)) => return Ok(None),
            Err(e) => return Err(e),
        };
        let mut consumed = header_len + mh_consumed;

        // Resolve this chunk's header fields (timestamp/length/type/stream
        // id/extended-flag) and whether it begins a new message or
        // continues the one already in progress on this csid.
        let (resolved, starts_new) = match (bh.fmt, mh) {
            (
                Fmt::Type0,
                MessageHeader::Type0 {
                    timestamp,
                    message_length,
                    message_type_id,
                    message_stream_id,
                },
            ) => {
                let used_extended = mh_consumed > TYPE0_LEN;
                (
                    ResolvedHeader {
                        // §3.1.2: a Type 3 immediately following this Type 0
                        // (no intervening Type 1/2) implies a delta equal to
                        // this Type 0's own absolute timestamp.
                        timestamp_delta: timestamp.span(),
                        timestamp,
                        message_length,
                        message_type_id,
                        message_stream_id,
                        extended: used_extended,
                    },
                    true,
                )
            }
            // #1108/RTMP-W3 (was TODO #738 follow-up): a Type 1/2 header
            // arriving while a message is already `in_progress` on this
            // csid (a header interleaved mid-message, rather than at a
            // message boundary) used to go undetected here — it silently
            // reset `payload`/state and dropped the in-flight bytes rather
            // than erroring. Real streams shouldn't do this, but a
            // malformed/desynced one could, and (combined with RTMP-W2's
            // Abort bug) the two resync paths disagreed with each other.
            (
                Fmt::Type1,
                MessageHeader::Type1 {
                    timestamp_delta,
                    message_length,
                    message_type_id,
                },
            ) => {
                let existing = existing.ok_or(RtmpError::ChunkStreamState {
                    chunk_stream_id: bh.chunk_stream_id.get(),
                    what: "type 1 header with no prior chunk to inherit from",
                })?;
                let used_extended = mh_consumed > TYPE1_LEN;
                (
                    ResolvedHeader {
                        timestamp: existing.timestamp.wrapping_add(timestamp_delta),
                        timestamp_delta,
                        message_length,
                        message_type_id,
                        message_stream_id: existing.message_stream_id,
                        extended: used_extended,
                    },
                    true,
                )
            }
            (Fmt::Type2, MessageHeader::Type2 { timestamp_delta }) => {
                let existing = existing.ok_or(RtmpError::ChunkStreamState {
                    chunk_stream_id: bh.chunk_stream_id.get(),
                    what: "type 2 header with no prior chunk to inherit from",
                })?;
                let used_extended = mh_consumed > TYPE2_LEN;
                let message_type_id =
                    existing
                        .message_type_id
                        .ok_or(RtmpError::ChunkStreamState {
                            chunk_stream_id: bh.chunk_stream_id.get(),
                            what: "type 2 header with no message type id to inherit",
                        })?;
                (
                    ResolvedHeader {
                        timestamp: existing.timestamp.wrapping_add(timestamp_delta),
                        timestamp_delta,
                        message_length: existing.message_length,
                        message_type_id,
                        message_stream_id: existing.message_stream_id,
                        extended: used_extended,
                    },
                    true,
                )
            }
            (Fmt::Type3, MessageHeader::Type3) => {
                let existing = existing.ok_or(RtmpError::ChunkStreamState {
                    chunk_stream_id: bh.chunk_stream_id.get(),
                    what: "type 3 header with no prior chunk to inherit from",
                })?;
                let continuation = existing.in_progress;
                let message_type_id =
                    existing
                        .message_type_id
                        .ok_or(RtmpError::ChunkStreamState {
                            chunk_stream_id: bh.chunk_stream_id.get(),
                            what: "type 3 header with no message type id to inherit",
                        })?;
                if existing.extended {
                    if buf.len() < consumed + EXTENDED_TIMESTAMP_LEN {
                        return Ok(None);
                    }
                    // Present per §3.1.3 whenever the most recent Type 0/1/2
                    // on this csid used one. A continuation chunk's message
                    // timestamp is already fixed (ignore the value); a
                    // new-message Type 3 re-applies the inherited delta
                    // (also ignoring the value: Type 3 has nothing of its
                    // own to contribute, by definition it inherits).
                    consumed += EXTENDED_TIMESTAMP_LEN;
                }
                if continuation {
                    (
                        ResolvedHeader {
                            timestamp: existing.timestamp,
                            timestamp_delta: existing.timestamp_delta,
                            message_length: existing.message_length,
                            message_type_id,
                            message_stream_id: existing.message_stream_id,
                            extended: existing.extended,
                        },
                        false,
                    )
                } else {
                    (
                        ResolvedHeader {
                            timestamp: existing.timestamp.wrapping_add(existing.timestamp_delta),
                            timestamp_delta: existing.timestamp_delta,
                            message_length: existing.message_length,
                            message_type_id,
                            message_stream_id: existing.message_stream_id,
                            extended: existing.extended,
                        },
                        true,
                    )
                }
            }
            // `MessageHeader::parse` is called with `bh.fmt` above, so it
            // returns the variant that matches that `Fmt`; any other pairing
            // is a programming error, surfaced as a typed state error rather
            // than a panic.
            _ => {
                return Err(RtmpError::ChunkStreamState {
                    chunk_stream_id: bh.chunk_stream_id.get(),
                    what: "message header variant does not match its fmt",
                });
            }
        };

        // A header that starts a new message while one is still in progress
        // on this csid abandons the accumulated bytes: the interrupted
        // message can never complete, so it is dropped and reported. This is
        // never fatal — the new header frames every later chunk correctly,
        // so a single bad message costs only itself.
        if let Some(interrupted) = existing.filter(|s| starts_new && s.in_progress) {
            if let Some(state) = states.get_mut(&bh.chunk_stream_id) {
                let released = state.reserved.take().unwrap_or(0) as usize;
                *in_progress_bytes = in_progress_bytes.saturating_sub(released);
                state.payload = Vec::new();
                state.in_progress = false;
                state.discarding = 0;
            }
            damage.push(crate::damage::message_dropped(
                interrupted.timestamp.millis(),
            ));
        }

        // A message whose declared length this session will not buffer — the
        // per-message ceiling, or the caller's in-progress budget — is
        // consumed without ever being held: it is framed by the same
        // chunk-size rule as any other message, so the next message is still
        // located, and a peer cannot hold this session's buffer open with a
        // declaration it never fills. Reported once, when its header opens.
        let prior_reservation = states
            .get(&bh.chunk_stream_id)
            .and_then(|s| s.reserved)
            .unwrap_or(0) as usize;
        let over_budget = starts_new
            && in_progress_bytes
                .saturating_sub(prior_reservation)
                .saturating_add(resolved.message_length as usize)
                > max_in_progress_bytes;
        let opens_discard =
            starts_new && (resolved.message_length > limits.max_message_len || over_budget);
        let continuing_discard = !starts_new && existing.is_some_and(|s| s.discarding != 0);
        if opens_discard || continuing_discard {
            let remaining = if opens_discard {
                resolved.message_length
            } else {
                existing.map(|s| s.discarding).unwrap_or(0)
            };
            let take = usize::try_from(chunk_size.value())
                .unwrap_or(usize::MAX)
                .min(remaining as usize);
            let dropped = take.min(buf.len() - consumed);
            *skip = take - dropped;
            let state = states.entry(bh.chunk_stream_id).or_default();
            if let Some(released) = state.reserved.take() {
                *in_progress_bytes = in_progress_bytes.saturating_sub(released as usize);
            }
            state.timestamp = resolved.timestamp;
            state.timestamp_delta = resolved.timestamp_delta;
            state.message_length = resolved.message_length;
            state.message_type_id = Some(resolved.message_type_id);
            state.message_stream_id = resolved.message_stream_id;
            state.extended = resolved.extended;
            state.initialized = true;
            state.payload = Vec::new();
            state.discarding = remaining.saturating_sub(take as u32);
            state.in_progress = state.discarding != 0;
            if opens_discard {
                damage.push(crate::damage::message_over_limit(
                    resolved.timestamp.millis(),
                ));
            }
            return Ok(Some(ParsedChunk {
                csid: bh.chunk_stream_id,
                consumed: consumed.saturating_add(dropped),
                discarded: true,
            }));
        }

        let already_accumulated = if starts_new {
            0
        } else {
            existing.map(|s| s.accumulated_len).unwrap_or(0)
        };
        let remaining_needed =
            (resolved.message_length as usize).saturating_sub(already_accumulated);
        let take = usize::try_from(chunk_size.value())
            .unwrap_or(usize::MAX)
            .min(remaining_needed);

        // #1108/RTMP-W1 aggregate budget. A new message reserves its full
        // declared length when its header validates (before the payload
        // arrives: hoarding hides in bytes that never come); the
        // reservation is released on completion or abort. Continuation
        // chunks never re-reserve. Idempotent: a header re-parsed because
        // its payload was incomplete finds `reserved` equal to its own
        // declaration and nets zero.
        if starts_new {
            *in_progress_bytes = in_progress_bytes
                .saturating_sub(prior_reservation)
                .saturating_add(resolved.message_length as usize);
            states.entry(bh.chunk_stream_id).or_default().reserved = Some(resolved.message_length);
        }

        if buf.len() < consumed + take {
            return Ok(None);
        }

        // Commit: append this chunk's bytes directly into the owning
        // csid's own persistent payload buffer — no
        // `Vec::with_capacity(resolved.message_length)` (that would
        // pre-reserve up to the caller's `max_message_len` bytes off a single peer-
        // supplied header field before a single payload byte has actually
        // arrived) and, critically, no clone of the bytes already
        // accumulated (the previous version built a brand-new Vec by
        // cloning the whole in-progress payload on every continuation
        // chunk, which is what made reassembly O(`message_length`^2 /
        // `chunk_size`)).
        let state = states.entry(bh.chunk_stream_id).or_default();
        state.timestamp = resolved.timestamp;
        state.timestamp_delta = resolved.timestamp_delta;
        state.message_length = resolved.message_length;
        state.message_type_id = Some(resolved.message_type_id);
        state.message_stream_id = resolved.message_stream_id;
        state.extended = resolved.extended;
        state.initialized = true;
        if starts_new {
            state.payload.clear();
        }
        state
            .payload
            .extend_from_slice(&buf[consumed..consumed + take]);
        #[cfg(test)]
        record_payload_bytes_copied_for_test(take);
        state.in_progress = state.payload.len() as u32 != state.message_length;
        consumed += take;

        Ok(Some(ParsedChunk {
            csid: bh.chunk_stream_id,
            consumed,
            discarded: false,
        }))
    }
}

/// The small, `Copy` subset of [`CsidState`] a chunk's header-inheritance
/// resolution needs to read — deliberately excludes `payload` itself
/// (`accumulated_len` carries only its *length*) so reading it never clones
/// the accumulated buffer.
#[derive(Clone, Copy)]
struct ExistingHeader {
    timestamp: Timestamp,
    timestamp_delta: Duration,
    message_length: u32,
    message_type_id: Option<MessageTypeId>,
    message_stream_id: MessageStreamId,
    extended: bool,
    in_progress: bool,
    accumulated_len: usize,
    discarding: u32,
}

/// Header fields resolved for one chunk, after applying `fmt`-specific
/// inheritance from the csid's prior state.
struct ResolvedHeader {
    timestamp: Timestamp,
    timestamp_delta: Duration,
    message_length: u32,
    message_type_id: MessageTypeId,
    message_stream_id: MessageStreamId,
    extended: bool,
}

/// Outcome of one [`ChunkAssembler::try_parse_one`] call: its header fields
/// and payload bytes have already been committed to the owning csid's
/// [`CsidState`] by the time this is returned — the caller only needs
/// `consumed` (to advance its read cursor) and `csid` (to look the state
/// back up and check for message completion).
struct ParsedChunk {
    csid: ChunkStreamId,
    consumed: usize,
    /// This chunk belonged to a message consumed without being buffered, so
    /// there is no [`Message`] to hand back when it ends.
    discarded: bool,
}

// ── ChunkWriter (outbound, §5.3) ─────────────────────────────────────────

/// Stateless-per-message outbound chunk writer (§5.3): serializes a
/// [`Message`] into chunk bytes at the current chunk size.
///
/// Simple, always-correct strategy: the first chunk is always Type 0 (full
/// absolute-timestamp header) and every continuation chunk is Type 3
/// (0-byte header, inheriting everything). This is spec-valid — Type 1/2's
/// more compact delta-based headers are a size optimisation this writer
/// does not perform.
#[derive(Debug, Clone)]
pub struct ChunkWriter {
    chunk_size: ChunkSize,
}

impl Default for ChunkWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl ChunkWriter {
    /// New writer, chunk size at the §5.3 default (128 bytes).
    #[must_use]
    pub fn new() -> Self {
        Self {
            chunk_size: DEFAULT_CHUNK_SIZE,
        }
    }

    /// Update the chunk size used for subsequent [`ChunkWriter::write`]
    /// calls (called on sending a Set Chunk Size protocol control message,
    /// §5.4.1). The value is adopted verbatim — a validated [`ChunkSize`]
    /// is never clamped — so the framing always matches the size the
    /// matching Set Chunk Size message announced.
    pub fn set_chunk_size(&mut self, chunk_size: ChunkSize) {
        self.chunk_size = chunk_size;
    }

    /// Serialize `msg` into chunk bytes at the current chunk size: a Type 0
    /// first chunk carrying up to `chunk_size` payload bytes, then Type 3
    /// continuation chunks for the remainder.
    ///
    /// # Errors
    /// Returns [`RtmpError::FieldOverflow`] if `msg.payload` is 16 MiB
    /// (2^24) or larger — `message_length` is a UI24 field (§5.3.1.2) and
    /// cannot represent it (#1129: unfixed, `payload.len() as u32` then the
    /// UI24 writer silently kept only the low 24 bits, misframing every
    /// later message on the chunk stream).
    ///
    /// Returns [`RtmpError::InvalidChunkStreamId`] if `msg.chunk_stream_id`
    /// is outside the basic header's encodable range (2..=65599). Every
    /// `chunk_stream_id` produced by [`ChunkAssembler::push`] satisfies this
    /// (`BasicHeader::parse` never yields one outside the range); callers
    /// building a `Message` from scratch must respect it.
    pub fn write(&mut self, msg: &Message) -> Result<Vec<u8>> {
        if !msg.chunk_stream_id.basic_header_encodable() {
            return Err(RtmpError::InvalidChunkStreamId {
                chunk_stream_id: msg.chunk_stream_id.get(),
            });
        }
        let chunk_size = usize::try_from(self.chunk_size.value()).unwrap_or(usize::MAX);
        let message_length = broadcast_core::len::fit_u24(msg.payload.len(), "message_length")?;
        let extended = needs_extended_timestamp(msg.timestamp.millis());

        let mut out = Vec::with_capacity(TYPE0_LEN + msg.payload.len() + TYPE0_CAPACITY_SLACK);

        let bh0 = BasicHeader {
            fmt: Fmt::Type0,
            chunk_stream_id: msg.chunk_stream_id,
        };
        let mh0 = MessageHeader::Type0 {
            timestamp: msg.timestamp,
            message_length,
            message_type_id: msg.message_type_id,
            message_stream_id: msg.message_stream_id,
        };
        write_serialized(&mut out, &bh0)?;
        write_serialized(&mut out, &mh0)?;

        let mut offset = 0usize;
        let take0 = chunk_size.min(msg.payload.len());
        out.extend_from_slice(&msg.payload[offset..offset + take0]);
        offset += take0;

        while offset < msg.payload.len() {
            let bh = BasicHeader {
                fmt: Fmt::Type3,
                chunk_stream_id: msg.chunk_stream_id,
            };
            write_serialized(&mut out, &bh)?;
            if extended {
                out.extend_from_slice(&msg.timestamp.millis().to_be_bytes());
            }
            let take = chunk_size.min(msg.payload.len() - offset);
            out.extend_from_slice(&msg.payload[offset..offset + take]);
            offset += take;
        }

        Ok(out)
    }
}

/// Serialize `item` and append the bytes to `out`.
///
/// # Errors
/// Propagates `item.serialize_into`'s error (for the [`BasicHeader`]s this is
/// used with, a `chunk_stream_id` outside the encodable range).
fn write_serialized<T: Serialize<Error = RtmpError>>(out: &mut Vec<u8>, item: &T) -> Result<()> {
    let len = item.serialized_len();
    let start = out.len();
    out.resize(start + len, 0);
    match item.serialize_into(&mut out[start..]) {
        Ok(n) => {
            out.truncate(start + n);
            Ok(())
        }
        Err(e) => {
            out.truncate(start);
            Err(e)
        }
    }
}

/// Test-only infallible wrapper over [`write_serialized`].
#[cfg(test)]
fn write_serialized_ok<T: Serialize<Error = RtmpError>>(out: &mut Vec<u8>, item: &T) {
    write_serialized(out, item).expect("valid chunk_stream_id in test fixture");
}

#[cfg(test)]
thread_local! {
    /// Total payload bytes [`ChunkAssembler::try_parse_one`] has appended
    /// via `extend_from_slice` on this thread since the last reset — a
    /// test-only instrumentation hook so a regression test can assert
    /// reassembly does O(message length) work directly, rather than
    /// inferring it from wall-clock time (see
    /// `reassembling_an_8mib_message_at_the_floor_chunk_size_is_linear_not_quadratic`).
    static PAYLOAD_BYTES_COPIED_FOR_TEST: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}

#[cfg(test)]
fn record_payload_bytes_copied_for_test(n: usize) {
    PAYLOAD_BYTES_COPIED_FOR_TEST.with(|c| c.set(c.get() + n));
}

#[cfg(test)]
fn reset_payload_bytes_copied_for_test() {
    PAYLOAD_BYTES_COPIED_FOR_TEST.with(|c| c.set(0));
}

#[cfg(test)]
fn payload_bytes_copied_for_test() -> usize {
    PAYLOAD_BYTES_COPIED_FOR_TEST.with(core::cell::Cell::get)
}

#[cfg(test)]
mod tests {
    use crate::test_support::MAX_CHUNK_SIZE;
    use broadcast_core::error::BufferTooShort;
    use broadcast_core::wire::U24_LEN;

    use super::*;

    const MAX_MESSAGE_LEN: u32 = 8 * 1024 * 1024;
    const MAX_CSIDS: usize = 64;

    // ── u24 helper ───────────────────────────────────────────────────────

    #[test]
    fn u24_round_trip_zero() {
        let mut buf = [0xFFu8; U24_LEN];
        Writer::new(&mut buf).u24::<RtmpError>(0, "t").unwrap();
        assert_eq!(buf, [0, 0, 0]);
        assert_eq!(Reader::new(&buf).u24("t").unwrap(), 0);
    }

    #[test]
    fn u24_round_trip_max() {
        let mut buf = [0u8; U24_LEN];
        Writer::new(&mut buf)
            .u24::<RtmpError>(0x00FF_FFFF, "t")
            .unwrap();
        assert_eq!(buf, [0xFF, 0xFF, 0xFF]);
        assert_eq!(Reader::new(&buf).u24("t").unwrap(), 0x00FF_FFFF);
    }

    /// #2269: a too-small output buffer is an output-buffer error, not a
    /// parse-side input-truncation error.
    #[test]
    fn serialize_into_too_small_output_reports_output_buffer_error() {
        let basic = BasicHeader {
            fmt: Fmt::Type0,
            chunk_stream_id: ChunkStreamId::new(9),
        };
        let mut buf = [0u8; 0];
        assert!(matches!(
            basic.serialize_into(&mut buf),
            Err(RtmpError::OutputBufferTooSmall(_))
        ));

        let hdr = MessageHeader::Type0 {
            timestamp: Timestamp::from_millis(0),
            message_length: 16,
            message_type_id: MessageTypeId::Video,
            message_stream_id: MessageStreamId::new(1),
        };
        let mut buf = [0u8; TYPE0_LEN - 1];
        assert!(matches!(
            hdr.serialize_into(&mut buf),
            Err(RtmpError::OutputBufferTooSmall(_))
        ));

        let hdr = MessageHeader::Type1 {
            timestamp_delta: Duration::from_millis(0),
            message_length: 16,
            message_type_id: MessageTypeId::Video,
        };
        let mut buf = [0u8; TYPE1_LEN - 1];
        assert!(matches!(
            hdr.serialize_into(&mut buf),
            Err(RtmpError::OutputBufferTooSmall(_))
        ));

        let hdr = MessageHeader::Type2 {
            timestamp_delta: Duration::ZERO,
        };
        let mut buf = [0u8; TYPE2_LEN - 1];
        assert!(matches!(
            hdr.serialize_into(&mut buf),
            Err(RtmpError::OutputBufferTooSmall(_))
        ));
    }

    /// #1129: a `message_length` above 24 bits is an error, not masked.
    #[test]
    fn message_length_over_24_bits_is_rejected_not_masked() {
        let mut buf = [0u8; 16];
        for hdr in [
            MessageHeader::Type0 {
                timestamp: Timestamp::from_millis(0),
                message_length: 0x0100_0000,
                message_type_id: MessageTypeId::Video,
                message_stream_id: MessageStreamId::new(1),
            },
            MessageHeader::Type1 {
                timestamp_delta: Duration::from_millis(0),
                message_length: 0x0100_0000,
                message_type_id: MessageTypeId::Video,
            },
        ] {
            assert!(matches!(
                hdr.serialize_into(&mut buf),
                Err(RtmpError::FieldOverflow(_))
            ));
        }
        let ok = MessageHeader::Type1 {
            timestamp_delta: Duration::from_millis(0),
            message_length: 0x00FF_FFFF,
            message_type_id: MessageTypeId::Video,
        };
        assert!(ok.serialize_into(&mut buf).is_ok());
    }

    #[test]
    fn u24_round_trip_mid_value() {
        let mut buf = [0u8; U24_LEN];
        Writer::new(&mut buf)
            .u24::<RtmpError>(0x0012_3456, "t")
            .unwrap();
        assert_eq!(buf, [0x12, 0x34, 0x56]);
        assert_eq!(Reader::new(&buf).u24("t").unwrap(), 0x0012_3456);
    }

    // ── Fmt ──────────────────────────────────────────────────────────────

    #[test]
    fn fmt_from_bits_round_trip() {
        for (bits, fmt) in [
            (0u8, Fmt::Type0),
            (1, Fmt::Type1),
            (2, Fmt::Type2),
            (3, Fmt::Type3),
        ] {
            let parsed = Fmt::from_bits(bits).unwrap();
            assert_eq!(parsed, fmt);
            assert_eq!(parsed.to_bits(), bits);
        }
    }

    #[test]
    fn fmt_from_bits_out_of_range_is_malformed() {
        assert!(matches!(
            Fmt::from_bits(4),
            Err(RtmpError::Malformed { .. })
        ));
    }

    #[test]
    fn fmt_display_matches_name() {
        assert_eq!(Fmt::Type0.to_string(), "type 0");
        assert_eq!(Fmt::Type3.to_string(), "type 3");
    }

    // ── BasicHeader: 1-byte form ─────────────────────────────────────────

    #[test]
    fn basic_header_one_byte_form_round_trip_build_serialize_parse() {
        for csid in [BASIC_HEADER_1BYTE_MIN_CSID, 5, BASIC_HEADER_1BYTE_MAX_CSID] {
            let bh = BasicHeader {
                fmt: Fmt::Type1,
                chunk_stream_id: ChunkStreamId::new(csid),
            };
            let mut buf = [0u8; 1];
            let n = bh.serialize_into(&mut buf).unwrap();
            assert_eq!(n, 1, "csid {csid} must use the 1-byte form");
            let parsed = BasicHeader::parse(&buf).unwrap();
            assert_eq!(parsed, bh);
        }
    }

    #[test]
    fn basic_header_one_byte_form_parse_serialize_byte_identical() {
        // fmt=1 (bits 01), csid=5: byte0 = 0b01_000101 = 0x45.
        let bytes = [0x45u8];
        let bh = BasicHeader::parse(&bytes).unwrap();
        assert_eq!(bh.fmt, Fmt::Type1);
        assert_eq!(bh.chunk_stream_id.get(), 5);
        let mut buf = [0u8; 1];
        bh.serialize_into(&mut buf).unwrap();
        assert_eq!(buf, bytes);
    }

    // ── BasicHeader: 2-byte form ─────────────────────────────────────────

    #[test]
    fn basic_header_two_byte_form_round_trip_boundaries() {
        for csid in [
            BASIC_HEADER_2BYTE_MIN_CSID,
            200,
            BASIC_HEADER_2BYTE_MAX_CSID,
        ] {
            let bh = BasicHeader {
                fmt: Fmt::Type2,
                chunk_stream_id: ChunkStreamId::new(csid),
            };
            let mut buf = [0u8; 2];
            let n = bh.serialize_into(&mut buf).unwrap();
            assert_eq!(n, 2, "csid {csid} must use the minimal 2-byte form");
            let parsed = BasicHeader::parse(&buf).unwrap();
            assert_eq!(parsed, bh);
        }
    }

    #[test]
    fn basic_header_two_byte_form_parse_serialize_byte_identical() {
        // fmt=2 (bits 10), marker 0, csid-64 = 0 => csid 64.
        let bytes = [0b10_000000u8, 0x00];
        let bh = BasicHeader::parse(&bytes).unwrap();
        assert_eq!(bh.fmt, Fmt::Type2);
        assert_eq!(bh.chunk_stream_id.get(), 64);
        let mut buf = [0u8; 2];
        bh.serialize_into(&mut buf).unwrap();
        assert_eq!(buf, bytes);
    }

    // ── BasicHeader: 3-byte form ─────────────────────────────────────────

    #[test]
    fn basic_header_three_byte_form_round_trip_boundaries() {
        for csid in [
            BASIC_HEADER_3BYTE_MIN_CSID,
            40000,
            BASIC_HEADER_3BYTE_MAX_CSID,
        ] {
            let bh = BasicHeader {
                fmt: Fmt::Type3,
                chunk_stream_id: ChunkStreamId::new(csid),
            };
            let mut buf = [0u8; 3];
            let n = bh.serialize_into(&mut buf).unwrap();
            assert_eq!(n, 3, "csid {csid} must use the 3-byte form");
            let parsed = BasicHeader::parse(&buf).unwrap();
            assert_eq!(parsed, bh);
        }
    }

    #[test]
    fn basic_header_three_byte_form_parse_serialize_byte_identical() {
        // fmt=0, marker 1, csid-64 = 0xFFFF (LE: byte1=0xFF, byte2=0xFF) => csid 65599.
        let bytes = [0b00_000001u8, 0xFF, 0xFF];
        let bh = BasicHeader::parse(&bytes).unwrap();
        assert_eq!(bh.fmt, Fmt::Type0);
        assert_eq!(bh.chunk_stream_id.get(), BASIC_HEADER_3BYTE_MAX_CSID);
        let mut buf = [0u8; 3];
        bh.serialize_into(&mut buf).unwrap();
        assert_eq!(buf, bytes);
    }

    #[test]
    fn basic_header_2byte_and_3byte_csid_are_little_endian() {
        // csid = 64 + 0x0102 = 0x0142 = 322. 3-byte form: byte1=low=0x02, byte2=high=0x01.
        let bh = BasicHeader {
            fmt: Fmt::Type0,
            chunk_stream_id: ChunkStreamId::new(64 + 0x0102),
        };
        let mut buf = [0u8; 3];
        bh.serialize_into(&mut buf).unwrap();
        assert_eq!(buf[1], 0x02, "low byte of csid-64 must come first");
        assert_eq!(buf[2], 0x01, "high byte of csid-64 must come second");
        assert_eq!(BasicHeader::parse(&buf).unwrap(), bh);
    }

    // ── BasicHeader: errors ──────────────────────────────────────────────

    #[test]
    fn basic_header_csid_zero_is_malformed_on_serialize() {
        let bh = BasicHeader {
            fmt: Fmt::Type0,
            chunk_stream_id: ChunkStreamId::new(0),
        };
        let mut buf = [0u8; 3];
        assert!(matches!(
            bh.serialize_into(&mut buf),
            Err(RtmpError::Malformed { .. })
        ));
    }

    #[test]
    fn basic_header_csid_one_is_malformed_on_serialize() {
        let bh = BasicHeader {
            fmt: Fmt::Type0,
            chunk_stream_id: ChunkStreamId::new(1),
        };
        let mut buf = [0u8; 3];
        assert!(matches!(
            bh.serialize_into(&mut buf),
            Err(RtmpError::Malformed { .. })
        ));
    }

    #[test]
    fn basic_header_csid_above_max_is_malformed_on_serialize() {
        let bh = BasicHeader {
            fmt: Fmt::Type0,
            chunk_stream_id: ChunkStreamId::new(BASIC_HEADER_3BYTE_MAX_CSID + 1),
        };
        let mut buf = [0u8; 3];
        assert!(matches!(
            bh.serialize_into(&mut buf),
            Err(RtmpError::Malformed { .. })
        ));
    }

    #[test]
    fn basic_header_empty_input_is_buffer_too_short() {
        assert!(matches!(
            BasicHeader::parse(&[]),
            Err(RtmpError::BufferTooShort(BufferTooShort {
                need: 1,
                have: 0,
                ..
            }))
        ));
    }

    #[test]
    fn basic_header_truncated_two_byte_form_is_buffer_too_short() {
        let bytes = [0b00_000000u8]; // marker=0 (2-byte form) but only 1 byte given.
        assert!(matches!(
            BasicHeader::parse(&bytes),
            Err(RtmpError::BufferTooShort(BufferTooShort {
                need: 2,
                have: 1,
                ..
            }))
        ));
    }

    #[test]
    fn basic_header_truncated_three_byte_form_is_buffer_too_short() {
        let bytes = [0b00_000001u8, 0xAB]; // marker=1 (3-byte form) but only 2 bytes given.
        assert!(matches!(
            BasicHeader::parse(&bytes),
            Err(RtmpError::BufferTooShort(BufferTooShort {
                need: 3,
                have: 2,
                ..
            }))
        ));
    }

    // ── MessageHeader: Type 0 ────────────────────────────────────────────

    #[test]
    fn type0_round_trip_build_serialize_parse_no_extended() {
        let mh = MessageHeader::Type0 {
            timestamp: Timestamp::from_millis(0x0011_2233),
            message_length: 0x0004_5566,
            message_type_id: MessageTypeId::Video,
            message_stream_id: MessageStreamId::new(0xAABB_CCDD),
        };
        let mut buf = [0u8; TYPE0_LEN];
        let n = mh.serialize_into(&mut buf).unwrap();
        assert_eq!(n, TYPE0_LEN);
        let (parsed, consumed) = MessageHeader::parse(Fmt::Type0, &buf).unwrap();
        assert_eq!(consumed, TYPE0_LEN);
        assert_eq!(parsed, mh);
    }

    #[test]
    fn type0_parse_serialize_byte_identical_no_extended_and_le_stream_id() {
        // timestamp = 0x001122 (< marker, no extension).
        // message_length = 0x334455.
        // message_type_id = 0x09.
        // message_stream_id = 0xAABBCCDD, wire LE => DD CC BB AA.
        let bytes: [u8; TYPE0_LEN] = [
            0x00, 0x11, 0x22, // timestamp
            0x33, 0x44, 0x55, // message_length
            0x09, // message_type_id
            0xDD, 0xCC, 0xBB, 0xAA, // message_stream_id, little-endian
        ];
        let (mh, consumed) = MessageHeader::parse(Fmt::Type0, &bytes).unwrap();
        assert_eq!(consumed, TYPE0_LEN);
        assert_eq!(
            mh,
            MessageHeader::Type0 {
                timestamp: Timestamp::from_millis(0x0000_1122),
                message_length: 0x0033_4455,
                message_type_id: MessageTypeId::Video,
                message_stream_id: MessageStreamId::new(0xAABB_CCDD),
            }
        );
        let mut buf = [0u8; TYPE0_LEN];
        mh.serialize_into(&mut buf).unwrap();
        assert_eq!(
            buf, bytes,
            "byte-identical round trip, LE stream id included"
        );
    }

    #[test]
    fn type0_extended_timestamp_parse_serialize_byte_identical() {
        // 24-bit timestamp field = sentinel 0xFFFFFF => extended 4-byte BE
        // timestamp follows, value 0x01020304 (chosen so BE != LE, catching
        // an endianness bug in the extended field).
        let bytes: [u8; TYPE0_LEN + 4] = [
            0xFF, 0xFF, 0xFF, // timestamp sentinel
            0x00, 0x00, 0x10, // message_length
            0x08, // message_type_id
            0x01, 0x00, 0x00, 0x00, // message_stream_id = 1, LE
            0x01, 0x02, 0x03, 0x04, // extended timestamp, big-endian
        ];
        let (mh, consumed) = MessageHeader::parse(Fmt::Type0, &bytes).unwrap();
        assert_eq!(consumed, TYPE0_LEN + 4);
        assert_eq!(
            mh,
            MessageHeader::Type0 {
                timestamp: Timestamp::from_millis(0x0102_0304),
                message_length: 0x0000_0010,
                message_type_id: MessageTypeId::Audio,
                message_stream_id: MessageStreamId::new(1),
            }
        );
        let mut buf = [0u8; TYPE0_LEN + 4];
        let n = mh.serialize_into(&mut buf).unwrap();
        assert_eq!(n, TYPE0_LEN + 4);
        assert_eq!(
            buf, bytes,
            "extended timestamp path must round-trip byte-identically"
        );
    }

    #[test]
    fn type0_timestamp_exactly_at_marker_boundary_uses_extended_path() {
        // timestamp == EXTENDED_TIMESTAMP_MARKER exactly: per spec this MUST
        // still go through the extended-timestamp path (">=", not ">").
        let mh = MessageHeader::Type0 {
            timestamp: Timestamp::from_millis(EXTENDED_TIMESTAMP_MARKER),
            message_length: 10,
            message_type_id: MessageTypeId::SetChunkSize,
            message_stream_id: MessageStreamId::new(0),
        };
        assert_eq!(mh.serialized_len(), TYPE0_LEN + 4);
        let mut buf = [0u8; TYPE0_LEN + 4];
        let n = mh.serialize_into(&mut buf).unwrap();
        assert_eq!(n, TYPE0_LEN + 4);
        assert_eq!(
            &buf[0..3],
            [0xFF, 0xFF, 0xFF],
            "24-bit field must be the sentinel"
        );
        assert_eq!(
            &buf[11..15],
            &EXTENDED_TIMESTAMP_MARKER.to_be_bytes()[..],
            "extended field carries the real value"
        );
        let (parsed, consumed) = MessageHeader::parse(Fmt::Type0, &buf).unwrap();
        assert_eq!(consumed, TYPE0_LEN + 4);
        assert_eq!(parsed, mh);
    }

    // ── MessageHeader: Type 1 ────────────────────────────────────────────

    #[test]
    fn type1_round_trip_build_serialize_parse_no_extended() {
        let mh = MessageHeader::Type1 {
            timestamp_delta: Duration::from_millis(20),
            message_length: 32,
            message_type_id: MessageTypeId::Audio,
        };
        let mut buf = [0u8; TYPE1_LEN];
        let n = mh.serialize_into(&mut buf).unwrap();
        assert_eq!(n, TYPE1_LEN);
        let (parsed, consumed) = MessageHeader::parse(Fmt::Type1, &buf).unwrap();
        assert_eq!(consumed, TYPE1_LEN);
        assert_eq!(parsed, mh);
    }

    #[test]
    fn type1_extended_timestamp_parse_serialize_byte_identical() {
        let bytes: [u8; TYPE1_LEN + 4] = [
            0xFF, 0xFF, 0xFF, // timestamp_delta sentinel
            0x00, 0x00, 0x20, // message_length
            0x09, // message_type_id
            0x0A, 0x0B, 0x0C, 0x0D, // extended timestamp delta, big-endian
        ];
        let (mh, consumed) = MessageHeader::parse(Fmt::Type1, &bytes).unwrap();
        assert_eq!(consumed, TYPE1_LEN + 4);
        assert_eq!(
            mh,
            MessageHeader::Type1 {
                timestamp_delta: Duration::from_millis(0x0A0B_0C0D),
                message_length: 0x0000_0020,
                message_type_id: MessageTypeId::Video,
            }
        );
        let mut buf = [0u8; TYPE1_LEN + 4];
        mh.serialize_into(&mut buf).unwrap();
        assert_eq!(buf, bytes);
    }

    // ── MessageHeader: Type 2 ────────────────────────────────────────────

    #[test]
    fn type2_round_trip_build_serialize_parse_no_extended() {
        let mh = MessageHeader::Type2 {
            timestamp_delta: Duration::from_millis(20),
        };
        let mut buf = [0u8; TYPE2_LEN];
        let n = mh.serialize_into(&mut buf).unwrap();
        assert_eq!(n, TYPE2_LEN);
        let (parsed, consumed) = MessageHeader::parse(Fmt::Type2, &buf).unwrap();
        assert_eq!(consumed, TYPE2_LEN);
        assert_eq!(parsed, mh);
    }

    #[test]
    fn type2_extended_timestamp_parse_serialize_byte_identical() {
        let bytes: [u8; TYPE2_LEN + 4] = [
            0xFF, 0xFF, 0xFF, // timestamp_delta sentinel
            0x11, 0x22, 0x33, 0x44, // extended timestamp delta, big-endian
        ];
        let (mh, consumed) = MessageHeader::parse(Fmt::Type2, &bytes).unwrap();
        assert_eq!(consumed, TYPE2_LEN + 4);
        assert_eq!(
            mh,
            MessageHeader::Type2 {
                timestamp_delta: Duration::from_millis(0x1122_3344),
            }
        );
        let mut buf = [0u8; TYPE2_LEN + 4];
        mh.serialize_into(&mut buf).unwrap();
        assert_eq!(buf, bytes);
    }

    // ── MessageHeader: Type 3 ────────────────────────────────────────────

    #[test]
    fn type3_round_trip_is_zero_bytes() {
        let mh = MessageHeader::Type3;
        assert_eq!(mh.serialized_len(), 0);
        let mut buf: [u8; 0] = [];
        let n = mh.serialize_into(&mut buf).unwrap();
        assert_eq!(n, 0);
        let (parsed, consumed) = MessageHeader::parse(Fmt::Type3, &[]).unwrap();
        assert_eq!(consumed, 0);
        assert_eq!(parsed, MessageHeader::Type3);
    }

    // ── MessageHeader: errors ────────────────────────────────────────────

    #[test]
    fn type0_truncated_input_is_buffer_too_short() {
        let bytes = [0u8; TYPE0_LEN - 1];
        assert!(matches!(
            MessageHeader::parse(Fmt::Type0, &bytes),
            Err(RtmpError::BufferTooShort(BufferTooShort {
                need: TYPE0_LEN,
                ..
            }))
        ));
    }

    #[test]
    fn type0_extended_marker_but_truncated_extended_field_is_buffer_too_short() {
        let mut bytes = [0u8; TYPE0_LEN + 2]; // only 2 of the 4 extended bytes.
        bytes[0] = 0xFF;
        bytes[1] = 0xFF;
        bytes[2] = 0xFF;
        assert!(matches!(
            MessageHeader::parse(Fmt::Type0, &bytes),
            Err(RtmpError::BufferTooShort(BufferTooShort {
                need,
                ..
            })) if need == TYPE0_LEN + 4
        ));
    }

    // ── Mutation-check sentinels ─────────────────────────────────────────
    // These pin exact wire-byte expectations (not just self-round-trip),
    // so a serializer that silently drops the extended-timestamp tail, or
    // mis-orders the little-endian message_stream_id, fails a test above:
    // `type0_parse_serialize_byte_identical_no_extended_and_le_stream_id`
    // hand-builds its expected bytes with the stream id reversed from host
    // order, and `type0_extended_timestamp_parse_serialize_byte_identical`
    // hand-builds a 15-byte fixture whose length alone (`TYPE0_LEN + 4`)
    // fails if the extended tail is ever omitted.

    #[test]
    fn message_stream_id_le_differs_from_be_for_asymmetric_value() {
        // Sanity check that our fixture value's LE and BE encodings differ,
        // so the byte-identical test above truly exercises endianness (a
        // palindromic value like 0x01010101 would pass either order).
        let v: u32 = 0xAABB_CCDD;
        assert_ne!(v.to_le_bytes(), v.to_be_bytes());
    }

    // ── ChunkAssembler / ChunkWriter ─────────────────────────────────────

    fn msg(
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

    #[test]
    fn writer_assembler_round_trip_small_message_single_chunk() {
        let original = msg(4, 1000, MessageTypeId::Video, 1, vec![0xAB; 50]);
        let mut writer = ChunkWriter::new();
        let bytes = writer.write(&original).unwrap();

        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let out = assembler.push(&bytes).unwrap();
        assert_eq!(out.len(), 1, "one message must come back out");
        assert_eq!(out[0], original);
    }

    /// A 16 MiB (2^24) payload cannot fit the 24-bit `message_length` field
    /// (#1129): unfixed, `payload.len() as u32` then the UI24 writer kept
    /// only the low 24 bits, silently misframing the chunk stream with `Ok`.
    #[test]
    fn write_oversized_payload_errors() {
        let original = msg(4, 0, MessageTypeId::Video, 1, vec![0xABu8; 1 << 24]);
        let err = ChunkWriter::new().write(&original).unwrap_err();
        assert!(
            matches!(
                err,
                RtmpError::FieldOverflow(broadcast_core::error::FieldOverflow {
                    field: "message_length",
                    ..
                })
            ),
            "expected FieldOverflow for message_length, got {err:?}"
        );
    }

    /// The boundary: exactly (2^24 - 1) bytes still writes and reassembles.
    #[test]
    fn write_max_payload_message_length_field_is_exact() {
        // ChunkAssembler has its own, separate 8 MiB reassembly cap
        // (MAX_MESSAGE_LEN) below this field's 16 MiB wire max, so this
        // checks the written header bytes directly rather than
        // round-tripping through the assembler.
        let payload = vec![0xCDu8; (1 << 24) - 1];
        let original = msg(4, 0, MessageTypeId::Video, 1, payload.clone());
        let bytes = ChunkWriter::new().write(&original).unwrap();

        // BasicHeader (1 byte, csid 4) + timestamp (3 bytes) precede
        // message_length (3 bytes, §5.3.1.2.1).
        let message_length = Reader::at(&bytes, 4).u24("message length").unwrap();
        assert_eq!(message_length, (1 << 24) - 1);
    }

    #[test]
    fn writer_assembler_round_trip_message_larger_than_chunk_size() {
        // 300-byte payload at the default 128-byte chunk size => 3 chunks
        // (128 + 128 + 44): Type 0 first chunk, two Type 3 continuations.
        let original = msg(
            6,
            5000,
            MessageTypeId::Video,
            42,
            (0u8..=255).cycle().take(300).collect(),
        );
        let mut writer = ChunkWriter::new();
        let bytes = writer.write(&original).unwrap();

        // Sanity: verify the byte stream really contains 3 chunks (1 basic
        // header for csid 6 is 1 byte; Type 0 header is TYPE0_LEN; then 128
        // payload bytes; then two Type 3 (1-byte basic header, 0-byte
        // message header) + payload chunks of 128 and 44).
        let expected_len = 1 + TYPE0_LEN + 128 + (1 + 128) + (1 + 44);
        assert_eq!(bytes.len(), expected_len);

        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let out = assembler.push(&bytes).unwrap();
        assert_eq!(
            out.len(),
            1,
            "the 3 chunks must reassemble into ONE message"
        );
        assert_eq!(out[0], original);
        assert_eq!(out[0].payload.len(), 300);
    }

    #[test]
    fn assembler_multi_chunk_payload_reassembled_in_order() {
        // Hand-built stream: Type 0 header (csid 3, len 10, type 8, stream
        // 0, timestamp 0) with 4 payload bytes, chunk size forced to 4, then
        // two Type 3 continuations of 4 and 2 bytes — assert the payload
        // comes back concatenated in the right order, not reordered.
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        assembler.set_chunk_size(ChunkSize::new(4).expect("a valid chunk size"));

        let bh0 = BasicHeader {
            fmt: Fmt::Type0,
            chunk_stream_id: ChunkStreamId::new(9),
        };
        let mh0 = MessageHeader::Type0 {
            timestamp: Timestamp::from_millis(0),
            message_length: 10,
            message_type_id: MessageTypeId::Audio,
            message_stream_id: MessageStreamId::new(0),
        };
        let mut input = Vec::new();
        write_serialized_ok(&mut input, &bh0);
        write_serialized_ok(&mut input, &mh0);
        input.extend_from_slice(&[1, 2, 3, 4]);

        let bh3 = BasicHeader {
            fmt: Fmt::Type3,
            chunk_stream_id: ChunkStreamId::new(9),
        };
        write_serialized_ok(&mut input, &bh3);
        input.extend_from_slice(&[5, 6, 7, 8]);
        write_serialized_ok(&mut input, &bh3);
        input.extend_from_slice(&[9, 10]);

        let out = assembler.push(&input).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].payload, vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
    }

    #[test]
    fn assembler_header_inheritance_type0_type1_type2_type3() {
        // fmt0 (ts=1000, len=5, type=8, stream=7) -> fmt1 (delta=20) ->
        // fmt2 (delta=30) -> fmt3 (inherits fmt2's delta=30). Each chunk's
        // message completes in one go (message_length == chunk_size == 5)
        // so every header starts a fresh message on this csid.
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        assembler.set_chunk_size(ChunkSize::new(5).expect("a valid chunk size"));
        let csid = 5;

        let mut input = Vec::new();
        write_serialized_ok(
            &mut input,
            &BasicHeader {
                fmt: Fmt::Type0,
                chunk_stream_id: ChunkStreamId::new(csid),
            },
        );
        write_serialized_ok(
            &mut input,
            &MessageHeader::Type0 {
                timestamp: Timestamp::from_millis(1000),
                message_length: 5,
                message_type_id: MessageTypeId::Audio,
                message_stream_id: MessageStreamId::new(7),
            },
        );
        input.extend_from_slice(&[0; 5]);

        write_serialized_ok(
            &mut input,
            &BasicHeader {
                fmt: Fmt::Type1,
                chunk_stream_id: ChunkStreamId::new(csid),
            },
        );
        write_serialized_ok(
            &mut input,
            &MessageHeader::Type1 {
                timestamp_delta: Duration::from_millis(20),
                message_length: 5,
                message_type_id: MessageTypeId::Audio,
            },
        );
        input.extend_from_slice(&[1; 5]);

        write_serialized_ok(
            &mut input,
            &BasicHeader {
                fmt: Fmt::Type2,
                chunk_stream_id: ChunkStreamId::new(csid),
            },
        );
        write_serialized_ok(
            &mut input,
            &MessageHeader::Type2 {
                timestamp_delta: Duration::from_millis(30),
            },
        );
        input.extend_from_slice(&[2; 5]);

        write_serialized_ok(
            &mut input,
            &BasicHeader {
                fmt: Fmt::Type3,
                chunk_stream_id: ChunkStreamId::new(csid),
            },
        );
        input.extend_from_slice(&[3; 5]);

        let out = assembler.push(&input).unwrap();
        assert_eq!(out.len(), 4);

        assert_eq!(out[0].timestamp.millis(), 1000);
        assert_eq!(out[0].message_stream_id.get(), 7);
        assert_eq!(out[0].message_type_id, MessageTypeId::Audio);
        assert_eq!(out[0].payload, vec![0; 5]);

        assert_eq!(out[1].timestamp.millis(), 1020, "fmt1: 1000 + delta 20");
        assert_eq!(out[1].message_stream_id.get(), 7, "fmt1 inherits stream id");
        assert_eq!(out[1].message_type_id, MessageTypeId::Audio);
        assert_eq!(out[1].payload, vec![1; 5]);

        assert_eq!(out[2].timestamp.millis(), 1050, "fmt2: 1020 + delta 30");
        assert_eq!(out[2].message_stream_id.get(), 7, "fmt2 inherits stream id");
        assert_eq!(
            out[2].message_type_id,
            MessageTypeId::Audio,
            "fmt2 inherits type id"
        );
        assert_eq!(out[2].payload, vec![2; 5], "fmt2 inherits message length");

        assert_eq!(
            out[3].timestamp.millis(),
            1080,
            "fmt3 (new message) inherits fmt2's delta 30: 1050 + 30"
        );
        assert_eq!(out[3].message_stream_id.get(), 7, "fmt3 inherits stream id");
        assert_eq!(
            out[3].message_type_id,
            MessageTypeId::Audio,
            "fmt3 inherits type id"
        );
        assert_eq!(out[3].payload, vec![3; 5], "fmt3 inherits message length");
    }

    #[test]
    fn assembler_mid_stream_set_chunk_size_changes_split_boundary() {
        // First message at chunk_size 128 (default): a 10-byte message on
        // csid 7 fits in one chunk. Then shrink chunk_size to 4 and send a
        // second 10-byte message on the same csid (fresh Type 0): it must
        // now arrive in 3 physical chunks (4 + 4 + 2), and pushing only the
        // first two must NOT complete the message yet.
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let csid = 7;

        let first = msg(csid, 100, MessageTypeId::Audio, 1, vec![0xAA; 10]);
        let mut writer = ChunkWriter::new();
        let first_bytes = writer.write(&first).unwrap();
        let out = assembler.push(&first_bytes).unwrap();
        assert_eq!(out, vec![first]);

        assembler.set_chunk_size(ChunkSize::new(4).expect("a valid chunk size"));
        let bh0 = BasicHeader {
            fmt: Fmt::Type0,
            chunk_stream_id: ChunkStreamId::new(csid),
        };
        let mh0 = MessageHeader::Type0 {
            timestamp: Timestamp::from_millis(200),
            message_length: 10,
            message_type_id: MessageTypeId::Audio,
            message_stream_id: MessageStreamId::new(1),
        };
        let mut chunk1 = Vec::new();
        write_serialized_ok(&mut chunk1, &bh0);
        write_serialized_ok(&mut chunk1, &mh0);
        chunk1.extend_from_slice(&[1, 2, 3, 4]);
        let out = assembler.push(&chunk1).unwrap();
        assert!(
            out.is_empty(),
            "only 4 of 10 payload bytes arrived, message must not complete yet"
        );

        let bh3 = BasicHeader {
            fmt: Fmt::Type3,
            chunk_stream_id: ChunkStreamId::new(csid),
        };
        let mut chunk2 = Vec::new();
        write_serialized_ok(&mut chunk2, &bh3);
        chunk2.extend_from_slice(&[5, 6, 7, 8]);
        let out = assembler.push(&chunk2).unwrap();
        assert!(out.is_empty(), "8 of 10 payload bytes, still incomplete");

        let mut chunk3 = Vec::new();
        write_serialized_ok(&mut chunk3, &bh3);
        chunk3.extend_from_slice(&[9, 10]);
        let out = assembler.push(&chunk3).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].payload, vec![1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
    }

    #[test]
    fn writer_assembler_round_trip_extended_timestamp_split_across_chunks() {
        // timestamp >= EXTENDED_TIMESTAMP_MARKER forces the Type 0 header
        // (and every Type 3 continuation) to carry the 4-byte Extended
        // Timestamp (§3.1.3) — payload longer than chunk_size so at least
        // one Type 3 continuation chunk exercises the "fmt3 also carries
        // extended timestamp" edge.
        let original = msg(
            8,
            EXTENDED_TIMESTAMP_MARKER + 12345,
            MessageTypeId::Video,
            2,
            vec![0x7E; 300],
        );
        let mut writer = ChunkWriter::new();
        let bytes = writer.write(&original).unwrap();

        // Sanity: the first chunk's basic header + Type0 header must be
        // TYPE0_LEN + 4 (extended) bytes, and each Type 3 continuation
        // basic header must be immediately followed by 4 extended bytes
        // before its payload slice.
        let bh_len = 1; // csid 8 fits the 1-byte basic header form.
        let first_header_len = bh_len + TYPE0_LEN + EXTENDED_TIMESTAMP_LEN;
        assert_eq!(&bytes[bh_len..bh_len + 3], [0xFF, 0xFF, 0xFF]);
        let ext_offset = bh_len + TYPE0_LEN;
        assert_eq!(
            &bytes[ext_offset..ext_offset + 4],
            &original.timestamp.millis().to_be_bytes()
        );
        let first_payload_take = 128usize;
        let second_chunk_start = first_header_len + first_payload_take;
        // second chunk: 1-byte Type 3 basic header + 4-byte extended ts.
        assert_eq!(bytes[second_chunk_start] >> 6, Fmt::Type3.to_bits());
        let second_ext_offset = second_chunk_start + 1;
        assert_eq!(
            &bytes[second_ext_offset..second_ext_offset + 4],
            &original.timestamp.millis().to_be_bytes(),
            "fmt3 continuation must carry the same extended timestamp"
        );

        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let out = assembler.push(&bytes).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0], original);
        assert_eq!(out[0].timestamp.millis(), EXTENDED_TIMESTAMP_MARKER + 12345);
    }

    #[test]
    fn assembler_partial_feed_split_mid_header_no_drop_or_duplicate() {
        let original = msg(9, 42, MessageTypeId::Audio, 3, vec![0x11; 200]);
        let mut writer = ChunkWriter::new();
        let bytes = writer.write(&original).unwrap();

        // Split at an arbitrary offset that lands inside the Type 0 header
        // (byte 3 of 11), well before any payload.
        let split_at = 4;
        assert!(split_at < 1 + TYPE0_LEN);

        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let out1 = assembler.push(&bytes[..split_at]).unwrap();
        assert!(out1.is_empty(), "partial header must not error or complete");
        let out2 = assembler.push(&bytes[split_at..]).unwrap();
        assert_eq!(out2.len(), 1, "message must complete exactly once");
        assert_eq!(out2[0], original);
    }

    #[test]
    fn assembler_partial_feed_split_mid_payload_no_drop_or_duplicate() {
        let original = msg(10, 42, MessageTypeId::Audio, 3, vec![0x22; 300]);
        let mut writer = ChunkWriter::new();
        let bytes = writer.write(&original).unwrap();

        // Split partway through the first (128-byte) payload chunk.
        let split_at = 1 + TYPE0_LEN + 60;
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let out1 = assembler.push(&bytes[..split_at]).unwrap();
        assert!(out1.is_empty());
        let out2 = assembler.push(&bytes[split_at..]).unwrap();
        assert_eq!(out2.len(), 1);
        assert_eq!(out2[0], original);
    }

    /// RTMP-W2 (#1108): `Abort` on a csid with an in-progress message must
    /// discard it, so the next Type 0 message on that csid parses cleanly
    /// instead of the following chunk being read as a continuation of the
    /// aborted (never-completed) payload.
    #[test]
    fn abort_discards_in_progress_message_on_csid() {
        let aborted = msg(12, 1, MessageTypeId::Audio, 3, vec![0xAA; 300]); // spans 3 chunks at default 128
        let mut writer = ChunkWriter::new();
        let aborted_bytes = writer.write(&aborted).unwrap();

        // Feed only the first chunk (Type 0 header + 128 bytes) — the
        // message is left in-progress on csid 12.
        let split_at = 1 + TYPE0_LEN + 128;
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let out = assembler.push(&aborted_bytes[..split_at]).unwrap();
        assert!(out.is_empty(), "message must still be in progress");

        assembler.abort(ChunkStreamId::new(12));

        // A brand-new, independent Type 0 message on the SAME csid must
        // now parse as itself.
        let fresh = msg(12, 2, MessageTypeId::Audio, 3, vec![0xBB; 50]);
        let fresh_bytes = writer.write(&fresh).unwrap();
        let out2 = assembler.push(&fresh_bytes).unwrap();
        assert_eq!(out2.len(), 1);
        assert_eq!(out2[0], fresh);
    }

    /// RTMP-W2 (#1108): the precise corruption mechanism the finding
    /// describes — after `Abort`, a Type 3 chunk that the SENDER means as
    /// the start of a fresh message (inheriting the prior Type 0 header,
    /// same `message_length`) must NOT be read as a continuation of the
    /// aborted payload. Pre-fix, `in_progress` stayed `true` after Abort,
    /// so this Type 3 chunk's bytes were appended onto the old (partial,
    /// stale) payload instead of starting a clean new accumulation.
    #[test]
    fn abort_makes_next_type3_chunk_start_fresh_not_continue() {
        let aborted = msg(12, 1, MessageTypeId::Audio, 3, vec![0xAA; 300]); // message_length=300, no extended ts
        let mut writer = ChunkWriter::new();
        let aborted_bytes = writer.write(&aborted).unwrap();

        let split_at = 1 + TYPE0_LEN + 128;
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let out = assembler.push(&aborted_bytes[..split_at]).unwrap();
        assert!(out.is_empty());

        assembler.abort(ChunkStreamId::new(12));

        // Bare Type 3 chunks (fmt=3, csid=12 -> (3<<6)|12 = 0xCC), a
        // DIFFERENT fill value, completing a fresh 300-byte message that
        // inherits message_length/type/stream_id from the last Type 0
        // header on this csid (§3.1.2) — 128 + 128 + 44 = 300.
        let mut rest = Vec::new();
        for chunk_len in [128, 128, 44] {
            rest.push(0xCC);
            rest.extend(core::iter::repeat_n(0xEEu8, chunk_len));
        }
        let completed = assembler.push(&rest).unwrap();
        assert_eq!(
            completed.len(),
            1,
            "the 300-byte message must complete exactly once"
        );
        assert_eq!(
            completed[0].payload,
            vec![0xEE; 300],
            "must be entirely the fresh fill value, with none of the aborted 0xAA bytes leaked in"
        );
    }

    /// RTMP-W3 (#1108): a Type 1 chunk header arriving mid-message (the
    /// csid already has an in-progress, incomplete message) abandons the
    /// in-flight bytes — the interrupted message can never complete — and
    /// says so, rather than silently resetting the csid's state.
    #[test]
    fn type1_header_mid_message_is_rejected() {
        let in_progress = msg(12, 1, MessageTypeId::Audio, 3, vec![0xAA; 300]); // 3 chunks at default 128
        let mut writer = ChunkWriter::new();
        let bytes = writer.write(&in_progress).unwrap();

        // Feed only the first chunk — csid 12 is left in-progress.
        let split_at = 1 + TYPE0_LEN + 128;
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let out = assembler.push(&bytes[..split_at]).unwrap();
        assert!(out.is_empty());

        // A hand-built Type 1 chunk header on the SAME csid (fmt=1, csid=12
        // fits the 1-byte basic header form: (1 << 6) | 12 = 0x4C).
        let type1_chunk = [
            0x4C, // basic header: fmt=1, csid=12
            0x00, 0x00, 0x05, // timestamp_delta = 5
            0x00, 0x00, 0x32, // message_length = 50
            0x08, // message_type_id
        ];
        let out = assembler
            .push(&type1_chunk)
            .expect("a header mid-message must not end the session");
        assert!(out.is_empty(), "the interrupted message is not delivered");
        let reports = assembler.take_damage();
        assert_eq!(reports.len(), 1, "the interrupted message is reported");
        assert_eq!(
            reports[0].kind(),
            broadcast_core::damage::DamageKind::MediaUnitDropped
        );
        assert_eq!(
            assembler.in_progress_bytes, 50,
            "the interrupted message's reservation is freed and the new \
             50-byte message takes one"
        );
    }

    #[test]
    fn assembler_partial_feed_byte_at_a_time_never_drops_or_duplicates() {
        let original = msg(11, 7, MessageTypeId::Video, 4, vec![0x33; 260]);
        let mut writer = ChunkWriter::new();
        let bytes = writer.write(&original).unwrap();

        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let mut collected = Vec::new();
        for b in &bytes {
            collected.extend(assembler.push(core::slice::from_ref(b)).unwrap());
        }
        assert_eq!(collected.len(), 1);
        assert_eq!(collected[0], original);
    }

    #[test]
    fn assembler_type1_on_unseen_csid_is_malformed() {
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let mut input = Vec::new();
        write_serialized_ok(
            &mut input,
            &BasicHeader {
                fmt: Fmt::Type1,
                chunk_stream_id: ChunkStreamId::new(9),
            },
        );
        write_serialized_ok(
            &mut input,
            &MessageHeader::Type1 {
                timestamp_delta: Duration::from_millis(5),
                message_length: 3,
                message_type_id: MessageTypeId::SetChunkSize,
            },
        );
        input.extend_from_slice(&[0, 0, 0]);
        assert!(matches!(
            assembler.push(&input),
            Err(RtmpError::ChunkStreamState {
                chunk_stream_id: 9,
                ..
            })
        ));
    }

    #[test]
    fn assembler_type3_on_unseen_csid_is_malformed() {
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let mut input = Vec::new();
        write_serialized_ok(
            &mut input,
            &BasicHeader {
                fmt: Fmt::Type3,
                chunk_stream_id: ChunkStreamId::new(9),
            },
        );
        assert!(matches!(
            assembler.push(&input),
            Err(RtmpError::ChunkStreamState {
                chunk_stream_id: 9,
                ..
            })
        ));
    }

    #[test]
    fn assembler_truncated_input_never_panics_across_many_split_points() {
        let original = msg(12, 99, MessageTypeId::Audio, 5, vec![0x44; 400]);
        let mut writer = ChunkWriter::new();
        let bytes = writer.write(&original).unwrap();

        // Feed every possible byte-prefix of the stream to a fresh
        // assembler each time: none may panic, and any that do parse fully
        // must reproduce the original message exactly.
        for split in 0..=bytes.len() {
            let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
            let first = assembler.push(&bytes[..split]);
            let Ok(first_msgs) = first else {
                continue;
            };
            let second = assembler.push(&bytes[split..]).unwrap();
            let mut all = first_msgs;
            all.extend(second);
            assert_eq!(all, vec![original.clone()]);
        }
    }

    #[test]
    fn writer_default_chunk_size_matches_assembler_default() {
        assert_eq!(ChunkWriter::new().chunk_size, DEFAULT_CHUNK_SIZE);
        assert_eq!(
            ChunkAssembler::new(TEST_CHUNK_LIMITS).chunk_size,
            DEFAULT_CHUNK_SIZE
        );
    }

    #[test]
    fn assembler_type3_immediately_after_type0_uses_type0_timestamp_as_implied_delta() {
        // §3.1.2: a Type 3 chunk that starts a NEW message immediately after
        // a Type 0 (nothing intervening) has an implied `timestamp_delta`
        // equal to that Type 0's own absolute timestamp — NOT 0. Every other
        // existing test intervenes a Type 1/2 before the fmt3, so this is
        // the only test that reaches this resolution path directly (bites a
        // mutation of `timestamp_delta: timestamp` -> `timestamp_delta: 0`
        // in the Type 0 arm).
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let csid = 40;

        let mut input = Vec::new();
        write_serialized_ok(
            &mut input,
            &BasicHeader {
                fmt: Fmt::Type0,
                chunk_stream_id: ChunkStreamId::new(csid),
            },
        );
        write_serialized_ok(
            &mut input,
            &MessageHeader::Type0 {
                timestamp: Timestamp::from_millis(1000),
                message_length: 5,
                message_type_id: MessageTypeId::Audio,
                message_stream_id: MessageStreamId::new(2),
            },
        );
        input.extend_from_slice(&[1, 2, 3, 4, 5]);

        // Immediately (same csid, nothing between) a fmt3 chunk starting a
        // new message, inheriting message_length 5 from the Type 0 above.
        write_serialized_ok(
            &mut input,
            &BasicHeader {
                fmt: Fmt::Type3,
                chunk_stream_id: ChunkStreamId::new(csid),
            },
        );
        input.extend_from_slice(&[9, 9, 9, 9, 9]);

        let out = assembler.push(&input).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].timestamp.millis(), 1000);
        assert_eq!(
            out[1].timestamp.millis(),
            2000,
            "fmt3 immediately after fmt0 implies delta == the fmt0's own timestamp (1000), not 0: 1000 + 1000"
        );
    }

    fn push_chunk(
        assembler: &mut ChunkAssembler,
        csid: u32,
        fmt: Fmt,
        header: Option<MessageHeader>,
        extended: Option<u32>,
        payload: &[u8],
    ) -> Vec<Message> {
        let mut input = Vec::new();
        write_serialized_ok(
            &mut input,
            &BasicHeader {
                fmt,
                chunk_stream_id: ChunkStreamId::new(csid),
            },
        );
        if let Some(header) = header {
            write_serialized_ok(&mut input, &header);
        }
        if let Some(extended) = extended {
            input.extend_from_slice(&extended.to_be_bytes());
        }
        input.extend_from_slice(payload);
        assembler.push(&input).unwrap()
    }

    fn type1(delta: u32, len: u32) -> MessageHeader {
        MessageHeader::Type1 {
            timestamp_delta: Duration::from_millis(u64::from(delta)),
            message_length: len,
            message_type_id: MessageTypeId::Audio,
        }
    }

    fn type0(timestamp: u32, len: u32) -> MessageHeader {
        MessageHeader::Type0 {
            timestamp: Timestamp::from_millis(timestamp),
            message_length: len,
            message_type_id: MessageTypeId::Audio,
            message_stream_id: MessageStreamId::new(1),
        }
    }

    #[test]
    fn a_type_1_delta_across_the_32_bit_wrap_wraps_the_timestamp() {
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let first = push_chunk(
            &mut assembler,
            4,
            Fmt::Type0,
            Some(type0(0xFFFF_FF00, 2)),
            None,
            &[1, 2],
        );
        assert_eq!(first[0].timestamp.millis(), 0xFFFF_FF00);
        let second = push_chunk(
            &mut assembler,
            4,
            Fmt::Type1,
            Some(type1(0x200, 2)),
            None,
            &[3, 4],
        );
        assert_eq!(second[0].timestamp.millis(), 0x100);
    }

    #[test]
    fn a_type_2_extended_delta_across_the_32_bit_wrap_wraps_the_timestamp() {
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        push_chunk(
            &mut assembler,
            4,
            Fmt::Type0,
            Some(type0(0xFFFF_FFF0, 2)),
            None,
            &[1, 2],
        );
        let out = push_chunk(
            &mut assembler,
            4,
            Fmt::Type2,
            Some(MessageHeader::Type2 {
                timestamp_delta: Duration::from_millis(0x0100_0000),
            }),
            None,
            &[3, 4],
        );
        assert_eq!(out[0].timestamp.millis(), 0x00FF_FFF0);
    }

    #[test]
    fn a_type_3_new_message_after_a_type_0_at_or_above_2_pow_31_wraps() {
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let start = 0x9000_0000;
        push_chunk(
            &mut assembler,
            4,
            Fmt::Type0,
            Some(type0(start, 2)),
            None,
            &[1, 2],
        );
        let out = push_chunk(&mut assembler, 4, Fmt::Type3, None, Some(start), &[3, 4]);
        assert_eq!(out[0].timestamp.millis(), 0x2000_0000);
    }

    #[test]
    fn a_session_driven_across_2_pow_32_ms_keeps_one_continuous_timeline() {
        use broadcast_common::modular::Unwrapper;

        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let mut timeline = Unwrapper::new(crate::ids::TIMESTAMP_SPACE);
        let step = 0x0100_0000_u32;
        let start = u32::MAX - 3 * step;
        let mut positions = Vec::new();
        let mut observe = |messages: Vec<Message>| {
            for message in messages {
                positions.push(timeline.unwrap(u64::from(message.timestamp.millis())));
            }
        };
        observe(push_chunk(
            &mut assembler,
            4,
            Fmt::Type0,
            Some(type0(start, 2)),
            None,
            &[0, 0],
        ));
        observe(push_chunk(
            &mut assembler,
            4,
            Fmt::Type1,
            Some(type1(step, 2)),
            None,
            &[0, 0],
        ));
        for _ in 0..3 {
            observe(push_chunk(
                &mut assembler,
                4,
                Fmt::Type3,
                None,
                Some(step),
                &[0, 0],
            ));
        }
        for _ in 0..3 {
            observe(push_chunk(
                &mut assembler,
                4,
                Fmt::Type2,
                Some(MessageHeader::Type2 {
                    timestamp_delta: Duration::from_millis(u64::from(step)),
                }),
                None,
                &[0, 0],
            ));
        }
        assert_eq!(positions.len(), 8);
        for pair in positions.windows(2) {
            assert_eq!(pair[1] - pair[0], i128::from(step));
        }
        assert!(positions[7] > i128::from(u32::MAX));
    }

    const RETENTION_LIMITS: ChunkLimits = ChunkLimits {
        max_chunk_size: MAX_CHUNK_SIZE,
        max_message_len: 64 * 1024,
        max_csids: 32,
        max_in_progress_bytes: 64 * 1024 * 32,
    };

    #[test]
    fn aborted_interrupted_and_discarded_messages_give_their_allocation_back() {
        let mut writer = ChunkWriter::new();
        let mut assembler = ChunkAssembler::new(RETENTION_LIMITS);
        let big = (64 * 1024) as usize;
        for csid in 3..3 + 32u32 {
            let message = msg(csid, 1, MessageTypeId::Video, 1, vec![0xAB; big]);
            let bytes = writer.write(&message).unwrap();
            let whole_chunks_but_one = TYPE0_LEN + 1 + 128 + (big / 128 - 2) * 129;
            let held = assembler.push(&bytes[..whole_chunks_but_one]).unwrap();
            assert!(held.is_empty());
            match csid % 3 {
                0 => assembler.abort(ChunkStreamId::new(csid)),
                1 => {
                    let fresh = msg(csid, 2, MessageTypeId::Audio, 1, vec![1; 4]);
                    let fresh_bytes = writer.write(&fresh).unwrap();
                    assert_eq!(assembler.push(&fresh_bytes).unwrap().len(), 1);
                }
                _ => {
                    let over = msg(csid, 3, MessageTypeId::Video, 1, vec![0; big + 128]);
                    let over_bytes = writer.write(&over).unwrap();
                    assert!(assembler.push(&over_bytes).unwrap().is_empty());
                }
            }
        }
        assert_eq!(assembler.in_progress_bytes, 0);
        assert!(
            assembler.retained_payload_bytes() < big,
            "{} bytes still held after every message was dropped",
            assembler.retained_payload_bytes()
        );
    }

    #[test]
    fn an_over_limit_message_in_one_huge_chunk_is_dropped_as_it_arrives() {
        let limits = ChunkLimits {
            max_chunk_size: MAX_CHUNK_SIZE,
            max_message_len: 50,
            max_csids: 8,
            max_in_progress_bytes: 100,
        };
        let chunk = ChunkSize::new(1 << 20).unwrap();
        let mut writer = ChunkWriter::new();
        writer.set_chunk_size(chunk);
        let mut assembler = ChunkAssembler::new(limits).with_chunk_size(chunk);
        let over = msg(4, 1, MessageTypeId::Video, 1, vec![0x55; 10_000]);
        let after = msg(4, 2, MessageTypeId::Audio, 1, vec![0x66; 5]);
        let mut wire = writer.write(&over).unwrap();
        wire.extend_from_slice(&writer.write(&after).unwrap());

        let mut delivered = Vec::new();
        for piece in wire.chunks(64) {
            assembler.feed(piece);
            while let Some(message) = assembler.next_message().unwrap() {
                delivered.push(message);
            }
            assert!(
                assembler.pending.len() <= 64 + 16,
                "{}",
                assembler.pending.len()
            );
        }
        assert_eq!(delivered, vec![after]);
        assert_eq!(assembler.take_damage().len(), 1);
    }

    #[test]
    fn a_caller_limit_of_usize_max_does_not_overflow_the_receive_backstop() {
        let mut assembler =
            ChunkAssembler::new(TEST_CHUNK_LIMITS).with_max_in_progress_bytes(usize::MAX);
        assembler.feed(&[0u8; 16]);
        assert!(assembler.next_message().is_ok());
    }

    #[test]
    fn assembler_type2_on_unseen_csid_is_malformed() {
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let mut input = Vec::new();
        write_serialized_ok(
            &mut input,
            &BasicHeader {
                fmt: Fmt::Type2,
                chunk_stream_id: ChunkStreamId::new(9),
            },
        );
        write_serialized_ok(
            &mut input,
            &MessageHeader::Type2 {
                timestamp_delta: Duration::from_millis(5),
            },
        );
        assert!(matches!(
            assembler.push(&input),
            Err(RtmpError::ChunkStreamState {
                chunk_stream_id: 9,
                ..
            })
        ));
    }

    /// A peer that announces a chunk size below 128 (wire-legal — §5.4.1
    /// only recommends `SHOULD >= 128` for a *sender* choosing what to
    /// announce, the hard floor is `MUST >= 1`) must be parsed at exactly
    /// that size: this crate does not get to unilaterally decide the peer
    /// under-chunked and reinterpret its bytes at a larger boundary,
    /// because the peer already framed every subsequent chunk at the size
    /// it announced. Regression for a prior version of this fix that
    /// clamped an incoming announcement up to a 128-byte floor, which would
    /// have misparsed exactly this stream.
    #[test]
    fn assembler_honours_a_peer_announced_chunk_size_below_128() {
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        assembler.set_chunk_size(ChunkSize::new(64).expect("a valid chunk size"));
        assert_eq!(
            assembler.chunk_size,
            ChunkSize::new(64).expect("a valid chunk size"),
            "the announced size must not be clamped up"
        );

        let payload: Vec<u8> = (0u32..150).map(|i| (i % 251) as u8).collect();
        let mut input = Vec::new();
        write_serialized_ok(
            &mut input,
            &BasicHeader {
                fmt: Fmt::Type0,
                chunk_stream_id: ChunkStreamId::new(9),
            },
        );
        write_serialized_ok(
            &mut input,
            &MessageHeader::Type0 {
                timestamp: Timestamp::from_millis(0),
                message_length: payload.len() as u32,
                message_type_id: MessageTypeId::Audio,
                message_stream_id: MessageStreamId::new(0),
            },
        );
        input.extend_from_slice(&payload[0..64]);
        write_serialized_ok(
            &mut input,
            &BasicHeader {
                fmt: Fmt::Type3,
                chunk_stream_id: ChunkStreamId::new(9),
            },
        );
        input.extend_from_slice(&payload[64..128]);
        write_serialized_ok(
            &mut input,
            &BasicHeader {
                fmt: Fmt::Type3,
                chunk_stream_id: ChunkStreamId::new(9),
            },
        );
        input.extend_from_slice(&payload[128..]);

        let out = assembler.push(&input).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].payload, payload);
    }

    #[test]
    fn assembler_set_chunk_size_zero_is_floored_to_one() {
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        assert!(ChunkSize::new(0).is_err(), "a chunk size of 0 is rejected");
        assembler.set_chunk_size(ChunkSize::MIN);

        // A message chunked consistently with the floored size (1 payload
        // byte per physical chunk) still assembles correctly — the floor
        // makes progress possible rather than wedging on every push.
        let csid = 41;
        let mut input = Vec::new();
        write_serialized_ok(
            &mut input,
            &BasicHeader {
                fmt: Fmt::Type0,
                chunk_stream_id: ChunkStreamId::new(csid),
            },
        );
        write_serialized_ok(
            &mut input,
            &MessageHeader::Type0 {
                timestamp: Timestamp::from_millis(1),
                message_length: 3,
                message_type_id: MessageTypeId::Audio,
                message_stream_id: MessageStreamId::new(0),
            },
        );
        input.push(0xAA);
        write_serialized_ok(
            &mut input,
            &BasicHeader {
                fmt: Fmt::Type3,
                chunk_stream_id: ChunkStreamId::new(csid),
            },
        );
        input.push(0xBB);
        write_serialized_ok(
            &mut input,
            &BasicHeader {
                fmt: Fmt::Type3,
                chunk_stream_id: ChunkStreamId::new(csid),
            },
        );
        input.push(0xCC);

        let out = assembler.push(&input).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].payload, vec![0xAA, 0xBB, 0xCC]);
    }

    // ── Remote-DoS caps (excessive-allocation guard) ────────────────────

    /// A complete, well-formed one-chunk message on `csid`: a Type 0 header
    /// declaring `message_length == payload.len()`, immediately followed by
    /// `payload` (so it fits in the default 128-byte chunk size and
    /// completes in a single chunk).
    fn single_chunk(csid: u32, payload: &[u8]) -> Vec<u8> {
        let mut input = Vec::new();
        write_serialized_ok(
            &mut input,
            &BasicHeader {
                fmt: Fmt::Type0,
                chunk_stream_id: ChunkStreamId::new(csid),
            },
        );
        write_serialized_ok(
            &mut input,
            &MessageHeader::Type0 {
                timestamp: Timestamp::from_millis(0),
                message_length: payload.len() as u32,
                message_type_id: MessageTypeId::Video,
                message_stream_id: MessageStreamId::new(1),
            },
        );
        input.extend_from_slice(payload);
        input
    }

    #[test]
    fn oversized_message_length_header_is_rejected_without_allocating() {
        // Mutation check: a Type 0 header claims a ~16 MiB message_length
        // (the max a 24-bit field can encode) but only ever supplies a
        // single default-chunk-size (128-byte) slice of payload after it —
        // exactly the shape of the excessive-allocation DoS (the peer never
        // has to send anywhere near the claimed length). The message is
        // consumed without being buffered: no reservation is taken (so no
        // `message_length`-sized allocation can happen), it is reported once,
        // and a later complete message on another chunk stream still frames.
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let mut input = Vec::new();
        write_serialized_ok(
            &mut input,
            &BasicHeader {
                fmt: Fmt::Type0,
                chunk_stream_id: ChunkStreamId::new(9),
            },
        );
        write_serialized_ok(
            &mut input,
            &MessageHeader::Type0 {
                timestamp: Timestamp::from_millis(0),
                message_length: 0x00FF_FFFF, // ~16 MiB: the largest 24-bit value.
                message_type_id: MessageTypeId::Video,
                message_stream_id: MessageStreamId::new(1),
            },
        );
        input.extend(core::iter::repeat_n(0u8, DEFAULT_CHUNK_SIZE_VALUE as usize));

        let out = assembler
            .push(&input)
            .expect("an over-length message is skipped, not fatal");
        assert!(out.is_empty(), "a skipped message is never delivered");
        assert_eq!(
            assembler.in_progress_bytes, 0,
            "a skipped message reserves no budget, so it can allocate nothing"
        );
        assert_eq!(assembler.pending_len(), 0, "its bytes are consumed");
        let reports = assembler.take_damage();
        assert_eq!(reports.len(), 1, "the skipped message is reported");
        assert_eq!(
            reports[0].kind(),
            broadcast_core::damage::DamageKind::LimitReached
        );

        // The chunk stream is still framed: a complete message on another
        // csid still parses.
        let out = assembler
            .push(&single_chunk(BASIC_HEADER_1BYTE_MIN_CSID, &[0x5Au8; 4]))
            .expect("framing survives a skipped message");
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn message_length_at_the_cap_is_accepted() {
        // Boundary check: exactly MAX_MESSAGE_LEN must still be accepted
        // (only values strictly above the cap are rejected).
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let mut input = Vec::new();
        write_serialized_ok(
            &mut input,
            &BasicHeader {
                fmt: Fmt::Type0,
                chunk_stream_id: ChunkStreamId::new(9),
            },
        );
        write_serialized_ok(
            &mut input,
            &MessageHeader::Type0 {
                timestamp: Timestamp::from_millis(0),
                message_length: MAX_MESSAGE_LEN,
                message_type_id: MessageTypeId::Video,
                message_stream_id: MessageStreamId::new(1),
            },
        );
        input.extend(core::iter::repeat_n(0u8, DEFAULT_CHUNK_SIZE_VALUE as usize));

        // Not yet complete (only one chunk of a much larger message has
        // arrived) but must not be rejected outright.
        assert!(assembler.push(&input).is_ok());
    }

    #[test]
    fn csid_flood_beyond_max_csids_is_rejected() {
        // Mutation check: fill the bound with MAX_CSIDS distinct,
        // well-formed chunk streams first (none of these may error — the
        // cap must not reject legitimate, moderate csid usage), then assert
        // that one more previously-unseen csid is rejected rather than
        // silently growing the per-csid state map without bound. Without
        // the MAX_CSIDS cap this last `push` would also return `Ok(_)`,
        // failing this test's `Err` assertion.
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        for i in 0..MAX_CSIDS {
            let csid = BASIC_HEADER_1BYTE_MIN_CSID + i as u32;
            let out = assembler
                .push(&single_chunk(csid, &[0xAB]))
                .unwrap_or_else(|e| panic!("csid {csid} (#{i}, within the bound) rejected: {e}"));
            assert_eq!(out.len(), 1);
        }

        let flood_csid = BASIC_HEADER_1BYTE_MIN_CSID + MAX_CSIDS as u32;
        let err = assembler
            .push(&single_chunk(flood_csid, &[0xCD]))
            .expect_err("a new csid beyond MAX_CSIDS must be rejected, not silently accepted");
        assert!(matches!(
            err,
            RtmpError::TooManyChunkStreams { max } if max == MAX_CSIDS
        ));
    }

    #[test]
    fn csid_flood_cap_does_not_count_repeats_of_the_same_csid() {
        // A single csid reused for many messages must never itself trip the
        // MAX_CSIDS cap (the bound is on distinct concurrent csids, not on
        // total message count).
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        for i in 0..(MAX_CSIDS * 4) {
            let out = assembler
                .push(&single_chunk(BASIC_HEADER_1BYTE_MIN_CSID, &[i as u8]))
                .expect("repeated use of a single already-known csid must never be rejected");
            assert_eq!(out.len(), 1);
        }
    }

    /// A peer that announces a size above the caller's ceiling is refused, never adopted at a
    /// smaller size: parsing at any size but the announced one mis-frames the rest of the stream.
    #[test]
    fn a_chunk_size_above_the_callers_ceiling_is_rejected_not_clamped() {
        let limits = ChunkLimits {
            max_chunk_size: 4096,
            ..TEST_CHUNK_LIMITS
        };
        let mut assembler = ChunkAssembler::new(limits);
        let above = crate::message::ChunkSize::try_new(4097).expect("a legal wire size");
        assert!(matches!(
            assembler.adopt_peer_chunk_size(above),
            Err(RtmpError::ChunkSizeOutOfRange { value: 4097 })
        ));
        assert_eq!(assembler.chunk_size.value(), DEFAULT_CHUNK_SIZE_VALUE);
        let at = crate::message::ChunkSize::try_new(4096).expect("a legal wire size");
        assembler
            .adopt_peer_chunk_size(at)
            .expect("the ceiling itself is accepted");
        assert_eq!(assembler.chunk_size.value(), 4096);
    }

    /// #1108/RTMP-W1: a fresh message opened on `csid` declaring
    /// `declared_len` (> one chunk) payload bytes, with exactly its first
    /// full chunk delivered so it commits and stays in progress. The full
    /// declared length is reserved against the aggregate budget when the
    /// header validates.
    fn open_partial_chunk(csid: u32, declared_len: u32) -> Vec<u8> {
        let sent_len = DEFAULT_CHUNK_SIZE_VALUE as usize;
        assert!(sent_len < declared_len as usize);
        let mut input = Vec::new();
        write_serialized_ok(
            &mut input,
            &BasicHeader {
                fmt: Fmt::Type0,
                chunk_stream_id: ChunkStreamId::new(csid),
            },
        );
        write_serialized_ok(
            &mut input,
            &MessageHeader::Type0 {
                timestamp: Timestamp::from_millis(0),
                message_length: declared_len,
                message_type_id: MessageTypeId::Video,
                message_stream_id: MessageStreamId::new(1),
            },
        );
        input.extend_from_slice(&vec![0x5Au8; sent_len]);
        input
    }

    #[test]
    fn aggregate_in_progress_bytes_across_csids_is_capped() {
        // Mutation check: MAX_MESSAGE_LEN bounds ONE message and MAX_CSIDS
        // bounds HOW MANY csids, but neither bounds the *product* — the
        // hoarder does not even have to send the bytes; N csids each with
        // a 24 KiB declaration cost one header each. Without the aggregate
        // budget every push below returns Ok and the assembler accepts
        // (MAX_MESSAGE_LEN x MAX_CSIDS) = 512 MiB of declarations per
        // connection.
        const BUDGET: usize = 64 * 1024;
        const DECL: u32 = 24 * 1024;
        let mut assembler =
            ChunkAssembler::new(TEST_CHUNK_LIMITS).with_max_in_progress_bytes(BUDGET);
        // First prove the normal-traffic path: complete messages cycling
        // every legal csid must never trip the budget (reservations are
        // released on delivery), and the csid space really is reachable.
        for i in 0..MAX_CSIDS as u32 {
            let out = assembler
                .push(&single_chunk(
                    BASIC_HEADER_1BYTE_MIN_CSID + i,
                    &[0x5Au8; 100],
                ))
                .expect("complete messages must never trip the budget");
            assert_eq!(out.len(), 1);
            assert_eq!(assembler.in_progress_bytes, 0);
        }
        // Now the hoarding shape: one permanently-partial 24 KiB
        // declaration per csid, each costing the hoarder only a 16-byte
        // payload fragment. 64 KiB / 24 KiB = 2 fit, so the budget must
        // trip on the third push.
        let mut hoarded = 0;
        let mut skipped = 0;
        for i in 0..MAX_CSIDS as u32 {
            let csid = BASIC_HEADER_1BYTE_MIN_CSID + i;
            let msgs = assembler
                .push(&open_partial_chunk(csid, DECL))
                .expect("an over-budget declaration is skipped, not fatal");
            assert!(msgs.is_empty(), "a partial message must not complete");
            if assembler.take_damage().is_empty() {
                assert_eq!(
                    assembler.in_progress_bytes,
                    (hoarded + 1) * DECL as usize,
                    "each accepted declaration must reserve its full length"
                );
                hoarded += 1;
            } else {
                skipped += 1;
            }
        }
        // 64 KiB / 24 KiB = 2 partials fit: every later declaration is
        // consumed without being buffered, so nothing accumulates and the
        // connection still frames — long before the MAX_CSIDS cap could
        // stop the flood (far below the 64-csid ceiling).
        assert_eq!(
            hoarded, 2,
            "the budget must be what bounds the flood, not the csid cap"
        );
        assert_eq!(
            skipped,
            MAX_CSIDS - hoarded,
            "every declaration past the budget is reported"
        );
        assert!(
            assembler.in_progress_bytes <= BUDGET,
            "held bytes must never exceed the budget"
        );
    }

    #[test]
    fn aggregate_in_progress_budget_trips_mid_message_and_recovers_on_completion() {
        const DECL: u32 = 200;
        let mut assembler =
            ChunkAssembler::new(TEST_CHUNK_LIMITS).with_max_in_progress_bytes(DECL as usize);
        assert!(
            assembler
                .push(&open_partial_chunk(3, DECL))
                .unwrap()
                .is_empty()
        );
        assert_eq!(assembler.in_progress_bytes, DECL as usize);
        // A second declaration would need 2x DECL: it is consumed without
        // being held and reported, leaving the first message's reservation
        // and the connection intact.
        assembler
            .push(&open_partial_chunk(4, DECL))
            .expect("an over-budget declaration is skipped, not fatal");
        assert_eq!(assembler.in_progress_bytes, DECL as usize);
        let reports = assembler.take_damage();
        assert_eq!(reports.len(), 1, "the skipped message is reported");
        assert_eq!(
            reports[0].kind(),
            broadcast_core::damage::DamageKind::LimitReached
        );
        // Completing the first message still releases its reservation.
        let mut assembler =
            ChunkAssembler::new(TEST_CHUNK_LIMITS).with_max_in_progress_bytes(DECL as usize);
        assembler.push(&open_partial_chunk(3, DECL)).unwrap();
        let mut tail = Vec::new();
        write_serialized_ok(
            &mut tail,
            &BasicHeader {
                fmt: Fmt::Type3,
                chunk_stream_id: ChunkStreamId::new(3),
            },
        );
        tail.extend_from_slice(&vec![
            0x11u8;
            DECL as usize - DEFAULT_CHUNK_SIZE_VALUE as usize
        ]);
        let out = assembler.push(&tail).unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].payload.len(), DECL as usize);
        assert_eq!(assembler.in_progress_bytes, 0);
        assembler
            .push(&open_partial_chunk(5, DECL))
            .expect("freed budget must be reusable");
        assert_eq!(assembler.in_progress_bytes, DECL as usize);
    }

    #[test]
    fn aggregate_in_progress_budget_unchanged_by_completed_messages() {
        // Many complete messages through a tight budget must never trip
        // the cap (payload leaves the budget the moment it is delivered),
        // proving the cap bounds *stuck* bytes, not throughput.
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS).with_max_in_progress_bytes(16);
        for i in 0..50u32 {
            let out = assembler
                .push(&single_chunk(BASIC_HEADER_1BYTE_MIN_CSID, &[i as u8; 15]))
                .expect("completed messages must not count toward the budget");
            assert_eq!(out.len(), 1);
        }
        assert_eq!(assembler.in_progress_bytes, 0);
    }

    /// r08-RTMP-C1 regression: reassembling a large message split into many
    /// small physical chunks (here, chunk size 1 — the wire's own hard
    /// floor, `MUST >= 1`, and the shape the original finding used) must do
    /// O(`message_length`) total payload-copying work, not
    /// O(`message_length`^2 / `chunk_size`). Measured directly via the
    /// `#[cfg(test)]` byte-copy hook rather than a wall-clock bound (a
    /// wall-clock bound is inherently flaky under load; this one instead
    /// asserts the exact quantity the fix changes).
    ///
    /// Pre-fix, at `MAX_MESSAGE_LEN` (8 MiB) split into 1-byte chunks
    /// (~8.4 million of them), the old "clone the whole accumulated payload
    /// on every continuation chunk" code would have copied on the order of
    /// `sum(1, 2, ..., 8 MiB) ~= 8MiB^2 / 2` bytes — many terabytes, not
    /// safely runnable here (would allocate far beyond a reasonable test
    /// budget). A *smaller*-scale version of this same shape was run
    /// directly against the pre-fix code (64 KiB / 256 KiB at chunk size 1)
    /// and confirmed the quadratic blowup (wall-clock time scaled ~11x for
    /// a 4x size increase) before this fix landed; see brief/PR notes.
    #[test]
    fn reassembling_an_8mib_message_at_chunk_size_one_is_linear_not_quadratic() {
        let payload: Vec<u8> = (0..MAX_MESSAGE_LEN).map(|i| (i % 251) as u8).collect();
        let original = msg(10, 0, MessageTypeId::Video, 1, payload.clone());

        let mut writer = ChunkWriter::new();
        writer.set_chunk_size(ChunkSize::MIN);
        let bytes = writer.write(&original).unwrap();

        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS).with_chunk_size(ChunkSize::MIN);

        reset_payload_bytes_copied_for_test();
        let out = assembler.push(&bytes).unwrap();
        let copied = payload_bytes_copied_for_test();

        assert_eq!(out.len(), 1);
        assert_eq!(out[0].payload, payload);

        // Generous (4x message length) but already far below what the old
        // quadratic code would have copied (~4 million x message length at
        // this size/chunk_size) — this bound is only reachable by O(n)
        // reassembly.
        assert!(
            copied <= payload.len() * 4,
            "copied {copied} bytes reassembling a {}-byte message at chunk \
             size 1 — quadratic behaviour crept back in",
            payload.len()
        );
    }
}

#[cfg(test)]
mod typed_id_tests {
    use super::*;
    use crate::ids::{MessageStreamId, Timestamp};

    /// A SetBufferLength buffer span and a message timestamp are typed
    /// values that reach the wire as whole milliseconds, and a chunk stream
    /// id is a `ChunkStreamId` everywhere it is carried.
    #[test]
    fn typed_spans_are_carried_as_whole_milliseconds() {
        let msg = Message {
            chunk_stream_id: ChunkStreamId::new(4),
            timestamp: Timestamp::try_new(Duration::from_millis(1234)).expect("in range"),
            message_type_id: MessageTypeId::Audio,
            message_stream_id: MessageStreamId::new(7),
            payload: vec![0x01, 0x02],
        };
        let bytes = ChunkWriter::new().write(&msg).expect("write");
        let parsed = ChunkAssembler::new(TEST_CHUNK_LIMITS)
            .push(&bytes)
            .expect("parse");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].timestamp, msg.timestamp);
        assert_eq!(parsed[0].timestamp.millis(), 1234);
        assert_eq!(parsed[0].chunk_stream_id, ChunkStreamId::new(4));
        assert_eq!(parsed[0].message_stream_id.get(), 7);
    }

    #[test]
    fn a_timestamp_past_the_wire_width_is_refused_before_serializing() {
        assert!(Timestamp::try_new(Duration::from_millis(u64::from(u32::MAX) + 1)).is_err());
    }
}

#[cfg(test)]
mod invalid_csid_tests {
    use super::*;

    fn msg(csid: u32) -> Message {
        Message {
            chunk_stream_id: ChunkStreamId::new(csid),
            timestamp: Timestamp::from_millis(0),
            message_type_id: MessageTypeId::CommandAmf0,
            message_stream_id: MessageStreamId::new(1),
            payload: vec![1, 2, 3],
        }
    }

    #[test]
    fn write_rejects_out_of_range_chunk_stream_id_without_panicking() {
        let mut w = ChunkWriter::new();
        for bad in [0u32, 1, 65600, u32::MAX] {
            match w.write(&msg(bad)) {
                Err(RtmpError::InvalidChunkStreamId { chunk_stream_id }) => {
                    assert_eq!(chunk_stream_id, bad);
                }
                other => panic!("csid {bad}: expected InvalidChunkStreamId, got {other:?}"),
            }
        }
        for ok in [2u32, 63, 64, 319, 320, 65599] {
            assert!(w.write(&msg(ok)).is_ok(), "csid {ok} must be accepted");
        }
    }

    /// csid 320 needs the three-byte basic header form; the assembler derives
    /// the header length from the wire marker.
    #[test]
    fn csid_320_three_byte_basic_header_reassembles() {
        let mut writer = ChunkWriter::new();
        let original = Message {
            chunk_stream_id: ChunkStreamId::new(320),
            timestamp: Timestamp::from_millis(5),
            message_type_id: MessageTypeId::Video,
            message_stream_id: MessageStreamId::new(1),
            payload: vec![0xAB; 300],
        };
        let bytes = writer.write(&original).unwrap();
        let rel = 320 - BASIC_HEADER_CSID_OFFSET;
        assert_eq!(bytes[0], BASIC_HEADER_3BYTE_MARKER);
        assert_eq!(bytes[1], rel as u8);
        assert_eq!(bytes[2], (rel >> 8) as u8);

        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let out = assembler.push(&bytes).unwrap();
        assert_eq!(out, vec![original]);
    }

    /// Type 1/2 headers that used the Extended Timestamp must make their
    /// Type 3 continuation consume it too, or every later byte mis-frames.
    #[test]
    fn type1_type2_and_type3_extended_timestamp_chunks_reassemble() {
        const EXT: u32 = 0x0100_0000;

        let mut a = Vec::new();
        a.push(0x04);
        a.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0x00, 0x00, 200, 9, 1, 0, 0, 0]);
        a.extend_from_slice(&EXT.to_be_bytes());
        a.extend_from_slice(&[0xAAu8; 128]);
        a.push(0xC4);
        a.extend_from_slice(&EXT.to_be_bytes());
        a.extend_from_slice(&[0xABu8; 72]);

        let mut b = Vec::new();
        b.push(0x44);
        b.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0x00, 0x00, 200, 8]);
        b.extend_from_slice(&EXT.to_be_bytes());
        b.extend_from_slice(&[0xB0u8; 128]);
        b.push(0xC4);
        b.extend_from_slice(&EXT.to_be_bytes());
        b.extend_from_slice(&[0xB1u8; 72]);

        let mut c = Vec::new();
        c.push(0x84);
        c.extend_from_slice(&[0xFF, 0xFF, 0xFF]);
        c.extend_from_slice(&EXT.to_be_bytes());
        c.extend_from_slice(&[0xC0u8; 128]);
        c.push(0xC4);
        c.extend_from_slice(&EXT.to_be_bytes());
        c.extend_from_slice(&[0xC1u8; 72]);

        let mut wire = Vec::new();
        wire.extend_from_slice(&a);
        wire.extend_from_slice(&b);
        wire.extend_from_slice(&c);

        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let out = assembler.push(&wire).unwrap();
        assert_eq!(out.len(), 3);
        assert_eq!(out[0].chunk_stream_id, ChunkStreamId::new(4));
        assert_eq!(out[0].timestamp.millis(), 0x0100_0000);
        assert_eq!(out[0].message_type_id, MessageTypeId::Video);
        assert_eq!(out[0].message_stream_id, MessageStreamId::new(1));
        assert_eq!(&out[0].payload[..128], &vec![0xAAu8; 128][..]);
        assert_eq!(&out[0].payload[128..], &vec![0xABu8; 72][..]);

        assert_eq!(out[1].timestamp.millis(), 0x0200_0000);
        assert_eq!(out[1].message_type_id, MessageTypeId::Audio);
        assert_eq!(out[1].payload.len(), 200);
        assert_eq!(&out[1].payload[128..], &vec![0xB1u8; 72][..]);

        assert_eq!(out[2].timestamp.millis(), 0x0300_0000);
        assert_eq!(out[2].message_type_id, MessageTypeId::Audio);
        assert_eq!(out[2].message_stream_id, MessageStreamId::new(1));
        assert_eq!(&out[2].payload[128..], &vec![0xC1u8; 72][..]);

        // The writer's Type 0 + Type 3 framing for the first message is
        // byte-for-byte the hand-written chunk stream above.
        let mut writer = ChunkWriter::new();
        assert_eq!(writer.write(&out[0]).unwrap(), a);
    }

    #[test]
    fn message_header_serialized_len_counts_the_extended_timestamp() {
        let type0_ext = MessageHeader::Type0 {
            timestamp: Timestamp::from_millis(EXTENDED_TIMESTAMP_MARKER),
            message_length: 1,
            message_type_id: MessageTypeId::Video,
            message_stream_id: MessageStreamId::new(1),
        };
        assert_eq!(type0_ext.serialized_len(), 15);
        let type0 = MessageHeader::Type0 {
            timestamp: Timestamp::from_millis(EXTENDED_TIMESTAMP_MARKER - 1),
            message_length: 1,
            message_type_id: MessageTypeId::Video,
            message_stream_id: MessageStreamId::new(1),
        };
        assert_eq!(type0.serialized_len(), 11);

        let type1_ext = MessageHeader::Type1 {
            timestamp_delta: Duration::from_millis(u64::from(EXTENDED_TIMESTAMP_MARKER)),
            message_length: 1,
            message_type_id: MessageTypeId::Audio,
        };
        assert_eq!(type1_ext.serialized_len(), 11);
        let type1 = MessageHeader::Type1 {
            timestamp_delta: Duration::from_millis(u64::from(EXTENDED_TIMESTAMP_MARKER - 1)),
            message_length: 1,
            message_type_id: MessageTypeId::Audio,
        };
        assert_eq!(type1.serialized_len(), 7);

        let type2_ext = MessageHeader::Type2 {
            timestamp_delta: Duration::from_millis(u64::from(EXTENDED_TIMESTAMP_MARKER)),
        };
        assert_eq!(type2_ext.serialized_len(), 7);
        let type2 = MessageHeader::Type2 {
            timestamp_delta: Duration::from_millis(u64::from(EXTENDED_TIMESTAMP_MARKER - 1)),
        };
        assert_eq!(type2.serialized_len(), 3);

        let mut buf = [0u8; 11];
        assert_eq!(type1_ext.serialize_into(&mut buf).unwrap(), 11);
        let mut buf = [0u8; 7];
        assert_eq!(type2_ext.serialize_into(&mut buf).unwrap(), 7);
    }

    /// A Type 1/2 header whose delta passes the top of the 32-bit timestamp
    /// wraps to the sum modulo 2^32.
    #[test]
    fn a_type1_or_type2_delta_past_the_top_wraps_to_the_sum_modulo_2_pow_32() {
        const MAX_MS: u32 = u32::MAX;
        let type0 = |length: u32| {
            let mut bytes = Vec::new();
            bytes.push(0x04);
            bytes.extend_from_slice(&[0xFF, 0xFF, 0xFF]);
            bytes.extend_from_slice(&[0, 0, length as u8]);
            bytes.push(9);
            bytes.extend_from_slice(&1u32.to_le_bytes());
            bytes.extend_from_slice(&MAX_MS.to_be_bytes());
            bytes
        };
        let mut base = type0(1);
        base.push(0x00); // one payload byte completes the message

        let mut type1 = base.clone();
        type1.push(0x44);
        type1.extend_from_slice(&[0x00, 0x00, 0x02, 0x00, 0x00, 0x01, 0x09, 0x00]);
        let out = ChunkAssembler::new(TEST_CHUNK_LIMITS).push(&type1).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].timestamp.millis(), 1);

        let mut type2 = base;
        type2.push(0x84);
        type2.extend_from_slice(&[0x00, 0x00, 0x02, 0x00]);
        let out = ChunkAssembler::new(TEST_CHUNK_LIMITS).push(&type2).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].timestamp.millis(), 1);
    }

    /// A Type 3 chunk that starts a new message re-applies the inherited
    /// delta; the sum wraps modulo 2^32.
    #[test]
    fn type3_new_message_timestamp_past_the_top_wraps_to_the_sum_modulo_2_pow_32() {
        const MAX_MS: u32 = u32::MAX;
        let mut wire = Vec::new();
        wire.push(0x04);
        wire.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x01, 0x09, 1, 0, 0, 0]);
        wire.extend_from_slice(&MAX_MS.to_be_bytes());
        wire.push(0x00); // completes the one-byte message
        wire.push(0xC4);
        wire.extend_from_slice(&MAX_MS.to_be_bytes()); // inherited extended field
        wire.push(0x00);
        let out = ChunkAssembler::new(TEST_CHUNK_LIMITS).push(&wire).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].timestamp.millis(), u32::MAX - 1);
    }

    /// The receive-buffer backstop trips one byte past twice the
    /// in-progress budget.
    #[test]
    fn receive_buffer_backstop_is_twice_the_in_progress_budget() {
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS).with_max_in_progress_bytes(8);
        assembler.feed(&[0u8; 16]);
        assert!(assembler.next_message().is_ok());

        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS).with_max_in_progress_bytes(8);
        assembler.feed(&[0u8; 17]);
        match assembler.next_message() {
            Err(RtmpError::InputBudgetExceeded { max }) => assert_eq!(max, 16),
            other => panic!("expected InputBudgetExceeded, got {other:?}"),
        }
    }

    #[test]
    fn compact_drops_only_the_consumed_prefix() {
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        assembler.pending.extend_from_slice(b"abcdef");
        assembler.cursor = 4;
        assembler.compact();
        assert_eq!(assembler.pending.as_slice(), b"ef");
        assert_eq!(assembler.cursor, 0);
    }

    #[test]
    fn swap_pending_returns_only_the_unconsumed_bytes() {
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        assembler.pending.extend_from_slice(b"abcde");
        assembler.cursor = 2;
        let restored = assembler.swap_pending(b"xyz");
        assert_eq!(restored.as_slice(), b"cde");
        assert_eq!(assembler.pending.as_slice(), b"xyz");
        assert_eq!(assembler.cursor, 0);
    }

    #[test]
    fn pending_len_counts_the_unparsed_bytes() {
        let mut assembler = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        assembler.feed(b"abc");
        assert_eq!(assembler.pending_len(), 3);
        assembler.feed(b"de");
        assert_eq!(assembler.pending_len(), 5);
    }

    /// Pre-fix compaction: drain the consumed prefix after every returned
    /// message, before the next one is parsed. Kept as the oracle for the
    /// deferred-compaction path.
    struct OldCompaction {
        inner: ChunkAssembler,
    }

    impl OldCompaction {
        fn next_message(&mut self) -> Result<Option<Message>> {
            let message = self.inner.next_message()?;
            self.inner.compact();
            Ok(message)
        }
    }

    fn random_u64(state: &mut u64) -> u64 {
        *state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        *state
    }

    fn generated_message(csid: u32, timestamp: u32, payload: Vec<u8>) -> Message {
        Message {
            chunk_stream_id: ChunkStreamId::new(csid),
            timestamp: Timestamp::from_millis(timestamp),
            message_type_id: MessageTypeId::Audio,
            message_stream_id: MessageStreamId::new(1),
            payload,
        }
    }

    fn generated_wire(seed: u64, count: usize) -> Vec<u8> {
        let mut state = seed;
        let mut writer = ChunkWriter::new();
        let mut wire = Vec::new();
        for index in 0..count {
            let length = (random_u64(&mut state) % 400) as usize;
            let csid = 3 + (random_u64(&mut state) % 5) as u32;
            let payload = (0..length).map(|_| random_u64(&mut state) as u8).collect();
            wire.extend_from_slice(
                &writer
                    .write(&generated_message(csid, index as u32, payload))
                    .unwrap(),
            );
        }
        wire
    }

    fn compare_with_oracle(wire: &[u8], step: usize) {
        let mut new = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let mut old = OldCompaction {
            inner: ChunkAssembler::new(TEST_CHUNK_LIMITS),
        };
        let mut offset = 0usize;
        while offset < wire.len() || new.pending_len() > 0 {
            let take = step.min(wire.len() - offset);
            new.feed(&wire[offset..offset + take]);
            old.inner.feed(&wire[offset..offset + take]);
            offset += take;
            assert_eq!(new.pending_len(), old.inner.pending_len());
            loop {
                let got = format!("{:?}", new.next_message());
                let want = format!("{:?}", old.next_message());
                assert_eq!(got, want, "message mismatch at offset {offset}");
                assert_eq!(new.pending_len(), old.inner.pending_len());
                assert_eq!(new.take_damage(), old.inner.take_damage());
                if got == "Ok(None)" || got.starts_with("Err(") {
                    break;
                }
            }
            if take == 0 {
                break;
            }
        }
    }

    /// A message drained before the next `feed` leaves a deferred cursor in
    /// place; both assemblers must still agree on pending bytes and the
    /// messages that follow.
    fn compare_with_oracle_midfeed(wire: &[u8]) {
        let mut new = ChunkAssembler::new(TEST_CHUNK_LIMITS);
        let mut old = OldCompaction {
            inner: ChunkAssembler::new(TEST_CHUNK_LIMITS),
        };
        let split = wire.len() / 2;
        new.feed(&wire[..split]);
        old.inner.feed(&wire[..split]);
        assert_eq!(
            format!("{:?}", new.next_message()),
            format!("{:?}", old.next_message())
        );
        new.feed(&wire[split..]);
        old.inner.feed(&wire[split..]);
        assert_eq!(new.pending_len(), old.inner.pending_len());
        loop {
            let got = format!("{:?}", new.next_message());
            let want = format!("{:?}", old.next_message());
            assert_eq!(got, want);
            assert_eq!(new.take_damage(), old.inner.take_damage());
            if got == "Ok(None)" || got.starts_with("Err(") {
                break;
            }
        }
    }

    #[test]
    fn deferred_compaction_matches_per_message_drain() {
        let generated = generated_wire(0xC0FFEE, 64);
        compare_with_oracle(&generated, generated.len());
        compare_with_oracle(&generated, 1);
        compare_with_oracle(&generated, 97);
        compare_with_oracle_midfeed(&generated);

        let fixture = test_fixtures::read("flv/av.flv");
        let mut writer = ChunkWriter::new();
        let mut wire = Vec::new();
        for (index, chunk) in fixture.chunks(97).enumerate() {
            wire.extend_from_slice(
                &writer
                    .write(&generated_message(6, index as u32, chunk.to_vec()))
                    .unwrap(),
            );
        }
        compare_with_oracle(&wire, wire.len());
        compare_with_oracle(&wire, 1);
        compare_with_oracle(&wire, 251);
        compare_with_oracle_midfeed(&wire);
    }
}
