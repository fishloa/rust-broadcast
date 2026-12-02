//! NORM — NACK-Oriented Reliable Multicast common header + message types
//! (RFC 5740 §4).
//!
//! NORM uses its **own** common message header (not the LCT header), but borrows
//! the same HET/HEL header-extension convention ([`crate::ext`]) and the
//! FEC-Payload-ID concept. This module models the 8-byte common header, the
//! `type` registry, the shared sender word, and the fixed-header portions of
//! every defined message type. Variable trailing regions whose length the spec
//! infers from the datagram length (FEC Payload IDs, node lists, NACK content,
//! payloads) are exposed as opaque byte slices for the caller to interpret with
//! knowledge of the FEC scheme.
//!
//! ⚠ FEC Payload ID layouts are FEC-scheme dependent (RFC 5740 §4.2.1 only
//! reproduces one example, `fec_id` = 129); they are opaque here. NORM_REPORT
//! has no defined wire format (RFC 5740 §4.4.1) — exposed as opaque content.

use alloc::vec::Vec;
use broadcast_core::len::{need_in, need_out};
use broadcast_core::wire::Reader;

use crate::error::{Error, Result};
use crate::ext::{self, HeaderExtension, WORD};
use crate::id::FecPayloadId;

/// NORM protocol version (RFC 5740 = 1).
pub const NORM_VERSION: u8 = 1;
/// Size of the NORM common message header in bytes.
pub const COMMON_HEADER_LEN: usize = 8;
/// Size of the shared sender word (instance_id/grtt/backoff/gsize) in bytes.
pub const SENDER_WORD_LEN: usize = 4;

/// Reserved NormNodeId: invalid / none.
pub const NORM_NODE_NONE: u32 = 0x0000_0000;
/// Reserved NormNodeId: wildcard / any.
pub const NORM_NODE_ANY: u32 = 0xFFFF_FFFF;

/// HET for NORM EXT_AUTH (variable-length) — RFC 5740 §7.
pub const HET_EXT_AUTH: u8 = 1;
/// HET for NORM EXT_CC (variable-length, hel = 3) — RFC 5740 §4.2.3.
pub const HET_EXT_CC: u8 = 3;
/// HET for NORM EXT_FTI (variable-length) — RFC 5740 §4.2.1.
pub const HET_EXT_FTI: u8 = 64;
/// HET for NORM EXT_RATE (fixed-length) — RFC 5740 §4.2.3.
pub const HET_EXT_RATE: u8 = 128;

/// Bit widths of the packed header fields (RFC 5740 §4.2).
const VERSION_BITS: u32 = 4;
const TYPE_BITS: u32 = 4;
const BACKOFF_BITS: u32 = 4;
const GSIZE_BITS: u32 = 4;
/// Bit shift of `version` within the version/type byte.
const VERSION_SHIFT: u32 = 4;
/// Mask of the low nibble of a byte.
const NIBBLE_MASK: u8 = 0x0F;
/// Bit shift of `backoff` within the backoff/gsize byte.
const BACKOFF_SHIFT: u32 = 4;
/// Bit shift of `ack_type` within `ack_or_reserved`.
const ACK_TYPE_SHIFT: u32 = 8;

/// Byte offsets within the NORM common header (RFC 5740 §4.2).
const COMMON_VERSION_OFFSET: usize = 0;
const COMMON_HDR_LEN_OFFSET: usize = COMMON_VERSION_OFFSET + 1;
const COMMON_SEQUENCE_OFFSET: usize = COMMON_HDR_LEN_OFFSET + 1;
const COMMON_SOURCE_ID_OFFSET: usize = COMMON_SEQUENCE_OFFSET + core::mem::size_of::<u16>();

/// Byte offsets within the sender word (RFC 5740 §4.2).
const SENDER_INSTANCE_OFFSET: usize = 0;
const SENDER_GRTT_OFFSET: usize = SENDER_INSTANCE_OFFSET + core::mem::size_of::<u16>();
const SENDER_BACKOFF_OFFSET: usize = SENDER_GRTT_OFFSET + 1;

/// Byte offsets within the NORM_INFO / NORM_DATA flags word.
const PACKET_FLAGS_OFFSET: usize = 0;
const PACKET_FEC_ID_OFFSET: usize = PACKET_FLAGS_OFFSET + 1;
const PACKET_OBJECT_TRANSPORT_ID_OFFSET: usize = PACKET_FEC_ID_OFFSET + 1;

/// Byte offsets within the NORM_CMD sub-type word (RFC 5740 §4.2.3): the
/// `sub-type` byte followed by three sub-type-specific bytes, of which the
/// trailing `SUBTYPE_TRAILING_LEN` are reserved for most sub-types.
const SUBTYPE_OFFSET: usize = 0;
const SUBTYPE_AUX1_OFFSET: usize = SUBTYPE_OFFSET + 1;
const SUBTYPE_AUX2_OFFSET: usize = SUBTYPE_AUX1_OFFSET + 1;
const SUBTYPE_AUX3_OFFSET: usize = SUBTYPE_AUX2_OFFSET + 1;
/// Width in bytes of the reserved trailing bytes of a NORM_CMD sub-type word
/// (RFC 5740 §4.2.3).
pub const SUBTYPE_TRAILING_LEN: usize = SUBTYPE_AUX3_OFFSET - SUBTYPE_OFFSET;
/// NORM_CMD(CC) `send_time_sec` + `send_time_usec`.
const SEND_TIME_FIELD_LEN: usize = core::mem::size_of::<u32>();
const CC_SEND_TIME_LEN: usize = SEND_TIME_FIELD_LEN * 2;

/// Byte offsets within the NORM feedback fixed body, relative to
/// `COMMON_HEADER_LEN` (RFC 5740 §4.2.4).
const FB_SERVER_ID_OFFSET: usize = 0;
const FB_INSTANCE_ID_OFFSET: usize = FB_SERVER_ID_OFFSET + core::mem::size_of::<u32>();
const FB_ACK_OFFSET: usize = FB_INSTANCE_ID_OFFSET + core::mem::size_of::<u16>();
const FB_GRTT_SEC_OFFSET: usize = FB_ACK_OFFSET + core::mem::size_of::<u16>();
const FB_GRTT_USEC_OFFSET: usize = FB_GRTT_SEC_OFFSET + core::mem::size_of::<u32>();
const FB_BODY_FIXED_LEN: usize = FB_GRTT_USEC_OFFSET + core::mem::size_of::<u32>();

/// NORM message `type` (RFC 5740 §4.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum NormMessageType {
    /// NORM_INFO (1).
    Info,
    /// NORM_DATA (2).
    Data,
    /// NORM_CMD (3).
    Cmd,
    /// NORM_NACK (4).
    Nack,
    /// NORM_ACK (5).
    Ack,
    /// NORM_REPORT (6).
    Report,
    /// Any other (unassigned) 4-bit type value.
    Other(u8),
}

impl NormMessageType {
    /// Decode a 4-bit type value.
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => NormMessageType::Info,
            2 => NormMessageType::Data,
            3 => NormMessageType::Cmd,
            4 => NormMessageType::Nack,
            5 => NormMessageType::Ack,
            6 => NormMessageType::Report,
            other => NormMessageType::Other(other),
        }
    }

    /// The 4-bit wire value.
    pub fn to_u8(self) -> u8 {
        match self {
            NormMessageType::Info => 1,
            NormMessageType::Data => 2,
            NormMessageType::Cmd => 3,
            NormMessageType::Nack => 4,
            NormMessageType::Ack => 5,
            NormMessageType::Report => 6,
            NormMessageType::Other(v) => v,
        }
    }

    /// Spec label.
    pub fn name(&self) -> &'static str {
        match self {
            NormMessageType::Info => "NORM_INFO",
            NormMessageType::Data => "NORM_DATA",
            NormMessageType::Cmd => "NORM_CMD",
            NormMessageType::Nack => "NORM_NACK",
            NormMessageType::Ack => "NORM_ACK",
            NormMessageType::Report => "NORM_REPORT",
            NormMessageType::Other(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(NormMessageType, Other);

/// Converts a message's total header byte length into the `hdr_len` word
/// count every NORM message type's `serialize_into` writes into the common
/// header (audit run-09 RMT-W2). Shared so the "must be word-aligned, must
/// fit 8 bits" invariant lives in exactly one place: `NormCmd`/`NormFeedback`
/// used to compute `words` without the alignment check `NormInfo`/`NormData`
/// already had, which would silently truncate a misaligned length instead
/// of erroring (extensions are word-aligned today by construction, so this
/// can't yet misfire, but the invariant should not depend on that staying
/// true forever).
fn hdr_len_words(header_bytes: usize, what: &'static str) -> Result<u8> {
    if !header_bytes.is_multiple_of(WORD) {
        return Err(Error::InvalidField(
            broadcast_core::error::InvalidField::new(
                what,
                "header length is not a multiple of 4 bytes",
            ),
        ));
    }
    let words = header_bytes / WORD;
    Ok(broadcast_core::len::fit_u8(words, what)?)
}

/// The NORM common message header (RFC 5740 §4.1, Figure 1): 8 bytes carrying
/// `version | type | hdr_len | sequence | source_id`.
///
/// `hdr_len` is **not** stored: it is recomputed on serialize from the typed
/// message body so the round-trip is field-driven.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct NormCommonHeader {
    /// Protocol version (`version`, 4 bits). RFC 5740 = [`NORM_VERSION`] (1).
    pub version: u8,
    /// Message type (`type`, 4 bits).
    pub message_type: NormMessageType,
    /// Sequence number (16 bits).
    pub sequence: u16,
    /// Originator's NormNodeId (`source_id`, 32 bits).
    pub source_id: u32,
}

impl NormCommonHeader {
    /// Parse the 8-byte common header. Returns the header and the `hdr_len`
    /// value (in 32-bit words) read from the wire.
    pub fn parse(data: &[u8]) -> Result<(Self, u8)> {
        need_in(data, COMMON_HEADER_LEN, "NORM common header")?;
        let version = data[COMMON_VERSION_OFFSET] >> VERSION_SHIFT;
        let message_type = NormMessageType::from_u8(data[COMMON_VERSION_OFFSET] & NIBBLE_MASK);
        let hdr_len = data[COMMON_HDR_LEN_OFFSET];
        let sequence = Reader::at(data, COMMON_SEQUENCE_OFFSET).u16("COMMON_SEQUENCE")?;
        let source_id = Reader::at(data, COMMON_SOURCE_ID_OFFSET).u32("COMMON_SOURCE_ID")?;
        Ok((
            NormCommonHeader {
                version,
                message_type,
                sequence,
                source_id,
            },
            hdr_len,
        ))
    }

    /// Serialize the common header into `out`, writing the supplied `hdr_len`
    /// (caller computes it from the message body). Returns bytes written.
    pub fn serialize_into(&self, out: &mut [u8], hdr_len: u8) -> Result<usize> {
        need_out(out, COMMON_HEADER_LEN, "NormCommonHeader")?;
        broadcast_core::len::fit_bits(self.version as u64, VERSION_BITS, "version")?;
        let ty = self.message_type.to_u8();
        broadcast_core::len::fit_bits(ty as u64, TYPE_BITS, "type")?;
        out[COMMON_VERSION_OFFSET] = (self.version << VERSION_SHIFT) | (ty & NIBBLE_MASK);
        out[COMMON_HDR_LEN_OFFSET] = hdr_len;
        out[COMMON_SEQUENCE_OFFSET..COMMON_SOURCE_ID_OFFSET]
            .copy_from_slice(&self.sequence.to_be_bytes());
        out[COMMON_SOURCE_ID_OFFSET..COMMON_HEADER_LEN]
            .copy_from_slice(&self.source_id.to_be_bytes());
        Ok(COMMON_HEADER_LEN)
    }
}

/// The shared sender word carried by NORM_DATA / NORM_INFO / NORM_CMD
/// (RFC 5740 §4.2): `instance_id(16) | grtt(8) | backoff(4) | gsize(4)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SenderWord {
    /// Sender's current participation instance.
    pub instance_id: u16,
    /// Quantized group RTT estimate.
    pub grtt: u8,
    /// NACK backoff factor (4 bits).
    pub backoff: u8,
    /// Quantized group-size estimate (4 bits).
    pub gsize: u8,
}

impl SenderWord {
    /// Parse the 4-byte sender word.
    pub fn parse(data: &[u8]) -> Result<Self> {
        need_in(data, SENDER_WORD_LEN, "NORM sender word")?;
        Ok(SenderWord {
            instance_id: Reader::at(data, SENDER_INSTANCE_OFFSET).u16("SENDER_INSTANCE")?,
            grtt: data[SENDER_GRTT_OFFSET],
            backoff: data[SENDER_BACKOFF_OFFSET] >> BACKOFF_SHIFT,
            gsize: data[SENDER_BACKOFF_OFFSET] & NIBBLE_MASK,
        })
    }

    /// Serialize the 4-byte sender word into `out`.
    pub fn serialize_into(&self, out: &mut [u8]) -> Result<usize> {
        need_out(out, SENDER_WORD_LEN, "SenderWord")?;
        broadcast_core::len::fit_bits(self.backoff as u64, BACKOFF_BITS, "backoff")?;
        broadcast_core::len::fit_bits(self.gsize as u64, GSIZE_BITS, "gsize")?;
        out[SENDER_INSTANCE_OFFSET..SENDER_GRTT_OFFSET]
            .copy_from_slice(&self.instance_id.to_be_bytes());
        out[SENDER_GRTT_OFFSET] = self.grtt;
        out[SENDER_BACKOFF_OFFSET] = (self.backoff << BACKOFF_SHIFT) | (self.gsize & NIBBLE_MASK);
        Ok(SENDER_WORD_LEN)
    }
}

impl<'a> broadcast_core::Parse<'a> for SenderWord {
    type Error = crate::Error;

    fn parse(bytes: &'a [u8]) -> core::result::Result<Self, Self::Error> {
        SenderWord::parse(bytes)
    }
}

impl broadcast_core::Serialize for SenderWord {
    type Error = crate::Error;

    fn serialized_len(&self) -> usize {
        SENDER_WORD_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        SenderWord::serialize_into(self, buf)
    }
}

/// NORM_INFO fixed header beyond the common header + sender word (RFC 5740
/// §4.2.2, Figure 8): `flags | fec_id | object_transport_id`.
///
/// NORM_INFO is the **atomic** out-of-band context message for one object.
/// Unlike NORM_DATA it carries **no** `fec_payload_id` field — the fixed part
/// of the header is exactly 4 words (common 8 + sender 4 + flags-word 4 = 16
/// bytes = hdr_len 4 when there are no extensions). The payload is the
/// application-defined info content (≤ NormSegmentSize).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct NormInfo<'a> {
    /// Common header (message_type = `NormMessageType::Info`).
    pub common: NormCommonHeader,
    /// Shared sender word.
    pub sender: SenderWord,
    /// Object flags (NORM_FLAG_*). Same set as NORM_DATA.
    pub flags: u8,
    /// FEC Encoding ID.
    pub fec_id: u8,
    /// NormTransportId of the object this INFO is associated with.
    pub object_transport_id: u16,
    /// Header-extension chain (e.g. EXT_FTI per §4.2.1 Figure 6).
    pub extensions: Vec<HeaderExtension<'a>>,
    /// Application-defined content (≤ NormSegmentSize). NOT part of `hdr_len`.
    pub payload: &'a [u8],
}

/// Fixed header size of NORM_INFO before header extensions:
/// common(8) + sender(4) + flags-word(4) = 16 bytes.
pub const NORM_INFO_FIXED_LEN: usize = COMMON_HEADER_LEN + SENDER_WORD_LEN + WORD;

impl<'a> NormInfo<'a> {
    /// Total header bytes (common + sender + flags-word + extensions).
    fn header_bytes(&self) -> usize {
        NORM_INFO_FIXED_LEN + ext::chain_len(&self.extensions)
    }

    /// Total serialized length in bytes.
    pub fn serialized_len(&self) -> usize {
        self.header_bytes() + self.payload.len()
    }

    /// Parse a NORM_INFO message.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidField`] if `common.message_type` is not
    /// [`NormMessageType::Info`] (audit run-09 RMT-W3): without this check,
    /// e.g. a NORM_DATA buffer handed to this parser would produce a
    /// "valid"-looking `NormInfo` with garbage fields.
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        let (common, hdr_len) = NormCommonHeader::parse(data)?;
        if common.message_type != NormMessageType::Info {
            return Err(Error::InvalidField(
                broadcast_core::error::InvalidField::new(
                    "message_type",
                    "expected NORM_INFO (type 1)",
                ),
            ));
        }
        let sender = SenderWord::parse(&data[COMMON_HEADER_LEN..])?;
        let off = COMMON_HEADER_LEN + SENDER_WORD_LEN;
        need_in(data, off + WORD, "NORM_INFO flags word")?;
        let flags = data[off + PACKET_FLAGS_OFFSET];
        let fec_id = data[off + PACKET_FEC_ID_OFFSET];
        let object_transport_id = Reader::at(data, off + PACKET_OBJECT_TRANSPORT_ID_OFFSET)
            .u16("PACKET_OBJECT_TRANSPORT_ID")?;

        // hdr_len bounds the header (incl. extensions); payload starts after.
        let header_end = hdr_len as usize * WORD;
        if header_end < NORM_INFO_FIXED_LEN {
            return Err(Error::InconsistentLength {
                length: hdr_len,
                reason: "hdr_len smaller than the NORM_INFO fixed header",
            });
        }
        need_in(data, header_end, "NORM_INFO header (per hdr_len)")?;
        let extensions = ext::parse_chain(&data[NORM_INFO_FIXED_LEN..header_end])?;
        let payload = &data[header_end..];

        Ok(NormInfo {
            common,
            sender,
            flags,
            fec_id,
            object_transport_id,
            extensions,
            payload,
        })
    }

    /// Serialize into `out`, recomputing `hdr_len`. Returns bytes written.
    pub fn serialize_into(&self, out: &mut [u8]) -> Result<usize> {
        let total = self.serialized_len();
        need_out(out, total, "NormInfo")?;
        let words = hdr_len_words(self.header_bytes(), "NORM_INFO hdr_len")?;
        let mut off = self.common.serialize_into(out, words)?;
        off += self.sender.serialize_into(&mut out[off..])?;
        out[off + PACKET_FLAGS_OFFSET] = self.flags;
        out[off + PACKET_FEC_ID_OFFSET] = self.fec_id;
        out[off + PACKET_OBJECT_TRANSPORT_ID_OFFSET..off + WORD]
            .copy_from_slice(&self.object_transport_id.to_be_bytes());
        off += WORD;
        off += ext::serialize_chain(&self.extensions, &mut out[off..])?;
        out[off..off + self.payload.len()].copy_from_slice(self.payload);
        off += self.payload.len();
        Ok(off)
    }
}

impl<'a> broadcast_core::Parse<'a> for NormInfo<'a> {
    type Error = crate::Error;

    fn parse(bytes: &'a [u8]) -> core::result::Result<Self, Self::Error> {
        NormInfo::parse(bytes)
    }
}

impl broadcast_core::Serialize for NormInfo<'_> {
    type Error = crate::Error;

    fn serialized_len(&self) -> usize {
        NormInfo::serialized_len(self)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        NormInfo::serialize_into(self, buf)
    }
}

// NORM_DATA `flags` bits (RFC 5740 §4.2.1).
/// Message is a repair transmission.
pub const NORM_FLAG_REPAIR: u8 = 0x01;
/// Repair segment meeting a specific erasure.
pub const NORM_FLAG_EXPLICIT: u8 = 0x02;
/// NORM_INFO is available for this object.
pub const NORM_FLAG_INFO: u8 = 0x04;
/// No repair will be supplied (one-shot best-effort).
pub const NORM_FLAG_UNRELIABLE: u8 = 0x08;
/// Object is file-based.
pub const NORM_FLAG_FILE: u8 = 0x10;
/// Object is a NORM_OBJECT_STREAM (enables the payload_* fields).
pub const NORM_FLAG_STREAM: u8 = 0x20;

/// NORM_DATA fixed header beyond the common header + sender word (RFC 5740
/// §4.2.1, Figure 4): `flags | fec_id | object_transport_id | fec_payload_id`.
///
/// The `fec_payload_id` is a [`FecPayloadId`] (opaque bytes, size per
/// `fec_id`). STREAM-only
/// `payload_len`/`payload_msg_start`/`payload_offset` fields and the payload
/// data are part of `payload` (they do not contribute to `hdr_len`); the caller
/// interprets them when `NORM_FLAG_STREAM` is set.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct NormData<'a> {
    /// Common header.
    pub common: NormCommonHeader,
    /// Shared sender word.
    pub sender: SenderWord,
    /// Object flags (NORM_FLAG_*).
    pub flags: u8,
    /// FEC Encoding ID (implies `fec_payload_id` size/format).
    pub fec_id: u8,
    /// Monotonic NormTransportId of the object.
    pub object_transport_id: u16,
    /// FEC coding-block + symbol identifier (opaque, size per `fec_id`).
    pub fec_payload_id: FecPayloadId,
    /// Header-extension chain.
    pub extensions: Vec<HeaderExtension<'a>>,
    /// Source/parity content (and, for STREAM, the leading payload_* fields).
    pub payload: &'a [u8],
}

impl<'a> NormData<'a> {
    /// `hdr_len` (32-bit words) = common(2) + sender(1) + the 4-byte
    /// flags/fec_id/object_transport_id word + fec_payload_id + extensions.
    fn header_bytes(&self) -> usize {
        COMMON_HEADER_LEN
            + SENDER_WORD_LEN
            + WORD
            + self.fec_payload_id.len()
            + ext::chain_len(&self.extensions)
    }

    /// Total serialized length in bytes.
    pub fn serialized_len(&self) -> usize {
        self.header_bytes() + self.payload.len()
    }

    /// Parse a NORM_DATA. `fec_payload_id_len` is the FEC-scheme-defined size of
    /// the FEC Payload ID in bytes.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidField`] if `common.message_type` is not
    /// [`NormMessageType::Data`] (audit run-09 RMT-W3).
    pub fn parse(data: &'a [u8], fec_payload_id_len: usize) -> Result<Self> {
        let (common, hdr_len) = NormCommonHeader::parse(data)?;
        if common.message_type != NormMessageType::Data {
            return Err(Error::InvalidField(
                broadcast_core::error::InvalidField::new(
                    "message_type",
                    "expected NORM_DATA (type 2)",
                ),
            ));
        }
        let sender = SenderWord::parse(&data[COMMON_HEADER_LEN..])?;
        let mut off = COMMON_HEADER_LEN + SENDER_WORD_LEN;
        need_in(data, off + WORD, "NORM_DATA flags word")?;
        let flags = data[off + PACKET_FLAGS_OFFSET];
        let fec_id = data[off + PACKET_FEC_ID_OFFSET];
        let object_transport_id = Reader::at(data, off + PACKET_OBJECT_TRANSPORT_ID_OFFSET)
            .u16("PACKET_OBJECT_TRANSPORT_ID")?;
        off += WORD;

        let fec_payload_id = FecPayloadId::parse(&data[off..], fec_payload_id_len)?;
        off += fec_payload_id_len;

        // hdr_len bounds the header (incl. extensions). Everything from off..
        // header_end is the extension chain; the rest is payload.
        let header_end = hdr_len as usize * WORD;
        if header_end < off {
            return Err(Error::InconsistentLength {
                length: hdr_len,
                reason: "hdr_len smaller than the fixed NORM_DATA header + fec_payload_id",
            });
        }
        need_in(data, header_end, "NORM_DATA header (per hdr_len)")?;
        let extensions = ext::parse_chain(&data[off..header_end])?;
        let payload = &data[header_end..];

        Ok(NormData {
            common,
            sender,
            flags,
            fec_id,
            object_transport_id,
            fec_payload_id,
            extensions,
            payload,
        })
    }

    /// Serialize into `out`, recomputing `hdr_len`. Returns bytes written.
    pub fn serialize_into(&self, out: &mut [u8]) -> Result<usize> {
        let total = self.serialized_len();
        need_out(out, total, "NormData")?;
        let words = hdr_len_words(self.header_bytes(), "NORM_DATA hdr_len")?;
        let mut off = self.common.serialize_into(out, words)?;
        off += self.sender.serialize_into(&mut out[off..])?;
        out[off + PACKET_FLAGS_OFFSET] = self.flags;
        out[off + PACKET_FEC_ID_OFFSET] = self.fec_id;
        out[off + PACKET_OBJECT_TRANSPORT_ID_OFFSET..off + WORD]
            .copy_from_slice(&self.object_transport_id.to_be_bytes());
        off += WORD;
        off += self.fec_payload_id.serialize_into(&mut out[off..])?;
        off += ext::serialize_chain(&self.extensions, &mut out[off..])?;
        out[off..off + self.payload.len()].copy_from_slice(self.payload);
        off += self.payload.len();
        Ok(off)
    }
}

impl broadcast_core::Serialize for NormData<'_> {
    type Error = crate::Error;

    fn serialized_len(&self) -> usize {
        NormData::serialized_len(self)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        NormData::serialize_into(self, buf)
    }
}

/// NORM_CMD sub-type (RFC 5740 §4.2.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum NormCmdType {
    /// NORM_CMD(FLUSH) (1).
    Flush,
    /// NORM_CMD(EOT) (2).
    Eot,
    /// NORM_CMD(SQUELCH) (3).
    Squelch,
    /// NORM_CMD(CC) (4).
    Cc,
    /// NORM_CMD(REPAIR_ADV) (5).
    RepairAdv,
    /// NORM_CMD(ACK_REQ) (6).
    AckReq,
    /// NORM_CMD(APPLICATION) (7).
    Application,
    /// Any other sub-type value.
    Other(u8),
}

impl NormCmdType {
    /// Decode a sub-type byte.
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => NormCmdType::Flush,
            2 => NormCmdType::Eot,
            3 => NormCmdType::Squelch,
            4 => NormCmdType::Cc,
            5 => NormCmdType::RepairAdv,
            6 => NormCmdType::AckReq,
            7 => NormCmdType::Application,
            other => NormCmdType::Other(other),
        }
    }

    /// The sub-type wire byte.
    pub fn to_u8(self) -> u8 {
        match self {
            NormCmdType::Flush => 1,
            NormCmdType::Eot => 2,
            NormCmdType::Squelch => 3,
            NormCmdType::Cc => 4,
            NormCmdType::RepairAdv => 5,
            NormCmdType::AckReq => 6,
            NormCmdType::Application => 7,
            NormCmdType::Other(v) => v,
        }
    }

    /// Spec label.
    pub fn name(&self) -> &'static str {
        match self {
            NormCmdType::Flush => "NORM_CMD(FLUSH)",
            NormCmdType::Eot => "NORM_CMD(EOT)",
            NormCmdType::Squelch => "NORM_CMD(SQUELCH)",
            NormCmdType::Cc => "NORM_CMD(CC)",
            NormCmdType::RepairAdv => "NORM_CMD(REPAIR_ADV)",
            NormCmdType::AckReq => "NORM_CMD(ACK_REQ)",
            NormCmdType::Application => "NORM_CMD(APPLICATION)",
            NormCmdType::Other(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(NormCmdType, Other);

/// NORM ack_type (RFC 5740 §4.2.3, shared by NORM_CMD(ACK_REQ) and NORM_ACK).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum NormAckType {
    /// NORM_ACK(CC) (1).
    Cc,
    /// NORM_ACK(FLUSH) (2).
    Flush,
    /// Reserved for future NORM use (3..=15).
    Reserved(u8),
    /// Application discretion (16..=255).
    Application(u8),
}

impl NormAckType {
    /// Decode an ack_type byte.
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => NormAckType::Cc,
            2 => NormAckType::Flush,
            3..=15 => NormAckType::Reserved(v),
            _ => NormAckType::Application(v),
        }
    }

    /// The wire byte.
    pub fn to_u8(self) -> u8 {
        match self {
            NormAckType::Cc => 1,
            NormAckType::Flush => 2,
            NormAckType::Reserved(v) | NormAckType::Application(v) => v,
        }
    }

    /// Spec label.
    pub fn name(&self) -> &'static str {
        match self {
            NormAckType::Cc => "NORM_ACK(CC)",
            NormAckType::Flush => "NORM_ACK(FLUSH)",
            NormAckType::Reserved(_) => "reserved",
            NormAckType::Application(_) => "application",
        }
    }
}

broadcast_core::impl_spec_display!(NormAckType, Reserved, Application);

/// The sub-type-specific **fixed** body of a NORM_CMD message (RFC 5740
/// §4.2.3, Figures 10-16): the bytes between the sub-type word and the
/// (optional) header-extension chain.
///
/// This is distinct from `content` (the *variable*, length-inferred trailer:
/// `acking_node_list`/`invalid_object_list`/`cc_node_list`/app content — none
/// of it counts toward `hdr_len`). Getting the two confused — treating this
/// fixed body as if it were extension bytes — misparses every real
/// NORM_CMD(FLUSH)/(SQUELCH)/(CC) probe and writes a short `hdr_len` (#1070):
/// FLUSH/SQUELCH carry `fec_payload_id` here (Figures 10/12, opaque, FEC-scheme
/// dependent per `fec_id` — same convention as [`NormData::fec_payload_id`]),
/// and CC carries the *fixed* `send_time_sec`/`send_time_usec` here (Figure 13)
/// before its own, genuinely optional, extension chain.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum NormCmdBody {
    /// NORM_CMD(FLUSH) sub-type=1 (Figure 10).
    Flush {
        /// FEC Encoding ID; implies `fec_payload_id` size/format.
        fec_id: u8,
        /// Current logical transmit position (object).
        object_transport_id: u16,
        /// Current logical transmit position (block/symbol); opaque, size per
        /// `fec_id`. Counts toward `hdr_len` (unlike `content`'s
        /// `acking_node_list`).
        fec_payload_id: FecPayloadId,
    },
    /// NORM_CMD(EOT) sub-type=2 (Figure 11). The 24-bit `reserved` word is kept
    /// in [`NormCmd::reserved`].
    Eot,
    /// NORM_CMD(SQUELCH) sub-type=3 (Figure 12).
    Squelch {
        /// FEC Encoding ID; implies `fec_payload_id` size/format.
        fec_id: u8,
        /// Start (earliest) of the sender's current repair window.
        object_transport_id: u16,
        /// Repair-window start; opaque, size per `fec_id`. Counts toward
        /// `hdr_len` (unlike `content`'s `invalid_object_list`).
        fec_payload_id: FecPayloadId,
    },
    /// NORM_CMD(CC) sub-type=4 (Figure 13).
    Cc {
        /// Sender CC feedback round number.
        cc_sequence: u16,
        /// Timestamp seconds (since sender reference, usually 1970-01-01).
        send_time_sec: u32,
        /// Timestamp microseconds.
        send_time_usec: u32,
    },
    /// NORM_CMD(REPAIR_ADV) sub-type=5 (Figure 14).
    RepairAdv {
        /// `NORM_REPAIR_ADV_FLAG_LIMIT` (0x01) etc.
        flags: u8,
    },
    /// NORM_CMD(ACK_REQ) sub-type=6 (Figure 15).
    AckReq {
        /// Type of ack requested.
        ack_type: NormAckType,
        /// Sequenced id echoed back in the receiver's NORM_ACK.
        ack_id: u8,
    },
    /// NORM_CMD(APPLICATION) sub-type=7 (Figure 16). The 24-bit `reserved`
    /// word carries no meaning.
    Application,
    /// An unrecognized sub-type: the 3 raw bytes that followed it. Layout
    /// unknown, so (unlike the defined sub-types above) no further fixed body
    /// is assumed to precede the extension chain.
    Other([u8; SUBTYPE_TRAILING_LEN]),
}

impl NormCmdBody {
    /// Bytes of this fixed body beyond the sub-type word itself (0 for every
    /// variant except FLUSH/SQUELCH's `fec_payload_id` and CC's 8-byte
    /// `send_time_sec`+`send_time_usec`).
    fn extra_len(&self) -> usize {
        match self {
            NormCmdBody::Flush { fec_payload_id, .. }
            | NormCmdBody::Squelch { fec_payload_id, .. } => fec_payload_id.len(),
            NormCmdBody::Cc { .. } => CC_SEND_TIME_LEN,
            _ => 0,
        }
    }

    /// The sub-type word's trailing 3 bytes; bytes this variant leaves
    /// reserved come from `reserved`, the rest from the typed fields.
    fn head_bytes(&self, reserved: [u8; SUBTYPE_TRAILING_LEN]) -> [u8; SUBTYPE_TRAILING_LEN] {
        match self {
            NormCmdBody::Flush {
                fec_id,
                object_transport_id,
                ..
            }
            | NormCmdBody::Squelch {
                fec_id,
                object_transport_id,
                ..
            } => {
                let oti = object_transport_id.to_be_bytes();
                [*fec_id, oti[0], oti[1]]
            }
            NormCmdBody::Eot | NormCmdBody::Application => reserved,
            NormCmdBody::Cc { cc_sequence, .. } => {
                let seq = cc_sequence.to_be_bytes();
                [reserved[0], seq[0], seq[1]]
            }
            NormCmdBody::RepairAdv { flags } => {
                [*flags, reserved[1], reserved[SUBTYPE_TRAILING_LEN - 1]]
            }
            NormCmdBody::AckReq { ack_type, ack_id } => [reserved[0], ack_type.to_u8(), *ack_id],
            NormCmdBody::Other(b) => *b,
        }
    }
}

/// A NORM_CMD message (RFC 5740 §4.2.3): common header + sender word + an
/// 8-bit `sub-type` selecting the body ([`NormCmdBody`]), the sub-type's
/// header-extension chain, then opaque, length-inferred `content`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct NormCmd<'a> {
    /// Common header.
    pub common: NormCommonHeader,
    /// Shared sender word.
    pub sender: SenderWord,
    /// The command sub-type. Kept alongside `body` (rather than derived) so
    /// an unrecognized wire value round-trips even though `body` collapses it
    /// to `NormCmdBody::Other`.
    pub sub_type: NormCmdType,
    /// The bytes of the sub-type word that `body` leaves reserved (RFC 5740
    /// §4.2.3, Figures 11/13-16): all three for EOT and APPLICATION, byte 0
    /// for CC and ACK_REQ, bytes 1-2 for REPAIR_ADV; ignored for the other
    /// sub-types. Kept so a message with them set re-serializes byte-exact;
    /// senders write 0.
    pub reserved: [u8; SUBTYPE_TRAILING_LEN],
    /// The sub-type-specific fixed body (RFC 5740 §4.2.3, Figures 10-16).
    pub body: NormCmdBody,
    /// Header-extension chain (e.g. EXT_RATE in CC, EXT_CC in REPAIR_ADV).
    pub extensions: Vec<HeaderExtension<'a>>,
    /// Remaining sub-type-specific content (node lists, app content, etc.),
    /// opaque to this layer; length-inferred, not part of `hdr_len`.
    pub content: &'a [u8],
}

impl<'a> NormCmd<'a> {
    fn header_bytes(&self) -> usize {
        // common + sender + the sub-type word + the fixed body + extensions.
        COMMON_HEADER_LEN
            + SENDER_WORD_LEN
            + WORD
            + self.body.extra_len()
            + ext::chain_len(&self.extensions)
    }

    /// Total serialized length in bytes.
    pub fn serialized_len(&self) -> usize {
        self.header_bytes() + self.content.len()
    }

    /// Parse a NORM_CMD. `fec_payload_id_len` is the FEC-scheme-defined size
    /// of `fec_payload_id` in bytes; consulted only for FLUSH/SQUELCH (any
    /// other sub-type ignores it, matching [`NormData::parse`]'s convention).
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidField`] if `common.message_type` is not
    /// [`NormMessageType::Cmd`] (audit run-09 RMT-W3).
    pub fn parse(data: &'a [u8], fec_payload_id_len: usize) -> Result<Self> {
        let (common, hdr_len) = NormCommonHeader::parse(data)?;
        if common.message_type != NormMessageType::Cmd {
            return Err(Error::InvalidField(
                broadcast_core::error::InvalidField::new(
                    "message_type",
                    "expected NORM_CMD (type 3)",
                ),
            ));
        }
        let sender = SenderWord::parse(&data[COMMON_HEADER_LEN..])?;
        let mut off = COMMON_HEADER_LEN + SENDER_WORD_LEN;
        need_in(data, off + WORD, "NORM_CMD sub-type word")?;
        let sub_type = NormCmdType::from_u8(data[off + SUBTYPE_OFFSET]);
        let (b1, b2, b3) = (
            data[off + SUBTYPE_AUX1_OFFSET],
            data[off + SUBTYPE_AUX2_OFFSET],
            data[off + SUBTYPE_AUX3_OFFSET],
        );
        off += WORD;

        let mut reserved = [0u8; SUBTYPE_TRAILING_LEN];
        let body = match sub_type {
            NormCmdType::Flush | NormCmdType::Squelch => {
                let fec_id = b1;
                let object_transport_id = u16::from_be_bytes([b2, b3]);
                let fec_payload_id = FecPayloadId::parse(&data[off..], fec_payload_id_len)?;
                off += fec_payload_id_len;
                if sub_type == NormCmdType::Flush {
                    NormCmdBody::Flush {
                        fec_id,
                        object_transport_id,
                        fec_payload_id,
                    }
                } else {
                    NormCmdBody::Squelch {
                        fec_id,
                        object_transport_id,
                        fec_payload_id,
                    }
                }
            }
            NormCmdType::Eot => {
                reserved = [b1, b2, b3];
                NormCmdBody::Eot
            }
            NormCmdType::Cc => {
                reserved[0] = b1;
                need_in(
                    data,
                    off + CC_SEND_TIME_LEN,
                    "NORM_CMD(CC) send_time_sec/send_time_usec",
                )?;
                let cc_sequence = u16::from_be_bytes([b2, b3]);
                // `need_in` guarantees the send-time fields from `off` are present.
                let send_time_sec = Reader::at(data, off).u32("send_time_sec")?;
                let send_time_usec =
                    Reader::at(data, off + SEND_TIME_FIELD_LEN).u32("send_time_usec")?;
                off += CC_SEND_TIME_LEN;
                NormCmdBody::Cc {
                    cc_sequence,
                    send_time_sec,
                    send_time_usec,
                }
            }
            NormCmdType::RepairAdv => {
                reserved = [0, b2, b3];
                NormCmdBody::RepairAdv { flags: b1 }
            }
            NormCmdType::AckReq => {
                reserved[0] = b1;
                NormCmdBody::AckReq {
                    ack_type: NormAckType::from_u8(b2),
                    ack_id: b3,
                }
            }
            NormCmdType::Application => {
                reserved = [b1, b2, b3];
                NormCmdBody::Application
            }
            NormCmdType::Other(_) => NormCmdBody::Other([b1, b2, b3]),
        };

        let header_end = hdr_len as usize * WORD;
        if header_end < off {
            return Err(Error::InconsistentLength {
                length: hdr_len,
                reason: "hdr_len smaller than the NORM_CMD fixed header + fixed body",
            });
        }
        need_in(data, header_end, "NORM_CMD header (per hdr_len)")?;
        let extensions = ext::parse_chain(&data[off..header_end])?;
        let content = &data[header_end..];
        Ok(NormCmd {
            common,
            sender,
            sub_type,
            reserved,
            body,
            extensions,
            content,
        })
    }

    /// Serialize into `out`, recomputing `hdr_len`. Returns bytes written.
    pub fn serialize_into(&self, out: &mut [u8]) -> Result<usize> {
        let total = self.serialized_len();
        need_out(out, total, "NormCmd")?;
        let words = hdr_len_words(self.header_bytes(), "NORM_CMD hdr_len")?;
        let mut off = self.common.serialize_into(out, words)?;
        off += self.sender.serialize_into(&mut out[off..])?;
        out[off + SUBTYPE_OFFSET] = self.sub_type.to_u8();
        out[off + SUBTYPE_AUX1_OFFSET..off + WORD]
            .copy_from_slice(&self.body.head_bytes(self.reserved));
        off += WORD;
        match &self.body {
            NormCmdBody::Flush { fec_payload_id, .. }
            | NormCmdBody::Squelch { fec_payload_id, .. } => {
                off += fec_payload_id.serialize_into(&mut out[off..])?;
            }
            NormCmdBody::Cc {
                send_time_sec,
                send_time_usec,
                ..
            } => {
                out[off..off + SEND_TIME_FIELD_LEN].copy_from_slice(&send_time_sec.to_be_bytes());
                out[off + SEND_TIME_FIELD_LEN..off + CC_SEND_TIME_LEN]
                    .copy_from_slice(&send_time_usec.to_be_bytes());
                off += CC_SEND_TIME_LEN;
            }
            _ => {}
        }
        off += ext::serialize_chain(&self.extensions, &mut out[off..])?;
        out[off..off + self.content.len()].copy_from_slice(self.content);
        off += self.content.len();
        Ok(off)
    }
}

impl broadcast_core::Serialize for NormCmd<'_> {
    type Error = crate::Error;

    fn serialized_len(&self) -> usize {
        NormCmd::serialized_len(self)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        NormCmd::serialize_into(self, buf)
    }
}

/// A NORM feedback message — NORM_NACK (type 4) or NORM_ACK (type 5)
/// (RFC 5740 §4.3): common header, `server_id`, `instance_id`, a 16-bit field
/// that is `reserved` for NACK / `ack_type|ack_id` for ACK, then
/// `grtt_response_sec`/`grtt_response_usec`, extensions, and opaque payload.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct NormFeedback<'a> {
    /// Common header (type = NORM_NACK or NORM_ACK).
    pub common: NormCommonHeader,
    /// Destination sender NormNodeId.
    pub server_id: u32,
    /// Sender's current instance_id.
    pub instance_id: u16,
    /// The 16-bit word after instance_id: reserved (NACK) or ack_type|ack_id
    /// (ACK). Stored as raw bytes; interpret per `common.message_type`.
    pub ack_or_reserved: u16,
    /// Adjusted NORM_CMD(CC) send_time seconds (0 = none yet).
    pub grtt_response_sec: u32,
    /// Adjusted send_time microseconds.
    pub grtt_response_usec: u32,
    /// Header-extension chain (e.g. EXT_CC).
    pub extensions: Vec<HeaderExtension<'a>>,
    /// nack_payload (NACK) or ack_payload (ACK), opaque here.
    pub payload: &'a [u8],
}

/// Fixed-header byte size of a NORM feedback message before extensions:
/// common(8) + server_id(4) + instance_id+ack/reserved(4) + 2×grtt(8) = 24.
pub const FEEDBACK_FIXED_LEN: usize = COMMON_HEADER_LEN + 4 + 4 + 8;

impl<'a> NormFeedback<'a> {
    /// The 8-bit `ack_type` (NORM_ACK): the high byte of `ack_or_reserved`.
    pub fn ack_type(&self) -> NormAckType {
        NormAckType::from_u8((self.ack_or_reserved >> ACK_TYPE_SHIFT) as u8)
    }
    /// The 8-bit `ack_id` (NORM_ACK): the low byte of `ack_or_reserved`.
    pub fn ack_id(&self) -> u8 {
        self.ack_or_reserved as u8
    }

    fn header_bytes(&self) -> usize {
        FEEDBACK_FIXED_LEN + ext::chain_len(&self.extensions)
    }

    /// Total serialized length in bytes.
    pub fn serialized_len(&self) -> usize {
        self.header_bytes() + self.payload.len()
    }

    /// Parse a NORM_NACK / NORM_ACK message.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidField`] if `common.message_type` is neither
    /// [`NormMessageType::Nack`] nor [`NormMessageType::Ack`] (audit run-09
    /// RMT-W3).
    pub fn parse(data: &'a [u8]) -> Result<Self> {
        let (common, hdr_len) = NormCommonHeader::parse(data)?;
        if !matches!(
            common.message_type,
            NormMessageType::Nack | NormMessageType::Ack
        ) {
            return Err(Error::InvalidField(
                broadcast_core::error::InvalidField::new(
                    "message_type",
                    "expected NORM_NACK (type 4) or NORM_ACK (type 5)",
                ),
            ));
        }
        need_in(data, FEEDBACK_FIXED_LEN, "NORM feedback fixed header")?;
        let server_id =
            Reader::at(data, COMMON_HEADER_LEN + FB_SERVER_ID_OFFSET).u32("FB_SERVER_ID")?;
        let instance_id =
            Reader::at(data, COMMON_HEADER_LEN + FB_INSTANCE_ID_OFFSET).u16("FB_INSTANCE_ID")?;
        let ack_or_reserved = Reader::at(data, COMMON_HEADER_LEN + FB_ACK_OFFSET).u16("FB_ACK")?;
        let grtt_response_sec =
            Reader::at(data, COMMON_HEADER_LEN + FB_GRTT_SEC_OFFSET).u32("FB_GRTT_SEC")?;
        let grtt_response_usec =
            Reader::at(data, COMMON_HEADER_LEN + FB_GRTT_USEC_OFFSET).u32("FB_GRTT_USEC")?;

        let header_end = hdr_len as usize * WORD;
        if header_end < FEEDBACK_FIXED_LEN {
            return Err(Error::InconsistentLength {
                length: hdr_len,
                reason: "hdr_len smaller than the NORM feedback fixed header",
            });
        }
        need_in(data, header_end, "NORM feedback header (per hdr_len)")?;
        let extensions = ext::parse_chain(&data[FEEDBACK_FIXED_LEN..header_end])?;
        let payload = &data[header_end..];
        Ok(NormFeedback {
            common,
            server_id,
            instance_id,
            ack_or_reserved,
            grtt_response_sec,
            grtt_response_usec,
            extensions,
            payload,
        })
    }

    /// Serialize into `out`, recomputing `hdr_len`. Returns bytes written.
    pub fn serialize_into(&self, out: &mut [u8]) -> Result<usize> {
        let total = self.serialized_len();
        need_out(out, total, "NormFeedback")?;
        let words = hdr_len_words(self.header_bytes(), "NORM feedback hdr_len")?;
        let mut off = self.common.serialize_into(out, words)?;
        out[off + FB_SERVER_ID_OFFSET..off + FB_INSTANCE_ID_OFFSET]
            .copy_from_slice(&self.server_id.to_be_bytes());
        out[off + FB_INSTANCE_ID_OFFSET..off + FB_ACK_OFFSET]
            .copy_from_slice(&self.instance_id.to_be_bytes());
        out[off + FB_ACK_OFFSET..off + FB_GRTT_SEC_OFFSET]
            .copy_from_slice(&self.ack_or_reserved.to_be_bytes());
        out[off + FB_GRTT_SEC_OFFSET..off + FB_GRTT_USEC_OFFSET]
            .copy_from_slice(&self.grtt_response_sec.to_be_bytes());
        out[off + FB_GRTT_USEC_OFFSET..off + FB_BODY_FIXED_LEN]
            .copy_from_slice(&self.grtt_response_usec.to_be_bytes());
        off += FB_BODY_FIXED_LEN;
        off += ext::serialize_chain(&self.extensions, &mut out[off..])?;
        out[off..off + self.payload.len()].copy_from_slice(self.payload);
        off += self.payload.len();
        Ok(off)
    }
}

impl<'a> broadcast_core::Parse<'a> for NormFeedback<'a> {
    type Error = crate::Error;

    fn parse(bytes: &'a [u8]) -> core::result::Result<Self, Self::Error> {
        NormFeedback::parse(bytes)
    }
}

impl broadcast_core::Serialize for NormFeedback<'_> {
    type Error = crate::Error;

    fn serialized_len(&self) -> usize {
        NormFeedback::serialized_len(self)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> core::result::Result<usize, Self::Error> {
        NormFeedback::serialize_into(self, buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;
    use broadcast_core::ParsePrefix;

    fn common(ty: NormMessageType) -> NormCommonHeader {
        NormCommonHeader {
            version: NORM_VERSION,
            message_type: ty,
            sequence: 0x1234,
            source_id: 0xCAFEBABE,
        }
    }

    fn sender() -> SenderWord {
        SenderWord {
            instance_id: 0x00FF,
            grtt: 0x40,
            backoff: 0x0A,
            gsize: 0x05,
        }
    }

    #[test]
    fn message_type_round_trip() {
        for v in 0u8..=6 {
            assert_eq!(NormMessageType::from_u8(v).to_u8(), v);
        }
        assert_eq!(NormMessageType::Data.to_string(), "NORM_DATA");
        assert_eq!(NormMessageType::Other(9).to_string(), "reserved(0x09)");
    }

    #[test]
    fn common_header_exact_bytes() {
        let c = common(NormMessageType::Data);
        let mut out = [0u8; COMMON_HEADER_LEN];
        c.serialize_into(&mut out, 7).unwrap();
        // version=1, type=2 -> 0x12; hdr_len=7; seq=0x1234; source=0xCAFEBABE.
        assert_eq!(out, [0x12, 0x07, 0x12, 0x34, 0xCA, 0xFE, 0xBA, 0xBE]);
        let (re, hl) = NormCommonHeader::parse(&out).unwrap();
        assert_eq!(re, c);
        assert_eq!(hl, 7);
    }

    #[test]
    fn sender_word_exact_bytes() {
        let s = sender();
        let mut out = [0u8; SENDER_WORD_LEN];
        s.serialize_into(&mut out).unwrap();
        // instance=0x00FF, grtt=0x40, backoff=0xA gsize=0x5 -> 0xA5.
        assert_eq!(out, [0x00, 0xFF, 0x40, 0xA5]);
        assert_eq!(SenderWord::parse(&out).unwrap(), s);
    }

    #[test]
    fn norm_data_round_trip_with_fec_payload_id() {
        // fec_id=129 → 8-byte fec_payload_id.
        let fpid = FecPayloadId::new(&[0x00u8, 0x00, 0x00, 0x01, 0x00, 0x05, 0x00, 0x02]);
        let payload = [0xDEu8, 0xAD, 0xBE, 0xEF];
        let d = NormData {
            common: common(NormMessageType::Data),
            sender: sender(),
            flags: NORM_FLAG_FILE,
            fec_id: 129,
            object_transport_id: 0x0007,
            fec_payload_id: fpid.clone(),
            extensions: vec![],
            payload: &payload,
        };
        // hdr_len = (8 + 4 + 4 + 8)/4 = 6 words.
        let mut out = vec![0u8; d.serialized_len()];
        let n = d.serialize_into(&mut out).unwrap();
        assert_eq!(n, d.serialized_len());
        assert_eq!(out[1], 6, "hdr_len");
        let re = NormData::parse(&out, 8).unwrap();
        assert_eq!(re, d);
        assert_eq!(re.fec_payload_id.len(), 8);

        // A different FEC Payload ID changes the wire: the value, not a
        // caller-supplied length, decides what is written.
        let changed = NormData {
            fec_payload_id: FecPayloadId::new(&[0x00u8, 0x00, 0x00, 0x02, 0x00, 0x05, 0x00, 0x02]),
            ..d
        };
        let mut other = vec![0u8; changed.serialized_len()];
        changed.serialize_into(&mut other).unwrap();
        assert_ne!(other, out);
        assert_eq!(
            &other[16..24],
            &[0x00, 0x00, 0x00, 0x02, 0x00, 0x05, 0x00, 0x02]
        );
    }

    #[test]
    fn norm_data_with_ext_fti() {
        // EXT_FTI HET=64, hel=4 → 16-byte extension.
        let fti = [
            0x40u8, 0x04, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, // het|hel|object_size
            0x00, 0x01, 0x02, 0x00, 0x04, 0x00, 0x00, 0x10, // scheme-specific
        ];
        let (ext_fti, used) = HeaderExtension::parse_prefix(&fti).unwrap();
        assert_eq!(used, 16);
        let fpid = FecPayloadId::new(&[0u8; 8]);
        let d = NormData {
            common: common(NormMessageType::Data),
            sender: sender(),
            flags: 0,
            fec_id: 129,
            object_transport_id: 1,
            fec_payload_id: fpid,
            extensions: vec![ext_fti],
            payload: &[],
        };
        // hdr_len = (8 + 4 + 4 + 8 + 16)/4 = 10.
        let mut out = vec![0u8; d.serialized_len()];
        d.serialize_into(&mut out).unwrap();
        assert_eq!(out[1], 10);
        let re = NormData::parse(&out, 8).unwrap();
        assert_eq!(re, d);
        assert_eq!(re.extensions.len(), 1);
        assert_eq!(re.extensions[0].het, HET_EXT_FTI);
    }

    #[test]
    fn norm_cmd_eot_round_trip() {
        let c = NormCmd {
            common: common(NormMessageType::Cmd),
            sender: sender(),
            sub_type: NormCmdType::Eot,
            reserved: [0; 3],
            body: NormCmdBody::Eot,
            extensions: vec![],
            content: &[],
        };
        let mut out = vec![0u8; c.serialized_len()];
        c.serialize_into(&mut out).unwrap();
        // hdr_len = (8+4+4)/4 = 4.
        assert_eq!(out[1], 4);
        // sub-type byte sits right after sender word (offset 12).
        assert_eq!(out[12], 2);
        let re = NormCmd::parse(&out, 0).unwrap();
        assert_eq!(re, c);
        assert_eq!(re.sub_type, NormCmdType::Eot);
    }

    /// r14-RMT-C1 (#1070): a real NORM_CMD(FLUSH) probe sets `hdr_len` to
    /// **include** `fec_payload_id` (RFC 5740 §4.2.3 Figure 10: "hdr_len (no
    /// ext) = 4 + size of fec_payload_id"), so `fec_payload_id` sits between
    /// the sub-type word and any header-extension chain — it is fixed body,
    /// not an extension. No local NORM tool/capture is available, so this
    /// vector is derived from the spec's own worked FEC Payload ID example
    /// (§4.2.1 Figure 5, fec_id=129: source_block_number/source_block_len/
    /// encoding_symbol_id) rather than an independent tool.
    ///
    /// Before the fix, `NormCmd::parse` treated these 8 bytes as an
    /// extension-chain slice; the first extension byte (`0x00`) decodes as a
    /// variable-length HET with `HEL=0`, which `HeaderExtension::parse` rejects
    /// (`HEL must be >= 1`) — so this exact wire shape was rejected outright.
    #[test]
    fn norm_cmd_flush_real_probe_hdr_len_includes_fec_payload_id() {
        #[rustfmt::skip]
        let buf: [u8; 28] = [
            0x13, 0x06, 0x12, 0x34, 0xCA, 0xFE, 0xBA, 0xBE, // common: type=3(CMD), hdr_len=6
            0x00, 0xFF, 0x40, 0xA5,                          // sender word
            0x01, 0x81, 0x00, 0x07,                          // sub_type=1(FLUSH), fec_id=129, oti=7
            0x00, 0x00, 0x00, 0x01, 0x00, 0x05, 0x00, 0x02,  // fec_payload_id (source_block_number=1, len=5, esi=2)
            0xAA, 0xBB, 0xCC, 0xDD,                          // content: acking_node_list[0] (NormNodeId)
        ];
        let c = NormCmd::parse(&buf, 8).expect("conformant FLUSH probe must parse");
        assert_eq!(c.sub_type, NormCmdType::Flush);
        assert_eq!(
            c.body,
            NormCmdBody::Flush {
                fec_id: 129,
                object_transport_id: 7,
                fec_payload_id: FecPayloadId::new(&[
                    0x00, 0x00, 0x00, 0x01, 0x00, 0x05, 0x00, 0x02,
                ]),
            }
        );
        assert!(c.extensions.is_empty());
        assert_eq!(c.content, &[0xAA, 0xBB, 0xCC, 0xDD]);

        let mut out = vec![0u8; c.serialized_len()];
        c.serialize_into(&mut out).unwrap();
        assert_eq!(out, buf, "byte-identical to the spec-derived FLUSH vector");
    }

    /// Same shape for NORM_CMD(SQUELCH) (Figure 12): `fec_payload_id` again
    /// counts toward `hdr_len`, ahead of the (here absent) extension chain and
    /// the `invalid_object_list` content.
    #[test]
    fn norm_cmd_squelch_real_probe_hdr_len_includes_fec_payload_id() {
        #[rustfmt::skip]
        let buf: [u8; 24] = [
            0x13, 0x06, 0x12, 0x34, 0xCA, 0xFE, 0xBA, 0xBE, // common: type=3(CMD), hdr_len=6
            0x00, 0xFF, 0x40, 0xA5,                          // sender word
            0x03, 0x81, 0x00, 0x00,                          // sub_type=3(SQUELCH), fec_id=129, oti=0
            0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00,  // fec_payload_id (repair-window start)
        ];
        let c = NormCmd::parse(&buf, 8).expect("conformant SQUELCH probe must parse");
        assert_eq!(
            c.body,
            NormCmdBody::Squelch {
                fec_id: 129,
                object_transport_id: 0,
                fec_payload_id: FecPayloadId::new(&[
                    0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0x00, 0x00,
                ]),
            }
        );
        assert!(c.content.is_empty());

        let mut out = vec![0u8; c.serialized_len()];
        c.serialize_into(&mut out).unwrap();
        assert_eq!(
            out, buf,
            "byte-identical to the spec-derived SQUELCH vector"
        );
    }

    /// r14-RMT-C1 (#1070): NORM_CMD(CC) (Figure 13) carries a FIXED
    /// `send_time_sec`/`send_time_usec` (8 bytes) between the sub-type word
    /// and its (optional) extension chain — "hdr_len (no ext) = 6". Before the
    /// fix these 8 bytes were misread as extension-chain bytes too.
    #[test]
    fn norm_cmd_cc_real_probe_hdr_len_includes_send_time() {
        #[rustfmt::skip]
        let buf: [u8; 24] = [
            0x13, 0x06, 0x12, 0x34, 0xCA, 0xFE, 0xBA, 0xBE, // common: type=3(CMD), hdr_len=6
            0x00, 0xFF, 0x40, 0xA5,                          // sender word
            0x04, 0x00, 0x00, 0x2A,                          // sub_type=4(CC), reserved=0, cc_sequence=0x2A
            0x66, 0x1A, 0x2B, 0x3C,                          // send_time_sec
            0x00, 0x01, 0x86, 0xA0,                          // send_time_usec = 100000
        ];
        let c = NormCmd::parse(&buf, 0).expect("conformant CC probe must parse");
        assert_eq!(
            c.body,
            NormCmdBody::Cc {
                cc_sequence: 0x2A,
                send_time_sec: 0x661A_2B3C,
                send_time_usec: 100_000,
            }
        );
        assert!(c.extensions.is_empty());
        assert!(c.content.is_empty());

        let mut out = vec![0u8; c.serialized_len()];
        c.serialize_into(&mut out).unwrap();
        assert_eq!(out, buf, "byte-identical to the spec-derived CC vector");
    }

    #[test]
    fn norm_types_round_trip_through_the_traits() {
        use broadcast_core::{Parse, Serialize};

        let s = sender();
        let wire = Serialize::try_to_bytes(&s).unwrap();
        assert_eq!(wire, [0x00, 0xFF, 0x40, 0xA5]);
        assert_eq!(<SenderWord as Parse>::parse(&wire).unwrap(), s);

        let info = NormInfo {
            common: common(NormMessageType::Info),
            sender: s,
            flags: NORM_FLAG_FILE,
            fec_id: 129,
            object_transport_id: 0x0042,
            extensions: vec![],
            payload: &[0xDE, 0xAD],
        };
        let wire = Serialize::try_to_bytes(&info).unwrap();
        assert_eq!(<NormInfo as Parse>::parse(&wire).unwrap(), info);

        let f = NormFeedback {
            common: common(NormMessageType::Nack),
            server_id: 0x11223344,
            instance_id: 0x00FF,
            ack_or_reserved: 0,
            grtt_response_sec: 0x55667788,
            grtt_response_usec: 0x99AABBCC,
            extensions: vec![],
            payload: &[0x01, 0x02, 0x00, 0x04],
        };
        let wire = Serialize::try_to_bytes(&f).unwrap();
        assert_eq!(<NormFeedback as Parse>::parse(&wire).unwrap(), f);

        let fpid = FecPayloadId::new(&[0x00u8, 0x00, 0x00, 0x01, 0x00, 0x05, 0x00, 0x02]);
        let d = NormData {
            common: common(NormMessageType::Data),
            sender: s,
            flags: NORM_FLAG_FILE,
            fec_id: 129,
            object_transport_id: 0x0007,
            fec_payload_id: fpid,
            extensions: vec![],
            payload: &[0xDE, 0xAD, 0xBE, 0xEF],
        };
        let wire = Serialize::try_to_bytes(&d).unwrap();
        assert_eq!(NormData::parse(&wire, 8).unwrap(), d);

        let c = NormCmd {
            common: common(NormMessageType::Cmd),
            sender: s,
            sub_type: NormCmdType::Eot,
            reserved: [0; 3],
            body: NormCmdBody::Eot,
            extensions: vec![],
            content: &[],
        };
        let wire = Serialize::try_to_bytes(&c).unwrap();
        assert_eq!(wire.len(), c.serialized_len());
        assert_eq!(NormCmd::parse(&wire, 8).unwrap().body, NormCmdBody::Eot);
    }

    #[test]
    fn norm_nack_round_trip() {
        let f = NormFeedback {
            common: common(NormMessageType::Nack),
            server_id: 0x11223344,
            instance_id: 0x00FF,
            ack_or_reserved: 0, // reserved for NACK
            grtt_response_sec: 0x55667788,
            grtt_response_usec: 0x99AABBCC,
            extensions: vec![],
            payload: &[0x01, 0x02, 0x00, 0x04],
        };
        // hdr_len = 24/4 = 6.
        let mut out = vec![0u8; f.serialized_len()];
        f.serialize_into(&mut out).unwrap();
        assert_eq!(out[1], 6);
        let re = NormFeedback::parse(&out).unwrap();
        assert_eq!(re, f);
    }

    #[test]
    fn norm_ack_ack_type_id() {
        let f = NormFeedback {
            common: common(NormMessageType::Ack),
            server_id: 1,
            instance_id: 2,
            ack_or_reserved: (2 << 8) | 0x07, // ack_type=FLUSH(2), ack_id=7
            grtt_response_sec: 0,
            grtt_response_usec: 0,
            extensions: vec![],
            payload: &[],
        };
        assert_eq!(f.ack_type(), NormAckType::Flush);
        assert_eq!(f.ack_id(), 7);
        let mut out = vec![0u8; f.serialized_len()];
        f.serialize_into(&mut out).unwrap();
        let re = NormFeedback::parse(&out).unwrap();
        assert_eq!(re, f);
    }

    #[test]
    fn ack_type_ranges() {
        assert_eq!(NormAckType::from_u8(1), NormAckType::Cc);
        assert_eq!(NormAckType::from_u8(2), NormAckType::Flush);
        assert_eq!(NormAckType::from_u8(10), NormAckType::Reserved(10));
        assert_eq!(NormAckType::from_u8(200), NormAckType::Application(200));
        assert_eq!(NormAckType::Reserved(10).to_string(), "reserved(0x0A)");
    }

    /// NORM_INFO round-trip: construct from typed fields, serialize, parse back,
    /// verify byte-exact. The NormInfo header has NO fec_payload_id —
    /// `hdr_len` base is 4 words (16 bytes).
    #[test]
    fn norm_info_round_trip() {
        let payload = [0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x01, 0x02, 0x03u8];
        let info = NormInfo {
            common: common(NormMessageType::Info),
            sender: sender(),
            flags: NORM_FLAG_FILE,
            fec_id: 129,
            object_transport_id: 0x0042,
            extensions: vec![],
            payload: &payload,
        };
        // hdr_len = (8 + 4 + 4) / 4 = 4 words; no fec_payload_id.
        assert_eq!(info.header_bytes(), NORM_INFO_FIXED_LEN);
        let total = info.serialized_len();
        assert_eq!(total, NORM_INFO_FIXED_LEN + payload.len());

        let mut out = vec![0u8; total];
        let n = info.serialize_into(&mut out).unwrap();
        assert_eq!(n, total);

        // Byte-exact checks: version|type=0x11, hdr_len=4.
        assert_eq!(out[0], 0x11, "version=1 type=1");
        assert_eq!(out[1], 4, "hdr_len = 4 words");
        // flags-word: flags | fec_id | oti.
        assert_eq!(out[12], NORM_FLAG_FILE);
        assert_eq!(out[13], 129);
        assert_eq!(u16::from_be_bytes([out[14], out[15]]), 0x0042);
        // Payload follows immediately (no fec_payload_id).
        assert_eq!(&out[16..], &payload);

        let re = NormInfo::parse(&out).unwrap();
        assert_eq!(re, info);
    }

    /// NORM_INFO round-trip with a mutated field confirms the value is encoded
    /// and recovered (not silently dropped).
    #[test]
    fn norm_info_mutated_field_changes_wire() {
        let payload = [0u8; 4];
        let make = |oti: u16| {
            let i = NormInfo {
                common: common(NormMessageType::Info),
                sender: sender(),
                flags: 0,
                fec_id: 0,
                object_transport_id: oti,
                extensions: vec![],
                payload: &payload,
            };
            let mut out = vec![0u8; i.serialized_len()];
            i.serialize_into(&mut out).unwrap();
            out
        };
        let a = make(0x0001);
        let b = make(0x0002);
        assert_ne!(a, b);
        // OTI is at bytes 14..16 in the header.
        assert_eq!(u16::from_be_bytes([a[14], a[15]]), 0x0001);
        assert_eq!(u16::from_be_bytes([b[14], b[15]]), 0x0002);
    }

    /// NORM_INFO with an EXT_FTI extension: hdr_len grows by the extension words.
    #[test]
    fn norm_info_with_ext_fti() {
        // EXT_FTI: het=64, hel=4 → 16 bytes.
        let fti = [
            0x40u8, 0x04, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x00, 0x01, 0x02, 0x00, 0x04, 0x00,
            0x00, 0x10,
        ];
        let (ext_fti, _) = HeaderExtension::parse_prefix(&fti).unwrap();
        let payload = [0xAB, 0xCDu8];
        let info = NormInfo {
            common: common(NormMessageType::Info),
            sender: sender(),
            flags: NORM_FLAG_INFO,
            fec_id: 129,
            object_transport_id: 3,
            extensions: vec![ext_fti],
            payload: &payload,
        };
        // hdr_len = (8 + 4 + 4 + 16) / 4 = 8 words.
        assert_eq!(info.header_bytes(), 32);
        let mut out = vec![0u8; info.serialized_len()];
        info.serialize_into(&mut out).unwrap();
        assert_eq!(out[1], 8, "hdr_len with EXT_FTI");
        let re = NormInfo::parse(&out).unwrap();
        assert_eq!(re, info);
        assert_eq!(re.extensions.len(), 1);
        assert_eq!(re.extensions[0].het, HET_EXT_FTI);
    }

    // Regression (audit run-09 RMT-W3): a buffer that is genuinely a
    // different NORM message type must not "successfully" parse into the
    // wrong typed struct with garbage fields — the per-type parsers must
    // check `common.message_type`.
    #[test]
    fn per_type_parsers_reject_the_wrong_message_type() {
        let payload = [0xDEu8, 0xAD];
        let info = NormInfo {
            common: common(NormMessageType::Info),
            sender: sender(),
            flags: 0,
            fec_id: 129,
            object_transport_id: 0,
            extensions: vec![],
            payload: &payload,
        };
        let mut out = vec![0u8; info.serialized_len()];
        info.serialize_into(&mut out).unwrap();

        // A genuine NORM_INFO buffer handed to every OTHER type's parser
        // must be rejected, not misread.
        assert!(matches!(
            NormData::parse(&out, 0),
            Err(Error::InvalidField(broadcast_core::error::InvalidField {
                field: "message_type",
                ..
            }))
        ));
        assert!(matches!(
            NormCmd::parse(&out, 0),
            Err(Error::InvalidField(broadcast_core::error::InvalidField {
                field: "message_type",
                ..
            }))
        ));
        assert!(matches!(
            NormFeedback::parse(&out),
            Err(Error::InvalidField(broadcast_core::error::InvalidField {
                field: "message_type",
                ..
            }))
        ));
        // And NormInfo::parse itself must reject a non-NORM_INFO buffer.
        let mut wrong_type = out.clone();
        wrong_type[0] = (wrong_type[0] & 0xF0) | NormMessageType::Data.to_u8();
        assert!(matches!(
            NormInfo::parse(&wrong_type),
            Err(Error::InvalidField(broadcast_core::error::InvalidField {
                field: "message_type",
                ..
            }))
        ));
    }

    #[test]
    fn cmd_type_labels_and_ack_wire_values() {
        for (kind, label) in [
            (NormCmdType::Flush, "NORM_CMD(FLUSH)"),
            (NormCmdType::Eot, "NORM_CMD(EOT)"),
            (NormCmdType::Squelch, "NORM_CMD(SQUELCH)"),
            (NormCmdType::Cc, "NORM_CMD(CC)"),
            (NormCmdType::RepairAdv, "NORM_CMD(REPAIR_ADV)"),
            (NormCmdType::AckReq, "NORM_CMD(ACK_REQ)"),
            (NormCmdType::Application, "NORM_CMD(APPLICATION)"),
        ] {
            assert_eq!(kind.name(), label);
        }
        assert_eq!(NormCmdType::Other(9).name(), "reserved");

        assert_eq!(NormAckType::Cc.to_u8(), 1);
        assert_eq!(NormAckType::Flush.to_u8(), 2);
        assert_eq!(NormAckType::Reserved(5).to_u8(), 5);
        assert_eq!(NormAckType::Application(200).to_u8(), 200);
        assert_eq!(NormAckType::from_u8(2), NormAckType::Flush);
    }
}
