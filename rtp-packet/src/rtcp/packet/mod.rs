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
//! - **RTPFB** (RFC 4585 §6.1, PT 205): [`TransportFeedback`] — Generic NACK
//!   (§6.2.1) typed, any other `FMT` an [`OtherFeedback`] with an opaque body.
//! - **PSFB** (RFC 4585 §6.1, PT 206): [`PayloadFeedback`] — Picture Loss
//!   Indication (§6.3.1) typed, any other `FMT` an [`OtherPayloadFeedback`].
//! - **`RtcpPacket::Unknown`**: any other PT (e.g. XR=207 [RFC 3611]) —
//!   common-header framing only, body opaque, round-trips byte-identical.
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
/// Packet type: Payload-specific feedback, PSFB (RFC 4585 §6.1).
pub const PT_PSFB: u8 = 206;
/// RTPFB `FMT` of a Generic NACK (RFC 4585 §6.2.1).
pub const FMT_GENERIC_NACK: u8 = 1;
/// PSFB `FMT` of a Picture Loss Indication (RFC 4585 §6.3).
pub const FMT_PLI: u8 = 1;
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

mod app;
mod bye;
mod compound;
mod feedback;
mod header;
mod padding;
mod report;
mod sdes;

pub use self::app::*;
pub use self::bye::*;
pub use self::compound::*;
pub use self::feedback::*;
pub use self::header::*;
pub use self::padding::*;
pub use self::report::*;
pub use self::sdes::*;

#[cfg(test)]
mod tests;
