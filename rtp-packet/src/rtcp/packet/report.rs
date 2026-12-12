use super::*;

fn write_blocks_and_ext(
    buf: &mut [u8],
    mut off: usize,
    blocks: &[ReportBlock],
    extensions: &[u8],
) -> Result<usize> {
    for block in blocks {
        block.serialize_into(&mut buf[off..off + REPORT_BLOCK_LEN])?;
        off += REPORT_BLOCK_LEN;
    }
    buf[off..off + extensions.len()].copy_from_slice(extensions);
    Ok(off + extensions.len())
}

fn report_blocks_and_ext(
    body: &[u8],
    off: usize,
    count: u8,
) -> Result<(Vec<ReportBlock>, Vec<u8>)> {
    let blocks = parse_report_blocks(&body[off..], usize::from(count))?;
    let ext_off = off + blocks.len() * REPORT_BLOCK_LEN;
    let extensions = body[ext_off..].to_vec();
    check_profile_extensions(&extensions)?;
    Ok((blocks, extensions))
}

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
        let (hdr, body, padding) = open_packet(
            bytes,
            PT_SENDER_REPORT,
            "expected SR (200)",
            "RTCP SR",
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
        let (report_blocks, profile_extensions) =
            report_blocks_and_ext(body, WORD_LEN + SR_SENDER_INFO_LEN, hdr.count)?;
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
        write_packet_header(buf, rc, PT_SENDER_REPORT, len, self.padding.is_some())?;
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
        off = write_blocks_and_ext(buf, off, &self.report_blocks, &self.profile_extensions)?;
        write_padding_tail(buf, off, &self.padding);
        Ok(len)
    }
}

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
        let (hdr, body, padding) = open_packet(
            bytes,
            PT_RECEIVER_REPORT,
            "expected RR (201)",
            "RTCP RR",
            "RTCP RR padding",
        )?;
        let ssrc = Ssrc::new(broadcast_core::wire::Reader::at(body, 0).u32("RR ssrc")?);
        let (report_blocks, profile_extensions) = report_blocks_and_ext(body, WORD_LEN, hdr.count)?;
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
        write_packet_header(buf, rc, PT_RECEIVER_REPORT, len, self.padding.is_some())?;
        let mut off = RTCP_HEADER_LEN;
        buf[off..off + WORD_LEN].copy_from_slice(&self.ssrc.get().to_be_bytes());
        off += WORD_LEN;
        off = write_blocks_and_ext(buf, off, &self.report_blocks, &self.profile_extensions)?;
        write_padding_tail(buf, off, &self.padding);
        Ok(len)
    }
}
