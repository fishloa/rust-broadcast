//! RIST compound RTCP packet builders — VSF TR-06-1:2020 §5.2.1.
//!
//! RIST mandates that RTCP compound packets follow the RFC 3550 §6.1 structure
//! (SR or RR first, then SDES) with RIST-specific extensions appended:
//! retransmission NACKs and RTT Echo messages.
//!
//! - [`RistSenderCompound`] — sender-side compound: [`ReportPart::Sr`] (or
//!   an empty [`ReportPart::Rr`] per TR-06-1 §5.2.3) + SDES(CNAME) +
//!   optional RTT Echo.
//! - [`RistReceiverCompound`] — receiver-side compound: [`ReportPart::Rr`] +
//!   SDES(CNAME) + optional Generic/Range NACKs + optional RTT Echo.
//!
//! Both types implement [`Parse`]/[`Serialize`] for byte-exact round-trip.
//! The leading report is a typed [`ReportPart`]; the RTCP padding bit (P,
//! RFC 3550 §6.4.1) is honoured — on parse the padding count (last byte of
//! the sub-packet) is validated and the padding region preserved, on
//! serialize it is written back byte-identically; and sub-packets this crate
//! does not model are preserved verbatim as [`UnknownPacket`] instead of
//! being dropped (RFC 5506 forwarding of unrecognized RTCP packets).

use alloc::string::String;
use alloc::vec::Vec;
use broadcast_core::error::BufferTooShort;
use broadcast_core::len::need_out;

use broadcast_core::{Parse, Serialize};
use rtp_packet::rtcp::{
    PT_RECEIVER_REPORT, PT_SENDER_REPORT, PT_SOURCE_DESCRIPTION, ReceiverReport, RtcpPadding,
    SdesChunk, SdesItem, SdesItemType, SenderReport, SourceDescription,
};

use crate::error::{Error, Result};
use crate::nack::RangeNack;
use crate::rtt_echo::RttEcho;
use crate::{
    FMT_GENERIC_NACK, PT_APP, PT_RTPFB, RTCP_HEADER_LEN, SUBTYPE_RANGE_NACK,
    SUBTYPE_RTT_ECHO_REQUEST, SUBTYPE_RTT_ECHO_RESPONSE, WORD_LEN,
};
use rtp_packet::rtcp::{CommonHeader, GenericNack};

// ---------------------------------------------------------------------------
// Wire constants
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Common-header helpers (shared by every sub-packet in a compound)
// ---------------------------------------------------------------------------

/// The parsed view of a sub-packet's common header, with the wire offsets
/// the padding region lives at.
#[derive(Debug, Clone, Copy)]
struct Head {
    /// The 5-bit count/FMT/subtype value from the low bits of byte 0.
    count: u8,
    /// The wire `PT` byte.
    packet_type: u8,
    /// Total sub-packet length in bytes (including padding).
    total: usize,
    /// Padding count in bytes (0 when the P bit was clear); includes the
    /// trailing count byte.
    padding: usize,
}

impl Head {
    /// Parse the header of the sub-packet at the front of `bytes`.
    fn parse(bytes: &[u8]) -> Result<Self> {
        let hdr = CommonHeader::parse(bytes)?;
        let total = hdr.total_len();
        if bytes.len() < total {
            return Err(Error::BufferTooShort(BufferTooShort {
                need: total,
                have: bytes.len(),
                what: "RTCP sub-packet",
            }));
        }
        let padding = if hdr.padding {
            rtp_packet::rtcp::padding_count(&bytes[RTCP_HEADER_LEN..total])?
        } else {
            0
        };
        Ok(Head {
            count: hdr.count,
            packet_type: hdr.packet_type,
            total,
            padding,
        })
    }

    /// End of the unpadded body (start of the padding region, or the count
    /// byte when there is none).
    fn unpadded_end(&self) -> usize {
        self.total - self.padding
    }
}

/// Write a 4-byte common header for a sub-packet of `total` bytes, with
/// `byte0_low` in the low 5 bits of byte 0. When `padding > 0` the P bit is
/// set and the padding-count byte is written as the packet's last byte; the
/// padding region *before* it is left for the caller to copy in.
fn write_header(
    buf: &mut [u8],
    total: usize,
    byte0_low: u8,
    packet_type: u8,
    padding: usize,
) -> Result<usize> {
    need_out(buf, total)?;
    let length_words =
        broadcast_core::len::fit_u16(total / WORD_LEN - 1, "rtcp common-header length field")?;
    let mut hdr = CommonHeader::new(byte0_low, packet_type, length_words);
    hdr.padding = padding > 0;
    hdr.write(buf);
    if padding > 0 {
        buf[total - 1] = broadcast_core::len::fit_u8(padding, "rtcp padding count")?;
    }
    Ok(RTCP_HEADER_LEN)
}

/// Parse one sub-packet body (already isolated from any padding). Works for
/// any sub-packet type, whether its `Parse::Error` is `rist_runtime::Error`
/// (the RIST-specific types) or `rtp_packet::rtcp::Error` (the underlying
/// SR/RR/SDES types) — both convert into [`Error`] via `?`.
fn parse_body<'a, T>(bytes: &'a [u8]) -> Result<T>
where
    T: Parse<'a>,
    Error: From<T::Error>,
{
    T::parse(bytes).map_err(Error::from)
}

// ---------------------------------------------------------------------------
// ReportPart — the SR/RR packet that opens a compound (RFC 3550 §6.1)
// ---------------------------------------------------------------------------

/// The Sender Report / Receiver Report packet that opens a RIST compound
/// packet (TR-06-1 §5.2.1, RFC 3550 §6.1: SR or RR must come first).
///
/// A sender compound may carry either variant (SR, or an empty RR per
/// TR-06-1 §5.2.3); a receiver compound always carries [`ReportPart::Rr`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReportPart {
    /// Sender Report (RFC 3550 §6.4.1, PT 200).
    Sr(SenderReport),
    /// Receiver Report (RFC 3550 §6.4.2, PT 201) — empty (RC = 0) or with
    /// report blocks.
    Rr(ReceiverReport),
}

impl ReportPart {
    /// SSRC of the packet sender originating this report.
    pub fn ssrc(&self) -> u32 {
        match self {
            ReportPart::Sr(sr) => sr.ssrc.get(),
            ReportPart::Rr(rr) => rr.ssrc.get(),
        }
    }

    /// Spec token.
    pub fn name(&self) -> &'static str {
        match self {
            ReportPart::Sr(_) => "SR",
            ReportPart::Rr(_) => "RR",
        }
    }

    /// Length of the report sub-packet's unpadded body, including the common
    /// header.
    fn unpadded_len(&self) -> usize {
        match self {
            ReportPart::Sr(sr) => sr.serialized_len(),
            ReportPart::Rr(rr) => rr.serialized_len(),
        }
    }

    /// Total wire length of the report sub-packet, including the preserved
    /// padding region (`padding` excludes the trailing count byte).
    fn wire_len(&self, padding: &[u8]) -> usize {
        self.unpadded_len() + padding_wire_len(padding)
    }

    /// Parse the report from the sub-packet at the front of `bytes`
    /// (`head.packet_type` selects SR or RR), returning it together with its
    /// preserved padding fill (empty when the P bit was clear).
    ///
    /// The report keeps its padding through `rtp_packet::rtcp`'s own
    /// [`RtcpPadding`]; this crate only refuses a non-zero fill, which RFC
    /// 3550 §6.4.1 does not define, rather than silently reproducing it.
    fn parse(bytes: &[u8], head: Head) -> Result<(Self, Vec<u8>)> {
        let full = &bytes[..head.total];
        match head.packet_type {
            PT_SENDER_REPORT => {
                let mut sr = parse_body::<SenderReport>(full)?;
                let fill = zero_fill(sr.padding.take(), head)?;
                Ok((ReportPart::Sr(sr), fill))
            }
            PT_RECEIVER_REPORT => {
                let mut rr = parse_body::<ReceiverReport>(full)?;
                let fill = zero_fill(rr.padding.take(), head)?;
                Ok((ReportPart::Rr(rr), fill))
            }
            other => Err(Error::UnexpectedPacketType(other)),
        }
    }

    /// Serialize the report followed by the preserved padding `fill`.
    fn serialize_with_padding(&self, fill: &[u8], buf: &mut [u8]) -> Result<usize> {
        let padding = if fill.is_empty() {
            None
        } else {
            Some(RtcpPadding::with_fill(fill)?)
        };
        match self {
            ReportPart::Sr(sr) => {
                let mut sr = sr.clone();
                sr.padding = padding;
                sr.serialize_into(buf).map_err(Error::Rtcp)
            }
            ReportPart::Rr(rr) => {
                let mut rr = rr.clone();
                rr.padding = padding;
                rr.serialize_into(buf).map_err(Error::Rtcp)
            }
        }
    }
}

/// The preserved fill of a parsed padding region, refusing a non-zero one.
fn zero_fill(padding: Option<RtcpPadding>, head: Head) -> Result<Vec<u8>> {
    let Some(padding) = padding else {
        return Ok(Vec::new());
    };
    if !padding.is_zero_fill() {
        return Err(Error::InvalidPaddingCount {
            count: head.padding,
            body: head.unpadded_end() - RTCP_HEADER_LEN,
        });
    }
    Ok(padding.fill().to_vec())
}

/// Wire bytes a padding `fill` occupies: the fill and the count octet, or
/// nothing when there is no padding.
fn padding_wire_len(fill: &[u8]) -> usize {
    if fill.is_empty() { 0 } else { fill.len() + 1 }
}

/// The padding fill of the sub-packet at the front of `bytes`: everything
/// between the unpadded body end and the count octet.
fn fill_region(bytes: &[u8], head: Head, unpadded_end: usize) -> Vec<u8> {
    if head.padding == 0 {
        Vec::new()
    } else {
        bytes[unpadded_end..head.total - 1].to_vec()
    }
}

broadcast_core::impl_spec_display!(ReportPart);

// ---------------------------------------------------------------------------
// SDES(CNAME) helpers
// ---------------------------------------------------------------------------

/// Build an SDES packet containing a single chunk with one CNAME item.
fn build_sdes(ssrc: u32, cname: &str) -> SourceDescription {
    SourceDescription {
        chunks: alloc::vec![SdesChunk {
            source: ssrc,
            items: alloc::vec![SdesItem {
                item_type: SdesItemType::CName,
                text: String::from(cname),
            }],
        }],
        padding: None,
    }
}

/// Extract the CNAME text from a parsed SDES packet — every RIST compound
/// packet carries exactly one (TR-06-1:2020 §5.2.1).
fn extract_cname(sdes: &SourceDescription) -> Result<String> {
    sdes.chunks
        .iter()
        .flat_map(|chunk| chunk.items.iter())
        .find(|item| item.item_type == SdesItemType::CName)
        .map(|item| item.text.clone())
        .ok_or(Error::MissingCname)
}

// ---------------------------------------------------------------------------
// TrailingSlot — a non-report sub-packet preserved at its wire position
// ---------------------------------------------------------------------------

/// The common-header count value for the SDES(CNAME) the compound rebuilds:
/// exactly one source chunk.
const SDES_SOURCE_COUNT: u8 = 1;

/// A non-report sub-packet: its value and the position (in modelled-sub-packet
/// order, starting at 0 right after the report) it occupied on the wire, so
/// serialize reproduces the original interleaving of modelled and unknown
/// packets. `None` means "hand-built, not parsed": appended after the parsed
/// ones in natural order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownPacket {
    /// The wire `PT` byte from the common header.
    pub packet_type: u8,
    /// The 5-bit count/FMT/subtype value from the low bits of header byte 0.
    pub count: u8,
    /// Everything between the common header and any padding, verbatim.
    pub payload: Vec<u8>,
    /// The preserved padding region *excluding* the trailing count byte
    /// (which is re-derived from the region's length on serialize).
    pub padding: Vec<u8>,
    /// Wire position among the compound's trailing sub-packets.
    pub position: Option<usize>,
}

impl UnknownPacket {
    /// Spec token — an unmodelled packet type has no spec name here.
    pub fn name(&self) -> &'static str {
        "reserved"
    }

    /// Wrap the raw wire bytes of the sub-packet at `position`, splitting off
    /// the padding region named by `head` (everything after the unpadded body
    /// except the trailing count byte, which is re-derived on serialize).
    fn from_bytes(bytes: &[u8], head: Head, position: usize) -> Self {
        let payload_end = head.unpadded_end();
        UnknownPacket {
            packet_type: head.packet_type,
            count: head.count,
            payload: bytes[RTCP_HEADER_LEN..payload_end].to_vec(),
            padding: fill_region(bytes, head, payload_end),
            position: Some(position),
        }
    }

    /// Total wire length of this unknown sub-packet: common header + payload
    /// + the preserved padding region + the count byte.
    fn wire_len(&self) -> usize {
        RTCP_HEADER_LEN + self.payload.len() + padding_wire_len(&self.padding)
    }

    /// Write header (P bit + count byte), payload, then preserved padding.
    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let total = self.wire_len();
        let count = self.padding.len() + usize::from(!self.padding.is_empty());
        let off = write_header(buf, total, self.count, self.packet_type, count)?;
        let body_end = total - count;
        buf[off..body_end].copy_from_slice(&self.payload);
        if count > 0 {
            buf[body_end..total - 1].copy_from_slice(&self.padding);
        }
        Ok(total)
    }
}

/// A trailing sub-packet slot: the typed value (or preserved unknown) at its
/// wire position (index after the report; `None` = hand-built, appended),
/// plus the preserved padding region when the modelled type cannot carry the
/// padding inside its own serialization (the `Unknown` variant keeps its
/// padding internally instead).
#[derive(Debug, Clone, PartialEq, Eq)]
struct TrailingSlot {
    position: Option<usize>,
    value: TrailingValue,
    padding: Vec<u8>,
}

impl TrailingSlot {
    fn padding_len(&self) -> usize {
        self.padding.len() + usize::from(!self.padding.is_empty())
    }
}

/// The value of a trailing sub-packet of a receiver compound.
#[derive(Debug, Clone, PartialEq, Eq)]
enum TrailingValue {
    Sdes(SourceDescription),
    GenericNack(GenericNack),
    RangeNack(RangeNack),
    RttEcho(RttEcho),
    Unknown(UnknownPacket),
}

impl TrailingValue {
    /// Length of this value's own serialization (common header included).
    /// Padding preserved outside the value (see [`TrailingSlot::padding`])
    /// is not counted here.
    fn body_len(&self) -> usize {
        match self {
            TrailingValue::Sdes(sdes) => sdes.serialized_len(),
            TrailingValue::GenericNack(nack) => nack.serialized_len(),
            TrailingValue::RangeNack(rn) => rn.body_len(),
            TrailingValue::RttEcho(echo) => echo.serialized_len(),
            TrailingValue::Unknown(unk) => RTCP_HEADER_LEN + unk.payload.len(),
        }
    }

    fn packet_type(&self) -> u8 {
        match self {
            TrailingValue::Sdes(_) => PT_SOURCE_DESCRIPTION,
            TrailingValue::GenericNack(_) => PT_RTPFB,
            TrailingValue::RangeNack(_) | TrailingValue::RttEcho(_) => PT_APP,
            TrailingValue::Unknown(unk) => unk.packet_type,
        }
    }

    fn byte0_low(&self) -> u8 {
        match self {
            TrailingValue::Sdes(_) => SDES_SOURCE_COUNT,
            TrailingValue::GenericNack(_) => FMT_GENERIC_NACK,
            TrailingValue::RangeNack(_) => SUBTYPE_RANGE_NACK,
            TrailingValue::RttEcho(echo) => echo.kind.subtype(),
            TrailingValue::Unknown(unk) => unk.count,
        }
    }
}

impl TrailingSlot {
    /// Total wire length: value body + preserved padding region + count byte.
    /// The `Unknown` variant carries its padding internally, so its own wire
    /// length already includes the padding region and count byte.
    fn wire_len(&self) -> usize {
        if let TrailingValue::Unknown(unk) = &self.value {
            debug_assert!(self.padding.is_empty());
            return unk.wire_len();
        }
        self.value.body_len() + self.padding.len() + usize::from(!self.padding.is_empty())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        if let TrailingValue::Unknown(unk) = &self.value {
            debug_assert!(self.padding.is_empty());
            return unk.serialize_into(buf);
        }
        match &self.value {
            TrailingValue::Sdes(sdes) => return sdes.serialize_into(buf).map_err(Error::Rtcp),
            TrailingValue::GenericNack(nack) => {
                return nack.serialize_into(buf).map_err(Error::Rtcp);
            }
            _ => {}
        }
        let total = self.wire_len();
        let count = self.padding_len();
        let byte0_low = self.value.byte0_low();
        let packet_type = self.value.packet_type();
        // Hand the typed serializer the tail slice starting at the slot:
        // every value writes its own common header at the slice start, and
        // its buffer check (`buf.len() >= serialized_len()`) only holds for
        // such a slice, not for a body-bounded sub-slice (the header is part
        // of the value's own length). It writes `P = 0` and its own length
        // word, so `write_header` afterwards restores the real common header
        // (P bit + padding count byte for the padding case).
        let written = match &self.value {
            TrailingValue::RangeNack(rn) => rn.write_body(buf)?,
            TrailingValue::RttEcho(echo) => echo.serialize_into(buf)?,
            TrailingValue::Sdes(_) | TrailingValue::GenericNack(_) | TrailingValue::Unknown(_) => {
                return Err(Error::UnexpectedPacketType(self.value.packet_type()));
            }
        };
        write_header(buf, total, byte0_low, packet_type, count)?;
        if count > 0 {
            // `written` is the unpadded body end; the preserved padding
            // region (minus the count byte) sits between it and the last
            // byte, which `write_header` already wrote.
            buf[written..total - 1].copy_from_slice(&self.padding);
        }
        Ok(total)
    }

    /// Sort key: parsed slots by their recorded wire position, hand-built
    /// slots (`None`) appended after them.
    fn sort_key(&self) -> usize {
        self.position.unwrap_or(usize::MAX)
    }
}

/// The classified parts of a compound packet: the mandatory leading report
/// with its preserved padding, and every following sub-packet as a slot at
/// its wire position.
struct CompoundParts {
    report: ReportPart,
    report_padding: Vec<u8>,
    trailing: Vec<TrailingSlot>,
}

/// Classify the next sub-packet at the front of `rest`, consuming the number
/// of bytes its own common header claims, and preserve its padding region.
///
/// When `receiver` is true the receiver-side RIST types (Generic NACK,
/// Range/RTT-Echo APP subtypes) are decoded, and an unexpected FMT/subtype
/// for those PTs is an error. Any other PT — including an SR/RR appearing
/// after the first position — is preserved verbatim as [`UnknownPacket`] so
/// the compound still round-trips.
/// Is this (PT, FMT/subtype) decoded into a modelled type? `receiver` gates
/// the RIST-side types (NACKs, RTT Echo); the SR/RR PTs are handled as the
/// compound's leading report, not here.
fn modelled(packet_type: u8, receiver: bool, count: u8) -> bool {
    match packet_type {
        PT_SOURCE_DESCRIPTION => true,
        PT_RTPFB => receiver && count == FMT_GENERIC_NACK,
        // RTT Echo (subtypes 2/3) is bidirectional — TR-06-1 §5.2.6 has the
        // sender embed a Request in its SR compound and the receiver answer
        // with a Response in its RR compound — so it is modelled in both
        // directions. Range NACK (subtype 0) is receiver-only.
        PT_APP => {
            matches!(count, SUBTYPE_RTT_ECHO_REQUEST | SUBTYPE_RTT_ECHO_RESPONSE)
                || (receiver && count == SUBTYPE_RANGE_NACK)
        }
        _ => false,
    }
}

fn next_sub_packet(
    rest: &[u8],
    receiver: bool,
    position: usize,
) -> Result<Option<(TrailingSlot, usize)>> {
    if rest.is_empty() {
        return Ok(None);
    }
    let head = Head::parse(rest)?;
    // Not a modelled type at this position: preserve the sub-packet verbatim,
    // padding and all (RIST-W6: unknown sub-packets round-trip unchanged).
    if !modelled(head.packet_type, receiver, head.count) {
        return Ok(Some((
            TrailingSlot {
                position: Some(position),
                value: TrailingValue::Unknown(UnknownPacket::from_bytes(rest, head, position)),
                padding: Vec::new(),
            },
            head.total,
        )));
    }
    if head.packet_type == PT_APP && head.count != SUBTYPE_RANGE_NACK {
        // RTT Echo: unlike every other modelled type, its padding is an
        // opaque field of its own message (TR-06-1 §5.2.6), not RFC 3550
        // padding, and `RttEcho::parse` reads the length from the buffer
        // behind the sub-packet. Pass the same tail `RistReceiverCompound`
        // passed before the slot rework: `rest` un-truncated.
        let echo = parse_body::<RttEcho>(rest)?;
        return Ok(Some((
            TrailingSlot {
                position: Some(position),
                value: TrailingValue::RttEcho(echo),
                padding: Vec::new(),
            },
            head.total,
        )));
    }

    let full_sub = &rest[..head.total];
    // Parse body: the sub-packet minus any P-bit padding, so a modelled
    // parser never sees padding bytes. RTT Echo is the exception — its
    // padding is its own opaque TR-06-1 §5.2.6 field, not RFC 3550 padding.
    // (`GenericNack`/`RangeNack` strip the P-bit padding themselves, and the
    // underlying SDES parser requires the whole claimed sub-packet, so all
    // three are handed the full sub-packet.)
    let value = match head.packet_type {
        PT_SOURCE_DESCRIPTION => TrailingValue::Sdes(parse_body::<SourceDescription>(full_sub)?),
        PT_RTPFB => {
            if head.count != FMT_GENERIC_NACK {
                return Err(Error::InvalidFmt {
                    expected: FMT_GENERIC_NACK,
                    got: head.count,
                });
            }
            TrailingValue::GenericNack(parse_body::<GenericNack>(full_sub)?)
        }
        PT_APP if head.count == SUBTYPE_RANGE_NACK => {
            TrailingValue::RangeNack(parse_body::<RangeNack>(full_sub)?)
        }
        _ => TrailingValue::RttEcho(parse_body::<RttEcho>(full_sub)?),
    };
    // SDES and Generic NACK keep their own P-bit padding; a Range NACK's is
    // preserved in the slot and written back verbatim (RIST-W5).
    let padding_bytes = match value {
        TrailingValue::RangeNack(_) => fill_region(full_sub, head, value.body_len()),
        _ => Vec::new(),
    };
    Ok(Some((
        TrailingSlot {
            position: Some(position),
            value,
            padding: padding_bytes,
        },
        head.total,
    )))
}
/// Walk a whole compound packet: the first sub-packet must be an SR or RR
/// (RFC 3550 §6.1), and a duplicate RTT Echo is rejected (TR-06-1:2020
/// §5.2.6 permits at most one per compound packet).
fn walk(bytes: &[u8], receiver: bool) -> Result<CompoundParts> {
    if bytes.len() < RTCP_HEADER_LEN {
        return Err(Error::BufferTooShort(BufferTooShort {
            need: RTCP_HEADER_LEN,
            have: bytes.len(),
            what: "RTCP common header",
        }));
    }
    let head = Head::parse(bytes)?;
    let (report, report_padding) = ReportPart::parse(bytes, head)?;

    let mut trailing = Vec::new();
    let mut rtt_echo_seen = false;
    let mut sdes_seen = false;
    let mut off = head.total;
    while let Some((mut slot, total)) = next_sub_packet(&bytes[off..], receiver, trailing.len())? {
        if let TrailingValue::RttEcho(_) = slot.value {
            if rtt_echo_seen {
                return Err(Error::DuplicateRttEcho);
            }
            rtt_echo_seen = true;
        }
        if let TrailingValue::Sdes(_) = slot.value {
            if sdes_seen {
                // A second SDES is not modelled; preserve it verbatim.
                slot.value = TrailingValue::Unknown(unknown_from_slot(&slot)?);
                slot.padding = Vec::new();
            }
            sdes_seen = true;
        }
        trailing.push(slot);
        off += total;
    }
    Ok(CompoundParts {
        report,
        report_padding,
        trailing,
    })
}

/// The report's wire length (body plus preserved padding region).
fn report_wire_len(report: &ReportPart, report_padding: &[u8]) -> usize {
    report.wire_len(report_padding)
}

/// Preserve a trailing slot verbatim as an [`UnknownPacket`] at its recorded
/// position: for already-unknown values this is a clone; for modelled values
/// (duplicates, or values carrying padding the typed serializer cannot
/// reproduce) the slot is re-serialized into its exact wire bytes first.
fn unknown_from_slot(slot: &TrailingSlot) -> Result<UnknownPacket> {
    if let TrailingValue::Unknown(unk) = &slot.value {
        return Ok(unk.clone());
    }
    let mut buffer = alloc::vec![0u8; slot.wire_len()];
    slot.serialize_into(&mut buffer)?;
    let head = Head::parse(&buffer)?;
    let payload_end = head.unpadded_end();
    Ok(UnknownPacket {
        packet_type: head.packet_type,
        count: head.count,
        payload: buffer[RTCP_HEADER_LEN..payload_end].to_vec(),
        padding: buffer[payload_end..head.total - 1].to_vec(),
        position: slot.position,
    })
}

// ---------------------------------------------------------------------------
// RistSenderCompound
// ---------------------------------------------------------------------------

/// Build a RIST sender compound RTCP packet (TR-06-1 §5.2.1).
///
/// Structure: [`ReportPart`] (SR, or an empty RR per TR-06-1 §5.2.3) +
/// SDES(CNAME) + optional RTT Echo, followed by any sub-packets this crate
/// does not model (preserved verbatim).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RistSenderCompound {
    /// The Sender Report (or empty Receiver Report) opening the compound.
    pub report: ReportPart,
    /// Preserved padding region of the report sub-packet (P bit set on the
    /// wire), excluding the trailing count byte, which is re-derived on
    /// serialize. Empty when the P bit was clear.
    pub report_padding: Vec<u8>,
    /// The CNAME string for the SDES chunk.
    pub cname: String,
    /// Optional RTT Echo Request or Response.
    pub rtt_echo: Option<RttEcho>,
    /// Sub-packets this crate does not model, preserved verbatim in wire
    /// order.
    pub unknown: Vec<UnknownPacket>,
}

impl RistSenderCompound {
    /// The trailing sub-packets in wire order: the SDES(CNAME) rebuilt from
    /// `cname`, the optional RTT Echo, and every preserved unknown packet.
    /// Unknowns keep the wire positions they were parsed at; the modelled
    /// slots fill the remaining positions in canonical order (SDES first).
    fn trailing(&self) -> Vec<TrailingSlot> {
        let taken: Vec<usize> = self.unknown.iter().filter_map(|unk| unk.position).collect();
        let mut free = (0..).filter(|p| !taken.contains(p));
        let mut slots = alloc::vec![TrailingSlot {
            position: free.next(),
            value: TrailingValue::Sdes(build_sdes(self.report.ssrc(), &self.cname)),
            padding: Vec::new(),
        }];
        if let Some(ref echo) = self.rtt_echo {
            slots.push(TrailingSlot {
                position: free.next(),
                value: TrailingValue::RttEcho(echo.clone()),
                padding: Vec::new(),
            });
        }
        for unk in &self.unknown {
            slots.push(TrailingSlot {
                position: unk.position,
                value: TrailingValue::Unknown(unk.clone()),
                padding: Vec::new(),
            });
        }
        slots.sort_by_key(TrailingSlot::sort_key);
        slots
    }
}

impl Serialize for RistSenderCompound {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        report_wire_len(&self.report, &self.report_padding)
            + self
                .trailing()
                .iter()
                .map(TrailingSlot::wire_len)
                .sum::<usize>()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len)?;

        let mut off = 0;
        off += self
            .report
            .serialize_with_padding(&self.report_padding, &mut buf[off..])?;
        for slot in self.trailing() {
            off += slot.serialize_into(&mut buf[off..])?;
        }

        Ok(off)
    }
}

impl<'a> Parse<'a> for RistSenderCompound {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let parts = walk(bytes, false)?;
        let mut cname: Option<String> = None;
        let mut rtt_echo = None;
        let mut unknown = Vec::new();

        for slot in &parts.trailing {
            match &slot.value {
                TrailingValue::Sdes(sdes) => {
                    if cname.is_none() && sdes.padding.is_none() {
                        cname = Some(extract_cname(sdes)?);
                    } else {
                        unknown.push(unknown_from_slot(slot)?);
                    }
                }
                TrailingValue::RttEcho(echo) => {
                    if rtt_echo.is_none() {
                        rtt_echo = Some(echo.clone());
                    } else {
                        unknown.push(unknown_from_slot(slot)?);
                    }
                }
                _ => unknown.push(unknown_from_slot(slot)?),
            }
        }

        Ok(RistSenderCompound {
            report: parts.report,
            report_padding: parts.report_padding,
            cname: cname.ok_or(Error::MissingCname)?,
            rtt_echo,
            unknown,
        })
    }
}

// ---------------------------------------------------------------------------
// RistReceiverCompound
// ---------------------------------------------------------------------------

/// Build a RIST receiver compound RTCP packet (TR-06-1 §5.2.1).
///
/// Structure: [`ReportPart`] (RR with 0 or 1 report blocks) + SDES(CNAME) +
/// optional Generic/Range NACKs + optional RTT Echo. Sub-packets the crate
/// does not model — and any NACK/SDES/RTT-Echo carrying P-bit padding, which
/// is only preserved verbatim — are kept in `unknown` at their wire positions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RistReceiverCompound {
    /// The Receiver Report opening the compound.
    pub report: ReportPart,
    /// Preserved padding region of the report sub-packet (P bit set on the
    /// wire), excluding the trailing count byte, which is re-derived on
    /// serialize. Empty when the P bit was clear.
    pub report_padding: Vec<u8>,
    /// The CNAME string for the SDES chunk.
    pub cname: String,
    /// Optional Generic NACKs (RFC 4585, PT 205).
    pub nacks: Vec<GenericNack>,
    /// Optional Range NACKs (RIST APP, PT 204).
    pub range_nacks: Vec<RangeNack>,
    /// Optional RTT Echo Request or Response.
    pub rtt_echo: Option<RttEcho>,
    /// Sub-packets this crate does not model (or modelled sub-packets
    /// carrying padding/duplicates), preserved verbatim at their wire
    /// positions.
    pub unknown: Vec<UnknownPacket>,
}

impl RistReceiverCompound {
    /// The trailing sub-packets in wire order: the SDES(CNAME) rebuilt from
    /// `cname`, the NACK/RTT-Echo slots, and every preserved unknown, each
    /// sorted by its recorded wire position.
    fn trailing(&self) -> Vec<TrailingSlot> {
        // Positions after the report: parsed unknowns keep the wire positions
        // they were walked at; the modelled slots (SDES, NACKs, RTT Echo)
        // fill the remaining positions in canonical order (SDES first, then
        // Generic NACKs, Range NACKs, RTT Echo).
        let taken: Vec<usize> = self.unknown.iter().filter_map(|unk| unk.position).collect();
        let mut free = (0..).filter(|p| !taken.contains(p));
        let mut slots = Vec::new();
        slots.push(TrailingSlot {
            position: free.next(),
            value: TrailingValue::Sdes(build_sdes(self.report.ssrc(), &self.cname)),
            padding: Vec::new(),
        });
        for nack in &self.nacks {
            slots.push(TrailingSlot {
                position: free.next(),
                value: TrailingValue::GenericNack(nack.clone()),
                padding: Vec::new(),
            });
        }
        for rn in &self.range_nacks {
            slots.push(TrailingSlot {
                position: free.next(),
                value: TrailingValue::RangeNack(rn.clone()),
                padding: rn.padding.clone(),
            });
        }
        if let Some(ref echo) = self.rtt_echo {
            slots.push(TrailingSlot {
                position: free.next(),
                value: TrailingValue::RttEcho(echo.clone()),
                padding: Vec::new(),
            });
        }
        for unk in &self.unknown {
            slots.push(TrailingSlot {
                position: unk.position,
                value: TrailingValue::Unknown(unk.clone()),
                padding: Vec::new(),
            });
        }
        slots.sort_by_key(TrailingSlot::sort_key);
        slots
    }
}

impl Serialize for RistReceiverCompound {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        report_wire_len(&self.report, &self.report_padding)
            + self
                .trailing()
                .iter()
                .map(TrailingSlot::wire_len)
                .sum::<usize>()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len)?;

        let mut off = 0;
        off += self
            .report
            .serialize_with_padding(&self.report_padding, &mut buf[off..])?;
        for slot in self.trailing() {
            off += slot.serialize_into(&mut buf[off..])?;
        }
        Ok(off)
    }
}

impl<'a> Parse<'a> for RistReceiverCompound {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let parts = walk(bytes, true)?;
        let mut cname: Option<String> = None;
        let mut nacks = Vec::new();
        let mut range_nacks = Vec::new();
        let mut rtt_echo = None;
        let mut unknown = Vec::new();

        for slot in &parts.trailing {
            match &slot.value {
                TrailingValue::Sdes(sdes) => {
                    if cname.is_none() && sdes.padding.is_none() {
                        cname = Some(extract_cname(sdes)?);
                    } else {
                        unknown.push(unknown_from_slot(slot)?);
                    }
                }
                TrailingValue::GenericNack(nack) => {
                    if nack.padding.is_none() {
                        nacks.push(nack.clone());
                    } else {
                        unknown.push(unknown_from_slot(slot)?);
                    }
                }
                TrailingValue::RangeNack(rn) => {
                    if slot.padding.is_empty() {
                        range_nacks.push(rn.clone());
                    } else {
                        unknown.push(unknown_from_slot(slot)?);
                    }
                }
                TrailingValue::RttEcho(echo) => {
                    if rtt_echo.is_some() {
                        unknown.push(unknown_from_slot(slot)?);
                    } else {
                        rtt_echo = Some(echo.clone());
                    }
                }
                TrailingValue::Unknown(_) => unknown.push(unknown_from_slot(slot)?),
            }
        }

        Ok(RistReceiverCompound {
            report: parts.report,
            report_padding: parts.report_padding,
            cname: cname.ok_or(Error::MissingCname)?,
            nacks,
            range_nacks,
            rtt_echo,
            unknown,
        })
    }
}
