//! RIST compound RTCP packets — VSF TR-06-1:2020 §5.2.1.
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
//! Both are checked layouts over `rtp_packet::rtcp` values, not a model of
//! their own: the sub-packets after the report are the [`RtcpPacket`]s the
//! compound parser produced, in wire order, each carrying its own padding, and
//! a sub-packet that is malformed or not modelled is the verbatim
//! [`RtcpPacket::Unknown`]. [`RttEcho`] and [`RangeNack`] are typed views of
//! the APP packets that carry them ([`RttEcho::to_app`], [`RangeNack::to_app`]
//! and `TryFrom<&App>`), and a Generic NACK is `rtp_packet`'s own
//! [`GenericNack`]. Both types implement [`Parse`]/[`Serialize`] and
//! round-trip byte-for-byte.

use alloc::string::String;
use alloc::vec::Vec;
use broadcast_core::error::BufferTooShort;
use broadcast_core::len::need_out;

use broadcast_core::{Parse, Serialize};
use rtp_packet::rtcp::{
    CompoundPacket, GenericNack, ReceiverReport, RtcpPacket, SdesChunk, SdesItem, SdesItemType,
    SenderReport, SourceDescription, TransportFeedback,
};

use crate::error::{Error, Result};
use crate::nack::RangeNack;
use crate::rtt_echo::RttEcho;
use crate::{
    FMT_GENERIC_NACK, PT_APP, PT_RTPFB, RTCP_HEADER_LEN, SUBTYPE_RANGE_NACK,
    SUBTYPE_RTT_ECHO_REQUEST, SUBTYPE_RTT_ECHO_RESPONSE,
};
use rtp_packet::rtcp::{PT_RECEIVER_REPORT, PT_SENDER_REPORT, PT_SOURCE_DESCRIPTION};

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

    fn serialized_len(&self) -> usize {
        match self {
            ReportPart::Sr(sr) => sr.serialized_len(),
            ReportPart::Rr(rr) => rr.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            ReportPart::Sr(sr) => sr.serialize_into(buf).map_err(Error::from),
            ReportPart::Rr(rr) => rr.serialize_into(buf).map_err(Error::from),
        }
    }
}

broadcast_core::impl_spec_display!(ReportPart);

impl From<ReportPart> for RtcpPacket {
    fn from(report: ReportPart) -> Self {
        match report {
            ReportPart::Sr(sr) => RtcpPacket::SenderReport(sr),
            ReportPart::Rr(rr) => RtcpPacket::ReceiverReport(rr),
        }
    }
}

fn has_cname(sdes: &SourceDescription) -> bool {
    sdes.chunks
        .iter()
        .flat_map(|chunk| chunk.items.iter())
        .any(|item| item.item_type == SdesItemType::CName)
}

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

/// Is this a RIST message this layout types (and so refuses when malformed)?
/// The RTT Echo (APP subtypes 2 and 3) is bidirectional — TR-06-1 §5.2.6 has
/// the sender embed a Request in its SR compound and the receiver answer with a
/// Response — while Generic and Range NACKs are the receiver's alone.
fn modelled(packet_type: u8, count: u8, receiver: bool) -> bool {
    match packet_type {
        PT_SOURCE_DESCRIPTION => true,
        PT_RTPFB => receiver && count == FMT_GENERIC_NACK,
        PT_APP => {
            matches!(count, SUBTYPE_RTT_ECHO_REQUEST | SUBTYPE_RTT_ECHO_RESPONSE)
                || (receiver && count == SUBTYPE_RANGE_NACK)
        }
        _ => false,
    }
}

/// The report and every following sub-packet, in wire order.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Layout {
    report: ReportPart,
    rest: Vec<RtcpPacket>,
}

impl Layout {
    fn new(report: ReportPart, cname: &str) -> Self {
        let sdes = build_sdes(report.ssrc(), cname);
        Layout {
            report,
            rest: alloc::vec![RtcpPacket::SourceDescription(sdes)],
        }
    }

    fn from_compound(compound: CompoundPacket, receiver: bool) -> Result<Self> {
        let mut packets = compound.packets.into_iter();
        let first = packets.next().ok_or(BufferTooShort {
            need: RTCP_HEADER_LEN,
            have: 0,
            what: "RTCP common header",
        })?;
        let report = match first {
            RtcpPacket::SenderReport(sr) => ReportPart::Sr(sr),
            RtcpPacket::ReceiverReport(rr) => ReportPart::Rr(rr),
            RtcpPacket::Unknown {
                packet_type: packet_type @ (PT_SENDER_REPORT | PT_RECEIVER_REPORT),
                ..
            } => {
                strict_error(&first)?;
                return Err(Error::UnexpectedPacketType(packet_type));
            }
            other => return Err(Error::UnexpectedPacketType(other.packet_type().pt())),
        };
        let layout = Layout {
            report,
            rest: packets.collect(),
        };
        layout.check(receiver)?;
        Ok(layout)
    }

    fn parse(bytes: &[u8], receiver: bool) -> Result<Self> {
        if bytes.is_empty() {
            return Err(Error::BufferTooShort(BufferTooShort {
                need: RTCP_HEADER_LEN,
                have: 0,
                what: "RTCP common header",
            }));
        }
        let parsed = CompoundPacket::parse_lenient(bytes)?;
        Layout::from_compound(parsed.compound, receiver)
    }

    fn check(&self, receiver: bool) -> Result<()> {
        let mut echoes = 0usize;
        let mut cname = false;
        for packet in &self.rest {
            match packet {
                RtcpPacket::SourceDescription(sdes) => cname |= has_cname(sdes),
                RtcpPacket::App(app) => match app.subtype {
                    SUBTYPE_RTT_ECHO_REQUEST | SUBTYPE_RTT_ECHO_RESPONSE => {
                        RttEcho::try_from(app)?;
                        echoes += 1;
                    }
                    SUBTYPE_RANGE_NACK if receiver => {
                        RangeNack::try_from(app)?;
                    }
                    _ => {}
                },
                RtcpPacket::Unknown {
                    packet_type, count, ..
                } if modelled(*packet_type, *count, receiver) => strict_error(packet)?,
                _ => {}
            }
        }
        if echoes > 1 {
            return Err(Error::DuplicateRttEcho);
        }
        if !cname {
            return Err(Error::MissingCname);
        }
        Ok(())
    }

    fn with_packet(mut self, packet: RtcpPacket, receiver: bool) -> Result<Self> {
        self.rest.push(packet);
        self.check(receiver)?;
        Ok(self)
    }

    fn cname(&self) -> Option<&str> {
        self.rest.iter().find_map(|packet| match packet {
            RtcpPacket::SourceDescription(sdes) => sdes
                .chunks
                .iter()
                .flat_map(|chunk| chunk.items.iter())
                .find(|item| item.item_type == SdesItemType::CName)
                .map(|item| item.text.as_str()),
            _ => None,
        })
    }

    fn rtt_echo(&self) -> Result<Option<RttEcho>> {
        self.rest
            .iter()
            .find_map(|packet| match packet {
                RtcpPacket::App(app)
                    if matches!(
                        app.subtype,
                        SUBTYPE_RTT_ECHO_REQUEST | SUBTYPE_RTT_ECHO_RESPONSE
                    ) =>
                {
                    Some(RttEcho::try_from(app))
                }
                _ => None,
            })
            .transpose()
    }

    fn nacks(&self) -> impl Iterator<Item = &GenericNack> {
        self.rest.iter().filter_map(|packet| match packet {
            RtcpPacket::TransportFeedback(TransportFeedback::GenericNack(nack)) => Some(nack),
            _ => None,
        })
    }

    fn range_nacks(&self) -> Result<Vec<RangeNack>> {
        self.rest
            .iter()
            .filter_map(|packet| match packet {
                RtcpPacket::App(app) if app.subtype == SUBTYPE_RANGE_NACK => {
                    Some(RangeNack::try_from(app))
                }
                _ => None,
            })
            .collect()
    }

    fn serialized_len(&self) -> usize {
        self.report.serialized_len()
            + self
                .rest
                .iter()
                .map(RtcpPacket::serialized_len)
                .sum::<usize>()
    }

    fn serialize_into(&self, buf: &mut [u8], what: &'static str) -> Result<usize> {
        need_out(buf, self.serialized_len(), what)?;
        let mut off = self.report.serialize_into(buf)?;
        for packet in &self.rest {
            off += packet.serialize_into(&mut buf[off..])?;
        }
        Ok(off)
    }

    fn into_compound(self) -> CompoundPacket {
        let mut packets = Vec::with_capacity(1 + self.rest.len());
        packets.push(self.report.into());
        packets.extend(self.rest);
        CompoundPacket { packets }
    }
}

/// The error a verbatim sub-packet of a modelled type would have had under a
/// strict parse; `Ok` when that parse succeeds (the typed form just did not
/// reproduce the bytes, so the verbatim one stays).
fn strict_error(packet: &RtcpPacket) -> Result<()> {
    if let RtcpPacket::Unknown {
        padding: true,
        payload,
        ..
    } = packet
    {
        rtp_packet::rtcp::padding_count(payload)?;
    }
    let bytes = packet.try_to_bytes()?;
    RtcpPacket::parse(&bytes)?;
    Ok(())
}

/// A RIST sender compound RTCP packet (TR-06-1 §5.2.1): [`ReportPart`] (SR, or
/// an empty RR per TR-06-1 §5.2.3) + SDES(CNAME) + optional RTT Echo, followed
/// by whatever else the packet carried, kept as `rtp_packet::rtcp` values in
/// wire order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RistSenderCompound(Layout);

impl RistSenderCompound {
    /// A compound of `report` and an SDES carrying `cname`.
    pub fn new(report: ReportPart, cname: &str) -> Self {
        RistSenderCompound(Layout::new(report, cname))
    }

    /// Check `compound` against the sender layout.
    ///
    /// # Errors
    ///
    /// [`Error::UnexpectedPacketType`], [`Error::MissingCname`],
    /// [`Error::DuplicateRttEcho`], or the error of a malformed RTT Echo or
    /// SDES.
    pub fn from_compound(compound: CompoundPacket) -> Result<Self> {
        Layout::from_compound(compound, false).map(RistSenderCompound)
    }

    /// Append an RTT Echo.
    ///
    /// # Errors
    ///
    /// [`Error::DuplicateRttEcho`] when the compound has one, or the error of
    /// [`RttEcho::to_app`].
    pub fn with_rtt_echo(self, echo: &RttEcho) -> Result<Self> {
        self.with_packet(RtcpPacket::App(echo.to_app()?))
    }

    /// Append any other sub-packet after the existing ones.
    ///
    /// # Errors
    ///
    /// The layout errors of [`from_compound`](Self::from_compound).
    pub fn with_packet(self, packet: RtcpPacket) -> Result<Self> {
        self.0.with_packet(packet, false).map(RistSenderCompound)
    }

    /// The opening report.
    pub fn report(&self) -> &ReportPart {
        &self.0.report
    }

    /// The CNAME of the first SDES that carries one; a checked compound
    /// always has it.
    pub fn cname(&self) -> Option<&str> {
        self.0.cname()
    }

    /// The RTT Echo, when the compound carries one.
    ///
    /// # Errors
    ///
    /// The error of a malformed RTT Echo, which a checked compound does not
    /// hold.
    pub fn rtt_echo(&self) -> Result<Option<RttEcho>> {
        self.0.rtt_echo()
    }

    /// The sub-packets after the report, in wire order.
    pub fn packets(&self) -> &[RtcpPacket] {
        &self.0.rest
    }

    /// This compound as `rtp_packet`'s compound packet.
    pub fn into_compound(self) -> CompoundPacket {
        self.0.into_compound()
    }
}

impl Serialize for RistSenderCompound {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        self.0.serialized_len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        self.0.serialize_into(buf, "RistSenderCompound")
    }
}

impl<'a> Parse<'a> for RistSenderCompound {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Layout::parse(bytes, false).map(RistSenderCompound)
    }
}

/// A RIST receiver compound RTCP packet (TR-06-1 §5.2.1): [`ReportPart`] (RR
/// with 0 or 1 report blocks) + SDES(CNAME) + optional Generic/Range NACKs +
/// optional RTT Echo, followed by whatever else the packet carried, kept as
/// `rtp_packet::rtcp` values in wire order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RistReceiverCompound(Layout);

impl RistReceiverCompound {
    /// A compound of `report` and an SDES carrying `cname`.
    pub fn new(report: ReportPart, cname: &str) -> Self {
        RistReceiverCompound(Layout::new(report, cname))
    }

    /// Check `compound` against the receiver layout.
    ///
    /// # Errors
    ///
    /// [`Error::UnexpectedPacketType`], [`Error::MissingCname`],
    /// [`Error::DuplicateRttEcho`], or the error of a malformed NACK, RTT Echo
    /// or SDES.
    pub fn from_compound(compound: CompoundPacket) -> Result<Self> {
        Layout::from_compound(compound, true).map(RistReceiverCompound)
    }

    /// Append a Generic NACK (RFC 4585 §6.2.1).
    ///
    /// # Errors
    ///
    /// The layout errors of [`from_compound`](Self::from_compound).
    pub fn with_nack(self, nack: GenericNack) -> Result<Self> {
        self.with_packet(RtcpPacket::TransportFeedback(
            TransportFeedback::GenericNack(nack),
        ))
    }

    /// Append a Range NACK (TR-06-1 §5.3.2.2).
    ///
    /// # Errors
    ///
    /// The error of [`RangeNack::to_app`].
    pub fn with_range_nack(self, nack: &RangeNack) -> Result<Self> {
        self.with_packet(RtcpPacket::App(nack.to_app()?))
    }

    /// Append an RTT Echo.
    ///
    /// # Errors
    ///
    /// [`Error::DuplicateRttEcho`] when the compound has one, or the error of
    /// [`RttEcho::to_app`].
    pub fn with_rtt_echo(self, echo: &RttEcho) -> Result<Self> {
        self.with_packet(RtcpPacket::App(echo.to_app()?))
    }

    /// Append any other sub-packet after the existing ones.
    ///
    /// # Errors
    ///
    /// The layout errors of [`from_compound`](Self::from_compound).
    pub fn with_packet(self, packet: RtcpPacket) -> Result<Self> {
        self.0.with_packet(packet, true).map(RistReceiverCompound)
    }

    /// The opening report.
    pub fn report(&self) -> &ReportPart {
        &self.0.report
    }

    /// The CNAME of the first SDES that carries one; a checked compound
    /// always has it.
    pub fn cname(&self) -> Option<&str> {
        self.0.cname()
    }

    /// The Generic NACKs, in wire order.
    pub fn nacks(&self) -> impl Iterator<Item = &GenericNack> {
        self.0.nacks()
    }

    /// The Range NACKs, in wire order.
    ///
    /// # Errors
    ///
    /// The error of a malformed Range NACK, which a checked compound does not
    /// hold.
    pub fn range_nacks(&self) -> Result<Vec<RangeNack>> {
        self.0.range_nacks()
    }

    /// The RTT Echo, when the compound carries one.
    ///
    /// # Errors
    ///
    /// The error of a malformed RTT Echo, which a checked compound does not
    /// hold.
    pub fn rtt_echo(&self) -> Result<Option<RttEcho>> {
        self.0.rtt_echo()
    }

    /// The sub-packets after the report, in wire order.
    pub fn packets(&self) -> &[RtcpPacket] {
        &self.0.rest
    }

    /// This compound as `rtp_packet`'s compound packet.
    pub fn into_compound(self) -> CompoundPacket {
        self.0.into_compound()
    }
}

impl Serialize for RistReceiverCompound {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        self.0.serialized_len()
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        self.0.serialize_into(buf, "RistReceiverCompound")
    }
}

impl<'a> Parse<'a> for RistReceiverCompound {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Layout::parse(bytes, true).map(RistReceiverCompound)
    }
}
