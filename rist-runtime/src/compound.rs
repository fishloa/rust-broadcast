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
    CompoundPacket, GenericNack, PT_RECEIVER_REPORT, PT_SENDER_REPORT, PT_SOURCE_DESCRIPTION,
    ReceiverReport, RtcpPadding, SdesChunk, SdesItem, SdesItemType, SenderReport,
    SourceDescription, SubPacket, write_sub_packet,
};

use crate::error::{Error, Result};
use crate::nack::RangeNack;
use crate::rtt_echo::RttEcho;
use crate::{
    FMT_GENERIC_NACK, PT_APP, PT_RTPFB, RTCP_HEADER_LEN, SUBTYPE_RANGE_NACK,
    SUBTYPE_RTT_ECHO_REQUEST, SUBTYPE_RTT_ECHO_RESPONSE,
};

// ---------------------------------------------------------------------------
// Wire constants
// ---------------------------------------------------------------------------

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

    /// Parse the report from `sub` (its packet type selects SR or RR),
    /// returning it together with its preserved padding fill (empty when the P
    /// bit was clear).
    ///
    /// The report keeps its padding through `rtp_packet::rtcp`'s own
    /// [`RtcpPadding`]; this crate only refuses a non-zero fill, which RFC
    /// 3550 §6.4.1 does not define, rather than silently reproducing it.
    fn parse(sub: SubPacket<'_>) -> Result<(Self, Vec<u8>)> {
        let full = sub.bytes();
        match sub.header().packet_type {
            PT_SENDER_REPORT => {
                let mut sr = parse_body::<SenderReport>(full)?;
                let fill = zero_fill(sr.padding.take(), sub)?;
                Ok((ReportPart::Sr(sr), fill))
            }
            PT_RECEIVER_REPORT => {
                let mut rr = parse_body::<ReceiverReport>(full)?;
                let fill = zero_fill(rr.padding.take(), sub)?;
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
fn zero_fill(padding: Option<RtcpPadding>, sub: SubPacket<'_>) -> Result<Vec<u8>> {
    let Some(padding) = padding else {
        return Ok(Vec::new());
    };
    if !padding.is_zero_fill() {
        return Err(Error::InvalidPaddingCount {
            count: sub.padding_len()?,
            body: sub.body()?.len(),
        });
    }
    Ok(padding.fill().to_vec())
}

/// Wire bytes a padding `fill` occupies: the fill and the count octet, or
/// nothing when there is no padding.
fn padding_wire_len(fill: &[u8]) -> usize {
    if fill.is_empty() { 0 } else { fill.len() + 1 }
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

    /// Wrap the sub-packet `sub` found at `position`, keeping its body and its
    /// padding region verbatim (the count octet is re-derived on serialize).
    fn from_sub(sub: SubPacket<'_>, position: usize) -> Result<Self> {
        let header = sub.header();
        Ok(UnknownPacket {
            packet_type: header.packet_type,
            count: header.count,
            payload: sub.body()?.to_vec(),
            padding: sub.padding_fill()?.to_vec(),
            position: Some(position),
        })
    }

    /// Total wire length of this unknown sub-packet: common header + payload
    /// + the preserved padding region + the count byte.
    fn wire_len(&self) -> usize {
        RTCP_HEADER_LEN + self.payload.len() + padding_wire_len(&self.padding)
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        write_sub_packet(
            buf,
            self.count,
            self.packet_type,
            &self.payload,
            &self.padding,
        )
        .map_err(Error::from)
    }
}

/// A trailing sub-packet slot: the typed value (or preserved unknown) at its
/// wire position (index after the report; `None` = hand-built, appended).
#[derive(Debug, Clone, PartialEq, Eq)]
struct TrailingSlot {
    position: Option<usize>,
    value: TrailingValue,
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
    fn wire_len(&self) -> usize {
        match self {
            TrailingValue::Sdes(sdes) => sdes.serialized_len(),
            TrailingValue::GenericNack(nack) => nack.serialized_len(),
            TrailingValue::RangeNack(rn) => rn.serialized_len(),
            TrailingValue::RttEcho(echo) => echo.serialized_len(),
            TrailingValue::Unknown(unk) => unk.wire_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            TrailingValue::Sdes(sdes) => sdes.serialize_into(buf).map_err(Error::Rtcp),
            TrailingValue::GenericNack(nack) => nack.serialize_into(buf).map_err(Error::Rtcp),
            TrailingValue::RangeNack(rn) => rn.serialize_into(buf),
            TrailingValue::RttEcho(echo) => echo.serialize_into(buf),
            TrailingValue::Unknown(unk) => unk.serialize_into(buf),
        }
    }
}

impl TrailingSlot {
    fn wire_len(&self) -> usize {
        self.value.wire_len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        self.value.serialize_into(buf)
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

/// Classify one trailing sub-packet and preserve its padding region.
///
/// When `receiver` is true the receiver-side RIST types (Generic NACK,
/// Range/RTT-Echo APP subtypes) are decoded, and an unexpected FMT/subtype
/// for those PTs is an error. Any other PT — including an SR/RR appearing
/// after the first position — is preserved verbatim as [`UnknownPacket`] so
/// the compound still round-trips.
fn classify(sub: SubPacket<'_>, receiver: bool, position: usize) -> Result<TrailingSlot> {
    let header = sub.header();
    let value = if !modelled(header.packet_type, receiver, header.count) {
        TrailingValue::Unknown(UnknownPacket::from_sub(sub, position)?)
    } else {
        let bytes = sub.bytes();
        match header.packet_type {
            PT_SOURCE_DESCRIPTION => TrailingValue::Sdes(parse_body::<SourceDescription>(bytes)?),
            PT_RTPFB => TrailingValue::GenericNack(parse_body::<GenericNack>(bytes)?),
            PT_APP if header.count == SUBTYPE_RANGE_NACK => {
                TrailingValue::RangeNack(parse_body::<RangeNack>(bytes)?)
            }
            _ => TrailingValue::RttEcho(parse_body::<RttEcho>(bytes)?),
        }
    };
    Ok(TrailingSlot {
        position: Some(position),
        value,
    })
}

/// Walk a whole compound packet: the first sub-packet must be an SR or RR
/// (RFC 3550 §6.1), and a duplicate RTT Echo is rejected (TR-06-1:2020
/// §5.2.6 permits at most one per compound packet).
fn walk(bytes: &[u8], receiver: bool) -> Result<CompoundParts> {
    let mut subs = CompoundPacket::sub_packets(bytes).map(|sub| {
        let sub = sub?;
        sub.padding_len()?;
        Ok::<_, Error>(sub)
    });
    let first = subs.next().transpose()?.ok_or(BufferTooShort {
        need: RTCP_HEADER_LEN,
        have: bytes.len(),
        what: "RTCP common header",
    })?;
    let (report, report_padding) = ReportPart::parse(first)?;

    let mut trailing = Vec::new();
    let mut rtt_echo_seen = false;
    let mut sdes_seen = false;
    for sub in subs {
        let mut slot = classify(sub?, receiver, trailing.len())?;
        if let TrailingValue::RttEcho(_) = slot.value {
            if rtt_echo_seen {
                return Err(Error::DuplicateRttEcho);
            }
            rtt_echo_seen = true;
        }
        if let TrailingValue::Sdes(_) = slot.value {
            if sdes_seen {
                slot.value = TrailingValue::Unknown(unknown_from_slot(&slot)?);
            }
            sdes_seen = true;
        }
        trailing.push(slot);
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
    let sub = CompoundPacket::sub_packets(&buffer)
        .next()
        .ok_or(BufferTooShort {
            need: RTCP_HEADER_LEN,
            have: buffer.len(),
            what: "RTCP common header",
        })??;
    UnknownPacket::from_sub(sub, slot.position.unwrap_or_default()).map(|unk| UnknownPacket {
        position: slot.position,
        ..unk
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
        }];
        if let Some(ref echo) = self.rtt_echo {
            slots.push(TrailingSlot {
                position: free.next(),
                value: TrailingValue::RttEcho(echo.clone()),
            });
        }
        for unk in &self.unknown {
            slots.push(TrailingSlot {
                position: unk.position,
                value: TrailingValue::Unknown(unk.clone()),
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
        need_out(buf, len, "RistSenderCompound")?;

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
        });
        for nack in &self.nacks {
            slots.push(TrailingSlot {
                position: free.next(),
                value: TrailingValue::GenericNack(nack.clone()),
            });
        }
        for rn in &self.range_nacks {
            slots.push(TrailingSlot {
                position: free.next(),
                value: TrailingValue::RangeNack(rn.clone()),
            });
        }
        if let Some(ref echo) = self.rtt_echo {
            slots.push(TrailingSlot {
                position: free.next(),
                value: TrailingValue::RttEcho(echo.clone()),
            });
        }
        for unk in &self.unknown {
            slots.push(TrailingSlot {
                position: unk.position,
                value: TrailingValue::Unknown(unk.clone()),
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
        need_out(buf, len, "RistReceiverCompound")?;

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
                    if rn.padding.is_empty() {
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
