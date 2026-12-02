//! RTCP control packets — RFC 3550 §6.
//!
//! Typed, symmetric [`Parse`]/[`Serialize`] for every RTCP packet type: SR
//! (§6.4.1, PT 200), RR (§6.4.2, PT 201), SDES (§6.5, PT 202), BYE (§6.6, PT
//! 203), APP (§6.7, PT 204), any other PT via `RtcpPacket::Unknown` (RFC 5506
//! §4.1 Reduced-Size RTCP), the [`RtcpPacket`] dispatch enum, and
//! [`CompoundPacket`] (§6.1: a `Vec` of packets that must start with SR/RR,
//! or an unrecognized-PT packet per RFC 5506).
//!
//! This crate implements exactly the wire structures described in the
//! curated spec transcription at `private/specs-verified/rtp/rtcp-packet/rtcp.md` (fetched
//! directly from [RFC 3550](https://www.rfc-editor.org/rfc/rfc3550.txt),
//! §6) — cite that file, not this doc comment, as the field-semantics
//! oracle. It documents two known decode-completeness gaps (SR/RR
//! profile-specific extensions, SDES PRIV sub-structure) that are not typed
//! by this crate.
//!
//! RTCP carries **no media** — this is a standalone wire codec for the RTP
//! control channel.
//!
//! # Wire formats
//!
//! - **Common header** (§6.1): `V(2)=2 | P(1) | RC/SC(5) | PT(8) | length(16)`,
//!   where `length` is the packet size in 32-bit words **minus one**.
//! - **SR** — Sender Report (§6.4.1, PT 200): 20-byte sender info
//!   (SSRC, NTP MSW/LSW, RTP timestamp, packet count, octet count) then
//!   `RC` × [`ReportBlock`].
//! - **RR** — Receiver Report (§6.4.2, PT 201): reporter SSRC then
//!   `RC` × [`ReportBlock`] (no sender info).
//! - **[`ReportBlock`]** (§6.4.1, 24 bytes): `SSRC_n`, fraction lost,
//!   cumulative lost (24-bit **signed**), extended highest sequence,
//!   interarrival jitter, LSR, DLSR.
//! - **SDES** — Source Description (§6.5, PT 202): `SC` chunks of
//!   `SSRC/CSRC` + a list of `[type(8), length(8), text]` items, terminated by
//!   a type-0 item and padded to a 32-bit boundary.
//! - **BYE** (§6.6, PT 203): `SC` × `SSRC/CSRC` + an optional reason string.
//! - **APP** (§6.7, PT 204): subtype (in the RC field), SSRC, 4-byte ASCII
//!   name, application-dependent data (32-bit aligned).
//! - **[`CompoundPacket`]** (§6.1): a sequence of RTCP packets that **must**
//!   begin with an SR or RR, or (RFC 5506 §4.1) an unrecognized-PT packet.
//! - **`RtcpPacket::Unknown`**: any PT outside 200-204 (e.g. RTPFB=205/
//!   PSFB=206 [RFC 4585], XR=207 [RFC 3611]) — common-header framing only,
//!   body opaque, round-trips byte-identical.
//!
//! # Reserved-bit / version policy
//!
//! The version field is validated (must be 2). For the typed packets (SR/RR/
//! SDES/BYE/APP) the padding (`P`) bit is parsed, the padding is validated and
//! carried as a typed [`RtcpPadding`] (RFC 3550 §6.4.1), and re-emitted
//! verbatim, so a padded packet round-trips byte-identical.
//! `RtcpPacket::Unknown` is opaque: its `P` bit and trailing padding octets are
//! preserved verbatim inside `payload`. `no_std` + `alloc`.

use alloc::string::String;
use alloc::vec::Vec;
use broadcast_core::damage::{Damage, DamageKind, Severity};
use broadcast_core::len::{need_in, need_out};
use broadcast_core::range::ByteRange;

use broadcast_core::{Parse, Serialize};

use super::error::{Error, PaddingCountError, Result};
use crate::ids::{ExtendedSeqNo, Ssrc};

// ---------------------------------------------------------------------------
// Named constants (no magic numbers — RFC 3550 §6)
// ---------------------------------------------------------------------------

/// RTCP protocol version — always 2 (RFC 3550 §6.4.1).
pub const RTCP_VERSION: u8 = 2;
/// The common header's `version` field positioned in byte 0, with `P=0` and a zero count.
const RTCP_VERSION_FIELD: u8 = RTCP_VERSION << VERSION_SHIFT;
/// Common-header length in bytes (`V/P/count | PT | length(16)`).
pub const RTCP_HEADER_LEN: usize = 4;
/// Padding-bit mask within byte 0 (`P` — RFC 3550 §6.4.1).
const RTCP_PADDING_MASK: u8 = 0x20;
/// Report-count / source-count mask within byte 0 (low 5 bits).
const RTCP_COUNT_MASK: u8 = 0x1F;
/// One 32-bit word, in bytes — the unit of the header `length` field.
pub const WORD_LEN: usize = 4;

/// Packet type: Sender Report (RFC 3550 §6.4.1).
pub const PT_SENDER_REPORT: u8 = 200;
/// Packet type: Receiver Report (RFC 3550 §6.4.2).
pub const PT_RECEIVER_REPORT: u8 = 201;
/// Packet type: Source Description (RFC 3550 §6.5).
pub const PT_SOURCE_DESCRIPTION: u8 = 202;
/// Packet type: Goodbye (RFC 3550 §6.6).
pub const PT_BYE: u8 = 203;
/// Packet type: Application-defined (RFC 3550 §6.7).
pub const PT_APP: u8 = 204;
/// Packet type: Transport-layer feedback, RTPFB (RFC 4585 §6.1).
pub const PT_RTPFB: u8 = 205;
/// RTPFB `FMT` of a Generic NACK (RFC 4585 §6.2.1).
pub const FMT_GENERIC_NACK: u8 = 1;
/// Length of a Generic NACK's fixed part: the common header and the two SSRCs.
const GENERIC_NACK_FIXED_LEN: usize = RTCP_HEADER_LEN + 2 * WORD_LEN;
/// Length of one Generic NACK feedback control information entry: `PID` and
/// `BLP`.
pub const NACK_FCI_LEN: usize = 4;
/// Width of a Generic NACK `BLP` bitmask: bit *i* (1 to 16) signals that
/// `PID + i` is also lost (RFC 4585 §6.2.1).
pub const BLP_BIT_WIDTH: u32 = 16;
/// Byte offsets within a Generic NACK (RFC 4585 §6.2.1).
const NACK_SENDER_SSRC_OFFSET: usize = RTCP_HEADER_LEN;
const NACK_MEDIA_SSRC_OFFSET: usize = NACK_SENDER_SSRC_OFFSET + WORD_LEN;
const NACK_BLP_OFFSET: usize = 2;

/// Length of a single [`ReportBlock`] on the wire (RFC 3550 §6.4.1).
pub const REPORT_BLOCK_LEN: usize = 24;
/// Length of the SR sender-info block (RFC 3550 §6.4.1), excluding the SSRC.
const SR_SENDER_INFO_LEN: usize = 20;
/// Length of the APP `name` field — 4 ASCII characters (RFC 3550 §6.7).
pub const APP_NAME_LEN: usize = 4;
/// Maximum count encodable in the 5-bit `RC`/`SC` field.
const MAX_COUNT: usize = RTCP_COUNT_MASK as usize;

/// Byte offsets within the 4-byte common header (RFC 3550 §6.1).
const VERSION_OFFSET: usize = 0;
const PACKET_TYPE_OFFSET: usize = VERSION_OFFSET + 1;
const LENGTH_OFFSET: usize = PACKET_TYPE_OFFSET + 1;
/// Bit shift of `version` within the first header byte.
const VERSION_SHIFT: u32 = 6;

/// Width and two's-complement masks of the 24-bit `cumulative_lost` field
/// (RFC 3550 §6.4.1).
const LOST_FIELD_LEN: usize = 3;
const LOST_FIELD_MASK: u32 = 0x00FF_FFFF;
const LOST_SIGN_EXTEND_MASK: u32 = 0xFF00_0000;

/// Byte offsets within a 24-byte report block (RFC 3550 §6.4.1).
const RB_FRACTION_LOST_OFFSET: usize = 4;
const RB_CUMULATIVE_LOST_OFFSET: usize = RB_FRACTION_LOST_OFFSET + 1;
const RB_EXT_HIGHEST_SEQ_OFFSET: usize = 8;
const RB_JITTER_OFFSET: usize = 12;
const RB_LSR_OFFSET: usize = 16;
const RB_DLSR_OFFSET: usize = 20;

/// Byte offsets within the SR sender-info block (RFC 3550 §6.4.1).
const SR_SSRC_OFFSET: usize = 0;
const SR_NTP_MSW_OFFSET: usize = SR_SSRC_OFFSET + core::mem::size_of::<u32>();
const SR_NTP_LSW_OFFSET: usize = SR_NTP_MSW_OFFSET + core::mem::size_of::<u32>();
const SR_RTP_TIMESTAMP_OFFSET: usize = SR_NTP_LSW_OFFSET + core::mem::size_of::<u32>();
const SR_PACKET_COUNT_OFFSET: usize = SR_RTP_TIMESTAMP_OFFSET + core::mem::size_of::<u32>();
const SR_OCTET_COUNT_OFFSET: usize = SR_PACKET_COUNT_OFFSET + core::mem::size_of::<u32>();

/// Byte offsets within an SDES item and chunk (RFC 3550 §6.5).
const SDES_ITEM_TYPE_OFFSET: usize = 0;
const SDES_ITEM_LENGTH_OFFSET: usize = SDES_ITEM_TYPE_OFFSET + 1;
const SDES_ITEM_TEXT_OFFSET: usize = SDES_ITEM_LENGTH_OFFSET + 1;
const SDES_ITEM_HEADER_LEN: usize = SDES_ITEM_TEXT_OFFSET;
const SDES_CHUNK_SOURCE_OFFSET: usize = 0;

// ---------------------------------------------------------------------------
// Big-endian read helpers (bounds-checked)
// ---------------------------------------------------------------------------

/// The padding count (RFC 3550 §6.4.1) of a packet whose `P` bit is set:
/// "the last octet of the padding is a count of how many padding octets
/// should be ignored, including itself." `body` is everything after the
/// 4-byte common header; the count must be nonzero and no larger than it.
pub fn padding_count(body: &[u8]) -> core::result::Result<usize, PaddingCountError> {
    let count = body.last().map_or(0, |&c| usize::from(c));
    if count == 0 || count > body.len() {
        return Err(PaddingCountError {
            count,
            body: body.len(),
        });
    }
    Ok(count)
}

/// The trailing `P` (padding) octets of an RTCP packet (RFC 3550 §6.4.1):
/// "the last octet of the padding is a count of how many padding octets should
/// be ignored, including itself". The octets are retained verbatim so a
/// padded packet re-serializes byte-identically.
#[derive(Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct RtcpPadding {
    octets: Vec<u8>,
}

impl RtcpPadding {
    /// Build a padding region of `count` octets whose other octets are zero
    /// and whose last octet is the count itself. `count` counts itself.
    ///
    /// # Errors
    /// [`Error::InvalidValue`] when `count` is zero, or larger than 255.
    pub fn new(count: usize) -> Result<Self> {
        if count == 0 {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "rtcp_padding_count",
                    0,
                    "must be nonzero (the count octet counts itself)",
                ),
            ));
        }
        let count_u8 = broadcast_core::len::fit_u8(count, "rtcp_padding_count").map_err(|e| {
            Error::InvalidValue(broadcast_core::error::InvalidValue::new(
                e.field,
                e.value,
                "exceeds 8-bit RTCP padding count",
            ))
        })?;
        let mut octets = alloc::vec![0u8; count];
        octets[count - 1] = count_u8;
        Ok(Self { octets })
    }

    /// Wrap padding octets exactly as they travel on the wire, the count octet
    /// last. The fill octets before it are kept as given.
    ///
    /// # Errors
    /// [`Error::InvalidValue`] when `octets` is empty or its last octet is not
    /// its own length.
    pub fn from_octets(octets: Vec<u8>) -> Result<Self> {
        match octets.last() {
            Some(&count) if usize::from(count) == octets.len() => Ok(Self { octets }),
            _ => Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "rtcp_padding_count",
                    octets.last().map_or(0, |&c| u64::from(c)),
                    "the last octet must equal the padding length",
                ),
            )),
        }
    }

    /// A padding region of `fill.len() + 1` octets: the `fill` octets as
    /// given, then the count octet.
    ///
    /// # Errors
    /// [`Error::InvalidValue`] when the count exceeds 255.
    pub fn with_fill(fill: &[u8]) -> Result<Self> {
        let count =
            broadcast_core::len::fit_u8(fill.len() + 1, "rtcp_padding_count").map_err(|e| {
                Error::InvalidValue(broadcast_core::error::InvalidValue::new(
                    e.field,
                    e.value,
                    "exceeds 8-bit RTCP padding count",
                ))
            })?;
        let mut octets = Vec::with_capacity(fill.len() + 1);
        octets.extend_from_slice(fill);
        octets.push(count);
        Ok(Self { octets })
    }

    /// The octets before the count octet: RFC 3550 §6.4.1 leaves their
    /// content unspecified, a sender normally writes zero.
    #[must_use]
    pub fn fill(&self) -> &[u8] {
        &self.octets[..self.octets.len().saturating_sub(1)]
    }

    /// Whether every fill octet is zero.
    #[must_use]
    pub fn is_zero_fill(&self) -> bool {
        self.fill().iter().all(|&octet| octet == 0)
    }

    /// The padding octets exactly as they travel on the wire, the count octet
    /// (last) included.
    #[must_use]
    pub fn octets(&self) -> &[u8] {
        &self.octets
    }

    /// The padding count: the value of the last (count) octet.
    #[must_use]
    pub fn count(&self) -> usize {
        self.octets.last().map_or(0, |&c| usize::from(c))
    }

    /// Read the trailing padding of a packet whose `P` bit is set. `body` is
    /// everything after the common header; its last `count` octets are the
    /// padding. Returns `None` when the `P` bit is clear.
    fn from_wire(body: &[u8], padding: bool, what: &'static str) -> Result<Option<Self>> {
        if !padding {
            return Ok(None);
        }
        if body.is_empty() {
            return Err(Error::BufferTooShort(
                broadcast_core::error::BufferTooShort::new(1, 0, what),
            ));
        }
        let count = padding_count(body).map_err(|e| {
            Error::InvalidValue(broadcast_core::error::InvalidValue::new(
                "rtcp_padding_count",
                e.count as u64,
                "must be nonzero and no larger than the packet body",
            ))
        })?;
        Ok(Some(Self {
            octets: body[body.len() - count..].to_vec(),
        }))
    }
}

impl core::fmt::Debug for RtcpPadding {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RtcpPadding")
            .field("count", &self.count())
            .finish()
    }
}

/// Split a packet body (everything after the common header) into the region
/// before its trailing padding and the padding octets themselves, per RFC 3550
/// §6.4.1: the padding's count octet names how many trailing octets are the
/// padding, itself included. Per-type alignment checks run on the returned
/// unpadded region, not on the padding octets.
fn split_padding<'a>(
    body: &'a [u8],
    padding: Option<&RtcpPadding>,
    _what: &'static str,
) -> Result<(&'a [u8], Option<RtcpPadding>)> {
    let Some(padding) = padding else {
        return Ok((body, None));
    };
    if padding.octets.len() > body.len() {
        return Err(Error::InvalidValue(
            broadcast_core::error::InvalidValue::new(
                "rtcp_padding_count",
                padding.octets.len() as u64,
                "larger than the packet body",
            ),
        ));
    }
    let unpadded = &body[..body.len() - padding.octets.len()];
    Ok((unpadded, Some(padding.clone())))
}

// ---------------------------------------------------------------------------
// RtcpPacketType — the PT byte, typed
// ---------------------------------------------------------------------------

/// The RTCP packet type carried in the common header `PT` byte (RFC 3550 §6).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum RtcpPacketType {
    /// Sender Report (PT 200).
    SenderReport,
    /// Receiver Report (PT 201).
    ReceiverReport,
    /// Source Description (PT 202).
    SourceDescription,
    /// Goodbye (PT 203).
    Bye,
    /// Application-defined (PT 204).
    App,
    /// Transport-layer feedback (PT 205, RFC 4585 §6.1).
    TransportFeedback,
    /// A packet type outside the set this crate types.
    Unknown(u8),
}

impl RtcpPacketType {
    /// Decode the wire `PT` byte.
    pub fn from_pt(pt: u8) -> Self {
        match pt {
            PT_SENDER_REPORT => RtcpPacketType::SenderReport,
            PT_RECEIVER_REPORT => RtcpPacketType::ReceiverReport,
            PT_SOURCE_DESCRIPTION => RtcpPacketType::SourceDescription,
            PT_BYE => RtcpPacketType::Bye,
            PT_APP => RtcpPacketType::App,
            PT_RTPFB => RtcpPacketType::TransportFeedback,
            other => RtcpPacketType::Unknown(other),
        }
    }

    /// The wire `PT` byte for this packet type.
    pub fn pt(&self) -> u8 {
        match self {
            RtcpPacketType::SenderReport => PT_SENDER_REPORT,
            RtcpPacketType::ReceiverReport => PT_RECEIVER_REPORT,
            RtcpPacketType::SourceDescription => PT_SOURCE_DESCRIPTION,
            RtcpPacketType::Bye => PT_BYE,
            RtcpPacketType::App => PT_APP,
            RtcpPacketType::TransportFeedback => PT_RTPFB,
            RtcpPacketType::Unknown(pt) => *pt,
        }
    }

    /// Spec token for this packet type.
    pub fn name(&self) -> &'static str {
        match self {
            RtcpPacketType::SenderReport => "SR",
            RtcpPacketType::ReceiverReport => "RR",
            RtcpPacketType::SourceDescription => "SDES",
            RtcpPacketType::Bye => "BYE",
            RtcpPacketType::App => "APP",
            RtcpPacketType::TransportFeedback => "RTPFB",
            RtcpPacketType::Unknown(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(RtcpPacketType, Unknown);

// ---------------------------------------------------------------------------
// Common header (RFC 3550 §6.1 / §6.4.1)
// ---------------------------------------------------------------------------

/// The 4-byte RTCP common header shared by every packet type (RFC 3550 §6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct CommonHeader {
    /// The `P` (padding) bit.
    pub padding: bool,
    /// The `RC`/`SC` 5-bit count (report count for SR/RR, source count for
    /// SDES/BYE, subtype for APP).
    pub count: u8,
    /// The `PT` (packet type) byte.
    pub packet_type: u8,
    /// The `length` field: packet size in 32-bit words **minus one**.
    pub length: u16,
}

impl CommonHeader {
    /// Build a header from decoded fields (`V=2`, `P=0`).
    #[must_use]
    pub fn new(count: u8, packet_type: u8, length_words_minus_one: u16) -> Self {
        Self {
            padding: false,
            count,
            packet_type,
            length: length_words_minus_one,
        }
    }

    /// Parse the common header at the front of `bytes`, validating the version
    /// field.
    ///
    /// # Errors
    ///
    /// [`Error::BufferTooShort`] for fewer than four bytes and
    /// [`Error::InvalidValue`] (`rtcp_version`) for a version other than 2.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        need_in(bytes, RTCP_HEADER_LEN, "RTCP common header")?;
        let version = bytes[VERSION_OFFSET] >> VERSION_SHIFT;
        if version != RTCP_VERSION {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "rtcp_version",
                    version as u64,
                    "must be 2",
                ),
            ));
        }
        Ok(Self {
            padding: bytes[VERSION_OFFSET] & RTCP_PADDING_MASK != 0,
            count: bytes[VERSION_OFFSET] & RTCP_COUNT_MASK,
            packet_type: bytes[PACKET_TYPE_OFFSET],
            length: broadcast_core::wire::Reader::at(bytes, LENGTH_OFFSET).u16("RTCP length")?,
        })
    }

    /// The total on-the-wire byte length of the packet this header describes:
    /// `(length + 1) * 4`.
    #[must_use]
    pub fn total_len(&self) -> usize {
        (self.length as usize + 1) * WORD_LEN
    }

    /// Write the 4-byte header (`V=2`, given `P`/count/PT/length) to the front
    /// of `buf`, which must hold at least four bytes.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidValue`] when `count` does not fit the 5-bit field.
    pub fn write(&self, buf: &mut [u8]) -> Result<()> {
        if self.count > RTCP_COUNT_MASK {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "rtcp_count",
                    u64::from(self.count),
                    "exceeds the 5-bit RC/SC/subtype field maximum (31)",
                ),
            ));
        }
        buf[VERSION_OFFSET] =
            RTCP_VERSION_FIELD | (if self.padding { RTCP_PADDING_MASK } else { 0 }) | self.count;
        buf[PACKET_TYPE_OFFSET] = self.packet_type;
        buf[LENGTH_OFFSET..RTCP_HEADER_LEN].copy_from_slice(&self.length.to_be_bytes());
        Ok(())
    }
}

/// Compute the header `length` field (32-bit words − 1) for a body whose total
/// serialized length (header included) is `total_len` bytes. `total_len` is a
/// multiple of 4 for every RTCP packet this codec emits.
///
/// Returns [`Error::InvalidValue`] if the packet is too large for the 16-bit
/// `length` field to represent (more than `0x1_0000` 32-bit words, i.e. 256 KiB).
fn length_words_minus_one(total_len: usize) -> Result<u16> {
    let words = (total_len / WORD_LEN).saturating_sub(1);
    u16::try_from(words).map_err(|_| {
        Error::InvalidValue(broadcast_core::error::InvalidValue::new(
            "rtcp_length",
            total_len as u64,
            "packet exceeds the 16-bit RTCP length field (max 262140 bytes)",
        ))
    })
}

// ---------------------------------------------------------------------------
// ReportBlock (RFC 3550 §6.4.1)
// ---------------------------------------------------------------------------

/// A reception report block (RFC 3550 §6.4.1, 24 bytes). Carried by both SR and
/// RR, one per reported source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct ReportBlock {
    /// SSRC of the source this block reports on.
    pub ssrc: Ssrc,
    /// Fraction of packets lost since the previous report (8.8 fixed-point num).
    pub fraction_lost: u8,
    /// Cumulative number of packets lost — a 24-bit **signed** value.
    pub cumulative_lost: i32,
    /// Extended highest sequence number received.
    pub ext_highest_seq: ExtendedSeqNo,
    /// Interarrival jitter estimate.
    pub jitter: u32,
    /// Last SR timestamp (middle 32 bits of the sender's NTP time), or 0.
    pub lsr: u32,
    /// Delay since last SR, in units of 1/65536 s, or 0.
    pub dlsr: u32,
}

impl ReportBlock {
    /// Sign-extend a 24-bit `cumulative_lost` field to `i32`.
    fn decode_cumulative_lost(raw: u32) -> i32 {
        // raw is a 24-bit two's-complement value; extend the sign bit (bit 23).
        const SIGN_BIT: u32 = 1 << 23;
        if raw & SIGN_BIT != 0 {
            (raw | LOST_SIGN_EXTEND_MASK) as i32
        } else {
            raw as i32
        }
    }

    /// Encode a signed `cumulative_lost` back to its 24-bit field.
    ///
    /// The field is a 24-bit two's-complement value (`-0x80_0000..=0x7F_FFFF`);
    /// anything outside that range is an error rather than silently wrapped
    /// into a different loss count (#1129).
    fn encode_cumulative_lost(&self) -> Result<u32> {
        const MIN: i32 = -0x80_0000;
        const MAX: i32 = 0x7F_FFFF;
        if !(MIN..=MAX).contains(&self.cumulative_lost) {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "cumulative_lost",
                    i64::from(self.cumulative_lost) as u64,
                    "outside the 24-bit signed range -8388608..=8388607",
                ),
            ));
        }
        Ok((self.cumulative_lost as u32) & LOST_FIELD_MASK)
    }
}

impl<'a> Parse<'a> for ReportBlock {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        need_in(bytes, REPORT_BLOCK_LEN, "RTCP report block")?;
        let ssrc = Ssrc::new(broadcast_core::wire::Reader::at(bytes, 0).u32("report block ssrc")?);
        let fraction_lost = bytes[RB_FRACTION_LOST_OFFSET];
        let mut cumulative = [0_u8; WORD_LEN];
        cumulative[WORD_LEN - LOST_FIELD_LEN..].copy_from_slice(
            &bytes[RB_CUMULATIVE_LOST_OFFSET..RB_CUMULATIVE_LOST_OFFSET + LOST_FIELD_LEN],
        );
        let cumulative_raw = u32::from_be_bytes(cumulative);
        Ok(ReportBlock {
            ssrc,
            fraction_lost,
            cumulative_lost: ReportBlock::decode_cumulative_lost(cumulative_raw),
            ext_highest_seq: ExtendedSeqNo::new(
                broadcast_core::wire::Reader::at(bytes, RB_EXT_HIGHEST_SEQ_OFFSET)
                    .u32("report block ext seq")?,
            ),
            jitter: broadcast_core::wire::Reader::at(bytes, RB_JITTER_OFFSET)
                .u32("report block jitter")?,
            lsr: broadcast_core::wire::Reader::at(bytes, RB_LSR_OFFSET).u32("report block lsr")?,
            dlsr: broadcast_core::wire::Reader::at(bytes, RB_DLSR_OFFSET)
                .u32("report block dlsr")?,
        })
    }
}

impl Serialize for ReportBlock {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        REPORT_BLOCK_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, REPORT_BLOCK_LEN, "ReportBlock")?;
        buf[..RB_FRACTION_LOST_OFFSET].copy_from_slice(&self.ssrc.get().to_be_bytes());
        buf[RB_FRACTION_LOST_OFFSET] = self.fraction_lost;
        let cum = self.encode_cumulative_lost()?.to_be_bytes();
        buf[RB_CUMULATIVE_LOST_OFFSET..RB_EXT_HIGHEST_SEQ_OFFSET]
            .copy_from_slice(&cum[WORD_LEN - LOST_FIELD_LEN..]);
        buf[RB_EXT_HIGHEST_SEQ_OFFSET..RB_JITTER_OFFSET]
            .copy_from_slice(&self.ext_highest_seq.get().to_be_bytes());
        buf[RB_JITTER_OFFSET..RB_LSR_OFFSET].copy_from_slice(&self.jitter.to_be_bytes());
        buf[RB_LSR_OFFSET..RB_DLSR_OFFSET].copy_from_slice(&self.lsr.to_be_bytes());
        buf[RB_DLSR_OFFSET..REPORT_BLOCK_LEN].copy_from_slice(&self.dlsr.to_be_bytes());
        Ok(REPORT_BLOCK_LEN)
    }
}

/// Parse `count` back-to-back report blocks from `bytes`.
fn parse_report_blocks(bytes: &[u8], count: usize) -> Result<Vec<ReportBlock>> {
    let mut blocks = Vec::with_capacity(count);
    let mut off = 0;
    for _ in 0..count {
        let end = off + REPORT_BLOCK_LEN;
        need_in(bytes, end, "RTCP report blocks")?;
        blocks.push(ReportBlock::parse(&bytes[off..end])?);
        off = end;
    }
    Ok(blocks)
}

/// Validate that profile-specific extension bytes are a whole number of
/// 32-bit words (RFC 3550 §6.4.1/§6.4.2: the packet length is in words).
fn check_profile_extensions(ext: &[u8]) -> Result<()> {
    if !ext.len().is_multiple_of(WORD_LEN) {
        return Err(Error::InvalidValue(
            broadcast_core::error::InvalidValue::new(
                "profile_extensions_len",
                ext.len() as u64,
                "must be a multiple of 4 bytes (32-bit words)",
            ),
        ));
    }
    Ok(())
}

/// Validate a report-block list fits the 5-bit `RC` count field.
fn check_report_count(blocks: &[ReportBlock]) -> Result<u8> {
    if blocks.len() > MAX_COUNT {
        return Err(Error::InvalidValue(
            broadcast_core::error::InvalidValue::new(
                "rtcp_report_count",
                blocks.len() as u64,
                "exceeds 5-bit RC field",
            ),
        ));
    }
    Ok(blocks.len() as u8)
}

// ---------------------------------------------------------------------------
// SenderReport (RFC 3550 §6.4.1, PT 200)
// ---------------------------------------------------------------------------

/// RTCP Sender Report (RFC 3550 §6.4.1, PT 200).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct SenderReport {
    /// SSRC of the sender originating this report.
    pub ssrc: Ssrc,
    /// NTP timestamp, most significant word (integer seconds).
    pub ntp_msw: u32,
    /// NTP timestamp, least significant word (fractional seconds).
    pub ntp_lsw: u32,
    /// RTP timestamp corresponding to the NTP wall-clock time.
    pub rtp_timestamp: u32,
    /// Sender's cumulative packet count.
    pub packet_count: u32,
    /// Sender's cumulative octet count.
    pub octet_count: u32,
    /// Reception report blocks (`RC` of them).
    pub report_blocks: Vec<ReportBlock>,
    /// Profile-specific extensions (RFC 3550 §6.4.1): the bytes after the
    /// report blocks, retained verbatim. Must be a multiple of 4 bytes.
    pub profile_extensions: Vec<u8>,
    /// The trailing `P` (padding) octets, `None` when the packet carries none
    /// (RFC 3550 §6.4.1).
    pub padding: Option<RtcpPadding>,
}

impl SenderReport {
    /// Build an SR with no profile-specific extensions and no padding.
    pub fn new(
        ssrc: Ssrc,
        ntp_msw: u32,
        ntp_lsw: u32,
        rtp_timestamp: u32,
        packet_count: u32,
        octet_count: u32,
        report_blocks: Vec<ReportBlock>,
    ) -> Self {
        SenderReport {
            ssrc,
            ntp_msw,
            ntp_lsw,
            rtp_timestamp,
            packet_count,
            octet_count,
            report_blocks,
            profile_extensions: Vec::new(),
            padding: None,
        }
    }

    /// Set the profile-specific extension bytes (RFC 3550 §6.4.1).
    #[must_use]
    pub fn with_profile_extensions(mut self, ext: Vec<u8>) -> Self {
        self.profile_extensions = ext;
        self
    }

    /// Set the trailing padding octets (RFC 3550 §6.4.1).
    #[must_use]
    pub fn with_padding(mut self, padding: RtcpPadding) -> Self {
        self.padding = Some(padding);
        self
    }
}

impl<'a> Parse<'a> for SenderReport {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let hdr = CommonHeader::parse(bytes)?;
        if hdr.packet_type != PT_SENDER_REPORT {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "rtcp_pt",
                    hdr.packet_type as u64,
                    "expected SR (200)",
                ),
            ));
        }
        let total = hdr.total_len();
        need_in(bytes, total, "RTCP SR")?;
        let padding = RtcpPadding::from_wire(
            &bytes[RTCP_HEADER_LEN..total],
            hdr.padding,
            "RTCP SR padding",
        )?;
        let (body, padding) = split_padding(
            &bytes[RTCP_HEADER_LEN..total],
            padding.as_ref(),
            "RTCP SR padding",
        )?;
        need_in(body, WORD_LEN + SR_SENDER_INFO_LEN, "RTCP SR sender info")?;
        let ssrc =
            Ssrc::new(broadcast_core::wire::Reader::at(body, SR_SSRC_OFFSET).u32("SR ssrc")?);
        let ntp_msw =
            broadcast_core::wire::Reader::at(body, SR_NTP_MSW_OFFSET).u32("SR ntp msw")?;
        let ntp_lsw =
            broadcast_core::wire::Reader::at(body, SR_NTP_LSW_OFFSET).u32("SR ntp lsw")?;
        let rtp_timestamp =
            broadcast_core::wire::Reader::at(body, SR_RTP_TIMESTAMP_OFFSET).u32("SR rtp ts")?;
        let packet_count = broadcast_core::wire::Reader::at(body, SR_PACKET_COUNT_OFFSET)
            .u32("SR packet count")?;
        let octet_count =
            broadcast_core::wire::Reader::at(body, SR_OCTET_COUNT_OFFSET).u32("SR octet count")?;
        let blocks_off = WORD_LEN + SR_SENDER_INFO_LEN;
        let report_blocks = parse_report_blocks(&body[blocks_off..], hdr.count as usize)?;
        let ext_off = blocks_off + report_blocks.len() * REPORT_BLOCK_LEN;
        let profile_extensions = body[ext_off..].to_vec();
        check_profile_extensions(&profile_extensions)?;
        Ok(SenderReport {
            ssrc,
            ntp_msw,
            ntp_lsw,
            rtp_timestamp,
            packet_count,
            octet_count,
            report_blocks,
            profile_extensions,
            padding,
        })
    }
}

impl Serialize for SenderReport {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        RTCP_HEADER_LEN
            + WORD_LEN
            + SR_SENDER_INFO_LEN
            + self.report_blocks.len() * REPORT_BLOCK_LEN
            + self.profile_extensions.len()
            + self.padding.as_ref().map_or(0, |p| p.octets().len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "SenderReport")?;
        let rc = check_report_count(&self.report_blocks)?;
        if self.padding.is_none() {
            check_profile_extensions(&self.profile_extensions)?;
        }
        let mut hdr = CommonHeader::new(rc, PT_SENDER_REPORT, length_words_minus_one(len)?);
        hdr.padding = self.padding.is_some();
        hdr.write(&mut buf[0..RTCP_HEADER_LEN])?;
        let mut off = RTCP_HEADER_LEN;
        buf[off + SR_SSRC_OFFSET..off + SR_NTP_MSW_OFFSET]
            .copy_from_slice(&self.ssrc.get().to_be_bytes());
        buf[off + SR_NTP_MSW_OFFSET..off + SR_NTP_LSW_OFFSET]
            .copy_from_slice(&self.ntp_msw.to_be_bytes());
        buf[off + SR_NTP_LSW_OFFSET..off + SR_RTP_TIMESTAMP_OFFSET]
            .copy_from_slice(&self.ntp_lsw.to_be_bytes());
        buf[off + SR_RTP_TIMESTAMP_OFFSET..off + SR_PACKET_COUNT_OFFSET]
            .copy_from_slice(&self.rtp_timestamp.to_be_bytes());
        buf[off + SR_PACKET_COUNT_OFFSET..off + SR_OCTET_COUNT_OFFSET]
            .copy_from_slice(&self.packet_count.to_be_bytes());
        buf[off + SR_OCTET_COUNT_OFFSET..off + WORD_LEN + SR_SENDER_INFO_LEN]
            .copy_from_slice(&self.octet_count.to_be_bytes());
        off += WORD_LEN + SR_SENDER_INFO_LEN;
        for block in &self.report_blocks {
            block.serialize_into(&mut buf[off..off + REPORT_BLOCK_LEN])?;
            off += REPORT_BLOCK_LEN;
        }
        buf[off..off + self.profile_extensions.len()].copy_from_slice(&self.profile_extensions);
        off += self.profile_extensions.len();
        if let Some(padding) = &self.padding {
            buf[off..off + padding.octets().len()].copy_from_slice(padding.octets());
        }
        Ok(len)
    }
}

// ---------------------------------------------------------------------------
// ReceiverReport (RFC 3550 §6.4.2, PT 201)
// ---------------------------------------------------------------------------

/// RTCP Receiver Report (RFC 3550 §6.4.2, PT 201).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct ReceiverReport {
    /// SSRC of the packet sender originating this report.
    pub ssrc: Ssrc,
    /// Reception report blocks (`RC` of them).
    pub report_blocks: Vec<ReportBlock>,
    /// Profile-specific extensions (RFC 3550 §6.4.2): the bytes after the
    /// report blocks, retained verbatim. Must be a multiple of 4 bytes.
    pub profile_extensions: Vec<u8>,
    /// The trailing `P` (padding) octets, `None` when the packet carries none
    /// (RFC 3550 §6.4.2).
    pub padding: Option<RtcpPadding>,
}

impl ReceiverReport {
    /// Build an RR with no profile-specific extensions and no padding.
    pub fn new(ssrc: Ssrc, report_blocks: Vec<ReportBlock>) -> Self {
        ReceiverReport {
            ssrc,
            report_blocks,
            profile_extensions: Vec::new(),
            padding: None,
        }
    }

    /// Set the profile-specific extension bytes (RFC 3550 §6.4.2).
    #[must_use]
    pub fn with_profile_extensions(mut self, ext: Vec<u8>) -> Self {
        self.profile_extensions = ext;
        self
    }

    /// Set the trailing padding octets (RFC 3550 §6.4.2).
    #[must_use]
    pub fn with_padding(mut self, padding: RtcpPadding) -> Self {
        self.padding = Some(padding);
        self
    }
}

impl<'a> Parse<'a> for ReceiverReport {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let hdr = CommonHeader::parse(bytes)?;
        if hdr.packet_type != PT_RECEIVER_REPORT {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "rtcp_pt",
                    hdr.packet_type as u64,
                    "expected RR (201)",
                ),
            ));
        }
        let total = hdr.total_len();
        need_in(bytes, total, "RTCP RR")?;
        let padding = RtcpPadding::from_wire(
            &bytes[RTCP_HEADER_LEN..total],
            hdr.padding,
            "RTCP RR padding",
        )?;
        let (body, padding) = split_padding(
            &bytes[RTCP_HEADER_LEN..total],
            padding.as_ref(),
            "RTCP RR padding",
        )?;
        let ssrc = Ssrc::new(broadcast_core::wire::Reader::at(body, 0).u32("RR ssrc")?);
        let report_blocks = parse_report_blocks(&body[WORD_LEN..], hdr.count as usize)?;
        let ext_off = WORD_LEN + report_blocks.len() * REPORT_BLOCK_LEN;
        let profile_extensions = body[ext_off..].to_vec();
        check_profile_extensions(&profile_extensions)?;
        Ok(ReceiverReport {
            ssrc,
            report_blocks,
            profile_extensions,
            padding,
        })
    }
}

impl Serialize for ReceiverReport {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        RTCP_HEADER_LEN
            + WORD_LEN
            + self.report_blocks.len() * REPORT_BLOCK_LEN
            + self.profile_extensions.len()
            + self.padding.as_ref().map_or(0, |p| p.octets().len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "ReceiverReport")?;
        let rc = check_report_count(&self.report_blocks)?;
        if self.padding.is_none() {
            check_profile_extensions(&self.profile_extensions)?;
        }
        let mut hdr = CommonHeader::new(rc, PT_RECEIVER_REPORT, length_words_minus_one(len)?);
        hdr.padding = self.padding.is_some();
        hdr.write(&mut buf[0..RTCP_HEADER_LEN])?;
        let mut off = RTCP_HEADER_LEN;
        buf[off..off + WORD_LEN].copy_from_slice(&self.ssrc.get().to_be_bytes());
        off += WORD_LEN;
        for block in &self.report_blocks {
            block.serialize_into(&mut buf[off..off + REPORT_BLOCK_LEN])?;
            off += REPORT_BLOCK_LEN;
        }
        buf[off..off + self.profile_extensions.len()].copy_from_slice(&self.profile_extensions);
        off += self.profile_extensions.len();
        if let Some(padding) = &self.padding {
            buf[off..off + padding.octets().len()].copy_from_slice(padding.octets());
        }
        Ok(len)
    }
}

// ---------------------------------------------------------------------------
// SourceDescription (RFC 3550 §6.5, PT 202)
// ---------------------------------------------------------------------------

/// SDES item type (RFC 3550 §6.5). Byte-valued; type 0 is the item terminator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum SdesItemType {
    /// Canonical end-point identifier (CNAME = 1).
    CName,
    /// User name (NAME = 2).
    Name,
    /// Electronic mail address (EMAIL = 3).
    Email,
    /// Phone number (PHONE = 4).
    Phone,
    /// Geographic location (LOC = 5).
    Loc,
    /// Application / tool name+version (TOOL = 6).
    Tool,
    /// Notice / status (NOTE = 7).
    Note,
    /// Private extension (PRIV = 8).
    Priv,
    /// A type outside the RFC 3550 §6.5 set (never the 0 terminator).
    Unknown(u8),
}

/// SDES item type value: CNAME (RFC 3550 §6.5.1).
pub const SDES_CNAME: u8 = 1;
/// SDES item type value: NAME (RFC 3550 §6.5.2).
pub const SDES_NAME: u8 = 2;
/// SDES item type value: EMAIL (RFC 3550 §6.5.3).
pub const SDES_EMAIL: u8 = 3;
/// SDES item type value: PHONE (RFC 3550 §6.5.4).
pub const SDES_PHONE: u8 = 4;
/// SDES item type value: LOC (RFC 3550 §6.5.5).
pub const SDES_LOC: u8 = 5;
/// SDES item type value: TOOL (RFC 3550 §6.5.6).
pub const SDES_TOOL: u8 = 6;
/// SDES item type value: NOTE (RFC 3550 §6.5.7).
pub const SDES_NOTE: u8 = 7;
/// SDES item type value: PRIV (RFC 3550 §6.5.8).
pub const SDES_PRIV: u8 = 8;
/// SDES chunk item-list terminator (RFC 3550 §6.5).
const SDES_TERMINATOR: u8 = 0;

impl SdesItemType {
    /// Decode the wire item-type byte.
    pub fn from_type(t: u8) -> Self {
        match t {
            SDES_CNAME => SdesItemType::CName,
            SDES_NAME => SdesItemType::Name,
            SDES_EMAIL => SdesItemType::Email,
            SDES_PHONE => SdesItemType::Phone,
            SDES_LOC => SdesItemType::Loc,
            SDES_TOOL => SdesItemType::Tool,
            SDES_NOTE => SdesItemType::Note,
            SDES_PRIV => SdesItemType::Priv,
            other => SdesItemType::Unknown(other),
        }
    }

    /// The wire item-type byte.
    pub fn item_type(&self) -> u8 {
        match self {
            SdesItemType::CName => SDES_CNAME,
            SdesItemType::Name => SDES_NAME,
            SdesItemType::Email => SDES_EMAIL,
            SdesItemType::Phone => SDES_PHONE,
            SdesItemType::Loc => SDES_LOC,
            SdesItemType::Tool => SDES_TOOL,
            SdesItemType::Note => SDES_NOTE,
            SdesItemType::Priv => SDES_PRIV,
            SdesItemType::Unknown(t) => *t,
        }
    }

    /// The item-type byte to write, rejecting a non-canonical value: the type-0
    /// terminator, or an `Unknown` carrying a defined code (RFC 3550 §6.5).
    fn wire_type(&self) -> Result<u8> {
        match self {
            SdesItemType::Unknown(0) => Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "sdes_item_type",
                    0,
                    "item type 0 is the chunk terminator and cannot be carried as an item",
                ),
            )),
            _ if matches!(self, SdesItemType::Unknown(c) if *c != 0 && SdesItemType::from_type(*c) != *self) => {
                Err(Error::InvalidValue(
                    broadcast_core::error::InvalidValue::new(
                        "sdes_item_type",
                        self.item_type() as u64,
                        "Unknown must carry a code outside the defined RFC 3550 set, \
                             not a defined type",
                    ),
                ))
            }
            other => Ok(other.item_type()),
        }
    }

    /// Spec token for this item type.
    pub fn name(&self) -> &'static str {
        match self {
            SdesItemType::CName => "CNAME",
            SdesItemType::Name => "NAME",
            SdesItemType::Email => "EMAIL",
            SdesItemType::Phone => "PHONE",
            SdesItemType::Loc => "LOC",
            SdesItemType::Tool => "TOOL",
            SdesItemType::Note => "NOTE",
            SdesItemType::Priv => "PRIV",
            SdesItemType::Unknown(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(SdesItemType, Unknown);

/// A single SDES item: a typed, length-prefixed text field (RFC 3550 §6.5).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SdesItem {
    /// The item type.
    pub item_type: SdesItemType,
    /// The item text (up to 255 bytes; UTF-8 per §6.5).
    pub text: String,
}

/// An SDES chunk: an SSRC/CSRC plus its list of items (RFC 3550 §6.5).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SdesChunk {
    /// The SSRC or CSRC this chunk describes.
    pub source: u32,
    /// The chunk's items (in wire order), before the type-0 terminator.
    pub items: Vec<SdesItem>,
}

impl SdesChunk {
    /// On-the-wire byte length of this chunk **before** 32-bit padding:
    /// 4 (source) + Σ(2 + text.len()) + 1 (terminator).
    fn unpadded_len(&self) -> usize {
        WORD_LEN
            + self
                .items
                .iter()
                .map(|it| SDES_ITEM_HEADER_LEN + it.text.len())
                .sum::<usize>()
            + 1
    }

    /// Padded (32-bit-aligned) length of this chunk on the wire.
    fn padded_len(&self) -> usize {
        self.unpadded_len().div_ceil(WORD_LEN) * WORD_LEN
    }
}

/// RTCP Source Description (RFC 3550 §6.5, PT 202).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct SourceDescription {
    /// The chunks (`SC` of them), one per described source.
    pub chunks: Vec<SdesChunk>,
    /// The trailing `P` (padding) octets, `None` when the packet carries none
    /// (RFC 3550 §6.5).
    pub padding: Option<RtcpPadding>,
}

impl<'a> Parse<'a> for SourceDescription {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let hdr = CommonHeader::parse(bytes)?;
        if hdr.packet_type != PT_SOURCE_DESCRIPTION {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "rtcp_pt",
                    hdr.packet_type as u64,
                    "expected SDES (202)",
                ),
            ));
        }
        let total = hdr.total_len();
        need_in(bytes, total, "RTCP SDES")?;
        let padding = RtcpPadding::from_wire(
            &bytes[RTCP_HEADER_LEN..total],
            hdr.padding,
            "RTCP SDES padding",
        )?;
        let (body, padding) = split_padding(
            &bytes[RTCP_HEADER_LEN..total],
            padding.as_ref(),
            "RTCP SDES padding",
        )?;
        let mut chunks = Vec::with_capacity(hdr.count as usize);
        let mut off = 0;
        for _ in 0..hdr.count {
            let (chunk, consumed) = parse_sdes_chunk(&body[off..])?;
            chunks.push(chunk);
            off += consumed;
        }
        if off < body.len() {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "sdes_chunk_count",
                    hdr.count as u64,
                    "bytes remain after the declared chunk count",
                ),
            ));
        }
        Ok(SourceDescription { chunks, padding })
    }
}

/// Parse one SDES chunk starting at `bytes[0]`; return it and bytes consumed
/// (including the type-0 terminator and any 32-bit padding).
fn parse_sdes_chunk(bytes: &[u8]) -> Result<(SdesChunk, usize)> {
    let source = broadcast_core::wire::Reader::at(bytes, 0).u32("SDES chunk source")?;
    let mut off = WORD_LEN;
    let mut items = Vec::new();
    loop {
        let t = *bytes.get(off).ok_or(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(off + 1, bytes.len(), "SDES item type"),
        ))?;
        off += 1;
        if t == SDES_TERMINATOR {
            break;
        }
        let len = *bytes.get(off).ok_or(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(off + 1, bytes.len(), "SDES item length"),
        ))? as usize;
        off += 1;
        let end = off + len;
        let text_bytes = bytes.get(off..end).ok_or(Error::BufferTooShort(
            broadcast_core::error::BufferTooShort::new(end, bytes.len(), "SDES item text"),
        ))?;
        let text = core::str::from_utf8(text_bytes)
            .map(String::from)
            .map_err(|_| {
                Error::InvalidValue(broadcast_core::error::InvalidValue::new(
                    "sdes_item_text",
                    0,
                    "not valid UTF-8",
                ))
            })?;
        items.push(SdesItem {
            item_type: SdesItemType::from_type(t),
            text,
        });
        off = end;
    }
    let padded = off.div_ceil(WORD_LEN) * WORD_LEN;
    need_in(bytes, padded, "SDES chunk padding")?;
    Ok((SdesChunk { source, items }, padded))
}

impl Serialize for SourceDescription {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        RTCP_HEADER_LEN
            + self.chunks.iter().map(SdesChunk::padded_len).sum::<usize>()
            + self.padding.as_ref().map_or(0, |p| p.octets().len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "SourceDescription")?;
        if self.chunks.len() > MAX_COUNT {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "rtcp_source_count",
                    self.chunks.len() as u64,
                    "exceeds 5-bit SC field",
                ),
            ));
        }
        let mut hdr = CommonHeader::new(
            self.chunks.len() as u8,
            PT_SOURCE_DESCRIPTION,
            length_words_minus_one(len)?,
        );
        hdr.padding = self.padding.is_some();
        hdr.write(&mut buf[0..RTCP_HEADER_LEN])?;
        let mut off = RTCP_HEADER_LEN;
        for chunk in &self.chunks {
            let padded = chunk.padded_len();
            // Zero the whole chunk region first so padding bytes are 0.
            for b in buf[off..off + padded].iter_mut() {
                *b = 0;
            }
            buf[off + SDES_CHUNK_SOURCE_OFFSET..off + WORD_LEN]
                .copy_from_slice(&chunk.source.to_be_bytes());
            let mut io = off + WORD_LEN;
            for item in &chunk.items {
                if item.text.len() > u8::MAX as usize {
                    return Err(Error::InvalidValue(
                        broadcast_core::error::InvalidValue::new(
                            "sdes_item_len",
                            item.text.len() as u64,
                            "exceeds 8-bit SDES item length",
                        ),
                    ));
                }
                buf[io + SDES_ITEM_TYPE_OFFSET] = item.item_type.wire_type()?;
                buf[io + SDES_ITEM_LENGTH_OFFSET] = item.text.len() as u8;
                buf[io + SDES_ITEM_TEXT_OFFSET..io + SDES_ITEM_TEXT_OFFSET + item.text.len()]
                    .copy_from_slice(item.text.as_bytes());
                io += SDES_ITEM_HEADER_LEN + item.text.len();
            }
            // buf[io] terminator (already zeroed); remaining padding zeroed.
            off += padded;
        }
        if let Some(padding) = &self.padding {
            buf[off..off + padding.octets().len()].copy_from_slice(padding.octets());
        }
        Ok(len)
    }
}

// ---------------------------------------------------------------------------
// Bye (RFC 3550 §6.6, PT 203)
// ---------------------------------------------------------------------------

/// RTCP Goodbye (RFC 3550 §6.6, PT 203).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct Bye {
    /// The SSRC/CSRC sources leaving (`SC` of them).
    pub sources: Vec<u32>,
    /// Optional textual reason for leaving.
    pub reason: Option<String>,
    /// The trailing `P` (padding) octets, `None` when the packet carries none
    /// (RFC 3550 §6.6).
    pub padding: Option<RtcpPadding>,
}

impl Bye {
    /// Unpadded byte length of the reason field (length octet + text), if any.
    fn reason_unpadded_len(&self) -> usize {
        match &self.reason {
            Some(r) => 1 + r.len(),
            None => 0,
        }
    }
}

impl<'a> Parse<'a> for Bye {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let hdr = CommonHeader::parse(bytes)?;
        if hdr.packet_type != PT_BYE {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "rtcp_pt",
                    hdr.packet_type as u64,
                    "expected BYE (203)",
                ),
            ));
        }
        let total = hdr.total_len();
        need_in(bytes, total, "RTCP BYE")?;
        let padding = RtcpPadding::from_wire(
            &bytes[RTCP_HEADER_LEN..total],
            hdr.padding,
            "RTCP BYE padding",
        )?;
        let (body, padding) = split_padding(
            &bytes[RTCP_HEADER_LEN..total],
            padding.as_ref(),
            "RTCP BYE padding",
        )?;
        let sc = hdr.count as usize;
        need_in(body, sc * WORD_LEN, "RTCP BYE sources")?;
        let mut sources = Vec::with_capacity(sc);
        let mut off = 0;
        for _ in 0..sc {
            sources.push(broadcast_core::wire::Reader::at(body, off).u32("BYE source")?);
            off += WORD_LEN;
        }
        // Optional reason: a length octet + text, if any bytes remain.
        let reason = if off < body.len() {
            let len = body[off] as usize;
            off += 1;
            let end = off + len;
            need_in(body, end, "RTCP BYE reason text")?;
            let text = core::str::from_utf8(&body[off..end])
                .map(String::from)
                .map_err(|_| {
                    Error::InvalidValue(broadcast_core::error::InvalidValue::new(
                        "bye_reason",
                        0,
                        "not valid UTF-8",
                    ))
                })?;
            Some(text)
        } else {
            None
        };
        let bye = Bye {
            sources,
            reason,
            padding,
        };
        let mut again = alloc::vec![0u8; bye.serialized_len()];
        if bye.serialize_into(&mut again).is_err() || again[..] != bytes[..total] {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "bye_trailing_bytes",
                    (body.len() - off) as u64,
                    "bytes after the reason text that a BYE does not carry",
                ),
            ));
        }
        Ok(bye)
    }
}

impl Serialize for Bye {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        let raw = RTCP_HEADER_LEN
            + self.sources.len() * WORD_LEN
            + self.reason_unpadded_len()
            + self.padding.as_ref().map_or(0, |p| p.octets().len());
        if self.padding.is_some() {
            raw
        } else {
            raw.div_ceil(WORD_LEN) * WORD_LEN
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "Bye")?;
        if self.sources.len() > MAX_COUNT {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "rtcp_source_count",
                    self.sources.len() as u64,
                    "exceeds 5-bit SC field",
                ),
            ));
        }
        if let Some(r) = &self.reason
            && r.len() > u8::MAX as usize
        {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "bye_reason_len",
                    r.len() as u64,
                    "exceeds 8-bit reason length",
                ),
            ));
        }
        for b in buf[..len].iter_mut() {
            *b = 0;
        }
        let mut hdr = CommonHeader::new(
            self.sources.len() as u8,
            PT_BYE,
            length_words_minus_one(len)?,
        );
        hdr.padding = self.padding.is_some();
        hdr.write(&mut buf[0..RTCP_HEADER_LEN])?;
        let mut off = RTCP_HEADER_LEN;
        for src in &self.sources {
            buf[off..off + WORD_LEN].copy_from_slice(&src.to_be_bytes());
            off += WORD_LEN;
        }
        if let Some(r) = &self.reason {
            buf[off] = r.len() as u8;
            off += 1;
            buf[off..off + r.len()].copy_from_slice(r.as_bytes());
            off += r.len();
        }
        if let Some(padding) = &self.padding {
            buf[off..off + padding.octets().len()].copy_from_slice(padding.octets());
        }
        Ok(len)
    }
}

// ---------------------------------------------------------------------------
// App (RFC 3550 §6.7, PT 204)
// ---------------------------------------------------------------------------

/// RTCP Application-defined packet (RFC 3550 §6.7, PT 204).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct App {
    /// Application subtype (carried in the header's `RC` field, 5 bits).
    pub subtype: u8,
    /// SSRC/CSRC of the source.
    pub ssrc: Ssrc,
    /// The 4-byte ASCII application name.
    pub name: [u8; APP_NAME_LEN],
    /// Application-dependent data (must be a multiple of 4 bytes when the
    /// packet carries no padding; otherwise padding fills the last word).
    pub data: Vec<u8>,
    /// The trailing `P` (padding) octets, `None` when the packet carries none
    /// (RFC 3550 §6.7).
    pub padding: Option<RtcpPadding>,
}

impl App {
    /// Set the trailing padding octets (RFC 3550 §6.7).
    #[must_use]
    pub fn with_padding(mut self, padding: RtcpPadding) -> Self {
        self.padding = Some(padding);
        self
    }
}

impl<'a> Parse<'a> for App {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let hdr = CommonHeader::parse(bytes)?;
        if hdr.packet_type != PT_APP {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "rtcp_pt",
                    hdr.packet_type as u64,
                    "expected APP (204)",
                ),
            ));
        }
        let total = hdr.total_len();
        need_in(bytes, total, "RTCP APP")?;
        let padding = RtcpPadding::from_wire(
            &bytes[RTCP_HEADER_LEN..total],
            hdr.padding,
            "RTCP APP padding",
        )?;
        let (body, padding) = split_padding(
            &bytes[RTCP_HEADER_LEN..total],
            padding.as_ref(),
            "RTCP APP padding",
        )?;
        need_in(body, WORD_LEN + APP_NAME_LEN, "RTCP APP ssrc+name")?;
        let ssrc = Ssrc::new(broadcast_core::wire::Reader::at(body, 0).u32("APP ssrc")?);
        let mut name = [0u8; APP_NAME_LEN];
        name.copy_from_slice(&body[WORD_LEN..WORD_LEN + APP_NAME_LEN]);
        let data = body[WORD_LEN + APP_NAME_LEN..].to_vec();
        Ok(App {
            subtype: hdr.count,
            ssrc,
            name,
            data,
            padding,
        })
    }
}

impl Serialize for App {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        RTCP_HEADER_LEN
            + WORD_LEN
            + APP_NAME_LEN
            + self.data.len()
            + self.padding.as_ref().map_or(0, |p| p.octets().len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "App")?;
        if !len.is_multiple_of(WORD_LEN) {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "app_data_len",
                    self.data.len() as u64,
                    "APP data plus padding must be 32-bit aligned",
                ),
            ));
        }
        if self.subtype > RTCP_COUNT_MASK {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "app_subtype",
                    self.subtype as u64,
                    "exceeds 5-bit subtype field",
                ),
            ));
        }
        let mut hdr = CommonHeader::new(self.subtype, PT_APP, length_words_minus_one(len)?);
        hdr.padding = self.padding.is_some();
        hdr.write(&mut buf[0..RTCP_HEADER_LEN])?;
        let mut off = RTCP_HEADER_LEN;
        buf[off..off + WORD_LEN].copy_from_slice(&self.ssrc.get().to_be_bytes());
        off += WORD_LEN;
        buf[off..off + APP_NAME_LEN].copy_from_slice(&self.name);
        off += APP_NAME_LEN;
        buf[off..off + self.data.len()].copy_from_slice(&self.data);
        off += self.data.len();
        if let Some(padding) = &self.padding {
            buf[off..off + padding.octets().len()].copy_from_slice(padding.octets());
        }
        Ok(len)
    }
}

// ---------------------------------------------------------------------------
// RtcpPacket — the dispatch enum
// ---------------------------------------------------------------------------

/// Any single RTCP packet, dispatched by its common-header `PT` byte
/// (RFC 3550 §6).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum RtcpPacket {
    /// A Sender Report (PT 200).
    SenderReport(SenderReport),
    /// A Receiver Report (PT 201).
    ReceiverReport(ReceiverReport),
    /// A Source Description (PT 202).
    SourceDescription(SourceDescription),
    /// A Goodbye (PT 203).
    Bye(Bye),
    /// An Application-defined packet (PT 204).
    App(App),
    /// A transport-layer feedback packet (PT 205, RFC 4585 §6.1).
    TransportFeedback(TransportFeedback),
    /// A packet this crate keeps verbatim: a type it does not model (e.g.
    /// PSFB=206 [RFC 4585], XR=207 [RFC 3611]) or, inside a lenient compound
    /// packet, a modelled type whose body is malformed. Common header framing
    /// is generic to every RTCP packet, so this parses instead of rejecting
    /// the whole datagram, keeping the body opaque and round-tripping it
    /// byte-identical (RFC 5506 §4.1: Reduced-Size RTCP "allows any RTCP
    /// packet type"; #1071). Any `PT` may be carried, a typed one included.
    Unknown {
        /// The `PT` byte.
        packet_type: u8,
        /// The header's 5-bit `RC`/`SC`/subtype field, meaning unknown here.
        count: u8,
        /// The header's `P` (padding) bit, preserved verbatim: when set,
        /// the trailing padding octets are *kept inside* `payload` (this
        /// variant never interprets the body), so re-serializing is
        /// byte-identical to the input.
        padding: bool,
        /// The body after the common header, opaque (unknown layout),
        /// including any trailing padding octets (see `padding`).
        payload: Vec<u8>,
    },
}

impl RtcpPacket {
    /// The packet type of this packet.
    pub fn packet_type(&self) -> RtcpPacketType {
        match self {
            RtcpPacket::SenderReport(_) => RtcpPacketType::SenderReport,
            RtcpPacket::ReceiverReport(_) => RtcpPacketType::ReceiverReport,
            RtcpPacket::SourceDescription(_) => RtcpPacketType::SourceDescription,
            RtcpPacket::Bye(_) => RtcpPacketType::Bye,
            RtcpPacket::App(_) => RtcpPacketType::App,
            RtcpPacket::TransportFeedback(_) => RtcpPacketType::TransportFeedback,
            RtcpPacket::Unknown { packet_type, .. } => RtcpPacketType::from_pt(*packet_type),
        }
    }

    /// Spec token for this packet (`SR`/`RR`/`SDES`/`BYE`/`APP`).
    pub fn name(&self) -> &'static str {
        self.packet_type().name()
    }

    /// Whether this packet is a report (SR or RR) — the only valid *first*
    /// packet of a **full** compound packet (RFC 3550 §6.1). Reduced-Size
    /// RTCP (RFC 5506 §4.1) relaxes this; see [`CompoundPacket::parse`].
    fn is_report(&self) -> bool {
        matches!(
            self,
            RtcpPacket::SenderReport(_) | RtcpPacket::ReceiverReport(_)
        )
    }
}

broadcast_core::impl_spec_display!(RtcpPacket);

impl<'a> Parse<'a> for RtcpPacket {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let hdr = CommonHeader::parse(bytes)?;
        Ok(match RtcpPacketType::from_pt(hdr.packet_type) {
            RtcpPacketType::SenderReport => RtcpPacket::SenderReport(SenderReport::parse(bytes)?),
            RtcpPacketType::ReceiverReport => {
                RtcpPacket::ReceiverReport(ReceiverReport::parse(bytes)?)
            }
            RtcpPacketType::SourceDescription => {
                RtcpPacket::SourceDescription(SourceDescription::parse(bytes)?)
            }
            RtcpPacketType::Bye => RtcpPacket::Bye(Bye::parse(bytes)?),
            RtcpPacketType::App => RtcpPacket::App(App::parse(bytes)?),
            RtcpPacketType::TransportFeedback => {
                RtcpPacket::TransportFeedback(TransportFeedback::parse(bytes)?)
            }
            RtcpPacketType::Unknown(packet_type) => {
                let total = hdr.total_len();
                need_in(bytes, total, "RTCP packet (unrecognized PT)")?;
                RtcpPacket::Unknown {
                    packet_type,
                    count: hdr.count,
                    padding: hdr.padding,
                    payload: bytes[RTCP_HEADER_LEN..total].to_vec(),
                }
            }
        })
    }
}

impl Serialize for RtcpPacket {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            RtcpPacket::SenderReport(p) => p.serialized_len(),
            RtcpPacket::ReceiverReport(p) => p.serialized_len(),
            RtcpPacket::SourceDescription(p) => p.serialized_len(),
            RtcpPacket::Bye(p) => p.serialized_len(),
            RtcpPacket::App(p) => p.serialized_len(),
            RtcpPacket::TransportFeedback(p) => p.serialized_len(),
            RtcpPacket::Unknown { payload, .. } => RTCP_HEADER_LEN + payload.len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            RtcpPacket::SenderReport(p) => p.serialize_into(buf),
            RtcpPacket::ReceiverReport(p) => p.serialize_into(buf),
            RtcpPacket::SourceDescription(p) => p.serialize_into(buf),
            RtcpPacket::Bye(p) => p.serialize_into(buf),
            RtcpPacket::App(p) => p.serialize_into(buf),
            RtcpPacket::TransportFeedback(p) => p.serialize_into(buf),
            RtcpPacket::Unknown {
                packet_type,
                count,
                padding,
                payload,
            } => {
                let len = RTCP_HEADER_LEN + payload.len();
                need_out(buf, len, "RtcpPacket")?;
                if !len.is_multiple_of(WORD_LEN) {
                    return Err(Error::InvalidValue(
                        broadcast_core::error::InvalidValue::new(
                            "unknown_payload_len",
                            payload.len() as u64,
                            "RTCP packet payload must be 32-bit aligned",
                        ),
                    ));
                }
                if *count > RTCP_COUNT_MASK {
                    return Err(Error::InvalidValue(
                        broadcast_core::error::InvalidValue::new(
                            "unknown_count",
                            *count as u64,
                            "exceeds 5-bit RC/SC field",
                        ),
                    ));
                }
                let mut hdr = CommonHeader::new(*count, *packet_type, length_words_minus_one(len)?);
                hdr.padding = *padding;
                hdr.write(&mut buf[0..RTCP_HEADER_LEN])?;
                buf[RTCP_HEADER_LEN..len].copy_from_slice(payload);
                Ok(len)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// GenericNack (RFC 4585 §6.2.1, PT 205, FMT 1)
// ---------------------------------------------------------------------------

/// One Generic NACK feedback control information entry (RFC 4585 §6.2.1): the
/// sequence number of a lost packet and a bitmask of the 16 that follow it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct NackFci {
    /// The RTP sequence number of a lost packet.
    pub pid: u16,
    /// Bit *i* (1 to 16, least significant first) set means `pid + i` is also
    /// lost.
    pub blp: u16,
}

/// A Generic NACK (RFC 4585 §6.2.1): a transport-layer feedback packet
/// (RTPFB, PT 205, `FMT` 1) naming lost RTP packets of one media source.
///
/// Inside [`RtcpPacket`] it is the [`TransportFeedback::GenericNack`] variant.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct GenericNack {
    /// SSRC of the packet sender (the receiver asking for retransmission).
    pub sender_ssrc: Ssrc,
    /// SSRC of the media source whose packets were lost.
    pub media_ssrc: Ssrc,
    /// The feedback control information entries.
    pub entries: Vec<NackFci>,
    /// The trailing `P` (padding) octets, `None` when the packet carries none.
    pub padding: Option<RtcpPadding>,
}

impl<'a> Parse<'a> for GenericNack {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let hdr = CommonHeader::parse(bytes)?;
        if hdr.count != FMT_GENERIC_NACK {
            return Err(Error::InvalidFmt {
                expected: FMT_GENERIC_NACK,
                got: hdr.count,
            });
        }
        if hdr.packet_type != PT_RTPFB {
            return Err(Error::InvalidPacketType {
                expected: PT_RTPFB,
                got: hdr.packet_type,
            });
        }
        let total = hdr.total_len();
        need_in(bytes, total, "Generic NACK")?;
        need_in(&bytes[..total], GENERIC_NACK_FIXED_LEN, "Generic NACK")?;
        let end = if hdr.padding {
            total - padding_count(&bytes[RTCP_HEADER_LEN..total])?
        } else {
            total
        };
        need_in(&bytes[..end], GENERIC_NACK_FIXED_LEN, "Generic NACK")?;
        let fci = &bytes[GENERIC_NACK_FIXED_LEN..end];
        if hdr.padding && !fci.len().is_multiple_of(NACK_FCI_LEN) {
            return Err(Error::InvalidPaddingCount(PaddingCountError {
                count: total - end,
                body: total - RTCP_HEADER_LEN,
            }));
        }
        let padding = RtcpPadding::from_wire(
            &bytes[RTCP_HEADER_LEN..total],
            hdr.padding,
            "Generic NACK padding",
        )?;
        let entries = fci
            .chunks_exact(NACK_FCI_LEN)
            .map(|entry| NackFci {
                pid: u16::from_be_bytes([entry[0], entry[1]]),
                blp: u16::from_be_bytes([entry[NACK_BLP_OFFSET], entry[NACK_BLP_OFFSET + 1]]),
            })
            .collect();
        Ok(GenericNack {
            sender_ssrc: Ssrc::new(
                broadcast_core::wire::Reader::at(bytes, NACK_SENDER_SSRC_OFFSET)
                    .u32("NACK sender SSRC")?,
            ),
            media_ssrc: Ssrc::new(
                broadcast_core::wire::Reader::at(bytes, NACK_MEDIA_SSRC_OFFSET)
                    .u32("NACK media SSRC")?,
            ),
            entries,
            padding,
        })
    }
}

impl Serialize for GenericNack {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        GENERIC_NACK_FIXED_LEN
            + self.entries.len() * NACK_FCI_LEN
            + self.padding.as_ref().map_or(0, |p| p.octets().len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "GenericNack")?;
        if let Some(padding) = &self.padding
            && !padding.octets().len().is_multiple_of(WORD_LEN)
        {
            return Err(Error::InvalidPaddingCount(PaddingCountError {
                count: padding.octets().len(),
                body: len - padding.octets().len() - RTCP_HEADER_LEN,
            }));
        }
        let mut hdr = CommonHeader::new(FMT_GENERIC_NACK, PT_RTPFB, length_words_minus_one(len)?);
        hdr.padding = self.padding.is_some();
        hdr.write(&mut buf[..RTCP_HEADER_LEN])?;
        buf[NACK_SENDER_SSRC_OFFSET..NACK_MEDIA_SSRC_OFFSET]
            .copy_from_slice(&self.sender_ssrc.get().to_be_bytes());
        buf[NACK_MEDIA_SSRC_OFFSET..GENERIC_NACK_FIXED_LEN]
            .copy_from_slice(&self.media_ssrc.get().to_be_bytes());
        let mut off = GENERIC_NACK_FIXED_LEN;
        for entry in &self.entries {
            buf[off..off + NACK_BLP_OFFSET].copy_from_slice(&entry.pid.to_be_bytes());
            buf[off + NACK_BLP_OFFSET..off + NACK_FCI_LEN]
                .copy_from_slice(&entry.blp.to_be_bytes());
            off += NACK_FCI_LEN;
        }
        if let Some(padding) = &self.padding {
            buf[off..off + padding.octets().len()].copy_from_slice(padding.octets());
        }
        Ok(len)
    }
}

// ---------------------------------------------------------------------------
// TransportFeedback (RFC 4585 §6.1, PT 205)
// ---------------------------------------------------------------------------

/// A transport-layer feedback message of any `FMT` other than Generic NACK
/// (RFC 4585 §6.1): the common feedback header (`FMT`, the packet sender and
/// the media source) typed, the feedback control information opaque.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct OtherFeedback {
    /// The feedback message type (the header's 5-bit `FMT`).
    pub fmt: u8,
    /// SSRC of the packet sender.
    pub sender_ssrc: Ssrc,
    /// SSRC of the media source the feedback is about.
    pub media_ssrc: Ssrc,
    /// The feedback control information, uninterpreted.
    pub fci: Vec<u8>,
    /// The trailing `P` (padding) octets, `None` when the packet carries none.
    pub padding: Option<RtcpPadding>,
}

impl<'a> Parse<'a> for OtherFeedback {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let hdr = CommonHeader::parse(bytes)?;
        if hdr.packet_type != PT_RTPFB {
            return Err(Error::InvalidPacketType {
                expected: PT_RTPFB,
                got: hdr.packet_type,
            });
        }
        let total = hdr.total_len();
        need_in(bytes, total, "RTPFB")?;
        need_in(&bytes[..total], GENERIC_NACK_FIXED_LEN, "RTPFB")?;
        let padding =
            RtcpPadding::from_wire(&bytes[RTCP_HEADER_LEN..total], hdr.padding, "RTPFB padding")?;
        let end = total - padding.as_ref().map_or(0, |p| p.octets().len());
        need_in(&bytes[..end], GENERIC_NACK_FIXED_LEN, "RTPFB")?;
        Ok(OtherFeedback {
            fmt: hdr.count,
            sender_ssrc: Ssrc::new(
                broadcast_core::wire::Reader::at(bytes, NACK_SENDER_SSRC_OFFSET)
                    .u32("RTPFB sender SSRC")?,
            ),
            media_ssrc: Ssrc::new(
                broadcast_core::wire::Reader::at(bytes, NACK_MEDIA_SSRC_OFFSET)
                    .u32("RTPFB media SSRC")?,
            ),
            fci: bytes[GENERIC_NACK_FIXED_LEN..end].to_vec(),
            padding,
        })
    }
}

impl Serialize for OtherFeedback {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        GENERIC_NACK_FIXED_LEN
            + self.fci.len()
            + self.padding.as_ref().map_or(0, |p| p.octets().len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "OtherFeedback")?;
        if !len.is_multiple_of(WORD_LEN) {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "rtpfb_fci_len",
                    self.fci.len() as u64,
                    "RTPFB feedback plus padding must be 32-bit aligned",
                ),
            ));
        }
        if self.fmt > RTCP_COUNT_MASK {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "rtpfb_fmt",
                    u64::from(self.fmt),
                    "exceeds 5-bit FMT field",
                ),
            ));
        }
        let mut hdr = CommonHeader::new(self.fmt, PT_RTPFB, length_words_minus_one(len)?);
        hdr.padding = self.padding.is_some();
        hdr.write(&mut buf[..RTCP_HEADER_LEN])?;
        buf[NACK_SENDER_SSRC_OFFSET..NACK_MEDIA_SSRC_OFFSET]
            .copy_from_slice(&self.sender_ssrc.get().to_be_bytes());
        buf[NACK_MEDIA_SSRC_OFFSET..GENERIC_NACK_FIXED_LEN]
            .copy_from_slice(&self.media_ssrc.get().to_be_bytes());
        let mut off = GENERIC_NACK_FIXED_LEN;
        buf[off..off + self.fci.len()].copy_from_slice(&self.fci);
        off += self.fci.len();
        if let Some(padding) = &self.padding {
            buf[off..off + padding.octets().len()].copy_from_slice(padding.octets());
        }
        Ok(len)
    }
}

/// A transport-layer feedback packet (RFC 4585 §6.1, PT 205): Generic NACK
/// (`FMT` 1) typed, any other `FMT` as its typed header and opaque feedback
/// control information.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum TransportFeedback {
    /// A Generic NACK (RFC 4585 §6.2.1).
    GenericNack(GenericNack),
    /// Any other feedback message type.
    Other(OtherFeedback),
}

impl TransportFeedback {
    /// Spec token.
    pub fn name(&self) -> &'static str {
        match self {
            TransportFeedback::GenericNack(_) => "Generic NACK",
            TransportFeedback::Other(_) => "RTPFB",
        }
    }
}

broadcast_core::impl_spec_display!(TransportFeedback);

impl From<GenericNack> for TransportFeedback {
    fn from(nack: GenericNack) -> Self {
        TransportFeedback::GenericNack(nack)
    }
}

impl<'a> Parse<'a> for TransportFeedback {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let hdr = CommonHeader::parse(bytes)?;
        if hdr.packet_type == PT_RTPFB && hdr.count == FMT_GENERIC_NACK {
            GenericNack::parse(bytes).map(TransportFeedback::GenericNack)
        } else {
            OtherFeedback::parse(bytes).map(TransportFeedback::Other)
        }
    }
}

impl Serialize for TransportFeedback {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            TransportFeedback::GenericNack(p) => p.serialized_len(),
            TransportFeedback::Other(p) => p.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            TransportFeedback::GenericNack(p) => p.serialize_into(buf),
            TransportFeedback::Other(p) => p.serialize_into(buf),
        }
    }
}

// ---------------------------------------------------------------------------
// CompoundPacket (RFC 3550 §6.1)
// ---------------------------------------------------------------------------

/// A compound RTCP packet (RFC 3550 §6.1): a sequence of RTCP packets sent in a
/// single lower-layer datagram. The first packet **must** be a report (SR or
/// RR) — or, per RFC 5506 §4.1's Reduced-Size RTCP ("allows any RTCP packet
/// type"; #1071), a packet type this crate cannot itself frame as a recognized
/// non-report RFC 3550 §6 type (i.e. [`RtcpPacket::Unknown`], such as
/// RTPFB=205/PSFB=206 [RFC 4585] or XR=207 [RFC 3611]). A leading SDES/BYE/APP
/// is still rejected: that ordering is checkable from bytes alone and RFC 5506
/// does not license it. This is validated on both parse and serialize.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct CompoundPacket {
    /// The constituent packets, in wire order (first is SR/RR, or an
    /// unrecognized-PT Reduced-Size RTCP packet).
    pub packets: Vec<RtcpPacket>,
}

impl CompoundPacket {
    /// Build a compound packet, validating the §6.1 first-packet rule.
    pub fn new(packets: Vec<RtcpPacket>) -> Result<Self> {
        let cp = CompoundPacket { packets };
        cp.check_leading_report()?;
        Ok(cp)
    }

    /// Enforce RFC 3550 §6.1: a compound packet must start with SR or RR —
    /// relaxed per RFC 5506 §3.4.2 ("the payload type numbers for the
    /// (first) RTCP in the lower-layer datagram may differ from 200 or 201
    /// (SR or RR)") to also accept a leading packet of unrecognized PT.
    fn check_leading_report(&self) -> Result<()> {
        match self.packets.first() {
            Some(p)
                if p.is_report()
                    || matches!(
                        p,
                        RtcpPacket::Unknown { .. } | RtcpPacket::TransportFeedback(_)
                    ) =>
            {
                Ok(())
            }
            Some(_) => Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "rtcp_compound",
                    self.packets[0].packet_type().pt() as u64,
                    "compound packet must begin with SR, RR, or an unrecognized-PT \
                         Reduced-Size RTCP packet (RFC 3550 §6.1 / RFC 5506 §4.1)",
                ),
            )),
            None => Err(Error::InvalidInput("empty RTCP compound packet")),
        }
    }
}

impl CompoundPacket {
    /// The sub-packets of a compound packet, framed by their common headers
    /// and nothing else: no body is interpreted, so a caller that models only
    /// some packet types keeps the rest verbatim.
    #[must_use]
    pub fn sub_packets(bytes: &[u8]) -> SubPackets<'_> {
        SubPackets { rest: bytes }
    }
}

/// A compound packet parsed leniently, with the report of every sub-packet it
/// kept verbatim because it could not be typed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LenientCompound {
    /// The compound packet: every sub-packet in wire order, a malformed one as
    /// [`RtcpPacket::Unknown`].
    pub compound: CompoundPacket,
    /// One entry per sub-packet kept verbatim although its `PT` is modelled.
    pub damage: Vec<Damage>,
}

const SUB_PACKET_WHAT: &str = "RTCP sub-packet";

impl CompoundPacket {
    /// Parse a compound packet and refuse the whole of it when any sub-packet
    /// of a modelled type is malformed.
    ///
    /// # Errors
    ///
    /// A framing error, a malformed typed sub-packet, or a first packet that
    /// breaks the RFC 3550 §6.1 rule.
    pub fn parse_strict(bytes: &[u8]) -> Result<Self> {
        let packets = CompoundPacket::sub_packets(bytes)
            .map(|sub| RtcpPacket::parse(sub?.bytes()))
            .collect::<Result<Vec<_>>>()?;
        let cp = CompoundPacket { packets };
        cp.check_leading_report()?;
        Ok(cp)
    }

    /// Parse a compound packet, keeping every sub-packet that is malformed (or
    /// whose typed form would not serialize back to the same bytes) as an
    /// [`RtcpPacket::Unknown`] at its position and reporting it, so that
    /// `serialize(parse(bytes)) == bytes` for everything this accepts.
    ///
    /// # Errors
    ///
    /// A sub-packet that cannot be framed (its common header is cut short, its
    /// length overruns the input, its version is not 2), or a first packet
    /// that breaks the RFC 3550 §6.1 rule.
    pub fn parse_lenient(bytes: &[u8]) -> Result<LenientCompound> {
        let mut packets = Vec::new();
        let mut damage = Vec::new();
        let mut offset = 0usize;
        for sub in CompoundPacket::sub_packets(bytes) {
            let sub = sub?;
            let framed = sub.bytes();
            let (packet, severity) = match RtcpPacket::parse(framed) {
                Ok(packet) if reserializes_to(&packet, framed) => (packet, None),
                Ok(_) => (verbatim(&sub), Some(Severity::Informational)),
                Err(_) => (verbatim(&sub), Some(Severity::Degraded)),
            };
            if let Some(severity) = severity {
                damage.push(
                    Damage::new(DamageKind::MetadataUninterpreted, severity, SUB_PACKET_WHAT)
                        .with_byte_range(ByteRange::new(offset as u64, framed.len() as u64)),
                );
            }
            offset += framed.len();
            packets.push(packet);
        }
        let compound = CompoundPacket { packets };
        compound.check_leading_report()?;
        Ok(LenientCompound { compound, damage })
    }
}

fn verbatim(sub: &SubPacket<'_>) -> RtcpPacket {
    let header = sub.header();
    RtcpPacket::Unknown {
        packet_type: header.packet_type,
        count: header.count,
        padding: header.padding,
        payload: sub.bytes()[RTCP_HEADER_LEN..].to_vec(),
    }
}

fn reserializes_to(packet: &RtcpPacket, bytes: &[u8]) -> bool {
    let mut out = alloc::vec![0u8; packet.serialized_len()];
    packet
        .serialize_into(&mut out)
        .is_ok_and(|written| out[..written] == *bytes)
}

impl<'a> Parse<'a> for CompoundPacket {
    type Error = Error;

    /// Lenient: [`CompoundPacket::parse_lenient`] without its report.
    fn parse(bytes: &'a [u8]) -> Result<Self> {
        CompoundPacket::parse_lenient(bytes).map(|parsed| parsed.compound)
    }
}

/// One framed sub-packet of a compound packet: its common header and its
/// bytes, header included (RFC 3550 §6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubPacket<'a> {
    header: CommonHeader,
    bytes: &'a [u8],
}

impl<'a> SubPacket<'a> {
    /// The common header.
    #[must_use]
    pub fn header(&self) -> CommonHeader {
        self.header
    }

    /// The whole sub-packet, common header and any padding included.
    #[must_use]
    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    /// The octets the `P` bit adds at the end, the count octet included; zero
    /// when `P` is clear (RFC 3550 §6.4.1).
    ///
    /// # Errors
    ///
    /// [`Error::InvalidPaddingCount`] when `P` is set and the count is zero or
    /// larger than the body.
    pub fn padding_len(&self) -> Result<usize> {
        if self.header.padding {
            Ok(padding_count(&self.bytes[RTCP_HEADER_LEN..])?)
        } else {
            Ok(0)
        }
    }

    /// The body: everything after the common header and before the padding.
    ///
    /// # Errors
    ///
    /// As [`padding_len`](Self::padding_len).
    pub fn body(&self) -> Result<&'a [u8]> {
        Ok(&self.bytes[RTCP_HEADER_LEN..self.bytes.len() - self.padding_len()?])
    }

    /// The padding octets before the count octet, which a caller preserving
    /// the sub-packet writes back; empty when `P` is clear.
    ///
    /// # Errors
    ///
    /// As [`padding_len`](Self::padding_len).
    pub fn padding_fill(&self) -> Result<&'a [u8]> {
        let padding = self.padding_len()?;
        if padding == 0 {
            return Ok(&[]);
        }
        let end = self.bytes.len();
        Ok(&self.bytes[end - padding..end - 1])
    }
}

/// Write one sub-packet verbatim: the common header for `count` and
/// `packet_type`, then `body`, then `padding_fill` and its count octet when the
/// fill is not empty (the `P` bit follows). Returns the bytes written.
///
/// # Errors
///
/// [`Error::OutputBufferTooSmall`] for a short `buf`, and
/// [`Error::InvalidValue`] for a `count` past its 5 bits, a total that is not a
/// whole number of 32-bit words, a padding count past one octet, or a length
/// past the 16-bit length field.
pub fn write_sub_packet(
    buf: &mut [u8],
    count: u8,
    packet_type: u8,
    body: &[u8],
    padding_fill: &[u8],
) -> Result<usize> {
    let padding = if padding_fill.is_empty() {
        0
    } else {
        padding_fill.len() + 1
    };
    let total = RTCP_HEADER_LEN + body.len() + padding;
    need_out(buf, total, "write_sub_packet")?;
    if count > RTCP_COUNT_MASK {
        return Err(Error::InvalidValue(
            broadcast_core::error::InvalidValue::new(
                "rtcp_count",
                u64::from(count),
                "exceeds 5-bit RC/SC field",
            ),
        ));
    }
    if !total.is_multiple_of(WORD_LEN) {
        return Err(Error::InvalidValue(
            broadcast_core::error::InvalidValue::new(
                "rtcp_sub_packet_len",
                total as u64,
                "RTCP packet must be a whole number of 32-bit words",
            ),
        ));
    }
    let padding_octet = u8::try_from(padding).map_err(|_| {
        Error::InvalidValue(broadcast_core::error::InvalidValue::new(
            "rtcp_padding_count",
            padding as u64,
            "exceeds the one-octet padding count",
        ))
    })?;
    let mut header = CommonHeader::new(count, packet_type, length_words_minus_one(total)?);
    header.padding = padding > 0;
    header.write(buf)?;
    buf[RTCP_HEADER_LEN..RTCP_HEADER_LEN + body.len()].copy_from_slice(body);
    if padding > 0 {
        buf[RTCP_HEADER_LEN + body.len()..total - 1].copy_from_slice(padding_fill);
        buf[total - 1] = padding_octet;
    }
    Ok(total)
}

/// The sub-packets of a compound packet, from [`CompoundPacket::sub_packets`].
#[derive(Debug, Clone)]
pub struct SubPackets<'a> {
    rest: &'a [u8],
}

impl<'a> Iterator for SubPackets<'a> {
    type Item = Result<SubPacket<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() {
            return None;
        }
        let framed = CommonHeader::parse(self.rest).and_then(|header| {
            let total = header.total_len();
            need_in(self.rest, total, "RTCP compound sub-packet")?;
            Ok(SubPacket {
                header,
                bytes: &self.rest[..total],
            })
        });
        match &framed {
            Ok(sub) => self.rest = &self.rest[sub.bytes.len()..],
            Err(_) => self.rest = &[],
        }
        Some(framed)
    }
}

impl Serialize for CompoundPacket {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        self.packets.iter().map(RtcpPacket::serialized_len).sum()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        self.check_leading_report()?;
        let len = self.serialized_len();
        need_out(buf, len, "CompoundPacket")?;
        let mut off = 0;
        for pkt in &self.packets {
            let n = pkt.serialize_into(&mut buf[off..])?;
            off += n;
        }
        Ok(off)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn padding_with_fill_keeps_the_fill_and_derives_the_count() {
        let padding = RtcpPadding::with_fill(&[0, 0, 7]).expect("fill");
        assert_eq!(padding.octets(), [0, 0, 7, 4]);
        assert_eq!(padding.fill(), [0, 0, 7]);
        assert!(!padding.is_zero_fill());
        assert!(
            RtcpPadding::with_fill(&[0, 0, 0])
                .expect("zero")
                .is_zero_fill()
        );
        assert!(RtcpPadding::with_fill(&[0; 255]).is_err());
    }

    use alloc::string::ToString;
    use alloc::vec;

    #[test]
    fn padding_count_reads_the_last_octet() {
        assert_eq!(padding_count(&[0xAA, 0, 0, 3]), Ok(3));
    }

    #[test]
    fn padding_count_rejects_zero_oversize_and_empty() {
        assert_eq!(
            padding_count(&[1, 2, 0]),
            Err(PaddingCountError { count: 0, body: 3 })
        );
        assert_eq!(
            padding_count(&[1, 2, 9]),
            Err(PaddingCountError { count: 9, body: 3 })
        );
        assert_eq!(
            padding_count(&[]),
            Err(PaddingCountError { count: 0, body: 0 })
        );
        assert_eq!(padding_count(&[0, 0, 3]), Ok(3));
    }

    fn sample_block(ssrc: u32, jitter: u32, cumulative: i32) -> ReportBlock {
        ReportBlock {
            ssrc: Ssrc::new(ssrc),
            fraction_lost: 12,
            cumulative_lost: cumulative,
            ext_highest_seq: ExtendedSeqNo::new(0x0001_2345),
            jitter,
            lsr: 0xAABB_CCDD,
            dlsr: 0x0000_1000,
        }
    }

    fn sample_sr() -> SenderReport {
        SenderReport {
            ssrc: Ssrc::new(0x1122_3344),
            ntp_msw: 0xE0E1_E2E3,
            ntp_lsw: 0x1020_3040,
            rtp_timestamp: 0x0009_0000,
            packet_count: 4321,
            octet_count: 999_999,
            report_blocks: vec![
                sample_block(0xAAAA_AAAA, 500, 17),
                sample_block(0xBBBB_BBBB, 750, -3),
            ],
            profile_extensions: Vec::new(),
            padding: None,
        }
    }

    #[test]
    fn report_block_round_trip() {
        let b = sample_block(0xDEAD_BEEF, 4242, -5);
        let bytes = b.try_to_bytes().unwrap();
        assert_eq!(bytes.len(), REPORT_BLOCK_LEN);
        let parsed = ReportBlock::parse(&bytes).unwrap();
        assert_eq!(parsed, b);
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }

    /// #1129: an out-of-range `cumulative_lost` is rejected, not wrapped.
    #[test]
    fn report_block_cumulative_lost_out_of_range_rejected() {
        for v in [0x80_0000_i32, -0x80_0001, i32::MAX, i32::MIN] {
            let b = sample_block(1, 0, v);
            let mut buf = [0u8; REPORT_BLOCK_LEN];
            assert!(
                matches!(b.serialize_into(&mut buf), Err(Error::InvalidValue(..))),
                "cumulative_lost {v}"
            );
        }
    }

    #[test]
    fn report_block_negative_cumulative_lost() {
        // Negative cumulative lost must survive the 24-bit signed field.
        for v in [-1_i32, -2, -100, -0x80_0000, 0, 5, 0x7F_FFFF] {
            let b = sample_block(1, 0, v);
            let parsed = ReportBlock::parse(&b.try_to_bytes().unwrap()).unwrap();
            assert_eq!(parsed.cumulative_lost, v, "cumulative_lost {v} round-trip");
        }
    }

    #[test]
    fn sr_round_trip_and_header_layout() {
        let sr = sample_sr();
        let bytes = sr.try_to_bytes().unwrap();
        // V=2 in top 2 bits, RC=2 in low 5 bits.
        assert_eq!(bytes[0] >> 6, 2);
        assert_eq!(bytes[0] & 0x1F, 2);
        // PT byte == 200.
        assert_eq!(bytes[1], PT_SENDER_REPORT);
        // length field == total_words − 1.
        let total_words = bytes.len() / 4;
        assert_eq!(
            u16::from_be_bytes([bytes[2], bytes[3]]) as usize,
            total_words - 1
        );
        let parsed = SenderReport::parse(&bytes).unwrap();
        assert_eq!(parsed, sr);
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn sr_two_report_blocks_boundary() {
        let sr = sample_sr();
        assert_eq!(sr.report_blocks.len(), 2);
        let bytes = sr.try_to_bytes().unwrap();
        // 4 (hdr) + 24 (sender info incl ssrc) + 2*24 = 76 bytes = 19 words.
        assert_eq!(bytes.len(), 4 + 24 + 2 * REPORT_BLOCK_LEN);
        assert_eq!(bytes.len() % 4, 0);
        let parsed = SenderReport::parse(&bytes).unwrap();
        assert_eq!(parsed.report_blocks.len(), 2);
        assert_eq!(
            u16::from_be_bytes([bytes[2], bytes[3]]) as usize,
            bytes.len() / 4 - 1
        );
    }

    // RFC 3550 §6.4.1/§6.4.2: profile-specific extensions follow the blocks.
    #[test]
    fn sr_rr_profile_extensions_round_trip() {
        let ext = vec![0xDE, 0xAD, 0xBE, 0xEF, 1, 2, 3, 4];
        let sr = sample_sr().with_profile_extensions(ext.clone());
        let bytes = sr.try_to_bytes().unwrap();
        assert_eq!(bytes.len(), 4 + 24 + 2 * REPORT_BLOCK_LEN + 8);
        assert_eq!(&bytes[bytes.len() - 8..], &ext[..]);
        assert_eq!(
            u16::from_be_bytes([bytes[2], bytes[3]]) as usize,
            bytes.len() / 4 - 1
        );
        let parsed = SenderReport::parse(&bytes).unwrap();
        assert_eq!(parsed.profile_extensions, ext);
        assert_eq!(parsed, sr);
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);

        let rr = ReceiverReport::new(Ssrc::new(0x0102_0304), vec![sample_block(1, 2, 3)])
            .with_profile_extensions(ext.clone());
        let bytes = rr.try_to_bytes().unwrap();
        let parsed = ReceiverReport::parse(&bytes).unwrap();
        assert_eq!(parsed.profile_extensions, ext);
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);

        // RR with zero blocks and only extensions (count 0).
        let rr = ReceiverReport::new(Ssrc::new(9), vec![]).with_profile_extensions(vec![7; 4]);
        let bytes = rr.try_to_bytes().unwrap();
        assert_eq!(ReceiverReport::parse(&bytes).unwrap(), rr);
    }

    #[test]
    fn profile_extensions_not_word_multiple_rejected() {
        let sr = sample_sr().with_profile_extensions(vec![1, 2, 3]);
        let mut buf = vec![0u8; 256];
        assert!(matches!(
            sr.serialize_into(&mut buf),
            Err(Error::InvalidValue(broadcast_core::error::InvalidValue {
                field: "profile_extensions_len",
                ..
            }))
        ));
        let rr = ReceiverReport::new(Ssrc::new(1), vec![]).with_profile_extensions(vec![1; 5]);
        assert!(matches!(
            rr.serialize_into(&mut buf),
            Err(Error::InvalidValue(..))
        ));

        // Parse side: a well-formed packet whose trailing bytes are not a
        // multiple of 4 after padding strip (P=1, 4 trailing bytes with the
        // last = pad count 3 leaves 1 byte).
        let mut bytes = ReceiverReport::new(Ssrc::new(1), vec![])
            .try_to_bytes()
            .unwrap();
        bytes.extend_from_slice(&[0xAA, 0, 0, 3]);
        bytes[0] |= 0x20; // P bit
        bytes[3] += 1; // length in words
        assert!(matches!(
            ReceiverReport::parse(&bytes),
            Err(Error::InvalidValue(broadcast_core::error::InvalidValue {
                field: "profile_extensions_len",
                ..
            }))
        ));
    }

    #[test]
    fn trailing_bytes_after_blocks_are_kept_not_dropped() {
        // RC=0 RR with 4 trailing "garbage" bytes: preserved verbatim.
        let mut bytes = ReceiverReport::new(Ssrc::new(1), vec![])
            .try_to_bytes()
            .unwrap();
        bytes.extend_from_slice(&[0x13, 0x37, 0xC0, 0xDE]);
        bytes[3] += 1;
        let rr = ReceiverReport::parse(&bytes).unwrap();
        assert_eq!(rr.profile_extensions, [0x13, 0x37, 0xC0, 0xDE]);
        assert_eq!(rr.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn rr_round_trip() {
        let rr = ReceiverReport {
            ssrc: Ssrc::new(0x0102_0304),
            report_blocks: vec![sample_block(0xCAFE_BABE, 33, -7)],
            profile_extensions: Vec::new(),
            padding: None,
        };
        let bytes = rr.try_to_bytes().unwrap();
        assert_eq!(bytes[1], PT_RECEIVER_REPORT);
        let parsed = ReceiverReport::parse(&bytes).unwrap();
        assert_eq!(parsed, rr);
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn sdes_round_trip_cname_tool() {
        let sdes = SourceDescription {
            chunks: vec![SdesChunk {
                source: 0x1234_5678,
                items: vec![
                    SdesItem {
                        item_type: SdesItemType::CName,
                        text: "alice@example.com".to_string(),
                    },
                    SdesItem {
                        item_type: SdesItemType::Tool,
                        text: "transmux/1.0".to_string(),
                    },
                ],
            }],
            padding: None,
        };
        let bytes = sdes.try_to_bytes().unwrap();
        assert_eq!(bytes[1], PT_SOURCE_DESCRIPTION);
        assert_eq!(bytes.len() % 4, 0);
        let parsed = SourceDescription::parse(&bytes).unwrap();
        assert_eq!(parsed, sdes);
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }

    /// Audit #2751: an item whose type is the type-0 terminator, or an `Unknown`
    /// carrying a defined code, is refused on serialize instead of emitting a
    /// mis-framing or non-canonical item-type byte.
    #[test]
    fn sdes_item_type_rejects_terminator_and_noncanonical_unknown() {
        // Type-0 terminator as an item type.
        let sdes = SourceDescription {
            chunks: vec![SdesChunk {
                source: 1,
                items: vec![SdesItem {
                    item_type: SdesItemType::Unknown(0),
                    text: String::new(),
                }],
            }],
            padding: None,
        };
        let mut buf = vec![0u8; sdes.serialized_len()];
        assert!(matches!(
            sdes.serialize_into(&mut buf),
            Err(Error::InvalidValue(broadcast_core::error::InvalidValue {
                field: "sdes_item_type",
                ..
            }))
        ));

        // `Unknown(1)` is non-canonical (1 is the defined CNAME code).
        let sdes = SourceDescription {
            chunks: vec![SdesChunk {
                source: 1,
                items: vec![SdesItem {
                    item_type: SdesItemType::Unknown(1),
                    text: String::new(),
                }],
            }],
            padding: None,
        };
        let mut buf = vec![0u8; sdes.serialized_len()];
        assert!(matches!(
            sdes.serialize_into(&mut buf),
            Err(Error::InvalidValue(broadcast_core::error::InvalidValue {
                field: "sdes_item_type",
                ..
            }))
        ));

        // A genuine unknown code (outside 0..=8) round-trips.
        let sdes = SourceDescription {
            chunks: vec![SdesChunk {
                source: 1,
                items: vec![SdesItem {
                    item_type: SdesItemType::Unknown(9),
                    text: "x".to_string(),
                }],
            }],
            padding: None,
        };
        let bytes = sdes.try_to_bytes().unwrap();
        assert_eq!(SourceDescription::parse(&bytes).unwrap(), sdes);
        assert_eq!(sdes.try_to_bytes().unwrap(), bytes);
    }

    /// Audit #2751: bytes after the declared SDES chunk count are refused,
    /// rather than silently dropped.
    #[test]
    fn sdes_trailing_bytes_after_declared_chunks_are_rejected() {
        let sdes = SourceDescription {
            chunks: vec![SdesChunk {
                source: 1,
                items: vec![],
            }],
            padding: None,
        };
        let mut bytes = sdes.try_to_bytes().unwrap();
        // Append a whole extra word that no chunk covers.
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        bytes[3] += 1;
        assert!(matches!(
            SourceDescription::parse(&bytes),
            Err(Error::InvalidValue(broadcast_core::error::InvalidValue {
                field: "sdes_chunk_count",
                ..
            }))
        ));
    }

    #[test]
    fn bye_round_trip_with_reason() {
        let bye = Bye {
            sources: vec![0x1111_1111, 0x2222_2222],
            reason: Some("teardown".to_string()),
            padding: None,
        };
        let bytes = bye.try_to_bytes().unwrap();
        assert_eq!(bytes[1], PT_BYE);
        assert_eq!(bytes[0] & 0x1F, 2); // SC = 2
        assert_eq!(bytes.len() % 4, 0);
        let parsed = Bye::parse(&bytes).unwrap();
        assert_eq!(parsed, bye);
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn bye_round_trip_no_reason() {
        let bye = Bye {
            sources: vec![0xABCD_0000],
            reason: None,
            padding: None,
        };
        let parsed = Bye::parse(&bye.try_to_bytes().unwrap()).unwrap();
        assert_eq!(parsed, bye);
    }

    // Regression (audit run-09 RTCP-W1): a padded BYE's trailing padding
    // octets must not be misread as the reason-length octet. Hand-built
    // because this codec never emits `P=1` (a documented decode-completeness
    // gap; padding is on the parse side only).
    #[test]
    fn bye_padding_is_stripped_not_misread_as_reason() {
        // V=2,P=1,SC=1 | PT=BYE | length=2 (3 words: hdr+source+padding)
        // source=0x11223344 | padding: 3 zero bytes + count byte 4
        let bytes: [u8; 12] = [
            0b1010_0001,
            PT_BYE,
            0x00,
            0x02,
            0x11,
            0x22,
            0x33,
            0x44,
            0x00,
            0x00,
            0x00,
            0x04,
        ];
        let bye = Bye::parse(&bytes).unwrap();
        assert_eq!(bye.sources, vec![0x1122_3344]);
        assert_eq!(
            bye.reason, None,
            "the first padding byte must not be read as a reason length"
        );
    }

    // Regression (audit run-09 RTCP-W1): a padded APP's trailing padding
    // octets must not leak into `data`.
    #[test]
    fn app_padding_is_stripped_from_data() {
        // V=2,P=1,RC(subtype)=0 | PT=APP | length=4 (5 words: hdr+ssrc+name+data+padding)
        // ssrc=0x11223344 | name="TEST" | data=DE AD BE EF | padding: 3 zero bytes + count byte 4
        let bytes: [u8; 20] = [
            0b1010_0000,
            PT_APP,
            0x00,
            0x04,
            0x11,
            0x22,
            0x33,
            0x44,
            b'T',
            b'E',
            b'S',
            b'T',
            0xDE,
            0xAD,
            0xBE,
            0xEF,
            0x00,
            0x00,
            0x00,
            0x04,
        ];
        let app = App::parse(&bytes).unwrap();
        assert_eq!(app.ssrc.get(), 0x1122_3344);
        assert_eq!(&app.name, b"TEST");
        assert_eq!(
            app.data,
            vec![0xDE, 0xAD, 0xBE, 0xEF],
            "the padding bytes must not leak into data"
        );
    }

    #[test]
    fn app_round_trip() {
        let app = App {
            subtype: 3,
            ssrc: Ssrc::new(0x9988_7766),
            name: *b"TMUX",
            data: vec![0xDE, 0xAD, 0xBE, 0xEF, 0x01, 0x02, 0x03, 0x04],
            padding: None,
        };
        let bytes = app.try_to_bytes().unwrap();
        assert_eq!(bytes[1], PT_APP);
        assert_eq!(bytes[0] & 0x1F, 3); // subtype in RC field
        let parsed = App::parse(&bytes).unwrap();
        assert_eq!(parsed, app);
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn sr_mutation_bites_packet_count() {
        let sr = sample_sr();
        let mut bytes = sr.try_to_bytes().unwrap();
        let orig = SenderReport::parse(&bytes).unwrap();
        // packet_count lives at offset 4(hdr)+16 = 20.
        let pc_off = RTCP_HEADER_LEN + 16;
        bytes[pc_off] ^= 0xFF;
        let mutated = SenderReport::parse(&bytes).unwrap();
        assert_ne!(mutated.packet_count, orig.packet_count);
        // The mutated value re-serializes to the mutated bytes.
        assert_eq!(mutated.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn report_block_mutation_bites_jitter() {
        let mut sr = sample_sr();
        sr.report_blocks[0].jitter = 500;
        let before = sr.try_to_bytes().unwrap();
        sr.report_blocks[0].jitter = 999;
        let after = sr.try_to_bytes().unwrap();
        assert_ne!(before, after);
        let parsed = SenderReport::parse(&after).unwrap();
        assert_eq!(parsed.report_blocks[0].jitter, 999);
    }

    #[test]
    fn compound_sr_sdes_round_trip() {
        let sdes = SourceDescription {
            chunks: vec![SdesChunk {
                source: 0x1122_3344,
                items: vec![SdesItem {
                    item_type: SdesItemType::CName,
                    text: "cn".to_string(),
                }],
            }],
            padding: None,
        };
        let cp = CompoundPacket::new(vec![
            RtcpPacket::SenderReport(sample_sr()),
            RtcpPacket::SourceDescription(sdes),
        ])
        .unwrap();
        let bytes = cp.try_to_bytes().unwrap();
        let parsed = CompoundPacket::parse(&bytes).unwrap();
        assert_eq!(parsed.packets.len(), 2);
        assert_eq!(parsed, cp);
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn compound_must_start_with_report() {
        // A BYE-first compound is rejected on construction.
        let err = CompoundPacket::new(vec![RtcpPacket::Bye(Bye {
            sources: vec![1],
            reason: None,
            padding: None,
        })]);
        assert!(matches!(
            &(err),
            Err(crate::rtcp::error::Error::InvalidValue(..))
        ));
        // And on parse: hand-build a BYE packet and try to parse as compound.
        let bye = Bye {
            sources: vec![1],
            reason: None,
            padding: None,
        };
        let bytes = bye.try_to_bytes().unwrap();
        assert!(matches!(
            &(CompoundPacket::parse(&bytes)),
            Err(crate::rtcp::error::Error::InvalidValue(..))
        ));
    }

    #[test]
    fn any_packet_dispatch() {
        let bytes = sample_sr().try_to_bytes().unwrap();
        let any = RtcpPacket::parse(&bytes).unwrap();
        assert_eq!(any.packet_type(), RtcpPacketType::SenderReport);
        assert_eq!(any.name(), "SR");
        assert_eq!(any.try_to_bytes().unwrap(), bytes);
    }

    #[test]
    fn packet_type_display() {
        assert_eq!(RtcpPacketType::SenderReport.to_string(), "SR");
        assert_eq!(RtcpPacketType::Unknown(207).to_string(), "reserved(0xCF)");
        assert_eq!(SdesItemType::CName.to_string(), "CNAME");
    }

    #[test]
    fn app_oversized_payload_rejected_not_wrapped() {
        // total_len = 12 (header + ssrc/name) + data.len(); pick data.len() so
        // total_len/WORD_LEN - 1 overflows u16 (> 65535) instead of silently
        // wrapping via `as u16` truncation.
        let app = App {
            subtype: 0,
            ssrc: Ssrc::new(1),
            name: *b"BIGP",
            data: vec![0u8; 262_136],
            padding: None,
        };
        let len = app.serialized_len();
        let mut buf = vec![0u8; len];
        let err = app.serialize_into(&mut buf).unwrap_err();
        assert!(matches!(
            err,
            Error::InvalidValue(broadcast_core::error::InvalidValue {
                field: "rtcp_length",
                ..
            })
        ));
    }

    #[test]
    fn rejects_bad_version() {
        let mut bytes = sample_sr().try_to_bytes().unwrap();
        bytes[0] = 0x40; // V=1
        assert!(matches!(
            &(SenderReport::parse(&bytes)),
            Err(crate::rtcp::error::Error::InvalidValue(..))
        ));
    }

    /// Release audit: an `Unknown` packet with `P=1` and trailing padding octets
    /// must round-trip byte-identical (the parse used to drop the P bit, so the
    /// re-serialization wrote `P=0` and differed).
    #[test]
    fn unknown_padded_packet_round_trips_byte_identical() {
        // V=2, P=1, FMT=1, PT=206 (PSFB), length=2 words: 4 hdr + 8 body.
        let bytes = [
            0xA1, 0xCE, 0x00, 0x02, // header, P=1
            0x00, 0x00, 0x00, 0x01, // body
            0x00, 0x00, 0x00, 0x04, // 3 pad zeros + count=4
        ];
        let p = RtcpPacket::parse(&bytes).unwrap();
        match &p {
            RtcpPacket::Unknown {
                padding, payload, ..
            } => {
                assert!(*padding);
                assert_eq!(payload.len(), 8);
            }
            other => panic!("expected Unknown, got {other:?}"),
        }
        assert_eq!(p.try_to_bytes().unwrap(), bytes);
        assert_eq!(RtcpPacket::parse(&p.try_to_bytes().unwrap()).unwrap(), p);
    }

    /// `Unknown` is the verbatim variant: a modelled `PT` may be carried in it
    /// and is written back as it was read.
    #[test]
    fn unknown_carries_a_modelled_pt_verbatim() {
        for pt in PT_SENDER_REPORT..=PT_RTPFB {
            let p = RtcpPacket::Unknown {
                packet_type: pt,
                count: 3,
                padding: false,
                payload: vec![0xAB; 4],
            };
            let bytes = p.try_to_bytes().unwrap();
            assert_eq!(bytes[1], pt, "pt {pt}");
            assert_eq!(bytes[0] & RTCP_COUNT_MASK, 3, "pt {pt}");
        }
    }

    fn sdes_cname_bytes() -> Vec<u8> {
        SourceDescription {
            chunks: vec![SdesChunk {
                source: 7,
                items: vec![SdesItem {
                    item_type: SdesItemType::CName,
                    text: String::from("a@b"),
                }],
            }],
            padding: None,
        }
        .try_to_bytes()
        .unwrap()
    }

    #[test]
    fn lenient_parse_keeps_a_malformed_sub_packet_in_place_and_reports_it() {
        let mut wire = sample_sr().try_to_bytes().unwrap();
        let sdes_at = wire.len();
        wire.extend_from_slice(&sdes_cname_bytes());
        let bad_at = wire.len();
        wire.extend_from_slice(&[0x81, PT_RECEIVER_REPORT, 0, 1, 0, 0, 0, 0]);
        let tail_at = wire.len();
        wire.extend_from_slice(&sdes_cname_bytes());

        let parsed = CompoundPacket::parse_lenient(&wire).unwrap();
        assert_eq!(parsed.compound.packets.len(), 4);
        assert!(matches!(
            parsed.compound.packets[2],
            RtcpPacket::Unknown {
                packet_type: PT_RECEIVER_REPORT,
                ..
            }
        ));
        assert!(matches!(
            parsed.compound.packets[3],
            RtcpPacket::SourceDescription(_)
        ));
        assert_eq!(parsed.damage.len(), 1);
        let range = parsed.damage[0].location().byte_range().unwrap();
        assert_eq!((range.offset(), range.len()), (bad_at as u64, 8));
        assert!(sdes_at < bad_at && bad_at < tail_at);
        assert_eq!(parsed.compound.try_to_bytes().unwrap(), wire);
        assert!(CompoundPacket::parse_strict(&wire).is_err());
        assert_eq!(CompoundPacket::parse(&wire).unwrap(), parsed.compound);
    }

    #[test]
    fn lenient_parse_of_a_malformed_leading_report_still_opens_a_compound() {
        let mut wire = vec![0x80, PT_SENDER_REPORT, 0, 1, 0, 0, 0, 0];
        wire.extend_from_slice(&sdes_cname_bytes());
        let parsed = CompoundPacket::parse_lenient(&wire).unwrap();
        assert!(matches!(
            parsed.compound.packets[0],
            RtcpPacket::Unknown {
                packet_type: PT_SENDER_REPORT,
                ..
            }
        ));
        assert_eq!(parsed.compound.try_to_bytes().unwrap(), wire);
    }

    #[test]
    fn lenient_parse_types_rtpfb_and_keeps_non_zero_padding_fill() {
        let sr = sample_sr().with_padding(RtcpPadding::with_fill(&[1, 2, 3]).unwrap());
        let mut wire = sr.try_to_bytes().unwrap();
        wire.extend_from_slice(&[0x80 | 15, PT_RTPFB, 0, 3]);
        wire.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 2, 0xAA, 0xBB, 0xCC, 0xDD]);
        wire.extend_from_slice(&[0x81, PT_RTPFB, 0, 3, 0, 0, 0, 1, 0, 0, 0, 2, 0, 5, 0, 0]);

        let parsed = CompoundPacket::parse_lenient(&wire).unwrap();
        assert!(parsed.damage.is_empty());
        match &parsed.compound.packets[0] {
            RtcpPacket::SenderReport(sr) => {
                assert_eq!(sr.padding.as_ref().unwrap().fill(), [1, 2, 3])
            }
            other => panic!("expected SR, got {other:?}"),
        }
        match &parsed.compound.packets[1] {
            RtcpPacket::TransportFeedback(TransportFeedback::Other(fb)) => {
                assert_eq!(fb.fmt, 15);
                assert_eq!(fb.fci, [0xAA, 0xBB, 0xCC, 0xDD]);
            }
            other => panic!("expected other feedback, got {other:?}"),
        }
        match &parsed.compound.packets[2] {
            RtcpPacket::TransportFeedback(TransportFeedback::GenericNack(nack)) => {
                assert_eq!(nack.entries, [NackFci { pid: 5, blp: 0 }]);
            }
            other => panic!("expected Generic NACK, got {other:?}"),
        }
        assert_eq!(parsed.compound.try_to_bytes().unwrap(), wire);
    }

    #[test]
    fn lenient_parse_still_refuses_what_cannot_be_framed() {
        let mut wire = sample_sr().try_to_bytes().unwrap();
        wire.extend_from_slice(&[0x80, PT_RECEIVER_REPORT, 0, 9]);
        assert!(CompoundPacket::parse_lenient(&wire).is_err());
        assert!(CompoundPacket::parse_lenient(&[0x80, PT_SENDER_REPORT]).is_err());
    }

    /// Audit #2742: a typed packet that carries trailing padding re-serializes
    /// byte-identically (the padding octets and the `P` bit are preserved),
    /// rather than re-emitting the packet unpadded.
    #[test]
    fn padded_typed_packets_round_trip_byte_identical() {
        let sr = sample_sr().with_padding(RtcpPadding::new(4).unwrap());
        let bytes = sr.try_to_bytes().unwrap();
        assert_eq!(bytes[0] & RTCP_PADDING_MASK, RTCP_PADDING_MASK);
        assert_eq!(bytes.len(), 4 + 24 + 2 * REPORT_BLOCK_LEN + 4);
        assert_eq!(&bytes[bytes.len() - 4..], &[0, 0, 0, 4]);
        let parsed = SenderReport::parse(&bytes).unwrap();
        assert_eq!(parsed, sr);
        assert_eq!(parsed.try_to_bytes().unwrap(), bytes);

        let rr = ReceiverReport::new(Ssrc::new(0x0102_0304), vec![sample_block(1, 2, 3)])
            .with_padding(RtcpPadding::new(8).unwrap());
        let bytes = rr.try_to_bytes().unwrap();
        assert_eq!(bytes[bytes.len() - 1], 8);
        assert_eq!(ReceiverReport::parse(&bytes).unwrap(), rr);
        assert_eq!(rr.try_to_bytes().unwrap(), bytes);

        let sdes = SourceDescription {
            chunks: vec![SdesChunk {
                source: 1,
                items: vec![SdesItem {
                    item_type: SdesItemType::CName,
                    text: "a".to_string(),
                }],
            }],
            padding: Some(RtcpPadding::new(4).unwrap()),
        };
        let bytes = sdes.try_to_bytes().unwrap();
        assert_eq!(SourceDescription::parse(&bytes).unwrap(), sdes);
        assert_eq!(sdes.try_to_bytes().unwrap(), bytes);

        let bye = Bye {
            sources: vec![1],
            reason: None,
            padding: Some(RtcpPadding::new(4).unwrap()),
        };
        let bytes = bye.try_to_bytes().unwrap();
        assert_eq!(Bye::parse(&bytes).unwrap(), bye);
        assert_eq!(bye.try_to_bytes().unwrap(), bytes);
    }

    /// Audit #2742: a padded APP's trailing padding is carried separately from
    /// `data`, so a parsed padded APP re-serializes instead of erroring on the
    /// unaligned `data` (the padding fills the final word).
    #[test]
    fn padded_app_round_trips_byte_identical() {
        let bytes: [u8; 20] = [
            0b1010_0000,
            PT_APP,
            0x00,
            0x04,
            0x11,
            0x22,
            0x33,
            0x44,
            b'T',
            b'E',
            b'S',
            b'T',
            0xDE,
            0xAD,
            0xBE,
            0xEF,
            0x00,
            0x00,
            0x00,
            0x04,
        ];
        let app = App::parse(&bytes).unwrap();
        assert_eq!(app.data, vec![0xDE, 0xAD, 0xBE, 0xEF]);
        assert_eq!(app.padding, Some(RtcpPadding::new(4).unwrap()));
        assert_eq!(app.try_to_bytes().unwrap(), bytes);
        assert_eq!(App::parse(&app.try_to_bytes().unwrap()).unwrap(), app);
    }

    /// A padded APP whose `data` plus padding does not fill a whole final word
    /// is refused: padding is the packet's trailing region, never a separator.
    #[test]
    fn padded_app_unaligned_before_padding_is_rejected() {
        let app = App {
            subtype: 0,
            ssrc: Ssrc::new(1),
            name: *b"TEST",
            data: vec![1, 2, 3],
            padding: Some(RtcpPadding::new(4).unwrap()),
        };
        let mut buf = vec![0u8; app.serialized_len()];
        assert!(matches!(
            app.serialize_into(&mut buf),
            Err(Error::InvalidValue(broadcast_core::error::InvalidValue {
                field: "app_data_len",
                ..
            }))
        ));
    }

    /// Audit #2742: a set `P` bit whose count byte exceeds the body is refused.
    #[test]
    fn padding_larger_than_body_is_rejected() {
        let bytes = [0b1010_0001, PT_BYE, 0x00, 0x01, 0, 0, 0, 4];
        assert!(
            Bye::parse(&bytes).is_err(),
            "a padding count larger than the BYE body must not parse"
        );
        assert!(RtcpPadding::new(0).is_err());
    }
}
