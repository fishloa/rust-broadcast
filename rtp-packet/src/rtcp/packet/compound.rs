use super::*;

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
    /// A payload-specific feedback packet (PT 206, RFC 4585 §6.1).
    PayloadFeedback(PayloadFeedback),
    /// A packet this crate keeps verbatim: a type it does not model (e.g.
    /// XR=207 [RFC 3611]) or, inside a lenient compound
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
            RtcpPacket::PayloadFeedback(_) => RtcpPacketType::PayloadFeedback,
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
            RtcpPacketType::PayloadFeedback => {
                RtcpPacket::PayloadFeedback(PayloadFeedback::parse(bytes)?)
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
            RtcpPacket::PayloadFeedback(p) => p.serialized_len(),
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
            RtcpPacket::PayloadFeedback(p) => p.serialize_into(buf),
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
    /// relaxed per RFC 5506 §3.4.2 (a lower-layer datagram's first RTCP
    /// packet need not carry payload type 200 or 201, SR or RR) to also
    /// accept a leading packet of unrecognized PT.
    fn check_leading_report(&self) -> Result<()> {
        match self.packets.first() {
            Some(p)
                if p.is_report()
                    || matches!(
                        p,
                        RtcpPacket::Unknown { .. }
                            | RtcpPacket::TransportFeedback(_)
                            | RtcpPacket::PayloadFeedback(_)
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
