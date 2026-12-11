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
                other => {
                    // A framing error leaves the parse cursor exactly where
                    // the failing chunk began: re-parsing the same bytes
                    // would fail identically, so never resume consuming
                    // after one — the caller must treat it as terminal (the
                    // chunk stream can no longer be framed, so no later
                    // message can be located).
                    self.compact();
                    other.map(|_| None)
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
mod tests;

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
