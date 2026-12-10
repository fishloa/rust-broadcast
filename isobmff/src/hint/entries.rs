use super::*;


/// A child of an RTP/SRTP/reception hint sample entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum RtpEntryChild {
    /// `tims` — the RTP clock frequency (§9.1.2).
    Timescale(TimescaleEntryBox),
    /// `tsro` — a timestamp offset (§9.1.2).
    TimeOffset(TimeOffsetBox),
    /// `snro` — a sequence-number offset (§9.1.2).
    SequenceOffset(SequenceOffsetBox),
    /// `tssy` — the reception track synchrony (§9.4.1.2).
    TimestampSynchrony(TimestampSynchronyBox),
    /// `rssr` — the received SSRC (§9.4.1.2).
    ReceivedSsrc(ReceivedSsrcBox),
    /// `srpp` — the SRTP algorithms (§9.1.2.2).
    SrtpProcess(SrtpProcessBox),
    /// `ccid` — the received crypto context id (§9.4.3.2.2).
    ReceivedCryptoContextId(ReceivedCryptoContextIdBox),
    /// `sinf` — the protection scheme of a protected entry (§9.4.5, §9.3.5).
    SchemeInformation(alloc::boxed::Box<crate::cenc::ProtectionSchemeInfoBox>),
    /// Any other child, verbatim.
    Opaque(OpaqueBox),
}

impl Serialize for RtpEntryChild {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Timescale(b) => b.serialized_len(),
            Self::TimeOffset(b) => b.serialized_len(),
            Self::SequenceOffset(b) => b.serialized_len(),
            Self::TimestampSynchrony(b) => b.serialized_len(),
            Self::ReceivedSsrc(b) => b.serialized_len(),
            Self::SrtpProcess(b) => b.serialized_len(),
            Self::ReceivedCryptoContextId(b) => b.serialized_len(),
            Self::SchemeInformation(b) => b.serialized_len(),
            Self::Opaque(o) => o.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Timescale(b) => b.serialize_into(buf),
            Self::TimeOffset(b) => b.serialize_into(buf),
            Self::SequenceOffset(b) => b.serialize_into(buf),
            Self::TimestampSynchrony(b) => b.serialize_into(buf),
            Self::ReceivedSsrc(b) => b.serialize_into(buf),
            Self::SrtpProcess(b) => b.serialize_into(buf),
            Self::ReceivedCryptoContextId(b) => b.serialize_into(buf),
            Self::SchemeInformation(b) => b.serialize_into(buf),
            Self::Opaque(o) => o.serialize_into(buf),
        }
    }
}

/// An RTP, SRTP, RTCP or SRTP-reception hint sample entry (§9.1.2, §9.4.1–9.4.4).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct RtpSampleEntry {
    format: [u8; BOX_TYPE_SIZE],
    reserved: [u8; crate::meta_track::SAMPLE_ENTRY_RESERVED_LEN],
    data_reference_index: u16,
    hint_track_version: u16,
    highest_compatible_version: u16,
    max_packet_size: u32,
    children: Vec<RtpEntryChild>,
}

impl RtpSampleEntry {
    /// Bytes of the fixed part before the children: the SampleEntry base and
    /// the hint fields.
    pub(crate) const fn fixed_len(&self) -> usize {
        crate::meta_track::SAMPLE_ENTRY_FIXED_LEN + RTP_SAMPLE_ENTRY_FIXED_LEN
    }

    /// Build one for `format` with the given maximum packet size.
    #[must_use]
    pub fn new(format: [u8; BOX_TYPE_SIZE], max_packet_size: u32) -> Self {
        Self {
            format,
            reserved: [0u8; crate::meta_track::SAMPLE_ENTRY_RESERVED_LEN],
            data_reference_index: 1,
            hint_track_version: HINT_TRACK_VERSION,
            highest_compatible_version: HINT_TRACK_VERSION,
            max_packet_size,
            children: Vec::new(),
        }
    }

    /// The entry's four-CC (`rtp `, `srtp`, `rrtp`, `rsrp`, `rtcp`, `stcp`,
    /// `prtp`).
    #[must_use]
    pub const fn format(&self) -> [u8; BOX_TYPE_SIZE] {
        self.format
    }

    /// The entry's `data_reference_index` (§8.5.2.2).
    #[must_use]
    pub const fn data_reference_index(&self) -> u16 {
        self.data_reference_index
    }

    /// `hinttrackversion`.
    #[must_use]
    pub const fn hint_track_version(&self) -> u16 {
        self.hint_track_version
    }

    /// `highestcompatibleversion`.
    #[must_use]
    pub const fn highest_compatible_version(&self) -> u16 {
        self.highest_compatible_version
    }

    /// `maxpacketsize`.
    #[must_use]
    pub const fn max_packet_size(&self) -> u32 {
        self.max_packet_size
    }

    /// Every child, in wire order.
    #[must_use]
    pub fn children(&self) -> &[RtpEntryChild] {
        &self.children
    }

    /// The `tims` timescale, when present.
    #[must_use]
    pub fn timescale(&self) -> Option<u32> {
        self.children.iter().find_map(|child| match child {
            RtpEntryChild::Timescale(b) => Some(b.timescale()),
            _ => None,
        })
    }

    /// The `tsro` timestamp offset, when present.
    #[must_use]
    pub fn time_offset(&self) -> Option<i32> {
        self.children.iter().find_map(|child| match child {
            RtpEntryChild::TimeOffset(b) => Some(b.offset()),
            _ => None,
        })
    }

    /// The `snro` sequence-number offset, when present.
    #[must_use]
    pub fn sequence_offset(&self) -> Option<i32> {
        self.children.iter().find_map(|child| match child {
            RtpEntryChild::SequenceOffset(b) => Some(b.offset()),
            _ => None,
        })
    }

    /// The `tssy` synchrony value, when present.
    #[must_use]
    pub fn timestamp_sync(&self) -> Option<u8> {
        self.children.iter().find_map(|child| match child {
            RtpEntryChild::TimestampSynchrony(b) => Some(b.timestamp_sync()),
            _ => None,
        })
    }

    /// The `rssr` received SSRC, when present.
    #[must_use]
    pub fn received_ssrc(&self) -> Option<u32> {
        self.children.iter().find_map(|child| match child {
            RtpEntryChild::ReceivedSsrc(b) => Some(b.ssrc()),
            _ => None,
        })
    }

    /// The `srpp` SRTP algorithms, when present.
    #[must_use]
    pub fn srtp_process(&self) -> Option<&SrtpProcessBox> {
        self.children.iter().find_map(|child| match child {
            RtpEntryChild::SrtpProcess(b) => Some(b),
            _ => None,
        })
    }

    /// Append a child.
    pub fn push(&mut self, child: RtpEntryChild) {
        self.children.push(child);
    }

    /// Parse the complete box, header included.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        let format = item.four_cc();
        let (reserved, data_reference_index, rest) =
            crate::meta_track::parse_sample_entry_base(bytes, "hint sample entry")?;
        need_in(rest, RTP_SAMPLE_ENTRY_FIXED_LEN, "RTP hint sample entry")?;
        let hint_track_version = Reader::at(rest, 0).u16("hinttrackversion")?;
        let highest_compatible_version =
            Reader::at(rest, U16_LEN).u16("highestcompatibleversion")?;
        let max_packet_size = Reader::at(rest, U16_LEN + U16_LEN).u32("maxpacketsize")?;
        let children = parse_rtp_children(&rest[RTP_SAMPLE_ENTRY_FIXED_LEN..])?;
        Ok(Self {
            format,
            reserved,
            data_reference_index,
            hint_track_version,
            highest_compatible_version,
            max_packet_size,
            children,
        })
    }
}

pub(super) fn parse_rtp_children(body: &[u8]) -> Result<Vec<RtpEntryChild>> {
    let mut children = Vec::new();
    for child in crate::box_types::BoxIter::new(body) {
        let child = child?;
        children.push(match child.four_cc() {
            TIMS => RtpEntryChild::Timescale(TimescaleEntryBox::parse_body(child.payload())?),
            TSRO => RtpEntryChild::TimeOffset(TimeOffsetBox::parse_body(child.payload())?),
            SNRO => RtpEntryChild::SequenceOffset(SequenceOffsetBox::parse_body(child.payload())?),
            TSSY => RtpEntryChild::TimestampSynchrony(TimestampSynchronyBox::parse_body(
                child.payload(),
            )?),
            RSSR => RtpEntryChild::ReceivedSsrc(ReceivedSsrcBox::parse_body(child.payload())?),
            SRPP => RtpEntryChild::SrtpProcess(SrtpProcessBox::parse(child.bytes)?),
            // The typed form writes the compact header, so a `largesize` or
            // to-end header stays opaque to keep the entry byte-exact.
            CCID if child.has_largesize() || child.to_end() => {
                RtpEntryChild::Opaque(opaque_from_child(&child))
            }
            CCID => ReceivedCryptoContextIdBox::parse(child.bytes).map_or_else(
                |_| RtpEntryChild::Opaque(opaque_from_child(&child)),
                RtpEntryChild::ReceivedCryptoContextId,
            ),
            fourcc if fourcc == *b"sinf" => RtpEntryChild::SchemeInformation(
                alloc::boxed::Box::new(crate::cenc::ProtectionSchemeInfoBox::parse(child.bytes)?),
            ),
            _ => RtpEntryChild::Opaque(opaque_from_child(&child)),
        });
    }
    Ok(children)
}

impl<'a> Parse<'a> for RtpSampleEntry {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for RtpSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + self.fixed_len()
                + self
                    .children
                    .iter()
                    .map(Serialize::serialized_len)
                    .sum::<usize>(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        let mut cursor = crate::meta_track::write_sample_entry_base(
            buf,
            &self.format,
            need,
            &self.reserved,
            self.data_reference_index,
        )?;
        buf[cursor..cursor + U16_LEN].copy_from_slice(&self.hint_track_version.to_be_bytes());
        cursor += U16_LEN;
        buf[cursor..cursor + U16_LEN]
            .copy_from_slice(&self.highest_compatible_version.to_be_bytes());
        cursor += U16_LEN;
        buf[cursor..cursor + U32_LEN].copy_from_slice(&self.max_packet_size.to_be_bytes());
        cursor += U32_LEN;
        for child in &self.children {
            cursor += child.serialize_into(&mut buf[cursor..])?;
        }
        Ok(cursor)
    }
}

/// A child of an MPEG-2 TS hint sample entry.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum Mpeg2TsEntryChild {
    /// `tPAT` — the PAT sections (§9.3.3.2).
    Pat(PatBox),
    /// `tPMT` — one PMT's sections (§9.3.3.2).
    Pmt(PmtBox),
    /// `tOD ` — the MPEG-2 OD sections (§9.3.3.2).
    ObjectDescriptor(ObjectDescriptorBox),
    /// `tsti` — the sample-time derivation method (§9.3.3.2).
    TsTiming(TsTimingBox),
    /// `istm` — the initial sample time (§9.3.3.2).
    InitialSampleTime(InitialSampleTimeBox),
    /// `sinf` — the protection scheme of a `pm2t` entry (§9.3.5).
    SchemeInformation(alloc::boxed::Box<crate::cenc::ProtectionSchemeInfoBox>),
    /// Any other child, verbatim.
    Opaque(OpaqueBox),
}

impl Serialize for Mpeg2TsEntryChild {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Pat(b) => b.serialized_len(),
            Self::Pmt(b) => b.serialized_len(),
            Self::ObjectDescriptor(b) => b.serialized_len(),
            Self::TsTiming(b) => b.serialized_len(),
            Self::InitialSampleTime(b) => b.serialized_len(),
            Self::SchemeInformation(b) => b.serialized_len(),
            Self::Opaque(o) => o.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Pat(b) => b.serialize_into(buf),
            Self::Pmt(b) => b.serialize_into(buf),
            Self::ObjectDescriptor(b) => b.serialize_into(buf),
            Self::TsTiming(b) => b.serialize_into(buf),
            Self::InitialSampleTime(b) => b.serialize_into(buf),
            Self::SchemeInformation(b) => b.serialize_into(buf),
            Self::Opaque(o) => o.serialize_into(buf),
        }
    }
}

/// An MPEG-2 TS hint sample entry (`rm2t`, `sm2t` or `pm2t`, §9.3.3, §9.3.5).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct Mpeg2TsHintSampleEntry {
    format: [u8; BOX_TYPE_SIZE],
    reserved: [u8; crate::meta_track::SAMPLE_ENTRY_RESERVED_LEN],
    data_reference_index: u16,
    hint_track_version: u16,
    highest_compatible_version: u16,
    preceding_bytes_len: u8,
    trailing_bytes_len: u8,
    precomputed_only_flag: bool,
    reserved_bits: u8,
    children: Vec<Mpeg2TsEntryChild>,
}

impl Mpeg2TsHintSampleEntry {
    /// Bytes of the fixed part before the children: the SampleEntry base and
    /// the hint fields.
    pub(crate) const fn fixed_len(&self) -> usize {
        crate::meta_track::SAMPLE_ENTRY_FIXED_LEN + MPEG2TS_SAMPLE_ENTRY_FIXED_LEN
    }

    /// Build one for `format` with no preceding or trailing bytes.
    #[must_use]
    pub fn new(format: [u8; BOX_TYPE_SIZE]) -> Self {
        Self {
            format,
            reserved: [0u8; crate::meta_track::SAMPLE_ENTRY_RESERVED_LEN],
            data_reference_index: 1,
            hint_track_version: HINT_TRACK_VERSION,
            highest_compatible_version: HINT_TRACK_VERSION,
            preceding_bytes_len: 0,
            trailing_bytes_len: 0,
            precomputed_only_flag: false,
            reserved_bits: 0,
            children: Vec::new(),
        }
    }

    /// The entry's four-CC (`rm2t`, `sm2t`, `pm2t`).
    #[must_use]
    pub const fn format(&self) -> [u8; BOX_TYPE_SIZE] {
        self.format
    }

    /// The entry's `data_reference_index` (§8.5.2.2).
    #[must_use]
    pub const fn data_reference_index(&self) -> u16 {
        self.data_reference_index
    }

    /// `hinttrackversion`.
    #[must_use]
    pub const fn hint_track_version(&self) -> u16 {
        self.hint_track_version
    }

    /// `highestcompatibleversion`.
    #[must_use]
    pub const fn highest_compatible_version(&self) -> u16 {
        self.highest_compatible_version
    }

    /// Bytes preceding each TS packet in a sample.
    #[must_use]
    pub const fn preceding_bytes_len(&self) -> u8 {
        self.preceding_bytes_len
    }

    /// Bytes following each TS packet in a sample.
    #[must_use]
    pub const fn trailing_bytes_len(&self) -> u8 {
        self.trailing_bytes_len
    }

    /// Whether every sample is precomputed.
    #[must_use]
    pub const fn precomputed_only_flag(&self) -> bool {
        self.precomputed_only_flag
    }

    /// The seven reserved bits after the flag, carried as read.
    #[must_use]
    pub const fn reserved_bits(&self) -> u8 {
        self.reserved_bits
    }

    /// Every child, in wire order.
    #[must_use]
    pub fn children(&self) -> &[Mpeg2TsEntryChild] {
        &self.children
    }

    /// The `tPAT` box, when present.
    #[must_use]
    pub fn pat(&self) -> Option<&PatBox> {
        self.children.iter().find_map(|child| match child {
            Mpeg2TsEntryChild::Pat(b) => Some(b),
            _ => None,
        })
    }

    /// Every `tPMT` box, in wire order.
    #[must_use]
    pub fn pmts(&self) -> Vec<&PmtBox> {
        self.children
            .iter()
            .filter_map(|child| match child {
                Mpeg2TsEntryChild::Pmt(b) => Some(b),
                _ => None,
            })
            .collect()
    }

    /// The `tsti` box, when present.
    #[must_use]
    pub fn ts_timing(&self) -> Option<&TsTimingBox> {
        self.children.iter().find_map(|child| match child {
            Mpeg2TsEntryChild::TsTiming(b) => Some(b),
            _ => None,
        })
    }

    /// The `istm` box, when present.
    #[must_use]
    pub fn initial_sample_time(&self) -> Option<&InitialSampleTimeBox> {
        self.children.iter().find_map(|child| match child {
            Mpeg2TsEntryChild::InitialSampleTime(b) => Some(b),
            _ => None,
        })
    }

    /// Append a child.
    pub fn push(&mut self, child: Mpeg2TsEntryChild) {
        self.children.push(child);
    }

    /// Parse the complete box, header included.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let item = parse_box(bytes)?.0;
        let format = item.four_cc();
        let (reserved, data_reference_index, rest) =
            crate::meta_track::parse_sample_entry_base(bytes, "mpeg-2 ts hint sample entry")?;
        need_in(
            rest,
            MPEG2TS_SAMPLE_ENTRY_FIXED_LEN,
            "MPEG-2 TS hint sample entry",
        )?;
        let hint_track_version = Reader::at(rest, 0).u16("hinttrackversion")?;
        let highest_compatible_version =
            Reader::at(rest, U16_LEN).u16("highestcompatibleversion")?;
        let preceding_bytes_len = rest[MPEG2TS_FIELDS_OFFSET];
        let trailing_bytes_len = rest[MPEG2TS_TRAILING_OFFSET];
        let flags = rest[MPEG2TS_FLAGS_OFFSET];
        let mut children = Vec::new();
        for child in crate::box_types::BoxIter::new(&rest[MPEG2TS_SAMPLE_ENTRY_FIXED_LEN..]) {
            let child = child?;
            children.push(match child.four_cc() {
                TPAT => Mpeg2TsEntryChild::Pat(PatBox::parse_body(child.payload())?),
                TPMT => Mpeg2TsEntryChild::Pmt(PmtBox::parse_body(child.payload())?),
                TOD => Mpeg2TsEntryChild::ObjectDescriptor(ObjectDescriptorBox::parse_body(
                    child.payload(),
                )?),
                TSTI => Mpeg2TsEntryChild::TsTiming(TsTimingBox::parse_body(child.payload())?),
                ISTM => Mpeg2TsEntryChild::InitialSampleTime(InitialSampleTimeBox::parse_body(
                    child.payload(),
                )?),
                fourcc if fourcc == *b"sinf" => {
                    Mpeg2TsEntryChild::SchemeInformation(alloc::boxed::Box::new(
                        crate::cenc::ProtectionSchemeInfoBox::parse(child.bytes)?,
                    ))
                }
                _ => Mpeg2TsEntryChild::Opaque(opaque_from_child(&child)),
            });
        }
        Ok(Self {
            format,
            reserved,
            data_reference_index,
            hint_track_version,
            highest_compatible_version,
            preceding_bytes_len,
            trailing_bytes_len,
            precomputed_only_flag: (flags & MPEG2TS_PRECOMPUTED_ONLY) != 0,
            reserved_bits: flags & MPEG2TS_RESERVED_MASK,
            children,
        })
    }
}

impl<'a> Parse<'a> for Mpeg2TsHintSampleEntry {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for Mpeg2TsHintSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + self.fixed_len()
                + self
                    .children
                    .iter()
                    .map(Serialize::serialized_len)
                    .sum::<usize>(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        let mut cursor = crate::meta_track::write_sample_entry_base(
            buf,
            &self.format,
            need,
            &self.reserved,
            self.data_reference_index,
        )?;
        buf[cursor..cursor + U16_LEN].copy_from_slice(&self.hint_track_version.to_be_bytes());
        cursor += U16_LEN;
        buf[cursor..cursor + U16_LEN]
            .copy_from_slice(&self.highest_compatible_version.to_be_bytes());
        cursor += U16_LEN;
        buf[cursor] = self.preceding_bytes_len;
        cursor += U8_LEN;
        buf[cursor] = self.trailing_bytes_len;
        cursor += U8_LEN;
        let flag = if self.precomputed_only_flag {
            MPEG2TS_PRECOMPUTED_ONLY
        } else {
            0
        };
        buf[cursor] = flag | fit_mask(self.reserved_bits, MPEG2TS_RESERVED_MASK, "reserved")?;
        cursor += U8_LEN;
        for child in &self.children {
            cursor += child.serialize_into(&mut buf[cursor..])?;
        }
        Ok(cursor)
    }
}

/// A child of the FD hint sample entry (§9.2.3).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum FdHintEntryChild {
    /// `tims` — the packet timing clock (§9.2.3).
    Timescale(TimescaleEntryBox),
    /// Any other child, verbatim.
    Opaque(OpaqueBox),
}

impl Serialize for FdHintEntryChild {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Timescale(b) => b.serialized_len(),
            Self::Opaque(o) => o.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Timescale(b) => b.serialize_into(buf),
            Self::Opaque(o) => o.serialize_into(buf),
        }
    }
}

/// The FD hint sample entry (`fdp `, §9.2.3).
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub struct FdHintSampleEntry {
    reserved: [u8; crate::meta_track::SAMPLE_ENTRY_RESERVED_LEN],
    data_reference_index: u16,
    hint_track_version: u16,
    highest_compatible_version: u16,
    partition_entry_id: u16,
    fec_overhead: u16,
    children: Vec<FdHintEntryChild>,
}

impl FdHintSampleEntry {
    /// Bytes of the fixed part before the children: the SampleEntry base and
    /// the hint fields.
    pub(crate) const fn fixed_len(&self) -> usize {
        crate::meta_track::SAMPLE_ENTRY_FIXED_LEN + FD_HINT_SAMPLE_ENTRY_FIXED_LEN
    }

    /// Build one from its partition entry identifier and FEC overhead.
    #[must_use]
    pub const fn new(partition_entry_id: u16, fec_overhead: u16) -> Self {
        Self {
            reserved: [0u8; crate::meta_track::SAMPLE_ENTRY_RESERVED_LEN],
            data_reference_index: 1,
            hint_track_version: HINT_TRACK_VERSION,
            highest_compatible_version: HINT_TRACK_VERSION,
            partition_entry_id,
            fec_overhead,
            children: Vec::new(),
        }
    }

    /// The entry's four-CC (`fdp `).
    #[must_use]
    pub const fn format(&self) -> [u8; BOX_TYPE_SIZE] {
        FD_HINT_SAMPLE_ENTRY
    }

    /// The entry's `data_reference_index` (§8.5.2.2).
    #[must_use]
    pub const fn data_reference_index(&self) -> u16 {
        self.data_reference_index
    }

    /// `hinttrackversion`.
    #[must_use]
    pub const fn hint_track_version(&self) -> u16 {
        self.hint_track_version
    }

    /// `highestcompatibleversion`.
    #[must_use]
    pub const fn highest_compatible_version(&self) -> u16 {
        self.highest_compatible_version
    }

    /// `partition_entry_ID`, one-based into the `fiin` array.
    #[must_use]
    pub const fn partition_entry_id(&self) -> u16 {
        self.partition_entry_id
    }

    /// `FEC_overhead`, a fixed 8.8 percentage.
    #[must_use]
    pub const fn fec_overhead(&self) -> u16 {
        self.fec_overhead
    }

    /// The `tims` timescale, when present.
    #[must_use]
    pub fn timescale(&self) -> Option<u32> {
        self.children.iter().find_map(|child| match child {
            FdHintEntryChild::Timescale(b) => Some(b.timescale()),
            _ => None,
        })
    }

    /// Every child, in wire order.
    #[must_use]
    pub fn children(&self) -> &[FdHintEntryChild] {
        &self.children
    }

    /// Append a child.
    pub fn push(&mut self, child: FdHintEntryChild) {
        self.children.push(child);
    }

    /// Parse the complete box, header included.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let (reserved, data_reference_index, rest) =
            crate::meta_track::parse_sample_entry_base(bytes, "fdp sample entry")?;
        need_in(rest, FD_HINT_SAMPLE_ENTRY_FIXED_LEN, "fdp sample entry")?;
        let hint_track_version = Reader::at(rest, 0).u16("hinttrackversion")?;
        let highest_compatible_version =
            Reader::at(rest, U16_LEN).u16("highestcompatibleversion")?;
        let partition_entry_id =
            Reader::at(rest, FD_PARTITION_ID_OFFSET).u16("partition_entry_ID")?;
        let fec_overhead = Reader::at(rest, FD_OVERHEAD_OFFSET).u16("FEC_overhead")?;
        let mut children = Vec::new();
        for child in crate::box_types::BoxIter::new(&rest[FD_HINT_SAMPLE_ENTRY_FIXED_LEN..]) {
            let child = child?;
            children.push(if child.four_cc() == TIMS {
                FdHintEntryChild::Timescale(TimescaleEntryBox::parse_body(child.payload())?)
            } else {
                FdHintEntryChild::Opaque(opaque_from_child(&child))
            });
        }
        Ok(Self {
            reserved,
            data_reference_index,
            hint_track_version,
            highest_compatible_version,
            partition_entry_id,
            fec_overhead,
            children,
        })
    }
}

impl<'a> Parse<'a> for FdHintSampleEntry {
    type Error = Error;

    fn parse(bytes: &'a [u8]) -> Result<Self> {
        Self::parse_box(bytes)
    }
}

impl Serialize for FdHintSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        box_len(
            BOX_HEADER_MIN_SIZE
                + self.fixed_len()
                + self
                    .children
                    .iter()
                    .map(Serialize::serialized_len)
                    .sum::<usize>(),
        )
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        let need = self.serialized_len();
        let mut cursor = crate::meta_track::write_sample_entry_base(
            buf,
            &FD_HINT_SAMPLE_ENTRY,
            need,
            &self.reserved,
            self.data_reference_index,
        )?;
        buf[cursor..cursor + U16_LEN].copy_from_slice(&self.hint_track_version.to_be_bytes());
        cursor += U16_LEN;
        buf[cursor..cursor + U16_LEN]
            .copy_from_slice(&self.highest_compatible_version.to_be_bytes());
        cursor += U16_LEN;
        buf[cursor..cursor + U16_LEN].copy_from_slice(&self.partition_entry_id.to_be_bytes());
        cursor += U16_LEN;
        buf[cursor..cursor + U16_LEN].copy_from_slice(&self.fec_overhead.to_be_bytes());
        cursor += U16_LEN;
        for child in &self.children {
            cursor += child.serialize_into(&mut buf[cursor..])?;
        }
        Ok(cursor)
    }
}

/// Any hint sample entry this crate types.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize))]
#[non_exhaustive]
pub enum HintSampleEntry {
    /// `rtp `, `srtp`, `rrtp`, `rsrp`, `rtcp`, `stcp` or `prtp`.
    Rtp(RtpSampleEntry),
    /// `rm2t`, `sm2t` or `pm2t`.
    Mpeg2Ts(Mpeg2TsHintSampleEntry),
    /// `fdp `.
    Fd(FdHintSampleEntry),
}

impl HintSampleEntry {
    /// Bytes of the fixed part before the children.
    pub(crate) const fn fixed_len(&self) -> usize {
        match self {
            Self::Rtp(entry) => entry.fixed_len(),
            Self::Mpeg2Ts(entry) => entry.fixed_len(),
            Self::Fd(entry) => entry.fixed_len(),
        }
    }

    /// The entry's four-CC.
    #[must_use]
    pub const fn format(&self) -> [u8; BOX_TYPE_SIZE] {
        match self {
            Self::Rtp(entry) => entry.format(),
            Self::Mpeg2Ts(entry) => entry.format(),
            Self::Fd(entry) => entry.format(),
        }
    }

    /// Parse an entry, dispatching on its four-CC.
    pub fn parse_box(bytes: &[u8]) -> Result<Self> {
        let fourcc = parse_box(bytes)?.0.four_cc();
        if matches!(
            &fourcc,
            b"rtp " | b"srtp" | b"rrtp" | b"rsrp" | b"rtcp" | b"stcp" | b"prtp"
        ) {
            Ok(Self::Rtp(RtpSampleEntry::parse_box(bytes)?))
        } else if matches!(&fourcc, b"rm2t" | b"sm2t" | b"pm2t") {
            Ok(Self::Mpeg2Ts(Mpeg2TsHintSampleEntry::parse_box(bytes)?))
        } else if &fourcc == b"fdp " {
            Ok(Self::Fd(FdHintSampleEntry::parse_box(bytes)?))
        } else {
            Err(Error::InvalidInput("not a hint sample entry"))
        }
    }
}

impl Serialize for HintSampleEntry {
    type Error = Error;

    fn serialized_len(&self) -> usize {
        match self {
            Self::Rtp(entry) => entry.serialized_len(),
            Self::Mpeg2Ts(entry) => entry.serialized_len(),
            Self::Fd(entry) => entry.serialized_len(),
        }
    }

    fn serialize_into(&self, buf: &mut [u8]) -> Result<usize> {
        match self {
            Self::Rtp(entry) => entry.serialize_into(buf),
            Self::Mpeg2Ts(entry) => entry.serialize_into(buf),
            Self::Fd(entry) => entry.serialize_into(buf),
        }
    }
}

/// The `hinttrackversion` this crate writes (§9.1.2, §9.2.3, §9.3.3).
pub const HINT_TRACK_VERSION: u16 = 1;
/// Four-CC of the FD hint sample entry (`fdp `, §9.2.3).
pub const FD_HINT_SAMPLE_ENTRY: [u8; BOX_TYPE_SIZE] = *b"fdp ";

pub(super) const RTP_PACKET_FIXED_LEN: usize = U32_LEN + U16_LEN + U16_LEN + U16_LEN + U16_LEN;
pub(super) const RTP_CONSTRUCTOR_LEN: usize = 16;
pub(super) const RTP_VERSION_MASK: u8 = 0xC0;
pub(super) const RTP_VERSION_SHIFT: u32 = 6;
pub(super) const RTP_PADDING_BIT: u8 = 0x20;
pub(super) const RTP_EXTENSION_BIT: u8 = 0x10;
pub(super) const RTP_CSRC_MASK: u8 = 0x0F;
pub(super) const RTP_MARKER_BIT: u8 = 0x80;
pub(super) const RTP_PAYLOAD_MASK: u8 = 0x7F;
pub(super) const RTP_EXTRA_FLAG: u16 = 0x0004;
pub(super) const RTP_BFRAME_FLAG: u16 = 0x0002;
pub(super) const RTP_REPEAT_FLAG: u16 = 0x0001;
pub(super) const RTP_RESERVED_FLAGS_MASK: u16 = 0xFFF8;
pub(super) const RTP_RESERVED_FLAGS_SHIFT: u32 = 3;
pub(super) const RTP_IMMEDIATE_DATA_LEN: usize = 14;
pub(super) const RTP_TRACK_REF_OFFSET: usize = 1;
pub(super) const RTP_LENGTH_OFFSET: usize = 2;
pub(super) const RTP_SAMPLE_NUMBER_OFFSET: usize = 4;
pub(super) const RTP_SAMPLE_OFFSET: usize = 8;
pub(super) const RTP_BYTES_PER_BLOCK_OFFSET: usize = 12;
pub(super) const RTP_SAMPLES_PER_BLOCK_OFFSET: usize = 14;
pub(super) const RTP_DESCRIPTION_INDEX_OFFSET: usize = 4;
pub(super) const RTP_DESCRIPTION_OFFSET: usize = 8;
pub(super) const RTP_DESCRIPTION_RESERVED_OFFSET: usize = 12;
pub(super) const TSSY_RESERVED_SHIFT: u32 = 2;
pub(super) const TSSY_RESERVED_MASK: u8 = 0xFC;
pub(super) const TSTI_METHOD_MASK: u16 = 0x8000;
pub(super) const MPEG2TS_FIELDS_OFFSET: usize = 2 * U16_LEN;
pub(super) const MPEG2TS_TRAILING_OFFSET: usize = MPEG2TS_FIELDS_OFFSET + U8_LEN;
pub(super) const MPEG2TS_FLAGS_OFFSET: usize = MPEG2TS_FIELDS_OFFSET + 2 * U8_LEN;
pub(super) const FD_PARTITION_ID_OFFSET: usize = 2 * U16_LEN;
pub(super) const FD_OVERHEAD_OFFSET: usize = 3 * U16_LEN;
pub(super) const RTP_SAMPLE_CONSTRUCTOR_TYPE: u8 = 2;
pub(super) const RTP_DESCRIPTION_CONSTRUCTOR_TYPE: u8 = 3;
