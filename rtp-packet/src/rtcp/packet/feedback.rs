use super::*;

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
        write_padding_tail(buf, off, &self.padding);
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
        write_padding_tail(buf, off, &self.padding);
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
    /// Any other feedback message type of PT 205.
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
        if hdr.packet_type != PT_RTPFB {
            return Err(Error::InvalidPacketType {
                expected: PT_RTPFB,
                got: hdr.packet_type,
            });
        }
        if hdr.count == FMT_GENERIC_NACK {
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
// PictureLossIndication (RFC 4585 §6.3.1, PT 206 FMT 1)
// ---------------------------------------------------------------------------

/// Byte length of a Picture Loss Indication (RFC 4585 §6.3.1.2): the common
/// header' length field is 2 and there is no feedback control information, so
/// the packet is three 32-bit words.
pub const PLI_LEN: usize = RTCP_HEADER_LEN + 2 * WORD_LEN;

/// A Picture Loss Indication (RFC 4585 §6.3.1, PSFB, PT 206, `FMT` 1): a
/// payload-specific feedback packet with no parameters, sent when the receiver
/// lost an undefined amount of coded video data of one media source.
///
/// Inside [`RtcpPacket`] it is the [`PayloadFeedback::PictureLossIndication`]
/// variant.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct PictureLossIndication {
    /// SSRC of the packet sender (the receiver asking for a key picture).
    pub sender_ssrc: Ssrc,
    /// SSRC of the media source the encoder is asked to send a key picture for.
    pub media_ssrc: Ssrc,
}

impl PictureLossIndication {
    /// A Picture Loss Indication for `media_ssrc` from `sender_ssrc`.
    pub fn new(sender_ssrc: Ssrc, media_ssrc: Ssrc) -> Self {
        Self {
            sender_ssrc,
            media_ssrc,
        }
    }
}

impl<'a> Parse<'a> for PictureLossIndication {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let hdr = CommonHeader::parse(bytes)?;
        if hdr.packet_type != PT_PSFB {
            return Err(Error::InvalidPacketType {
                expected: PT_PSFB,
                got: hdr.packet_type,
            });
        }
        if hdr.count != FMT_PLI {
            return Err(Error::InvalidFmt {
                expected: FMT_PLI,
                got: hdr.count,
            });
        }
        let total = hdr.total_len();
        need_in(bytes, total, "Picture Loss Indication")?;
        if hdr.padding {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "pli_padding",
                    u64::from(hdr.padding),
                    "a Picture Loss Indication has a length field of 2 and no feedback control information, so it cannot carry padding (RFC 4585 §6.3.1.2)",
                ),
            ));
        }
        if total != PLI_LEN {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "pli_len",
                    total as u64,
                    "a Picture Loss Indication has a length field of 2 and no feedback control information",
                ),
            ));
        }
        Ok(PictureLossIndication {
            sender_ssrc: Ssrc::new(
                broadcast_core::wire::Reader::at(bytes, NACK_SENDER_SSRC_OFFSET)
                    .u32("PLI sender SSRC")?,
            ),
            media_ssrc: Ssrc::new(
                broadcast_core::wire::Reader::at(bytes, NACK_MEDIA_SSRC_OFFSET)
                    .u32("PLI media SSRC")?,
            ),
        })
    }
}

impl Serialize for PictureLossIndication {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        PLI_LEN
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        need_out(buf, PLI_LEN, "PictureLossIndication")?;
        let mut hdr = CommonHeader::new(FMT_PLI, PT_PSFB, length_words_minus_one(PLI_LEN)?);
        hdr.padding = false;
        hdr.write(&mut buf[..RTCP_HEADER_LEN])?;
        buf[NACK_SENDER_SSRC_OFFSET..NACK_MEDIA_SSRC_OFFSET]
            .copy_from_slice(&self.sender_ssrc.get().to_be_bytes());
        buf[NACK_MEDIA_SSRC_OFFSET..PLI_LEN].copy_from_slice(&self.media_ssrc.get().to_be_bytes());
        Ok(PLI_LEN)
    }
}

/// A payload-specific feedback message of any `FMT` other than the Picture
/// Loss Indication (RFC 4585 §6.1, PT 206): the common feedback header (`FMT`,
/// the packet sender and the media source) typed, the feedback control
/// information opaque.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
pub struct OtherPayloadFeedback {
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

impl<'a> Parse<'a> for OtherPayloadFeedback {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let hdr = CommonHeader::parse(bytes)?;
        if hdr.packet_type != PT_PSFB {
            return Err(Error::InvalidPacketType {
                expected: PT_PSFB,
                got: hdr.packet_type,
            });
        }
        let total = hdr.total_len();
        need_in(bytes, total, "PSFB")?;
        need_in(&bytes[..total], GENERIC_NACK_FIXED_LEN, "PSFB")?;
        let padding =
            RtcpPadding::from_wire(&bytes[RTCP_HEADER_LEN..total], hdr.padding, "PSFB padding")?;
        let end = total - padding.as_ref().map_or(0, |p| p.octets().len());
        need_in(&bytes[..end], GENERIC_NACK_FIXED_LEN, "PSFB")?;
        Ok(OtherPayloadFeedback {
            fmt: hdr.count,
            sender_ssrc: Ssrc::new(
                broadcast_core::wire::Reader::at(bytes, NACK_SENDER_SSRC_OFFSET)
                    .u32("PSFB sender SSRC")?,
            ),
            media_ssrc: Ssrc::new(
                broadcast_core::wire::Reader::at(bytes, NACK_MEDIA_SSRC_OFFSET)
                    .u32("PSFB media SSRC")?,
            ),
            fci: bytes[GENERIC_NACK_FIXED_LEN..end].to_vec(),
            padding,
        })
    }
}

impl Serialize for OtherPayloadFeedback {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        GENERIC_NACK_FIXED_LEN
            + self.fci.len()
            + self.padding.as_ref().map_or(0, |p| p.octets().len())
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let len = self.serialized_len();
        need_out(buf, len, "OtherPayloadFeedback")?;
        if !len.is_multiple_of(WORD_LEN) {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "psfb_fci_len",
                    self.fci.len() as u64,
                    "PSFB feedback plus padding must be 32-bit aligned",
                ),
            ));
        }
        if self.fmt > RTCP_COUNT_MASK {
            return Err(Error::InvalidValue(
                broadcast_core::error::InvalidValue::new(
                    "psfb_fmt",
                    u64::from(self.fmt),
                    "exceeds 5-bit FMT field",
                ),
            ));
        }
        let mut hdr = CommonHeader::new(self.fmt, PT_PSFB, length_words_minus_one(len)?);
        hdr.padding = self.padding.is_some();
        hdr.write(&mut buf[..RTCP_HEADER_LEN])?;
        buf[NACK_SENDER_SSRC_OFFSET..NACK_MEDIA_SSRC_OFFSET]
            .copy_from_slice(&self.sender_ssrc.get().to_be_bytes());
        buf[NACK_MEDIA_SSRC_OFFSET..GENERIC_NACK_FIXED_LEN]
            .copy_from_slice(&self.media_ssrc.get().to_be_bytes());
        let mut off = GENERIC_NACK_FIXED_LEN;
        buf[off..off + self.fci.len()].copy_from_slice(&self.fci);
        off += self.fci.len();
        write_padding_tail(buf, off, &self.padding);
        Ok(len)
    }
}

/// A payload-specific feedback packet (RFC 4585 §6.1, PT 206): Picture Loss
/// Indication (`FMT` 1) typed, any other `FMT` as its typed header and opaque
/// feedback control information.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum PayloadFeedback {
    /// A Picture Loss Indication (RFC 4585 §6.3.1).
    PictureLossIndication(PictureLossIndication),
    /// Any other feedback message type of PT 206 (slice loss, reference picture
    /// selection, application layer feedback, REMB and the like).
    Other(OtherPayloadFeedback),
}

impl PayloadFeedback {
    /// Spec token.
    pub fn name(&self) -> &'static str {
        match self {
            PayloadFeedback::PictureLossIndication(_) => "PLI",
            PayloadFeedback::Other(_) => "PSFB",
        }
    }
}

broadcast_core::impl_spec_display!(PayloadFeedback);

impl From<PictureLossIndication> for PayloadFeedback {
    fn from(pli: PictureLossIndication) -> Self {
        PayloadFeedback::PictureLossIndication(pli)
    }
}

impl<'a> Parse<'a> for PayloadFeedback {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        let hdr = CommonHeader::parse(bytes)?;
        if hdr.packet_type != PT_PSFB {
            return Err(Error::InvalidPacketType {
                expected: PT_PSFB,
                got: hdr.packet_type,
            });
        }
        if hdr.count == FMT_PLI {
            PictureLossIndication::parse(bytes).map(PayloadFeedback::PictureLossIndication)
        } else {
            OtherPayloadFeedback::parse(bytes).map(PayloadFeedback::Other)
        }
    }
}

impl Serialize for PayloadFeedback {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            PayloadFeedback::PictureLossIndication(p) => p.serialized_len(),
            PayloadFeedback::Other(p) => p.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            PayloadFeedback::PictureLossIndication(p) => p.serialize_into(buf),
            PayloadFeedback::Other(p) => p.serialize_into(buf),
        }
    }
}
