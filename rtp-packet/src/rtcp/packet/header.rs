use super::*;

pub(super) fn open_packet<'a>(
    bytes: &'a [u8],
    pt: u8,
    expect: &'static str,
    what: &'static str,
    padding_what: &'static str,
) -> Result<(CommonHeader, &'a [u8], Option<RtcpPadding>)> {
    let hdr = CommonHeader::parse(bytes)?;
    if hdr.packet_type != pt {
        return Err(Error::InvalidValue(
            broadcast_core::error::InvalidValue::new("rtcp_pt", hdr.packet_type as u64, expect),
        ));
    }
    let total = hdr.total_len();
    need_in(bytes, total, what)?;
    let wire = &bytes[RTCP_HEADER_LEN..total];
    let padding = RtcpPadding::from_wire(wire, hdr.padding, padding_what)?;
    let (body, padding) = split_padding(wire, padding.as_ref())?;
    Ok((hdr, body, padding))
}

pub(super) fn write_packet_header(
    buf: &mut [u8],
    count: u8,
    pt: u8,
    len: usize,
    padded: bool,
) -> Result<()> {
    let mut hdr = CommonHeader::new(count, pt, length_words_minus_one(len)?);
    hdr.padding = padded;
    hdr.write(&mut buf[0..RTCP_HEADER_LEN])
}

pub(super) fn write_padding_tail(buf: &mut [u8], off: usize, padding: &Option<RtcpPadding>) {
    if let Some(padding) = padding {
        buf[off..off + padding.octets().len()].copy_from_slice(padding.octets());
    }
}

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
    /// Payload-specific feedback (PT 206, RFC 4585 §6.1).
    PayloadFeedback,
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
            PT_PSFB => RtcpPacketType::PayloadFeedback,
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
            RtcpPacketType::PayloadFeedback => PT_PSFB,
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
            RtcpPacketType::PayloadFeedback => "PSFB",
            RtcpPacketType::Unknown(_) => "reserved",
        }
    }
}

broadcast_core::impl_spec_display!(RtcpPacketType, Unknown);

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
pub(super) fn length_words_minus_one(total_len: usize) -> Result<u16> {
    let words = (total_len / WORD_LEN).saturating_sub(1);
    u16::try_from(words).map_err(|_| {
        Error::InvalidValue(broadcast_core::error::InvalidValue::new(
            "rtcp_length",
            total_len as u64,
            "packet exceeds the 16-bit RTCP length field (max 262140 bytes)",
        ))
    })
}
